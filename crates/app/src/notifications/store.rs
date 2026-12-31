// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The channel store: `<data>/notifications.toml`, written atomically with owner-only
//! permissions. Secrets are stored in clear text (the daemon has to send them) and leave the
//! process only through [`ChannelRecord::view`], which reduces them to `{set}`.

use super::NotificationError;
use crate::paths::atomic_write;
use ferrosky_notify::{
    ChannelConfig, DiscordConfig, EmailConfig, EmailSecurity, NtfyConfig, PushoverConfig, Secret,
    Violation, WebhookConfig,
};
use ferrosky_proto::{
    ChannelSettingsInput, ChannelSettingsView, NotificationChannel, NotificationChannelInput,
    NotificationRule, NotificationSecret, NotificationSecretInput,
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

/// Most channels a daemon keeps.
pub const MAX_CHANNELS: usize = 16;

/// Rules a new channel delivers when the request names none: everything except the noisy ones.
pub(super) const DEFAULT_RULES: [NotificationRule; 9] = [
    NotificationRule::SequenceFinished,
    NotificationRule::SequenceFailed,
    NotificationRule::SequenceWarning,
    NotificationRule::DeviceLost,
    NotificationRule::SafetyUnsafe,
    NotificationRule::GuidingLost,
    NotificationRule::MeridianFlipFailed,
    NotificationRule::ImageSaveFailed,
    NotificationRule::SessionReport,
];

/// One stored channel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelRecord {
    /// Channel id.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// Deliver at all.
    pub enabled: bool,
    /// Rules this channel delivers.
    pub rules: Vec<NotificationRule>,
    /// Service settings, secrets included.
    pub settings: ChannelConfig,
}

/// Version of the file. Version 2 knows [`NotificationRule::SequenceWarning`].
const FILE_VERSION: u32 = 2;

/// Channels from before a rule existed also deliver it, when they deliver its closest relative.
fn with_new_rules(mut doc: FileDoc) -> Vec<ChannelRecord> {
    if doc.version < 2 {
        for channel in &mut doc.channels {
            if channel.rules.contains(&NotificationRule::SequenceFailed)
                && !channel.rules.contains(&NotificationRule::SequenceWarning)
            {
                channel.rules.push(NotificationRule::SequenceWarning);
            }
        }
    }
    doc.channels
}

#[derive(Default, Serialize, Deserialize)]
struct FileDoc {
    #[serde(default)]
    version: u32,
    #[serde(default, rename = "channel")]
    channels: Vec<ChannelRecord>,
}

impl ChannelRecord {
    /// Entity tag: a digest of the whole record, so a changed secret changes it too.
    #[must_use]
    pub fn etag(&self) -> String {
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        hex::encode(&Sha256::digest(&bytes)[..8])
    }

    /// The wire form: secrets reduced to whether they are set.
    #[must_use]
    pub fn view(&self) -> NotificationChannel {
        let set = |secret: &Secret| NotificationSecret {
            set: !secret.is_empty(),
        };
        let opt = |secret: Option<&Secret>| NotificationSecret {
            set: secret.is_some_and(|s| !s.is_empty()),
        };
        let settings = match &self.settings {
            ChannelConfig::Ntfy(c) => ChannelSettingsView::Ntfy {
                server: c.server.clone(),
                topic: c.topic.clone(),
                token: opt(c.token.as_ref()),
            },
            ChannelConfig::Pushover(c) => ChannelSettingsView::Pushover {
                api_url: c.api_url.clone(),
                app_token: set(&c.app_token),
                user_key: set(&c.user_key),
                device: c.device.clone(),
            },
            ChannelConfig::Discord(c) => ChannelSettingsView::Discord {
                webhook_url: set(&c.webhook_url),
            },
            ChannelConfig::Webhook(c) => ChannelSettingsView::Webhook {
                url: set(&c.url),
                token: opt(c.token.as_ref()),
            },
            ChannelConfig::Email(c) => ChannelSettingsView::Email {
                server: c.server.clone(),
                port: c.port,
                security: match c.security {
                    EmailSecurity::Tls => ferrosky_proto::EmailSecurity::Tls,
                    EmailSecurity::StartTls => ferrosky_proto::EmailSecurity::StartTls,
                    EmailSecurity::None => ferrosky_proto::EmailSecurity::None,
                },
                username: c.username.clone(),
                password: opt(c.password.as_ref()),
                from: c.from.clone(),
                to: c.to.clone(),
            },
        };
        NotificationChannel {
            id: self.id,
            name: self.name.clone(),
            enabled: self.enabled,
            rules: self.rules.clone(),
            target: self.settings.target(),
            settings,
            etag: self.etag(),
        }
    }
}

