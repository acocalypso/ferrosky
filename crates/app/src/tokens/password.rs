// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The access password and the tokens it hands out.

use std::net::{IpAddr, Ipv6Addr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use argon2::password_hash::phc::PasswordHash;
use ferrosky_proto::access::{CLIENT_NAME_MAX_BYTES, valid_password};
use ferrosky_proto::{AccessLoginRequest, AccessStatusDto, PairedClientDto, Scope, Timestamp};
use uuid::Uuid;

use super::{TokenStore, hash_token};

/// Setting the password or signing in with it failed.
#[derive(Debug, thiserror::Error)]
pub enum AccessError {
    /// The client name is invalid.
    #[error("client name must contain 1–25 UTF-8 bytes and no control characters")]
    InvalidClientName,
    /// The password breaks the rules.
    #[error(
        "the password needs at least 8 characters, at most 256 bytes and no control characters"
    )]
    InvalidPassword,
    /// The first-time setup is over or was never open for this caller.
    #[error("the first-time setup is not open; set the password on the computer Ferrosky runs on")]
    SetupClosed,
    /// Nobody has set a password yet.
    #[error("no access password is set")]
    NoPassword,
    /// The password is wrong.
    #[error("the password is wrong")]
    WrongPassword,
    /// The peer failed too often; retry after the given time.
    #[error("too many failed sign-ins; retry in {} s", .retry_after.as_secs().max(1))]
    RateLimited {
        /// Remaining back-off.
        retry_after: Duration,
    },
    /// Hashing or persisting failed.
    #[error(transparent)]
    Store(#[from] anyhow::Error),
}

/// Whether `peer` is in a private network, so it may do the first-time setup.
fn is_private(peer: IpAddr) -> bool {
    match peer.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            // 100.64.0.0/10 is the range of private tunnels such as Tailscale.
            ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || (a == 100 && b & 0xc0 == 64)
        }
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

/// The address failures are counted for. One host owns a whole /64 of IPv6 addresses.
fn counted(peer: IpAddr) -> IpAddr {
    match peer.to_canonical() {
        IpAddr::V6(ip) => IpAddr::V6(Ipv6Addr::from_bits(ip.to_bits() & !u128::from(u64::MAX))),
        v4 @ IpAddr::V4(_) => v4,
    }
}

fn client_name(name: &str) -> Result<&str, AccessError> {
    let name = name.trim();
    if name.is_empty() || name.len() > CLIENT_NAME_MAX_BYTES || name.chars().any(char::is_control) {
        return Err(AccessError::InvalidClientName);
    }
    Ok(name)
}

impl TokenStore {
    /// How a device at `peer` gets in.
    #[must_use]
    pub fn access_status(&self, peer: Option<IpAddr>) -> AccessStatusDto {
        let inner = self.inner.lock();
        AccessStatusDto {
            password_set: inner.password.is_some(),
            setup_open: inner.password.is_none()
                && inner.setup_open
                && peer.is_some_and(is_private),
        }
    }

    /// Set or replace the access password. Devices that are signed in stay signed in.
    ///
    /// # Errors
    /// The password breaks the rules or cannot be stored.
    pub fn set_password(&self, password: &str) -> Result<(), AccessError> {
        self.store_password(password, false)
    }

    /// The hash of the password, for the other instances of this computer.
    pub(crate) fn password_hash(&self) -> Option<String> {
        self.inner.lock().password.clone()
    }

    /// Take over the password of the main instance. Its owner is known, so nobody else may do
    /// the first-time setup here.
    pub(crate) fn adopt_password(&self, hash: Option<String>) -> anyhow::Result<()> {
        let mut inner = self.inner.lock();
        let hash = hash.or_else(|| inner.password.clone());
        if inner.password == hash && !inner.setup_open {
            return Ok(());
        }
        self.persist(&inner.records, hash.as_deref(), false)?;
        inner.password = hash;
        inner.setup_open = false;
        Ok(())
    }

    /// Bring the token file of an instance that does not run up to date. A new file gets no
    /// `admin` token: nobody would see it.
    pub(crate) fn prepare(path: &std::path::Path, hash: Option<String>) -> anyhow::Result<()> {
        let (store, admin) = Self::open(path)?;
        if admin.is_some() {
            store.revoke("admin")?;
        }
        store.adopt_password(hash)
    }

