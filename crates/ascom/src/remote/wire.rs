// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Messages between the daemon and `ferrosky-devhost`.
//!
//! Every message is a frame: a `u32` length and that many bytes. The helper starts with a hello
//! frame (magic, protocol version), then answers requests one at a time. All numbers are little
//! endian; numeric arrays and pixels are copied as one block of memory. Raise [`VERSION`] with
//! every change of the format.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, Read, Write};

use bytemuck::Pod;
use ferrosky_ascom_model::AscomError;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind, ErrorReason};
use ferrosky_core::frame::{FramePool, Pixels};
use windows::Win32::System::Com::DISPATCH_FLAGS;

use crate::{Array, ArrayData, ArrayDimension, ComValue};

/// Version of the format described here.
pub(crate) const VERSION: u16 = 1;
const MAGIC: [u8; 4] = *b"FSKH";
const MAX_HELLO: usize = 64;
/// Longest request; arguments are single values and short texts.
const MAX_REQUEST: usize = 16 << 20;
/// Longest reply: an image of half a billion pixels.
const MAX_REPLY: usize = 1 << 30;

const VALUE: u8 = 0;
const IMAGE: u8 = 1;
const FAILURE: u8 = 2;

/// One operation of a driver's apartment.
#[derive(Debug)]
pub(crate) enum Request {
    /// Create the driver object of this `ProgID`.
    Activate(String),
    /// Release the driver object.
    Release,
    /// Call `IDispatch::Invoke` for a member.
    Invoke {
        name: Cow<'static, str>,
        flags: DISPATCH_FLAGS,
        args: Vec<ComValue>,
    },
    /// Read a list of strings, whatever kind of collection the driver returns.
    Strings(Cow<'static, str>),
    /// Read the collection `TrackingRates`.
    TrackingRates,
    /// Read the collection `AxisRates` of an axis.
    AxisRates(i32),
    /// Read `ImageArray` as 16-bit pixels into a frame of `pool`.
    Image {
        width: u32,
        height: u32,
        pool: FramePool,
    },
}

/// The answer to a [`Request`].
#[derive(Debug)]
pub(crate) enum Reply {
    Value(ComValue),
    Image(Pixels),
}

fn invalid(detail: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail)
}

fn read_len(reader: &mut impl Read, max: usize) -> io::Result<usize> {
    let mut len = [0; 4];
    reader.read_exact(&mut len)?;
    usize::try_from(u32::from_le_bytes(len))
        .ok()
        .filter(|len| (1..=max).contains(len))
        .ok_or_else(|| invalid("message length out of range"))
}

fn read_body(reader: &mut impl Read, len: usize) -> io::Result<Vec<u8>> {
    // The buffer grows with the data, so a wrong length alone reserves no memory.
    let mut body = Vec::new();
    reader.take(len as u64).read_to_end(&mut body)?;
    if body.len() == len {
        Ok(body)
    } else {
        Err(io::ErrorKind::UnexpectedEof.into())
    }
}

fn frame(max: usize, body: impl FnOnce(&mut Encoder)) -> io::Result<Vec<u8>> {
    let mut encoder = Encoder(vec![0; 4]);
    body(&mut encoder);
    let mut frame = encoder.0;
    let len = frame.len() - 4;
    let head = u32::try_from(len)
        .ok()
        .filter(|_| len <= max)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "message is too long"))?;
    frame[..4].copy_from_slice(&head.to_le_bytes());
    Ok(frame)
}

pub(crate) fn write_hello(writer: &mut impl Write, version: u16) -> io::Result<()> {
    writer.write_all(&frame(MAX_HELLO, |out| {
        out.0.extend(MAGIC);
        out.0.extend(version.to_le_bytes());
    })?)?;
    writer.flush()
}

/// Read the hello of the helper and return its protocol version.
pub(crate) fn read_hello(reader: &mut impl Read) -> io::Result<u16> {
    let len = read_len(reader, MAX_HELLO)?;
    let body = read_body(reader, len)?;
    // Later versions may append to the hello.
    match body.strip_prefix(&MAGIC) {
        Some([low, high, ..]) => Ok(u16::from_le_bytes([*low, *high])),
        _ => Err(invalid("not a Ferrosky helper")),
    }
}

