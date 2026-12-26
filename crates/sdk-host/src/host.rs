// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Starts the helper of a vendor when it is needed.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use tokio::sync::Mutex;

use crate::link::{End, Lease, Link};

/// Pause before the next start after so many crashes in a row. The last one is shorter than the
/// minute in which a sequence tries to get a lost device back.
const PAUSES: [Duration; 5] = [
    Duration::ZERO,
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
    Duration::from_secs(40),
];
/// A helper that lived this long starts the count of crashes again.
const STABLE: Duration = Duration::from_mins(10);

/// Time limits of a helper.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Start of the process until it is ready; a virus scanner may look at the program first.
    pub start: Duration,
    /// Calls that only read or set a value.
    pub quick: Duration,
    /// Everything that may take a while: search, connect, download, moves. The time of an
    /// exposure is added.
    pub slow: Duration,
    /// How long a helper without an open device keeps running.
    pub idle: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            start: Duration::from_secs(30),
            quick: Duration::from_mins(1),
            slow: Duration::from_mins(3),
            idle: Duration::from_mins(1),
        }
    }
}

/// How the daemon starts helpers.
#[derive(Clone, Debug)]
pub struct Isolation {
    program: Option<PathBuf>,
    pub(crate) args: Vec<OsString>,
    pub(crate) instance: String,
    pub(crate) limits: Limits,
}

impl Isolation {
    /// Start this program with `args` and the name of the vendor. `instance` is the name of the
    /// daemon's instance.
    pub fn new<A: Into<OsString>>(instance: &str, args: impl IntoIterator<Item = A>) -> Self {
        Self {
            program: None,
            args: args.into_iter().map(Into::into).collect(),
            instance: instance.to_owned(),
            limits: Limits::default(),
        }
    }

    /// Use other time limits.
    #[must_use]
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Start another program.
    #[must_use]
    pub fn with_program(mut self, program: impl Into<PathBuf>) -> Self {
        self.program = Some(program.into());
        self
    }

    pub(crate) fn program(&self) -> io::Result<PathBuf> {
        if let Some(program) = &self.program {
            return Ok(program.clone());
        }
        let program = std::env::current_exe()?;
        // An update can replace the file while the daemon runs. This still starts the old one.
        if cfg!(target_os = "linux") && !program.exists() {
            return Ok(PathBuf::from("/proc/self/exe"));
        }
        Ok(program)
    }
}

#[derive(Default)]
struct State {
    link: Option<Arc<Link>>,
    crashes: usize,
    paused_until: Option<Instant>,
}

impl State {
    fn crashed(&mut self, at: Instant, lived: Duration) {
        if lived >= STABLE {
            self.crashes = 0;
        }
        self.crashes += 1;
        self.paused_until = Some(at + PAUSES[(self.crashes - 1).min(PAUSES.len() - 1)]);
    }
}

/// The helper of one vendor, running or not.
pub(crate) struct Host {
    vendor: String,
    library: serde_json::Value,
    config: Isolation,
    state: Mutex<State>,
}

impl Host {
    pub(crate) fn new(vendor: String, library: serde_json::Value, config: Isolation) -> Self {
        Self {
            vendor,
            library,
            config,
            state: Mutex::default(),
        }
    }

    pub(crate) fn limits(&self) -> &Limits {
        &self.config.limits
    }

    /// The running helper, started if necessary.
    pub(crate) async fn lease(self: &Arc<Self>) -> DeviceResult<Lease> {
        let host = self.clone();
        // A search that is given up must not stop a helper that just starts.
        tokio::spawn(async move { host.start().await })
            .await
            .map_err(|error| DeviceError::new(ErrorKind::Internal, error.to_string()))?
    }

    async fn start(&self) -> DeviceResult<Lease> {
        let mut state = self.state.lock().await;
        if let Some(link) = state.link.take() {
            match Lease::take(&link) {
                Ok(lease) => {
                    state.link = Some(link);
                    return Ok(lease);
                }
                Err(ended) if matches!(ended.how, End::Idle) => {}
                Err(ended) => state.crashed(ended.at, ended.lived),
            }
        }
        if let Some(pause) = state
            .paused_until
            .map(|until| until.saturating_duration_since(Instant::now()))
            .filter(|pause| !pause.is_zero())
        {
            let seconds = pause.as_secs() + 1;
            return Err(DeviceError::new(
                ErrorKind::Busy,
                format!(
                    "the {} library crashed repeatedly; it starts again in {seconds} s",
                    self.vendor
                ),
            )
            .with_reason("vendor-library-paused")
            .with_arg("library", &self.vendor)
            .with_arg("seconds", seconds.to_string()));
        }
        let started = Link::start(&self.config, &self.vendor, self.library.clone()).await;
        let link = started.inspect_err(|_| state.crashed(Instant::now(), Duration::ZERO))?;
        let lease = Lease::take(&link).map_err(|ended| ended.how.error(&self.vendor));
        state.link = Some(link);
        lease
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pause_grows_with_every_crash_and_starts_again_after_a_long_life() {
        let mut state = State::default();
        let now = Instant::now();
        let mut pause = |lived| {
            state.crashed(now, lived);
            state.paused_until.unwrap() - now
        };
        for expected in [0, 5, 10, 20, 40, 40] {
            assert_eq!(pause(Duration::from_secs(1)), Duration::from_secs(expected));
        }
        assert_eq!(pause(STABLE), Duration::ZERO);
        assert_eq!(pause(Duration::ZERO), Duration::from_secs(5));
    }
}
