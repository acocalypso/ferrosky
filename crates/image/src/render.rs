// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Preview renderer: downsample (fused superpixel debayer) -> LUT stretch -> encode.

use crate::debayer::{self, BayerPattern};
use crate::downsample::{area_resample, scaled_height, superpixel_resample};
use crate::stats::{BINS, Statistics, from_histogram, zero_hist};
use crate::stretch::{StretchLut, StretchParams, linear_lut, stretch_lut};
use crate::{ImageError, encode};
use bytes::Bytes;
use ferrosky_core::frame::RawFrame;
use rayon::prelude::*;
use std::borrow::Cow;

/// Output encoding.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RenderFormat {
    /// 8-bit PNG.
    Png,
    /// JPEG with the given quality (1..=100).
    Jpeg {
        /// Quality 1..=100.
        quality: u8,
    },
}

/// What to render.
#[derive(Clone, Debug)]
pub struct RenderRequest {
    /// Output width in pixels (never upscales). `None` keeps the source size.
    pub width: Option<u32>,
    /// Auto-stretch; `None` renders linearly.
    pub stretch: Option<StretchParams>,
    /// Debayer with this pattern (output is RGB); `None` renders gray.
    pub debayer: Option<BayerPattern>,
    /// Encoding.
    pub format: RenderFormat,
}

struct Work<'a> {
    w: usize,
    h: usize,
    ch: usize,
    data: Cow<'a, [u16]>,
}

fn prepare<'a>(frame: &'a RawFrame, req: &RenderRequest) -> Result<Work<'a>, ImageError> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    if w == 0 || h == 0 || frame.pixels.len() != w * h {
        return Err(ImageError::Dimensions);
    }
    let want = req.width.map(|x| (x as usize).max(1));
    match req.debayer {
        None => match want {
            Some(tw) if tw < w => {
                let th = scaled_height(w, h, tw);
                Ok(Work {
                    w: tw,
                    h: th,
                    ch: 1,
                    data: Cow::Owned(area_resample(&frame.pixels, w, h, 1, tw, th)),
                })
            }
            _ => Ok(Work {
                w,
                h,
                ch: 1,
                data: Cow::Borrowed(&frame.pixels),
            }),
        },
        Some(p) => {
            if w < 2 || h < 2 {
                return Err(ImageError::Dimensions);
            }
            let (hw, hh) = (w / 2, h / 2);
            match want {
                Some(tw) if tw <= hw => {
                    let th = scaled_height(hw, hh, tw);
                    Ok(Work {
                        w: tw,
                        h: th,
                        ch: 3,
                        data: Cow::Owned(superpixel_resample(&frame.pixels, w, h, p, tw, th)),
                    })
                }
                _ => {
                    let full = debayer::bilinear(&frame.pixels, w, h, p);
                    match want {
                        Some(tw) if tw < w => {
                            let th = scaled_height(w, h, tw);
                            Ok(Work {
                                w: tw,
                                h: th,
                                ch: 3,
                                data: Cow::Owned(area_resample(&full, w, h, 3, tw, th)),
                            })
                        }
                        _ => Ok(Work {
                            w,
                            h,
                            ch: 3,
                            data: Cow::Owned(full),
                        }),
                    }
                }
            }
        }
    }
}

type RgbHistograms = [Box<[u32; BINS]>; 3];

fn count_rgb(pixels: &[[u16; 3]]) -> RgbHistograms {
    let [mut red, mut green, mut blue] = std::array::from_fn(|_| zero_hist());
    for &[r, g, b] in pixels {
        red[usize::from(r)] += 1;
        green[usize::from(g)] += 1;
        blue[usize::from(b)] += 1;
    }
    [red, green, blue]
}

fn rgb_histograms(pixels: &[[u16; 3]]) -> RgbHistograms {
    let chunk = pixels
        .len()
        .div_ceil(rayon::current_num_threads())
        .max(1 << 18);
    if pixels.len() <= chunk {
        return count_rgb(pixels);
    }
    pixels
        .par_chunks(chunk)
        .map(count_rgb)
        .reduce_with(|mut left, right| {
            for (left_hist, right_hist) in left.iter_mut().zip(&right) {
                for (total, &count) in left_hist.iter_mut().zip(right_hist.iter()) {
                    *total += count;
                }
            }
            left
        })
        .unwrap_or_else(|| std::array::from_fn(|_| zero_hist()))
}

