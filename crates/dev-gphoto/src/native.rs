// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/GPSDK/GPSDK.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyCamera/GPCamera.cs

//! Dynamic loading and C ABI of `libgphoto2` and `libgphoto2_port`.

#![allow(unsafe_code)] // The library is loaded at run time and called through its C ABI here only.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_float, c_int, c_ulong, c_void};
use std::mem::MaybeUninit;
use std::ptr::{NonNull, null, null_mut};
use std::sync::OnceLock;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use libloading::Library;
use parking_lot::Mutex;

use crate::io::{Backend, CameraEvent, CameraFile, CameraIo, Detected, GpError, GpResult};
use crate::settings::parse_toggle;

/// Pairs of `libgphoto2` and `libgphoto2_port` from the same installation.
#[cfg(target_os = "linux")]
const LIBRARIES: &[(&str, &str)] = &[
    ("libgphoto2.so.6", "libgphoto2_port.so.12"),
    ("libgphoto2.so", "libgphoto2_port.so"),
];
// Homebrew installs below /opt/homebrew (Apple silicon) or /usr/local (Intel).
#[cfg(target_os = "macos")]
const LIBRARIES: &[(&str, &str)] = &[
    ("libgphoto2.6.dylib", "libgphoto2_port.12.dylib"),
    (
        "/opt/homebrew/lib/libgphoto2.6.dylib",
        "/opt/homebrew/lib/libgphoto2_port.12.dylib",
    ),
    (
        "/opt/homebrew/lib/libgphoto2.dylib",
        "/opt/homebrew/lib/libgphoto2_port.dylib",
    ),
    (
        "/usr/local/lib/libgphoto2.6.dylib",
        "/usr/local/lib/libgphoto2_port.12.dylib",
    ),
    (
        "/usr/local/lib/libgphoto2.dylib",
        "/usr/local/lib/libgphoto2_port.dylib",
    ),
];
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const LIBRARIES: &[(&str, &str)] = &[];

const MAX_FILE_BYTES: usize = 512 * 1024 * 1024;

const CAPTURE_IMAGE: c_int = 0;
const FILE_TYPE_NORMAL: c_int = 1;
const EVENT_TIMEOUT: c_int = 1;
const EVENT_FILE_ADDED: c_int = 2;
const DEVICE_STILL_CAMERA: c_int = 0;
const WIDGET_RANGE: c_int = 3;
const WIDGET_TOGGLE: c_int = 4;
const WIDGET_DATE: c_int = 8;

type Object = *mut c_void;

/// `CameraFilePath`
#[repr(C)]
struct FilePath {
    name: [c_char; 128],
    folder: [c_char; 1024],
}

/// `CameraAbilities`: only the device type is read. The room at the end is larger than the
/// reserved fields of the public header.
#[repr(C)]
struct Abilities {
    model: [c_char; 128],
    /// Status, port, 64 speeds, 3 operation masks and 5 USB numbers.
    numbers: [c_int; 74],
    library: [c_char; 1024],
    id: [c_char; 1024],
    device_type: c_int,
    reserved: [c_int; 32],
}

unsafe extern "C" {
    /// The C library's `free`, for event data that `libgphoto2` allocated with `malloc`.
    fn free(pointer: *mut c_void);
}

macro_rules! main {
    ($main:ident, $port:ident) => {
        $main
    };
}
macro_rules! port {
    ($main:ident, $port:ident) => {
        $port
    };
}
macro_rules! api {
    ($($library:ident $name:ident: fn($($argument:ty),*) $(-> $result:ty)?;)*) => {
        /// The used functions. The libraries stay loaded until the process ends, because their
        /// camera and port modules are not made for unloading.
        struct Api {
            $($name: unsafe extern "C" fn($($argument),*) $(-> $result)?,)*
            _libraries: [Library; 2],
        }

        impl Api {
            fn resolve(main: Library, port: Library) -> Result<Self, libloading::Error> {
                $(
                    // SAFETY: the declared type is the C prototype of this public function, and
                    // the library is stored beside the function pointer.
                    let $name = *unsafe {
                        $library!(main, port)
                            .get::<unsafe extern "C" fn($($argument),*) $(-> $result)?>(
                                concat!(stringify!($name), "\0").as_bytes(),
                            )
                    }?;
                )*
                Ok(Self { $($name,)* _libraries: [main, port] })
            }
        }
    };
}

