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
///
/// `software` draws with the processor, for computers whose graphics driver does not work.
#[cfg(feature = "gpu")]
#[must_use]
pub fn gpu_setup(software: bool) -> egui_wgpu::WgpuSetup {
    let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = backends();
    if software {
        setup.native_adapter_selector = Some(std::sync::Arc::new(|adapters, _| {
            adapters
                .iter()
                .find(|adapter| adapter.get_info().device_type == egui_wgpu::wgpu::DeviceType::Cpu)
                .cloned()
                .ok_or_else(|| "this system cannot draw without a graphics card".to_owned())
        }));
    }
    let descriptor = setup.device_descriptor;
    setup.device_descriptor = std::sync::Arc::new(move |adapter| {
        let mut desc = descriptor(adapter);
        // Nothing here needs compute shaders or storage buffers, which OpenGL drivers of old
        // graphics chips lack, so an adapter that offers less is accepted.
        desc.required_limits = egui_wgpu::wgpu::Limits::downlevel_defaults()
            .using_resolution(adapter.limits())
            .using_alignment(adapter.limits())
            .or_worse_values_from(&adapter.limits());
        desc
    });
    egui_wgpu::WgpuSetup::CreateNew(setup)
}

/// The graphics interfaces that may be loaded; `WGPU_BACKEND` chooses others.
///
/// Loading one runs code of the graphics driver, and a fault there ends the whole program. Windows
/// therefore loads only Direct3D 12, which every supported version has, also without a graphics card.
#[cfg(feature = "gpu")]
fn backends() -> egui_wgpu::wgpu::Backends {
    use egui_wgpu::wgpu::Backends;
    Backends::from_env().unwrap_or(if cfg!(windows) {
        Backends::DX12
    } else {
        Backends::PRIMARY | Backends::GL
    })
}

#[cfg(all(test, feature = "gpu", windows))]
mod backend_tests {
    #[test]
    fn windows_loads_only_direct3d_12() {
        // A person may have chosen another one for the tests.
        if std::env::var_os("WGPU_BACKEND").is_some() {
            return;
        }
        for software in [false, true] {
            let egui_wgpu::WgpuSetup::CreateNew(setup) = super::gpu_setup(software) else {
                panic!("the app makes its own graphics setup");
            };
            assert_eq!(
                setup.instance_descriptor.backends,
                egui_wgpu::wgpu::Backends::DX12
            );
        }
    }
}
