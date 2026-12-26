//! The reactor's lifecycle, frame and dodge pass against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same
//! inputs to the port's item, and compares what the exe captured, and the calls it made, bit for bit.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The first block the harness's bump allocator hands out.
    pub const HEAP: u32 = 0x0C00_0000;

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// Every case, each of which returned.
    pub fn all_returned(v: &Vectors) -> &[Case] {
        assert!(!v.cases.is_empty() && v.cases.iter().all(|c| c.end == End::Returned), "a case did not return");
        &v.cases
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// The addresses the harness gives the pool buffers (`inout` and `heap` arguments, in declaration order): the first at
    /// `0x0E000100`, each next one `size + 0x100` on, rounded up to 16 (`run_case` in `fn_vectors.rs`).
    pub fn pool(sizes: &[usize]) -> Vec<u32> {
        let mut next = 0x0E00_0100u32;
        sizes
            .iter()
            .map(|s| {
                let at = next;
                next = (next + *s as u32 + 0x100 + 0xF) & !0xF;
                at
            })
            .collect()
    }
}

use mercs2_ai::behaviours::Bystander;
use mercs2_ai::mind::Command;
use mercs2_ai::post::Message;
use mercs2_ai::reactor::{
    crowd_event, fake_dead_health, forward, position_or_zero, run_actor, Actor, Behaviour, BehaviourCalls, Behaviours, CrowdEvent, CrowdRecord,
    velocity_or_zero, HitRows, Post, Reactor, ReactorQueues, ReactorWorld, Records,
};
use mercs2_core::random::Lcg;
use mercs2_formats::hash::pandemic_hash_m2;
use support::{all_returned, float, load, pool, word, HEAP};

/// The three floats at `off` of a buffer.
fn vec3(b: &[u8], off: usize) -> [f32; 3] {
    [float(b, off), float(b, off + 4), float(b, off + 8)]
}

fn bits(v: [f32; 3]) -> [u32; 3] {
    v.map(f32::to_bits)
}

/// The positions of the guids 1..=4 in the position world of `0059b3f0.yaml`: the 0x20-byte records of `recs` (x, y, z at
/// `+0`, `+4`, `+8` of record `guid`); any other guid is not in the exe's map, so `0x665AF0` answers false.
fn world_positions(recs: &[u8]) -> impl Fn(u32) -> Option<[f32; 3]> + '_ {
    move |guid| (1..=4).contains(&guid).then(|| vec3(recs, 0x20 * guid as usize))
}

/// `0x593CA0`: `position_or_zero` answers what the exe writes to its out vector.
#[test]
fn fn_00593ca0_position_or_zero() {
    let v = load(include_str!("fn_vectors/00593ca0.vec"), "0x00593ca0");
    let (mut found, mut not) = (0, 0);
    for c in all_returned(&v) {
        let guid = word(&c.inputs[1], 0);
        let positions = world_positions(&c.inputs[9]);
        assert_eq!(bits(position_or_zero(guid, &positions)), bits(vec3(&c.outputs[0], 0)), "case {}", c.index);
        if (1..=4).contains(&guid) {
            found += 1;
        } else {
            not += 1;
        }
    }
    assert!(found > 0 && not > 0);
}

/// `0x593CF0`: `forward` of the rotation the transform holds, or `(1, 0, 0)` without one.
#[test]
fn fn_00593cf0_forward() {
    let v = load(include_str!("fn_vectors/00593cf0.vec"), "0x00593cf0");
    let (mut found, mut not) = (0, 0);
    for c in all_returned(&v) {
        let guid = word(&c.inputs[1], 0);
        let recs = &c.inputs[9];
        let rotation = (1..=4).contains(&guid).then(|| {
            let o = 0x20 * guid as usize + 0x10;
            [float(recs, o), float(recs, o + 4), float(recs, o + 8), float(recs, o + 12)]
        });
        let port = forward(rotation);
        let exe = vec3(&c.outputs[0], 0);
        for i in 0..3 {
            assert!(same_nan(exe[i], port[i]), "axis {i} of case {}: exe {:08X} port {:08X}", c.index, exe[i].to_bits(), port[i].to_bits());
        }
        if rotation.is_some() {
            found += 1;
        } else {
            not += 1;
        }
    }
    assert!(found > 0 && not > 0);
}

/// Equal bits, or the pair an invalid operation gives: `0xFFC00000` from the x86 exe, `0x7FC00000` from the same Rust on
/// arm64, which is what the tests run on.
fn same_nan(exe: f32, port: f32) -> bool {
    exe.to_bits() == port.to_bits() || (exe.to_bits() == 0xFFC0_0000 && port.to_bits() == 0x7FC0_0000)
}

/// The "Flee" node and its three children of the specs `00597c00.yaml` and `00597ba0.yaml`, from the four node buffers.
fn flee_tree(nodes: [&[u8]; 4], guid: u32) -> Actor {
    let names = ["Flee", "Cower", "RunInPanic", "RunInDir"];
    let all = names
        .iter()
        .zip(nodes)
        .enumerate()
        .map(|(i, (name, b))| Behaviour {
            name: pandemic_hash_m2(name),
            parent: (i > 0).then_some(0),
            at_70: word(b, 0x70),
            at_74: word(b, 0x74),
            at_78: word(b, 0x78),
            at_7c: word(b, 0x7C),
            at_84: word(b, 0x84),
            ..Behaviour::default()
        })
        .collect();
    Actor { guid, behaviours: Behaviours { all, ..Behaviours::default() }, ..Actor::default() }
}

