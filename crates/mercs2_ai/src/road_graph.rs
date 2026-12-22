//! The road graph the GPS and the AI's road driving read (`[0xED5578]`, built at level load by `0x4FD9F0`), the
//! path object the GPS asks it for a route with (`0x4FF620`, held at the player's `+0x38C`), the A* search the path
//! object runs (start `0x4FF900` = `0x4727C0`, step `0x4FF970` = `0x2462820`, slots resolved in the `gps_route_vz`
//! capture; the route list and its parallel-edge pass from the x360 twins `0x82260F70` / `0x822612B0`), and the road
//! distance and road legs the route is drawn from (`0x4FED00`, `0x4FEE70`).

use std::collections::HashMap;

use mercs2_core::d3dx;

/// The node index that names no node (`0xFFFF`).
pub const NO_NODE: u16 = 0xFFFF;
/// The edge index that names no edge (`0xFFFF`).
pub const NO_EDGE: u32 = 0xFFFF;
/// A length that bars a direction (`-1`).
pub const BARRED: u32 = 0xFFFF_FFFF;
/// The nodes the path object's per-node arrays hold: the closed flags `+0x12F0` are 0x4B0 bytes.
pub const PATH_NODES: usize = 0x4B0;
/// The edges the graph holds (`+0x10` up to the count `+0x13890`).
pub const GRAPH_EDGES: usize = (0x13890 - 0x10) / 0x14;
/// The nodes the graph holds (`+0x13898` up to the count `+0x1CE98`).
pub const GRAPH_NODES: usize = (0x1CE98 - 0x13898) / 0x20;

/// `[0xB9B664]` = 1.0: the squared distance a request's ends must move before the nearest nodes are looked up again.
const MOVE_SQ: f32 = 1.0;
/// `[0xBEA9AC]` = `f32::MAX`: the nearest edge's distance before any edge answers (`0x4FE660`).
const FAR: f32 = f32::MAX;
/// The `path` asset type `0x874150` looks a road's path up with.
pub const PATH_TYPE: u32 = 0xBCFE_6314;

/// One edge (`graph + 0x10 + 0x14 i`): its road's key, its two end nodes, and the length each way (`+0xC` from end 0
/// to end 1, `+0x10` back; [`BARRED`] bars that way).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RoadEdge {
    /// `+0`.
    pub key: u32,
    /// `+4`, `+8`: keys while the build runs, node indices after `0x4FE110`.
    pub ends: [u32; 2],
    /// `+0xC`, `+0x10`.
    pub lengths: [u32; 2],
}

/// One node (`graph + 0x13898 + 0x20 i`): its key, its place, and the four edges that meet there (keys while the
/// build runs, edge indices after `0x4FE110`; [`NO_EDGE`] for none).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RoadNode {
    /// `+0`.
    pub key: u32,
    /// `+4..+0xC`.
    pub pos: [f32; 3],
    /// `+0x10..+0x1C`.
    pub edges: [u32; 4],
}

/// The graph: the edges (count `+0x13890`, the ones the edge search walks `+0x13894`) and the nodes (u16 count
/// `+0x1CE98`).
#[derive(Clone, Debug, Default)]
pub struct RoadGraph {
    pub edges: Vec<RoadEdge>,
    /// `+0x13894`: how many of [`Self::edges`] the nearest-edge search `0x4FE660` walks (the road edges).
    pub searched_edges: usize,
    pub nodes: Vec<RoadNode>,
}

/// The containers the build walks slot by slot (`0x407610`'s walk of a container's key table).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GraphContainer {
    /// `Road` `0x17BD8F8` (hash part `0x17BD910`): word 0 the `path` asset's name, words 2 and 3 its end keys.
    Road,
    /// `RoadIntersection` `0x17BE9D8` (`0x17BE9F0`): words 0..3 the roads that meet there.
    Intersection,
    /// `IntersectionToIntersection` `0x17BD948` (`0x17BD960`), two words, which `0x4FE750` walks: a link from the key
    /// to each of its words.
    IntersectionToIntersection,
}

/// A resident `path` asset as the graph reads it: its length `+0x38`, its state `+0x14` and its points `+0x24`
/// (count `+0x1C`).
#[derive(Clone, Copy, Debug)]
pub struct PathView<'a> {
    pub length: f32,
    pub state: u16,
    pub points: &'a [[f32; 3]],
}

/// What the build and the route read from the world.
pub trait GraphSource {
    /// The held slots of a container in slot order: each key (`[+0x1C][i]`, never `0xFFFFFFFF`) and its own row.
    fn slots(&self, c: GraphContainer) -> Vec<(u32, &[u32])>;
    /// `0x5857E0` on `LaneData` `0x17BD998` (flags `[0x17BD9A0]` = 0: the key's own row, else its template's): the 16
    /// words, four lanes of {type, offset, width, centre}.
    fn lanes(&self, key: u32) -> Option<&[u32]>;
    /// `0x5857E0` on `Road` (`[0x245D8F4]` = `0x17BD8F8`; own row, else the template's): word 0, the path's name.
    fn road_path_name(&self, key: u32) -> Option<u32>;
    /// `0x874150({name, PATH_TYPE})` / `0x463DC0(name)`: the resident asset.
    fn path(&self, name: u32) -> Option<PathView<'_>>;
    /// `0x665AF0`: the key's position and quaternion (x, y, z, w).
    fn transform(&self, key: u32) -> Option<([f32; 3], [f32; 4])>;
}

/// `fabs` (`0x401750`) of `a - b` as the x87 leaves it: the float difference, then its absolute value.
fn diff(a: f32, b: f32) -> f32 {
    (a - b).abs()
}

/// `fistp qword` with the control word's rounding set to truncate (`or 0xC00`), the low word kept; out of the
/// 64-bit range (or NaN) the x87 stores the integer indefinite, whose low word is 0.
fn trunc_low(v: f64) -> u32 {
    if v.is_nan() || v >= i64::MAX as f64 || v < i64::MIN as f64 {
        return 0;
    }
    (v.trunc() as i64) as u32
}

