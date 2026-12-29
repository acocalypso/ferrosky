// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/ASISDK/ASIEAF.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/ASISDK/EFWdll.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/ASISDK/ASIEAF.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/ASISDK/EFWdll.cs

//! Validated bindings to the ZWO EAF and EFW SDK entry points used by Ferrosky.

#![allow(unsafe_code)] // All vendor function-pointer casts and calls are isolated here.

use std::ffi::{CStr, c_float, c_int, c_void};
use std::path::Path;
use std::sync::Mutex;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::kind::DeviceKind;

use crate::loader::Library;

static EAF_CALLS: Mutex<()> = Mutex::new(());
static EFW_CALLS: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Family {
    Eaf,
    Efw,
}

impl Family {
    pub(crate) const fn for_kind(kind: DeviceKind) -> Option<Self> {
        match kind {
            DeviceKind::Focuser => Some(Self::Eaf),
            DeviceKind::FilterWheel => Some(Self::Efw),
            _ => None,
        }
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Eaf => "ZWO EAF",
            Self::Efw => "ZWO EFW",
        }
    }

    pub(crate) const fn id_prefix(self) -> &'static str {
        match self {
            Self::Eaf => "zwo:eaf:",
            Self::Efw => "zwo:efw:",
        }
    }

    pub(crate) fn filename(self) -> DeviceResult<&'static str> {
        if cfg!(windows) {
            Ok(match self {
                Self::Eaf => "EAF_focuser.dll",
                Self::Efw => "EFW_filter.dll",
            })
        } else if cfg!(target_os = "linux") {
            Ok(match self {
                Self::Eaf => "libEAFFocuser.so",
                Self::Efw => "libEFWFilter.so",
            })
        } else if cfg!(target_os = "macos") {
            Ok(match self {
                Self::Eaf => "libEAFFocuser.dylib",
                Self::Efw => "libEFWFilter.dylib",
            })
        } else {
            Err(DeviceError::not_supported(
                "ZWO native SDK on this platform",
            ))
        }
    }

    fn mutex(self) -> &'static Mutex<()> {
        match self {
            Self::Eaf => &EAF_CALLS,
            Self::Efw => &EFW_CALLS,
        }
    }
}

#[repr(C)]
pub(crate) struct Info {
    id: c_int,
    name: [u8; 64],
    pub(crate) limit: c_int,
}

const _: () = assert!(std::mem::size_of::<Info>() == 72 && std::mem::offset_of!(Info, limit) == 68);

impl Info {
    pub(crate) fn name(&self) -> String {
        let end = self
            .name
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(self.name.len());
        String::from_utf8_lossy(&self.name[..end]).trim().to_owned()
    }
}

type Count = unsafe extern "C" fn() -> c_int;
type Value = unsafe extern "C" fn(c_int, *mut c_int) -> c_int;
type Device = unsafe extern "C" fn(c_int) -> c_int;
type Properties = unsafe extern "C" fn(c_int, *mut Info) -> c_int;
type Move = unsafe extern "C" fn(c_int, c_int) -> c_int;
type Moving = unsafe extern "C" fn(c_int, *mut c_void, *mut c_void) -> c_int;
type Serial = unsafe extern "C" fn(c_int, *mut [u8; 64]) -> c_int;
type Temperature = unsafe extern "C" fn(c_int, *mut c_float) -> c_int;

struct CommonFns {
    count: Count,
    get_id: Value,
    open: Device,
    close: Device,
    properties: Properties,
    position: Value,
    move_to: Move,
    /// Missing in old libraries.
    serial: Option<Serial>,
}

struct EafFns {
    moving: Moving,
    stop: Device,
    max_steps: Value,
    temperature: Option<Temperature>,
}

pub(crate) struct Sdk {
    family: Family,
    _library: Option<Library>,
    common: CommonFns,
    focuser: Option<EafFns>,
}

