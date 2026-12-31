// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! OpenAPI 3.1 and AsyncAPI 3.0 documents plus the docs UI router.
//!
//! Paths in handler annotations are relative to the server URL `/api/v1`. Annotate with
//! `security(("bearer" = ["control"]))` (or `security(())` for public routes); [`openapi_with`]
//! derives the `x-ferrosky-scope` extension from it.

use axum::Router;
use axum::body::Bytes;
use axum::http::header;
use axum::response::{Html, IntoResponse};
use axum::routing::get;
use ferrosky_proto::{TOPICS, TopicClass};
use serde_json::{Value, json};
use std::sync::{Arc, LazyLock};
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::openapi::{Content, OpenApi, Ref, response::ResponseBuilder};
use utoipa::{Modify, OpenApi as _, PartialSchema as _};

/// Name of the bearer security scheme.
pub const BEARER: &str = "bearer";

struct Common;

impl Modify for Common {
    fn modify(&self, openapi: &mut OpenApi) {
        openapi.info.license = Some(
            utoipa::openapi::LicenseBuilder::new()
                .name("MPL-2.0")
                .build(),
        );
        if let Some(c) = openapi.components.as_mut() {
            c.schemas
                .insert("Timestamp".into(), ferrosky_proto::Timestamp::schema());
            c.schemas
                .insert("AnyJson".into(), ferrosky_proto::AnyJson::schema());
            c.add_security_scheme(
                BEARER,
                SecurityScheme::Http(
                    HttpBuilder::new()
                        .scheme(HttpAuthScheme::Bearer)
                        .description(Some(
                            "Token from `ferrosky token create`; loopback may be trusted",
                        ))
                        .build(),
                ),
            );
        }
    }
}

