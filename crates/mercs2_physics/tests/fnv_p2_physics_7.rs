//! Lane p2_physics_7: the exe's own bytes (`tests/fn_vectors/<va>.vec`, run by `mercs2_probe fn-vectors`) against the
//! port's items, one `#[test]` per exe function.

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
    // The signalling-NaN rule (BRIEF_LANE.md "Signalling NaNs"): on a row where a float input is a signalling NaN, the top
    // fraction bit of every NaN float output is set on both sides before the comparison. The emulator keeps an SNaN's bits
    // through `fld m32`; a real x87 quiets them (Intel's manual, INFERRED, not run on hardware).
    pub fn is_signalling(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }
    pub fn quieted(buf: &[u8], offsets: &[usize]) -> Vec<u8> {
        let mut out = buf.to_vec();
        for &o in offsets {
            let b = word(buf, o);
            if b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 {
                out[o..o + 4].copy_from_slice(&(b | 0x0040_0000).to_le_bytes());
            }
        }
        out
    }
    /// Every 4-byte word of a float block quieted (the signalling-NaN rule over a whole output block).
    pub fn quieted_all(buf: &[u8]) -> Vec<u8> {
        let offsets: Vec<usize> = (0..buf.len()).step_by(4).collect();
        quieted(buf, &offsets)
    }
    // The invalid-operation NaN (BRIEF_LANE.md "The NaN an invalid operation gives"): an invalid operation gives
    // 0xFFC00000 on x86 (x87 and SSE alike); the arm64 machine that runs the tests gives 0x7FC00000 for the same Rust.
    // The exe's word 0xFFC00000 against the port's 0x7FC00000 is therefore the same answer; any other pair is a difference.
    pub fn same_word(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
    /// The port's words against the exe's, word by word, under [`same_word`].
    pub fn assert_words(got: &[u8], want: &[u8], what: &str) {
        assert_eq!(got.len(), want.len(), "{what}: the block sizes");
        for o in (0..got.len()).step_by(4) {
            let (e, p) = (word(got, o), word(want, o));
            assert!(same_word(e, p), "{what} word at +{o:#x}: the exe {e:#010x}, the port {p:#010x}");
        }
    }
}

use mercs2_physics::hkp::activation::{final_energy_test, set_time_words};
use mercs2_physics::hkp::broadphase::{Aabb32Info, Broadphase};
use mercs2_physics::hkp::contact::ContactPoint;
use mercs2_physics::hkp::gsk::GskCache;
use mercs2_physics::hkp::input::ContactMgr;
use mercs2_physics::hkp::manifold::{match_point, remove_all, Manifold, ManifoldPoint, NO_CONTACT_POINT_ID};
use mercs2_physics::hkp::motion::Motion;
use mercs2_physics::hkp::broadphase::sort_deferred_pairs;
use mercs2_physics::hkp::ground::{cell_cast, CellTable};
use mercs2_physics::hkp::shape::{BoxShape, Convex, RootShape};
use support::{all_returned, assert_words, is_signalling, load, quieted_all, word};

/// `0x896A20` (`FUN_00896a20`, 19 bytes, cdecl): `[obj+0x4C] = s0`, `[obj+0x5C] = s1`, `eax = obj`. The object is the
/// motion's state base (`motion + 0x10`), so `+0x4C` is `com0.w` and `+0x5C` is `com1.w` (the same offsets the
/// `n9_islands` listing gate uses). The port's item is [`set_time_words`] (`activation.rs:30`). The out block is filled
/// with `0xCD` by the harness (the spec's default fill); the exe writes nothing else into it.
#[test]
fn fn_00896a20_set_time_words() {
    let v = load(include_str!("fn_vectors/00896a20.vec"), "0x00896a20");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 97);
    // outputs: [0] = eax (the object pointer the harness gave; the same in every row), [1] = the out block (96 bytes)
    let eax = rows[0].outputs[0].clone();
    let mut snan_rows = 0;
    for c in rows {
        assert_eq!(c.outputs[0], eax, "case {} eax is the object pointer, the same in every row", c.index);
        let (a, b) = (c.input_f32(0), c.input_f32(1));
        let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
        set_time_words(&mut m, a, b);
        let mut want = vec![0xCDu8; 0x60];
        want[0x4C..0x50].copy_from_slice(&m.com0[3].to_bits().to_le_bytes());
        want[0x5C..0x60].copy_from_slice(&m.com1[3].to_bits().to_le_bytes());
        let signalling = support::is_signalling(c.input_u32(0)) || support::is_signalling(c.input_u32(1));
        let (got, expect) = if signalling {
            snan_rows += 1;
            (support::quieted(&c.outputs[1], &[0x4C, 0x5C]), support::quieted(&want, &[0x4C, 0x5C]))
        } else {
            (c.outputs[1].clone(), want)
        };
        assert_eq!(got, expect, "case {} the out block (com0.w at +0x4C, com1.w at +0x5C)", c.index);
    }
    assert!(snan_rows > 0, "the signalling-NaN rule is exercised by some rows");
}

