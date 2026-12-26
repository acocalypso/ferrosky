// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Sub-frame geometry and Bayer phase through capture, FITS/XISF/TIFF files, reload and
//! preview, against a camera that crops and bins a synthetic RGGB sensor.

#![allow(clippy::unused_async_trait_impl)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::CancellationToken;
use ferrosky_core::bus::Emitter;
use ferrosky_core::error::DeviceResult;
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::meta::ImageType;
use ferrosky_equipment::*;
use ferrosky_image::BayerPattern;
use ferrosky_image::debayer::bilinear;
use ferrosky_imageio::{read_fits, read_tiff, read_xisf};
use ferrosky_imaging::*;
use ferrosky_profile::{FileFormat, ProfileStore};
use tokio::sync::mpsc;

const SENSOR: (u32, u32) = (64, 48);
/// Channel level of the synthetic RGGB sensor: R, G, B.
const LEVEL: [u16; 3] = [3000, 2000, 1000];

/// Sensor sample at sensor position `(sx, sy)` (unbinned): the CFA level plus a gentle
/// gradient so crops are distinguishable.
fn sensor_value(sx: u32, sy: u32) -> u16 {
    let channel = match (sx & 1, sy & 1) {
        (0, 0) => 0,
        (1, 1) => 2,
        _ => 1,
    };
    LEVEL[channel] + (sx + sy) as u16
}

struct CropCamera {
    bin: u8,
    running: Option<(Instant, ExposureRequest, u8)>,
}

impl CameraDriver for CropCamera {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }
    async fn disconnect(&mut self) -> DeviceResult<()> {
        Ok(())
    }
    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        Ok(CameraCaps {
            width: SENSOR.0,
            height: SENSOR.1,
            pixel_size_um: 3.76,
            sensor_type: SensorType::Rggb,
            max_bin: 2,
            binning_modes: vec![1, 2],
            can_subframe: true,
            exposure_max_s: 100.0,
            ..CameraCaps::default()
        })
    }
    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        Ok(CameraStatus {
            binning: self.bin,
            ..CameraStatus::default()
        })
    }
    async fn start_exposure(&mut self, req: &ExposureRequest) -> DeviceResult<()> {
        self.running = Some((Instant::now() + req.duration, *req, self.bin));
        Ok(())
    }
    async fn image_ready(&mut self) -> DeviceResult<bool> {
        Ok(self.running.is_some_and(|(t, ..)| Instant::now() >= t))
    }
    async fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        let (_, req, bin) = self.running.take().expect("exposure");
        let bin = u32::from(bin);
        let (full_w, full_h) = (SENSOR.0 / bin, SENSOR.1 / bin);
        let sub = req.subframe.unwrap_or(SubFrame {
            x: 0,
            y: 0,
            width: full_w,
            height: full_h,
        });
        let mut px = pool.acquire((sub.width * sub.height) as usize);
        for (i, p) in px.as_mut_slice().iter_mut().enumerate() {
            let (x, y) = (i as u32 % sub.width, i as u32 / sub.width);
            let (bx, by) = (sub.x + x, sub.y + y);
            // A binned mosaic is no longer a mosaic: report a flat grey level.
            *p = if bin == 1 {
                sensor_value(bx, by)
            } else {
                5000 + (bx + by) as u16
            };
        }
        let mosaic = bin == 1;
        Ok(RawFrame {
            width: sub.width,
            height: sub.height,
            bit_depth: 16,
            pixels: px.freeze(),
            sensor_type: if mosaic {
                SensorType::Rggb
            } else {
                SensorType::Monochrome
            },
            bayer_offset: if mosaic {
                ((sub.x & 1) as u8, (sub.y & 1) as u8)
            } else {
                (0, 0)
            },
            exposure_start: jiff::Timestamp::UNIX_EPOCH,
            exposure_duration: Duration::ZERO,
        })
    }
    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        self.running = None;
        Ok(())
    }
    async fn set_binning(&mut self, bin: u8) -> DeviceResult<()> {
        self.bin = bin;
        Ok(())
    }
}

