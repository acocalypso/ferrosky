// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/PlayerOneSDK/PlayerOneFilterWheelSDK.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyFilterWheel/PlayerOneFilterWheel.cs

//! Native Player One Phoenix filter wheels.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, DeviceThread, FilterWheelCaps,
    FilterWheelDriver, FilterWheelStatus, spawn_filter_wheel,
};
use futures::future::BoxFuture;

const BACKEND: &str = "player-one-wheel";
const PREFIX: &str = "player-one-wheel:";
const MOTION_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_WHEELS: i32 = 256;
const MAX_SLOTS: u16 = 256;

/// Registers Player One filter wheels using a separately installed native library.
pub struct PlayerOneWheelProvider {
    library: PathBuf,
}

impl PlayerOneWheelProvider {
    /// Validates the absolute path to the native Player One wheel library.
    ///
    /// The library is loaded on a device thread during discovery or when opening a wheel.
    pub fn new(library: PathBuf) -> DeviceResult<Self> {
        if !library.is_absolute() {
            return Err(DeviceError::invalid(
                "Player One filter wheel SDK path must be absolute",
            ));
        }
        Ok(Self { library })
    }
}

impl DeviceProvider for PlayerOneWheelProvider {
    fn backend(&self) -> &str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            if kind != DeviceKind::FilterWheel {
                return Ok(Vec::new());
            }
            let library = self.library.clone();
            let worker = DeviceThread::spawn("player-one-wheel-discovery", move || {
                abi::Sdk::load(&library)
            })?;
            let wheels = match worker.call(|sdk| inventory(sdk)).await {
                Err(error) if error.kind == ErrorKind::NotSupported => return Ok(Vec::new()),
                result => result?,
            };
            Ok(wheels
                .into_iter()
                .map(|wheel| {
                    let id = format!("{PREFIX}{}", wheel.serial);
                    let mut descriptor =
                        DeviceDescriptor::new(id, wheel.name, BACKEND, DeviceKind::FilterWheel);
                    descriptor.driver_info = "Player One filter wheel native SDK".into();
                    descriptor
                })
                .collect())
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        serial(descriptor)?;
        Some(descriptor.id.clone())
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let serial = serial(&ctx.descriptor)
                .filter(|_| ctx.kind == DeviceKind::FilterWheel)
                .ok_or_else(|| DeviceError::invalid("invalid Player One filter wheel descriptor"))?
                .to_owned();
            let library = self.library.clone();
            let worker = DeviceThread::spawn("player-one-wheel", move || {
                NativeWheel::load(&library, serial)
            })?;
            worker.call(|_| Ok(())).await?;
            Ok(spawn_filter_wheel(Wheel(worker), ctx).into())
        })
    }
}

fn serial(descriptor: &DeviceDescriptor) -> Option<&str> {
    if descriptor.kind != DeviceKind::FilterWheel || descriptor.backend != BACKEND {
        return None;
    }
    let id = descriptor.id.strip_prefix(PREFIX)?;
    valid_serial(id).then_some(id)
}

struct Identity {
    id: i32,
    serial: String,
    name: String,
    slots: u16,
}

fn inventory(sdk: &abi::Sdk) -> DeviceResult<Vec<Identity>> {
    let count = sdk.count();
    if !(0..=MAX_WHEELS).contains(&count) {
        return Err(invalid_reading("wheel count"));
    }
    let mut devices: Vec<Identity> = Vec::new();
    for index in 0..count {
        let properties = match sdk.properties(index) {
            Err(error) if matches!(error.kind, ErrorKind::NotFound | ErrorKind::Disconnected) => {
                continue;
            }
            result => result?,
        };
        if let Some(wheel) = identity(&properties)
            && !devices
                .iter()
                .any(|existing| existing.serial == wheel.serial)
        {
            devices.push(wheel);
        }
    }
    Ok(devices)
}

fn identity(properties: &abi::Properties) -> Option<Identity> {
    let serial = text(&properties.serial);
    let slots = u16::try_from(properties.slots).ok()?;
    if properties.id < 0 || !(1..=MAX_SLOTS).contains(&slots) || !valid_serial(&serial) {
        return None;
    }
    let name = text(&properties.name);
    let name = if name.is_empty() {
        format!("Player One filter wheel {serial}")
    } else {
        name
    };
    Some(Identity {
        id: properties.id,
        serial,
        name,
        slots,
    })
}

fn valid_serial(serial: &str) -> bool {
    !serial.is_empty() && serial.len() <= 32 && serial.bytes().all(|byte| byte.is_ascii_graphic())
}

