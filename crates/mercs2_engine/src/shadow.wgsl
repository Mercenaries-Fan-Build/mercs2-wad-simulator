// Depth-only directional shadow pass. Renders the scene geometry from the key light's point of view
// into a Depth32Float shadow map; the main shader (shader.wgsl) PCF-samples it to cast real shadows.
//
// The skinning here MUST match vs_main's linear-blend skinning byte-for-byte — any divergence would
// make the character's shadow a distorted bind-pose blob. Only the final projection differs: instead
// of the camera MVP we project the world position with the light view-proj. No fragment stage — depth
// is the only output.

// Reuse the camera uniform (group 0) purely for `model` (model -> WORLD). Binding 0 is already
// VERTEX-visible in camera_bgl (vs_main reads cam.mvp there), so no layout change is needed.
struct Camera {
    mvp: mat4x4<f32>,
    model: mat4x4<f32>,
    cam_pos: vec4<f32>,
    fog_color_density: vec4<f32>,
    fog_misc: vec4<f32>,
};
@group(0) @binding(0) var<uniform> cam: Camera;

// Group 1: the light view-proj for this frame (its own small bind group; the shadow pass needs no
// textures, so group 1 is free here — unlike the color pass where group 1 is the material).
struct ShadowVp { mat: mat4x4<f32> };
@group(1) @binding(0) var<uniform> light: ShadowVp;

// Group 2: the per-entity bone palette (same storage buffer the color pass skins with).
@group(2) @binding(0) var<storage, read> bones: array<mat4x4<f32>>;

@vertex
fn vs_shadow(
    @location(0) pos: vec3<f32>,
    @location(1) color: vec4<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) normal: vec3<f32>,
    @location(4) tangent: vec4<f32>,
    @location(5) joints: vec4<u32>,   // BLENDINDICES
    @location(6) weights: vec4<f32>,  // BLENDWEIGHT
) -> @builtin(position) vec4<f32> {
    return shadow_vertex(pos, joints, weights, 1.0);
}

// A TINY stand-in's slot states (shader.wgsl's `TinySlots`, the same buffer).
struct TinySlots {
    regs: array<vec4<f32>, 64>,
};
@group(2) @binding(1) var<uniform> tiny_slots: TinySlots;

// shader.wgsl's `tiny_trunc` / `tiny_value` / `tiny_keep`: `PgMeshTinyShadowVP` and its `_Ruin`
// (shader3.bin records 388/390) read the slot exactly as the colour VPs do and scale the world vector
// by the same keep.
fn tiny_trunc(x: f32) -> f32 {
    let fr = x - floor(x);
    let fl = x - fr;
    return select(0.0, 1.0, x < -x) * select(0.0, 1.0, -fr < fr) + fl;
}

fn tiny_keep(w: f32, shown: f32) -> f32 {
    let i = tiny_trunc(0.25 * w);
    let sign = select(-4.0, 4.0, 4.0 * w >= -4.0 * w);
    let q = (1.0 / sign) * w;
    let c = tiny_trunc(sign * (q - floor(q)));
    let r = tiny_slots.regs[u32(round(i))];
    var value = r.x;
    if (c != 0.0) {
        let inner = abs(c - 2.0) * (r.w - r.z) + r.z;
        value = abs(c - 1.0) * (inner - r.y) + r.y;
    }
    let v = value - shown;
    return select(0.0, 1.0, -abs(v) >= abs(v));
}

// `PgMeshTinyShadowVP`: the intact sub-object casts the slots in state 1.
@vertex
fn vs_shadow_tiny(
    @location(0) pos: vec3<f32>,
    @location(5) joints: vec4<u32>,
    @location(6) weights: vec4<f32>,
    @location(11) slot: f32,
) -> @builtin(position) vec4<f32> {
    return shadow_vertex(pos, joints, weights, tiny_keep(slot, 1.0));
}

// `PgMeshTinyShadowVP_Ruin`: the ruin sub-object casts the slots in state 3.
@vertex
fn vs_shadow_tiny_ruin(
    @location(0) pos: vec3<f32>,
    @location(5) joints: vec4<u32>,
    @location(6) weights: vec4<f32>,
    @location(11) slot: f32,
) -> @builtin(position) vec4<f32> {
    return shadow_vertex(pos, joints, weights, tiny_keep(slot, 3.0));
}

// A shadow-pass vertex: skinned in model space, its homogeneous world position scaled by `keep` (1 for
// every model; a TINY stand-in's 0 or 1).
fn shadow_vertex(pos: vec3<f32>, joints: vec4<u32>, weights: vec4<f32>, keep: f32) -> vec4<f32> {
    // Linear blend skinning in model space — VERBATIM from vs_main (position only; the shadow map
    // needs no normals/tangents/uv).
    var wsum = weights.x + weights.y + weights.z + weights.w;
    if (wsum <= 0.0) { wsum = 1.0; }
    var js = array<u32, 4>(joints.x, joints.y, joints.z, joints.w);
    var ws = array<f32, 4>(weights.x, weights.y, weights.z, weights.w);
    var skinned = vec4<f32>(0.0);
    for (var k = 0; k < 4; k = k + 1) {
        let w = ws[k] / wsum;
        if (w <= 0.0) { continue; }
        let m = bones[js[k]];
        skinned += w * (m * vec4<f32>(pos, 1.0));
    }
    // model -> WORLD (fit is folded into cam.model upstream), then WORLD -> light clip space.
    let world = cam.model * (keep * vec4<f32>(skinned.xyz, 1.0));
    var out = light.mat * world;
    // `DEPTHBIAS` 0x35800001 on all four cascades (`[0xDFDDF0]`, set at `0x756368`).
    out.z += 9.536744e-7 * out.w;
    return out;
}
