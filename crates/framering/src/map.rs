// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Named shared memory of the operating system.

pub(crate) use sys::{Region, remove, remove_with_prefix};

#[cfg(unix)]
mod sys {
    use crate::as_words;
    use memmap2::{MmapOptions, MmapRaw};
    use std::ffi::CString;
    use std::fs::File;
    use std::io;
    use std::os::fd::FromRawFd;
    use std::sync::atomic::AtomicU64;

    /// A mapped region.
    pub(crate) struct Region(MmapRaw);

    impl Region {
        pub(crate) fn create(name: &str, size: usize) -> io::Result<Self> {
            // A crashed daemon can have left a region with this name.
            remove(name);
            let file = open(name, libc::O_CREAT | libc::O_EXCL | libc::O_RDWR)?;
            let mapped = (|| {
                reserve(&file, size)?;
                MmapOptions::new().len(size).map_raw(&file)
            })();
            if mapped.is_err() {
                remove(name);
            }
            mapped.map(Self)
        }

        pub(crate) fn open(name: &str) -> io::Result<Self> {
            let file = open(name, libc::O_RDONLY)?;
            let size = usize::try_from(file.metadata()?.len()).map_err(io::Error::other)?;
            if size == 0 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "empty region"));
            }
            MmapOptions::new()
                .len(size)
                .map_raw_read_only(&file)
                .map(Self)
        }

        pub(crate) fn words(&self) -> &[AtomicU64] {
            as_words(self.0.as_ptr(), self.0.len())
        }
    }

    /// Set the size. On Linux the memory is reserved as well: writing to a page that the system
    /// cannot provide would end the daemon.
    fn reserve(file: &File, size: usize) -> io::Result<()> {
        file.set_len(size as u64)?;
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            let size = libc::off_t::try_from(size).map_err(io::Error::other)?;
            // SAFETY: the descriptor belongs to `file`, which is open.
            let code = unsafe { libc::posix_fallocate(file.as_raw_fd(), 0, size) };
            if code != 0 {
                return Err(io::Error::from_raw_os_error(code));
            }
        }
        Ok(())
    }

    fn path(name: &str) -> io::Result<CString> {
        CString::new(format!("/{name}")).map_err(io::Error::other)
    }

    fn open(name: &str, flags: libc::c_int) -> io::Result<File> {
        let path = path(name)?;
        let mode: libc::c_uint = 0o600;
        // SAFETY: `path` is a C string that lives through the call.
        let descriptor = unsafe { libc::shm_open(path.as_ptr(), flags | libc::O_CLOEXEC, mode) };
        if descriptor < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the descriptor is new and has no other owner.
        Ok(unsafe { File::from_raw_fd(descriptor) })
    }

    pub(crate) fn remove(name: &str) {
        if let Ok(path) = path(name) {
            // SAFETY: `path` is a C string that lives through the call.
            unsafe { libc::shm_unlink(path.as_ptr()) };
        }
    }

    pub(crate) fn remove_with_prefix(prefix: &str) {
        #[cfg(target_os = "linux")]
        for entry in std::fs::read_dir("/dev/shm")
            .into_iter()
            .flatten()
            .flatten()
        {
            if let Some(name) = entry.file_name().to_str()
                && name.starts_with(prefix)
            {
                remove(name);
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = prefix;
    }
}

#[cfg(windows)]
mod sys {
    use crate::as_words;
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::null;
    use std::sync::atomic::AtomicU64;
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_BASIC_INFORMATION,
        MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW, PAGE_READWRITE,
        UnmapViewOfFile, VirtualQuery,
    };

    /// A mapped region.
    pub(crate) struct Region {
        start: *const u8,
        size: usize,
        /// The name exists as long as a handle is open.
        _mapping: OwnedHandle,
    }

    // SAFETY: the view belongs to the process, not to a thread, and is only used through atomics.
    unsafe impl Send for Region {}
    // SAFETY: as above.
    unsafe impl Sync for Region {}

    impl Region {
        pub(crate) fn create(name: &str, size: usize) -> io::Result<Self> {
            let name = wide(name);
            #[allow(
                clippy::cast_possible_truncation,
                reason = "the two halves of the size"
            )]
            let (high, low) = ((size as u64 >> 32) as u32, size as u32);
            // SAFETY: `name` is a zero-terminated string that lives through the call.
            let handle = unsafe {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    null(),
                    PAGE_READWRITE,
                    high,
                    low,
                    name.as_ptr(),
                )
            };
            let error = io::Error::last_os_error();
            if handle.is_null() {
                return Err(error);
            }
            // SAFETY: the handle is new and has no other owner.
            let mapping = unsafe { OwnedHandle::from_raw_handle(handle) };
            if error.raw_os_error() == Some(ERROR_ALREADY_EXISTS.cast_signed()) {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists));
            }
            Self::map(mapping, FILE_MAP_READ | FILE_MAP_WRITE, Some(size))
        }

        pub(crate) fn open(name: &str) -> io::Result<Self> {
            let name = wide(name);
            // SAFETY: `name` is a zero-terminated string that lives through the call.
            let handle = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: the handle is new and has no other owner.
            let mapping = unsafe { OwnedHandle::from_raw_handle(handle) };
            Self::map(mapping, FILE_MAP_READ, None)
        }

        fn map(mapping: OwnedHandle, access: u32, size: Option<usize>) -> io::Result<Self> {
            // SAFETY: the handle is an open file mapping; size 0 maps all of it.
            let view = unsafe { MapViewOfFile(mapping.as_raw_handle(), access, 0, 0, 0) };
            if view.Value.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut region = Self {
                start: view.Value.cast(),
                size: 0,
                _mapping: mapping,
            };
            region.size = match size {
                Some(size) => size,
                None => region.view_size()?,
            };
            Ok(region)
        }

        fn view_size(&self) -> io::Result<usize> {
            let mut info = MEMORY_BASIC_INFORMATION::default();
            // SAFETY: `info` is as large as its size says.
            let written = unsafe {
                VirtualQuery(
                    self.start.cast(),
                    &raw mut info,
                    size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            if written == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(info.RegionSize)
        }

        pub(crate) fn words(&self) -> &[AtomicU64] {
            as_words(self.start, self.size)
        }
    }

    impl Drop for Region {
        fn drop(&mut self) {
            let view = MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.start.cast_mut().cast(),
            };
            // SAFETY: the view was mapped by `map` and no reference to it is left.
            unsafe { UnmapViewOfFile(view) };
        }
    }

    /// The name in the session of this process, with a zero at the end.
    fn wide(name: &str) -> Vec<u16> {
        format!("Local\\{name}\0").encode_utf16().collect()
    }

    /// Windows removes a region with its last handle.
    pub(crate) fn remove(_name: &str) {}

    pub(crate) fn remove_with_prefix(_prefix: &str) {}
}
