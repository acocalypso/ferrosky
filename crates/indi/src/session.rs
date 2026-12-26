// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/INDIClient.cs

//! A single INDI control connection and its connection-scoped property state.

use std::io;
use std::time::Duration;

use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, ToSocketAddrs};
use tokio::sync::oneshot;
use tokio::time::{Instant, timeout_at};

use crate::discovery::device_for_driver;
use crate::property::{MemberValue, PropertyKey, PropertyStore};
use crate::protocol::{DecodeError, ServerMessage, decode_control};
use crate::transport::{FrameReader, ReceiveError, get_properties};
use crate::write::{PrepareWriteError, PreparedWrite, WriteReply};

/// Owns the control connection to an INDI server and the properties it has advertised.
///
/// Drive the session through [`Self::next_event`]. EOF, read failure and explicit closure clear
/// the property store before returning. Opening another session starts with an empty store.
pub struct ControlSession<S = TcpStream> {
    reader: Option<FrameReader<S>>,
    properties: PropertyStore,
    /// Sent writes that the driver has not answered yet, at most one per vector.
    outstanding: Vec<Outstanding>,
    /// When a write expired without any server traffic, until the server is heard again.
    silent_since: Option<Instant>,
}

/// Resolves when the driver answers a write, its deadline passes or the connection ends.
pub(crate) type PendingWrite = oneshot::Receiver<Result<(), WriteError>>;

struct Outstanding {
    write: PreparedWrite,
    sent: Instant,
    deadline: Instant,
    /// The next frame was already arriving when the write was sent, so it cannot answer it.
    skip_frame: bool,
    /// The server sent something after this write.
    heard: bool,
    reply: oneshot::Sender<Result<(), WriteError>>,
}

