// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/ToupTekAlike/ToupTekSDK/toupcam.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/ToupTekAlike/AltairSDK/altaircam.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/ToupTekAlike/MallinCamSDK/mallincam.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/ToupTekAlike/OgmaSDK/ogmacam.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/ToupTekAlike/OmegonSDK/omegonprocam.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/ToupTekAlike/RisingcamSDK/nncam.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/ToupTekAlike/SVBonySDK/svbonycam.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/ToupTekAlike/ToupTekSDK/toupcam.cs

//! Shared ABI for the validated ToupTek-family capture exports.

#![allow(unsafe_code)] // Resolves and calls the vendor ABI, including native frame writes.

use std::ffi::{CString, c_void};
mod controls;
pub(crate) use controls::Setting;
use std::fmt::Write as _;
use std::path::Path;
use std::ptr::{NonNull, null_mut};
use std::sync::Mutex;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::SensorType;
use ferrosky_sdk_zwo::Library;

use crate::ToupTekFamily;

const MAX_CAMERAS: usize = 128;
const ENUM_BYTES: usize = 512 * MAX_CAMERAS;
const MAX_PIXELS: usize = 128 * 1024 * 1024;
const FLAG_MONO: u64 = 0x10;
const FLAG_CG: u64 = 0x0400_0000;
const FLAG_CG_HDR: u64 = 0x0000_0008_0000_0000;
const FLAG_LOW_NOISE: u64 = 0x0000_0100_0000_0000;
const OPTION_CG: u32 = 0x19;
const OPTION_LOW_NOISE: u32 = 0x38;
const FLAG_TRIGGER_SOFTWARE: u64 = 0x0008_0000;
/// The device is a filter wheel.
pub(crate) const FLAG_FILTERWHEEL: u64 = 0x0000_1000_0000_0000;
/// The device is a focuser.
pub(crate) const FLAG_AUTOFOCUSER: u64 = 0x0002_0000_0000_0000;
/// Number of positions of a filter wheel.
pub(crate) const OPTION_FILTERWHEEL_SLOT: u32 = 0x48;
/// Position of a filter wheel: `-1` while it moves; writing `-1` calibrates it.
pub(crate) const OPTION_FILTERWHEEL_POSITION: u32 = 0x49;
const OPTION_RAW: u32 = 0x04;
const OPTION_BIT_DEPTH: u32 = 0x06;
const OPTION_TRIGGER: u32 = 0x0b;
const OPTION_BINNING: u32 = 0x17;
const OPTION_PIXEL_FORMAT: u32 = 0x1a;
const OPTION_UPSIDE_DOWN: u32 = 0x23;
const OPTION_FLUSH: u32 = 0x3d;
/// `TOUPCAM_FRAMEINFO_FLAG_SEQ`: the frame carries its sequence number.
const FRAME_HAS_SEQUENCE: u32 = 0x1;
const E_PENDING: i32 = 0x8000_000a_u32.cast_signed();
const E_TIMEOUT: i32 = 0x8001_011f_u32.cast_signed();

static ENUMERATION: Mutex<()> = Mutex::new(());

#[cfg(windows)]
type Unit = u16;
#[cfg(not(windows))]
type Unit = u8;

