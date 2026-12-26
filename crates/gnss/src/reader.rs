// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Source description, events and the supervised reader thread.
//!
//! Reading is blocking (a serial port or a TCP socket), so [`GnssReader`] owns a dedicated OS
//! thread. It never runs on a tokio worker. The thread reconnects with a growing delay and only
//! stops when asked to.

use crate::fix::Fix;
use crate::serial::SerialOpener;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Where positions come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GnssSource {
    /// An NMEA 0183 receiver on a serial port. Without a port every serial port is searched, and
    /// without a baud rate the usual rates are tried (as NINA does).
    SerialNmea {
        /// Port name (`COM3`, `/dev/ttyACM0`); `None` searches all ports.
        port: Option<String>,
        /// Baud rate; `None` tries 9600, 4800, 2400, 19200, 38400, 57600 and 115200.
        baud: Option<u32>,
    },
    /// A gpsd daemon reached over TCP.
    GpsdTcp {
        /// Host name or address.
        host: String,
        /// TCP port (gpsd listens on 2947).
        port: u16,
    },
}

impl GnssSource {
    /// Short label for logs.
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::SerialNmea { port, baud } => format!(
                "NMEA serial {} at {}",
                port.as_deref().unwrap_or("(auto)"),
                baud.map_or_else(|| "(auto)".to_owned(), |b| b.to_string())
            ),
            Self::GpsdTcp { host, port } => format!("gpsd {host}:{port}"),
        }
    }
}

/// Why a source stopped delivering fixes.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GnssError {
    /// The gpsd host is empty or does not resolve.
    #[error("invalid gpsd host: {0}")]
    InvalidHost(String),
    /// The TCP connection or the serial port could not be opened.
    #[error("could not connect: {0}")]
    Connect(String),
    /// No NMEA receiver answered on any candidate port.
    #[error("no GNSS receiver found: {0}")]
    NotFound(String),
    /// The receiver is connected but delivers no usable fix.
    #[error("no fix: {0}")]
    NoFix(String),
    /// The link broke or the peer closed it.
    #[error("link lost: {0}")]
    Io(String),
    /// The reader was asked to stop. Never reported as an event.
    #[error("stopped")]
    Stopped,
}

impl GnssError {
    /// Stable kebab-case reason id.
    #[must_use]
    pub const fn reason(&self) -> &'static str {
        match self {
            Self::InvalidHost(_) => "gnss-host-invalid",
            Self::Connect(_) => "gnss-connect-failed",
            Self::NotFound(_) => "gnss-device-not-found",
            Self::NoFix(_) => "gnss-no-fix",
            Self::Io(_) => "gnss-link-lost",
            Self::Stopped => "gnss-stopped",
        }
    }

    /// The English detail without the category prefix.
    #[must_use]
    pub fn detail(&self) -> String {
        match self {
            Self::InvalidHost(d)
            | Self::Connect(d)
            | Self::NotFound(d)
            | Self::NoFix(d)
            | Self::Io(d) => d.clone(),
            Self::Stopped => String::new(),
        }
    }
}

/// What a reader reports.
#[derive(Clone, Debug)]
pub enum GnssEvent {
    /// The reader starts or restarts a connection attempt.
    Searching,
    /// The source is connected (a description of port and rate, or the gpsd address).
    Connected(String),
    /// A usable position.
    Fix(Fix),
    /// The source is alive but has no usable position yet.
    NoFix(String),
    /// The attempt failed; the reader retries after a delay.
    Error(GnssError),
}

/// Timing of the readers. The defaults follow NINA where it has a value.
#[derive(Clone, Debug)]
pub struct ReaderOptions {
    /// TCP connect timeout (NINA: 10 s).
    pub connect_timeout: Duration,
    /// Blocking read timeout; also how often the stop flag is polled.
    pub read_timeout: Duration,
    /// Without a GGA or GNS sentence for this long a serial receiver counts as having no fix
    /// (NINA: 4 s).
    pub sentence_wait: Duration,
    /// How long one port and baud combination is listened to while searching.
    pub probe_wait: Duration,
    /// Without any gpsd message for this long the connection counts as dead.
    pub gpsd_silence: Duration,
    /// First delay before a reconnect.
    pub retry_min: Duration,
    /// Longest delay before a reconnect.
    pub retry_max: Duration,
}

