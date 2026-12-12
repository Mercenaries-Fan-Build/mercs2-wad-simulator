//! Gate B (lighting): `src/lighting.wgsl`, run on the GPU and read back, against oC0 of the shipped world
//! pixel shaders evaluated from their bytecode (table `gate_data/n13_atmosphere/B_light.tsv`, written by
//! [`B_light.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/atmosphere_lighting/gates/B_light.py)):
//! eight records of both stores, half of the cases in shadow.
//!
//! The GPU's `pow`, `inverseSqrt` and division are not IEEE-exact, so the gate is a bound per channel
//! ([`outside`]), and the worst error is printed. A device is required: without an adapter the test fails,
//! as the engine's other GPU tests do.

use wgpu::util::DeviceExt;

/// `BODY` is what the pixel stage does with the lighting functions (`shader.wgsl` `fs_main`).
const ENTRY: &str = r#"
struct Case {
    terms: vec4<f32>, misc: vec4<f32>, gl: array<vec4<f32>, 27>, m: array<vec4<f32>, 6>, p: vec4<f32>, cam: vec4<f32>,
    t: vec4<f32>, b: vec4<f32>, n: vec4<f32>, normal: vec4<f32>, diffuse: vec4<f32>, specular: vec4<f32>,
    ambient: vec4<f32>, colour: vec4<f32>,
};
@group(0) @binding(0) var<storage, read> cases: array<Case>;
@group(0) @binding(1) var<storage, read_write> out: array<vec4<f32>>;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= arrayLength(&cases)) { return; }
    let c = cases[id.x];
    var n = normalize(c.n.xyz);
    if (c.terms.x > 0.5) {
        let t = normal_texel(c.normal);
        n = normalize(t.x * c.t.xyz + t.y * c.b.xyz + t.z * c.n.xyz);
    }
    let view = normalize(c.cam.xyz - c.p.xyz);
    let albedo = c.diffuse.rgb * c.colour.rgb;
    BODY
    out[id.x] = vec4<f32>(clamp(col, vec3<f32>(0.00001), vec3<f32>(30000.0)), 0.0);
}
"#;

/// The port's lighting.
const PORT: &str = "
    let sh = faded_shadow(c.misc.y, c.misc.z, c.gl[9]);
    let s = lit_surface(
        Surface(n, view, albedo, c.specular.rgb, c.ambient.xyz, c.terms, vec3<f32>(0.0), vec3<f32>(0.0)),
        c.gl, c.m, sh, c.misc.x > 0.5,
    );
    var col = s.colour;
    if (c.terms.w > 0.5) { col += s.specular * (c.colour.rgb - 1.0); }
";

/// The control: the same lighting unshadowed, then scaled by the shadow with a floor of 0.35, ambient
/// included: what the pixel stage did before, and what turned a person's far side black.
const SHADOWED_AMBIENT: &str = "
    let sh = max(faded_shadow(c.misc.y, c.misc.z, c.gl[9]), 0.35);
    let s = lit_surface(
        Surface(n, view, albedo, c.specular.rgb, c.ambient.xyz, c.terms, vec3<f32>(0.0), vec3<f32>(0.0)),
        c.gl, c.m, 1.0, c.misc.x > 0.5,
    );
    var col = s.colour;
    if (c.terms.w > 0.5) { col += s.specular * (c.colour.rgb - 1.0); }
    col *= sh;
";

const CASE_FLOATS: usize = 45 * 4;

struct Row {
    shader: String,
    case: Vec<f32>,
    want: Vec<f32>,
}

impl Row {
    fn lit(&self) -> bool {
        self.case[5] > 0.5
    }
}

fn rows() -> Vec<Row> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/n13_atmosphere/B_light.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut lines = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty());
    assert_eq!(lines.next(), Some("shader\tcase\toc0"), "{}: header", path.display());
    let words = |s: &str| -> Vec<f32> { s.split(' ').map(|w| f32::from_bits(u32::from_str_radix(w, 16).unwrap_or_else(|e| panic!("{w:?}: {e}")))).collect() };
    lines
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            assert_eq!(f.len(), 3, "{l}");
            let row = Row { shader: f[0].to_string(), case: words(f[1]), want: words(f[2]) };
            assert_eq!((row.case.len(), row.want.len()), (CASE_FLOATS, 3), "{}", row.shader);
            row
        })
        .collect()
}

