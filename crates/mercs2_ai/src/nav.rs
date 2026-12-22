//! Navigation: the route an AI agent follows.
//!
//! The game has no nav mesh. An agent's route is a list of nodes built either from an authored `path`
//! asset (this module's [`append_path`], the PathMove case) or by a time-sliced A* that makes its nodes
//! as it searches. Spec: [`ai_runtime/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/ai_runtime/README.md)
//! §1 and §9; the Path builder is [`reads_impl.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/ai_runtime/reads_impl.md) R1.
//!
//! A route node here carries the fields the builders set: position, clearance and key. The game's node
//! is 0x58 bytes (README §9.3); its follower fields belong to the follower.

use std::collections::BTreeMap;

use mercs2_core::broadcast::{BroadcastQueue, Posted};
use mercs2_core::glam::Vec3;
use mercs2_core::random::Lcg;
use mercs2_core::{WorldBox, WorldBoxQuery};

use crate::search::WayWorld;

/// A point closer than this (squared) to the route's last node is not appended (`FUN_0057C850`,
/// `DAT_00B9B688` = 0.3).
pub const MIN_NODE_SPACING_SQ: f32 = 0.3;
/// Clearance = body width × this + [`CLEARANCE_BIAS`] (`FUN_0055AB50`, `FUN_00558270`: `DAT_00DFDDD8`).
pub const CLEARANCE_SCALE: f32 = 0.7;
/// See [`CLEARANCE_SCALE`] (`DAT_00B92B58`).
pub const CLEARANCE_BIAS: f32 = 0.1;
/// The key of a node built from a `path` asset (or a road): 0 (README §1.7).
pub const KEY_PATH: u32 = 0;

/// An agent's clearance from its body box: (max.x − min.x) × 0.7 + 0.1 — agent `+0x2AC − +0x2A0` in
/// `FUN_0055AB50` and `FUN_00558270`.
pub fn clearance(box_min_x: f32, box_max_x: f32) -> f32 {
    (box_max_x - box_min_x) * CLEARANCE_SCALE + CLEARANCE_BIAS
}

/// Dirty bits of a node (`+0x2C`): bits 0..2 ask for the tangent (`FUN_0057E340`), bit 3 for the arc
/// length (`FUN_0057E5B0`). An append sets 1 on the new node when it has a predecessor and 4 on both.
pub const DIRTY_TANGENT: u32 = 0x7;
pub const DIRTY_ARC: u32 = 0x8;
/// `|in + out|²` at or below this marks a cusp (`FUN_0057E340`, `DAT_00B9854C` = 0.2).
pub const CUSP_SUM_SQ: f32 = 0.2;
/// The arc length is the sum of this many chords minus one along the node's curve (`FUN_0057E5B0` passes 8
/// samples to the integrator at `0x00463890`).
pub const ARC_SAMPLES: u32 = 8;

/// One route node, the fields of the game's 0x58-byte node the route code reads and writes (README §9.3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RouteNode {
    /// `+0x00` / `+0x04`: indices into the route's node pool.
    pub next: Option<usize>,
    pub prev: Option<usize>,
    /// `+0x08`
    pub pos: Vec3,
    /// `+0x14`: the unit tangent.
    pub tangent: Vec3,
    /// `+0x20`
    pub clearance: f32,
    /// `+0x24`: the straight distance to the next node.
    pub chord: f32,
    /// `+0x28`: the arc length to the next node.
    pub arc: f32,
    /// `+0x2C`: [`DIRTY_TANGENT`] / [`DIRTY_ARC`].
    pub dirty: u32,
    /// `+0x34`: the A* cost.
    pub g: f32,
    /// `+0x38`
    pub key: u32,
    /// `+0x44`
    pub cusp: bool,
}

impl RouteNode {
    pub(crate) fn at(pos: Vec3, clearance: f32, key: u32) -> Self {
        RouteNode { next: None, prev: None, pos, tangent: Vec3::ZERO, clearance, chord: 0.0, arc: 0.0, dirty: 0, g: 0.0, key, cusp: false }
    }

    pub(crate) fn with_length(self, g: f32) -> Self {
        RouteNode { g, ..self }
    }
}

/// An agent's route: a node pool and the route record `{first, last}` at agent `+0x2C4`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Route {
    pool: Vec<RouteNode>,
    first: Option<usize>,
    last: Option<usize>,
    /// The nodes' word at `+0x50` that the splice [`Route::prepend`] sets bits in, by node; a node with no entry holds 0.
    stamps: BTreeMap<usize, u32>,
}

impl Route {
    pub fn new() -> Self {
        Route::default()
    }

    /// A route over given nodes (a capture's), with its first and last.
    pub fn from_pool(pool: Vec<RouteNode>, first: Option<usize>, last: Option<usize>) -> Self {
        Route { pool, first, last, stamps: BTreeMap::new() }
    }

    /// Node `i`'s word at `+0x50` (0 until a bit is set in it).
    pub fn stamp(&self, i: usize) -> u32 {
        self.stamps.get(&i).copied().unwrap_or(0)
    }

    /// Set node `i`'s word at `+0x50`.
    pub fn set_stamp(&mut self, i: usize, word: u32) {
        if word == 0 {
            self.stamps.remove(&i);
        } else {
            self.stamps.insert(i, word);
        }
    }

    /// Bring the route `front` in front of this one: `0x57A710` (the SecuROM slot body `0x035C0000`, called by `0x5588F0` at
    /// `0x558942` with agent `+0x2C4`: `self` is the route record the pair's first word names, `front` the one at `+0x2C8`).
    /// The body runs the link `0x57DEF0`, sets `front`'s first to 0, releases the record (`0x57C750`, `0x84ACD0`: its nodes
    /// are not released with it) and clears `+0x2C8`; here `front`'s nodes move into this route's pool and `front` is dropped.
    /// The link: `front`'s last node gets this route's first as its next (`+0x00`), and this route's first gets `front`'s
    /// last as its previous (`+0x04`), with bit 1 in its `+0x2C` word when `front` has a last node; `front`'s last takes bit 4. This
    /// route's first becomes `front`'s first, with no previous node. When this route had no last node, its last becomes
    /// `front`'s last, with no next node, and that node takes bit 4 again. Every node it writes gets `stamp << 16` set in its
    /// `+0x50` word, `stamp` being the global at `0x1175E28`.
    pub fn prepend(&mut self, front: Route, stamp: u32) {
        let base = self.pool.len();
        let shift = |i: Option<usize>| i.map(|i| i + base);
        self.pool.extend(front.pool.iter().map(|n| RouteNode { next: shift(n.next), prev: shift(n.prev), ..*n }));
        for (i, word) in front.stamps {
            self.stamps.insert(i + base, word);
        }
        let (front_first, front_last) = (shift(front.first), shift(front.last));
        let bits = stamp << 16;
        let old_first = self.first;
        if let Some(a) = old_first {
            self.pool[a].prev = front_last;
            if front_last.is_some() {
                self.pool[a].dirty |= 1;
            }
            self.set_stamp(a, self.stamp(a) | bits);
        }
        if let Some(b) = front_last {
            self.pool[b].dirty |= 4;
            self.pool[b].next = old_first;
            self.set_stamp(b, self.stamp(b) | bits);
        }
        self.first = front_first;
        if let Some(b) = front_first {
            self.set_stamp(b, self.stamp(b) | bits);
            self.pool[b].prev = None;
        }
        if self.last.is_none() {
            self.last = front_last;
            if let Some(b) = front_last {
                self.pool[b].dirty |= 4;
                self.set_stamp(b, self.stamp(b) | bits);
                self.pool[b].next = None;
            }
        }
    }

    /// The route a search found (`0x5588F0` -> `0x57DE90`): its nodes linked in order, every one to be worked out anew.
    pub fn of_way(mut pool: Vec<RouteNode>) -> Self {
        let last = pool.len().checked_sub(1);
        for (i, n) in pool.iter_mut().enumerate() {
            (n.prev, n.next) = (i.checked_sub(1), (Some(i) != last).then_some(i + 1));
            // a node is made with bit 1 (x360 `0x822E4AA0`), and gets bit 2 as it is linked (`0x558978`)
            n.dirty |= DIRTY_TANGENT & 6;
        }
        Route { first: last.map(|_| 0), last, pool, stamps: BTreeMap::new() }
    }

    pub fn first(&self) -> Option<usize> {
        self.first
    }

    pub fn last(&self) -> Option<usize> {
        self.last
    }

    pub fn node(&self, i: usize) -> &RouteNode {
        &self.pool[i]
    }

    pub fn node_mut(&mut self, i: usize) -> &mut RouteNode {
        &mut self.pool[i]
    }

    /// The nodes from first to last.
    pub fn nodes(&self) -> Vec<&RouteNode> {
        let mut out = Vec::new();
        let mut n = self.first;
        while let Some(i) = n {
            out.push(&self.pool[i]);
            n = self.pool[i].next;
        }
        out
    }

