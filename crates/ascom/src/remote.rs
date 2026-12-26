// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The daemon's side of a driver that runs in a helper process.
//!
//! [`Remote`] lives on the apartment thread of its device and blocks it like a call into the
//! driver would, but never without a limit. The pipes belong to a second thread, so the
//! apartment thread can give up on a helper that hangs.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use windows::Win32::System::Com::DISPATCH_PROPERTYGET;

use crate::dispatch::{PUMP_INTERVAL, pump};
use wire::{Reply, Request};

pub(crate) mod wire;

const PROGRAM: &str = "ferrosky-devhost.exe";
/// Start of the process until its hello; a virus scanner may look at the program first.
const HELLO_TIMEOUT: Duration = Duration::from_secs(20);
/// Reading a property.
const PROPERTY_TIMEOUT: Duration = Duration::from_secs(60);
/// Everything else: old drivers move or connect inside the call.
const CALL_TIMEOUT: Duration = Duration::from_secs(300);
/// A setup dialog waits for a person.
const DIALOG_TIMEOUT: Duration = Duration::from_secs(3600);
/// Releasing the driver; shorter than the device manager's disconnect timeout.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a call may continue after its device was dropped.
const ABANDONED_GRACE: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 5000 });
/// How long the process may take to end after it released the driver.
const EXIT_TIMEOUT: Duration = Duration::from_secs(2);
/// How long the last answer of a process that ended may take to arrive.
const LAST_ANSWER: Duration = Duration::from_millis(500);

/// The program that runs 32-bit ASCOM drivers for the 64-bit daemon, and its time limits.
#[derive(Debug, Clone)]
pub struct Helper {
    program: PathBuf,
    property_timeout: Duration,
    call_timeout: Duration,
}

impl Helper {
    /// Use this program with the default limits.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            property_timeout: PROPERTY_TIMEOUT,
            call_timeout: CALL_TIMEOUT,
        }
    }

    /// Limit how long the driver may take to answer a property read and any other call.
    /// A driver that takes longer is ended together with its process.
    #[must_use]
    pub fn with_timeouts(mut self, property: Duration, call: Duration) -> Self {
        self.property_timeout = property;
        self.call_timeout = call;
        self
    }

    /// The helper next to the running program.
    pub(crate) fn installed() -> DeviceResult<Self> {
        let program = std::env::current_exe()?;
        Self::beside(&program)
    }

    fn beside(daemon: &Path) -> DeviceResult<Self> {
        let program = daemon.with_file_name(PROGRAM);
        let problem = match is_32_bit(&program) {
            Ok(true) => return Ok(Self::new(program)),
            Ok(false) => "is not the 32-bit program".to_owned(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => "is missing".to_owned(),
            Err(error) => format!("cannot be read: {error}"),
        };
        Err(DeviceError::new(
            ErrorKind::Driver,
            format!(
                "this ASCOM driver is a 32-bit library and needs the helper {}, which {problem}",
                program.display()
            ),
        ))
    }
}

/// Read the machine type from the header of a Windows program.
fn is_32_bit(program: &Path) -> io::Result<bool> {
    const I386: [u8; 6] = [b'P', b'E', 0, 0, 0x4c, 0x01];
    let mut file = File::open(program)?;
    let mut offset = [0; 4];
    let mut header = [0; 6];
    file.seek(SeekFrom::Start(0x3c))?;
    let read = file.read_exact(&mut offset).and_then(|()| {
        file.seek(SeekFrom::Start(u32::from_le_bytes(offset).into()))?;
        file.read_exact(&mut header)
    });
    match read {
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        read => read.map(|()| header == I386),
    }
}

struct Job {
    frame: Vec<u8>,
    request: Request,
    reply: Sender<io::Result<DeviceResult<Reply>>>,
}

/// One helper process with one driver object.
pub(crate) struct Remote {
    /// Closing this channel closes the input of the helper, which then ends.
    jobs: Option<Sender<Job>>,
    process: Option<Child>,
    helper: Helper,
    abandoned: Arc<AtomicBool>,
}

impl Remote {
    /// Start a helper process and wait for its hello.
    pub(crate) fn start(helper: &Helper, abandoned: Arc<AtomicBool>) -> DeviceResult<Self> {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut process = Command::new(&helper.program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|error| {
                DeviceError::new(
                    ErrorKind::Driver,
                    format!("starting {}: {error}", helper.program.display()),
                )
                .with_source(error)
            })?;
        let pipes = process.stdout.take().zip(process.stdin.take());
        let (reader, writer) = pipes.ok_or_else(|| {
            DeviceError::new(ErrorKind::Internal, "the ASCOM helper has no pipes")
        })?;
        Self::attach(reader, writer, Some(process), helper.clone(), abandoned)
    }

    fn attach(
        reader: impl Read + Send + 'static,
        writer: impl Write + Send + 'static,
        process: Option<Child>,
        helper: Helper,
        abandoned: Arc<AtomicBool>,
    ) -> DeviceResult<Self> {
        let (jobs, queue) = mpsc::channel();
        let (greet, hello) = mpsc::channel();
        let mut remote = Self {
            jobs: Some(jobs),
            process,
            helper,
            abandoned,
        };
        std::thread::Builder::new()
            .name("ferrosky-devhost-io".to_owned())
            .spawn(move || exchange(BufReader::new(reader), writer, &greet, &queue))?;
        let version = remote
            .wait(&hello, "its start", HELLO_TIMEOUT, true)?
            .map_err(|error| remote.lost(&error.to_string()))?;
        if version != wire::VERSION {
            remote.end();
            return Err(DeviceError::new(
                ErrorKind::Driver,
                format!(
                    "{} speaks protocol {version}, but this Ferrosky needs {}: install Ferrosky again",
                    remote.helper.program.display(),
                    wire::VERSION
                ),
            ));
        }
        Ok(remote)
    }