/// The port's manager for these rows: it records each removal. Nothing is added: `remove_all` only removes.
#[derive(Default)]
struct Removals(Vec<u16>);

impl ContactMgr for Removals {
    fn add_contact_point(&mut self, _point: &ContactPoint) -> u16 {
        panic!("remove_all never adds a contact point");
    }
    fn remove_contact_point(&mut self, id: u16) {
        self.0.push(id);
    }
}

/// `0x914980` (`FUN_00914980`, cdecl, 78 bytes): for each point k < np with an id other than `0xFFFF`, the manager's
/// removeContactPoint (`mgr->vtable[+0x14](id, owner)`, `0x8D4180` in the game); then nA (`+0`), nB (`+1`) and np (`+2`) = 0.
/// The spec's manager is a buffer whose vtable entry `+0x14` is the exe's own `ret 8` (`0x41D1E3`): the exe makes each call
/// and the call records nothing, so the ids the port's manager receives are compared with the ids of the input's points
/// (every point whose id is not `0xFFFF`, in point order, which is what the listing's loop `0x91498x`..`0x9149BB` calls), and
/// the three counts with the exe's. The point records and the ids table, which the exe leaves in place, are not compared (the
/// port replaces the manifold with an empty one).
#[test]
fn fn_00914980_remove_all() {
    let v = load(include_str!("fn_vectors/00914980.vec"), "0x00914980");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 102);
    let mut np_seen = [false; 5];
    let (mut call_rows, mut skip_rows) = (0, 0);
    for c in rows {
        let man = &c.inputs[0];
        let np = man[2] as usize;
        assert!(np <= 4, "case {} np is bounded by the spec", c.index);
        np_seen[np] = true;
        let point = |k: usize| {
            let at = 4 + 8 * k;
            ManifoldPoint {
                dim_a: man[at],
                dim_b: man[at + 1],
                contact_point_id: u16::from_le_bytes([man[at + 2], man[at + 3]]),
                vertices: [man[at + 4], man[at + 5], man[at + 6], man[at + 7]],
            }
        };
        let points: Vec<ManifoldPoint> = (0..np).map(point).collect();
        let want_calls: Vec<u16> = points.iter().map(|p| p.contact_point_id).filter(|&id| id != NO_CONTACT_POINT_ID).collect();
        call_rows += usize::from(!want_calls.is_empty());
        skip_rows += usize::from(points.iter().any(|p| p.contact_point_id == NO_CONTACT_POINT_ID));
        let mut manifold = Manifold { num_a: man[0], num_b: man[1], points, ids: Vec::new() };
        let mut mgr = Removals::default();
        remove_all(&mut manifold, &mut mgr);
        assert_eq!(mgr.0, want_calls, "case {} the removed ids, in point order", c.index);
        let out = &c.outputs[0];
        assert_eq!(
            [out[0], out[1], out[2]],
            [manifold.num_a, manifold.num_b, manifold.num_points()],
            "case {} the counts nA, nB, np",
            c.index
        );
    }
    assert!(np_seen.iter().all(|&s| s), "every count np = 0..=4 is in the vectors");
    assert!(call_rows > 20 && skip_rows >= 3, "rows with a call ({call_rows}) and rows with a skipped 0xFFFF id ({skip_rows})");
}

