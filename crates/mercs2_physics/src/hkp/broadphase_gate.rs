//! Gates of the broadphase ([`super::broadphase`]) against the captures
//! `20261103_new-game-first-mission-start` (NG) and `20261021_chris-jacobs-flying-winch` (WI), and
//! synthetic tests of each operation.
//!
//! - The constructor's and slot `+0x68`'s fields against the captured broadphase `0x1FFFFE00`.
//! - The 121 bodies with a valid record (`gate_data/broadphase/endpoints.txt`): the update rule on
//!   the expanded record gives their six captured endpoints; the single-add rule on the unexpanded
//!   record gives them for the 58 fixed bodies; 7 WI dynamic bodies match only the expanded rule.
//! - The 12 WI #9/#10 entries whose fixed body was batch-added after the dynamic one
//!   (`gate_data/broadphase/consistency.txt`): the batch add of the fixed body against the dynamic one,
//!   at their captured endpoint values, emits the stored (A, B). A consistency check: the snapshot holds
//!   today's endpoints, not the ones at the add, so it cannot pin the history.
//! - Synthetic tests of the update, the single and batch adds (with ties), the removal with the
//!   last-node move, the re-query, removeDuplicates in both branches and the deferral sort. They have
//!   no retail gate: the captures hold no operation's before and after.
//! - The float add `0x92FD00` (its conversion), the float update `0x9317A0` and the uint32 update
//!   `0x9321A0` executed from the exe's bytes on the clean-load and mid-mission captures' broadphases
//!   (`gate_data/broadphase/bp_f32_*`): the conversions on 2055 boxes, and 420 whole updates per capture
//!   with their pairs in order and the post-update state.

use super::aabb::{Aabb32, EntityAabb};
use super::broadphase::{finish_deferred, remove_duplicates, sort_deferred_pairs, Aabb32Info, Broadphase, Endpoint, FloatAabb, Quantized};
use super::input::CollisionInput;

const ENDPOINTS: &str = include_str!("gate_data/broadphase/endpoints.txt");
const CONSISTENCY: &str = include_str!("gate_data/broadphase/consistency.txt");

/// The captured broadphase `0x1FFFFE00` (both captures, `n6/bp0.txt`): `+0x20` and `+0x30` the world
/// AABB, then `+0x40`, `+0x50`, `+0x60`, `+0x70`, `+0x80`, `+0x90`.
const CAPTURED_WORLD_MIN: [u32; 4] = [0xC580_0000, 0xC47A_0000, 0xC580_0000, 0];
const CAPTURED_WORLD_MAX: [u32; 4] = [0x4580_0000, 0x447A_0000, 0x4580_0000, 0];
const CAPTURED_OFFSET_LOW: [u32; 4] = [0x4580_0000, 0x447A_0000, 0x4580_0000, 0];
const CAPTURED_OFFSET_HIGH: [u32; 4] = [0x4580_0100, 0x447A_01F4, 0x4580_0100, 0];
const CAPTURED_SCALE: [u32; 4] = [0x40FF_FC00, 0x4203_1063, 0x40FF_FC00, 0];
const CAPTURED_OFFSET_LOW32: [u32; 4] = [0x4580_0000, 0x447A_0000, 0x4580_0000, 0];
const CAPTURED_OFFSET_HIGH32: [u32; 4] = [0x4580_0000, 0x447A_0000, 0x4580_0000, 0];
const CAPTURED_SCALE32: [u32; 4] = [0x487F_FC00, 0x4983_1063, 0x487F_FC00, 0];

fn bits(v: [f32; 4]) -> [u32; 4] {
    v.map(f32::to_bits)
}

fn world() -> (Aabb32Info, [f32; 4], [f32; 4]) {
    let (min, max) = (CAPTURED_WORLD_MIN.map(f32::from_bits), CAPTURED_WORLD_MAX.map(f32::from_bits));
    (Aabb32Info::from_world_aabb(min, max), min, max)
}

fn broadphase<H: Copy + Eq + std::hash::Hash + Ord + std::fmt::Debug>() -> Broadphase<H> {
    let (info, min, max) = world();
    Broadphase::new(min, max, 0, &info)
}