    /// Append a node at `pos` unless it lies closer than [`MIN_NODE_SPACING_SQ`] to the last node
    /// (`FUN_0057C850`). Returns whether it was appended.
    pub fn append(&mut self, pos: Vec3, clearance: f32, key: u32) -> bool {
        if let Some(l) = self.last {
            let last = self.pool[l].pos;
            let (dx, dz, dy) = (pos.x - last.x, pos.z - last.z, pos.y - last.y);
            if dx * dx + dz * dz + dy * dy < MIN_NODE_SPACING_SQ {
                return false;
            }
        }
        let i = self.pool.len();
        let mut node = RouteNode::at(pos, clearance, key);
        node.prev = self.last;
        if self.last.is_some() {
            node.dirty |= 1;
        }
        node.dirty |= 4;
        self.pool.push(node);
        match self.last {
            Some(l) => {
                self.pool[l].dirty |= 4;
                self.pool[l].next = Some(i);
            }
            None => self.first = Some(i),
        }
        self.last = Some(i);
        true
    }

    /// Bring node `i`'s tangent and arc length up to date (the `+0x2C` test every reader makes before it
    /// uses a node: `FUN_0057E340` on the node and its next, then `FUN_0057E5B0`).
    pub fn refresh(&mut self, i: usize) {
        if self.pool[i].dirty != 0 && self.tangent(i) {
            if let Some(n) = self.pool[i].next {
                self.tangent(n);
            }
            self.arc(i);
        }
    }

    /// `FUN_0057E340`: recompute the tangent (and the chord) when a tangent bit is set; returns whether any
    /// dirty bit is left.
    pub fn tangent(&mut self, i: usize) -> bool {
        let RouteNode { next, prev, pos, dirty, .. } = self.pool[i];
        if dirty & DIRTY_TANGENT != 0 {
            self.pool[i].cusp = false;
            let t = match next {
                None => {
                    self.pool[i].chord = 0.0;
                    self.pool[i].arc = 0.0;
                    match prev {
                        None => Vec3::new(1.0, 0.0, 0.0),
                        Some(p) => normalize(pos - self.pool[p].pos),
                    }
                }
                Some(n) => {
                    let np = self.pool[n].pos;
                    if dirty & 6 != 0 {
                        let d = np - pos;
                        self.pool[i].chord = x87_sqrt(d.z * d.z + d.y * d.y + d.x * d.x);
                        self.pool[i].dirty |= DIRTY_ARC;
                    }
                    let out = normalize(np - pos);
                    match prev {
                        None => out,
                        Some(p) => {
                            let inc = normalize(pos - self.pool[p].pos);
                            let s = Vec3::new(inc.x + out.x, inc.y + out.y, inc.z + out.z);
                            let s2 = s.z * s.z + s.y * s.y + s.x * s.x;
                            if s2 <= CUSP_SUM_SQ {
                                self.pool[i].cusp = true;
                                out
                            } else {
                                let k = (1.0 / (s2 as f64).sqrt()) as f32;
                                Vec3::new(s.x * k, s.y * k, s.z * k)
                            }
                        }
                    }
                }
            };
            self.pool[i].tangent = t;
            self.pool[i].dirty &= !DIRTY_TANGENT;
        }
        self.pool[i].dirty != 0
    }

    /// The tangent a curve arriving at node `i` ends on: the incoming direction at a cusp, else the node's
    /// tangent (x360 `FUN_822E61A0`; the `+0x44` test in `FUN_0057DF70` / `FUN_0057E5B0`).
    pub fn incoming_tangent(&self, i: usize) -> Vec3 {
        let n = &self.pool[i];
        match (n.cusp, n.prev) {
            (true, Some(p)) => normalize(n.pos - self.pool[p].pos),
            _ => n.tangent,
        }
    }

    /// `FUN_0057E5B0`: the arc length to the next node, the sum of the [`ARC_SAMPLES`] − 1 chords along the
    /// Hermite curve with the unit tangents (node tangent, next's incoming tangent); 0 for the last node.
    pub fn arc(&mut self, i: usize) {
        let arc = match self.pool[i].next {
            None => 0.0,
            Some(n) => {
                let (p0, p1) = (self.pool[i].pos, self.pool[n].pos);
                let (m0, m1) = (self.pool[i].tangent, self.incoming_tangent(n));
                let inv = 1.0 / (ARC_SAMPLES - 1) as f32;
                // The integrator (`0x00463896..0x00463C11`): each chord's squared length summed z, y, x in f32,
                // its x87 square root added to the f32 total in extended precision, the sum stored as f32.
                let mut prev = hermite(0.0, p0, p1, m0, m1);
                let mut total = 0.0f32;
                for s in 1..ARC_SAMPLES {
                    let p = hermite(s as f32 * inv, p0, p1, m0, m1);
                    let (dx, dy, dz) = (prev.x - p.x, prev.y - p.y, prev.z - p.z);
                    let d2 = dz * dz + dy * dy + dx * dx;
                    total = ((d2 as f64).sqrt() + total as f64) as f32;
                    prev = p;
                }
                total
            }
        };
        self.pool[i].arc = arc;
        self.pool[i].dirty &= !DIRTY_ARC;
    }

    /// `FUN_0057DF70`: the point at `t` on node `i`'s curve with `tension`, and its unit tangent. The
    /// tangents are scaled by the node's arc length and by `(1 − tension) × 2`. The last node is its own
    /// point and has no tangent.
    pub fn evaluate(&self, i: usize, t: f32, tension: f32) -> (Vec3, Option<Vec3>) {
        let node = &self.pool[i];
        let Some(n) = node.next else { return (node.pos, None) };
        let s = (1.0 - tension) * 2.0;
        let scale = |v: Vec3| Vec3::new(v.x * node.arc * s, v.y * node.arc * s, v.z * node.arc * s);
        let (m0, m1) = (scale(node.tangent), scale(self.incoming_tangent(n)));
        let p1 = self.pool[n].pos;
        (hermite(t, node.pos, p1, m0, m1), Some(normalize(hermite_tangent(t, node.pos, p1, m0, m1))))
    }
}

/// The cubic Hermite point, every operation in f32 in the exe's order (`FUN_0057DF70`):
/// `((p0·h00 + m0·h10) + p1·h01) + m1·h11`.
fn hermite(t: f32, p0: Vec3, p1: Vec3, m0: Vec3, m1: Vec3) -> Vec3 {
    let t2 = t * t;
    let h11 = t2 * t - t2;
    let h01 = (t2 - h11) - h11;
    let h10 = (h11 + t) - t2;
    let h00 = 1.0 - h01;
    let c = |a: f32, b: f32, x: f32, y: f32| ((a * h00 + b * h10) + x * h01) + y * h11;
    Vec3::new(c(p0.x, m0.x, p1.x, m1.x), c(p0.y, m0.y, p1.y, m1.y), c(p0.z, m0.z, p1.z, m1.z))
}

/// The Hermite derivative in the same order (`FUN_0057DF70`'s tangent branch).
fn hermite_tangent(t: f32, p0: Vec3, p1: Vec3, m0: Vec3, m1: Vec3) -> Vec3 {
    let t2 = t * t;
    let h11 = (t2 * 3.0 - t) - t;
    let h01 = (t - t2) * 6.0;
    let h00 = -0.0 - h01;
    let h10 = ((h11 + 1.0) - t) - t;
    let c = |a: f32, b: f32, x: f32, y: f32| ((a * h00 + b * h10) + x * h01) + y * h11;
    Vec3::new(c(p0.x, m0.x, p1.x, m1.x), c(p0.y, m0.y, p1.y, m1.y), c(p0.z, m0.z, p1.z, m1.z))
}

/// `FUN_00401740`: the x87 square root of a float, rounded back to f32 by the caller's store.
fn x87_sqrt(x: f32) -> f32 {
    (x as f64).sqrt() as f32
}

/// `FUN_00401630`: `v / |v|` with `|v|` stored as f32 first and `1/|v|` in f32; the zero vector stays zero.
fn normalize(v: Vec3) -> Vec3 {
    let l = x87_sqrt(v.x * v.x + v.y * v.y + v.z * v.z);
    if l == 0.0 {
        return Vec3::ZERO;
    }
    let k = 1.0 / l;
    Vec3::new(v.x * k, k * v.y, k * v.z)
}

/// `FUN_0057D770` tolerance numerator (`DAT_00B98748` = 0.05) and the factor of the finer one
/// (`DAT_00BBB9D0` = 0.02).
pub const CLOSEST_TOLERANCE: f32 = 0.05;
pub const CLOSEST_TOLERANCE_FINE: f32 = 0.02;
/// `FUN_0057D770`'s parabola steps and the out-of-range steps it allows before it clamps.
pub const CLOSEST_STEPS: u32 = 20;
pub const CLOSEST_RESTARTS: u32 = 3;
/// `FUN_0057DAA0`: the next node wins when its squared distance is below this × the cursor's
/// (`DAT_00DFDDBC` = 1.1).
pub const PROJECTION_PREFER_NEXT: f32 = 1.1;