#[repr(C)]
struct ModelPrefix {
    _name: *const Unit,
    flags: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Entry {
    name: [Unit; 64],
    id: [Unit; 64],
    model: *const ModelPrefix,
}

const EMPTY_ENTRY: Entry = Entry {
    name: [0; 64],
    id: [0; 64],
    model: std::ptr::null(),
};

#[repr(C)]
#[derive(Default)]
struct NativeFrame {
    width: u32,
    height: u32,
    flag: u32,
    sequence: u32,
    timestamp: u64,
    shutter_sequence: u32,
    exposure_us: u32,
    exposure_gain: u16,
    black_level: u16,
}

const _: () = assert!(std::mem::offset_of!(Entry, model) == 128 * size_of::<Unit>());
const _: () = assert!(std::mem::offset_of!(NativeFrame, black_level) == 34);

type Handle = *mut c_void;
type Enumerate = unsafe extern "system" fn(*mut Entry) -> u32;
type Open = unsafe extern "system" fn(*const Unit) -> Handle;
type Close = unsafe extern "system" fn(Handle);
type OptionWrite = unsafe extern "system" fn(Handle, u32, i32) -> i32;
type OptionRead = unsafe extern "system" fn(Handle, u32, *mut i32) -> i32;
type Temperature = unsafe extern "system" fn(Handle, *mut i16) -> i32;
type Range = unsafe extern "system" fn(Handle, *mut u16, *mut u16, *mut u16) -> i32;
type ReadLevel = unsafe extern "system" fn(Handle, *mut u16) -> i32;
type WriteLevel = unsafe extern "system" fn(Handle, u16) -> i32;
type MaxSpeed = unsafe extern "system" fn(Handle) -> u32;
type AutoExposure = unsafe extern "system" fn(Handle, i32) -> i32;
type UIntWrite = unsafe extern "system" fn(Handle, u32) -> i32;
type Roi = unsafe extern "system" fn(Handle, u32, u32, u32, u32) -> i32;
type Dimensions = unsafe extern "system" fn(Handle, *mut i32, *mut i32) -> i32;
type RawFormat = unsafe extern "system" fn(Handle, *mut u32, *mut u32) -> i32;
type PixelSize = unsafe extern "system" fn(Handle, u32, *mut f32, *mut f32) -> i32;
type ExposureRange = unsafe extern "system" fn(Handle, *mut u32, *mut u32, *mut u32) -> i32;
type Callback = unsafe extern "system" fn(u32, *mut c_void);
type Start = unsafe extern "system" fn(Handle, Option<Callback>, *mut c_void) -> i32;
type Stop = unsafe extern "system" fn(Handle) -> i32;
type Trigger = unsafe extern "system" fn(Handle, u16) -> i32;
type Aaf = unsafe extern "system" fn(Handle, i32, i32, *mut i32) -> i32;
type Pull = unsafe extern "system" fn(Handle, *mut c_void, i32, i32, i32, *mut NativeFrame) -> i32;

pub(crate) struct Candidate {
    pub(crate) identity: String,
    pub(crate) name: String,
    id: [Unit; 64],
    flags: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct Format {
    flags: u64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) pixels: usize,
    pub(crate) bit_depth: u8,
    pub(crate) sensor: SensorType,
    pub(crate) pixel_size_um: f64,
    pub(crate) min_us: u32,
    pub(crate) max_us: u32,
}

/// Keep the SDK conversion indices stable. Ultra variants follow the normal modes.
impl Format {
    fn gain_modes(self) -> u32 {
        if self.flags & FLAG_CG_HDR != 0 {
            3
        } else if self.flags & FLAG_CG != 0 {
            2
        } else {
            1
        }
    }

    fn mode_count(self) -> u32 {
        let count = self.gain_modes()
            * if self.flags & FLAG_LOW_NOISE != 0 {
                2
            } else {
                1
            };
        if count == 1 { 0 } else { count }
    }

    pub(crate) fn readout_modes(self) -> Vec<String> {
        let gains = self.gain_modes();
        (0..self.mode_count())
            .map(|index| {
                if gains == 1 {
                    return if index == 0 { "Normal" } else { "Ultra mode" }.to_owned();
                }
                let gain = match index % gains {
                    0 => "Low conversion gain",
                    1 => "High conversion gain",
                    _ => "HDR",
                };
                if index < gains {
                    gain.to_owned()
                } else {
                    format!("{gain} + Ultra mode")
                }
            })
            .collect()
    }
}

/// A frame that was copied out of the SDK.
pub(crate) struct Pulled {
    /// Its number in the stream, if the camera gives one.
    pub(crate) sequence: Option<u32>,
}

/// Which of the listed devices to look for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    Camera,
    FilterWheel,
    Focuser,
}

impl Class {
    /// Whether a device with these capability flags belongs to this class.
    fn matches(self, flags: u64) -> bool {
        let accessory = flags & (FLAG_FILTERWHEEL | FLAG_AUTOFOCUSER);
        match self {
            Self::Camera => accessory == 0 && flags & FLAG_TRIGGER_SOFTWARE != 0,
            Self::FilterWheel => flags & FLAG_FILTERWHEEL != 0,
            Self::Focuser => flags & FLAG_AUTOFOCUSER != 0,
        }
    }
}

pub(crate) struct Sdk {
    _library: Option<Library>,
    /// Only libraries that drive focusers export it.
    aaf: Option<Aaf>,
    temperature: Option<Temperature>,
    gain_range: Option<Range>,
    gain: Option<ReadLevel>,
    set_gain: Option<WriteLevel>,
    max_speed: Option<MaxSpeed>,
    speed: Option<ReadLevel>,
    set_speed: Option<WriteLevel>,
    enumerate: Enumerate,
    open: Open,
    close: Close,
    put_option: OptionWrite,
    get_option: OptionRead,
    auto_exposure: AutoExposure,
    put_size: UIntWrite,
    roi: Roi,
    dimensions: Dimensions,
    raw_format: RawFormat,
    pixel_size: PixelSize,
    exposure_range: ExposureRange,
    exposure: UIntWrite,
    start: Start,
    stop: Stop,
    trigger: Trigger,
    pull: Pull,
    handle: Option<NonNull<c_void>>,
    format: Option<Format>,
    streaming: bool,
}

