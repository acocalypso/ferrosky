// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Plugin routes and plugin tokens (P1 T166, T168) over real HTTP on a loopback port, with the
//! typed client and the fake plugin of `ferrosky-app` (`examples/fake_plugin.rs`).

mod plugin_support;

use std::time::Duration;

use ferrosky_app::events::Event;
use ferrosky_app::prompt::PromptEvent;
use ferrosky_client::{Client, PluginUpload};
use ferrosky_plugin_meta::{CatalogIndex, current_target};
use ferrosky_proto::{
    JobState, PluginInstallRequest, PluginRunState, PluginTrustDto, PluginUpdateRequest,
    PromptAnswer, Scope,
};
use plugin_support::{ID, Rig, WAIT, client, keys, package, problem};
use reqwest::Method;
use serde_json::{Value, json};

/// `(status, reason)` of a request that must fail.
async fn refused(c: &Client, method: Method, path: &str) -> (u16, String) {
    let body = Some(("application/json", bytes::Bytes::from_static(b"{}")));
    let r = c.outcome(method, path, &[], body, WAIT).await.unwrap();
    let v: Value = serde_json::from_slice(&r.body).unwrap_or_default();
    (
        r.status,
        v["reason"].as_str().unwrap_or_default().to_owned(),
    )
}

