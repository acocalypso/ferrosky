// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Adapter for Windows Service Control Manager lifecycle events.

#![cfg(windows)]
#![allow(unsafe_code, reason = "Windows service dispatcher and status FFI")]

use anyhow::Context as _;
use std::ffi::c_void;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::Foundation::{
    ERROR_CALL_NOT_IMPLEMENTED, ERROR_SERVICE_CANNOT_ACCEPT_CTRL, ERROR_SERVICE_SPECIFIC_ERROR,
    NO_ERROR,
};
use windows_sys::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
    SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STOP_PENDING, SERVICE_STOPPED,
    SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus, StartServiceCtrlDispatcherW,
};

const WAIT_HINT_MS: u32 = 15_000;
/// Interval of pending-state progress reports, well inside the wait hint.
const PROGRESS_INTERVAL: Duration = Duration::from_secs(3);

struct Dispatch {
    name: Vec<u16>,
    body: Box<dyn FnOnce(Lifecycle) -> anyhow::Result<()> + Send>,
    result: mpsc::SyncSender<anyhow::Result<()>>,
}

// Each ferroskyd process hosts one named service. SCM callbacks may arrive on different threads.
static RUNNING: Mutex<()> = Mutex::new(());
static DISPATCH: Mutex<Option<Dispatch>> = Mutex::new(None);
static ACTIVE: Mutex<Option<Arc<Control>>> = Mutex::new(None);

/// Handle used by the daemon to report listener readiness and observe a stop request.
#[derive(Clone)]
pub struct Lifecycle(Arc<Control>);

impl Lifecycle {
    /// Cancelled when SCM requests stop or machine shutdown.
    #[must_use]
    pub fn stop_token(&self) -> CancellationToken {
        self.0.stop.clone()
    }

    /// Tell SCM that the daemon's listener is ready.
    pub fn ready(&self) -> io::Result<()> {
        let mut phase = lock(&self.0.phase);
        if *phase == Phase::Starting {
            self.0.report(Phase::Running, true)?;
            *phase = Phase::Running;
        }
        Ok(())
    }
}

/// Run a single named service from a process started by Windows SCM.
pub fn run(
    name: &str,
    body: impl FnOnce(Lifecycle) -> anyhow::Result<()> + Send + 'static,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        !name.is_empty() && !name.contains('\0'),
        "invalid service name"
    );
    let _running = RUNNING
        .try_lock()
        .map_err(|_| anyhow::anyhow!("a service dispatcher is already running"))?;
    let mut name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let (result, receive) = mpsc::sync_channel(1);
    {
        *lock(&DISPATCH) = Some(Dispatch {
            name: name.clone(),
            body: Box::new(body),
            result,
        });
    }
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_mut_ptr(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: null_mut(),
            lpServiceProc: None,
        },
    ];
    // SAFETY: the terminated table and NUL-terminated name stay live for the blocking call.
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        let error = io::Error::last_os_error();
        drop(lock(&DISPATCH).take());
        return Err(error).context("connecting to Windows Service Control Manager");
    }
    drop(lock(&DISPATCH).take());
    receive
        .recv()
        .context("Windows SCM did not start the service")?
}

extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
    let Some(dispatch) = lock(&DISPATCH).take() else {
        return;
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        run_registered(&dispatch.name, dispatch.body)
    }))
    .unwrap_or_else(|_| Err(anyhow::anyhow!("the Windows service panicked")));
    let _ = dispatch.result.send(result);
}

fn run_registered(
    name: &[u16],
    body: impl FnOnce(Lifecycle) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    // SAFETY: name is NUL-terminated by run(), and the handler uses process-owned state.
    let handle = unsafe { RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(control), null()) };
    anyhow::ensure!(
        !handle.is_null(),
        "registering the Windows service handler: {}",
        io::Error::last_os_error()
    );
    let active = Arc::new(Control {
        // SCM returns an opaque handle. Store its address so the process-owned state is Send.
        handle: handle as usize,
        phase: Mutex::new(Phase::Starting),
        checkpoint: AtomicU32::new(0),
        stop: CancellationToken::new(),
    });
    let progress = Control::spawn_progress(&active);
    let result = catch_unwind(AssertUnwindSafe(|| {
        active
            .report(Phase::Starting, true)
            .context("reporting Windows service startup")?;
        *lock(&ACTIVE) = Some(Arc::clone(&active));
        body(Lifecycle(Arc::clone(&active)))
    }))
    .unwrap_or_else(|_| Err(anyhow::anyhow!("the Windows service panicked")));
    let stopped = active.finish(result.is_ok());
    if let Some(progress) = progress {
        let _ = progress.join();
    }
    drop(lock(&ACTIVE).take());
    result.and(stopped.context("reporting Windows service exit"))
}

