// The water surface vertex shaders PgWaterVP2 / VP3 / VP5 (`shaderVT.bin` records 3 / 5 / 7) and
// PgWaterZFullVP2 / ZFullVP3 / ZFullVP5 (records 11 / 12 / 13): the projected-grid vertex displaced by n groups of
// four Gerstner waves (n = 2, 3, 5 for WaterDetail 0, 1, 2). The shaderVTLow records carry the same bodies.
// Transcription and bytecode gate:
// https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/water_surface/transcriptions/water_vs.py
//
// A module that uses this is built from `haze.wgsl`, then this file, then its own source. The constants are
// passed as arguments: the Waves block (c0..6n-1, group g = rows 6g..6g+5: WaveVectorX, WaveVectorZ,
// OOWaveVectorLength, OOWavelengthScale, Amplitude, Displacement; four waves per register lane),
// SubDivParams (Corner0, DeltaU, DeltaV1, DeltaV2, DeltaUV) and HeightScalingParams. Every expression keeps
// the bytecode's float32 order: the grid point, the grid step and the phase are formed at about 1e3 m.

const WATER_TWO_PI: f32 = 6.2831855;
const WATER_PI: f32 = 3.1415927;

// The bytecode's cosine polynomial on y in [-pi, pi).
fn water_poly(y: f32) -> f32 {
    let y2 = y * y;
    var p = -0.0000002523985;
    p = y2 * p + 0.0000247609;
    p = y2 * p + -0.0013888397;
    p = y2 * p + 0.04166664;
    p = y2 * p + -0.5;
    p = y2 * p + 1.0;
    return p;
}

// cos via the shader's range reduction: frc(x / 2pi + 0.5) * 2pi - pi.
fn water_cos(x: vec4<f32>) -> vec4<f32> {
    let t = x * 0.15915494 + 0.5;
    let y = (t - floor(t)) * WATER_TWO_PI - WATER_PI;
    return vec4<f32>(water_poly(y.x), water_poly(y.y), water_poly(y.z), water_poly(y.w));
}

// sin(x) = cos(x - pi/2): frc(x / 2pi + 0.25).
fn water_sin(x: vec4<f32>) -> vec4<f32> {
    let t = x * 0.15915494 + 0.25;
    let y = (t - floor(t)) * WATER_TWO_PI - WATER_PI;
    return vec4<f32>(water_poly(y.x), water_poly(y.y), water_poly(y.z), water_poly(y.w));
}

fn water_hsum(v: vec4<f32>) -> f32 {
    return (v.x + v.y) + (v.z + v.w);
}

// Homogeneous bilinear Corner0 + u*DeltaU + v*(DeltaV2 + u*(DeltaV1 - DeltaV2)).
fn water_grid_homogeneous(sub: array<vec4<f32>, 5>, u: f32, v: f32) -> vec4<f32> {
    return v * (u * (sub[2] - sub[3]) + sub[3]) + (u * sub[1] + sub[0]);
}

struct WaterGrid {
    uv: vec2<f32>,   // v0.xy, the grid coordinate in [0, 1]
    p: vec4<f32>,    // the undisplaced grid point
    step: f32,       // |p - p'|, p' the grid point at uv + DeltaUV.xy
};

// The projected-grid point of (u, v) and its step to the neighbour (u, v) + DeltaUV.xy: the difference of
// two points near 1e3 m divided out of their homogeneous w, so the step carries a few ulps of that magnitude.
fn water_grid(sub: array<vec4<f32>, 5>, uv: vec2<f32>) -> WaterGrid {
    let ph = water_grid_homogeneous(sub, uv.x, uv.y);
    let p = ph * (1.0 / ph.w);
    let ph2 = water_grid_homogeneous(sub, sub[4].x + uv.x, sub[4].y + uv.y);
    let r = ph2 * -(1.0 / ph2.w) + p;
    return WaterGrid(uv, p, 1.0 / inverseSqrt(dot(r, r)));
}

struct WaterPoint {
    // The displaced world point (w = 1), the tangent and binormal sums.
    w: vec4<f32>,
    t: vec3<f32>,
    b: vec3<f32>,
};

