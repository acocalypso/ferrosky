// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! In-memory, single-use pairing challenges for the token registry.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use argon2::password_hash::phc::Output;
use ferrosky_proto::pairing::{
    PAIRING_ALPHABET as ALPHABET, PAIRING_SECRET_LEN as CODE_LEN, display_code, pairing_link,
    split_code,
};
use ferrosky_proto::{PairedClientDto, PairingCodeDto, PairingRedeemRequest, Scope, Timestamp};
use jiff::SignedDuration;
use rand::RngExt as _;
use uuid::Uuid;

use super::{TokenStore, digest};

const CLIENT_NAME_MAX: usize = 25;
const TTL: Duration = Duration::from_mins(5);
/// Failed redemptions allowed per peer address within [`FAILURE_WINDOW`].
pub const MAX_FAILURES: u32 = 10;
/// Sliding window of the failed-redemption limit.
pub const FAILURE_WINDOW: Duration = Duration::from_mins(1);
const FAILURE_PEERS_MAX: usize = 4096;

/// Active challenge with a monotonic expiry independent of the wall clock.
pub(super) struct Challenge {
    hash: Output,
    deadline: Instant,
}

/// Failed redemption attempts per peer address.
#[derive(Default)]
pub(super) struct Failures {
    peers: HashMap<IpAddr, (Instant, u32)>,
}

impl Failures {
    /// Remaining back-off for a peer that reached the limit.
    pub(super) fn blocked(&mut self, peer: IpAddr, now: Instant) -> Option<Duration> {
        let (start, count) = *self.peers.get(&peer)?;
        let elapsed = now.saturating_duration_since(start);
        if elapsed >= FAILURE_WINDOW {
            self.peers.remove(&peer);
            return None;
        }
        (count >= MAX_FAILURES).then(|| FAILURE_WINDOW.saturating_sub(elapsed))
    }

    pub(super) fn record(&mut self, peer: IpAddr, now: Instant) -> u32 {
        if self.peers.len() >= FAILURE_PEERS_MAX {
            self.peers
                .retain(|_, (start, _)| now.saturating_duration_since(*start) < FAILURE_WINDOW);
        }
        let entry = self.peers.entry(peer).or_insert((now, 0));
        if now.saturating_duration_since(entry.0) >= FAILURE_WINDOW {
            *entry = (now, 0);
        }
        entry.1 = entry.1.saturating_add(1);
        entry.1
    }
}

/// Daemon identity a pairing code is bound to.
pub struct PairingIdentity {
    /// Persistent instance id.
    pub instance_id: Uuid,
    /// Lowercase hex SHA-256 of the API TLS certificate, when TLS is on.
    pub tls_fingerprint: Option<String>,
}

/// Pairing challenge or credential creation failed.
#[derive(Debug, thiserror::Error)]
pub enum PairingError {
    /// The client name is invalid.
    #[error("client name must contain 1–25 UTF-8 bytes and no control characters")]
    InvalidClientName,
    /// The code is malformed, wrong, expired, or used.
    #[error("the pairing code is invalid, expired or already used")]
    InvalidCode,
    /// The peer failed too often; retry after the given time.
    #[error("too many failed pairing attempts; retry in {} s", .retry_after.as_secs().max(1))]
    RateLimited {
        /// Remaining back-off.
        retry_after: Duration,
    },
    /// Creating or persisting the credential failed.
    #[error(transparent)]
    Store(#[from] anyhow::Error),
}

impl TokenStore {
    /// Replace the current pairing challenge and return the new secret once, bound to the
    /// daemon identity for display.
    ///
    /// # Errors
    /// Returns an error if the expiry or digest cannot be represented.
    pub fn issue_pairing_code(
        &self,
        identity: &PairingIdentity,
    ) -> Result<PairingCodeDto, PairingError> {
        let duration = SignedDuration::try_from(TTL).map_err(anyhow::Error::from)?;
        let expires_at = jiff::Timestamp::now()
            .checked_add(duration)
            .map_err(anyhow::Error::from)?;
        let mut rng = rand::rng();
        let mut plain = String::with_capacity(CODE_LEN);
        for _ in 0..CODE_LEN {
            plain.push(char::from(ALPHABET[rng.random_range(0..ALPHABET.len())]));
        }
        let hash = fingerprint(&plain)?;
        let fp = identity.tls_fingerprint.as_deref();
        let code = display_code(&plain, identity.instance_id, fp);
        *self.pairing.lock() = Some(Challenge {
            hash,
            deadline: Instant::now() + TTL,
        });
        Ok(PairingCodeDto {
            link: pairing_link(&code, identity.instance_id, fp),
            code,
            expires_at: Timestamp(expires_at),
            instance_id: identity.instance_id,
            tls_fingerprint: identity.tls_fingerprint.clone(),
        })
    }

