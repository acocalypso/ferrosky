// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The curated `core` toolset: one declarative [`ToolSpec`] per tool.
//!
//! The names follow the 48 tools of the PINS `NINA.Mcp` server where the meaning matches, plus
//! `dither`, `get_image`, `get_night`, `sync_site`, `sync_time`, `get_planetarium_target` and
//! `test_notification_channel`. PINS (`NINA.Mcp`, MPL-2.0) is the reference for names,
//! parameters and semantics; the code is Ferrosky's own.

use crate::spec::{Guard, Param, Plan, Step, ToolSpec};
use ferrosky_proto::Scope;
use serde_json::{Value, json};
use std::sync::OnceLock;

/// Device names of `connect_device` and `disconnect_device` (PINS spelling; `_` becomes `-` in
/// the REST path).
const DEVICES: &[&str] = &[
    "camera",
    "guide_camera",
    "mount",
    "focuser",
    "filter_wheel",
    "rotator",
    "dome",
    "flat_device",
    "guider",
    "safety_monitor",
    "switch",
    "weather",
];

/// Programs `get_planetarium_target` and `sync_site` can ask.
const PLANETARIUMS: &[&str] = &["stellarium", "cartesDuCiel", "theSkyX", "hnsky", "c2a"];

/// Names of the PINS `NINA.Mcp` tools that have no Ferrosky tool, with the reason.
pub const UNMAPPED_PINS_TOOLS: &[(&str, &str)] = &[(
    "plan_targets",
    "Ferrosky plans through the scheduler (`previewScheduler`, `evaluateScheduler`) and the \
     catalogue visibility route, which work on stored projects and objects; there is no \
     stateless planner for a list of coordinates.",
)];

/// The tools of the `core` toolset, in listing order.
#[must_use]
pub fn specs() -> &'static [ToolSpec] {
    static SPECS: OnceLock<Vec<ToolSpec>> = OnceLock::new();
    SPECS.get_or_init(build)
}

fn wait() -> Value {
    json!("$wait_seconds")
}

fn read(name: &'static str, description: &'static str, params: Vec<Param>, plan: Plan) -> ToolSpec {
    ToolSpec {
        name,
        description,
        params,
        scope: Scope::Read,
        read_only: true,
        destructive: false,
        idempotent: true,
        guard: Guard::None,
        job: false,
        default_wait: None,
        needs_token: false,
        plan,
    }
}

/// A tool that changes the observatory. `Guard::Sequence` tools move hardware and are refused
/// while a sequence runs.
fn control(
    name: &'static str,
    description: &'static str,
    params: Vec<Param>,
    guard: Guard,
    plan: Plan,
) -> ToolSpec {
    ToolSpec {
        name,
        description,
        params,
        scope: Scope::Control,
        read_only: false,
        destructive: guard == Guard::Sequence,
        idempotent: false,
        guard,
        job: false,
        default_wait: None,
        needs_token: false,
        plan,
    }
}

/// A tool that starts a job (it takes `wait_seconds`).
fn job(
    name: &'static str,
    description: &'static str,
    params: Vec<Param>,
    guard: Guard,
    plan: Plan,
) -> ToolSpec {
    let mut spec = control(name, description, params, guard, plan);
    spec.job = true;
    spec
}

fn step(op: &'static str, args: Value) -> Step {
    Step::new(op, args)
}

fn one(op: &'static str, args: Value) -> Plan {
    Plan::One(step(op, args))
}

#[allow(clippy::too_many_lines)] // A table of 55 tools.
fn build() -> Vec<ToolSpec> {
    let mut tools = status_tools();
    tools.extend(job_and_safety_tools());
    tools.extend(device_tools());
    tools.extend(guiding_tools());
    tools.extend(sequence_tools());
    tools.extend(platform_tools());
    tools
}

