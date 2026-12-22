//! The search for a way around things: the request an agent makes (`0x558270`), its nodes and the A* over them
//! (`0x57F840`). It makes its nodes while it searches: the first edge is the straight line to the goal, and what stands
//! in an edge's way gives the corners of its box as new nodes. Its own file, as [`crate::nav`] follows ways and this one
//! makes them.
//!
//! Read in the PC bytes at the addresses given; where a SecuROM stub hides the body, in its x360 twin.
//! Spec: [`ai_runtime/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/ai_runtime/README.md) §1.3 to §1.5.

use std::collections::{HashMap, HashSet};

use mercs2_core::glam::{Quat, Vec3};

use crate::nav::{clearance, AgentBody, RouteNode};

/// The layers a way is cast against: the sweep, the ground and the ledge (`0x57F2D3`, `0x57BD27`, `0x57C34B`).
pub const WAY_LAYERS: u32 = 0x6008_651E;
/// The layers of the look at the goal when the way to it is blocked close by (`0x57F3BE`), and of the ray to whom one aims
/// at (`0x562CE4`).
pub const GOAL_LAYERS: u32 = 0x223F_6FDA;
/// The key of the start node and of the goal (`0x57E7E0`, `0x57E88B`).
const KEY_START: u32 = 1;
pub const KEY_GOAL: u32 = 0x8000_0000;
/// A longer edge (the square) is split here (`0xBA874C`), and the split is a node when the ground there lies farther than
/// [`SPLIT_HEIGHT`] off the line (`0x57F051`).
const EDGE_MOST: f32 = 400.0;
const SPLIT_HEIGHT: f32 = 1.0;
/// The open list's places (`0x57E945`) and the most steps of one search (x360 `0x822E79F8`).
const OPEN: usize = 16;
const STEPS_MOST: u32 = 0xFF;
/// The swept box: its height over the ground and its depth (`0xBBC7EC`, `0xB92B58`).
const BOX_LIFT: f32 = 0.25;
const BOX_DEPTH: f32 = 0.1;
/// How steep the way to a corner or a struck terrain point may rise, and the one to a hint (`0xB9854C`, `0xDFDDD8`).
const SLOPE: f32 = 0.2;
const HINT_SLOPE: f32 = 0.7;
/// A corner's distance from the box, a multiple of the clearance (`0xBEAAEC`).
const CORNER_OUT: f32 = 1.8;
/// The eyes' height for the look at the goal (`0xBEAE28`).
const EYES: f32 = 1.3;
/// The three rays down for the ground: from [`GROUND_UP`] over the point, [`GROUND_DOWN`] under it, once more
/// [`GROUND_AGAIN`] higher (`0xB92874`, `0xDFDDC8`, `0xD2D820`), and the node's height over what they meet (`0xB92B58`).
const GROUND_UP: f32 = 2.0;
const GROUND_DOWN: f32 = 1000.0;
const GROUND_AGAIN: f32 = 500.0;
const GROUND_OVER: f32 = 0.1;
/// Their places around the point, x and z (`0x57BB18`..`0x57BB54`: `0xB9854C`, `0xB92B58`, `0xBEB650`).
const GROUND_RAYS: [(f32, f32); 3] = [(0.0, 0.2), (0.173_205_08, 0.1), (-0.173_205_08, 0.1)];
/// A ledge: how deep it is looked for (`0xB984AC`), and the drop that stops a person (`0xBEAA5C`).
const LEDGE_DEEP: f32 = 50.0;
const LEDGE_MOST: f32 = -2.0;
/// The ray for what he stands on: 1 m up, 20 m down (`0xB9B664`, `0xB9B980`).
const STANDS_UP: f32 = 1.0;
const STANDS_DOWN: f32 = 20.0;
/// The owner class a struck point itself is tried for (its `+0xE0` answers 13, `0x57F35B`).
pub const POINT_OWNER: i32 = 13;

/// What a sweep or a ray struck.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Struck {
    pub point: Vec3,
    /// How far along, of the whole.
    pub fraction: f32,
    /// The struck object, and the class its `+0xE0` answers.
    pub owner: u32,
    pub kind: i32,
}

/// An object's place and its box in its own axes (`0x432740` -> `0x433EB0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectBox {
    pub pos: Vec3,
    pub quat: Quat,
    pub min: Vec3,
    pub max: Vec3,
}

/// What the search asks of the world.
pub trait WayWorld {
    /// `0x414DE0`: a box of this size, turned by `quat`, moved from one point to the other.
    fn sweep(&mut self, size: Vec3, quat: Quat, from: Vec3, to: Vec3, ignore: u32) -> Option<Struck>;
    /// `0x4157C0`
    fn ray(&mut self, from: Vec3, to: Vec3, layers: u32, ignore: u32) -> Option<Struck>;
    fn object(&mut self, guid: u32) -> Option<ObjectBox>;
    /// `0x481710`: the water's height there.
    fn water(&mut self, at: Vec3) -> Option<f32>;
    /// The `AiHintNode` places of an object (`0x57F75E`): the node's hash and where it is.
    fn hints(&mut self, guid: u32) -> Vec<(u32, Vec3)>;
}

