//! Table gates of the world ray cast's broadphase walk ([`super::broadphase::Broadphase::cast_ray`],
//! `hkp3AxisSweep` slot `+0x54` `0x933130`) against the executable's own bytes on the world sweeps of two
//! captures.
//!
//! The tables (`gate_data/n12_world_raycast/`) are made by the notes repo's
//! [`havok_contact/n12_world_raycast/gates/gate_walk.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/gates/gate_walk.py),
//! which executes `0x933130` from the exe's bytes in the N11 emulator on the capture's memory with the
//! collector's slot `+4` hooked:
//!
//! - `sweep_{NG,MM}.tsv`: the captured sweep `[[[0x117504C]+0x23C]+0x54]` (offsetLow `+0x40`, scale
//!   `+0x60`, `+0xDC`, every node's six endpoint indices, the three axes' endpoints) of
//!   `20261103_new-game-first-mission-start` (NG, 91 nodes) and `20261021_chris-jacobs-mid-mission`
//!   (MM, 1066 nodes);
//! - `walk_{NG,MM}.tsv`: one row per call (seed 1201 NG, 1202 MM): the start, 1–3 ends, and every
//!   (node, cast) the walk handed to the collector in order with the earlyOut the generator's scripted
//!   collector returned (a closest-hit collector's shape: per cast a running value from 1.0 that drops
//!   at random visits). The `edge` rows (a third of them) set the earlyOut at the first visit to one of
//!   the crossing fractions the exe itself computes on that ray (read at `0x933A45`), exactly or one
//!   ulp either side, so the stop rule and every rounding of a crossing decide them. The `cached` rows
//!   (a quarter) walk an AABB cache the exe built (`0x9361A0`) over the segment's box, grown by
//!   0–20 m, or over the box of nine camera-like rays around it, which the port builds with
//!   [`Broadphase::aabb_cache`] from the same box.
//!
//! The port replays each row: it must ask for the same (node, cast) in the same order given the same
//! returned values, and nothing more. Mutations of the port the rows were checked to reject: the
//! `+0xDC` term dropped (236 rows fail), the stop made `hf <= t` (162 rows fail). No captured row ties
//! two axes' next crossings; `sweep_TIE.tsv` / `walk_TIE.tsv` (`gate_tie.py`) are a synthetic sweep
//! whose rows do, and ties sent to the lower axis instead of the higher fail them.

use super::broadphase::{ctor_ray_bias, Broadphase, BroadphaseHandle, Endpoint, Node};
use super::phantom::CachingShapePhantom;
use super::entity::{Material, RigidBody, RESPONSE_SIMPLE_CONTACT};
use super::havok_world::HavokWorld;
use super::input::{CollisionInput, QualityInputs};
use super::motion::Motion;
use super::narrowphase::{GroupFilter, OPENING_LEVEL_LAYER_TABLE};
use super::world::World;
use super::penetrations::{box_query, BoxQuery, BoxQueryAnswer, Side};
use super::raycast::{body_box_cast, box_query_filter, clip_segment, game_ray, game_ray_with, object_cast_filter, object_ray, phantom_link_transform, ray_surface, world_cast_ray, CastRay, CastRayWithCollector, CdBody, ClosestRayHit, Collidable, GameRay, GameRayCollector, RayHitCollector, RayInput, RayOutput, RayTrace, ShapeRayFilter, WorldRayCastInput, WorldRayHitCollector, GAME_RAY_IGNORE_KEYS, NO_KEY};
use super::raycast_gate_n11::Reader;
use super::shape::{BoxShape, CapsuleShape, ChildShape, Convex, ConvexTransformShape, ConvexTranslateShape, ConvexVerticesShape, ListChild, ListShape, MoppBvTreeShape, RootShape};
use mercs2_formats::havok::{MeshShape, MeshSubpart, MeshTriangle};
use mercs2_formats::mopp::MoppInfo;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("hex {s:?}: {e}"))
}

/// A captured sweep table, each node's handle its index, and the captured `+0xDC`.
fn sweep(text: &str) -> (Broadphase<usize>, u32) {
    sweep_with(text, |n| n)
}

/// A captured sweep table with node n's handle `handle(n)`, and the captured `+0xDC`.
fn sweep_with<H: Copy + Eq + std::hash::Hash + Ord + std::fmt::Debug>(text: &str, handle: impl Fn(usize) -> H) -> (Broadphase<H>, u32) {
    let (mut off, mut offh, mut scale, mut dc) = ([0.0f32; 4], [0.0f32; 4], [0.0f32; 4], 0u32);
    let mut nodes: Vec<[u16; 6]> = Vec::new();
    let mut axes: [Vec<Endpoint>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut axis = 0usize;
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let t: Vec<&str> = line.split('\t').collect();
        match t[0] {
            "off" => off = [1, 2, 3, 4].map(|i| f32::from_bits(hex(t[i]))),
            "offh" => offh = [1, 2, 3, 4].map(|i| f32::from_bits(hex(t[i]))),
            "scale" => scale = [1, 2, 3, 4].map(|i| f32::from_bits(hex(t[i]))),
            "dc" => dc = hex(t[1]),
            "nodes" => {}
            "n" => {
                assert_eq!(t[1].parse::<usize>().expect("node index"), nodes.len(), "nodes in order");
                nodes.push([2, 3, 4, 5, 6, 7].map(|i| t[i].parse().expect("u16 index")));
            }
            "axis" => axis = t[1].parse().expect("axis"),
            "e" => {
                axes[axis] = t[1..]
                    .iter()
                    .map(|p| {
                        let (v, n) = p.split_once(':').expect("value:node");
                        Endpoint { value: v.parse().expect("value"), node: n.parse().expect("node") }
                    })
                    .collect()
            }
            k => panic!("sweep table: unknown line kind {k:?}"),
        }
    }
    (captured(off, offh, scale, &nodes, axes, handle), dc)
}

/// A broadphase in a captured state ([`Broadphase::from_parts`]): offsetLow `+0x40`, offsetHigh `+0x50`,
/// scale `+0x60` (the other field rows zero: no query here reads them), the nodes' endpoint indices
/// (node 0 the sentinel) with node n's handle `handle(n)`, and the three endpoint arrays.
fn captured<H: Copy + Eq + std::hash::Hash + Ord + std::fmt::Debug>(off: [f32; 4], offh: [f32; 4], scale: [f32; 4], nodes: &[[u16; 6]], axes: [Vec<Endpoint>; 3], handle: impl Fn(usize) -> H) -> Broadphase<H> {
    let w = |v: [f32; 4]| v.map(f32::to_bits);
    let fields = [[0; 4], [0; 4], w(off), w(offh), w(scale), [0; 4], [0; 4], [0; 4]];
    Broadphase::from_parts(fields, nodes.iter().enumerate().map(|(n, &index)| Node { index, handle: (n != 0).then(|| handle(n)) }).collect(), axes)
}

struct Row {
    cat: String,
    from: [f32; 4],
    tos: Vec<[f32; 4]>,
    visits: Vec<(usize, usize, u32)>,
    /// The AABB cache's box (min, max) of a `cached` row.
    cache_box: Option<([f32; 4], [f32; 4])>,
}

fn rows(text: &str) -> Vec<Row> {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .map(|line| {
            let t: Vec<&str> = line.split('\t').collect();
            let f: Vec<u32> = t[1].split(' ').map(hex).collect();
            let n: usize = t[2].parse().expect("casts");
            let to: Vec<u32> = t[3].split(' ').map(hex).collect();
            assert_eq!(to.len(), 4 * n, "{} end words for {n} casts", to.len());
            let visits = if t[4] == "-" {
                Vec::new()
            } else {
                t[4].split(' ')
                    .map(|v| {
                        let p: Vec<&str> = v.split(':').collect();
                        (p[0].parse().expect("node"), p[1].parse().expect("cast"), hex(p[2]))
                    })
                    .collect()
            };
            let cache_box = (t[5] != "-").then(|| {
                let b: Vec<u32> = t[5].split(' ').map(hex).collect();
                ([0, 1, 2, 3].map(|k| f32::from_bits(b[k])), [4, 5, 6, 7].map(|k| f32::from_bits(b[k])))
            });
            Row {
                cat: t[0].to_string(),
                from: [0, 1, 2, 3].map(|k| f32::from_bits(f[k])),
                tos: (0..n).map(|c| [0, 1, 2, 3].map(|k| f32::from_bits(to[4 * c + k]))).collect(),
                visits,
                cache_box,
            }
        })
        .collect()
}

/// The port's walk on one row, the exe's earlyOuts replayed: the first difference, or none.
fn replay(bp: &Broadphase<usize>, r: &Row) -> Option<String> {
    let mut k = 0usize;
    let mut first: Option<String> = None;
    let cache = r.cache_box.map(|(lo, hi)| bp.aabb_cache(lo, hi));
    bp.cast_ray(r.from, &r.tos, cache.as_ref(), &mut |h, c| {
        let got = (h, c);
        let ret = match r.visits.get(k) {
            Some(&(n, cc, v)) if (n, cc) == got => v,
            Some(&(n, cc, _)) => {
                first.get_or_insert_with(|| format!("visit {k}: port ({}, {}), exe ({n}, {cc})", got.0, got.1));
                0x3F80_0000
            }
            None => {
                first.get_or_insert_with(|| format!("visit {k}: port ({}, {}) past the exe's {} visits", got.0, got.1, r.visits.len()));
                0x3F80_0000
            }
        };
        k += 1;
        f32::from_bits(ret)
    });
    if first.is_none() && k != r.visits.len() {
        first = Some(format!("port stopped after {k} visits, exe made {}", r.visits.len()));
    }
    first
}

/// Replays every row; returns how many cached rows the exe walked otherwise than the port's walk
/// without the cache would have.
fn gate(sweep_text: &str, rows_text: &str, name: &str, expect_rows: usize) -> usize {
    let (bp, _) = sweep(sweep_text);
    let rows = rows(rows_text);
    assert_eq!(rows.len(), expect_rows, "{name}: rows");
    let mut bad = Vec::new();
    let mut visits = 0usize;
    let (mut cached, mut cache_matters) = (0usize, 0usize);
    for (i, r) in rows.iter().enumerate() {
        visits += r.visits.len();
        if let Some(why) = replay(&bp, r) {
            bad.push(format!("row {i} ({}): {why}", r.cat));
        }
        if r.cache_box.is_some() {
            cached += 1;
            // The same row walked without the cache: whether the cache changes what the exe visits.
            if replay(&bp, &Row { cache_box: None, cat: r.cat.clone(), from: r.from, tos: r.tos.clone(), visits: r.visits.clone() }).is_some() {
                cache_matters += 1;
            }
        }
    }
    println!("[n12-walk] {name}: {} rows, {visits} visits, {} differ; {cached} cached rows, {cache_matters} of them visited otherwise without the cache", rows.len(), bad.len());
    assert!(bad.is_empty(), "{name}: {} of {} rows differ from 0x933130:\n{}", bad.len(), rows.len(), bad.iter().take(20).cloned().collect::<Vec<_>>().join("\n"));
    cache_matters
}

/// G0: the constructor's `+0xDC` bisection gives the word both captures hold at `0x1FFFFEDC`.
#[test]
fn the_constructors_ray_bias_is_the_captured_word() {
    assert_eq!(ctor_ray_bias().to_bits(), 0xBB80_0400);
    for (name, text) in [("NG", include_str!("gate_data/n12_world_raycast/sweep_NG.tsv")), ("MM", include_str!("gate_data/n12_world_raycast/sweep_MM.tsv"))] {
        assert_eq!(sweep(text).1, 0xBB80_0400, "{name}: the captured +0xDC");
    }
}

/// G2 on the new-game capture's sweep (91 nodes): 2,560 rows.
#[test]
fn the_ray_walk_visits_what_the_executable_visits_ng() {
    gate(include_str!("gate_data/n12_world_raycast/sweep_NG.tsv"), include_str!("gate_data/n12_world_raycast/walk_NG.tsv"), "NG", 2560);
}

/// G2 on the mid-mission capture's sweep (1,066 nodes): 1,600 rows. On 14 of its 400 cached rows the
/// exe's walk over the cache visits the same nodes in another order than a walk over the sweep would
/// (equal endpoint values the cache's sort left in another order), which is why the cache is ported.
#[test]
fn the_ray_walk_visits_what_the_executable_visits_mm() {
    let matters = gate(include_str!("gate_data/n12_world_raycast/sweep_MM.tsv"), include_str!("gate_data/n12_world_raycast/walk_MM.tsv"), "MM", 1600);
    assert_eq!(matters, 14, "MM: cached rows whose visits the cache changes");
}

/// G2's tie rows (`gate_tie.py`, seed 1203): a synthetic sweep whose X and Y share offset and scale, with
/// pairs of boxes entered on X and on Y at the same endpoint value, walked by diagonal rays, so that the
/// two axes' next crossings are the same float and the higher axis (Y) is crossed first: 400 rows.
#[test]
fn the_ray_walk_breaks_axis_ties_as_the_executable() {
    gate(include_str!("gate_data/n12_world_raycast/sweep_TIE.tsv"), include_str!("gate_data/n12_world_raycast/walk_TIE.tsv"), "TIE", 400);
}

// ---- G9: the AABB walk castAabb 0x933BE0 (sweep slot +0x64) ----
//
// `aabb_walk_{NG,MM}.tsv` are made by the notes repo's
// [`havok_contact/n12_world_raycast/gates/gate_aabb_walk.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/gates/gate_aabb_walk.py),
// which executes `0x933BE0` from the exe's bytes on the capture's sweep (the same `sweep_{NG,MM}.tsv` G2
// walks) with the collector's slot `+4` hooked: one row per call, the castInput {from, to, halfExtents,
// no cache} and every node the walk handed to the collector in order with the earlyOut the generator's
// script returned (a running value from 1.0 that drops at random visits, and at others a value above
// it the walk must not keep).
//
// Mutations of the port the MM rows reject: the box max quantised with the high offset `+0x50`
// (23 of 1,800 rows fail), the leading edge's offset taken from the trailing edge (416 rows fail).
// No row has an earlyOut equal to a crossing, or a trailing and a leading crossing that tie, so
// `hf <= t` and a tie sent to the leading edge pass them; an axis with a zero path has no direction
// on every row, so sending it up instead of down passes them too.

/// G9's row counts (seed 1901 MM, 1902 NG).
const G9_MM_ROWS: usize = 1800;
const G9_NG_ROWS: usize = 1800;

/// One G9 row: category, from, to, halfExtents, and the exe's (node, returned earlyOut) in order.
struct AabbRow {
    cat: String,
    from: [f32; 4],
    to: [f32; 4],
    half: [f32; 4],
    visits: Vec<(usize, u32)>,
}

fn aabb_rows(text: &str) -> Vec<AabbRow> {
    let v4 = |s: &str| -> [f32; 4] {
        let w: Vec<u32> = s.split(' ').map(hex).collect();
        assert_eq!(w.len(), 4, "{s:?}: four words");
        [0, 1, 2, 3].map(|k| f32::from_bits(w[k]))
    };
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .map(|line| {
            let t: Vec<&str> = line.split('\t').collect();
            assert_eq!(t.len(), 5, "G9 row {line:?}: five fields");
            let visits = if t[4] == "-" {
                Vec::new()
            } else {
                t[4].split(' ')
                    .map(|v| {
                        let (n, eo) = v.split_once(':').expect("node:earlyOut");
                        (n.parse().expect("node"), hex(eo))
                    })
                    .collect()
            };
            AabbRow { cat: t[0].to_string(), from: v4(t[1]), to: v4(t[2]), half: v4(t[3]), visits }
        })
        .collect()
}

/// The port's AABB walk on one row, the exe's earlyOuts replayed: the first difference, or none.
fn aabb_replay(bp: &Broadphase<usize>, r: &AabbRow) -> Option<String> {
    let mut k = 0usize;
    let mut first: Option<String> = None;
    let res = bp.cast_aabb(r.from, r.to, r.half, &mut |h| {
        let ret = match r.visits.get(k) {
            Some(&(n, v)) if n == h => v,
            Some(&(n, _)) => {
                first.get_or_insert_with(|| format!("visit {k}: port node {h}, exe node {n}"));
                0x3F80_0000
            }
            None => {
                first.get_or_insert_with(|| format!("visit {k}: port node {h} past the exe's {} visits", r.visits.len()));
                0x3F80_0000
            }
        };
        k += 1;
        f32::from_bits(ret)
    });
    if let Err(e) = res {
        return Some(first.unwrap_or(e));
    }
    if first.is_none() && k != r.visits.len() {
        first = Some(format!("port stopped after {k} visits, exe made {}", r.visits.len()));
    }
    first
}

fn aabb_gate(sweep_text: &str, rows_text: &str, name: &str, expect_rows: usize) {
    let (bp, _) = sweep(sweep_text);
    let rows = aabb_rows(rows_text);
    assert_eq!(rows.len(), expect_rows, "{name}: rows");
    let mut bad = Vec::new();
    let mut visits = 0usize;
    for (i, r) in rows.iter().enumerate() {
        visits += r.visits.len();
        if let Some(why) = aabb_replay(&bp, r) {
            bad.push(format!("row {i} ({}): {why}", r.cat));
        }
    }
    println!("[n12-aabb-walk] {name}: {} rows, {visits} visits, {} differ", rows.len(), bad.len());
    assert!(visits > 0, "{name}: no row visits a node");
    assert!(bad.is_empty(), "{name}: {} of {} rows differ from 0x933BE0:\n{}", bad.len(), rows.len(), bad.iter().take(20).cloned().collect::<Vec<_>>().join("\n"));
}

/// G9 on the mid-mission capture's sweep (1,066 nodes).
#[test]
fn the_aabb_walk_visits_what_the_executable_visits_mm() {
    aabb_gate(include_str!("gate_data/n12_world_raycast/sweep_MM.tsv"), include_str!("gate_data/n12_world_raycast/aabb_walk_MM.tsv"), "MM", G9_MM_ROWS);
}

/// G9 on the new-game capture's sweep (91 nodes).
#[test]
fn the_aabb_walk_visits_what_the_executable_visits_ng() {
    aabb_gate(include_str!("gate_data/n12_world_raycast/sweep_NG.tsv"), include_str!("gate_data/n12_world_raycast/aabb_walk_NG.tsv"), "NG", G9_NG_ROWS);
}

// ---- G4a: the shape castRay (vtable +0x20) of the convex leaves, the wrappers and the collection filters ----
//
// `shape_cast.bin` is made by the notes repo's
// [`havok_contact/n12_world_raycast/gates/gate_shape_cast.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/gates/gate_shape_cast.py),
// which executes each shape's castRay from the exe's bytes on shapes it writes into the emulator's memory
// (synthetic hulls, boxes, capsules, translate and transform wrappers, lists with disabled children and
// layered child infos, MOPP programs over a synthetic WpMeshShape16, and the plane equations of twelve hulls
// of the capture `20261021_chris-jacobs-mid-mission`), with the exe's two collection filters: the layer mask
// (`0x724E80`) and the world's group filter (`0x6AF200`; the capture's layer table and synthetic ones). The
// `shape_cast_neg_*.bin` tables hold, for one changed exe instruction each, the rows whose answer changes.

/// The output before a row's call (the generator's `NB`, `EXTRA_BEFORE`, `KEYS_BEFORE`).
const G4_NORMAL_BEFORE: [u32; 4] = [0x7FA0_0010, 0x7FA0_0011, 0x7FA0_0012, 0x7FA0_0013];
const G4_EXTRA_BEFORE: u32 = 0x7FA0_0099;
const G4_KEYS_BEFORE: [u32; 8] = [0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444, 0x5555_5555, 0x6666_6666, 0x7777_7777, 0x8888_8888];

