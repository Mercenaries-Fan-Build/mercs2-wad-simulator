//! Gate: the WGSL water vertex shaders of `src/water_vs.wgsl` (PgWaterVP2/3/5 and PgWaterZFullVP2/3/5), run on
//! the GPU and read back, against the shipped bytecode of `shaderVT.bin` records 3, 5, 7, 11, 12, 13 evaluated
//! by the notes' `sm3eval.py` (table `gate_data/water_vs/rows.tsv`, written by
//! [`vs_rows.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/water_surface/gates/vs_rows.py),
//! whose cases are the ones `vs_gate.py` holds the transcription to). A row: the constant blocks of one case
//! (Waves, globalLightData rows 0–9, atmosphereData, ViewProj, CamPos, zWorldToView, SubDivParams,
//! HeightScalingParams), the grid coordinate, the WakeMap and HeightMap fetches, then the outputs o0..o8 of the
//! three PgWaterVP records and o0..o2 of the three ZFull records.
//!
//! The GPU's `exp2`, `inverseSqrt`, division and fused `mad` differ from the bytecode's float32 steps, so the
//! gate is a bound per channel (`ABS + REL·|want|`, the bound the transcription gate uses) and the worst error
//! is printed. A device is required: without an adapter the test fails.

use wgpu::util::DeviceExt;

const VECS_IN: usize = 63;
const VECS_OUT: usize = 36;
const GROUPS: [u32; 3] = [2, 3, 5];

const ENTRY: &str = r#"
@group(0) @binding(0) var<storage, read> cases: array<vec4<f32>>;
@group(0) @binding(1) var<storage, read_write> out: array<vec4<f32>>;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    evaluate(id.x, false);
}
@compute @workgroup_size(64)
fn injected(@builtin(global_invocation_id) id: vec3<u32>) {
    evaluate(id.x, true);
}
fn evaluate(i: u32, inject: bool) {
    if (i >= arrayLength(&cases) / 63u) { return; }
    let b = 63u * i;
    var waves: array<vec4<f32>, 30>;
    for (var k = 0u; k < 30u; k = k + 1u) { waves[k] = cases[b + k]; }
    var light: array<vec4<f32>, 10>;
    for (var k = 0u; k < 10u; k = k + 1u) { light[k] = cases[b + 30u + k]; }
    var a: array<vec4<f32>, 7>;
    for (var k = 0u; k < 7u; k = k + 1u) { a[k] = cases[b + 40u + k]; }
    var vp: array<vec4<f32>, 4>;
    for (var k = 0u; k < 4u; k = k + 1u) { vp[k] = cases[b + 47u + k]; }
    let cam = cases[b + 51u];
    let zw = cases[b + 52u];
    var sub: array<vec4<f32>, 5>;
    for (var k = 0u; k < 5u; k = k + 1u) { sub[k] = cases[b + 53u + k]; }
    let hsp = cases[b + 58u];
    let uv = cases[b + 59u].xy;
    let wake = cases[b + 60u];
    let hmap = cases[b + 61u];
    for (var j = 0u; j < 3u; j = j + 1u) {
        var n = 2u;
        if (j == 1u) { n = 3u; }
        if (j == 2u) { n = 5u; }
        var grid = water_grid(sub, uv);
        if (inject) { grid.step = cases[b + 62u][j]; }
        let v = water_vp(waves, n, light, a, vp, cam, zw, grid, hsp, wake, hmap);
        let o = 36u * i + 9u * j;
        out[o] = v.o0; out[o + 1u] = v.o1; out[o + 2u] = v.o2; out[o + 3u] = v.o3; out[o + 4u] = v.o4;
        out[o + 5u] = v.o5; out[o + 6u] = v.o6; out[o + 7u] = v.o7; out[o + 8u] = v.o8;
        let z = water_zfull(waves, n, vp, grid, hsp, wake, hmap);
        let q = 36u * i + 27u + 3u * j;
        out[q] = z.o0; out[q + 1u] = vec4<f32>(z.o1, 0.0, 0.0); out[q + 2u] = z.o2;
    }
}
"#;

struct Row {
    input: Vec<f32>, // VECS_IN vec4s, the shader's `Case`
    want: Vec<f32>,  // VECS_OUT vec4s: vp2 vp3 vp5 (9 each), then z2 z3 z5 (3 each)
}

