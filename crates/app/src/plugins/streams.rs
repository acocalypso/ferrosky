// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Frame streams: a plugin asks for one over its channel, the daemon runs the camera and hands
//! the frames over in shared memory ([`ferrosky_framering`]).
//!
//! A stream is a job that claims the camera, so nothing else can use it meanwhile and the user
//! can stop it like any other job. It ends with the channel of its plugin.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, ErrorKind};
use ferrosky_core::frame::RawFrame;
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::CameraHandle;
use ferrosky_equipment::traits::camera::{FrameSink, StreamRequest, SubFrame};
use ferrosky_framering::{FrameInfo, Layout, MIN_SLOTS, Writer, region_name};
use ferrosky_proto::plugin::{
    DaemonMessage, FrameAvailable, FrameStreamCamera, FrameStreamEnded, FrameStreamOffer,
    FrameStreamRefused, OpenFrameStream,
};
use parking_lot::Mutex;
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

use super::channel::Channel;
use super::store::GrantedPermissions;
use crate::jobs::{JobCtx, JobError, JobManager, JobOutcome, JobSpec, ResourceId};

/// Finds the connected camera of a slot (`Camera` or `GuideCamera`).
pub type CameraSource = Arc<dyn Fn(DeviceKind) -> Option<CameraHandle> + Send + Sync>;

/// Job kind of a frame stream.
pub const STREAM_JOB_KIND: &str = "plugin.frameStream";

/// Most memory of one ring. Fewer slots are used for frames that would need more.
const MAX_RING: usize = 1 << 30;
/// Fewest and most frames between the camera and the ring, and the memory they may take. They
/// bridge moments in which the computer has no time for the writer.
const QUEUE: (usize, usize) = (2, 32);
const QUEUE_BYTES: usize = 64 << 20;
/// Longest wait for a camera to stop.
const CAMERA_STOPS: Duration = Duration::from_secs(10);
/// The writer shows that it is alive at least this often.
const HEARTBEAT: Duration = Duration::from_secs(1);
/// Pause between two `frameAvailable` messages; one message covers all frames up to its number.
const NOTIFY_PAUSE: Duration = Duration::from_millis(4);

/// Numbers streams across all plugins and restarts of one daemon, so that a region name is never
/// used twice.
static NEXT: AtomicU64 = AtomicU64::new(1);

/// The frame streams of one connection of a plugin.
pub(super) struct FrameStreams {
    pub(super) instance: String,
    pub(super) plugin: String,
    pub(super) granted: GrantedPermissions,
    pub(super) slots: u32,
    pub(super) jobs: JobManager,
    pub(super) cameras: Option<CameraSource>,
    pub(super) channel: Arc<Channel>,
    /// Open streams with their jobs.
    pub(super) open: Arc<Mutex<Vec<(String, Uuid)>>>,
}

