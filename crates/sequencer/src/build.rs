// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Build ordinary native sequences from a short target, plan and options description.
//!
//! The builder only emits registered item types, so its output opens in the advanced editor
//! like any hand-made sequence. The GUI's simple mode, the built-in templates and automation
//! clients share it.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{ErrorBehavior, Node, SequenceDoc};

/// Largest exposure the builder accepts, matching the imaging service limit.
pub const MAX_EXPOSURE_S: f64 = 3600.0;
/// Largest frame count of one plan row.
pub const MAX_COUNT: u32 = 10_000;
/// Largest number of rows of one exposure plan.
pub const MAX_PLAN_ROWS: usize = 64;
/// Largest number of targets of one built sequence.
pub const MAX_TARGETS: usize = 256;

/// J2000 equatorial coordinates of a target.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct J2000 {
    /// Right ascension in degrees, `[0, 360)`.
    pub ra_deg: f64,
    /// Declination in degrees, `[-90, 90]`.
    pub dec_deg: f64,
}

/// One line of an exposure plan: a batch of light frames with one filter and camera setting.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanRow {
    /// Filter name or ID. `null` keeps the current filter.
    #[serde(default)]
    pub filter: Option<String>,
    /// Exposure per frame in seconds, `(0, 3600]`.
    pub exposure_s: f64,
    /// Number of frames, `1..=10000`.
    pub count: u32,
    /// Camera gain. `null` keeps the camera's value.
    #[serde(default)]
    pub gain: Option<i32>,
    /// Camera offset. `null` keeps the camera's value.
    #[serde(default)]
    pub offset: Option<i32>,
    /// Square binning factor. `null` keeps the camera's value.
    #[serde(default)]
    pub binning: Option<u32>,
}

/// Reusable list of plan rows, also the data of a stored plan preset.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExposurePlan {
    /// Rows in capture order, at most 64.
    pub rows: Vec<PlanRow>,
}

impl ExposurePlan {
    /// Check every row against the builder limits.
    ///
    /// # Errors
    /// The plan is empty, too long, or a row is outside its limits.
    pub fn validate(&self) -> Result<(), BuildError> {
        if self.rows.is_empty() || self.rows.len() > MAX_PLAN_ROWS {
            return Err(BuildError::new("/rows", "a plan needs 1 to 64 rows"));
        }
        for (index, row) in self.rows.iter().enumerate() {
            row.validate(&format!("/rows/{index}"))?;
        }
        Ok(())
    }
}

impl PlanRow {
    fn validate(&self, pointer: &str) -> Result<(), BuildError> {
        exposure(self.exposure_s, &format!("{pointer}/exposureS"))?;
        count(self.count, &format!("{pointer}/count"))?;
        if self.binning == Some(0) {
            return Err(BuildError::new(
                format!("{pointer}/binning"),
                "binning must be at least 1",
            ));
        }
        if self
            .filter
            .as_deref()
            .is_some_and(|name| name.trim().is_empty())
        {
            return Err(BuildError::new(
                format!("{pointer}/filter"),
                "the filter name must not be empty",
            ));
        }
        Ok(())
    }

    fn capture(&self, frame_type: &str, save: bool) -> Map<String, Value> {
        let mut params = Map::new();
        params.insert("exposureS".into(), json!(self.exposure_s));
        params.insert("count".into(), json!(self.count));
        params.insert("type".into(), json!(frame_type));
        params.insert("save".into(), json!(save));
        insert_some(&mut params, "filter", self.filter.as_deref().map(str::trim));
        insert_some(&mut params, "gain", self.gain);
        insert_some(&mut params, "offset", self.offset);
        insert_some(&mut params, "binning", self.binning);
        params
    }
}

/// One deep-sky target with its framing and exposure plan.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TargetSpec {
    /// Target name, used for the target container and the saved frames.
    pub name: String,
    /// Target position. `null` leaves it open: the sequence then fails its start check until
    /// a position is set, for example with `PUT /sequencer/target`.
    #[serde(default)]
    pub coordinates: Option<J2000>,
    /// Sky position angle in degrees, `[0, 360)`. Requires target acquisition.
    #[serde(default)]
    pub rotation_deg: Option<f64>,
    /// Light frames to take at this target.
    pub plan: ExposurePlan,
}

/// How the sequence points the telescope at each target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum Acquisition {
    /// Slew, plate-solve and center (and rotate when the target has a rotation).
    #[default]
    Center,
    /// Slew only (with a solve-and-rotate step when the target has a rotation).
    Slew,
    /// Do not move the telescope.
    None,
}

