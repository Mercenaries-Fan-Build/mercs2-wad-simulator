//! The route node math against the mid-mission capture (`20261021_chris-jacobs-mid-mission`):
//! `follower/mid_mission_follower.tsv` holds every routed agent's follower block and route nodes as the game
//! left them (generator: the AI runtime notes' `gen/follower_table.py`; agent = element + 0xC58 of the agent
//! array at PgSystem+0x10).
//!
//! - Tangent (`FUN_0057E340`): recomputing a settled node (dirty 0) from its neighbours gives its stored
//!   tangent, chord and cusp flag, bit for bit. A route's first node is skipped: the trim (`0x02910000`) cuts its
//!   prev without re-dirtying it, so its tangent is the one it got while it had a prev.
//! - Arc (`FUN_0057E5B0` + the integrator at `0x00463890`): from the stored tangents, every settled node's
//!   arc length, bit for bit.
//! - Evaluate (`FUN_0057DF70`): each agent's cursor point and tangent (`+0x30C`, `+0x300`) from its cursor
//!   node, `t` (`+0x2D0`) and tension (`+0x358`), bit for bit.

use std::collections::HashMap;

use mercs2_ai::nav::{AgentBody, Cursor, Follower, LookAheadCast, Route, RouteNode};
use mercs2_core::glam::Vec3;
use mercs2_core::random::{Lcg, LCG_ADD, LCG_MUL};

struct Agent {
    va: u32,
    kind: u8,
    dt: f32,
    body: AgentBody,
    req: u32,
    req_done: bool,
    block: Vec<u32>,
    nodes: Vec<(String, u32, Vec<u32>)>,
}

fn hexes(s: &str) -> Vec<u32> {
    s.split(' ').map(|w| u32::from_str_radix(w, 16).unwrap_or_else(|e| panic!("{w}: {e}"))).collect()
}

fn agents() -> Vec<Agent> {
    let mut out: Vec<Agent> = Vec::new();
    for l in include_str!("follower/mid_mission_follower.tsv").lines() {
        let c: Vec<&str> = l.split('\t').collect();
        match c[0] {
            "globals" => {}
            "agent" => {
                let t = hexes(c[7]);
                let bx = hexes(c[8]);
                out.push(Agent {
                    va: u32::from_str_radix(c[1], 16).unwrap(),
                    kind: u8::from_str_radix(c[3], 16).unwrap(),
                    dt: f(u32::from_str_radix(c[6], 16).unwrap()),
                    body: AgentBody {
                        pos: v3(&t[0..3]),
                        quat: [f(t[4]), f(t[5]), f(t[6]), f(t[7])],
                        box_min: v3(&bx[0..3]),
                        box_max: v3(&bx[3..6]),
                        velocity: v3(&hexes(c[9])),
                    },
                    req: u32::from_str_radix(c[10], 16).unwrap(),
                    req_done: u32::from_str_radix(c[11], 16).unwrap() != 0,
                    block: hexes(c[12]),
                    nodes: Vec::new(),
                })
            }
            "node" => {
                let a = out.last_mut().expect("a node row follows its agent row");
                assert_eq!(u32::from_str_radix(c[1], 16).unwrap(), a.va);
                a.nodes.push((c[2].to_string(), u32::from_str_radix(c[3], 16).unwrap(), hexes(c[4])));
            }
            other => panic!("row kind {other}"),
        }
    }
    out
}

fn f(w: u32) -> f32 {
    f32::from_bits(w)
}

fn v3(w: &[u32]) -> Vec3 {
    Vec3::new(f(w[0]), f(w[1]), f(w[2]))
}

fn bits(v: Vec3) -> [u32; 3] {
    [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()]
}

