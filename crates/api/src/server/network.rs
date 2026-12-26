// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Network listeners of the web interface. A daemon started by the desktop app listens on this
//! computer only; while the web interface is shared, [`follow`] also opens the port on the
//! computer's network addresses. Switching it off closes them and cuts every connection that
//! came in through them, including open WebSockets.

use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use axum::Router;
use axum::extract::connect_info::Connected;
use axum::extract::{ConnectInfo, Request};
use axum::middleware::Next;
use axum::response::Response;
use axum::serve::{IncomingStream, Listener};
use ferrosky_app::web::{WebInterface, WebReport};
use ferrosky_app::{InstanceIdentity, discovery::MdnsAdvertisement};
use ferrosky_core::CancellationToken;
use ferrosky_proto::InstanceRole;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// How often changed network addresses (a new Wi-Fi, a new lease) are looked for.
const RESCAN: Duration = Duration::from_secs(10);

/// A separately started daemon already has LAN sockets. Follow web sharing
/// even if the GUI attaches after startup and no dynamic listeners are needed.
pub(super) async fn announce_shared_api(
    core: ferrosky_app::CoreHandle,
    bound: Vec<SocketAddr>,
    tls: bool,
) -> io::Result<()> {
    let mut choice = core.web().watch();
    let stop = core.shutdown_token();
    let mut announcement: Option<MdnsAdvertisement> = None;
    loop {
        let enabled = choice.borrow_and_update().settings.enabled;
        if enabled && announcement.is_none() && core.web().served().is_some() {
            match MdnsAdvertisement::start(core.instance(), core.role(), bound.clone(), tls).await {
                Ok(handle) => announcement = handle,
                Err(error) => tracing::warn!(%error, "web discovery unavailable"),
            }
        } else if !enabled && let Some(old) = announcement.take() {
            let _ = old.shutdown().await;
        }
        tokio::select! {
            () = stop.cancelled() => break,
            changed = choice.changed() => if changed.is_err() { break },
            () = tokio::time::sleep(RESCAN), if enabled && announcement.is_none() => {}
        }
    }
    if let Some(old) = announcement {
        let _ = old.shutdown().await;
    }
    Ok(())
}

/// This computer's IPv4 addresses on its networks, the one of the default route first.
pub(crate) fn lan_addresses() -> Vec<IpAddr> {
    let mut found: Vec<IpAddr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .map(|interface| interface.ip())
        .filter(|ip| {
            matches!(ip, IpAddr::V4(v4)
                if !v4.is_loopback() && !v4.is_link_local() && !v4.is_unspecified())
        })
        .collect();
    let first = default_address();
    found.sort_by_key(|ip| (Some(*ip) != first, *ip));
    found.dedup();
    found
}

/// The address the system would use for a distant host. Connecting a UDP socket sends nothing.
fn default_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // A documentation address (RFC 5737).
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// Open and close the network listeners as the switch says, until `stop`.
pub(super) async fn follow(
    web: Arc<WebInterface>,
    app: Router,
    port: u16,
    stop: CancellationToken,
    addresses: fn() -> Vec<IpAddr>,
    identity: Option<(InstanceIdentity, InstanceRole)>,
) -> io::Result<()> {
    let app = app.layer(axum::middleware::from_fn(name_peer));
    let mut choice = web.watch();
    let mut announced = Vec::new();
    let mut advertisement: Option<MdnsAdvertisement> = None;
    let mut open: BTreeMap<IpAddr, (CancellationToken, JoinHandle<()>)> = BTreeMap::new();
    loop {
        let state = *choice.borrow_and_update();
        let shared = state.settings.enabled && state.settings.network;
        let wanted = if shared {
            tokio::task::spawn_blocking(addresses)
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        open.retain(|ip, (cut, task)| {
            let keep = wanted.contains(ip) && !task.is_finished();
            if !keep {
                cut.cancel();
            }
            keep
        });
        let mut error = None;
        for ip in &wanted {
            if open.contains_key(ip) {
                continue;
            }
            match TcpListener::bind((*ip, port)).await {
                Ok(listener) => {
                    tracing::info!(%ip, port, "web interface opened to the network");
                    let cut = stop.child_token();
                    let task = tokio::spawn(serve(app.clone(), listener, cut.clone()));
                    open.insert(*ip, (cut, task));
                }
                Err(e) => {
                    tracing::warn!(%ip, port, error = %e, "cannot open the web interface address");
                    error = Some(format!("{ip}:{port}: {e}"));
                }
            }
        }
        let bound: Vec<_> = wanted
            .iter()
            .filter(|ip| open.contains_key(ip))
            .map(|ip| SocketAddr::new(*ip, port))
            .collect();
        // The desktop daemon starts on loopback. Only advertise successfully shared
        // sockets, and withdraw them on unshare or an interface change.
        if let Some((instance, role)) = &identity
            && announced != bound
        {
            if let Some(old) = advertisement.take()
                && let Err(error) = old.shutdown().await
            {
                tracing::warn!(%error, "could not withdraw web announcement");
            }
            announced.clear();
            if !bound.is_empty() {
                match MdnsAdvertisement::start(instance, *role, bound.clone(), false).await {
                    Ok(handle) => {
                        advertisement = handle;
                        announced.clone_from(&bound);
                    }
                    Err(error) => tracing::warn!(%error, "web discovery unavailable"),
                }
            }
        }
        web.report(WebReport {
            revision: state.revision,
            managed: true,
            addresses: bound,
            error,
        });
        tokio::select! {
            () = stop.cancelled() => break,
            changed = choice.changed() => if changed.is_err() { break },
            () = tokio::time::sleep(RESCAN), if shared => {}
        }
    }
    for (_, (cut, task)) in open {
        cut.cancel();
        let _ = tokio::time::timeout(ferrosky_app::shutdown::SERVER_GRACE, task).await;
    }
    Ok(())
}

async fn serve(app: Router, listener: TcpListener, cut: CancellationToken) {
    let listener = CutListener {
        inner: listener,
        cut: cut.clone(),
    };
    let service = app.into_make_service_with_connect_info::<NetworkPeer>();
    if let Err(error) = axum::serve(listener, service)
        .with_graceful_shutdown(cut.cancelled_owned())
        .await
    {
        tracing::warn!(%error, "a web interface listener ended");
    }
}

/// The peer of a connection through a [`CutListener`].
#[derive(Clone, Copy)]
struct NetworkPeer(SocketAddr);

impl Connected<IncomingStream<'_, CutListener>> for NetworkPeer {
    fn connect_info(stream: IncomingStream<'_, CutListener>) -> Self {
        Self(*stream.remote_addr())
    }
}

