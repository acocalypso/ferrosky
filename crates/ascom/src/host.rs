// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The helper's side: one driver object for the daemon at the other end of the pipes.

#![allow(unsafe_code)] // Process handles and the end of the process, confined to this module.

use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::os::windows::io::{AsHandle, AsRawHandle, IntoRawHandle};
use std::sync::mpsc;
use std::time::Duration;

use ferrosky_core::error::DeviceResult;
use ferrosky_core::frame::FramePool;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Console::{
    STD_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};
use windows::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
};
use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};

use crate::ComDevice;
use crate::remote::wire;

/// How long a driver may take to be released after the daemon is gone.
const RELEASE_GRACE: Duration = Duration::from_secs(5);

/// Serve one driver on the standard input and output, and end the process with them.
///
/// This is the whole work of `ferrosky-devhost`. Call it first in `main`, before other threads
/// exist.
pub fn serve() {
    // SAFETY: Only changes flags of this process. A driver that crashes must end the process
    // at once instead of waiting behind a system dialog.
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
    let served = private_pipes().and_then(|(reader, writer)| {
        let device = ComDevice::deferred().map_err(io::Error::other)?;
        run(BufReader::new(reader), writer, device)
    });
    // SAFETY: Ends this process only. The driver is released, or it hangs. The regular exit
    // would first call into every loaded vendor library, which may hang as well.
    let _ = unsafe { TerminateProcess(GetCurrentProcess(), u32::from(served.is_err())) };
}

/// Answer requests until the input closes or breaks.
pub(crate) fn run(
    mut reader: impl Read,
    mut writer: impl Write + Send + 'static,
    device: ComDevice,
) -> io::Result<()> {
    wire::write_hello(&mut writer, wire::VERSION)?;
    let pool = FramePool::new(1);
    let (requests, queue) = mpsc::channel();
    let (finish, finished) = mpsc::channel();
    // The driver works beside this thread, so the end of the daemon is seen during a call.
    std::thread::Builder::new()
        .name("ferrosky-devhost-calls".to_owned())
        .spawn(move || {
            for request in queue {
                let reply: DeviceResult<_> = futures::executor::block_on(device.request(request));
                if wire::write_reply(&mut writer, &reply).is_err() {
                    break;
                }
            }
            let _ = finish.send(futures::executor::block_on(
                device.request(wire::Request::Release),
            ));
        })?;
    while let Ok(request) = wire::read_request(&mut reader, &pool) {
        if requests.send(request).is_err() {
            break;
        }
    }
    drop(requests);
    let _ = finished.recv_timeout(RELEASE_GRACE);
    Ok(())
}

/// Take the pipes away from the standard handles, so that nothing a driver reads or prints
/// there reaches the protocol, and no program it starts inherits them.
fn private_pipes() -> io::Result<(File, File)> {
    let (stdin, stdout) = (io::stdin(), io::stdout());
    let reader = stdin.as_handle().try_clone_to_owned()?;
    let writer = stdout.as_handle().try_clone_to_owned()?;
    silence(STD_INPUT_HANDLE, HANDLE(stdin.as_raw_handle()))?;
    silence(STD_OUTPUT_HANDLE, HANDLE(stdout.as_raw_handle()))?;
    Ok((reader.into(), writer.into()))
}

/// Put the null device in the place of a standard handle.
///
/// C runtimes that are already loaded keep the number of the old handle. Windows gives a
/// closed number out again, so the null device usually gets it and serves them, too.
fn silence(which: STD_HANDLE, old: HANDLE) -> io::Result<()> {
    // SAFETY: The handle was given to this process at its start, and no other thread uses it.
    unsafe { CloseHandle(old) }?;
    let mut others = Vec::new();
    for _ in 0..64 {
        let null = File::options().read(true).write(true).open("NUL")?;
        if null.as_raw_handle() == old.0 {
            // It stays open as the standard handle until the process ends.
            let _ = null.into_raw_handle();
            return Ok(());
        }
        others.push(null);
    }
    if let Some(null) = others.pop() {
        // SAFETY: The handle is open and stays so until the process ends.
        unsafe { SetStdHandle(which, HANDLE(null.into_raw_handle())) }?;
    }
    Ok(())
}