/// The agent's route as the capture holds it, with the VA → pool index map.
fn route(a: &Agent) -> (Route, HashMap<u32, usize>) {
    let index: HashMap<u32, usize> = a.nodes.iter().enumerate().map(|(i, n)| (n.1, i)).collect();
    let link = |va: u32| if va == 0 { None } else { index.get(&va).copied() };
    let pool = a
        .nodes
        .iter()
        .map(|(_, _, w)| RouteNode {
            next: link(w[0]),
            prev: link(w[1]),
            pos: v3(&w[2..5]),
            tangent: v3(&w[5..8]),
            clearance: f(w[8]),
            chord: f(w[9]),
            arc: f(w[10]),
            dirty: w[11],
            g: f(w[13]),
            key: w[14],
            cusp: w[17] & 0xff != 0,
        })
        .collect();
    let first = a.nodes.iter().position(|n| n.0 == "route");
    let last = a.nodes.iter().rposition(|n| n.0 == "route");
    (Route::from_pool(pool, first, last), index)
}

#[test]
fn settled_nodes_recompute_to_their_stored_tangents() {
    let mut checked = 0;
    for a in agents() {
        let (r, _) = route(&a);
        let first = r.first();
        for i in 0..a.nodes.len() {
            let (kind, va, w) = &a.nodes[i];
            if kind != "route" || w[11] != 0 || Some(i) == first {
                continue;
            }
            let mut fresh = r.clone();
            fresh.node_mut(i).dirty = 7;
            fresh.tangent(i);
            let n = fresh.node(i);
            assert_eq!(bits(n.tangent), [w[5], w[6], w[7]], "agent {:08x} node {va:08x}: tangent", a.va);
            assert_eq!(n.chord.to_bits(), w[9], "agent {:08x} node {va:08x}: chord", a.va);
            assert_eq!(n.cusp, w[17] & 0xff != 0, "agent {:08x} node {va:08x}: cusp", a.va);
            checked += 1;
        }
    }
    // Every settled non-first node of the capture's 24 routes.
    assert_eq!(checked, 40, "settled nodes checked");
}

#[test]
fn settled_nodes_hold_their_arc_lengths() {
    let mut checked = 0;
    for a in agents() {
        let (r, _) = route(&a);
        for i in 0..a.nodes.len() {
            let (kind, va, w) = &a.nodes[i];
            if kind != "route" || w[11] != 0 {
                continue;
            }
            let mut fresh = r.clone();
            fresh.arc(i);
            assert_eq!(fresh.node(i).arc.to_bits(), w[10], "agent {:08x} node {va:08x}: arc", a.va);
            checked += 1;
        }
    }
    // Every settled node of the capture's 24 routes.
    assert_eq!(checked, 64, "settled nodes checked");
}

/// The game's random state stepped back `n` states (`x = (x − 0x3C6EF35F) × 0x19660D⁻¹`).
fn step_back(mut x: u32, n: u32) -> u32 {
    let m = LCG_MUL;
    let mut inv: u32 = m;
    for _ in 0..5 {
        inv = inv.wrapping_mul(2u32.wrapping_sub(m.wrapping_mul(inv)));
    }
    assert_eq!(m.wrapping_mul(inv), 1);
    for _ in 0..n {
        x = x.wrapping_sub(LCG_ADD).wrapping_mul(inv);
    }
    x
}

/// A cast the gate never reaches: dt is 0 in the capture, so no timer or budget runs out.
struct NoCast;
impl LookAheadCast for NoCast {
    fn cast(&mut self, _: Vec3, _: Vec3, _: Vec3, _: u32) -> u32 {
        panic!("the look-ahead cast ran in a dt = 0 step");
    }
}

/// Vehicles whose drive code rewrites `+0x344` after the follower runs (`follower_spec.md`, open item 2): the
/// base the follower ran with, found by the follower read (INFERRED input; one ulp above the stored value in
/// each case).
const VEHICLE_BASE: [(u32, u32); 5] =
    [(0x2973_80C8, 0x4123_ED17), (0x2208_1438, 0x4142_586E), (0x2973_BC18, 0x4157_AD94), (0x29C0_E9A8, 0x4149_BB5C), (0x29E1_8578, 0x4289_787A)];
