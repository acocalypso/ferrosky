// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Present USB devices from the `IOKit` service registry.

#![allow(
    unsafe_code,
    reason = "IOKit lookup and scoped ownership of registry and property handles"
)]

use std::{io, ptr::null};

use core_foundation::{
    base::{CFType, TCFType},
    number::CFNumber,
    string::CFString,
};
use io_kit_sys::{
    IOIteratorNext, IOObjectRelease, IORegistryEntryCreateCFProperty,
    IORegistryEntryGetRegistryEntryID, IOServiceGetMatchingServices, IOServiceMatching,
    kIOMasterPortDefault, types::io_object_t,
};

use super::{UsbDevice, label};

struct Owned(io_object_t);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: each successful constructor or iteration gives us one owned object.
        unsafe { IOObjectRelease(self.0) };
    }
}

pub(crate) fn scan() -> io::Result<Vec<UsbDevice>> {
    // SAFETY: the class name is static and NUL terminated.
    let matches = unsafe { IOServiceMatching(c"IOUSBHostDevice".as_ptr()) };
    if matches.is_null() {
        return Err(io::Error::other(
            "could not create the IOKit USB matching dictionary",
        ));
    }
    let mut iterator = 0;
    // SAFETY: the dictionary is transferred to IOKit and iterator is a valid output.
    let status =
        unsafe { IOServiceGetMatchingServices(kIOMasterPortDefault, matches, &raw mut iterator) };
    if status != 0 {
        return Err(io::Error::other(format!(
            "IOKit USB enumeration returned {status}"
        )));
    }
    let iterator = Owned(iterator);
    let mut devices = Vec::new();
    loop {
        // SAFETY: the iterator is alive and the returned entry comes with one owned reference.
        let entry = unsafe { IOIteratorNext(iterator.0) };
        if entry == 0 {
            break;
        }
        let entry = Owned(entry);
        if let Some(device) = read_device(&entry) {
            devices.push(device);
        }
    }
    Ok(devices)
}

fn read_device(entry: &Owned) -> Option<UsbDevice> {
    let mut id = 0;
    // SAFETY: both the registry entry and output storage are live.
    if unsafe { IORegistryEntryGetRegistryEntryID(entry.0, &raw mut id) } != 0 {
        return None;
    }
    let number = |name| {
        u16::try_from(
            property(entry, name)?
                .downcast_into::<CFNumber>()?
                .to_i64()?,
        )
        .ok()
    };
    let string = |name| {
        label(
            &property(entry, name)?
                .downcast_into::<CFString>()?
                .to_string(),
        )
    };
    Some(UsbDevice {
        id: format!("{id:016x}"),
        vendor_id: number("idVendor")?,
        product_id: number("idProduct")?,
        manufacturer: string("USB Vendor Name"),
        product: string("USB Product Name"),
        serial_number: string("USB Serial Number"),
    })
}

fn property(entry: &Owned, name: &str) -> Option<CFType> {
    let key = CFString::new(name);
    // SAFETY: the name and entry are valid; null selects the default allocator.
    let value =
        unsafe { IORegistryEntryCreateCFProperty(entry.0, key.as_concrete_TypeRef(), null(), 0) };
    // SAFETY: a successful Create function returns an owned reference.
    (!value.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(value) })
}