/// `FUN_00822DA0`: the vertex `t` of the parabola through `(t[i], d[i])`, or the secant root when the three
/// points bend the other way, every operation in f32 in the exe's order.
fn parabola_vertex(t: [f32; 3], d: [f32; 3]) -> f32 {
    let [t0, t1, t2] = t;
    let [d0, d1, d2] = d;
    if (t2 - t0) * (d1 - d0) > (t1 - t0) * (d2 - d0) {
        let dd = d2 - d0;
        if dd == 0.0 {
            return t0 - ((t1 - t0) * d0) / (d1 - d0);
        }
        return t0 - ((t2 - t0) / dd) * d0;
    }
    let denom = (d1 * (t2 - t0) + d2 * (t0 - t1)) + d0 * (t1 - t2);
    if denom == 0.0 {
        return 0.0;
    }
    let num = (d1 * (t2 * t2 - t0 * t0) + d2 * (t0 * t0 - t1 * t1)) + d0 * (t1 * t1 - t2 * t2);
    num / (denom * 2.0)
}

/// A place on a route: a node and the `t` on its curve (the follower's `+0x2CC/+0x2D0` cursor and
/// `+0x2D4/+0x2D8` look-ahead).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cursor {
    pub node: Option<usize>,
    pub t: f32,
}

impl Route {
    /// `FUN_0057D770` (body from x360 `FUN_822E5878`, constants from PC): the `t` on node `i`'s curve closest to
    /// `front` in XZ. It brackets `t = 0, 0.5, 1` and steps the parabola vertex (`FUN_00822DA0`) through them,
    /// replacing the bracket point last found farthest; a vertex outside `[0, 1]` restarts at a random point
    /// near the end it left by (the game's shared random state), three times at most. The last node has no
    /// curve: 0.
    pub fn closest(&mut self, i: usize, front: Vec3, tension: f32, rng: &mut Lcg) -> f32 {
        if self.pool[i].next.is_none() {
            return 0.0;
        }
        self.refresh(i);
        let dist = |r: &Route, t: f32| {
            let (p, _) = r.evaluate(i, t, tension);
            let (dz, dx) = (p.z - front.z, p.x - front.x);
            dz * dz + dx * dx
        };
        let mut t = [0.0f32, 0.5, 1.0];
        let mut d = [dist(self, t[0]), dist(self, t[1]), dist(self, t[2])];
        let tol = CLOSEST_TOLERANCE / self.pool[i].arc;
        let tol2 = tol * CLOSEST_TOLERANCE_FINE;
        let mut farthest = 0.0f32;
        let mut idx = 0usize;
        let mut restarts = 0;
        let mut tn = 0.0f32;
        for _ in 0..CLOSEST_STEPS {
            tn = parabola_vertex(t, d);
            if tn < 0.0 || 1.0 < tn {
                restarts += 1;
                if restarts > CLOSEST_RESTARTS {
                    let c = if tn - 1.0 < 0.0 { tn } else { 1.0 };
                    return if c < 0.0 { 0.0 } else { c };
                }
                let r = rng.next_unit() * 0.5;
                let r = r * r;
                tn = if 0.0 <= tn { 1.0 - r } else { r };
            }
            for k in 0..3 {
                if farthest < d[k] {
                    idx = k;
                    farthest = d[k];
                }
            }
            farthest = dist(self, tn);
            t[idx] = tn;
            d[idx] = farthest;
            if t[1] < t[0] {
                t.swap(0, 1);
                d.swap(0, 1);
            }
            if t[2] < t[1] {
                t.swap(1, 2);
                d.swap(1, 2);
                if t[1] < t[0] {
                    t.swap(0, 1);
                    d.swap(0, 1);
                }
            }
            if t[1] - t[0] < tol2 {
                return (t[0] + t[1]) * 0.5;
            }
            if t[2] - t[1] < tol2 {
                return (t[2] + t[1]) * 0.5;
            }
            if t[2] - t[0] <= tol {
                return tn;
            }
        }
        tn
    }

    /// `FUN_0057DAA0`: move `cursor` to the point of the route nearest `front`. From the cursor node (the route's
    /// first when there is none) it walks back while the closest `t` is at or before 0, then from the cursor's
    /// original next forward while the closest `t` is at or past 1; it takes that forward point when the route
    /// between the two is shorter than `radius` and the forward point is nearer, by [`PROJECTION_PREFER_NEXT`],
    /// in XZ. Returns false only for an empty route.
    pub fn project(&mut self, cursor: &mut Cursor, front: Vec3, tension: f32, radius: f32, rng: &mut Lcg) -> bool {
        if cursor.node.is_none() {
            cursor.node = self.first;
        }
        let Some(start) = cursor.node else { return false };
        let orig_next = self.pool[start].next;
        let mut n0 = start;
        let mut t0 = self.closest(n0, front, tension, rng);
        while t0 <= 0.0 {
            match self.pool[n0].prev {
                None => {
                    t0 = 0.0;
                    break;
                }
                Some(p) => {
                    t0 = self.closest(p, front, tension, rng);
                    n0 = p;
                }
            }
        }
        if let Some(next) = orig_next {
            let mut n1 = next;
            let mut t1 = self.closest(n1, front, tension, rng);
            let mut reached_end = false;
            while 1.0 <= t1 {
                match self.pool[n1].next {
                    None => {
                        t1 = 1.0;
                        reached_end = true;
                        break;
                    }
                    Some(nx) => {
                        t1 = self.closest(nx, front, tension, rng);
                        n1 = nx;
                    }
                }
            }
            if reached_end || 0.0 <= t1 {
                let span = (1.0 - t0) * self.pool[start].arc + self.pool[next].arc * t1;
                if span < radius {
                    let (p0, _) = self.evaluate(n0, t0, tension);
                    let (p1, _) = self.evaluate(n1, t1, tension);
                    let d0 = (p0.x - front.x) * (p0.x - front.x) + (p0.z - front.z) * (p0.z - front.z);
                    let d1 = (p1.z - front.z) * (p1.z - front.z) + (p1.x - front.x) * (p1.x - front.x);
                    if d1 < d0 * PROJECTION_PREFER_NEXT {
                        cursor.node = Some(n1);
                        cursor.t = t1;
                        return true;
                    }
                }
            }
        }
        cursor.node = Some(n0);
        cursor.t = t0;
        true
    }
}

/// `+0x360` bits (PC order; x360 bit b = PC bit 7 − b).
pub const FOLLOW_GUARD: u8 = 0x01;
pub const FOLLOW_FOLLOWED: u8 = 0x02;
pub const FOLLOW_END: u8 = 0x04;
pub const FOLLOW_UNGUARDED: u8 = 0x08;
/// `FUN_005799C0` evaluates its cusp probe point at this tension (`DAT_00BBB99C` = 0.5).
pub const PROBE_TENSION: f32 = 0.5;
/// `FUN_00579D40`: the projection radius is at least this (`DAT_00BA8990` = 3.0) and half the body's largest
/// extent (`DAT_00BBB99C`).
pub const MIN_RADIUS: f32 = 3.0;
/// Look-ahead: reach = length × this (`DAT_00DFDDD8` = 0.7); default max step = radius × [`MAX_STEP_SCALE`]
/// (`DAT_00BA8724` = 0.4); the march's least step = base × [`MARCH_MIN_STEP`] (`DAT_00B92B58` = 0.1); it stops
/// at base × [`MARCH_MAX`] (`DAT_00B92874` = 2.0).
pub const REACH_SCALE: f32 = 0.7;
pub const MAX_STEP_SCALE: f32 = 0.4;
pub const MARCH_MIN_STEP: f32 = 0.1;
pub const MARCH_MAX: f32 = 2.0;
/// `+0x328` decays at this × dt on an accepted look-ahead (`DAT_00B9B700` = 5.0).
pub const REJECT_DECAY: f32 = 5.0;
/// `+0x324`'s denominator epsilon (`DAT_00B977F8` = 1e-4).
pub const TARGET_DOT_EPSILON: f32 = 1e-4;

impl Route {
    /// `FUN_005799C0`: move `at` along the route by `dist` and return the point there (offset sideways by
    /// `offset`) with its tangent and whether the route's end was reached. Starting from `old` (the
    /// follower's last target and look-ahead tangent) when `dist` takes it nowhere. At a cusp node farther than
    /// `max_step` from the probe point it stops on that node, unoffset.
    pub fn advance(&mut self, at: &mut Cursor, dist: f32, max_step: f32, tension: f32, offset: f32, old: (Vec3, Vec3)) -> (Vec3, Vec3, bool) {
        let (mut p, mut tan) = old;
        let mut end = false;
        let node = at.node.expect("advance from a node");
        self.refresh(node);
        let (probe, _) = self.evaluate(node, at.t, PROBE_TENSION);
        let mut rem = self.pool[node].arc * at.t + dist;
        loop {
            if rem <= 0.0 {
                break;
            }
            let n = at.node.expect("on a node");
            self.refresh(n);
            rem -= self.pool[n].arc;
            if 0.0 < rem {
                let Some(nx) = self.pool[n].next else {
                    p = self.pool[n].pos;
                    tan = self.pool[n].tangent;
                    at.t = 0.0;
                    end = true;
                    break;
                };
                let ms2 = max_step * max_step;
                if 0.0 < ms2 && self.pool[nx].cusp {
                    let q = self.pool[nx].pos;
                    let (dz, dy, dx) = (probe.z - q.z, probe.y - q.y, probe.x - q.x);
                    if ms2 < dz * dz + dy * dy + dx * dx {
                        at.node = Some(nx);
                        self.refresh(nx);
                        at.t = 0.0;
                        return (q, self.pool[nx].tangent, end);
                    }
                }
                at.node = Some(nx);
            } else {
                let t = rem / self.pool[n].arc + 1.0;
                at.t = t;
                let (q, qt) = self.evaluate(n, t, tension);
                p = q;
                tan = qt.expect("a node with a positive arc length has a next");
            }
        }
        let out = Vec3::new((-0.0 - tan.z) * offset + p.x, offset * 0.0 + p.y, offset * tan.x + p.z);
        (out, tan, end)
    }