/// Base document: info, security scheme and every proto schema. Handler paths are
/// merged in by [`openapi_with`].
#[derive(utoipa::OpenApi)]
#[openapi(
    info(
        title = "Ferrosky API",
        description = "Ferrosky astrophotography daemon. Errors are RFC 9457 problem documents.",
        version = "1.0.0"
    ),
    servers((url = "/api/v1")),
    modifiers(&Common),
    components(schemas(
    ferrosky_profile::SecretStatus,
    ferrosky_proto::Coordinates,
    ferrosky_proto::EpochDto,
    ferrosky_proto::AltAzDto,
    ferrosky_proto::PageQuery,
    ferrosky_proto::Scope,
    ferrosky_proto::Problem,
    ferrosky_proto::ProblemCode,
    ferrosky_proto::ValidationErrorItem,
    ferrosky_sequencer::runtime::SequenceRunEvent,
    ferrosky_sequencer::runtime::SequenceChangedEvent,
    ferrosky_sequencer::runtime::SequenceNodeEvent,
    ferrosky_autofocus::run::FocusFitEvent,
    ferrosky_autofocus::run::FocusPointEvent,
    ferrosky_autofocus::run::FocusStep,
    ferrosky_autofocus::run::StepStar,
    ferrosky_autofocus::run::StepPreviewInfo,
    ferrosky_autofocus::fit::FitCurve,
    ferrosky_proto::FlatFrameEvent,
    ferrosky_proto::coord::CoordRequestDto,
    ferrosky_proto::coord::CoordPhaseEvent,
    ferrosky_proto::coord::CoordNotificationEvent,
    ferrosky_proto::coord::CoordHoldEvent,
    ferrosky_proto::coord::CoordPeerEvent,
    ferrosky_scheduler::wire::SchedulerDecisionEvent,
    ferrosky_scheduler::wire::SchedulerVisitEvent,
    ferrosky_scheduler::wire::SchedulerProgressEvent,
    ferrosky_scheduler::wire::SchedulerFrameEvent,
    ferrosky_scheduler::wire::SchedulerProjectEvent,
    ferrosky_proto::NotificationDelivery,
    ferrosky_proto::ReportSummary,
    ferrosky_proto::GnssStateDto,
    ferrosky_proto::GnssFixDto,
    ferrosky_proto::GnssStateDto,
    ferrosky_proto::LivestackFrameEvent,
    ferrosky_proto::LivestackStackEvent,
    ferrosky_proto::PluginStateEvent,
    ferrosky_proto::PluginRunState,
    ferrosky_proto::PluginLogEvent,
    ferrosky_proto::PluginLogStream,
    ferrosky_proto::Job,
    ferrosky_proto::JobState,
    ferrosky_proto::JobProgress,
    ferrosky_proto::JobListQuery,
    ferrosky_proto::DeviceKindDto,
    ferrosky_proto::DeviceDescriptorDto,
    ferrosky_proto::DeviceClaimOwnerDto,
    ferrosky_proto::DeviceSummaryDto,
    ferrosky_proto::DevicesSummaryDto,
    ferrosky_proto::DevicePropertyDto,
    ferrosky_proto::PropertyTypeDto,
    ferrosky_proto::ConnectRequest,
    ferrosky_proto::DeviceStateDto<ferrosky_proto::CameraCapabilitiesDto, ferrosky_proto::CameraStatusDto>,
    ferrosky_proto::DeviceStateDto<ferrosky_proto::MountCapabilitiesDto, ferrosky_proto::MountStatusDto>,
    ferrosky_proto::DeviceStateDto<ferrosky_proto::FocuserCapabilitiesDto, ferrosky_proto::FocuserStatusDto>,
    ferrosky_proto::DeviceStateDto<ferrosky_proto::FilterWheelCapabilitiesDto, ferrosky_proto::FilterWheelStatusDto>,
    ferrosky_proto::NumericCapsDto,
    ferrosky_proto::CameraCapabilitiesDto,
    ferrosky_proto::CameraStateKind,
    ferrosky_proto::TemperatureRampDto,
    ferrosky_proto::ExposureInfoDto,
    ferrosky_proto::CameraStatusDto,
    ferrosky_proto::CameraConfigPatch,
    ferrosky_proto::CoolingRequest,
    ferrosky_proto::WarmingRequest,
    ferrosky_proto::PierSideDto,
    ferrosky_proto::TrackingModeDto,
    ferrosky_proto::TrackingOffsetDto,
    ferrosky_proto::AlignmentModeDto,
    ferrosky_proto::SiteDto,
    ferrosky_proto::AxisRateDto,
    ferrosky_proto::MountCapabilitiesDto,
    ferrosky_proto::MountStatusDto,
    ferrosky_proto::SlewRequest,
    ferrosky_proto::SyncRequest,
    ferrosky_proto::TrackingRequest,
    ferrosky_proto::PulseDirectionDto,
    ferrosky_proto::PulseRequest,
    ferrosky_proto::FocuserCapabilitiesDto,
    ferrosky_proto::FocuserStatusDto,
    ferrosky_proto::FocuserMoveRequest,
    ferrosky_proto::TemperatureCompensationRequest,
    ferrosky_proto::FilterWheelCapabilitiesDto,
    ferrosky_proto::FilterWheelStatusDto,
    ferrosky_proto::FilterSelectRequest,
    ferrosky_proto::FilterDto,
    ferrosky_proto::FilterPositionDto,
    ferrosky_proto::SaveQueueDto,
    ferrosky_proto::ImagingStateDto,
    ferrosky_proto::CaptureCamera,
    ferrosky_proto::FrameTypeDto,
    ferrosky_proto::SubframeDto,
    ferrosky_proto::CaptureRequest,
    ferrosky_proto::CaptureResult,
    ferrosky_proto::LiveViewRequest,
    ferrosky_proto::LiveViewFrameEvent,
    ferrosky_proto::PlateSolveRequest,
    ferrosky_proto::CaptureSolveRequest,
    ferrosky_proto::FileSolveRequest,
    ferrosky_proto::CenterRequest,
    ferrosky_proto::PlateSolveEvent,
    ferrosky_proto::PlateSolveResult,
    ferrosky_proto::PlateSolver,
    ferrosky_proto::PlateParity,
    ferrosky_proto::PlateSolverStatus,
    ferrosky_proto::SolverInfo,
    ferrosky_proto::SolverRuntime,
    ferrosky_proto::SolverState,
    ferrosky_proto::SolverPackageId,
    ferrosky_proto::SolverInstallPhase,
    ferrosky_proto::InstalledSolverPackage,
    ferrosky_proto::SolverPackage,
    ferrosky_proto::SolverDataLicence,
    ferrosky_proto::SolverInstallRequest,
    ferrosky_proto::SolverInstallProgress,
    ferrosky_proto::ImageStatsDto,
    ferrosky_proto::ImageSummary,
    ferrosky_proto::ImageMountMetaDto,
    ferrosky_proto::ImageExposureMetaDto,
    ferrosky_proto::ImageMetadataDto,
    ferrosky_proto::ImageFileDto,
    ferrosky_proto::Image,
    ferrosky_proto::HistogramDto,
    ferrosky_proto::ImageStatisticsDto,
    ferrosky_proto::ImageStarDto,
    ferrosky_proto::ImageStarsDto,
    ferrosky_proto::FieldPlaceDto,
    ferrosky_proto::TiltLevelDto,
    ferrosky_proto::TiltDto,
    ferrosky_proto::FieldZoneDto,
    ferrosky_proto::ImageTiltDto,
    ferrosky_proto::PreviewQuery,
    ferrosky_proto::ImageListQuery,
    ferrosky_proto::FileRoots,
    ferrosky_proto::FileEntry,
    ferrosky_proto::FileList,
    ferrosky_proto::FilePathRequest,
    ferrosky_proto::FileRenameRequest,
    ferrosky_proto::FileHeaderCard,
    ferrosky_proto::InstanceRole,
    ferrosky_proto::InstanceInfo,
    ferrosky_proto::BuildInfo,
    ferrosky_proto::SystemInfo,
    ferrosky_proto::HealthDto,
    ferrosky_proto::SystemTimeDto,
    ferrosky_proto::LogLevelDto,
    ferrosky_proto::LogEntryDto,
    ferrosky_proto::LogQuery,
    ferrosky_proto::ProfileSummary,
    ferrosky_proto::ProfileDto,
    ferrosky_proto::ProfileCreateRequest,
    ferrosky_proto::ProfilePatch,
    ferrosky_proto::ActivateRequest,
    ferrosky_proto::PromptState,
    ferrosky_proto::PromptDto,
    ferrosky_proto::PromptAnswer,
    ferrosky_proto::TopicClass,
    ferrosky_proto::EventFrame,
    ferrosky_proto::EventsResponse,
    ferrosky_proto::EmptyEvent,
    ferrosky_proto::IdEvent,
    ferrosky_proto::DeviceConnectedEvent,
    ferrosky_proto::DisconnectReason,
    ferrosky_proto::DeviceDisconnectedEvent,
    ferrosky_proto::DeviceFaultedEvent,
    ferrosky_proto::DeviceStateEvent,
    ferrosky_proto::DeviceAvailableChangedEvent,
    ferrosky_proto::JobProgressEvent,
    ferrosky_proto::ImageSaveFailedEvent,
    ferrosky_proto::SequenceWarningEvent,
    ferrosky_proto::SequenceWarningKind,
    ferrosky_proto::ImageDeletedEvent,
    ferrosky_proto::MountSlewStartedEvent,
    ferrosky_proto::MountSlewFinishedEvent,
    ferrosky_proto::MountTrackingChangedEvent,
    ferrosky_proto::FilterWheelChangedEvent,
    ferrosky_proto::FocuserMovedEvent,
    ferrosky_proto::SettingsChangedEvent,
    ferrosky_proto::GuiderSourceDto,
    ferrosky_proto::GuiderStateKind,
    ferrosky_proto::GuidePointDto,
    ferrosky_proto::GuideStarDto,
    ferrosky_proto::GuideRmsDto,
    ferrosky_proto::SettleProgressDto,
    ferrosky_proto::SettleResultDto,
    ferrosky_proto::GuiderAlertSeverity,
    ferrosky_proto::GuiderAlertDto,
    ferrosky_proto::GuideStarLostDto,
    ferrosky_proto::GuideTimingDto,
    ferrosky_proto::GuiderStateDto,
    ferrosky_proto::GuideStepDto,
    ferrosky_proto::GuideStepTimingDto,
    ferrosky_proto::GuidePulseTimingDto,
    ferrosky_proto::SettlePhase,
    ferrosky_proto::GuiderSettleEvent,
    ferrosky_proto::GuideFrameDto,
    ferrosky_proto::CoachStatusDto,
    ferrosky_proto::CoachFindingDto,
    ferrosky_proto::GuideIncidentEventDto,
    ferrosky_proto::GuideIncidentActionDto,
    ferrosky_proto::GuideIncidentImageKind,
    ferrosky_proto::GuiderNoteDto,
    ferrosky_proto::SubscribeMsg,
    ferrosky_proto::UnsubscribeMsg,
    ferrosky_proto::PingMsg,
    ferrosky_proto::MountJogMsg,
    ferrosky_proto::ClientMsg,
    ferrosky_proto::HelloMsg,
    ferrosky_proto::SubscribedMsg,
    ferrosky_proto::GapMsg,
    ferrosky_proto::PongMsg,
    ferrosky_proto::ErrorMsg,
    ferrosky_proto::ResultMsg,
    ferrosky_proto::ServerControl,
    ferrosky_proto::Page<ferrosky_proto::Job>,
    ferrosky_proto::Page<ferrosky_proto::ImageSummary>,
    ferrosky_proto::Page<ferrosky_proto::ProfileSummary>,
    ferrosky_proto::Page<ferrosky_proto::DeviceDescriptorDto>,
    ferrosky_proto::Page<ferrosky_proto::DevicePropertyDto>,
    ferrosky_proto::Page<ferrosky_proto::LogEntryDto>,
    ferrosky_proto::Page<ferrosky_proto::PromptDto>,
    ferrosky_proto::Page<ferrosky_proto::FilterDto>
    ))
)]
pub struct ApiDoc;

