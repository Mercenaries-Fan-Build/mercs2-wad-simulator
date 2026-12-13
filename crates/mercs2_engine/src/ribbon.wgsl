// A ribbon (`crate::ribbon`): `PgRibbonVP` = Pg3DVP, the world position through the view-projection, the uv and the colour
// passed on; `PgRibbonFP` = PgDiffuseFP_3, `texld r0, v1, s0; mul oC0, r0, v0`. Unlit, no haze.
@group(0) @binding(0) var<uniform> view_proj: mat4x4<f32>;
// The material's bind group as every model draw has it: binding 0 its diffuse texture, 2 the sampler.
@group(1) @binding(0) var t_diffuse: texture_2d<f32>;
@group(1) @binding(2) var s_linear: sampler;

struct Out {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) colour: vec4<f32>,
};

@vertex
fn vs_ribbon(@location(0) pos: vec3<f32>, @location(1) uv: vec2<f32>, @location(2) colour: vec4<f32>) -> Out {
    var out: Out;
    out.clip = view_proj * vec4<f32>(pos, 1.0);
    out.uv = uv;
    out.colour = colour;
    return out;
}

@fragment
fn fs_ribbon(in: Out) -> @location(0) vec4<f32> {
    return textureSample(t_diffuse, s_linear, in.uv) * in.colour;
}
