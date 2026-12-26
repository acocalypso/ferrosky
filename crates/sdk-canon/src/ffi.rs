// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Binding of the Canon EDSDK, loaded from the user's own `EDSDK.dll`.
//!
//! The declarations were written for Ferrosky. Only interface facts were used: the names of the
//! exported functions, the order and width of their arguments, the field layout of structures
//! and the numbers of properties, commands and events. No Canon header or sample is included.
//!
//! Everything here must be called on the one thread that created [`Sdk`].

#![allow(unsafe_code)] // The calls into the vendor library are isolated here.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::fmt;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_sdk_zwo::Library;
use parking_lot::Mutex;

pub(crate) const PROP_FIRMWARE: u32 = 0x07;
pub(crate) const PROP_BATTERY: u32 = 0x08;
pub(crate) const PROP_SAVE_TO: u32 = 0x0b;
pub(crate) const PROP_BODY_ID: u32 = 0x15;
pub(crate) const PROP_IMAGE_QUALITY: u32 = 0x100;
pub(crate) const PROP_AE_MODE: u32 = 0x400;
pub(crate) const PROP_ISO: u32 = 0x402;
pub(crate) const PROP_TV: u32 = 0x406;

pub(crate) const COMMAND_TAKE_PICTURE: u32 = 0;
pub(crate) const COMMAND_EXTEND_SHUTDOWN: u32 = 1;
pub(crate) const COMMAND_BULB_START: u32 = 2;
pub(crate) const COMMAND_BULB_END: u32 = 3;
pub(crate) const COMMAND_SHUTTER_BUTTON: u32 = 4;

pub(crate) const BUTTON_OFF: i32 = 0;
/// Pressed completely, without focusing.
pub(crate) const BUTTON_FULL_NO_AF: i32 = 0x0001_0003;

pub(crate) const SAVE_TO_HOST: u32 = 2;

const OBJECT_EVENT_ALL: u32 = 0x200;
const OBJECT_EVENT_REQUEST_TRANSFER: u32 = 0x208;
const PROPERTY_EVENT_ALL: u32 = 0x100;
const PROPERTY_EVENT_CHANGED: u32 = 0x101;
const STATE_EVENT_ALL: u32 = 0x300;
const STATE_EVENT_SHUTDOWN: u32 = 0x301;
const STATE_EVENT_SHUTDOWN_SOON: u32 = 0x303;
const STATE_EVENT_CAPTURE_ERROR: u32 = 0x305;
const STATE_EVENT_INTERNAL_ERROR: u32 = 0x306;

const PROGRESS_PERIODICALLY: u32 = 2;
const MAX_NAME: usize = 256;
/// [`MAX_NAME`] as the width the library wants.
const MAX_NAME_SIZE: i32 = 256;
const MAX_VALUES: usize = 128;
/// Events kept while nobody reads them.
const MAX_EVENTS: usize = 1024;

/// An error number of the EDSDK.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EdsError(pub(crate) u32);

pub(crate) type EdsResult<T> = Result<T, EdsError>;

impl EdsError {
    pub(crate) const INTERNAL: Self = Self(0x02);
    pub(crate) const CANCELLED: Self = Self(0x05);
    pub(crate) const BUSY: Self = Self(0x81);
    pub(crate) const PORT_IN_USE: Self = Self(0xc0);
    pub(crate) const MIRROR_UP: Self = Self(0x8d03);

