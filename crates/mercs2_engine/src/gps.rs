//! The player's GPS: its update `0x6A14B0` (run each frame from the player update `0x6A1880`, `0x6A1994`, paused or
//! not), the road route it asks for (`0x6A5810`), the route's fill into the player's Minimap (`0x4FF1C0`) and the
//! route's lines sent to the player's PDA movie (`0x620B80`).
//!
//! The update's states on the player's `+0x398`: 1 asks for a route from the Minimap's focus to the target, 2 waits
//! for the path object to be ready and sends the route (`0x4FF150`), 3 waits 15 seconds and asks again.
//! `0x4FF150`'s slot `[0x245F478]` holds `0x685CF0` in the `gps_route_vz` capture: the fill and send at
//! `0x685D0C..0x685DB7` (x360 `0x82260278`).
//! Before the GPS update in the frame (`0x4C9861` before `0x4C9900`), the other player update `0x6A0770` runs the
//! path object's search (`0x4FF970`, `0x6A0C00`).

use std::cell::RefCell;
use std::rc::Rc;

use mercs2_ai::road_graph::{GraphSource, Request, RoadGraph, RoadPath, RoutePoint, NO_EDGE, NO_NODE};
use mercs2_gfx::avm::Value;
use mercs2_ui::ROUTE_POINTS;

use crate::script_host::GameScriptHost;

type Host = Rc<RefCell<GameScriptHost>>;

/// `[0xBEAD10]`, `[0xB9B724]`: what the lines add to each point's x and z (`0x620BC7`), as the Minimap's update adds
/// to its focus.
const LINE_OFFSET: [f32; 2] = [35.0, 40.0];
/// `[0xB977CC]`: the wait before the GPS asks for its route again (`0x6A15E5`).
const ASK_AGAIN: f32 = 15.0;

/// What the engine owes a player's movie, served by the Flash stage in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Send {
    /// `0x4FF150` for the player: the route into its Minimap and the lines to its PDA (`SetPlayerPDAWidget`, `0x5BA623`).
    Route { player: u64 },
    /// `ClearGPS` to a PDA movie (`0x6A0FE9` → `0x4FF5E0`).
    Clear { widget: u64 },
}

/// A call into the movie of a Flash widget; a widget with no movie takes none (`0x620C38`: `[+0x1E0]` is 0).
pub type Invoke<'a> = dyn FnMut(u64, &str, &[Value]) -> Result<(), String> + 'a;

/// The road graph and what it reads, for one pass: the graph is moved out of the host while the pass runs.
fn with_graph<R>(h: &mut GameScriptHost, f: impl FnOnce(&mut GameScriptHost, &RoadGraph, &dyn GraphSource) -> R) -> R {
    let graph = std::mem::take(&mut h.road_graph);
    let stream = h.stream();
    let r = match &stream {
        Some(s) => {
            let s = s.borrow();
            let view = s.road_graph_view();
            f(h, &graph, &view)
        }
        None => f(h, &graph, &NoWorld),
    };
    h.road_graph = graph;
    r
}

/// The reads of a host with no streaming world: no slot, row, path or transform.
struct NoWorld;

impl GraphSource for NoWorld {
    fn slots(&self, _: mercs2_ai::road_graph::GraphContainer) -> Vec<(u32, &[u32])> {
        Vec::new()
    }
    fn lanes(&self, _: u32) -> Option<&[u32]> {
        None
    }
    fn road_path_name(&self, _: u32) -> Option<u32> {
        None
    }
    fn path(&self, _: u32) -> Option<mercs2_ai::road_graph::PathView<'_>> {
        None
    }
    fn transform(&self, _: u32) -> Option<([f32; 3], [f32; 4])> {
        None
    }
}

