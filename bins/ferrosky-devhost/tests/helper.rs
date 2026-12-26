// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The real helper process with COM classes that belong to Windows.
//!
//! The tests run with the helper of this build and, if it was built, with the 32-bit helper:
//! `cargo build -p ferrosky-devhost --target i686-pc-windows-msvc`.

#![cfg(windows)]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ferrosky_ascom::{Array, ArrayData, ComDevice, ComValue, Helper};
use ferrosky_core::error::ErrorKind;

const NATIVE: &str = env!("CARGO_BIN_EXE_ferrosky-devhost");
const SCRIPT: &str = "MSScriptControl.ScriptControl";

/// The 32-bit helper, from `FERROSKY_DEVHOST_32` or the target directory of this build.
fn helper_32() -> Option<PathBuf> {
    let program = std::env::var_os("FERROSKY_DEVHOST_32").map_or_else(
        || {
            let profile = Path::new(NATIVE).parent().unwrap();
            profile
                .parent()
                .unwrap()
                .join("i686-pc-windows-msvc")
                .join(profile.file_name().unwrap())
                .join("ferrosky-devhost.exe")
        },
        PathBuf::from,
    );
    if program.is_file() {
        return Some(program);
    }
    eprintln!(
        "skipped, no 32-bit helper at {}: cargo build -p ferrosky-devhost --target i686-pc-windows-msvc",
        program.display()
    );
    None
}

fn helpers() -> impl Iterator<Item = PathBuf> {
    [PathBuf::from(NATIVE)].into_iter().chain(helper_32())
}

/// A script engine in the 32-bit helper. Windows has this class for 32 bit only.
async fn script(helper: Helper) -> Option<ComDevice> {
    let script = match ComDevice::open_in(helper, SCRIPT.to_owned()).await {
        Ok(script) => script,
        Err(error) if error.kind == ErrorKind::NotFound => {
            eprintln!("skipped, this Windows has no script control: {error}");
            return None;
        }
        Err(error) => panic!("{error}"),
    };
    let language = ComValue::Text("VBScript".to_owned());
    script.set("Language", language).await.unwrap();
    script.set("AllowUI", ComValue::Bool(false)).await.unwrap();
    script.set("Timeout", ComValue::Int(-1)).await.unwrap();
    Some(script)
}

async fn eval(script: &ComDevice, code: &str) -> ComValue {
    let code = ComValue::Text(code.to_owned());
    script.call("Eval", vec![code]).await.unwrap()
}

