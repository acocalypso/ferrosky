// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Channel configuration as stored in `notifications.toml`.

use serde::{Deserialize, Serialize};

/// A credential. It serializes as the plain string (the store needs it) but never prints in
/// `Debug` output, so it cannot reach a log line by accident.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    /// Wrap a value.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The value, for use in a request.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// True for the empty string.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// Kind of a channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChannelKind {
    /// ntfy.sh or a self-hosted ntfy server.
    Ntfy,
    /// Pushover.
    Pushover,
    /// A Discord webhook.
    Discord,
    /// A generic JSON webhook.
    Webhook,
}

impl ChannelKind {
    /// Every kind this build can send to.
    pub const ALL: [Self; 4] = [Self::Ntfy, Self::Pushover, Self::Discord, Self::Webhook];

    /// Wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ntfy => "ntfy",
            Self::Pushover => "pushover",
            Self::Discord => "discord",
            Self::Webhook => "webhook",
        }
    }
}

/// A field of a configuration that cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    /// JSON Pointer relative to the channel settings object, for example `/topic`.
    pub pointer: String,
    /// What is wrong.
    pub message: String,
}

impl Violation {
    fn new(pointer: &str, message: &str) -> Self {
        Self {
            pointer: pointer.to_owned(),
            message: message.to_owned(),
        }
    }
}

fn default_ntfy_server() -> String {
    "https://ntfy.sh".to_owned()
}

fn default_pushover_url() -> String {
    "https://api.pushover.net/1/messages.json".to_owned()
}

/// ntfy settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NtfyConfig {
    /// Server base URL (default `https://ntfy.sh`).
    #[serde(default = "default_ntfy_server")]
    pub server: String,
    /// Topic. It is the address of the feed, so choose a hard to guess one.
    pub topic: String,
    /// Access token of a protected topic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<Secret>,
}

/// Pushover settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushoverConfig {
    /// Message API URL (default: the official endpoint).
    #[serde(default = "default_pushover_url")]
    pub api_url: String,
    /// Application API token.
    pub app_token: Secret,
    /// User or group key.
    pub user_key: Secret,
    /// Send to one device only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
}

/// Discord webhook settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordConfig {
    /// The webhook URL; its path holds the credential.
    pub webhook_url: Secret,
}

/// Generic webhook settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookConfig {
    /// Target URL; it may carry a token, so it is treated as a secret.
    pub url: Secret,
    /// Sent as `Authorization: Bearer <token>` when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<Secret>,
}

/// Settings of one channel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChannelConfig {
    /// ntfy.
    Ntfy(NtfyConfig),
    /// Pushover.
    Pushover(PushoverConfig),
    /// Discord.
    Discord(DiscordConfig),
    /// Generic webhook.
    Webhook(WebhookConfig),
}

fn url_problem(pointer: &str, value: &str, out: &mut Vec<Violation>) {
    match reqwest::Url::parse(value.trim()) {
        Ok(url) if matches!(url.scheme(), "http" | "https") && url.host_str().is_some() => {}
        _ => out.push(Violation::new(pointer, "must be an http or https URL")),
    }
}

impl ChannelConfig {
    /// The kind of the settings.
    #[must_use]
    pub fn kind(&self) -> ChannelKind {
        match self {
            Self::Ntfy(_) => ChannelKind::Ntfy,
            Self::Pushover(_) => ChannelKind::Pushover,
            Self::Discord(_) => ChannelKind::Discord,
            Self::Webhook(_) => ChannelKind::Webhook,
        }
    }

    /// Check the settings. An empty list means they can be used.
    #[must_use]
    pub fn validate(&self) -> Vec<Violation> {
        let mut out = Vec::new();
        match self {
            Self::Ntfy(c) => {
                url_problem("/server", &c.server, &mut out);
                let topic = c.topic.trim();
                if topic.is_empty()
                    || topic.len() > 64
                    || !topic
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
                {
                    out.push(Violation::new(
                        "/topic",
                        "1 to 64 letters, digits, hyphens or underscores",
                    ));
                }
            }
            Self::Pushover(c) => {
                url_problem("/apiUrl", &c.api_url, &mut out);
                if c.app_token.is_empty() {
                    out.push(Violation::new(
                        "/appToken",
                        "the application token is required",
                    ));
                }
                if c.user_key.is_empty() {
                    out.push(Violation::new("/userKey", "the user key is required"));
                }
            }
            Self::Discord(c) => {
                if c.webhook_url.is_empty() {
                    out.push(Violation::new("/webhookUrl", "the webhook URL is required"));
                } else {
                    url_problem("/webhookUrl", c.webhook_url.expose(), &mut out);
                }
            }
            Self::Webhook(c) => {
                if c.url.is_empty() {
                    out.push(Violation::new("/url", "the URL is required"));
                } else {
                    url_problem("/url", c.url.expose(), &mut out);
                }
            }
        }
        out
    }

    /// Where the channel sends to, without any credential: the host (and port) of the server.
    #[must_use]
    pub fn target(&self) -> String {
        let raw = match self {
            Self::Ntfy(c) => c.server.as_str(),
            Self::Pushover(c) => c.api_url.as_str(),
            Self::Discord(c) => c.webhook_url.expose(),
            Self::Webhook(c) => c.url.expose(),
        };
        reqwest::Url::parse(raw.trim())
            .ok()
            .and_then(|url| {
                url.host_str().map(|host| match url.port() {
                    Some(port) => format!("{host}:{port}"),
                    None => host.to_owned(),
                })
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_secrets() {
        let config = ChannelConfig::Discord(DiscordConfig {
            webhook_url: Secret::new("https://discord.com/api/webhooks/1/SECRET-TOKEN"),
        });
        assert!(!format!("{config:?}").contains("SECRET-TOKEN"));
        assert_eq!(config.target(), "discord.com");
    }

    #[test]
    fn validation_points_at_fields() {
        let bad = ChannelConfig::Ntfy(NtfyConfig {
            server: "ftp://x".into(),
            topic: "has space".into(),
            token: None,
        });
        let pointers: Vec<_> = bad.validate().into_iter().map(|v| v.pointer).collect();
        assert_eq!(pointers, ["/server", "/topic"]);
        let good = ChannelConfig::Ntfy(NtfyConfig {
            server: "http://127.0.0.1:8080".into(),
            topic: "astro-1".into(),
            token: None,
        });
        assert_eq!(good.validate(), Vec::new());
        assert_eq!(good.target(), "127.0.0.1:8080");
    }

    #[test]
    fn toml_round_trip_keeps_the_tag() {
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct Wrap {
            channel: Vec<ChannelConfig>,
        }
        let wrap = Wrap {
            channel: vec![
                ChannelConfig::Ntfy(NtfyConfig {
                    server: "https://ntfy.sh".into(),
                    topic: "t".into(),
                    token: Some(Secret::new("tk")),
                }),
                ChannelConfig::Webhook(WebhookConfig {
                    url: Secret::new("https://example.org/h"),
                    token: None,
                }),
            ],
        };
        let text = toml::to_string(&wrap).unwrap();
        assert!(text.contains("kind = \"ntfy\""), "{text}");
        let back: Wrap = toml::from_str(&text).unwrap();
        assert_eq!(back, wrap);
    }
}
