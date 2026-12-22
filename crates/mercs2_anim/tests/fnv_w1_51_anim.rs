//! Lane `w1_51_anim`: the exe functions of this lane checked against their own bytes. Each `fn_vectors/<va>.yaml`
//! is run by `mercs2_probe fn-vectors` on `mercs2_unpacked.exe`; the `.vec` file it wrote is read here and fed to the
//! port's own items, and every captured output is compared bit for bit.

mod support {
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

    /// The little-endian word at `off` of a buffer.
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

    /// The bits of a float with its top mantissa bit set when it is a NaN (the quieting a real x87 does at a load).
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
}

use mercs2_anim::graph::{
    draw_playback_rate, event_window, Blend, BoneTable, ClipEvent, ClipEventQueue, GlobalSrt, Sampler, SamplerClip, Track,
    ADVANCE_EVENTS, ADVANCE_LOOP, WEIGHT_EPSILON,
};
use mercs2_anim::pose::{
    quat_angle, quat_normalize, quat_perpendicular, quat_set_mul, quat_shortest_rotation, quat_shortest_rotation_damped,
    qs_transform_position, skeleton_reference_local,
};
use mercs2_anim::bone_controllers::{DoorController, DoorMessage};
use mercs2_formats::fn_vectors::End;
use support::{all_returned, f32_at, load, same_f32, snan_row, word};

const FN_744460: &str = include_str!("fn_vectors/00744460.vec");
const FN_745640: &str = include_str!("fn_vectors/00745640.vec");
const FN_738360: &str = include_str!("fn_vectors/00738360.vec");
const FN_7383C0: &str = include_str!("fn_vectors/007383c0.vec");
const FN_41F090: &str = include_str!("fn_vectors/0041f090.vec");
const FN_744390: &str = include_str!("fn_vectors/00744390.vec");
const FN_7385A0: &str = include_str!("fn_vectors/007385a0.vec");
const FN_423EB0: &str = include_str!("fn_vectors/00423eb0.vec");
const FN_88D960: &str = include_str!("fn_vectors/0088d960.vec");
const FN_67AF20: &str = include_str!("fn_vectors/0067af20.vec");
const FN_745680: &str = include_str!("fn_vectors/00745680.vec");
const FN_423F80: &str = include_str!("fn_vectors/00423f80.vec");
const FN_88EC30: &str = include_str!("fn_vectors/0088ec30.vec");
const FN_745600: &str = include_str!("fn_vectors/00745600.vec");
const FN_743950: &str = include_str!("fn_vectors/00743950.vec");
const FN_825B90: &str = include_str!("fn_vectors/00825b90.vec");
const FN_87C1C0: &str = include_str!("fn_vectors/0087c1c0.vec");
const FN_886040: &str = include_str!("fn_vectors/00886040.vec");
const FN_683530: &str = include_str!("fn_vectors/00683530.vec");
const FN_683C40: &str = include_str!("fn_vectors/00683c40.vec");

/// `0x744460` (the GlobalSRT node init entry, with its jump into the body at `0x744479`): the node's bone, yaw, lean,
/// offset, saved transform and counter after the call, against the port's `GlobalSrt::init`. Covers every write of the
/// exe except the flag byte at `+0x1C` (`&= 0x87`), which no Rust item of `GlobalSrt` holds; the function stays open
/// for that byte. The captured key `0x0245D88C` is the port's `GlobalSrt::BONE_HASH`.
#[test]
fn fn_744460_init_all_but_flag_byte() {
    let v = load(FN_744460, "0x00744460");
    assert_eq!(v.cases.len(), 12, "the spec's twelve cases");
    all_returned(&v.cases);
    // The cases reach both outcomes of the probe: the key found (eight cases) and missing (four).
    let found = v.cases.iter().filter(|c| word(&c.inputs[1], 36) != word(&c.outputs[0], 40)).count();
    assert_eq!(found, 8, "the cases that find the key");
    for case in &v.cases {
        let node_in = &case.inputs[0];
        let req = &case.inputs[1];
        let count = word(req, 20) as usize;
        let missing = word(req, 36);
        let hashes: Vec<u32> = (0..count).map(|i| word(&case.inputs[2], 4 * i)).collect();
        let values: Vec<u32> = (0..count).map(|i| word(&case.inputs[3], 4 * i)).collect();
        let bones = BoneTable::new(hashes, values, missing).expect("a bone table of equal slot arrays");
        let float_words: Vec<u32> =
            [44usize, 48, 52, 64, 68, 72, 80, 84, 88, 92].iter().map(|&off| word(node_in, off)).collect();
        let snan = snan_row(&float_words);
        let mut srt = GlobalSrt {
            bone: word(node_in, 40) as usize,
            yaw: f32_at(node_in, 44),
            lean: f32_at(node_in, 48),
            y_offset: f32_at(node_in, 52),
            saved_translation: [f32_at(node_in, 64), f32_at(node_in, 68), f32_at(node_in, 72)],
            saved_rotation: [f32_at(node_in, 80), f32_at(node_in, 84), f32_at(node_in, 88), f32_at(node_in, 92)],
            counter: word(node_in, 76),
        };
        srt.init(&bones);

        let out = &case.outputs[0];
        let what = format!("case {}", case.index);
        assert_eq!(word(out, 40), srt.bone as u32, "{what}: the bone");
        same_f32(&format!("{what}: yaw"), word(out, 44), srt.yaw.to_bits(), snan);
        same_f32(&format!("{what}: lean"), word(out, 48), srt.lean.to_bits(), snan);
        same_f32(&format!("{what}: y offset"), word(out, 52), srt.y_offset.to_bits(), snan);
        for (i, off) in [64usize, 68, 72].into_iter().enumerate() {
            same_f32(&format!("{what}: saved translation {i}"), word(out, off), srt.saved_translation[i].to_bits(), snan);
        }
        for (i, off) in [80usize, 84, 88, 92].into_iter().enumerate() {
            same_f32(&format!("{what}: saved rotation {i}"), word(out, off), srt.saved_rotation[i].to_bits(), snan);
        }
        assert_eq!(word(out, 76), srt.counter, "{what}: the counter");
        assert_eq!(case.outputs[1], GlobalSrt::BONE_HASH.to_le_bytes(), "{what}: the key global 0x0245D88C");
    }
}