    /// The trim (`FUN_0057DD30` → moved code `0x02910000`; body from x360 `FUN_822E5D28`): the nodes before the
    /// cursor leave the route, the cursor node becomes its first and loses its prev. Nothing is re-dirtied.
    pub fn trim_to(&mut self, i: usize) {
        self.first = Some(i);
        self.pool[i].prev = None;
    }
}

/// The follower block, agent `+0x2C4..+0x363` (README §9.2; `follower_spec.md`).
#[derive(Clone, Debug, PartialEq)]
pub struct Follower {
    /// `+0x2CC/+0x2D0`
    pub cursor: Cursor,
    /// `+0x2D4/+0x2D8`
    pub ahead: Cursor,
    /// `+0x2DC`: the steering target.
    pub target: Vec3,
    /// `+0x2E8`
    pub ahead_tangent: Vec3,
    /// `+0x2F4`: the cursor's next node's position (its own when last).
    pub next_pos: Vec3,
    /// `+0x300`
    pub cursor_tangent: Vec3,
    /// `+0x30C`
    pub cursor_point: Vec3,
    /// `+0x318`: the cursor point's XZ distance from the front point less the node's clearance.
    pub lateral: f32,
    /// `+0x31C`
    pub distance: f32,
    /// `+0x320`
    pub tangent_dot: f32,
    /// `+0x324`
    pub target_dot: f32,
    /// `+0x328`
    pub reject_time: f32,
    /// `+0x32C`: route length left before the next look-ahead cast.
    pub cast_distance: f32,
    /// `+0x330`
    pub cast_timer: f32,
    /// `+0x334`: the repair retry timer.
    pub repair_timer: f32,
    /// `+0x338`: the entity the last look-ahead cast hit, 0 for none.
    pub blocked: u32,
    /// `+0x33C`
    pub ignore: u32,
    /// `+0x340`
    pub goal_entity: u32,
    /// `+0x344`: the look-ahead base length.
    pub base: f32,
    /// `+0x354`: the sideways offset of the target.
    pub offset: f32,
    /// `+0x358`
    pub tension: f32,
    /// `+0x35C`
    pub width: f32,
    /// `+0x360`, PC bit order: [`FOLLOW_GUARD`], [`FOLLOW_FOLLOWED`], [`FOLLOW_END`], [`FOLLOW_UNGUARDED`].
    pub flags: u8,
}

/// What the follower knows of its agent (agent `+0x280..+0x2B7`, `+0x37C`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AgentBody {
    pub pos: Vec3,
    /// `(x, y, z, w)`
    pub quat: [f32; 4],
    pub box_min: Vec3,
    pub box_max: Vec3,
    pub velocity: Vec3,
}

impl AgentBody {
    /// `FUN_00559870` (body from x360 `FUN_822C02A0`): the point the body's box front is at, position + the
    /// quaternion's forward × `box_max.z`, with `2 / |q|²` (`DAT_00B92874`).
    pub fn front(&self) -> Vec3 {
        let [qx, qy, qz, qw] = self.quat;
        let s = 2.0 / (qx * qx + qy * qy + qz * qz + qw * qw);
        let (ws, zs) = (qw * s, qz * s);
        let fz = (qz * zs + qw * ws) - 1.0;
        let l = self.box_max.z;
        Vec3::new(self.pos.x + (qx * zs + qy * ws) * l, self.pos.y + (qy * zs - qx * ws) * l, self.pos.z + fz * l)
    }
}

/// The follower's look-ahead cast (`FUN_0057B580`, the world shape cast `FUN_00414DE0`, owned by
/// ws-worldcast; spec `follower_spec.md` step 9): from `from` to `to` with the box `box_size`, filter
/// `0x6008651E`, ignoring `ignore`; the hit entity or 0.
pub trait LookAheadCast {
    fn cast(&mut self, from: Vec3, to: Vec3, box_size: Vec3, ignore: u32) -> u32;
}

/// The look-ahead cast's box height (`DAT_00BEAB38` = 1.4) and the target lift (`DAT_00DFDDBC` = 1.1);
/// the cast starts 1.0 above the front point (`DAT_00B9B664`).
pub const CAST_HEIGHT: f32 = 1.4;
pub const CAST_TARGET_LIFT: f32 = 1.1;
/// The look-ahead cast's period after a hit (`DAT_00BBB99C` = 0.5); a miss adds a draw in `[0, 1)`.
pub const CAST_PERIOD: f32 = 0.5;
pub const BASE_ON_FOOT: f32 = 1.5;
pub const TENSION_ON_FOOT: f32 = 0.8;
pub const TENSION_VEHICLE: f32 = 0.5;

/// The follower reset's (x360 `FUN_822E2318`) look-ahead cast budget, cast timer and base (x360 `DAT_820C77A4` =
/// 2.0; on PC `+0x32C` / `+0x330` read 2.0 on every agent of the captures that has no cursor).
pub const RESET_CAST: f32 = 2.0;
/// The follower reset's tension (x360 `DAT_820D9EDC` = 0.5) and width (x360 `DAT_820C7734` = 0.4). On PC the
/// per-route setup [`Follower::setup`] overwrites both, so the captures cannot show them.
pub const RESET_TENSION: f32 = 0.5;
pub const RESET_WIDTH: f32 = 0.4;

impl Follower {
    /// The follower reset (body from x360 `FUN_822E2318`, called by the agent ctor `FUN_822BD478` at
    /// `0x822BD5DC` and inlined again at its end; the PC copy is SecuROM VM code). It writes this subset and
    /// leaves the other fields as they are: no cursor and no look-ahead node, the distances, the reject time and the
    /// offset 0, the cast budget, cast timer and base [`RESET_CAST`], no blocked, ignored or goal entity,
    /// [`RESET_TENSION`], [`RESET_WIDTH`], and in `+0x360` (x360 `& 0x2F | 0x80`, bits mirrored) [`FOLLOW_GUARD`]
    /// set, [`FOLLOW_FOLLOWED`] and [`FOLLOW_UNGUARDED`] clear, [`FOLLOW_END`] and the high nibble kept. Its writes
    /// to `+0x348` / `+0x34C` / `+0x350` (0.6, 0.9, 0.2; the same on PC in every captured agent) have no reader in
    /// the port and are not held. The route record pointer `+0x2C4` it clears is the agent's [`Route`].
    pub fn reset(&mut self) {
        self.cursor.node = None;
        self.ahead.node = None;
        self.lateral = 0.0;
        self.distance = 0.0;
        self.reject_time = 0.0;
        self.cast_distance = RESET_CAST;
        self.cast_timer = RESET_CAST;
        self.blocked = 0;
        self.ignore = 0;
        self.goal_entity = 0;
        self.base = RESET_CAST;
        self.offset = 0.0;
        self.tension = RESET_TENSION;
        self.width = RESET_WIDTH;
        self.flags = (self.flags & !(FOLLOW_FOLLOWED | FOLLOW_UNGUARDED)) | FOLLOW_GUARD;
    }

