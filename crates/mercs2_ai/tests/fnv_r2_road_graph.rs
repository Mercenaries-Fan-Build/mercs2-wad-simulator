//! The lane r2_road_graph: the road graph's functions the port already had (`has-it` rows of i2_ai_01) against the exe's own
//! bytes. Each test reads the vectors file that `mercs2_probe fn-vectors` wrote for the function's spec
//! (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), builds the port's inputs from the case's buffers, calls the port's own item and
//! compares what the exe captured bit for bit.

mod support {
    use std::collections::HashMap;

    use mercs2_ai::road_graph::{GraphContainer, GraphSource, PathView};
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

    /// The cases that returned, and how many did not.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// A resident `path` asset as the case lays it out.
    pub struct PathData {
        pub length: f32,
        pub state: u16,
        pub points: Vec<[f32; 3]>,
    }

    /// What the road graph reads from the world, as a case laid it out: the transform pool's rows by key, the road
    /// rows' path names and the one resident path the case's `path` asset handler answers every name with (`None`: no
    /// handler for the type). Every name the port asks the handler for is kept in `asked`.
    #[derive(Default)]
    pub struct World {
        pub transforms: HashMap<u32, ([f32; 3], [f32; 4])>,
        pub road_names: HashMap<u32, u32>,
        pub any_path: Option<PathData>,
        pub asked: std::cell::RefCell<Vec<u32>>,
        /// The held slots of the IntersectionToIntersection container, in slot order.
        pub link_slots: Vec<(u32, Vec<u32>)>,
    }

