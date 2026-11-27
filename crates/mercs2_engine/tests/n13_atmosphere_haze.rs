//! Gate B (haze): the WGSL `haze()` of `src/haze.wgsl`, run on the GPU and read back, against the shipped
//! vertex shaders' Lex and Lin evaluated from their bytecode (table `gate_data/n13_atmosphere/B_haze.tsv`,
//! written by
//! [`B_tables.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/atmosphere_lighting/gates/B_tables.py),
//! which first holds PgMeshVP and PgLowResTerrainVP of both stores, `_3` and `_3l`, to identical bits and
//! the transcription to the bytecode). A table row: P, the eye, atmosphereData's seven rows, globalLightData
//! rows 0–1, then Lex and Lin.
//!
//! The GPU's `exp2`, `inverseSqrt` and division are not IEEE-exact, and a `mad` may fuse, so the gate is
//! a bound per channel ([`check`]), and the worst error is printed. A device is
//! required: without an adapter the test fails, as the engine's other GPU tests do (`particles.rs`
//! `device()`).

use wgpu::util::DeviceExt;

const ENTRY: &str = r#"
struct Case { p: vec4<f32>, cam: vec4<f32>, a: array<vec4<f32>, 7>, light: array<vec4<f32>, 2> };
@group(0) @binding(0) var<storage, read> cases: array<Case>;
@group(0) @binding(1) var<storage, read_write> out: array<vec4<f32>>;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x;
    if (i >= arrayLength(&cases)) { return; }
    let c = cases[i];
    let h = haze(c.p.xyz, c.cam.xyz, c.a, c.light[0].xyz, c.light[1].xyz);
    out[2u * i] = vec4<f32>(h.lex, 0.0);
    out[2u * i + 1u] = vec4<f32>(h.lin, 0.0);
}
"#;

struct Row {
    input: Vec<f32>, // 4 + 4 + 28 + 8 floats, the shader's `Case`
    lex: [f32; 3],
    lin: [f32; 3],
}

fn rows() -> Vec<Row> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/n13_atmosphere/B_haze.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut lines = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty());
    assert_eq!(lines.next(), Some("p\tcam\tatmo\tlight\tlex\tlin"), "{}: header", path.display());
    let words = |s: &str| -> Vec<f32> { s.split(' ').map(|w| f32::from_bits(u32::from_str_radix(w, 16).unwrap_or_else(|e| panic!("{w:?}: {e}")))).collect() };
    lines
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            assert_eq!(f.len(), 6, "{l}");
            let (p, cam) = (words(f[0]), words(f[1]));
            let mut input = vec![p[0], p[1], p[2], 1.0, cam[0], cam[1], cam[2], 1.0];
            input.extend(words(f[2]));
            input.extend(words(f[3]));
            assert_eq!(input.len(), 44);
            let (lex, lin) = (words(f[4]), words(f[5]));
            Row { input, lex: [lex[0], lex[1], lex[2]], lin: [lin[0], lin[1], lin[2]] }
        })
        .collect()
}

fn device() -> (wgpu::Device, wgpu::Queue) {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .unwrap_or_else(|e| panic!("no adapter: {e}"));
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { label: Some("haze gate"), ..Default::default() }))
        .unwrap_or_else(|e| panic!("no device: {e}"))
}

fn run(rows: &[Row]) -> Vec<[f32; 4]> {
    let (device, queue) = device();
    let source = format!("{}{}", include_str!("../src/haze.wgsl"), ENTRY);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("haze gate"), source: wgpu::ShaderSource::Wgsl(source.into()) });
    let input: Vec<f32> = rows.iter().flat_map(|r| r.input.iter().copied()).collect();
    let cases = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("cases"), contents: bytemuck::cast_slice(&input), usage: wgpu::BufferUsages::STORAGE });
    let size = (rows.len() * 2 * 16) as u64;
    let out = device.create_buffer(&wgpu::BufferDescriptor { label: Some("out"), size, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
    let read = device.create_buffer(&wgpu::BufferDescriptor { label: Some("read"), size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("haze gate"),
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("haze gate"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: cases.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: out.as_entire_binding() },
        ],
    });
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("haze gate") });
    {
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("haze gate"), timestamp_writes: None });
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

const ABS: f32 = 1e-7;
const REL: f32 = 5e-5;
/// Ulps of Fex the GPU's `exp2` may differ by.
const FEX_ULPS: f32 = 8.0;

/// The channels outside the bound and the worst error relative to the bound. Lex is held to
/// `ABS + REL·|want|`. Lin carries `1 − Fex` formed in float32 (`add r3.xyz, -r3, c29.x`), so near the eye,
/// where Fex is close to 1, one ulp of Fex is `|Lin| / (1 − Fex) · 2⁻²³` of Lin; its bound adds
/// [`FEX_ULPS`] of those. Fex is the table's Lex over `dirLightColor · ExtinctionMultiplier`.
fn check(rows: &[Row], got: &[[f32; 4]], print: bool) -> (usize, f32) {
    let mut bad = 0;
    let mut worst = 0f32;
    for (i, r) in rows.iter().enumerate() {
        let (colour, ext) = (&r.input[8 + 28 + 4..8 + 28 + 7], r.input[8 + 24]);
        for c in 0..3 {
            let fex = r.lex[c] / (colour[c] * ext);
            let lin_ulp = r.lin[c].abs() / (1.0 - fex).max(f32::EPSILON) * f32::EPSILON;
            for (g, w, bound) in [
                (got[2 * i][c], r.lex[c], ABS + REL * r.lex[c].abs()),
                (got[2 * i + 1][c], r.lin[c], ABS + REL * r.lin[c].abs() + FEX_ULPS * lin_ulp),
            ] {
                let err = (g - w).abs();
                if !(err <= bound) {
                    bad += 1;
                    if print {
                        println!("[n13] case {i} channel {c}: got {g:e} want {w:e} bound {bound:e}");
                    }
                }
                worst = worst.max(err / bound);
            }
        }
    }
    (bad, worst)
}

#[test]
fn the_wgsl_haze_equals_the_shipped_vertex_shaders() {
    let rows = rows();
    assert_eq!(rows.len(), 400);
    let (bad, worst) = check(&rows, &run(&rows), true);
    println!("[n13] haze: 400 cases x 6 channels, worst error {worst:.3} of its bound");
    assert_eq!(bad, 0, "channels outside their bound (worst {worst:.3} of it)");
}

/// Control: the textbook Henyey-Greenstein denominator `1 + g² − 2g·cosψ` in place of the shipped
/// `(1 + g) + 2g·cosψ` (row 5 as uploaded) moves Lin outside the bound.
#[test]
fn a_textbook_phase_misses_the_shipped_in_scatter() {
    let mut rows = rows();
    for r in &mut rows {
        // ScatteringHG = (1 − g², 1 + g, 2g, 0) at input floats 8 + 20..24: put 1 + g² in y and −2g in z.
        let g = r.input[8 + 22] / 2.0;
        r.input[8 + 21] = 1.0 + g * g;
        r.input[8 + 22] = -2.0 * g;
    }
    let (bad, _) = check(&rows, &run(&rows), false);
    println!("[n13] textbook phase: {bad} of 2400 channels outside the bound");
    assert!(bad > 0, "the textbook phase reproduced every channel");
}
