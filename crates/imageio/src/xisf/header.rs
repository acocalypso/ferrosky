// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Bounded parsing and serialization of the monolithic XISF image header.

use super::block::{Block, Encoded, parse_hex};
use super::{ALIGNMENT, CHUNK, PREAMBLE, XisfChecksum, XisfCompression, XisfWriteOptions, invalid};
use crate::{Card, CardValue};
use base64::Engine;
use ferrosky_core::frame::RawFrame;
use ferrosky_core::meta::ImageMetadata;
use roxmltree::{Document, Node, ParsingOptions};
use std::fmt::Write as _;
use std::io;

const NAMESPACE: &str = "http://www.pixinsight.com/xisf";

pub(super) enum Location {
    Attachment { position: u64, size: usize },
    Embedded(Vec<u8>),
}

pub(super) struct Header {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) location: Location,
    pub(super) block: Block,
    pub(super) cards: Vec<Card>,
    pub(super) exposure_start: Option<jiff::Timestamp>,
}

fn named(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element()
        && node.tag_name().name() == name
        && node
            .tag_name()
            .namespace()
            .is_none_or(|namespace| namespace == NAMESPACE)
}

pub(super) fn parse(xml: &str) -> io::Result<Header> {
    let options = ParsingOptions {
        nodes_limit: 131_072,
        ..ParsingOptions::default()
    };
    let document = Document::parse_with_options(xml, options).map_err(io::Error::other)?;
    let root = document.root_element();
    if !named(root, "xisf") || root.attribute("version") != Some("1.0") {
        return Err(invalid("expected an XISF 1.0 header"));
    }
    let image = root
        .children()
        .find(|node| named(*node, "Image"))
        .ok_or_else(|| invalid("XISF header contains no image"))?;
    let geometry = image
        .attribute("geometry")
        .ok_or_else(|| invalid("missing XISF geometry"))?;
    let mut dimensions = geometry.split(':');
    let mut dimension = || -> io::Result<u32> {
        dimensions
            .next()
            .ok_or_else(|| invalid("invalid XISF geometry"))?
            .parse()
            .map_err(io::Error::other)
    };
    let (width, height, channels) = (dimension()?, dimension()?, dimension()?);
    if channels != 1
        || dimensions.next().is_some()
        || image.attribute("sampleFormat") != Some("UInt16")
        || image
            .attribute("colorSpace")
            .is_some_and(|value| value != "Gray")
    {
        return Err(invalid("XISF image must be a 2D grayscale UInt16 image"));
    }
    let (location, data) = block_location(image)?;
    let compression = block_attribute(image, data, "compression");
    let (compression, decoded, shuffled) = compression_attributes(compression)?;
    let checksum = block_attribute(image, data, "checksum")
        .map(|value| {
            let (algorithm, digest) = value
                .split_once(':')
                .ok_or_else(|| invalid("invalid XISF checksum"))?;
            if digest.len() > 128 {
                return Err(invalid("invalid XISF checksum length"));
            }
            Ok::<_, io::Error>((XisfChecksum::parse(algorithm)?, parse_hex(digest)?))
        })
        .transpose()?;
    let big_endian = match block_attribute(image, data, "byteOrder") {
        None | Some("little") => false,
        Some("big") => true,
        _ => return Err(invalid("invalid XISF byte order")),
    };
    let blocks = Block::subblocks(block_attribute(image, data, "subblocks"))?;
    Ok(Header {
        width,
        height,
        location,
        block: Block {
            compression,
            shuffled,
            big_endian,
            decoded,
            checksum,
            blocks,
        },
        cards: metadata_cards(image),
        exposure_start: property(image, "Observation:Time:Start")
            .and_then(|value| value.parse().ok()),
    })
}

fn block_attribute<'a>(
    image: Node<'a, '_>,
    data: Option<Node<'a, '_>>,
    name: &str,
) -> Option<&'a str> {
    data.and_then(|data| data.attribute(name))
        .or_else(|| image.attribute(name))
}