impl Sdk {
    pub(crate) fn load(path: &Path, family: ToupTekFamily) -> DeviceResult<Self> {
        let library = Library::load(path)?;
        macro_rules! resolve {
            ($suffix:literal, $ty:ty) => {{
                let name = CString::new(format!("{}_{}", family.prefix(), $suffix))
                    .map_err(|_| DeviceError::invalid("invalid ToupTek-family export name"))?;
                // SAFETY: the allowlisted family exports have the corresponding C signatures.
                unsafe { library.resolve::<$ty>(&name)? }
            }};
        }
        macro_rules! optional {
            ($suffix:literal, $ty:ty) => {{
                let name = CString::new(format!("{}_{}", family.prefix(), $suffix))
                    .map_err(|_| DeviceError::invalid("invalid camera export name"))?;
                // SAFETY: the family exports use these C signatures when present.
                unsafe { library.resolve::<$ty>(&name) }.ok()
            }};
        }
        let aaf = CString::new(format!("{}_AAF", family.prefix()))
            .ok()
            // SAFETY: the family export has this C signature.
            .and_then(|name| unsafe { library.resolve::<Aaf>(&name) }.ok());
        Ok(Self {
            aaf,
            temperature: optional!("get_Temperature", Temperature),
            gain_range: optional!("get_ExpoAGainRange", Range),
            gain: optional!("get_ExpoAGain", ReadLevel),
            set_gain: optional!("put_ExpoAGain", WriteLevel),
            max_speed: optional!("get_MaxSpeed", MaxSpeed),
            speed: optional!("get_Speed", ReadLevel),
            set_speed: optional!("put_Speed", WriteLevel),
            enumerate: resolve!("EnumV2", Enumerate),
            open: resolve!("Open", Open),
            close: resolve!("Close", Close),
            put_option: resolve!("put_Option", OptionWrite),
            get_option: resolve!("get_Option", OptionRead),
            auto_exposure: resolve!("put_AutoExpoEnable", AutoExposure),
            put_size: resolve!("put_eSize", UIntWrite),
            roi: resolve!("put_Roi", Roi),
            dimensions: resolve!("get_FinalSize", Dimensions),
            raw_format: resolve!("get_RawFormat", RawFormat),
            pixel_size: resolve!("get_PixelSize", PixelSize),
            exposure_range: resolve!("get_ExpTimeRange", ExposureRange),
            exposure: resolve!("put_ExpoTime", UIntWrite),
            start: resolve!("StartPullModeWithCallback", Start),
            stop: resolve!("Stop", Stop),
            trigger: resolve!("Trigger", Trigger),
            pull: resolve!("PullImageV3", Pull),
            _library: Some(library),
            handle: None,
            format: None,
            streaming: false,
        })
    }

    pub(crate) fn inventory(&self, class: Class) -> DeviceResult<Vec<Candidate>> {
        let _guard = ENUMERATION.lock().map_err(|_| {
            DeviceError::new(ErrorKind::Internal, "ToupTek inventory lock was poisoned")
        })?;
        let mut entries = vec![EMPTY_ENTRY; ENUM_BYTES.div_ceil(size_of::<Entry>())];
        // SAFETY: storage is aligned for the native device struct and at least as large as
        // the vendor wrapper's documented EnumV2 buffer, with initialized entries.
        let count = unsafe { (self.enumerate)(entries.as_mut_ptr()) };
        let count = usize::try_from(count).map_err(|_| invalid("enumeration count"))?;
        if count > MAX_CAMERAS {
            return Err(invalid("enumeration count"));
        }
        Ok(entries[..count]
            .iter()
            .filter_map(|entry| {
                // SAFETY: a non-null model prefix belongs to the loaded SDK. Copy its flags
                // before the next enumeration can replace the vendor's inventory.
                let flags = unsafe { entry.model.as_ref() }?.flags;
                let id = units(&entry.id);
                if !class.matches(flags) || id.is_empty() || id.len() == entry.id.len() {
                    return None;
                }
                Some(Candidate {
                    identity: identity(id),
                    name: camera_name(&entry.name),
                    id: entry.id,
                    flags,
                })
            })
            .collect())
    }

    pub(crate) fn connect(&mut self, identity: &str) -> DeviceResult<()> {
        if self.handle.is_some() {
            return Ok(());
        }
        let candidate = self.open_identity(identity, Class::Camera)?;
        match self.configure(candidate) {
            Ok(format) => {
                self.format = Some(format);
                Ok(())
            }
            Err(error) => {
                self.disconnect();
                Err(error)
            }
        }
    }

    /// Open a filter wheel or focuser; nothing to configure.
    pub(crate) fn connect_accessory(&mut self, identity: &str, class: Class) -> DeviceResult<()> {
        if self.handle.is_none() {
            self.open_identity(identity, class)?;
        }
        Ok(())
    }

