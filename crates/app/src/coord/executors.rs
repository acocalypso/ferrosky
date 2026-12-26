// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The leader's built-in barrier actions, run for requests nobody on the leader waits for in a
//! local [`CoordService::barrier`](super::CoordService::barrier) call: a follower's dither, a
//! park or `safetyUnsafe`, and a permitted follower's slew or flip.

use super::Shared;
use crate::guider::DitherOverrides;
use ferrosky_core::CancellationToken;
use ferrosky_core::coords::{Epoch, Equatorial};
use ferrosky_core::units::Angle;
use ferrosky_equipment::GuideDirection;
use ferrosky_proto::coord::CoordKind;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Poll period of the settle check.
const SETTLE_POLL: Duration = Duration::from_millis(100);
/// Pulse length per guide pixel of a dither without a guider.
const PULSE_PER_PIXEL: Duration = Duration::from_millis(100);
/// Bounds of a pulse dither.
const PULSE_RANGE: (Duration, Duration) = (Duration::from_millis(50), Duration::from_secs(2));

/// Run the action of request `id` on its own task and report back to the engine.
pub(super) fn spawn_execute(shared: &Arc<Shared>, id: Uuid, kind: CoordKind, params: Value) {
    let token = shared.shutdown.child_token();
    shared.exec.lock().insert(id, token.clone());
    let shared = shared.clone();
    tokio::spawn(async move {
        let result = run(&shared, kind, &params, &token).await;
        let current = shared.exec.lock().remove(&id);
        // The barrier ended while the action ran (watchdog, preemption, cancel): nothing to
        // report.
        if token.is_cancelled() || current.is_none() {
            return;
        }
        if let Err(error) = shared.engine_op(|engine, at| engine.executed(at, id, result)) {
            tracing::debug!(%error, "execution result dropped");
        }
        shared.pump();
    });
}

/// After the action, wait for the mount to stop moving and report back.
pub(super) fn spawn_settle(shared: &Arc<Shared>, id: Uuid, kind: CoordKind) {
    let shared = shared.clone();
    tokio::spawn(async move {
        let limit = shared
            .policies
            .as_ref()
            .map_or(Duration::from_secs(60), |p| p.settle_timeout);
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            if !mount_moving(&shared) {
                break;
            }
            tokio::select! {
                () = shared.shutdown.cancelled() => return,
                () = tokio::time::sleep(SETTLE_POLL) => {}
                () = tokio::time::sleep_until(deadline) => break,
            }
        }
        tracing::debug!(?kind, %id, "mount settled");
        if let Err(error) = shared.engine_op(|engine, at| engine.settled(at, id, Ok(()))) {
            tracing::debug!(%error, "settle result dropped");
        }
        shared.pump();
    });
}

fn mount_moving(shared: &Shared) -> bool {
    shared
        .equipment
        .mount()
        .and_then(|mount| mount.state().status)
        .is_some_and(|status| status.slewing || status.pulse_guiding)
}

pub(super) async fn run(
    shared: &Shared,
    kind: CoordKind,
    params: &Value,
    ct: &CancellationToken,
) -> Result<Value, String> {
    match kind {
        CoordKind::Dither => dither(shared, params, ct).await,
        CoordKind::Park | CoordKind::SafetyUnsafe => park(shared, ct).await,
        CoordKind::Centering | CoordKind::TargetChange => slew(shared, params, ct).await,
        CoordKind::MeridianFlip => flip(shared, ct).await,
        other => Err(format!("{other:?} has no leader action")),
    }
}

/// Dither through the guider; without a connected guider use mount pulses.
async fn dither(shared: &Shared, params: &Value, ct: &CancellationToken) -> Result<Value, String> {
    let pixels = params.get("pixels").and_then(Value::as_f64);
    let ra_only = params.get("raOnly").and_then(Value::as_bool);
    if shared.guider.active().is_some() {
        let report = shared
            .guider
            .dither(
                DitherOverrides {
                    pixels,
                    ra_only,
                    settle: None,
                },
                ct.clone(),
            )
            .await
            .map_err(|error| error.to_string())?;
        return Ok(json!({ "method": "guider", "settled": report.error.is_none() }));
    }
    let Some(mount) = shared.equipment.mount() else {
        return Err("no guider and no mount connected for the dither".into());
    };
    let length = PULSE_PER_PIXEL
        .mul_f64(pixels.unwrap_or(3.0).clamp(0.0, 100.0))
        .clamp(PULSE_RANGE.0, PULSE_RANGE.1);
    let mut directions = vec![GuideDirection::East];
    if !ra_only.unwrap_or(false) {
        directions.push(GuideDirection::North);
    }
    for direction in directions {
        mount
            .pulse_guide(direction, length, ct)
            .await
            .map_err(|error| format!("the mount cannot dither by pulse guiding: {error}"))?;
    }
    Ok(json!({ "method": "pulse", "pulseMs": length.as_millis() }))
}

async fn park(shared: &Shared, ct: &CancellationToken) -> Result<Value, String> {
    let Some(mount) = shared.equipment.mount() else {
        return Ok(json!({ "parked": false, "reason": "no mount connected" }));
    };
    if !mount.is_connected() {
        return Ok(json!({ "parked": false, "reason": "no mount connected" }));
    }
    mount.park(ct).await.map_err(|error| error.to_string())?;
    Ok(json!({ "parked": true }))
}

/// Slew to the J2000 position in `params` (`raDeg`, `decDeg`). A permitted follower's
/// `centering` request takes this slew only; plate-solve centering is the leader's own
/// sequence instruction.
async fn slew(shared: &Shared, params: &Value, ct: &CancellationToken) -> Result<Value, String> {
    let (Some(ra), Some(dec)) = (
        params.get("raDeg").and_then(Value::as_f64),
        params.get("decDeg").and_then(Value::as_f64),
    ) else {
        return Err("the request needs raDeg and decDeg".into());
    };
    let Some(mount) = shared.equipment.mount() else {
        return Err("no mount connected".into());
    };
    mount
        .slew(
            Equatorial {
                ra: Angle::from_deg(ra),
                dec: Angle::from_deg(dec),
                epoch: Epoch::J2000,
            },
            ct,
        )
        .await
        .map_err(|error| error.to_string())?;
    Ok(json!({ "slewed": true }))
}

async fn flip(shared: &Shared, ct: &CancellationToken) -> Result<Value, String> {
    let Some(mount) = shared.equipment.mount() else {
        return Err("no mount connected".into());
    };
    let changed = mount.flip(ct).await.map_err(|error| error.to_string())?;
    Ok(json!({ "sideChanged": changed }))
}
