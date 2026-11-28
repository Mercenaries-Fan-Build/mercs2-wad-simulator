// Shader: textured + tangent-space normal mapping + Blinn-Phong specular + a sun/ambient
// term + a forward array of up to 32 dynamic point lights (radius/distance attenuated).
// Game space is left-handed, +Y up (docs/coordinate_systems.md); MVP built LH.
// The module is `haze.wgsl` followed by this file: `FrameAtmosphere` and `haze()` come from there.

struct Camera {
    mvp: mat4x4<f32>,             // model -> clip (fit * view * proj folded)
    model: mat4x4<f32>,          // model -> WORLD (for world-space position + normals; lights live here)
    cam_pos: vec4<f32>,          // xyz = camera world position; w = ambient fill
    sun: vec4<f32>,              // x = 1 when the scene has an atmosphere (the game), 0 for a tool's
                                 // preview, which draws unhazed; w = sun intensity
    overlay: vec4<f32>,           // x = model alpha (1 = opaque); yzw = the alphas of the object's
                                  // three instance-alpha records (shared, finer rung, coarser rung)
};
@group(0) @binding(0) var<uniform> cam: Camera;

@group(1) @binding(0) var t_diffuse:  texture_2d<f32>;
@group(1) @binding(1) var t_normal:   texture_2d<f32>;
@group(1) @binding(2) var s_linear:   sampler;
@group(1) @binding(3) var t_specular: texture_2d<f32>; // MTRL slot 1 (`_sm`); black = matte
// The material (`render::material_params`): alpha.x = the alpha a pixel must exceed (retail ALPHAREF
// 77/255, ALPHAFUNC GREATER), or -1 when the material is not alpha-tested; alpha.y = a blended
// material's output alpha (`OutputAlpha::code`: 0 c98.w, 1 diffuse.a·c98.w, 2 that ·COLOR0.a, 3 and 4
// those maxed with the specular luminance), or -1 for an opaque draw; alpha.z = what binding 3
// (material slot 1) is: 0 nothing, 1 the specular mask, 2 the emissive map. data = materialData
// c93..c98 (diffuse, specular, ambient, emissive, subsurface, constant0), uploaded raw. alpha.w = 1 on
// a terrain ground draw, whose constants are in `ground` (`render::ground_params`).
struct MaterialParams {
    alpha: vec4<f32>,
    data: array<vec4<f32>, 6>,
    ground: array<vec4<f32>, 11>,
};
@group(1) @binding(4) var<uniform> material: MaterialParams;
// A terrain ground draw's further stages. With binding 0 = GlobalMap, 1 = Layer1Map_Diff and 3 =
// Layer2Map_Diff: binding 5 = Layer3Map_Diff, 6 = Layer4Map_Diff, 7 = DetailMap.
@group(1) @binding(5) var t_layer3: texture_2d<f32>;
@group(1) @binding(6) var t_layer4: texture_2d<f32>;
@group(1) @binding(7) var t_detail: texture_2d<f32>;

// Skinning palette: Skin[b] = InvBind[b]·Pose[b], row-vector, uploaded row-major so WGSL's
// column-major read yields the transpose — i.e. `bones[b] * v` computes the row-vector product
// `v · Skin[b]`. At bind pose every entry is identity (the LBS gate).
@group(2) @binding(0) var<storage, read> bones: array<mat4x4<f32>>;

// group 3: the per-frame dynamic light set. `count.x` = number of active lights (<= 32); the rest of
// the array is ignored. Positions/radii are in WORLD space, matching `cam.model` and `cam.cam_pos`.
struct GpuLight {
    pos_radius: vec4<f32>,       // xyz = world pos, w = radius
    color_intensity: vec4<f32>,  // rgb = color, w = intensity
};
struct Lights {
    count: vec4<u32>,            // x = active point-light count; y = the draw's light class (0 base, 1 `_pl`,
                                 // 2 `_sl`, 3 both; `scene::draw_light_class`); z = DAT_00dfc345, the ShaderLevel gate
    items: array<GpuLight, 32>,
};
@group(3) @binding(0) var<uniform> lights: Lights;

// 4-cascade directional shadow ATLAS (1024×4096 = four stacked 1024² tiles), folded into group 3 so
// the shader stays within wgpu's 4-GROUP limit. A depth-only render of the scene from the key light,
// per cascade, PCF-sampled to cast real cast-shadows (faithful to FUN_00755d90 + the 4× RenderShadow
// emit; shadow_code_map.md §1/§4).
@group(3) @binding(1) var shadow_map: texture_depth_2d;
@group(3) @binding(2) var shadow_cmp: sampler_comparison;
// 4 cascade light view-projs (LH look_at_lh * orthographic_lh, NO cam X-flip) + a params vec4
// (x = shadow-strength floor, z = cascade count, w = configured 0/1).
struct ShadowParams {
    cascades: array<mat4x4<f32>, 4>,
    params: vec4<f32>,
};
@group(3) @binding(3) var<uniform> shadowp: ShadowParams;