struct Rig(CameraHandle);

impl EquipmentSource for Rig {
    fn camera(&self) -> Option<CameraHandle> {
        Some(self.0.clone())
    }
    fn guide_camera(&self) -> Option<CameraHandle> {
        None
    }
    fn mount(&self) -> Option<MountHandle> {
        None
    }
    fn focuser(&self) -> Option<FocuserHandle> {
        None
    }
    fn filter_wheel(&self) -> Option<FilterWheelHandle> {
        None
    }
}

struct Fixture {
    svc: ImagingService,
    store: Arc<ProfileStore>,
    events: mpsc::UnboundedReceiver<ImagingEvent>,
    _dir: tempfile::TempDir,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        ProfileStore::open(
            &dir.path().join("profiles"),
            Arc::new(ferrosky_core::clock::SystemClock),
        )
        .unwrap(),
    );
    let mut ctx = ActorCtx::new(
        DeviceKind::Camera,
        DeviceDescriptor::new("mock:crop", "Crop Cam", "mock", DeviceKind::Camera),
    );
    ctx.poll_interval = Duration::from_millis(5);
    let cam = spawn_camera(
        CropCamera {
            bin: 1,
            running: None,
        },
        ctx,
    );
    cam.connect(&CancellationToken::new()).await.unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let mut deps = ImagingDeps::new(Arc::new(Rig(cam)), store.clone(), dir.path().join("images"));
    deps.emitter = Emitter::from_fn(move |e| {
        let _ = tx.send(e);
    });
    Fixture {
        svc: ImagingService::new(deps),
        store,
        events: rx,
        _dir: dir,
    }
}

async fn next_saved(rx: &mut mpsc::UnboundedReceiver<ImagingEvent>) -> Arc<ImageRecord> {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("timeout waiting for Saved")
            .expect("channel closed");
        if let ImagingEvent::Saved(record) = event {
            return record;
        }
    }
}

fn request(bin: u8, sub: Option<SubFrame>) -> CaptureRequest {
    let mut r = CaptureRequest::new(Duration::from_millis(1), ImageType::Light);
    r.binning = Some(bin);
    r.subframe = sub;
    r
}

fn read_back(record: &ImageRecord) -> RawFrame {
    let file = record.file.as_ref().expect("saved file");
    let pool = FramePool::new(1);
    match file.format {
        FileFormat::Fits => read_fits(&file.path, &pool).unwrap().0,
        FileFormat::Xisf => read_xisf(&file.path, &pool).unwrap().0,
        FileFormat::Tiff => read_tiff(&file.path, &pool).unwrap(),
    }
}

/// Every sample equals the sensor value at its origin-shifted position, and the reported
/// phase debayers every interior pixel to the right channel level.
fn check_mosaic(frame: &RawFrame, sub: SubFrame, what: &str) {
    assert_eq!(
        (frame.width, frame.height),
        (sub.width, sub.height),
        "{what}"
    );
    assert_eq!(frame.sensor_type, SensorType::Rggb, "{what}");
    assert_eq!(
        frame.bayer_offset,
        ((sub.x & 1) as u8, (sub.y & 1) as u8),
        "{what}"
    );
    for (i, &p) in frame.pixels.iter().enumerate() {
        let (x, y) = (i as u32 % sub.width, i as u32 / sub.width);
        assert_eq!(
            p,
            sensor_value(sub.x + x, sub.y + y),
            "{what} pixel {x},{y}"
        );
    }
    let pattern = BayerPattern::from_sensor(frame.sensor_type, frame.bayer_offset).unwrap();
    assert_eq!(
        pattern,
        BayerPattern::Rggb.shifted((sub.x as u8 & 1, sub.y as u8 & 1)),
        "{what}"
    );
    let rgb = bilinear(
        &frame.pixels,
        sub.width as usize,
        sub.height as usize,
        pattern,
    );
    let (w, h) = (sub.width as usize, sub.height as usize);
    for y in 2..h - 2 {
        for x in 2..w - 2 {
            let at = (y * w + x) * 3;
            // Gradient adds at most ~2 * (w + h) over the neighbourhood.
            for (c, want) in LEVEL.iter().enumerate() {
                let got = i32::from(rgb[at + c]);
                assert!(
                    (got - i32::from(*want)).abs() < 150,
                    "{what}: channel {c} at {x},{y} is {got}, want about {want}"
                );
            }
        }
    }
}