/// What stands in an edge's way (`0x57F0B0`'s record).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Blocked {
    point: Vec3,
    fraction: f32,
    owner: u32,
    by: By,
}

/// The record's `+0x0C`: 3, 1 and 6.
#[derive(Clone, Copy, Debug, PartialEq)]
enum By {
    Object,
    Point,
    Ledge,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Node {
    parent: Option<usize>,
    pos: Vec3,
    /// `+0x34`
    g: f32,
    /// `+0x38`
    key: u32,
    /// `+0x3C`: what it stands on.
    ground: u32,
}

/// Where the search stands (`+0x1546`, `+0x1547`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Goes,
    Found,
    Failed,
}

/// One request, `0x1588` bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct Search {
    width: f32,
    height: f32,
    clearance: f32,
    ignore: u32,
    human: bool,
    /// `+0x14`: who he goes to; that object is no obstacle.
    goal_entity: u32,
    /// `+0x1540`, when `+0x1544` is set: the square of how close is close enough.
    arrive: Option<f32>,
    /// `+0x156C`
    pub start: Vec3,
    /// `+0x1578`
    goal: Vec3,
    /// `+0x12AC`: the goal on the ground.
    goal_ground: Vec3,
    nodes: Vec<Node>,
    open: [Option<(usize, f32)>; OPEN],
    /// The last length each place held: `0x57F520` starts from the first place's, taken or not.
    lengths: [f32; OPEN],
    best: Option<usize>,
    closed: HashMap<u32, usize>,
    tried: HashSet<u32>,
    steps: u32,
    result: Option<usize>,
    running: bool,
    /// `+0x137C..+0x153C` and the count at `+0x153C`: what the way keeps clear of ([`Search::add_avoid`]).
    avoid: Vec<Avoid>,
}

/// An entry of the search's list of things to keep clear of (`+0x137C`, 0x1C bytes each): `0x558790` puts in the place of
/// each other one he knows and where it is going, with his id.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Avoid {
    /// `+0x00`
    pub at: Vec3,
    /// `+0x0C`
    pub to: Vec3,
    /// `+0x18`
    pub id: u32,
}

/// The places of the list of things to keep clear of (`0x57F496`: a count of 16 or more is full).
const AVOID_MOST: usize = 16;

/// FNV-1a over two words, 0 made 1 (x360 `0x82855980`).
fn pair(a: u32, b: u32) -> u32 {
    match (a ^ 0x811C_9DC5).wrapping_mul(0x0100_0193) ^ b {
        0 => 1,
        k => k,
    }
}

/// `0x583E20`: the key of a place, its whole metres.
fn place_key(p: Vec3, scale: f32) -> u32 {
    let mut h = 0x811C_9DC5u32;
    for v in [p.x, p.y, p.z] {
        for b in ((v * scale).round() as i32).to_le_bytes() {
            h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
        }
    }
    h.max(1)
}

/// `0x583480`: the squared distance of the point `a` (`eax`) from the segment `c` to `b` (`ecx`, and the stack's pointer).
/// Behind `c` (the dot of `b - c` with `a - c`, summed x, z, y, is not above 0) it is the distance to `c`; beyond `b` (the
/// squared length of `b - c` not above the dot, or a NaN) the distance to `b`, summed z, y, x; between them the distance to
/// the line, `|a - c|² - dot · (dot / |b - c|²)`.
pub fn point_segment_distance_squared(a: Vec3, b: Vec3, c: Vec3) -> f32 {
    let (ax, ay, az) = (a.x - c.x, a.y - c.y, a.z - c.z);
    let (bx, by, bz) = (b.x - c.x, b.y - c.y, b.z - c.z);
    let dot = (bx * ax + bz * az) + by * ay;
    if dot <= 0.0 {
        return (ax * ax + az * az) + ay * ay;
    }
    let length = (bx * bx + bz * bz) + by * by;
    if length > dot {
        return ((ax * ax + az * az) + ay * ay) - (dot / length) * dot;
    }
    let (ex, ey, ez) = (a.x - b.x, a.y - b.y, a.z - b.z);
    (ez * ez + ey * ey) + ex * ex
}

/// `0x583740`: the point of the line from `origin` (`esi`) along `dir` (`ecx`) nearest to `p` (`edx`): `origin + dir · t`
/// with `t = (dir · (p - origin)) / |dir|²`, summed x, z, y, and 0 when `|dir|²` (x, y, z) is not above 0.
pub fn nearest_on_line(dir: Vec3, p: Vec3, origin: Vec3) -> Vec3 {
    let length = (dir.x * dir.x + dir.y * dir.y) + dir.z * dir.z;
    let t = if length > 0.0 { ((dir.x * (p.x - origin.x) + (p.z - origin.z) * dir.z) + (p.y - origin.y) * dir.y) / length } else { 0.0 };
    Vec3::new(origin.x + dir.x * t, origin.y + t * dir.y, origin.z + t * dir.z)
}