#[allow(clippy::too_many_lines)] // A table.
fn status_tools() -> Vec<ToolSpec> {
    vec![
        read(
            "get_status",
            "The state of the observatory in one call: every device slot (connected, device, \
             key readings), mount position, weather, safety, dome, flat panel and cover, the sequencer state, the guider and the \
             running jobs. Start here.",
            vec![],
            Plan::Merge(vec![
                ("devices", step("listDevices", json!({}))),
                (
                    "mount",
                    step("getDevice", json!({"kind": "mount"})).only("status"),
                ),
                ("weather", step("getWeatherState", json!({})).only("status")),
                (
                    "safety",
                    step("getSafetyMonitorState", json!({})).only("status"),
                ),
                ("dome", step("getDomeState", json!({})).only("status")),
                (
                    "flatDevice",
                    step("getFlatDeviceState", json!({})).only("status"),
                ),
                ("sequence", step("getSequencerState", json!({}))),
                ("guider", step("getGuider", json!({}))),
                (
                    "runningJobs",
                    step("list_jobs", json!({"state": "running"})),
                ),
            ]),
        ),
        read(
            "get_system_health",
            "Daemon health: status, version and uptime, and CPU and memory use.",
            vec![],
            Plan::Merge(vec![
                ("health", step("health", json!({}))),
                ("info", step("info", json!({}))),
                ("metrics", step("metrics", json!({}))),
            ]),
        ),
        read(
            "get_recent_images",
            "The newest entries of the image history, newest first: time, type, filter, \
             exposure, HFR, star count, temperature and target. `get_image` returns one as a \
             picture.",
            vec![
                Param::int("count", "Number of images (1-50).")
                    .range(1.0, 50.0)
                    .default_value(json!(10)),
            ],
            one("listImages", json!({"limit": "$count"})),
        ),
        read(
            "get_session_summary",
            "The report of the newest observing session: images per target and filter, total \
             exposure, median HFR, guiding RMS, autofocus runs, flips and safety events.",
            vec![],
            one("getLatestSessionReport", json!({"details": false})),
        ),
        read(
            "get_events",
            "Events of the daemon journal after a cursor. Pass `since_id` (the `lastSeq` of the \
             previous call) and `wait_seconds` to long-poll.",
            vec![
                Param::int("since_id", "Return only events after this sequence number.")
                    .range(0.0, 9_007_199_254_740_991.0),
                Param::text(
                    "topics",
                    "Comma-separated topic patterns, for example `sequence.*,safety.*`. Default all.",
                ),
                Param::int("limit", "Maximum number of events (1-1000).")
                    .range(1.0, 1000.0)
                    .default_value(json!(50)),
                Param::int("wait_seconds", "Seconds to wait for a new event (0-25).")
                    .range(0.0, 25.0),
            ],
            one(
                "listEvents",
                json!({"after": "$since_id", "topics": "$topics", "limit": "$limit", "wait": "$wait_seconds"}),
            ),
        ),
        read(
            "read_log",
            "Recent daemon log entries, newest last.",
            vec![
                Param::int("lines", "Maximum number of entries (1-500).")
                    .range(1.0, 500.0)
                    .default_value(json!(100)),
                Param::choice(
                    "min_level",
                    &["trace", "debug", "info", "warn", "error"],
                    "Lowest level to include. Default warn.",
                )
                .default_value(json!("warn")),
            ],
            one("logs", json!({"level": "$min_level", "limit": "$lines"})),
        ),
        read(
            "get_night",
            "Sun and moon times of an observing night: twilight crossings, dark windows and the \
             moon. With `siteConfigured: false` they are for an example site: ask for the real \
             one and set it with `sync_site`.",
            vec![Param::text(
                "at",
                "A time inside the night, RFC 3339. Default now.",
            )],
            one("get_night", json!({"at": "$at"})),
        ),
        read(
            "find_targets",
            "Search the catalogue by name, type, constellation, magnitude, size and altitude in the \
             coming night. `raHours` and `decDeg` go into the tools that move the mount; \
             `get_target_visibility` shows the altitudes of one object.",
            vec![
                Param::flag(
                    "visible_tonight",
                    "Only objects that stand high enough at some time of the coming dark hours.",
                ),
                Param::flag(
                    "visible_now",
                    "Only objects that stand high enough at this moment.",
                ),
                Param::num(
                    "min_altitude",
                    "Altitude in degrees that both filters ask for (default 30).",
                )
                .range(0.0, 90.0),
                Param::text(
                    "name",
                    "Designation or common name (substring), for example `M 31`.",
                ),
                Param::text("types", "Object type, for example `Galaxy`."),
                Param::text(
                    "constellation",
                    "Three-letter IAU constellation code, for example `ORI`.",
                ),
                Param::num("max_magnitude", "Only objects at least this bright.")
                    .range(-30.0, 30.0),
                Param::num("min_size_arcmin", "Only objects at least this large.")
                    .range(0.0, 10_000.0),
                Param::num("max_size_arcmin", "Only objects at most this large.")
                    .range(0.0, 10_000.0),
                Param::num(
                    "max_surface_brightness",
                    "Only galaxies at most this faint, in mag/arcsec² (other types have no value).",
                )
                .range(0.0, 40.0),
                Param::int("limit", "Maximum number of results (1-50).")
                    .range(1.0, 50.0)
                    .default_value(json!(10)),
            ],
            Plan::One(
                step(
                    "query_catalog",
                    json!({
                        "q": "$name", "objectType": "$types", "constellation": "$constellation",
                        "maxMagnitude": "$max_magnitude", "minSizeArcmin": "$min_size_arcmin",
                        "maxSizeArcmin": "$max_size_arcmin", "limit": "$limit",
                        "maxSurfaceBrightness": "$max_surface_brightness",
                        "visibleTonight": "$visible_tonight",
                        "visibleNow": "$visible_now", "minAltitudeDeg": "$min_altitude"
                    }),
                )
                .shape(crate::shape::targets),
            ),
        ),
        read(
            "get_target_visibility",
            "Where a catalogue object stands now, when it is highest, its altitude for every hour \
             of the next 24 (UTC), rise, transit, set and the distance to the moon.",
            vec![Param::text("id", "Object id from `find_targets`, for example `M81`.").required()],
            Plan::One(step("visibility", json!({"id": "$id"})).shape(crate::shape::visibility)),
        ),
        read(
            "get_image",
            "One image from the history (the newest without `id`): its metrics and a JPEG \
             preview of at most 1024 px.",
            vec![
                Param::text(
                    "id",
                    "Image id from `get_recent_images`. Default: the newest.",
                ),
                Param::int("width", "Preview width in pixels (64-1024).")
                    .range(64.0, 1024.0)
                    .default_value(json!(1024)),
            ],
            Plan::Image,
        ),
        read(
            "get_planetarium_target",
            "The object that is selected in a connected planetarium program (Stellarium, \
             Cartes du Ciel, TheSkyX, HNSKY, C2A): coordinates, name and rotation.",
            vec![Param::choice(
                "source",
                PLANETARIUMS,
                "Program to ask. Default: the profile's preferred one.",
            )],
            one("getPlanetariumTarget", json!({"source": "$source"})),
        ),
    ]
}

