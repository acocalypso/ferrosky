// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `ferrosky events`: the live event stream as one JSON object per line.

use std::io::Write as _;

use anyhow::Context as _;
use clap::Args;
use ferrosky_client::StreamItem;
use futures::StreamExt as _;

use crate::daemon::{Daemon, block_on};

#[derive(Args)]
pub(super) struct Events {
    /// Topics such as `job.*` or `guider.state` (default: all of them).
    topics: Vec<String>,
    /// First replay the events after this sequence number.
    #[arg(long, value_name = "SEQ")]
    after: Option<u64>,
    /// Stop after this many events.
    #[arg(long)]
    count: Option<u64>,
    #[command(flatten)]
    daemon: Daemon,
}

pub(super) fn run(args: &Events) -> anyhow::Result<String> {
    let (client, url) = args.daemon.client()?;
    let mut topics: Vec<&str> = args.topics.iter().map(String::as_str).collect();
    if topics.is_empty() {
        topics.push("*");
    }
    block_on(async {
        let mut stream = client
            .events(&topics, args.after)
            .await
            .with_context(|| format!("opening the event stream of {url}"))?;
        let mut left = args.count;
        while left != Some(0) {
            let item = tokio::select! {
                result = tokio::signal::ctrl_c() => {
                    result?;
                    break;
                }
                item = stream.next() => item,
            };
            match item {
                Some(Ok(StreamItem::Event(event))) => {
                    let line = serde_json::to_string(&event)?;
                    if writeln!(std::io::stdout(), "{line}").is_err() {
                        break; // the reader of the pipe has gone
                    }
                    left = left.map(|left| left - 1);
                }
                Some(Ok(StreamItem::Gap { from, to })) => {
                    eprintln!("Events {from} to {to} were missed");
                }
                Some(Ok(StreamItem::Reconnected { .. })) => eprintln!("Connected again"),
                Some(Err(error)) => return Err(error.into()),
                None => break,
            }
        }
        Ok(String::new())
    })
}
