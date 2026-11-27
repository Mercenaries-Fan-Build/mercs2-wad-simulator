//! Table gates of the island port: three against the listing interpreter and four against the
//! captures (`20261103_new-game-first-mission-start`, `20261021_chris-jacobs-flying-winch`, and for
//! the master records `20261021_chris-jacobs-mid-mission`).
//!
//! **Listing tables.** Every expected word is what the listing interpreter `x86mini_n9.py` left in
//! memory after executing the objdump listing of the function in `mercs2_unpacked.exe` (pc-v10): x87
//! arithmetic exact-rational and rounded at precision control 53, every `fstp dword` rounded to f32;
//! `_CIsqrt` `0x9EE730` runs as an x87 `fsqrt`. No expected word comes from a transcription. A test
//! on one of them proves the port's function equal to the listing on the table's rows:
//! [`collapse_motion_state`] (`FUN_008978E0`), [`set_time_words`] (`FUN_00896A20`), and
//! [`hoare_quicksort`] with [`dirty_less`] (`FUN_0092F040` with `0x6B1C40`: the final array and
//! every comparator call in order; the array's stores are not observed here).
//!
//! **Capture tables.** Every word is the capture's own. A snapshot holds states, not the course
//! that led to them, so these tests show the captured state consistent with the rules the port
//! implements; where one runs port code on captured words, its doc says so.
//!
//! The generator, with the listings it runs, is
//! <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n9/gate/islands/gate_tables_islands.py>;
//! the interpreter it imports is in the notes repo's
//! [`havok_contact/n9/time/`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/tree/main/docs/reverse_engineer/havok_contact/n9/time);
//! the specs are
//! [`islands_followup.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/islands_followup.md)
//! and
//! [`n7/caps/census.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n7/caps/census.md).
//! `gate_data/n9_islands/index.txt` gives each table's function, row count and command.

use std::cell::RefCell;
use std::collections::HashMap;

use super::activation::{collapse_motion_state, set_time_words, transform_from_sweep};
use super::entities::Entities;
use super::entity::{Material, RigidBody, RESPONSE_SIMPLE_CONTACT};
use super::havok_world::{dirty_less, master_position};
use super::island::Island;
use super::motion::Motion;
use super::shape_gate_n5::{gate_with, index_rows, Cursor};
use super::sort::hoare_quicksort;

const INDEX: &str = include_str!("gate_data/n9_islands/index.txt");
/// Island `+0x44` of an island that never slept (the constructor's −10.0).
const NEVER_SLEPT: u32 = 0xC120_0000;
/// How a null slot is named in `quicksort.txt`.
const NULL: u32 = 0xFFFF_FFFF;

fn gate(file: &'static str, text: &str, f: impl FnMut(&mut Cursor) -> Vec<u32>) {
    gate_with(INDEX, &[], file, text, f);
}

/// The rows of a capture table: the words left and right of ` | `; the row count is `index.txt`'s.
fn capture_rows(file: &'static str, text: &str) -> Vec<(Vec<u32>, Vec<u32>)> {
    let words = |s: &str| -> Vec<u32> { s.split_whitespace().map(|t| u32::from_str_radix(t, 16).unwrap_or_else(|e| panic!("{file}: word {t:?}: {e}"))).collect() };
    let rows: Vec<(Vec<u32>, Vec<u32>)> = text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let (left, right) = l.split_once(" | ").unwrap_or_else(|| panic!("{file}: line {l:?} has no ` | `"));
            (words(left), words(right))
        })
        .collect();
    assert_eq!(rows.len(), index_rows(INDEX, file), "{file}: rows against index.txt");
    rows
}

/// A motion whose state words `+0x00`..`+0x8C` are `w` (the rotation columns, the translation, com0,
/// com1, rot0, rot1, comLocal).
fn motion_of(w: &[u32]) -> Motion {
    let v = |k: usize| [0, 1, 2, 3].map(|l| f32::from_bits(w[4 * k + l]));
    let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
    m.rotation = [v(0), v(1), v(2)];
    (m.translation, m.com0, m.com1, m.rot0, m.rot1, m.com_local) = (v(3), v(4), v(5), v(6), v(7), v(8));
    m
}

