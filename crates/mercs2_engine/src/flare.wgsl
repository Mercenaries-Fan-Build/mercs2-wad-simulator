// The lamp glow of `FUN_0074EDD0`: `Pg2DVP` places a quad of 4 vertices in pixels, `PgHDRFlareFP` (record 217 of
// `shader3Low.bin`) colours it, blended ONE, ONE, ADD into the scene colour.

struct Flare {
    c1: vec4<f32>, // srect: centre (x, y) as a fraction of the screen, size (z, w) = 2 * size
    c2: vec4<f32>, // colormod
    c3: vec4<f32>, // brightpow
    c4: vec4<f32>, // rotX0
    c5: vec4<f32>, // rotY0
    c6: vec4<f32>, // rotX1
    c7: vec4<f32>, // rotY1
    c8: vec4<f32>, // scaleset
};

struct Block {
    viewport: vec4<f32>, // c0: (W, H, 1/W, 1/H)
    flares: array<Flare, 256>,
};
@group(0) @binding(0) var<uniform> blk: Block;

@group(1) @binding(0) var flare_map: texture_2d<f32>; // s0, flareMap
@group(1) @binding(1) var scene_map: texture_2d<f32>; // s1, hdrMapLR
@group(1) @binding(2) var samp: sampler;

struct VSOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) id: u32,
};

// The quad of `FUN_0074ED00`: corners (a, b), (a, c), (d, b), (d, c) with uv (0, 0), (0, 1), (1, 0), (1, 1), a =
// px - hx, d = px + hx, b = py - hy, c = py + hy; px = c1.x * W, py = c1.y * H, hx = size.x * H, hy = size.y * H.
// `Pg2DVP` maps pixels to clip space by InvViewport = (2/W, -2/H, -1, 1).
@vertex
fn vs_flare(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VSOut {
    let f = blk.flares[ii];
    let w = blk.viewport.x;
    let h = blk.viewport.y;
    let corner = vec2<f32>(f32(vi >> 1u), f32(vi & 1u));
    let reach = vec2<f32>(f.c1.z, f.c1.w) * 0.5 * h;
    let pix = vec2<f32>(f.c1.x * w, f.c1.y * h) + (corner * 2.0 - 1.0) * reach;
    var out: VSOut;
    out.clip_pos = vec4<f32>(pix.x * (2.0 / w) - 1.0, pix.y * (-2.0 / h) + 1.0, 0.0, 1.0);
    out.uv = corner;
    out.id = ii;
    return out;
}

fn glow_tap(at: vec2<f32>) -> vec3<f32> {
    return max(textureSampleLevel(scene_map, samp, at, 0.0).rgb - vec3<f32>(0.8), vec3<f32>(0.0));
}

fn flare_tap(rx: vec4<f32>, ry: vec4<f32>, q: vec2<f32>) -> vec3<f32> {
    let at = vec2<f32>(dot(rx.xy, q) + rx.z, dot(ry.xy, q) + ry.z) + vec2<f32>(0.5);
    return textureSampleLevel(flare_map, samp, at, 0.0).rgb;
}

// The listing of `PgHDRFlareFP`: out = 0.6 * H * c2 * F * F^c3, alpha 1, with H the four taps of the scene's colour
// over 0.8 (at c1.xy + p * c8.k * c1.zw + 0.7 texel, p = 2 uv - 1) and F the mean of the flare map under the two
// rotated ray frames.
@fragment
fn fs_flare(in: VSOut) -> @location(0) vec4<f32> {
    let f = blk.flares[in.id];
    let p = in.uv * 2.0 - 1.0;
    let q = in.uv - 0.5;
    let off = blk.viewport.zw * 0.7;
    let glow = glow_tap(f.c1.xy + p * f.c8.x * f.c1.zw + off)
        + glow_tap(f.c1.xy + p * f.c8.y * f.c1.zw + off)
        + glow_tap(f.c1.xy + p * f.c8.z * f.c1.zw + off)
        + glow_tap(f.c1.xy + p * f.c8.w * f.c1.zw + off);
    let fl = (flare_tap(f.c4, f.c5, q) + flare_tap(f.c6, f.c7, q)) * 0.5;
    let boost = select(vec3<f32>(0.0), exp2(log2(fl) * f.c3.xyz), fl > vec3<f32>(0.0));
    return vec4<f32>(glow * f.c2.xyz * fl * 0.6 * boost, 1.0);
}
