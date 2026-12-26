// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Create and display a one-time pairing code from the running daemon.

pub(super) mod qr;

use anyhow::Context as _;
use clap::Args;
use ferrosky_proto::PairingCodeDto;

use crate::daemon::Host;
use crate::i18n::{Language, say};

#[derive(Args)]
pub(super) struct Pair {
    #[command(flatten)]
    host: Host,
    /// Print just the code, without the terminal QR.
    #[arg(long)]
    code_only: bool,
}

async fn request_code(host: &Host) -> anyhow::Result<PairingCodeDto> {
    let (client, base) = host.connect().await?;
    client
        .system_pairing_code()
        .await
        .with_context(|| say!(Language::detect(), "cli-pair-requesting", url = base))
}

pub(super) fn run(args: &Pair) -> anyhow::Result<String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let code = runtime.block_on(request_code(&args.host))?;
    if args.code_only {
        return Ok(code.code);
    }
    let terminal_qr = qr::render(&code.link).unwrap_or_default();
    let language = Language::detect();
    let transport = match &code.tls_fingerprint {
        Some(fingerprint) => say!(language, "cli-pair-fingerprint", fingerprint = fingerprint),
        None => say!(language, "cli-pair-no-tls"),
    };
    // German readers get their local time, everybody else the unchanged timestamp.
    let expires = match language {
        Language::English => code.expires_at.0.to_string(),
        Language::German => code
            .expires_at
            .0
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime("%d.%m.%Y %H:%M")
            .to_string(),
    };
    let text = say!(
        language,
        "cli-pair-text",
        code = code.code,
        link = code.link,
        id = code.instance_id,
        transport = transport,
        expires = expires
    );
    Ok(format!("{text}\n{terminal_qr}"))
}
