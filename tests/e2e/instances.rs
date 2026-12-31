// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Further instances and their group, set up through the API alone.

use std::net::TcpListener;
use std::time::Duration;

use ferrosky_client::{Client, ClientConfig, ClientError};
use ferrosky_proto::coord::{OnLeaderLostDto, PeerLink};
use ferrosky_proto::instances::{
    CreateInstanceRequest, DevicesOfInstanceDto, GroupInviteRequest, GroupJoinRequest,
    GroupRequest, GroupRulesDto, GroupSource, InstanceAccessRequest, LocalInstanceDto,
    LocalInstanceState,
};
use ferrosky_proto::{AccessLoginRequest, DeviceKindDto, InstanceRole};
use ferrosky_testkit::daemon::{self, Daemon, SpawnOptions};

const WAIT: Duration = Duration::from_secs(60);

fn client(url: &str, token: &str) -> Client {
    let mut config = ClientConfig::new(url.parse().unwrap());
    config.token = Some(token.to_owned());
    Client::new(config).unwrap()
}

/// A port with free neighbours: the instances get the next ones.
fn free_ports() -> u16 {
    (19_000..29_000)
        .step_by(10)
        .skip(usize::from(std::process::id() as u8))
        .find(|port| (0..6).all(|i| TcpListener::bind(("127.0.0.1", port + i)).is_ok()))
        .unwrap()
}

async fn main_daemon(root: &std::path::Path) -> (Daemon, Client) {
    // Another test may take the port between the check and the start.
    let mut attempt = 0;
    let daemon = loop {
        attempt += 1;
        let options = SpawnOptions {
            port: Some(free_ports()),
            ..SpawnOptions::default()
        };
        let own = root.join(attempt.to_string());
        match daemon::spawn(daemon::binary().await.unwrap(), &own, "main", options).await {
            Ok(daemon) => break daemon,
            Err(error) if attempt == 5 => panic!("{error:#}"),
            Err(_) => {}
        }
    };
    let client = client(daemon.base_url().as_str(), &daemon.admin_token);
    (daemon, client)
}

