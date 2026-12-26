// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A scripted INDI driver on a loopback socket, for driver tests.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use crate::client::ControlClient;
use crate::recovery::RemoteSession;
use crate::transport::FrameReader;

/// A connected `CONNECTION` vector of the device `Rig`.
pub(crate) const CONNECTED: &str = r#"<defSwitchVector device="Rig" name="CONNECTION" state="Ok" perm="rw" rule="OneOfMany"><defSwitch name="CONNECT">On</defSwitch><defSwitch name="DISCONNECT">Off</defSwitch></defSwitchVector>"#;

/// The driver side of one control connection.
pub(crate) struct MockDriver {
    /// Client connected to this driver.
    pub(crate) client: ControlClient,
    writes: Arc<Mutex<Vec<String>>>,
    outgoing: mpsc::UnboundedSender<String>,
}

impl MockDriver {
    /// Sends `definitions` and answers every client write with the text `reply` returns.
    pub(crate) async fn start(
        definitions: &str,
        reply: impl Fn(&str) -> String + Send + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let connect = RemoteSession::connect(
            listener.local_addr().unwrap(),
            65536,
            Duration::from_secs(5),
        );
        let (session, accepted) = tokio::join!(connect, listener.accept());
        let client = ControlClient::start(session.unwrap());
        let mut socket = FrameReader::new(accepted.unwrap().0, 65536);
        let writes = Arc::new(Mutex::new(Vec::new()));
        let (outgoing, mut messages) = mpsc::unbounded_channel::<String>();
        outgoing.send(format!("{CONNECTED}{definitions}")).unwrap();
        let log = writes.clone();
        tokio::spawn(async move {
            loop {
                let text = tokio::select! {
                    Some(message) = messages.recv() => message,
                    frame = socket.next_frame() => {
                        let Ok(Some(frame)) = frame else { return };
                        let frame = String::from_utf8(frame.to_vec()).unwrap();
                        if !frame.starts_with("<new") {
                            continue;
                        }
                        let answer = reply(&frame);
                        log.lock().unwrap().push(frame);
                        answer
                    }
                };
                if socket
                    .stream_mut()
                    .write_all(text.as_bytes())
                    .await
                    .is_err()
                {
                    return;
                }
            }
        });
        Self {
            client,
            writes,
            outgoing,
        }
    }

    /// Sends a driver update and gives the client time to apply it.
    pub(crate) async fn send(&self, message: &str) {
        self.outgoing.send(message.to_owned()).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    /// Selections and numbers written so far, as `VECTOR.MEMBER` or `VECTOR.MEMBER=number`.
    pub(crate) fn writes(&self) -> Vec<String> {
        self.writes
            .lock()
            .unwrap()
            .iter()
            .map(|frame| written(frame))
            .collect()
    }
}

/// An `Ok` or other reply that echoes a client write.
pub(crate) fn echo(frame: &str, state: &str) -> String {
    frame
        .replace("<new", "<set")
        .replace("</new", "</set")
        .replacen(" name=", &format!(r#" state="{state}" name="#), 1)
}

fn written(frame: &str) -> String {
    let after = |text: &str, start: &str, end: char| {
        text.split_once(start)
            .and_then(|(_, rest)| rest.split_once(end))
            .map_or_else(String::new, |(value, _)| value.to_owned())
    };
    let vector = after(frame, r#" name=""#, '"');
    let members: Vec<_> = frame
        .split("<one")
        .skip(1)
        .filter_map(|member| {
            let name = after(member, r#" name=""#, '"');
            match after(member, ">", '<').as_str() {
                "Off" => None,
                "On" => Some(format!("{vector}.{name}")),
                value => Some(format!("{vector}.{name}={value}")),
            }
        })
        .collect();
    members.join(",")
}
