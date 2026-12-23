//! The exe's own bytes for the binoculars camera's items of `camera.rs`: [`forward_clearance`] (`0x710840`),
//! [`BinocularsCamera::water_slot`] (`0x7159B0`) and [`binoculars_near`] (its clamp, `0x715B58`), against
//! `tests/fn_vectors/<va>.vec` (`mercs2_probe fn-vectors`; the specs say which callees are replaced).

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        v
    }

    fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    fn quiet(bits: u32) -> u32 {
        if bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// The two narrow NaN allowances of `handoff/parity/lanes/BRIEF_LANE.md`: on a row with a signalling-NaN float input only,
    /// the top mantissa bit of a NaN is set on both sides (the harness keeps a signalling NaN's bits through `fld`, a real x87
    /// quiets it at the load); and an invalid operation's default NaN is `0xFFC00000` on an x86 processor and `0x7FC00000` on
    /// the arm64 machine the tests run on, so that exact pair compares equal. Every other float compares bit for bit.
    pub fn same_float(exe: u32, port: u32, snan_row: bool) -> bool {
        let (exe, port) = if snan_row { (quiet(exe), quiet(port)) } else { (exe, port) };
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    pub fn words(block: &[u8]) -> Vec<u32> {
        block.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect()
    }

    pub fn snan_row(blocks: &[Vec<u8>]) -> bool {
        blocks.iter().any(|b| words(b).into_iter().any(is_snan))
    }

    /// One recorded call of a stub: its name, and for each declared argument its word and the bytes behind it.
    pub struct Call {
        pub stub: String,
        pub args: Vec<(u32, Vec<u8>)>,
    }

    /// Decode a `calls` output (`u32 count`, per call `u32 stub index, u32 return address`, per argument `u32 word` and, for a
    /// `bytes: N` argument, the N bytes) with the stubs the vectors header declares.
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
            let index = word(at) as usize;
            at += 8;
            let (name, args) = &decls[index];
            let mut recorded = Vec::new();
            for &n in args {
                let w = word(at);
                at += 4;
                recorded.push((w, blob[at..at + n].to_vec()));
                at += n;
            }
            out.push(Call { stub: name.clone(), args: recorded });
        }
        assert_eq!(at, blob.len(), "the calls blob is fully read");
        out
    }
}

use mercs2_core::glam::Vec3;
use mercs2_engine::camera::{binoculars_near, forward_clearance, BinocularsCamera, BinocularsFrame, CameraCasts, CameraCollision, CameraRayHit};
use support::{calls, load, same_float, snan_row, words, Call};

/// Answers the four world rays from the spec's `hits` global (24 bytes a ray: the found byte, then the point) and keeps
/// what each was asked.
struct Scripted {
    hits: Vec<u8>,
    asked: Vec<((Vec3, Vec3), Vec3, Vec3)>,
}

impl CameraCasts for Scripted {
    fn world(&mut self, aabb: (Vec3, Vec3), from: Vec3, to: Vec3) -> Result<Option<CameraRayHit>, String> {
        let at = 24 * self.asked.len();
        self.asked.push((aabb, from, to));
        if at + 16 > self.hits.len() {
            return Err("a fifth ray".into());
        }
        if self.hits[at] == 0 {
            return Ok(None);
        }
        let w = words(&self.hits[at + 4..at + 16]);
        Ok(Some(CameraRayHit { point: Vec3::new(f32::from_bits(w[0]), f32::from_bits(w[1]), f32::from_bits(w[2])), link: None }))
    }

    fn followed(&mut self, _from: Vec3, _to: Vec3) -> Result<Option<f32>, String> {
        Err("the sweep casts no followed-object ray".into())
    }
}

/// The rays the port asked against the exe's: the AABB cache's two corners (`cache`, one call) and each `ray`'s two points.
fn rays_differ(exe: &[Call], port: &Scripted, snan: bool) -> Vec<String> {
    let mut bad = Vec::new();
    let caches: Vec<&Call> = exe.iter().filter(|k| k.stub == "cache").collect();
    let rays: Vec<&Call> = exe.iter().filter(|k| k.stub == "ray").collect();
    if caches.len() != 1 || rays.len() != port.asked.len() {
        return vec![format!("{} caches, {} rays, port asked {}", caches.len(), rays.len(), port.asked.len())];
    }
    let mut same = |what: String, exe: &[u8], v: Vec3| {
        for (i, (e, p)) in words(exe).into_iter().zip(v.to_array()).enumerate() {
            if !same_float(e, p.to_bits(), snan) {
                bad.push(format!("{what}[{i}]: exe {e:08x} port {:08x}", p.to_bits()));
            }
        }
    };
    for (n, (ray, (aabb, from, to))) in rays.iter().zip(&port.asked).enumerate() {
        same(format!("ray {n} min"), &caches[0].args[0].1, aabb.0);
        same(format!("ray {n} max"), &caches[0].args[1].1, aabb.1);
        same(format!("ray {n} from"), &ray.args[0].1, *from);
        same(format!("ray {n} to"), &ray.args[1].1, *to);
    }
    bad
}