// Per-pixel SPOT light set (`_sl` / `_pl_sl` class). Evaluated only when the ShaderLevel gate admits
// spots (level >= 2). pos_range: xyz pos, w range. dir_cos: xyz cone axis, w = cos(outer half-angle).
// params: x = cos(inner half-angle).
struct SpotLight {
    pos_range: vec4<f32>,
    color_intensity: vec4<f32>,
    dir_cos: vec4<f32>,
    params: vec4<f32>,
};
struct Spots {
    count: vec4<u32>,           // x = active spot count
    items: array<SpotLight, 16>,
};
@group(3) @binding(4) var<uniform> spots: Spots;

// The frame's atmosphereData and globalLightData (`FUN_00465630`), built from the live atmosphere.
@group(3) @binding(5) var<uniform> frame: FrameAtmosphere;

// The vertex stage's haze at a world point, from the frame's blocks (globalLightData rows 0 and 1).
fn vertex_haze(wpos: vec3<f32>) -> Haze {
    return haze(wpos, cam.cam_pos.xyz, frame.atmosphere_data, frame.global_light[0].xyz, frame.global_light[1].xyz);
}

// The sun's light vector in the pixel stage: −dirLightDir, globalLightData row 0 negated (row 0 is
// −(L+0x20), so this is the derive's sun direction). PgDiffSpecNormFP `dp3 r1.x, r2, -c9` (line 121) and
// its half vector `mad r1.xzw, r1, r2.w, -c9` (line 140); PgBillboardTreeFP `dp3 r0.w, r1, -c9` (line 48).
fn sun_vector() -> vec3<f32> {
    return -frame.global_light[0].xyz;
}

// The ambient light a normal-mapped shader reads from globalLightData's ambientCube (c12..c17, `+X −X +Y −Y
// +Z −Z`), before the material's c95 and the diffuse map. Each axis takes the face its normal component
// points at (`cmp_pp r.xyz, n.x, c12, c13`). The high shaders weight the three faces by the squared normal
// (`mul r3.xyz, n, n`; PgDiffSpecNormFP_3 lines 125-135); the `shader3Low.bin` ones sum them and scale by
// 1/3, the same for every normal (PgDiffSpecNormFP_3l lines 28-47, `c2.y`). A scene without an atmosphere (a
// tool's preview) has no cube: the fill scalar.
fn ambient_light(n: vec3<f32>) -> vec3<f32> {
    if (cam.sun.x < 0.5) { return vec3<f32>(cam.cam_pos.w); }
    let ax = select(frame.global_light[4].xyz, frame.global_light[3].xyz, n.x >= 0.0);
    let ay = select(frame.global_light[6].xyz, frame.global_light[5].xyz, n.y >= 0.0);
    let az = select(frame.global_light[8].xyz, frame.global_light[7].xyz, n.z >= 0.0);
    if (lights.count.z == 0u) { return (ax + ay + az) * 0.33333334; }
    let w = n * n;
    return ax * w.x + ay * w.y + az * w.z;
}

// The pixel stage's last step in every lit world shader: `clamp(col · Lex + Lin, 1e-5, 30000)`. A blended
// material draws with no in-scatter: the draw re-uploads ScatteringTermMultiplier with y = 0 when the
// material's blend bits (`+0xA0 & 0x0E`) are set (`0x8558D6`–`0x855947`); the port's blended materials are
// those with an output alpha (`material.alpha.y >= 0`).
fn apply_haze(col: vec3<f32>, lex: vec3<f32>, lin: vec3<f32>) -> vec3<f32> {
    if (cam.sun.x < 0.5) { return col; }
    var scattered = lin;
    if (material.alpha.y >= 0.0) { scattered = vec3<f32>(0.0); }
    return clamp(col * lex + scattered, vec3<f32>(0.00001), vec3<f32>(30000.0));
}

// 3×3 PCF sample of ONE atlas tile (cascade `c`). `uv_tile` is the fragment's [0,1] UV within the
// tile; the atlas stacks 4 tiles vertically, so tile `c` maps to atlas-v in [c*0.25, (c+1)*0.25].
// PCF texel steps: 1/1024 in u, 1/4096 in v (a whole atlas is 1024×4096). No derivatives → valid under
// early-out control flow.
fn sample_cascade(uv_tile: vec2<f32>, c: i32, ref_depth: f32) -> f32 {
    let base_v = f32(c) * 0.25;
    let tx = 1.0 / 1024.0;
    let ty = 1.0 / 4096.0;
    var sum = 0.0;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let auv = vec2<f32>(uv_tile.x + f32(x) * tx, base_v + uv_tile.y * 0.25 + f32(y) * ty);
            sum += textureSampleCompareLevel(shadow_map, shadow_cmp, auv, ref_depth);
        }
    }
    return sum / 9.0;
}

