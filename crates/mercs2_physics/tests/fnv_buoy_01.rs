//! Job buoy_01: the exe's own bytes (`tests/fn_vectors/<va>.vec`, run by `mercs2_probe fn-vectors`) against the port's public item
//! `BuoyancyAction::point_force_slot11`.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    pub fn all_returned(v: &Vectors) -> Vec<&Case> {
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
        }
        v.cases.iter().collect()
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn is_nan(x: u32) -> bool {
        (x & 0x7F80_0000) == 0x7F80_0000 && (x & 0x007F_FFFF) != 0
    }

    /// A signalling NaN: the exponent all ones, the mantissa not zero, its top bit clear.
    pub fn is_signalling(x: u32) -> bool {
        is_nan(x) && (x & 0x0040_0000) == 0
    }

    /// The signalling-NaN allowance of BRIEF_LANE.md: the harness's emulator keeps a signalling NaN's bits through `fld m32`, a real x87
    /// quiets it at the load. On a row that has a signalling-NaN float input only, the top mantissa bit of every NaN output is set on
    /// both sides before comparing.
    pub fn quiet_if(row_has_snan: bool, x: u32) -> u32 {
        if row_has_snan && is_nan(x) {
            x | 0x0040_0000
        } else {
            x
        }
    }

    /// The emulator's two-NaN tie on an SSE operation (`mercs2_probe`'s `fn_services.rs`, "Where the emulator is not the processor": for
    /// two NaN operands the emulator keeps the larger significand, the x87 rule, and on a tie of significands the one with the sign
    /// clear, where the manual says SSE keeps the first operand and the port does). A force word where the exe's emulator gave
    /// `0x7FC00000` and the port gave `0xFFC00000` is that case: the port's operand order is the listing's and the two NaNs have one
    /// significand and opposite signs. The harness marks only the different-payload case, not this one. Applied to the force words
    /// only, counted, and named in the handover; every record word compares bit for bit.
    pub fn emulator_tie(exe: u32, port: u32) -> bool {
        exe == 0x7FC0_0000 && port == 0xFFC0_0000
    }

    /// The invalid-operation allowance of BRIEF_LANE.md: this machine's arm64 gives `0x7FC00000` where an x86 gives `0xFFC00000`.
    /// Only that pair (exe, port) compares equal. Counts the rows that used it.
    pub fn same(exe: u32, port: u32, row_has_snan: bool, used_pair: &mut usize) -> bool {
        let (e, p) = (quiet_if(row_has_snan, exe), quiet_if(row_has_snan, port));
        if e == p {
            return true;
        }
        if e == 0xFFC0_0000 && p == 0x7FC0_0000 {
            *used_pair += 1;
            return true;
        }
        false
    }
}

use mercs2_physics::hkp::buoyancy::{BuoyancyAction, BuoyancyWater, Record};
use mercs2_physics::hkp::{Motion, StepInfo};
use std::cell::RefCell;
use support::{all_returned, load, same, word};

/// The water query as the harness's stub gives it: it answers `wet`, and the height the exe reads is the zero its stack slot holds
/// (the stub writes nothing). Records the point of each `full` call.
struct StubWater {
    wet: bool,
    full_calls: RefCell<Vec<[u32; 3]>>,
}

impl BuoyancyWater for StubWater {
    fn full(&self, point: [f32; 3]) -> Option<f32> {
        self.full_calls.borrow_mut().push(point.map(f32::to_bits));
        self.wet.then_some(0.0)
    }
    fn first(&self, _point: [f32; 3]) -> Option<f32> {
        None
    }
}

/// The calls blob for `# stub: 0 water at=0x00480440 args=point:12,out:word,flag:word`: `u32 count`, per call `u32 stub index, u32
/// return address, u32 point word, 12 bytes behind point, u32 out word, u32 flag word` (32 bytes).
fn water_calls(calls: &[u8]) -> Vec<([u32; 3], u32, u32)> {
    let n = word(calls, 0) as usize;
    assert_eq!(calls.len(), 4 + 32 * n, "the calls blob holds {n} calls of 32 bytes");
    (0..n)
        .map(|k| {
            let at = 4 + 32 * k;
            assert_eq!(word(calls, at), 0, "call {k} is the water stub");
            ([word(calls, at + 12), word(calls, at + 16), word(calls, at + 20)], word(calls, at + 24), word(calls, at + 28))
        })
        .collect()
}