// SAFETY: each call site supplies the specific C ABI type of the named ZWO export.
// These functions may be called only while the returned pointer's Library is owned.
macro_rules! require {
    ($library:ident, $name:expr, $ty:ty) => {{ unsafe { $library.resolve::<$ty>($name)? } }};
}

impl Sdk {
    pub(crate) fn load(directory: &Path, family: Family) -> DeviceResult<Self> {
        let file = family.filename()?;
        let path = ferrosky_core::library::installed(directory, file)
            .unwrap_or_else(|| directory.join(file));
        let library = Library::load(&path)?;
        let serial = library.symbol(match family {
            Family::Eaf => c"EAFGetSerialNumber",
            Family::Efw => c"EFWGetSerialNumber",
        });
        // SAFETY: both exports take an ID and a pointer to eight writable bytes.
        let serial = serial
            .map(|address| unsafe { std::mem::transmute::<*mut c_void, Serial>(address.as_ptr()) });
        let common = match family {
            Family::Eaf => CommonFns {
                count: require!(library, c"EAFGetNum", Count),
                get_id: require!(library, c"EAFGetID", Value),
                open: require!(library, c"EAFOpen", Device),
                close: require!(library, c"EAFClose", Device),
                properties: require!(library, c"EAFGetProperty", Properties),
                position: require!(library, c"EAFGetPosition", Value),
                move_to: require!(library, c"EAFMove", Move),
                serial,
            },
            Family::Efw => CommonFns {
                count: require!(library, c"EFWGetNum", Count),
                get_id: require!(library, c"EFWGetID", Value),
                open: require!(library, c"EFWOpen", Device),
                close: require!(library, c"EFWClose", Device),
                properties: require!(library, c"EFWGetProperty", Properties),
                position: require!(library, c"EFWGetPosition", Value),
                move_to: require!(library, c"EFWSetPosition", Move),
                serial,
            },
        };
        let focuser = if family == Family::Eaf {
            Some(EafFns {
                moving: require!(library, c"EAFIsMoving", Moving),
                stop: require!(library, c"EAFStop", Device),
                max_steps: require!(library, c"EAFGetMaxStep", Value),
                temperature: library.symbol(c"EAFGetTemp").map(|address| {
                    // SAFETY: the resolved EAFGetTemp export takes an ID and float out pointer.
                    unsafe { std::mem::transmute::<*mut c_void, Temperature>(address.as_ptr()) }
                }),
            })
        } else {
            None
        };
        Ok(Self {
            family,
            _library: Some(library),
            common,
            focuser,
        })
    }

    pub(crate) const fn family(&self) -> Family {
        self.family
    }

    pub(crate) fn count(&self) -> DeviceResult<c_int> {
        self.locked(|| {
            // SAFETY: no parameters. The function belongs to the owned library.
            let count = unsafe { (self.common.count)() };
            if !(0..=1024).contains(&count) {
                return Err(DeviceError::new(
                    ErrorKind::Driver,
                    format!(
                        "{} SDK returned an invalid device count ({count})",
                        self.family.name()
                    ),
                ));
            }
            Ok(count)
        })
    }

