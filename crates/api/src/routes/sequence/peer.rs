// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Sequence items in a dual-rig group (M11, ARCHITECTURE 15.3): the boundary gate before every
//! instruction, the barriers around items that move the mount or need a quiet mount, the
//! autofocus hold and the `peer.*` instructions.
//!
//! Without `[peers]` every helper runs the local action unchanged.

use super::host::AppHost;
use ferrosky_app::coord::{BarrierOutcome, HoldGuard};
use ferrosky_coord::engine::CoordError;
use ferrosky_core::CancellationToken;
use ferrosky_proto::coord::CoordKind;
use ferrosky_proto::{Coordinates, DitherRequest, EpochDto, InstanceRole};
use ferrosky_sequencer::{
    Node,
    runtime::{Host, NodeState, NodeStatus},
};
use serde_json::{Map, Value, json};
use std::time::Duration;

/// Node detail while an instruction waits at the group's gate.
pub(super) const WAITING_FOR_GROUP: &str = "waiting for group";
/// Longest hold an autofocus run places (the coordination limit).
pub(super) const MAX_HOLD: Duration = Duration::from_secs(600);
/// A slew farther than this from the shared target is a target change.
const TARGET_CHANGE_DEG: f64 = 1.0 / 60.0;
/// Longest `timeoutS` of the `peer.*` waits.
const MAX_TIMEOUT_S: f64 = 86_400.0;
/// Longest signal name.
const MAX_NAME: usize = 64;

/// Role of this instance in its group.
pub(super) fn role(host: &AppHost) -> InstanceRole {
    host.core.coord().role()
}

/// Show `detail` on a running node (an empty detail clears it).
pub(super) fn note(host: &AppHost, node: &Node, detail: Option<&str>) {
    host.core.emit_sequence_node(
        node.id,
        NodeState {
            detail: detail.map(str::to_owned),
            ..NodeState::new(NodeStatus::Running, 1)
        },
    );
}

/// Wait at the group's gate before an instruction runs: a barrier of the group, a lost leader
/// under `onLeaderLost = "pause"` or lost leader guiding under `pauseOnGuidingLost`.
///
/// # Errors
/// The leader is lost and the policy is `abort`.
pub(super) async fn boundary(
    host: &AppHost,
    node: &Node,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let coord = host.core.coord();
    if coord.role() == InstanceRole::Standalone {
        return Ok(());
    }
    let waiting = coord.paused();
    if waiting {
        note(host, node, Some(WAITING_FOR_GROUP));
    }
    let result = coord.boundary(cancel).await;
    if waiting {
        note(host, node, None);
    }
    match result {
        Ok(()) => Ok(()),
        Err(_) if cancel.is_cancelled() => Ok(()),
        Err(CoordError::Cancelled) => {
            Err("the group leader is lost and the group policy stops this sequence".into())
        }
        Err(error) => Err(error.to_string()),
    }
}

/// Run `action` as a coordinated action of `kind`. Returns `None` when the barrier ended
/// without the action (cancelled, merged or run by the leader for a follower).
///
/// # Errors
/// The action or the leader's executor failed, or the leader could not be reached.
pub(super) async fn barrier<T: Send, F>(
    host: &AppHost,
    kind: CoordKind,
    params: Value,
    cancel: &CancellationToken,
    action: impl FnOnce(CancellationToken) -> F + Send,
) -> Result<Option<T>, String>
where
    F: Future<Output = Result<T, String>> + Send,
{
    match host
        .core
        .coord()
        .barrier(kind, params, action, cancel)
        .await
    {
        Ok(BarrierOutcome::Done { value, .. }) => Ok(value),
        Ok(BarrierOutcome::Skipped(_)) => Ok(None),
        Err(_) if cancel.is_cancelled() => Ok(None),
        Err(CoordError::Failed(message)) => Err(message),
        Err(error) => Err(format!("group {kind:?} barrier: {error}")),
    }
}

fn dither_params(request: &DitherRequest) -> Value {
    let mut params = Map::new();
    if let Some(pixels) = request.pixels {
        params.insert("pixels".into(), json!(pixels));
    }
    if let Some(ra_only) = request.ra_only {
        params.insert("raOnly".into(), json!(ra_only));
    }
    Value::Object(params)
}

