// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Feature coverage checklist.
//!
//! Every feature that remote apps for N.I.N.A. use today (65 items) and every section of its
//! REST/WebSocket plugin (15 sections) maps to Ferrosky `operationId`s, `AsyncAPI` topics or an
//! explicit waiver. Those programs are references for the features only; the item texts below are short feature names of our own.
//!
//! The test fails when a referenced `operationId` or topic does not exist in the generated
//! `OpenAPI`/`AsyncAPI` documents, when an item has no mapping, or when coverage (mapped + waived)
//! is below 100 %.

use serde_json::Value;
use std::collections::BTreeSet;

/// Why an item is not mapped to the API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Waiver {
    /// Decided by the owner.
    OwnerDecision,
    /// The feature belongs to the reference product and has no meaning in Ferrosky.
    NotApplicable,
    /// Scheduled for a later milestone.
    Planned,
    /// Implemented, but outside the `OpenAPI` document.
    OutsideApi,
}

/// How an item is covered.
#[derive(Clone, Copy, Debug)]
enum Coverage {
    /// Operations and topics that deliver the feature.
    Mapped {
        ops: &'static [&'static str],
        topics: &'static [&'static str],
        /// Remaining gaps inside the item, if any.
        note: &'static str,
    },
    /// Explicit waiver with a reason.
    Waived(Waiver, &'static str),
}

/// One checklist row.
#[derive(Clone, Copy, Debug)]
struct Item {
    /// Row id: `T<n>` for `tns-usage.md` section 3, `N<section>` for `ninaapi-surface.md`.
    id: &'static str,
    /// Source document and section.
    source: &'static str,
    /// Short feature name.
    text: &'static str,
    coverage: Coverage,
}

const TNS: &str = "tns-usage.md section 3";
const NINA: &str = "ninaapi-surface.md";

const fn m(
    id: &'static str,
    source: &'static str,
    text: &'static str,
    ops: &'static [&'static str],
    topics: &'static [&'static str],
) -> Item {
    Item {
        id,
        source,
        text,
        coverage: Coverage::Mapped {
            ops,
            topics,
            note: "",
        },
    }
}

const fn mn(
    id: &'static str,
    source: &'static str,
    text: &'static str,
    ops: &'static [&'static str],
    topics: &'static [&'static str],
    note: &'static str,
) -> Item {
    Item {
        id,
        source,
        text,
        coverage: Coverage::Mapped { ops, topics, note },
    }
}

const fn w(
    id: &'static str,
    source: &'static str,
    text: &'static str,
    kind: Waiver,
    reason: &'static str,
) -> Item {
    Item {
        id,
        source,
        text,
        coverage: Coverage::Waived(kind, reason),
    }
}