fn denied() -> (u16, String) {
    (403, "plugin-permission-denied".to_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_daemon_answers_lists_catalogue_and_capabilities() {
    let rig = Rig::new().await;
    assert_eq!(rig.admin.list_plugins().await.unwrap().items.len(), 0);
    let c = rig.admin.plugin_catalog(false).await.unwrap();
    assert!(!c.cached && !c.verified);
    assert_eq!(c.entries.len(), 0);
    let p = problem(rig.admin.plugin_catalog(true).await);
    assert_eq!(
        (p.status, p.reason.as_deref()),
        (409, Some("plugin-catalog-unavailable"))
    );
    let reader = rig.scoped("reader", Scope::Read);
    assert_eq!(problem(reader.plugin_catalog(true).await).status, 403);
    let p = problem(rig.admin.plugin("no-such-plugin").await);
    assert_eq!(
        (p.status, p.reason.as_deref()),
        (404, Some("plugin-unknown"))
    );
    let caps: Value = rig.admin.get_json("/system/capabilities").await.unwrap();
    assert_eq!(caps["pluginsAvailable"], true);
    assert_eq!(caps["pluginProtocol"], 1);
    let req = PluginInstallRequest {
        id: "demo-plugin".into(),
        version: None,
        enable: None,
    };
    let p = problem(rig.admin.install_plugin(&req, true).await);
    assert_eq!(
        (p.status, p.reason.as_deref()),
        (409, Some("plugin-catalog-unavailable"))
    );
    // Install and update need admin, start needs control.
    let control = rig.scoped("operator", Scope::Control);
    assert_eq!(
        problem(control.install_plugin(&req, true).await).status,
        403
    );
    assert_eq!(problem(reader.start_plugin(ID).await).status, 403);
    assert_eq!(problem(control.start_plugin(ID).await).status, 404);

    let index = CatalogIndex::parse(
        &json!({"schema": 1, "generatedAt": "2026-12-22T12:00:00Z", "entries": [{
        "id": "demo-plugin", "repository": "https://example.org/demo", "owner": "demo",
        "description": "Demo", "categories": ["tools"], "license": "MIT",
        "publicKey": keys().pk.to_base64(), "official": false,
        "releases": [
            {"version": "1.0.0", "ferrosky": ">=0.1", "protocol": 1, "assets": [{
                "target": current_target(), "url": "https://example.org/d.tar.gz",
                "sha256": "0".repeat(64), "size": 10}]},
            {"version": "2.0.0", "ferrosky": ">=0.1", "protocol": 99, "assets": []}
        ]}]})
        .to_string(),
    )
    .unwrap();
    rig.core.plugins().set_catalog(index, false);
    let c = rig.admin.plugin_catalog(false).await.unwrap();
    assert!(c.cached && !c.verified);
    let e = &c.entries[0];
    assert_eq!(e.trust, PluginTrustDto::Catalog);
    assert!(e.releases[0].compatible && !e.releases[1].compatible);
    assert_eq!(e.installed, None);
    rig.done().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_proxy_scopes_ui_and_logs() {
    let rig = Rig::new().await;
    rig.install("1.0.0").await;
    let p = rig.admin.plugin(ID).await.unwrap();
    assert_eq!(p.version, "1.0.0");
    assert_eq!(p.trust, PluginTrustDto::Unlisted);
    assert_eq!(p.granted.devices, ["camera"]);
    assert_eq!(rig.admin.list_plugins().await.unwrap().items.len(), 1);

    let control = rig.scoped("operator", Scope::Control);
    let reader = rig.scoped("reader", Scope::Read);
    let body = || Some(("text/plain", bytes::Bytes::from_static(b"hello")));
    let r = control
        .plugin_api(Method::POST, ID, "/echo?a=1", body())
        .await
        .unwrap();
    assert_eq!(r.status, 200);
    let v: Value = serde_json::from_slice(&r.body).unwrap();
    assert_eq!((&v["path"], &v["query"]), (&json!("/echo"), &json!("a=1")));
    assert_eq!(v["body"], "aGVsbG8=");
    assert_eq!(v["headers"]["x-ferrosky-principal"], "operator");
    assert!(v["headers"].get("authorization").is_none(), "{v}");

    // Undeclared routes: GET needs read, the rest control. Declared routes: their own scope.
    for (method, path, status) in [
        (Method::GET, "echo", 200),
        (Method::POST, "echo", 403),
        (Method::POST, "open/x", 200),
        (Method::GET, "open/locked", 403),
        (Method::GET, "openly", 200),
        (Method::POST, "openly", 403),
        // `..` must not carry a declared scope to another route. (URL parsers resolve a plain or
        // `%2e%2e` segment themselves, an encoded slash reaches the daemon.)
        (Method::POST, "open/..%2Fecho", 400),
        // Nor may an empty segment dodge a declared one.
        (Method::GET, "open/%2Flocked", 400),
    ] {
        let body = (method != Method::GET).then(body).flatten();
        let r = reader
            .plugin_api(method.clone(), ID, path, body)
            .await
            .unwrap();
        assert_eq!(r.status, status, "{method} {path}");
    }

    // The plugin's own error answer comes through unchanged, without its cookie.
    let r = reqwest::Client::new()
        .get(format!("{}/api/v1/plugins/{ID}/api/refuse", rig.url))
        .bearer_auth(rig.plugin_token().await)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 418);
    assert!(!r.headers().contains_key("set-cookie"));
    assert_eq!(r.headers()["content-security-policy"], "sandbox");
    assert_eq!(r.text().await.unwrap(), "teapot");
    let r = control
        .plugin_api(
            Method::POST,
            ID,
            "echo",
            Some(("text/plain", vec![0_u8; 721 * 1024].into())),
        )
        .await
        .unwrap();
    assert_eq!(r.status, 400, "a body over the channel limit");

    // Only registered panels.
    let ui = rig.admin.plugin_ui(ID).await.unwrap();
    assert_eq!(ui.panels.len(), 1);
    assert_eq!(ui.panels[0]["title"], "Main");
    // A client decides itself what to do with an item it does not know.
    assert_eq!(ui.panels[0]["items"][1]["type"], "hologram");
    let panels = ferrosky_plugin_meta::panel::parse_panels("panels", &ui.panels).unwrap();
    assert_eq!(panels[0].items.len(), 2);
    let logs = rig.admin.plugin_logs(ID, Some(50)).await.unwrap();
    assert!(logs.lines.iter().any(|l| l.contains("fake plugin started")));

    rig.done().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn lifecycle_update_rollback_and_remove() {
    let rig = Rig::new().await;
    rig.install("1.0.0").await;
    let control = rig.scoped("operator", Scope::Control);

    // In use by a sequence.
    {
        let _guard = rig.core.plugins().mark_in_use(ID);
        assert!(rig.admin.plugin(ID).await.unwrap().in_use);
        for r in [
            problem(rig.admin.stop_plugin(ID).await),
            problem(rig.admin.disable_plugin(ID).await),
            problem(rig.admin.remove_plugin(ID).await),
        ] {
            assert_eq!(
                (r.status, r.reason.as_deref()),
                (409, Some("plugin-in-use"))
            );
        }
    }

    // Update by upload, roll back, disable, start, stop, enable, remove.
    let p = problem(rig.admin.rollback_plugin(ID).await);
    assert_eq!(p.reason.as_deref(), Some("plugin-no-previous-version"));
    let p = problem(
        rig.admin
            .update_plugin(ID, &PluginUpdateRequest::default(), true)
            .await,
    );
    assert_eq!(
        (p.status, p.reason.as_deref()),
        (409, Some("plugin-catalog-unavailable"))
    );
    let job = rig
        .admin
        .upload_plugin_update(ID, &package(ID, "1.1.0", ">=0.1"), true)
        .await
        .unwrap();
    let job = rig.finish(job).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    let p = rig.admin.plugin(ID).await.unwrap();
    assert_eq!(
        (p.version.as_str(), p.previous_version.as_deref()),
        ("1.1.0", Some("1.0.0"))
    );
    let job = rig.admin.rollback_plugin(ID).await.unwrap();
    assert_eq!(rig.finish(job).await.state, JobState::Succeeded);
    assert_eq!(rig.admin.plugin(ID).await.unwrap().version, "1.0.0");
    rig.running().await;

    let p = rig.admin.disable_plugin(ID).await.unwrap();
    assert!(!p.enabled && p.state.state == PluginRunState::Stopped);
    let r = control
        .plugin_api(Method::GET, ID, "echo", None)
        .await
        .unwrap();
    let v: Value = serde_json::from_slice(&r.body).unwrap();
    assert_eq!(
        (r.status, &v["reason"]),
        (502, &json!("plugin-unavailable"))
    );
    control.start_plugin(ID).await.unwrap();
    rig.running().await;
    let p = control.stop_plugin(ID).await.unwrap();
    assert_eq!(p.state.state, PluginRunState::Stopped);
    assert!(rig.admin.enable_plugin(ID).await.unwrap().enabled);
    let job = rig.admin.remove_plugin(ID).await.unwrap();
    assert_eq!(rig.finish(job).await.state, JobState::Succeeded);
    assert_eq!(problem(rig.admin.plugin(ID).await).status, 404);
    rig.done().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_uploads_are_refused_and_removed() {
    let rig = Rig::new().await;
    let install = async |upload: &PluginUpload| {
        let job = rig.admin.upload_plugin(upload, true).await.unwrap();
        let job = rig.finish(job).await;
        assert_eq!(job.state, JobState::Failed);
        job.error.unwrap().reason.unwrap()
    };
    // A signature of another archive.
    let mut upload = package(ID, "1.0.0", ">=0.1");
    upload.signature = package(ID, "1.0.1", ">=0.1").signature;
    assert_eq!(install(&upload).await, "plugin-signature-invalid");
    let incompatible = package(ID, "1.0.0", ">=99");
    assert_eq!(install(&incompatible).await, "plugin-incompatible");

    // `Prefer: wait` turns the failed verification into a 422 problem.
    let form = "--b\r\nContent-Disposition: form-data; name=\"signature\"\r\n\r\n";
    let mut body = format!("{form}{}\r\n", upload.signature).into_bytes();
    let key = format!(
        "--b\r\nContent-Disposition: form-data; name=\"publicKey\"\r\n\r\n{}\r\n",
        keys().pk.to_base64()
    );
    body.extend_from_slice(key.as_bytes());
    let no_archive = [body.as_slice(), b"--b--\r\n"].concat();
    body.extend_from_slice(
        b"--b\r\nContent-Disposition: form-data; name=\"archive\"; filename=\"x\"\r\n\r\n",
    );
    body.extend_from_slice(&upload.archive);
    body.extend_from_slice(b"\r\n--b--\r\n");
    let post = async |body: Vec<u8>| {
        let r = rig
            .admin
            .outcome(
                Method::POST,
                "/plugins/install?acceptPermissions=true",
                &[("Prefer".into(), "wait=30".into())],
                Some(("multipart/form-data; boundary=b", body.into())),
                WAIT * 2,
            )
            .await
            .unwrap();
        let v: Value = serde_json::from_slice(&r.body).unwrap();
        (r.status, v["reason"].as_str().unwrap_or("").to_owned())
    };
    assert_eq!(
        post(body).await,
        (422, "plugin-signature-invalid".to_owned())
    );
    assert_eq!(post(no_archive).await, (400, "upload-invalid".to_owned()));

    // Not signed at all, and not an archive: refused before a job starts.
    let mut upload = package(ID, "1.0.0", ">=0.1");
    upload.signature.clear();
    let p = problem(rig.admin.upload_plugin(&upload, true).await);
    assert_eq!(
        (p.status, p.reason.as_deref()),
        (422, Some("plugin-signature-invalid"))
    );
    let mut upload = package(ID, "1.0.0", ">=0.1");
    upload.archive = bytes::Bytes::from_static(b"not an archive");
    let p = problem(rig.admin.upload_plugin(&upload, true).await);
    assert_eq!(
        (p.status, p.reason.as_deref()),
        (422, Some("plugin-invalid"))
    );
    assert_eq!(rig.admin.list_plugins().await.unwrap().items.len(), 0);

    // The uploads are deleted right after their jobs ended.
    let uploads = rig.core.plugins().store().uploads_dir();
    assert!(uploads.starts_with(rig.root.path()));
    tokio::time::timeout(WAIT, async {
        while std::fs::read_dir(&uploads).unwrap().count() > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("uploads removed");
    rig.done().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn install_waits_for_the_permission_prompt() {
    let rig = Rig::new().await;
    let operator = rig.scoped("operator", Scope::Control);
    for (option, state) in [(1, JobState::Cancelled), (0, JobState::Succeeded)] {
        let mut events = rig.core.bus().subscribe();
        let job = rig
            .admin
            .upload_plugin(&package(ID, "1.0.0", ">=0.1"), false)
            .await
            .unwrap();
        let prompt = tokio::time::timeout(WAIT, async {
            loop {
                if let Ok(e) = events.recv().await
                    && let Event::Prompt(PromptEvent::Opened(p)) = &e.event
                {
                    return p.clone();
                }
            }
        })
        .await
        .expect("a prompt opens");
        assert!(
            prompt.message.contains("devices: camera"),
            "{}",
            prompt.message
        );
        assert!(prompt.message.contains("unlisted"), "{}", prompt.message);
        let shown = operator.prompts().await.unwrap();
        let asked = shown[0].plugin.as_ref().expect("what the plugin asks for");
        assert_eq!((asked.id.as_str(), asked.version.as_str()), (ID, "1.0.0"));
        assert_eq!(asked.trust, PluginTrustDto::Unlisted);
        assert_eq!(asked.permissions.devices, ["camera"]);
        assert!(
            rig.core.plugins().get(ID).is_none(),
            "nothing installed yet"
        );
        let p = problem(
            operator
                .answer_prompt(prompt.id, &PromptAnswer { option })
                .await,
        );
        assert_eq!(p.status, 403, "only an admin grants permissions");
        rig.admin
            .answer_prompt(prompt.id, &PromptAnswer { option })
            .await
            .unwrap();
        assert_eq!(rig.finish(job).await.state, state);
    }
    assert_eq!(
        rig.admin.plugin(ID).await.unwrap().granted.devices,
        ["camera"]
    );

    // Cancelling the job closes its prompt.
    let mut events = rig.core.bus().subscribe();
    let job = rig
        .admin
        .upload_plugin_update(ID, &package(ID, "1.1.0", ">=0.1"), false)
        .await
        .unwrap();
    let closed = tokio::time::timeout(WAIT, async {
        loop {
            match events.recv().await.map(|e| e.event.clone()) {
                Ok(Event::Prompt(PromptEvent::Opened(_))) => {
                    rig.admin.cancel_job(job.id).await.unwrap();
                }
                Ok(Event::Prompt(PromptEvent::Closed { cancelled, .. })) => return cancelled,
                _ => {}
            }
        }
    });
    assert!(closed.await.expect("the prompt closes"));
    rig.done().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn plugin_token_is_confined_and_revoked() {
    let rig = Rig::new().await;
    rig.install("1.0.0").await;
    let token = rig.plugin_token().await;
    assert!(token.starts_with("fskp_"));
    let plugin = client(&rig.url, &token);

    // It reads, and it is a normal principal with the manifest's scope.
    plugin.system_info().await.unwrap();
    let me: Value = plugin.get_json("/system/principal").await.unwrap();
    assert_eq!(me["name"], format!("plugin:{ID}"));
    assert_eq!(me["scope"], "control");
    assert_eq!(plugin.plugin(ID).await.unwrap().id, ID);

    // Devices: only the camera is granted.
    let r = plugin
        .outcome(Method::GET, "/devices/camera", &[], None, WAIT)
        .await
        .unwrap();
    assert_ne!(r.status, 403);
    for (method, path) in [
        (Method::GET, "/devices/mount"),
        (Method::POST, "/devices/mount/park"),
        (Method::POST, "/devices/m%6funt/connect"),
        (Method::POST, "/guider/start"),
        (Method::POST, "/autofocus/runs"),
        (Method::POST, "/observatory/center"),
        (Method::POST, "/sequencer/start"),
        // Other plugins and plugin management.
        (Method::GET, "/plugins"),
        (Method::GET, "/plugins/catalog"),
        (Method::GET, "/plugins/other-plugin"),
        (Method::GET, "/plugins/fake-plugin-2/api/x"),
        (Method::POST, "/plugins/install"),
        // Approving its own permissions.
        (
            Method::POST,
            "/prompts/0193f2c0-0000-7000-8000-000000000000/answer",
        ),
    ] {
        assert_eq!(
            refused(&plugin, method.clone(), path).await,
            denied(),
            "{method} {path}"
        );
    }
    // Its scope still applies on its own routes.
    assert_eq!(
        refused(&plugin, Method::DELETE, "/plugins/fake-plugin").await,
        (403, "auth-scope-required".to_owned())
    );
    let r = reqwest::Client::new()
        .post(format!("{}/mcp", rig.url))
        .bearer_auth(&token)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 403, "MCP would skip the route checks");

    // Never listed or stored.
    let listed: Value = rig.admin.get_json("/system/tokens").await.unwrap();
    assert!(!listed.to_string().contains("plugin:"), "{listed}");
    let stored = std::fs::read_to_string(&rig.core.paths().tokens_file).unwrap();
    assert!(!stored.contains("plugin:") && !stored.contains("fskp_"));

    // A new start gets a new token; a stop revokes it.
    rig.admin.stop_plugin(ID).await.unwrap();
    assert_eq!(
        refused(&plugin, Method::GET, "/system/info").await,
        (401, "auth-token-invalid".to_owned())
    );
    rig.admin.start_plugin(ID).await.unwrap();
    rig.running().await;
    assert_ne!(rig.plugin_token().await, token);
    assert_eq!(problem(plugin.system_info().await).status, 401);
    rig.done().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn websocket_jog_needs_the_mount_permission() {
    use futures::{SinkExt as _, StreamExt as _};
    use tokio_tungstenite::tungstenite::Message;

    let rig = Rig::new().await;
    rig.install("1.0.0").await;
    let token = rig.plugin_token().await;
    let url = format!(
        "{}/api/v1/ws?access_token={token}",
        rig.url.replacen("http", "ws", 1)
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let jog = json!({"op": "mount.jog", "direction": "north", "rateDegS": 0.0, "id": "1"});
    ws.send(Message::text(jog.to_string())).await.unwrap();
    let error = tokio::time::timeout(WAIT, async {
        loop {
            if let Some(Ok(Message::Text(text))) = ws.next().await
                && let Ok(v) = serde_json::from_str::<Value>(&text)
                && v["op"] == "error"
            {
                return v;
            }
        }
    })
    .await
    .expect("an error frame");
    assert!(
        error.to_string().contains("plugin-permission-denied"),
        "{error}"
    );
    rig.done().await;
}