    /// Whether the helper ended or was given up. It does not come back.
    pub(crate) fn is_lost(&self) -> bool {
        self.jobs.is_none()
    }

    /// Run one request in the helper.
    pub(crate) fn call(&mut self, request: Request) -> DeviceResult<Reply> {
        let Some(jobs) = &self.jobs else {
            return Err(DeviceError::new(
                ErrorKind::Disconnected,
                "the helper process of the 32-bit ASCOM driver ended; connect the device again",
            ));
        };
        let (what, limit, may_abandon) = self.limits(&request);
        let (reply, answer) = mpsc::channel();
        let job = Job {
            frame: wire::encode_request(&request)?,
            request,
            reply,
        };
        // A closed channel shows as a missing answer.
        let _ = jobs.send(job);
        match self.wait(&answer, &what, limit, may_abandon)? {
            Ok(result) => result,
            Err(error) => Err(self.lost(&error.to_string())),
        }
    }

    /// What is asked, how long it may take, and whether it ends early when nobody waits.
    fn limits(&self, request: &Request) -> (String, Duration, bool) {
        let property = self.helper.property_timeout;
        let call = self.helper.call_timeout;
        match request {
            Request::Activate(prog_id) => (prog_id.clone(), call, true),
            Request::Release => ("Release".to_owned(), RELEASE_TIMEOUT, true),
            Request::Invoke { name, .. } if name == "SetupDialog" => {
                (name.to_string(), DIALOG_TIMEOUT, false)
            }
            Request::Invoke { name, flags, .. } if *flags == DISPATCH_PROPERTYGET => {
                (name.to_string(), property, true)
            }
            Request::Invoke { name, .. } => (name.to_string(), call, true),
            Request::Strings(name) => (name.to_string(), property, true),
            Request::TrackingRates => ("TrackingRates".to_owned(), property, true),
            Request::AxisRates(_) => ("AxisRates".to_owned(), property, true),
            Request::Image { .. } => ("ImageArray".to_owned(), call, true),
        }
    }

    /// Wait for the pipe thread while this apartment handles its window messages.
    fn wait<T>(
        &mut self,
        answer: &Receiver<T>,
        what: &str,
        limit: Duration,
        may_abandon: bool,
    ) -> DeviceResult<T> {
        let started = Instant::now();
        let mut abandoned = None;
        let mut exited = None;
        loop {
            match answer.recv_timeout(PUMP_INTERVAL) {
                Ok(answer) => return Ok(answer),
                Err(RecvTimeoutError::Disconnected) => return Err(self.lost("no answer")),
                Err(RecvTimeoutError::Timeout) => pump(),
            }
            // A program that the driver started may hold the pipe open after the helper ended.
            if self.has_exited() && exited.get_or_insert_with(Instant::now).elapsed() >= LAST_ANSWER
            {
                return Err(self.lost("no answer"));
            }
            let given_up = may_abandon
                && self.abandoned.load(Ordering::Acquire)
                && abandoned.get_or_insert_with(Instant::now).elapsed() >= ABANDONED_GRACE;
            if given_up || started.elapsed() >= limit {
                self.end();
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    format!(
                        "the 32-bit ASCOM driver did not answer {what} within {} s; its helper process was ended",
                        started.elapsed().as_secs()
                    ),
                ));
            }
        }
    }

    fn has_exited(&mut self) -> bool {
        self.process
            .as_mut()
            .is_some_and(|process| matches!(process.try_wait(), Ok(Some(_))))
    }

    /// End the helper after its connection failed, and say why.
    fn lost(&mut self, cause: &str) -> DeviceError {
        // The pipe closes shortly before the exit code is known.
        let status = self.wait_exit(LAST_ANSWER);
        self.end();
        let cause = status.map_or_else(|| cause.to_owned(), |status| status.to_string());
        DeviceError::new(
            ErrorKind::Disconnected,
            format!("the helper process of the 32-bit ASCOM driver ended ({cause})"),
        )
    }

    fn wait_exit(&mut self, limit: Duration) -> Option<std::process::ExitStatus> {
        let process = self.process.as_mut()?;
        let started = Instant::now();
        loop {
            match process.try_wait() {
                Ok(Some(status)) => return Some(status),
                Ok(None) if started.elapsed() < limit => {
                    std::thread::sleep(PUMP_INTERVAL);
                    pump();
                }
                _ => return None,
            }
        }
    }

    /// Give the helper up. This does not wait for it: a process inside a device driver of
    /// Windows can stay for a while.
    fn end(&mut self) {
        self.jobs = None;
        if let Some(mut process) = self.process.take() {
            let _ = process.kill();
        }
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        if !self.is_lost() {
            let _ = self.call(Request::Release);
            self.jobs = None;
            self.wait_exit(EXIT_TIMEOUT);
        }
        self.end();
    }
}

/// Own the pipes: pass the hello on, then one answer for each job.
fn exchange(
    mut reader: impl Read,
    mut writer: impl Write,
    greet: &Sender<io::Result<u16>>,
    queue: &Receiver<Job>,
) {
    if greet.send(wire::read_hello(&mut reader)).is_err() {
        return;
    }
    for job in queue {
        let result = writer
            .write_all(&job.frame)
            .and_then(|()| writer.flush())
            .and_then(|()| wire::read_reply(&mut reader, &job.request));
        let failed = result.is_err();
        if job.reply.send(result).is_err() || failed {
            return;
        }
    }
}

#[cfg(test)]
mod tests;
