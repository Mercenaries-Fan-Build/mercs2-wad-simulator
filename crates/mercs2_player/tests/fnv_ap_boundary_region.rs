//! Job ap_boundary_region: the boundary functions that need the LineRegion nearest point (`0x45EDA0`), against the exe's
//! own bytes. Each test reads the vectors file `mercs2_probe fn-vectors` wrote for one spec (`tests/fn_vectors/<va>.yaml` ->
//! `<va>.vec`) and compares the port's item with every captured word. Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};
    use mercs2_formats::lineregion::LineShape;
    use mercs2_player::boundary::BoundarySet;

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "every row returns, case {}", c.index);
        }
        v
    }

    pub fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    pub fn f32_at(block: &[u8], off: usize) -> f32 {
        f32::from_bits(word_at(block, off))
    }

    /// The port's shape from a record block (`+0x14` kind, `+0x1C` count, `+0x34 +0x38 +0x3C +0x40` the bounds) and the
    /// points block its `+0x20` pointer leads to (the spec's `at: 8`: point `i` at `8 + 8i`).
    pub fn shape(record: &[u8], pts: &[u8]) -> LineShape {
        let count = (word_at(record, 0x1C) as i32).max(0) as usize;
        LineShape {
            kind: u16::from_le_bytes([record[0x14], record[0x15]]),
            points: (0..count).map(|i| [f32_at(pts, 8 + 8 * i), f32_at(pts, 12 + 8 * i)]).collect(),
            max_x: f32_at(record, 0x34),
            max_z: f32_at(record, 0x38),
            min_x: f32_at(record, 0x3C),
            min_z: f32_at(record, 0x40),
            placed: true,
        }
    }

    /// The player's two lists as the exe's blocks give them: for each of the `n` records of a list, the key at
    /// `base + 8i` and the shape (`shapes[i]`, a record block and its points block) when its pointer word at `base + 8i + 4`
    /// is not null. The exe skips a null record in every walk of these functions, so the port's list leaves it out (the
    /// order of the others is kept). Returns the set and how many null records were left out.
    pub fn set_from(player: &[u8], inclusion: &[(&[u8], &[u8])], exclusion: &[(&[u8], &[u8])]) -> (BoundarySet, usize) {
        let mut set = BoundarySet::default();
        let mut nulls = 0;
        for (base, count_at, shapes, is_exclusion) in [(0x260, 0x2E8, inclusion, false), (0x2F0, 0x378, exclusion, true)] {
            let n = (word_at(player, count_at) as usize).min(shapes.len());
            for (i, (record, pts)) in shapes.iter().enumerate().take(n) {
                if word_at(player, base + 8 * i + 4) == 0 {
                    nulls += 1;
                    continue;
                }
                assert!(set.push(word_at(player, base + 8 * i), shape(record, pts), is_exclusion), "record {i} fits");
            }
        }
        (set, nulls)
    }

    /// The out block after a walk: the three words of the point when one was written, else the input.
    pub fn out_block(out_in: &[u8], point: Option<[f32; 3]>) -> Vec<u8> {
        let mut e = out_in.to_vec();
        if let Some(p) = point {
            for (i, w) in p.map(f32::to_bits).iter().enumerate() {
                e[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
            }
        }
        e
    }
}

use mercs2_player::boundary::report_edges;
use mercs2_player::object::{BoundaryState, PlayerObject};
use mercs2_player::{CallbackArg, CallbackRegistry, CallbackSlot};
use support::{f32_at, load, out_block, set_from, word_at};