/// `0x745640` (`Sampler::SetRate`): the rate `+0x34` and its reciprocal `+0x38` (`1.0 / rate`, single precision) are
/// what the port's `Sampler::set_rate` stores; the exe writes nothing else.
#[test]
fn fn_745640_set_rate() {
    let v = load(FN_745640, "0x00745640");
    all_returned(&v.cases);
    for case in &v.cases {
        let self_in = &case.inputs[0];
        let rate_in = word(&case.inputs[1], 0);
        let snan = snan_row(&[word(self_in, 48), word(self_in, 52), word(self_in, 56), rate_in]);
        let mut s = Sampler::new();
        s.time = f32_at(self_in, 48);
        s.rate = f32_at(self_in, 52);
        s.inv_rate = f32_at(self_in, 56);
        s.set_rate(f32::from_bits(rate_in));
        let out = &case.outputs[0];
        let what = format!("case {}", case.index);
        same_f32(&format!("{what}: the time (+0x30) is not written"), word(out, 48), s.time.to_bits(), snan);
        same_f32(&format!("{what}: the rate (+0x34)"), word(out, 52), s.rate.to_bits(), snan);
        same_f32(&format!("{what}: the reciprocal (+0x38)"), word(out, 56), s.inv_rate.to_bits(), snan);
    }
}

/// `0x738360` (`Track::FadeIn`): the fade progress `+0x08`, rate `+0x0C`, eased weight `+0x10` and flag byte `+0x1E`
/// the exe writes, against the port's `Track::fade_in`. Both branches are reached: the instant one (duration under the
/// epsilon, which the exe reads from `[0x00B977F8]`, asserted to be the port's `WEIGHT_EPSILON`) and the fading one.
#[test]
fn fn_738360_fade_in() {
    let v = load(FN_738360, "0x00738360");
    all_returned(&v.cases);
    let (mut instant, mut fading) = (0usize, 0usize);
    for case in &v.cases {
        let self_in = &case.inputs[0];
        let dur_in = word(&case.inputs[1], 0);
        let what = format!("case {}", case.index);
        assert_eq!(word(&case.outputs[1], 0), WEIGHT_EPSILON.to_bits(), "{what}: [0x00B977F8] is WEIGHT_EPSILON");
        let duration = f32::from_bits(dur_in);
        if WEIGHT_EPSILON > duration {
            instant += 1;
        } else {
            fading += 1;
        }
        let snan = snan_row(&[word(self_in, 8), word(self_in, 12), word(self_in, 16), dur_in]);
        let mut t = Track {
            source: None,
            progress: f32_at(self_in, 8),
            rate: f32_at(self_in, 12),
            eased: f32_at(self_in, 16),
            weight: 0.0,
            mask: None,
            flags: self_in[30],
            owner: 0,
        };
        t.fade_in(duration);
        let out = &case.outputs[0];
        same_f32(&format!("{what}: progress (+0x08)"), word(out, 8), t.progress.to_bits(), snan);
        same_f32(&format!("{what}: rate (+0x0C)"), word(out, 12), t.rate.to_bits(), snan);
        same_f32(&format!("{what}: eased (+0x10)"), word(out, 16), t.eased.to_bits(), snan);
        assert_eq!(out[30], t.flags, "{what}: the flag byte (+0x1E)");
    }
    assert!(instant >= 1 && fading >= 1, "the cases reach both branches: instant {instant}, fading {fading}");
}

/// `0x41F090` (`quat_angle`), the branch with `|w| >= 1` only (partial: the function stays open). For `|w| < 1` and NaN
/// the exe calls the CRT's `__libm_sse2_acos` (MSVCR80.dll, through the import at `0x00A74B66`), which the harness
/// reports as `left`; those rows are checked to be exactly the rows that leave. Every other row returns st0 = +0 (the
/// exe's `FADD st0,st0` of the zeroed value), and the port's `quat_angle` gives +0.0 there.
#[test]
fn fn_41f090_angle_w_at_least_one() {
    let v = load(FN_41F090, "0x0041f090");
    let (mut left, mut returned) = (0usize, 0usize);
    for case in &v.cases {
        let q_in = &case.inputs[0];
        let (x, y, z, w) = (f32_at(q_in, 0), f32_at(q_in, 4), f32_at(q_in, 8), f32_at(q_in, 12));
        let what = format!("case {}", case.index);
        if w.is_nan() || w.abs() < 1.0 {
            left += 1;
            assert_eq!(case.end, End::Left, "{what}: |w| < 1 or NaN calls acos");
        } else {
            returned += 1;
            assert_eq!(case.end, End::Returned, "{what}: |w| >= 1 returns");
            assert_eq!(case.outputs[0], vec![0u8; 10], "{what}: st0 is +0 (10-byte extended)");
            assert_eq!(quat_angle([x, y, z, w]).to_bits(), 0, "{what}: the port's quat_angle at |w| >= 1");
        }
    }
    assert!(left >= 1 && returned >= 1, "the cases reach both sides: left {left}, returned {returned}");
}

