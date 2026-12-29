// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Upload UInt16 sensor samples once and stretch them in the fragment shader.

use crate::analysis::AutoStretch;
use crate::i18n::tr;
use crate::network::ImageData;
use crate::ui_preferences::Language;
use eframe::{egui, egui_wgpu, wgpu};
use ferrosky_client::RawPixels;
use ferrosky_proto::Uuid;
use std::sync::Arc;

/// Sample bytes copied to the GPU per frame, so a new 26 MP image never holds up the window.
const UPLOAD_BYTES: u32 = 8 * 1024 * 1024;

struct Texture {
    id: Uuid,
    /// Keeps the GPU texture alive while its bind group is in use.
    _gpu: wgpu::Texture,
    bind: wgpu::BindGroup,
}

struct RenderResources {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    stretch: wgpu::Buffer,
    texture: Option<Texture>,
    upload: Option<Upload>,
}

pub(super) fn install(state: &egui_wgpu::RenderState) -> u32 {
    let device = &state.device;
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Ferrosky UInt16 viewer"),
        source: wgpu::ShaderSource::Wgsl(include_str!("stretch.wgsl").into()),
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Ferrosky viewer bindings"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Uint,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Ferrosky viewer pipeline layout"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Ferrosky viewer pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vertex"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fragment"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: state.target_format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    let stretch = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Ferrosky stretch parameters"),
        size: 32,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    state
        .renderer
        .write()
        .callback_resources
        .insert(RenderResources {
            pipeline,
            layout,
            stretch,
            texture: None,
            upload: None,
        });
    device.limits().max_texture_dimension_2d
}

/// A sensor image on its way to the GPU, some rows per frame.
struct Upload {
    id: Uuid,
    gpu: wgpu::Texture,
    next_row: u32,
}

impl Upload {
    fn new(device: &wgpu::Device, id: Uuid, pixels: &RawPixels) -> Self {
        let gpu = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Ferrosky UInt16 samples"),
            size: wgpu::Extent3d {
                width: pixels.width,
                height: pixels.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R16Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        Self {
            id,
            gpu,
            next_row: 0,
        }
    }

    /// Copy the next rows. Returns `true` once the image is complete.
    fn advance(&mut self, queue: &wgpu::Queue, pixels: &RawPixels) -> bool {
        let (first, rows) = next_rows(pixels.width, pixels.height, self.next_row);
        let row = pixels.width as usize;
        let data = &pixels.data[first as usize * row..(first + rows) as usize * row];
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.gpu,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: first,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(data),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pixels.width * 2),
                rows_per_image: Some(rows),
            },
            wgpu::Extent3d {
                width: pixels.width,
                height: rows,
                depth_or_array_layers: 1,
            },
        );
        self.next_row = first + rows;
        self.next_row >= pixels.height
    }
}

/// First row and number of rows to copy next, at most [`UPLOAD_BYTES`] and at least one row.
fn next_rows(width: u32, height: u32, next: u32) -> (u32, u32) {
    let budget = (UPLOAD_BYTES / (width.max(1) * 2)).max(1);
    (next, budget.min(height - next))
}

struct Paint {
    ctx: egui::Context,
    image: Arc<ImageData>,
    params: [f32; 8],
}

