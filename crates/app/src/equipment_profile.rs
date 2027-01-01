// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Dependency-ordered equipment jobs for the active profile.

use super::{
    CoreHandle, DeviceKind, ErrorKind, IndiServerAction, JobError, JobOutcome, JobSnapshot,
    Preemption, ResourceId, dev, failed, guider_error, slot_name,
};
use ferrosky_core::{
    CancellationToken,
    error::{DeviceResult, HasErrorKind as _},
};
use ferrosky_profile::Profile;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

const CONNECT_ORDER: [DeviceKind; 12] = [
    DeviceKind::SafetyMonitor,
    DeviceKind::Weather,
    DeviceKind::Switch,
    DeviceKind::Dome,
    DeviceKind::Mount,
    DeviceKind::Rotator,
    DeviceKind::Focuser,
    DeviceKind::FilterWheel,
    DeviceKind::FlatDevice,
    DeviceKind::Camera,
    DeviceKind::GuideCamera,
    DeviceKind::Guider,
];

impl CoreHandle {
    /// Disconnect the rig, activate a different profile and optionally connect its equipment.
    ///
    /// Every slot is disconnected in reverse dependency order before the profile changes. As
    /// in N.I.N.A., a cooled camera is disconnected without warming it first; schedule a
    /// warm-up before the switch when the sensor should not see a fast temperature change.
    ///
    /// A failed disconnect keeps the previous profile active and fails the job; the result's
    /// `disconnectedSlots` lists what was already disconnected. With `reconnect`, every slot of
    /// the new profile is attempted even after a failure, so the job never leaves a silently
    /// half-connected rig: it fails with `connectedSlots` and `failedSlots` (slot and error)
    /// in the outcome details whenever at least one slot could not be connected.
    ///
    /// # Errors
    /// Returns an error when another job owns a rig resource.
    pub fn switch_equipment_profile_job(
        &self,
        id: Uuid,
        reconnect: bool,
    ) -> Result<JobSnapshot, JobError> {
        let resources = CONNECT_ORDER
            .iter()
            .map(|&kind| ResourceId(slot_name(kind)))
            .collect();
        self.run_job(
            "equipment.switchProfile",
            resources,
            Preemption::Never,
            move |core, ctx| async move {
                let previous = core.profiles().active();
                let target = core.profiles().get(id).ok_or_else(|| {
                    failed(ErrorKind::NotFound, "the selected profile no longer exists")
                })?;
                if previous.id == id {
                    return Ok(json!({"profileId": id, "changed": false}));
                }
                let etag = previous.profile_etag(true);
                if let Err(error) = core.polar_adjuster().disconnect().await {
                    // It is closed all the same; the error stays visible.
                    tracing::warn!(%error, "polar adjuster at the profile switch");
                }
                let mut disconnected = Vec::new();
                for kind in CONNECT_ORDER.into_iter().rev() {
                    if ctx.token.is_cancelled() {
                        return Err(JobOutcome::Cancelled);
                    }
                    ctx.progress(None, Some(kind.api_path()));
                    match core
                        .change_profile_slot(kind, None, false, &ctx.token)
                        .await
                    {
                        Ok(()) => disconnected.push(kind.api_path()),
                        Err(error) if error.kind() == ErrorKind::Cancelled => {
                            return Err(JobOutcome::Cancelled);
                        }
                        Err(error) => {
                            return Err(with_extra(
                                failed(
                                    error.kind(),
                                    format!(
                                        "could not disconnect {} before the profile switch: \
                                         {error}",
                                        kind.api_path()
                                    ),
                                ),
                                json!({
                                    "profileId": previous.id,
                                    "disconnectedSlots": disconnected,
                                }),
                            ));
                        }
                    }
                }
                if ctx.token.is_cancelled() {
                    return Err(JobOutcome::Cancelled);
                }
                let profile = core
                    .profiles()
                    .activate_if_match(target.id, Some(&etag))
                    .map_err(|error| failed(ErrorKind::Conflict, error.to_string()))?;
                core.emit_profile(crate::events::ProfileEvent::Activated(profile.id));
                if !reconnect {
                    return Ok(json!({"profileId": profile.id, "changed": true}));
                }
                reconnect_profile(&core, &profile, &ctx).await
            },
        )
    }