/// Resolve a secret of a request against the stored one.
///
/// `None` and the `{set}` placeholder keep the stored value, `""` clears it, a string replaces it.
fn merge_secret(
    input: Option<&NotificationSecretInput>,
    stored: Option<&Secret>,
) -> Option<Secret> {
    match input {
        None | Some(NotificationSecretInput::Placeholder(_)) => stored.cloned(),
        Some(NotificationSecretInput::Value(value)) if value.is_empty() => None,
        Some(NotificationSecretInput::Value(value)) => Some(Secret::new(value.clone())),
    }
}

fn trimmed(value: Option<&String>) -> Option<String> {
    value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

/// Apply the settings of a request on top of the stored settings (if any).
fn merge_settings(input: &ChannelSettingsInput, stored: Option<&ChannelConfig>) -> ChannelConfig {
    match input {
        ChannelSettingsInput::Ntfy {
            server,
            topic,
            token,
        } => {
            let old = match stored {
                Some(ChannelConfig::Ntfy(old)) => Some(old),
                _ => None,
            };
            ChannelConfig::Ntfy(NtfyConfig {
                server: trimmed(server.as_ref()).unwrap_or_else(|| "https://ntfy.sh".to_owned()),
                topic: topic.trim().to_owned(),
                token: merge_secret(token.as_ref(), old.and_then(|o| o.token.as_ref())),
            })
        }
        ChannelSettingsInput::Pushover {
            api_url,
            app_token,
            user_key,
            device,
        } => {
            let old = match stored {
                Some(ChannelConfig::Pushover(old)) => Some(old),
                _ => None,
            };
            ChannelConfig::Pushover(PushoverConfig {
                api_url: trimmed(api_url.as_ref())
                    .unwrap_or_else(|| "https://api.pushover.net/1/messages.json".to_owned()),
                app_token: merge_secret(app_token.as_ref(), old.map(|o| &o.app_token))
                    .unwrap_or_else(|| Secret::new("")),
                user_key: merge_secret(user_key.as_ref(), old.map(|o| &o.user_key))
                    .unwrap_or_else(|| Secret::new("")),
                device: trimmed(device.as_ref()),
            })
        }
        ChannelSettingsInput::Discord { webhook_url } => {
            let old = match stored {
                Some(ChannelConfig::Discord(old)) => Some(old),
                _ => None,
            };
            ChannelConfig::Discord(DiscordConfig {
                webhook_url: merge_secret(webhook_url.as_ref(), old.map(|o| &o.webhook_url))
                    .unwrap_or_else(|| Secret::new("")),
            })
        }
        ChannelSettingsInput::Webhook { url, token } => {
            let old = match stored {
                Some(ChannelConfig::Webhook(old)) => Some(old),
                _ => None,
            };
            ChannelConfig::Webhook(WebhookConfig {
                url: merge_secret(url.as_ref(), old.map(|o| &o.url))
                    .unwrap_or_else(|| Secret::new("")),
                token: merge_secret(token.as_ref(), old.and_then(|o| o.token.as_ref())),
            })
        }
        ChannelSettingsInput::Email {
            server,
            port,
            security,
            username,
            password,
            from,
            to,
        } => {
            let old = match stored {
                Some(ChannelConfig::Email(old)) => Some(old),
                _ => None,
            };
            let security = match security.unwrap_or_default() {
                ferrosky_proto::EmailSecurity::Tls => EmailSecurity::Tls,
                ferrosky_proto::EmailSecurity::StartTls => EmailSecurity::StartTls,
                ferrosky_proto::EmailSecurity::None => EmailSecurity::None,
            };
            let username = trimmed(username.as_ref());
            // The password was stored for one server: another server must not receive it.
            let same_server = old.filter(|o| o.server.trim().eq_ignore_ascii_case(server.trim()));
            ChannelConfig::Email(EmailConfig {
                server: server.trim().to_owned(),
                port: port.unwrap_or_else(|| security.port()),
                security,
                password: username.as_ref().and_then(|_| {
                    merge_secret(
                        password.as_ref(),
                        same_server.and_then(|o| o.password.as_ref()),
                    )
                }),
                from: trimmed(from.as_ref())
                    .or_else(|| username.clone())
                    .unwrap_or_default(),
                to: to
                    .iter()
                    .map(|to| to.trim().to_owned())
                    .filter(|to| !to.is_empty())
                    .collect(),
                username,
            })
        }
    }
}

/// The checks that need no other channel: name, rules and settings.
fn check(record: &ChannelRecord) -> Vec<Violation> {
    let mut out = Vec::new();
    let name = record.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        out.push(Violation {
            pointer: "/name".into(),
            message: "1 to 64 characters".into(),
        });
    }
    out.extend(record.settings.validate().into_iter().map(|v| Violation {
        pointer: format!("/settings{}", v.pointer),
        message: v.message,
    }));
    out
}

