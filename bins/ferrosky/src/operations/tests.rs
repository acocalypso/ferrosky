// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The CLI against the API inventory, and against a daemon core served on loopback.

use std::collections::HashSet;
use std::sync::Arc;

use ferrosky_app::config::DaemonConfig;
use ferrosky_app::paths::Roots;
use ferrosky_app::tokens::TokenStore;
use ferrosky_app::{Core, CoreHandle, CoreOptions, InstanceIdentity, logging, shutdown::shutdown};
use ferrosky_client::ClientConfig;

use super::*;

fn api() -> Api {
    let document = ferrosky_api::docs::openapi();
    Api::new(serde_json::to_value(document).unwrap()).unwrap()
}

fn pairs(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn every_public_operation_has_a_command() {
    let api = api();
    assert!(api.operations.len() >= 300, "{}", api.operations.len());
    let mut names = HashSet::new();
    for operation in &api.operations {
        assert!(names.insert(plain(&operation.name)), "{}", operation.name);
        assert_eq!(api.find(&operation.name).unwrap().path, operation.path);
        assert_ne!(api.describe(operation), "");
        // Every parameter can be given, and a body of every media type can be sent.
        let values: Vec<String> = operation
            .parameters
            .iter()
            .map(|parameter| format!("{}=1", parameter.name))
            .collect();
        let data = operation.body.as_ref().map(|_| b"{}".to_vec());
        let request = prepare(&api, operation, &values, data).unwrap();
        assert!(!request.path.contains('{'), "{}", request.path);
        assert_eq!(request.body.is_some(), operation.body.is_some());
    }
    assert_eq!(kebab("getGuiderHistory"), "get-guider-history");
    assert_eq!(kebab("list_jobs"), "list-jobs");
}

#[test]
fn values_become_path_query_header_and_body() {
    let api = api();
    let project = api.find("listJobs").unwrap();
    let request = prepare(&api, project, &pairs(&["limit=5", "kind=a b"]), None).unwrap();
    assert_eq!(request.path, "/jobs?limit=5&kind=a%20b");
    assert!(request.body.is_none());

    let capture = api
        .operations
        .iter()
        .find(|operation| operation.path == "/imaging/captures" && operation.method == "post")
        .unwrap();
    let request = prepare(
        &api,
        capture,
        &pairs(&[
            "exposureS=2.5",
            "targetName=31",
            "save=false",
            "subframe.x=4",
            "prefer=wait=1",
        ]),
        None,
    )
    .unwrap();
    assert_eq!(request.headers, [("Prefer".into(), "wait=1".into())]);
    let body: Value = serde_json::from_slice(&request.body.unwrap().1).unwrap();
    assert_eq!(
        body,
        json!({"exposureS": 2.5, "targetName": "31", "save": false, "subframe": {"x": 4}})
    );
    // Fields refine a body from --data.
    let data = Some(br#"{"exposureS": 1, "gain": 100}"#.to_vec());
    let request = prepare(&api, capture, &pairs(&["exposureS=3"]), data).unwrap();
    let body: Value = serde_json::from_slice(&request.body.unwrap().1).unwrap();
    assert_eq!(body, json!({"exposureS": 3, "gain": 100}));

    let missing = prepare(&api, api.find("get-job").unwrap(), &[], None).unwrap_err();
    assert!(missing.to_string().contains("id=..."), "{missing}");
    let unknown = prepare(&api, project, &pairs(&["nope=1"]), None).unwrap_err();
    assert!(unknown.to_string().contains("no parameter"), "{unknown}");
    assert!(
        api.find("jobs")
            .err()
            .unwrap()
            .to_string()
            .contains("list-jobs")
    );
}

struct Rig {
    directory: tempfile::TempDir,
    core: CoreHandle,
    url: String,
    admin: String,
}

impl Rig {
    async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let paths = Roots::under(directory.path()).paths("cli-test");
        paths.ensure_dirs().unwrap();
        let mut config = DaemonConfig::default();
        config.security.trust_loopback = false;
        config.api.mdns.enabled = false;
        config.ascom.enabled = false;
        config.paths.claim_runtime_dir = Some(directory.path().join("claims"));
        let files = directory.path().join("files");
        std::fs::create_dir(&files).unwrap();
        config.files.roots.insert("images".to_owned(), files);
        let log = logging::init(&paths, &config.log, false);
        let (tokens, admin) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "cli-test".into(),
                id: uuid::Uuid::now_v7(),
                port: 0,
            },
        );
        options.sim = true;
        let core = Core::start(options).await.unwrap();
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", socket.local_addr().unwrap());
        tokio::spawn(ferrosky_api::server::serve_with_socket(
            core.clone(),
            socket,
            |_| Ok(()),
        ));
        Self {
            directory,
            core,
            url,
            admin: admin.unwrap(),
        }
    }

    fn client(&self, token: &str) -> Client {
        Client::new(ClientConfig::new(self.url.parse().unwrap()).with_token(token)).unwrap()
    }

    async fn call(
        &self,
        token: &str,
        operation: &str,
        values: &[&str],
        change: impl FnOnce(&mut Call),
    ) -> anyhow::Result<String> {
        let mut call = Call {
            operation: operation.into(),
            values: pairs(values),
            data: None,
            out: None,
            no_wait: false,
            timeout: Some(20),
            daemon: Daemon {
                instance: "cli-test".into(),
                url: Some(self.url.clone()),
                token: None,
                ca: None,
            },
        };
        change(&mut call);
        invoke(&self.client(token), &self.url, &call).await
    }
}

