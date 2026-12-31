// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Notification channels: ntfy, Pushover, Discord, email and a generic webhook.
//!
//! A [`Channel`] sends one [`Message`] (optionally with a JPEG) to one service. Channels are built
//! from a [`ChannelConfig`] with [`build`] on top of a shared [`reqwest::Client`]. Every failure
//! maps to a typed [`NotifyError`] that never contains a secret (URLs are stripped from transport
//! errors, because a Discord webhook URL is itself a credential).
//!
//! Email goes through any SMTP server with the same TLS library and certificate check as HTTP.

mod channels;
mod config;
mod error;
mod message;
mod multipart;

pub use channels::{Channel, DEFAULT_TIMEOUT, build, build_with_timeout};
pub use config::{
    ChannelConfig, ChannelKind, DiscordConfig, EmailConfig, EmailSecurity, NtfyConfig,
    PushoverConfig, Secret, Violation, WebhookConfig,
};
pub use error::NotifyError;
pub use message::{Attachment, Message, Severity};