    fn name(self) -> &'static str {
        match self.0 {
            0x01 => "UNIMPLEMENTED",
            0x02 => "INTERNAL_ERROR",
            0x03 => "MEM_ALLOC_FAILED",
            0x05 => "OPERATION_CANCELLED",
            0x06 => "INCOMPATIBLE_VERSION",
            0x07 => "NOT_SUPPORTED",
            0x09 => "PROTECTION_VIOLATION",
            0x0a => "MISSING_SUBCOMPONENT",
            0x50 => "PROPERTIES_UNAVAILABLE",
            0x51 => "PROPERTIES_MISMATCH",
            0x60 => "INVALID_PARAMETER",
            0x61 => "INVALID_HANDLE",
            0x80 => "DEVICE_NOT_FOUND",
            0x81 => "DEVICE_BUSY",
            0x82 => "DEVICE_INVALID",
            0x83 => "DEVICE_EMERGENCY",
            0x84 => "DEVICE_MEMORY_FULL",
            0x85 => "DEVICE_INTERNAL_ERROR",
            0x86 => "DEVICE_INVALID_PARAMETER",
            0x87 => "DEVICE_NO_DISK",
            0x88 => "DEVICE_DISK_ERROR",
            0x8a => "DEVICE_DIAL_CHANGED",
            0x8b => "DEVICE_NOT_INSTALLED",
            0x8d => "DEVICE_NOT_RELEASED",
            0xc0 => "COMM_PORT_IS_IN_USE",
            0xc1 => "COMM_DISCONNECTED",
            0xc2 => "COMM_DEVICE_INCOMPATIBLE",
            0xc4 => "COMM_USB_BUS_ERR",
            0xd0 => "USB_DEVICE_LOCK_ERROR",
            0xf4 => "WAIT_TIMEOUT_ERROR",
            0x2003 => "SESSION_NOT_OPEN",
            0x2007 => "INCOMPLETE_TRANSFER",
            0x200a => "DEVICEPROP_NOT_SUPPORTED",
            0x201c => "INVALID_DEVICEPROP_VALUE",
            0x201e => "SESSION_ALREADY_OPEN",
            0xa001 => "UNKNOWN_COMMAND",
            0xa005 => "OPERATION_REFUSED",
            0xa006 => "LENS_COVER_CLOSE",
            0xa101 => "LOW_BATTERY",
            0xa102 => "OBJECT_NOTREADY",
            0x8d01 => "TAKE_PICTURE_AF_NG",
            0x8d03 => "TAKE_PICTURE_MIRROR_UP_NG",
            0x8d04 => "TAKE_PICTURE_SENSOR_CLEANING_NG",
            0x8d05 => "TAKE_PICTURE_SILENCE_NG",
            0x8d06 => "TAKE_PICTURE_NO_CARD_NG",
            0x8d07 => "TAKE_PICTURE_CARD_NG",
            0x8d08 => "TAKE_PICTURE_CARD_PROTECT_NG",
            _ => "unknown",
        }
    }

    /// The camera was removed, switched off, or its session is gone.
    pub(crate) const fn is_lost(self) -> bool {
        matches!(
            self.0,
            0x61 | 0x80 | 0x82 | 0x8b | 0xc1 | 0xc4 | 0x2003 | 0x2004
        )
    }

    /// The error of a failed `action`, such as "set the ISO".
    pub(crate) fn during(self, action: &str) -> DeviceError {
        if self.is_lost() {
            return DeviceError::new(
                ErrorKind::Disconnected,
                format!("the camera was removed or switched off: could not {action}: {self}"),
            )
            .with_reason("camera-disconnected");
        }
        match self.0 {
            0xc0 | 0xd0 => {
                return DeviceError::new(
                    ErrorKind::DeviceClaimed,
                    format!(
                        "another program holds the camera; close EOS Utility or other camera \
                         software and connect again ({self})"
                    ),
                )
                .with_reason("camera-usb-claimed");
            }
            0x8d03 => {
                return DeviceError::new(
                    ErrorKind::Conflict,
                    format!(
                        "this camera cannot expose over USB with mirror lock-up; switch mirror \
                         lock-up off in the camera menu ({self})"
                    ),
                );
            }
            _ => {}
        }
        let kind = match self.0 {
            0x01 | 0x07 | 0x200a => ErrorKind::NotSupported,
            0x81 => ErrorKind::Busy,
            0xf4 => ErrorKind::Timeout,
            _ => ErrorKind::Driver,
        };
        DeviceError::new(kind, format!("could not {action}: {self}"))
    }
}

impl fmt::Display for EdsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EDSDK error 0x{:08X} {}", self.0, self.name())
    }
}

fn check(code: u32) -> EdsResult<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(EdsError(code))
    }
}

