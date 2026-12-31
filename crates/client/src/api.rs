// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Typed wrappers for the REST API.
//!
//! Every method here appears in [`crate::COVERAGE`], which an integration test compares with
//! the daemon's `OpenAPI` document. Job-creating routes return the [`Job`]; use
//! [`Client::wait_job`] and [`crate::job_result`] to finish them.

use crate::{Client, ClientError};
use bytes::Bytes;
use ferrosky_proto::catalog::{
    CatalogObjectDto, CatalogPackDto, CatalogQuery, CatalogVisibility, PointVisibilityQuery,
    TargetFavoriteRequest,
};
use ferrosky_proto::diagnostics::{DiagnosticsOptions, DiagnosticsPreviewDto};
use ferrosky_proto::guider::{
    CalibrationDto, DarkLibraryDto, DarkLibraryRequest, DitherRequest, GuideFrameDto, GuideLogDto,
    GuideLogFileDto, GuideLogSamplesDto, GuideLogSamplesQuery, GuidePointDto, GuideStepsDto,
    GuiderConnectionRequest, GuiderHistoryDto, GuiderHistoryQuery, GuiderSettingsDto,
    GuiderSettingsPatch, GuiderStartRequest, GuiderStateDto, LockPositionRequest, SettleRequest,
    StarSelectRequest, StarSelectionDto, StepsQuery,
};
use ferrosky_proto::guider_advanced::{
    CoachActionsRequest, CoachFindingDto, CoachHistoryQuery, CoachReportDto, CoachStartRequest,
    CoachStartResultDto, CoachStatusDto, GuideAlgorithmsDto, GuideIncidentDto,
    GuideIncidentImageDto, GuideIncidentImageKind, GuideIncidentKeptRequest, GuideIncidentListDto,
    GuideIncidentMarkRequest, GuideIncidentMarkedDto, GuideIncidentsDeletedDto,
};
use ferrosky_proto::instances::{
    AssignDeviceRequest, CreateInstanceRequest, GroupInvitationDto, GroupInviteRequest,
    GroupJoinRequest, GroupRequest, GroupSetupDto, InstanceAccessDto, InstanceAccessRequest,
    InstanceDevicesDto, InstancesDto,
};
use ferrosky_proto::mcp::{McpServerDto, McpServerRequest};
use ferrosky_proto::mount_tilt::{MountTiltRequest, MountTiltState, MountTiltUpdate};
use ferrosky_proto::night::NightForecast;
use ferrosky_proto::pairing::{
    PairedClientDto, PairingCodeDto, PairingCodeRequest, PairingRedeemRequest, TokenCreateRequest,
    TokenDto,
};
use ferrosky_proto::phd2::{
    Phd2AlgoParamSetRequest, Phd2AlgoParamsDto, Phd2Axis, Phd2CalibrationDataDto,
    Phd2CalibrationQuery, Phd2ConnectRequest, Phd2ConnectionDto, Phd2EquipmentDto,
    Phd2EquipmentRequest, Phd2ProfileSelectRequest, Phd2ProfilesDto, Phd2RpcRequest,
    Phd2RpcResponse, Phd2StarImageDto, Phd2StarImageQuery,
};
use ferrosky_proto::platform::{
    PracticeRequest, PrincipalDto, SerialPortsDto, SystemCapabilitiesDto, SystemMetricsDto,
};
use ferrosky_proto::polar::{PolarReferenceStarRequest, PolarSessionDto, PolarStartRequest};
use ferrosky_proto::polar_adjuster::{
    PolarAdjusterCalibrateRequest, PolarAdjusterConfigRequest, PolarAdjusterDto,
    PolarAdjusterMoveRequest, PolarControllerAnswer, PolarControllerOrders, PolarControllerRequest,
};
use ferrosky_proto::solar_system::CometQuery;
use ferrosky_proto::solar_system::{
    CometEphemerisRequest, CometPositionsDto, SolarSystemBodiesDto,
};
use ferrosky_proto::update::{UpdateInstallRequest, UpdateSettingsRequest, UpdateStateDto};
use ferrosky_proto::web::{WebInterfaceDto, WebInterfaceRequest};
use ferrosky_proto::{AccessLoginRequest, AccessPasswordRequest, AccessStatusDto};
use ferrosky_proto::{
    ActivateRequest, AngleRequest, AzimuthRequest, BrightnessRequest, CameraConfigPatch,
    CameraStateDto, CaptureSolveRequest, CenterRequest, ConnectRequest, CoolingRequest,
    DeviceKindDto, DeviceNameRequest, DeviceNamesDto, DevicePropertyDto, DomeStateDto,
    EventsResponse, FileEntry, FileHeaderCard, FileList, FilePathRequest, FileRenameRequest,
    FileRoots, FileSolveRequest, FilterDto, FilterSelectRequest, FlatDeviceStateDto,
    FocuserMoveRequest, FocuserStateDto, HealthDto, ImageListQuery, ImageStarsDto,
    ImageStatisticsDto, ImageSummary, ImageTiltDto, ImagingStateDto, IndiDriverDto,
    IndiServerConfigDto, IndiServerDto, IndiVectorDto, Job, JobListQuery, LightRequest,
    LogEntryDto, LogQuery, MountStateDto, MountTimeAndSiteRequest, MountTimeAndSiteResult, Page,
    PlateSolveRequest, ProfileCreateRequest, ProfileDto, ProfilePatch, ProfileSummary,
    PromptAnswer, PromptDto, PulseRequest, ReverseRequest, RotatorStateDto, SafetyMonitorStateDto,
    SlewRequest, SwitchStateDto, SwitchValueRequest, SyncRequest, SystemTimeDto,
    TemperatureCompensationRequest, TrackingOffsetDto, TrackingRequest, WarmingRequest,
    WeatherStateDto,
};
use reqwest::Method;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::fmt::Write as _;
use std::time::Duration;
use uuid::Uuid;

/// A favourite observing target as stored in the active profile.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetFavorite {
    /// Stable identifier.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// J2000 right ascension, degrees.
    pub ra_deg: f64,
    /// J2000 declination, degrees.
    pub dec_deg: f64,
    /// Framing rotation, degrees.
    #[serde(default)]
    pub rotation_deg: Option<f64>,
    /// Free-form notes.
    #[serde(default)]
    pub notes: Option<String>,
    /// Linked catalogue object id.
    #[serde(default)]
    pub catalog_object_id: Option<String>,
}

/// A diagnostics bundle (`POST /system/diagnostics`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticsBundle {
    /// File name suggested by the daemon (`ferrosky-diagnostics-<instance>-<time>.zip`).
    pub file_name: Option<String>,
    /// The zip archive.
    pub zip: Bytes,
}

/// File name of a `Content-Disposition: attachment; filename="..."` header.
fn attachment_name(response: &reqwest::Response) -> Option<String> {
    let value = response
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)?
        .to_str()
        .ok()?;
    let name = value.split("filename=").nth(1)?.trim().trim_matches('"');
    let stem = name
        .strip_prefix("ferrosky-diagnostics-")?
        .strip_suffix(".zip")?;
    (!stem.is_empty()
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
    .then(|| name.to_owned())
}

/// A context or key image of an incident frame (`GET .../images/{kind}`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IncidentImage {
    /// 16-bit grayscale PNG.
    pub png: Bytes,
    /// Width in the image's own pixels.
    pub width: i32,
    /// Height in the image's own pixels.
    pub height: i32,
    /// Sensor pixels per image pixel along each axis.
    pub binning: i32,
    /// Left edge, sensor pixels.
    pub x0: i32,
    /// Top edge, sensor pixels.
    pub y0: i32,
}

fn header_i32(response: &reqwest::Response, name: &str) -> i32 {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .unwrap_or_default()
}

/// A large picture over a slow wireless network.
const FRAMING_UPLOAD_TIMEOUT: Duration = Duration::from_mins(20);

/// Percent-encode one URL path segment.
fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn phd2_axis_path(axis: Phd2Axis) -> &'static str {
    match axis {
        Phd2Axis::Ra => "/phd2/algo-params/ra",
        Phd2Axis::Dec => "/phd2/algo-params/dec",
    }
}

impl Client {
    /// Resolve a camera field from the profile or supplied optics.
    pub async fn framing_fov(
        &self,
        request: &ferrosky_proto::framing::FieldRequest,
    ) -> Result<ferrosky_proto::framing::Field, ClientError> {
        self.send_json(Method::POST, "/framing/fov", request).await
    }
    /// `POST /framing/file`: take the framing over from a picture below a file root. The result
    /// of the job is a [`FileFraming`](ferrosky_proto::framing::FileFraming).
    pub async fn framing_file(
        &self,
        request: &ferrosky_proto::framing::FileFramingRequest,
    ) -> Result<Job, ClientError> {
        self.post_job("/framing/file", request, None).await
    }
    /// `POST /framing/file/upload`: the same for a picture of this computer.
    pub async fn framing_upload(&self, picture: tokio::fs::File) -> Result<Job, ClientError> {
        let request = self
            .req(
                Method::POST,
                "/framing/file/upload",
                Some(FRAMING_UPLOAD_TIMEOUT),
            )?
            .header("Content-Type", "application/octet-stream")
            .body(picture);
        Ok(self.send(request).await?.json().await?)
    }
    /// Compute pointings without modifying the profile.
    pub async fn framing_mosaic(
        &self,
        request: &ferrosky_proto::framing::MosaicRequest,
    ) -> Result<ferrosky_proto::framing::Mosaic, ClientError> {
        self.send_json(Method::POST, "/framing/mosaic", request)
            .await
    }
    /// Save a mosaic as favourites in one profile update.
    pub async fn save_mosaic(
        &self,
        request: &ferrosky_proto::framing::MosaicRequest,
    ) -> Result<ferrosky_proto::framing::Mosaic, ClientError> {
        self.send_json(Method::POST, "/framing/mosaic/targets", request)
            .await
    }

    /// List allowed photographic layers.
    pub async fn survey_sources(&self) -> Result<Vec<ferrosky_proto::SurveySource>, ClientError> {
        self.get_json("/surveys/sources").await
    }
    /// Retrieve source properties in the native survey format.
    pub async fn survey_properties(&self, source: &str) -> Result<Bytes, ClientError> {
        self.body_bytes(&format!("/surveys/{}/properties", enc(source)), &())
            .await
    }
    /// Read the Allsky JPEG, optionally restricting access to local storage.
    pub async fn survey_allsky(&self, source: &str, offline: bool) -> Result<Bytes, ClientError> {
        self.body_bytes(
            &format!("/surveys/{}/allsky", enc(source)),
            &[("offline", offline)],
        )
        .await
    }
    /// Read a NESTED tile JPEG.
    pub async fn survey_tile(
        &self,
        source: &str,
        order: u8,
        index: u64,
        offline: bool,
    ) -> Result<Bytes, ClientError> {
        self.body_bytes(
            &format!(
                "/surveys/{}/tiles/{order}/{}/{index}.jpg",
                enc(source),
                index / 10000 * 10000
            ),
            &[("offline", offline)],
        )
        .await
    }

