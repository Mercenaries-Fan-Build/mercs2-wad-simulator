// The pixel stage's lighting as the shipped world shaders compute it (`shader3.bin` at ShaderLevel 1,
// `shader3Low.bin` at 0). This file declares no binding, so the gate test (`tests/n13_lighting.rs`) runs the
// same functions against the shaders' own bytecode. `gl` is `globalLightData` (`haze.wgsl`): row 0
// dirLightDir, 1 dirLightColor, 2 rimLightColor, 3..8 ambientCube, 9 shadowFade.
//
// What a cast shadow removes: the sun's diffuse light, and three quarters of its highlight. The ambient
// cube, the rim light and the subsurface light are never shadowed, and nothing floors the result.

// `sh`: the shadow map's answer `s` (1 lit, 0 shadowed) faded out with view depth by row 9 (the vertex
// stage's `depth·c9.z + c9.w`; `mov_sat`, `lrp`: PgDiffSpecNormFP_3 lines 106–107).
fn faded_shadow(s: f32, view_depth: f32, row9: vec4<f32>) -> f32 {
    return saturate(view_depth * row9.z + row9.w) * (s - 1.0) + 1.0;
}

// A `normalMap` texel in tangent space: x from alpha, y from green, and z = sqrt(|1 − x² − 2y|). The 2y is
// linear in the bytecode (`mad r1.y, r1.y, c0.z, r1.w` with c0.z = −4 on `g − 0.5`), not y².
fn normal_texel(t: vec4<f32>) -> vec3<f32> {
    let x = 2.0 * (t.a - 0.5);
    let y = 2.0 * (t.g - 0.5);
    return vec3<f32>(x, y, sqrt(abs((t.g - 0.5) * -4.0 + (1.0 - x * x))));
}

// The ambient cube's faces (+X −X +Y −Y +Z −Z) weighted by the squared normal: the vertex stage's
// ambient, and the ShaderLevel 1 normal-mapped shaders' (PgDiffSpecNormFP_3 lines 125–135).
fn ambient_squared(n: vec3<f32>, gl: array<vec4<f32>, 27>) -> vec3<f32> {
    let w = n * n;
    return select(gl[4].xyz, gl[3].xyz, n.x >= 0.0) * w.x
        + select(gl[6].xyz, gl[5].xyz, n.y >= 0.0) * w.y
        + select(gl[8].xyz, gl[7].xyz, n.z >= 0.0) * w.z;
}

// The ShaderLevel 0 normal-mapped shaders' ambient: the three faces' sum times 0.33333334 (c2.y).
fn ambient_third(n: vec3<f32>, gl: array<vec4<f32>, 27>) -> vec3<f32> {
    return (select(gl[4].xyz, gl[3].xyz, n.x >= 0.0)
        + select(gl[6].xyz, gl[5].xyz, n.y >= 0.0)
        + select(gl[8].xyz, gl[7].xyz, n.z >= 0.0)) * 0.33333334;
}

struct Surface {
    n: vec3<f32>,              // unit normal
    view: vec3<f32>,           // unit vector to the eye
    diffuse: vec3<f32>,        // diffuseMap
    specular: vec3<f32>,       // specularMap, 0 without one
    vertex_ambient: vec3<f32>, // ambient_squared of the vertex normal
    terms: vec4<f32>,          // LightTerms: normal map, rim, subsurface, vertex colour
    added_sun: vec3<f32>,      // the `_pl` / `_sl` lights' diffuse light (N·L included)
    added_spec: vec3<f32>,     // and their highlight
};

struct Lit {
    colour: vec3<f32>,
    specular: vec3<f32>, // the highlight alone: the output alpha reads its luminance
};

// Hermite 3t² − 2t³ of a value in 0..1 (`mad …, -2, 3`; `mul`).
fn smooth01(t: f32) -> f32 {
    return (t * -2.0 + 3.0) * (t * t);
}

// `materialData.subsurface` (c97): the light that wraps past the terminator, for a term `x` (N·L, or the
// rim): how much more `(x + w)/(1 + w)` gives than `x`.
fn wrapped(x: f32, inside: f32, w: f32) -> f32 {
    return smooth01(saturate((1.0 / (1.0 + w)) * (x + w))) - smooth01(inside);
}

// A world surface's lit colour before its vertex colour, emissive map and haze. `m` = materialData c93..c98
// (diffuse, specular, ambient, emissive, subsurface, constant0); `high` = ShaderLevel 1. The low shaders read
// no rim light. PgDiffSpecReflNormAmbOccRimFP and PgDiffSpecSSSNormAmbOccRimFP, `_3` and `_3l`.
fn lit_surface(s: Surface, gl: array<vec4<f32>, 27>, m: array<vec4<f32>, 6>, sh: f32, high: bool) -> Lit {
    let nl = dot(s.n, -gl[0].xyz);
    let facing = select(0.0, 1.0, nl > 0.0);
    var light = sh * gl[1].xyz * (nl * facing) + s.added_sun;
    let rim_edge = gl[2].w - dot(s.view, s.n);
    let rim = max(rim_edge, 0.0);
    var wrap = 0.0;
    if (s.terms.z > 0.5) {
        wrap = wrapped(nl, saturate(nl), m[4].w);
        light += max(wrap, 0.0) * m[4].xyz;
    }
    if (high && s.terms.y > 0.5) {
        light += rim * gl[2].xyz * (1.0 - nl);
        if (s.terms.z > 0.5) {
            light += max(wrapped(rim_edge, saturate(rim), m[4].w), 0.0) * m[4].xyz * (1.0 - wrap);
        }
    }
    var ambient = s.vertex_ambient;
    if (s.terms.x > 0.5) {
        if (high) { ambient = ambient_squared(s.n, gl); } else { ambient = ambient_third(s.n, gl); }
    }
    let half_way = normalize(s.view - gl[0].xyz);
    let nh = dot(half_way, s.n);
    var specular = s.added_spec;
    if (nh > 0.0 && nl > 0.0) {
        specular += pow(nh, m[5].z) * max(0.25, sh) * gl[1].xyz;
    }
    specular = specular * s.specular * m[1].xyz;
    let base = saturate(light) * m[0].xyz + ambient * m[2].xyz;
    return Lit(base * s.diffuse + specular, specular);
}