/// `fistp dword` with the control word's rounding set to truncate (`0x4FE506` / `0x4FE50F`, `0x4FE571` / `0x4FE57A`),
/// the low word kept (`0x4FE517`, `0x4FE582`); out of the 32-bit range (or NaN) the x87 stores `0x80000000`, whose low
/// word is 0.
fn trunc_dword_low(v: f64) -> u32 {
    if v.is_nan() || v >= 2147483648.0 || v <= -2147483649.0 {
        return 0;
    }
    (v.trunc() as i32) as u32 & 0xFFFF
}

/// Whether a `LaneData` row has a lane of type 0 (words 0, 4, 8, 12; `0x4FDB0B..0x4FDB20`).
fn has_zero_lane(lanes: &[u32]) -> bool {
    [0, 4, 8, 12].iter().any(|&i| lanes.get(i) == Some(&0))
}

/// `D3DXMatrixRotationQuaternion(D3DXQuaternionNormalize(q))` (imports `0x96BC7C`, `0x96BC82`) as a 4×4.
fn rotation(q: [f32; 4]) -> [f32; 16] {
    let m = d3dx::matrix_rotation_quaternion(d3dx::quaternion_normalize(q));
    [m[0][0], m[0][1], m[0][2], 0.0, m[1][0], m[1][1], m[1][2], 0.0, m[2][0], m[2][1], m[2][2], 0.0, 0.0, 0.0, 0.0, 1.0]
}

/// `0x824D90` (`edi` = transform, `esi` = out): `pos + D3DXVec3TransformNormal(v, rotation(q))`, the sums `addss`.
fn to_world(xf: &([f32; 3], [f32; 4]), v: [f32; 3]) -> [f32; 3] {
    let r = d3dx::vec3_transform_normal(v, &rotation(xf.1));
    [xf.0[0] + r[0], xf.0[1] + r[1], xf.0[2] + r[2]]
}

/// `0x824E20` (`eax` = transform, `ecx` = point, `esi` = out): `p - pos` (`subss`), turned by the conjugate
/// quaternion (`-0.0 - x`, `-0.0 - y`, `-0.0 - z`, `w`; `[0xBEAA2C]`) through `D3DXVec3TransformNormal`.
fn to_local(xf: &([f32; 3], [f32; 4]), p: [f32; 3]) -> [f32; 3] {
    let d = [p[0] - xf.0[0], p[1] - xf.0[1], p[2] - xf.0[2]];
    let q = xf.1;
    d3dx::vec3_transform_normal(d, &rotation([d3dx::neg_zero_minus(q[0]), d3dx::neg_zero_minus(q[1]), d3dx::neg_zero_minus(q[2]), q[3]]))
}

/// `|a.x - b.x|` stored as a float, then `|a.z - b.z|` added on the x87 stack: the sum before its store.
fn flat_sum(a: [f32; 3], b: [f32; 3]) -> f64 {
    f64::from(diff(a[0], b[0])) + f64::from(diff(a[2], b[2]))
}

/// One leg's point for the route, in the order `0x620AE0` takes them.
pub type RoutePoint = [f32; 2];

impl RoadGraph {
    /// `0x4FD9F0(graph)`, from `0x4B9AD7` at the end of the `WaitForStreaming` enter `0x4B99A0`: the road edges, the
    /// nodes, the links `0x4FE750` adds, then keys to indices (`0x4FE110`).
    ///
    /// - Each `Road` slot whose key is positive without bit 30, whose path is resident (`0x874150`) and whose
    ///   `LaneData` row has a lane of type 0 is an edge: its key, its words 2 and 3, and the path's length truncated
    ///   (`0x4FDBB2`) both ways; the road index `0x17C0390` maps the key to the edge (`0x532DE0`).
    /// - Each `RoadIntersection` slot whose key is positive without bit 30 and one of whose words 0..3 names a road
    ///   with a lane of type 0 is a node: its key, its place (`0x665AF0`, else the origin `[0x11766F0]`) and the four
    ///   words; the node index `0x17C03E0` maps the key (`0x64A600`). Both indices have flags bit 3 set, so a lookup
    ///   reads the key's own entry only. Their `0x665590(key, -1)` calls return at once (`0x6655A1`).
    /// - `next_key` is the runtime key counter `[0xD8A42C]` (`[[0x1176108]+0x10]`, `0x4FE948`).
    pub fn build(src: &dyn GraphSource, next_key: &mut dyn FnMut() -> u32) -> RoadGraph {
        let mut g = RoadGraph::default();
        let mut road_index: HashMap<u32, u32> = HashMap::new();
        let mut node_index: HashMap<u32, u32> = HashMap::new();
        let live = |k: u32| (k as i32) > 0 && k & 0x4000_0000 == 0;
        for (key, row) in src.slots(GraphContainer::Road) {
            if !live(key) {
                continue;
            }
            let Some(path) = row.first().and_then(|&name| src.path(name)) else { continue };
            if !src.lanes(key).is_some_and(has_zero_lane) {
                continue;
            }
            let length = trunc_low(f64::from(path.length));
            if g.edges.len() == GRAPH_EDGES {
                println!("[unported] 0x004FDB26 road graph: edge {} of road 0x{key:08X} past the graph's {GRAPH_EDGES} (retail writes over the edge count)", g.edges.len());
            }
            road_index.insert(key, g.edges.len() as u32);
            g.edges.push(RoadEdge { key, ends: [word(row, 2), word(row, 3)], lengths: [length; 2] });
        }
        for (key, row) in src.slots(GraphContainer::Intersection) {
            if !live(key) {
                continue;
            }
            if !(0..4).any(|i| src.lanes(word(row, i)).is_some_and(has_zero_lane)) {
                continue;
            }
            if g.nodes.len() == GRAPH_NODES {
                println!("[unported] 0x004FDF86 road graph: node {} of junction 0x{key:08X} past the graph's {GRAPH_NODES} (retail writes over the node count)", g.nodes.len());
            }
            let pos = src.transform(key).map_or([0.0; 3], |t| t.0);
            node_index.insert(key, g.nodes.len() as u32);
            g.nodes.push(RoadNode { key, pos, edges: [0, 1, 2, 3].map(|i| word(row, i)) });
        }
        g.links(src, &mut road_index, &mut node_index, next_key);
        g.keys_to_indices(&road_index, &node_index);
        g
    }

