// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The daemon's side of one running helper.

use std::collections::HashMap;
use std::io;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use parking_lot::Mutex;
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use tracing::level_filters::LevelFilter;

use crate::host::Isolation;
use crate::wire::{self, Answer, Ask, Request, Response, Setup};

/// How long the helper may take to end after its input closed.
const EXIT_GRACE: Duration = Duration::from_secs(7);
/// How long the system may take to report the end of a helper whose output closed.
const CRASH_GRACE: Duration = Duration::from_secs(2);
const MAX_LOG_LINE: u64 = 4096;

/// How a helper ended.
#[derive(Clone, Debug)]
pub(crate) enum End {
    /// Stopped, because nobody used it.
    Idle,
    /// It ended by itself, or its answers make no sense.
    Crashed,
    /// The library did not answer this call within the time.
    Hung(String, Duration),
}

impl End {
    pub(crate) fn error(&self, vendor: &str) -> DeviceError {
        match self {
            Self::Idle => DeviceError::new(
                ErrorKind::Disconnected,
                format!("the helper of the {vendor} library has stopped"),
            ),
            Self::Crashed => DeviceError::new(
                ErrorKind::Disconnected,
                format!("the {vendor} library crashed; connect the device again"),
            )
            .with_reason("vendor-library-crashed")
            .with_arg("library", vendor),
            Self::Hung(call, limit) => DeviceError::new(
                ErrorKind::Disconnected,
                format!(
                    "the {vendor} library did not answer {call} within {} s and was ended; \
                     connect the device again",
                    limit.as_secs()
                ),
            )
            .with_reason("vendor-library-hung")
            .with_arg("library", vendor),
        }
    }
}

/// The end of a helper, for the decision when to start the next one.
#[derive(Clone, Debug)]
pub(crate) struct Ended {
    pub how: End,
    pub at: Instant,
    pub lived: Duration,
}

struct Waiting {
    reply: oneshot::Sender<DeviceResult<Answer>>,
    what: String,
    limit: Duration,
    deadline: Instant,
    /// A search for devices. It must not cost the devices that are in use.
    search: bool,
}

struct State {
    /// Dropping this closes the input of the helper, which then ends.
    requests: Option<UnboundedSender<Vec<u8>>>,
    waiting: HashMap<u64, Waiting>,
    last_id: u64,
    /// Number of [`Lease`]s, and when the last one ended.
    leases: usize,
    used: Instant,
    last_device: u32,
    open_devices: usize,
    ended: Option<Ended>,
}

/// One running helper.
pub(crate) struct Link {
    vendor: String,
    config: Isolation,
    started: Instant,
    state: Mutex<State>,
}

impl Link {
    /// Start a helper and set it up.
    pub(crate) async fn start(
        config: &Isolation,
        vendor: &str,
        library: serde_json::Value,
    ) -> DeviceResult<Arc<Self>> {
        let limit = config.limits.start;
        let (mut child, input, mut output) = tokio::time::timeout(limit, launch(config, vendor))
            .await
            .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
            .map_err(|error| start_failed(vendor, &error.to_string()))?;
        if let Some(log) = child.stderr().take() {
            tokio::spawn(copy_log(log, vendor.to_owned()));
        }
        let (requests, outbox) = unbounded_channel();
        tokio::spawn(write(input, outbox));
        let link = Arc::new(Self {
            vendor: vendor.to_owned(),
            config: config.clone(),
            started: Instant::now(),
            state: Mutex::new(State {
                requests: Some(requests),
                waiting: HashMap::new(),
                last_id: 0,
                leases: 0,
                used: Instant::now(),
                last_device: 0,
                open_devices: 0,
                ended: None,
            }),
        });
        tracing::info!(
            vendor,
            pid = child.id(),
            "started the helper of a vendor library"
        );
        let reader = link.clone();
        let read = tokio::spawn(async move {
            loop {
                match wire::read_async::<Response>(&mut output).await {
                    Ok(response) => reader.deliver(response),
                    Err(error) => return error,
                }
            }
        });
        tokio::spawn(link.clone().supervise(child, read));
        let setup = Setup {
            library,
            instance: config.instance.clone(),
            vendor: vendor.to_owned(),
            log: LevelFilter::current().to_string(),
        };
        link.ask(Ask::Setup(setup), "its setup", limit).await?;
        Ok(link)
    }

