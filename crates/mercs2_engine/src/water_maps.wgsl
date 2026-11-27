// The water's grid-space sim maps (phase 12 of the frame): PgWaterHeightMapVP draws the world quad of the static
// maps through WakeWorldUV into the 128 x 128 grid space, PgWaterHeightMapFP writes HeightSurf2 and
// PgWaterHeightMapFP2 writes NormalSurf (`shader3.bin` records 536, 535, 533; listings and the sampler states:
// https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/water_surface/README.md §6).
//
// HeightMap (256 x 256 R32F) is read as the shader reads it: point samples (texture flags 0x07 in
// `FUN_004834D0`: POINT, no mip, address U/V CLAMP, `FUN_00751030`) combined by the shader's own bilinear.
// ClipMap (256 x 256 A4R4G4B4, flags 0x06: LINEAR, address U/V CLAMP) is stored as the raw 16-bit texel
// and decoded here: R = bits 8..11, G = 4..7, B = 0..3, A = 12..15, each over 15.

struct SimUniform {
    // WakeWorldUV, VS c0..c3 (rows of `W+0xC50`).
    wake_world_uv: array<vec4<f32>, 4>,
    // WHooWooH, PS c0: (width, height, 1 / width, 1 / height) of the static maps.
    whoowooh: vec4<f32>,
};

@group(0) @binding(0) var<uniform> S: SimUniform;
@group(0) @binding(1) var height_map: texture_2d<f32>;
@group(0) @binding(2) var clip_map: texture_2d<u32>;

struct SimVsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

// PgWaterHeightMapVP: mul r0, c1, v0.y; mad r0, c0, v0.x, r0; mad r0, c2, v0.z, r0; mad o0, c3, v0.w, r0; mov o1.xy, v1.
@vertex
fn vs_sim(@location(0) p: vec3<f32>, @location(1) uv: vec2<f32>) -> SimVsOut {
    var r0 = S.wake_world_uv[1] * p.y;
    r0 = S.wake_world_uv[0] * p.x + r0;
    r0 = S.wake_world_uv[2] * p.z + r0;
    r0 = S.wake_world_uv[3] * 1.0 + r0;
    return SimVsOut(r0, uv);
}

// One point sample of HeightMap at texture coordinate `c`: texel floor(c * size), address mode CLAMP.
fn height_point(c: vec2<f32>) -> f32 {
    let size = vec2<i32>(textureDimensions(height_map));
    let t = clamp(vec2<i32>(floor(c * S.whoowooh.xy)), vec2<i32>(0), size - vec2<i32>(1));
    return textureLoad(height_map, t, 0).x;
}

// One decoded ClipMap texel (R, G, B, A of A4R4G4B4, each over 15).
fn clip_texel(t: vec2<i32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(clip_map));
    let v = textureLoad(clip_map, clamp(t, vec2<i32>(0), size - vec2<i32>(1)), 0).x;
    return vec4<f32>(f32((v >> 8u) & 15u), f32((v >> 4u) & 15u), f32(v & 15u), f32((v >> 12u) & 15u)) / 15.0;
}

// texld of ClipMap with LINEAR filtering and CLAMP addressing.
fn clip_linear(uv: vec2<f32>) -> vec4<f32> {
    let p = uv * S.whoowooh.xy - vec2<f32>(0.5);
    let i = floor(p);
    let f = p - i;
    let t = vec2<i32>(i);
    let top = mix(clip_texel(t), clip_texel(t + vec2<i32>(1, 0)), f.x);
    let bottom = mix(clip_texel(t + vec2<i32>(0, 1)), clip_texel(t + vec2<i32>(1, 1)), f.x);
    return mix(top, bottom, f.y);
}

// PgWaterHeightMapFP: the bilinear of HeightMap at v0 * (width, height) over four point samples, in .x;
// .y = .z = ClipMap.x, .w = 0.
@fragment
fn fs_height(in: SimVsOut) -> @location(0) vec4<f32> {
    let w = S.whoowooh;
    let scaled = w.xy * in.uv;                              // mul r0.xy, c0, v0
    let frac = scaled - floor(scaled);                      // frc r0.zw
    let cell = scaled - frac;                               // add r0.xy, r0, -r0.zw
    let c11 = height_point(cell * w.zw + w.zw);             // texld r1 at (i + 1, j + 1)
    let c01 = height_point(vec2<f32>(cell.x * w.z, cell.y * w.w + w.w)); // (i, j + 1)
    let c10 = height_point(vec2<f32>(cell.x * w.z + w.z, cell.y * w.w)); // (i + 1, j)
    let c00 = height_point(cell * w.zw);                    // (i, j)
    let fx = in.uv.x * w.x - cell.x;                        // mad r0.z
    let fy = in.uv.y * w.y - cell.y;                        // mad r0.w
    let row1 = fx * c11 + (1.0 - fx) * c01;                 // lrp r3.x
    let row0 = fx * c10 + (1.0 - fx) * c00;                 // lrp r3.y
    let h = fy * (row1 - row0) + row0;                      // mad_pp oC0.x
    let clip = clip_linear(in.uv);
    return vec4<f32>(h, clip.x, clip.x, 0.0);
}

// PgWaterHeightMapFP2: every channel is ClipMap.z.
@fragment
fn fs_normal(in: SimVsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(clip_linear(in.uv).z);
}