    /// Open the device of this class with this identity and return its capability flags.
    fn open_identity(&mut self, identity: &str, class: Class) -> DeviceResult<u64> {
        let candidate = self
            .inventory(class)?
            .into_iter()
            .find(|camera| camera.identity == identity)
            .ok_or_else(|| {
                DeviceError::new(
                    ErrorKind::NotFound,
                    "ToupTek device is no longer advertised",
                )
            })?;
        // SAFETY: the camera ID is the complete NUL-terminated native array supplied by EnumV2.
        let handle = unsafe { (self.open)(candidate.id.as_ptr()) };
        self.handle = Some(NonNull::new(handle).ok_or_else(|| {
            DeviceError::new(
                ErrorKind::Driver,
                "ToupTek SDK could not open the selected device",
            )
        })?);
        Ok(candidate.flags)
    }

    /// One call of the focuser interface: `value` in, the answer out.
    pub(crate) fn aaf(&self, action: i32, value: i32) -> DeviceResult<i32> {
        let aaf = self
            .aaf
            .ok_or_else(|| DeviceError::not_supported("this SDK library drives no focuser"))?;
        let mut answer = 0;
        // SAFETY: the handle is open and the output is a writable C integer.
        check("command the focuser", unsafe {
            aaf(self.handle()?, action, value, &raw mut answer)
        })?;
        Ok(answer)
    }

    fn configure(&self, flags: u64) -> DeviceResult<Format> {
        let handle = self.handle()?;
        // SAFETY: the handle is open. Resolution index zero selects full sensor readout.
        check("select full resolution", unsafe {
            (self.put_size)(handle, 0)
        })?;
        // SAFETY: zero ROI resets any vendor-side crop.
        check("reset ROI", unsafe { (self.roi)(handle, 0, 0, 0, 0) })?;
        for (option, value) in [
            (OPTION_RAW, 1),
            (OPTION_BIT_DEPTH, 1),
            (OPTION_BINNING, 1),
            (OPTION_UPSIDE_DOWN, 0),
            (OPTION_TRIGGER, 1),
        ] {
            self.option(option, value)?;
        }
        // SAFETY: the open handle takes one integer mode. Zero disables auto-exposure.
        check("disable automatic exposure", unsafe {
            (self.auto_exposure)(handle, 0)
        })?;
        let (width, height, pixels) = self.dimensions()?;
        let (mut fourcc, mut bit_depth) = (0, 0);
        // SAFETY: both outputs are initialized writable native unsigned integers.
        check("read raw format", unsafe {
            (self.raw_format)(handle, &raw mut fourcc, &raw mut bit_depth)
        })?;
        let bit_depth = u8::try_from(bit_depth)
            .ok()
            .filter(|bits| (9..=16).contains(bits))
            .ok_or_else(|| DeviceError::not_supported("ToupTek RAW in a 16-bit pixel container"))?;
        let pixel_format = unpacked_pixel_format(bit_depth)?;
        if self.option_value(OPTION_PIXEL_FORMAT)? != pixel_format {
            self.option(OPTION_PIXEL_FORMAT, pixel_format)?;
            if self.option_value(OPTION_PIXEL_FORMAT)? != pixel_format {
                return Err(invalid("unpacked RAW pixel format"));
            }
        }
        let sensor = sensor(flags, fourcc)?;
        let (mut min_us, mut max_us, mut default_us) = (0, 0, 0);
        // SAFETY: all three outputs are initialized writable native unsigned integers.
        check("read exposure range", unsafe {
            (self.exposure_range)(
                handle,
                &raw mut min_us,
                &raw mut max_us,
                &raw mut default_us,
            )
        })?;
        if min_us == 0 || min_us > max_us {
            return Err(invalid("exposure range"));
        }
        let (mut x, mut y) = (0.0_f32, 0.0_f32);
        // SAFETY: both outputs are initialized writable floats and zero is the full-size index.
        let pixel_code = unsafe { (self.pixel_size)(handle, 0, &raw mut x, &raw mut y) };
        let pixel_size_um = if pixel_code >= 0 && x.is_finite() && x > 0.0 {
            f64::from(x)
        } else {
            0.0
        };
        Ok(Format {
            flags,
            width,
            height,
            pixels,
            bit_depth,
            sensor,
            pixel_size_um,
            min_us,
            max_us,
        })
    }

    pub(crate) fn format(&self) -> DeviceResult<Format> {
        self.format.ok_or_else(DeviceError::not_connected)
    }

    pub(crate) fn readout(&self) -> DeviceResult<Option<u32>> {
        let format = self.format()?;
        if format.mode_count() == 0 {
            return Ok(None);
        }
        let gains = format.gain_modes();
        let value = |option, limit| {
            u32::try_from(self.option_value(option)?)
                .ok()
                .filter(|v| *v < limit)
                .ok_or_else(|| {
                    DeviceError::new(ErrorKind::Internal, "unexpected SDK readout value")
                })
        };
        let gain = if gains > 1 {
            value(OPTION_CG, gains)?
        } else {
            0
        };
        let ultra = if format.flags & FLAG_LOW_NOISE != 0 {
            value(OPTION_LOW_NOISE, 2)?
        } else {
            0
        };
        Ok(Some(ultra * gains + gain))
    }