fn rows() -> Vec<Row> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/water_vs/rows.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut lines = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty());
    assert_eq!(
        lines.next(),
        Some("waves\tlight\tatmo\tvp\tcam\tzw\tsub\thsp\tuv\twake\thmap\tvp2\tvp3\tvp5\tz2\tz3\tz5"),
        "{}: header",
        path.display()
    );
    let words = |s: &str| -> Vec<f32> { s.split(' ').map(|w| f32::from_bits(u32::from_str_radix(w, 16).unwrap_or_else(|e| panic!("{w:?}: {e}")))).collect() };
    lines
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            assert_eq!(f.len(), 17, "{l}");
            let mut input = Vec::new();
            for (k, field) in f[..11].iter().enumerate() {
                let mut w = words(field);
                if k == 8 {
                    assert_eq!(w.len(), 2);
                    w.extend([0.0, 0.0]);
                }
                input.extend(w);
            }
            assert_eq!(input.len(), (VECS_IN - 1) * 4);
            let want: Vec<f32> = f[11..].iter().flat_map(|s| words(s)).collect();
            assert_eq!(want.len(), VECS_OUT * 4);
            // The bytecode's grid step of each record (o3.w), for the run that injects it.
            input.extend([want[3 * 4 + 3], want[12 * 4 + 3], want[21 * 4 + 3], 0.0]);
            Row { input, want }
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
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { label: Some("water vs gate"), ..Default::default() }))
        .unwrap_or_else(|e| panic!("no device: {e}"))
}

fn run(rows: &[Row], entry: &str) -> Vec<f32> {
    let (device, queue) = device();
    let source = format!("{}{}{}", include_str!("../src/haze.wgsl"), include_str!("../src/water_vs.wgsl"), ENTRY);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("water vs gate"), source: wgpu::ShaderSource::Wgsl(source.into()) });
    let input: Vec<f32> = rows.iter().flat_map(|r| r.input.iter().copied()).collect();
    let cases = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("cases"), contents: bytemuck::cast_slice(&input), usage: wgpu::BufferUsages::STORAGE });
    let size = (rows.len() * VECS_OUT * 16) as u64;
    let out = device.create_buffer(&wgpu::BufferDescriptor { label: Some("out"), size, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
    let read = device.create_buffer(&wgpu::BufferDescriptor { label: Some("read"), size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("water vs gate"),
        layout: None,
        module: &module,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    });
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("water vs gate"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: cases.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: out.as_entire_binding() },
        ],
    });
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("water vs gate") });
    {
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("water vs gate"), timestamp_writes: None });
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
    bytemuck::cast_slice(&view).to_vec()
}

const ABS: f32 = 2e-5;
const REL: f32 = 5e-5;

/// The output vec4s (index within a row's VECS_OUT) and how many leading components of each the bytecode
/// defines: VP o2 (tangent) and o8 (depth, fade) are partial, ZFull o1 is the screen uv.
fn width(vec: usize) -> usize {
    match vec {
        2 | 11 | 20 => 3,
        8 | 17 | 26 => 2,
        28 | 31 | 34 => 2,
        _ => 4,
    }
}

/// What float32 cannot reproduce between two evaluations of the same instructions (the GPU fuses a `mad` the
/// bytecode rounds twice, and its reciprocal and `exp2` are not IEEE), added to `ABS + REL·|want|` for the
/// outputs that are sums of large terms:
/// * the wave sums (tangent, binormal, and the height in `W.y`): the phase of each wave is a sum of terms near
///   1e3 and is reduced by `frc(phase / 2pi + 0.5)`, so it carries `EPS·(2|phase| + 2pi + 5|W·k| + |Displacement|)`
///   (the grid point `P` carries four ulps), and each radian moves the sums by at most `amp·(1 + |kx| + |kz|)`;
///   the height is further scaled by the amplitude modulation;
/// * the view depth `dot(W, zWorldToView)`: four ulps of the sum of its terms, and its shadow-fade ramp scaled
///   by `globalLightData[9].z`.
fn conditioning(r: &Row, v: usize, c: usize) -> f32 {
    let (j, in_vp) = if v < 27 { (v / 9, true) } else { ((v - 27) / 3, false) };
    let o = if in_vp { v % 9 } else { (v - 27) % 3 };
    let at = |vec: usize, k: usize| r.input[vec * 4 + k];
    let w = |out: usize, k: usize| r.want[((if in_vp { 9 * j } else { 27 + 3 * j }) + out) * 4 + k];
    let world = if in_vp { 4 } else { 2 };
    let (wx, wy, wz) = (w(world, 0), w(world, 1), w(world, 2));
    let wave_sums = || -> f32 {
        let mut q = 0f32;
        for g in 0..GROUPS[j] as usize {
            for l in 0..4 {
                let (kx, kz, amp, disp) = (at(6 * g, l), at(6 * g + 1, l), at(6 * g + 4, l).abs(), at(6 * g + 5, l));
                let phase = wz * kz + wx * kx - disp;
                let dphi = f32::EPSILON * (2.0 * phase.abs() + 6.3 + 5.0 * ((wx * kx).abs() + (wz * kz).abs()) + disp.abs());
                q += amp * (1.0 + kx.abs() + kz.abs()) * dphi;
            }
        }
        q
    };
    let modulation = ((at(60, 1) + at(61, 1)) * at(58, 2)).abs();
    match (in_vp, o, c) {
        (true, 2, _) | (true, 3, 0..=2) => wave_sums(),
        (true, 4, 1) | (false, 2, 1) => wave_sums() * (1.0 + modulation),
        (true, 8, 0 | 1) => {
            let terms = 4.0 * f32::EPSILON * ((wx * at(52, 0)).abs() + (wy * at(52, 1)).abs() + (wz * at(52, 2)).abs() + at(52, 3).abs());
            if c == 0 { terms } else { terms * at(30 + 9, 2).abs() }
        }
        _ => 0.0,
    }
}

