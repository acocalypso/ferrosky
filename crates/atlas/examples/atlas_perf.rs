// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Offscreen frame throughput with local 512px DSS2 tiles, no readback or network.
use egui::{Color32, Context, Rect, TextureHandle};
use ferrosky_atlas::{
    View, j2000,
    render::{Ink, Scene},
    survey_gpu::{self, Textures},
};
use ferrosky_hips::{Config, Survey, Tile};
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let survey = Config::new("dss", "local", 9)
        .validate()
        .expect("fixed survey");
    let view = View {
        center: j2000(83.818, -5.39),
        canvas: [1280, 720],
        rotation: 0.,
        mirror: true,
        fov: 8.,
    };
    let tiles: Vec<_> = survey
        .viewport(view, 160)
        .expect("fixed view")
        .discover(4, 1, |_, _| true)
        .expect("fixed order")
        .into_iter()
        .collect();
    if std::env::args().any(|a| a == "--list") {
        for tile in tiles {
            println!("Npix{}.jpg", tile.index());
        }
        return Ok(());
    }
    let state = egui_kittest::wgpu::create_render_state(ferrosky_atlas::gpu_setup(false));
    println!("{:?}, {} tiles", state.adapter.get_info(), tiles.len());
    let output = state
        .device
        .create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 1280,
                height: 720,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: state.target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default());
    for budget in [64, 128] {
        let ctx = Context::default();
        let mut cache = Textures::new(budget * 1024 * 1024);
        for &tile in &tiles {
            let img = image::open(format!("Npix{}.jpg", tile.index()))?.to_rgb8();
            assert_eq!(img.dimensions(), (512, 512));
            cache.insert(
                tile,
                ctx.load_texture(
                    "DSS2",
                    egui::ColorImage::from_rgb([512, 512], img.as_raw()),
                    egui::TextureOptions::default(),
                ),
                1024 * 1024,
            );
        }
        for frames in [12, 240] {
            let start = Instant::now();
            for i in 0..frames {
                let mut moved = view;
                moved.center.ra_deg += 0.1 * (f64::from(i) * 0.04).sin();
                let rect = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280., 720.));
                let result = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(rect),
                        ..Default::default()
                    },
                    |ctx| draw(ctx, rect, moved, &survey, &tiles, &mut cache),
                );
                submit(&ctx, &state, &output, result);
                if i % 3 == 2 {
                    state.device.poll(wgpu::PollType::wait_indefinitely())?;
                }
            }
            println!(
                "{budget} MiB {frames} frames {:.2} fps",
                f64::from(frames) / start.elapsed().as_secs_f64()
            );
        }
    }
    Ok(())
}
fn draw(
    ctx: &Context,
    rect: Rect,
    view: View,
    survey: &Survey,
    tiles: &[Tile],
    cache: &mut Textures<TextureHandle>,
) {
    let scene = Scene {
        view,
        ink: Ink {
            night: false,
            accent: Color32::LIGHT_BLUE,
            muted: Color32::GRAY,
            font: 12.,
        },
        objects: &[],
        lines: &[],
        grid: true,
        labels: true,
        horizon: None,
        selected: Some(view.center),
        mount: None,
        frames: &[],
    };
    scene.draw(
        &ctx.layer_painter(egui::LayerId::background()),
        rect,
        None,
        |canvas| {
            for &tile in tiles {
                survey_gpu::paint(
                    canvas,
                    survey,
                    view,
                    tile,
                    cache.get(tile).expect("resident tile").id(),
                    [[0.; 2], [1.; 2]],
                    Color32::WHITE,
                );
            }
        },
        |_| {},
    );
}
fn submit(
    ctx: &Context,
    state: &egui_wgpu::RenderState,
    output: &wgpu::TextureView,
    frame: egui::FullOutput,
) {
    let mut renderer = state.renderer.write();
    let (device, queue) = (&state.device, &state.queue);
    let screen = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [1280, 720],
        pixels_per_point: 1.,
    };
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    for (id, delta) in &frame.textures_delta.set {
        renderer.update_texture(device, queue, *id, delta);
    }
    let shapes = ctx.tessellate(frame.shapes, 1.);
    let buffers = renderer.update_buffers(device, queue, &mut encoder, &shapes, &screen);
    {
        let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: output,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        renderer.render(&mut pass.forget_lifetime(), &shapes, &screen);
    }
    queue.submit(buffers.into_iter().chain([encoder.finish()]));
    for id in frame.textures_delta.free {
        renderer.free_texture(&id);
    }
}