/// `0x583920`: how well the record `a` (`eax`) fits the record `b` (`esi`), three words each. A word `+0` or `+4` of 1 or less
/// in either (unset) weighs 0.9 (`0xBB3E44`); otherwise equal words weigh 1.0 and unequal ones 0.0 for `+0` (`0xB9B664`),
/// 0.3 for `+4` (`0xB9B688`). The word `+8` of `b` (1 to 4) picks a pair of bits of `+8` of `a` (bits 0, 2, 4 or 6); a pair
/// above 0 gives `(pair + 1) · 0.25` (`0xBBC7EC`), anything else 0.1 (`0xB92B58`); the result is that times the two weights.
pub fn record_fit(a: [u32; 3], b: [u32; 3]) -> f32 {
    let (a0, a4, b0, b4) = (a[0] as i32, a[1] as i32, b[0] as i32, b[1] as i32);
    let first = if a0 <= 1 || b0 <= 1 {
        f32::from_bits(0x3F66_6666)
    } else if a0 == b0 {
        1.0
    } else {
        0.0
    };
    let second = if a4 <= 1 || b4 <= 1 {
        f32::from_bits(0x3F66_6666)
    } else if a4 == b4 {
        1.0
    } else {
        f32::from_bits(0x3E99_999A)
    };
    let pick = b[2].wrapping_sub(1);
    if pick <= 3 {
        let pair = (a[2] >> (2 * pick)) & 3;
        if pair != 0 {
            return ((pair + 1) as f32 * 0.25) * second * first;
        }
    }
    f32::from_bits(0x3DCC_CCCD) * second * first
}

/// `0x583E90`: whether the direction from `b` (`ecx`) to the point `a` (`eax`), as unit x and z over the full length (x87 root
/// `0x401740`, stored as f32; 0 when it is 0), lies within the cone round `c` (`esi`, x and z): `c.z · z + c.x · x` above
/// the cosine of `angle` radians, `-0 - sine[(trunc(angle · 8192 / 2π + 0.5) - 0x800) & 0x1FFF]` (the table `0xCF2900`). A NaN
/// is not within.
pub fn within_cone(a: Vec3, b: Vec3, c: Vec3, angle: f32) -> bool {
    let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
    let root = (((dz * dz + dx * dx) + dy * dy) as f64).sqrt();
    let (nx, nz) = if root == 0.0 {
        (0.0, 0.0)
    } else {
        let inv = 1.0 / root as f32;
        (inv * dx, dz * inv)
    };
    let steps = 8192.0f32 / f32::from_bits(0x40C9_0FDB) * angle + 0.5;
    let index = if steps.is_finite() && steps > -2_147_483_648.0 && steps < 2_147_483_648.0 { steps as i32 } else { i32::MIN };
    let cosine = -0.0f32 - mercs2_core::sine::sine(index.wrapping_sub(0x800) as u32);
    (c.z * nz + c.x * nx) > cosine
}

/// `0x583F90`: whether the point `a` (`eax`) lies within `angle` of the way the object at `pos` (`ecx`) faces: its
/// quaternion (`+0x10` x, `+0x14` y, `+0x18` z, `+0x1C` w) gives the direction
/// `(x·zs + y·ws, y·zs - x·ws, z·zs + w·ws - 1)` with `s = 2 / |q|²` ([`within_cone`], `0x583E90`, with `b` the position).
pub fn within_facing(pos: Vec3, quat: [f32; 4], a: Vec3, angle: f32) -> bool {
    let [x, y, z, w] = quat;
    let n = ((x * x + y * y) + z * z) + w * w;
    let s = 2.0 / n;
    let (zs, ws) = (z * s, w * s);
    let dir = Vec3::new(x * zs + y * ws, y * zs - x * ws, (z * zs + w * ws) - 1.0);
    within_cone(a, pos, dir, angle)
}

/// The steps of the search a frame has for each of `waiting` requests (`0x57FD90`: 1.5 times 8 shared among them, and 2).
pub fn steps_a_frame(waiting: usize) -> u32 {
    (12.0 / waiting.max(1) as f32) as u32 + 2
}

/// `0x57BCF0`: the ground at a point: the place 0.1 over it, what it belongs to, and whether it is an object's
/// (the record's 3; the terrain's points and the water are not).
fn on_ground(world: &mut dyn WayWorld, p: Vec3) -> (Vec3, u32, bool) {
    let mut down = |lift: f32| {
        // of two as high the later one is taken (`0x57BC35`)
        GROUND_RAYS
            .iter()
            .rev()
            .filter_map(|&(x, z)| {
                let at = p + Vec3::new(x, lift, z);
                world.ray(at + Vec3::Y * GROUND_UP, at - Vec3::Y * GROUND_DOWN, WAY_LAYERS, 0)
            })
            .min_by(|a, b| a.fraction.total_cmp(&b.fraction))
    };
    let hit = down(0.0).or_else(|| down(GROUND_AGAIN));
    let (mut at, mut owner, mut solid) = match hit {
        Some(h) => (h.point + Vec3::Y * GROUND_OVER, h.owner, h.kind != POINT_OWNER),
        None => (p, 0, false),
    };
    if let Some(w) = world.water(at).filter(|w| *w > at.y) {
        at.y = w;
        (owner, solid) = (u32::MAX, false);
    }
    (at, owner, solid)
}