    /// Redeem a valid challenge for a newly persisted control token.
    ///
    /// `peer` is the client address used for the failed-attempt limit; `expires` limits the
    /// lifetime of the new token (`None` = no expiry).
    ///
    /// # Errors
    /// Returns an error for an invalid client name, unavailable code, a peer over the
    /// failed-attempt limit, or a failed token write.
    pub async fn redeem_pairing_code(
        self: &Arc<Self>,
        request: &PairingRedeemRequest,
        peer: Option<IpAddr>,
        expires: Option<Duration>,
    ) -> Result<PairedClientDto, PairingError> {
        let now = Instant::now();
        if let Some(peer) = peer
            && let Some(retry_after) = self.pairing_failures.lock().blocked(peer, now)
        {
            tracing::warn!(%peer, "pairing redemption refused: too many failed attempts");
            return Err(PairingError::RateLimited { retry_after });
        }
        let name = request.client_name.trim();
        if name.is_empty() || name.len() > CLIENT_NAME_MAX || name.chars().any(char::is_control) {
            return Err(PairingError::InvalidClientName);
        }

        let accepted = match normalise(&request.code) {
            Some(secret) => {
                let hash = fingerprint(&secret)?;
                let mut active = self.pairing.lock();
                let valid = active.as_ref().is_some_and(|challenge| {
                    challenge.deadline > Instant::now() && challenge.hash == hash
                });
                if valid {
                    *active = None;
                }
                valid
            }
            None => false,
        };
        if !accepted {
            let failures = peer.map(|peer| self.pairing_failures.lock().record(peer, now));
            tracing::warn!(
                peer = peer.map(tracing::field::display),
                failures,
                "pairing redemption failed: invalid, expired or used code"
            );
            return Err(PairingError::InvalidCode);
        }

        let token_name = format!("pair-{}-{name}", Uuid::now_v7().simple());
        let scope = Scope::Control;
        let tokens = Arc::clone(self);
        let paired = tokio::task::spawn_blocking(move || {
            let token = tokens.create(&token_name, scope, expires)?;
            let expires_at = tokens
                .list()
                .into_iter()
                .find(|meta| meta.name == token_name)
                .and_then(|meta| meta.expires_at)
                .map(Timestamp);
            Ok::<_, PairingError>(PairedClientDto {
                token,
                token_name,
                scope,
                expires_at,
            })
        })
        .await
        .map_err(anyhow::Error::from)??;
        tracing::info!(
            peer = peer.map(tracing::field::display),
            token = %paired.token_name,
            "paired a client"
        );
        Ok(paired)
    }