    pub(crate) fn id(&self, index: c_int) -> DeviceResult<c_int> {
        let id = self.read_value(c"GetID", self.common.get_id, index)?;
        if id < 0 {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                "ZWO SDK returned a negative device ID",
            ));
        }
        Ok(id)
    }

    pub(crate) fn open(&self, id: c_int) -> DeviceResult<()> {
        self.device_call(c"Open", self.common.open, id)
    }

    pub(crate) fn close(&self, id: c_int) -> DeviceResult<()> {
        self.device_call(c"Close", self.common.close, id)
    }

    pub(crate) fn properties(&self, id: c_int) -> DeviceResult<Info> {
        self.locked(|| {
            let mut info = Info {
                id: -1,
                name: [0; 64],
                limit: 0,
            };
            // SAFETY: info is initialized writable storage matching the vendor's C struct.
            let code = unsafe { (self.common.properties)(id, &raw mut info) };
            check_code(self.family, c"GetProperty", code)?;
            if info.id != id {
                return Err(DeviceError::new(
                    ErrorKind::Driver,
                    "ZWO SDK returned another device's properties",
                ));
            }
            Ok(info)
        })
    }

    /// The serial number of an open device; `None` if it has none.
    pub(crate) fn serial(&self, id: c_int) -> DeviceResult<Option<String>> {
        let Some(read) = self.common.serial else {
            return Ok(None);
        };
        self.locked(|| {
            let mut bytes = [0; 64];
            // SAFETY: the buffer is larger than the eight bytes the SDK writes.
            let code = unsafe { read(id, &raw mut bytes) };
            let serial = bytes
                .first_chunk()
                .map_or(0, |bytes| u64::from_be_bytes(*bytes));
            Ok((code == 0 && serial != 0).then(|| format!("{serial:016x}")))
        })
    }

    pub(crate) fn position(&self, id: c_int) -> DeviceResult<c_int> {
        self.read_value(c"GetPosition", self.common.position, id)
    }

    pub(crate) fn move_to(&self, id: c_int, target: c_int) -> DeviceResult<()> {
        self.locked(|| {
            // SAFETY: two C integers passed by value using the documented ABI.
            let code = unsafe { (self.common.move_to)(id, target) };
            check_code(self.family, c"SetPosition", code)
        })
    }

    pub(crate) fn moving(&self, id: c_int) -> DeviceResult<bool> {
        let functions = self.focuser()?;
        self.locked(|| {
            let mut motor = 0_u32;
            let mut manual = 0_u32;
            // SAFETY: the SDK writes native boolean values through these pointers. Each slot
            // is aligned and large enough for both a C bool and a Windows 32-bit BOOL.
            let code = unsafe {
                (functions.moving)(id, (&raw mut motor).cast(), (&raw mut manual).cast())
            };
            check_code(self.family, c"IsMoving", code)?;
            Ok(motor != 0 || manual != 0)
        })
    }

    pub(crate) fn stop(&self, id: c_int) -> DeviceResult<()> {
        self.device_call(c"Stop", self.focuser()?.stop, id)
    }

    pub(crate) fn max_steps(&self, id: c_int) -> DeviceResult<c_int> {
        self.read_value(c"GetMaxStep", self.focuser()?.max_steps, id)
    }

    pub(crate) fn temperature(&self, id: c_int) -> DeviceResult<Option<f64>> {
        let Some(temperature) = self.focuser()?.temperature else {
            return Ok(None);
        };
        self.locked(|| {
            let mut degrees = f32::NAN;
            // SAFETY: degrees is one valid writable C float.
            let code = unsafe { temperature(id, &raw mut degrees) };
            match check_code(self.family, c"GetTemp", code) {
                Ok(()) => {
                    Ok((degrees.is_finite() && degrees > -273.0).then_some(f64::from(degrees)))
                }
                Err(error) if error.kind == ErrorKind::NotSupported => Ok(None),
                Err(error) => Err(error),
            }
        })
    }

    fn focuser(&self) -> DeviceResult<&EafFns> {
        self.focuser
            .as_ref()
            .ok_or_else(|| DeviceError::not_supported("ZWO focuser control"))
    }

    fn device_call(&self, operation: &CStr, function: Device, id: c_int) -> DeviceResult<()> {
        self.locked(|| {
            // SAFETY: the selected entry point takes one C integer by value.
            check_code(self.family, operation, unsafe { function(id) })
        })
    }

    fn read_value(&self, operation: &CStr, function: Value, id: c_int) -> DeviceResult<c_int> {
        self.locked(|| {
            let mut value = 0;
            // SAFETY: value is one valid writable C integer.
            let code = unsafe { function(id, &raw mut value) };
            check_code(self.family, operation, code)?;
            Ok(value)
        })
    }

    fn locked<T>(&self, operation: impl FnOnce() -> DeviceResult<T>) -> DeviceResult<T> {
        // Inventory and separate device workers share each SDK's process-global state.
        let _guard =
            self.family.mutex().lock().map_err(|_| {
                DeviceError::new(ErrorKind::Internal, "ZWO SDK call lock was poisoned")
            })?;
        operation()
    }
}