/// `0x744390` (the GlobalSRT node constructor), the transform fields it zeroes: yaw, lean, y offset, the saved translation
/// and the saved rotation (0, 0, 0, 1), against `GlobalSrt::new`. Partial, so the function stays open: not compared are the
/// bone (the exe writes 0 at `+0x28` whatever its owner word; the port's `new(bone)` stores its argument), the owner word
/// at `+0x24` (no Rust field), the counter (the exe adds 1 to the counter it is given; `new` gives 1) and the flag byte at
/// `+0x1C` (`&= 0x80`, no Rust field).
#[test]
fn fn_744390_ctor_transform_fields_only() {
    let v = load(FN_744390, "0x00744390");
    all_returned(&v.cases);
    let fresh = GlobalSrt::new(0);
    for case in &v.cases {
        let out = &case.outputs[0];
        let what = format!("case {}", case.index);
        same_f32(&format!("{what}: yaw (+0x2C)"), word(out, 44), fresh.yaw.to_bits(), false);
        same_f32(&format!("{what}: lean (+0x30)"), word(out, 48), fresh.lean.to_bits(), false);
        same_f32(&format!("{what}: y offset (+0x34)"), word(out, 52), fresh.y_offset.to_bits(), false);
        for (i, off) in [64usize, 68, 72].into_iter().enumerate() {
            same_f32(&format!("{what}: saved translation {i}"), word(out, off), fresh.saved_translation[i].to_bits(), false);
        }
        for (i, off) in [80usize, 84, 88, 92].into_iter().enumerate() {
            same_f32(&format!("{what}: saved rotation {i}"), word(out, off), fresh.saved_rotation[i].to_bits(), false);
        }
    }
}

/// `0x745600` (`Sampler::SetTime` in local units): `time = rate * x`, clamped to the clip's duration. The exe reads the
/// duration through the asset (`+0x28`) and its clip object (`asset +0x1C`, duration `+0x0C`); the port's `clip` is that
/// clip, so the test builds the `SamplerClip` from the clip object's duration. A NaN on either side is not clamped
/// (`COMISS` then `JBE`), as the port's `>` comparison gives.
#[test]
fn fn_745600_set_local_time() {
    let v = load(FN_745600, "0x00745600");
    all_returned(&v.cases);
    for case in &v.cases {
        let self_in = &case.inputs[0];
        let x_in = word(&case.inputs[1], 0);
        let clip_obj = &case.inputs[3];
        let snan = snan_row(&[word(self_in, 48), word(self_in, 52), word(self_in, 56), x_in, word(clip_obj, 12)]);
        let mut s = Sampler::new();
        s.clip = Some(SamplerClip {
            hash: 0,
            duration: f32_at(clip_obj, 12),
            root_speed: 0.0,
            events: Vec::new(),
            track_bones: Vec::new(),
        });
        s.time = f32_at(self_in, 48);
        s.rate = f32_at(self_in, 52);
        s.inv_rate = f32_at(self_in, 56);
        s.set_local_time(f32::from_bits(x_in)).expect("a sampler with a clip");
        let out = &case.outputs[0];
        let what = format!("case {}", case.index);
        same_f32(&format!("{what}: the time (+0x30)"), word(out, 48), s.time.to_bits(), snan);
        same_f32(&format!("{what}: the rate (+0x34) is not written"), word(out, 52), s.rate.to_bits(), snan);
    }
}

/// `0x743950` (`FUN_00743950`, the playback rate draw): `min` when the range is a point (`min == max`, ordered), else
/// `min + (max - min) * (perm[(guid ^ clip) & 7] * (1/7))`, in single precision, the order the exe's MULSS/ADDSS chain
/// uses. The eight table entries are each reached (cases `guid` 0..7), as are the point case and the NaN and reversed
/// ranges that take the body. The exe's `[0x00BEABFC]` is `1/7` (`0x3E124925`, the port's `RATE_STEP`).
#[test]
fn fn_743950_draw_playback_rate() {
    let v = load(FN_743950, "0x00743950");
    all_returned(&v.cases);
    let (mut point, mut body) = (0usize, 0usize);
    let mut perm_reached = [false; 8];
    for case in &v.cases {
        let guid = word(&case.inputs[0], 0);
        let clip = word(&case.inputs[1], 0);
        let min_bits = word(&case.inputs[2], 0);
        let max_bits = word(&case.inputs[3], 0);
        let what = format!("case {}", case.index);
        assert_eq!(word(&case.outputs[1], 0), 0x3E12_4925, "{what}: [0x00BEABFC] is 1/7");
        let (min, max) = (f32::from_bits(min_bits), f32::from_bits(max_bits));
        if min == max {
            point += 1;
        } else {
            body += 1;
            perm_reached[((guid ^ clip) & 7) as usize] = true;
        }
        let snan = snan_row(&[min_bits, max_bits]);
        let rust = draw_playback_rate(guid, clip, min, max);
        same_f32(&what, word(&case.outputs[0], 0), rust.to_bits(), snan);
    }
    assert!(point >= 1 && body >= 1, "the cases reach the point and the body: point {point}, body {body}");
    assert!(perm_reached.iter().all(|&r| r), "every table entry is reached: {perm_reached:?}");
}