/// `0x4FD9F0` from `0x4B9AD7`, the end of the `WaitForStreaming` enter `0x4B99A0`: the graph `[0xED5578]` built from
/// the streaming world's road containers, its link edges keyed from the runtime counter `[0xD8A42C]`.
pub fn build_graph(host: &Host) {
    let mut h = host.borrow_mut();
    let Some(stream) = h.stream() else {
        println!("[unported] 0x004FD9F0 road graph build: no streaming world is attached; the graph stays empty");
        return;
    };
    let guids = h.guids();
    let graph = {
        let s = stream.borrow();
        let view = s.road_graph_view();
        RoadGraph::build(&view, &mut || guids.borrow_mut().mint_runtime())
    };
    println!("[roads] road graph 0x4FD9F0: {} edges ({} searched), {} nodes", graph.edges.len(), graph.searched_edges, graph.nodes.len());
    // Diagnostic: the graph in `mercs2_probe road-graph-capture`'s rows, to set beside a capture's.
    if let Some(out) = std::env::var_os("MERCS2_ROAD_GRAPH_OUT") {
        let mut t = format!("counts\t{}\t{}\t{}\n", graph.edges.len(), graph.searched_edges, graph.nodes.len());
        for (i, e) in graph.edges.iter().enumerate() {
            t += &format!("edge\t{i}\t{:08X}\t{:08X}\t{:08X}\t{:08X}\t{:08X}\n", e.key, e.ends[0], e.ends[1], e.lengths[0], e.lengths[1]);
        }
        for (i, n) in graph.nodes.iter().enumerate() {
            let [x, y, z] = n.pos.map(f32::to_bits);
            let [a, b, c, d] = n.edges;
            t += &format!("node\t{i}\t{:08X}\t{x:08X}\t{y:08X}\t{z:08X}\t{a:08X}\t{b:08X}\t{c:08X}\t{d:08X}\n", n.key);
        }
        if let Err(e) = std::fs::write(&out, t) {
            println!("[roads] MERCS2_ROAD_GRAPH_OUT {}: {e}", std::path::Path::new(&out).display());
        }
    }
    h.road_graph = graph;
}

/// The owed sends, then for each player the path object's search (`0x4FF970`) and the GPS update for the game's step:
/// the frame's `dt`, 0 while the pause or the pda state stops the world in a game that is not networked (`0x4F5530`;
/// the original's `+0x3A4` holds at 15 through the PDA, `p3_route_mem_sel.txt`).
pub fn update(host: &Host, dt: f32, invoke: &mut Invoke) -> Result<(), String> {
    let dt = {
        let h = host.borrow();
        if h.paused() && !h.net().borrow().multiplayer { 0.0 } else { dt }
    };
    let sends = std::mem::take(&mut host.borrow_mut().gps_sends);
    for send in sends {
        match send {
            Send::Route { player } => route_send(host, player, invoke)?,
            Send::Clear { widget } => invoke(widget, "ClearGPS", &[])?,
        }
    }
    let players = host.borrow().player().roster.all_players();
    for &player in &players {
        search(&mut host.borrow_mut(), player);
    }
    for player in players {
        step(host, player, dt, invoke)?;
    }
    Ok(())
}

/// `0x6A0770`'s `0x6A0BF6..0x6A0C00`: a player with a path object runs its search (`0x4FF970`).
fn search(h: &mut GameScriptHost, player: u64) {
    let Some(mut path) = h.player_mut().roster.by_guid_mut(player).and_then(|p| p.gps_path.take()) else { return };
    with_graph(h, |_, graph, src| {
        path.step(graph, src);
    });
    if let Some(p) = h.player_mut().roster.by_guid_mut(player) {
        p.gps_path = Some(path);
    }
}