// ShaderLevel 0's shadow (`shader3Low.bin`, e.g. PgDiffFP_3l lines 44-46): ONE `texldp` of the cascade's
// depth, unfiltered, then `cmp (z - depth)`: the fragment is shadowed when z - depth >= 0. The high
// shaders take nine taps weighted by the fractional texel (PgDiffFP_3 lines 57-99).
fn shadow_tap(uv_tile: vec2<f32>, c: i32, ref_depth: f32) -> f32 {
    let size = vec2<i32>(textureDimensions(shadow_map));
    let at = vec2<f32>(uv_tile.x, f32(c) * 0.25 + uv_tile.y * 0.25) * vec2<f32>(size);
    let texel = clamp(vec2<i32>(floor(at)), vec2<i32>(0), size - vec2<i32>(1));
    let stored = textureLoad(shadow_map, texel, 0);
    return select(1.0, 0.0, ref_depth - stored >= 0.0);
}

// 4-cascade PCF shadow factor for a WORLD-space fragment: 1 = fully lit, 0 = fully shadowed. Picks the
// SMALLEST (tightest) cascade whose light-clip box contains the fragment (crisp near, wide far), then
// PCF-samples that cascade's atlas tile. Fragments outside every cascade read as lit (a blob fallback
// grounds those casters instead — see scene.rs record_blob).
fn shadow_factor(wpos: vec3<f32>) -> f32 {
    let bias = 0.0015; // constant depth bias vs acne (pairs with the pipeline slope bias)
    for (var c = 0; c < 4; c = c + 1) {
        let lc = shadowp.cascades[c] * vec4<f32>(wpos, 1.0);
        if (lc.w <= 0.0) { continue; }
        let ndc = lc.xyz / lc.w;
        // orthographic_lh maps z to [0,1] (wgpu depth range), so ndc.z is the compare ref directly.
        let uv = ndc.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5, 0.5);
        if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || ndc.z > 1.0 || ndc.z < 0.0) {
            continue; // not in this cascade — try the next (wider) one
        }
        if (lights.count.z == 0u) { return shadow_tap(uv, c, ndc.z - bias); }
        return sample_cascade(uv, c, ndc.z - bias);
    }
    return 1.0; // outside all cascades -> treat as lit
}

struct VSOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) n: vec3<f32>,       // WORLD-space normal
    @location(2) t: vec3<f32>,       // WORLD-space tangent
    @location(3) b: vec3<f32>,       // WORLD-space bitangent
    @location(4) view_depth: f32,    // clip.w = view-space depth (LH perspective proj)
    @location(5) color: vec4<f32>,   // vertex color (albedo modulation; markers category-tint), alpha
    @location(6) wpos: vec3<f32>,    // WORLD-space fragment position (point-light attenuation)
    @location(7) @interpolate(flat) record: u32, // which of overlay.yzw scales the output alpha
    @location(8) lex: vec3<f32>,     // the vertex haze's extinction (PgMeshVP o6)
    @location(9) lin: vec3<f32>,     // and in-scatter (o7)
};

@vertex
fn vs_main(
    @builtin(instance_index) record: u32, // a model draw names its row's record by its instance
    @location(0) pos: vec3<f32>,
    @location(1) color: vec4<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) normal: vec3<f32>,
    @location(4) tangent: vec4<f32>,
    @location(5) joints: vec4<u32>,   // BLENDINDICES (global bone indices)
    @location(6) weights: vec4<f32>,  // BLENDWEIGHT (Unorm8x4 -> 0..1)
) -> VSOut {
    return model_vertex(record, pos, color, uv, normal, tangent, joints, weights, 1.0);
}

// A TINY stand-in's `ObjectIDScaleArray` (`c0..c199` in retail): its registry record's slot states,
// four to a register. A record holds at most 255 slots (its N is a u8), so 64 registers.
struct TinySlots {
    regs: array<vec4<f32>, 64>,
};
@group(2) @binding(1) var<uniform> tiny_slots: TinySlots;

// `trunc` as `PgMeshTinyVP` builds it from `frc`: `floor(x) + (x < 0 && frac(x) > 0)`.
fn tiny_trunc(x: f32) -> f32 {
    let fr = x - floor(x);
    let fl = x - fr;
    return select(0.0, 1.0, x < -x) * select(0.0, 1.0, -fr < fr) + fl;
}

// What `PgMeshTinyVP` / `_Ruin` (shader3.bin records 391/392) read for a vertex whose `POSITION.w` is
// `w`: register trunc(w/4), component trunc(frac(w/4)·4); component 0 reads .x, the others
// lrp(|c−1|, lrp(|c−2|, .w, .z), .y) — component 3 reads 2·.w − .y. D3D9 lrp is t·(a − b) + b.
// `crate::render_state::tiny_vertex_value` is the same arithmetic, gated against the captures.
fn tiny_value(w: f32) -> f32 {
    let i = tiny_trunc(0.25 * w);
    let sign = select(-4.0, 4.0, 4.0 * w >= -4.0 * w);
    let q = (1.0 / sign) * w;
    let c = tiny_trunc(sign * (q - floor(q)));
    let r = tiny_slots.regs[u32(round(i))];
    if (c != 0.0) {
        let inner = abs(c - 2.0) * (r.w - r.z) + r.z;
        return abs(c - 1.0) * (inner - r.y) + r.y;
    }
    return r.x;
}