    impl GraphSource for World {
        fn slots(&self, c: GraphContainer) -> Vec<(u32, &[u32])> {
            match c {
                GraphContainer::IntersectionToIntersection => self.link_slots.iter().map(|(k, r)| (*k, r.as_slice())).collect(),
                _ => Vec::new(),
            }
        }
        fn lanes(&self, _: u32) -> Option<&[u32]> {
            None
        }
        fn road_path_name(&self, key: u32) -> Option<u32> {
            self.road_names.get(&key).copied()
        }
        fn path(&self, name: u32) -> Option<PathView<'_>> {
            self.asked.borrow_mut().push(name);
            self.any_path.as_ref().map(|p| PathView { length: p.length, state: p.state, points: &p.points })
        }
        fn transform(&self, key: u32) -> Option<([f32; 3], [f32; 4])> {
            self.transforms.get(&key).copied()
        }
    }

    /// The transform pool a case laid out (`0xDF9C90`: the keys array, the table slot -> index, the page array and its page
    /// of 0x20-byte rows; position at +0, quaternion at +0x10): a key that has an index in the table has the row of that
    /// index; with a null page there are no rows.
    pub fn transform_pool(keys: &[u8], table: &[u8], pagearr: &[u8], page: &[u8]) -> HashMap<u32, ([f32; 3], [f32; 4])> {
        let mut out = HashMap::new();
        if word(pagearr, 0) == 0 {
            return out;
        }
        for index in 0..8usize {
            let held = (0..8).any(|slot| word(table, 4 * slot) as usize == index && word(table, 4 * slot) != u32::MAX);
            if !held || 0x20 * index + 0x20 > page.len() || 4 * index + 4 > keys.len() {
                continue;
            }
            let row = 0x20 * index;
            let pos = [float(page, row), float(page, row + 4), float(page, row + 8)];
            let q = [float(page, row + 0x10), float(page, row + 0x14), float(page, row + 0x18), float(page, row + 0x1C)];
            out.entry(word(keys, 4 * index)).or_insert((pos, q));
        }
        out
    }

    /// The Road pool a case laid out (`0x17BD8F8`, flags bit 3): the slot -> key table and the page of 0x10-byte rows (word 0
    /// the path's name); a slot whose table word is -1 holds no road.
    pub fn road_names(table: &[u8], page: &[u8]) -> HashMap<u32, u32> {
        let mut out = HashMap::new();
        for slot in 0..8usize {
            let key = word(table, 4 * slot);
            if key != u32::MAX {
                out.entry(key).or_insert(word(page, 0x10 * slot));
            }
        }
        out
    }

    /// The type of the `path` asset in the registry's table (`+0x458`, the slot of 0xBCFE6314 % 0x100) and the path
    /// object the registry's handler answers with (state u16 at +0x14, count at +0x1C) over its points array.
    pub fn handler_path(registry: &[u8], object: &[u8], points: &[u8]) -> Option<PathData> {
        if word(registry, 0x458) != mercs2_ai::road_graph::PATH_TYPE {
            return None;
        }
        let state = u16::from_le_bytes([object[0x14], object[0x15]]);
        let count = word(object, 0x1C) as usize;
        assert!(count <= points.len() / 12, "path point count {count} is past the laid-out points");
        let points = (0..count).map(|i| [float(points, 12 * i), float(points, 12 * i + 4), float(points, 12 * i + 8)]).collect();
        Some(PathData { length: 0.0, state, points })
    }

    /// The exe's float words and the port's: equal bits, or the exe's invalid-operation NaN `0xFFC00000` against the port's
    /// `0x7FC00000`. An invalid operation gives `0xFFC00000` on any x86 processor and `0x7FC00000` from the same Rust on the
    /// arm64 machine the tests run on (the lane brief's second NaN section); nothing else is loosened.
    pub fn same_bits(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    /// The recorded calls of a spec with the `asset` stub (index 0: handler, request pointer, then the request's name and
    /// type words) and the `memset` stub (index 1: destination, value, count): `(stub index, words)` in call order. Layout:
    /// `u32` count, then per call the stub index, the return address and the argument words (+ the request's 8 bytes).
    pub fn calls_of(calls: &[u8]) -> Vec<(u32, Vec<u32>)> {
        let n = word(calls, 0) as usize;
        // The shortest record is 20 bytes: a count past that is not this capture's.
        assert!(n <= (calls.len() - 4) / 20, "call count {n} is past the capture");
        let mut at = 4;
        let mut out = Vec::new();
        for _ in 0..n {
            let stub = word(calls, at);
            at += 8;
            let words = match stub {
                0 => vec![word(calls, at), word(calls, at + 4), word(calls, at + 8), word(calls, at + 12)],
                _ => vec![word(calls, at), word(calls, at + 4), word(calls, at + 8)],
            };
            at += 4 * words.len();
            out.push((stub, words));
        }
        out
    }

    /// The names of the recorded calls of the `asset` stub (`capture: calls`: `u32` count, then per call the stub index and
    /// the return address, the handler word, the request word and the request's 8 bytes {name, type}): each call's
    /// (name, type).
    pub fn asset_calls(calls: &[u8]) -> Vec<(u32, u32)> {
        let n = word(calls, 0) as usize;
        assert!(n <= (calls.len() - 4) / 24, "call count {n} is past the capture");
        (0..n).map(|i| (word(calls, 4 + 24 * i + 16), word(calls, 4 + 24 * i + 20))).collect()
    }
}

use mercs2_ai::road_graph::{link_length, Request, RoadEdge, RoadGraph, RoadNode, RoadPath, NO_EDGE, PATH_NODES, PATH_TYPE};
use support::{asset_calls, calls_of, float, handler_path, load, returned, road_names, same_bits, transform_pool, word, World};

