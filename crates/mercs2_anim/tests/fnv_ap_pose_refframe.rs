//! Job `ap_pose_refframe`: the exe functions of this job checked against their own bytes. Each `fn_vectors/<va>.yaml` is run by
//! `mercs2_probe fn-vectors` on `mercs2_unpacked.exe`; the `.vec` file it wrote is read here and fed to the port's own
//! items, and every captured output is compared bit for bit.

mod support {
    use mercs2_anim::graph::BonePose;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn f32_at(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// Every row must have returned: a `fault`, `left`, `limit` or `badstack` row would mean the spec is wrong.
    pub fn all_returned(cases: &[Case]) {
        for c in cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
        }
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_snan(bits: u32) -> bool {
        (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0 && (bits & 0x0040_0000) == 0
    }

    /// Signalling-NaN rows (main, 2026-12-21): the harness's emulator keeps a signalling NaN's bits through `fld`, and a
    /// real x87 quiets it at the load (Intel's manual, INFERRED: nobody has run it on hardware). The port follows the
    /// processor, so the port is never changed to match such a row. A row is one where a float input is a signalling NaN.
    pub fn snan_row(float_inputs: &[u32]) -> bool {
        float_inputs.iter().any(|&b| is_snan(b))
    }

    fn quieted(bits: u32) -> u32 {
        if f32::from_bits(bits).is_nan() {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// The NaN an invalid operation gives (infinity minus infinity, zero times infinity): `0xFFC00000` on any x86
    /// processor, x87 and SSE alike, and `0x7FC00000` on the arm64 machine the tests run on, for the same Rust (main,
    /// 2026-12-22). The port is not changed for it. The pair is exact: the exe's `0xFFC00000` against the port's
    /// `0x7FC00000`, in that order, and nothing else.
    pub fn invalid_operation_pair(exe: u32, rust: u32) -> bool {
        exe == 0xFFC0_0000 && rust == 0x7FC0_0000
    }

    /// Compare one float output bit for bit. On a signalling-NaN row (see [`snan_row`]) both NaN sides are quieted
    /// first. Every other value compares exactly, except the one exe/port pair of [`invalid_operation_pair`].
    pub fn same_f32(what: &str, exe: u32, rust: u32, snan: bool) {
        if snan {
            assert_eq!(quieted(exe), quieted(rust), "{what} (a signalling-NaN row: both NaN sides quieted)");
        } else if !invalid_operation_pair(exe, rust) {
            assert_eq!(exe, rust, "{what}");
        }
    }

    /// A double compared like [`same_f32`]: a signalling-NaN row quiets a NaN on both sides (top fraction bit set).
    pub fn same_f64(what: &str, exe: u64, rust: u64, snan: bool) {
        let quiet = |b: u64| if f64::from_bits(b).is_nan() { b | 0x0008_0000_0000_0000 } else { b };
        if snan {
            assert_eq!(quiet(exe), quiet(rust), "{what} (a signalling-NaN row: both NaN sides quieted)");
        } else if !(exe == 0xFFF8_0000_0000_0000 && rust == 0x7FF8_0000_0000_0000) {
            assert_eq!(exe, rust, "{what}");
        }
    }

    /// The double an x87 10-byte extended value holds, as its bits. The values here come from `fld dword` or a store
    /// the exe rounded to 53 bits, so each is exactly a double; anything else is a spec error and fails.
    pub fn extended_to_f64_bits(b: &[u8]) -> u64 {
        assert_eq!(b.len(), 10, "an x87 register capture is 10 bytes");
        let mant = u64::from_le_bytes(b[..8].try_into().expect("8 bytes"));
        let se = u16::from_le_bytes([b[8], b[9]]);
        let (sign, exp) = (u64::from(se >> 15), i32::from(se & 0x7FFF));
        let frac = (mant & 0x7FFF_FFFF_FFFF_FFFF) >> 11;
        assert_eq!(mant & 0x7FF, 0, "the extended value is not a double: {b:02x?}");
        if exp == 0x7FFF {
            return (sign << 63) | (0x7FF << 52) | frac;
        }
        if exp == 0 {
            assert_eq!(mant, 0, "an extended denormal: {b:02x?}");
            return sign << 63;
        }
        let e = exp - 16383 + 1023;
        assert!((1..2047).contains(&e), "the exponent leaves the double range: {b:02x?}");
        (sign << 63) | ((e as u64) << 52) | frac
    }

    /// An `hkQsTransform` in the exe's memory: translation, rotation, scale, four floats each.
    pub fn same_pose(what: &str, exe: &[u8], rust: &BonePose, snan: bool) {
        let lanes = rust.translation.iter().chain(&rust.rotation).chain(&rust.scale);
        for (i, r) in lanes.enumerate() {
            same_f32(&format!("{what} word {i}"), word(exe, 4 * i), r.to_bits(), snan);
        }
    }

    pub fn pose_from(b: &[u8]) -> BonePose {
        let lane4 = |off: usize| [f32_at(b, off), f32_at(b, off + 4), f32_at(b, off + 8), f32_at(b, off + 12)];
        BonePose { translation: lane4(0), rotation: lane4(16), scale: lane4(32) }
    }
}

use mercs2_anim::graph::BonePose;
use mercs2_anim::pose::{HkaPose, ReferenceFrame};
use mercs2_anim::ragdoll::{bone_chain_87bba5, Chain, ChainMapping, MapSkeleton, MapperSkeleton, Place, Simple, SimpleMapping, SkeletonMap, SkeletonMapper};
use mercs2_core::glam::{Quat, Vec3};
use support::{all_returned, f32_at, load, pose_from, same_pose, snan_row, word};

/// `n` bone records from `0x30`-byte-stride memory.
fn poses_of(b: &[u8], n: usize) -> Vec<BonePose> {
    (0..n).map(|i| pose_from(&b[0x30 * i..])).collect()
}

/// The pose object of the vectors' pose buffers: `n` bones, parents as `i16`, the flags words, the two sync bytes.
fn hka_pose(this: &[u8], parents: Vec<i16>, local: Vec<BonePose>, model: Vec<BonePose>, flags: Vec<u32>) -> HkaPose {
    HkaPose { parents, local, model, flags, model_in_sync: this[0x28] != 0, local_in_sync: this[0x29] != 0 }
}

const FN_9F3600: &str = include_str!("fn_vectors/009f3600.vec");
const FN_9F35A0: &str = include_str!("fn_vectors/009f35a0.vec");
const FN_9F3EA0: &str = include_str!("fn_vectors/009f3ea0.vec");
const FN_878290: &str = include_str!("fn_vectors/00878290.vec");
const FN_878640: &str = include_str!("fn_vectors/00878640.vec");
const FN_87B7D0: &str = include_str!("fn_vectors/0087b7d0.vec");
const FN_87C560: &str = include_str!("fn_vectors/0087c560.vec");
const FN_87D4C0: &str = include_str!("fn_vectors/0087d4c0.vec");

fn u16_at(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

/// The mapper of a vectors file's buffers, given the index of each in the case's inputs: the mapper object, then the skeleton,
/// parents, bone-record lock bytes, reference poses, simple mappings, chain mappings and unmapped indices.
fn mapper_of(c: &mercs2_formats::fn_vectors::Case, at: [usize; 8]) -> SkeletonMapper {
    let [mapper, skel, parents, recs, reference, simple, chains, unmapped] = at.map(|i| &c.inputs[i]);
    let n = (word(skel, 16) as i32).clamp(0, 4) as usize;
    let parents: Vec<i16> = (0..4).map(|i| u16_at(parents, 2 * i) as i16).collect();
    let locked: Vec<bool> = (0..n).map(|i| recs[8 * i + 4] != 0).collect();
    let simple = (0..(word(mapper, 20) as usize))
        .map(|i| SimpleMapping { from: u16_at(simple, 0x40 * i), to: u16_at(simple, 0x40 * i + 2), offset: pose_from(&simple[0x40 * i + 0x10..]) })
        .collect();
    let chains = (0..(word(mapper, 32) as usize))
        .map(|i| {
            let b = &chains[0x70 * i..];
            ChainMapping {
                start_from: u16_at(b, 0),
                end_from: u16_at(b, 2),
                start_to: u16_at(b, 4),
                end_to: u16_at(b, 6),
                start_offset: pose_from(&b[0x10..]),
                end_offset: pose_from(&b[0x40..]),
            }
        })
        .collect();
    let unmapped = (0..(word(mapper, 44) as usize)).map(|i| u16_at(unmapped, 2 * i)).collect();
    SkeletonMapper {
        target: MapperSkeleton { parents, locked, reference: poses_of(reference, 4)[..n].to_vec() },
        simple,
        chains,
        unmapped,
        run_unmapped: mapper[52] != 0,
    }
}

/// The buffers of `0x87C560`'s vectors, for [`mapper_of`].
const MAP_POSE_BUFFERS: [usize; 8] = [0, 5, 6, 8, 9, 10, 11, 12];
/// The buffers of `0x87D4C0`'s vectors, for [`mapper_of`].
const MAP_POSES_BUFFERS: [usize; 8] = [0, 4, 5, 7, 8, 9, 10, 11];

fn place_of(p: &BonePose) -> Place {
    Place::new(Quat::from_xyzw(p.rotation[0], p.rotation[1], p.rotation[2], p.rotation[3]), Vec3::new(p.translation[0], p.translation[1], p.translation[2]))
}

/// A record the port's `Place` can hold exactly: a unit quaternion and unit scale lanes.
fn is_unit_record(p: &BonePose) -> bool {
    let q = p.rotation;
    ((q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]) - 1.0).abs() < 1.0e-6 && p.scale == [1.0; 4]
}

/// The report of how `SkeletonMap::map` (ragdoll.rs, the engine's mapPose) differs from the exe's `0x87C560` on the vectors' rows
/// that `Place` can hold (every quaternion unit, every scale lane 1). Each bone the exe wrote (a word other than the harness's
/// `0xCD` fill) is compared in translation (x y z) and rotation (x y z w, up to the sign of the quaternion); the counts print with
/// `--nocapture`. It asserts only what the comparison needs to mean something.
#[test]
fn fn_0087c560_report_of_skeleton_map_map_against_the_exe() {
    let v = load(FN_87C560, "0x0087c560");
    // [rows, bones the exe wrote, bit-equal, within 1e-5, quaternion sign flipped, differs] per last writer
    let mut tally = std::collections::BTreeMap::<String, [usize; 6]>::new();
    let (mut rows, mut unmapped_off, mut lock_modes, mut untouched_filled) = (0usize, 0usize, [0usize; 3], 0usize);
    for case in &v.cases {
        let mapper = mapper_of(case, MAP_POSE_BUFFERS);
        let (source, locals) = (poses_of(&case.inputs[1], 4), poses_of(&case.inputs[2], 4));
        // a chain's second offset has no scale lanes in the exe (only its translation and rotation are read)
        let end_offsets: Vec<BonePose> = mapper.chains.iter().map(|c| BonePose { scale: [1.0; 4], ..c.end_offset }).collect();
        let records = source.iter().chain(&locals).chain(mapper.simple.iter().map(|s| &s.offset)).chain(mapper.chains.iter().map(|c| &c.start_offset)).chain(&end_offsets);
        if !records.clone().all(is_unit_record) {
            continue;
        }
        rows += 1;
        let mode = word(&case.inputs[4], 0) as i32;
        // the faithful item is the reference of every row below: it equals the exe's bytes on all of them
        let mut faithful = poses_of(&[0xCD; 0xC0], 4);
        mapper.map_pose(&source, &locals, &mut faithful, mode).unwrap_or_else(|e| panic!("case {}: {e}", case.index));
        for (b, pose) in faithful.iter().enumerate() {
            same_pose(&format!("case {} bone {b}", case.index), &case.outputs[0][0x30 * b..], pose, false);
        }
        lock_modes[mode.clamp(0, 2) as usize] += 1;
        unmapped_off += usize::from(!mapper.run_unmapped && !mapper.unmapped.is_empty());
        let target = &mapper.target;
        let ours = SkeletonMap {
            target: MapSkeleton {
                names: (0..4).collect(),
                parents: target.parents.clone(),
                reference: (0..4).map(|_| Place::IDENTITY).collect(),
                locked: (0..4).map(|b| target.locked.get(b).copied().unwrap_or(false)).collect(),
            },
            simple: mapper.simple.iter().map(|s| Simple { from: usize::from(s.from), to: usize::from(s.to), offset: place_of(&s.offset) }).collect(),
            chains: mapper
                .chains
                .iter()
                .map(|c| Chain {
                    start: Simple { from: usize::from(c.start_from), to: usize::from(c.start_to), offset: place_of(&c.start_offset) },
                    end: Simple { from: usize::from(c.end_from), to: usize::from(c.end_to), offset: place_of(&c.end_offset) },
                })
                .collect(),
            unmapped: mapper.unmapped.iter().map(|&b| usize::from(b)).collect(),
        };
        let theirs = ours.map(&source.iter().map(place_of).collect::<Vec<_>>(), &locals.iter().map(place_of).collect::<Vec<_>>());
        let driven: Vec<usize> = mapper.simple.iter().map(|s| usize::from(s.to)).collect();
        let chain_bones: Vec<usize> = mapper
            .chains
            .iter()
            .flat_map(|c| bone_chain_87bba5(&target.parents, c.start_to, c.end_to).map(|(run, _)| run[..run.len() - 1].iter().map(|&b| usize::from(b)).collect::<Vec<_>>()).unwrap_or_default())
            .collect();
        for (b, place) in theirs.iter().enumerate() {
            let exe = pose_from(&case.outputs[0][0x30 * b..]);
            let written = |lanes: &[u32]| lanes.iter().any(|&w| w != 0xCDCD_CDCD);
            let words: Vec<u32> = (0..12).map(|i| word(&case.outputs[0], 0x30 * b + 4 * i)).collect();
            if !written(&words) {
                untouched_filled += 1;
                continue;
            }
            let writer = if mode > 0 && target.locked.get(b).copied().unwrap_or(false) && words[4..8].iter().all(|&w| w == 0xCDCD_CDCD) {
                "locked translation only (mode 1 or 2)"
            } else if mapper.run_unmapped && mapper.unmapped.contains(&(b as u16)) {
                "unmapped bone"
            } else if chain_bones.contains(&b) {
                "chain bone"
            } else if driven.contains(&b) {
                "simple mapping"
            } else {
                "other"
            };
            let t = [exe.translation[0], exe.translation[1], exe.translation[2]];
            let q = exe.rotation;
            let ours_t = [place.translation.x, place.translation.y, place.translation.z];
            let ours_q = [place.rotation.x, place.rotation.y, place.rotation.z, place.rotation.w];
            let bits_t = t.iter().zip(&ours_t).all(|(a, b)| a.to_bits() == b.to_bits());
            let bits_q = q.iter().zip(&ours_q).all(|(a, b)| a.to_bits() == b.to_bits());
            let near = |a: f32, b: f32| (a - b).abs() <= 1.0e-5 * a.abs().max(1.0);
            let near_t = t.iter().zip(&ours_t).all(|(a, b)| near(*a, *b));
            let near_q = q.iter().zip(&ours_q).all(|(a, b)| near(*a, *b));
            let flipped_q = q.iter().zip(&ours_q).all(|(a, b)| near(*a, -*b));
            let only_translation = writer == "locked translation only (mode 1 or 2)";
            let stages = if mode == 2 && (mapper.run_unmapped || mapper.unmapped.is_empty()) { "mode 2, same stages" } else { "other mode or unmapped skipped: the stages differ" };
            let slot = tally.entry(format!("{writer}, {stages}")).or_insert([0; 6]);
            slot[1] += 1;
            if bits_t && (only_translation || bits_q) {
                slot[2] += 1;
            } else if near_t && (only_translation || near_q) {
                slot[3] += 1;
            } else if near_t && flipped_q {
                slot[4] += 1;
            } else {
                slot[5] += 1;
                if stages == "mode 2, same stages" {
                    eprintln!("    case {} bone {b} ({writer}): exe t {t:?} q {q:?}; map t {ours_t:?} q {ours_q:?}", case.index);
                }
            }
        }
        for slot in tally.values_mut() {
            slot[0] = rows;
        }
    }
    eprintln!("SkeletonMap::map against 0x87C560 on {rows} unit rows (modes 0/1/2: {lock_modes:?}; rows whose unmapped bones the exe skips and map runs: {unmapped_off}; bones the exe left untouched that map fills: {untouched_filled})");
    for (writer, [_, bones, equal, near, flipped, differs]) in &tally {
        eprintln!("  {writer}: {bones} bones; bit-equal {equal}; within 1e-5 {near}; quaternion sign flipped {flipped}; differs {differs}");
    }
    assert!(rows >= 8 && tally.values().map(|s| s[1]).sum::<usize>() >= 20, "the comparison has rows to read: {rows}");
}

/// `0x87D4C0`: mapPose over two `hkaPose`s. Inputs: mapper, pose A, pose B, mode, skeleton, parents, records, recs, reference,
/// simple, chains, unmapped, allocator, arena, profiler, A's flags, B's flags, A's model, A's local, B's local, B's model; outputs:
/// A's model, A's flags, pose A, B's local, B's model, B's flags, pose B.
#[test]
fn fn_0087d4c0_map_poses() {
    let v = load(FN_87D4C0, "0x0087d4c0");
    all_returned(&v.cases);
    let (mut stale_local, mut stale_model, mut synced) = (0usize, 0usize, 0usize);
    for case in &v.cases {
        let mapper = mapper_of(case, MAP_POSES_BUFFERS);
        let parents: Vec<i16> = (0..4).map(|i| u16_at(&case.inputs[5], 2 * i) as i16).collect();
        let flags = |i: usize| -> Vec<u32> { (0..4).map(|b| word(&case.inputs[i], 4 * b)).collect() };
        let mut a = hka_pose(&case.inputs[1], parents.clone(), poses_of(&case.inputs[18], 4), poses_of(&case.inputs[17], 4), flags(15));
        let mut b = hka_pose(&case.inputs[2], parents, poses_of(&case.inputs[19], 4), poses_of(&case.inputs[20], 4), flags(16));
        let mode = word(&case.inputs[3], 0) as i32;
        stale_local += usize::from(!b.local_in_sync && b.flags.iter().any(|f| f & 1 != 0));
        stale_model += usize::from(!b.model_in_sync && b.flags.iter().any(|f| f & 2 != 0));
        synced += usize::from(b.local_in_sync && b.model_in_sync);
        mapper.map_poses(&mut a, &mut b, mode).unwrap_or_else(|e| panic!("case {}: {e}", case.index));
        let floats: Vec<u32> = [18, 19, 20].iter().flat_map(|&i| case.inputs[i].chunks(4).map(|c| word(c, 0))).collect();
        let snan = snan_row(&floats);
        let what = |s: &str| format!("case {} {s}", case.index);
        for (name, pose, out) in [("A model", &a.model, 0usize), ("B local", &b.local, 3), ("B model", &b.model, 4)] {
            for (i, p) in pose.iter().enumerate() {
                same_pose(&what(&format!("{name} {i}")), &case.outputs[out][0x30 * i..], p, snan);
            }
        }
        for (name, pose, out) in [("A", &a, [1usize, 2]), ("B", &b, [5, 6])] {
            for i in 0..4 {
                assert_eq!(word(&case.outputs[out[0]], 4 * i), pose.flags[i], "{}", what(&format!("{name} flags {i}")));
            }
            assert_eq!([case.outputs[out[1]][0x28] != 0, case.outputs[out[1]][0x29] != 0], [pose.model_in_sync, pose.local_in_sync], "{}", what(&format!("{name} sync bytes")));
        }
    }
    assert!(stale_local >= 20 && stale_model >= 20 && synced >= 5, "branches: {stale_local} {stale_model} {synced}");
}

/// `0x87C560`: mapPose. Inputs: mapper, src, locals, out, mode, skeleton, parents, records, recs, reference, simple, chains, unmapped.
/// The output array starts as the harness's `0xCD` fill.
#[test]
fn fn_0087c560_map_pose() {
    let v = load(FN_87C560, "0x0087c560");
    all_returned(&v.cases);
    let (mut simple, mut chain, mut two_chains, mut unmapped, mut modes) = (0usize, 0usize, 0usize, 0usize, [0usize; 4]);
    for case in &v.cases {
        let mapper = mapper_of(case, MAP_POSE_BUFFERS);
        let (source, locals) = (poses_of(&case.inputs[1], 4), poses_of(&case.inputs[2], 4));
        let mode = word(&case.inputs[4], 0) as i32;
        let mut out = poses_of(&[0xCD; 0xC0], 4);
        mapper.map_pose(&source, &locals, &mut out, mode).unwrap_or_else(|e| panic!("case {}: {e}", case.index));
        simple += usize::from(!mapper.simple.is_empty());
        chain += usize::from(!mapper.chains.is_empty());
        two_chains += usize::from(mapper.chains.len() == 2);
        unmapped += usize::from(mapper.run_unmapped && !mapper.unmapped.is_empty());
        modes[mode.clamp(0, 3) as usize] += 1;
        let floats: Vec<u32> = case.inputs[1].chunks(4).chain(case.inputs[2].chunks(4)).map(|c| word(c, 0)).collect();
        let snan = snan_row(&floats);
        for (b, pose) in out.iter().enumerate() {
            same_pose(&format!("case {} bone {b}", case.index), &case.outputs[0][0x30 * b..], pose, snan);
        }
    }
    assert!(simple >= 100 && chain >= 100 && two_chains >= 30 && unmapped >= 30 && modes.iter().all(|&m| m >= 20), "branches: {simple} {chain} {two_chains} {unmapped} {modes:?}");
}

/// `0x87B7D0` (mapPose mode 1), through `SkeletonMapper::map_pose` with nothing to map: the locked bones' translations from the
/// reference poses. Inputs: skeleton, out, parents, records, recs, reference; output: out.
#[test]
fn fn_0087b7d0_mode_1_lock_translations() {
    let v = load(FN_87B7D0, "0x0087b7d0");
    all_returned(&v.cases);
    let (mut none, mut roots, mut composed, mut unlocked) = (0usize, 0usize, 0usize, 0usize);
    for case in &v.cases {
        let n = (word(&case.inputs[0], 16) as i32).clamp(0, 4) as usize;
        let parents: Vec<i16> = (0..n).map(|i| u16::from_le_bytes([case.inputs[2][2 * i], case.inputs[2][2 * i + 1]]) as i16).collect();
        let locked: Vec<bool> = (0..n).map(|i| case.inputs[4][8 * i + 4] != 0).collect();
        let mapper = SkeletonMapper {
            target: MapperSkeleton { parents: parents.clone(), locked: locked.clone(), reference: poses_of(&case.inputs[5], 4)[..n].to_vec() },
            simple: Vec::new(),
            chains: Vec::new(),
            unmapped: Vec::new(),
            run_unmapped: false,
        };
        let mut out = poses_of(&case.inputs[1], 4);
        mapper.map_pose(&[], &[], &mut out, 1).unwrap_or_else(|e| panic!("case {}: {e}", case.index));
        none += usize::from(n == 0);
        for b in 0..n {
            match (locked[b], parents[b] == -1) {
                (false, _) => unlocked += 1,
                (true, true) => roots += 1,
                (true, false) => composed += 1,
            }
        }
        let floats: Vec<u32> = case.inputs[1].chunks(4).chain(case.inputs[5].chunks(4)).map(|c| word(c, 0)).collect();
        let snan = snan_row(&floats);
        for (b, pose) in out.iter().enumerate() {
            same_pose(&format!("case {} bone {b}", case.index), &case.outputs[0][0x30 * b..], pose, snan);
        }
    }
    assert!(none >= 3 && roots >= 40 && composed >= 100 && unlocked >= 40, "branches: {none} {roots} {composed} {unlocked}");
}

/// `0x878290`: every flags word 1, `+0x29` 0, `+0x28` 1, the model array returned. Inputs: self, skeleton, flags; outputs: eax,
/// flags, self. `eax` is `this + 0x10` (`lea eax,[ecx+0x10]`), the model array the port returns; the harness's address is not compared.
#[test]
fn fn_00878290_access_all_model_space() {
    let v = load(FN_878290, "0x00878290");
    all_returned(&v.cases);
    let (mut empty, mut looped) = (0usize, 0usize);
    for case in &v.cases {
        let n = (word(&case.inputs[1], 16) as i32).max(0) as usize;
        let flags: Vec<u32> = (0..16).map(|i| word(&case.inputs[2], 4 * i)).collect();
        let mut pose = hka_pose(&case.inputs[0], vec![-1; n], vec![BonePose::ZERO; n], vec![BonePose::ZERO; n], flags[..n].to_vec());
        let model_len = pose.access_all_model_space().len();
        assert_eq!(model_len, n, "case {}: the model array", case.index);
        let out = &case.outputs[1];
        for (i, &before) in flags.iter().enumerate() {
            let want = pose.flags.get(i).copied().unwrap_or(before);
            assert_eq!(word(out, 4 * i), want, "case {} flags[{i}]", case.index);
        }
        let this = &case.outputs[2];
        assert_eq!([this[0x28] != 0, this[0x29] != 0], [pose.model_in_sync, pose.local_in_sync], "case {} sync bytes", case.index);
        if n == 0 {
            empty += 1;
        } else {
            looped += 1;
        }
    }
    assert!(empty >= 3 && looped >= 40, "branches: {empty} {looped}");
}

/// `0x878640`: the local records of the stale bones from the model records. Inputs: self, skeleton, parents, flags, local, model;
/// outputs: local, flags, self.
#[test]
fn fn_00878640_bring_all_local_up_to_date() {
    let v = load(FN_878640, "0x00878640");
    all_returned(&v.cases);
    let (mut skipped, mut roots, mut composed) = (0usize, 0usize, 0usize);
    for case in &v.cases {
        let n = (word(&case.inputs[1], 16) as i32).clamp(0, 4) as usize;
        let parents: Vec<i16> = (0..n).map(|i| u16::from_le_bytes([case.inputs[2][2 * i], case.inputs[2][2 * i + 1]]) as i16).collect();
        let flags: Vec<u32> = (0..n).map(|i| word(&case.inputs[3], 4 * i)).collect();
        let local = poses_of(&case.inputs[4], 4);
        let model = poses_of(&case.inputs[5], 4);
        let mut pose = hka_pose(&case.inputs[0], parents.clone(), local[..n].to_vec(), model[..n].to_vec(), flags.clone());
        let was_synced = pose.local_in_sync;
        pose.bring_all_local_up_to_date().unwrap_or_else(|e| panic!("case {}: {e}", case.index));
        if was_synced {
            skipped += 1;
        }
        for i in 0..n {
            if !was_synced && flags[i] & 1 != 0 {
                if parents[i] == -1 {
                    roots += 1;
                } else {
                    composed += 1;
                }
            }
        }
        let snan = snan_row(&case.inputs[5].chunks(4).map(|c| word(c, 0)).collect::<Vec<_>>());
        for (i, &before) in local.iter().enumerate() {
            let got = pose.local.get(i).copied().unwrap_or(before);
            same_pose(&format!("case {} local {i}", case.index), &case.outputs[0][0x30 * i..], &got, snan);
        }
        for i in 0..4 {
            let want = if i < n { pose.flags[i] } else { word(&case.inputs[3], 4 * i) };
            assert_eq!(word(&case.outputs[1], 4 * i), want, "case {} flags[{i}]", case.index);
        }
        assert_eq!(case.outputs[2][0x29] != 0, pose.local_in_sync, "case {} +0x29", case.index);
        assert_eq!(case.outputs[2][0x28] != 0, pose.model_in_sync, "case {} +0x28", case.index);
    }
    assert!(skipped >= 1 && roots >= 20 && composed >= 100, "branches: {skipped} {roots} {composed}");
}

/// `0x9F3EA0`: the motion between two frame times with `|n|` clip lengths. Inputs: self, t0, t1, n, out, keys.
#[test]
fn fn_009f3ea0_reference_frame_motion() {
    let v = load(FN_9F3EA0, "0x009f3ea0");
    all_returned(&v.cases);
    let (mut zero, mut forward, mut backward) = (0usize, 0usize, 0usize);
    for case in &v.cases {
        let (frame, mut floats) = frame_of(&case.inputs[0], &case.inputs[5]);
        let (t0, t1, n) = (case.input_f32(1), case.input_f32(2), case.input_u32(3) as i32);
        floats.extend([t0.to_bits(), t1.to_bits()]);
        match n.signum() {
            0 => zero += 1,
            1 => forward += 1,
            _ => backward += 1,
        }
        let rust = frame.motion(t0, t1, n).unwrap_or_else(|e| panic!("case {}: {e}", case.index));
        same_pose(&format!("case {} n {n}", case.index), &case.outputs[0], &rust, snan_row(&floats));
    }
    assert!(zero >= 10 && forward >= 100 && backward >= 100, "branches: {zero} {forward} {backward}");
}

/// `0x9F35A0`: the duration, `fld [this+0x30]`, in st0.
#[test]
fn fn_009f35a0_reference_frame_duration() {
    let v = load(FN_9F35A0, "0x009f35a0");
    all_returned(&v.cases);
    for case in &v.cases {
        let (frame, floats) = frame_of(&case.inputs[0], &[]);
        let exe = support::extended_to_f64_bits(&case.outputs[0]);
        let rust = f64::from(frame.duration()).to_bits();
        support::same_f64(&format!("case {}", case.index), exe, rust, snan_row(&floats));
    }
}

/// The object of the vectors' `self` buffer (input 0) and `keys` buffer (the last input): the port's `ReferenceFrame`
/// with the first `count` samples, and the float bits that count as inputs of the row.
fn frame_of(this: &[u8], keys: &[u8]) -> (ReferenceFrame, Vec<u32>) {
    let count = word(this, 0x38) as usize;
    let samples: Vec<[f32; 4]> = (0..count).map(|k| [0, 4, 8, 12].map(|o| f32_at(keys, 16 * k + o))).collect();
    let mut floats: Vec<u32> = (0x10..0x20).step_by(4).map(|o| word(this, o)).collect();
    floats.push(word(this, 0x30));
    floats.extend(samples.iter().flatten().map(|f| f.to_bits()));
    let up = [0x10, 0x14, 0x18, 0x1c].map(|o| f32_at(this, o));
    (ReferenceFrame { up, duration: f32_at(this, 0x30), samples }, floats)
}

/// `0x9F3600`: the frame at a time. Branch counts: the last sample (time at or past the duration), the first (time below zero),
/// the blend (every other time, NaN included).
#[test]
fn fn_009f3600_reference_frame_at() {
    let v = load(FN_9F3600, "0x009f3600");
    all_returned(&v.cases);
    let (mut last, mut first, mut blend, mut nan_time) = (0usize, 0usize, 0usize, 0usize);
    for case in &v.cases {
        let (frame, mut floats) = frame_of(&case.inputs[0], &case.inputs[3]);
        let time = case.input_f32(1);
        floats.push(time.to_bits());
        let snan = snan_row(&floats);
        if time >= frame.duration {
            last += 1;
        } else if time < 0.0 {
            first += 1;
        } else {
            blend += 1;
        }
        nan_time += usize::from(time.is_nan());
        let rust = frame.at(time).unwrap_or_else(|e| panic!("case {}: {e}", case.index));
        same_pose(&format!("case {} time {:#010x}", case.index, time.to_bits()), &case.outputs[0], &rust, snan);
    }
    assert!(last >= 20 && first >= 20 && blend >= 100 && nan_time >= 1, "branches: {last} {first} {blend} {nan_time}");
}