/// `0x7385A0` (`Blend::AddTrack` at weight 1.0), the free-slot branch only (partial: the function stays open). The exe takes
/// the first track whose `0x20` flag bit is clear, fills it as a faded-in track of weight 1.0 with the blend's owner, and
/// returns its address. Checked: that slot's index, its fields (progress, rate, eased, weight, flag byte, owner, source
/// none, mask none) and the appended active entry, against `Blend::add_track(1.0)`. A blend with no free slot (exe
/// returns 0) is checked only for the port's error: the exe also appends that 0 to the active list, which the port does not.
#[test]
fn fn_7385a0_free_slot_branch() {
    let v = load(FN_7385A0, "0x007385a0");
    all_returned(&v.cases);
    let (mut full, mut free) = (0usize, 0usize);
    for case in &v.cases {
        let blend_in = &case.inputs[0];
        let slots_in = &case.inputs[1];
        let blend_out = &case.outputs[0];
        let slots_out = &case.outputs[1];
        let eax = word(&case.outputs[2], 0);
        let what = format!("case {}", case.index);
        let max = blend_in[108] as usize;
        let count = blend_in[109] as usize;
        let owner = word(blend_in, 36);
        let base = word(blend_out, 40);
        let slots: Vec<Track> = (0..max)
            .map(|i| Track {
                source: None,
                progress: 0.0,
                rate: 0.0,
                eased: 0.0,
                weight: 0.0,
                mask: None,
                flags: slots_in[36 * i + 30],
                owner: 0,
            })
            .collect();
        let mut blend = Blend::from_state(slots, Vec::new(), None, owner).expect("a blend with no active tracks");
        let rust = blend.add_track(1.0);
        if eax == 0 {
            full += 1;
            assert!(rust.is_err(), "{what}: no free slot: the port errors (the exe appends a null track)");
            continue;
        }
        free += 1;
        let off = eax.checked_sub(base).unwrap_or_else(|| panic!("{what}: the returned track lies before the array"));
        assert_eq!(off % 36, 0, "{what}: the returned address is a track's");
        let idx = (off / 36) as usize;
        assert_eq!(rust, Ok(idx), "{what}: the slot index");
        let o = 36 * idx;
        let t = &blend.slots()[idx];
        same_f32(&format!("{what}: progress (+0x08)"), word(slots_out, o + 8), t.progress.to_bits(), false);
        same_f32(&format!("{what}: rate (+0x0C)"), word(slots_out, o + 12), t.rate.to_bits(), false);
        same_f32(&format!("{what}: eased (+0x10)"), word(slots_out, o + 16), t.eased.to_bits(), false);
        same_f32(&format!("{what}: weight (+0x14)"), word(slots_out, o + 20), t.weight.to_bits(), false);
        assert_eq!(slots_out[o + 30], t.flags, "{what}: the flag byte (+0x1E)");
        assert_eq!(word(slots_out, o + 32), owner, "{what}: the owner (+0x20)");
        assert_eq!(word(slots_out, o + 4), 0, "{what}: the source is none");
        assert_eq!(word(slots_out, o + 24), 0, "{what}: the mask is none");
        assert_eq!(blend_out[109] as usize, count + 1, "{what}: the active count (+0x6D) grows by one");
        assert_eq!(word(blend_out, 44 + 4 * count), eax, "{what}: the active entry is the track");
    }
    assert!(full >= 1 && free >= 1, "the cases reach both outcomes: full {full}, free {free}");
}

/// `0x423EB0` (`quat_normalize`): the four lanes scaled by `1 / sqrt(n)`, `n` the sum of squares in the exe's order, and
/// factor 0 when `n` is zero. Every lane is compared bit for bit against the port's `quat_normalize`; the zero, unit and
/// NaN branches are each reached.
#[test]
fn fn_423eb0_quat_normalize() {
    let v = load(FN_423EB0, "0x00423eb0");
    all_returned(&v.cases);
    let (mut zero, mut unit, mut nan) = (0usize, 0usize, 0usize);
    for case in &v.cases {
        let q_in = &case.inputs[0];
        let bits = [word(q_in, 0), word(q_in, 4), word(q_in, 8), word(q_in, 12)];
        let q = bits.map(f32::from_bits);
        let n = ((q[0] * q[0] + q[1] * q[1]) + q[2] * q[2]) + q[3] * q[3];
        if n == 0.0 {
            zero += 1;
        } else if n.is_nan() {
            nan += 1;
        } else {
            unit += 1;
        }
        let snan = snan_row(&bits);
        let out = quat_normalize(q);
        for (i, lane) in out.iter().enumerate() {
            same_f32(&format!("case {}: lane {i}", case.index), word(&case.outputs[0], 4 * i), lane.to_bits(), snan);
        }
    }
    assert!(zero >= 1 && unit >= 1 && nan >= 1, "the cases reach the zero, unit and NaN branches: {zero}, {unit}, {nan}");
}

/// `0x88D960` (`quat_perpendicular`, thiscall: the output through ecx, the input pointer on the stack): the axis `c` with
/// `c[j] = v[k]`, `c[k] = -v[j]`, scaled by `1 / sqrt(n)` with `w = +0`, against the port's `quat_perpendicular`. Partial, so
/// the function stays open: the rows whose sum of squares is zero return and are compared lane by lane (the zero factor,
/// the j/k selection and the signs of zero). A nonzero sum takes the normalisation's sqrt through the CRT import
/// `MSVCR80.dll!_CIsqrt` (`0x9EE730`), which the harness reports as `left`; those rows are checked to be exactly the rows
/// that leave, where the port's axis is nonzero.
#[test]
fn fn_88d960_quat_perpendicular_zero_sum_rows() {
    let v = load(FN_88D960, "0x0088d960");
    let (mut returned, mut left) = (0usize, 0usize);
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let input = &case.inputs[1];
        let (x, y, z) = (f32_at(input, 0), f32_at(input, 4), f32_at(input, 8));
        match case.end {
            End::Returned => {
                returned += 1;
                let snan = snan_row(&[word(input, 0), word(input, 4), word(input, 8)]);
                let rust = quat_perpendicular([x, y, z, 0.0]);
                for (i, lane) in rust.iter().enumerate() {
                    same_f32(&format!("{what}: lane {i}"), word(&case.outputs[0], 4 * i), lane.to_bits(), snan);
                }
            }
            End::Left => {
                left += 1;
                assert!(case.detail.contains("MSVCR80.dll!_CIsqrt"), "{what}: leaves at the sqrt import, not {}", case.detail);
                assert!(
                    quat_perpendicular([x, y, z, 0.0]).iter().any(|&lane| lane != 0.0),
                    "{what}: the port's axis is nonzero where the exe takes the sqrt"
                );
            }
            other => panic!("{what} ended {other:?}"),
        }
    }
    assert!(returned >= 1 && left >= 1, "the cases reach both sides: returned {returned}, left {left}");
}