/// When the sequence runs autofocus. All fields are independent.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct AutofocusOptions {
    /// Focus once at every target after acquisition.
    pub at_target_start: bool,
    /// Refocus after this many light frames.
    pub after_exposures: Option<u32>,
    /// Refocus after every filter change.
    pub after_filter_change: bool,
    /// Refocus after this many minutes.
    pub after_minutes: Option<f64>,
    /// Refocus after the focuser temperature changed by this many degrees Celsius.
    pub after_temperature_change_c: Option<f64>,
    /// Refocus when the star size grew by this many percent.
    pub after_hfr_increase_percent: Option<f64>,
}

/// Camera cooling at the start of the sequence.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoolingOptions {
    /// Sensor set point in degrees Celsius.
    pub target_c: f64,
    /// Ramp duration in seconds. `null` uses the camera default.
    #[serde(default)]
    pub duration_s: Option<f64>,
}

/// Panel flats taken in the end area.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FlatRow {
    /// Filter name or ID. `null` keeps the current filter.
    #[serde(default)]
    pub filter: Option<String>,
    /// Number of flat frames.
    pub count: u32,
    /// Camera gain. `null` keeps the camera's value.
    #[serde(default)]
    pub gain: Option<i32>,
    /// Camera offset. `null` keeps the camera's value.
    #[serde(default)]
    pub offset: Option<i32>,
    /// Square binning factor. `null` keeps the camera's value.
    #[serde(default)]
    pub binning: Option<u32>,
}

/// Calibration frames taken in the end area after parking.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct CalibrationOptions {
    /// Panel flats with automatic exposure, one instruction per row.
    pub flats: Vec<FlatRow>,
    /// Dark frames. The filter field of a dark row is ignored.
    pub darks: Vec<PlanRow>,
    /// Add this many darks for every distinct exposure, gain, offset and binning of the
    /// light plans.
    pub darks_matching_lights: Option<u32>,
}

/// Sequence-wide options. Each maps to ordinary items and triggers.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent switches of a serialized builder contract"
)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct BuildOptions {
    /// How each target is acquired.
    pub acquisition: Acquisition,
    /// Exposure of the plate-solving frames in seconds. `null` uses the daemon default.
    pub solve_exposure_s: Option<f64>,
    /// Autofocus at target start and as triggers.
    pub autofocus: AutofocusOptions,
    /// Add a meridian-flip trigger to every target.
    pub meridian_flip: bool,
    /// Dither after this many light frames.
    pub dither_every: Option<u32>,
    /// Start guiding at every target after acquisition, and stop it in the end area.
    pub start_guiding: bool,
    /// Cool the camera in the start area.
    pub cooling: Option<CoolingOptions>,
    /// Unpark the mount in the start area.
    pub unpark_at_start: bool,
    /// Park the mount in the end area.
    pub park_at_end: bool,
    /// Warm the camera at the very end. Ignored without cooling unless set explicitly.
    pub warm_at_end: bool,
    /// Calibration frames in the end area.
    pub calibration: CalibrationOptions,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            acquisition: Acquisition::Center,
            solve_exposure_s: None,
            autofocus: AutofocusOptions::default(),
            meridian_flip: false,
            dither_every: None,
            start_guiding: false,
            cooling: None,
            unpark_at_start: true,
            park_at_end: false,
            warm_at_end: false,
            calibration: CalibrationOptions::default(),
        }
    }
}

/// Input of the sequence builder.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SequenceSpec {
    /// Targets in imaging order, at most 256. May be empty for a calibration-only sequence.
    #[serde(default)]
    pub targets: Vec<TargetSpec>,
    /// Sequence-wide options.
    #[serde(default)]
    pub options: BuildOptions,
}

/// A spec value outside its allowed range.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{pointer}: {message}")]
pub struct BuildError {
    /// JSON pointer of the offending field within the spec.
    pub pointer: String,
    /// What is wrong.
    pub message: String,
}

impl BuildError {
    fn new(pointer: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            pointer: pointer.into(),
            message: message.into(),
        }
    }
}

/// Build a native sequence with fresh node IDs.
///
/// # Errors
/// A field of the spec is outside its range.
pub fn build(spec: &SequenceSpec) -> Result<SequenceDoc, BuildError> {
    Builder { ids: Ids::Fresh }.sequence(spec)
}

/// Build a native sequence whose node IDs derive from `seed`, so equal input gives an equal
/// document. Built-in templates use this to keep their revisions stable.
///
/// # Errors
/// A field of the spec is outside its range.
pub fn build_seeded(spec: &SequenceSpec, seed: &str) -> Result<SequenceDoc, BuildError> {
    Builder {
        ids: Ids::Seeded {
            seed: Sha256::digest(seed.as_bytes()).into(),
            next: 0,
        },
    }
    .sequence(spec)
}