/// `0x6A14B0(player, dt)`.
fn step(host: &Host, player: u64, dt: f32, invoke: &mut Invoke) -> Result<(), String> {
    let Some((state, target, minimap, ready)) = host.borrow().player().roster.by_guid(player).map(|p| (p.gps_slot, p.gps_target, p.minimap_widget, p.gps_path.as_ref().map(|r| r.ready))) else {
        return Ok(());
    };
    match state {
        1 => {
            let mut h = host.borrow_mut();
            // `0x6A14D0..0x6A1539`: the Minimap's focus, its route dropped while the wait (`+0x3A4`) is exactly 0.
            let focus = match h.widgets().get_mut(minimap).and_then(|w| w.minimap.as_mut()) {
                Some(m) => {
                    if target[2] == 0.0 {
                        m.route_start.set(ROUTE_POINTS);
                    }
                    m.focus
                }
                None => [0.0; 3],
            };
            // `0x423DC0`: the player record by its id, which the roster always holds here.
            request(&mut h, player, focus, [target[0], 0.0, target[1]]);
            set_state(&mut h, player, 2, None);
        }
        2 => {
            if ready == Some(true) {
                route_send(host, player, invoke)?;
                set_state(&mut host.borrow_mut(), player, 3, Some(ASK_AGAIN));
            }
        }
        3 => {
            let wait = target[2] - dt;
            set_state(&mut host.borrow_mut(), player, if 0.0 > wait { 1 } else { 3 }, Some(wait));
        }
        _ => {}
    }
    Ok(())
}

fn set_state(h: &mut GameScriptHost, player: u64, state: u64, wait: Option<f32>) {
    if let Some(p) = h.player_mut().roster.by_guid_mut(player) {
        p.gps_slot = state;
        if let Some(w) = wait {
            p.gps_target[2] = w;
        }
    }
}

/// `0x6A5810(from, to, player)`: an end at the origin `[0x11766F0]` is replaced, the start by the player's character's
/// place (`0x665AF0`); the path object is made at the first request (`0x4FF620`), then asked (`0x4FF6A0`).
fn request(h: &mut GameScriptHost, player: u64, from: [f32; 3], to: [f32; 3]) {
    let mut from = from;
    if from == [0.0; 3] {
        if let Some(at) = h.minimap_owner_position(player) {
            from = at;
        }
    }
    if to == [0.0; 3] {
        println!("[unported] 0x0042EE10 GPS request of {player:#x} to the origin: the end replaced by the player's view point (x360 0x8243E880: player +4, +0x38); the origin kept");
    }
    let Some(mut path) = h.player_mut().roster.by_guid_mut(player).map(|p| p.gps_path.take().unwrap_or_default()) else { return };
    let asked = with_graph(h, |_, graph, src| path.request(graph, src, from, to));
    if asked == Request::Busy {
        println!("[gps] request of {player:#x}: the path object is busy (0x4FF6B4)");
    }
    if let Some(p) = h.player_mut().roster.by_guid_mut(player) {
        p.gps_path = Some(path);
    }
}

/// `0x4FF150` (x360 `0x82260278`): the player's Minimap (`+0x394`, a Minimap widget) takes the route, then the
/// player's PDA (`+0x390`, a Flash widget) its lines.
fn route_send(host: &Host, player: u64, invoke: &mut Invoke) -> Result<(), String> {
    let Some((minimap, pda)) = host.borrow().player().roster.by_guid(player).map(|p| (p.minimap_widget, p.pda_widget)) else {
        return Ok(());
    };
    {
        let mut h = host.borrow_mut();
        if h.widgets().get(minimap).and_then(|w| w.minimap.as_ref()).is_none() {
            return Ok(());
        }
        route_fill(&mut h, player, minimap);
    }
    let lines = {
        let mut h = host.borrow_mut();
        let is_flash = h.widgets().get(pda).is_some_and(|w| w.flash.is_some());
        let m = h.widgets().get(minimap).and_then(|w| w.minimap.as_ref()).ok_or("the GPS's Minimap vanished")?;
        is_flash.then(|| gps_lines(m))
    };
    if let Some(lines) = lines {
        invoke(pda, "ClearGPS", &[])?;
        for args in lines {
            invoke(pda, "AddGPSLine", &args)?;
        }
    }
    Ok(())
}

