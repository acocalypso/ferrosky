// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/INDIClient.cs

//! Incremental framing of the XML elements on an INDI connection.

use bytes::{Buf, Bytes, BytesMut};
use thiserror::Error;

/// Failure that prevents framing further elements on this connection.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum FrameError {
    /// The current element exceeded the configured byte limit.
    #[error("INDI element exceeds {0} bytes")]
    TooLarge(usize),
    /// The input contains unexpected data or unsupported markup.
    #[error("invalid INDI stream framing")]
    Invalid,
    /// Framing already failed on this stream.
    #[error("INDI stream framing has failed")]
    Failed,
}

#[derive(Debug, Default)]
enum Scan {
    #[default]
    Text,
    Markup,
    Declaration,
    Tag {
        closing: bool,
        quote: Option<u8>,
        previous: u8,
    },
    Special {
        prefix: &'static [u8],
        suffix: &'static [u8],
        matched: usize,
    },
}

impl Scan {
    fn after_open(byte: u8, depth: usize) -> Result<Self, FrameError> {
        Ok(match byte {
            b'!' => Self::Declaration,
            b'?' if depth == 0 => Self::Special {
                prefix: b"",
                suffix: b"?>",
                matched: 0,
            },
            byte if (byte == b'/' && depth > 0) || byte.is_ascii_alphabetic() || byte == b'_' => {
                Self::Tag {
                    closing: byte == b'/',
                    quote: None,
                    previous: byte,
                }
            }
            _ => return Err(FrameError::Invalid),
        })
    }
}

/// Scans one element at a time in an append-only receive buffer.
///
/// Keep the same buffer between calls and append each socket read to it. Returned elements
/// share the buffer allocation. After a framing error, discard the framer and connection.
#[derive(Debug)]
pub struct Framer {
    limit: usize,
    cursor: usize,
    depth: usize,
    scan: Scan,
    failed: bool,
}

impl Framer {
    /// Creates a framer with a maximum byte length per XML element or standalone comment.
    #[must_use]
    pub fn new(max_frame_bytes: usize) -> Self {
        Self {
            limit: max_frame_bytes,
            cursor: 0,
            depth: 0,
            scan: Scan::Text,
            failed: false,
        }
    }

    /// Removes and returns the next complete element, if present.
    pub fn next_frame(&mut self, input: &mut BytesMut) -> Result<Option<Bytes>, FrameError> {
        if self.failed {
            return Err(FrameError::Failed);
        }
        let result = self.scan_next(input);
        self.failed = result.is_err();
        result
    }