/// The OpenAPI 3.1 document of the complete daemon API.
#[must_use]
pub fn openapi() -> OpenApi {
    openapi_with(crate::routes::documents())
}

/// Base document merged with the path documents of the route modules
/// (`ApiDoc`-style `#[derive(OpenApi)]` types listing their `#[utoipa::path]` handlers).
/// Fills `x-ferrosky-scope` on every operation from its bearer security requirement.
#[must_use]
pub fn openapi_with(parts: impl IntoIterator<Item = OpenApi>) -> OpenApi {
    let mut doc = ApiDoc::openapi();
    for p in parts {
        doc.merge(p);
    }
    for path in doc.paths.paths.values_mut() {
        let operations = [
            &mut path.get,
            &mut path.put,
            &mut path.post,
            &mut path.delete,
            &mut path.options,
            &mut path.head,
            &mut path.patch,
            &mut path.trace,
        ];
        for operation in operations.into_iter().flatten() {
            let security = serde_json::to_value(&operation.security).unwrap_or_default();
            if let Some(scope) = security
                .as_array()
                .and_then(|requirements| requirements.iter().find_map(|r| r.get(BEARER)))
                .and_then(|scopes| scopes.get(0))
            {
                operation
                    .extensions
                    .get_or_insert_with(Default::default)
                    .insert("x-ferrosky-scope".into(), scope.clone());
            }
            operation
                .responses
                .responses
                .entry("default".into())
                .or_insert_with(|| {
                    ResponseBuilder::new()
                        .description("Request failed")
                        .content(
                            crate::problem::PROBLEM_JSON,
                            Content::new(Some(Ref::from_schema_name("Problem"))),
                        )
                        .build()
                        .into()
                });
        }
    }
    doc
}