fn vec4_bytes(v: [f32; 4]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_bits().to_le_bytes()).collect()
}

/// `0x92F690` (`FUN_0092f690`, thiscall, `ret 8`, x87): the broadphase's getExtents. Reads this+0x40..0x4C (offsetLow)
/// and this+0x60..0x68 (scale x, y, z); writes min = −offsetLow to `out min` and max_k = f32(f32(f32(1/scale_k)·65532) + min_k), max.w = f32(65532 + min.w), to `out max`. The port's item is [`Broadphase::extents`] (`broadphase.rs`);
/// the fields it reads are public, so the test sets them on a broadphase built by the port's constructor.
#[test]
fn fn_0092f690_extents() {
    let v = load(include_str!("fn_vectors/0092f690.vec"), "0x0092f690");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 157);
    // outputs: [0] = eax, [1] = edx (the harness's out-block addresses, the same in every row), [2] = out:s0 (min),
    // [3] = out:s1 (max). The exe's `ret 8` pops the two out pointers; the port's item returns the two blocks.
    let (eax0, edx0) = (rows[0].outputs[0].clone(), rows[0].outputs[1].clone());
    let mut snan_rows = 0;
    for c in rows {
        assert_eq!(c.outputs[0], eax0, "case {} eax, the out max address, the same in every row", c.index);
        assert_eq!(c.outputs[1], edx0, "case {} edx, the out min address, the same in every row", c.index);
        let obj = &c.inputs[0];
        let f = |o: usize| f32::from_bits(word(obj, o));
        let info = Aabb32Info::from_world_aabb([-4096.0, -512.0, -4096.0, 0.0], [4096.0, 512.0, 4096.0, 0.0]);
        let mut bp = Broadphase::<u32>::new([-4096.0, -512.0, -4096.0, 0.0], [4096.0, 512.0, 4096.0, 0.0], 0, &info);
        bp.offset_low = [f(0x40), f(0x44), f(0x48), f(0x4C)];
        bp.scale = [f(0x60), f(0x64), f(0x68), f(0x6C)];
        let (min, max) = bp.extents();
        let signalling = [0x40, 0x44, 0x48, 0x4C, 0x60, 0x64, 0x68].iter().any(|&o| is_signalling(word(obj, o)));
        let (got_min, got_max, want_min, want_max) = if signalling {
            snan_rows += 1;
            (quieted_all(&c.outputs[2]), quieted_all(&c.outputs[3]), quieted_all(&vec4_bytes(min)), quieted_all(&vec4_bytes(max)))
        } else {
            (c.outputs[2].clone(), c.outputs[3].clone(), vec4_bytes(min), vec4_bytes(max))
        };
        assert_words(&got_min, &want_min, &format!("case {} out min", c.index));
        assert_words(&got_max, &want_max, &format!("case {} out max", c.index));
    }
    assert!(snan_rows > 0, "the signalling-NaN rule is exercised by some rows");
}

