// HDR post chain. The bloom pyramid is `PgDownSampleFP` (16 taps) + `PgBlurHFP` / `PgBlurVFP` (9 taps)
// of `FUN_0074F8D0`; both blur programs read and write the 16-bit-unorm pyramid targets through the
// encode / decode pair of their listings (`mercs2_probe shaderforge disasm shader3.bin 18|19|334`).
// All fragment programs share ONE uniform layout (PostU) + ONE two-texture group; where a pass needs
// only one texture the caller binds the same view to both slots.

struct PostU {
    c0: vec4<f32>,       // pixel-shader constant c0 of the pass (texSize or blurScale)
    amount: f32,         // fBloomAmount
    multiplier: f32,     // fBloomMultiplier
    exposure: f32,       // adaptive-luminance-derived exposure
    tonemap_mode: f32,   // 0 = ACES, 1 = Reinhard
};
@group(0) @binding(0) var<uniform> u: PostU;

@group(1) @binding(0) var tex_a: texture_2d<f32>; // primary source
@group(1) @binding(1) var tex_b: texture_2d<f32>; // secondary (composite only)
@group(1) @binding(2) var samp: sampler;

struct VSOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VSOut {
    var out: VSOut;
    let p = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u)); // 0/1/2 -> (0,0)(2,0)(0,2)
    out.uv = p; // 0..1 (>1 falls outside the triangle, clipped)
    out.clip_pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    // Flip Y so uv (0,0) is top-left of the target (matches texture sampling convention).
    out.uv.y = 1.0 - out.uv.y;
    return out;
}

// Pyramid storage code of the blur listings: decode of one tap (c1.w, c2.x..w, c1.z) ...
fn pyr_decode(v: vec3<f32>) -> vec3<f32> {
    let lo = min(max(v, vec3<f32>(0.0)), vec3<f32>(0.375)) * 2.6666667;
    let hi = pow(min(max(v - vec3<f32>(0.375), vec3<f32>(0.0)), vec3<f32>(0.625)) * 255.0, vec3<f32>(1.85));
    return lo + hi;
}

// ... and encode of the weighted sum (c3.z, c3.w, c4.x, c1.z).
fn pyr_encode(s: vec3<f32>) -> vec3<f32> {
    let hi = pow(min(max(s - vec3<f32>(1.0), vec3<f32>(0.0)), vec3<f32>(11957.0)), vec3<f32>(0.5405405)) * 0.003921569;
    return clamp(s, vec3<f32>(0.0), vec3<f32>(1.0)) * 0.375 + hi;
}

fn tap(offset: vec2<f32>, uv: vec2<f32>) -> vec3<f32> {
    return pyr_decode(textureSampleLevel(tex_a, samp, uv + offset, 0.0).rgb);
}

// PgDownSampleFP: 16 taps at c0.xy * {-1.5, -0.5, 0.5, 1.5}^2, mean (c1.x = 0.0625). c0 = 1/size of the source.
fn down_mean(uv: vec2<f32>) -> vec4<f32> {
    var acc = vec4<f32>(0.0);
    for (var j = 0; j < 4; j++) {
        for (var i = 0; i < 4; i++) {
            let o = (vec2<f32>(f32(i), f32(j)) - vec2<f32>(1.5)) * u.c0.xy;
            acc += textureSampleLevel(tex_a, samp, uv + o, 0.0);
        }
    }
    return acc * 0.0625;
}

// Level 0 reads the float scene and stores it in the pyramid code.
@fragment
fn fs_down_enc(in: VSOut) -> @location(0) vec4<f32> {
    let m = down_mean(in.uv);
    return vec4<f32>(pyr_encode(m.rgb), m.a);
}

// Levels 1..3 read the previous level's already-encoded texels.
@fragment
fn fs_down(in: VSOut) -> @location(0) vec4<f32> {
    return down_mean(in.uv);
}

// PgBlurHFP / PgBlurVFP: weights 0.24 | 0.15 | 0.10 | 0.08 | 0.05 for |k| = 0..4, step k * c0.x (H) / k * c0.y (V).
fn blur9(uv: vec2<f32>, axis: vec2<f32>) -> vec4<f32> {
    let step = axis * u.c0.xy;
    var s = tap(vec2<f32>(0.0), uv) * 0.24;
    s += (tap(step, uv) + tap(-step, uv)) * 0.15;
    s += (tap(step * 2.0, uv) + tap(-step * 2.0, uv)) * 0.10;
    s += (tap(step * 3.0, uv) + tap(-step * 3.0, uv)) * 0.08;
    s += (tap(step * 4.0, uv) + tap(-step * 4.0, uv)) * 0.05;
    return vec4<f32>(pyr_encode(s), 1.0);
}

@fragment
fn fs_blur_h(in: VSOut) -> @location(0) vec4<f32> {
    return blur9(in.uv, vec2<f32>(1.0, 0.0));
}

@fragment
fn fs_blur_v(in: VSOut) -> @location(0) vec4<f32> {
    return blur9(in.uv, vec2<f32>(0.0, 1.0));
}

fn tonemap_aces(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51; let b = 0.03; let c = 2.43; let d = 0.59; let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

// Composite: scene HDR (tex_a) + pyramid level 1 (tex_b), exposure, tone-map -> LDR.
@fragment
fn fs_composite(in: VSOut) -> @location(0) vec4<f32> {
    let hdr = textureSample(tex_a, samp, in.uv).rgb;
    let bloom = pyr_decode(textureSample(tex_b, samp, in.uv).rgb);
    var color = hdr + bloom * (u.amount * u.multiplier);
    color *= u.exposure;
    var mapped: vec3<f32>;
    if (u.tonemap_mode < 0.5) {
        mapped = tonemap_aces(color);
    } else {
        mapped = color / (vec3<f32>(1.0) + color); // Reinhard
    }
    return vec4<f32>(mapped, 1.0);
}
