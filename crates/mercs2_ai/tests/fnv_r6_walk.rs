//! "PathFollower"'s walk against the exe's own bytes: each test reads the vectors file that `mercs2_probe fn-vectors`
//! wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same inputs to the port's item
//! and compares what the exe wrote bit for bit.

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

    pub fn vec3(b: &[u8], off: usize) -> [f32; 3] {
        [float(b, off), float(b, off + 4), float(b, off + 8)]
    }

    /// An invalid operation gives `0xFFC00000` on any x86 and `0x7FC00000` on the arm64 this may run on: where the exe
    /// wrote the first and the port the second, the two compare equal. Nothing else is loosened.
    pub fn same(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    /// Three floats against the captured words at `off`.
    pub fn assert_vec3(exe: &[u8], off: usize, port: [f32; 3], case: u32, what: &str) {
        let e = [word(exe, off), word(exe, off + 4), word(exe, off + 8)];
        let p = port.map(f32::to_bits);
        assert!(e.iter().zip(p).all(|(&e, p)| same(e, p)), "case {case}: {what}: exe {e:08X?} port {p:08X?}");
    }
}

use std::collections::HashMap;

use mercs2_ai::behaviours::{look_around, path_follow, point_ahead, previous_point, Bystander, Stroll, Tree};
use mercs2_ai::mind::Command;
use mercs2_ai::post::Message;
use mercs2_ai::reactor::{Actor, Behaviour, Behaviours, Path};
use mercs2_core::random::Lcg;
use support::{all_returned, assert_vec3, float, load, same, vec3, word};

/// The game around the person, as the specs build it.
#[derive(Default)]
struct World {
    positions: HashMap<u32, [f32; 3]>,
    rotations: HashMap<u32, [f32; 4]>,
    velocities: HashMap<u32, [f32; 3]>,
    radii: HashMap<u32, f32>,
    lists: [Vec<u32>; 3],
}

impl Bystander for World {
    fn position(&self, guid: u32) -> Option<[f32; 3]> {
        self.positions.get(&guid).copied()
    }
    fn health(&self, _guid: u32) -> Option<f32> {
        None
    }
    fn bars_cower(&self, _guid: u32) -> bool {
        false
    }
    fn delete(&mut self, _guid: u32) {
        unreachable!()
    }
    fn run_out(&mut self, _guid: u32) {
        unreachable!()
    }
    fn command(&mut self, _guid: u32, _command: Command) {
        unreachable!("the walker takes the orders itself")
    }
    fn rotation(&self, guid: u32) -> Option<[f32; 4]> {
        self.rotations.get(&guid).copied()
    }
    fn velocity(&self, guid: u32) -> Option<[f32; 3]> {
        self.velocities.get(&guid).copied()
    }
    fn radius(&self, guid: u32) -> Option<f32> {
        self.radii.get(&guid).copied()
    }
    fn nearby(&self, list: usize) -> Vec<u32> {
        self.lists[list].clone()
    }
    fn post_message(&mut self, _message: Message) {
        unreachable!("the walker takes the messages itself")
    }
}

/// What the walk asked of the game, in order.
#[derive(Debug)]
enum Asked {
    Post(Message),
    Order(u32, Command),
}

struct Walker {
    actor: Actor,
    clock: f32,
    rng: Lcg,
    world: World,
    asked: Vec<Asked>,
}

