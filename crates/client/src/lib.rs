// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Typed Rust client for the Ferrosky API: REST helpers, jobs, image downloads and a
//! self-reconnecting event stream.

#![allow(clippy::result_large_err)] // `Problem` is large; boxing would break the public enum shape

mod api;
mod autofocus;
mod coord;
mod coverage;
mod error;
mod flats;
mod http;
mod images;
mod jobs;
mod livestack;
mod notifications;
mod planetarium;
mod plugins;
mod scheduler;
mod sequence;
mod sync;
mod ws;

pub use api::{DiagnosticsBundle, IncidentImage, TargetFavorite};
pub use coverage::COVERAGE;
pub use error::ClientError;
pub use flats::flat_run_status;
pub use http::{Client, ClientConfig, RawOutcome};
pub use images::RawPixels;
pub use jobs::job_result;
pub use livestack::LivestackPixels;
pub use notifications::ReportFormat;
pub use plugins::PluginUpload;
pub use reqwest::Url;
pub use scheduler::{SchedulerApi, SchedulerEvent, TaggedProject};
pub use sequence::{
    SequenceEditResult, SequenceNodeStates, SequenceNodeView, SequenceTarget, SequenceTimeProvider,
    VersionedSequence,
};
pub use ws::{Commander, EventStream, StreamItem};