/// `0x6A55E0` (`edi` = player; point; slot `[0x245A264]`, body `0x248DA20` in the `gps_route_vz` capture): true when
/// the player has regions (`+0x260`, count `+0x2E8`) and none of them, resident (state 2 or 4), holds the point
/// (`0x45EBB0`); false with none.
fn start_outside(h: &GameScriptHost, player: u64, at: [f32; 3]) -> bool {
    let w = h.player();
    let Some(slot) = w.roster.by_guid(player).map(|p| usize::from(p.slot)) else { return false };
    let Some(b) = w.boundaries.get(slot) else { return false };
    if b.is_empty() {
        return false;
    }
    println!("[unported] 0x0045EBB0 GPS start test of {player:#x}: the region test of the player's {} regions (+0x260) is answered by mercs2_player's boundary circles (owner: player boundaries)", b.len());
    !b.any_holds(at)
}

/// A node's place for a leg; a node past the graph is read past its array in retail (undefined), 0 here.
fn node_at(graph: &RoadGraph, node: u32) -> [f32; 3] {
    graph.node_pos(node as u16).filter(|_| node <= 0xFFFF).unwrap_or_else(|| {
        println!("[unported] 0x004FF4D1 GPS route leg: node {node:#x} past the graph's {} nodes (retail reads past its array); 0 used", graph.nodes.len());
        [0.0; 3]
    })
}

/// `0x4FF1C0(player, minimap)` (`esi` = graph): with a ready path no longer than the route left (`0x620D80`,
/// truncated, unsigned), the route is dropped and filled again with the road legs of the path (`0x4FEE70`).
fn route_fill(h: &mut GameScriptHost, player: u64, minimap: u64) {
    let Some(path) = h.player().roster.by_guid(player).and_then(|p| p.gps_path.clone()) else { return };
    if !path.ready {
        return;
    }
    let left = match h.widgets().get(minimap).and_then(|w| w.minimap.as_ref()) {
        Some(m) => (f64::from(m.route_length()).trunc() as i64) as u32,
        None => return,
    };
    if path.length > left {
        return;
    }
    let outside = path.start != NO_NODE && with_graph(h, |h, graph, _| start_outside(h, player, node_at(graph, u32::from(path.start))));
    let points = if outside { vec![[path.to[0], path.to[2]]] } else { with_graph(h, |_, graph, src| route_points(&path, graph, src)) };
    println!("[gps] route of {player:#x}: {} edges, length {}, points {points:?}", path.edge_count, path.length);
    if let Some(m) = h.widgets().get_mut(minimap).and_then(|w| w.minimap.as_mut()) {
        m.route_start.set(ROUTE_POINTS);
        for [x, z] in points {
            m.add_route_point(x, z);
        }
    }
}