/// `0x006A4FC0`'s vehicle push (`0x6A507C..0x6A5385`), every row: the exe runs from the top with its own `0x6A5650`
/// (and `0x45EDA0`), `0x41D8B0`, `0x41D780`, `0x401630`, `0x466010` (the CRT `pow` from msvcr80) on the spec's blocks; the
/// seat's lookups, `0x8DF470` and the impulse `0x42BD90` are stand-ins (the lookups are the engine's, the body value is
/// read from the block, the impulse is a recording stub). The records the stub kept are compared with
/// [`BoundarySet::vehicle_push`]'s impulses, word for word; a row that fails a lookup gate has no call.
#[test]
fn fn_006a4fc0_vehicle_push() {
    let v = load(include_str!("fn_vectors/006a4fc0_push.vec"), "0x006a4fc0");
    let (mut rows_with_calls, mut bodies_total, mut gated, mut away_none, mut no_phys) = (0, 0, 0, 0, 0);
    for c in &v.cases {
        // The inputs in the spec's order: player, si0, sx0, pi0, px0, gui, gguiptr, script, gscript, L, ci, stk, rowtbl, grow,
        // pool, gpool, veh, vt, ba, b0, b1, b2, mb, pm, q0, q1, q2, gobj, ggobj.
        let (player, gui, rowtbl, pool, veh, ba, mb, pm, gobj) =
            (&c.inputs[0], &c.inputs[5], &c.inputs[12], &c.inputs[14], &c.inputs[16], &c.inputs[18], &c.inputs[22], &c.inputs[23], &c.inputs[27]);
        let (set, _) = set_from(player, &[(&c.inputs[1][..], &c.inputs[3][..])], &[(&c.inputs[2][..], &c.inputs[4][..])]);
        let place = (gui[0x50] != 0).then(|| [f32_at(gui, 0x54), f32_at(gui, 0x58), f32_at(gui, 0x5C)]);
        // The lookups `0x6A507C..0x6A50E1`: the seat, the record, the guid, the entity, its main body, the body's physics object.
        let index = word_at(player, 0x3A4) as i32;
        let guid = (index >= 0).then(|| word_at(pool, 4 * word_at(rowtbl, 4 * index as usize) as usize) as i32);
        let reached = word_at(player, 0x24) as i32 > 0
            && guid.is_some_and(|g| g > 0)
            && word_at(player, 0x3A8) != 0
            && word_at(veh, 0x58) != 0
            && word_at(mb, 0x38) != 0;
        let mut expected = Vec::new();
        if reached {
            let count = (word_at(veh, 0x50) as i32).max(0) as usize;
            let single = word_at(veh, 0x54) == 0;
            let bodies = (0..count)
                .map(|i| {
                    let physics = if single { word_at(ba, 0x38) } else { word_at(&c.inputs[19 + i], 0x38) };
                    (physics != 0).then(|| f32_at(&c.inputs[24 + if single { 0 } else { i }], 0x19C))
                })
                .collect::<Vec<_>>();
            no_phys += bodies.iter().filter(|b| b.is_none()).count();
            let vehicle = mercs2_player::boundary::PushVehicle {
                position: [f32_at(pm, 0x110), f32_at(pm, 0x114), f32_at(pm, 0x118)],
                velocity: [f32_at(pm, 0x1A0), f32_at(pm, 0x1A4), f32_at(pm, 0x1A8)],
                target: word_at(veh, 0x10),
                bodies,
            };
            expected = set.vehicle_push(place, &vehicle, f32_at(gobj, 0x1ED8));
        } else {
            gated += 1;
        }
        // The stub's calls: per call the stub index, the return address, the record pointer and its 40 bytes.
        let calls = &c.outputs[1];
        let n = word_at(calls, 0) as usize;
        assert_eq!(n, expected.len(), "the number of impulses, case {}", c.index);
        for (i, e) in expected.iter().enumerate() {
            let at = 4 + 52 * i;
            let record = &calls[at + 12..at + 52];
            let words: Vec<u32> = (0..10).map(|k| word_at(record, 4 * k)).collect();
            let port = [
                e.target,
                e.magnitude.to_bits(),
                e.direction[0].to_bits(),
                e.direction[1].to_bits(),
                e.direction[2].to_bits(),
                e.point[0].to_bits(),
                e.point[1].to_bits(),
                e.point[2].to_bits(),
                e.body,
                e.flags,
            ];
            assert_eq!(words, port, "impulse {i}, case {}", c.index);
        }
        assert_eq!(&c.outputs[0], player, "the player block is read only, case {}", c.index);
        rows_with_calls += usize::from(n > 0);
        bodies_total += n;
        away_none += usize::from(reached && n == 0);
    }
    assert!(rows_with_calls >= 40 && bodies_total >= 80 && gated >= 25 && away_none >= 15 && no_phys >= 3, "paths reached: {rows_with_calls} rows with impulses, {bodies_total} impulses, {gated} gated, {away_none} reached with none, {no_phys} bodies without physics");
}

