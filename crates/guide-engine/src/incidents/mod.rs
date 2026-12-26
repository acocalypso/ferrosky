// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Flight recorder (port of `NINA.GuideEngine/Incidents`).
//!
//! File mapping: `model` = `IncidentModel.cs`, `settings` = `IncidentSettings.cs`, `store` =
//! `IncidentStore.cs`, `diagnoser` = `IncidentDiagnoser.cs`, `recorder` = `IncidentRecorder.cs`.
//! T63 ports the data types and contracts; T68 the store and the diagnoser, T73 the recorder.
//!
//! The guide loop still holds the M5 stand-in [`IncidentRecorder`] (uninhabited, held as an
//! `Option` that is always `None`) until T73 replaces it with [`recorder::IncidentRecorder`].

pub mod diagnoser;
pub mod model;
pub mod recorder;
pub mod settings;
pub mod store;

pub use model::{
    Incident, IncidentCause, IncidentContext, IncidentDiagnosis, IncidentEndReason,
    IncidentEvidence, IncidentFrameRecord, IncidentFramesOmitted, IncidentKind, IncidentMarker,
    IncidentMarkerType, IncidentTags, IncidentTrigger,
};
pub use settings::IncidentSettings;
pub use store::{
    IncidentImage, IncidentImageKind, IncidentStore, IncidentStoreOptions, IncidentStoreUsage,
};
