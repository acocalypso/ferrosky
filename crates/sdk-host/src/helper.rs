// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The helper's side: the vendor's provider and its drivers.

use std::collections::HashMap;
use std::io::{self, BufReader, IsTerminal, Write};
use std::process::ExitCode;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame};
use ferrosky_equipment::remote::{DriverCall, RemoteDriver};
use ferrosky_equipment::{ActorCtx, DeviceDescriptor, DeviceProvider};
use ferrosky_framering::{FrameInfo, Layout, Writer, region_name};
use parking_lot::Mutex;
use serde::de::DeserializeOwned;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_util::task::TaskTracker;
use tracing::level_filters::LevelFilter;

use crate::wire::{self, Answer, Ask, FrameRef, Request, Response, Setup};
use crate::{link, stdio};

/// How long the devices may take to disconnect after the daemon is gone.
const DISCONNECT_GRACE: Duration = Duration::from_secs(5);

/// Run the provider that `open` makes for the daemon at the other end of the standard input and
/// output, and end the process with them.
///
/// This is the whole work of a helper. Call it first in `main`, before other threads exist.
/// `C` is the `config` of the daemon's [`VendorLibrary`](crate::VendorLibrary).
pub fn serve<C, F>(open: F) -> ExitCode
where
    C: DeserializeOwned,
    F: FnOnce(C) -> DeviceResult<Arc<dyn DeviceProvider>>,
{
    if io::stdin().is_terminal() {
        eprintln!("Ferrosky starts this mode itself, for the libraries of camera vendors.");
        return ExitCode::FAILURE;
    }
    let code = match run(open) {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(io::stderr(), "ERROR ferrosky_sdk_host: {error}");
            1
        }
    };
    stdio::exit(code)
}

fn run<C: DeserializeOwned>(
    open: impl FnOnce(C) -> DeviceResult<Arc<dyn DeviceProvider>>,
) -> io::Result<()> {
    let (reader, mut writer) = stdio::private_pipes()?;
    writer.write_all(wire::hello().as_bytes())?;
    let (replies, outbox) = mpsc::channel::<Response>();
    let (requests, inbox) = unbounded_channel();
    std::thread::Builder::new()
        .name("sdk-host-out".to_owned())
        .spawn(move || {
            for reply in outbox {
                let id = reply.id;
                let bytes = wire::encode(&reply).or_else(|error| {
                    let error = DeviceError::new(ErrorKind::Internal, error.to_string());
                    let result = Err(error.into());
                    wire::encode(&Response { id, result })
                });
                if bytes.and_then(|bytes| writer.write_all(&bytes)).is_err() {
                    break;
                }
            }
        })?;
    std::thread::Builder::new()
        .name("sdk-host-in".to_owned())
        .spawn(move || {
            let mut reader = BufReader::new(reader);
            // The end of the daemon closes the pipe, and with `requests` everything ends.
            while let Ok(request) = wire::read::<Request>(&mut reader) {
                if requests.send(request).is_err() {
                    break;
                }
            }
        })?;
    // Each driver has its own thread; these only pass calls on and copy frames.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(work(inbox, replies, open))
}

async fn work<C: DeserializeOwned>(
    mut inbox: UnboundedReceiver<Request>,
    replies: mpsc::Sender<Response>,
    open: impl FnOnce(C) -> DeviceResult<Arc<dyn DeviceProvider>>,
) -> io::Result<()> {
    // A stopping service manager signals every process of the daemon. The daemon still needs its
    // devices then, so the helper only ends with it.
    #[cfg(unix)]
    let _ignored = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let Some(Request {
        id,
        ask: Ask::Setup(setup),
    }) = inbox.recv().await
    else {
        return Ok(());
    };
    let level = setup.log.parse().unwrap_or(LevelFilter::INFO);
    let _ = tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_ansi(false)
        .without_time()
        .with_max_level(level)
        .try_init();
    let reply = ReplyTo::new(id, &replies);
    let config = serde_json::from_value(setup.library.clone())
        .map_err(|error| DeviceError::new(ErrorKind::Internal, error.to_string()));
    let provider = match config.and_then(open) {
        Ok(provider) => provider,
        Err(error) => {
            reply.send(Err(error));
            // The daemon closes the pipe, now that it knows.
            let _ = inbox.recv().await;
            return Ok(());
        }
    };
    reply.send(Ok(Answer::Done));
    let setup = Arc::new(setup);
    let devices: Devices = Arc::default();
    let tasks = TaskTracker::new();
    while let Some(Request { id, ask }) = inbox.recv().await {
        let reply = ReplyTo::new(id, &replies);
        match ask {
            Ask::Setup(_) => reply.send(Err(DeviceError::new(
                ErrorKind::Internal,
                "the helper is already set up",
            ))),
            Ask::Discover(kind) => {
                let provider = provider.clone();
                // Not one of `tasks`: the end does not wait for it.
                tokio::spawn(async move {
                    reply.send(provider.discover(kind).await.map(Answer::Devices));
                });
            }
            Ask::Open { device, descriptor } => {
                let (provider, setup, devices) = (provider.clone(), setup.clone(), devices.clone());
                tasks.spawn(async move {
                    match Device::open(&*provider, *descriptor, setup, device).await {
                        Ok(opened) => {
                            let (calls, queue) = unbounded_channel();
                            devices.lock().insert(device, calls);
                            reply.send(Ok(Answer::Done));
                            opened.run(queue).await;
                        }
                        Err(error) => reply.send(Err(error)),
                    }
                });
            }
            Ask::Call { device, call } => {
                let queue = devices.lock().get(&device).cloned();
                match queue {
                    Some(queue) => {
                        if let Err(unsent) = queue.send((reply, call)) {
                            unsent.0.0.send(Err(closed()));
                        }
                    }
                    None => reply.send(Err(closed())),
                }
            }
            Ask::Close(device) => {
                reply.dismiss();
                devices.lock().remove(&device);
            }
        }
    }
    devices.lock().clear();
    tasks.close();
    let _ = tokio::time::timeout(DISCONNECT_GRACE, tasks.wait()).await;
    Ok(())
}

