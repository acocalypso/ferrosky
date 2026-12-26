// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::*;

fn array(data: ArrayData) -> ComValue {
    let dimensions = vec![
        ArrayDimension { lower: -2, len: 1 },
        ArrayDimension { lower: 5, len: 3 },
    ];
    ComValue::Array(Array { dimensions, data })
}

/// Every type of value and of array that a driver can return.
pub(in crate::remote) fn values() -> Vec<ComValue> {
    let scalars = vec![
        ComValue::Empty,
        ComValue::Bool(true),
        ComValue::Bool(false),
        ComValue::Short(i16::MIN),
        ComValue::Int(-7),
        ComValue::Long(i64::MIN),
        ComValue::Unsigned(u64::MAX),
        ComValue::Float(-0.1),
        ComValue::Float(f64::INFINITY),
        ComValue::Date(45_000.25),
        ComValue::Text(String::new()),
        ComValue::Text("Größe 5 µm ✓".to_owned()),
    ];
    let arrays = [
        ArrayData::Bytes(vec![0, 127, 255]),
        ArrayData::U16(vec![0, 1, u16::MAX]),
        ArrayData::I16(vec![i16::MIN, 0, i16::MAX]),
        ArrayData::I32(vec![i32::MIN, 0, i32::MAX]),
        ArrayData::F32(vec![-1.5, 0.0, f32::MAX]),
        ArrayData::F64(vec![-1.5, 0.0, f64::MIN_POSITIVE]),
        ArrayData::Strings(vec!["Ha".to_owned(), String::new(), "Hβ".to_owned()]),
        ArrayData::Values(scalars.clone()),
        ArrayData::F64(Vec::new()),
    ];
    scalars
        .into_iter()
        .chain(arrays.into_iter().map(array))
        .collect()
}

fn transfer(reply: &DeviceResult<Reply>, request: &Request) -> io::Result<DeviceResult<Reply>> {
    let mut bytes = Vec::new();
    write_reply(&mut bytes, reply)?;
    let mut rest = bytes.as_slice();
    let result = read_reply(&mut rest, request);
    if result.is_ok() {
        assert_eq!(rest, [0; 0], "a reply left data behind");
    }
    result
}

fn image(width: u32, height: u32) -> Request {
    Request::Image {
        width,
        height,
        pool: FramePool::new(1),
    }
}

#[test]
fn every_value_and_array_type_survives_the_transport() {
    for value in values() {
        let reply = Ok(Reply::Value(value.clone()));
        match transfer(&reply, &Request::Release).unwrap().unwrap() {
            Reply::Value(read) => assert_eq!(read, value),
            Reply::Image(_) => panic!("{value:?} became an image"),
        }
    }
}

#[test]
fn requests_survive_the_transport() {
    let pool = FramePool::new(1);
    let requests = [
        Request::Activate("ASCOM.Test.Camera".to_owned()),
        Request::Release,
        Request::Invoke {
            name: "Action".into(),
            flags: DISPATCH_FLAGS(4),
            args: values()
                .into_iter()
                .filter(|value| !matches!(value, ComValue::Array(_)))
                .collect(),
        },
        Request::Strings("SupportedActions".into()),
        Request::TrackingRates,
        Request::AxisRates(-1),
        Request::Image {
            width: 3,
            height: 2,
            pool: pool.clone(),
        },
    ];
    let mut bytes = Vec::new();
    for request in &requests {
        bytes.extend(encode_request(request).unwrap());
    }
    let mut rest = bytes.as_slice();
    for request in &requests {
        let read = read_request(&mut rest, &pool).unwrap();
        assert_eq!(format!("{read:?}"), format!("{request:?}"));
    }
    assert!(read_request(&mut rest, &pool).is_err());
}

#[test]
fn pixels_arrive_in_the_pool_of_the_request() {
    let sent: Vec<u16> = (0..60_000).collect();
    let pool = FramePool::new(1);
    let request = Request::Image {
        width: 300,
        height: 200,
        pool: pool.clone(),
    };
    let reply = Ok(Reply::Image(Pixels::from_vec(sent.clone())));
    for _ in 0..2 {
        match transfer(&reply, &request).unwrap().unwrap() {
            Reply::Image(pixels) => assert_eq!(*pixels, *sent),
            Reply::Value(value) => panic!("{value:?}"),
        }
    }
    assert_eq!(pool.allocations(), 1);
    // A wrong size, and an image that nobody asked for.
    assert!(transfer(&reply, &image(300, 199)).is_err());
    assert!(transfer(&reply, &Request::Release).is_err());
}