/// An object of the EDSDK. The number is the library's pointer and is never dereferenced here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Ref(pub(crate) usize);

impl Ref {
    fn ptr(self) -> *mut c_void {
        std::ptr::with_exposed_provenance_mut(self.0)
    }

    fn of(ptr: *mut c_void) -> Self {
        Self(ptr.expose_provenance())
    }
}

/// What a camera reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    /// An image waits for its transfer. The receiver owns the reference.
    Transfer(Ref),
    PropertyChanged(u32),
    Shutdown,
    ShutdownSoon,
    CaptureError(u32),
    InternalError,
}

/// A connected camera. The receiver owns the reference.
#[derive(Clone, Debug)]
pub(crate) struct Listed {
    pub(crate) camera: Ref,
    pub(crate) name: String,
    pub(crate) port: String,
}

/// File information of an image.
#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub(crate) name: String,
    pub(crate) size: u64,
}

/// When a running transfer has to stop.
pub(crate) struct Watch<'a> {
    pub(crate) cancel: &'a AtomicBool,
    pub(crate) deadline: Instant,
}

impl Watch<'_> {
    pub(crate) fn stop(&self) -> bool {
        self.cancel.load(Ordering::Relaxed) || Instant::now() >= self.deadline
    }
}

/// The EDSDK calls the driver needs, so that tests can script them.
pub(crate) trait Api {
    /// Lets the library deliver events; they are collected for [`events`](Self::events).
    fn pump(&self);
    /// Takes the collected events, each with its camera.
    fn events(&self) -> Vec<(Ref, Event)>;
    fn cameras(&self) -> EdsResult<Vec<Listed>>;
    fn release(&self, object: Ref);
    fn open_session(&self, camera: Ref) -> EdsResult<()>;
    fn close_session(&self, camera: Ref) -> EdsResult<()>;
    /// Asks for the events of a camera.
    fn subscribe(&self, camera: Ref) -> EdsResult<()>;
    fn number(&self, camera: Ref, property: u32) -> EdsResult<u32>;
    fn text(&self, camera: Ref, property: u32) -> EdsResult<String>;
    fn set_number(&self, camera: Ref, property: u32, value: u32) -> EdsResult<()>;
    /// The values the camera now accepts for a property.
    fn choices(&self, camera: Ref, property: u32) -> EdsResult<Vec<u32>>;
    fn command(&self, camera: Ref, command: u32, parameter: i32) -> EdsResult<()>;
    /// Tells the camera that the host has room for images.
    fn announce_space(&self, camera: Ref) -> EdsResult<()>;
    fn item(&self, item: Ref) -> EdsResult<Item>;
    /// Transfers an image into memory, completes the transfer, and passes the bytes to `sink`.
    fn download(
        &self,
        item: Ref,
        size: u64,
        watch: &Watch<'_>,
        sink: &mut dyn FnMut(&[u8]),
    ) -> EdsResult<()>;
    fn cancel_download(&self, item: Ref) -> EdsResult<()>;
}

#[repr(C)]
struct DeviceInfo {
    port: [u8; MAX_NAME],
    description: [u8; MAX_NAME],
    sub_type: u32,
    reserved: u32,
}

#[repr(C)]
struct DirectoryItemInfo {
    size: u64,
    is_folder: i32,
    group: u32,
    option: u32,
    name: [u8; MAX_NAME],
    format: u32,
    date_time: u32,
}