/// Humans whose projection took the random restart: the random state at their follower step is the captured one
/// stepped back this many states (`follower_spec.md`; found by search, INFERRED).
const RNG_BACK: [(u32, u32); 3] = [(0x218D_26A8, 756), (0x296F_9238, 774), (0x2998_7388, 800)];
/// One-node routes: `+0x300..+0x308`, `+0x320` and `+0x324` hold uninitialised stack in the exe.
const ONE_NODE: [u32; 2] = [0x29D7_6808, 0x2960_9C88];

#[test]
fn the_follower_reproduces_every_routed_agent() {
    let rows = include_str!("follower/mid_mission_follower.tsv");
    let globals: Vec<&str> = rows.lines().next().expect("a globals row").split('\t').collect();
    assert_eq!(globals[0], "globals");
    let seed = u32::from_str_radix(globals[1].strip_prefix("rng ").expect("rng column"), 16).unwrap();
    let max_step = f(u32::from_str_radix(globals[2].strip_prefix("maxstep ").expect("maxstep column"), 16).unwrap());
    let mut ran = 0;
    for a in agents() {
        let (mut r, index) = route(&a);
        if a.req != 0 && !a.req_done {
            continue;
        }
        let b = &a.block;
        let node = |va: u32| if va == 0 { None } else { Some(*index.get(&va).unwrap_or_else(|| panic!("agent {:08x}: node {va:08x} is not in the table", a.va))) };
        let base = VEHICLE_BASE.iter().find(|v| v.0 == a.va).map_or(b[32], |v| v.1);
        let mut fl = follower_from(b, base, &node);
        let back = RNG_BACK.iter().find(|v| v.0 == a.va).map_or(0, |v| v.1);
        let mut rng = Lcg::new(step_back(seed, back));
        fl.step(&mut r, &a.body, a.kind == 0, a.dt, max_step, &mut rng, &mut NoCast);
        let va_of = |n: Option<usize>| n.map_or(0, |i| a.nodes[i].1);
        assert_block(&fl, b, &va_of, ONE_NODE.contains(&a.va), &format!("agent {:08x}", a.va));
        ran += 1;
    }
    assert_eq!(ran, 24, "routed agents whose follower runs");
}

fn follower_from(b: &[u32], base: u32, node: &dyn Fn(u32) -> Option<usize>) -> Follower {
    Follower {
        cursor: Cursor { node: node(b[2]), t: f(b[3]) },
        ahead: Cursor { node: node(b[4]), t: f(b[5]) },
        target: v3(&b[6..9]),
        ahead_tangent: v3(&b[9..12]),
        next_pos: v3(&b[12..15]),
        cursor_tangent: v3(&b[15..18]),
        cursor_point: v3(&b[18..21]),
        lateral: f(b[21]),
        distance: f(b[22]),
        tangent_dot: f(b[23]),
        target_dot: f(b[24]),
        reject_time: f(b[25]),
        cast_distance: f(b[26]),
        cast_timer: f(b[27]),
        repair_timer: f(b[28]),
        blocked: b[29],
        ignore: b[30],
        goal_entity: b[31],
        base: f(base),
        offset: f(b[36]),
        tension: f(b[37]),
        width: f(b[38]),
        flags: (b[39] & 0xff) as u8,
    }
}