    /// Send a request. The answer comes from the returned future; without waiting for it the time
    /// limit holds all the same.
    pub(crate) fn ask(
        &self,
        ask: Ask,
        what: &str,
        limit: Duration,
    ) -> impl Future<Output = DeviceResult<Answer>> + Send + 'static + use<> {
        let sent = self.send(ask, what, limit);
        async move {
            sent?.await.unwrap_or_else(|_| {
                Err(DeviceError::new(
                    ErrorKind::Internal,
                    "the helper has no answer",
                ))
            })
        }
    }

    fn send(
        &self,
        ask: Ask,
        what: &str,
        limit: Duration,
    ) -> DeviceResult<oneshot::Receiver<DeviceResult<Answer>>> {
        let mut state = self.state.lock();
        if let Some(ended) = &state.ended {
            return Err(ended.how.error(&self.vendor));
        }
        state.last_id += 1;
        let id = state.last_id;
        let search = matches!(ask, Ask::Discover(_));
        let bytes = wire::encode(&Request { id, ask })?;
        let (reply, answer) = oneshot::channel();
        let waiting = Waiting {
            reply,
            what: what.to_owned(),
            limit,
            deadline: Instant::now() + limit,
            search,
        };
        state.waiting.insert(id, waiting);
        if let Some(requests) = &state.requests {
            // A closed channel means a helper that is ending: the reader notices and answers.
            let _ = requests.send(bytes);
        }
        Ok(answer)
    }

    fn deliver(&self, response: Response) {
        let waiting = self.state.lock().waiting.remove(&response.id);
        if let Some(waiting) = waiting {
            let _ = waiting.reply.send(response.result.map_err(Into::into));
        }
    }

    /// Own the process until it ends or has to be ended.
    async fn supervise(
        self: Arc<Self>,
        mut child: Box<dyn ChildWrapper>,
        mut read: tokio::task::JoinHandle<io::Error>,
    ) {
        let vendor = self.vendor.as_str();
        let limits = &self.config.limits;
        let mut tick = tokio::time::interval(limits.quick.div_f64(4.0).min(Duration::from_secs(1)));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let how = loop {
            tokio::select! {
                _ = &mut read => break End::Crashed,
                _ = tick.tick() => if let Some(end) = self.overdue() {
                    break end;
                },
            }
        };
        let grace = match &how {
            End::Idle => EXIT_GRACE,
            End::Crashed => CRASH_GRACE,
            End::Hung(..) => Duration::ZERO,
        };
        self.finish(&how);
        let ended = tokio::time::timeout(grace, child.wait()).await;
        let status = if let Ok(status) = ended {
            status
        } else {
            let _ = Box::into_pin(child.kill()).await;
            child.wait().await
        };
        read.abort();
        let status = describe(&status);
        match how {
            End::Idle => tracing::info!(vendor, "stopped the unused helper of a vendor library"),
            End::Crashed => tracing::error!(vendor, %status, "a vendor library crashed"),
            End::Hung(call, limit) => tracing::error!(
                vendor,
                %call,
                limit_s = limit.as_secs(),
                "a vendor library did not answer; its helper was ended"
            ),
        }
    }

    /// Whether the helper has to end because of a late answer or because nobody uses it.
    fn overdue(&self) -> Option<End> {
        let now = Instant::now();
        let mut state = self.state.lock();
        let in_use = state.open_devices > 0;
        let late: Vec<u64> = state
            .waiting
            .iter()
            .filter(|(_, waiting)| waiting.deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in late {
            let Some(waiting) = state.waiting.remove(&id) else {
                continue;
            };
            let end = End::Hung(waiting.what, waiting.limit);
            let _ = waiting.reply.send(Err(end.error(&self.vendor)));
            if waiting.search && in_use {
                tracing::warn!(vendor = %self.vendor, "the search of a vendor library hangs");
            } else {
                return Some(end);
            }
        }
        let idle = state.leases == 0
            && state.waiting.is_empty()
            && state.used.elapsed() >= self.config.limits.idle;
        if idle {
            // At once, so that nobody takes a lease on a helper that is about to stop.
            state.end(End::Idle, self.started);
        }
        idle.then_some(End::Idle)
    }

    fn finish(&self, how: &End) {
        let waiting = {
            let mut state = self.state.lock();
            state.end(how.clone(), self.started);
            std::mem::take(&mut state.waiting)
        };
        for waiting in waiting.into_values() {
            let _ = waiting.reply.send(Err(how.error(&self.vendor)));
        }
    }
}

impl State {
    fn end(&mut self, how: End, started: Instant) {
        self.requests = None;
        self.ended.get_or_insert_with(|| Ended {
            how,
            at: Instant::now(),
            lived: started.elapsed(),
        });
    }
}

/// Keeps a helper from being stopped as unused.
pub(crate) struct Lease(Arc<Link>);