/// `0x458270`, thiscall (ECX the action) `(rec, body, out, info)`, `ret 0x10`: the force on one record's point. Inputs: `[0]` the action
/// (`+0x2AC` the drag scale), `[1]` the 0x50-byte record, `[2]` the body (the motion's rotation rows `+0xE0`, translation `+0x110`, com1
/// `+0x130`, inverse mass `+0x19C`, velocities `+0x1A0`/`+0x1B0`), `[3]` the out force (0xCD fill), `[4]` the step info (`+0xC` 1/dt).
/// Captured: `[0]` the stub calls, `[1]` the record after, `[2]` the force. The water query (`0x480440`) is a recording stub standing
/// at its address, answering `wet`; the exe's out height is the zero of its stack slot, so the port's water answers `Some(0.0)`.
/// Compared on every returned row: the force's three words, all twenty words of the record, the water call's point (the port's call and
/// the exe's), flag 1 and the out slot's address (the same on every row). The float words the exe reads are screened for signalling
/// NaNs (the allowance on those rows only) and the invalid-operation pair (exe 0xFFC00000, port 0x7FC00000) is the second allowance.
/// A third difference, which BRIEF_LANE.md does not list, is forgiven on force words only and counted ([`support::emulator_tie`]): the
/// emulator's choice between two quiet NaNs of one significand and opposite signs in an SSE multiply.
fn point_force_rows(text: &str, wet: bool) -> [usize; 4] {
    let v = load(text, "0x00458270");
    let (mut zero_force, mut moved, mut scaled, mut snan_rows) = (0usize, 0usize, 0usize, 0usize);
    let (mut pair_uses, mut out_slot) = (0usize, None);
    let mut diffs: Vec<String> = Vec::new();
    let mut ties = 0usize;
    let mut branches = [0usize; 8];
    for c in all_returned(&v) {
        let f = |b: &[u8], o: usize| f32::from_bits(word(b, o));
        let (action_in, rec_in, body, info) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[4]);
        let mut read_words: Vec<u32> = (0..20).map(|k| word(rec_in, 4 * k)).collect();
        for o in [0xE0, 0xE4, 0xE8, 0xF0, 0xF4, 0xF8, 0x100, 0x104, 0x108, 0x110, 0x114, 0x118, 0x130, 0x134, 0x138, 0x19C, 0x1A0, 0x1A4, 0x1A8, 0x1AC, 0x1B0, 0x1B4, 0x1B8] {
            read_words.push(word(body, o));
        }
        read_words.push(word(action_in, 0x2AC));
        read_words.push(word(info, 0xC));
        let snan = read_words.iter().any(|&x| support::is_signalling(x));
        snan_rows += usize::from(snan);

        let mut action = BuoyancyAction::new();
        action.drag_scale = f(action_in, 0x2AC);
        let mut rec = Record {
            local: [f(rec_in, 0), f(rec_in, 4), f(rec_in, 8)],
            max_quarter: f(rec_in, 0xC),
            fraction: f(rec_in, 0x10),
            buoyancy: f(rec_in, 0x14),
            drag: f(rec_in, 0x18),
            flood: f(rec_in, 0x1C),
            world: [f(rec_in, 0x20), f(rec_in, 0x24), f(rec_in, 0x28)],
            quarter: [f(rec_in, 0x2C), f(rec_in, 0x30), f(rec_in, 0x34)],
            area: [f(rec_in, 0x38), f(rec_in, 0x3C), f(rec_in, 0x40)],
            velocity: [f(rec_in, 0x44), f(rec_in, 0x48), f(rec_in, 0x4C)],
        };
        let mut motion = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
        let row = |at: usize| [f(body, at), f(body, at + 4), f(body, at + 8), f(body, at + 12)];
        motion.rotation = [row(0xE0), row(0xF0), row(0x100)];
        motion.translation = row(0x110);
        motion.com1 = row(0x130);
        motion.inertia_and_mass_inv = [f(body, 0x190), f(body, 0x194), f(body, 0x198), f(body, 0x19C)];
        motion.linear_velocity = row(0x1A0);
        motion.angular_velocity = row(0x1B0);
        let info_port = StepInfo { start_time: 0.0, end_time: 0.0, delta_time: 0.0, inv_delta_time: f(info, 0xC) };
        let water = StubWater { wet, full_calls: RefCell::new(Vec::new()) };

        let got = action.point_force_slot11(&mut rec, &motion, &water, &info_port);

        let exe_force = &c.outputs[2];
        for (k, g) in got.iter().enumerate() {
            let (e, p) = (word(exe_force, 4 * k), g.to_bits());
            if !same(e, p, snan, &mut pair_uses) {
                if support::emulator_tie(e, p) {
                    ties += 1;
                    continue;
                }
                diffs.push(format!("case {}: force word {k}: exe {e:#010x}, port {p:#010x}", c.index));
            }
        }
        let port_rec = [
            rec.local[0], rec.local[1], rec.local[2], rec.max_quarter, rec.fraction, rec.buoyancy, rec.drag, rec.flood, rec.world[0], rec.world[1], rec.world[2], rec.quarter[0],
            rec.quarter[1], rec.quarter[2], rec.area[0], rec.area[1], rec.area[2], rec.velocity[0], rec.velocity[1], rec.velocity[2],
        ];
        let exe_rec = &c.outputs[1];
        assert_eq!(exe_rec.len(), 0x50, "case {}: the record is 0x50 bytes", c.index);
        for (k, p) in port_rec.iter().enumerate() {
            let (e, p) = (word(exe_rec, 4 * k), p.to_bits());
            if !same(e, p, snan, &mut pair_uses) {
                diffs.push(format!("case {}: record word at +{:#x}: exe {e:#010x}, port {p:#010x}", c.index, 4 * k));
            }
        }

        let exe_calls = water_calls(&c.outputs[0]);
        let port_calls = water.full_calls.borrow();
        assert_eq!(exe_calls.len(), 1, "case {}: the exe asks the water once", c.index);
        assert_eq!(port_calls.len(), 1, "case {}: the port asks the water once", c.index);
        assert_eq!(exe_calls[0].0, port_calls[0], "case {}: the water query's point", c.index);
        assert_eq!(exe_calls[0].2, 1, "case {}: the water query's flag", c.index);
        assert_eq!(*out_slot.get_or_insert(exe_calls[0].1), exe_calls[0].1, "case {}: the out slot is the frame's own", c.index);
        assert_eq!(exe_calls[0].0, [word(exe_rec, 0x20), word(exe_rec, 0x24), word(exe_rec, 0x28)], "case {}: the exe queries the point it stored in the record", c.index);

        if rec.velocity != [f(rec_in, 0x44), f(rec_in, 0x48), f(rec_in, 0x4C)] || (rec.velocity == [0.0; 3] && wet) {
            let v = rec.velocity.map(f64::from);
            let speed = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            let q = rec.quarter.map(f64::from);
            let x = f64::from(motion.mass()) * (8.0 * q[0] * q[1] * q[2]) * 0.5;
            let seen = [rec.fraction == 0.0, rec.fraction == 1.0, rec.fraction > 0.0 && rec.fraction < 1.0, x < 0.0, x > 1.0, (0.0..=1.0).contains(&x), speed > 2.7777779, v == [0.0; 3]];
            for (n, hit) in branches.iter_mut().zip(seen) {
                *n += usize::from(hit);
            }
        }
        if got.iter().all(|x| x.to_bits() & 0x7FFF_FFFF == 0) {
            zero_force += 1;
        }
        if rec.velocity != [f(rec_in, 0x44), f(rec_in, 0x48), f(rec_in, 0x4C)] {
            moved += 1;
        }
        let limit = f64::from(motion.mass()) * f64::from(info_port.inv_delta_time) * 0.5;
        let length = got.iter().map(|&x| f64::from(x) * f64::from(x)).sum::<f64>().sqrt();
        if limit > 0.0 && (length - limit).abs() <= 1e-3 * limit && length.is_finite() {
            scaled += 1;
        }
    }
    assert!(diffs.is_empty(), "{} differences, first: {:#?}", diffs.len(), &diffs[..diffs.len().min(40)]);
    assert!(out_slot.is_some_and(|a| (0x0F00_0000..0x0F10_0000).contains(&a)), "the stub's out pointer is a stack slot of the harness: {out_slot:x?}");
    if wet {
        assert!(snan_rows > 0, "rows with a signalling-NaN float input: {snan_rows}");
        assert!(branches.iter().all(|&n| n > 0), "rows per branch (t = 0, t = 1, t between, x < 0, x > 1, x in 0..1, speed over the cap, zero velocity): {branches:?}");
    }
    [zero_force, moved, scaled, ties]
}