    /// `FUN_00579D40` (native on PC; `follower_spec.md`): one follower step from the body's front point
    /// ([`AgentBody::front`]). Projects the cursor onto the route, trims the passed nodes, evaluates the
    /// cursor, marches the look-ahead out to the target the steer aims at, and for a human runs the look-ahead
    /// cast when its timer or distance budget is spent. `max_step_override` is `DAT_0198D9D4` (0 in the exe).
    /// Returns whether the cursor was placed (PC flag [`FOLLOW_FOLLOWED`]).
    ///
    /// On a cursor at the route's last node `FUN_0057DF70` (`0x0057DF70`) writes no tangent, so `+0x300` keeps its
    /// previous value; `+0x320` and `+0x324` read that field's stack copy, which the exe leaves uninitialised.
    pub fn step(&mut self, route: &mut Route, body: &AgentBody, is_human: bool, dt: f32, max_step_override: f32, rng: &mut Lcg, cast: &mut dyn LookAheadCast) -> bool {
        let front = body.front();
        self.repair_timer -= dt;
        let old_t = self.cursor.t;
        let mut dt_route = self.cursor.t;
        let mut followed = false;
        if route.first().is_some() {
            let ext = body.box_max - body.box_min;
            let mut half = ext.x;
            if half < ext.y {
                half = ext.y;
            }
            if half < ext.z {
                half = ext.z;
            }
            let mut half = half * 0.5;
            if half < MIN_RADIUS {
                half = MIN_RADIUS;
            }
            let v = body.velocity;
            let speed = ((v.x * v.x + v.y * v.y + v.z * v.z) as f64).sqrt();
            let travel = speed * dt as f64;
            let radius = if travel < half as f64 { half } else { travel as f32 };
            let mut cursor = self.cursor;
            if route.project(&mut cursor, front, self.tension, radius, rng) {
                self.cursor = cursor;
                dt_route = self.cursor.t - old_t;
                if dt_route < 0.0 {
                    dt_route += 1.0;
                }
                let c = self.cursor.node.expect("a placed cursor");
                route.trim_to(c);
                route.refresh(c);
                let (p, t) = route.evaluate(c, self.cursor.t, self.tension);
                if let Some(t) = t {
                    self.cursor_tangent = t;
                }
                self.cursor_point = p;
                let (dx, dz) = (p.x - front.x, p.z - front.z);
                let dist = ((dx * dx + dz * dz) as f64).sqrt() as f32;
                self.distance = dist;
                let lateral = dist - route.node(c).clearance;
                self.lateral = lateral;
                let mut len = self.base;
                if 0.0 < lateral {
                    let k = len * 0.5 * len * 0.5;
                    len = (k / (lateral * lateral + k)) * len;
                }
                let reach = len * REACH_SCALE;
                let default_step = radius * MAX_STEP_SCALE;
                let (mut accept, mut probe, mut ahead_p, mut ahead_t, mut end);
                loop {
                    probe = self.cursor;
                    let ms = if max_step_override <= 0.0 { default_step } else { max_step_override };
                    let r = route.advance(&mut probe, len, ms, self.tension, self.offset, (self.target, self.ahead_tangent));
                    ahead_p = r.0;
                    ahead_t = r.1;
                    end = r.2;
                    accept = true;
                    let f = self.flags;
                    if f & FOLLOW_GUARD != 0 && f & FOLLOW_FOLLOWED != 0 && f & FOLLOW_UNGUARDED == 0 {
                        if let Some(old) = self.ahead.node {
                            if probe.node == Some(old) {
                                accept = !(probe.t <= self.ahead.t);
                            } else if probe.node == route.node(old).prev {
                                accept = false;
                            }
                        }
                    }
                    let (ex, ez) = (front.x - ahead_p.x, front.z - ahead_p.z);
                    let d = ((ex * ex + ez * ez) as f64).sqrt() as f32;
                    let floor = self.base * MARCH_MIN_STEP;
                    let mut stepd = reach - d;
                    if stepd <= floor {
                        stepd = floor;
                    }
                    len = stepd + len;
                    if !(d < reach && len < self.base * MARCH_MAX && !end) {
                        break;
                    }
                }
                if accept {
                    self.ahead = probe;
                    self.target = ahead_p;
                    self.ahead_tangent = ahead_t;
                    self.flags = (self.flags & !FOLLOW_END) | if end { FOLLOW_END } else { 0 };
                    if 0.0 < self.reject_time {
                        self.reject_time -= dt * REJECT_DECAY;
                        if self.reject_time < 0.0 {
                            self.reject_time = 0.0;
                        }
                    }
                } else {
                    self.reject_time += dt;
                }
                let n = route.node(c).next.unwrap_or(c);
                self.next_pos = route.node(n).pos;
                let (dx, dy, dz) = (self.target.x - front.x, self.target.y - front.y, self.target.z - front.z);
                let ct = self.cursor_tangent;
                let at = self.ahead_tangent;
                self.tangent_dot = at.z * ct.z + at.y * ct.y + at.x * ct.x;
                // `0x0057A256..0x0057A2CD`: the dot product runs on the x87 stack (products and sums at
                // extended precision, y then x then z), is stored as f32, and is divided by `|d| + 1e-4` at
                // extended precision.
                let num = (((dy as f64 * ct.y as f64) + (dx as f64 * ct.x as f64)) + dz as f64 * ct.z as f64) as f32;
                let len3 = ((dx * dx + dz * dz + dy * dy) as f64).sqrt();
                self.target_dot = (num as f64 / (len3 + TARGET_DOT_EPSILON as f64)) as f32;
                followed = true;
            }
        }
        if let Some(c) = self.cursor.node {
            let timer = self.cast_timer;
            self.cast_timer = timer - dt;
            let budget = self.cast_distance - route.node(c).chord * dt_route;
            self.cast_distance = budget;
            if is_human && (timer - dt < 0.0 || budget < 0.0) {
                self.look_ahead_cast(front, rng, cast);
            }
        }
        self.flags = (self.flags & 0xF5) | if followed { FOLLOW_FOLLOWED } else { 0 };
        followed
    }

    /// `FUN_00579D40`'s cast branch (`0x0057A13F..`; the cast is `FUN_0057B580`): from the front point lifted
    /// 1.0 to the target lifted [`CAST_TARGET_LIFT`], shortened to `base × 1.4` when longer than `base`, with the
    /// box `(width, 1.4, width)`; the hit entity goes to `+0x338`, the timer restarts at [`CAST_PERIOD`] (plus a
    /// draw on a miss) and the distance budget at `base`.
    fn look_ahead_cast(&mut self, front: Vec3, rng: &mut Lcg, cast: &mut dyn LookAheadCast) {
        let from = Vec3::new(front.x, front.y + 1.0, front.z);
        let mut to = Vec3::new(self.target.x, self.target.y + CAST_TARGET_LIFT, self.target.z);
        let (dx, dy, dz) = (to.x - from.x, to.y - from.y, to.z - from.z);
        let d2 = dx * dx + dz * dz + dy * dy;
        if self.base * self.base < d2 {
            let k = (self.base / ((d2 as f64).sqrt() as f32)) * CAST_HEIGHT;
            to = Vec3::new(dx * k + from.x, dy * k + from.y, dz * k + from.z);
        }
        let hit = cast.cast(from, to, Vec3::new(self.width, CAST_HEIGHT, self.width), self.ignore);
        self.blocked = hit;
        self.cast_timer = if hit == 0 { rng.next_unit() + CAST_PERIOD } else { CAST_PERIOD };
        self.cast_distance = self.base;
    }

    /// `FUN_0055AC80` (body from x360 `FUN_822C1520`): the follower's per-route setup. Width from the box,
    /// the cast ignores the vehicle (else the agent), look-ahead base 1.5 on foot (`DAT_00B9C650`) or 1.5 × the
    /// vehicle box depth, tension 0.8 on foot (`DAT_00B9852C`) or 0.5 in a vehicle (`DAT_00BBB99C`).
    pub fn setup(&mut self, body: &AgentBody, entity: u32, vehicle: u32) {
        self.width = body.box_max.x - body.box_min.x;
        self.ignore = if vehicle == 0 { entity } else { vehicle };
        self.base = if vehicle == 0 { BASE_ON_FOOT } else { (body.box_max.z - body.box_min.z) * BASE_ON_FOOT };
        self.tension = if vehicle == 0 { TENSION_ON_FOOT } else { TENSION_VEHICLE };
    }
}

/// One record of the entity command queue (`FUN_004BDEE0`, 0x18 bytes: `{entity, kind, x, y, z, extra}`).
/// The AI posts kind [`COMMAND_MOVE`] and [`COMMAND_LOOK`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityCommand {
    /// `+0x00`: the entity handle (`agent + 0x27C`).
    pub entity: u32,
    /// `+0x04`
    pub kind: u32,
    /// `+0x08..+0x14`
    pub vector: Vec3,
    /// `+0x14`: 0 in every record the steer posts.
    pub extra: u32,
}

/// The entity command queue as the exe has it: 1024 records of 0x18 bytes, one byte of consumer mask.
pub type EntityCommandQueue = BroadcastQueue<EntityCommand, u8>;

/// The steer's move command: the horizontal velocity request, `kind = 1`.
pub const COMMAND_MOVE: u32 = 1;
/// The steer's look command: the direction to face, `kind = 2`.
pub const COMMAND_LOOK: u32 = 2;
/// `FUN_0056A110`: the movement lock is `agent+0x7BC >= 0` (`DAT_00B9B690` = 0.0) and `<= 1e-4` (`DAT_00B977F8`).
pub const STEER_LOCK_CEIL: f32 = 1e-4;
/// Near the target the speed is scaled by `1 − 0.1 / (dist + 0.1)` (`DAT_00B92B58`) inside this distance
/// (`DAT_00D2D840` = 0.6).
pub const STEER_SLOWDOWN_DIST: f32 = 0.6;
pub const STEER_SLOWDOWN_EPS: f32 = 0.1;
/// A speed above 1e-4 and under [`STEER_SLOWDOWN_EPS`] is raised to it (`FUN_0056A110` `0x0056A201..0x0056A20F`).
pub const STEER_MIN_SPEED: f32 = 0.1;
/// The divisor's bias (`DAT_00B97EEC` = 0.01).
pub const STEER_DIST_BIAS: f32 = 0.01;
/// `agent + 0x14` under this mask (bits 17 to 20: his posture) equal to [`STEER_EVENT_MODE`] (on one knee) makes the
/// steer post an event (`FUN_0056A8F0`).
pub const STEER_EVENT_MASK: u32 = 0x1E_0000;
pub const STEER_EVENT_MODE: u32 = 0x2_0000;

