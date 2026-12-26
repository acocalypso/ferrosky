// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Native sky atlas. Equatorial angles use degrees.
pub mod constellations;
pub mod landscape;
pub mod milky_way;
mod projection;
pub mod reference_lines;
pub mod render;
pub mod survey_gpu;
pub use ferrosky_astrometry::coords_atlas::{EquatorialCoordinates as Point, EquatorialFrame};
pub use ferrosky_hips::View;
pub use projection::{Convention, Projection};

/// Construct a J2000 point in degrees.
#[must_use]
pub fn j2000(ra_deg: f64, dec_deg: f64) -> Point {
    Point {
        ra_deg: ra_deg.rem_euclid(360.),
        dec_deg,
        frame: EquatorialFrame::J2000,
    }
}

#[cfg(test)]
mod tests;

/// Cap the requested texture size to the adapter limit (7680 on the Pi 5).
#[cfg(feature = "gpu")]
#[must_use]
pub fn gpu_setup() -> egui_wgpu::WgpuSetup {
    let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    let descriptor = setup.device_descriptor;
    setup.device_descriptor = std::sync::Arc::new(move |adapter| {
        let mut desc = descriptor(adapter);
        desc.required_limits = egui_wgpu::wgpu::Limits::downlevel_defaults()
            .using_resolution(adapter.limits())
            .using_alignment(adapter.limits());
        desc
    });
    egui_wgpu::WgpuSetup::CreateNew(setup)
}
