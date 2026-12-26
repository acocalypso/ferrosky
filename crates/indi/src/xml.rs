// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use std::borrow::Cow;
use std::collections::BTreeMap;

use crate::framing::is_xml_space;

#[derive(Clone, Copy, Debug)]
pub(crate) struct InvalidXml;

pub(crate) struct Tag<'a> {
    pub(crate) name: &'a str,
    attributes: BTreeMap<&'a str, Cow<'a, str>>,
    pub(crate) empty: bool,
}

impl Tag<'_> {
    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        self.attributes.get(name).map(Cow::as_ref)
    }
}

pub(crate) struct Reader<'a>(&'a str);

impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Result<Self, InvalidXml> {
        Ok(Self(std::str::from_utf8(bytes).map_err(|_| InvalidXml)?))
    }

    pub(crate) fn start(&mut self) -> Result<Tag<'a>, InvalidXml> {
        self.consume("<")?;
        let name = self.name()?;
        let mut attributes = BTreeMap::new();
        loop {
            let before = self.0.len();
            self.space();
            let empty = self.0.starts_with("/>");
            if empty || self.0.starts_with('>') {
                self.0 = &self.0[if empty { 2 } else { 1 }..];
                return Ok(Tag {
                    name,
                    attributes,
                    empty,
                });
            }
            if self.0.len() == before {
                return Err(InvalidXml);
            }
            let attribute = self.name()?;
            self.space();
            self.consume("=")?;
            self.space();
            let quote = match self.0.as_bytes().first() {
                Some(b'\'') => '\'',
                Some(b'"') => '"',
                _ => return Err(InvalidXml),
            };
            let (value, rest) = self.0[1..].split_once(quote).ok_or(InvalidXml)?;
            if value.contains('<') || attributes.insert(attribute, unescape(value)?).is_some() {
                return Err(InvalidXml);
            }
            self.0 = rest;
        }
    }

    pub(crate) fn end(&mut self, name: &str) -> Result<(), InvalidXml> {
        self.consume("</")?;
        if self.name()? != name {
            return Err(InvalidXml);
        }
        self.space();
        self.consume(">")
    }

    pub(crate) fn text(&mut self) -> Result<Cow<'a, str>, InvalidXml> {
        let (text, rest) = self.0.split_at(self.0.find('<').ok_or(InvalidXml)?);
        self.0 = rest;
        let mut text = character_data(text)?;
        while !self.0.starts_with("</") {
            if let Some(cdata) = self.0.strip_prefix("<![CDATA[") {
                let (data, rest) = cdata.split_once("]]>").ok_or(InvalidXml)?;
                if !data.chars().all(is_xml_char) {
                    return Err(InvalidXml);
                }
                text.to_mut().push_str(data);
                self.0 = rest;
            } else if !self.comment()? {
                return Err(InvalidXml);
            }
            let (tail, rest) = self.0.split_at(self.0.find('<').ok_or(InvalidXml)?);
            if !tail.is_empty() {
                text.to_mut().push_str(&character_data(tail)?);
            }
            self.0 = rest;
        }
        Ok(text)
    }

    pub(crate) fn next_child(&mut self) -> Result<bool, InvalidXml> {
        loop {
            self.space();
            if !self.comment()? {
                return Ok(!self.0.starts_with("</"));
            }
        }
    }

    pub(crate) fn finish(self) -> Result<(), InvalidXml> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(InvalidXml)
        }
    }

    fn comment(&mut self) -> Result<bool, InvalidXml> {
        let Some(content) = self.0.strip_prefix("<!--") else {
            return Ok(false);
        };
        let (comment, rest) = content.split_once("-->").ok_or(InvalidXml)?;
        if comment.contains("--") || comment.ends_with('-') {
            return Err(InvalidXml);
        }
        self.0 = rest;
        Ok(true)
    }

    fn name(&mut self) -> Result<&'a str, InvalidXml> {
        if !self
            .0
            .as_bytes()
            .first()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
        {
            return Err(InvalidXml);
        }
        let end = self
            .0
            .bytes()
            .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
            .count();
        let (name, rest) = self.0.split_at(end);
        self.0 = rest;
        Ok(name)
    }

    fn space(&mut self) {
        self.0 = self
            .0
            .trim_start_matches(|ch: char| ch.is_ascii() && is_xml_space(ch as u8));
    }

    fn consume(&mut self, token: &str) -> Result<(), InvalidXml> {
        self.0 = self.0.strip_prefix(token).ok_or(InvalidXml)?;
        Ok(())
    }
}

fn character_data(text: &str) -> Result<Cow<'_, str>, InvalidXml> {
    if text.contains("]]>") {
        return Err(InvalidXml);
    }
    unescape(text)
}

fn unescape(text: &str) -> Result<Cow<'_, str>, InvalidXml> {
    if !text.chars().all(is_xml_char) {
        return Err(InvalidXml);
    }
    if !text.contains('&') {
        return Ok(Cow::Borrowed(text));
    }
    let mut decoded = String::new();
    let mut rest = text;
    while let Some((plain, entity)) = rest.split_once('&') {
        let (entity, tail) = entity.split_once(';').ok_or(InvalidXml)?;
        decoded.push_str(plain);
        decoded.push(match entity {
            "amp" => '&',
            "apos" => '\'',
            "gt" => '>',
            "lt" => '<',
            "quot" => '"',
            _ => decode_char_ref(entity).ok_or(InvalidXml)?,
        });
        rest = tail;
    }
    decoded.push_str(rest);
    Ok(Cow::Owned(decoded))
}

fn decode_char_ref(entity: &str) -> Option<char> {
    let entity = entity.strip_prefix('#')?;
    let (digits, radix) = entity
        .strip_prefix('x')
        .map_or((entity, 10), |digits| (digits, 16));
    if !digits.chars().all(|ch| ch.is_digit(radix)) {
        return None;
    }
    char::from_u32(u32::from_str_radix(digits, radix).ok()?).filter(|ch| is_xml_char(*ch))
}

fn is_xml_char(ch: char) -> bool {
    matches!(ch, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}')
}

pub(crate) fn escape(output: &mut String, value: &str) -> Result<(), InvalidXml> {
    for ch in value.chars() {
        output.push_str(match ch {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '"' => "&quot;",
            '\'' => "&apos;",
            '\t' => "&#9;",
            '\n' => "&#10;",
            '\r' => "&#13;",
            ch if is_xml_char(ch) => {
                output.push(ch);
                continue;
            }
            _ => return Err(InvalidXml),
        });
    }
    Ok(())
}