/// `0x4FEA80`: the straight length between the places of two keys. Inputs: 0 key a (eax), 1 key b, 2 the transform pool
/// global, 3 the template pool global, 4 the keys array, 5 the slot table, 6 the page array, 7 the page of rows; output 0 is
/// eax. Both false answers of `0x665AF0` (the first call and the second), a hash collision, a wrapped probe, a null page,
/// a different multiplier, zero, huge, infinite and NaN lengths and the truncation edges are rows.
#[test]
fn fn_004fea80_link_length() {
    let v = load(include_str!("fn_vectors/004fea80.vec"), "0x004fea80");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut found, mut barred) = (0, 0);
    for c in ok {
        assert!(v.marks(c.index).is_empty(), "case {} has an emulator mark", c.index);
        let world = World { transforms: support::transform_pool(&c.inputs[4], &c.inputs[5], &c.inputs[6], &c.inputs[7]), ..World::default() };
        let got = link_length(&world, c.input_u32(0), c.input_u32(1));
        assert_eq!(got, c.output_u32(0), "case {}: a {:#x} b {:#x}", c.index, c.input_u32(0), c.input_u32(1));
        if got == u32::MAX {
            barred += 1;
        } else {
            found += 1;
        }
    }
    assert!(found > 10 && barred > 5, "found {found} barred {barred}");
}

/// The case's world for the road functions (`004fed00.yaml`'s argument order: 4 the Road pool, 5 its slot table, 6 its page
/// array, 7 its page, 10 the registry, 13 the path object, 14 its points, 17..20 the transform pool's keys, table, page
/// array and page); `skew` is how many arguments the spec has before the Road pool beyond `004fed00.yaml`'s four.
fn road_world(c: &mercs2_formats::fn_vectors::Case, skew: usize) -> World {
    let i = |n: usize| &c.inputs[n + skew];
    World {
        transforms: transform_pool(i(17), i(18), i(19), i(20)),
        road_names: road_names(i(5), i(7)),
        any_path: handler_path(i(10), i(13), i(14)),
        ..World::default()
    }
}

/// `0x4FED00` (its body `0x4FED0C`): the road's path point nearest a point. Inputs: 0 the road key (eax), 1 the point, 2 the
/// out place, 3 the out distance, then the pools; outputs: eax (al is the answer), the place, the distance, the calls of the
/// `path` asset handler stub. Every exit is a row: no road, a path name of 0, no handler for the type, a state other than 2 or
/// 4 (0, 1, 3, 6), no transform, and the answers with states 2 and 4 over ties, the three nearest-point positions, rotated and
/// non-unit and zero quaternions and NaN / infinite / huge points. On a false answer the out words stay as they were (0xCD).
#[test]
fn fn_004fed00_road_distance() {
    let v = load(include_str!("fn_vectors/004fed00.vec"), "0x004fed00");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut answered, mut refused) = (0, 0);
    for c in ok {
        assert!(v.marks(c.index).is_empty(), "case {} has an emulator mark", c.index);
        let world = road_world(c, 0);
        let at = [float(&c.inputs[1], 0), float(&c.inputs[1], 4), float(&c.inputs[1], 8)];
        let key = c.input_u32(0);
        let got = RoadGraph::road_distance(&world, key, at);
        let exe_true = c.output_u32(0) & 0xFF == 1;
        assert_eq!(got.is_some(), exe_true, "case {} key {key:#x}", c.index);
        match got {
            Some((d, p)) => {
                answered += 1;
                assert!(same_bits(word(&c.outputs[2], 0), d.to_bits()), "case {}: distance {:#x} vs {:#x}", c.index, word(&c.outputs[2], 0), d.to_bits());
                for (i, w) in p.iter().enumerate() {
                    assert!(same_bits(word(&c.outputs[1], 4 * i), w.to_bits()), "case {}: place {i} {:#x} vs {:#x}", c.index, word(&c.outputs[1], 4 * i), w.to_bits());
                }
            }
            None => {
                refused += 1;
                assert_eq!((c.outputs[1].as_slice(), c.outputs[2].as_slice()), (&[0xCDu8; 12][..], &[0xCDu8; 4][..]), "case {}: the out words were written", c.index);
            }
        }
        let exe_calls = asset_calls(&c.outputs[3]);
        // The stub is entered only when the registry has the type's handler; without one the lookup 0x463DC0 answers 0
        // and the port's `path` is that same lookup, asked once.
        let asked = world.asked.borrow();
        let port_calls: Vec<(u32, u32)> = if world.any_path.is_some() { asked.iter().map(|&n| (n, PATH_TYPE)).collect() } else { Vec::new() };
        assert_eq!(exe_calls, port_calls, "case {}: the path asset requests", c.index);
    }
    assert!(answered > 30 && refused > 7, "answered {answered} refused {refused}");
}