/// `0x914800` (`FUN_00914800`, cdecl, `ret`): the match of the GSK cache to a manifold point. The first loop takes the
/// first point whose dims equal the cache's and whose ids equal the cache's (0x914824..0x9148B6), swaps it into slot 0
/// (0x914937) and answers 1; with no such point and a cache dim of 1, the second loop zeroes the first point that shares
/// the vertex (0x9148BC..0x91492D); the answer is 0. The port's item is [`match_point`] (`manifold.rs`). The manifold
/// block is rebuilt from the port's result over the input bytes: the records and the id table it writes, nothing else.
/// `al` is the bool answer (the rest of `eax` is not a bool and is not compared). The vertex bytes of every row are
/// multiples of 0x10, the only values the manifold's writers store (see `gen_914800.sh`).
#[test]
fn fn_00914800_match_point() {
    let v = load(include_str!("fn_vectors/00914800.vec"), "0x00914800");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 59);
    let (mut answers_true, mut answers_false) = (0, 0);
    for c in rows {
        let b = &c.inputs[0];
        let k = &c.inputs[1];
        let np = usize::from(b[2]);
        assert!(np <= 4, "case {} np is bounded by the spec", c.index);
        let nids = usize::from(b[0]) + usize::from(b[1]);
        let table = 4 + 8 * np;
        let ids: Vec<u16> = (0..nids).map(|i| u16::from_le_bytes([b[table + 2 * i], b[table + 2 * i + 1]])).collect();
        let points: Vec<ManifoldPoint> = (0..np)
            .map(|i| {
                let at = 4 + 8 * i;
                ManifoldPoint {
                    dim_a: b[at],
                    dim_b: b[at + 1],
                    contact_point_id: u16::from_le_bytes([b[at + 2], b[at + 3]]),
                    vertices: [b[at + 4], b[at + 5], b[at + 6], b[at + 7]],
                }
            })
            .collect();
        let mut man = Manifold { num_a: b[0], num_b: b[1], points, ids };
        let cache = GskCache {
            vertex_ids: [word16(k, 0), word16(k, 2), word16(k, 4), word16(k, 6)],
            dim_a: k[8],
            dim_b: k[9],
            max_dims: k[10],
            flags: k[11],
        };
        let answer = match_point(&mut man, &cache);
        let mut want = b.clone();
        for (i, p) in man.points.iter().enumerate() {
            let at = 4 + 8 * i;
            want[at] = p.dim_a;
            want[at + 1] = p.dim_b;
            want[at + 2..at + 4].copy_from_slice(&p.contact_point_id.to_le_bytes());
            want[at + 4..at + 8].copy_from_slice(&p.vertices);
        }
        for (i, id) in man.ids.iter().enumerate() {
            want[table + 2 * i..table + 2 * i + 2].copy_from_slice(&id.to_le_bytes());
        }
        assert_eq!(c.outputs[1], want, "case {} the manifold block (points, then the id table)", c.index);
        assert_eq!(c.output_u32(0) & 0xFF, u32::from(answer), "case {} the bool answer in al", c.index);
        if answer {
            answers_true += 1;
        } else {
            answers_false += 1;
        }
    }
    assert!(answers_true > 0 && answers_false > 0, "both answers are in the vectors ({answers_true} true, {answers_false} false)");
}

fn word16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

/// The motion block `Q` of the exe's `0x8EBD70` (offsets from `Q`, see `fn_vectors/008ebd70.yaml`): radius `+0xB0`, the
/// two deactivation counts (u16 at `+0xA` and `+0xC`; the exe reads their low bytes), linear velocity `+0xD0`, angular
/// velocity `+0xE0`, the references' w at `+0xFC` and `+0x10C`.
fn motion_from_block(q: &[u8]) -> Motion {
    let f = |o: usize| f32::from_bits(word(q, o));
    let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
    m.object_radius = f(0xB0);
    m.deactivation_num_inactive_frames = [u16::from(q[0xA]) | (u16::from(q[0xB]) << 8), u16::from(q[0xC]) | (u16::from(q[0xD]) << 8)];
    m.linear_velocity = [f(0xD0), f(0xD4), f(0xD8), f(0xDC)];
    m.angular_velocity = [f(0xE0), f(0xE4), f(0xE8), f(0xEC)];
    m.deactivation_ref_position = [[0.0, 0.0, 0.0, f(0xFC)], [0.0, 0.0, 0.0, f(0x10C)]];
    m
}

