// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/SequenceItem/Focuser/MoveFocuserByTemperature.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.WPF.Base/ViewModel/Equipment/Focuser/FocuserVM.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/Trigger/Connect/ReconnectTrigger.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/Trigger/Connect/ReconnectOnDownloadFailure.cs
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors

//! Equipment recovery and focuser temperature compensation for sequence runs.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use ferrosky_app::{CoreHandle, jobs::JobOutcome};
use ferrosky_core::{CancellationToken, coords::PierSide, error::DeviceError, kind::DeviceKind};
use ferrosky_equipment::{
    AnyHandle, CameraConfig, CameraHandle, CameraStatus, FocuserHandle, MountHandle, TrackingMode,
    TrackingOffset,
};
use ferrosky_proto::{CaptureCamera, Coordinates, EpochDto};
use ferrosky_sequencer::Node;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use super::{flip, host::AppHost};

#[derive(Default)]
pub(super) struct Recovery {
    focus: Arc<Mutex<Option<FocusReference>>>,
    capture_failures: Mutex<HashMap<Uuid, CameraFailure>>,
    used: Mutex<HashMap<DeviceKind, Used>>,
    /// Where a reconnected mount has to return to, with the attempts left.
    resume: Mutex<Option<(Tracked, u8)>>,
}

/// `kind` of a reconnect trigger that watches every device the run uses.
const ALL_DEVICES: &str = "all";
/// How long a lost device may take to come back before the run goes on without it.
const RECONNECT_LIMIT: Duration = Duration::from_secs(60);
const RECONNECT_PAUSE: Duration = Duration::from_secs(3);
const MOUNT_SETTLE: Duration = Duration::from_secs(10);
/// Items before which a reconnected mount tries to track and center again. An item at which
/// the camera is not back yet does not count.
const RESUME_ATTEMPTS: u8 = 3;

/// What a tracking mount was doing.
#[derive(Clone, Copy)]
struct Tracked {
    mode: TrackingMode,
    /// The rate of a comet or asteroid.
    offset: Option<TrackingOffset>,
    ra_deg: f64,
    dec_deg: f64,
}

/// A device seen connected during the run, with the settings a fresh connection loses.
#[derive(Default)]
struct Used {
    camera: Option<CameraStatus>,
    mount: Option<Tracked>,
    lost: bool,
    given_up: bool,
}

struct CameraFailure {
    kind: DeviceKind,
    device_id: String,
}

