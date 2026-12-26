// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The ring within one process, between threads and between processes.

use ferrosky_framering::{FrameInfo, Layout, Reader, WriteError, Writer, region_name};
use std::io::ErrorKind;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn name(test: &str) -> String {
    region_name(&format!("test-{}", std::process::id()), "plugin", test)
}

fn info(width: u32, height: u32) -> FrameInfo {
    FrameInfo {
        timestamp_ns: 1_234_567_890,
        exposure_ns: 5_000_000,
        width,
        height,
        roi_x: 16,
        roi_y: 32,
        bit_depth: 12,
        sensor_type: 2,
        bayer_offset: (1, 0),
        ..FrameInfo::default()
    }
}

/// A frame whose pixels all follow from its number.
fn frame(number: u64, pixels: usize) -> Vec<u16> {
    (0..pixels)
        .map(|i| (number as usize).wrapping_mul(31).wrapping_add(i) as u16)
        .collect()
}

#[test]
fn a_frame_arrives_as_it_was_written() {
    let name = name("roundtrip");
    let mut writer = Writer::create(&name, Layout::new(4, 40).unwrap()).unwrap();
    let mut reader = Reader::open(&name).unwrap();
    assert_eq!(reader.layout(), writer.layout());
    let mut pixels = Vec::new();
    assert_eq!(reader.read_next(&mut pixels), None);
    // Sizes with and without an incomplete last word, also smaller than the one before.
    for (width, height) in [(7, 5), (8, 5), (1, 1), (3, 3)] {
        let sent = frame(width.into(), (width * height) as usize);
        let seq = writer.write(&info(width, height), &sent).unwrap();
        let got = reader.read_next(&mut pixels).unwrap();
        assert_eq!(
            got,
            FrameInfo {
                seq,
                ..info(width, height)
            }
        );
        assert_eq!(pixels, sent);
    }
    assert_eq!(reader.read_next(&mut pixels), None);
    assert_eq!(reader.dropped(), 0);
}

#[test]
fn a_frame_that_does_not_fit_is_refused() {
    let mut writer = Writer::create(&name("refused"), Layout::new(3, 16).unwrap()).unwrap();
    assert_eq!(writer.write(&info(4, 4), &[0; 15]), Err(WriteError::Shape));
    let most = writer.layout().max_pixels();
    let too_many = vec![0; most + 1];
    let size = info(u32::try_from(most).unwrap() + 1, 1);
    assert_eq!(writer.write(&size, &too_many), Err(WriteError::TooLarge));
    assert_eq!(writer.write(&info(4, 4), &[0; 16]), Ok(1));
}

#[test]
fn impossible_sizes_are_refused() {
    for (slots, pixels) in [
        (2, 100),
        (257, 100),
        (8, 0),
        (8, usize::MAX),
        (8, usize::MAX / 4),
    ] {
        assert_eq!(Layout::new(slots, pixels), None, "{slots} {pixels}");
    }
}

#[test]
fn a_slow_reader_counts_what_it_lost() {
    let name = name("slow");
    let mut writer = Writer::create(&name, Layout::new(4, 16).unwrap()).unwrap();
    let mut reader = Reader::open(&name).unwrap();
    let mut newest = Reader::open(&name).unwrap();
    for number in 1..=10 {
        writer.write(&info(4, 4), &frame(number, 16)).unwrap();
    }
    let mut pixels = Vec::new();
    let mut read = Vec::new();
    while let Some(info) = reader.read_next(&mut pixels) {
        assert_eq!(pixels, frame(info.seq, 16));
        read.push(info.seq);
    }
    assert_eq!(
        read,
        [8, 9, 10],
        "the slot that is written next is not read"
    );
    assert_eq!(reader.dropped(), 7);

    assert_eq!(newest.read_newest(&mut pixels).unwrap().seq, 10);
    assert_eq!(newest.read_newest(&mut pixels), None);
    assert_eq!(newest.dropped(), 9);
    // A reader that comes later starts with the next frame.
    let mut late = Reader::open(&name).unwrap();
    assert_eq!(late.read_next(&mut pixels), None);
}