/// A shape of the table as the port holds it.
enum G4Shape {
    Convex(Convex),
    List(ListShape),
    Mopp(MoppBvTreeShape),
}

impl G4Shape {
    fn cast(&self, input: &RayInput, out: &mut RayOutput, trace: &mut RayTrace) -> Result<bool, String> {
        match self {
            G4Shape::Convex(c) => c.cast_ray_traced(input, out, Some(trace)),
            G4Shape::List(l) => l.cast_ray_traced(input, out, Some(trace)),
            G4Shape::Mopp(m) => m.cast_ray_traced(input, out, Some(trace)),
        }
    }
}

/// hit, normal, hitFraction, extraInfo, shapeKeys, shapeKeyIndex, convex leaf calls, triangle calls.
type G4Answer = (bool, [u32; 4], u32, u32, [u32; 8], u8, u32, u32);

/// A row's answer, `None` when the generator's emulator refused the run (hit byte 2): it reached an x87
/// operation on two NaNs of equal significand and opposite signs, whose hardware rule is unproven
/// ([`super::x87::nan`]).
fn g4_answer(r: &mut Reader) -> Option<G4Answer> {
    let hit = r.u8();
    let a = (hit != 0, r.u32s(), r.u32(), r.u32(), r.u32s(), r.u8(), r.u32(), r.u32());
    match hit {
        0 | 1 => Some(a),
        2 => None,
        h => panic!("answer hit byte {h}"),
    }
}

/// Whether `f` runs through without a panic. Used on the rows the generator left unresolved: they have no exe answer
/// (the generator's old emulator refused at the x87 NaN tie), so nothing else is compared on them. The port applies the
/// tie rule read from the fn-vectors harness's emulator ([`super::x87::nan`]: the NaN with the sign bit clear is kept;
/// rows in its doc); its answers on these rows are UNVERIFIED until the rows are regenerated with an emulator that
/// resolves the tie, or run on hardware.
fn runs_through_x87_tie<T>(f: impl FnOnce() -> T) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_ok()
}

struct G4Row {
    category: String,
    shape: usize,
    from: [u32; 4],
    to: [u32; 4],
    filter_info: u32,
    filter: u8,
    table: usize,
    hit_fraction: u32,
    index: u8,
    /// The exe's answer; `None`: unresolved at the x87 QNaN tie.
    want: Option<G4Answer>,
}

struct G4 {
    tables: Vec<GroupFilter>,
    shapes: Vec<G4Shape>,
    rows: Vec<G4Row>,
}

fn g4_table() -> G4 {
    let mut r = Reader(include_bytes!("gate_data/n12_world_raycast/shape_cast.bin"));
    let n = r.header(b"N12S");
    let tables = (0..r.u32()).map(|_| GroupFilter { layer_table: r.u32s() }).collect();
    let meshes: Vec<MeshShape> = (0..r.u32())
        .map(|_| {
            let radius = r.f32();
            let subparts = (0..r.u32())
                .map(|_| {
                    let origin = [r.f32(), r.f32(), r.f32(), r.f32()];
                    let scale = [r.f32(), r.f32(), r.f32(), r.f32()];
                    let triangles = (0..r.u32()).map(|_| MeshTriangle { indices: [r.u16(), r.u16(), r.u16()], extrusion: r.u16() }).collect();
                    MeshSubpart { origin, scale, triangles, aabb_vertices: Vec::new() }
                })
                .collect();
            let pool = (0..r.u32()).map(|_| [r.u16(), r.u16(), r.u16()]).collect();
            MeshShape { disable_welding: 0, radius, subparts, pool }
        })
        .collect();
    let programs: Vec<MoppBvTreeShape> = (0..r.u32())
        .map(|_| {
            let len = r.u32() as usize;
            let code = r.bytes(len).to_vec();
            let mesh = meshes[r.u8() as usize].clone();
            let o = [r.f32(), r.f32(), r.f32(), r.f32()];
            MoppBvTreeShape { code, info: MoppInfo { offset: [o[0], o[1], o[2]], ints_per_unit: o[3] }, mesh }
        })
        .collect();
    let v4 = |w: [u32; 4]| w.map(f32::from_bits);
    let mut shapes: Vec<G4Shape> = Vec::new();
    let convex = |shapes: &[G4Shape], i: usize| match &shapes[i] {
        G4Shape::Convex(c) => c.clone(),
        _ => panic!("shape {i} is not convex"),
    };
    for _ in 0..r.u32() {
        let s = match r.u8() {
            1 => {
                let radius = r.f32();
                let plane_equations = (0..r.u32()).map(|_| v4(r.u32s())).collect();
                G4Shape::Convex(Convex::Vertices(ConvexVerticesShape { radius, aabb_half_extents: [0.0; 4], aabb_center: [0.0; 4], rotated_vertices: Vec::new(), num_vertices: 0, plane_equations }))
            }
            2 => G4Shape::Convex(Convex::Box(BoxShape { radius: r.f32(), half_extents: v4(r.u32s()) })),
            3 => G4Shape::Convex(Convex::Capsule(CapsuleShape { radius: r.f32(), vertex_a: v4(r.u32s()), vertex_b: v4(r.u32s()) })),
            4 => {
                let child = convex(&shapes, r.u32() as usize);
                G4Shape::Convex(Convex::Translate(Box::new(ConvexTranslateShape::new(child, v4(r.u32s())))))
            }
            5 => {
                let child = convex(&shapes, r.u32() as usize);
                let m: [u32; 16] = r.u32s();
                G4Shape::Convex(Convex::Transform(Box::new(ConvexTransformShape::new(child, m.map(f32::from_bits)))))
            }
            6 => {
                let children = (0..r.u32())
                    .map(|_| {
                        let (i, info) = (r.u32() as usize, r.u32());
                        let shape = match &shapes[i] {
                            G4Shape::Convex(c) => ChildShape::Convex(c.clone()),
                            G4Shape::Mopp(m) => ChildShape::Mopp(m.clone()),
                            G4Shape::List(_) => panic!("a list child {i} is a list"),
                        };
                        ListChild { shape, collision_filter_info: info }
                    })
                    .collect();
                G4Shape::List(ListShape { enabled_children: r.u32s(), ..ListShape::new(children) })
            }
            7 => G4Shape::Mopp(programs[r.u32() as usize].clone()),
            k => panic!("shape kind {k}"),
        };
        shapes.push(s);
    }
    let cats: Vec<String> = (0..r.u32()).map(|_| r.name()).collect();
    let rows = (0..n)
        .map(|_| {
            let category = cats[r.u8() as usize].clone();
            let shape = r.u32() as usize;
            let (from, to) = (r.u32s(), r.u32s());
            let (filter_info, filter, table) = (r.u32(), r.u8(), r.u8() as usize);
            let (hit_fraction, index) = (r.u32(), r.u8());
            G4Row { category, shape, from, to, filter_info, filter, table, hit_fraction, index, want: g4_answer(&mut r) }
        })
        .collect();
    assert!(r.0.is_empty(), "{} bytes left in shape_cast.bin", r.0.len());
    G4 { tables, shapes, rows }
}

/// The port's castRay on one row: the answer, or the port's error.
fn g4_cast(t: &G4, row: &G4Row) -> Result<G4Answer, String> {
    let filter = match row.filter {
        0 => None,
        1 => Some(ShapeRayFilter::LayerMask),
        2 => Some(ShapeRayFilter::Group(&t.tables[row.table])),
        f => panic!("filter kind {f}"),
    };
    let input = RayInput { from: row.from.map(f32::from_bits), to: row.to.map(f32::from_bits), filter_info: row.filter_info, filter };
    let mut keys = G4_KEYS_BEFORE;
    if row.index == 0 {
        keys[0] = NO_KEY;
    }
    let mut out = RayOutput {
        normal: G4_NORMAL_BEFORE.map(f32::from_bits),
        hit_fraction: f32::from_bits(row.hit_fraction),
        extra_info: G4_EXTRA_BEFORE,
        shape_keys: keys,
        shape_key_index: i32::from(row.index),
    };
    let mut trace = RayTrace::default();
    let hit = t.shapes[row.shape].cast(&input, &mut out, &mut trace)?;
    Ok((hit, out.normal.map(f32::to_bits), out.hit_fraction.to_bits(), out.extra_info, out.shape_keys, out.shape_key_index as u8, trace.convex as u32, trace.triangles as u32))
}

/// The category of the one row whose hull has no planes: the exe misses (`js` at `0x8BB859`), the port
/// refuses the cast (main's rule: a hull built from data always has planes).
const G4_NO_PLANES: &str = "hull_noplane_free";

/// G4a: every row's answer (hit, normal, fraction, extraInfo, keys, index) and leaf call counts equal the
/// exe's; the row on a hull without planes is the port's error.
#[test]
fn the_shape_cast_rays_equal_the_executable() {
    let t = g4_table();
    let mut bad = Vec::new();
    let (mut hits, mut cats, mut bad_cats, mut unresolved) = (0usize, std::collections::BTreeMap::<&str, usize>::new(), std::collections::BTreeMap::<&str, usize>::new(), std::collections::BTreeMap::<&str, usize>::new());
    for (i, row) in t.rows.iter().enumerate() {
        *cats.entry(row.category.as_str()).or_default() += 1;
        let Some(want) = row.want else {
            // The exe's run reached the x87 QNaN tie, which the generator's emulator refused: no exe answer, so the port
            // is only required to run through here (its answer is unverified).
            assert!(runs_through_x87_tie(|| g4_cast(&t, row)), "row {i} ({}): unresolved for the exe, the port panicked", row.category);
            *unresolved.entry(row.category.as_str()).or_default() += 1;
            continue;
        };
        let differs = match g4_cast(&t, row) {
            Ok(got) if row.category != G4_NO_PLANES => {
                hits += usize::from(got.0);
                (got != want).then(|| format!("row {i} ({}): port {got:08X?} exe {want:08X?}", row.category))
            }
            Ok(got) => Some(format!("row {i} ({}): a hull without planes answered {got:?}", row.category)),
            Err(e) if row.category == G4_NO_PLANES => {
                assert!(!want.0, "the exe misses a hull without planes");
                assert!(e.contains("0x8BB7F0") && e.contains("no plane equations"), "{e}");
                None
            }
            Err(e) => Some(format!("row {i} ({}): {e}", row.category)),
        };
        if let Some(why) = differs {
            *bad_cats.entry(row.category.as_str()).or_default() += 1;
            bad.push(why);
        }
    }
    println!("[n12-shape] {} rows, {hits} hits, {} differ, unresolved at the x87 QNaN tie {unresolved:?}; categories {cats:?}", t.rows.len(), bad.len());
    assert!(bad.is_empty(), "{} of {} rows differ from the exe, by category {bad_cats:?}:\n{}", bad.len(), t.rows.len(), bad.iter().take(25).cloned().collect::<Vec<_>>().join("\n"));
    assert_eq!(cats.get(G4_NO_PLANES), Some(&1));
    assert_eq!(unresolved.values().sum::<usize>(), G4_UNRESOLVED, "rows unresolved at the x87 QNaN tie: {unresolved:?}");
}

/// G4a rows whose exe run reaches an x87 operation on two NaNs of equal significand and opposite signs, which the
/// generator's old emulator refused: these rows have no exe answer. The port applies [`super::x87::nan`]'s tie rule
/// and its answers there are UNVERIFIED (see `runs_through_x87_tie`).
const G4_UNRESOLVED: usize = 60;

/// Each negative table: the rows whose answer changes when one exe instruction is changed; the port must
/// answer otherwise than the mutated exe on every one.
#[test]
fn the_shape_cast_rays_fail_each_negative_control() {
    let t = g4_table();
    for (table, name) in [
        (&include_bytes!("gate_data/n12_world_raycast/shape_cast_neg_hull_strict.bin")[..], "hull_strict"),
        (include_bytes!("gate_data/n12_world_raycast/shape_cast_neg_box_inside.bin"), "box_inside"),
        (include_bytes!("gate_data/n12_world_raycast/shape_cast_neg_list_filter_ignored.bin"), "list_filter_ignored"),
        (include_bytes!("gate_data/n12_world_raycast/shape_cast_neg_vm_filter_ignored.bin"), "vm_filter_ignored"),
        (include_bytes!("gate_data/n12_world_raycast/shape_cast_neg_capsule_cyl_le.bin"), "capsule_cyl_le"),
        (include_bytes!("gate_data/n12_world_raycast/shape_cast_neg_transform_no_rotate.bin"), "transform_no_rotate"),
    ] {
        let mut r = Reader(table);
        let n = r.header(b"N12N");
        assert_eq!(r.name(), name);
        assert!(n > 0, "{name}: no row");
        for _ in 0..n {
            let i = r.u32() as usize;
            let mutated = g4_answer(&mut r);
            if t.rows[i].want.is_none() {
                // Unresolved for the exe (the x87 QNaN tie): no exe answer, nothing to compare; the port runs through.
                assert!(runs_through_x87_tie(|| g4_cast(&t, &t.rows[i])), "{name}: row {i}: unresolved for the exe, the port panicked");
                continue;
            }
            let got = g4_cast(&t, &t.rows[i]).unwrap_or_else(|e| panic!("{name}: row {i}: {e}"));
            assert_ne!(Some(got), mutated, "{name}: row {i} ({}) answers as the mutated exe", t.rows[i].category);
        }
        assert!(r.0.is_empty());
        println!("[n12-shape] negative {name}: {n} rows");
    }
}

// ---- G4b: castRayWithCollector (vtable +0x10) on G4a's rows ----
//
// `shape_collect.bin` is made by the same run of `gate_shape_cast.py` as `shape_cast.bin`: each G4a row
// cast again through the root shape's slot `+0x10`, with a root cdBody {key 0xFFFFFFFF, one of 16
// random rigid motions, no parent} and a collector whose addRayHit is hooked: it records each call and
// keeps the closest (earlyOut = the hit's fraction when strictly below it). The game list's
// getFirstKey `0x6D5640` is the capture's `xor eax, eax; ret` (the unpacked file holds a runtime
// detour there).

impl G4Shape {
    fn collect(&self, input: &RayInput, body: &CdBody, collector: &mut dyn RayHitCollector, trace: &mut RayTrace) -> Result<(), String> {
        match self {
            G4Shape::Convex(c) => c.cast_ray_with_collector(input, body, collector, Some(trace)),
            G4Shape::List(l) => l.cast_ray_with_collector(input, body, collector, Some(trace)),
            G4Shape::Mopp(m) => m.cast_ray_with_collector(input, body, collector, Some(trace)),
        }
    }
}

/// One addRayHit call: the cdBody chain's keys (leaf first), the leaf's motion, the output's normal,
/// hitFraction, extraInfo, shapeKeys[0] and shapeKeyIndex.
#[derive(Debug, PartialEq)]
struct G4bHit {
    keys: Vec<u32>,
    motion: [u32; 16],
    normal: [u32; 4],
    hit_fraction: u32,
    extra: u32,
    key0: u32,
    index: u32,
}

/// The addRayHit calls in order, the collector's final earlyOut, the convex leaf and triangle calls.
type G4bAnswer = (Vec<G4bHit>, u32, u32, u32);

/// G4b's own rows: a long ray across the mesh at one of the table's kd-split MOPP programs.
struct G4bKdRow {
    program: usize,
    from: [u32; 4],
    to: [u32; 4],
    filter_info: u32,
    filter: u8,
    table: usize,
    hit_fraction: u32,
    motion: usize,
    want: G4bAnswer,
}

struct G4b {
    motions: Vec<[f32; 16]>,
    /// Per G4a row: the motion and the exe's answer (`None`: unresolved at the x87 QNaN tie).
    rows: Vec<(usize, Option<G4bAnswer>)>,
    /// G4b's own programs (over G4a's mesh) and rows.
    programs: Vec<(Vec<u8>, [f32; 4])>,
    kd_rows: Vec<G4bKdRow>,
}

/// The addRayHit count of a G4b row the generator's emulator refused at the x87 QNaN tie (unresolved).
const G4B_UNRESOLVED_CALLS: u32 = 0xFFFF_FFFF;

/// A G4a row's G4b answer, `None` when unresolved at the x87 QNaN tie.
fn g4b_row_answer(r: &mut Reader) -> Option<G4bAnswer> {
    let (early_out, leaf, tri, calls) = (r.u32(), r.u32(), r.u32(), r.u32());
    if calls == G4B_UNRESOLVED_CALLS {
        assert_eq!((early_out, leaf, tri), (0, 0, 0), "an unresolved G4b row's words");
        return None;
    }
    Some(g4b_hits(r, early_out, leaf, tri, calls))
}

fn g4b_answer(r: &mut Reader) -> G4bAnswer {
    let (early_out, leaf, tri, calls) = (r.u32(), r.u32(), r.u32(), r.u32());
    g4b_hits(r, early_out, leaf, tri, calls)
}

fn g4b_hits(r: &mut Reader, early_out: u32, leaf: u32, tri: u32, calls: u32) -> G4bAnswer {
    let hits = (0..calls)
        .map(|_| {
            let keys = (0..r.u8()).map(|_| r.u32()).collect();
            G4bHit { keys, motion: r.u32s(), normal: r.u32s(), hit_fraction: r.u32(), extra: r.u32(), key0: r.u32(), index: r.u32() }
        })
        .collect();
    (hits, early_out, leaf, tri)
}

fn g4b_table() -> G4b {
    let mut r = Reader(include_bytes!("gate_data/n12_world_raycast/shape_collect.bin"));
    let n = r.header(b"N12C");
    let motions = (0..r.u32()).map(|_| r.u32s::<16>().map(f32::from_bits)).collect();
    let rows = (0..n).map(|_| (r.u8() as usize, g4b_row_answer(&mut r))).collect();
    let programs = (0..r.u32())
        .map(|_| {
            let len = r.u32() as usize;
            let code = r.bytes(len).to_vec();
            (code, [r.f32(), r.f32(), r.f32(), r.f32()])
        })
        .collect();
    let kd_rows = (0..r.u32())
        .map(|_| {
            let program = r.u32() as usize;
            let (from, to) = (r.u32s(), r.u32s());
            let (filter_info, filter, table) = (r.u32(), r.u8(), r.u8() as usize);
            let (hit_fraction, motion) = (r.u32(), r.u8() as usize);
            G4bKdRow { program, from, to, filter_info, filter, table, hit_fraction, motion, want: g4b_answer(&mut r) }
        })
        .collect();
    assert!(r.0.is_empty(), "{} bytes left in shape_collect.bin", r.0.len());
    G4b { motions, rows, programs, kd_rows }
}

/// The gate's collector: each addRayHit recorded, the closest kept.
struct Recorder {
    early_out: f32,
    hits: Vec<G4bHit>,
}

impl RayHitCollector for Recorder {
    fn early_out(&self) -> f32 {
        self.early_out
    }

    fn add_ray_hit(&mut self, body: &CdBody, out: &RayOutput) -> Result<(), String> {
        let mut keys = Vec::new();
        let mut b = Some(body);
        while let Some(c) = b {
            keys.push(c.key);
            b = c.parent;
        }
        self.hits.push(G4bHit {
            keys,
            motion: body.motion.map(f32::to_bits),
            normal: out.normal.map(f32::to_bits),
            hit_fraction: out.hit_fraction.to_bits(),
            extra: out.extra_info,
            key0: out.shape_keys[0],
            index: out.shape_key_index as u32,
        });
        if out.hit_fraction < self.early_out {
            self.early_out = out.hit_fraction;
        }
        Ok(())
    }
}

/// G4a rows whose G4b run (castRayWithCollector) the generator's old emulator refused at the x87 QNaN tie: no exe
/// answer; the port's answers there are UNVERIFIED (see `runs_through_x87_tie`).
const G4B_UNRESOLVED: usize = 60;

/// The root cdBody's key in G4b (`HK_INVALID_SHAPE_KEY`).
const G4B_ROOT_KEY: u32 = 0xFFFF_FFFF;

