//! Gate G1 of the AI runtime spec: the route an agent follows on an authored path is the path asset's
//! points through the path entity's transform (`FUN_0057D280` → `FUN_0057C850`), as
//! `mercs2_ai::nav::append_path` builds it.
//!
//! The expected nodes are the live route chains (agent `+0x2C4`) of the three agents that follow an
//! authored path in the mid-mission capture `20261021_chris-jacobs-mid-mission` (agent array element
//! + 0xC58; `ai_path_route/mid_mission_routes.tsv`, read with the spec's `gen/route_table.py`). Each
//! must appear, bit for bit (position and clearance), as a run of the looped route built from exactly
//! one `Path` entity of the layers around them, the one [`AGENT_PATHS`] names.
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use mercs2_engine::ai::nav::{append_path, clearance, EntityTransform, Route};
use mercs2_engine::asset::AssetSource;
use mercs2_formats::placement::{component_words, placed_entities};
use mercs2_formats::types::{TYPE_HASH_LAYER, TYPE_HASH_PATH};
use mercs2_core::glam::Vec3;

/// Every layer that places an entity within 120 m of the agents (`mercs2_probe layer --near 2450 1490
/// 120`), the `PTH_HQ_*` paths' layer 0x100667D6 among them.
const LAYERS: [u32; 35] = [
    0x39ED21E6, 0x535C3517, 0xA067F745, 0x01151A98, 0x100667D6, 0x6AEE9036, 0x50B3FC92, 0xD51825F2, 0xC9DC992F,
    0x77401A24, 0xE1391486, 0xFC9D293D, 0x677F9F99, 0x1FE868D5, 0x914281A9, 0x10F2FC8F, 0xB665DB50, 0xB5198B8B,
    0x8708017F, 0x6BFA8B6B, 0x6575142B, 0x47A51E70, 0x42F51DF4, 0xF30DB51F, 0xD2BB84FD, 0xC155EFB8, 0xA0637A17,
    0x98BBF6D8, 0x9694F937, 0x8CCDFCE5, 0x74592BF9, 0x6D53BF54, 0x68B89F88, 0x39B7C394, 0x084ABF1C,
];

/// Each agent's Path entity: `basearound01_path01` (0x000FF5C2) and `basearound01_path02` (0x000FF5C5),
/// template `PathSpawner_OCHQ_Depot_PedList`, layer 0xFC9D293D: of all the Path entities of [`LAYERS`],
/// the only ones whose routes hold the agents' nodes, bit for bit.
const AGENT_PATHS: [(u32, u32); 3] = [(0x2916_87E8, 0x000F_F5C2), (0x296C_CCD8, 0x000F_F5C5), (0x29AA_D2E8, 0x000F_F5C5)];

struct Expected {
    agent: u32,
    pos: [u32; 3],
    clearance: u32,
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s}: {e}"))
}

fn expected() -> Vec<Expected> {
    include_str!("ai_path_route/mid_mission_routes.tsv")
        .lines()
        .skip(1)
        .map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            Expected { agent: hex(c[0]), pos: [hex(c[3]), hex(c[4]), hex(c[5])], clearance: hex(c[6]) }
        })
        .collect()
}

fn bits(v: Vec3) -> [u32; 3] {
    [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()]
}

/// Every route a patrol can lay down from one path: the path forward and backward, laid end to end
/// three times either way round (a loop) and forward-backward-forward (a bounce).
fn candidate_routes(points: &[[f32; 3]], at: &EntityTransform, clr: f32) -> Vec<(&'static str, Route)> {
    let walk = |route: &mut Route, s: i32, e: i32| append_path(route, points, at, clr, s, e).unwrap_or_else(|e| panic!("{e}"));
    let mut fwd = Route::new();
    let mut rev = Route::new();
    let mut bounce = Route::new();
    for _ in 0..3 {
        walk(&mut fwd, 0, -1);
        walk(&mut rev, -1, 0);
    }
    walk(&mut bounce, 0, -1);
    walk(&mut bounce, -1, 0);
    walk(&mut bounce, 0, -1);
    vec![("loop forward", fwd), ("loop backward", rev), ("bounce", bounce)]
}

