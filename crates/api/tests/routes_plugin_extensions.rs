// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Sequence items (P1 T169) and settings sections (T170) of plugins over real HTTP, with the fake
//! plugin of `ferrosky-app`.

mod plugin_support;

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use ferrosky_app::plugins::PluginError;
use plugin_support::{ID, Rig, package_with};
use reqwest::Method;
use serde_json::{Value, json};
use uuid::Uuid;

const EXTENSIONS: &str = r#"
[[extensions.instructions]]
kind = "go"
name = "Go"
[extensions.instructions.settings]
type = "object"
additionalProperties = false
required = ["steps"]
[extensions.instructions.settings.properties]
steps = { type = "integer", minimum = 1, maximum = 9 }
label = { type = "string", default = "plain" }

[[extensions.instructions]]
kind = "fail"
name = "Fail"
[[extensions.instructions]]
kind = "die"
name = "Die"
[[extensions.instructions]]
kind = "wait"
name = "Wait"
[[extensions.instructions]]
kind = "stuck"
name = "Stuck"
[[extensions.instructions]]
kind = "unserved"
name = "Not registered"

[[extensions.triggers]]
kind = "due"
name = "Due"
[extensions.triggers.settings]
type = "object"
[extensions.triggers.settings.properties]
fire = { type = "boolean", default = false }
[[extensions.triggers]]
kind = "broken"
name = "Broken"
[[extensions.triggers]]
kind = "slow"
name = "Slow"

[extensions.settings]
[extensions.settings.schema]
type = "object"
additionalProperties = false
[extensions.settings.schema.properties]
apiKey = { type = "string", title = "Key", x-ferrosky-secret = true }
level = { type = "integer", minimum = 1, maximum = 5, default = 2 }
"#;
const MODE: &str = "instructions=go,fail,die,wait,stuck\ntriggers=due,broken,slow\nsettings=true";
const SECRET: &str = "s3cret-Value-4711";

async fn rig() -> Rig {
    let rig = Rig::new().await;
    rig.install_package(&package_with(ID, "1.0.0", ">=0.1", EXTENSIONS, MODE))
        .await;
    registered(&rig).await;
    rig
}

