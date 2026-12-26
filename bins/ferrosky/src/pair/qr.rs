// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! QR Model 2 encoder for pairing codes and links: Versions 1 to 5 at level L, alphanumeric
//! mode, one Reed–Solomon block. A pairing link with a TLS fingerprint (131 characters)
//! fits Version 5. Mask 0 keeps the terminal output reproducible.

const FORMAT: u16 = 0x77c4; // L, mask 0, with BCH bits and the fixed XOR mask.
const CHARACTERS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:";
/// `(data codewords, error correction codewords)` for Versions 1 to 5 at level L.
const VERSIONS: [(usize, usize); 5] = [(19, 7), (34, 10), (55, 15), (80, 20), (108, 26)];
type Matrix = Vec<Vec<Option<bool>>>;

fn append_bits(data: &mut [u8], offset: &mut usize, value: usize, bits: usize) {
    for bit in (0..bits).rev() {
        if value >> bit & 1 == 1 {
            data[*offset / 8] |= 1 << (7 - *offset % 8);
        }
        *offset += 1;
    }
}

fn multiply(mut left: u8, mut right: u8) -> u8 {
    let mut result = 0;
    while right != 0 {
        if right & 1 != 0 {
            result ^= left;
        }
        let carry = left & 0x80 != 0;
        left <<= 1;
        if carry {
            left ^= 0x1d; // x^8 + x^4 + x^3 + x^2 + 1
        }
        right >>= 1;
    }
    result
}

/// Coefficients below the leading term of the generator polynomial of the given degree.
fn generator(degree: usize) -> Vec<u8> {
    let mut poly = vec![1_u8];
    let mut root = 1_u8;
    for _ in 0..degree {
        // Multiply by (x + root).
        let mut next = vec![0_u8; poly.len() + 1];
        for (index, &coefficient) in poly.iter().enumerate() {
            next[index] ^= coefficient;
            next[index + 1] ^= multiply(coefficient, root);
        }
        poly = next;
        root = multiply(root, 2);
    }
    poly.split_off(1)
}

/// Codewords and version (1-based) of the smallest symbol that holds `text`.
fn encode(text: &str) -> Option<(Vec<u8>, usize)> {
    let values: Vec<_> = text
        .bytes()
        .map(|byte| CHARACTERS.iter().position(|&item| item == byte))
        .collect::<Option<_>>()?;
    let bits = 4 + 9 + 11 * (values.len() / 2) + 6 * (values.len() % 2);
    let (index, &(data, ecc)) = VERSIONS
        .iter()
        .enumerate()
        .find(|(_, (data, _))| bits <= data * 8)?;
    let mut words = vec![0; data + ecc];
    let mut offset = 0;
    append_bits(&mut words, &mut offset, 0b0010, 4);
    append_bits(&mut words, &mut offset, values.len(), 9);
    for chunk in values.chunks(2) {
        if let [first, second] = chunk {
            append_bits(&mut words, &mut offset, first * 45 + second, 11);
        } else {
            append_bits(&mut words, &mut offset, chunk[0], 6);
        }
    }
    // Zero terminator of up to four bits; the next partial byte is already zero-padded.
    offset = (offset + 4).min(data * 8);
    for (index, word) in words[offset.div_ceil(8)..data].iter_mut().enumerate() {
        *word = [0xec, 0x11][index % 2];
    }

    let generator = generator(ecc);
    let mut remainder = vec![0; ecc];
    for &word in &words[..data] {
        let factor = word ^ remainder[0];
        remainder.rotate_left(1);
        remainder[ecc - 1] = 0;
        for (byte, &coefficient) in remainder.iter_mut().zip(&generator) {
            *byte ^= multiply(factor, coefficient);
        }
    }
    words[data..].copy_from_slice(&remainder);
    Some((words, index + 1))
}

