// HDR post chain of `FUN_0074F8D0`. The bloom pyramid is `PgDownSampleFP2` (level 0) and `PgDownSampleFP3`
// (levels 1 to 3), 4 taps each, + `PgBlurHFP` / `PgBlurVFP` (9 taps); the luminance chain is `PgLogLuminanceFP`, `PgDownSampleFP`, `PgExpAvgLuminanceFP`
// and `PgAdaptiveLuminanceFP`; `PgBloomCombinerFP` folds the four pyramid levels. The blur and combiner
// programs read and write the 16-bit-unorm targets through the encode / decode pair of their listings
// (`mercs2_probe shaderforge disasm shader3.bin 18|19|332|333|334|348|335|5|17`).
// All fragment programs share ONE uniform layout (PostU) + ONE five-texture group; where a pass needs
// fewer textures the caller binds the same view to the spare slots.

struct PostU {
    c0: vec4<f32>,       // pixel-shader constant c0 of the pass (texSize, viewport, blurScale, adaptiveParams)
    c1: vec4<f32>,       // c1 of the pass (minmaxAdaptiveParams, filterParams)
};
@group(0) @binding(0) var<uniform> u: PostU;

@group(1) @binding(0) var tex_a: texture_2d<f32>; // s0
@group(1) @binding(1) var tex_b: texture_2d<f32>; // s1
@group(1) @binding(2) var tex_c: texture_2d<f32>; // s2
@group(1) @binding(3) var tex_d: texture_2d<f32>; // s3
@group(1) @binding(4) var tex_e: texture_2d<f32>; // s4
@group(1) @binding(5) var samp: sampler;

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

// Pyramid storage code of the blur and combiner listings: decode of one texel (c1.w, c2.x..w, c1.z) ...
fn pyr_decode4(v: vec4<f32>) -> vec4<f32> {
    let lo = min(max(v, vec4<f32>(0.0)), vec4<f32>(0.375)) * 2.6666667;
    let hi = pow(min(max(v - vec4<f32>(0.375), vec4<f32>(0.0)), vec4<f32>(0.625)) * 255.0, vec4<f32>(1.85));
    return lo + hi;
}

fn pyr_decode(v: vec3<f32>) -> vec3<f32> {
    return pyr_decode4(vec4<f32>(v, 0.0)).rgb;
}

// ... and encode of a value (c3.z, c3.w, c4.x, c1.z).
fn pyr_encode4(s: vec4<f32>) -> vec4<f32> {
    let hi = pow(min(max(s - vec4<f32>(1.0), vec4<f32>(0.0)), vec4<f32>(11957.0)), vec4<f32>(0.5405405)) * 0.003921569;
    return clamp(s, vec4<f32>(0.0), vec4<f32>(1.0)) * 0.375 + hi;
}

fn pyr_encode(s: vec3<f32>) -> vec3<f32> {
    return pyr_encode4(vec4<f32>(s, 0.0)).rgb;
}

fn tap(offset: vec2<f32>, uv: vec2<f32>) -> vec3<f32> {
    return pyr_decode(textureSampleLevel(tex_a, samp, uv + offset, 0.0).rgb);
}

// PgDownSampleFP / PgExpAvgLuminanceFP tap sum: 16 taps at c0.xy * {-1.5, -0.5, 0.5, 1.5}^2.
fn tap_sum16(uv: vec2<f32>) -> vec4<f32> {
    var acc = vec4<f32>(0.0);
    for (var j = 0; j < 4; j++) {
        for (var i = 0; i < 4; i++) {
            let o = (vec2<f32>(f32(i), f32(j)) - vec2<f32>(1.5)) * u.c0.xy;
            acc += textureSampleLevel(tex_a, samp, uv + o, 0.0);
        }
    }
    return acc;
}

// PgDownSampleFP: mean of the 16 taps (c1.x = 0.0625). c0 = 1/size of the source.
@fragment
fn fs_down(in: VSOut) -> @location(0) vec4<f32> {
    return tap_sum16(in.uv) * 0.0625;
}