/// `0x67AF20` (`event_window`, stdcall, no calls): the events a step passes over, written by the exe as addresses into the
/// clip's event array. Each address is mapped back to its index (`(address - array) / 12`) and the event there is compared
/// with the port's `event_window` result, in order; the count (EAX) is compared too. The asset's duration is 4.0 and the
/// events are fixed in the spec, so the test reads both from the case's own buffers. The step is XMM3 (the exe's input).
#[test]
fn fn_67af20_event_window() {
    let v = load(FN_67AF20, "0x0067af20");
    all_returned(&v.cases);
    let (mut empty, mut nonempty, mut wrapped, mut capped) = (0usize, 0usize, 0usize, 0usize);
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let clip = &case.inputs[0];
        let asset = &case.inputs[1];
        let events_in = &case.inputs[2];
        let count = word(clip, 36) as usize;
        let base = word(clip, 40);
        let duration = f32_at(asset, 12);
        assert_eq!(duration.to_bits(), 4.0f32.to_bits(), "{what}: the spec's duration");
        let time = f32_at(&case.inputs[3], 0);
        let step = f32_at(&case.inputs[4], 0);
        let looped = word(&case.inputs[6], 0) != 0;
        let events: Vec<ClipEvent> = (0..count)
            .map(|i| ClipEvent { time: f32_at(events_in, 12 * i), a: word(events_in, 12 * i + 4), b: word(events_in, 12 * i + 8) })
            .collect();
        let rust = event_window(&events, duration, time, step, looped).expect("the spec's duration is positive");
        let n = word(&case.outputs[1], 0) as usize;
        assert_eq!(n, rust.len(), "{what}: the count (EAX)");
        if n == 0 {
            empty += 1;
        } else {
            nonempty += 1;
        }
        if looped && step >= duration {
            wrapped += 1;
        }
        if count > 16 {
            assert!(n <= 16, "{what}: the exe returns at most 16 of {count} events");
            if n == 16 {
                capped += 1;
            }
        }
        for (k, ev) in rust.iter().enumerate() {
            let addr = word(&case.outputs[0], 4 * k);
            let off = addr.checked_sub(base).unwrap_or_else(|| panic!("{what}: entry {k} lies before the event array"));
            assert_eq!(off % 12, 0, "{what}: entry {k} is an event's address");
            let idx = (off / 12) as usize;
            assert!(idx < count, "{what}: entry {k} is inside the clip's {count} events");
            assert_eq!(ev.time.to_bits(), events[idx].time.to_bits(), "{what}: entry {k} time");
            assert_eq!((ev.a, ev.b), (events[idx].a, events[idx].b), "{what}: entry {k} payload");
        }
    }
    assert!(empty >= 1 && nonempty >= 1 && wrapped >= 1, "the cases reach empty, nonempty and the looped whole-clip branch: {empty}, {nonempty}, {wrapped}");
    assert!(capped >= 4, "the clips of more than 16 events reach the 16-event limit in the whole-clip, window and wrap scans: {capped}");
}

/// `0x745680` (`Sampler::Advance(dt, flags, guid)`, thiscall, three stack args): the time `rate * dt + time`, the wrapped bit
/// (`+0x40` bit 2) and the end handling, against the port's `Sampler::advance`. Partial, so the function stays open. A window
/// the event block builds (`0x67AF20`, flags bit 1) that is NON-empty calls `0x67BE70`, which reads `fs:[2Ch]` (the TEB's TLS
/// pointer) first: the emulator has no TEB, so those rows fault at `0x67BE7D` and are not compared. Every other row returns,
/// and is compared: the time (`+0x30`) and the flag byte (`+0x40`). The rows that fault are exactly the rows the port's window
/// is non-empty for.
#[test]
fn fn_745680_advance_empty_event_window() {
    let v = load(FN_745680, "0x00745680");
    let (mut returned, mut faulted) = (0usize, 0usize);
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let self_in = &case.inputs[0];
        let clip = &case.inputs[1];
        let asset = &case.inputs[2];
        let events_in = &case.inputs[3];
        let dt = f32_at(&case.inputs[4], 0);
        let flags = word(&case.inputs[5], 0) as u8;
        let guid = word(&case.inputs[6], 0);
        let count = word(clip, 36) as usize;
        let duration = f32_at(asset, 12);
        let time = f32_at(self_in, 48);
        let rate = f32_at(self_in, 52);
        let events: Vec<ClipEvent> = (0..count)
            .map(|i| ClipEvent { time: f32_at(events_in, 12 * i), a: word(events_in, 12 * i + 4), b: word(events_in, 12 * i + 8) })
            .collect();
        let window = event_window(&events, duration, time, rate * dt, flags & ADVANCE_LOOP != 0).expect("a positive duration");
        let window_nonempty = flags & ADVANCE_EVENTS != 0 && !window.is_empty();
        match case.end {
            End::Fault => {
                faulted += 1;
                assert!(window_nonempty, "{what}: faults only where the event window is non-empty");
                assert!(case.detail.contains("0x0067BE7D"), "{what}: the fault is the TLS read in 0x67BE70: {}", case.detail);
            }
            End::Returned => {
                returned += 1;
                assert!(!window_nonempty, "{what}: a non-empty event window does not return");
                let mut s = Sampler::new();
                s.time = time;
                s.rate = rate;
                s.flags = self_in[64];
                s.clip = Some(SamplerClip { hash: 0, duration, root_speed: 0.0, events, track_bones: Vec::new() });
                let mut queue = ClipEventQueue::new();
                s.advance(dt, flags, guid, &mut queue).expect("a positive duration");
                let out = &case.outputs[0];
                same_f32(&format!("{what}: time (+0x30)"), word(out, 48), s.time.to_bits(), false);
                assert_eq!(out[64], s.flags, "{what}: the flag byte (+0x40)");
            }
            other => panic!("{what} ended {other:?}"),
        }
    }
    assert!(returned >= 1 && faulted >= 1, "the cases reach both outcomes: returned {returned}, faulted {faulted}");
}

