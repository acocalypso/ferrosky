// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! API bearer tokens: `fsk_<base62>`, stored as argon2 hashes in `tokens.toml`.
//!
//! The first start creates one `admin` token and returns the plaintext once. A cache of verified
//! token digests keeps repeat requests well under 1 ms; the first verification of a token costs one
//! argon2 evaluation (tens of ms), so async callers may prefer `spawn_blocking`.

use anyhow::{Context, bail};
use argon2::Argon2;
use argon2::password_hash::{
    Error as HashError, PasswordHasher, PasswordVerifier, phc::PasswordHash,
};
use ferrosky_proto::Scope;
use ferrosky_proto::auth::{TokenInfo, TokenVerifier};
use jiff::{SignedDuration, Timestamp};
use parking_lot::Mutex;
use rand::RngExt as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

mod pairing;
mod password;

pub use pairing::{FAILURE_WINDOW, MAX_FAILURES, PairingError, PairingIdentity};
pub use password::AccessError;

const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const TOKEN_CHARS: usize = 43; // ~256 bits
const PREFIX_LEN: usize = 8;
const CACHE_CAP: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    name: String,
    scope: Scope,
    hash: String,
    prefix: String,
    created_at: Timestamp,
    expires_at: Option<Timestamp>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileModel {
    /// argon2 hash of the access password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    password: Option<String>,
    /// Nobody has set the password yet and the first device may. Absent in files from before the
    /// password, which keep the setup closed: their owner already has access.
    #[serde(default)]
    setup_open: bool,
    #[serde(default)]
    token: Vec<Record>,
}

/// Public token metadata (never the secret).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenMeta {
    /// Unique token name.
    pub name: String,
    /// Granted scope.
    pub scope: Scope,
    /// First 8 characters of the token.
    pub prefix: String,
    /// Creation time.
    pub created_at: Timestamp,
    /// Expiry, if any.
    pub expires_at: Option<Timestamp>,
}

struct Inner {
    records: Vec<Record>,
    password: Option<String>,
    setup_open: bool,
    /// sha256(token) -> (info, expiry); only successful verifications.
    cache: HashMap<[u8; 32], (TokenInfo, Option<Timestamp>)>,
}

/// Persistent token registry; implements [`TokenVerifier`].
pub struct TokenStore {
    path: PathBuf,
    inner: Mutex<Inner>,
    pairing: Mutex<Option<pairing::Challenge>>,
    pairing_failures: Mutex<pairing::Failures>,
    login_failures: Mutex<pairing::Failures>,
    login_turn: tokio::sync::Mutex<()>,
}

fn generate() -> String {
    let mut rng = rand::rng();
    let mut s = String::from("fsk_");
    for _ in 0..TOKEN_CHARS {
        s.push(char::from(ALPHABET[rng.random_range(0..ALPHABET.len())]));
    }
    s
}

fn hash_token(token: &str) -> anyhow::Result<String> {
    let mut salt = [0u8; 16];
    rand::rng().fill(&mut salt);
    with_memory(|| Argon2::default().hash_password_with_salt(token.as_bytes(), &salt))
        .map(|h| h.to_string())
        .map_err(|e| anyhow::anyhow!("argon2: {e}"))
}

/// Run a hash again while the computer is short of memory. One evaluation needs 19 MiB, and
/// argon2 reports a failed allocation as an error like that of a wrong password.
fn with_memory<T>(mut hash: impl FnMut() -> Result<T, HashError>) -> Result<T, HashError> {
    for pause_ms in [50, 100, 200, 400, 800] {
        match hash() {
            Err(HashError::OutOfMemory) => std::thread::sleep(Duration::from_millis(pause_ms)),
            done => return done,
        }
    }
    hash()
}

/// Whether `secret` belongs to the stored hash.
fn matches(secret: &str, stored: &PasswordHash) -> bool {
    match with_memory(|| Argon2::default().verify_password(secret.as_bytes(), stored)) {
        Ok(()) => true,
        Err(HashError::PasswordInvalid) => false,
        Err(error) => {
            tracing::error!(%error, "a token or password could not be checked and is refused");
            false
        }
    }
}

fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