    /// Connect the configured slots or disconnect the rig in reverse dependency order.
    ///
    /// # Errors
    /// A job could not be scheduled because an equipment slot is in use.
    pub fn equipment_profile_job(
        &self,
        profile: Arc<Profile>,
        connect: bool,
    ) -> Result<JobSnapshot, JobError> {
        let mut order = CONNECT_ORDER.to_vec();
        if connect {
            order.retain(|kind| profile.settings.devices.get(*kind).device_id.is_some());
        } else {
            order.reverse();
        }
        let start_indi = connect
            && profile.settings.indi_server.is_some()
            && order.iter().any(|kind| {
                profile
                    .settings
                    .devices
                    .get(*kind)
                    .device_id
                    .as_deref()
                    .is_some_and(|id| id.starts_with("indi:"))
            });
        let reserved = if start_indi {
            &CONNECT_ORDER[..]
        } else {
            &order
        };
        let resources = reserved
            .iter()
            .map(|kind| ResourceId(slot_name(*kind)))
            .collect();
        let job_kind = if connect {
            "equipment.connectAll"
        } else {
            "equipment.disconnectAll"
        };
        self.run_job(
            job_kind,
            resources,
            Preemption::Never,
            move |core, ctx| async move {
                if start_indi {
                    if core.0.profiles.active().id != profile.id {
                        return Err(failed(ErrorKind::Conflict, "the active profile changed"));
                    }
                    ctx.progress(None, Some("Starting INDI"));
                    dev(core
                        .0
                        .indi
                        .transition(
                            IndiServerAction::Start,
                            profile.settings.indi_server.as_ref(),
                            &core.0.equipment,
                            &ctx.token,
                        )
                        .await)?;
                }
                let mut changed = Vec::new();
                let mut failure = None;
                for kind in order {
                    if ctx.token.is_cancelled() {
                        return Err(JobOutcome::Cancelled);
                    }
                    if connect && core.0.profiles.active().id != profile.id {
                        return Err(failed(ErrorKind::Conflict, "the active profile changed"));
                    }
                    ctx.progress(None, Some(kind.api_path()));
                    let id = profile.settings.devices.get(kind).device_id.as_deref();
                    match core
                        .change_profile_slot(kind, id, connect, &ctx.token)
                        .await
                    {
                        Ok(()) => changed.push(kind.api_path()),
                        Err(error) if error.kind() == ErrorKind::Cancelled => {
                            return Err(JobOutcome::Cancelled);
                        }
                        Err(error) => {
                            failure.get_or_insert_with(|| {
                                let outcome =
                                    failed(error.kind(), format!("{}: {error}", kind.api_path()));
                                let outcome = match &error.reason {
                                    Some(reason) => {
                                        outcome.with_reason(&reason.id, reason.args.clone())
                                    }
                                    None => outcome,
                                };
                                with_extra(outcome, json!({ "slot": kind.api_path() }))
                            });
                            if connect {
                                break;
                            }
                        }
                    }
                }
                failure.map_or_else(
                    || Ok(json!({ "profileId": profile.id, "slots": changed })),
                    Err,
                )
            },
        )
    }

    async fn change_profile_slot(
        &self,
        kind: DeviceKind,
        id: Option<&str>,
        connect: bool,
        token: &CancellationToken,
    ) -> DeviceResult<()> {
        if kind == DeviceKind::Guider {
            let result = if connect {
                self.0.guider.connect(None, token.clone()).await
            } else {
                self.0.guider.disconnect().await
            };
            result.map_err(|error| guider_error(&error))
        } else if connect {
            self.0.equipment.connect(kind, id, token).await?;
            if kind == DeviceKind::Mount {
                self.prepare_mount().await;
            }
            self.prepare_camera(kind).await;
            self.adopt_filters(self.0.profiles.active().id, kind);
            Ok(())
        } else {
            self.0.equipment.disconnect(kind).await
        }
    }
}

/// Attach structured details to a failed job outcome.
fn with_extra(mut outcome: JobOutcome, details: serde_json::Value) -> JobOutcome {
    if let JobOutcome::Failed { extra, .. } = &mut outcome
        && let serde_json::Value::Object(details) = details
    {
        extra.extend(details);
    }
    outcome
}

/// Connect every configured slot of the newly active profile and report each failure.
async fn reconnect_profile(
    core: &CoreHandle,
    profile: &Profile,
    ctx: &crate::jobs::JobCtx,
) -> Result<serde_json::Value, JobOutcome> {
    if let Some(settings) = profile.settings.indi_server.as_ref()
        && CONNECT_ORDER.iter().any(|kind| {
            profile
                .settings
                .devices
                .get(*kind)
                .device_id
                .as_deref()
                .is_some_and(|id| id.starts_with("indi:"))
        })
    {
        dev(core
            .0
            .indi
            .transition(
                IndiServerAction::Start,
                Some(settings),
                &core.0.equipment,
                &ctx.token,
            )
            .await)?;
    }
    let mut connected = Vec::new();
    let mut failures = Vec::new();
    for kind in CONNECT_ORDER {
        if ctx.token.is_cancelled() {
            return Err(JobOutcome::Cancelled);
        }
        if core.profiles().active().id != profile.id {
            return Err(failed(ErrorKind::Conflict, "the active profile changed"));
        }
        let Some(device) = profile.settings.devices.get(kind).device_id.as_deref() else {
            continue;
        };
        ctx.progress(None, Some(kind.api_path()));
        match core
            .change_profile_slot(kind, Some(device), true, &ctx.token)
            .await
        {
            Ok(()) => connected.push(kind.api_path()),
            Err(error) if error.kind() == ErrorKind::Cancelled => {
                return Err(JobOutcome::Cancelled);
            }
            Err(error) => {
                tracing::warn!(slot = kind.api_path(), %error, "profile switch could not reconnect a slot");
                failures.push((kind, error));
            }
        }
    }
    let Some((_, error)) = failures.first() else {
        return Ok(json!({
            "profileId": profile.id,
            "changed": true,
            "connectedSlots": connected,
        }));
    };
    let slots: Vec<_> = failures.iter().map(|(kind, _)| kind.api_path()).collect();
    Err(with_extra(
        failed(
            error.kind(),
            format!(
                "switched to profile {} but could not connect {}: {error}",
                profile.id,
                slots.join(", ")
            ),
        ),
        json!({
            "profileId": profile.id,
            "connectedSlots": connected,
            "failedSlots": failures
                .iter()
                .map(|(kind, error)| json!({
                    "slot": kind.api_path(),
                    "error": error.to_string(),
                }))
                .collect::<Vec<_>>(),
        }),
    ))
}