/// Dither through the group: the leader dithers inside a `dither` barrier (through the guider
/// job when a guider is connected, else by mount pulses); a follower asks the leader. With the
/// leader lost under `onLeaderLost = "continue"` a follower skips the dither.
///
/// # Errors
/// The dither failed.
pub(super) async fn dither(
    host: &AppHost,
    request: &DitherRequest,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let coord = host.core.coord();
    let params = dither_params(request);
    match coord.role() {
        InstanceRole::Standalone => host.guider_dither(request, cancel).await,
        InstanceRole::Leader => {
            let guided = host.core.guider().status().connected;
            barrier(
                host,
                CoordKind::Dither,
                params.clone(),
                cancel,
                |ct| async move {
                    if guided {
                        host.guider_dither(request, &ct).await
                    } else {
                        coord
                            .run_builtin(CoordKind::Dither, params, &ct)
                            .await
                            .map(|_| ())
                    }
                },
            )
            .await
            .map(|_| ())
        }
        InstanceRole::Follower => {
            if !coord.dither_available() {
                tracing::info!("the group leader is lost: dither skipped");
                return Ok(());
            }
            match coord
                .barrier(
                    CoordKind::Dither,
                    params,
                    |_| async { Ok::<(), String>(()) },
                    cancel,
                )
                .await
            {
                Ok(_) => Ok(()),
                Err(CoordError::LeaderUnreachable(error)) => {
                    tracing::info!(%error, "the group leader is unreachable: dither skipped");
                    Ok(())
                }
                Err(_) if cancel.is_cancelled() => Ok(()),
                Err(CoordError::Failed(message)) => Err(message),
                Err(error) => Err(error.to_string()),
            }
        }
    }
}

/// Place an autofocus hold for up to `ttl` (at most 600 s). Without a group, or when the
/// leader cannot be reached, there is no hold and the run proceeds.
pub(super) async fn hold(host: &AppHost, reason: &str, ttl: Duration) -> Option<HoldGuard> {
    let coord = host.core.coord();
    if coord.role() == InstanceRole::Standalone {
        return None;
    }
    match coord
        .hold(reason, ttl.clamp(Duration::from_secs(1), MAX_HOLD))
        .await
    {
        Ok(guard) => Some(guard),
        Err(error) => {
            tracing::warn!(%error, reason, "no group hold placed");
            None
        }
    }
}

/// J2000 target of a node's `target` parameter.
pub(super) fn target(node: &Node) -> Option<Coordinates> {
    node.params
        .get("target")
        .and_then(|value| serde_json::from_value::<Coordinates>(value.clone()).ok())
        .filter(|target| target.epoch == EpochDto::J2000)
}

pub(super) fn separation_deg(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (ra1, dec1) = (a.0.to_radians(), a.1.to_radians());
    let (ra2, dec2) = (b.0.to_radians(), b.1.to_radians());
    let hav = ((dec2 - dec1) / 2.0).sin().powi(2)
        + dec1.cos() * dec2.cos() * ((ra2 - ra1) / 2.0).sin().powi(2);
    (2.0 * hav.sqrt().clamp(0.0, 1.0).asin()).to_degrees()
}

/// Kind and parameters of a barrier around a mount move to `target`: a target change when
/// the position is more than 1 arcmin from the shared target (or there is none yet),
/// otherwise a centering run.
pub(super) fn pointing(host: &AppHost, target: Option<&Coordinates>) -> (CoordKind, Value) {
    let Some(target) = target else {
        return (CoordKind::Centering, json!({}));
    };
    let params = json!({ "raDeg": target.ra_deg, "decDeg": target.dec_deg });
    let shared = host.core.coord().shared_target();
    let changed = shared.is_none_or(|shared| {
        separation_deg(
            (shared.ra_deg, shared.dec_deg),
            (target.ra_deg, target.dec_deg),
        ) > TARGET_CHANGE_DEG
    });
    let kind = if changed {
        CoordKind::TargetChange
    } else {
        CoordKind::Centering
    };
    (kind, params)
}

/// Run a mount-moving item through the group: the leader moves inside a barrier; a follower
/// asks the leader when `followerMayMoveMount` is set and the item has a J2000 target, and
/// otherwise skips the item with a note.
///
/// # Errors
/// The move failed.
pub(super) async fn mount_move<F>(
    host: &AppHost,
    node: &Node,
    kind: Option<CoordKind>,
    cancel: &CancellationToken,
    action: impl FnOnce(CancellationToken) -> F + Send,
) -> Result<(), String>
where
    F: Future<Output = Result<(), String>> + Send,
{
    let coord = host.core.coord();
    let target = target(node);
    let (pointing_kind, params) = pointing(host, target.as_ref());
    let kind = kind.unwrap_or(pointing_kind);
    match coord.role() {
        InstanceRole::Standalone => action(cancel.child_token()).await,
        InstanceRole::Leader => barrier(host, kind, params, cancel, action)
            .await
            .map(|_| ()),
        InstanceRole::Follower => {
            let may_move = coord
                .policies()
                .is_some_and(|policies| policies.follower_may_move_mount);
            if may_move && target.is_some() && kind != CoordKind::Park {
                barrier(host, kind, params, cancel, |_| async { Ok(()) })
                    .await
                    .map(|_| ())
            } else {
                tracing::info!(node = %node.id, kind = %node.kind, "the group leader owns the mount: item skipped");
                note(host, node, Some("the group leader moves the mount"));
                Ok(())
            }
        }
    }
}