/// The world constructor's 32-bit info gives the collision input's words (`0x20017E80 + 0x20`..`0x4C`,
/// `CollisionInput::opening_level`), and the broadphase built from it holds the captured `+0x20`..`+0x9C`
/// bit for bit; a fresh broadphase is the sentinel node 0 with endpoints 0 and 0xFFFD on each axis, the
/// first and last endpoints of every captured axis (`partD/scripts/node0_*.txt`).
#[test]
fn the_constructed_broadphase_holds_the_captured_fields() {
    let (info, _, _) = world();
    let ci = CollisionInput::opening_level();
    assert_eq!((bits(info.offset_low), bits(info.offset_high), bits(info.scale)), (bits(ci.aabb32_offset_low), bits(ci.aabb32_offset_high), bits(ci.aabb32_scale)));
    let bp: Broadphase<u32> = broadphase();
    assert_eq!((bits(bp.aabb_min), bits(bp.aabb_max)), (CAPTURED_WORLD_MIN, CAPTURED_WORLD_MAX));
    assert_eq!([bits(bp.offset_low), bits(bp.offset_high), bits(bp.scale)], [CAPTURED_OFFSET_LOW, CAPTURED_OFFSET_HIGH, CAPTURED_SCALE]);
    assert_eq!([bits(bp.offset_low32), bits(bp.offset_high32), bits(bp.scale32)], [CAPTURED_OFFSET_LOW32, CAPTURED_OFFSET_HIGH32, CAPTURED_SCALE32]);
    assert_eq!(bp.nodes().len(), 1);
    assert_eq!((bp.nodes()[0].index, bp.nodes()[0].handle), ([0, 0, 1, 1, 0, 1], None));
    for a in 0..3 {
        assert_eq!(bp.axis(a), [Endpoint { value: 0, node: 0 }, Endpoint { value: 0xFFFD, node: 0 }]);
    }
}

/// numMarkers 2 makes one marker node (`0x934855`..`0x934889`), which is not ported: the constructor logs one
/// `[unported] 0x009347E0` line and builds the broadphase without markers, as numMarkers 0 does (the game asks for 0).
#[test]
fn markers_are_unported_and_built_without() {
    let (info, min, max) = world();
    let with: Broadphase<u32> = Broadphase::new(min, max, 2, &info);
    let without: Broadphase<u32> = Broadphase::new(min, max, 0, &info);
    for a in 0..3 {
        assert_eq!(with.axis(a), without.axis(a));
    }
}

struct BodyRow {
    capture: String,
    fixed: bool,
    body: u32,
    record: EntityAabb,
    lo: [u16; 3],
    hi: [u16; 3],
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"))
}

fn rows<'a>(text: &'a str) -> impl Iterator<Item = Vec<&'a str>> + 'a {
    text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()).map(|l| l.split_whitespace().collect())
}

fn body_rows() -> Vec<BodyRow> {
    rows(ENDPOINTS)
        .map(|t| {
            let w: Vec<u32> = t[3..11].iter().map(|s| hex(s)).collect();
            let v: Vec<u16> = t[11..17].iter().map(|s| hex(s) as u16).collect();
            BodyRow { capture: t[0].to_string(), fixed: t[1] == "fixed", body: hex(t[2]), record: EntityAabb::from_words(w.try_into().expect("8 words")), lo: [v[0], v[1], v[2]], hi: [v[3], v[4], v[5]] }
        })
        .collect()
}

fn values(q: &Quantized) -> ([u16; 3], [u16; 3]) {
    (q.lo.map(|v| v as u16), q.hi.map(|v| v as u16))
}

/// The arrays' invariants the capture check `n6/verify.py` tests: sorted by value, min values even and
/// max values odd, each endpoint's node naming it back.
fn assert_consistent<H: Copy + Eq + std::hash::Hash + Ord + std::fmt::Debug>(bp: &Broadphase<H>) {
    let fields = [(4, 5), (0, 2), (1, 3)];
    for (a, (fmin, fmax)) in fields.iter().enumerate() {
        let arr = bp.axis(a);
        assert!(arr.windows(2).all(|p| p[0].value <= p[1].value), "axis {a} unsorted");
        for (i, e) in arr.iter().enumerate() {
            let n = &bp.nodes()[usize::from(e.node)];
            let f = if e.value & 1 == 0 { *fmin } else { *fmax };
            assert_eq!(usize::from(n.index[f]), i, "axis {a} endpoint {i} {e:?}");
        }
    }
}

