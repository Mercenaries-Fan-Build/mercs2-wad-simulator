//!  Shared world/asset helpers carved out of `main.rs`.
//!
//!  Render-agnostic constants, spatial helpers, the terrain `HeightMap`, the streaming
//!  DECISION catalog builder, and reverse-hash utilities. Used by BOTH the engine binary's
//!  run modes (`main.rs`) and the headless diagnostics in `crate::diag` (the `mercs2_probe`
//!  binary), so there is exactly one implementation.

#![allow(clippy::all)]
use crate::wad;

/// Default WAD block indices for the two terrain inputs (from the `00029_…` /
/// `03121_…` filenames). Verified/repaired at load time by `find_terrain_blocks`.
pub const LAYERS_STATIC_BLOCK: u16 = 29;
pub const LOW_RES_TERRAIN_BLOCK: u16 = 3121;

/// Decompress the low_res_terrain (3121) + layers_static (29) blocks, verifying the
/// expected signatures. If an index doesn't match, scan a bounded range of block
/// indices for the right one and log which index actually matched.
///
/// low_res_terrain block: `u32[0] == 401` and contains `b"UCFX"`.
/// layers_static block: contains `b"UCFX"` and the ascii `"LowResTerrainObject"`.
pub fn find_terrain_blocks(w: &mut wad::Wad) -> Result<(Vec<u8>, Vec<u8>), String> {
    fn is_low_res(b: &[u8]) -> bool {
        b.len() >= 4
            && u32::from_le_bytes([b[0], b[1], b[2], b[3]]) == 401
            && b.windows(4).any(|w| w == b"UCFX")
    }
    fn is_layers_static(b: &[u8]) -> bool {
        b.windows(4).any(|w| w == b"UCFX")
            && b.windows(19).any(|w| w == b"LowResTerrainObject")
    }

    // low_res_terrain (3121).
    let low = wad::decompress_block_index(w, LOW_RES_TERRAIN_BLOCK).ok().filter(|b| is_low_res(b));
    let (low, low_idx) = match low {
        Some(b) => (b, LOW_RES_TERRAIN_BLOCK),
        None => {
            eprintln!(
                "[world] block {LOW_RES_TERRAIN_BLOCK} is not low_res_terrain (u32[0]!=401 or no UCFX); scanning…"
            );
            let mut found = None;
            for idx in 0..12000u16 {
                if let Ok(b) = wad::decompress_block_index(w, idx) {
                    if is_low_res(&b) {
                        found = Some((b, idx));
                        break;
                    }
                }
            }
            found.ok_or("no block matched low_res_terrain signature (u32[0]==401 + UCFX)")?
        }
    };
    if low_idx != LOW_RES_TERRAIN_BLOCK {
        eprintln!("[world] low_res_terrain actually at block {low_idx} (expected {LOW_RES_TERRAIN_BLOCK})");
    } else {
        eprintln!("[world] low_res_terrain block {low_idx}: OK (u32[0]==401, UCFX present)");
    }

    // layers_static (29).
    let ls = wad::decompress_block_index(w, LAYERS_STATIC_BLOCK).ok().filter(|b| is_layers_static(b));
    let (ls, ls_idx) = match ls {
        Some(b) => (b, LAYERS_STATIC_BLOCK),
        None => {
            eprintln!(
                "[world] block {LAYERS_STATIC_BLOCK} is not layers_static (no UCFX/LowResTerrainObject); scanning…"
            );
            let mut found = None;
            for idx in 0..12000u16 {
                if let Ok(b) = wad::decompress_block_index(w, idx) {
                    if is_layers_static(&b) {
                        found = Some((b, idx));
                        break;
                    }
                }
            }
            found.ok_or("no block matched layers_static signature (UCFX + LowResTerrainObject)")?
        }
    };
    if ls_idx != LAYERS_STATIC_BLOCK {
        eprintln!("[world] layers_static actually at block {ls_idx} (expected {LAYERS_STATIC_BLOCK})");
    } else {
        eprintln!("[world] layers_static block {ls_idx}: OK (UCFX + LowResTerrainObject present)");
    }

    Ok((low, ls))
}

/// Lowest block index whose PTHS path contains `needle` (case-insensitive).
pub fn find_block_by_path(w: &wad::Wad, needle: &str) -> Option<u16> {
    let needle = needle.to_lowercase();
    wad::block_paths(w)
        .iter()
        .position(|p| p.to_lowercase().contains(&needle))
        .map(|i| i as u16)
}

/// Name hashes of every texture asset in a `terraintextures*` block's entry table.
pub fn terraintexture_hashes(w: &mut wad::Wad, needle: &str) -> Vec<u32> {
    let Some(bi) = find_block_by_path(w, needle) else { return Vec::new() };
    let Ok(dec) = wad::decompress_block_index(w, bi) else { return Vec::new() };
    let (_n, entries) = mercs2_formats::ucfx::parse_block_entry_table(&dec);
    entries.iter().map(|e| e.name_hash).collect()
}

/// The terrainmesh CHDR class hash (`0x7C569307`, "terrainmesh" — per-cell hi-res terrain geometry;
/// docs/aset_format.md). Distinct from the small building `Model` (`MODEL_TYPE_HASH`).
pub const TERRAINMESH_TYPE_HASH: u32 = 0x7C56_9307;

pub fn parse_hash(s: &str) -> Option<u32> {
    let s = s.trim();
    let s = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    u32::from_str_radix(s, 16).ok()
}

/// Hash-name resolution from the rainbow table at `table` (dev callers pass the `rainbow_table` key
/// of `.mercs2-local.toml`). Returns hash -> first candidate name for the asked-for hashes the table
/// names; a hash the table does not name is absent from the map. An unreadable table is an error
/// naming its path.
pub fn rainbow_names(
    table: &std::path::Path,
    hashes: &std::collections::BTreeSet<u32>,
) -> Result<std::collections::HashMap<u32, String>, String> {
    let mut out = std::collections::HashMap::new();
    let text = std::fs::read_to_string(table)
        .map_err(|e| format!("read rainbow table {}: {e}", table.display()))?;
    for &h in hashes {
        let key = format!("\"0x{h:08X}\"");
        let Some(p) = text.find(&key) else { continue };
        let rest = &text[p + key.len()..];
        let Some(q0) = rest.find('"') else { continue };
        let Some(q1) = rest[q0 + 1..].find('"') else { continue };
        out.insert(h, rest[q0 + 1..q0 + 1 + q1].to_string());
    }
    Ok(out)
}

/// An asset named on a command line: `0x`-prefixed hex is the hash itself, anything else is a name
/// and is hashed with `pandemic_hash_m2`. Unlike [`parse_hash`], a bare word is never read as hex —
/// `dead` is a name.
pub fn hash_or_name(s: &str) -> Result<u32, String> {
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u32::from_str_radix(h, 16).map_err(|e| format!("{s:?} is not a hex hash: {e}")),
        None => Ok(mercs2_formats::hash::pandemic_hash_m2(s)),
    }
}

/// hash -> name from the ASET export (`docs/data/aset_names.csv`, written by `aset_export`): its
/// first column is the hash, its second the name, empty for a hash nobody has named — those are
/// absent from the map. Every row after the header must start with a `0x` hash; one that does not
/// is an error naming its line.
pub fn aset_names(csv: &std::path::Path) -> Result<std::collections::HashMap<u32, String>, String> {
    let text = std::fs::read_to_string(csv).map_err(|e| format!("read {}: {e}", csv.display()))?;
    let mut out = std::collections::HashMap::new();
    for (i, line) in text.lines().enumerate().skip(1) {
        let mut f = line.split(',');
        let col0 = f.next().unwrap_or("");
        let h = col0
            .strip_prefix("0x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .ok_or_else(|| format!("{}:{}: {col0:?} is not a 0x hash", csv.display(), i + 1))?;
        if let Some(n) = f.next().filter(|n| !n.is_empty()) {
            out.insert(h, n.to_string());
        }
    }
    Ok(out)
}

/// [`aset_names`] for a **dev tool**: this repository's `docs/data/aset_names.csv`
/// ([`mercs2_formats::game_paths::repo_root`]).
pub fn dev_aset_names() -> Result<std::collections::HashMap<u32, String>, String> {
    aset_names(&mercs2_formats::game_paths::repo_root().join("docs").join("data").join("aset_names.csv"))
}

/// The PMC HQ compound, game coords (docs/coordinate_systems.md Example 1).
pub const PMC_HQ: [f32; 2] = [2647.0, -951.0];
pub const PMC_HQ_RADIUS_M: f32 = 150.0;

/// Normal world envelope (docs §5). A placement outside it is an interior-hunt
/// candidate: |x|>4000 OR |z|>4000 OR y<-150 OR y>450.
pub fn is_out_of_bounds(p: &[f32; 3]) -> bool {
    p[0].abs() > 4000.0 || p[2].abs() > 4000.0 || p[1] < -150.0 || p[1] > 450.0
}

/// True if a placement's name flags it as a base/interior of interest.
pub fn name_is_pmc_base(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["pmc", "interior", "hq", "base", "outpost"]
        .iter()
        .any(|k| n.contains(k))
}

/// True if a placement belongs to the PMC-base subset (near the HQ or name-flagged).
pub fn placement_is_pmc_subset(p: &mercs2_formats::placement::Placement) -> bool {
    let dx = p.pos[0] - PMC_HQ[0];
    let dz = p.pos[2] - PMC_HQ[1];
    if (dx * dx + dz * dz).sqrt() <= PMC_HQ_RADIUS_M {
        return true;
    }
    p.name.as_deref().map(name_is_pmc_base).unwrap_or(false)
}

/// Print the full interior-hunt analysis (Task 2): out-of-bounds clusters,
/// pmc/interior/base-named placements, and PMC-subset count. Pure logging.
pub fn report_interior_hunt(placements: &[mercs2_formats::placement::Placement]) {
    // Overall counts + ranges.
    let named = placements.iter().filter(|p| p.name.is_some()).count();
    let (mut min, mut max) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for p in placements {
        for k in 0..3 {
            min[k] = min[k].min(p.pos[k]);
            max[k] = max[k].max(p.pos[k]);
        }
    }
    println!(
        "[placements] total = {}, named = {}",
        placements.len(),
        named
    );
    println!(
        "[placements] X range = [{:.1}, {:.1}]  Y range = [{:.1}, {:.1}]  Z range = [{:.1}, {:.1}]",
        min[0], max[0], min[1], max[1], min[2], max[2]
    );

    // Out-of-bounds cluster analysis: bin by ~500 m XZ cell + Y band, print
    // centroids + counts + sample names.
    let oob: Vec<&mercs2_formats::placement::Placement> =
        placements.iter().filter(|p| is_out_of_bounds(&p.pos)).collect();
    println!("[interior-hunt] out-of-bounds placements (|x|>4000 | |z|>4000 | y<-150 | y>450) = {}", oob.len());
    if !oob.is_empty() {
        use std::collections::HashMap;
        let mut clusters: HashMap<(i32, i32, i32), Vec<&mercs2_formats::placement::Placement>> =
            HashMap::new();
        for p in &oob {
            let cx = (p.pos[0] / 500.0).round() as i32;
            let cz = (p.pos[2] / 500.0).round() as i32;
            let cy = (p.pos[1] / 200.0).round() as i32; // 200 m Y band
            clusters.entry((cx, cy, cz)).or_default().push(p);
        }
        let mut ranked: Vec<((i32, i32, i32), Vec<&mercs2_formats::placement::Placement>)> =
            clusters.into_iter().collect();
        ranked.sort_by(|a, b| b.1.len().cmp(&a.1.len()));
        for ((_cx, _cy, _cz), members) in ranked.iter().take(20) {
            let n = members.len() as f32;
            let mut c = [0.0f32; 3];
            for m in members {
                for k in 0..3 {
                    c[k] += m.pos[k] / n;
                }
            }
            let samples: Vec<String> = members
                .iter()
                .filter_map(|m| m.name.clone())
                .take(4)
                .collect();
            println!(
                "[interior-hunt]   cluster n={:<5} centroid=({:.0}, {:.0}, {:.0})  samples: {}",
                members.len(),
                c[0],
                c[1],
                c[2],
                if samples.is_empty() { "<unnamed>".to_string() } else { samples.join(", ") }
            );
        }
    }

    // Name-flagged placements (pmc/interior/hq/base/outpost).
    let flagged: Vec<&mercs2_formats::placement::Placement> = placements
        .iter()
        .filter(|p| p.name.as_deref().map(name_is_pmc_base).unwrap_or(false))
        .collect();
    println!("[interior-hunt] name-flagged (pmc/interior/hq/base/outpost) = {}", flagged.len());
    // Group by distinct name for a compact report (name -> count + one sample pos).
    {
        use std::collections::BTreeMap;
        let mut by_name: BTreeMap<String, (usize, [f32; 3])> = BTreeMap::new();
        for p in &flagged {
            let e = by_name.entry(p.name.clone().unwrap()).or_insert((0, p.pos));
            e.0 += 1;
        }
        for (name, (count, pos)) in by_name.iter().take(60) {
            println!(
                "[interior-hunt]   {name:<40} x{count:<4} e.g. ({:.0}, {:.0}, {:.0})",
                pos[0], pos[1], pos[2]
            );
        }
        if by_name.len() > 60 {
            println!("[interior-hunt]   ... {} more distinct names", by_name.len() - 60);
        }
    }

    // Interior locator: the game boots the player into the PMC interior at the SE-corner coord
    // (3794.04, 450.75, -3911.03) (MrxUtil._TeleportHero). Count any layers_static placement within
    // 300 m XZ of it — if none, the interior geometry is NOT in this block (it's a runtime-spawned
    // HqInterior actor / separate cell), which the Z-min below confirms.
    const INT_XZ: [f32; 2] = [3794.0427, -3911.0322];
    let near_int: Vec<&mercs2_formats::placement::Placement> = placements
        .iter()
        .filter(|p| {
            let dx = p.pos[0] - INT_XZ[0];
            let dz = p.pos[2] - INT_XZ[1];
            (dx * dx + dz * dz).sqrt() <= 300.0
        })
        .collect();
    println!(
        "[interior-hunt] placements within 300 m XZ of the interior coord (3794, -3911) = {} (block Z-min was {:.1}; interior Z=-3911 is BEYOND it)",
        near_int.len(),
        min[2]
    );
    for p in near_int.iter().take(10) {
        println!(
            "[interior-hunt]   near-interior: {:<32} ({:.0}, {:.0}, {:.0})",
            p.name.as_deref().unwrap_or("<unnamed>"),
            p.pos[0], p.pos[1], p.pos[2]
        );
    }

    // PMC-subset (near HQ or name-flagged) — the real-geometry render candidates.
    let subset = placements.iter().filter(|p| placement_is_pmc_subset(p)).count();
    let near_hq = placements
        .iter()
        .filter(|p| {
            let dx = p.pos[0] - PMC_HQ[0];
            let dz = p.pos[2] - PMC_HQ[1];
            (dx * dx + dz * dz).sqrt() <= PMC_HQ_RADIUS_M
        })
        .count();
    println!(
        "[interior-hunt] PMC subset (<= {PMC_HQ_RADIUS_M:.0} m of HQ {:?} OR name-flagged) = {} ({} within HQ radius)",
        PMC_HQ, subset, near_hq
    );
}

/// One `ObjectScript` record (container `0x17BDD58`, schema `ScriptName` Hash, `Param` Int): the script an entity
/// runs and the integer its callbacks get as a float.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjectScriptRecord {
    /// `+0`: the script's name hash; 0 names none (the activation and the callbacks skip the record).
    pub script: u32,
    /// `+4`.
    pub param: i32,
}

impl ObjectScriptRecord {
    /// The record's 8 payload bytes.
    pub fn from_le(b: &[u8]) -> ObjectScriptRecord {
        ObjectScriptRecord { script: u32::from_le_bytes([b[0], b[1], b[2], b[3]]), param: i32::from_le_bytes([b[4], b[5], b[6], b[7]]) }
    }
}

