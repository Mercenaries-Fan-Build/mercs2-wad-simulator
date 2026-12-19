//! Gate R1: the road graph build `0x4FD9F0` (with `0x4FE750`, `0x4FEA80`, `0x4FE6F0`, `0x4FE110`) against the graph
//! `[0xED5578]` three v1.0 captures hold, byte for byte. The inputs are each capture's own: the slots of `Road`,
//! `RoadIntersection` and `IntersectionToIntersection` in slot order with their rows, the `LaneData` lane types of
//! every key looked up (own row, else the template's), the first link edge's key as the runtime counter; each path's
//! length is the port's loader's (`PathSpline::new` over `vz.wad`'s asset) and each key's place the node's own.
//! Data: `mercs2_probe road-graph-capture <capture> <out.tsv>` (`gate_data/road_graph_*.tsv`).

use std::collections::HashMap;

use mercs2_ai::road_graph::{GraphContainer, GraphSource, PathView, RoadGraph};

struct Capture {
    counts: (usize, usize, usize),
    edges: Vec<[u32; 5]>,
    nodes: Vec<[u32; 8]>,
    slots: HashMap<GraphContainer, Vec<(u32, Vec<u32>)>>,
    lanes: HashMap<u32, Vec<u32>>,
    paths: HashMap<u32, f32>,
    places: HashMap<u32, [f32; 3]>,
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn load(name: &str) -> Capture {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data").join(name);
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    let mut c = Capture { counts: (0, 0, 0), edges: Vec::new(), nodes: Vec::new(), slots: HashMap::new(), lanes: HashMap::new(), paths: HashMap::new(), places: HashMap::new() };
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
        let f: Vec<&str> = line.split('\t').collect();
        match f[0] {
            "counts" => c.counts = (f[1].parse().unwrap(), f[2].parse().unwrap(), f[3].parse().unwrap()),
            "edge" => c.edges.push(std::array::from_fn(|i| hex(f[2 + i]))),
            "node" => c.nodes.push(std::array::from_fn(|i| hex(f[2 + i]))),
            "slot" => {
                let which = match f[1] {
                    "road" => GraphContainer::Road,
                    "intersection" => GraphContainer::Intersection,
                    "links" => GraphContainer::IntersectionToIntersection,
                    other => panic!("slot class {other:?}"),
                };
                let row: Vec<u32> = f[3..].iter().map(|w| hex(w)).collect();
                // the road rows carry words 0..3 (the path's name, then the two end keys at 2 and 3)
                c.slots.entry(which).or_default().push((hex(f[2]), row));
            }
            "lanes" => {
                // the four lane types, at words 0, 4, 8 and 12 of the row
                let mut row = vec![0u32; 16];
                for (i, w) in f[2..6].iter().enumerate() {
                    row[4 * i] = hex(w);
                }
                c.lanes.insert(hex(f[1]), row);
            }
            "path" => {
                c.paths.insert(hex(f[1]), f32::from_bits(hex(f[2])));
            }
            "flags" => assert_eq!(hex(f[2]) & 8, 0, "{line}: the build's slow path (own row, else the template's) needs flags bit 3 clear"),
            other => panic!("row kind {other:?}"),
        }
    }
    for n in &c.nodes {
        c.places.insert(n[0], [f32::from_bits(n[1]), f32::from_bits(n[2]), f32::from_bits(n[3])]);
    }
    c
}

impl GraphSource for Capture {
    fn slots(&self, c: GraphContainer) -> Vec<(u32, &[u32])> {
        self.slots.get(&c).map_or(Vec::new(), |v| v.iter().map(|(k, r)| (*k, r.as_slice())).collect())
    }
    fn lanes(&self, key: u32) -> Option<&[u32]> {
        self.lanes.get(&key).map(|r| r.as_slice())
    }
    fn road_path_name(&self, _: u32) -> Option<u32> {
        None
    }
    fn path(&self, name: u32) -> Option<PathView<'_>> {
        self.paths.get(&name).map(|&length| PathView { length, state: 2, points: &[] })
    }
    fn transform(&self, key: u32) -> Option<([f32; 3], [f32; 4])> {
        self.places.get(&key).map(|&p| (p, [0.0, 0.0, 0.0, 1.0]))
    }
}

/// `assets`: the capture whose lanes and path lengths this one shares (`road-graph-capture --no-assets`).
fn gate(name: &str, assets: Option<&str>) {
    let mut c = load(name);
    if let Some(a) = assets {
        let a = load(a);
        c.lanes.extend(a.lanes);
        c.paths.extend(a.paths);
    }
    // the runtime counter: the first link edge's key (the edges past the searched ones)
    let mut next = c.edges.get(c.counts.1).map_or(0, |e| e[0]);
    let g = RoadGraph::build(&c, &mut || {
        next += 1;
        next - 1
    });
    assert_eq!((g.edges.len(), g.searched_edges, g.nodes.len()), c.counts, "{name}: counts");
    let mut bad = Vec::new();
    for (i, (e, want)) in g.edges.iter().zip(&c.edges).enumerate() {
        let got = [e.key, e.ends[0], e.ends[1], e.lengths[0], e.lengths[1]];
        if got != *want {
            bad.push(format!("edge {i}: got {got:08X?} want {want:08X?}"));
        }
    }
    for (i, (n, want)) in g.nodes.iter().zip(&c.nodes).enumerate() {
        let got = [n.key, n.pos[0].to_bits(), n.pos[1].to_bits(), n.pos[2].to_bits(), n.edges[0], n.edges[1], n.edges[2], n.edges[3]];
        if got != *want {
            bad.push(format!("node {i}: got {got:08X?} want {want:08X?}"));
        }
    }
    assert!(bad.is_empty(), "{name}: {} records differ:\n{}", bad.len(), bad.join("\n"));
}

/// The new-game capture: a fresh load's slot order.
#[test]
fn the_new_game_capture_graph() {
    gate("road_graph_NG.tsv", None);
}

/// The search on the new-game graph against the path object of the `gps_route_vz` capture (a fresh new game, so the
/// new-game numbering; `0x29C014A0`): from node 1 to node 0x407 it is ready with one edge, 31, of length 468.
#[test]
fn the_search_finds_the_captured_route() {
    let c = load("road_graph_NG.tsv");
    let mut next = c.edges.get(c.counts.1).map_or(0, |e| e[0]);
    let g = RoadGraph::build(&c, &mut || {
        next += 1;
        next - 1
    });
    let mut p = mercs2_ai::road_graph::RoadPath { from: [64.33259, -35.69592, 203.9726], to: [-235.0, 0.0, 124.0], ..Default::default() };
    p.start_search(&g, 1, 0x407);
    assert!(p.step(&g, &c));
    assert_eq!((p.start, p.goal, p.reached, p.edge_count, p.length, p.edges.clone()), (1, 0x407, 0x407, 1, 468, vec![31]));
}

/// The jacket capture: a reload in the same process, whose slots (and so edges and nodes) are in another order.
/// (The mid-mission capture is not a gate: 22 of its `Road` rows name runtime keys at words 2 and 3, rewritten in play
/// after the build, where the new-game and jacket captures hold the junctions' keys.)
#[test]
fn the_jacket_capture_graph() {
    gate("road_graph_JK.tsv", Some("road_graph_NG.tsv"));
}