    fn scan_next(&mut self, input: &mut BytesMut) -> Result<Option<Bytes>, FrameError> {
        while self.cursor < input.len() {
            if self.cursor == 0 {
                let whitespace = input.iter().take_while(|byte| is_xml_space(**byte)).count();
                input.advance(whitespace);
                if input.is_empty() {
                    break;
                }
            }
            if self.cursor == self.limit {
                return Err(FrameError::TooLarge(self.limit));
            }
            let byte = input[self.cursor];
            self.cursor += 1;
            match &mut self.scan {
                Scan::Text if byte == b'<' => self.scan = Scan::Markup,
                Scan::Text if self.depth != 0 => {}
                Scan::Text => return Err(FrameError::Invalid),
                Scan::Markup => self.scan = Scan::after_open(byte, self.depth)?,
                Scan::Declaration => {
                    let (prefix, suffix): (&[u8], &[u8]) = match byte {
                        b'-' => (b"-", b"-->"),
                        b'[' if self.depth > 0 => (b"CDATA[", b"]]>"),
                        _ => return Err(FrameError::Invalid),
                    };
                    self.scan = Scan::Special {
                        prefix,
                        suffix,
                        matched: 0,
                    };
                }
                Scan::Tag {
                    closing,
                    quote,
                    previous,
                } => {
                    if let Some(delimiter) = quote {
                        if byte == *delimiter {
                            *quote = None;
                        }
                    } else {
                        match byte {
                            b'\'' | b'"' if !*closing => *quote = Some(byte),
                            b'<' => return Err(FrameError::Invalid),
                            b'>' => {
                                if *closing {
                                    self.depth -= 1;
                                } else if *previous != b'/' {
                                    self.depth += 1;
                                }
                                self.scan = Scan::Text;
                                if self.depth == 0 {
                                    let length = std::mem::take(&mut self.cursor);
                                    return Ok(Some(input.split_to(length).freeze()));
                                }
                                continue;
                            }
                            _ => {}
                        }
                    }
                    *previous = byte;
                }
                Scan::Special {
                    prefix,
                    suffix,
                    matched,
                } => {
                    if let Some((expected, rest)) = prefix.split_first() {
                        if byte != *expected {
                            return Err(FrameError::Invalid);
                        }
                        *prefix = rest;
                    } else {
                        if byte == suffix[*matched] {
                            *matched += 1;
                        } else if byte != suffix[0] {
                            *matched = 0;
                        } else if *matched < suffix.len() - 1 {
                            *matched = 1;
                        }
                        if *matched == suffix.len() {
                            self.scan = Scan::Text;
                            if self.depth == 0 {
                                input.advance(std::mem::take(&mut self.cursor));
                            }
                        }
                    }
                }
            }
        }
        Ok(None)
    }
}

pub(crate) fn is_xml_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_fragmented_elements_and_preserves_order() {
        let messages: &[&[u8]] = &[
            b"<defTextVector device='A > B'><defText name=\"X\"><![CDATA[<x>]]></defText></defTextVector>",
            b"<message message='a&gt;b'/>",
            b"<delProperty device='A'/>",
        ];
        let mut input = BytesMut::new();
        let mut output = Vec::new();
        let mut framer = Framer::new(1024);
        for &byte in b"<?xml version=\"1.0\"?>\n<!-- header -->\n"
            .iter()
            .chain(messages.iter().flat_map(|message| message.iter()))
        {
            input.extend_from_slice(&[byte]);
            if let Some(frame) = framer.next_frame(&mut input).unwrap() {
                output.push(frame);
            }
        }
        assert_eq!(output, messages);
        assert!(input.is_empty());
    }

    #[test]
    fn scans_large_partial_blob_once_and_bounds_each_element() {
        let mut input = BytesMut::from(&b"<setBLOBVector><oneBLOB>"[..]);
        let mut framer = Framer::new(4 * 1024 * 1024);
        for _ in 0..1024 {
            input.extend_from_slice(&[b'A'; 2048]);
            assert!(framer.next_frame(&mut input).unwrap().is_none());
            assert_eq!(framer.cursor, input.len());
        }
        input.extend_from_slice(b"</oneBLOB></setBLOBVector><message/>");
        assert!(framer.next_frame(&mut input).unwrap().unwrap().len() > 2 * 1024 * 1024);
        assert_eq!(
            framer.next_frame(&mut input).unwrap().unwrap(),
            b"<message/>"[..]
        );

        let mut input = BytesMut::from(&b"<a/><b/>"[..]);
        let mut framer = Framer::new(4);
        assert!(framer.next_frame(&mut input).unwrap().is_some());
        assert!(framer.next_frame(&mut input).unwrap().is_some());
        input.extend_from_slice(b"<abc/>");
        assert_eq!(framer.next_frame(&mut input), Err(FrameError::TooLarge(4)));
    }

    #[test]
    fn rejects_document_types() {
        let mut input = BytesMut::from(&b"<!DOCTYPE x SYSTEM 'file:///secret'><x/>"[..]);
        let mut framer = Framer::new(1024);
        assert_eq!(framer.next_frame(&mut input), Err(FrameError::Invalid));
        assert_eq!(framer.next_frame(&mut input), Err(FrameError::Failed));
    }
}