#[test]
fn a_reader_counts_frames_that_never_reached_the_ring() {
    let name = name("skip");
    let mut writer = Writer::create(&name, Layout::new(4, 16).unwrap()).unwrap();
    let mut reader = Reader::open(&name).unwrap();
    let mut pixels = Vec::new();
    writer.write(&info(4, 4), &frame(1, 16)).unwrap();
    writer.skip(1);
    assert_eq!(writer.write(&info(4, 4), &frame(3, 16)), Ok(3));
    assert_eq!(reader.read_next(&mut pixels).unwrap().seq, 1);
    assert_eq!(reader.read_next(&mut pixels).unwrap().seq, 3);
    assert_eq!(reader.dropped(), 1);
    // A long gap, larger than the ring.
    writer.skip(100);
    writer.write(&info(4, 4), &frame(104, 16)).unwrap();
    assert_eq!(reader.read_next(&mut pixels).unwrap().seq, 104);
    assert_eq!(pixels, frame(104, 16));
    assert_eq!(reader.dropped(), 101);
}

#[test]
fn the_two_kinds_of_loss_are_counted_apart() {
    let name = name("kinds");
    let mut writer = Writer::create(&name, Layout::new(4, 4).unwrap()).unwrap();
    // Losses before the reader came are not its own.
    writer.skip(5);
    writer.write(&info(2, 2), &[0; 4]).unwrap();
    let mut reader = Reader::open(&name).unwrap();
    let mut pixels = Vec::new();
    writer.skip(2);
    writer.write(&info(2, 2), &[0; 4]).unwrap();
    reader.read_next(&mut pixels).unwrap();
    assert_eq!((reader.lost(), reader.overwritten()), (2, 0));
    // Ten frames into four slots, three of them lost on the way.
    for _ in 0..10 {
        writer.write(&info(2, 2), &[0; 4]).unwrap();
    }
    writer.skip(3);
    writer.write(&info(2, 2), &[0; 4]).unwrap();
    while reader.read_next(&mut pixels).is_some() {}
    assert_eq!(reader.lost(), 5);
    assert_eq!(reader.overwritten(), reader.dropped() - 5);
    assert!(reader.overwritten() > 0);
}

#[test]
fn the_end_of_a_stream_is_visible_and_its_name_is_free() {
    let name = name("end");
    let mut writer = Writer::create(&name, Layout::new(3, 16).unwrap()).unwrap();
    let mut reader = Reader::open(&name).unwrap();
    assert!(!reader.is_closed());
    assert!(reader.silence() < Duration::from_secs(5));
    writer.write(&info(4, 4), &[9; 16]).unwrap();
    drop(writer);
    assert!(reader.is_closed());
    let mut pixels = Vec::new();
    assert!(
        reader.read_next(&mut pixels).is_some(),
        "what is left can be read"
    );
    drop(reader);
    assert_eq!(Reader::open(&name).unwrap_err().kind(), ErrorKind::NotFound);
    Writer::create(&name, Layout::new(3, 32).unwrap()).unwrap();
}

#[test]
fn a_reader_never_sees_half_a_frame() {
    const SIDE: u32 = 128;
    let name = name("torn");
    let mut writer = Writer::create(&name, Layout::new(3, 1 << 14).unwrap()).unwrap();
    let mut readers: Vec<_> = (0..2).map(|_| Reader::open(&name).unwrap()).collect();
    let end = Instant::now() + Duration::from_millis(800);
    std::thread::scope(|scope| {
        let reading: Vec<_> = readers
            .iter_mut()
            .map(|reader| {
                scope.spawn(move || {
                    let (mut pixels, mut count, mut last) = (Vec::new(), 0_u64, 0);
                    loop {
                        let closed = reader.is_closed();
                        while let Some(info) = reader.read_next(&mut pixels) {
                            let value = info.seq as u16;
                            assert!(pixels.iter().all(|p| *p == value), "torn {}", info.seq);
                            assert!(info.seq > last);
                            last = info.seq;
                            count += 1;
                        }
                        if closed {
                            return (count, last, reader.dropped());
                        }
                        std::hint::spin_loop();
                    }
                })
            })
            .collect();
        let mut number = 0_u64;
        while Instant::now() < end {
            number += 1;
            let pixels = vec![number as u16; 1 << 14];
            writer.write(&info(SIDE, SIDE), &pixels).unwrap();
        }
        drop(writer);
        for reader in reading {
            let (count, last, dropped) = reader.join().unwrap();
            assert_eq!(last, number);
            assert_eq!(count + dropped, number, "every frame is read or counted");
            assert!(count > 0);
        }
    });
}