    /// List installed local landscapes.
    pub async fn landscapes(&self) -> Result<Vec<String>, ClientError> {
        self.get_json("/landscapes").await
    }
    /// Read horizontal survey metadata.
    pub async fn landscape_properties(&self, id: &str) -> Result<Bytes, ClientError> {
        self.body_bytes(&format!("/landscapes/{}/properties", enc(id)), &())
            .await
    }
    /// Download the complete four by three PNG sheet.
    pub async fn landscape_sheet(&self, id: &str) -> Result<Bytes, ClientError> {
        self.body_bytes(&format!("/landscapes/{}/allsky", enc(id)), &())
            .await
    }
    /// Download one order-zero PNG.
    pub async fn landscape_tile(&self, id: &str, index: u8) -> Result<Bytes, ClientError> {
        self.body_bytes(&format!("/landscapes/{}/tiles/0/{index}", enc(id)), &())
            .await
    }
    /// Install a transparent panorama on the connected daemon.
    pub async fn install_landscape(&self, data: Bytes) -> Result<Job, ClientError> {
        let rb = self
            .req(Method::POST, "/landscapes/custom", Some(self.inner.timeout))?
            .header("Content-Type", "image/png")
            .body(data);
        Self::decode(self.send(rb).await?).await
    }

    // ---- plumbing ----

    async fn query_json<T: DeserializeOwned, Q: Serialize + ?Sized>(
        &self,
        path: &str,
        query: &Q,
    ) -> Result<T, ClientError> {
        let rb = self
            .req(Method::GET, path, Some(self.inner.timeout))?
            .query(query);
        Self::decode(self.send(rb).await?).await
    }