impl egui_wgpu::CallbackTrait for Paint {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &egui_wgpu::ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(resources) = resources.get_mut::<RenderResources>() else {
            return Vec::new();
        };
        let id = self.image.image.summary.id;
        if resources
            .texture
            .as_ref()
            .is_some_and(|texture| texture.id == id)
        {
            resources.upload = None;
            queue.write_buffer(&resources.stretch, 0, bytemuck::cast_slice(&self.params));
            return Vec::new();
        }
        // The previous image stays on screen with its own stretch until the new one is complete.
        let pixels = &self.image.pixels;
        let mut upload = match resources.upload.take() {
            Some(upload) if upload.id == id => upload,
            _ => Upload::new(device, id, pixels),
        };
        if !upload.advance(queue, pixels) {
            resources.upload = Some(upload);
            self.ctx.request_repaint();
            return Vec::new();
        }
        queue.write_buffer(&resources.stretch, 0, bytemuck::cast_slice(&self.params));
        let view = upload
            .gpu
            .create_view(&wgpu::TextureViewDescriptor::default());
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Ferrosky capture"),
            layout: &resources.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: resources.stretch.as_entire_binding(),
                },
            ],
        });
        resources.texture = Some(Texture {
            id,
            _gpu: upload.gpu,
            bind,
        });
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        if let Some(resources) = resources.get::<RenderResources>()
            && let Some(texture) = &resources.texture
        {
            pass.set_pipeline(&resources.pipeline);
            pass.set_bind_group(0, &texture.bind, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Stretch {
    pub(super) black: f32,
    pub(super) white: f32,
    pub(super) gamma: f32,
}

impl Default for Stretch {
    fn default() -> Self {
        Self {
            black: 0.0,
            white: 65_535.0,
            gamma: 1.0,
        }
    }
}

impl Stretch {
    pub(super) fn reset(&mut self, bits: u8) {
        self.black = 0.0;
        self.white = ((1_u32 << bits.clamp(1, 16)) - 1) as f32;
        self.gamma = 1.0;
    }

    pub(super) fn auto(&mut self, auto: AutoStretch) {
        self.black = auto.black;
        self.white = auto.white;
        self.gamma = auto.gamma;
    }

    /// Manual black, white and gamma sliders.
    pub(super) fn controls(&mut self, ui: &mut egui::Ui, max: f32, language: Language) {
        egui::Grid::new("stretch-levels").show(ui, |ui| {
            for (name, value, range) in [
                (
                    language.t("viewer-black-level"),
                    &mut self.black,
                    0.0..=max - 1.0,
                ),
                (language.t("viewer-white-level"), &mut self.white, 1.0..=max),
                (language.t("viewer-gamma"), &mut self.gamma, 0.1..=5.0),
            ] {
                let label = ui.label(name);
                ui.add(
                    egui::Slider::new(value, range)
                        .custom_parser(crate::theme::components::parse_number),
                )
                .labelled_by(label.id);
                ui.end_row();
            }
        });
        self.white = self.white.max(self.black + 1.0);
    }

    fn uniform(self, night: bool) -> [f32; 4] {
        [
            self.black,
            (self.white - self.black).max(1.0).recip(),
            self.gamma.recip(),
            if night {
                crate::theme::night_brightness()
            } else {
                0.0
            },
        ]
    }
}

/// Zoom and pan of the image inside the viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct View {
    /// 1.0 fits the image into the viewport.
    pub(super) zoom: f32,
    /// Offset of the image centre from the viewport centre, screen pixels.
    pub(super) pan: egui::Vec2,
}

impl Default for View {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
        }
    }
}

impl View {
    fn zoom_at(&mut self, factor: f32, anchor: egui::Vec2) {
        let zoom = (self.zoom * factor).clamp(0.2, 64.0);
        self.pan = anchor - (anchor - self.pan) * (zoom / self.zoom);
        self.zoom = zoom;
    }

    fn input(&mut self, ui: &mut egui::Ui, response: &egui::Response) {
        if response.clicked() {
            response.request_focus();
        }
        if response.double_clicked() {
            *self = Self::default();
        }
        if response.dragged() {
            self.pan += response.drag_delta();
        }
        if response.hovered() {
            // Taken, so that a page around the picture does not scroll as well.
            let scroll = ui.input_mut(|input| std::mem::take(&mut input.smooth_scroll_delta.y));
            if scroll != 0.0
                && let Some(pointer) = response.hover_pos()
            {
                self.zoom_at((scroll * 0.005).exp(), pointer - response.rect.center());
            }
        }
        if response.has_focus() {
            self.keyboard(ui);
        }
    }

    fn keyboard(&mut self, ui: &mut egui::Ui) {
        let (reset, zoom_in, zoom_out) = ui.input_mut(|input| {
            use egui::{Key, Modifiers};
            (
                input.consume_key(Modifiers::NONE, Key::Num0),
                input.consume_key(Modifiers::NONE, Key::Plus)
                    || input.consume_key(Modifiers::NONE, Key::Equals),
                input.consume_key(Modifiers::NONE, Key::Minus),
            )
        });
        if reset {
            *self = Self::default();
        } else if zoom_in != zoom_out {
            self.zoom_at(if zoom_in { 1.25 } else { 0.8 }, egui::Vec2::ZERO);
        }
    }
}

