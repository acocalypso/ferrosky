// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Read camera RAW files with an optional host-installed `LibRaw` library.
//!
//! This crate contains the dynamic loader, C ABI calls and borrowed `LibRaw` image
//! buffers. The host supplies the native library.

#![allow(unsafe_code)]

use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use libloading::Library;
use std::ffi::{c_char, c_int, c_uint, c_void};
use std::io::{self, Read};
use std::path::Path;
use std::ptr::NonNull;
use std::sync::Mutex;
use std::time::Duration;

const MAX_INPUT_BYTES: u64 = 512 * 1024 * 1024;
const MAX_PIXELS: usize = 64 * 1024 * 1024;

// The platform library may be installed without reentrant support.
static DECODE_LOCK: Mutex<()> = Mutex::new(());

// Prefixes of the repr(C) records declared by LibRaw 0.21 and 0.22.
// The dynamic version check precedes all field access. The remaining fields
// belong to LibRaw and are never interpreted by this module.
#[repr(C)]
struct ContextPrefix {
    image: *const [u16; 4],
    sizes: SizesPrefix,
}

// `libraw_image_sizes_t` begins with these fields and contains a `double`,
// which gives the whole record 8-byte alignment on every target.
#[repr(C, align(8))]
struct SizesPrefix {
    raw_height: u16,
    raw_width: u16,
    height: u16,
    width: u16,
    top_margin: u16,
    left_margin: u16,
}

#[repr(C)]
struct ParametersPrefix {
    guard: [c_char; 4],
    make: [c_char; 64],
    model: [c_char; 64],
    software: [c_char; 64],
    normalized_make: [c_char; 64],
    normalized_model: [c_char; 64],
    maker_index: c_uint,
    raw_count: c_uint,
    dng_version: c_uint,
    is_foveon: c_uint,
    colors: c_int,
    filters: c_uint,
    xtrans: [[c_char; 6]; 6],
    xtrans_abs: [[c_char; 6]; 6],
    color_description: [c_char; 5],
}

#[repr(C)]
struct CapturePrefix {
    iso_speed: f32,
    shutter: f32,
    aperture: f32,
    focal_length: f32,
}

type Init = unsafe extern "C" fn(c_uint) -> *mut ContextPrefix;
type Close = unsafe extern "C" fn(*mut ContextPrefix);
type OpenBuffer = unsafe extern "C" fn(*mut ContextPrefix, *mut c_void, usize) -> c_int;
type Query = unsafe extern "C" fn(*mut ContextPrefix) -> c_int;
type ColorAt = unsafe extern "C" fn(*mut ContextPrefix, c_int, c_int) -> c_int;
type GetParameters = unsafe extern "C" fn(*mut ContextPrefix) -> *const ParametersPrefix;
type GetCapture = unsafe extern "C" fn(*mut ContextPrefix) -> *const CapturePrefix;
type Void = unsafe extern "C" fn(*mut ContextPrefix);
type Version = unsafe extern "C" fn() -> c_int;

/// A `LibRaw` decoder loaded on demand by the host.
pub struct RawDecoder {
    _library: Library,
    init: Init,
    close: Close,
    open_buffer: OpenBuffer,
    unpack: Query,
    to_image: Query,
    width: Query,
    height: Query,
    raw_width: Query,
    raw_height: Query,
    maximum: Query,
    color_at: ColorAt,
    parameters: GetParameters,
    capture: GetCapture,
    subtract_black: Option<Void>,
}

/// Where the visible area lies inside the full sensor readout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawGeometry {
    /// Full readout width including optical-black margins.
    pub raw_width: u32,
    /// Full readout height including optical-black margins.
    pub raw_height: u32,
    /// Columns of masked pixels left of the visible area.
    pub left_margin: u32,
    /// Rows of masked pixels above the visible area.
    pub top_margin: u32,
}

/// An undemosaiced image and available camera metadata.
#[derive(Debug)]
pub struct DecodedRaw {
    /// Active-area samples for a monochrome or Bayer sensor.
    pub frame: RawFrame,
    /// Camera manufacturer reported by `LibRaw`.
    pub camera_make: String,
    /// Camera model reported by `LibRaw`.
    pub camera_model: String,
    /// Position of the visible area in the sensor readout. The frame holds
    /// only the visible area, so `bayer_offset` is relative to its first pixel.
    pub geometry: RawGeometry,
    /// Common black level in ADU before any subtraction, when reported.
    pub black_level: Option<u32>,
    /// Saturation level in ADU as reported by the file.
    pub white_level: u32,
    /// Capture ISO, when known.
    pub iso_speed: Option<f32>,
    /// Lens aperture f-number, when known.
    pub aperture: Option<f32>,
    /// Lens focal length in millimetres, when known.
    pub focal_length_mm: Option<f32>,
}