#[repr(C)]
struct PropertyDesc {
    form: i32,
    access: u32,
    count: i32,
    values: [i32; MAX_VALUES],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Capacity {
    free_clusters: i32,
    bytes_per_sector: i32,
    reset: i32,
}

fn text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

/// Events of all cameras. The callbacks only append here; their context is the camera's
/// reference as a plain number, so that a late callback cannot touch freed memory.
static EVENTS: Mutex<VecDeque<(Ref, Event)>> = Mutex::new(VecDeque::new());

fn push(context: *mut c_void, event: Event) {
    let mut events = EVENTS.lock();
    if events.len() < MAX_EVENTS {
        events.push_back((Ref::of(context), event));
    }
}

extern "system" fn on_object(event: u32, object: *mut c_void, context: *mut c_void) -> u32 {
    if event == OBJECT_EVENT_REQUEST_TRANSFER {
        push(context, Event::Transfer(Ref::of(object)));
    }
    0
}

extern "system" fn on_property(event: u32, property: u32, _: u32, context: *mut c_void) -> u32 {
    if event == PROPERTY_EVENT_CHANGED && matches!(property, PROP_ISO | PROP_BATTERY) {
        push(context, Event::PropertyChanged(property));
    }
    0
}

extern "system" fn on_state(event: u32, parameter: u32, context: *mut c_void) -> u32 {
    match event {
        STATE_EVENT_SHUTDOWN => push(context, Event::Shutdown),
        STATE_EVENT_SHUTDOWN_SOON => push(context, Event::ShutdownSoon),
        STATE_EVENT_CAPTURE_ERROR => push(context, Event::CaptureError(parameter)),
        STATE_EVENT_INTERNAL_ERROR => push(context, Event::InternalError),
        _ => {}
    }
    0
}

/// Stops a transfer when its [`Watch`] says so.
extern "system" fn on_progress(_: u32, context: *mut c_void, cancel: *mut i32) -> u32 {
    // SAFETY: `context` is the `Watch` borrowed by `Sdk::download`, which releases the stream,
    // and with it this callback, before that borrow ends. The library passes a valid flag.
    unsafe {
        if let (Some(watch), Some(cancel)) = (context.cast::<Watch<'_>>().as_ref(), cancel.as_mut())
            && watch.stop()
        {
            *cancel = 1;
        }
    }
    0
}

type ObjectHandler = extern "system" fn(u32, *mut c_void, *mut c_void) -> u32;
type PropertyHandler = extern "system" fn(u32, u32, u32, *mut c_void) -> u32;
type StateHandler = extern "system" fn(u32, u32, *mut c_void) -> u32;
type ProgressHandler = extern "system" fn(u32, *mut c_void, *mut i32) -> u32;

type Plain = unsafe extern "system" fn() -> u32;
type OnRef = unsafe extern "system" fn(*mut c_void) -> u32;
type RefOut<T> = unsafe extern "system" fn(*mut c_void, *mut T) -> u32;
type Subscribe<H> = unsafe extern "system" fn(*mut c_void, u32, H, *mut c_void) -> u32;

struct Functions {
    terminate: Plain,
    /// Missing in some versions, which only need the message loop.
    get_event: Option<Plain>,
    release: OnRef,
    child_count: RefOut<i32>,
    child_at: unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> u32,
    camera_list: unsafe extern "system" fn(*mut *mut c_void) -> u32,
    device_info: RefOut<DeviceInfo>,
    open_session: OnRef,
    close_session: OnRef,
    get_property: unsafe extern "system" fn(*mut c_void, u32, i32, i32, *mut c_void) -> u32,
    set_property: unsafe extern "system" fn(*mut c_void, u32, i32, i32, *const c_void) -> u32,
    property_desc: unsafe extern "system" fn(*mut c_void, u32, *mut PropertyDesc) -> u32,
    send_command: unsafe extern "system" fn(*mut c_void, u32, i32) -> u32,
    set_capacity: unsafe extern "system" fn(*mut c_void, Capacity) -> u32,
    item_info: RefOut<DirectoryItemInfo>,
    download: unsafe extern "system" fn(*mut c_void, u64, *mut c_void) -> u32,
    download_cancel: OnRef,
    download_complete: OnRef,
    memory_stream: unsafe extern "system" fn(u64, *mut *mut c_void) -> u32,
    stream_pointer: RefOut<*mut c_void>,
    stream_length: RefOut<u64>,
    progress: unsafe extern "system" fn(*mut c_void, ProgressHandler, u32, *mut c_void) -> u32,
    object_events: Subscribe<ObjectHandler>,
    property_events: Subscribe<PropertyHandler>,
    state_events: Subscribe<StateHandler>,
}

impl Functions {
    fn resolve(library: &Library) -> DeviceResult<Self> {
        // SAFETY: each field has the argument order and widths of the export it is resolved
        // from, and `Sdk` keeps the library loaded as long as the pointers live.
        unsafe {
            Ok(Self {
                terminate: library.resolve(c"EdsTerminateSDK")?,
                get_event: library.resolve(c"EdsGetEvent").ok(),
                release: library.resolve(c"EdsRelease")?,
                child_count: library.resolve(c"EdsGetChildCount")?,
                child_at: library.resolve(c"EdsGetChildAtIndex")?,
                camera_list: library.resolve(c"EdsGetCameraList")?,
                device_info: library.resolve(c"EdsGetDeviceInfo")?,
                open_session: library.resolve(c"EdsOpenSession")?,
                close_session: library.resolve(c"EdsCloseSession")?,
                get_property: library.resolve(c"EdsGetPropertyData")?,
                set_property: library.resolve(c"EdsSetPropertyData")?,
                property_desc: library.resolve(c"EdsGetPropertyDesc")?,
                send_command: library.resolve(c"EdsSendCommand")?,
                set_capacity: library.resolve(c"EdsSetCapacity")?,
                item_info: library.resolve(c"EdsGetDirectoryItemInfo")?,
                download: library.resolve(c"EdsDownload")?,
                download_cancel: library.resolve(c"EdsDownloadCancel")?,
                download_complete: library.resolve(c"EdsDownloadComplete")?,
                memory_stream: library.resolve(c"EdsCreateMemoryStream")?,
                stream_pointer: library.resolve(c"EdsGetPointer")?,
                stream_length: library.resolve(c"EdsGetLength")?,
                progress: library.resolve(c"EdsSetProgressCallback")?,
                object_events: library.resolve(c"EdsSetObjectEventHandler")?,
                property_events: library.resolve(c"EdsSetPropertyEventHandler")?,
                state_events: library.resolve(c"EdsSetCameraStateEventHandler")?,
            })
        }
    }
}

/// The initialized library. Fields are dropped in order: COM is left before the unloading.
pub(crate) struct Sdk {
    f: Functions,
    _apartment: Apartment,
    _library: Library,
}

impl Sdk {
    /// Loads and initializes the library on the calling thread, which becomes its only thread.
    pub(crate) fn load(path: &Path) -> DeviceResult<Self> {
        if !path.is_file() {
            return Err(DeviceError::new(
                ErrorKind::NotSupported,
                format!(
                    "the Canon library {} was not found; install Canon's EDSDK and set sdk.canon \
                     to its EDSDK.dll (64-bit)",
                    path.display()
                ),
            ));
        }
        let library = Library::load(path)?;
        let f = Functions::resolve(&library)?;
        // SAFETY: an export without arguments, called once per load.
        let initialize: Plain = unsafe { library.resolve(c"EdsInitializeSDK")? };
        let apartment = Apartment::enter();
        // SAFETY: see above; the thread is a single-threaded apartment with a message loop.
        check(unsafe { initialize() }).map_err(|error| {
            DeviceError::new(
                ErrorKind::Driver,
                format!("could not initialize {}: {error}", path.display()),
            )
        })?;
        EVENTS.lock().clear();
        Ok(Self {
            f,
            _apartment: apartment,
            _library: library,
        })
    }
}

impl Drop for Sdk {
    fn drop(&mut self) {
        // SAFETY: the library was initialized by `load` and is still loaded.
        if let Err(error) = check(unsafe { (self.f.terminate)() }) {
            tracing::warn!(%error, "cannot shut the Canon library down");
        }
    }
}

/// A memory stream of the library.
struct Stream<'a> {
    f: &'a Functions,
    stream: *mut c_void,
}

impl Drop for Stream<'_> {
    fn drop(&mut self) {
        // SAFETY: the stream was created by `EdsCreateMemoryStream` and is released once.
        unsafe { (self.f.release)(self.stream) };
    }
}