/// The step update's rule (`0x9321D0`..`0x93223B` on `FUN_0092CB25`'s expanded record) gives the
/// captured endpoints of all 121 bodies with a valid record (NG 6, WI 115), bit for bit; the same
/// through the broadphase: every capture's bodies single-added at their unexpanded record, then updated
/// at the expanded one, end at the captured values with consistent arrays.
#[test]
fn the_update_rule_gives_the_captured_endpoints_of_121_bodies() {
    let all = body_rows();
    let count = |c: &str| all.iter().filter(|r| r.capture == c).count();
    assert_eq!((all.len(), count("NG"), count("WI")), (121, 6, 115));
    for r in &all {
        assert_eq!(values(&Quantized::of(&r.record.expanded())), (r.lo, r.hi), "{} body {:08x}", r.capture, r.body);
    }
    for c in ["NG", "WI"] {
        let mut bp: Broadphase<u32> = broadphase();
        let bodies: Vec<&BodyRow> = all.iter().filter(|r| r.capture == c).collect();
        for r in &bodies {
            bp.add(r.body, &r.record.unexpanded());
        }
        let objects: Vec<(u32, Aabb32)> = bodies.iter().map(|r| (r.body, r.record.expanded())).collect();
        bp.update(&objects);
        for r in &bodies {
            assert_eq!(bp.values(r.body), (r.lo, r.hi), "{c} body {:08x}", r.body);
        }
        assert_consistent(&bp);
    }
}

/// The single add's rule (`FUN_009329E0`, the unexpanded record) gives the captured endpoints of the 58
/// fixed bodies with a valid record (NG 5, WI 53), also through [`Broadphase::add`]; and exactly 7 WI
/// dynamic bodies differ from it, which the expanded rule reproduces (so the update applies the
/// expansion bytes).
#[test]
fn the_single_add_rule_gives_the_valid_fixed_bodies_and_7_dynamic_ones_need_the_expansion() {
    let all = body_rows();
    let fixed: Vec<&BodyRow> = all.iter().filter(|r| r.fixed).collect();
    assert_eq!(fixed.len(), 58);
    for c in ["NG", "WI"] {
        let mut bp: Broadphase<u32> = broadphase();
        for r in fixed.iter().filter(|r| r.capture == c) {
            assert_eq!(values(&Quantized::of(&r.record.unexpanded())), (r.lo, r.hi), "{c} body {:08x}", r.body);
            bp.add(r.body, &r.record.unexpanded());
        }
        for r in fixed.iter().filter(|r| r.capture == c) {
            assert_eq!(bp.values(r.body), (r.lo, r.hi), "{c} body {:08x}", r.body);
        }
        assert_consistent(&bp);
    }
    let only_expanded: Vec<&BodyRow> = all.iter().filter(|r| !r.fixed && values(&Quantized::of(&r.record.unexpanded())) != (r.lo, r.hi)).collect();
    assert_eq!(only_expanded.len(), 7);
    assert!(only_expanded.iter().all(|r| r.capture == "WI" && values(&Quantized::of(&r.record.expanded())) == (r.lo, r.hi)));
}

/// Consistency check, not a history gate: for each of the 12 WI entries whose fixed body F was
/// batch-added after the dynamic body D (record invalid, uid(F) > uid(D)), a broadphase holding D at its
/// captured endpoint values, then F batch-added at its own (`FUN_00935790` from the values on), emits
/// exactly the stored (A, B): A = the body whose X-min comes first. The values are today's; D may have
/// moved since the pair was made.
#[test]
fn the_batch_add_order_agrees_with_the_12_late_batch_added_fixed_bodies() {
    let mut n = 0;
    for t in rows(CONSISTENCY) {
        let field = |name: &str| -> &str { t.iter().find_map(|s| s.strip_prefix(name)).unwrap_or_else(|| panic!("{name} in {t:?}")) };
        let (a, b, f, d) = (hex(field("A=")), hex(field("B=")), hex(field("F=")), hex(field("D=")));
        let vals = |s: &str| -> ([u16; 3], [u16; 3]) {
            let v: Vec<u16> = s.split(',').map(|x| hex(x) as u16).collect();
            ([v[0], v[1], v[2]], [v[3], v[4], v[5]])
        };
        let (fv, dv) = (vals(t[10].strip_prefix("F=").expect("F values")), vals(t[11].strip_prefix("D=").expect("D values")));
        assert!(field("uidF=").parse::<i32>().unwrap() > field("uidD=").parse::<i32>().unwrap());
        assert_eq!((field("yzvalues="), field("xtie=")), ("True", "False"));
        let mut bp: Broadphase<u32> = broadphase();
        assert!(bp.insert_batch(&[(d, dv.0, dv.1)]).is_empty());
        let pairs = bp.insert_batch(&[(f, fv.0, fv.1)]);
        assert_eq!(pairs, [(a, b)], "entry {}", t[0]);
        n += 1;
    }
    assert_eq!(n, 12);
}

