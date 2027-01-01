// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Imaging service tests against a mock camera.

#![allow(clippy::unused_async_trait_impl, clippy::similar_names)]

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::CancellationToken;
use ferrosky_core::bus::Emitter;
use ferrosky_core::clock::SystemClock;
use ferrosky_core::error::{DeviceResult, ErrorKind, HasErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::meta::{ImageMetadata, ImageType, RmsMeta};
use ferrosky_equipment::*;
use ferrosky_imaging::*;
use ferrosky_profile::{FileFormat, FitsCompression, ProfileStore};
use tokio::sync::mpsc;
use uuid::Uuid;

struct MockCamera {
    until: Option<Instant>,
    gain: i32,
    seed: u16,
}

impl CameraDriver for MockCamera {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }
    async fn disconnect(&mut self) -> DeviceResult<()> {
        Ok(())
    }
    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        Ok(CameraCaps {
            width: 64,
            height: 32,
            pixel_size_um: 3.76,
            sensor_type: SensorType::Monochrome,
            gain: RangeCaps {
                can_set: true,
                min: 0,
                max: 500,
                default: 0,
                presets: vec![],
            },
            exposure_max_s: 100.0,
            ..CameraCaps::default()
        })
    }
    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        Ok(CameraStatus {
            temperature_c: Some(-10.0),
            gain: Some(self.gain),
            binning: 1,
            ..CameraStatus::default()
        })
    }
    async fn start_exposure(&mut self, req: &ExposureRequest) -> DeviceResult<()> {
        self.until = Some(Instant::now() + req.duration);
        Ok(())
    }
    async fn image_ready(&mut self) -> DeviceResult<bool> {
        Ok(self.until.is_some_and(|t| Instant::now() >= t))
    }
    async fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        self.until = None;
        self.seed = self.seed.wrapping_add(1);
        let mut px = pool.acquire(64 * 32);
        for (i, p) in px.as_mut_slice().iter_mut().enumerate() {
            *p = 1000 + (i as u16 % 50) + self.seed;
        }
        Ok(RawFrame {
            width: 64,
            height: 32,
            bit_depth: 16,
            pixels: px.freeze(),
            sensor_type: SensorType::Monochrome,
            bayer_offset: (0, 0),
            exposure_start: jiff::Timestamp::UNIX_EPOCH,
            exposure_duration: Duration::ZERO,
        })
    }
    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        self.until = None;
        Ok(())
    }
    async fn set_gain(&mut self, gain: i32) -> DeviceResult<()> {
        self.gain = gain;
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

struct SlowWriter {
    delay: Duration,
    inner: FitsFrameWriter,
    fail: bool,
}

impl FrameWriter for SlowWriter {
    fn write(
        &self,
        path: &Path,
        frame: &RawFrame,
        meta: &ImageMetadata,
        format: FileFormat,
    ) -> io::Result<u64> {
        std::thread::sleep(self.delay);
        if self.fail {
            return Err(io::Error::other("disk full"));
        }
        self.inner.write(path, frame, meta, format)
    }

    fn write_compressed_fits(
        &self,
        path: &Path,
        frame: &RawFrame,
        meta: &ImageMetadata,
        compression: ferrosky_imageio::FitsCompression,
    ) -> io::Result<u64> {
        std::thread::sleep(self.delay);
        if self.fail {
            return Err(io::Error::other("disk full"));
        }
        self.inner
            .write_compressed_fits(path, frame, meta, compression)
    }
}

struct Fixture {
    svc: ImagingService,
    store: Arc<ProfileStore>,
    dir: tempfile::TempDir,
    events: mpsc::UnboundedReceiver<ImagingEvent>,
}

impl Fixture {
    fn images(&self) -> PathBuf {
        self.dir.path().join("images")
    }
}

async fn fixture_with(delay: Duration, fail: bool) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let store =
        Arc::new(ProfileStore::open(&dir.path().join("profiles"), Arc::new(SystemClock)).unwrap());
    let mut ctx = ActorCtx::new(
        DeviceKind::Camera,
        DeviceDescriptor::new("mock:cam", "Mock Cam", "mock", DeviceKind::Camera),
    );
    ctx.poll_interval = Duration::from_millis(5);
    let cam = spawn_camera(
        MockCamera {
            until: None,
            gain: 0,
            seed: 0,
        },
        ctx,
    );
    cam.connect(&CancellationToken::new()).await.unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let mut deps = ImagingDeps::new(Arc::new(Rig(cam)), store.clone(), dir.path().join("images"));
    deps.emitter = Emitter::from_fn(move |e| {
        let _ = tx.send(e);
    });
    deps.writer = Arc::new(SlowWriter {
        delay,
        inner: FitsFrameWriter::default(),
        fail,
    });
    Fixture {
        svc: ImagingService::new(deps),
        store,
        dir,
        events: rx,
    }
}