/// The channels of the daemon, in memory and in `notifications.toml`.
pub(super) struct ChannelStore {
    path: PathBuf,
    channels: RwLock<Arc<Vec<ChannelRecord>>>,
    gate: tokio::sync::Mutex<()>,
}

impl ChannelStore {
    /// Read the file (a missing file is an empty store).
    pub(super) async fn open(data: PathBuf) -> Result<Self, NotificationError> {
        let path = data.join("notifications.toml");
        let read = path.clone();
        let channels =
            tokio::task::spawn_blocking(move || -> Result<Vec<ChannelRecord>, String> {
                match std::fs::read_to_string(&read) {
                    Ok(text) => toml::from_str::<FileDoc>(&text)
                        .map(with_new_rules)
                        .map_err(|e| format!("{}: {e}", read.display())),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
                    Err(e) => Err(format!("{}: {e}", read.display())),
                }
            })
            .await
            .map_err(|e| NotificationError::Store(e.to_string()))?
            .map_err(NotificationError::Store)?;
        Ok(Self {
            path,
            channels: RwLock::new(Arc::new(channels)),
            gate: tokio::sync::Mutex::new(()),
        })
    }

    /// The current channels.
    pub(super) fn snapshot(&self) -> Arc<Vec<ChannelRecord>> {
        self.channels.read().clone()
    }

    pub(super) fn get(&self, id: Uuid) -> Option<ChannelRecord> {
        self.snapshot().iter().find(|c| c.id == id).cloned()
    }

    async fn persist(&self, channels: Vec<ChannelRecord>) -> Result<(), NotificationError> {
        let path = self.path.clone();
        let text = {
            let doc = FileDoc {
                version: FILE_VERSION,
                channels: channels.clone(),
            };
            toml::to_string_pretty(&doc).map_err(|e| NotificationError::Store(e.to_string()))?
        };
        tokio::task::spawn_blocking(move || atomic_write(&path, text.as_bytes()))
            .await
            .map_err(|e| NotificationError::Store(e.to_string()))?
            .map_err(|e| NotificationError::Store(e.to_string()))?;
        *self.channels.write() = Arc::new(channels);
        Ok(())
    }

    fn violations(
        mut list: Vec<Violation>,
        others: &[ChannelRecord],
        record: &ChannelRecord,
    ) -> Vec<Violation> {
        if others
            .iter()
            .any(|c| c.id != record.id && c.name.trim().eq_ignore_ascii_case(record.name.trim()))
        {
            list.push(Violation {
                pointer: "/name".into(),
                message: "another channel already has this name".into(),
            });
        }
        list
    }

    /// Add a channel.
    pub(super) async fn create(
        &self,
        input: &NotificationChannelInput,
    ) -> Result<ChannelRecord, NotificationError> {
        let _gate = self.gate.lock().await;
        let mut channels = (*self.snapshot()).clone();
        if channels.len() >= MAX_CHANNELS {
            return Err(NotificationError::Limit);
        }
        let record = ChannelRecord {
            id: Uuid::now_v7(),
            name: input.name.trim().to_owned(),
            enabled: input.enabled.unwrap_or(true),
            rules: normalise_rules(input.rules.as_deref()),
            settings: merge_settings(&input.settings, None),
        };
        let problems = Self::violations(check(&record), &channels, &record);
        if !problems.is_empty() {
            return Err(NotificationError::Invalid(problems));
        }
        channels.push(record.clone());
        self.persist(channels).await?;
        Ok(record)
    }

    /// Replace a channel. The kind may change; secrets of the same kind carry over.
    pub(super) async fn replace(
        &self,
        id: Uuid,
        if_match: Option<&str>,
        input: &NotificationChannelInput,
    ) -> Result<ChannelRecord, NotificationError> {
        let _gate = self.gate.lock().await;
        let mut channels = (*self.snapshot()).clone();
        let index = channels
            .iter()
            .position(|c| c.id == id)
            .ok_or(NotificationError::NotFound(id))?;
        let old = channels[index].clone();
        check_etag(&old, if_match)?;
        let record = ChannelRecord {
            id,
            name: input.name.trim().to_owned(),
            enabled: input.enabled.unwrap_or(old.enabled),
            rules: input
                .rules
                .as_deref()
                .map_or_else(|| old.rules.clone(), |rules| normalise_rules(Some(rules))),
            settings: merge_settings(&input.settings, Some(&old.settings)),
        };
        let problems = Self::violations(check(&record), &channels, &record);
        if !problems.is_empty() {
            return Err(NotificationError::Invalid(problems));
        }
        channels[index] = record.clone();
        self.persist(channels).await?;
        Ok(record)
    }