// 1 when the vertex is kept: its value less the shader's constant (1 intact, 3 ruin; `def c228`) is 0
// (`sge -|v|, |v|`). A dropped vertex has its world position multiplied by 0.
fn tiny_keep(w: f32, shown: f32) -> f32 {
    let v = tiny_value(w) - shown;
    return select(0.0, 1.0, -abs(v) >= abs(v));
}

// `PgMeshTinyVP`: the intact sub-object of a stand-in keeps the vertices of slots in state 1.
@vertex
fn vs_tiny(
    @location(0) pos: vec3<f32>,
    @location(1) color: vec4<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) normal: vec3<f32>,
    @location(4) tangent: vec4<f32>,
    @location(5) joints: vec4<u32>,
    @location(6) weights: vec4<f32>,
    @location(11) slot: f32,          // POSITION.w: the vertex's slot in the container's TINY list
) -> VSOut {
    return model_vertex(0u, pos, color, uv, normal, tangent, joints, weights, tiny_keep(slot, 1.0));
}

// `PgMeshTinyVP_Ruin`: the ruin sub-object keeps the vertices of slots in state 3.
@vertex
fn vs_tiny_ruin(
    @location(0) pos: vec3<f32>,
    @location(1) color: vec4<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) normal: vec3<f32>,
    @location(4) tangent: vec4<f32>,
    @location(5) joints: vec4<u32>,
    @location(6) weights: vec4<f32>,
    @location(11) slot: f32,
) -> VSOut {
    return model_vertex(0u, pos, color, uv, normal, tangent, joints, weights, tiny_keep(slot, 3.0));
}

// A model vertex: skinned in model space, then its homogeneous position scaled by `keep` (1 for every
// model; a TINY stand-in's 0 or 1, as `PgMeshTinyVP` scales the world vector).
fn model_vertex(
    record: u32,
    pos: vec3<f32>,
    color: vec4<f32>,
    uv: vec2<f32>,
    normal: vec3<f32>,
    tangent: vec4<f32>,
    joints: vec4<u32>,
    weights: vec4<f32>,
    keep: f32,
) -> VSOut {
    var out: VSOut;

    // Linear blend skinning in model space. cam.mvp already folds in the fit (centre/scale),
    // view and projection, so skinned positions go straight to clip space.
    var wsum = weights.x + weights.y + weights.z + weights.w;
    if (wsum <= 0.0) { wsum = 1.0; }
    // `var` (not `let`): WGSL only permits dynamic indexing of arrays in the function address space.
    var js = array<u32, 4>(joints.x, joints.y, joints.z, joints.w);
    var ws = array<f32, 4>(weights.x, weights.y, weights.z, weights.w);
    var skinned = vec4<f32>(0.0);
    var nrm = vec3<f32>(0.0);
    var tng = vec3<f32>(0.0);
    for (var k = 0; k < 4; k = k + 1) {
        let w = ws[k] / wsum;
        if (w <= 0.0) { continue; }
        let m = bones[js[k]];
        let m3 = mat3x3<f32>(m[0].xyz, m[1].xyz, m[2].xyz);
        skinned += w * (m * vec4<f32>(pos, 1.0));
        nrm += w * (m3 * normal);
        tng += w * (m3 * tangent.xyz);
    }

    let local = keep * vec4<f32>(skinned.xyz, 1.0);
    out.clip_pos = cam.mvp * local;
    out.view_depth = out.clip_pos.w;
    out.record = record;
    out.color = color;
    out.uv = uv;
    // World-space TBN: rotate the model-space skinned basis by the model->world upper 3x3 so the
    // point lights (world space) shade correctly. In the streaming/world path `cam.model` is the
    // entity Transform (fit = identity), so this is true game-world space.
    let mw = mat3x3<f32>(cam.model[0].xyz, cam.model[1].xyz, cam.model[2].xyz);
    out.n = mw * nrm;
    out.t = mw * tng;
    out.b = cross(out.n, out.t) * tangent.w; // bitangent, handedness from tangent.w
    out.wpos = (cam.model * local).xyz;
    let h = vertex_haze(out.wpos);
    out.lex = h.lex;
    out.lin = h.lin;
    return out;
}