    /// `0x4FE750(graph)`: the searched edges are the road edges; then each slot of `0x17BD948` (any key but 0) is a
    /// node (the one the node index holds, else a new one at its place with no edges), and each non-zero word `w` of
    /// its row links it to `w`: the first edge between the two keys either way (`0x4FE6F0` = `0x53C100`) gets its
    /// back length from its forward one; with none, a new edge with a fresh key from `next_key`, ends (key, `w`),
    /// forward length `0x4FEA80` and the back way barred. The link's edge key goes in the node's first empty slot.
    #[doc(hidden)]
    pub fn links(&mut self, src: &dyn GraphSource, road_index: &mut HashMap<u32, u32>, node_index: &mut HashMap<u32, u32>, next_key: &mut dyn FnMut() -> u32) {
        self.searched_edges = self.edges.len();
        for (key, row) in src.slots(GraphContainer::IntersectionToIntersection) {
            if key == 0 {
                continue;
            }
            let node = match node_index.get(&key) {
                Some(&n) => n as usize,
                None => {
                    // `0x4FE84F`: the answer of `0x665AF0` is not tested; with no transform retail copies its
                    // uninitialised stack (catalog). The port reads 0.
                    let pos = src.transform(key).map(|t| t.0).unwrap_or_else(|| {
                        println!("[unported] 0x004FE84F road graph: link key 0x{key:08X} has no transform; retail reads its stack, the port 0");
                        [0.0; 3]
                    });
                    node_index.insert(key, self.nodes.len() as u32);
                    self.nodes.push(RoadNode { key, pos, edges: [0; 4] });
                    self.nodes.len() - 1
                }
            };
            for i in 0..2 {
                let w = word(row, i);
                if w == 0 {
                    continue;
                }
                let found = self.edges.iter().position(|e| (e.ends[0] == key && e.ends[1] == w) || (e.ends[0] == w && e.ends[1] == key));
                let edge_key = match found {
                    Some(e) => {
                        let e = &mut self.edges[e];
                        e.lengths[1] = e.lengths[0];
                        e.key
                    }
                    None => {
                        let k = next_key();
                        road_index.insert(k, self.edges.len() as u32);
                        self.edges.push(RoadEdge { key: k, ends: [key, w], lengths: [link_length(src, key, w), BARRED] });
                        k
                    }
                };
                if let Some(slot) = self.nodes[node].edges.iter_mut().find(|e| **e == 0) {
                    *slot = edge_key;
                }
            }
        }
    }

    /// `0x4FE110` (slot `[0x245E418]` = `0x2460FC0`): each edge's end keys become node indices and each node's edge
    /// keys edge indices; a key of 0, or one the index lacks, becomes `0xFFFF`.
    fn keys_to_indices(&mut self, road_index: &HashMap<u32, u32>, node_index: &HashMap<u32, u32>) {
        let map = |k: u32, idx: &HashMap<u32, u32>| if k == 0 { NO_EDGE } else { idx.get(&k).copied().unwrap_or(NO_EDGE) };
        for e in &mut self.edges {
            e.ends = e.ends.map(|k| map(k, node_index));
        }
        for n in &mut self.nodes {
            n.edges = n.edges.map(|k| map(k, road_index));
        }
    }

    /// `0x4FE450`: the node nearest `from` and the node nearest `to`, by `|dz| + |dx|` truncated to an integer and cut to
    /// 16 bits, the first of equals kept. No node: both [`NO_NODE`].
    pub fn nearest_nodes(&self, from: [f32; 3], to: [f32; 3]) -> (u16, u16) {
        let (mut best_from, mut best_to) = (u32::MAX, u32::MAX);
        let (mut from_node, mut to_node) = (NO_NODE, NO_NODE);
        for (i, n) in self.nodes.iter().enumerate() {
            let d = trunc_dword_low(f64::from(diff(n.pos[2], to[2])) + f64::from(diff(n.pos[0], to[0])));
            if d < best_to {
                to_node = i as u16;
                best_to = d;
            }
            let d = trunc_dword_low(f64::from(diff(n.pos[2], from[2])) + f64::from(diff(n.pos[0], from[0])));
            if d < best_from {
                from_node = i as u16;
                best_from = d;
            }
        }
        (from_node, to_node)
    }

    /// A node's place, `None` past the nodes (the exe reads past its array there; see [`RoadPath::request`]).
    pub fn node_pos(&self, node: u16) -> Option<[f32; 3]> {
        self.nodes.get(usize::from(node)).map(|n| n.pos)
    }

    /// `0x4FED00` (its body continues at `0x4FED0C`; `eax` = road key; point, out distance, out place; `ecx` = `[0x245D8F4]`): the road's path point
    /// nearest `at` in the road's frame by `|dx| + |dz|` (the first of equals kept), its distance stored as a float and
    /// its place in the world (`0x824D90`). `None` (false) with no `Road` row, a path name of 0, no resident path, a
    /// state not 2 or 4, or no transform.
    pub fn road_distance(src: &dyn GraphSource, key: u32, at: [f32; 3]) -> Option<(f32, [f32; 3])> {
        let name = src.road_path_name(key).filter(|&n| n != 0)?;
        let path = src.path(name).filter(|p| p.state == 2 || p.state == 4)?;
        let xf = src.transform(key)?;
        let local = to_local(&xf, at);
        let Some(&first) = path.points.first() else {
            // `0x4FED70` reads point 0 of a path with none: retail's read past the asset's points.
            println!("[unported] 0x004FED70 road distance: path 0x{name:08X} of road 0x{key:08X} has no points; retail reads past them");
            return None;
        };
        let mut best = 0;
        let mut dist = flat_sum(first, local) as f32;
        for (i, &p) in path.points.iter().enumerate().skip(1) {
            let d = flat_sum(p, local);
            if f64::from(dist) > d {
                best = i;
                dist = d as f32;
            }
        }
        Some((dist, to_world(&xf, path.points[best])))
    }

