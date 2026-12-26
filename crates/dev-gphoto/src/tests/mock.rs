// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A scripted camera shaped like a real configuration tree.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_raw::{DecodedRaw, RawGeometry};
use parking_lot::Mutex;

use crate::driver::{Decode, Env};
use crate::io::{Backend, CameraEvent, CameraFile, CameraIo, Detected, GpError, GpResult};
use crate::session::Timing;

/// Settings of the owner's Canon EOS 550D, read with libgphoto2 2.5.31 (private values removed).
const CANON_550D: &str = include_str!("../testdata/canon-eos-550d.txt");

#[derive(Clone, Default)]
struct Setting {
    toggle: bool,
    value: String,
    choices: Vec<String>,
}

#[derive(Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent switches of a script"
)]
pub(super) struct State {
    pub(super) model: String,
    settings: BTreeMap<String, Setting>,
    /// Errors for the next writes of a setting.
    pub(super) refuse: BTreeMap<String, VecDeque<GpError>>,
    /// Every accepted write.
    pub(super) written: Vec<(String, String)>,
    pub(super) events: VecDeque<GpResult<CameraEvent>>,
    pub(super) files: Vec<String>,
    pub(super) deleted: Vec<String>,
    pub(super) shutter_opened: Option<Instant>,
    /// How long the shutter was open in bulb.
    pub(super) bulb_times: Vec<Duration>,
    pub(super) capture_time: Duration,
    pub(super) capture_error: Option<GpError>,
    pub(super) open_error: Option<GpError>,
    /// The bulb image never shows up.
    pub(super) lose_images: bool,
    /// Files arrive with damaged content.
    pub(super) damage_files: bool,
    /// Every reading fails as after unplugging.
    pub(super) unplugged: bool,
    pub(super) library_missing: bool,
    pub(super) opened: usize,
    pub(super) closed: usize,
    pub(super) port: String,
    counter: u32,
}

impl State {
    pub(super) fn put(&mut self, name: &str, value: &str, choices: &[&str]) {
        self.settings.insert(
            name.into(),
            Setting {
                toggle: false,
                value: value.into(),
                choices: choices.iter().map(ToString::to_string).collect(),
            },
        );
    }

    pub(super) fn put_toggle(&mut self, name: &str) {
        self.settings.insert(
            name.into(),
            Setting {
                toggle: true,
                value: "2".into(),
                choices: Vec::new(),
            },
        );
    }

    pub(super) fn remove(&mut self, name: &str) {
        self.settings.remove(name);
    }

    pub(super) fn value(&self, name: &str) -> &str {
        &self.settings[name].value
    }

    /// Values written to one setting, in order.
    pub(super) fn writes(&self, name: &str) -> Vec<&str> {
        let own = self.written.iter().filter(|(other, _)| other == name);
        own.map(|(_, value)| value.as_str()).collect()
    }

    fn format(&self) -> String {
        ["imageformat", "imagequality"]
            .iter()
            .find_map(|name| self.settings.get(*name))
            .map_or_default(|setting| setting.value.clone())
    }

    /// Store the files of one picture, the RAW file first.
    fn store(&mut self) -> Vec<CameraFile> {
        self.counter += 1;
        let format = self.format();
        let mut names = Vec::new();
        if format.contains("RAW") || format.contains("NEF") {
            names.push(format!("IMG_{:04}.CR2", self.counter));
        }
        if names.is_empty() || format.contains('+') {
            names.push(format!("IMG_{:04}.JPG", self.counter));
        }
        self.files.extend(names.iter().cloned());
        let file = |name| CameraFile {
            folder: "/".into(),
            name,
        };
        names.into_iter().map(file).collect()
    }

    fn open_shutter(&mut self) {
        self.shutter_opened = Some(Instant::now());
    }