fn job_and_safety_tools() -> Vec<ToolSpec> {
    let mut stop = job(
        "stop_all",
        "Emergency stop: stops the sequence, cancels every job, aborts the exposures and halts \
         all motion. It does not park the mount or close the dome; use `secure_observatory` for \
         that. Safe to repeat. Callers without a token cannot use it.",
        vec![],
        Guard::None,
        one("stopObservatory", json!({"waitS": wait()})),
    );
    stop.destructive = false;
    stop.idempotent = true;
    stop.needs_token = true;
    let mut secure = job(
        "secure_observatory",
        "Shut the observatory down for the end of the night or for bad weather: stops the \
         sequence and guiding, parks the mount, closes and parks the dome, closes the flat cover \
         and optionally warms the camera. Steps for devices that are not connected are skipped; \
         the result lists every step. A second call returns the job that is running. Moves the \
         telescope and the dome.",
        vec![Param::flag(
            "warm_camera",
            "Warm the camera at the end (holds the camera until it is warm). Default false.",
        )],
        Guard::None,
        one(
            "secureObservatory",
            json!({"body": {"warmCamera": "$warm_camera"}, "waitS": wait()}),
        ),
    );
    secure.destructive = true;
    let mut open = job(
        "open_observatory",
        "Open the observatory for a night, after `connect_equipment`: checks the safety monitor, \
         opens the dome, unparks the mount, starts tracking, lets the dome follow the mount, opens \
         the flat cover and optionally starts cooling the camera. Ends at the first step that \
         fails; the result lists every step. Exposes the telescope to the weather.",
        vec![Param::flag(
            "cool_camera",
            "Start cooling to the target temperature of the profile. Default false.",
        )],
        Guard::Sequence,
        one(
            "openObservatory",
            json!({"body": {"coolCamera": "$cool_camera"}, "waitS": wait()}),
        ),
    );
    open.default_wait = Some(55);
    vec![
        read(
            "get_job",
            "One job: state, progress, result or error. Jobs are started by the other tools. With \
             `wait_seconds` it answers when the job ends, which is the way to wait for one.",
            vec![
                Param::text("job_id", "Job id.").required(),
                Param::int(
                    "wait_seconds",
                    "Wait up to this long for the end of the job (0-55). Default 0.",
                )
                .range(0.0, 55.0),
            ],
            Plan::Job,
        ),
        read(
            "list_jobs",
            "Jobs, newest first, optionally only one state or kind.",
            vec![
                Param::choice(
                    "state",
                    &["queued", "running", "succeeded", "failed", "cancelled"],
                    "Only jobs in this state.",
                ),
                Param::text("kind", "Only jobs of this kind, for example `mount.slew`."),
                Param::int("limit", "Maximum number of jobs (1-100).")
                    .range(1.0, 100.0)
                    .default_value(json!(20)),
            ],
            one(
                "list_jobs",
                json!({"state": "$state", "kind": "$kind", "limit": "$limit"}),
            ),
        ),
        control(
            "cancel_job",
            "Cancel a queued or running job. The job stops at its next cancellation point; \
             check it with `get_job`.",
            vec![Param::text("job_id", "Id of the job to cancel.").required()],
            Guard::None,
            one("cancel_job", json!({"id": "$job_id"})),
        ),
        open,
        stop,
        secure,
    ]
}