#[test]
fn errors_keep_their_kind_reason_and_driver_code() {
    let code = 0x8004_0402_u32.cast_signed();
    let mut error = DeviceError::from(AscomError::new(code, "no value yet"));
    let sent = Err(DeviceError::from(AscomError::new(code, "no value yet")));
    let read = transfer(&sent, &Request::Release).unwrap().unwrap_err();
    assert_eq!((read.kind, &read.message), (error.kind, &error.message));
    let source = read.source.unwrap();
    assert_eq!(source.downcast_ref::<AscomError>().unwrap().raw(), code);

    error = DeviceError::busy("busy")
        .with_reason("mount-busy")
        .with_arg("job", "polar");
    let reason = error.reason.clone();
    let read = transfer(&Err(error), &Request::Release)
        .unwrap()
        .unwrap_err();
    assert_eq!((read.kind, read.reason), (ErrorKind::Busy, reason));
    assert!(read.source.is_none());

    for kind in KINDS {
        let sent = Err(DeviceError::new(kind, "x"));
        let read = transfer(&sent, &Request::Release).unwrap().unwrap_err();
        assert_eq!(read.kind, kind);
    }
}

#[test]
fn the_hello_carries_the_version_and_may_grow() {
    let mut bytes = Vec::new();
    write_hello(&mut bytes, 0x0203).unwrap();
    assert_eq!(bytes, b"\x06\0\0\0FSKH\x03\x02");
    assert_eq!(read_hello(&mut bytes.as_slice()).unwrap(), 0x0203);
    assert_eq!(
        read_hello(&mut &b"\x08\0\0\0FSKH\x03\x02ab"[..]).unwrap(),
        0x0203
    );
    for wrong in [
        &b"Hello, world"[..],
        b"\x06\0\0\0FSKX\x01\0",
        b"\x05\0\0\0FSKH\x01",
        b"\x06\0\0\0FSK",
        b"",
    ] {
        assert!(read_hello(&mut &wrong[..]).is_err(), "{wrong:?}");
    }
}

#[test]
fn damaged_messages_are_errors() {
    let pool = FramePool::new(1);
    let mut whole = Vec::new();
    let value = array(ArrayData::Values(vec![ComValue::Text("abc".to_owned())]));
    write_reply(&mut whole, &Ok(Reply::Value(value))).unwrap();
    for len in 0..whole.len() {
        // Cut off by the end of the pipe, then with a length that matches the cut.
        assert!(read_reply(&mut &whole[..len], &Request::Release).is_err());
        if len > 4 {
            let mut cut = whole[..len].to_vec();
            cut[..4].copy_from_slice(&u32::try_from(len - 4).unwrap().to_le_bytes());
            assert!(read_reply(&mut cut.as_slice(), &Request::Release).is_err());
        }
    }
    // Trailing data, an empty message and lengths over the limit.
    assert!(read_reply(&mut &[3, 0, 0, 0, VALUE, 0, 0][..], &Request::Release).is_err());
    assert!(read_reply(&mut &[0; 8][..], &Request::Release).is_err());
    assert!(read_reply(&mut &[0xff; 64][..], &Request::Release).is_err());
    assert!(read_request(&mut &[0, 0, 0, 2, 1][..], &pool).is_err());
    // An array that claims more elements than the message has.
    let mut huge = vec![VALUE, 9];
    huge.extend(0_u64.to_le_bytes());
    huge.push(3);
    huge.extend((u64::MAX / 2).to_le_bytes());
    let mut message = u32::try_from(huge.len()).unwrap().to_le_bytes().to_vec();
    message.extend(huge);
    assert!(read_reply(&mut message.as_slice(), &Request::Release).is_err());
}

#[test]
fn a_request_over_the_limit_is_refused_before_it_is_sent() {
    let request = Request::Activate("x".repeat(MAX_REQUEST));
    let error = encode_request(&request).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidArgument);
}