/// A row's input: from, to, filterInfo and the filter kind (0 none, 1 the layer mask, 2 the group filter
/// with the table's group table `table`).
fn g4_input(t: &G4, from: [u32; 4], to: [u32; 4], filter_info: u32, filter: u8, table: usize) -> RayInput<'_> {
    let filter = match filter {
        0 => None,
        1 => Some(ShapeRayFilter::LayerMask),
        2 => Some(ShapeRayFilter::Group(&t.tables[table])),
        f => panic!("filter kind {f}"),
    };
    RayInput { from: from.map(f32::from_bits), to: to.map(f32::from_bits), filter_info, filter }
}

/// The port's castRayWithCollector of `shape` on `input`, the collector starting at `hit_fraction`, with
/// G4b's root motion.
fn g4b_collect(shape: &G4Shape, input: &RayInput, hit_fraction: u32, motion: &[f32; 16]) -> Result<G4bAnswer, String> {
    let root = CdBody { key: G4B_ROOT_KEY, motion: *motion, parent: None };
    let mut rec = Recorder { early_out: f32::from_bits(hit_fraction), hits: Vec::new() };
    let mut trace = RayTrace::default();
    shape.collect(input, &root, &mut rec, &mut trace)?;
    Ok((rec.hits, rec.early_out.to_bits(), trace.convex as u32, trace.triangles as u32))
}

/// G4b: on every G4a row, the port's castRayWithCollector makes the exe's addRayHit calls (cdBody chain,
/// motion, normal, fraction, extraInfo, key, index) in the exe's order, leaves the exe's earlyOut and
/// calls as many leaves; the row on a hull without planes is the port's error.
#[test]
fn the_collector_casts_equal_the_executable() {
    let t = g4_table();
    let g = g4b_table();
    assert_eq!(g.rows.len(), t.rows.len(), "shape_collect.bin rows against shape_cast.bin rows");
    let mut bad = Vec::new();
    let (mut adds, mut depths, mut cats, mut unresolved) = (0usize, std::collections::BTreeMap::<usize, usize>::new(), std::collections::BTreeMap::<&str, usize>::new(), 0usize);
    for (i, (row, (motion, exe))) in t.rows.iter().zip(&g.rows).enumerate() {
        let input = g4_input(&t, row.from, row.to, row.filter_info, row.filter, row.table);
        let Some(exe) = exe else {
            // Unresolved for the exe at the x87 QNaN tie: no exe answer, nothing to compare; the port runs through.
            assert!(runs_through_x87_tie(|| g4b_collect(&t.shapes[row.shape], &input, row.hit_fraction, &g.motions[*motion])), "row {i} ({}): unresolved for the exe, the port panicked", row.category);
            unresolved += 1;
            continue;
        };
        adds += exe.0.len();
        for h in &exe.0 {
            *depths.entry(h.keys.len()).or_default() += 1;
        }
        match g4b_collect(&t.shapes[row.shape], &input, row.hit_fraction, &g.motions[*motion]) {
            Ok(got) if row.category != G4_NO_PLANES => {
                if got != *exe {
                    *cats.entry(row.category.as_str()).or_default() += 1;
                    bad.push(format!("row {i} ({}): port {got:08X?}\n  exe {exe:08X?}", row.category));
                }
            }
            Ok(got) => bad.push(format!("row {i} ({}): a hull without planes answered {got:?}", row.category)),
            Err(e) if row.category == G4_NO_PLANES => {
                assert!(exe.0.is_empty(), "the exe adds no hit for a hull without planes");
                assert!(e.contains("0x8BB7F0") && e.contains("no plane equations"), "{e}");
            }
            Err(e) => bad.push(format!("row {i} ({}): {e}", row.category)),
        }
    }
    println!("[n12-collect] {} rows, {adds} addRayHit calls, chain depths {depths:?}, {} differ, unresolved at the x87 QNaN tie {unresolved}", t.rows.len(), bad.len());
    assert_eq!(unresolved, G4B_UNRESOLVED, "G4b rows unresolved at the x87 QNaN tie");
    assert!(bad.is_empty(), "{} of {} rows differ from the exe, by category {cats:?}:\n{}", bad.len(), t.rows.len(), bad.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
    assert!(adds > 1000, "{adds} addRayHit calls");
}

/// G4b's own rows: long low rays across the mesh at MOPP programs that split its triangles spatially,
/// so the collector VM meets terminal after terminal and prunes with the fraction it reloads from the
/// collector (`0xA4AB7A`); the port's addRayHit calls, earlyOut and triangle casts equal the exe's.
#[test]
fn the_collector_vm_prunes_as_the_executable() {
    let t = g4_table();
    let g = g4b_table();
    let mesh = t
        .shapes
        .iter()
        .find_map(|s| match s {
            G4Shape::Mopp(m) => Some(m.mesh.clone()),
            _ => None,
        })
        .expect("a MOPP shape over G4a's mesh");
    let programs: Vec<G4Shape> = g.programs.iter().map(|(code, o)| G4Shape::Mopp(MoppBvTreeShape { code: code.clone(), info: MoppInfo { offset: [o[0], o[1], o[2]], ints_per_unit: o[3] }, mesh: mesh.clone() })).collect();
    let mut bad = Vec::new();
    let (mut hit_rows, mut triangles) = (0usize, 0u32);
    for (i, row) in g.kd_rows.iter().enumerate() {
        hit_rows += usize::from(!row.want.0.is_empty());
        triangles += row.want.3;
        let input = g4_input(&t, row.from, row.to, row.filter_info, row.filter, row.table);
        match g4b_collect(&programs[row.program], &input, row.hit_fraction, &g.motions[row.motion]) {
            Ok(got) if got == row.want => {}
            Ok(got) => bad.push(format!("kd row {i}: port {got:08X?}\n  exe {:08X?}", row.want)),
            Err(e) => bad.push(format!("kd row {i}: {e}")),
        }
    }
    println!("[n12-collect] kd: {} rows, {hit_rows} with a hit, {triangles} triangle casts, {} differ", g.kd_rows.len(), bad.len());
    assert!(bad.is_empty(), "{} of {} kd rows differ from the exe:\n{}", bad.len(), g.kd_rows.len(), bad.iter().take(8).cloned().collect::<Vec<_>>().join("\n"));
    assert!(hit_rows > g.kd_rows.len() / 2, "{hit_rows} of {} kd rows hit", g.kd_rows.len());
}

// ---- G7: the followed-object cast 0x4B9ED0 → 0x41C960 (flag 1) and the body box cast 0x41CCF0 ----
//
// `object_cast.bin` is made by the notes repo's
// [`havok_contact/n12_world_raycast/gates/gate_object_cast.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/gates/gate_object_cast.py)
// (seed 1401 on `20261021_chris-jacobs-mid-mission`): synthetic objects of one to three bodies, each body a
// random rigid transform and a list or convex shape, written into the emulator's memory and cast at by the
// exe's bytes, the capture's group filter and its SecuROM slots included. Each object of two or more bodies
// also gets segments through two of its bodies in both directions, so that the first body in list order is
// the farther one along the segment on some rows (a walk from the last body, or the closest hit, fails
// them). The two D3DX imports are the
// transcription `hkp::body` holds (their DLL is outside the image) and the hit's surface lookup `0x40E240`
// is recorded only (the camera reads neither surface word).

struct G7 {
    table: GroupFilter,
    roots: Vec<RootShape>,
    /// Each link's object: the transform it holds (a body's `+0xE0`, a phantom's `+0xA0`), its shape, and
    /// whether it is a caching shape phantom (its link has no body).
    bodies: Vec<([f32; 16], usize, bool)>,
    objects: Vec<Vec<usize>>,
    rows: Vec<G7Row>,
}

struct G7Row {
    object_ray: bool,
    index: usize,
    from: [f32; 3],
    to: [f32; 3],
    /// An object row: AL, the hit link's index, normal, point and fraction bits. A body row: xmm0.
    want: (bool, u32, [u32; 3], [u32; 3], u32),
    /// An object row cast on a synthetic layer table instead of the capture's: the table written into the
    /// world's group filter before the cast, and the table the exe left there after it.
    layers: Option<([u32; 32], [u32; 32])>,
}

impl G7 {
    /// The hkTransform `0x41DC50` takes for link object `b`: a body's as it is, a phantom's through
    /// [`phantom_link_transform`].
    fn link_matrix(&self, b: usize) -> [f32; 16] {
        let (m, _, phantom) = &self.bodies[b];
        if *phantom {
            phantom_link_transform(m)
        } else {
            *m
        }
    }
}

fn g7_table() -> G7 {
    let mut r = Reader(include_bytes!("gate_data/n12_world_raycast/object_cast.bin"));
    assert_eq!(r.bytes(4), b"N12O");
    assert_eq!(r.u32(), 2, "table version");
    let n = r.u32() as usize;
    let table = GroupFilter { layer_table: r.u32s() };
    let roots = n12o_shapes(&mut r);
    let bodies = (0..r.u32()).map(|_| (r.u32s::<16>().map(f32::from_bits), r.u32() as usize, r.u8() != 0)).collect();
    let objects = (0..r.u32())
        .map(|_| {
            let _array_form = r.u8();
            (0..r.u32()).map(|_| r.u32() as usize).collect()
        })
        .collect();
    let rows = (0..n)
        .map(|_| {
            let (kind, index) = (r.u8(), r.u32() as usize);
            let (from, to) = (r.u32s::<3>().map(f32::from_bits), r.u32s::<3>().map(f32::from_bits));
            let before: Option<[u32; 32]> = match kind {
                0 | 1 => None,
                2 => Some(r.u32s()),
                k => panic!("row kind {k}"),
            };
            let want = if kind == 1 { (false, 0, [0; 3], [0; 3], r.u32()) } else { (r.u8() != 0, r.u32(), r.u32s(), r.u32s(), r.u32()) };
            let layers = before.map(|b| (b, r.u32s()));
            G7Row { object_ray: kind != 1, index, from, to, want, layers }
        })
        .collect();
    assert!(r.0.is_empty(), "{} bytes left in object_cast.bin", r.0.len());
    G7 { table, roots, bodies, objects, rows }
}

/// The shape section of the `N12O` and `N12W` tables (`gate_object_cast.py`, `gate_world_cast.py`): a
/// count, then per shape its kind and words; a wrapper or a list names earlier shapes by index.
fn n12o_shapes(r: &mut Reader) -> Vec<RootShape> {
    let v4 = |w: [u32; 4]| w.map(f32::from_bits);
    let mut shapes: Vec<Shape7> = Vec::new();
    for _ in 0..r.u32() {
        let s = match r.u8() {
            1 => {
                let (radius, he, c) = (r.f32(), v4(r.u32s()), v4(r.u32s()));
                let plane_equations = (0..r.u32()).map(|_| v4(r.u32s())).collect();
                Shape7::Convex(Convex::Vertices(ConvexVerticesShape { radius, aabb_half_extents: he, aabb_center: c, rotated_vertices: Vec::new(), num_vertices: 0, plane_equations }))
            }
            2 => Shape7::Convex(Convex::Box(BoxShape { radius: r.f32(), half_extents: v4(r.u32s()) })),
            3 => Shape7::Convex(Convex::Capsule(CapsuleShape { radius: r.f32(), vertex_a: v4(r.u32s()), vertex_b: v4(r.u32s()) })),
            4 => {
                let child = shapes[r.u32() as usize].convex();
                Shape7::Convex(Convex::Translate(Box::new(ConvexTranslateShape::new(child, v4(r.u32s())))))
            }
            5 => {
                let child = shapes[r.u32() as usize].convex();
                let m: [u32; 16] = r.u32s();
                Shape7::Convex(Convex::Transform(Box::new(ConvexTransformShape::new(child, m.map(f32::from_bits)))))
            }
            6 => {
                let children = (0..r.u32())
                    .map(|_| {
                        let (i, info) = (r.u32() as usize, r.u32());
                        ListChild { shape: ChildShape::Convex(shapes[i].convex()), collision_filter_info: info }
                    })
                    .collect();
                Shape7::List(ListShape { enabled_children: r.u32s(), ..ListShape::new(children) })
            }
            k => panic!("shape kind {k}"),
        };
        shapes.push(s);
    }
    shapes
        .into_iter()
        .map(|s| match s {
            Shape7::Convex(c) => RootShape::Convex(c),
            Shape7::List(l) => RootShape::List(l),
        })
        .collect()
}

enum Shape7 {
    Convex(Convex),
    List(ListShape),
}

impl Shape7 {
    fn convex(&self) -> Convex {
        match self {
            Shape7::Convex(c) => c.clone(),
            Shape7::List(_) => panic!("a list where a convex shape is required"),
        }
    }
}

/// G7: the followed-object cast's answer (AL, which body, normal, point, fraction) and the body box cast's
/// fraction equal the exe's on every row; on the rows cast on a synthetic layer table, the table the
/// cast's rewrite leaves equals the one the exe left in the world's filter.
#[test]
fn the_object_and_body_casts_equal_the_executable() {
    let t = g7_table();
    let mut bad = Vec::new();
    let (mut object_hits, mut body_hits, mut first_not_closest, mut layer_rows, mut phantom_hits, mut phantom_body_hits) = (0, 0, 0, 0, 0, 0);
    for (i, row) in t.rows.iter().enumerate() {
        let filter = object_cast_filter(&row.layers.map_or_else(|| t.table.clone(), |(before, _)| GroupFilter { layer_table: before }));
        if let Some((before, after)) = row.layers {
            layer_rows += 1;
            assert_ne!(before, after, "row {i}: the synthetic table is a fixed point of the rewrite");
            if filter.layer_table != after {
                bad.push(format!("row {i} (layers): port {:08X?} exe {after:08X?}", filter.layer_table));
            }
        }
        let got = if row.object_ray {
            let bodies = t.objects[row.index].iter().map(|&b| (&t.roots[t.bodies[b].1], t.link_matrix(b)));
            let answer = match object_ray(bodies, &filter, row.from, row.to).unwrap_or_else(|e| panic!("row {i}: {e}")) {
                Some((k, h)) => (true, k as u32, h.normal.map(f32::to_bits), h.point.map(f32::to_bits), h.fraction.to_bits()),
                None => (false, u32::MAX, [0; 3], [0; 3], 0),
            };
            object_hits += usize::from(answer.0);
            phantom_hits += usize::from(answer.0 && t.bodies[t.objects[row.index][answer.1 as usize]].2);
            if answer.0 {
                // Each body cast alone: a later body in the list that hits nearer than the answer.
                let closer = t.objects[row.index].iter().skip(answer.1 as usize + 1).any(|&b| {
                    let one = std::iter::once((&t.roots[t.bodies[b].1], t.link_matrix(b)));
                    let alone = object_ray(one, &filter, row.from, row.to).unwrap_or_else(|e| panic!("row {i}: {e}"));
                    matches!(alone, Some((_, h)) if h.fraction < f32::from_bits(answer.4))
                });
                first_not_closest += usize::from(closer);
            }
            answer
        } else {
            let b = t.objects[row.index][0];
            let f = body_box_cast(&t.roots[t.bodies[b].1], &t.link_matrix(b), row.from, row.to).unwrap_or_else(|e| panic!("row {i}: {e}"));
            body_hits += usize::from(f < 1.0);
            phantom_body_hits += usize::from(f < 1.0 && t.bodies[b].2);
            (false, 0, [0; 3], [0; 3], f.to_bits())
        };
        if got != row.want {
            bad.push(format!("row {i} ({}): port {got:08X?} exe {:08X?}", if row.object_ray { "object" } else { "body" }, row.want));
        }
    }
    println!("[n12-object] {} rows ({layer_rows} on synthetic layer tables), {object_hits} object hits ({phantom_hits} on a phantom's link, {first_not_closest} where a later body hits nearer), {body_hits} body hits ({phantom_body_hits} on a phantom's link), {} differ", t.rows.len(), bad.len());
    assert!(bad.is_empty(), "{} of {} rows differ from the exe:\n{}", bad.len(), t.rows.len(), bad.iter().take(25).cloned().collect::<Vec<_>>().join("\n"));
    assert!(object_hits > 100 && body_hits > 50, "{object_hits} object hits, {body_hits} body hits");
    assert!(phantom_hits > 50 && phantom_body_hits > 20, "{phantom_hits} object hits and {phantom_body_hits} body hits on a phantom's link");
    assert!(first_not_closest > 0, "no object row tells the first body in list order from the closest");
    assert!(layer_rows > 0, "no row casts on a layer table that the rewrite changes");
}

/// The followed-object cast's rewrite of the world's group filter leaves the opening level's captured
/// table, and the mid-mission capture's, as they are, so a world built on either filters as the exe's
/// does after any number of casts.
#[test]
fn the_captured_layer_tables_are_the_object_casts_fixed_point() {
    let opening = GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE };
    assert_eq!(object_cast_filter(&opening), opening);
    let mm = g7_table().table;
    assert_eq!(object_cast_filter(&mm), mm);
}

/// The world's followed-object cast leaves its rewrite in the world's group filter, as `0x41C960` does
/// to the filter the narrowphase reads: on a world built with a G7 row's synthetic layer table, an empty
/// list (no `0x41C960` call) leaves the table as it was, and a list of one body leaves the table the
/// exe left after that row's cast, which a second cast does not change.
#[test]
fn the_worlds_object_ray_leaves_the_rewritten_filter() {
    let t = g7_table();
    let (before, after) = t.rows.iter().find_map(|r| r.layers).expect("a G7 row on a synthetic layer table");
    let mut w = HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), GroupFilter { layer_table: before }, Broadphase::opening_level());
    let material = Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 1.0, restitution: 0.0 };
    let body = RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, 2, 0xFFFF);
    let b = w.create_entity(body, RootShape::Convex(Convex::Box(BoxShape::new([1.0, 1.0, 1.0, 0.0], 0.0))), 0, 1);
    let (from, to) = ([-5.0, 0.0, 0.0], [5.0, 0.0, 0.0]);
    assert_eq!(w.object_ray(&[], from, to), Ok(None));
    assert_eq!(w.narrowphase.filter.layer_table, before);
    let hit = w.object_ray(&[BroadphaseHandle::Entity(b)], from, to).expect("the cast").expect("a hit on the box");
    assert_eq!(hit.0, 0);
    assert_eq!(w.narrowphase.filter.layer_table, after);
    w.object_ray(&[BroadphaseHandle::Entity(b)], from, to).expect("the second cast");
    assert_eq!(w.narrowphase.filter.layer_table, after);
}

/// The world's followed-object cast over an object whose links are a phantom and a body: each link is
/// cast with its own object's shape and matrix (a phantom's motion state through
/// [`phantom_link_transform`]), in the order of the links given, so the first link that hits answers even
/// when a later one is nearer.
#[test]
fn the_worlds_object_ray_casts_a_phantoms_link() {
    let mut w = HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE }, Broadphase::opening_level());
    let material = Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 1.0, restitution: 0.0 };
    let body = RigidBody::new(Motion::new_fixed([3.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, 2, 0xFFFF);
    let b = BroadphaseHandle::Entity(w.create_entity(body, RootShape::Convex(Convex::Box(BoxShape::new([1.0, 1.0, 1.0, 0.0], 0.0))), 0, 1));
    let capsule = RootShape::Convex(Convex::Capsule(CapsuleShape { radius: 0.5, vertex_a: [0.0, -1.0, 0.0, 0.0], vertex_b: [0.0, 1.0, 0.0, 0.0] }));
    let at = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -3.0, 0.0, 0.0, 0.0];
    let p = BroadphaseHandle::Phantom(w.create_phantom(CachingShapePhantom::new(capsule, &at, 0)));
    let (from, to) = ([-10.0, 0.0, 0.0], [10.0, 0.0, 0.0]);
    let ph = w.phantom(match p {
        BroadphaseHandle::Phantom(i) => i,
        BroadphaseHandle::Entity(_) => unreachable!(),
    });
    let alone = object_ray(std::iter::once((&ph.shape, phantom_link_transform(&ph.motion.transform()))), &w.narrowphase.filter, from, to).expect("the phantom alone").expect("a hit on the capsule");
    let (k, hit) = w.object_ray(&[p, b], from, to).expect("the cast").expect("a hit");
    assert_eq!((k, hit.fraction.to_bits(), hit.point.map(f32::to_bits), hit.normal.map(f32::to_bits)), (0, alone.1.fraction.to_bits(), alone.1.point.map(f32::to_bits), alone.1.normal.map(f32::to_bits)));
    let (k, later) = w.object_ray(&[b, p], from, to).expect("the cast").expect("a hit");
    assert!(k == 0 && later.fraction > hit.fraction, "the body first in the list answers, farther than the phantom: link {k}, {} against {}", later.fraction, hit.fraction);
}