/// The worldentity template records a placed entity falls back to through its `Transform.Parent`, and
/// a runtime spawn is made from.
pub struct TemplateRecords {
    /// Every key a worldentity record names.
    pub keys: std::collections::BTreeSet<u32>,
    /// The `Name` records (6,126 in retail, one key each), in data order: what the name index holds
    /// before any layer loads.
    pub names: Vec<(u32, String)>,
    pub hibernation: std::collections::BTreeMap<u32, mercs2_formats::hibernation_control::HibernationControl>,
    pub models: std::collections::BTreeMap<u32, u32>,
    /// Templates with a `TinyGeometryObject` record.
    pub tiny_geometry: std::collections::BTreeSet<u32>,
    /// `Health` `+0` (`TestFloat`).
    pub health: std::collections::BTreeMap<u32, f32>,
    pub lights: std::collections::BTreeMap<u32, mercs2_formats::placement::LightObject>,
    pub light_scales: std::collections::BTreeMap<u32, mercs2_formats::render_node::LightScales>,
    pub light_animations: std::collections::BTreeMap<u32, crate::light_animation::Row>,
    /// Templates with a `FlareObject` row (`0x8000_8DC3`, `0x8000_8DC6`, `0x8000_8622`).
    pub flares: std::collections::BTreeMap<u32, mercs2_formats::render_node::FlareObject>,
    /// `NetCategoryInfo` (the packed u16): `Pg.Spawn` reads its low nibble and bit 9.
    pub net_category: std::collections::BTreeMap<u32, u16>,
    /// The archetype each template's physics component gives it (templates without one are props).
    pub archetypes: std::collections::BTreeMap<u32, crate::spawn::Archetype>,
    /// `Association`: the faction template.
    pub factions: std::collections::BTreeMap<u32, u32>,
    /// `LocalizedName` (container `0x17BD768`): the string table's key of the name the player reads.
    pub localized_names: std::collections::BTreeMap<u32, u32>,
    /// `ModelMixerProfile` (container `0x017BE708`): word 0, the profile hash a kit model's selector takes
    /// (`FUN_004CFED0` `0x4D039C..0x4D03B2`).
    pub mixer_profiles: std::collections::BTreeMap<u32, u32>,
    /// `SphereRegion` (the pool `0x17BDA38`): a template's one word, the radius's f32 bits (`game_world::StreamingWorld::sphere_radius`).
    pub sphere_regions: std::collections::BTreeMap<u32, u32>,
    /// `CircleRegion` (the pool `0x17BDC18`): a template's one word, the radius's f32 bits.
    pub circle_regions: std::collections::BTreeMap<u32, u32>,
    /// `LineRegion` (the pool `0x17BDC68`): a template's one word, the `lineregion` asset's name hash.
    pub line_region_rows: std::collections::BTreeMap<u32, u32>,
    /// Templates with a `TerrainObject` or `LowResTerrainObject` record.
    pub terrain: std::collections::BTreeSet<u32>,
    /// `TerrainFade`: the fade distances of a template's terrain patches.
    pub terrain_fade: std::collections::BTreeMap<u32, mercs2_formats::terrainmesh::TerrainFade>,
    /// `SeatLink`: a vehicle template's seats, in record order.
    pub seats: std::collections::BTreeMap<u32, Vec<mercs2_formats::seat_link::Seat>>,
    /// `VehiclePart` (container `0xDF9010`): a vehicle template's lamp rows, in record order, which the part
    /// switch `0x5139D0` walks ([`mercs2_formats::vehicle_part`]).
    pub vehicle_parts: std::collections::BTreeMap<u32, Vec<mercs2_formats::vehicle_part::VehiclePart>>,
    /// `_BoatPhysics`: a boat template's handling record.
    pub boats: std::collections::BTreeMap<u32, mercs2_formats::boat_physics::BoatPhysics>,
    /// `_HelicopterPhysics` with `_HelicopterPhysicsAi`: a helicopter template's two flight records.
    pub helis: std::collections::BTreeMap<u32, mercs2_formats::heli_physics::HeliRecords>,
    /// `_CarPhysicsV2` with `_CarWheel`: a car template's records ([`crate::havok::car_templates`]).
    pub cars: std::collections::BTreeMap<u32, crate::havok::CarTemplate>,
    /// `_TankPhysics`: a tank template's handling record.
    pub tanks: std::collections::BTreeMap<u32, mercs2_formats::tank_physics::TankPhysics>,
    /// The physics components a template carries ([`EntityPhysics`]), for the templates with any.
    pub physics: std::collections::BTreeMap<u32, EntityPhysics>,
    /// `CameraCarPresetLink`: a vehicle template's car-camera preset per seat name, in record order
    /// (`None` for a link whose `PresetTemplate` gives no record).
    pub camera_presets: std::collections::BTreeMap<u32, Vec<(u32, Option<mercs2_formats::camera_car_preset::CameraCarPreset>)>>,
    /// `CameraTurret`: a vehicle template's gun cameras, one per seat name.
    pub camera_turrets: std::collections::BTreeMap<u32, Vec<mercs2_formats::camera_turret::CameraTurret>>,
    /// `Turret`: a vehicle template's guns with their nodes and limits.
    pub turrets: std::collections::BTreeMap<u32, Vec<mercs2_formats::camera_turret::Turret>>,
    /// `_HumanPhysics`: a character template's locomotion and capsule record.
    pub humans: std::collections::BTreeMap<u32, mercs2_formats::human_physics::HumanPhysics>,
    /// `ControllerPlayer`: a hero template's player-controller record.
    pub player_controllers: std::collections::BTreeMap<u32, mercs2_formats::human_physics::ControllerPlayer>,
    /// `MeleeCombatant`: a character template's melee tuning (the pool `0x17BE168`).
    pub melee_combatants: std::collections::BTreeMap<u32, mercs2_formats::human_physics::MeleeCombatant>,
    /// `AtmosphereBase`: the atmosphere settings the worldentity carries, among them the one outside
    /// every region ([`crate::atmosphere_regions::GLOBAL_DEFAULT_KEY`]).
    pub atmospheres: Vec<mercs2_formats::atmosphere_base::AtmosphereBase>,
    /// `Door`: a template's door bone controllers, in record order.
    pub doors: std::collections::BTreeMap<u32, Vec<mercs2_formats::bone_controllers::DoorRecord>>,
    /// `DoorCoupling`: a template's coupled doors, in record order.
    pub door_couplings: std::collections::BTreeMap<u32, Vec<mercs2_formats::bone_controllers::DoorCouplingRecord>>,
    /// `AnimationResponse`: the clips a template's messages start, in record order.
    pub animation_responses: std::collections::BTreeMap<u32, Vec<mercs2_formats::bone_controllers::AnimationResponseRecord>>,
    /// `BoneCtrlLocalRotation`: a template's turning controllers, in record order.
    pub local_rotations: std::collections::BTreeMap<u32, Vec<mercs2_formats::bone_controllers::LocalRotationRecord>>,
    /// The [`mercs2_formats::bone_controllers::BUILDER_CLASSES`] a template carries a record of
    /// ([`mercs2_formats::bone_controllers::class_mask`]); templates with none are absent.
    pub controller_classes: std::collections::BTreeMap<u32, u32>,
    /// `HumanAnimationSet`: a human template's animation identity, `{Gender, CharacterName}`.
    pub animation_sets: std::collections::BTreeMap<u32, mercs2_formats::anim_select::AnimIdentity>,
    /// `Ai` word 0 (an `i32`, the first of the record's 12 words): the template's value the Ai
    /// listener's complete (`0x66B710`) reads when the entity has no record of its own.
    pub ai_words: std::collections::BTreeMap<u32, i32>,
    /// `Ai` words 6 and 7: how fast the template's people go in a fight.
    pub ai_speeds: std::collections::BTreeMap<u32, crate::ai::place::Speeds>,
    /// `Anchor` (PC container `0x017BD268`): the template's record the agent constructor reads
    /// (`FUN_822D7310`) when the entity has no record of its own.
    pub anchors: std::collections::BTreeMap<u32, crate::ai::AnchorRecord>,
    /// `WeaponHint` (PC container `0x017BE348`): how the AI uses a weapon of the template.
    pub weapon_hints: std::collections::BTreeMap<u32, crate::ai::fight::WeaponHint>,
    /// `Relationship` (container `0xDF7F08`): how the factions feel about one another, `(who, whom, how)`.
    pub relationships: Vec<(u32, u32, f32)>,
    /// `Perception`: `Vision`, `Hearing` and `VisionFOV` (degrees) of a template.
    pub perceptions: std::collections::BTreeMap<u32, [f32; 3]>,
    /// `VehicleDisguiseScale` (container `0x017BD5D8`, `0x6413F0`): `InvestigationDistance`, `GainTime`, `LoseTime` of a template.
    pub vehicle_disguise_scales: std::collections::BTreeMap<u32, [f32; 3]>,
    /// `AiBehavior`: what the AI of a template may not do.
    pub ai_behaviors: std::collections::BTreeMap<u32, crate::ai::AiBehavior>,
    /// `CoverHintOffset` (container `0xDF8008`): where one can stand behind an object of the template, in record order.
    pub cover_hints: std::collections::BTreeMap<u32, Vec<crate::ai::cover::CoverHint>>,
    /// `Stimulus`: `Visibility` and `Audibility` of a template, metres.
    pub stimuli: std::collections::BTreeMap<u32, [f32; 2]>,
    /// `StimulusModifier`: the shares of the two by how someone goes.
    pub stimulus_modifiers: std::collections::BTreeMap<u32, crate::ai::stimulus::Modifier>,
    /// `Label` (container `0xDF8108`): a template's label hashes, in record order (a template holds
    /// several).
    pub labels: std::collections::BTreeMap<u32, Vec<u32>>,
    /// `ObjectScript` (container `0x17BDD58`): a template's record, which an entity without one of its own takes
    /// (a runtime spawn has none: the template's stands).
    pub object_scripts: std::collections::BTreeMap<u32, ObjectScriptRecord>,
    /// The AnimationLookup (`animationtable` `0xE00B080C`) the key builder `0x743B20` finds
    /// (`0x743B55`), which a human's activation queries, with the ActionTable (`0x6802C321`) and the
    /// VehicleAnimationLookup (`0x182624E1`) attached: read once by [`Self::load`], the one parse every
    /// reader shares ([`crate::game_world::HumanAnimData`] holds the same `Arc`); `None` from
    /// [`Self::from_worldentity`] alone.
    pub animation_lookup: Option<std::sync::Arc<mercs2_formats::anim_select::AnimSelector>>,
    /// Templates with an `EquipmentLink` record: the signature bit (word `[0xDF7A0C]`) of the listener whose
    /// complete `FUN_00667210` makes the `RuntimeInventory` (vtable `0xBCC4D4`, registered at `0x671411`).
    pub equipment_links: std::collections::BTreeSet<u32>,
    /// The activation listeners of each human template (one with a `_HumanPhysics` record), in the complete's order
    /// ([`crate::game_world::listeners_of_signature`] of its `flgs` record, the `Flags` record the complete reads; a human
    /// without one is an error).
    pub human_listeners: std::collections::BTreeMap<u32, Vec<u8>>,
    /// `HumanAnimationSystem` (container `0x17BCCC8`): each template's record words `+0x28`, `+0x2C`, `+0x30` as floats,
    /// what the soldier node's Init `0x73B550` reads ([`mercs2_formats::unit_bundle::human_animation_system_records`]).
    pub animation_systems: std::collections::BTreeMap<u32, [f32; 3]>,
    /// The HumanStateTable each template's `HumanAnimationSystem` record names (word `+4`), which its complete acquires
    /// (`0x00667D12`..`0x00667D39`, the typed acquire `0x00874150` of type `0xECE70371`) and installs at the
    /// HumanStateMachine's `+0x0C` ([`mercs2_player::state_table::HsmRecords::install`]): `None` where no open wad holds
    /// it (the acquire answers 0). Read by [`Self::load`]; empty from [`Self::from_worldentity`].
    pub state_tables: std::collections::BTreeMap<u32, Option<std::sync::Arc<mercs2_player::state_table::HumanStateTable>>>,
    /// The weapon and ammo templates' records ([`crate::combat::WeaponTemplates::read`]) the WeaponProjectileBase
    /// complete builds a RuntimeWeaponProjectile from ([`crate::combat::components::RuntimeWeaponProjectile::build`]).
    /// The one store of `Equipment` (container `0x017BCDB8`, the carry record a runtime spawn answers,
    /// [`crate::game_world::StreamingWorld::spawn_unit`]) and `ProjectilePhysics` (container `0x017BCB88`, whose `+0x20`
    /// the ModelName complete tests at `0x6696C1`).
    pub weapons: crate::combat::WeaponTemplates,
    /// The weapon listeners of each template with a `WeaponProjectileBase`, `WeaponThrown` or `WeaponTrigger`
    /// record (signature bits 189, 193, 194; listeners 24, 25, 26 of the activation array, in that order): each
    /// complete makes the `RuntimeWeapon` and each deactivate drops it
    /// ([`crate::combat::inventory::WeaponListener`]). WeaponProjectileBase's carries its row's
    /// `SpecialCaseType` and `iClipSize`.
    pub weapon_listeners: std::collections::BTreeMap<u32, Vec<crate::combat::inventory::WeaponListener>>,
    /// `EquipmentDock` (container `0x00DF7988`): a template's dock rows in walk order, which the holster attach's
    /// dock pick `FUN_00526C70` reads for a runtime spawn of it ([`crate::game_world::StreamingWorld::equipment_docks`]).
    pub equipment_docks: std::collections::BTreeMap<u32, Vec<crate::combat::stats::EquipmentDock>>,
    /// `WeaponUI` (container `0x17BCA48`): a template's HUD row, which the `GuiWeaponEquippedUpdate` push
    /// `0x5F01F0` reads for a runtime spawn of it ([`crate::game_world::StreamingWorld::weapon_hud_rows`]).
    pub weapon_ui: std::collections::BTreeMap<u32, crate::combat::stats::WeaponUi>,
    /// `SoundEffect` (container `0x017BDFD8`): a key's sound set and bank
    /// ([`crate::game_world::StreamingWorld::sound_effect_row`]).
    pub sound_effects: std::collections::BTreeMap<u32, crate::combat::stats::SoundEffectRow>,
    /// `HomingWeapon` (container `0x17BE618`): a template's `TYPE`, which the same push tests (`0x5F0358`).
    pub homing_weapon: std::collections::BTreeMap<u32, u32>,
    /// `PhysicalLink` (container `0xDF6D88`): a template's link rows as the container holds them, in the
    /// order the spawn worker's cursor walks one owner's rows
    /// ([`mercs2_formats::physical_link::template_physical_links`]).
    pub physical_links: std::collections::BTreeMap<u32, Vec<mercs2_formats::physical_link::PhysicalLink>>,
    /// `EntranceLink` (container `0xDF8208`): a template's entrance rows as the container holds them, in the
    /// order the spawn worker's EntranceLink cursor walks one owner's rows
    /// ([`mercs2_formats::entrance_link::template_entrance_links`]).
    pub entrance_links: std::collections::BTreeMap<u32, Vec<mercs2_formats::entrance_link::EntranceLink>>,
    /// `EntranceParameters` (container `0x17BD858`): an entrance template's record
    /// ([`mercs2_formats::entrance_link::template_entrance_parameters`]).
    pub entrance_parameters: std::collections::BTreeMap<u32, mercs2_formats::entrance_link::EntranceParameters>,
    /// `EntranceToSeat` (container `0xDF8288`): a seat template's rows, in order
    /// ([`mercs2_formats::entrance_link::template_entrance_to_seat`]).
    pub entrance_to_seat: std::collections::BTreeMap<u32, Vec<mercs2_formats::entrance_link::EntranceToSeat>>,
    /// `RiderLink` (container `0xDF8408`): the templates' adds in the archive's order
    /// ([`mercs2_formats::seat_link::template_rider_link_seeds`]), which seed the streaming world's relation.
    pub rider_link_seeds: Vec<mercs2_formats::seat_link::LinkSeed>,
    /// `SeatLink` (container `0xDF8188`): the templates' adds in the archive's order
    /// ([`mercs2_formats::seat_link::template_seat_link_seeds`]), which seed the streaming world's relation.
    pub seat_link_seeds: Vec<mercs2_formats::seat_link::LinkSeed>,
    /// `EquipmentLink` (container `0xDF7A08`): the templates' adds in the archive's order
    /// ([`mercs2_formats::seat_link::template_equipment_link_seeds`]); one template's rows: [`Self::equipment_link_rows`].
    pub equipment_link_seeds: Vec<mercs2_formats::seat_link::LinkSeed>,
    /// `Rider` (container `0xDF8388`): a template's rows ([`mercs2_formats::seat_link::template_riders`]).
    pub riders: std::collections::BTreeMap<u32, Vec<mercs2_formats::seat_link::Rider>>,
    /// Every `flgs` record (the `Flags` container `0xDF6D08`'s template rows): its set bits, by key.
    pub signatures: std::collections::BTreeMap<u32, Vec<u16>>,
    /// `PhysicsPropertyCrashable` (container `0xDF7408`): a template's rows in the records' order, which the
    /// property writer `0x432060` looks up by row name ([`crate::havok::crash_properties`]).
    pub crashable: std::collections::BTreeMap<u32, Vec<mercs2_formats::physics_components::Crashable>>,
    /// The road classes' template rows ([`RoadRows`]), which a placed road falls back to (`0x649C00`).
    pub road_rows: RoadRows,
    /// The road graph's three containers as the templates leave them ([`RoadSlots`]).
    pub road_slots: RoadSlots,
}

impl TemplateRecords {
    /// From the `worldentity` the asset stack resolves.
    pub fn load(assets: &mut crate::asset::AssetSource) -> Result<TemplateRecords, String> {
        use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};
        use mercs2_formats::anim_select::{AnimSelector, ACTIONTABLE, ANIMLOOKUP, TYPE_ANIMTABLE, VEHICLE_LOOKUP};
        let we = assets
            .ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH)?
            .ok_or("worldentity 0x50075B3B: in no open wad")?;
        let we = WorldEntity::parse(&we).map_err(|e| format!("worldentity: {e}"))?;
        let mut records = Self::from_worldentity(&we)?;
        let mut tables = std::collections::BTreeMap::new();
        for (template, w) in mercs2_formats::unit_bundle::human_animation_system_records(&we)? {
            if !tables.contains_key(&w[1]) {
                let c = assets.resolve(mercs2_player::state_table::TYPE_HUMAN_STATE_TABLE, w[1])?;
                let t = c
                    .map(|c| mercs2_player::state_table::HumanStateTable::parse(&c).map(std::sync::Arc::new))
                    .transpose()
                    .map_err(|e| format!("HumanStateTable 0x{:08X}: {e}", w[1]))?;
                tables.insert(w[1], t);
            }
            records.state_tables.insert(template, tables[&w[1]].clone());
        }
        let lookup =assets.resolve(TYPE_ANIMTABLE, ANIMLOOKUP)?.ok_or("AnimationLookup 0xE00B080C: in no open wad")?;
        let actions = assets.resolve(TYPE_ANIMTABLE, ACTIONTABLE)?.ok_or("ActionTable 0x6802C321: in no open wad")?;
        let vehicle_lookup = assets
            .resolve(TYPE_ANIMTABLE, VEHICLE_LOOKUP)?
            .ok_or("VehicleAnimationLookup 0x182624E1: in no open wad")?;
        let selector = AnimSelector::from_containers(&lookup, Some(&actions))?.with_vehicle_lookup(&vehicle_lookup)?;
        records.animation_lookup = Some(std::sync::Arc::new(selector));
        Ok(records)
    }

    /// The `_HumanPhysics` and `ControllerPlayer` records of the template named `name` (case
    /// insensitive, as the hero's template is named by the save). An error when no template has that
    /// name, when one of its keys carries neither record, or when two of its keys disagree.
    pub fn hero_records(&self, name: &str) -> Result<(mercs2_formats::human_physics::HumanPhysics, mercs2_formats::human_physics::ControllerPlayer), String> {
        let keys: Vec<u32> = self.names.iter().filter(|(_, n)| n.eq_ignore_ascii_case(name)).map(|(k, _)| *k).collect();
        if keys.is_empty() {
            return Err(format!("hero template {name:?}: no worldentity Name"));
        }
        let mut found = None;
        for k in keys {
            let human = *self.humans.get(&k).ok_or_else(|| format!("hero template {name:?} 0x{k:08X}: no _HumanPhysics record"))?;
            let controller = *self.player_controllers.get(&k).ok_or_else(|| format!("hero template {name:?} 0x{k:08X}: no ControllerPlayer record"))?;
            match found {
                Some((k0, h0, c0)) if (h0, c0) != (human, controller) => {
                    return Err(format!("hero template {name:?}: templates 0x{k0:08X} and 0x{k:08X} carry different records"));
                }
                _ => found = Some((k, human, controller)),
            }
        }
        let (_, human, controller) = found.expect("one key at least");
        Ok((human, controller))
    }

    /// An error when a key carries two `Name`, `NetCategoryInfo`, `Association` or `TerrainFade` records, a payload
    /// of another shape, or several archetype physics components.
    pub fn from_worldentity(we: &mercs2_formats::worldentity::WorldEntity) -> Result<TemplateRecords, String> {
        use mercs2_formats::worldentity::Payload;
        use std::collections::{BTreeMap, BTreeSet};
        let keys_of = |class: &str| -> BTreeSet<u32> { we.groups_of(class).flat_map(|c| c.records.iter().flat_map(|r| r.keys.iter().copied())).collect() };
        let mut names = Vec::new();
        let mut net_category = BTreeMap::new();
        let mut factions = BTreeMap::new();
        let mut localized_names = BTreeMap::new();
        let mut mixer_profiles = BTreeMap::new();
        let mut ai_words = BTreeMap::new();
        let mut ai_speeds = BTreeMap::new();
        let mut anchors = BTreeMap::new();
        let mut weapon_hints = BTreeMap::new();
        let mut relationships = Vec::new();
        let mut perceptions = BTreeMap::new();
        let mut vehicle_disguise_scales = BTreeMap::new();
        let mut ai_behaviors = BTreeMap::new();
        let mut cover_hints: BTreeMap<u32, Vec<crate::ai::cover::CoverHint>> = BTreeMap::new();
        let mut stimuli = BTreeMap::new();
        let mut stimulus_modifiers = BTreeMap::new();
        let mut labels: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        let mut object_scripts: BTreeMap<u32, ObjectScriptRecord> = BTreeMap::new();
        let mut terrain_fade = BTreeMap::new();
        let mut sphere_regions = BTreeMap::new();
        let mut circle_regions = BTreeMap::new();
        let mut line_region_rows = BTreeMap::new();
        let mut classes: BTreeMap<u32, Vec<&str>> = BTreeMap::new();
        for c in &we.components {
            for r in &c.records {
                for &k in &r.keys {
                    classes.entry(k).or_default().push(c.class.as_str());
                    let dup = match (c.class.as_str(), &r.payload) {
                        ("Name", Payload::Name { name, .. }) => {
                            names.push((k, name.clone()));
                            false
                        }
                        ("Name", Payload::NameHash(h)) => {
                            names.push((k, format!("0x{h:08X}")));
                            false
                        }
                        ("NetCategoryInfo", Payload::PackedU16(v)) => net_category.insert(k, *v).is_some(),
                        ("Association", Payload::Fixed(b)) if b.len() == 4 => factions.insert(k, u32::from_le_bytes([b[0], b[1], b[2], b[3]])).is_some(),
                        ("LocalizedName", Payload::Fixed(b)) if b.len() == 4 => localized_names.insert(k, u32::from_le_bytes([b[0], b[1], b[2], b[3]])).is_some(),
                        ("ModelMixerProfile", Payload::Fixed(b)) if b.len() == 4 => mixer_profiles.insert(k, u32::from_le_bytes([b[0], b[1], b[2], b[3]])).is_some(),
                        ("TerrainFade", Payload::Fixed(b)) if b.len() == 20 => {
                            let word = |i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
                            let fade = mercs2_formats::terrainmesh::TerrainFade {
                                global_start: word(0),
                                global_end: word(4),
                                detail_start: word(8),
                                detail_end: word(12),
                                detail_size: word(16),
                            };
                            terrain_fade.insert(k, fade).is_some()
                        }
                        ("SphereRegion", Payload::Fixed(b)) if b.len() == 4 => {
                            sphere_regions.insert(k, u32::from_le_bytes([b[0], b[1], b[2], b[3]])).is_some()
                        }
                        ("CircleRegion", Payload::Fixed(b)) if b.len() == 4 => {
                            circle_regions.insert(k, u32::from_le_bytes([b[0], b[1], b[2], b[3]])).is_some()
                        }
                        ("LineRegion", Payload::Fixed(b)) if b.len() == 4 => {
                            line_region_rows.insert(k, u32::from_le_bytes([b[0], b[1], b[2], b[3]])).is_some()
                        }
                        ("Ai", Payload::Fixed(b)) if b.len() == 48 => {
                            let (word, speeds) = ai_record(b);
                            ai_speeds.insert(k, speeds);
                            ai_words.insert(k, word).is_some()
                        }
                        ("Anchor", Payload::Fixed(b)) if b.len() == 16 => {
                            let mut w = [0u8; 16];
                            w.copy_from_slice(b);
                            anchors.insert(k, crate::ai::AnchorRecord::from_le(&w)).is_some()
                        }
                        ("WeaponHint", Payload::Fixed(b)) if b.len() == 52 => {
                            let mut w = [0u8; 52];
                            w.copy_from_slice(b);
                            weapon_hints.insert(k, crate::ai::fight::WeaponHint::from_le(&w)).is_some()
                        }
                        ("Relationship", Payload::Fixed(b)) if b.len() == 8 => {
                            relationships.push((k, u32::from_le_bytes([b[0], b[1], b[2], b[3]]), f32::from_le_bytes([b[4], b[5], b[6], b[7]])));
                            false
                        }
                        ("Perception", Payload::Fixed(b)) if b.len() == 20 => perceptions.insert(k, perception_record(b)).is_some(),
                        ("VehicleDisguiseScale", Payload::Fixed(b)) if b.len() == 12 => vehicle_disguise_scales.insert(k, vehicle_disguise_scale_record(b)).is_some(),
                        ("AiBehavior", Payload::Fixed(b)) if b.len() == 48 => {
                            let mut w = [0u8; 48];
                            w.copy_from_slice(b);
                            ai_behaviors.insert(k, crate::ai::AiBehavior::from_le(&w)).is_some()
                        }
                        ("CoverHintOffset", Payload::Fixed(b)) if b.len() == 64 => {
                            let mut w = [0u8; 64];
                            w.copy_from_slice(b);
                            cover_hints.entry(k).or_default().extend(crate::ai::cover::CoverHint::from_le(&w));
                            false
                        }
                        ("Stimulus", Payload::Fixed(b)) if b.len() == 12 => stimuli.insert(k, stimulus_record(b)).is_some(),
                        ("StimulusModifier", Payload::Fixed(b)) if b.len() == 24 => {
                            let mut words = [0u8; 24];
                            words.copy_from_slice(b);
                            stimulus_modifiers.insert(k, crate::ai::stimulus::Modifier::from_le(&words)).is_some()
                        }
                        ("ObjectScript", Payload::Fixed(b)) if b.len() == 8 => {
                            object_scripts.insert(k, ObjectScriptRecord::from_le(b));
                            false
                        }
                        ("Label", Payload::Fixed(b)) if b.len() == 4 => {
                            labels.entry(k).or_default().push(u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
                            false
                        }
                        ("Name" | "NetCategoryInfo" | "Association" | "ModelMixerProfile" | "TerrainFade" | "SphereRegion" | "CircleRegion" | "LineRegion" | "Ai" | "Anchor" | "Label" | "ObjectScript", p) => return Err(format!("template 0x{k:08X}: {} payload {p:?} is not the native layout", c.class)),
                        _ => false,
                    };
                    if dup {
                        return Err(format!("template 0x{k:08X}: two {} records", c.class));
                    }
                }
            }
        }
        let mut archetypes = BTreeMap::new();
        for (&k, cls) in &classes {
            let a = crate::game_world::unit_archetype(cls).map_err(|e| format!("template 0x{k:08X}: {e}"))?;
            if a != crate::spawn::Archetype::Prop {
                archetypes.insert(k, a);
            }
        }
        let mut terrain = keys_of("TerrainObject");
        terrain.extend(keys_of("LowResTerrainObject"));
        let mut physics: BTreeMap<u32, EntityPhysics> = BTreeMap::new();
        for (&k, cls) in &classes {
            let owner_components = owner_component_mask(cls.iter().copied());
            if owner_components != 0 {
                physics.entry(k).or_default().owner_components = owner_components;
            }
        }
        use mercs2_formats::physics_components as pc;
        for (k, v) in pc::template_prop_physics(we)? {
            physics.entry(k).or_default().prop = Some(v);
        }
        for (k, v) in pc::template_debris_mass(we)? {
            physics.entry(k).or_default().debris_mass = Some(v);
        }
        for (k, v) in pc::template_buoyancy(we)? {
            physics.entry(k).or_default().buoyancy = Some(v);
        }
        for (k, v) in pc::template_gravity_scale(we)? {
            physics.entry(k).or_default().gravity_scale = Some(v);
        }
        for (k, v) in pc::template_fake_continuous(we)? {
            physics.entry(k).or_default().fake_continuous = Some(v);
        }
        for (k, v) in pc::template_default_activator(we)? {
            physics.entry(k).or_default().default_activate = Some(v);
        }
        for (k, v) in pc::template_building_physics(we)? {
            physics.entry(k).or_default().building = Some(v);
        }
        for k in keys_of(pc::UNCRUSHABLE) {
            physics.entry(k).or_default().uncrushable = true;
        }
        use crate::combat::inventory::WeaponListener;
        let mut weapon_listeners: BTreeMap<u32, Vec<WeaponListener>> = BTreeMap::new();
        for (k, row) in crate::combat::stats::read_projectile_base(we)? {
            weapon_listeners
                .entry(k)
                .or_default()
                .push(WeaponListener::ProjectileBase { special_case_type: row.special_case_type, clip_size: row.clip_size });
        }
        for k in keys_of("WeaponThrown") {
            weapon_listeners.entry(k).or_default().push(WeaponListener::Thrown);
        }
        for k in keys_of("WeaponTrigger") {
            weapon_listeners.entry(k).or_default().push(WeaponListener::Trigger);
        }
        Ok(TemplateRecords {
            keys: classes.keys().copied().collect(),
            names,
            hibernation: mercs2_formats::hibernation_control::template_hibernation(we)?,
            models: mercs2_formats::model_name::template_model_names(we)?,
            tiny_geometry: keys_of("TinyGeometryObject"),
            health: mercs2_formats::health::template_health(we)?,
            lights: mercs2_formats::render_node::template_lights(we)?,
            light_scales: mercs2_formats::render_node::template_light_scales(we)?,
            light_animations: mercs2_formats::render_node::template_light_animations(we)?,
            flares: mercs2_formats::render_node::template_flares(we)?,
            net_category,
            archetypes,
            factions,
            localized_names,
            mixer_profiles,
            sphere_regions,
            circle_regions,
            line_region_rows,
            terrain,
            terrain_fade,
            seats: mercs2_formats::seat_link::template_seats(we)?,
            vehicle_parts: mercs2_formats::vehicle_part::template_vehicle_parts(we)?,
            boats: mercs2_formats::boat_physics::template_boat_physics(we)?,
            helis: mercs2_formats::heli_physics::template_heli_physics(we)?,
            cars: crate::havok::car_templates(we)?,
            tanks: mercs2_formats::tank_physics::template_tank_physics(we)?,
            physics,
            camera_presets: mercs2_formats::camera_car_preset::template_camera_car_presets(we)?,
            camera_turrets: mercs2_formats::camera_turret::template_camera_turrets(we)?,
            turrets: mercs2_formats::camera_turret::template_turrets(we)?,
            humans: mercs2_formats::human_physics::template_human_physics(we)?,
            player_controllers: mercs2_formats::human_physics::template_controller_players(we)?,
            melee_combatants: mercs2_formats::human_physics::template_melee_combatants(we)?,
            atmospheres: mercs2_formats::atmosphere_base::worldentity_atmosphere_bases(we)?,
            doors: mercs2_formats::bone_controllers::template_doors(we)?,
            door_couplings: mercs2_formats::bone_controllers::template_door_couplings(we)?,
            animation_responses: mercs2_formats::bone_controllers::template_animation_responses(we)?,
            local_rotations: mercs2_formats::bone_controllers::template_local_rotations(we)?,
            controller_classes: classes
                .iter()
                .filter_map(|(&k, cls)| match mercs2_formats::bone_controllers::class_mask(cls.iter().copied()) {
                    0 => None,
                    m => Some((k, m)),
                })
                .collect(),
            animation_sets: mercs2_formats::anim_select::human_animation_sets(we)?,
            ai_words,
            ai_speeds,
            anchors,
            weapon_hints,
            relationships,
            perceptions,
            vehicle_disguise_scales,
            ai_behaviors,
            cover_hints,
            stimuli,
            stimulus_modifiers,
            labels,
            object_scripts,
            animation_lookup: None,
            equipment_links: keys_of("EquipmentLink"),
            human_listeners: classes
                .iter()
                .filter(|(_, cls)| cls.contains(&"_HumanPhysics"))
                .map(|(&k, _)| {
                    let f = we.flags.iter().find(|f| f.key == k).ok_or_else(|| format!("human template 0x{k:08X} has no flgs record"))?;
                    Ok((k, crate::game_world::listeners_of_signature(&f.bits)))
                })
                .collect::<Result<_, String>>()?,
            animation_systems: mercs2_formats::unit_bundle::human_animation_system_records(we)?
                .into_iter()
                .map(|(k, w)| (k, [f32::from_bits(w[10]), f32::from_bits(w[11]), f32::from_bits(w[12])]))
                .collect(),
            state_tables: std::collections::BTreeMap::new(),
            weapons: crate::combat::WeaponTemplates::read(we)?,
            weapon_listeners,
            equipment_docks: crate::combat::stats::read_equipment_docks(we)?,
            weapon_ui: crate::combat::stats::read_weapon_ui(we)?,
            sound_effects: crate::combat::stats::read_sound_effects(we)?,
            homing_weapon: crate::combat::stats::read_homing_weapon_types(we)?,
            physical_links: mercs2_formats::physical_link::template_physical_links(we)?,
            entrance_links: mercs2_formats::entrance_link::template_entrance_links(we)?,
            entrance_parameters: mercs2_formats::entrance_link::template_entrance_parameters(we)?,
            entrance_to_seat: mercs2_formats::entrance_link::template_entrance_to_seat(we)?,
            rider_link_seeds: mercs2_formats::seat_link::template_rider_link_seeds(we)?,
            seat_link_seeds: mercs2_formats::seat_link::template_seat_link_seeds(we)?,
            equipment_link_seeds: mercs2_formats::seat_link::template_equipment_link_seeds(we)?,
            riders: mercs2_formats::seat_link::template_riders(we)?,
            signatures: we.flags.iter().map(|f| (f.key, f.bits.clone())).collect(),
            crashable: mercs2_formats::physics_components::template_crashable(we)?,
            road_rows: RoadRows::from_worldentity(we)?,
            road_slots: RoadSlots::from_worldentity(we)?,
        })
    }

    /// `template`'s rows of the `EquipmentLink` container `0xDF7A08` as the world load leaves them: its adds
    /// ([`Self::equipment_link_seeds`]) folded as `FUN_00649180` folds them (one row per sub-key, the `NAME`; a later add
    /// rewrites the record and keeps the first attached key), in dense order. The spawn worker's cursor on the template
    /// (`0x673DF7..0x673E64`, climb byte 1 from a template key, which never climbs) walks them in that order: on both
    /// captures every one of the 247 owners' walks is its dense order (`handoff/parity/ws-vehicles38/el_walk_order.txt`),
    /// and the rows the archive's adds fold to are the captured rows (test
    /// `the_equipment_link_seeds_are_the_captures_template_rows`).
    pub fn equipment_link_rows(&self, template: u32) -> Vec<mercs2_formats::seat_link::LinkSeed> {
        let mut rows: Vec<mercs2_formats::seat_link::LinkSeed> = Vec::new();
        for s in self.equipment_link_seeds.iter().filter(|s| s.owner == template) {
            match rows.iter_mut().find(|r| r.sub_key == s.sub_key) {
                Some(r) => r.record.clone_from(&s.record),
                None => rows.push(s.clone()),
            }
        }
        rows
    }
}