/// Why a stream was not opened: reason id and text.
struct Refusal(&'static str, String);

impl From<DeviceError> for Refusal {
    fn from(error: DeviceError) -> Self {
        Self("device-error", error.to_string())
    }
}

impl FrameStreams {
    /// Answer `openFrameStream`.
    pub(super) fn open(&self, request: &OpenFrameStream) {
        let id = request.id;
        if let Err(Refusal(reason, message)) = self.start(request) {
            let channel = self.channel.clone();
            tokio::spawn(async move {
                let refused = FrameStreamRefused {
                    id,
                    reason: reason.to_owned(),
                    message,
                };
                let _ = channel
                    .send(DaemonMessage::FrameStreamRefused(refused))
                    .await;
            });
        }
    }

    /// End all streams and wait until their cameras are free again.
    pub(super) async fn end(&self) {
        let jobs: Vec<Uuid> = self.open.lock().iter().map(|(_, job)| *job).collect();
        for job in &jobs {
            let _ = self.jobs.cancel(*job);
        }
        for job in jobs {
            let _ = self.jobs.wait(job, CAMERA_STOPS).await;
        }
    }

    /// Answer `closeFrameStream`.
    pub(super) fn close(&self, stream: &str) {
        let job = {
            let open = self.open.lock();
            open.iter()
                .find(|(id, _)| id == stream)
                .map(|(_, job)| *job)
        };
        if let Some(job) = job {
            let _ = self.jobs.cancel(job);
        }
    }

    fn start(&self, request: &OpenFrameStream) -> Result<(), Refusal> {
        // The guide camera belongs to the permission for guiding, as in the API.
        let (kind, name, permission) = match request.camera {
            FrameStreamCamera::Camera => (DeviceKind::Camera, "camera", "camera"),
            FrameStreamCamera::GuideCamera => (DeviceKind::GuideCamera, "guideCamera", "guider"),
        };
        if !self.granted.frame_stream || !self.granted.devices.iter().any(|d| d == permission) {
            return Err(Refusal(
                "plugin-permission-denied",
                format!("the plugin has no permission for frames of {name}"),
            ));
        }
        let camera = self
            .cameras
            .as_ref()
            .and_then(|cameras| cameras(kind))
            .ok_or_else(|| Refusal("device-not-connected", format!("{name} is not connected")))?;
        let caps = camera
            .state()
            .capabilities
            .ok_or_else(|| Refusal("device-not-connected", format!("{name} is not connected")))?;
        let invalid = |text: &str| Refusal("invalid-request", text.to_owned());
        let duration = Duration::try_from_secs_f64(request.exposure_s)
            .map_err(|_| invalid("the exposure time is impossible"))?;
        let bin = request.binning.unwrap_or(1).max(1);
        let subframe = request.roi.map(|roi| SubFrame {
            x: roi.x,
            y: roi.y,
            width: roi.width,
            height: roi.height,
        });
        let (width, height) = subframe.map_or(
            (caps.width / u32::from(bin), caps.height / u32::from(bin)),
            |sub| (sub.width, sub.height),
        );
        let layout = usize::try_from(u64::from(width) * u64::from(height))
            .ok()
            .and_then(|pixels| layout(self.slots, pixels))
            .ok_or_else(|| invalid("the frame size is impossible"))?;
        let stream = NEXT.fetch_add(1, Ordering::Relaxed).to_string();
        let run = Stream {
            id: request.id,
            region: region_name(&self.instance, &self.plugin, &stream),
            stream: stream.clone(),
            layout,
            camera,
            request: StreamRequest {
                duration,
                subframe,
                gain: request.gain,
                offset: request.offset,
                usb_limit: request.usb_limit,
                binning: Some(bin),
            },
            channel: self.channel.clone(),
        };
        let spec = JobSpec {
            kind: STREAM_JOB_KIND,
            // Guiding holds the guide camera through its own resource.
            resources: match kind {
                DeviceKind::GuideCamera => vec![ResourceId(name), ResourceId("guider")],
                _ => vec![ResourceId(name)],
            },
            preempt: false,
        };
        // The entry is there before the job can end.
        let open = self.open.clone();
        let mut entries = self.open.lock();
        let ended = stream.clone();
        let (tell, told) = oneshot::channel();
        let job = self
            .jobs
            .spawn(spec, move |ctx| async move {
                let (outcome, message) = run.run(&ctx).await;
                open.lock().retain(|(id, _)| *id != ended);
                let _ = tell.send(message);
                outcome
            })
            .map_err(|error| match error {
                JobError::ResourceBusy { .. } => {
                    Refusal("resource-busy", format!("{name} is in use"))
                }
                other => Refusal("shutting-down", other.to_string()),
            })?;
        entries.push((stream, job.id));
        // `frameStreamEnded` is the plugin's sign that the camera is free, so it is only sent
        // once the job has released it.
        let (jobs, channel, job) = (self.jobs.clone(), self.channel.clone(), job.id);
        tokio::spawn(async move {
            if let Ok(Some(message)) = told.await {
                let _ = jobs.wait(job, CAMERA_STOPS).await;
                let _ = channel.send(DaemonMessage::FrameStreamEnded(message)).await;
            }
        });
        Ok(())
    }
}

impl Drop for FrameStreams {
    fn drop(&mut self) {
        for (_, job) in self.open.lock().iter() {
            let _ = self.jobs.cancel(*job);
        }
    }
}

/// As many slots as wished, or fewer when the ring would become too large.
fn layout(slots: u32, pixels: usize) -> Option<Layout> {
    let one = Layout::new(MIN_SLOTS, pixels)?.slot_size();
    let most = u32::try_from(MAX_RING / one).unwrap_or(u32::MAX);
    if most < MIN_SLOTS {
        return None;
    }
    Layout::new(slots.max(MIN_SLOTS).min(most), pixels)
}

/// Frames that wait between the camera and a ring of this layout.
fn queue(layout: Layout) -> usize {
    (QUEUE_BYTES / layout.slot_size()).clamp(QUEUE.0, QUEUE.1)
}

/// One stream while it runs.
#[allow(clippy::struct_field_names, reason = "its name in the messages")]
struct Stream {
    id: u64,
    region: String,
    stream: String,
    layout: Layout,
    camera: CameraHandle,
    request: StreamRequest,
    channel: Arc<Channel>,
}

impl Stream {
    /// The outcome of the job and the message that tells the plugin about the end.
    async fn run(self, ctx: &JobCtx) -> (JobOutcome, Option<FrameStreamEnded>) {
        let (region, layout) = (self.region.clone(), self.layout);
        // Reserving the memory takes a moment for large frames.
        let writer = tokio::task::spawn_blocking(move || Writer::create(&region, layout)).await;
        let writer = match writer {
            Ok(Ok(writer)) => writer,
            Ok(Err(error)) => return (self.refuse(&error.to_string()).await, None),
            Err(error) => return (self.refuse(&error.to_string()).await, None),
        };
        let offer = FrameStreamOffer {
            id: self.id,
            stream: self.stream.clone(),
            region: self.region.clone(),
            slots: layout.slots(),
            slot_size: layout.slot_size() as u64,
        };
        if self
            .channel
            .send(DaemonMessage::FrameStreamOffer(offer))
            .await
            .is_err()
        {
            return (JobOutcome::Cancelled, None);
        }

        let (frames, received) = mpsc::channel::<RawFrame>(queue(layout));
        let frames = FrameSink::from(frames);
        let lost = frames.lost();
        let (newest, seen) = watch::channel(0_u64);
        // Why the writer ended the stream, if it did.
        let fault = Arc::new(OnceLock::new());
        let roi = self.request.subframe.map_or((0, 0), |sub| (sub.x, sub.y));
        let writing = {
            let (fault, lost) = (fault.clone(), lost.clone());
            let runtime = tokio::runtime::Handle::current();
            tokio::task::spawn_blocking(move || {
                write_frames(writer, received, &runtime, roi, &newest, (&lost, &fault));
            })
        };
        let result = {
            let camera = self.camera.stream(self.request, frames, &ctx.token);
            let notify = notify(&self.channel, &self.stream, (seen, &lost), ctx);
            tokio::pin!(camera, notify);
            tokio::select! {
                result = &mut camera => result,
                () = &mut notify => {
                    // The channel is gone; the camera must not go on for nobody.
                    ctx.token.cancel();
                    camera.await
                }
            }
        };
        let _ = writing.await;
        let result = match fault.get() {
            Some(error) => Err(DeviceError::new(ErrorKind::Internal, error.clone())
                .with_reason("plugin-stream-failed")),
            None => result,
        };
        let cancelled = ctx.token.is_cancelled();
        let failure = result.as_ref().err().filter(|_| !cancelled);
        let ended = FrameStreamEnded {
            stream: self.stream.clone(),
            error: failure.map(ToString::to_string),
            reason: failure.map(reason),
        };
        let outcome = match crate::core::dev(result) {
            _ if cancelled => JobOutcome::Cancelled,
            Ok(()) => JobOutcome::Succeeded(serde_json::Value::Null),
            Err(outcome) => outcome,
        };
        (outcome, Some(ended))
    }

    /// There is no memory for the ring.
    async fn refuse(&self, message: &str) -> JobOutcome {
        let refused = FrameStreamRefused {
            id: self.id,
            reason: "frame-stream-memory".to_owned(),
            message: message.to_owned(),
        };
        let _ = self
            .channel
            .send(DaemonMessage::FrameStreamRefused(refused))
            .await;
        failed(ErrorKind::Internal, message.to_owned())
    }
}

/// The stable reason id of a failed stream, for the plugin.
fn reason(error: &DeviceError) -> String {
    if let Some(reason) = &error.reason {
        return reason.id.to_string();
    }
    match error.kind {
        ErrorKind::InvalidArgument => "invalid-request",
        ErrorKind::NotConnected | ErrorKind::Disconnected => "device-not-connected",
        ErrorKind::Busy => "resource-busy",
        _ => "device-error",
    }
    .to_owned()
}

fn failed(kind: ErrorKind, message: String) -> JobOutcome {
    JobOutcome::Failed {
        kind,
        message,
        extra: serde_json::Map::new(),
    }
}

/// Put every frame into the ring. Runs on its own thread, because copying takes milliseconds.
fn write_frames(
    mut writer: Writer,
    mut frames: mpsc::Receiver<RawFrame>,
    runtime: &tokio::runtime::Handle,
    roi: (u32, u32),
    newest: &watch::Sender<u64>,
    (lost, fault): (&AtomicU64, &OnceLock<String>),
) {
    let mut skipped = 0;
    loop {
        // `timeout` needs the timer of the runtime when it is created.
        let next = runtime.block_on(async { tokio::time::timeout(HEARTBEAT, frames.recv()).await });
        let frame = match next {
            Ok(Some(frame)) => frame,
            Ok(None) => return,
            Err(_) => {
                writer.heartbeat();
                continue;
            }
        };
        let missing = lost.load(Ordering::Relaxed);
        writer.skip(missing - skipped);
        skipped = missing;
        match writer.write(&describe(&frame, roi), &frame.pixels) {
            Ok(seq) => {
                newest.send_replace(seq);
            }
            Err(error) => {
                // Dropping the receiver ends the stream of the camera.
                let _ = fault.set(error.to_string());
                return;
            }
        }
    }
}

fn describe(frame: &RawFrame, (roi_x, roi_y): (u32, u32)) -> FrameInfo {
    let nanos = |value: i128| u64::try_from(value).unwrap_or(0);
    FrameInfo {
        seq: 0,
        timestamp_ns: nanos(frame.exposure_start.as_nanosecond()),
        exposure_ns: u64::try_from(frame.exposure_duration.as_nanos()).unwrap_or(u64::MAX),
        width: frame.width,
        height: frame.height,
        roi_x,
        roi_y,
        bit_depth: frame.bit_depth,
        sensor_type: u8::try_from(frame.sensor_type.ordinal()).unwrap_or(0),
        bayer_offset: frame.bayer_offset,
    }
}

/// Tell the plugin about new frames and the job about the rate. Returns when the plugin is gone.
async fn notify(
    channel: &Channel,
    stream: &str,
    (mut newest, lost): (watch::Receiver<u64>, &AtomicU64),
    ctx: &JobCtx,
) {
    let (mut since, mut counted) = (Instant::now(), 0);
    loop {
        tokio::select! {
            () = channel.closed() => return,
            changed = newest.changed() => if changed.is_err() {
                // The stream ends by itself.
                return std::future::pending().await;
            },
        }
        let seq = *newest.borrow_and_update();
        let message = FrameAvailable {
            stream: stream.to_owned(),
            seq,
        };
        if channel
            .send(DaemonMessage::FrameAvailable(message))
            .await
            .is_err()
        {
            return;
        }
        let elapsed = since.elapsed();
        if elapsed >= Duration::from_secs(1) {
            #[allow(clippy::cast_precision_loss, reason = "frames of about a second")]
            let rate = (seq - counted) as f64 / elapsed.as_secs_f64();
            let detail = serde_json::json!({
                "frames": seq,
                "framesPerS": rate,
                "lost": lost.load(Ordering::Relaxed),
            });
            ctx.progress_detail(None, None, detail);
            (since, counted) = (Instant::now(), seq);
        }
        tokio::time::sleep(NOTIFY_PAUSE).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_frames_get_fewer_slots() {
        assert_eq!(layout(8, 640 * 480).unwrap().slots(), 8);
        assert_eq!(layout(1, 640 * 480).unwrap().slots(), MIN_SLOTS);
        // 151 megapixels: three slots fit into the limit.
        let large = layout(8, 14_208 * 10_656).unwrap();
        assert_eq!(large.slots(), 3);
        assert!(large.size() <= MAX_RING + 4096);
        assert_eq!(queue(large), 2);
        assert_eq!(queue(layout(8, 640 * 480).unwrap()), 32);
        assert_eq!(layout(8, 1 << 30), None);
        assert_eq!(layout(8, 0), None);
    }
}