#[tokio::test]
async fn scopes_jobs_cancellation_and_files_work_against_a_daemon() {
    let rig = Rig::new().await;
    let admin = rig.admin.clone();
    let json = |text: &str| serde_json::from_str::<Value>(text).unwrap();

    // Scoped tokens.
    let token = async |name: &str, scope: &str| {
        let values = [format!("name={name}"), format!("scope={scope}")];
        let values: Vec<&str> = values.iter().map(String::as_str).collect();
        let created = rig.call(&admin, "create-token", &values, |_| {}).await;
        text(&json(&created.unwrap()), "token")
    };
    let (read, control) = (
        token("reader", "read").await,
        token("night", "control").await,
    );
    let state = rig.call(&read, "list-devices", &[], |_| {}).await;
    state.expect("a read token reads the state");
    let refused = rig
        .call(&read, "connect-device", &["kind=camera"], |_| {})
        .await
        .unwrap_err();
    assert!(format!("{refused:#}").contains("control"), "{refused:#}");
    assert!(
        rig.call(&control, "list-tokens", &[], |_| {})
            .await
            .is_err()
    );

    // Job progress to the end, with the finished job as the answer.
    let job = rig
        .call(&control, "connect-device", &["kind=camera"], |_| {})
        .await
        .unwrap();
    assert_eq!(json(&job)["state"], "succeeded");
    let job = rig
        .call(
            &control,
            "start-capture",
            &["exposureS=0.1", "save=false"],
            |_| {},
        )
        .await
        .unwrap();
    let image = json(&job)["result"]["imageId"].as_str().unwrap().to_owned();

    // A job that outlives --timeout goes on and can be cancelled by another command.
    let long = ["exposureS=30", "save=false"];
    let error = rig
        .call(&control, "start-capture", &long, |call| {
            call.timeout = Some(1);
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("still running"), "{error}");
    let id = error
        .to_string()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .to_owned();
    rig.call(&control, "cancel-job", &[&format!("id={id}")], |_| {})
        .await
        .unwrap();
    let job = rig
        .client(&control)
        .wait_job(id.parse().unwrap(), Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Cancelled);
    assert!(succeeded(&job).is_err());

    // Binary answers land in a file, without a leftover part.
    let preview = rig.directory.path().join("preview.jpg");
    rig.call(
        &read,
        "get-image-preview",
        &[&format!("id={image}"), "width=200"],
        |call| call.out = Some(preview.clone()),
    )
    .await
    .unwrap();
    let bytes = std::fs::read(&preview).unwrap();
    assert_eq!(&bytes[..2], [0xff, 0xd8]);
    assert!(!rig.directory.path().join("preview.jpg.part").exists());

    // Binary uploads arrive unchanged.
    let source = rig.directory.path().join("source.bin");
    let content: Vec<u8> = (0..=255).cycle().take(100_000).collect();
    std::fs::write(&source, &content).unwrap();
    rig.call(
        &admin,
        "upload-file",
        &["root=images", "path=copy.bin"],
        |call| call.data = Some(format!("@{}", source.display())),
    )
    .await
    .unwrap();
    let back = rig.directory.path().join("back.bin");
    rig.call(
        &read,
        "download-file",
        &["root=images", "path=copy.bin"],
        |call| call.out = Some(back.clone()),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&back).unwrap(), content);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}