/// What an entity's physics components give its owner: the rows the owner's construction looks up by
/// the entity's guid, each the entity's own or else its template's (`Transform.Parent`), as the lookup
/// `FUN_005857E0` falls back ([buoyancy action spec](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/buoyancy_action_spec.md)
/// §3.5).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EntityPhysics {
    /// Bit k set: the entity or its template carries a record of
    /// `mercs2_formats::physics_components::OWNER_COMPONENTS[k]`, the component whose Activate builds
    /// its owner (spec §3.8).
    pub owner_components: u16,
    /// `_PropPhysics`.
    pub prop: Option<mercs2_formats::physics_components::PropPhysics>,
    /// `_DebrisPhysics`' `Mass`, the template's.
    pub debris_mass: Option<f32>,
    /// `Buoyancy`.
    pub buoyancy: Option<mercs2_formats::physics_components::Buoyancy>,
    /// `PhysicsPropertyGravityScaler`.
    pub gravity_scale: Option<f32>,
    /// `PhysicsPropertyFakeContinuous`' `TYPE`.
    pub fake_continuous: Option<u32>,
    /// `PhysicsDefaultActivator`.
    pub default_activate: Option<u8>,
    /// `_BuildingPhysics`.
    pub building: Option<mercs2_formats::physics_components::BuildingPhysics>,
    /// `PhysicsPropertyUncrushable`: the entity or its template carries a row, which is all the lookup
    /// `0x5857E0(0x17BC098, guid)` of the owner's vtable `+0xB4` (`0x433820`) asks (the container's flag word
    /// `[0x17BC0A0]` has bit 3 clear, 0 in both captures: a miss of the entity's own row falls back to its
    /// template).
    pub uncrushable: bool,
}

impl EntityPhysics {
    /// An entity's own rows over its template's: each row the entity's when it has one, the owner
    /// components of both.
    pub fn over(self, template: Option<&EntityPhysics>) -> EntityPhysics {
        let Some(t) = template else { return self };
        EntityPhysics {
            owner_components: self.owner_components | t.owner_components,
            prop: self.prop.or(t.prop),
            debris_mass: self.debris_mass.or(t.debris_mass),
            buoyancy: self.buoyancy.or(t.buoyancy),
            gravity_scale: self.gravity_scale.or(t.gravity_scale),
            fake_continuous: self.fake_continuous.or(t.fake_continuous),
            default_activate: self.default_activate.or(t.default_activate),
            building: self.building.or(t.building),
            uncrushable: self.uncrushable || t.uncrushable,
        }
    }

    /// The owner components the entity carries, by class name.
    pub fn owner_classes(&self) -> Vec<&'static str> {
        mercs2_formats::physics_components::OWNER_COMPONENTS.iter().enumerate().filter(|(k, _)| self.owner_components >> k & 1 == 1).map(|(_, c)| *c).collect()
    }
}

/// The [`EntityPhysics::owner_components`] bits of the component classes `classes`.
fn owner_component_mask<'a>(classes: impl Iterator<Item = &'a str>) -> u16 {
    let mut mask = 0;
    for c in classes {
        if let Some(k) = mercs2_formats::physics_components::OWNER_COMPONENTS.iter().position(|x| *x == c) {
            mask |= 1 << k;
        }
    }
    mask
}

/// What makes a placed entity's render node when its activation completes — the source of the sphere
/// its grid entry is re-celled with ([`docs/reverse_engineer/hibernation_grid.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/hibernation_grid.md) §2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NodeSource {
    /// No node: the re-cell writes the bare position and base 0 (TerrainObject and every entity
    /// without one of the components below).
    None,
    /// The ModelName listener's node: the `INFO` sphere with `TinyGeometryObject`, else the posed box.
    Model { model: u32, tiny_geometry: bool },
    /// The LowResTerrainObject listener's node: the tile's `BNDS` sphere.
    LowResTile(u32),
    /// The LightObject listener's node.
    Light(mercs2_formats::placement::LightObject, mercs2_formats::render_node::LightScales),
}

/// One placed entity — a `Transform` record of a placement block — as the hibernation grid and the
/// activation executor see it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedObject {
    pub key: u32,
    pub pos: [f32; 3],
    pub quat: [f32; 4],
    /// `Transform.Parent`, 0 for none.
    pub parent: u32,
    /// Its own `HibernationControl`.
    pub own_hibernation: Option<mercs2_formats::hibernation_control::HibernationControl>,
    /// Its own, else its template's.
    pub hibernation: Option<mercs2_formats::hibernation_control::HibernationControl>,
    /// Its own `ObjectScript`, else its template's (`0x6654B0`'s climb).
    pub object_script: Option<ObjectScriptRecord>,
    /// Its `TerrainObject` terrainmesh.
    pub terrain_mesh: Option<u32>,
    /// It has a `TerrainObject` or `LowResTerrainObject` record.
    pub terrain: bool,
    /// Its `LowResTerrainObject` tile mesh.
    pub low_res_mesh: Option<u32>,
    /// Its `ScrubObject` ground cover.
    pub scrub: Option<u32>,
    /// Registered static ([`mercs2_formats::placement::PlacedEntity::is_static`]).
    pub is_static: bool,
    /// The placement's Transform flags bits 0..4 under their SceneObject row meaning: bits 0..3 are the row's `+0x1A`
    /// high nibble, bit 4 the row's `+0x1B` bit 0 (`FUN_0063D7C0`, `0x63D889..0x63D8EE`; the reader's own answer). A
    /// runtime spawn has none: the spawn worker (`FUN_00673070`) writes `+0x1A` bit 2 and `+0x1B` = `0x40` only
    /// (`0x6730AB`, `0x673145`), so its value is 0.
    pub flags: u8,
    /// Its own `ModelName`, else its template's.
    pub model: Option<u32>,
    /// What makes its render node.
    pub node: NodeSource,
    /// The archetype its template gives it: a runtime spawn's template, a placed entity's
    /// `Transform.Parent`.
    pub archetype: crate::spawn::Archetype,
    /// Its template's `Association`, 0 for none.
    pub faction: u32,
    /// A runtime spawn (`Pg.Spawn`), not an entity a layer placed.
    pub runtime: bool,
    /// `SceneObject+0x1B` bit 7, which the spawn worker sets from its `flags` bit 2
    /// (`0x67482D..0x67484C`; the population's spawns): the ModelName listener's complete appends
    /// the entity to the 0.75 s activation fade-in (`FUN_00500730` at `0x6698AD`). False for a placed
    /// entity.
    pub fade_in: bool,
    /// Its physics components' rows, its own over its template's.
    pub physics: EntityPhysics,
    /// Its own `Health` `+0`, else its template's ([`mercs2_formats::health`]).
    pub health: Option<f32>,
    /// The `Equipment` row (`0x017BCDB8`) it answers: its own, else its template's (`FUN_005857E0`'s slow path
    /// `FUN_00649C00`, the container's `[+0x08]` bit 3 clear). A runtime spawn has no own row (only the COMP
    /// loaders write the container), so its template's.
    pub equipment: Option<crate::combat::stats::EquipmentRecord>,
}

/// The one render-node source an entity has ([`docs/reverse_engineer/hibernation_grid.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/hibernation_grid.md) §2): its
/// model, its low-res tile or its light; a terrain tile has none here. More than one is an error.
fn node_source(
    key: u32,
    model: Option<u32>,
    tiny_geometry: bool,
    low_res: Option<u32>,
    light: Option<(mercs2_formats::placement::LightObject, mercs2_formats::render_node::LightScales)>,
    terrain: Option<u32>,
) -> Result<NodeSource, String> {
    let mut sources = Vec::new();
    if let Some(m) = model {
        sources.push(NodeSource::Model { model: m, tiny_geometry });
    }
    if let Some(t) = low_res {
        sources.push(NodeSource::LowResTile(t));
    }
    if let Some((l, s)) = light {
        sources.push(NodeSource::Light(l, s));
    }
    if sources.len() > 1 || (terrain.is_some() && !sources.is_empty()) {
        return Err(format!("entity 0x{key:08X}: more than one render-node source ({sources:?}, terrainmesh {terrain:?})"));
    }
    Ok(sources.pop().unwrap_or(NodeSource::None))
}

impl PlacedObject {
    /// Its grid registration (`FUN_00516280`): `HibernationControl` own → template → defaults; static
    /// unless terrain or Transform flag bit 9; a `TerrainObject` registers with base 10000.
    pub fn registration(&self) -> mercs2_core::hibernation::Registration {
        use mercs2_core::hibernation::{Registration, DEFAULT_DISTANCE, DEFAULT_RINGS};
        let (distance, rings) = self.hibernation.map_or((DEFAULT_DISTANCE, DEFAULT_RINGS), |h| (h.distance, h.rings()));
        Registration {
            key: self.key,
            position: self.pos,
            distance,
            rings,
            base: if self.terrain_mesh.is_some() { 10_000 } else { 0 },
            is_static: self.is_static,
        }
    }
}

impl PlacedObject {
    /// Its registration after an activation completes: the SetTransform re-cell (`0x518140` →
    /// `FUN_00515F60` → `FUN_00516F00`) moves the quantiser's input to pos + R(q)·centre (the
    /// SceneObject's i16 quaternion) and sets `base` = cvtt(radius) when `node` is its render node's
    /// sphere; without a node, the bare position and `base` 0. `rot` is the row's stored i16 rotation
    /// ([`mercs2_core::GuidMap::scene_rotation`]; a loaded row's is `scene_object_quat` of its placement).
    pub fn activated_registration(&self, rot: [i16; 4], node: Option<mercs2_formats::render_node::Sphere>) -> mercs2_core::hibernation::Registration {
        use mercs2_core::hibernation::node_input;
        let mut r = self.registration();
        r.base = 0;
        if let Some((centre, radius)) = node {
            r.position = node_input(self.pos, rot, centre);
            r.base = radius as i32 as u16;
        }
        r
    }
}

/// Render-node spheres of placed entities, computed from the shipped assets and cached by source.
#[derive(Default)]
pub struct NodeSpheres {
    cache: std::collections::HashMap<(u32, u32, bool), mercs2_formats::render_node::Sphere>,
}

impl NodeSpheres {
    /// Keep a sphere read elsewhere, so [`Self::sphere`] need not read it again. The cache key is the
    /// source's asset: a source with no asset has nothing to keep.
    pub fn remember(&mut self, source: NodeSource, sphere: Option<mercs2_formats::render_node::Sphere>) {
        let NodeSource::Model { model, tiny_geometry } = source else { return };
        if let Some(s) = sphere {
            self.cache.insert((wad::MODEL_TYPE_HASH, model, tiny_geometry), s);
        }
    }

    /// The sphere of the node `source` makes; `None` for no node.
    pub fn sphere(&mut self, w: &mut wad::Wad, source: NodeSource) -> Result<Option<mercs2_formats::render_node::Sphere>, String> {
        use mercs2_formats::render_node::{activation_enable, info_sphere, light_sphere, posed_sphere};
        let k = match source {
            NodeSource::None => return Ok(None),
            NodeSource::Light(light, scales) => return light_sphere(&light, scales).map(Some),
            NodeSource::Model { model, tiny_geometry } => (wad::MODEL_TYPE_HASH, model, tiny_geometry),
            NodeSource::LowResTile(mesh) => (mercs2_formats::types::TYPE_HASH_LOWRES_TERRAIN, mesh, false),
        };
        if let Some(&s) = self.cache.get(&k) {
            return Ok(Some(s));
        }
        let (ty, hash, tiny) = k;
        let s = if ty == wad::MODEL_TYPE_HASH {
            let c = wad::extract_container(w, hash)?;
            if tiny { info_sphere(&c) } else { activation_enable(&c).and_then(|en| posed_sphere(&c, &en)) }.map_err(|e| format!("model 0x{hash:08X}: {e}"))?
        } else {
            let c = wad::extract_container_typed(w, hash, ty)?;
            mercs2_formats::terrain::lowres_tile_sphere(&c).map_err(|e| format!("low-res tile 0x{hash:08X}: {e}"))?
        };
        self.cache.insert(k, s);
        Ok(Some(s))
    }
}

/// An `Ai` record (48 bytes): word 0 and how fast its people go.
fn ai_record(b: &[u8]) -> (i32, crate::ai::place::Speeds) {
    let word = |i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let speeds = crate::ai::place::Speeds { after: word(0x18), fight: word(0x1C), hurries: word(0x20), wary: word(0x08), skill: crate::ai::fight::Skill { steady: word(0x0C), unfair: word(0x10) } };
    (i32::from_le_bytes([b[0], b[1], b[2], b[3]]), speeds)
}

/// A `Perception` record (20 bytes): `Vision`, `Hearing`, `VisionFOV`.
fn perception_record(b: &[u8]) -> [f32; 3] {
    let word = |i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    [word(0), word(4), word(12)]
}

/// A `VehicleDisguiseScale` record (12 bytes, `0x6413F0`'s stride `0xC`, a raw copy): the three floats `0x6AC440` and
/// `0x6AC550` read at `+0/+4/+8` (`InvestigationDistance`, `GainTime`, `LoseTime`).
fn vehicle_disguise_scale_record(b: &[u8]) -> [f32; 3] {
    let word = |i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    [word(0), word(4), word(8)]
}

/// A `Stimulus` record (12 bytes): `Visibility`, `Audibility`.
fn stimulus_record(b: &[u8]) -> [f32; 2] {
    let word = |i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    [word(0), word(4)]
}

/// The records of the human and AI classes a placed entity carries itself, which `FUN_005857E0` answers before its
/// template's (the slow path `FUN_00649C00` climbs to the template only for a key with no row of its own). Read from the
/// placement block's rows, whose payload is the container's record ([`placed_human_records`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OwnHumanRecords {
    /// `Ai`: word 0 and the speeds.
    pub ai: Option<(i32, crate::ai::place::Speeds)>,
    pub anchor: Option<crate::ai::AnchorRecord>,
    pub ai_behavior: Option<crate::ai::AiBehavior>,
    pub perception: Option<[f32; 3]>,
    pub vehicle_disguise_scale: Option<[f32; 3]>,
    pub stimulus: Option<[f32; 2]>,
    pub stimulus_modifier: Option<crate::ai::stimulus::Modifier>,
    /// `Association`, raw.
    pub association: Option<u32>,
    pub localized_name: Option<u32>,
    /// `Label` rows in data order (the inherit walk `0x6499F0(0xDF8108, 1, 1)` reads these before the template's).
    pub labels: Vec<u32>,
    pub human_physics: Option<mercs2_formats::human_physics::HumanPhysics>,
}

/// Every placed entity's own [`OwnHumanRecords`] of a placement block, by key (only entities with any). A class whose
/// stored record is not the container's size, or a key with two records of a one-record class, is an error.
pub fn placed_human_records(block: &[u8]) -> Result<std::collections::HashMap<u32, OwnHumanRecords>, String> {
    use mercs2_formats::placement::component_payloads;
    let mut out: std::collections::HashMap<u32, OwnHumanRecords> = std::collections::HashMap::new();
    let rows = |class: &str, size: usize| -> Result<Vec<(u32, Vec<u8>)>, String> {
        let rows = component_payloads(block, class)?;
        if let Some((k, p)) = rows.iter().find(|(_, p)| p.len() != size) {
            return Err(format!("placed entity 0x{k:08X}: its {class} record is {} bytes, not the container's {size}", p.len()));
        }
        Ok(rows)
    };
    fn one<T>(slot: &mut Option<T>, v: T, class: &str, k: u32) -> Result<(), String> {
        if slot.replace(v).is_some() {
            return Err(format!("placed entity 0x{k:08X} has two {class} records"));
        }
        Ok(())
    }
    let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    for (k, b) in rows("Ai", 48)? {
        one(&mut out.entry(k).or_default().ai, ai_record(&b), "Ai", k)?;
    }
    for (k, b) in rows("Anchor", 16)? {
        let mut w = [0u8; 16];
        w.copy_from_slice(&b);
        one(&mut out.entry(k).or_default().anchor, crate::ai::AnchorRecord::from_le(&w), "Anchor", k)?;
    }
    for (k, b) in rows("AiBehavior", 48)? {
        let mut w = [0u8; 48];
        w.copy_from_slice(&b);
        one(&mut out.entry(k).or_default().ai_behavior, crate::ai::AiBehavior::from_le(&w), "AiBehavior", k)?;
    }
    for (k, b) in rows("Perception", 20)? {
        one(&mut out.entry(k).or_default().perception, perception_record(&b), "Perception", k)?;
    }
    for (k, b) in rows("VehicleDisguiseScale", 12)? {
        one(&mut out.entry(k).or_default().vehicle_disguise_scale, vehicle_disguise_scale_record(&b), "VehicleDisguiseScale", k)?;
    }
    for (k, b) in rows("Stimulus", 12)? {
        one(&mut out.entry(k).or_default().stimulus, stimulus_record(&b), "Stimulus", k)?;
    }
    for (k, b) in rows("StimulusModifier", 24)? {
        let mut w = [0u8; 24];
        w.copy_from_slice(&b);
        one(&mut out.entry(k).or_default().stimulus_modifier, crate::ai::stimulus::Modifier::from_le(&w), "StimulusModifier", k)?;
    }
    for (k, b) in rows("Association", 4)? {
        one(&mut out.entry(k).or_default().association, word(&b), "Association", k)?;
    }
    for (k, b) in rows("LocalizedName", 4)? {
        one(&mut out.entry(k).or_default().localized_name, word(&b), "LocalizedName", k)?;
    }
    for (k, b) in rows("Label", 4)? {
        out.entry(k).or_default().labels.push(word(&b));
    }
    for (k, h) in mercs2_formats::human_physics::placed_human_physics(block)? {
        one(&mut out.entry(k).or_default().human_physics, h, "_HumanPhysics", k)?;
    }
    Ok(out)
}

/// Every placed entity of the loaded layers, by key, in load order.
#[derive(Default)]
pub struct PlacedCatalog {
    objects: std::collections::HashMap<u32, PlacedObject>,
    order: Vec<u32>,
    /// The bone-controller and AnimationResponse records a placed entity carries itself.
    own_records: std::collections::HashMap<u32, mercs2_formats::bone_controllers::OwnRecords>,
    /// The `PhysicsPropertyCrashable` rows a placed entity carries itself, in data order.
    own_crashable: std::collections::HashMap<u32, Vec<mercs2_formats::physics_components::Crashable>>,
    /// The human and AI records a placed entity carries itself ([`placed_human_records`]).
    own_human: std::collections::HashMap<u32, OwnHumanRecords>,
    /// The runtime spawns whose render node is a light ([`NodeSource::Light`]), in key order: the lights of
    /// spawned and attached entities, which a layer's lights (`add_block`) do not hold.
    runtime_lights: std::collections::BTreeSet<u32>,
    /// The `FlareObject` row of every catalogued entity that has one, its own else its template's. The flare
    /// node is made at activation (`0x66D8F0`) as a scene node of its own beside the entity's render node, so
    /// an entity with a model or a light can have one too.
    flares: std::collections::BTreeMap<u32, mercs2_formats::render_node::FlareObject>,
}

