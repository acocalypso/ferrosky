// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Present USB inventory from `SetupAPI`, with composite interface children excluded.

#![allow(
    unsafe_code,
    reason = "SetupAPI calls use initialized buffers and a scoped device info set"
)]

use std::{
    io,
    mem::size_of,
    ptr::{null, null_mut},
};

use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::{
        DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SETUP_DI_REGISTRY_PROPERTY, SP_DEVINFO_DATA,
        SPDRP_DEVICEDESC, SPDRP_FRIENDLYNAME, SPDRP_MFG, SetupDiDestroyDeviceInfoList,
        SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW,
        SetupDiGetDeviceRegistryPropertyW,
    },
    Foundation::{ERROR_NO_MORE_ITEMS, INVALID_HANDLE_VALUE},
};

use super::{UsbDevice, label};

struct DeviceSet(HDEVINFO);

impl Drop for DeviceSet {
    fn drop(&mut self) {
        // SAFETY: this is the single owner of the valid SetupAPI information set.
        unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

pub(crate) fn scan() -> io::Result<Vec<UsbDevice>> {
    let usb = [u16::from(b'U'), u16::from(b'S'), u16::from(b'B'), 0];
    // SAFETY: USB is NUL terminated; the optional class GUID and window are absent.
    let set = unsafe {
        SetupDiGetClassDevsW(
            null(),
            usb.as_ptr(),
            null_mut(),
            DIGCF_ALLCLASSES | DIGCF_PRESENT,
        )
    };
    if set == INVALID_HANDLE_VALUE as HDEVINFO {
        return Err(io::Error::last_os_error());
    }
    let set = DeviceSet(set);
    let mut devices = Vec::new();
    for index in 0.. {
        let mut data = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: the live set and sized output structure are valid for this call.
        if unsafe { SetupDiEnumDeviceInfo(set.0, index, &raw mut data) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_NO_MORE_ITEMS.cast_signed()) {
                break;
            }
            return Err(error);
        }
        if let Some(device) = read_device(&set, &data) {
            devices.push(device);
        }
    }
    Ok(devices)
}

fn read_device(set: &DeviceSet, data: &SP_DEVINFO_DATA) -> Option<UsbDevice> {
    let mut buffer = [0_u16; 512];
    // SAFETY: the buffer is writable and the size is the number of WCHARs in the buffer.
    if unsafe {
        SetupDiGetDeviceInstanceIdW(
            set.0,
            data,
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            null_mut(),
        )
    } == 0
    {
        return None;
    }
    let id = wide_label(&buffer)?.to_ascii_uppercase();
    let (vendor_id, product_id, serial_number) = identifiers(&id)?;
    Some(UsbDevice {
        id,
        vendor_id,
        product_id,
        manufacturer: property(set, data, SPDRP_MFG),
        product: property(set, data, SPDRP_FRIENDLYNAME)
            .or_else(|| property(set, data, SPDRP_DEVICEDESC)),
        serial_number,
    })
}

fn identifiers(id: &str) -> Option<(u16, u16, Option<String>)> {
    let (hardware, instance) = id.strip_prefix("USB\\VID_")?.split_once('\\')?;
    let (vendor, product) = hardware.split_once("&PID_")?;
    if vendor.len() != 4 || product.len() != 4 {
        return None;
    }
    Some((
        u16::from_str_radix(vendor, 16).ok()?,
        u16::from_str_radix(product, 16).ok()?,
        (!instance.contains('&')).then(|| label(instance)).flatten(),
    ))
}

fn property(
    set: &DeviceSet,
    data: &SP_DEVINFO_DATA,
    key: SETUP_DI_REGISTRY_PROPERTY,
) -> Option<String> {
    let mut buffer = [0_u16; 512];
    // SAFETY: SetupAPI writes at most the byte length of the initialized WCHAR buffer.
    (unsafe {
        SetupDiGetDeviceRegistryPropertyW(
            set.0,
            data,
            key,
            null_mut(),
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
            null_mut(),
        )
    } != 0)
        .then(|| wide_label(&buffer))
        .flatten()
}

fn wide_label(buffer: &[u16]) -> Option<String> {
    let end = buffer
        .iter()
        .position(|&item| item == 0)
        .unwrap_or(buffer.len());
    label(&String::from_utf16_lossy(&buffer[..end]))
}

#[cfg(test)]
mod tests {
    use super::identifiers;

    #[test]
    fn parents_have_identifiers_and_only_real_serial_numbers() {
        assert_eq!(
            identifiers(r"USB\VID_03C3&PID_1234\XYZ"),
            Some((0x03c3, 0x1234, Some("XYZ".into())))
        );
        assert_eq!(
            identifiers(r"USB\VID_03C3&PID_1234\1&A&0&2"),
            Some((0x03c3, 0x1234, None))
        );
        assert_eq!(identifiers(r"USB\VID_03C3&PID_1234&MI_00\XYZ"), None);
        assert_eq!(identifiers(r"USB\ROOT_HUB30\1&A&0&2"), None);
    }

    #[test]
    fn present_devices_can_be_enumerated_without_opening_a_driver() {
        let devices = crate::scan().unwrap();
        assert!(
            devices
                .iter()
                .all(|device| identifiers(&device.id).is_some())
        );
    }
}