fn run(rows: &[Row], body: &str) -> Vec<[f32; 4]> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .unwrap_or_else(|e| panic!("no adapter: {e}"));
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { label: Some("lighting gate"), ..Default::default() }))
        .unwrap_or_else(|e| panic!("no device: {e}"));
    let source = format!("{}{}", include_str!("../src/lighting.wgsl"), ENTRY.replace("BODY", body));
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("lighting gate"), source: wgpu::ShaderSource::Wgsl(source.into()) });
    let input: Vec<f32> = rows.iter().flat_map(|r| r.case.iter().copied()).collect();
    let cases = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("cases"), contents: bytemuck::cast_slice(&input), usage: wgpu::BufferUsages::STORAGE });
    let size = (rows.len() * 16) as u64;
    let out = device.create_buffer(&wgpu::BufferDescriptor { label: Some("out"), size, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
    let read = device.create_buffer(&wgpu::BufferDescriptor { label: Some("read"), size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("lighting gate"),
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("lighting gate"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: cases.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: out.as_entire_binding() },
        ],
    });
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("lighting gate") });
    {
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("lighting gate"), timestamp_writes: None });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.dispatch_workgroups((rows.len() as u32).div_ceil(64), 1, 1);
    }
    enc.copy_buffer_to_buffer(&out, 0, &read, 0, size);
    queue.submit([enc.finish()]);
    let slice = read.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.unwrap_or_else(|e| panic!("map: {e}")));
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap_or_else(|e| panic!("poll: {e}"));
    let view = slice.get_mapped_range().unwrap_or_else(|e| panic!("mapped range: {e}"));
    let data: Vec<f32> = bytemuck::cast_slice(&view).to_vec();
    data.chunks(4).map(|c| [c[0], c[1], c[2], c[3]]).collect()
}

/// A channel's bound: `ABS + REL · |want|`. The highlight raises a float32 N·H to a power of up to 60, which
/// multiplies its relative error by that power.
const ABS: f32 = 1e-5;
const REL: f32 = 1e-4;

/// The rows with a channel outside its bound, and the worst error relative to the bound.
fn outside<'a>(rows: &'a [Row], got: &[[f32; 4]]) -> (Vec<&'a Row>, f32) {
    let mut worst = 0f32;
    let bad = rows
        .iter()
        .zip(got)
        .filter(|(r, g)| {
            let err = (0..3).map(|c| (g[c] - r.want[c]).abs() / (ABS + REL * r.want[c].abs())).fold(0f32, |a, e| if e <= a { a } else { e });
            worst = if err <= worst { worst } else { err };
            !(err <= 1.0)
        })
        .map(|(r, _)| r)
        .collect();
    (bad, worst)
}

#[test]
fn the_wgsl_lighting_equals_the_shipped_pixel_shaders() {
    let rows = rows();
    assert_eq!(rows.len(), 800);
    let (bad, worst) = outside(&rows, &run(&rows, PORT));
    println!("[n13] lighting: {} cases, worst error {worst:.3} of its bound", rows.len());
    let names: Vec<&str> = bad.iter().map(|r| r.shader.as_str()).collect();
    assert!(bad.is_empty(), "{} cases outside their bound (worst {worst:.3} of it): {names:?}", bad.len());
}

/// Control: shadowing the ambient light misses the shipped shaders on every case in full shadow, and on no
/// case in the light.
#[test]
fn a_shadowed_ambient_misses_the_shipped_shaders() {
    let rows = rows();
    let (bad, _) = outside(&rows, &run(&rows, SHADOWED_AMBIENT));
    println!("[n13] shadowed ambient: {} of {} cases outside their bound", bad.len(), rows.len());
    assert!(bad.iter().all(|r| !r.lit()), "a lit case missed");
    let near = |r: &&Row| !r.lit() && r.case[6] < 300.0;
    assert_eq!(bad.iter().copied().filter(|r| near(&r)).count(), rows.iter().filter(|r| near(r)).count(), "cases in full shadow");
}