/// The calls a recording stub of `0x6A54F0` kept, as `(kind, action)` strings: per call the stub index, the return
/// address, the player word, then the kind's word and 8 bytes and the action's word and 8 bytes (36 bytes).
fn reported(calls: &[u8]) -> Vec<(String, String)> {
    let text = |b: &[u8]| String::from_utf8(b[..b.iter().position(|&c| c == 0).expect("a NUL ends the string")].to_vec()).expect("ASCII");
    (0..word_at(calls, 0) as usize)
        .map(|i| {
            let at = 4 + 36 * i;
            assert_eq!(word_at(calls, at), 0, "the one stub");
            (text(&calls[at + 16..at + 24]), text(&calls[at + 28..at + 36]))
        })
        .collect()
}

/// `0x006A5420` (`report_edges`, the slot body `0x02477F50`), every row. With a callback (`+0x380` above 0) the exe
/// compares the camera's warning and out states with the bytes `+0x388` / `+0x389`, tells the callback each edge through
/// `0x6A54F0` (a recording stub: its player word and the two strings), and stores both states; the port fires its
/// callback registry the same way. The calls' strings, their order and the whole player block are compared.
#[test]
fn fn_006a5420_report_edges() {
    let v = load(include_str!("fn_vectors/006a5420.vec"), "0x006a5420");
    let (mut told, mut silent, mut warnings, mut outs, mut both) = (0, 0, 0, 0, 0);
    for c in &v.cases {
        let (player_in, cam) = (&c.inputs[0], &c.inputs[1]);
        let has_cam = word_at(player_in, 8) != 0;
        let mut p = PlayerObject {
            guid: 0x4000_0014,
            boundary: BoundaryState { out_of_bounds: has_cam && cam[1269] != 0, in_warning_zone: has_cam && cam[1271] != 0 },
            boundary_reported: (player_in[904] != 0, player_in[905] != 0),
            ..PlayerObject::default()
        };
        let mut callbacks = CallbackRegistry::default();
        if word_at(player_in, 896) as i32 > 0 {
            let id = callbacks.mint();
            callbacks.bind(CallbackSlot::Boundary(p.slot), id);
        }
        report_edges(&mut p, &mut callbacks);
        let exe = reported(&c.outputs[1]);
        let port: Vec<(String, String)> = callbacks
            .take_fires()
            .iter()
            .map(|f| {
                let [CallbackArg::Guid(g), CallbackArg::Text(kind), CallbackArg::Text(action)] = &f.args[..] else { panic!("(guid, kind, action), case {}", c.index) };
                assert_eq!(*g, 0x4000_0014, "the player's guid, case {}", c.index);
                (kind.clone(), action.clone())
            })
            .collect();
        assert_eq!(port, exe, "the callback's calls in order, case {}", c.index);
        let mut expected = player_in.clone();
        if word_at(player_in, 896) as i32 > 0 {
            expected[904] = u8::from(p.boundary_reported.0);
            expected[905] = u8::from(p.boundary_reported.1);
        }
        assert_eq!(&c.outputs[0], &expected, "the whole player block, case {}", c.index);
        if exe.is_empty() {
            silent += 1;
        } else {
            told += 1;
            warnings += exe.iter().filter(|e| e.0 == "warning").count();
            outs += exe.iter().filter(|e| e.0 == "out").count();
            both += usize::from(exe.len() == 2);
        }
    }
    assert!(told >= 20 && silent >= 15 && warnings >= 10 && outs >= 10 && both >= 3, "paths reached: {told} told, {silent} silent, {warnings} warning calls, {outs} out calls, {both} double");
}