fn text(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

fn invalid_reading(name: &str) -> DeviceError {
    DeviceError::new(
        ErrorKind::Driver,
        format!("invalid Player One filter wheel {name}"),
    )
}

struct Wheel(DeviceThread<NativeWheel>);

impl FilterWheelDriver for Wheel {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.0.call(NativeWheel::connect).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.0.call(NativeWheel::disconnect).await
    }

    async fn capabilities(&mut self) -> DeviceResult<FilterWheelCaps> {
        self.0.call(|wheel| Ok(wheel.active()?.caps.clone())).await
    }

    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        self.0.call(NativeWheel::status).await
    }

    async fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        self.0.call(move |wheel| wheel.set_slot(slot)).await
    }
}

struct NativeWheel {
    active: Option<Active>,
    sdk: abi::Sdk,
    serial: String,
}

struct Active {
    wheel: abi::OpenWheel,
    caps: FilterWheelCaps,
    motion: Option<Motion>,
}

struct Motion {
    target: Option<u16>,
    expires: Instant,
}

impl NativeWheel {
    fn load(path: &Path, serial: String) -> DeviceResult<Self> {
        Ok(Self {
            active: None,
            sdk: abi::Sdk::load(path)?,
            serial,
        })
    }

    fn connect(&mut self) -> DeviceResult<()> {
        if self.active.is_some() {
            return Ok(());
        }
        let expected = inventory(&self.sdk)?
            .into_iter()
            .find(|wheel| wheel.serial == self.serial)
            .ok_or_else(|| {
                DeviceError::new(
                    ErrorKind::NotFound,
                    "Player One filter wheel is no longer present",
                )
            })?;
        let wheel = self.sdk.open(expected.id)?;
        let actual = identity(&self.sdk.properties_for(&wheel)?)
            .filter(|actual| actual.serial == expected.serial && actual.id == expected.id)
            .ok_or_else(|| {
                DeviceError::new(
                    ErrorKind::Disconnected,
                    "Player One filter wheel identity changed before opening",
                )
            })?;
        let names = (0..actual.slots)
            .map(|slot| {
                self.sdk
                    .alias(&wheel, slot)
                    .map(|name| name.unwrap_or_else(|| format!("Filter {}", slot + 1)))
            })
            .collect::<DeviceResult<Vec<_>>>()?;
        let mut focus_offsets = Vec::new();
        for slot in 0..actual.slots {
            let Some(offset) = self.sdk.focus_offset(&wheel, slot)? else {
                focus_offsets.clear();
                break;
            };
            focus_offsets.push(offset);
        }
        self.active = Some(Active {
            wheel,
            caps: FilterWheelCaps {
                names,
                focus_offsets,
            },
            motion: Some(Motion {
                target: None,
                expires: Instant::now() + MOTION_TIMEOUT,
            }),
        });
        Ok(())
    }

    fn active(&self) -> DeviceResult<&Active> {
        self.active.as_ref().ok_or_else(DeviceError::not_connected)
    }

    fn disconnect(&mut self) -> DeviceResult<()> {
        match self.active.take() {
            Some(active) => active.wheel.close(),
            None => Ok(()),
        }
    }

    fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        let active = self
            .active
            .as_mut()
            .ok_or_else(DeviceError::not_connected)?;
        let slot = self.sdk.position(&active.wheel)?;
        if slot.is_some_and(|slot| usize::from(slot) >= active.caps.names.len()) {
            return Err(invalid_reading("position"));
        }
        if let Some(motion) = &active.motion {
            if slot.is_some() && motion.target.is_none_or(|target| Some(target) == slot) {
                active.motion = None;
            } else if Instant::now() >= motion.expires {
                active.motion = None;
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    "Player One filter wheel did not reach its target",
                ));
            } else {
                return Ok(FilterWheelStatus {
                    moving: true,
                    ..FilterWheelStatus::default()
                });
            }
        }
        Ok(FilterWheelStatus {
            slot,
            filter_name: slot.and_then(|slot| active.caps.names.get(usize::from(slot)).cloned()),
            moving: slot.is_none(),
        })
    }

    fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        let active = self
            .active
            .as_mut()
            .ok_or_else(DeviceError::not_connected)?;
        if usize::from(slot) >= active.caps.names.len() {
            return Err(DeviceError::invalid(
                "requested slot is outside the Player One filter wheel",
            ));
        }
        self.sdk.go_to(&active.wheel, slot)?;
        active.motion = Some(Motion {
            target: Some(slot),
            expires: Instant::now() + MOTION_TIMEOUT,
        });
        Ok(())
    }
}

#[allow(
    unsafe_code,
    reason = "Exact, private Player One wheel ABI and native calls."
)]
mod abi {
    use std::fmt;
    use std::path::Path;

    use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
    use ferrosky_sdk_zwo::Library;

    use super::{invalid_reading, text};