/// `0x88EC30` (`qs_transform_position`, thiscall: the output through ecx, the transform and the vector on the stack): the
/// translation plus the rotation of the scaled vector, lane by lane, against the port's `qs_transform_position(t, v)`. No
/// calls, so every row returns; the pose's translation, rotation and scale lanes are read at `+0x00`, `+0x10` and `+0x20`.
#[test]
fn fn_88ec30_qs_transform_position() {
    let v = load(FN_88EC30, "0x0088ec30");
    all_returned(&v.cases);
    let lanes = |b: &[u8], off: usize| [0usize, 4, 8, 12].map(|k| word(b, off + k));
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let t_in = &case.inputs[1];
        let v_in = &case.inputs[2];
        let (tr, rot, sc, vec) = (lanes(t_in, 0), lanes(t_in, 16), lanes(t_in, 32), lanes(v_in, 0));
        let bits: Vec<u32> = tr.iter().chain(rot.iter()).chain(sc.iter()).chain(vec.iter()).copied().collect();
        let snan = snan_row(&bits);
        let pose = mercs2_anim::graph::BonePose {
            translation: tr.map(f32::from_bits),
            rotation: rot.map(f32::from_bits),
            scale: sc.map(f32::from_bits),
        };
        let r = qs_transform_position(&pose, vec.map(f32::from_bits));
        for (i, lane) in r.iter().enumerate() {
            same_f32(&format!("{what}: lane {i}"), word(&case.outputs[0], 4 * i), lane.to_bits(), snan);
        }
    }
}

/// `0x825B90` (`skeleton_reference_local`, stdcall with the translation and the rotation as its two stack pointers, the
/// matrix through eax, a scratch through edi): the translation's three floats and the rotation's four, against the port's
/// `skeleton_reference_local`. Every row returns (the lengths are the in-exe `fsqrt` at `0x401740`), and every lane is
/// compared bit for bit. The exe writes no fourth translation lane, so it is not compared. The function has no branch of
/// its own; its rotation is `0x8231D0` of the scaled matrix, which has four (trace above 0, else the largest diagonal 0, 1
/// or 2): the test counts, from the rows' own inputs, that each of the four is reached by a finite row.
/// Partial, so the function stays open: the rows with a NaN among the 16 matrix floats are NOT compared (they are counted
/// and kept in the vectors file); see the `OPEN 0x00825B90` block below the test.
#[test]
fn fn_825b90_skeleton_reference_local_rows_without_nan_input() {
    let v = load(FN_825B90, "0x00825b90");
    all_returned(&v.cases);
    let mut branch_reached = [false; 4];
    let mut nan_rows = 0usize;
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let m_bits: [u32; 16] = std::array::from_fn(|i| word(&case.inputs[2], 4 * i));
        if m_bits.iter().any(|&b| f32::from_bits(b).is_nan()) {
            nan_rows += 1;
            continue;
        }
        let m: [f64; 16] = m_bits.map(|b| f64::from(f32::from_bits(b)));
        let len = |r: usize| (m[4 * r] * m[4 * r] + m[4 * r + 1] * m[4 * r + 1] + m[4 * r + 2] * m[4 * r + 2]).sqrt();
        let n: Vec<f64> = (0..3).flat_map(|r| (0..3).map(move |c| (r, c))).map(|(r, c)| m[4 * r + c] / len(r)).collect();
        if n.iter().all(|x| x.is_finite()) {
            // `n` holds the three scaled rows' first three lanes, row-major: the diagonal is 0, 4, 8.
            let (d0, d1, d2) = (n[0], n[4], n[8]);
            let branch = if d0 + d1 + d2 > 0.0 {
                3
            } else {
                let mut i = if d1 > d0 { 1 } else { 0 };
                if d2 > [d0, d1, d2][i] {
                    i = 2;
                }
                i
            };
            branch_reached[branch] = true;
        }
        let snan = snan_row(&m_bits);
        let pose = skeleton_reference_local(&m_bits.map(f32::from_bits));
        for i in 0..3 {
            same_f32(&format!("{what}: translation {i}"), word(&case.outputs[0], 4 * i), pose.translation[i].to_bits(), snan);
        }
        for i in 0..4 {
            same_f32(&format!("{what}: rotation {i}"), word(&case.outputs[1], 4 * i), pose.rotation[i].to_bits(), snan);
        }
    }
    assert!(branch_reached.iter().all(|&r| r), "the rows reach the trace and the three diagonal branches of 0x8231D0: {branch_reached:?}");
    assert!(nan_rows >= 1, "the vectors keep the NaN-input rows of the OPEN block below: {nan_rows}");
}

// OPEN 0x00825B90: a NaN among the matrix floats gives a NaN of the other sign. Case 17 of `fn_vectors/00825b90.vec`: m0 =
// 0x7FC00000 (a quiet NaN), every other float 0 (the other two rows have length 0, so their scale is inf and their lanes
// 0 * inf). The exe's rotation lane 1 is 0x7FC00000; the port's `skeleton_reference_local` gives 0xFFC00000 there (lanes 0, 2,
// 3 agree). The same on case 18 (m0 = 0x7FA00000, a signalling NaN: exe 0x7FE00000, port 0xFFE00000 after the quieting) and
// on the rows that put a quiet or a signalling NaN in any one of m0..m15 (cases 31, 32, 45, 46, ..., 241, 242). Where it
// comes from (INFERRED, not run): the port's `mercs2_core::d3dx::matrix_to_quaternion` (d3dx.rs:50-52, 65-66) writes
// `neg_zero - (..) * k`; the exe does `SUBSS` from -0 at 0x8231D0, which hands a NaN operand back unchanged, where a
// compiled `-0.0 - x` may be a sign flip (`fneg`). The port code is not changed here.