#[test]
fn authored_path_routes_match_the_live_agents() {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    // Every Path entity of those layers: (layer, entity key, path asset, entity transform).
    let mut paths = Vec::new();
    for layer in LAYERS {
        let block = assets
            .ecs_container(TYPE_HASH_LAYER, layer)
            .unwrap_or_else(|e| panic!("{e}"))
            .unwrap_or_else(|| panic!("layer 0x{layer:08X} is not in the WAD"));
        let entities = placed_entities(&block).unwrap_or_else(|e| panic!("layer 0x{layer:08X}: {e}"));
        for (key, asset) in component_words(&block, "Path").unwrap_or_else(|e| panic!("layer 0x{layer:08X}: {e}")) {
            let e = entities.iter().find(|e| e.key == key).unwrap_or_else(|| panic!("Path entity 0x{key:08X} has no Transform"));
            paths.push((layer, key, asset, EntityTransform { pos: Vec3::from(e.pos), quat: e.quat }));
        }
    }
    assert!(!paths.is_empty(), "the layers place Path entities");

    let want = expected();
    let mut agents: Vec<u32> = want.iter().map(|e| e.agent).collect();
    agents.dedup();
    assert_eq!(agents.len(), 3, "three authored-path agents in the table");

    for agent in agents {
        let nodes: Vec<&Expected> = want.iter().filter(|e| e.agent == agent).collect();
        let clr = f32::from_bits(nodes[0].clearance);
        assert_eq!(clr, clearance(-0.25, 0.25), "agent 0x{agent:08X}: the human clearance");
        let mut found = Vec::new();
        // The closest run of every candidate (largest component error of its best window), so a failure
        // says how far the nearest route is.
        let mut closest: Option<(f32, u32, &str, usize)> = None;
        for &(_layer, key, asset, at) in &paths {
            let c = assets.resolve(TYPE_HASH_PATH, asset).unwrap_or_else(|e| panic!("path asset 0x{asset:08X} of 0x{key:08X}: {e}")).unwrap_or_else(|| panic!("path asset 0x{asset:08X} of 0x{key:08X}"));
            let body = mercs2_formats::ucfx::extract_chunk_body(&c, b"data").unwrap_or_else(|| panic!("0x{asset:08X}: no data chunk"));
            let points = mercs2_formats::path::points(&body).unwrap_or_else(|e| panic!("0x{asset:08X}: {e}"));
            for (how, route) in candidate_routes(&points, &at, clr) {
                let r = route.nodes();
                let hit = (0..r.len().saturating_sub(nodes.len()) + 1).find(|&i| {
                    i + nodes.len() <= r.len() && nodes.iter().zip(&r[i..]).all(|(w, n)| w.pos == bits(n.pos) && w.clearance == n.clearance.to_bits())
                });
                if let Some(i) = hit {
                    found.push((key, how, i));
                }
                for i in 0..(r.len() + 1).saturating_sub(nodes.len()) {
                    let err = nodes
                        .iter()
                        .zip(&r[i..])
                        .map(|(w, n)| (Vec3::new(f32::from_bits(w.pos[0]), f32::from_bits(w.pos[1]), f32::from_bits(w.pos[2])) - n.pos).abs().max_element())
                        .fold(0.0f32, f32::max);
                    if closest.map_or(true, |c| err < c.0) {
                        closest = Some((err, key, how, i));
                    }
                }
            }
        }
        assert!(
            !found.is_empty(),
            "agent 0x{agent:08X}: its {} route nodes are no run of any Path route of the layer; closest {closest:x?}",
            nodes.len()
        );
        let mut entities_hit: Vec<u32> = found.iter().map(|f| f.0).collect();
        entities_hit.dedup();
        assert_eq!(entities_hit.len(), 1, "agent 0x{agent:08X}: one Path entity matches, got {found:x?}");
        let want_path = AGENT_PATHS.iter().find(|a| a.0 == agent).unwrap_or_else(|| panic!("agent 0x{agent:08X} has no expected path")).1;
        assert_eq!(found[0].0, want_path, "agent 0x{agent:08X}: the Path entity");
        assert_eq!(found[0].1, "loop forward", "agent 0x{agent:08X}: the walk");
    }
}
