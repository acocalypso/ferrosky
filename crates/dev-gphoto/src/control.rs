// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! What the async driver and the device thread share about one running exposure.
//!
//! The device thread is blocked while the shutter is open or the camera takes a timed picture.
//! The driver therefore reads the progress and requests an abort through this object.

use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use jiff::Timestamp;
use parking_lot::{Condvar, Mutex};
use tokio::sync::oneshot;

use crate::io::CameraFile;

/// A finished exposure whose image is still on the camera.
#[derive(Debug)]
pub(crate) struct Captured {
    pub(crate) file: CameraFile,
    /// Files the camera wrote beside the RAW file.
    pub(crate) extras: Vec<CameraFile>,
    pub(crate) started: Timestamp,
    pub(crate) duration: Duration,
}

impl Captured {
    /// All files of the exposure on the camera.
    pub(crate) fn files(self) -> impl Iterator<Item = CameraFile> {
        std::iter::once(self.file).chain(self.extras)
    }
}

enum Phase {
    /// The device thread works on it; the shutter is not held open by the driver.
    Working,
    /// The driver holds the shutter open.
    ShutterOpen,
    Ready(Captured),
    Failed(DeviceError),
    Ended,
}

struct State {
    phase: Phase,
    cancelled: bool,
    closing: bool,
    shutter_waiters: Vec<oneshot::Sender<DeviceResult<()>>>,
}

/// Shared state of one exposure.
pub(crate) struct Control {
    state: Mutex<State>,
    wake: Condvar,
}

/// What an abort found.
pub(crate) enum Cancelled {
    /// The device thread ends the exposure on its own.
    Noted,
    /// The shutter is open; the receiver reports when it has closed.
    ShutterClosing(oneshot::Receiver<DeviceResult<()>>),
    /// The image is complete and has to be deleted.
    Discard(Captured),
}

impl Control {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(State {
                phase: Phase::Working,
                cancelled: false,
                closing: false,
                shutter_waiters: Vec::new(),
            }),
            wake: Condvar::new(),
        }
    }

    /// The device thread is not free.
    pub(crate) fn is_busy(&self) -> bool {
        matches!(self.state.lock().phase, Phase::Working | Phase::ShutterOpen)
    }

    pub(crate) fn is_ready(&self) -> bool {
        matches!(self.state.lock().phase, Phase::Ready(_))
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.state.lock().cancelled
    }

    /// The camera is being disconnected.
    pub(crate) fn is_closing(&self) -> bool {
        self.state.lock().closing
    }

    /// Take the image; the phase becomes `Working` for the transfer.
    pub(crate) fn take_ready(&self) -> Option<Captured> {
        let mut state = self.state.lock();
        match std::mem::replace(&mut state.phase, Phase::Working) {
            Phase::Ready(captured) => Some(captured),
            other => {
                state.phase = other;
                None
            }
        }
    }

    /// Take the error of a failed exposure.
    pub(crate) fn take_error(&self) -> Option<DeviceError> {
        let mut state = self.state.lock();
        match std::mem::replace(&mut state.phase, Phase::Ended) {
            Phase::Failed(error) => Some(error),
            other => {
                state.phase = other;
                None
            }
        }
    }

    /// Ask the device thread to end the exposure and to drop its image.
    pub(crate) fn cancel(&self) -> Cancelled {
        let mut state = self.state.lock();
        state.cancelled = true;
        self.wake.notify_all();
        match std::mem::replace(&mut state.phase, Phase::Ended) {
            Phase::Ready(captured) => Cancelled::Discard(captured),
            Phase::ShutterOpen => {
                state.phase = Phase::ShutterOpen;
                let (tx, rx) = oneshot::channel();
                state.shutter_waiters.push(tx);
                Cancelled::ShutterClosing(rx)
            }
            other => {
                state.phase = other;
                Cancelled::Noted
            }
        }
    }

    /// Like [`cancel`](Self::cancel), and do not wait long for the image of a stopped exposure.
    pub(crate) fn close(&self) -> Cancelled {
        self.state.lock().closing = true;
        self.cancel()
    }

    /// Device thread: the shutter is open.
    pub(crate) fn shutter_opened(&self) {
        self.state.lock().phase = Phase::ShutterOpen;
    }

    /// Device thread: hold until `end` or an abort.
    pub(crate) fn hold_until(&self, end: Instant) {
        let mut state = self.state.lock();
        while !state.cancelled {
            if self.wake.wait_until(&mut state, end).timed_out() {
                return;
            }
        }
    }

    /// Device thread: the attempt to close the shutter has ended.
    pub(crate) fn shutter_closed(&self, failure: Option<&str>) {
        let mut state = self.state.lock();
        state.phase = Phase::Working;
        for waiter in state.shutter_waiters.drain(..) {
            let _ = waiter.send(match failure {
                None => Ok(()),
                Some(message) => Err(DeviceError::new(ErrorKind::Driver, message)),
            });
        }
    }

    /// Device thread: the exposure is complete. Returns the image when nobody wants it any more.
    pub(crate) fn finish(&self, result: DeviceResult<Captured>) -> Option<Captured> {
        let mut state = self.state.lock();
        if state.cancelled {
            state.phase = Phase::Ended;
            return result.ok();
        }
        state.phase = match result {
            Ok(captured) => Phase::Ready(captured),
            Err(error) => Phase::Failed(error),
        };
        None
    }

    pub(crate) fn end(&self) {
        self.state.lock().phase = Phase::Ended;
    }
}
