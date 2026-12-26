// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

#![allow(unsafe_code)] // COM array descriptors and views remain local to the owning apartment.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{self, NonNull};
use std::slice;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, Pixels};
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayGetDim, SafeArrayGetElemsize, SafeArrayGetLBound,
    SafeArrayGetUBound, SafeArrayGetVartype, SafeArrayUnaccessData,
};
use windows::Win32::System::Variant::{
    VARENUM, VARIANT, VT_BSTR, VT_I2, VT_I4, VT_R4, VT_R8, VT_UI1, VT_UI2, VT_VARIANT,
};
use windows::core::BSTR;

use crate::dispatch::{ComValue, com_error, decode};

/// A copied COM Automation array with explicit bounds.
#[derive(Debug, Clone, PartialEq)]
pub struct Array {
    /// Dimensions in index order, beginning with the fastest-changing dimension.
    pub dimensions: Vec<ArrayDimension>,
    /// Values in native COM column-major storage order.
    pub data: ArrayData,
}

/// Lower bound and length of one Automation array dimension.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct ArrayDimension {
    /// First valid COM index in this dimension.
    pub lower: i32,
    /// Number of elements in this dimension.
    pub len: usize,
}

/// Supported Automation array element types.
#[derive(Debug, Clone, PartialEq)]
pub enum ArrayData {
    /// Unsigned bytes.
    Bytes(Vec<u8>),
    /// Unsigned 16-bit integers.
    U16(Vec<u16>),
    /// Signed 16-bit integers.
    I16(Vec<i16>),
    /// Signed 32-bit integers.
    I32(Vec<i32>),
    /// Single-precision values.
    F32(Vec<f32>),
    /// Double-precision values.
    F64(Vec<f64>),
    /// Unicode strings.
    Strings(Vec<String>),
    /// Per-element Automation values.
    Values(Vec<ComValue>),
}

/// Read an Automation array without retaining driver-owned data.
///
/// # Safety
///
/// The pointer must be null or refer to a live array owned by a COM variant on this apartment.
pub(crate) unsafe fn decode_array(array: *mut SAFEARRAY, expected: VARENUM) -> DeviceResult<Array> {
    // SAFETY: The caller guarantees that the array remains live through this copy.
    let (dimensions, len, locked) = unsafe { lock_array(array, expected)? };
    // SAFETY: The array is locked for the duration of the copy. The descriptor type was verified.
    let data = unsafe {
        match expected {
            VT_UI1 => ArrayData::Bytes(locked.read::<u8>(len)?.to_vec()),
            VT_UI2 => ArrayData::U16(locked.read::<u16>(len)?.to_vec()),
            VT_I2 => ArrayData::I16(locked.read::<i16>(len)?.to_vec()),
            VT_I4 => ArrayData::I32(locked.read::<i32>(len)?.to_vec()),
            VT_R4 => ArrayData::F32(locked.read::<f32>(len)?.to_vec()),
            VT_R8 => ArrayData::F64(locked.read::<f64>(len)?.to_vec()),
            VT_BSTR => ArrayData::Strings(
                locked
                    .read::<BSTR>(len)?
                    .iter()
                    .map(|text| text.display().to_string())
                    .collect(),
            ),
            VT_VARIANT => ArrayData::Values(
                locked
                    .read::<VARIANT>(len)?
                    .iter()
                    .map(|value| decode(value, false))
                    .collect::<DeviceResult<_>>()?,
            ),
            _ => {
                return Err(bad_array(&format!(
                    "unsupported element type {}",
                    expected.0
                )));
            }
        }
    };
    Ok(Array { dimensions, data })
}

