// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Profile model and the persistent, debounced profile store.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use ferrosky_core::clock::Clock;
use ferrosky_core::fsx::atomic_write_private;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::watch;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::migrate::migrate_settings;
use crate::patch::{diff_pointers, merge_patch, nest, patch_leaves};
use crate::secret::restore_placeholders;
use crate::settings::{Settings, SiteSettings};
use crate::validate::Violation;

/// Debounce window for writes to disk.
pub const DEBOUNCE: Duration = Duration::from_secs(1);

/// A named settings profile.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    /// Profile id.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// Free-text description.
    #[serde(default)]
    pub description: String,
    /// Creation time.
    #[schema(value_type = String, format = DateTime)]
    pub created_at: jiff::Timestamp,
    /// Last activation or use.
    #[schema(value_type = String, format = DateTime)]
    pub last_used_at: jiff::Timestamp,
    /// The settings.
    pub settings: Settings,
    /// Settings of plugins by plugin id. Raw values, secrets included: never serialize them
    /// for a client.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[schema(ignore)]
    pub plugin_settings: BTreeMap<String, PluginSettings>,
}

/// Stored settings of one plugin. They outlive the plugin, so the schema that marks the secrets
/// may be gone or changed; `secrets` remembers them.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginSettings {
    /// The values the user set, without defaults.
    pub values: Map<String, Value>,
    /// JSON Pointers of secrets in `values` ([`crate::secret::ANY_INDEX`] for list entries).
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub secrets: BTreeSet<String>,
}

impl std::fmt::Debug for PluginSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Values may be secrets.
        f.debug_struct("PluginSettings")
            .field("keys", &self.values.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl Profile {
    /// Entity tag of the settings in this snapshot.
    #[must_use]
    pub fn settings_etag(&self) -> String {
        if self.plugin_settings.is_empty() {
            etag_of(&self.settings)
        } else {
            etag_of(&(&self.settings, &self.plugin_settings))
        }
    }

    /// Entity tag of the observing site, scoped to this profile's identity.
    #[must_use]
    pub fn site_etag(&self) -> String {
        etag_of(&(self.id, &self.settings.site))
    }

    /// Entity tag of the full profile, including its active flag.
    #[must_use]
    pub fn profile_etag(&self, active: bool) -> String {
        etag_of(&(self, active))
    }
}

/// List entry for a profile.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProfileSummary {
    /// Profile id.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Whether this is the active profile.
    pub active: bool,
    /// Creation time.
    #[schema(value_type = String, format = DateTime)]
    pub created_at: jiff::Timestamp,
    /// Last use time.
    #[schema(value_type = String, format = DateTime)]
    pub last_used_at: jiff::Timestamp,
}

/// Profile store errors.
#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    /// No such profile.
    #[error("profile not found")]
    NotFound,
    /// The operation is not allowed on the active profile.
    #[error("profile is active")]
    Active,
    /// Validation failed; nothing was changed.
    #[error("validation failed")]
    Validation(Vec<Violation>),
    /// `If-Match` did not match the current `ETag`.
    #[error("precondition failed")]
    PreconditionFailed,
    /// Filesystem error.
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    /// Stored data could not be parsed.
    #[error("parse error: {0}")]
    Parse(String),
}

struct State {
    profiles: HashMap<Uuid, Arc<Profile>>,
    active: Uuid,
    dirty: HashSet<Uuid>,
}

struct Inner {
    dir: PathBuf,
    clock: Arc<dyn Clock>,
    state: Mutex<State>,
    tx: watch::Sender<Arc<Profile>>,
    /// Serializes file operations (writes vs deletes).
    io: Mutex<()>,
    scheduled: AtomicBool,
    writes: AtomicUsize,
}

/// Persistent store of profiles, with an active profile and change notification.
#[derive(Clone)]
pub struct ProfileStore {
    inner: Arc<Inner>,
}

/// Member of the wire settings document that holds the settings of plugins.
pub const PLUGINS_KEY: &str = "plugins";

