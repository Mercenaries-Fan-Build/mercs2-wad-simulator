//! A seated rider's clips (`mercs2_engine::riding::SeatedClips`) resolved from the retail WAD.
//!
//! * The Speed Boat's driver (`Boat` / `Cigarette`, seat `seat_driver`) plays the clip the capture
//!   `20261103_new-game-first-mission-start` holds in the hero's animation node: `0x3D50E160`, from
//!   ActionTable row 226 (Handle `0x340FE8DB`) and VehicleAnimationLookup row 1504.
//! * Its steering clips are the four the lookup lists for the Cigarette, and all five bind every
//!   track to the `pmc_hum_mattias` rig.
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use mercs2_engine::asset::AssetSource;
use mercs2_engine::game_world::{load_model_by_hash, load_named_clips, HumanAnimData, SeatedNode};
use mercs2_engine::riding::{steers_by_sweep, SeatedClips};
use mercs2_engine::vehicle::VehicleClass;
use mercs2_formats::anim_select::{ActionKey, ACTION_IDLE, STANCE_IN_VEHICLE};
use mercs2_formats::hash::pandemic_hash_m2;

const SPEED_BOAT: u32 = 0x8000_6A22;
const MATTIAS_MODEL: u32 = 0x0BBA_3066;

fn assets() -> AssetSource {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    // vz.wad alone: the shipped game. Excluded: the DLC templates `DLC Armored Monster` 0x8000B850, `DLC_M1A3` 0x8000B854, `Panhard (DLCCON004)` 0x8000B9B9 and `DLC_Veyron (Assault)` 0x8000BA83, which only an install's `vz-patch.wad` can add (the DLC itself is `dlc01.wad`).
    AssetSource::open(&path, &[]).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn the_speed_boats_driver_plays_the_captures_clip() {
    let mut assets = assets();
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let anim = HumanAnimData::load(&mut assets, &templates).unwrap_or_else(|e| panic!("{e}"));

    let identity = anim.vehicle_identity(SPEED_BOAT).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((identity.class, identity.name), (pandemic_hash_m2("Boat"), pandemic_hash_m2("Cigarette")));
    assert!(!steers_by_sweep(identity, VehicleClass::Boat));

    let driver = templates.seats[&SPEED_BOAT]
        .iter()
        .find(|s| s.flags.is_some_and(|f| f.driver))
        .expect("the Speed Boat has a driver's seat");
    assert_eq!((driver.name, driver.hard_point), (pandemic_hash_m2("seat_driver"), pandemic_hash_m2("hp_seat_fr")));

    // The row the capture's controller holds a copy of (`0x2201E488`): Handle 0x340FE8DB, looping.
    let idle = ActionKey { stance: STANCE_IN_VEHICLE, action: ACTION_IDLE, seat: driver.name, ..Default::default() };
    let row = anim.selector.action(&idle).expect("the driver's Idle row");
    assert_eq!((row.handle, row.loops()), (0x340F_E8DB, true));
    // The capture's key also names the entrance the hero came through (`0x004FA930`); no driver row
    // does, so the row is the same.
    assert_eq!(anim.selector.action(&ActionKey { target: 0x004F_A930, ..idle }).unwrap().handle, 0x340F_E8DB);
    assert_eq!(
        anim.seated(SPEED_BOAT, driver.name, ACTION_IDLE),
        Ok(SeatedNode::Clip { clip: 0x3D50_E160, looping: true })
    );

    // Idle, then SteerLeft45, SteerLeft90, SteerRight45, SteerRight90: the Cigarette's rows.
    let clips = SeatedClips::of_seat(&anim, SPEED_BOAT, driver.name).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(clips.all(), vec![0x3D50_E160, 0xF1B2_2381, 0x8270_92DB, 0xED04_FC3E, 0x6AD9_BAAC]);

    // Every one is in an animgroup and drives the hero's rig with all of its tracks.
    let (model, _, _) = load_model_by_hash(assets.base_mut(), MATTIAS_MODEL).expect("pmc_hum_mattias loads");
    let hier: Vec<u32> = model.skin.rig.iter().map(|b| b.name_hash).collect();
    let loaded = load_named_clips(assets.base_mut(), &hier, &clips.all()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(loaded.iter().map(|c| c.name_hash).collect::<Vec<_>>(), clips.all());
    for c in &loaded {
        assert!(c.track_to_hier.iter().all(|t| t.is_some()), "clip 0x{:08X}: a track binds no bone", c.name_hash);
    }
    assert!((loaded[0].clip.duration - 2.002).abs() < 1e-3, "idle runs {} s", loaded[0].clip.duration);
    assert_eq!(loaded[0].num_transform_tracks, 60);
}

/// The hero seated in the opening boat, placed by the link solve (`mercs2_engine::link_tree::solve`,
/// `FUN_004FC470`) from the shipped data: his RuntimePhysicalLink row hangs at the driver `SeatLink`'s
/// `HardPoint` `0xD6EBE292`, and the node's matrix is the boat model's `HIER` at rest
/// (`game_world::node_places`). Against the run of the bytes on the NG capture
/// (`handoff/parity/ws-weapons35/explore_0x0.txt`): the boat's slot frame (its RuntimeSceneObject record
/// through GetTransform) gives the hero's frame bit for bit, which is also the capture's hero record
/// (`0x21156CC0`: position and rotation; its counter `0xBF808432` is stale-stack built, catalog 75).
#[test]
fn the_seated_hero_sits_where_the_capture_holds_him() {
    use mercs2_core::LinkRecord;
    use mercs2_engine::game_world::node_places;
    use mercs2_engine::link_tree::{solve, LinkFrame, LinkHost};

    const BOAT_KEY: u32 = 0x000B_378F;
    const HERO_KEY: u32 = 0x4000_4E98;
    const BOAT_MODEL: u32 = 0xB1EB_099F;
    const DRIVER: u32 = 0xD6EB_E292;

    struct Boat(Vec<(u32, [[f32; 4]; 4])>, Vec<(u32, LinkFrame)>);
    impl LinkHost for Boat {
        fn children(&self, _root: u32, _cap: usize) -> Result<Vec<(u32, LinkRecord)>, String> {
            Ok(Vec::new())
        }
        fn hardpoint(&mut self, root: u32, hardpoint: u32) -> Result<Option<[f32; 16]>, String> {
            assert_eq!(root, BOAT_KEY);
            Ok(self.0.iter().find(|(h, _)| *h == hardpoint).map(|(_, m)| {
                let mut out = [0.0f32; 16];
                for (i, row) in m.iter().enumerate() {
                    out[4 * i..4 * i + 4].copy_from_slice(row);
                }
                out
            }))
        }
        fn has_row(&self, _child: u32) -> Result<bool, String> {
            Ok(true)
        }
        fn write(&mut self, child: u32, frame: &LinkFrame) -> Result<(), String> {
            self.1.push((child, *frame));
            Ok(())
        }
    }

    let mut assets = assets();
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(templates.models.get(&SPEED_BOAT), Some(&BOAT_MODEL));
    let driver = mercs2_formats::seat_link::seat_of_type(&templates.seats[&SPEED_BOAT], "driver").expect("the Speed Boat has a driver's seat");
    assert_eq!(driver.hard_point, DRIVER);
    let (model, _, _) = load_model_by_hash(assets.base_mut(), BOAT_MODEL).expect("the Speed Boat's model loads");
    let mut host = Boat(node_places(&model.skin.rig), Vec::new());
    let node = host.hardpoint(BOAT_KEY, DRIVER).unwrap().expect("the boat's model has the driver's node");
    assert_eq!(node.map(f32::to_bits)[12..15], [0xBF26_6666, 0, 0xC000_0000], "FUN_006889F0's answer in the run");

    let boat = LinkFrame {
        pos: [0xC4D7_DEED, 0xC211_6D8A, 0x4501_4CA7].map(f32::from_bits),
        counter: 0x4F0,
        quat: [0x3A4C_CE0C, 0x3EAB_C7B4, 0x3BAC_093E, 0x3F71_2862].map(f32::from_bits),
    };
    let row = LinkRecord { hardpoint: DRIVER, child: HERO_KEY, position: [0.0; 3], serial: BOAT_KEY + 1, rotation: [0.0, 0.0, 0.0, 1.0] };
    solve(&mut host, BOAT_KEY, &boat, &[(HERO_KEY, row)]).unwrap_or_else(|e| panic!("{e}"));
    let (key, hero) = host.1[0];
    assert_eq!(key, HERO_KEY);
    assert_eq!(hero.pos.map(f32::to_bits), [0xC4D8_1780, 0xC211_78AC, 0x4501_3A6E]);
    assert_eq!(hero.quat.map(f32::to_bits), [0x3A4C_CE0B, 0x3EAB_C7B4, 0x3BAC_093F, 0x3F71_2862]);
    assert_eq!(hero.counter, 2, "the first child's counter from 0 (catalog 75): max(0, 1) + 1");
}

/// Every driver's seat of every vehicle template, by what its `Idle` and its steering states play.
/// The lookup's placeholder is in no animgroup (`mercs2_probe find-ref 0x9D886544`: the resident
/// tables only), so a state that resolves to it has no clip in the game's data.
#[test]
fn the_driver_seats_of_every_vehicle() {
    let mut assets = assets();
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let anim = HumanAnimData::load(&mut assets, &templates).unwrap_or_else(|e| panic!("{e}"));
    let (mut seats, mut no_set, mut full, mut idle_only, mut placeholder, mut composite) = (0, 0, 0, 0, 0, 0);
    for (&template, list) in &templates.seats {
        for seat in list.iter().filter(|s| s.flags.is_some_and(|f| f.driver)) {
            seats += 1;
            if anim.vehicle_identity(template).is_err() {
                no_set += 1;
                continue;
            }
            let clips = SeatedClips::of_seat(&anim, template, seat.name).unwrap_or_else(|e| panic!("{e}"));
            match (clips.0[0], clips.all().len()) {
                (SeatedNode::Composite(_), _) => composite += 1,
                (_, 5) => full += 1,
                (_, 1) => idle_only += 1,
                (_, 0) => placeholder += 1,
                (idle, n) => panic!("template 0x{template:08X} seat 0x{:08X}: idle {idle:08X?} and {n} clips", seat.name),
            }
        }
    }
    assert_eq!(
        (seats, no_set, full, idle_only, placeholder, composite),
        // one driver's seat per template once `SeatLink` rows are one per (template, NAME) (`template_seats`)
        (805, 7, 490, 202, 96, 10),
        "driver seats: all, on a vehicle without a VehicleAnimationSet, with the idle and four steering clips, \
         with the idle alone, with no clip, with a composite idle"
    );
}