/// `0x710840`: the float in xmm0, the AABB box and the four rays' points and order, and the camera block left as it came.
/// The hits come from the same table the exe's ray shim reads.
#[test]
fn fn_00710840_forward_clearance() {
    let v = load(include_str!("fn_vectors/00710840.vec"), "0x00710840");
    assert!(v.cases.len() > 140, "{} rows", v.cases.len());
    let mut bad = Vec::new();
    let mut lowest = [0usize; 4];
    let (mut clear, mut zero) = (0, 0);
    for c in &v.cases {
        let cam = words(&c.inputs[0]);
        let at = |o: usize| f32::from_bits(cam[o / 4]);
        let snan = snan_row(&c.inputs);
        let mut casts = Scripted { hits: c.inputs[2].clone(), asked: Vec::new() };
        let eye = Vec3::new(at(0x24), at(0x28), at(0x2C));
        let got = forward_clearance(eye, [at(0x34), at(0x38), at(0x3C), at(0x40)], at(0x4D0), at(0x4D4), &mut casts).expect("four rays");
        assert_eq!(c.outputs[0], c.inputs[0], "case {}: the camera block is not written", c.index);
        let exe = words(&c.outputs[1])[0];
        if !same_float(exe, got.to_bits(), snan) {
            bad.push(format!("case {} result: exe {exe:08x} port {:08x}", c.index, got.to_bits()));
        }
        let exe_calls = calls(&v, &c.outputs[2]);
        bad.extend(rays_differ(&exe_calls, &casts, snan).into_iter().map(|d| format!("case {} {d}", c.index)));
        if got == 1.0 {
            clear += 1;
        } else if got == 0.0 {
            zero += 1;
        } else {
            // Which ray alone gives the answer: without it the answer rises.
            for (ray, count) in lowest.iter_mut().enumerate() {
                let mut hits = c.inputs[2].clone();
                hits[24 * ray] = 0;
                let mut without = Scripted { hits, asked: Vec::new() };
                let other = forward_clearance(eye, [at(0x34), at(0x38), at(0x3C), at(0x40)], at(0x4D0), at(0x4D4), &mut without).expect("four rays");
                *count += usize::from(other > got);
            }
        }
    }
    assert!(clear > 5 && zero > 5 && lowest.iter().all(|&n| n > 0), "clear {clear}, zero {zero}, lowest by ray {lowest:?}");
    assert!(bad.is_empty(), "{} values differ: {}", bad.len(), bad[..bad.len().min(12)].join("; "));
}

/// `0x715B58`..`0x715B72`: the near plane of every answer, the arm above 1 (which the sweep cannot reach) included.
#[test]
fn fn_00715b58_binoculars_near() {
    let v = load(include_str!("fn_vectors/00715b58.vec"), "0x00715b58");
    assert!(v.cases.len() > 100, "{} rows", v.cases.len());
    let (mut low, mut high, mut kept) = (0, 0, 0);
    for c in &v.cases {
        let x = c.input_f32(0);
        let got = binoculars_near(x);
        let exe = words(&c.outputs[0])[0];
        assert!(same_float(exe, got.to_bits(), snan_row(&c.inputs)), "case {} {:08x}: exe {exe:08x} port {:08x}", c.index, x.to_bits(), got.to_bits());
        if x < 0.2 {
            low += 1;
        } else if x > 1.0 {
            high += 1;
        } else {
            kept += 1;
        }
    }
    assert!(low > 10 && high > 10 && kept > 10, "{low} {high} {kept}");
}