fn closed() -> DeviceError {
    DeviceError::new(
        ErrorKind::Disconnected,
        "the device is not open in the helper",
    )
}

/// Owes the daemon the answer to one request. Dropped without one, for example by a panic, it
/// says so, because the daemon would wait for its time limit.
struct ReplyTo {
    id: u64,
    replies: Option<mpsc::Sender<Response>>,
}

impl ReplyTo {
    fn new(id: u64, replies: &mpsc::Sender<Response>) -> Self {
        Self {
            id,
            replies: Some(replies.clone()),
        }
    }

    fn send(mut self, result: DeviceResult<Answer>) {
        self.answer(result);
    }

    fn dismiss(mut self) {
        self.replies = None;
    }

    fn answer(&mut self, result: DeviceResult<Answer>) {
        if let Some(replies) = self.replies.take() {
            let result = result.map_err(Into::into);
            let _ = replies.send(Response {
                id: self.id,
                result,
            });
        }
    }
}

impl Drop for ReplyTo {
    fn drop(&mut self) {
        self.answer(Err(DeviceError::new(
            ErrorKind::Internal,
            "the driver ended without an answer",
        )));
    }
}

type Call = (ReplyTo, DriverCall);
type Devices = Arc<Mutex<HashMap<u32, UnboundedSender<Call>>>>;

/// One open device.
struct Device {
    driver: Box<dyn RemoteDriver>,
    pool: FramePool,
    frames: FrameOut,
}

impl Device {
    async fn open(
        provider: &dyn DeviceProvider,
        descriptor: DeviceDescriptor,
        setup: Arc<Setup>,
        number: u32,
    ) -> DeviceResult<Self> {
        let mut ctx = ActorCtx::new(descriptor.kind, descriptor);
        // The daemon gets a copy, so one buffer is enough.
        ctx.frame_pool = FramePool::new(1);
        let pool = ctx.frame_pool.clone();
        let slot = ctx.keep_driver();
        provider.open(ctx).await?;
        let driver = slot
            .take()
            .ok_or_else(|| DeviceError::not_supported("this kind of device in a helper"))?;
        Ok(Self {
            driver,
            pool,
            frames: FrameOut {
                setup,
                device: number,
                regions: 0,
                writer: None,
            },
        })
    }

    async fn run(mut self, mut calls: UnboundedReceiver<Call>) {
        let mut connected = false;
        let mut next = calls.recv().await;
        while let Some((reply, call)) = next.take() {
            connected = match call {
                DriverCall::Connect => true,
                DriverCall::Disconnect => false,
                _ => connected,
            };
            let ending = call == DriverCall::Disconnect;
            let result = {
                let work = self.driver.call(call, &self.pool);
                tokio::select! {
                    biased;
                    result = work => Some(result),
                    // The daemon's actor makes one call at a time. A new one means that it does
                    // not wait for this one any more.
                    newer = calls.recv() => {
                        next = newer;
                        None
                    }
                }
            };
            match result {
                None => reply.send(Ok(Answer::Superseded)),
                Some(result) => {
                    let frames = &mut self.frames;
                    reply.send(result.and_then(|answer| {
                        answer
                            .try_map_frame(|frame| {
                                tokio::task::block_in_place(|| frames.write(&frame))
                            })
                            .map(Answer::Driver)
                    }));
                    if ending {
                        self.frames.writer = None;
                        self.pool.trim();
                    }
                    next = calls.recv().await;
                }
            }
        }
        if connected {
            let _ = self.driver.call(DriverCall::Disconnect, &self.pool).await;
        }
    }
}

/// The shared memory of one device, made for its largest frame so far.
struct FrameOut {
    setup: Arc<Setup>,
    device: u32,
    regions: u32,
    writer: Option<Writer>,
}

impl FrameOut {
    fn write(&mut self, frame: &RawFrame) -> DeviceResult<FrameRef> {
        let pixels = frame.pixels.len();
        if self
            .writer
            .as_ref()
            .is_none_or(|writer| writer.layout().max_pixels() < pixels)
        {
            // Give the old memory back before asking for more.
            self.writer = None;
            self.regions += 1;
            let owner = format!("sdk.{}.{}", self.setup.vendor, std::process::id());
            let stream = format!("{}-{}", self.device, self.regions);
            let name = region_name(&self.setup.instance, &owner, &stream);
            let layout = Layout::single(pixels)
                .ok_or_else(|| DeviceError::new(ErrorKind::Driver, "the frame has no pixels"))?;
            self.writer = Some(Writer::create(&name, layout)?);
        }
        let writer = self.writer.as_mut().ok_or_else(link::mismatch)?;
        let info = FrameInfo {
            width: frame.width,
            height: frame.height,
            bit_depth: frame.bit_depth,
            ..FrameInfo::default()
        };
        let seq = writer
            .write(&info, &frame.pixels)
            .map_err(|error| DeviceError::new(ErrorKind::Driver, error.to_string()))?;
        Ok(FrameRef {
            region: writer.name().to_owned(),
            seq,
            width: frame.width,
            height: frame.height,
            bit_depth: frame.bit_depth,
            sensor_type: frame.sensor_type,
            bayer_offset: frame.bayer_offset,
            exposure_start: frame.exposure_start,
            exposure_duration: frame.exposure_duration,
        })
    }
}
