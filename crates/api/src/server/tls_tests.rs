// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::serve_bound;
use ferrosky_app::config::{DaemonConfig, TlsConfig};
use ferrosky_app::events::ProfileEvent;
use ferrosky_app::paths::Roots;
use ferrosky_app::tokens::TokenStore;
use ferrosky_app::{Core, CoreHandle, CoreOptions, InstanceIdentity, logging};
use ferrosky_client::{Client, ClientConfig, ClientError, StreamItem};
use futures::StreamExt as _;
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::time::timeout;
use uuid::Uuid;

const TIMEOUT: Duration = Duration::from_secs(5);

async fn core(dir: &Path, tls: TlsConfig, addr: SocketAddr) -> CoreHandle {
    let mut config = DaemonConfig::default();
    config.api.tls = Some(tls);
    config.security.bind = vec![addr.ip()];
    let paths = Roots::under(dir).paths("tls-test");
    paths.ensure_dirs().unwrap();
    let log = logging::init(&paths, &config.log, false);
    let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
    Core::start(CoreOptions::new(
        config,
        paths,
        log,
        Arc::new(tokens),
        InstanceIdentity {
            name: "tls-test".into(),
            id: Uuid::now_v7(),
            port: addr.port(),
        },
    ))
    .await
    .unwrap()
}

async fn test_identity(dir: &Path) -> (TlsConfig, String) {
    let mut ca = CertificateParams::default();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    // With the same name as the server, Windows takes the server for self-signed.
    ca.distinguished_name
        .push(DnType::CommonName, "Observatory CA");
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = ca.self_signed(&ca_key).unwrap();
    let issuer = Issuer::new(ca, ca_key);

    let mut leaf = CertificateParams::new(vec!["127.0.0.1".into()]).unwrap();
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let leaf_key = KeyPair::generate().unwrap();
    let leaf_cert = leaf.signed_by(&leaf_key, &issuer).unwrap();
    let cert = dir.join("server.pem");
    let key = dir.join("key.pem");
    tokio::fs::write(&cert, leaf_cert.pem()).await.unwrap();
    tokio::fs::write(&key, leaf_key.serialize_pem())
        .await
        .unwrap();
    (TlsConfig { cert, key }, ca_cert.pem())
}

#[tokio::test]
async fn serves_https_and_wss_using_a_private_ca() {
    let dir = tempfile::tempdir().unwrap();
    let (tls, ca) = test_identity(dir.path()).await;
    serves_only_those_who_trust(dir.path(), tls, &ca).await;
}

/// The usual case at home: one certificate, made by the user and given to the clients.
#[tokio::test]
async fn serves_https_and_wss_using_a_self_signed_certificate() {
    let dir = tempfile::tempdir().unwrap();
    let made = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let tls = TlsConfig {
        cert: dir.path().join("server.pem"),
        key: dir.path().join("key.pem"),
    };
    let certificate = made.cert.pem();
    tokio::fs::write(&tls.cert, &certificate).await.unwrap();
    tokio::fs::write(&tls.key, made.signing_key.serialize_pem())
        .await
        .unwrap();
    serves_only_those_who_trust(dir.path(), tls, &certificate).await;
}

async fn serves_only_those_who_trust(dir: &Path, tls: TlsConfig, ca: &str) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let core = core(dir, tls, addr).await;
    let (notify, ready) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(serve_bound(
        core.clone(),
        vec![listener],
        Instant::now(),
        move |_| {
            notify
                .send(())
                .map_err(|()| anyhow::anyhow!("readiness receiver was dropped"))
        },
    ));
    timeout(TIMEOUT, ready).await.unwrap().unwrap();

    let mut config = ClientConfig::new(format!("https://{addr}").parse().unwrap());
    config.timeout = TIMEOUT;
    let untrusted =
        Client::with_http_builder(config.clone(), reqwest::Client::builder().no_proxy()).unwrap();
    assert!(matches!(
        untrusted.system_info().await,
        Err(ClientError::Http(_))
    ));
    assert!(matches!(
        untrusted.events(&["profile.created"], None).await,
        Err(ClientError::Ws(_))
    ));

    let trusted = Client::with_tls_root_certificates(
        config,
        reqwest::Client::builder().no_proxy(),
        ca.as_bytes(),
    )
    .unwrap();
    // This route and the event stream rely on ConnectInfo recognizing the loopback peer.
    assert_eq!(
        trusted.system_info().await.unwrap().instance.id,
        core.instance().id
    );
    let mut events = trusted.events(&["profile.created"], Some(0)).await.unwrap();
    let id = Uuid::now_v7();
    core.emit_profile(ProfileEvent::Created(id));
    let Some(Ok(StreamItem::Event(frame))) = timeout(TIMEOUT, events.next()).await.unwrap() else {
        panic!("expected a profile event over WSS");
    };
    assert_eq!(frame.topic, "profile.created");
    assert_eq!(frame.data["id"], id.to_string());

    core.request_shutdown();
    timeout(TIMEOUT, server).await.unwrap().unwrap().unwrap();
    drop(events);
}

#[tokio::test]
async fn invalid_tls_identity_fails_startup() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tls, _) = test_identity(dir.path()).await;
    tokio::fs::write(&tls.cert, "invalid PEM").await.unwrap();
    let error = serve_bound(
        core(dir.path(), tls, addr).await,
        vec![listener],
        Instant::now(),
        |_| panic!("readiness announced for invalid TLS configuration"),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("loading API TLS certificate"));
}