// SAFETY of the calls below: the function pointers have the exported signatures, the library is
// loaded and initialized, references come from the library and are not used after their release
// by the hub, and every out pointer refers to a live local of the declared type.
impl Api for Sdk {
    fn pump(&self) {
        pump_messages();
        if let Some(get_event) = self.f.get_event {
            // SAFETY: takes no arguments; see above.
            unsafe { get_event() };
        }
    }

    fn events(&self) -> Vec<(Ref, Event)> {
        EVENTS.lock().drain(..).collect()
    }

    fn cameras(&self) -> EdsResult<Vec<Listed>> {
        let mut list = null_mut();
        // SAFETY: writes one reference; see above.
        check(unsafe { (self.f.camera_list)(&raw mut list) })?;
        let mut count = 0;
        // SAFETY: `list` is live until its release below; see above.
        let mut result = check(unsafe { (self.f.child_count)(list, &raw mut count) });
        let mut cameras = Vec::new();
        for index in 0..count {
            if result.is_err() {
                break;
            }
            let mut camera = null_mut();
            let mut info = DeviceInfo {
                port: [0; MAX_NAME],
                description: [0; MAX_NAME],
                sub_type: 0,
                reserved: 0,
            };
            // SAFETY: the index is below the count; see above.
            result = check(unsafe { (self.f.child_at)(list, index, &raw mut camera) });
            if result.is_err() {
                break;
            }
            let camera = Ref::of(camera);
            // SAFETY: writes the device information; see above.
            match check(unsafe { (self.f.device_info)(camera.ptr(), &raw mut info) }) {
                Ok(()) => cameras.push(Listed {
                    camera,
                    name: text(&info.description),
                    port: text(&info.port),
                }),
                Err(error) => {
                    tracing::warn!(%error, "skipping a Canon camera that cannot be read");
                    self.release(camera);
                }
            }
        }
        self.release(Ref::of(list));
        if let Err(error) = result {
            for listed in cameras {
                self.release(listed.camera);
            }
            return Err(error);
        }
        Ok(cameras)
    }

