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
    /// Email through an SMTP server.
    Email,
}

impl ChannelKind {
    /// Every kind this build can send to.
    pub const ALL: [Self; 5] = [
        Self::Ntfy,
        Self::Pushover,
        Self::Discord,
        Self::Webhook,
        Self::Email,
    ];

    /// Wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ntfy => "ntfy",
            Self::Pushover => "pushover",
            Self::Discord => "discord",
            Self::Webhook => "webhook",
            Self::Email => "email",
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

/// Protection of the connection to a mail server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EmailSecurity {
    /// TLS from the first byte.
    #[default]
    Tls,
    /// Clear text that must switch to TLS before the sign-in.
    StartTls,
    /// No encryption.
    None,
}

impl EmailSecurity {
    /// The usual port.
    #[must_use]
    pub fn port(self) -> u16 {
        match self {
            Self::Tls => 465,
            Self::StartTls => 587,
            Self::None => 25,
        }
    }
}

/// Email settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailConfig {
    /// Host name of the SMTP server.
    pub server: String,
    /// Port.
    pub port: u16,
    /// Protection of the connection.
    #[serde(default)]
    pub security: EmailSecurity,
    /// User name; without one there is no sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<Secret>,
    /// Sender address.
    pub from: String,
    /// Recipients.
    pub to: Vec<String>,
}

/// Most recipients of an email channel.
const RECIPIENTS_MAX: usize = 10;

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
    /// Email.
    Email(EmailConfig),
}

fn url_problem(pointer: &str, value: &str, out: &mut Vec<Violation>) {
    match reqwest::Url::parse(value.trim()) {
        Ok(url) if matches!(url.scheme(), "http" | "https") && url.host_str().is_some() => {}
        _ => out.push(Violation::new(pointer, "must be an http or https URL")),
    }
}

impl EmailConfig {
    fn problems(&self, out: &mut Vec<Violation>) {
        let server = self.server.trim();
        if server.is_empty()
            || server.len() > 253
            || server
                .chars()
                .any(|ch| ch.is_whitespace() || matches!(ch, '/' | '@' | '?' | '#'))
        {
            out.push(Violation::new(
                "/server",
                "the host name of the mail server, without a protocol",
            ));
        }
        if self.port == 0 {
            out.push(Violation::new("/port", "1 to 65535"));
        }
        let address = |text: &str| text.trim().parse::<lettre::Address>().is_ok();
        if !address(&self.from) {
            out.push(Violation::new("/from", "must be an email address"));
        }
        if self.to.is_empty() || self.to.len() > RECIPIENTS_MAX {
            out.push(Violation::new("/to", "1 to 10 recipients"));
        }
        for (index, to) in self.to.iter().enumerate() {
            if !address(to) {
                out.push(Violation::new(
                    &format!("/to/{index}"),
                    "must be an email address",
                ));
            }
        }
        if self.username.is_some() && self.password.as_ref().is_none_or(Secret::is_empty) {
            out.push(Violation::new("/password", "the password is required"));
        }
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
            Self::Email(_) => ChannelKind::Email,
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
            Self::Email(c) => c.problems(&mut out),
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
            Self::Email(c) => return format!("{}:{}", c.server.trim(), c.port),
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
    fn email_settings_are_checked_field_by_field() {
        let good = EmailConfig {
            server: "mail.example.org".into(),
            port: 465,
            security: EmailSecurity::Tls,
            username: Some("astro@example.org".into()),
            password: Some(Secret::new("pw")),
            from: "astro@example.org".into(),
            to: vec!["me@example.org".into()],
        };
        let config = ChannelConfig::Email(good.clone());
        assert_eq!(config.validate(), Vec::new());
        assert_eq!(config.target(), "mail.example.org:465");
        let bad = ChannelConfig::Email(EmailConfig {
            server: "https://mail.example.org".into(),
            password: None,
            from: "astro".into(),
            to: vec!["me@example.org".into(), "you".into()],
            ..good
        });
        let pointers: Vec<_> = bad.validate().into_iter().map(|v| v.pointer).collect();
        assert_eq!(pointers, ["/server", "/from", "/to/1", "/password"]);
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