/// The four nodes, whole: each word of the exe's captured node is the port's where the port holds that word, and what
/// the node held before the call everywhere else.
fn assert_tree(actor: &Actor, before: [&[u8]; 4], exe: &[Vec<u8>], case: u32) {
    assert_eq!((actor.behaviours.all.len(), exe.len()), (4, 4), "case {case}");
    for (i, (x, b)) in actor.behaviours.all.iter().zip(exe).enumerate() {
        assert_eq!(b.len(), before[i].len(), "node {i}, case {case}");
        for off in (0..b.len()).step_by(4) {
            let port = match off {
                0x70 => x.at_70,
                0x74 => x.at_74,
                0x78 => x.at_78,
                0x7C => x.at_7c,
                0x84 => x.at_84,
                _ => word(before[i], off),
            };
            let want = word(b, off);
            assert!(same_nan(f32::from_bits(want), f32::from_bits(port)), "word +0x{off:X} of node {i}, case {case}: exe {want:08X} port {port:08X}");
        }
    }
}

/// `0x597C00`: `Actor::flee_from` writes the same words into the four nodes.
#[test]
fn fn_00597c00_flee_from() {
    let v = load(include_str!("fn_vectors/00597c00.vec"), "0x00597c00");
    let (mut moved, mut still, mut turned) = (0, 0, 0);
    for c in all_returned(&v) {
        let before: [&[u8]; 4] = [&c.inputs[3], &c.inputs[4], &c.inputs[5], &c.inputs[6]];
        let mut actor = flee_tree(before, 1);
        let velocity = vec3(&c.inputs[0], 0);
        let positions = world_positions(&c.inputs[16]);
        actor.flee_from(0, velocity, vec3(&c.inputs[2], 0), float(&c.inputs[7], 0), &positions);
        assert_tree(&actor, before, &c.outputs, c.index);
        let x = f32::from_bits(actor.behaviours.all[3].at_74);
        let z = f32::from_bits(actor.behaviours.all[3].at_7c);
        if x == 0.0 && z == 0.0 {
            still += 1;
        } else {
            moved += 1;
            // The direction is turned over when it would point at the threat.
            turned += (x * velocity[2] > 0.0) as usize;
        }
    }
    assert!(moved > 0 && still > 0 && turned > 0 && turned < moved, "moved {moved} still {still} turned {turned}");
}

/// `0x597BA0`: `Actor::flee_start` writes the same words into the four nodes.
#[test]
fn fn_00597ba0_flee_start() {
    let v = load(include_str!("fn_vectors/00597ba0.vec"), "0x00597ba0");
    for c in all_returned(&v) {
        let before: [&[u8]; 4] = [&c.inputs[1], &c.inputs[2], &c.inputs[3], &c.inputs[4]];
        let mut actor = flee_tree(before, 0);
        actor.flee_start(0, float(&c.inputs[5], 0));
        assert_tree(&actor, before, &c.outputs, c.index);
    }
}

/// `0x593DD0`: `velocity_or_zero` answers what the exe writes: the object's velocity, or zeros for a row without one.
#[test]
fn fn_00593dd0_velocity_or_zero() {
    let v = load(include_str!("fn_vectors/00593dd0.vec"), "0x00593dd0");
    let (mut moving, mut none) = (0, 0);
    for c in all_returned(&v) {
        let object = word(&c.inputs[1], 0) != 0;
        let asked = std::cell::RefCell::new(Vec::new());
        let velocities = |g: u32| {
            asked.borrow_mut().push(g);
            object.then(|| vec3(&c.inputs[4], 0))
        };
        let port = velocity_or_zero(word(&c.inputs[0], 0), &velocities);
        let looked: Vec<u32> = v.calls(c.index as usize, 1).expect("calls decode").iter().filter(|call| call.stub == "lookup").map(|call| call.args[0].word).collect();
        assert_eq!(asked.into_inner(), looked, "pool lookups of case {}", c.index);
        assert_eq!(bits(port), bits(vec3(&c.outputs[0], 0)), "case {}", c.index);
        if object {
            moving += 1;
        } else {
            none += 1;
        }
    }
    assert!(moving > 0 && none > 0, "moving {moving} none {none}");
}

/// `0x59B580`: `Reactor::dodge_targets` moves the same people, with the same node, threat and velocity, in the same order,
/// and sets the same timer. The velocity lookups are answered in the order the exe made them (`va`, then `vb`).
#[test]
fn fn_0059b580_dodge_targets() {
    let v = load(include_str!("fn_vectors/0059b580.vec"), "0x0059b580");
    // row, obj, vt, va, vb, f0, f1
    let at = pool(&[0x10, 0x10, 0x60, 0x10, 0x10, 0x80, 0x80]);
    let nodes = [at[5], at[6]];
    let (mut moved, mut stayed, mut slow) = (0, 0, 0);
    for c in all_returned(&v) {
        let calls = v.calls(c.index as usize, 1).expect("calls decode");
        let players = [word(&c.inputs[8], 0), word(&c.inputs[8], 4)];
        let linked = word(&c.inputs[10], 0) != 0;
        let owners = [word(&c.inputs[13], 0), word(&c.inputs[13], 4)];
        let link_owner = |guid: u32| (linked && (1..=2).contains(&guid)).then(|| owners[guid as usize - 1]);
        let looked_up: Vec<u32> = calls.iter().filter(|c| c.stub == "lookup").map(|c| c.args[0].word).collect();
        let velocities = |guid: u32| {
            let n = looked_up.iter().position(|&g| g == guid)?;
            assert!(n < 2, "case {}: more lookups than players", c.index);
            Some(vec3(&c.inputs[3 + n], 0))
        };
        let count = word(&c.inputs[15], 0);
        assert!(count <= 2, "case {}: {count} actors", c.index);
        let actors = (0..count as usize)
            .map(|i| {
                let miss = word(&c.inputs[17 + 2 * i], 0x8C);
                let missing = (miss != 0).then_some(0);
                let behaviours = Behaviours { keys: vec![0; 8], values: vec![None; 8], missing, all: vec![Behaviour::default()] };
                Actor { guid: word(&c.inputs[18 + 2 * i], 0x70), behaviours, ..Actor::default() }
            })
            .collect();
        let mut r = Reactor { actors, dodge_timer: float(&c.inputs[7], 0), ..Reactor::default() };
        let positions = world_positions(&c.inputs[28]);
        let port: Vec<_> = r
            .dodge_targets(players, &link_owner, &velocities, &positions)
            .iter()
            .map(|d| (nodes[d.actor], bits(d.threat), bits(d.velocity)))
            .collect();
        let exe: Vec<_> = calls
            .iter()
            .filter(|c| c.stub == "flee")
            .map(|c| (c.args[0].word, bits(vec3(&c.args[1].bytes, 0)), bits(vec3(&c.args[2].bytes, 0))))
            .collect();
        assert_eq!(port, exe, "calls of case {}", c.index);
        assert_eq!(r.dodge_timer.to_bits(), word(&c.outputs[0], 0), "timer of case {}", c.index);
        if !exe.is_empty() {
            moved += 1;
        } else if looked_up.is_empty() {
            stayed += 1;
        } else {
            slow += 1;
        }
    }
    assert!(moved > 0 && stayed > 0 && slow > 0, "moved {moved} stayed {stayed} slow {slow}");
}