    type Count = unsafe extern "C" fn() -> i32;
    type GetProperties = unsafe extern "C" fn(i32, *mut Properties) -> i32;
    type Command = unsafe extern "C" fn(i32) -> i32;
    type ReadInt = unsafe extern "C" fn(i32, *mut i32) -> i32;
    type Move = unsafe extern "C" fn(i32, i32) -> i32;
    type ReadAlias = unsafe extern "C" fn(i32, i32, *mut u8, i32) -> i32;
    type ReadOffset = unsafe extern "C" fn(i32, i32, *mut i32) -> i32;

    const MOVING: i32 = 6;
    const ALIAS_LEN: usize = 32;

    #[repr(C)]
    pub(super) struct Properties {
        pub(super) name: [u8; 64],
        pub(super) id: i32,
        pub(super) slots: i32,
        pub(super) serial: [u8; 32],
        reserved: [u8; 32],
    }

    impl Default for Properties {
        fn default() -> Self {
            Self {
                name: [0; 64],
                id: -1,
                slots: 0,
                serial: [0; 32],
                reserved: [0; 32],
            }
        }
    }

    pub(super) struct Sdk {
        _library: Library,
        count: Count,
        properties: GetProperties,
        by_handle: GetProperties,
        open: Command,
        close: Command,
        status: ReadInt,
        position: ReadInt,
        go_to: Move,
        alias: Option<ReadAlias>,
        focus_offset: Option<ReadOffset>,
    }

    pub(super) struct OpenWheel {
        id: Option<i32>,
        close: Command,
    }

    impl OpenWheel {
        fn id(&self) -> DeviceResult<i32> {
            self.id.ok_or_else(DeviceError::not_connected)
        }

        pub(super) fn close(mut self) -> DeviceResult<()> {
            self.close_inner()
        }

        fn close_inner(&mut self) -> DeviceResult<()> {
            if let Some(id) = self.id.take() {
                // SAFETY: this object uniquely owns the open identifier and is dropped before
                // the SDK library that supplied the close pointer.
                check("close wheel", unsafe { (self.close)(id) })?;
            }
            Ok(())
        }
    }

    impl Drop for OpenWheel {
        fn drop(&mut self) {
            let _ = self.close_inner();
        }
    }

    impl Sdk {
        pub(super) fn load(path: &Path) -> DeviceResult<Self> {
            let library = Library::load(path)?;
            // SAFETY: every function pointer type below matches the cdecl P/Invoke ABI.
            // The pointers stay private and owned by the same wheel thread as the library.
            unsafe {
                Ok(Self {
                    count: library.resolve(c"POAGetPWCount")?,
                    properties: library.resolve(c"POAGetPWProperties")?,
                    by_handle: library.resolve(c"POAGetPWPropertiesByHandle")?,
                    open: library.resolve(c"POAOpenPW")?,
                    close: library.resolve(c"POAClosePW")?,
                    status: library.resolve(c"POAGetPWState")?,
                    position: library.resolve(c"POAGetCurrentPosition")?,
                    go_to: library.resolve(c"POAGotoPosition")?,
                    alias: library.resolve(c"POAGetPWFilterAlias").ok(),
                    focus_offset: library.resolve(c"POAGetPWFocusOffset").ok(),
                    _library: library,
                })
            }
        }

        pub(super) fn count(&self) -> i32 {
            // SAFETY: the library is live and the export takes no arguments.
            unsafe { (self.count)() }
        }

        pub(super) fn properties(&self, index: i32) -> DeviceResult<Properties> {
            // SAFETY: the fixed-layout output is a writable struct on this call's stack.
            get_properties(self.properties, index)
        }

        pub(super) fn properties_for(&self, wheel: &OpenWheel) -> DeviceResult<Properties> {
            get_properties(self.by_handle, wheel.id()?)
        }

        pub(super) fn open(&self, id: i32) -> DeviceResult<OpenWheel> {
            // SAFETY: this is a discovered identifier and the owning library is live.
            check("open wheel", unsafe { (self.open)(id) })?;
            Ok(OpenWheel {
                id: Some(id),
                close: self.close,
            })
        }

        pub(super) fn position(&self, wheel: &OpenWheel) -> DeviceResult<Option<u16>> {
            let id = wheel.id()?;
            let mut state = -1;
            // SAFETY: this object owns the open handle and the output points to one C int.
            let code = unsafe { (self.status)(id, &raw mut state) };
            if code == MOVING {
                return Ok(None);
            }
            check("read wheel state", code)?;
            match state {
                0 => return Err(DeviceError::not_connected()),
                1 => {}
                2 => return Ok(None),
                _ => return Err(invalid_reading("state")),
            }
            let mut position = -1;
            // SAFETY: the handle is live and the output points to one C int.
            let code = unsafe { (self.position)(id, &raw mut position) };
            if code == MOVING {
                return Ok(None);
            }
            check("read wheel position", code)?;
            u16::try_from(position)
                .map(Some)
                .map_err(|_| invalid_reading("position"))
        }