extern "system" fn control(
    code: u32,
    _event_type: u32,
    _event: *mut c_void,
    _context: *mut c_void,
) -> u32 {
    catch_unwind(|| match code {
        SERVICE_CONTROL_INTERROGATE => NO_ERROR,
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            let active = lock(&ACTIVE).clone();
            if let Some(active) = active {
                active.request_stop();
                NO_ERROR
            } else {
                ERROR_SERVICE_CANNOT_ACCEPT_CTRL
            }
        }
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    })
    .unwrap_or(ERROR_SERVICE_CANNOT_ACCEPT_CTRL)
}

struct Control {
    handle: usize,
    phase: Mutex<Phase>,
    /// Pending-state checkpoint; SCM expects it to grow while a start or stop is in progress.
    checkpoint: AtomicU32,
    stop: CancellationToken,
}

impl Control {
    /// Report progress during start and stop until the service is running or stopped, so
    /// a slow start (device enumeration, large catalogues) is not mistaken for a hang.
    fn spawn_progress(control: &Arc<Self>) -> Option<std::thread::JoinHandle<()>> {
        let control = Arc::clone(control);
        std::thread::Builder::new()
            .name("scm-progress".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(PROGRESS_INTERVAL);
                    let phase = lock(&control.phase);
                    match *phase {
                        Phase::Starting | Phase::Stopping => {
                            let _ = control.report(*phase, true);
                        }
                        Phase::Running => {}
                        Phase::Stopped => return,
                    }
                }
            })
            .ok()
    }

    fn request_stop(&self) {
        {
            let mut phase = lock(&self.phase);
            if matches!(*phase, Phase::Starting | Phase::Running) {
                *phase = Phase::Stopping;
                let _ = self.report(*phase, true);
            }
        }
        self.stop.cancel();
    }

    fn finish(&self, success: bool) -> io::Result<()> {
        let mut phase = lock(&self.phase);
        *phase = Phase::Stopped;
        self.report(*phase, success)
    }

    fn report(&self, phase: Phase, success: bool) -> io::Result<()> {
        let checkpoint = if matches!(phase, Phase::Starting | Phase::Stopping) {
            self.checkpoint.fetch_add(1, Ordering::Relaxed) + 1
        } else {
            self.checkpoint.store(0, Ordering::Relaxed);
            0
        };
        let status = phase.status(success, checkpoint);
        // SAFETY: the handle came from RegisterServiceCtrlHandlerExW, and status is live.
        if unsafe { SetServiceStatus(self.handle as *mut c_void, &raw const status) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Starting,
    Running,
    Stopping,
    Stopped,
}

impl Phase {
    fn status(self, success: bool, checkpoint: u32) -> SERVICE_STATUS {
        let (state, accepts, checkpoint, hint) = match self {
            Self::Starting => (SERVICE_START_PENDING, 0, checkpoint.max(1), WAIT_HINT_MS),
            Self::Running => (
                SERVICE_RUNNING,
                SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
                0,
                0,
            ),
            Self::Stopping => (SERVICE_STOP_PENDING, 0, checkpoint.max(1), WAIT_HINT_MS),
            Self::Stopped => (SERVICE_STOPPED, 0, 0, 0),
        };
        SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: accepts,
            dwWin32ExitCode: if success {
                NO_ERROR
            } else {
                ERROR_SERVICE_SPECIFIC_ERROR
            },
            dwServiceSpecificExitCode: u32::from(!success),
            dwCheckPoint: checkpoint,
            dwWaitHint: hint,
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scm_controls_are_only_accepted_after_listener_readiness() {
        let running = Phase::Running.status(true, 7);
        assert_eq!(
            running.dwControlsAccepted,
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        );
        assert_eq!(running.dwCheckPoint, 0);
        for phase in [Phase::Starting, Phase::Stopping] {
            let status = phase.status(true, 0);
            assert_eq!(status.dwControlsAccepted, 0);
            assert!(status.dwCheckPoint > 0);
            assert!(status.dwWaitHint > 0);
            assert_eq!(phase.status(true, 5).dwCheckPoint, 5);
        }
        assert!(PROGRESS_INTERVAL.as_millis() < u128::from(WAIT_HINT_MS) / 2);
        let failed = Phase::Stopped.status(false, 3);
        assert_eq!(failed.dwCheckPoint, 0);
        assert_eq!(failed.dwControlsAccepted, 0);
        assert_eq!(failed.dwWin32ExitCode, ERROR_SERVICE_SPECIFIC_ERROR);
        assert_eq!(failed.dwServiceSpecificExitCode, 1);
    }
}