/// Poll until `check` holds, at most `limit`.
async fn until<F: Future<Output = bool>>(limit: Duration, what: &str, check: impl Fn() -> F) {
    let end = Instant::now() + limit;
    while !check().await {
        assert!(Instant::now() < end, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn registered(rig: &Rig) {
    until(Duration::from_secs(20), "the plugin registers", || async {
        rig.core
            .plugins()
            .channel(ID)
            .is_some_and(|channel| channel.registered().is_some())
    })
    .await;
}

async fn call(rig: &Rig, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
    let bytes = body.map(|body| bytes::Bytes::from(body.to_string()));
    let media = if method == Method::PATCH && path.ends_with("/settings") {
        "application/merge-patch+json"
    } else {
        "application/json"
    };
    let answer = rig
        .admin
        .outcome(
            method,
            path,
            &[],
            bytes.map(|bytes| (media, bytes)),
            Duration::from_secs(30),
        )
        .await
        .unwrap();
    let value = serde_json::from_slice(&answer.body).unwrap_or_default();
    (answer.status, value)
}

async fn get(rig: &Rig, path: &str) -> Value {
    let (status, value) = call(rig, Method::GET, path, None).await;
    assert_eq!(status, 200, "{path}: {value}");
    value
}

async fn post(rig: &Rig, path: &str, body: Value) -> (u16, Value) {
    call(rig, Method::POST, path, Some(body)).await
}

#[allow(clippy::needless_pass_by_value, reason = "called with json! literals")]
fn item(kind: &str, params: Value) -> Value {
    json!({"id": Uuid::new_v4(), "kind": format!("plugin.{ID}.{kind}"), "params": params})
}

fn document(items: &[Value], triggers: &[Value]) -> Value {
    json!({"format": "ferrosky.sequence", "version": 1, "root": {
        "id": Uuid::new_v4(), "kind": "container.sequential", "items": [{
            "id": Uuid::new_v4(), "kind": "container.deepSkyObject",
            "params": {"name": "M31", "target": {"raDeg": 10.7, "decDeg": 41.3}},
            "items": items, "triggers": triggers,
        }]
    }})
}

async fn load(rig: &Rig, items: &[Value], triggers: &[Value]) {
    let (status, value) = post(rig, "/sequencer/load", document(items, triggers)).await;
    assert_eq!(status, 200, "{value}");
}

async fn start(rig: &Rig) {
    let (status, value) = post(rig, "/sequencer/start", json!({})).await;
    assert_eq!(status, 202, "{value}");
}

async fn status_is(rig: &Rig, status: &str) {
    until(Duration::from_secs(20), status, || async {
        get(rig, "/sequencer/state").await["status"] == status
    })
    .await;
}

async fn node(rig: &Rig, item: &Value) -> Value {
    let id = item["id"].as_str().unwrap();
    get(rig, &format!("/sequencer/nodes/{id}")).await["state"].clone()
}

async fn released(rig: &Rig) {
    until(Duration::from_secs(5), "the plugin is released", || async {
        !rig.core.plugins().in_use(ID)
    })
    .await;
}

async fn plugin_state(rig: &Rig) -> Value {
    get(rig, &format!("/plugins/{ID}/api/state")).await
}

#[tokio::test(flavor = "multi_thread")]
async fn items_run_with_settings_context_progress_and_triggers() {
    let rig = rig().await;
    let types = get(&rig, "/sequencer/item-types").await;
    let find = |kind: &str| {
        let kind = format!("plugin.{ID}.{kind}");
        let mut types = types.as_array().unwrap().iter();
        types.find(|entry| entry["kind"] == kind).unwrap().clone()
    };
    let go = find("go");
    assert_eq!(go["groupName"], "Fake Plugin");
    assert_eq!(go["displayName"], "Go");
    assert_eq!(go["availability"]["status"], "available");
    assert_eq!(go["expressionParams"], json!(["steps"]));
    assert_eq!(find("unserved")["availability"]["status"], "unavailable");
    assert_eq!(find("due")["category"], "trigger");

    let go = item("go", json!({"steps": {"expr": "1 + 2"}}));
    let wait = item("wait", json!({}));
    let mut due = item("due", json!({"fire": true}));
    let stage = json!({"id": Uuid::new_v4(), "kind": "container.sequential", "items": []});
    due["items"] = json!([stage]);
    let idle = item("due", json!({}));
    let triggers = [due.clone(), idle.clone()];
    load(&rig, &[go.clone(), wait.clone()], &triggers).await;
    assert!(!rig.core.plugins().in_use(ID));
    start(&rig).await;
    until(Duration::from_secs(10), "progress", || async {
        node(&rig, &wait).await["detail"] == "50 % half way"
    })
    .await;
    assert_eq!(node(&rig, &go).await["status"], "finished");
    assert_eq!(node(&rig, &stage).await["status"], "finished");
    assert_eq!(node(&rig, &idle).await, Value::Null);

    // The plugin cannot go away under the sequence.
    assert_eq!(get(&rig, &format!("/plugins/{ID}")).await["inUse"], true);
    for action in ["stop", "start", "disable"] {
        let (status, value) = post(&rig, &format!("/plugins/{ID}/{action}"), json!({})).await;
        assert_eq!(
            (status, &value["reason"]),
            (409, &json!("plugin-in-use")),
            "{action}"
        );
    }

    let began = Instant::now();
    post(&rig, "/sequencer/stop", json!({})).await;
    status_is(&rig, "stopped").await;
    assert!(began.elapsed() < Duration::from_secs(5));
    assert_eq!(node(&rig, &wait).await["status"], "skipped");
    released(&rig).await;

    let state = plugin_state(&rig).await;
    let calls = state["calls"].as_array().unwrap();
    let run = calls.iter().find(|call| call["kind"] == "go").unwrap();
    assert_eq!(run["settings"], json!({"steps": 3, "label": "plain"}));
    let context = &run["context"];
    assert_eq!(context["itemId"], go["id"]);
    assert_eq!(context["target"]["name"], "M31");
    assert_eq!(context["target"]["coordinates"]["raDeg"], 10.7);
    assert!(context["runId"].is_string() && context["containerId"].is_string());
    let asked = calls.iter().find(|call| call["kind"] == "due").unwrap();
    assert_eq!(asked["context"]["triggerId"], due["id"]);
    assert_eq!(asked["context"]["itemId"], go["id"]);
    assert_eq!(calls.last().unwrap()["kind"], "cancel");
    rig.done().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn failures_and_a_crash_end_the_item_and_release_the_plugin() {
    let rig = rig().await;
    for (kind, error) in [
        ("fail", "Fake Plugin: no luck"),
        (
            "die",
            "the plugin stopped while the instruction was running",
        ),
    ] {
        let bad = item(kind, json!({}));
        load(&rig, std::slice::from_ref(&bad), &[]).await;
        start(&rig).await;
        status_is(&rig, "failed").await;
        let state = node(&rig, &bad).await;
        assert_eq!(state["status"], "failed", "{kind}");
        assert!(state["error"].as_str().unwrap().contains(error), "{state}");
        released(&rig).await;
    }
    // The supervisor brings it back, and the next run works.
    until(Duration::from_secs(20), "the restart", || async {
        let types = get(&rig, &format!("/sequencer/item-types/plugin.{ID}.go")).await;
        types["availability"]["status"] == "available"
    })
    .await;
    load(&rig, &[item("go", json!({"steps": 1}))], &[]).await;
    start(&rig).await;
    status_is(&rig, "finished").await;
    rig.done().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_that_does_not_answer_holds_nothing_up() {
    let rig = rig().await;
    let slow = item("slow", json!({}));
    let broken = item("broken", json!({}));
    let go = item("go", json!({"steps": 1}));
    load(
        &rig,
        std::slice::from_ref(&go),
        &[slow.clone(), broken.clone()],
    )
    .await;
    let began = Instant::now();
    start(&rig).await;
    status_is(&rig, "finished").await;
    let took = began.elapsed();
    assert!(
        took >= Duration::from_secs(2) && took < Duration::from_secs(8),
        "{took:?}"
    );
    assert_eq!(node(&rig, &go).await["status"], "finished");
    for (trigger, text) in [
        (&slow, "did not answer within 2 s"),
        (&broken, "no reading"),
    ] {
        let state = node(&rig, trigger).await;
        assert_eq!(state["status"], "failed");
        assert!(state["error"].as_str().unwrap().contains(text), "{state}");
    }

    let stuck = item("stuck", json!({}));
    load(&rig, std::slice::from_ref(&stuck), &[]).await;
    start(&rig).await;
    until(Duration::from_secs(10), "the item runs", || async {
        node(&rig, &stuck).await["detail"].is_string()
    })
    .await;
    let began = Instant::now();
    post(&rig, "/sequencer/stop", json!({})).await;
    status_is(&rig, "stopped").await;
    let took = began.elapsed();
    assert!(
        took >= Duration::from_secs(9) && took < Duration::from_secs(14),
        "{took:?}"
    );
    let state = node(&rig, &stuck).await;
    assert_eq!(state["status"], "failed");
    assert!(
        state["error"].as_str().unwrap().contains("within 10 s"),
        "{state}"
    );
    released(&rig).await;
    rig.done().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_document_outlives_its_plugin_but_does_not_start() {
    let rig = rig().await;
    let params = json!({"steps": 2, "z": [1, {"b": null}], "a": 1.5});
    let kept = json!({"id": Uuid::new_v4(), "kind": "plugin.gone-plugin.x_y", "params": params});
    load(&rig, std::slice::from_ref(&kept), &[]).await;
    let tree = get(&rig, "/sequencer/tree").await;
    let found = &tree["root"]["items"][0]["items"][0];
    assert_eq!((&found["kind"], &found["params"]), (&kept["kind"], &params));
    let (status, saved) = post(
        &rig,
        "/sequences",
        json!({"name": "Kept", "data": tree.clone()}),
    )
    .await;
    assert_eq!(status, 201, "{saved}");
    let id = saved["id"].as_str().unwrap();
    assert_eq!(get(&rig, &format!("/sequences/{id}")).await["data"], tree);

    let refused = |value: Value| {
        let first = &value["errors"][0];
        assert_eq!(first["pointer"], "/root/items/0/items/0", "{value}");
        (
            value["code"].as_str().unwrap().to_owned(),
            value["reason"].as_str().unwrap_or_default().to_owned(),
            first["message"].as_str().unwrap().to_owned(),
        )
    };
    let (status, value) = post(&rig, "/sequencer/start", json!({})).await;
    assert_eq!(status, 422);
    assert_eq!(value["reasonArgs"]["plugin"], "gone-plugin", "{value}");
    let (code, reason, message) = refused(value);
    assert_eq!(
        (code.as_str(), reason.as_str()),
        ("validation-failed", "sequence-plugin-missing")
    );
    assert!(message.contains("plugin `gone-plugin` is not installed"));

    load(&rig, &[item("unserved", json!({}))], &[]).await;
    let (_, value) = post(&rig, "/sequencer/start", json!({})).await;
    assert_eq!(refused(value).1, "sequence-plugin-unavailable");
    assert!(
        !rig.core.plugins().in_use(ID),
        "a refused start holds nothing"
    );

    // A value that breaks the item's schema; an expression is checked when it runs.
    load(&rig, &[item("go", json!({"steps": 10}))], &[]).await;
    let (status, value) = post(&rig, "/sequencer/start", json!({})).await;
    assert_eq!(status, 422);
    let text = value["errors"][0]["message"].as_str().unwrap();
    assert!(text.contains("steps"), "{text}");
    let late = item("go", json!({"steps": {"expr": "5 * 5"}}));
    load(&rig, std::slice::from_ref(&late), &[]).await;
    start(&rig).await;
    status_is(&rig, "failed").await;
    let state = node(&rig, &late).await;
    assert!(
        state["error"].as_str().unwrap().contains("steps"),
        "{state}"
    );
    released(&rig).await;

    rig.core.plugins().stop(ID).await.unwrap();
    load(&rig, &[item("go", json!({"steps": 1}))], &[]).await;
    let (_, value) = post(&rig, "/sequencer/start", json!({})).await;
    let (_, reason, message) = refused(value);
    assert_eq!(reason, "sequence-plugin-unavailable");
    assert!(message.contains("is not running"), "{message}");
    // Without the checks the item itself reports it.
    let (status, _) = post(&rig, "/sequencer/start", json!({"skipValidation": true})).await;
    assert_eq!(status, 202);
    status_is(&rig, "failed").await;
    released(&rig).await;
    rig.done().await;
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines, reason = "one life of a settings section")]
async fn settings_are_validated_per_profile_and_keep_their_secret() {
    let rig = rig().await;
    let profile = rig.core.profiles().active().id;
    let path = format!("/profiles/{profile}/settings");
    let level = |expected: u64| {
        let rig = &rig;
        async move {
            until(Duration::from_secs(5), "settingsChanged", || async {
                plugin_state(rig).await["settings"]["level"] == expected
            })
            .await;
        }
    };
    let schema = get(&rig, "/settings/schema").await;
    let section = &schema["properties"]["plugins"]["properties"][ID];
    assert_eq!(section["title"], "Fake Plugin");
    assert_eq!(section["properties"]["apiKey"]["x-ferrosky-secret"], true);
    assert_eq!(section["properties"]["apiKey"]["title"], "Key");
    // A plugin gets the defaults after its registration.
    level(2).await;
    let read = get(&rig, &path).await;
    assert_eq!(
        read["plugins"][ID],
        json!({"apiKey": {"set": false}, "level": 2})
    );

    let mut events = rig.core.bus().subscribe();
    let patch = |value: Value| json!({"plugins": {ID: value}});
    let (status, written) = call(
        &rig,
        Method::PATCH,
        &path,
        Some(patch(json!({"apiKey": SECRET, "level": 4}))),
    )
    .await;
    assert_eq!(status, 200, "{written}");
    assert_eq!(
        written["plugins"][ID],
        json!({"apiKey": {"set": true}, "level": 4})
    );
    level(4).await;
    assert_eq!(
        plugin_state(&rig).await["settings"]["apiKey"],
        SECRET.len(),
        "the plugin has the secret itself"
    );

    for (value, pointer) in [
        (json!({"level": 9}), "/plugins/fake-plugin/level"),
        (json!({"other": SECRET}), "/plugins/fake-plugin/other"),
    ] {
        let (status, problem) = call(&rig, Method::PATCH, &path, Some(patch(value))).await;
        assert_eq!(status, 422);
        assert_eq!(problem["errors"][0]["pointer"], pointer, "{problem}");
        assert!(!problem.to_string().contains(SECRET));
    }
    let unknown = json!({"plugins": {"no-such": {"a": 1}}});
    let (status, _) = call(&rig, Method::PATCH, &path, Some(unknown)).await;
    assert_eq!(status, 422);

    // Another profile has its own values, and switching sends them.
    let (status, other) = post(&rig, "/profiles", json!({"name": "Other"})).await;
    assert_eq!(status, 201);
    let activate = json!({"id": other["id"]});
    let (status, value) = call(&rig, Method::PUT, "/profiles/active", Some(activate)).await;
    assert_eq!(status, 200, "{value}");
    level(2).await;
    let back = json!({"id": profile});
    call(&rig, Method::PUT, "/profiles/active", Some(back)).await;
    level(4).await;

    // Nothing but the channel and the profile file carries the secret.
    let mut seen = String::new();
    while let Ok(event) = events.try_recv() {
        let _ = write!(seen, "{:?}", event.event);
    }
    assert!(seen.contains("/plugins/fake-plugin"), "{seen}");
    for path in [
        path.clone(),
        format!("/profiles/{profile}"),
        "/profiles/active".to_owned(),
        "/settings/schema".to_owned(),
        format!("/plugins/{ID}"),
        format!("/plugins/{ID}/logs"),
    ] {
        seen.push_str(&get(&rig, &path).await.to_string());
    }
    let _ = write!(seen, "{:?}", rig.core.profiles().active());
    let mut folders = vec![rig.core.paths().logs.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                seen.push_str(&String::from_utf8_lossy(&std::fs::read(path).unwrap()));
            }
        }
    }
    assert!(!seen.contains(SECRET));

    // The section leaves with the plugin, the values stay for its return.
    let job = rig.core.plugins().remove(ID).unwrap();
    rig.core
        .jobs()
        .wait(job.id, Duration::from_secs(30))
        .await
        .unwrap();
    assert!(matches!(
        rig.core.plugins().stop(ID).await,
        Err(PluginError::Unknown(_))
    ));
    assert_eq!(get(&rig, &path).await.get("plugins"), None);
    let schema = get(&rig, "/settings/schema").await;
    assert_eq!(schema["properties"].get("plugins"), None);
    rig.install_package(&package_with(ID, "1.0.0", ">=0.1", EXTENSIONS, MODE))
        .await;
    registered(&rig).await;
    level(4).await;
    assert_eq!(get(&rig, &path).await["plugins"][ID]["apiKey"]["set"], true);
    rig.done().await;
}