/// The frame of a request.
pub(crate) fn encode_request(request: &Request) -> DeviceResult<Vec<u8>> {
    frame(MAX_REQUEST, |out| match request {
        Request::Activate(prog_id) => {
            out.byte(0);
            out.text(prog_id);
        }
        Request::Release => out.byte(1),
        Request::Invoke { name, flags, args } => {
            out.byte(2);
            out.text(name);
            out.0.extend(flags.0.to_le_bytes());
            out.list(args, Encoder::value);
        }
        Request::Strings(name) => {
            out.byte(3);
            out.text(name);
        }
        Request::TrackingRates => out.byte(4),
        Request::AxisRates(axis) => {
            out.byte(5);
            out.0.extend(axis.to_le_bytes());
        }
        Request::Image { width, height, .. } => {
            out.byte(6);
            out.0.extend(width.to_le_bytes());
            out.0.extend(height.to_le_bytes());
        }
    })
    .map_err(|_| DeviceError::invalid("the arguments for the ASCOM driver are too long"))
}

/// Read a request; images are decoded into frames of `pool`.
pub(crate) fn read_request(reader: &mut impl Read, pool: &FramePool) -> io::Result<Request> {
    let len = read_len(reader, MAX_REQUEST)?;
    let body = read_body(reader, len)?;
    let mut body = Decoder(&body);
    let request = match body.byte()? {
        0 => Request::Activate(body.text()?),
        1 => Request::Release,
        2 => Request::Invoke {
            name: body.text()?.into(),
            flags: DISPATCH_FLAGS(u16::from_le_bytes(body.array()?)),
            args: body.list(|body| body.value(false))?,
        },
        3 => Request::Strings(body.text()?.into()),
        4 => Request::TrackingRates,
        5 => Request::AxisRates(i32::from_le_bytes(body.array()?)),
        6 => Request::Image {
            width: u32::from_le_bytes(body.array()?),
            height: u32::from_le_bytes(body.array()?),
            pool: pool.clone(),
        },
        _ => return Err(invalid("unknown request")),
    };
    body.end()?;
    Ok(request)
}

pub(crate) fn write_reply(writer: &mut impl Write, reply: &DeviceResult<Reply>) -> io::Result<()> {
    let too_long =
        || DeviceError::new(ErrorKind::Driver, "the ASCOM driver returned too much data");
    match reply {
        Ok(Reply::Image(pixels)) => {
            // Written from the frame itself: an image is not copied once more.
            let pixels: &[u8] = bytemuck::cast_slice(pixels);
            let len = pixels.len().saturating_add(1);
            match u32::try_from(len) {
                Ok(head) if len <= MAX_REPLY => {
                    writer.write_all(&head.to_le_bytes())?;
                    writer.write_all(&[IMAGE])?;
                    writer.write_all(pixels)?;
                }
                _ => writer.write_all(&failure(&too_long())?)?,
            }
        }
        Ok(Reply::Value(value)) => {
            let encoded = frame(MAX_REPLY, |out| {
                out.byte(VALUE);
                out.value(value);
            });
            writer.write_all(&match encoded {
                Ok(encoded) => encoded,
                Err(_) => failure(&too_long())?,
            })?;
        }
        Err(error) => writer.write_all(&failure(error)?)?,
    }
    writer.flush()
}

/// Read the answer to `request`.
pub(crate) fn read_reply(
    reader: &mut impl Read,
    request: &Request,
) -> io::Result<DeviceResult<Reply>> {
    let len = read_len(reader, MAX_REPLY)? - 1;
    let mut tag = [0];
    reader.read_exact(&mut tag)?;
    if let (
        [IMAGE],
        Request::Image {
            width,
            height,
            pool,
        },
    ) = (tag, request)
    {
        let count = usize::try_from(u64::from(*width) * u64::from(*height))
            .ok()
            .filter(|count| count.checked_mul(size_of::<u16>()) == Some(len))
            .ok_or_else(|| invalid("image size"))?;
        let mut pixels = pool.acquire(count);
        reader.read_exact(bytemuck::cast_slice_mut(pixels.as_mut_slice()))?;
        return Ok(Ok(Reply::Image(pixels.freeze())));
    }
    let body = read_body(reader, len)?;
    let mut body = Decoder(&body);
    let reply = match tag[0] {
        VALUE => Ok(Reply::Value(body.value(true)?)),
        FAILURE => Err(body.error()?),
        _ => return Err(invalid("unexpected reply")),
    };
    body.end()?;
    Ok(reply)
}