api! {
    main gp_context_new: fn() -> Object;
    main gp_context_unref: fn(Object);
    main gp_library_version: fn(c_int) -> *const *const c_char;
    main gp_camera_new: fn(*mut Object) -> c_int;
    main gp_camera_free: fn(Object) -> c_int;
    main gp_camera_init: fn(Object, Object) -> c_int;
    main gp_camera_exit: fn(Object, Object) -> c_int;
    main gp_camera_set_port_info: fn(Object, Object) -> c_int;
    main gp_camera_capture: fn(Object, c_int, *mut FilePath, Object) -> c_int;
    main gp_camera_wait_for_event: fn(Object, c_int, *mut c_int, *mut Object, Object) -> c_int;
    main gp_camera_file_get:
        fn(Object, *const c_char, *const c_char, c_int, Object, Object) -> c_int;
    main gp_camera_file_delete: fn(Object, *const c_char, *const c_char, Object) -> c_int;
    main gp_camera_autodetect: fn(Object, Object) -> c_int;
    main gp_camera_get_single_config: fn(Object, *const c_char, *mut Object, Object) -> c_int;
    main gp_camera_set_single_config: fn(Object, *const c_char, Object, Object) -> c_int;
    main gp_list_new: fn(*mut Object) -> c_int;
    main gp_list_free: fn(Object) -> c_int;
    main gp_list_get_name: fn(Object, c_int, *mut *const c_char) -> c_int;
    main gp_list_get_value: fn(Object, c_int, *mut *const c_char) -> c_int;
    main gp_abilities_list_new: fn(*mut Object) -> c_int;
    main gp_abilities_list_free: fn(Object) -> c_int;
    main gp_abilities_list_load: fn(Object, Object) -> c_int;
    main gp_abilities_list_lookup_model: fn(Object, *const c_char) -> c_int;
    main gp_abilities_list_get_abilities: fn(Object, c_int, *mut Abilities) -> c_int;
    main gp_widget_get_type: fn(Object, *mut c_int) -> c_int;
    main gp_widget_get_value: fn(Object, *mut c_void) -> c_int;
    main gp_widget_set_value: fn(Object, *const c_void) -> c_int;
    main gp_widget_count_choices: fn(Object) -> c_int;
    main gp_widget_get_choice: fn(Object, c_int, *mut *const c_char) -> c_int;
    main gp_widget_free: fn(Object) -> c_int;
    main gp_file_new: fn(*mut Object) -> c_int;
    main gp_file_free: fn(Object) -> c_int;
    main gp_file_get_data_and_size: fn(Object, *mut *const c_char, *mut c_ulong) -> c_int;
    port gp_port_info_list_new: fn(*mut Object) -> c_int;
    port gp_port_info_list_free: fn(Object) -> c_int;
    port gp_port_info_list_load: fn(Object) -> c_int;
    port gp_port_info_list_lookup_path: fn(Object, *const c_char) -> c_int;
    port gp_port_info_list_get_info: fn(Object, c_int, *mut Object) -> c_int;
}

static API: OnceLock<Api> = OnceLock::new();
/// Autodetection, opening and closing load and list plug-in modules, which is not thread-safe.
static MODULES: Mutex<()> = Mutex::new(());

fn load(main: &str, port: &str) -> Result<Api, libloading::Error> {
    // SAFETY: loading runs only the initialisers of the system's own gphoto2 library.
    let port = unsafe { Library::new(port) }?;
    // SAFETY: as above.
    let main = unsafe { Library::new(main) }?;
    Api::resolve(main, port)
}

/// The loaded library. A missing one is looked for again at the next call, so that installing it
/// needs no restart.
fn api() -> DeviceResult<&'static Api> {
    if let Some(api) = API.get() {
        return Ok(api);
    }
    let mut detail = String::from("this platform is not supported");
    for (main, port) in LIBRARIES {
        match load(main, port) {
            Ok(api) => return Ok(API.get_or_init(|| api)),
            Err(error) => detail = error.to_string(),
        }
    }
    Err(DeviceError::new(
        ErrorKind::NotSupported,
        format!("libgphoto2 is not available: {detail}"),
    ))
}

/// Whether the library can be loaded.
pub(crate) fn installed() -> bool {
    api().is_ok()
}

fn check(result: c_int) -> GpResult<c_int> {
    if result < 0 {
        Err(GpError(result))
    } else {
        Ok(result)
    }
}

fn c_string(text: &str) -> GpResult<CString> {
    CString::new(text).map_err(|_| GpError::BAD_PARAMETERS)
}