fn apply_luts(wk: &Work<'_>, luts: &[StretchLut]) -> Vec<u8> {
    let ch = wk.ch;
    let mut out = vec![0u8; wk.data.len()];
    out.par_chunks_mut(wk.w * ch)
        .zip(wk.data.par_chunks(wk.w * ch))
        .for_each(|(o, i)| {
            if luts.len() == 1 {
                let lut = luts[0].as_array();
                for (o, &v) in o.iter_mut().zip(i) {
                    *o = lut[usize::from(v)];
                }
            } else {
                let [red, green, blue] = luts else {
                    unreachable!("colour rendering needs three channel LUTs")
                };
                for (pixel, &[r, g, b]) in o
                    .as_chunks_mut::<3>()
                    .0
                    .iter_mut()
                    .zip(i.as_chunks::<3>().0)
                {
                    *pixel = [red.apply(r), green.apply(g), blue.apply(b)];
                }
            }
        });
    out
}

/// Render a frame to PNG/JPEG bytes. `stats` must describe `frame` (used for the linked stretch).
pub fn render(
    frame: &RawFrame,
    stats: &Statistics,
    req: &RenderRequest,
) -> Result<Bytes, ImageError> {
    let wk = prepare(frame, req)?;
    let luts = match req.stretch {
        None => vec![linear_lut(frame.bit_depth)],
        Some(p) if p.linked || wk.ch == 1 => vec![stretch_lut(stats, p)],
        // Work is RGB here. Derive each LUT from the rendered resolution in one pass over the
        // interleaved samples, without allocating separate planes.
        Some(p) => rgb_histograms(wk.data.as_chunks::<3>().0)
            .into_iter()
            .map(|hist| {
                stretch_lut(
                    &from_histogram(&hist, wk.w as u32, wk.h as u32, frame.bit_depth),
                    p,
                )
            })
            .collect(),
    };
    let bytes = apply_luts(&wk, &luts);
    let (w, h) = (wk.w as u32, wk.h as u32);
    let out = match req.format {
        RenderFormat::Png => encode::png(&bytes, w, h, wk.ch)?,
        RenderFormat::Jpeg { quality } => encode::jpeg(&bytes, w, h, wk.ch, quality)?,
    };
    Ok(Bytes::from(out))
}