// Ground cover, `PgScrub*VP`. Retail repeats a tuft 16 times in one buffer and picks each copy's matrix
// out of `BoneMatrixArray` by `TEXCOORD.z`; here each instance brings its own. `shear` is 0 except for a
// `*_ShearVertically` shader, which stands the tuft straight up from its base on a slope: a point moves
// by `shear` times its height along the instance's up axis. Normals keep the instance's own rows. The
// fade is a pixel's view depth (`material.ground[0]`). Wind is not applied.
@vertex
fn vs_scrub(
    @location(0) pos: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) normal: vec3<f32>,
    @location(4) tangent: vec4<f32>,
    @location(7) r0: vec4<f32>,
    @location(8) r1: vec4<f32>,
    @location(9) r2: vec4<f32>,
    @location(10) shear: vec4<f32>,
) -> VSOut {
    var out: VSOut;
    let rows = mat3x3<f32>(r0.xyz, r1.xyz, r2.xyz); // Rows as columns: `v * rows` is the matrix times v.
    let offset = pos * rows;
    let up = normalize(vec3<f32>(r0.y, r1.y, r2.y));
    let local = offset + vec3<f32>(r0.w, r1.w, r2.w) + shear.xyz * dot(up, offset);

    out.clip_pos = cam.mvp * vec4<f32>(local, 1.0);
    out.view_depth = out.clip_pos.w;
    out.record = 0u; // ground cover's instances are tufts; it has no records
    out.color = vec4<f32>(1.0);
    out.uv = uv;
    let mw = mat3x3<f32>(cam.model[0].xyz, cam.model[1].xyz, cam.model[2].xyz);
    out.n = mw * (normal * rows);
    out.t = mw * (tangent.xyz * rows);
    out.b = cross(out.n, out.t) * tangent.w;
    out.wpos = (cam.model * vec4<f32>(local, 1.0)).xyz;
    let h = vertex_haze(out.wpos);
    out.lex = h.lex;
    out.lin = h.lin;
    return out;
}

struct BillboardOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uvs: vec4<f32>,      // the two atlas tiles' coordinates
    @location(1) tile_a: vec4<f32>,   // the first tile's facing, and in w the blend to the second
    @location(2) tile_b: vec3<f32>,   // the second tile's facing
    @location(3) view_depth: f32,
    @location(4) wpos: vec3<f32>,
    @location(5) @interpolate(flat) fade: f32, // the tree's far fade, one value per tree
    @location(6) lex: vec3<f32>,
    @location(7) lin: vec3<f32>,
};

// Which way a tile of a billboard atlas faces, for a tile `at` of the way round the tree.
fn tile_facing(at: f32, yaw: f32) -> vec3<f32> {
    let angle = fract(fract(at + yaw) + 0.5) * 6.2831855 - 3.1415927;
    return vec3<f32>(sin(angle), 0.0, cos(angle));
}

// A far tree, `PgBillboardTreeVP`. Each quad of the species turns about +Y to face the camera. The view
// angle round the tree, less the tree's yaw, falls between two of the atlas's tiles, read left to right
// and top to bottom. Corner offsets are `pos`, the atlas's tiles across and down are `color`, and `uv`
// is a corner's place in a tile.
@vertex
fn vs_billboard(
    @location(0) pos: vec3<f32>,
    @location(1) atlas: vec4<f32>,
    @location(2) uv: vec2<f32>,
    @location(7) tree: vec4<f32>,
) -> BillboardOut {
    var out: BillboardOut;
    let to_camera = cam.cam_pos.xyz - tree.xyz;
    let round = fract(atan2(to_camera.x, to_camera.z) * 0.15915494 - tree.w);
    let tiles = atlas.x * atlas.y;
    let tile = floor(round * tiles);
    out.tile_a = vec4<f32>(tile_facing(tile / tiles, tree.w), round * tiles - tile);
    out.tile_b = tile_facing(fract((tile + 1.0) / tiles), tree.w);
    let scale = vec2<f32>(1.0 / atlas.x, 1.0 / atlas.y);
    let next = (tile + 1.0) % tiles;
    let cell_a = vec2<f32>(tile % atlas.x, floor(tile / atlas.x));
    let cell_b = vec2<f32>(next % atlas.x, floor(next / atlas.x));
    out.uvs = vec4<f32>(cell_a * scale + uv, cell_b * scale + uv);

    let view = normalize(-to_camera);
    let across = normalize(vec3<f32>(view.z, 0.0, -view.x));
    out.wpos = tree.xyz + across * pos.x + vec3<f32>(0.0, pos.y, 0.0);
    out.clip_pos = cam.mvp * vec4<f32>(out.wpos, 1.0);
    out.view_depth = out.clip_pos.w;
    // `PgBillboardTreeVP_3`: o4.w = saturate((dot(c1, v0) + c1.w) · 0.004) on the tree's base point,
    // c1 the live far plane (the billboard camera's `overlay`, `projection::billboard_far_plane`).
    out.fade = saturate((dot(cam.overlay.xyz, tree.xyz) + cam.overlay.w) * 0.004);
    // `PgBillboardTreeVP_3` lines 112–155: the same haze block as PgMeshVP, by listing.
    let h = vertex_haze(out.wpos);
    out.lex = h.lex;
    out.lin = h.lin;
    return out;
}