/// An uint32 box whose update/add values are (lo, hi): min = lo << 15, max = (hi − 1) << 15 (hi odd).
fn box32(lo: [u16; 3], hi: [u16; 3]) -> Aabb32 {
    Aabb32 { min: lo.map(|v| u32::from(v) << 15), max: hi.map(|v| u32::from(v - 1) << 15) }
}

fn values_of(bp: &Broadphase<u32>, a: usize) -> Vec<(u16, u16)> {
    bp.axis(a).iter().map(|e| (e.value, e.node)).collect()
}

/// The step update moving object 1 into object 2 along X emits the new pair (1, 2) from the max-up
/// loop; moving it back out emits the deleted pair (1, 2) from the max-down loop; the endpoints follow
/// with strict compares (an equal value does not pass). No retail gate.
#[test]
fn the_update_emits_mover_first_pairs() {
    let mut bp: Broadphase<u32> = broadphase();
    assert!(bp.add(1, &box32([10, 10, 10], [21, 21, 21])).is_empty());
    assert!(bp.add(2, &box32([40, 10, 10], [51, 21, 21])).is_empty());
    let (new, del) = bp.update(&[(1, box32([30, 10, 10], [41, 21, 21]))]);
    assert_eq!((new, del), (vec![(1, 2)], vec![]));
    assert_eq!(values_of(&bp, 0), [(0, 0), (30, 1), (40, 2), (41, 1), (51, 2), (0xFFFD, 0)]);
    assert_consistent(&bp);
    // Max equal to the other's min: 40 is even and 41 odd, so they cannot tie; a max of 39 stops below 40.
    let (new, del) = bp.update(&[(1, box32([10, 10, 10], [39, 21, 21]))]);
    assert_eq!((new, del), (vec![], vec![(1, 2)]));
    assert_eq!(values_of(&bp, 0), [(0, 0), (10, 1), (39, 1), (40, 2), (51, 2), (0xFFFD, 0)]);
    // Object 2 moving left over object 1 in X: min-down passes 1's max (new (2, 1)); with no Y overlap
    // nothing is emitted.
    let (new, _) = bp.update(&[(2, box32([20, 10, 10], [51, 21, 21]))]);
    assert_eq!(new, [(2, 1)]);
    let (new, del) = bp.update(&[(2, box32([20, 30, 10], [51, 41, 21]))]);
    assert_eq!((new, del), (vec![], vec![(2, 1)]));
    assert_consistent(&bp);
}

/// The single add inserts the max before equal values and the min after them (`FUN_009304A0`), and
/// emits (new, other) in ascending node index for the nodes the X bits and the Y/Z index test admit.
/// No retail gate.
#[test]
fn the_single_add_orders_ties_and_pairs() {
    let mut bp: Broadphase<u32> = broadphase();
    bp.add(7, &box32([20, 10, 10], [31, 21, 21]));
    bp.add(5, &box32([10, 10, 10], [21, 21, 21]));
    bp.add(9, &box32([100, 10, 10], [111, 21, 21]));
    // The new object's min 20 ties node 1's min 20 (lands after it); its max 31 ties node 1's max 31
    // (lands before it).
    let pairs = bp.add(3, &box32([20, 10, 10], [31, 21, 21]));
    assert_eq!(pairs, [(3, 7), (3, 5)]);
    assert_eq!(values_of(&bp, 0), [(0, 0), (10, 2), (20, 1), (20, 4), (21, 2), (31, 4), (31, 1), (100, 3), (111, 3), (0xFFFD, 0)]);
    assert_eq!(bp.id(3), 4);
    assert_consistent(&bp);
}