fn plugin_values(settings: &BTreeMap<String, PluginSettings>) -> Value {
    settings
        .iter()
        .map(|(id, plugin)| (id.clone(), Value::Object(plugin.values.clone())))
        .collect::<Map<_, _>>()
        .into()
}

fn violation(pointer: &str, message: impl Into<String>) -> Violation {
    Violation {
        pointer: pointer.to_owned(),
        message: message.into(),
    }
}

fn file_path(dir: &Path, id: Uuid) -> PathBuf {
    dir.join(format!("{id}.json"))
}

fn bak_path(dir: &Path, id: Uuid) -> PathBuf {
    dir.join(format!("{id}.json.bak"))
}

fn read_profile(path: &Path) -> Result<Profile, ProfileError> {
    let bytes = std::fs::read(path)?;
    let mut v: Value =
        serde_json::from_slice(&bytes).map_err(|e| ProfileError::Parse(e.to_string()))?;
    if let Some(s) = v.get_mut("settings") {
        migrate_settings(s).map_err(ProfileError::Parse)?;
    }
    serde_json::from_value(v).map_err(|e| ProfileError::Parse(e.to_string()))
}

/// The active profile of a store that another process may have open. Reads only; `None` when the
/// folder holds no readable profile.
#[must_use]
pub fn read_active(dir: &Path) -> Option<Profile> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let id = Uuid::parse_str(path.file_stem()?.to_str()?).ok()?;
            (path.extension()? == "json").then_some(())?;
            let mut profile = read_profile(&path).ok()?;
            profile.id = id;
            Some(profile)
        })
        .max_by_key(|profile| (profile.last_used_at, profile.created_at))
}

fn etag_of(value: &impl Serialize) -> String {
    // FNV-1a 64 over the canonical serialization; stable across runs.
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("\"{h:016x}\"")
}

fn etag_matches(header: &str, current: &str) -> bool {
    let norm = |s: &str| {
        s.trim()
            .trim_start_matches("W/")
            .trim_matches('"')
            .to_owned()
    };
    let cur = norm(current);
    header.split(',').any(|c| {
        let c = c.trim();
        c == "*" || norm(c) == cur
    })
}

impl ProfileStore {
    /// Open (or initialise) the store in `dir`. Creates a `Default` profile when empty and
    /// activates the profile with the newest `last_used_at`.
    pub fn open(dir: &Path, clock: Arc<dyn Clock>) -> Result<Self, ProfileError> {
        Self::open_named(dir, clock, "Default")
    }

