// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Frame streams: the frames of a camera in shared memory.

use crate::Host;
use crate::call::Failure;
use crate::host::lock;
use ferrosky_framering::{FrameInfo, Reader};
use ferrosky_proto::plugin::{
    CloseFrameStream, FrameAvailable, FrameStreamCamera, FrameStreamEnded, FrameStreamOffer,
    FrameStreamRefused, FrameStreamRoi, OpenFrameStream, PluginMessage,
};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::{oneshot, watch};

/// What the camera should do.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameRequest {
    /// Use the guide camera instead of the imaging camera.
    pub guide_camera: bool,
    /// Exposure time of a frame.
    pub exposure: Duration,
    /// Gain; unchanged without it.
    pub gain: Option<i32>,
    /// Camera offset; unchanged without it. Ferrosky before 0.2.18 ignores it.
    pub offset: Option<i32>,
    /// USB limit of the camera; unchanged without it. Ferrosky before 0.2.18 ignores it.
    pub usb_limit: Option<i32>,
    /// Binning; 1 without it.
    pub binning: Option<u8>,
    /// Part of the sensor in binned pixels: left, top, width, height.
    pub region: Option<(u32, u32, u32, u32)>,
}

impl FrameRequest {
    /// The whole sensor of the imaging camera.
    #[must_use]
    pub fn new(exposure: Duration) -> Self {
        Self {
            guide_camera: false,
            exposure,
            gain: None,
            offset: None,
            usb_limit: None,
            binning: None,
            region: None,
        }
    }
}

/// A frame and what belongs to it.
#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    /// Number, size, time and sensor layout.
    pub info: FrameInfo,
    /// The pixels row by row.
    pub pixels: &'a [u16],
}

/// How a stream is going.
#[derive(Clone, Debug, Default)]
struct Progress {
    newest: u64,
    ended: bool,
    error: Option<String>,
    reason: Option<String>,
}

/// Longest wait for the daemon to give the camera back.
const CLOSE: Duration = Duration::from_secs(20);

/// How long to wait for the reason of a stream that ended before it began.
const REASON: Duration = Duration::from_secs(1);

type Answer = Result<(FrameStreamOffer, watch::Receiver<Progress>), FrameStreamRefused>;

/// The streams of the plugin and the requests without an answer.
#[derive(Default)]
pub(crate) struct Streams(Mutex<Table>);

#[derive(Default)]
struct Table {
    last_id: u64,
    waiting: HashMap<u64, oneshot::Sender<Answer>>,
    open: HashMap<String, watch::Sender<Progress>>,
}

impl Streams {
    pub(crate) async fn open(
        &self,
        host: &Host,
        request: FrameRequest,
    ) -> Result<FrameStream, Failure> {
        let (answer, answered) = oneshot::channel();
        let id = {
            let mut table = lock(&self.0);
            table.last_id += 1;
            let id = table.last_id;
            table.waiting.insert(id, answer);
            id
        };
        host.send(PluginMessage::OpenFrameStream(OpenFrameStream {
            id,
            camera: if request.guide_camera {
                FrameStreamCamera::GuideCamera
            } else {
                FrameStreamCamera::Camera
            },
            exposure_s: request.exposure.as_secs_f64(),
            gain: request.gain,
            offset: request.offset,
            usb_limit: request.usb_limit,
            binning: request.binning,
            roi: request.region.map(|(x, y, width, height)| FrameStreamRoi {
                x,
                y,
                width,
                height,
            }),
        }))
        .await;
        let gone = || Failure::with_reason("shutting-down", "the plugin is ending");
        let (offer, progress) = match answered.await.map_err(|_| gone())? {
            Ok(accepted) => accepted,
            Err(refused) => return Err(Failure::with_reason(refused.reason, refused.message)),
        };
        // From here on dropping the stream closes it.
        let mut stream = FrameStream {
            host: host.clone(),
            id: offer.stream,
            reader: None,
            progress,
            pixels: Vec::new(),
        };
        match Reader::open(&offer.region) {
            Ok(reader) => stream.reader = Some(reader),
            Err(error) => {
                // A camera that refuses at once takes the memory away before it was opened. Its
                // reason is on the way and says more than the missing file.
                let ended = stream.progress.wait_for(|progress| progress.ended);
                let _ = tokio::time::timeout(REASON, ended).await;
                let ended = stream.progress.borrow().clone();
                return Err(Failure::with_reason(
                    ended.reason.unwrap_or_else(|| "device-error".to_owned()),
                    ended.error.unwrap_or_else(|| error.to_string()),
                ));
            }
        }
        Ok(stream)
    }

    pub(crate) fn offered(&self, offer: FrameStreamOffer) {
        let mut table = lock(&self.0);
        // The stream may end before the plugin looks at it, so the receiver goes with the offer.
        let (sender, progress) = watch::channel(Progress::default());
        table.open.insert(offer.stream.clone(), sender);
        if let Some(waiting) = table.waiting.remove(&offer.id) {
            let _ = waiting.send(Ok((offer, progress)));
        }
    }