impl Tree for Walker {
    fn actor(&mut self) -> &mut Actor {
        &mut self.actor
    }
    fn clock(&self) -> f32 {
        self.clock
    }
    fn rng(&mut self) -> &mut Lcg {
        &mut self.rng
    }
    fn position(&mut self, guid: u32) -> Option<[f32; 3]> {
        self.world.position(guid)
    }
    fn command(&mut self, guid: u32, command: Command) {
        self.asked.push(Asked::Order(guid, command));
    }
    fn score(&mut self, _node: usize) -> f32 {
        unreachable!()
    }
    fn choose(&mut self, _node: usize, _dt: f32) -> bool {
        unreachable!()
    }
    fn update(&mut self, _node: usize, _dt: f32) -> u32 {
        unreachable!()
    }
    fn enter(&mut self, _node: usize) {
        unreachable!()
    }
    fn leave(&mut self, _node: usize) {
        unreachable!()
    }
    fn enter_hook(&mut self, _node: usize) {
        unreachable!()
    }
    fn leave_hook(&mut self, _node: usize) {
        unreachable!()
    }
    fn body(&mut self, _node: usize, _dt: f32) -> u32 {
        unreachable!()
    }
    fn finished(&mut self, _node: usize, _child: usize) -> Option<u32> {
        unreachable!()
    }
    fn unlink(&mut self, _child: usize) {
        unreachable!()
    }
    fn free(&mut self, _child: usize) {
        unreachable!()
    }
    fn bars_cower(&mut self, _guid: u32) -> bool {
        unreachable!()
    }
    fn delete(&mut self, _guid: u32) {
        unreachable!()
    }
    fn run_out(&mut self, _guid: u32) {
        unreachable!()
    }
    fn flee_within(&mut self, _at: [f32; 3], _radius: f32, _force: bool) {
        unreachable!()
    }
    fn watch_panic(&mut self, _guid: u32) {
        unreachable!()
    }
    fn unported(&mut self, address: u32, what: &str) {
        unreachable!("0x{address:08X} {what}")
    }
}

impl Stroll for Walker {
    fn around(&self) -> &dyn Bystander {
        &self.world
    }
    fn post_message(&mut self, message: Message) {
        self.asked.push(Asked::Post(message));
    }
}

/// The people of `0059b0e0.yaml`'s world: guid `g` in 1..=4 has its position at `recs + 0x20 g`, its rotation 0x10 on,
/// and for 1..=3 its row's float at `rows + 0x20 g + 4`.
fn people(recs: &[u8], rows: &[u8]) -> World {
    let mut world = World::default();
    for g in 1..=4u32 {
        let at = 0x20 * g as usize;
        world.positions.insert(g, vec3(recs, at));
        world.rotations.insert(g, [0, 4, 8, 12].map(|o| float(recs, at + 0x10 + o)));
        if g < 4 {
            world.radii.insert(g, float(rows, at + 4));
        }
    }
    world
}

/// The words of the node at `b` that the look around writes, against the port's.
fn assert_looked(b: &[u8], path: &Path, case: u32) {
    assert_eq!(word(b, 0x444), path.near_count as u32, "case {case}: the count");
    for i in 0..32 {
        assert_eq!(word(b, 0x3C4 + 4 * i), path.near[i], "case {case}: neighbour {i}");
        assert!(same(word(b, 0x448 + 4 * i), path.near_radius[i].to_bits()), "case {case}: radius {i}");
    }
    assert!(same(word(b, 0x4C8), path.radius.to_bits()), "case {case}: his radius");
    assert!(same(word(b, 0x4CC), path.next_look.to_bits()), "case {case}: the next look, {:08X} {:?}", word(b, 0x4CC), path.next_look);
}

/// The node's words the look around reads or leaves, as the case starts with them.
fn looking(node: &[u8]) -> Path {
    let mut path = Path { near_count: word(node, 0x444) as i32, radius: float(node, 0x4C8), next_look: float(node, 0x4CC), ..Path::default() };
    for i in 0..32 {
        path.near[i] = word(node, 0x3C4 + 4 * i);
        path.near_radius[i] = float(node, 0x448 + 4 * i);
    }
    path
}

/// The "PathFollower" node at `node` with the path record at its `+0x78`.
fn follower(node: &[u8]) -> Path {
    let near = looking(node);
    Path {
        at_3c0: word(node, 0x3C0),
        push: vec3(node, 0x4D0),
        share: float(node, 0x4DC),
        near: near.near,
        near_radius: near.near_radius,
        near_count: near.near_count,
        radius: near.radius,
        next_look: near.next_look,
        ..record(node, 0x78)
    }
}

fn put(b: &mut [u8], off: usize, word: u32) {
    b[off..off + 4].copy_from_slice(&word.to_le_bytes());
}

/// Every word of two buffers, the exe's and the port's.
fn assert_words(exe: &[u8], port: &[u8], case: u32, what: &str) {
    for off in (0..exe.len()).step_by(4) {
        let (e, p) = (word(exe, off), word(port, off));
        assert!(same(e, p), "case {case}: {what} +0x{off:X}: exe {e:08X} port {p:08X}");
    }
}

