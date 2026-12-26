// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Settings sections of plugins (P1, T170).
//!
//! The manifest declares the section's schema. The values live in the profile
//! ([`ferrosky_profile::PluginSettings`]), so they survive a stopped, updated or removed plugin.
//! On the wire they are the member `plugins.<id>` of the profile's settings document, with
//! defaults filled in and secrets replaced by `{"set": bool}`. Only the plugin itself gets the
//! secret values, over its channel.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use ferrosky_plugin_meta::schema::{
    SECRET_KEYWORD, secret_pointers, valid_members, validate, with_defaults,
};
use ferrosky_plugin_meta::{PluginManifest, SettingsSection};
use ferrosky_profile::patch::merge_patch;
use ferrosky_profile::secret::ANY_INDEX;
use ferrosky_profile::{
    PLUGINS_KEY, PluginSettings, Profile, ProfileError, ProfileStore, SecretStatus, Violation,
};
use ferrosky_proto::plugin::{SaveSettings, SettingsSaved};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{Channel, PluginHost};
use crate::events::ProfileEvent;
use ferrosky_core::bus::Emitter;

/// Largest stored section, far below the frame limit of the channel.
const MAX_SECTION_BYTES: usize = 256 * 1024;
/// Time a plugin has to take a settings message off its queue.
const PUSH_TIMEOUT: Duration = Duration::from_secs(5);

/// Installed plugins with a settings section, by id.
type Sections = BTreeMap<String, Arc<PluginManifest>>;

fn violation(pointer: String, message: impl Into<String>) -> Violation {
    Violation {
        pointer,
        message: message.into(),
    }
}

/// Replace the node at each location of `pointer`; `f` gets its concrete pointer and value, and
/// returns the new value or `None` to remove it.
fn rewrite(
    value: &mut Value,
    pointer: &str,
    f: &mut dyn FnMut(&str, Option<Value>) -> Option<Value>,
) {
    fn walk(
        value: &mut Value,
        path: &[&str],
        at: &str,
        f: &mut dyn FnMut(&str, Option<Value>) -> Option<Value>,
    ) {
        let Some((head, tail)) = path.split_first() else {
            return;
        };
        match value {
            Value::Object(members) => {
                let key = head.replace("~1", "/").replace("~0", "~");
                let at = format!("{at}/{head}");
                if !tail.is_empty() {
                    if let Some(child) = members.get_mut(&key) {
                        walk(child, tail, &at, f);
                    }
                } else if let Some(next) = f(&at, members.get(&key).cloned()) {
                    members.insert(key, next);
                } else {
                    members.remove(&key);
                }
            }
            Value::Array(items) if *head == ANY_INDEX => {
                for (index, item) in items.iter_mut().enumerate() {
                    let at = format!("{at}/{index}");
                    if tail.is_empty() {
                        // Removing an entry would shift the others.
                        *item = f(&at, Some(item.take())).unwrap_or_else(|| Value::from(""));
                    } else {
                        walk(item, tail, &at, f);
                    }
                }
            }
            _ => {}
        }
    }
    let path: Vec<&str> = pointer.split('/').skip(1).collect();
    walk(value, &path, "", f);
}

/// Secrets remembered from an earlier schema that the current one does not mark.
fn former_secrets<'a>(
    stored: &'a PluginSettings,
    current: &'a [String],
) -> impl Iterator<Item = &'a String> {
    stored
        .secrets
        .iter()
        .filter(|pointer| !current.contains(pointer))
}

/// The complete values for the plugin: what is stored and still valid, with defaults.
fn effective(section: &SettingsSection, stored: Option<&PluginSettings>) -> Value {
    let values = stored.map_or_else(Map::new, |stored| {
        valid_members(&section.schema, &stored.values)
    });
    with_defaults(&section.schema, &Value::Object(values))
}