fn text(value: &str) -> ComValue {
    ComValue::Text(value.to_owned())
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A copy of the helper under a name of its own, to find its process.
struct NamedHelper {
    dir: tempfile::TempDir,
    name: String,
}

impl NamedHelper {
    fn new(program: &Path, name: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let name = format!("fsky{}-{name}.exe", std::process::id());
        std::fs::copy(program, dir.path().join(&name)).unwrap();
        Self { dir, name }
    }

    fn helper(&self) -> Helper {
        Helper::new(self.dir.path().join(&self.name))
    }

    fn is_running(&self) -> bool {
        let filter = format!("IMAGENAME eq {}", self.name);
        let output = Command::new("tasklist")
            .args(["/NH", "/FO", "CSV", "/FI", &filter])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).contains(&self.name)
    }

    fn kill(&self) {
        let status = Command::new("taskkill")
            .args(["/F", "/IM", &self.name])
            .output()
            .unwrap()
            .status;
        assert!(status.success());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_com_object_works_in_the_helper() {
    for program in helpers() {
        let named = NamedHelper::new(&program, "object");
        let device = ComDevice::open_in(named.helper(), "Scripting.Dictionary".to_owned())
            .await
            .unwrap();
        for (key, value) in [("a", ComValue::Int(5)), ("ü", text("Größe"))] {
            device.call("Add", vec![text(key), value]).await.unwrap();
        }
        let count = device.get("Count", Vec::new()).await.unwrap();
        assert_eq!(count, ComValue::Int(2));
        let item = device.get("Item", vec![text("ü")]).await.unwrap();
        assert_eq!(item, text("Größe"));
        let ComValue::Array(Array { dimensions, data }) =
            device.call("Keys", Vec::new()).await.unwrap()
        else {
            panic!("Keys returned no array");
        };
        assert_eq!((dimensions.len(), dimensions[0].len), (1, 2));
        assert_eq!(data, ArrayData::Values(vec![text("a"), text("ü")]));
        device
            .set("CompareMode", ComValue::Int(1))
            .await
            .unwrap_err();
        let error = device.call("Missing", Vec::new()).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotSupported);
        // An error of the object leaves the connection alone.
        device.get("Count", Vec::new()).await.unwrap();
        assert!(named.is_running());
        device.shutdown().await.unwrap();
        assert!(!named.is_running(), "the helper outlived its device");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_class_is_reported_by_the_helper() {
    for program in helpers() {
        let error = ComDevice::open_in(Helper::new(program), "Ferrosky.DoesNotExist".to_owned())
            .await
            .err()
            .unwrap();
        assert_eq!(error.kind, ErrorKind::NotFound);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_killed_helper_disconnects_and_a_new_one_starts() {
    for program in helpers() {
        let named = NamedHelper::new(&program, "killed");
        let open = || ComDevice::open_in(named.helper(), "Scripting.Dictionary".to_owned());
        let device = open().await.unwrap();
        named.kill();
        for _ in 0..2 {
            let error = device.get("Count", Vec::new()).await.unwrap_err();
            assert_eq!(error.kind, ErrorKind::Disconnected, "{error}");
        }
        let second = open().await.unwrap();
        let count = second.get("Count", Vec::new()).await.unwrap();
        assert_eq!(count, ComValue::Int(0));
        device.shutdown().await.unwrap();
        second.shutdown().await.unwrap();
    }
}

#[test]
fn the_helper_ends_with_its_input() {
    for program in helpers() {
        let mut child = Command::new(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut hello = [0; 10];
        let stdout = child.stdout.as_mut().unwrap();
        stdout.read_exact(&mut hello).unwrap();
        assert_eq!(&hello, b"\x06\0\0\0FSKH\x01\0");
        drop(child.stdin.take());
        wait_until("the helper stayed", || child.try_wait().unwrap().is_some());
        assert!(child.wait().unwrap().success());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_32_bit_only_class_runs_and_its_output_stays_out_of_the_protocol() {
    let Some(program) = helper_32() else { return };
    let Some(script) = script(Helper::new(program)).await else {
        return;
    };
    assert_eq!(eval(&script, "6 * 7").await, ComValue::Short(42));
    // Standard output and error of the process, like a driver that prints.
    let print = "Set out = CreateObject(\"Scripting.FileSystemObject\").GetStandardStream(1)\n\
                 For i = 1 To 200 : out.WriteLine \"a noisy driver\" : Next";
    script
        .call("ExecuteStatement", vec![text(print)])
        .await
        .unwrap();
    let ComValue::Array(Array { dimensions, data }) =
        eval(&script, "Split(String(99999, \",\"), \",\")").await
    else {
        panic!("Split returned no array");
    };
    assert_eq!(dimensions[0].len, 100_000);
    assert!(matches!(data, ArrayData::Values(values) if values.len() == 100_000));
    let error = script.call("Eval", vec![text("1 / 0")]).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Driver);
    assert_eq!(eval(&script, "\"still here\"").await, text("still here"));
    script.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hanging_driver_times_out_and_loses_its_process() {
    let Some(program) = helper_32() else { return };
    let named = NamedHelper::new(&program, "hanging");
    let limits = Duration::from_secs(2);
    let helper = named.helper().with_timeouts(limits, limits);
    let Some(script) = script(helper).await else {
        return;
    };
    let endless = vec![text("Do : Loop")];
    let started = Instant::now();
    let error = script.call("ExecuteStatement", endless).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Timeout, "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
    wait_until("the hanging helper stayed", || !named.is_running());
    let error = script.get("Timeout", Vec::new()).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    script.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hanging_driver_ends_after_its_device_was_dropped() {
    let Some(program) = helper_32() else { return };
    let named = NamedHelper::new(&program, "dropped");
    // The default limits are far longer than this test waits.
    let Some(script) = script(named.helper()).await else {
        return;
    };
    let endless = vec![text("Do : Loop")];
    let call = script.call("ExecuteStatement", endless);
    let cancelled = tokio::time::timeout(Duration::from_millis(500), call).await;
    assert!(cancelled.is_err());
    assert!(named.is_running());
    drop(script);
    wait_until("the hanging helper stayed", || !named.is_running());
}

/// The daemon crashes while the driver hangs: nobody is left to end the helper.
#[test]
fn a_hanging_helper_ends_with_its_input() {
    let Some(program) = helper_32() else { return };
    let text = |text: &str| [&(text.len() as u64).to_le_bytes(), text.as_bytes()].concat();
    let invoke = |name: &str, flags: u8, value: &str| {
        let value = text(value);
        [
            &[2],
            &*text(name),
            &[flags, 0],
            &1_u64.to_le_bytes(),
            &[8],
            &value,
        ]
        .concat()
    };
    let mut child = Command::new(program)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for request in [
        [&[0], &*text(SCRIPT)].concat(),
        invoke("Language", 4, "VBScript"),
        invoke("ExecuteStatement", 1, "Do : Loop"),
    ] {
        let len = u32::try_from(request.len()).unwrap().to_le_bytes();
        stdin.write_all(&[&len, &*request].concat()).unwrap();
    }
    std::thread::sleep(Duration::from_secs(2));
    assert!(child.try_wait().unwrap().is_none());
    drop(stdin);
    wait_until("the hanging helper stayed", || {
        child.try_wait().unwrap().is_some()
    });
}

#[tokio::test(flavor = "multi_thread")]
#[cfg(target_pointer_width = "64")]
async fn a_32_bit_only_class_without_the_helper_says_what_is_missing() {
    match ComDevice::open(SCRIPT.to_owned()).await {
        Ok(_) => panic!("a 32-bit library was loaded without the helper"),
        Err(error) if error.kind == ErrorKind::NotFound => {
            eprintln!("skipped, this Windows has no script control: {error}");
        }
        Err(error) => {
            assert_eq!(error.kind, ErrorKind::Driver);
            assert!(error.message.contains("ferrosky-devhost.exe"), "{error}");
        }
    }
}

/// The whole path of the daemon: discovery, the choice of the helper, a frame.
#[tokio::test(flavor = "multi_thread")]
#[cfg(target_pointer_width = "64")]
#[ignore = "requires the ASCOM Platform with the 32-bit CCD simulator, and the 32-bit helper"]
async fn the_provider_takes_a_frame_with_a_32_bit_only_camera() {
    use std::sync::Arc;

    use ferrosky_ascom::AscomProvider;
    use ferrosky_core::{CancellationToken, kind::DeviceKind};
    use ferrosky_equipment::{DeviceManager, ExposureRequest, ManagerConfig, claims::ClaimConfig};

    struct Installed(PathBuf);
    impl Drop for Installed {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    let id = "ascom:ccdsimulator.camera";
    let kind = DeviceKind::Camera;
    let claims = tempfile::tempdir().unwrap();
    let manager = DeviceManager::new(ManagerConfig {
        claims: Some(ClaimConfig::new(
            claims.path().to_path_buf(),
            "devhost-test",
        )),
        ..ManagerConfig::default()
    });
    manager.register_provider(Arc::new(AscomProvider));
    let info = |choices: &[ferrosky_equipment::DeviceDescriptor]| {
        let found = choices.iter().find(|choice| choice.id == id);
        found.expect("CCD simulator").driver_info.clone()
    };
    let without = info(&manager.rescan(kind).await.unwrap());
    assert!(without.contains("is missing"), "{without}");

    let beside = std::env::current_exe()
        .unwrap()
        .with_file_name("ferrosky-devhost.exe");
    std::fs::copy(helper_32().expect("32-bit helper"), &beside).unwrap();
    let installed = Installed(beside);
    assert_eq!(
        info(&manager.rescan(kind).await.unwrap()),
        "CCDSimulator.Camera"
    );

    let cancel = CancellationToken::new();
    manager.connect(kind, Some(id), &cancel).await.unwrap();
    let camera = manager.camera().unwrap();
    let caps = camera.state().capabilities.unwrap();
    println!("{caps:?}");
    let started = Instant::now();
    let request = ExposureRequest {
        duration: Duration::from_secs(1),
        light: true,
        subframe: None,
    };
    let frame = camera.expose(request, &cancel).await.unwrap();
    println!(
        "{}x{} after {:?}, {:?}..{:?}",
        frame.width,
        frame.height,
        started.elapsed(),
        frame.pixels.iter().min(),
        frame.pixels.iter().max()
    );
    assert_eq!(
        frame.pixels.len(),
        usize::try_from(frame.width * frame.height).unwrap()
    );
    assert!(frame.pixels.iter().any(|pixel| *pixel != frame.pixels[0]));

    // The driver crashes; the daemon notices it and connects again with a new process.
    let kill = format!(
        "Get-Process ferrosky-devhost | Where-Object Path -eq '{}' | Stop-Process -Force",
        installed.0.display()
    );
    let killed = Command::new("powershell")
        .args(["-NoProfile", "-Command", &kill])
        .status()
        .unwrap();
    assert!(killed.success());
    let error = camera.expose(request, &cancel).await.unwrap_err();
    println!("{error:?}");
    let _ = manager.disconnect(kind).await;
    manager.connect(kind, Some(id), &cancel).await.unwrap();
    let camera = manager.camera().unwrap();
    camera.expose(request, &cancel).await.unwrap();
    manager.shutdown().await;
}
