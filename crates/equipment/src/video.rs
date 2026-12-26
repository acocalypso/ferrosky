// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Waiting for video frames of an SDK that lives on a device thread.

use ferrosky_core::error::DeviceResult;
use ferrosky_core::frame::RawFrame;
use futures::future::BoxFuture;
use parking_lot::Mutex;

/// The poll of a video mode that is on its way.
///
/// The camera actor gives up waiting for a frame whenever a command arrives. A frame that the
/// device thread reads at that moment must not be lost, so the poll is kept and the next call
/// takes its result.
#[derive(Default)]
pub struct VideoFrames(Mutex<Option<Poll>>);

/// The lock only makes the drivers `Sync`; every access goes through `&mut`.
type Poll = BoxFuture<'static, DeviceResult<Option<RawFrame>>>;

impl VideoFrames {
    /// Wait for the next frame. `poll` asks the device thread once and must return after a short
    /// time, with `None` while no frame is ready, so that other calls get through.
    pub async fn next<F>(&mut self, mut poll: impl FnMut() -> F) -> DeviceResult<RawFrame>
    where
        F: Future<Output = DeviceResult<Option<RawFrame>>> + Send + 'static,
    {
        loop {
            let slot = self.0.get_mut();
            let result = slot.get_or_insert_with(|| Box::pin(poll())).as_mut().await;
            *slot = None;
            if let Some(frame) = result? {
                return Ok(frame);
            }
        }
    }

    /// Forget a poll on its way; its frame belongs to a stream that ends.
    pub fn clear(&mut self) {
        *self.0.get_mut() = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DeviceThread;
    use ferrosky_core::frame::{FramePool, SensorType};
    use std::time::Duration;

    #[tokio::test]
    async fn a_frame_survives_a_wait_that_was_given_up() {
        let pool = FramePool::new(1);
        let thread = DeviceThread::spawn("video-test", || Ok(0_u32)).unwrap();
        let mut video = VideoFrames::default();
        let poll = || {
            let pool = pool.clone();
            thread.start(move |polls| {
                *polls += 1;
                std::thread::sleep(Duration::from_millis(50));
                Ok(Some(RawFrame {
                    width: *polls,
                    height: 1,
                    bit_depth: 16,
                    pixels: pool.acquire(1).freeze(),
                    sensor_type: SensorType::Monochrome,
                    bayer_offset: (0, 0),
                    exposure_start: jiff::Timestamp::UNIX_EPOCH,
                    exposure_duration: Duration::from_millis(1),
                }))
            })
        };
        let given_up = tokio::time::timeout(Duration::from_millis(5), video.next(poll)).await;
        assert!(given_up.is_err());
        // The first poll delivers; the thread was not asked a second time.
        assert_eq!(video.next(poll).await.unwrap().width, 1);
    }
}