fn compression_attributes(
    value: Option<&str>,
) -> io::Result<(XisfCompression, Option<usize>, bool)> {
    let Some(value) = value else {
        return Ok((XisfCompression::None, None, false));
    };
    let mut parts = value.split(':');
    let codec_name = parts.next().unwrap_or_default();
    let (codec_name, shuffled) = codec_name
        .strip_suffix("+sh")
        .map_or((codec_name, false), |name| (name, true));
    let codec = XisfCompression::parse(codec_name)?;
    let size = parts
        .next()
        .ok_or_else(|| invalid("missing XISF decoded size"))?
        .parse()
        .map_err(io::Error::other)?;
    let size_item = parts.next();
    if (shuffled && size_item != Some("2"))
        || (!shuffled && size_item.is_some())
        || parts.next().is_some()
    {
        return Err(invalid("invalid XISF UInt16 shuffle width"));
    }
    Ok((codec, Some(size), shuffled))
}

fn block_location<'a, 'input>(
    image: Node<'a, 'input>,
) -> io::Result<(Location, Option<Node<'a, 'input>>)> {
    let location = image
        .attribute("location")
        .ok_or_else(|| invalid("missing XISF attachment location"))?;
    if location == "embedded" {
        let data = image
            .children()
            .find(|node| named(*node, "Data"))
            .ok_or_else(|| invalid("missing embedded XISF block"))?;
        return Ok((
            Location::Embedded(text_data(data, data.attribute("encoding"))?),
            Some(data),
        ));
    }
    if let Some(encoding) = location.strip_prefix("inline:") {
        return Ok((Location::Embedded(text_data(image, Some(encoding))?), None));
    }
    let range = location
        .strip_prefix("attachment:")
        .or_else(|| location.strip_prefix("attached:"))
        .ok_or_else(|| invalid("unsupported XISF image block location"))?;
    let (position, size) = range
        .split_once(':')
        .ok_or_else(|| invalid("invalid XISF attachment range"))?;
    Ok((
        Location::Attachment {
            position: position.parse().map_err(io::Error::other)?,
            size: size.parse().map_err(io::Error::other)?,
        },
        None,
    ))
}

fn text_data(node: Node<'_, '_>, encoding: Option<&str>) -> io::Result<Vec<u8>> {
    let text: String = node
        .children()
        .filter(Node::is_text)
        .filter_map(|child| child.text())
        .flat_map(|text| text.chars().filter(|c| !c.is_ascii_whitespace()))
        .collect();
    match encoding {
        Some("base64") => base64::engine::general_purpose::STANDARD
            .decode(text)
            .map_err(io::Error::other),
        Some("hex") => parse_hex(&text),
        _ => Err(invalid("unsupported XISF text encoding")),
    }
}

fn parse_card_value(value: &str) -> CardValue {
    let trimmed = value.trim();
    match trimmed {
        "T" => CardValue::Bool(true),
        "F" => CardValue::Bool(false),
        _ => {
            if let Some(text) = trimmed
                .strip_prefix('\'')
                .and_then(|text| text.strip_suffix('\''))
            {
                CardValue::Str(text.replace("''", "'"))
            } else if let Ok(integer) = trimmed.parse() {
                CardValue::Int(integer)
            } else if let Ok(number) = trimmed.replace(['d', 'D'], "E").parse::<f64>()
                && number.is_finite()
            {
                CardValue::Float(number)
            } else {
                CardValue::Str(value.to_owned())
            }
        }
    }
}

fn property<'a>(image: Node<'a, '_>, id: &str) -> Option<&'a str> {
    let node = image
        .children()
        .find(|node| named(*node, "Property") && node.attribute("id") == Some(id))?;
    node.attribute("value").or_else(|| node.text())
}