/// Problems of the route table versus a document: every route needs an operation, an
/// `operationId`, a scope that matches (`x-ferrosky-scope`) and a problem response for 4xx/5xx.
/// Returns human-readable violations (empty = OK).
#[must_use]
pub fn check_routes(routes: &[crate::server::RouteEntry], doc: &OpenApi) -> Vec<String> {
    let v = serde_json::to_value(doc).unwrap_or(Value::Null);
    let mut out = Vec::new();
    for r in routes {
        let label = format!("{} {}", r.method, r.path);
        // OpenAPI has no catch-all segments: `{*path}` in the router is `{path}` in the document.
        let path = r.path.replace("{*", "{");
        let Some(op) = v["paths"][&path][r.method.as_str().to_ascii_lowercase()].as_object() else {
            out.push(format!("{label}: no OpenAPI operation"));
            continue;
        };
        if op.get("operationId").and_then(Value::as_str).is_none() {
            out.push(format!("{label}: missing operationId"));
        }
        let declared = op.get("x-ferrosky-scope").and_then(Value::as_str);
        if declared != r.scope.map(ferrosky_proto::Scope::as_str) {
            out.push(format!(
                "{label}: scope {:?} in router, {declared:?} in OpenAPI",
                r.scope
            ));
        }
        let has_problem = op
            .get("responses")
            .and_then(Value::as_object)
            .is_some_and(|rs| {
                rs.iter().any(|(code, body)| {
                    (code.starts_with('4') || code.starts_with('5') || code == "default")
                        && body.to_string().contains("problem+json")
                })
            });
        if !has_problem {
            out.push(format!(
                "{label}: no application/problem+json error response"
            ));
        }
    }
    out
}