/// Copy supported pixel types directly to a frame pool.
pub(crate) unsafe fn decode_frame(
    array: *mut SAFEARRAY,
    pixel_type: VARENUM,
    pool: &FramePool,
    expected: (u32, u32),
) -> DeviceResult<Pixels> {
    // SAFETY: The caller guarantees that the array is live for the duration of decode_frame.
    let (dimensions, len, locked) = unsafe { lock_array(array, pixel_type)? };
    let [width, height] = dimensions.as_slice() else {
        return Err(DeviceError::not_supported(
            "ASCOM images with more than one sample per pixel",
        ));
    };
    let width = u32::try_from(width.len).map_err(|_| bad_array("image width overflow"))?;
    let height = u32::try_from(height.len).map_err(|_| bad_array("image height overflow"))?;
    if len == 0 || (width, height) != expected {
        return Err(bad_array(&format!(
            "image dimensions {width}x{height} differ from requested {}x{}",
            expected.0, expected.1,
        )));
    }
    let mut pixels = pool.acquire(len);
    let out = pixels.as_mut_slice();
    // The native SAFEARRAY is column-major, and ASCOM numbers the axes as [X,Y], so
    // the leftmost X coordinate runs first, matching our horizontal pixel order.
    // SAFETY: The pixel buffers are interpreted only with their verified array element type.
    unsafe {
        match pixel_type {
            VT_UI1 => convert_pixels(out, locked.read::<u8>(len)?, |v| Ok(u16::from(*v)))?,
            VT_UI2 => out.copy_from_slice(locked.read::<u16>(len)?),
            VT_I2 => convert_pixels(out, locked.read::<i16>(len)?, |v| {
                check_pixel(i64::from(*v))
            })?,
            VT_I4 => convert_pixels(out, locked.read::<i32>(len)?, |v| {
                check_pixel(i64::from(*v))
            })?,
            VT_VARIANT => convert_pixels(out, locked.read::<VARIANT>(len)?, |v| {
                match decode(v, false)? {
                    ComValue::Short(value) => check_pixel(i64::from(value)),
                    ComValue::Int(value) => check_pixel(i64::from(value)),
                    ComValue::Long(value) => check_pixel(value),
                    ComValue::Unsigned(value) => u16::try_from(value).map_err(|_| invalid_pixel()),
                    _ => Err(bad_array("non-integer pixel")),
                }
            })?,
            _ => return Err(bad_array("unsupported pixel type")),
        }
    }
    Ok(pixels.freeze())
}

fn convert_pixels<T>(
    out: &mut [u16],
    input: &[T],
    convert: impl Fn(&T) -> DeviceResult<u16>,
) -> DeviceResult<()> {
    for (out, value) in out.iter_mut().zip(input) {
        *out = convert(value)?;
    }
    Ok(())
}

fn check_pixel(value: i64) -> DeviceResult<u16> {
    u16::try_from(value).map_err(|_| invalid_pixel())
}

fn invalid_pixel() -> DeviceError {
    DeviceError::not_supported("ASCOM image values outside the unsigned 16-bit pixel range")
}

unsafe fn lock_array(
    array: *mut SAFEARRAY,
    expected: VARENUM,
) -> DeviceResult<(Vec<ArrayDimension>, usize, LockedArray)> {
    let array = NonNull::new(array).ok_or_else(|| bad_array("null descriptor"))?;
    // SAFETY: The caller guarantees a live descriptor, and null pointers were excluded above.
    unsafe {
        let dimensions = (1..=SafeArrayGetDim(array.as_ptr()))
            .map(|axis| dimension(array, axis))
            .collect::<DeviceResult<Vec<_>>>()?;
        if dimensions.is_empty() {
            return Err(bad_array("missing dimensions"));
        }
        let len = dimensions
            .iter()
            .try_fold(1_usize, |total, dim| total.checked_mul(dim.len))
            .ok_or_else(|| bad_array("element count overflow"))?;
        let actual =
            SafeArrayGetVartype(array.as_ptr()).map_err(|error| bad_array(&error.message()))?;
        if actual != expected {
            return Err(bad_array("descriptor and variant element types differ"));
        }
        Ok((dimensions, len, LockedArray::new(array)?))
    }
}

unsafe fn dimension(array: NonNull<SAFEARRAY>, axis: u32) -> DeviceResult<ArrayDimension> {
    // SAFETY: The caller provides a live descriptor and axis within the array's rank.
    let (lower, upper) = unsafe {
        (
            SafeArrayGetLBound(array.as_ptr(), axis),
            SafeArrayGetUBound(array.as_ptr(), axis),
        )
    };
    let bound_error = |error: windows::core::Error| {
        com_error("reading COM array bounds", error.code(), &error.message())
    };
    let lower = lower.map_err(bound_error)?;
    let upper = upper.map_err(bound_error)?;
    let len = usize::try_from(i64::from(upper) - i64::from(lower) + 1)
        .map_err(|_| bad_array("invalid bounds"))?;
    Ok(ArrayDimension { lower, len })
}

