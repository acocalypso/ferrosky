// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use std::io::{PipeReader, PipeWriter, pipe};
use std::thread;

use ferrosky_ascom_model::AscomError;
use ferrosky_core::frame::{FramePool, Pixels};

use super::*;
use crate::dispatch::mock::{INVALID_OPERATION, Mock, float, int};
use crate::{ComDevice, ComValue, host};

const SHORT: Duration = Duration::from_millis(300);

/// Connect to a helper that a thread of this test plays.
fn connect(
    abandoned: &Arc<AtomicBool>,
    helper: impl FnOnce(PipeReader, PipeWriter) + Send + 'static,
) -> DeviceResult<Remote> {
    let (requests, to_helper) = pipe().unwrap();
    let (from_helper, replies) = pipe().unwrap();
    thread::spawn(move || helper(requests, replies));
    let options = Helper::new("helper.exe").with_timeouts(SHORT, SHORT);
    Remote::attach(from_helper, to_helper, None, options, abandoned.clone())
}

/// Connect to a helper that greets and then answers each request with `reply`.
fn answering(mut reply: impl FnMut(Request) -> Reply + Send + 'static) -> Remote {
    connect(&Arc::default(), move |mut requests, mut replies| {
        wire::write_hello(&mut replies, wire::VERSION).unwrap();
        while let Ok(request) = wire::read_request(&mut requests, &FramePool::new(0)) {
            wire::write_reply(&mut replies, &Ok(reply(request))).unwrap();
        }
    })
    .unwrap()
}

fn get(name: &'static str) -> Request {
    Request::Invoke {
        name: name.into(),
        flags: DISPATCH_PROPERTYGET,
        args: Vec::new(),
    }
}

fn assert_lost(remote: &mut Remote) {
    assert!(remote.is_lost());
    let error = remote.call(get("Name")).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
}

#[test]
fn values_and_images_pass_the_pipes() {
    let values = wire::tests::values();
    let mut queue = values.clone().into_iter();
    let mut remote = answering(move |request| match request {
        Request::Image { width, height, .. } => {
            let count = usize::try_from(width * height).unwrap();
            Reply::Image(Pixels::from_vec(
                (0..=u16::MAX).cycle().take(count).collect(),
            ))
        }
        _ => Reply::Value(queue.next().unwrap_or(ComValue::Empty)),
    });
    for value in values {
        match remote.call(get("Value")).unwrap() {
            Reply::Value(read) => assert_eq!(read, value),
            Reply::Image(_) => panic!("{value:?} became an image"),
        }
    }
    // Far larger than the buffer of a pipe.
    let request = Request::Image {
        width: 2000,
        height: 1500,
        pool: FramePool::new(1),
    };
    match remote.call(request).unwrap() {
        Reply::Image(pixels) => {
            assert_eq!(pixels.len(), 3_000_000);
            assert_eq!(pixels[70_000], 4_464);
        }
        Reply::Value(value) => panic!("{value:?}"),
    }
}

#[test]
fn a_helper_of_another_version_is_refused() {
    let error = connect(&Arc::default(), |_, mut replies| {
        wire::write_hello(&mut replies, wire::VERSION + 1).unwrap();
    })
    .err()
    .unwrap();
    assert_eq!(error.kind, ErrorKind::Driver);
    assert!(error.message.contains("protocol 2"), "{error}");
}

#[test]
fn another_program_is_not_taken_for_a_helper() {
    let error = connect(&Arc::default(), |_, mut replies| {
        replies.write_all(b"Usage: helper [options]\n").unwrap();
    })
    .err()
    .unwrap();
    assert_eq!(error.kind, ErrorKind::Disconnected);
}

#[test]
fn a_helper_that_ends_during_a_call_disconnects() {
    let mut remote = connect(&Arc::default(), |mut requests, mut replies| {
        wire::write_hello(&mut replies, wire::VERSION).unwrap();
        wire::read_request(&mut requests, &FramePool::new(0)).unwrap();
        // A crash in the middle of an answer.
        replies.write_all(&[200, 0, 0, 0, 0, 1]).unwrap();
    })
    .unwrap();
    let error = remote.call(get("Temperature")).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    assert_lost(&mut remote);
}