// The part of every water vertex shader between the grid and the projection: the per-group fade from the
// grid step and the wave sums. `wake` and `hmap` are the texldl results of the WakeMap and HeightMap
// samplers at (u, v, 0, lod 1).
fn water_point(
    waves: array<vec4<f32>, 30>,
    n: u32,
    grid: WaterGrid,
    hsp: vec4<f32>,
    wake: vec4<f32>,
    hmap: vec4<f32>,
) -> WaterPoint {
    let base = ((wake.x + hmap.x) + hsp.x) * hsp.y;
    let modulation = (wake.y + hmap.y) * hsp.z;
    let p = grid.p;
    let step = grid.step;

    var dx = 0.0;
    var dz = 0.0;
    var h = 0.0;
    var txx = 0.0;
    var txy = 0.0;
    var txz = 0.0;
    var tzx = 0.0;
    var tzy = 0.0;
    var tzz = 0.0;
    for (var g = 0u; g < n; g = g + 1u) {
        let kx = waves[6u * g];
        let kz = waves[6u * g + 1u];
        let ook = waves[6u * g + 2u];
        let oowls = waves[6u * g + 3u];
        let amp = waves[6u * g + 4u];
        let disp = waves[6u * g + 5u];
        let fade = clamp(vec4<f32>(2.0) - step * oowls, vec4<f32>(0.0), vec4<f32>(1.0));
        if (!(dot(fade, fade) > 0.0)) {
            continue;
        }
        let phi = (p.z * kz + p.x * kx) - disp;
        let s = water_sin(phi);
        let c = water_cos(phi);
        let a = fade * amp;
        let sa = s * a * ook;
        dx = dx + water_hsum(-sa * kx);
        dz = dz + water_hsum(-sa * kz);
        h = h + water_hsum(c * a);
        txx = txx + water_hsum(-sa * kx * kx);
        txy = txy + water_hsum(c * a * kx);
        txz = txz + water_hsum(-sa * kz * kx);
        tzx = tzx + water_hsum(-sa * kx * kz);
        tzy = tzy + water_hsum(c * a * kz);
        tzz = tzz + water_hsum(-sa * kz * kz);
    }
    var out: WaterPoint;
    out.w = vec4<f32>(p.x - dx, base - h * modulation, p.z - dz, 1.0);
    out.t = vec3<f32>(1.0 + txx, txy, txz);
    out.b = vec3<f32>(tzx, tzy, 1.0 + tzz);
    return out;
}

fn water_transform(vp: array<vec4<f32>, 4>, w: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(dot(vp[0], w), dot(vp[1], w), dot(vp[2], w), dot(vp[3], w));
}

struct WaterVsOut {
    o0: vec4<f32>,   // clip position
    o1: vec4<f32>,   // ambient-cube light of the normal, clip.z / clip.w
    o2: vec4<f32>,   // tangent
    o3: vec4<f32>,   // binormal, grid step
    o4: vec4<f32>,   // world point
    o5: vec4<f32>,   // screen coordinates ((w + x) / 2, (w - y) / 2), 0.1 w^2 / z, w
    o6: vec4<f32>,   // Lex, u
    o7: vec4<f32>,   // Lin, v
    o8: vec4<f32>,   // view depth, its shadow-fade ramp
};

// PgWaterVP2 / VP3 / VP5. `light` = globalLightData rows 0..9 (dirLightDir, dirLightColor, rimLightColor,
// ambient cube +X -X +Y -Y +Z -Z, row 9 = shadow fade), `a` = atmosphereData, `vp` = ViewProj rows,
// `cam` = CamPos, `zw` = zWorldToView.
fn water_vp(
    waves: array<vec4<f32>, 30>,
    n: u32,
    light: array<vec4<f32>, 10>,
    a: array<vec4<f32>, 7>,
    vp: array<vec4<f32>, 4>,
    cam: vec4<f32>,
    zw: vec4<f32>,
    grid: WaterGrid,
    hsp: vec4<f32>,
    wake: vec4<f32>,
    hmap: vec4<f32>,
) -> WaterVsOut {
    let pt = water_point(waves, n, grid, hsp, wake, hmap);
    let clip = water_transform(vp, pt.w);
    let depth = dot(pt.w, zw);
    let hz = haze(pt.w.xyz, cam.xyz, a, light[0].xyz, light[1].xyz);
    let nrm = normalize(cross(pt.b, pt.t));
    let fx = select(light[4].xyz, light[3].xyz, nrm.x >= 0.0);
    let fy = select(light[6].xyz, light[5].xyz, nrm.y >= 0.0);
    let fz = select(light[8].xyz, light[7].xyz, nrm.z >= 0.0);
    let amb = fx * (nrm.x * nrm.x) + fy * (nrm.y * nrm.y) + fz * (nrm.z * nrm.z);
    var out: WaterVsOut;
    out.o0 = clip;
    out.o1 = vec4<f32>(amb, clip.z / clip.w);
    out.o2 = vec4<f32>(pt.t, 0.0);
    out.o3 = vec4<f32>(pt.b, grid.step);
    out.o4 = pt.w;
    out.o5 = vec4<f32>(0.5 * clip.w + 0.5 * clip.x, 0.5 * clip.w - 0.5 * clip.y, 0.1 * clip.w * clip.w / clip.z, clip.w);
    out.o6 = vec4<f32>(hz.lex, grid.uv.x);
    out.o7 = vec4<f32>(hz.lin, grid.uv.y);
    out.o8 = vec4<f32>(depth, depth * light[9].z + light[9].w, 0.0, 0.0);
    return out;
}

struct WaterZFullOut {
    o0: vec4<f32>,   // clip position
    o1: vec2<f32>,   // screen uv
    o2: vec4<f32>,   // world point
};

// PgWaterZFullVP2 / ZFullVP3 / ZFullVP5: the same displaced point, clip, screen uv and world point.
fn water_zfull(
    waves: array<vec4<f32>, 30>,
    n: u32,
    vp: array<vec4<f32>, 4>,
    grid: WaterGrid,
    hsp: vec4<f32>,
    wake: vec4<f32>,
    hmap: vec4<f32>,
) -> WaterZFullOut {
    let pt = water_point(waves, n, grid, hsp, wake, hmap);
    let clip = water_transform(vp, pt.w);
    var out: WaterZFullOut;
    out.o0 = clip;
    out.o1 = vec2<f32>((clip.x * 0.5 + 0.5) / clip.w, (clip.y * 0.5 + 0.5) / clip.w);
    out.o2 = pt.w;
    return out;
}