/// Text of a fixed-size field, up to the first NUL.
fn field(bytes: &[c_char]) -> String {
    let bytes: Vec<u8> = bytes
        .iter()
        .take_while(|&&byte| byte != 0)
        .map(|byte| byte.to_ne_bytes()[0])
        .collect();
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

/// Copy a C string; NULL is empty.
///
/// # Safety
///
/// `text` is NULL or a NUL-terminated string that stays valid during the call.
unsafe fn copy_text(text: *const c_char) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: guaranteed by the caller.
    unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .into_owned()
}

/// Read the text entry `index` of a live list or widget.
///
/// # Safety
///
/// `read` is a function of the loaded library for this kind of object, which is live. The text it
/// returns belongs to the object.
unsafe fn entry(
    read: unsafe extern "C" fn(Object, c_int, *mut *const c_char) -> c_int,
    object: &Owned,
    index: c_int,
) -> GpResult<String> {
    let mut text = null();
    // SAFETY: guaranteed by the caller; the library checks the index.
    check(unsafe { read(object.get(), index, &raw mut text) })?;
    // SAFETY: the text belongs to the borrowed object and is copied at once.
    Ok(unsafe { copy_text(text) })
}

/// An owned object with the function that releases it.
struct Owned {
    object: NonNull<c_void>,
    release: unsafe extern "C" fn(Object) -> c_int,
}

impl Owned {
    /// Create an object with one of the `gp_*_new` functions.
    fn new(
        create: unsafe extern "C" fn(*mut Object) -> c_int,
        release: unsafe extern "C" fn(Object) -> c_int,
    ) -> GpResult<Self> {
        let mut object = null_mut();
        // SAFETY: `create` writes one new object into the valid pointer.
        check(unsafe { create(&raw mut object) })?;
        Self::adopt(object, release)
    }

    fn adopt(object: Object, release: unsafe extern "C" fn(Object) -> c_int) -> GpResult<Self> {
        let object = NonNull::new(object).ok_or(GpError(-3))?;
        Ok(Self { object, release })
    }

    fn get(&self) -> Object {
        self.object.as_ptr()
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the object is owned here and released once.
        unsafe { (self.release)(self.get()) };
    }
}

struct Context {
    api: &'static Api,
    object: NonNull<c_void>,
}

impl Context {
    fn new(api: &'static Api) -> GpResult<Self> {
        // SAFETY: the function takes no arguments and returns a new reference or NULL.
        let object = NonNull::new(unsafe { (api.gp_context_new)() }).ok_or(GpError(-3))?;
        Ok(Self { api, object })
    }

    fn get(&self) -> Object {
        self.object.as_ptr()
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: gives back the reference from `gp_context_new`.
        unsafe { (self.api.gp_context_unref)(self.get()) };
    }
}

/// The installed `libgphoto2`.
#[derive(Default)]
pub(crate) struct Native {
    /// Whether a detected model is a still camera. The list of all models is slow to load.
    still_cameras: Mutex<HashMap<String, bool>>,
}

impl Native {
    fn detect(&self, api: &'static Api) -> GpResult<Vec<Detected>> {
        let _modules = MODULES.lock();
        let context = Context::new(api)?;
        let list = Owned::new(api.gp_list_new, api.gp_list_free)?;
        // SAFETY: list and context are live objects of this library.
        let count = check(unsafe { (api.gp_camera_autodetect)(list.get(), context.get()) })?;
        let mut found = Vec::new();
        for index in 0..count {
            found.push(Detected {
                // SAFETY: a list function with a live list.
                model: unsafe { entry(api.gp_list_get_name, &list, index) }?,
                // SAFETY: as above.
                port: unsafe { entry(api.gp_list_get_value, &list, index) }?,
            });
        }
        let mut known = self.still_cameras.lock();
        if found.iter().any(|item| !known.contains_key(&item.model)) {
            match Models::load(api, &context) {
                Ok(models) => {
                    for item in &found {
                        known.insert(item.model.clone(), models.is_still_camera(&item.model));
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "cannot tell cameras from media players");
                }
            }
        }
        found.retain(|item| known.get(&item.model).copied().unwrap_or(true));
        Ok(found)
    }