mod scheduler;
pub use scheduler::{SchedulerContainerParams, TargetOptions, build_scheduler, build_target};

enum Ids {
    Fresh,
    Seeded { seed: [u8; 32], next: u64 },
}

impl Ids {
    fn next(&mut self) -> Uuid {
        match self {
            Self::Fresh => Uuid::now_v7(),
            Self::Seeded { seed, next } => {
                let digest = Sha256::new()
                    .chain_update(*seed)
                    .chain_update(next.to_le_bytes())
                    .finalize();
                *next += 1;
                let mut bytes = [0; 16];
                bytes.copy_from_slice(&digest[..16]);
                uuid::Builder::from_random_bytes(bytes).into_uuid()
            }
        }
    }
}

struct Builder {
    ids: Ids,
}

impl Builder {
    fn node(&mut self, kind: &str, params: Map<String, Value>) -> Node {
        Node {
            id: self.ids.next(),
            kind: kind.into(),
            params,
            ..Node::default()
        }
    }

    fn container(&mut self, kind: &str, items: Vec<Node>) -> Node {
        let mut node = self.node(kind, Map::new());
        node.items = items;
        node
    }

    fn sequence(&mut self, spec: &SequenceSpec) -> Result<SequenceDoc, BuildError> {
        validate(spec)?;
        let options = &spec.options;
        let mut root = self.node("container.root", Map::new());
        // A driver that crashes or a cable that drops must not end the night.
        root.triggers = vec![
            self.node("trigger.reconnect", one("kind", "all")),
            self.node("trigger.reconnectOnDownloadFailure", Map::new()),
        ];
        let start = self.start_area(options);
        let mut targets: Vec<Node> = spec
            .targets
            .iter()
            .map(|target| self.target(target, options))
            .collect();
        // A target that cannot be centered or guided must not cost the others their night.
        // The last one still reports its failure as the result of the run.
        if let Some((_, earlier)) = targets.split_last_mut() {
            let steps = earlier.iter_mut().flat_map(|target| &mut target.items);
            for step in steps.filter(|step| step.error_behavior == ErrorBehavior::Abort) {
                step.error_behavior = ErrorBehavior::SkipContainer;
            }
        }
        let targets = self.container("container.targetArea", targets);
        let end = self.end_area(spec);
        root.items = vec![start, targets, end];
        Ok(SequenceDoc::new(root))
    }

    fn start_area(&mut self, options: &BuildOptions) -> Node {
        let mut items = Vec::new();
        if let Some(cooling) = &options.cooling {
            let mut params = Map::new();
            params.insert("targetC".into(), json!(cooling.target_c));
            insert_some(&mut params, "durationS", cooling.duration_s);
            items.push(self.node("camera.coolCamera", params));
        }
        if options.unpark_at_start {
            items.push(self.node("mount.unpark", Map::new()));
        }
        self.container("container.startArea", items)
    }

    fn target(&mut self, target: &TargetSpec, options: &BuildOptions) -> Node {
        let mut container = self.target_prefix(target, options);
        for row in &target.plan.rows {
            let mut lights = self.node("imaging.takeManyExposures", row.capture("light", true));
            // The second attempt retakes a frame that a lost camera or download cost.
            lights.attempts = 2;
            container.items.push(lights);
        }
        container
    }

    fn target_prefix(&mut self, target: &TargetSpec, options: &BuildOptions) -> Node {
        let mut params = Map::new();
        params.insert("name".into(), json!(target.name.trim()));
        if let Some(position) = target.coordinates {
            params.insert(
                "target".into(),
                json!({"raDeg": position.ra_deg, "decDeg": position.dec_deg, "epoch": "j2000"}),
            );
        }
        let mut container = self.node("container.deepSkyObject", params);
        container.triggers = self.target_triggers(options);
        container.items = self.acquisition(target, options);
        if options.autofocus.at_target_start {
            let mut focus = self.node("autofocus.runAutofocus", Map::new());
            // A failed run returns the focuser to its last good position, so imaging goes on.
            focus.error_behavior = ErrorBehavior::Continue;
            container.items.push(focus);
        }
        if options.start_guiding {
            container.items.push(self.node("guider.start", Map::new()));
        }
        container
    }