/// The batch add quick-sorts the new endpoints (unstable: two equal new X-mins come out in the
/// exchange's order), merges them before equal old values, and sweeps X: a = the earlier X-min for
/// new–new and new–old pairs, old–old pairs not emitted. No retail gate.
#[test]
fn the_batch_add_sweeps_with_ties() {
    let mut bp: Broadphase<u32> = broadphase();
    bp.add(1, &box32([20, 10, 10], [41, 21, 21]));
    bp.add(2, &box32([30, 10, 10], [51, 21, 21]));
    let pairs = bp.insert_batch(&[(10, [20, 10, 10], [25, 21, 21]), (11, [20, 10, 10], [61, 21, 21]), (12, [44, 10, 10], [47, 21, 21])]);
    // X new endpoints [20 (node 3), 25 (3), 20 (4), 61 (4), 44 (5), 47 (5)] by FUN_009369E0, traced by
    // hand: pivot item 2 = 20 (4); i stops at 0, j at 2, items 0 and 2 exchange, so the equal 20s come
    // out node 4 first; then [20 (4), 20 (3), 25, 44, 47, 61]. The merge puts both before the old 20.
    assert_eq!(values_of(&bp, 0), [(0, 0), (20, 4), (20, 3), (20, 1), (25, 3), (30, 2), (41, 1), (44, 5), (47, 5), (51, 2), (61, 4), (0xFFFD, 0)]);
    // The sweep: 20 (4) joins activeNew; 20 (3) pairs (11, 10); old 20 (1) pairs (11, 1), (10, 1);
    // 25 (3) leaves; old 30 (2) pairs (11, 2); 41 (1) leaves; 44 (5) pairs (11, 12) from activeNew and
    // (2, 12) from activeOld. Y and Z are [10, 21] for all, so every index test passes.
    assert_eq!(pairs, [(11, 10), (11, 1), (10, 1), (11, 2), (11, 12), (2, 12)]);
    assert_consistent(&bp);
}

/// The float path of the batch add: f32(f32(x + off)·scale) clamped to [0, 65532], biased by 65536,
/// bits >> 7; min & 0xFFFE, max | 1 (`0x935952`..`0x935B4F`). A box at the world's corners takes the
/// sentinel's values. No retail gate (the captured batch-added bodies' getAabb inputs are not held).
#[test]
fn the_batch_float_values_clamp_to_the_sentinels() {
    let mut bp: Broadphase<u32> = broadphase();
    let (_, min, max) = world();
    bp.add_batch(&[(1, FloatAabb { min, max }), (2, FloatAabb { min: [0.0; 4], max: [0.5, 0.5, 0.5, 0.0] })]);
    assert_eq!(bp.values(1), ([0, 0, 0], [0xFFFD, 0xFFFD, 0xFFFD]));
    // x: f32(f32(0 + 4096)·7.99951) = 32766 → 32766 & ~1; max f32(4096.125 + 0.5)·7.99951 = 32771 | 1.
    assert_eq!(bp.values(2), ([32766, 32766, 32766], [32771, 32783, 32771]));
}

/// The removal emits (removed, other) pairs, removes the node's endpoints, renumbers the others, and
/// moves the last node into the hole with its endpoints and its handle's id rewritten. No retail gate.
#[test]
fn the_removal_moves_the_last_node_into_the_hole() {
    let mut bp: Broadphase<u32> = broadphase();
    bp.add(1, &box32([10, 10, 10], [21, 21, 21]));
    bp.add(2, &box32([16, 10, 10], [31, 21, 21]));
    bp.add(3, &box32([26, 10, 10], [41, 21, 21]));
    let del = bp.remove(1);
    assert_eq!(del, [(1, 2)]);
    assert_eq!((bp.id(2), bp.id(3)), (2, 1));
    assert_eq!(values_of(&bp, 0), [(0, 0), (16, 2), (26, 1), (31, 2), (41, 1), (0xFFFD, 0)]);
    assert_consistent(&bp);
    assert_eq!(bp.remove(2), [(2, 3)]);
    assert_eq!(bp.nodes().len(), 2);
    assert_consistent(&bp);
}

/// The re-query emits (handle, other) in ascending node index without moving anything. No retail gate.
#[test]
fn the_requery_lists_the_current_overlaps() {
    let mut bp: Broadphase<u32> = broadphase();
    bp.add(4, &box32([10, 10, 10], [21, 21, 21]));
    bp.add(8, &box32([16, 10, 10], [31, 21, 21]));
    bp.add(6, &box32([12, 30, 10], [31, 41, 21]));
    let before = values_of(&bp, 0);
    assert_eq!(bp.requery(8), [(8, 4)]);
    assert_eq!(bp.requery(4), [(4, 8)]);
    assert_eq!(values_of(&bp, 0), before);
}