    fn open_camera(api: &'static Api, path: &str) -> GpResult<NativeCamera> {
        let _modules = MODULES.lock();
        let ports = Owned::new(api.gp_port_info_list_new, api.gp_port_info_list_free)?;
        // SAFETY: the port list is live.
        check(unsafe { (api.gp_port_info_list_load)(ports.get()) })?;
        let path = c_string(path)?;
        // SAFETY: the port list is live and the path is NUL-terminated.
        let index =
            check(unsafe { (api.gp_port_info_list_lookup_path)(ports.get(), path.as_ptr()) })?;
        let mut info = null_mut();
        // SAFETY: the index is from this list. The information belongs to the list.
        check(unsafe { (api.gp_port_info_list_get_info)(ports.get(), index, &raw mut info) })?;
        let context = Context::new(api)?;
        let camera = Owned::new(api.gp_camera_new, api.gp_camera_free)?;
        // SAFETY: the camera copies the information, which is live until `ports` is dropped.
        check(unsafe { (api.gp_camera_set_port_info)(camera.get(), info) })?;
        // SAFETY: camera and context are live.
        check(unsafe { (api.gp_camera_init)(camera.get(), context.get()) })?;
        Ok(NativeCamera {
            api,
            camera,
            context,
        })
    }
}

impl Backend for Native {
    fn autodetect(&self) -> DeviceResult<Vec<Detected>> {
        self.detect(api()?)
            .map_err(|error| error.during("search for cameras"))
    }

    fn open(&self, port: &str) -> DeviceResult<Box<dyn CameraIo>> {
        let camera =
            Self::open_camera(api()?, port).map_err(|error| error.during("open the camera"))?;
        Ok(Box::new(camera))
    }

    fn version(&self) -> String {
        let Ok(api) = api() else {
            return String::new();
        };
        // SAFETY: returns NULL or a static NULL-terminated array of static strings, the first of
        // which is the version number.
        unsafe {
            let lines = (api.gp_library_version)(0);
            if lines.is_null() {
                String::new()
            } else {
                copy_text(*lines).trim().chars().take(100).collect()
            }
        }
    }
}

/// The list of all supported models.
struct Models {
    api: &'static Api,
    list: Owned,
}

impl Models {
    fn load(api: &'static Api, context: &Context) -> GpResult<Self> {
        let list = Owned::new(api.gp_abilities_list_new, api.gp_abilities_list_free)?;
        // SAFETY: list and context are live.
        check(unsafe { (api.gp_abilities_list_load)(list.get(), context.get()) })?;
        Ok(Self { api, list })
    }

    /// `true` for unknown models, too.
    fn is_still_camera(&self, model: &str) -> bool {
        self.device_type(model)
            .map_or(true, |device_type| device_type == DEVICE_STILL_CAMERA)
    }

    fn device_type(&self, model: &str) -> GpResult<c_int> {
        let model = c_string(model)?;
        // SAFETY: the list is live and the name is NUL-terminated.
        let index = check(unsafe {
            (self.api.gp_abilities_list_lookup_model)(self.list.get(), model.as_ptr())
        })?;
        let mut abilities = MaybeUninit::<Abilities>::zeroed();
        // SAFETY: the index is from this list and the buffer is at least as large as the record
        // of the public header.
        check(unsafe {
            (self.api.gp_abilities_list_get_abilities)(
                self.list.get(),
                index,
                abilities.as_mut_ptr(),
            )
        })?;
        // SAFETY: every field is an integer or an array of integers, so that zeroed memory and
        // whatever the library wrote are valid values.
        Ok(unsafe { abilities.assume_init_ref() }.device_type)
    }
}

/// An initialised camera. The fields are dropped in order: the camera before its context.
struct NativeCamera {
    api: &'static Api,
    camera: Owned,
    context: Context,
}

impl Drop for NativeCamera {
    fn drop(&mut self) {
        let _modules = MODULES.lock();
        // SAFETY: the camera was initialised and is still live; it is freed afterwards.
        let result = unsafe { (self.api.gp_camera_exit)(self.camera.get(), self.context.get()) };
        if let Err(error) = check(result) {
            tracing::warn!(%error, "closing the camera failed");
        }
    }
}

impl NativeCamera {
    fn widget(&self, name: &CStr) -> GpResult<Owned> {
        let mut widget = null_mut();
        // SAFETY: camera and context are live, the name is NUL-terminated. The caller owns the
        // returned widget.
        check(unsafe {
            (self.api.gp_camera_get_single_config)(
                self.camera.get(),
                name.as_ptr(),
                &raw mut widget,
                self.context.get(),
            )
        })?;
        Owned::adopt(widget, self.api.gp_widget_free)
    }

