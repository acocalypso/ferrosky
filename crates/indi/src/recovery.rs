// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/INDIClient.cs

//! Bounded recovery of INDI control connections.

use std::collections::VecDeque;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::{Instant, sleep_until};

use crate::connection::TransportError;
use crate::property::{MemberValue, PropertyKey, PropertyStore};
use crate::session::{ConnectError, ControlEvent, ControlSession, PendingWrite, WriteError};
use crate::transport::ReceiveError;

const MAX_RECOVERIES: usize = 3;
const RECOVERY_WINDOW: Duration = Duration::from_secs(600);
const MAX_ATTEMPTS: u32 = 10;
const RETRY_STEP: Duration = Duration::from_millis(100);

/// Monotonically increasing connection identity within a recovering session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Generation(pub(crate) u64);

/// An ordered change observed by a recovering control session.
#[derive(Debug)]
pub enum RecoveryEvent {
    /// A server event from the current generation.
    Control {
        /// Connection that supplied the event.
        generation: Generation,
        /// Event already applied to the current property store.
        event: ControlEvent,
    },
    /// A connection ended and its properties have been invalidated.
    Lost {
        /// Connection that ended.
        generation: Generation,
        /// Read error, or none for EOF.
        error: Option<ReceiveError>,
        /// Whether the rolling budget permits another recovery.
        recovering: bool,
    },
    /// A new control connection opened and requested fresh discovery.
    Restored(Generation),
    /// The current recovery exhausted its connection attempts.
    RecoveryFailed(ConnectError),
}