    /// `0x4FE660` (`edi` = graph; point, out distance): the searched edge whose road is nearest `at`; [`NO_EDGE`] with
    /// none, its distance then [`FAR`].
    pub fn nearest_edge(&self, src: &dyn GraphSource, at: [f32; 3]) -> (u32, f32) {
        let (mut best, mut dist) = (NO_EDGE, FAR);
        for (i, e) in self.edges.iter().take(self.searched_edges).enumerate() {
            if let Some((d, _)) = Self::road_distance(src, e.key, at) {
                if best == NO_EDGE || dist > d {
                    dist = d;
                    best = i as u32;
                }
            }
        }
        (best, dist)
    }

    /// `0x4FE5C0` (`eax` = node; graph, point): of the node's four edges, the one whose road is nearest `at`;
    /// [`NO_EDGE`] with none.
    pub fn nearest_node_edge(&self, src: &dyn GraphSource, node: u16, at: [f32; 3]) -> u32 {
        let (mut best, mut dist) = (NO_EDGE, 0.0f32);
        let Some(n) = self.nodes.get(usize::from(node)) else {
            println!("[unported] 0x004FE5DC nearest edge of node {node}: past the graph's {} nodes (retail reads past them)", self.nodes.len());
            return NO_EDGE;
        };
        for &e in &n.edges {
            if e == NO_EDGE {
                continue;
            }
            let Some(edge) = self.edges.get(e as usize) else { continue };
            if let Some((d, _)) = Self::road_distance(src, edge.key, at) {
                if best == NO_EDGE || dist > d {
                    dist = d;
                    best = e;
                }
            }
        }
        best
    }

    /// `0x4FEE70` (`eax` = road key; minimap, `a`, `b`): the road's path points from the one nearest `a` to the one
    /// nearest `b` (in the road's frame, by `|dx| + |dz|`, the first of equals kept), in that order, each in the world
    /// (`0x824D90`), into `out` (`0x620AE0`); true. With no `Road` row or a path name of 0, `a` then `b` and false; with
    /// no resident path, a state not 2 or 4 or no transform, nothing and false.
    pub fn road_leg(src: &dyn GraphSource, key: u32, a: [f32; 3], b: [f32; 3], out: &mut Vec<RoutePoint>) -> bool {
        let Some(name) = src.road_path_name(key).filter(|&n| n != 0) else {
            out.push([a[0], a[2]]);
            out.push([b[0], b[2]]);
            return false;
        };
        let Some(path) = src.path(name).filter(|p| p.state == 2 || p.state == 4) else { return false };
        let Some(xf) = src.transform(key) else { return false };
        let (la, lb) = (to_local(&xf, a), to_local(&xf, b));
        let Some(&first) = path.points.first() else {
            println!("[unported] 0x004FEEF7 road leg: path 0x{name:08X} of road 0x{key:08X} has no points; retail reads past them");
            return false;
        };
        let (mut ia, mut ib) = (0usize, 0usize);
        let (mut da, mut db) = (flat_sum(first, la) as f32, flat_sum(first, lb) as f32);
        for (i, &p) in path.points.iter().enumerate().skip(1) {
            let (pa, pb) = (flat_sum(p, la) as f32, flat_sum(p, lb) as f32);
            if da > pa {
                ia = i;
                da = pa;
            }
            if db > pb {
                ib = i;
                db = pb;
            }
        }
        let range: Box<dyn Iterator<Item = usize>> = if ia <= ib { Box::new(ia..=ib) } else { Box::new((ib..=ia).rev()) };
        for i in range {
            let w = to_world(&xf, path.points[i]);
            out.push([w[0], w[2]]);
        }
        true
    }
}

/// A row's word `i`, 0 past its end.
fn word(row: &[u32], i: usize) -> u32 {
    row.get(i).copied().unwrap_or(0)
}

/// `0x4FEA80` (`eax` = key `a`; key `b`): the straight length between the two keys' places, `sqrt((dz² + dy²) + dx²)`
/// (`mulss` / `addss`, the root `0x401740` on the x87) truncated; -1 when either has no transform.
#[doc(hidden)]
pub fn link_length(src: &dyn GraphSource, a: u32, b: u32) -> u32 {
    let (Some(pa), Some(pb)) = (src.transform(a), src.transform(b)) else { return BARRED };
    let (pa, pb) = (pa.0, pb.0);
    let (dx, dy, dz) = (pa[0] - pb[0], pa[1] - pb[1], pa[2] - pb[2]);
    let sq = (dz * dz + dy * dy) + dx * dx;
    trunc_low(f64::from(sq).sqrt())
}

/// The path object `0x4FF620` makes (vtable `0xBB3350`, 0x4FE0 bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct RoadPath {
    /// `+4`: set when the object is made and while no search runs.
    pub ready: bool,
    /// `+6`: the node the route starts at.
    pub start: u16,
    /// `+8`: the node the route ends at.
    pub goal: u16,
    /// `+0xA`: the node the search has reached.
    pub reached: u16,
    /// `+0xC`: how many edges the route holds.
    pub edge_count: u32,
    /// `+0x10..+0x18`: where the last request started.
    pub from: [f32; 3],
    /// `+0x1C..+0x24`: where the last request ended.
    pub to: [f32; 3],
    /// `+0x28`: the nodes on the open heap.
    pub search_state: u32,
    /// `+0x2C`: the route's length.
    pub length: u32,
    /// `+0x17A0`: the route's edges, the one into the goal first. The search keeps each node's estimate in the same
    /// words ([`Self::estimate`]).
    pub edges: Vec<u32>,
    /// `+0x30 + 2i`: the open heap, 1-based.
    pub heap: Vec<u16>,
    /// `+0x12F0`: 0 unseen, 1 open, 2 closed.
    pub closed: Vec<u8>,
    /// `+0x990`: each node's parent.
    pub parent: Vec<u16>,
    /// `+0x2A60`: each node's cost from the start.
    pub cost: Vec<u32>,
    /// `+0x3D20`: each node's guess to the goal.
    pub guess: Vec<u32>,
    /// `+0x17A0` during the search: cost plus guess.
    pub estimate: Vec<u32>,
}