fn schema_ref(name: &str) -> Value {
    json!({ "$ref": format!("openapi.json#/components/schemas/{name}") })
}

/// The AsyncAPI 3.0 document of the WebSocket stream, generated from the topic registry.
/// Payload schemas reference the OpenAPI components (`openapi.json#/...`).
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn asyncapi() -> Value {
    let mut messages = serde_json::Map::new();
    let mut channel_msgs = serde_json::Map::new();
    let mut receive = Vec::new();
    let mut send = Vec::new();

    for t in TOPICS {
        let class = match t.class {
            TopicClass::State => "state",
            TopicClass::Discrete => "discrete",
            TopicClass::OptIn => "optIn",
        };
        let id = t.name.to_owned();
        messages.insert(
            id.clone(),
            json!({
                "name": t.name,
                "title": t.name,
                "summary": t.summary,
                "contentType": "application/json",
                "x-ferrosky-class": class,
                "payload": {
                    "type": "object",
                    "required": ["seq", "at", "topic", "data"],
                    "properties": {
                        "seq": { "type": "integer", "format": "int64", "minimum": 0 },
                        "at": { "type": "string", "format": "date-time" },
                        "topic": { "const": t.name },
                        "data": schema_ref(t.payload_schema)
                    }
                }
            }),
        );
        channel_msgs.insert(
            id.clone(),
            json!({ "$ref": format!("#/components/messages/{id}") }),
        );
        receive.push(json!({ "$ref": format!("#/channels/events/messages/{id}") }));
    }

    let controls: [(&str, &str, &str, bool); 10] = [
        ("hello", "HelloMsg", "First frame after connect", true),
        (
            "subscribed",
            "SubscribedMsg",
            "Subscription acknowledgement",
            true,
        ),
        (
            "gap",
            "GapMsg",
            "Events were missed; re-read snapshots",
            true,
        ),
        ("pong", "PongMsg", "Answer to ping", true),
        ("error", "ErrorMsg", "Rejected client command", true),
        ("result", "ResultMsg", "Result of a client command", true),
        (
            "subscribe",
            "SubscribeMsg",
            "Subscribe, optionally resuming",
            false,
        ),
        (
            "unsubscribe",
            "UnsubscribeMsg",
            "Drop topic patterns",
            false,
        ),
        ("ping", "PingMsg", "Keep-alive", false),
        (
            "mount.jog",
            "MountJogMsg",
            "Deadman mount jog (repeat at least every second)",
            false,
        ),
    ];
    for (op, schema, summary, server_to_client) in controls {
        let id = format!("control.{op}");
        messages.insert(
            id.clone(),
            json!({
                "name": op,
                "title": op,
                "summary": summary,
                "contentType": "application/json",
                "payload": {
                    "allOf": [
                        { "type": "object", "required": ["op"], "properties": { "op": { "const": op } } },
                        schema_ref(schema)
                    ]
                }
            }),
        );
        channel_msgs.insert(
            id.clone(),
            json!({ "$ref": format!("#/components/messages/{id}") }),
        );
        let r = json!({ "$ref": format!("#/channels/events/messages/{id}") });
        if server_to_client {
            receive.push(r);
        } else {
            send.push(r);
        }
    }

    json!({
        "asyncapi": "3.0.0",
        "info": {
            "title": "Ferrosky events",
            "version": ferrosky_proto::API_VERSION,
            "description": "JSON text frames over `/api/v1/ws` (subprotocol `ferrosky.v1`). Event frames carry `seq`; control frames carry `op`.",
            "license": { "name": "MPL-2.0" }
        },
        "defaultContentType": "application/json",
        "servers": {
            "daemon": {
                "host": "localhost:7420",
                "protocol": "ws",
                "pathname": "/api/v1/ws",
                "description": "Token via `Authorization: Bearer` or `?access_token=`"
            }
        },
        "channels": {
            "events": {
                "address": "/",
                "title": "Event stream",
                "messages": Value::Object(channel_msgs)
            }
        },
        "operations": {
            "receiveEvents": {
                "action": "receive",
                "channel": { "$ref": "#/channels/events" },
                "summary": "Events and control frames sent by the server",
                "messages": receive
            },
            "sendCommands": {
                "action": "send",
                "channel": { "$ref": "#/channels/events" },
                "summary": "Subscriptions and commands sent by the client",
                "messages": send
            }
        },
        "components": { "messages": Value::Object(messages) }
    })
}