/// What the steer reads of its agent.
#[derive(Clone, Copy, Debug)]
pub struct SteerAgent {
    /// `+0x27C`
    pub entity: u32,
    /// `+0x280` / `+0x288`: the XZ position.
    pub pos: Vec3,
    /// `+0x370`: the destination.
    pub destination: Vec3,
    /// `+0x7BC`: the movement-lock timer.
    pub lock_timer: f32,
    /// `+0x7C4`: bit 1 lifts the lock.
    pub lock_flags: u8,
    /// `+0x14`
    pub mode: u32,
}

/// The arguments of `FUN_0056A110`: the speed, whether to post the look command, whether to slow near the
/// target (the action bodies pass `byte[agent+0x18] >> 5 & 1`), and the vector added to the aim.
#[derive(Clone, Copy, Debug)]
pub struct SteerRequest {
    pub speed: f32,
    pub look: bool,
    pub near_slowdown: bool,
    pub p4: Vec3,
}

/// The obstacle-avoidance stage the steer runs its move vector through (`FUN_0055D860`, agent `+0x918`). It
/// returns the vector unchanged when its `+0x44` bit 2 is clear.
pub trait Avoidance {
    fn apply(&mut self, move_vector: &mut Vec3) -> Result<(), String>;
}

/// What a steer call answers, before it is posted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Steering {
    /// The return value: false when the movement lock held and the move is zero.
    pub moved: bool,
    /// The move: the direction, as long as the speed.
    pub velocity: Vec3,
    /// The unscaled direction, when the caller asked him to look there.
    pub look: Option<Vec3>,
    /// `FUN_0056A8F0`: he is on one knee and has more than [`STEER_RISE_DIST`] to go, so he is told to stand up.
    pub rises: bool,
}

/// What a steer call posted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Steered {
    /// The return value: false when the movement lock held and a zero move was posted.
    pub moved: bool,
    pub move_post: Posted,
    pub look_post: Option<Posted>,
    /// [`Steering::rises`]
    pub rises: bool,
}

/// How far a kneeling agent goes on his knees (`DAT_00BA8990`).
pub const STEER_RISE_DIST: f32 = 3.0;

impl Follower {
    /// `FUN_0056A110` (PC native; `steer_spec.md`): the AI's per-frame move input. Aims at the look-ahead target
    /// (`+0x2DC`) when the follower has a cursor (`+0x360` bit 2), else at the destination, adds `p4`, scales to
    /// `speed` (slowed near the target when `near_slowdown`), runs the vector through `avoidance` and posts it to
    /// the entity command queue as [`COMMAND_MOVE`]; with `look` it also posts [`COMMAND_LOOK`] with the unscaled
    /// direction. A held movement lock posts a zero move instead.
    pub fn steer(&self, agent: &SteerAgent, request: &SteerRequest, avoidance: &mut dyn Avoidance, queue: &mut EntityCommandQueue) -> Result<Steered, String> {
        let s = self.steering(agent, request, &Route::new(), avoidance)?;
        let post = |queue: &mut EntityCommandQueue, kind: u32, vector: Vec3| queue.post(EntityCommand { entity: agent.entity, kind, vector, extra: 0 });
        let move_post = post(queue, COMMAND_MOVE, s.velocity);
        let look_post = s.look.map(|to| post(queue, COMMAND_LOOK, to));
        Ok(Steered { moved: s.moved, move_post, look_post, rises: s.rises })
    }

    /// `FUN_0057A5E0`: more than `distance` of the route is left; also without a cursor on it.
    pub fn farther_than(&self, route: &Route, distance: f32) -> bool {
        let Some(at) = self.cursor.node else { return true };
        let mut left = distance - (1.0 - self.cursor.t) * route.node(at).arc;
        let mut next = route.node(at).next;
        while let Some(i) = next.filter(|_| left > 0.0) {
            left -= route.node(i).arc;
            next = route.node(i).next;
        }
        left <= 0.0
    }

    /// The reckoning of [`Self::steer`], with nothing posted. `route` is the one the cursor is on.
    pub fn steering(&self, agent: &SteerAgent, request: &SteerRequest, route: &Route, avoidance: &mut dyn Avoidance) -> Result<Steering, String> {
        let SteerRequest { speed, look, near_slowdown, p4 } = *request;
        if agent.lock_timer >= 0.0 && agent.lock_flags & 2 == 0 && STEER_LOCK_CEIL >= agent.lock_timer {
            return Ok(Steering { moved: false, velocity: Vec3::ZERO, look: None, rises: false });
        }
        let target = if self.flags & FOLLOW_FOLLOWED != 0 { self.target } else { agent.destination };
        let dx = p4.x + (target.x - agent.pos.x);
        let dz = p4.z + (target.z - agent.pos.z);
        let dist = ((dz * dz + dx * dx) as f64).sqrt() as f32;
        let mut s = speed;
        if near_slowdown && STEER_SLOWDOWN_DIST > dist {
            s = (1.0 - STEER_SLOWDOWN_EPS / (dist + STEER_SLOWDOWN_EPS)) * speed;
        }
        if s > 1e-4 && STEER_SLOWDOWN_EPS > s {
            s = STEER_MIN_SPEED;
        }
        let scale = s / (dist + STEER_DIST_BIAS);
        // the other way to it is the avoidance block's word `+0x70` bit 1, which nothing in the port sets
        let rises = agent.mode & STEER_EVENT_MASK == STEER_EVENT_MODE && self.farther_than(route, STEER_RISE_DIST);
        let mut mv = Vec3::new(dx * scale, scale * 0.0, dz * scale);
        avoidance.apply(&mut mv)?;
        Ok(Steering { moved: true, velocity: mv, look: look.then(|| Vec3::new(dx, 0.0, dz)), rises })
    }

    /// `0x558450`, the follower's part: nothing is left of the way and of where he was on it.
    pub fn leave(&mut self) {
        self.flags &= !(FOLLOW_FOLLOWED | FOLLOW_UNGUARDED);
        (self.cursor.node, self.ahead.node) = (None, None);
        (self.reject_time, self.lateral, self.distance, self.offset) = (0.0, 0.0, 0.0, 0.0);
        (self.cast_distance, self.cast_timer) = (RESET_CAST, RESET_CAST);
        (self.blocked, self.ignore, self.goal_entity) = (0, 0, 0);
    }

    /// `FUN_00558A50`, the follower's part: a new destination. The cursor, the look-ahead and their distances start
    /// anew, and [`Self::setup`] reads the body.
    pub fn restart(&mut self, body: &AgentBody, entity: u32, vehicle: u32) {
        self.flags &= !(FOLLOW_FOLLOWED | FOLLOW_UNGUARDED);
        (self.cursor.node, self.ahead.node) = (None, None);
        (self.reject_time, self.lateral, self.distance, self.offset) = (0.0, 0.0, 0.0, 0.0);
        (self.cast_distance, self.cast_timer) = (RESET_CAST, RESET_CAST);
        (self.blocked, self.goal_entity) = (0, 0);
        self.setup(body, entity, vehicle);
    }
}

/// A placed entity's transform as the game stores it: position and the quaternion `(x, y, z, w)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityTransform {
    pub pos: Vec3,
    pub quat: [f32; 4],
}

impl EntityTransform {
    /// A local point in world space as `FUN_00824D90` computes it: normalise the quaternion
    /// (`D3DXQuaternionNormalize`), build its rotation matrix (`D3DXMatrixRotationQuaternion`), rotate the
    /// point as a row vector (`D3DXVec3TransformNormal`), add the position.
    pub fn to_world(&self, p: [f32; 3]) -> Vec3 {
        let [qx, qy, qz, qw] = self.quat;
        let len = (qx * qx + qy * qy + qz * qz + qw * qw).sqrt();
        let (x, y, z, w) = (qx / len, qy / len, qz / len, qw / len);
        let m11 = 1.0 - 2.0 * (y * y + z * z);
        let m12 = 2.0 * (x * y + z * w);
        let m13 = 2.0 * (x * z - y * w);
        let m21 = 2.0 * (x * y - z * w);
        let m22 = 1.0 - 2.0 * (x * x + z * z);
        let m23 = 2.0 * (y * z + x * w);
        let m31 = 2.0 * (x * z + y * w);
        let m32 = 2.0 * (y * z - x * w);
        let m33 = 1.0 - 2.0 * (x * x + y * y);
        let [px, py, pz] = p;
        Vec3::new(
            self.pos.x + (px * m11 + py * m21 + pz * m31),
            self.pos.y + (px * m12 + py * m22 + pz * m32),
            self.pos.z + (px * m13 + py * m23 + pz * m33),
        )
    }
}

/// The random restart's bounds (`0xDFDCA4`, `0xB9C650`) and the tolerance (`0xBEA9A4`) of [`nearest_on_path`].
const NEAREST_LEAST: f32 = -0.5;
const NEAREST_MOST: f32 = 1.5;
const NEAREST_TOLERANCE: f32 = 0.04;

