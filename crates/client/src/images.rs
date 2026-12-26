// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Image metadata, previews, file downloads and raw pixels.

use crate::{Client, ClientError};
use bytes::Bytes;
use ferrosky_proto::{Image, PreviewQuery, StarImageQuery};
use futures::StreamExt;
use reqwest::Method;
use std::path::Path;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

/// Raw 16-bit pixels and the metadata needed to render them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawPixels {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Sensor bit depth.
    pub bit_depth: u8,
    /// Sensor type as the server names it (`monochrome`, `rggb`, ...).
    pub sensor_type: String,
    /// Bayer pattern offset `(x, y)`.
    pub bayer_offset: (u8, u8),
    /// `width * height` samples, row-major.
    pub data: Vec<u16>,
}

fn header<'a>(h: &'a reqwest::header::HeaderMap, name: &str) -> Result<&'a str, ClientError> {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| ClientError::Decode(format!("missing header {name}")))
}

fn num<T: std::str::FromStr>(s: &str, name: &str) -> Result<T, ClientError> {
    s.trim()
        .parse()
        .map_err(|_| ClientError::Decode(format!("bad header {name}: {s}")))
}

/// Parse `"0,1"`, `"0 1"` or `"[0, 1]"`.
fn parse_offset(s: &str) -> Result<(u8, u8), ClientError> {
    let nums: Vec<u8> = s
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.parse().ok())
        .collect();
    match nums.as_slice() {
        [x, y] => Ok((*x, *y)),
        _ => Err(ClientError::Decode(format!("bad X-Bayer-Offset: {s}"))),
    }
}

impl Client {
    /// Fetch the latest live preview JPEG, optionally requiring the id from a notification.
    pub async fn live_view_frame(
        &self,
        job_id: Uuid,
        frame_id: Option<Uuid>,
    ) -> Result<Bytes, ClientError> {
        let request = self.req(
            Method::GET,
            &format!("/imaging/live-view/{job_id}"),
            Some(self.inner.timeout),
        )?;
        let request = if let Some(frame_id) = frame_id {
            request.query(&[("frameId", frame_id)])
        } else {
            request
        };
        Ok(self.send(request).await?.bytes().await?)
    }

    /// `GET /images/{id}`.
    pub async fn image(&self, id: Uuid) -> Result<Image, ClientError> {
        self.get_json(&format!("/images/{id}")).await
    }

    /// `GET /images/{id}/preview`: the encoded JPEG/PNG bytes.
    pub async fn preview(&self, id: Uuid, q: &PreviewQuery) -> Result<Bytes, ClientError> {
        let rb = self
            .req(
                Method::GET,
                &format!("/images/{id}/preview"),
                Some(self.inner.timeout),
            )?
            .query(q);
        Ok(self.send(rb).await?.bytes().await?)
    }

    /// `GET /images/{id}/file` streamed to `to`; returns the bytes written.
    ///
    /// Data goes to a `.part` sibling first and is renamed on success, so `to` never holds a
    /// truncated file. There is no total timeout, only connect and header timeouts.
    pub async fn download_file(&self, id: Uuid, to: &Path) -> Result<u64, ClientError> {
        let rb = self.req(Method::GET, &format!("/images/{id}/file"), None)?;
        let resp = tokio::time::timeout(self.inner.timeout, self.send(rb))
            .await
            .map_err(|_| ClientError::Timeout)??;
        let mut part = to.as_os_str().to_owned();
        part.push(".part");
        let part = std::path::PathBuf::from(part);
        let res = Self::stream_to(resp, &part).await;
        match res {
            Ok(n) => {
                if let Err(e) = tokio::fs::rename(&part, to).await {
                    let _ = tokio::fs::remove_file(&part).await;
                    return Err(e.into());
                }
                Ok(n)
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&part).await;
                Err(e)
            }
        }
    }

    async fn stream_to(resp: reqwest::Response, path: &Path) -> Result<u64, ClientError> {
        let mut file = tokio::fs::File::create(path).await?;
        let mut stream = resp.bytes_stream();
        let mut total = 0u64;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            file.write_all(&chunk).await?;
            total += chunk.len() as u64;
        }
        file.flush().await?;
        Ok(total)
    }

    /// `GET /images/{id}/pixels`: raw little-endian `u16` samples plus geometry.
    pub async fn pixels(&self, id: Uuid) -> Result<RawPixels, ClientError> {
        let rb = self.req(
            Method::GET,
            &format!("/images/{id}/pixels"),
            Some(self.inner.timeout),
        )?;
        Self::parse_pixels(self.send(rb).await?).await
    }

    /// `GET /files/{root}/pixels`: raw samples of a FITS or XISF file below a file root.
    pub async fn file_pixels(&self, root: &str, path: &str) -> Result<RawPixels, ClientError> {
        let rb = self
            .req(
                Method::GET,
                &format!("/files/{root}/pixels"),
                Some(self.inner.timeout),
            )?
            .query(&[("path", path)]);
        Self::parse_pixels(self.send(rb).await?).await
    }

    /// `GET /guider/star/image`: raw little-endian samples from the guide-star crop.
    pub async fn guider_star_image(
        &self,
        query: &StarImageQuery,
    ) -> Result<RawPixels, ClientError> {
        let request = self
            .req(Method::GET, "/guider/star/image", Some(self.inner.timeout))?
            .query(query);
        Self::parse_pixels(self.send(request).await?).await
    }

    async fn parse_pixels(resp: reqwest::Response) -> Result<RawPixels, ClientError> {
        let h = resp.headers();
        let width: u32 = num(header(h, "X-Width")?, "X-Width")?;
        let height: u32 = num(header(h, "X-Height")?, "X-Height")?;
        let bit_depth: u8 = num(header(h, "X-Bit-Depth")?, "X-Bit-Depth")?;
        let sensor_type = header(h, "X-Sensor-Type")?.to_owned();
        let bayer_offset = parse_offset(header(h, "X-Bayer-Offset")?)?;
        let body = resp.bytes().await?;
        let expected = u64::from(width) * u64::from(height) * 2;
        if body.len() as u64 != expected {
            return Err(ClientError::Decode(format!(
                "pixel body is {} bytes, expected {expected}",
                body.len()
            )));
        }
        let data = body
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        Ok(RawPixels {
            width,
            height,
            bit_depth,
            sensor_type,
            bayer_offset,
            data,
        })
    }
}