#[tokio::test]
async fn odd_offset_bayer_crops_survive_every_file_format() {
    let mut fx = fixture().await;
    let sub = SubFrame {
        x: 3,
        y: 5,
        width: 30,
        height: 22,
    };
    for format in [FileFormat::Fits, FileFormat::Xisf, FileFormat::Tiff] {
        fx.store
            .update_settings(fx.store.active().id, |s| s.imaging.file_format = format)
            .unwrap();
        let id = fx
            .svc
            .capture(request(1, Some(sub)), &CancellationToken::new())
            .await
            .unwrap()
            .id();
        let record = next_saved(&mut fx.events).await;
        assert_eq!(record.id, id);
        check_mosaic(&read_back(&record), sub, &format!("{format:?} file"));

        // The preview debayers using the stored phase, from memory and from disk.
        let in_memory = fx.svc.render(id, PreviewParams::default()).await.unwrap();
        assert!(!in_memory.bytes.is_empty());
        check_mosaic(
            &fx.svc.frame(id).await.unwrap().frame,
            sub,
            "in-memory frame",
        );
    }
    // Every parity combination of the crop origin.
    for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1), (7, 9)] {
        let sub = SubFrame {
            x,
            y,
            width: 24,
            height: 20,
        };
        fx.svc
            .capture(request(1, Some(sub)), &CancellationToken::new())
            .await
            .unwrap();
        let record = next_saved(&mut fx.events).await;
        check_mosaic(&read_back(&record), sub, &format!("origin {x},{y}"));
    }
}

#[tokio::test]
async fn binned_frames_are_monochrome_and_subframes_use_binned_pixels() {
    let mut fx = fixture().await;
    let sub = SubFrame {
        x: 3,
        y: 2,
        width: 20,
        height: 15,
    };
    fx.svc
        .capture(request(2, Some(sub)), &CancellationToken::new())
        .await
        .unwrap();
    let record = next_saved(&mut fx.events).await;
    let frame = read_back(&record);
    assert_eq!((frame.width, frame.height), (20, 15));
    assert_eq!(frame.sensor_type, SensorType::Monochrome);
    assert_eq!(frame.bayer_offset, (0, 0));
    assert_eq!(frame.pixels[0], 5000 + 3 + 2);
    assert_eq!(record.binning, 2);
    // The file header carries the binning and no Bayer keywords.
    let (_, cards) = read_fits(
        record.file.as_ref().unwrap().path.as_path(),
        &FramePool::new(1),
    )
    .unwrap();
    assert!(cards.iter().any(|c| c.key == "XBINNING"));
    assert!(!cards.iter().any(|c| c.key == "BAYERPAT"));
}

#[tokio::test]
async fn unsupported_or_out_of_range_subframes_are_rejected_before_exposing() {
    let fx = fixture().await;
    let ct = CancellationToken::new();
    for (bin, x, y, w, h) in [
        (1, 40, 0, 30, 10), // runs past the right edge
        (2, 0, 0, 33, 10),  // 64 / 2 = 32 binned pixels wide
        (1, 0, 0, 0, 10),   // empty
        (1, 0, 47, 10, 2),  // runs past the bottom edge
    ] {
        let sub = SubFrame {
            x,
            y,
            width: w,
            height: h,
        };
        let result = fx.svc.capture(request(bin, Some(sub)), &ct).await;
        assert!(
            matches!(result, Err(ImagingError::Invalid(_))),
            "bin {bin} {sub:?}: {result:?}"
        );
    }
    assert!(fx.svc.catalog().is_empty());
}