/// `0x57A830` (x360 `0x822E3138`): the outermost corners of an object's box as seen from `from`, moved aside by `out`: the
/// one to the left, then the one to the right, each with its number. From inside its outline: the one point before the
/// nearest face.
fn corners(world: &mut dyn WayWorld, guid: u32, from: Vec3, out: f32) -> Vec<(Vec3, u32)> {
    let Some(b) = world.object(guid) else { return Vec::new() };
    let to_local = b.quat.inverse();
    let p = to_local * Vec3::new(from.x - b.pos.x, 0.0, from.z - b.pos.z);
    let place = |local: Vec3| (b.quat * local + b.pos).with_y(b.pos.y);
    if p.cmpge(b.min).all() && p.cmple(b.max).all() {
        let face = Vec3::select(p.cmplt(Vec3::ZERO), b.min, b.max);
        let mut axis = if (face.z * p.x).abs() <= (face.x * p.z).abs() { 2 } else { 0 };
        if (p[axis] * face.y).abs() < (face[axis] * p.y).abs() {
            axis = 1;
        }
        let scale = if p[axis] == 0.0 { 0.0 } else { face[axis] / p[axis] };
        let mut q = p * scale;
        q[axis] += if q[axis] <= 0.0 { -out } else { out };
        return vec![(place(q), 8)];
    }
    let up = to_local * Vec3::Y;
    let corner = |i: u32| Vec3::new(if i & 4 == 0 { b.min.x } else { b.max.x }, if i & 2 == 0 { b.min.y } else { b.max.y }, if i & 1 == 0 { b.min.z } else { b.max.z });
    let first = (corner(0) - p).cross(up);
    let (mut to_left, mut to_right) = (-first, first);
    let (mut left, mut right) = (0, 0);
    for i in 1..8 {
        let e = corner(i) - p;
        if e.dot(to_left) > 0.0 {
            (to_left, left) = (-e.cross(up), i);
        } else if e.dot(to_right) > 0.0 {
            (to_right, right) = (e.cross(up), i);
        }
    }
    // `0x822E3080`
    let aside = |i: u32, by: f32| {
        let c = place(corner(i));
        (c + Vec3::new(from.z - c.z, 0.0, c.x - from.x).normalize_or_zero() * by, i)
    };
    vec![aside(left, -out), aside(right, out)]
}

/// `0x57C2E0` -> `0x57BED0`: where the line leaves the box of what he stands on, and how far it is down there, negative.
fn ledge(world: &mut dyn WayWorld, from: Vec3, to: Vec3) -> Option<(Blocked, f32)> {
    let stands = world.ray(from + Vec3::Y * STANDS_UP, from - Vec3::Y * STANDS_DOWN, WAY_LAYERS, 0)?;
    let b = world.object(stands.owner)?;
    let to_local = b.quat.inverse();
    let (p, q) = (to_local * (from - b.pos), to_local * (to - b.pos));
    // `0x5832C0` (x360 `0x822EBB28`), the upright axis left out
    let (mut enters, mut leaves) = (f32::MIN, f32::MAX);
    for k in [0, 2] {
        let d = q[k] - p[k];
        if d == 0.0 {
            continue;
        }
        for (gap, t) in [(b.min[k] - p[k], (b.min[k] - p[k]) / d), (p[k] - b.max[k], (b.max[k] - p[k]) / d)] {
            if t > 0.0 {
                if gap >= 0.0 {
                    enters = enters.max(t);
                } else {
                    leaves = leaves.min(t);
                }
            }
        }
    }
    let t = if enters > f32::MIN && enters < leaves { enters } else { leaves };
    if !(0.0..=1.0).contains(&t) {
        return None;
    }
    let edge = from + (to - from) * t;
    let way = (to - from).with_y(0.0).normalize_or_zero();
    let top = edge.with_y(from.y.max(to.y) + STANDS_UP);
    let mut deep = |at: Vec3| world.ray(at, at - Vec3::Y * LEDGE_DEEP, WAY_LAYERS, 0).map_or(1.0, |h| h.fraction);
    let drop = (deep(top - way) - deep(top + way)) * LEDGE_DEEP;
    Some((Blocked { point: edge, fraction: t, owner: stands.owner, by: By::Ledge }, drop))
}

/// The turn about the upright axis that looks along `way`.
pub fn facing(way: Vec3) -> Quat {
    Quat::from_rotation_y(way.x.atan2(way.z))
}