    /// A token for a device that is signed in to another instance of this computer.
    pub(crate) async fn admit(
        self: &Arc<Self>,
        name: &str,
        expires: Option<Duration>,
    ) -> Result<PairedClientDto, AccessError> {
        let name = client_name(name)?.to_owned();
        let tokens = Arc::clone(self);
        blocking(move || tokens.sign_in(&name, expires)).await
    }

    fn store_password(&self, password: &str, first: bool) -> Result<(), AccessError> {
        if !valid_password(password) {
            return Err(AccessError::InvalidPassword);
        }
        let hash = hash_token(password)?;
        let mut inner = self.inner.lock();
        // Two devices may race for the setup: only the first one wins.
        if first && (inner.password.is_some() || !inner.setup_open) {
            return Err(AccessError::SetupClosed);
        }
        self.persist(&inner.records, Some(&hash), false)?;
        inner.password = Some(hash);
        inner.setup_open = false;
        Ok(())
    }

    /// First-time setup: set the password and sign the device in.
    ///
    /// # Errors
    /// The setup is not open for `peer`, the input is invalid, or the store cannot be written.
    pub async fn setup_password(
        self: &Arc<Self>,
        request: &AccessLoginRequest,
        peer: Option<IpAddr>,
        expires: Option<Duration>,
    ) -> Result<PairedClientDto, AccessError> {
        let name = client_name(&request.client_name)?.to_owned();
        if !self.access_status(peer).setup_open {
            return Err(AccessError::SetupClosed);
        }
        let (tokens, password) = (Arc::clone(self), request.password.clone());
        let client = blocking(move || {
            tokens.store_password(&password, true)?;
            tokens.sign_in(&name, expires)
        })
        .await?;
        tracing::info!(peer = peer.map(tracing::field::display), token = %client.token_name, "access password set in the first-time setup");
        Ok(client)
    }

    /// Sign a device in with the access password.
    ///
    /// # Errors
    /// No or a wrong password, too many failures from `peer`, or the store cannot be written.
    pub async fn login(
        self: &Arc<Self>,
        request: &AccessLoginRequest,
        peer: Option<IpAddr>,
        expires: Option<Duration>,
    ) -> Result<PairedClientDto, AccessError> {
        let name = client_name(&request.client_name)?.to_owned();
        let key = peer.map(counted);
        // One attempt at a time: every check takes tens of milliseconds and 19 MiB on purpose.
        let _turn = self.login_turn.lock().await;
        if let Some(key) = key
            && let Some(retry_after) = self.login_failures.lock().blocked(key, Instant::now())
        {
            return Err(AccessError::RateLimited { retry_after });
        }
        let Some(hash) = self.inner.lock().password.clone() else {
            return Err(AccessError::NoPassword);
        };
        let password = request.password.clone();
        let right = blocking(move || {
            let parsed = PasswordHash::new(&hash)
                .map_err(|error| anyhow::anyhow!("stored password: {error}"))?;
            Ok(super::matches(&password, &parsed))
        })
        .await?;
        if !right {
            let failures = key.map(|key| self.login_failures.lock().record(key, Instant::now()));
            tracing::warn!(
                peer = peer.map(tracing::field::display),
                failures,
                "sign-in failed: wrong password"
            );
            return Err(AccessError::WrongPassword);
        }
        let tokens = Arc::clone(self);
        let client = blocking(move || tokens.sign_in(&name, expires)).await?;
        tracing::info!(peer = peer.map(tracing::field::display), token = %client.token_name, "a device signed in");
        Ok(client)
    }

    /// A token for a device that knows the password. The password stands for the owner, so the
    /// token may do everything; the name prefix lets the device sign itself out.
    fn sign_in(
        &self,
        name: &str,
        expires: Option<Duration>,
    ) -> Result<PairedClientDto, AccessError> {
        let token_name = format!("pair-{}-{name}", Uuid::now_v7().simple());
        let scope = Scope::Admin;
        let token = self.create(&token_name, scope, expires)?;
        let expires_at = self
            .list()
            .into_iter()
            .find(|meta| meta.name == token_name)
            .and_then(|meta| meta.expires_at)
            .map(Timestamp);
        Ok(PairedClientDto {
            token,
            token_name,
            scope,
            expires_at,
        })
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, AccessError> + Send + 'static,
) -> Result<T, AccessError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(anyhow::Error::from)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::MAX_FAILURES;
    use ferrosky_proto::auth::TokenVerifier as _;