async fn fixture() -> Fixture {
    fixture_with(Duration::ZERO, false).await
}

fn req(ms: u64) -> CaptureRequest {
    CaptureRequest::new(Duration::from_millis(ms), ImageType::Light)
}

fn nct() -> CancellationToken {
    CancellationToken::new()
}

async fn next_saved(rx: &mut mpsc::UnboundedReceiver<ImagingEvent>) -> Arc<ImageRecord> {
    loop {
        let e = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("timeout waiting for Saved")
            .expect("channel closed");
        if let ImagingEvent::Saved(r) = e {
            return r;
        }
    }
}

#[tokio::test]
async fn current_guide_image_can_only_be_replaced_or_cleared_by_the_guider() {
    let fx = fixture().await;
    let pool = FramePool::new(1);
    let guide_frame = || {
        let mut pixels = pool.acquire(4);
        pixels
            .as_mut_slice()
            .copy_from_slice(&[300, 600, 1000, 8000]);
        RawFrame {
            width: 2,
            height: 2,
            bit_depth: 16,
            pixels: pixels.freeze(),
            sensor_type: SensorType::Monochrome,
            bayer_offset: (0, 0),
            exposure_start: jiff::Timestamp::UNIX_EPOCH,
            exposure_duration: Duration::from_secs(1),
        }
    };
    let first = fx.svc.publish_guide_frame(guide_frame());
    assert_eq!(
        fx.svc.delete(first, false).await.unwrap_err().kind(),
        ErrorKind::Conflict
    );
    assert!(fx.svc.catalog().is_empty());
    assert_eq!(fx.svc.record(first).unwrap().id, first);
    assert!(fx.svc.open_file(first).unwrap().is_none());
    assert!(fx.svc.frame(first).await.is_ok());
    assert!(fx.svc.thumbnail(first).await.is_ok());

    let next = fx.svc.publish_guide_frame(guide_frame());
    assert!(fx.svc.record(first).is_none());
    assert!(matches!(fx.svc.frame(first).await, Err(ImagingError::NotFound(id)) if id == first));
    assert!(
        matches!(fx.svc.thumbnail(first).await, Err(ImagingError::NotFound(id)) if id == first)
    );
    assert!(fx.svc.frame(next).await.is_ok());

    fx.svc.clear_guide_frame();
    assert!(fx.svc.record(next).is_none());
    assert!(matches!(fx.svc.frame(next).await, Err(ImagingError::NotFound(id)) if id == next));
}

#[tokio::test]
async fn captures_run_the_inter_frame_hook_and_save_exposure_rms() {
    let mut fx = fixture().await;
    let windows = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let recorded = windows.clone();
    fx.svc
        .set_guider_rms_source(Some(Arc::new(move |start, end| {
            recorded.lock().push((start, end));
            Some(RmsMeta {
                total_arcsec: 1.25,
                ra_arcsec: 0.75,
                dec_arcsec: 1.0,
                ..RmsMeta::default()
            })
        })));
    let mut between = Vec::new();
    let ids = fx
        .svc
        .capture_between(
            req(20),
            3,
            |_, _| {},
            |_| {},
            |completed| {
                assert_eq!(windows.lock().len(), completed as usize);
                between.push(completed);
                std::future::ready(Ok(()))
            },
            &nct(),
        )
        .await
        .unwrap();
    assert_eq!(ids.len(), 3);
    assert_eq!(between, [1, 2]);
    for (start, end) in windows.lock().iter().copied() {
        assert_eq!(
            end.duration_since(start),
            jiff::SignedDuration::from_millis(20)
        );
    }
    let pool = FramePool::new(1);
    for _ in ids {
        let saved = next_saved(&mut fx.events).await;
        let path = saved.file.as_ref().unwrap().path.as_path();
        let (_, cards) = ferrosky_imageio::read_fits(path, &pool).unwrap();
        for (key, expected) in [("GUIDRMS", 1.25), ("GUIDRMSR", 0.75), ("GUIDRMSD", 1.0)] {
            assert!(cards.iter().any(|card| {
                if card.key != key {
                    return false;
                }
                let value = match card.value {
                    ferrosky_imageio::CardValue::Float(value) => value,
                    ferrosky_imageio::CardValue::Int(value) => {
                        f64::from(i32::try_from(value).unwrap())
                    }
                    _ => return false,
                };
                (value - expected).abs() < f64::EPSILON
            }));
        }
    }
}