/// Run this test binary again as the other process.
fn child(role: &str, name: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "other_process", "--nocapture"])
        .env("FRAMERING_ROLE", role)
        .env("FRAMERING_NAME", name)
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    command
}

/// Not a test of its own: the other side of the two tests below.
#[test]
fn other_process() {
    let Ok(role) = std::env::var("FRAMERING_ROLE") else {
        return;
    };
    let name = std::env::var("FRAMERING_NAME").unwrap();
    if role == "write" {
        let mut writer = Writer::create(&name, Layout::new(8, 64).unwrap()).unwrap();
        for number in 1..=u64::MAX {
            writer.write(&info(8, 8), &frame(number, 64)).unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let mut reader = Reader::open(&name).unwrap();
    let mut pixels = Vec::new();
    let end = Instant::now() + Duration::from_secs(20);
    let mut count = 0;
    while Instant::now() < end {
        if let Some(info) = reader.read_next(&mut pixels) {
            assert_eq!(pixels, frame(info.seq, 64));
            count += 1;
            if count == 50 {
                // Leave without cleaning up, like a crash.
                std::process::exit(0);
            }
        }
        std::thread::yield_now();
    }
    panic!("only {count} frames");
}

#[test]
fn a_crashed_reader_does_not_disturb_the_writer() {
    let name = name("reader-crash");
    let mut writer = Writer::create(&name, Layout::new(8, 64).unwrap()).unwrap();
    let mut other = child("read", &name).spawn().unwrap();
    let mut number = 0;
    let status = loop {
        number += 1;
        assert_eq!(writer.write(&info(8, 8), &frame(number, 64)), Ok(number));
        if let Some(status) = other.try_wait().unwrap() {
            break status;
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    assert!(status.success(), "{status}");
    let mut reader = Reader::open(&name).unwrap();
    writer.write(&info(8, 8), &frame(number + 1, 64)).unwrap();
    assert_eq!(reader.read_next(&mut Vec::new()).unwrap().seq, number + 1);
}

#[test]
fn a_crashed_writer_leaves_silence_and_its_name_can_be_used_again() {
    let name = name("writer-crash");
    let mut other = child("write", &name).spawn().unwrap();
    let start = Instant::now();
    let mut reader = loop {
        match Reader::open(&name) {
            Ok(reader) => break reader,
            Err(error) => assert!(start.elapsed() < Duration::from_secs(20), "{error}"),
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let mut pixels = Vec::new();
    while reader.read_next(&mut pixels).is_none() {
        assert!(start.elapsed() < Duration::from_secs(20));
    }
    other.kill().unwrap();
    other.wait().unwrap();
    while reader.read_next(&mut pixels).is_some() {}
    std::thread::sleep(Duration::from_millis(150));
    assert!(!reader.is_closed(), "nobody could say goodbye");
    assert!(reader.silence() >= Duration::from_millis(100));
    drop(reader);
    Writer::create(&name, Layout::new(3, 16).unwrap()).unwrap();
}

#[test]
fn a_single_slot_hands_over_one_frame_at_a_time() {
    let name = name("single");
    let layout = Layout::single(12).unwrap();
    assert!(Layout::new(1, 12).is_none());
    let mut writer = Writer::create(&name, layout).unwrap();
    let mut reader = Reader::open(&name).unwrap();
    for number in 1..=3 {
        let pixels = frame(number, 12);
        writer.write(&info(4, 3), &pixels).unwrap();
        let (info, read) = reader.read_newest_with(|len| vec![0; len]).unwrap();
        assert_eq!((info.seq, read), (number, pixels));
        assert!(reader.read_newest_with(|len| vec![0; len]).is_none());
    }
    assert_eq!(reader.dropped(), 0);
    let mut late = Reader::open(&name).unwrap().from_newest();
    assert_eq!(late.read_newest(&mut Vec::new()).unwrap().seq, 3);
    // Without the name the two sides still have the memory.
    ferrosky_framering::unlink(&name);
    // A buffer of the wrong size gets no frame.
    writer.write(&info(4, 3), &frame(4, 12)).unwrap();
    assert!(reader.read_newest_with(|_| Vec::new()).is_none());
}