fn check_code(family: Family, operation: &CStr, code: c_int) -> DeviceResult<()> {
    let kind = match code {
        0 => return Ok(()),
        1 => ErrorKind::NotFound,
        2 | 4 => ErrorKind::Disconnected,
        3 => ErrorKind::InvalidArgument,
        5 => ErrorKind::Busy,
        8 => ErrorKind::NotSupported,
        9 => ErrorKind::NotConnected,
        _ => ErrorKind::Driver,
    };
    Err(DeviceError::new(
        kind,
        format!(
            "{} {} returned SDK error {code}",
            family.name(),
            operation.to_string_lossy()
        ),
    ))
}

/// The SDK functions, answered by the calling thread like the real library.
#[cfg(test)]
pub(crate) mod fake {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        /// The serial numbers of the connected devices; device `n` is entry `n`.
        pub(crate) static PLUGGED: Cell<&'static [u8]> = const { Cell::new(&[]) };
        static COUNTED: Cell<bool> = const { Cell::new(false) };
        static OPEN: Cell<i32> = const { Cell::new(-1) };
    }

    unsafe extern "C" fn count() -> c_int {
        COUNTED.set(true);
        c_int::try_from(PLUGGED.get().len()).unwrap()
    }
    unsafe extern "C" fn get_id(index: c_int, id: *mut c_int) -> c_int {
        // SAFETY: the caller passes a writable integer.
        unsafe { *id = index };
        0
    }
    /// A device is unknown until the devices were counted.
    unsafe extern "C" fn open(id: c_int) -> c_int {
        if !COUNTED.get() || usize::try_from(id).unwrap() >= PLUGGED.get().len() {
            return 2;
        }
        OPEN.set(id);
        0
    }
    unsafe extern "C" fn close(_: c_int) -> c_int {
        OPEN.set(-1);
        0
    }
    unsafe extern "C" fn properties(id: c_int, info: *mut Info) -> c_int {
        if OPEN.get() != id {
            return 9;
        }
        // SAFETY: the caller passes writable storage.
        unsafe { ((*info).id, (*info).limit) = (id, 7) };
        0
    }
    unsafe extern "C" fn position(_: c_int, _: *mut c_int) -> c_int {
        0
    }
    unsafe extern "C" fn move_to(_: c_int, _: c_int) -> c_int {
        0
    }
    unsafe extern "C" fn serial(id: c_int, bytes: *mut [u8; 64]) -> c_int {
        if OPEN.get() != id {
            return 9;
        }
        // SAFETY: the caller passes a writable buffer.
        unsafe { (*bytes)[7] = PLUGGED.get()[usize::try_from(id).unwrap()] };
        0
    }

    pub(crate) fn wheels() -> Sdk {
        Sdk {
            family: Family::Efw,
            _library: None,
            common: CommonFns {
                count,
                get_id,
                open,
                close,
                properties,
                position,
                move_to,
                serial: Some(serial),
            },
            focuser: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_read_only_within_the_sdk_property_buffer() {
        let mut info = Info {
            id: 0,
            name: [b'x'; 64],
            limit: 0,
        };
        info.name[..5].copy_from_slice(b"EAF\0x");
        assert_eq!(info.name(), "EAF");
        info.name.fill(b'x');
        assert_eq!(info.name().len(), 64);
    }

    #[test]
    fn exposes_busy_and_removed_as_equipment_errors() {
        assert_eq!(
            check_code(Family::Efw, c"GetPosition", 5).unwrap_err().kind,
            ErrorKind::Busy
        );
        assert_eq!(
            check_code(Family::Eaf, c"GetPosition", 4).unwrap_err().kind,
            ErrorKind::Disconnected
        );
        assert_eq!(
            check_code(Family::Eaf, c"GetTemp", 8).unwrap_err().kind,
            ErrorKind::NotSupported
        );
    }
}