/// A ray at a hull without plane equations is an error naming the function (main's rule), not a miss.
#[test]
fn a_hull_without_planes_is_refused() {
    let hull = Convex::Vertices(ConvexVerticesShape { radius: 0.05, aabb_half_extents: [1.0; 4], aabb_center: [0.0; 4], rotated_vertices: Vec::new(), num_vertices: 0, plane_equations: Vec::new() });
    let input = RayInput { from: [0.0, 0.0, 5.0, 0.0], to: [0.0, 0.0, -5.0, 0.0], filter_info: 0, filter: None };
    let e = hull.cast_ray_traced(&input, &mut RayOutput::new(), None).expect_err("a hull without planes");
    assert!(e.contains("0x8BB7F0") && e.contains("no plane equations"), "{e}");
}

// ---- G5: the world caster 0x6B2890 → 0x933130 → 0x6B26D0 → castRayWithCollector → 0x8BF450 ----
//
// `world_cast.bin` is made by the notes repo's
// [`havok_contact/n12_world_raycast/gates/gate_world_cast.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/gates/gate_world_cast.py)
// (seed 1501 on `20261021_chris-jacobs-mid-mission`), which executes the world caster from the exe's bytes
// on the capture's own broadphase (`sweep_MM.tsv`): every collidable keeps its captured transform,
// collisionFilterInfo and key; a rigid body's shape is replaced by a synthetic one sized to its node's box
// (the capture's terrain meshes and building hulls are game geometry), a caching shape phantom keeps its
// captured capsule, and an AABB phantom or border object its NULL shape. The filter is the frame `0x415670`
// builds, the collector Havok's closest-hit `0x8BF450` with its key copy `0x8D1EA0`. Per row: the handles
// `0x6B26D0` was called for, in order, and the collector's earlyOut, normal, hitFraction, extraInfo, keys
// and root after the cast.

/// A node of G5's world: the collidable `0x6B26D0` reads for its handle.
struct G5Node {
    /// 0 a NULL shape, 1 a rigid body, 2 a caching shape phantom.
    kind: u8,
    key: u32,
    filter_info: u32,
    motion: [f32; 16],
    shape: Option<usize>,
}

/// The collector after a cast: earlyOut, normal, hitFraction, extraInfo, shapeKeys, the root's node (0 =
/// none).
type G5Answer = (u32, [u32; 4], u32, u32, [u32; 8], u32);

struct G5Row {
    category: u8,
    input: WorldRayCastInput,
    early_out: u32,
    hit_fraction: u32,
    cache_box: Option<([f32; 4], [f32; 4])>,
    visits: Vec<usize>,
    want: G5Answer,
}

struct G5 {
    shapes: Vec<RootShape>,
    nodes: Vec<G5Node>,
    rows: Vec<G5Row>,
    /// The `closer` rows on which the exe with an equal fraction accepted (`0x8BF462`'s `test ah, 0x41`
    /// made `test ah, 0x01`) answers otherwise, with that exe's answer.
    negative: Vec<(usize, G5Answer)>,
}

/// The table's category names, in its order (the generator's `sorted(set(CATS))`).
const G5_CATEGORIES: [&str; 9] = ["cached", "closer", "human", "long", "null", "through", "two", "vertical", "zero"];

fn g5_answer(r: &mut Reader) -> G5Answer {
    (r.u32(), r.u32s(), r.u32(), r.u32(), r.u32s(), r.u32())
}

fn g5_table() -> G5 {
    let mut r = Reader(include_bytes!("gate_data/n12_world_raycast/world_cast.bin"));
    let n = r.header(b"N12W");
    let shapes = n12o_shapes(&mut r);
    let count = r.u32() as usize;
    let mut nodes = vec![G5Node { kind: 0, key: NO_KEY, filter_info: 0, motion: [0.0; 16], shape: None }];
    for _ in 1..count {
        let (kind, key, filter_info) = (r.u8(), r.u32(), r.u32());
        let motion = r.u32s::<16>().map(f32::from_bits);
        let shape = (kind != 0).then(|| r.u32() as usize);
        nodes.push(G5Node { kind, key, filter_info, motion, shape });
    }
    let v4 = |w: [u32; 4]| w.map(f32::from_bits);
    let rows = (0..n)
        .map(|_| {
            let category = r.u8();
            let (from, to) = (v4(r.u32s()), v4(r.u32s()));
            let (enable, filter_info) = (r.u8() != 0, r.u32());
            let (early_out, hit_fraction) = (r.u32(), r.u32());
            let cache_box = (r.u8() != 0).then(|| (v4(r.u32s()), v4(r.u32s())));
            let visits = (0..r.u32()).map(|_| usize::from(r.u16())).collect();
            let want = g5_answer(&mut r);
            G5Row { category, input: WorldRayCastInput { from, to, enable_shape_collection_filter: enable, filter_info }, early_out, hit_fraction, cache_box, visits, want }
        })
        .collect();
    let negative = (0..r.u32()).map(|_| (r.u32() as usize, g5_answer(&mut r))).collect();
    assert!(r.0.is_empty(), "{} bytes left in world_cast.bin", r.0.len());
    G5 { shapes, nodes, rows, negative }
}

/// The port's world caster on one G5 row over the captured sweep `bp` (handle = node): the handles it cast
/// at, in order, and the collector after the cast.
fn g5_cast(t: &G5, bp: &Broadphase<usize>, row: &G5Row) -> Result<(Vec<usize>, G5Answer), String> {
    let mut collector = ClosestRayHit::<usize>::new();
    collector.early_out = f32::from_bits(row.early_out);
    collector.hit.hit_fraction = f32::from_bits(row.hit_fraction);
    let cache = row.cache_box.map(|(lo, hi)| bp.aabb_cache(lo, hi));
    let mut visits = Vec::new();
    world_cast_ray(bp, &row.input, cache.as_ref(), &mut collector, &mut |h| {
        visits.push(h);
        let n = &t.nodes[h];
        Ok(Collidable { shape: n.shape.map(|s| &t.shapes[s]), key: n.key, motion: n.motion, filter_info: n.filter_info })
    })?;
    let h = collector.hit;
    Ok((visits, (collector.early_out.to_bits(), h.normal.map(f32::to_bits), h.hit_fraction.to_bits(), h.extra_info, h.shape_keys, h.root.map_or(0, |n| n as u32))))
}

/// G5: on every row the port's world caster calls the per-handle cast for the exe's handles in the exe's
/// order and leaves the collector as the exe's `0x8BF450` left it; on every `closer` row the negative
/// control changes, the port answers as the unmutated exe.
#[test]
fn the_world_caster_equals_the_executable() {
    let t = g5_table();
    let (bp, _) = sweep(include_str!("gate_data/n12_world_raycast/sweep_MM.tsv"));
    assert_eq!(t.nodes.len(), bp.nodes().len(), "world_cast.bin nodes against sweep_MM.tsv");
    let mut bad = Vec::new();
    let mut by_kind = [0usize; 3];
    let (mut hits, mut visits, mut null_visits, mut flipped, mut early, mut cached) = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    let mut answers = Vec::with_capacity(t.rows.len());
    for (i, row) in t.rows.iter().enumerate() {
        let cat = G5_CATEGORIES[usize::from(row.category)];
        visits += row.visits.len();
        null_visits += row.visits.iter().filter(|&&n| t.nodes[n].kind == 0).count();
        flipped += usize::from(row.input.enable_shape_collection_filter != (row.input.filter_info != 0));
        early += usize::from(row.early_out != 0x3F80_0000 || row.hit_fraction != 0x3F80_0000);
        cached += usize::from(row.cache_box.is_some());
        if row.want.5 != 0 {
            hits += 1;
            by_kind[usize::from(t.nodes[row.want.5 as usize].kind)] += 1;
        }
        match g5_cast(&t, &bp, row) {
            Ok((v, a)) => {
                if v != row.visits {
                    bad.push(format!("row {i} ({cat}): port visits {v:?}\n  exe {:?}", row.visits));
                } else if a != row.want {
                    bad.push(format!("row {i} ({cat}): port {a:08X?}\n  exe {:08X?}", row.want));
                }
                answers.push(a);
            }
            Err(e) => {
                bad.push(format!("row {i} ({cat}): {e}"));
                answers.push(row.want);
            }
        }
    }
    let mut negative_rejected = 0usize;
    for (i, mutated) in &t.negative {
        assert_eq!(G5_CATEGORIES[usize::from(t.rows[*i].category)], "closer", "negative row {i}");
        assert_ne!(mutated, &t.rows[*i].want, "negative row {i} equals the exe");
        negative_rejected += usize::from(&answers[*i] != mutated);
    }
    println!(
        "[n12-world] {} rows, {visits} handle casts ({null_visits} at a NULL shape), {hits} hits (bodies {}, phantoms {}), {flipped} rows with the enable byte against the mask, {early} with a lowered collector, {cached} cached; {} of {} negative rows rejected; {} differ",
        t.rows.len(),
        by_kind[1],
        by_kind[2],
        negative_rejected,
        t.negative.len(),
        bad.len()
    );
    assert!(bad.is_empty(), "{} of {} rows differ from the exe:\n{}", bad.len(), t.rows.len(), bad.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
    assert_eq!(negative_rejected, t.negative.len(), "negative rows the port answers as the mutated exe");
    assert!(!t.negative.is_empty() && by_kind[1] > 0 && by_kind[2] > 0 && null_visits > 0 && flipped > 0 && early > 0 && cached > 0, "a row kind the gate needs is missing");
}

/// G5's rows through the world itself: a [`HavokWorld`] whose broadphase is the captured sweep, each rigid
/// body node an entity (its G5 shape, collisionFilterInfo and transform words) and each phantom node a
/// caching shape phantom (its captured capsule, filterInfo and transform words), so that
/// [`HavokWorld::cast_ray`] maps every handle to the collidable the exe read. The port's world holds no
/// NULL-shape object (the AABB phantoms and the border objects are not ported), so a NULL-shape node is
/// given a placeholder entity here and the rows whose walk hands one over stay with G5's caster test
/// ([`the_world_caster_equals_the_executable`], which runs every row); this test runs the others.
#[test]
fn the_worlds_cast_ray_equals_the_executable() {
    let t = g5_table();
    let mut handles = vec![BroadphaseHandle::Entity(usize::MAX)];
    let (mut entities, mut phantoms) = (0usize, 0usize);
    for n in &t.nodes[1..] {
        if n.kind == 2 {
            handles.push(BroadphaseHandle::Phantom(phantoms));
            phantoms += 1;
        } else {
            handles.push(BroadphaseHandle::Entity(entities));
            entities += 1;
        }
    }
    let (bp, _) = sweep_with(include_str!("gate_data/n12_world_raycast/sweep_MM.tsv"), |n| handles[n]);
    let mut w = HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE }, bp);
    let material = Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 1.0, restitution: 0.0 };
    let placeholder = RootShape::Convex(Convex::Box(BoxShape::new([1.0, 1.0, 1.0, 0.0], 0.0)));
    for (i, n) in t.nodes.iter().enumerate().skip(1) {
        let rotation = [0, 1, 2].map(|c| [n.motion[4 * c], n.motion[4 * c + 1], n.motion[4 * c + 2], n.motion[4 * c + 3]]);
        let translation = [n.motion[12], n.motion[13], n.motion[14], n.motion[15]];
        match handles[i] {
            BroadphaseHandle::Entity(e) => {
                let body = RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, 2, 0xFFFF);
                let shape = n.shape.map_or_else(|| placeholder.clone(), |s| t.shapes[s].clone());
                assert_eq!(w.create_entity(body, shape, n.filter_info, 1), e, "node {i}: entity handle");
                let m = w.motion_mut(e);
                m.rotation = rotation;
                m.translation = translation;
            }
            BroadphaseHandle::Phantom(p) => {
                let shape = t.shapes[n.shape.expect("a phantom node's capsule")].clone();
                let mut ph = CachingShapePhantom::new(shape, &n.motion, n.filter_info);
                ph.motion.rotation = rotation;
                ph.motion.translation = translation;
                assert_eq!(w.create_phantom(ph), p, "node {i}: phantom handle");
            }
        }
    }
    let node_of: std::collections::HashMap<BroadphaseHandle, u32> = handles.iter().enumerate().skip(1).map(|(i, &h)| (h, i as u32)).collect();
    let (mut run, mut hits, mut phantom_hits) = (0usize, 0usize, 0usize);
    let mut bad = Vec::new();
    for (i, row) in t.rows.iter().enumerate() {
        if row.visits.iter().any(|&v| t.nodes[v].kind == 0) {
            continue;
        }
        run += 1;
        let mut c = ClosestRayHit::<BroadphaseHandle>::new();
        c.early_out = f32::from_bits(row.early_out);
        c.hit.hit_fraction = f32::from_bits(row.hit_fraction);
        let cache = row.cache_box.map(|(lo, hi)| w.broadphase().aabb_cache(lo, hi));
        if let Err(e) = w.cast_ray(&row.input, cache.as_ref(), &mut c) {
            bad.push(format!("row {i}: {e}"));
            continue;
        }
        let h = c.hit;
        let got = (c.early_out.to_bits(), h.normal.map(f32::to_bits), h.hit_fraction.to_bits(), h.extra_info, h.shape_keys, h.root.map_or(0, |r| node_of[&r]));
        hits += usize::from(h.root.is_some());
        phantom_hits += usize::from(matches!(h.root, Some(BroadphaseHandle::Phantom(_))));
        if got != row.want {
            bad.push(format!("row {i} ({}): port {got:08X?}\n  exe {:08X?}", G5_CATEGORIES[usize::from(row.category)], row.want));
        }
    }
    println!("[n12-world] HavokWorld::cast_ray: {run} of {} rows (the others hand a NULL-shape node over), {hits} hits ({phantom_hits} on phantoms), {} differ", t.rows.len(), bad.len());
    assert!(bad.is_empty(), "{} of {run} rows differ from the exe:\n{}", bad.len(), bad.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
    assert_eq!(run, 1729, "rows whose walk hands no NULL-shape node over");
    assert!(phantom_hits > 0, "no row hits a phantom through the world");
}

/// `0x8D1EA0` on chains of every depth the shape tree gives and past them: the keys below the root,
/// nearest the root first, at most seven, the terminator after them and the slots beyond untouched; a
/// chain deeper than the function's eight stack slots is refused.
#[test]
fn the_closest_hit_copies_the_keys_below_the_root() {
    /// addRayHit with the cdBody chain `keys` (the root's key first, the leaf's last) and root handle 7.
    fn add(c: &mut ClosestRayHit<usize>, keys: &[u32], parent: Option<&CdBody>, out: &RayOutput) -> Result<(), String> {
        let b = CdBody { key: keys[0], motion: [0.0; 16], parent };
        if keys.len() == 1 {
            c.add_ray_hit(7, &b, out)
        } else {
            add(c, &keys[1..], Some(&b), out)
        }
    }
    let out = RayOutput { hit_fraction: 0.5, ..RayOutput::new() };
    for depth in 0..=9usize {
        let keys: Vec<u32> = (0..=depth as u32).map(|k| 0x100 + k).collect();
        let mut c = ClosestRayHit::<usize>::new();
        c.hit.shape_keys = [0xAAAA_AAAA; 8];
        let r = add(&mut c, &keys, None, &out);
        if depth > 8 {
            assert!(r.expect_err("a chain deeper than eight").contains("0x8D1EA0"));
            continue;
        }
        r.expect("the hit");
        let n = depth.min(7);
        let mut want = [0xAAAA_AAAA; 8];
        want[..n].copy_from_slice(&keys[1..=n]);
        want[n] = NO_KEY;
        assert_eq!(c.hit.shape_keys, want, "depth {depth}");
        assert_eq!((c.hit.root, c.early_out, c.hit.hit_fraction), (Some(7), 0.5, 0.5), "depth {depth}");
    }
}

// ---- G6a: the broadphase extents 0x92F690 and the segment clip 0x414090 of the game's 0x415670 ----
//
// `clip.bin` is made by the notes repo's
// [`havok_contact/n12_world_raycast/gates/gate_clip.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/gates/gate_clip.py)
// (seed 1601): getExtents executed on the world sweeps of `20261103_new-game-first-mission-start` and
// `20261021_chris-jacobs-mid-mission` and on 64 synthetic sweeps, and the clip executed on those captures'
// extents boxes (shrunk by 1.0 as `0x415670` does) and on random boxes, with segments inside, crossing,
// leaving, entering, missing, parallel within and just past 1e−4, on a face, zero-length, long, with an
// infinite or NaN coordinate, or with random w lanes.

/// The table's category names, in its order.
const G6A_CATEGORIES: [&str; 13] = ["crossing", "entering", "eps", "eps_exact", "face", "inside", "leaving", "long", "missing", "parallel", "special", "wlane", "zero"];