/// `0x87C1C0` (`quat_shortest_rotation`, thiscall with the output through ecx and two direction pointers on the stack).
/// Partial, so the function stays open: the general and perpendicular paths' values are not compared.
/// Only the identity exit returns in the harness: the dot above `0.99999` writes `(0, 0, 0, 1)`, and every other row
/// reaches `_CIsqrt` (`0x9EE730`, an import the emulator does not run), so those rows end `left` at `_CIsqrt`. The returned
/// rows are compared bit for bit; the left rows must end at `_CIsqrt` and the port must leave the identity branch too.
#[test]
fn fn_87c1c0_quat_shortest_rotation_identity_branch() {
    let v = load(FN_87C1C0, "0x0087c1c0");
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let from_bits = [word(&case.inputs[0], 0), word(&case.inputs[0], 4), word(&case.inputs[0], 8)];
        let to_bits = [word(&case.inputs[1], 0), word(&case.inputs[1], 4), word(&case.inputs[1], 8)];
        let from = [f32::from_bits(from_bits[0]), f32::from_bits(from_bits[1]), f32::from_bits(from_bits[2]), 0.0];
        let to = [f32::from_bits(to_bits[0]), f32::from_bits(to_bits[1]), f32::from_bits(to_bits[2]), 0.0];
        let r = quat_shortest_rotation(from, to);
        match case.end {
            End::Returned => {
                let bits: Vec<u32> = from_bits.iter().chain(to_bits.iter()).copied().collect();
                let snan = snan_row(&bits);
                for (i, lane) in r.iter().enumerate() {
                    same_f32(&format!("{what}: lane {i}"), word(&case.outputs[0], 4 * i), lane.to_bits(), snan);
                }
            }
            End::Left => {
                assert!(case.detail.contains("_CIsqrt"), "{what}: left somewhere other than _CIsqrt: {}", case.detail);
                assert_ne!(r, [0.0, 0.0, 0.0, 1.0], "{what}: the exe takes the general branch, the port the identity one");
            }
            other => panic!("{what}: unexpected end {other:?}"),
        }
    }
}

/// `0x886040` (`quat_shortest_rotation_damped`, thiscall: the gain as a float on the stack, the two directions as stack
/// pointers, the output through ecx). Partial, so the function stays open: as `0x87C1C0`, only the identity exit returns in
/// the harness (compared bit for bit); every other row (the general and the perpendicular paths) reaches `_CIsqrt`
/// (`0x9EE730`, an import), ends `left` there, and is checked only to end at `_CIsqrt`: its values are not compared.
#[test]
fn fn_886040_quat_shortest_rotation_damped_identity_branch() {
    let v = load(FN_886040, "0x00886040");
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let gain = case.input_f32(0);
        let from_bits = [word(&case.inputs[1], 0), word(&case.inputs[1], 4), word(&case.inputs[1], 8)];
        let to_bits = [word(&case.inputs[2], 0), word(&case.inputs[2], 4), word(&case.inputs[2], 8)];
        let from = [f32::from_bits(from_bits[0]), f32::from_bits(from_bits[1]), f32::from_bits(from_bits[2]), 0.0];
        let to = [f32::from_bits(to_bits[0]), f32::from_bits(to_bits[1]), f32::from_bits(to_bits[2]), 0.0];
        match case.end {
            End::Returned => {
                let r = quat_shortest_rotation_damped(gain, from, to);
                let mut bits: Vec<u32> = from_bits.iter().chain(to_bits.iter()).copied().collect();
                bits.push(case.input_u32(0));
                let snan = snan_row(&bits);
                for (i, lane) in r.iter().enumerate() {
                    same_f32(&format!("{what}: lane {i}"), word(&case.outputs[0], 4 * i), lane.to_bits(), snan);
                }
            }
            End::Left => {
                // Not compared: the value past `_CIsqrt` is unknown to the harness. The port's general path may give
                // `(0, 0, 0, 1)` numerically (gain 0: `sqrt(1) = 1`), so no branch claim is made for these rows.
                assert!(case.detail.contains("_CIsqrt"), "{what}: left somewhere other than _CIsqrt: {}", case.detail);
            }
            other => panic!("{what}: unexpected end {other:?}"),
        }
    }
}

/// `0x683530` (`DoorController::update`, thiscall on the controller through ecx, the dt and the entity on the stack). The
/// exe's update writes the clock `+0x34` and the flags `+0x48` and posts messages through `0x4E57D0`. Rows that post end
/// `fault` at the post's TLS read (`0x4E57DD`, the harness has no TEB); those rows are asserted to post on the port side,
/// their values are not captured. Returned rows compare the clock and flags bit for bit and the port posts nothing.
#[test]
fn fn_683530_door_update_returned_rows_clock_and_flags() {
    let v = load(FN_683530, "0x00683530");
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let b = &case.inputs[2];
        let dt = case.input_f32(0);
        let entity = case.input_u32(1);
        let snan = snan_row(&[case.input_u32(0), word(b, 44), word(b, 48), word(b, 52), word(b, 64), word(b, 68)]);
        let mut d = DoorController {
            name: word(b, 20),
            node: 0,
            axis: [0.0; 3],
            angle: 0.0,
            open_time: f32_at(b, 44),
            close_time: f32_at(b, 48),
            t: f32_at(b, 52),
            couple_close: word(b, 56),
            couple_open: word(b, 60),
            couple_open_at: f32_at(b, 64),
            couple_close_at: f32_at(b, 68),
            flags: word(b, 72),
        };
        let mut posts = Vec::new();
        d.update(dt, entity, &mut posts);
        match case.end {
            End::Returned => {
                assert!(posts.is_empty(), "{what}: the port posts where the exe returns without a post");
                let out = &case.outputs[0];
                same_f32(&format!("{what}: clock"), word(out, 52), d.t.to_bits(), snan);
                assert_eq!(word(out, 72), d.flags, "{what}: flags");
            }
            End::Fault => {
                assert!(case.detail.contains("0x004E57DD"), "{what}: fault somewhere other than the post: {}", case.detail);
                assert!(!posts.is_empty(), "{what}: the exe posts and the port does not");
            }
            other => panic!("{what}: unexpected end {other:?}"),
        }
    }
}