#[tokio::test]
async fn capture_saves_with_default_template_name() {
    let mut fx = fixture().await;
    let mut r = req(20);
    r.gain = Some(50);
    r.target_name = Some("M42".into());
    let img = fx.svc.capture(r, &nct()).await.unwrap();
    assert_eq!(img.meta.camera.name.as_deref(), Some("Mock Cam"));
    assert_eq!(img.meta.camera.gain, Some(50));
    assert_eq!(img.meta.image.exposure_number, 1);
    assert_eq!(img.meta.target.name.as_deref(), Some("M42"));
    assert!(img.meta.image.exposure_mid > img.meta.image.exposure_start);

    // Captured first (unsaved), then Saved.
    let saved = next_saved(&mut fx.events).await;
    assert!(saved.saved);
    let file = saved.file.clone().unwrap();
    assert!(file.path.exists());
    assert!(file.path.starts_with(fx.images()));
    assert!(file.size_bytes > 0);
    let rel = &file.relative;
    let parts: Vec<&str> = rel.split('/').collect();
    assert_eq!(parts.len(), 3, "{rel}");
    assert_eq!(parts[0].len(), 10, "date12 folder: {rel}");
    assert_eq!(parts[1], "LIGHT");
    assert!(
        parts[2].ends_with("_NoFilter_-10.00_0.02s_0001.fits"),
        "{rel}"
    );
    assert!(saved.stats.is_some());
    assert_eq!(
        fx.svc
            .catalog()
            .get(saved.id)
            .unwrap()
            .file
            .as_ref()
            .unwrap()
            .relative,
        *rel
    );
    fx.svc.flush().await;
    let st = fx.svc.state().borrow().clone();
    assert_eq!(
        (st.busy, st.save_queue_len, st.save_queue_capacity),
        (false, 0, 2)
    );
    assert_eq!(st.last_image, Some(saved.id));
}

#[tokio::test]
async fn filename_uses_completed_star_analysis() {
    let mut fx = fixture().await;
    fx.store
        .update_settings(fx.store.active().id, |settings| {
            settings.imaging.name_templates.light =
                "{widthPx}x{heightPx}_{starCount:03}_{hfrPx}".into();
        })
        .unwrap();

    fx.svc.capture(req(1), &nct()).await.unwrap();
    let record = next_saved(&mut fx.events).await;
    let stars = record.stars.expect("light frame analyzed");
    assert_eq!(stars.count, 0);
    assert!(stars.hfr_px.is_none());
    assert_eq!(record.file.as_ref().unwrap().relative, "64x32_000_NA.fits");
}

#[tokio::test]
async fn frame_counter_and_name_collisions() {
    let fx = fixture().await;
    let ids = fx
        .svc
        .capture_many(req(1), 3, |_, _| {}, &nct())
        .await
        .unwrap();
    fx.svc.flush().await;
    let nums: Vec<u32> = {
        let mut v = Vec::new();
        for id in &ids {
            v.push(
                fx.svc
                    .catalog()
                    .get(*id)
                    .unwrap()
                    .meta
                    .image
                    .exposure_number,
            );
        }
        v
    };
    assert_eq!(nums, [1, 2, 3]);
    // an explicit equal number must not overwrite an existing file
    let mut r = req(1);
    r.exposure_number = Some(1);
    let img = fx.svc.capture(r, &nct()).await.unwrap();
    fx.svc.flush().await;
    let rec = fx.svc.catalog().get(img.id()).unwrap();
    assert!(rec.saved);
    let paths: std::collections::HashSet<_> = ids
        .iter()
        .chain(std::iter::once(&img.id()))
        .map(|i| fx.svc.catalog().get(*i).unwrap().file.clone().unwrap().path)
        .collect();
    assert_eq!(paths.len(), 4);
}

#[tokio::test]
async fn slow_writer_back_pressures_capture() {
    let fx = fixture_with(Duration::from_millis(400), false).await;
    let t0 = Instant::now();
    fx.svc.capture(req(1), &nct()).await.unwrap();
    fx.svc.capture(req(1), &nct()).await.unwrap();
    assert!(
        t0.elapsed() < Duration::from_millis(300),
        "two fit the queue"
    );
    assert_eq!(fx.svc.state().borrow().save_queue_len, 2);
    let t1 = Instant::now();
    fx.svc.capture(req(1), &nct()).await.unwrap();
    assert!(
        t1.elapsed() >= Duration::from_millis(250),
        "third capture must wait for a free slot, waited {:?}",
        t1.elapsed()
    );
    assert!(fx.svc.state().borrow().save_queue_len <= 2);
    fx.svc.flush().await;
    assert_eq!(fx.svc.state().borrow().save_queue_len, 0);
}