/// The bytes each node of an actor is allocated with, in the order of `reactor::CLASSES` (the pushes of `0x59AA10` and
/// the constructors under it).
const NODE_SIZES: [usize; 18] = [0x98, 0x74, 0x7C, 0x84, 0x74, 0x88, 0x80, 0x8C, 0x70, 0x74, 0x78, 0x70, 0x70, 0x90, 0x74, 0x4E0, 0x80, 0x74];

/// The nodes of the tree at `root` in the captured memory, each node before its children and they before its next
/// sibling, as `(address, bytes)`.
fn tree<'a>(root: u32, node: &dyn Fn(u32) -> &'a [u8]) -> Vec<(u32, &'a [u8])> {
    let mut out = Vec::new();
    let mut todo = vec![root];
    while let Some(at) = todo.pop() {
        assert!(out.len() < NODE_SIZES.len(), "more nodes than an actor has");
        let b = node(at);
        out.push((at, b));
        // The next sibling waits below the first child, so the child is taken first. The root has no sibling.
        for next in [word(b, 0x60), word(b, 0x64)] {
            if next != 0 {
                todo.push(next);
            }
        }
    }
    out
}

/// Compares the port's nodes with the exe's, node by node: links, name, vtable, clock, flags, periods, accumulators and
/// every word of its own the port holds.
fn assert_nodes(actor: &Actor, nodes: &[(u32, &[u8])], case: u32) {
    assert_eq!(nodes.len(), actor.behaviours.all.len(), "nodes of case {case}");
    for (i, ((_, b), x)) in nodes.iter().zip(&actor.behaviours.all).enumerate() {
        let class = x.class.expect("a node of a class");
        let name: Vec<u8> = b[4..0x24].iter().copied().take_while(|&c| c != 0).collect();
        assert_eq!(name, class.name.as_bytes(), "name of node {i}, case {case}");
        assert_eq!(word(b, 0x24), x.name, "name hash of node {i}, case {case}");
        assert_eq!(word(b, 0), class.vtable, "vtable of node {i}, case {case}");
        let parent = x.parent.map_or(0, |p| nodes[p].0);
        assert_eq!(word(b, 0x5C), parent, "parent of node {i}, case {case}");
        assert_eq!(word(b, 0x28), x.since.to_bits(), "clock of node {i}, case {case}");
        assert_eq!(word(b, 0x2C), x.flags, "flags of node {i}, case {case}");
        for k in 0..4 {
            assert_eq!(word(b, 0x30 + 4 * k), class.periods[k].to_bits(), "period {k} of node {i}, case {case}");
            assert_eq!(word(b, 0x44 + 4 * k), class.periods[k].to_bits(), "score period {k} of node {i}, case {case}");
        }
        assert_eq!(word(b, 0x40), x.phase.to_bits(), "phase of node {i}, case {case}");
        assert_eq!(word(b, 0x54), x.score_time.to_bits(), "score time of node {i}, case {case}");
        if i > 0 {
            for (off, port) in [(0x70, x.at_70), (0x74, x.at_74), (0x78, x.at_78), (0x7C, x.at_7c), (0x84, x.at_84)] {
                if off + 4 <= NODE_SIZES[i] {
                    assert_eq!(word(b, off), port, "word +0x{off:X} of node {i}, case {case}");
                }
            }
        }
    }
}

/// `0x59AA10`: `Actor::new` builds the same eighteen nodes, with the same words, and leaves the game's generator where
/// the exe leaves it.
#[test]
fn fn_0059aa10_new_actor() {
    let v = load(include_str!("fn_vectors/0059aa10.vec"), "0x0059aa10");
    let actor_at = pool(&[0x98])[0];
    for c in all_returned(&v) {
        let guid = word(&c.inputs[0], 0);
        let mut rng = Lcg::new(word(&c.inputs[3], 0));
        let actor = Actor::new(guid, float(&c.inputs[2], 0), &mut rng);
        assert_eq!(word(&c.outputs[0], 0), actor_at, "eax of case {}", c.index);
        assert_eq!(rng.state, word(&c.outputs[2], 0), "generator of case {}", c.index);
        let (own, heap) = (&c.outputs[1], &c.outputs[3]);
        let node = |at: u32| -> &[u8] { if at == actor_at { own } else { &heap[(at - HEAP) as usize..] } };
        let nodes = tree(actor_at, &node);
        assert_nodes(&actor, &nodes, c.index);
        assert_eq!(word(own, 0x68), 0, "no table yet, case {}", c.index);
        assert_eq!((word(own, 0x70), word(own, 0x74)), (actor.guid, actor.lod), "guid and detail of case {}", c.index);
        assert_eq!((own[0x78], own[0x79] != 0), (actor.near_view, actor.set_up), "bytes +0x78, +0x79 of case {}", c.index);
    }
}