impl Default for RoadPath {
    /// `0x4FF620`: ready, no nodes, no edges, both ends at the origin `[0x11766F0]`.
    fn default() -> Self {
        RoadPath {
            ready: true,
            start: NO_NODE,
            goal: NO_NODE,
            reached: NO_NODE,
            edge_count: 0,
            from: [0.0; 3],
            to: [0.0; 3],
            search_state: 0,
            length: 0,
            edges: Vec::new(),
            heap: vec![0; PATH_NODES + 1],
            closed: vec![0; PATH_NODES],
            parent: vec![0; PATH_NODES],
            cost: vec![0; PATH_NODES],
            guess: vec![0; PATH_NODES],
            estimate: vec![0; PATH_NODES],
        }
    }
}

/// What [`RoadPath::request`] leaves for the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// The object was busy (`+4` clear): nothing changed.
    Busy,
    /// The ends were stored; the search is not needed (no node, or one node at both ends).
    Stored,
    /// The ends are different nodes: the search started (`0x4FF900`); [`RoadPath::step`] runs it.
    Search,
}

impl RoadPath {
    /// `0x4FF6A0`: a request for a route from `from` to `to`. When either end moved by 1 or more (squared, in x and z)
    /// the nearest nodes are looked up again (`0x4FE450`), and a node that differs from the last one, or an end that
    /// moved, is checked against the nearest edge (`0x4FE660`): a node farther (`|dz| + |dx|`) than that edge is
    /// replaced by the edge's first end. Both ends are stored; when both nodes exist and differ, the search starts.
    pub fn request(&mut self, graph: &RoadGraph, src: &dyn GraphSource, from: [f32; 3], to: [f32; 3]) -> Request {
        if !self.ready {
            return Request::Busy;
        }
        let sq = |a: [f32; 3], b: [f32; 3]| {
            let (dx, dz) = (a[0] - b[0], a[2] - b[2]);
            dz * dz + dx * dx
        };
        let (d_from, d_to) = (sq(from, self.from), sq(to, self.to));
        // `comiss 1.0, d; jbe` (0x4FF704..0x4FF71B, 0x4FF71D..0x4FF720) takes the lookup unless 1.0 is above d: an unordered
        // compare (a NaN end) takes it.
        let lookup = |d: f32| d.is_nan() || MOVE_SQ <= d;
        let (start, goal) = if lookup(d_from) || lookup(d_to) {
            let (mut start, mut goal) = graph.nearest_nodes(from, to);
            let refine = |node: &mut u16, at: [f32; 3]| {
                let (edge, reach) = graph.nearest_edge(src, at);
                // A node index past the graph (`0xFFFF` with no node) is read past the node array at
                // `0x4FF79F` / `0x4FF85B`: retail's undefined read; taken as no node, so the edge test is not passed.
                let Some(pos) = graph.node_pos(*node) else { return };
                let d = f64::from(diff(at[0], pos[0])) + f64::from(diff(at[2], pos[2]));
                if f64::from(reach) < d {
                    if let Some(e) = graph.edges.get(edge as usize) {
                        *node = e.ends[0] as u16;
                    }
                }
            };
            if goal != self.goal || MOVE_SQ < d_to {
                refine(&mut goal, to);
            }
            if start != self.start || MOVE_SQ < d_from {
                refine(&mut start, from);
            }
            (start, goal)
        } else {
            (self.start, self.goal)
        };
        self.edge_count = 0;
        self.length = 0;
        self.from = from;
        self.to = to;
        if start == NO_NODE || goal == NO_NODE {
            return Request::Stored;
        }
        if start != goal {
            self.start_search(graph, start, goal);
            return Request::Search;
        }
        self.start = start;
        self.goal = goal;
        self.reached = goal;
        Request::Stored
    }

    /// `0x4FF900` (slot `[0x245DC80]` = `0x4727C0`; x360 `0x822607B0`'s tail): the ends stored, the heap
    /// holding the start alone, not ready, nothing reached, no edge, the start's cost 0 and its node set from itself,
    /// every node unseen.
    pub fn start_search(&mut self, graph: &RoadGraph, start: u16, goal: u16) {
        self.start = start;
        self.goal = goal;
        self.heap[1] = start;
        self.ready = false;
        self.reached = NO_NODE;
        self.edge_count = 0;
        self.length = 0;
        self.search_state = 1;
        self.set_cost(start, 0);
        self.set_node(graph, start, start, 0);
        self.closed.iter_mut().for_each(|c| *c = 0);
    }

    fn slot(&self, node: u16, at: &str) -> Option<usize> {
        let i = usize::from(node);
        if i >= PATH_NODES {
            println!("[unported] {at} road search: node {node} past the path object's {PATH_NODES} (retail writes into its other arrays)");
            return None;
        }
        Some(i)
    }

    fn set_cost(&mut self, node: u16, cost: u32) {
        if let Some(i) = self.slot(node, "0x822607B0") {
            self.cost[i] = cost;
        }
    }

