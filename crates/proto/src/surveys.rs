// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Offline photographic survey management.
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Highest whole-sky order currently offered for offline use.
pub const MAX_DSS_ORDER: u8 = 5;

/// A cumulative full-sky level, including the Allsky preview.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SurveyLevel {
    /// Highest included order.
    pub order: u8,
    /// Number of files including lower levels.
    pub total: u32,
    /// Files already available.
    pub present: u32,
    /// Estimated additional bytes for missing files.
    pub needed: u64,
}

/// Local DSS2 Color inventory on the connected daemon.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SurveyStatus {
    /// Installed bytes.
    pub bytes: u64,
    /// Available bytes when known.
    pub free: Option<u64>,
    /// Cumulative resolution choices.
    pub levels: Vec<SurveyLevel>,
    /// Current job, including jobs started by other clients.
    pub active: Option<Uuid>,
}

/// Only predefined DSS levels are accepted. No arbitrary download URLs.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SurveyDownload {
    /// Highest order to fetch, inclusive.
    pub order: u8,
}

/// A photographic layer supported by the daemon.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SurveySource {
    /// Stable source identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Required credit.
    pub attribution: String,
    /// Finest order available online.
    pub max_order: u8,
    /// Square JPEG side in pixels.
    pub tile_width: u16,
    /// Terms of the pictures, for display beside the credit.
    #[serde(default)]
    pub license: String,
    /// Page with the terms.
    #[serde(default)]
    pub license_url: String,
    /// Part of the sky with pictures, in percent.
    #[serde(default = "whole_sky")]
    pub sky_percent: u8,
    /// Whether the pictures can be downloaded for use without internet.
    #[serde(default)]
    pub offline: bool,
}

fn whole_sky() -> u8 {
    100
}

/// The surveys the daemon offers, the default first. The terms of each one were read on the
/// linked page and in its `HiPS` properties on 2026-12-25. Surveys in H-alpha with the grid of
/// the galaxy (Finkbeiner, SHASSA, VTSS) are left out: their finest tiles are far too coarse for
/// a camera frame.
#[must_use]
pub fn surveys() -> Vec<SurveySource> {
    let survey = |id: &str, name: &str, attribution: &str, (max_order, sky_percent), terms| {
        let (license, license_url): (&str, &str) = terms;
        SurveySource {
            id: id.into(),
            name: name.into(),
            attribution: attribution.into(),
            max_order,
            tile_width: 512,
            license: license.into(),
            license_url: license_url.into(),
            sky_percent,
            offline: false,
        }
    };
    vec![
        SurveySource {
            offline: true,
            ..survey(
                "dss2-color",
                "DSS2 Color",
                "STScI, NASA, CDS",
                (9, 100),
                (
                    "CC BY-NC-SA 4.0",
                    "https://archive.stsci.edu/publishing/data-use",
                ),
            )
        },
        survey(
            "dss2-red",
            "DSS2 Red",
            "Digitized Sky Survey, STScI/NASA, CDS",
            (9, 100),
            (
                "CC BY-NC-SA 4.0",
                "https://archive.stsci.edu/publishing/data-use",
            ),
        ),
        survey(
            "sdss9-color",
            "SDSS9 Color",
            "Sloan Digital Sky Survey, CDS",
            (10, 36),
            (
                "CC BY 4.0",
                "https://www.sdss.org/collaboration/image-use-policy/",
            ),
        ),
        survey(
            "panstarrs-color",
            "PanSTARRS DR1 Color",
            "PS1 Science Consortium, STScI/MAST, CDS",
            (11, 76),
            (
                "Free use with credit",
                "https://registry.opendata.aws/mast-panstarrs/",
            ),
        ),
        survey(
            "2mass-color",
            "2MASS Color (infrared)",
            "University of Massachusetts, IPAC/Caltech, CDS",
            (9, 100),
            (
                "Public domain",
                "https://irsa.ipac.caltech.edu/data/2MASS/docs/releases/allsky/faq.html",
            ),
        ),
        survey(
            "nsns-halpha",
            "NSNS H-alpha",
            "Northern Sky Narrowband Survey, Stefan Ziegenbalg",
            (6, 64),
            ("CC BY-NC-SA 4.0", "https://www.simg.de/nebulae3/dr0_2/"),
        ),
    ]
}

/// DSS2 Color, the default and the only survey for offline use.
#[must_use]
pub fn dss2() -> SurveySource {
    surveys().swap_remove(0)
}