/// The calls `run_actor` makes, as `(call, node, dt bits)`; the table build is `("table", 0, 0)`.
#[derive(Default)]
struct Recorded(Vec<(&'static str, usize, u32)>);

impl Recorded {
    fn note(&mut self, actor: &Actor, call: (&'static str, usize, u32)) {
        if self.0.is_empty() && !actor.behaviours.keys.is_empty() {
            self.0.push(("table", 0, 0));
        }
        self.0.push(call);
    }
}

impl BehaviourCalls for Recorded {
    fn set_up(&mut self, actor: &mut Actor, node: usize) {
        self.note(actor, ("setup", node, 0));
    }
    fn select(&mut self, actor: &mut Actor, node: usize, dt: f32) {
        self.note(actor, ("select", node, dt.to_bits()));
    }
    fn update(&mut self, actor: &mut Actor, node: usize, dt: f32) {
        self.note(actor, ("update", node, dt.to_bits()));
    }
}

/// `0x593F50`: `run_actor` makes the exe's calls in the exe's order: the table when there is none, each node's setup
/// once, then the actor's `+0xC` and `+0x10`.
#[test]
fn fn_00593f50_run_actor() {
    let v = load(include_str!("fn_vectors/00593f50.vec"), "0x00593f50");
    // actor, vt, c1, c1a, c2: the nodes in the order each is visited are actor, c1, c1a, c2.
    let at = pool(&[0x98, 0x40, 0x70, 0x70, 0x70]);
    let nodes = [at[0], at[2], at[3], at[4]];
    let index = |address: u32| nodes.iter().position(|&n| n == address).expect("a node's address");
    let (mut built, mut again) = (0, 0);
    for c in all_returned(&v) {
        let own = &c.inputs[0];
        let (has_table, done) = (word(own, 0x68) != 0, own[0x79] != 0);
        let parents = [None, Some(0), Some(1), Some(0)];
        let all = parents.iter().map(|&parent| Behaviour { parent, ..Behaviour::default() }).collect();
        let keys = if has_table || done { vec![0; 8] } else { Vec::new() };
        let mut actor = Actor { behaviours: Behaviours { keys, all, ..Behaviours::default() }, set_up: done, ..Actor::default() };
        let mut port = Recorded::default();
        // With a table already there the port's recorder must not report a build.
        if has_table || done {
            port.0.push(("", 0, 0));
        }
        run_actor(&mut actor, float(&c.inputs[1], 0), &mut port);
        let port: Vec<_> = port.0.into_iter().filter(|c| !c.0.is_empty()).collect();
        let exe: Vec<_> = v
            .calls(c.index as usize, 1)
            .expect("calls decode")
            .iter()
            .map(|call| {
                let name = ["table", "setup", "select", "update"].into_iter().find(|n| *n == call.stub).expect("a known stub");
                let dt = if call.args.len() > 1 { call.args[1].word } else { 0 };
                (name, index(call.args[0].word), dt)
            })
            .collect();
        assert_eq!(port, exe, "calls of case {}", c.index);
        assert_eq!(c.outputs[0][0x79] != 0, actor.set_up, "byte +0x79 of case {}", c.index);
        if done {
            again += 1;
        } else if !has_table {
            built += 1;
        }
    }
    assert!(built > 0 && again > 0, "built {built} again {again}");
}

/// What the exe's stubbed `+0xC` / `+0x10` record, and "FakeDead"'s setup as the port does it.
struct Entering {
    health: f32,
    calls: Vec<(&'static str, usize, u32)>,
}

impl BehaviourCalls for Entering {
    fn set_up(&mut self, actor: &mut Actor, node: usize) {
        let b = &mut actor.behaviours.all[node];
        if b.class.is_some_and(|c| c.name == "FakeDead") {
            b.at_70 = fake_dead_health(Some(self.health)).to_bits();
        }
    }
    fn select(&mut self, _: &mut Actor, node: usize, dt: f32) {
        self.calls.push(("select", node, dt.to_bits()));
    }
    fn update(&mut self, _: &mut Actor, node: usize, dt: f32) {
        self.calls.push(("update", node, dt.to_bits()));
    }
}

/// `0x59AC20`: `Reactor::enter` refuses the same guids, builds the same nodes and table, runs them once, starts the flee
/// of a waiting guid, frees its word and counts the actor.
#[test]
fn fn_0059ac20_enter() {
    let v = load(include_str!("fn_vectors/0059ac20.vec"), "0x0059ac20");
    let other_at = pool(&[0x10, 0x98])[1];
    let (mut made, mut waiting, mut refused, mut full) = (0, 0, 0, 0);
    for c in all_returned(&v) {
        let guid = word(&c.inputs[0], 0);
        let count = word(&c.inputs[1], 0) as usize;
        assert!(count <= 512, "case {}: {count} actors", c.index);
        let mut r = Reactor {
            actors: (0..count).map(|_| Actor { guid: word(&c.inputs[7], 0x70), ..Actor::default() }).collect(),
            clock: float(&c.inputs[4], 0),
            ..Reactor::default()
        };
        for (i, slot) in r.pending.iter_mut().enumerate() {
            *slot = word(&c.inputs[3], 4 * i);
        }
        let had = r.pending.contains(&guid);
        let mut rng = Lcg::new(word(&c.inputs[5], 0));
        let mut calls = Entering { health: float(&c.inputs[6], 4), calls: Vec::new() };
        r.enter(guid, &mut rng, |r, who, _| run_actor(&mut r.actors[who], 0.0, &mut calls));

        assert_eq!(r.actors.len() as u32, word(&c.outputs[0], 0), "count of case {}", c.index);
        assert_eq!(rng.state, word(&c.outputs[3], 0), "generator of case {}", c.index);
        for (i, slot) in r.pending.iter().enumerate() {
            assert_eq!(*slot, word(&c.outputs[2], 4 * i), "pending {i} of case {}", c.index);
        }
        let exe_calls: Vec<_> = v
            .calls(c.index as usize, 5)
            .expect("calls decode")
            .iter()
            .filter(|call| call.stub == "select" || call.stub == "update")
            .map(|call| (if call.stub == "select" { "select" } else { "update" }, 0usize, call.args[1].word))
            .collect();
        assert_eq!(calls.calls, exe_calls, "calls of case {}", c.index);

        if r.actors.len() == count {
            for i in 0..count.min(4) {
                assert_eq!(word(&c.outputs[1], 4 * i), other_at, "table {i} of case {}", c.index);
            }
            if count == 512 {
                full += 1;
            } else {
                refused += 1;
            }
            continue;
        }
        made += 1;
        waiting += had as usize;
        let actor = &r.actors[count];
        assert_eq!(word(&c.outputs[1], 4 * count), HEAP, "the new actor's word of case {}", c.index);
        let heap = &c.outputs[4];
        let node = |at: u32| -> &[u8] { &heap[(at - HEAP) as usize..] };
        let nodes = tree(HEAP, &node);
        assert_nodes(actor, &nodes, c.index);
        let own = node(HEAP);
        assert_eq!(own[0x79] != 0, actor.set_up, "byte +0x79 of case {}", c.index);
        assert_eq!(word(own, 0x8C), 0, "a miss answers null, case {}", c.index);
        let slots = word(own, 0x7C) as usize;
        assert_eq!(slots, actor.behaviours.keys.len(), "table slots of case {}", c.index);
        let (values, keys) = (node(word(own, 0x84)), node(word(own, 0x88)));
        for s in 0..slots {
            assert_eq!(word(keys, 4 * s), actor.behaviours.keys[s], "key {s} of case {}", c.index);
            if actor.behaviours.keys[s] != 0 {
                let want = actor.behaviours.values[s].map_or(0, |i| nodes[i].0);
                assert_eq!(word(values, 4 * s), want, "value {s} of case {}", c.index);
            }
        }
    }
    assert!(made > 0 && waiting > 0 && refused > 0 && full > 0, "made {made} waiting {waiting} refused {refused} full {full}");
}

/// `0x59AD20`: `Reactor::leave` leaves both tables in the exe's order and answers the message the exe sends.
#[test]
fn fn_0059ad20_leave() {
    let v = load(include_str!("fn_vectors/0059ad20.vec"), "0x0059ad20");
    // a0, a1, a2, vt, row, obj, ovt, part_of
    let at = pool(&[0x98, 0x98, 0x98, 0x10, 0x10, 0x20, 0x100, 0x70]);
    let (mut left, mut stayed, mut second) = (0, 0, 0);
    for c in all_returned(&v) {
        let guid = word(&c.inputs[0], 0);
        let count = word(&c.inputs[1], 0) as usize;
        let count2 = word(&c.inputs[3], 0) as usize;
        assert!(count <= 3 && count2 <= 4, "case {}: tables of {count} and {count2}", c.index);
        let mut r = Reactor {
            actors: (0..count).map(|i| Actor { guid: word(&c.inputs[5 + i], 0x70), ..Actor::default() }).collect(),
            others: (0..count2).map(|i| word(&c.inputs[4], 4 * i)).collect(),
            ..Reactor::default()
        };
        let object = (word(&c.inputs[10], 0x10), word(&c.inputs[12], 0x60));
        let asked = std::cell::RefCell::new(Vec::new());
        let message = r.leave(guid, &|g| {
            asked.borrow_mut().push(g);
            Some(object)
        });
        // The object is looked up for the guid the exe hands `0x5857E0`, and only when an actor left.
        let looked: Vec<u32> = v.calls(c.index as usize, 4).expect("calls decode").iter().filter(|call| call.stub == "object").map(|call| call.args[0].word).collect();
        assert_eq!(asked.into_inner(), looked, "object lookups of case {}", c.index);

        assert_eq!(r.actors.len() as u32, word(&c.outputs[0], 0), "count of case {}", c.index);
        for (i, a) in r.actors.iter().enumerate() {
            assert_eq!(at[a.guid as usize - 1], word(&c.outputs[1], 4 * i), "table {i} of case {}", c.index);
        }
        assert_eq!(r.others.len() as u32, word(&c.outputs[2], 0), "second count of case {}", c.index);
        for (i, g) in r.others.iter().enumerate() {
            assert_eq!(*g, word(&c.outputs[3], 4 * i), "second table {i} of case {}", c.index);
        }
        let sent: Vec<[u32; 4]> = v
            .calls(c.index as usize, 4)
            .expect("calls decode")
            .iter()
            .filter(|call| call.stub == "send")
            .map(|call| [0, 4, 8, 12].map(|o| word(&call.args[0].bytes, o)))
            .collect();
        let port: Vec<[u32; 4]> = message.iter().map(|m| [m.at_00, m.at_04, m.at_08, m.at_0c]).collect();
        assert_eq!(port, sent, "message of case {}", c.index);
        if r.actors.len() < count {
            left += 1;
        } else {
            stayed += 1;
        }
        second += (r.others.len() < count2) as usize;
    }
    assert!(left > 0 && stayed > 0 && second > 0, "left {left} stayed {stayed} second {second}");
}

/// The queues, answering the values the exe's stubbed subscribes answer and recording what is asked.
#[derive(Default)]
struct Queues {
    calls: Vec<(usize, u32)>,
}

impl ReactorQueues for Queues {
    fn subscribe(&mut self, queue: usize) -> u32 {
        self.calls.push((queue, 0));
        [0xFFFF_FFFF, 0xFFFF_FFFD, 0xFFFF_FFFB, 0xFFFF_FFF7][queue]
    }
    fn unsubscribe(&mut self, queue: usize, handle: u32) {
        self.calls.push((queue, handle));
    }
}

const QUEUE_STUBS: [&str; 4] = ["hit", "weapon", "damage", "destroy"];

fn handles_reactor(handles: &[u8], client: &[u8]) -> Reactor {
    let mut r = Reactor { client: client[0] != 0, ..Reactor::default() };
    for (i, h) in r.handles.iter_mut().enumerate() {
        *h = word(handles, 4 * i);
    }
    r
}

/// `0x59B990`: `Reactor::subscribe` takes the queues the exe takes, in its order, into the same words.
#[test]
fn fn_0059b990_subscribe() {
    let v = load(include_str!("fn_vectors/0059b990.vec"), "0x0059b990");
    let (mut took, mut client) = (0, 0);
    for c in all_returned(&v) {
        let mut r = handles_reactor(&c.inputs[0], &c.inputs[1]);
        let mut q = Queues::default();
        r.subscribe(&mut q);
        let exe: Vec<(usize, u32)> = v
            .calls(c.index as usize, 1)
            .expect("calls decode")
            .iter()
            .map(|call| (QUEUE_STUBS.iter().position(|s| *s == call.stub).expect("a queue's stub"), 0))
            .collect();
        assert_eq!(q.calls, exe, "calls of case {}", c.index);
        for (i, h) in r.handles.iter().enumerate() {
            assert_eq!(*h, word(&c.outputs[0], 4 * i), "handle {i} of case {}", c.index);
        }
        took += (!exe.is_empty()) as usize;
        client += r.client as usize;
    }
    assert!(took > 0 && client > 0);
}

/// `0x59B9F0`: `Reactor::unsubscribe` gives back the handles the exe gives back, in its order, and zeroes the words.
#[test]
fn fn_0059b9f0_unsubscribe() {
    let v = load(include_str!("fn_vectors/0059b9f0.vec"), "0x0059b9f0");
    let mut gave = 0;
    for c in all_returned(&v) {
        let mut r = handles_reactor(&c.inputs[0], &c.inputs[1]);
        let mut q = Queues::default();
        r.unsubscribe(&mut q);
        let exe: Vec<(usize, u32)> = v
            .calls(c.index as usize, 1)
            .expect("calls decode")
            .iter()
            .map(|call| (QUEUE_STUBS.iter().position(|s| *s == call.stub).expect("a queue's stub"), word(&call.args[0].bytes, 0)))
            .collect();
        assert_eq!(q.calls, exe, "calls of case {}", c.index);
        for (i, h) in r.handles.iter().enumerate() {
            assert_eq!(*h, word(&c.outputs[0], 4 * i), "handle {i} of case {}", c.index);
        }
        gave += exe.len();
    }
    assert!(gave > 0);
}

/// `0x596DC0`: `crowd_event` sends the same event, or none, and leaves the record the same.
#[test]
fn fn_00596dc0_crowd_event() {
    let v = load(include_str!("fn_vectors/00596dc0.vec"), "0x00596dc0");
    let (mut sent, mut kept) = (0, 0);
    let mut values = std::collections::BTreeSet::new();
    for c in all_returned(&v) {
        let b = &c.inputs[0];
        let mut record = CrowdRecord {
            wait_until: float(b, 0),
            at_04: float(b, 4),
            source: word(b, 8),
            slots: [word(b, 0xC), word(b, 0x10), word(b, 0x14), word(b, 0x18)],
        };
        let event = crowd_event(&mut record, word(&c.inputs[1], 0), float(&c.inputs[2], 0));
        let words = [record.wait_until.to_bits(), record.at_04.to_bits(), record.source, record.slots[0], record.slots[1], record.slots[2], record.slots[3]];
        for (i, w) in words.into_iter().enumerate() {
            let want = word(&c.outputs[0], 4 * i);
            assert!(same_nan(f32::from_bits(want), f32::from_bits(w)), "record word {i} of case {}: {want:08X} {w:08X}", c.index);
        }
        let exe: Vec<[u32; 7]> = v
            .calls(c.index as usize, 1)
            .expect("calls decode")
            .iter()
            .map(|call| {
                let m = &call.args[0].bytes;
                [word(m, 0), word(m, 4), word(m, 8), word(m, 12), word(m, 16), word(m, 20), m[24] as u32]
            })
            .collect();
        let port: Vec<[u32; 7]> = event.iter().map(|e| [0, e.source, 6, 0xE6B1_CC29, e.value.to_bits(), e.kind, 1]).collect();
        assert_eq!(port, exe, "event of case {}", c.index);
        match event {
            Some(e) => {
                sent += 1;
                values.insert(e.value.to_bits());
            }
            None => kept += 1,
        }
    }
    assert!(sent > 0 && kept > 0 && values.len() == 3, "sent {sent} kept {kept} values {values:?}");
}

/// `0x59BA60`: `Reactor::hit` sets the same bytes and cooldown and builds the same posts, over one of the three vectors
/// files: `rows` says which pool rows that spec's `0x5857E0` finds (the projectile's, then its weapon's).
fn check_hit(text: &str, rows: (bool, bool)) -> (usize, usize) {
    let v = load(text, "0x0059ba60");
    let (mut alarmed, mut quiet) = (0, 0);
    for c in all_returned(&v) {
        let record: [u8; 0x5C] = c.inputs[4][..0x5C].try_into().expect("a hit record");
        let count = word(&c.inputs[7], 0);
        assert!(count <= 2, "case {}: {count} actors", c.index);
        let actors = (0..count as usize)
            .map(|i| Actor {
                guid: i as u32 + 1,
                behaviours: Behaviours {
                    keys: vec![0; 8],
                    values: vec![None; 8],
                    missing: Some(0),
                    all: vec![Behaviour { at_70: word(&c.inputs[i], 0x70), ..Behaviour::default() }],
                },
                ..Actor::default()
            })
            .collect();
        let mut r = Reactor { actors, clock: float(&c.inputs[5], 0), cooldown: float(&c.inputs[6], 0), ..Reactor::default() };
        let asked = std::cell::RefCell::new(Vec::new());
        let projectile = |g: u32| {
            asked.borrow_mut().push(g);
            rows.0.then(|| word(&c.inputs[2], 0x74))
        };
        let weapon = |g: u32| {
            asked.borrow_mut().push(g);
            rows.1.then(|| word(&c.inputs[3], 0x18))
        };
        let positions = world_positions(&c.inputs[20]);
        let posts = r.hit(&record, HitRows { projectile_74: &projectile, weapon_18: &weapon }, &positions);
        // The guids the port looks its rows up by are the ones the exe hands `0x5857E0`.
        let looked: Vec<u32> = v.calls(c.index as usize, 3).expect("calls decode").iter().filter(|call| call.stub == "row").map(|call| call.args[0].word).collect();
        assert_eq!(asked.into_inner(), looked, "row lookups of case {}", c.index);
        assert!(same_nan(float(&c.outputs[0], 0), r.cooldown), "cooldown of case {}", c.index);
        for (i, a) in r.actors.iter().enumerate() {
            assert_eq!(a.behaviours.all[0].at_70, word(&c.outputs[1 + i], 0x70), "actor {i} of case {}", c.index);
        }
        // The words the exe writes: +0..+0x10, +0x1C..+0x28, the byte +0x2C and bit 0 of +0x2D; the rest is stack.
        let exe: Vec<[u32; 11]> = v
            .calls(c.index as usize, 3)
            .expect("calls decode")
            .iter()
            .filter(|call| call.stub == "post")
            .map(|call| {
                let m = &call.args[0].bytes;
                let mut w = [0; 11];
                for (k, o) in [0, 4, 8, 0xC, 0x10, 0x1C, 0x20, 0x24, 0x28].into_iter().enumerate() {
                    w[k] = word(m, o);
                }
                w[9] = m[0x2C] as u32;
                w[10] = (m[0x2D] & 1) as u32;
                w
            })
            .collect();
        let port: Vec<[u32; 11]> = posts
            .iter()
            .map(|p| {
                let bit = p.at_2d_bit0 as u32;
                [p.guid, p.kind, p.at_08, p.at_0c, p.at_10[0], p.at_10[1], p.value.to_bits(), p.at_24, p.tail[0], p.tail[1], bit]
            })
            .collect();
        assert_eq!(port, exe, "posts of case {}", c.index);
        if posts.is_empty() {
            quiet += 1;
        } else {
            alarmed += 1;
        }
    }
    (alarmed, quiet)
}

#[test]
fn fn_0059ba60_hit() {
    let (alarmed, quiet) = check_hit(include_str!("fn_vectors/0059ba60.vec"), (true, true));
    assert!(alarmed > 0 && quiet > 0, "alarmed {alarmed} quiet {quiet}");
}

/// The hit whose guid has no `RuntimeProjectile` row.
#[test]
fn fn_0059ba60_b_hit_without_a_projectile_row() {
    let (alarmed, _) = check_hit(include_str!("fn_vectors/0059ba60_b.vec"), (false, false));
    assert!(alarmed > 0);
}

/// The hit whose weapon has no `RuntimeWeapon` row.
#[test]
fn fn_0059ba60_c_hit_without_a_weapon_row() {
    let (alarmed, _) = check_hit(include_str!("fn_vectors/0059ba60_c.vec"), (true, false));
    assert!(alarmed > 0);
}

/// A game with no queued records, which notes what the frame asks of it.
struct Game {
    players: Vec<u32>,
    queues: Queues,
    crowd: Vec<u32>,
    drained: usize,
}

impl ReactorQueues for Game {
    fn subscribe(&mut self, queue: usize) -> u32 {
        self.queues.subscribe(queue)
    }
    fn unsubscribe(&mut self, queue: usize, handle: u32) {
        self.queues.unsubscribe(queue, handle)
    }
}

impl ReactorWorld for Game {
    fn players(&self) -> Vec<u32> {
        self.players.clone()
    }
    fn drain(&mut self, _: &[u32; 4]) -> Records {
        self.drained += 1;
        Records::default()
    }
    fn position(&self, _: u32) -> Option<[f32; 3]> {
        None
    }
    fn velocity(&self, _: u32) -> Option<[f32; 3]> {
        None
    }
    fn link_owner(&self, _: u32) -> Option<u32> {
        None
    }
    fn projectile_74(&self, _: u32) -> Option<u32> {
        None
    }
    fn weapon_18(&self, _: u32) -> Option<u32> {
        None
    }
    fn health(&self, _: u32) -> Option<f32> {
        None
    }
    fn post(&mut self, _: Post) {}
    fn crowd(&mut self, event: CrowdEvent) {
        self.crowd.push(event.kind);
    }
}

/// The behaviours' questions, which the frame's actors (nodes without a class) never ask.
impl Bystander for Game {
    fn position(&self, _: u32) -> Option<[f32; 3]> {
        None
    }
    fn rotation(&self, _: u32) -> Option<[f32; 4]> {
        None
    }
    fn velocity(&self, _: u32) -> Option<[f32; 3]> {
        None
    }
    fn radius(&self, _: u32) -> Option<f32> {
        None
    }
    fn nearby(&self, _: usize) -> Vec<u32> {
        Vec::new()
    }
    fn post_message(&mut self, _: Message) {}
    fn health(&self, _: u32) -> Option<f32> {
        None
    }
    fn bars_cower(&self, _: u32) -> bool {
        false
    }
    fn delete(&mut self, _: u32) {}
    fn run_out(&mut self, _: u32) {}
    fn command(&mut self, _: u32, _: Command) {}
}

/// `0x59AE40`: `Reactor::frame` does what the exe does, in its order: a client only unsubscribes; otherwise the clocks,
/// the players' characters, the root (one drain), the dodge pass when the timer runs out, every actor and the two crowd
/// events.
#[test]
fn fn_0059ae40_frame() {
    let v = load(include_str!("fn_vectors/0059ae40.vec"), "0x0059ae40");
    let (mut clients, mut dodged, mut waited) = (0, 0, 0);
    for c in all_returned(&v) {
        let dt = float(&c.inputs[0], 0);
        let client = c.inputs[1][0] != 0;
        let pool_count = word(&c.inputs[5], 0);
        let count = word(&c.inputs[13], 0);
        assert!(pool_count <= 4 && count <= 2, "case {}: {pool_count} players, {count} actors", c.index);
        let mut game = Game {
            players: (0..pool_count as usize).map(|i| word(&c.inputs[9 + i], 0x20)).collect(),
            queues: Queues::default(),
            crowd: Vec::new(),
            drained: 0,
        };
        let mut r = Reactor {
            actors: (0..count).map(|_| Actor::default()).collect(),
            client,
            elapsed: float(&c.inputs[2], 0),
            clock: float(&c.inputs[3], 0),
            dodge_timer: float(&c.inputs[4], 0),
            ..Reactor::default()
        };
        // Held handles make a client's unsubscribe visible; a server takes its four here.
        if client {
            r.handles = [1, 2, 3, 4];
        }
        // The exe's `0x596DC0` is stubbed here, so both of the port's records must be due whatever the clock holds.
        for record in &mut r.crowd {
            (record.source, record.wait_until) = (7, f32::NEG_INFINITY);
        }
        let words = Reactor::player_words(&game.players);
        r.frame(dt, &mut Lcg::new(1), &mut game);

        assert!(same_nan(float(&c.outputs[0], 0), r.elapsed), "[0x1175E70] of case {}", c.index);
        assert!(same_nan(float(&c.outputs[1], 0), r.clock), "clock of case {}", c.index);
        let calls = v.calls(c.index as usize, 4).expect("calls decode");
        let names: Vec<&str> = calls.iter().map(|call| call.stub.as_str()).collect();
        let asked: Vec<usize> = game.queues.calls.iter().map(|q| q.0).collect();
        assert_eq!(asked, [0, 1, 2, 3], "queues of case {}", c.index);
        if client {
            clients += 1;
            assert_eq!(names, ["unsubscribe"], "case {}", c.index);
            assert_eq!((r.handles, game.drained, game.crowd.len()), ([0; 4], 0, 0), "case {}", c.index);
            assert_eq!(r.dodge_timer.to_bits(), word(&c.outputs[2], 0), "timer of case {}", c.index);
            continue;
        }
        assert_eq!((word(&c.outputs[3], 0), word(&c.outputs[3], 4)), (words[0], words[1]), "players of case {}", c.index);
        assert_eq!(game.drained, 1, "case {}", c.index);
        let dodge = names.contains(&"dodge");
        let mut want = vec!["subscribe", "root"];
        if dodge {
            want.push("dodge");
        }
        want.extend(std::iter::repeat_n("actor", count as usize));
        want.extend(["crowd", "crowd"]);
        assert_eq!(names, want, "calls of case {}", c.index);
        if dodge {
            dodged += 1;
            assert_eq!(r.dodge_timer, 0.5, "the pass ran, case {}", c.index);
        } else {
            waited += 1;
            assert_eq!(r.dodge_timer.to_bits(), word(&c.outputs[2], 0), "timer of case {}", c.index);
        }
        for call in calls.iter().filter(|call| call.stub == "actor") {
            assert_eq!(call.args[1].word, dt.to_bits(), "dt of case {}", c.index);
        }
        assert!(r.actors.iter().all(|a| a.set_up), "every actor was run, case {}", c.index);
        let kinds: Vec<u32> = calls.iter().filter(|call| call.stub == "crowd").map(|call| call.args[1].word).collect();
        assert_eq!(game.crowd, kinds, "crowd kinds of case {}", c.index);
    }
    assert!(clients > 0 && dodged > 0 && waited > 0, "clients {clients} dodged {dodged} waited {waited}");
}