impl Lease {
    /// `Err` when the helper has ended.
    pub(crate) fn take(link: &Arc<Link>) -> Result<Self, Ended> {
        let mut state = link.state.lock();
        if let Some(ended) = &state.ended {
            return Err(ended.clone());
        }
        state.leases += 1;
        Ok(Self(link.clone()))
    }

    /// A number for a new device.
    pub(crate) fn add_device(&self) -> u32 {
        let mut state = self.0.state.lock();
        state.open_devices += 1;
        state.last_device += 1;
        state.last_device
    }

    /// The device is not used any more; the helper drops its driver.
    pub(crate) fn remove_device(&self, device: u32) {
        let mut state = self.0.state.lock();
        state.open_devices -= 1;
        let close = Request {
            id: 0,
            ask: Ask::Close(device),
        };
        if let Some(requests) = &state.requests
            && let Ok(bytes) = wire::encode(&close)
        {
            let _ = requests.send(bytes);
        }
    }
}

impl std::ops::Deref for Lease {
    type Target = Link;
    fn deref(&self) -> &Link {
        &self.0
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = self.0.state.lock();
        state.leases -= 1;
        state.used = Instant::now();
    }
}

/// An answer that does not belong to its request.
pub(crate) fn mismatch() -> DeviceError {
    DeviceError::new(ErrorKind::Internal, "the helper gave the wrong answer")
}

fn start_failed(vendor: &str, why: &str) -> DeviceError {
    DeviceError::new(
        ErrorKind::Driver,
        format!("the helper of the {vendor} library did not start: {why}"),
    )
    .with_reason("vendor-library-not-started")
    .with_arg("library", vendor)
}

fn describe(status: &io::Result<ExitStatus>) -> String {
    match status {
        Ok(status) => status.to_string(),
        Err(error) => error.to_string(),
    }
}

/// Start the process and wait for its hello.
async fn launch(
    config: &Isolation,
    vendor: &str,
) -> io::Result<(Box<dyn ChildWrapper>, ChildStdin, BufReader<ChildStdout>)> {
    let mut command = CommandWrap::with_new(config.program()?, |command| {
        command
            .args(&config.args)
            .arg(vendor)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    });
    // A Ctrl+C in the terminal of the daemon must not reach the helper: the daemon still
    // disconnects its devices.
    #[cfg(unix)]
    command.wrap(process_wrap::tokio::ProcessGroup::leader());
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.wrap(process_wrap::tokio::CreationFlags(CREATE_NO_WINDOW));
        command.wrap(process_wrap::tokio::JobObject);
    }
    command.wrap(KillOnDrop);
    // Starting a process blocks for a moment.
    let mut child = tokio::task::spawn_blocking(move || command.spawn())
        .await
        .map_err(io::Error::other)??;
    let pipes = child.stdin().take().zip(child.stdout().take());
    let (input, output) = pipes.ok_or_else(|| io::Error::other("the helper has no pipes"))?;
    let mut output = BufReader::new(output);
    let version = wire::read_hello(&mut output).await?;
    if version != wire::VERSION {
        return Err(io::Error::other(format!(
            "it has version {version}, but version {} is running; start Ferrosky again",
            wire::VERSION
        )));
    }
    Ok((child, input, output))
}

async fn write(mut input: ChildStdin, mut requests: UnboundedReceiver<Vec<u8>>) {
    while let Some(bytes) = requests.recv().await {
        let sent = async {
            input.write_all(&bytes).await?;
            input.flush().await
        };
        if sent.await.is_err() {
            break;
        }
    }
}

/// Pass the output of the helper on to the daemon's log.
async fn copy_log(log: ChildStderr, vendor: String) {
    let mut reader = BufReader::new(log);
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut reader)
            .take(MAX_LOG_LINE)
            .read_until(b'\n', &mut line)
            .await
        {
            Ok(0) | Err(_) => return,
            Ok(_) => log_line(&vendor, String::from_utf8_lossy(&line).trim()),
        }
    }
}

fn log_line(vendor: &str, line: &str) {
    if line.is_empty() {
        return;
    }
    match line.split_once(' ') {
        Some(("ERROR", text)) => tracing::error!(vendor, "{text}"),
        Some(("WARN", text)) => tracing::warn!(vendor, "{text}"),
        Some(("INFO", text)) => tracing::info!(vendor, "{text}"),
        Some(("DEBUG", text)) => tracing::debug!(vendor, "{text}"),
        Some(("TRACE", text)) => tracing::trace!(vendor, "{text}"),
        // Printed by the library itself. Some print a lot.
        _ => tracing::debug!(vendor, "{line}"),
    }
}