    /// Revoke a credential that was created by pairing. Other tokens are left alone.
    ///
    /// # Errors
    /// The token store could not be written.
    pub fn revoke_paired(&self, name: &str) -> anyhow::Result<bool> {
        if !name.starts_with("pair-") {
            return Ok(false);
        }
        self.revoke(name)
    }
}

fn fingerprint(code: &str) -> anyhow::Result<Output> {
    // Output's equality uses constant-time comparison.
    Output::new(&digest(code)).map_err(|error| anyhow::anyhow!("pairing digest: {error}"))
}

/// The secret part of a typed code. The identity check group is only for the client.
fn normalise(code: &str) -> Option<String> {
    split_code(code).map(|(secret, _)| secret)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_proto::auth::TokenVerifier as _;
    use ferrosky_proto::pairing::PairingInput;

    fn request(code: String) -> PairingRedeemRequest {
        PairingRedeemRequest {
            code,
            client_name: "Workstation".to_owned(),
        }
    }

    fn identity() -> PairingIdentity {
        PairingIdentity {
            instance_id: Uuid::now_v7(),
            tls_fingerprint: None,
        }
    }

    #[tokio::test]
    async fn rotation_expiration_and_atomic_redemption() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.toml");
        let (store, _) = TokenStore::open(&path).unwrap();
        let store = Arc::new(store);
        let id = identity();
        let older = store.issue_pairing_code(&id).unwrap();
        let newer = store.issue_pairing_code(&id).unwrap();
        assert!(matches!(
            store
                .redeem_pairing_code(&request(older.code), None, None)
                .await,
            Err(PairingError::InvalidCode)
        ));
        store.pairing.lock().as_mut().unwrap().deadline = Instant::now();
        assert!(matches!(
            store
                .redeem_pairing_code(&request(newer.code), None, None)
                .await,
            Err(PairingError::InvalidCode)
        ));

        let issued = store.issue_pairing_code(&id).unwrap();
        // The displayed code carries the identity check, the link the full identity.
        let typed = PairingInput::parse(&issued.code).unwrap();
        assert_eq!(typed.verify(Some(id.instance_id), None), Ok(()));
        let linked = PairingInput::parse(&issued.link).unwrap();
        assert_eq!(linked.instance_id, Some(id.instance_id));
        let code = issued.code.to_ascii_lowercase();
        let left = request(code.clone());
        let right = request(code);
        let (a, b) = tokio::join!(
            store.redeem_pairing_code(&left, None, None),
            store.redeem_pairing_code(&right, None, None)
        );
        let (paired, rejected) = if a.is_ok() { (a, b) } else { (b, a) };
        assert!(matches!(rejected, Err(PairingError::InvalidCode)));
        let paired = paired.unwrap();
        assert!(paired.expires_at.is_none());
        let (reopened, _) = TokenStore::open(&path).unwrap();
        let info = reopened.verify(&paired.token).unwrap();
        assert_eq!(info.scope, Scope::Control);
        assert_eq!(info.name, paired.token_name);
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains(&paired.token)
        );
        assert!(!reopened.revoke_paired("ferrosky-desktop-session").unwrap());
        assert!(reopened.revoke_paired(&paired.token_name).unwrap());
        assert!(reopened.verify(&paired.token).is_none());
    }

    #[tokio::test]
    async fn failed_redemptions_are_limited_per_peer_and_expiry_is_applied() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = TokenStore::open(&dir.path().join("tokens.toml")).unwrap();
        let store = Arc::new(store);
        let issued = store.issue_pairing_code(&identity()).unwrap();
        let attacker: IpAddr = [192, 0, 2, 9].into();
        let operator: IpAddr = [192, 0, 2, 10].into();
        for _ in 0..MAX_FAILURES {
            assert!(matches!(
                store
                    .redeem_pairing_code(
                        &request("2222-3333-4444-5555".into()),
                        Some(attacker),
                        None
                    )
                    .await,
                Err(PairingError::InvalidCode)
            ));
        }
        // Even the right code is refused while the peer is limited, and it stays valid.
        assert!(matches!(
            store
                .redeem_pairing_code(&request(issued.code.clone()), Some(attacker), None)
                .await,
            Err(PairingError::RateLimited { retry_after }) if retry_after <= FAILURE_WINDOW
        ));
        let paired = store
            .redeem_pairing_code(
                &request(issued.code),
                Some(operator),
                Some(Duration::from_hours(24)),
            )
            .await
            .unwrap();
        let expires = paired.expires_at.unwrap().0;
        let remaining = expires.duration_since(jiff::Timestamp::now());
        assert!(remaining > SignedDuration::from_hours(23));
        assert!(remaining <= SignedDuration::from_hours(24));

        // The window slides: an expired window resets the count.
        let mut failures = Failures::default();
        let start = Instant::now();
        for _ in 0..MAX_FAILURES {
            failures.record(attacker, start);
        }
        assert!(failures.blocked(attacker, start).is_some());
        assert!(failures.blocked(attacker, start + FAILURE_WINDOW).is_none());
        assert_eq!(failures.record(attacker, start + FAILURE_WINDOW), 1);
    }
}
