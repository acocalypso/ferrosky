// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@group(0) @binding(0) var pixels: texture_2d<u32>;
@group(0) @binding(1) var<uniform> params: array<vec4<f32>, 2>;

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> VertexOutput {
    let points = array<vec2<f32>, 3>(
        vec2(-1.0, -1.0),
        vec2( 3.0, -1.0),
        vec2(-1.0,  3.0),
    );
    let point = points[index];
    return VertexOutput(
        vec4(point, 0.0, 1.0),
        vec2(0.5 + 0.5 * point.x, 0.5 - 0.5 * point.y),
    );
}

@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    let stretch = params[0];
    let view = params[1];
    let uv = (input.uv - vec2(0.5)) * view.zw + vec2(0.5) + view.xy;
    if (uv.x < 0.0 || uv.y < 0.0 || uv.x >= 1.0 || uv.y >= 1.0) {
        discard;
    }
    let size = textureDimensions(pixels);
    let coordinate = min(vec2<u32>(uv * vec2<f32>(size)), size - vec2(1u));
    let sample = f32(textureLoad(pixels, vec2<i32>(coordinate), 0).x);
    let level = clamp((sample - stretch.x) * stretch.y, 0.0, 1.0);
    let bright = pow(level, stretch.z);
    // stretch.w > 0 selects red night output scaled by the night brightness factor.
    if (stretch.w > 0.0) {
        return vec4(bright * stretch.w, 0.0, 0.0, 1.0);
    }
    return vec4(vec3(bright), 1.0);
}