impl PlacedCatalog {
    /// Add every placed entity of one layer container (or a whole placement block) and return their
    /// keys in data order. A key already in the catalog is overwritten in place, as retail's container
    /// add is set-or-overwrite (`FUN_0064A600`; PROVEN for RuntimeLayerId, INFERRED for the rest —
    /// [`docs/reverse_engineer/layer_load_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/layer_load_code_map.md) §2). An entity with two node sources, or a placed
    /// `LightAnimation` (only templates carry one), is an error.
    pub fn add_block(&mut self, block: &[u8], templates: &TemplateRecords) -> Result<Vec<u32>, String> {
        use mercs2_formats::placement::{component_keys, load_scrub_placements, load_terrain_tiles, placed_entities, placed_light_objects};
        let own_hib = mercs2_formats::hibernation_control::placed_hibernation(block)?;
        let own_script: std::collections::HashMap<u32, ObjectScriptRecord> = mercs2_formats::placement::component_rows(block, "ObjectScript")?
            .into_iter()
            .map(|(k, w)| match w.as_slice() {
                [script, param] => Ok((k, ObjectScriptRecord { script: *script, param: *param as i32 })),
                other => Err(format!("placed entity 0x{k:08X}: its ObjectScript record holds {} words, not 2", other.len())),
            })
            .collect::<Result<_, String>>()?;
        let own_model = mercs2_formats::model_name::placed_model_names(block)?;
        let own_tiny = component_keys(block, "TinyGeometryObject")?;
        let own_light = placed_light_objects(block)?;
        let own_flare = mercs2_formats::render_node::placed_flares(block)?;
        if let Some(k) = component_keys(block, "LightAnimation")?.into_iter().next() {
            return Err(format!("placed entity 0x{k:08X} has its own LightAnimation, which is not handled"));
        }
        let terrain_mesh: std::collections::HashMap<u32, u32> =
            load_terrain_tiles(block)?.into_iter().map(|t| (t.key, t.terrainmesh_hash)).collect();
        let scrub: std::collections::HashMap<u32, u32> =
            load_scrub_placements(block)?.into_iter().map(|s| (s.key, s.scrub_hash)).collect();
        use mercs2_formats::physics_components as pc;
        let own_owner = mercs2_formats::placement::component_keys_of(block, &pc::OWNER_COMPONENTS)?;
        let (own_prop, own_buoyancy, own_gravity, own_activator) = (pc::placed_prop_physics(block)?, pc::placed_buoyancy(block)?, pc::placed_gravity_scale(block)?, pc::placed_default_activator(block)?);
        let own_fake = pc::placed_fake_continuous(block)?;
        let own_building = pc::placed_building_physics(block)?;
        let mut own_records = mercs2_formats::bone_controllers::placed_own_records(block)?;
        let mut own_crashable = pc::placed_crashable(block)?;
        let mut own_human = placed_human_records(block)?;
        let own_uncrushable = component_keys(block, pc::UNCRUSHABLE)?;
        let own_health = mercs2_formats::health::placed_health(block)?;
        let own_equipment = crate::combat::stats::read_placed_equipment(block)?;
        let ents = placed_entities(block)?;
        for e in &ents {
            match own_records.remove(&e.key) {
                Some(r) => self.own_records.insert(e.key, r),
                None => self.own_records.remove(&e.key),
            };
            match own_crashable.remove(&e.key) {
                Some(r) => self.own_crashable.insert(e.key, r),
                None => self.own_crashable.remove(&e.key),
            };
            match own_human.remove(&e.key) {
                Some(r) => self.own_human.insert(e.key, r),
                None => self.own_human.remove(&e.key),
            };
            let own_physics = EntityPhysics {
                debris_mass: None,
                owner_components: own_owner.iter().enumerate().fold(0, |m, (k, keys)| if keys.contains(&e.key) { m | 1 << k } else { m }),
                prop: own_prop.get(&e.key).copied(),
                buoyancy: own_buoyancy.get(&e.key).copied(),
                gravity_scale: own_gravity.get(&e.key).copied(),
                fake_continuous: own_fake.get(&e.key).copied(),
                default_activate: own_activator.get(&e.key).copied(),
                building: own_building.get(&e.key).copied(),
                uncrushable: own_uncrushable.contains(&e.key),
            };
            let own_hibernation = own_hib.get(&e.key).copied();
            // A `Model` of 0 is no model: the ModelName activation requests nothing for it (`0x669633`).
            let model = own_model.get(&e.key).or_else(|| templates.models.get(&e.parent)).copied().filter(|&m| m != 0);
            let light = own_light.get(&e.key).or_else(|| templates.lights.get(&e.parent)).copied();
            let terrain = terrain_mesh.get(&e.key).copied();
            if scrub.contains_key(&e.key) && (model.is_some() || terrain.is_some()) {
                return Err(format!("placed entity 0x{:08X} has a ScrubObject and another visual, which is not handled", e.key));
            }
            let tiny = own_tiny.contains(&e.key) || templates.tiny_geometry.contains(&e.parent);
            let node = node_source(e.key, model, tiny, e.low_res_mesh, light.map(|l| (l, templates.light_scales.get(&e.parent).copied().unwrap_or_default())), terrain)?;
            let replaced = self.objects.insert(e.key, PlacedObject {
                key: e.key,
                pos: e.pos,
                quat: e.quat,
                parent: e.parent,
                own_hibernation,
                hibernation: own_hibernation.or_else(|| templates.hibernation.get(&e.parent).copied()),
                object_script: own_script.get(&e.key).or_else(|| templates.object_scripts.get(&e.parent)).copied(),
                terrain_mesh: terrain,
                terrain: e.terrain,
                low_res_mesh: e.low_res_mesh,
                scrub: scrub.get(&e.key).copied(),
                is_static: e.is_static(),
                flags: (e.flags & 0x1F) as u8,
                model,
                node,
                archetype: templates.archetypes.get(&e.parent).copied().unwrap_or(crate::spawn::Archetype::Prop),
                faction: templates.factions.get(&e.parent).copied().unwrap_or(0),
                runtime: false,
                fade_in: false,
                physics: own_physics.over(templates.physics.get(&e.parent)),
                health: own_health.get(&e.key).or_else(|| templates.health.get(&e.parent)).copied(),
                equipment: own_equipment.get(&e.key).or_else(|| templates.weapons.equipment.get(&e.parent)).copied(),
            });
            match own_flare.get(&e.key).or_else(|| templates.flares.get(&e.parent)) {
                Some(row) => self.flares.insert(e.key, *row),
                None => self.flares.remove(&e.key),
            };
            if replaced.is_none() {
                self.order.push(e.key);
            }
        }
        Ok(ents.iter().map(|e| e.key).collect())
    }

    /// Test seam: set or cut the `Health` row (`+0`) of a catalogued key, so a test can build a key with no row.
    #[cfg(test)]
    pub fn set_health_for_test(&mut self, key: u32, health: Option<f32>) {
        if let Some(o) = self.objects.get_mut(&key) {
            o.health = health;
        }
    }

    /// Test seam: the nonzero models of the catalogued keys, in key order, so a test can find a model of a given kind.
    #[cfg(test)]
    pub fn models_for_test(&self) -> Vec<u32> {
        let mut keys: Vec<u32> = self.objects.keys().copied().collect();
        keys.sort_unstable();
        keys.iter().filter_map(|k| self.objects.get(k).and_then(|o| o.model)).filter(|&m| m != 0).collect()
    }

    /// Give the spawned `key` the model `model` in place of its template's (the spawn record's `+0x10`, `0x004B6A70`).
    pub fn dress(&mut self, key: u32, model: u32) -> Result<PlacedObject, String> {
        let o = self.objects.get_mut(&key).ok_or_else(|| format!("0x{key:08X} is to wear model 0x{model:08X}, but it is not catalogued"))?;
        o.model = Some(model);
        o.node = node_source(key, Some(model), false, None, None, None)?;
        Ok(*o)
    }

    /// Add a runtime spawn of `template` as key `key` (the spawn worker `FUN_00673070`): its template's
    /// model, light, `HibernationControl`, archetype and faction, and the fade-in bit the spawn's
    /// flags set ([`PlacedObject::fade_in`]). An error for a terrain template, whose spawn is not
    /// modelled.
    pub fn add_spawn(&mut self, key: u32, template: u32, pos: [f32; 3], quat: [f32; 4], is_static: bool, fade_in: bool, templates: &TemplateRecords) -> Result<PlacedObject, String> {
        if templates.terrain.contains(&template) {
            return Err(format!("spawn of template 0x{template:08X}: it carries a TerrainObject or LowResTerrainObject, whose spawn is not modelled"));
        }
        let model = templates.models.get(&template).copied().filter(|&m| m != 0);
        let light = templates.lights.get(&template).map(|&l| (l, templates.light_scales.get(&template).copied().unwrap_or_default()));
        let o = PlacedObject {
            key,
            pos,
            quat,
            parent: template,
            own_hibernation: None,
            hibernation: templates.hibernation.get(&template).copied(),
            object_script: templates.object_scripts.get(&template).copied(),
            terrain_mesh: None,
            terrain: false,
            low_res_mesh: None,
            scrub: None,
            is_static,
            flags: 0,
            model,
            node: node_source(key, model, templates.tiny_geometry.contains(&template), None, light, None)?,
            archetype: templates.archetypes.get(&template).copied().unwrap_or(crate::spawn::Archetype::Prop),
            faction: templates.factions.get(&template).copied().unwrap_or(0),
            runtime: true,
            fade_in,
            physics: templates.physics.get(&template).copied().unwrap_or_default(),
            health: templates.health.get(&template).copied(),
            equipment: templates.weapons.equipment.get(&template).copied(),
        };
        if self.objects.insert(key, o).is_some() {
            return Err(format!("spawn key 0x{key:08X} is already catalogued"));
        }
        self.order.push(key);
        if matches!(o.node, NodeSource::Light(..)) {
            self.runtime_lights.insert(key);
        }
        if let Some(row) = templates.flares.get(&template) {
            self.flares.insert(key, *row);
        }
        Ok(o)
    }

    /// Set a catalogued entity's transform (the SceneObject row a SetTransform wrote).
    pub fn set_transform(&mut self, key: u32, pos: [f32; 3], quat: [f32; 4]) {
        if let Some(o) = self.objects.get_mut(&key) {
            o.pos = pos;
            o.quat = quat;
        }
    }

    /// Remove placed entities.
    pub fn remove(&mut self, keys: &[u32]) {
        let gone: std::collections::HashSet<u32> = keys.iter().copied().filter(|k| self.objects.remove(k).is_some()).collect();
        self.order.retain(|k| !gone.contains(k));
        self.runtime_lights.retain(|k| !gone.contains(k));
        self.flares.retain(|k, _| !gone.contains(k));
        self.own_records.retain(|k, _| !gone.contains(k));
        self.own_crashable.retain(|k, _| !gone.contains(k));
        self.own_human.retain(|k, _| !gone.contains(k));
    }

    /// The human and AI records `key` carries itself ([`OwnHumanRecords`]); `None` for a key with none (a runtime spawn
    /// has none: only the COMP loaders write own rows).
    pub fn own_human(&self, key: u32) -> Option<&OwnHumanRecords> {
        self.own_human.get(&key)
    }

    /// The `PhysicsPropertyCrashable` rows of `key` in the order the cursor `0x6499F0` with its climb byte set
    /// walks them (the property writer `0x432060`'s lookup `0x649440`): `key`'s own rows, then, at their end
    /// (`0x649AF5`–`0x649B20`: the row's `SceneObject` parent, container `0x17C02D8` `+0x14`), its template's
    /// rows whose `NAME` no earlier row had (`0x649B44`–`0x649B76`). The template's rows are the worldentity's
    /// records of that key ([`TemplateRecords::crashable`]); a climb past the template is not modelled (the
    /// MM capture's gate, `havok::tests`, holds with one). A key the catalog does not hold is an error.
    pub fn crashable(&self, key: u32, templates: &TemplateRecords) -> Result<Vec<mercs2_formats::physics_components::Crashable>, String> {
        let o = self.objects.get(&key).ok_or_else(|| format!("0x{key:08X}: its PhysicsPropertyCrashable rows are asked for, but it is not catalogued"))?;
        let mut rows = self.own_crashable.get(&key).cloned().unwrap_or_default();
        for r in templates.crashable.get(&o.parent).map_or(&[][..], Vec::as_slice) {
            if !rows.iter().any(|s| s.name == r.name) {
                rows.push(*r);
            }
        }
        Ok(rows)
    }

    /// The records `key`'s bone controllers and clip responses are built from
    /// ([`mercs2_formats::bone_controllers::EntityRecords`]): its own, class by class, else its
    /// template's (`Transform.Parent`; a runtime spawn's template).
    pub fn entity_records(&self, key: u32, templates: &TemplateRecords) -> Option<mercs2_formats::bone_controllers::EntityRecords> {
        let o = self.objects.get(&key)?;
        let own = self.own_records.get(&key).cloned().unwrap_or_default();
        Some(own.over(templates.controller_classes.get(&o.parent).copied().unwrap_or(0), templates.doors.get(&o.parent), templates.door_couplings.get(&o.parent), templates.animation_responses.get(&o.parent), templates.local_rotations.get(&o.parent)))
    }

    pub fn get(&self, key: u32) -> Option<&PlacedObject> {
        self.objects.get(&key)
    }

    /// The global `[0x245FAD4]` that `0x4089F0` reads (its body `0x408A08..0x408A33` ANDs it with the row's `+0x1B` at
    /// `0x408A14`): 0x3F in three of the five captures (flying-winch, mid-mission and jacket), 0 in the other two
    /// (new-game and clean-load). The port holds 0x3F, the mid-mission value; its store is not found in the exe. The
    /// code that packs the row's `+0x1B` byte masks it with `0x703BE9 and ecx,0x3f` (bytes `83 e1 3f`, in `0x703BD0`):
    /// that is a different mask with the same value, and it is the cite for 0x3F only, not for the global `0x4089F0` reads.
    pub const ROW_1B_MASK: u8 = 0x3F;

    /// `0x006B2EC0` on a key: the placement's flags bits 0..3 are not 0, the row's `+0x1A` high nibble that `0x703BD0`
    /// packs (`0x63D7C0` spreads the Transform flags into the row). A key with no catalogued placement answers false.
    pub fn placed_nibble(&self, key: u32) -> bool {
        self.get(key).is_some_and(|o| o.flags & 0xF != 0)
    }

    /// `0x006CF4A0` on a key: `0x4089F0` answers bit 0 of the row's `+0x1B` ANDed with the mask `[0x245FAD4]`
    /// (`0x408A08..0x408A33`). A placed key's `+0x1B` bit 0 is the placement's flags bit 4 ([`PlacedObject::flags`]). The
    /// mask is [`ROW_1B_MASK`] (0x3F, the value and its evidence are there): with 0 the answer would be false, as in the
    /// new-game and clean-load captures. A key with no placement answers false.
    pub fn placed_bit4(&self, key: u32) -> bool {
        self.get(key).is_some_and(|o| o.flags & 0x10 != 0 && Self::ROW_1B_MASK & 1 != 0)
    }

    /// Move `key`'s catalogued place (the frame its bodies go into the Havok world at). `false` for a key not catalogued.
    pub fn set_place(&mut self, key: u32, pos: [f32; 3], quat: [f32; 4]) -> bool {
        self.objects.get_mut(&key).map(|o| (o.pos, o.quat) = (pos, quat)).is_some()
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// In load order.
    pub fn iter(&self) -> impl Iterator<Item = &PlacedObject> + '_ {
        self.order.iter().map(|k| &self.objects[k])
    }

    /// The runtime spawns whose render node is a light, in key order (the set [`Self::add_spawn`] keeps).
    pub fn runtime_lights(&self) -> impl Iterator<Item = &PlacedObject> + '_ {
        self.runtime_lights.iter().map(|k| &self.objects[k])
    }

    /// Every catalogued entity with a `FlareObject` row, in key order.
    pub fn flares(&self) -> impl Iterator<Item = (u32, &mercs2_formats::render_node::FlareObject)> + '_ {
        self.flares.iter().map(|(k, row)| (*k, row))
    }
}

/// The asset type of a layer (`pandemic_hash_m2("layer")`).
pub const LAYER_TYPE_HASH: u32 = 0xE6B8_1A54;

/// A layer's container — its placed entities — by layer name hash; `None` when the archive carries no
/// such layer (retail's load then fails, status 3).
pub fn layer_container(w: &mut wad::Wad, layer: u32) -> Result<Option<Vec<u8>>, String> {
    let type_id = mercs2_formats::types::type_id_for_type_hash(LAYER_TYPE_HASH).ok_or("the layer type has no ASET type id")?;
    if !wad::has_asset(w, layer, type_id) {
        return Ok(None);
    }
    wad::extract_container_typed(w, layer, LAYER_TYPE_HASH).map(Some)
}

/// The layers whose containers a decompressed block carries (entries of type [`LAYER_TYPE_HASH`]), in
/// block order.
pub fn block_layers(block: &[u8]) -> Vec<u32> {
    mercs2_formats::ucfx::parse_block_entry_table(block)
        .1
        .iter()
        .filter(|e| e.type_hash == LAYER_TYPE_HASH)
        .map(|e| e.name_hash)
        .collect()
}

// ===========================================================================================
//  `schm` schema → world-loader wiring + region cache activation.
//
//  The bespoke `placement::*` loaders remain the correctness ORACLE for the props/terrain/regions
//  the executor instantiates. This section
//  adds the schema-DRIVEN path ALONGSIDE them: it walks each streamed block's `COMP` groups through
//  `mercs2_formats::schema` (`parse_comp_groups` → `ComponentSchema` → `deserialize_records`), builds
//  the kernel `ComponentRegistry` (`register_with_fields`), and reads typed field values by
//  name-hash — validating agreement with the oracle where they overlap (ModelName hash) so drift is
//  caught.
// ===========================================================================================

/// Walk every `COMP` group across the UCFX containers of a decompressed world block or a layer
/// container (`ucfx::placement_containers`), grouped into `{info, schm, data}` triples by the E1
/// `parse_comp_groups` (the `FUN_00654940` COMP arm). This is the single entry point both the schema
/// registry build and the region registration consume.
fn walk_comp_groups(block: &[u8]) -> Vec<mercs2_formats::schema::CompGroup> {
    let containers = mercs2_formats::ucfx::placement_containers(block, "stream-world").0;
    let mut out = Vec::new();
    for c in &containers {
        out.extend(mercs2_formats::schema::parse_comp_groups(c));
    }
    out
}

/// Map an E1 asset-boundary `SchemaFieldType` to the kernel-side `FieldKind` (identical schm type
/// codes; the mirror is architecturally required — seam F).
fn field_kind_of(t: mercs2_formats::schema::SchemaFieldType) -> mercs2_core::registry::FieldKind {
    use mercs2_core::registry::FieldKind as K;
    use mercs2_formats::schema::SchemaFieldType as T;
    match t {
        T::Byte => K::Byte,
        T::U8 => K::U8,
        T::Short => K::Short,
        T::U16 => K::U16,
        T::Int => K::Int,
        T::Hash => K::Hash,
        T::F32 => K::F32,
        T::StringRef => K::StringRef,
        T::Enum => K::Enum,
        T::Vec3 => K::Vec3,
        T::Blob32 => K::Blob32,
    }
}

/// Result of the schema-driven load pass over one world block.
#[derive(Debug, Default, Clone)]
pub struct SchemaLoadStats {
    /// Distinct component classes registered into the `ComponentRegistry` (each `schm` → descriptor).
    pub classes: usize,
    /// Generic `COMP` groups whose fixed-stride `data` deserialized (excludes `Transform`, which is
    /// CHDR-stride-gated per E1, and variable-length/`Name` records).
    pub generic_groups: usize,
    /// Total per-entity records deserialized across those generic groups.
    pub generic_records: usize,
    /// ModelName hashes cross-checked against the oracle, and how many agreed.
    pub model_checked: usize,
    pub model_agree: usize,
}

/// Build the kernel `ComponentRegistry` from a world block's `schm` field schemas and deserialize its
/// generic `COMP` records through the E1 schema path, cross-checking agreement with the bespoke
/// `placement` oracle. ADDITIVE + read-only: this informs/validates instantiation; it does not change
/// what streams (the oracle-driven catalog is unchanged). Returns the registry + a stats summary.
pub fn load_schema_components(block: &[u8]) -> (mercs2_core::ComponentRegistry, SchemaLoadStats) {
    use mercs2_core::registry::FieldLayout;
    use mercs2_formats::schema::FieldValue;

    let mut reg = mercs2_core::ComponentRegistry::new();
    let mut stats = SchemaLoadStats::default();

    // Oracle references for the agreement cross-check.
    let oracle_models: std::collections::HashMap<u32, u32> =
        mercs2_formats::placement::load_model_placements(block)
            .iter()
            .map(|m| (m.key, m.model_hash))
            .collect();
    let mut schema_model: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();

    for g in walk_comp_groups(block) {
        let Some(name) = g.name.clone() else { continue };
        let Some(schema) = g.schema() else { continue };

        // Register the class (schm → descriptor). register_with_fields is idempotent per type-hash.
        let type_hash = g
            .type_hash
            .unwrap_or_else(|| mercs2_formats::hash::pandemic_hash_m2(&name));
        let fields: Vec<FieldLayout> = schema
            .fields
            .iter()
            .map(|f| FieldLayout {
                name_hash: f.name_hash,
                byte_offset: f.byte_offset,
                bit_start: f.bit_start,
                bit_width: f.bit_width,
                kind: field_kind_of(f.field_type),
            })
            .collect();
        reg.register_with_fields(name.clone(), type_hash, Some(schema.payload_stride), fields);

        // Transform's on-disk `data` is written by the CHDR-stride-gated builder (0x0063D7C0), NOT the
        // generic [key][payload] path — keep using the placement parser for it (E1 confirm-live note).
        if name == "Transform" {
            continue;
        }
        let Some(data) = g.data.as_ref() else { continue };
        if data.is_empty() {
            continue;
        }
        let Some(recs) = schema.deserialize_records(data) else { continue };
        stats.generic_groups += 1;
        stats.generic_records += recs.len();

        // Read typed field values by name-hash for the class the oracle also decodes.
        match name.as_str() {
            "ModelName" => {
                let nh = schema.fields[0].name_hash;
                for r in &recs {
                    if let Some(FieldValue::U32(h)) = r.get(nh) {
                        schema_model.entry(r.entity_key).or_insert(h);
                    }
                }
            }
            _ => {}
        }
    }

    for (k, h) in &oracle_models {
        stats.model_checked += 1;
        if schema_model.get(k) == Some(h) {
            stats.model_agree += 1;
        }
    }
    stats.classes = reg.len();
    (reg, stats)
}

/// The road classes the population reads through [`crate::population::RoadSource`], with their component names.
pub const ROAD_CLASSES: [(&str, crate::population::RoadContainer); 4] = [
    ("Road", crate::population::RoadContainer::Road),
    ("LaneData", crate::population::RoadContainer::LaneData),
    ("LaneZeroDirection", crate::population::RoadContainer::LaneZeroDirection),
    ("PopulationDynamicRoad", crate::population::RoadContainer::PopulationDynamicRoad),
];

/// The rows of the road classes ([`ROAD_CLASSES`]) by key, each the record's words as its container holds them
/// (`Road` 0x17BD8F8, `LaneData` 0x17BD998, `LaneZeroDirection` 0x17BD9E8, `PopulationDynamicRoad` 0x17BDB78; the
/// retail test `road_rows_come_from_the_layers` holds them equal to the mid-mission capture's).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoadRows {
    pub rows: std::collections::HashMap<(crate::population::RoadContainer, u32), Vec<u32>>,
}

