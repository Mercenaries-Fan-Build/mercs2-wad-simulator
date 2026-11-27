// The sky pass: `PgSkyVP` (`shader3.bin` rec 483) and `PgSkyFP` (rec 481), drawn after the opaque colour
// pass (`FUN_0047F7C0`, phase 33). The dome (`FUN_0047CD40`, a unit sphere) is drawn at 16 m around the
// camera; each vertex evaluates the scene haze at the dome scaled by (20000, 10000, 20000) and passes its
// in-scatter on. The pixel stage cross-fades the scene, read from a copy of the colour target, into that
// in-scatter by linear depth, from 0.8 to 0.99 of the far plane.
// The module is `haze.wgsl` followed by this file.

struct Sky {
    view_proj: mat4x4<f32>, // the scene's (handedness flip included)
    cam: vec4<f32>,         // xyz = the eye. The dome's LocalToWorld translates by the camera matrix's
                            // `+0x30..+0x38` (`0x47F9F8`); that this is the eye is INFERRED
    scale: vec4<f32>,       // (20000, 10000, 20000, 1), `[0xB9C5D0]`, `[0xBEA9B0]`
    project: vec4<f32>,     // projectParams: (_33, _43, 0.8·far, 1/(0.99·far − 0.8·far))
};
@group(0) @binding(0) var<uniform> sky: Sky;
@group(0) @binding(1) var<uniform> frame: FrameAtmosphere;
@group(0) @binding(2) var depth_map: texture_depth_2d;
@group(0) @binding(3) var color_map: texture_2d<f32>;

struct VSOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) lin: vec3<f32>, // o2
};

@vertex
fn vs_main(@location(0) dome: vec3<f32>) -> VSOut {
    var out: VSOut;
    let p = sky.cam.xyz + dome * sky.scale.xyz;                                   // mul r0, r0, c18; dp4 c12..c14
    out.lin = haze(p, sky.cam.xyz, frame.atmosphere_data, frame.global_light[0].xyz, frame.global_light[1].xyz).lin;
    out.clip_pos = sky.view_proj * vec4<f32>(sky.cam.xyz + dome * 16.0, 1.0);    // mad r0, v0, c20 (16); dp4 c7..c10
    return out;
}

@fragment
fn fs_main(in: VSOut) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(in.clip_pos.xy);                                        // add c2.x, vPos; mul c0.zw
    let depth = textureLoad(depth_map, pixel, 0);                                 // texld r1, r0, s0
    let scene = textureLoad(color_map, pixel, 0).rgb;                             // texld r0, r0, s1
    let w = saturate((sky.project.y / (depth - sky.project.x) - sky.project.z) * sky.project.w);
    let lin = clamp(in.lin, vec3<f32>(0.00001), vec3<f32>(30000.0));             // max c2.y; min c2.z
    return vec4<f32>(w * (lin - scene) + scene, 1.0);                             // add; mad oC0
}
