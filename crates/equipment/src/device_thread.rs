// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A dedicated OS thread that owns a (possibly `!Send`) driver object.
//!
//! This is the building block for blocking backends: ASCOM COM objects that must live on one
//! STA thread, vendor SDKs with thread-affine handles, and so on. The object is created on
//! the thread by `init`, never leaves it, and is accessed through closures sent with
//! [`DeviceThread::call`]. A pumped thread additionally runs a hook whenever it is idle (for
//! example a Windows message pump, which also initialises COM in `init`).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use parking_lot::Mutex;
use tokio::sync::oneshot;

type Slot<T> = Result<T, (ErrorKind, String)>;
type Job<T> = Box<dyn FnOnce(&mut Slot<T>) + Send>;

/// Handle to a dedicated device thread owning a `T`.
pub struct DeviceThread<T: 'static> {
    tx: mpsc::Sender<Job<T>>,
    join: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl<T: 'static> DeviceThread<T> {
    /// Start the thread; `init` runs on it. An `init` error is reported by every later call.
    pub fn spawn(
        name: &str,
        init: impl FnOnce() -> DeviceResult<T> + Send + 'static,
    ) -> DeviceResult<Self> {
        Self::spawn_inner(name, None, init, |_: &mut T| {})
    }

    /// Like [`spawn`](Self::spawn), and call `pump` at least every `interval` while idle.
    pub fn spawn_pumped(
        name: &str,
        interval: Duration,
        init: impl FnOnce() -> DeviceResult<T> + Send + 'static,
        pump: impl FnMut(&mut T) + Send + 'static,
    ) -> DeviceResult<Self> {
        Self::spawn_inner(name, Some(interval), init, pump)
    }

    fn spawn_inner(
        name: &str,
        interval: Option<Duration>,
        init: impl FnOnce() -> DeviceResult<T> + Send + 'static,
        mut pump: impl FnMut(&mut T) + Send + 'static,
    ) -> DeviceResult<Self> {
        let (tx, rx) = mpsc::channel::<Job<T>>();
        let join = std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                let mut slot: Slot<T> = match catch_unwind(AssertUnwindSafe(init)) {
                    Ok(Ok(t)) => Ok(t),
                    Ok(Err(e)) => Err((e.kind, e.message)),
                    Err(_) => Err((ErrorKind::Internal, "driver init panicked".to_owned())),
                };
                loop {
                    let job = match interval {
                        Some(i) => match rx.recv_timeout(i) {
                            Ok(j) => Some(j),
                            Err(mpsc::RecvTimeoutError::Timeout) => None,
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        },
                        None => match rx.recv() {
                            Ok(j) => Some(j),
                            Err(_) => break,
                        },
                    };
                    match job {
                        Some(j) => j(&mut slot),
                        None => {
                            if let Ok(t) = slot.as_mut() {
                                let _ = catch_unwind(AssertUnwindSafe(|| pump(t)));
                            }
                        }
                    }
                }
            })
            .map_err(DeviceError::from)?;
        Ok(Self {
            tx,
            join: Mutex::new(Some(join)),
        })
    }

    /// Run `f` on the device thread and await its result. A panic in `f` becomes an
    /// `Internal` error; a dead thread becomes `Disconnected`.
    pub async fn call<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut T) -> DeviceResult<R> + Send + 'static,
    ) -> DeviceResult<R> {
        self.start(f).await
    }

    /// Like [`call`](Self::call), but `f` is queued at once and the returned future only waits
    /// for it. Keep the future to get the result after a wait was given up.
    pub fn start<R, F>(
        &self,
        f: F,
    ) -> impl Future<Output = DeviceResult<R>> + Send + 'static + use<T, R, F>
    where
        R: Send + 'static,
        F: FnOnce(&mut T) -> DeviceResult<R> + Send + 'static,
    {
        let (reply, rx) = oneshot::channel();
        let job: Job<T> = Box::new(move |slot| {
            let r = match slot {
                Ok(t) => catch_unwind(AssertUnwindSafe(|| f(t))).unwrap_or_else(|_| {
                    Err(DeviceError::new(
                        ErrorKind::Internal,
                        "driver call panicked on device thread",
                    ))
                }),
                Err((kind, msg)) => Err(DeviceError::new(*kind, msg.clone())),
            };
            let _ = reply.send(r);
        });
        let dead = || DeviceError::new(ErrorKind::Disconnected, "device thread stopped");
        let sent = self.tx.send(job).map_err(|_| dead());
        async move {
            sent?;
            rx.await.map_err(|_| dead())?
        }
    }

    /// Stop the thread (dropping `T` on it) and wait for it. Blocks: call from
    /// `spawn_blocking` or a non-async context.
    pub fn shutdown(self) {
        let Self { tx, join } = self;
        drop(tx);
        if let Some(j) = join.lock().take() {
            let _ = j.join();
        }
    }
}