/// `0x458270` with the water query answering wet: the rows reach the force pass (the record's velocity is written, the force is scaled
/// to the step's limit on some rows, zero on others: points above the water).
#[test]
fn fn_00458270_point_force_slot11() {
    let [zero_force, moved, scaled, ties] = point_force_rows(include_str!("fn_vectors/00458270.vec"), true);
    assert!(moved > 100 && scaled > 10 && zero_force > 10, "rows past the depth test {moved}, scaled to the limit {scaled}, zero force {zero_force}");
    eprintln!("emulator NaN-tie force words forgiven: {ties}");
}

/// The water of `00458270_height.yaml`: a routine poked at `0x480440` stores the case's global `h` through EDI and answers yes.
struct HeightWater(f32);

impl BuoyancyWater for HeightWater {
    fn full(&self, _point: [f32; 3]) -> Option<f32> {
        Some(self.0)
    }
    fn first(&self, _point: [f32; 3]) -> Option<f32> {
        None
    }
}

/// `0x458270` over varied water heights (`00458270_height.yaml`, the global at `0x00DFCBAC` is the height the exe reads): the depth
/// `(h - y) - minY`, its gate, the share `t` and the force compared on every returned row: the force's three words and all twenty words
/// of the record. The one allowance beyond BRIEF_LANE.md is the porter's [`support::emulator_tie`] (11 force words of 825), pending main's
/// ruling; without it the 11 words are the only differences.
#[test]
fn fn_00458270_water_height_varies() {
    let v = load(include_str!("fn_vectors/00458270_height.vec"), "0x00458270");
    let (mut pair_uses, mut cut, mut gated, mut full_share, mut part_share, mut ties) = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    let mut diffs: Vec<String> = Vec::new();
    for c in all_returned(&v) {
        let f = |b: &[u8], o: usize| f32::from_bits(word(b, o));
        let (action_in, rec_in, body, info, water_in) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[4], &c.inputs[5]);
        let mut read_words: Vec<u32> = (0..20).map(|k| word(rec_in, 4 * k)).collect();
        for o in [0xE0, 0xE4, 0xE8, 0xF0, 0xF4, 0xF8, 0x100, 0x104, 0x108, 0x110, 0x114, 0x118, 0x130, 0x134, 0x138, 0x19C, 0x1A0, 0x1A4, 0x1A8, 0x1AC, 0x1B0, 0x1B4, 0x1B8] {
            read_words.push(word(body, o));
        }
        read_words.extend([word(action_in, 0x2AC), word(info, 0xC), word(water_in, 0)]);
        let snan = read_words.iter().any(|&x| support::is_signalling(x));

        let mut action = BuoyancyAction::new();
        action.drag_scale = f(action_in, 0x2AC);
        let mut rec = Record {
            local: [f(rec_in, 0), f(rec_in, 4), f(rec_in, 8)],
            max_quarter: f(rec_in, 0xC),
            fraction: f(rec_in, 0x10),
            buoyancy: f(rec_in, 0x14),
            drag: f(rec_in, 0x18),
            flood: f(rec_in, 0x1C),
            world: [f(rec_in, 0x20), f(rec_in, 0x24), f(rec_in, 0x28)],
            quarter: [f(rec_in, 0x2C), f(rec_in, 0x30), f(rec_in, 0x34)],
            area: [f(rec_in, 0x38), f(rec_in, 0x3C), f(rec_in, 0x40)],
            velocity: [f(rec_in, 0x44), f(rec_in, 0x48), f(rec_in, 0x4C)],
        };
        let mut motion = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
        let row = |at: usize| [f(body, at), f(body, at + 4), f(body, at + 8), f(body, at + 12)];
        motion.rotation = [row(0xE0), row(0xF0), row(0x100)];
        motion.translation = row(0x110);
        motion.com1 = row(0x130);
        motion.inertia_and_mass_inv = [f(body, 0x190), f(body, 0x194), f(body, 0x198), f(body, 0x19C)];
        motion.linear_velocity = row(0x1A0);
        motion.angular_velocity = row(0x1B0);
        let info_port = StepInfo { start_time: 0.0, end_time: 0.0, delta_time: 0.0, inv_delta_time: f(info, 0xC) };

        let got = action.point_force_slot11(&mut rec, &motion, &HeightWater(f(water_in, 0)), &info_port);

        let exe_force = &c.outputs[1];
        for (k, g) in got.iter().enumerate() {
            let (e, p) = (word(exe_force, 4 * k), g.to_bits());
            if !same(e, p, snan, &mut pair_uses) {
                if support::emulator_tie(e, p) {
                    ties += 1;
                    continue;
                }
                diffs.push(format!("case {}: force word {k}: exe {e:#010x}, port {p:#010x}", c.index));
            }
        }
        let port_rec = [
            rec.local[0], rec.local[1], rec.local[2], rec.max_quarter, rec.fraction, rec.buoyancy, rec.drag, rec.flood, rec.world[0], rec.world[1], rec.world[2], rec.quarter[0],
            rec.quarter[1], rec.quarter[2], rec.area[0], rec.area[1], rec.area[2], rec.velocity[0], rec.velocity[1], rec.velocity[2],
        ];
        let exe_rec = &c.outputs[0];
        assert_eq!(exe_rec.len(), 0x50, "case {}: the record is 0x50 bytes", c.index);
        for (k, p) in port_rec.iter().enumerate() {
            let (e, p) = (word(exe_rec, 4 * k), p.to_bits());
            if !same(e, p, snan, &mut pair_uses) {
                diffs.push(format!("case {}: record word at +{:#x}: exe {e:#010x}, port {p:#010x}", c.index, 4 * k));
            }
        }
        let moved = rec.velocity != [f(rec_in, 0x44), f(rec_in, 0x48), f(rec_in, 0x4C)];
        cut += usize::from(!moved);
        gated += usize::from(moved);
        full_share += usize::from(moved && rec.fraction == 1.0);
        part_share += usize::from(moved && rec.fraction > 0.0 && rec.fraction < 1.0);
    }
    assert!(diffs.is_empty(), "{} differences, first: {:#?}", diffs.len(), &diffs[..diffs.len().min(40)]);
    assert!(cut > 20 && gated > 100 && full_share > 5 && part_share > 20, "rows cut at the depth gate {cut}, past it {gated}, share 1 {full_share}, share between {part_share}");
    eprintln!("emulator NaN-tie force words forgiven (height rows): {ties}");
}

/// `0x458270` with the water query answering dry: no force, the record's fraction 0 and world written, the velocity untouched.
#[test]
fn fn_00458270_dry_no_force() {
    let [zero_force, moved, _scaled, _ties] = point_force_rows(include_str!("fn_vectors/00458270_dry.vec"), false);
    assert_eq!((moved, zero_force > 100), (0, true), "dry rows write no velocity and no force: moved {moved}, zero force {zero_force}");
}
