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
//! `+0xDC` term dropped (236 rows fail), the stop made `hf <= t` (162 rows fail). Ties between the
//! axes' next crossings going to the lower axis instead of the higher fail no row (no row ties).

use super::broadphase::{ctor_ray_bias, Broadphase, Endpoint};

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("hex {s:?}: {e}"))
}

fn sweep(text: &str) -> (Broadphase<usize>, u32) {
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
    (Broadphase::<usize>::from_captured(off, offh, scale, f32::from_bits(dc), &nodes, axes), dc)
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