/// Give the routes the peer address in the form the main listeners use.
async fn name_peer(mut request: Request, next: Next) -> Response {
    if let Some(ConnectInfo(NetworkPeer(peer))) = request.extensions().get().copied() {
        request.extensions_mut().insert(ConnectInfo(peer));
    }
    next.run(request).await
}

/// A listener whose connections all end when `cut` is cancelled.
struct CutListener {
    inner: TcpListener,
    cut: CancellationToken,
}

impl Listener for CutListener {
    type Io = CutStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let (io, peer) = Listener::accept(&mut self.inner).await;
        let stream = CutStream {
            io,
            cut: Some(Box::pin(self.cut.clone().cancelled_owned())),
        };
        (stream, peer)
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

struct CutStream {
    io: TcpStream,
    /// `None` once the connection has been cut.
    cut: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
}

impl CutStream {
    fn check(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        if let Some(cut) = &mut self.cut
            && cut.as_mut().poll(cx).is_pending()
        {
            return Ok(());
        }
        self.cut = None;
        Err(io::ErrorKind::ConnectionAborted.into())
    }
}

impl AsyncRead for CutStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.check(cx)?;
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl AsyncWrite for CutStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.check(cx)?;
        Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(cx)?;
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(Pin::new(&mut self.io).poll_shutdown(cx))?;
        Poll::Ready(Ok(()))
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;
    use axum::routing::get;
    use ferrosky_app::web::WebSettings;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    // The whole 127.0.0.0/8 network is this computer on Windows and Linux, so the test opens
    // nothing to the outside.
    const STAND_IN: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);

    fn stand_in() -> Vec<IpAddr> {
        vec![STAND_IN.into()]
    }

    async fn free_port() -> u16 {
        let listener = TcpListener::bind((STAND_IN, 0)).await.unwrap();
        listener.local_addr().unwrap().port()
    }

    #[tokio::test]
    async fn switching_opens_the_port_and_cuts_open_connections() {
        let data = tempfile::tempdir().unwrap();
        let web = Arc::new(WebInterface::open(None, false, data.path()));
        let app = Router::new().route(
            "/peer",
            get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.ip().to_string() }),
        );
        let port = free_port().await;
        let stop = CancellationToken::new();
        let task = tokio::spawn(follow(web.clone(), app, port, stop.clone(), stand_in, None));
        let mut ready = web.watch();
        assert!(!ready.borrow_and_update().settings.enabled);
        while !web.last_report().managed {
            tokio::task::yield_now().await;
        }
        assert!(TcpStream::connect((STAND_IN, port)).await.is_err());

        // On, but for this computer only.
        let mut choice = WebSettings {
            enabled: true,
            network: false,
        };
        web.set(choice).await.unwrap();
        assert_eq!(web.last_report().addresses, []);

        choice.network = true;
        web.set(choice).await.unwrap();
        assert_eq!(web.last_report().addresses, [(STAND_IN, port).into()]);
        let mut open = TcpStream::connect((STAND_IN, port)).await.unwrap();
        open.write_all(b"GET /peer HTTP/1.1\r\nhost: x\r\n\r\n")
            .await
            .unwrap();
        let mut buf = [0_u8; 1024];
        let n = open.read(&mut buf).await.unwrap();
        let answer = String::from_utf8_lossy(&buf[..n]).into_owned();
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.contains("127.0.0."), "{answer}");

        choice.enabled = false;
        web.set(choice).await.unwrap();
        // The kept-alive connection ends, and no new one is accepted.
        let end = tokio::time::timeout(Duration::from_secs(5), open.read(&mut buf))
            .await
            .expect("the connection is cut");
        assert!(matches!(end, Ok(0) | Err(_)), "{end:?}");
        let refused = async {
            while TcpStream::connect((STAND_IN, port)).await.is_ok() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), refused)
            .await
            .expect("the port is closed");
        stop.cancel();
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_taken_port_is_reported() {
        let data = tempfile::tempdir().unwrap();
        let web = Arc::new(WebInterface::open(None, false, data.path()));
        let taken = TcpListener::bind((STAND_IN, 0)).await.unwrap();
        let port = taken.local_addr().unwrap().port();
        web.set(WebSettings {
            enabled: true,
            network: true,
        })
        .await
        .unwrap();
        let stop = CancellationToken::new();
        let task = tokio::spawn(follow(
            web.clone(),
            Router::new(),
            port,
            stop.clone(),
            stand_in,
            None,
        ));
        let reported = async {
            while web.last_report().error.is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), reported)
            .await
            .expect("the failure is reported");
        assert_eq!(web.last_report().addresses, []);
        stop.cancel();
        task.await.unwrap().unwrap();
    }
}