    pub(crate) fn set_readout(&mut self, mode: u32) -> DeviceResult<()> {
        let format = self.format()?;
        if mode >= format.mode_count() {
            return Err(DeviceError::invalid("unsupported camera readout mode"));
        }
        let old = self
            .readout()?
            .ok_or_else(|| DeviceError::not_supported("camera readout"))?;
        if old == mode {
            return Ok(());
        }
        self.stop_pull()?;
        let gains = format.gain_modes();
        let gain_changed = old % gains != mode % gains;
        if gain_changed {
            self.option(OPTION_CG, (mode % gains).cast_signed())?;
        }
        if old / gains != mode / gains
            && let Err(error) = self.option(OPTION_LOW_NOISE, (mode / gains).cast_signed())
        {
            if gain_changed {
                self.option(OPTION_CG, (old % gains).cast_signed())?;
            }
            return Err(error);
        }
        if self.readout()? != Some(mode) {
            return Err(DeviceError::new(
                ErrorKind::Internal,
                "camera did not apply the readout mode",
            ));
        }
        Ok(())
    }

    pub(crate) fn begin(&mut self, exposure_us: u32) -> DeviceResult<()> {
        let format = self.format()?;
        let handle = self.handle()?;
        if !self.streaming {
            self.option(OPTION_TRIGGER, 1)?;
            // SAFETY: callbacks are disabled. The worker polls the SDK's pull deque instead.
            check("start pull stream", unsafe {
                (self.start)(handle, None, null_mut())
            })?;
            self.streaming = true;
        }
        let (width, height, _) = self.dimensions()?;
        if (width, height) != (format.width, format.height) {
            return Err(invalid("stream dimensions changed after opening"));
        }
        // Flush stale native frames before arming. Pull streams restarted after cancellation
        // have an empty deque even if an older SDK does not implement the flush option.
        if let Err(error) = self.option(OPTION_FLUSH, 3)
            && error.kind != ErrorKind::NotSupported
        {
            return Err(error);
        }
        // SAFETY: the open handle takes one integer exposure in microseconds.
        check("set exposure time", unsafe {
            (self.exposure)(handle, exposure_us)
        })?;
        // SAFETY: a count of one starts exactly one exposure in software-trigger mode.
        check("trigger exposure", unsafe { (self.trigger)(handle, 1) })
    }

    /// Copy the next frame into `pixels`; `None` while there is none.
    pub(crate) fn pull(&self, pixels: &mut [u16]) -> DeviceResult<Option<Pulled>> {
        let format = self.format()?;
        if pixels.len() != format.pixels || !self.streaming {
            return Err(invalid("frame buffer"));
        }
        let mut frame = NativeFrame::default();
        // SAFETY: the owned stream uses fixed full-frame dimensions and RAW with 16-bit
        // storage. pixels covers the entire image, row pitch -1 uses contiguous rows, and
        // frame has the native V3 layout. The write completes before the call returns.
        let code = unsafe {
            (self.pull)(
                self.handle()?,
                pixels.as_mut_ptr().cast(),
                0,
                16,
                -1,
                &raw mut frame,
            )
        };
        if matches!(code, E_PENDING | E_TIMEOUT) {
            return Ok(None);
        }
        check("pull image", code)?;
        if (frame.width, frame.height) != (format.width, format.height) {
            return Err(invalid("received frame dimensions"));
        }
        Ok(Some(Pulled {
            sequence: (frame.flag & FRAME_HAS_SEQUENCE != 0).then_some(frame.sequence),
        }))
    }

    /// Run the camera in its video mode, one exposure after the other.
    pub(crate) fn begin_video(&mut self, exposure_us: u32) -> DeviceResult<()> {
        // The mode can only change while no pull stream runs.
        self.stop_pull()?;
        let handle = self.handle()?;
        self.option(OPTION_TRIGGER, 0)?;
        // SAFETY: the open handle takes one integer exposure in microseconds.
        let started = check("set exposure time", unsafe {
            (self.exposure)(handle, exposure_us)
        })
        .and_then(|()| {
            // SAFETY: callbacks are disabled. The worker polls the SDK's pull deque instead.
            check("start video stream", unsafe {
                (self.start)(handle, None, null_mut())
            })
        });
        match started {
            Ok(()) => {
                self.streaming = true;
                Ok(())
            }
            Err(error) => {
                let _ = self.option(OPTION_TRIGGER, 1);
                Err(error)
            }
        }
    }