/// `0x4FF2E8..0x4FF5BA`: the legs of a ready path, from the goal's end to the start's, in `0x620AE0`'s order.
fn route_points(path: &RoadPath, graph: &RoadGraph, src: &dyn GraphSource) -> Vec<RoutePoint> {
    let mut out = Vec::new();
    let n = path.edge_count as usize;
    let target_alone = vec![[path.to[0], path.to[2]]];
    if n == 0 && path.reached == NO_NODE {
        return target_alone;
    }
    let edge = |i: u32| graph.edges.get(i as usize).copied();
    let first = if n > 0 { path.edges[0] } else { graph.nearest_node_edge(src, path.start, path.from) };
    let second = graph.nearest_node_edge(src, path.reached, path.to);
    let mut from_index = 1;
    let mut bx = match (n > 0).then(|| edge(path.edges[0])).flatten() {
        Some(e) => (if e.ends[0] == u32::from(path.goal) { e.ends[1] } else { e.ends[0] }) & 0xFFFF,
        None => u32::from(path.goal),
    };
    let leg = |key: u32, a: [f32; 3], b: [f32; 3], out: &mut Vec<RoutePoint>| {
        RoadGraph::road_leg(src, key, a, b, out);
    };
    let mut skip_loop = false;
    if second != NO_EDGE {
        let key = edge(second).map_or(0, |e| e.key);
        if first == second {
            if n == 0 {
                leg(key, path.to, path.from, &mut out);
                skip_loop = true;
            } else {
                leg(key, path.to, node_at(graph, bx), &mut out);
            }
        } else {
            bx = u32::from(path.reached);
            leg(key, path.to, node_at(graph, bx), &mut out);
            from_index = 0;
        }
    }
    if !skip_loop && n > 0 {
        for &e in &path.edges[from_index.min(n - 1)..n - 1] {
            let Some(e) = edge(e) else { continue };
            let next = (if e.ends[0] == bx { e.ends[1] } else { e.ends[0] }) & 0xFFFF;
            leg(e.key, node_at(graph, bx), node_at(graph, next), &mut out);
            bx = next;
        }
    }
    let third = graph.nearest_node_edge(src, path.start, path.from);
    if third == NO_EDGE || third == second {
        return out;
    }
    let Some(t) = edge(third) else { return out };
    if n == 0 {
        leg(t.key, path.to, path.from, &mut out);
        return out;
    }
    let last = path.edges[n - 1];
    let Some(l) = edge(last) else { return out };
    let shared = |o: &mercs2_ai::road_graph::RoadEdge| {
        if t.ends[0] == o.ends[0] || t.ends[0] == o.ends[1] {
            Some(t.ends[0])
        } else if t.ends[1] == o.ends[0] || t.ends[1] == o.ends[1] {
            Some(t.ends[1])
        } else {
            None
        }
    };
    let Some(di) = shared(&l) else { return out };
    if di & 0xFFFF == 0xFFFF {
        return out;
    }
    let di = if last != third {
        leg(l.key, node_at(graph, bx), node_at(graph, di), &mut out);
        di
    } else {
        let other = if n > 1 { edge(path.edges[n - 2]) } else { edge(second) };
        other.and_then(|o| shared(&o)).unwrap_or(0xFFFF)
    };
    leg(t.key, node_at(graph, di & 0xFFFF), path.from, &mut out);
    out
}

/// `0x620B80(pda, minimap)`'s `AddGPSLine` calls after its `ClearGPS`: a line per leg of the route, the first flagged,
/// each end offset by [`LINE_OFFSET`]; a route of one point gives one line from that point, not offset, to the
/// offset focus (`0x620CE1`).
pub fn gps_lines(m: &mercs2_ui::MinimapData) -> Vec<Vec<Value>> {
    let start = m.route_start.get();
    let n = |v: f32| Value::Number(f64::from(v));
    let mut out = Vec::new();
    for i in start..0xFF {
        let ([x0, z0], [x1, z1]) = (m.route[i], m.route[i + 1]);
        out.push(vec![Value::Bool(i == start), n(x0 + LINE_OFFSET[0]), n(z0 + LINE_OFFSET[1]), n(x1 + LINE_OFFSET[0]), n(z1 + LINE_OFFSET[1])]);
    }
    if start == 0xFF {
        let [x, z] = m.route[0xFF];
        out.push(vec![Value::Bool(true), n(x), n(z), n(m.focus[0] + LINE_OFFSET[0]), n(m.focus[2] + LINE_OFFSET[1])]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_route_of_one_point_sends_one_line_to_the_offset_focus() {
        let mut m = mercs2_ui::MinimapData::default();
        assert!(gps_lines(&m).is_empty(), "no route, no line");
        m.focus = [200.0, 0.0, 197.8375];
        m.add_route_point(-2823.0, -1380.0);
        assert_eq!(m.route_start.get(), 0xFF);
        let flat = |line: &[Value]| -> Vec<f64> {
            line.iter()
                .map(|v| match v {
                    Value::Bool(b) => f64::from(u8::from(*b)),
                    Value::Number(n) => *n,
                    _ => f64::NAN,
                })
                .collect()
        };
        let lines = gps_lines(&m);
        assert_eq!(lines.len(), 1);
        assert_eq!(flat(&lines[0]), vec![1.0, -2823.0, -1380.0, 235.0, f64::from(197.8375f32 + 40.0)]);
        m.add_route_point(0.0, 0.0);
        let lines = gps_lines(&m);
        assert_eq!(lines.len(), 1, "two points, one leg");
        assert_eq!(flat(&lines[0]), vec![1.0, 35.0, 40.0, -2788.0, -1340.0]);
    }
}
