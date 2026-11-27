// The per-vertex atmospheric scattering every lit world vertex shader of the game evaluates: two linear
// height-density layers integrated over the eye–vertex span, Rayleigh + Mie extinction (Lex) and in-scatter
// (Lin). PgMeshVP lines 51–94 (`shader3.bin` rec 415); the same instructions in PgTerrainMeshVP,
// PgLowResTerrainVP and PgSkyVP, and in the ShaderLevel-0 `_3l` records (`shader3Low.bin`). The pixel stage
// applies it last: `clamp(lit · lex + lin, 1e-5, 30000)`.
//
// This file declares no binding: a module that uses it is built from `haze.wgsl` followed by its own source,
// and binds a `FrameAtmosphere` at its own group and slot.

// The two per-frame constant blocks (`FUN_00465630`).
struct FrameAtmosphere {
    // atmosphereData: ScatteringConst (AtmosphereForce, 1/AtmosphereLimit, HazeForce, 1/HazeLimit),
    // ScatteringOneOverBeta1Plus2, ScatteringBeta1Plus2, ScatteringBetaDash1, ScatteringBetaDash2,
    // ScatteringHG (1 − g², 1 + g, 2g, 0), ScatteringTermMultiplier (extinction, in-scatter, 0, 0).
    atmosphere_data: array<vec4<f32>, 7>,
    // globalLightData: dirLightDir, dirLightColor, rimLightColor, ambientCube[6] (+X −X +Y −Y +Z −Z),
    // shadowFade, shadowSlices, worldShadowProj[4] (16 rows).
    global_light: array<vec4<f32>, 27>,
};

struct Haze {
    lex: vec3<f32>,
    lin: vec3<f32>,
};

// `p` the vertex and `cam` the eye in world space; `light_dir` = dirLightDir (the light's travel
// direction), `light_colour` = dirLightColor. Each line is the bytecode instruction it names.
fn haze(p: vec3<f32>, cam: vec3<f32>, a: array<vec4<f32>, 7>, light_dir: vec3<f32>, light_colour: vec3<f32>) -> Haze {
    let hmax = max(p.y, cam.y);                                   // max r0.x, r1.y, c21.y
    let hmin = min(p.y, cam.y);                                   // min r0.y, r1.y, c21.y
    var k = vec4<f32>(hmax, hmin, hmax, hmin) * a[0].yyww;        // mul r2, r0.xyxy, c10.yyw
    var span = hmax * a[0].yw - k.yw;                             // mad r0.xy, r0.x, c10.yw, -r2.yw
    k = min(k, vec4<f32>(1.0));                                   // min r2, r2, c29.x
    var r0 = vec4<f32>(span, k.xz - k.yw);                        // add r0.zw, -r2.yw, r2.xz
    let both = k.xz + k.yw;                                       // add r2.xy, r2.xz, r2.yw
    r0 = max(r0, vec4<f32>(a[0].y));                              // max r0, r0, c10.y
    let ratio = r0.zw * (vec2<f32>(1.0) / r0.xy);                 // rcp r2.zw; mul r0.xy, r0.zw, r2.zw
    let density = ratio * (both * -0.5 + 1.0) * a[0].xz;          // mad r0.zw; mul; mul r0.xy, c10.xz
    let d = density.y + density.x;                                // add r0.x, r0.y, r0.x
    let to_eye = cam - p;                                         // add r2.xyz, -r1, c21
    let inv_s = inverseSqrt(dot(to_eye, to_eye));                 // dp3; rsq r0.w
    let s = 1.0 / inv_s;                                          // rcp r2.w, r0.w
    let v = to_eye * inv_s;                                       // mul r2.xyz, r2, r0.w
    let fex = exp2(d * -a[2].xyz * s * 1.442695);                 // mul -c12; mul r2.w; mul c29.w; exp
    let lex = fex * (light_colour * a[6].x);                      // mul r4, c1, c16.x; mul o6, r3, r4
    let one_minus = vec3<f32>(1.0) - fex;                         // add r3.xyz, -r3, c29.x
    let c = min(dot(v, -light_dir), 0.0);                         // dp3 r0.w, r2, -c0; min r0.w, c29.y
    let den = a[5].z * c + a[5].y;                                // mad r2.x, c15.z, r0.w, c15.y
    let rayleigh = c * c + 1.0;                                   // mad r0.w, r0.w, r0.w, c29.x
    let mie = inverseSqrt(den) * (1.0 / den) * a[5].x;            // rsq; rcp; mul; mul c15.x
    let scatter = a[3].xyz * rayleigh + mie * a[4].xyz;           // mul r2.xyz, r2.x, c14; mad c13, r0.w, r2
    let lin = scatter * one_minus * a[1].xyz * (light_colour * a[6].y); // mul r3; mul c11; mul c1, c16.y
    return Haze(lex, lin);
}