/// `00594af0.yaml`: args self 0, dt 1, actor 2, hkeys 3, hvalues 4, head 5, clock 6, seed 7, velocity 8, lists 9..11,
/// their nodes 12..15, objects 16..18, the map and its globals 19..22, rows 23, wkeys, widx, pages, recs 27, rkeys,
/// rpages, rrecs 30.
#[test]
fn fn_00594af0_path_follow() {
    let v = load(include_str!("fn_vectors/00594af0.vec"), "0x00594af0");
    let (mut running, mut walking, mut emptied, mut slowed, mut straight_up) = (0, 0, 0, 0, 0);
    for c in all_returned(&v) {
        let (node, actor, head) = (&c.inputs[0], &c.inputs[2], &c.inputs[5]);
        let mut world = people(&c.inputs[27], &c.inputs[30]);
        world.lists = [16, 17, 18].map(|i| vec![word(&c.inputs[i], 0x10)]);
        for g in 1..6u32 {
            world.velocities.insert(g, vec3(&c.inputs[8], 16 * g as usize + 4));
        }
        let mut behaviours = Behaviours {
            keys: vec![word(&c.inputs[3], 0)],
            values: vec![Some(1)],
            missing: None,
            all: vec![Behaviour::default(), Behaviour::default()],
        };
        behaviours.all[0].at_70 = word(node, 0x70);
        behaviours.all[0].at_74 = word(node, 0x74);
        let looked_at = &mut behaviours.all[1];
        (looked_at.at_70, looked_at.at_74, looked_at.at_78, looked_at.at_7c) =
            (word(head, 0x70), word(head, 0x74), word(head, 0x78), word(head, 0x7C));
        let start = follower(node);
        assert!((0..=64).contains(&start.count) && (0..=32).contains(&start.near_count), "case {}: a count", c.index);
        let mut walker = Walker {
            actor: Actor {
                behaviours,
                guid: word(actor, 0x70),
                lod: word(actor, 0x74),
                near_view: actor[0x78],
                set_up: true,
                path: start,
            },
            clock: float(&c.inputs[6], 0),
            rng: Lcg::new(word(&c.inputs[7], 0)),
            world,
            asked: Vec::new(),
        };
        assert_eq!(path_follow(&mut walker, 0, float(&c.inputs[1], 0)), 0);

        let path = &walker.actor.path;
        let mut after = node.clone();
        put(&mut after, 0x74, walker.actor.behaviours.all[0].at_74);
        for (i, p) in path.points.iter().enumerate() {
            for (k, x) in p.iter().enumerate() {
                put(&mut after, 0x78 + 12 * i + 4 * k, x.to_bits());
            }
        }
        after[0x378..0x3B8].copy_from_slice(&path.flags);
        put(&mut after, 0x3B8, path.count as u32);
        put(&mut after, 0x3BC, path.cursor);
        put(&mut after, 0x3C0, path.at_3c0);
        for i in 0..32 {
            put(&mut after, 0x3C4 + 4 * i, path.near[i]);
            put(&mut after, 0x448 + 4 * i, path.near_radius[i].to_bits());
        }
        put(&mut after, 0x444, path.near_count as u32);
        put(&mut after, 0x4C8, path.radius.to_bits());
        put(&mut after, 0x4CC, path.next_look.to_bits());
        for (i, x) in path.push.iter().enumerate() {
            put(&mut after, 0x4D0 + 4 * i, x.to_bits());
        }
        put(&mut after, 0x4DC, path.share.to_bits());
        assert_words(&c.outputs[0], &after, c.index, "the node");

        let looked_at = &walker.actor.behaviours.all[1];
        let mut after = head.clone();
        for (off, w) in [(0x70, looked_at.at_70), (0x74, looked_at.at_74), (0x78, looked_at.at_78), (0x7C, looked_at.at_7c)] {
            put(&mut after, off, w);
        }
        assert_words(&c.outputs[1], &after, c.index, "HeadLook");
        assert_eq!(word(&c.outputs[3], 0), walker.rng.state, "case {}: the generator", c.index);

        let calls = v.calls(c.index as usize, 2).expect("the recorded calls");
        assert_eq!(calls.len(), walker.asked.len(), "case {}: {:?}", c.index, walker.asked);
        for (call, asked) in calls.iter().zip(&walker.asked) {
            let bytes = &call.args[0].bytes;
            match asked {
                Asked::Order(guid, command) => {
                    let (kind, to) = match command {
                        Command::Move(to) => (1, to),
                        Command::Look(to) => (2, to),
                        other => panic!("case {}: {other:?}", c.index),
                    };
                    assert_eq!(call.stub, "order", "case {}", c.index);
                    assert_eq!((word(bytes, 0), word(bytes, 4), word(bytes, 20)), (*guid, kind, 0), "case {}", c.index);
                    assert_vec3(bytes, 8, to.to_array(), c.index, "the order");
                }
                Asked::Post(message) => {
                    assert_eq!(call.stub, "post", "case {}", c.index);
                    let exe = Message::from_words(std::array::from_fn(|i| word(bytes, 4 * i)));
                    // The words the builder never writes (`+0x14`, `+0x18`, bits 1..7 of `+0x2D`, `+0x2E`) are stack.
                    let written = Message { a14: 0, a18: 0, flags: exe.flags & 1, tail: [0; 2], ..exe };
                    assert_eq!(written, *message, "case {}", c.index);
                    running += u32::from(message.a24 == 0);
                    walking += u32::from(message.a24 == 1);
                }
            }
        }
        emptied += u32::from(path.count == 0);
        slowed += u32::from(path.share < 1.0 && walker.actor.lod == 3);
        straight_up += u32::from(!walker.asked.iter().any(|a| matches!(a, Asked::Order(_, Command::Look(_)))));
    }
    // The cases reach what they are meant to.
    assert!(running > 0 && walking > 0 && emptied > 0 && slowed > 0 && straight_up > 0, "{running} {walking} {emptied} {slowed} {straight_up}");
}