/// Every follower field the step writes against the block the exe left; `one_node` masks `+0x300`, `+0x320` and
/// `+0x324`, which hold uninitialised stack on a one-node route.
fn assert_block(fl: &Follower, b: &[u32], va_of: &dyn Fn(Option<usize>) -> u32, one_node: bool, who: &str) {
    let at = |what: &str| format!("{who}: {what}");
    assert_eq!(va_of(fl.cursor.node), b[2], "{}", at("+0x2CC"));
    assert_eq!(fl.cursor.t.to_bits(), b[3], "{}", at("+0x2D0"));
    assert_eq!(va_of(fl.ahead.node), b[4], "{}", at("+0x2D4"));
    assert_eq!(fl.ahead.t.to_bits(), b[5], "{}", at("+0x2D8"));
    assert_eq!(bits(fl.target), [b[6], b[7], b[8]], "{}", at("+0x2DC"));
    assert_eq!(bits(fl.ahead_tangent), [b[9], b[10], b[11]], "{}", at("+0x2E8"));
    assert_eq!(bits(fl.next_pos), [b[12], b[13], b[14]], "{}", at("+0x2F4"));
    if !one_node {
        assert_eq!(bits(fl.cursor_tangent), [b[15], b[16], b[17]], "{}", at("+0x300"));
        assert_eq!(fl.tangent_dot.to_bits(), b[23], "{}", at("+0x320"));
        assert_eq!(fl.target_dot.to_bits(), b[24], "{}", at("+0x324"));
    }
    assert_eq!(bits(fl.cursor_point), [b[18], b[19], b[20]], "{}", at("+0x30C"));
    assert_eq!(fl.lateral.to_bits(), b[21], "{}", at("+0x318"));
    assert_eq!(fl.distance.to_bits(), b[22], "{}", at("+0x31C"));
    assert_eq!(fl.reject_time.to_bits(), b[25], "{}", at("+0x328"));
    assert_eq!(fl.cast_distance.to_bits(), b[26], "{}", at("+0x32C"));
    assert_eq!(fl.cast_timer.to_bits(), b[27], "{}", at("+0x330"));
    assert_eq!(fl.repair_timer.to_bits(), b[28], "{}", at("+0x334"));
    assert_eq!(fl.blocked, b[29], "{}", at("+0x338"));
    assert_eq!(fl.flags as u32, b[39] & 0xff, "{}", at("+0x360"));
}

/// Records every look-ahead cast and answers with the hit the table supplied.
struct RecordCast {
    hit: u32,
    calls: Vec<[u32; 10]>,
}
impl LookAheadCast for RecordCast {
    fn cast(&mut self, from: Vec3, to: Vec3, box_size: Vec3, ignore: u32) -> u32 {
        let [a, b, c] = bits(from);
        let [d, e, g] = bits(to);
        let [h, i, j] = bits(box_size);
        self.calls.push([a, b, c, d, e, g, h, i, j, ignore]);
        self.hit
    }
}