    /// Like [`Self::open`], with the name of the profile that an empty store starts with.
    pub fn open_named(
        dir: &Path,
        clock: Arc<dyn Clock>,
        first: &str,
    ) -> Result<Self, ProfileError> {
        std::fs::create_dir_all(dir)?;
        let mut profiles = HashMap::new();
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                continue;
            };
            let loaded = read_profile(&path).or_else(|_| read_profile(&bak_path(dir, id)));
            if let Ok(mut p) = loaded {
                p.id = id;
                profiles.insert(id, Arc::new(p));
            }
        }
        // A `.bak` whose main file vanished entirely.
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if let Some(stem) = name.strip_suffix(".json.bak")
                && let Ok(id) = Uuid::parse_str(stem)
                && !profiles.contains_key(&id)
                && let Ok(mut p) = read_profile(&path)
            {
                p.id = id;
                profiles.insert(id, Arc::new(p));
            }
        }
        let mut dirty = HashSet::new();
        if profiles.is_empty() {
            let now = clock.now();
            let p = Profile {
                id: Uuid::now_v7(),
                name: first.into(),
                description: String::new(),
                created_at: now,
                last_used_at: now,
                settings: Settings::default(),
                plugin_settings: BTreeMap::new(),
            };
            dirty.insert(p.id);
            profiles.insert(p.id, Arc::new(p));
        }
        let active = profiles
            .values()
            .max_by_key(|p| (p.last_used_at, p.created_at))
            .map(|p| p.id)
            .ok_or(ProfileError::NotFound)?;
        let (tx, _) = watch::channel(profiles[&active].clone());
        let store = Self {
            inner: Arc::new(Inner {
                dir: dir.to_owned(),
                clock,
                state: Mutex::new(State {
                    profiles,
                    active,
                    dirty,
                }),
                tx,
                io: Mutex::new(()),
                scheduled: AtomicBool::new(false),
                writes: AtomicUsize::new(0),
            }),
        };
        store.inner.write_dirty()?;
        Ok(store)
    }

    /// Summaries of all profiles, oldest first.
    #[must_use]
    pub fn list(&self) -> Vec<ProfileSummary> {
        let st = self.inner.state.lock();
        let mut v: Vec<_> = st
            .profiles
            .values()
            .map(|p| ProfileSummary {
                id: p.id,
                name: p.name.clone(),
                description: p.description.clone(),
                active: p.id == st.active,
                created_at: p.created_at,
                last_used_at: p.last_used_at,
            })
            .collect();
        v.sort_by_key(|s| (s.created_at, s.id));
        v
    }

    /// Profile by id.
    #[must_use]
    pub fn get(&self, id: Uuid) -> Option<Arc<Profile>> {
        self.inner.state.lock().profiles.get(&id).cloned()
    }

    /// The active profile.
    #[must_use]
    pub fn active(&self) -> Arc<Profile> {
        self.inner.tx.borrow().clone()
    }

    /// Watch the active profile (fires on activation and on edits of the active profile).
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<Arc<Profile>> {
        self.inner.tx.subscribe()
    }

    /// Strong `ETag` (quoted) of the settings of `id`.
    #[must_use]
    pub fn etag(&self, id: Uuid) -> Option<String> {
        self.get(id).map(|p| p.settings_etag())
    }

    /// Number of profile files written so far (diagnostics and tests).
    #[must_use]
    pub fn write_count(&self) -> usize {
        self.inner.writes.load(Ordering::SeqCst)
    }

    /// Create a profile, optionally cloning the settings of another.
    pub fn create(
        &self,
        name: &str,
        clone_from: Option<Uuid>,
    ) -> Result<Arc<Profile>, ProfileError> {
        if name.trim().is_empty() {
            return Err(ProfileError::Validation(vec![violation(
                "/name",
                "must not be empty",
            )]));
        }
        let now = self.inner.clock.now();
        let p = {
            let mut st = self.inner.state.lock();
            let (settings, plugin_settings) = match clone_from {
                Some(src) => {
                    let src = st.profiles.get(&src).ok_or(ProfileError::NotFound)?;
                    (src.settings.clone(), src.plugin_settings.clone())
                }
                None => (Settings::default(), BTreeMap::new()),
            };
            let p = Arc::new(Profile {
                id: Uuid::now_v7(),
                name: name.trim().to_owned(),
                description: String::new(),
                created_at: now,
                last_used_at: now,
                settings,
                plugin_settings,
            });
            st.profiles.insert(p.id, p.clone());
            st.dirty.insert(p.id);
            p
        };
        self.inner.schedule();
        Ok(p)
    }

    /// Change name and/or description.
    pub fn rename(
        &self,
        id: Uuid,
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<Arc<Profile>, ProfileError> {
        self.rename_if_match(id, name, description, None)
    }

    /// Change metadata if the full profile still matches the optional entity tag.
    pub fn rename_if_match(
        &self,
        id: Uuid,
        name: Option<&str>,
        description: Option<&str>,
        if_match: Option<&str>,
    ) -> Result<Arc<Profile>, ProfileError> {
        if name.is_some_and(|n| n.trim().is_empty()) {
            return Err(ProfileError::Validation(vec![violation(
                "/name",
                "must not be empty",
            )]));
        }
        let p = self.mutate_with(Some(id), |p, active| {
            check_etag(if_match, || p.profile_etag(active))?;
            if let Some(n) = name {
                n.trim().clone_into(&mut p.name);
            }
            if let Some(d) = description {
                d.clone_into(&mut p.description);
            }
            Ok(())
        })?;
        Ok(p.0)
    }

    /// Delete a profile. The active profile cannot be deleted.
    pub fn delete(&self, id: Uuid) -> Result<(), ProfileError> {
        let _io = self.inner.io.lock();
        {
            let mut st = self.inner.state.lock();
            if !st.profiles.contains_key(&id) {
                return Err(ProfileError::NotFound);
            }
            if st.active == id {
                return Err(ProfileError::Active);
            }
            st.profiles.remove(&id);
            st.dirty.remove(&id);
        }
        for p in [
            file_path(&self.inner.dir, id),
            bak_path(&self.inner.dir, id),
        ] {
            match std::fs::remove_file(p) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    /// Make `id` the active profile and stamp `last_used_at`.
    pub fn activate(&self, id: Uuid) -> Result<Arc<Profile>, ProfileError> {
        self.activate_if_match(id, None)
    }

    /// Activate a profile if the current active profile matches the optional entity tag.
    pub fn activate_if_match(
        &self,
        id: Uuid,
        if_match: Option<&str>,
    ) -> Result<Arc<Profile>, ProfileError> {
        let now = self.inner.clock.now();
        let p = {
            let mut st = self.inner.state.lock();
            let active = st.profiles.get(&st.active).ok_or(ProfileError::NotFound)?;
            check_etag(if_match, || active.profile_etag(true))?;
            let mut p = (**st.profiles.get(&id).ok_or(ProfileError::NotFound)?).clone();
            p.last_used_at = now;
            let p = Arc::new(p);
            st.profiles.insert(id, p.clone());
            st.dirty.insert(id);
            st.active = id;
            self.inner.tx.send_replace(p.clone());
            p
        };
        self.inner.schedule();
        Ok(p)
    }

    /// Apply an RFC 7396 merge patch to the settings of `id`.
    ///
    /// A [`crate::SecretStatus`] placeholder at a secret field keeps the stored value (see
    /// [`crate::secret`]).
    ///
    /// Validated before the swap; on failure nothing changes. Returns the new profile and the
    /// JSON Pointers (relative to the settings document) of the changed nodes.
    pub fn patch_settings(
        &self,
        id: Uuid,
        merge_patch_doc: &Value,
        if_match: Option<&str>,
    ) -> Result<(Arc<Profile>, Vec<String>), ProfileError> {
        self.patch_settings_with(id, merge_patch_doc, if_match, |_, _| {
            Err(vec![violation("/plugins", "no plugin settings here")])
        })
    }

    /// [`Self::patch_settings`] for a document whose member `plugins` holds the settings of
    /// plugins. `plugins` applies that part of the patch: it validates the values against the
    /// plugin's schema, which this crate does not know. Both parts change together or not at all.
    pub fn patch_settings_with(
        &self,
        id: Uuid,
        merge_patch_doc: &Value,
        if_match: Option<&str>,
        plugins: impl FnOnce(
            &Value,
            &mut BTreeMap<String, PluginSettings>,
        ) -> Result<(), Vec<Violation>>,
    ) -> Result<(Arc<Profile>, Vec<String>), ProfileError> {
        let mut rest = merge_patch_doc.clone();
        let plugin_patch = rest
            .as_object_mut()
            .and_then(|document| document.remove(PLUGINS_KEY));
        let merge_patch_doc = &rest;
        let (p, changed) = self.mutate_with(Some(id), |p, _| {
            check_etag(if_match, || p.settings_etag())?;
            let old = serde_json::to_value(&p.settings)
                .map_err(|e| ProfileError::Parse(e.to_string()))?;
            if !merge_patch_doc.is_object() {
                return Err(ProfileError::Validation(vec![violation(
                    "",
                    "merge patch must be a JSON object",
                )]));
            }
            let mut new = old.clone();
            merge_patch(&mut new, merge_patch_doc);
            restore_placeholders(&mut new, &old);
            let settings: Settings = match serde_json::from_value(new.clone()) {
                Ok(s) => s,
                Err(e) => {
                    return Err(ProfileError::Validation(pinpoint(
                        &old,
                        merge_patch_doc,
                        &e,
                    )));
                }
            };
            let v = settings.validate();
            if !v.is_empty() {
                return Err(ProfileError::Validation(v));
            }
            let mut changed = Vec::new();
            let new_norm =
                serde_json::to_value(&settings).map_err(|e| ProfileError::Parse(e.to_string()))?;
            diff_pointers(&old, &new_norm, "", &mut changed);
            if let Some(patch) = &plugin_patch {
                let before = plugin_values(&p.plugin_settings);
                plugins(patch, &mut p.plugin_settings).map_err(ProfileError::Validation)?;
                let after = plugin_values(&p.plugin_settings);
                diff_pointers(&before, &after, &format!("/{PLUGINS_KEY}"), &mut changed);
            }
            p.settings = settings;
            Ok(changed)
        })?;
        Ok((p, changed))
    }

    /// Replace the active profile's observing site, optionally checking its site entity tag.
    /// Returns JSON Pointers relative to the settings document for the change notification.
    pub fn replace_active_site(
        &self,
        site: SiteSettings,
        if_match: Option<&str>,
    ) -> Result<(Arc<Profile>, Vec<String>), ProfileError> {
        self.mutate_with(None, |profile, _| {
            check_etag(if_match, || profile.site_etag())?;
            let mut violations = Vec::new();
            site.validate("", &mut violations);
            if !violations.is_empty() {
                return Err(ProfileError::Validation(violations));
            }

            let old = serde_json::to_value(&profile.settings.site)
                .map_err(|e| ProfileError::Parse(e.to_string()))?;
            let new =
                serde_json::to_value(&site).map_err(|e| ProfileError::Parse(e.to_string()))?;
            let mut changed = Vec::new();
            diff_pointers(&old, &new, "/site", &mut changed);
            profile.settings.site = site;
            Ok(changed)
        })
    }

    /// Mutate the settings of `id` through a closure (internal callers). Validated.
    pub fn update_settings(
        &self,
        id: Uuid,
        f: impl FnOnce(&mut Settings),
    ) -> Result<Arc<Profile>, ProfileError> {
        let (p, ()) = self.mutate(id, |p| {
            let mut s = p.settings.clone();
            f(&mut s);
            let v = s.validate();
            if !v.is_empty() {
                return Err(ProfileError::Validation(v));
            }
            p.settings = s;
            Ok(())
        })?;
        Ok(p)
    }

    /// JSON Schema (draft 2020-12) of [`Settings`], with shared definitions under `$defs`.
    #[must_use]
    pub fn json_schema() -> Value {
        #[derive(utoipa::OpenApi)]
        #[openapi(components(schemas(Settings, Profile, ProfileSummary, Violation)))]
        struct Doc;
        let doc = serde_json::to_value(<Doc as utoipa::OpenApi>::openapi()).unwrap_or(Value::Null);
        let schemas = doc
            .pointer("/components/schemas")
            .cloned()
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        let mut root = schemas.get("Settings").cloned().unwrap_or(Value::Null);
        if let Some(o) = root.as_object_mut() {
            o.insert(
                "$schema".into(),
                Value::from("https://json-schema.org/draft/2020-12/schema"),
            );
            o.insert("$defs".into(), schemas);
        }
        let text = root
            .to_string()
            .replace("#/components/schemas/", "#/$defs/");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    /// Write all pending changes to disk now.
    pub async fn flush(&self) -> Result<(), ProfileError> {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || inner.write_dirty())
            .await
            .map_err(|e| ProfileError::Io(std::io::Error::other(e.to_string())))?
    }

    fn mutate<T>(
        &self,
        id: Uuid,
        f: impl FnOnce(&mut Profile) -> Result<T, ProfileError>,
    ) -> Result<(Arc<Profile>, T), ProfileError> {
        self.mutate_with(Some(id), |p, _| f(p))
    }

    fn mutate_with<T>(
        &self,
        id: Option<Uuid>,
        f: impl FnOnce(&mut Profile, bool) -> Result<T, ProfileError>,
    ) -> Result<(Arc<Profile>, T), ProfileError> {
        let out = {
            let mut st = self.inner.state.lock();
            let id = id.unwrap_or(st.active);
            let cur = st.profiles.get(&id).ok_or(ProfileError::NotFound)?;
            let mut p = (**cur).clone();
            let t = f(&mut p, st.active == id)?;
            if p == **cur {
                return Ok((cur.clone(), t));
            }
            let p = Arc::new(p);
            st.profiles.insert(id, p.clone());
            st.dirty.insert(id);
            if st.active == id {
                self.inner.tx.send_replace(p.clone());
            }
            (p, t)
        };
        self.inner.schedule();
        Ok(out)
    }
}

fn check_etag(header: Option<&str>, current: impl FnOnce() -> String) -> Result<(), ProfileError> {
    if header.is_some_and(|header| !etag_matches(header, &current())) {
        Err(ProfileError::PreconditionFailed)
    } else {
        Ok(())
    }
}

/// Find which leaves of the patch make deserialization fail.
fn pinpoint(base: &Value, patch: &Value, whole: &serde_json::Error) -> Vec<Violation> {
    let mut leaves = Vec::new();
    patch_leaves(patch, "", &mut leaves);
    let mut out = Vec::new();
    for (ptr, leaf) in leaves {
        let mut v = base.clone();
        merge_patch(&mut v, &nest(&ptr, leaf));
        restore_placeholders(&mut v, base);
        if let Err(e) = serde_json::from_value::<Settings>(v) {
            out.push(violation(&ptr, e.to_string()));
        }
    }
    if out.is_empty() {
        out.push(violation("", whole.to_string()));
    }
    out
}

impl Inner {
    fn schedule(self: &Arc<Self>) {
        if self.scheduled.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(h) = tokio::runtime::Handle::try_current() {
            let me = self.clone();
            h.spawn(async move {
                tokio::time::sleep(DEBOUNCE).await;
                me.scheduled.store(false, Ordering::SeqCst);
                let m2 = me.clone();
                let _ = tokio::task::spawn_blocking(move || m2.write_dirty()).await;
            });
        } else {
            self.scheduled.store(false, Ordering::SeqCst);
            let _ = self.write_dirty();
        }
    }

    fn write_dirty(&self) -> Result<(), ProfileError> {
        let _io = self.io.lock();
        let todo: Vec<Arc<Profile>> = {
            let mut st = self.state.lock();
            let ids: Vec<Uuid> = st.dirty.drain().collect();
            ids.into_iter()
                .filter_map(|i| st.profiles.get(&i).cloned())
                .collect()
        };
        let mut first_err = None;
        for p in todo {
            if let Err(e) = self.write_one(&p) {
                self.state.lock().dirty.insert(p.id);
                first_err.get_or_insert(e);
            }
        }
        first_err.map_or(Ok(()), Err)
    }

    fn write_one(&self, p: &Profile) -> Result<(), ProfileError> {
        let main = file_path(&self.dir, p.id);
        let bytes = serde_json::to_vec_pretty(p).map_err(|e| ProfileError::Parse(e.to_string()))?;
        // Keep the previous good copy as `.bak` before replacing it.
        if let Ok(old) = std::fs::read(&main)
            && serde_json::from_slice::<Value>(&old).is_ok()
        {
            atomic_write_private(&bak_path(&self.dir, p.id), &old)?;
        }
        // Profiles hold secrets (API keys): owner-only on Unix.
        atomic_write_private(&main, &bytes)?;
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}
