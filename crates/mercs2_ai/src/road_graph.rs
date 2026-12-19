//! The road graph the GPS and the AI's road driving read (`[0xED5578]`, built at level load by `0x4FD9F0`), and the
//! path object the GPS asks it for a route with (`0x4FF620`, held at the player's `+0x38C`).

/// The node index that names no node (`0xFFFF`).
pub const NO_NODE: u16 = 0xFFFF;

/// `[0xB9B664]` = 1.0: the squared distance a request's ends must move before the nearest nodes are looked up again.
const MOVE_SQ: f32 = 1.0;
/// `[0xBEA9AC]` = `f32::MAX`: the nearest edge's distance before any edge answers (`0x4FE660`).
const FAR: f32 = f32::MAX;

/// One edge (`graph + 0x10 + 0x14 i`): its road's key, its two end nodes, and its two lengths.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RoadEdge {
    /// `+0`.
    pub key: u32,
    /// `+4`, `+8`.
    pub ends: [u32; 2],
    /// `+0xC`, `+0x10`.
    pub lengths: [u32; 2],
}

/// One node (`graph + 0x13898 + 0x20 i`): its key, its place, and the four edges that meet there (`0xFFFF` for none).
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
    /// `+0x13894`: how many of [`Self::edges`] the nearest-edge search `0x4FE660` walks.
    pub searched_edges: usize,
    pub nodes: Vec<RoadNode>,
}

/// `fabs` (`0x401750`) of `a - b` as the x87 leaves it: the float difference, then its absolute value.
fn diff(a: f32, b: f32) -> f32 {
    (a - b).abs()
}

/// `fistp` in the x87's round-to-nearest-even mode.
fn round_even(v: f64) -> i64 {
    v.round_ties_even() as i64
}

impl RoadGraph {
    /// `0x4FE450`: the node nearest `from` and the node nearest `to`, by `|dz| + |dx|` rounded to an integer and cut to
    /// 16 bits, the first of equals kept. No node: both [`NO_NODE`].
    pub fn nearest_nodes(&self, from: [f32; 3], to: [f32; 3]) -> (u16, u16) {
        let (mut best_from, mut best_to) = (u32::MAX, u32::MAX);
        let (mut from_node, mut to_node) = (NO_NODE, NO_NODE);
        for (i, n) in self.nodes.iter().enumerate() {
            let d = (round_even(f64::from(diff(n.pos[2], to[2])) + f64::from(diff(n.pos[0], to[0]))) as u32) & 0xFFFF;
            if d < best_to {
                to_node = i as u16;
                best_to = d;
            }
            let d = (round_even(f64::from(diff(n.pos[2], from[2])) + f64::from(diff(n.pos[0], from[0]))) as u32) & 0xFFFF;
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
    /// `+0x28`.
    pub search_state: u32,
    /// `+0x2C`: the route's length.
    pub length: u32,
    /// `+0x17A0`: the route's edges, in order.
    pub edges: Vec<u32>,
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
    /// The ends are different nodes: the search `0x4FF900` (slot `[0x245DC80]`) runs from `start` to `goal`.
    Search,
}

impl RoadPath {
    /// `0x4FF6A0`: a request for a route from `from` to `to`. When either end moved by 1 or more (squared, in x and z)
    /// the nearest nodes are looked up again (`0x4FE450`), and a node that differs from the last one, or an end that
    /// moved, is checked against the nearest edge (`0x4FE660`): a node farther (`|dz| + |dx|`) than that edge is
    /// replaced by the edge's first end. Both ends are stored; when both nodes exist and differ, the search is due.
    ///
    /// `nearest_edge` is `0x4FE660`: the nearest searched edge and its distance, `None` with no edge (its distance
    /// then stays [`FAR`]).
    pub fn request(&mut self, graph: &RoadGraph, from: [f32; 3], to: [f32; 3], nearest_edge: &dyn Fn([f32; 3]) -> Option<(usize, f32)>) -> Request {
        if !self.ready {
            return Request::Busy;
        }
        let sq = |a: [f32; 3], b: [f32; 3]| {
            let (dx, dz) = (a[0] - b[0], a[2] - b[2]);
            dz * dz + dx * dx
        };
        let (d_from, d_to) = (sq(from, self.from), sq(to, self.to));
        let (start, goal) = if MOVE_SQ <= d_from || MOVE_SQ <= d_to {
            let (mut start, mut goal) = graph.nearest_nodes(from, to);
            let refine = |node: &mut u16, at: [f32; 3]| {
                let (edge, reach) = nearest_edge(at).map_or((None, FAR), |(e, d)| (Some(e), d));
                // A node index past the graph (`0xFFFF` with no node) is read past the node array at
                // `0x4FF79F` / `0x4FF85B`: retail's undefined read; taken as no node, so the edge test is not passed.
                let Some(pos) = graph.node_pos(*node) else { return };
                let d = f64::from(diff(at[0], pos[0])) + f64::from(diff(at[2], pos[2]));
                if f64::from(reach) < d {
                    if let Some(e) = edge.and_then(|e| graph.edges.get(e)) {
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
        self.start = start;
        self.goal = goal;
        if start != goal {
            // The search's start (x360 `0x822607B0`: `+6`, `+8` stored, `+4` cleared, `+0xA` = none, `+0x28` = 1).
            return Request::Search;
        }
        self.reached = goal;
        Request::Stored
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_nodes_rounds_the_manhattan_distance_and_keeps_the_first_of_equals() {
        let node = |x: f32, z: f32| RoadNode { pos: [x, 0.0, z], ..Default::default() };
        let g = RoadGraph { nodes: vec![node(10.0, 0.0), node(0.0, 10.4), node(-3.0, 0.0)], ..Default::default() };
        // to (0, 0): node 1 is 10.4 -> 10, node 0 is 10, node 2 is 3; from (10, 10): node 0 is 10, node 1 is 10.4 -> 10.
        assert_eq!(g.nearest_nodes([10.0, 0.0, 10.0], [0.0; 3]), (0, 2));
        assert_eq!(RoadGraph::default().nearest_nodes([1.0; 3], [2.0; 3]), (NO_NODE, NO_NODE));
    }

    #[test]
    fn a_request_on_an_empty_graph_stores_the_ends_and_asks_for_no_search() {
        let mut p = RoadPath::default();
        let r = p.request(&RoadGraph::default(), [200.0, 0.0, 200.0], [-2823.0, 0.0, -1380.0], &|_| None);
        assert_eq!(r, Request::Stored);
        assert_eq!((p.start, p.goal, p.edge_count, p.length), (NO_NODE, NO_NODE, 0, 0));
        assert_eq!(p.to, [-2823.0, 0.0, -1380.0]);
        p.ready = false;
        assert_eq!(p.request(&RoadGraph::default(), [0.0; 3], [0.0; 3], &|_| None), Request::Busy);
    }
}