#[allow(clippy::too_many_lines)] // A table.
fn device_tools() -> Vec<ToolSpec> {
    let seq = Guard::Sequence;
    vec![
        {
            let mut all = job(
                "connect_equipment",
                "Connect every device that the active profile names, in the right order. The guider \
                 follows with `start_guiding`.",
                vec![],
                seq,
                one("connectProfileEquipment", json!({"waitS": wait()})),
            );
            all.default_wait = Some(30);
            all
        },
        job(
            "connect_device",
            "Connect one device slot; `connect_equipment` connects all of them. Without \
             `device_id` the profile's device is used.",
            vec![
                Param::choice("device", DEVICES, "Device slot.").required(),
                Param::text(
                    "device_id",
                    "Device id from the device list. Default: the profile's. For the guider: \
                     `internal`, `phd2` or `direct`.",
                ),
            ],
            seq,
            Plan::Switch {
                arg: "device",
                cases: vec![(
                    "guider",
                    step(
                        "connectGuider",
                        json!({"body": {"source": "$device_id"}, "waitS": wait()}),
                    ),
                )],
                default: Some(step(
                    "connectDevice",
                    json!({"kind": "$device|kebab", "body": {"deviceId": "$device_id"}, "waitS": wait()}),
                )),
            },
        ),
        control(
            "disconnect_device",
            "Disconnect a device slot.",
            vec![Param::choice("device", DEVICES, "Device slot.").required()],
            seq,
            Plan::Switch {
                arg: "device",
                cases: vec![("guider", step("disconnectGuider", json!({})))],
                default: Some(step("disconnectDevice", json!({"kind": "$device|kebab"}))),
            },
        ),
        {
            let mut capture = job(
                "capture_image",
                "Take one exposure and return the job, the star metrics (HFR, star count, \
                 eccentricity) and a JPEG preview of at most 1024 px. Without `save` the frame \
                 is a snapshot that is analysed but not written to disk. Holds the camera.",
                vec![
                    Param::num("exposure_seconds", "Exposure time in seconds (0.0001-3600).")
                        .required()
                        .range(0.0001, 3600.0),
                    Param::text(
                        "filter",
                        "Filter name as in the filter wheel. Omit to keep the current filter.",
                    ),
                    Param::int("gain", "Camera gain (driver units).").range(0.0, 100_000.0),
                    Param::int("offset", "Camera offset (driver units).").range(0.0, 100_000.0),
                    Param::int("binning", "Symmetric binning factor (1-4).").range(1.0, 4.0),
                    Param::text("target_name", "Name of the target, for the file and the report."),
                    Param::flag("save", "Save the frame as a LIGHT frame. Default false.")
                        .default_value(json!(false)),
                ],
                seq,
                Plan::Capture,
            );
            capture.destructive = false;
            capture
        },
        job(
            "cool_camera",
            "Cool the camera to a target temperature over a ramp. Holds the camera for the ramp.",
            vec![
                Param::num(
                    "target_celsius",
                    "Target sensor temperature in degrees C (-50 to 30).",
                )
                .required()
                .range(-50.0, 30.0),
                Param::num(
                    "duration_minutes",
                    "Ramp duration in minutes (0-60). Default: the profile's.",
                )
                .range(0.0, 60.0),
            ],
            seq,
            one(
                "startCameraCooling",
                json!({"body": {"targetC": "$target_celsius", "durationS": "$duration_minutes*60"}, "waitS": wait()}),
            ),
        ),
        job(
            "warm_camera",
            "Warm the camera to ambient over a ramp and switch the cooler off. Holds the camera \
             for the ramp.",
            vec![Param::num(
                "duration_minutes",
                "Ramp duration in minutes (0-60). Default: the profile's.",
            )
            .range(0.0, 60.0)],
            seq,
            one(
                "startCameraWarming",
                json!({"body": {"durationS": "$duration_minutes*60"}, "waitS": wait()}),
            ),
        ),
        job(
            "move_focuser",
            "Move the focuser to an absolute position in steps.",
            vec![Param::int("position", "Target position in steps (>= 0).")
                .required()
                .range(0.0, 10_000_000.0)],
            seq,
            one(
                "moveFocuser",
                json!({"body": {"position": "$position"}, "waitS": wait()}),
            ),
        ),
        {
            let mut af = job(
                "run_autofocus",
                "Run autofocus with the profile's settings on the current filter. Takes one to \
                 several minutes; the result holds the final position and HFR. Holds the camera \
                 and the focuser.",
                vec![],
                seq,
                one("startAutofocus", json!({"body": {}, "waitS": wait()})),
            );
            af.default_wait = Some(10);
            af
        },
        job(
            "change_filter",
            "Select a filter by name or by zero-based slot.",
            vec![
                Param::text("name", "Filter name, for example `Ha`. Not with `position`."),
                Param::int("position", "Zero-based slot. Not with `name`.").range(0.0, 100.0),
            ],
            seq,
            one(
                "selectFilter",
                json!({"body": {"filter": "$name", "slot": "$position"}, "waitS": wait()}),
            ),
        ),
        job(
            "move_rotator",
            "Move the rotator to a position angle in degrees.",
            vec![
                Param::num("position", "Target angle in degrees, 0 <= position < 360.")
                    .required()
                    .range(0.0, 359.999_999),
                Param::flag(
                    "mechanical",
                    "Move to the mechanical position instead of the sky angle. Default false.",
                ),
            ],
            seq,
            Plan::Switch {
                arg: "mechanical",
                cases: vec![(
                    "true",
                    step(
                        "moveRotatorMechanical",
                        json!({"body": {"angleDeg": "$position"}, "waitS": wait()}),
                    ),
                )],
                default: Some(step(
                    "moveRotator",
                    json!({"body": {"angleDeg": "$position"}, "waitS": wait()}),
                )),
            },
        ),
        job(
            "control_flat_device",
            "Open or close the flat device's cover, switch its light, or set the brightness.",
            vec![
                Param::choice(
                    "action",
                    &[
                        "open_cover",
                        "close_cover",
                        "light_on",
                        "light_off",
                        "set_brightness",
                    ],
                    "What to do.",
                )
                .required(),
                Param::int(
                    "brightness",
                    "Brightness for `set_brightness`, within the device's range.",
                )
                .range(0.0, 1_000_000.0),
            ],
            seq,
            Plan::Switch {
                arg: "action",
                cases: vec![
                    (
                        "open_cover",
                        step("openFlatDeviceCover", json!({"waitS": wait()})),
                    ),
                    (
                        "close_cover",
                        step("closeFlatDeviceCover", json!({"waitS": wait()})),
                    ),
                    (
                        "light_on",
                        step("setFlatDeviceLight", json!({"body": {"enabled": true}})),
                    ),
                    (
                        "light_off",
                        step("setFlatDeviceLight", json!({"body": {"enabled": false}})),
                    ),
                    (
                        "set_brightness",
                        step(
                            "setFlatDeviceBrightness",
                            json!({"body": {"brightness": "$brightness"}}),
                        ),
                    ),
                ],
                default: None,
            },
        ),
        job(
            "control_dome",
            "Control the dome or roll-off roof: open or close the shutter, follow the mount or \
             not, park, find home, slew to an azimuth, sync the azimuth, or stop. Opening exposes the telescope to the \
             weather; closing can hit a telescope that points low. Check `get_status` first.",
            vec![
                Param::choice(
                    "action",
                    &[
                        "open_shutter",
                        "close_shutter",
                        "follow_mount",
                        "stop_following",
                        "park",
                        "find_home",
                        "slew_to_azimuth",
                        "sync_azimuth",
                        "stop",
                    ],
                    "What to do.",
                )
                .required(),
                Param::num(
                    "azimuth",
                    "Azimuth in degrees (0 <= azimuth < 360) for `slew_to_azimuth` and `sync_azimuth`.",
                )
                .range(0.0, 359.999_999),
            ],
            seq,
            Plan::Switch {
                arg: "action",
                cases: vec![
                    (
                        "open_shutter",
                        step("openDomeShutter", json!({"waitS": wait()})),
                    ),
                    (
                        "close_shutter",
                        step("closeDomeShutter", json!({"waitS": wait()})),
                    ),
                    (
                        "follow_mount",
                        step("setDomeFollowing", json!({"body": {"enabled": true}})),
                    ),
                    (
                        "stop_following",
                        step("setDomeFollowing", json!({"body": {"enabled": false}})),
                    ),
                    ("park", step("parkDome", json!({"waitS": wait()}))),
                    ("find_home", step("homeDome", json!({"waitS": wait()}))),
                    (
                        "slew_to_azimuth",
                        step(
                            "slewDome",
                            json!({"body": {"azimuthDeg": "$azimuth"}, "waitS": wait()}),
                        ),
                    ),
                    (
                        "sync_azimuth",
                        step("syncDome", json!({"body": {"azimuthDeg": "$azimuth"}})),
                    ),
                    ("stop", step("stopDome", json!({}))),
                ],
                default: None,
            },
        ),
        control(
            "set_switch",
            "Set the value of one switch channel (0 or 1 for on/off switches).",
            vec![
                Param::text("channel_id", "Channel id as listed in `get_status`.").required(),
                Param::num("value", "New value within the channel's range.").required(),
            ],
            seq,
            one(
                "setSwitchChannel",
                json!({"id": "$channel_id", "body": {"value": "$value"}}),
            ),
        ),
        job(
            "slew_mount",
            "Slew the mount to J2000 coordinates (plain goto: no plate solving). The mount must \
             be connected and unparked. A target below the horizon is refused unless `force` \
             (admin). Moves the telescope.",
            vec![
                Param::ra(
                    "ra",
                    "J2000 right ascension in HOURS: a number like 5.5881 or `5:35:17`.",
                )
                .required(),
                Param::dec(
                    "dec",
                    "J2000 declination in DEGREES: a number like -5.391 or `-5:23:28`.",
                )
                .required(),
            ],
            seq,
            one(
                "slewMount",
                json!({"body": {"target": {"raDeg": "$ra*15", "decDeg": "$dec"}, "guard": "$guarded"}, "waitS": wait()}),
            ),
        ),
        job(
            "park_mount",
            "Move the mount to its park position. Guiding should be stopped first.",
            vec![],
            seq,
            one("parkMount", json!({"waitS": wait()})),
        ),
        control(
            "unpark_mount",
            "Unpark the mount so that it can slew and track.",
            vec![],
            seq,
            one("unparkMount", json!({})),
        ),
        job(
            "home_mount",
            "Find the mount's home position.",
            vec![],
            seq,
            one("homeMount", json!({"waitS": wait()})),
        ),
        control(
            "set_tracking",
            "Start sidereal tracking or stop tracking.",
            vec![Param::flag("enabled", "True to track, false to stop.").required()],
            seq,
            Plan::Switch {
                arg: "enabled",
                cases: vec![
                    (
                        "true",
                        step("setMountTracking", json!({"body": {"mode": "sidereal"}})),
                    ),
                    (
                        "false",
                        step("setMountTracking", json!({"body": {"mode": "stopped"}})),
                    ),
                ],
                default: None,
            },
        ),
        plate_solve(),
        center_target(),
    ]
}