    /// Remove a channel.
    pub(super) async fn delete(
        &self,
        id: Uuid,
        if_match: Option<&str>,
    ) -> Result<(), NotificationError> {
        let _gate = self.gate.lock().await;
        let mut channels = (*self.snapshot()).clone();
        let index = channels
            .iter()
            .position(|c| c.id == id)
            .ok_or(NotificationError::NotFound(id))?;
        check_etag(&channels[index], if_match)?;
        channels.remove(index);
        self.persist(channels).await
    }
}

fn check_etag(record: &ChannelRecord, if_match: Option<&str>) -> Result<(), NotificationError> {
    let current = record.etag();
    match if_match {
        None | Some("*") => Ok(()),
        Some(tag) if tag == current => Ok(()),
        Some(_) => Err(NotificationError::PreconditionFailed {
            current_etag: current,
        }),
    }
}

/// The requested rules without duplicates, or the defaults.
fn normalise_rules(requested: Option<&[NotificationRule]>) -> Vec<NotificationRule> {
    let mut rules: Vec<NotificationRule> =
        requested.map_or_else(|| DEFAULT_RULES.to_vec(), <[NotificationRule]>::to_vec);
    rules.sort_unstable();
    rules.dedup();
    rules
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ntfy(name: &str, token: Option<NotificationSecretInput>) -> NotificationChannelInput {
        NotificationChannelInput {
            name: name.into(),
            enabled: None,
            rules: None,
            settings: ChannelSettingsInput::Ntfy {
                server: Some("http://127.0.0.1:1".into()),
                topic: "astro".into(),
                token,
            },
        }
    }

    #[tokio::test]
    async fn crud_with_etag_secrets_and_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let store = ChannelStore::open(dir.path().to_path_buf()).await.unwrap();
        let created = store
            .create(&ntfy(
                "Phone",
                Some(NotificationSecretInput::Value("tk-1".into())),
            ))
            .await
            .unwrap();
        assert_eq!(created.rules.len(), DEFAULT_RULES.len());
        let view = created.view();
        let wire = serde_json::to_string(&view).unwrap();
        assert!(!wire.contains("tk-1"), "{wire}");
        assert_eq!(view.etag, created.etag());

        // The file holds the secret, and reopening finds the channel.
        let text = std::fs::read_to_string(dir.path().join("notifications.toml")).unwrap();
        assert!(text.contains("tk-1"));
        let again = ChannelStore::open(dir.path().to_path_buf()).await.unwrap();
        assert_eq!(again.get(created.id).unwrap(), created);

        // A placeholder keeps the secret; a stale tag is refused; "" clears.
        let kept = store
            .replace(
                created.id,
                Some(&created.etag()),
                &ntfy(
                    "Phone 2",
                    Some(NotificationSecretInput::Placeholder(NotificationSecret {
                        set: true,
                    })),
                ),
            )
            .await
            .unwrap();
        assert_ne!(kept.etag(), created.etag());
        let ChannelConfig::Ntfy(config) = &kept.settings else {
            panic!("kind changed");
        };
        assert_eq!(config.token.as_ref().unwrap().expose(), "tk-1");
        let stale = store
            .replace(created.id, Some(&created.etag()), &ntfy("Phone 3", None))
            .await;
        assert!(matches!(
            stale,
            Err(NotificationError::PreconditionFailed { .. })
        ));
        let cleared = store
            .replace(
                created.id,
                None,
                &ntfy(
                    "Phone 3",
                    Some(NotificationSecretInput::Value(String::new())),
                ),
            )
            .await
            .unwrap();
        assert!(!has_token(&cleared.view()));

        store.delete(created.id, Some("*")).await.unwrap();
        assert!(store.snapshot().is_empty());
    }

    #[tokio::test]
    async fn validation_names_the_fields_and_names_are_unique() {
        let dir = tempfile::tempdir().unwrap();
        let store = ChannelStore::open(dir.path().to_path_buf()).await.unwrap();
        let mut bad = ntfy("", None);
        bad.settings = ChannelSettingsInput::Discord { webhook_url: None };
        let Err(NotificationError::Invalid(problems)) = store.create(&bad).await else {
            panic!("expected a validation error");
        };
        let pointers: Vec<_> = problems.iter().map(|p| p.pointer.as_str()).collect();
        assert_eq!(pointers, ["/name", "/settings/webhookUrl"]);
        store.create(&ntfy("Phone", None)).await.unwrap();
        let Err(NotificationError::Invalid(problems)) = store.create(&ntfy("phone", None)).await
        else {
            panic!("expected a duplicate name error");
        };
        assert_eq!(problems[0].pointer, "/name");
    }

    fn has_token(channel: &NotificationChannel) -> bool {
        matches!(&channel.settings, ChannelSettingsView::Ntfy { token, .. } if token.set)
    }
}