/// `0x4FE660`: the searched edge whose road is nearest a point. Inputs: 0 the graph (edi), 1 the point, 2 the out distance, 3 the
/// graph's edge keys (`+0x10 + 0x14 i`, four laid out), 4 the searched count, then the road functions' pools (one more argument
/// than `004fed00.yaml`); outputs: eax, the out distance, the calls of the `path` handler stub. Rows: no edge searched, one to
/// four, the first / a middle / the last the nearest, a tie, absent roads first and later, every road refused, NaN and
/// infinite points; the out distance starts at `f32::MAX` ([0xBEA9AC]).
#[test]
fn fn_004fe660_nearest_edge() {
    let v = load(include_str!("fn_vectors/004fe660.vec"), "0x004fe660");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut none, mut some) = (0, 0);
    for c in ok {
        assert!(v.marks(c.index).is_empty(), "case {} has an emulator mark", c.index);
        let world = road_world(c, 1);
        let at = [float(&c.inputs[1], 0), float(&c.inputs[1], 4), float(&c.inputs[1], 8)];
        let edges = (0..4).map(|i| RoadEdge { key: word(&c.inputs[3], 0x14 * i), ..RoadEdge::default() }).collect();
        let graph = RoadGraph { edges, searched_edges: word(&c.inputs[4], 0) as usize, ..RoadGraph::default() };
        let (edge, dist) = graph.nearest_edge(&world, at);
        assert_eq!(edge, c.output_u32(0), "case {}: edge", c.index);
        assert!(same_bits(word(&c.outputs[1], 0), dist.to_bits()), "case {}: distance {:#x} vs {:#x}", c.index, word(&c.outputs[1], 0), dist.to_bits());
        if edge == NO_EDGE {
            none += 1;
        } else {
            some += 1;
        }
        let asked = world.asked.borrow();
        let port_calls: Vec<(u32, u32)> = if world.any_path.is_some() { asked.iter().map(|&n| (n, PATH_TYPE)).collect() } else { Vec::new() };
        assert_eq!(asset_calls(&c.outputs[2]), port_calls, "case {}: the path asset requests", c.index);
    }
    assert!(none >= 4 && some > 20, "none {none} some {some}");
}