    /// `0x4FFB90` (`esi` = path, `edi` = node; parent, step; x360 `0x82260D88`): the node's cost is its parent's plus
    /// `step`; its guess `|dz|` (stored as a float) plus `|dx|` to the goal, truncated (`or 0xC00`, `0x4FFC16`); its
    /// estimate the sum; its parent.
    fn set_node(&mut self, graph: &RoadGraph, node: u16, parent: u16, step: u32) {
        let (Some(i), Some(p)) = (self.slot(node, "0x4FFB90"), self.slot(parent, "0x4FFB90")) else { return };
        self.cost[i] = self.cost[p].wrapping_add(step);
        let (a, b) = (graph.node_pos(node).unwrap_or([0.0; 3]), graph.node_pos(self.goal).unwrap_or([0.0; 3]));
        let guess = trunc_low(f64::from(diff(a[2], b[2])) + f64::from(diff(a[0], b[0])));
        self.estimate[i] = self.cost[i].wrapping_add(guess);
        self.guess[i] = guess;
        self.parent[i] = parent;
    }

    fn est(&self, heap_at: usize) -> u32 {
        self.estimate.get(usize::from(self.heap[heap_at])).copied().unwrap_or(0)
    }

    /// x360 `0x82260D20(path, i)`: the heap entry `i` moves up while its parent's estimate is above its own.
    fn sift_up(&mut self, mut i: usize) {
        if i == 1 {
            return;
        }
        loop {
            let p = i / 2;
            if self.est(p) <= self.est(i) {
                return;
            }
            self.heap.swap(p, i);
            i = p;
            if i == 1 {
                return;
            }
        }
    }

    /// x360 `0x82260BF8(path)`: the last entry to the top, the count less one, then down: with one child, it moves
    /// down unless its estimate is below the child's; with two, to the left child when that is not above it, then to
    /// the right child when that is not above the one picked.
    fn pop(&mut self) {
        let count = self.search_state as usize;
        self.heap[1] = self.heap[count];
        self.search_state -= 1;
        let count = self.search_state as usize;
        let mut i = 1;
        loop {
            let c = 2 * i;
            let j = if count < c + 1 {
                if count < c || self.est(i) < self.est(c) {
                    return;
                }
                c
            } else {
                let mut j = i;
                if self.est(c) <= self.est(i) {
                    j = c;
                }
                if self.est(c + 1) <= self.est(j) {
                    j = c + 1;
                }
                j
            };
            if i == j {
                return;
            }
            self.heap.swap(i, j);
            i = j;
        }
    }

    /// x360 `0x82260E40(path, node, parent, step)`: an unseen node joins the heap (set from `parent`, then up, then
    /// open); an open one cheaper through `parent` takes it, and its heap entry (found from the top) moves up.
    fn relax(&mut self, graph: &RoadGraph, node: u16, parent: u16, step: u32) {
        let (Some(i), Some(p)) = (self.slot(node, "0x82260E40"), self.slot(parent, "0x82260E40")) else { return };
        if self.closed[i] != 1 {
            let at = self.search_state as usize + 1;
            if at >= self.heap.len() {
                println!("[unported] 0x82260E40 road search: heap entry {at} past the path object's {PATH_NODES} (retail writes into its other arrays)");
                return;
            }
            self.search_state += 1;
            self.heap[at] = node;
            self.set_node(graph, node, parent, step);
            self.sift_up(at);
            self.closed[i] = 1;
            return;
        }
        let cost = self.cost[p].wrapping_add(step);
        if cost < self.cost[i] {
            self.parent[i] = parent;
            self.cost[i] = cost;
            let Some(k) = (1..=self.search_state as usize).find(|&k| self.heap[k] == node) else { return };
            self.estimate[i] = self.guess[i].wrapping_add(self.cost[i]);
            self.sift_up(k);
        }
    }

    /// `0x4FF970(eax = path)` (slot `[0x245ECEC]` = `0x2462820`; x360 `0x82260A68`), from the player update
    /// `0x6A0770` (`0x6A0C00`) each frame the path is set, before the GPS update: while not ready the whole search runs
    /// at once. The top node is closed and taken off; the nearest to the goal by guess so far is kept (`+0xA`, the first
    /// of equals); each of its edges open in its direction leads to a neighbour not closed, which is relaxed; it ends
    /// when the goal is closed (ready) or the heap is empty. Then the route is built ([`Self::build_route`]).
    pub fn step(&mut self, graph: &RoadGraph, src: &dyn GraphSource) -> bool {
        if self.ready {
            return true;
        }
        while self.search_state != 0 {
            let cur = self.heap[1];
            let Some(ci) = self.slot(cur, "0x82260A68") else { break };
            self.closed[ci] = 2;
            self.pop();
            if self.reached == NO_NODE || self.guess[ci] < self.guess.get(usize::from(self.reached)).copied().unwrap_or(u32::MAX) {
                self.reached = cur;
            }
            let edges = graph.nodes.get(ci).map_or([NO_EDGE; 4], |n| n.edges);
            for e in edges {
                let e = e & 0xFFFF;
                if e == NO_EDGE {
                    continue;
                }
                let Some(edge) = graph.edges.get(e as usize) else { continue };
                let (next, step) = if edge.ends[0] == u32::from(cur) && edge.lengths[0] != BARRED {
                    (edge.ends[1] & 0xFFFF, edge.lengths[0])
                } else if edge.lengths[1] != BARRED {
                    (edge.ends[0] & 0xFFFF, edge.lengths[1])
                } else {
                    (u32::from(NO_NODE), BARRED)
                };
                if next != u32::from(NO_NODE) && step != BARRED && self.closed.get(next as usize) != Some(&2) {
                    self.relax(graph, next as u16, cur, step);
                }
            }
            if self.closed.get(usize::from(self.goal)) == Some(&2) {
                self.ready = true;
                break;
            }
        }
        self.build_route(graph, src);
        self.ready
    }