fn metadata_cards(image: Node<'_, '_>) -> Vec<Card> {
    let mut cards: Vec<_> = image
        .children()
        .filter(|node| named(*node, "FITSKeyword"))
        .filter_map(|node| {
            Some(Card {
                key: node.attribute("name")?.to_owned(),
                value: parse_card_value(node.attribute("value")?),
                comment: node.attribute("comment").unwrap_or_default().to_owned(),
            })
        })
        .collect();
    if !cards.iter().any(|card| card.key == "BAYERPAT")
        && let Some(pattern) = image
            .children()
            .find(|node| named(*node, "ColorFilterArray"))
            .filter(|node| {
                node.attribute("width") == Some("2") && node.attribute("height") == Some("2")
            })
            .and_then(|node| node.attribute("pattern"))
    {
        cards.push(Card {
            key: "BAYERPAT".to_owned(),
            value: CardValue::Str(pattern.to_ascii_uppercase()),
            comment: "XISF color filter array at the image origin".to_owned(),
        });
    }
    for map in PROPERTY_MAP {
        if cards.iter().any(|card| card.key == map.keyword) {
            continue;
        }
        let Some(value) = property(image, map.id).map(str::trim) else {
            continue;
        };
        let value = match map.kind {
            Kind::Str | Kind::Time => CardValue::Str(value.to_owned()),
            Kind::Int | Kind::UInt => match value.parse() {
                Ok(integer) => CardValue::Int(integer),
                Err(_) => continue,
            },
            Kind::F32 | Kind::F64 => match value.parse::<f64>() {
                Ok(number) if number.is_finite() => CardValue::Float(number / map.scale),
                _ => continue,
            },
        };
        cards.push(Card {
            key: map.keyword.to_owned(),
            value,
            comment: "XISF image property".to_owned(),
        });
    }
    cards
}

/// XISF property value type.
#[derive(Clone, Copy)]
enum Kind {
    Str,
    Time,
    Int,
    UInt,
    F32,
    F64,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Str => "String",
            Self::Time => "TimePoint",
            Self::Int => "Int32",
            Self::UInt => "UInt32",
            Self::F32 => "Float32",
            Self::F64 => "Float64",
        }
    }
}

/// One XISF image property that mirrors a FITS keyword (NINA's `XISFImageProperty` set).
struct PropertyMap {
    id: &'static str,
    kind: Kind,
    keyword: &'static str,
    /// Property value divided by the FITS value (units differ for the focal length).
    scale: f64,
    comment: &'static str,
}

const fn prop(
    id: &'static str,
    kind: Kind,
    keyword: &'static str,
    comment: &'static str,
) -> PropertyMap {
    PropertyMap {
        id,
        kind,
        keyword,
        scale: 1.0,
        comment,
    }
}