    fn release(&self, object: Ref) {
        // SAFETY: the caller gives up its reference; see above.
        unsafe { (self.f.release)(object.ptr()) };
    }

    fn open_session(&self, camera: Ref) -> EdsResult<()> {
        // SAFETY: see above.
        check(unsafe { (self.f.open_session)(camera.ptr()) })
    }

    fn close_session(&self, camera: Ref) -> EdsResult<()> {
        // SAFETY: see above.
        check(unsafe { (self.f.close_session)(camera.ptr()) })
    }

    fn subscribe(&self, camera: Ref) -> EdsResult<()> {
        let camera = camera.ptr();
        // SAFETY: the handlers are static functions that never read through their context.
        unsafe {
            check((self.f.object_events)(
                camera,
                OBJECT_EVENT_ALL,
                on_object,
                camera,
            ))?;
            check((self.f.state_events)(
                camera,
                STATE_EVENT_ALL,
                on_state,
                camera,
            ))?;
            check((self.f.property_events)(
                camera,
                PROPERTY_EVENT_ALL,
                on_property,
                camera,
            ))
        }
    }

    fn number(&self, camera: Ref, property: u32) -> EdsResult<u32> {
        let mut value = 0u32;
        // SAFETY: the library writes at most the given 4 bytes.
        check(unsafe {
            (self.f.get_property)(camera.ptr(), property, 0, 4, (&raw mut value).cast())
        })?;
        Ok(value)
    }

    fn text(&self, camera: Ref, property: u32) -> EdsResult<String> {
        let mut bytes = [0u8; MAX_NAME];
        // SAFETY: the library writes at most the given 256 bytes.
        check(unsafe {
            (self.f.get_property)(
                camera.ptr(),
                property,
                0,
                MAX_NAME_SIZE,
                bytes.as_mut_ptr().cast(),
            )
        })?;
        Ok(text(&bytes))
    }

    fn set_number(&self, camera: Ref, property: u32, value: u32) -> EdsResult<()> {
        // SAFETY: the library reads the given 4 bytes.
        check(unsafe {
            (self.f.set_property)(camera.ptr(), property, 0, 4, (&raw const value).cast())
        })
    }