#[test]
fn a_call_that_hangs_times_out() {
    let mut remote = connect(&Arc::default(), |requests, mut replies| {
        wire::write_hello(&mut replies, wire::VERSION).unwrap();
        thread::sleep(Duration::from_secs(5));
        drop(requests);
    })
    .unwrap();
    let started = Instant::now();
    let error = remote.call(get("Temperature")).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Timeout);
    assert!(error.message.contains("Temperature"), "{error}");
    assert!((SHORT..Duration::from_secs(3)).contains(&started.elapsed()));
    assert_lost(&mut remote);
}

#[test]
fn a_dropped_device_gives_a_hanging_call_up_early() {
    let abandoned = Arc::new(AtomicBool::new(false));
    let mut remote = connect(&abandoned, |requests, mut replies| {
        wire::write_hello(&mut replies, wire::VERSION).unwrap();
        thread::sleep(Duration::from_secs(5));
        drop(requests);
    })
    .unwrap();
    remote.helper = remote
        .helper
        .clone()
        .with_timeouts(CALL_TIMEOUT, CALL_TIMEOUT);
    abandoned.store(true, Ordering::Release);
    let started = Instant::now();
    let error = remote.call(get("Temperature")).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Timeout);
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_helper_side_answers_from_its_apartment() {
    let mock = Mock::default();
    mock.on("Position", [int(7)])
        .on("Rate", [float(0.5)])
        .on("TargetDeclination", [INVALID_OPERATION]);
    let device = ComDevice::deferred().unwrap();
    mock.install(&device).await;
    let journal = mock.clone();
    tokio::task::spawn_blocking(move || {
        let mut remote = connect(&Arc::default(), move |requests, replies| {
            host::run(requests, replies, device).unwrap();
        })
        .unwrap();
        let answer = remote.call(get("Position")).unwrap();
        assert!(matches!(answer, Reply::Value(ComValue::Int(7))));
        let put = Request::Invoke {
            name: "Rate".into(),
            flags: windows::Win32::System::Com::DISPATCH_PROPERTYPUT,
            args: vec![ComValue::Float(1.25)],
        };
        remote.call(put).unwrap();
        assert_eq!(journal.writes(), ["Rate=1.25"]);
        let error = remote.call(get("Missing")).unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotSupported);
        // The code of the driver decides about some errors, so it has to arrive.
        let error = remote.call(get("TargetDeclination")).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Conflict);
        let source = error.source.unwrap();
        let source = source.downcast_ref::<AscomError>().unwrap();
        assert_eq!(source.raw().cast_unsigned(), 0x8004_040B);
        // The driver is gone after a release, but the helper still answers.
        remote.call(Request::Release).unwrap();
        let error = remote.call(get("Position")).unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotConnected);
        assert!(error.reason.is_some());
        assert!(!remote.is_lost());
    })
    .await
    .unwrap();
}

#[test]
fn only_a_32_bit_program_beside_the_daemon_is_the_helper() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = dir.path().join("ferroskyd.exe");
    let helper = dir.path().join(PROGRAM);
    let error = Helper::beside(&daemon).unwrap_err();
    assert!(error.message.ends_with("is missing"), "{error}");

    let mut program = vec![0; 0x90];
    program[0x3c] = 0x80;
    for (machine, right) in [([0x64, 0x86], false), ([0x4c, 0x01], true)] {
        program[0x80..0x84].copy_from_slice(b"PE\0\0");
        program[0x84..0x86].copy_from_slice(&machine);
        std::fs::write(&helper, &program).unwrap();
        assert_eq!(Helper::beside(&daemon).is_ok(), right);
    }
    std::fs::write(&helper, b"MZ").unwrap();
    let error = Helper::beside(&daemon).unwrap_err();
    assert!(error.message.contains("not the 32-bit program"), "{error}");
}

#[test]
fn a_helper_that_cannot_start_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let helper = Helper::new(dir.path().join(PROGRAM));
    let error = Remote::start(&helper, Arc::default()).err().unwrap();
    assert_eq!(error.kind, ErrorKind::Driver);
}
