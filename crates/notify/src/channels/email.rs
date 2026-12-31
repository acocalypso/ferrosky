// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Email: one message to all recipients through an SMTP server, with the picture in the text and
//! the report page as an attachment.

use super::Channel;
use crate::config::{EmailConfig, EmailSecurity};
use crate::{ChannelKind, Message, NotifyError};
use futures::future::BoxFuture;
use lettre::message::header::ContentType;
use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport as _, Tokio1Executor};
use std::time::Duration;

/// A report page with pictures takes longer than one HTTP request: every step of the SMTP
/// exchange gets the timeout of the channel, and the whole delivery this many of them.
const TIMEOUTS: u32 = 4;

pub(super) struct Email {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
    to: Vec<Mailbox>,
    timeout: Duration,
}

fn mailbox(address: &str) -> Result<Mailbox, NotifyError> {
    address
        .trim()
        .parse()
        .map(|address| Mailbox::new(None, address))
        .map_err(|error| NotifyError::Invalid(format!("email address: {error}")))
}

impl Email {
    pub(super) fn new(config: &EmailConfig, timeout: Duration) -> Result<Self, NotifyError> {
        type Transport = AsyncSmtpTransport<Tokio1Executor>;
        let server = config.server.trim();
        let mut builder = match config.security {
            EmailSecurity::Tls => Transport::relay(server).map_err(|e| failure(&e))?,
            EmailSecurity::StartTls => {
                Transport::starttls_relay(server).map_err(|e| failure(&e))?
            }
            EmailSecurity::None => Transport::builder_dangerous(server),
        }
        .port(config.port)
        .timeout(Some(timeout));
        if let (Some(user), Some(password)) = (&config.username, &config.password) {
            builder =
                builder.credentials(Credentials::new(user.clone(), password.expose().to_owned()));
        }
        let mut from = mailbox(&config.from)?;
        from.name = Some("Ferrosky".to_owned());
        Ok(Self {
            transport: builder.build(),
            from,
            to: config
                .to
                .iter()
                .map(|to| mailbox(to))
                .collect::<Result<_, _>>()?,
            timeout,
        })
    }

    fn compose(&self, message: &Message) -> Result<lettre::Message, NotifyError> {
        let invalid = |error: &dyn std::fmt::Display| NotifyError::Invalid(error.to_string());
        let mut builder = lettre::Message::builder()
            .from(self.from.clone())
            .subject(message.title.replace(['\r', '\n'], " "));
        for to in &self.to {
            builder = builder.to(to.clone());
        }
        let mut body = MultiPart::mixed().multipart(text(message));
        if let Some(file) = &message.attachment {
            let kind = ContentType::parse(file.content_type).map_err(|error| invalid(&error))?;
            body =
                body.singlepart(Attachment::new(file.name.clone()).body(file.data.to_vec(), kind));
        }
        builder.multipart(body).map_err(|error| invalid(&error))
    }
}

/// The text, and the same as HTML with the picture below it.
fn text(message: &Message) -> MultiPart {
    let plain = SinglePart::plain(message.body.clone());
    let Some(jpeg) = &message.image else {
        return MultiPart::alternative().singlepart(plain);
    };
    let mut html = String::from("<p style=\"white-space:pre-line\">");
    for c in message.body.chars() {
        match c {
            '&' => html.push_str("&amp;"),
            '<' => html.push_str("&lt;"),
            '>' => html.push_str("&gt;"),
            c => html.push(c),
        }
    }
    html.push_str("</p><p><img src=\"cid:picture\" alt=\"\" style=\"max-width:100%\"></p>");
    MultiPart::alternative().singlepart(plain).multipart(
        MultiPart::related()
            .singlepart(SinglePart::html(html))
            .singlepart(
                Attachment::new_inline("picture".to_owned()).body(jpeg.to_vec(), JPEG.clone()),
            ),
    )
}

static JPEG: std::sync::LazyLock<ContentType> = std::sync::LazyLock::new(|| {
    ContentType::parse("image/jpeg").unwrap_or(ContentType::TEXT_PLAIN)
});

fn failure(error: &lettre::transport::smtp::Error) -> NotifyError {
    let mut detail = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        let text = cause.to_string();
        if !detail.contains(&text) {
            detail.push_str(": ");
            detail.push_str(&text);
        }
        source = cause.source();
    }
    let detail: String = detail
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(240)
        .collect();
    if error.is_timeout() {
        NotifyError::Timeout
    } else if error.is_permanent() {
        NotifyError::MailRejected(detail)
    } else if error.is_transient() {
        NotifyError::MailDeferred(detail)
    } else {
        NotifyError::Connect(detail)
    }
}