fn timeout(host: &AppHost, node: &Node) -> Result<Duration, String> {
    let seconds = host.numeric(node, "timeoutS")?;
    if !(1.0..=MAX_TIMEOUT_S).contains(&seconds) {
        return Err(format!("{} timeoutS must be 1 to 86400 seconds", node.kind));
    }
    Ok(Duration::from_secs_f64(seconds))
}

fn signal_name(node: &Node) -> Result<&str, String> {
    node.params
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.trim().is_empty() && name.chars().count() <= MAX_NAME)
        .ok_or_else(|| format!("{} requires a name of 1 to 64 characters", node.kind))
}

/// Check a `peer.*` instruction: it needs a group and valid parameters.
///
/// # Errors
/// The instance has no group, or a parameter is invalid.
pub(super) fn validate(host: &AppHost, node: &Node, expression: bool) -> Result<(), String> {
    if role(host) == InstanceRole::Standalone {
        return Err(format!(
            "{} requires a group: configure [peers] in ferroskyd.toml",
            node.kind
        ));
    }
    let allowed: &[&str] = match node.kind.as_str() {
        "peer.waitForGroup" => &["timeoutS"],
        "peer.signal" => &["name", "payload"],
        _ => &["name", "timeoutS"],
    };
    if let Some(key) = node
        .params
        .keys()
        .find(|key| !allowed.contains(&key.as_str()))
    {
        return Err(format!("{} does not accept {key}", node.kind));
    }
    if node.kind != "peer.waitForGroup" {
        signal_name(node)?;
    }
    if node.kind != "peer.signal" && !expression {
        timeout(host, node)?;
    }
    Ok(())
}

/// Run a `peer.*` instruction.
///
/// # Errors
/// The wait timed out, or the instance has no group.
pub(super) async fn execute(
    host: &AppHost,
    node: &Node,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let coord = host.core.coord();
    if coord.role() == InstanceRole::Standalone {
        return Err(format!("{} requires a group", node.kind));
    }
    let result = match node.kind.as_str() {
        "peer.waitForGroup" => {
            let timeout = timeout(host, node)?;
            note(host, node, Some(WAITING_FOR_GROUP));
            coord.wait_for_group(timeout, cancel).await
        }
        "peer.signal" => {
            let name = signal_name(node)?;
            let data = node.params.get("payload").cloned().unwrap_or(Value::Null);
            coord.notify(CoordKind::Custom, json!({ "name": name, "data": data }));
            Ok(())
        }
        _ => {
            let name = signal_name(node)?;
            let timeout = timeout(host, node)?;
            note(host, node, Some(&format!("waiting for signal {name}")));
            coord.wait_signal(name, timeout, cancel).await.map(|_| ())
        }
    };
    match result {
        Ok(()) => Ok(()),
        Err(_) if cancel.is_cancelled() => Ok(()),
        Err(CoordError::Timeout) => Err(format!("{} timed out", node.kind)),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separation_is_symmetric_and_in_degrees() {
        assert!(separation_deg((10.0, 20.0), (10.0, 20.0)) < 1e-9);
        assert!((separation_deg((10.0, 20.0), (10.0, 21.0)) - 1.0).abs() < 1e-9);
        assert!((separation_deg((0.0, 0.0), (90.0, 0.0)) - 90.0).abs() < 1e-9);
        assert!(separation_deg((10.0, 41.0), (10.01, 41.0)) < TARGET_CHANGE_DEG);
    }

    #[test]
    fn dither_params_carry_only_overrides() {
        assert_eq!(dither_params(&DitherRequest::default()), json!({}));
        let request = DitherRequest {
            pixels: Some(2.0),
            ra_only: Some(true),
            settle: None,
        };
        assert_eq!(
            dither_params(&request),
            json!({"pixels": 2.0, "raOnly": true})
        );
    }
}