    const HOME: Option<IpAddr> = Some(IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 5)));

    fn request(password: &str) -> AccessLoginRequest {
        AccessLoginRequest {
            password: password.to_owned(),
            client_name: "iPhone".to_owned(),
        }
    }

    #[tokio::test]
    async fn the_first_device_sets_the_password_and_the_next_one_signs_in() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.toml");
        let (store, _) = TokenStore::open(&path).unwrap();
        let store = Arc::new(store);
        assert!(store.access_status(HOME).setup_open);
        assert!(matches!(
            store.login(&request("anything"), HOME, None).await,
            Err(AccessError::NoPassword)
        ));
        // Not from the internet, and not with a weak password.
        let internet = Some("203.0.113.9".parse().unwrap());
        assert!(!store.access_status(internet).setup_open);
        for (password, peer) in [("sternklar", internet), ("short", HOME)] {
            assert!(
                store
                    .setup_password(&request(password), peer, None)
                    .await
                    .is_err()
            );
        }

        // Two devices at once: one wins.
        let (one, two) = (request("sternklar"), request("wolkenlos"));
        let (a, b) = tokio::join!(
            store.setup_password(&one, HOME, None),
            store.setup_password(&two, HOME, None)
        );
        let (won, password) = if a.is_ok() {
            (a, "sternklar")
        } else {
            (b, "wolkenlos")
        };
        let first = won.unwrap();
        assert_eq!(store.list().len(), 2);
        assert_eq!(store.verify(&first.token).unwrap().scope, Scope::Admin);
        assert!(!std::fs::read_to_string(&path).unwrap().contains(password));

        // Also after a restart, and with other tokens written in between.
        let (store, _) = TokenStore::open(&path).unwrap();
        let store = Arc::new(store);
        store.create("script", Scope::Read, None).unwrap();
        let (store, _) = TokenStore::open(&path).unwrap();
        let store = Arc::new(store);
        let status = store.access_status(HOME);
        assert!(status.password_set && !status.setup_open);
        assert!(matches!(
            store.setup_password(&request("hijacked"), HOME, None).await,
            Err(AccessError::SetupClosed)
        ));
        let second = store.login(&request(password), HOME, None).await.unwrap();
        assert!(store.revoke_paired(&second.token_name).unwrap());
        assert!(store.verify(&second.token).is_none());
        assert!(store.verify(&first.token).is_some());

        store.set_password("neues Passwort").unwrap();
        assert!(matches!(
            store.login(&request(password), HOME, None).await,
            Err(AccessError::WrongPassword)
        ));
        store
            .login(
                &request("neues Passwort"),
                HOME,
                Some(Duration::from_hours(1)),
            )
            .await
            .unwrap()
            .expires_at
            .unwrap();
    }

    #[tokio::test]
    async fn wrong_passwords_are_limited_per_peer() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = TokenStore::open(&dir.path().join("tokens.toml")).unwrap();
        let store = Arc::new(store);
        store.set_password("sternklar").unwrap();
        for _ in 0..MAX_FAILURES {
            assert!(matches!(
                store.login(&request("geraten!"), HOME, None).await,
                Err(AccessError::WrongPassword)
            ));
        }
        assert!(matches!(
            store.login(&request("sternklar"), HOME, None).await,
            Err(AccessError::RateLimited { .. })
        ));
        let other = Some("192.168.1.6".parse().unwrap());
        assert!(
            store
                .login(&request("sternklar"), other, None)
                .await
                .is_ok()
        );
    }

    #[test]
    fn a_store_from_before_the_password_does_not_open_the_setup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.toml");
        std::fs::write(&path, "token = []\n").unwrap();
        let (store, admin) = TokenStore::open(&path).unwrap();
        assert!(admin.is_none());
        let status = store.access_status(HOME);
        assert!(!status.setup_open && !status.password_set);
        store.set_password("sternklar").unwrap();
        assert!(store.access_status(HOME).password_set);
    }

    #[test]
    fn private_networks_and_counted_addresses() {
        for (ip, private) in [
            ("127.0.0.1", true),
            ("10.1.2.3", true),
            ("169.254.3.4", true),
            ("100.100.1.1", true),
            ("100.128.0.1", false),
            ("8.8.8.8", false),
            ("::ffff:192.168.0.2", true),
            ("fd12::1", true),
            ("fe80::1", true),
            ("2a02:810d::1", false),
        ] {
            assert_eq!(is_private(ip.parse().unwrap()), private, "{ip}");
        }
        assert_eq!(
            counted("2001:db8:1:2:3:4:5:6".parse().unwrap()),
            counted("2001:db8:1:2::9".parse().unwrap())
        );
    }
}