impl Search {
    /// `0x558270` -> `0x57E680`: from where the body is to `goal`. `goal_entity` is who he goes to, `arrive` how close is
    /// close enough (0: there).
    pub fn new(world: &mut dyn WayWorld, body: &AgentBody, goal: Vec3, ignore: u32, human: bool, goal_entity: u32, arrive: f32) -> Search {
        let (goal_ground, ground, _) = on_ground(world, goal);
        let start = Node { parent: None, pos: body.pos, g: 0.0, key: KEY_START, ground: 0 };
        let end = Node { parent: Some(0), pos: goal_ground, g: (goal_ground - body.pos).length(), key: KEY_GOAL, ground };
        let mut s = Search {
            width: body.box_max.x - body.box_min.x,
            height: body.box_max.y,
            clearance: clearance(body.box_min.x, body.box_max.x),
            ignore,
            human,
            goal_entity,
            arrive: (arrive != 0.0).then_some(arrive * arrive),
            start: body.pos,
            goal,
            goal_ground,
            nodes: vec![start, end],
            open: [None; OPEN],
            lengths: [0.0; OPEN],
            best: Some(0),
            closed: HashMap::new(),
            tried: HashSet::new(),
            steps: 0,
            result: None,
            running: true,
            avoid: Vec::new(),
        };
        s.put(1);
        s
    }

    /// `0x57F490`: one more thing to keep clear of, unless the list is full.
    pub fn add_avoid(&mut self, at: Vec3, to: Vec3, id: u32) {
        if self.avoid.len() < AVOID_MOST {
            self.avoid.push(Avoid { at, to, id });
        }
    }

    pub fn progress(&self) -> Progress {
        match (self.result, self.running) {
            (Some(_), _) => Progress::Found,
            (None, true) => Progress::Goes,
            (None, false) => Progress::Failed,
        }
    }

    /// The way found, from the start to the goal (`0x5588F0` turns the chain of parents round).
    pub fn way(&self) -> Vec<RouteNode> {
        let mut out = Vec::new();
        let mut at = self.result;
        while let Some(i) = at {
            let n = &self.nodes[i];
            out.push(RouteNode::at(n.pos, self.clearance, n.key).with_length(n.g));
            at = n.parent;
        }
        out.reverse();
        out
    }

    /// `0x57FB30` (x360 `0x822E79F8`): one step: the best open node is tried.
    pub fn step(&mut self, world: &mut dyn WayWorld) {
        if self.steps > STEPS_MOST {
            self.running = false;
        }
        let Some((best, node)) = self.best.and_then(|b| self.open[b].map(|(n, _)| (b, n))) else {
            self.running = false;
            return;
        };
        if !self.running || self.result.is_some() {
            return;
        }
        self.steps += 1;
        match self.nodes[node].parent {
            Some(parent) => {
                self.open[best] = None;
                self.expand(world, parent, node);
            }
            None => self.running = false,
        }
        self.best = self.pick();
    }

    /// `0x57F520`. It starts from the first place's length, also when nothing is in it any more: then it can find none
    /// shorter and the search is over, though others wait.
    fn pick(&self) -> Option<usize> {
        let mut best = 0;
        for i in 1..OPEN {
            if self.open[i].is_some() && self.lengths[i] < self.lengths[best] {
                best = i;
            }
        }
        self.open[best].map(|_| best)
    }

    /// `0x57E900`: into the first free place, else over the longest.
    fn put(&mut self, node: usize) {
        let mut at = 0;
        if self.open[0].is_some() {
            for i in 1..OPEN {
                if self.open[i].is_none() {
                    at = i;
                    break;
                }
                if self.lengths[i] > self.lengths[at] {
                    at = i;
                }
            }
        }
        let f = (self.goal_ground - self.nodes[node].pos).length() + self.nodes[node].g;
        self.open[at] = Some((node, f));
        self.lengths[at] = f;
    }

    /// `0x57EBE0` -> `0x57E9D0`: a node after `parent`, put on the open list unless the pair was tried, or the place is
    /// known by a way that is longer by a metre or more.
    fn add(&mut self, parent: usize, pos: Vec3, key: u32, ground: u32) {
        let from = self.nodes[parent];
        let g = from.g + (pos - from.pos).length();
        if self.tried.contains(&pair(from.key, key)) {
            return;
        }
        if self.closed.get(&key).is_some_and(|&c| g + 1.0 <= self.nodes[c].g) {
            return;
        }
        self.nodes.push(Node { parent: Some(parent), pos, g, key, ground });
        self.put(self.nodes.len() - 1);
    }

    /// `0x57ECA0`: a place to go round by. One that stands on an object, and higher than the slope allows, is none: that
    /// object is answered.
    fn candidate(&mut self, world: &mut dyn WayWorld, parent: usize, pos: Vec3, key: u32, slope: f32) -> Option<u32> {
        let (at, ground, solid) = on_ground(world, pos);
        let from = self.nodes[parent];
        let way = at - from.pos;
        if solid && ground != from.ground && way.y > way.with_y(0.0).length() * slope {
            return Some(ground);
        }
        self.add(parent, at, key, ground);
        None
    }

    /// `0x57ED50`: a corner; when it lies on another object, the same side of that one, three times at most.
    fn corner(&mut self, world: &mut dyn WayWorld, parent: usize, owner: u32, (pos, i): (Vec3, u32), right: bool, out: f32) {
        let from = self.nodes[parent].pos;
        let mut under = self.candidate(world, parent, pos, pair(owner, i), SLOPE);
        for _ in 0..3 {
            let Some(other) = under else { return };
            let next = corners(world, other, from, out);
            if next.len() < 2 {
                return;
            }
            let (pos, i) = next[usize::from(right)];
            under = self.candidate(world, parent, pos, pair(other, i), SLOPE);
        }
    }