/// The checklist, as data.
const CHECKLIST: &[Item] = &[
    // 3.1 Device control and status
    m(
        "T1",
        TNS,
        "Enumerate, rescan, connect, disconnect every device class",
        &[
            "listDevices",
            "listAvailableDevices",
            "rescanDevices",
            "connectDevice",
            "disconnectDevice",
        ],
        &[
            "device.connected",
            "device.disconnected",
            "device.availableChanged",
        ],
    ),
    m(
        "T2",
        TNS,
        "Per-device live state incl. connection flags",
        &["getDevice"],
        &["device.state", "device.faulted"],
    ),
    m(
        "T3",
        TNS,
        "Event stream with subscribe/unsubscribe, reconnect, stale detection",
        &["eventStream"],
        &[
            "control.hello",
            "control.subscribe",
            "control.subscribed",
            "control.unsubscribe",
            "control.ping",
            "control.pong",
        ],
    ),
    m(
        "T4",
        TNS,
        "Event history replay for late joiners",
        &["listEvents"],
        &["control.gap"],
    ),
    m(
        "T5",
        TNS,
        "Driver-specific settings read/write",
        &["getDeviceProperties", "patchDeviceProperties"],
        &[],
    ),
    m(
        "T6",
        TNS,
        "Camera capture, abort, cooling, warming, config, capture stats",
        &[
            "startCapture",
            "abortCameraExposure",
            "patchCameraConfig",
            "startCameraCooling",
            "startCameraWarming",
            "getImageStats",
        ],
        &["image.captured", "imaging.state"],
    ),
    m(
        "T7",
        TNS,
        "Guide-camera control parity",
        &[
            "abortGuideCameraExposure",
            "patchGuideCameraConfig",
            "startGuideCameraCooling",
            "startGuideCameraWarming",
        ],
        &[],
    ),
    m(
        "T8",
        TNS,
        "Mount park/home/tracking/slew/sync/stop/jog/flip",
        &[
            "slewMount",
            "syncMount",
            "setMountTimeAndSite",
            "parkMount",
            "unparkMount",
            "homeMount",
            "setMountParkPosition",
            "setMountTracking",
            "stopMount",
            "flipMount",
            "pulseGuideMount",
        ],
        &[
            "control.mount.jog",
            "mount.slewStarted",
            "mount.slewFinished",
            "mount.flipFinished",
        ],
    ),
    m(
        "T9",
        TNS,
        "Focuser move/halt, autofocus, reports, vendor settings",
        &[
            "moveFocuser",
            "haltFocuser",
            "startAutofocus",
            "getLatestAutofocusReport",
            "getAutofocusReport",
            "setFocuserTemperatureCompensation",
        ],
        &["focuser.moved", "autofocus.point", "autofocus.fit"],
    ),
    m(
        "T10",
        TNS,
        "Filter wheel change and filter list",
        &["listFilters", "selectFilter", "patch_profile"],
        &["filterWheel.changed"],
    ),
    m(
        "T11",
        TNS,
        "Rotator move sky/mechanical, reverse, halt, sync",
        &[
            "moveRotator",
            "moveRotatorMechanical",
            "haltRotator",
            "setRotatorReverse",
            "syncRotator",
            "getRotatorState",
        ],
        &["rotator.state"],
    ),
    m(
        "T12",
        TNS,
        "Dome open/close/park/home/slew/sync/stop",
        &[
            "openDomeShutter",
            "closeDomeShutter",
            "parkDome",
            "homeDome",
            "slewDome",
            "syncDome",
            "stopDome",
            "getDomeState",
        ],
        &["dome.state"],
    ),
    m(
        "T13",
        TNS,
        "Flat panel light, cover, brightness",
        &[
            "setFlatDeviceLight",
            "setFlatDeviceBrightness",
            "openFlatDeviceCover",
            "closeFlatDeviceCover",
            "haltFlatDeviceCover",
            "getFlatDeviceState",
        ],
        &["flatDevice.state"],
    ),
    m(
        "T14",
        TNS,
        "Switch, weather, safety monitor",
        &[
            "setSwitchChannel",
            "getSwitchState",
            "getWeatherState",
            "getSafetyMonitorState",
        ],
        &["switch.changed", "weather.state", "safety.changed"],
    ),
    // 3.2 Imaging
    m(
        "T15",
        TNS,
        "Image history with thumbnails, full image, delete",
        &[
            "listImages",
            "getImage",
            "getImageThumbnail",
            "getImageFile",
            "deleteImage",
        ],
        &["image.saved", "image.deleted"],
    ),
    m(
        "T16",
        TNS,
        "Prepared image and statistics/histogram",
        &[
            "getImagePreview",
            "getImageStats",
            "getImageStars",
            "getImageTilt",
            "getImageAberration",
        ],
        &[],
    ),
    m(
        "T17",
        TNS,
        "Raw 16-bit planes and exact histogram",
        &[
            "getImagePixels",
            "getImageStats",
            "getFilePixels",
            "getLivestackPixels",
        ],
        &[],
    ),
    m(
        "T18",
        TNS,
        "Plate solve of the last image, solve and sync",
        &["solveImage", "captureAndSolve", "solveAndSync"],
        &["platesolve.started", "platesolve.finished"],
    ),
    m(
        "T19",
        TNS,
        "Solve an arbitrary host file, read WCS",
        &["solveFile", "getFileHeader"],
        &[],
    ),
    m(
        "T20",
        TNS,
        "Live stacking sessions, stack, composite, masters",
        &[
            "createLivestackSession",
            "startLivestackSession",
            "stopLivestackSession",
            "getLivestackSession",
            "getLivestackStack",
            "getLivestackComposite",
            "listLivestackMasters",
            "setLivestackMaster",
            "deleteLivestackMaster",
            "deleteLivestackSession",
        ],
        &["livestack.frame", "livestack.stack"],
    ),
    m(
        "T21",
        TNS,
        "Bahtinov focus analysis",
        &["analyzeBahtinov"],
        &[],
    ),
    mn(
        "T22",
        TNS,
        "Aberration, tilt and detailed AF analysis",
        &[
            "analyzeStarMetrics",
            "getAutofocusStepStars",
            "getAutofocusStepPreview",
        ],
        &[],
        "tilt/HocusFocus-style analysis beyond star metrics comes later",
    ),
    // 3.3 Guiding
    m(
        "T23",
        TNS,
        "Guider connect, start with calibration, stop, clear calibration",
        &[
            "connectGuider",
            "disconnectGuider",
            "startGuiding",
            "stopGuiding",
            "clearGuiderCalibration",
        ],
        &["guider.state"],
    ),
    m(
        "T24",
        TNS,
        "Live guide graph, RMS and step history",
        &["getGuiderHistory", "getGuideSteps", "getGuiderState"],
        &["guider.step"],
    ),
    m(
        "T25",
        TNS,
        "PHD2 connect, profiles, equipment",
        &[
            "connectPhd2",
            "disconnectPhd2",
            "getPhd2Connection",
            "getPhd2Profiles",
            "selectPhd2Profile",
            "getPhd2Equipment",
            "setPhd2Equipment",
            "callPhd2Rpc",
        ],
        &[],
    ),
    m(
        "T26",
        TNS,
        "Guiding snapshot with RMS, settle and star-lost diagnosis",
        &["getGuider", "getGuiderState"],
        &["guider.starLost", "guider.alert"],
    ),
    m(
        "T27",
        TNS,
        "Loop, guide, dither, settle, pause/resume",
        &[
            "startGuiderLoop",
            "startGuiding",
            "ditherGuider",
            "settleGuider",
            "pauseGuiding",
            "resumeGuiding",
        ],
        &["guider.settle"],
    ),
    m(
        "T28",
        TNS,
        "Guide star selection, lock position, star image, frame",
        &[
            "selectGuideStar",
            "getGuiderLockPosition",
            "setGuiderLockPosition",
            "getGuideStarImage",
            "getGuideFrame",
            "getPhd2StarImage",
        ],
        &["guider.frame"],
    ),
    m(
        "T29",
        TNS,
        "Guide algorithm and tracking parameters",
        &[
            "getGuiderSettings",
            "setGuiderSettings",
            "getGuideAlgorithms",
            "getPhd2AlgoParams",
            "setPhd2AlgoParam",
        ],
        &[],
    ),
    m(
        "T30",
        TNS,
        "Calibration data view and clear",
        &[
            "getGuiderCalibration",
            "getPhd2Calibration",
            "clearGuiderCalibration",
        ],
        &[],
    ),
    m(
        "T31",
        TNS,
        "Native guider feed, incidents with replay, coach, logs",
        &[
            "getGuideIncidents",
            "getGuideIncident",
            "getGuideIncidentArchive",
            "startGuidingCoach",
            "getGuidingCoach",
            "getGuidingCoachHints",
            "getGuideLogs",
        ],
        &[
            "guider.frame",
            "guider.incident",
            "guider.coach",
            "guider.hint",
        ],
    ),
    m(
        "T32",
        TNS,
        "Dark library, periodic error, backlash settings",
        &[
            "getGuiderDarkLibrary",
            "buildGuiderDarkLibrary",
            "forgetPeriodicError",
            "setGuiderSettings",
        ],
        &[],
    ),
    m(
        "T33",
        TNS,
        "Guide-log parsing and analysis",
        &[
            "getGuideLogs",
            "getGuideLog",
            "getGuideLogSamples",
            "getGuideLogFile",
        ],
        &[],
    ),
    // 3.4 Sky, targets, framing
    m(
        "T34",
        TNS,
        "Target search by name and catalog",
        &["search", "object", "query_catalog"],
        &[],
    ),
    m(
        "T35",
        TNS,
        "Target visibility, location and horizon supply",
        &["visibility", "get_site", "get_night"],
        &[],
    ),
    m(
        "T36",
        TNS,
        "Framing, slew and center, mosaic, cancel/status",
        &[
            "framingFov",
            "framingMosaic",
            "saveMosaic",
            "centerObservatory",
            "centerAndRotate",
            "stopObservatory",
            "getPlanetariumTarget",
        ],
        &["job.progress"],
    ),
    m(
        "T37",
        TNS,
        "Target thumbnail for RA/Dec/FOV",
        &[
            "surveySources",
            "surveyProperties",
            "surveyAllsky",
            "surveyTile",
        ],
        &[],
    ),
    m(
        "T38",
        TNS,
        "Favourite targets CRUD",
        &[
            "targets",
            "create_target",
            "target",
            "update_target",
            "delete_target",
        ],
        &[],
    ),
    m(
        "T39",
        TNS,
        "Offline survey download manager and custom landscapes",
        &[
            "surveyStatus",
            "downloadSurvey",
            "deleteSurvey",
            "installLandscape",
            "landscapes",
        ],
        &["job.progress"],
    ),
    m(
        "T40",
        TNS,
        "Horizon read and write",
        &["get_site", "put_site"],
        &[],
    ),
    w(
        "T41",
        TNS,
        "Third-party catalogs and planners via CORS proxy",
        Waiver::OwnerDecision,
        "no open HTTP proxy (API.md 9.1 anti-patterns); clients call third parties directly, comet catalogs are served by `catalog_comets`",
    ),
    m(
        "T42",
        TNS,
        "Moon separation and phase",
        &["visibility", "bodies", "calculate_comets"],
        &[],
    ),
    // 3.5 Sequencing and automation
    m(
        "T43",
        TNS,
        "Load, save, list, delete sequences, load from JSON, clear",
        &[
            "list_sequences",
            "get_sequence",
            "create_sequence",
            "replace_sequence",
            "delete_sequence",
            "loadSequence",
            "resetSequence",
            "importNinaSequence",
        ],
        &[],
    ),
    m(
        "T44",
        TNS,
        "Run control: start, stop, reset, skip",
        &[
            "startSequence",
            "getSequenceResume",
            "resumeSequence",
            "discardSequenceResume",
            "stopSequence",
            "resetSequence",
            "skipSequenceNode",
            "getSequencerState",
        ],
        &["sequence.state"],
    ),
    m(
        "T45",
        TNS,
        "Sequence tree CRUD with stable ids and field schema",
        &[
            "getSequencerTree",
            "getSequenceNode",
            "insertSequenceNode",
            "moveSequenceNode",
            "duplicateSequenceNode",
            "deleteSequenceNode",
            "replaceSequenceNode",
            "patchSequenceNode",
            "resetSequenceNodeStatus",
            "listSequenceItemTypes",
            "getSequenceItemType",
        ],
        &["sequence.node"],
    ),
    m(
        "T46",
        TNS,
        "Light running-sequence status with revision hash",
        &["getSequencerState"],
        &["sequence.node", "sequence.state"],
    ),
    m(
        "T47",
        TNS,
        "Set the sequence target from coordinates or a favourite",
        &["setSequenceTarget"],
        &[],
    ),
    m(
        "T48",
        TNS,
        "Date/time provider catalogue",
        &["listSequenceTimeProviders"],
        &[],
    ),
    m(
        "T49",
        TNS,
        "Server-side multi-filter flat runs",
        &[
            "startFlatRun",
            "getFlatRun",
            "listFlatRuns",
            "cancelFlatRun",
        ],
        &["flats.frame"],
    ),
    m(
        "T50",
        TNS,
        "Trained flat exposure table",
        &[
            "listTrainedFlatExposures",
            "deleteTrainedFlatExposure",
            "clearTrainedFlatExposures",
        ],
        &[],
    ),
    m(
        "T51",
        TNS,
        "Programmatic sequence building for planners",
        &[
            "buildSequence",
            "buildSchedulerSequence",
            "create_sequence_plan",
            "create_sequence_target",
            "create_template",
        ],
        &[],
    ),
    w(
        "T52",
        TNS,
        "Meridian-flip test presets",
        Waiver::NotApplicable,
        "client-composed sequences (API.md 9.1); the flip itself is `flipMount` and the flip item types",
    ),
    // 3.6 Profile, settings, system
    m(
        "T53",
        TNS,
        "Equipment profiles list/show/switch/add/clone/remove, values",
        &[
            "list_profiles",
            "create_profile",
            "get_active",
            "activate",
            "get_profile",
            "patch_profile",
            "delete_profile",
            "get_settings",
            "patch_settings",
            "connectProfileEquipment",
            "disconnectProfileEquipment",
        ],
        &[
            "profile.activated",
            "profile.created",
            "profile.deleted",
            "settings.changed",
        ],
    ),
    m(
        "T54",
        TNS,
        "Client settings key/value store",
        &["get_client_data", "put_client_data", "delete_client_data"],
        &[],
    ),
    m(
        "T55",
        TNS,
        "Sandboxed file browser with preview and metadata",
        &[
            "listFileRoots",
            "listFiles",
            "statFile",
            "createDirectory",
            "renameFile",
            "deleteFile",
            "downloadFile",
            "uploadFile",
            "previewFile",
            "getFileHeader",
        ],
        &[],
    ),
    m(
        "T56",
        TNS,
        "Remote dialogs and message boxes",
        &["list_prompts", "answer_prompt"],
        &["prompt.opened", "prompt.closed"],
    ),
    m(
        "T57",
        TNS,
        "Push notifications and progress messages",
        &[
            "listNotificationChannels",
            "createNotificationChannel",
            "listNotificationDeliveries",
            "listNotificationRules",
        ],
        &[
            "job.progress",
            "notification.delivered",
            "notification.failed",
        ],
    ),
    mn(
        "T58",
        TNS,
        "Logs tail with level filter, log level",
        &["logs"],
        &["log"],
        "the level filter is per request; changing the daemon's own log level at runtime is not exposed",
    ),
    m(
        "T59",
        TNS,
        "Shutdown/restart, system metrics, time sync, location",
        &[
            "shutdown",
            "restart",
            "host_shutdown",
            "host_reboot",
            "metrics",
            "time",
            "syncTime",
            "get_site",
            "syncSite",
        ],
        &["gnss.state"],
    ),
    m(
        "T60",
        TNS,
        "Version, capability, instance discovery",
        &["info", "capabilities", "health"],
        &[],
    ),
    w(
        "T61",
        TNS,
        "Installed-plugin list and plugin install",
        Waiver::Planned,
        "out-of-process plugins from their own repositories and a catalogue; no .NET plugins",
    ),
    m(
        "T62",
        TNS,
        "Session reports with notification tests",
        &[
            "listSessionReports",
            "getLatestSessionReport",
            "getSessionReport",
            "closeSessionReport",
            "sendSessionReport",
            "testNotificationChannel",
        ],
        &["report.created"],
    ),
    w(
        "T63",
        TNS,
        "Serve the web client from the same port",
        Waiver::OutsideApi,
        "optional static hosting (`[api] staticDir`, SPA fallback, M13) is outside /api/v1 and not an OpenAPI operation",
    ),
    m(
        "T64",
        TNS,
        "Polar-alignment progress socket",
        &[
            "startPolarSession",
            "getPolarSession",
            "stopPolarSession",
            "pausePolarSession",
            "resumePolarSession",
            "selectPolarReferenceStar",
            "getPolarAdjuster",
            "configurePolarAdjuster",
            "connectPolarAdjuster",
            "disconnectPolarAdjuster",
            "movePolarAdjuster",
            "stopPolarAdjuster",
            "setPolarAdjusterHome",
            "homePolarAdjuster",
            "calibratePolarAdjuster",
            "announcePolarController",
            "answerPolarController",
            "dismissPolarController",
        ],
        &[
            "polar.progress",
            "polar.frame",
            "polar.measurement",
            "polar.step",
            "polar.ended",
            "polar.adjuster",
            "polar.adjusterStep",
            "polar.controllerRequest",
        ],
    ),
    mn(
        "T65",
        TNS,
        "PINS hardware: INDI browser, powerbox, serial ports, Alpaca",
        &[
            "listIndiDrivers",
            "listIndiProperties",
            "getIndiServer",
            "configureIndiServer",
            "startIndiServer",
            "stopIndiServer",
            "restartIndiServer",
            "ports",
            "getAlpacaHosts",
            "setAlpacaHosts",
            "getUsbDevices",
            "getSwitchState",
            "setSwitchChannel",
            "getDeviceProperties",
            "patchDeviceProperties",
            "getDeviceNames",
            "setDeviceName",
        ],
        &["device.usbChanged", "device.namesChanged"],
        "10Micron/OnStepX mount tools, lens, tilter and meteostation drivers follow in M15",
    ),
    // ninaapi-surface.md section 2: REST
    mn(
        "N2.1",
        NINA,
        "Application and meta: version, time, logs, event history, moon separation",
        &["info", "time", "logs", "listEvents", "visibility"],
        &[],
        "GUI tab switching and screenshots are NINA UI features and not part of the daemon",
    ),
    m(
        "N2.2",
        NINA,
        "Generic device connection",
        &[
            "listDevices",
            "listAvailableDevices",
            "connectDevice",
            "disconnectDevice",
            "rescanDevices",
            "openDeviceSetupDialog",
        ],
        &["device.connected", "device.disconnected"],
    ),
    m(
        "N2.3",
        NINA,
        "Equipment per device",
        &[
            "getDevice",
            "startCapture",
            "slewMount",
            "moveFocuser",
            "selectFilter",
            "moveRotator",
            "getDomeState",
            "setFlatDeviceLight",
            "setSwitchChannel",
            "getWeatherState",
            "getSafetyMonitorState",
            "startGuiding",
            "patchGuideCameraConfig",
        ],
        &[],
    ),
    m(
        "N2.4",
        NINA,
        "Image and plate solve",
        &[
            "listImages",
            "getImage",
            "getImageFile",
            "getImageThumbnail",
            "solveImage",
            "captureAndSolve",
            "listPlateSolvers",
        ],
        &["platesolve.finished"],
    ),
    m(
        "N2.5",
        NINA,
        "Framing assistant",
        &[
            "framingFile",
            "framingFov",
            "framingUpload",
            "centerAndRotate",
            "centerObservatory",
            "getPlanetariumTarget",
        ],
        &[],
    ),
    m(
        "N2.6",
        NINA,
        "Profile",
        &[
            "list_profiles",
            "get_active",
            "activate",
            "patch_profile",
            "get_settings",
            "patch_settings",
        ],
        &["profile.activated"],
    ),
    m(
        "N2.7",
        NINA,
        "Flats",
        &[
            "startFlatRun",
            "getFlatRun",
            "cancelFlatRun",
            "listTrainedFlatExposures",
        ],
        &["flats.frame"],
    ),
    m(
        "N2.8",
        NINA,
        "Sequence",
        &[
            "loadSequence",
            "startSequence",
            "stopSequence",
            "resetSequence",
            "getSequencerState",
            "getSequencerTree",
            "setSequenceTarget",
        ],
        &["sequence.state", "sequence.node"],
    ),
    m(
        "N2.9",
        NINA,
        "Livestack bridge",
        &[
            "createLivestackSession",
            "startLivestackSession",
            "stopLivestackSession",
            "getLivestackStack",
            "getLivestackComposite",
        ],
        &["livestack.stack"],
    ),
    w(
        "N2.10",
        NINA,
        "MLAstro relay (third-party RPA polar-alignment hardware)",
        Waiver::NotApplicable,
        "optional third-party NINA plugin bridge; Ferrosky drives the hardware itself (`polar-alignment/adjuster`)",
    ),
    // ninaapi-surface.md section 3: WebSocket channels
    m(
        "N3.1",
        NINA,
        "/v2/socket event stream",
        &["eventStream", "listEvents"],
        &[
            "device.connected",
            "device.disconnected",
            "image.saved",
            "autofocus.fit",
            "dome.state",
            "filterWheel.changed",
            "flatDevice.state",
            "guider.state",
            "mount.parked",
            "mount.flipStarted",
            "platesolve.finished",
            "profile.activated",
            "rotator.state",
            "safety.changed",
            "sequence.state",
            "livestack.stack",
            "scheduler.visit",
        ],
    ),
    m(
        "N3.2",
        NINA,
        "/v2/tppa polar alignment socket",
        &[
            "startPolarSession",
            "pausePolarSession",
            "resumePolarSession",
            "stopPolarSession",
            "getPolarSession",
        ],
        &["polar.progress", "polar.measurement"],
    ),
    m(
        "N3.3",
        NINA,
        "/v2/mount manual axis jog",
        &["eventStream"],
        &["control.mount.jog"],
    ),
    w(
        "N3.4",
        NINA,
        "/v2/filterwheel networked manual filter wheel",
        Waiver::NotApplicable,
        "NINA-internal virtual device that blocks a NINA dialog; Ferrosky's generic confirmation channel is `prompt.opened` with `answer_prompt`",
    ),
    w(
        "N3.5",
        NINA,
        "/v2/rotator networked manual rotator",
        Waiver::NotApplicable,
        "NINA-internal virtual device that blocks a NINA dialog; Ferrosky's generic confirmation channel is `prompt.opened` with `answer_prompt`",
    ),
];

