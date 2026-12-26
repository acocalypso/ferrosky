// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! FITS `RICE_1` tile codec for 16-bit storage values.
//!
//! FITS 4.0 section 10.4.1 specifies the tile parameters. The bitstream uses a
//! big-endian seed followed by blocks of folded, wrapping differences.

use std::io;

/// Default FITS Rice block length in pixels.
pub(super) const BLOCK_SIZE_U8: u8 = 32;
const BLOCK_SIZE: usize = BLOCK_SIZE_U8 as usize;
const MODE_BITS: u32 = 4;
const SAMPLE_BITS: u32 = 16;
const DIRECT: u16 = 15;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn fold(difference: i16) -> u16 {
    let bits = u16::from_ne_bytes(difference.to_ne_bytes());
    (bits << 1) ^ 0_u16.wrapping_sub(bits >> 15)
}

fn unfold(folded: u16) -> i16 {
    let bits = (folded >> 1) ^ 0_u16.wrapping_sub(folded & 1);
    i16::from_ne_bytes(bits.to_ne_bytes())
}

/// Encode one nonempty tile using the default 32-pixel blocks.
pub(super) fn encode(samples: &[i16]) -> io::Result<Vec<u8>> {
    let Some(&seed) = samples.first() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "empty Rice tile",
        ));
    };
    let max_bytes = samples
        .len()
        .checked_mul(2)
        .and_then(|bytes| bytes.checked_add(samples.len().div_ceil(BLOCK_SIZE).div_ceil(2)))
        .and_then(|bytes| bytes.checked_add(2))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Rice tile is too large"))?;
    let mut output = BitOutput::default();
    output
        .bytes
        .try_reserve_exact(max_bytes)
        .map_err(io::Error::other)?;
    output.bytes.extend_from_slice(&seed.to_be_bytes());

    let mut previous = seed;
    let mut residuals = [0; BLOCK_SIZE];
    for block in samples.chunks(BLOCK_SIZE) {
        let values = &mut residuals[..block.len()];
        let mut sum = 0_u32;
        for (&sample, residual) in block.iter().zip(values.iter_mut()) {
            *residual = fold(sample.wrapping_sub(previous));
            sum += u32::from(*residual);
            previous = sample;
        }
        if sum == 0 {
            output.write(0, MODE_BITS);
            continue;
        }
        let count = u32::try_from(block.len()).map_err(io::Error::other)?;
        let k = (sum / count).max(1).ilog2().saturating_sub(1).min(13);
        let rice_bits = values.iter().fold(0, |size, &residual| {
            size + (u32::from(residual) >> k) + 1 + k
        });
        if rice_bits >= SAMPLE_BITS * count {
            output.write(u32::from(DIRECT), MODE_BITS);
            for &residual in values.iter() {
                output.write(u32::from(residual), SAMPLE_BITS);
            }
        } else {
            output.write(k + 1, MODE_BITS);
            for &residual in values.iter() {
                output.rice(u32::from(residual), k);
            }
        }
    }

    Ok(output.finish())
}

/// Decode one tile into its preallocated destination, using the FITS block length.
pub(super) fn decode(bytes: &[u8], samples: &mut [i16], block_size: usize) -> io::Result<()> {
    if !matches!(block_size, 16 | BLOCK_SIZE) || samples.is_empty() {
        return Err(invalid("invalid Rice block or tile length"));
    }
    let (seed, encoded) = bytes
        .split_first_chunk::<2>()
        .ok_or_else(|| invalid("missing Rice seed"))?;
    let mut previous = i16::from_be_bytes(*seed);
    let mut input = BitInput {
        bytes: encoded,
        pending: 0,
        bits: 0,
    };
    for block in samples.chunks_mut(block_size) {
        let mode = input.read(MODE_BITS)?;
        if mode == 0 {
            block.fill(previous);
            continue;
        }
        for sample in block {
            let residual = if mode == DIRECT {
                input.read(SAMPLE_BITS)?
            } else {
                input.rice(u32::from(mode - 1))?
            };
            previous = previous.wrapping_add(unfold(residual));
            *sample = previous;
        }
    }
    if !input.bytes.is_empty() || input.bits >= 8 || input.pending & bit_mask(input.bits) != 0 {
        return Err(invalid("trailing data in Rice tile"));
    }
    Ok(())
}

fn bit_mask(width: u32) -> u32 {
    (1_u32 << width) - 1
}

#[derive(Default)]
struct BitOutput {
    bytes: Vec<u8>,
    pending: u32,
    bits: u32,
}

impl BitOutput {
    fn write(&mut self, value: u32, width: u32) {
        self.pending = (self.pending << width) | value;
        self.bits += width;
        while self.bits >= 8 {
            self.bits -= 8;
            self.bytes
                .push((self.pending >> self.bits).to_le_bytes()[0]);
        }
    }