// A normal-map texel in the world, for a tile facing `facing`: `PgBillboardTreeFP` rotates x and z about
// +Y with the tile.
fn tile_normal(texel: vec3<f32>, facing: vec3<f32>) -> vec3<f32> {
    let n = texel * 2.0 - 1.0;
    return vec3<f32>(n.x * facing.z + n.z * facing.x, n.y, n.z * facing.z - n.x * facing.x);
}

// `PgBillboardTreeFP`: the two tiles blended, lit like every other draw, gone by the far plane: the
// alpha is tex.a × the vertex stage's far fade (`oC0.w = tex.a × v3.w`).
@fragment
fn fs_billboard(in: BillboardOut) -> @location(0) vec4<f32> {
    let blend = in.tile_a.w;
    let tex = mix(textureSample(t_diffuse, s_linear, in.uvs.xy), textureSample(t_diffuse, s_linear, in.uvs.zw), blend);
    let fade = in.fade;
    if (material.alpha.x >= 0.0 && !(tex.a * fade > material.alpha.x)) { discard; }
    let N = normalize(mix(
        tile_normal(textureSample(t_normal, s_linear, in.uvs.xy).rgb, in.tile_a.xyz),
        tile_normal(textureSample(t_normal, s_linear, in.uvs.zw).rgb, in.tile_b),
        blend,
    ));
    let sun_i = cam.sun.w;
    let sun_dir = sun_vector();
    var shadow = 1.0;
    if (sun_i > 0.0) {
        shadow = max(shadow_factor(in.wpos), shadowp.params.x);
    }
    let rgb = (tex.rgb * material.data[2].rgb * ambient_light(N)
        + tex.rgb * material.data[0].rgb * sun_i * max(dot(N, sun_dir), 0.0)) * shadow;
    return vec4<f32>(apply_haze(rgb, in.lex, in.lin), tex.a * fade);
}

