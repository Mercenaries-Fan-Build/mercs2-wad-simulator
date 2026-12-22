//! The exe's own bytes against the port's public items of `mercs2_population`, for the functions of pass 2 of lanes
//! `w1_47_population`, `w1_48_population` and `w1_49_population`. Each test reads the vectors file
//! `mercs2_probe fn-vectors` wrote for one exe function (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds every row's
//! inputs to the port's item and compares every captured output bit for bit.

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

    /// The cases that returned, and how many did not: the exe's `fault`, `limit`, `left` and `badstack` rows.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The little-endian f32 at `off` of a captured buffer.
    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// The dwords of a 64-byte block the exe reads (a LaneData row or a lanes block), as the port's lane items take them.
    pub fn dwords16(b: &[u8]) -> [u32; 16] {
        std::array::from_fn(|k| word(b, 4 * k))
    }

    /// A float NaN: exponent all ones, mantissa not zero.
    pub fn is_nan_bits(bits: u32) -> bool {
        (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0
    }

    /// A signalling NaN: a NaN whose top mantissa bit is clear.
    pub fn is_signalling_nan_bits(bits: u32) -> bool {
        is_nan_bits(bits) && (bits & 0x0040_0000) == 0
    }

    /// A signalling-NaN row: any float input is a signalling NaN. The harness's emulator keeps such a NaN's bits through
    /// `fld` / `fld m32` where a real x87 with the invalid exception masked (as the game runs) quiets it at the load
    /// (Intel's manual: INFERRED here, nobody has run it on hardware). The port follows the processor, so on such a row
    /// only, the top mantissa bit of every NaN output is set on both sides before comparing.
    pub fn signalling_row(input_float_bits: &[u32]) -> bool {
        input_float_bits.iter().any(|&b| is_signalling_nan_bits(b))
    }

    /// Whether an f32 the exe wrote and the one the port computed are the same bits, or the one pair this lane accepts: an
    /// invalid operation (infinity minus infinity, ...) gives `0xFFC00000` on any x86 processor, the exe's value, and
    /// `0x7FC00000` on the arm64 machine the tests run on, for the same Rust. Nothing else is loosened: any other NaN
    /// payload, or the pair the other way round, is a difference (main, 2026-12-22, BRIEF_LANE.md).
    pub fn same_f32_bits(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

use mercs2_population::adjust::{SpawnerAdjust, ADJUST_GROUPS};
use mercs2_population::PathSpline;
use support::{dwords16, float, load, returned, same_f32_bits, word};

/// `FUN_004DF280` (`eax` = lane, `ecx` = the LaneData row): the type word of lane `|lane|`, 3 above lane 3. The port's
/// item is `mercs2_population::membership::lane_type`. The spec's cases reach the four table entries (lanes 0..3 and
/// -1..-3 through `CDQ/XOR/SUB`), the `JA` to 3 (lane 4, -4, i32 MIN and MAX), and the seeded draws the rest.
#[test]
fn fn_004df280_lane_type() {
    let v = load(include_str!("fn_vectors/004df280.vec"), "0x004df280");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    for c in rows {
        let lanes = dwords16(&c.inputs[1]);
        let lane = word(&c.inputs[0], 0) as i32;
        let got = mercs2_population::membership::lane_type(&lanes, lane).expect("the row holds the four lanes");
        assert_eq!(got, word(&c.outputs[0], 0), "case {}: eax", c.index);
        assert_eq!(c.outputs[1], c.inputs[1], "case {}: the row is not written", c.index);
    }
}

/// `FUN_004E8EB0` (`eax` = the SpawnedUnits object, `edx` = the key): list B gains the key at its count while the count is
/// below the cap word `+0x1024`. The rows hold the cap at 0x200 (the value the capture holds there, see the spec), and the
/// counts 0, 1, 511 (the store) and 512 (the JGE skip). The port's item is `SpawnedUnits::push`, which caps at
/// `SPAWNED_SLOTS` (0x200). Compared: the count word, list B's dwords up to the new count, and the rest of the block
/// unchanged.
#[test]
fn fn_004e8eb0_spawned_push() {
    use mercs2_population::SPAWNED_SLOTS;
    use mercs2_population::SpawnedUnits;
    let v = load(include_str!("fn_vectors/004e8eb0.vec"), "0x004e8eb0");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    for c in rows {
        let input = &c.inputs[0];
        assert_eq!(word(input, 0x1024), SPAWNED_SLOTS as u32, "case {}: the cap the spec holds", c.index);
        let count = word(input, 0x1020) as usize;
        assert!(count <= SPAWNED_SLOTS, "case {}: count {count} is past the cap", c.index);
        let key = word(&c.inputs[1], 0);
        let mut s = SpawnedUnits { b: (0..count).map(|i| word(input, 0x81C + 4 * i)).collect(), ..Default::default() };
        s.push(key);
        let new_count = word(&c.outputs[0], 0x1020) as usize;
        assert_eq!(s.b.len(), new_count, "case {}: the count word", c.index);
        for (i, k) in s.b.iter().enumerate() {
            assert_eq!(*k, word(&c.outputs[0], 0x81C + 4 * i), "case {}: list B slot {i}", c.index);
        }
        // the exe writes list B's slot `count` and the count word only; every other byte of the block keeps its value
        let mut expect = input.to_vec();
        expect[0x1020..0x1024].copy_from_slice(&c.outputs[0][0x1020..0x1024]);
        expect[0x81C + 4 * count..0x81C + 4 * new_count].copy_from_slice(&c.outputs[0][0x81C + 4 * count..0x81C + 4 * new_count]);
        assert_eq!(expect, c.outputs[0], "case {}: the rest of the block is not written", c.index);
    }
}

/// The `SpawnerAdjust` record a 96-byte block holds (the exe's layout: masks at +0..+4, state at +5, chance at +0xD, skip at
/// +0x15, seconds f32 at +0x20, spawn list u32 at +0x40, one entry per group).
fn adjust_of(b: &[u8]) -> SpawnerAdjust {
    let mut a = SpawnerAdjust {
        state_mask: b[0],
        chance_not_active_mask: b[1],
        seconds_per_cycle_mask: b[2],
        spawn_list_mask: b[3],
        skip_mask: b[4],
        ..Default::default()
    };
    for g in 0..ADJUST_GROUPS {
        a.state[g] = b[5 + g];
        a.chance_not_active[g] = b[0xD + g];
        a.skip[g] = b[0x15 + g];
        a.seconds_per_cycle[g] = float(b, 0x20 + 4 * g);
        a.spawn_list[g] = word(b, 0x40 + 4 * g);
    }
    a
}

/// The block the record is, written over `base` (the bytes the record has no field for, the padding at +0x1D..+0x1F, stay).
fn adjust_block(a: &SpawnerAdjust, base: &[u8]) -> Vec<u8> {
    let mut b = base.to_vec();
    b[0] = a.state_mask;
    b[1] = a.chance_not_active_mask;
    b[2] = a.seconds_per_cycle_mask;
    b[3] = a.spawn_list_mask;
    b[4] = a.skip_mask;
    for g in 0..ADJUST_GROUPS {
        b[5 + g] = a.state[g];
        b[0xD + g] = a.chance_not_active[g];
        b[0x15 + g] = a.skip[g];
        b[0x20 + 4 * g..0x24 + 4 * g].copy_from_slice(&a.seconds_per_cycle[g].to_bits().to_le_bytes());
        b[0x40 + 4 * g..0x44 + 4 * g].copy_from_slice(&a.spawn_list[g].to_le_bytes());
    }
    b
}

/// `FUN_004E2CC0` (`ecx` = the stored record, `esi` = the tweak): every mask bit the tweak sets is OR-ed into the record and
/// its group's field copied over. The port's item is `SpawnerAdjust::merge`. Compared: the whole 96-byte record, bit for bit.
/// The seconds floats are copied (FLD/FSTP), not computed: on a row where an input float is a signalling NaN, the top
/// mantissa bit of each NaN output is set on both sides first (the brief's rule for such rows).
#[test]
fn fn_004e2cc0_spawner_adjust_merge() {
    let v = load(include_str!("fn_vectors/004e2cc0.vec"), "0x004e2cc0");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    for c in rows {
        let (dest_in, tweak_in) = (&c.inputs[0], &c.inputs[1]);
        let mut dest = adjust_of(dest_in);
        dest.merge(&adjust_of(tweak_in));
        let have = adjust_block(&dest, dest_in);
        let want = &c.outputs[0];
        let inputs: Vec<u32> = (0..ADJUST_GROUPS).flat_map(|g| [word(dest_in, 0x20 + 4 * g), word(tweak_in, 0x20 + 4 * g)]).collect();
        let sig = support::signalling_row(&inputs);
        assert_eq!(have[..0x20], want[..0x20], "case {}: the masks, state, chance and skip bytes", c.index);
        assert_eq!(have[0x40..], want[0x40..], "case {}: the spawn list", c.index);
        for g in 0..ADJUST_GROUPS {
            let (h, w) = (word(&have, 0x20 + 4 * g), word(want, 0x20 + 4 * g));
            let (h, w) = if sig && support::is_nan_bits(h) && support::is_nan_bits(w) { (h | 0x0040_0000, w | 0x0040_0000) } else { (h, w) };
            assert_eq!(h, w, "case {}: seconds[{g}]", c.index);
        }
        assert_eq!(have[0x1D..0x20], want[0x1D..0x20], "case {}: the padding is not written", c.index);
    }
}

/// `FUN_00503D90` (`eax` = the mode, `[esp+4]` = the stack word; `ret 4`): stores the level word at `[0x00ED27B8]`. The port's
/// item is `mercs2_population::driver::level_word`, which returns the word the exe stores. The rows reach the six jump-table
/// entries (modes 3 to 8), the default path (every other mode) and the word path's 0, 1, 2 and other words.
#[test]
fn fn_00503d90_level_word() {
    let v = load(include_str!("fn_vectors/00503d90.vec"), "0x00503d90");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    for c in rows {
        let mode = word(&c.inputs[0], 0) as i32;
        let word_4c = word(&c.inputs[1], 0) as i32;
        let got = mercs2_population::driver::level_word(mode, word_4c);
        assert_eq!(got, word(&c.outputs[0], 0), "case {}: [0xED27B8]", c.index);
    }
}

/// One f32 the port computed against the exe's bits. On a signalling-NaN row (`sig`) a NaN on both sides gets its top
/// mantissa bit set first (the rule in `support::signalling_row`); the invalid-op pair is `same_f32_bits`.
fn same_bits(port: f32, exe: u32, sig: bool, what: &str) {
    let (mut p, mut e) = (port.to_bits(), exe);
    if sig && support::is_nan_bits(p) && support::is_nan_bits(e) {
        p |= 0x0040_0000;
        e |= 0x0040_0000;
    }
    assert!(same_f32_bits(e, p), "{what}: port 0x{p:08X} exe 0x{e:08X}");
}

/// `FUN_004DC990` (stdcall, `ret 0x14`: the path, the entry matrix, `&point`, `&direction`, `&across`; `xmm0` = t): the road
/// frame at `t`. The exe's `0x461470` (locate) and `0x41BED0` (evaluate) read the path at +0x1C (count), +0x24 (points),
/// +0x28 (chords), +0x30 (tangents) and +0x34 (shares); its D3DX calls are `d3dx9_36.dll` (`libraries:` in the spec).
/// The port's item is `PathSpline::frame`. The path is built from the same count and arrays, `n` points (`n` = the count,
/// 0 for a negative one) and `n - 1` shares. The rows are the counts -1..=16, the explicit clamp, NaN, infinity and
/// signed-zero `t`, zero shares and zero tangents, and a zero matrix.
///
/// Compared bit for bit: the direction and the across on every row, and the point on every row except two kinds, which the
/// test counts. (a) The 12 rows where the point's w is exactly 1: the port's `rcpps(1.0)` is the capture CPU's estimate
/// (`RCPPS_ONE_CAPTURE_CPU`, `mercs2_core::d3dx`, a user decision still open); the exe run in the emulator gives the exact
/// 1.0 (INFERRED from these rows: the exe's point is exactly 5.0 where the port's is one ulp below), so their point differs
/// by an ulp and is not compared. (b) The 2 rows where w is 0 or not finite: the port's transform refuses them
/// ("the divide has no value"), while the exe writes NaN (`rcpps(0)` = +inf, then NaN); the test asserts the exe's NaN and
/// does not run the port on them. Both are the `tested-part` of the job's results file.
#[test]
fn fn_004dc990_path_frame() {
    let v = load(include_str!("fn_vectors/004dc990.vec"), "0x004dc990");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    let (mut rcpps_one_rows, mut degenerate_rows) = (0usize, 0usize);
    for c in rows {
        let path = &c.inputs[0];
        let n = (word(path, 28) as i32).max(0) as usize;
        assert!(n <= 16, "case {}: count {n} is past the rows", c.index);
        let (pts, chords, tans, shares) = (&c.inputs[6], &c.inputs[7], &c.inputs[8], &c.inputs[9]);
        let spline = PathSpline {
            points: (0..n).map(|k| [float(pts, 12 * k), float(pts, 12 * k + 4), float(pts, 12 * k + 8)]).collect(),
            chords: (0..n).map(|k| float(chords, 4 * k)).collect(),
            arcs: Vec::new(),
            tangents: (0..n).map(|k| [float(tans, 12 * k), float(tans, 12 * k + 4), float(tans, 12 * k + 8)]).collect(),
            fractions: (0..n.saturating_sub(1)).map(|k| float(shares, 4 * k)).collect(),
            length: 0.0,
        };
        let matrix: [f32; 16] = std::array::from_fn(|k| float(&c.inputs[1], 4 * k));
        let t = float(&c.inputs[5], 0);
        // the floats the computation reads: the matrix, t, and the path's arrays up to the count
        let mut read: Vec<u32> = (0..16).map(|k| word(&c.inputs[1], 4 * k)).collect();
        read.push(word(&c.inputs[5], 0));
        for k in 0..n {
            read.extend([word(pts, 12 * k), word(pts, 12 * k + 4), word(pts, 12 * k + 8), word(chords, 4 * k)]);
            read.extend([word(tans, 12 * k), word(tans, 12 * k + 4), word(tans, 12 * k + 8)]);
        }
        read.extend((0..n.saturating_sub(1)).map(|k| word(shares, 4 * k)));
        let sig = support::signalling_row(&read);
        // The point goes through D3DXVec3TransformCoord, which divides by w through `rcpps`. Where w is exactly 1 the port
        // takes the capture CPU's estimate of 1.0 (`RCPPS_ONE_CAPTURE_CPU`, 0x3F7FF000); the emulator's `rcpps` is exact
        // (1.0), so such a row's point is not compared (see the test's note on it). Every other point is compared.
        // The point's w (the fourth lane of `D3DXVec3TransformCoord`'s row) is the divisor. Where it is 0 or not finite the
        // port's transform refuses (its "the divide has no value" error, `d3dx::vec3_transform_coord`), and the exe writes
        // NaN: `rcpps(0)` is +inf and the Newton step gives NaN. Those rows are not run through the port: the test asserts
        // the exe's NaN point and counts them.
        let (seg, u) = spline.locate(t);
        let raw = spline.evaluate(seg, u).map(|(p, _)| p).unwrap_or([0.0; 3]);
        let m = &matrix;
        let w = (raw[1] * m[7] + raw[0] * m[3]) + (raw[2] * m[11] + m[15]);
        if w == 0.0 || !w.is_finite() {
            for j in 0..3 {
                assert!(support::is_nan_bits(word(&c.outputs[0], 4 * j)), "case {}: the exe's point is NaN where w is {w}", c.index);
            }
            degenerate_rows += 1;
            continue;
        }
        let frame = spline.frame(&matrix, t).expect("a finite nonzero w divides");
        // The point goes through `rcpps`, which the port models for w = 1 as the capture CPU's estimate 0x3F7FF000
        // (`RCPPS_ONE_CAPTURE_CPU`); the exe in the emulator gives 1.0 there. On w = 1 rows the point is not compared; the
        // direction and the across are, on every row.
        if w == 1.0 {
            rcpps_one_rows += 1;
            // the exe's point on this row is the port's own transform of the evaluated point with the emulator's
            // `rcpps(1.0)` = 1.0; `frame` differs from it only by the capture CPU's constant
            let with_emulator = mercs2_core::d3dx::vec3_transform_coord(raw, &matrix, 0x3F80_0000).expect("w = 1 divides");
            for (j, g) in with_emulator.into_iter().enumerate() {
                same_bits(g, word(&c.outputs[0], 4 * j), sig, &format!("case {} point word {j} with rcpps(1.0) = 1.0", c.index));
            }
        }
        for (k, (buf, got)) in [(&c.outputs[0], frame.point), (&c.outputs[1], frame.direction), (&c.outputs[2], frame.across)].into_iter().enumerate() {
            if k == 0 && w == 1.0 {
                continue;
            }
            for (j, g) in got.into_iter().enumerate() {
                same_bits(g, word(buf, 4 * j), sig, &format!("case {} out {k} word {j}", c.index));
            }
        }
    }
    assert!(rcpps_one_rows > 0, "the rows reach the w = 1 case");
    assert!(degenerate_rows > 0, "the rows reach the w = 0 case");
}

/// The route list object's size (0x1218): the count, the entries, the value array at +0xA10 + 8 and the key array at +0xA10
/// + 0x408.
const ROUTE_LIST_BYTES: usize = 0x1218;
/// The visited key table's slot count (`push 0x100` at 0x4DF859).
const VISITED_SLOTS: usize = 0x100;

/// The route entry the exe's bytes hold at `off` (from, to, road, depth byte, direction byte, heading word).
fn route_entry_at(b: &[u8], off: usize) -> mercs2_population::placer::RouteEntry {
    mercs2_population::placer::RouteEntry {
        from: float(b, off),
        to: float(b, off + 4),
        road: word(b, off + 8),
        b12: b[off + 12],
        dir: b[off + 13],
        heading: u16::from_le_bytes([b[off + 14], b[off + 15]]) as i16,
    }
}

/// The sixteen bytes of a route entry, as the exe writes them.
fn route_entry_bytes(e: &mercs2_population::placer::RouteEntry) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&e.from.to_bits().to_le_bytes());
    out[4..8].copy_from_slice(&e.to.to_bits().to_le_bytes());
    out[8..12].copy_from_slice(&e.road.to_le_bytes());
    out[12] = e.b12;
    out[13] = e.dir;
    out[14..16].copy_from_slice(&(e.heading as u16).to_le_bytes());
    out
}