struct Context<'a> {
    ptr: NonNull<ContextPrefix>,
    decoder: &'a RawDecoder,
}

impl Drop for Context<'_> {
    fn drop(&mut self) {
        // SAFETY: The unique context was allocated by this still-loaded library.
        unsafe { (self.decoder.close)(self.ptr.as_ptr()) }
    }
}

impl RawDecoder {
    /// Load an explicit absolute library path or a known system `LibRaw` name.
    ///
    /// Windows requires an explicit path. The `LibRaw` 0.21 and 0.22 ABI
    /// families are supported.
    pub fn load(path: Option<&Path>) -> io::Result<Self> {
        let library = platform::load(path)?;
        let version: Version = symbol(&library, b"libraw_versionNumber\0")?;
        // SAFETY: This stable, argument-free C function is exported by LibRaw.
        let version = unsafe { version() };
        if !matches!(version >> 8, 21 | 22) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "LibRaw 0.21 or 0.22 is required",
            ));
        }
        Ok(Self {
            init: symbol(&library, b"libraw_init\0")?,
            close: symbol(&library, b"libraw_close\0")?,
            open_buffer: symbol(&library, b"libraw_open_buffer\0")?,
            unpack: symbol(&library, b"libraw_unpack\0")?,
            to_image: symbol(&library, b"libraw_raw2image\0")?,
            width: symbol(&library, b"libraw_get_iwidth\0")?,
            height: symbol(&library, b"libraw_get_iheight\0")?,
            raw_width: symbol(&library, b"libraw_get_raw_width\0")?,
            raw_height: symbol(&library, b"libraw_get_raw_height\0")?,
            maximum: symbol(&library, b"libraw_get_color_maximum\0")?,
            color_at: symbol(&library, b"libraw_COLOR\0")?,
            parameters: symbol(&library, b"libraw_get_iparams\0")?,
            capture: symbol(&library, b"libraw_get_imgother\0")?,
            subtract_black: symbol(&library, b"libraw_subtract_black\0").ok(),
            _library: library,
        })
    }

    /// Decode active-area monochrome or binary-pattern Bayer samples without
    /// white balance, demosaicing, or transfer-curve conversion.
    ///
    /// This is a blocking operation. The encoded bytes stay owned until the
    /// native context closes and dimensions are checked before unpacking.
    pub fn decode(&self, source: impl Read, pool: &FramePool) -> io::Result<DecodedRaw> {
        let _decode = DECODE_LOCK
            .lock()
            .map_err(|_| io::Error::other("LibRaw decoder lock poisoned"))?;
        let mut input = Vec::new();
        source.take(MAX_INPUT_BYTES + 1).read_to_end(&mut input)?;
        if input.is_empty() || input.len() as u64 > MAX_INPUT_BYTES {
            return Err(invalid("invalid or oversized RAW file"));
        }
        // SAFETY: The library handle outlives this API call and the returned context.
        let ptr = NonNull::new(unsafe { (self.init)(0) })
            .ok_or_else(|| io::Error::other("failed to allocate a LibRaw decoder"))?;
        let context = Context { ptr, decoder: self };
        // SAFETY: The context and writable input bytes remain live throughout decode.
        check(
            unsafe { (self.open_buffer)(ptr.as_ptr(), input.as_mut_ptr().cast(), input.len()) },
            "identify",
        )?;
        context.dimensions(self.raw_width, self.raw_height)?;
        context.dimensions(self.width, self.height)?;
        // Validate the sensor layout before native image allocations.
        context.mosaic(context.parameters()?)?;
        // SAFETY: Identification succeeded and the context still owns the input data stream.
        check(unsafe { (self.unpack)(ptr.as_ptr()) }, "unpack")?;
        context.dimensions(self.width, self.height)?;
        // SAFETY: Unpack succeeded for the supported geometry and sensor layout.
        check(
            unsafe { (self.to_image)(ptr.as_ptr()) },
            "extract active area",
        )?;
        context.read(pool)
    }
}