/// removeDuplicates below 32 pairs: each del pair cancels the first equal new pair, in either order;
/// duplicates among the new pairs survive; unmatched del pairs stay in order. No retail gate.
#[test]
fn remove_duplicates_linear_branch() {
    let mut new = vec![(1, 2), (3, 4), (2, 1), (5, 6), (1, 2)];
    let mut del = vec![(2, 1), (7, 8), (6, 5), (9, 9)];
    remove_duplicates(&mut new, &mut del);
    assert_eq!(new, [(3, 4), (2, 1), (1, 2)]);
    assert_eq!(del, [(7, 8), (9, 9)]);
    let mut new = vec![(1, 2), (1, 2)];
    let mut none = vec![];
    remove_duplicates(&mut new, &mut none);
    assert_eq!(new, [(1, 2), (1, 2)]);
}

/// removeDuplicates from 32 pairs in both lists: duplicate new pairs collapse to their first occurrence;
/// a del pair against a collapsed pair only lowers its count, against a single one removes it.
/// No retail gate.
#[test]
fn remove_duplicates_hash_branch() {
    let mut new: Vec<(u32, u32)> = (0..32).map(|i| (100 + i, 200 + i)).collect();
    new.insert(3, (201, 101));
    new.push((105, 205));
    let mut del: Vec<(u32, u32)> = (0..30).map(|i| (300 + i, 400 + i)).collect();
    del.extend([(201, 101), (210, 110)]);
    remove_duplicates(&mut new, &mut del);
    let mut want: Vec<(u32, u32)> = (0..32).map(|i| (100 + i, 200 + i)).collect();
    want.remove(10);
    assert_eq!(new, want);
    assert_eq!(del, (0..30).map(|i| (300 + i, 400 + i)).collect::<Vec<_>>());
}

/// The deferral finish swaps each pair to (lower uid, higher uid) and sorts by (uid a, uid b); with
/// removeDuplicates first. No retail gate (no captured dynamic–dynamic entry).
#[test]
fn the_deferral_finish_orders_by_uid() {
    let uid = |h: u32| [0, 50, 20, 70, 20][h as usize];
    let mut pairs = vec![(3, 1), (1, 2), (4, 3), (2, 3)];
    sort_deferred_pairs(&mut pairs, uid);
    assert_eq!(pairs, [(2, 1), (2, 3), (4, 3), (1, 3)]);
    let mut adds = vec![(3, 1), (2, 1)];
    let mut removes = vec![(1, 3)];
    finish_deferred(&mut adds, &mut removes, uid);
    assert_eq!((adds, removes), (vec![(2, 1)], vec![]));
}

// ---- the float entry points 0x92FD00 / 0x9317A0 and the uint32 update 0x9321A0, executed from the exe ----
//
// Tables of the notes repo's `character_proxy/gates/gate_broadphase_f32.py`
// (https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/character_proxy/README.md
// §12.1 step 1): the exe's bytes run by the N10 emulator on the clean-load capture (CL, 44 nodes, the hero's
// caching phantom node 43) and the mid-mission capture (MM, 1066 nodes, 60 phantoms).

const F32_CONV: &str = include_str!("gate_data/broadphase/bp_f32_CL_conv.tsv");
const CL_PRE: &str = include_str!("gate_data/broadphase/bp_f32_CL_pre.txt");
const CL_CASES: &str = include_str!("gate_data/broadphase/bp_f32_CL_cases.txt");
const MM_PRE: &str = include_str!("gate_data/broadphase/bp_f32_MM_pre.txt");
const MM_CASES: &str = include_str!("gate_data/broadphase/bp_f32_MM_cases.txt");

fn hex_list(s: &str) -> Vec<u32> {
    if s.is_empty() {
        return Vec::new();
    }
    s.split(',').map(hex).collect()
}

fn float_aabb(w: &[u32]) -> FloatAabb {
    let l = |k: usize| [w[k], w[k + 1], w[k + 2], w[k + 3]].map(f32::from_bits);
    FloatAabb { min: l(0), max: l(4) }
}