/// A drive that is missing, or that is pulled out while a picture is written, costs no picture.
#[tokio::test]
async fn pictures_go_to_the_default_folder_when_the_chosen_one_fails() {
    let mut fx = fixture().await;
    std::fs::write(fx.dir.path().join("file"), "x").unwrap();
    let gone = fx.dir.path().join("file").join("stick");
    // Looks fine until someone writes there: no system makes a folder with so long a name.
    let fails_late = fx.dir.path().join("x".repeat(300));
    for (folder, seen) in [(&gone, true), (&fails_late, false)] {
        fx.store
            .update_settings(fx.store.active().id, |settings| {
                settings.imaging.directory = Some(folder.clone());
            })
            .unwrap();
        let chosen = fx.svc.picture_folder();
        assert_eq!(chosen.missing.as_ref(), seen.then_some(folder));
        fx.svc.capture(req(1), &nct()).await.unwrap();
        let saved = next_saved(&mut fx.events).await;
        assert!(saved.file.as_ref().unwrap().path.starts_with(fx.images()));
        assert_eq!(fx.svc.save_failures(), 0);
    }
    // The drive is back.
    let back = fx.dir.path().join("stick");
    fx.store
        .update_settings(fx.store.active().id, |settings| {
            settings.imaging.directory = Some(back.clone());
        })
        .unwrap();
    fx.svc.capture(req(1), &nct()).await.unwrap();
    let saved = next_saved(&mut fx.events).await;
    assert!(saved.file.as_ref().unwrap().path.starts_with(&back));
}

#[tokio::test]
async fn cancelled_capture_leaves_no_record() {
    let mut fx = fixture().await;
    let ct = nct();
    let c2 = ct.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        c2.cancel();
    });
    let err = fx.svc.capture(req(5000), &ct).await.unwrap_err();
    assert!(matches!(err, ImagingError::Cancelled), "{err:?}");
    assert!(fx.svc.catalog().is_empty());
    assert!(fx.events.try_recv().is_err());
    let st = fx.svc.state().borrow().clone();
    assert!(!st.busy);
    assert_eq!(st.save_queue_len, 0);
    // the camera is usable afterwards
    fx.svc.capture(req(1), &nct()).await.unwrap();
    assert_eq!(fx.svc.catalog().len(), 1);
}