fn failure(error: &DeviceError) -> io::Result<Vec<u8>> {
    frame(MAX_REPLY, |out| {
        out.byte(FAILURE);
        out.error(error);
    })
}

const KINDS: [ErrorKind; 14] = [
    ErrorKind::NotConnected,
    ErrorKind::Busy,
    ErrorKind::InvalidArgument,
    ErrorKind::NotSupported,
    ErrorKind::NotFound,
    ErrorKind::Timeout,
    ErrorKind::Cancelled,
    ErrorKind::Conflict,
    ErrorKind::DeviceClaimed,
    ErrorKind::Disconnected,
    ErrorKind::Driver,
    ErrorKind::Io,
    ErrorKind::Internal,
    ErrorKind::PeerReadOnly,
];

struct Encoder(Vec<u8>);

impl Encoder {
    fn byte(&mut self, value: u8) {
        self.0.push(value);
    }

    fn len(&mut self, len: usize) {
        self.0.extend((len as u64).to_le_bytes());
    }

    fn text(&mut self, text: &str) {
        self.len(text.len());
        self.0.extend_from_slice(text.as_bytes());
    }

    fn list<T>(&mut self, items: &[T], mut item: impl FnMut(&mut Self, &T)) {
        self.len(items.len());
        for value in items {
            item(self, value);
        }
    }

    fn block<T: Pod>(&mut self, items: &[T]) {
        self.len(items.len());
        self.0.extend_from_slice(bytemuck::cast_slice(items));
    }

    fn value(&mut self, value: &ComValue) {
        match value {
            ComValue::Empty => self.byte(0),
            ComValue::Bool(value) => self.0.extend([1, u8::from(*value)]),
            ComValue::Short(value) => self.number(2, value.to_le_bytes()),
            ComValue::Int(value) => self.number(3, value.to_le_bytes()),
            ComValue::Long(value) => self.number(4, value.to_le_bytes()),
            ComValue::Unsigned(value) => self.number(5, value.to_le_bytes()),
            ComValue::Float(value) => self.number(6, value.to_le_bytes()),
            ComValue::Date(value) => self.number(7, value.to_le_bytes()),
            ComValue::Text(value) => {
                self.byte(8);
                self.text(value);
            }
            ComValue::Array(array) => {
                self.byte(9);
                self.list(&array.dimensions, |out, dimension| {
                    out.0.extend(dimension.lower.to_le_bytes());
                    out.len(dimension.len);
                });
                self.data(&array.data);
            }
        }
    }

    fn number<const N: usize>(&mut self, tag: u8, bytes: [u8; N]) {
        self.byte(tag);
        self.0.extend(bytes);
    }

    fn data(&mut self, data: &ArrayData) {
        match data {
            ArrayData::Bytes(items) => {
                self.byte(0);
                self.block(items);
            }
            ArrayData::U16(items) => {
                self.byte(1);
                self.block(items);
            }
            ArrayData::I16(items) => {
                self.byte(2);
                self.block(items);
            }
            ArrayData::I32(items) => {
                self.byte(3);
                self.block(items);
            }
            ArrayData::F32(items) => {
                self.byte(4);
                self.block(items);
            }
            ArrayData::F64(items) => {
                self.byte(5);
                self.block(items);
            }
            ArrayData::Strings(items) => {
                self.byte(6);
                self.list(items, |out, text| out.text(text));
            }
            ArrayData::Values(items) => {
                self.byte(7);
                self.list(items, Self::value);
            }
        }
    }

    /// The category, the text, the localizable reason and the code of the driver. Other
    /// causes stay in the helper.
    fn error(&mut self, error: &DeviceError) {
        let kind = KINDS.iter().position(|kind| *kind == error.kind);
        self.byte(
            kind.and_then(|kind| u8::try_from(kind).ok())
                .unwrap_or(u8::MAX),
        );
        self.text(&error.message);
        let reason: Vec<&str> = error.reason.iter().fold(Vec::new(), |mut texts, reason| {
            texts.push(&reason.id);
            texts.extend(
                reason
                    .args
                    .iter()
                    .flat_map(|(key, value)| [&**key, &**value]),
            );
            texts
        });
        self.list(&reason, |out, text| out.text(text));
        let code = error
            .source
            .as_ref()
            .and_then(|source| source.downcast_ref::<AscomError>())
            .map(AscomError::raw);
        self.list(code.as_slice(), |out, code| {
            out.0.extend(code.to_le_bytes());
        });
    }
}