/// A `_pre.txt` table: the captured fields, nodes and endpoint arrays.
fn captured_broadphase(text: &str) -> Broadphase<u32> {
    let mut fields = [[0u32; 4]; 8];
    let mut nodes = Vec::new();
    let mut axes: [Vec<Endpoint>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for t in rows(text) {
        match t[0] {
            "F" => {
                let k = (hex(t[1]) as usize - 0x20) / 0x10;
                fields[k] = [hex(t[2]), hex(t[3]), hex(t[4]), hex(t[5])];
            }
            "N" => {
                let i: usize = t[1].parse().expect("node index");
                assert_eq!(i, nodes.len(), "nodes in order");
                let index: Vec<u16> = t[2..8].iter().map(|s| s.parse().expect("u16")).collect();
                let h = hex(t[8]);
                nodes.push(super::broadphase::Node { index: index.try_into().expect("6 indices"), handle: if i == 0 { None } else { Some(h) } });
            }
            "E" => {
                let a: usize = t[1].parse().expect("axis");
                axes[a].push(Endpoint { value: t[2].parse().expect("value"), node: t[3].parse().expect("node") });
            }
            other => panic!("pre table: unknown row {other}"),
        }
    }
    let bp = Broadphase::from_parts(fields, nodes, axes);
    assert_consistent(&bp);
    bp
}

/// The FNV-1a 64 digest `gate_broadphase_f32.py`'s `state_digest` takes: every node's six u16 indices in
/// node order, then each axis's endpoints as (value, node), little-endian.
fn state_digest(bp: &Broadphase<u32>) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    let mut eat = |v: u16| {
        for b in v.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01B3);
        }
    };
    for n in bp.nodes() {
        for i in n.index {
            eat(i);
        }
    }
    for a in 0..3 {
        for e in bp.axis(a) {
            eat(e.value);
            eat(e.node);
        }
    }
    h
}

/// 0x92FD00's eight uint32 words handed to the single add, against the AABB update's quantisation on the
/// captured `+0x70`/`+0x80`/`+0x90` (all eight lanes, w included), and 0x9317A0's head values against the float
/// update of one node on a broadphase built with the captured fields (2055 rows each: random boxes, boxes outside
/// the world, every lane at both conversions' clamps with ±3 ulp, the 16-bit grid's half-unit ties, NaN, ±inf, ±0,
/// subnormal-scale and ±3.4e38 values).
#[test]
fn the_float_conversions_equal_the_exes_on_2055_boxes() {
    let mut n = 0;
    for t in rows(F32_CONV) {
        let lanes = hex_list(t[1]);
        let words = hex_list(t[2]);
        let head: Vec<u16> = hex_list(t[3]).iter().map(|&v| v as u16).collect();
        let f = float_aabb(&lanes);
        let bp: Broadphase<u32> = broadphase();
        for k in 0..4 {
            let lo = super::aabb::quantize(f.min[k], bp.offset_low32[k], bp.scale32[k]);
            let hi = super::aabb::quantize(f.max[k], bp.offset_high32[k], bp.scale32[k]);
            assert_eq!((lo, hi), (words[k], words[4 + k]), "0x92FD00 lane {k}, row {}", t[1]);
        }
        let mut bp = bp;
        bp.add(1, &box32([0x100, 0x100, 0x100], [0x101, 0x101, 0x101]));
        bp.update_f32(&[(1, f)]);
        let (lo, hi) = bp.values(1);
        assert_eq!([lo, hi].concat(), head, "0x9317A0 head, row {}", t[1]);
        n += 1;
    }
    assert_eq!(n, 2055);
}

/// `add_f32` is the single add of the quantised box: on the clean-load capture's broadphase it gives the
/// same node, endpoints and pairs as `add` with 0x92FD00's words, for the first 300 table rows.
#[test]
fn add_f32_is_the_single_add_of_the_quantised_box() {
    let handle = 0x7000_0000;
    for t in rows(F32_CONV).take(300) {
        let lanes = hex_list(t[1]);
        let w = hex_list(t[2]);
        let mut a = captured_broadphase(CL_PRE);
        let mut b = captured_broadphase(CL_PRE);
        let pa = a.add_f32(handle, &float_aabb(&lanes));
        let pb = b.add(handle, &Aabb32 { min: [w[0], w[1], w[2]], max: [w[4], w[5], w[6]] });
        assert_eq!(pa, pb, "row {}", t[1]);
        assert_eq!(state_digest(&a), state_digest(&b), "row {}", t[1]);
    }
}