    fn acquisition(&mut self, target: &TargetSpec, options: &BuildOptions) -> Vec<Node> {
        let capture = options
            .solve_exposure_s
            .map(|exposure| json!({"exposureS": exposure}));
        let solving = |mut params: Map<String, Value>| {
            insert_some(&mut params, "capture", capture.clone());
            params
        };
        let mut rotation = Map::new();
        if let Some(angle) = target.rotation_deg {
            rotation.insert("positionAngleDeg".into(), json!(angle));
        }
        match (options.acquisition, target.rotation_deg) {
            (Acquisition::Center, None) => vec![self.node("plateSolve.center", solving(rotation))],
            (Acquisition::Center, Some(_)) => {
                vec![self.node("plateSolve.centerAndRotate", solving(rotation))]
            }
            (Acquisition::Slew, rotate) => {
                // The slew takes its coordinates from the enclosing target, and the start
                // check reports a target without a position.
                let mut steps = vec![self.node("mount.slew", Map::new())];
                if rotate.is_some() {
                    steps.push(self.node("plateSolve.solveAndRotate", solving(rotation)));
                }
                steps
            }
            (Acquisition::None, _) => Vec::new(),
        }
    }

    fn target_triggers(&mut self, options: &BuildOptions) -> Vec<Node> {
        let mut triggers = Vec::new();
        if options.meridian_flip {
            triggers.push(self.node("trigger.meridianFlip", Map::new()));
        }
        let focus = &options.autofocus;
        if let Some(count) = focus.after_exposures {
            triggers.push(self.node("trigger.autofocusAfterExposures", one("count", count)));
        }
        if focus.after_filter_change {
            triggers.push(self.node("trigger.autofocusAfterFilterChange", Map::new()));
        }
        if let Some(minutes) = focus.after_minutes {
            triggers.push(self.node("trigger.autofocusAfterTime", one("minutes", minutes)));
        }
        if let Some(delta) = focus.after_temperature_change_c {
            triggers.push(self.node(
                "trigger.autofocusAfterTemperatureChange",
                one("deltaC", delta),
            ));
        }
        if let Some(percent) = focus.after_hfr_increase_percent {
            triggers.push(self.node(
                "trigger.autofocusAfterHfrIncrease",
                one("amountPercent", percent),
            ));
        }
        if let Some(count) = options.dither_every {
            triggers.push(self.node("trigger.ditherAfterExposures", one("count", count)));
        }
        if options.start_guiding {
            triggers.push(self.node("trigger.restoreGuiding", Map::new()));
        }
        triggers
    }

    fn end_area(&mut self, spec: &SequenceSpec) -> Node {
        let options = &spec.options;
        let mut items = Vec::new();
        if options.start_guiding {
            items.push(self.node("guider.stop", Map::new()));
        }
        if options.park_at_end {
            items.push(self.node("mount.park", Map::new()));
        }
        for flat in &options.calibration.flats {
            let mut params = Map::new();
            params.insert("count".into(), json!(flat.count));
            params.insert("save".into(), json!(true));
            insert_some(&mut params, "filter", flat.filter.as_deref().map(str::trim));
            insert_some(&mut params, "gain", flat.gain);
            insert_some(&mut params, "offset", flat.offset);
            insert_some(&mut params, "binning", flat.binning);
            items.push(self.node("flatDevice.autoExposureFlat", params));
        }
        for dark in darks(spec) {
            items.push(self.node("imaging.takeManyExposures", dark.capture("dark", true)));
        }
        if options.warm_at_end {
            items.push(self.node("camera.warmCamera", Map::new()));
        }
        // Closing steps are independent: a failed flat must not keep the camera cold, and a
        // guider that does not answer must not keep the mount unparked.
        for item in &mut items {
            item.error_behavior = ErrorBehavior::Continue;
        }
        self.container("container.endArea", items)
    }
}

/// Explicit dark rows, then one row per distinct light setting when requested.
fn darks(spec: &SequenceSpec) -> Vec<PlanRow> {
    let calibration = &spec.options.calibration;
    let mut rows: Vec<PlanRow> = calibration
        .darks
        .iter()
        .map(|row| PlanRow {
            filter: None,
            ..row.clone()
        })
        .collect();
    if let Some(count) = calibration.darks_matching_lights {
        for row in spec.targets.iter().flat_map(|target| &target.plan.rows) {
            let dark = PlanRow {
                filter: None,
                count,
                ..row.clone()
            };
            if !rows.iter().any(|known| same_setting(known, &dark)) {
                rows.push(dark);
            }
        }
    }
    rows
}

fn same_setting(a: &PlanRow, b: &PlanRow) -> bool {
    a.exposure_s.to_bits() == b.exposure_s.to_bits()
        && a.gain == b.gain
        && a.offset == b.offset
        && a.binning == b.binning
}