/// Stretched JPEG thumbnail of `width` pixels (debayered automatically for Bayer sensors).
pub fn thumbnail_jpeg(
    frame: &RawFrame,
    stats: &Statistics,
    width: u32,
) -> Result<Bytes, ImageError> {
    render(
        frame,
        stats,
        &RenderRequest {
            width: Some(width),
            stretch: Some(StretchParams::default()),
            debayer: BayerPattern::from_sensor(frame.sensor_type, frame.bayer_offset),
            format: RenderFormat::Jpeg { quality: 85 },
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::statistics;
    use ferrosky_core::frame::{Pixels, SensorType};

    fn frame(w: u32, h: u32, sensor: SensorType) -> RawFrame {
        let mut s = 7u64;
        let px: Vec<u16> = (0..w * h)
            .map(|_| {
                s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
                2000 + ((s >> 40) % 300) as u16
            })
            .collect();
        RawFrame {
            width: w,
            height: h,
            bit_depth: 16,
            pixels: Pixels::from_vec(px),
            sensor_type: sensor,
            bayer_offset: (0, 0),
            exposure_start: jiff::Timestamp::UNIX_EPOCH,
            exposure_duration: std::time::Duration::from_secs(1),
        }
    }

    fn png_info(b: &[u8]) -> (u32, u32, png::ColorType) {
        let r = png::Decoder::new(std::io::Cursor::new(b))
            .read_info()
            .unwrap();
        let i = r.info();
        (i.width, i.height, i.color_type)
    }

    fn png_pixels(bytes: &[u8]) -> Vec<u8> {
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        pixels.truncate(info.buffer_size());
        pixels
    }

    fn jpeg_dims(b: &[u8]) -> (u32, u32) {
        assert_eq!(&b[..2], [0xFF, 0xD8]);
        let mut i = 2;
        while i + 9 < b.len() {
            assert_eq!(b[i], 0xFF);
            let m = b[i + 1];
            let len = usize::from(b[i + 2]) << 8 | usize::from(b[i + 3]);
            if (0xC0..=0xC3).contains(&m) {
                let h = u32::from(b[i + 5]) << 8 | u32::from(b[i + 6]);
                let w = u32::from(b[i + 7]) << 8 | u32::from(b[i + 8]);
                return (w, h);
            }
            i += 2 + len;
        }
        panic!("no SOF");
    }

    fn req(width: Option<u32>, debayer: Option<BayerPattern>, f: RenderFormat) -> RenderRequest {
        RenderRequest {
            width,
            stretch: Some(StretchParams::default()),
            debayer,
            format: f,
        }
    }

    #[test]
    fn mono_png_dimensions_and_aspect() {
        let f = frame(400, 300, SensorType::Monochrome);
        let st = statistics(&f.pixels, 400, 300, 16);
        let b = render(&f, &st, &req(Some(100), None, RenderFormat::Png)).unwrap();
        assert_eq!(png_info(&b), (100, 75, png::ColorType::Grayscale));
        let b = render(&f, &st, &req(None, None, RenderFormat::Png)).unwrap();
        assert_eq!((png_info(&b).0, png_info(&b).1), (400, 300));
        // no upscaling
        let b = render(&f, &st, &req(Some(900), None, RenderFormat::Png)).unwrap();
        assert_eq!(png_info(&b).0, 400);
    }

    #[test]
    fn bayer_jpeg_and_png() {
        let f = frame(400, 300, SensorType::Rggb);
        let st = statistics(&f.pixels, 400, 300, 16);
        let p = Some(BayerPattern::Rggb);
        let b = render(
            &f,
            &st,
            &req(Some(100), p, RenderFormat::Jpeg { quality: 80 }),
        )
        .unwrap();
        assert_eq!(jpeg_dims(&b), (100, 75));
        let b = render(&f, &st, &req(Some(150), p, RenderFormat::Png)).unwrap();
        assert_eq!(png_info(&b), (150, 113, png::ColorType::Rgb)); // 150x112.5
        // between half and full width -> bilinear then resample
        let b = render(&f, &st, &req(Some(300), p, RenderFormat::Png)).unwrap();
        assert_eq!((png_info(&b).0, png_info(&b).1), (300, 225));
        let b = render(&f, &st, &req(None, p, RenderFormat::Png)).unwrap();
        assert_eq!((png_info(&b).0, png_info(&b).1), (400, 300));
        // unlinked
        let mut r = req(Some(100), p, RenderFormat::Png);
        r.stretch = Some(StretchParams {
            linked: false,
            ..StretchParams::default()
        });
        render(&f, &st, &r).unwrap();
        r.stretch = None;
        render(&f, &st, &r).unwrap();
    }

    #[test]
    fn colour_preview_can_equalize_channel_medians_without_changing_linked_rendering() {
        let (width, height) = (8, 6);
        let [red, green, blue] = [1_000, 8_000, 30_000];
        let mut frame = frame(width, height, SensorType::Grgb);
        frame.pixels = Pixels::from_vec(
            (0..width * height)
                .map(|i| [green, red, green, blue][(((i / width) % 2) * 2 + i % 2) as usize])
                .collect(),
        );
        let stats = statistics(&frame.pixels, width, height, 16);
        let pattern = BayerPattern::from_sensor(frame.sensor_type, frame.bayer_offset);
        let st = StretchParams::default();
        let linked_lut = stretch_lut(&stats, st);
        let linked_colour = [red, green, blue].map(|value| linked_lut.apply(value));
        assert!(linked_colour.windows(2).all(|pair| pair[0] < pair[1]));
        let unlinked = StretchParams {
            linked: false,
            ..st
        };
        // Native rendering uses full debayer; the half-width request uses the fused fast path.
        for width in [None, Some(4)] {
            let mut render_request = req(width, pattern, RenderFormat::Png);
            let linked = png_pixels(&render(&frame, &stats, &render_request).unwrap());
            assert!(
                linked
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .all(|pixel| *pixel == linked_colour)
            );

            render_request.stretch = Some(unlinked);
            let equalized = png_pixels(&render(&frame, &stats, &render_request).unwrap());
            assert_eq!(linked.len(), equalized.len());
            assert!(
                equalized
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .all(|pixel| *pixel == [51, 51, 51])
            );
        }

        let mut monochrome = req(None, None, RenderFormat::Png);
        let linked = render(&frame, &stats, &monochrome).unwrap();
        monochrome.stretch = Some(unlinked);
        assert_eq!(linked, render(&frame, &stats, &monochrome).unwrap());
    }

    #[test]
    fn parallel_colour_histogram_keeps_counts_in_their_channels() {
        let mut pixels = vec![[1, 511, 65535]; (1 << 18) + 1];
        pixels[1 << 18] = [2, 512, 65534];
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();
        let [red, green, blue] = pool.install(|| rgb_histograms(&pixels));
        assert_eq!((red[1], red[2], red[511]), (1 << 18, 1, 0));
        assert_eq!((green[511], green[512], green[65535]), (1 << 18, 1, 0));
        assert_eq!((blue[65535], blue[65534], blue[1]), (1 << 18, 1, 0));
    }

    #[test]
    fn thumbnail_and_errors() {
        let f = frame(640, 480, SensorType::Bggr);
        let st = statistics(&f.pixels, 640, 480, 16);
        let b = thumbnail_jpeg(&f, &st, 160).unwrap();
        assert_eq!(jpeg_dims(&b), (160, 120));
        let mut bad = f.clone();
        bad.width = 10;
        assert!(matches!(
            render(&bad, &st, &req(None, None, RenderFormat::Png)),
            Err(ImageError::Dimensions)
        ));
    }
}