/// Properties that map one-to-one onto a FITS keyword card. The first entry is the
/// exposure start. The object coordinates, aperture, focuser distance and frame number are
/// derived separately.
#[rustfmt::skip]
const PROPERTY_MAP: &[PropertyMap] = &[
    prop("Observation:Time:Start", Kind::Time, "DATE-OBS", "Time of observation (UTC)"),
    prop("Instrument:ExposureTime", Kind::F32, "EXPTIME", "[s] Exposure duration"),
    prop("Instrument:Camera:Name", Kind::Str, "INSTRUME", "Imaging instrument name"),
    prop("Instrument:Camera:Gain", Kind::F32, "EGAIN", "[e-/ADU] Electrons per A/D unit"),
    prop("Instrument:Camera:XBinning", Kind::Int, "XBINNING", "X axis binning factor"),
    prop("Instrument:Camera:YBinning", Kind::Int, "YBINNING", "Y axis binning factor"),
    prop("Instrument:Sensor:Temperature", Kind::F32, "CCD-TEMP", "[degC] CCD temperature"),
    prop("Instrument:Sensor:TargetTemperature", Kind::F32, "SET-TEMP", "[degC] CCD temperature setpoint"),
    prop("Instrument:Sensor:XPixelSize", Kind::F32, "XPIXSZ", "[um] Pixel X axis size"),
    prop("Instrument:Sensor:YPixelSize", Kind::F32, "YPIXSZ", "[um] Pixel Y axis size"),
    prop("Observation:Location:Elevation", Kind::F64, "SITEELEV", "[m] Observation site elevation"),
    prop("Observation:Location:Latitude", Kind::F64, "SITELAT", "[deg] Observation site latitude"),
    prop("Observation:Location:Longitude", Kind::F64, "SITELONG", "[deg] Observation site longitude"),
    prop("Observation:Location:Name", Kind::Str, "SITENAME", "Observatory site name"),
    prop("Observer:Name", Kind::Str, "OBSERVER", "Observer name"),
    prop("Instrument:Telescope:Name", Kind::Str, "TELESCOP", "Name of telescope"),
    PropertyMap { scale: 1e-3, ..prop("Instrument:Telescope:FocalLength", Kind::F32, "FOCALLEN", "[m] Focal Length") },
    prop("Observation:Center:RA", Kind::F64, "RA", "[deg] RA of telescope"),
    prop("Observation:Center:Dec", Kind::F64, "DEC", "[deg] Declination of telescope"),
    prop("Observation:Object:Name", Kind::Str, "OBJECT", "Name of the object of interest"),
    prop("Instrument:Filter:Name", Kind::Str, "FILTER", "Active filter name"),
    prop("Observation:Meteorology:RelativeHumidity", Kind::F32, "HUMIDITY", "[percent] Relative humidity"),
    prop("Observation:Meteorology:AtmosphericPressure", Kind::F32, "PRESSURE", "[hPa] Air pressure"),
    prop("Observation:Meteorology:AmbientTemperature", Kind::F32, "AMBTEMP", "[degC] Ambient air temperature"),
    prop("Observation:Meteorology:WindDirection", Kind::F32, "WINDDIR", "[deg] Wind direction: 0=N, 180=S, 90=E, 270=W"),
    prop("Observation:Meteorology:WindGust", Kind::F32, "WINDGUST", "[kph] Wind gust"),
    prop("Observation:Meteorology:WindSpeed", Kind::F32, "WINDSPD", "[kph] Wind speed"),
    prop("Observation:Equinox", Kind::F64, "EQUINOX", "Equinox of celestial coordinate system"),
];

fn escape(output: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\r' => output.push_str("&#13;"),
            '\n' => output.push_str("&#10;"),
            '\t' => output.push_str("&#9;"),
            '\0'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => output.push('\u{fffd}'),
            _ => output.push(ch),
        }
    }
}

fn fits_value(value: &CardValue) -> String {
    match value {
        CardValue::Str(value) => format!("'{}'", value.replace('\'', "''")),
        CardValue::Int(value) => value.to_string(),
        CardValue::Float(value) => format!("{value:?}"),
        CardValue::Bool(value) => if *value { "T" } else { "F" }.to_owned(),
    }
}

pub(super) struct ImageXml {
    prefix: String,
    suffix: String,
    compression: XisfCompression,
    shuffled: bool,
    checksum: XisfChecksum,
}