fn validate_target(
    target: &TargetSpec,
    options: &BuildOptions,
    pointer: &str,
) -> Result<(), BuildError> {
    let name = target.name.trim();
    if name.is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
        return Err(BuildError::new(
            format!("{pointer}/name"),
            "the target name must have 1 to 256 bytes and no control characters",
        ));
    }
    if let Some(position) = target.coordinates {
        if !(0.0..360.0).contains(&position.ra_deg) {
            return Err(BuildError::new(
                format!("{pointer}/coordinates/raDeg"),
                "right ascension must be in [0, 360)",
            ));
        }
        if !(-90.0..=90.0).contains(&position.dec_deg) {
            return Err(BuildError::new(
                format!("{pointer}/coordinates/decDeg"),
                "declination must be in [-90, 90]",
            ));
        }
    }
    if let Some(angle) = target.rotation_deg {
        if !(0.0..360.0).contains(&angle) {
            return Err(BuildError::new(
                format!("{pointer}/rotationDeg"),
                "the position angle must be in [0, 360)",
            ));
        }
        if options.acquisition == Acquisition::None {
            return Err(BuildError::new(
                format!("{pointer}/rotationDeg"),
                "rotation needs target acquisition",
            ));
        }
    }
    Ok(())
}

fn validate(spec: &SequenceSpec) -> Result<(), BuildError> {
    if spec.targets.len() > MAX_TARGETS {
        return Err(BuildError::new("/targets", "at most 256 targets"));
    }
    let options = &spec.options;
    for (index, target) in spec.targets.iter().enumerate() {
        let pointer = format!("/targets/{index}");
        validate_target(target, options, &pointer)?;
        target.plan.validate().map_err(|error| BuildError {
            pointer: format!("{pointer}/plan{}", error.pointer),
            message: error.message,
        })?;
    }
    validate_options(options)
}

fn validate_options(options: &BuildOptions) -> Result<(), BuildError> {
    if let Some(exposure_s) = options.solve_exposure_s {
        exposure(exposure_s, "/options/solveExposureS")?;
    }
    let focus = &options.autofocus;
    if let Some(value) = focus.after_exposures {
        count(value, "/options/autofocus/afterExposures")?;
    }
    for (value, pointer) in [
        (focus.after_minutes, "/options/autofocus/afterMinutes"),
        (
            focus.after_temperature_change_c,
            "/options/autofocus/afterTemperatureChangeC",
        ),
    ] {
        if value.is_some_and(|value| !(value.is_finite() && value > 0.0)) {
            return Err(BuildError::new(pointer, "must be a positive number"));
        }
    }
    if focus
        .after_hfr_increase_percent
        .is_some_and(|value| !(1.0..=1000.0).contains(&value))
    {
        return Err(BuildError::new(
            "/options/autofocus/afterHfrIncreasePercent",
            "must be in [1, 1000]",
        ));
    }
    if let Some(value) = options.dither_every {
        count(value, "/options/ditherEvery")?;
    }
    if let Some(cooling) = &options.cooling {
        if !(-100.0..=50.0).contains(&cooling.target_c) {
            return Err(BuildError::new(
                "/options/cooling/targetC",
                "must be in [-100, 50]",
            ));
        }
        if cooling
            .duration_s
            .is_some_and(|value| !(value.is_finite() && value >= 0.0))
        {
            return Err(BuildError::new(
                "/options/cooling/durationS",
                "must not be negative",
            ));
        }
    }
    let calibration = &options.calibration;
    if calibration.flats.len() > MAX_PLAN_ROWS || calibration.darks.len() > MAX_PLAN_ROWS {
        return Err(BuildError::new(
            "/options/calibration",
            "at most 64 flat and 64 dark rows",
        ));
    }
    for (index, flat) in calibration.flats.iter().enumerate() {
        count(
            flat.count,
            &format!("/options/calibration/flats/{index}/count"),
        )?;
        if flat.binning == Some(0) {
            return Err(BuildError::new(
                format!("/options/calibration/flats/{index}/binning"),
                "binning must be at least 1",
            ));
        }
    }
    for (index, dark) in calibration.darks.iter().enumerate() {
        dark.validate(&format!("/options/calibration/darks/{index}"))?;
    }
    if let Some(value) = calibration.darks_matching_lights {
        count(value, "/options/calibration/darksMatchingLights")?;
    }
    Ok(())
}

fn exposure(value: f64, pointer: &str) -> Result<(), BuildError> {
    if value > 0.0 && value <= MAX_EXPOSURE_S {
        Ok(())
    } else {
        Err(BuildError::new(
            pointer,
            "the exposure must be in (0, 3600] s",
        ))
    }
}

fn count(value: u32, pointer: &str) -> Result<(), BuildError> {
    if (1..=MAX_COUNT).contains(&value) {
        Ok(())
    } else {
        Err(BuildError::new(pointer, "the count must be in 1..=10000"))
    }
}

fn one(key: &str, value: impl Serialize) -> Map<String, Value> {
    let mut params = Map::new();
    params.insert(key.into(), json!(value));
    params
}