#[tokio::test]
async fn unsaved_image_is_cataloged() {
    let fx = fixture().await;
    let mut r = req(1);
    r.save = false;
    let img = fx.svc.capture(r, &nct()).await.unwrap();
    let rec = fx.svc.catalog().get(img.id()).unwrap();
    assert!(!rec.saved);
    assert!(rec.file.is_none());
    assert!(fx.svc.open_file(img.id()).unwrap().is_none());
    assert_eq!(fx.svc.last_captured().unwrap().id(), img.id());
    assert!(!fx.images().exists() || std::fs::read_dir(fx.images()).unwrap().next().is_none());
    // stats arrive off the hot path
    tokio::time::timeout(Duration::from_secs(3), async {
        while fx.svc.catalog().get(img.id()).unwrap().stats.is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(!fx.svc.catalog().get(img.id()).unwrap().saved);
    let (list, _) = fx.svc.catalog().list(
        &ImageFilter {
            saved_only: true,
            ..ImageFilter::default()
        },
        None,
        10,
    );
    assert!(list.is_empty());
}

#[tokio::test]
async fn save_failure_keeps_unsaved_record() {
    let mut fx = fixture_with(Duration::ZERO, true).await;
    let img = fx.svc.capture(req(1), &nct()).await.unwrap();
    loop {
        match tokio::time::timeout(Duration::from_secs(5), fx.events.recv())
            .await
            .unwrap()
            .unwrap()
        {
            ImagingEvent::SaveFailed { id, error } => {
                assert_eq!(id, img.id());
                assert!(error.contains("disk full"));
                break;
            }
            ImagingEvent::Saved(_) => panic!("must not save"),
            _ => {}
        }
    }
    fx.svc.flush().await;
    assert!(!fx.svc.catalog().get(img.id()).unwrap().saved);
}

#[tokio::test]
async fn render_cache_hits_and_disk_reload() {
    let mut fx = fixture().await;
    let ids = fx
        .svc
        .capture_many(req(1), 3, |_, _| {}, &nct())
        .await
        .unwrap();
    for _ in 0..3 {
        next_saved(&mut fx.events).await;
    }
    fx.svc.flush().await;

    let a = fx.svc.thumbnail(ids[2]).await.unwrap();
    assert_eq!(a.content_type, "image/jpeg");
    assert!(!a.bytes.is_empty());
    let (h0, m0, ..) = fx.svc.preview_cache_stats();
    let b = fx.svc.thumbnail(ids[2]).await.unwrap();
    let (h1, m1, ..) = fx.svc.preview_cache_stats();
    assert_eq!((h1 - h0, m1 - m0), (1, 0));
    assert_eq!(a.etag, b.etag);
    assert_eq!(a.bytes.as_ptr(), b.bytes.as_ptr(), "same shared buffer");

    let mut p = fx.svc.default_preview_params();
    p.stretch = None;
    let c = fx.svc.render(ids[2], p).await.unwrap();
    assert_ne!(c.etag, a.etag);

    // the oldest frame has left memory: it is read back from its FITS file
    let first = fx.svc.frame(ids[0]).await.unwrap();
    assert_eq!((first.frame.width, first.frame.height), (64, 32));
    assert_eq!(first.frame.pixels[0], 1001);
    assert_eq!(first.id(), ids[0]);
}

#[tokio::test]
async fn stars_and_crops_are_made_on_request() {
    let mut fx = fixture().await;
    let mut unsaved = req(1);
    unsaved.save = false;
    let lost = fx.svc.capture(unsaved, &nct()).await.unwrap().id();
    let ids = fx
        .svc
        .capture_many(req(1), 3, |_, _| {}, &nct())
        .await
        .unwrap();
    for _ in 0..3 {
        next_saved(&mut fx.events).await;
    }
    fx.svc.flush().await;

    // The oldest saved frame is read back from its file; a second request finds the list.
    let first = fx.svc.stars(ids[0]).await.unwrap();
    assert_eq!(first.stars, [], "the mock camera sees no stars");
    assert!(Arc::ptr_eq(&first, &fx.svc.stars(ids[0]).await.unwrap()));

    let crops = fx.svc.aberration(ids[0]).await.unwrap();
    assert_eq!(crops.content_type, "image/jpeg");
    let again = fx.svc.aberration(ids[0]).await.unwrap();
    assert_eq!(crops.bytes.as_ptr(), again.bytes.as_ptr());
    assert_ne!(crops.etag, fx.svc.thumbnail(ids[0]).await.unwrap().etag);

    assert!(matches!(
        fx.svc.stars(lost).await,
        Err(ImagingError::Gone(id)) if id == lost
    ));
    fx.svc.delete(ids[0], true).await.unwrap();
    assert!(matches!(
        fx.svc.stars(ids[0]).await,
        Err(ImagingError::NotFound(_))
    ));
}

async fn check_capture_reload(format: FileFormat, compression: FitsCompression, extension: &str) {
    let mut fx = fixture().await;
    fx.store
        .update_settings(fx.store.active().id, |settings| {
            settings.imaging.file_format = format;
            settings.imaging.fits.compression = compression;
        })
        .unwrap();

    let ids = fx
        .svc
        .capture_many(req(1), 3, |_, _| {}, &nct())
        .await
        .unwrap();
    for _ in &ids {
        let record = next_saved(&mut fx.events).await;
        let file = record.file.as_ref().unwrap();
        assert_eq!(file.format, format);
        assert_eq!(file.path.extension().unwrap(), extension);
        assert_eq!(
            file.size_bytes,
            std::fs::metadata(&file.path).unwrap().len()
        );
    }
    let first = fx.svc.frame(ids[0]).await.unwrap();
    assert_eq!((first.frame.width, first.frame.height), (64, 32));
    assert_eq!(first.frame.pixels[0], 1001);
    assert_eq!(first.frame.exposure_duration, Duration::from_millis(1));
    let started_at = first.meta.image.exposure_start.unwrap();
    if format == FileFormat::Fits {
        // FITS DATE-OBS is written with millisecond precision.
        let difference = started_at.as_nanosecond() - first.frame.exposure_start.as_nanosecond();
        assert!(difference.abs() < 1_000_000);
    } else {
        assert_eq!(first.frame.exposure_start, started_at);
    }
}

#[tokio::test]
async fn tiff_captures_reload_from_disk() {
    // A retained FITS compression preference has no effect on TIFF output.
    check_capture_reload(FileFormat::Tiff, FitsCompression::Gzip, "tiff").await;
}

#[tokio::test]
async fn compressed_fits_captures_reload_from_disk() {
    for compression in [FitsCompression::Rice, FitsCompression::Gzip] {
        check_capture_reload(FileFormat::Fits, compression, "fz").await;
    }
}

#[tokio::test]
async fn xisf_captures_reload_from_disk() {
    check_capture_reload(FileFormat::Xisf, FitsCompression::None, "xisf").await;
}

#[tokio::test]
async fn cursor_pagination_is_stable_while_images_arrive() {
    let fx = fixture().await;
    let mut r = req(1);
    r.save = false;
    let ids = fx
        .svc
        .capture_many(r.clone(), 5, |_, _| {}, &nct())
        .await
        .unwrap();
    let f = ImageFilter::default();
    let (p1, c1) = fx.svc.catalog().list(&f, None, 2);
    assert_eq!(
        p1.iter().map(|r| r.id).collect::<Vec<_>>(),
        [ids[4], ids[3]],
        "newest first"
    );
    let c1 = c1.expect("more pages");
    // new images arrive between page requests
    let newer = fx.svc.capture_many(r, 2, |_, _| {}, &nct()).await.unwrap();
    let (p2, c2) = fx.svc.catalog().list(&f, Some(&c1), 2);
    assert_eq!(
        p2.iter().map(|r| r.id).collect::<Vec<_>>(),
        [ids[2], ids[1]]
    );
    let (p3, c3) = fx.svc.catalog().list(&f, Some(&c2.unwrap()), 2);
    assert_eq!(p3.iter().map(|r| r.id).collect::<Vec<_>>(), [ids[0]]);
    assert!(c3.is_none());
    // a fresh listing sees the new ones first
    let (p, _) = fx.svc.catalog().list(&f, None, 3);
    assert_eq!(p[0].id, newer[1]);
    assert_eq!(p[1].id, newer[0]);
    assert!(ferrosky_imaging::history::parse_cursor("garbage").is_none());
    let (bad, none) = fx.svc.catalog().list(&f, Some("garbage"), 2);
    assert!(bad.is_empty() && none.is_none());
}

#[tokio::test]
async fn delete_removes_record_and_file() {
    let mut fx = fixture().await;
    let img = fx.svc.capture(req(1), &nct()).await.unwrap();
    let rec = next_saved(&mut fx.events).await;
    let path = rec.file.clone().unwrap().path;
    fx.svc.delete(img.id(), true).await.unwrap();
    assert!(!path.exists());
    assert!(fx.svc.catalog().get(img.id()).is_none());
    assert!(matches!(
        fx.svc.delete(img.id(), true).await,
        Err(ImagingError::NotFound(_))
    ));
    loop {
        if let ImagingEvent::Deleted { id } = fx.events.recv().await.unwrap() {
            assert_eq!(id, img.id());
            break;
        }
    }
}

#[tokio::test]
async fn live_preview_retains_one_frame_and_stops_without_history() {
    let mut fx = fixture().await;
    let token = nct();
    let job = Uuid::now_v7();
    let service = fx.svc.clone();
    let cancel = token.clone();
    let running = tokio::spawn(async move { service.live_view(req(1), job, &cancel).await });
    let mut ids = Vec::new();
    for _ in 0..2 {
        let event = tokio::time::timeout(Duration::from_secs(3), fx.events.recv())
            .await
            .unwrap()
            .unwrap();
        let ImagingEvent::LiveViewFrame(frame) = event else {
            panic!("expected a live-view frame, got {event:?}");
        };
        assert_eq!(frame.job_id, job);
        let preview = fx.svc.live_preview(job, Some(frame.frame_id)).unwrap();
        assert_eq!(preview.content_type, "image/jpeg");
        assert!(preview.bytes.starts_with(&[0xff, 0xd8]));
        ids.push(frame.frame_id);
    }
    assert_ne!(ids[0], ids[1]);
    assert!(fx.svc.live_preview(job, Some(ids[0])).is_none());
    assert!(fx.svc.catalog().is_empty());
    assert!(!fx.images().exists());

    token.cancel();
    assert!(matches!(
        running.await.unwrap(),
        Err(ImagingError::Cancelled)
    ));
    assert!(fx.svc.live_preview(job, None).is_none());
    fx.svc.capture(req(1), &nct()).await.unwrap();
}

#[tokio::test]
async fn capture_many_reports_progress_and_frames() {
    let fx = fixture().await;
    let mut seen = Vec::new();
    let mut stages = Vec::new();
    let mut r = req(450);
    r.save = false;
    let ids = fx
        .svc
        .capture_observed(
            r,
            2,
            |i, img| seen.push((i, img.id())),
            |p| stages.push((p.stage, p.fraction)),
            &nct(),
        )
        .await
        .unwrap();
    assert_eq!(seen.iter().map(|s| s.1).collect::<Vec<_>>(), ids);
    assert!(stages.iter().any(|s| s.0 == CaptureStage::Exposing));
    assert!(stages.iter().all(|s| (0.0..=1.0).contains(&s.1)));
    assert!(stages.windows(2).all(|w| w[0].1 <= w[1].1 + 1e-9));
}

#[tokio::test]
async fn invalid_requests_and_missing_devices() {
    let fx = fixture().await;
    assert!(matches!(
        fx.svc.capture_many(req(1), 0, |_, _| {}, &nct()).await,
        Err(ImagingError::Invalid(_))
    ));
    let mut r = req(1);
    r.camera = CameraSlot::GuideCamera;
    assert!(matches!(
        fx.svc.capture(r, &nct()).await,
        Err(ImagingError::NoDevice(DeviceKind::GuideCamera))
    ));
    let mut r = req(1);
    r.filter = Some("Ha".into());
    assert!(matches!(
        fx.svc.capture(r, &nct()).await,
        Err(ImagingError::NoDevice(DeviceKind::FilterWheel))
    ));
}

// ------------------------------------------------------------------ capture gate (M11)

/// A gate the test opens and closes by hand and whose calls it counts.
struct ScriptedGate {
    open: tokio::sync::watch::Sender<bool>,
    boundaries: std::sync::atomic::AtomicUsize,
    announced: std::sync::atomic::AtomicUsize,
    ended: std::sync::atomic::AtomicUsize,
    interrupts: parking_lot::Mutex<Vec<CancellationToken>>,
}

impl ScriptedGate {
    fn new(open: bool) -> Arc<Self> {
        Arc::new(Self {
            open: tokio::sync::watch::channel(open).0,
            boundaries: 0.into(),
            announced: 0.into(),
            ended: 0.into(),
            interrupts: parking_lot::Mutex::new(Vec::new()),
        })
    }

    fn count(counter: &std::sync::atomic::AtomicUsize) -> usize {
        counter.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl CaptureGate for ScriptedGate {
    fn boundary<'a>(
        &'a self,
        ct: &'a CancellationToken,
    ) -> GateFuture<'a, Result<(), ImagingError>> {
        Box::pin(async move {
            self.boundaries
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut open = self.open.subscribe();
            tokio::select! {
                () = ct.cancelled() => Err(ImagingError::Cancelled),
                _ = open.wait_for(|open| *open) => Ok(()),
            }
        })
    }

    fn exposure_interrupt(&self, _exposure_end: jiff::Timestamp) -> CancellationToken {
        self.announced
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let token = CancellationToken::new();
        self.interrupts.lock().push(token.clone());
        token
    }

    fn exposure_ended(&self) {
        self.ended.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

fn coordinated(ms: u64) -> CaptureRequest {
    CaptureRequest {
        coordinated: true,
        ..req(ms)
    }
}

async fn until_true(what: &str, mut probe: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !probe() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn gate_holds_the_next_frame() {
    let fx = fixture().await;
    let gate = ScriptedGate::new(false);
    fx.svc.set_capture_gate(Some(gate.clone()));
    let svc = fx.svc.clone();
    let batch = tokio::spawn(async move {
        svc.capture_many(coordinated(10), 2, |_, _| {}, &nct())
            .await
    });
    until_true("the first boundary", || {
        ScriptedGate::count(&gate.boundaries) == 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Held at the boundary: nothing was exposed.
    assert_eq!(ScriptedGate::count(&gate.announced), 0);
    assert!(!batch.is_finished());
    gate.open.send_replace(true);
    let ids = batch.await.unwrap().unwrap();
    assert_eq!(ids.len(), 2);
    assert_eq!(ScriptedGate::count(&gate.boundaries), 2);
    assert_eq!(ScriptedGate::count(&gate.announced), 2);
    assert_eq!(ScriptedGate::count(&gate.ended), 2);
}

#[tokio::test]
async fn interrupt_discards_and_retakes_the_frame() {
    let fx = fixture().await;
    let gate = ScriptedGate::new(true);
    fx.svc.set_capture_gate(Some(gate.clone()));
    let svc = fx.svc.clone();
    let seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let frames = seen.clone();
    let batch = tokio::spawn(async move {
        svc.capture_many(
            coordinated(600),
            1,
            move |index, _| frames.lock().push(index),
            &nct(),
        )
        .await
    });
    until_true("the exposure to start", || {
        ScriptedGate::count(&gate.announced) == 1
    })
    .await;
    // Close the gate, then abort the running exposure.
    gate.open.send_replace(false);
    gate.interrupts.lock()[0].cancel();
    until_true("the retake to wait at the boundary", || {
        ScriptedGate::count(&gate.boundaries) == 2
    })
    .await;
    assert_eq!(ScriptedGate::count(&gate.ended), 1);
    assert!(seen.lock().is_empty(), "the aborted exposure was kept");
    gate.open.send_replace(true);
    let ids = batch.await.unwrap().unwrap();
    // One frame, index 0, taken by the second attempt.
    assert_eq!(ids.len(), 1);
    assert_eq!(*seen.lock(), [0]);
    assert_eq!(ScriptedGate::count(&gate.announced), 2);
    assert_eq!(ScriptedGate::count(&gate.ended), 2);
    assert_eq!(fx.svc.catalog().len(), 1);
}

#[tokio::test]
async fn job_cancel_beats_the_gate() {
    let fx = fixture().await;
    let gate = ScriptedGate::new(false);
    fx.svc.set_capture_gate(Some(gate.clone()));
    let ct = nct();
    let svc = fx.svc.clone();
    let token = ct.clone();
    let batch = tokio::spawn(async move {
        svc.capture_many(coordinated(10), 2, |_, _| {}, &token)
            .await
    });
    until_true("the boundary", || {
        ScriptedGate::count(&gate.boundaries) == 1
    })
    .await;
    ct.cancel();
    let error = batch.await.unwrap().unwrap_err();
    assert!(matches!(error, ImagingError::Cancelled));

    // Also while an exposure runs and the gate asks to abort it.
    let open = ScriptedGate::new(true);
    fx.svc.set_capture_gate(Some(open.clone()));
    let ct = nct();
    let svc = fx.svc.clone();
    let token = ct.clone();
    let batch = tokio::spawn(async move {
        svc.capture_many(coordinated(600), 1, |_, _| {}, &token)
            .await
    });
    until_true("the exposure", || ScriptedGate::count(&open.announced) == 1).await;
    ct.cancel();
    open.interrupts.lock()[0].cancel();
    let error = batch.await.unwrap().unwrap_err();
    assert!(matches!(error, ImagingError::Cancelled));
    assert_eq!(
        ScriptedGate::count(&open.announced),
        1,
        "no retake after a cancel"
    );
    assert_eq!(fx.svc.catalog().len(), 0);
}

#[tokio::test]
async fn uncoordinated_capture_ignores_the_gate() {
    let fx = fixture().await;
    let gate = ScriptedGate::new(false);
    fx.svc.set_capture_gate(Some(gate.clone()));
    let ids = fx
        .svc
        .capture_many(req(10), 2, |_, _| {}, &nct())
        .await
        .unwrap();
    assert_eq!(ids.len(), 2);
    assert_eq!(ScriptedGate::count(&gate.boundaries), 0);
    assert_eq!(ScriptedGate::count(&gate.announced), 0);
}

#[tokio::test]
async fn extra_headers_source_cards_reach_the_metadata_and_the_file() {
    use ferrosky_core::meta::{GenericHeader, HeaderValue};
    let mut fx = fixture().await;
    let windows = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let recorded = windows.clone();
    fx.svc
        .set_extra_headers_source(Some(Arc::new(move |start, end| {
            recorded.lock().push((start, end));
            vec![GenericHeader {
                key: "FSKINST".into(),
                value: HeaderValue::Str("rig-b".into()),
                comment: Some("Ferrosky instance".into()),
            }]
        })));
    let image = fx.svc.capture(req(20), &nct()).await.unwrap();
    assert!(image.meta.extra.iter().any(|card| card.key == "FSKINST"));
    let (start, end) = windows.lock()[0];
    assert_eq!(
        end.duration_since(start),
        jiff::SignedDuration::from_millis(20)
    );
    let saved = next_saved(&mut fx.events).await;
    let (_, cards) = ferrosky_imageio::read_fits(
        saved.file.as_ref().unwrap().path.as_path(),
        &FramePool::new(1),
    )
    .unwrap();
    assert!(cards.iter().any(|card| {
        card.key == "FSKINST" && card.value == ferrosky_imageio::CardValue::Str("rig-b".into())
    }));
}