/// G6a: the port's [`Broadphase::extents`] equals `0x92F690` on every sweep, the captured two read from
/// `sweep_NG.tsv` / `sweep_MM.tsv`; [`clip_segment`] answers AL and leaves from and to as `0x414090` does
/// on every row.
#[test]
fn the_extents_and_the_clip_equal_the_executable() {
    let mut r = Reader(include_bytes!("gate_data/n12_world_raycast/clip.bin"));
    let n = r.header(b"N12K");
    let v4 = |w: [u32; 4]| w.map(f32::from_bits);
    let extents: Vec<([u32; 4], [u32; 4], [u32; 4], [u32; 4])> = (0..r.u32()).map(|_| (r.u32s(), r.u32s(), r.u32s(), r.u32s())).collect();
    let mut bad = Vec::new();
    for (i, (off, scale, min, max)) in extents.iter().enumerate() {
        // getExtents reads offsetLow and scale only: a sweep with no node but the sentinel.
        let bp = captured(v4(*off), [0.0; 4], v4(*scale), &[[0; 6]], [Vec::new(), Vec::new(), Vec::new()], |n| n);
        let (pmin, pmax) = bp.extents();
        if (pmin.map(f32::to_bits), pmax.map(f32::to_bits)) != (*min, *max) {
            bad.push(format!("extents row {i}: port {:08X?} {:08X?}, exe {min:08X?} {max:08X?}", pmin.map(f32::to_bits), pmax.map(f32::to_bits)));
        }
    }
    for (k, (name, text)) in [("NG", include_str!("gate_data/n12_world_raycast/sweep_NG.tsv")), ("MM", include_str!("gate_data/n12_world_raycast/sweep_MM.tsv"))].into_iter().enumerate() {
        let (min, max) = sweep(text).0.extents();
        assert_eq!((min.map(f32::to_bits), max.map(f32::to_bits)), (extents[k].2, extents[k].3), "{name}: the captured sweep's extents");
    }
    let mut hits = std::collections::BTreeMap::<&str, usize>::new();
    for i in 0..n {
        let cat = G6A_CATEGORIES[usize::from(r.u8())];
        let (min, max, mut from, mut to) = (v4(r.u32s()), v4(r.u32s()), v4(r.u32s()), v4(r.u32s()));
        let want = (r.u8() != 0, r.u32s::<4>(), r.u32s::<4>());
        let al = clip_segment(&min, &max, &mut from, &mut to);
        *hits.entry(cat).or_default() += usize::from(want.0);
        let got = (al, from.map(f32::to_bits), to.map(f32::to_bits));
        if got != want {
            bad.push(format!("row {i} ({cat}): port {got:08X?}\n  exe {want:08X?}"));
        }
    }
    assert!(r.0.is_empty(), "{} bytes left in clip.bin", r.0.len());
    println!("[n12-clip] {} extents rows, {n} clip rows, AL = 1 by category {hits:?}, {} differ", extents.len(), bad.len());
    assert!(bad.is_empty(), "{} rows differ from the exe:\n{}", bad.len(), bad.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
}

// ---- G6: the game's world ray 0x4157C0 end to end ----
//
// `game_ray.bin` is made by the notes repo's
// [`gate_game_ray.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/gates/gate_game_ray.py)
// (seed 1701 on `20261021_chris-jacobs-mid-mission`), which executes `0x4157C0` from the exe's bytes: the
// clip, the caster of G5, the game collector `0x412D70` with the capture's owners and links, the record
// `0x414530` with `0x414360`, `0x417030` and the surface `0x536BE0` / `0x40E0B0`. hkpGroupFilter's
// constructor `0x6AEF70` (SecuROM VM code) is replaced by a zeroed frame there; the two filter slots a ray
// uses read no field of it. G5's world: the captured sweep, every collidable's transform, filter info and
// key, synthetic shapes for the rigid bodies, the phantoms' captured capsules; a few owners' property
// counts set to 0 (no link). Per row: AL, the record's normal, point, fraction (`+0x1C`), surface
// (`+0x24`), byte `+0x28` and the root's node; for a caller's collector, its earlyOut, hitFraction, keys and
// root after the cast.

/// A node of G6's world: G5's collidable, and whether its owner has the `0x2001` link with its owner guid.
struct G6Node {
    node: G5Node,
    link: bool,
    guid: u32,
}

/// The record's normal, point, fraction, surface dword, byte `+0x28` and the root's node.
type G6Record = ([u32; 3], [u32; 3], u32, u32, u8, u32);
/// The caller's collector after the cast: earlyOut, hitFraction, shapeKeys and the root's node (0 = none).
type G6Collector = (u32, u32, [u32; 8], u32);

#[derive(Clone, Debug, PartialEq)]
struct G6Answer {
    record: Option<G6Record>,
    collector: Option<G6Collector>,
}

struct G6Row {
    category: u8,
    from: [f32; 3],
    to: [f32; 3],
    mask: u32,
    any_hit: bool,
    caller: bool,
    ignore: Vec<u32>,
    cache_box: Option<([f32; 4], [f32; 4])>,
    want: G6Answer,
}

struct G6 {
    shapes: Vec<RootShape>,
    nodes: Vec<G6Node>,
    rows: Vec<G6Row>,
    /// Rows on which the exe with the any-hit store skipped (`0x412EA2` `je` made `jmp`) answers
    /// otherwise, with that exe's answer.
    negative: Vec<(usize, G6Answer)>,
}

/// The table's category names, in its order (the generator's `sorted(set(CATS) | {'equal', 'ignore'})`).
const G6_CATEGORIES: [&str; 13] = ["anyhit", "cached", "edge", "equal", "human", "ignore", "long", "nolink", "outside", "through", "two", "vertical", "zero"];

fn g6_answer(r: &mut Reader, caller: bool) -> G6Answer {
    let al = r.u8();
    assert!(al <= 1, "AL = {al}");
    let record = (al == 1).then(|| (r.u32s(), r.u32s(), r.u32(), r.u32(), r.u8(), r.u32()));
    let collector = caller.then(|| (r.u32(), r.u32(), r.u32s(), r.u32()));
    G6Answer { record, collector }
}

fn g6_table() -> G6 {
    let mut r = Reader(include_bytes!("gate_data/n12_world_raycast/game_ray.bin"));
    let n = r.header(b"N12G");
    let shapes = n12o_shapes(&mut r);
    let count = r.u32() as usize;
    let mut nodes = vec![G6Node { node: G5Node { kind: 0, key: NO_KEY, filter_info: 0, motion: [0.0; 16], shape: None }, link: false, guid: 0 }];
    for _ in 1..count {
        let (kind, key, filter_info) = (r.u8(), r.u32(), r.u32());
        let motion = r.u32s::<16>().map(f32::from_bits);
        let shape = (kind != 0).then(|| r.u32() as usize);
        let (link, guid) = (r.u8() != 0, r.u32());
        nodes.push(G6Node { node: G5Node { kind, key, filter_info, motion, shape }, link, guid });
    }
    let v4 = |w: [u32; 4]| w.map(f32::from_bits);
    let rows: Vec<G6Row> = (0..n)
        .map(|_| {
            let category = r.u8();
            let (from, to) = (r.u32s::<3>().map(f32::from_bits), r.u32s::<3>().map(f32::from_bits));
            let mask = r.u32();
            let (any_hit, caller) = (r.u8() != 0, r.u8() != 0);
            let ignore = (0..r.u32()).map(|_| r.u32()).collect();
            let cache_box = (r.u8() != 0).then(|| (v4(r.u32s()), v4(r.u32s())));
            let want = g6_answer(&mut r, caller);
            G6Row { category, from, to, mask, any_hit, caller, ignore, cache_box, want }
        })
        .collect();
    let negative = (0..r.u32())
        .map(|_| {
            let i = r.u32() as usize;
            (i, g6_answer(&mut r, rows[i].caller))
        })
        .collect();
    assert!(r.0.is_empty(), "{} bytes left in game_ray.bin", r.0.len());
    G6 { shapes, nodes, rows, negative }
}

/// The port's game ray on one G6 row over the captured sweep `bp` (handle = node).
fn g6_cast(t: &G6, bp: &Broadphase<usize>, row: &G6Row) -> Result<G6Answer, String> {
    let owner_of = |n: usize| t.nodes[n].link.then_some(t.nodes[n].guid);
    let cache = row.cache_box.map(|(lo, hi)| bp.aabb_cache(lo, hi));
    let mut collidable = |h: usize| {
        let n = &t.nodes[h].node;
        Ok(Collidable { shape: n.shape.map(|s| &t.shapes[s]), key: n.key, motion: n.motion, filter_info: n.filter_info })
    };
    let (hit, collector) = if row.caller {
        let mut c = GameRayCollector::new(&row.ignore, row.any_hit, &owner_of)?;
        let hit = game_ray_with(bp, row.from, row.to, row.mask, cache.as_ref(), &mut c, &mut collidable)?;
        let h = c.closest.hit;
        (hit, Some((c.closest.early_out.to_bits(), h.hit_fraction.to_bits(), h.shape_keys, h.root.map_or(0, |n| n as u32))))
    } else {
        let ray = GameRay { from: row.from, to: row.to, layer_mask: row.mask, ignore: &row.ignore, any_hit: row.any_hit, cache: cache.as_ref() };
        (game_ray(bp, &ray, &mut collidable, &owner_of)?, None)
    };
    let record = hit.map(|h| (h.normal.map(f32::to_bits), h.point.map(f32::to_bits), h.fraction.to_bits(), u32::from(h.surface[0]) | u32::from(h.surface[1]) << 16, h.surface_flag, h.root as u32));
    Ok(G6Answer { record, collector })
}

/// G6: on every row the port's game ray answers AL, the record and (for a caller's collector) the
/// collector as the exe's `0x4157C0` left them; on every row the negative control (the any-hit store
/// skipped) changes, the port answers as the unmutated exe. Among the rows: an equal hit `0x8BF450`
/// refuses under the any-hit byte, whose collector still ends at earlyOut 0.
#[test]
fn the_game_ray_equals_the_executable() {
    let t = g6_table();
    let (bp, _) = sweep(include_str!("gate_data/n12_world_raycast/sweep_MM.tsv"));
    assert_eq!(t.nodes.len(), bp.nodes().len(), "game_ray.bin nodes against sweep_MM.tsv");
    let mut bad = Vec::new();
    let mut by_cat = std::collections::BTreeMap::<&str, (usize, usize)>::new();
    let mut answers = Vec::with_capacity(t.rows.len());
    let (mut refused_any_hit, mut no_link_hits, mut clipped) = (0usize, 0usize, 0usize);
    for (i, row) in t.rows.iter().enumerate() {
        let cat = G6_CATEGORIES[usize::from(row.category)];
        let e = by_cat.entry(cat).or_default();
        e.0 += 1;
        e.1 += usize::from(row.want.record.is_some());
        if let Some(rec) = &row.want.record {
            no_link_hits += usize::from(!t.nodes[rec.5 as usize].link);
            assert_eq!(rec.4, 0, "row {i}: the exe's record +0x28 byte");
            clipped += usize::from(row.want.collector.is_some_and(|c| c.1 != rec.2));
        }
        if cat == "equal" && row.any_hit && row.want.record.is_none() && row.want.collector.is_some_and(|c| c.0 == 0) {
            refused_any_hit += 1;
        }
        match g6_cast(&t, &bp, row) {
            Ok(a) => {
                if a != row.want {
                    bad.push(format!("row {i} ({cat}): port {a:08X?}\n  exe {:08X?}", row.want));
                }
                answers.push(a);
            }
            Err(e) => {
                bad.push(format!("row {i} ({cat}): {e}"));
                answers.push(row.want.clone());
            }
        }
    }
    let mut negative_rejected = 0usize;
    for (i, mutated) in &t.negative {
        assert!(t.rows[*i].any_hit, "negative row {i} has no any-hit byte");
        assert_ne!(mutated, &t.rows[*i].want, "negative row {i} equals the exe");
        negative_rejected += usize::from(&answers[*i] != mutated);
    }
    println!(
        "[n12-game-ray] {} rows (category: rows, hits) {by_cat:?}; {refused_any_hit} refused equal hits under any-hit; {clipped} hits whose fraction is not the clipped one; {no_link_hits} hits on a body without a link; {} of {} negative rows rejected; {} differ",
        t.rows.len(),
        negative_rejected,
        t.negative.len(),
        bad.len()
    );
    assert!(bad.is_empty(), "{} of {} rows differ from the exe:\n{}", bad.len(), t.rows.len(), bad.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
    assert_eq!(negative_rejected, t.negative.len(), "negative rows the port answers as the mutated exe");
    assert_eq!(no_link_hits, 0, "a hit on a body whose owner has no 0x2001 link");
    assert!(refused_any_hit > 0 && !t.negative.is_empty() && clipped > 0, "a row kind the gate needs is missing");
}

/// A G6b shape of `kind` (1 hull, 2 box, 3 capsule, 4 translate, 5 transform of a box): its type is all
/// the surface reads of it.
fn g6b_convex(kind: u8) -> Convex {
    let unit_box = || Convex::Box(BoxShape { radius: 0.05, half_extents: [1.0; 4] });
    match kind {
        1 => Convex::Vertices(ConvexVerticesShape { radius: 0.05, aabb_half_extents: [1.0; 4], aabb_center: [0.0; 4], rotated_vertices: Vec::new(), num_vertices: 0, plane_equations: Vec::new() }),
        2 => unit_box(),
        3 => Convex::Capsule(CapsuleShape { radius: 0.5, vertex_a: [0.0; 4], vertex_b: [0.0, 1.0, 0.0, 0.0] }),
        4 => Convex::Translate(Box::new(ConvexTranslateShape::new(unit_box(), [0.0; 4]))),
        5 => Convex::Transform(Box::new(ConvexTransformShape::new(unit_box(), [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]))),
        k => panic!("G6b convex kind {k}"),
    }
}

/// G6b (`surface.bin`, the notes repo's
/// [`gate_surface.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/gates/gate_surface.py),
/// seed 1702 on `20261021_chris-jacobs-mid-mission`): the surface `0x40E240` executed on synthetic lists
/// of convex children and of MOPPs over meshes of given triangle counts (one triangle in all on some, so
/// `0x40E0B0` asks the mesh's child), and convex roots, with the collector's key chains and random ones.
/// The port's [`ray_surface`] answers the exe's two u16 on every row, and byte `+4` is the exe's 0.
#[test]
fn the_surface_equals_the_executable() {
    let mut r = Reader(include_bytes!("gate_data/n12_world_raycast/surface.bin"));
    let n = r.header(b"N12S");
    let roots: Vec<RootShape> = (0..r.u32())
        .map(|_| match r.u8() {
            6 => {
                let children = (0..r.u32())
                    .map(|_| {
                        let kind = r.u8();
                        let shape = if kind == 7 {
                            let subparts = (0..r.u32())
                                .map(|_| MeshSubpart { origin: [0.0; 4], scale: [1.0; 4], triangles: vec![MeshTriangle { indices: [0, 0, 0], extrusion: 0 }; r.u32() as usize], aabb_vertices: Vec::new() })
                                .collect();
                            let mesh = MeshShape { disable_welding: 0, radius: 0.01, subparts, pool: vec![[0, 0, 0]] };
                            ChildShape::Mopp(MoppBvTreeShape { code: Vec::new(), info: MoppInfo { offset: [0.0; 3], ints_per_unit: 1.0 }, mesh })
                        } else {
                            ChildShape::Convex(g6b_convex(kind))
                        };
                        ListChild { shape, collision_filter_info: 0 }
                    })
                    .collect();
                RootShape::List(ListShape::new(children))
            }
            kind => RootShape::Convex(g6b_convex(kind)),
        })
        .collect();
    let mut bad = Vec::new();
    let (mut keyed, mut mopp_leaves) = (0usize, 0usize);
    for i in 0..n {
        let root = &roots[r.u32() as usize];
        let keys: [u32; 8] = r.u32s();
        let (dword, word) = (r.u32(), r.u16());
        assert_eq!(word & 0xFF, 0, "row {i}: the exe's byte +4");
        keyed += usize::from(keys[0] != NO_KEY);
        if let (RootShape::List(l), true) = (root, keys[0] != NO_KEY && keys[1] != NO_KEY) {
            mopp_leaves += usize::from(matches!(l.children[keys[0] as usize].shape, ChildShape::Mopp(_)));
        }
        match ray_surface(root, &keys) {
            Ok(s) if u32::from(s[0]) | u32::from(s[1]) << 16 == dword => {}
            got => bad.push(format!("row {i}: keys {keys:08X?}: port {got:04X?}, exe {dword:08X}")),
        }
    }
    assert!(r.0.is_empty(), "{} bytes left in surface.bin", r.0.len());
    println!("[n12-surface] {n} rows ({keyed} with keys, {mopp_leaves} down a list's MOPP), {} differ", bad.len());
    assert!(bad.is_empty(), "{} of {n} rows differ from the exe:\n{}", bad.len(), bad.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
    assert!(keyed > 0 && mopp_leaves > 0, "a row kind the gate needs is missing");
}

/// The game ray collector refuses more ignore keys than its 64 slots (`0x416C90`).
#[test]
fn more_than_64_ignore_keys_are_refused() {
    let owner_of = |_: usize| Some(1);
    let keys = [0u32; GAME_RAY_IGNORE_KEYS + 1];
    assert!(GameRayCollector::new(&keys, false, &owner_of).is_err());
    assert!(GameRayCollector::new(&keys[..GAME_RAY_IGNORE_KEYS], false, &owner_of).is_ok());
}

/// The surface walk of `0x536BE0` on a list with one box child: no key; one key (the list's index, which
/// is also the leaf, shifted by 24); two keys (the list key, and the leaf key's high byte); a list key past
/// the children (an error); and a convex root's one key (not a collection: 0).
#[test]
fn the_surface_takes_the_list_key_and_the_leafs_high_byte() {
    let hull = Convex::Box(BoxShape { radius: 0.0, half_extents: [1.0, 1.0, 1.0, 1.0] });
    let list = RootShape::List(ListShape::new(vec![ListChild { shape: ChildShape::Convex(hull.clone()), collision_filter_info: 3 }]));
    let mut keys = [NO_KEY; 8];
    assert_eq!(ray_surface(&list, &keys), Ok([0xFFFF, 0xFFFF]));
    keys[0] = 0;
    assert_eq!(ray_surface(&list, &keys), Ok([0, 0]));
    keys = [5, NO_KEY, 0, 0, 0, 0, 0, 0];
    assert_eq!(ray_surface(&list, &keys), Ok([5, 0]));
    keys = [0, 0x0300_0012, NO_KEY, 0, 0, 0, 0, 0];
    assert_eq!(ray_surface(&list, &keys), Ok([0, 3]));
    keys = [3, 0, NO_KEY, 0, 0, 0, 0, 0];
    assert!(ray_surface(&list, &keys).is_err(), "a key past the list's children");
    let root = RootShape::Convex(hull);
    keys = [0, NO_KEY, 0, 0, 0, 0, 0, 0];
    assert_eq!(ray_surface(&root, &keys), Ok([0, 0]));
}

// ---- G8: the game's box query 0x404630 (box_query.bin) ----
//
// The notes repo's
// [`gate_box_query.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/gates/gate_box_query.py),
// seed 1801 on `20261021_chris-jacobs-mid-mission`, executes `0x404630` from the exe's bytes on G6's kind of
// world (the captured sweep, filter and collision input; synthetic shapes on the captured collidables, with
// lists that carry a MOPP over a synthetic mesh) with the SecuROM VM step `0x45FBAC` replaced by the store
// of filterInfo 0x17 (INFERRED from the x360 twin), and records per row every addCdBodyPair `0x8A90D0` made
// (roots and keys), the owners the query appended to its list, its EAX and the world filter's layer table
// after it. A row marked chain ran on the memory the previous row left, so its filter is the previous
// row's rewrite.

/// One shape of the table, as the port holds it.
enum Shape8 {
    Convex(Convex),
    Mopp(MoppBvTreeShape),
    List(ListShape),
}

/// A node of G8's world: its kind (0 NULL shape, 1 body, 2 phantom), key, filterInfo, transform, root shape
/// and owner guid (0: userData 0).
struct G8Node {
    kind: u8,
    key: u32,
    filter_info: u32,
    motion: [f32; 16],
    shape: Option<usize>,
    guid: u32,
}

/// The exe's answer: EAX, the pairs (node of A's root, A's key, node of B's root, B's key; node 0 the
/// query), the owners' guids, the layer table after the query.
#[derive(Debug, PartialEq)]
struct G8Answer {
    eax: u32,
    pairs: Vec<(u16, u32, u16, u32)>,
    owners: Vec<u32>,
    table: [u32; 32],
}

struct G8Row {
    category: String,
    chain: bool,
    query: BoxQuery,
    want: G8Answer,
}

struct G8 {
    tolerance: f32,
    table: [u32; 32],
    roots: Vec<Option<RootShape>>,
    nodes: Vec<G8Node>,
    rows: Vec<G8Row>,
}

fn g8_table() -> G8 {
    let mut r = Reader(include_bytes!("gate_data/n12_world_raycast/box_query.bin"));
    let n = r.header(b"N12B");
    let tolerance = r.f32();
    let table: [u32; 32] = r.u32s();
    let roots = n12b_shapes(&mut r);
    let count = r.u32() as usize;
    let mut nodes = vec![G8Node { kind: 0, key: NO_KEY, filter_info: 0, motion: [0.0; 16], shape: None, guid: 0 }];
    for _ in 1..count {
        let (kind, key, filter_info) = (r.u8(), r.u32(), r.u32());
        let motion = r.u32s::<16>().map(f32::from_bits);
        let shape = (kind != 0).then(|| r.u32() as usize);
        nodes.push(G8Node { kind, key, filter_info, motion, shape, guid: r.u32() });
    }
    let categories: Vec<String> = (0..r.u32()).map(|_| r.name()).collect();
    let rows = (0..n)
        .map(|_| {
            let (category, chain) = (categories[usize::from(r.u8())].clone(), r.u8() != 0);
            let size = r.u32s::<3>().map(f32::from_bits);
            let matrix = r.u32s::<16>().map(f32::from_bits);
            let layer_mask = r.u32();
            let eax = r.u32();
            let pairs = (0..r.u32()).map(|_| (r.u16(), r.u32(), r.u16(), r.u32())).collect();
            let owners = (0..r.u32()).map(|_| r.u32()).collect();
            let want = G8Answer { eax, pairs, owners, table: r.u32s() };
            G8Row { category, chain, query: BoxQuery { size, matrix, layer_mask }, want }
        })
        .collect();
    assert!(r.0.is_empty(), "{} bytes left in box_query.bin", r.0.len());
    G8 { tolerance, table, roots, nodes, rows }
}

/// The world's shapes in the 'N12B' layout (`gate_box_query.py`, also `gate_world_shape_cast.py`'s 'N12S'): the
/// synthetic mesh, the MOPP code info and programs, then the shapes, each a root shape or `None` for a MOPP
/// (which only a list holds).
fn n12b_shapes(r: &mut Reader) -> Vec<Option<RootShape>> {
    let radius = r.f32();
    let subparts = (0..r.u32())
        .map(|_| {
            let origin = [r.f32(), r.f32(), r.f32(), r.f32()];
            let scale = [r.f32(), r.f32(), r.f32(), r.f32()];
            let triangles = (0..r.u32()).map(|_| MeshTriangle { indices: [r.u16(), r.u16(), r.u16()], extrusion: r.u16() }).collect();
            MeshSubpart { origin, scale, triangles, aabb_vertices: Vec::new() }
        })
        .collect();
    let pool = (0..r.u32()).map(|_| [r.u16(), r.u16(), r.u16()]).collect();
    let mesh = MeshShape { disable_welding: 0, radius, subparts, pool };
    let o = [r.f32(), r.f32(), r.f32(), r.f32()];
    let info = MoppInfo { offset: [o[0], o[1], o[2]], ints_per_unit: o[3] };
    let programs: Vec<Vec<u8>> = (0..r.u32())
        .map(|_| {
            let len = r.u32() as usize;
            r.bytes(len).to_vec()
        })
        .collect();
    let v4 = |w: [u32; 4]| w.map(f32::from_bits);
    let mut shapes: Vec<Shape8> = Vec::new();
    let convex = |shapes: &[Shape8], i: usize| match &shapes[i] {
        Shape8::Convex(c) => c.clone(),
        _ => panic!("shape {i} is not convex"),
    };
    for _ in 0..r.u32() {
        let s = match r.u8() {
            1 => {
                let (radius, he, c) = (r.f32(), v4(r.u32s()), v4(r.u32s()));
                let verts: Vec<[f32; 3]> = (0..r.u32()).map(|_| r.u32s::<3>().map(f32::from_bits)).collect();
                let rotated_vertices = verts
                    .chunks(4)
                    .map(|c| {
                        let lane = |k: usize, ax: usize| c[k.min(c.len() - 1)][ax];
                        [0, 1, 2].map(|ax| [lane(0, ax), lane(1, ax), lane(2, ax), lane(3, ax)])
                    })
                    .collect();
                Shape8::Convex(Convex::Vertices(ConvexVerticesShape { radius, aabb_half_extents: he, aabb_center: c, rotated_vertices, num_vertices: verts.len() as i32, plane_equations: Vec::new() }))
            }
            2 => Shape8::Convex(Convex::Box(BoxShape { radius: r.f32(), half_extents: v4(r.u32s()) })),
            3 => Shape8::Convex(Convex::Capsule(CapsuleShape { radius: r.f32(), vertex_a: v4(r.u32s()), vertex_b: v4(r.u32s()) })),
            4 => {
                let child = convex(&shapes, r.u32() as usize);
                Shape8::Convex(Convex::Translate(Box::new(ConvexTranslateShape::new(child, v4(r.u32s())))))
            }
            5 => {
                let child = convex(&shapes, r.u32() as usize);
                Shape8::Convex(Convex::Transform(Box::new(ConvexTransformShape::new(child, r.u32s::<16>().map(f32::from_bits)))))
            }
            6 => {
                let children = (0..r.u32())
                    .map(|_| {
                        let (i, collision_filter_info) = (r.u32() as usize, r.u32());
                        let shape = match &shapes[i] {
                            Shape8::Convex(c) => ChildShape::Convex(c.clone()),
                            Shape8::Mopp(m) => ChildShape::Mopp(m.clone()),
                            Shape8::List(_) => panic!("a list in a list"),
                        };
                        ListChild { shape, collision_filter_info }
                    })
                    .collect();
                Shape8::List(ListShape { enabled_children: r.u32s(), ..ListShape::new(children) })
            }
            7 => Shape8::Mopp(MoppBvTreeShape { code: programs[r.u32() as usize].clone(), info, mesh: mesh.clone() }),
            k => panic!("shape kind {k}"),
        };
        shapes.push(s);
    }
    shapes
        .into_iter()
        .map(|s| match s {
            Shape8::Convex(c) => Some(RootShape::Convex(c)),
            Shape8::List(l) => Some(RootShape::List(l)),
            Shape8::Mopp(_) => None,
        })
        .collect()
}

impl G8 {
    /// The collidable of node `n` as `0x8DBA60` reads it.
    fn collidable(&self, n: usize) -> Collidable<'_> {
        let node = &self.nodes[n];
        let shape = node.shape.map(|s| self.roots[s].as_ref().unwrap_or_else(|| panic!("node {n}: a MOPP as a root shape")));
        Collidable { shape, key: node.key, motion: node.motion, filter_info: node.filter_info }
    }

    /// The port's answer in the table's terms, from its pairs (nodes as given by `node`) and owners.
    fn answer<H: Copy>(a: &BoxQueryAnswer<H, u32>, table: &GroupFilter, node: impl Fn(H) -> u16) -> G8Answer {
        let side = |s: Side<H>| match s {
            Side::Query => 0,
            Side::World(h) => node(h),
        };
        G8Answer { eax: a.pairs.len() as u32, pairs: a.pairs.iter().map(|p| (side(p.a), p.key_a, side(p.b), p.key_b)).collect(), owners: a.owners.clone(), table: table.layer_table }
    }
}

/// G8 over the captured sweep (handle = node): on every row the port's box query makes the exe's
/// addCdBodyPair calls (roots and keys) in the exe's order, appends the exe's owners in its order, returns
/// its count and leaves the world filter's layer table as the exe left it, a chained row starting from the
/// previous row's table. Among the rows: pairs under lists, under a list's MOPP (triangles), on phantoms'
/// capsules, a zero mask (no rewrite), and chains.
#[test]
fn the_box_query_equals_the_executable() {
    let t = g8_table();
    let (bp, _) = sweep(include_str!("gate_data/n12_world_raycast/sweep_MM.tsv"));
    let mut filter = GroupFilter { layer_table: t.table };
    let mut bad = Vec::new();
    let (mut pairs, mut chained, mut zero, mut tri, mut listed, mut phantom) = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    for (i, row) in t.rows.iter().enumerate() {
        if !row.chain {
            filter = GroupFilter { layer_table: t.table };
        }
        chained += usize::from(row.chain);
        zero += usize::from(row.query.layer_mask == 0);
        let owner_of = |n: usize| (t.nodes[n].guid != 0).then_some(t.nodes[n].guid);
        let got = match box_query(&bp, &mut filter, t.tolerance, &row.query, &mut |n| Ok(t.collidable(n)), &owner_of) {
            Ok(a) => G8::answer(&a, &filter, |n| n as u16),
            Err(e) => {
                bad.push(format!("row {i} ({}): {e}", row.category));
                filter = GroupFilter { layer_table: row.want.table };
                continue;
            }
        };
        pairs += got.pairs.len();
        for &(_, _, nb, kb) in &got.pairs {
            let root = t.collidable(usize::from(nb)).shape;
            listed += usize::from(matches!(root, Some(RootShape::List(_))));
            // A list's own pair has a child's key, never a MOPP child's (a MOPP child pairs its triangles).
            tri += usize::from(matches!(root, Some(RootShape::List(l)) if l.children.get(kb as usize).is_none_or(|c| matches!(c.shape, ChildShape::Mopp(_)))));
            phantom += usize::from(t.nodes[usize::from(nb)].kind == 2);
        }
        if got != row.want {
            bad.push(format!("row {i} ({}): port {got:08X?}\n  exe {:08X?}", row.category, row.want));
        }
    }
    println!("[n12-box] {} rows ({chained} chained, {zero} with mask 0): {pairs} pairs ({listed} under lists, {tri} on triangles, {phantom} on phantoms), {} differ", t.rows.len(), bad.len());
    assert!(bad.is_empty(), "{} of {} rows differ from the exe:\n{}", bad.len(), t.rows.len(), bad.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
    assert!(chained > 0 && zero > 0 && listed > 0 && tri > 0 && phantom > 0, "a row kind the gate needs is missing");
}

/// G8 through the world: a [`HavokWorld`] built as G5's world test builds its own (each body node an entity,
/// each phantom node a caching shape phantom, on the captured sweep), with the captured layer table and
/// [`HavokWorld::box_query`]: the same answers, and the world's own filter carries each rewrite to the next
/// row of a chain. The port's world holds no NULL-shape object, so a NULL-shape node is an entity here whose
/// shape is a 1 cm box 1,000 km from its frame's origin, which no query box of the table (at most 60 m)
/// reaches, so it pairs with nothing, as the exe's NULL shape does not.
#[test]
fn the_worlds_box_query_equals_the_executable() {
    let t = g8_table();
    let mut handles = vec![BroadphaseHandle::Entity(usize::MAX)];
    let (mut entities, mut phantoms) = (0usize, 0usize);
    for n in &t.nodes[1..] {
        if n.kind == 2 {
            handles.push(BroadphaseHandle::Phantom(phantoms));
            phantoms += 1;
        } else {
            handles.push(BroadphaseHandle::Entity(entities));
            entities += 1;
        }
    }
    let (bp, _) = sweep_with(include_str!("gate_data/n12_world_raycast/sweep_MM.tsv"), |n| handles[n]);
    let mut w = HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), GroupFilter { layer_table: t.table }, bp);
    assert_eq!(w.narrowphase.input.tolerance.to_bits(), t.tolerance.to_bits(), "the captured collision input's tolerance");
    let material = Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 1.0, restitution: 0.0 };
    let far = Convex::Box(BoxShape::new([0.01, 0.01, 0.01, 0.0], 0.0));
    let empty = RootShape::Convex(Convex::Translate(Box::new(ConvexTranslateShape::new(far, [1.0e6, 1.0e6, 1.0e6, 0.0]))));
    for (i, n) in t.nodes.iter().enumerate().skip(1) {
        // A NULL-shape node's transform words are not in the table (the exe reads none): the identity here.
        let motion = if n.kind == 0 { [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0] } else { n.motion };
        let rotation = [0, 1, 2].map(|c| [motion[4 * c], motion[4 * c + 1], motion[4 * c + 2], motion[4 * c + 3]]);
        let translation = [motion[12], motion[13], motion[14], motion[15]];
        let shape = n.shape.map_or_else(|| empty.clone(), |s| t.roots[s].clone().expect("a root shape"));
        match handles[i] {
            BroadphaseHandle::Entity(e) => {
                let body = RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, 2, 0xFFFF);
                assert_eq!(w.create_entity(body, shape, n.filter_info, 1), e, "node {i}: entity handle");
                let m = w.motion_mut(e);
                m.rotation = rotation;
                m.translation = translation;
            }
            BroadphaseHandle::Phantom(p) => {
                let mut ph = CachingShapePhantom::new(shape, &n.motion, n.filter_info);
                ph.motion.rotation = rotation;
                ph.motion.translation = translation;
                assert_eq!(w.create_phantom(ph), p, "node {i}: phantom handle");
            }
        }
    }
    let node_of: std::collections::HashMap<BroadphaseHandle, u16> = handles.iter().enumerate().skip(1).map(|(i, &h)| (h, i as u16)).collect();
    let owner_of = |h: BroadphaseHandle| {
        let g = t.nodes[usize::from(node_of[&h])].guid;
        (g != 0).then_some(g)
    };
    let mut bad = Vec::new();
    for (i, row) in t.rows.iter().enumerate() {
        if !row.chain {
            w.narrowphase.filter = GroupFilter { layer_table: t.table };
        }
        match w.box_query(&row.query, &owner_of) {
            Ok(a) => {
                let got = G8::answer(&a, &w.narrowphase.filter, |h| node_of[&h]);
                if got != row.want {
                    bad.push(format!("row {i} ({}): port {got:08X?}\n  exe {:08X?}", row.category, row.want));
                }
            }
            Err(e) => bad.push(format!("row {i} ({}): {e}", row.category)),
        }
    }
    println!("[n12-box] HavokWorld::box_query: {} rows, {} differ", t.rows.len(), bad.len());
    assert!(bad.is_empty(), "{} of {} rows differ from the exe:\n{}", bad.len(), t.rows.len(), bad.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
}