    fn widget_type(&self, widget: &Owned) -> GpResult<c_int> {
        let mut kind = 0;
        // SAFETY: the widget is live.
        check(unsafe { (self.api.gp_widget_get_type)(widget.get(), &raw mut kind) })?;
        Ok(kind)
    }

    /// Read a widget value of the C type that belongs to the widget's type.
    ///
    /// # Safety
    ///
    /// `T` is `c_float` for a range, `c_int` for a toggle or date, and `*const c_char` for every
    /// other type.
    unsafe fn read<T>(&self, widget: &Owned, mut value: T) -> GpResult<T> {
        // SAFETY: the widget is live and `value` has the type the library writes.
        check(unsafe { (self.api.gp_widget_get_value)(widget.get(), (&raw mut value).cast()) })?;
        Ok(value)
    }

    /// Write a widget value.
    ///
    /// # Safety
    ///
    /// `value` points to a `c_float` for a range, to a `c_int` for a toggle or date, and to a
    /// NUL-terminated string for every other type.
    unsafe fn write(&self, widget: &Owned, value: *const c_void) -> GpResult<()> {
        // SAFETY: the widget is live and the caller guarantees the type; the value is copied.
        check(unsafe { (self.api.gp_widget_set_value)(widget.get(), value) }).map(|_| ())
    }
}

/// Event data allocated by the library.
struct EventData(Object);

impl Drop for EventData {
    fn drop(&mut self) {
        // SAFETY: the data was allocated with `malloc` or is NULL, which `free` accepts.
        unsafe { free(self.0) };
    }
}

impl CameraIo for NativeCamera {
    fn get(&mut self, name: &str) -> GpResult<String> {
        let widget = self.widget(&c_string(name)?)?;
        let kind = self.widget_type(&widget)?;
        // SAFETY: each branch reads the C type documented for the widget type. The text belongs
        // to the live widget and is copied at once.
        unsafe {
            Ok(match kind {
                WIDGET_RANGE => self.read(&widget, c_float::default())?.to_string(),
                // A toggle is 0, 1, or 2 when the camera does not tell its state.
                WIDGET_TOGGLE | WIDGET_DATE => self.read(&widget, c_int::default())?.to_string(),
                _ => copy_text(self.read(&widget, null::<c_char>())?),
            })
        }
    }

    fn choices(&mut self, name: &str) -> GpResult<Vec<String>> {
        let widget = self.widget(&c_string(name)?)?;
        // SAFETY: the widget is live.
        let count = check(unsafe { (self.api.gp_widget_count_choices)(widget.get()) })?;
        let mut choices = Vec::new();
        for index in 0..count {
            // SAFETY: a widget function with a live widget.
            let text = unsafe { entry(self.api.gp_widget_get_choice, &widget, index) }?;
            if !text.is_empty() {
                choices.push(text);
            }
        }
        if choices.is_empty() {
            return Err(GpError::NOT_SUPPORTED);
        }
        Ok(choices)
    }

    fn set(&mut self, name: &str, value: &str) -> GpResult<()> {
        let name = c_string(name)?;
        let widget = self.widget(&name)?;
        match self.widget_type(&widget)? {
            WIDGET_TOGGLE => {
                let value = c_int::from(parse_toggle(value).ok_or(GpError::BAD_PARAMETERS)?);
                // SAFETY: a toggle takes a `c_int`.
                unsafe { self.write(&widget, (&raw const value).cast()) }?;
            }
            WIDGET_RANGE => {
                let value: c_float = value.trim().parse().map_err(|_| GpError::BAD_PARAMETERS)?;
                // SAFETY: a range takes a `c_float`.
                unsafe { self.write(&widget, (&raw const value).cast()) }?;
            }
            WIDGET_DATE => {
                let value: c_int = value.trim().parse().map_err(|_| GpError::BAD_PARAMETERS)?;
                // SAFETY: a date takes a `c_int`.
                unsafe { self.write(&widget, (&raw const value).cast()) }?;
            }
            _ => {
                let value = c_string(value)?;
                // SAFETY: the other types take a string.
                unsafe { self.write(&widget, value.as_ptr().cast()) }?;
            }
        }
        // SAFETY: camera, widget and context are live and the name is NUL-terminated.
        check(unsafe {
            (self.api.gp_camera_set_single_config)(
                self.camera.get(),
                name.as_ptr(),
                widget.get(),
                self.context.get(),
            )
        })
        .map(|_| ())
    }