/// `0x683C40` (`DoorController::message`, thiscall on the controller through ecx, the message pointer on the stack). The
/// harness runs the lookup `0x520EF0` to NULL on every row (no `RuntimeModelState`), so every row takes the no-post branch
/// and returns (a post would fault at the TLS read). Returned rows compare the flags bit for bit and the port posts nothing.
/// The branches that read a model state (dangling, gone, and the posts) are not reached and not compared: the state
/// comes from the exe's own tables, which the harness does not hold.
#[test]
fn fn_683c40_door_message_no_model_branch() {
    let v = load(FN_683C40, "0x00683c40");
    all_returned(&v.cases);
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let msg_bytes = &case.inputs[0];
        let self_bytes = &case.inputs[1];
        let msg = DoorMessage { kind: word(msg_bytes, 0), entity: word(msg_bytes, 4), name: word(msg_bytes, 8), flag: msg_bytes[12] };
        let mut d = DoorController {
            name: word(self_bytes, 20),
            node: word(self_bytes, 24),
            axis: [0.0; 3],
            angle: 0.0,
            open_time: 0.0,
            close_time: 0.0,
            t: 0.0,
            couple_close: 0,
            couple_open: 0,
            couple_open_at: 0.0,
            couple_close_at: 0.0,
            flags: word(self_bytes, 72),
        };
        let mut posts = Vec::new();
        d.message(&msg, None, &mut posts);
        assert!(posts.is_empty(), "{what}: the port posts on the no-model branch");
        assert_eq!(word(&case.outputs[0], 72), d.flags, "{what}: flags");
    }
}

/// `0x423F80` (`quat_set_mul`, thiscall with the output through ecx and two quaternion pointers on the stack): the product
/// `a * b` lane by lane, against the port's `quat_set_mul(a, b)` (a = stack argument 0, b = argument 1). No calls: every
/// row returns, and every lane is compared bit for bit (signalling-NaN rows quieted on both sides; the invalid-operation
/// pair as the coordinator's rule, see `support`).
#[test]
fn fn_423f80_quat_set_mul() {
    let v = load(FN_423F80, "0x00423f80");
    all_returned(&v.cases);
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let a_bits = [word(&case.inputs[1], 0), word(&case.inputs[1], 4), word(&case.inputs[1], 8), word(&case.inputs[1], 12)];
        let b_bits = [word(&case.inputs[2], 0), word(&case.inputs[2], 4), word(&case.inputs[2], 8), word(&case.inputs[2], 12)];
        let bits: Vec<u32> = a_bits.iter().chain(b_bits.iter()).copied().collect();
        let snan = snan_row(&bits);
        let r = quat_set_mul(a_bits.map(f32::from_bits), b_bits.map(f32::from_bits));
        for (i, lane) in r.iter().enumerate() {
            same_f32(&format!("{what}: lane {i}"), word(&case.outputs[0], 4 * i), lane.to_bits(), snan);
        }
    }
}

/// `0x7383C0` (`Track::FadeOut`): the progress `+0x08`, eased weight `+0x10` (instant only), rate `+0x0C` and flag byte
/// `+0x1E` the exe writes, against the port's `Track::fade_out`. Both branches are reached, as for `fn_738360_fade_in`.
#[test]
fn fn_7383c0_fade_out() {
    let v = load(FN_7383C0, "0x007383c0");
    all_returned(&v.cases);
    let (mut instant, mut fading) = (0usize, 0usize);
    for case in &v.cases {
        let self_in = &case.inputs[0];
        let dur_in = word(&case.inputs[1], 0);
        let what = format!("case {}", case.index);
        assert_eq!(word(&case.outputs[1], 0), WEIGHT_EPSILON.to_bits(), "{what}: [0x00B977F8] is WEIGHT_EPSILON");
        let duration = f32::from_bits(dur_in);
        if WEIGHT_EPSILON > duration {
            instant += 1;
        } else {
            fading += 1;
        }
        let snan = snan_row(&[word(self_in, 8), word(self_in, 12), word(self_in, 16), dur_in]);
        let mut t = Track {
            source: None,
            progress: f32_at(self_in, 8),
            rate: f32_at(self_in, 12),
            eased: f32_at(self_in, 16),
            weight: 0.0,
            mask: None,
            flags: self_in[30],
            owner: 0,
        };
        t.fade_out(duration);
        let out = &case.outputs[0];
        same_f32(&format!("{what}: progress (+0x08)"), word(out, 8), t.progress.to_bits(), snan);
        same_f32(&format!("{what}: rate (+0x0C)"), word(out, 12), t.rate.to_bits(), snan);
        same_f32(&format!("{what}: eased (+0x10)"), word(out, 16), t.eased.to_bits(), snan);
        assert_eq!(out[30], t.flags, "{what}: the flag byte (+0x1E)");
    }
    assert!(instant >= 1 && fading >= 1, "the cases reach both branches: instant {instant}, fading {fading}");
}