/// `0x8EBD70` (`FUN_008EBD70`, cdecl, pops 0, x87): the final energy test of an island's motions. Arguments: stepInfo
/// (not read), entities (n object pointers, in order), n and the stride 0xD0. Each object's motion block is `object +
/// 0xD0` ([`motion_from_block`]); the port's item is [`final_energy_test`] (`activation.rs`). The answer is `al`, the
/// bool (`0x8EBE6C`, `0x8EBE70`). No float is an output, so the signalling-NaN rule does not apply: a signalling and a
/// quiet NaN are both unordered for the comparisons on both sides.
#[test]
fn fn_008ebd70_final_energy_test() {
    let v = load(include_str!("fn_vectors/008ebd70.vec"), "0x008ebd70");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 723);
    let (mut yes, mut no) = (0, 0);
    let mut by_count = [0usize; 4];
    let mut capped = 0;
    for c in rows {
        let n = c.input_u32(2) as usize;
        assert!(n <= 3, "case {} n is bounded by the spec", c.index);
        assert_eq!(c.input_u32(3), 0xD0, "case {} the stride is 0xD0", c.index);
        by_count[n] += 1;
        let objects = [&c.inputs[4], &c.inputs[5], &c.inputs[6]];
        let motions: Vec<Motion> = (0..n).map(|k| motion_from_block(&objects[k][0xD0..])).collect();
        if motions.iter().any(|m| m.object_radius > 1.0) {
            capped += 1;
        }
        let answer = final_energy_test(&motions);
        assert_eq!(c.output_u32(0) & 0xFF, u32::from(answer), "case {} the bool answer in al", c.index);
        if answer {
            yes += 1;
        } else {
            no += 1;
        }
    }
    assert!(by_count.iter().all(|&k| k > 0), "every count n = 0..=3 is in the vectors: {by_count:?}");
    assert!(yes > 0 && no > 0, "both answers are in the vectors ({yes} true, {no} false)");
    assert!(capped > 0, "the radius cap (r > 1) is exercised by some rows");
}

/// `0x8F8360` (`FUN_008F8360`, cdecl, pops 0): the Hoare quicksort of the deferred pairs, `(items, lo, hi, cmp)` with
/// `cmp = 0x8F6AF0` in every row (`fn_vectors/008f8360.yaml`). The exe runs its own `0x8F6AF0`. The port's item for this
/// call is [`sort_deferred_pairs`] (`broadphase.rs:1429`, what `FUN_008F7220` does around `0x8F8360`): it swaps a pair into
/// uid order, then sorts with [`hoare_quicksort`] and its own comparator closure. The test calls that item, with the uid of
/// a pointer as the key the spec gave its object (dword at `+0xC0`; the spec's relative bytes are 0 and its flag 1), so no
/// comparator is written in the test. The spec's keys keep every record's key(a) <= key(b) (a objects -2..0, b objects
/// 0..2), so the item's first step (swap when uid(b) < uid(a)) never fires and the item sorts exactly the records the exe
/// sorted: the test asserts that for every row. Compared: the whole 32-byte items block the exe leaves.
#[test]
fn fn_008f8360_hoare_quicksort() {
    let v = load(include_str!("fn_vectors/008f8360.vec"), "0x008f8360");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 271);
    let mut by_hi = [0usize; 4];
    let (mut ties_a, mut ties_b, mut moved) = (0, 0, 0);
    for c in rows {
        assert_eq!(c.input_u32(1), 0, "case {} lo is 0", c.index);
        assert_eq!(c.input_u32(3), 0x008F_6AF0, "case {} the comparator is 0x8F6AF0", c.index);
        let hi = c.input_u32(2) as usize;
        assert!((1..=3).contains(&hi), "case {} hi is bounded by the spec", c.index);
        by_hi[hi] += 1;
        let items_in = &c.inputs[0];
        // The object keys: the dword at +0xC0 of a0..a3 (args 4..7) and b0..b3 (args 8..11).
        let key_a: Vec<i32> = (0..4).map(|k| word(&c.inputs[4 + k], 0xC0) as i32).collect();
        let key_b: Vec<i32> = (0..4).map(|k| word(&c.inputs[8 + k], 0xC0) as i32).collect();
        for k in 0..4 {
            assert!(key_a[k] <= key_b[k], "case {} record {k}: key(a) <= key(b), so the item's swap step does nothing", c.index);
        }
        if (0..4).any(|i| (i + 1..4).any(|j| key_a[i] == key_a[j])) {
            ties_a += 1;
        }
        if (0..4).any(|i| (i + 1..4).any(|j| key_a[i] == key_a[j] && key_b[i] == key_b[j])) {
            ties_b += 1;
        }
        // Pointer value -> key: record k holds a_k's pointer and b_k's pointer.
        let mut key_of: std::collections::HashMap<u32, i32> = std::collections::HashMap::new();
        for k in 0..4 {
            for (word_at, key) in [(8 * k, key_a[k]), (8 * k + 4, key_b[k])] {
                let p = word(items_in, word_at);
                let prev = *key_of.entry(p).or_insert(key);
                assert_eq!(prev, key, "case {} one pointer is one object", c.index);
            }
        }
        let mut items: Vec<(u32, u32)> = (0..4).map(|k| (word(items_in, 8 * k), word(items_in, 8 * k + 4))).collect();
        sort_deferred_pairs(&mut items[..=hi], |h| key_of[&h]);
        let want: Vec<u8> = items.iter().flat_map(|(a, b)| a.to_le_bytes().into_iter().chain(b.to_le_bytes())).collect();
        assert_eq!(c.outputs[0], want, "case {} the items block after the sort", c.index);
        if want != *items_in {
            moved += 1;
        }
    }
    assert!(by_hi[1..].iter().all(|&k| k > 0), "every hi 1..=3 is in the vectors: {by_hi:?}");
    assert!(ties_a > 0, "some rows have equal a keys (the comparator's tie branch)");
    assert!(ties_b > 0, "some rows have equal a and equal b keys (the comparator's second compare on a tie)");
    assert!(moved > 0, "some rows reorder the items");
}