fn state_words(m: &Motion) -> Vec<u32> {
    m.rotation.iter().chain([&m.translation, &m.com0, &m.com1, &m.rot0, &m.rot1, &m.com_local]).flat_map(|v| v.map(f32::to_bits)).collect()
}

/// `FUN_008978E0` (`collapse_motion_state.txt`): proves [`collapse_motion_state`] equal to the
/// listing on 350 motion states of nine kinds.
#[test]
fn collapse_motion_state_is_the_listing() {
    gate("collapse_motion_state.txt", include_str!("gate_data/n9_islands/collapse_motion_state.txt"), |c| {
        let t = c.f();
        let words: Vec<u32> = (0..36).map(|_| c.word()).collect();
        let mut m = motion_of(&words);
        collapse_motion_state(t, &mut m);
        state_words(&m)
    });
}

/// `FUN_00896A20` (`set_time_words.txt`): proves [`set_time_words`] equal to the listing on 20 rows.
#[test]
fn set_time_words_is_the_listing() {
    gate("set_time_words.txt", include_str!("gate_data/n9_islands/set_time_words.txt"), |c| {
        let (a, b) = (c.f(), c.f());
        let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
        (m.com0[3], m.com1[3]) = (c.f(), c.f());
        set_time_words(&mut m, a, b);
        vec![m.com0[3].to_bits(), m.com1[3].to_bits()]
    });
}

/// `FUN_0092F040` with `0x6B1C40` (`quicksort.txt`): proves [`hoare_quicksort`] with [`dirty_less`]
/// equal to the listing on 440 arrays, in the final array and in every comparator call in order.
#[test]
fn the_dirty_list_sort_is_the_listing() {
    gate("quicksort.txt", include_str!("gate_data/n9_islands/quicksort.txt"), |c| {
        let n = c.word() as usize;
        // (the element's index in the input, its uid); a null slot is `None`.
        let mut items: Vec<Option<(u32, u32)>> = (0..n)
            .map(|k| {
                let (present, uid) = (c.word(), c.word());
                (present == 1).then_some((k as u32, uid))
            })
            .collect();
        let name = |x: &Option<(u32, u32)>| x.map_or(NULL, |v| v.0);
        let calls = RefCell::new(Vec::new());
        let less = |a: &Option<(u32, u32)>, b: &Option<(u32, u32)>| {
            calls.borrow_mut().extend([name(a), name(b)]);
            dirty_less(a.map(|v| v.1), b.map(|v| v.1))
        };
        hoare_quicksort(&mut items, &less, 0, n as i32 - 1);
        let calls = calls.into_inner();
        items.iter().map(name).chain([calls.len() as u32 / 2]).chain(calls).collect()
    });
}

/// One row of `capture_bodies.txt`.
struct CapturedBody {
    capture: u32,
    uid: u32,
    active: bool,
    island_time: u32,
    /// The motion state as captured.
    motion: Motion,
    velocities: [u32; 8],
    link_58: u32,
    link_5a: u32,
}

fn captured_bodies() -> Vec<CapturedBody> {
    capture_rows("capture_bodies.txt", include_str!("gate_data/n9_islands/capture_bodies.txt"))
        .into_iter()
        .map(|(l, r)| {
            assert_eq!((l.len(), r.len()), (16, 34));
            // +0x00..+0x3C, com0, com1, rot0, rot1, comLocal.
            let words: Vec<u32> = r[..20].iter().chain(&l[4..8]).chain(&r[20..24]).chain(&l[8..16]).copied().collect();
            CapturedBody { capture: l[0], uid: l[1], active: l[2] == 1, island_time: l[3], motion: motion_of(&words), velocities: r[24..32].try_into().unwrap(), link_58: r[32], link_5a: r[33] }
        })
        .collect()
}