    fn close_shutter(&mut self) {
        if let Some(opened) = self.shutter_opened.take() {
            self.bulb_times.push(opened.elapsed());
            self.events.push_back(Ok(CameraEvent::Other));
            if !self.lose_images {
                for file in self.store() {
                    self.events.push_back(Ok(CameraEvent::FileAdded(file)));
                }
            }
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Mock(pub(super) Arc<Mutex<State>>);

impl Mock {
    /// The owner's camera.
    pub(super) fn canon_550d() -> Self {
        let mut state = State {
            model: "Canon EOS 550D".into(),
            port: "usb:003,003".into(),
            capture_time: Duration::from_millis(20),
            ..State::default()
        };
        for line in CANON_550D.lines() {
            let (path, rest) = line.split_once(" [").unwrap();
            let (kind, rest) = rest.split_once("] = ").unwrap();
            let (value, choices) = rest.rsplit_once(" [").unwrap();
            let unquote = |text: &str| text.trim_matches('\'').to_owned();
            state.settings.insert(
                path.rsplit_once('/').unwrap().1.to_owned(),
                Setting {
                    toggle: kind == "TOGGLE",
                    value: unquote(value),
                    choices: choices
                        .trim_end_matches(']')
                        .split("', '")
                        .map(unquote)
                        .filter(|choice| !choice.is_empty())
                        .collect(),
                },
            );
        }
        Self(Arc::new(Mutex::new(state)))
    }

    pub(super) fn nikon() -> Self {
        let mut state = State {
            model: "Nikon DSC D5300".into(),
            port: "usb:001,009".into(),
            capture_time: Duration::from_millis(20),
            ..State::default()
        };
        state.put("expprogram", "M", &["M", "P", "A", "S"]);
        state.put("iso", "ISO 200", &["ISO 100", "ISO 200", "ISO 1600"]);
        state.put(
            "shutterspeed",
            "0.0100s",
            &["0.0002s", "0.0100s", "1.0000s", "30.0000s", "Bulb"],
        );
        state.put(
            "imagequality",
            "JPEG Fine",
            &["JPEG Fine", "NEF+Fine", "NEF (Raw)"],
        );
        state.put(
            "capturetarget",
            "Memory card",
            &["Internal RAM", "Memory card"],
        );
        state.put("batterylevel", "100%", &[]);
        state.put_toggle("bulb");
        Self(Arc::new(Mutex::new(state)))
    }

    pub(super) fn edit(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.0.lock());
    }

    pub(super) fn env(&self) -> Env {
        let decode: Decode = Arc::new(decode);
        Env {
            backend: Arc::new(self.clone()),
            load_decoder: Arc::new(move || Ok(decode.clone())),
            sensors: Arc::default(),
            timing: Timing {
                retry: Duration::from_millis(2),
                event: Duration::from_millis(5),
                aborted_file: Duration::from_millis(200),
                closing_file: Duration::from_millis(100),
                file: Duration::from_millis(300),
                companion: Duration::from_millis(30),
            },
        }
    }
}

/// A frame of 6 × 4 pixels; the file content must be its name.
fn decode(bytes: &[u8], pool: &FramePool) -> io::Result<DecodedRaw> {
    if !bytes.ends_with(b".CR2") {
        return Err(io::Error::other("not a RAW file"));
    }
    Ok(DecodedRaw {
        frame: RawFrame {
            width: 6,
            height: 4,
            bit_depth: 14,
            pixels: pool.acquire(24).freeze(),
            sensor_type: SensorType::Gbrg,
            bayer_offset: (0, 0),
            exposure_start: jiff::Timestamp::UNIX_EPOCH,
            exposure_duration: Duration::ZERO,
        },
        camera_make: "Canon".into(),
        camera_model: "EOS 550D".into(),
        geometry: RawGeometry {
            raw_width: 8,
            raw_height: 6,
            left_margin: 2,
            top_margin: 2,
        },
        black_level: Some(2048),
        white_level: 15_600,
        iso_speed: None,
        aperture: None,
        focal_length_mm: None,
    })
}

impl Backend for Mock {
    fn autodetect(&self) -> DeviceResult<Vec<Detected>> {
        let state = self.0.lock();
        if state.library_missing {
            return Err(DeviceError::new(
                ErrorKind::NotSupported,
                "libgphoto2 is not available",
            ));
        }
        let camera = |model: &str, port: &str| Detected {
            model: model.into(),
            port: port.into(),
        };
        Ok(vec![
            camera(&state.model, "usb:"),
            camera(&state.model, &state.port),
            camera("Mass Storage Camera", "disk:/media/card"),
        ])
    }

    fn open(&self, port: &str) -> DeviceResult<Box<dyn CameraIo>> {
        let mut state = self.0.lock();
        assert_eq!(port, state.port);
        if let Some(error) = state.open_error {
            return Err(error.during("open the camera"));
        }
        state.opened += 1;
        Ok(Box::new(MockCamera(self.clone())))
    }

    fn version(&self) -> String {
        "2.5.31".into()
    }
}

struct MockCamera(Mock);

impl Drop for MockCamera {
    fn drop(&mut self) {
        self.0.0.lock().closed += 1;
    }
}

impl CameraIo for MockCamera {
    fn get(&mut self, name: &str) -> GpResult<String> {
        let state = self.0.0.lock();
        assert!(
            state.shutter_opened.is_none(),
            "reading {name} disturbs a bulb exposure"
        );
        if state.unplugged {
            return Err(GpError(-7));
        }
        let setting = state.settings.get(name).ok_or(GpError::BAD_PARAMETERS)?;
        Ok(setting.value.clone())
    }

    fn choices(&mut self, name: &str) -> GpResult<Vec<String>> {
        let state = self.0.0.lock();
        let setting = state.settings.get(name).ok_or(GpError::BAD_PARAMETERS)?;
        if setting.choices.is_empty() {
            return Err(GpError::NOT_SUPPORTED);
        }
        Ok(setting.choices.clone())
    }

    fn set(&mut self, name: &str, value: &str) -> GpResult<()> {
        let mut state = self.0.0.lock();
        if let Some(error) = state.refuse.get_mut(name).and_then(VecDeque::pop_front) {
            return Err(error);
        }
        let setting = state
            .settings
            .get_mut(name)
            .ok_or(GpError::BAD_PARAMETERS)?;
        let listed = setting.choices.is_empty() || setting.choices.iter().any(|c| c == value);
        if !listed || (setting.toggle && !["0", "1"].contains(&value)) {
            return Err(GpError::BAD_PARAMETERS);
        }
        setting.value = value.to_owned();
        state.written.push((name.to_owned(), value.to_owned()));
        match (name, value) {
            ("eosremoterelease", "Immediate" | "Press Full") | ("bulb", "1") => {
                if state.value("shutterspeed").eq_ignore_ascii_case("bulb") {
                    state.open_shutter();
                    return Ok(());
                }
                assert_eq!(
                    value, "Immediate",
                    "only a release without focusing is timed"
                );
                if let Some(error) = state.capture_error.take() {
                    return Err(error);
                }
                let time = state.capture_time;
                drop(state);
                std::thread::sleep(time);
                let mut state = self.0.0.lock();
                let files = state.store();
                let added = |file| Ok(CameraEvent::FileAdded(file));
                state.events.extend(files.into_iter().map(added));
            }
            ("eosremoterelease", "Release Full") | ("bulb", "0") => state.close_shutter(),
            _ => {}
        }
        Ok(())
    }

    fn capture(&mut self) -> GpResult<CameraFile> {
        let time = {
            let mut state = self.0.0.lock();
            assert!(!state.value("shutterspeed").eq_ignore_ascii_case("bulb"));
            if let Some(error) = state.capture_error.take() {
                return Err(error);
            }
            state.capture_time
        };
        std::thread::sleep(time);
        let mut state = self.0.0.lock();
        let mut files = state.store().into_iter();
        let first = files.next().unwrap();
        state
            .events
            .extend(files.map(|file| Ok(CameraEvent::FileAdded(file))));
        Ok(first)
    }

    fn wait_event(&mut self, timeout: Duration) -> GpResult<CameraEvent> {
        if let Some(event) = self.0.0.lock().events.pop_front() {
            return event;
        }
        std::thread::sleep(timeout.min(Duration::from_millis(2)));
        Ok(CameraEvent::Timeout)
    }

    fn read_file(&mut self, file: &CameraFile, sink: &mut dyn FnMut(&[u8])) -> GpResult<()> {
        let state = self.0.0.lock();
        if !state.files.contains(&file.name) {
            return Err(GpError(-108));
        }
        sink(if state.damage_files {
            b"damaged"
        } else {
            file.name.as_bytes()
        });
        Ok(())
    }

    fn delete_file(&mut self, file: &CameraFile) -> GpResult<()> {
        let mut state = self.0.0.lock();
        let index = state.files.iter().position(|name| *name == file.name);
        let name = index.map(|index| state.files.remove(index));
        state.deleted.push(name.ok_or(GpError(-108))?);
        Ok(())
    }
}