impl ImageXml {
    pub(super) fn new(
        frame: &RawFrame,
        cards: &[Card],
        meta: &ImageMetadata,
        exposure_start: jiff::Timestamp,
        options: XisfWriteOptions,
    ) -> io::Result<Self> {
        let mut prefix = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xisf xmlns=\"{NAMESPACE}\" version=\"1.0\">\n<Metadata>\n"
        );
        write!(
            prefix,
            "<Property id=\"XISF:CreatorApplication\" type=\"String\">Ferrosky {}</Property>\n<Property id=\"XISF:CreationTime\" type=\"TimePoint\" value=\"{}\"/>\n",
            env!("CARGO_PKG_VERSION"),
            jiff::Timestamp::now()
        ).map_err(io::Error::other)?;
        if options.checksum != XisfChecksum::None {
            writeln!(
                prefix,
                "<Property id=\"XISF:ChecksumAlgorithms\" type=\"String\">{}</Property>",
                options.checksum.label()
            )
            .map_err(io::Error::other)?;
        }
        if options.compression != XisfCompression::None {
            writeln!(
                prefix,
                "<Property id=\"XISF:CompressionCodecs\" type=\"String\">{}{}</Property>",
                options.compression.label(),
                if options.shuffle { "+sh" } else { "" }
            )
            .map_err(io::Error::other)?;
        }
        write!(
            prefix,
            "</Metadata>\n<Image geometry=\"{}:{}:1\" sampleFormat=\"UInt16\" colorSpace=\"Gray\" byteOrder=\"little\"",
            frame.width, frame.height,
        ).map_err(io::Error::other)?;
        let mut suffix = String::from(">\n");
        write_properties(&mut suffix, cards, meta, exposure_start)?;
        write_cfa(&mut suffix, frame, cards)?;
        for card in cards {
            if matches!(
                card.key.as_str(),
                "SIMPLE" | "BITPIX" | "NAXIS" | "NAXIS1" | "NAXIS2" | "BZERO" | "BSCALE" | "EXTEND"
            ) {
                continue;
            }
            suffix.push_str("<FITSKeyword name=\"");
            escape(&mut suffix, &card.key);
            suffix.push_str("\" value=\"");
            escape(&mut suffix, &fits_value(&card.value));
            suffix.push_str("\" comment=\"");
            escape(&mut suffix, &card.comment);
            suffix.push_str("\"/>\n");
        }
        suffix.push_str("</Image>\n</xisf>\n");
        Ok(Self {
            prefix,
            suffix,
            compression: options.compression,
            shuffled: options.shuffle,
            checksum: options.checksum,
        })
    }

    pub(super) fn reserve(&self, decoded: usize) -> io::Result<u64> {
        // The attachment uses two decimal u64 fields, up to one SHA-512 digest and
        // a pair of decimal lengths per compression subblock.
        let limit = self
            .prefix
            .len()
            .checked_add(self.suffix.len())
            .and_then(|size| size.checked_add(512 + 48 * decoded.div_ceil(CHUNK)))
            .ok_or_else(|| invalid("XISF header size overflow"))?;
        if limit > super::MAX_HEADER {
            return Err(invalid("XISF metadata exceeds the header size limit"));
        }
        Ok(((PREAMBLE as usize + limit).div_ceil(ALIGNMENT) * ALIGNMENT) as u64)
    }

    pub(super) fn finish(
        mut self,
        position: u64,
        decoded: usize,
        block: &Encoded,
    ) -> io::Result<String> {
        let header = &mut self.prefix;
        write!(
            header,
            " location=\"attachment:{position}:{}\"",
            block.stored
        )
        .map_err(io::Error::other)?;
        if self.compression != XisfCompression::None {
            let (modifier, item_size) = if self.shuffled {
                ("+sh", ":2")
            } else {
                ("", "")
            };
            write!(
                header,
                " compression=\"{}{modifier}:{decoded}{item_size}\"",
                self.compression.label()
            )
            .map_err(io::Error::other)?;
            if block.blocks.len() != 1 || block.stored == decoded {
                header.push_str(" subblocks=\"");
                for (index, block) in block.blocks.iter().enumerate() {
                    if index != 0 {
                        header.push(':');
                    }
                    write!(header, "{},{}", block.stored, block.decoded)
                        .map_err(io::Error::other)?;
                }
                header.push('"');
            }
        }
        if let Some(digest) = &block.checksum {
            write!(header, " checksum=\"{}:{digest}\"", self.checksum.label())
                .map_err(io::Error::other)?;
        }
        header.push_str(&self.suffix);
        Ok(self.prefix)
    }
}

fn card_f64(cards: &[Card], key: &str) -> Option<f64> {
    cards
        .iter()
        .find(|card| card.key == key)
        .and_then(|card| match card.value {
            CardValue::Float(value) => Some(value),
            #[allow(clippy::cast_precision_loss)]
            CardValue::Int(value) => Some(value as f64),
            _ => None,
        })
}

fn write_property(
    output: &mut String,
    id: &str,
    kind: Kind,
    value: &str,
    comment: &str,
) -> io::Result<()> {
    write!(output, "<Property id=\"{id}\" type=\"{}\"", kind.label()).map_err(io::Error::other)?;
    if !comment.is_empty() {
        output.push_str(" comment=\"");
        escape(output, comment);
        output.push('"');
    }
    if matches!(kind, Kind::Str) {
        output.push('>');
        escape(output, value);
        output.push_str("</Property>\n");
    } else {
        output.push_str(" value=\"");
        escape(output, value);
        output.push_str("\"/>\n");
    }
    Ok(())
}