/// `capture_bodies.txt`, all 135 non-fixed bodies of the two captures, awake or asleep: the rotation
/// columns and the translation are what [`transform_from_sweep`] (the tail of `FUN_008978E0`) gives
/// from the captured rot1, com1 and comLocal, bit for bit. This runs port code on captured words:
/// it proves that tail's arithmetic on 135 states. It does not show which function wrote each
/// captured transform (an awake body's is its integrator's).
#[test]
fn the_captured_transforms_follow_from_their_sweeps() {
    let bodies = captured_bodies();
    assert_eq!(bodies.len(), 135);
    for b in &bodies {
        let mut m = b.motion.clone();
        transform_from_sweep(&mut m);
        assert_eq!(state_words(&m), state_words(&b.motion), "capture {} uid 0x{:X}", b.capture, b.uid);
    }
}

/// `capture_bodies.txt`, the 97 bodies in inactive islands, against what putting an island to sleep
/// leaves (`0x6B1F00`) and what an add leaves in a body that was never woken:
///
/// - both velocities are zero, rot0 = rot1, com0.xyz = com1.xyz and com1.w = +0.0 on all 97;
/// - the 25 whose island's `+0x44` is not −10.0 have com0.w = that `+0x44`, the time
///   `FUN_008978E0` collapsed them at (a second collapse is no test of the first: it renormalises
///   the quaternion, which moves a captured one by an ulp or two);
/// - the 72 whose island never slept have com0.w = +0.0 (the adds' `FUN_00896A20(0, 0)`) and a link
///   `+0x5A` of 0, which with their zero velocities is why the link's entity-added callback left
///   them asleep;
/// - the link's `+0x58` is 0 on every one of them and 1 on each of the 38 bodies in active islands.
///
/// This shows the captures consistent with the rules and runs no port code; no capture holds a
/// body before and after its sleep.
#[test]
fn the_captured_sleeping_bodies_are_as_the_sleep_leaves_them() {
    let bodies = captured_bodies();
    let (mut timer, mut never, mut awake) = (0, 0, 0);
    for b in &bodies {
        let who = format!("capture {} uid 0x{:X}", b.capture, b.uid);
        if b.active {
            awake += 1;
            assert_eq!(b.link_58, 1, "{who}");
            continue;
        }
        let m = &b.motion;
        assert_eq!(b.velocities, [0; 8], "{who}");
        assert_eq!((m.rot0.map(f32::to_bits), m.com0[..3].iter().map(|x| x.to_bits()).collect::<Vec<_>>()), (m.rot1.map(f32::to_bits), m.com1[..3].iter().map(|x| x.to_bits()).collect::<Vec<_>>()), "{who}");
        assert_eq!((m.com1[3].to_bits(), b.link_58), (0, 0), "{who}");
        if b.island_time == NEVER_SLEPT {
            never += 1;
            assert_eq!((m.com0[3].to_bits(), b.link_5a), (0, 0), "{who}");
        } else {
            timer += 1;
            assert_eq!(m.com0[3].to_bits(), b.island_time, "{who}");
        }
    }
    assert_eq!((awake, never, timer), (38, 72, 25));
}

/// A fixed-size stand-in body for an island's entity array.
fn body() -> RigidBody {
    RigidBody::new(Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2), Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 0.0, restitution: 0.0 }, 0xFFFF_FFFF, 0)
}