fn plate_solve() -> ToolSpec {
    let capture = json!({"exposureS": "$exposure_seconds", "binning": "$binning"});
    job(
        "plate_solve",
        "Take one exposure at the current position and plate solve it. With `sync` the mount is \
         synced to the solution. Holds the camera, and the mount with `sync`.",
        vec![
            Param::flag(
                "sync",
                "Sync the mount to the solved position. Default false.",
            ),
            Param::num(
                "exposure_seconds",
                "Exposure of the solving frame (0.01-60).",
            )
            .range(0.01, 60.0)
            .default_value(json!(3.0)),
            Param::int("binning", "Binning of the solving frame (1-4).").range(1.0, 4.0),
        ],
        Guard::Sequence,
        Plan::Switch {
            arg: "sync",
            cases: vec![(
                "true",
                step(
                    "solveAndSync",
                    json!({"body": {"capture": capture.clone()}, "waitS": wait()}),
                ),
            )],
            default: Some(step(
                "captureAndSolve",
                json!({"body": {"capture": capture}, "waitS": wait()}),
            )),
        },
    )
}

fn center_target() -> ToolSpec {
    job(
        "center_target",
        "Slew to J2000 coordinates and refine the pointing with plate solutions until the field \
         is within tolerance. A target below the horizon is refused unless `force` (admin). \
         Holds the camera, mount and solver.",
        vec![
            Param::ra("ra", "J2000 right ascension in HOURS.").required(),
            Param::dec("dec", "J2000 declination in DEGREES.").required(),
            Param::num(
                "exposure_seconds",
                "Exposure of the solving frames (0.01-60).",
            )
            .range(0.01, 60.0)
            .default_value(json!(3.0)),
            Param::num(
                "tolerance_arcsec",
                "Accepted pointing error in arcseconds. Default 30.",
            )
            .range(1.0, 3600.0),
        ],
        Guard::Sequence,
        one(
            "centerObservatory",
            json!({
                "body": {
                    "target": {"raDeg": "$ra*15", "decDeg": "$dec"},
                    "capture": {"exposureS": "$exposure_seconds"},
                    "toleranceArcsec": "$tolerance_arcsec",
                    "guard": "$guarded"
                },
                "waitS": wait()
            }),
        ),
    )
}