/// [`effective`] as clients see it, without any secret.
fn redacted(section: &SettingsSection, stored: Option<&PluginSettings>) -> Value {
    let mut values = effective(section, stored);
    let secrets = secret_pointers(&section.schema);
    if let Some(stored) = stored {
        // Its schema field is a plain string now, so it must not show up there.
        for pointer in former_secrets(stored, &secrets) {
            rewrite(&mut values, pointer, &mut |_, _| None);
        }
    }
    for pointer in &secrets {
        rewrite(&mut values, pointer, &mut |_, value| {
            let set = value.is_some_and(|value| value.as_str().is_none_or(|text| !text.is_empty()));
            Some(json!(SecretStatus { set }))
        });
    }
    values
}

/// Apply the merge patch of one section.
fn patch_section(
    id: &str,
    section: &SettingsSection,
    patch: &Value,
    stored: &PluginSettings,
) -> Result<PluginSettings, Vec<Violation>> {
    let base = format!("/{PLUGINS_KEY}/{id}");
    let Some(members) = patch.as_object() else {
        return Err(vec![violation(base, "must be an object or null")]);
    };
    let secrets = secret_pointers(&section.schema);
    let known = valid_members(&section.schema, &stored.values);
    let previous = Value::Object(stored.values.clone());
    let mut next = Value::Object(known.clone());
    merge_patch(&mut next, patch);
    for pointer in &secrets {
        rewrite(&mut next, pointer, &mut |at, value| {
            let value = value?;
            let kept = if serde_json::from_value::<SecretStatus>(value.clone()).is_ok() {
                previous.pointer(at).cloned()?
            } else {
                value
            };
            (!kept.is_null() && kept != "").then_some(kept)
        });
    }
    let issues = validate(&section.schema, &with_defaults(&section.schema, &next));
    if !issues.is_empty() {
        return Err(issues
            .into_iter()
            .map(|issue| violation(format!("{base}{}", issue.pointer), issue.message))
            .collect());
    }
    let mut values = match next {
        Value::Object(values) => values,
        _ => Map::new(),
    };
    // Values of another version of the plugin stay for a rollback.
    for (name, value) in &stored.values {
        if !known.contains_key(name) && !members.contains_key(name) {
            values.insert(name.clone(), value.clone());
        }
    }
    if serde_json::to_vec(&values).map_or(usize::MAX, |bytes| bytes.len()) > MAX_SECTION_BYTES {
        return Err(vec![violation(
            base,
            format!("may take at most {MAX_SECTION_BYTES} bytes"),
        )]);
    }
    let former = former_secrets(stored, &secrets)
        .filter(|pointer| {
            let place = pointer
                .split_once(&format!("/{ANY_INDEX}"))
                .map_or(pointer.as_str(), |(list, _)| list);
            patch.pointer(place).is_none()
        })
        .cloned()
        .collect::<Vec<_>>();
    Ok(PluginSettings {
        values,
        secrets: secrets.into_iter().chain(former).collect(),
    })
}

fn patch_all(
    sections: &Sections,
    patch: &Value,
    all: &mut BTreeMap<String, PluginSettings>,
) -> Result<(), Vec<Violation>> {
    let Some(patch) = patch.as_object() else {
        return Err(vec![violation(
            format!("/{PLUGINS_KEY}"),
            "must be an object",
        )]);
    };
    let mut violations = Vec::new();
    for (id, change) in patch {
        // `null` also forgets the settings of a plugin that is gone.
        if change.is_null() {
            all.remove(id);
            continue;
        }
        let section = sections
            .get(id)
            .and_then(|manifest| manifest.extensions.settings.as_ref());
        let Some(section) = section else {
            let id = id.replace('~', "~0").replace('/', "~1");
            violations.push(violation(
                format!("/{PLUGINS_KEY}/{id}"),
                "no installed plugin has this settings section",
            ));
            continue;
        };
        let stored = all.get(id).cloned().unwrap_or_default();
        match patch_section(id, section, change, &stored) {
            Ok(next) if next.values.is_empty() => {
                all.remove(id);
            }
            Ok(next) => {
                all.insert(id.clone(), next);
            }
            Err(found) => violations.extend(found),
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

/// The section's schema as `GET /settings/schema` shows it: secrets have the form of the
/// built-in ones (written as a string, read as `{"set": bool}`).
fn published_schema(manifest: &PluginManifest, section: &SettingsSection) -> Value {
    fn publish(schema: &mut Value) {
        if schema.get(SECRET_KEYWORD) == Some(&Value::Bool(true)) {
            let mut secret = json!(ferrosky_profile::secret::schema());
            for key in ["title", "description"] {
                if let Some(text) = schema.get(key) {
                    secret[key] = text.clone();
                }
            }
            *schema = secret;
            return;
        }
        if let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) {
            properties.values_mut().for_each(publish);
        }
        if let Some(items) = schema.get_mut("items") {
            publish(items);
        }
    }
    let mut schema = section.schema.clone();
    publish(&mut schema);
    schema["type"] = json!("object");
    schema["title"] = json!(section.title.as_deref().unwrap_or(&manifest.name));
    schema
}

/// Send the active profile's values to one plugin, unless it has them.
pub(super) async fn push(channel: &Channel, manifest: &PluginManifest, profiles: &ProfileStore) {
    let Some(section) = &manifest.extensions.settings else {
        return;
    };
    let sent = channel
        .push_settings(|| effective(section, profiles.active().plugin_settings.get(&manifest.id)));
    match tokio::time::timeout(PUSH_TIMEOUT, sent).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::debug!(plugin = %manifest.id, %error, "plugin settings not sent");
        }
        Err(_) => tracing::warn!(plugin = %manifest.id, "the plugin does not take its settings"),
    }
}

