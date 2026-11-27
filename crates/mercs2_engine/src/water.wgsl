// The water surface draw. The module is `haze.wgsl`, `water_vs.wgsl`, then this file.
//
// Vertex stage: PgWaterVP2 / VP3 / VP5 (`water_vs.wgsl`) on the projected grid: each vertex is (u, v) of the
// 128 x 128 lattice, its world point comes from SubDivParams, and WakeMap / HeightMap are the point fetches
// `texldl (u, v, 0, 1)` of HeightSurf and HeightSurf2. The sampler states of the two vertex samplers (257,
// 258) are the device defaults, WRAP and POINT without mips (the game never names those slots).
//
// Fragment stage: STAND-IN until part 4 (PgWaterFP): a flat translucent tint of `Uni`, not the exe's pixel shader.

struct Uni {
    cam_pos: vec4<f32>,     // xyz = camera world pos
    shallow: vec4<f32>,     // rgb = shallow water tint, a = base alpha
    deep: vec4<f32>,        // rgb = deep water tint, a = fresnel alpha boost
    fog: vec4<f32>,         // rgb = fog color, a = fog density
    params: vec4<f32>,      // x = fog start (m), y = time (s), z/w unused
};

// The vertex shaders' constants of one frame.
struct Frame {
    waves: array<vec4<f32>, 30>,    // c0, the Waves block
    sub_div: array<vec4<f32>, 5>,   // c53, SubDivParams
    hsp: vec4<f32>,                 // c58, HeightScalingParams
    view_proj: array<vec4<f32>, 4>, // rows of ViewProj (the D3D constant rows)
    cam: vec4<f32>,                 // CamPos
    z_world_to_view: vec4<f32>,     // zWorldToView
    groups: vec4<u32>,              // x = wave groups (2, 3, 5 for WaterDetail 0, 1, 2)
};

@group(0) @binding(0) var<uniform> U: Uni;
@group(0) @binding(1) var<uniform> F: Frame;
@group(0) @binding(2) var<uniform> A: FrameAtmosphere;
@group(0) @binding(3) var height_surf: texture_2d<f32>;
@group(0) @binding(4) var height_surf2: texture_2d<f32>;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
};

// `texldl` at (u, v) of a 128 x 128 map with address mode WRAP and point filtering.
fn surf_fetch(t: texture_2d<f32>, uv: vec2<f32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(t));
    let texel = vec2<i32>(floor(uv * vec2<f32>(size))) & (size - vec2<i32>(1));
    return textureLoad(t, texel, 0);
}

@vertex
fn vs_water(@location(0) uv: vec2<f32>) -> VsOut {
    var light: array<vec4<f32>, 10>;
    for (var k = 0u; k < 10u; k = k + 1u) {
        light[k] = A.global_light[k];
    }
    let grid = water_grid(F.sub_div, uv);
    let v = water_vp(
        F.waves, F.groups.x, light, A.atmosphere_data, F.view_proj, F.cam, F.z_world_to_view,
        grid, F.hsp, surf_fetch(height_surf, uv), surf_fetch(height_surf2, uv),
    );
    var o: VsOut;
    o.clip = v.o0;
    o.world = v.o4.xyz;
    return o;
}

@fragment
fn fs_water(in: VsOut) -> @location(0) vec4<f32> {
    let to_cam = U.cam_pos.xyz - in.world;
    let dist = length(to_cam);
    let view_dir = to_cam / max(dist, 1e-3);

    // Fresnel: grazing angles (view near-parallel to the flat +Y surface) read the deep/reflective
    // tint and go more opaque; looking straight down is more transparent and shallow-tinted.
    let ndotv = clamp(view_dir.y, 0.0, 1.0);
    let fresnel = pow(1.0 - ndotv, 4.0);

    // Tone modulation by two summed sinusoids of the surface point and time.
    let t = U.params.y;
    let wave = 0.13 * sin(in.world.x * 0.15 + t * 1.3) + 0.07 * sin(in.world.z * 0.31 - t * 1.1);
    let ripple = 0.5 + 0.5 * (wave / 0.20);

    var color = mix(U.shallow.rgb, U.deep.rgb, fresnel);
    color = color * (0.85 + 0.15 * ripple);
    var alpha = clamp(U.shallow.a + U.deep.a * fresnel, 0.0, 0.95);

    // Distance fog to match the scene (exp2), so the far water dissolves into the horizon like the
    // terrain does. fog.a = density, params.x = start distance.
    let fog_d = max(dist - U.params.x, 0.0) * U.fog.a;
    let fog_amount = 1.0 - exp2(-fog_d * fog_d);
    color = mix(color, U.fog.rgb, clamp(fog_amount, 0.0, 1.0));

    return vec4<f32>(color, alpha);
}