@fragment
fn fs_main(in: VSOut) -> @location(0) vec4<f32> {
    var albedo: vec3<f32>;
    var N: vec3<f32>;
    var spec_mask: vec3<f32>;
    var emissive = vec3<f32>(0.0);
    var diffuse_a = 1.0;
    let spec_power = 48.0; // fixed Blinn-Phong gloss exponent (per-material gloss is a later refinement)
    // Ground cover's `COLOR0.w`: `dp4_sat(world, AlphaVec)`, a plane on view depth. It joins the alpha
    // the test and the blend read.
    var fade = 1.0;
    let scrub = material.alpha.w > 1.5;
    // The row's instance-alpha record scales materialData row 5's w (`c98.w`, `0x855BD0`–`0x855F45`),
    // which the alpha test and the output alpha read.
    var records = array<f32, 3>(cam.overlay.y, cam.overlay.z, cam.overlay.w);
    let record_alpha = records[in.record];
    let c98w = material.data[5].w * record_alpha;
    if (scrub) { fade = saturate((material.ground[0].x - in.view_depth) * material.ground[0].y); }

    // Terrain ground, `PgTerrainMeshVP*D` + `PgTerrainMeshFP*D`. The vertex COLOR is the layers' weights,
    // R to A for layers 1 to 4, and a layer a shader does not declare binds black. Near the camera the
    // layers share what the weights claim and the global map takes the rest; with distance everything
    // fades into the global map. The shared detail map is a signed term, neutral at 0.5, and is gone
    // past its own much nearer range. Matte, on the geometric normal: the shaders have no specular and
    // no normal map.
    if (material.alpha.w > 0.5 && !scrub) {
        let g = material.ground;
        let p = vec4<f32>(in.wpos, 1.0);
        let d = distance(in.wpos, cam.cam_pos.xyz);
        let global_uv = 0.5 + (in.wpos.xz - g[8].xy) * g[8].zw;
        let sum = in.color.x + in.color.y + in.color.z + in.color.w;
        let global_w = saturate(max((d - g[9].x) * g[9].y, 1.0 - sum));
        let k = saturate((1.0 - global_w) / (sum + 0.00001));
        let detail_fade = saturate(1.0 - (d - g[9].z) * g[9].w) * g[10].y;
        let detail = textureSample(t_detail, s_linear, in.wpos.xz * g[10].x).rgb;
        albedo = textureSample(t_diffuse, s_linear, global_uv).rgb * global_w
            + 2.0 * (detail - 0.5) * detail_fade
            + textureSample(t_normal, s_linear, vec2<f32>(dot(g[0], p), dot(g[1], p))).rgb * k * in.color.x
            + textureSample(t_specular, s_linear, vec2<f32>(dot(g[2], p), dot(g[3], p))).rgb * k * in.color.y
            + textureSample(t_layer3, s_linear, vec2<f32>(dot(g[4], p), dot(g[5], p))).rgb * k * in.color.z
            + textureSample(t_layer4, s_linear, vec2<f32>(dot(g[6], p), dot(g[7], p))).rgb * k * in.color.w;
        albedo = max(albedo, vec3<f32>(0.0));
        N = normalize(in.n);
        spec_mask = vec3<f32>(0.0);
    } else {
        // Vertex color modulates the sampled albedo. Textured geometry (player/props) authors
        // color = (1,1,1) so this is a no-op there; the untextured placement markers use it (white
        // fallback texture) to category-tint via vertex color.
        let tex = textureSample(t_diffuse, s_linear, in.uv);
        // Alpha-tested cutout, only for a material whose flags carry the alpha-test bit (foliage,
        // railings, fences, window/arch openings): a pixel survives when diffuse.a × c98.w exceeds the
        // reference. Every other material ignores its diffuse alpha here.
        if (material.alpha.x >= 0.0 && !(tex.a * c98w * fade > material.alpha.x)) { discard; }
        diffuse_a = tex.a;
        albedo = tex.rgb * in.color.rgb;

        // Normal maps are DXT5nm/swizzled: X in ALPHA (DXT5's 8-bit alpha), Y in GREEN, Z reconstructed.
        let nsamp = textureSample(t_normal, s_linear, in.uv);
        let nx = nsamp.a * 2.0 - 1.0;
        let ny = nsamp.g * 2.0 - 1.0;
        let nz = sqrt(max(1.0 - nx * nx - ny * ny, 0.0));
        let n_tan = vec3<f32>(nx, ny, nz);
        if (scrub && dot(in.t, in.t) == 0.0) {
            N = normalize(in.n); // Ground cover with no TANGENT has no normal map.
        } else {
            let tbn = mat3x3<f32>(normalize(in.t), normalize(in.b), normalize(in.n));
            N = normalize(tbn * n_tan);
        }

        // Material slot 1: the specular mask (`specularMap`), or the emissive map (`emissiveMap`, the
        // `PgDiffEmis*` shaders, which have no specular term): `PgDiffEmisFP` adds
        // `emissiveMap.rgb × c96.rgb` after the lit diffuse, untouched by shadow or N·L.
        let slot1 = textureSample(t_specular, s_linear, in.uv).rgb;
        if (material.alpha.z > 1.5) {
            emissive = slot1 * material.data[3].rgb;
            spec_mask = vec3<f32>(0.0);
        } else if (material.alpha.z > 0.5) {
            spec_mask = slot1;
        } else {
            spec_mask = vec3<f32>(0.0);
        }
    }

    // View vector (world space) for Blinn-Phong.
    let V = normalize(cam.cam_pos.xyz - in.wpos);

    // The sun's light vector (`sun_vector`) + ambient fill — the sun term. Every retail pixel
    // shader applies dirLightColor unconditionally; a vertex COLOR scales the result (`*AmbOcc*`) or the
    // ambient, and never stands in for the sun. Dynamic point lights (below) add to it.
    let sun_dir = sun_vector();
    // Sun intensity (`sun.w`) and ambient (`cam_pos.w`) are SCENE-controlled: the exterior sets a
    // bright sun; the INTERIOR sets sun = 0 (no sun indoors) and a higher ambient fill, so the room is
    // lit only by baked vertex colour + the interior point lights, not a phantom outdoor sun.
    let sun_i = cam.sun.w;
    let ambient = cam.cam_pos.w;
    let sun_ndl = max(dot(N, sun_dir), 0.0);
    // Split lighting into an unshadowed FLOOR (ambient) and the shadowable DIRECT term, so the shadow map
    // darkens only direct light — shadowed areas keep the floor and never go pure black.
    // The retail pixel shaders scale the direct light by materialData c93 (`diffuse`) and the ambient by
    // c95 (`ambient`) before multiplying by the diffuse texture: 1 on ordinary materials, 0 on the
    // bullet trail's, whose only light is its emissive term.
    let kd = albedo * material.data[0].rgb;
    // Ground and terrain take their ambient in the vertex stage (PgTerrainMeshFP_3l `v1`), not modelled:
    // they keep the fill scalar.
    var ambient_rgb = vec3<f32>(ambient);
    if (material.alpha.w <= 0.5 && !scrub) { ambient_rgb = ambient_light(N); }
    let ambient_floor = albedo * material.data[2].rgb * ambient_rgb;
    var direct = kd * (sun_i * sun_ndl);
    // The direct specular light on its own as well: the `*Spec*` shaders' output alpha is its luminance
    // when that exceeds the diffuse alpha.
    var spec_light = vec3<f32>(0.0);
    if (sun_ndl > 0.0 && sun_i > 0.0) {
        let sun_h = normalize(sun_dir + V);
        spec_light += spec_mask * pow(max(dot(N, sun_h), 0.0), spec_power);
    }

    // Per-pixel dynamic lights, by the draw's light class (the pixel shader's index, `0x855630`): count.y = 0
    // base (none) / 1 `_pl` (point) / 2 `_sl` (spot) / 3 `_pl_sl` (both), 0 while the ShaderLevel gate
    // `DAT_00dfc345` is 0. We realize the four compiled permutations as a runtime branch on the class
    // (same visible result; one pipeline).
    // NOTE: the exact per-pixel falloff/cone math is VMX128 in the exe and does not decode from the PPC
    // dump — the Blinn-Phong + windowed falloff + smoothstep cone below are a faithful reconstruction.
    // CONFIRM-LIVE: break the `_pl`/`_sl` fragment shaders in x32dbg to recover the exact attenuation
    // curve, cone falloff, and specular model.
    let light_class = lights.count.y;
    let do_point = (light_class & 1u) != 0u; // `_pl` / `_pl_sl`
    let do_spot  = (light_class & 2u) != 0u; // `_sl` / `_pl_sl`

    // `_pl` — dynamic POINT lights: the nearest N (uploaded per frame). Smooth radius falloff +
    // Blinn-Phong. These add to the shadowable direct term (a caster occluding the key light darkens
    // them too).
    if (do_point) {
        let count = min(lights.count.x, 32u);
        for (var i = 0u; i < count; i = i + 1u) {
            let lp = lights.items[i].pos_radius.xyz;
            let lr = max(lights.items[i].pos_radius.w, 1e-3);
            let lcol = lights.items[i].color_intensity.rgb;
            let linten = lights.items[i].color_intensity.w;
            let d = lp - in.wpos;
            let dist = length(d);
            if (dist >= lr) { continue; }
            let Ld = d / max(dist, 1e-4);
            // Windowed inverse-square-ish falloff: (1 - (dist/lr)^2)^2, cheap and edge-clean.
            let x = dist / lr;
            let atten = (1.0 - x * x);
            let att = atten * atten;
            let ndl = max(dot(N, Ld), 0.0);
            direct += kd * lcol * (linten * ndl * att);
            if (ndl > 0.0) {
                let H = normalize(Ld + V);
                let ndh = max(dot(N, H), 0.0);
                spec_light += spec_mask * lcol * (linten * att * pow(ndh, spec_power));
            }
        }
    }

    // `_sl` — dynamic SPOT lights: point falloff × a smooth cone gate between the inner/outer half-angle
    // cosines. CONFIRM-LIVE: the exact cone attenuation curve is VMX128-only in the exe.
    if (do_spot) {
        let scount = min(spots.count.x, 16u);
        for (var i = 0u; i < scount; i = i + 1u) {
            let sp = spots.items[i].pos_range.xyz;
            let sr = max(spots.items[i].pos_range.w, 1e-3);
            let scol = spots.items[i].color_intensity.rgb;
            let sinten = spots.items[i].color_intensity.w;
            let axis = spots.items[i].dir_cos.xyz;    // cone axis (spot points along this)
            let cos_outer = spots.items[i].dir_cos.w;
            let cos_inner = spots.items[i].params.x;
            let d = sp - in.wpos;
            let dist = length(d);
            if (dist >= sr) { continue; }
            let Ld = d / max(dist, 1e-4);
            // Cone gate: cos of the angle between the light->fragment dir and the spot axis. `-Ld` is
            // the light-to-fragment direction; compare against the axis it points along.
            let cang = dot(-Ld, normalize(axis));
            let cone = smoothstep(cos_outer, cos_inner, cang);
            if (cone <= 0.0) { continue; }
            let x = dist / sr;
            let atten = (1.0 - x * x);
            let att = atten * atten * cone;
            let ndl = max(dot(N, Ld), 0.0);
            direct += kd * scol * (sinten * ndl * att);
            if (ndl > 0.0) {
                let H = normalize(Ld + V);
                let ndh = max(dot(N, H), 0.0);
                spec_light += spec_mask * scol * (sinten * att * pow(ndh, spec_power));
            }
        }
    }

    // Directional shadow — ONLY when there is a sun (sun_i > 0). Indoors the sun is off, so there is no
    // directional light and therefore NO directional shadow (a shadow with no sun reads as a phantom
    // noon sun). Outdoors the 4-cascade atlas (dynamic casters only) darkens the result, clamped to a
    // floor (shadowp.params.x, default 0.35) so shadowed areas darken rather than blacken.
    var shadow = 1.0;
    if (sun_i > 0.0) {
        shadow = max(shadow_factor(in.wpos), shadowp.params.x);
    }
    let lit = (ambient_floor + direct + spec_light) * shadow + emissive;
    let rgb = apply_haze(lit, in.lex, in.lin);
    // A blended material's output alpha, as its retail pixel shader writes oC0.w (`OutputAlpha`).
    // An opaque material's pixel shader output alpha is not modelled: 1, scaled by the record.
    var alpha = record_alpha;
    if (material.alpha.y >= 0.0) {
        let code = u32(material.alpha.y + 0.5);
        alpha = c98w;
        if (code >= 1u) { alpha = alpha * diffuse_a; }
        if (code == 2u || code == 4u) { alpha = alpha * in.color.a * fade; }
        if (code >= 3u) {
            alpha = clamp(max(alpha, dot(spec_light * shadow, vec3<f32>(0.299, 0.587, 0.114))), 0.0, 1.0);
        }
    }
    return vec4<f32>(rgb, alpha * cam.overlay.x);
}