fn check(rows: &[Row], got: &[f32], print: bool) -> (usize, f32) {
    let mut bad = 0;
    let mut worst = 0f32;
    for (i, r) in rows.iter().enumerate() {
        for v in 0..VECS_OUT {
            for c in 0..width(v) {
                let (g, w) = (got[(i * VECS_OUT + v) * 4 + c], r.want[v * 4 + c]);
                let bound = ABS + REL * w.abs() + conditioning(r, v, c);
                let err = (g - w).abs();
                if !(err <= bound) {
                    bad += 1;
                    if print {
                        println!("[water_vs] case {i} out {v} comp {c}: got {g:e} want {w:e} bound {bound:e}");
                    }
                }
                worst = worst.max(err / bound);
            }
        }
    }
    (bad, worst)
}

/// Units in the last place of the grid points' magnitude the grid step may differ by. The step is the length
/// of the difference of two grid points near 1e3 m, each the product of a homogeneous point and a
/// reciprocal; the GPU's reciprocal and a fused `mad` move each by about an ulp of the point.
const STEP_ULPS: f32 = 4.0;

/// The grid step the shader forms against the bytecode's (o3.w of each VP record), bound `STEP_ULPS` ulps of
/// the larger world x or z of the displaced point.
fn check_step(rows: &[Row], got: &[f32]) -> (usize, f32) {
    let mut bad = 0;
    let mut worst = 0f32;
    for (i, r) in rows.iter().enumerate() {
        for j in 0..3 {
            let o = 9 * j;
            let (g, w) = (got[(i * VECS_OUT + o + 3) * 4 + 3], r.want[(o + 3) * 4 + 3]);
            let mag = r.want[(o + 4) * 4].abs().max(r.want[(o + 4) * 4 + 2].abs());
            let bound = STEP_ULPS * f32::EPSILON * mag + REL * w.abs();
            let err = (g - w).abs();
            if !(err <= bound) {
                bad += 1;
                println!("[water_vs] case {i} record {j} step: got {g:e} want {w:e} bound {bound:e}");
            }
            worst = worst.max(err / bound);
        }
    }
    (bad, worst)
}

/// With the bytecode's grid step injected, every output of the six records is within the bound.
#[test]
fn the_wgsl_water_vertex_shaders_equal_the_shipped_bytecode() {
    let rows = rows();
    assert_eq!(rows.len(), 40);
    let (bad, worst) = check(&rows, &run(&rows, "injected"), true);
    println!("[water_vs] {} cases x 6 records, groups {GROUPS:?}, worst error {worst:.3} of its bound", rows.len());
    assert_eq!(bad, 0, "channels outside their bound (worst {worst:.3} of it)");
}

/// The shader's own grid step is within the ulp bound of the bytecode's.
#[test]
fn the_wgsl_grid_step_equals_the_shipped_bytecode() {
    let rows = rows();
    let (bad, worst) = check_step(&rows, &run(&rows, "main"));
    println!("[water_vs] grid step: 120 values, worst error {worst:.3} of its bound");
    assert_eq!(bad, 0, "steps outside their bound (worst {worst:.3} of it)");
}

/// Control: with OOWavelengthScale zero every wave group is at full strength, which the shipped shaders do
/// only where the grid step is small.
#[test]
fn a_shader_without_the_per_group_fade_misses_the_bytecode() {
    let mut rows = rows();
    for r in &mut rows {
        for g in 0..5 {
            for c in 0..4 {
                r.input[(6 * g + 3) * 4 + c] = 0.0;
            }
        }
    }
    let (bad, _) = check(&rows, &run(&rows, "injected"), false);
    println!("[water_vs] no fade: {bad} channels outside the bound");
    assert!(bad > 0, "dropping the fade reproduced every channel");
}