/// The box query's rewrite of the group filter (`0x6AF250`, `0x6AF290`): word 23 becomes (old & 1) | mask,
/// bit 23 is set in each word of a layer in the mask and cleared in each other word but word 0's, a zero
/// mask changes nothing; and the followed-object cast's fixed rewrite, which shares `0x6AF250`, is unchanged.
#[test]
fn the_box_query_filter_rewrite_keeps_its_mask() {
    let before = GroupFilter { layer_table: std::array::from_fn(|i| 0x9E37_79B9u32.wrapping_mul(i as u32 + 1)) };
    for mask in [0x6228_651Eu32, 0x0220_350C, 0xFFFF_FFFF, 1 << 23, 0x8000_0001] {
        let mut f = before.clone();
        box_query_filter(&mut f, mask);
        for (i, (&w, &old)) in f.layer_table.iter().zip(&before.layer_table).enumerate() {
            let want = if i == 23 {
                (old & 1) | mask
            } else if mask >> i & 1 != 0 {
                old | 1 << 23
            } else if i == 0 {
                old
            } else {
                old & !(1 << 23)
            };
            assert_eq!(w, want, "mask {mask:08X} word {i}");
        }
    }
    let mut f = before.clone();
    box_query_filter(&mut f, 0);
    assert_eq!(f, before, "a zero mask leaves the filter");
    assert_eq!(object_cast_filter(&GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE }), GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE });
}

// ---- G10a: the iterative linear cast 0x8CF700 and the convex getClosestPoints 0x8CEB30 ----
//
// `linear_cast.bin` is made by the notes repo's
// [`havok_contact/n12_world_raycast/gates/gate_linear_cast.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/gates/gate_linear_cast.py)
// on the capture `20261021_chris-jacobs-mid-mission` (seed 2001, 2000 rows): 0x8CF700 called directly on a box or
// capsule A and a hull, box, capsule, convex-translate, convex-transform or triangle B, with the captured world
// dispatcher, startCollector NULL and a stub cast collector (earlyOut from the row; its addCdPoint records the
// point). Each row holds the pair's getClosestPoints VA as the dispatcher names it, the exit 0x8CF700 took and the
// points it added. `linear_cast_neg_*.bin` hold, for one changed exe instruction each, the rows whose points change.

use super::capsule_agent::capsule_capsule_closest_points;
use super::convex_agent::{get_closest_points, linear_cast, CastCollector, CastPoint, LinearCastInput, ShapeB};
use super::input::AgentConfig;
use super::shape::{transform_position, SphereShape, TriangleShape};
use super::sphere_agent::{point_segment, sphere_capsule_penetrates, sphere_triangle_closest_points, sphere_triangle_feature};

/// agent2 #29's, #38's and #35's getClosestPoints, the ones the port answers; every other VA of the table is
/// unported.
const G10_CONVEX_CLOSEST: u32 = 0x8CEB30;
const G10_CAPSULE_CAPSULE: u32 = 0x8B7130;
const G10_SPHERE_TRIANGLE: u32 = 0x8B4810;
const G10_PORTED: [u32; 3] = [G10_CONVEX_CLOSEST, G10_CAPSULE_CAPSULE, G10_SPHERE_TRIANGLE];
const G10_TAGS: [&str; 12] = ["away", "count", "end", "eoc", "hit", "imm", "imm0", "mep", "nofirst", "noloop", "reach", "x"];

enum G10Shape {
    Convex(Convex),
    Triangle(TriangleShape),
}

fn g10_shape(r: &mut Reader) -> G10Shape {
    let v4 = |w: [u32; 4]| w.map(f32::from_bits);
    let convex = |s: G10Shape| match s {
        G10Shape::Convex(c) => c,
        G10Shape::Triangle(_) => panic!("a triangle under a convex wrapper"),
    };
    match r.u8() {
        1 => {
            let (radius, he, c) = (r.f32(), v4(r.u32s()), v4(r.u32s()));
            let verts: Vec<[f32; 3]> = (0..r.u32()).map(|_| r.u32s::<3>().map(f32::from_bits)).collect();
            let rotated_vertices = verts
                .chunks(4)
                .map(|c| {
                    let lane = |k: usize, ax: usize| c[k.min(c.len() - 1)][ax];
                    [0, 1, 2].map(|ax| [lane(0, ax), lane(1, ax), lane(2, ax), lane(3, ax)])
                })
                .collect();
            G10Shape::Convex(Convex::Vertices(ConvexVerticesShape { radius, aabb_half_extents: he, aabb_center: c, rotated_vertices, num_vertices: verts.len() as i32, plane_equations: Vec::new() }))
        }
        2 => G10Shape::Convex(Convex::Box(BoxShape { radius: r.f32(), half_extents: v4(r.u32s()) })),
        3 => G10Shape::Convex(Convex::Capsule(CapsuleShape { radius: r.f32(), vertex_a: v4(r.u32s()), vertex_b: v4(r.u32s()) })),
        4 => {
            let t = v4(r.u32s());
            G10Shape::Convex(Convex::Translate(Box::new(ConvexTranslateShape::new(convex(g10_shape(r)), t))))
        }
        5 => {
            let l = r.u32s::<16>().map(f32::from_bits);
            G10Shape::Convex(Convex::Transform(Box::new(ConvexTransformShape::new(convex(g10_shape(r)), l))))
        }
        6 => G10Shape::Convex(Convex::Sphere(SphereShape { radius: r.f32() })),
        8 => {
            let (radius, welding_info, welding_type, is_extruded) = (r.f32(), r.u16(), r.u8(), r.u8() != 0);
            let vertices = [v4(r.u32s()), v4(r.u32s()), v4(r.u32s())];
            G10Shape::Triangle(TriangleShape { radius, welding_info, welding_type, is_extruded, vertices, extrusion: v4(r.u32s()) })
        }
        k => panic!("G10 shape kind {k}"),
    }
}

struct G10Row {
    category: u8,
    a: Convex,
    b: G10Shape,
    ta: [f32; 16],
    tb: [f32; 16],
    input: LinearCastInput,
    early_out: f32,
    closest: u32,
    tag: &'static str,
    points: Vec<[u32; 8]>,
}

fn g10_points(r: &mut Reader) -> Vec<[u32; 8]> {
    (0..r.u8()).map(|_| r.u32s::<8>()).collect()
}

fn g10_table() -> Vec<G10Row> {
    g10_rows(include_bytes!("gate_data/n12_world_raycast/linear_cast.bin"), "linear_cast.bin")
}

/// The exit tag byte of a table that records no exits (G10e's `sphere_cast.bin`).
const G10_NO_TAG: u8 = 0xFF;