fn square(matrix: &mut Matrix, center_x: usize, center_y: usize, radius: usize, white: &[usize]) {
    for (y, row) in matrix.iter_mut().enumerate() {
        for (x, cell) in row.iter_mut().enumerate() {
            let distance = x.abs_diff(center_x).max(y.abs_diff(center_y));
            if distance <= radius {
                *cell = Some(!white.contains(&distance));
            }
        }
    }
}

fn function_modules(version: usize) -> Matrix {
    let side = 17 + 4 * version;
    let mut matrix = vec![vec![None; side]; side];
    for (x, y) in [(3, 3), (side - 4, 3), (3, side - 4)] {
        square(&mut matrix, x, y, 4, &[2, 4]);
    }
    if version >= 2 {
        square(&mut matrix, side - 7, side - 7, 2, &[1]);
    }
    for at in 8..side - 8 {
        let black = Some(at.is_multiple_of(2));
        matrix[6][at] = black;
        matrix[at][6] = black;
    }
    let format_bit = |i| Some(FORMAT & (1_u16 << i) != 0);
    for (index, row) in matrix[..6].iter_mut().enumerate() {
        row[8] = format_bit(index);
    }
    matrix[7][8] = format_bit(6);
    matrix[8][8] = format_bit(7);
    matrix[8][7] = format_bit(8);
    for index in 9..15 {
        matrix[8][14 - index] = format_bit(index);
    }
    for index in 0..8 {
        matrix[8][side - 1 - index] = format_bit(index);
    }
    for index in 8..15 {
        matrix[side - 15 + index][8] = format_bit(index);
    }
    matrix[side - 8][8] = Some(true);
    matrix
}

fn modules(text: &str) -> Option<Matrix> {
    let (words, version) = encode(text)?;
    let mut matrix = function_modules(version);
    let side = matrix.len();
    let mut offset = 0;
    let mut right = side - 1;
    let mut upward = true;
    loop {
        for row in 0..side {
            let y = if upward { side - 1 - row } else { row };
            for x in [right, right - 1] {
                if matrix[y][x].is_none() {
                    // Remainder bits after the last codeword are zero.
                    let bit = words
                        .get(offset / 8)
                        .is_some_and(|word| word >> (7 - offset % 8) & 1 != 0);
                    matrix[y][x] = Some(bit ^ (x + y).is_multiple_of(2));
                    offset += 1;
                }
            }
        }
        upward = !upward;
        if right < 3 {
            break;
        }
        right -= 2;
        if right == 6 {
            right = 5; // Skip the vertical timing pattern.
        }
    }
    Some(matrix)
}

