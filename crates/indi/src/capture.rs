// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025-2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Devices/INDICamera.cs

//! One-shot FITS image acceptance for an INDI camera exposure.

use std::io;

use ferrosky_core::frame::{FramePool, RawFrame};
use ferrosky_imageio::fits::read_fits_bytes;
use jiff::{Timestamp, civil::DateTime, tz::TimeZone};
use thiserror::Error;
use tokio::task::JoinError;

use crate::blob::BlobUpdate;
use crate::property::{MemberValue, PropertyState, VectorKind};
use crate::protocol::BlobError;

/// Which sensor on an INDI camera supplies the exposure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraChannel {
    /// The primary sensor, also used when a standalone guide camera exposes only CCD1.
    Primary,
    /// A camera's secondary guide sensor.
    Guide,
}

impl CameraChannel {
    /// Name of the channel's standard image vector.
    #[must_use]
    pub const fn vector(self) -> &'static str {
        match self {
            Self::Primary => "CCD1",
            Self::Guide => "CCD2",
        }
    }
}

/// An image update failed without completing this exposure.
#[derive(Debug, Error)]
pub enum CaptureError {
    /// The selected member's BLOB could not be decoded.
    #[error(transparent)]
    Blob(#[from] BlobError),
    /// The selected member advertised a non-FITS payload.
    #[error("unsupported INDI image format {0}")]
    Format(String),
    /// The FITS header or pixels were invalid or incomplete.
    #[error("could not read INDI FITS image: {0}")]
    Fits(#[from] io::Error),
    /// The FITS decoding task did not complete.
    #[error("INDI FITS decoding task failed: {0}")]
    DecodeTask(#[from] JoinError),
}

/// One pending exposure on a camera's dedicated BLOB stream.
///
/// Set the receive fence to the last sequence seen before arming. Use a new fence for
/// each exposure and discard the pending exposure when its stream or control session
/// is lost. A configured time fence also rejects stale driver or FITS timestamps.
pub struct ExposureImage {
    device: String,
    channel: CameraChannel,
    member: Option<String>,
    last_sequence: u64,
    not_before: Option<Timestamp>,
    finished: bool,
}

impl ExposureImage {
    /// Arms one image from the selected device and sensor.
    ///
    /// Use the advertised image member when known. Without a member selection, the
    /// standard channel member or an unambiguous single member is accepted. Set
    /// `not_before` when the driver clock can be used to distinguish exposures. With
    /// a time fence, an image must supply a usable FITS or driver timestamp.
    #[must_use]
    pub fn new(
        device: String,
        channel: CameraChannel,
        member: Option<String>,
        after_sequence: u64,
        not_before: Option<Timestamp>,
    ) -> Self {
        Self {
            device,
            channel,
            member,
            last_sequence: after_sequence,
            not_before,
            finished: false,
        }
    }

    /// Routes and decodes one update, completing only on the first valid image.
    ///
    /// Sequence numbers must increase in the order updates arrive on this BLOB stream.
    /// FITS decoding runs on the blocking pool, directly into the supplied pixel pool.
    /// Cancelling this future consumes the supplied update without completing the exposure.
    pub async fn accept(
        &mut self,
        sequence: u64,
        update: BlobUpdate,
        pool: &FramePool,
    ) -> Result<Option<RawFrame>, CaptureError> {
        if self.finished || sequence <= self.last_sequence {
            return Ok(None);
        }
        self.last_sequence = sequence;
        if update.vector.kind != VectorKind::Blob
            || update.vector.key.device != self.device
            || update.vector.key.name != self.channel.vector()
            || update.vector.state == Some(PropertyState::Alert)
        {
            return Ok(None);
        }
        let driver_time = self
            .not_before
            .and_then(|_| update.vector.timestamp.as_deref().and_then(parse_time));
        if self
            .not_before
            .zip(driver_time)
            .is_some_and(|(fence, actual)| is_before(actual, fence))
        {
            return Ok(None);
        }
        let member = self.member.as_deref();
        let standard = self.channel.vector();
        let blob = if let Some(member) = member {
            update.blobs.into_iter().find(|blob| blob.name == member)
        } else if update.blobs.len() == 1 {
            update.blobs.into_iter().next()
        } else {
            update.blobs.into_iter().find(|blob| blob.name == standard)
        };
        let Some(blob) = blob else {
            return Ok(None);
        };
        let Some(bytes) = blob.data?.filter(|bytes| !bytes.is_empty()) else {
            return Ok(None);
        };
        let format = update.vector.members.into_iter().find_map(|member| {
            if member.name == blob.name
                && let MemberValue::Blob(metadata) = member.value
            {
                metadata.format.filter(|format| !format.is_empty())
            } else {
                None
            }
        });
        if let Some(format) = format
            && !format.eq_ignore_ascii_case(".fits")
            && !format.eq_ignore_ascii_case(".fit")
        {
            return Err(CaptureError::Format(format));
        }

        let pool = pool.clone();
        let frame = tokio::task::spawn_blocking(move || {
            read_fits_bytes(&bytes, &pool).map(|(frame, _)| frame)
        })
        .await??;
        if let Some(fence) = self.not_before {
            // The driver time is when the image was sent, so one from the second of the fence
            // may belong to the exposure before it.
            let stale = if frame.exposure_start == Timestamp::UNIX_EPOCH {
                driver_time.is_none_or(|sent| sent < fence)
            } else {
                is_before(frame.exposure_start, fence)
            };
            if stale {
                return Ok(None);
            }
        }
        self.finished = true;
        Ok(Some(frame))
    }
}

/// Whether a time stamp is certainly earlier than the fence.
///
/// Drivers often write whole seconds, so a stamp without a fraction stands for any moment of its
/// second. An exposure that starts in the same second as the fence must not be taken for an old one.
fn is_before(actual: Timestamp, fence: Timestamp) -> bool {
    if actual.subsec_nanosecond() == 0 {
        actual.as_second() < fence.as_second()
    } else {
        actual < fence
    }
}

fn parse_time(value: &str) -> Option<Timestamp> {
    value.parse::<Timestamp>().ok().or_else(|| {
        value
            .parse::<DateTime>()
            .ok()?
            .to_zoned_datetime(TimeZone::UTC)
            .ok()
            .map(|time| time.timestamp())
    })
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use ferrosky_imageio::fits::{BLOCK, CARD_LEN};

    use super::*;
    use crate::property::{BlobMetadata, MemberUpdate, PropertyKey, VectorUpdate};
    use crate::protocol::Blob;

    fn fits(start: &str) -> Bytes {
        let lines = [
            "SIMPLE  = T".to_owned(),
            "BITPIX  = 16".to_owned(),
            "NAXIS   = 2".to_owned(),
            "NAXIS1  = 2".to_owned(),
            "NAXIS2  = 1".to_owned(),
            "BZERO   = 32768".to_owned(),
            format!("DATE-OBS= '{start}'"),
            "END".to_owned(),
        ];
        let mut data = vec![b' '; BLOCK];
        for (card, line) in data.as_chunks_mut::<CARD_LEN>().0.iter_mut().zip(lines) {
            card[..line.len()].copy_from_slice(line.as_bytes());
        }
        data.extend_from_slice(&[0x80, 0x00, 0x80, 0x41]);
        Bytes::from(data)
    }

    fn frame(
        device: &str,
        vector: &str,
        member: &str,
        data: Result<Option<Bytes>, BlobError>,
    ) -> BlobUpdate {
        BlobUpdate {
            vector: VectorUpdate {
                key: PropertyKey {
                    device: device.into(),
                    name: vector.into(),
                },
                kind: VectorKind::Blob,
                state: Some(PropertyState::Ok),
                timeout: None,
                timestamp: None,
                members: vec![MemberUpdate {
                    name: member.into(),
                    value: MemberValue::Blob(BlobMetadata {
                        format: Some(".fits".into()),
                        size: None,
                    }),
                    number: None,
                }],
            },
            blobs: vec![Blob {
                name: member.into(),
                data,
            }],
        }
    }

    #[test]
    fn whole_second_stamps_count_for_their_entire_second() {
        let time = |text: &str| text.parse::<Timestamp>().unwrap();
        let fence = time("2026-11-20T00:00:01.700Z");
        for (actual, before) in [
            ("2026-11-20T00:00:00Z", true),
            ("2026-11-20T00:00:01Z", false),
            ("2026-11-20T00:00:01.699Z", true),
            ("2026-11-20T00:00:01.701Z", false),
            ("2026-11-20T00:00:02Z", false),
        ] {
            assert_eq!(is_before(time(actual), fence), before, "{actual}");
        }
    }

    #[tokio::test]
    async fn an_exposure_in_the_second_of_the_last_one_is_accepted() {
        let pool = FramePool::new(1);
        let fence = time_after("2026-11-20T00:00:01Z");
        let mut exposure = ExposureImage::new(
            "camera".into(),
            CameraChannel::Primary,
            None,
            0,
            Some(fence),
        );
        for (sequence, start, accepted) in [
            (1, "2026-11-20T00:00:00", false),
            (2, "2026-11-20T00:00:01", true),
        ] {
            let mut update = frame("camera", "CCD1", "CCD1", Ok(Some(fits(start))));
            update.vector.timestamp = Some("2026-11-20T00:00:01".into());
            let image = exposure.accept(sequence, update, &pool).await.unwrap();
            assert_eq!(image.is_some(), accepted, "{start}");
        }
    }

    /// The fence the camera sets behind an earlier time stamp.
    fn time_after(stamp: &str) -> Timestamp {
        stamp
            .parse::<Timestamp>()
            .unwrap()
            .checked_add(std::time::Duration::from_nanos(1))
            .unwrap()
    }

    #[tokio::test]
    async fn routes_devices_sensors_and_members_to_one_pooled_frame() {
        let pool = FramePool::new(1);
        let mut exposure = ExposureImage::new(
            "camera".into(),
            CameraChannel::Guide,
            Some("GUIDE".into()),
            7,
            None,
        );
        let bytes = fits("2026-11-20T00:00:02Z");
        for (sequence, device, vector, member) in [
            (7, "camera", "CCD2", "GUIDE"),
            (8, "another camera", "CCD2", "GUIDE"),
            (9, "camera", "CCD1", "GUIDE"),
            (10, "camera", "CCD2", "other"),
        ] {
            assert!(
                exposure
                    .accept(
                        sequence,
                        frame(device, vector, member, Ok(Some(bytes.clone()))),
                        &pool
                    )
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        assert_eq!(pool.allocations(), 0);
        let update = || frame("camera", "CCD2", "GUIDE", Ok(Some(bytes.clone())));
        let image = exposure.accept(11, update(), &pool).await.unwrap().unwrap();
        assert_eq!(&*image.pixels, &[0, 65]);
        assert_eq!(pool.allocations(), 1);
        assert!(
            exposure
                .accept(12, update(), &pool)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn stale_empty_and_corrupt_images_do_not_complete_exposure() {
        let pool = FramePool::new(1);
        let fence = "2026-11-20T00:00:02Z".parse().unwrap();
        let mut exposure = ExposureImage::new(
            "camera".into(),
            CameraChannel::Primary,
            None,
            10,
            Some(fence),
        );
        let update = |data| frame("camera", "CCD1", "CCD1", data);
        assert!(
            exposure
                .accept(11, update(Ok(None)), &pool)
                .await
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            exposure
                .accept(12, update(Err(BlobError::Invalid)), &pool)
                .await,
            Err(CaptureError::Blob(BlobError::Invalid))
        ));
        assert!(matches!(
            exposure
                .accept(13, update(Ok(Some(Bytes::from_static(b"invalid")))), &pool)
                .await,
            Err(CaptureError::Fits(_))
        ));
        assert!(
            exposure
                .accept(14, update(Ok(Some(fits("2026-11-20T00:00:01Z")))), &pool)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            exposure
                .accept(15, update(Ok(Some(fits("2026-11-20T00:00:02Z")))), &pool)
                .await
                .unwrap()
                .is_some()
        );
    }
}