/// Write the XISF image properties that mirror the FITS keyword cards, using NINA's
/// property set and units (focal length and aperture in metres, focuser position in mm).
fn write_properties(
    output: &mut String,
    cards: &[Card],
    meta: &ImageMetadata,
    exposure_start: jiff::Timestamp,
) -> io::Result<()> {
    let first = &PROPERTY_MAP[0];
    write_property(
        output,
        first.id,
        first.kind,
        &exposure_start.to_string(),
        first.comment,
    )?;
    for map in &PROPERTY_MAP[1..] {
        let Some(card) = cards.iter().find(|card| card.key == map.keyword) else {
            continue;
        };
        let value = match (&card.value, map.kind) {
            (CardValue::Str(text), Kind::Str) => text.clone(),
            (CardValue::Int(value), Kind::Int | Kind::UInt) => value.to_string(),
            (CardValue::Int(_) | CardValue::Float(_), Kind::F32 | Kind::F64) => {
                let Some(number) = card_f64(cards, map.keyword) else {
                    continue;
                };
                let number = number * map.scale;
                match map.kind {
                    #[allow(clippy::cast_possible_truncation)]
                    Kind::F32 => format!("{}", number as f32),
                    _ => format!("{number:?}"),
                }
            }
            _ => continue,
        };
        write_property(output, map.id, map.kind, &value, map.comment)?;
    }
    if let (Some(focal), Some(ratio)) = (card_f64(cards, "FOCALLEN"), card_f64(cards, "FOCRATIO"))
        && focal > 0.0
        && ratio > 0.0
    {
        #[allow(clippy::cast_possible_truncation)]
        let aperture = (focal / ratio / 1e3) as f32;
        write_property(
            output,
            "Instrument:Telescope:Aperture",
            Kind::F32,
            &aperture.to_string(),
            "[m] Aperture",
        )?;
    }
    if let Some(target) = &meta.target.coordinates {
        write_property(
            output,
            "Observation:Object:RA",
            Kind::F64,
            &format!("{:?}", target.ra.deg()),
            "[deg] RA of imaged object",
        )?;
        write_property(
            output,
            "Observation:Object:Dec",
            Kind::F64,
            &format!("{:?}", target.dec.deg()),
            "[deg] Declination of imaged object",
        )?;
    }
    if let (Some(position), Some(step)) = (card_f64(cards, "FOCPOS"), card_f64(cards, "FOCUSSZ")) {
        #[allow(clippy::cast_possible_truncation)]
        let distance = (position * step / 1e3) as f32;
        write_property(
            output,
            "Instrument:Focuser:Position",
            Kind::F32,
            &distance.to_string(),
            "[mm] Focuser position from the device origin",
        )?;
    }
    write_property(
        output,
        "Image:FrameNumber",
        Kind::UInt,
        &meta.image.exposure_number.to_string(),
        "Exposure number within the sequence",
    )
}

fn write_cfa(output: &mut String, frame: &RawFrame, cards: &[Card]) -> io::Result<()> {
    let Some(CardValue::Str(pattern)) = cards
        .iter()
        .find(|card| card.key == "BAYERPAT")
        .map(|card| &card.value)
    else {
        return Ok(());
    };
    let channels = pattern.as_bytes();
    if channels.len() != 4 || !channels.iter().all(|c| matches!(c, b'R' | b'G' | b'B')) {
        return Ok(());
    }
    let x_offset = usize::from(frame.bayer_offset.0 & 1);
    let y_offset = usize::from(frame.bayer_offset.1 & 1);
    let shifted: String = (0..4)
        .map(|index| {
            char::from(channels[((index / 2 + y_offset) % 2) * 2 + ((index + x_offset) % 2)])
        })
        .collect();
    writeln!(
        output,
        "<ColorFilterArray pattern=\"{shifted}\" width=\"2\" height=\"2\"/>"
    )
    .map_err(io::Error::other)
}
