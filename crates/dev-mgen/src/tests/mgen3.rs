// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The MGEN-3 driver against a scripted `MG3lib`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_core::error::ErrorKind;
use ferrosky_guiding::{DitherSpec, Guider, GuiderError, GuiderState, SettleSpec};
use parking_lot::Mutex;

use crate::device::{Mgen, NO_CALIBRATION, has_reason};
use crate::mg3lib::Mg3Lib;
use crate::mgen3::{
    CANT_READ_PROTOCOL, CMD_EXEC_ERROR, CalibData, DitherParams, FAILED_TO_OPEN_DEVICE, FUNC_BUSY,
    FrameData, Mg3Api, Mgen3, function_result,
};
use crate::{Button, DisplayImage, LedColor, MgenConfig, MgenGuider, Model};

#[derive(Default)]
struct State {
    open_codes: Vec<i32>,
    calls: Vec<String>,
    calibrated: bool,
    guiding: bool,
    /// Function state queries that still answer busy.
    busy: u32,
    running: &'static str,
    result: i32,
    frame: u32,
    dither_code: i32,
    dither_active: u32,
}

#[derive(Clone, Default)]
struct Api(Arc<Mutex<State>>);

impl Api {
    fn call(&self, name: impl Into<String>) -> i32 {
        self.0.lock().calls.push(name.into());
        0
    }

    fn start(&self, name: &'static str) -> i32 {
        let mut state = self.0.lock();
        state.calls.push(name.into());
        state.running = name;
        state.busy = 1;
        0
    }

    fn count(&self, name: &str) -> usize {
        self.0.lock().calls.iter().filter(|c| *c == name).count()
    }
}

impl Mg3Api for Api {
    fn poll_device(&mut self) -> i32 {
        self.call("poll")
    }
    fn open(&mut self) -> i32 {
        self.call("open");
        let mut state = self.0.lock();
        if state.open_codes.is_empty() {
            0
        } else {
            state.open_codes.remove(0)
        }
    }
    fn close(&mut self) {
        self.call("close");
    }
    fn pulse_esc(&mut self, ms: i32) -> i32 {
        self.call(format!("esc {ms}"))
    }
    fn update_display(&mut self, frame: &mut [u16], leds: &mut [u8; 12], full: bool) -> i32 {
        frame[0] = 0xf800;
        *leds = [7, 2, 7, 1, 3, 0, 9, 0, 0, 0, 3, 0];
        self.call(format!("display {full}"))
    }
    fn button(&mut self, code: i32, up: bool) -> i32 {
        self.call(format!("button {code} {up}"))
    }
    fn dither(&mut self) -> i32 {
        self.call("dither");
        self.0.lock().dither_code
    }
    fn dither_state(&mut self, state: &mut i32) -> i32 {
        let mut shared = self.0.lock();
        *state = 0b1100_0000 | i32::from(shared.dither_active > 0);
        shared.dither_active = shared.dither_active.saturating_sub(1);
        0
    }
    fn read_dither_params(&mut self, params: &mut DitherParams) -> i32 {
        assert_eq!(params.str_size, 16);
        params.diameter = 4.0;
        0
    }
    fn read_imaging(&mut self, gain: &mut i32, exposure_ms: &mut i32) -> i32 {
        (*gain, *exposure_ms) = (3, 1500);
        0
    }
    fn set_imaging(&mut self, gain: i32, exposure_ms: i32) -> i32 {
        self.call(format!("imaging {gain} {exposure_ms}"))
    }
    fn read_calibration(&mut self, data: &mut CalibData) -> i32 {
        assert_eq!(data.str_size, 20);
        if self.0.lock().calibrated {
            (data.ra_x, data.ra_y, data.dec_x, data.dec_y) = (3.0, 0.0, 0.0, 2.0);
        }
        0
    }
    fn set_calibration(&mut self, data: &mut CalibData) -> i32 {
        assert!(data.ra_x.abs() < 1e-6);
        self.0.lock().calibrated = false;
        self.call("clear")
    }
    fn start_star_search(&mut self) -> i32 {
        self.start("search")
    }
    fn start_calibration(&mut self) -> i32 {
        self.start("calibrate")
    }
    fn start_guiding(&mut self) -> i32 {
        self.start("guide")
    }
    fn stop_guiding(&mut self) -> i32 {
        self.0.lock().guiding = false;
        self.call("stop")
    }
    fn cancel_function(&mut self) -> i32 {
        self.call("cancel");
        FUNC_BUSY
    }
    fn function_state(&mut self, result: &mut i32) -> i32 {
        let mut state = self.0.lock();
        if state.busy > 0 {
            state.busy -= 1;
            return FUNC_BUSY;
        }
        *result = 0;
        match std::mem::take(&mut state.running) {
            "calibrate" => {
                *result = state.result;
                state.calibrated = state.result == 0;
            }
            "guide" if state.calibrated => state.guiding = true,
            "guide" => *result = 500,
            _ => {}
        }
        0
    }
    fn last_frame(&mut self, data: &mut FrameData) -> i32 {
        let mut state = self.0.lock();
        state.frame += 1;
        data.star_present = 1;
        data.ag_enabled = i32::from(state.guiding);
        data.frame_idx = state.frame;
        data.pos_x = 0.5;
        data.pos_y = 0.25;
        data.ag_center_x = 0.25;
        data.cal_ra_x = 1.0;
        data.cal_dec_y = 1.0;
        0
    }
}