impl RoadRows {
    /// Every road-class record of `block` (a decompressed world block or a layer container), later records over
    /// earlier ones of the same key (the containers' set-or-overwrite). A row whose width is not its class's
    /// ([`crate::population::RoadContainer::words`]) is an error.
    pub fn from_block(block: &[u8]) -> Result<RoadRows, String> {
        let mut out = RoadRows::default();
        for (class, c) in ROAD_CLASSES {
            for (k, words) in mercs2_formats::placement::component_rows(block, class)? {
                if words.len() != c.words() {
                    return Err(format!("{class} row of 0x{k:08X}: {} words, not {}", words.len(), c.words()));
                }
                out.rows.insert((c, k), words);
            }
        }
        Ok(out)
    }

    /// The template records of the road classes. A key with two records of one class, or a payload that is not the
    /// class's words, is an error.
    pub fn from_worldentity(we: &mercs2_formats::worldentity::WorldEntity) -> Result<RoadRows, String> {
        use mercs2_formats::worldentity::Payload;
        let mut out = RoadRows::default();
        for (class, c) in ROAD_CLASSES {
            for g in we.groups_of(class) {
                for r in &g.records {
                    let Payload::Fixed(b) = &r.payload else { return Err(format!("{class}: payload {:?} is not words", r.payload)) };
                    if b.len() != 4 * c.words() {
                        return Err(format!("{class}: a template payload of {} bytes, not {}", b.len(), 4 * c.words()));
                    }
                    let words: Vec<u32> = b.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
                    for &k in &r.keys {
                        if out.rows.insert((c, k), words.clone()).is_some() {
                            return Err(format!("template 0x{k:08X}: two {class} records"));
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    /// The row of class `c` for `key`, if this set holds one.
    pub fn get(&self, c: crate::population::RoadContainer, key: u32) -> Option<&[u32]> {
        self.rows.get(&(c, key)).map(|v| v.as_slice())
    }
}

/// The C50 tables (`ComponentMap`: probe `0x64A090`, set-or-overwrite `0x64A600` with its grow, remove `0x64A0D0`) of
/// the three containers the road graph build `0x4FD9F0` walks slot by slot, holding each row: `Road` (`0x17BD8F8`),
/// `RoadIntersection` (`0x17BE9D8`) and `IntersectionToIntersection` (`0x17BD948`). Their sizes are the captures':
/// first grow `+0x28` 0x1200, 0x900 and 0x100 slots, pages `+0x10` 0x100, multiplier `0x9E3779B9`. The templates'
/// rows go in first, then each layer's in record order.
#[derive(Clone, Debug, PartialEq)]
pub struct RoadSlots {
    pub road: crate::population::ComponentMap<[u32; 10]>,
    pub intersection: crate::population::ComponentMap<[u32; 31]>,
    pub links: crate::population::ComponentMap<[u32; 2]>,
}

impl Default for RoadSlots {
    fn default() -> Self {
        fn table<V: Copy + Default>(initial: usize) -> crate::population::ComponentMap<V> {
            crate::population::ComponentMap { initial, page: 0x100, flags: 0, ..crate::population::ComponentMap::new() }
        }
        RoadSlots { road: table(0x1200), intersection: table(0x900), links: table(0x100) }
    }
}

/// A row of `N` words, or an error naming the class and key.
fn row_of<const N: usize>(class: &str, key: u32, words: &[u32]) -> Result<[u32; N], String> {
    words.try_into().map_err(|_| format!("{class} row of 0x{key:08X}: {} words, not {N}", words.len()))
}

impl RoadSlots {
    /// The templates' rows of the three classes, in the worldentity's record order.
    pub fn from_worldentity(we: &mercs2_formats::worldentity::WorldEntity) -> Result<RoadSlots, String> {
        use mercs2_formats::worldentity::Payload;
        let mut out = RoadSlots::default();
        for class in ["Road", "RoadIntersection", "IntersectionToIntersection"] {
            for g in we.groups_of(class) {
                for r in &g.records {
                    let Payload::Fixed(b) = &r.payload else { return Err(format!("{class}: payload {:?} is not words", r.payload)) };
                    let words: Vec<u32> = b.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
                    for &k in &r.keys {
                        out.insert(class, k, &words)?;
                    }
                }
            }
        }
        Ok(out)
    }

    fn insert(&mut self, class: &str, key: u32, words: &[u32]) -> Result<(), String> {
        match class {
            "Road" => self.road.insert(key, row_of(class, key, words)?).map(drop),
            "RoadIntersection" => self.intersection.insert(key, row_of(class, key, words)?).map(drop),
            _ => self.links.insert(key, row_of(class, key, words)?).map(drop),
        }
    }

    /// A layer's records of the three classes (`0x64A600` per record, set-or-overwrite), in record order.
    pub fn load_block(&mut self, block: &[u8]) -> Result<(), String> {
        for class in ["Road", "RoadIntersection", "IntersectionToIntersection"] {
            for (k, words) in mercs2_formats::placement::component_rows(block, class)? {
                self.insert(class, k, &words)?;
            }
        }
        Ok(())
    }

    /// A destroyed key's rows out of the three tables (`0x64A0D0`).
    pub fn remove(&mut self, key: u32) -> Result<(), String> {
        self.road.remove(key)?;
        self.intersection.remove(key)?;
        self.links.remove(key)?;
        Ok(())
    }

    /// A table's held slots in slot order with their rows.
    pub fn slots(&self, c: mercs2_ai::road_graph::GraphContainer) -> Vec<(u32, &[u32])> {
        use mercs2_ai::road_graph::GraphContainer;
        fn held<const N: usize>(m: &crate::population::ComponentMap<[u32; N]>) -> Vec<(u32, &[u32])> {
            m.keys.iter().zip(&m.rows).filter(|(&k, _)| k != u32::MAX).map(|(&k, r)| (k, r.as_slice())).collect()
        }
        match c {
            GraphContainer::Road => held(&self.road),
            GraphContainer::Intersection => held(&self.intersection),
            GraphContainer::IntersectionToIntersection => held(&self.links),
        }
    }
}

/// One entity's `PopulationDensity` record in a placement block or layer container, with what the population region
/// add reads beside it (`mercs2_population::regions`): the component's activate `0x66B3A0` hands the record's seven
/// words to the region init `0x4D6300`, which needs the entity's `LineRegion` (its asset name hash), and the region's
/// rect is that `lineregion` asset's bounds once the asset is placed at the entity's `Transform` X and Z
/// (`mercs2_formats::lineregion::LineShape::place`). Proven against the mid-mission capture's nine regions by
/// `population_regions_come_from_the_layers` (retail tests).
#[derive(Clone, Debug, PartialEq)]
pub struct PopulationRegionSource {
    pub key: u32,
    /// The record's seven words (`mercs2_population::PopulationDensity::from_words`).
    pub words: [u32; 7],
    /// The entity's `LineRegion` asset hash; `None` when it has none (the region init then fails).
    pub line: Option<u32>,
    /// The entity's `Transform` position; `None` when the container places it nowhere.
    pub pos: Option<[f32; 3]>,
}

/// Every `PopulationDensity` record of `block` (a decompressed world block or a layer container), in record order.
/// A group without a schema, or whose payload is not the seven words, is an error.
pub fn population_region_sources(block: &[u8]) -> Result<Vec<PopulationRegionSource>, String> {
    let mut lines: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    for (k, asset) in mercs2_formats::placement::component_words(block, "LineRegion")? {
        if lines.insert(k, asset).is_some_and(|prev| prev != asset) {
            return Err(format!("entity 0x{k:08X} has two different LineRegion records"));
        }
    }
    let pos: std::collections::HashMap<u32, [f32; 3]> =
        mercs2_formats::placement::placed_entities(block)?.into_iter().map(|e| (e.key, e.pos)).collect();
    let mut out = Vec::new();
    for g in walk_comp_groups(block) {
        if g.name.as_deref() != Some("PopulationDensity") {
            continue;
        }
        let schema = g.schema().ok_or("a PopulationDensity group without a schm")?;
        let Some(data) = g.data.as_ref() else { continue };
        let stride = schema.record_stride();
        if stride != 4 + 28 || data.len() % stride != 0 {
            return Err(format!("PopulationDensity data of {} bytes in {stride}-byte records; the record is 4 + 28", data.len()));
        }
        for r in data.chunks_exact(stride) {
            let w = |i: usize| u32::from_le_bytes([r[4 * i], r[4 * i + 1], r[4 * i + 2], r[4 * i + 3]]);
            let key = w(0);
            out.push(PopulationRegionSource {
                key,
                words: std::array::from_fn(|i| w(1 + i)),
                line: lines.get(&key).copied(),
                pos: pos.get(&key).copied(),
            });
        }
    }
    Ok(out)
}

// ---- PopulationSimpleSpawner recovered on-disk schema (offline COMP-probe, retail vz.wad) ----
//
// PROBE RESULT (this session): `PopulationSimpleSpawner` IS A PLAIN KEYED COMP, not a bucketed
// hashmap. Confirmed over BOTH layers_static block 29 (6 sub-block groups, 29 records) and multiple
// `vz_state_*` overlay blocks (e.g. `vz_state_gurcon002` 14 records, `vz_state_pmccon004` 1): every
// group carries a `schm` declaring `payload_stride = 112` (0x70) with 27 fields, `is_variable_length
// = false`, and `schema.deserialize_records` divides the `data` blob exactly (`4 + 112 = 116`-byte
// records) and yields records cleanly. So it reads through the SAME generic keyed-COMP path as
// `PopulationDensity`/`ModelName` (`load_schema_components` above) — NOT the fixed-stride trap
// `jc2-arc-recon-detour` warns about. (The code map's "class-manager, not a flat descriptor" note is
// about the RUNTIME reflection *registry* — why it is absent from the 231-class TSVs — not about the
// on-disk serialization, which is an ordinary `schm`-declared COMP.)
//
// RECOVERED FIELD NAME-HASHES (`pandemic_hash_m2` of the field name, cracked by matching candidate
// names against the on-disk `schm` name-hashes — the schema is the recovered field layout, NOT the
// runtime `+0x20..+0x8c` instance offsets the task warns against):
//   * `Position`          0x05D7FC60  Blob32 @ payload+0   — ALWAYS identity `[0,0,0, 0,0,0,0, 1]`
//                                                            on disk (29/29 records); the spawner's
//                                                            real world anchor is the entity's joined
//                                                            `Transform` COMP (join hit 29/29, 0 miss).
//   * `SpawnerType`       0x6FF203C7  Flags  @ payload+84  — `SimpleSpawnerTypeEnum` discriminator
//                                                            (observed values {0, 2}).
//   * `SpawnerGroup`      0xD1A03B34  Flags  @ payload+88  — group index (observed 0..3, all < 8 ✓,
//                                                            matches `SPAWNER_GROUP_COUNT`).
//   * `SpawnerRadiusType` 0xC377497D  Flags  @ payload+76  — `SpawnerRadiusTypeEnum` (radius mode).
//   * `Hardpoint`         0xC780F3A8  U32    @ payload+36  — hardpoint id/ref.
//   * `UnitList`          0xB63E903F  Hash   @ payload+44  — the `PopulationList` the spawner's units
//                                                            come from.
//   * `UnitListWeighting` 0x87F967E5  Enum   @ payload+72  — `SpawnerWeightTypeEnum`, the choice rule
//                                                            (`mercs2_population::units`).
// (Field names: `mercs2_probe we-template --class PopulationSimpleSpawner`; the runtime spawner these
// records become is the table in code map §6.)

/// Recovered `PopulationSimpleSpawner` field name-hashes (see the block comment above).
pub const PSS_FIELD_POSITION: u32 = 0x05D7_FC60;
pub const PSS_FIELD_SPAWNER_TYPE: u32 = 0x6FF2_03C7;
pub const PSS_FIELD_SPAWNER_GROUP: u32 = 0xD1A0_3B34;
pub const PSS_FIELD_SPAWNER_RADIUS_TYPE: u32 = 0xC377_497D;
pub const PSS_FIELD_UNIT_LIST: u32 = 0xB63E_903F;
pub const PSS_FIELD_UNIT_LIST_WEIGHTING: u32 = 0x87F9_67E5;

/// Read the world block's authored `PopulationSimpleSpawner` COMP and register each spawner instance
/// into `mgr` (the ambient-population content feed — Task B): walks the block's `COMP` groups, deserializes each `PopulationSimpleSpawner` record through the
/// recovered `schm` (plain keyed, stride 112 — see the block comment above), joins each record by
/// entity key to the `Transform` oracle for its world anchor, and reads the grounded `SpawnerGroup` /
/// `SpawnerType` / `UnitList` / `UnitListWeighting` fields by name-hash; the spawner's owner is the
/// entity key. Returns how many spawners were registered (bounded by the 768-cap pool — a full pool
/// refuses further registers, exactly as `cdbsizes.ini` bounds it); an error when a spawner's
/// `UnitList` is no `PopulationList` of `pop.units` or its `UnitListWeighting` is no
/// `SpawnerWeightTypeEnum` value.
///
/// GROUNDING / FIDELITY: the transform anchor, the group/type discriminators and the unit choice are
/// recovered from the shipped block. Two things are deliberately left at their defaults with a
/// **CONFIRM-LIVE** marker (code map §10.2):
///   1. **family** (Window/NoModel/Hardpoint/Path) — the `SpawnerType`→family fold is unproven
///      (§10.2, the four updaters are structurally interchangeable); registered as `NoModel` (the
///      neutral ambient/off-screen family) pending a live capture of the fold.
///   2. **interval/countdown/reload** — kept at the [`SimpleSpawner`] defaults.
/// Fabricating these from heuristics is declined.
pub fn register_population_spawners(
    block: &[u8],
    pop: &mut crate::population::PopulationWorld,
) -> Result<usize, String> {
    use crate::population::{SimpleSpawner, SpawnerFamily, UnitChoice};
    use mercs2_core::glam::{Quat, Vec3};
    use mercs2_core::Transform;
    use mercs2_formats::schema::FieldValue;

    // Authored world anchors from the block's Transforms (the placement oracle). The inline `Position` field is identity on disk, so the real
    // world position comes from here.
    let mut centers: std::collections::HashMap<u32, [f32; 3]> = std::collections::HashMap::new();
    let mut yaws: std::collections::HashMap<u32, f32> = std::collections::HashMap::new();
    for p in mercs2_formats::placement::load_placements(block).unwrap_or_default() {
        centers.entry(p.key).or_insert(p.pos);
        yaws.entry(p.key).or_insert_with(|| mercs2_formats::placement::yaw_from_quat(&p.quat));
    }

    let mut n = 0usize;
    for g in walk_comp_groups(block) {
        if g.name.as_deref() != Some("PopulationSimpleSpawner") {
            continue;
        }
        let Some(schema) = g.schema() else { continue };
        let Some(data) = g.data.as_ref() else { continue };
        let Some(recs) = schema.deserialize_records(data) else { continue };
        for r in &recs {
            // World anchor: the joined Transform (the inline Position blob is identity on disk).
            let Some(c) = centers.get(&r.entity_key) else { continue };
            let yaw = yaws.get(&r.entity_key).copied().unwrap_or(0.0);
            let mut transform = Transform::from_translation(Vec3::from(*c));
            transform.rotation = Quat::from_rotation_y(yaw);

            let word = |field: u32, name: &str| match r.get(field) {
                Some(FieldValue::U32(v)) => Ok(v),
                other => Err(format!("PopulationSimpleSpawner 0x{:08X}: {name} is {other:?}", r.entity_key)),
            };
            // `SpawnerGroup` lands byte-for-byte in the runtime `+0x8b` (`FUN_004E2840` `0x004E289A`).
            let group = word(PSS_FIELD_SPAWNER_GROUP, "SpawnerGroup")?;
            if group >= u32::from(crate::population::SPAWNER_GROUP_ENUM_COUNT) {
                return Err(format!("PopulationSimpleSpawner 0x{:08X}: SpawnerGroup {group} is no SimpleSpawnerGroupEnum value", r.entity_key));
            }
            let spawner_type = word(PSS_FIELD_SPAWNER_TYPE, "SpawnerType")?;
            let spawner_type = u8::try_from(spawner_type).map_err(|_| {
                format!("PopulationSimpleSpawner 0x{:08X}: SpawnerType {spawner_type} is past a byte", r.entity_key)
            })?;
            let choice = UnitChoice {
                owner: r.entity_key,
                unit_list: word(PSS_FIELD_UNIT_LIST, "UnitList")?,
                weighting: word(PSS_FIELD_UNIT_LIST_WEIGHTING, "UnitListWeighting")?,
            };
            pop.units
                .check(&choice)
                .map_err(|e| format!("PopulationSimpleSpawner 0x{:08X}: {e}", r.entity_key))?;

            let spawner = SimpleSpawner {
                group: group as u8,
                // CONFIRM-LIVE: SpawnerType→family fold unproven (§10.2). Kept as the raw type
                // discriminator; family defaulted to the neutral NoModel ambient updater.
                type_disc: [spawner_type, 0, 0],
                family: SpawnerFamily::NoModel,
                choice,
                transform,
                // CONFIRM-LIVE: interval/reload kept at the SimpleSpawner defaults until the type-default
                // table or a live capture supplies them.
                ..SimpleSpawner::default()
            };
            if pop.spawners.register(spawner).is_some() {
                n += 1;
            } else {
                break; // 768-cap pool full — stop, matching cdbsizes.ini bound
            }
        }
    }
    Ok(n)
}

/// Ground height lookup for the third-person walk, built from the SAME triangle data the renderer
/// draws. Two layers:
///  1. EXACT: a triangle spatial hash (TRI_N×TRI_N cells over the terrain's [-4000, 4000]² world
///     extent, ~32 m cells); each triangle is inserted into every cell its XZ AABB overlaps, and
///     lookup does a 2D barycentric point-in-XZ-triangle test, interpolating Y barycentrically.
///  2. FALLBACK: the previous coarse grid (max vertex Y per 512×512 cell, neighbour-dilated,
///     bilinear between cell centres) for (x, z) covered by NO triangle (holes/map edge), so the
///     player never falls through the world.
pub struct HeightMap {
    cells: Vec<f32>,          // coarse fallback grid (max vertex Y per cell, dilated)
    positions: Vec<[f32; 3]>, // terrain vertices (copy of the render data)
    indices: Vec<u32>,        // terrain triangle indices (copy of the render data)
    tri_cells: Vec<Vec<u32>>, // per-cell triangle ids (index/3), by XZ AABB overlap
}

impl HeightMap {
    const N: usize = 512;
    const MIN: f32 = -4000.0;
    const MAX: f32 = 4000.0;
    const TRI_N: usize = 250; // 32 m triangle-hash cells over the same extent

    pub fn build(tm: &mercs2_formats::terrain::TerrainMesh) -> HeightMap {
        let t0 = std::time::Instant::now();
        let n = Self::N;
        let scale = n as f32 / (Self::MAX - Self::MIN);
        let mut cells = vec![f32::NEG_INFINITY; n * n];
        for p in &tm.positions {
            let cx = (((p[0] - Self::MIN) * scale) as usize).min(n - 1);
            let cz = (((p[2] - Self::MIN) * scale) as usize).min(n - 1);
            let c = &mut cells[cz * n + cx];
            *c = c.max(p[1]);
        }
        let mut remaining = cells.iter().filter(|c| !c.is_finite()).count();
        if remaining == n * n {
            cells.fill(0.0); // no terrain verts at all: flat ground, don't dilate forever
            remaining = 0;
        }
        while remaining > 0 {
            let prev = cells.clone();
            for cz in 0..n {
                for cx in 0..n {
                    if prev[cz * n + cx].is_finite() {
                        continue;
                    }
                    let mut best = f32::NEG_INFINITY;
                    for dz in cz.saturating_sub(1)..=(cz + 1).min(n - 1) {
                        for dx in cx.saturating_sub(1)..=(cx + 1).min(n - 1) {
                            best = best.max(prev[dz * n + dx]);
                        }
                    }
                    if best.is_finite() {
                        cells[cz * n + cx] = best;
                        remaining -= 1;
                    }
                }
            }
        }
        // Triangle spatial hash: each triangle goes into every cell its XZ AABB overlaps.
        let tn = Self::TRI_N;
        let tscale = tn as f32 / (Self::MAX - Self::MIN);
        let cell_of = |v: f32| (((v - Self::MIN) * tscale) as isize).clamp(0, tn as isize - 1) as usize;
        let mut tri_cells: Vec<Vec<u32>> = vec![Vec::new(); tn * tn];
        let mut entries = 0usize;
        for (t, tri) in tm.indices.chunks_exact(3).enumerate() {
            let a = tm.positions[tri[0] as usize];
            let b = tm.positions[tri[1] as usize];
            let c = tm.positions[tri[2] as usize];
            let (x0, x1) = (a[0].min(b[0]).min(c[0]), a[0].max(b[0]).max(c[0]));
            let (z0, z1) = (a[2].min(b[2]).min(c[2]), a[2].max(b[2]).max(c[2]));
            for cz in cell_of(z0)..=cell_of(z1) {
                for cx in cell_of(x0)..=cell_of(x1) {
                    tri_cells[cz * tn + cx].push(t as u32);
                    entries += 1;
                }
            }
        }
        println!(
            "[world] heightmap: {} tris hashed into {tn}x{tn} cells ({entries} entries) + {n}x{n} fallback in {:.0} ms",
            tm.indices.len() / 3,
            t0.elapsed().as_secs_f64() * 1000.0
        );
        HeightMap {
            cells,
            positions: tm.positions.clone(),
            indices: tm.indices.clone(),
            tri_cells,
        }
    }

    /// Highest Y of any rendered triangle covering world (x, z), by 2D barycentric test in XZ
    /// (edges included, weight epsilon 1e-4; math in f64). With `y_max`, prefers the highest hit
    /// at or below it (overhang/bridge disambiguation), falling back to the highest overall.
    /// `None` when no triangle covers the point.
    fn tri_height_at(&self, x: f32, z: f32, y_max: Option<f32>) -> Option<f32> {
        let tn = Self::TRI_N;
        let tscale = tn as f32 / (Self::MAX - Self::MIN);
        let cell = |v: f32| (((v - Self::MIN) * tscale) as isize).clamp(0, tn as isize - 1) as usize;
        let (px, pz) = (x as f64, z as f64);
        let mut best: Option<f64> = None; // highest overall
        let mut best_near: Option<f64> = None; // highest ≤ y_max
        for &t in &self.tri_cells[cell(z) * tn + cell(x)] {
            let i = t as usize * 3;
            let a = self.positions[self.indices[i] as usize];
            let b = self.positions[self.indices[i + 1] as usize];
            let c = self.positions[self.indices[i + 2] as usize];
            let (ax, az) = (a[0] as f64, a[2] as f64);
            let (bx, bz) = (b[0] as f64, b[2] as f64);
            let (cx, cz) = (c[0] as f64, c[2] as f64);
            let denom = (bz - cz) * (ax - cx) + (cx - bx) * (az - cz);
            if denom.abs() < 1e-9 {
                continue; // degenerate in XZ (vertical / zero-area)
            }
            let w0 = ((bz - cz) * (px - cx) + (cx - bx) * (pz - cz)) / denom;
            let w1 = ((cz - az) * (px - cx) + (ax - cx) * (pz - cz)) / denom;
            let w2 = 1.0 - w0 - w1;
            const EPS: f64 = 1e-4;
            if w0 < -EPS || w1 < -EPS || w2 < -EPS {
                continue;
            }
            let y = w0 * a[1] as f64 + w1 * b[1] as f64 + w2 * c[1] as f64;
            if best.map_or(true, |v| y > v) {
                best = Some(y);
            }
            if let Some(limit) = y_max {
                if y <= limit as f64 && best_near.map_or(true, |v| y > v) {
                    best_near = Some(y);
                }
            }
        }
        (if y_max.is_some() { best_near.or(best) } else { best }).map(|y| y as f32)
    }

    /// Ground height at world (x, z): exact triangle sample (highest covering triangle), with the
    /// coarse grid as fallback where no triangle covers the point.
    pub fn height_at(&self, x: f32, z: f32) -> f32 {
        self.tri_height_at(x, z, None)
            .unwrap_or_else(|| self.coarse_height_at(x, z))
    }

    /// Like `height_at`, but prefers the highest triangle at or below `y_hint + 2.0` so a player
    /// standing UNDER a bridge/overhang isn't teleported on top of it.
    pub fn height_at_near(&self, x: f32, z: f32, y_hint: f32) -> f32 {
        self.tri_height_at(x, z, Some(y_hint + 2.0))
            .unwrap_or_else(|| self.coarse_height_at(x, z))
    }

    /// Coarse-grid ground height at world (x, z): bilinear blend of the four nearest cell centres.
    fn coarse_height_at(&self, x: f32, z: f32) -> f32 {
        let n = Self::N;
        let scale = n as f32 / (Self::MAX - Self::MIN);
        let fx = ((x - Self::MIN) * scale - 0.5).clamp(0.0, (n - 1) as f32);
        let fz = ((z - Self::MIN) * scale - 0.5).clamp(0.0, (n - 1) as f32);
        let (x0, z0) = (fx as usize, fz as usize);
        let (x1, z1) = ((x0 + 1).min(n - 1), (z0 + 1).min(n - 1));
        let (tx, tz) = (fx - x0 as f32, fz - z0 as f32);
        let h = |cx: usize, cz: usize| self.cells[cz * n + cx];
        let a = h(x0, z0) * (1.0 - tx) + h(x1, z0) * tx;
        let b = h(x0, z1) * (1.0 - tx) + h(x1, z1) * tx;
        a * (1.0 - tz) + b * tz
    }
}

/// MERCS2_HMAP_VERIFY: numeric evidence for the exact triangle sampler.
///  - old-vs-new sweep on a 25 m grid (max |coarse − exact| + 5 worst points),
///  - exactness on 1000 deterministic-random triangle centroids (barycentric hit must reproduce
///    the centroid Y unless a HIGHER overlapping triangle covers it).
pub fn verify_heightmap(hmap: &HeightMap) {
    // Old vs new sweep.
    let mut worst: Vec<(f32, f32, f32, f32, f32)> = Vec::new(); // (|d|, x, z, old, new)
    for iz in 0..=320 {
        for ix in 0..=320 {
            let x = HeightMap::MIN + ix as f32 * 25.0;
            let z = HeightMap::MIN + iz as f32 * 25.0;
            let old = hmap.coarse_height_at(x, z);
            let new = hmap.height_at(x, z);
            let d = (old - new).abs();
            worst.push((d, x, z, old, new));
            worst.sort_by(|a, b| b.0.total_cmp(&a.0));
            worst.truncate(5);
        }
    }
    println!("[hmap-verify] old-vs-new on 321x321 grid (25 m step): max |old-new| = {:.3}", worst[0].0);
    for (d, x, z, old, new) in &worst {
        println!("[hmap-verify]   worst: ({x:.0}, {z:.0}) old={old:.3} new={new:.3} |d|={d:.3}");
    }
    println!(
        "[hmap-verify] h(0,0): old={:.4} new={:.4}",
        hmap.coarse_height_at(0.0, 0.0),
        hmap.height_at(0.0, 0.0)
    );
    // Centroid exactness.
    let ntris = hmap.indices.len() / 3;
    let (mut exact, mut higher, mut miss, mut degen) = (0u32, 0u32, 0u32, 0u32);
    let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
    for _ in 0..1000 {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let i = ((rng >> 33) as usize % ntris) * 3;
        let a = hmap.positions[hmap.indices[i] as usize];
        let b = hmap.positions[hmap.indices[i + 1] as usize];
        let c = hmap.positions[hmap.indices[i + 2] as usize];
        let denom = (b[2] as f64 - c[2] as f64) * (a[0] as f64 - c[0] as f64)
            + (c[0] as f64 - b[0] as f64) * (a[2] as f64 - c[2] as f64);
        if denom.abs() < 1e-9 {
            degen += 1; // XZ-degenerate: sampler skips these by design
            continue;
        }
        let cxz = [(a[0] + b[0] + c[0]) / 3.0, (a[2] + b[2] + c[2]) / 3.0];
        let cy = (a[1] as f64 + b[1] as f64 + c[1] as f64) / 3.0;
        let h = hmap.height_at(cxz[0], cxz[1]) as f64;
        if (h - cy).abs() <= 1e-3 {
            exact += 1;
        } else if h > cy + 1e-3 {
            higher += 1;
        } else {
            miss += 1;
            println!(
                "[hmap-verify]   MISS tri {} centroid ({:.2}, {:.2}) cy={cy:.4} h={h:.4}",
                i / 3, cxz[0], cxz[1]
            );
        }
    }
    println!(
        "[hmap-verify] centroids: {exact} within 1e-3, {higher} higher-overlap won, {miss} MISSES, {degen} degenerate-skipped (of 1000)"
    );
}

/// The exterior pool/back-door spawn (the `--props` centre; matches the default player spawn).
pub const EXTERIOR_SPAWN: [f32; 3] = [2560.2646, -13.1779, -926.2511];

/// c3 streaming-cell grid (ported from `game-scripts/mercs2_c3_grid.py`, GRID_LOGIC_VERSION 3):
/// `c3####` names are linear slots (base 30001) in a 100×100 grid over game-world X/Z
/// [-3900, 3850]; cell centre = min + (col|row + 0.5) · (7750 / 100).
pub const C3_CELL_ID_BASE: u32 = 30001;
pub const C3_GRID_COLS: u32 = 100;
pub const C3_WORLD_MIN: f32 = -3900.0;
pub const C3_CELL_SIZE: f32 = (3850.0 - C3_WORLD_MIN) / C3_GRID_COLS as f32; // 77.5 m

/// First `c3` + four digits in a block path → streaming cell id (c30123 ⇒ 30123).
pub fn c3_cell_id_from_path(path: &str) -> Option<u32> {
    let b = path.as_bytes();
    for i in 0..b.len().saturating_sub(5) {
        if (b[i] == b'c' || b[i] == b'C')
            && b[i + 1] == b'3'
            && b[i + 2..i + 6].iter().all(|c| c.is_ascii_digit())
        {
            let slot: u32 = path[i + 2..i + 6].parse().ok()?;
            return Some(C3_CELL_ID_BASE - 1 + slot);
        }
    }
    None
}

/// Game-space (x, z) centre of a streaming cell (metres). Grid carries no height.
pub fn c3_cell_centre(cell_id: u32) -> (f32, f32) {
    let linear = cell_id.saturating_sub(C3_CELL_ID_BASE);
    let (row, col) = (linear / C3_GRID_COLS, linear % C3_GRID_COLS);
    let x = C3_WORLD_MIN + (col as f32 + 0.5) * C3_CELL_SIZE;
    let z = C3_WORLD_MIN + (row as f32 + 0.5) * C3_CELL_SIZE;
    (x, z)
}

/// The highest WAD block index that carries placed entities.
///
/// Measured, not guessed: a census over `0..4000` finds **749** placement-bearing blocks and every one
/// of them lands in `0..=750`. Bounding the scan here keeps the boot cost at a few seconds instead of
/// the ~14 s a full 12k-block sweep takes; raise it if a future archive places entities higher.
pub const MAX_PLACEMENT_BLOCK: u16 = 750;

/// Interior STATE/placement overlay (`vz_state_pmcinterior_P000_Q3.block`): 104 Transform records,
/// authored around the spawn (floor Y≈450.8), each keying a named interior instance (cots, planters,
/// wardrobe, sickbay, lamps, generator, …) plus the room-shell (`pmcoutpost_bld_*`) meshes.
pub const PMC_INTERIOR_STATE_BLOCK: u16 = 667;

/// The KEYED PMC-interior entities from `crates/mercs2_script/corpus/mercs2-luacd/src/vz/wifpmcinterior.lua` (`_tBuildings`
/// + the recruit-interior variants): `(entity_key, canonical_name)`. Each entity's AUTHORED world
/// Transform + its `ModelName` mesh live in one of the interior-candidate overlay blocks; the name is
/// the `pandemic_hash_m2` fallback when a key has a Transform but no ModelName record.
pub const PMC_INTERIOR_ENTITIES: &[(u32, &str)] = &[
    (0x000d3c77, "_pmcoutpost_bld_hq_livedin"),
    (0x000d3c78, "_pmcoutpost_bld_hqgarage_livedin"),
    (0x000cf8c2, "_pmcoutpost_bld_hqsuites"),
    (0x000c73ec, "_pmcoutpost_interior_recruitheli"),
    (0x000c740d, "_pmcoutpost_interior_recruitjet"),
    (0x000c73ee, "_pmcoutpost_interior_recruitmechanic"),
];

#[cfg(test)]
pub(crate) mod schema_wire_tests {
    #[cfg(feature = "retail")]
    use super::*;

    /// The game-gated tests: built by the `retail` feature, they read the retail `vz.wad` named by the
    /// repo-root `.mercs2-local.toml` and fail when it is absent. `pub(crate)` because
    /// `script_host`'s game-gated tests share its helpers.
    #[cfg(feature = "retail")]
    pub(crate) mod retail {
        use super::*;

        /// The retail `vz.wad` path, from the repo-root `.mercs2-local.toml` and nowhere else. Panics
        /// with the resolver's message when the file, its `vz_wad` key, or the archive is missing, and
        /// when the path is not UTF-8 (`wad::open` takes `&str`).
        pub(crate) fn vz_wad_path() -> String {
            let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
            let path =
                mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
            path.to_str()
                .unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display()))
                .to_string()
        }

        /// The retail `vz.wad`, opened. Panics when it cannot be found or opened.
        pub(crate) fn open_vz_wad() -> crate::wad::Wad {
            let path = vz_wad_path();
            crate::wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"))
        }

        /// The retail `layers_static` block. Shared by the game-gated tests here and in `script_host`.
        pub(crate) fn retail_layers_static() -> Vec<u8> {
            let mut w = open_vz_wad();
            find_terrain_blocks(&mut w)
                .unwrap_or_else(|e| panic!("the retail vz.wad's terrain blocks: {e}"))
                .1
        }

        /// The opening's beach guards (layer `0x5D31ED31`) carry their own `AiBehavior` (all four) and `Anchor`
        /// (`vza_beachguard_4`) records, which `FUN_005857E0` answers before their template's: the new-game capture's
        /// containers hold exactly these (`mercs2_probe dump-entity 20261103_new-game-first-mission-start.dmp 0x136951` /
        /// `0xAEF80`: AiBehavior `+0x20` = 1, the rest 0; Anchor `{15.0, 50.0, 0, 0}`, the template's `{50.0, 100.0, 0, 0}`).
        #[test]
        fn the_beach_guards_own_records_are_the_captures() {
            let mut assets = crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap_or_else(|e| panic!("{e}"));
            let block = assets.ecs_container(LAYER_TYPE_HASH, 0x5D31_ED31).unwrap_or_else(|e| panic!("{e}")).unwrap_or_else(|| panic!("no layer 0x5D31ED31"));
            let own = placed_human_records(&block).unwrap_or_else(|e| panic!("{e}"));
            let mut behavior = [0u8; 48];
            behavior[0x20] = 1;
            let behavior = crate::ai::AiBehavior::from_le(&behavior);
            for g in [0x0013_6951, 0x0013_6950, 0x000A_EF7E, 0x000A_EF80] {
                let r = own.get(&g).unwrap_or_else(|| panic!("guard 0x{g:08X} has no own records"));
                assert_eq!(r.ai_behavior, Some(behavior), "0x{g:08X}");
                assert_eq!(r.ai, None, "0x{g:08X}: its Ai is its template's");
                assert!(r.labels.is_empty() && r.association.is_none() && r.human_physics.is_none(), "0x{g:08X}");
            }
            let mut anchor = [0u8; 16];
            anchor[0..4].copy_from_slice(&15.0f32.to_le_bytes());
            anchor[4..8].copy_from_slice(&50.0f32.to_le_bytes());
            assert_eq!(own[&0x000A_EF80].anchor, Some(crate::ai::AnchorRecord::from_le(&anchor)));
            assert_eq!(own[&0x0013_6951].anchor, None);
        }

        /// The PMC hall at the `view_state` retail draws it with (3, read off its render object in the
        /// `23fe7f38_cracked-cruise/pmc` capture): the finer block's trim adds to the walls of the same
        /// node, which keep their tiers, and every row of both blocks with a bit of 3 draws — the
        /// clean-load capture's hall (`0x000C73AD`) emits colour packets for rows of `_P000` and `_P001`
        /// at rungs 0 and 1 (render distance §B, the census of rungs two blocks carry). The colour
        /// (`PRMT` list-A) triangles at those tiers, from the SEGM rows' own masks.
        #[test]
        fn the_pmc_hall_keeps_its_walls_beside_the_finer_blocks_trim() {
            let mut w = open_vz_wad();
            let m = crate::model::Model::load(&mut w, 0x39AF17DC).unwrap();
            let (_, _, draws, _) = m.flatten();
            let drawn: u32 = draws.iter().filter(|d| d.lod_mask & 3 != 0).map(|d| d.index_count / 3).sum();
            assert_eq!(drawn, 72_418);
        }

        /// The nine population regions of `20261021_chris-jacobs-mid-mission.dmp` (`[0xDCFE50]` five, `[0xDCFC40]`
        /// four): owner `+0x20`, the record words the init copied (`+0x24`, `+0x28`, `+0x2C`, `+0x30`, `+0x38`, read
        /// with the record's `+0x14` / `+0x18` from the PopulationDensity pool `0x17BDAD8` in gate P2's table), the
        /// asset `+0x40`, the rect `+0x10..+0x1C` (min X, min Z, max X, max Z bits). Each comes from a layer's
        /// `PopulationDensity` record, its entity's `LineRegion`, and that asset's bounds placed at the entity's X / Z;
        /// every placed point equals the capture's asset point (gate P2's table), and no key has a second record.
        #[test]
        fn population_regions_come_from_the_layers() {
            const CAPTURE: [(u32, [u32; 7], u32, [u32; 4]); 9] = [
                (0x0012_FD15, [2, 1, 0x8000_A48F, 0x8000_8387, 0x32, 0, 0], 0x7538_43A2, [0x453A_E690, 0x441F_C5E6, 0x4541_5162, 0x44C9_1505]),
                (0x0012_FD65, [8, 1, 0x8000_A48C, 0x8000_8387, 0x32, 0, 0], 0x2F8F_BE40, [0x4381_FB00, 0x4430_C5F1, 0x4511_14A6, 0x445F_A15F]),
                (0x000F_F6A0, [8, 4, 0x8000_9D01, 0x8000_9D00, 0x32, 0, 0], 0x45F2_4B66, [0x4505_06B9, 0x44FA_E551, 0x4539_064B, 0x450A_523D]),
                (0x0012_FD3C, [1, 1, 0x8000_8386, 0x8000_8387, 0x64, 0, 0x8000_56C5], 0x1FCD_68AD, [0x4523_34D0, 0x44C9_7FA0, 0x4525_E610, 0x44CD_120A]),
                (0x0012_FD3F, [1, 1, 0x8000_8386, 0x8000_8387, 0x64, 0, 0x8000_56C5], 0x1DC0_9994, [0x4519_6BF2, 0x44A6_9B06, 0x451B_4052, 0x44AD_7F30]),
                (0x0012_FF07, [8, 0x14, 0x8000_A48D, 0x8000_9CFD, 0x32, 0, 0], 0x6D6F_E236, [0x450D_18D8, 0x4407_D27D, 0x4533_3D28, 0x44E5_C80A]),
                (0x0013_C1B8, [6, 0xA, 0x8000_A48D, 0x8000_9CFD, 0x64, 0, 0], 0x68FB_25EA, [0x450D_18D8, 0x4407_D27D, 0x4533_3D28, 0x44E5_C80A]),
                (0x000F_F690, [1, 1, 0x8000_8386, 0x8000_8387, 0x64, 0, 0x8000_56C5], 0x7859_87AC, [0x4516_B5AC, 0x44B0_1CF4, 0x451F_18B4, 0x44C4_63B0]),
                (0x000F_F60E, [4, 1, 0x8000_9CFF, 0x8000_8387, 0x32, 0, 0x8000_56C5], 0xF537_B67E, [0x44F3_DB11, 0x44B4_2BF3, 0x450D_A026, 0x44CE_2A8D]),
            ];
            let mut w = open_vz_wad();
            let (archive, _) = crate::wad::archive_and_file(&mut w);
            let blocks: Vec<(u16, String)> = archive
                .paths
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    let p = p.to_lowercase();
                    p.contains("layers_static") || p.contains("vz_state")
                })
                .map(|(i, p)| (i as u16, p.clone()))
                .collect();
            // the capture's runtime points of each asset, from gate P2's table (`line` rows of case `mm`)
            let p2 = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../mercs2_population/gate_data/p2_region_select.tsv");
            let p2 = std::fs::read_to_string(&p2).unwrap_or_else(|e| panic!("{}: {e}", p2.display()));
            let mut runtime: std::collections::HashMap<u32, Vec<[u32; 2]>> = std::collections::HashMap::new();
            for f in p2.lines().map(|l| l.split('\t').collect::<Vec<&str>>()).filter(|f| f[0] == "line" && f[1] == "mm" && f[3] != "-") {
                let hex = |s: &str| u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap();
                let n: usize = f[4].parse().unwrap();
                runtime.insert(hex(f[2]), (0..n).map(|i| [hex(f[10 + 2 * i]), hex(f[11 + 2 * i])]).collect());
            }
            let mut found: std::collections::HashMap<u32, (PopulationRegionSource, String)> = std::collections::HashMap::new();
            let mut records = 0;
            let mut repeats = 0;
            for (block, path) in &blocks {
                let data = crate::wad::decompress_block_index(&mut w, *block).unwrap_or_else(|e| panic!("{path}: {e}"));
                for s in population_region_sources(&data).unwrap_or_else(|e| panic!("{path}: {e}")) {
                    records += 1;
                    if CAPTURE.iter().any(|c| c.0 == s.key) {
                        if let Some((first, at)) = found.get(&s.key) {
                            repeats += 1;
                            assert_eq!(first, &s, "0x{:08X}: {at} and {path} differ", s.key);
                        } else {
                            found.insert(s.key, (s, path.clone()));
                        }
                    }
                }
            }
            let mut assets = crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap_or_else(|e| panic!("{e}"));
            for (owner, words, line, rect) in CAPTURE {
                let (s, path) = found.get(&owner).unwrap_or_else(|| panic!("owner 0x{owner:08X}: no PopulationDensity record in {} layer blocks", blocks.len()));
                assert_eq!(s.words, words, "0x{owner:08X} ({path}): the record");
                assert_eq!(s.line, Some(line), "0x{owner:08X} ({path}): the LineRegion asset");
                let at = s.pos.unwrap_or_else(|| panic!("0x{owner:08X} ({path}): no Transform"));
                let c = assets.extract_container_typed(line, mercs2_formats::types::TYPE_HASH_LINEREGION).unwrap_or_else(|e| panic!("lineregion 0x{line:08X}: {e}"));
                let body = mercs2_formats::ucfx::extract_chunk_body(&c, b"data").unwrap_or_else(|| panic!("lineregion 0x{line:08X}: no data chunk"));
                let local = mercs2_formats::lineregion::points(&body).unwrap_or_else(|e| panic!("lineregion 0x{line:08X}: {e}"));
                let shape = mercs2_formats::lineregion::LineShape::place(mercs2_formats::lineregion::KIND_POLYGON, &local, at[0], at[2]);
                let got = [shape.min_x.to_bits(), shape.min_z.to_bits(), shape.max_x.to_bits(), shape.max_z.to_bits()];
                assert_eq!(got, rect, "0x{owner:08X} ({path}): the rect");
                let placed: Vec<[u32; 2]> = shape.points.iter().map(|p| [p[0].to_bits(), p[1].to_bits()]).collect();
                assert_eq!(Some(&placed), runtime.get(&line), "0x{owner:08X} ({path}): the placed points against the capture's");
                println!("0x{owner:08X}: {path}, {} points", local.len());
            }
            println!(
                "{records} PopulationDensity records in {} layer blocks ({repeats} repeats of the nine keys, all equal); the capture's nine regions all match",
                blocks.len()
            );
        }

        /// The road rows the engine reads ([`RoadRows`]: the layers' records, the worldentity's for templates) equal the
        /// mid-mission capture's (`own` rows of gates P8 and P19, read from its containers `0x17BD8F8` / `0x17BD998` /
        /// `0x17BD9E8` / `0x17BDB78`); the `path` assets the archive gives for them equal the capture's resident
        /// assets (P8's `path` rows: the points the loader `0x460E30` copied); and on those rows the activation
        /// `0x506620` ([`crate::population::RoadTable::activate`]) adds the same roads as the exe in every single-road
        /// case of gate P19, the capture's 68 active roads among them, with each placed key's template and transform as
        /// the engine makes them (the layers' Transform record through a SceneObject row and GetTransform's row path),
        /// which equal P19's `key` rows (0x6654B0 / 0x665AF0 on the capture) bit for bit. Every path a layer `Road` row
        /// names is carried by the archive and parses as the layer load reads it.
        #[test]
        fn road_rows_come_from_the_layers() {
            use crate::population::{ActiveRoads, PathSpline, RoadContainer, RoadSource, RoadTable};
            use std::collections::{HashMap, HashSet};
            let hex = |s: &str| u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"));
            let container = |s: &str| match s {
                "road" => RoadContainer::Road,
                "lanes" => RoadContainer::LaneData,
                "lzd" => RoadContainer::LaneZeroDirection,
                "pdr" => RoadContainer::PopulationDynamicRoad,
                _ => panic!("container {s:?}"),
            };
            let table = |name: &str| -> String {
                let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../mercs2_population/gate_data").join(name);
                std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
            };
            let (p8, p19) = (table("p8_road_lookup.tsv"), table("p19_road_activate.tsv"));
            let rows = |t: &str| -> Vec<Vec<String>> {
                t.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').map(str::to_string).collect()).collect()
            };
            let (p8, p19) = (rows(&p8), rows(&p19));

            let mut w = open_vz_wad();
            // every block that carries a layer container (ASET type 9, [`layer_container`])
            let blocks: Vec<(u16, String)> = {
                let (archive, _) = crate::wad::archive_and_file(&mut w);
                let mut b: Vec<u16> = archive.aset.iter().filter(|e| e.type_id == 9).map(|e| e.block_index()).collect();
                b.sort_unstable();
                b.dedup();
                b.into_iter().map(|i| (i, archive.paths.get(usize::from(i)).cloned().unwrap_or_default())).collect()
            };
            // every distinct row each (class, key) has across the layer blocks, with the first block that holds it; and
            // every distinct placement (Transform: position, rotation, parent) each key has, what `load_layer` puts in
            // its SceneObject row
            let mut layer_rows: HashMap<(RoadContainer, u32), Vec<(Vec<u32>, String)>> = HashMap::new();
            let mut placements: HashMap<u32, Vec<([u32; 3], [u32; 4], u32)>> = HashMap::new();
            for (block, path) in &blocks {
                let data = crate::wad::decompress_block_index(&mut w, *block).unwrap_or_else(|e| panic!("{path}: {e}"));
                for (ck, words) in RoadRows::from_block(&data).unwrap_or_else(|e| panic!("{path}: {e}")).rows {
                    let seen = layer_rows.entry(ck).or_default();
                    if !seen.iter().any(|(r, _)| *r == words) {
                        seen.push((words, path.clone()));
                    }
                }
                for e in mercs2_formats::placement::placed_entities(&data).unwrap_or_else(|e| panic!("{path}: {e}")) {
                    let p = (e.pos.map(f32::to_bits), e.quat.map(f32::to_bits), e.parent);
                    let seen = placements.entry(e.key).or_default();
                    if !seen.contains(&p) {
                        seen.push(p);
                    }
                }
            }
            // every path a layer Road row names (word 0, not 0): the archive's asset parses the way the engine's layer
            // load reads it (`StreamingWorld::load_road_paths`), so no shipped layer stops the load
            let named: HashSet<u32> = layer_rows
                .iter()
                .filter(|((c, _), _)| *c == RoadContainer::Road)
                .flat_map(|(_, rows)| rows.iter().map(|(r, _)| r[0]))
                .filter(|&n| n != 0)
                .collect();
            let carried = crate::wad::extract_containers_typed(&mut w, &named, mercs2_formats::types::TYPE_HASH_PATH).unwrap_or_else(|e| panic!("{e}"));
            for (name, c) in &carried {
                let body = mercs2_formats::ucfx::extract_chunk_body(c, b"data").unwrap_or_else(|| panic!("path 0x{name:08X}: no data chunk"));
                mercs2_formats::path::points(&body).unwrap_or_else(|e| panic!("path 0x{name:08X}: {e}"));
            }
            println!("{} paths named by layer Road rows, {} carried by the archive, all parse", named.len(), carried.len());
            let mut assets = crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap_or_else(|e| panic!("{e}"));
            let we = assets
                .ecs_container(mercs2_formats::worldentity::WORLDENTITY_TYPE_HASH, mercs2_formats::worldentity::RETAIL_WORLDENTITY_NAME_HASH)
                .unwrap_or_else(|e| panic!("{e}"))
                .unwrap_or_else(|| panic!("worldentity: in no open wad"));
            let we = mercs2_formats::worldentity::WorldEntity::parse(&we).unwrap_or_else(|e| panic!("worldentity: {e}"));
            let templates = RoadRows::from_worldentity(&we).unwrap_or_else(|e| panic!("{e}"));

            // the capture's own rows against the engine's: a placed key's from the layers (one distinct row), a
            // template's from the worldentity
            // Two kinds of capture row no layer gives, both written at run time by a system the port does not have
            // (INFERRED: the PopulationDynamicRoad begin `0x508620`, listener 2, whose signature bit 135 the capture's
            // `0x1031FC`, `0x121E95` and `0x8AB9C` carry and the plain road `0x121DD2` does not; `mercs2_probe
            // dump-entity`): a `Road` row made for the key (word 0 the key itself, word 1 0, both ends runtime keys),
            // and a placed road's end word (2 or 3) rewired to a runtime key. Every other word must be the layers'.
            let runtime = |v: u32| (0x4000_0000..0x8000_0000).contains(&v);
            let mut own = RoadRows::default();
            let (mut compared, mut made, mut rewired) = (0, HashSet::new(), HashSet::new());
            for r in p8.iter().chain(p19.iter()).filter(|r| r[0] == "own") {
                let (c, k) = (container(&r[1]), hex(&r[2]));
                let want: Vec<u32> = r[3..].iter().map(|s| hex(s)).collect();
                let got = if k >= 0x8000_0000 {
                    templates.get(c, k).map(<[u32]>::to_vec).unwrap_or_else(|| panic!("{} 0x{k:08X}: the worldentity holds no template row", r[1]))
                } else {
                    let Some(found) = layer_rows.get(&(c, k)) else {
                        assert!(
                            c == RoadContainer::Road && want[0] == k && want[1] == 0 && runtime(want[2]) && runtime(want[3]),
                            "{} 0x{k:08X}: no layer block holds its row {want:08X?}, and it is not a row made at run time",
                            r[1]
                        );
                        made.insert(k);
                        continue;
                    };
                    assert_eq!(found.len(), 1, "{} 0x{k:08X}: the layer blocks hold {} different rows ({:?})", r[1], found.len(), found.iter().map(|f| &f.1).collect::<Vec<_>>());
                    found[0].0.clone()
                };
                for (i, (&g, &v)) in got.iter().zip(&want).enumerate() {
                    if g != v {
                        assert!(
                            c == RoadContainer::Road && (i == 2 || i == 3) && runtime(v),
                            "{} 0x{k:08X} word {i}: the engine's 0x{g:08X} against the capture's 0x{v:08X} ({got:08X?} / {want:08X?})",
                            r[1]
                        );
                        rewired.insert(k);
                    }
                }
                own.rows.insert((c, k), got);
                compared += 1;
            }
            println!("rows made at run time (no layer row): {:08X?}", { let mut m: Vec<_> = made.iter().collect(); m.sort(); m });
            println!("ends rewired to runtime keys: {:08X?}", { let mut m: Vec<_> = rewired.iter().collect(); m.sort(); m });

            // the path assets: the archive's points against the capture's resident asset's
            let mut want_paths: HashMap<u32, Vec<u32>> = HashMap::new();
            for r in p8.iter().filter(|r| r[0] == "path") {
                want_paths.insert(hex(&r[1]), r[4..].iter().map(|s| hex(s)).collect());
            }
            let names: HashSet<u32> = want_paths.keys().copied().collect();
            let got_paths = crate::wad::extract_containers_typed(&mut w, &names, mercs2_formats::types::TYPE_HASH_PATH).unwrap_or_else(|e| panic!("{e}"));
            let mut runtime_paths = 0;
            for (name, want) in &want_paths {
                if made.contains(name) {
                    // a row made at run time names a path after its own key: one made at run time too
                    assert!(!got_paths.contains_key(name), "path 0x{name:08X}: named by a row made at run time, yet the archive carries it");
                    runtime_paths += 1;
                    continue;
                }
                let c = got_paths.get(name).unwrap_or_else(|| panic!("path 0x{name:08X}: the archive does not carry it"));
                let body = mercs2_formats::ucfx::extract_chunk_body(c, b"data").unwrap_or_else(|| panic!("path 0x{name:08X}: no data chunk"));
                let pts = mercs2_formats::path::points(&body).unwrap_or_else(|e| panic!("path 0x{name:08X}: {e}"));
                let got: Vec<u32> = pts.iter().flatten().map(|v| v.to_bits()).collect();
                assert_eq!(&got, want, "path 0x{name:08X}: the archive's points against the capture's asset");
            }

            // the activation on the engine's rows, each single-road case of P19 from an empty table
            struct Src<'a> {
                own: &'a RoadRows,
                templates: &'a RoadRows,
                template_of: HashMap<u32, u32>,
                transforms: HashMap<u32, ([f32; 3], [f32; 4])>,
            }
            impl RoadSource for Src<'_> {
                fn own_row(&self, c: RoadContainer, key: u32) -> Option<&[u32]> {
                    self.own.get(c, key).or_else(|| self.templates.get(c, key))
                }
                fn template_of(&self, key: u32) -> u32 {
                    self.template_of.get(&key).copied().unwrap_or(0)
                }
                fn transform(&self, key: u32) -> Option<([f32; 3], [f32; 4])> {
                    self.transforms.get(&key).copied()
                }
                fn path(&self, _name: u32) -> Option<&PathSpline> {
                    None
                }
            }
            // the engine's template and transform of each key, as `load_layer` and `StreamRoads` make them: the layers'
            // Transform record into a SceneObject row (`GuidMap::set_scene`), read back through GetTransform's row path
            // (`LinkFrame::get_transform` with no RuntimeSceneObject record); against P19's `key` rows (0x6654B0 and
            // 0x665AF0 on the capture)
            let mut src = Src { own: &own, templates: &templates, template_of: HashMap::new(), transforms: HashMap::new() };
            let (mut same_t, mut other_t) = (0, Vec::new());
            for r in p19.iter().filter(|r| r[0] == "key") {
                let k = hex(&r[1]);
                if k >= 0x8000_0000 {
                    assert_eq!((hex(&r[2]), r[3].as_str()), (0, "0"), "template key 0x{k:08X}: the capture gives it a template or a transform");
                    continue;
                }
                let p = placements.get(&k).unwrap_or_else(|| panic!("0x{k:08X}: no layer places it"));
                assert_eq!(p.len(), 1, "0x{k:08X}: the layers place it {} different ways", p.len());
                let (pos, quat, parent) = (p[0].0.map(f32::from_bits), p[0].1.map(f32::from_bits), p[0].2);
                assert_eq!(parent, hex(&r[2]), "0x{k:08X}: the engine's template (Transform.Parent) against 0x6654B0's");
                src.template_of.insert(k, parent);
                let mut guids = mercs2_core::GuidMap::new();
                guids.set_scene(k, mercs2_core::SceneRow { pos, quat, template: parent, state: 0 });
                let row = guids.scene(k).map(|s| s.pos).zip(guids.scene_rotation(k));
                let f = crate::link_tree::LinkFrame::get_transform(None, row).unwrap_or_else(|| panic!("0x{k:08X}: no transform"));
                src.transforms.insert(k, (f.pos, f.quat));
                assert_eq!(r[3], "1", "0x{k:08X}: placed, yet 0x665AF0 gives the capture no transform");
                let want: Vec<u32> = r[4..11].iter().map(|s| hex(s)).collect();
                let got: Vec<u32> = f.pos.iter().chain(f.quat.iter()).map(|v| v.to_bits()).collect();
                if got == want {
                    same_t += 1;
                } else {
                    other_t.push(format!("0x{k:08X} engine {got:08X?} capture {want:08X?}"));
                }
            }
            assert!(other_t.is_empty(), "the engine's transforms against 0x665AF0's: {other_t:#?}");
            println!("transforms: {same_t} equal the capture's 0x665AF0");
            let (mut decided, mut added, mut unmade) = (0, 0, 0);
            for (i, r) in p19.iter().enumerate().filter(|(_, r)| r[0] == "case" && r[1].starts_with('k')) {
                let (call, after) = (&p19[i + 1], &p19[i + 2]);
                assert_eq!((call[0].as_str(), after[0].as_str()), ("call", "after"), "{}: row layout", r[1]);
                let key = hex(&call[2]);
                let (mut t, mut active) = (RoadTable::new(), ActiveRoads::default());
                t.activate(&src, &mut active, key).unwrap_or_else(|e| panic!("0x{key:08X}: {e}"));
                if made.contains(&key) {
                    // no row on the engine's side: nothing, where the exe acted on the row made at run time
                    assert!(active.list().is_empty(), "0x{key:08X}: the engine has no Road row for it");
                    unmade += 1;
                    continue;
                }
                assert_eq!(active.list().len().to_string(), after[2], "0x{key:08X}: added on the engine's rows");
                decided += 1;
                added += active.list().len();
            }
            println!(
                "{compared} capture rows equal the engine's ({} layer blocks, {} template rows; {} made at run time, {} with rewired ends); {} paths equal ({runtime_paths} made at run time); {decided} activations ({added} added) as the exe, {unmade} on rows made at run time",
                blocks.len(),
                templates.rows.len(),
                made.len(),
                rewired.len(),
                want_paths.len()
            );
            assert!(compared > 0 && decided > 0 && added > 0 && !want_paths.is_empty());
        }

        /// No `lineregion` asset is named by two entities, in one layer block or across them: the
        /// `LineRegion` complete places an asset at the first entity of the pool naming it
        /// (`0x45E970`), whose order is not ported (`game_world::StreamingWorld::line_region_complete`
        /// refuses a shared asset), so on the shipped layers that refusal cannot fire.
        #[test]
        fn no_layer_block_names_a_lineregion_twice() {
            let mut w = open_vz_wad();
            let (archive, _) = crate::wad::archive_and_file(&mut w);
            let blocks: Vec<(u16, String)> = archive
                .paths
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    let p = p.to_lowercase();
                    p.contains("layers_static") || p.contains("vz_state")
                })
                .map(|(i, p)| (i as u16, p.clone()))
                .collect();
            let mut within = Vec::new();
            let mut across: std::collections::BTreeMap<u32, std::collections::BTreeSet<(u32, String)>> = Default::default();
            let mut records = 0;
            for (block, path) in &blocks {
                let data = crate::wad::decompress_block_index(&mut w, *block).unwrap_or_else(|e| panic!("{path}: {e}"));
                let mut by_asset: std::collections::BTreeMap<u32, std::collections::BTreeSet<u32>> = Default::default();
                for (k, asset) in mercs2_formats::placement::component_words(&data, "LineRegion").unwrap_or_else(|e| panic!("{path}: {e}")) {
                    records += 1;
                    if asset != 0 {
                        by_asset.entry(asset).or_default().insert(k);
                        across.entry(asset).or_default().insert((k, path.clone()));
                    }
                }
                within.extend(by_asset.into_iter().filter(|(_, keys)| keys.len() > 1).map(|(a, keys)| (a, keys, path.clone())));
            }
            let shared: Vec<(u32, Vec<u32>)> = across
                .iter()
                .map(|(asset, owners)| (*asset, owners.iter().map(|(k, _)| *k).collect::<std::collections::BTreeSet<u32>>().into_iter().collect::<Vec<u32>>()))
                .filter(|(_, keys)| keys.len() > 1)
                .collect();
            println!("{records} LineRegion records in {} layer blocks, {} assets", blocks.len(), across.len());
            assert!(within.is_empty(), "lineregion assets named twice in one block: {within:08X?}");
            assert!(shared.is_empty(), "lineregion assets named by entities of two blocks: {shared:08X?}");
            assert!(records > 0, "the layer blocks carry LineRegion records");
        }

        /// Every retail layer block catalogues, and no entity carrying ground cover carries another
        /// visual, which `add_block` refuses: the executor gives an entity one or the other.
        #[test]
        fn every_retail_layer_block_catalogues_its_ground_cover() {
            let mut w = open_vz_wad();
            let templates = TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap())
                .unwrap_or_else(|e| panic!("{e}"));
            let (archive, _) = crate::wad::archive_and_file(&mut w);
            let blocks: Vec<(u16, String)> = archive
                .paths
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    let p = p.to_lowercase();
                    p.contains("layers_static") || p.contains("vz_state")
                })
                .map(|(i, p)| (i as u16, p.clone()))
                .collect();
            let mut scrubs = 0;
            for (block, path) in &blocks {
                let data = crate::wad::decompress_block_index(&mut w, *block).unwrap_or_else(|e| panic!("{path}: {e}"));
                let mut catalog = PlacedCatalog::default();
                let keys = catalog.add_block(&data, &templates).unwrap_or_else(|e| panic!("{path}: {e}"));
                scrubs += keys.iter().filter(|k| catalog.get(**k).is_some_and(|o| o.scrub.is_some())).count();
            }
            assert_eq!(scrubs, 1043, "{} layer blocks", blocks.len());
        }

        /// The `Health` `+0` the TINY slot rule reads (`0x50FC64`–`0x50FC85`), as the catalog resolves it
        /// (own record, else the template's), equals the captures' on every slot of `C_slot.tsv`
        /// ([render distance §C](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_distance/distance_spec.md))
        /// whose object has a SceneObject and is placed by a layer block of `vz.wad`: present or absent
        /// alike, and the value bit for bit. A key two blocks place with different health is an error.
        #[test]
        fn the_catalogued_health_equals_the_tiny_slots_of_the_captures() {
            let mut w = open_vz_wad();
            let templates = TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap())
                .unwrap_or_else(|e| panic!("{e}"));
            let (archive, _) = crate::wad::archive_and_file(&mut w);
            let blocks: Vec<(u16, String)> = archive
                .paths
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    let p = p.to_lowercase();
                    p.contains("layers_static") || p.contains("vz_state")
                })
                .map(|(i, p)| (i as u16, p.clone()))
                .collect();
            let mut health: std::collections::HashMap<u32, Option<f32>> = Default::default();
            for (block, path) in &blocks {
                let data = crate::wad::decompress_block_index(&mut w, *block).unwrap_or_else(|e| panic!("{path}: {e}"));
                let mut catalog = PlacedCatalog::default();
                for k in catalog.add_block(&data, &templates).unwrap_or_else(|e| panic!("{path}: {e}")) {
                    let h = catalog.get(k).expect("catalogued").health;
                    if let Some(old) = health.insert(k, h) {
                        assert_eq!(old.map(f32::to_bits), h.map(f32::to_bits), "{path}: entity 0x{k:08X} placed twice with different health");
                    }
                }
            }
            let table = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/n12_distance/C_slot.tsv")).expect("C_slot.tsv");
            let mut lines = table.lines().filter(|l| !l.starts_with('#'));
            let cols: Vec<&str> = lines.next().expect("header").split('\t').collect();
            let at = |name: &str| cols.iter().position(|c| *c == name).unwrap_or_else(|| panic!("no column {name}"));
            let (so, guid, h, h0) = (at("so"), at("guid_hex"), at("h"), at("h0"));
            let (mut resolved, mut unplaced) = (0usize, 0usize);
            for l in lines {
                let v: Vec<&str> = l.split('\t').collect();
                if v[so] != "1" {
                    continue;
                }
                let key = u32::from_str_radix(v[guid], 16).expect("guid");
                let Some(&have) = health.get(&key) else {
                    unplaced += 1;
                    continue;
                };
                let want = (v[h] == "1").then(|| u32::from_str_radix(v[h0], 16).expect("h0"));
                assert_eq!(have.map(f32::to_bits), want, "slot object 0x{key:08X}: {l}");
                resolved += 1;
            }
            println!("C_slot health: {resolved} slots resolved by the layer blocks, {unplaced} objects no layer block places");
            assert!(resolved > 0, "no captured slot object is placed by a layer block");
        }

        /// Loading the `layers_static` block's 173 layers one container at a time places exactly what
        /// reading the block whole places: the same entities with the same node sources, terrain
        /// tiles, lights, landing pads, names and population regions. Every placement reader must
        /// accept a lone layer container (`ucfx::placement_containers`); one that read nothing from a
        /// container would surface here as a missing record, not as an error.
        #[test]
        fn static_layer_containers_place_what_the_whole_block_places() {
            use mercs2_formats::placement::{light_inventory, load_landing_zones, load_terrain_tiles, placed_names};
            let mut w = open_vz_wad();
            let ls = retail_layers_static();
            let templates = TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap())
                .unwrap_or_else(|e| panic!("{e}"));
            let layers = block_layers(&ls);
            assert_eq!(layers.len(), 173, "layers_static carries 173 layer containers");

            let mut whole = PlacedCatalog::default();
            whole.add_block(&ls, &templates).unwrap_or_else(|e| panic!("whole block: {e}"));
            let mut per = PlacedCatalog::default();
            let (mut tiles, mut lights, mut pads, mut names) = (0usize, 0usize, 0usize, 0usize);
            let mut regions = Vec::new();
            for &l in &layers {
                let c = layer_container(&mut w, l)
                    .unwrap_or_else(|e| panic!("layer 0x{l:08X}: {e}"))
                    .unwrap_or_else(|| panic!("layer 0x{l:08X} has no type-9 asset"));
                assert!(c.starts_with(b"UCFX"), "a layer asset is one UCFX container");
                per.add_block(&c, &templates).unwrap_or_else(|e| panic!("layer 0x{l:08X}: {e}"));
                tiles += load_terrain_tiles(&c).unwrap_or_else(|e| panic!("{e}")).len();
                lights += light_inventory(&c).len();
                pads += load_landing_zones(&c).len();
                names += placed_names(&c).len();
                regions.extend(population_region_sources(&c).unwrap_or_else(|e| panic!("layer 0x{l:08X}: {e}")));
            }
            assert_eq!(per.len(), whole.len(), "the same number of placed entities");
            for o in whole.iter() {
                assert_eq!(per.get(o.key), Some(o), "entity 0x{:08X} differs between the two reads", o.key);
            }
            assert_eq!(tiles, load_terrain_tiles(&ls).unwrap_or_else(|e| panic!("{e}")).len(), "terrain tiles");
            assert_eq!(lights, light_inventory(&ls).len(), "lights");
            assert_eq!(pads, load_landing_zones(&ls).len(), "landing pads");
            assert_eq!(names, placed_names(&ls).len(), "names");
            let mut whole_regions = population_region_sources(&ls).unwrap_or_else(|e| panic!("whole block: {e}"));
            let key = |s: &PopulationRegionSource| s.key;
            regions.sort_by_key(key);
            whole_regions.sort_by_key(key);
            assert_eq!(regions, whole_regions, "population regions");
            assert!(tiles > 0 && lights > 0 && pads > 0 && names > 0 && !regions.is_empty(), "every record kind is present");
        }

        /// The opening boat (`VzaCon001_StartingBoat`, key `0x000B378F` of layer `0x43DC30EE`) is placed
        /// as what its template `Speed Boat` is: a boat, with that template's four seats and its
        /// `_BoatPhysics` record. `mercs2_probe layer --near -1726.968 2068.791 3` shows the placement.
        #[test]
        fn a_placed_entity_of_a_vehicle_template_is_a_vehicle() {
            use crate::spawn::Archetype;
            use crate::vehicle::VehicleClass;
            let mut w = open_vz_wad();
            let templates = TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap())
                .unwrap_or_else(|e| panic!("{e}"));
            let c = layer_container(&mut w, 0x43DC_30EE).unwrap_or_else(|e| panic!("{e}")).expect("the layer is in vz.wad");
            let mut catalog = PlacedCatalog::default();
            catalog.add_block(&c, &templates).unwrap_or_else(|e| panic!("{e}"));
            let boat = catalog.get(0x000B_378F).expect("the layer places the boat");
            assert_eq!(boat.parent, 0x8000_6A22, "its template is Speed Boat");
            assert_eq!(boat.archetype, Archetype::Vehicle(VehicleClass::Boat));
            assert!(!boat.runtime);
            assert_eq!(templates.seats[&boat.parent].len(), 4);
            assert_eq!(templates.boats[&boat.parent].max_speed, 120.0);
            // Every placed entity of the layer that is not of a vehicle or character template is a prop.
            let props = catalog.iter().filter(|o| o.archetype == Archetype::Prop).count();
            println!("layer 0x43DC30EE: {} placed, {props} props", catalog.len());
        }

        /// The spotlights of the new-game layer `0x43DC30EE` are built from these records
        /// (`_global_spotlight`, template `0x8000AAB7`):
        /// - Their template carries one `Door` on node 4 (`0x5E99F424`): 60 degrees about +X,
        ///   1.5 s each way, opened when built. It also carries one "default" AnimationResponse,
        ///   the looping swivel clip `0x68C0FEB2` (`mercs2_probe we-template 0x8000AAB7`).
        /// - `0x000CC784` and `0x000CC785` carry their own 45-degree Door, which replaces the
        ///   template's. The NG capture's runtime of 784 holds exactly one Door at 0.7853982 rad
        ///   (notes `prop_behaviours/gates/spotlights_NG.tsv`).
        /// - `0x000CC786` and `0x000CC787` use the template's.
        #[test]
        fn the_spotlights_door_and_animation_response_records() {
            use mercs2_formats::bone_controllers::{AnimationResponseRecord, DoorRecord, MESSAGE_DEFAULT};
            let mut w = open_vz_wad();
            let templates = TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap())
                .unwrap_or_else(|e| panic!("{e}"));
            let c = layer_container(&mut w, 0x43DC_30EE).unwrap_or_else(|e| panic!("{e}")).expect("the layer is in vz.wad");
            let mut catalog = PlacedCatalog::default();
            catalog.add_block(&c, &templates).unwrap_or_else(|e| panic!("{e}"));
            let door = |angle: f32| DoorRecord { kind: 0, name: 0x1BC8_ADC4, node: 0x5E99_F424, axis: [1.0, 0.0, 0.0], open_angle: angle, time_to_open: 1.5, time_to_close: 1.5, start_open: 1 };
            let swivel = AnimationResponseRecord { name: 0xF762_18DD, message_type: 0, message: MESSAGE_DEFAULT, animation: 0x68C0_FEB2, looped: 1 };
            assert_eq!(templates.doors[&0x8000_AAB7], vec![door(60.0)]);
            assert_eq!(templates.animation_responses[&0x8000_AAB7], vec![swivel]);
            for (key, angle) in [(0x000C_C784u32, 45.0f32), (0x000C_C785, 45.0), (0x000C_C786, 60.0), (0x000C_C787, 60.0)] {
                let o = catalog.get(key).unwrap_or_else(|| panic!("the layer places 0x{key:08X}"));
                assert_eq!(o.parent, 0x8000_AAB7, "0x{key:08X} is a _global_spotlight");
                let r = catalog.entity_records(key, &templates).expect("catalogued");
                assert_eq!(r.doors, vec![door(angle)], "0x{key:08X}");
                assert_eq!(r.animation_responses, vec![swivel], "0x{key:08X}");
                assert!(r.door_couplings.is_empty(), "0x{key:08X}");
                assert!(r.carries(mercs2_formats::bone_controllers::DOOR) && r.carries(mercs2_formats::bone_controllers::ANIMATION_RESPONSE), "0x{key:08X}");
                assert_eq!(r.classes, templates.controller_classes[&0x8000_AAB7] | catalog.own_records.get(&key).map_or(0, |o| o.classes), "0x{key:08X}");
            }
        }

        /// The spotlight template `_global_spotlight`.
        const SPOTLIGHT_TEMPLATE: u32 = 0x8000_AAB7;

        /// What `GetState` answers each Door of the new-game layer `0x43DC30EE` at activation (the
        /// layer and the model containers are read from `vz.wad`, the base archive; the template
        /// records through the mounted stack). The four spotlights' door node is no node of their
        /// model's machine (`0xF747670D`: 6 nodes, none is node 4): the answer is 0. Any other Door
        /// of the layer (the Huey's, whose door nodes are machine nodes) stands in a state that does
        /// not block the handler's post.
        #[test]
        fn no_spotlight_door_poses_a_machine_node() {
            let mut w = open_vz_wad();
            let templates = TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap())
                .unwrap_or_else(|e| panic!("{e}"));
            let c = layer_container(&mut w, 0x43DC_30EE).unwrap_or_else(|e| panic!("{e}")).expect("the layer is in vz.wad");
            let mut catalog = PlacedCatalog::default();
            catalog.add_block(&c, &templates).unwrap_or_else(|e| panic!("{e}"));
            let mut checked = 0;
            let mut spotlights = 0;
            let mut with_machine = 0;
            for o in catalog.iter() {
                let key = o.key;
                let r = catalog.entity_records(key, &templates).expect("catalogued");
                if r.doors.is_empty() {
                    continue;
                }
                let model = o.model.unwrap_or_else(|| panic!("0x{key:08X} carries a Door and has no model"));
                let container = crate::wad::extract_container(&mut w, model).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"));
                let machine = mercs2_formats::orchestrator::parse_state_machine(&container);
                with_machine += usize::from(machine.is_some());
                for d in &r.doors {
                    let state = mercs2_anim::bone_controllers::door_model_state(key, machine.as_ref(), &Default::default(), d.node, false).unwrap_or_else(|e| panic!("{e}"));
                    println!("0x{key:08X} template 0x{:08X} model 0x{model:08X} door node 0x{:08X}: model state {state:?}", o.parent, d.node);
                    if o.parent == SPOTLIGHT_TEMPLATE {
                        assert!(matches!(state, None | Some(0)), "0x{key:08X}: the spotlight's door node 0x{:08X} is a node of the machine of model 0x{model:08X} (state {state:?})", d.node);
                        spotlights += 1;
                    } else {
                        assert!(
                            !matches!(state, Some(s) if s == mercs2_anim::bone_controllers::DANGLING_STATE || s == mercs2_anim::bone_controllers::GONE_STATE),
                            "0x{key:08X}: door node 0x{:08X} stands in a state that blocks the message handler's post at activation",
                            d.node
                        );
                    }
                    checked += 1;
                }
            }
            println!("layer 0x43DC30EE: {checked} doors checked, {with_machine} entities with a machine");
            assert_eq!(spotlights, 4, "the four spotlights carry a Door each");
        }

        /// TASK-B confirm: `PopulationSimpleSpawner` is a plain keyed COMP in the retail `layers_static`
        /// block and the content loader feeds real spawner instances (at joined-Transform anchors, with the
        /// recovered SpawnerGroup) into an empty `SimpleSpawnerManager`.
        #[test]
        fn live_register_population_spawners_from_layers_static() {
            let ls = retail_layers_static();
            // The COMP must parse as plain-keyed (stride 4+112) and produce records — the probe result.
            let mut pss_groups = 0usize;
            for g in walk_comp_groups(&ls) {
                if g.name.as_deref() != Some("PopulationSimpleSpawner") {
                    continue;
                }
                pss_groups += 1;
                let schema = g.schema().expect("PopulationSimpleSpawner carries a schm");
                assert_eq!(schema.payload_stride, 112, "recovered PSS stride is 112 (0x70)");
                assert!(!schema.is_variable_length(), "PSS is fixed-stride, not variable/bucketed");
                if let Some(data) = g.data.as_ref() {
                    assert_eq!(data.len() % (4 + 112), 0, "PSS data divides exactly by the 116-B record");
                    assert!(schema.deserialize_records(data).is_some(), "PSS deserializes as plain keyed");
                }
            }
            assert!(pss_groups > 0, "layers_static must carry PopulationSimpleSpawner COMPs");

            // The loader feeds real spawners into a fresh (empty) population, checked against the shipped
            // unit lists.
            let mut assets = crate::asset::AssetSource::discover(&vz_wad_path(), &[]).expect("asset source");
            let templates = TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = crate::game_world::PopulationData::load(&mut assets, &templates).unwrap_or_else(|e| panic!("{e}"));
            let mut pop = crate::population::PopulationWorld::new();
            pop.units = data.catalog;
            assert_eq!(pop.spawners.spawners().len(), 0, "starts empty (the bug this fixes)");
            let n = register_population_spawners(&ls, &mut pop).unwrap_or_else(|e| panic!("{e}"));
            assert!(n >= 1, "must register at least one spawner from world data");
            assert_eq!(pop.spawners.spawners().len(), n, "every registered spawner lands in the pool");
            // Every registered spawner sits at a real (non-origin) world anchor and a valid group, and
            // its units come from a shipped list whose every unit is a loaded template.
            for sp in pop.spawners.spawners() {
                assert!(sp.group < crate::population::SPAWNER_GROUP_ENUM_COUNT, "a SimpleSpawnerGroupEnum value");
                assert!(
                    sp.transform.translation != mercs2_core::glam::Vec3::ZERO,
                    "spawner anchored at its joined Transform, not the identity Position blob"
                );
                for u in pop.units.units_of(sp.choice.unit_list).filter(|&u| u != 0) {
                    assert!(templates.keys.contains(&u), "unit 0x{u:08X} of list 0x{:08X} has a template", sp.choice.unit_list);
                }
            }
            eprintln!("[task-b] registered {n} PopulationSimpleSpawner instances from layers_static");
        }

        /// The transit landing pads read out of the REAL retail `LandingZone` COMP.
        ///
        /// Every number here is measured from the shipped block, and each is separately corroborated by the
        /// vendored Lua, which is what makes them assertable rather than merely observed:
        /// - 46 records = 23 zones × 2 co-op player slots.
        /// - The zone set `1..8, 12, 15..18, 20..25, 27..30` is exactly the set `vz/wifhqdata.lua`'s
        ///   `nLandingZone`/`nAltLandingZone` fields reference ([`docs/mercs2-luacd/04_tutorials_wifdata.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/mercs2-luacd/04_tutorials_wifdata.md)
        ///   §2.5); the seven gaps appear nowhere in the corpus.
        /// - All 46 pads carry a `Name` of the form `<zone>_<faction>_<site>_lz_player{one,two}` — the
        ///   names the shipped Lua also resolves by hand (`resident/mrxsupport.lua:606-610`,
        ///   `vz/wifpmcinterior.lua:2108`, `vz/wifhqdata.lua:128` for zone 12 slot 1).
        /// One `LandingZone` record joined by key to its entity's `Transform` and `Name`.
        #[derive(Debug)]
        struct Pad {
            zone: u32,
            slot: u32,
            name: Option<String>,
            pos: [f32; 3],
        }

        /// Every landing pad of a placement block, sorted by `(zone, slot)`. A record whose key has no
        /// `Transform` is an error: every pad is an addressable world object.
        fn landing_zone_pads(block: &[u8]) -> Vec<Pad> {
            let mut xf: std::collections::HashMap<u32, ([f32; 3], Option<String>)> = std::collections::HashMap::new();
            for p in mercs2_formats::placement::load_placements(block).unwrap_or_else(|e| panic!("placements: {e}")) {
                xf.entry(p.key).or_insert((p.pos, p.name.map(|n| n.to_ascii_lowercase())));
            }
            let mut out: Vec<Pad> = mercs2_formats::placement::load_landing_zones(block)
                .into_iter()
                .map(|r| {
                    let (pos, name) = xf.get(&r.key).cloned().unwrap_or_else(|| panic!("pad 0x{:08X} has no Transform", r.key));
                    Pad { zone: r.zone, slot: r.slot, name, pos }
                })
                .collect();
            out.sort_by_key(|p| (p.zone, p.slot));
            out
        }

        #[test]
        fn live_landing_zone_pads_if_wad_present() {
            let ls = retail_layers_static();
            let pads = landing_zone_pads(&ls);
            assert_eq!(pads.len(), 46, "retail vz authors 23 landing zones × 2 player slots");

            let zones: Vec<u32> = {
                let mut z: Vec<u32> = pads.iter().map(|p| p.zone).collect();
                z.dedup();
                z
            };
            assert_eq!(
                zones,
                vec![1, 2, 3, 4, 5, 6, 7, 8, 12, 15, 16, 17, 18, 20, 21, 22, 23, 24, 25, 27, 28, 29, 30],
                "the sparse zone set the shipped Lua indexes by absolute number"
            );

            // Exactly one pad per (zone, slot); slots are only ever 1 or 2.
            for z in &zones {
                let mut slots: Vec<u32> = pads.iter().filter(|p| p.zone == *z).map(|p| p.slot).collect();
                slots.sort_unstable();
                assert_eq!(slots, vec![1, 2], "zone {z} must have one pad per player slot");
            }

            // The name convention, where a name exists: `<zone>_…_lz_player{one,two}`.
            let named = pads.iter().filter(|p| p.name.is_some()).count();
            assert_eq!(named, 46, "all 46 retail pads carry a Name COMP");
            for p in pads.iter().filter(|p| p.name.is_some()) {
                let n = p.name.as_deref().unwrap();
                let want_slot = if p.slot == 1 { "_playerone" } else { "_playertwo" };
                assert!(
                    n.starts_with(&format!("{:02}_", p.zone)),
                    "pad name {n:?} must be prefixed with its zone number ({})",
                    p.zone
                );
                // Only the `player{one,two}` tail is asserted: zone 3 slot 1 ships as
                // `03_mar_airport_llz_playerone` — a typo in the retail data, reproduced not repaired.
                assert!(n.ends_with(want_slot), "pad name {n:?} must end with {want_slot}");
            }

            // Every pad has a distinct authored position (they are physical touchdown spots).
            let mut seen = std::collections::HashSet::new();
            for p in &pads {
                let key = (p.pos[0].to_bits(), p.pos[1].to_bits(), p.pos[2].to_bits());
                assert!(seen.insert(key), "two pads share a position: {p:?}");
            }
        }

        /// The landing zones a LIVE RETAIL RUN reports, transcribed from the PMC Blackbox capture
        /// `game-files/pmc_blackbox-mattias-save-end-game.log` (an ASI loader hooking the shipped build's
        /// stripped `Debug.Printf`). Each line is `MrxTransit.LoadSingleton` replaying the SAVE's transit
        /// blob — `mrxtransit.lua:399` in the vendored corpus:
        ///
        /// ```text
        /// [lua] Landing zone 28 affiliated with Pir (nil)  @mrxtransit:669
        /// ```
        ///
        /// so this is the end-game save's faction ownership, not authored world data. It is transcribed
        /// rather than parsed at test time because the capture is a 500 KB machine-local artifact; the
        /// zone/faction pairs are the whole of what it contributes.
        const RETAIL_CAPTURE_AFFILIATIONS: [(u32, &str); 22] = [
            (1, "Pmc"), (2, "Oil"), (3, "Oil"), (4, "Gur"), (5, "Gur"), (7, "All"), (8, "Pir"),
            (12, "Chi"), (15, "Oil"), (16, "Oil"), (17, "Gur"), (18, "Gur"), (20, "All"), (21, "All"),
            (22, "All"), (23, "Chi"), (24, "Chi"), (25, "Chi"), (27, "Pir"), (28, "Pir"), (29, "Oil"),
            (30, "Chi"),
        ];

        /// **Cross-check of the `LandingZone` COMP against a live retail run.**
        ///
        /// `live_landing_zone_pads_if_wad_present` above proves what the shipped WORLD DATA authors. This
        /// proves the same set is what the shipped GAME actually enumerates at runtime, from a completely
        /// independent source: a hooked-log capture of retail play. Two sources that could disagree and
        /// do not.
        ///
        /// The one difference is the interesting part. The capture affiliates 22 zones; the COMP authors
        /// 23. The missing one is zone **6**, and `mrxtransit.lua`'s `Reset` singles out exactly that zone:
        ///
        /// ```lua
        /// if _tLandingZones[6] then
        ///   _tLandingZones[6].bFake = true
        /// end
        /// ```
        ///
        /// A fake pad is never faction-affiliated, so it never reaches the `LoadSingleton` print. The
        /// capture and the shipped script therefore corroborate each other on the one zone where the two
        /// enumerations differ, which is what makes 23-vs-22 evidence rather than a discrepancy.
        #[test]
        fn retail_capture_corroborates_the_authored_landing_zone_set() {
            let ls = retail_layers_static();
            let authored: std::collections::BTreeSet<u32> =
                landing_zone_pads(&ls).iter().map(|p| p.zone).collect();
            let captured: std::collections::BTreeSet<u32> =
                RETAIL_CAPTURE_AFFILIATIONS.iter().map(|(z, _)| *z).collect();

            const FAKE_ZONE: u32 = 6; // mrxtransit.lua Reset(): `_tLandingZones[6].bFake = true`
            assert!(
                !captured.contains(&FAKE_ZONE),
                "zone {FAKE_ZONE} is the bFake pad; a live run must never affiliate it"
            );
            assert_eq!(
                authored.difference(&captured).copied().collect::<Vec<u32>>(),
                vec![FAKE_ZONE],
                "the ONLY authored zone a live run does not affiliate is the fake one"
            );
            assert!(
                captured.is_subset(&authored),
                "every zone the live game enumerated must exist in the authored COMP; strays: {:?}",
                captured.difference(&authored).collect::<Vec<_>>()
            );

            // The affiliations name real factions — the abbreviations `MrxFactionManager.GetFactionAbbrevs`
            // returns, which the same capture lists as it arms each one's attitude events.
            const FACTIONS: [&str; 8] = ["All", "Chi", "Civ", "Gur", "Oil", "Pir", "Pmc", "Vza"];
            for (zone, faction) in RETAIL_CAPTURE_AFFILIATIONS {
                assert!(FACTIONS.contains(&faction), "zone {zone}: unknown faction {faction:?}");
            }
        }

        /// Live end-to-end proof that the E1 schema deserializer is wired into the world-load path and
        /// that the population regions' records read.
        ///
        /// Asserts, against the real retail `layers_static` block:
        ///   1. the schema path deserializes many generic COMP records (≥ 2000) across many classes,
        ///   2. every ModelName hash it reads AGREES with the bespoke `placement` oracle (no drift on the
        ///      overlap),
        ///   3. [`population_region_sources`] reads every `PopulationDensity` record the schema path
        ///      reads, with the same entity keys.
        #[test]
        fn live_schema_and_region_wire_if_wad_present() {
            let ls = retail_layers_static();

            // Seam A — schema-driven generic COMP deserialize + oracle agreement.
            let (reg, stats) = load_schema_components(&ls);
            println!(
                "[schema-test] classes={} generic_groups={} generic_records={} | ModelName {}/{} agree | pool_budget_total={}",
                stats.classes, stats.generic_groups, stats.generic_records,
                stats.model_agree, stats.model_checked, reg.total_budget()
            );
            assert!(stats.classes >= 10, "expected many registered classes, got {}", stats.classes);
            assert!(
                stats.generic_records >= 2000,
                "expected ≥2000 generic COMP records deserialized, got {}",
                stats.generic_records
            );
            // The schema path must agree with the oracle exactly where they overlap.
            assert!(stats.model_checked > 0 && stats.model_agree == stats.model_checked,
                "ModelName hash disagreed with oracle: {}/{}", stats.model_agree, stats.model_checked);

            // Descriptor lookups resolve real classes registered from schm.
            assert!(reg.get_by_name("HibernationControl").is_some(), "HibernationControl not registered");
            assert!(reg.get_by_name("PopulationDensity").is_some(), "PopulationDensity not registered");

            // Seam B — the PopulationDensity records the region add reads, against the schema path's.
            let mut schema_keys = Vec::new();
            for g in walk_comp_groups(&ls) {
                if g.name.as_deref() != Some("PopulationDensity") {
                    continue;
                }
                let schema = g.schema().expect("a PopulationDensity schm");
                let data = g.data.as_ref().expect("PopulationDensity data");
                schema_keys.extend(schema.deserialize_records(data).expect("PopulationDensity records").iter().map(|r| r.entity_key));
            }
            let sources = population_region_sources(&ls).unwrap_or_else(|e| panic!("{e}"));
            let source_keys: Vec<u32> = sources.iter().map(|s| s.key).collect();
            assert!(!source_keys.is_empty(), "layers_static carries PopulationDensity records");
            assert_eq!(source_keys, schema_keys, "the region records and the schema path's agree");
            println!(
                "[schema-test] layers_static: {} PopulationDensity records, {} with a LineRegion",
                sources.len(),
                sources.iter().filter(|s| s.line.is_some()).count()
            );
        }
    }
}

