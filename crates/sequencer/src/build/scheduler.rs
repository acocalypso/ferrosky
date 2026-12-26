// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Dynamic target acquisition and the scheduler sequence skeleton.

use super::{
    Acquisition, AutofocusOptions, BuildError, BuildOptions, Builder, Deserialize, Ids, Map, Node,
    SequenceDoc, SequenceSpec, Serialize, TargetSpec, ToSchema, Value, validate_options,
    validate_target,
};

/// Acquisition and trigger settings shared by all visits in a scheduler run.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct TargetOptions {
    /// How to acquire each new target.
    pub acquisition: Acquisition,
    /// Plate solver exposure in seconds, or the daemon default.
    pub solve_exposure_s: Option<f64>,
    /// Focus at visit start or after a trigger.
    pub autofocus: AutofocusOptions,
    /// Check for a meridian flip before exposures.
    pub meridian_flip: bool,
    /// Dither after this many light frames.
    pub dither_every: Option<u32>,
    /// Start guiding after acquisition.
    pub start_guiding: bool,
}

impl From<&TargetOptions> for BuildOptions {
    fn from(target: &TargetOptions) -> Self {
        Self {
            acquisition: target.acquisition,
            solve_exposure_s: target.solve_exposure_s,
            autofocus: target.autofocus.clone(),
            meridian_flip: target.meridian_flip,
            dither_every: target.dither_every,
            start_guiding: target.start_guiding,
            ..Self::default()
        }
    }
}

/// Parameters stored on a night scheduler container.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct SchedulerContainerParams {
    /// Longest idle wait in seconds. Absent uses the profile.
    pub idle_wait_max_s: Option<u32>,
    /// Number of completed children to retain. Absent uses the profile.
    pub retain_children: Option<u32>,
    /// Options applied when opening a visit.
    pub target_options: TargetOptions,
}

impl SchedulerContainerParams {
    /// Check the scheduler limits and the usual target builder limits.
    ///
    /// # Errors
    /// An option is outside the supported range.
    pub fn validate(&self) -> Result<(), BuildError> {
        if self
            .idle_wait_max_s
            .is_some_and(|s| !(60..=86400).contains(&s))
        {
            return Err(BuildError::new(
                "/scheduler/idleWaitMaxS",
                "expected 60 to 86400 seconds",
            ));
        }
        if self
            .retain_children
            .is_some_and(|n| !(10..=1000).contains(&n))
        {
            return Err(BuildError::new(
                "/scheduler/retainChildren",
                "expected 10 to 1000 children",
            ));
        }
        validate_options(&BuildOptions::from(&self.target_options)).map_err(|mut error| {
            error.pointer = error
                .pointer
                .replacen("/options", "/scheduler/targetOptions", 1);
            error
        })
    }
}

/// Wrap a dynamic body in the usual acquisition and triggers. The body replaces the static plan.
///
/// # Errors
/// A target or acquisition setting is invalid.
pub fn build_target(
    target: &TargetSpec,
    options: &BuildOptions,
    body: Node,
) -> Result<Node, BuildError> {
    validate_target(target, options, "/target")?;
    validate_options(options)?;
    let mut node = Builder { ids: Ids::Fresh }.target_prefix(target, options);
    node.items.push(body);
    Ok(node)
}

/// Build the normal start and end areas around one scheduler with root safety handling.
///
/// # Errors
/// A scheduler or sequence setting is invalid.
pub fn build_scheduler(
    options: &BuildOptions,
    params: &SchedulerContainerParams,
) -> Result<SequenceDoc, BuildError> {
    params.validate()?;
    let mut options = options.clone();
    options.start_guiding |= params.target_options.start_guiding;
    let mut doc = super::build(&SequenceSpec {
        targets: Vec::new(),
        options,
    })?;
    let mut scheduler = Node::new("container.scheduler");
    scheduler.params = serde_json::from_value::<Map<String, Value>>(serde_json::json!(params))
        .map_err(|err| BuildError::new("/scheduler", err.to_string()))?;
    doc.root.items[1].items.push(scheduler);
    doc.root.triggers.push(Node::new("trigger.triggerOnUnsafe"));
    Ok(doc)
}