    fn capture(&mut self) -> GpResult<CameraFile> {
        let mut path = FilePath {
            name: [0; 128],
            folder: [0; 1024],
        };
        // SAFETY: camera and context are live and `path` is the record the library fills.
        check(unsafe {
            (self.api.gp_camera_capture)(
                self.camera.get(),
                CAPTURE_IMAGE,
                &raw mut path,
                self.context.get(),
            )
        })?;
        Ok(CameraFile {
            folder: field(&path.folder),
            name: field(&path.name),
        })
    }

    fn wait_event(&mut self, timeout: Duration) -> GpResult<CameraEvent> {
        let timeout = c_int::try_from(timeout.as_millis()).unwrap_or(c_int::MAX);
        let mut kind = EVENT_TIMEOUT;
        let mut data = null_mut();
        // SAFETY: camera and context are live and both results point to local variables.
        let result = unsafe {
            (self.api.gp_camera_wait_for_event)(
                self.camera.get(),
                timeout,
                &raw mut kind,
                &raw mut data,
                self.context.get(),
            )
        };
        let data = EventData(data);
        check(result)?;
        Ok(match kind {
            EVENT_TIMEOUT => CameraEvent::Timeout,
            EVENT_FILE_ADDED if !data.0.is_null() => {
                // SAFETY: the data of this event is a `CameraFilePath`, live until `data` drops.
                let path = unsafe { &*data.0.cast::<FilePath>() };
                CameraEvent::FileAdded(CameraFile {
                    folder: field(&path.folder),
                    name: field(&path.name),
                })
            }
            _ => CameraEvent::Other,
        })
    }

    fn read_file(&mut self, file: &CameraFile, sink: &mut dyn FnMut(&[u8])) -> GpResult<()> {
        let (folder, name) = (c_string(&file.folder)?, c_string(&file.name)?);
        let buffer = Owned::new(self.api.gp_file_new, self.api.gp_file_free)?;
        // SAFETY: all objects are live and both strings are NUL-terminated.
        check(unsafe {
            (self.api.gp_camera_file_get)(
                self.camera.get(),
                folder.as_ptr(),
                name.as_ptr(),
                FILE_TYPE_NORMAL,
                buffer.get(),
                self.context.get(),
            )
        })?;
        let (mut data, mut size) = (null(), 0);
        // SAFETY: the file is live; the library writes a pointer into it and its length.
        check(unsafe {
            (self.api.gp_file_get_data_and_size)(buffer.get(), &raw mut data, &raw mut size)
        })?;
        let size = usize::try_from(size)
            .ok()
            .filter(|size| (1..=MAX_FILE_BYTES).contains(size))
            .ok_or(GpError::CORRUPTED)?;
        if data.is_null() {
            return Err(GpError::CORRUPTED);
        }
        // SAFETY: the library reported `size` bytes at `data`, which `buffer` owns.
        sink(unsafe { std::slice::from_raw_parts(data.cast(), size) });
        Ok(())
    }

    fn delete_file(&mut self, file: &CameraFile) -> GpResult<()> {
        let (folder, name) = (c_string(&file.folder)?, c_string(&file.name)?);
        // SAFETY: camera and context are live and both strings are NUL-terminated.
        check(unsafe {
            (self.api.gp_camera_file_delete)(
                self.camera.get(),
                folder.as_ptr(),
                name.as_ptr(),
                self.context.get(),
            )
        })
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_match_the_public_header() {
        assert_eq!(size_of::<FilePath>(), 1152);
        assert_eq!(std::mem::offset_of!(FilePath, folder), 128);
        assert_eq!(std::mem::offset_of!(Abilities, library), 128 + 74 * 4);
        assert_eq!(
            std::mem::offset_of!(Abilities, device_type),
            128 + 74 * 4 + 2048
        );
    }

    /// Runs against the installed library where there is one; needs no camera.
    #[test]
    fn a_missing_library_is_a_clear_error_and_an_installed_one_lists_cameras() {
        let native = Native::default();
        match native.autodetect() {
            Ok(cameras) => {
                assert_ne!(native.version(), "");
                eprintln!("libgphoto2 {}: {cameras:?}", native.version());
                assert!(native.open("usb:250,250").is_err());
            }
            Err(error) => {
                assert_eq!(error.kind, ErrorKind::NotSupported);
                assert!(error.message.starts_with("libgphoto2 is not available"));
                assert_eq!(native.version(), "");
            }
        }
    }
}
