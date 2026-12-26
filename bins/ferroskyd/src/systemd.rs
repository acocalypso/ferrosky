// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! systemd readiness and watchdog notification from the daemon process.

use std::{
    ffi::{OsStr, OsString},
    io,
    os::{
        linux::net::SocketAddrExt as _,
        unix::{
            ffi::OsStrExt as _,
            net::{SocketAddr, UnixDatagram},
        },
    },
    path::Path,
    time::Duration,
};

pub(super) struct Systemd {
    socket: UnixDatagram,
    heartbeat: Option<Duration>,
}

impl Systemd {
    pub(super) fn from_env() -> io::Result<Option<Self>> {
        let Some(addr) = std::env::var_os("NOTIFY_SOCKET") else {
            return Ok(None);
        };
        let usec = std::env::var_os("WATCHDOG_USEC");
        let pid = std::env::var_os("WATCHDOG_PID");
        Self::connect(&addr, watchdog_interval(usec, pid, std::process::id())).map(Some)
    }

    fn connect(addr: &OsStr, heartbeat: Option<Duration>) -> io::Result<Self> {
        let socket = UnixDatagram::unbound()?;
        socket.set_nonblocking(true)?;
        if let Some(name) = addr.as_bytes().strip_prefix(b"@") {
            socket.connect_addr(&SocketAddr::from_abstract_name(name)?)?;
        } else {
            let path = Path::new(addr);
            if !path.is_absolute() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "NOTIFY_SOCKET must be an absolute path or start with @",
                ));
            }
            socket.connect(path)?;
        }
        Ok(Self { socket, heartbeat })
    }

    pub(super) fn ready(
        self,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> io::Result<()> {
        self.socket.send(b"READY=1")?;
        tokio::spawn(self.watch(shutdown));
        Ok(())
    }

    async fn watch(self, shutdown: impl Future<Output = ()>) {
        if let Some(period) = self.heartbeat {
            let start = tokio::time::Instant::now() + period;
            let mut ticker = tokio::time::interval_at(start, period);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            tokio::pin!(shutdown);
            loop {
                tokio::select! {
                    biased;
                    () = &mut shutdown => break,
                    _ = ticker.tick() => {
                        if let Err(error) = self.socket.send(b"WATCHDOG=1") {
                            tracing::warn!(%error, "systemd watchdog notification failed");
                        }
                    }
                }
            }
        } else {
            shutdown.await;
        }
        if let Err(error) = self.socket.send(b"STOPPING=1") {
            tracing::warn!(%error, "systemd shutdown notification failed");
        }
    }
}

fn watchdog_interval(
    usec: Option<OsString>,
    pid: Option<OsString>,
    self_pid: u32,
) -> Option<Duration> {
    if let Some(pid) = pid
        && pid.to_str()?.parse::<u32>().ok()? != self_pid
    {
        return None;
    }
    let usec = usec?.to_str()?.parse::<u64>().ok()?;
    (usec != 0).then(|| Duration::from_micros((usec / 2).max(1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watchdog_checks_target_pid_and_uses_half_the_limit() {
        assert_eq!(
            watchdog_interval(Some("30000000".into()), Some("42".into()), 42),
            Some(Duration::from_secs(15))
        );
        assert_eq!(
            watchdog_interval(Some("30000000".into()), Some("41".into()), 42),
            None
        );
        assert_eq!(watchdog_interval(Some("0".into()), None, 42), None);
    }

    #[tokio::test]
    async fn sends_ready_heartbeat_and_stopping_without_a_systemd_manager() {
        let name = format!("ferrosky-test-notify-{}", std::process::id());
        let addr = SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
        let receiver = UnixDatagram::bind_addr(&addr).unwrap();
        receiver.set_nonblocking(true).unwrap();
        let receiver = tokio::net::UnixDatagram::from_std(receiver).unwrap();
        let sender = Systemd::connect(
            OsStr::new(&format!("@{name}")),
            Some(Duration::from_millis(20)),
        )
        .unwrap();
        let (stop, shutdown) = tokio::sync::oneshot::channel();
        sender
            .ready(async move {
                let _ = shutdown.await;
            })
            .unwrap();
        let mut buf = [0; 32];
        let got = receiver.recv(&mut buf).await.unwrap();
        assert_eq!(&buf[..got], b"READY=1");
        let got = tokio::time::timeout(Duration::from_secs(2), receiver.recv(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf[..got], b"WATCHDOG=1");
        stop.send(()).unwrap();
        loop {
            let got = tokio::time::timeout(Duration::from_secs(2), receiver.recv(&mut buf))
                .await
                .unwrap()
                .unwrap();
            if &buf[..got] != b"WATCHDOG=1" {
                assert_eq!(&buf[..got], b"STOPPING=1");
                break;
            }
        }
    }
}