/// `0x7159B0`: the whole camera block after (`+0x4D0`, `+0x4D4`, `+0x5E0`, `+0x5E8`, `+0x5EC..+0x5FC`), the sweep's box and
/// rays, and the one water-timer call's `dt` against [`BinocularsCamera::water_slot`]. The followed object is the pool
/// object the spec gives, found unless the row's `found` word is 0 or its key picks the null record. The water the port
/// asks is far under the eye, so that `0x714B80`'s arm adds `dt` to a timer started at -0.0: the timer holds the `dt` it got.
#[test]
fn fn_007159b0_binoculars_water_slot() {
    let v = load(include_str!("fn_vectors/007159b0.vec"), "0x007159b0");
    assert!(v.cases.len() > 100, "{} rows", v.cases.len());
    let mut bad = Vec::new();
    let (mut found_rows, mut lost_rows, mut zoomed, mut unzoomed, mut near_low, mut near_kept) = (0, 0, 0, 0, 0, 0);
    for c in &v.cases {
        let input = &c.inputs[0];
        let cam = words(input);
        let at = |o: usize| f32::from_bits(cam[o / 4]);
        let dt = c.input_f32(1);
        let found = words(&c.inputs[8])[0] != 0 && words(&c.inputs[9])[0] == 0;
        let object = words(&c.inputs[12][0x124..0x130]);
        let followed = found.then(|| [f32::from_bits(object[0]), f32::from_bits(object[1]), f32::from_bits(object[2])]);
        let corner_words = words(&c.inputs[4]);
        let corners: [[f32; 3]; 3] = std::array::from_fn(|i| std::array::from_fn(|k| f32::from_bits(corner_words[3 * i + k])));
        let collision = CameraCollision { near_diagonal: at(0x4D0), near_height: at(0x4D4), above_water: -0.0, ..CameraCollision::default() };
        let mut camera = BinocularsCamera { collision, near: at(0x5E0), fov: at(0x5E8), zoom: at(0x610), zoom_min: at(0x648), zoom_max: at(0x64C) };
        let mut params: [f32; 5] = std::array::from_fn(|i| at(0x5EC + 4 * i));
        let frame = BinocularsFrame { eye: Vec3::new(at(0x24), at(0x28), at(0x2C)), rotation: [at(0x34), at(0x38), at(0x3C), at(0x40)], followed, near_corners: &corners };
        let mut casts = Scripted { hits: c.inputs[3].clone(), asked: Vec::new() };
        let asked_water = std::cell::Cell::new(0);
        let water = |_: [f32; 3]| {
            asked_water.set(asked_water.get() + 1);
            (true, Some(-1.0e30))
        };
        camera.water_slot(&mut params, frame, &mut casts, &water, dt).expect("the water answers");

        let snan = snan_row(&c.inputs);
        let mut block = input.clone();
        let writes = [(0x4D0, camera.collision.near_diagonal), (0x4D4, camera.collision.near_height), (0x5E0, camera.near), (0x5E8, camera.fov)];
        let params_at = params.iter().enumerate().map(|(i, p)| (0x5EC + 4 * i, *p));
        for (o, x) in writes.into_iter().chain(params_at) {
            block[o..o + 4].copy_from_slice(&x.to_bits().to_le_bytes());
        }
        for (i, (e, p)) in words(&c.outputs[0]).into_iter().zip(words(&block)).enumerate() {
            if !same_float(e, p, snan) {
                bad.push(format!("case {} +{:#x}: exe {e:08x} port {p:08x}", c.index, 4 * i));
            }
        }
        let exe_calls = calls(&v, &c.outputs[1]);
        bad.extend(rays_differ(&exe_calls, &casts, snan).into_iter().map(|d| format!("case {} {d}", c.index)));
        let timers: Vec<&Call> = exe_calls.iter().filter(|k| k.stub == "water").collect();
        assert_eq!((timers.len(), asked_water.get()), (1, 1), "case {}: one run of the water timers", c.index);
        if !same_float(timers[0].args[1].0, camera.collision.above_water.to_bits(), snan) {
            bad.push(format!("case {} dt: exe {:08x} port {:08x}", c.index, timers[0].args[1].0, camera.collision.above_water.to_bits()));
        }
        if found {
            found_rows += 1;
            if at(0x610) > 1.0e-4 {
                zoomed += 1;
            } else {
                unzoomed += 1;
            }
        } else {
            lost_rows += 1;
        }
        if camera.near == 0.2 {
            near_low += 1;
        } else {
            near_kept += 1;
        }
    }
    assert!(found_rows > 50 && lost_rows >= 2 && zoomed > 50 && unzoomed > 3 && near_low > 0 && near_kept > 50, "{found_rows} {lost_rows} {zoomed} {unzoomed} {near_low} {near_kept}");
    assert!(bad.is_empty(), "{} values differ: {}", bad.len(), bad[..bad.len().min(12)].join("; "));
}