    /// Leave the video mode; the next exposure starts the software trigger again.
    pub(crate) fn end_video(&mut self) -> DeviceResult<()> {
        let stopped = self.stop_pull();
        if self.handle.is_none() {
            return stopped;
        }
        stopped.and(self.option(OPTION_TRIGGER, 1))
    }

    fn stop_pull(&mut self) -> DeviceResult<()> {
        if !self.streaming {
            return Ok(());
        }
        // SAFETY: this is the still-open handle used to start the stream.
        let stopped = check("stop pull stream", unsafe { (self.stop)(self.handle()?) });
        if stopped.is_err() {
            self.disconnect();
        }
        self.streaming = false;
        stopped
    }

    pub(crate) fn cancel(&mut self) -> DeviceResult<()> {
        if !self.streaming {
            return Ok(());
        }
        let handle = self.handle()?;
        // SAFETY: count zero cancels a running trigger on the open camera. Stop discards
        // the stream's pending results before a future start can deliver a new frame.
        let cancelled = check("cancel software trigger", unsafe {
            (self.trigger)(handle, 0)
        });
        self.stop_pull().and(cancelled)
    }

    pub(crate) fn disconnect(&mut self) {
        if let Some(handle) = self.handle.take() {
            // SAFETY: Close ends streaming and releases the one owned camera handle.
            unsafe { (self.close)(handle.as_ptr()) };
        }
        self.streaming = false;
        self.format = None;
    }

    fn dimensions(&self) -> DeviceResult<(u32, u32, usize)> {
        let (mut width, mut height) = (0_i32, 0_i32);
        // SAFETY: both outputs are writable C integers owned by this worker.
        check("read frame dimensions", unsafe {
            (self.dimensions)(self.handle()?, &raw mut width, &raw mut height)
        })?;
        frame_size(width, height)
    }

    pub(crate) fn option(&self, option: u32, value: i32) -> DeviceResult<()> {
        // SAFETY: the SDK takes one option code and one native signed integer by value.
        check("configure camera option", unsafe {
            (self.put_option)(self.handle()?, option, value)
        })
    }

    pub(crate) fn option_value(&self, option: u32) -> DeviceResult<i32> {
        let mut value = 0;
        // SAFETY: the output points to a writable C integer owned by the caller.
        check("read camera option", unsafe {
            (self.get_option)(self.handle()?, option, &raw mut value)
        })?;
        Ok(value)
    }

    fn handle(&self) -> DeviceResult<Handle> {
        self.handle
            .map(NonNull::as_ptr)
            .ok_or_else(DeviceError::not_connected)
    }
}

impl Drop for Sdk {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn units(raw: &[Unit]) -> &[Unit] {
    &raw[..raw.iter().position(|unit| *unit == 0).unwrap_or(raw.len())]
}

fn identity(id: &[Unit]) -> String {
    id.iter()
        .fold(String::with_capacity(id.len() * 4), |mut identity, unit| {
            let _ = write!(identity, "{unit:04x}");
            identity
        })
}

#[cfg(windows)]
fn camera_name(name: &[Unit]) -> String {
    String::from_utf16_lossy(units(name))
}

#[cfg(not(windows))]
fn camera_name(name: &[Unit]) -> String {
    String::from_utf8_lossy(units(name)).into_owned()
}

fn frame_size(width: i32, height: i32) -> DeviceResult<(u32, u32, usize)> {
    let width = u32::try_from(width).map_err(|_| invalid("width"))?;
    let height = u32::try_from(height).map_err(|_| invalid("height"))?;
    let pixels = usize::try_from(u64::from(width) * u64::from(height))
        .ok()
        .filter(|pixels| (1..=MAX_PIXELS).contains(pixels))
        .ok_or_else(|| invalid("pixel count"))?;
    Ok((width, height, pixels))
}

fn sensor(flags: u64, fourcc: u32) -> DeviceResult<SensorType> {
    if flags & FLAG_MONO != 0 {
        return Ok(SensorType::Monochrome);
    }
    match &fourcc.to_le_bytes() {
        b"RGGB" => Ok(SensorType::Rggb),
        b"BGGR" => Ok(SensorType::Bggr),
        b"GBRG" => Ok(SensorType::Gbrg),
        b"GRBG" => Ok(SensorType::Grbg),
        _ => Err(DeviceError::not_supported(
            "the camera's ToupTek RAW mosaic",
        )),
    }
}

fn unpacked_pixel_format(bit_depth: u8) -> DeviceResult<i32> {
    match bit_depth {
        10 => Ok(1),
        11 => Ok(13),
        12 => Ok(2),
        14 => Ok(3),
        16 => Ok(4),
        _ => Err(DeviceError::not_supported(
            "ToupTek RAW in a 16-bit pixel container",
        )),
    }
}

fn check(operation: &str, status: i32) -> DeviceResult<()> {
    if status >= 0 {
        return Ok(());
    }
    let kind = match status.cast_unsigned() {
        0x8000_4001 => ErrorKind::NotSupported,
        0x8007_0057 => ErrorKind::InvalidArgument,
        0x8007_001f => ErrorKind::Disconnected,
        0x8007_00aa => ErrorKind::Busy,
        0x8001_011f => ErrorKind::Timeout,
        _ => ErrorKind::Driver,
    };
    Err(DeviceError::new(
        kind,
        format!(
            "ToupTek {operation} failed (0x{:08x})",
            status.cast_unsigned()
        ),
    ))
}

fn invalid(what: &str) -> DeviceError {
    DeviceError::new(
        ErrorKind::Driver,
        format!("ToupTek SDK returned invalid {what}"),
    )
}

/// The SDK functions of one opened mono camera, answered by the calling thread.
#[cfg(test)]
pub(crate) mod fake {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        static GAIN: Cell<i32> = const { Cell::new(0) };
        static ULTRA: Cell<i32> = const { Cell::new(0) };
        /// The trigger option: 0 is the video mode, 1 the software trigger.
        pub(crate) static TRIGGER: Cell<i32> = const { Cell::new(-1) };
        pub(crate) static REMOVED: Cell<bool> = const { Cell::new(false) };
        static POLLS: Cell<u32> = const { Cell::new(0) };
        /// The wheel's slot count, its position and how many reads still say "moving".
        static WHEEL: Cell<(i32, i32, u32)> = const { Cell::new((5, 0, 0)) };
        /// The focuser's position and target.
        static FOCUSER: Cell<(i32, i32)> = const { Cell::new((100, 100)) };
    }