/// Replays one `_cases.txt` table: each case starts from the captured broadphase, runs the port's float
/// (0x9317A0) or uint32 (0x9321A0) update on the listed nodes' handles in order, and must give the exe's new and
/// deleted pairs in order and its post-update state (the changed nodes and endpoints, or the digest).
fn replay_cases(pre: &str, cases: &str) -> (usize, usize) {
    let (mut f32_cases, mut u32_cases) = (0, 0);
    let base = captured_broadphase(pre);
    let mut lines = cases.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty());
    while let Some(head) = lines.next() {
        let t: Vec<&str> = head.split_whitespace().collect();
        assert_eq!(t[0], "C", "case header: {head}");
        let mut bp = base.clone();
        let objects: Vec<(u32, Vec<u32>)> = t[2..]
            .iter()
            .map(|o| {
                let (i, b) = o.split_once(':').expect("node:box");
                let i: usize = i.parse().expect("node");
                (base.nodes()[i].handle.expect("a handle"), hex_list(b))
            })
            .collect();
        let (new, del) = match t[1] {
            "f32" => {
                f32_cases += 1;
                bp.update_f32(&objects.iter().map(|(h, b)| (*h, float_aabb(b))).collect::<Vec<_>>())
            }
            "u32" => {
                u32_cases += 1;
                bp.update(&objects.iter().map(|(h, b)| (*h, Aabb32 { min: [b[0], b[1], b[2]], max: [b[4], b[5], b[6]] })).collect::<Vec<_>>())
            }
            k => panic!("case kind {k}"),
        };
        let pairs = |l: &str, tag: &str| -> Vec<(u32, u32)> {
            let rest = l.strip_prefix(tag).unwrap_or_else(|| panic!("expected `{tag}`: {l}")).trim();
            if rest.is_empty() {
                return Vec::new();
            }
            rest.split_whitespace()
                .map(|p| {
                    let v = hex_list(p);
                    (v[0], v[1])
                })
                .collect()
        };
        assert_eq!(new, pairs(lines.next().expect("new pairs"), "P new"), "new pairs of {head}");
        assert_eq!(del, pairs(lines.next().expect("del pairs"), "P del"), "deleted pairs of {head}");
        let mut want_nodes: Vec<[u16; 6]> = base.nodes().iter().map(|n| n.index).collect();
        let mut want_axes: [Vec<Endpoint>; 3] = [0, 1, 2].map(|a| base.axis(a).to_vec());
        let mut digest = None;
        for l in lines.by_ref() {
            let r: Vec<&str> = l.split_whitespace().collect();
            match r[0] {
                "." => break,
                "N" => {
                    let i: usize = r[1].parse().expect("node");
                    let v: Vec<u16> = r[2..8].iter().map(|s| s.parse().expect("u16")).collect();
                    want_nodes[i] = v.try_into().expect("6 indices");
                }
                "E" => {
                    let (a, i): (usize, usize) = (r[1].parse().expect("axis"), r[2].parse().expect("index"));
                    want_axes[a][i] = Endpoint { value: r[3].parse().expect("value"), node: r[4].parse().expect("node") };
                }
                "H" => digest = Some(u64::from_str_radix(r[1], 16).expect("digest")),
                k => panic!("case row {k}"),
            }
        }
        match digest {
            Some(dg) => assert_eq!(state_digest(&bp), dg, "post-update state of {head}"),
            None => {
                let got: Vec<[u16; 6]> = bp.nodes().iter().map(|n| n.index).collect();
                assert_eq!(got, want_nodes, "nodes after {head}");
                for (a, w) in want_axes.iter().enumerate() {
                    assert_eq!(bp.axis(a), w.as_slice(), "axis {a} after {head}");
                }
            }
        }
    }
    (f32_cases, u32_cases)
}

/// The whole float update 0x9317A0 and the uint32 update 0x9321A0 on the clean-load capture's broadphase
/// (210 cases each: the hero's phantom and the other nodes moved by 0 to 300 m and resized, single and in batches
/// of 2–4, 3 % of them with a NaN min lane and 3 % with a max lane at ±5000 or +inf): the pairs in order and every
/// changed node and endpoint.
#[test]
fn the_float_and_uint32_updates_equal_the_exes_on_the_clean_load_broadphase() {
    assert_eq!(replay_cases(CL_PRE, CL_CASES), (210, 210));
}

/// The same on the mid-mission capture's broadphase (1066 nodes; batches of 2–8 of its 60 phantoms, so
/// phantom–phantom pairs and the object order count): the pairs in order and the post-update state's digest.
#[test]
fn the_float_and_uint32_updates_equal_the_exes_on_the_mid_mission_broadphase() {
    assert_eq!(replay_cases(MM_PRE, MM_CASES), (210, 210));
}