/// `0x442030` (`FUN_00442030`, cdecl, ecx = the cell, `[esp+4]` = the value; 193 bytes): stores the value in the table slot
/// of the cell's root-shape box, `[index·4 + 0xE793A0] = value`, or nothing (ecx = 0, no root shape, a box outside the table).
/// The row runs the exe's callee chain as it is: `0x41E6A0`, `0x41DC50` and the root lookup `0x41D1C0` all jump through
/// SecuROM slots (`0x02455A58`, `0x02455858`, and `0x02450110` in the middle of `0x41D1C0`), which `slots: auto` follows to
/// the bodies the captures hold (`fn_vectors/00442030.yaml`); the key the function passes, `0xEEEEFFFF`, makes `0x41D1C0`
/// answer `[[cell+0x34]+0x10]` without the shape registry. The port's items are [`CellTable::store`] with the box of the
/// port's [`BoxShape::get_aabb`] under the body's transform (the spec fixes the rotation to the identity; the box's centre
/// is the translation). Compared: the whole 400-slot table after the call (value or 0 per slot).
#[test]
fn fn_00442030_cell_store() {
    let v = load(include_str!("fn_vectors/00442030.vec"), "0x00442030");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 112);
    let (mut stored, mut nothing, mut no_cell, mut no_root) = (0, 0, 0, 0);
    let mut slots_hit = std::collections::BTreeSet::new();
    for c in rows {
        let cell = &c.inputs[0];
        let value = c.input_u32(1);
        let mut table = CellTable::<u32>::new();
        if cell.is_empty() {
            no_cell += 1;
        } else if c.inputs[3].is_empty() {
            no_root += 1;
        } else {
            let body = &c.inputs[4];
            let shape = &c.inputs[5];
            let f = |b: &[u8], o: usize| f32::from_bits(word(b, o));
            let t: [f32; 16] = std::array::from_fn(|k| f(body, 0xE0 + 4 * k));
            let box_shape = BoxShape { radius: f(shape, 0x10), half_extents: [f(shape, 0x20), f(shape, 0x24), f(shape, 0x28), f(shape, 0x2C)] };
            table.store(&box_shape.get_aabb(&t, 0.0), Some(value));
        }
        let mut want = vec![0u8; 1600];
        for (slot, val) in table.entries() {
            want[4 * slot..4 * slot + 4].copy_from_slice(&val.to_le_bytes());
            slots_hit.insert(slot);
        }
        assert_eq!(c.outputs[0], want, "case {} the table after the call", c.index);
        if want.iter().any(|&b| b != 0) {
            stored += 1;
        } else {
            nothing += 1;
        }
    }
    assert!(stored > 40, "rows that store a value ({stored})");
    assert!(slots_hit.len() > 10, "the stores land in many slots ({slots_hit:?})");
    assert!(nothing > 5, "rows that store nothing ({nothing}, of which {no_cell} without a cell and {no_root} without a root)");
    assert!(no_cell == 1 && no_root == 1, "the null-cell and null-info rows are in the vectors");
}