struct Decoder<'a>(&'a [u8]);

impl<'a> Decoder<'a> {
    fn take(&mut self, len: usize) -> io::Result<&'a [u8]> {
        let (head, rest) = self
            .0
            .split_at_checked(len)
            .ok_or_else(|| invalid("message ends early"))?;
        self.0 = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let mut bytes = [0; N];
        bytes.copy_from_slice(self.take(N)?);
        Ok(bytes)
    }

    fn end(&self) -> io::Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(invalid("message has trailing data"))
        }
    }

    fn byte(&mut self) -> io::Result<u8> {
        self.array().map(|[byte]| byte)
    }

    fn len(&mut self) -> io::Result<usize> {
        usize::try_from(u64::from_le_bytes(self.array()?)).map_err(|_| invalid("length"))
    }

    fn text(&mut self) -> io::Result<String> {
        let len = self.len()?;
        String::from_utf8(self.take(len)?.to_vec()).map_err(|_| invalid("text is not UTF-8"))
    }

    /// Every item takes at least one byte, so a wrong count ends with the message.
    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> io::Result<T>) -> io::Result<Vec<T>> {
        let count = self.len()?;
        let mut items = Vec::new();
        for _ in 0..count {
            items.push(item(self)?);
        }
        Ok(items)
    }

    fn block<T: Pod>(&mut self) -> io::Result<Vec<T>> {
        let count = self.len()?;
        let len = count.checked_mul(size_of::<T>());
        let bytes = self.take(len.ok_or_else(|| invalid("length"))?)?;
        let mut items = vec![T::zeroed(); count];
        bytemuck::cast_slice_mut(&mut items).copy_from_slice(bytes);
        Ok(items)
    }

    fn value(&mut self, allow_array: bool) -> io::Result<ComValue> {
        Ok(match self.byte()? {
            0 => ComValue::Empty,
            1 => ComValue::Bool(self.byte()? != 0),
            2 => ComValue::Short(i16::from_le_bytes(self.array()?)),
            3 => ComValue::Int(i32::from_le_bytes(self.array()?)),
            4 => ComValue::Long(i64::from_le_bytes(self.array()?)),
            5 => ComValue::Unsigned(u64::from_le_bytes(self.array()?)),
            6 => ComValue::Float(f64::from_le_bytes(self.array()?)),
            7 => ComValue::Date(f64::from_le_bytes(self.array()?)),
            8 => ComValue::Text(self.text()?),
            9 if allow_array => ComValue::Array(Array {
                dimensions: self.list(|body| {
                    Ok(ArrayDimension {
                        lower: i32::from_le_bytes(body.array()?),
                        len: body.len()?,
                    })
                })?,
                data: self.data()?,
            }),
            _ => return Err(invalid("unknown value type")),
        })
    }

    fn data(&mut self) -> io::Result<ArrayData> {
        Ok(match self.byte()? {
            0 => ArrayData::Bytes(self.block()?),
            1 => ArrayData::U16(self.block()?),
            2 => ArrayData::I16(self.block()?),
            3 => ArrayData::I32(self.block()?),
            4 => ArrayData::F32(self.block()?),
            5 => ArrayData::F64(self.block()?),
            6 => ArrayData::Strings(self.list(Self::text)?),
            7 => ArrayData::Values(self.list(|body| body.value(false))?),
            _ => return Err(invalid("unknown array type")),
        })
    }

    fn error(&mut self) -> io::Result<DeviceError> {
        let kind = KINDS.get(usize::from(self.byte()?));
        let message = self.text()?;
        let mut reason = self.list(Self::text)?.into_iter();
        let code = self.list(|body| body.array().map(i32::from_le_bytes))?;
        let mut error = DeviceError::new(*kind.unwrap_or(&ErrorKind::Driver), message);
        error.reason = reason.next().map(|id| {
            let mut args = BTreeMap::new();
            while let (Some(key), Some(value)) = (reason.next(), reason.next()) {
                args.insert(key, value);
            }
            ErrorReason {
                id: id.into(),
                args,
            }
        });
        if let Some(&code) = code.first() {
            let source = AscomError::new(code, error.message.clone());
            error = error.with_source(source);
        }
        Ok(error)
    }
}

#[cfg(test)]
pub(super) mod tests;