// ── W7 relocations: boot mechanism moved out of the game's `world.rs` ─────────────────────────────
//   These were hand-rolled in `mercs2_game::world` (recovered from the deleted engine bin); they are
//   engine world/terrain utilities, so they live next to the `HeightMap` + placement helpers they use.

/// Build the DEBUG placement-marker mesh (`--markers`): one upright tetra per placement, colour-coded
/// by class (PMC-subset warm orange / off-map yellow / ordinary cool blue). Vertex-colour only.
/// Relocated verbatim from `mercs2_game::world::build_placement_markers` — pure geometry over the
/// placement records, using this module's own `placement_is_pmc_subset` / `is_out_of_bounds`.
pub fn build_placement_markers(
    placements: &[mercs2_formats::placement::Placement],
) -> (Vec<crate::mesh::Vertex>, Vec<u32>, Vec<crate::mesh::DrawGroup>) {
    const H: f32 = 3.0; // marker height (m)
    const R: f32 = 0.9; // marker base half-width (m)
    // Upright tetra: apex above, 3 base corners. (LH +Y up.)
    let local: [[f32; 3]; 4] =
        [[0.0, H, 0.0], [-R, 0.0, -R], [R, 0.0, -R], [0.0, 0.0, R]];
    let faces: [[u32; 3]; 4] = [[0, 2, 1], [0, 3, 2], [0, 1, 3], [1, 2, 3]];
    let mut verts: Vec<crate::mesh::Vertex> = Vec::with_capacity(placements.len() * 4);
    let mut indices: Vec<u32> = Vec::with_capacity(placements.len() * 12);
    for p in placements {
        let color = if placement_is_pmc_subset(p) {
            [0.95, 0.35, 0.10] // PMC/base subset: warm orange
        } else if is_out_of_bounds(&p.pos) {
            [0.95, 0.90, 0.15] // off-map candidate: yellow
        } else {
            [0.20, 0.55, 0.90] // ordinary placement: cool blue
        };
        let base = verts.len() as u32;
        for l in &local {
            verts.push(crate::mesh::Vertex {
                pos: [p.pos[0] + l[0], p.pos[1] + l[1], p.pos[2] + l[2]],
                color: [color[0], color[1], color[2], 1.0],
                uv: [0.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
                joints: [0, 0, 0, 0],
                weights: [255, 0, 0, 0],
            });
        }
        for f in &faces {
            indices.push(base + f[0]);
            indices.push(base + f[1]);
            indices.push(base + f[2]);
        }
    }
    let draws = vec![crate::mesh::DrawGroup {
        index_start: 0,
        index_count: indices.len() as u32,
        diffuse: None, // vertex-color only (white fallback texture)
        ..Default::default()
    }];
    (verts, indices, draws)
}

/// World-space collision triangles of a placed renderable mesh: rotate each vertex by `quat` and
/// translate by `pos`, emitting one `[Vec3; 3]` per index triple. The single builder behind the
/// game's per-cell / per-interior-shell / per-prop collision loops (they differ only in whether they
/// pass a rotation). Pass the identity quat `[0,0,0,1]` for translate-only placement.
pub fn mesh_collision_tris(
    verts: &[crate::mesh::Vertex],
    indices: &[u32],
    pos: [f32; 3],
    quat: [f32; 4],
) -> Vec<[mercs2_core::glam::Vec3; 3]> {
    use mercs2_core::glam::{Quat, Vec3};
    let tr = Vec3::from(pos);
    let q = Quat::from_xyzw(quat[0], quat[1], quat[2], quat[3]);
    indices
        .chunks_exact(3)
        .map(|idx| {
            let w = |i: u32| q * Vec3::from(verts[i as usize].pos) + tr;
            [w(idx[0]), w(idx[1]), w(idx[2])]
        })
        .collect()
}

impl HeightMap {
    /// Sample this render `HeightMap` onto a regular grid → a `mercs2_physics::Heightmap` the fleet
    /// physics can raycast (K2 S3). The terrain extent is the engine's ±4000 m world square; a
    /// 257×257 grid (~31 m cells) bilinearly interpolates smoothly enough for vehicle ground contact.
    /// The render `HeightMap` keeps the exact triangles for the player walk; this is the physics-side
    /// heightfield. Relocated from `mercs2_game::world::heightmap_to_physics`.
    pub fn to_physics_heightmap(&self) -> crate::physics::Heightmap {
        const W: usize = 257;
        const MIN: f32 = -4000.0;
        const MAX: f32 = 4000.0;
        let cell = (MAX - MIN) / (W as f32 - 1.0);
        let mut heights = Vec::with_capacity(W * W);
        for iz in 0..W {
            let z = MIN + iz as f32 * cell;
            for ix in 0..W {
                let x = MIN + ix as f32 * cell;
                heights.push(self.height_at(x, z));
            }
        }
        crate::physics::Heightmap::new(MIN, MIN, cell, W, W, heights)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_or_name_reads_hex_only_after_0x() {
        assert_eq!(hash_or_name("0x4D4F42B5"), Ok(0x4D4F_42B5));
        assert_eq!(hash_or_name("0X4d4f42b5"), Ok(0x4D4F_42B5));
        assert_eq!(hash_or_name("dead"), Ok(mercs2_formats::hash::pandemic_hash_m2("dead")));
        assert_eq!(hash_or_name("al_hum_soldier_elitea_ub"), Ok(0x037C_DC9B));
        assert!(hash_or_name("0xnothex").is_err());
    }

    #[test]
    fn aset_names_keeps_named_rows_and_rejects_a_row_without_a_hash() {
        let dir = std::env::temp_dir().join("mercs2_engine_aset_names_test");
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.csv");
        std::fs::write(&good, "asset_hash,name,rest\n0x00000001,one,x\n0x00000002,,y\n").unwrap();
        let names = aset_names(&good).unwrap();
        assert_eq!(names.len(), 1);
        assert_eq!(names.get(&1).map(String::as_str), Some("one"));

        let bad = dir.join("bad.csv");
        std::fs::write(&bad, "asset_hash,name\n0x00000001,one\nnope,two\n").unwrap();
        let e = aset_names(&bad).unwrap_err();
        assert!(e.ends_with("bad.csv:3: \"nope\" is not a 0x hash"), "{e}");
    }
}