    pub(crate) fn refused(&self, refused: FrameStreamRefused) {
        if let Some(waiting) = lock(&self.0).waiting.remove(&refused.id) {
            let _ = waiting.send(Err(refused));
        }
    }

    pub(crate) fn available(&self, new: &FrameAvailable) {
        if let Some(open) = lock(&self.0).open.get(&new.stream) {
            open.send_modify(|progress| progress.newest = new.seq);
        }
    }

    pub(crate) fn ended(&self, ended: FrameStreamEnded) {
        if let Some(open) = lock(&self.0).open.remove(&ended.stream) {
            open.send_modify(|progress| {
                progress.ended = true;
                progress.error = ended.error;
                progress.reason = ended.reason;
            });
        }
    }

    /// The connection is gone.
    pub(crate) fn end(&self) {
        let mut table = lock(&self.0);
        table.waiting.clear();
        table.open.clear();
    }
}

/// The frames of a camera. Dropping it gives the camera back.
pub struct FrameStream {
    host: Host,
    id: String,
    reader: Option<Reader>,
    progress: watch::Receiver<Progress>,
    pixels: Vec<u16>,
}

impl std::fmt::Debug for FrameStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameStream")
            .field("id", &self.id)
            .field("dropped", &self.dropped())
            .finish_non_exhaustive()
    }
}

impl FrameStream {
    /// The next frame, or `None` at the end of the stream; [`FrameStream::error`] says why it
    /// ended. A plugin that is too slow loses frames, see [`FrameStream::dropped`].
    pub async fn next(&mut self) -> Option<Frame<'_>> {
        let info = read(&mut self.reader, &mut self.progress, &mut self.pixels).await?;
        Some(Frame {
            info,
            pixels: &self.pixels,
        })
    }

    /// Like [`FrameStream::next`], but the pixels go into `pixels`, so that a frame that is kept,
    /// for example for a recording, is copied only once. Use the buffers again: their memory is
    /// reused. `pixels` holds a frame only when the answer is `Some`.
    pub async fn next_into(&mut self, pixels: &mut Vec<u16>) -> Option<FrameInfo> {
        read(&mut self.reader, &mut self.progress, pixels).await
    }

    /// All lost frames: [`FrameStream::missed`] and [`FrameStream::lost`].
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.reader.as_ref().map_or(0, Reader::dropped)
    }

    /// Frames that were overwritten because the plugin was too slow.
    #[must_use]
    pub fn missed(&self) -> u64 {
        self.reader.as_ref().map_or(0, Reader::overwritten)
    }

    /// Frames that Ferrosky lost before they reached the shared memory, because the computer was
    /// too busy. Always 0 with Ferrosky before 0.2.18, where they count as missed.
    #[must_use]
    pub fn lost(&self) -> u64 {
        self.reader.as_ref().map_or(0, Reader::lost)
    }

    /// End the stream and wait until the camera is free again. Dropping the stream also ends it,
    /// but the camera is then free a moment later.
    ///
    /// # Errors
    /// The plugin is ending, or the camera did not stop in time.
    pub async fn close(mut self) -> Result<(), Failure> {
        if self.host.streams().is_open(&self.id) {
            let close = CloseFrameStream {
                stream: self.id.clone(),
            };
            self.host.send(PluginMessage::CloseFrameStream(close)).await;
        }
        let ended = self.progress.wait_for(|progress| progress.ended);
        match tokio::time::timeout(CLOSE, ended).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(_)) => Err(Failure::with_reason(
                "shutting-down",
                "the plugin is ending",
            )),
            Err(_) => Err(Failure::with_reason(
                "device-error",
                "the camera did not stop in time",
            )),
        }
    }

    /// What went wrong, after the end of the stream. `None` when the user or the plugin ended it.
    #[must_use]
    pub fn error(&self) -> Option<String> {
        self.progress.borrow().error.clone()
    }

    /// Stable reason id of [`FrameStream::error`]; `None` with Ferrosky before 0.2.18.
    #[must_use]
    pub fn reason(&self) -> Option<String> {
        self.progress.borrow().reason.clone()
    }
}

/// Wait for the next frame and copy it into `pixels`. Cancelling it loses nothing.
async fn read(
    reader: &mut Option<Reader>,
    progress: &mut watch::Receiver<Progress>,
    pixels: &mut Vec<u16>,
) -> Option<FrameInfo> {
    loop {
        // Before the reading, so that no frame is missed between the two.
        let ended = progress.borrow_and_update().ended;
        if let Some(info) = reader.as_mut()?.read_next(pixels) {
            return Some(info);
        }
        if ended || progress.changed().await.is_err() {
            return None;
        }
    }
}

impl Drop for FrameStream {
    fn drop(&mut self) {
        let host = self.host.clone();
        if !host.streams().is_open(&self.id) {
            return;
        }
        let close = PluginMessage::CloseFrameStream(CloseFrameStream {
            stream: self.id.clone(),
        });
        // The camera must be given back even when the queue is full now.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { host.send(close).await });
        } else {
            host.send_now(close);
        }
    }
}

impl Streams {
    fn is_open(&self, stream: &str) -> bool {
        lock(&self.0).open.contains_key(stream)
    }
}
