// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! libudev enumeration of USB devices and their sysfs attributes.

use std::{fs, io, path::Path};

use super::{UsbDevice, label};

pub(crate) fn scan() -> io::Result<Vec<UsbDevice>> {
    let paths = if let Some(paths) = udev::paths() {
        paths
    } else {
        // Minimal Linux installations may have sysfs but no libudev.
        fs::read_dir("/sys/bus/usb/devices")?
            .filter_map(|entry| Some(entry.ok()?.path()))
            .collect()
    };
    Ok(paths.iter().filter_map(|path| read_device(path)).collect())
}

fn read_device(path: &Path) -> Option<UsbDevice> {
    let field = |name| label(&fs::read_to_string(path.join(name)).ok()?);
    Some(UsbDevice {
        id: path.file_name()?.to_str()?.to_owned(),
        vendor_id: u16::from_str_radix(&field("idVendor")?, 16).ok()?,
        product_id: u16::from_str_radix(&field("idProduct")?, 16).ok()?,
        manufacturer: field("manufacturer"),
        product: field("product"),
        serial_number: field("serial"),
    })
}

mod udev {
    //! The soname is inspected at runtime so minimal Linux installs keep the sysfs fallback.

    #![allow(unsafe_code, reason = "isolated libudev enumeration and owned handles")]

    use std::{
        ffi::{CStr, OsStr, c_char, c_int, c_void},
        os::unix::ffi::OsStrExt as _,
        path::PathBuf,
        ptr::NonNull,
    };

    type Object = *mut c_void;
    type DropObject = unsafe extern "C" fn(Object) -> Object;

    struct Owned {
        object: NonNull<c_void>,
        release: DropObject,
    }

    impl Owned {
        fn new(object: Object, release: DropObject) -> Option<Self> {
            Some(Self {
                object: NonNull::new(object)?,
                release,
            })
        }

        fn as_ptr(&self) -> Object {
            self.object.as_ptr()
        }
    }

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: the corresponding libudev constructor granted one owned reference.
            unsafe { (self.release)(self.as_ptr()) };
        }
    }

    pub(super) fn paths() -> Option<Vec<PathBuf>> {
        type NewContext = unsafe extern "C" fn() -> Object;
        type Next = unsafe extern "C" fn(Object) -> Object;
        type AddMatch = unsafe extern "C" fn(Object, *const c_char) -> c_int;
        type Scan = unsafe extern "C" fn(Object) -> c_int;
        type Name = unsafe extern "C" fn(Object) -> *const c_char;

        // SAFETY: use the platform libudev soname and its stable public ABI. The library
        // stays loaded after all function calls and through the final owned handle drop.
        unsafe {
            let lib = libloading::Library::new("libudev.so.1").ok()?;
            let new = lib
                .get::<NewContext>(c"udev_new".to_bytes_with_nul())
                .ok()?;
            let release = lib
                .get::<DropObject>(c"udev_unref".to_bytes_with_nul())
                .ok()?;
            let enumerate = lib
                .get::<Next>(c"udev_enumerate_new".to_bytes_with_nul())
                .ok()?;
            let enum_release = lib
                .get::<DropObject>(c"udev_enumerate_unref".to_bytes_with_nul())
                .ok()?;
            let subsystem = lib
                .get::<AddMatch>(c"udev_enumerate_add_match_subsystem".to_bytes_with_nul())
                .ok()?;
            let scan = lib
                .get::<Scan>(c"udev_enumerate_scan_devices".to_bytes_with_nul())
                .ok()?;
            let first = lib
                .get::<Next>(c"udev_enumerate_get_list_entry".to_bytes_with_nul())
                .ok()?;
            let next = lib
                .get::<Next>(c"udev_list_entry_get_next".to_bytes_with_nul())
                .ok()?;
            let name = lib
                .get::<Name>(c"udev_list_entry_get_name".to_bytes_with_nul())
                .ok()?;
            let context = Owned::new(new(), *release)?;
            let enumeration = Owned::new(enumerate(context.as_ptr()), *enum_release)?;
            if subsystem(enumeration.as_ptr(), c"usb".as_ptr()) < 0
                || scan(enumeration.as_ptr()) < 0
            {
                return None;
            }
            let mut paths = Vec::new();
            let mut entry = first(enumeration.as_ptr());
            while !entry.is_null() {
                let path = name(entry);
                if !path.is_null() {
                    let bytes = CStr::from_ptr(path).to_bytes();
                    paths.push(PathBuf::from(OsStr::from_bytes(bytes)));
                }
                entry = next(entry);
            }
            Some(paths)
        }
    }
}