impl Channel for Email {
    fn kind(&self) -> ChannelKind {
        ChannelKind::Email
    }

    fn send<'a>(&'a self, message: &'a Message) -> BoxFuture<'a, Result<(), NotifyError>> {
        Box::pin(async move {
            let mail = self.compose(message)?;
            tokio::time::timeout(self.timeout * TIMEOUTS, self.transport.send(mail))
                .await
                .map_err(|_| NotifyError::Timeout)?
                .map(|_| ())
                .map_err(|error| failure(&error))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{build, build_with_timeout, fake};
    use crate::{Attachment, ChannelConfig, EmailConfig, EmailSecurity, NotifyError, Secret};
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

    /// A mail server for one message. `login` is its answer to the sign-in.
    async fn server(login: &'static str) -> (u16, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let (read, mut write) = socket.into_split();
            let mut lines = BufReader::new(read).lines();
            let mut seen = String::new();
            let mut data = false;
            write.write_all(b"220 test\r\n").await.unwrap();
            while let Ok(Some(line)) = lines.next_line().await {
                seen.push_str(&line);
                seen.push('\n');
                let answer = if data {
                    if line != "." {
                        continue;
                    }
                    data = false;
                    "250 queued"
                } else if line.starts_with("EHLO") {
                    "250-test\r\n250 AUTH PLAIN LOGIN"
                } else if line.starts_with("AUTH") {
                    login
                } else if line == "DATA" {
                    data = true;
                    "354 go on"
                } else if line == "QUIT" {
                    "221 bye"
                } else {
                    "250 ok"
                };
                if write
                    .write_all(format!("{answer}\r\n").as_bytes())
                    .await
                    .is_err()
                {
                    break;
                }
            }
            seen
        });
        (port, task)
    }

    fn config(port: u16) -> ChannelConfig {
        ChannelConfig::Email(EmailConfig {
            server: "127.0.0.1".into(),
            port,
            security: EmailSecurity::None,
            username: Some("astro".into()),
            password: Some(Secret::new("SECRET-PASSWORD")),
            from: "astro@example.org".into(),
            to: vec!["one@example.org".into(), "two@example.org".into()],
        })
    }

    #[tokio::test]
    async fn sends_text_picture_and_report_to_every_recipient() {
        let (port, task) = server("235 welcome").await;
        let mut message = fake::message().with_image(bytes::Bytes::from_static(&[0xFF, 0xD8]));
        message.attachment = Some(Attachment {
            name: "night.html".into(),
            content_type: "text/html; charset=utf-8",
            data: bytes::Bytes::from_static(b"<html></html>"),
        });
        let channel = build(&config(port), &reqwest::Client::new()).unwrap();
        channel.send(&message).await.unwrap();
        drop(channel);
        let seen = task.await.unwrap();
        assert!(seen.contains("RCPT TO:<one@example.org>"), "{seen}");
        assert!(seen.contains("RCPT TO:<two@example.org>"));
        assert!(seen.contains("Subject: Sequence failed"));
        assert!(seen.contains("cid:picture"));
        assert!(seen.contains("filename=\"night.html\""));
    }

    #[tokio::test]
    async fn a_refused_sign_in_is_final_and_keeps_the_password_out() {
        let (port, _task) = server("535 wrong user name or password").await;
        let channel = build(&config(port), &reqwest::Client::new()).unwrap();
        let error = channel.send(&fake::message()).await.unwrap_err();
        assert!(matches!(error, NotifyError::MailRejected(_)), "{error:?}");
        assert!(!error.is_retryable());
        assert_eq!(error.class(), "rejected");
        assert!(error.to_string().contains("wrong user name"), "{error}");
        assert!(!error.to_string().contains("SECRET-PASSWORD"));
    }

    #[tokio::test]
    async fn a_server_that_does_not_answer_can_be_tried_again() {
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let http = reqwest::Client::new();
        let channel = build_with_timeout(&config(port), &http, Duration::from_secs(3)).unwrap();
        let error = channel.send(&fake::message()).await.unwrap_err();
        assert!(error.is_retryable(), "{error:?}");
    }
}