/// `saveSettings`: change the section of this plugin in the active profile. The id comes from
/// the manifest of the connection, so no other section can be reached.
pub(super) fn save(
    manifest: &Arc<PluginManifest>,
    profiles: Option<&ProfileStore>,
    events: Option<&Emitter<ProfileEvent>>,
    request: &SaveSettings,
) -> SettingsSaved {
    let refused = |reason: &str, message: String| SettingsSaved {
        id: request.id,
        reason: Some(reason.to_owned()),
        message: Some(message),
    };
    if manifest.extensions.settings.is_none() {
        return refused(
            "not-supported",
            "the manifest has no settings section".into(),
        );
    }
    let Some(profiles) = profiles else {
        return refused("not-supported", "there are no profiles".into());
    };
    if !request.values.is_object() {
        return refused("invalid-request", "the settings must be an object".into());
    }
    let sections = Sections::from([(manifest.id.clone(), Arc::clone(manifest))]);
    let patch = json!({ PLUGINS_KEY: { manifest.id.as_str(): request.values } });
    let active = profiles.active().id;
    match profiles.patch_settings_with(active, &patch, None, |patch, all| {
        patch_all(&sections, patch, all)
    }) {
        Ok((_, pointers)) => {
            if let Some(events) = events
                && !pointers.is_empty()
            {
                events.emit(ProfileEvent::SettingsChanged {
                    id: active,
                    pointers,
                });
            }
            SettingsSaved {
                id: request.id,
                reason: None,
                message: None,
            }
        }
        Err(ProfileError::Validation(found)) => {
            let text: Vec<String> = found
                .iter()
                .map(|v| format!("{}: {}", v.pointer, v.message))
                .collect();
            refused("invalid-request", text.join("; "))
        }
        Err(error) => refused("settings-not-saved", error.to_string()),
    }
}

impl PluginHost {
    /// The profiles whose settings the plugins get. Call it before [`Self::start_enabled`].
    pub fn set_profiles(&self, profiles: Arc<ProfileStore>) {
        *self.0.env.profiles.write() = Some(profiles);
    }

    fn sections(&self) -> Sections {
        self.0
            .installed
            .lock()
            .iter()
            .filter(|(_, plugin)| plugin.manifest.extensions.settings.is_some())
            .map(|(id, plugin)| (id.clone(), Arc::clone(&plugin.manifest)))
            .collect()
    }

    /// Schema of the `plugins` member of a settings document; `None` without any section.
    #[must_use]
    pub fn settings_schema(&self) -> Option<Value> {
        let sections: Map<String, Value> = self
            .sections()
            .into_iter()
            .filter_map(|(id, manifest)| {
                let section = manifest.extensions.settings.as_ref()?;
                Some((id, published_schema(&manifest, section)))
            })
            .collect();
        (!sections.is_empty()).then(|| {
            json!({
                "type": "object",
                "title": "Plugins",
                "description": "Settings of the installed plugins, by plugin id.",
                "properties": sections,
                "additionalProperties": false,
            })
        })
    }