struct LockedArray {
    array: NonNull<SAFEARRAY>,
    data: *mut c_void,
}

impl LockedArray {
    unsafe fn new(array: NonNull<SAFEARRAY>) -> DeviceResult<Self> {
        let mut data = ptr::null_mut();
        // SAFETY: The descriptor is live and data is writable.
        unsafe { SafeArrayAccessData(array.as_ptr(), &raw mut data) }
            .map_err(|error| com_error("locking COM array", error.code(), &error.message()))?;
        Ok(Self { array, data })
    }

    unsafe fn read<T>(&self, len: usize) -> DeviceResult<&[T]> {
        if len == 0 {
            return Ok(&[]);
        }
        // SAFETY: The descriptor remains live for the lifetime of the lock.
        let element_size = unsafe { SafeArrayGetElemsize(self.array.as_ptr()) } as usize;
        if element_size != size_of::<T>()
            || self.data.is_null()
            || !self.data.cast::<T>().is_aligned()
            || len > isize::MAX as usize / element_size
        {
            return Err(bad_array("invalid element layout"));
        }
        // SAFETY: The caller matches T to the element tag. AccessData provides len contiguous
        // values, kept live and locked by this guard. Alignment and total size were checked.
        Ok(unsafe { slice::from_raw_parts(self.data.cast::<T>(), len) })
    }
}

impl Drop for LockedArray {
    fn drop(&mut self) {
        // SAFETY: This guard was created only after a successful SafeArrayAccessData call.
        let _ = unsafe { SafeArrayUnaccessData(self.array.as_ptr()) };
    }
}

fn bad_array(detail: &str) -> DeviceError {
    DeviceError::new(ErrorKind::Driver, format!("invalid COM array: {detail}"))
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Com::SAFEARRAYBOUND;
    use windows::Win32::System::Ole::{SafeArrayCreate, SafeArrayDestroy, SafeArrayPutElement};

    use super::*;

    struct TestArray(NonNull<SAFEARRAY>);

    impl Drop for TestArray {
        fn drop(&mut self) {
            // SAFETY: The descriptor comes from SafeArrayCreate and is uniquely owned here.
            unsafe { SafeArrayDestroy(self.0.as_ptr()) }.unwrap();
        }
    }

    #[test]
    fn image_array_preserves_non_square_bounds_and_horizontal_pixel_order() {
        let bounds = [
            SAFEARRAYBOUND {
                cElements: 3,
                lLbound: 5,
            },
            SAFEARRAYBOUND {
                cElements: 2,
                lLbound: -2,
            },
        ];
        // SAFETY: The descriptor copies these two valid bounds on creation.
        let array =
            TestArray(NonNull::new(unsafe { SafeArrayCreate(VT_I4, 2, bounds.as_ptr()) }).unwrap());
        // SAFETY: The fixture owns the descriptor and both axes are valid.
        let dx = unsafe { dimension(array.0, 1) }.unwrap();
        let dy = unsafe { dimension(array.0, 2) }.unwrap();
        assert_eq!((dx.lower, dy.lower), (5, -2));
        for row in 0..2 {
            for column in 0..3 {
                let indices = [column + 5, row - 2];
                let pixel = 10 * row + column;
                // SAFETY: Both indices address a valid cell. Pixel has the exact VT_I4 layout.
                unsafe {
                    SafeArrayPutElement(
                        array.0.as_ptr(),
                        indices.as_ptr(),
                        (&raw const pixel).cast(),
                    )
                }
                .unwrap();
            }
        }
        let pool = FramePool::new(1);
        // SAFETY: The test owns array for the duration of the read.
        let pixels = unsafe { decode_frame(array.0.as_ptr(), VT_I4, &pool, (3, 2)) }.unwrap();
        assert_eq!(&*pixels, &[0, 1, 2, 10, 11, 12]);
    }
}