    unsafe extern "system" fn enumerate(_: *mut Entry) -> u32 {
        0
    }
    unsafe extern "system" fn open(_: *const Unit) -> Handle {
        null_mut()
    }
    unsafe extern "system" fn close(_: Handle) {}
    unsafe extern "system" fn put_option(_: Handle, option: u32, value: i32) -> i32 {
        if option == OPTION_TRIGGER {
            TRIGGER.set(value);
        }
        let (slots, position, _) = WHEEL.get();
        match option {
            OPTION_CG => GAIN.set(value),
            OPTION_LOW_NOISE => ULTRA.set(value),
            OPTION_FILTERWHEEL_SLOT => WHEEL.set((value, position, 0)),
            // Calibration (-1) and every move take two reads.
            OPTION_FILTERWHEEL_POSITION => {
                let target = if value < 0 { 0 } else { value & 0xff };
                WHEEL.set((slots, target, 2));
            }
            _ => {}
        }
        0
    }
    unsafe extern "system" fn get_option(_: Handle, option: u32, value: *mut i32) -> i32 {
        let (slots, position, moving) = WHEEL.get();
        let answer = match option {
            OPTION_CG => GAIN.get(),
            OPTION_LOW_NOISE => ULTRA.get(),
            OPTION_FILTERWHEEL_SLOT => slots,
            OPTION_FILTERWHEEL_POSITION if moving > 0 => {
                WHEEL.set((slots, position, moving - 1));
                -1
            }
            OPTION_FILTERWHEEL_POSITION => position,
            _ => return -1,
        };
        // SAFETY: the caller passes a writable integer.
        unsafe { *value = answer };
        0
    }
    unsafe extern "system" fn aaf(_: Handle, action: i32, value: i32, answer: *mut i32) -> i32 {
        let (position, target) = FOCUSER.get();
        let result = match action {
            0x01 => {
                FOCUSER.set((position, value));
                0
            }
            0x02 => position,
            0x14 => 215,
            // Each question moves 100 steps on.
            0x16 => {
                let next = position + (target - position).clamp(-100, 100);
                FOCUSER.set((next, target));
                i32::from(next != target)
            }
            0x17 => {
                FOCUSER.set((position, position));
                0
            }
            0x1c => 30_000,
            _ => return -1,
        };
        // SAFETY: the caller passes a writable integer.
        unsafe { *answer = result };
        0
    }
    unsafe extern "system" fn auto_exposure(_: Handle, _: i32) -> i32 {
        0
    }
    unsafe extern "system" fn uint(_: Handle, _: u32) -> i32 {
        0
    }
    unsafe extern "system" fn roi(_: Handle, _: u32, _: u32, _: u32, _: u32) -> i32 {
        0
    }
    unsafe extern "system" fn dimensions(_: Handle, width: *mut i32, height: *mut i32) -> i32 {
        // SAFETY: the caller passes two writable integers.
        unsafe { (*width, *height) = (8, 4) };
        0
    }
    unsafe extern "system" fn raw_format(_: Handle, _: *mut u32, _: *mut u32) -> i32 {
        -1
    }
    unsafe extern "system" fn pixel_size(_: Handle, _: u32, _: *mut f32, _: *mut f32) -> i32 {
        -1
    }
    unsafe extern "system" fn range(_: Handle, _: *mut u32, _: *mut u32, _: *mut u32) -> i32 {
        -1
    }
    unsafe extern "system" fn start(_: Handle, _: Option<Callback>, _: *mut c_void) -> i32 {
        0
    }
    unsafe extern "system" fn stop(_: Handle) -> i32 {
        0
    }
    unsafe extern "system" fn trigger(_: Handle, _: u16) -> i32 {
        0
    }
    unsafe extern "system" fn pull(
        _: Handle,
        _: *mut c_void,
        _: i32,
        _: i32,
        _: i32,
        frame: *mut NativeFrame,
    ) -> i32 {
        if REMOVED.get() {
            return 0x8007_001f_u32.cast_signed();
        }
        POLLS.set(POLLS.get() + 1);
        match POLLS.get() {
            1 => E_PENDING,
            // The second frame skips three sequence numbers.
            n => {
                // SAFETY: the caller passes a writable frame description.
                unsafe {
                    *frame = NativeFrame {
                        width: 8,
                        height: 4,
                        flag: FRAME_HAS_SEQUENCE,
                        sequence: if n == 2 { 10 } else { 14 },
                        ..NativeFrame::default()
                    };
                }
                0
            }
        }
    }