    /// x360 `0x82260F70(path)`: from the goal (or, not ready, from the node reached, then ready) back to the start,
    /// each step's edge is the shortest of the parent's edges that leads to the node in an open direction (0 with
    /// none, whose length -1 is added), listed from the goal end; the length is their sum. Then the first and the last
    /// edge are each replaced by the parallel edge whose road lies nearest the request's end (x360 `0x822612B0`).
    fn build_route(&mut self, graph: &RoadGraph, src: &dyn GraphSource) {
        let mut cur = self.goal;
        if !self.ready {
            cur = self.reached;
            self.ready = true;
        }
        self.edge_count = 0;
        self.length = 0;
        self.edges.clear();
        while cur != self.start {
            let Some(ci) = self.slot(cur, "0x82260F70") else { break };
            let parent = self.parent[ci];
            let (mut best, mut best_len) = (0u32, BARRED);
            let pe = graph.nodes.get(usize::from(parent)).map_or([NO_EDGE; 4], |n| n.edges);
            for e in pe {
                let e = e & 0xFFFF;
                if e == NO_EDGE {
                    continue;
                }
                let Some(edge) = graph.edges.get(e as usize) else { continue };
                let (p, c) = (u32::from(parent), u32::from(cur));
                let len = if edge.ends[0] == p && edge.ends[1] == c && edge.lengths[0] != BARRED {
                    Some(edge.lengths[0])
                } else if edge.ends[1] == p && edge.ends[0] == c && edge.lengths[1] != BARRED {
                    Some(edge.lengths[1])
                } else {
                    None
                };
                if let Some(len) = len.filter(|&l| l < best_len) {
                    best_len = len;
                    best = e;
                }
            }
            self.edges.push(best);
            self.edge_count += 1;
            self.length = self.length.wrapping_add(best_len);
            cur = parent;
        }
        if self.edge_count != 0 {
            self.nearest_parallel(graph, src, 0, self.to);
            if self.edge_count > 1 {
                self.nearest_parallel(graph, src, self.edge_count as usize - 1, self.from);
            }
        }
    }

    /// x360 `0x822612B0(path, i, point)`: route edge `i`'s distance to `point` (`0x4FED00`; 0.0, `[0x820BAF14]`, when
    /// it answers false), then of end 0's edges the ones that join end 1 in an open direction (at most four): the first
    /// whose road lies strictly nearer replaces it.
    fn nearest_parallel(&mut self, graph: &RoadGraph, src: &dyn GraphSource, i: usize, point: [f32; 3]) {
        let Some(&e) = self.edges.get(i) else { return };
        let Some(edge) = graph.edges.get(e as usize) else { return };
        let mut best = e;
        let mut dist = RoadGraph::road_distance(src, edge.key, point).map_or(0.0, |d| d.0);
        let (a, b) = (edge.ends[0], edge.ends[1]);
        let Some(node) = graph.nodes.get(a as usize) else { return };
        for c in node.edges {
            if c == NO_EDGE {
                continue;
            }
            let Some(ce) = graph.edges.get(c as usize) else { continue };
            let joins = (ce.ends[0] == b && ce.lengths[0] != BARRED) || (ce.ends[1] == b && ce.lengths[1] != BARRED);
            if !joins {
                continue;
            }
            if let Some((d, _)) = RoadGraph::road_distance(src, ce.key, point) {
                if d < dist {
                    dist = d;
                    best = c;
                }
            }
        }
        self.edges[i] = best;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Empty;
    impl GraphSource for Empty {
        fn slots(&self, _: GraphContainer) -> Vec<(u32, &[u32])> {
            Vec::new()
        }
        fn lanes(&self, _: u32) -> Option<&[u32]> {
            None
        }
        fn road_path_name(&self, _: u32) -> Option<u32> {
            None
        }
        fn path(&self, _: u32) -> Option<PathView<'_>> {
            None
        }
        fn transform(&self, _: u32) -> Option<([f32; 3], [f32; 4])> {
            None
        }
    }

    #[test]
    fn nearest_nodes_rounds_the_manhattan_distance_and_keeps_the_first_of_equals() {
        let node = |x: f32, z: f32| RoadNode { pos: [x, 0.0, z], ..Default::default() };
        let g = RoadGraph { nodes: vec![node(10.0, 0.0), node(0.0, 10.4), node(-3.0, 0.0)], ..Default::default() };
        // to (0, 0): node 1 is 10.4 -> 10, node 0 is 10, node 2 is 3; from (10, 10): node 0 is 10, node 1 is 10.4 -> 10.
        assert_eq!(g.nearest_nodes([10.0, 0.0, 10.0], [0.0; 3]), (0, 2));
        assert_eq!(RoadGraph::default().nearest_nodes([1.0; 3], [2.0; 3]), (NO_NODE, NO_NODE));
    }

    #[test]
    fn nearest_nodes_truncates_the_distance_like_the_exe() {
        let node = |x: f32, z: f32| RoadNode { pos: [x, 0.0, z], ..Default::default() };
        // 0x4FE4FA..0x4FE513: fistp dword with the truncate control word. 10.75 -> 10 beats 11; rounding gave 11 = 11
        // and kept node 0.
        let g = RoadGraph { nodes: vec![node(11.0, 0.0), node(10.75, 0.0)], ..Default::default() };
        assert_eq!(g.nearest_nodes([0.0; 3], [0.0; 3]), (1, 1));
        // Beyond the dword range fistp stores 0x80000000, low word 0 (0x4FE517).
        assert_eq!(trunc_dword_low(3.0e9), 0);
        assert_eq!(trunc_dword_low(65537.9), 1);
    }

    #[test]
    fn a_request_on_an_empty_graph_stores_the_ends_and_asks_for_no_search() {
        let mut p = RoadPath::default();
        let r = p.request(&RoadGraph::default(), &Empty, [200.0, 0.0, 200.0], [-2823.0, 0.0, -1380.0]);
        assert_eq!(r, Request::Stored);
        assert_eq!((p.start, p.goal, p.edge_count, p.length), (NO_NODE, NO_NODE, 0, 0));
        assert_eq!(p.to, [-2823.0, 0.0, -1380.0]);
        p.ready = false;
        assert_eq!(p.request(&RoadGraph::default(), &Empty, [0.0; 3], [0.0; 3]), Request::Busy);
    }