// Tap `i` of PgDownSampleFP2 / FP3: c0.zw * {-0.5, 0.5}^2, the corners of the target's texel. c0 = `viewport`,
// (w, h, 1/w, 1/h) of the target (`0x8525A7`).
fn corner(uv: vec2<f32>, i: i32) -> vec4<f32> {
    let o = vec2<f32>(f32(i & 1), f32(i >> 1u)) - vec2<f32>(0.5);
    return textureSampleLevel(tex_a, samp, uv + o * u.c0.zw, 0.0);
}

// PgDownSampleFP2 (record 332), level 0 of the bloom pyramid: the mean of the scene's 4 taps to the power
// 2.5 (c3.w), in the pyramid code. The combiner's power 0.4 undoes it.
@fragment
fn fs_down2(in: VSOut) -> @location(0) vec4<f32> {
    let m = (corner(in.uv, 0) + corner(in.uv, 1) + corner(in.uv, 2) + corner(in.uv, 3)) * 0.25;
    return pyr_encode4(pow(m, vec4<f32>(2.5)));
}

// PgDownSampleFP3 (record 333), levels 1 to 3: the mean of 4 decoded taps, encoded again.
@fragment
fn fs_down3(in: VSOut) -> @location(0) vec4<f32> {
    let s = pyr_decode4(corner(in.uv, 0)) + pyr_decode4(corner(in.uv, 1)) + pyr_decode4(corner(in.uv, 2)) + pyr_decode4(corner(in.uv, 3));
    return pyr_encode4(s * 0.25);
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

// PgBloomCombinerFP: 0.6 * s0 + 0.3 * s1 + 0.08 * s2 + 0.02 * s3 of the decoded pyramid levels 0..3,
// power 0.4, re-encoded; alpha = the encoded luminance.
@fragment
fn fs_combine(in: VSOut) -> @location(0) vec4<f32> {
    var s = pyr_decode(textureSampleLevel(tex_b, samp, in.uv, 0.0).rgb) * 0.3;
    s += pyr_decode(textureSampleLevel(tex_a, samp, in.uv, 0.0).rgb) * 0.6;
    s += pyr_decode(textureSampleLevel(tex_c, samp, in.uv, 0.0).rgb) * 0.08;
    s += pyr_decode(textureSampleLevel(tex_d, samp, in.uv, 0.0).rgb) * 0.02;
    let p = exp2(log2(s) * 0.4);
    let lum = dot(p, vec3<f32>(0.2126, 0.7152, 0.0722));
    return pyr_encode4(vec4<f32>(max(p, vec3<f32>(0.001)), lum));
}

// PgLogLuminanceFP: x = ln(lum + 0.001), y = lum^2.5, lum = dot(rgb, (0.299, 0.587, 0.114)).
@fragment
fn fs_log_lum(in: VSOut) -> @location(0) vec4<f32> {
    let c = textureSampleLevel(tex_a, samp, in.uv, 0.0).rgb;
    let l = dot(c, vec3<f32>(0.299, 0.587, 0.114));
    return vec4<f32>(log2(l + 0.001) * 0.6931472, exp2(log2(l) * 2.5), 0.0, 0.0);
}

// PgExpAvgLuminanceFP: x = exp(mean of x), y = mean(y)^0.4 over the 4x4 block.
@fragment
fn fs_exp_avg(in: VSOut) -> @location(0) vec4<f32> {
    let s = tap_sum16(in.uv);
    return vec4<f32>(exp2(s.x * 0.09016844), exp2(log2(s.y * 0.0625) * 0.4), 0.0, 0.0);
}

// PgAdaptiveLuminanceFP: tex_a = current 1x1, tex_b = previous 1x1; c0 = adaptiveParams, c1 = minmaxAdaptiveParams.
@fragment
fn fs_adaptive(in: VSOut) -> @location(0) vec4<f32> {
    let c = textureSampleLevel(tex_a, samp, vec2<f32>(0.5), 0.0);
    let lum = min(u.c1.y, max(c.x + 0.1 * (c.y - c.x), u.c1.x));
    let t = (log2(lum) * 0.6931472 - log2(u.c1.x) * 0.6931472) / (log2(u.c1.y) * 0.6931472 - log2(u.c1.x) * 0.6931472);
    let key = t * (u.c1.w - u.c1.z) + u.c1.z;
    let p = textureSampleLevel(tex_b, samp, vec2<f32>(0.5), 0.0);
    let prev = p.x + 0.1 * (p.y - p.x);
    let r = clamp((lum * key - prev) * (1.0 - u.c0.w) + prev, 0.0, 1.0);
    return vec4<f32>(r);
}

// PgToneMappingFP_3l (record 383 of shader3Low.bin, the listing in order). s0 = scene (tex_a),
// s1 = AdaptiveLuminance, the previous frame's adaptive result (tex_b), s2 = `global_noise` (tex_c),
// s3 = the monochrome lookup (tex_d), s4 = the combiner output (tex_e). c0 = imageParams
// (BloomAmount, BloomTargetLuminance, 0.5 + brightness, -), c1 = filterParams (contrast limit,
// contrast multiplier, grain scale, -). The listing samples the grain at texcoord2, which the fullscreen
// vertex program (record 7) derives from `UVMatrix`; that matrix's source is unread, and this program
// samples the quad's texcoord. Every grain term is multiplied by c1.z.
@fragment
fn fs_tonemap(in: VSOut) -> @location(0) vec4<f32> {
    // The blur map decode of the listing, all four lanes.
    let enc = textureSampleLevel(tex_e, samp, in.uv, 0.0);
    let hi = pow(min(max(enc - vec4<f32>(0.375), vec4<f32>(0.0)), vec4<f32>(0.625)) * 255.0, vec4<f32>(1.85));
    let blur = min(max(enc, vec4<f32>(0.0)), vec4<f32>(0.375)) * 2.6666667 + hi;
    let scene = textureSampleLevel(tex_a, samp, in.uv, 0.0).rgb;
    let alpha = blur.w * u.c0.y;
    let col = u.c0.x * (blur.rgb * 1.2 - scene) + scene;
    // RGB -> XYZ -> xyY, the luminance curve on Y, back to XYZ -> RGB.
    let yy = dot(col, vec3<f32>(0.2126, 0.7152, 0.0722));
    let xx = dot(col, vec3<f32>(0.4124, 0.3576, 0.1805));
    let zz = dot(col, vec3<f32>(0.0193, 0.1192, 0.9505));
    let rs = 1.0 / (zz + (yy + xx));
    let cz = 1.0 - xx * rs - yy * rs;
    let cx = xx * rs;
    let cy = yy * rs;
    let inv_cy = 1.0 / cy;
    let lum = textureSampleLevel(tex_b, samp, vec2<f32>(0.5), 0.0).x;
    let inv_l = 1.0 / (lum + 0.001);
    let y_scaled = yy * u.c0.y * inv_l * 0.8;
    let a = alpha * inv_l;
    let curve = 1.0 / (min(min(a, pow(a, 0.7)), 10.0) + 0.7);
    let y_new = y_scaled * curve * u.c0.z;
    let x_new = inv_cy * (cx * y_new);
    let z_new = cz * (inv_cy * y_new);
    let xyz = vec3<f32>(x_new, y_new, z_new);
    let rgb = vec3<f32>(dot(xyz, vec3<f32>(3.2406, -1.5372, -0.4986)), dot(xyz, vec3<f32>(-0.9689, 1.8758, 0.0722)), dot(xyz, vec3<f32>(0.0557, -0.204, 1.057)));
    // Contrast about c1.x with gain c1.y, then the grain, then the monochrome blend.
    let graded = clamp(u.c1.y * (rgb - vec3<f32>(u.c1.x)) + vec3<f32>(u.c1.x), vec3<f32>(0.0), vec3<f32>(1.0));
    let g = textureSampleLevel(tex_c, samp, in.uv, 0.0);
    let grained = clamp(g.w * g.rgb * u.c1.z + graded, vec3<f32>(0.0), vec3<f32>(1.0));
    let luma = dot(grained, vec3<f32>(0.299, 0.587, 0.114));
    let m = textureSampleLevel(tex_d, samp, vec2<f32>(luma, 0.0), 0.0);
    let out_rgb = m.w * (m.rgb - grained) + grained;
    return vec4<f32>(out_rgb, dot(out_rgb, vec3<f32>(0.299, 0.587, 0.114)));
}