/// An operation could not use its original control connection.
#[derive(Debug, thiserror::Error)]
pub enum OperationError {
    /// No usable control connection is open.
    #[error("the INDI control connection is closed")]
    Disconnected,
    /// The operation was issued for a retired connection.
    #[error("the INDI connection changed; reconnect the equipment before sending commands")]
    StaleGeneration,
    /// A property write failed on the current connection.
    #[error(transparent)]
    Write(#[from] WriteError),
    /// Transport configuration failed on the current connection.
    #[error(transparent)]
    Configure(#[from] TransportError),
}

type PendingConnection<S> =
    Pin<Box<dyn Future<Output = Result<ControlSession<S>, ConnectError>> + Send>>;

struct Retry<S> {
    attempt: u32,
    due: Instant,
    opening: Option<PendingConnection<S>>,
}

/// Drives one remote INDI connection at a time and tracks its generation.
///
/// Each recovery starts with an empty property store. Callers use the loss notification to
/// discard stale work and explicitly reconnect equipment after discovery.
pub struct RemoteSession {
    control: Recovering<TcpStream>,
    address: SocketAddr,
    max_frame_bytes: usize,
    timeout: Duration,
}

impl RemoteSession {
    /// Opens the initial control connection. Initial failures are returned directly.
    pub async fn connect(
        address: SocketAddr,
        max_frame_bytes: usize,
        timeout: Duration,
    ) -> Result<Self, ConnectError> {
        let session = ControlSession::connect(address, max_frame_bytes, timeout).await?;
        Ok(Self {
            control: Recovering::new(session),
            address,
            max_frame_bytes,
            timeout,
        })
    }

    /// Reads the next event or returns none after permanent loss or explicit closure.
    ///
    /// Cancelling this call preserves the current generation and retry schedule.
    pub async fn next_event(&mut self) -> Option<RecoveryEvent> {
        let (address, max_frame_bytes, timeout) =
            (self.address, self.max_frame_bytes, self.timeout);
        self.control
            .next_with(move || ControlSession::connect(address, max_frame_bytes, timeout))
            .await
    }

    /// Returns the active connection's generation and properties, if connected.
    pub fn properties(&self) -> Option<(Generation, &PropertyStore)> {
        self.control.properties()
    }

    /// Sends a write only on the generation the caller is using, without awaiting its reply.
    ///
    /// Keep driving [`Self::next_event`] to resolve the reply.
    pub(crate) async fn start_write(
        &mut self,
        generation: Generation,
        key: &PropertyKey,
        values: Vec<(String, MemberValue)>,
        timeout: Duration,
    ) -> Result<PendingWrite, OperationError> {
        Ok(self
            .control
            .current(generation)?
            .start_write(key, values, timeout)
            .await?)
    }

    /// Drops the connection and cancels pending recovery.
    pub fn close(&mut self) {
        self.control.session = None;
        self.control.retry = None;
    }
}

struct Recovering<S> {
    session: Option<ControlSession<S>>,
    generation: Generation,
    recoveries: VecDeque<Instant>,
    retry: Option<Retry<S>>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Recovering<S> {
    fn new(session: ControlSession<S>) -> Self {
        Self {
            session: Some(session),
            generation: Generation(1),
            recoveries: VecDeque::with_capacity(MAX_RECOVERIES),
            retry: None,
        }
    }

    fn properties(&self) -> Option<(Generation, &PropertyStore)> {
        self.session
            .as_ref()
            .filter(|session| session.is_open())
            .map(|session| (self.generation, session.properties()))
    }

    fn current(
        &mut self,
        generation: Generation,
    ) -> Result<&mut ControlSession<S>, OperationError> {
        if generation != self.generation {
            return Err(OperationError::StaleGeneration);
        }
        self.session
            .as_mut()
            .filter(|session| session.is_open())
            .ok_or(OperationError::Disconnected)
    }

    async fn next_with<
        F: Future<Output = Result<ControlSession<S>, ConnectError>> + Send + 'static,
    >(
        &mut self,
        mut connect: impl FnMut() -> F + Send,
    ) -> Option<RecoveryEvent> {
        if let Some(session) = &mut self.session {
            let error = match session.next_event().await {
                Ok(Some(event)) => {
                    return Some(RecoveryEvent::Control {
                        generation: self.generation,
                        event,
                    });
                }
                Ok(None) => None,
                Err(error) => Some(error),
            };
            self.session = None;
            self.record_loss(Instant::now());
            tracing::warn!(
                reason = %error.as_ref().map_or_else(|| "closed".to_owned(), ToString::to_string),
                recovering = self.retry.is_some(),
                "INDI control connection lost"
            );
            return Some(RecoveryEvent::Lost {
                generation: self.generation,
                error,
                recovering: self.retry.is_some(),
            });
        }

        while let Some(retry) = &mut self.retry {
            sleep_until(retry.due).await;
            let opening = retry.opening.get_or_insert_with(|| Box::pin(connect()));
            match opening.await {
                Ok(session) => {
                    self.retry = None;
                    self.generation.0 += 1;
                    self.session = Some(session);
                    return Some(RecoveryEvent::Restored(self.generation));
                }
                Err(error) if retry.attempt == MAX_ATTEMPTS => {
                    self.retry = None;
                    return Some(RecoveryEvent::RecoveryFailed(error));
                }
                Err(_) => {
                    retry.opening = None;
                    retry.attempt += 1;
                    retry.due = Instant::now() + RETRY_STEP * retry.attempt;
                }
            }
        }
        None
    }

    fn record_loss(&mut self, now: Instant) {
        while self
            .recoveries
            .front()
            .is_some_and(|old| now.duration_since(*old) > RECOVERY_WINDOW)
        {
            self.recoveries.pop_front();
        }
        if self.recoveries.len() < MAX_RECOVERIES {
            self.recoveries.push_back(now);
            self.retry = Some(Retry {
                attempt: 1,
                due: now + RETRY_STEP,
                opening: None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use tokio::io::{AsyncWriteExt, DuplexStream, duplex};

    use super::*;

    async fn connection() -> (ControlSession<DuplexStream>, DuplexStream) {
        let (client, server) = duplex(256);
        let session = ControlSession::start(client, 512).await.unwrap();
        (session, server)
    }

    #[tokio::test(start_paused = true)]
    async fn invalidates_properties_and_publishes_new_generation_before_discovery() {
        let (first, mut first_peer) = connection().await;
        let mut state = Recovering::new(first);
        first_peer
            .write_all(br#"<defTextVector device="Mount" name="OLD"/>"#)
            .await
            .unwrap();
        assert!(matches!(
            state
                .next_with(|| async { panic!("already connected") })
                .await,
            Some(RecoveryEvent::Control {
                generation: Generation(1),
                event: ControlEvent::Defined(_)
            })
        ));
        assert!(state.properties().unwrap().1.get("Mount", "OLD").is_some());
        drop(first_peer);

        assert!(matches!(
            state
                .next_with(|| async { panic!("loss must be observed first") })
                .await,
            Some(RecoveryEvent::Lost {
                generation: Generation(1),
                recovering: true,
                error: None
            })
        ));
        assert!(state.properties().is_none());
        assert!(matches!(
            state.current(Generation(1)),
            Err(OperationError::Disconnected)
        ));

        let (second, mut second_peer) = connection().await;
        second_peer
            .write_all(br#"<defTextVector device="Mount" name="NEW"/>"#)
            .await
            .unwrap();
        let mut second = Some(second);
        let mut attempts = 0;
        let start = Instant::now();
        let event = state
            .next_with(|| {
                attempts += 1;
                if attempts == 1 {
                    return std::future::ready(Err(io::Error::from(
                        io::ErrorKind::ConnectionRefused,
                    )
                    .into()));
                }
                std::future::ready(Ok(second.take().unwrap()))
            })
            .await;
        assert!(matches!(
            event,
            Some(RecoveryEvent::Restored(Generation(2)))
        ));
        assert!(matches!(
            state.current(Generation(1)),
            Err(OperationError::StaleGeneration)
        ));
        assert!(state.current(Generation(2)).is_ok());
        assert_eq!(start.elapsed(), Duration::from_millis(300));
        assert_eq!(state.properties().unwrap().1.iter().count(), 0);
        assert!(matches!(
            state
                .next_with(|| async { panic!("already restored") })
                .await,
            Some(RecoveryEvent::Control {
                generation: Generation(2),
                event: ControlEvent::Defined(_)
            })
        ));
        assert!(state.properties().unwrap().1.get("Mount", "NEW").is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn stops_retries_after_ten_attempts() {
        let (session, peer) = connection().await;
        let mut state = Recovering::new(session);
        drop(peer);
        state
            .next_with(|| async { panic!("loss must be observed first") })
            .await;
        let mut attempts = 0;
        let start = Instant::now();
        let event = state
            .next_with(|| {
                attempts += 1;
                std::future::ready(Err(ConnectError::Timeout))
            })
            .await;
        assert!(matches!(
            event,
            Some(RecoveryEvent::RecoveryFailed(ConnectError::Timeout))
        ));
        assert_eq!(attempts, MAX_ATTEMPTS);
        assert_eq!(start.elapsed(), Duration::from_millis(5500));
        assert!(
            state
                .next_with(|| async { panic!("retry budget exhausted") })
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn limits_recovery_in_a_rolling_window() {
        let (session, _peer) = connection().await;
        let mut state = Recovering::new(session);
        let start = Instant::now();
        for _ in 0..MAX_RECOVERIES {
            state.record_loss(start);
            assert!(state.retry.take().is_some());
        }
        state.record_loss(start + RECOVERY_WINDOW);
        assert!(state.retry.is_none());
        state.record_loss(start + RECOVERY_WINDOW + Duration::from_millis(1));
        assert!(state.retry.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn resumes_a_connection_attempt_after_a_control_read_is_cancelled() {
        let (session, peer) = connection().await;
        let mut state = Recovering::new(session);
        drop(peer);
        state
            .next_with(|| async { panic!("loss must be observed first") })
            .await;

        let (replacement, _peer) = connection().await;
        let mut replacement = Some(replacement);
        let start = Instant::now();
        tokio::select! {
            event = state.next_with(|| {
                let replacement = replacement.take().unwrap();
                async move {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    Ok(replacement)
                }
            }) => panic!("connection should still be opening: {event:?}"),
            () = tokio::time::sleep(Duration::from_millis(150)) => {}
        }
        let restored = state
            .next_with(|| async { panic!("continue the pending open") })
            .await;
        assert!(matches!(restored, Some(RecoveryEvent::Restored(_))));
        assert_eq!(start.elapsed(), Duration::from_millis(200));
    }
}