/// `0x006A56A0` (`BoundarySet::nearest_boundary_point`), every row, with the exe's own `0x45EDA0`, `0x45EE50` and
/// `0x45EBB0` running on polygon records. A record with a null shape pointer is skipped by the exe; the port's list leaves
/// it out, and the answer is compared all the same.
#[test]
fn fn_006a56a0_nearest_boundary_point() {
    let v = load(include_str!("fn_vectors/006a56a0.vec"), "0x006a56a0");
    let (mut found, mut none, mut nulls_total, mut excl_found, mut ties) = (0, 0, 0, 0, 0);
    for c in &v.cases {
        // The inputs in the spec's order: player, place, out, si0, si1, sx0, sx1, pi0, pi1, px0, px1.
        let (player, place, out_in) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let at = [f32_at(place, 0), f32_at(place, 4), f32_at(place, 8)];
        let inc = [(&c.inputs[3][..], &c.inputs[7][..]), (&c.inputs[4][..], &c.inputs[8][..])];
        let exc = [(&c.inputs[5][..], &c.inputs[9][..]), (&c.inputs[6][..], &c.inputs[10][..])];
        let (set, nulls) = set_from(player, &inc, &exc);
        let (best, point) = set.nearest_boundary_point(at);
        assert_eq!(best.to_bits(), c.output_u32(0), "the distance in xmm0, case {}", c.index);
        assert_eq!(&c.outputs[1], &out_block(out_in, point), "the whole out block, case {}", c.index);
        // A tie the `best > distance` test decides: two regions the walk takes (inclusion of kind 2 or 4, exclusion that holds
        // the place) at the least distance with different points.
        let mut tied = Vec::new();
        for (base, count_at, shapes, exclusion) in [(0x260, 0x2E8, &inc, false), (0x2F0, 0x378, &exc, true)] {
            for (i, (record, pts)) in shapes.iter().enumerate().take((word_at(player, count_at) as usize).min(2)) {
                if word_at(player, base + 8 * i + 4) == 0 {
                    continue;
                }
                let shape = support::shape(record, pts);
                if shape.kind_ok() && (!exclusion || shape.holds(at[0], at[2])) {
                    let (d, p) = shape.nearest_point(at);
                    if d.to_bits() == best.to_bits() && best != f32::MAX {
                        tied.push(p.map(f32::to_bits));
                    }
                }
            }
        }
        ties += usize::from(tied.iter().any(|t| *t != tied[0]));
        nulls_total += nulls;
        if point.is_some() {
            found += 1;
            excl_found += usize::from(word_at(player, 0x2E8) == 0 && word_at(player, 0x378) > 0);
        } else {
            none += 1;
        }
    }
    assert!(found >= 40 && none >= 10 && nulls_total >= 8 && excl_found >= 5 && ties >= 1, "paths reached: {found} found, {none} none, {nulls_total} null records, {excl_found} exclusion-only answers, {ties} ties of two regions");
}

/// `0x006A5650` (`BoundarySet::nearest_point_to_character`), every row: the character's place from the recorder of
/// `0x665AF0` (a byte says whether it has one), then the walk of `0x6A56A0` run as the exe has it.
#[test]
fn fn_006a5650_nearest_point_to_character() {
    let v = load(include_str!("fn_vectors/006a5650.vec"), "0x006a5650");
    let (mut placed, mut unplaced, mut found) = (0, 0, 0);
    for c in &v.cases {
        // The inputs in the spec's order: player, out, si0, sx0, pi0, px0, gui, gguiptr.
        let (player, out_in, gui) = (&c.inputs[0], &c.inputs[1], &c.inputs[6]);
        let at = [f32_at(gui, 0x54), f32_at(gui, 0x58), f32_at(gui, 0x5C)];
        let (set, _) = set_from(player, &[(&c.inputs[2][..], &c.inputs[4][..])], &[(&c.inputs[3][..], &c.inputs[5][..])]);
        let (best, point) = set.nearest_point_to_character((gui[0x50] != 0).then_some(at));
        assert_eq!(best.to_bits(), c.output_u32(0), "the distance in xmm0, case {}", c.index);
        assert_eq!(&c.outputs[1], &out_block(out_in, point), "the whole out block, case {}", c.index);
        if gui[0x50] != 0 {
            placed += 1;
            found += usize::from(point.is_some());
        } else {
            unplaced += 1;
            assert_eq!(best, f32::MAX, "no place: f32::MAX, case {}", c.index);
        }
    }
    assert!(placed >= 30 && unplaced >= 5 && found >= 15, "both outcomes are reached: {placed} placed, {unplaced} not, {found} found");
}