fn guiding_tools() -> Vec<ToolSpec> {
    vec![
        job(
            "start_guiding",
            "Start guiding and wait for the settle. Connects the guider and calibrates first when \
             needed.",
            vec![
                Param::flag(
                    "force_calibration",
                    "Discard the calibration and calibrate again. Default false.",
                )
                .default_value(json!(false)),
            ],
            Guard::Sequence,
            Plan::Guide(step(
                "startGuiding",
                json!({"body": {"forceCalibration": "$force_calibration"}, "waitS": wait()}),
            )),
        ),
        control(
            "stop_guiding",
            "Stop guiding and looping.",
            vec![],
            Guard::None,
            one("stopGuiding", json!({})),
        ),
        job(
            "dither",
            "Dither the guide star and wait for the guider to settle.",
            vec![
                Param::num(
                    "pixels",
                    "Largest dither in guide pixels. Default: the profile's.",
                )
                .range(0.1, 100.0),
                Param::flag("ra_only", "Dither along RA only."),
            ],
            Guard::Sequence,
            one(
                "ditherGuider",
                json!({"body": {"pixels": "$pixels", "raOnly": "$ra_only"}, "waitS": wait()}),
            ),
        ),
        read(
            "get_guider_report",
            "The guider's state (guiding, RMS, star, calibration, alerts) and its newest steps.",
            vec![
                Param::int("steps", "Number of newest guide steps (1-200).")
                    .range(1.0, 200.0)
                    .default_value(json!(20)),
            ],
            Plan::Merge(vec![
                ("state", step("getGuider", json!({}))),
                (
                    "history",
                    step("getGuiderHistory", json!({"limit": "$steps"}))
                        .shape(crate::shape::guide_steps),
                ),
            ]),
        ),
        read(
            "get_guiding_coach_report",
            "The Guiding Coach's status and its newest report cards.",
            vec![
                Param::int("history", "Number of stored report cards (1-10).")
                    .range(1.0, 10.0)
                    .default_value(json!(3)),
            ],
            Plan::Merge(vec![
                ("status", step("getGuidingCoach", json!({}))),
                (
                    "history",
                    step("getGuidingCoachHistory", json!({"max": "$history"})),
                ),
            ]),
        ),
        read(
            "list_guide_incidents",
            "Guiding incidents (lost stars, jumps) the guider recorded, newest first.",
            vec![],
            one("getGuideIncidents", json!({})),
        ),
        read(
            "get_guide_incident",
            "One guiding incident: what happened, the diagnosis with its evidence, and the \
             equipment. The single guide frames are in the operation `getGuideIncident`.",
            vec![Param::text("id", "Incident id from `list_guide_incidents`.").required()],
            Plan::One(step("getGuideIncident", json!({"id": "$id"})).without(&["frames"])),
        ),
    ]
}