/// Failure while opening an INDI control connection.
#[derive(Debug, Error)]
pub enum ConnectError {
    /// Connect or discovery could not complete within the supplied deadline.
    #[error("timed out opening the INDI control connection")]
    Timeout,
    /// The socket or initial discovery write failed.
    #[error("could not open the INDI control connection: {0}")]
    Io(#[from] io::Error),
}

/// Failure to submit or acknowledge an INDI property write.
#[derive(Debug, Error)]
pub enum WriteError {
    /// The control connection ended.
    #[error("the INDI control connection is closed")]
    Disconnected,
    /// The driver stopped advertising the target vector.
    #[error("the INDI property is unavailable")]
    Unavailable,
    /// The target or values could not be encoded as a permitted property write.
    #[error(transparent)]
    Invalid(#[from] PrepareWriteError),
    /// The deadline expired before the driver acknowledged the write.
    #[error("timed out waiting for INDI write acknowledgement")]
    Timeout,
    /// The driver reported an error for the write.
    #[error("the INDI driver rejected the write")]
    Rejected,
    /// The connection failed during the write.
    #[error("INDI write failed: {0}")]
    Io(#[from] io::Error),
    /// The connection failed while awaiting the driver's reply.
    #[error(transparent)]
    Receive(#[from] ReceiveError),
}

/// Failure to discover an expected INDI driver.
#[derive(Debug, Error)]
pub enum DriverDiscoveryError {
    /// The expected driver did not advertise a device in time.
    #[error("timed out waiting for the INDI driver")]
    Timeout,
    /// The connection closed before discovery completed.
    #[error("the INDI control connection closed while waiting for the driver")]
    Disconnected,
    /// Driver discovery ended with an I/O or framing failure.
    #[error(transparent)]
    Receive(#[from] ReceiveError),
}

/// A notification returned after applying one control frame.
#[derive(Debug)]
pub enum ControlEvent {
    /// The driver advertised or replaced a vector.
    Defined(PropertyKey),
    /// The driver updated an advertised vector.
    Updated(PropertyKey),
    /// The driver removed an advertised vector or a device.
    Deleted {
        /// Device that lost one or all properties.
        device: String,
        /// Removed property, or none for the entire device.
        name: Option<String>,
    },
    /// The server or driver sent a notice.
    Notice {
        /// Driver name when supplied.
        device: Option<String>,
        /// Wire timestamp when supplied.
        timestamp: Option<String>,
        /// Human-readable notice.
        text: String,
    },
    /// A complete frame could not be applied or was outside the control vocabulary.
    Ignored(DecodeError),
}

impl ControlSession<TcpStream> {
    /// Connects and requests property discovery within one deadline.
    pub async fn connect(
        address: impl ToSocketAddrs,
        max_frame_bytes: usize,
        timeout: Duration,
    ) -> Result<Self, ConnectError> {
        let open = async {
            let stream = TcpStream::connect(address).await?;
            Self::start(stream, max_frame_bytes).await
        };
        tokio::time::timeout(timeout, open)
            .await
            .map_err(|_| ConnectError::Timeout)?
            .map_err(ConnectError::Io)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> ControlSession<S> {
    /// Requests unfiltered discovery on an established stream and takes ownership of it.
    ///
    /// Cancelling startup drops the stream, including if the discovery write was incomplete.
    pub async fn start(mut stream: S, max_frame_bytes: usize) -> io::Result<Self> {
        let request = get_properties(None, None).map_err(io::Error::other)?;
        stream.write_all(request.as_bytes()).await?;
        stream.flush().await?;
        Ok(Self {
            reader: Some(FrameReader::new(stream, max_frame_bytes)),
            properties: PropertyStore::new(),
            outstanding: Vec::new(),
            silent_since: None,
        })
    }

    /// Returns the properties as of the last applied control frame.
    pub fn properties(&self) -> &PropertyStore {
        &self.properties
    }

    pub(crate) fn is_open(&self) -> bool {
        self.reader.is_some()
    }

    /// Drops the connection, removes its properties and fails its outstanding writes.
    pub fn close(&mut self) {
        self.reader = None;
        self.properties = PropertyStore::new();
        for pending in self.outstanding.drain(..) {
            let _ = pending.reply.send(Err(WriteError::Disconnected));
        }
    }

    /// Waits for a device advertising this executable in its live driver information.
    ///
    /// Returns the first matching device identifier. Other devices and properties remain
    /// available through the control property store.
    pub async fn wait_for_driver(
        &mut self,
        executable: &str,
        timeout: Duration,
    ) -> Result<String, DriverDiscoveryError> {
        let discover = async {
            loop {
                if let Some(device) = device_for_driver(&self.properties, executable) {
                    return Ok(device.to_owned());
                }
                if self.next_event().await?.is_none() {
                    return Err(DriverDiscoveryError::Disconnected);
                }
            }
        };
        tokio::time::timeout(timeout, discover)
            .await
            .map_err(|_| DriverDiscoveryError::Timeout)?
    }

    /// Sends a write to an advertised property without waiting for the driver.
    ///
    /// Keep driving [`Self::next_event`]: it resolves the returned reply from live updates.
    /// Writes to other vectors and other devices may be sent meanwhile, so a slow driver never
    /// delays a stop command. Serialize writes to the same vector. INDI has no transaction
    /// identifier, so a second write replaces an outstanding one.
    ///
    /// A missing reply only fails its own write: the connection is shared, and one driver must
    /// not take the other devices down. The connection is retired when a command was sent
    /// incompletely, or when the server stayed silent through two unanswered writes in a row.
    pub(crate) async fn start_write(
        &mut self,
        key: &PropertyKey,
        values: impl IntoIterator<Item = (String, MemberValue)>,
        timeout: Duration,
    ) -> Result<PendingWrite, WriteError> {
        if self.reader.is_none() {
            return Err(WriteError::Disconnected);
        }
        let skip_frame = match self.apply_buffered() {
            Ok(unfinished_frame) => unfinished_frame,
            Err(error) => {
                self.close();
                return Err(error.into());
            }
        };
        let definition = self
            .properties
            .get(&key.device, &key.name)
            .ok_or(WriteError::Unavailable)?;
        let write = PreparedWrite::new(definition, values)?;
        let sent = Instant::now();
        let deadline = sent + timeout;
        let mut guarded = SendGuard {
            session: self,
            complete: false,
        };
        timeout_at(deadline, guarded.session.send(&write))
            .await
            .map_err(|_| WriteError::Timeout)??;
        guarded.complete = true;
        drop(guarded);
        self.outstanding
            .retain(|pending| pending.write.key() != write.key());
        let (reply, receiver) = oneshot::channel();
        self.outstanding.push(Outstanding {
            write,
            sent,
            deadline,
            skip_frame,
            heard: false,
            reply,
        });
        Ok(receiver)
    }

    async fn send(&mut self, write: &PreparedWrite) -> Result<(), WriteError> {
        let reader = self.reader.as_mut().ok_or(WriteError::Disconnected)?;
        reader
            .stream_mut()
            .write_all(write.xml().as_bytes())
            .await?;
        reader.stream_mut().flush().await?;
        Ok(())
    }

    /// Applies complete buffered frames and returns whether another one is partly received.
    fn apply_buffered(&mut self) -> Result<bool, ReceiveError> {
        while let Some(reader) = &mut self.reader {
            let Some(frame) = reader.take_buffered()? else {
                return Ok(reader.has_partial_frame());
            };
            let _ = self.receive(&frame);
        }
        Ok(false)
    }

    /// Decodes and applies one frame, and resolves the write that it answers.
    fn receive(&mut self, frame: &[u8]) -> Result<Option<ControlEvent>, DecodeError> {
        self.silent_since = None;
        let message = decode_control(frame);
        let mut index = 0;
        while let Some(pending) = self.outstanding.get_mut(index) {
            pending.heard = true;
            let skip = std::mem::take(&mut pending.skip_frame);
            let reply = match &message {
                Ok(ServerMessage::Set { update, .. }) if !skip => pending.write.observe(update),
                _ => WriteReply::Pending,
            };
            let result = match reply {
                WriteReply::Acknowledged => Ok(()),
                WriteReply::Rejected => Err(WriteError::Rejected),
                WriteReply::Pending => {
                    index += 1;
                    continue;
                }
            };
            let _ = self.outstanding.swap_remove(index).reply.send(result);
        }
        let event = self.apply(message?);
        if matches!(event, Some(ControlEvent::Deleted { .. })) {
            let properties = &self.properties;
            for pending in self.outstanding.extract_if(.., |pending| {
                let key = pending.write.key();
                properties.get(&key.device, &key.name).is_none()
            }) {
                let _ = pending.reply.send(Err(WriteError::Unavailable));
            }
        }
        Ok(event)
    }

    /// Fails writes past their deadline and retires a connection that fell silent.
    fn expire_writes(&mut self) {
        let now = Instant::now();
        let mut dead = false;
        for pending in self
            .outstanding
            .extract_if(.., |pending| pending.deadline <= now)
        {
            if !pending.heard {
                // Writes that were waiting side by side are one sign of silence, not two.
                dead |= self.silent_since.is_some_and(|since| pending.sent >= since);
                self.silent_since.get_or_insert(now);
            }
            let key = pending.write.key();
            tracing::warn!(
                device = %key.device,
                property = %key.name,
                connection_kept = !dead,
                "INDI driver did not acknowledge a write"
            );
            let _ = pending.reply.send(Err(WriteError::Timeout));
        }
        if dead {
            self.close();
        }
    }

    /// Writes to an advertised property and drives the session until the driver answers.
    #[cfg(test)]
    async fn write_property(
        &mut self,
        key: &PropertyKey,
        values: impl IntoIterator<Item = (String, MemberValue)>,
        timeout: Duration,
    ) -> Result<(), WriteError> {
        let mut reply = self.start_write(key, values, timeout).await?;
        loop {
            tokio::select! {
                biased;
                result = &mut reply => return result.unwrap(),
                _ = self.next_event() => {}
            }
        }
    }

    /// Applies control frames in order until one produces an event or the stream ends.
    ///
    /// Unknown vectors and redundant deletes are skipped. Framing and I/O errors close the
    /// connection. Complete frames with invalid or unsupported content are reported as ignored.
    pub async fn next_event(&mut self) -> Result<Option<ControlEvent>, ReceiveError> {
        loop {
            self.expire_writes();
            let deadline = self
                .outstanding
                .iter()
                .map(|pending| pending.deadline)
                .min();
            let Some(reader) = &mut self.reader else {
                return Ok(None);
            };
            let frame = match deadline {
                Some(deadline) => match timeout_at(deadline, reader.next_frame()).await {
                    Ok(frame) => frame,
                    Err(_) => continue,
                },
                None => reader.next_frame().await,
            };
            match frame {
                Ok(Some(frame)) => match self.receive(&frame) {
                    Ok(Some(event)) => return Ok(Some(event)),
                    Ok(None) => {}
                    Err(error) => return Ok(Some(ControlEvent::Ignored(error))),
                },
                Ok(None) => self.close(),
                Err(error) => {
                    self.close();
                    return Err(error);
                }
            }
        }
    }

    fn apply(&mut self, message: ServerMessage) -> Option<ControlEvent> {
        match message {
            ServerMessage::Define(definition) => {
                let key = definition.key.clone();
                self.properties.define(definition);
                Some(ControlEvent::Defined(key))
            }
            ServerMessage::Set { update, .. } => {
                let key = update.key.clone();
                self.properties
                    .update(update)
                    .then_some(ControlEvent::Updated(key))
            }
            ServerMessage::Delete { device, name } => self
                .properties
                .delete(&device, name.as_deref())
                .then_some(ControlEvent::Deleted { device, name }),
            ServerMessage::Message {
                device,
                timestamp,
                text,
            } => Some(ControlEvent::Notice {
                device,
                timestamp,
                text,
            }),
        }
    }
}

/// Closes the session when a command was cut off, because the stream is then unusable.
struct SendGuard<'a, S: AsyncRead + AsyncWrite + Unpin> {
    session: &'a mut ControlSession<S>,
    complete: bool,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Drop for SendGuard<'_, S> {
    fn drop(&mut self) {
        if !self.complete {
            self.session.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, DuplexStream, duplex};

    use super::*;
    use crate::property::{MemberValue, PropertyState};

    #[tokio::test(start_paused = true)]
    async fn waits_for_the_requested_driver_even_when_other_devices_are_present() {
        let (mut session, mut driver) = session().await;
        driver.write_all(br#"<defTextVector device="Mount" name="DRIVER_INFO"><defText name="DRIVER_EXEC">indi_mount</defText></defTextVector>"#).await.unwrap();
        assert!(matches!(
            session
                .wait_for_driver("indi_camera", Duration::from_millis(10))
                .await,
            Err(DriverDiscoveryError::Timeout)
        ));
        driver.write_all(br#"<defTextVector device="Camera" name="DRIVER_INFO"><defText name="DRIVER_EXEC">indi_camera</defText></defTextVector>"#).await.unwrap();
        let ready = session
            .wait_for_driver("/usr/bin/indi_camera", Duration::from_millis(10))
            .await
            .unwrap();
        assert_eq!(ready, "Camera");
        assert!(session.properties().get("Mount", "DRIVER_INFO").is_some());
    }

    async fn session() -> (ControlSession<DuplexStream>, DuplexStream) {
        let (client, mut driver) = duplex(512);
        let session = ControlSession::start(client, 512).await.unwrap();
        let mut request = [0; b"<getProperties version=\"1.7\"/>".len()];
        driver.read_exact(&mut request).await.unwrap();
        assert_eq!(&request, b"<getProperties version=\"1.7\"/>");
        (session, driver)
    }

    #[tokio::test]
    async fn applies_control_frames_in_order_and_ignores_blob_traffic() {
        let (mut session, mut driver) = session().await;
        driver.write_all(br#"
            <setNumberVector device="Mount" name="RA"/>
            <defNumberVector device="Mount" name="RA"><defNumber name="value">1</defNumber></defNumberVector>
            <setBLOBVector device="Camera" name="CCD1"><oneBLOB name="image">data</oneBLOB></setBLOBVector>
            <setNumberVector device="Mount" name="RA" state="Ok"><oneNumber name="value">2</oneNumber></setNumberVector>
            <delProperty device="Mount"/>
        "#).await.unwrap();
        assert!(matches!(
            session.next_event().await.unwrap(),
            Some(ControlEvent::Defined(_))
        ));
        assert!(matches!(
            session.next_event().await.unwrap(),
            Some(ControlEvent::Ignored(DecodeError::Unsupported(name))) if name == "setBLOBVector"
        ));
        assert!(matches!(
            session.next_event().await.unwrap(),
            Some(ControlEvent::Updated(_))
        ));
        let vector = session.properties().get("Mount", "RA").unwrap();
        assert_eq!(vector.state, PropertyState::Ok);
        assert_eq!(vector.members[0].value, MemberValue::Number(2.0));
        assert!(matches!(
            session.next_event().await.unwrap(),
            Some(ControlEvent::Deleted { name: None, .. })
        ));
        assert_eq!(session.properties().iter().count(), 0);
    }

    #[tokio::test]
    async fn retires_properties_on_truncation_and_clean_eof() {
        for trailing in [b"<message".as_slice(), b""] {
            let (mut session, mut driver) = session().await;
            driver
                .write_all(br#"<defTextVector device="Mount" name="INFO"/>"#)
                .await
                .unwrap();
            driver.write_all(trailing).await.unwrap();
            drop(driver);
            assert!(matches!(
                session.next_event().await.unwrap(),
                Some(ControlEvent::Defined(_))
            ));
            assert_eq!(session.properties().iter().count(), 1);
            let ending = session.next_event().await;
            if trailing.is_empty() {
                assert!(ending.unwrap().is_none());
            } else {
                assert!(matches!(ending, Err(ReceiveError::Truncated)));
            }
            assert_eq!(session.properties().iter().count(), 0);
            assert!(session.next_event().await.unwrap().is_none());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn buffered_update_cannot_acknowledge_a_later_write() {
        let (mut session, mut driver) = session().await;
        driver.write_all(br#"
            <defTextVector device="Mount" name="INFO" perm="rw"><defText name="SITE">Old</defText></defTextVector>
            <setTextVector device="Mount" name="INFO" state="Ok"><oneText name="SITE">New</oneText></setTextVector>
        "#).await.unwrap();
        session.next_event().await.unwrap().unwrap();
        let key = PropertyKey {
            device: "Mount".into(),
            name: "INFO".into(),
        };
        let error = session
            .write_property(
                &key,
                [("SITE".into(), MemberValue::Text("New".into()))],
                Duration::from_secs(1),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, WriteError::Timeout));
        // The other devices on this connection stay usable.
        assert!(session.is_open());
        assert_eq!(session.properties().iter().count(), 1);

        // A server that says nothing at all is retired, so that recovery can start.
        let error = session
            .write_property(
                &key,
                [("SITE".into(), MemberValue::Text("Newer".into()))],
                Duration::from_secs(1),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, WriteError::Timeout));
        assert!(!session.is_open());
    }

    #[tokio::test]
    async fn writes_a_vector_and_applies_the_live_reply() {
        let (mut session, mut driver) = session().await;
        driver.write_all(br#"<defTextVector device="Mount" name="INFO" perm="rw"><defText name="SITE">Old</defText></defTextVector>"#).await.unwrap();
        session.next_event().await.unwrap().unwrap();
        let key = PropertyKey {
            device: "Mount".into(),
            name: "INFO".into(),
        };
        let write = session.write_property(
            &key,
            [("SITE".into(), MemberValue::Text("New".into()))],
            Duration::from_secs(1),
        );
        let reply = async {
            const COMMAND: &[u8] = br#"<newTextVector device="Mount" name="INFO"><oneText name="SITE">New</oneText></newTextVector>"#;
            let mut request = [0; COMMAND.len()];
            driver.read_exact(&mut request).await.unwrap();
            assert_eq!(&request, COMMAND);
            driver.write_all(br#"<setTextVector device="Mount" name="INFO" state="Ok"><oneText name="SITE">New</oneText></setTextVector>"#).await.unwrap();
        };
        let (written, ()) = tokio::join!(write, reply);
        written.unwrap();
        assert_eq!(
            session.properties().get("Mount", "INFO").unwrap().members[0].value,
            MemberValue::Text("New".into())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_unanswered_write_does_not_delay_a_stop_on_another_device() {
        let (mut session, mut driver) = session().await;
        driver.write_all(br#"
            <defNumberVector device="Camera" name="GAIN" perm="rw"><defNumber name="V">1</defNumber></defNumberVector>
            <defSwitchVector device="Mount" name="TELESCOPE_ABORT_MOTION" perm="rw" rule="AtMostOne"><defSwitch name="ABORT">Off</defSwitch></defSwitchVector>
        "#).await.unwrap();
        session.next_event().await.unwrap().unwrap();
        session.next_event().await.unwrap().unwrap();
        let key = |device: &str, name: &str| PropertyKey {
            device: device.into(),
            name: name.into(),
        };
        let gain = key("Camera", "GAIN");
        let limit = Duration::from_secs(5);
        let started = Instant::now();
        let mut slow = session
            .start_write(&gain, [("V".into(), MemberValue::Number(2.0))], limit)
            .await
            .unwrap();
        let abort = key("Mount", "TELESCOPE_ABORT_MOTION");
        let mut stop = session
            .start_write(&abort, [("ABORT".into(), MemberValue::Switch(true))], limit)
            .await
            .unwrap();
        driver.write_all(br#"<setSwitchVector device="Mount" name="TELESCOPE_ABORT_MOTION" state="Ok"><oneSwitch name="ABORT">Off</oneSwitch></setSwitchVector>"#).await.unwrap();
        session.next_event().await.unwrap().unwrap();
        stop.try_recv().unwrap().unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(slow.try_recv().is_err());

        // Only the unanswered write fails, at its own deadline.
        let idle = tokio::time::timeout(Duration::from_secs(6), session.next_event()).await;
        assert!(idle.is_err());
        assert!(matches!(slow.try_recv(), Ok(Err(WriteError::Timeout))));
        assert!(session.is_open());

        // Losing the connection fails what is still outstanding.
        let mut lost = session
            .start_write(&gain, [("V".into(), MemberValue::Number(3.0))], limit)
            .await
            .unwrap();
        drop(driver);
        assert!(session.next_event().await.unwrap().is_none());
        assert!(matches!(lost.try_recv(), Ok(Err(WriteError::Disconnected))));
    }
}