    /// A square 0-1-2-3 with a long way round: 0->1 (10), 1->2 (10), 0->3 (5), 3->2 (30); 2->1 barred. The search from
    /// 0 to 2 goes through 1 (20, not 35); the route lists the edge into the goal first.
    #[test]
    fn the_search_takes_the_cheaper_way_and_lists_the_route_from_the_goal() {
        let node = |x: f32, z: f32, edges: [u32; 4]| RoadNode { key: 0, pos: [x, 0.0, z], edges };
        let edge = |a: u32, b: u32, l: [u32; 2]| RoadEdge { key: 0, ends: [a, b], lengths: l };
        let g = RoadGraph {
            edges: vec![edge(0, 1, [10, 10]), edge(1, 2, [10, BARRED]), edge(0, 3, [5, 5]), edge(3, 2, [30, 30])],
            searched_edges: 4,
            nodes: vec![
                node(0.0, 0.0, [0, 2, NO_EDGE, NO_EDGE]),
                node(10.0, 0.0, [0, 1, NO_EDGE, NO_EDGE]),
                node(10.0, 10.0, [1, 3, NO_EDGE, NO_EDGE]),
                node(0.0, 5.0, [2, 3, NO_EDGE, NO_EDGE]),
            ],
        };
        let mut p = RoadPath::default();
        p.start_search(&g, 0, 2);
        assert!(!p.ready);
        assert!(p.step(&g, &Empty));
        assert_eq!((p.edge_count, p.length, p.edges.clone()), (2, 20, vec![1, 0]));
        // From 2 to 0: 2->1 is barred, so the way is 2->3->0 (35).
        let mut p = RoadPath::default();
        p.start_search(&g, 2, 0);
        assert!(p.step(&g, &Empty));
        assert_eq!((p.edge_count, p.length, p.edges.clone()), (2, 35, vec![2, 3]));
    }

    #[test]
    fn a_goal_out_of_reach_routes_to_the_node_nearest_it() {
        let node = |x: f32, edges: [u32; 4]| RoadNode { key: 0, pos: [x, 0.0, 0.0], edges };
        let g = RoadGraph {
            edges: vec![RoadEdge { key: 0, ends: [0, 1], lengths: [7, 7] }],
            searched_edges: 1,
            nodes: vec![node(0.0, [0, NO_EDGE, NO_EDGE, NO_EDGE]), node(5.0, [0, NO_EDGE, NO_EDGE, NO_EDGE]), node(9.0, [NO_EDGE; 4])],
        };
        let mut p = RoadPath::default();
        p.start_search(&g, 0, 2);
        assert!(p.step(&g, &Empty));
        assert_eq!((p.reached, p.edge_count, p.length), (1, 1, 7));
    }
}

/// `0x824D90` (`to_world`) and `0x824E20` (`to_local`) against the exe's bytes: the vectors run each function with the
/// library's D3DXQuaternionNormalize, D3DXMatrixRotationQuaternion and D3DXVec3TransformNormal from the dump. Every row the
/// harness does not mark is compared bit for bit; a marked row (`# nan:` lines: two NaN operands in one SSE instruction,
/// where the emulator is known to differ from the processor) is skipped by `Vectors::is_evidence` and nothing else. The
/// two allowances are the lane brief's: the exe's invalid-operation NaN `0xFFC00000` equals this host's `0x7FC00000`, and a
/// row with a signalling NaN input compares its NaN outputs quieted.
#[cfg(test)]
mod fn_vectors {
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
    }

    fn is_nan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0
    }

    fn signalling(bits: u32) -> bool {
        is_nan(bits) && bits & 0x0040_0000 == 0
    }

    fn same(exe: u32, port: u32, signalling_row: bool) -> bool {
        let quiet = |b: u32| if signalling_row && is_nan(b) { b | 0x0040_0000 } else { b };
        let (e, p) = (quiet(exe), quiet(port));
        e == p || (e == 0xFFC0_0000 && p == 0x7FC0_0000)
    }

    /// Run `port` over every evidence row of `vectors`: the inputs `a` and `b` are the two blocks the spec lists (the
    /// transform at `xf_at`, the vector at the other index).
    fn check(text: &str, function: &str, xf_at: usize, port: impl Fn(&([f32; 3], [f32; 4]), [f32; 3]) -> [f32; 3]) {
        let v = Vectors::parse(text).expect("the vectors parse");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let (mut bad, mut compared, mut marked) = (Vec::new(), 0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}: the exe did not return", c.index);
            if !v.is_evidence(c.index) {
                marked += 1;
                continue;
            }
            let (xf, p) = (&c.inputs[xf_at], &c.inputs[1 - xf_at]);
            let f = |b: &[u8], at: usize| f32::from_bits(word(b, at));
            let transform = ([f(xf, 0), f(xf, 4), f(xf, 8)], [f(xf, 16), f(xf, 20), f(xf, 24), f(xf, 28)]);
            let sig = (0..3).any(|i| signalling(word(p, 4 * i))) || [0, 1, 2, 4, 5, 6, 7].iter().any(|&i| signalling(word(xf, 4 * i)));
            let got = port(&transform, [f(p, 0), f(p, 4), f(p, 8)]);
            for (i, g) in got.iter().enumerate() {
                let exe = word(&c.outputs[0], 4 * i);
                if !same(exe, g.to_bits(), sig) {
                    bad.push(format!("case {} word {i}: transform {transform:?}: exe {exe:#010x} port {:#010x}", c.index, g.to_bits()));
                }
            }
            compared += 1;
        }
        assert!(bad.is_empty(), "{} words differ:\n{}", bad.len(), bad.join("\n"));
        assert_eq!(compared + marked, v.cases.len());
        assert!(compared > 200, "{compared} rows compared, {marked} marked");
    }

    #[test]
    fn fn_00824d90_to_world() {
        check(include_str!("../tests/fn_vectors/00824d90.vec"), "0x00824d90", 1, super::to_world);
    }

    #[test]
    fn fn_00824e20_to_local() {
        check(include_str!("../tests/fn_vectors/00824e20.vec"), "0x00824e20", 0, super::to_local);
    }
}