    pub(crate) fn sdk() -> Sdk {
        Sdk {
            _library: None,
            aaf: Some(aaf),
            temperature: None,
            gain_range: None,
            gain: None,
            set_gain: None,
            max_speed: None,
            speed: None,
            set_speed: None,
            enumerate,
            open,
            close,
            put_option,
            get_option,
            auto_exposure,
            put_size: uint,
            roi,
            dimensions,
            raw_format,
            pixel_size,
            exposure_range: range,
            exposure: uint,
            start,
            stop,
            trigger,
            pull,
            handle: Some(NonNull::<u64>::dangling().cast()),
            format: Some(Format {
                flags: 0,
                width: 8,
                height: 4,
                pixels: 32,
                bit_depth: 12,
                sensor: SensorType::Monochrome,
                pixel_size_um: 3.76,
                min_us: 100,
                max_us: 1_000_000,
            }),
            streaming: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_advertised_camera_options_are_exposed_and_round_trip() {
        for (flags, count) in [
            (0, 0),
            (FLAG_CG, 2),
            (FLAG_LOW_NOISE, 2),
            (FLAG_CG | FLAG_LOW_NOISE, 4),
            (FLAG_CG | FLAG_CG_HDR | FLAG_LOW_NOISE, 6),
        ] {
            let mut sdk = fake::sdk();
            sdk.format.as_mut().unwrap().flags = flags;
            let modes = sdk.format().unwrap().readout_modes();
            assert_eq!(modes.len(), count as usize);
            assert!(sdk.set_readout(count).is_err());
            if count == 0 {
                assert_eq!(sdk.readout().unwrap(), None);
            }
            if count == 4 {
                assert_eq!(modes[3], "High conversion gain + Ultra mode");
            }
            for mode in (0..count).rev() {
                sdk.set_readout(mode).unwrap();
                assert_eq!(sdk.readout().unwrap(), Some(mode));
            }
        }
    }

    #[test]
    fn checked_frame_size_matches_contiguous_raw_storage_bounds() {
        assert_eq!(frame_size(6248, 4176).unwrap(), (6248, 4176, 26_091_648));
        assert!(frame_size(i32::MAX, i32::MAX).is_err());
        assert!(frame_size(0, 200).is_err());
        assert!(frame_size(-1, 200).is_err());
    }

    #[test]
    fn devices_are_told_apart_by_their_flags() {
        let camera = FLAG_TRIGGER_SOFTWARE;
        assert!(Class::Camera.matches(camera) && !Class::FilterWheel.matches(camera));
        assert!(Class::FilterWheel.matches(FLAG_FILTERWHEEL));
        assert!(!Class::Camera.matches(FLAG_FILTERWHEEL | camera));
        assert!(Class::Focuser.matches(FLAG_AUTOFOCUSER) && !Class::Focuser.matches(camera));
    }

    #[test]
    fn distinguishes_raw_bayer_order_and_opaque_camera_ids() {
        assert_eq!(
            sensor(0, u32::from_le_bytes(*b"BGGR")).unwrap(),
            SensorType::Bggr
        );
        assert_eq!(sensor(FLAG_MONO, 0).unwrap(), SensorType::Monochrome);
        assert!(sensor(0, 0).is_err());
        assert_eq!(identity(&[65, 58, 255]), "0041003a00ff");
        assert_eq!(unpacked_pixel_format(12).unwrap(), 2);
        assert!(unpacked_pixel_format(8).is_err());
    }
}
