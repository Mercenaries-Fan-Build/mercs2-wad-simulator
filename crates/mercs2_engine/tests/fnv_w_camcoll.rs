//! The exe's own bytes for the base camera items of `camera.rs` that job `w_camcoll` ported (`tests/fn_vectors/<va>.vec`,
//! from `mercs2_probe fn-vectors`; the runs go through MSVCR80's `floor`, `asin` and `atan2` as the game ran them, so a
//! spec carries `libraries: [msvcr80.dll, ntdll.dll]` and the dump on the command line). The private items are tested
//! in `fn_vectors_w_camcoll` at the end of their files.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        v
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    pub fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    fn quiet(bits: u32) -> u32 {
        if bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// Whether the exe's float `exe` and the port's `port` are the same under the two narrow NaN allowances of
    /// `handoff/parity/lanes/BRIEF_LANE.md`: on a row with a signalling-NaN float input only, the top mantissa bit of a NaN is set on
    /// both sides (the harness keeps a signalling NaN's bits through `fld`, a real x87 quiets it at the load, and the port
    /// follows the processor); and an invalid operation's default NaN is `0xFFC00000` on an x86 processor and `0x7FC00000` on the
    /// arm64 machine the tests run on, so that exact pair compares equal. Every other float compares bit for bit.
    pub fn same_float(exe: u32, port: u32, snan_row: bool) -> bool {
        let (exe, port) = if snan_row { (quiet(exe), quiet(port)) } else { (exe, port) };
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    /// The words of a captured block.
    pub fn words(block: &[u8]) -> Vec<u32> {
        block.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect()
    }

    /// Whether any input block of the row holds a signalling NaN word (the float inputs are the only words the specs
    /// fill, apart from stamps the function does not read as floats).
    pub fn snan_row(c: &Case, blocks: &[usize], floats: &[usize]) -> bool {
        blocks.iter().any(|&b| words(&c.inputs[b]).into_iter().any(is_snan)) || floats.iter().any(|&i| is_snan(c.input_u32(i)))
    }

    /// One recorded call of a stub: its name, and for each declared argument its word and the bytes behind it (empty for a
    /// plain word).
    pub struct Call {
        pub stub: String,
        pub args: Vec<(u32, Vec<u8>)>,
    }

    /// Decode a `calls` output (`u32 count`, per call `u32 stub index, u32 return address`, per argument `u32 word` and, for a
    /// `bytes: N` argument, the N bytes) with the stubs the vectors header declares (`# stub: <i> <name> at=.. args=a:word,b:N`).
    pub fn calls(v: &Vectors, blob: &[u8]) -> Vec<Call> {
        let decls: Vec<(String, Vec<usize>)> = v
            .header
            .iter()
            .filter(|(k, _)| k == "stub")
            .map(|(_, val)| {
                let parts: Vec<&str> = val.split_whitespace().collect();
                let args = parts[3].strip_prefix("args=").expect("args=").split(',').map(|a| a.rsplit(':').next().and_then(|n| n.parse().ok()).unwrap_or(0)).collect();
                (parts[1].to_string(), args)
            })
            .collect();
        let word = |at: usize| u32::from_le_bytes([blob[at], blob[at + 1], blob[at + 2], blob[at + 3]]);
        let (count, mut at) = (word(0) as usize, 4);
        assert!(count <= (blob.len() - 4) / 8, "{count} calls in a blob of {} bytes", blob.len());
        let mut out = Vec::new();
        for _ in 0..count {
            let (index, _ret) = (word(at) as usize, word(at + 4));
            at += 8;
            let (name, args) = &decls[index];
            let mut recorded = Vec::new();
            for &n in args {
                let w = word(at);
                at += 4;
                let bytes = blob[at..at + n].to_vec();
                at += n;
                recorded.push((w, bytes));
            }
            out.push(Call { stub: name.clone(), args: recorded });
        }
        assert_eq!(at, blob.len(), "the calls blob is fully read");
        out
    }

    /// Compare the exe's block with the port's word by word, returning the first differences.
    pub fn block_diff(exe: &[u8], port: &[u8], snan: bool) -> Vec<String> {
        let (e, p) = (words(exe), words(port));
        assert_eq!(e.len(), p.len(), "the blocks are the same size");
        (0..e.len()).filter(|&i| !same_float(e[i], p[i], snan)).map(|i| format!("+{:#x}: exe {:08x} port {:08x}", 4 * i, e[i], p[i])).take(6).collect()
    }
}

use mercs2_engine::camera::{base_camera_tail, camera_velocity, followed_anchor, BaseCamera, BaseCameraCalls, CameraState, CameraVelocity};
use support::{block_diff, calls, load, snan_row, words};

/// The runtime's 1/(2π), `[0x17D40B8]`, as the spec poked it (`camera::INV_TAU_CAPTURED`).
const INV_TAU: f32 = f32::from_bits(0x3E22_F983);

fn state_of(block: &[u8]) -> CameraState {
    let w = words(block);
    let f = |i: usize| f32::from_bits(w[i]);
    CameraState { position: [f(0), f(1), f(2)], stamp: w[3], rotation: [f(4), f(5), f(6), f(7)] }
}

/// Records the slots `base_camera_tail` calls, with the `dt` each gets and the previous pose at the shake pass.
#[derive(Default)]
struct Recorder {
    calls: Vec<(&'static str, u32)>,
    shake_record: Vec<u8>,
}

impl BaseCameraCalls for Recorder {
    fn collision(&mut self, _camera: &mut BaseCamera, dt: f32) {
        self.calls.push(("collision", dt.to_bits()));
    }
    fn water(&mut self, _camera: &mut BaseCamera, dt: f32) {
        self.calls.push(("water", dt.to_bits()));
    }
    fn glide(&mut self, _camera: &mut BaseCamera, dt: f32) {
        self.calls.push(("glide", dt.to_bits()));
    }
    fn shake(&mut self, camera: &mut BaseCamera, dt: f32) {
        self.calls.push(("shake", dt.to_bits()));
        let p = &camera.previous;
        let words = [p.position[0].to_bits(), p.position[1].to_bits(), p.position[2].to_bits(), p.stamp, p.rotation[0].to_bits(), p.rotation[1].to_bits(), p.rotation[2].to_bits(), p.rotation[3].to_bits()];
        self.shake_record = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    }
}

fn write_state(block: &mut [u8], at: usize, s: &CameraState) {
    let words = [s.position[0].to_bits(), s.position[1].to_bits(), s.position[2].to_bits(), s.stamp, s.rotation[0].to_bits(), s.rotation[1].to_bits(), s.rotation[2].to_bits(), s.rotation[3].to_bits()];
    for (i, w) in words.iter().enumerate() {
        block[at + 4 * i..at + 4 * i + 4].copy_from_slice(&w.to_le_bytes());
    }
}

/// `0x70FD40`: the camera block after (the previous pose `+0x44..+0x63` and the velocities `+0x64..+0x78`), the stubs'
/// calls (their order, each `dt` word, and the 0x20 bytes of the previous pose the shake stub is handed) against
/// [`base_camera_tail`] with a recorder for the class's slots and the shake pass. The velocity runs the exe's `0x70FDF0`.
#[test]
fn fn_0070fd40_base_camera_tail() {
    let v = load(include_str!("fn_vectors/0070fd40.vec"), "0x0070fd40");
    assert!(v.cases.len() > 400, "{} rows", v.cases.len());
    let mut bad = Vec::new();
    let (mut with_collision, mut without, mut stamp_up, mut stamp_keep) = (0, 0, 0, 0);
    for c in &v.cases {
        let input = &c.inputs[0];
        let w = words(input);
        let at = |i: usize| f32::from_bits(w[i]);
        let dt = c.input_f32(2);
        let mut camera = BaseCamera {
            frame: state_of(&input[0x24..0x44]),
            previous: state_of(&input[0x44..0x64]),
            velocity: CameraVelocity { turn: [at(0x19), at(0x1A), at(0x1B)], linear: [at(0x1C), at(0x1D), at(0x1E)] },
            collides: input[0x4FC] != 0,
        };
        let mut rec = Recorder::default();
        base_camera_tail(&mut camera, dt, INV_TAU, &mut rec);
        let mut block = input.clone();
        // The frame's pose is written back too: the exe leaves it as it was, so a port that changes it differs.
        write_state(&mut block, 0x24, &camera.frame);
        write_state(&mut block, 0x44, &camera.previous);
        for (i, f) in camera.velocity.turn.iter().chain(camera.velocity.linear.iter()).enumerate() {
            block[4 * (0x19 + i)..4 * (0x1A + i)].copy_from_slice(&f.to_bits().to_le_bytes());
        }
        let snan = snan_row(c, &[0], &[2]);
        let d = block_diff(&c.outputs[0], &block, snan);
        if !d.is_empty() {
            bad.push(format!("case {} block: {}", c.index, d.join(", ")));
        }
        let exe_calls = calls(&v, &c.outputs[1]);
        let names: Vec<&str> = exe_calls.iter().map(|k| k.stub.as_str()).collect();
        let port_names: Vec<&str> = rec.calls.iter().map(|k| k.0).collect();
        if names != port_names {
            bad.push(format!("case {} calls: exe {names:?} port {port_names:?}", c.index));
            continue;
        }
        for (exe, port) in exe_calls.iter().zip(&rec.calls) {
            // The slots' `dt` is the second word (`this` is the first); the shake pass's is the second of three.
            if !support::same_float(exe.args[1].0, port.1, snan) {
                bad.push(format!("case {} {} dt: exe {:08x} port {:08x}", c.index, exe.stub, exe.args[1].0, port.1));
            }
        }
        if let Some(shake) = exe_calls.iter().find(|k| k.stub == "shake") {
            let d = block_diff(&shake.args[2].1, &rec.shake_record, snan);
            if !d.is_empty() {
                bad.push(format!("case {} shake record: {}", c.index, d.join(", ")));
            }
        }
        if camera.collides {
            with_collision += 1;
        } else {
            without += 1;
        }
        if w[0x50 / 4] >= w[0x30 / 4] {
            stamp_keep += 1;
        } else {
            stamp_up += 1;
        }
    }
    assert!(with_collision > 100 && without > 100 && stamp_up > 20 && stamp_keep > 20, "{with_collision} {without} {stamp_up} {stamp_keep}");
    assert!(bad.is_empty(), "{} rows differ: {}", bad.len(), bad[..bad.len().min(12)].join("; "));
}

/// `0x7239A0`: the camera block after (the params `+0x5EC..+0x5FC` with the fifth cleared, the rest as it came) and the one call of `0x714B80` (a stub at its
/// address; its `dt` word) against [`TurretCamera::time_water`]. The port's `0x714B80` is [`CameraCollision::time_water`], which
/// is handed a water that is below the eye so that it adds `dt` to a timer started at -0.0: the timer holds the `dt` it got.
#[test]
fn fn_007239a0_turret_water_slot() {
    use mercs2_core::glam::Vec3;
    use mercs2_engine::camera::{CameraCollision, TurretCamera};
    let v = load(include_str!("fn_vectors/007239a0.vec"), "0x007239a0");
    assert!(v.cases.len() > 60, "{} rows", v.cases.len());
    let mut bad = Vec::new();
    for c in &v.cases {
        let input = &c.inputs[0];
        let dt = c.input_f32(1);
        let mut camera = TurretCamera { collision: CameraCollision { above_water: -0.0, ..CameraCollision::default() } };
        let mut params: [f32; 5] = std::array::from_fn(|i| f32::from_bits(words(input)[0x5EC / 4 + i]));
        camera.time_water(&mut params, Vec3::new(0.0, 10.0, 0.0), &|_| (true, Some(0.0)), dt).expect("the water answers");
        let mut block = input.clone();
        for (i, p) in params.iter().enumerate() {
            block[0x5EC + 4 * i..0x5F0 + 4 * i].copy_from_slice(&p.to_bits().to_le_bytes());
        }
        let snan = snan_row(c, &[0], &[1]);
        let d = block_diff(&c.outputs[0], &block, snan);
        if !d.is_empty() {
            bad.push(format!("case {} block: {}", c.index, d.join(", ")));
        }
        let exe_calls = calls(&v, &c.outputs[1]);
        assert_eq!(exe_calls.len(), 1, "case {}: one call of 0x714B80", c.index);
        assert_eq!(exe_calls[0].stub, "water");
        if !support::same_float(exe_calls[0].args[1].0, camera.collision.above_water.to_bits(), snan) {
            bad.push(format!("case {} dt: exe {:08x} port {:08x}", c.index, exe_calls[0].args[1].0, camera.collision.above_water.to_bits()));
        }
    }
    assert!(bad.is_empty(), "{} rows differ: {}", bad.len(), bad[..bad.len().min(12)].join("; "));
}

/// `0x710490`: the three output floats of every row against [`followed_anchor`]. The spec replaces `0x665AF0`
/// (GetTransform) with a 39-byte shim that hands back the record at `this+0x1A0` when `this+0x1F0` is set; the port's
/// item takes that record's position.
#[test]
fn fn_00710490_followed_anchor() {
    let v = load(include_str!("fn_vectors/00710490.vec"), "0x00710490");
    assert!(v.cases.len() > 300, "{} rows", v.cases.len());
    let mut bad = Vec::new();
    let (mut lost, mut flat, mut moved) = (0, 0, 0);
    for c in &v.cases {
        let input = &c.inputs[0];
        let w = words(input);
        let at = |i: usize| f32::from_bits(w[i]);
        let previous = CameraState { position: [at(0x11), at(0x12), at(0x13)], stamp: 0, rotation: [at(0x15), at(0x16), at(0x17), at(0x18)] };
        let record = [at(0x1A0 / 4), at(0x1A4 / 4), at(0x1A8 / 4)];
        let found = input[0x1F0] != 0;
        let port = followed_anchor(&previous, found.then_some(record));
        let port_bytes: Vec<u8> = port.iter().flat_map(|f| f.to_bits().to_le_bytes()).collect();
        let d = block_diff(&c.outputs[0], &port_bytes, snan_row(c, &[0], &[]));
        if !d.is_empty() {
            bad.push(format!("case {}: {}", c.index, d.join(", ")));
        }
        if !found {
            lost += 1;
        } else if port == record {
            flat += 1;
        } else {
            moved += 1;
        }
    }
    assert!(lost > 20 && flat > 0 && moved > 100, "lookup failed {lost}, followed position {flat}, moved {moved}");
    assert!(bad.is_empty(), "{} rows differ: {}", bad.len(), bad[..bad.len().min(12)].join("; "));
}

/// `0x70FDF0`: the camera object block (`+0x64..+0x78` written, the rest as it came) of every row against
/// [`camera_velocity`], the runtime's 1/(2π) poked by the spec.
#[test]
fn fn_0070fdf0_camera_velocity() {
    let v = load(include_str!("fn_vectors/0070fdf0.vec"), "0x0070fdf0");
    assert!(v.cases.len() > 1500, "{} rows", v.cases.len());
    let mut bad = Vec::new();
    let (mut skipped, mut written) = (0, 0);
    for c in &v.cases {
        let (frame, prev, dt) = (state_of(&c.inputs[0]), state_of(&c.inputs[1]), c.input_f32(2));
        let mut block = c.inputs[3].clone();
        let w = words(&block);
        let at = |i: usize| f32::from_bits(w[i]);
        let mut vel = CameraVelocity { turn: [at(0x19), at(0x1A), at(0x1B)], linear: [at(0x1C), at(0x1D), at(0x1E)] };
        camera_velocity(&mut vel, &frame, &prev, dt, INV_TAU);
        for (i, f) in vel.turn.iter().chain(vel.linear.iter()).enumerate() {
            block[4 * (0x19 + i)..4 * (0x1A + i)].copy_from_slice(&f.to_bits().to_le_bytes());
        }
        if dt == 0.0 {
            skipped += 1;
            assert_eq!(c.outputs[0], c.inputs[3], "case {}: dt 0 writes nothing", c.index);
        } else {
            written += 1;
        }
        let snan = snan_row(c, &[0, 1, 3], &[2]);
        let d = block_diff(&c.outputs[0], &block, snan);
        if !d.is_empty() {
            bad.push(format!("case {} dt {dt:e}: {}", c.index, d.join(", ")));
        }
    }
    assert!(skipped >= 2 && written > 1000, "dt 0 rows {skipped}, written rows {written}");
    assert!(bad.is_empty(), "{} rows differ: {}", bad.len(), bad[..bad.len().min(12)].join("; "));
}