impl Context<'_> {
    fn dimensions(&self, width: Query, height: Query) -> io::Result<(u32, u32, usize)> {
        // SAFETY: The function pointers and initialized context are from one library.
        let (width, height) = unsafe { (width(self.ptr.as_ptr()), height(self.ptr.as_ptr())) };
        let width = u32::try_from(width).map_err(io::Error::other)?;
        let height = u32::try_from(height).map_err(io::Error::other)?;
        let length = (width as usize)
            .checked_mul(height as usize)
            .filter(|length| (1..=MAX_PIXELS).contains(length))
            .ok_or_else(|| invalid("invalid or oversized RAW dimensions"))?;
        Ok((width, height, length))
    }

    fn parameters(&self) -> io::Result<&ParametersPrefix> {
        // SAFETY: The version was checked and the getter borrows the record
        // from this live context. The immutable reference cannot outlive it.
        let parameters = unsafe { (self.decoder.parameters)(self.ptr.as_ptr()).as_ref() };
        parameters.ok_or_else(|| invalid("LibRaw did not supply camera parameters"))
    }

    fn color_at(&self, row: c_int, column: c_int) -> io::Result<usize> {
        // SAFETY: This is a valid Bayer context and coordinates come from its pattern.
        let color = unsafe { (self.decoder.color_at)(self.ptr.as_ptr(), row, column) };
        usize::try_from(color)
            .ok()
            .filter(|&color| color < 4)
            .ok_or_else(|| invalid("invalid LibRaw color index"))
    }

    fn mosaic(&self, params: &ParametersPrefix) -> io::Result<(SensorType, [usize; 4])> {
        if params.colors == 1 && params.filters == 0 {
            return Ok((SensorType::Monochrome, [0; 4]));
        }
        if params.filters < 1000 || params.is_foveon != 0 {
            return Err(unsupported_color());
        }
        let indices = [
            self.color_at(0, 0)?,
            self.color_at(0, 1)?,
            self.color_at(1, 0)?,
            self.color_at(1, 1)?,
        ];
        for row in 2_u8..8 {
            for column in 0_u8..2 {
                let index = usize::from((row & 1) * 2 + column);
                if self.color_at(i32::from(row), i32::from(column))? != indices[index] {
                    return Err(unsupported_color());
                }
            }
        }
        let pattern = indices.map(|index| params.color_description[index].to_ne_bytes()[0]);
        let sensor = match &pattern {
            b"RGGB" => SensorType::Rggb,
            b"BGGR" => SensorType::Bggr,
            b"GBRG" => SensorType::Gbrg,
            b"GRBG" => SensorType::Grbg,
            b"GRGB" => SensorType::Grgb,
            b"GBGR" => SensorType::Gbgr,
            b"RGBG" => SensorType::Rgbg,
            b"BGRG" => SensorType::Bgrg,
            _ => return Err(unsupported_color()),
        };
        Ok((sensor, indices))
    }

    fn read(&self, pool: &FramePool) -> io::Result<DecodedRaw> {
        let (width, height, len) = self.dimensions(self.decoder.width, self.decoder.height)?;
        let parameters = self.parameters()?;
        let (sensor_type, pattern) = self.mosaic(parameters)?;
        // SAFETY: raw2image succeeded, so this validated prefix contains an active-area
        // buffer of iwidth × iheight pixels. Its lifetime is bound to the context.
        let image = unsafe { self.ptr.as_ref().image };
        if image.is_null() {
            return Err(invalid("LibRaw did not produce sensor samples"));
        }
        // SAFETY: The source belongs to this live context and covers the checked geometry.
        let pixels = unsafe { std::slice::from_raw_parts(image, len) };
        let mut output = pool.acquire(len);
        let width_usize = width as usize;
        for (row, samples) in pixels.chunks_exact(width_usize).enumerate() {
            let row_pattern = &pattern[(row & 1) * 2..];
            let start = row * width_usize;
            for (column, value) in output.as_mut_slice()[start..start + width_usize]
                .iter_mut()
                .enumerate()
            {
                *value = samples[column][row_pattern[column & 1]];
            }
        }
        // SAFETY: These getters borrow initialized values from the live context.
        let maximum = unsafe { (self.decoder.maximum)(self.ptr.as_ptr()) };
        let capture = unsafe { (self.decoder.capture)(self.ptr.as_ptr()).as_ref() };
        // LibRaw has no black-level getter. Subtracting black lowers the reported
        // maximum by exactly that level. The samples were copied above, so the
        // native buffer may change.
        let black_level = self.decoder.subtract_black.and_then(|subtract| {
            // SAFETY: The context holds a successfully extracted image.
            unsafe { subtract(self.ptr.as_ptr()) };
            let after = unsafe { (self.decoder.maximum)(self.ptr.as_ptr()) };
            u32::try_from(maximum.checked_sub(after)?)
                .ok()
                .filter(|&level| level > 0)
        });
        let white_level = u32::try_from(maximum).unwrap_or(0);
        let depth = u16::try_from(maximum)
            .ok()
            .filter(|&value| value != 0)
            .map_or(16, |value| u8::try_from(value.ilog2() + 1).unwrap_or(16));
        // SAFETY: The size record is the validated prefix of this live context.
        let sizes = unsafe { &self.ptr.as_ref().sizes };
        let exposure_duration = capture
            .and_then(|item| Duration::try_from_secs_f32(item.shutter).ok())
            .unwrap_or_default();
        let field = |get: fn(&CapturePrefix) -> f32| {
            capture
                .map(get)
                .filter(|value| value.is_finite() && *value > 0.0)
        };
        Ok(DecodedRaw {
            frame: RawFrame {
                width,
                height,
                bit_depth: depth,
                pixels: output.freeze(),
                sensor_type,
                bayer_offset: (0, 0),
                exposure_start: jiff::Timestamp::UNIX_EPOCH,
                exposure_duration,
            },
            geometry: RawGeometry {
                raw_width: u32::from(sizes.raw_width),
                raw_height: u32::from(sizes.raw_height),
                left_margin: u32::from(sizes.left_margin),
                top_margin: u32::from(sizes.top_margin),
            },
            black_level,
            white_level,
            camera_make: camera_string(&parameters.make),
            camera_model: camera_string(&parameters.model),
            iso_speed: field(|item| item.iso_speed),
            aperture: field(|item| item.aperture),
            focal_length_mm: field(|item| item.focal_length),
        })
    }
}