/// Ask again until `done` holds, also while an instance restarts.
async fn until<T, F>(what: &str, mut ask: impl FnMut() -> F, done: impl Fn(&T) -> bool) -> T
where
    F: Future<Output = Result<T, ClientError>>,
    T: std::fmt::Debug,
{
    let mut last = None;
    let found = tokio::time::timeout(WAIT, async {
        loop {
            match ask().await {
                Ok(value) if done(&value) => return value,
                other => last = Some(other),
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await;
    found.unwrap_or_else(|_| panic!("{what}: {last:?}"))
}

async fn instance(
    client: &Client,
    name: &str,
    done: impl Fn(&LocalInstanceDto) -> bool,
) -> LocalInstanceDto {
    let list = until(
        name,
        || client.instances(),
        |list| list.instances.iter().any(|i| i.name == name && done(i)),
    )
    .await;
    list.instances.into_iter().find(|i| i.name == name).unwrap()
}

fn runs(instance: &LocalInstanceDto) -> bool {
    instance.state == LocalInstanceState::Running
}

async fn create(main: &Client, name: &str) -> Client {
    let request = CreateInstanceRequest { name: name.into() };
    main.create_instance(&request).await.unwrap();
    instance(main, name, runs).await;
    enter(main, name).await
}

async fn enter(from: &Client, name: &str) -> Client {
    let request = InstanceAccessRequest {
        client_name: "test".to_owned(),
    };
    let access = from.access_instance(name, &request).await.unwrap();
    client(
        &format!("http://127.0.0.1:{}", access.port),
        &access.client.unwrap().token,
    )
}

fn reason<T: std::fmt::Debug>(result: Result<T, ClientError>) -> String {
    match result.unwrap_err() {
        ClientError::Problem(problem) => problem.reason.unwrap_or_default(),
        other => panic!("{other:?}"),
    }
}

fn rules() -> GroupRulesDto {
    GroupRulesDto {
        max_wait_s: 45,
        on_leader_lost: OnLeaderLostDto::Pause,
        follow_target: true,
        follow_group_sequence: false,
    }
}

async fn linked(leader: &Client, followers: usize) {
    until(
        "linked",
        || leader.coordination(),
        |group| {
            group.role == InstanceRole::Leader
                && group
                    .peers
                    .iter()
                    .filter(|peer| peer.role == InstanceRole::Follower && peer.link == PeerLink::Up)
                    .count()
                    == followers
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines, reason = "one story told in order")]
async fn instances_and_their_group_are_set_up_through_the_api() {
    let root = tempfile::tempdir().unwrap();
    let (daemon, main) = main_daemon(root.path()).await;
    main.set_access_password("sternklar").await.unwrap();

    let taken = CreateInstanceRequest {
        name: "main".to_owned(),
    };
    assert_eq!(
        reason(main.create_instance(&taken).await),
        "instance-exists"
    );
    let bad = CreateInstanceRequest {
        name: "Rig 2".to_owned(),
    };
    assert_eq!(
        reason(main.create_instance(&bad).await),
        "instance-name-invalid"
    );
    let b = create(&main, "rig-b").await;
    let c = create(&main, "rig-c").await;
    assert_eq!(b.system_info().await.unwrap().instance.name, "rig-b");

    // The same list from everywhere, and one password for all.
    let list = c.instances().await.unwrap();
    assert!(list.supported);
    let names: Vec<_> = list.instances.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, ["main", "rig-b", "rig-c"]);
    assert!(list.instances[0].main && list.instances[2].current);
    c.set_access_password("wolkenlos").await.unwrap();
    for (name, client) in [("main", &main), ("rig-b", &b)] {
        let login = AccessLoginRequest {
            password: "wolkenlos".to_owned(),
            client_name: "phone".to_owned(),
        };
        until(
            name,
            || async { client.access_login(&login).await.map(drop) },
            |()| true,
        )
        .await;
    }

    // Two instances want one camera; the overview tells both.
    let rigs = async || {
        let overview = main.instance_devices().await.unwrap();
        overview.instances
    };
    let camera = |rig: &DevicesOfInstanceDto| {
        let camera = rig.devices.iter().find(|d| d.kind == DeviceKindDto::Camera);
        camera.map(|d| (d.device_id.clone(), d.connected, d.shared_with.clone()))
    };
    let kind = DeviceKindDto::Camera;
    let id = "alpaca:http://192.168.1.20:11111/camera/0";
    for name in ["main", "rig-b"] {
        main.assign_instance_device(name, kind, Some(id))
            .await
            .unwrap();
    }
    let seen = rigs().await;
    assert!(seen.iter().all(|rig| rig.known && rig.assignable));
    let shared = |with: &str| Some((id.to_owned(), false, vec![with.to_owned()]));
    assert_eq!(camera(&seen[0]), shared("rig-b"));
    assert_eq!(camera(&seen[1]), shared("main"));
    let settings = b.active_profile().await.unwrap().settings.0;
    assert_eq!(settings.pointer("/devices/camera/deviceId").unwrap(), id);
    // The files of a stopped instance change as well, and it starts with them.
    main.stop_instance("rig-c", false).await.unwrap();
    instance(&main, "rig-c", |i| i.state == LocalInstanceState::Stopped).await;
    main.assign_instance_device("rig-c", DeviceKindDto::Focuser, Some("sim:focuser"))
        .await
        .unwrap();
    let stopped = rigs().await.pop().unwrap();
    assert!(stopped.known && stopped.devices.iter().any(|d| d.device_id == "sim:focuser"));
    main.start_instance("rig-c").await.unwrap();
    instance(&main, "rig-c", runs).await;
    let settings = until("c", || c.active_profile(), |_| true).await.settings.0;
    assert_eq!(
        settings.pointer("/devices/focuser/deviceId").unwrap(),
        "sim:focuser"
    );
    // A connected device stays, whoever asks.
    for name in ["main", "rig-b"] {
        main.assign_instance_device(name, kind, None).await.unwrap();
    }
    main.assign_instance_device("rig-b", kind, Some("sim:camera"))
        .await
        .unwrap();
    b.connect_and_wait(kind, None, WAIT).await.unwrap();
    assert_eq!(
        reason(main.assign_instance_device("rig-b", kind, None).await),
        "instance-device-connected"
    );
    b.disconnect(kind).await.unwrap();
    // A name given in one instance shows up in the others.
    main.set_device_name("sim:camera", Some("Wide field"))
        .await
        .unwrap();
    until(
        "the name in rig-b",
        || b.device_names(),
        |names| {
            names
                .names
                .get("sim:camera")
                .is_some_and(|n| n == "Wide field")
        },
    )
    .await;

    // A group without the main instance.
    let request = GroupRequest {
        name: "obs".to_owned(),
        leader: "rig-b".to_owned(),
        followers: vec!["rig-c".to_owned()],
        remote: Vec::new(),
        rules: rules(),
    };
    main.form_group(&request, false).await.unwrap();
    linked(&b, 1).await;
    let setup = c.group_setup().await.unwrap();
    assert_eq!(
        (setup.source, setup.role, setup.name.as_deref()),
        (GroupSource::Api, InstanceRole::Follower, Some("obs"))
    );
    assert_eq!(setup.rules, rules());
    let mount = c.active_profile().await.unwrap();
    assert_eq!(
        mount
            .settings
            .0
            .pointer("/devices/mount/deviceId")
            .and_then(|id| id.as_str()),
        Some("peer:mount")
    );
    assert_eq!(
        reason(main.remove_instance("rig-c", false).await),
        "instance-in-group"
    );

    // An instance restarts on its own request and finds its group again.
    b.system_restart().await.unwrap();
    linked(&b, 1).await;

    // The leader itself asks to dissolve the group.
    b.dissolve_group(false).await.unwrap();
    let alone = |i: &LocalInstanceDto| runs(i) && i.group.is_none();
    instance(&main, "rig-b", alone).await;
    instance(&main, "rig-c", alone).await;
    let mount = until("c", || c.active_profile(), |_| true).await;
    assert_eq!(
        mount
            .settings
            .0
            .pointer("/devices/mount/deviceId")
            .and_then(|id| id.as_str()),
        Some("sim:mount")
    );

    // Stopped instances stay stopped; removed ones leave the list.
    main.stop_instance("rig-c", false).await.unwrap();
    instance(&main, "rig-c", |i| i.state == LocalInstanceState::Stopped).await;
    let access = InstanceAccessRequest {
        client_name: "test".to_owned(),
    };
    assert_eq!(
        reason(main.access_instance("rig-c", &access).await.map(drop)),
        "instance-not-running"
    );
    assert_eq!(
        reason(main.stop_instance("main", false).await),
        "instance-main"
    );
    main.remove_instance("rig-c", false).await.unwrap();
    until(
        "removed",
        || main.instances(),
        |list| list.instances.len() == 2,
    )
    .await;

    // The other instance ends with the main one.
    daemon.shutdown().await.unwrap();
    until(
        "ended",
        || async { Ok(b.system_info().await.is_err()) },
        |ended| *ended,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_instance_of_another_computer_joins_with_a_code() {
    let (near, far) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (near_daemon, near) = main_daemon(near.path()).await;
    let (far_daemon, far) = main_daemon(far.path()).await;
    let leader = create(&near, "mount").await;
    let request = GroupRequest {
        name: "field".to_owned(),
        leader: "mount".to_owned(),
        followers: Vec::new(),
        remote: Vec::new(),
        rules: rules(),
    };
    near.form_group(&request, false).await.unwrap();
    until(
        "leads",
        || leader.group_setup(),
        |setup| setup.role == InstanceRole::Leader,
    )
    .await;
    let invite = GroupInviteRequest {
        name: "far-rig".to_owned(),
    };
    until(
        "restarted",
        || leader.coordination(),
        |group| group.role == InstanceRole::Leader,
    )
    .await;
    // A daemon that only listens to its own computer cannot invite others.
    assert_eq!(
        reason(leader.invite_group_member(&invite).await),
        "group-not-in-network"
    );
    let join = GroupJoinRequest {
        code: "fskgroup-damaged".to_owned(),
    };
    assert_eq!(
        reason(far.join_group(&join, false).await),
        "group-code-invalid"
    );
    near_daemon.shutdown().await.unwrap();
    far_daemon.shutdown().await.unwrap();
}