/// Shader parameters mapping viewport uv to image uv.
fn view_uniform(view: View, viewport: egui::Vec2, source: egui::Vec2) -> [f32; 4] {
    let fit = (viewport.x / source.x).min(viewport.y / source.y);
    let scale = (fit * view.zoom).max(1.0e-6);
    [
        -view.pan.x / (scale * source.x),
        -view.pan.y / (scale * source.y),
        viewport.x / (scale * source.x),
        viewport.y / (scale * source.y),
    ]
}

/// The same view of the picture turned by half a turn around its centre: the shader measures from
/// the centre, so every direction changes its sign.
fn half_turn(place: [f32; 4]) -> [f32; 4] {
    place.map(|value| -value)
}

/// The parameters for the part of the viewport that is on the screen: the graphics card only draws
/// there, and would squeeze the whole picture into it.
fn visible_part(place: [f32; 4], area: egui::Rect, visible: egui::Rect) -> [f32; 4] {
    let shift = (visible.center() - area.center()) / area.size();
    let share = visible.size() / area.size();
    let [x, y, width, height] = place;
    [
        x + shift.x * width,
        y + shift.y * height,
        width * share.x,
        height * share.y,
    ]
}

/// Points per pixel of the image, and where a pixel of the image is on the screen.
pub(super) fn placement(
    view: View,
    area: egui::Rect,
    image: &ImageData,
) -> (f32, impl Fn(f64, f64) -> egui::Pos2) {
    let source = egui::vec2(image.pixels.width as f32, image.pixels.height as f32);
    let rotated = image.image.summary.view_rotated;
    place_pixels(view, area, source, rotated)
}

fn place_pixels(
    view: View,
    area: egui::Rect,
    source: egui::Vec2,
    rotated: bool,
) -> (f32, impl Fn(f64, f64) -> egui::Pos2) {
    let scale = (area.width() / source.x).min(area.height() / source.y) * view.zoom;
    let center = area.center() + view.pan;
    let direction = if rotated { -scale } else { scale };
    let place = move |x: f64, y: f64| {
        // Positions count from the middle of the first pixel.
        let from_center = egui::vec2(x as f32 + 0.5, y as f32 + 0.5) - source / 2.0;
        center + from_center * direction
    };
    (scale, place)
}

/// Display the image at sensor resolution with GPU stretch, pan and accessible zoom.
/// Returns the area it took, or nothing when the image cannot be shown.
pub(super) fn draw(
    ui: &mut egui::Ui,
    image: &Arc<ImageData>,
    stretch: Stretch,
    view: &mut View,
    night: bool,
    max_texture: u32,
    language: Language,
) -> Option<egui::Rect> {
    let pixels = &image.pixels;
    if pixels.width == 0
        || pixels.height == 0
        || pixels.width > max_texture
        || pixels.height > max_texture
        || u64::from(pixels.width) * u64::from(pixels.height) != pixels.data.len() as u64
    {
        ui.label(language.t("viewer-these-pixel-dimensions-exceed-local"));
        return None;
    }
    let available = ui.available_size();
    if available.x < 1.0 || available.y < 1.0 {
        return None;
    }
    let response = viewer_surface(ui, available, [pixels.width, pixels.height], view, language);
    let rect = response.rect;
    let source = egui::vec2(pixels.width as f32, pixels.height as f32);
    let uniform = stretch.uniform(night);
    let mut place = view_uniform(*view, rect.size(), source);
    if image.image.summary.view_rotated {
        place = half_turn(place);
    }
    let visible = rect.intersect(ui.clip_rect());
    if !visible.is_positive() {
        return Some(rect);
    }
    let place = visible_part(place, rect, visible);
    let params = [
        uniform[0], uniform[1], uniform[2], uniform[3], place[0], place[1], place[2], place[3],
    ];
    ui.painter().add(egui_wgpu::Callback::new_paint_callback(
        visible,
        Paint {
            ctx: ui.ctx().clone(),
            image: image.clone(),
            params,
        },
    ));
    crate::theme::components::focus_ring(ui, &response);
    Some(rect)
}

