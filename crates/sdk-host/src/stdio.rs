// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The standard handles of the helper and its end.

#![allow(unsafe_code)] // Handles of the process and its end, confined to this module.

use std::fs::File;
use std::io;

/// Take the pipes away from the standard handles, so that nothing a vendor library reads or
/// prints there reaches the protocol. What it prints goes to the standard error, which the
/// daemon logs.
#[cfg(unix)]
pub(crate) fn private_pipes() -> io::Result<(File, File)> {
    use std::os::fd::AsFd;

    let reader = io::stdin().as_fd().try_clone_to_owned()?;
    let writer = io::stdout().as_fd().try_clone_to_owned()?;
    rustix::stdio::dup2_stdin(File::open("/dev/null")?)?;
    rustix::stdio::dup2_stdout(io::stderr())?;
    Ok((reader.into(), writer.into()))
}

#[cfg(windows)]
pub(crate) fn private_pipes() -> io::Result<(File, File)> {
    use std::os::windows::io::{AsHandle, AsRawHandle};
    use windows_sys::Win32::System::Console::{STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
    };

    // SAFETY: Only changes flags of this process. A library that crashes must end the process at
    // once instead of waiting behind a system dialog.
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
    let (stdin, stdout) = (io::stdin(), io::stdout());
    let reader = stdin.as_handle().try_clone_to_owned()?;
    let writer = stdout.as_handle().try_clone_to_owned()?;
    replace(STD_INPUT_HANDLE, stdin.as_raw_handle(), || {
        Ok(File::open("NUL")?.into())
    })?;
    replace(STD_OUTPUT_HANDLE, stdout.as_raw_handle(), || {
        io::stderr().as_handle().try_clone_to_owned()
    })?;
    Ok((reader.into(), writer.into()))
}

/// Put another handle in the place of a standard handle.
///
/// C runtimes that are already loaded keep the number of the old handle. Windows gives a closed
/// number out again, so a new handle usually gets it and serves them, too.
#[cfg(windows)]
fn replace(
    which: windows_sys::Win32::System::Console::STD_HANDLE,
    old: std::os::windows::io::RawHandle,
    new: impl Fn() -> io::Result<std::os::windows::io::OwnedHandle>,
) -> io::Result<()> {
    use std::os::windows::io::{AsRawHandle, IntoRawHandle};
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Console::SetStdHandle;

    // SAFETY: The handle was given to this process at its start, and no other thread uses it.
    if unsafe { CloseHandle(old) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut others = Vec::new();
    for _ in 0..64 {
        let handle = new()?;
        if handle.as_raw_handle() == old {
            // It stays open as the standard handle until the process ends.
            let _ = handle.into_raw_handle();
            return Ok(());
        }
        others.push(handle);
    }
    if let Some(handle) = others.pop() {
        // SAFETY: The handle is open and stays so until the process ends.
        if unsafe { SetStdHandle(which, handle.into_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// End the process at once. The regular exit first calls into every loaded library, which may
/// hang.
pub(crate) fn exit(code: u8) -> ! {
    #[cfg(unix)]
    // SAFETY: Ends this process only; nothing is left to clean up.
    unsafe {
        libc::_exit(code.into())
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        // SAFETY: Ends this process only; nothing is left to clean up.
        unsafe { TerminateProcess(GetCurrentProcess(), code.into()) };
        std::process::abort()
    }
}