#[allow(clippy::too_many_lines)] // A table.
fn sequence_tools() -> Vec<ToolSpec> {
    let mut start = job(
        "start_sequence",
        "Start the loaded sequence. It runs as a job; this call returns after `wait_seconds` \
         with the running job.",
        vec![Param::flag(
            "skip_validation",
            "Start although the preliminary checks report issues. Default false.",
        )],
        Guard::None,
        one(
            "startSequence",
            json!({"body": {"skipValidation": "$skip_validation"}, "waitS": wait()}),
        ),
    );
    start.default_wait = Some(2);
    let mut resume = job(
        "resume_sequence",
        "Continue the interrupted sequence (`get_interrupted_sequence`). This connects the \
         equipment, needs a safe reading of the safety monitor, slews to the target, centers it \
         and goes on with the interrupted item. Ask the user first: the telescope moves. A \
         parked mount is not unparked. It runs as a job; this call returns after `wait_seconds` \
         with the running job.",
        vec![],
        Guard::None,
        one("resumeSequence", json!({"waitS": wait()})),
    );
    resume.default_wait = Some(2);
    vec![
        read(
            "get_sequence",
            "The loaded sequence: its run state and its tree.",
            vec![],
            Plan::Merge(vec![
                ("state", step("getSequencerState", json!({}))),
                ("tree", step("getSequencerTree", json!({}))),
            ]),
        ),
        read(
            "list_saved_sequences",
            "Saved sequences with their ids.",
            vec![],
            one("list_sequences", json!({})),
        ),
        read(
            "list_target_templates",
            "Saved sequence templates with their ids.",
            vec![],
            one("list_templates", json!({})),
        ),
        control(
            "load_sequence",
            "Load a saved sequence into the sequencer (replaces the loaded one).",
            vec![Param::text("id", "Id from `list_saved_sequences`.").required()],
            Guard::Sequence,
            Plan::Chain(vec![
                step("get_sequence", json!({"id": "$id"})).bind("saved"),
                step("loadSequence", json!({"body": "@saved/data"})),
            ]),
        ),
        control(
            "add_target",
            "Build a sequence for one target and load it, replacing the loaded sequence. For \
             several targets use `call_operation` with `buildSequence`.",
            vec![
                Param::text("name", "Target name, for example `M 42`.").required(),
                Param::ra("ra", "J2000 right ascension in HOURS.").required(),
                Param::dec("dec", "J2000 declination in DEGREES.").required(),
                Param::num("exposure_seconds", "Exposure of each frame (0.0001-3600).")
                    .required()
                    .range(0.0001, 3600.0),
                Param::int("count", "Number of frames (1-1000).")
                    .required()
                    .range(1.0, 1000.0),
                Param::text("filter", "Filter name. Omit for no filter change."),
                Param::int("gain", "Camera gain.").range(0.0, 100_000.0),
                Param::int("offset", "Camera offset.").range(0.0, 100_000.0),
                Param::int("binning", "Binning (1-4).").range(1.0, 4.0),
                Param::choice(
                    "acquisition",
                    &["center", "slew", "none"],
                    "How the target is acquired: slew and plate solve, slew only, or neither. Default center.",
                )
                .default_value(json!("center")),
                Param::int("dither_every", "Dither after every N frames (0 = never, at most 32).")
                    .range(0.0, 32.0),
                Param::flag("meridian_flip", "Add a meridian-flip trigger. Default true.")
                    .default_value(json!(true)),
            ],
            Guard::Sequence,
            Plan::Chain(vec![
                step(
                    "buildSequence",
                    json!({"body": {
                        "targets": [{
                            "name": "$name",
                            "coordinates": {"raDeg": "$ra*15", "decDeg": "$dec"},
                            "plan": {"rows": [{
                                "exposureS": "$exposure_seconds", "count": "$count",
                                "filter": "$filter", "gain": "$gain", "offset": "$offset",
                                "binning": "$binning"
                            }]}
                        }],
                        "options": {
                            "acquisition": "$acquisition",
                            "ditherEvery": "$dither_every",
                            "meridianFlip": "$meridian_flip"
                        }
                    }}),
                )
                .bind("built"),
                step("loadSequence", json!({"body": "@built"})),
            ]),
        ),
        control(
            "clear_targets",
            "Replace the loaded sequence with an empty one.",
            vec![],
            Guard::Sequence,
            Plan::Chain(vec![
                step("buildSequence", json!({"body": {"targets": []}})).bind("built"),
                step("loadSequence", json!({"body": "@built"})),
            ]),
        ),
        control(
            "save_sequence",
            "Save the loaded sequence under a name.",
            vec![Param::text("name", "Name of the saved sequence.").required()],
            Guard::None,
            Plan::Chain(vec![
                step("getSequencerTree", json!({})).bind("tree"),
                step(
                    "create_sequence",
                    json!({"body": {"name": "$name", "data": "@tree"}}),
                ),
            ]),
        ),
        start,
        read(
            "get_interrupted_sequence",
            "The sequence that a restart of the daemon interrupted (`offer`, or null): when it was \
             stored, how far it got, the item and target it goes on with, and whether continuing \
             moves the mount. Nothing moves until `resume_sequence`.",
            vec![],
            one("getSequenceResume", json!({})),
        ),
        resume,
        control(
            "stop_sequence",
            "Stop the running sequence.",
            vec![],
            Guard::None,
            one("stopSequence", json!({})),
        ),
        control(
            "reset_sequence",
            "Clear the run state of the loaded sequence. Refused while it runs.",
            vec![],
            Guard::None,
            one("resetSequence", json!({})),
        ),
    ]
}