/// The rows of a table in `linear_cast.bin`'s layout.
fn g10_rows(bytes: &'static [u8], file: &str) -> Vec<G10Row> {
    let mut r = Reader(bytes);
    let n = r.header(b"N12L");
    let rows = (0..n)
        .map(|_| {
            let category = r.u8();
            let a = match g10_shape(&mut r) {
                G10Shape::Convex(c) => c,
                G10Shape::Triangle(_) => panic!("a triangle as A"),
            };
            let b = g10_shape(&mut r);
            let (ta, tb) = (r.u32s::<16>().map(f32::from_bits), r.u32s::<16>().map(f32::from_bits));
            let tolerance = r.f32();
            let path = r.u32s::<4>().map(f32::from_bits);
            let (max_extra_penetration, cached_path_length, eo, iterations) = (r.f32(), r.f32(), r.f32(), r.u32() as i32);
            let config = AgentConfig { linear_cast_early_out_distance: eo, linear_cast_max_iterations: iterations };
            let (early_out, closest) = (r.f32(), r.u32());
            let tag = match r.u8() {
                G10_NO_TAG => "unrecorded",
                t => G10_TAGS[usize::from(t)],
            };
            let points = g10_points(&mut r);
            G10Row { category, a, b, ta, tb, input: LinearCastInput { tolerance, path, max_extra_penetration, cached_path_length, config }, early_out, closest, tag, points }
        })
        .collect();
    assert!(r.0.is_empty(), "{} bytes left in {file}", r.0.len());
    rows
}

/// The stub cast collector of the generator: a fixed earlyOut, every point recorded.
struct G10Collector {
    early_out: f32,
    points: Vec<[u32; 8]>,
}

impl CastCollector for G10Collector {
    fn early_out(&self) -> f32 {
        self.early_out
    }
    fn add_cd_point(&mut self, p: &CastPoint) -> Result<(), String> {
        let mut w = [0u32; 8];
        for k in 0..4 {
            w[k] = p.position[k].to_bits();
            w[4 + k] = p.normal[k].to_bits();
        }
        self.points.push(w);
        Ok(())
    }
}

/// The port's points for one row: [`linear_cast`] with the convex getClosestPoints for agent2 #29's VA and an
/// error for any other pair's (unported).
fn g10_cast(row: &G10Row) -> Result<Vec<[u32; 8]>, String> {
    let shape_b = match &row.b {
        G10Shape::Convex(c) => ShapeB::Convex(c),
        G10Shape::Triangle(t) => ShapeB::Triangle(t),
    };
    let mut closest = |ta: &[f32; 16], tol: f32| -> Result<Option<CastPoint>, String> {
        match (row.closest, &row.a, &row.b) {
            (G10_CONVEX_CLOSEST, _, _) => Ok(get_closest_points(&row.a, shape_b, ta, &row.tb, tol)),
            (G10_CAPSULE_CAPSULE, Convex::Capsule(a), G10Shape::Convex(Convex::Capsule(b))) => Ok(capsule_capsule_closest_points(a, b, ta, &row.tb, tol)),
            (G10_SPHERE_TRIANGLE, Convex::Sphere(a), G10Shape::Triangle(b)) => Ok(sphere_triangle_closest_points(a, b, ta, &row.tb, tol)),
            _ => Err(format!("getClosestPoints 0x{:X} is not ported", row.closest)),
        }
    };
    let mut c = G10Collector { early_out: row.early_out, points: Vec::new() };
    linear_cast(&row.input, &row.ta, &mut closest, &mut c)?;
    Ok(c.points)
}

/// G10a: on every row whose pair's getClosestPoints is ported (agent2 #29 `0x8CEB30`, #38 `0x8B7130`) the port's
/// linear cast adds the exe's points (position, normal and the fraction in w, bit for bit), or none where the exe
/// adds none; the other pairs' rows (box-box `0x8B1860`, capsule-triangle `0x8B8390`) are exactly the rows the port
/// refuses. Every exit of 0x8CF700 is among the rows.
#[test]
fn the_linear_cast_equals_the_executable() {
    let rows = g10_table();
    let (tags, refused, points) = g10_replay(&rows, "n12-linear", &[G10_CONVEX_CLOSEST, G10_CAPSULE_CAPSULE]);
    for t in G10_TAGS {
        assert!(tags.get(t).copied().unwrap_or(0) > 0, "no row leaves 0x8CF700 by exit {t}");
    }
    assert!(refused > 0 && points > 0, "the gate needs rows on unported pairs and rows with points");
}