#[derive(Clone, Debug)]
struct FocusReference {
    device_id: String,
    temperature_c: f64,
    roundoff: f64,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct TemperatureMove {
    slope: f64,
    intercept: f64,
    absolute: bool,
}

impl Default for TemperatureMove {
    fn default() -> Self {
        Self {
            slope: 1.0,
            intercept: 0.0,
            absolute: true,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reconnect {
    kind: String,
}

fn selected_kind(host: &AppHost, trigger: &Node) -> Result<DeviceKind, String> {
    let request = host.params::<Reconnect>(trigger)?;
    DeviceKind::from_api_path(&request.kind)
        .ok_or_else(|| format!("unknown equipment kind {}", request.kind))
}

/// Whether a reconnect trigger watches every device instead of one slot.
pub(super) fn watches_all(trigger: &Node) -> bool {
    trigger.params.get("kind").and_then(Value::as_str) == Some(ALL_DEVICES)
}

fn temperature_move(host: &AppHost, item: &Node) -> Result<TemperatureMove, String> {
    let request: TemperatureMove = host.params(item)?;
    if !request.slope.is_finite() || !request.intercept.is_finite() {
        return Err("temperature move requires a finite slope and intercept".into());
    }
    Ok(request)
}

pub(super) fn validate(host: &AppHost, node: &Node) -> Result<(), String> {
    match node.kind.as_str() {
        "focuser.moveFocuserByTemperature" => temperature_move(host, node).map(|_| ()),
        "trigger.reconnect" if watches_all(node) => Ok(()),
        "trigger.reconnect" => selected_kind(host, node).map(|_| ()),
        "trigger.reconnectOnDownloadFailure" if node.params.is_empty() => Ok(()),
        "trigger.reconnectOnDownloadFailure" => {
            Err("Reconnect on Download Failure takes no parameters".into())
        }
        _ => Err(format!("{} is not an equipment recovery action", node.kind)),
    }
}

/// Connect the guider chosen in the profile unless it is already connected.
pub(super) async fn connect_guider(
    host: &AppHost,
    cancel: &CancellationToken,
) -> Result<(), String> {
    if host.core.guider().status().connected {
        return Ok(());
    }
    let job = host
        .core
        .guider_job("guider.connect", |guider, token| async move {
            guider.connect(None, token).await?;
            Ok(Value::Null)
        })
        .map_err(|error| error.to_string())?;
    host.wait(job, cancel).await
}

/// Reconnect a selected device when its slot is not connected.
pub(super) async fn before(
    host: &AppHost,
    trigger: &Node,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let kind = selected_kind(host, trigger)?;
    if kind == DeviceKind::Guider {
        return connect_guider(host, cancel).await;
    }
    if host
        .core
        .equipment()
        .handle(kind)
        .is_some_and(|handle| handle.is_connected())
    {
        return Ok(());
    }
    let job = host
        .core
        .connect_job(kind, None)
        .map_err(|error| error.to_string())?;
    host.wait(job, cancel).await
}

impl Recovery {
    pub(super) fn reset(&self) {
        *self.focus.lock() = None;
        self.capture_failures.lock().clear();
        self.used.lock().clear();
        *self.resume.lock() = None;
    }

    /// Bring back every device that dropped out since the run used it.
    ///
    /// A device somebody disconnected stays disconnected, and a device that stays away for
    /// [`RECONNECT_LIMIT`] gets one attempt per item from then on.
    pub(super) async fn reconnect_lost(
        &self,
        host: &AppHost,
        item: &Node,
        cancel: &CancellationToken,
    ) {
        // A server that goes down takes its devices one by one, so look again after a pass
        // that had something to do.
        for _ in 0..3 {
            if cancel.is_cancelled() || !self.reconnect_pass(host, cancel).await {
                break;
            }
        }
        // Last, because centering needs the camera back as well.
        let resume = *self.resume.lock();
        let Some((tracked, attempts)) = resume.filter(|_| !cancel.is_cancelled()) else {
            return;
        };
        // A camera that is still on its way back does not use up an attempt to center.
        let camera_back = host
            .core
            .equipment()
            .handle(DeviceKind::Camera)
            .is_some_and(|handle| handle.is_connected());
        let result = resume_mount(host, tracked, item, cancel).await;
        if let Err(error) = &result {
            tracing::warn!(%error, "could not resume the mount's work after reconnecting it");
        }
        let left = if camera_back {
            attempts.saturating_sub(1)
        } else {
            attempts
        };
        *self.resume.lock() = (result.is_err() && left > 0).then_some((tracked, left));
    }

    /// Reconnect every lost device once. Returns whether there was one to reconnect.
    async fn reconnect_pass(&self, host: &AppHost, cancel: &CancellationToken) -> bool {
        let mut found = false;
        for kind in DeviceKind::ALL {
            if kind == DeviceKind::Guider || !self.is_lost(host, kind) {
                continue;
            }
            let started = Instant::now();
            while !cancel.is_cancelled() {
                let result = match host.core.connect_job(kind, None) {
                    Ok(job) => host.wait(job, cancel).await,
                    Err(error) => Err(error.to_string()),
                };
                let Err(error) = result else {
                    tracing::info!(slot = kind.api_path(), "lost device is connected again");
                    found = true;
                    let mount = self.restore(host, kind, cancel).await;
                    if kind == DeviceKind::Mount
                        && let Some(tracked) = mount
                    {
                        *self.resume.lock() = Some((tracked, RESUME_ATTEMPTS));
                    }
                    break;
                };
                let given_up = self
                    .used
                    .lock()
                    .get(&kind)
                    .is_some_and(|used| used.given_up);
                if given_up || started.elapsed() >= RECONNECT_LIMIT {
                    tracing::warn!(slot = kind.api_path(), %error, "lost device did not come back");
                    if let Some(used) = self.used.lock().get_mut(&kind) {
                        used.given_up = true;
                    }
                    break;
                }
                tokio::select! {
                    () = cancel.cancelled() => return found,
                    () = tokio::time::sleep(RECONNECT_PAUSE) => {}
                }
            }
        }
        found
    }

    /// Remember a connected device's settings, or report that it dropped out.
    fn is_lost(&self, host: &AppHost, kind: DeviceKind) -> bool {
        let handle = host.core.equipment().handle(kind);
        let mut used = self.used.lock();
        match handle {
            Some(handle) if handle.is_connected() => {
                let entry = used.entry(kind).or_default();
                (entry.lost, entry.given_up) = (false, false);
                match handle {
                    AnyHandle::Camera(camera) => {
                        entry.camera = camera.state().status.or(entry.camera.take());
                    }
                    AnyHandle::Mount(mount) => {
                        if let Some(status) = mount.state().status {
                            entry.mount =
                                status
                                    .pointing()
                                    .filter(|_| status.tracking)
                                    .map(|position| Tracked {
                                        mode: status.tracking_mode,
                                        offset: status.tracking_offset,
                                        ra_deg: position.ra.deg(),
                                        dec_deg: position.dec.deg(),
                                    });
                        }
                    }
                    _ => {}
                }
                false
            }
            _ => {
                // `lost` outlives a failed reconnect; a requested disconnect ends the watch.
                let lost = host.core.equipment().is_lost(kind)
                    || used.get(&kind).is_some_and(|used| used.lost);
                if lost {
                    used.entry(kind).or_default().lost = true;
                }
                lost
            }
        }
    }

    /// A restarted driver comes back with its cooler switched off. Returns what a mount did.
    async fn restore(
        &self,
        host: &AppHost,
        kind: DeviceKind,
        cancel: &CancellationToken,
    ) -> Option<Tracked> {
        let (camera, mount) = {
            let mut used = self.used.lock();
            let used = used.get_mut(&kind)?;
            (used.lost, used.given_up) = (false, false);
            (used.camera.clone(), used.mount)
        };
        if let Some(status) = camera
            && let Some(AnyHandle::Camera(handle)) = host.core.equipment().handle(kind)
            && let Err(error) = restore_camera_settings(&handle, status, cancel).await
        {
            tracing::warn!(slot = kind.api_path(), %error, "could not restore the camera settings");
        }
        mount
    }

    /// Establish a fresh temperature reference after another focus operation succeeds.
    pub(super) fn focused(&self, core: &CoreHandle) {
        let baseline = core.equipment().focuser().and_then(|focuser| {
            let temperature_c = focuser_reading(&focuser).ok()?.0;
            Some(FocusReference {
                device_id: focuser.descriptor().id.clone(),
                temperature_c,
                roundoff: 0.0,
            })
        });
        *self.focus.lock() = baseline;
    }

    pub(super) async fn move_focuser(
        &self,
        host: &AppHost,
        node: &Node,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let request = temperature_move(host, node)?;
        let equipment = Arc::clone(host.core.equipment());
        let focus = Arc::clone(&self.focus);
        let job = host
            .core
            .equipment_motion_job(
                DeviceKind::Focuser,
                "focuser.move",
                move |token| async move {
                    let focuser = equipment.focuser().ok_or_else(DeviceError::not_connected)?;
                    let (temperature, position) = focuser_reading(&focuser)?;
                    let id = &focuser.descriptor().id;
                    let (target, roundoff) = calibrated_target(
                        &request,
                        temperature,
                        position,
                        focus
                            .lock()
                            .as_ref()
                            .filter(|baseline| baseline.device_id == *id),
                    )?;
                    if target != position {
                        focuser.move_to(target, &token).await?;
                    }
                    *focus.lock() = Some(FocusReference {
                        device_id: id.clone(),
                        temperature_c: temperature,
                        roundoff,
                    });
                    Ok(())
                },
            )
            .map_err(|error| error.to_string())?;
        host.wait(job, cancel).await
    }

    /// Record the camera only when its job failed in the exposure/download stage.
    pub(super) fn record_capture_failure(
        &self,
        id: Uuid,
        camera: CaptureCamera,
        outcome: Option<&JobOutcome>,
    ) {
        let mut failures = self.capture_failures.lock();
        if let Some(JobOutcome::Failed { extra, .. }) = outcome
            && let Some(device_id) = extra
                .get("cameraExposureFailure")
                .and_then(|failure| failure.get("deviceId"))
                .and_then(Value::as_str)
        {
            let kind = match camera {
                CaptureCamera::Camera => DeviceKind::Camera,
                CaptureCamera::GuideCamera => DeviceKind::GuideCamera,
            };
            failures.insert(
                id,
                CameraFailure {
                    kind,
                    device_id: device_id.into(),
                },
            );
        } else {
            failures.remove(&id);
        }
    }

    /// Reopen the same camera and restore its active cooler and dew heater.
    ///
    /// This runs after a failed attempt of the capture item. The failed frame itself is only
    /// taken again when the item has `attempts` greater than 1; with the default single
    /// attempt the item keeps its failure and its error behaviour applies, but every later
    /// capture uses the reconnected camera. This matches N.I.N.A., where the trigger
    /// reconnects before the next item and never repeats the failed one. Give capture items
    /// two or more attempts to retry the lost frame.
    pub(super) async fn on_failure(
        &self,
        host: &AppHost,
        item: &Node,
        cancel: &CancellationToken,
    ) -> Result<bool, String> {
        let failure = self.capture_failures.lock().remove(&item.id);
        let Some(CameraFailure { kind, device_id }) = failure.filter(|_| !cancel.is_cancelled())
        else {
            return Ok(false);
        };
        let equipment = Arc::clone(host.core.equipment());
        // A lost camera no longer reports its settings.
        let remembered = self
            .used
            .lock()
            .get(&kind)
            .and_then(|used| used.camera.clone());
        let job = host
            .core
            .equipment_motion_job(kind, "camera.reconnect", move |token| async move {
                let existing = equipment.handle(kind);
                if existing
                    .as_ref()
                    .is_some_and(|handle| handle.descriptor().id != device_id)
                    || equipment
                        .selected(kind)
                        .is_some_and(|selected| selected != device_id)
                {
                    return Err(
                        DeviceError::invalid("camera selection changed before recovery")
                            .with_reason("recovery-camera-selection-changed"),
                    );
                }
                let status = match existing {
                    Some(AnyHandle::Camera(camera)) => camera.state().status,
                    _ => None,
                }
                .or(remembered);
                if token.is_cancelled() {
                    return Err(DeviceError::cancelled());
                }
                equipment.disconnect(kind).await?;
                let AnyHandle::Camera(camera) =
                    equipment.connect(kind, Some(&device_id), &token).await?
                else {
                    return Err(DeviceError::invalid(
                        "camera recovery returned a non-camera device",
                    )
                    .with_reason("recovery-camera-wrong-device"));
                };
                if let Some(status) = status {
                    restore_camera_settings(&camera, status, &token).await?;
                }
                Ok(())
            })
            .map_err(|error| error.to_string())?;
        let result = host.wait(job, cancel).await;
        if result.is_err() {
            self.used.lock().entry(kind).or_default().lost = true;
        }
        result.map(|()| true)
    }
}

/// Wait for complete readings of a mount that has just connected. Returns whether it is parked.
pub(super) async fn settled(mount: &MountHandle, cancel: &CancellationToken) -> bool {
    // The first readings can lack the pier side, which the flip check needs.
    let started = Instant::now();
    loop {
        let status = mount.state().status;
        let settled = status
            .as_ref()
            .is_some_and(|status| !status.slewing && status.pier_side != PierSide::Unknown);
        if settled || cancel.is_cancelled() || started.elapsed() >= MOUNT_SETTLE {
            return status.is_some_and(|status| status.at_park);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Track again and return to the last position. A restarted driver may report another one.
async fn resume_mount(
    host: &AppHost,
    tracked: Tracked,
    item: &Node,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let mount = host
        .core
        .equipment()
        .mount()
        .ok_or("the mount is not connected")?;
    let parked = settled(&mount, cancel).await;
    if cancel.is_cancelled() || host.safety() == Ok(false) {
        return Ok(());
    }
    if parked && host.core.is_securing() {
        // Ferrosky parked it because of the weather. Opening the dome comes first.
        return Ok(());
    }
    if parked {
        host.core
            .check_unpark()
            .map_err(|error| error.to_string())?;
        mount.unpark().await.map_err(|error| error.to_string())?;
    }
    mount
        .set_tracking(tracked.mode)
        .await
        .map_err(|error| error.to_string())?;
    if flip::repositions_mount(item) {
        return restore_offset(&mount, tracked.offset).await;
    }
    let target = Coordinates {
        ra_deg: tracked.ra_deg,
        dec_deg: tracked.dec_deg,
        epoch: EpochDto::J2000,
    };
    flip::center_on(host, target, cancel).await?;
    // After centering: a goto to another place ends the rate.
    restore_offset(&mount, tracked.offset).await
}

async fn restore_offset(mount: &MountHandle, offset: Option<TrackingOffset>) -> Result<(), String> {
    let Some(offset) = offset else {
        return Ok(());
    };
    mount
        .set_tracking_offset(offset.ra_arcsec_per_s, offset.dec_arcsec_per_s)
        .await
        .map_err(|error| error.to_string())
}

fn focuser_reading(focuser: &FocuserHandle) -> Result<(f64, i32), DeviceError> {
    let state = focuser.state();
    let status = state
        .status
        .filter(|_| state.connected)
        .ok_or_else(DeviceError::not_connected)?;
    let temperature = status
        .temperature_c
        .filter(|value| value.is_finite())
        .ok_or_else(|| {
            DeviceError::invalid("focuser has no valid temperature reading")
                .with_reason("recovery-focuser-no-temperature")
        })?;
    Ok((temperature, status.position))
}

fn calibrated_target(
    request: &TemperatureMove,
    temperature_c: f64,
    position: i32,
    baseline: Option<&FocusReference>,
) -> Result<(i32, f64), DeviceError> {
    if request.absolute {
        return checked_steps((request.slope * temperature_c + request.intercept).trunc())
            .map(|target| (target, 0.0));
    }
    let Some(baseline) = baseline else {
        return Ok((position, 0.0));
    };
    let exact = baseline.roundoff + (temperature_c - baseline.temperature_c) * request.slope;
    let delta = checked_steps(exact.round_ties_even())?;
    let target = position.checked_add(delta).ok_or_else(|| {
        DeviceError::invalid("relative temperature move overflows focuser position")
            .with_reason("recovery-focuser-move-overflow")
    })?;
    Ok((target, exact - f64::from(delta)))
}

fn checked_steps(steps: f64) -> Result<i32, DeviceError> {
    if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&steps) {
        return Err(
            DeviceError::invalid("temperature move exceeds the focuser coordinate range")
                .with_reason("recovery-focuser-move-range"),
        );
    }
    // Both callers rounded to whole steps, and the range was checked above.
    #[allow(clippy::cast_possible_truncation)]
    let steps = steps as i32;
    Ok(steps)
}

pub(super) async fn restore_camera_settings(
    camera: &CameraHandle,
    previous: ferrosky_equipment::CameraStatus,
    cancel: &CancellationToken,
) -> Result<(), DeviceError> {
    if let Some(capabilities) = camera.state().capabilities {
        if previous.cooler_on && capabilities.can_set_temperature {
            if let Some(target) = previous
                .target_temperature_c
                .filter(|value| value.is_finite())
            {
                camera.cool(target, Duration::ZERO, cancel).await?;
            } else {
                camera.set_cooler(true).await?;
            }
        }
        if previous.dew_heater_on && capabilities.has_dew_heater {
            camera
                .configure(CameraConfig {
                    dew_heater_on: Some(true),
                    ..CameraConfig::default()
                })
                .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_app::{
        Core, CoreOptions, InstanceIdentity, config::DaemonConfig, jobs::JobStateKind, logging,
        paths::Roots, shutdown::shutdown, tokens::TokenStore,
    };
    use ferrosky_equipment::DisconnectReason;
    use serde_json::json;

    #[test]
    fn absolute_temperature_curve_truncates_signed_positions() {
        let request = TemperatureMove {
            slope: -1.5,
            intercept: 500.0,
            absolute: true,
        };
        assert_eq!(
            calibrated_target(&request, 3.0, 0, None).unwrap(),
            (495, 0.0)
        );
        assert!(calibrated_target(&request, f64::MAX, 0, None).is_err());
    }

    #[test]
    fn relative_temperature_curve_carries_fractional_steps_between_moves() {
        let request = TemperatureMove {
            slope: 0.5,
            intercept: 0.0,
            absolute: false,
        };
        assert_eq!(
            calibrated_target(&request, 20.0, 300, None).unwrap(),
            (300, 0.0)
        );
        let mut baseline = FocusReference {
            device_id: "sim".into(),
            temperature_c: 20.0,
            roundoff: 0.0,
        };
        let (position, roundoff) = calibrated_target(&request, 21.0, 300, Some(&baseline)).unwrap();
        assert_eq!((position, roundoff), (300, 0.5));
        baseline.temperature_c = 21.0;
        baseline.roundoff = roundoff;
        assert_eq!(
            calibrated_target(&request, 22.0, position, Some(&baseline)).unwrap(),
            (301, 0.0)
        );
        assert!(calibrated_target(&request, 22.0, i32::MAX, Some(&baseline)).is_err());
    }

    #[test]
    fn only_a_tagged_acquisition_failure_requests_camera_recovery() {
        let recovery = Recovery::default();
        let id = Uuid::now_v7();
        let mut failure = JobOutcome::Failed {
            kind: ferrosky_core::error::ErrorKind::Io,
            message: "failure".into(),
            extra: serde_json::Map::new(),
        };
        recovery.record_capture_failure(id, CaptureCamera::GuideCamera, Some(&failure));
        assert!(recovery.capture_failures.lock().is_empty());
        if let JobOutcome::Failed { extra, .. } = &mut failure {
            extra.insert(
                "cameraExposureFailure".into(),
                serde_json::json!({"deviceId": "sim:guide"}),
            );
        }
        recovery.record_capture_failure(id, CaptureCamera::GuideCamera, Some(&failure));
        let failure = recovery.capture_failures.lock().remove(&id).unwrap();
        assert_eq!(failure.kind, DeviceKind::GuideCamera);
        assert_eq!(failure.device_id, "sim:guide");
    }

    #[tokio::test]
    async fn simulator_reconnects_selected_camera_and_moves_the_focuser() {
        let directory = tempfile::tempdir().unwrap();
        let paths = Roots::under(directory.path()).paths("sequence-recovery");
        paths.ensure_dirs().unwrap();
        let mut config = DaemonConfig::default();
        config.api.mdns.enabled = false;
        config.ascom.enabled = false;
        config.paths.claim_runtime_dir = Some(directory.path().join("claims"));
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "sequence-recovery".into(),
                id: Uuid::now_v7(),
                port: 0,
            },
        );
        options.sim = true;
        let core = Core::start(options).await.unwrap();
        let host = AppHost::new(core.clone());
        let cancel = CancellationToken::new();

        let mut reconnect = Node::new("trigger.reconnect");
        reconnect.params.insert("kind".into(), json!("camera"));
        before(&host, &reconnect, &cancel).await.unwrap();
        let camera = core.equipment().camera().unwrap();
        let device_id = camera.descriptor().id.clone();
        camera.cool(-5.0, Duration::ZERO, &cancel).await.unwrap();
        camera
            .configure(CameraConfig {
                dew_heater_on: Some(true),
                ..CameraConfig::default()
            })
            .await
            .unwrap();
        let capture = Node::new("imaging.takeExposure");
        let recovery = Recovery::default();
        recovery.record_capture_failure(
            capture.id,
            CaptureCamera::Camera,
            Some(&JobOutcome::Failed {
                kind: ferrosky_core::error::ErrorKind::Timeout,
                message: "simulated download timeout".into(),
                extra: [(
                    "cameraExposureFailure".into(),
                    json!({ "deviceId": device_id }),
                )]
                .into_iter()
                .collect(),
            }),
        );
        assert!(recovery.on_failure(&host, &capture, &cancel).await.unwrap());
        let camera = core.equipment().camera().unwrap();
        assert_eq!(camera.descriptor().id, device_id);
        let status = camera.state().status.unwrap();
        assert!(status.cooler_on && status.dew_heater_on);
        assert_eq!(status.target_temperature_c, Some(-5.0));
        assert!(!recovery.on_failure(&host, &capture, &cancel).await.unwrap());

        // A camera that drops out comes back with its cooler on; one that was disconnected
        // on purpose stays away.
        recovery.reconnect_lost(&host, &capture, &cancel).await;
        let cooling = || {
            core.equipment()
                .camera()
                .and_then(|camera| camera.state().status)
                .is_some_and(|status| status.cooler_on)
        };
        let lost = core.equipment().handle(DeviceKind::Camera).unwrap();
        lost.disconnect(DisconnectReason::Lost).await.unwrap();
        assert!(!cooling());
        recovery.reconnect_lost(&host, &capture, &cancel).await;
        assert!(cooling());
        core.equipment()
            .disconnect(DeviceKind::Camera)
            .await
            .unwrap();
        recovery.reconnect_lost(&host, &capture, &cancel).await;
        assert!(core.equipment().camera().is_none());

        let connection = core.connect_job(DeviceKind::Focuser, None).unwrap();
        let finished = core
            .jobs()
            .wait(connection.id, Duration::from_secs(8))
            .await
            .unwrap();
        assert_eq!(finished.state, JobStateKind::Succeeded);
        let focuser = core.equipment().focuser().unwrap();
        let (temperature, position) = focuser_reading(&focuser).unwrap();
        let desired = position + 20;
        let mut focus = Node::new("focuser.moveFocuserByTemperature");
        focus.params.insert("slope".into(), json!(2.0));
        focus.params.insert(
            "intercept".into(),
            json!(f64::from(desired) + 0.5 - 2.0 * temperature),
        );
        recovery.move_focuser(&host, &focus, &cancel).await.unwrap();
        let actual = focuser.state().status.unwrap().position;
        assert_eq!(actual, desired);
        shutdown(&core, Duration::from_secs(3)).await;
    }
}