    fn choices(&self, camera: Ref, property: u32) -> EdsResult<Vec<u32>> {
        let mut desc = PropertyDesc {
            form: 0,
            access: 0,
            count: 0,
            values: [0; MAX_VALUES],
        };
        // SAFETY: writes the property description; see above.
        check(unsafe { (self.f.property_desc)(camera.ptr(), property, &raw mut desc) })?;
        let count = usize::try_from(desc.count).unwrap_or(0).min(MAX_VALUES);
        Ok(desc.values[..count]
            .iter()
            .map(|value| value.cast_unsigned())
            .collect())
    }

    fn command(&self, camera: Ref, command: u32, parameter: i32) -> EdsResult<()> {
        // SAFETY: see above.
        check(unsafe { (self.f.send_command)(camera.ptr(), command, parameter) })
    }

    fn announce_space(&self, camera: Ref) -> EdsResult<()> {
        let capacity = Capacity {
            free_clusters: i32::MAX,
            bytes_per_sector: 0x1000,
            reset: 1,
        };
        // SAFETY: the structure is passed by value; see above.
        check(unsafe { (self.f.set_capacity)(camera.ptr(), capacity) })
    }

    fn item(&self, item: Ref) -> EdsResult<Item> {
        let mut info = DirectoryItemInfo {
            size: 0,
            is_folder: 0,
            group: 0,
            option: 0,
            name: [0; MAX_NAME],
            format: 0,
            date_time: 0,
        };
        // SAFETY: writes the item information; see above.
        check(unsafe { (self.f.item_info)(item.ptr(), &raw mut info) })?;
        Ok(Item {
            name: text(&info.name),
            size: info.size,
        })
    }

    fn download(
        &self,
        item: Ref,
        size: u64,
        watch: &Watch<'_>,
        sink: &mut dyn FnMut(&[u8]),
    ) -> EdsResult<()> {
        let mut stream = null_mut();
        // SAFETY: writes one reference; see above.
        check(unsafe { (self.f.memory_stream)(size, &raw mut stream) })?;
        let stream = Stream { f: &self.f, stream };
        let context = std::ptr::from_ref(watch).cast_mut().cast();
        // SAFETY: `watch` outlives `stream`, and only `on_progress` reads it.
        check(unsafe {
            (self.f.progress)(stream.stream, on_progress, PROGRESS_PERIODICALLY, context)
        })?;
        // SAFETY: the item and the stream are live; the size is the one of the item.
        check(unsafe { (self.f.download)(item.ptr(), size, stream.stream) })?;
        // SAFETY: see above.
        if let Err(error) = check(unsafe { (self.f.download_complete)(item.ptr()) }) {
            tracing::warn!(%error, "the camera did not confirm the end of the transfer");
        }
        let (mut data, mut length) = (null_mut(), 0u64);
        // SAFETY: both calls write one value about the live stream.
        unsafe {
            check((self.f.stream_pointer)(stream.stream, &raw mut data))?;
            check((self.f.stream_length)(stream.stream, &raw mut length))?;
        }
        let length = usize::try_from(length).map_err(|_| EdsError::INTERNAL)?;
        if data.is_null() || length == 0 {
            return Err(EdsError::INTERNAL);
        }
        // SAFETY: the stream owns `length` initialized bytes at `data` until its release, which
        // happens after `sink` returned.
        sink(unsafe { std::slice::from_raw_parts(data.cast::<u8>(), length) });
        Ok(())
    }

    fn cancel_download(&self, item: Ref) -> EdsResult<()> {
        // SAFETY: see above.
        check(unsafe { (self.f.download_cancel)(item.ptr()) })
    }
}

/// The COM apartment of the library's thread.
struct Apartment {
    #[cfg(windows)]
    entered: bool,
}

#[cfg(windows)]
impl Apartment {
    fn enter() -> Self {
        use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
        // SAFETY: the reserved argument is null; a success is balanced in `drop` on this thread.
        let result = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        Self {
            entered: result >= 0,
        }
    }
}

#[cfg(windows)]
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.entered {
            // SAFETY: balances the successful `CoInitializeEx` on this thread.
            unsafe { windows_sys::Win32::System::Com::CoUninitialize() };
        }
    }
}