/// Replays a table in `linear_cast.bin`'s layout: on every row whose getClosestPoints is in [`G10_PORTED`] the port's
/// points equal the exe's; every other row is refused. Each VA of `expect` must run on some row. Answers the exits
/// seen, the refused rows and the points.
fn g10_replay(rows: &[G10Row], label: &str, expect: &[u32]) -> (std::collections::BTreeMap<&'static str, usize>, usize, usize) {
    let (mut bad, mut refused, mut points) = (Vec::new(), 0usize, 0usize);
    let mut tags = std::collections::BTreeMap::new();
    let mut ported = std::collections::BTreeMap::new();
    let mut unported = std::collections::BTreeMap::new();
    for (i, row) in rows.iter().enumerate() {
        *tags.entry(row.tag).or_insert(0usize) += 1;
        match g10_cast(row) {
            Ok(got) if G10_PORTED.contains(&row.closest) => {
                *ported.entry(row.closest).or_insert(0usize) += 1;
                points += got.len();
                if got != row.points {
                    bad.push(format!("row {i} (category {}, exit {}): port {got:08X?}\n  exe {:08X?}", row.category, row.tag, row.points));
                }
            }
            Ok(got) => bad.push(format!("row {i}: getClosestPoints 0x{:X} is unported, yet the port answered {got:08X?}", row.closest)),
            Err(e) if !G10_PORTED.contains(&row.closest) => {
                assert!(e.contains("not ported"), "row {i}: {e}");
                *unported.entry(row.closest).or_insert(0usize) += 1;
                refused += 1;
            }
            Err(e) => bad.push(format!("row {i}: {e}")),
        }
    }
    println!("[{label}] {} rows, {points} points, {refused} on unported pairs {unported:X?}, ported rows by getClosestPoints {ported:X?}, exits {tags:?}, {} differ", rows.len(), bad.len());
    assert!(bad.is_empty(), "{} of {} rows differ from the exe:\n{}", bad.len(), rows.len(), bad.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
    for f in expect {
        assert!(ported.get(f).copied().unwrap_or(0) > 0, "no row runs the ported getClosestPoints 0x{f:X}");
    }
    (tags, refused, points)
}

/// G10a's negative controls: for each changed exe instruction, the port differs from the changed exe on every row
/// whose points it changes.
#[test]
fn the_linear_cast_fails_each_negative_control() {
    g10_negatives(
        &g10_table(),
        &[
            (&include_bytes!("gate_data/n12_world_raycast/linear_cast_neg_no_path_tolerance.bin")[..], "no_path_tolerance"),
            (include_bytes!("gate_data/n12_world_raycast/linear_cast_neg_dimb_segment.bin"), "dimb_segment"),
        ],
    );
}

/// Each negative table of a table in `linear_cast.bin`'s layout: the port differs from the changed exe on every
/// ported row whose points the change changes, and refuses the unported ones; at least one ported row changes.
fn g10_negatives(rows: &[G10Row], tables: &[(&[u8], &str)]) {
    for &(table, name) in tables {
        let mut on_port = 0usize;
        let mut r = Reader(table);
        let n = r.header(b"N12M");
        assert_eq!(r.name(), name);
        assert!(n > 0, "{name}: no row changes");
        for _ in 0..n {
            let i = r.u32() as usize;
            let mutated = g10_points(&mut r);
            if !G10_PORTED.contains(&rows[i].closest) {
                assert!(g10_cast(&rows[i]).is_err(), "{name}: row {i} is on an unported pair");
                continue;
            }
            let got = g10_cast(&rows[i]).unwrap_or_else(|e| panic!("{name} row {i}: {e}"));
            assert_ne!(got, mutated, "{name}: row {i} answers as the changed exe");
            assert_eq!(got, rows[i].points, "{name}: row {i}");
            on_port += 1;
        }
        assert!(r.0.is_empty(), "{name}: bytes left");
        assert!(on_port > 0, "{name}: no ported row changes");
    }
}

// ---- G10c: the capsule pairs' getClosestPoints 0x8B7130 (capsule-capsule) and 0x8B8390 (capsule-triangle) ----
//
// `capsule_closest.bin` is made by the notes repo's
// [`havok_contact/n12_world_raycast/gates/gate_capsule_closest.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/gates/gate_capsule_closest.py)
// on the capture `20261021_chris-jacobs-mid-mission` (seed 3001, 3000 rows): each function called directly on a
// capsule A and a capsule or triangle B with their transforms and the input's tolerance, a stub collector recording
// the point it adds. The triangle rows also hold the two points of 0x923FF0 and its EAX.
// `capsule_closest_neg_*.bin` hold, for one changed exe instruction each, the rows whose points change.

enum G10cB {
    Capsule(CapsuleShape),
    Triangle(TriangleShape),
}

struct G10cRow {
    category: u8,
    a: CapsuleShape,
    b: G10cB,
    ta: [f32; 16],
    tb: [f32; 16],
    tolerance: f32,
    points: Vec<[u32; 8]>,
}

fn g10c_table() -> Vec<G10cRow> {
    let v4 = |w: [u32; 4]| w.map(f32::from_bits);
    let mut r = Reader(include_bytes!("gate_data/n12_world_raycast/capsule_closest.bin"));
    let n = r.header(b"N12C");
    let rows = (0..n)
        .map(|_| {
            let (pair, category) = (r.u8(), r.u8());
            let a = CapsuleShape { radius: r.f32(), vertex_a: v4(r.u32s()), vertex_b: v4(r.u32s()) };
            let b = match pair {
                0 => G10cB::Capsule(CapsuleShape { radius: r.f32(), vertex_a: v4(r.u32s()), vertex_b: v4(r.u32s()) }),
                1 => {
                    let (radius, welding_info, welding_type, is_extruded) = (r.f32(), r.u16(), r.u8(), r.u8() != 0);
                    let vertices = [v4(r.u32s()), v4(r.u32s()), v4(r.u32s())];
                    G10cB::Triangle(TriangleShape { radius, welding_info, welding_type, is_extruded, vertices, extrusion: v4(r.u32s()) })
                }
                p => panic!("G10c pair {p}"),
            };
            let (ta, tb) = (r.u32s::<16>().map(f32::from_bits), r.u32s::<16>().map(f32::from_bits));
            let tolerance = r.f32();
            let points = g10_points(&mut r);
            if pair == 1 {
                r.u32s::<17>();
            }
            G10cRow { category, a, b, ta, tb, tolerance, points }
        })
        .collect();
    assert!(r.0.is_empty(), "{} bytes left in capsule_closest.bin", r.0.len());
    rows
}

fn g10c_words(p: &CastPoint) -> [u32; 8] {
    let mut w = [0u32; 8];
    for k in 0..4 {
        w[k] = p.position[k].to_bits();
        w[4 + k] = p.normal[k].to_bits();
    }
    w
}

/// The port's point for one row: [`capsule_capsule_closest_points`] for a capsule B, an error for a triangle B
/// (`0x8B8390`, unported).
fn g10c_closest(row: &G10cRow) -> Result<Vec<[u32; 8]>, String> {
    match &row.b {
        G10cB::Capsule(b) => Ok(capsule_capsule_closest_points(&row.a, b, &row.ta, &row.tb, row.tolerance).iter().map(g10c_words).collect()),
        G10cB::Triangle(t) => Err(format!("getClosestPoints 0x8B8390 is not ported (triangle {:08X?})", t.vertices.map(|v| v.map(f32::to_bits)))),
    }
}

/// G10c: on every capsule-capsule row the port adds the exe's point (position and normal with the distance in w, bit
/// for bit), or none where the exe adds none; the capsule-triangle rows are refused.
#[test]
fn the_capsule_closest_points_equal_the_executable() {
    let rows = g10c_table();
    let (mut bad, mut checked, mut refused, mut points) = (Vec::new(), 0usize, 0usize, 0usize);
    for (i, row) in rows.iter().enumerate() {
        match g10c_closest(row) {
            Ok(got) => {
                checked += 1;
                points += got.len();
                if got != row.points {
                    bad.push(format!("row {i} (category {}): port {got:08X?}\n  exe {:08X?}", row.category, row.points));
                }
            }
            Err(e) => {
                assert!(matches!(row.b, G10cB::Triangle(_)) && e.contains("not ported"), "row {i}: {e}");
                refused += 1;
            }
        }
    }
    println!("[n12-capsule] {} rows, {checked} checked with {points} points, {refused} refused, {} differ", rows.len(), bad.len());
    assert!(bad.is_empty(), "{} of {checked} rows differ from the exe:\n{}", bad.len(), bad.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
    assert!(checked > 0 && points > 0 && points < checked, "the gate needs rows with and without a point");
}

/// G10c's negative controls: for each changed exe instruction (`0x923E35` jne → jmp, the cross product never turned
/// to −c; `0x923F98` fld [ebp+0x14] → [ebp+0x0c], k from radius A), the port differs from the changed exe on every
/// capsule-capsule row whose point it changes; a changed capsule-triangle row stays refused.
#[test]
fn the_capsule_closest_points_fail_each_negative_control() {
    let rows = g10c_table();
    for (table, name) in [
        (&include_bytes!("gate_data/n12_world_raycast/capsule_closest_neg_no_cross_flip.bin")[..], "no_cross_flip"),
        (include_bytes!("gate_data/n12_world_raycast/capsule_closest_neg_k_from_radius_a.bin"), "k_from_radius_a"),
    ] {
        let mut r = Reader(table);
        let n = r.header(b"N12M");
        assert_eq!(r.name(), name);
        let mut capsule_rows = 0usize;
        for _ in 0..n {
            let i = r.u32() as usize;
            let mutated = g10_points(&mut r);
            match &rows[i].b {
                G10cB::Triangle(_) => assert!(g10c_closest(&rows[i]).is_err(), "{name}: row {i} is a capsule-triangle row"),
                G10cB::Capsule(_) => {
                    capsule_rows += 1;
                    let got = g10c_closest(&rows[i]).unwrap_or_else(|e| panic!("{name} row {i}: {e}"));
                    assert_ne!(got, mutated, "{name}: row {i} answers as the changed exe");
                    assert_eq!(got, rows[i].points, "{name}: row {i}");
                }
            }
        }
        assert!(r.0.is_empty(), "{name}: bytes left");
        assert!(capsule_rows > 0, "{name}: no capsule-capsule row changes");
        println!("[n12-capsule] negative {name}: {n} rows, {capsule_rows} capsule-capsule");
    }
}

// ---- G10d / G10e: the sphere's pairs (the game's sphere cast 0x44CE10 builds an hkpSphereShape, 0x8A92B0) ----
//
// Both tables are made by the notes repo's
// [`havok_contact/n12_world_raycast/gates/gate_sphere_closest.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/gates/gate_sphere_closest.py)
// on the capture `20261021_chris-jacobs-mid-mission` (seed 3101, 3000 + 1500 rows). `sphere_closest.bin` (G10d):
// agent2 #35's getClosestPoints 0x8B4810 called directly on a sphere A and a triangle B, with the point-triangle
// 0x9227B0's EAX and out tapped after its call; `sphere_cast.bin` (G10e): 0x8CF700 on a sphere A, in
// `linear_cast.bin`'s layout without the exits. `sphere_*_neg_*.bin` hold, for one changed exe instruction each, the
// rows whose answers change.

struct G10dRow {
    category: u8,
    a: SphereShape,
    b: TriangleShape,
    ta: [f32; 16],
    tb: [f32; 16],
    tolerance: f32,
    /// 0x9227B0's EAX, normal and distance words.
    feature: [u32; 6],
    points: Vec<[u32; 8]>,
}

fn g10d_table() -> Vec<G10dRow> {
    let v4 = |w: [u32; 4]| w.map(f32::from_bits);
    let mut r = Reader(include_bytes!("gate_data/n12_world_raycast/sphere_closest.bin"));
    let n = r.header(b"N12C");
    let rows = (0..n)
        .map(|_| {
            let category = r.u8();
            let a = SphereShape { radius: r.f32() };
            let ta = r.u32s::<16>().map(f32::from_bits);
            let (radius, welding_info, welding_type, is_extruded) = (r.f32(), r.u16(), r.u8(), r.u8() != 0);
            let vertices = [v4(r.u32s()), v4(r.u32s()), v4(r.u32s())];
            let b = TriangleShape { radius, welding_info, welding_type, is_extruded, vertices, extrusion: v4(r.u32s()) };
            let tb = r.u32s::<16>().map(f32::from_bits);
            let tolerance = r.f32();
            let feature = r.u32s::<6>();
            let points = g10_points(&mut r);
            G10dRow { category, a, b, ta, tb, tolerance, feature, points }
        })
        .collect();
    assert!(r.0.is_empty(), "{} bytes left in sphere_closest.bin", r.0.len());
    rows
}

/// The port's answer for one G10d row: 0x9227B0's EAX, normal and distance words, and the points 0x8B4810 adds.
fn g10d_answer(row: &G10dRow) -> ([u32; 6], Vec<[u32; 8]>) {
    let f = sphere_triangle_feature(&row.b, &row.ta, &row.tb);
    let n = f.normal.map(f32::to_bits);
    let feature = [f.eax, n[0], n[1], n[2], n[3], f.distance.to_bits()];
    (feature, sphere_triangle_closest_points(&row.a, &row.b, &row.ta, &row.tb, row.tolerance).iter().map(g10c_words).collect())
}

/// G10d: on every row the port's point-triangle answer (EAX, the normal's four lanes, the distance) and the point
/// 0x8B4810 adds (position, normal with `dist − sumR` in w) equal the exe's bit for bit, or no point where the exe
/// adds none. The rows reach the face (both sides), every edge and vertex region and the degenerate code 0.
#[test]
fn the_sphere_triangle_closest_points_equal_the_executable() {
    let rows = g10d_table();
    let (mut bad, mut points, mut eax) = (Vec::new(), 0usize, std::collections::BTreeMap::new());
    for (i, row) in rows.iter().enumerate() {
        let (feature, got) = g10d_answer(row);
        *eax.entry(row.feature[0]).or_insert(0usize) += 1;
        points += got.len();
        if feature != row.feature || got != row.points {
            bad.push(format!("row {i} (category {}): port {feature:08X?} {got:08X?}\n  exe {:08X?} {:08X?}", row.category, row.feature, row.points));
        }
    }
    println!("[n12-sphere] {} rows, {points} points, 0x9227B0 EAX {eax:?}, {} differ", rows.len(), bad.len());
    assert!(bad.is_empty(), "{} of {} rows differ from the exe:\n{}", bad.len(), rows.len(), bad.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
    assert!(points > 0 && points < rows.len() && eax.len() == 2, "the gate needs rows with and without a point, on the face and off it");
}

/// G10d's negative controls: for each changed exe instruction (`0x922A1B` jne → jmp, the face normal never turned;
/// `0x922C0F` jne → jmp, the second edge point at a vertex always; `0x8B4A75` fsubp → fsubrp, normal.w = sumR −
/// dist), the port differs from the changed exe on every row whose answer it changes.
#[test]
fn the_sphere_triangle_closest_points_fail_each_negative_control() {
    let rows = g10d_table();
    for (table, name) in [
        (&include_bytes!("gate_data/n12_world_raycast/sphere_closest_neg_face_no_flip.bin")[..], "face_no_flip"),
        (include_bytes!("gate_data/n12_world_raycast/sphere_closest_neg_vertex_second.bin"), "vertex_second"),
        (include_bytes!("gate_data/n12_world_raycast/sphere_closest_neg_w_reversed.bin"), "w_reversed"),
    ] {
        let mut r = Reader(table);
        let n = r.header(b"N12M");
        assert_eq!(r.name(), name);
        assert!(n > 0, "{name}: no row changes");
        for _ in 0..n {
            let i = r.u32() as usize;
            let mutated_points = g10_points(&mut r);
            let mutated_feature = r.u32s::<6>();
            let (feature, got) = g10d_answer(&rows[i]);
            assert_ne!((feature, &got), (mutated_feature, &mutated_points), "{name}: row {i} answers as the changed exe");
            assert_eq!((feature, &got), (rows[i].feature, &rows[i].points), "{name}: row {i}");
        }
        assert!(r.0.is_empty(), "{name}: bytes left");
        println!("[n12-sphere] negative {name}: {n} rows");
    }
}

fn g10e_table() -> Vec<G10Row> {
    g10_rows(include_bytes!("gate_data/n12_world_raycast/sphere_cast.bin"), "sphere_cast.bin")
}

/// G10e: 0x8CF700 with a sphere A. On every row whose pair's getClosestPoints is ported (agent2 #29 `0x8CEB30` for a
/// hull, a convex-translate or a convex-transform; #35 `0x8B4810` for a triangle) the port's points equal the exe's;
/// the sphere's other pairs (#37 box `0x8B5D10`, #33 capsule `0x8B3380`, #31 sphere `0x8B2580`) are refused.
#[test]
fn the_sphere_linear_cast_equals_the_executable() {
    let rows = g10e_table();
    assert!(rows.iter().all(|r| matches!(r.a, Convex::Sphere(_)) && r.tag == "unrecorded"), "G10e rows are sphere casts without exits");
    let (_, refused, points) = g10_replay(&rows, "n12-sphere-cast", &[G10_CONVEX_CLOSEST, G10_SPHERE_TRIANGLE]);
    assert!(refused > 0 && points > 0, "the gate needs rows on unported pairs and rows with points");
}

/// G10e's negative controls: `0x8CF723` fld [ebx+0x64] → fldz (G10a's, on a sphere A) and `0x8B49C2` (fadd
/// [ebx+0x10] → [ebx+0x14], sumR from the triangle's welding words).
#[test]
fn the_sphere_linear_cast_fails_each_negative_control() {
    g10_negatives(
        &g10e_table(),
        &[
            (&include_bytes!("gate_data/n12_world_raycast/sphere_cast_neg_no_path_tolerance.bin")[..], "no_path_tolerance"),
            (include_bytes!("gate_data/n12_world_raycast/sphere_cast_neg_sum_radius_welding.bin"), "sum_radius_welding"),
        ],
    );
}

// ---- G10f: agent2 #33's getPenetrations 0x8B28D0 (sphere A, capsule B), the melee target sphere's agent ----
//
// `sphere_penetrations.bin` is made by the notes repo's
// [`gate_sphere_penetrations.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/gates/gate_sphere_penetrations.py)
// on the capture `20261021_chris-jacobs-mid-mission` (seed 3201, 3000 rows): 0x8B28D0 called directly, a stub collector
// recording whether its slot 1 is called, and a tap after `call 0x921C90` recording that call's EAX and point. The rows
// include |D|² equal to sumR² after rounding, capsules whose two vertices are one point, zero radii and the melee case
// (a 2 m sphere at a man, an upright man's capsule). `sphere_penetrations_neg_*.bin` hold, for one changed exe
// instruction each, the rows whose answer changes.

struct G10fRow {
    category: u8,
    a: SphereShape,
    b: CapsuleShape,
    ta: [f32; 16],
    tb: [f32; 16],
    /// 0x921C90's EAX and point.
    segment: [u32; 5],
    added: bool,
}

fn g10f_table() -> Vec<G10fRow> {
    let v4 = |w: [u32; 4]| w.map(f32::from_bits);
    let mut r = Reader(include_bytes!("gate_data/n12_world_raycast/sphere_penetrations.bin"));
    let n = r.header(b"N12P");
    let rows = (0..n)
        .map(|_| {
            let category = r.u8();
            let a = SphereShape { radius: r.f32() };
            let ta = r.u32s::<16>().map(f32::from_bits);
            let b = CapsuleShape { radius: r.f32(), vertex_a: v4(r.u32s()), vertex_b: v4(r.u32s()) };
            let tb = r.u32s::<16>().map(f32::from_bits);
            let _tolerance = r.f32();
            let segment = r.u32s::<5>();
            let added = r.u8() != 0;
            G10fRow { category, a, b, ta, tb, segment, added }
        })
        .collect();
    assert!(r.0.is_empty(), "{} bytes left in sphere_penetrations.bin", r.0.len());
    rows
}

/// The port's answer for one G10f row: the point-segment's code and point on the sphere's centre and the capsule's world
/// vertices, and whether 0x8B28D0 hands the pair on.
fn g10f_answer(row: &G10fRow) -> ([u32; 5], bool) {
    let p = [row.ta[12], row.ta[13], row.ta[14], row.ta[15]];
    let (wa, wb) = (transform_position(&row.tb, &row.b.vertex_a), transform_position(&row.tb, &row.b.vertex_b));
    let (code, q) = point_segment(&p, &wa, &wb);
    let q = q.map(f32::to_bits);
    ([code, q[0], q[1], q[2], q[3]], sphere_capsule_penetrates(&row.a, &row.b, &row.ta, &row.tb))
}

/// G10f: on every row the port's point-segment answer and its add-or-not equal the exe's, bit for bit.
#[test]
fn the_sphere_capsule_penetrations_equal_the_executable() {
    let rows = g10f_table();
    let (mut bad, mut added, mut codes) = (Vec::new(), 0usize, std::collections::BTreeMap::new());
    for (i, row) in rows.iter().enumerate() {
        let got = g10f_answer(row);
        *codes.entry(row.segment[0]).or_insert(0usize) += 1;
        added += usize::from(row.added);
        if got != (row.segment, row.added) {
            bad.push(format!("row {i} (category {}): port {got:08X?}\n  exe {:08X?} {}", row.category, row.segment, row.added));
        }
    }
    println!("[n12-sphere-capsule] {} rows, {added} added, 0x921C90 codes {codes:?}, {} differ", rows.len(), bad.len());
    assert!(bad.is_empty(), "{} of {} rows differ from the exe:\n{}", bad.len(), rows.len(), bad.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
    assert!(added > 0 && added < rows.len() && codes.len() == 3, "the gate needs rows added and not, and every segment code");
}

/// G10f's negative controls: `0x8B2AC2` test ah, 0x41 → 0x01 (an equal |D|² and sumR² adds the pair) and `0x8B2A7C`
/// fld [edi+0x10] → [eax+0x10] (sumR = rA + rA): the port differs from the changed exe on every row it changes.
#[test]
fn the_sphere_capsule_penetrations_fail_each_negative_control() {
    let rows = g10f_table();
    for (table, name) in [
        (&include_bytes!("gate_data/n12_world_raycast/sphere_penetrations_neg_adds_on_equal.bin")[..], "adds_on_equal"),
        (include_bytes!("gate_data/n12_world_raycast/sphere_penetrations_neg_radius_a_twice.bin"), "radius_a_twice"),
    ] {
        let mut r = Reader(table);
        let n = r.header(b"N12M");
        assert_eq!(r.name(), name);
        assert!(n > 0, "{name}: no row changes");
        for _ in 0..n {
            let i = r.u32() as usize;
            let mutated = r.u8() != 0;
            let (_, got) = g10f_answer(&rows[i]);
            assert_ne!(got, mutated, "{name}: row {i} answers as the changed exe");
            assert_eq!(got, rows[i].added, "{name}: row {i}");
        }
        assert!(r.0.is_empty(), "{name}: bytes left");
        println!("[n12-sphere-capsule] negative {name}: {n} rows");
    }
}

// ---- G10b: the car's world sphere cast, 0x44CE10's call of 0x414CD0, end to end ----
//
// `world_shape_cast_MM.bin` / `world_shape_cast_NG.bin` are made by the notes repo's
// [`gate_world_shape_cast.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/gates/gate_world_shape_cast.py)
// (seed 3201 on `20261021_chris-jacobs-mid-mission`, 3202 on `20261103_new-game-first-mission-start`): `0x414CD0`
// executed from the exe's bytes with `0x44CE10`'s arguments on G8's kind of world (the captured sweep, filter
// infos, transforms and `0x2001` links; synthetic shapes of the kinds the captures hold), recording per row the
// record, the game cast collector after the cast and every point `0x412EC0` was handed. Each negative table holds,
// for one changed exe instruction, the rows whose answer changes.

use super::shape_cast::{world_shape_cast, CastOwner, GameCastCollector, WorldShapeCast};

/// The exe's answer to one cast.
#[derive(Debug, PartialEq)]
struct G10bAnswer {
    /// AL = 1: normal, point, fraction bits and the node of the record's link and object.
    hit: Option<([u32; 3], [u32; 3], u32, u32, u32)>,
    early_out: u32,
    /// The held point (`+0x10`..`+0x2C`), cdBodyA's key and cdBodyB's root node and key; `None` with no point held
    /// (the exe's words there are its stack's).
    closest: Option<([u32; 8], u32, u32, u32)>,
    /// Each point `0x412EC0` was handed: the 8 words, cdBodyB's root node and key, cdBodyA's root the cast.
    events: Vec<([u32; 8], u32, u32, bool)>,
}

struct G10bRow {
    category: String,
    position: [f32; 3],
    rotation: [f32; 4],
    end: [f32; 3],
    radius: f32,
    mask: u32,
    any_hit: bool,
    ignore: Vec<u32>,
    want: G10bAnswer,
    /// The exe's 0x724F10 calls, those refused for a node of layer 1, its 0x724FB0 calls and its 0x8AA780 calls
    /// (the MOPP route the port refuses).
    filters: [u32; 4],
}

/// A node: kind (0 NULL shape, 1 body, 2 phantom), key, filterInfo, transform, root shape, link (0 none, 1 with
/// an owner object, 2 with none) and the owner's guid.
struct G10bNode {
    key: u32,
    filter_info: u32,
    motion: [f32; 16],
    shape: Option<usize>,
    link: u8,
    guid: u32,
}

struct G10b {
    config: AgentConfig,
    roots: Vec<Option<RootShape>>,
    nodes: Vec<G10bNode>,
    rows: Vec<G10bRow>,
    negatives: Vec<(String, Vec<(usize, G10bAnswer)>)>,
}

fn g10b_answer(r: &mut Reader) -> (G10bAnswer, [u32; 4]) {
    let hit = (r.u8() == 1).then(|| (r.u32s(), r.u32s(), r.u32(), r.u32(), r.u32()));
    let early_out = r.u32();
    let words: [u32; 8] = r.u32s();
    let (a_cast, key_a, root_b, key_b) = (r.u8(), r.u32(), r.u32(), r.u32());
    let closest = (a_cast != 0).then_some((words, key_a, root_b, key_b));
    let events = (0..r.u32()).map(|_| (r.u32s(), r.u32(), r.u32(), r.u8() != 0)).collect();
    (G10bAnswer { hit, early_out, closest, events }, r.u32s())
}

fn g10b_table(bytes: &'static [u8], file: &str) -> G10b {
    let mut r = Reader(bytes);
    let n = r.header(b"N12S");
    let config = AgentConfig { linear_cast_early_out_distance: r.f32(), linear_cast_max_iterations: r.u32() as i32 };
    let roots = n12b_shapes(&mut r);
    let count = r.u32() as usize;
    let mut nodes = vec![G10bNode { key: NO_KEY, filter_info: 0, motion: [0.0; 16], shape: None, link: 0, guid: 0 }];
    for _ in 1..count {
        let (kind, key, filter_info) = (r.u8(), r.u32(), r.u32());
        let motion = r.u32s::<16>().map(f32::from_bits);
        let shape = (kind != 0).then(|| r.u32() as usize);
        nodes.push(G10bNode { key, filter_info, motion, shape, link: r.u8(), guid: r.u32() });
    }
    let categories: Vec<String> = (0..r.u32()).map(|_| r.name()).collect();
    let rows = (0..n)
        .map(|_| {
            let category = categories[usize::from(r.u8())].clone();
            let position = r.u32s::<3>().map(f32::from_bits);
            let rotation = r.u32s::<4>().map(f32::from_bits);
            let end = r.u32s::<3>().map(f32::from_bits);
            let (radius, mask, any_hit) = (r.f32(), r.u32(), r.u8() != 0);
            let ignore = (0..r.u32()).map(|_| r.u32()).collect();
            let (want, filters) = g10b_answer(&mut r);
            G10bRow { category, position, rotation, end, radius, mask, any_hit, ignore, want, filters }
        })
        .collect();
    let negatives = (0..r.u32())
        .map(|_| {
            let name = r.name();
            let changed = (0..r.u32()).map(|_| (r.u32() as usize, g10b_answer(&mut r).0)).collect();
            (name, changed)
        })
        .collect();
    assert!(r.0.is_empty(), "{} bytes left in {file}", r.0.len());
    G10b { config, roots, nodes, rows, negatives }
}

impl G10b {
    fn collidable(&self, n: usize) -> Collidable<'_> {
        let node = &self.nodes[n];
        let shape = node.shape.map(|s| self.roots[s].as_ref().unwrap_or_else(|| panic!("node {n}: a MOPP as a root shape")));
        Collidable { shape, key: node.key, motion: node.motion, filter_info: node.filter_info }
    }

    /// Whether a point whose cdBodyB has key `key` under node `n`'s root came from a MOPP child's triangle: the root
    /// is a list and `key` names none of its convex children. A triangle key equal to a convex child's index counts
    /// as that child's, so the count is a lower bound.
    fn is_mopp_child(&self, n: usize, key: u32) -> bool {
        match self.collidable(n).shape {
            Some(RootShape::List(l)) => !matches!(l.children.get(key as usize).map(|c| &c.shape), Some(ChildShape::Convex(_))),
            _ => false,
        }
    }

    fn owner(&self, n: usize) -> CastOwner {
        match self.nodes[n].link {
            0 => CastOwner::NoLink,
            1 => CastOwner::Link(Some(self.nodes[n].guid)),
            _ => CastOwner::Link(None),
        }
    }

    /// The port's answer to row `row` over `bp` (handle = node).
    fn cast(&self, bp: &Broadphase<usize>, row: &G10bRow) -> Result<G10bAnswer, String> {
        let sphere = Convex::Sphere(SphereShape { radius: row.radius });
        let cast = WorldShapeCast { shape: &sphere, position: row.position, rotation: row.rotation, end: row.end, layer_mask: row.mask };
        let owner = |n: usize| self.owner(n);
        let mut collector = GameCastCollector::new(&row.ignore, row.any_hit, &owner, true);
        let hit = world_shape_cast(bp, &self.config, &cast, &mut |n| Ok(self.collidable(n)), &mut collector)?;
        let bits3 = |v: [f32; 3]| v.map(f32::to_bits);
        let words = |p: &CastPoint| std::array::from_fn(|k| if k < 4 { p.position[k] } else { p.normal[k - 4] }.to_bits());
        Ok(G10bAnswer {
            hit: hit.map(|h| (bits3(h.normal), bits3(h.point), h.fraction.to_bits(), h.root as u32, h.root as u32)),
            early_out: collector.early_out.to_bits(),
            closest: collector.closest.map(|c| (words(&CastPoint { position: c.position, normal: c.normal }), c.key_a, c.root_b as u32, c.key_b)),
            events: collector.events.unwrap_or_default().iter().map(|e| (words(&e.point), e.root_b as u32, e.key_b, e.a_is_cast)).collect(),
        })
    }
}

/// The car's layer mask (`0x44D0FF`).
const G10B_CAR_MASK: u32 = 0x364D8;

/// G10b on one capture's world: on every row the port's record, its collector's earlyOut and held point and the
/// sequence of points handed to `0x412EC0` equal the exe's. Among the rows: hits under lists (the flip collector),
/// rows through a list's MOPP child (agent #13's `0x8AA780` → `0x8C82C0` → the AABB-cast VM `0x92A0C0` /
/// `0x928E00`) with points from its triangles, any-hit and ignore rows, and car-mask rows on which the exe's
/// `0x724F10` refused a node of layer 1 (terrain).
fn g10b_gate(bytes: &'static [u8], file: &str, sweep_text: &str, label: &str) {
    let t = g10b_table(bytes, file);
    let (bp, _) = sweep(sweep_text);
    assert_eq!(t.nodes.len(), bp.nodes().len(), "{file} nodes against the sweep");
    let mut bad = Vec::new();
    let (mut hits, mut events, mut listed, mut terrain_refused, mut mopp_rows, mut mopp_points) = (0usize, 0usize, 0usize, 0u32, 0usize, 0usize);
    for (i, row) in t.rows.iter().enumerate() {
        if row.mask == G10B_CAR_MASK {
            terrain_refused += row.filters[1];
        }
        match t.cast(&bp, row) {
            Ok(got) => {
                if got != row.want {
                    bad.push(format!("row {i} ({}): port {got:08X?}\n  exe  {:08X?}", row.category, row.want));
                }
                hits += usize::from(got.hit.is_some());
                events += got.events.len();
                listed += got.events.iter().filter(|e| matches!(t.collidable(e.1 as usize).shape, Some(RootShape::List(_)))).count();
                if row.filters[3] > 0 {
                    mopp_rows += 1;
                    mopp_points += got.events.iter().filter(|e| t.is_mopp_child(e.1 as usize, e.2)).count();
                }
            }
            Err(e) => bad.push(format!("row {i} ({}): {e}", row.category)),
        }
    }
    println!(
        "[{label}] {} rows: {hits} hits, {events} points ({listed} under lists); {mopp_rows} rows through 0x8AA780, {mopp_points} points from MOPP triangles; the car mask's layer-1 refusals {terrain_refused}; {} differ",
        t.rows.len(),
        bad.len()
    );
    assert!(bad.is_empty(), "{} of {} rows differ from the exe:\n{}", bad.len(), t.rows.len(), bad.iter().take(10).cloned().collect::<Vec<_>>().join("\n"));
    assert!(hits > 0 && listed > 0 && terrain_refused > 0 && mopp_rows > 0 && mopp_points > 0, "a row kind the gate needs is missing");
    assert!(t.rows.iter().any(|r| r.any_hit) && t.rows.iter().any(|r| !r.ignore.is_empty()), "no any-hit or ignore rows");
    for (name, changed) in &t.negatives {
        // A changed row is listed when any word of the generator's answer changes, the filter tap counts included,
        // which the port does not answer: only a changed record, collector or point list counts here.
        let gated: Vec<_> = changed.iter().filter(|(i, want)| *want != t.rows[*i].want).collect();
        assert!(!gated.is_empty(), "negative {name} changes no row the port answers");
        for (i, want) in gated.iter().copied() {
            let got = t.cast(&bp, &t.rows[*i]);
            assert!(got.as_ref().map_or(true, |g| g != want), "negative {name}: row {i} equals the changed exe's answer");
        }
        println!("[{label}] negative {name}: {} rows the port answers, each differs from the changed exe", gated.len());
    }
}

#[test]
fn the_world_sphere_cast_equals_the_executable_mm() {
    g10b_gate(include_bytes!("gate_data/n12_world_raycast/world_shape_cast_MM.bin"), "world_shape_cast_MM.bin", include_str!("gate_data/n12_world_raycast/sweep_MM.tsv"), "n12-world-sphere-MM");
}

#[test]
fn the_world_sphere_cast_equals_the_executable_ng() {
    g10b_gate(include_bytes!("gate_data/n12_world_raycast/world_shape_cast_NG.bin"), "world_shape_cast_NG.bin", include_str!("gate_data/n12_world_raycast/sweep_NG.tsv"), "n12-world-sphere-NG");
}