/// `00595940.yaml`: args self 0, actor 1, clock 2, seed 3, lists 4..6, nodes 7..11, objects 12..15, the map and its
/// globals 16..19, rows 20, wkeys, widx, pages, recs 24, rkeys, rpages, rrecs 27.
#[test]
fn fn_00595940_look_around() {
    let v = load(include_str!("fn_vectors/00595940.vec"), "0x00595940");
    for c in all_returned(&v) {
        let guid_of = |i: usize| word(&c.inputs[i], 0x10);
        let mut world = people(&c.inputs[24], &c.inputs[27]);
        world.lists = [vec![guid_of(12), guid_of(13)], vec![guid_of(14)], vec![guid_of(15)]];
        let mut walker = Walker {
            actor: Actor { guid: word(&c.inputs[1], 0x70), path: looking(&c.inputs[0]), ..Actor::default() },
            clock: float(&c.inputs[2], 0),
            rng: Lcg::new(word(&c.inputs[3], 0)),
            world,
            asked: Vec::new(),
        };
        look_around(&mut walker);
        assert_looked(&c.outputs[0], &walker.actor.path, c.index);
        assert_eq!(word(&c.outputs[1], 0), walker.rng.state, "case {}: the generator", c.index);
        assert!(walker.asked.is_empty());
    }
}


/// The path record at `off` of a buffer: 64 points, 64 flag bytes, the count and the cursor.
fn record(b: &[u8], off: usize) -> Path {
    let mut path = Path::default();
    for (i, p) in path.points.iter_mut().enumerate() {
        *p = vec3(b, off + 12 * i);
    }
    path.flags.copy_from_slice(&b[off + 0x300..off + 0x340]);
    path.count = word(b, off + 0x340) as i32;
    path.cursor = word(b, off + 0x344);
    path
}

/// `005940e0.yaml`: args rec, out.
#[test]
fn fn_005940e0_previous_point() {
    let v = load(include_str!("fn_vectors/005940e0.vec"), "0x005940e0");
    for c in all_returned(&v) {
        let path = record(&c.inputs[0], 0);
        let got = previous_point(&path.points, path.cursor as i32);
        assert_vec3(&c.outputs[0], 0, got, c.index, "the point");
    }
}

/// `00594170.yaml`: args out, from, rec, reach.
#[test]
fn fn_00594170_point_ahead() {
    let v = load(include_str!("fn_vectors/00594170.vec"), "0x00594170");
    for c in all_returned(&v) {
        let path = record(&c.inputs[2], 0);
        assert!((0..=64).contains(&path.count) && path.cursor < 64, "case {}: the path is out of bounds", c.index);
        let got = point_ahead(vec3(&c.inputs[1], 0), &path, float(&c.inputs[3], 0));
        assert_vec3(&c.outputs[0], 0, got, c.index, "the point ahead");
    }
}