fn insert_some(params: &mut Map<String, Value>, key: &str, value: Option<impl Serialize>) {
    if let Some(value) = value {
        params.insert(key.into(), json!(value));
    }
}

/// A read-only template shipped with the daemon.
#[derive(Clone, Debug)]
pub struct BuiltinTemplate {
    /// Fixed library ID under `/sequences/templates`.
    pub id: Uuid,
    /// Display name.
    pub name: &'static str,
    /// The builder input the template was made from.
    pub spec: SequenceSpec,
    /// The native document, with node IDs derived from the template ID.
    pub document: SequenceDoc,
}

/// Library ID of "Single target, LRGB, park at end".
pub const TEMPLATE_LRGB: Uuid = Uuid::from_u128(0xf3e2_0001_0000_4000_8000_0000_0000_0001);
/// Library ID of "Narrowband SHO with autofocus and flip".
pub const TEMPLATE_SHO: Uuid = Uuid::from_u128(0xf3e2_0001_0000_4000_8000_0000_0000_0002);
/// Library ID of "Calibration flats and darks at end".
pub const TEMPLATE_CALIBRATION: Uuid = Uuid::from_u128(0xf3e2_0001_0000_4000_8000_0000_0000_0003);

/// The templates shipped with this build, in display order.
#[must_use]
pub fn builtin_templates() -> &'static [BuiltinTemplate] {
    static TEMPLATES: LazyLock<Vec<BuiltinTemplate>> = LazyLock::new(|| {
        template_specs()
            .into_iter()
            .filter_map(|(id, name, spec)| {
                // The specs are constants covered by tests, so a failure cannot happen at
                // run time. Skipping keeps the daemon free of panics regardless.
                let document = build_seeded(&spec, &id.to_string()).ok()?;
                Some(BuiltinTemplate {
                    id,
                    name,
                    spec,
                    document,
                })
            })
            .collect()
    });
    &TEMPLATES
}

/// Find a shipped template by its library ID.
#[must_use]
pub fn builtin_template(id: Uuid) -> Option<&'static BuiltinTemplate> {
    builtin_templates()
        .iter()
        .find(|template| template.id == id)
}

fn rows(filters: &[&str], exposure_s: f64, count: u32) -> ExposurePlan {
    ExposurePlan {
        rows: filters
            .iter()
            .map(|filter| PlanRow {
                filter: Some((*filter).to_owned()),
                exposure_s,
                count,
                gain: None,
                offset: None,
                binning: None,
            })
            .collect(),
    }
}

fn placeholder(plan: ExposurePlan) -> Vec<TargetSpec> {
    vec![TargetSpec {
        name: "Target".into(),
        coordinates: None,
        rotation_deg: None,
        plan,
    }]
}