/// `capture_islands.txt`, all 39 islands of the two captures' active and inactive arrays:
///
/// - `+0x20` is the island's index in its array, and the low nibble of `+0x26` is 5 in the active
///   array and 0 in the inactive one;
/// - the first active island holds the most entities of the active array (`0x6B1260`'s and
///   `0x6B1D80`'s largest-first swap);
/// - each entity's `+0x94` is its place in the island's array, the index [`Island::add_entity`]
///   writes when the entities are added in the captured order (port code on the captured order);
/// - in an island with constraints, each entity's `+0x90` is 0x80·(place + 1), the accumulator
///   offset `FUN_008FD040` writes at each solve (`super::island::solve_island` numbers the
///   accumulators the same way);
/// - `+0x1C` is the number of master records of the island's entities (`capture_masters.txt`).
///
/// This shows the captured tables consistent with the port's bookkeeping rules; the order of each
/// array is the result of adds, merges and removals no capture records.
#[test]
fn the_captured_island_tables_hold_the_bookkeeping_rules() {
    let masters: HashMap<(u32, u32), u32> = capture_rows("capture_masters.txt", include_str!("gate_data/n9_islands/capture_masters.txt")).into_iter().map(|(l, _)| ((l[0], l[1]), l[2])).collect();
    let rows = capture_rows("capture_islands.txt", include_str!("gate_data/n9_islands/capture_islands.txt"));
    let mut largest: HashMap<u32, (usize, usize)> = HashMap::new();
    for (l, r) in &rows {
        let (capture, active, index, constraints, n) = (l[0], l[1] == 1, l[2], l[3], l[4] as usize);
        let who = format!("capture {capture} {} island {index}", if active { "active" } else { "inactive" });
        assert_eq!((l.len(), r.len()), (5 + n, 2 + 2 * n), "{who}");
        assert_eq!((r[0], r[1] & 0xF), (index, if active { 5 } else { 0 }), "{who}");
        let mut entities = Entities::default();
        let mut island = Island::new();
        for _ in 0..n {
            let e = entities.add_body(body());
            island.add_entity(0, &mut entities, e);
        }
        let places: Vec<u32> = island.entities.iter().map(|&e| u32::from(entities.bodies[e].storage_index())).collect();
        assert_eq!(places, r[2..2 + n], "{who}: +0x94");
        if constraints > 0 {
            let offsets: Vec<u32> = (0..n as u32).map(|k| 0x80 * (k + 1)).collect();
            assert_eq!(offsets, r[2 + n..], "{who}: +0x90");
        }
        let records: u32 = l[5..].iter().map(|uid| masters.get(&(capture, *uid)).copied().unwrap_or(0)).sum();
        assert_eq!(records, constraints, "{who}: +0x1C");
        if active {
            let best = largest.entry(capture).or_insert((n, n));
            if index == 0 {
                best.0 = n;
            }
            best.1 = best.1.max(n);
        }
    }
    assert_eq!(rows.len(), 39);
    for (capture, (first, most)) in largest {
        assert_eq!(first, most, "capture {capture}: the first active island is the largest");
    }
}

/// `capture_masters.txt`, the 28 master records of the 24 entities that hold any (23 records in
/// the winch capture, 5 in `20261021_chris-jacobs-mid-mission`, which only this table reads): each
/// record names its entity as A or B, and each list is in the order `FUN_008E1030`'s insert gives:
/// inserting a list's records with [`master_position`] in the captured order and in the reverse
/// order both end in the captured order (port code on captured keys; the four lists of two records
/// are the ones this tells apart). The keys of one list are distinct, so the insert's "after its
/// equals" is not exercised by a capture.
#[test]
fn the_captured_master_lists_are_in_the_inserts_order() {
    let rows = capture_rows("capture_masters.txt", include_str!("gate_data/n9_islands/capture_masters.txt"));
    let (mut records, mut pairs) = (0, 0);
    for (l, r) in &rows {
        let (capture, uid, n) = (l[0], l[1], l[2] as usize);
        assert_eq!(r.len(), 3 * n, "capture {capture} uid 0x{uid:X}");
        let captured: Vec<(u32, u32, u32)> = r.chunks(3).map(|k| (k[0], k[1], k[2])).collect();
        assert!(captured.iter().all(|k| k.1 == uid || k.2 == uid), "capture {capture} uid 0x{uid:X}: {captured:X?}");
        assert!(captured.windows(2).all(|w| w[0] != w[1]), "capture {capture} uid 0x{uid:X}: equal keys");
        for order in [captured.clone(), captured.iter().rev().copied().collect()] {
            let mut list: Vec<(u32, u32, u32)> = Vec::new();
            for key in order {
                let at = master_position(list.iter().copied(), &key);
                list.insert(at, key);
            }
            assert_eq!(list, captured, "capture {capture} uid 0x{uid:X}");
        }
        records += n;
        pairs += n - 1;
    }
    assert_eq!((rows.len(), records, pairs), (24, 28, 4));
}