        pub(super) fn go_to(&self, wheel: &OpenWheel, slot: u16) -> DeviceResult<()> {
            // SAFETY: the slot was validated against the wheel's advertised capacity.
            check("move wheel", unsafe {
                (self.go_to)(wheel.id()?, i32::from(slot))
            })
        }

        pub(super) fn alias(&self, wheel: &OpenWheel, slot: u16) -> DeviceResult<Option<String>> {
            let Some(alias) = self.alias else {
                return Ok(None);
            };
            let mut name = [0u8; ALIAS_LEN];
            let length = i32::try_from(name.len()).map_err(|_| invalid_reading("alias length"))?;
            // SAFETY: the pointer is writable for the supplied buffer length.
            let code = unsafe { alias(wheel.id()?, i32::from(slot), name.as_mut_ptr(), length) };
            if optional_value("read filter alias", code)? {
                let name = text(&name);
                return Ok((!name.is_empty()).then_some(name));
            }
            Ok(None)
        }

        pub(super) fn focus_offset(
            &self,
            wheel: &OpenWheel,
            slot: u16,
        ) -> DeviceResult<Option<i32>> {
            let Some(focus_offset) = self.focus_offset else {
                return Ok(None);
            };
            let mut offset = 0;
            // SAFETY: the output points to a writable C int and the handle is live.
            let code = unsafe { focus_offset(wheel.id()?, i32::from(slot), &raw mut offset) };
            Ok(optional_value("read filter focus offset", code)?.then_some(offset))
        }
    }

    fn get_properties(function: GetProperties, value: i32) -> DeviceResult<Properties> {
        let mut properties = Properties::default();
        // SAFETY: callers use the matching discovery index/handle export, and the aligned
        // output struct has the layout of PWProperties.
        check("read wheel properties", unsafe {
            function(value, &raw mut properties)
        })?;
        Ok(properties)
    }

    fn optional_value(action: &str, code: i32) -> DeviceResult<bool> {
        match code {
            3 | 6 | 8 => Ok(false),
            code => check(action, code).map(|()| true),
        }
    }

    #[derive(Debug)]
    struct NativeCode(i32);

    impl fmt::Display for NativeCode {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(formatter, "native status {}", self.0)
        }
    }

    impl std::error::Error for NativeCode {}

    fn check(action: &str, code: i32) -> DeviceResult<()> {
        let kind = match code {
            0 => return Ok(()),
            1 => ErrorKind::NotFound,
            2 | 5 => ErrorKind::Disconnected,
            3 => ErrorKind::InvalidArgument,
            4 => ErrorKind::NotConnected,
            MOVING => ErrorKind::Busy,
            _ => ErrorKind::Driver,
        };
        Err(
            DeviceError::new(kind, format!("Player One SDK could not {action} ({code})"))
                .with_source(NativeCode(code)),
        )
    }

    #[cfg(test)]
    mod tests {
        use super::super::identity;
        use super::*;

        #[test]
        fn properties_match_vendor_fixed_array_layout() {
            assert_eq!(std::mem::size_of::<Properties>(), 136);
            assert_eq!(std::mem::offset_of!(Properties, id), 64);
            assert_eq!(std::mem::offset_of!(Properties, serial), 72);
            assert_eq!(std::mem::offset_of!(Properties, reserved), 104);
        }

        #[test]
        fn hardware_removal_is_distinct_from_motion() {
            assert_eq!(check("test", 5).unwrap_err().kind, ErrorKind::Disconnected);
            assert_eq!(check("test", MOVING).unwrap_err().kind, ErrorKind::Busy);
        }

        #[test]
        fn stable_identity_uses_reported_serial_instead_of_sdk_handle() {
            let mut properties = Properties {
                id: 12,
                slots: 5,
                ..Properties::default()
            };
            properties.serial[..4].copy_from_slice(b"PW01");
            let first = identity(&properties).unwrap();
            properties.id = 24;
            let next = identity(&properties).unwrap();
            assert_eq!(first.serial, next.serial);
            assert_ne!(first.id, next.id);
            properties.serial.fill(0);
            assert!(identity(&properties).is_none());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_wheel_library_is_unsupported() {
        let path = std::env::temp_dir().join(format!("ferrosky-absent-pw-{}", std::process::id()));
        assert!(
            matches!(abi::Sdk::load(&path), Err(error) if error.kind == ErrorKind::NotSupported)
        );
    }
}