impl Default for ReaderOptions {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(10),
            read_timeout: Duration::from_millis(500),
            sentence_wait: Duration::from_secs(5),
            probe_wait: Duration::from_secs(3),
            gpsd_silence: Duration::from_secs(10),
            retry_min: Duration::from_secs(1),
            retry_max: Duration::from_secs(10),
        }
    }
}

/// Everything a reader needs from the outside world, so tests can replace it.
#[derive(Clone)]
pub struct ReaderEnv {
    /// Serial port access.
    pub opener: Arc<dyn SerialOpener>,
    /// Stamps `received_at` of fixes. The daemon passes its base (unadjusted) clock.
    pub now: Arc<dyn Fn() -> jiff::Timestamp + Send + Sync>,
    /// Timing.
    pub options: ReaderOptions,
}

impl ReaderEnv {
    /// Real serial ports, the system clock and default timing.
    #[must_use]
    pub fn system() -> Self {
        Self {
            opener: Arc::new(crate::serial::SystemSerial),
            now: Arc::new(jiff::Timestamp::now),
            options: ReaderOptions::default(),
        }
    }
}

/// The running attempt: environment, stop flag and the event sink.
pub(crate) struct Session<'a> {
    pub(crate) env: &'a ReaderEnv,
    pub(crate) stop: &'a AtomicBool,
    pub(crate) emit: &'a mut dyn FnMut(GnssEvent),
}

impl Session<'_> {
    pub(crate) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    /// `Err(Stopped)` once a stop was requested.
    pub(crate) fn check(&self) -> Result<(), GnssError> {
        if self.stopped() {
            Err(GnssError::Stopped)
        } else {
            Ok(())
        }
    }
}

/// Run one connection attempt of `source` until it fails or `stop` is set.
///
/// This blocks; call it from a dedicated thread. Returns the reason it ended, which is
/// [`GnssError::Stopped`] after a stop request.
pub fn run_once(
    source: &GnssSource,
    env: &ReaderEnv,
    stop: &AtomicBool,
    emit: &mut dyn FnMut(GnssEvent),
) -> GnssError {
    let mut session = Session { env, stop, emit };
    let result = match source {
        GnssSource::SerialNmea { port, baud } => {
            crate::serial::run(port.as_deref(), *baud, &mut session)
        }
        GnssSource::GpsdTcp { host, port } => crate::gpsd::run(host, *port, &mut session),
    };
    result.err().unwrap_or(GnssError::Stopped)
}

/// A supervised reader thread. Dropping it asks the thread to stop without waiting.
pub struct GnssReader {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl GnssReader {
    /// Start reading `source`. Events go to `sink` from the reader thread; none is delivered
    /// after [`GnssReader::signal_stop`].
    pub fn spawn(
        source: GnssSource,
        env: ReaderEnv,
        sink: Arc<dyn Fn(GnssEvent) + Send + Sync>,
    ) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name("gnss-reader".to_owned())
            .spawn(move || supervise(&source, &env, &flag, &*sink))?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }

    /// Ask the thread to stop. It notices within one read timeout.
    pub fn signal_stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    /// Stop and wait for the thread (up to about one read timeout).
    pub fn stop(mut self) {
        self.signal_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for GnssReader {
    fn drop(&mut self) {
        self.signal_stop();
    }
}

fn supervise(
    source: &GnssSource,
    env: &ReaderEnv,
    stop: &AtomicBool,
    sink: &(dyn Fn(GnssEvent) + Send + Sync),
) {
    let options = &env.options;
    let mut delay = options.retry_min;
    let deliver = |event: GnssEvent| {
        if !stop.load(Ordering::Acquire) {
            sink(event);
        }
    };
    while !stop.load(Ordering::Acquire) {
        deliver(GnssEvent::Searching);
        tracing::debug!(source = %source.label(), "GNSS attempt");
        let mut got_fix = false;
        let error = run_once(source, env, stop, &mut |event| {
            got_fix |= matches!(event, GnssEvent::Fix(_));
            deliver(event);
        });
        if matches!(error, GnssError::Stopped) {
            break;
        }
        tracing::debug!(%error, "GNSS attempt ended");
        deliver(GnssEvent::Error(error));
        if got_fix {
            delay = options.retry_min;
        }
        let until = Instant::now() + delay;
        while Instant::now() < until && !stop.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(20).min(delay));
        }
        delay = (delay * 2).min(options.retry_max);
    }
}