pub(crate) fn render(text: &str) -> Option<String> {
    const QUIET: usize = 4;
    let matrix = modules(text)?;
    let side = matrix.len();
    let width = side + 2 * QUIET;
    let mut out = String::new();
    for y in 0..width {
        for x in 0..width {
            let black = (QUIET..QUIET + side).contains(&x)
                && (QUIET..QUIET + side).contains(&y)
                && matrix[y - QUIET][x - QUIET] == Some(true);
            out.push_str(if black { "[40m  " } else { "[47m  " });
        }
        out.push_str(
            "[0m
",
        );
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_symbol_matches_an_independent_encoder() {
        let symbol = modules("2345-6789-ABCD-EFGH").unwrap();
        let actual: Vec<String> = symbol
            .iter()
            .map(|row| {
                row.iter()
                    .map(|bit| if bit.unwrap() { '1' } else { '0' })
                    .collect()
            })
            .collect();
        // ReportLab Model 2 symbol, Version 1-L, alphanumeric, mask 0.
        let expected = [
            "111111100010101111111",
            "100000100000101000001",
            "101110101010001011101",
            "101110100000101011101",
            "101110100100101011101",
            "100000100111001000001",
            "111111101010101111111",
            "000000001011000000000",
            "111011111010111000100",
            "001100011111011011000",
            "000001101101111011110",
            "011111001011011110000",
            "111001110111100101011",
            "000000001010111011010",
            "111111101010101001000",
            "100000101010111000100",
            "101110101100000000100",
            "101110100011100000110",
            "101110101110010010001",
            "100000101010011110111",
            "111111101110100000101",
        ];
        assert_eq!(actual, expected);
        assert!(modules("invalid code").is_none());
    }

    fn bits(symbol: &Matrix) -> Vec<String> {
        symbol
            .iter()
            .map(|row| {
                row.iter()
                    .map(|bit| if bit.unwrap() { '1' } else { '0' })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn pairing_links_match_an_independent_encoder() {
        const LINK: &str = "FSKPAIR1:2345-6789-ABCD-EFGH-JKLM:0193A7C2B1D87E3F9A1B2C3D4E5F6A7B";
        // ReportLab Model 2 symbols, level L, alphanumeric, mask 0.
        let version_3 = [
            "11111110010011101010001111111",
            "10000010001110110100001000001",
            "10111010111010110110001011101",
            "10111010011101001000001011101",
            "10111010001000111010001011101",
            "10000010010000011100101000001",
            "11111110101010101010101111111",
            "00000000111011100101000000000",
            "11101111101101101010111000100",
            "10100000001101101100000100001",
            "10000110110000100110010101111",
            "11011001100100010101111001011",
            "10001011000010111101011110000",
            "01100100100111110100001110001",
            "10100010011110011100110000001",
            "00011000110011011101111111001",
            "10101110101110101011011010111",
            "01110000011100100001101110001",
            "10110010111010111100010011010",
            "01000001100101011101111111101",
            "10110111011010001000111111000",
            "00000000101011011001100010111",
            "11111110110011100110101010001",
            "10000010100110110101100011000",
            "10111010100000011011111111101",
            "10111010001101010011101111011",
            "10111010100010101100111011101",
            "10000010101110001100010100011",
            "11111110111110110110010110001",
        ];
        assert_eq!(bits(&modules(LINK).unwrap()), version_3);
        let version_5 = [
            "1111111000100011101001000011101111111",
            "1000001001000110001111110110001000001",
            "1011101010010000101000001110001011101",
            "1011101001001000010111001101001011101",
            "1011101001001111001000010110001011101",
            "1000001000111001110101011101101000001",
            "1111111010101010101010101010101111111",
            "0000000010010010110101110111000000000",
            "1110111110001111000111001101111000100",
            "0010010100011000010001011101000000010",
            "0001111110011010001101101110110111001",
            "0001010100101101111000010110110001111",
            "1100011110110001110111001111001011011",
            "0010110011110111101001010010001110111",
            "0101101000000111001000001100110000001",
            "1100010000010011010111010100100101000",
            "0010001110001001000011010011001111111",
            "1010110101111100101001101001011111001",
            "0010001001011011100111100100101101111",
            "0000010111101101111100101100000100011",
            "0010101111010011101110111011110110000",
            "1110010110110001111011101101110010001",
            "1000101001000100101000101110110000101",
            "0000010011010001111011111110110011001",
            "1111111010101001010100000111110100011",
            "0100000101011101110001110111010001101",
            "1000101101111010111001101010101000110",
            "0101110111101110100110011000110011101",
            "1000111001010010110110111010111110100",
            "0000000010110011010111010111100011111",
            "1111111011000101100101011001101010000",
            "1000001011010000010101010100100011100",
            "1011101010101000010100001010111111101",
            "1011101000011101111010111011111010010",
            "1011101010011010011110010010100111011",
            "1000001010001111001111000101010111011",
            "1111111010010010001110001000101101101",
        ];
        let with_fingerprint =
            format!("{LINK}:00112233445566778899AABBCCDDEEFF00112233445566778899AABBCCDDEEFF");
        assert_eq!(bits(&modules(&with_fingerprint).unwrap()), version_5);
        assert!(modules(&format!("{with_fingerprint}{}", "A".repeat(40))).is_none());
        assert!(render(&with_fingerprint).is_some());
    }
}