fn template_specs() -> [(Uuid, &'static str, SequenceSpec); 3] {
    let lrgb = SequenceSpec {
        targets: placeholder(rows(&["L", "R", "G", "B"], 120.0, 20)),
        options: BuildOptions {
            autofocus: AutofocusOptions {
                at_target_start: true,
                ..AutofocusOptions::default()
            },
            meridian_flip: true,
            dither_every: Some(3),
            start_guiding: true,
            park_at_end: true,
            ..BuildOptions::default()
        },
    };
    let sho = SequenceSpec {
        targets: placeholder(rows(&["Ha", "OIII", "SII"], 300.0, 12)),
        options: BuildOptions {
            autofocus: AutofocusOptions {
                at_target_start: true,
                after_filter_change: true,
                after_temperature_change_c: Some(1.5),
                after_minutes: Some(60.0),
                ..AutofocusOptions::default()
            },
            meridian_flip: true,
            dither_every: Some(2),
            start_guiding: true,
            cooling: Some(CoolingOptions {
                target_c: -10.0,
                duration_s: Some(600.0),
            }),
            park_at_end: true,
            warm_at_end: true,
            ..BuildOptions::default()
        },
    };
    let calibration = SequenceSpec {
        targets: placeholder(rows(&["L", "R", "G", "B"], 120.0, 20)),
        options: BuildOptions {
            autofocus: AutofocusOptions {
                at_target_start: true,
                ..AutofocusOptions::default()
            },
            meridian_flip: true,
            dither_every: Some(3),
            start_guiding: true,
            cooling: Some(CoolingOptions {
                target_c: -10.0,
                duration_s: Some(600.0),
            }),
            park_at_end: true,
            warm_at_end: true,
            calibration: CalibrationOptions {
                flats: ["L", "R", "G", "B"]
                    .into_iter()
                    .map(|filter| FlatRow {
                        filter: Some(filter.into()),
                        count: 25,
                        gain: None,
                        offset: None,
                        binning: None,
                    })
                    .collect(),
                darks: Vec::new(),
                darks_matching_lights: Some(25),
            },
            ..BuildOptions::default()
        },
    };
    [
        (TEMPLATE_LRGB, "Single target, LRGB, park at end", lrgb),
        (TEMPLATE_SHO, "Narrowband SHO with autofocus and flip", sho),
        (
            TEMPLATE_CALIBRATION,
            "Calibration flats and darks at end",
            calibration,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::Registry;

    fn spec() -> SequenceSpec {
        SequenceSpec {
            targets: vec![
                TargetSpec {
                    name: "M31".into(),
                    coordinates: Some(J2000 {
                        ra_deg: 10.684,
                        dec_deg: 41.269,
                    }),
                    rotation_deg: Some(35.0),
                    plan: rows(&["L", "R"], 60.0, 10),
                },
                TargetSpec {
                    name: "M33".into(),
                    coordinates: Some(J2000 {
                        ra_deg: 23.462,
                        dec_deg: 30.66,
                    }),
                    rotation_deg: None,
                    plan: ExposurePlan {
                        rows: vec![PlanRow {
                            filter: Some("Ha".into()),
                            exposure_s: 300.0,
                            count: 5,
                            gain: Some(100),
                            offset: Some(30),
                            binning: Some(2),
                        }],
                    },
                },
            ],
            options: BuildOptions {
                autofocus: AutofocusOptions {
                    at_target_start: true,
                    after_exposures: Some(20),
                    after_filter_change: true,
                    after_minutes: Some(45.0),
                    after_temperature_change_c: Some(1.0),
                    after_hfr_increase_percent: Some(10.0),
                },
                meridian_flip: true,
                dither_every: Some(2),
                start_guiding: true,
                cooling: Some(CoolingOptions {
                    target_c: -5.0,
                    duration_s: None,
                }),
                park_at_end: true,
                warm_at_end: true,
                solve_exposure_s: Some(2.0),
                calibration: CalibrationOptions {
                    flats: vec![FlatRow {
                        filter: Some("L".into()),
                        count: 10,
                        gain: None,
                        offset: None,
                        binning: None,
                    }],
                    darks: Vec::new(),
                    darks_matching_lights: Some(10),
                },
                ..BuildOptions::default()
            },
        }
    }

    fn kinds(nodes: &[Node]) -> Vec<&str> {
        nodes.iter().map(|node| node.kind.as_str()).collect()
    }

    #[test]
    fn full_spec_builds_a_lint_free_native_document() {
        let doc = build(&spec()).unwrap();
        doc.validate().unwrap();
        assert_eq!(Registry::default().lint(&doc.root), []);
        let root = &doc.root;
        assert_eq!(root.kind, "container.root");
        assert_eq!(
            kinds(&root.items),
            [
                "container.startArea",
                "container.targetArea",
                "container.endArea"
            ]
        );
        // One failed closing step must not prevent the park or the warm-up.
        assert!(
            root.items[2]
                .items
                .iter()
                .all(|item| item.error_behavior == ErrorBehavior::Continue)
        );
        assert_eq!(
            kinds(&root.items[0].items),
            ["camera.coolCamera", "mount.unpark"]
        );
        let m31 = &root.items[1].items[0];
        assert_eq!(m31.params["name"], "M31");
        assert_eq!(m31.params["target"]["epoch"], "j2000");
        assert_eq!(
            kinds(&m31.items),
            [
                "plateSolve.centerAndRotate",
                "autofocus.runAutofocus",
                "guider.start",
                "imaging.takeManyExposures",
                "imaging.takeManyExposures"
            ]
        );
        // A failed autofocus keeps the target, a failed target keeps the next one.
        assert_eq!(m31.items[1].error_behavior, ErrorBehavior::Continue);
        assert_eq!(m31.items[0].error_behavior, ErrorBehavior::SkipContainer);
        assert_eq!(
            root.items[1].items[1].items[0].error_behavior,
            ErrorBehavior::Abort
        );
        assert_eq!(m31.items[0].params["positionAngleDeg"], 35.0);
        assert_eq!(m31.items[0].params["capture"]["exposureS"], 2.0);
        assert_eq!(
            kinds(&m31.triggers),
            [
                "trigger.meridianFlip",
                "trigger.autofocusAfterExposures",
                "trigger.autofocusAfterFilterChange",
                "trigger.autofocusAfterTime",
                "trigger.autofocusAfterTemperatureChange",
                "trigger.autofocusAfterHfrIncrease",
                "trigger.ditherAfterExposures",
                "trigger.restoreGuiding"
            ]
        );
        assert_eq!(
            kinds(&root.triggers),
            ["trigger.reconnect", "trigger.reconnectOnDownloadFailure"]
        );
        assert_eq!(m31.items[3].attempts, 2);
        let m33 = &root.items[1].items[1];
        assert_eq!(m33.items[0].kind, "plateSolve.center");
        let ha = &m33.items[3].params;
        assert_eq!(
            (&ha["filter"], &ha["gain"], &ha["offset"], &ha["binning"]),
            (&json!("Ha"), &json!(100), &json!(30), &json!(2))
        );
        assert_eq!(
            kinds(&root.items[2].items),
            [
                "guider.stop",
                "mount.park",
                "flatDevice.autoExposureFlat",
                "imaging.takeManyExposures",
                "imaging.takeManyExposures",
                "camera.warmCamera"
            ]
        );
        // Two distinct light settings (60 s and 300 s bin 2) give two dark rows.
        let dark = &root.items[2].items[4].params;
        assert_eq!(dark["type"], "dark");
        assert!(dark.get("filter").is_none());
        assert_eq!(dark["exposureS"], 300.0);
    }

    #[test]
    fn slew_acquisition_and_minimal_options() {
        let mut input = spec();
        input.options = BuildOptions {
            acquisition: Acquisition::Slew,
            unpark_at_start: false,
            ..BuildOptions::default()
        };
        let doc = build(&input).unwrap();
        assert_eq!(Registry::default().lint(&doc.root), []);
        assert_eq!(doc.root.items[0].items, []);
        assert_eq!(doc.root.items[2].items, []);
        let m31 = &doc.root.items[1].items[0];
        assert_eq!(
            kinds(&m31.items)[..2],
            ["mount.slew", "plateSolve.solveAndRotate"]
        );
        assert_eq!(m31.triggers, []);
        input.options.acquisition = Acquisition::None;
        assert_eq!(build(&input).unwrap_err().pointer, "/targets/0/rotationDeg");
    }

    #[test]
    fn rejects_out_of_range_input_with_a_pointer() {
        let mut input = spec();
        input.targets[1].plan.rows[0].exposure_s = 0.0;
        assert_eq!(
            build(&input).unwrap_err().pointer,
            "/targets/1/plan/rows/0/exposureS"
        );
        let mut input = spec();
        input.targets[0].coordinates = Some(J2000 {
            ra_deg: 360.0,
            dec_deg: 0.0,
        });
        assert_eq!(
            build(&input).unwrap_err().pointer,
            "/targets/0/coordinates/raDeg"
        );
        let mut input = spec();
        input.targets[0].plan.rows.clear();
        assert_eq!(build(&input).unwrap_err().pointer, "/targets/0/plan/rows");
        let mut input = spec();
        input.options.dither_every = Some(0);
        assert_eq!(build(&input).unwrap_err().pointer, "/options/ditherEvery");
        let decoded: Result<SequenceSpec, _> =
            serde_json::from_value(json!({"targets": [], "options": {"unknown": 1}}));
        assert!(decoded.is_err());
    }

    #[test]
    fn seeded_builds_are_reproducible_and_templates_are_stable() {
        let first = build_seeded(&spec(), "seed").unwrap();
        assert_eq!(first, build_seeded(&spec(), "seed").unwrap());
        assert_ne!(first, build_seeded(&spec(), "other").unwrap());
        assert_ne!(
            build(&spec()).unwrap().root.id,
            build(&spec()).unwrap().root.id
        );
        let templates = builtin_templates();
        assert_eq!(templates.len(), 3);
        let registry = Registry::default();
        for template in templates {
            template.document.validate().unwrap();
            assert_eq!(
                registry.lint(&template.document.root),
                [],
                "{}",
                template.name
            );
            assert_eq!(builtin_template(template.id).unwrap().name, template.name);
        }
        let sho = builtin_template(TEMPLATE_SHO).unwrap();
        let target = &sho.document.root.items[1].items[0];
        assert!(target.params.get("target").is_none());
        assert_eq!(target.triggers[0].kind, "trigger.meridianFlip");
    }

    #[test]
    fn spec_json_uses_camel_case() {
        let value = serde_json::to_value(spec()).unwrap();
        assert_eq!(value["targets"][0]["rotationDeg"], 35.0);
        assert_eq!(value["targets"][0]["plan"]["rows"][0]["exposureS"], 60.0);
        assert_eq!(value["options"]["ditherEvery"], 2);
        assert_eq!(value["options"]["acquisition"], "center");
        let decoded: SequenceSpec = serde_json::from_value(json!({
            "targets": [{"name": "M42", "plan": {"rows": [{"exposureS": 1, "count": 2}]}}]
        }))
        .unwrap();
        assert!(decoded.options.unpark_at_start);
        build(&decoded).unwrap();
    }
}