/// `FUN_004DF820` (`edi` = the route list; road, from, to, depth byte, heading word, direction byte; `ret 0x18`): the
/// route entry add. The port's item is `mercs2_population::routes::add_entry` (made `pub` for this test; it was private).
/// The list block (0x1218 bytes, the exe's object) and the visited key table in it are the input; the exe's captured block
/// and the port's list and table after the call are compared: the return flag, the count word, every entry, every visited
/// key and value slot, the visited count word, and every other byte of the block unchanged. The visited table holds entry
/// addresses in the exe; the sentinel (entry 0, road 0xFFFFFF01, a pointer to the list's +0x10 in slot 1) gives the list's
/// base, so every address maps to its entry index. The rows reach a held road (rewritten in its slot or refused) and the
/// refusal at 0x80 entries.
#[test]
fn fn_004df820_route_add_entry() {
    use mercs2_population::placer::RouteList;
    use mercs2_population::roads::KeyTable;
    use mercs2_population::routes::add_entry;
    let v = load(include_str!("fn_vectors/004df820.vec"), "0x004df820");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    let (mut held, mut refused_at_cap) = (0usize, 0usize);
    for c in rows {
        let input = &c.inputs[0];
        let out = &c.outputs[1];
        assert_eq!(input.len(), ROUTE_LIST_BYTES, "case {}: the list block", c.index);
        let count = word(input, 0) as usize;
        // the sentinel's value is the address of entry 0 (+0x10): the list's base
        let base = word(input, 0xA1C).wrapping_sub(0x10);
        let entries: Vec<_> = (0..count).map(|i| route_entry_at(input, 0x10 + 16 * i)).collect();
        let mut list = RouteList { start: 0.0, length: 0.0, forward: 0, entries, order: Vec::new() };
        let index_of = |addr: u32| -> usize { ((addr.wrapping_sub(base)) / 16 - 1) as usize };
        let slots: Vec<(u32, usize)> = (0..VISITED_SLOTS)
            .map(|s| {
                let key = word(input, 0xE18 + 4 * s);
                (key, if key == 0 { 0 } else { index_of(word(input, 0xA18 + 4 * s)) })
            })
            .collect();
        // the table's count word at +0xA10 (`ADD [ECX],1` in the insert, ECX = edi+0xA10)
        let table_count = word(input, 0xA10) as usize;
        let keys_set = slots.iter().filter(|s| s.0 != 0).count();
        assert_eq!(table_count, keys_set, "case {}: the table count of its keys (count word {table_count}, keys {keys_set})", c.index);
        let mut visited = KeyTable::from_slots(&slots, table_count).expect("the visited table");

        let road = word(&c.inputs[1], 0);
        let entry = mercs2_population::placer::RouteEntry {
            from: float(&c.inputs[2], 0),
            to: float(&c.inputs[3], 0),
            road,
            b12: c.inputs[4][0],
            dir: c.inputs[6][0],
            heading: u16::from_le_bytes([c.inputs[5][0], c.inputs[5][1]]) as i16,
        };
        if visited.get(road).is_some() {
            held += 1;
        }
        let was = list.entries.len();
        let got = add_entry(&mut list, &mut visited, entry).expect("the port's add");
        assert_eq!(got, word(&c.outputs[0], 0) & 0xFF == 1, "case {}: al", c.index);

        // the exe's count word and entries
        let exe_count = word(out, 0) as usize;
        assert_eq!(list.entries.len(), exe_count, "case {}: the count word", c.index);
        if was == 128 && !got {
            refused_at_cap += 1;
        }
        for (i, e) in list.entries.iter().enumerate() {
            assert_eq!(route_entry_bytes(e)[..], out[0x10 + 16 * i..0x20 + 16 * i], "case {}: entry {i}", c.index);
        }

        // the visited table: every slot's key, and its entry index where the key is set
        for s in 0..VISITED_SLOTS {
            let (key, value) = visited.slot(s);
            assert_eq!(key, word(out, 0xE18 + 4 * s), "case {}: visited key slot {s}", c.index);
            if key != 0 {
                assert_eq!(value, index_of(word(out, 0xA18 + 4 * s)), "case {}: visited value slot {s}", c.index);
            }
        }

        // the exe writes only the count, the entries, the visited count word and one key and value: every other byte is unchanged
        assert_eq!(visited.len(), word(out, 0xA10) as usize, "case {}: the table count word", c.index);
        let mut expect = input.to_vec();
        expect[0..4].copy_from_slice(&out[0..4]);
        expect[0xA10..0xA14].copy_from_slice(&out[0xA10..0xA14]);
        expect[0x10..0x10 + 16 * exe_count].copy_from_slice(&out[0x10..0x10 + 16 * exe_count]);
        expect[0xA18..0xA18 + 4 * VISITED_SLOTS].copy_from_slice(&out[0xA18..0xA18 + 4 * VISITED_SLOTS]);
        expect[0xE18..0xE18 + 4 * VISITED_SLOTS].copy_from_slice(&out[0xE18..0xE18 + 4 * VISITED_SLOTS]);
        assert!(expect == *out, "case {}: the rest of the list block is not written", c.index);
    }
    assert!(held > 0, "the rows must reach the held road (a rewrite or a refusal)");
    assert!(refused_at_cap > 0, "the rows must reach the refusal at 0x80 entries");
}
