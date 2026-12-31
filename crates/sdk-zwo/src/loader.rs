// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Scoped native library ownership. The handle is kept on its device thread.

#![allow(unsafe_code)] // Dynamic library handles and platform loader calls are isolated here.

use std::ffi::{CStr, c_void};
use std::io;
use std::path::Path;
use std::ptr::NonNull;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};

/// One native SDK module loaded from a trusted installation directory.
///
/// Keep the library on its device thread for as long as any resolved entry point is in use.
pub struct Library(NonNull<c_void>);

impl Library {
    /// Loads an SDK library from an explicit absolute file path.
    pub fn load(path: &Path) -> DeviceResult<Self> {
        if !path.is_absolute() {
            return Err(DeviceError::invalid("native library path must be absolute"));
        }
        match std::fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => {
                return Err(DeviceError::not_supported(&format!(
                    "native SDK file {}",
                    path.display()
                )));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(DeviceError::not_supported(&format!(
                    "native SDK file {}",
                    path.display()
                ))
                .with_reason("device-driver-missing")
                .with_arg("driver", file_name(path))
                .with_arg("detail", format!("{} is missing", path.display()))
                .with_source(error));
            }
            Err(error) => return Err(DeviceError::from(error)),
        }
        platform::open(path).map(Self).map_err(|error| {
            DeviceError::new(
                ErrorKind::Driver,
                format!("could not load native SDK {}: {error}", path.display()),
            )
            .with_reason("device-driver-unusable")
            .with_arg("driver", file_name(path))
            .with_arg("detail", error.to_string())
            .with_source(error)
        })
    }

    /// Resolves a required symbol or reports that this SDK version is unavailable.
    ///
    /// The pointer is valid only while the library is owned. Calling it requires the exact ABI.
    pub fn require(&self, name: &CStr) -> DeviceResult<NonNull<c_void>> {
        self.symbol(name).ok_or_else(|| {
            DeviceError::not_supported(&format!("native SDK symbol {}", name.to_string_lossy()))
        })
    }

    /// Resolves a required native function with the caller's declared C ABI type.
    ///
    /// # Safety
    ///
    /// `T` must be the exact function-pointer type of the named export, including its calling
    /// convention and parameter layout. Keep this library loaded while using the function.
    pub unsafe fn resolve<T: Copy>(&self, name: &CStr) -> DeviceResult<T> {
        let address = self.require(name)?.as_ptr();
        if std::mem::size_of::<T>() != std::mem::size_of_val(&address) {
            return Err(DeviceError::invalid(
                "native function pointer has the wrong size",
            ));
        }
        // SAFETY: the caller guarantees the matching ABI and function-pointer type. The
        // size is checked above and this library still owns the resolved address.
        Ok(unsafe { std::mem::transmute_copy(&address) })
    }

    /// Resolves an optional symbol in the current library.
    #[must_use]
    pub fn symbol(&self, name: &CStr) -> Option<NonNull<c_void>> {
        platform::symbol(self.0, name)
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        platform::close(self.0);
    }
}

#[cfg(windows)]
mod platform {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
        LoadLibraryExW,
    };

    use super::{CStr, NonNull, Path, c_void, io};

    pub(super) fn open(path: &Path) -> io::Result<NonNull<c_void>> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "NUL in SDK path",
            ));
        }
        wide.push(0);
        // SAFETY: the path is absolute and NUL-terminated. Dependency search is limited to
        // the deliberate SDK directory and System32. The returned handle is owned.
        let handle = unsafe {
            LoadLibraryExW(
                wide.as_ptr(),
                null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        NonNull::new(handle).ok_or_else(io::Error::last_os_error)
    }

    pub(super) fn symbol(handle: NonNull<c_void>, name: &CStr) -> Option<NonNull<c_void>> {
        // SAFETY: Library owns this live handle and name is NUL-terminated.
        let address = unsafe { GetProcAddress(handle.as_ptr(), name.as_ptr().cast()) }?;
        NonNull::new(address as *mut c_void)
    }

    pub(super) fn close(handle: NonNull<c_void>) {
        // SAFETY: this is the single close for the reference acquired by LoadLibraryExW.
        unsafe { FreeLibrary(handle.as_ptr()) };
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod platform {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    use super::{CStr, NonNull, Path, c_void, io};

    /// System libraries that some vendor libraries use without naming them: ZWO's for the EAF and
    /// EFW need libudev, Astroasis' for the Oasis devices the C++ runtime and hidapi.
    #[cfg(target_os = "linux")]
    const UNNAMED: [&CStr; 5] = [
        c"libstdc++.so.6",
        c"libudev.so.1",
        c"libusb-1.0.so.0",
        c"libhidapi-hidraw.so.0",
        c"libhidapi-libusb.so.0",
    ];

    pub(super) fn open(path: &Path) -> io::Result<NonNull<c_void>> {
        let path = CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)?;
        let opened = open_named(&path);
        #[cfg(target_os = "linux")]
        if opened.is_err() {
            for library in UNNAMED {
                // SAFETY: a valid C string that only the system's own loader resolves. The
                // libraries stay loaded for the rest of the process, as their users expect.
                unsafe { libc::dlopen(library.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) };
            }
            return open_named(&path);
        }
        opened
    }

    fn open_named(path: &CStr) -> io::Result<NonNull<c_void>> {
        // SAFETY: path is a valid C string for the duration of the call. RTLD_LOCAL keeps
        // the vendor symbols from being used to resolve another library's symbols.
        let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        NonNull::new(handle).ok_or_else(|| {
            // SAFETY: dlerror returns either NULL or a C string for this thread, valid until
            // the next loader operation. The message is copied immediately.
            let error = unsafe { libc::dlerror() };
            let message = if error.is_null() {
                "dynamic loader did not return details".into()
            } else {
                // SAFETY: non-NULL result from dlerror, before any further loader call.
                unsafe { CStr::from_ptr(error) }
                    .to_string_lossy()
                    .into_owned()
            };
            io::Error::other(message)
        })
    }

    pub(super) fn symbol(handle: NonNull<c_void>, name: &CStr) -> Option<NonNull<c_void>> {
        // SAFETY: Library owns the live handle and name is a valid C string.
        NonNull::new(unsafe { libc::dlsym(handle.as_ptr(), name.as_ptr()) })
    }

    pub(super) fn close(handle: NonNull<c_void>) {
        // SAFETY: this is the single close for the reference acquired by dlopen.
        unsafe { libc::dlclose(handle.as_ptr()) };
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod platform {
    use super::{CStr, NonNull, Path, c_void, io};

    pub(super) fn open(_: &Path) -> io::Result<NonNull<c_void>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "ZWO SDK unsupported on this platform",
        ))
    }

    pub(super) fn symbol(_: NonNull<c_void>, _: &CStr) -> Option<NonNull<c_void>> {
        None
    }

    pub(super) fn close(_: NonNull<c_void>) {}
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}