fn viewer_surface(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    [width, height]: [u32; 2],
    view: &mut View,
    language: Language,
) -> egui::Response {
    let (_, mut response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    let previous = *view;
    view.input(ui, &response);
    if *view != previous {
        response.mark_changed();
    }
    accessible_value(&response, language.t("viewer-image-viewer"), || {
        tr!(
            language,
            "viewer-image-value",
            width = width,
            height = height,
            zoom = format!("{:.0}", view.zoom * 100.0)
        )
    });
    response
}

fn accessible_value(response: &egui::Response, name: &str, value: impl Fn() -> String) {
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Image, response.enabled(), name);
        info.current_text_value = Some(value());
        info
    });
}

/// Log-scaled histogram with the current black and white markers.
pub(super) fn histogram(
    ui: &mut egui::Ui,
    bins: &[u32],
    stretch: Stretch,
    max: f32,
    colors: (egui::Color32, egui::Color32),
    language: Language,
) {
    let tokens = crate::theme::tokens(ui.ctx());
    let size = egui::vec2(ui.available_width().clamp(0.0, 420.0), 54.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    accessible_value(&response, language.t("viewer-histogram"), || {
        tr!(
            language,
            "viewer-histogram-value",
            count = bins.len(),
            black = format!("{:.0}", stretch.black),
            white = format!("{:.0}", stretch.white),
            gamma = language.decimal(stretch.gamma, 2)
        )
    });
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, tokens.shape.radius_control, colors.1);
    let peak = bins.iter().copied().max().unwrap_or(1).max(1);
    let denominator = (f64::from(peak) + 1.0).ln();
    let width = rect.width() / bins.len().max(1) as f32;
    for (index, &count) in bins.iter().enumerate() {
        let height = ((f64::from(count) + 1.0).ln() / denominator) as f32 * rect.height();
        let x = rect.left() + index as f32 * width;
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(x, rect.bottom() - height),
                egui::pos2(x + width.max(1.0), rect.bottom()),
            ),
            0.0,
            colors.0,
        );
    }
    for value in [stretch.black, stretch.white] {
        let x = rect.left() + (value / max.max(1.0)).clamp(0.0, 1.0) * rect.width();
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            egui::Stroke::new(tokens.shape.line, tokens.color.marker),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Key, accesskit::Role};
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };

    #[test]
    fn a_picture_that_is_partly_scrolled_away_keeps_its_place_and_scale() {
        let area = egui::Rect::from_min_size(egui::pos2(40.0, 300.0), egui::vec2(400.0, 240.0));
        let visible = egui::Rect::from_min_max(egui::pos2(40.0, 320.0), egui::pos2(440.0, 450.0));
        let view = View {
            zoom: 1.7,
            pan: egui::vec2(12.0, -9.0),
        };
        let whole = view_uniform(view, area.size(), egui::vec2(320.0, 240.0));
        for place in [whole, half_turn(whole)] {
            let part = visible_part(place, area, visible);
            // The same point of the screen shows the same point of the picture.
            let at = |p: [f32; 4], on: egui::Rect, point: egui::Pos2| {
                let uv = (point - on.min) / on.size();
                [
                    (uv.x - 0.5) * p[2] + 0.5 + p[0],
                    (uv.y - 0.5) * p[3] + 0.5 + p[1],
                ]
            };
            for point in [visible.min, visible.center(), egui::pos2(100.0, 440.0)] {
                let (a, b) = (at(place, area, point), at(part, visible, point));
                assert!((a[0] - b[0]).abs() < 1.0e-4 && (a[1] - b[1]).abs() < 1.0e-4);
            }
        }
    }

    #[test]
    fn uploads_cover_every_row_once_within_the_budget() {
        for (width, height) in [(6248, 4176), (1280, 960), (1, 3), (9_000_000, 2)] {
            let (mut next, mut frames) = (0, 0);
            while next < height {
                let (first, rows) = next_rows(width, height, next);
                assert_eq!(first, next);
                assert!(rows == 1 || rows * width * 2 <= UPLOAD_BYTES);
                next += rows;
                frames += 1;
            }
            assert_eq!(next, height);
            if width == 6248 {
                assert_eq!(frames, 7);
            }
        }
    }

    #[test]
    fn fit_view_letterboxes_a_wide_viewport() {
        let u = view_uniform(
            View::default(),
            egui::vec2(200.0, 100.0),
            egui::vec2(100.0, 100.0),
        );
        assert!((u[2] - 2.0).abs() < 1e-5 && (u[3] - 1.0).abs() < 1e-5);
        assert!(u[0].abs() < 1e-6 && u[1].abs() < 1e-6);
    }

    #[test]
    fn half_a_turn_shows_the_opposite_pixel_at_the_same_place() {
        // As in `stretch.wgsl`.
        let image_uv = |place: [f32; 4], x: f32, y: f32| {
            [
                (x - 0.5) * place[2] + 0.5 + place[0],
                (y - 0.5) * place[3] + 0.5 + place[1],
            ]
        };
        let view = View {
            zoom: 3.0,
            pan: egui::vec2(12.0, -7.0),
        };
        let place = view_uniform(view, egui::vec2(200.0, 100.0), egui::vec2(100.0, 80.0));
        let [u, v] = image_uv(place, 0.3, 0.6);
        let [turned_u, turned_v] = image_uv(half_turn(place), 0.3, 0.6);
        assert!((u + turned_u - 1.0).abs() < 1e-5 && (v + turned_v - 1.0).abs() < 1e-5);
    }

    #[test]
    fn marks_sit_where_the_shader_draws_the_pixel() {
        let area = egui::Rect::from_min_size(egui::pos2(30.0, 40.0), egui::vec2(200.0, 100.0));
        let source = egui::vec2(100.0, 80.0);
        let view = View {
            zoom: 3.0,
            pan: egui::vec2(12.0, -7.0),
        };
        for rotated in [false, true] {
            let mut uniform = view_uniform(view, area.size(), source);
            if rotated {
                uniform = half_turn(uniform);
            }
            let (_, place) = place_pixels(view, area, source, rotated);
            let at = (place(20.0, 50.0) - area.min) / area.size();
            // As in `stretch.wgsl`.
            let u = (at.x - 0.5) * uniform[2] + 0.5 + uniform[0];
            let v = (at.y - 0.5) * uniform[3] + 0.5 + uniform[1];
            assert!((u * source.x - 20.5).abs() < 1e-3, "{rotated}: {u}");
            assert!((v * source.y - 50.5).abs() < 1e-3, "{rotated}: {v}");
        }
    }

    #[test]
    fn zoom_halves_the_visible_image_span() {
        let view = View {
            zoom: 2.0,
            ..View::default()
        };
        let u = view_uniform(view, egui::vec2(100.0, 100.0), egui::vec2(100.0, 100.0));
        assert!((u[2] - 0.5).abs() < 1e-5);
    }

    #[test]
    fn viewer_keyboard_and_histogram_expose_current_values() {
        let mut harness = Harness::builder().build_ui_state(
            |ui, view| {
                let _ = viewer_surface(
                    ui,
                    egui::vec2(220.0, 100.0),
                    [320, 240],
                    view,
                    Language::English,
                );
                histogram(
                    ui,
                    &[0, 9, 20],
                    Stretch::default(),
                    65_535.0,
                    (egui::Color32::WHITE, egui::Color32::BLACK),
                    Language::English,
                );
            },
            View::default(),
        );
        harness.run();
        harness.key_press(Key::Plus);
        harness.run();
        assert_eq!(*harness.state(), View::default());
        harness.key_press(Key::Tab);
        harness.run();
        let viewer = |h: &Harness<'_, View>| {
            h.get_by_role_and_label(Role::Image, "Image viewer")
                .accesskit_node()
                .value()
        };
        assert_eq!(
            viewer(&harness).as_deref(),
            Some("320 x 240 px, 100% of fit")
        );
        harness.key_press(Key::Plus);
        harness.run();
        assert_eq!(
            viewer(&harness).as_deref(),
            Some("320 x 240 px, 125% of fit")
        );
        harness.key_press(Key::Minus);
        harness.run();
        assert_eq!(*harness.state(), View::default());
        harness.key_press(Key::Equals);
        harness.run();
        harness.key_press(Key::Num0);
        harness.run();
        assert_eq!(*harness.state(), View::default());
        assert_eq!(
            harness
                .get_by_role_and_label(Role::Image, "Histogram")
                .accesskit_node()
                .value()
                .as_deref(),
            Some("3 bins, black level 0, white level 65535, gamma 1.00")
        );
    }
}
