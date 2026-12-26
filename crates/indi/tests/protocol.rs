// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Nico Trost and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/INDI/INDIProtocolParserBlobTest.cs

use std::io::Write;

use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::BytesMut;
use ferrosky_indi::framing::Framer;
use ferrosky_indi::property::{BlobMetadata, MemberValue, PropertyState, PropertyStore};
use ferrosky_indi::protocol::{BlobError, DecodeError, ServerMessage, decode};
use flate2::{Compression, write::ZlibEncoder};

#[test]
fn applies_wire_order_definitions_partial_updates_and_deletion() {
    let wire = br#"
        <defNumberVector device="Mount" name="COORD" state="Idle" perm="rw">
            <defNumber name="RA" format="%g" min="0" max="24" step="0">12:30:00</defNumber>
            <defNumber name="DEC">-00: 30:00</defNumber>
        </defNumberVector>
        <setNumberVector device="Mount" name="COORD" state="Ok">
            <oneNumber name="RA" max="23">15</oneNumber>
        </setNumberVector>
        <message device="Mount" message="Mount &amp; camera &#x2713;"/>
        <delProperty device="Mount" name="COORD"/>
    "#;
    let mut buffer = BytesMut::from(&wire[..]);
    let mut framer = Framer::new(1024);
    let mut store = PropertyStore::default();

    let frame = framer.next_frame(&mut buffer).unwrap().unwrap();
    let ServerMessage::Define(definition) = decode(&frame, 0).unwrap() else {
        panic!("expected a number vector definition");
    };
    assert_eq!(definition.members[0].value, MemberValue::Number(12.5));
    assert_eq!(definition.members[1].value, MemberValue::Number(-0.5));
    store.define(definition);

    let frame = framer.next_frame(&mut buffer).unwrap().unwrap();
    let ServerMessage::Set { update, blobs } = decode(&frame, 0).unwrap() else {
        panic!("expected a number vector update");
    };
    assert_eq!(blobs, []);
    assert!(store.update(update));
    let vector = store.get("Mount", "COORD").unwrap();
    assert_eq!(vector.state, PropertyState::Ok);
    assert_eq!(vector.members[0].value, MemberValue::Number(15.0));
    let number = vector.members[0].number.as_ref().unwrap();
    assert_eq!(number.min, Some(0.0));
    assert_eq!(number.max, Some(23.0));

    let frame = framer.next_frame(&mut buffer).unwrap().unwrap();
    assert!(
        matches!(decode(&frame, 0).unwrap(), ServerMessage::Message { text, .. }
        if text == "Mount & camera ✓")
    );

    let frame = framer.next_frame(&mut buffer).unwrap().unwrap();
    let ServerMessage::Delete { device, name } = decode(&frame, 0).unwrap() else {
        panic!("expected a property deletion");
    };
    assert!(store.delete(&device, name.as_deref()));
    assert!(store.get("Mount", "COORD").is_none());
    assert!(framer.next_frame(&mut buffer).unwrap().is_none());
}

#[test]
fn decodes_wrapped_compressed_blob_and_explicitly_reports_empty_or_invalid_members() {
    let image: Vec<u8> = (0..7).cycle().take(20_000).collect();
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&image).unwrap();
    let compressed = encoder.finish().unwrap();
    let encoded = STANDARD.encode(&compressed);
    let (head, tail) = encoded.split_at(13);
    let wire = format!(
        "<setBLOBVector device='Cam' name='CCD1' state='Busy'>
            <oneBLOB name='image' format='.fits.Z' size='20000'>{head}\r\n {tail}</oneBLOB>
            <oneBLOB name='empty' format='.xisf'/>
            <oneBLOB name='invalid' format='.fits'>!not base64</oneBLOB>
            <oneBLOB name='raw' format='.fits'>A Q I D</oneBLOB>
        </setBLOBVector>"
    );
    let ServerMessage::Set { update, blobs } = decode(wire.as_bytes(), image.len() + 3).unwrap()
    else {
        panic!("expected a BLOB vector update");
    };
    assert_eq!(update.state, Some(PropertyState::Busy));
    assert_eq!(
        update.members[0].value,
        MemberValue::Blob(BlobMetadata {
            format: Some(".fits".into()),
            size: Some(image.len()),
        })
    );
    assert_eq!(
        blobs[0].data.as_ref().unwrap().as_deref(),
        Some(image.as_slice())
    );
    assert_eq!(blobs[1].data, Ok(None));
    assert_eq!(blobs[2].data, Err(BlobError::Invalid));
    assert_eq!(
        blobs[3].data.as_ref().unwrap().as_deref(),
        Some(&[1, 2, 3][..])
    );

    let ServerMessage::Set { blobs, .. } = decode(wire.as_bytes(), image.len()).unwrap() else {
        panic!("expected a BLOB vector update");
    };
    assert_eq!(blobs[3].data, Err(BlobError::TooLarge));
    let ServerMessage::Set { blobs, .. } = decode(wire.as_bytes(), image.len() - 1).unwrap() else {
        panic!("expected a BLOB vector update");
    };
    assert_eq!(blobs[0].data, Err(BlobError::TooLarge));

    let truncated = STANDARD.encode(&compressed[..compressed.len() - 1]);
    let wire = format!(
        "<setBLOBVector device='Cam' name='CCD1'><oneBLOB name='image' format='.fits.z'>{truncated}</oneBLOB></setBLOBVector>"
    );
    let ServerMessage::Set { blobs, .. } = decode(wire.as_bytes(), image.len()).unwrap() else {
        panic!("expected a BLOB vector update");
    };
    assert_eq!(blobs[0].data, Err(BlobError::Invalid));
}

#[test]
fn rejects_malformed_markup_and_external_entities() {
    let malformed = [
        "<!DOCTYPE message SYSTEM 'file:///secret'><message/>",
        "<message message='&external;'/>",
        "<message message='&#0;'/>",
        "<message device='x'device='y'/>",
        "<message device='x' device='y'/>",
        "<message></other>",
        "<message/><message/>",
        "<setTextVector device='x' name='y'><oneText name='z'><child/></oneText></setTextVector>",
    ];
    for wire in malformed {
        assert!(
            matches!(decode(wire.as_bytes(), 0), Err(DecodeError::Invalid)),
            "{wire}"
        );
    }
}