    async fn empty_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
    ) -> Result<T, ClientError> {
        let rb = self.req(method, path, Some(self.inner.timeout))?;
        Self::decode(self.send(rb).await?).await
    }

    pub(crate) async fn unit<Q: Serialize + ?Sized>(
        &self,
        method: Method,
        path: &str,
        query: &Q,
    ) -> Result<(), ClientError> {
        let rb = self
            .req(method, path, Some(self.inner.timeout))?
            .query(query);
        self.send(rb).await?;
        Ok(())
    }

    async fn job_empty(&self, method: Method, path: &str) -> Result<Job, ClientError> {
        self.job_request(method, path, &serde_json::json!({}), None)
            .await
    }

    async fn body_bytes<Q: Serialize + ?Sized>(
        &self,
        path: &str,
        query: &Q,
    ) -> Result<Bytes, ClientError> {
        let rb = self
            .req(Method::GET, path, Some(self.inner.timeout))?
            .query(query);
        Ok(self.send(rb).await?.bytes().await?)
    }

    async fn post_unit_json<B: Serialize + ?Sized>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<(), ClientError> {
        let rb = self
            .req(Method::POST, path, Some(self.inner.timeout))?
            .json(body);
        self.send(rb).await?;
        Ok(())
    }

    // ---- system ----

    /// `GET /system/health`.
    pub async fn system_health(&self) -> Result<HealthDto, ClientError> {
        self.get_json("/system/health").await
    }

    /// Whether the access password is set (`GET /system/access`, without a token).
    pub async fn access_status(&self) -> Result<AccessStatusDto, ClientError> {
        self.get_json("/system/access").await
    }

    /// First-time setup: set the access password and get this device's token.
    pub async fn access_setup(
        &self,
        request: &AccessLoginRequest,
    ) -> Result<PairedClientDto, ClientError> {
        self.send_json(Method::POST, "/system/access/setup", request)
            .await
    }

    /// Exchange the access password for this device's token.
    pub async fn access_login(
        &self,
        request: &AccessLoginRequest,
    ) -> Result<PairedClientDto, ClientError> {
        self.send_json(Method::POST, "/system/access/login", request)
            .await
    }

    /// Set or replace the access password as an admin.
    pub async fn set_access_password(&self, password: &str) -> Result<(), ClientError> {
        // `unit` would put the password into the URL, where a proxy could log it.
        let request = AccessPasswordRequest {
            password: password.to_owned(),
        };
        let rb = self
            .req(
                Method::PUT,
                "/system/access/password",
                Some(self.inner.timeout),
            )?
            .json(&request);
        self.send(rb).await?;
        Ok(())
    }

    /// Issue a five-minute, single-use pairing code as an admin.
    pub async fn system_pairing_code(&self) -> Result<PairingCodeDto, ClientError> {
        self.send_json(Method::POST, "/system/pairing/code", &PairingCodeRequest {})
            .await
    }

    /// Redeem a pairing code for an individual control token on a tokenless client.
    pub async fn system_pairing_redeem(
        &self,
        request: &PairingRedeemRequest,
    ) -> Result<PairedClientDto, ClientError> {
        self.send_json(Method::POST, "/system/pairing/redeem", request)
            .await
    }

    /// Revoke this client's own paired token (`DELETE /system/pairing/token`).
    pub async fn system_pairing_revoke(&self) -> Result<(), ClientError> {
        self.unit(Method::DELETE, "/system/pairing/token", &())
            .await
    }

    /// Every access token without its secret (`GET /system/tokens`).
    pub async fn tokens(&self) -> Result<Vec<TokenDto>, ClientError> {
        self.get_json("/system/tokens").await
    }

    /// Create an access token; the answer holds its secret once (`POST /system/tokens`).
    pub async fn create_token(
        &self,
        request: &TokenCreateRequest,
    ) -> Result<PairedClientDto, ClientError> {
        self.send_json(Method::POST, "/system/tokens", request)
            .await
    }

    /// Revoke an access token by name (`DELETE /system/tokens/{name}`).
    pub async fn revoke_token(&self, name: &str) -> Result<(), ClientError> {
        let path = format!("/system/tokens/{}", enc(name));
        self.unit(Method::DELETE, &path, &()).await
    }

    /// `GET /system/capabilities`.
    pub async fn system_capabilities(&self) -> Result<SystemCapabilitiesDto, ClientError> {
        self.get_json("/system/capabilities").await
    }

    /// `GET /system/principal`: the identity the daemon applies to this client.
    pub async fn system_principal(&self) -> Result<PrincipalDto, ClientError> {
        self.get_json("/system/principal").await
    }

    /// `GET /system/mcp`: the MCP server for AI programs.
    pub async fn mcp_server(&self) -> Result<McpServerDto, ClientError> {
        self.get_json("/system/mcp").await
    }

    /// `PUT /system/mcp`: change the MCP server (admin).
    pub async fn set_mcp_server(
        &self,
        request: &McpServerRequest,
    ) -> Result<McpServerDto, ClientError> {
        self.send_json(Method::PUT, "/system/mcp", request).await
    }

    /// `GET /system/update`: the installed and a newer version.
    pub async fn update_state(&self) -> Result<UpdateStateDto, ClientError> {
        self.get_json("/system/update").await
    }

    /// `PUT /system/update`: switch the daily look for a new version (admin).
    pub async fn set_update_settings(
        &self,
        request: &UpdateSettingsRequest,
    ) -> Result<UpdateStateDto, ClientError> {
        self.send_json(Method::PUT, "/system/update", request).await
    }

    /// `POST /system/update/check`: look for a new version now.
    pub async fn check_update(&self) -> Result<UpdateStateDto, ClientError> {
        self.send_json(Method::POST, "/system/update/check", &())
            .await
    }

    /// `POST /system/update/install`: install the confirmed version (admin).
    pub async fn install_update(&self, request: &UpdateInstallRequest) -> Result<Job, ClientError> {
        self.send_json(Method::POST, "/system/update/install", request)
            .await
    }

    /// `GET /system/web`: state and addresses of the web interface.
    pub async fn web_interface(&self) -> Result<WebInterfaceDto, ClientError> {
        self.get_json("/system/web").await
    }

    /// `PUT /system/web`: switch the web interface (admin).
    pub async fn set_web_interface(
        &self,
        request: &WebInterfaceRequest,
    ) -> Result<WebInterfaceDto, ClientError> {
        self.send_json(Method::PUT, "/system/web", request).await
    }

    /// `GET /system/instances`: the instances on the daemon's computer.
    pub async fn instances(&self) -> Result<InstancesDto, ClientError> {
        self.get_json("/system/instances").await
    }

    /// `POST /system/instances`: create an instance and start it (admin).
    pub async fn create_instance(
        &self,
        request: &CreateInstanceRequest,
    ) -> Result<(), ClientError> {
        self.command(Method::POST, "/system/instances", request)
            .await
    }

    /// `POST /system/instances/{name}/start` (admin).
    pub async fn start_instance(&self, name: &str) -> Result<(), ClientError> {
        self.command(
            Method::POST,
            &format!("/system/instances/{name}/start"),
            &(),
        )
        .await
    }

    /// `POST /system/instances/{name}/stop`: `force` also stops a working instance (admin).
    pub async fn stop_instance(&self, name: &str, force: bool) -> Result<(), ClientError> {
        self.command(
            Method::POST,
            &format!("/system/instances/{name}/stop?force={force}"),
            &(),
        )
        .await
    }

    /// `DELETE /system/instances/{name}`: take it off the list, its files stay (admin).
    pub async fn remove_instance(&self, name: &str, force: bool) -> Result<(), ClientError> {
        self.command(
            Method::DELETE,
            &format!("/system/instances/{name}?force={force}"),
            &(),
        )
        .await
    }

    /// `POST /system/instances/{name}/access`: port and credential of another instance (admin).
    pub async fn access_instance(
        &self,
        name: &str,
        request: &InstanceAccessRequest,
    ) -> Result<InstanceAccessDto, ClientError> {
        self.send_json(
            Method::POST,
            &format!("/system/instances/{name}/access"),
            request,
        )
        .await
    }

    /// `GET /system/group`: the group this instance is set up for.
    pub async fn group_setup(&self) -> Result<GroupSetupDto, ClientError> {
        self.get_json("/system/group").await
    }

    /// `GET /system/instance-devices`: which device belongs to which instance.
    pub async fn instance_devices(&self) -> Result<InstanceDevicesDto, ClientError> {
        self.get_json("/system/instance-devices").await
    }

    /// `PUT /system/instances/{name}/devices/{kind}`: choose the device of a slot in another
    /// instance, `None` for no device (admin).
    pub async fn assign_instance_device(
        &self,
        name: &str,
        kind: DeviceKindDto,
        device_id: Option<&str>,
    ) -> Result<(), ClientError> {
        let request = AssignDeviceRequest {
            device_id: device_id.map(str::to_owned),
        };
        let path = format!("/system/instances/{name}/devices/{}", kind.path());
        self.command(Method::PUT, &path, &request).await
    }

    /// `GET /devices/names`: the user's own names of devices by device id.
    pub async fn device_names(&self) -> Result<DeviceNamesDto, ClientError> {
        self.get_json("/devices/names").await
    }

    /// `PUT /devices/names`: name a device, or go back to the name of its driver with `None`.
    pub async fn set_device_name(
        &self,
        device_id: &str,
        name: Option<&str>,
    ) -> Result<DeviceNamesDto, ClientError> {
        let request = DeviceNameRequest {
            device_id: device_id.to_owned(),
            name: name.map(str::to_owned),
        };
        self.send_json(Method::PUT, "/devices/names", &request)
            .await
    }

    /// `PUT /system/group`: form or change a group; its instances restart (admin).
    pub async fn form_group(&self, request: &GroupRequest, force: bool) -> Result<(), ClientError> {
        self.command(
            Method::PUT,
            &format!("/system/group?force={force}"),
            request,
        )
        .await
    }

    /// `DELETE /system/group`: dissolve the group; its instances restart (admin).
    pub async fn dissolve_group(&self, force: bool) -> Result<(), ClientError> {
        self.command(Method::DELETE, &format!("/system/group?force={force}"), &())
            .await
    }

    /// `POST /system/group/invitations`: a code for an instance on another computer (admin).
    pub async fn invite_group_member(
        &self,
        request: &GroupInviteRequest,
    ) -> Result<GroupInvitationDto, ClientError> {
        self.send_json(Method::POST, "/system/group/invitations", request)
            .await
    }

    /// `POST /system/group/join`: join the group of another computer; the instance restarts
    /// (admin).
    pub async fn join_group(
        &self,
        request: &GroupJoinRequest,
        force: bool,
    ) -> Result<(), ClientError> {
        self.command(
            Method::POST,
            &format!("/system/group/join?force={force}"),
            request,
        )
        .await
    }

    /// `GET /system/metrics`.
    pub async fn system_metrics(&self) -> Result<SystemMetricsDto, ClientError> {
        self.get_json("/system/metrics").await
    }

    /// `GET /system/time`.
    pub async fn system_time(&self) -> Result<SystemTimeDto, ClientError> {
        self.get_json("/system/time").await
    }

    /// `GET /system/serial-ports`.
    pub async fn serial_ports(&self) -> Result<SerialPortsDto, ClientError> {
        self.get_json("/system/serial-ports").await
    }

    /// `GET /system/logs`.
    pub async fn system_logs(&self, q: &LogQuery) -> Result<Page<LogEntryDto>, ClientError> {
        self.query_json("/system/logs", q).await
    }

    /// `GET /system/diagnostics/preview` (admin): the files a diagnostics bundle with these
    /// options would contain.
    pub async fn system_diagnostics_preview(
        &self,
        options: &DiagnosticsOptions,
    ) -> Result<DiagnosticsPreviewDto, ClientError> {
        self.query_json("/system/diagnostics/preview", options)
            .await
    }

    /// `POST /system/diagnostics` (admin): a zip with the daemon's state, configuration, logs
    /// and crash reports (secrets redacted). No request timeout: large logs take a while.
    pub async fn system_diagnostics(
        &self,
        options: &DiagnosticsOptions,
    ) -> Result<DiagnosticsBundle, ClientError> {
        let rb = self
            .req(Method::POST, "/system/diagnostics", None)?
            .json(options);
        let response = self.send(rb).await?;
        let file_name = attachment_name(&response);
        Ok(DiagnosticsBundle {
            file_name,
            zip: response.bytes().await?,
        })
    }

    /// `POST /system/shutdown` (admin).
    pub async fn system_shutdown(&self) -> Result<(), ClientError> {
        self.unit(Method::POST, "/system/shutdown", &()).await
    }

    /// `POST /system/restart` (admin).
    pub async fn system_restart(&self) -> Result<(), ClientError> {
        self.unit(Method::POST, "/system/restart", &()).await
    }

    /// `PUT /system/practice` (admin): the daemon restarts.
    pub async fn set_practice(&self, enabled: bool) -> Result<(), ClientError> {
        self.unit(
            Method::PUT,
            "/system/practice",
            &PracticeRequest { enabled },
        )
        .await
    }

    /// `POST /system/host/shutdown` (admin).
    pub async fn host_shutdown(&self) -> Result<(), ClientError> {
        self.unit(Method::POST, "/system/host/shutdown", &()).await
    }

    /// `POST /system/host/reboot` (admin).
    pub async fn host_reboot(&self) -> Result<(), ClientError> {
        self.unit(Method::POST, "/system/host/reboot", &()).await
    }

    // ---- jobs, prompts, events ----

    /// `GET /jobs`.
    pub async fn jobs(&self, q: &JobListQuery) -> Result<Page<Job>, ClientError> {
        self.query_json("/jobs", q).await
    }

    /// `GET /prompts`: operator prompts waiting for an answer.
    pub async fn prompts(&self) -> Result<Vec<PromptDto>, ClientError> {
        self.get_json("/prompts").await
    }

    /// `POST /prompts/{id}/answer`.
    pub async fn answer_prompt(
        &self,
        id: Uuid,
        answer: &PromptAnswer,
    ) -> Result<PromptDto, ClientError> {
        self.send_json(Method::POST, &format!("/prompts/{id}/answer"), answer)
            .await
    }

    /// `GET /events`: long-poll the event journal.
    pub async fn poll_events(
        &self,
        after: Option<u64>,
        topics: Option<&str>,
        wait_s: Option<u32>,
        limit: Option<u32>,
    ) -> Result<EventsResponse, ClientError> {
        let rb = self
            .req(
                Method::GET,
                "/events",
                Some(self.inner.timeout + Duration::from_secs(u64::from(wait_s.unwrap_or(0)))),
            )?
            .query(&[
                ("after", after.map(|v| v.to_string())),
                ("topics", topics.map(str::to_owned)),
                ("wait", wait_s.map(|v| v.to_string())),
                ("limit", limit.map(|v| v.to_string())),
            ]);
        Self::decode(self.send(rb).await?).await
    }

    // ---- profiles, settings, site, client data ----

    /// `GET /profiles`.
    pub async fn profiles(&self) -> Result<Page<ProfileSummary>, ClientError> {
        self.get_json("/profiles").await
    }

    /// `POST /profiles`.
    pub async fn create_profile(
        &self,
        req: &ProfileCreateRequest,
    ) -> Result<ProfileDto, ClientError> {
        self.send_json(Method::POST, "/profiles", req).await
    }

    /// `GET /profiles/active`.
    pub async fn active_profile(&self) -> Result<ProfileDto, ClientError> {
        self.get_json("/profiles/active").await
    }

    /// `PUT /profiles/active`.
    pub async fn activate_profile(&self, id: Uuid) -> Result<ProfileDto, ClientError> {
        self.send_json(Method::PUT, "/profiles/active", &ActivateRequest { id })
            .await
    }

    /// Connect the active profile's configured devices in dependency order.
    pub async fn connect_profile_equipment(&self) -> Result<Job, ClientError> {
        self.job_empty(Method::POST, "/profiles/active/equipment/connect")
            .await
    }

    /// Disconnect the rig in reverse dependency order.
    pub async fn disconnect_profile_equipment(&self) -> Result<Job, ClientError> {
        self.job_empty(Method::POST, "/profiles/active/equipment/disconnect")
            .await
    }

    /// `GET /profiles/{id}`.
    pub async fn profile(&self, id: Uuid) -> Result<ProfileDto, ClientError> {
        self.get_json(&format!("/profiles/{id}")).await
    }

    /// `PATCH /profiles/{id}`.
    pub async fn patch_profile(
        &self,
        id: Uuid,
        patch: &ProfilePatch,
    ) -> Result<ProfileDto, ClientError> {
        self.send_json(Method::PATCH, &format!("/profiles/{id}"), patch)
            .await
    }

    /// `DELETE /profiles/{id}`.
    pub async fn delete_profile(&self, id: Uuid) -> Result<(), ClientError> {
        self.unit(Method::DELETE, &format!("/profiles/{id}"), &())
            .await
    }

    /// `GET /profiles/{id}/settings`.
    pub async fn profile_settings(&self, id: Uuid) -> Result<Value, ClientError> {
        self.get_json(&format!("/profiles/{id}/settings")).await
    }

    /// Fetch settings and their entity tag for a conditional update.
    pub async fn profile_settings_with_etag(
        &self,
        id: Uuid,
    ) -> Result<(Value, String), ClientError> {
        let rb = self.req(
            Method::GET,
            &format!("/profiles/{id}/settings"),
            Some(self.inner.timeout),
        )?;
        Self::versioned_settings(self.send(rb).await?).await
    }

    /// `PATCH /profiles/{id}/settings` with a JSON merge patch.
    pub async fn patch_profile_settings(
        &self,
        id: Uuid,
        merge_patch: &Value,
    ) -> Result<Value, ClientError> {
        Self::decode(self.patch_settings_response(id, merge_patch, None).await?).await
    }

    /// Apply a merge patch only when the settings still match the supplied entity tag.
    pub async fn patch_profile_settings_with_etag(
        &self,
        id: Uuid,
        merge_patch: &Value,
        etag: &str,
    ) -> Result<(Value, String), ClientError> {
        Self::versioned_settings(
            self.patch_settings_response(id, merge_patch, Some(etag))
                .await?,
        )
        .await
    }

    async fn patch_settings_response(
        &self,
        id: Uuid,
        merge_patch: &Value,
        etag: Option<&str>,
    ) -> Result<reqwest::Response, ClientError> {
        let body =
            serde_json::to_vec(merge_patch).map_err(|e| ClientError::Decode(e.to_string()))?;
        let mut rb = self
            .req(
                Method::PATCH,
                &format!("/profiles/{id}/settings"),
                Some(self.inner.timeout),
            )?
            .header("Content-Type", "application/merge-patch+json")
            .body(body);
        if let Some(etag) = etag {
            rb = rb.header(reqwest::header::IF_MATCH, etag);
        }
        self.send(rb).await
    }

    async fn versioned_settings(
        response: reqwest::Response,
    ) -> Result<(Value, String), ClientError> {
        let etag = response
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| ClientError::Decode("settings response has no usable ETag".into()))?
            .to_owned();
        Ok((Self::decode(response).await?, etag))
    }

    /// `GET /settings/schema`: JSON schema of the profile settings.
    pub async fn settings_schema(&self) -> Result<Value, ClientError> {
        self.get_json("/settings/schema").await
    }

    /// `GET /site` (untyped: the settings model lives in the profile crate).
    pub async fn site(&self) -> Result<Value, ClientError> {
        self.get_json("/site").await
    }

    /// `PUT /site`.
    pub async fn put_site(&self, site: &Value) -> Result<Value, ClientError> {
        self.send_json(Method::PUT, "/site", site).await
    }

    /// `GET /client-data/{clientId}/{key}`.
    pub async fn client_data(&self, client_id: &str, key: &str) -> Result<Value, ClientError> {
        self.get_json(&format!("/client-data/{}/{}", enc(client_id), enc(key)))
            .await
    }

    /// `PUT /client-data/{clientId}/{key}`.
    pub async fn put_client_data(
        &self,
        client_id: &str,
        key: &str,
        value: &Value,
    ) -> Result<Value, ClientError> {
        self.send_json(
            Method::PUT,
            &format!("/client-data/{}/{}", enc(client_id), enc(key)),
            value,
        )
        .await
    }

    /// `DELETE /client-data/{clientId}/{key}`.
    pub async fn delete_client_data(&self, client_id: &str, key: &str) -> Result<(), ClientError> {
        self.unit(
            Method::DELETE,
            &format!("/client-data/{}/{}", enc(client_id), enc(key)),
            &(),
        )
        .await
    }

    // ---- generic device routes ----

    /// Read additional Alpaca servers for the active profile.
    pub async fn alpaca_hosts(&self) -> Result<ferrosky_proto::AlpacaHosts, ClientError> {
        self.get_json("/devices/alpaca/hosts").await
    }

    /// Replace the Alpaca server list if its profile is still active.
    pub async fn set_alpaca_hosts(
        &self,
        hosts: &ferrosky_proto::AlpacaHosts,
    ) -> Result<ferrosky_proto::AlpacaHosts, ClientError> {
        self.send_json(Method::PUT, "/devices/alpaca/hosts", hosts)
            .await
    }

    /// Read the attached USB hardware and matching driver candidates.
    pub async fn usb_devices(
        &self,
    ) -> Result<Page<ferrosky_proto::usb::UsbDeviceDto>, ClientError> {
        self.get_json("/devices/usb").await
    }

    /// `GET /devices/camera` as a typed state.
    pub async fn camera_state(&self) -> Result<CameraStateDto, ClientError> {
        self.get_json("/devices/camera").await
    }

    /// `GET /devices/mount` as a typed state.
    pub async fn mount_state(&self) -> Result<MountStateDto, ClientError> {
        self.get_json("/devices/mount").await
    }

    /// `GET /devices/focuser` as a typed state.
    pub async fn focuser_state(&self) -> Result<FocuserStateDto, ClientError> {
        self.get_json("/devices/focuser").await
    }

    /// `GET /devices/{kind}/properties`.
    pub async fn device_properties(
        &self,
        kind: DeviceKindDto,
    ) -> Result<Page<DevicePropertyDto>, ClientError> {
        self.get_json(&format!("/devices/{}/properties", kind.path()))
            .await
    }

    /// `PATCH /devices/{kind}/properties` with a map of property name to value.
    pub async fn patch_device_properties(
        &self,
        kind: DeviceKindDto,
        values: &serde_json::Map<String, Value>,
    ) -> Result<Page<DevicePropertyDto>, ClientError> {
        self.send_json(
            Method::PATCH,
            &format!("/devices/{}/properties", kind.path()),
            values,
        )
        .await
    }

    /// `POST /devices/{kind}/setup-dialog`: open the driver's native setup dialog.
    pub async fn setup_dialog(
        &self,
        kind: DeviceKindDto,
        device_id: Option<&str>,
    ) -> Result<Job, ClientError> {
        let body = ConnectRequest {
            device_id: device_id.map(str::to_owned),
        };
        self.job_request(
            Method::POST,
            &format!("/devices/{}/setup-dialog", kind.path()),
            &body,
            None,
        )
        .await
    }

    // ---- camera and guide camera ----

    /// `POST /devices/camera/abort`.
    pub async fn camera_abort(&self) -> Result<CameraStateDto, ClientError> {
        self.empty_json(Method::POST, "/devices/camera/abort").await
    }

    /// `PATCH /devices/camera/config`.
    pub async fn camera_config(
        &self,
        p: &CameraConfigPatch,
    ) -> Result<CameraStateDto, ClientError> {
        self.send_json(Method::PATCH, "/devices/camera/config", p)
            .await
    }

    /// `POST /devices/camera/cooling`.
    pub async fn camera_cooling(&self, r: &CoolingRequest) -> Result<Job, ClientError> {
        self.post_job("/devices/camera/cooling", r, None).await
    }

    /// `POST /devices/camera/warming`.
    pub async fn camera_warming(&self, r: &WarmingRequest) -> Result<Job, ClientError> {
        self.post_job("/devices/camera/warming", r, None).await
    }

    /// `POST /devices/guide-camera/abort`.
    pub async fn guide_camera_abort(&self) -> Result<CameraStateDto, ClientError> {
        self.empty_json(Method::POST, "/devices/guide-camera/abort")
            .await
    }

    /// `GET /devices/guide-camera`.
    pub async fn guide_camera_state(&self) -> Result<CameraStateDto, ClientError> {
        self.get_json("/devices/guide-camera").await
    }

    /// `PATCH /devices/guide-camera/config`.
    pub async fn guide_camera_config(
        &self,
        p: &CameraConfigPatch,
    ) -> Result<CameraStateDto, ClientError> {
        self.send_json(Method::PATCH, "/devices/guide-camera/config", p)
            .await
    }

    /// `POST /devices/guide-camera/cooling`.
    pub async fn guide_camera_cooling(&self, r: &CoolingRequest) -> Result<Job, ClientError> {
        self.post_job("/devices/guide-camera/cooling", r, None)
            .await
    }

    /// `POST /devices/guide-camera/warming`.
    pub async fn guide_camera_warming(&self, r: &WarmingRequest) -> Result<Job, ClientError> {
        self.post_job("/devices/guide-camera/warming", r, None)
            .await
    }

    // ---- mount ----

    /// `POST /devices/mount/slew`.
    pub async fn mount_slew(&self, r: &SlewRequest) -> Result<Job, ClientError> {
        self.post_job("/devices/mount/slew", r, None).await
    }

    /// `POST /devices/mount/time-and-site`.
    pub async fn mount_time_and_site(
        &self,
        r: &MountTimeAndSiteRequest,
    ) -> Result<MountTimeAndSiteResult, ClientError> {
        self.send_json(Method::POST, "/devices/mount/time-and-site", r)
            .await
    }

    /// `POST /devices/mount/sync`.
    pub async fn mount_sync(&self, r: &SyncRequest) -> Result<MountStateDto, ClientError> {
        self.send_json(Method::POST, "/devices/mount/sync", r).await
    }

    /// `POST /devices/mount/stop`.
    pub async fn mount_stop(&self) -> Result<MountStateDto, ClientError> {
        self.empty_json(Method::POST, "/devices/mount/stop").await
    }

    /// `POST /devices/mount/park`.
    pub async fn mount_park(&self) -> Result<Job, ClientError> {
        self.job_empty(Method::POST, "/devices/mount/park").await
    }

    /// `POST /devices/mount/unpark`.
    pub async fn mount_unpark(&self) -> Result<MountStateDto, ClientError> {
        self.empty_json(Method::POST, "/devices/mount/unpark").await
    }

    /// `POST /devices/mount/home`.
    pub async fn mount_home(&self) -> Result<Job, ClientError> {
        self.job_empty(Method::POST, "/devices/mount/home").await
    }

    /// `POST /devices/mount/flip`.
    pub async fn mount_flip(&self) -> Result<Job, ClientError> {
        self.job_empty(Method::POST, "/devices/mount/flip").await
    }

    /// `POST /devices/mount/park-position`: store the current position as park position.
    pub async fn mount_set_park_position(&self) -> Result<MountStateDto, ClientError> {
        self.empty_json(Method::POST, "/devices/mount/park-position")
            .await
    }

    /// `GET /devices/mount/tilt`: the measured tilt and its correction.
    pub async fn mount_tilt(&self) -> Result<MountTiltState, ClientError> {
        self.get_json("/devices/mount/tilt").await
    }

    /// `PUT /devices/mount/tilt`: correct the tilt or not.
    pub async fn set_mount_tilt(&self, r: &MountTiltUpdate) -> Result<MountTiltState, ClientError> {
        self.send_json(Method::PUT, "/devices/mount/tilt", r).await
    }

    /// `DELETE /devices/mount/tilt`: forget the measured tilt.
    pub async fn clear_mount_tilt(&self) -> Result<MountTiltState, ClientError> {
        self.empty_json(Method::DELETE, "/devices/mount/tilt").await
    }

    /// `PUT /devices/mount/tracking-offset`.
    pub async fn mount_tracking_offset(
        &self,
        r: &TrackingOffsetDto,
    ) -> Result<MountStateDto, ClientError> {
        self.send_json(Method::PUT, "/devices/mount/tracking-offset", r)
            .await
    }

    /// `PUT /devices/mount/tracking`.
    pub async fn mount_tracking(&self, r: &TrackingRequest) -> Result<MountStateDto, ClientError> {
        self.send_json(Method::PUT, "/devices/mount/tracking", r)
            .await
    }

    /// `POST /devices/mount/pulse`.
    pub async fn mount_pulse(&self, r: &PulseRequest) -> Result<MountStateDto, ClientError> {
        self.send_json(Method::POST, "/devices/mount/pulse", r)
            .await
    }

    // ---- focuser and filter wheel ----

    /// `POST /devices/focuser/move`.
    pub async fn focuser_move(&self, r: &FocuserMoveRequest) -> Result<Job, ClientError> {
        self.post_job("/devices/focuser/move", r, None).await
    }

    /// `POST /devices/focuser/halt`.
    pub async fn focuser_halt(&self) -> Result<FocuserStateDto, ClientError> {
        self.empty_json(Method::POST, "/devices/focuser/halt").await
    }

    /// `PUT /devices/focuser/temperature-compensation`.
    pub async fn focuser_temperature_compensation(
        &self,
        r: &TemperatureCompensationRequest,
    ) -> Result<FocuserStateDto, ClientError> {
        self.send_json(Method::PUT, "/devices/focuser/temperature-compensation", r)
            .await
    }

    /// `GET /devices/filter-wheel/filters`.
    pub async fn filter_wheel_filters(&self) -> Result<Vec<FilterDto>, ClientError> {
        self.get_json("/devices/filter-wheel/filters").await
    }

    /// `POST /devices/filter-wheel/select`.
    pub async fn filter_wheel_select(&self, r: &FilterSelectRequest) -> Result<Job, ClientError> {
        self.post_job("/devices/filter-wheel/select", r, None).await
    }

    // ---- rotator ----

    /// `GET /devices/rotator/state`.
    pub async fn rotator_state(&self) -> Result<RotatorStateDto, ClientError> {
        self.get_json("/devices/rotator/state").await
    }

    /// `POST /devices/rotator/move`.
    pub async fn rotator_move(&self, r: &AngleRequest) -> Result<Job, ClientError> {
        self.post_job("/devices/rotator/move", r, None).await
    }

    /// `POST /devices/rotator/move-mechanical`.
    pub async fn rotator_move_mechanical(&self, r: &AngleRequest) -> Result<Job, ClientError> {
        self.post_job("/devices/rotator/move-mechanical", r, None)
            .await
    }

    /// `POST /devices/rotator/sync`.
    pub async fn rotator_sync(&self, r: &AngleRequest) -> Result<RotatorStateDto, ClientError> {
        self.send_json(Method::POST, "/devices/rotator/sync", r)
            .await
    }

    /// `POST /devices/rotator/halt`.
    pub async fn rotator_halt(&self) -> Result<RotatorStateDto, ClientError> {
        self.empty_json(Method::POST, "/devices/rotator/halt").await
    }

    /// `PUT /devices/rotator/reverse`.
    pub async fn rotator_reverse(
        &self,
        r: &ReverseRequest,
    ) -> Result<RotatorStateDto, ClientError> {
        self.send_json(Method::PUT, "/devices/rotator/reverse", r)
            .await
    }

    // ---- dome ----

    /// `GET /devices/dome/state`.
    pub async fn dome_state(&self) -> Result<DomeStateDto, ClientError> {
        self.get_json("/devices/dome/state").await
    }

    /// `POST /devices/dome/slew`.
    pub async fn dome_slew(&self, r: &AzimuthRequest) -> Result<Job, ClientError> {
        self.post_job("/devices/dome/slew", r, None).await
    }

    /// `POST /devices/dome/sync`.
    pub async fn dome_sync(&self, r: &AzimuthRequest) -> Result<DomeStateDto, ClientError> {
        self.send_json(Method::POST, "/devices/dome/sync", r).await
    }

    /// `PUT /devices/dome/following`: keep the slit in front of the telescope.
    pub async fn dome_following(&self, enabled: bool) -> Result<DomeStateDto, ClientError> {
        self.send_json(
            Method::PUT,
            "/devices/dome/following",
            &ferrosky_proto::DomeFollowingRequest { enabled },
        )
        .await
    }

    /// `POST /devices/dome/stop`.
    pub async fn dome_stop(&self) -> Result<DomeStateDto, ClientError> {
        self.empty_json(Method::POST, "/devices/dome/stop").await
    }

    /// `POST /devices/dome/home`.
    pub async fn dome_home(&self) -> Result<Job, ClientError> {
        self.job_empty(Method::POST, "/devices/dome/home").await
    }

    /// `POST /devices/dome/park`.
    pub async fn dome_park(&self) -> Result<Job, ClientError> {
        self.job_empty(Method::POST, "/devices/dome/park").await
    }

    /// `POST /devices/dome/shutter/open`.
    pub async fn dome_shutter_open(&self) -> Result<Job, ClientError> {
        self.job_empty(Method::POST, "/devices/dome/shutter/open")
            .await
    }

    /// `POST /devices/dome/shutter/close`.
    pub async fn dome_shutter_close(&self) -> Result<Job, ClientError> {
        self.job_empty(Method::POST, "/devices/dome/shutter/close")
            .await
    }

    // ---- flat device, switch, weather, safety monitor ----

    /// `GET /devices/flat-device/state`.
    pub async fn flat_device_state(&self) -> Result<FlatDeviceStateDto, ClientError> {
        self.get_json("/devices/flat-device/state").await
    }

    /// `POST /devices/flat-device/cover/open`.
    pub async fn flat_cover_open(&self) -> Result<Job, ClientError> {
        self.job_empty(Method::POST, "/devices/flat-device/cover/open")
            .await
    }

    /// `POST /devices/flat-device/cover/close`.
    pub async fn flat_cover_close(&self) -> Result<Job, ClientError> {
        self.job_empty(Method::POST, "/devices/flat-device/cover/close")
            .await
    }

    /// `POST /devices/flat-device/cover/halt`.
    pub async fn flat_cover_halt(&self) -> Result<FlatDeviceStateDto, ClientError> {
        self.empty_json(Method::POST, "/devices/flat-device/cover/halt")
            .await
    }

    /// `PUT /devices/flat-device/light`.
    pub async fn flat_light(&self, r: &LightRequest) -> Result<FlatDeviceStateDto, ClientError> {
        self.send_json(Method::PUT, "/devices/flat-device/light", r)
            .await
    }

    /// `PUT /devices/flat-device/brightness`.
    pub async fn flat_brightness(
        &self,
        r: &BrightnessRequest,
    ) -> Result<FlatDeviceStateDto, ClientError> {
        self.send_json(Method::PUT, "/devices/flat-device/brightness", r)
            .await
    }

    /// `GET /devices/switch/state`.
    pub async fn switch_state(&self) -> Result<SwitchStateDto, ClientError> {
        self.get_json("/devices/switch/state").await
    }

    /// `PUT /devices/switch/channels/{id}`.
    pub async fn switch_channel(
        &self,
        id: impl std::fmt::Display,
        r: &SwitchValueRequest,
    ) -> Result<SwitchStateDto, ClientError> {
        let id = enc(&id.to_string());
        self.send_json(Method::PUT, &format!("/devices/switch/channels/{id}"), r)
            .await
    }

    /// `GET /devices/weather/state`.
    pub async fn weather_state(&self) -> Result<WeatherStateDto, ClientError> {
        self.get_json("/devices/weather/state").await
    }

    /// `GET /devices/safety-monitor/state`.
    pub async fn safety_monitor_state(&self) -> Result<SafetyMonitorStateDto, ClientError> {
        self.get_json("/devices/safety-monitor/state").await
    }

    // ---- imaging and images ----

    /// `GET /imaging`.
    pub async fn imaging_state(&self) -> Result<ImagingStateDto, ClientError> {
        self.get_json("/imaging").await
    }

    /// `GET /images`.
    pub async fn images(&self, q: &ImageListQuery) -> Result<Page<ImageSummary>, ClientError> {
        self.query_json("/images", q).await
    }

    /// `DELETE /images/{id}`, optionally deleting the saved file too.
    pub async fn delete_image(&self, id: Uuid, delete_file: bool) -> Result<(), ClientError> {
        self.unit(
            Method::DELETE,
            &format!("/images/{id}"),
            &[("deleteFile", delete_file)],
        )
        .await
    }

    /// `GET /images/{id}/stats`.
    pub async fn image_stats(
        &self,
        id: Uuid,
        bins: Option<u32>,
    ) -> Result<ImageStatisticsDto, ClientError> {
        self.query_json(&format!("/images/{id}/stats"), &[("bins", bins)])
            .await
    }

    /// `GET /images/{id}/stars`: the brightest stars (500 without a `limit`).
    pub async fn image_stars(
        &self,
        id: Uuid,
        limit: Option<u32>,
    ) -> Result<ImageStarsDto, ClientError> {
        self.query_json(&format!("/images/{id}/stars"), &[("limit", limit)])
            .await
    }

    /// `GET /images/{id}/tilt`: star size in nine zones and the tilt.
    pub async fn image_tilt(&self, id: Uuid) -> Result<ImageTiltDto, ClientError> {
        self.get_json(&format!("/images/{id}/tilt")).await
    }

    /// `GET /images/{id}/aberration`: JPEG with crops of the corners, sides and centre.
    pub async fn image_aberration(&self, id: Uuid) -> Result<Bytes, ClientError> {
        self.body_bytes(&format!("/images/{id}/aberration"), &())
            .await
    }

    /// `GET /images/{id}/thumbnail`: JPEG bytes.
    pub async fn image_thumbnail(&self, id: Uuid) -> Result<Bytes, ClientError> {
        self.body_bytes(&format!("/images/{id}/thumbnail"), &())
            .await
    }

    // ---- guider ----

    /// `GET /guider`: current guider state.
    pub async fn guider(&self) -> Result<GuiderStateDto, ClientError> {
        self.get_json("/guider").await
    }

    /// `GET /guider/state`: current guider state.
    pub async fn guider_state(&self) -> Result<GuiderStateDto, ClientError> {
        self.get_json("/guider/state").await
    }

    /// `POST /guider/connection`: select and connect a guider.
    pub async fn guider_connect(
        &self,
        request: &GuiderConnectionRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/guider/connection", request, wait).await
    }

    /// `DELETE /guider/connection`: disconnect the active guider.
    pub async fn guider_disconnect(&self) -> Result<(), ClientError> {
        self.unit(Method::DELETE, "/guider/connection", &()).await
    }

    /// `POST /guider/start`: start guiding and settle.
    pub async fn guider_start(
        &self,
        request: &GuiderStartRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/guider/start", request, wait).await
    }

    /// `POST /guider/loop`: loop exposures.
    pub async fn guider_loop(&self) -> Result<(), ClientError> {
        self.unit(Method::POST, "/guider/loop", &()).await
    }

    /// `POST /guider/stop`: stop guiding and looping.
    pub async fn guider_stop(&self) -> Result<(), ClientError> {
        self.unit(Method::POST, "/guider/stop", &()).await
    }

    /// `POST /guider/pause`: pause guiding.
    pub async fn guider_pause(&self) -> Result<(), ClientError> {
        self.unit(Method::POST, "/guider/pause", &()).await
    }

    /// `POST /guider/resume`: resume guiding.
    pub async fn guider_resume(&self) -> Result<(), ClientError> {
        self.unit(Method::POST, "/guider/resume", &()).await
    }

    /// `POST /guider/dither`: dither and settle.
    pub async fn guider_dither(
        &self,
        request: &DitherRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/guider/dither", request, wait).await
    }

    /// `POST /guider/settle`: wait for the guider to settle.
    pub async fn guider_settle(
        &self,
        request: &SettleRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/guider/settle", request, wait).await
    }

    /// `GET /guider/calibration`: read the current calibration.
    pub async fn guider_calibration(&self) -> Result<CalibrationDto, ClientError> {
        self.get_json("/guider/calibration").await
    }

    /// `DELETE /guider/calibration`: clear the current calibration.
    pub async fn guider_clear_calibration(&self) -> Result<(), ClientError> {
        self.unit(Method::DELETE, "/guider/calibration", &()).await
    }

    /// `GET /guider/lock-position`: read the current lock position, if any.
    pub async fn guider_lock_position(&self) -> Result<Option<GuidePointDto>, ClientError> {
        self.get_json("/guider/lock-position").await
    }

    /// `PUT /guider/lock-position`: set the lock position.
    pub async fn guider_set_lock_position(
        &self,
        request: &LockPositionRequest,
    ) -> Result<(), ClientError> {
        let rb = self
            .req(
                Method::PUT,
                "/guider/lock-position",
                Some(self.inner.timeout),
            )?
            .json(request);
        self.send(rb).await?;
        Ok(())
    }

    /// `POST /guider/star`: select a star by position, or select automatically.
    pub async fn guider_select_star(
        &self,
        request: &StarSelectRequest,
    ) -> Result<Option<StarSelectionDto>, ClientError> {
        // Star selection waits for one or more guide frames and image analysis.
        // Leave the short connect timeout and unrelated requests unchanged.
        let rb = self
            .req(
                Method::POST,
                "/guider/star",
                Some(self.inner.timeout + Duration::from_secs(60)),
            )?
            .json(request);
        Self::decode(self.send(rb).await?).await
    }

    /// `GET /guider/steps`: read guide steps after the requested cursor.
    pub async fn guider_steps(&self, query: &StepsQuery) -> Result<GuideStepsDto, ClientError> {
        self.query_json("/guider/steps", query).await
    }

    /// `GET /guider/history`: read recent guide steps and RMS.
    pub async fn guider_history(
        &self,
        query: &GuiderHistoryQuery,
    ) -> Result<GuiderHistoryDto, ClientError> {
        self.query_json("/guider/history", query).await
    }

    /// `GET /guider/frame`: read the latest guide-frame metadata.
    pub async fn guider_frame(&self) -> Result<GuideFrameDto, ClientError> {
        self.get_json("/guider/frame").await
    }

    /// `GET /guider/settings`: read the active guider's parameter descriptors.
    pub async fn guider_settings(&self) -> Result<GuiderSettingsDto, ClientError> {
        self.get_json("/guider/settings").await
    }

    /// `PATCH /guider/settings`: change guider parameters and read the updated descriptors.
    pub async fn guider_patch_settings(
        &self,
        request: &GuiderSettingsPatch,
    ) -> Result<GuiderSettingsDto, ClientError> {
        self.send_json(Method::PATCH, "/guider/settings", request)
            .await
    }

    /// `GET /guider/dark-library`: read the guider's dark-library status.
    pub async fn guider_dark_library(&self) -> Result<DarkLibraryDto, ClientError> {
        self.get_json("/guider/dark-library").await
    }

    /// `POST /guider/dark-library`: build the guider's dark library.
    pub async fn guider_build_dark_library(
        &self,
        request: &DarkLibraryRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/guider/dark-library", request, wait).await
    }

    /// `GET /guider/logs`: list guider log files.
    pub async fn guider_logs(&self) -> Result<Vec<GuideLogFileDto>, ClientError> {
        self.get_json("/guider/logs").await
    }

    // ---- guide log viewer (T79) ----

    /// `GET /guider/logs/{name}`: a parsed guide log (sessions, sections, statistics).
    pub async fn guider_log(&self, name: &str) -> Result<GuideLogDto, ClientError> {
        self.get_json(&format!("/guider/logs/{}", enc(name))).await
    }

    /// `GET /guider/logs/{name}/sessions/{n}`: rows and markers of one section, downsampled.
    pub async fn guider_log_samples(
        &self,
        name: &str,
        session: u32,
        query: &GuideLogSamplesQuery,
    ) -> Result<GuideLogSamplesDto, ClientError> {
        self.query_json(
            &format!("/guider/logs/{}/sessions/{session}", enc(name)),
            query,
        )
        .await
    }

    /// `GET /guider/logs/{name}/file`: the log file as written.
    pub async fn guider_log_file(&self, name: &str) -> Result<Bytes, ClientError> {
        self.body_bytes(&format!("/guider/logs/{}/file", enc(name)), &())
            .await
    }

    // ---- Guiding Coach (M7) ----

    /// `GET /guider/coach`: status of the running or last coach session.
    pub async fn guider_coach(&self) -> Result<CoachStatusDto, ClientError> {
        self.get_json("/guider/coach").await
    }

    /// `POST /guider/coach`: start a coach session (omitted options take the defaults).
    pub async fn guider_start_coach(
        &self,
        request: &CoachStartRequest,
    ) -> Result<CoachStartResultDto, ClientError> {
        self.send_json(Method::POST, "/guider/coach", request).await
    }

    /// `POST /guider/coach/skip`: skip the running coach step.
    pub async fn guider_coach_skip(&self) -> Result<CoachStatusDto, ClientError> {
        self.empty_json(Method::POST, "/guider/coach/skip").await
    }

    /// `POST /guider/coach/cancel`: cancel the coach session.
    pub async fn guider_coach_cancel(&self) -> Result<CoachStatusDto, ClientError> {
        self.empty_json(Method::POST, "/guider/coach/cancel").await
    }

    /// `POST /guider/coach/actions`: apply the setting changes of findings, hints or trials.
    pub async fn guider_coach_actions(
        &self,
        request: &CoachActionsRequest,
    ) -> Result<(), ClientError> {
        self.post_unit_json("/guider/coach/actions", request).await
    }

    /// `GET /guider/coach/history`: stored coach reports, newest first.
    pub async fn guider_coach_history(
        &self,
        query: &CoachHistoryQuery,
    ) -> Result<Vec<CoachReportDto>, ClientError> {
        self.query_json("/guider/coach/history", query).await
    }

    /// `GET /guider/coach/hints`: active live coaching hints.
    pub async fn guider_coach_hints(&self) -> Result<Vec<CoachFindingDto>, ClientError> {
        self.get_json("/guider/coach/hints").await
    }

    /// `DELETE /guider/coach/hints/{id}`: dismiss a live hint.
    pub async fn guider_dismiss_hint(&self, id: &str) -> Result<(), ClientError> {
        let path = format!("/guider/coach/hints/{}", enc(id));
        self.unit(Method::DELETE, &path, &()).await
    }

    // ---- incidents (M7) ----

    /// `GET /guider/incidents`: incidents and the recorder's storage budget.
    pub async fn guider_incidents(&self) -> Result<GuideIncidentListDto, ClientError> {
        self.get_json("/guider/incidents").await
    }

    /// `DELETE /guider/incidents`: delete every incident that is not kept.
    pub async fn guider_delete_incidents(&self) -> Result<GuideIncidentsDeletedDto, ClientError> {
        self.empty_json(Method::DELETE, "/guider/incidents").await
    }

    /// `POST /guider/incidents/mark`: record a manual incident with an optional note.
    pub async fn guider_mark_incident(
        &self,
        request: &GuideIncidentMarkRequest,
    ) -> Result<GuideIncidentMarkedDto, ClientError> {
        self.send_json(Method::POST, "/guider/incidents/mark", request)
            .await
    }

    /// `GET /guider/incidents/{id}`: one incident with its frames.
    pub async fn guider_incident(&self, id: &str) -> Result<GuideIncidentDto, ClientError> {
        self.get_json(&format!("/guider/incidents/{}", enc(id)))
            .await
    }

    /// `DELETE /guider/incidents/{id}`: delete an incident.
    pub async fn guider_delete_incident(&self, id: &str) -> Result<(), ClientError> {
        let path = format!("/guider/incidents/{}", enc(id));
        self.unit(Method::DELETE, &path, &()).await
    }

    /// `PUT /guider/incidents/{id}/kept`: keep an incident out of the budget rotation.
    pub async fn guider_set_incident_kept(&self, id: &str, kept: bool) -> Result<(), ClientError> {
        let path = format!("/guider/incidents/{}/kept", enc(id));
        let rb = self
            .req(Method::PUT, &path, Some(self.inner.timeout))?
            .json(&GuideIncidentKeptRequest { kept });
        self.send(rb).await?;
        Ok(())
    }

    /// `GET /guider/incidents/{id}/archive`: the incident as a zip archive.
    pub async fn guider_incident_archive(&self, id: &str) -> Result<Bytes, ClientError> {
        self.body_bytes(&format!("/guider/incidents/{}/archive", enc(id)), &())
            .await
    }

    /// `GET /guider/incidents/{id}/frames/{frame}/images/{kind}`: a context or key image as a
    /// 16-bit PNG with its geometry.
    pub async fn guider_incident_image(
        &self,
        id: &str,
        frame: i64,
        kind: GuideIncidentImageKind,
    ) -> Result<IncidentImage, ClientError> {
        let path = format!(
            "/guider/incidents/{}/frames/{frame}/images/{}",
            enc(id),
            kind.as_str()
        );
        let rb = self.req(Method::GET, &path, Some(self.inner.timeout))?;
        let response = self.send(rb).await?;
        let width = header_i32(&response, "x-width");
        let height = header_i32(&response, "x-height");
        let binning = header_i32(&response, "x-binning");
        let x0 = header_i32(&response, "x-x0");
        let y0 = header_i32(&response, "x-y0");
        Ok(IncidentImage {
            png: response.bytes().await?,
            width,
            height,
            binning,
            x0,
            y0,
        })
    }

    /// `GET /guider/incidents/{id}/frames/{frame}/crops`: the star crops of a frame.
    pub async fn guider_incident_crops(
        &self,
        id: &str,
        frame: i64,
    ) -> Result<Vec<GuideIncidentImageDto>, ClientError> {
        let path = format!("/guider/incidents/{}/frames/{frame}/crops", enc(id));
        self.get_json(&path).await
    }

    // ---- learning algorithms (M7) ----

    /// `GET /guider/algorithms`: what the learning guide algorithms know.
    pub async fn guider_algorithms(&self) -> Result<GuideAlgorithmsDto, ClientError> {
        self.get_json("/guider/algorithms").await
    }

    /// `DELETE /guider/periodic-error`: forget the periodic error learned for the mount.
    pub async fn guider_forget_periodic_error(&self) -> Result<(), ClientError> {
        self.unit(Method::DELETE, "/guider/periodic-error", &())
            .await
    }

    // ---- PHD2 ----

    /// `GET /phd2/connection`: read the PHD2 connection status.
    pub async fn phd2_connection(&self) -> Result<Phd2ConnectionDto, ClientError> {
        self.get_json("/phd2/connection").await
    }

    /// `POST /phd2/connection`: connect to PHD2.
    pub async fn phd2_connect(
        &self,
        request: &Phd2ConnectRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/phd2/connection", request, wait).await
    }

    /// `DELETE /phd2/connection`: disconnect and optionally shut down a managed PHD2 process.
    pub async fn phd2_disconnect(&self, shutdown: bool) -> Result<(), ClientError> {
        self.unit(
            Method::DELETE,
            "/phd2/connection",
            &[("shutdown", shutdown)],
        )
        .await
    }

    /// `GET /phd2/profiles`: list PHD2 profiles and the selected profile.
    pub async fn phd2_profiles(&self) -> Result<Phd2ProfilesDto, ClientError> {
        self.get_json("/phd2/profiles").await
    }

    /// `PUT /phd2/profiles/selected`: select a PHD2 profile.
    pub async fn phd2_select_profile(
        &self,
        request: &Phd2ProfileSelectRequest,
    ) -> Result<Phd2ProfilesDto, ClientError> {
        self.send_json(Method::PUT, "/phd2/profiles/selected", request)
            .await
    }

    /// `GET /phd2/equipment`: read the PHD2 equipment state.
    pub async fn phd2_equipment(&self) -> Result<Phd2EquipmentDto, ClientError> {
        self.get_json("/phd2/equipment").await
    }

    /// `PUT /phd2/equipment`: connect or disconnect the PHD2 equipment.
    pub async fn phd2_set_equipment(
        &self,
        request: &Phd2EquipmentRequest,
    ) -> Result<Phd2EquipmentDto, ClientError> {
        self.send_json(Method::PUT, "/phd2/equipment", request)
            .await
    }

    /// `GET /phd2/algo-params/{axis}`: read the selected axis's algorithm parameters.
    pub async fn phd2_algo_params(&self, axis: Phd2Axis) -> Result<Phd2AlgoParamsDto, ClientError> {
        self.get_json(phd2_axis_path(axis)).await
    }

    /// `PUT /phd2/algo-params/{axis}`: change one algorithm parameter.
    pub async fn phd2_set_algo_param(
        &self,
        axis: Phd2Axis,
        request: &Phd2AlgoParamSetRequest,
    ) -> Result<Phd2AlgoParamsDto, ClientError> {
        self.send_json(Method::PUT, phd2_axis_path(axis), request)
            .await
    }

    /// `GET /phd2/calibration`: read mount or adaptive optics calibration.
    pub async fn phd2_calibration(
        &self,
        query: &Phd2CalibrationQuery,
    ) -> Result<Phd2CalibrationDataDto, ClientError> {
        self.query_json("/phd2/calibration", query).await
    }

    /// `GET /phd2/star-image`: read the guide-star crop returned by PHD2.
    pub async fn phd2_star_image(
        &self,
        query: &Phd2StarImageQuery,
    ) -> Result<Phd2StarImageDto, ClientError> {
        self.query_json("/phd2/star-image", query).await
    }

    /// `POST /phd2/rpc`: send a PHD2 JSON-RPC request through the daemon.
    pub async fn phd2_rpc(&self, request: &Phd2RpcRequest) -> Result<Phd2RpcResponse, ClientError> {
        self.send_json(Method::POST, "/phd2/rpc", request).await
    }

    // ---- polar alignment ----

    /// `POST /polar-alignment/sessions`: start an alignment session.
    pub async fn start_polar_session(
        &self,
        request: &PolarStartRequest,
    ) -> Result<PolarSessionDto, ClientError> {
        self.send_json(Method::POST, "/polar-alignment/sessions", request)
            .await
    }

    /// `GET /polar-alignment/sessions/active`: the session that runs or is paused.
    pub async fn active_polar_session(&self) -> Result<PolarSessionDto, ClientError> {
        self.get_json("/polar-alignment/sessions/active").await
    }

    /// `GET /polar-alignment/sessions/{id}`: read the current session.
    pub async fn polar_session(&self, id: Uuid) -> Result<PolarSessionDto, ClientError> {
        self.get_json(&format!("/polar-alignment/sessions/{id}"))
            .await
    }

    /// `POST /polar-alignment/sessions/{id}/pause`: pause acquisition.
    pub async fn pause_polar_session(&self, id: Uuid) -> Result<(), ClientError> {
        self.unit(
            Method::POST,
            &format!("/polar-alignment/sessions/{id}/pause"),
            &(),
        )
        .await
    }

    /// `POST /polar-alignment/sessions/{id}/resume`: resume acquisition.
    pub async fn resume_polar_session(&self, id: Uuid) -> Result<(), ClientError> {
        self.unit(
            Method::POST,
            &format!("/polar-alignment/sessions/{id}/resume"),
            &(),
        )
        .await
    }

    /// `POST /polar-alignment/sessions/{id}/reference-star`: select on the latest image.
    pub async fn select_polar_reference_star(
        &self,
        id: Uuid,
        request: &PolarReferenceStarRequest,
    ) -> Result<(), ClientError> {
        self.post_unit_json(
            &format!("/polar-alignment/sessions/{id}/reference-star"),
            request,
        )
        .await
    }

    /// `DELETE /polar-alignment/sessions/{id}`: stop an alignment session.
    pub async fn stop_polar_session(&self, id: Uuid) -> Result<(), ClientError> {
        self.unit(
            Method::DELETE,
            &format!("/polar-alignment/sessions/{id}"),
            &(),
        )
        .await
    }

    /// `GET /polar-alignment/adjuster`: configuration and state of the motorized adjuster.
    pub async fn polar_adjuster(&self) -> Result<PolarAdjusterDto, ClientError> {
        self.get_json("/polar-alignment/adjuster").await
    }

    /// `PUT /polar-alignment/adjuster`: choose the adjuster and its settings.
    pub async fn configure_polar_adjuster(
        &self,
        request: &PolarAdjusterConfigRequest,
    ) -> Result<PolarAdjusterDto, ClientError> {
        self.send_json(Method::PUT, "/polar-alignment/adjuster", request)
            .await
    }

    /// `POST /polar-alignment/adjuster/connect`: open the configured adjuster.
    pub async fn connect_polar_adjuster(&self, wait: Option<Duration>) -> Result<Job, ClientError> {
        self.post_job("/polar-alignment/adjuster/connect", &(), wait)
            .await
    }

    /// `POST /polar-alignment/adjuster/disconnect`: stop the axes and close the connection.
    pub async fn disconnect_polar_adjuster(&self) -> Result<PolarAdjusterDto, ClientError> {
        self.send_json(Method::POST, "/polar-alignment/adjuster/disconnect", &())
            .await
    }

    /// `POST /polar-alignment/adjuster/move`: move one axis by hand.
    pub async fn move_polar_adjuster(
        &self,
        request: &PolarAdjusterMoveRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/polar-alignment/adjuster/move", request, wait)
            .await
    }

    /// `POST /polar-alignment/adjuster/stop`: stop both axes and wait until they rest.
    pub async fn stop_polar_adjuster(&self) -> Result<PolarAdjusterDto, ClientError> {
        self.send_json(Method::POST, "/polar-alignment/adjuster/stop", &())
            .await
    }

    /// `POST /polar-alignment/adjuster/home`: store the present position as home.
    pub async fn set_polar_adjuster_home(&self) -> Result<PolarAdjusterDto, ClientError> {
        self.send_json(Method::POST, "/polar-alignment/adjuster/home", &())
            .await
    }

    /// `POST /polar-alignment/adjuster/home/go`: return to the stored home position.
    pub async fn home_polar_adjuster(&self, wait: Option<Duration>) -> Result<Job, ClientError> {
        self.post_job("/polar-alignment/adjuster/home/go", &(), wait)
            .await
    }

    /// `DELETE /polar-alignment/adjuster/controller`: say goodbye as that program.
    pub async fn dismiss_polar_controller(&self) -> Result<(), ClientError> {
        self.unit(Method::DELETE, "/polar-alignment/adjuster/controller", &())
            .await
    }

    /// `PUT /polar-alignment/adjuster/controller`: announce a program that moves the axes, and
    /// show that it is alive.
    pub async fn announce_polar_controller(
        &self,
        request: &PolarControllerRequest,
    ) -> Result<PolarControllerOrders, ClientError> {
        self.send_json(Method::PUT, "/polar-alignment/adjuster/controller", request)
            .await
    }

    /// `POST /polar-alignment/adjuster/controller/answer`: answer the open request.
    pub async fn answer_polar_controller(
        &self,
        answer: &PolarControllerAnswer,
    ) -> Result<PolarControllerOrders, ClientError> {
        let path = "/polar-alignment/adjuster/controller/answer";
        self.send_json(Method::POST, path, answer).await
    }

    /// `POST /polar-alignment/adjuster/calibrate`: let the controller measure its axes.
    pub async fn calibrate_polar_adjuster(
        &self,
        request: &PolarAdjusterCalibrateRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/polar-alignment/adjuster/calibrate", request, wait)
            .await
    }

    // ---- plate solving and observatory ----

    /// `POST /platesolve/solve` with a full request.
    pub async fn plate_solve_request(
        &self,
        r: &PlateSolveRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/platesolve/solve", r, wait).await
    }

    /// `POST /platesolve/solve/capture`: capture and solve.
    pub async fn plate_solve_capture(
        &self,
        r: &CaptureSolveRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/platesolve/solve/capture", r, wait).await
    }

    /// `POST /platesolve/solve/file`: solve a file below a file root.
    pub async fn plate_solve_file(
        &self,
        r: &FileSolveRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/platesolve/solve/file", r, wait).await
    }

    /// `POST /observatory/center`: slew, solve and re-centre.
    pub async fn observatory_center(
        &self,
        r: &CenterRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/observatory/center", r, wait).await
    }

    /// `POST /observatory/center-and-rotate`.
    pub async fn observatory_center_and_rotate(
        &self,
        r: &CenterRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/observatory/center-and-rotate", r, wait)
            .await
    }

    /// `POST /observatory/open`: open the dome and the flat cover, unpark the mount, track and let the
    /// dome follow. The job result is an `ObservatoryResult`.
    pub async fn observatory_open(
        &self,
        r: &ferrosky_proto::OpenObservatoryRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/observatory/open", r, wait).await
    }

    /// `POST /observatory/stop`: stop the sequence, cancel every job, abort exposures and halt
    /// all motion. The job result is an `ObservatoryResult`.
    pub async fn observatory_stop(&self, wait: Option<Duration>) -> Result<Job, ClientError> {
        self.post_job("/observatory/stop", &serde_json::json!({}), wait)
            .await
    }

    /// `POST /observatory/secure`: stop everything, park the mount, close and park the dome,
    /// close the flat cover and optionally warm the camera. The job result is an
    /// `ObservatoryResult`.
    pub async fn observatory_secure(
        &self,
        r: &ferrosky_proto::SecureObservatoryRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/observatory/secure", r, wait).await
    }

    /// `POST /observatory/mount-tilt`: measure how the base of an alt-azimuth mount leans.
    pub async fn observatory_mount_tilt(
        &self,
        r: &MountTiltRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/observatory/mount-tilt", r, wait).await
    }

    /// `POST /observatory/solve-and-sync`.
    pub async fn observatory_solve_and_sync(
        &self,
        r: &CaptureSolveRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/observatory/solve-and-sync", r, wait).await
    }

    // ---- files ----

    /// `GET /files`: configured roots.
    pub async fn file_roots(&self) -> Result<FileRoots, ClientError> {
        self.get_json("/files").await
    }

    /// `GET /files/{root}/list`.
    pub async fn file_list(
        &self,
        root: &str,
        path: Option<&str>,
        after: Option<&str>,
        limit: Option<u32>,
    ) -> Result<FileList, ClientError> {
        let rb = self
            .req(
                Method::GET,
                &format!("/files/{}/list", enc(root)),
                Some(self.inner.timeout),
            )?
            .query(&[
                ("path", path.map(str::to_owned)),
                ("after", after.map(str::to_owned)),
                ("limit", limit.map(|v| v.to_string())),
            ]);
        Self::decode(self.send(rb).await?).await
    }

    /// `GET /files/{root}/stat`.
    pub async fn file_stat(&self, root: &str, path: &str) -> Result<FileEntry, ClientError> {
        self.query_json(&format!("/files/{}/stat", enc(root)), &[("path", path)])
            .await
    }

    /// `GET /files/{root}/header`: FITS or XISF header cards.
    pub async fn file_header(
        &self,
        root: &str,
        path: &str,
    ) -> Result<Vec<FileHeaderCard>, ClientError> {
        self.query_json(&format!("/files/{}/header", enc(root)), &[("path", path)])
            .await
    }

    /// `GET /files/{root}/download`: whole file in memory.
    pub async fn file_download(&self, root: &str, path: &str) -> Result<Bytes, ClientError> {
        self.body_bytes(&format!("/files/{}/download", enc(root)), &[("path", path)])
            .await
    }

    /// `GET /files/{root}/preview`: stretched JPEG bytes.
    pub async fn file_preview(&self, root: &str, path: &str) -> Result<Bytes, ClientError> {
        self.body_bytes(&format!("/files/{}/preview", enc(root)), &[("path", path)])
            .await
    }

    /// `PUT /files/{root}/upload`.
    pub async fn file_upload(
        &self,
        root: &str,
        path: &str,
        data: Bytes,
    ) -> Result<(), ClientError> {
        let rb = self
            .req(
                Method::PUT,
                &format!("/files/{}/upload", enc(root)),
                Some(self.inner.timeout),
            )?
            .query(&[("path", path)])
            .header("Content-Type", "application/octet-stream")
            .body(data);
        self.send(rb).await?;
        Ok(())
    }

    /// `DELETE /files/{root}/entry`.
    pub async fn file_delete(&self, root: &str, path: &str) -> Result<(), ClientError> {
        self.unit(
            Method::DELETE,
            &format!("/files/{}/entry", enc(root)),
            &[("path", path)],
        )
        .await
    }

    /// `POST /files/{root}/mkdir`.
    pub async fn file_mkdir(&self, root: &str, path: &str) -> Result<(), ClientError> {
        self.post_unit_json(
            &format!("/files/{}/mkdir", enc(root)),
            &FilePathRequest {
                path: path.to_owned(),
            },
        )
        .await
    }

    /// `POST /files/{root}/rename`.
    pub async fn file_rename(&self, root: &str, r: &FileRenameRequest) -> Result<(), ClientError> {
        self.post_unit_json(&format!("/files/{}/rename", enc(root)), r)
            .await
    }

    // ---- catalogue, targets, night, solar system, INDI ----

    /// `GET /catalog/packs`.
    pub async fn catalog_packs(&self) -> Result<Vec<CatalogPackDto>, ClientError> {
        self.get_json("/catalog/packs").await
    }

    /// `GET /catalog/search`: name and alias search.
    pub async fn catalog_search(
        &self,
        q: &CatalogQuery,
    ) -> Result<Vec<CatalogObjectDto>, ClientError> {
        self.query_json("/catalog/search", q).await
    }

    /// `GET /catalog/query`: structured filters.
    pub async fn catalog_query(
        &self,
        q: &CatalogQuery,
    ) -> Result<Vec<CatalogObjectDto>, ClientError> {
        self.query_json("/catalog/query", q).await
    }

    /// `GET /catalog/objects/{id}`.
    pub async fn catalog_object(&self, id: &str) -> Result<CatalogObjectDto, ClientError> {
        self.get_json(&format!("/catalog/objects/{}", enc(id)))
            .await
    }

    /// `GET /catalog/objects/{id}/visibility`; `at` is an RFC 3339 instant.
    pub async fn catalog_visibility(
        &self,
        id: &str,
        at: Option<&str>,
    ) -> Result<CatalogVisibility, ClientError> {
        self.query_json(
            &format!("/catalog/objects/{}/visibility", enc(id)),
            &[("at", at)],
        )
        .await
    }

    /// `GET /sky/visibility`: the forecast of any J2000 position in degrees.
    pub async fn point_visibility(
        &self,
        query: &PointVisibilityQuery,
    ) -> Result<CatalogVisibility, ClientError> {
        self.query_json("/sky/visibility", query).await
    }

    /// `GET /catalog/export/{layer}`.
    pub async fn catalog_export(&self, layer: &str) -> Result<Value, ClientError> {
        self.get_json(&format!("/catalog/export/{}", enc(layer)))
            .await
    }

    /// `GET /targets`.
    pub async fn targets(&self) -> Result<Vec<TargetFavorite>, ClientError> {
        self.get_json("/targets").await
    }

    /// `POST /targets`.
    pub async fn create_target(
        &self,
        r: &TargetFavoriteRequest,
    ) -> Result<TargetFavorite, ClientError> {
        self.send_json(Method::POST, "/targets", r).await
    }

    /// `GET /targets/{id}`.
    pub async fn target(&self, id: Uuid) -> Result<TargetFavorite, ClientError> {
        self.get_json(&format!("/targets/{id}")).await
    }

    /// `PUT /targets/{id}`.
    pub async fn update_target(
        &self,
        id: Uuid,
        r: &TargetFavoriteRequest,
    ) -> Result<TargetFavorite, ClientError> {
        self.send_json(Method::PUT, &format!("/targets/{id}"), r)
            .await
    }

    /// `DELETE /targets/{id}`.
    pub async fn delete_target(&self, id: Uuid) -> Result<(), ClientError> {
        self.unit(Method::DELETE, &format!("/targets/{id}"), &())
            .await
    }

    /// `GET /night`; `at` is an RFC 3339 instant.
    pub async fn night(&self, at: Option<&str>) -> Result<NightForecast, ClientError> {
        self.query_json("/night", &[("at", at)]).await
    }

    /// `GET /solar-system/bodies`.
    pub async fn solar_system_bodies(
        &self,
        at: Option<&str>,
    ) -> Result<SolarSystemBodiesDto, ClientError> {
        self.query_json("/solar-system/bodies", &[("at", at)]).await
    }

    /// `GET /solar-system/comets` from the installed catalogue packs.
    pub async fn solar_system_comets(
        &self,
        q: &CometQuery,
    ) -> Result<CometPositionsDto, ClientError> {
        self.query_json("/solar-system/comets", q).await
    }

    /// `POST /solar-system/comets`: positions for caller-supplied orbital elements.
    pub async fn calculate_comets(
        &self,
        r: &CometEphemerisRequest,
    ) -> Result<CometPositionsDto, ClientError> {
        self.send_json(Method::POST, "/solar-system/comets", r)
            .await
    }

    /// `GET /indi/properties`.
    pub async fn indi_properties(
        &self,
        device: Option<&str>,
    ) -> Result<Page<IndiVectorDto>, ClientError> {
        self.query_json("/indi/properties", &[("device", device)])
            .await
    }

    /// `GET /indi/drivers`, the local INDI driver catalogue.
    pub async fn indi_drivers(&self) -> Result<Page<IndiDriverDto>, ClientError> {
        self.get_json("/indi/drivers").await
    }

    /// `GET /indi/server`, saved settings and live control session state.
    pub async fn indi_server(&self) -> Result<IndiServerDto, ClientError> {
        self.get_json("/indi/server").await
    }

    /// `PUT /indi/server`, save the active profile's INDI settings.
    pub async fn configure_indi_server(
        &self,
        settings: &IndiServerConfigDto,
    ) -> Result<IndiServerDto, ClientError> {
        self.send_json(Method::PUT, "/indi/server", settings).await
    }

    /// `POST /indi/server/start`.
    pub async fn start_indi_server(&self) -> Result<IndiServerDto, ClientError> {
        self.indi_server_action("/indi/server/start").await
    }

    /// `POST /indi/server/stop`.
    pub async fn stop_indi_server(&self) -> Result<IndiServerDto, ClientError> {
        self.indi_server_action("/indi/server/stop").await
    }

    /// `POST /indi/server/restart`.
    pub async fn restart_indi_server(&self) -> Result<IndiServerDto, ClientError> {
        self.indi_server_action("/indi/server/restart").await
    }

    async fn indi_server_action(&self, path: &str) -> Result<IndiServerDto, ClientError> {
        let timeout = self.inner.timeout.max(Duration::from_secs(65));
        let request = self.req(Method::POST, path, Some(timeout))?;
        Self::decode(self.send(request).await?).await
    }
}