    /// `0x57F630`: the places to go round by what is in the way. False when it is who he goes to.
    fn detour(&mut self, world: &mut dyn WayWorld, parent: usize, hit: &Blocked) -> bool {
        if hit.by == By::Point {
            self.candidate(world, parent, hit.point, place_key(hit.point, 1.0), SLOPE);
            return true;
        }
        if hit.owner == self.goal_entity {
            return false;
        }
        if hit.by == By::Object {
            let out = self.clearance * CORNER_OUT;
            for (i, c) in corners(world, hit.owner, self.nodes[parent].pos, out).into_iter().enumerate() {
                self.corner(world, parent, hit.owner, c, i == 1, out);
            }
        }
        for (hash, at) in world.hints(hit.owner) {
            self.candidate(world, parent, at, pair(hit.owner, hash), HINT_SLOPE);
        }
        true
    }

    /// `0x57F0B0`: what is in the way from one node to the other.
    fn edge(&self, world: &mut dyn WayWorld, a: usize, b: usize) -> Option<Blocked> {
        let lift = Vec3::Y * (self.height * 0.5 + BOX_LIFT);
        let (from, to) = (self.nodes[a].pos + lift, self.nodes[b].pos + lift);
        let drop = if self.human { ledge(world, from, to).filter(|(_, drop)| *drop < LEDGE_MOST).map(|(l, _)| l) } else { None };
        let size = Vec3::new(self.width, self.height - BOX_LIFT, BOX_DEPTH);
        let hit = world.sweep(size, facing(to - from), from, to, self.ignore).filter(|h| h.owner != 0 && drop.is_none_or(|d| h.fraction < d.fraction));
        hit.map(|h| Blocked { point: h.point, fraction: h.fraction, owner: h.owner, by: if h.kind == POINT_OWNER { By::Point } else { By::Object } }).or(drop)
    }

    /// `0x57EF60`: a long edge is cut at 20 m when the ground there is not on the line.
    fn split(&mut self, world: &mut dyn WayWorld, parent: usize, node: usize) -> bool {
        let (a, b) = (self.nodes[parent], self.nodes[node]);
        let d = b.pos - a.pos;
        if d.length_squared() <= EDGE_MOST {
            return false;
        }
        let cut = a.pos + d * (EDGE_MOST / d.length_squared()).sqrt();
        let (at, ground, _) = on_ground(world, cut);
        if (at.y - cut.y).abs() <= SPLIT_HEIGHT {
            return false;
        }
        self.add(parent, at, pair(a.key, b.key), ground);
        true
    }

