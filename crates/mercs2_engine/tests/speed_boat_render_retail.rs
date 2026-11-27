//! The opening Speed Boat as the streamer draws it, against the capture
//! `20261103_new-game-first-mission-start`, whose boat (entity `0x000B378F`, template `0x80006A22`)
//! has the render object `0x1EBACB00` (class `0xBAB0F0`, model `0xB1EB099F`, 39 HIER nodes):
//!
//! * its node-enable table `+0x2A0` holds nodes 5–9 and 35–38 (the break pieces) off and the other
//!   30 on, and view 1 reads `view_state` `0x0001` (`+0x352 + 0x24·1`);
//! * [`activation_render_state`], the state the streamer installs on a spawned instance, is that
//!   table and that view state, read from the shipped model, and its gate drops every draw of the
//!   break pieces' nodes and keeps the hull.
//!
//! The capture's numbers are read with `mercs2_probe dump-object <capture> 0x000B378F`.
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use mercs2_engine::asset::AssetSource;
use mercs2_engine::game_world::{activation_render_state, load_model_by_hash};

const SPEED_BOAT_MODEL: u32 = 0xB1EB_099F;

/// The capture's `+0x2A0` table: the nodes that are off.
const CAPTURE_NODES_OFF: [usize; 9] = [5, 6, 7, 8, 9, 35, 36, 37, 38];
const CAPTURE_NODES: usize = 39;
/// The capture's view 1 `view_state`.
const CAPTURE_VIEW_STATE: u8 = 0x01;

fn assets() -> AssetSource {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn a_streamed_speed_boat_gates_its_break_pieces_as_the_capture_holds_them() {
    let mut assets = assets();
    // The model as the asset thread loads it (`read_asset` → `load_model_by_hash`).
    let (model, _, _) = load_model_by_hash(assets.base_mut(), SPEED_BOAT_MODEL).expect("the Speed Boat's model loads");
    let state = activation_render_state(model.machine.as_ref(), &model.hier)
        .unwrap_or_else(|e| panic!("{e}"))
        .expect("the Speed Boat's model has a state machine");
    assert_eq!(state.view_state, CAPTURE_VIEW_STATE);
    assert_eq!(state.node_enable.len(), CAPTURE_NODES);
    let off: Vec<usize> = (0..CAPTURE_NODES).filter(|&n| !state.node_enable[n]).collect();
    assert_eq!(off, CAPTURE_NODES_OFF);

    // The loaded draws the gate drops are exactly those on the break pieces' nodes, and they exist:
    // without the state every one of them would draw.
    let (mut dropped, mut kept) = (Vec::new(), Vec::new());
    for d in &model.draws {
        if state.segment_visible(d.lod_mask, d.node) {
            kept.push(d.node);
        } else {
            assert!(
                d.node >= 0 && CAPTURE_NODES_OFF.contains(&(d.node as usize)),
                "group {} (node {}, lod 0x{:02X}) is dropped",
                d.group_index,
                d.node,
                d.lod_mask
            );
            dropped.push(d.node);
        }
    }
    assert!(!dropped.is_empty(), "the loaded model carries no break-piece draw");
    assert!(kept.iter().all(|&n| n < 0 || !CAPTURE_NODES_OFF.contains(&(n as usize))), "a break piece draws: {kept:?}");
    // The intact hull, node 3 (`0x255EAB53`), draws.
    assert!(kept.contains(&3), "the hull does not draw: {kept:?}");
    assert_eq!(model.hier[3].hash, 0x255E_AB53);
}