#[cfg(not(windows))]
impl Apartment {
    fn enter() -> Self {
        Self {}
    }
}

#[cfg(windows)]
fn pump_messages() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WM_QUIT,
    };
    // SAFETY: `MSG` is a plain structure for which zero is valid, and it is live for all calls.
    unsafe {
        let mut message: MSG = std::mem::zeroed();
        // Bounded, so that recurring timers cannot starve the driver.
        for _ in 0..64 {
            if PeekMessageW(&raw mut message, null_mut(), 0, 0, PM_REMOVE) == 0 {
                break;
            }
            if message.message != WM_QUIT {
                TranslateMessage(&raw const message);
                DispatchMessageW(&raw const message);
            }
        }
    }
}

#[cfg(not(windows))]
fn pump_messages() {}

#[cfg(test)]
mod tests {
    use std::mem::{offset_of, size_of};
    use std::time::Duration;

    use super::*;

    #[test]
    fn structures_have_the_layout_of_the_library() {
        assert_eq!(size_of::<DeviceInfo>(), 520);
        assert_eq!(offset_of!(DeviceInfo, description), 256);
        assert_eq!(offset_of!(DeviceInfo, sub_type), 512);
        assert_eq!(size_of::<DirectoryItemInfo>(), 288);
        assert_eq!(offset_of!(DirectoryItemInfo, is_folder), 8);
        assert_eq!(offset_of!(DirectoryItemInfo, name), 20);
        assert_eq!(offset_of!(DirectoryItemInfo, format), 276);
        assert_eq!(size_of::<PropertyDesc>(), 524);
        assert_eq!(offset_of!(PropertyDesc, count), 8);
        assert_eq!(offset_of!(PropertyDesc, values), 12);
        assert_eq!(size_of::<Capacity>(), 12);
        assert_eq!(offset_of!(Capacity, reset), 8);
    }

    #[test]
    fn callbacks_only_collect_the_events_the_driver_needs() {
        // Other tests use a fake library, so the queue belongs to this test.
        let camera = Ref(0x1234);
        assert_eq!(on_object(0x204, Ref(7).ptr(), camera.ptr()), 0);
        assert_eq!(on_object(0x208, Ref(8).ptr(), camera.ptr()), 0);
        assert_eq!(on_property(0x101, PROP_ISO, 0, camera.ptr()), 0);
        assert_eq!(on_property(0x101, PROP_TV, 0, camera.ptr()), 0);
        assert_eq!(on_state(0x301, 0, camera.ptr()), 0);
        assert_eq!(on_state(0x302, 0, camera.ptr()), 0);
        assert_eq!(on_state(0x305, 0x8d01, camera.ptr()), 0);
        let events: Vec<_> = EVENTS.lock().drain(..).collect();
        assert_eq!(
            events,
            [
                (camera, Event::Transfer(Ref(8))),
                (camera, Event::PropertyChanged(PROP_ISO)),
                (camera, Event::Shutdown),
                (camera, Event::CaptureError(0x8d01)),
            ]
        );
    }

    #[test]
    fn the_progress_callback_stops_a_cancelled_or_late_transfer() {
        let cancel = AtomicBool::new(false);
        let mut watch = Watch {
            cancel: &cancel,
            deadline: Instant::now() + Duration::from_mins(1),
        };
        let run = |watch: &Watch<'_>| {
            let mut flag = 0;
            on_progress(
                50,
                std::ptr::from_ref(watch).cast_mut().cast(),
                &raw mut flag,
            );
            flag
        };
        assert_eq!(run(&watch), 0);
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(run(&watch), 1);
        cancel.store(false, Ordering::Relaxed);
        watch.deadline = Instant::now();
        assert_eq!(run(&watch), 1);
        assert_eq!(on_progress(50, null_mut(), null_mut()), 0);
    }

    #[test]
    fn names_end_at_the_first_zero() {
        assert_eq!(text(b"Canon EOS 550D\0garbage"), "Canon EOS 550D");
        assert_eq!(text(b" 0123 "), "0123");
    }
}