fn platform_tools() -> Vec<ToolSpec> {
    let mut site = job(
        "sync_site",
        "Set the observing site from a source: given coordinates (`device`), the GNSS receiver \
         or a planetarium program. A move of more than the configured distance needs \
         `accept_far_move`. Admin only.",
        vec![
            Param::choice(
                "source",
                &["device", "gnss", "planetarium", "mount"],
                "Position source.",
            )
            .required(),
            Param::num("latitude_deg", "Latitude for source `device`.").range(-90.0, 90.0),
            Param::num("longitude_deg", "Longitude for source `device`.").range(-180.0, 180.0),
            Param::num("elevation_m", "Elevation in metres for source `device`.")
                .range(-500.0, 9000.0),
            Param::choice(
                "planetarium",
                PLANETARIUMS,
                "Program for source `planetarium`.",
            ),
            Param::flag(
                "accept_far_move",
                "Accept a move beyond the configured distance. Ask the user first.",
            )
            .default_value(json!(false)),
        ],
        Guard::None,
        one(
            "syncSite",
            json!({
                "body": {
                    "source": "$source", "latitudeDeg": "$latitude_deg",
                    "longitudeDeg": "$longitude_deg", "elevationM": "$elevation_m",
                    "planetarium": "$planetarium", "confirm": "$accept_far_move"
                },
                "waitS": wait()
            }),
        ),
    );
    site.scope = Scope::Admin;
    let mut time = control(
        "sync_time",
        "Set the daemon's clock from a source: the client's UTC or the GNSS receiver. Admin only.",
        vec![
            Param::choice("source", &["client", "gnss", "mount"], "Time source.").required(),
            Param::text("utc", "The current UTC, RFC 3339 (source `client`)."),
            Param::choice(
                "mode",
                &["auto", "host", "offset"],
                "`offset` keeps a daemon clock offset; `host` sets the host clock when allowed. Default auto.",
            ),
            Param::flag("force", "Sync although an exposure or a sequence runs."),
        ],
        Guard::None,
        one(
            "syncTime",
            json!({"body": {"source": "$source", "utc": "$utc", "mode": "$mode", "force": "$force"}}),
        ),
    );
    time.scope = Scope::Admin;
    vec![
        site,
        time,
        job(
            "test_notification_channel",
            "Send a test message through a notification channel.",
            vec![Param::text("channel_id", "Channel id.").required()],
            Guard::None,
            one(
                "testNotificationChannel",
                json!({"id": "$channel_id", "waitS": wait()}),
            ),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn names_are_unique_and_valid() {
        let mut seen = HashSet::new();
        for spec in specs() {
            assert!(seen.insert(spec.name), "{} repeats", spec.name);
            assert!(
                spec.name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'_'),
                "{}",
                spec.name
            );
            assert!(spec.description.len() > 1);
            // The server takes `confirm` for its own question, so a tool would never see it.
            assert!(
                spec.params.iter().all(|param| param.name != "confirm"),
                "{}",
                spec.name
            );
        }
    }

    #[test]
    fn every_pins_tool_is_mapped_or_explained() {
        const PINS: [&str; 48] = [
            "move_rotator",
            "control_flat_device",
            "control_dome",
            "capture_image",
            "cool_camera",
            "warm_camera",
            "find_targets",
            "connect_device",
            "disconnect_device",
            "get_events",
            "move_focuser",
            "run_autofocus",
            "change_filter",
            "get_guider_report",
            "get_guiding_coach_report",
            "list_guide_incidents",
            "get_guide_incident",
            "start_guiding",
            "stop_guiding",
            "set_switch",
            "get_job",
            "list_jobs",
            "cancel_job",
            "read_log",
            "slew_mount",
            "park_mount",
            "unpark_mount",
            "home_mount",
            "set_tracking",
            "plan_targets",
            "plate_solve",
            "center_target",
            "secure_observatory",
            "get_sequence",
            "list_saved_sequences",
            "list_target_templates",
            "load_sequence",
            "add_target",
            "clear_targets",
            "save_sequence",
            "start_sequence",
            "stop_sequence",
            "reset_sequence",
            "get_session_summary",
            "get_status",
            "get_recent_images",
            "stop_all",
            "get_system_health",
        ];
        let names: HashSet<&str> = specs().iter().map(|s| s.name).collect();
        let unmapped: HashSet<&str> = UNMAPPED_PINS_TOOLS.iter().map(|(n, _)| *n).collect();
        for tool in PINS {
            assert!(
                names.contains(tool) != unmapped.contains(tool),
                "{tool} must be exactly one of mapped and unmapped"
            );
        }
        for tool in [
            "connect_equipment",
            "open_observatory",
            "dither",
            "get_image",
            "get_night",
            "sync_site",
            "sync_time",
            "get_planetarium_target",
            "test_notification_channel",
            "stop_all",
        ] {
            assert!(names.contains(tool), "{tool}");
        }
    }
}
