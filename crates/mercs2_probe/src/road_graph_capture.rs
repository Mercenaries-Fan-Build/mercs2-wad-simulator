//! `road-graph-capture <capture> <out.tsv>`: the gate data of the road graph build `0x4FD9F0` from a v1.0 capture
//! (its own file: the capture side of `mercs2_ai::road_graph`'s gate). Writes the graph `[0xED5578]` as built, the
//! slots the build walks (`Road` `0x17BD8F8`, `RoadIntersection` `0x17BE9D8`, `IntersectionToIntersection`
//! `0x17BD948`) in slot order with their rows, the `LaneData` row (`0x17BD998`, own else the template's: SceneObject
//! `0x17C02D8` `+0x14`) of every key the build looks up, and each `Road` row's path length from `--wad`'s `path`
//! assets through the port's loader (`PathSpline::new`, `0x460F50`).

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use crate::dump::{Capture, Container, Mem};

const GRAPH_PTR: u32 = 0x00ED_5578;
const ROAD: u32 = 0x017B_D8F8;
const INTERSECTION: u32 = 0x017B_E9D8;
const LINKS: u32 = 0x017B_D948;
const LANES: u32 = 0x017B_D998;
const SCENE_OBJECT: u32 = 0x017C_02D8;

fn container(all: &[Container], va: u32) -> Result<Container, String> {
    all.iter().find(|c| c.va == va).cloned().ok_or_else(|| format!("no container at 0x{va:08X}"))
}

fn rows(mem: &Mem, c: &Container) -> Result<Vec<(u32, Vec<u32>)>, String> {
    let words = usize::from(c.stride) / 4;
    mem.records(c)?
        .iter()
        .map(|r| Ok((r.key, (0..words).map(|i| mem.u32(r.va + 4 * i as u32)).collect::<Result<Vec<_>, _>>()?)))
        .collect()
}

fn hex_words(w: &[u32]) -> String {
    w.iter().map(|v| format!("{v:08X}")).collect::<Vec<_>>().join("\t")
}

/// `with_assets` false leaves out the lanes and the path lengths (the same in every capture of one archive).
pub fn road_graph_capture(wadpath: &str, capture: &Path, out: &Path, with_assets: bool) -> Result<(), String> {
    let cap = Capture::open(capture)?;
    let mem = cap.mem()?;
    let all = mem.containers()?;
    let g = mem.u32(GRAPH_PTR)?;
    let (edges, searched, nodes) = (mem.u32(g + 0x13890)?, mem.u32(g + 0x13894)?, mem.u16(g + 0x1CE98)?);
    let mut t = String::new();
    writeln!(t, "# road-graph-capture {} (mercs2_probe): graph 0x{g:08X}", capture.display()).unwrap();
    writeln!(t, "counts\t{edges}\t{searched}\t{nodes}").unwrap();
    for i in 0..edges {
        let w: Vec<u32> = (0..5).map(|k| mem.u32(g + 0x10 + 0x14 * i + 4 * k)).collect::<Result<_, _>>()?;
        writeln!(t, "edge\t{i}\t{}", hex_words(&w)).unwrap();
    }
    for i in 0..u32::from(nodes) {
        let w: Vec<u32> = (0..8).map(|k| mem.u32(g + 0x13898 + 0x20 * i + 4 * k)).collect::<Result<_, _>>()?;
        writeln!(t, "node\t{i}\t{}", hex_words(&w)).unwrap();
    }
    let (road, inter, links) = (rows(&mem, &container(&all, ROAD)?)?, rows(&mem, &container(&all, INTERSECTION)?)?, rows(&mem, &container(&all, LINKS)?)?);
    // the road and junction walks pass only positive keys without bit 30 (`0x4FDA84`, `0x4FDCE2`); the link walk any but 0
    let live = |k: u32| (k as i32) > 0 && k & 0x4000_0000 == 0;
    let road: Vec<(u32, Vec<u32>)> = road.into_iter().filter(|(k, _)| live(*k)).collect();
    let inter: Vec<(u32, Vec<u32>)> = inter.into_iter().filter(|(k, _)| live(*k)).collect();
    for (name, set, n) in [("road", &road, 4usize), ("intersection", &inter, 4), ("links", &links, 2)] {
        for (key, w) in set {
            writeln!(t, "slot\t{name}\t{key:08X}\t{}", hex_words(&w[..n.min(w.len())])).unwrap();
        }
    }
    let lane_c = container(&all, LANES)?;
    for va in [ROAD, LANES] {
        writeln!(t, "flags\t{va:08X}\t{:08X}", mem.u32(va + 8)?).unwrap();
    }
    if !with_assets {
        return write_out(out, &t, edges, searched, nodes, road.len());
    }
    let lanes: HashMap<u32, Vec<u32>> = rows(&mem, &lane_c)?.into_iter().collect();
    let so = container(&all, SCENE_OBJECT)?;
    let templates: HashMap<u32, u32> = mem.records(&so)?.iter().map(|r| Ok((r.key, mem.u32(r.va + 0x14)?))).collect::<Result<_, String>>()?;
    let mut wanted: Vec<u32> = road.iter().map(|(k, _)| *k).collect();
    for (_, w) in &inter {
        wanted.extend(w.iter().take(4));
    }
    let mut seen = HashSet::new();
    for k in wanted {
        if !seen.insert(k) {
            continue;
        }
        let row = lanes.get(&k).or_else(|| templates.get(&k).filter(|&&t| t != 0).and_then(|t| lanes.get(t)));
        if let Some(row) = row {
            let types: Vec<u32> = [0, 4, 8, 12].iter().map(|&i| row.get(i).copied().unwrap_or(0)).collect();
            writeln!(t, "lanes\t{k:08X}\t{}", hex_words(&types)).unwrap();
        }
    }
    let names: HashSet<u32> = road.iter().filter_map(|(_, w)| w.first().copied()).filter(|&n| n != 0).collect();
    let mut wad = mercs2_engine::wad::open(wadpath)?;
    let mut paths: Vec<(u32, f32)> = Vec::new();
    for (name, c) in mercs2_engine::wad::extract_containers_typed(&mut wad, &names, mercs2_formats::types::TYPE_HASH_PATH)? {
        let body = mercs2_formats::ucfx::extract_chunk_body(&c, b"data").ok_or_else(|| format!("path 0x{name:08X}: no data chunk"))?;
        let points = mercs2_formats::path::points(&body).map_err(|e| format!("path 0x{name:08X}: {e}"))?;
        paths.push((name, mercs2_engine::population::PathSpline::new(points).length));
    }
    paths.sort_by_key(|p| p.0);
    for (name, length) in paths {
        writeln!(t, "path\t{name:08X}\t{:08X}", length.to_bits()).unwrap();
    }
    write_out(out, &t, edges, searched, nodes, road.len())
}

fn write_out(out: &Path, t: &str, edges: u32, searched: u32, nodes: u16, roads: usize) -> Result<(), String> {
    std::fs::write(out, t).map_err(|e| format!("{}: {e}", out.display()))?;
    println!("road-graph-capture: {edges} edges ({searched} searched), {nodes} nodes, {roads} live road slots -> {}", out.display());
    Ok(())
}
