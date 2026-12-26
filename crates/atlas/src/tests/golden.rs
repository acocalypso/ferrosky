// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Deliberate offscreen rendering. Run with the atlas-render feature.
use super::Scene;
use crate::{
    View, j2000,
    render::{Ink, Kind, Object, Scene as Paint},
};
use egui::{Color32, Rect, Vec2};
use egui_kittest::{
    Harness,
    wgpu::{WgpuTestRenderer, create_render_state, default_wgpu_setup},
};
use image::RgbaImage;
use std::path::Path;

fn ssim(first_image: &RgbaImage, second_image: &RgbaImage) -> f64 {
    assert_eq!(first_image.dimensions(), second_image.dimensions());
    let mut scores = 0.;
    let mut count = 0.;
    for y in (0..first_image.height()).step_by(8) {
        for x in (0..first_image.width()).step_by(8) {
            let mut first = 0.;
            let mut second = 0.;
            let mut square_a = 0.;
            let mut square_b = 0.;
            let mut product = 0.;
            let mut n = 0.;
            for row in y..(y + 8).min(first_image.height()) {
                for col in x..(x + 8).min(first_image.width()) {
                    let luma = |im: &RgbaImage| {
                        let [r, g, b, _] = im.get_pixel(col, row).0;
                        0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b)
                    };
                    let (u, v) = (luma(first_image), luma(second_image));
                    first += u;
                    second += v;
                    square_a += u * u;
                    square_b += v * v;
                    product += u * v;
                    n += 1.;
                }
            }
            first /= n;
            second /= n;
            let covariance = product / n - first * second;
            let squares = first * first + second * second;
            scores += (2. * first * second + 6.5025) * (2. * covariance + 58.5225)
                / ((squares + 6.5025) * ((square_a + square_b) / n - squares + 58.5225));
            count += 1.;
        }
    }
    scores / count
}

#[allow(clippy::cast_precision_loss)] // Fixture dimensions are at most 540 pixels.
fn size(scene: &Scene) -> Vec2 {
    Vec2::new(scene.width as f32, scene.height as f32)
}

fn paint(ctx: &egui::Context, scene: &mut &Scene) {
    let view = View {
        center: j2000(scene.ra_deg, scene.dec_deg),
        fov: scene.fov_deg,
        rotation: scene.rotation,
        mirror: scene.mirror,
        canvas: [scene.width, scene.height],
    };
    let objects = scene
        .objects
        .iter()
        .enumerate()
        .map(|(index, (name, ra, dec, _, _))| Object {
            index,
            name: name.clone(),
            point: j2000(*ra, *dec),
            kind: match index % 9 {
                0 => Kind::Solar,
                1 => Kind::Deep,
                _ => Kind::Star,
            },
            magnitude: Some(3.),
            size: None,
        })
        .collect::<Vec<_>>();
    let sky = Paint {
        view,
        ink: Ink {
            night: false,
            accent: Color32::LIGHT_BLUE,
            muted: Color32::GRAY,
            font: 12.,
        },
        objects: &objects,
        lines: &[],
        grid: true,
        labels: true,
        horizon: None,
        selected: Some(view.center),
        mount: None,
        frames: &[],
    };
    sky.draw(
        &ctx.layer_painter(egui::LayerId::background()),
        Rect::from_min_size(egui::Pos2::ZERO, size(scene)),
        None,
        |_| {},
        |_| {},
    );
}

#[test]
fn offscreen_atlas_scenes() {
    let scenes: Vec<Scene> =
        serde_json::from_str(include_str!("../../../../tools/atlas-parity/scenes.json")).unwrap();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/atlas-parity/goldens");
    let regenerate = std::env::var("FERROSKY_UPDATE_ATLAS").as_deref() == Ok("1");
    if regenerate {
        std::fs::create_dir_all(&dir).unwrap();
    }
    let state = create_render_state(
        default_wgpu_setup(),
        egui_wgpu::RendererOptions::PREDICTABLE,
    );
    eprintln!("Offscreen adapter {:?}", state.adapter.get_info());
    let mut h = Harness::builder()
        .renderer(WgpuTestRenderer::from_render_state(state))
        .with_size(size(&scenes[0]))
        .build_ui_state(|ui, scene| paint(&ui.ctx().clone(), scene), &scenes[0]);
    let mut minimum = 1_f64;
    for (index, scene) in scenes.iter().enumerate() {
        *h.state_mut() = scene;
        h.set_size(size(scene));
        h.run_steps(2);
        let image = h.render().unwrap();
        assert_eq!(image.dimensions(), (scene.width, scene.height));
        let path = dir.join(format!("scene-{index:02}.png"));
        if regenerate {
            image.save(path).unwrap();
            continue;
        }
        let score = ssim(&image, &image::open(path).unwrap().to_rgba8());
        minimum = minimum.min(score);
        assert!(score >= 0.98, "scene {index} SSIM {score}");
    }
    eprintln!("{} scenes, minimum SSIM {minimum}", scenes.len());
}