/// `0x461B50` with `0x461D50`: the place of a path asset nearest `p`, its segment and the `t` on it (the first of equals).
/// `at` is the curve (`0x463C50`), `arcs` a length per segment. On each segment a parabola is laid through three places and
/// its lowest point takes the place of the farthest, at most twenty times; one far outside the segment gives way to a
/// random place on it. So for someone beyond the end of the path the answer is a random place of its last segment, as in
/// the original (two runs of `ai/soldier_path` began 1.6 m apart).
pub fn nearest_on_path(arcs: &[f32], at: &dyn Fn(usize, f32) -> Vec3, p: Vec3, rng: &mut Lcg) -> (usize, f32) {
    let mut best = (0, 0.0, f32::MAX);
    for (i, &arc) in arcs.iter().enumerate() {
        let dist = |t: f32| (at(i, t) - p).length_squared();
        let mut near: [(f32, f32); 3] = [0.0f32, 0.5, 1.0].map(|t| (t, dist(t)));
        let (mut farthest, mut idx, mut t) = (0.0f32, 0, 0.0f32);
        for _ in 0..CLOSEST_STEPS {
            for (k, n) in near.iter().enumerate() {
                if farthest < n.1 {
                    (farthest, idx) = (n.1, k);
                }
            }
            t = parabola_vertex(near.map(|n| n.0), near.map(|n| n.1));
            if !(NEAREST_LEAST..=NEAREST_MOST).contains(&t) {
                t = rng.next_unit();
            }
            farthest = dist(t);
            near[idx] = (t, farthest);
            near.sort_by(|a, b| a.0.total_cmp(&b.0));
            if near[2].0 - near[0].0 <= NEAREST_TOLERANCE / arc {
                break;
            }
        }
        let t = t.clamp(0.0, 1.0);
        let d = dist(t);
        if d < best.2 {
            best = (i, t, d);
        }
    }
    (best.0, best.1)
}

/// The point range PathMove asks for (`FUN_0055AB50`): a forward move from `start` (a negative start
/// becomes 0) to the last point, a reverse move from `start` (negative = the last point) to point 0.
/// Returns `(start, end)` in [`append_path`]'s convention, where a negative index is the last point.
pub fn pathmove_range(start: i32, reverse: bool) -> (i32, i32) {
    let start = if start < 0 && !reverse { 0 } else { start };
    (start, if reverse { 0 } else { -1 })
}

/// Append the points `start..=end` of a `path` asset, in world space through `at`, to `route`
/// (`FUN_0057D280`). A negative or out-of-range index is the last point; the walk runs forward when
/// `start <= end`, else backward. Each point goes through [`Route::append`], so points closer than
/// [`MIN_NODE_SPACING_SQ`] to their predecessor are dropped. An empty path is an error: the game's
/// walk would read before the point array.
pub fn append_path(route: &mut Route, points: &[[f32; 3]], at: &EntityTransform, clearance: f32, start: i32, end: i32) -> Result<(), String> {
    if points.is_empty() {
        return Err("a path with no points".into());
    }
    let last = points.len() as i32 - 1;
    let s = if start < 0 || start > last { last } else { start };
    let e = if end < 0 || end > last { last } else { end };
    let dir = if s <= e { 1 } else { -1 };
    let mut i = s;
    while i != e + dir {
        route.append(at.to_world(points[i as usize]), clearance, KEY_PATH);
        i += dir;
    }
    Ok(())
}

/// The layer mask of the box `0x57B180` queries (`mov [esp+0x10], 0x6008651E` at `0x57B2EA`).
pub const CLEAR_BOX_MASK: u32 = 0x6008_651E;
/// The box `0x57B180` asks the world about is this wide (`DAT_00B9852C`) and this high (`DAT_00B9C650`); its length is the
/// distance between the two points.
pub const CLEAR_BOX_WIDTH: f32 = 0.8;
pub const CLEAR_BOX_HEIGHT: f32 = 1.5;
/// The box's centre is this far above the middle of the segment (`DAT_00B9B890`, 1.05, along the frame's own y).
pub const CLEAR_BOX_LIFT: f32 = 1.05;
/// `DAT_00DFDB5C`: the second axis `0x825540` turns about when the direction is straight up or down.
const AIM_UP_VERTICAL: f32 = -1.0;
/// `DAT_00BAAFA4`: how far along the way `0x57A4E0` takes its first probe point past the look-ahead point.
pub const REPAIR_PROBE: f32 = 8.0;
/// `DAT_00BEAA84`: how much farther past the blocked stretch `0x57A4E0` puts the repair's goal.
pub const REPAIR_EXTRA: f32 = 1.6;

/// `0x825540` (eax = `to`, arguments the output and `from`; `ret 8`): the frame at `from` that looks along `to − from`, as
/// the D3D row-major 4×4 the exe writes. The direction is the difference over its length (the root `0x401740` at 53 bits,
/// stored as a float; zero when the root is exactly 0); with its squared length under 1e-4 the frame is the identity, else
/// row 0 is the normalised (`0x401630`) `(u·z − y·0, x·0 − z·v, y·v − u·x)` for `(u, v)` = `(1, 0)`, or `(0, −1)` when
/// `x² + z²` is under 1e-4, row 2 the direction and row 1 row 2 × row 0. Row 3 is `from`, the fourth column `(0, 0, 0, 1)`.
fn aim_matrix(to: [f32; 3], from: [f32; 3]) -> [f32; 16] {
    let (dz, dy, dx) = (to[2] - from[2], to[1] - from[1], to[0] - from[0]);
    let len = f64::from(dz * dz + dy * dy + dx * dx).sqrt();
    let [x, y, z] = if len == 0.0 {
        [0.0; 3]
    } else {
        let k = 1.0 / (len as f32);
        [k * dx, dy * k, dz * k]
    };
    let mut m = [0.0f32; 16];
    m[12..15].copy_from_slice(&from);
    m[15] = 1.0;
    if TARGET_DOT_EPSILON > y * y + x * x + z * z {
        m[0] = 1.0;
        m[5] = 1.0;
        m[10] = 1.0;
        return m;
    }
    let (u, v) = if TARGET_DOT_EPSILON > x * x + z * z { (0.0, AIM_UP_VERTICAL) } else { (1.0, 0.0) };
    let r = mercs2_core::d3dx::normalize([u * z - y * 0.0, x * 0.0 - z * v, y * v - u * x]);
    m[0..3].copy_from_slice(&r);
    m[4] = r[2] * y - r[1] * z;
    m[5] = z * r[0] - r[2] * x;
    m[6] = r[1] * x - y * r[0];
    m[8..11].copy_from_slice(&[x, y, z]);
    m
}

/// `0x824F50` (eax = a place's record with its orientation at `+0x10`, esi = out, argument `v`; `ret 4`): `v` turned by the
/// inverse of that orientation: `D3DXQuaternionNormalize` of `(−0 − x, −0 − y, −0 − z, w)`, `D3DXMatrixRotationQuaternion`,
/// `D3DXVec3TransformNormal`.
fn rotate_inverse(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    use mercs2_core::d3dx::{matrix_rotation_quaternion, neg_zero_minus, quaternion_normalize, vec3_transform_normal};
    let conjugate = [neg_zero_minus(q[0]), neg_zero_minus(q[1]), neg_zero_minus(q[2]), q[3]];
    let r = matrix_rotation_quaternion(quaternion_normalize(conjugate));
    let m = [r[0][0], r[0][1], r[0][2], 0.0, r[1][0], r[1][1], r[1][2], 0.0, r[2][0], r[2][1], r[2][2], 0.0, 0.0, 0.0, 0.0, 1.0];
    vec3_transform_normal(v, &m)
}

