// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Native guider M7 surface of the guider slot (T76): Guiding Coach, incident flight recorder,
//! learning algorithm state and the periodic-error store, mapped to the API DTOs.
//!
//! Control calls need a connected internal (or simulator) guider. Reading coach reports and
//! working with incidents also works while it is disconnected: the slot keeps the last internal
//! guider (or a fresh one for the active profile) as an offline recorder over the same stores in
//! `<data>/guider`, and forwards its incident events.
//!
//! The coach and incident DTOs of `ferrosky_guiding` serialise to exactly the camelCase shape
//! of the proto DTOs (both mirror PINS' `Advanced*` models), so they are converted through
//! `serde_json`; the unit tests check that the shapes match field by field.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use ferrosky_guiding::advanced::{CoachFinding, CoachOptions, CoachStatus};
use ferrosky_guiding::internal::guiding_coach_host::imaging_scale;
use ferrosky_guiding::internal::internal_guider::{FreeBytesFn, InternalGuider};
use ferrosky_guiding::internal::options;
use ferrosky_guiding::{
    AdvancedGuider, GuideIncidentEvent, GuideIncidentRecorder, Guider, GuiderError, GuiderNote,
    GuiderNotification, GuidingCoachApi, SettleSpec,
};
use ferrosky_profile::Profile;
use ferrosky_proto::{
    CoachFindingDto, CoachReportDto, CoachStartRequest, CoachStartResultDto, CoachStatusDto,
    DecBacklashStateDto, DecDriftStateDto, GuideAlgorithmStateDto, GuideAlgorithmsDto,
    GuideIncidentDto, GuideIncidentEventDto, GuideIncidentImageDto, GuideIncidentImageKind,
    GuideIncidentListDto, GuiderNoteDto, ParamsDto, Timestamp,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::broadcast;
use uuid::Uuid;

use super::{Backend, GuiderEvent, GuiderService, GuiderServiceDeps, ServiceState, unsupported};

/// Errors of the coach, incident and algorithm calls.
#[derive(Debug, thiserror::Error)]
pub enum AdvancedGuiderError {
    /// Not connected, unsupported source, busy or invalid state.
    #[error(transparent)]
    Guider(#[from] GuiderError),
    /// Unknown incident, frame image, finding or hint.
    #[error("{0}")]
    NotFound(String),
    /// The request was refused (nothing to apply, a setting was refused, ...).
    #[error("{0}")]
    Invalid(String),
    /// The coach refused to start (`coach.busy`, `coach.notConnected`, `coach.nearPole`).
    #[error("{message}")]
    CoachRejected {
        /// Stable code.
        code: String,
        /// English text.
        message: String,
        /// Parameters of the text.
        parameters: ParamsDto,
    },
    /// The guider's data could not be mapped or a background task failed.
    #[error("{0}")]
    Internal(String),
}

type Result<T> = std::result::Result<T, AdvancedGuiderError>;

/// The disconnected internal guider used for coach reports and incidents.
pub(super) struct Offline {
    profile_id: Uuid,
    guider: Arc<InternalGuider>,
}

fn convert<T: Serialize, U: DeserializeOwned>(value: &T) -> Result<U> {
    serde_json::to_value(value)
        .and_then(serde_json::from_value)
        .map_err(|error| {
            AdvancedGuiderError::Internal(format!("guider data not mappable: {error}"))
        })
}

fn convert_logged<T: Serialize, U: DeserializeOwned>(value: &T, what: &str) -> Option<U> {
    convert(value)
        .inspect_err(|error| tracing::warn!(%error, "{what} event dropped"))
        .ok()
}

/// Payload of topic `guider.coach`.
#[must_use]
pub fn coach_status_dto(status: &CoachStatus) -> Option<CoachStatusDto> {
    convert_logged(status, "guider.coach")
}

/// Payload of topic `guider.hint`.
#[must_use]
pub fn coach_hint_dto(hint: &CoachFinding) -> Option<CoachFindingDto> {
    convert_logged(hint, "guider.hint")
}

/// Payload of topic `guider.incident`.
#[must_use]
pub fn incident_event_dto(event: &GuideIncidentEvent) -> Option<GuideIncidentEventDto> {
    convert_logged(event, "guider.incident")
}

/// Payload of topic `guider.note`.
#[must_use]
pub fn note_dto(note: &GuiderNote) -> GuiderNoteDto {
    GuiderNoteDto {
        at: Timestamp(note.time),
        source: note.source.clone(),
        axis: note.axis.clone(),
        kind: note.kind.clone(),
        message: note.message.clone(),
    }
}

fn coach_options(request: CoachStartRequest) -> Option<CoachOptions> {
    if request == CoachStartRequest::default() {
        return None;
    }
    let defaults = CoachOptions::default();
    Some(CoachOptions {
        steps: request.steps.unwrap_or(defaults.steps),
        exposure_seconds: request
            .exposure_seconds
            .unwrap_or(defaults.exposure_seconds),
        gains: request.gains.unwrap_or(defaults.gains),
        frames_per_combination: request
            .frames_per_combination
            .unwrap_or(defaults.frames_per_combination),
        drift_seconds: request.drift_seconds.unwrap_or(defaults.drift_seconds),
        trial_seconds: request.trial_seconds.unwrap_or(defaults.trial_seconds),
        repeat_baseline: request.repeat_baseline.unwrap_or(defaults.repeat_baseline),
        exposure_trial: request.exposure_trial.unwrap_or(defaults.exposure_trial),
        allow_calibration: request
            .allow_calibration
            .unwrap_or(defaults.allow_calibration),
    })
}

/// Maps the plain-string errors of the coach and recorder calls.
fn refused(message: String) -> AdvancedGuiderError {
    let lower = message.to_ascii_lowercase();
    if lower.contains("not connected") {
        AdvancedGuiderError::Guider(GuiderError::NotConnected)
    } else if lower.starts_with("unknown") {
        AdvancedGuiderError::NotFound(message)
    } else {
        AdvancedGuiderError::Invalid(message)
    }
}

/// Free space of the disk holding `path`, bytes (`u64::MAX` when unknown: no guard).
pub(crate) fn free_bytes(path: &Path) -> u64 {
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    // `canonicalize` gives verbatim paths on Windows (`\\?\C:\...`); mount points are not
    let text = path.to_string_lossy();
    let path = Path::new(text.strip_prefix(r"\\?\").unwrap_or(&text));
    let Ok(disks) = sysinfo::Disks::new_with_refreshed_list_specifics(
        sysinfo::DiskRefreshKind::nothing().with_storage(),
    ) else {
        return u64::MAX;
    };
    disks
        .iter()
        .filter(|disk| path.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len())
        .map_or(u64::MAX, sysinfo::Disk::available_space)
}

/// The M7 parts of the internal guider configuration: imaging scale, settle, site, log folder
/// and the disk-space guard.
pub(super) fn configure(
    config: &mut ferrosky_guiding::internal::internal_guider::InternalGuiderConfig,
    deps: &GuiderServiceDeps,
    profile: &Profile,
) {
    let pixel_size_um = deps
        .equipment
        .camera()
        .and_then(|camera| camera.state().capabilities)
        .map_or(0.0, |caps| caps.pixel_size_um);
    config.imaging_scale_arcsec =
        imaging_scale(pixel_size_um, profile.settings.telescope.focal_length_mm);
    let settle = &profile.settings.guiding.dither.settle;
    config.settle = SettleSpec {
        pixels: settle.pixels,
        time_s: settle.time_s,
        timeout_s: settle.timeout_s,
    };
    let site = &profile.settings.site;
    config.site = Some((site.latitude_deg, site.longitude_deg));
    config.app_log_directory.clone_from(&deps.log_dir);
    let guard: FreeBytesFn = Arc::new(free_bytes);
    config.free_bytes = Some(guard);
}

/// Forwards the incident events of an offline guider to the application's event bus.
fn forward_incidents(deps: &Arc<GuiderServiceDeps>, guider: &InternalGuider) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let mut notes = guider.notifications();
    let deps = deps.clone();
    // ends when the guider is dropped (the channel closes)
    runtime.spawn(async move {
        loop {
            match notes.recv().await {
                Ok(note @ GuiderNotification::Incident(_)) => {
                    deps.events.emit(GuiderEvent::Notification(note));
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

impl ServiceState {
    /// Keeps a disconnected internal guider for reading its stores.
    pub(super) fn keep_offline(
        &self,
        deps: &Arc<GuiderServiceDeps>,
        profile_id: Uuid,
        guider: Arc<InternalGuider>,
    ) {
        forward_incidents(deps, &guider);
        *self.offline.lock() = Some(Offline { profile_id, guider });
    }
}

impl GuiderService {
    /// The connected internal or simulator guider.
    fn active_internal(&self) -> std::result::Result<Arc<InternalGuider>, GuiderError> {
        match self.backend()? {
            Backend::Internal(guider) => Ok(guider),
            _ => Err(unsupported("native guider feature")),
        }
    }

    /// The connected internal guider, or the offline one of the active profile.
    fn recorder(&self) -> Result<Arc<InternalGuider>> {
        if let Some(Backend::Internal(guider)) = self.inner.backend() {
            return Ok(guider);
        }
        let deps = self
            .deps
            .clone()
            .ok_or_else(|| unsupported("guider configuration"))?;
        let profile = deps.profiles.active();
        let mut offline = self.inner.offline.lock();
        if let Some(kept) = offline
            .as_ref()
            .filter(|kept| kept.profile_id == profile.id)
        {
            return Ok(kept.guider.clone());
        }
        let guider = Arc::new(InternalGuider::new(Self::internal_config(&deps, &profile)));
        forward_incidents(&deps, &guider);
        *offline = Some(Offline {
            profile_id: profile.id,
            guider: guider.clone(),
        });
        Ok(guider)
    }

    // ---- Guiding Coach --------------------------------------------------------------------

    /// Status of the running or last coach session (phase `Idle` before the first).
    ///
    /// # Errors
    /// No guider configuration, or the status could not be mapped.
    pub fn coach_status(&self) -> Result<CoachStatusDto> {
        convert(&self.recorder()?.coach_status())
    }

    /// Starts a coach session in the background.
    ///
    /// # Errors
    /// Not connected or not the native guider, or [`AdvancedGuiderError::CoachRejected`].
    pub fn start_coach(&self, request: CoachStartRequest) -> Result<CoachStartResultDto> {
        let guider = self.active_internal()?;
        let result = guider.start_coach(coach_options(request));
        if !result.accepted {
            let message = result
                .message
                .clone()
                .unwrap_or_else(|| "the coach session was not started".to_owned());
            let code = result.message_code.clone().unwrap_or_default();
            if code == "coach.notConnected" {
                return Err(GuiderError::NotConnected.into());
            }
            return Err(AdvancedGuiderError::CoachRejected {
                code,
                message,
                parameters: convert(&result.message_parameters)?,
            });
        }
        convert(&result)
    }

    /// Skips the running coach step.
    ///
    /// # Errors
    /// Not connected, or no session runs.
    pub fn skip_coach_step(&self) -> Result<CoachStatusDto> {
        let guider = self.active_internal()?;
        if !guider.skip_coach_step() {
            return Err(GuiderError::InvalidState("no coach session is running".into()).into());
        }
        convert(&guider.coach_status())
    }

    /// Cancels the running coach session; temporary settings are restored.
    ///
    /// # Errors
    /// Not connected, or no session runs.
    pub fn cancel_coach(&self) -> Result<CoachStatusDto> {
        let guider = self.active_internal()?;
        if !guider.cancel_coach() {
            return Err(GuiderError::InvalidState("no coach session is running".into()).into());
        }
        convert(&guider.coach_status())
    }

    /// Applies (and persists in the guider settings) the changes of findings, hints or
    /// `trial:<id>`.
    ///
    /// # Errors
    /// Not connected, unknown id, nothing to apply or a refused setting.
    pub async fn apply_coach_actions(&self, ids: &[String]) -> Result<()> {
        let (guider, profile_id) = {
            let active = self.inner.active.lock();
            let session = active.as_ref().ok_or(GuiderError::NotConnected)?;
            let Backend::Internal(guider) = &session.backend else {
                return Err(unsupported("native guider feature").into());
            };
            (guider.clone(), session.profile_id)
        };
        let before = guider.options();
        guider.apply_coach_actions(ids).await.map_err(refused)?;
        // the engine changed the live options; save the changed ones in the profile
        let after = guider.options();
        let changed: BTreeMap<String, String> = AdvancedGuider::settings(guider.as_ref())
            .into_iter()
            .filter(|item| item.kind != "action")
            .filter_map(|item| {
                let value = options::get(&after, &item.name)?;
                (options::get(&before, &item.name).as_ref() != Some(&value))
                    .then_some((item.name, value))
            })
            .collect();
        if !changed.is_empty() {
            let service = self.clone();
            let saved = tokio::task::spawn_blocking(move || {
                service.persist_settings(&guider, profile_id, &changed)
            })
            .await;
            match saved {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::warn!(%error, "coach settings not saved in the profile"),
                Err(error) => tracing::warn!(%error, "coach settings not saved in the profile"),
            }
        }
        Ok(())
    }

    /// Stored coach reports of the active profile, newest first.
    ///
    /// # Errors
    /// No guider configuration, or a report could not be mapped.
    pub async fn coach_history(&self, max: usize) -> Result<Vec<CoachReportDto>> {
        let guider = self.recorder()?;
        let reports = guider.coach_history(max).await;
        convert(&reports)
    }

    /// Active live coaching hints.
    ///
    /// # Errors
    /// Not connected or not the native guider.
    pub fn coach_hints(&self) -> Result<Vec<CoachFindingDto>> {
        convert(&self.active_internal()?.advanced_status().hints)
    }

    /// Hides a live hint for the rest of the guiding session.
    ///
    /// # Errors
    /// Not connected, or an unknown hint.
    pub fn dismiss_hint(&self, id: &str) -> Result<()> {
        if self.active_internal()?.dismiss_hint(id) {
            Ok(())
        } else {
            Err(AdvancedGuiderError::NotFound(format!(
                "hint {id} not found"
            )))
        }
    }

    // ---- incidents ------------------------------------------------------------------------

    /// The incidents (newest first) and the recorder's storage budget.
    ///
    /// # Errors
    /// No guider configuration, or the list could not be mapped.
    pub async fn incidents(&self) -> Result<GuideIncidentListDto> {
        let guider = self.recorder()?;
        let list = guider.incidents().await;
        convert(&list)
    }

    /// True when incident `id` exists.
    ///
    /// # Errors
    /// No guider configuration.
    pub async fn incident_exists(&self, id: &str) -> Result<bool> {
        let store = self.recorder()?.incident_store();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || store.exists(&id))
            .await
            .map_err(|error| AdvancedGuiderError::Internal(error.to_string()))
    }

    async fn require_incident(&self, id: &str) -> Result<()> {
        if self.incident_exists(id).await? {
            Ok(())
        } else {
            Err(AdvancedGuiderError::NotFound(format!(
                "incident {id} not found"
            )))
        }
    }

    /// One incident with its frames.
    ///
    /// # Errors
    /// Unknown id.
    pub async fn incident(&self, id: &str) -> Result<GuideIncidentDto> {
        let guider = self.recorder()?;
        let incident = guider
            .incident(id)
            .await
            .ok_or_else(|| AdvancedGuiderError::NotFound(format!("incident {id} not found")))?;
        convert(&incident)
    }

    /// The context or key image of an incident frame.
    ///
    /// # Errors
    /// Unknown incident, or the frame has no such image.
    pub async fn incident_image(
        &self,
        id: &str,
        frame: i64,
        kind: GuideIncidentImageKind,
    ) -> Result<GuideIncidentImageDto> {
        let guider = self.recorder()?;
        let image = guider
            .incident_image(id, kind.as_str(), frame)
            .await
            .ok_or_else(|| {
                AdvancedGuiderError::NotFound(format!(
                    "incident {id} has no {} image of frame {frame}",
                    kind.as_str()
                ))
            })?;
        convert(&image)
    }

    /// The star crops of an incident frame (empty when none were kept).
    ///
    /// # Errors
    /// Unknown incident.
    pub async fn incident_crops(&self, id: &str, frame: i64) -> Result<Vec<GuideIncidentImageDto>> {
        self.require_incident(id).await?;
        let crops = self.recorder()?.incident_crops(id, frame).await;
        convert(&crops)
    }

    /// Keeps an incident out of the budget rotation, or releases it.
    ///
    /// # Errors
    /// Unknown incident.
    pub async fn set_incident_kept(&self, id: &str, kept: bool) -> Result<()> {
        if self.recorder()?.set_incident_kept(id, kept).await {
            Ok(())
        } else {
            Err(AdvancedGuiderError::NotFound(format!(
                "incident {id} not found"
            )))
        }
    }

    /// Deletes an incident.
    ///
    /// # Errors
    /// Unknown incident.
    pub async fn delete_incident(&self, id: &str) -> Result<()> {
        if self.recorder()?.delete_incident(id).await {
            Ok(())
        } else {
            Err(AdvancedGuiderError::NotFound(format!(
                "incident {id} not found"
            )))
        }
    }

    /// Deletes every incident that is not kept; returns how many.
    ///
    /// # Errors
    /// No guider configuration.
    pub async fn delete_all_incidents(&self) -> Result<usize> {
        Ok(self.recorder()?.delete_all_incidents().await)
    }

    /// Records the last 2 minutes and the next 30 s as a manual incident (or marks the one
    /// being recorded); returns its id.
    ///
    /// # Errors
    /// Not connected, recorder off, or neither guiding nor calibrating.
    pub async fn mark_incident(&self, note: Option<&str>) -> Result<String> {
        let guider = self.active_internal()?;
        guider.mark_incident(note).await.map_err(|message| {
            if message.to_ascii_lowercase().contains("not connected") {
                GuiderError::NotConnected.into()
            } else {
                GuiderError::InvalidState(message).into()
            }
        })
    }

    /// Writes incident `id` as a zip archive to `out` (on a blocking thread; `out` needs no
    /// seeking).
    ///
    /// # Errors
    /// Unknown incident, or writing failed.
    pub async fn write_incident_archive(&self, id: &str, out: Box<dyn Write + Send>) -> Result<()> {
        let guider = self.recorder()?;
        if guider.write_incident_archive(id, out).await {
            Ok(())
        } else {
            Err(AdvancedGuiderError::Internal(format!(
                "the archive of incident {id} could not be written"
            )))
        }
    }

    // ---- algorithms -----------------------------------------------------------------------

    /// What the learning guide algorithms, the Dec drift mode and the play model know.
    ///
    /// # Errors
    /// Not connected or not the native guider.
    pub fn algorithms(&self) -> Result<GuideAlgorithmsDto> {
        let status = self.active_internal()?.advanced_status();
        Ok(GuideAlgorithmsDto {
            ra: status
                .ra_algorithm_state
                .as_ref()
                .map(convert::<_, GuideAlgorithmStateDto>)
                .transpose()?,
            dec: status
                .dec_algorithm_state
                .as_ref()
                .map(convert::<_, GuideAlgorithmStateDto>)
                .transpose()?,
            dec_drift: status
                .dec_drift
                .as_ref()
                .map(convert::<_, DecDriftStateDto>)
                .transpose()?,
            dec_backlash: status
                .dec_backlash
                .as_ref()
                .map(convert::<_, DecBacklashStateDto>)
                .transpose()?,
        })
    }

    /// Forgets the periodic error learned for the connected mount (engine and store).
    ///
    /// # Errors
    /// Not connected or not the native guider.
    pub async fn forget_periodic_error(&self) -> Result<()> {
        let guider = self.active_internal()?;
        guider
            .try_set_setting("ForgetPeriodicError", "")
            .map_err(AdvancedGuiderError::Invalid)?;
        guider.flush_stores().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_guiding::advanced::{
        CoachCameraCheck, CoachCameraResult, CoachDrift, CoachPoint, CoachPulse, CoachReport,
        CoachResponse, CoachSample, CoachSettingChange, CoachStartResult, CoachStepStatus,
        CoachTrial,
    };
    use ferrosky_guiding::{
        DecBacklashStateInfo, DecDriftStateInfo, GuideAlgorithmStateInfo, GuideIncident,
        GuideIncidentAction, GuideIncidentDiagnosis, GuideIncidentEvidence, GuideIncidentFrame,
        GuideIncidentImage, GuideIncidentList, GuideIncidentMarker, GuideIncidentSummary,
        GuideIncidentTrigger, PeriodicErrorStateInfo, StarInfo,
    };
    use ferrosky_proto::{CoachStartResultDto, GuideIncidentDto};
    use serde_json::Value;

    /// Same keys at every level (leaf values may be formatted differently, e.g. timestamps).
    fn assert_same_shape(a: &Value, b: &Value, path: &str) {
        match (a, b) {
            (Value::Object(a), Value::Object(b)) => {
                let ka: Vec<_> = a.keys().collect();
                let kb: Vec<_> = b.keys().collect();
                assert_eq!(ka, kb, "keys at {path}");
                for (k, v) in a {
                    assert_same_shape(v, &b[k], &format!("{path}/{k}"));
                }
            }
            (Value::Array(a), Value::Array(b)) => {
                assert_eq!(a.len(), b.len(), "length at {path}");
                for (i, (x, y)) in a.iter().zip(b).enumerate() {
                    assert_same_shape(x, y, &format!("{path}/{i}"));
                }
            }
            (Value::Null, Value::Null) => {}
            (Value::Null, _) | (_, Value::Null) => panic!("null mismatch at {path}"),
            _ => {}
        }
    }

    fn round_trip<T: Serialize, U: Serialize + DeserializeOwned>(value: &T) {
        let engine = serde_json::to_value(value).unwrap();
        let dto: U = convert(value).unwrap();
        let wire = serde_json::to_value(&dto).unwrap();
        assert_same_shape(&engine, &wire, "");
    }

    fn params() -> ferrosky_guide_engine::core::param_value::ParamMap {
        serde_json::from_value(serde_json::json!({"a": 1.5, "b": "x", "c": true, "d": null}))
            .unwrap()
    }

    fn finding() -> CoachFinding {
        CoachFinding {
            id: "drift.seeing".into(),
            parameters: params(),
            impact_arcsec: Some(0.2),
            changes: vec![CoachSettingChange::new(
                "MinMove",
                "0.2",
                Some("0.15".into()),
            )],
            expires_at: Some(jiff::Timestamp::UNIX_EPOCH),
            ..CoachFinding::default()
        }
    }

    fn camera() -> CoachCameraCheck {
        let result = CoachCameraResult {
            snr: Some(20.0),
            hfd: Some(2.0),
            jitter_px: Some(0.1),
            jitter_arcsec: Some(0.2),
            reason: Some("lowSnr".into()),
            ..CoachCameraResult::default()
        };
        CoachCameraCheck {
            results: vec![result.clone()],
            recommended: Some(result),
        }
    }

    fn drift() -> CoachDrift {
        CoachDrift {
            samples: vec![CoachSample::default()],
            snr_avg: Some(1.0),
            seeing_ra_arcsec: Some(1.0),
            seeing_dec_arcsec: Some(1.0),
            seeing_total_arcsec: Some(1.0),
            ra_peak_to_peak_arcsec: Some(1.0),
            ra_max_rate_arcsec_per_sec: Some(1.0),
            ra_drift_arcsec_per_min: Some(1.0),
            dec_drift_arcsec_per_min: Some(1.0),
            periodic_error_period_seconds: Some(1.0),
            periodic_error_amplitude_arcsec: Some(1.0),
            periodic_error_phase_rad: Some(1.0),
            periodic_error_offset_arcsec: Some(1.0),
            polar_alignment_error_arcmin: Some(1.0),
            drift_limiting_exposure_seconds: Some(1.0),
            gust_percent: Some(1.0),
            ..CoachDrift::default()
        }
    }

    fn response() -> CoachResponse {
        CoachResponse {
            backlash_ms: Some(1.0),
            backlash_arcsec: Some(1.0),
            backlash_state: Some("Measured".into()),
            backlash_points: vec![CoachPoint::default()],
            large_move_backlash_ms: Some(1.0),
            large_move_backlash_arcsec: Some(1.0),
            reversal_pulse_ms: Some(1),
            reversal_moves: vec![CoachPulse::default()],
            pulses: vec![CoachPulse::default()],
            min_effective_pulse_ra_ms: Some(1),
            min_effective_pulse_dec_ms: Some(1),
            asymmetry_ra: Some(1.0),
            asymmetry_dec: Some(1.0),
            rate_ratio_ra: Some(1.0),
            rate_ratio_dec: Some(1.0),
        }
    }

    fn trial() -> CoachTrial {
        CoachTrial {
            settings: vec![CoachSettingChange::default()],
            rms_ra_arcsec: Some(1.0),
            rms_dec_arcsec: Some(1.0),
            rms_total_arcsec: Some(1.0),
            peak_arcsec: Some(1.0),
            oscillation_index: Some(1.0),
            snr_avg: Some(1.0),
            ..CoachTrial::default()
        }
    }

    fn report() -> CoachReport {
        CoachReport {
            profile_name: Some("p".into()),
            camera_name: Some("c".into()),
            focal_length_mm: Some(1.0),
            imaging_scale: Some(1.0),
            declination_deg: Some(1.0),
            pier_side: Some("East".into()),
            steps: vec!["Drift".into()],
            guided_rms_arcsec: Some(1.0),
            guided_rms_ra_arcsec: Some(1.0),
            guided_rms_dec_arcsec: Some(1.0),
            seeing_arcsec: Some(1.0),
            centroid_noise_arcsec: Some(1.0),
            mount_arcsec: Some(1.0),
            backlash_arcsec: Some(1.0),
            polar_alignment_error_arcmin: Some(1.0),
            periodic_error_amplitude_arcsec: Some(1.0),
            grade_ratio: Some(1.0),
            actions: vec!["drift.seeing".into()],
            findings: vec![finding()],
            camera: Some(camera()),
            drift: Some(drift()),
            response: Some(response()),
            trials: vec![trial()],
            ..CoachReport::default()
        }
    }

    fn status() -> CoachStatus {
        CoachStatus {
            message: Some("m".into()),
            message_code: Some("coach.busy".into()),
            message_parameters: params(),
            session_id: Some("s".into()),
            started_at: Some(jiff::Timestamp::UNIX_EPOCH),
            step: Some("Drift".into()),
            steps: vec![CoachStepStatus {
                detail: Some("d".into()),
                detail_code: Some("drift.measuring".into()),
                detail_parameters: params(),
                message: Some("m".into()),
                message_code: Some("c".into()),
                message_parameters: params(),
                ..CoachStepStatus::default()
            }],
            gain_min: Some(0),
            gain_max: Some(1),
            current_gain: Some(0),
            camera: Some(camera()),
            drift: Some(drift()),
            response: Some(response()),
            trials: vec![trial()],
            findings: vec![finding()],
            report: Some(report()),
            ..CoachStatus::default()
        }
    }

    #[test]
    fn coach_shapes_match_the_proto_dtos() {
        round_trip::<_, CoachStatusDto>(&status());
        round_trip::<_, CoachStartResultDto>(&CoachStartResult {
            message: Some("m".into()),
            message_code: Some("c".into()),
            message_parameters: params(),
            status: status(),
            ..CoachStartResult::default()
        });
        round_trip::<_, CoachReportDto>(&report());
        round_trip::<_, CoachFindingDto>(&finding());
    }

    fn summary() -> GuideIncidentSummary {
        GuideIncidentSummary {
            kinds: vec!["Spike".into()],
            frames_omitted: Some("budget".into()),
            note: Some("n".into()),
            cause: Some("clouds".into()),
            tags: ferrosky_guiding::GuideIncidentTags {
                profile_id: Some("p".into()),
                profile_name: Some("p".into()),
                guide_camera: Some("c".into()),
                mount: Some("m".into()),
                imaging_scale: Some(1.0),
                ..Default::default()
            },
            ..GuideIncidentSummary::default()
        }
    }

    #[test]
    fn incident_shapes_match_the_proto_dtos() {
        let frame = GuideIncidentFrame {
            lost_status: Some("x".into()),
            lock_x: Some(1.0),
            lock_y: Some(1.0),
            star_x: Some(1.0),
            star_y: Some(1.0),
            dx: Some(1.0),
            dy: Some(1.0),
            ra_distance_raw: Some(1.0),
            dec_distance_raw: Some(1.0),
            ra_arcsec: Some(1.0),
            dec_arcsec: Some(1.0),
            total_arcsec: Some(1.0),
            snr: Some(1.0),
            star_mass: Some(1.0),
            hfd: Some(1.0),
            stars: vec![StarInfo {
                x: 1.0,
                y: 1.0,
                snr: 1.0,
                mass: 1.0,
                hfd: 1.0,
                is_primary: true,
                used: true,
                weight: 1.0,
                reject_reason: Some("r".into()),
            }],
            mount_tracking: Some(true),
            mount_slewing: Some(false),
            mount_parked: Some(false),
            pier_side: Some("East".into()),
            right_ascension_hours: Some(1.0),
            declination_deg: Some(1.0),
            calibration_direction: Some("West".into()),
            calibration_step: Some(1),
            ..GuideIncidentFrame::default()
        };
        let incident = GuideIncident {
            summary: summary(),
            triggers: vec![GuideIncidentTrigger {
                code: Some(1),
                code_name: Some("c".into()),
                detail: Some("d".into()),
                frame: Some(1),
                ..GuideIncidentTrigger::default()
            }],
            markers: vec![GuideIncidentMarker {
                frame: Some(1),
                text: Some("t".into()),
                ..GuideIncidentMarker::default()
            }],
            diagnosis: Some(GuideIncidentDiagnosis {
                parameters: params(),
                evidence: vec![GuideIncidentEvidence {
                    parameters: params(),
                    frame: Some(1),
                    ..GuideIncidentEvidence::default()
                }],
                ..GuideIncidentDiagnosis::default()
            }),
            frames: vec![frame],
            ..GuideIncident::default()
        };
        round_trip::<_, GuideIncidentDto>(&incident);
        round_trip::<_, GuideIncidentListDto>(&GuideIncidentList {
            incidents: vec![summary()],
            recording_id: Some("r".into()),
            ..GuideIncidentList::default()
        });
        round_trip::<_, GuideIncidentImageDto>(&GuideIncidentImage {
            pixels: vec![1, 2],
            ..GuideIncidentImage::default()
        });
        for (action, summary) in [
            (GuideIncidentAction::Started, Some(summary())),
            (GuideIncidentAction::Deleted, None),
        ] {
            round_trip::<_, GuideIncidentEventDto>(&GuideIncidentEvent {
                action,
                id: "i".into(),
                summary,
            });
        }
    }

    #[test]
    fn algorithm_shapes_match_the_proto_dtos() {
        round_trip::<_, GuideAlgorithmStateDto>(&GuideAlgorithmStateInfo {
            fit: Some(1.0),
            frames_since_model_change: Some(1),
            periodic_error: Some(PeriodicErrorStateInfo {
                period_seconds: Some(1.0),
                worm_teeth: Some(1),
                amplitude_arcsec: Some(1.0),
                amplitude_px: Some(1.0),
                ..PeriodicErrorStateInfo::default()
            }),
            ..GuideAlgorithmStateInfo::default()
        });
        round_trip::<_, DecDriftStateDto>(&DecDriftStateInfo {
            drift_arcsec_per_min: Some(1.0),
            ..DecDriftStateInfo::default()
        });
        round_trip::<_, DecBacklashStateDto>(&DecBacklashStateInfo {
            slack_north_ms: Some(1.0),
            slack_south_ms: Some(1.0),
            ..DecBacklashStateInfo::default()
        });
    }

    #[test]
    fn coach_options_keep_defaults_for_omitted_fields() {
        assert_eq!(coach_options(CoachStartRequest::default()), None);
        let options = coach_options(CoachStartRequest {
            steps: Some(vec!["CameraCheck".into()]),
            frames_per_combination: Some(3),
            ..CoachStartRequest::default()
        })
        .unwrap();
        assert_eq!(options.steps, ["CameraCheck"]);
        assert_eq!(options.frames_per_combination, 3);
        assert!((options.drift_seconds - CoachOptions::default().drift_seconds).abs() < 1e-9);
    }

    #[test]
    fn string_errors_map_to_kinds() {
        assert!(matches!(
            refused("The guider is not connected".into()),
            AdvancedGuiderError::Guider(GuiderError::NotConnected)
        ));
        assert!(matches!(
            refused("unknown finding 'x'".into()),
            AdvancedGuiderError::NotFound(_)
        ));
        assert!(matches!(
            refused("nothing to apply".into()),
            AdvancedGuiderError::Invalid(_)
        ));
    }

    #[test]
    fn free_bytes_finds_the_disk_of_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        assert!(free_bytes(dir.path()) > 0);
    }
}