    /// `0x57F840`
    fn expand(&mut self, world: &mut dyn WayWorld, parent: usize, node: usize) {
        let (a, b) = (self.nodes[parent], self.nodes[node]);
        if !self.tried.insert(pair(a.key, b.key)) || a.key == b.key {
            return;
        }
        if let Some(hit) = self.edge(world, parent, node) {
            let short = self.goal - hit.point;
            if b.key == KEY_GOAL && self.arrive.is_some_and(|r| r > short.x * short.x + short.z * short.z) {
                let d = b.pos - a.pos;
                let at = a.pos + d * (hit.fraction - 1.0 / (d.length() + 1.0e-4));
                // `0x57F390`: he sees it from there, or sees only whom he goes to
                let seen = world.ray(at + Vec3::Y * EYES, self.goal, GOAL_LAYERS, self.ignore).is_none_or(|h| h.owner == self.goal_entity);
                if seen {
                    self.nodes.push(Node { parent: Some(parent), pos: at, g: a.g, key: place_key(at, 2.0), ground: 0 });
                    self.result = Some(self.nodes.len() - 1);
                    return;
                }
            }
            if self.detour(world, parent, &hit) {
                return;
            }
        }
        if self.split(world, parent, node) {
            return;
        }
        if let Some(&known) = self.closed.get(&b.key) {
            if self.nodes[known].g > b.g {
                let k = &mut self.nodes[known];
                (k.parent, k.pos, k.g) = (b.parent, b.pos, b.g);
            }
            return;
        }
        self.closed.insert(b.key, node);
        if b.key == KEY_GOAL {
            self.result = Some(node);
        } else {
            self.add(node, self.goal_ground, KEY_GOAL, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Flat ground and upright boxes on it, each with its owner.
    struct Yard(Vec<(u32, ObjectBox)>);

    fn block(pos: Vec3, half: Vec3) -> ObjectBox {
        ObjectBox { pos, quat: Quat::IDENTITY, min: Vec3::new(-half.x, 0.0, -half.z), max: Vec3::new(half.x, half.y * 2.0, half.z) }
    }

    /// Where a line enters an upright box.
    fn enters(from: Vec3, to: Vec3, min: Vec3, max: Vec3) -> Option<f32> {
        let d = to - from;
        let (mut near, mut far) = (0.0f32, 1.0f32);
        for k in 0..3 {
            if d[k].abs() < 1e-9 {
                if from[k] < min[k] || from[k] > max[k] {
                    return None;
                }
                continue;
            }
            let (a, b) = ((min[k] - from[k]) / d[k], (max[k] - from[k]) / d[k]);
            near = near.max(a.min(b));
            far = far.min(a.max(b));
        }
        (near <= far).then_some(near)
    }

    impl Yard {
        fn cast(&self, from: Vec3, to: Vec3, grow: Vec3) -> Option<Struck> {
            let ground = enters(from, to, Vec3::new(-500.0, -1.0, -500.0), Vec3::new(500.0, 0.0, 500.0)).map(|t| (t, 1));
            let boxes = self.0.iter().filter_map(|(g, b)| Some((enters(from, to, b.pos + b.min - grow, b.pos + b.max + grow)?, *g)));
            boxes.chain(ground).min_by(|a, b| a.0.total_cmp(&b.0)).map(|(t, owner)| Struck { point: from + (to - from) * t, fraction: t, owner, kind: 6 })
        }
    }

    impl WayWorld for Yard {
        fn sweep(&mut self, size: Vec3, _: Quat, from: Vec3, to: Vec3, _: u32) -> Option<Struck> {
            self.cast(from, to, Vec3::splat(size.x * 0.5).with_y(0.0))
        }
        fn ray(&mut self, from: Vec3, to: Vec3, _: u32, _: u32) -> Option<Struck> {
            self.cast(from, to, Vec3::ZERO)
        }
        fn object(&mut self, guid: u32) -> Option<ObjectBox> {
            match guid {
                1 => Some(ObjectBox { pos: Vec3::ZERO, quat: Quat::IDENTITY, min: Vec3::new(-500.0, -1.0, -500.0), max: Vec3::new(500.0, 0.0, 500.0) }),
                _ => self.0.iter().find(|(g, _)| *g == guid).map(|(_, b)| *b),
            }
        }
        fn water(&mut self, _: Vec3) -> Option<f32> {
            None
        }
        fn hints(&mut self, _: u32) -> Vec<(u32, Vec3)> {
            Vec::new()
        }
    }

    fn find(yard: &mut Yard, from: Vec3, to: Vec3) -> (Progress, Vec<RouteNode>, u32) {
        let body = AgentBody { pos: from, quat: [0.0, 0.0, 0.0, 1.0], box_min: Vec3::new(-0.25, 0.0, -0.25), box_max: Vec3::new(0.25, 1.8, 0.25), velocity: Vec3::ZERO };
        let mut s = Search::new(yard, &body, to, 2, true, 0, 0.0);
        while s.progress() == Progress::Goes {
            s.step(yard);
        }
        (s.progress(), s.way(), s.steps)
    }

    /// With nothing between, the way is the straight line: the start and the goal, in one step.
    #[test]
    fn open_ground_is_one_edge() {
        let (p, way, steps) = find(&mut Yard(vec![]), Vec3::new(0.0, 0.0, 18.0), Vec3::new(0.0, 0.0, 5.0));
        assert_eq!((p, way.len(), steps), (Progress::Found, 2, 1));
        assert_eq!((way[0].key, way[1].key), (KEY_START, KEY_GOAL));
        // the original's own node, scene `ai/soldier_goes_around`: (199.83, 0.10, 205.10) for a goal at (200, 205)
        assert!((way[1].pos - Vec3::new(-0.173, 0.1, 5.1)).length() < 1e-3, "{:?}", way[1].pos);
    }

    /// A container squarely between: the way goes round one of its ends, clear of it all along.
    #[test]
    fn a_container_is_walked_around() {
        let mut yard = Yard(vec![(7, block(Vec3::new(0.0, 0.0, 11.0), Vec3::new(3.0, 1.3, 1.2)))]);
        let (p, way, steps) = find(&mut yard, Vec3::new(0.0, 0.0, 18.0), Vec3::new(0.0, 0.0, 5.0));
        assert_eq!(p, Progress::Found, "{steps} steps");
        assert!((3..=5).contains(&way.len()), "{way:?}");
        let grow = Vec3::new(0.25, 0.0, 0.25);
        for w in way.windows(2) {
            let (a, b) = (w[0].pos.with_y(1.0), w[1].pos.with_y(1.0));
            let c = &yard.0[0].1;
            assert!(enters(a, b, c.pos + c.min - grow, c.pos + c.max + grow).is_none(), "{a} to {b}");
        }
    }

    /// The corners seen from straight ahead are the two of the near face, each moved aside; from inside, the nearest face.
    #[test]
    fn the_corners_of_a_box() {
        let mut yard = Yard(vec![(7, block(Vec3::new(0.0, 0.0, 10.0), Vec3::new(3.0, 1.0, 1.0)))]);
        let c = corners(&mut yard, 7, Vec3::ZERO, 0.8);
        assert_eq!(c.len(), 2);
        for (p, _) in &c {
            assert!(p.x.abs() > 3.5 && (p.z - 9.0).abs() < 0.5, "{p}");
        }
        assert!(c[0].0.x * c[1].0.x < 0.0);
        let inside = corners(&mut yard, 7, Vec3::new(0.2, 0.0, 10.5), 0.8);
        assert_eq!(inside.len(), 1);
        assert!((inside[0].0.z - 11.8).abs() < 1e-3 && inside[0].1 == 8, "{inside:?}");
    }

    /// Off a roof 5 m high he is not led over the edge.
    #[test]
    fn a_drop_stops_him() {
        let mut yard = Yard(vec![(7, block(Vec3::ZERO, Vec3::new(5.0, 2.5, 5.0)))]);
        let up = Vec3::Y * 1.15;
        let (l, drop) = ledge(&mut yard, Vec3::new(0.0, 5.0, 0.0) + up, Vec3::new(0.0, 0.0, 20.0) + up).expect("an edge");
        assert!((drop + 5.0).abs() < 1e-3 && (l.point.z - 5.0).abs() < 1e-3, "{drop} {l:?}");
    }
}

/// The exe's functions of this file against the exe's own bytes (`tests/fn_vectors/<va>.yaml`, run by `mercs2_probe
/// fn-vectors` on the PC v1.0 image into `<va>.vec`).
#[cfg(test)]
mod fn_vectors_i2_ai_02 {
    use super::*;
    use crate::fn_vectors_support::{load, returned, word};

    /// A world with nothing in it: the tests only need a [`Search`] to put entries into.
    struct Nothing;

    impl WayWorld for Nothing {
        fn sweep(&mut self, _: Vec3, _: Quat, _: Vec3, _: Vec3, _: u32) -> Option<Struck> {
            None
        }
        fn ray(&mut self, _: Vec3, _: Vec3, _: u32, _: u32) -> Option<Struck> {
            None
        }
        fn object(&mut self, _: u32) -> Option<ObjectBox> {
            None
        }
        fn water(&mut self, _: Vec3) -> Option<f32> {
            None
        }
        fn hints(&mut self, _: u32) -> Vec<(u32, Vec3)> {
            Vec::new()
        }
    }

    fn vec3(b: &[u8], off: usize) -> Vec3 {
        Vec3::new(f32::from_bits(word(b, off)), f32::from_bits(word(b, off + 4)), f32::from_bits(word(b, off + 8)))
    }

    fn bits(v: Vec3) -> [u32; 3] {
        [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()]
    }

    /// A search with `n` entries of zeros, as the record's zeroed list with a count of `n` reads.
    fn search_with(n: usize) -> Search {
        let body = AgentBody { pos: Vec3::ZERO, quat: [0.0, 0.0, 0.0, 1.0], box_min: Vec3::ZERO, box_max: Vec3::ZERO, velocity: Vec3::ZERO };
        let mut s = Search::new(&mut Nothing, &body, Vec3::ZERO, 0, false, 0, 0.0);
        s.avoid = vec![Avoid { at: Vec3::ZERO, to: Vec3::ZERO, id: 0 }; n];
        s
    }

    /// `0x57F490`: the entry (`+0x137C + 0x1C * count`: the stack vector, the `edx` vector, the word) and the count + 1,
    /// when the count is below 16; nothing else of the record changes, and a full list is not written.
    #[test]
    fn fn_0057f490_add_avoid() {
        let v = load(include_str!("../tests/fn_vectors/0057f490.vec"), "0x0057f490");
        let (ok, other) = returned(&v);
        assert_eq!(other, 0);
        assert_eq!(ok.len(), 28);
        let (mut full, mut room) = (0, 0);
        for c in ok {
            let (before, after) = (&c.inputs[0], &c.outputs[0]);
            let count = word(before, 0x153C) as usize;
            let mut s = search_with(count.min(AVOID_MOST));
            s.add_avoid(vec3(&c.inputs[2], 0), vec3(&c.inputs[1], 0), c.input_u32(3));
            // the count of the exe's record is the port's length while the list has room; a full list stays as it was
            let want = if count < AVOID_MOST { count + 1 } else { count };
            assert_eq!(word(after, 0x153C) as usize, want, "case {}: count", c.index);
            if count < AVOID_MOST {
                room += 1;
                assert_eq!(s.avoid.len(), want, "case {}", c.index);
            } else {
                full += 1;
                assert_eq!(s.avoid.len(), AVOID_MOST, "case {}", c.index);
            }
            for (i, e) in s.avoid.iter().enumerate() {
                let o = 0x137C + 0x1C * i;
                assert_eq!(bits(e.at), [word(after, o), word(after, o + 4), word(after, o + 8)], "case {} entry {i} at", c.index);
                assert_eq!(bits(e.to), [word(after, o + 12), word(after, o + 16), word(after, o + 20)], "case {} entry {i} to", c.index);
                assert_eq!(e.id, word(after, o + 24), "case {} entry {i} id", c.index);
            }
            // nothing else of the record moves
            for off in (0..0x153C).step_by(4) {
                let in_list = (0x137C..0x137C + 0x1C * AVOID_MOST).contains(&off);
                if !in_list {
                    assert_eq!(word(before, off), word(after, off), "case {}: +{off:#x}", c.index);
                }
            }
        }
        assert!(full > 0 && room > 0, "both branches are reached: {full} {room}");
    }
}