/// `0x4FF6A0`: the route request. Inputs: 0 the path object (esi), 1 from, 2 to, 3 the object's header (+0..+0x40), 4 its parent
/// window (+0x990), 5 the estimate window (+0x17A0), 6 the cost window (+0x2A60), 7 the guess window (+0x3D20), 8 the graph
/// pointer, 9 the edges (key at +0x14 i, first end at +4), 10 the searched count, 11 the nodes (+4 x, +8 y, +0xC z), 12 the node
/// count, then the road functions' pools (nine more arguments than `004fed00.yaml`); outputs: eax (al), the header, the four
/// windows, the calls (the `path` handler stub and the `memset` stub). The port's arrays hold the windows' bytes before the call
/// and are compared whole after it; the closed flags hold 0xAA before and are all 0 exactly when the exe called memset.
#[test]
fn fn_004ff6a0_request() {
    let v = load(include_str!("fn_vectors/004ff6a0.vec"), "0x004ff6a0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut busy, mut stored, mut search) = (0, 0, 0);
    // Searches whose end node is neither the stored one nor the nearest one: the node was replaced by the road's first end
    // (`0x4FF7F2`, `0x4FF87E`); searches that kept a newly looked up nearest node passed the refinement by.
    let (mut replaced, mut kept) = ([0, 0], [0, 0]);
    for c in ok {
        assert!(v.marks(c.index).is_empty(), "case {} has an emulator mark", c.index);
        let world = road_world(c, 9);
        let vec3 = |b: &[u8]| [float(b, 0), float(b, 4), float(b, 8)];
        let (from, to) = (vec3(&c.inputs[1]), vec3(&c.inputs[2]));
        let (hdr, parent, estimate, cost, guess) = (&c.inputs[3], &c.inputs[4], &c.inputs[5], &c.inputs[6], &c.inputs[7]);
        let u16_at = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
        let count = u16_at(&c.inputs[12], 0) as usize;
        assert!(count <= 5, "case {}: the spec lays five nodes, not {count}", c.index);
        let graph = RoadGraph {
            edges: (0..4).map(|i| RoadEdge { key: word(&c.inputs[9], 0x14 * i), ends: [word(&c.inputs[9], 0x14 * i + 4), 0], ..RoadEdge::default() }).collect(),
            searched_edges: word(&c.inputs[10], 0) as usize,
            nodes: (0..count).map(|i| RoadNode { pos: [float(&c.inputs[11], 0x20 * i + 4), float(&c.inputs[11], 0x20 * i + 8), float(&c.inputs[11], 0x20 * i + 0xC)], ..RoadNode::default() }).collect(),
        };
        let mut path = RoadPath {
            ready: hdr[4] != 0,
            start: u16_at(hdr, 6),
            goal: u16_at(hdr, 8),
            reached: u16_at(hdr, 0xA),
            edge_count: word(hdr, 0xC),
            from: vec3(&hdr[0x10..]),
            to: vec3(&hdr[0x1C..]),
            search_state: word(hdr, 0x28),
            length: word(hdr, 0x2C),
            closed: vec![0xAA; PATH_NODES],
            ..RoadPath::default()
        };
        for i in 0..8 {
            path.heap[i] = u16_at(hdr, 0x30 + 2 * i);
            path.cost[i] = word(cost, 4 * i);
            path.guess[i] = word(guess, 4 * i);
            path.estimate[i] = word(estimate, 4 * i);
        }
        for i in 0..16 {
            path.parent[i] = u16_at(parent, 2 * i);
        }
        let got = path.request(&graph, &world, from, to);
        if got == Request::Search {
            let nearest = graph.nearest_nodes(from, to);
            for (end, (node, near, old)) in [(path.start, nearest.0, u16_at(hdr, 6)), (path.goal, nearest.1, u16_at(hdr, 8))].into_iter().enumerate() {
                if node != old {
                    if node == near {
                        kept[end] += 1;
                    } else {
                        replaced[end] += 1;
                    }
                }
            }
        }
        let al = c.output_u32(0) & 0xFF;
        match got {
            Request::Busy => {
                busy += 1;
                assert_eq!(al, 0, "case {}: busy", c.index);
            }
            Request::Stored => {
                stored += 1;
                assert_eq!(al, u32::from(path.ready), "case {}: stored returns [esi+4]", c.index);
            }
            Request::Search => {
                search += 1;
                assert_eq!(al, 0, "case {}: search returns the start's al", c.index);
            }
        }
        let out = &c.outputs[1];
        assert_eq!(u32::from(path.ready), u32::from(out[4]), "case {}: ready", c.index);
        assert_eq!((path.start, path.goal, path.reached), (u16_at(out, 6), u16_at(out, 8), u16_at(out, 0xA)), "case {}: start goal reached", c.index);
        assert_eq!((path.edge_count, path.search_state, path.length), (word(out, 0xC), word(out, 0x28), word(out, 0x2C)), "case {}: counts", c.index);
        assert_eq!(path.from.map(f32::to_bits), vec3(&out[0x10..]).map(f32::to_bits), "case {}: from", c.index);
        assert_eq!(path.to.map(f32::to_bits), vec3(&out[0x1C..]).map(f32::to_bits), "case {}: to", c.index);
        for i in 0..8 {
            assert_eq!(path.heap[i], u16_at(out, 0x30 + 2 * i), "case {}: heap {i}", c.index);
            assert_eq!(path.cost[i], word(&c.outputs[4], 4 * i), "case {}: cost {i}", c.index);
            assert_eq!(path.guess[i], word(&c.outputs[5], 4 * i), "case {}: guess {i}", c.index);
            assert_eq!(path.estimate[i], word(&c.outputs[3], 4 * i), "case {}: estimate {i}", c.index);
        }
        for i in 0..16 {
            assert_eq!(path.parent[i], u16_at(&c.outputs[2], 2 * i), "case {}: parent {i}", c.index);
        }
        let calls = calls_of(&c.outputs[6]);
        let memsets: Vec<&Vec<u32>> = calls.iter().filter(|(s, _)| *s == 1).map(|(_, w)| w).collect();
        let cleared = path.closed.iter().all(|&b| b == 0);
        assert_eq!(memsets.len(), usize::from(cleared), "case {}: the closed flags and the memset call", c.index);
        if let Some(w) = memsets.first() {
            assert_eq!(**w, [c.input_u32(0) + 0x12F0, 0, PATH_NODES as u32], "case {}: memset arguments", c.index);
        } else {
            assert!(path.closed.iter().all(|&b| b == 0xAA), "case {}: closed flags changed without the exe's memset", c.index);
        }
        let exe_names: Vec<(u32, u32)> = calls.iter().filter(|(s, _)| *s == 0).map(|(_, w)| (w[2], w[3])).collect();
        let asked = world.asked.borrow();
        let port_names: Vec<(u32, u32)> = if world.any_path.is_some() { asked.iter().map(|&n| (n, PATH_TYPE)).collect() } else { Vec::new() };
        assert_eq!(exe_names, port_names, "case {}: the path asset requests", c.index);
    }
    assert!(busy >= 2 && stored >= 8 && search >= 15, "busy {busy} stored {stored} search {search}");
    assert!(replaced.iter().chain(&kept).all(|&n| n > 0), "start and goal replaced {replaced:?} kept {kept:?}");
}

/// A 16-slot index pool a case laid out (slot -> key table, -1 empty, and the page of 4-byte rows): its key -> value map.
fn index_pool(table: &[u8], page: &[u8]) -> std::collections::HashMap<u32, u32> {
    (0..16).filter(|&s| word(table, 4 * s) != u32::MAX).map(|s| (word(table, 4 * s), word(page, 4 * s))).collect()
}

/// `0x4FE750`: the link pass. Inputs: 0 the graph, 1 its edges (+0x10 + 0x14 i), 2 the counts (+0x13890, +0x13894), 3 its nodes,
/// 4 the node count, 5 the IntersectionToIntersection container, 6 its slot table, 7 its page array, 8 its page, 9 the two index
/// pools' headers, 10..12 the road index pool's table / page array / page, 13..15 the node index pool's, 16 the key counter's
/// pointer, 17 the key counter object, 18 the byte [0xCFB58A], 19..24 the transform pool; outputs: the edges, the counts, the
/// nodes, the node count, the pool headers, the two pools' tables and pages and the key counter object. The port's graph, the
/// two index maps and the next key are built from the inputs, `RoadGraph::links` runs, and every edge, node, count, both pools
/// (table, page, count, insert counter) and the counter are compared.
#[test]
fn fn_004fe750_links() {
    let v = load(include_str!("fn_vectors/004fe750.vec"), "0x004fe750");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut new_edges, mut new_nodes, mut found) = (0usize, 0usize, 0usize);
    for c in ok {
        assert!(v.marks(c.index).is_empty(), "case {} has an emulator mark", c.index);
        let i = &c.inputs;
        let u16_at = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
        let node_at = |b: &[u8], n: usize| RoadNode {
            key: word(b, 0x20 * n),
            pos: [float(b, 0x20 * n + 4), float(b, 0x20 * n + 8), float(b, 0x20 * n + 0xC)],
            edges: [0, 1, 2, 3].map(|e| word(b, 0x20 * n + 0x10 + 4 * e)),
        };
        let edge_at = |b: &[u8], n: usize| RoadEdge { key: word(b, 0x14 * n), ends: [word(b, 0x14 * n + 4), word(b, 0x14 * n + 8)], lengths: [word(b, 0x14 * n + 0xC), word(b, 0x14 * n + 0x10)] };
        let slots = (0..word(&i[5], 8).min(8) as usize)
            .filter(|&s| word(&i[6], 4 * s) != u32::MAX)
            .map(|s| (word(&i[6], 4 * s), vec![word(&i[8], 8 * s), word(&i[8], 8 * s + 4)]))
            .collect();
        let world = World { transforms: transform_pool(&i[21], &i[22], &i[23], &i[24]), link_slots: slots, ..World::default() };
        let (ecnt, ncount) = (word(&i[2], 0) as usize, u16_at(&i[4], 0) as usize);
        assert!(ecnt <= i[1].len() / 0x14 && ncount <= i[3].len() / 0x20, "case {}: {ecnt} edges, {ncount} nodes past the laid-out graph", c.index);
        let mut graph = RoadGraph { edges: (0..ecnt).map(|n| edge_at(&i[1], n)).collect(), nodes: (0..ncount).map(|n| node_at(&i[3], n)).collect(), ..RoadGraph::default() };
        let mut road_index = index_pool(&i[10], &i[12]);
        let mut node_index = index_pool(&i[13], &i[15]);
        let (roads_before, nodes_before) = (road_index.len(), node_index.len());
        let mut counter = word(&i[17], 0x10);
        graph.links(&world, &mut road_index, &mut node_index, &mut || {
            let k = counter;
            counter = counter.wrapping_add(1);
            k
        });
        let o = &c.outputs;
        assert_eq!(graph.edges.len() as u32, word(&o[1], 0), "case {}: edge count", c.index);
        assert_eq!(graph.searched_edges as u32, word(&o[1], 4), "case {}: searched edges", c.index);
        for (n, e) in graph.edges.iter().enumerate() {
            assert_eq!(*e, edge_at(&o[0], n), "case {}: edge {n}", c.index);
        }
        assert_eq!(graph.nodes.len(), u16_at(&o[3], 0) as usize, "case {}: node count", c.index);
        for (n, node) in graph.nodes.iter().enumerate() {
            let exe = node_at(&o[2], n);
            assert_eq!((node.key, node.pos.map(f32::to_bits), node.edges), (exe.key, exe.pos.map(f32::to_bits), exe.edges), "case {}: node {n}", c.index);
        }
        assert_eq!(road_index, index_pool(&o[5], &o[6]), "case {}: road index pool", c.index);
        assert_eq!(node_index, index_pool(&o[7], &o[8]), "case {}: node index pool", c.index);
        let (new_roads, new_node_keys) = (road_index.len() - roads_before, node_index.len() - nodes_before);
        assert_eq!(word(&o[4], 0x04), word(&i[9], 0x04) + new_roads as u32, "case {}: road pool count", c.index);
        assert_eq!(word(&o[4], 0x30), word(&i[9], 0x30) + new_roads as u32, "case {}: road pool inserts", c.index);
        assert_eq!(word(&o[4], 0x54), word(&i[9], 0x54) + new_node_keys as u32, "case {}: node pool count", c.index);
        assert_eq!(word(&o[4], 0x80), word(&i[9], 0x80) + new_node_keys as u32, "case {}: node pool inserts", c.index);
        assert_eq!(counter, word(&o[9], 0x10), "case {}: key counter", c.index);
        new_edges += new_roads;
        new_nodes += new_node_keys;
        found += graph.edges.iter().filter(|e| e.lengths[1] != u32::MAX).count();
    }
    assert!(new_edges > 20 && new_nodes > 10 && found > 20, "new edges {new_edges} new nodes {new_nodes} found {found}");
}