/// `0x57B180` (eax = `a`, ecx = `b`; the float comes back in xmm0): how far the objects between the two points reach
/// along the way from `b` to `a`, 0 when nothing is in the way or the points are less than 1e-4 apart. The box
/// [`CLEAR_BOX_WIDTH`] × [`CLEAR_BOX_HEIGHT`] × the distance, in the frame [`aim_matrix`] makes at `b` looking at `a`,
/// raised [`CLEAR_BOX_LIFT`] and half its length along that frame, goes to the world's box query with the mask
/// [`CLEAR_BOX_MASK`]. Each owner it lists with a guid above 0 and a place and box (`0x665AF0`, `0x433EB0`: [`WayWorld::object`])
/// gives the corner of its box farthest along the way: the box's half sizes take the signs of the way's direction in the
/// object's own axes (`0x824F50`), and the corner's projection on the way, from `b`, is its reach; the answer is the largest
/// reach, or 0 when it is not above 0. The owner list's nodes go back to the free list at `0x1175024`: that is the
/// allocator's bookkeeping, which the port has no counterpart for. The lazy initialisation `0x407AC0` of the query's
/// pool (flag `0x1175028`) runs on the first call and has no counterpart either. Runs on the main thread (x87 at 53 bits).
pub fn blocked_depth(a: Vec3, b: Vec3, boxes: &mut dyn WorldBoxQuery, world: &mut dyn WayWorld) -> Result<f32, String> {
    let (dz, dy, dx) = (a.z - b.z, a.y - b.y, a.x - b.x);
    let distance = f64::from(dz * dz + dy * dy + dx * dx).sqrt();
    if f64::from(TARGET_DOT_EPSILON) > distance {
        return Ok(0.0);
    }
    let distance = distance as f32;
    let mut m = aim_matrix(a.to_array(), b.to_array());
    let lift = mercs2_core::d3dx::vec3_transform_normal([0.0, CLEAR_BOX_LIFT, distance * 0.5], &m);
    m[12] += lift[0];
    m[13] += lift[1];
    m[14] += lift[2];
    let found = boxes.box_penetrations(&WorldBox {
        size: Vec3::new(CLEAR_BOX_WIDTH, CLEAR_BOX_HEIGHT, distance),
        matrix: [[m[0], m[1], m[2], m[3]], [m[4], m[5], m[6], m[7]], [m[8], m[9], m[10], m[11]], [m[12], m[13], m[14], m[15]]],
        layer_mask: CLEAR_BOX_MASK,
    })?;
    let way = [m[8], m[9], m[10]];
    let from = (b.y * way[1] + b.z * way[2]) + b.x * way[0];
    let mut best = f32::from_bits(0xFF7F_FFFF);
    for owner in &found.owners {
        if (owner.guid as i32) <= 0 {
            continue;
        }
        let Some(object) = world.object(owner.guid) else { continue };
        let l = rotate_inverse(object.quat.to_array(), way);
        let (lo, hi) = (object.min, object.max);
        let half = [(hi.x - lo.x) * 0.5, (hi.y - lo.y) * 0.5, (hi.z - lo.z) * 0.5];
        let centre = [(hi.x + lo.x) * 0.5, (hi.y + lo.y) * 0.5, (hi.z + lo.z) * 0.5];
        let signed = |l: f32, h: f32| if 0.0 > l { mercs2_core::d3dx::neg_zero_minus(h) } else { h };
        let (hx, hy, hz) = (signed(l[0], half[0]), signed(l[1], half[1]), signed(l[2], half[2]));
        let at = (object.pos.y * way[1] + object.pos.z * way[2]) + object.pos.x * way[0];
        let corner = ((centre[2] + hz) * l[2] + (centre[1] + hy) * l[1]) + (hx + centre[0]) * l[0];
        let reach = (at - from) + corner;
        if reach > best {
            best = reach;
        }
    }
    Ok(if best > 0.0 { best } else { 0.0 })
}

impl Follower {
    /// `0x57A4E0` (edi = the follower block at agent `+0x2C4`; arguments the point and the cursor it gives, `ret 8`): where
    /// a repair of the way is to lead to. `None` when he has no look-ahead node (`+0x2D4`), the outputs untouched. Else
    /// the look-ahead cursor is moved [`REPAIR_PROBE`] along the route (`0x5799C0`, no step limit, from his last target
    /// and look-ahead tangent) and [`blocked_depth`] asks how far the objects reach between that point and his target
    /// (`+0x2DC`). With nothing in the way (a depth not above 0, or no number) the answer is the look-ahead cursor and his
    /// target; else the look-ahead cursor again, moved the depth plus [`REPAIR_EXTRA`] along the route, and the point
    /// there. His own fields are not written; the route's nodes are brought up to date as the move needs them.
    pub fn repair_goal(&self, route: &mut Route, boxes: &mut dyn WorldBoxQuery, world: &mut dyn WayWorld) -> Result<Option<(Cursor, Vec3)>, String> {
        if self.ahead.node.is_none() {
            return Ok(None);
        }
        let old = (self.target, self.ahead_tangent);
        let mut probe = self.ahead;
        let (reach, _, _) = route.advance(&mut probe, REPAIR_PROBE, 0.0, self.tension, self.offset, old);
        let depth = blocked_depth(reach, self.target, boxes, world)?;
        let (cursor, point) = if depth > 0.0 {
            let mut c = self.ahead;
            let (p, _, _) = route.advance(&mut c, depth + REPAIR_EXTRA, 0.0, self.tension, self.offset, old);
            (c, p)
        } else {
            (self.ahead, self.target)
        };
        Ok(cursor.node.map(|_| (cursor, point)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: EntityTransform = EntityTransform { pos: Vec3::ZERO, quat: [0.0, 0.0, 0.0, 1.0] };

    #[test]
    fn clearance_of_the_human_box_is_the_live_0_45() {
        // A human's box is ±0.25 wide; the live key-0 nodes carry 0.45 (mid-mission capture).
        assert_eq!(clearance(-0.25, 0.25), 0.45);
    }

    #[test]
    fn a_point_too_close_to_the_last_is_dropped() {
        let mut r = Route::new();
        assert!(r.append(Vec3::ZERO, 0.45, KEY_PATH));
        assert!(!r.append(Vec3::new(0.5, 0.0, 0.0), 0.45, KEY_PATH), "0.25 < 0.3");
        assert!(r.append(Vec3::new(0.6, 0.0, 0.0), 0.45, KEY_PATH), "0.36 >= 0.3");
        assert_eq!(r.nodes().len(), 2);
    }

    #[test]
    fn forward_and_reverse_walks_cover_the_whole_path() {
        let pts = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
        let (s, e) = pathmove_range(-1, false);
        let mut fwd = Route::new();
        append_path(&mut fwd, &pts, &IDENTITY, 0.45, s, e).unwrap();
        assert_eq!(fwd.nodes().iter().map(|n| n.pos.x).collect::<Vec<_>>(), [0.0, 1.0, 2.0]);
        let (s, e) = pathmove_range(-1, true);
        let mut rev = Route::new();
        append_path(&mut rev, &pts, &IDENTITY, 0.45, s, e).unwrap();
        assert_eq!(rev.nodes().iter().map(|n| n.pos.x).collect::<Vec<_>>(), [2.0, 1.0, 0.0]);
    }

    /// Beside a path the nearest place is the foot on it; beyond its end it is somewhere on the last segment.
    #[test]
    fn the_nearest_place_of_a_path() {
        let pts = [Vec3::ZERO, Vec3::new(10.0, 0.0, 0.0), Vec3::new(10.0, 0.0, 10.0)];
        let line = |i: usize, t: f32| pts[i].lerp(pts[i + 1], t);
        let near = |p: Vec3, seed: u32| nearest_on_path(&[10.0, 10.0], &line, p, &mut Lcg::new(seed));
        assert_eq!(near(Vec3::new(1.2, 0.3, 1.1), 1).0, 0);
        assert_eq!(near(Vec3::new(12.3, 0.1, 8.8), 1).0, 1);
        let beyond: Vec<(usize, f32)> = (1..9).map(|s| near(Vec3::new(10.0, 0.0, 40.0), s)).collect();
        assert!(beyond.iter().all(|b| b.0 == 1 && (0.0..=1.0).contains(&b.1)), "{beyond:?}");
    }

    #[test]
    fn an_out_of_range_start_is_the_last_point() {
        let pts = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
        let mut r = Route::new();
        append_path(&mut r, &pts, &IDENTITY, 0.45, 9, 0).unwrap();
        assert_eq!(r.nodes().iter().map(|n| n.pos.x).collect::<Vec<_>>(), [2.0, 1.0, 0.0]);
    }

    #[test]
    fn the_entity_transform_rotates_then_translates() {
        // A quarter turn about +Y (x, y, z, w) = (0, sin45, 0, cos45): local +X goes to world −Z.
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let at = EntityTransform { pos: Vec3::new(10.0, 1.0, -5.0), quat: [0.0, h, 0.0, h] };
        let w = at.to_world([1.0, 0.0, 0.0]);
        assert!((w - Vec3::new(10.0, 1.0, -6.0)).length() < 1e-6, "{w}");
    }

    #[test]
    fn an_empty_path_is_an_error() {
        assert!(append_path(&mut Route::new(), &[], &IDENTITY, 0.45, 0, -1).is_err());
    }
}

#[cfg(test)]
mod fn_vectors {
    use super::*;
    use crate::fn_vectors_support::{load, returned, same_f32, word};

    /// `0x822DA0`, whole: the vertex `t` of the parabola through `(t[i], d[i])`, or the secant's zero when the three points
    /// bend the other way. The exe is fastcall with ECX the `d` array and EDX the `t` array, so the vectors' inputs are
    /// `[d, t]` and the port's `parabola_vertex(t, d)` takes them in that order. Every branch is reached by a case the spec
    /// names (its header). 189 cases, all returned.
    #[test]
    fn fn_00822da0_parabola_vertex() {
        let v = load(include_str!("../tests/fn_vectors/00822da0.vec"), "0x00822da0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (189, 0));
        let fl = |b: &[u8], o: usize| f32::from_bits(word(b, o));
        for c in ok {
            let (d, t) = (&c.inputs[0], &c.inputs[1]);
            let got = parabola_vertex([fl(t, 0), fl(t, 4), fl(t, 8)], [fl(d, 0), fl(d, 4), fl(d, 8)]);
            let want = word(&c.outputs[0], 0);
            assert!(same_f32(want, got), "case {}: exe {want:#010x} port {got:?}", c.index);
        }
    }
}