    fn rice(&mut self, residual: u32, k: u32) {
        let zeroes = residual >> k;
        // Finish the current byte before appending entire bytes of the unary prefix.
        let head = zeroes.min((8 - self.bits) % 8);
        self.write(0, head);
        let zeroes = zeroes - head;
        self.bytes.resize(self.bytes.len() + zeroes as usize / 8, 0);
        self.write(1, zeroes % 8 + 1);
        self.write(residual & bit_mask(k), k);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits != 0 {
            self.write(0, 8 - self.bits);
        }
        self.bytes
    }
}

struct BitInput<'a> {
    bytes: &'a [u8],
    pending: u32,
    bits: u32,
}

impl BitInput<'_> {
    fn refill(&mut self) -> io::Result<()> {
        let (&byte, rest) = self
            .bytes
            .split_first()
            .ok_or_else(|| invalid("truncated Rice tile"))?;
        self.pending = (self.pending << 8) | u32::from(byte);
        self.bits += 8;
        self.bytes = rest;
        Ok(())
    }

    fn read(&mut self, width: u32) -> io::Result<u16> {
        while self.bits < width {
            self.refill()?;
        }
        self.bits -= width;
        let value = (self.pending >> self.bits) & bit_mask(width);
        let [low, high, _, _] = value.to_le_bytes();
        Ok(u16::from_le_bytes([low, high]))
    }

    fn rice(&mut self, k: u32) -> io::Result<u16> {
        let mut quotient = 0;
        loop {
            if self.bits == 0 {
                self.refill()?;
            }
            let zeros = (self.pending << (u32::BITS - self.bits))
                .leading_zeros()
                .min(self.bits);
            quotient += zeros;
            if quotient > u32::from(u16::MAX) >> k {
                return Err(invalid("Rice difference exceeds 16 bits"));
            }
            self.bits -= zeros;
            if self.bits != 0 {
                self.bits -= 1;
                break;
            }
        }
        let remainder = self.read(k)?;
        Ok(u16::try_from(quotient << k).map_err(io::Error::other)? | remainder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_reference_blocks_from_astropy() {
        // Generated with Astropy 8.0.3 Rice1(bytepix=2, tilesize=len(samples)).
        let fixtures: &[(&[u8], &[i16], usize)] = &[
            (&[0x00, 0x07, 0x00], &[7], 32),
            (&[0x00, 0x07, 0x19, 0x24], &[7, 8, 9, 10], 32),
            (
                &[0x80, 0x00, 0x1a, 0x40],
                &[i16::MIN, i16::MAX, i16::MIN],
                32,
            ),
            (
                &[0x00, 0x00, 0xf0, 0x00, 0x0f, 0xff, 0xf0],
                &[0, i16::MIN],
                32,
            ),
            (
                &[
                    0x00, 0x00, 0xb8, 0x00, 0x40, 0x01, 0xff, 0xc8, 0x0d, 0x03, 0x40,
                ],
                &[0, 1024, -1024, 3, -4],
                32,
            ),
            (
                &[0x00, 0x07, 0x01, 0x24, 0x80],
                &[7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 8, 9, 10],
                16,
            ),
        ];
        for &(encoded, expected, block_size) in fixtures {
            let mut decoded = vec![0; expected.len()];
            decode(encoded, &mut decoded, block_size).unwrap();
            assert_eq!(decoded, expected);
        }
    }

    #[test]
    fn round_trips_flat_smooth_and_full_range_tiles() {
        let smooth = (0..97_i16).map(|x| 100 - x / 2).collect::<Vec<_>>();
        let full_range = (0..113_u16)
            .map(|x| i16::from_ne_bytes(x.wrapping_mul(27183).to_ne_bytes()))
            .collect::<Vec<_>>();
        for samples in [&[2048; 65][..], &smooth, &full_range] {
            let encoded = encode(samples).unwrap();
            let mut decoded = vec![0; samples.len()];
            decode(&encoded, &mut decoded, BLOCK_SIZE).unwrap();
            assert_eq!(decoded, samples);
        }
        assert_eq!(encode(&[7, 8, 9, 10]).unwrap(), [0x00, 0x07, 0x19, 0x24]);
        assert_eq!(
            encode(&[0, i16::MIN]).unwrap(),
            [0x00, 0x00, 0xf0, 0x00, 0x0f, 0xff, 0xf0]
        );
        assert!(encode(&[]).is_err());
    }

    #[test]
    fn rejects_truncation_invalid_padding_and_invalid_block_size() {
        let valid = [0x00, 0x07, 0x19, 0x24];
        let mut samples = [0; 4];
        for length in 0..valid.len() {
            assert!(decode(&valid[..length], &mut samples, BLOCK_SIZE).is_err());
        }
        assert!(decode(&[0x00, 0x07, 0x19, 0x25], &mut samples, BLOCK_SIZE).is_err());
        assert!(decode(&valid, &mut samples, 8).is_err());
    }
}