/// `0x442100` (`FUN_00442100`, cdecl, edi = the cell; 395 bytes): one ray straight down through the cell's root shape at
/// (x, z): `al` = 1 and `[h]`, `[n]` written on a hit, `al` = 0 and neither written on a miss. The root shape comes from
/// `0x41D1C0` through the mid-body SecuROM slot `0x02450110` (`slots: auto`, `fn_vectors/00442100.yaml`) with the key
/// `0xEEEEFFFF`, which answers `[[cell+0x34]+0x10]` without the shape registry; the root is an hkpBoxShape whose castRay the
/// exe runs (its monitor record is skipped by the zeroed Havok memory block the spec gives thread slot 23). The port's item is
/// [`cell_cast`] on [`RootShape::Convex`] of the box, origin = the body's translation (`+0x110`). Compared: `al`, then on a
/// hit `h` and the three normal lanes, bit for bit (the signalling-NaN rule and the invalid-operation NaN pair, see
/// `support`); on a miss the exe's `h` and `n` still hold the harness's 0xCD fill.
#[test]
fn fn_00442100_cell_cast() {
    let v = load(include_str!("fn_vectors/00442100.vec"), "0x00442100");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 275);
    let (mut hits, mut misses, mut snan_rows) = (0, 0, 0);
    for c in rows {
        let (x, z) = (f32::from_bits(c.input_u32(0)), f32::from_bits(c.input_u32(1)));
        let (body, shape) = (&c.inputs[6], &c.inputs[7]);
        let f = |b: &[u8], o: usize| f32::from_bits(word(b, o));
        let origin = [f(body, 0x110), f(body, 0x114), f(body, 0x118)];
        let root = RootShape::Convex(Convex::Box(BoxShape { radius: f(shape, 0x10), half_extents: [f(shape, 0x20), f(shape, 0x24), f(shape, 0x28), f(shape, 0x2C)] }));
        let snan = [x, z, origin[0], origin[1], origin[2], f(shape, 0x10), f(shape, 0x20), f(shape, 0x24), f(shape, 0x28), f(shape, 0x2C)]
            .iter()
            .any(|a| is_signalling(a.to_bits()));
        if snan {
            snan_rows += 1;
        }
        let got = cell_cast(&root, origin, x, z, None).expect("the box's castRay is ported");
        let al = c.output_u32(0) & 0xFF;
        assert_eq!(al, u32::from(got.is_some()), "case {} the answer in al", c.index);
        match got {
            Some((h, n)) => {
                hits += 1;
                let exe: Vec<u32> = std::iter::once(word(&c.outputs[1], 0)).chain((0..3).map(|k| word(&c.outputs[2], 4 * k))).collect();
                let port: Vec<u32> = std::iter::once(h.to_bits()).chain(n.iter().map(|a| a.to_bits())).collect();
                let (exe, port) = if snan { (quieted_all(&words_to_bytes(&exe)), quieted_all(&words_to_bytes(&port))) } else { (words_to_bytes(&exe), words_to_bytes(&port)) };
                for k in 0..4 {
                    let (e, p) = (word(&exe, 4 * k), word(&port, 4 * k));
                    assert!(e == p || (e == 0xFFC0_0000 && p == 0x7FC0_0000), "case {} word {k} (h, n0, n1, n2) the exe {e:#010x}, the port {p:#010x}", c.index);
                }
            }
            None => {
                misses += 1;
                assert!(c.outputs[1].iter().chain(c.outputs[2].iter()).all(|&b| b == 0xCD), "case {} a miss writes neither h nor n", c.index);
            }
        }
    }
    assert!(hits > 20 && misses > 20, "both answers are in the vectors ({hits} hits, {misses} misses)");
    assert!(snan_rows > 0, "the signalling-NaN rule is exercised by some rows");
}

fn words_to_bytes(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|x| x.to_le_bytes()).collect()
}