/// `follower/dt_cases.tsv`: the PC bytes of `FUN_00579D40` run in the emulator on the capture with dt > 0, forced
/// cast timers, a moved body and the guard flags (generator `gen/follower_dt_table.py`); the cast `FUN_0057B580`
/// is a recorder that returns the row's hit. Block, route nodes, the casts made and the random state after must
/// match the port bit for bit.
#[test]
fn timed_steps_match_the_exe_bytes() {
    let by_va: HashMap<u32, Agent> = agents().into_iter().map(|a| (a.va, a)).collect();
    let mut cases = 0;
    let mut casts = 0;
    for l in include_str!("follower/dt_cases.tsv").lines() {
        if l.starts_with('#') {
            continue;
        }
        let c: Vec<&str> = l.split('\t').collect();
        assert_eq!(c[0], "case");
        let a = &by_va[&u32::from_str_radix(c[2], 16).unwrap()];
        let who = format!("{} agent {:08x}", c[1], a.va);
        let hit = u32::from_str_radix(c[4], 16).unwrap();
        let seed = u32::from_str_radix(c[5], 16).unwrap();
        let dt = f(u32::from_str_radix(c[6], 16).unwrap());
        let body = hexes(c[7]);
        let before = hexes(c[8]);
        let after = hexes(c[9]);
        let body = AgentBody {
            pos: v3(&body[0..3]),
            quat: [f(body[4]), f(body[5]), f(body[6]), f(body[7])],
            box_min: v3(&body[8..11]),
            box_max: v3(&body[11..14]),
            velocity: v3(&body[14..17]),
        };
        let (mut r, index) = route(a);
        let node = |va: u32| if va == 0 { None } else { Some(index[&va]) };
        let mut fl = follower_from(&before, before[32], &node);
        let mut rng = Lcg::new(seed);
        let mut rec = RecordCast { hit, calls: Vec::new() };
        assert_eq!(a.kind, 0, "{who}: the cases are human agents");
        // `DAT_0198D9D4` is 0 in the capture the emulator ran on.
        fl.step(&mut r, &body, true, dt, 0.0, &mut rng, &mut rec);
        let va_of = |n: Option<usize>| n.map_or(0, |i| a.nodes[i].1);
        // A cursor on the route's last node leaves `+0x300`, `+0x320`, `+0x324` to uninitialised stack.
        let at_last = fl.cursor.node.is_some_and(|n| r.node(n).next.is_none());
        assert_block(&fl, &after, &va_of, ONE_NODE.contains(&a.va) || at_last, &who);
        assert_eq!(rng.state, u32::from_str_radix(c[12], 16).unwrap(), "{who}: random state");
        let expected: Vec<[u32; 10]> = c[11].split(';').filter(|s| !s.is_empty()).map(|s| hexes(s).try_into().unwrap()).collect();
        assert_eq!(rec.calls, expected, "{who}: casts");
        casts += rec.calls.len();
        // The route's nodes: links, tangent, chord, arc, dirty bits and cusp flag. A node the trim released
        // goes back to the exe's pool and its fields are the pool's; the port drops it.
        let mut on_route = Vec::new();
        let mut walk = r.first();
        while let Some(i) = walk {
            on_route.push(i);
            walk = r.node(i).next;
        }
        for (i, (_, va, _)) in a.nodes.iter().enumerate() {
            if !on_route.contains(&i) {
                continue;
            }
            let w = hexes(c[10].split(';').nth(i).unwrap_or_else(|| panic!("{who}: node row {i}")));
            let n = r.node(i);
            assert_eq!(va_of(n.next), w[0], "{who}: node {va:08x} +0x00");
            assert_eq!(va_of(n.prev), w[1], "{who}: node {va:08x} +0x04");
            assert_eq!(bits(n.tangent), [w[5], w[6], w[7]], "{who}: node {va:08x} +0x14");
            assert_eq!(n.chord.to_bits(), w[9], "{who}: node {va:08x} +0x24");
            assert_eq!(n.arc.to_bits(), w[10], "{who}: node {va:08x} +0x28");
            assert_eq!(n.dirty, w[11], "{who}: node {va:08x} +0x2C");
            assert_eq!(n.cusp, w[17] & 0xff != 0, "{who}: node {va:08x} +0x44");
        }
        cases += 1;
    }
    assert_eq!(cases, 36, "cases");
    assert_eq!(casts, 18, "look-ahead casts the exe made");
}

#[test]
fn the_cursor_point_and_tangent_evaluate_bit_for_bit() {
    let mut checked = 0;
    for a in agents() {
        let (r, index) = route(&a);
        let cursor = a.block[2];
        let Some(&c) = index.get(&cursor) else { continue };
        if r.node(c).next.is_none() {
            continue;
        }
        let (p, t) = r.evaluate(c, f(a.block[3]), f(a.block[37]));
        assert_eq!(bits(p), [a.block[18], a.block[19], a.block[20]], "agent {:08x}: +0x30C", a.va);
        assert_eq!(bits(t.expect("a node with a next has a tangent")), [a.block[15], a.block[16], a.block[17]], "agent {:08x}: +0x300", a.va);
        checked += 1;
    }
    // Every cursor node of the 24 routes that has a next (2 routes are one node long).
    assert_eq!(checked, 22, "cursors checked");
}