impl TokenStore {
    /// Open (or initialise) the store. When the file does not exist, an `admin` token is created
    /// and its plaintext returned exactly once.
    pub fn open(path: &Path) -> anyhow::Result<(Self, Option<String>)> {
        let (model, fresh) = match std::fs::read_to_string(path) {
            Ok(t) => {
                let model: FileModel =
                    toml::from_str(&t).with_context(|| format!("parsing {}", path.display()))?;
                (model, false)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let model = FileModel {
                    setup_open: true,
                    ..FileModel::default()
                };
                (model, true)
            }
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let store = Self {
            path: path.to_path_buf(),
            inner: Mutex::new(Inner {
                records: model.token,
                password: model.password,
                setup_open: model.setup_open,
                cache: HashMap::new(),
            }),
            pairing: Mutex::new(None),
            pairing_failures: Mutex::default(),
            login_failures: Mutex::default(),
            login_turn: tokio::sync::Mutex::default(),
        };
        let admin = if fresh {
            Some(store.create("admin", Scope::Admin, None)?)
        } else {
            None
        };
        Ok((store, admin))
    }

    fn persist(
        &self,
        records: &[Record],
        password: Option<&str>,
        setup_open: bool,
    ) -> anyhow::Result<()> {
        let text = toml::to_string_pretty(&FileModel {
            password: password.map(str::to_owned),
            setup_open,
            token: records.to_vec(),
        })?;
        crate::paths::atomic_write(&self.path, text.as_bytes())
            .with_context(|| format!("writing {}", self.path.display()))
    }

    /// Create a token; returns the plaintext (shown once). Names are unique.
    pub fn create(
        &self,
        name: &str,
        scope: Scope,
        expires: Option<Duration>,
    ) -> anyhow::Result<String> {
        if name.is_empty() || name.len() > 64 {
            bail!("token name must be 1..=64 characters");
        }
        let token = generate();
        let hash = hash_token(&token)?;
        let now = Timestamp::now();
        let expires_at = match expires {
            Some(d) => Some(now.checked_add(SignedDuration::try_from(d)?)?),
            None => None,
        };
        let record = Record {
            name: name.to_owned(),
            scope,
            hash,
            prefix: token[..PREFIX_LEN].to_owned(),
            created_at: now,
            expires_at,
        };
        let mut inner = self.inner.lock();
        if inner.records.iter().any(|r| r.name == name) {
            bail!("token '{name}' already exists");
        }
        let mut next = inner.records.clone();
        next.push(record);
        self.persist(&next, inner.password.as_deref(), inner.setup_open)?;
        inner.records = next;
        Ok(token)
    }

    /// Create a token in place of the one with the same name.
    pub(crate) fn replace(&self, name: &str, scope: Scope) -> anyhow::Result<String> {
        self.revoke(name)?;
        self.create(name, scope, None)
    }

    /// Take the keys of all group members away that are not in `keep`.
    pub(crate) fn revoke_peers(&self, keep: &[String]) -> anyhow::Result<()> {
        for token in self.list() {
            if let Some(peer) = token.name.strip_prefix("peer-")
                && !keep.iter().any(|name| name == peer)
            {
                self.revoke(&token.name)?;
            }
        }
        Ok(())
    }

    /// All tokens (metadata only).
    #[must_use]
    pub fn list(&self) -> Vec<TokenMeta> {
        self.inner
            .lock()
            .records
            .iter()
            .map(|r| TokenMeta {
                name: r.name.clone(),
                scope: r.scope,
                prefix: r.prefix.clone(),
                created_at: r.created_at,
                expires_at: r.expires_at,
            })
            .collect()
    }

    /// Remove a token by name; `Ok(false)` when it does not exist.
    pub fn revoke(&self, name: &str) -> anyhow::Result<bool> {
        let mut inner = self.inner.lock();
        let next: Vec<Record> = inner
            .records
            .iter()
            .filter(|r| r.name != name)
            .cloned()
            .collect();
        if next.len() == inner.records.len() {
            return Ok(false);
        }
        self.persist(&next, inner.password.as_deref(), inner.setup_open)?;
        inner.records = next;
        inner.cache.clear();
        Ok(true)
    }
}

impl TokenVerifier for TokenStore {
    fn verify(&self, token: &str) -> Option<TokenInfo> {
        if !token.starts_with("fsk_") || token.len() < PREFIX_LEN || !token.is_ascii() {
            return None;
        }
        let now = Timestamp::now();
        let key = digest(token);
        let candidates: Vec<Record> = {
            let inner = self.inner.lock();
            if let Some((info, exp)) = inner.cache.get(&key) {
                return exp.is_none_or(|e| e > now).then(|| info.clone());
            }
            inner
                .records
                .iter()
                .filter(|r| r.prefix == token[..PREFIX_LEN] && r.expires_at.is_none_or(|e| e > now))
                .cloned()
                .collect()
        };
        for r in candidates {
            let Ok(parsed) = PasswordHash::new(&r.hash) else {
                continue;
            };
            if matches(token, &parsed) {
                let info = TokenInfo {
                    name: r.name.clone(),
                    scope: r.scope,
                };
                let mut inner = self.inner.lock();
                // Revoked while we were hashing?
                if !inner
                    .records
                    .iter()
                    .any(|x| x.name == r.name && x.hash == r.hash)
                {
                    return None;
                }
                if inner.cache.len() >= CACHE_CAP {
                    inner.cache.clear();
                }
                inner.cache.insert(key, (info.clone(), r.expires_at));
                return Some(info);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_start_yields_exactly_one_admin_token() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub").join("tokens.toml");
        let (s, admin) = TokenStore::open(&p).unwrap();
        let admin = admin.unwrap();
        assert!(admin.starts_with("fsk_"));
        assert_eq!(admin.len(), 4 + TOKEN_CHARS);
        assert_eq!(s.list().len(), 1);
        let info = s.verify(&admin).unwrap();
        assert_eq!((info.name.as_str(), info.scope), ("admin", Scope::Admin));
        // Stored hashed.
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(!text.contains(&admin) && text.contains("$argon2"));
        // Restart: no new token.
        let (s2, again) = TokenStore::open(&p).unwrap();
        assert!(again.is_none());
        assert_eq!(s2.list().len(), 1);
        assert!(s2.verify(&admin).is_some());
    }

    #[test]
    fn missing_memory_is_not_a_wrong_token() {
        let mut left = 3;
        let done = with_memory(|| {
            left -= 1;
            if left > 0 {
                Err(HashError::OutOfMemory)
            } else {
                Ok("done")
            }
        });
        assert!(matches!(done, Ok("done")));
        let mut calls = 0;
        let wrong: Result<(), _> = with_memory(|| {
            calls += 1;
            Err(HashError::PasswordInvalid)
        });
        assert!(wrong.is_err() && calls == 1);
    }

    #[test]
    fn create_verify_revoke() {
        let d = tempfile::tempdir().unwrap();
        let (s, _) = TokenStore::open(&d.path().join("t.toml")).unwrap();
        let t = s.create("viewer", Scope::Read, None).unwrap();
        assert_eq!(s.verify(&t).unwrap().scope, Scope::Read);
        assert!(s.verify(&t).is_some()); // cached path
        assert!(s.verify("fsk_nonsense").is_none());
        assert!(s.verify("garbage").is_none());
        assert!(s.create("viewer", Scope::Read, None).is_err());
        assert!(s.revoke("viewer").unwrap());
        assert!(!s.revoke("viewer").unwrap());
        assert!(s.verify(&t).is_none());
        assert_eq!(s.list().len(), 1);
    }

    #[test]
    fn expiry() {
        let d = tempfile::tempdir().unwrap();
        let (s, _) = TokenStore::open(&d.path().join("t.toml")).unwrap();
        let t = s
            .create("short", Scope::Control, Some(Duration::from_secs(1)))
            .unwrap();
        assert!(s.verify(&t).is_some());
        std::thread::sleep(Duration::from_millis(1100));
        assert!(s.verify(&t).is_none(), "cached token must also expire");
        let long = s
            .create("long", Scope::Control, Some(Duration::from_secs(3600)))
            .unwrap();
        assert!(s.verify(&long).is_some());
    }

    #[test]
    fn a_stored_token_stays_valid_after_an_update() {
        // Written by the reference implementation of Argon2, with the parameters of all versions so far.
        let stored = "$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$A9p4iy44mTL426u9Ycv60Wj4z1k0Babhz/Wh9jn3Vfo";
        let parsed = PasswordHash::new(stored).unwrap();
        assert!(
            Argon2::default()
                .verify_password(b"fsk_StoredByAnOlderVersion", &parsed)
                .is_ok()
        );
        // New ones have the same form.
        let new = hash_token("fsk_new").unwrap();
        assert!(new.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"), "{new}");
    }

    #[test]
    fn persists_and_leaves_no_temp_files() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("t.toml");
        let (s, _) = TokenStore::open(&p).unwrap();
        let t = s.create("a", Scope::Control, None).unwrap();
        drop(s);
        let (s2, _) = TokenStore::open(&p).unwrap();
        assert_eq!(s2.verify(&t).unwrap().name, "a");
        let leftovers: Vec<_> = std::fs::read_dir(d.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }
}