    /// The `plugins` member of a profile's settings document, without secrets; `None` without
    /// any section. Stored settings of a removed plugin are not shown.
    #[must_use]
    pub fn settings_document(&self, profile: &Profile) -> Option<Value> {
        let sections: Map<String, Value> = self
            .sections()
            .into_iter()
            .filter_map(|(id, manifest)| {
                let section = manifest.extensions.settings.as_ref()?;
                let values = redacted(section, profile.plugin_settings.get(&id));
                Some((id, values))
            })
            .collect();
        (!sections.is_empty()).then_some(Value::Object(sections))
    }

    /// Patch a profile's settings document, its `plugins` member included.
    pub fn patch_settings(
        &self,
        profiles: &ProfileStore,
        profile: Uuid,
        patch: &Value,
        if_match: Option<&str>,
    ) -> Result<(Arc<Profile>, Vec<String>), ProfileError> {
        let sections = self.sections();
        profiles.patch_settings_with(profile, patch, if_match, |patch, all| {
            patch_all(&sections, patch, all)
        })
    }

    /// Send every running plugin its settings when they differ from what it got last. Call it
    /// after the active profile or its settings changed.
    pub async fn push_settings(&self) {
        let Some(profiles) = self.0.env.profiles.read().clone() else {
            return;
        };
        let running: Vec<_> = self
            .sections()
            .into_iter()
            .filter_map(|(id, manifest)| {
                let channel = self.channel(&id)?;
                // Before `register` the plugin gets them as its first settings message.
                channel
                    .registered()
                    .is_some_and(|registered| registered.settings)
                    .then_some((channel, manifest))
            })
            .collect();
        futures::future::join_all(
            running
                .iter()
                .map(|(channel, manifest)| push(channel, manifest, &profiles)),
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(schema: Value) -> SettingsSection {
        SettingsSection {
            title: None,
            schema,
        }
    }

    fn v1() -> SettingsSection {
        section(json!({
            "type": "object",
            "properties": {
                "apiKey": {"type": "string", "x-ferrosky-secret": true},
                "level": {"type": "integer", "minimum": 1, "maximum": 5, "default": 2},
                "hosts": {"type": "array", "items": {"type": "object", "properties": {
                    "name": {"type": "string"},
                    "password": {"type": "string", "x-ferrosky-secret": true}
                }}}
            },
            "additionalProperties": false
        }))
    }

    fn patched(
        section: &SettingsSection,
        stored: &PluginSettings,
        patch: &Value,
    ) -> PluginSettings {
        patch_section("demo", section, patch, stored).unwrap()
    }

    #[test]
    fn secrets_are_kept_replaced_and_cleared() {
        let section = v1();
        let stored = patched(
            &section,
            &PluginSettings::default(),
            &json!({"apiKey": "s3cret", "hosts": [{"name": "a", "password": "pw1"}]}),
        );
        let read = redacted(&section, Some(&stored));
        assert_eq!(
            read,
            json!({"apiKey": {"set": true}, "level": 2,
                   "hosts": [{"name": "a", "password": {"set": true}}]})
        );
        // The document sent back changes nothing but the filled-in defaults.
        let kept = patched(&section, &stored, &read);
        assert_eq!(kept.values["apiKey"], "s3cret");
        assert_eq!(kept.values["hosts"][0]["password"], "pw1");
        for cleared in [json!({"apiKey": null}), json!({"apiKey": ""})] {
            let next = patched(&section, &stored, &cleared);
            assert!(!next.values.contains_key("apiKey"));
            assert_eq!(
                redacted(&section, Some(&next))["apiKey"],
                json!({"set": false})
            );
        }
        assert_eq!(effective(&section, Some(&stored))["apiKey"], "s3cret");
        assert!(!format!("{stored:?}").contains("s3cret"));
    }

    #[test]
    fn violations_name_the_member_and_never_the_value() {
        let found = patch_section(
            "demo",
            &v1(),
            &json!({"level": 9, "other": "s3cret", "apiKey": 4711}),
            &PluginSettings::default(),
        )
        .unwrap_err();
        let pointers: Vec<&str> = found.iter().map(|v| v.pointer.as_str()).collect();
        for pointer in [
            "/plugins/demo/level",
            "/plugins/demo/other",
            "/plugins/demo/apiKey",
        ] {
            assert!(pointers.contains(&pointer), "{found:?}");
        }
        let text = format!("{found:?}");
        assert!(!text.contains("s3cret") && !text.contains("4711"));
    }

    #[test]
    fn a_secret_stays_hidden_when_an_update_unmarks_it() {
        let stored = patched(
            &v1(),
            &PluginSettings::default(),
            &json!({"apiKey": "s3cret", "level": 4}),
        );
        let v2 = section(json!({
            "properties": {"apiKey": {"type": "string"}, "level": {"type": "string"}}
        }));
        assert_eq!(redacted(&v2, Some(&stored)), json!({}));
        let next = patched(&v2, &stored, &json!({"level": "high"}));
        assert_eq!(redacted(&v2, Some(&next)), json!({"level": "high"}));
        // Writing the field through the new schema makes it an ordinary value.
        let next = patched(&v2, &next, &json!({"apiKey": "public"}));
        assert_eq!(redacted(&v2, Some(&next))["apiKey"], "public");
        // The number of the first version came back after a rollback without a write.
        assert_eq!(effective(&v1(), Some(&stored))["level"], 4);
    }

    #[test]
    fn a_plugin_saves_its_own_section_only() {
        let manifest = Arc::new(
            PluginManifest::parse(
                r#"
id = "demo"
name = "Demo"
version = "1.0.0"
license = "MPL-2.0"
authors = ["a"]
repository = "https://example.org/demo"
ferrosky = ">=0.2.0"
protocol = 1
scope = "read"

[entry]
x86_64-unknown-linux-gnu = "demo"

[extensions.settings.schema]
type = "object"
additionalProperties = false

[extensions.settings.schema.properties.apiKey]
type = "string"
x-ferrosky-secret = true

[extensions.settings.schema.properties.level]
type = "integer"
maximum = 5
"#,
            )
            .unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(ferrosky_core::clock::SystemClock);
        let profiles = ProfileStore::open(dir.path(), clock).unwrap();
        let write = |values: Value| {
            let request = SaveSettings { id: 4, values };
            save(&manifest, Some(&profiles), None, &request)
        };
        let stored = || profiles.active().plugin_settings["demo"].values.clone();
        assert_eq!(write(json!({"apiKey": "s3cret", "level": 2})).reason, None);
        // A member that is left out stays, the secret included.
        assert_eq!(write(json!({"level": 3})).reason, None);
        assert_eq!(stored()["apiKey"], "s3cret");
        assert_eq!(stored()["level"], 3);
        let refused = write(json!({"level": 9}));
        assert_eq!(refused.reason.as_deref(), Some("invalid-request"));
        assert!(refused.message.unwrap().contains("/plugins/demo/level"));
        // Members that look like other sections stay inside its own, where the schema refuses them.
        let other = write(json!({"plugins": {"other": {"level": 1}}}));
        assert_eq!(other.reason.as_deref(), Some("invalid-request"));
        for wrong in [Value::Null, json!(3)] {
            assert_eq!(write(wrong).reason.as_deref(), Some("invalid-request"));
        }
        assert_eq!(stored()["level"], 3);
        assert_eq!(profiles.active().plugin_settings.len(), 1);
    }

    #[test]
    fn removed_plugins_keep_their_values_until_they_are_cleared() {
        let mut all = BTreeMap::from([(
            "gone".to_owned(),
            PluginSettings {
                values: json!({"a": 1}).as_object().unwrap().clone(),
                ..PluginSettings::default()
            },
        )]);
        let none = Sections::new();
        let refused = patch_all(&none, &json!({"gone": {"a": 2}}), &mut all).unwrap_err();
        assert_eq!(refused[0].pointer, "/plugins/gone");
        assert_eq!(all["gone"].values["a"], 1);
        patch_all(&none, &json!({"gone": null}), &mut all).unwrap();
        assert!(all.is_empty());
    }
}
