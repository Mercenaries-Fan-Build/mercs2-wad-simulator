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

use mercs2_ai::reactor::{run_actor, Actor, Behaviour, BehaviourCalls, Behaviours};
use mercs2_core::random::Lcg;
use support::{all_returned, float, load, pool, word, HEAP};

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