fn symbol<T: Copy>(library: &Library, name: &[u8]) -> io::Result<T> {
    // SAFETY: Only declared LibRaw C symbols are loaded. Their types are specified at
    // each call site and their owning handle remains in RawDecoder.
    unsafe { library.get::<T>(name) }
        .map(|value| *value)
        .map_err(io::Error::other)
}

fn camera_string(value: &[c_char]) -> String {
    let bytes: Vec<u8> = value
        .iter()
        .take_while(|&&byte| byte != 0)
        .map(|byte| byte.to_ne_bytes()[0])
        .collect();
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

fn check(result: c_int, stage: &str) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(invalid(&format!(
            "LibRaw could not {stage} (code {result})"
        )))
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn unsupported_color() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "RAW sensor must be monochrome or 2×2 Bayer",
    )
}

mod platform {
    use super::{Library, Path, io};

    pub(super) fn load(path: Option<&Path>) -> io::Result<Library> {
        if let Some(path) = path {
            if !path.is_absolute() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "LibRaw path must be absolute",
                ));
            }
            return load_explicit(path);
        }
        load_system()
    }

    #[cfg(windows)]
    fn load_explicit(path: &Path) -> io::Result<Library> {
        use libloading::os::windows::{
            LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
            Library as WindowsLibrary,
        };
        // SAFETY: This is the host administrator's absolute path. The explicit flags
        // restrict dependency search to the DLL's own folder and secure system locations.
        unsafe {
            WindowsLibrary::load_with_flags(
                path,
                LOAD_LIBRARY_SEARCH_DEFAULT_DIRS | LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
            )
        }
        .map(Library::from)
        .map_err(io::Error::other)
    }

    #[cfg(not(windows))]
    fn load_explicit(path: &Path) -> io::Result<Library> {
        // SAFETY: The path is an explicit host administrator configuration.
        unsafe { Library::new(path) }.map_err(io::Error::other)
    }

    #[cfg(target_os = "linux")]
    const SYSTEM_NAMES: &[&str] = &[
        "libraw_r.so.24",
        "libraw_r.so.23",
        "libraw_r.so",
        "libraw.so.24",
        "libraw.so.23",
        "libraw.so",
    ];
    // Homebrew installs below /opt/homebrew (Apple silicon) or /usr/local (Intel).
    #[cfg(target_os = "macos")]
    const SYSTEM_NAMES: &[&str] = &[
        "libraw_r.dylib",
        "libraw.dylib",
        "/opt/homebrew/lib/libraw_r.dylib",
        "/opt/homebrew/lib/libraw.dylib",
        "/usr/local/lib/libraw_r.dylib",
        "/usr/local/lib/libraw.dylib",
    ];
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    const SYSTEM_NAMES: &[&str] = &[];

    #[cfg(windows)]
    fn load_system() -> io::Result<Library> {
        // Windows has no system LibRaw: accept a `libraw.dll` shipped beside the daemon.
        let beside = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("libraw.dll")))
            .filter(|path| path.is_file());
        match beside {
            Some(path) => load_explicit(&path),
            None => Err(not_found()),
        }
    }

    #[cfg(not(windows))]
    fn load_system() -> io::Result<Library> {
        for name in SYSTEM_NAMES {
            // SAFETY: Only platform LibRaw library names are resolved by the system loader.
            if let Ok(library) = unsafe { Library::new(*name) } {
                return Ok(library);
            }
        }
        Err(not_found())
    }

    fn not_found() -> io::Error {
        io::Error::new(
            io::ErrorKind::NotFound,
            "LibRaw not found; set files.raw_library to its absolute path",
        )
    }
}