/// Bundled reference assets as `(route, content type, bytes)` relative to the API base.
pub const REFERENCE_ASSETS: &[(&str, &str, &[u8])] = &[
    (
        "/docs-assets/scalar.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../../../assets/vendor/scalar/standalone.js"),
    ),
    (
        "/docs-assets/favicon.ico",
        "image/vnd.microsoft.icon",
        include_bytes!("../../../assets/icons/favicon/favicon.ico"),
    ),
    (
        "/docs-assets/scalar-license.txt",
        "text/plain; charset=utf-8",
        include_bytes!("../../../assets/vendor/scalar/LICENSE.txt"),
    ),
    (
        "/docs-assets/scalar-third-party-licenses.txt",
        "text/plain; charset=utf-8",
        include_bytes!("../../../assets/vendor/scalar/THIRD_PARTY_LICENSES.txt"),
    ),
];

/// Render the API reference with local assets and an embedded OpenAPI document.
#[must_use]
pub fn reference_html(openapi_json: &str) -> String {
    // Prevent a string in the document from closing its HTML script element.
    include_str!("reference.html").replace("$spec", &openapi_json.replace('<', "\\u003c"))
}

/// Docs router for the API documents, reference page and its bundled assets.
pub fn docs_router() -> Router {
    docs_router_with(&Document::new(openapi))
}

/// The `OpenAPI` document as JSON. It is built when somebody asks for it: that takes time and tens
/// of megabytes, and most daemons run a whole night without a reader.
#[derive(Clone)]
pub struct Document(Arc<LazyLock<Bytes, Box<dyn FnOnce() -> Bytes + Send + Sync>>>);

impl Document {
    /// A document that `build` assembles for its first reader.
    #[must_use]
    pub fn new(build: impl FnOnce() -> OpenApi + Send + Sync + 'static) -> Self {
        Self(Arc::new(LazyLock::new(Box::new(move || {
            Bytes::from(serde_json::to_vec(&build()).unwrap_or_default())
        }))))
    }

    /// The JSON text. The first call builds it.
    #[must_use]
    pub fn json(&self) -> Bytes {
        Bytes::clone(&self.0)
    }

    /// The JSON text for a request; the first one builds it beside the async workers.
    async fn served(self) -> Bytes {
        tokio::task::spawn_blocking(move || self.json())
            .await
            .unwrap_or_default()
    }
}

/// Docs router for a document.
pub fn docs_router_with(document: &Document) -> Router {
    let json_resp = |body: Bytes| async move {
        ([(header::CONTENT_TYPE, "application/json")], body).into_response()
    };
    let mut router = Router::new()
        .route(
            "/openapi.json",
            get({
                let document = document.clone();
                move || async move { json_resp(document.served().await).await }
            }),
        )
        .route(
            "/asyncapi.json",
            get(move || {
                json_resp(Bytes::from(
                    serde_json::to_vec(&asyncapi()).unwrap_or_default(),
                ))
            }),
        )
        .route(
            "/docs",
            get({
                let document = document.clone();
                move || async move {
                    let json = document.served().await;
                    Html(reference_html(&String::from_utf8_lossy(&json)))
                }
            }),
        );
    for &(path, content_type, bytes) in REFERENCE_ASSETS {
        router = router.route(
            path,
            get(move || async move {
                (
                    [(header::CONTENT_TYPE, content_type)],
                    Bytes::from_static(bytes),
                )
            }),
        );
    }
    router
}