fn guider(api: &Api) -> MgenGuider {
    let api = api.clone();
    let config = MgenConfig {
        poll_interval: Duration::from_millis(5),
        ..MgenConfig::default()
    };
    MgenGuider::with_factory(Model::Mgen3, config, move || {
        Ok(Box::new(Mgen3::new(api.clone(), |_| {})))
    })
}

fn settle() -> SettleSpec {
    SettleSpec {
        pixels: 1.5,
        time_s: 0.03,
        timeout_s: 5.0,
    }
}

#[test]
fn frame_data_has_the_library_layout() {
    let expected = if size_of::<usize>() == 8 { 80 } else { 76 };
    assert_eq!(size_of::<FrameData>(), expected);
    assert_eq!(size_of::<CalibData>(), 20);
    assert_eq!(size_of::<DitherParams>(), 16);
}

#[test]
fn opening_presses_esc_on_a_switched_off_mgen() {
    let api = Api::default();
    api.0.lock().open_codes = vec![CANT_READ_PROTOCOL];
    Mgen3::new(api.clone(), |_| {}).open().unwrap();
    assert_eq!(api.0.lock().calls, ["poll", "open", "esc 200", "open"]);

    api.0.lock().open_codes = vec![FAILED_TO_OPEN_DEVICE];
    let error = Mgen3::new(api.clone(), |_| {}).open().unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
    assert!(error.message.contains("no MGEN-3 found"));
}

#[test]
fn a_missing_library_says_where_it_was_looked_for() {
    let path = PathBuf::from("/nonexistent/MG3lib.dll");
    let Err(error) = Mg3Lib::load(&path) else {
        panic!("must not load");
    };
    assert_eq!(error.kind, ErrorKind::NotFound);
    assert!(error.message.contains("MG3lib.dll"));
}

#[test]
fn function_results() {
    assert!(function_result(0).is_ok() && function_result(1).is_ok());
    assert!(has_reason(
        &function_result(500).unwrap_err(),
        NO_CALIBRATION
    ));
    assert!(
        function_result(110)
            .unwrap_err()
            .message
            .contains("no guide star")
    );
    assert_eq!(function_result(400).unwrap_err().kind, ErrorKind::Busy);
    assert!(function_result(1000).unwrap_err().message.contains("1000"));
}

#[tokio::test]
async fn guides_dithers_and_stops() {
    let api = Api::default();
    let guider = guider(&api);
    let ct = CancellationToken::new();
    guider.connect(&ct).await.unwrap();
    let report = guider.start_guiding(false, settle(), &ct).await.unwrap();
    assert!(report.success, "{report:?}");
    assert_eq!(api.count("search"), 1);
    assert_eq!(api.count("clear"), 1);
    assert_eq!(api.count("calibrate"), 1);
    assert_eq!(api.count("guide"), 1);
    let calibration = guider.calibration().unwrap();
    assert!((calibration.ra_rate_px_per_s - 3.0).abs() < 1e-6);
    assert!((calibration.dec_angle_deg - 90.0).abs() < 1e-6);
    assert!(calibration.orthogonality_error_deg.abs() < 1e-6);
    let step = &guider.steps_after(0, 1)[0];
    assert!((step.ra_distance_raw - 0.25).abs() < 1e-9);
    assert!((step.dec_distance_raw - 0.25).abs() < 1e-9);

    api.0.lock().dither_active = 2;
    let spec = DitherSpec {
        pixels: 3.0,
        ra_only: false,
        settle: settle(),
    };
    assert!(guider.dither(spec, &ct).await.unwrap().success);
    api.0.lock().dither_code = CMD_EXEC_ERROR;
    let error = guider.dither(spec, &ct).await.unwrap_err();
    assert!(error.to_string().contains("enable dithering"), "{error}");

    guider.stop_guiding().await.unwrap();
    assert_eq!(api.count("stop"), 1);
    // The library cannot switch the camera off; stopping the loop still succeeds.
    guider.stop_looping().await.unwrap();
    assert_eq!(guider.status().borrow().state, GuiderState::Stopped);
    assert!(matches!(
        guider.select_star(1.0, 1.0).await,
        Err(GuiderError::Unsupported(_))
    ));
    guider.disconnect().await.unwrap();
    assert_eq!(api.count("close"), 1);
}

#[tokio::test]
async fn a_failed_calibration_names_the_cause() {
    let api = Api::default();
    api.0.lock().result = 111;
    let guider = guider(&api);
    let ct = CancellationToken::new();
    guider.connect(&ct).await.unwrap();
    let error = guider
        .start_guiding(false, settle(), &ct)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("moved too little"), "{error}");
    assert_eq!(api.count("guide"), 0);
}

#[tokio::test]
async fn remote_display() {
    let api = Api::default();
    let guider = guider(&api);
    guider.connect(&CancellationToken::new()).await.unwrap();
    let remote = guider.remote();
    remote.press(Button::Up).await.unwrap();
    assert_eq!(api.count("button 4 false") + api.count("button 4 true"), 2);
    let DisplayImage::Rgb565 {
        width,
        height,
        pixels,
    } = remote.display().await.unwrap()
    else {
        panic!("colour expected");
    };
    assert_eq!((width, height, pixels.len()), (240, 320, 76800));
    assert_eq!(pixels[0], 0xf800);
    let leds = remote.leds().await.unwrap();
    assert_eq!(leds.top_left.unwrap().color, LedColor::Blue);
    assert_eq!(leds.top_right.unwrap().color, LedColor::Purple);
    assert_eq!(leds.right.unwrap().brightness, 9);
    assert!(leds.up.is_none());
    assert_eq!(api.count("display true"), 1);
    assert_eq!(api.count("display false"), 1);
}
