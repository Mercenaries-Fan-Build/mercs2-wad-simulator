//! The player's GPS: its update `0x6A14B0` (run each frame from the player update `0x6A1880`, `0x6A1994`, paused or
//! not), the road route it asks for (`0x6A5810`), the route's fill into the player's Minimap (`0x4FF1C0`) and the
//! route's lines sent to the player's PDA movie (`0x620B80`).
//!
//! The update's states on the player's `+0x398`: 1 asks for a route from the Minimap's focus to the target, 2 waits
//! for the path object to be ready and sends the route (`0x4FF150`), 3 waits 15 seconds and asks again.
//! `0x4FF150`'s slot `[0x245F478]` is never resolved in a capture; its body is the x360 twin `0x82260278`, whose
//! fill and send the .text at `0x685D0C..0x685DB7` also holds (INFERRED: no splice row names that copy).

use std::cell::RefCell;
use std::rc::Rc;

use mercs2_ai::road_graph::{Request, RoadPath, NO_NODE};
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

/// The owed sends, then each player's GPS update for the game's step: the frame's `dt`, 0 while the pause or the pda
/// state stops the world in a game that is not networked (`0x4F5530`; the original's `+0x3A4` holds at 15 through
/// the PDA, `p3_route_mem_sel.txt`).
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
    for player in players {
        step(host, player, dt, invoke)?;
    }
    Ok(())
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
    static GRAPH_NAMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !GRAPH_NAMED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        println!("[unported] 0x004FD9F0 the road graph [0xED5578] build at level load (0x4B9AD7; Road, RoadIntersection and dead-end rows, 0x4FE750, 0x4FE110): the port's graph is empty, so GPS route of {player:#x} is the target alone (owner: pda3)");
    }
    let graph = std::mem::take(&mut h.road_graph);
    let asked = h.player_mut().roster.by_guid_mut(player).map(|p| {
        let path = p.gps_path.get_or_insert_with(RoadPath::default);
        let asked = path.request(&graph, from, to, &|at| nearest_edge(&graph, at));
        if asked == Request::Search {
            path.ready = false;
        }
        (asked, path.start, path.goal)
    });
    h.road_graph = graph;
    if let Some((Request::Search, start, goal)) = asked {
        println!("[unported] 0x004FF900 GPS road search of {player:#x} from node {start} to node {goal} (slot [0x245DC80], x360 0x82260D88): the A* over the road graph; the path stays busy");
    }
}

/// `0x4FE660`: the searched edge nearest `at` by the road distance `0x4FED00`.
fn nearest_edge(graph: &mercs2_ai::road_graph::RoadGraph, at: [f32; 3]) -> Option<(usize, f32)> {
    if graph.searched_edges == 0 {
        return None;
    }
    println!("[unported] 0x004FED00 the road distance from {at:?} to each of {} road edges (the GPS's nearest edge 0x4FE660)", graph.searched_edges);
    None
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

/// `0x4FF1C0(player, minimap)` (x360 `0x82260330`): with a ready path no longer than the route left
/// (`0x620D80`, truncated, unsigned), the route is dropped and filled again from the path. With no start node, no
/// edge and no reached node the route is the target alone (`0x4FF5BA`).
fn route_fill(h: &mut GameScriptHost, player: u64, minimap: u64) {
    let Some(path) = h.player().roster.by_guid(player).and_then(|p| p.gps_path.clone()) else { return };
    if !path.ready {
        return;
    }
    let Some(m) = h.widgets().get_mut(minimap).and_then(|w| w.minimap.as_mut()) else { return };
    let left = (f64::from(m.route_length()).trunc() as i64) as u32;
    if path.length > left {
        return;
    }
    m.route_start.set(ROUTE_POINTS);
    if path.start == NO_NODE && path.edge_count == 0 && path.reached == NO_NODE {
        m.add_route_point(path.to[0], path.to[2]);
        return;
    }
    println!(
        "[unported] 0x004FF1C0 GPS route of {player:#x} along the road graph (start {}, reached {}, {} edges): the start test 0x6A55E0 and the road legs 0x4FEE70 / 0x4FE5C0; the route stays empty",
        path.start, path.reached, path.edge_count
    );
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