fn snapshot(name: &str) -> Value {
    let path = format!(
        "{}/../../crates/api/tests/snapshots/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(path).unwrap();
    // The insta header is `---\n<meta>\n---\n`; the JSON document follows.
    let start = text.find("\n{").unwrap() + 1;
    serde_json::from_str(&text[start..]).unwrap()
}

fn operation_ids() -> BTreeSet<String> {
    let doc = snapshot("foundation__openapi.snap");
    let mut ids = BTreeSet::new();
    for methods in doc["paths"].as_object().unwrap().values() {
        for op in methods.as_object().unwrap().values() {
            if let Some(id) = op["operationId"].as_str() {
                ids.insert(id.to_owned());
            }
        }
    }
    ids
}

fn topics() -> BTreeSet<String> {
    let doc = snapshot("foundation__asyncapi.snap");
    doc["channels"]["events"]["messages"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect()
}

#[test]
fn checklist_item_counts_match_the_research_documents() {
    let tns: Vec<_> = CHECKLIST.iter().filter(|i| i.source == TNS).collect();
    assert_eq!(tns.len(), 65, "tns-usage.md section 3 has 65 items");
    for n in 1..=65 {
        let id = format!("T{n}");
        assert!(tns.iter().any(|i| i.id == id), "missing row {id}");
    }
    let nina = CHECKLIST.iter().filter(|i| i.source == NINA).count();
    assert_eq!(nina, 15, "ninaapi-surface.md sections 2.1-2.10 and 3.1-3.5");
    let ids: BTreeSet<_> = CHECKLIST.iter().map(|i| i.id).collect();
    assert_eq!(ids.len(), CHECKLIST.len(), "duplicate row ids");
}

#[test]
fn every_reference_exists_and_coverage_is_complete() {
    let ops = operation_ids();
    let topics = topics();
    assert!(
        ops.len() > 300,
        "openapi snapshot parsing found {}",
        ops.len()
    );
    assert!(
        topics.len() > 50,
        "asyncapi snapshot parsing found {}",
        topics.len()
    );

    let mut problems = Vec::new();
    let (mut mapped, mut waived) = (0usize, 0usize);
    for item in CHECKLIST {
        match item.coverage {
            Coverage::Mapped {
                ops: o, topics: t, ..
            } => {
                if o.is_empty() && t.is_empty() {
                    problems.push(format!(
                        "{} {}: mapped without operations or topics",
                        item.id, item.text
                    ));
                    continue;
                }
                for op in o.iter().filter(|op| !ops.contains(**op)) {
                    problems.push(format!(
                        "{} {}: unknown operationId {op}",
                        item.id, item.text
                    ));
                }
                for topic in t.iter().filter(|t| !topics.contains(**t)) {
                    problems.push(format!("{} {}: unknown topic {topic}", item.id, item.text));
                }
                mapped += 1;
            }
            Coverage::Waived(_, reason) => {
                if reason.trim().len() < 20 {
                    problems.push(format!(
                        "{} {}: waiver without a real reason",
                        item.id, item.text
                    ));
                    continue;
                }
                waived += 1;
            }
        }
    }
    assert!(
        problems.is_empty(),
        "checklist problems:\n{}",
        problems.join("\n")
    );
    assert_eq!(mapped + waived, CHECKLIST.len(), "unmapped items");
    // Coverage in per cent, integer arithmetic: all items must be mapped or waived.
    assert_eq!((mapped + waived) * 100 / CHECKLIST.len(), 100);
    println!(
        "coverage: {} items, {mapped} mapped, {waived} waived",
        CHECKLIST.len()
    );
    for item in CHECKLIST {
        match item.coverage {
            Coverage::Waived(kind, reason) => {
                println!("waiver {} ({kind:?}): {reason}", item.id);
            }
            Coverage::Mapped { note, .. } if !note.is_empty() => {
                println!("gap {}: {note}", item.id);
            }
            Coverage::Mapped { .. } => {}
        }
    }
}
