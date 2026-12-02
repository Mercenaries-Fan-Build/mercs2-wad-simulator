//! Builder behaviour against the retail WADs.
//!
//! Game-gated: built by the `retail` feature (`cargo xtask retail-test`), these read the retail
//! vz.wad named by the repo-root `.mercs2-local.toml` and fail if it is absent. The hermetic builder
//! tests are in `build.rs`.

mod common {
    pub mod build;
}

use common::build::{
    anim_tracks, anim_trnm, fake_png, raw_shipment, read_back_animation, read_back_movie, scratch,
    shipment, solid_png, tiny_gfx_movie, ANIM_CLIP,
};
use mercs2_quartermaster::build::{self, BuildError, Destination};
use mercs2_quartermaster::compat::PlanInput;
use mercs2_quartermaster::discover;
use mercs2_quartermaster::link;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// edit_state_machine — the destruction writer, end to end
// ---------------------------------------------------------------------------

/// The FIRST destructible model in the stack whose chain has `rungs` rungs — scanned by hash so the
/// test never depends on knowing a retail name. Returns a `0x…` target (the manifest accepts a bare
/// hash anywhere a name goes) and the model's chain. Panics when the stack carries none.
fn a_destructible(game: &mut mercs2_quartermaster::GameStack, rungs: usize) -> (String, mercs2_quartermaster::game::ModelChain) {
    use mercs2_formats::types::TYPE_ID_MODEL;
    for hash in game.asset_hashes(TYPE_ID_MODEL) {
        let chain = game.model_chain(hash).unwrap_or_else(|e| panic!("{e}")).expect("a model row");
        if chain.rungs.len() == rungs && mercs2_formats::orchestrator::parse_state_machine(&chain.rungs[0].container).is_some() {
            return (format!("0x{hash:08X}"), chain);
        }
    }
    panic!("no model in the retail stack carries a state machine and {rungs} rung(s)")
}

/// The single entry of a single-entry block: its entry and its container.
fn only_entry(block: &mercs2_formats::patch_wad::PatchBlock) -> (mercs2_formats::ucfx::BlockTableEntry, Vec<u8>) {
    let dec = mercs2_formats::sges::decompress_sges(&block.compressed_data).expect("sges");
    let (count, entries) = mercs2_formats::ucfx::parse_block_entry_table(&dec);
    assert_eq!(count, 1, "{} must be a single-entry block", block.path_string);
    let pos = 4 + 16;
    (entries[0].clone(), dec[pos..pos + entries[0].chunk_size as usize].to_vec())
}

/// Every row's chain in a read-back WAD, `_P000` first, after checking what the engine needs of it:
/// each block the row names exists and holds the row's asset exactly once (`aset_refcheck`'s rule).
fn chains_hold(contents: &mercs2_formats::patch_wad::PatchWadContents) -> std::collections::BTreeMap<u32, Vec<usize>> {
    let mut out = std::collections::BTreeMap::new();
    for (bi, block) in contents.blocks.iter().enumerate() {
        for row in &block.aset_entries {
            let mut chain = vec![bi];
            for v in [row.u32_2 & 0xFFFF, row.u32_1 >> 16, row.u32_1 & 0xFFFF] {
                if v == 0xFFFF {
                    break;
                }
                chain.push(v as usize);
            }
            for &b in &chain {
                let target = contents.blocks.get(b).unwrap_or_else(|| panic!("0x{:08X} names block {b} of {}", row.asset_hash, contents.blocks.len()));
                let dec = mercs2_formats::sges::decompress_sges(&target.compressed_data).expect("sges");
                let (_, entries) = mercs2_formats::ucfx::parse_block_entry_table(&dec);
                let held = entries.iter().filter(|e| e.name_hash == row.asset_hash).count();
                assert_eq!(held, 1, "block {b} ({}) holds 0x{:08X} {held} time(s)", target.path_string, row.asset_hash);
            }
            out.insert(row.asset_hash, chain);
        }
    }
    out
}

/// What every re-emitted chain must be, against the chain the stack ships: one block per rung, the
/// row naming them in order, `_P000` holding `p000` and each finer rung its retail container byte for
/// byte, each entry's third word the byte sum of the containers before it, and each block's tier byte
/// its source block's.
fn assert_chain_carried(contents: &mercs2_formats::patch_wad::PatchWadContents, shipped: &mercs2_quartermaster::game::ModelChain, p000: &[u8]) {
    let chains = chains_hold(contents);
    let chain = &chains[&shipped.hash];
    assert_eq!(chain.len(), shipped.rungs.len(), "every rung the row names ships: {chain:?}");
    let mut before = 0u32;
    for (n, (&b, rung)) in chain.iter().zip(&shipped.rungs).enumerate() {
        let block = &contents.blocks[b];
        let (entry, container) = only_entry(block);
        assert_eq!(entry.name_hash, shipped.hash);
        assert_eq!(entry.field_c, before, "_P{n:03}'s third word is the byte sum of the rungs before it");
        assert_eq!(block.packed_field >> 24, rung.packed_field >> 24, "_P{n:03} keeps its source block's tier");
        assert_eq!(block.packed_field >> 24, n as u32, "retail's tier is the rung");
        let expected = if n == 0 { p000 } else { rung.container.as_slice() };
        assert!(container == expected, "_P{n:03}'s container is not what it should carry");
        before += container.len() as u32;
    }
}

/// ★ edit_state_machine, end to end against retail, on a model whose near geometry is in finer rungs:
/// a NO-OP edit (extract the machine, change nothing, rebuild) ships the model's whole chain — the
/// `_P000` container byte-identical to the base, every finer rung carried byte for byte at its tier,
/// and nothing else.
#[test]
fn edit_state_machine_noop_carries_the_whole_chain() {
    let mut game = retail_game();
    let target = "al_veh_boat_destroyer";
    let shipped = game.model_chain(mercs2_quartermaster::manifest::asset_hash(target)).unwrap().expect("the destroyer");
    assert_eq!(shipped.rungs.len(), 3, "the destroyer ships _P000, _P001 and _P002");

    let sm = mercs2_formats::orchestrator::parse_state_machine(&shipped.rungs[0].container).unwrap();
    let yaml = mercs2_quartermaster::states::extract(&sm, |_| None);
    let dir = scratch("esm_noop");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/states.yaml"), &yaml).unwrap();
    let s = shipment(&dir, &format!("  - kind: edit_state_machine\n    target: {target}\n    states: src/states.yaml\n"));

    let report = build::build(&s, Some(&mut game), None, None, None, None).expect("edit_state_machine must build");
    let on_disk = std::fs::read(report.wad.expect("a WAD must be emitted")).unwrap();
    let contents = mercs2_formats::patch_wad::read_patch_wad(&on_disk).expect("re-read the WAD");
    assert_eq!(contents.blocks.len(), 3, "the model's three rungs and nothing else");
    assert_chain_carried(&contents, &shipped, &shipped.rungs[0].container);
}

/// `replace_phy2` carries the chain the same way: the destroyer with its own collision put back.
#[test]
fn replace_phy2_carries_the_whole_chain() {
    let mut game = retail_game();
    let target = "al_veh_boat_destroyer";
    let shipped = game.model_chain(mercs2_quartermaster::manifest::asset_hash(target)).unwrap().expect("the destroyer");
    let p000 = &shipped.rungs[0].container;
    let (at, len) = mercs2_formats::phy2_container::phy2_span_in_container(p000).expect("a PHY2 chunk");

    let dir = scratch("phy2_chain");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/p.phy2"), &p000[at..at + len]).unwrap();
    let s = shipment(&dir, &format!("  - kind: replace_phy2\n    target: {target}\n    phy2: src/p.phy2\n"));

    let report = build::build(&s, Some(&mut game), None, None, None, None).expect("replace_phy2 must build");
    let on_disk = std::fs::read(report.wad.expect("a WAD must be emitted")).unwrap();
    let contents = mercs2_formats::patch_wad::read_patch_wad(&on_disk).expect("re-read the WAD");
    let edited = mercs2_formats::phy2_container::replace_phy2_in_container(p000, at, len, &p000[at..at + len]).unwrap();
    assert_chain_carried(&contents, &shipped, &edited);
}

/// Two models whose finer rungs share one retail block, edited in one Shipment: each row's every rung
/// names a block holding that model. Numbered by their retail block, the two rungs would claim one
/// source index and one model's row would name the other's block, where the engine's rung gate spins.
/// Then the WAD read back and written again, as a merge does, keeps both chains.
#[test]
fn two_models_sharing_a_rung_block_keep_their_own_rungs() {
    use mercs2_formats::types::TYPE_ID_MODEL;
    let mut game = retail_game();
    let mut by_block: std::collections::HashMap<u16, u32> = std::collections::HashMap::new();
    let mut pair = None;
    'scan: for hash in game.asset_hashes(TYPE_ID_MODEL) {
        let chain = game.model_chain(hash).unwrap().expect("a model row");
        if mercs2_formats::orchestrator::parse_state_machine(&chain.rungs[0].container).is_none() {
            continue;
        }
        for r in &chain.rungs[1..] {
            if let Some(&first) = by_block.get(&r.block) {
                pair = Some((first, hash));
                break 'scan;
            }
        }
        for r in &chain.rungs[1..] {
            by_block.insert(r.block, hash);
        }
    }
    let (a, b) = pair.expect("two destructibles share a finer-rung block in retail");
    let a = game.model_chain(a).unwrap().expect("a");
    let b = game.model_chain(b).unwrap().expect("b");

    let dir = scratch("esm_shared_rung");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let mut manifest = String::new();
    for (i, m) in [&a, &b].into_iter().enumerate() {
        let sm = mercs2_formats::orchestrator::parse_state_machine(&m.rungs[0].container).unwrap();
        std::fs::write(dir.join(format!("src/s{i}.yaml")), mercs2_quartermaster::states::extract(&sm, |_| None)).unwrap();
        manifest.push_str(&format!("  - kind: edit_state_machine\n    target: \"0x{:08X}\"\n    states: src/s{i}.yaml\n", m.hash));
    }
    let report = build::build(&shipment(&dir, &manifest), Some(&mut game), None, None, None, None).expect("both build");
    let on_disk = std::fs::read(report.wad.expect("a WAD")).unwrap();
    let contents = mercs2_formats::patch_wad::read_patch_wad(&on_disk).expect("re-read");
    for m in [&a, &b] {
        assert_chain_carried(&contents, m, &m.rungs[0].container);
    }

    let again = mercs2_formats::patch_wad::build_patch_wad_multi(&contents.blocks, contents.csum_value, &mercs2_formats::patch_wad::FFCS_CERT_BLOB)
        .expect("write the read-back blocks again");
    let round = mercs2_formats::patch_wad::read_patch_wad(&again).expect("re-read the rewrite");
    for m in [&a, &b] {
        assert_chain_carried(&round, m, &m.rungs[0].container);
    }
}

/// A real edit — rename a state — lands in the shipped container and still parses, while every other
/// byte of the container stays put (same length, only the one hash changed).
#[test]
fn edit_state_machine_renames_a_state_end_to_end() {
    let mut game = retail_game();
    let (target, inputs) = a_destructible(&mut game, 1);
    let inputs = &inputs.rungs[0];
    let sm = mercs2_formats::orchestrator::parse_state_machine(&inputs.container).unwrap();
    let (ni, si) = sm
        .nodes
        .iter()
        .enumerate()
        .find_map(|(i, n)| (!n.states.is_empty()).then_some((i, 0)))
        .expect("a node with a state");

    // Extract, rename one state to a NOVEL name, ship it. Extract shows a state by its vocabulary
    // name where one exists, else hex — replace whichever token it used.
    let mut yaml = mercs2_quartermaster::states::extract(&sm, |_| None);
    let old_token = mercs2_formats::orchestrator::state_name(sm.nodes[ni].states[si].name_hash)
        .map(String::from)
        .unwrap_or_else(|| format!("0x{:08X}", sm.nodes[ni].states[si].name_hash));
    assert!(yaml.contains(&old_token), "extract should show the state token: {yaml}");
    yaml = yaml.replacen(&old_token, "qm_test_renamed_state", 1);

    let dir = scratch("esm_rename");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/states.yaml"), &yaml).unwrap();
    let s = shipment(
        &dir,
        &format!("  - kind: edit_state_machine\n    target: \"{target}\"\n    states: src/states.yaml\n"),
    );
    let report = build::build(&s, Some(&mut game), None, None, None, None).expect("build the rename");
    // Renaming to a novel hash decouples the state from the engine's SetState — M0193 must warn.
    assert!(
        report.log.iter().any(|l| l.contains("M0193")),
        "renaming a state off-vocabulary must warn (M0193): {:?}",
        report.log
    );
    let on_disk = std::fs::read(report.wad.unwrap()).unwrap();
    let contents = mercs2_formats::patch_wad::read_patch_wad(&on_disk).expect("re-read");
    let dec = mercs2_formats::sges::decompress_sges(&contents.blocks[0].compressed_data).unwrap();
    let (_c, entries) = mercs2_formats::ucfx::parse_block_entry_table(&dec);
    let pos = 4 + entries.len() * 16;
    let container = &dec[pos..pos + entries[0].chunk_size as usize];

    // A hash is fixed-width, so a rename does not resize the container.
    assert_eq!(container.len(), inputs.container.len(), "a rename must not resize the container");
    // The shipped machine reads back with the new name and nothing else moved.
    let reparsed = mercs2_formats::orchestrator::parse_state_machine(container).expect("re-parse");
    assert_eq!(
        reparsed.nodes[ni].states[si].name_hash,
        mercs2_formats::hash::pandemic_hash_m2("qm_test_renamed_state"),
    );
    assert_eq!(reparsed.nodes.len(), sm.nodes.len());
}

// ---------------------------------------------------------------------------
// Emission
// ---------------------------------------------------------------------------

/// The retail game stack, opened from the vz.wad the repo-root `.mercs2-local.toml` names. Panics
/// when the config, the archive, or the stack cannot be had.
fn retail_game() -> mercs2_quartermaster::GameStack {
    let vz = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|e| panic!("{e}"));
    eprintln!("game stack: {}", vz.display());
    mercs2_quartermaster::GameStack::open(std::slice::from_ref(&vz))
        .unwrap_or_else(|e| panic!("could not open the game stack {}: {e}", vz.display()))
}

/// The PTHS paths of the blocks a re-emitted `vz.wad` resident block carries as LOD rungs, as
/// `load_script_blocks` reads them from `game` ([`build::LoadedScriptBlock::rung_blocks`]).
fn resident_rungs(game: &mut mercs2_quartermaster::GameStack) -> Vec<String> {
    let loaded = build::load_script_blocks(game, link::SCRIPT_BLOCKS, "test").expect("the scripts blocks load");
    let (_, resident_path) = link::SCRIPT_BLOCKS[1];
    let resident = loaded.iter().find(|lb| lb.path == resident_path).expect("the stack has vz's resident block");
    assert!(!resident.rung_blocks.is_empty(), "vz's resident block carries rungs");
    resident.rung_blocks.iter().map(|b| b.path_string.clone()).collect()
}

// ---------------------------------------------------------------------------
// Against the real game
// ---------------------------------------------------------------------------

/// End-to-end texture replacement against the retail WADs.
#[test]
fn a_texture_replacement_builds_end_to_end() {
    let mut game = retail_game();

    // Read the target's real dimensions so the fixture matches; a replacement is same-hash and
    // fully resident, so mismatched dimensions are a legitimate hard error.
    let hash = mercs2_formats::hash::pandemic_hash_m2("al_hum_boss_ub");
    let existing = game
        .texture(hash)
        .expect("al_hum_boss_ub must exist in vz.wad");

    let dir = scratch("real");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/t.png"),
        solid_png(existing.width, existing.height),
    )
    .unwrap();
    let s = shipment(
        &dir,
        "  - kind: replace_texture
    target: al_hum_boss_ub
    image: src/t.png
",
    );

    let report = build::build(&s, Some(&mut game), None, None, None, None).expect("build");

    // This target turns out to be a 4-rung STREAMED texture with no primary row of its own, so the
    // game-aware rules fire — and the build still completes, because they are warnings. That pairing
    // is the point: the author is told what changed without being blocked from shipping it.
    let codes: Vec<&str> = report.diagnostics.iter().map(|d| d.rule.code).collect();
    assert!(
        codes.contains(&"M0007") && codes.contains(&"M0009"),
        "{codes:?}"
    );
    assert!(report
        .diagnostics
        .iter()
        .all(|d| d.severity < mercs2_quartermaster::Severity::Error));

    let wad_path = report.wad.expect("a WAD must be emitted");
    assert!(wad_path.is_file());

    let placement = &report.placements[0];
    assert_eq!(placement.destination, Destination::Overlay);
    // Verified BY HASH: the recorded digest must be the digest of what is on disk.
    let on_disk = std::fs::read(&wad_path).unwrap();
    assert_eq!(placement.sha256, build::sha256_hex(&on_disk));

    // --- structural regressions, both found by wad_simulator and invisible to any digest check ---
    let contents = mercs2_formats::patch_wad::read_patch_wad(&on_disk).expect("re-read the WAD");
    assert_eq!(contents.blocks.len(), 1);
    let block = &contents.blocks[0];

    // (1) The ASET row must be PRIMARY. `is_primary()` tests low-16 == 0xFFFF; any other value
    // names a `_P001` LOD block one level finer, and a row pointing at a rung that does not exist
    // is the dangling-LOD-rung trap — a 549 GB buffer request and an open-world stream HANG.
    // NOTE `patch_wad::AsetEntry` is a different type from `ffcs::AsetEntry` and names its fields
    // positionally; `u32_2` is the `packed_block_ref` the reader side calls it.
    let row = &block.aset_entries[0];
    assert_eq!(
        row.u32_2 & 0xFFFF,
        0xFFFF,
        "a replacement must register as primary, not as a dangling LOD rung"
    );

    // (2) A patch block is `[entry table][containers…]`, NOT a bare container. Handing over a raw
    // container makes the loader read the `UCFX` magic as an entry-table field — the WAD hashes
    // fine and is structurally nonsense.
    let decompressed = mercs2_formats::sges::decompress_sges(&block.compressed_data).expect("sges");
    let (count, entries) = mercs2_formats::ucfx::parse_block_entry_table(&decompressed);
    assert_eq!(count, 1, "expected a single-entry block table");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name_hash, hash);
    assert_eq!(
        &decompressed[20..24],
        b"UCFX",
        "the container must start AFTER the 20-byte entry table"
    );

    // Full structural validation is `wad_simulator`, which is what caught both of the above:
    //   cargo run --bin wad_simulator -- --wad <out.wad> --base-wad <vz.wad> --skip-audio
    // Expect "UCFX / FORMAT" to be absent and the verdict to report no violations.

    // Determinism: the mandate only means something if two builds agree byte for byte.
    let again = build::build(&s, Some(&mut game), None, Some(&dir.join("second")), None, None)
        .expect("second build");
    assert_eq!(
        placement.sha256, again.placements[0].sha256,
        "two builds of one Shipment must be byte-identical"
    );
}

// --- fixtures --------------------------------------------------------------

/// Nobody resizes a texture. An image whose size differs from the shipped texture is a
/// hard error, and the message names BOTH sizes — the image's and the target's — so the author knows
/// what to export at without looking it up.
#[test]
fn size_mismatch_refused_message_names_both_sizes() {
    let mut game = retail_game();
    let hash = mercs2_formats::hash::pandemic_hash_m2("al_hum_boss_ub");
    let existing = game.texture(hash).expect("al_hum_boss_ub must exist in vz.wad");
    let (w, h) = (existing.width, existing.height);
    // Half the width, same height: a different size, and still a multiple of 4.
    let (iw, ih) = (w / 2, h);
    assert_ne!((iw, ih), (w, h));

    let dir = scratch("size_mismatch");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/t.png"), solid_png(iw, ih)).unwrap();
    let s = shipment(
        &dir,
        "  - kind: replace_texture\n    target: al_hum_boss_ub\n    image: src/t.png\n",
    );
    match build::build(&s, Some(&mut game), None, None, None, None) {
        Err(e @ BuildError::Lower { .. }) => {
            let m = e.to_string();
            assert!(m.contains(&format!("{iw}x{ih}")), "names the image size: {m}");
            assert!(m.contains(&format!("{w}x{h}")), "names the target size: {m}");
        }
        other => panic!("expected a Lower refusal, got {other:?}"),
    }
    assert!(!dir.join("_build/test-shipment.wad").exists(), "nothing is written");
}

/// M0007/M0009 against real ASET rows, in both directions.
///
/// The classes are the opposite of what "character texture" intuition suggests, which is exactly
/// why this is measured rather than assumed:
///   `pmc_hum_mattias_v3_ub`  primary, single-block         -> silent
///   `al_hum_boss_ub`         NON-primary, 4-rung streamed  -> M0007 + M0009
#[test]
fn streamed_and_shared_targets_are_flagged_and_resident_ones_are_not() {
    let mut game = retail_game();
    use mercs2_formats::hash::pandemic_hash_m2;
    use mercs2_quartermaster::lint::{self, aset_row_is_single_block};
    const TEX: u32 = mercs2_formats::types::TYPE_ID_TEXTURE;

    // A hero texture really is single-block AND primary — replacing it changes no residency.
    let (p, s, primary) = *game
        .aset_rows(pandemic_hash_m2("pmc_hum_mattias_v3_ub"), TEX)
        .first()
        .expect("mattias_v3_ub row");
    assert!(
        primary && aset_row_is_single_block(p, s),
        "packed 0x{p:08X} secondary 0x{s:08X}"
    );

    let dir = scratch("m0007_quiet");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/t.png"), solid_png(4, 4)).unwrap();
    let quiet = shipment(
        &dir,
        "  - kind: replace_texture\n    target: pmc_hum_mattias_v3_ub\n    image: src/t.png\n",
    );
    assert!(
        lint::game_checks(&quiet.manifest, &mut game).is_empty(),
        "a resident, primary target must not be flagged"
    );

    // al_hum_boss_ub is neither: four rungs, and no primary row of its own.
    let dir2 = scratch("m0007_fires");
    std::fs::create_dir_all(dir2.join("src")).unwrap();
    std::fs::write(dir2.join("src/t.png"), solid_png(4, 4)).unwrap();
    let fires = shipment(
        &dir2,
        "  - kind: replace_texture\n    target: al_hum_boss_ub\n    image: src/t.png\n",
    );
    let codes: Vec<&str> = lint::game_checks(&fires.manifest, &mut game)
        .iter()
        .map(|d| d.rule.code)
        .collect();
    assert!(
        codes.contains(&"M0007"),
        "streamed target must warn: {codes:?}"
    );
    assert!(
        codes.contains(&"M0009"),
        "shared target must warn: {codes:?}"
    );
}

// ---------------------------------------------------------------------------
// add_model
// ---------------------------------------------------------------------------

/// The cube's vertices, 6 faces x 4 corners, and its triangle indices.
struct Cube {
    pos: Vec<[f32; 3]>,
    nrm: Vec<[f32; 3]>,
    uv: Vec<[f32; 2]>,
    idx: Vec<u16>,
}

/// The cube, generated so the data stays inspectable.
fn cube_vertices() -> Cube {
    const FACES: [([f32; 3], [f32; 3], [f32; 3]); 6] = [
        ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]), // +Z
        ([0.0, 0.0, -1.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]), // -Z
        ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]), // +X
        ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]), // -X
        ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]), // +Y
        ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]), // -Y
    ];
    let mut pos: Vec<[f32; 3]> = Vec::new();
    let mut nrm: Vec<[f32; 3]> = Vec::new();
    let mut uv: Vec<[f32; 2]> = Vec::new();
    let mut idx: Vec<u16> = Vec::new();
    for (n, u, v) in FACES {
        let base = pos.len() as u16;
        for (su, sv) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            pos.push([
                n[0] + u[0] * su + v[0] * sv,
                n[1] + u[1] * su + v[1] * sv,
                n[2] + u[2] * su + v[2] * sv,
            ]);
            nrm.push(n);
            uv.push([(su + 1.0) * 0.5, (sv + 1.0) * 0.5]);
        }
        idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    Cube { pos, nrm, uv, idx }
}

fn cube_positions() -> Vec<[f32; 3]> {
    cube_vertices().pos
}

/// Build a minimal, self-contained binary glTF holding one axis-aligned cube.
///
/// Written by hand rather than committed as a binary fixture: it keeps the repo free of an opaque
/// blob, and it exercises the reader against a file whose every byte is accounted for here.
///
/// Its one material declares `extras.pixel_shader: PgDiffSpecNormFP`: retail uses several pixel
/// shaders for a material with diffuse, specular and normal maps, so an imported model says which.
fn cube_glb() -> Vec<u8> {
    cube_glb_with("PgDiffSpecNormFP", &[])
}

/// The cube, its material declaring `pixel` and its primitive carrying `custom` vertex attributes:
/// `(name, glTF componentType, one value per vertex as little-endian bytes)`. The 24 vertices are
/// the six faces' four corners, face by face (+Z, -Z, +X, -X, +Y, -Y).
fn cube_glb_with(pixel: &str, custom: &[(&str, u32, Vec<u8>)]) -> Vec<u8> {
    let Cube { pos, nrm, uv, idx } = cube_vertices();

    let mut bin: Vec<u8> = Vec::new();
    for p in &pos {
        for c in p {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let n_off = bin.len();
    for p in &nrm {
        for c in p {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let t_off = bin.len();
    for p in &uv {
        for c in p {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let i_off = bin.len();
    for i in &idx {
        bin.extend_from_slice(&i.to_le_bytes());
    }
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let (mut extra_attrs, mut extra_accessors, mut extra_views) = (String::new(), String::new(), String::new());
    for (k, (name, component, bytes)) in custom.iter().enumerate() {
        let at = bin.len();
        bin.extend_from_slice(bytes);
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        extra_attrs.push_str(&format!(r#","{name}":{}"#, 4 + k));
        extra_accessors.push_str(&format!(
            r#",{{"bufferView":{},"componentType":{component},"count":{},"type":"SCALAR"}}"#,
            4 + k,
            pos.len()
        ));
        extra_views.push_str(&format!(r#",{{"buffer":0,"byteOffset":{at},"byteLength":{}}}"#, bytes.len()));
    }

    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for p in &pos {
        for c in 0..3 {
            lo[c] = lo[c].min(p[c]);
            hi[c] = hi[c].max(p[c]);
        }
    }
    let vcount = pos.len();
    let json = format!(
        r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0}}],
"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1,"TEXCOORD_0":2{extra_attrs}}},"indices":3,"mode":4,"material":0}}]}}],
"materials":[{{"extras":{{"pixel_shader":"{pixel}"}}}}],
"accessors":[
{{"bufferView":0,"componentType":5126,"count":{vcount},"type":"VEC3","min":[{},{},{}],"max":[{},{},{}]}},
{{"bufferView":1,"componentType":5126,"count":{vcount},"type":"VEC3"}},
{{"bufferView":2,"componentType":5126,"count":{vcount},"type":"VEC2"}},
{{"bufferView":3,"componentType":5123,"count":{},"type":"SCALAR"}}{extra_accessors}],
"bufferViews":[
{{"buffer":0,"byteOffset":0,"byteLength":{}}},
{{"buffer":0,"byteOffset":{n_off},"byteLength":{}}},
{{"buffer":0,"byteOffset":{t_off},"byteLength":{}}},
{{"buffer":0,"byteOffset":{i_off},"byteLength":{}}}{extra_views}],
"buffers":[{{"byteLength":{}}}]}}"#,
        lo[0],
        lo[1],
        lo[2],
        hi[0],
        hi[1],
        hi[2],
        idx.len(),
        n_off,
        t_off - n_off,
        i_off - t_off,
        idx.len() * 2,
        bin.len()
    );
    let mut json = json.into_bytes();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }

    let mut glb = Vec::new();
    glb.extend_from_slice(b"glTF");
    glb.extend_from_slice(&2u32.to_le_bytes());
    glb.extend_from_slice(&((12 + 8 + json.len() + 8 + bin.len()) as u32).to_le_bytes());
    glb.extend_from_slice(&(json.len() as u32).to_le_bytes());
    glb.extend_from_slice(b"JSON");
    glb.extend_from_slice(&json);
    glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    glb.extend_from_slice(&[b'B', b'I', b'N', 0]);
    glb.extend_from_slice(&bin);
    glb
}

/// `add_model` end to end: glTF in, donor resolved from the real WAD, overlay out.
#[test]
fn add_model_builds_end_to_end() {
    let mut game = retail_game();
    let dir = scratch("add_model");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/prop.glb"), cube_glb()).unwrap();
    // NOT `deliverycrate` — Plan 04's example donor has NO ASET row of any type in vz.wad, so it
    // cannot host anything. `oc_veh_helicopter_md500` is a real model (type_id 19).
    let s = shipment(
        &dir,
        "  - kind: add_model\n    name: qm_test_prop\n    model: src/prop.glb\n    donor: oc_veh_helicopter_md500\n",
    );

    let report = build::build(&s, Some(&mut game), None, None, None, None).expect("add_model must build");
    let wad_path = report.wad.expect("a WAD must be emitted");
    let on_disk = std::fs::read(&wad_path).unwrap();
    assert_eq!(report.placements[0].sha256, build::sha256_hex(&on_disk));

    // The same two structural properties the texture path has to hold.
    let contents = mercs2_formats::patch_wad::read_patch_wad(&on_disk).expect("re-read");
    let block = &contents.blocks[0];
    assert_eq!(
        block.aset_entries[0].u32_2 & 0xFFFF,
        0xFFFF,
        "must register as primary"
    );
    let dec = mercs2_formats::sges::decompress_sges(&block.compressed_data).expect("sges");
    let (count, entries) = mercs2_formats::ucfx::parse_block_entry_table(&dec);
    assert_eq!(count, 1);
    assert_eq!(
        entries[0].name_hash,
        mercs2_formats::hash::pandemic_hash_m2("qm_test_prop")
    );

    // The log records what was injected, so a silently-empty mesh cannot pass unnoticed.
    let log = report.log.join("\n");
    assert!(log.contains("add_model qm_test_prop"), "{log}");
    assert!(
        !log.contains("0 verts"),
        "geometry must have survived the import: {log}"
    );

    // The shader import wrote the declared pixel shader into the host group's materials and the
    // convention's vertex shaders into its INFO.
    let container = &dec[20..20 + entries[0].chunk_size as usize];
    let (groups, materials) = mercs2_quartermaster::shader_import::read_model(container).expect("model");
    let host = groups.iter().find(|g| log.contains(&format!("group {} vertex shader", g.ordinal))).expect("the logged host group");
    for &m in &host.materials {
        assert_eq!(materials[m].key, mercs2_formats::hash::pandemic_hash_m2("PgDiffSpecNormFP"));
    }
    let vs = mercs2_quartermaster::shader::retail_name(host.vertex).expect("a registered vertex shader");
    let shadow = mercs2_quartermaster::shader::retail_name(host.shadow).expect("a registered shadow shader");
    assert!(log.contains(&format!("vertex shader {vs}, shadow {shadow}")), "{log}");
}

/// The lowered model's group `group`, and the `POSITION.w` of each of its vertices.
fn built_group(report: &build::BuildReport, name: &str, group: usize) -> (mercs2_quartermaster::shader_import::Group, Vec<f32>) {
    let on_disk = std::fs::read(report.wad.as_ref().expect("a WAD")).unwrap();
    let contents = mercs2_formats::patch_wad::read_patch_wad(&on_disk).expect("re-read");
    let want = mercs2_formats::hash::pandemic_hash_m2(name);
    for block in &contents.blocks {
        let dec = mercs2_formats::sges::decompress_sges(&block.compressed_data).expect("sges");
        let (_, entries) = mercs2_formats::ucfx::parse_block_entry_table(&dec);
        if entries.first().map(|e| e.name_hash) != Some(want) {
            continue;
        }
        let container = &dec[20..20 + entries[0].chunk_size as usize];
        let (groups, _) = mercs2_quartermaster::shader_import::read_model(container).expect("model");
        let g = groups.into_iter().find(|g| g.ordinal == group).expect("the host group");
        let (off, ty) = g.position.expect("a POSITION");
        assert_eq!(ty, 16, "POSITION is FLOAT16_4");
        let w = (0..g.vertex_count)
            .map(|i| mercs2_formats::model_inject::read_f16_le(container, g.stream_at + i * g.stride + off + 6))
            .collect();
        return (g, w);
    }
    panic!("no block holds model {name}");
}

/// A retail model whose group 0 is drawn by `PgMeshVPFastAmbientWind` (a foliage prop).
const WIND_DONOR: &str = "0x4C36FE4D";

/// `add_model` onto an AmbientWind host keeps its vertex shader and writes each vertex's
/// `_SWAY_WEIGHT` into `POSITION.w`; without the attribute the build stops naming it.
#[test]
fn add_model_onto_a_wind_host_writes_the_sway_weights() {
    let mut game = retail_game();
    let wind = mercs2_formats::hash::pandemic_hash_m2("PgMeshVPFastAmbientWind");
    let donor = mercs2_formats::donor::donor_block(
        &game.paths().iter().map(|p| p.to_path_buf()).collect::<Vec<_>>(),
        mercs2_quartermaster::manifest::asset_hash(WIND_DONOR),
    )
    .expect("the wind donor");
    let (groups, _) = mercs2_quartermaster::shader_import::read_model(&donor[20..]).expect("donor model");
    assert_eq!(groups[0].vertex, wind, "{WIND_DONOR} group 0 is drawn by PgMeshVPFastAmbientWind");

    // Sway 0 at the base (y = -1) and 1 at the top (y = +1), face by face.
    let sway: Vec<f32> = cube_positions().iter().map(|p| (p[1] + 1.0) * 0.5).collect();
    let bytes: Vec<u8> = sway.iter().flat_map(|w| w.to_le_bytes()).collect();
    let dir = scratch("add_model_wind");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/bush.glb"), cube_glb_with("PgFastFP", &[("_SWAY_WEIGHT", 5126, bytes)])).unwrap();
    let s = shipment(
        &dir,
        &format!("  - kind: add_model\n    name: qm_test_bush\n    model: src/bush.glb\n    donor: \"{WIND_DONOR}\"\n    group: 0\n"),
    );
    let report = build::build(&s, Some(&mut game), None, None, None, None).expect("a wind prop builds");
    let (g, w) = built_group(&report, "qm_test_bush", 0);
    assert_eq!(g.vertex, wind, "the wind host keeps its vertex shader");
    assert_eq!(w, sway, "POSITION.w holds each vertex's sway weight");
    assert!(report.log.join("\n").contains("POSITION.w the _SWAY_WEIGHT of each vertex"));

    let bare = scratch("add_model_wind_bare");
    std::fs::create_dir_all(bare.join("src")).unwrap();
    std::fs::write(bare.join("src/bush.glb"), cube_glb_with("PgFastFP", &[])).unwrap();
    let s = shipment(
        &bare,
        &format!("  - kind: add_model\n    name: qm_test_bush\n    model: src/bush.glb\n    donor: \"{WIND_DONOR}\"\n    group: 0\n"),
    );
    let e = build::build(&s, Some(&mut game), None, None, None, None).unwrap_err().to_string();
    assert!(e.contains("M0238") && e.contains("_SWAY_WEIGHT"), "{e}");
}

/// A retail `TINY` far-LOD container whose group 0 is drawn by `PgMeshTinyVP`, with two world
/// objects in its id list.
const TINY_DONOR: &str = "0x7DC53857";

/// `add_model` onto a `TINY` host keeps its vertex shader and writes each vertex's `_TINY_SLOT`
/// into `POSITION.w`; without the attribute the build stops naming it and the host's slots.
#[test]
fn add_model_onto_a_tiny_host_keeps_its_role_and_writes_the_slots() {
    let mut game = retail_game();
    let tiny = mercs2_formats::hash::pandemic_hash_m2("PgMeshTinyVP");
    let donor = mercs2_formats::donor::donor_block(
        &game.paths().iter().map(|p| p.to_path_buf()).collect::<Vec<_>>(),
        mercs2_quartermaster::manifest::asset_hash(TINY_DONOR),
    )
    .expect("the TINY donor");
    let (groups, _) = mercs2_quartermaster::shader_import::read_model(&donor[20..]).expect("donor model");
    assert_eq!((groups[0].kind.as_str(), groups[0].vertex), ("TINY", tiny));
    assert_eq!(mercs2_quartermaster::shader_import::tiny_slots(&donor), Ok(2));

    // Faces alternate between the two world objects; a face's four corners share one.
    let slots: Vec<u8> = (0..24u8).map(|v| (v / 4) % 2).collect();
    let dir = scratch("add_model_tiny");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/far.glb"), cube_glb_with("PgDiffFP", &[("_TINY_SLOT", 5121, slots.clone())])).unwrap();
    let s = shipment(
        &dir,
        &format!("  - kind: add_model\n    name: qm_test_far\n    model: src/far.glb\n    donor: \"{TINY_DONOR}\"\n    group: 0\n"),
    );
    let report = build::build(&s, Some(&mut game), None, None, None, None).expect("a TINY prop builds");
    let (g, w) = built_group(&report, "qm_test_far", 0);
    assert_eq!(g.vertex, tiny, "the TINY host keeps its vertex shader");
    assert_eq!(w, slots.iter().map(|&s| s as f32).collect::<Vec<_>>(), "POSITION.w holds each vertex's slot");

    let bare = scratch("add_model_tiny_bare");
    std::fs::create_dir_all(bare.join("src")).unwrap();
    std::fs::write(bare.join("src/far.glb"), cube_glb_with("PgDiffFP", &[])).unwrap();
    let s = shipment(
        &bare,
        &format!("  - kind: add_model\n    name: qm_test_far\n    model: src/far.glb\n    donor: \"{TINY_DONOR}\"\n    group: 0\n"),
    );
    let e = build::build(&s, Some(&mut game), None, None, None, None).unwrap_err().to_string();
    assert!(e.contains("M0238") && e.contains("_TINY_SLOT") && e.contains("0..1"), "{e}");
}

/// Auto-pick is not implemented, so an omitted donor must ASK rather than guess — a wrong host
/// silently produces a prop with the wrong rig and materials.
#[test]
fn add_model_without_a_donor_asks_rather_than_guessing() {
    let mut game = retail_game();
    let dir = scratch("add_model_nodonor");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/prop.glb"), cube_glb()).unwrap();
    let s = shipment(
        &dir,
        "  - kind: add_model\n    name: qm_x\n    model: src/prop.glb\n",
    );
    match build::build(&s, Some(&mut game), None, None, None, None) {
        Err(e @ BuildError::Unsupported { .. }) => {
            assert!(e.to_string().contains("auto-pick"), "{e}");
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

/// ★ `add_outfit` end to end — the recipe from the mod-model plan (`workshop-mods-rebuild-01-mod-model.md`).
///
/// It is the composed case: a Data half (the model, injected into a hero-rigged donor) and a Script
/// half (the `_tOutfits` row and the character map entry that restores it, which the link generates
/// and splices onto `wifpmcinterior`, `mrxplayer` and the `vz` master), and the Script half only works
/// because it goes through the linker rather than shipping its own block.
#[test]
fn add_outfit_builds_model_and_wardrobe_row_together() {
    let mut game = retail_game();
    let corpus = corpus_for_tests();
    let dir = scratch("add_outfit");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/sean.glb"), cube_glb()).unwrap();
    let s = shipment(
        &dir,
        "  - kind: add_outfit\n    name: qm_sean_devlin\n    slug: SeanDevlin\n\
         \x20   display: Sean Devlin\n    wearer: mattias\n    model: src/sean.glb\n\
         \x20   donor: pmc_hum_mattias\n",
    );

    let report = build::build(&s, Some(&mut game), None, None, Some(&corpus), None)
        .expect("add_outfit must build");
    let log = report.log.join("\n");
    eprintln!("{log}");

    // Both halves must appear: the model injected, and the wardrobe script linked.
    assert!(log.contains("add_outfit qm_sean_devlin"), "{log}");
    assert!(log.contains("wardrobe row mattias/SeanDevlin"), "{log}");
    assert!(
        log.contains("linked wifpmcinterior"),
        "the Script half must go through the linker: {log}"
    );

    assert!(log.contains("linked mrxplayer") && log.contains("linked vz"), "the map and the load go on too: {log}");

    // The overlay carries the model block and the two relinked scripts blocks: scripts_vz (the
    // wardrobe and the master) and the resident block (the player script).
    // The resident block ships with the blocks it carries as LOD rungs.
    let on_disk = std::fs::read(report.wad.expect("a WAD")).unwrap();
    let contents = mercs2_formats::patch_wad::read_patch_wad(&on_disk).expect("re-read");
    let rungs = resident_rungs(&mut game);
    assert_eq!(
        contents.blocks.len(),
        3 + rungs.len(),
        "expected a model block, a scripts_vz block, the resident block and its rungs"
    );
    for r in &rungs {
        assert!(contents.blocks.iter().any(|b| &b.path_string == r), "{r} ships");
    }
    let chunk = |block: &str, script: &str| -> Vec<u8> {
        let blk = contents
            .blocks
            .iter()
            .find(|b| b.path_string.to_lowercase().contains(block))
            .unwrap_or_else(|| panic!("a {block} block"));
        let dec = mercs2_formats::sges::decompress_sges(&blk.compressed_data).expect("sges");
        let parsed = mercs2_formats::scripts_block::ScriptsBlock::parse(&dec).expect("parse");
        parsed.verify_csums().expect("CSUMs must verify");
        let luaq = parsed.extract_lua(parsed.find_by_name(script).unwrap_or_else(|| panic!("{script} present"))).expect("extract");
        assert!(luaq.starts_with(&mercs2_luac::MERCS2_LUAQ_HEADER), "game dialect");
        luaq
    };
    let has = |luaq: &[u8], s: &str| luaq.windows(s.len()).any(|w| w == s.as_bytes());

    // The row's strings are in the wardrobe's constants, always listed; the map restores its model.
    let wardrobe = chunk("scripts_vz", "wifpmcinterior");
    for s in ["SeanDevlin", "qm_sean_devlin", "bAlwaysVisible"] {
        assert!(has(&wardrobe, s), "the wardrobe chunk carries {s}");
    }
    let player = chunk("resident", "mrxplayer");
    assert!(has(&player, "qm_sean_devlin") && has(&player, "SetCharacterMap"), "the player chunk installs the map");
}

/// The vendored Lua corpus. Panics when the corpus is missing.
fn corpus_for_tests() -> PathBuf {
    let mut dir: Option<&Path> = Some(Path::new(env!("CARGO_MANIFEST_DIR")));
    while let Some(d) = dir {
        let c = d.join("crates/mercs2_script/corpus/mercs2-luacd/src");
        if c.is_dir() {
            return c;
        }
        dir = d.parent();
    }
    panic!("the vendored Lua corpus crates/mercs2_script/corpus/mercs2-luacd/src is missing")
}

// ---------------------------------------------------------------------------
// Cross-Shipment link (deploy)
// ---------------------------------------------------------------------------

fn outfit_shipment(dir: &Path, name: &str, asset: &str, slug: &str) -> discover::LoadedShipment {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/m.glb"), cube_glb()).unwrap();
    std::fs::write(
        dir.join("manifest.yaml"),
        format!(
            "format: 2\nshipment: {{ name: {name}, version: 1.0.0, target: retail }}\n\
             contributions:\n  - kind: add_outfit\n    name: {asset}\n    slug: {slug}\n\
             \x20   display: {slug}\n    wearer: mattias\n    model: src/m.glb\n\
             \x20   donor: pmc_hum_mattias\n"
        ),
    )
    .unwrap();
    discover::open(dir).expect("open")
}

/// A request over opened Shipments, with `arg:<n>` ids in the given order — what `qm link` builds
/// from positional directories.
fn request<'a>(shipments: &[&'a discover::LoadedShipment], ids: &'a [String]) -> Vec<PlanInput<'a>> {
    shipments
        .iter()
        .zip(ids)
        .map(|(s, id)| PlanInput { id, shipment: s })
        .collect()
}

fn arg_ids(n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("arg:{i}")).collect()
}

/// ★ The deploy-side failure this design exists to prevent.
///
/// Each Shipment's own overlay carries a `scripts_vz` linked from ITS mutations only. WAD
/// resolution is last-mounted-wins, so installing two of them means one Shipment's Lua disappears
/// silently. `link_installed` sees all of them at once and emits one overlay that supersedes both.
#[test]
fn two_installed_shipments_both_survive_the_deploy_link() {
    let mut game = retail_game();
    let corpus = corpus_for_tests();
    let root = scratch("deploy_link");

    let a = outfit_shipment(&root.join("sean"), "sean-devlin", "qm_sean", "SeanDevlin");
    let b = outfit_shipment(&root.join("roze"), "roze-skin", "qm_roze", "Roze");

    // Each on its own declares only its own outfit — the standalone-valid case, and the trap.
    for (s, mine) in [(&a, "SeanDevlin"), (&b, "Roze")] {
        assert!(build::script_mutations(&s.manifest, &s.root, "vz").expect("mutations").is_empty());
        let outfits = build::added_outfits(&s.manifest);
        assert_eq!(outfits.iter().map(|o| o.slug.as_str()).collect::<Vec<_>>(), [mine], "a Shipment must not know about the other");
    }

    let deploy = root.join("deploy");
    let ids = arg_ids(2);
    let report = build::link_installed(&request(&[&a, &b], &ids), &mut game, &corpus, &deploy, None)
        .expect("deploy link");
    eprintln!("{}", report.log.join("\n"));

    // ONE contract for locating outputs. `build` has always written a placement record; the link
    // step wrote a bare `zz-quartermaster-link.wad` and nothing else, so a deploy tool had to
    // special-case a filename for this directory and read the record for every other one. A second
    // undocumented output path is how a deploy step ends up guessing which files to mount — and a
    // wrong guess there does not fail loudly, it mounts the wrong set and the game boots.
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(deploy.join("placement.json")).unwrap())
            .expect("the link step writes a placement record too");
    assert_eq!(record["format"], build::PLACEMENT_FORMAT);
    let placed = record["placements"].as_array().expect("placements array");
    assert_eq!(placed.len(), 3, "the link overlay, the shell patch and the load plan: {placed:?}");
    assert_eq!(placed[0]["name"], build::LINK_WAD_NAME);
    assert_eq!(
        placed[0]["destination"]["kind"], "overlay",
        "the mount instruction has to be IN the record — 'zz-' sorting last is a convention a \
         reader would have to know, not a contract it can read"
    );
    assert_eq!(placed[0]["sha256"], report.placements[0].sha256);
    // The front end's hooks ship in the shell patch on every deploy link (W-a).
    assert_eq!(placed[1]["name"], build::LINK_SHELL_PATCH_NAME);
    assert_eq!(placed[1]["destination"]["kind"], "shell_patch");
    // The load plan goes into the game folder, where the Lua bridge's startup check reads it.
    assert_eq!(placed[2]["destination"], serde_json::json!({ "kind": "game_folder", "relative": "scripts/load-plan.json" }));

    // The Shipments' outfits, generated once for both onto the wardrobe, the player script and the
    // master, beside qm's splices onto the hosts of its hooks (W-a: every deploy link carries them).
    let qm_owned = |l: &&link::LinkedScript| l.contributors == [link::MODLOADER_CONTRIBUTOR.to_string()];
    let shipments: Vec<&link::LinkedScript> = report.linked.iter().filter(|l| !qm_owned(l)).collect();
    assert_eq!(
        shipments.iter().map(|l| l.target.as_str()).collect::<Vec<_>>(),
        ["wifpmcinterior", "mrxplayer", "vz"],
        "one generated set for both Shipments: {:?}",
        report.linked
    );
    for l in &shipments {
        assert_eq!(
            l.contributors,
            vec!["sean-devlin", "roze-skin"],
            "neither requires the other, so the request order is the load order"
        );
    }
    let qm: Vec<String> = report.linked.iter().filter(qm_owned).map(|l| l.target.clone()).collect();
    assert_eq!(qm, qm_gameplay_hosts());
    // The plan the link followed is written beside the placement record.
    assert!(deploy.join("load-plan.json").is_file(), "the link writes its load plan");

    // The emitted overlay must carry BOTH rows.
    let wad = report.wad.expect("a link WAD");
    assert!(
        wad.ends_with(build::LINK_WAD_NAME),
        "must be named to mount last: {}",
        wad.display()
    );
    let bytes = std::fs::read(&wad).unwrap();
    assert_eq!(report.placements[0].sha256, build::sha256_hex(&bytes));

    let contents = mercs2_formats::patch_wad::read_patch_wad(&bytes).expect("re-read");
    let blk = contents
        .blocks
        .iter()
        .find(|b| b.path_string.contains("scripts_vz"))
        .expect("block");
    let dec = mercs2_formats::sges::decompress_sges(&blk.compressed_data).expect("sges");
    let parsed = mercs2_formats::scripts_block::ScriptsBlock::parse(&dec).expect("parse");
    parsed.verify_csums().expect("CSUMs");
    let idx = parsed.find_by_name("wifpmcinterior").unwrap();
    let luaq = parsed.extract_lua(idx).unwrap();
    let hay = String::from_utf8_lossy(&luaq);

    assert!(
        hay.contains("SeanDevlin"),
        "the first Shipment's outfit must survive"
    );
    assert!(
        hay.contains("Roze"),
        "the SECOND Shipment's outfit must survive — this is the bug"
    );
    assert!(
        hay.contains("qm_sean") && hay.contains("qm_roze"),
        "both models must be referenced"
    );
}

/// ★ A `patch_lua` on a RESIDENT module builds end-to-end into a valid overlay.
///
/// Every script the fix pack needs (`mrxplayer`, `mrxguipda`, `mrxtaskjobcollecttype`) lives in the
/// resident block, which the linker could not reach at all before. This drives the whole path:
/// discover the block, splice, emit, and re-read the emitted WAD.
///
/// It also pins the two properties that make the resident case different from `scripts_vz`:
/// **only the touched block is republished**, and **only SCRIPT rows are claimed** — the resident
/// block's ~6,800 non-script entries must not get sentinel-rung ASET rows, which would republish
/// streaming assets as single-block and stop them streaming.
#[test]
fn a_resident_patch_lua_builds_into_a_valid_overlay() {
    const TYPE_ID_SCRIPT: u32 = 35;

    let mut game = retail_game();
    let corpus = corpus_for_tests();
    let root = scratch("resident_lua");
    std::fs::create_dir_all(root.join("src")).unwrap();
    // A string LITERAL, not a comment: comments do not survive compilation, so a `-- marker` append
    // would leave nothing to assert on in the emitted bytecode.
    std::fs::write(
        root.join("src/append.lua"),
        "_QM_RESIDENT_MARKER = \"fixpack-resident-marker\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("manifest.yaml"),
        "format: 2\nshipment: { name: resident-lua, version: 1.0.0, target: retail }\n\
         contributions:\n  - kind: patch_lua\n    target: mrxplayer\n    append: src/append.lua\n",
    )
    .unwrap();
    let s = discover::open(&root).expect("open shipment");

    let out = root.join("build");
    let report =
        build::build(&s, Some(&mut game), None, Some(&out), Some(&corpus), None).expect("build");
    eprintln!("{}", report.log.join("\n"));

    let bytes = std::fs::read(report.wad.as_ref().expect("a wad")).unwrap();
    let contents = mercs2_formats::patch_wad::read_patch_wad(&bytes).expect("re-read");

    // Only the resident block is republished, with the blocks it carries as LOD rungs — patching a
    // resident script must not drag `scripts_vz` along.
    let mut want = resident_rungs(&mut game);
    want.push(link::SCRIPT_BLOCKS[1].1.to_string());
    want.sort();
    let mut got: Vec<String> = contents.blocks.iter().map(|b| b.path_string.clone()).collect();
    got.sort();
    assert_eq!(got, want, "expected only the touched block and its rungs");
    let blk = contents
        .blocks
        .iter()
        .find(|b| b.path_string.to_lowercase().contains(r"\resident_p000_q3.block"))
        .expect("the resident block");

    // ★ A row for EVERY entry. Claiming only the scripts is the M0004 HANG: an asset carried in a
    // block with no row naming it cannot be resolved by hash, and the world load silently never
    // completes. The build refuses that shape, so this assertion is what keeps it refused.
    let dec = mercs2_formats::sges::decompress_sges(&blk.compressed_data).expect("sges");
    let parsed = mercs2_formats::scripts_block::ScriptsBlock::parse(&dec).expect("parse");
    parsed.verify_csums().expect("CSUMs");
    assert_eq!(
        blk.aset_entries.len(),
        parsed.entries.len(),
        "every entry the block carries needs a row, or the loader wedges (M0004)"
    );

    // And the rows are the BASE WAD's, not synthesised: a mixed block must carry mixed type ids.
    // All-script here would mean we had guessed, and a wrong type_id dispatches the wrong loader.
    let script_rows = blk
        .aset_entries
        .iter()
        .filter(|e| e.u32_3 == TYPE_ID_SCRIPT)
        .count();
    assert!(
        script_rows > 0 && script_rows < blk.aset_entries.len(),
        "expected mixed type ids from the base WAD, got {script_rows}/{} script rows",
        blk.aset_entries.len()
    );

    // And the payload really is our append, compiled.
    let idx = parsed.find_script_by_name("mrxplayer").expect("mrxplayer present");
    let luaq = parsed.extract_lua(idx).unwrap();
    assert!(
        String::from_utf8_lossy(&luaq).contains("fixpack-resident-marker"),
        "the appended source must be in the compiled chunk"
    );
}

/// A universal outfit with a chatter set, wearing a model the game ships, through the deploy link:
/// the heroes' own sets are read from the game's worldentity, the wardrobe chunk carries the outfit's
/// set and the three it returns the heroes to, and the player chunk the outfit's set for the join.
#[test]
fn a_universal_chatter_outfit_links_with_the_heroes_own_sets() {
    let mut game = retail_game();
    let corpus = corpus_for_tests();
    let root = scratch("deploy_chatter");
    let s = shipment(
        &root.join("s"),
        "  - kind: add_outfit\n    name: pmc_hum_obama\n    slug: Obama\n    display: Obama\n\
         \x20   wearer: [chris, jen, mattias]\n    chatter: Obama_Obama01\n",
    );
    // The game does not register Human.SetChatterSet (M0264): a Shipment adds it.
    let binding = common::build::named_shipment(
        &root.join("b"),
        "chatter-binding",
        "  - kind: native_hook\n    target: retail\n    symbol: chatter\n    touches: [\"Human.SetChatterSet\"]\n",
    );
    let ids = arg_ids(2);
    let report = build::link_installed(&request(&[&binding, &s], &ids), &mut game, &corpus, &root.join("out"), None).expect("links");
    let bytes = std::fs::read(report.wad.expect("a link WAD")).unwrap();
    let contents = mercs2_formats::patch_wad::read_patch_wad(&bytes).expect("re-read");
    let chunk = |block: &str, script: &str| -> Vec<u8> {
        let blk = contents.blocks.iter().find(|b| b.path_string.contains(block)).unwrap_or_else(|| panic!("a {block} block"));
        let dec = mercs2_formats::sges::decompress_sges(&blk.compressed_data).expect("sges");
        let parsed = mercs2_formats::scripts_block::ScriptsBlock::parse(&dec).expect("parse");
        parsed.extract_lua(parsed.find_by_name(script).unwrap_or_else(|| panic!("{script}"))).unwrap()
    };
    let has = |luaq: &[u8], s: &str| luaq.windows(s.len()).any(|w| w == s.as_bytes());
    let wardrobe = chunk("scripts_vz", "wifpmcinterior");
    for set in ["Obama_Obama01", "Mattias_Peter01", "Chris_Phil01", "Jen_Jen01", "_CompleteChangeOutfit"] {
        assert!(has(&wardrobe, set), "the wardrobe chunk carries {set}");
    }
    let player = chunk("resident", "mrxplayer");
    assert!(has(&player, "Obama_Obama01") && has(&player, "[qm] outfit chatter: player "), "the join applies the set");
}

/// A `level: vz` row in a block `vz.wad` already has (the resident block) cannot ship in a block of its
/// own: a standalone build leaves it to `qm link`, and the deploy link adds it to its own copy of that
/// block, with a row shaped like the block's own rows of its type. The container is retail's
/// `Mattias_Peter01` chatter set's bytes under the name `Obama_Obama01`, which vz.wad lacks.
#[test]
fn a_level_vz_row_in_the_resident_block_joins_the_link_s_copy() {
    let mut game = retail_game();
    let corpus = corpus_for_tests();
    let root = scratch("vz_join");
    let (chatter_hash, chatter_id) = mercs2_formats::types::type_by_name("chatter").expect("the chatter type");
    let bytes = game
        .container_for_asset(mercs2_formats::hash::pandemic_hash_m2("Mattias_Peter01"), chatter_hash, chatter_id)
        .expect("retail's Mattias_Peter01 chatter set");
    let dir = root.join("s");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/chatter.ucfx"), &bytes).unwrap();
    let s = shipment(
        &dir,
        "  - kind: level_asset\n    level: vz\n    type: chatter\n    name: Obama_Obama01\n    rungs:\n\
         \x20     - { block: resident_P000_Q3, file: src/chatter.ucfx }\n",
    );
    let obama = mercs2_formats::hash::pandemic_hash_m2("Obama_Obama01");

    let solo = build::build(&s, Some(&mut game), None, Some(&root.join("solo")), Some(&corpus), None).expect("builds");
    let log = solo.log.join("\n");
    assert!(log.contains("Obama_Obama01 (chatter) in blocks\\VZ\\resident_P000_Q3.block is vz.wad's block, so it ships only through `qm link`"), "{log}");
    if let Some(wad) = &solo.wad {
        let contents = mercs2_formats::patch_wad::read_patch_wad(&std::fs::read(wad).unwrap()).unwrap();
        assert!(!contents.blocks.iter().any(|b| b.aset_entries.iter().any(|e| e.asset_hash == obama)), "the standalone overlay carries no copy");
    }

    let ids = arg_ids(1);
    let report = build::link_installed(&request(&[&s], &ids), &mut game, &corpus, &root.join("link"), None).expect("links");
    let contents = mercs2_formats::patch_wad::read_patch_wad(&std::fs::read(report.wad.expect("a link WAD")).unwrap()).unwrap();
    let resident = contents.blocks.iter().find(|b| b.path_string.contains("resident_P000_Q3")).expect("the link's resident block");
    let parsed = mercs2_formats::scripts_block::ScriptsBlock::parse(&mercs2_formats::sges::decompress_sges(&resident.compressed_data).unwrap()).unwrap();
    let entry = parsed.entries.iter().find(|e| e.name_hash == obama).expect("the joined container");
    assert_eq!((entry.type_hash, entry.bytes.as_slice()), (chatter_hash, bytes.as_slice()));
    let rows: Vec<_> = resident.aset_entries.iter().filter(|e| e.asset_hash == obama).collect();
    assert_eq!(rows.len(), 1, "one row for the joined container");
    assert_eq!(rows[0].u32_3, chatter_id, "a chatter row");
    let peter = resident.aset_entries.iter().find(|e| e.asset_hash == mercs2_formats::hash::pandemic_hash_m2("Mattias_Peter01")).expect("retail's row");
    assert_eq!((rows[0].u32_1, rows[0].u32_2), (peter.u32_1, peter.u32_2), "shaped like the block's own chatter rows");
}

/// A `load_sound` bank resolves against the game: a `vo_` soundbank in every installed language's WAD
/// (`vo_mattias.<language>`), a plain wavebank in `vz.wad` (`ui_hud`). Names nothing holds are M0223,
/// a `vo_` one once per installed language.
#[test]
fn a_load_sound_bank_resolves_against_the_game_and_each_installed_language() {
    let mut game = retail_game();
    let root = scratch("load_sound_m0223");
    let m0223 = |game: &mut mercs2_quartermaster::GameStack, s: &discover::LoadedShipment| -> Vec<String> {
        mercs2_quartermaster::lint::game_checks(&s.manifest, game)
            .into_iter()
            .filter(|d| d.rule.code == "M0223")
            .map(|d| d.message)
            .collect()
    };
    let ok = shipment(&root.join("ok"), "  - kind: load_sound\n    soundbank: vo_mattias\n    wavebank: ui_hud\n    in: [gameplay]\n");
    assert_eq!(m0223(&mut game, &ok), Vec::<String>::new());
    let bad = shipment(&root.join("bad"), "  - kind: load_sound\n    soundbank: vo_qm_nothing\n    wavebank: qm_nothing\n    in: [gameplay]\n");
    let found = m0223(&mut game, &bad);
    assert!(found.iter().any(|m| m.contains("wavebank \"qm_nothing\": neither the game nor")), "{found:?}");
    assert!(found.iter().any(|m| m.contains("no \"vo_qm_nothing.english\" soundbank")), "{found:?}");
    let languages = found.iter().filter(|m| m.contains("vo_qm_nothing.")).count();
    assert!(languages >= 1 && languages <= mercs2_quartermaster::manifest::Language::ALL.len(), "{found:?}");
}

/// A `level: vz` streamed wavebank plays only from its stream, so the build refuses one no `load_sound`
/// of the Shipment opens a stream for. The wavebank is the DLC's English voice wavebank
/// (`vo_stream_DLCTest.english`, from the BIUA Shipment), streamed from `vo_stream_dlctest.english.pws`.
#[test]
fn a_level_vz_streamed_wavebank_needs_a_load_sound_stream() {
    let mut game = retail_game();
    let biua = mercs2_formats::game_paths::local_config_biua_shipment_dir(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
    let wave = std::fs::read(biua.join("src/level/wavebank/0xCBF5F673.0.ucfx")).expect("the BIUA Shipment's English voice wavebank");
    let dir = scratch("vz_streamed").join("s");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/w.ucfx"), &wave).unwrap();
    let s = shipment(
        &dir,
        "  - kind: level_asset\n    level: vz\n    type: wavebank\n    name: vo_stream_DLCTest.english\n    rungs:\n\
         \x20     - { block: qm_test_vo_stream_P000_Q3, file: src/w.ucfx }\n",
    );
    let e = build::build(&s, Some(&mut game), None, Some(&dir.join("_out")), None, None).unwrap_err().to_string();
    assert!(e.contains("streamed wavebank 0xCBF5F673 plays from a stream, and no load_sound of the Shipment opens one for it"), "{e}");
}

/// The request order is the tie-break: with no `requires` between two Shipments, reversing the
/// request reverses the link order, and the same request always gives the same bytes.
#[test]
fn the_deploy_link_follows_the_request_order() {
    let mut game = retail_game();
    let corpus = corpus_for_tests();
    let root = scratch("deploy_order");
    let a = outfit_shipment(&root.join("a"), "aaa-mod", "qm_a", "Aaa");
    let b = outfit_shipment(&root.join("b"), "zzz-mod", "qm_b", "Zzz");
    let ids = arg_ids(2);

    let one = build::link_installed(&request(&[&a, &b], &ids), &mut game, &corpus, &root.join("one"), None)
        .unwrap();
    let again = build::link_installed(&request(&[&a, &b], &ids), &mut game, &corpus, &root.join("again"), None)
        .unwrap();
    let two = build::link_installed(&request(&[&b, &a], &ids), &mut game, &corpus, &root.join("two"), None)
        .unwrap();
    assert_eq!(
        one.placements[0].sha256, again.placements[0].sha256,
        "one request must always link to the same bytes"
    );
    let wardrobe = |r: &build::LinkReport| -> Vec<String> {
        r.linked
            .iter()
            .find(|l| l.target == "wifpmcinterior" && l.contributors != [link::MODLOADER_CONTRIBUTOR.to_string()])
            .expect("the outfits' wardrobe splice")
            .contributors
            .clone()
    };
    assert_eq!(wardrobe(&one), vec!["aaa-mod", "zzz-mod"]);
    assert_eq!(wardrobe(&two), vec!["zzz-mod", "aaa-mod"], "reversing the request reverses the order");
}

/// M0209 reaches the plan: an import nothing provides refuses the set, as an error of the plan on the
/// item whose source carries it, in the plan written to disk.
#[test]
fn an_unresolved_import_is_an_error_that_refuses_the_link() {
    let mut game = retail_game();
    let corpus = corpus_for_tests();
    let root = scratch("deploy_m0209");
    std::fs::create_dir_all(root.join("mod/src")).unwrap();
    std::fs::write(root.join("mod/src/probe.lua"), "local lib = import \"qm_no_such_module\"\n").unwrap();
    let s = shipment(&root.join("mod"), "  - kind: patch_lua\n    target: mrxtimer\n    append: src/probe.lua\n");
    let out = root.join("out");
    let ids = arg_ids(1);
    let plan = match build::link_installed(&request(&[&s], &ids), &mut game, &corpus, &out, None) {
        Err(build::BuildError::Plan(plan)) => *plan,
        Err(other) => panic!("expected a refused plan, got {other}"),
        Ok(_) => panic!("an unresolved import refuses the set"),
    };
    assert!(!plan.ok);
    let m0209: Vec<_> = plan.findings.iter().filter(|f| f.code == "M0209").collect();
    assert_eq!(m0209.len(), 1, "{:?}", plan.findings);
    assert_eq!(plan.findings.len(), 1, "{:?}", plan.findings);
    assert_eq!(m0209[0].items, vec!["arg:1".to_string()]);
    assert!(m0209[0].message.contains("qm_no_such_module"), "{}", m0209[0].message);
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out.join("load-plan.json")).unwrap()).unwrap();
    assert_eq!(written["ok"], false);
    assert_eq!(written["libraries"], serde_json::Value::Null);
    assert_eq!(written["findings"][0]["code"], "M0209");
    assert_eq!(written["findings"][0]["severity"], "error");
    assert_eq!(
        written["findings"][0]["refs"],
        serde_json::json!([{ "section": "items", "index": 0 }])
    );
}

/// ★ An M0314 reorder is a warning: the link succeeds and writes its WAD, and the plan written to
/// disk is ok and carries the warning on the item whose Lua made it.
#[test]
fn a_reorder_of_retail_loading_is_a_warning_and_the_link_succeeds() {
    use mercs2_formats::load_plan::{FindingSeverity, LoadPlan, PLAN_FILE};
    let mut game = retail_game();
    let corpus = corpus_for_tests();
    let root = scratch("deploy_m0314_reorder");
    std::fs::create_dir_all(root.join("mod/src")).unwrap();
    std::fs::write(root.join("mod/src/reorder.lua"), "local a = import(\"mrxartillery\")\n").unwrap();
    let s = shipment(&root.join("mod"), "  - kind: patch_lua\n    target: antiair\n    append: src/reorder.lua\n");
    let out = root.join("out");
    let ids = arg_ids(1);
    let report = build::link_installed(&request(&[&s], &ids), &mut game, &corpus, &out, None).expect("a warning refuses nothing");
    assert!(report.plan.ok, "{:?}", report.plan.findings);
    let codes: Vec<(&str, FindingSeverity, &[String])> =
        report.plan.findings.iter().map(|f| (f.code.as_str(), f.severity, f.items.as_slice())).collect();
    let item = ["arg:1".to_string()];
    assert_eq!(codes, vec![("M0314", FindingSeverity::Warning, &item[..])]);
    assert!(report.wad.is_some(), "the link writes its WAD");
    let written: LoadPlan = serde_json::from_slice(&std::fs::read(out.join(PLAN_FILE)).unwrap()).unwrap();
    assert_eq!(written, report.plan);
}

/// `(key hash, text)` for every entry of a stringdb container, read through the codec.
fn string_entries(container: &[u8]) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    mercs2_formats::stringdb::apply_container(container, |db| {
        out = db.entries.iter().map(|e| (e.key_hash, e.text.clone())).collect();
        Ok(())
    })
    .expect("a readable stringdb container");
    out
}

/// A Shipment that edits `english` with `edits` and adds `adds` to it (one `0xKEY = text` each).
fn english_editor(
    dir: &Path,
    name: &str,
    edits: &[String],
    adds: &[String],
) -> discover::LoadedShipment {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/english.txt"), edits.join("\n") + "\n").unwrap();
    std::fs::write(dir.join("src/english-new.txt"), adds.join("\n") + "\n").unwrap();
    std::fs::write(
        dir.join("manifest.yaml"),
        format!(
            "format: 2\nshipment: {{ name: {name}, version: 1.0.0, target: retail }}\n\
             contributions:\n  - kind: edit_stringdb\n    target: english\n    strings: src/english.txt\n\
             \x20 - kind: add_stringdb_keys\n    target: english\n    strings: src/english-new.txt\n"
        ),
    )
    .unwrap();
    discover::open(dir).expect("open")
}

/// Each `edit_stringdb` Shipment's own overlay carries a WHOLE edited copy of the
/// table, so installed together the last mounted would silently drop the other's edits. The link
/// merges every Shipment's edits into ONE table: disjoint keys both survive, and a key both edit
/// takes the text of the later Shipment in the load order — for an edited key and for a key both
/// add alike.
#[test]
fn disjoint_stringdb_edits_both_survive_link() {
    let mut game = retail_game();
    let corpus = corpus_for_tests();
    use mercs2_formats::types::{TYPE_HASH_STRINGDB, TYPE_ID_STRINGDB};
    let english = mercs2_formats::hash::pandemic_hash_m2("english");
    let base = game
        .container_for_asset(english, TYPE_HASH_STRINGDB, TYPE_ID_STRINGDB)
        .expect("retail vz.wad must carry the english string table");
    let keys: Vec<u32> = string_entries(&base).iter().map(|(k, _)| *k).take(3).collect();
    let [only_a, both, only_b] = [keys[0], keys[1], keys[2]];
    let added = mercs2_formats::stringdb::key_hash("[QmMergeTest.Added]");
    assert!(!keys.contains(&added) && string_entries(&base).iter().all(|(k, _)| *k != added));

    let root = scratch("deploy_stringdb");
    let a = english_editor(
        &root.join("a"),
        "strings-a",
        &[format!("0x{only_a:08X} = QM A ONLY"), format!("0x{both:08X} = QM A BOTH")],
        &["[QmMergeTest.Added] = QM A ADDED".to_string()],
    );
    let b = english_editor(
        &root.join("b"),
        "strings-b",
        &[format!("0x{both:08X} = QM B BOTH"), format!("0x{only_b:08X} = QM B ONLY")],
        &["[QmMergeTest.Added] = QM B ADDED".to_string()],
    );
    let table_path = build::stringdb_block_path(english);

    let merged_text = |out: &Path, key: u32| -> String {
        let wad = std::fs::read(out.join(build::LINK_WAD_NAME)).expect("a link WAD");
        let contents = mercs2_formats::patch_wad::read_patch_wad(&wad).expect("re-read");
        let blocks: Vec<_> = contents.blocks.iter().filter(|b| b.path_string == table_path).collect();
        assert_eq!(blocks.len(), 1, "exactly one merged english table in the link WAD");
        let dec = mercs2_formats::sges::decompress_sges(&blocks[0].compressed_data).expect("sges");
        string_entries(&dec[20..])
            .into_iter()
            .find(|(k, _)| *k == key)
            .map(|(_, t)| t)
            .expect("key present")
    };

    let forward = root.join("forward");
    let ids = arg_ids(2);
    let report = build::link_installed(&request(&[&a, &b], &ids), &mut game, &corpus, &forward, None)
        .expect("link");
    assert!(report.plan.ok, "{:?}", report.plan.findings);
    assert!(report.plan.link_block_paths.contains(&table_path));
    assert_eq!(merged_text(&forward, only_a), "QM A ONLY");
    assert_eq!(merged_text(&forward, only_b), "QM B ONLY");
    assert_eq!(merged_text(&forward, both), "QM B BOTH", "the later Shipment in the order wins");
    assert_eq!(merged_text(&forward, added), "QM B ADDED", "an added key merges the same way");

    let reverse = root.join("reverse");
    build::link_installed(&request(&[&b, &a], &ids), &mut game, &corpus, &reverse, None).expect("link");
    assert_eq!(merged_text(&reverse, both), "QM A BOTH", "reversed order, reversed winner");
    assert_eq!(merged_text(&reverse, added), "QM A ADDED");
    assert_eq!(merged_text(&reverse, only_b), "QM B ONLY");
}

/// A string write reaches the front end as well as gameplay: the link merges it into each copy of its
/// table — vz.wad's into the link WAD, shell.wad's into the link's shell patch, both at the table's one
/// path — and a table only shell.wad has (`french`) links into the shell patch alone.
#[test]
fn a_string_write_reaches_the_front_end_s_table() {
    let mut game = retail_game();
    let corpus = corpus_for_tests();
    let english = mercs2_formats::hash::pandemic_hash_m2("english");
    let french = mercs2_formats::hash::pandemic_hash_m2("french");
    let added = mercs2_formats::stringdb::key_hash("[QmFrontEndTest.Added]");
    let root = scratch("front_end_strings");
    let a = english_editor(&root.join("a"), "strings-fe", &[], &["[QmFrontEndTest.Added] = QM ENGLISH".to_string()]);
    let dir = root.join("b");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/french.txt"), "[QmFrontEndTest.Added] = QM FRANCAIS\n").unwrap();
    std::fs::write(
        dir.join("manifest.yaml"),
        "format: 2\nshipment: { name: strings-fr, version: 1.0.0, target: retail }\n\
         contributions:\n  - kind: add_stringdb_keys\n    target: french\n    strings: src/french.txt\n",
    )
    .unwrap();
    let b = discover::open(&dir).expect("open");

    let out = root.join("out");
    let report = build::link_installed(&request(&[&a, &b], &arg_ids(2)), &mut game, &corpus, &out, None).expect("link");
    assert!(report.plan.ok, "{:?}", report.plan.findings);
    for table in [english, french] {
        assert!(report.plan.link_block_paths.contains(&build::stringdb_block_path(table)));
    }
    let text = |wad: &str, table: u32| -> Option<String> {
        let bytes = std::fs::read(out.join(wad)).expect(wad);
        let contents = mercs2_formats::patch_wad::read_patch_wad(&bytes).expect("re-read");
        let block = contents.blocks.iter().find(|b| b.path_string == build::stringdb_block_path(table))?;
        let dec = mercs2_formats::sges::decompress_sges(&block.compressed_data).expect("sges");
        string_entries(&dec[20..]).into_iter().find(|(k, _)| *k == added).map(|(_, t)| t)
    };
    assert_eq!(text(build::LINK_WAD_NAME, english).as_deref(), Some("QM ENGLISH"), "gameplay's english table");
    assert_eq!(text(build::LINK_SHELL_PATCH_NAME, english).as_deref(), Some("QM ENGLISH"), "the front end's english table");
    assert_eq!(text(build::LINK_SHELL_PATCH_NAME, french).as_deref(), Some("QM FRANCAIS"), "the front end's french table");
    assert_eq!(text(build::LINK_WAD_NAME, french), None, "vz.wad has no french table");
}

/// `replace_stringdb_text` in the merge: a text replacement resolves
/// against the table AS MERGED SO FAR in load order, and one that matches nothing is an error.
/// Shipment `setter` sets a key's text to a free-text marker; `replacer` replaces that text. Setter
/// first: the replacement sees the marker and wins. Replacer first: it runs against the base, where
/// no entry has that text, and the link fails naming the Shipment, the table and the text.
#[test]
fn a_text_replacement_resolves_against_the_table_merged_so_far() {
    let mut game = retail_game();
    let corpus = corpus_for_tests();
    use mercs2_formats::types::{TYPE_HASH_STRINGDB, TYPE_ID_STRINGDB};
    let english = mercs2_formats::hash::pandemic_hash_m2("english");
    let base = game
        .container_for_asset(english, TYPE_HASH_STRINGDB, TYPE_ID_STRINGDB)
        .expect("retail vz.wad must carry the english string table");
    let entries = string_entries(&base);
    let key = entries[0].0;
    // Free text, with the characters a key-based parser would have choked on.
    let marker = "QM merge marker: set by text-setter = 100%";
    assert!(entries.iter().all(|(_, t)| t != marker));

    let root = scratch("deploy_replace_text");
    let setter = english_editor(&root.join("setter"), "text-setter", &[format!("0x{key:08X} = {marker}")], &[]);
    let rdir = root.join("replacer");
    std::fs::create_dir_all(rdir.join("src")).unwrap();
    std::fs::write(rdir.join("src/pairs.txt"), format!("# the setter's text\n{marker}\tQM REPLACED\n")).unwrap();
    std::fs::write(
        rdir.join("manifest.yaml"),
        "format: 2\nshipment: { name: text-replacer, version: 1.0.0, target: retail }\n\
         contributions:\n  - kind: replace_stringdb_text\n    target: english\n    pairs: src/pairs.txt\n",
    )
    .unwrap();
    let replacer = discover::open(&rdir).expect("open");

    let table_path = build::stringdb_block_path(english);
    let ids = arg_ids(2);

    let forward = root.join("forward");
    let report = build::link_installed(&request(&[&setter, &replacer], &ids), &mut game, &corpus, &forward, None)
        .expect("link");
    assert!(report.plan.ok, "{:?}", report.plan.findings);
    let wad = std::fs::read(forward.join(build::LINK_WAD_NAME)).expect("a link WAD");
    let contents = mercs2_formats::patch_wad::read_patch_wad(&wad).expect("re-read");
    let block = contents.blocks.iter().find(|b| b.path_string == table_path).expect("table");
    let dec = mercs2_formats::sges::decompress_sges(&block.compressed_data).expect("sges");
    let text = string_entries(&dec[20..]).into_iter().find(|(k, _)| *k == key).map(|(_, t)| t);
    assert_eq!(text.as_deref(), Some("QM REPLACED"), "the replacement sees the earlier write");

    let reverse = root.join("reverse");
    match build::link_installed(&request(&[&replacer, &setter], &ids), &mut game, &corpus, &reverse, None) {
        Err(e @ BuildError::Lower { .. }) => {
            let m = e.to_string();
            assert!(m.contains("text-replacer"), "names the Shipment: {m}");
            assert!(m.contains("english"), "names the table: {m}");
            assert!(m.contains(marker), "names the unmatched text: {m}");
        }
        other => panic!("run first, the replacement matches nothing and must fail, got {other:?}"),
    }
    assert!(!reverse.join(build::LINK_WAD_NAME).exists(), "nothing is linked");
}

/// The kind's own lowering applies the same rule: a pair whose old text no entry of the shipped
/// table has is refused, naming the Shipment, the table and the text.
#[test]
fn a_text_replacement_that_matches_nothing_fails_the_build() {
    let mut game = retail_game();
    let dir = scratch("replace_text_miss");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/pairs.txt"), "No retail string reads like this: qm-miss\tX\n").unwrap();
    let s = shipment(&dir, "  - kind: replace_stringdb_text\n    target: english\n    pairs: src/pairs.txt\n");
    match build::build(&s, Some(&mut game), None, None, None, None) {
        Err(e @ BuildError::Lower { .. }) => {
            let m = e.to_string();
            assert!(m.contains("test-shipment") && m.contains("english"), "{m}");
            assert!(m.contains("No retail string reads like this: qm-miss"), "{m}");
        }
        other => panic!("expected a Lower refusal, got {other:?}"),
    }
}

/// A Shipment's own `qm build` applies its string contributions in contribution order, against the
/// table as edited so far — the same code as `qm link`. So a text
/// replacement of the text the Shipment's own earlier `edit_stringdb` wrote builds, into ONE
/// block for the table; in the reverse order the replacement runs first, matches nothing, and the
/// build fails naming the Shipment, the table and the text.
#[test]
fn a_shipment_build_applies_its_string_writes_in_order() {
    let mut game = retail_game();
    use mercs2_formats::types::{TYPE_HASH_STRINGDB, TYPE_ID_STRINGDB};
    let english = mercs2_formats::hash::pandemic_hash_m2("english");
    let base = game
        .container_for_asset(english, TYPE_HASH_STRINGDB, TYPE_ID_STRINGDB)
        .expect("retail vz.wad must carry the english string table");
    let entries = string_entries(&base);
    let key = entries[0].0;
    let marker = "QM own-build marker: written by edit_stringdb = step 1";
    assert!(entries.iter().all(|(_, t)| t != marker));

    let make = |label: &str, edit_first: bool| {
        let dir = scratch(label);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/english.txt"), format!("0x{key:08X} = {marker}\n")).unwrap();
        std::fs::write(dir.join("src/pairs.txt"), format!("{marker}\tQM OWN BUILD REPLACED\n")).unwrap();
        let edit = "  - kind: edit_stringdb\n    target: english\n    strings: src/english.txt\n";
        let replace = "  - kind: replace_stringdb_text\n    target: english\n    pairs: src/pairs.txt\n";
        let body = if edit_first { format!("{edit}{replace}") } else { format!("{replace}{edit}") };
        (dir.clone(), shipment(&dir, &body))
    };

    let (dir, s) = make("own_order_ok", true);
    let report = build::build(&s, Some(&mut game), None, None, None, None).expect("edit then replace builds");
    let wad = std::fs::read(report.wad.expect("a WAD")).unwrap();
    let contents = mercs2_formats::patch_wad::read_patch_wad(&wad).expect("re-read");
    let table_path = build::stringdb_block_path(english);
    let tables: Vec<_> = contents.blocks.iter().filter(|b| b.path_string == table_path).collect();
    assert_eq!(tables.len(), 1, "ONE block for the table, carrying both contributions");
    assert_eq!(contents.blocks.len(), 1);
    let dec = mercs2_formats::sges::decompress_sges(&tables[0].compressed_data).expect("sges");
    let text = string_entries(&dec[20..]).into_iter().find(|(k, _)| *k == key).map(|(_, t)| t);
    assert_eq!(text.as_deref(), Some("QM OWN BUILD REPLACED"));
    assert!(dir.join("_build/test-shipment.wad").is_file());

    let (_, s) = make("own_order_reversed", false);
    match build::build(&s, Some(&mut game), None, None, None, None) {
        Err(e @ BuildError::Lower { .. }) => {
            let m = e.to_string();
            assert!(m.contains("test-shipment") && m.contains("english") && m.contains(marker), "{m}");
        }
        other => panic!("replace before edit must fail with the no-match error, got {other:?}"),
    }
}

/// A plan that is not ok links nothing: the plan is written as the explanation, and no link WAD or
/// placement record appears.
#[test]
fn an_unsatisfied_requirement_refuses_the_link() {
    let mut game = retail_game();
    let corpus = corpus_for_tests();
    let root = scratch("deploy_refused");
    let a = outfit_shipment(&root.join("a"), "needs-ess", "qm_a", "Aaa");
    std::fs::write(
        root.join("a/manifest.yaml"),
        std::fs::read_to_string(root.join("a/manifest.yaml"))
            .unwrap()
            .replace("contributions:", "load: { requires: [ess] }\ncontributions:"),
    )
    .unwrap();
    let a = discover::open(&a.root).expect("reopen");
    let out = root.join("out");
    let ids = arg_ids(1);
    match build::link_installed(&request(&[&a], &ids), &mut game, &corpus, &out, None) {
        Err(BuildError::Plan(plan)) => {
            assert!(!plan.ok);
            assert!(plan.findings.iter().any(|f| f.code == "M0204"), "{:?}", plan.findings);
        }
        other => panic!("expected BuildError::Plan, got {other:?}"),
    }
    assert!(out.join("load-plan.json").is_file(), "the refused plan is written");
    assert!(!out.join(build::LINK_WAD_NAME).exists(), "nothing is linked");
    assert!(!out.join("placement.json").exists(), "nothing is placed");
}

/// `qm build` refuses while a superseded file is in the game folder. The probe is read-only, so this
/// names a file every game folder has — the `data` directory `vz.wad` sits in — rather than writing
/// anything into the real install.
#[test]
fn build_refuses_a_superseded_file() {
    let mut game = retail_game();
    let dir = scratch("superseded");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("manifest.yaml"),
        "format: 2\nshipment: { name: sup, version: 1.0.0, target: retail }\n\
         supersedes:\n  - { dest: game_root, file: DATA }\ncontributions: []\n",
    )
    .unwrap();
    let s = discover::open(&dir).expect("open");
    match build::build(&s, Some(&mut game), None, None, None, None) {
        Err(BuildError::Superseded { shipment, relative }) => {
            assert_eq!(shipment, "sup");
            assert_eq!(relative, "DATA");
        }
        other => panic!("expected BuildError::Superseded, got {other:?}"),
    }
}

/// A set with no script mod still links qm's hook dispatcher, world loader entry and core hooks onto
/// their hosts (W-a), so every installed game prints each hook's entry line, mods or no mods: the link
/// overlay carries the gameplay splices, the shell patch the front end's, and the placement record
/// mounts both.
#[test]
fn a_set_with_no_script_mods_still_links_qm_s_hooks() {
    let mut game = retail_game();
    let corpus = corpus_for_tests();
    let root = scratch("deploy_none");
    std::fs::create_dir_all(root.join("tex/src")).unwrap();
    std::fs::write(root.join("tex/src/t.png"), fake_png()).unwrap();
    let s = shipment(
        &root.join("tex"),
        "  - kind: replace_texture\n    target: al_hum_boss_ub\n    image: src/t.png\n",
    );
    let out = root.join("out");
    let ids = arg_ids(1);
    let report = build::link_installed(&request(&[&s], &ids), &mut game, &corpus, &out, None).expect("link");
    assert!(report.wad.is_some(), "the link overlay carries qm's splices");
    let targets: Vec<String> = report.linked.iter().map(|l| l.target.clone()).collect();
    assert_eq!(targets, qm_gameplay_hosts(), "{:?}", report.linked);
    for l in &report.linked {
        assert_eq!(l.contributors, vec![link::MODLOADER_CONTRIBUTOR.to_string()]);
    }
    assert!(
        report.log.iter().any(|l| l.starts_with("linked shellbootstrap in ")) && report.log.iter().any(|l| l.starts_with("linked mrxsound in ")),
        "the front end's hooks are linked: {:?}",
        report.log
    );

    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out.join("placement.json")).unwrap()).expect("a placement record");
    assert_eq!(record["format"], build::PLACEMENT_FORMAT);
    let placed = record["placements"].as_array().expect("placements array");
    assert_eq!(placed.len(), 3, "the link overlay, the shell patch and the load plan, placed: {placed:?}");
    assert_eq!(placed[0]["name"], build::LINK_WAD_NAME);
    assert_eq!(placed[1]["name"], build::LINK_SHELL_PATCH_NAME);
    assert_eq!(placed[2]["destination"], serde_json::json!({ "kind": "game_folder", "relative": "scripts/load-plan.json" }));
    // No library: the plan says so with an empty list, so the game folder never lacks the file.
    assert_eq!(report.plan.libraries, Some(Vec::new()));
}

/// ★ The link places its load plan in the game folder (`scripts/load-plan.json`, where the Lua
/// bridge's startup check reads it): the bytes of `--out/load-plan.json`, parsed by the shared
/// definition (`mercs2_formats::load_plan`), hashed in the placement record. Its `libraries` are what
/// the link's tails load: qm's own loader first when a registration needs it, then each library at its
/// hook, its name in that hook's retail host, the settle check on exactly the entry's; a module only an
/// import loads has no hook and is in no host.
#[test]
fn the_link_s_load_plan_lists_the_libraries_its_tails_load() {
    use mercs2_formats::load_plan::{LibraryRow, LoadPlan, LoadSession, GAME_FOLDER_RELATIVE, PLAN_FILE};
    let has = |lua: &[u8], needle: &str| lua.windows(needle.len()).any(|w| w == needle.as_bytes());
    let mut game = retail_game();
    let gate = discover::open(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/live_gate/qm-live-gate"))
        .expect("open the gate Shipment");
    let root = scratch("load_plan_libraries");
    std::fs::create_dir_all(root.join("mod/src")).unwrap();
    std::fs::write(root.join("mod/src/helper.lua"), "function Help() end\n").unwrap();
    // The helper has no `load:`: an import from a retail script that runs (`mrxtimer`, no hook's host)
    // is what runs it (M0313).
    std::fs::write(root.join("mod/src/use.lua"), "local qm_plan_helper = import(\"qm_plan_helper\")\n").unwrap();
    let helper = shipment(
        &root.join("mod"),
        "  - kind: activate_layer\n    layer: vz_state_pmccon004_destroyed\n\
         \x20 - kind: add_script\n    name: qm_plan_helper\n    source: src/helper.lua\n\
         \x20 - kind: patch_lua\n    target: mrxtimer\n    append: src/use.lua\n",
    );
    let out = root.join("out");
    let ids = arg_ids(2);
    let report = build::link_installed(&request(&[&gate, &helper], &ids), &mut game, &corpus_for_tests(), &out, None)
        .expect("links");

    let written = std::fs::read(out.join(PLAN_FILE)).unwrap();
    let placed = std::fs::read(out.join(GAME_FOLDER_RELATIVE)).unwrap();
    assert_eq!(placed, written, "the game folder gets the plan qm wrote");
    let parsed: LoadPlan = serde_json::from_slice(&placed).expect("the plan parses with the shared definition");
    parsed.check().expect("this reader's format");
    assert_eq!(parsed, report.plan);
    let entry = report
        .placements
        .iter()
        .find(|p| p.destination == Destination::GameFolder { relative: GAME_FOLDER_RELATIVE.to_string() })
        .expect("the plan is placed");
    assert_eq!(entry.sha256, build::sha256_hex(&placed));

    let row = |module: &str, item: Option<&str>, session, when: Option<&str>, settles| LibraryRow {
        module: module.into(),
        item: item.map(Into::into),
        session,
        when: when.map(Into::into),
        settles,
    };
    let (g, f) = (LoadSession::Gameplay, LoadSession::FrontEnd);
    let expected = vec![
        row(link::QM_MODLOADER_NAME, None, g, Some("world.scripts_loaded"), true),
        row("qm_gate_world", Some("arg:1"), g, Some("world.scripts_loaded"), true),
        row("qm_gate_load", Some("arg:1"), g, Some("world.load"), false),
        row("qm_gate_save", Some("arg:1"), g, Some("save.complete"), false),
        row("qm_gate_hq", Some("arg:1"), g, Some("hq.enter"), false),
        row("qm_gate_retry", Some("arg:1"), g, Some("world.retry"), false),
        row("qm_gate_cash", Some("arg:1"), g, Some("cash.changed"), false),
        row("qm_plan_helper", Some("arg:2"), g, None, false),
        row("qm_gate_shell", Some("arg:1"), f, Some("shell.boot"), true),
    ];
    assert_eq!(parsed.libraries.as_deref(), Some(&expected[..]));

    let wad = report.wad.expect("a link overlay");
    let shell = out.join(build::LINK_SHELL_PATCH_NAME);
    for r in &expected {
        let in_wad = if r.session == g { &wad } else { &shell };
        assert!(!script_in(in_wad, &r.module).is_empty(), "{} is minted", r.module);
        match &r.when {
            Some(when) => {
                let host = &mercs2_quartermaster::hooks::hook(when).expect("a catalogue hook").host;
                assert!(has(&script_in(in_wad, host), &r.module), "{host} loads {} at {when}", r.module);
            }
            None => {
                for host in qm_gameplay_hosts() {
                    assert!(!has(&script_in(&wad, &host), &r.module), "{host} loads {}, which only an import loads", r.module);
                }
            }
        }
    }
}

/// ★ An import finding refuses the set: a module nothing runs (M0313) and an import nothing provides
/// (M0209) are errors of the plan, on the item whose Lua carries them; the plan is written, not ok,
/// with `libraries: null`, and no WAD is written.
#[test]
fn an_import_finding_refuses_the_link_with_the_plan_written() {
    use mercs2_formats::load_plan::{FindingSeverity, LoadPlan, PLAN_FILE};
    let mut game = retail_game();
    let root = scratch("import_finding_refuses");
    std::fs::create_dir_all(root.join("mod/src")).unwrap();
    std::fs::write(root.join("mod/src/orphan.lua"), "local m = import(\"qm_t_nowhere\")\n").unwrap();
    let orphan = shipment(&root.join("mod"), "  - kind: add_script\n    name: qm_t_orphan\n    source: src/orphan.lua\n");
    let out = root.join("out");
    let ids = arg_ids(1);
    let err = build::link_installed(&request(&[&orphan], &ids), &mut game, &corpus_for_tests(), &out, None)
        .expect_err("the set is refused");
    let plan = match err {
        build::BuildError::Plan(plan) => *plan,
        other => panic!("expected a refused plan, got {other}"),
    };
    assert!(!plan.ok);
    assert_eq!(plan.libraries, None, "a refused link writes no libraries");
    let codes: Vec<(&str, FindingSeverity, &[String])> =
        plan.findings.iter().map(|f| (f.code.as_str(), f.severity, f.items.as_slice())).collect();
    let item = ["arg:1".to_string()];
    assert_eq!(codes, vec![("M0209", FindingSeverity::Error, &item[..]), ("M0313", FindingSeverity::Error, &item[..])]);
    let written: LoadPlan = serde_json::from_slice(&std::fs::read(out.join(PLAN_FILE)).unwrap()).unwrap();
    assert_eq!(written, plan);
    let wads: Vec<_> = std::fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".wad"))
        .collect();
    assert_eq!(wads, Vec::<String>::new(), "nothing is written");
}

/// The gameplay hosts of the catalogue's hooks, in the order the link splices them (by name): every
/// script a deploy link splices qm's code onto.
fn qm_gameplay_hosts() -> Vec<String> {
    let gameplay = mercs2_quartermaster::manifest::LoadSession::Gameplay;
    let mut hosts: Vec<String> =
        mercs2_quartermaster::hooks::hooks().iter().filter(|h| h.sessions.contains(&gameplay)).map(|h| h.host.clone()).collect();
    hosts.sort();
    hosts.dedup();
    hosts
}

/// The script `name` of the patch WAD at `wad`, from whichever block carries it.
fn script_in(wad: &Path, name: &str) -> Vec<u8> {
    let contents = mercs2_formats::patch_wad::read_patch_wad(&std::fs::read(wad).unwrap()).expect("re-read");
    for blk in &contents.blocks {
        let dec = mercs2_formats::sges::decompress_sges(&blk.compressed_data).expect("sges");
        let Ok(parsed) = mercs2_formats::scripts_block::ScriptsBlock::parse(&dec) else { continue };
        if let Some(idx) = parsed.find_script_by_name(name) {
            parsed.verify_csums().expect("CSUMs");
            return parsed.extract_lua(idx).unwrap();
        }
    }
    panic!("{} carries no script {name}", wad.display())
}

/// ★ The live gate's Shipments (`tests/fixtures/live_gate`, plan ws5 §9 step 2) link against retail, each
/// alone, and the gate's libraries make the link generate each hook it tests on its retail host: the
/// engine-called `world.load` and `save.complete`, `world.begin` and the filtered `world.retry` on the
/// `vz` master, `hq.enter` inside `mrxhq`, the `CashAdded` subscription, and the front end's entry.
#[test]
fn the_live_gate_links_every_hook_it_tests() {
    let gate = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/live_gate");
    let has = |lua: &[u8], needle: &str| lua.windows(needle.len()).any(|w| w == needle.as_bytes());
    for name in ["qm-live-gate", "qm-live-gate-dialog", "qm-live-gate-nodialog"] {
        let mut game = retail_game();
        let s = discover::open(&gate.join(name)).expect("open the gate Shipment");
        let out = scratch(&format!("live_gate_{name}"));
        let ids = arg_ids(1);
        let report = build::link_installed(&request(&[&s], &ids), &mut game, &corpus_for_tests(), &out, None).expect("links");
        let wad = report.wad.expect("a link overlay");
        let vz = script_in(&wad, "vz");
        for needle in ["world.scripts_loaded", "world.begin", "world.sound_exit"] {
            assert!(has(&vz, needle) || has(&script_in(&wad, "mrxsoundbootstrap"), needle), "{name}: {needle}");
        }
        if name != "qm-live-gate" {
            continue;
        }
        for needle in ["world.load", "world.retry", "save.complete", "CashAdded", "qm_gate_world", "qm_gate_load", "qm_gate_save", "qm_gate_retry", "qm_gate_cash"] {
            assert!(has(&vz, needle), "the vz master carries {needle}");
        }
        let hq = script_in(&wad, "mrxhq");
        assert!(has(&hq, "hq.enter") && has(&hq, "qm_gate_hq"), "mrxhq carries hq.enter and loads qm_gate_hq");
        for lib in ["qm_gate_world", "qm_gate_load", "qm_gate_save", "qm_gate_hq", "qm_gate_retry", "qm_gate_cash"] {
            assert!(has(&script_in(&wad, lib), "[gate] "), "{lib} is minted");
        }
        let shell = out.join(build::LINK_SHELL_PATCH_NAME);
        assert!(has(&script_in(&shell, "shellbootstrap"), "qm_gate_shell"), "the front-end entry loads qm_gate_shell");
        assert!(has(&script_in(&shell, "qm_gate_shell"), "shell.open"), "qm_gate_shell is minted into the shell block");
    }
}

// ---------------------------------------------------------------------------
// raw — the open lower bound
// ---------------------------------------------------------------------------
//
// `raw` is the only kind with no encoder behind it, so its tests are mostly about REFUSALS. The
// declared `touches` is the sole source of the ASET rows, which is why it has to agree with the
// payload's own entry table in both directions — and why each disagreement gets its own fixture.

/// ★ A real retail block carried through `raw` verbatim, against the real `vz.wad`.
///
/// The synthetic fixtures above prove the checks; this proves the passthrough on bytes we did not
/// author. A donor block is the right subject because it is a shape the engine demonstrably loads,
/// so anything the lowering breaks shows up as a difference from something known-good.
#[test]
fn a_retail_block_survives_being_carried_through_raw() {
    let game = retail_game();
    let paths: Vec<PathBuf> = game.paths().iter().map(|p| p.to_path_buf()).collect();
    let hash = mercs2_formats::hash::pandemic_hash_m2("oc_veh_helicopter_md500");
    let donor = mercs2_formats::donor::donor_block(&paths, hash).expect("donor block");

    let (count, entries) = mercs2_formats::ucfx::parse_block_entry_table(&donor);
    assert!(count >= 1);
    let touches = entries
        .iter()
        .map(|e| format!("\"0x{:08X}\"", e.name_hash))
        .collect::<Vec<_>>()
        .join(", ");

    let dir = scratch("raw_retail");
    let s = raw_shipment(&dir, &donor, &touches, "data");
    let report = build::build(&s, None, None, None, None, None).expect("a retail block must carry");
    eprintln!("{}", report.log.join("\n"));

    let wad = report.wad.expect("a WAD");
    let on_disk = std::fs::read(&wad).unwrap();
    let contents = mercs2_formats::patch_wad::read_patch_wad(&on_disk).expect("re-read");
    let block = &contents.blocks[0];
    assert_eq!(block.aset_entries.len(), entries.len());
    assert!(block
        .aset_entries
        .iter()
        .all(|r| r.u32_2 & 0xFFFF == 0xFFFF));

    let dec = mercs2_formats::sges::decompress_sges(&block.compressed_data).expect("sges");
    assert_eq!(dec, donor, "retail bytes must survive verbatim");

    // The self-check must be clean on our own output, and `verify_emitted` already required it
    // before the write — this asserts the same thing from outside, so a regression in that call
    // site is visible here too.
    assert_eq!(
        mercs2_quartermaster::lint::artifact_checks(&contents.blocks),
        vec![]
    );
    eprintln!(
        "wad_simulator subject: cargo run --bin wad_simulator -- --wad {} --base-wad {} \
         --skip-audio",
        wad.display(),
        paths[0].display()
    );
}

// ---------------------------------------------------------------------------
// The emitted-artifact self-check
// ---------------------------------------------------------------------------

/// Every WAD the builder writes must have been read back and checked first.
///
/// This asserts the WIRING, which is the part that can silently rot: `artifact_checks` has its own
/// unit tests, but a self-check nobody calls is worth nothing. A real build's log must therefore
/// show the WAD came back out of `read_patch_wad` cleanly.
#[test]
fn a_built_wad_is_read_back_and_self_checked() {
    let mut game = retail_game();

    let hash = mercs2_formats::hash::pandemic_hash_m2("al_hum_boss_ub");
    let existing = game
        .texture(hash)
        .expect("al_hum_boss_ub must exist in vz.wad");
    let dir = scratch("selfcheck");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/t.png"),
        solid_png(existing.width, existing.height),
    )
    .unwrap();
    let s = shipment(
        &dir,
        "  - kind: replace_texture
    target: al_hum_boss_ub
    image: src/t.png
",
    );

    let report = build::build(&s, Some(&mut game), None, None, None, None).expect("build");
    let wad = report.wad.expect("a WAD must be emitted");
    let contents = mercs2_formats::patch_wad::read_patch_wad(&std::fs::read(&wad).unwrap())
        .expect("the WAD we wrote must read back — verify_emitted already required this");

    // The self-check must be CLEAN on our own output. A finding here is a builder bug: this is the
    // exact shape (single-entry block, sentinel rungs, honest packed_field) our lowering emits.
    let found = mercs2_quartermaster::lint::artifact_checks(&contents.blocks);
    assert_eq!(
        found,
        vec![],
        "our own lowering must not trip the artifact rules"
    );

    // And the build recorded that it ran, so a future refactor that drops the call is visible.
    assert!(
        report.log.iter().any(|l| l.contains("wrote")),
        "the build log must record the emit it verified: {:?}",
        report.log
    );
}

// ---------------------------------------------------------------------------
// add_movie
// ---------------------------------------------------------------------------

/// ★ Replacing SHELL, the front end's menu, ships in the shell patch: `shell.wad` holds the movie and
/// the front end mounts only it and `shell-patch.wad`. No overlay is written, and the patch carries
/// `shell.wad`'s CSUM row.
#[test]
fn replacing_shell_ships_in_the_shell_patch() {
    let mut game = retail_game();
    let dir = scratch("add_movie_shell");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let movie = tiny_gfx_movie();
    std::fs::write(dir.join("src/ui.gfx"), &movie).unwrap();
    let s = shipment(&dir, "  - kind: add_movie\n    name: SHELL\n    movie: src/ui.gfx\n");
    let out = dir.join("_build");
    let report = build::build(&s, Some(&mut game), None, Some(&out), None, None).expect("builds");
    assert!(report.wad.is_none(), "no overlay: gameplay never shows SHELL");
    assert!(!report.placements.iter().any(|p| p.destination == Destination::Overlay));
    let shell = report.placements.iter().find(|p| p.destination == Destination::ShellPatch).expect("a shell patch");
    let shell_file = out.join(&shell.name);
    let (hash, carried) = read_back_movie(&std::fs::read(&shell_file).unwrap());
    assert_eq!(hash, mercs2_formats::hash::pandemic_hash_m2("SHELL"));
    assert_eq!(carried, movie);
    let vz = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let shell_wad = mercs2_quartermaster::sound::sibling_wad(&vz, "shell.wad").unwrap();
    assert_eq!(
        mercs2_formats::donor::base_csum(&shell_file).unwrap(),
        mercs2_formats::donor::base_csum(&shell_wad).unwrap(),
        "the shell patch carries shell.wad's CSUM row"
    );
    assert!(
        !mercs2_quartermaster::lint::game_checks(&s.manifest, &mut game).iter().any(|d| d.rule.code == "M0192"),
        "SHELL is a shipped movie, so replacing it is no M0192"
    );
}

/// ★ `add_movie` end to end against the retail WADs — the injector the Scaleform work was missing.
#[test]
fn add_movie_builds_end_to_end() {
    let mut game = retail_game();
    let dir = scratch("add_movie");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let movie = tiny_gfx_movie();
    std::fs::write(dir.join("src/ui.gfx"), &movie).unwrap();
    let s = shipment(
        &dir,
        "  - kind: add_movie\n    name: qm_test_hud\n    movie: src/ui.gfx\n",
    );

    let report = build::build(&s, Some(&mut game), None, None, None, None).expect("add_movie must build");
    assert!(
        report
            .diagnostics
            .iter()
            .all(|d| d.severity < mercs2_quartermaster::Severity::Error),
        "{:?}",
        report.diagnostics
    );

    let wad_path = report.wad.expect("a WAD must be emitted");
    let on_disk = std::fs::read(&wad_path).unwrap();
    assert_eq!(report.placements[0].sha256, build::sha256_hex(&on_disk));

    let (hash, carried) = read_back_movie(&on_disk);
    assert_eq!(
        hash,
        mercs2_formats::hash::pandemic_hash_m2("qm_test_hud"),
        "the asset must be reachable under the name the author wrote"
    );

    // (3) The movie survives verbatim. Not "the same length" — the same bytes, and still a movie:
    // an injector that mangled the payload would still produce a WAD that loads and a container
    // that checksums, and the only symptom would be `GFxLoader read failed` in-game.
    assert_eq!(carried, movie, "the movie must be carried byte for byte");
    let reparsed = mercs2_formats::gfx_stream::TagStream::parse(&carried).expect("still a movie");
    assert_eq!(&reparsed.magic, b"GFX");
    assert_eq!(reparsed.version, 8, "retail movies are all version 8");

    // The log records the tag census, so a movie that arrived empty cannot pass unnoticed.
    let log = report.log.join("\n");
    assert!(log.contains("add_movie qm_test_hud"), "{log}");
    assert!(log.contains("4 tag(s)"), "{log}");

    // Determinism: the verify-by-hash mandate only means something if two builds agree byte for byte.
    let again = build::build(&s, Some(&mut game), None, Some(&dir.join("second")), None, None)
        .expect("second build");
    assert_eq!(
        report.placements[0].sha256, again.placements[0].sha256,
        "two builds of one Shipment must be byte-identical"
    );
}

// ──────────────────────────────────────────────────────────────────────────── edit_stringdb

/// ★ `edit_stringdb` end to end against retail vz.wad, then re-read.
///
/// The corpus already proved the CODEC byte-identical against all six retail language tables; this
/// proves the CONTRIBUTION — reading the base table from the game stack, splicing the edit into a
/// same-hash block, and re-reading it out of the emitted WAD. Edits a key by its HASH (read live
/// from the table it is about to edit) so the test does not depend on knowing a bracket-key name.
#[test]
fn edit_stringdb_builds_end_to_end() {
    let mut game = retail_game();
    use mercs2_formats::types::{TYPE_HASH_STRINGDB, TYPE_ID_STRINGDB};
    let english = mercs2_formats::hash::pandemic_hash_m2("english");

    // Read the base table and pick a real key + its shipped text, live.
    let base = game
        .container_for_asset(english, TYPE_HASH_STRINGDB, TYPE_ID_STRINGDB)
        .expect("retail vz.wad must carry the english string table");
    let (ks, kl) = {
        // Re-extract KEYS to read a real key hash.
        let find = |tag: &[u8; 4]| -> (usize, usize) {
            let le = |o: usize| u32::from_le_bytes([base[o], base[o + 1], base[o + 2], base[o + 3]]) as usize;
            let data = le(4);
            for i in 0..le(16) {
                let row = 20 + i * 20;
                if &base[row..row + 4] == tag {
                    return (data + le(row + 4), le(row + 8));
                }
            }
            panic!("no {tag:?} chunk");
        };
        find(b"KEYS")
    };
    let key_hash = u32::from_le_bytes([base[ks + 4], base[ks + 5], base[ks + 6], base[ks + 7]]);
    let _ = kl;

    let dir = scratch("edit_stringdb_e2e");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    // The new text is longer than most single strings, exercising the resize path.
    std::fs::write(
        dir.join("src/english.txt"),
        format!("0x{key_hash:08X} = QUARTERMASTER EDIT — a deliberately long replacement string\n"),
    )
    .unwrap();
    let s = shipment(
        &dir,
        "  - kind: edit_stringdb\n    target: english\n    strings: src/english.txt\n",
    );

    let report = build::build(&s, Some(&mut game), None, None, None, None).expect("must build");
    let on_disk = std::fs::read(report.wad.expect("a WAD")).unwrap();

    // Re-read the emitted overlay and confirm the ONE key changed and the table still parses.
    let contents = mercs2_formats::patch_wad::read_patch_wad(&on_disk).expect("re-read");
    assert_eq!(contents.blocks.len(), 1);
    let block = &contents.blocks[0];
    let row = &block.aset_entries[0];
    assert_eq!(row.asset_hash, english, "the row must name the english table");
    assert_eq!(row.u32_3, TYPE_ID_STRINGDB, "type id must dispatch to the stringdb loader");
    assert_eq!(row.u32_2 & 0xFFFF, 0xFFFF, "a string table has no LOD rung; must be primary");

    let dec = mercs2_formats::sges::decompress_sges(&block.compressed_data).expect("sges");
    let container = &dec[20..]; // past the single-entry block table
    let ex = |tag: &[u8; 4]| {
        let le = |o: usize| u32::from_le_bytes([container[o], container[o + 1], container[o + 2], container[o + 3]]) as usize;
        let data = le(4);
        for i in 0..le(16) {
            let r = 20 + i * 20;
            if &container[r..r + 4] == tag {
                return container[data + le(r + 4)..data + le(r + 4) + le(r + 8)].to_vec();
            }
        }
        panic!("no {tag:?}");
    };
    let db = mercs2_formats::stringdb::parse(&ex(b"KEYS"), &ex(b"STRS")).expect("parse edited table");
    let edited = db.entries.iter().find(|e| e.key_hash == key_hash).expect("key present");
    assert!(
        edited.text.contains("QUARTERMASTER EDIT"),
        "the edited key must carry the new text, got {:?}",
        edited.text
    );
}

/// A key that is not in the table is refused BY NAME rather than silently dropped — a dropped
/// correction is the exact failure the SYEK/KEYS tag confusion once produced.
#[test]
fn edit_stringdb_refuses_an_unknown_key() {
    let mut game = retail_game();
    let dir = scratch("edit_stringdb_unknown");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/english.txt"), "[No.Such.Key.At.All] = x\n").unwrap();
    let s = shipment(
        &dir,
        "  - kind: edit_stringdb\n    target: english\n    strings: src/english.txt\n",
    );
    match build::build(&s, Some(&mut game), None, None, None, None) {
        Err(e) => assert!(format!("{e:?}").contains("No.Such.Key"), "must name the key: {e:?}"),
        Ok(_) => panic!("an unknown key must not build"),
    }
}

// ──────────────────────────────────────────────────────────────────────────── donor auto-pick

/// Omitting `donor:` on an add_outfit picks the wearer's hero model and proceeds. With a placeholder model the build then fails at model
/// IMPORT, which is exactly the proof: auto-pick ran and handed off.
#[test]
fn add_outfit_without_donor_auto_picks_and_proceeds() {
    let mut game = retail_game();
    let dir = scratch("auto_donor");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    // Not a real glTF — enough to prove control reached the importer past auto-pick.
    std::fs::write(dir.join("src/model.glb"), b"not a real glb").unwrap();
    let s = shipment(
        &dir,
        "  - kind: add_outfit\n    name: pmc_hum_auto\n    slug: AutoFit\n    \
         display: Auto\n    wearer: mattias\n    model: src/model.glb\n",
    );

    match build::build(&s, Some(&mut game), None, None, None, None) {
        Err(e) => {
            let m = format!("{e:?}");
            assert!(
                !m.contains("auto-pick"),
                "auto-pick should have run, not refused: {m}"
            );
            // It got as far as trying to read the (bogus) model — the importer, past donor.
            assert!(
                m.to_lowercase().contains("glb")
                    || m.to_lowercase().contains("gltf")
                    || m.to_lowercase().contains("model")
                    || m.to_lowercase().contains("import"),
                "expected a model-import failure after auto-pick, got: {m}"
            );
        }
        Ok(_) => panic!("a bogus model should not build"),
    }
}

/// A wearer the auto-pick does not know is refused clearly rather than silently hosting on nothing.
#[test]
fn add_outfit_without_donor_and_unknown_wearer_is_refused() {
    let mut game = retail_game();
    let dir = scratch("auto_donor_bad");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/model.glb"), b"x").unwrap();
    let s = shipment(
        &dir,
        "  - kind: add_outfit\n    name: pmc_hum_x\n    slug: X\n    display: X\n    \
         wearer: bulldog\n    model: src/model.glb\n",
    );
    match build::build(&s, Some(&mut game), None, None, None, None) {
        Err(e) => assert!(
            format!("{e:?}").contains("bulldog"),
            "the refusal should name the unknown wearer: {e:?}"
        ),
        Ok(_) => panic!("an unknown wearer with no donor must not build"),
    }
}

// ──────────────────────────────────────────────────────────────────────── M0192 (add_movie)

/// M0192: a movie under a name retail ships is a REPLACEMENT and stays quiet; a novel name warns,
/// because the engine references movies by fixed name and nothing points at a new one.
#[test]
fn add_movie_replacement_is_quiet_but_a_novel_name_warns() {
    let mut game = retail_game();
    use mercs2_quartermaster::lint;

    // `MINIMAP` is a real cfx_pack in vz.wad (the mounted stack) — replacing it is proven.
    let dir = scratch("m0192_quiet");
    let quiet = shipment(&dir, "  - kind: add_movie\n    name: MINIMAP\n    movie: src/x.gfx\n");
    assert!(
        !lint::game_checks(&quiet.manifest, &mut game)
            .iter()
            .any(|d| d.rule.code == "M0192"),
        "replacing a shipped movie must not warn"
    );

    // A name retail does not ship: the movie would sit in the WAD, referenced by nothing.
    let dir2 = scratch("m0192_fires");
    let fires = shipment(
        &dir2,
        "  - kind: add_movie\n    name: qm_totally_novel_movie\n    movie: src/x.gfx\n",
    );
    assert!(
        lint::game_checks(&fires.manifest, &mut game)
            .iter()
            .any(|d| d.rule.code == "M0192"),
        "a novel movie name must warn that nothing references it"
    );

    // ★ The SAME novel name via `add_ui` must stay quiet — add_ui bakes the FlashWidget that plays
    // it, so the movie IS referenced. This is exactly the gap M0192 exists to catch, now closed by a
    // typed kind rather than a hand-written patch_lua.
    let dir3 = scratch("m0192_add_ui_quiet");
    let ui = shipment(
        &dir3,
        "  - kind: add_ui\n    name: qm_totally_novel_movie\n    movie: src/x.gfx\n",
    );
    assert!(
        !lint::game_checks(&ui.manifest, &mut game)
            .iter()
            .any(|d| d.rule.code == "M0192"),
        "add_ui wires its own movie up, so a novel name must NOT warn"
    );
}

// ──────────────────────────────────────────────────────────────────────── M0194 (activate_layer)

/// M0194: activating a layer retail actually ships stays quiet; a name no layer carries warns,
/// because `MrxLayerManager.MarkForAddition` keys on the layer NAME and a wrong one reaches nothing.
#[test]
fn activate_layer_of_a_real_layer_is_quiet_but_an_unknown_name_warns() {
    let mut game = retail_game();
    use mercs2_quartermaster::lint;
    use mercs2_quartermaster::manifest::asset_hash;
    use mercs2_quartermaster::names::NameTable;

    // Reverse a real layer hash to the name that produced it, so the quiet fixture names a layer the
    // stack genuinely carries — verified by re-hashing (the name→hash→row round-trip M0194 walks).
    let names = NameTable::load(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../mercs2_workshop/data/production_names.json"),
    )
    .expect("the vendored name table must load");
    let layer_type = mercs2_formats::types::TYPE_ID_LAYER;
    let real_layer = game
        .asset_hashes(layer_type)
        .into_iter()
        .find_map(|h| {
            let n = names.reverse(h)?;
            (n.starts_with("vz_state") && asset_hash(n) == h).then(|| n.to_string())
        })
        .expect("at least one vz_state layer hash must reverse to its name");

    let dir = scratch("m0194_quiet");
    let quiet = shipment(&dir, &format!("  - kind: activate_layer\n    layer: {real_layer}\n"));
    assert!(
        !lint::game_checks(&quiet.manifest, &mut game)
            .iter()
            .any(|d| d.rule.code == "M0194"),
        "activating a layer the stack ships ({real_layer}) must not warn"
    );

    // A name no layer carries — MarkForAddition would reach nothing at runtime.
    let dir2 = scratch("m0194_fires");
    let fires = shipment(
        &dir2,
        "  - kind: activate_layer\n    layer: vz_state_qm_totally_novel\n",
    );
    assert!(
        lint::game_checks(&fires.manifest, &mut game)
            .iter()
            .any(|d| d.rule.code == "M0194"),
        "an unknown layer name must warn that MarkForAddition reaches nothing"
    );

    // The warning also covers `replaces:` names — a typo in the layer being removed is just as dead.
    let dir3 = scratch("m0194_replaces");
    let repl = shipment(
        &dir3,
        &format!(
            "  - kind: activate_layer\n    layer: {real_layer}\n    replaces:\n      - vz_state_qm_no_such_layer\n"
        ),
    );
    assert!(
        lint::game_checks(&repl.manifest, &mut game)
            .iter()
            .any(|d| d.rule.code == "M0194"),
        "an unknown replaces: name must warn too"
    );
}

/// ★ activate_layer end to end: a Shipment with no Data half builds into the same `qm_modloader`
/// script `add_ui` mints, whose compiled bytecode carries the `MrxLayerManager` marks — the layer to
/// add and the one it replaces — reached by the one-line trampoline on `wifpmcinterior`.
#[test]
fn activate_layer_builds_the_layer_marks_into_the_mod_loader() {
    let mut game = retail_game();
    let corpus = corpus_for_tests();
    let root = scratch("activate_layer_e2e");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("manifest.yaml"),
        "format: 2\nshipment: { name: layer-mod, version: 1.0.0, target: retail }\n\
         contributions:\n  - kind: activate_layer\n    layer: vz_state_pmccon004_destroyed\n\
         \x20   replaces:\n      - vz_state_pmccon004_pristine\n",
    )
    .unwrap();
    let s = discover::open(&root).expect("open shipment");

    let out = root.join("build");
    let report =
        build::build(&s, Some(&mut game), None, Some(&out), Some(&corpus), None).expect("build");
    eprintln!("{}", report.log.join("\n"));

    let bytes = std::fs::read(report.wad.as_ref().expect("a wad")).unwrap();
    let contents = mercs2_formats::patch_wad::read_patch_wad(&bytes).expect("re-read");

    // The block carrying `wifpmcinterior` (scripts_vz) is republished, now with `qm_modloader`.
    let mut found = false;
    for blk in &contents.blocks {
        let dec = mercs2_formats::sges::decompress_sges(&blk.compressed_data).expect("sges");
        let Ok(parsed) = mercs2_formats::scripts_block::ScriptsBlock::parse(&dec) else {
            continue;
        };
        parsed.verify_csums().expect("CSUMs");
        let Some(idx) = parsed.find_script_by_name("qm_modloader") else {
            continue;
        };
        found = true;
        let luaq = parsed.extract_lua(idx).unwrap();
        // Lua 5.1 keeps string constants in the clear, so the marks and layer names are in the bytes.
        let text = String::from_utf8_lossy(&luaq);
        for needle in [
            "MrxLayerManager",
            "MarkForAddition",
            "vz_state_pmccon004_destroyed",
            "MarkForRemoval",
            "vz_state_pmccon004_pristine",
        ] {
            assert!(text.contains(needle), "qm_modloader bytecode missing {needle:?}");
        }
        // The vz master in the same block carries qm's world entry, which loads it by dynamic_import.
        let vi = parsed.find_script_by_name("vz").expect("the vz master present in the same block");
        let master = String::from_utf8_lossy(&parsed.extract_lua(vi).unwrap()).to_string();
        for needle in ["world.scripts_loaded", "dynamic_import", "qm_modloader"] {
            assert!(master.contains(needle), "the vz master's tail carries {needle:?}");
        }
        let ti = parsed.find_script_by_name("wifpmcinterior").expect("wifpmcinterior present in the same block");
        let interior = String::from_utf8_lossy(&parsed.extract_lua(ti).unwrap()).to_string();
        assert!(!interior.contains("qm_modloader"), "no trampoline in wifpmcinterior");
    }
    assert!(found, "the build must mint a qm_modloader script");
}

// ---------------------------------------------------------------------------
// edit_world — the placement-layer overlay (vz_state / layers_static)
// ---------------------------------------------------------------------------

/// ★ Editing a placement layer, end to end: load a real vz_state block, move one entity in place,
/// and emit an overlay that shadows the base by PTHS path — the edited placement reads back moved,
/// and a NO-OP emit reproduces the layer's decoded bytes exactly.
#[test]
fn edit_world_emits_a_shadowing_layer_overlay_and_no_op_round_trips() {
    let mut game = retail_game();
    // A vz_state block is small and carries placements; find one.
    let mut inputs = None;
    for needle in ["vz_state_pmccon004"] {
        if let Some(i) = game.layer_block(needle).unwrap() {
            if mercs2_formats::placement::load_placements(&i.block).map(|v| !v.is_empty()).unwrap_or(false) {
                inputs = Some(i);
                break;
            }
        }
    }
    let inputs = inputs.expect(
        "no vz_state block with placements in the retail stack (tried vz_state_pmccon004, vz_state_pmc, vz_state)",
    );

    let places = mercs2_formats::placement::load_placements(&inputs.block).expect("parse");
    let target = places[0].clone();

    // Move it, emit the overlay.
    let mut edited = inputs.block.clone();
    let new_pos = [target.pos[0] + 40.0, target.pos[1], target.pos[2] - 15.0];
    let moved_n = mercs2_formats::placement::patch_transform(&mut edited, target.key, Some(new_pos), None);
    assert!(moved_n >= 1);
    let block = build::emit_edited_layer(&inputs, &edited).expect("emit the overlay");

    // The overlay shadows the base block at its own PTHS path, and restates its ASET rows.
    assert_eq!(block.path_string, inputs.path, "the overlay must carry the base's path to shadow it");
    assert_eq!(block.aset_entries.len(), inputs.rows.len(), "every ASET row must be restated");

    // The emitted block decodes to the edited content, and the moved entity reads back.
    let decoded = mercs2_formats::sges::decompress_sges(&block.compressed_data).expect("sges");
    assert_eq!(decoded, edited, "the overlay must carry exactly the edited block");
    let after = mercs2_formats::placement::load_placements(&decoded).expect("re-parse");
    let m = after.iter().find(|p| p.key == target.key).expect("entity present");
    assert_eq!(m.pos, new_pos, "the moved entity must read back at the new position");

    // NO-OP: emitting the unedited layer decodes byte-for-byte to the base.
    let noop = build::emit_edited_layer(&inputs, &inputs.block).expect("emit no-op");
    let noop_decoded = mercs2_formats::sges::decompress_sges(&noop.compressed_data).expect("sges");
    assert_eq!(noop_decoded, inputs.block, "a no-op layer edit must reproduce the block's decoded bytes");
}

/// A real layer's extract (`qm extract-world`'s text) reads back, writes back as the same bytes, and
/// as an edit of its own layer changes nothing.
#[test]
fn a_retail_layer_extract_writes_back_as_it_was_and_changes_nothing() {
    use mercs2_quartermaster::world;
    let mut game = retail_game();
    let mut remodels = 0;
    for needle in ["vz_state_pmccon004", "layers_static"] {
        let inputs = game.layer_block(needle).unwrap().unwrap_or_else(|| panic!("{needle} in the stack"));
        let places = mercs2_formats::placement::load_placements(&inputs.block).expect("placements");
        let models: std::collections::HashMap<u32, u32> = mercs2_formats::placement::load_model_placements(&inputs.block)
            .into_iter()
            .map(|m| (m.key, m.model_hash))
            .collect();
        let names: std::collections::HashMap<String, String> =
            places.iter().filter_map(|p| p.name.clone().map(|n| (format!("0x{:08X}", p.key), n))).collect();
        let dumped: Vec<world::Placed> = places
            .iter()
            .map(|p| world::Placed { key: p.key, name: p.name.clone(), pos: p.pos, quat: p.quat, model: models.get(&p.key).copied() })
            .collect();
        let text = world::extract(&dumped, |_| None).unwrap_or_else(|e| panic!("{needle}: {e}"));
        let doc = world::parse(&text).unwrap_or_else(|e| panic!("{needle}: {e}"));
        assert_eq!(doc.edits.len(), places.len(), "{needle}");
        remodels += doc.edits.iter().filter(|e| e.model.is_some()).count();
        assert_eq!(world::write_world(&doc, |e| names.get(e).cloned()).unwrap(), text, "{needle}");
        let (edited, moved, _) = build::edit_world_block(&inputs.block, &doc, needle).unwrap_or_else(|e| panic!("{needle}: {e}"));
        assert!(moved >= places.len(), "{needle}: {moved} of {}", places.len());
        assert_eq!(edited, inputs.block, "{needle}: its own extract changed the layer");
        eprintln!("{needle}: {} entities, {} B of text", places.len(), text.len());
    }
    assert!(remodels > 0, "neither layer's extract carries a model");
}

/// A linked child moves on its parent: `link:` rewrites the offset of the one placed link naming it,
/// the block reseals, and nothing but the link's offset and its container's CSUM changes. A child no
/// link names is refused.
#[test]
fn edit_world_moves_a_linked_child_on_its_link() {
    use mercs2_formats::physical_link::placed_links_in_order;
    use mercs2_quartermaster::world;
    let mut game = retail_game();
    let layer = "vz_state_mar_city_pristine";
    let inputs = game.layer_block(layer).unwrap().unwrap_or_else(|| panic!("{layer} in the stack"));
    let before = placed_links_in_order(&inputs.block).unwrap();
    let (parent, link) = *before.iter().find(|(_, l)| l.child == 0x0010_D532).expect("the light's link");
    eprintln!("0x0010D532 on 0x{parent:08X}: {link:?}");
    let doc = world::parse(&format!(
        "edits:\n  - entity: \"0x0010D532\"\n    link:\n      pos: [{}, {}, {}]\n",
        link.pos[0] + 3.0,
        link.pos[1],
        link.pos[2]
    ))
    .unwrap();
    let (edited, moved, _) = build::edit_world_block(&inputs.block, &doc, layer).unwrap();
    assert_eq!(moved, 1);
    let after = placed_links_in_order(&edited).unwrap();
    assert_eq!(after.len(), before.len());
    let (p2, l2) = *after.iter().find(|(_, l)| l.child == 0x0010_D532).unwrap();
    assert_eq!((p2, l2.hard_point, l2.name, l2.quat), (parent, link.hard_point, link.name, link.quat));
    assert_eq!(l2.pos, [link.pos[0] + 3.0, link.pos[1], link.pos[2]]);
    for ((_, a), (_, b)) in before.iter().zip(&after) {
        if a.child != 0x0010_D532 {
            assert_eq!(a, b);
        }
    }
    let changed = inputs.block.iter().zip(&edited).filter(|(a, b)| a != b).count();
    assert!((1..=8).contains(&changed), "{changed} bytes changed");
    // The resealed block reads as the game reads it: every container's CSUM holds.
    for (i, (_, r)) in mercs2_formats::ucfx::block_chunk_spans(&edited).unwrap().iter().enumerate() {
        let tag = r.end - 8;
        if &edited[tag..tag + 4] == b"CSUM" {
            let sum = u32::from_le_bytes(edited[tag + 4..tag + 8].try_into().unwrap());
            assert_eq!(sum, mercs2_formats::crc32::crc32_mercs2(&edited[r.start..tag]), "container {i}");
        }
    }
    let control = before.iter().map(|(k, _)| *k).find(|k| before.iter().all(|(_, l)| l.child != *k)).expect("a parent no link names");
    let refused = world::parse(&format!("edits:\n  - entity: \"0x{control:08X}\"\n    link:\n      pos: [0.0, 0.0, 0.0]\n")).unwrap();
    let e = build::edit_world_block(&inputs.block, &refused, layer).unwrap_err();
    assert!(e.contains("no placed PhysicalLink names"), "{e}");
}

/// Two Shipments that edit different layers of one block conflict: each ships the whole block at its
/// path, so the one mounted last would erase the other's edit. The link refuses them as M0207, naming
/// the block; one Shipment editing both layers links.
#[test]
fn two_shipments_writing_one_block_conflict_whatever_layers_they_name() {
    let mut game = retail_game();
    let corpus = corpus_for_tests();
    let root = scratch("world_block_claim");
    let mut edit = |layer: &str| {
        let inputs = game.layer_by_name(layer).unwrap().unwrap_or_else(|| panic!("{layer} is a retail layer")).0;
        let p = mercs2_formats::placement::load_placements(&inputs.block).unwrap()[0].clone();
        (inputs.path, format!("  - entity: \"0x{:08X}\"\n    pos: [{}, {}, {}]\n", p.key, p.pos[0] + 3.0, p.pos[1], p.pos[2]))
    };
    let (path_a, a_edit) = edit("vz_angel_falls_base");
    let (path_b, b_edit) = edit("vz_chi_job005_b");
    assert!(path_a.eq_ignore_ascii_case(&path_b), "both layers are in one block: {path_a} and {path_b}");
    let ship = |name: &str, files: &[(&str, &str, &str)]| {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let mut contributions = String::new();
        for (file, layer, text) in files {
            std::fs::write(dir.join("src").join(file), format!("edits:\n{text}")).unwrap();
            contributions.push_str(&format!("  - kind: edit_world\n    layer: {layer}\n    edits: src/{file}\n"));
        }
        common::build::named_shipment(&dir, name, &contributions)
    };
    let a = ship("edits-a", &[("a.yaml", "vz_angel_falls_base", &a_edit)]);
    let b = ship("edits-b", &[("b.yaml", "vz_chi_job005_b", &b_edit)]);
    let plan = match build::link_installed(&request(&[&a, &b], &arg_ids(2)), &mut game, &corpus, &root.join("two"), None) {
        Err(BuildError::Plan(plan)) => *plan,
        Err(other) => panic!("expected a refused plan, got {other}"),
        Ok(_) => panic!("two Shipments writing one block must conflict"),
    };
    let m0207: Vec<_> = plan.findings.iter().filter(|f| f.code == "M0207").collect();
    assert_eq!(m0207.len(), 1, "{:?}", plan.findings);
    assert!(m0207[0].message.contains("edits-a") && m0207[0].message.contains("edits-b"), "{}", m0207[0].message);
    assert!(m0207[0].message.to_ascii_lowercase().contains(&path_a.to_ascii_lowercase()), "{}", m0207[0].message);
    assert_eq!(m0207[0].items, vec!["arg:1".to_string(), "arg:2".to_string()]);

    let both = ship("edits-both", &[("a.yaml", "vz_angel_falls_base", &a_edit), ("b.yaml", "vz_chi_job005_b", &b_edit)]);
    let report = build::link_installed(&request(&[&both], &arg_ids(1)), &mut game, &corpus, &root.join("one"), None)
        .expect("one Shipment writing both layers links");
    assert!(report.plan.ok, "{:?}", report.plan.findings);
}

/// ★ edit_world end to end: a Shipment that moves one entity in a real layer builds into an overlay
/// that shadows the base layer and reads the entity back at its new position.
#[test]
fn edit_world_builds_an_overlay_that_moves_an_entity() {
    let mut game = retail_game();
    // Find a layer needle that resolves to a block with placements.
    let mut found = None;
    for needle in ["vz_state_pmccon004"] {
        if let Some(inp) = game.layer_block(needle).unwrap() {
            if let Ok(p) = mercs2_formats::placement::load_placements(&inp.block) {
                if !p.is_empty() {
                    found = Some((needle.to_string(), inp.block.clone(), p[0].clone(), inp.path.clone()));
                    break;
                }
            }
        }
    }
    let (needle, base_block, target, base_path) = found.expect(
        "no vz_state layer with placements in the retail stack (tried vz_state_pmccon004, vz_state_pmc, vz_state)",
    );
    let new_pos = [target.pos[0] + 55.0, target.pos[1], target.pos[2] - 10.0];

    let dir = scratch("edit_world");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/world.yaml"),
        format!(
            "edits:\n  - entity: \"0x{:08X}\"\n    pos: [{}, {}, {}]\n",
            target.key, new_pos[0], new_pos[1], new_pos[2]
        ),
    )
    .unwrap();
    let s = shipment(
        &dir,
        &format!("  - kind: edit_world\n    layer: \"{needle}\"\n    edits: src/world.yaml\n"),
    );

    let report = build::build(&s, Some(&mut game), None, None, None, None).expect("edit_world must build");
    let on_disk = std::fs::read(report.wad.expect("a WAD")).unwrap();
    let contents = mercs2_formats::patch_wad::read_patch_wad(&on_disk).expect("re-read");
    // The overlay shadows the base layer block at its PTHS path.
    let block = contents.blocks.iter().find(|b| b.path_string == base_path).expect("layer overlay present");
    let decoded = mercs2_formats::sges::decompress_sges(&block.compressed_data).expect("sges");
    let after = mercs2_formats::placement::load_placements(&decoded).expect("re-parse");
    let moved = after.iter().find(|p| p.key == target.key).expect("entity present");
    assert_eq!(moved.pos, new_pos, "the entity must read back at the new position");
    // The container the edit wrote into is resealed: every CSUM of the overlay holds.
    let (_, issues) = mercs2_formats::ucfx::walk_decompressed_block(&decoded, &base_path);
    let stale: Vec<_> = issues.iter().filter(|i| i.detail.contains("CSUM")).collect();
    assert!(stale.is_empty(), "{stale:?}");
    // Every other entity is where it was.
    let before = mercs2_formats::placement::load_placements(&base_block).unwrap();
    for (a, b) in before.iter().zip(&after) {
        if a.key != target.key {
            assert_eq!(a.pos, b.pos, "a non-target entity moved");
        }
    }
}

// ---------------------------------------------------------------------------
// add_animation / replace_animation — the retail clip container
// ---------------------------------------------------------------------------

/// Against retail: a replace of a shipped Havok clip builds under the target's own hash, and a
/// replace of a MANM keyframe animation is refused by kind rather than overwritten with a clip.
#[test]
fn replace_animation_replaces_a_clip_and_refuses_a_keyframe_animation() {
    use mercs2_formats::anim_container::{classify, parse_container, AnimContainerKind};
    use mercs2_formats::types::{TYPE_HASH_ANIMATION, TYPE_ID_ANIMATION};
    let mut game = retail_game();
    let (mut clip_target, mut keyframe_target) = (None, None);
    for h in game.asset_hashes(TYPE_ID_ANIMATION) {
        let c = game
            .container_for_asset(h, TYPE_HASH_ANIMATION, TYPE_ID_ANIMATION)
            .expect("every animation row resolves to a container");
        match classify(&parse_container(&c).expect("retail container reads")).expect("known kind") {
            AnimContainerKind::HavokClip { .. } if clip_target.is_none() => clip_target = Some(h),
            AnimContainerKind::Keyframe if keyframe_target.is_none() => keyframe_target = Some(h),
            _ => {}
        }
        if clip_target.is_some() && keyframe_target.is_some() {
            break;
        }
    }
    let clip_target = clip_target.expect("retail ships Havok clips");
    let keyframe_target = keyframe_target.expect("retail ships 29 MANM keyframe animations");

    let dir = scratch("replace_animation");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/c.hkx"), ANIM_CLIP).unwrap();
    std::fs::write(dir.join("src/c.trnm"), anim_trnm(anim_tracks())).unwrap();
    let s = shipment(
        &dir,
        &format!("  - kind: replace_animation\n    target: \"0x{clip_target:08X}\"\n    clip: src/c.hkx\n    trnm: src/c.trnm\n"),
    );
    let report = build::build(&s, Some(&mut game), None, None, None, None).expect("a clip replace builds");
    let (_, hash, chunks) = read_back_animation(&std::fs::read(report.wad.unwrap()).unwrap());
    assert_eq!(hash, clip_target, "same hash");
    assert_eq!(chunks[1].body, ANIM_CLIP);

    let dir = scratch("replace_animation_manm");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/c.hkx"), ANIM_CLIP).unwrap();
    std::fs::write(dir.join("src/c.trnm"), anim_trnm(anim_tracks())).unwrap();
    let s = shipment(
        &dir,
        &format!("  - kind: replace_animation\n    target: \"0x{keyframe_target:08X}\"\n    clip: src/c.hkx\n    trnm: src/c.trnm\n"),
    );
    match build::build(&s, Some(&mut game), None, None, None, None) {
        Err(BuildError::Lower { message, .. }) => assert!(message.contains("MANM"), "{message}"),
        other => panic!("a MANM target must be refused, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// add_model (rigid) with `textures:`
// ---------------------------------------------------------------------------

/// Against retail: a rigid `add_model` with a diffuse map ships the map as its own texture block and
/// repoints the HOST group's material at it. Asserted in the emitted MTRL itself: the host material's
/// diffuse slot names the new texture's hash.
#[test]
fn a_rigid_add_model_with_textures_repoints_the_host_material() {
    let mut game = retail_game();
    let donor = "oc_veh_helicopter_md500";
    let paths: Vec<PathBuf> = game.paths().iter().map(|p| p.to_path_buf()).collect();
    let donor_blk = mercs2_formats::donor::donor_block(&paths, mercs2_formats::hash::pandemic_hash_m2(donor))
        .expect("donor block");
    let n = u32::from_le_bytes(donor_blk[16..20].try_into().unwrap()) as usize;
    let ucfx = &donor_blk[20..20 + n];
    let groups = mercs2_formats::texture::group_prmt_material_indices(ucfx);
    let mats = mercs2_formats::texture::parse_mtrl(ucfx, mercs2_formats::texture::MtrlSource::Model)
        .expect("parse the donor MTRL");
    // A host whose every material samples a texture and names a diffuse.
    let host = groups
        .iter()
        .position(|ms| {
            !ms.is_empty()
                && ms.iter().all(|&m| {
                    mats.get(m).is_some_and(|x| {
                        x.flags & build::MTRL_TEXTURED != 0 && x.textures.first().is_some_and(|&h| h != 0)
                    })
                })
        })
        .expect("the donor has a textured group");
    let host_mat = groups[host][0];

    let dir = scratch("add_model_textures");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/prop.glb"), cube_glb()).unwrap();
    std::fs::write(dir.join("src/prop_d.png"), solid_png(64, 64)).unwrap();
    let s = shipment(
        &dir,
        &format!(
            "  - kind: add_model\n    name: qm_test_tex_prop\n    model: src/prop.glb\n    donor: {donor}\n    \
             group: {host}\n    textures:\n      diffuse: src/prop_d.png\n"
        ),
    );
    let report = build::build(&s, Some(&mut game), None, None, None, None).expect("a textured rigid prop builds");
    let on_disk = std::fs::read(report.wad.expect("a WAD")).unwrap();
    let contents = mercs2_formats::patch_wad::read_patch_wad(&on_disk).expect("re-read");
    let want = mercs2_formats::hash::pandemic_hash_m2("qm_test_tex_prop_dm");
    let model = mercs2_formats::hash::pandemic_hash_m2("qm_test_tex_prop");

    let mut seen_model = false;
    let mut seen_texture = false;
    for block in &contents.blocks {
        let dec = mercs2_formats::sges::decompress_sges(&block.compressed_data).expect("sges");
        let (_, entries) = mercs2_formats::ucfx::parse_block_entry_table(&dec);
        if entries[0].name_hash == want {
            assert_eq!(entries[0].type_hash, mercs2_formats::types::TYPE_HASH_TEXTURE);
            seen_texture = true;
        }
        if entries[0].name_hash == model {
            let emitted = mercs2_formats::texture::parse_mtrl(&dec[20..], mercs2_formats::texture::MtrlSource::Model)
                .expect("parse the emitted MTRL");
            assert_eq!(
                emitted[host_mat].textures[0], want,
                "the host material's diffuse must name the new texture"
            );
            let emitted_groups = mercs2_formats::texture::group_prmt_material_indices(&dec[20..]);
            assert_eq!(emitted_groups[host][0], host_mat, "the host keeps its material record");
            seen_model = true;
        }
    }
    assert!(seen_model && seen_texture, "model {seen_model}, texture {seen_texture}");
    let log = report.log.join("\n");
    assert!(log.contains("qm_test_tex_prop_dm"), "{log}");
}

// ---------------------------------------------------------------------------
// Sound banks and add_language
// ---------------------------------------------------------------------------

/// The sound kinds and `add_language` against the game. The stack is `vz.wad` plus the language
/// WADs a manifest declares, beside it (`compat::game_stack_paths`); `shell.wad` and `English.wad`
/// are read from the same folder.
mod sound {
    use super::common::build::{named_shipment, pcm16_wav, scratch, sound_cue_fields, sound_cue_yaml};
    use mercs2_audio::soundbank::{CueBody, GroupForm, Soundbank};
    use mercs2_audio::sounddb::SoundDb;
    use mercs2_audio::wave::WaveData;
    use mercs2_audio::{AudioEngine, WavebankFile};
    use mercs2_formats::hash::{pandemic_hash_m2 as m2, pandemic_hash_m2_extend};
    use mercs2_formats::patch_wad::{read_patch_wad, PatchBlock};
    use mercs2_formats::types::{TYPE_HASH_SOUNDBANK, TYPE_HASH_WAVEBANK, TYPE_ID_SOUNDBANK, TYPE_ID_WAVEBANK};
    use mercs2_formats::ucfx::{extract_data_chunk, walk_decompressed_block};
    use mercs2_quartermaster::build::{self, Destination};
    use mercs2_quartermaster::compat::PlanInput;
    use mercs2_quartermaster::discover::LoadedShipment;
    use mercs2_quartermaster::{lint, GameStack};
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};

    const SOUNDDB_HASH: u32 = 0xE527_3C14;
    const TYPE_ID_SOUNDDB: u32 = 13;

    fn vz_wad() -> PathBuf {
        mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"))
    }

    /// The stack a build of `shipments` reads: `vz.wad` plus their declared languages' WADs.
    fn stack_for(shipments: &[&LoadedShipment]) -> GameStack {
        let paths = mercs2_quartermaster::compat::game_stack_paths(&vz_wad(), shipments.iter().map(|s| &s.manifest))
            .unwrap_or_else(|e| panic!("{e}"));
        GameStack::open(&paths).unwrap_or_else(|e| panic!("could not open {paths:?}: {e}"))
    }

    /// The vendored Lua corpus the mod loader links against. Panics when it is missing.
    fn corpus() -> PathBuf {
        let mut dir: Option<&Path> = Some(Path::new(env!("CARGO_MANIFEST_DIR")));
        while let Some(d) = dir {
            let c = d.join("crates/mercs2_script/corpus/mercs2-luacd/src");
            if c.is_dir() {
                return c;
            }
            dir = d.parent();
        }
        panic!("the vendored Lua corpus crates/mercs2_script/corpus/mercs2-luacd/src is missing")
    }

    /// A retail table body, `(entry hash, type)`, from `stack`.
    fn table(stack: &mut GameStack, entry: u32, type_hash: u32, type_id: u32) -> Vec<u8> {
        let c = stack
            .container_for_asset(entry, type_hash, type_id)
            .unwrap_or_else(|| panic!("0x{entry:08X} / 0x{type_hash:08X} is not in the stack"));
        extract_data_chunk(&c).expect("data leaf")
    }

    /// Every `(name hash, type hash, container)` of `block`.
    fn entries_of(block: &PatchBlock) -> Vec<(u32, u32, Vec<u8>)> {
        let dec = mercs2_formats::sges::decompress_sges(&block.compressed_data).expect("sges");
        let (parsed, issues) = walk_decompressed_block(&dec, &block.path_string);
        assert!(issues.is_empty(), "{:?}", issues.iter().map(|i| &i.detail).collect::<Vec<_>>());
        parsed.entries.iter().zip(parsed.containers).map(|(e, c)| (e.name_hash, e.type_hash, c)).collect()
    }

    /// Every `(name hash, type hash, data body)` of a block of bank tables.
    fn tables_of(block: &PatchBlock) -> Vec<(u32, u32, Vec<u8>)> {
        entries_of(block)
            .into_iter()
            .map(|(n, t, c)| (n, t, extract_data_chunk(&c).expect("data leaf")))
            .collect()
    }

    /// The blocks of the WAD a placement names.
    fn blocks_of(out: &Path, placement: &build::Placement) -> Vec<PatchBlock> {
        let path = match &placement.destination {
            Destination::LanguagePatch { relative, .. } | Destination::DataWad { relative, .. } => out.join(relative),
            _ => out.join(&placement.name),
        };
        read_patch_wad(&std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())))
            .expect("re-read the WAD")
            .blocks
    }

    fn block_at(blocks: &[PatchBlock], hash: u32) -> &PatchBlock {
        let path = format!("blocks\\VZ\\mod_{hash:08x}.block");
        blocks.iter().find(|b| b.path_string == path).unwrap_or_else(|| panic!("no block {path}"))
    }

    /// A one-cue `replace_sound_cue` Shipment named `name` replacing `cue` of `bank`.
    fn cue_override(dir: &Path, name: &str, bank: &str, language: Option<&str>, cue: &str, samples: &[i16]) -> LoadedShipment {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/new.wav"), pcm16_wav(1, 22050, samples)).unwrap();
        let language = language.map(|l| format!("    language: {l}\n")).unwrap_or_default();
        named_shipment(
            dir,
            name,
            &format!(
                "  - kind: replace_sound_cue\n    bank: {bank}\n{language}    category: ui\n    cue:\n{}",
                sound_cue_fields("      ", cue, "src/new.wav", 7, 8)
            ),
        )
    }

    /// Everything but `changed` of `forked` is `retail`'s: the same groups at the same indices, one
    /// group appended, and every other cue unchanged.
    fn assert_only_cue_changed(retail: &Soundbank, forked: &Soundbank, changed: &[usize]) {
        assert_eq!(forked.bank_hash, retail.bank_hash);
        assert_eq!(forked.groups.len(), retail.groups.len() + changed.len());
        assert_eq!(&forked.groups[..retail.groups.len()], &retail.groups[..], "the game's groups stay as they are");
        assert_eq!(forked.cues.len(), retail.cues.len());
        for (i, (a, b)) in retail.cues.iter().zip(&forked.cues).enumerate() {
            if changed.contains(&i) {
                assert_eq!(a.guid, b.guid, "cue {i} keeps its guid");
                assert_ne!(a, b, "cue {i} is rewritten");
            } else {
                assert_eq!(a, b, "cue {i} stays as it is");
            }
        }
    }

    /// The blocks of the shell patch `report` placed.
    fn shell_patch_blocks(out: &Path, report: &build::BuildReport) -> Vec<PatchBlock> {
        let shell = report.placements.iter().find(|p| p.destination == Destination::ShellPatch).expect("a shell patch");
        blocks_of(out, shell)
    }

    /// The `shell.wad` beside the configured `vz.wad`, opened on its own.
    fn shell_wad() -> GameStack {
        let path = mercs2_quartermaster::sound::sibling_wad(&vz_wad(), "shell.wad").unwrap_or_else(|e| panic!("{e}"));
        GameStack::open(std::slice::from_ref(&path)).unwrap_or_else(|e| panic!("could not open {}: {e}", path.display()))
    }

    /// The linked scripts block of `shell.wad` in `blocks`, parsed.
    fn shell_scripts(blocks: &[PatchBlock]) -> mercs2_formats::scripts_block::ScriptsBlock {
        let path = mercs2_quartermaster::link::SHELL_SCRIPT_BLOCKS[0].1;
        let b = blocks.iter().find(|b| b.path_string == path).unwrap_or_else(|| panic!("no block {path}"));
        let dec = mercs2_formats::sges::decompress_sges(&b.compressed_data).expect("sges");
        mercs2_formats::scripts_block::ScriptsBlock::parse(&dec).expect("the shell scripts block parses")
    }

    /// The Lua chunk `name` of `block`.
    fn chunk(block: &mercs2_formats::scripts_block::ScriptsBlock, name: &str) -> Vec<u8> {
        block.extract_lua(block.find_script_by_name(name).unwrap_or_else(|| panic!("no script {name}"))).unwrap()
    }

    fn has(hay: &[u8], needle: &str) -> bool {
        hay.windows(needle.len()).any(|w| w == needle.as_bytes())
    }

    /// ★ `replace_sound_cue` on `ui_hud`, which `vz.wad` and `shell.wad` both carry and both levels
    /// load: the Shipment ships the forked soundbank and its override wavebank to the overlay and to
    /// the shell patch; only `ui_PDA_Open_01_st` changes; the game's own sounddb routes the cue to a
    /// group that plays the WAV; each level's loader loads the wavebank; and the shell patch carries
    /// `shell.wad`'s CSUM row and its scripts block with the front end's loader.
    #[test]
    fn replace_sound_cue_forks_a_vz_and_shell_bank() {
        let dir = scratch("rsc_ui_hud");
        let samples: Vec<i16> = (0..3000).map(|i| (i * 11) as i16).collect();
        let s = cue_override(&dir, "pda-sound", "ui_hud", None, "ui_PDA_Open_01_st", &samples);
        let mut game = stack_for(&[&s]);
        let out = dir.join("_build");
        let report = build::build(&s, Some(&mut game), None, Some(&out), Some(&corpus()), None).expect("builds");
        eprintln!("{}", report.log.join("\n"));

        let bank = m2("ui_hud");
        let wavebank = m2("qm_pda-sound_ui_hud");
        let retail_sb = Soundbank::parse(&table(&mut game, bank, TYPE_HASH_SOUNDBANK, TYPE_ID_SOUNDBANK)).unwrap();
        let cue_index = retail_sb.cues.iter().position(|c| c.guid == m2("ui_PDA_Open_01_st")).expect("the cue is in ui_hud");

        let overlay = report.placements.iter().find(|p| p.destination == Destination::Overlay).expect("an overlay");
        let shell = report.placements.iter().find(|p| p.destination == Destination::ShellPatch).expect("a shell patch");
        let ob = blocks_of(&out, overlay);
        let sb_tables = tables_of(block_at(&ob, bank));
        assert_eq!(sb_tables.len(), 1, "the soundbank alone: the game's sounddb still routes the cue");
        assert_eq!((sb_tables[0].0, sb_tables[0].1), (bank, TYPE_HASH_SOUNDBANK));
        let forked = Soundbank::parse(&sb_tables[0].2).unwrap();
        assert_only_cue_changed(&retail_sb, &forked, &[cue_index]);
        let shell_tables = tables_of(block_at(&blocks_of(&out, shell), bank));
        assert_eq!(shell_tables, sb_tables, "shell.wad's ui_hud is vz.wad's, so the fork is the same");

        let wb_tables = tables_of(block_at(&ob, wavebank));
        assert_eq!((wb_tables[0].0, wb_tables[0].1), (wavebank, TYPE_HASH_WAVEBANK));
        let shell_blocks = shell_patch_blocks(&out, &report);
        assert_eq!(tables_of(block_at(&shell_blocks, wavebank)), wb_tables, "the front end's copy of the wavebank");
        let scripts = shell_scripts(&shell_blocks);
        assert!(has(&chunk(&scripts, "qm_shell_modloader"), "qm_pda-sound_ui_hud"));
        assert!(has(&chunk(&scripts, "mrxsound"), "shell.open") && has(&chunk(&scripts, "mrxsound"), "shell.sound_exit"));
        assert!(has(&chunk(&scripts, "shellbootstrap"), "shell.boot") && has(&chunk(&scripts, "shellbootstrap"), "qm_shell_modloader"));
        let shell_path = mercs2_quartermaster::sound::sibling_wad(&vz_wad(), "shell.wad").unwrap();
        let shell_file = out.join(&report.placements.iter().find(|p| p.destination == Destination::ShellPatch).unwrap().name);
        assert_eq!(
            mercs2_formats::donor::base_csum(&shell_file).unwrap(),
            mercs2_formats::donor::base_csum(&shell_path).unwrap(),
            "the shell patch carries shell.wad's CSUM row"
        );

        let mut eng = AudioEngine::default();
        eng.set_sounddb(SoundDb::parse(&table(&mut game, bank, SOUNDDB_HASH, 13)).unwrap());
        eng.load_soundbank(&sb_tables[0].2).unwrap();
        eng.load_wavebank(&wb_tables[0].2).unwrap();
        let entry = *eng.sounddb.find_cue_by_name("ui_PDA_Open_01_st").expect("routes");
        assert_eq!(entry.cue_index as usize, cue_index);
        let resolved = eng.resolve_cue(&entry).expect("resolves");
        let w: Vec<_> = resolved.waves().collect();
        assert_eq!((w.len(), w[0].wavebank, w[0].index), (1, wavebank, 0));
        assert_eq!(eng.clip(wavebank, 0).unwrap().samples, samples);

        let log = report.log.join("\n");
        assert!(log.contains("linked qm_modloader"), "the gameplay loader is minted: {log}");
        assert!(log.contains("linked qm_shell_modloader"), "the front end's loader is minted: {log}");
    }

    /// ★ The front end plays the override: an engine holding `shell.wad`'s own `ui_hud` sounddb and the
    /// shell patch's soundbank and wavebank — what the main menu has loaded once `EnterShellState` and
    /// the front-end loader have run — resolves `ui_PDA_Open_01_st` to the WAV's samples.
    #[test]
    fn the_front_end_resolves_an_overridden_ui_hud_cue_to_the_wav() {
        let dir = scratch("rsc_front_end");
        let samples: Vec<i16> = (0..2400).map(|i| (i * 5 - 3000) as i16).collect();
        let s = cue_override(&dir, "menu-sound", "ui_hud", None, "ui_PDA_Open_01_st", &samples);
        let mut game = stack_for(&[&s]);
        let out = dir.join("_build");
        let report = build::build(&s, Some(&mut game), None, Some(&out), Some(&corpus()), None).expect("builds");
        let blocks = shell_patch_blocks(&out, &report);
        let bank = m2("ui_hud");
        let wavebank = m2("qm_menu-sound_ui_hud");
        let sb = tables_of(block_at(&blocks, bank));
        let wb = tables_of(block_at(&blocks, wavebank));
        let mut shell = shell_wad();
        let mut eng = AudioEngine::default();
        eng.set_sounddb(SoundDb::parse(&table(&mut shell, bank, SOUNDDB_HASH, TYPE_ID_SOUNDDB)).unwrap());
        eng.load_soundbank(&sb[0].2).unwrap();
        eng.load_wavebank(&wb[0].2).unwrap();
        let entry = *eng.sounddb.find_cue_by_name("ui_PDA_Open_01_st").expect("shell.wad's sounddb routes the cue");
        let resolved = eng.resolve_cue(&entry).expect("resolves");
        let w: Vec<_> = resolved.waves().collect();
        assert_eq!((w.len(), w[0].wavebank, w[0].index), (1, wavebank, 0));
        assert_eq!(eng.clip(wavebank, 0).unwrap().samples, samples);
    }

    /// ★ `replace_sound_bank` on `ui_shell`, which `vz.wad` and `shell.wad` both carry and only the
    /// front end loads: its soundbank, sounddb and wavebank ship in the shell patch alone, only the
    /// front end's loader is linked, and the overlay carries nothing.
    #[test]
    fn a_ui_shell_override_ships_to_the_front_end_only() {
        let dir = scratch("rsb_ui_shell");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/line.wav"), pcm16_wav(1, 22050, &[9; 300])).unwrap();
        let s = named_shipment(
            &dir,
            "shell-sound",
            &format!(
                "  - kind: replace_sound_bank\n    bank: ui_shell\n    category: ui\n    cues:\n{}",
                sound_cue_yaml("qm_shell_line", "src/line.wav", 0, 0)
            ),
        );
        assert!(GameStack::open(&[vz_wad()]).unwrap().has_asset(m2("ui_shell"), TYPE_ID_SOUNDBANK), "vz.wad carries ui_shell");
        let mut game = stack_for(&[&s]);
        let out = dir.join("_build");
        let report = build::build(&s, Some(&mut game), None, Some(&out), Some(&corpus()), None).expect("builds");
        eprintln!("{}", report.log.join("\n"));
        assert!(report.wad.is_none(), "nothing ships in the overlay");
        let blocks = shell_patch_blocks(&out, &report);
        tables_of(block_at(&blocks, m2("ui_shell")));
        tables_of(block_at(&blocks, m2("qm_shell-sound_ui_shell")));
        assert!(has(&chunk(&shell_scripts(&blocks), "qm_shell_modloader"), "qm_shell-sound_ui_shell"));
        let log = report.log.join("\n");
        assert!(!log.contains("linked qm_modloader"), "no gameplay loader: {log}");
    }

    /// ★ `add_sound` with `load_in: [front_end]`: the bank's block and the front end's loader ship in
    /// the shell patch, and nothing in the overlay.
    #[test]
    fn a_front_end_add_sound_ships_in_the_shell_patch() {
        let dir = scratch("add_sound_front_end");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.wav"), pcm16_wav(1, 22050, &[5; 64])).unwrap();
        let s = named_shipment(
            &dir,
            "menu-bank",
            &format!(
                "  - kind: add_sound\n    bank: qm_menu_bank\n    category: ui\n    load_in: [front_end]\n    cues:\n{}",
                sound_cue_yaml("qm_menu_click", "src/a.wav", 0, 0)
            ),
        );
        let mut game = stack_for(&[&s]);
        let out = dir.join("_build");
        let report = build::build(&s, Some(&mut game), None, Some(&out), Some(&corpus()), None).expect("builds");
        assert!(report.wad.is_none(), "nothing ships in the overlay");
        let blocks = shell_patch_blocks(&out, &report);
        let types: Vec<u32> = tables_of(block_at(&blocks, m2("qm_menu_bank"))).iter().map(|t| t.1).collect();
        assert_eq!(types, vec![TYPE_HASH_SOUNDBANK, SOUNDDB_HASH, TYPE_HASH_WAVEBANK]);
        let loader = chunk(&shell_scripts(&blocks), "qm_shell_modloader");
        assert!(has(&loader, "qm_menu_bank") && has(&loader, "LoadSoundBank"));
    }

    /// ★ Census of the carried soundbanks against the retail load sites: `shell.wad` carries exactly
    /// the three the front end loads (`sound::FRONT_END_SOUNDBANK_LOADS`); `vz.wad` carries 76, among
    /// them the 11 `LoadBanks` names (`sound::GAMEPLAY_SOUNDBANK_LOADS`) and `ui_shell`, and the other
    /// 64 have no literal Lua load site.
    #[test]
    fn the_carried_soundbanks_against_the_retail_load_sites() {
        use mercs2_quartermaster::sound::{FRONT_END_SOUNDBANK_LOADS, GAMEPLAY_SOUNDBANK_LOADS};
        let hashes = |names: &[&str]| -> BTreeSet<u32> { names.iter().map(|n| m2(n)).collect() };
        let shell: BTreeSet<u32> = shell_wad().asset_hashes(TYPE_ID_SOUNDBANK).into_iter().collect();
        assert_eq!(shell, hashes(FRONT_END_SOUNDBANK_LOADS));
        let vz: BTreeSet<u32> = GameStack::open(&[vz_wad()]).unwrap().asset_hashes(TYPE_ID_SOUNDBANK).into_iter().collect();
        let mut named = hashes(GAMEPLAY_SOUNDBANK_LOADS);
        named.insert(m2("ui_shell"));
        assert_eq!(vz.len(), 76);
        assert!(named.is_subset(&vz), "every named bank is in vz.wad");
        assert_eq!(vz.difference(&named).count(), 64);
    }

    /// The soundbanks `vz.wad` carries that no retail load site names: the banks the engine loads
    /// (`sound::BankLoader::Engine`).
    fn engine_banks(vz: &mut GameStack) -> BTreeSet<u32> {
        use mercs2_quartermaster::sound::{BankLoader, FRONT_END_SOUNDBANK_LOADS, GAMEPLAY_SOUNDBANK_LOADS};
        let lua: BTreeSet<u32> = FRONT_END_SOUNDBANK_LOADS.iter().chain(GAMEPLAY_SOUNDBANK_LOADS).map(|n| m2(n)).collect();
        let engine: BTreeSet<u32> = vz.asset_hashes(TYPE_ID_SOUNDBANK).into_iter().filter(|h| !lua.contains(h)).collect();
        assert_eq!(
            mercs2_quartermaster::sound::bank_loader("wpn_grapplegun", None, &mercs2_quartermaster::sound::RETAIL_LUA_LOAD_SITES),
            BankLoader::Engine
        );
        assert!(engine.contains(&m2("wpn_grapplegun")));
        engine
    }

    /// The `SoundEffect` component (`0xB40954F5`) of every world-entity container of `vz.wad`,
    /// decoded as `[u32 n][n entity keys][payload]` groups: the payloads, and the group and key
    /// counts. The layout MUST consume the data exactly.
    fn sound_effect_payloads(vz: &mut GameStack) -> (Vec<Vec<u32>>, usize, usize, usize) {
        use mercs2_formats::types::{TYPE_HASH_WORLD_ENTITY_DATA, TYPE_ID_WORLD_ENTITY_DATA};
        let (mut payloads, mut groups, mut keys, mut words_total) = (Vec::new(), 0, 0, 0);
        let mut components = 0;
        for h in vz.asset_hashes(TYPE_ID_WORLD_ENTITY_DATA) {
            let container = vz
                .container_for_asset(h, TYPE_HASH_WORLD_ENTITY_DATA, TYPE_ID_WORLD_ENTITY_DATA)
                .unwrap_or_else(|| panic!("world-entity container 0x{h:08X} does not read"));
            for g in mercs2_formats::schema::parse_comp_groups(&container) {
                if g.type_hash != Some(m2("SoundEffect")) {
                    continue;
                }
                components += 1;
                let schema = g.schema().expect("SoundEffect has a schema");
                assert_eq!(schema.payload_stride, 0x1C, "seven words");
                let bank = schema.fields.iter().find(|f| f.name_hash == 0x14A6_7FA6).expect("the bank field");
                assert_eq!(bank.byte_offset, 0x10, "the bank is payload word 4");
                let cue = schema.fields.iter().find(|f| f.name_hash == 0x2EB6_2242).expect("the cue field");
                assert_eq!(cue.byte_offset, 0, "the cue hash is payload word 0");
                let data = g.data.expect("SoundEffect data");
                let w: Vec<u32> = data.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
                assert_eq!(data.len() % 4, 0);
                let mut i = 0;
                while i < w.len() {
                    let n = w[i] as usize;
                    assert!(n > 0 && i + 1 + n + 7 <= w.len(), "a group of {n} keys at word {i} of {}", w.len());
                    payloads.push(w[i + 1 + n..i + 1 + n + 7].to_vec());
                    groups += 1;
                    keys += n;
                    i += 1 + n + 7;
                }
                assert_eq!(i, w.len(), "the groups consume the data exactly");
                words_total += w.len();
            }
        }
        assert_eq!(components, 1, "one world-entity container carries SoundEffect");
        (payloads, groups, keys, words_total)
    }

    /// ★ Census of the banks `SoundEffect` names: its data is 1,080 groups over 2,754 entity keys in
    /// 11,394 words, and payload word 4 names 63 of the 64 banks the engine loads — every one but
    /// `wpn_grapplegun` — and no bank retail Lua loads; three payloads' word 4 is no soundbank. Each of the 64 has one soundbank, sounddb and
    /// wavebank row, all three naming one block, and every one of their wavebanks embeds its waves.
    #[test]
    fn sound_effect_names_the_engine_loaded_banks() {
        let mut vz = GameStack::open(&[vz_wad()]).unwrap();
        let engine = engine_banks(&mut vz);
        assert_eq!(engine.len(), 64);
        let (payloads, groups, keys, words) = sound_effect_payloads(&mut vz);
        assert_eq!((groups, keys, words), (1080, 2754, 11394));
        let soundbanks: BTreeSet<u32> = vz.asset_hashes(TYPE_ID_SOUNDBANK).into_iter().collect();
        let named: BTreeSet<u32> = payloads.iter().map(|p| p[4]).filter(|b| soundbanks.contains(b)).collect();
        let others: BTreeSet<u32> = payloads.iter().map(|p| p[4]).filter(|b| *b != 0 && !soundbanks.contains(b)).collect();
        eprintln!("SoundEffect names {} soundbanks; {} other non-zero bank words", named.len(), others.len());
        // Three payloads carry a bank word no soundbank of vz.wad has: one is the hash of the cue name
        // `wpn_heavyatmissile_fire` (the AT Missile templates), the other two name nothing known.
        assert_eq!(others, BTreeSet::from([0x07ED_495F, m2("wpn_heavyatmissile_fire"), 0xF3B8_1041]));
        assert_eq!(named.len(), 63);
        assert!(named.is_subset(&engine), "no Lua-loaded bank is named: {:08X?}", named.difference(&engine).collect::<Vec<_>>());
        assert_eq!(engine.difference(&named).copied().collect::<Vec<_>>(), vec![m2("wpn_grapplegun")]);

        for bank in &engine {
            let refs: Vec<(u32, u32)> = [TYPE_ID_SOUNDBANK, TYPE_ID_SOUNDDB, TYPE_ID_WAVEBANK]
                .iter()
                .map(|t| {
                    let rows = vz.aset_rows(*bank, *t);
                    assert_eq!(rows.len(), 1, "0x{bank:08X} type {t}: one row");
                    (rows[0].0, rows[0].1)
                })
                .collect();
            assert!(refs.windows(2).all(|w| w[0] == w[1]), "0x{bank:08X}: the three rows name one block: {refs:08X?}");
            let wb = WavebankFile::parse(&table(&mut vz, *bank, TYPE_HASH_WAVEBANK, TYPE_ID_WAVEBANK)).unwrap();
            assert_eq!((wb.bank_hash, wb.stream_name.as_deref()), (*bank, None), "0x{bank:08X} embeds its waves");
        }
    }

    /// ★ Census of the waves the engine-loaded banks' wavebanks give to other banks, over every group
    /// of every soundbank in `vz.wad`, `shell.wad` and `English.wad`: `veh_largedieselold` and
    /// `veh_largedieselnew` play waves of `veh_largegasold`'s wavebank, and no other soundbank plays
    /// a wave of another bank's of the 64. So the retail waves of an engine-loaded bank stay at
    /// their indices when an override appends its own.
    #[test]
    fn no_other_soundbank_plays_an_engine_loaded_banks_waves() {
        let mut vz = GameStack::open(&[vz_wad()]).unwrap();
        let engine = engine_banks(&mut vz);
        let mut foreign: BTreeSet<(u32, u32)> = BTreeSet::new();
        for stack in [&mut vz, &mut shell_wad(), &mut english_wad()] {
            for h in stack.asset_hashes(TYPE_ID_SOUNDBANK) {
                let sb = Soundbank::parse(&table(stack, h, TYPE_HASH_SOUNDBANK, TYPE_ID_SOUNDBANK)).unwrap();
                for g in &sb.groups {
                    for w in g.waves() {
                        if engine.contains(&w.wavebank) && w.wavebank != sb.bank_hash {
                            foreign.insert((sb.bank_hash, w.wavebank));
                        }
                    }
                }
            }
        }
        eprintln!("groups of other soundbanks playing an engine-loaded bank's waves: {foreign:08X?}");
        let gas_old = m2("veh_largegasold");
        assert_eq!(foreign, BTreeSet::from([(m2("veh_largedieselold"), gas_old), (m2("veh_largedieselnew"), gas_old)]));
    }

    /// `sound::carried_banks` reads, beside a bank, each wavebank its groups play, another bank's
    /// included: `veh_largedieselold`'s groups play waves of `veh_largegasold`'s wavebank. A bank
    /// both levels carry comes back once per WAD; `sound::carried_wavebanks` finds a localized
    /// wavebank in its language's WAD; and a name no WAD carries is an error naming it.
    #[test]
    fn the_game_copies_of_a_bank_carry_every_wavebank_its_groups_play() {
        use mercs2_quartermaster::manifest::Language;
        use mercs2_quartermaster::sound::{carried_banks, carried_wavebanks, Carrier};
        let mut vz = GameStack::open(&[vz_wad()]).unwrap();
        let mut shell = None;
        let diesel = carried_banks(&mut vz, &mut shell, "veh_largedieselold", None).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(diesel.iter().map(|c| c.carrier).collect::<Vec<_>>(), vec![Carrier::Vz]);
        let played: BTreeSet<u32> = diesel[0].soundbank.groups.iter().flat_map(|g| g.waves().iter().map(|w| w.wavebank)).collect();
        assert!(played.contains(&m2("veh_largegasold")), "{played:08X?}");
        assert_eq!(diesel[0].wavebanks.keys().copied().collect::<BTreeSet<u32>>(), played);
        for (h, wb) in &diesel[0].wavebanks {
            assert_eq!(wb.bank_hash, *h);
        }

        let hud = carried_banks(&mut vz, &mut shell, "ui_hud", None).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(hud.iter().map(|c| c.carrier).collect::<Vec<_>>(), vec![Carrier::Vz, Carrier::Shell]);

        let mut english = english_wad();
        let vo = carried_wavebanks(&mut english, &mut None, "vo_stream", Some(Language::English)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(vo.len(), 1);
        assert_eq!((vo[0].0, vo[0].1.bank_hash, vo[0].1.stream_name.as_deref()), (Carrier::Language(Language::English), m2("vo_stream"), Some("vo_stream.pws")));

        let e = carried_banks(&mut vz, &mut shell, "no_such_bank", None).err().unwrap_or_default();
        assert!(e.contains("\"no_such_bank\""), "{e}");
    }

    /// The cues `db` routes that `eng` resolves, but `except`.
    fn resolving_cues(eng: &AudioEngine, db: &SoundDb, except: u32) -> Vec<mercs2_audio::CueEntry> {
        db.cues.iter().filter(|c| c.guid != except && eng.resolve_cue(c).is_ok()).copied().collect()
    }

    /// ★ `replace_sound_cue` on `wpn_shotgun`, a bank the engine loads: the overlay carries one block
    /// under `m2("wpn_shotgun")` with its soundbank, sounddb and wavebank; every retail wave is at its
    /// own index, the WAV's appended; no loader is linked and no override wavebank ships. An engine
    /// holding every table of `vz.wad` with the shipped three in place of the game's resolves the
    /// cue to the WAV and every other cue of the bank as the game's tables do, and M0218 does not
    /// fire.
    #[test]
    fn replace_sound_cue_on_an_engine_loaded_bank_ships_the_retail_named_tables() {
        let dir = scratch("rsc_wpn_shotgun");
        let samples: Vec<i16> = (0..1800).map(|i| (i * 13 - 9000) as i16).collect();
        let cue = "wpn_shotgun_fire";
        let s = cue_override(&dir, "shotgun-sound", "wpn_shotgun", None, cue, &samples);
        let mut game = stack_for(&[&s]);
        assert!(!lint::game_checks(&s.manifest, &mut game).iter().any(|d| d.rule.code == "M0218"));
        let out = dir.join("_build");
        let report = build::build(&s, Some(&mut game), None, Some(&out), Some(&corpus()), None).expect("builds");
        eprintln!("{}", report.log.join("\n"));

        let bank = m2("wpn_shotgun");
        let retail_sb_body = table(&mut game, bank, TYPE_HASH_SOUNDBANK, TYPE_ID_SOUNDBANK);
        let retail_db_body = table(&mut game, bank, SOUNDDB_HASH, TYPE_ID_SOUNDDB);
        let retail_wb_body = table(&mut game, bank, TYPE_HASH_WAVEBANK, TYPE_ID_WAVEBANK);
        let retail_sb = Soundbank::parse(&retail_sb_body).unwrap();
        let retail_wb = WavebankFile::parse(&retail_wb_body).unwrap();
        let cue_index = retail_sb.cues.iter().position(|c| c.guid == m2(cue)).expect("the cue is in wpn_shotgun");

        assert!(!report.placements.iter().any(|p| p.destination == Destination::ShellPatch), "no shell patch");
        let overlay = report.placements.iter().find(|p| p.destination == Destination::Overlay).expect("an overlay");
        let ob = blocks_of(&out, overlay);
        let tables = tables_of(block_at(&ob, bank));
        let types: Vec<(u32, u32)> = tables.iter().map(|t| (t.0, t.1)).collect();
        assert_eq!(types, vec![(bank, TYPE_HASH_SOUNDBANK), (bank, SOUNDDB_HASH), (bank, TYPE_HASH_WAVEBANK)]);
        assert!(!ob.iter().any(|b| b.path_string == format!("blocks\\VZ\\mod_{:08x}.block", m2("qm_shotgun-sound_wpn_shotgun"))));
        let forked = Soundbank::parse(&tables[0].2).unwrap();
        assert_only_cue_changed(&retail_sb, &forked, &[cue_index]);
        assert_eq!(tables[1].2, retail_db_body, "the game's sounddb");
        let wb = WavebankFile::parse(&tables[2].2).unwrap();
        assert_eq!(wb.bank_hash, bank);
        assert_eq!(wb.records.len(), retail_wb.records.len() + 1);
        assert_eq!(&wb.records[..retail_wb.records.len()], &retail_wb.records[..], "every retail wave at its own index");
        let log = report.log.join("\n");
        assert!(!log.contains("linked qm_modloader"), "no loader: {log}");

        // Every table of vz.wad, and the same with wpn_shotgun's three replaced by the shipped ones.
        let all = audio_tables(&mut GameStack::open(&[vz_wad()]).unwrap());
        let mut with_override: Vec<(u32, u32, Vec<u8>)> = all.iter().filter(|t| t.0 != bank).cloned().collect();
        with_override.extend(tables.iter().cloned());
        let retail = engine_of(&all);
        let shipped = engine_of(&with_override);

        let entry = *shipped.sounddb.find_cue_by_name(cue).expect("routes");
        assert_eq!(entry.cue_index as usize, cue_index);
        let resolved = shipped.resolve_cue(&entry).expect("resolves");
        let w: Vec<_> = resolved.waves().collect();
        assert_eq!((w.len(), w[0].wavebank, w[0].index as usize), (1, bank, retail_wb.records.len()));
        assert_eq!(shipped.clip(bank, w[0].index).unwrap().samples, samples);

        let untouched: Vec<_> = resolving_cues(&retail, &retail.sounddb, m2(cue)).into_iter().filter(|c| c.bank_hash == bank).collect();
        assert!(!untouched.is_empty(), "wpn_shotgun has another cue that resolves");
        for c in &untouched {
            let a = shipped.resolve_cue(c).unwrap_or_else(|e| panic!("cue 0x{:08X}: {e:?}", c.guid));
            assert_eq!(a, retail.resolve_cue(c).unwrap(), "cue 0x{:08X} resolves as retail", c.guid);
            for w in a.waves() {
                assert_eq!(shipped.clip(w.wavebank, w.index).unwrap(), retail.clip(w.wavebank, w.index).unwrap());
            }
        }
    }

    /// ★ Two Shipments overriding different cues of `wpn_smg`, a bank the engine loads: `qm link`
    /// merges them into one link-owned block at the path the plan promises, with the game's
    /// sounddb, the retail waves at their own indices and each Shipment's wave after them in load
    /// order, each cue playing its own; and each Shipment's own build ships its copy at that path.
    #[test]
    fn the_link_merges_engine_loaded_bank_overrides_in_load_order() {
        let root = scratch("rsc_link_wpn_smg");
        let mut game = GameStack::open(&[vz_wad()]).unwrap();
        let bank = m2("wpn_smg");
        let retail_sb = Soundbank::parse(&table(&mut game, bank, TYPE_HASH_SOUNDBANK, TYPE_ID_SOUNDBANK)).unwrap();
        let retail_db = table(&mut game, bank, SOUNDDB_HASH, TYPE_ID_SOUNDDB);
        let retail_wb = WavebankFile::parse(&table(&mut game, bank, TYPE_HASH_WAVEBANK, TYPE_ID_WAVEBANK)).unwrap();
        let (a_cue, b_cue) = ("wpn_smg_reload", "wpn_smg_fire");
        let index_of = |name: &str| retail_sb.cues.iter().position(|c| c.guid == m2(name)).unwrap_or_else(|| panic!("{name}"));

        let a = cue_override(&root.join("a"), "zz-smg-reload", "wpn_smg", None, a_cue, &[11; 90]);
        let b = cue_override(&root.join("b"), "aa-smg-fire", "wpn_smg", None, b_cue, &[22; 70]);
        let path = format!("blocks\\VZ\\mod_{bank:08x}.block");
        for s in [&a, &b] {
            let out = root.join(format!("build_{}", s.manifest.shipment.name));
            let report = build::build(s, Some(&mut game), None, Some(&out), Some(&corpus()), None).expect("builds");
            let overlay = report.placements.iter().find(|p| p.destination == Destination::Overlay).expect("an overlay");
            assert!(blocks_of(&out, overlay).iter().any(|b| b.path_string == path), "the Shipment's own copy");
        }
        let ids: Vec<String> = vec!["arg:1".into(), "arg:2".into()];
        let inputs = vec![PlanInput { id: &ids[0], shipment: &a }, PlanInput { id: &ids[1], shipment: &b }];
        let out = root.join("link");
        let report = build::link_installed(&inputs, &mut game, &corpus(), &out, None).expect("links");
        eprintln!("{}", report.log.join("\n"));
        assert!(report.plan.link_block_paths.contains(&path), "the plan promises the merged bank");
        // The shell patch carries the front end's hooks (W-a), and no copy of a bank shell.wad lacks.
        let shell = report.placements.iter().find(|p| p.destination == Destination::ShellPatch).expect("the shell patch");
        assert!(!blocks_of(&out, shell).iter().any(|b| b.path_string == path), "the merged bank is vz.wad's only");
        let overlay = report.placements.iter().find(|p| p.destination == Destination::Overlay).expect("link overlay");
        let tables = tables_of(block_at(&blocks_of(&out, overlay), bank));
        let types: Vec<(u32, u32)> = tables.iter().map(|t| (t.0, t.1)).collect();
        assert_eq!(types, vec![(bank, TYPE_HASH_SOUNDBANK), (bank, SOUNDDB_HASH), (bank, TYPE_HASH_WAVEBANK)]);
        assert_eq!(tables[1].2, retail_db);
        let merged = Soundbank::parse(&tables[0].2).unwrap();
        let mut changed = [index_of(a_cue), index_of(b_cue)];
        changed.sort();
        assert_only_cue_changed(&retail_sb, &merged, &changed);
        let wb = WavebankFile::parse(&tables[2].2).unwrap();
        let n = retail_wb.records.len();
        assert_eq!(&wb.records[..n], &retail_wb.records[..]);
        assert_eq!(wb.records.len(), n + 2);
        let wave_of = |index: usize| {
            let CueBody::SingleTrack { group_index, .. } = merged.cues[index].body else { panic!("single-track") };
            let GroupForm::Single { wave, .. } = &merged.groups[group_index as usize].form else { panic!("single-wave") };
            (wave.wavebank, wave.index as usize)
        };
        assert_eq!(wave_of(index_of(a_cue)), (bank, n), "the first Shipment in load order");
        assert_eq!(wave_of(index_of(b_cue)), (bank, n + 1), "then the second");
        let mut eng = AudioEngine::default();
        eng.load_wavebank(&tables[2].2).unwrap();
        assert_eq!(eng.clip(bank, n as u32).unwrap().samples, vec![11; 90]);
        assert_eq!(eng.clip(bank, (n + 1) as u32).unwrap().samples, vec![22; 70]);
    }

    /// ★ `replace_sound_bank` on `wpn_grapplegun`, a bank the engine loads: one block under its retail
    /// name with the replacement's soundbank and sounddb and the retail wavebank with the
    /// replacement's waves appended; each declared cue routes to its WAV.
    #[test]
    fn replace_sound_bank_on_an_engine_loaded_bank_keeps_the_retail_waves() {
        let dir = scratch("rsb_wpn_grapplegun");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let lines = [("qm_grapple_fire", 700i16), ("qm_grapple_reel", -900)];
        let mut cues = String::new();
        for (i, (name, v)) in lines.iter().enumerate() {
            std::fs::write(dir.join(format!("src/{name}.wav")), pcm16_wav(1, 22050, &[*v; 300])).unwrap();
            cues.push_str(&sound_cue_yaml(name, &format!("src/{name}.wav"), i as u32, i as u32));
        }
        let s = named_shipment(
            &dir,
            "grapple-sounds",
            &format!("  - kind: replace_sound_bank\n    bank: wpn_grapplegun\n    category: ui\n    cues:\n{cues}"),
        );
        let mut game = stack_for(&[&s]);
        assert!(!lint::game_checks(&s.manifest, &mut game).iter().any(|d| d.rule.code == "M0218"));
        let out = dir.join("_build");
        let report = build::build(&s, Some(&mut game), None, Some(&out), Some(&corpus()), None).expect("builds");
        eprintln!("{}", report.log.join("\n"));
        let bank = m2("wpn_grapplegun");
        let retail_wb = WavebankFile::parse(&table(&mut game, bank, TYPE_HASH_WAVEBANK, TYPE_ID_WAVEBANK)).unwrap();
        let overlay = report.placements.iter().find(|p| p.destination == Destination::Overlay).expect("an overlay");
        let tables = tables_of(block_at(&blocks_of(&out, overlay), bank));
        let types: Vec<(u32, u32)> = tables.iter().map(|t| (t.0, t.1)).collect();
        assert_eq!(types, vec![(bank, TYPE_HASH_SOUNDBANK), (bank, SOUNDDB_HASH), (bank, TYPE_HASH_WAVEBANK)]);
        let wb = WavebankFile::parse(&tables[2].2).unwrap();
        let n = retail_wb.records.len();
        assert_eq!(&wb.records[..n], &retail_wb.records[..], "every retail wave at its own index");
        assert_eq!(wb.records.len(), n + lines.len());
        assert!(!report.log.join("\n").contains("linked qm_modloader"));

        let mut eng = AudioEngine::default();
        eng.set_sounddb(SoundDb::parse(&tables[1].2).unwrap());
        eng.load_soundbank(&tables[0].2).unwrap();
        eng.load_wavebank(&tables[2].2).unwrap();
        for (i, (name, v)) in lines.iter().enumerate() {
            let e = *eng.sounddb.find_cue_by_name(name).expect("routes");
            let resolved = eng.resolve_cue(&e).expect("resolves");
            let w = resolved.waves().next().expect("a wave");
            assert_eq!((w.wavebank, w.index as usize), (bank, n + i));
            assert_eq!(eng.clip(w.wavebank, w.index).unwrap().samples, vec![*v; 300], "{name}");
        }
    }

    /// ★ Census: the front end's PDA cues. `ui_PDA_Accept`, `ui_PDA_Cancel` and `ui_PDA_Scroll` are each
    /// routed by exactly one of `shell.wad`'s sounddbs, and that bank is `ui_hud`.
    #[test]
    fn the_front_end_routes_the_pda_cues_through_ui_hud() {
        let mut shell = shell_wad();
        let banks: Vec<(u32, SoundDb)> = shell
            .asset_hashes(TYPE_ID_SOUNDDB)
            .into_iter()
            .map(|h| (h, SoundDb::parse(&table(&mut shell, h, SOUNDDB_HASH, TYPE_ID_SOUNDDB)).unwrap()))
            .collect();
        for cue in ["ui_PDA_Accept", "ui_PDA_Cancel", "ui_PDA_Scroll"] {
            let routes: Vec<u32> = banks.iter().filter(|(_, db)| db.find_cue_by_name(cue).is_some()).map(|(h, _)| *h).collect();
            eprintln!("{cue}: {:?}", routes.iter().map(|h| format!("0x{h:08X}")).collect::<Vec<_>>());
            assert_eq!(routes, vec![m2("ui_hud")], "{cue}");
        }
    }

    /// ★ `replace_sound_bank` on `vo_mattias` in English: the bank's soundbank and sounddb ship under
    /// `m2("vo_mattias.english")` in the English patch, its waves in an override wavebank in the overlay,
    /// and every declared cue routes to its WAV.
    #[test]
    fn replace_sound_bank_on_a_voice_over_bank_ships_to_its_language() {
        let dir = scratch("rsb_vo_mattias");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let lines = [("qm_mattias_line_a", 500i16), ("qm_mattias_line_b", -700)];
        let mut cues = String::new();
        for (i, (name, v)) in lines.iter().enumerate() {
            std::fs::write(dir.join(format!("src/{name}.wav")), pcm16_wav(1, 22050, &[*v; 400])).unwrap();
            cues.push_str(&sound_cue_yaml(name, &format!("src/{name}.wav"), i as u32, i as u32));
        }
        let s = named_shipment(
            &dir,
            "mattias-lines",
            &format!("  - kind: replace_sound_bank\n    bank: vo_mattias\n    language: english\n    category: vo\n    cues:\n{cues}"),
        );
        let mut game = stack_for(&[&s]);
        let out = dir.join("_build");
        let report = build::build(&s, Some(&mut game), None, Some(&out), Some(&corpus()), None).expect("builds");
        eprintln!("{}", report.log.join("\n"));

        let entry = m2("vo_mattias.english");
        assert!(game.has_asset(entry, TYPE_ID_SOUNDBANK), "English.wad carries vo_mattias.english");
        let english = report
            .placements
            .iter()
            .find(|p| matches!(&p.destination, Destination::LanguagePatch { language, .. } if language == "english"))
            .expect("an English patch");
        assert!(!report.placements.iter().any(|p| p.destination == Destination::ShellPatch));
        let tables = tables_of(block_at(&blocks_of(&out, english), entry));
        let types: Vec<(u32, u32)> = tables.iter().map(|t| (t.0, t.1)).collect();
        assert_eq!(types, vec![(entry, TYPE_HASH_SOUNDBANK), (entry, SOUNDDB_HASH)]);
        let sb = Soundbank::parse(&tables[0].2).unwrap();
        assert_eq!(sb.bank_hash, m2("vo_mattias"), "the tables carry the bank hash, not the entry's");

        let wavebank = m2("qm_mattias-lines_vo_mattias.english");
        let overlay = report.placements.iter().find(|p| p.destination == Destination::Overlay).expect("an overlay");
        let wb = &tables_of(block_at(&blocks_of(&out, overlay), wavebank))[0].2;
        let mut eng = AudioEngine::default();
        eng.set_sounddb(SoundDb::parse(&tables[1].2).unwrap());
        eng.load_soundbank(&tables[0].2).unwrap();
        eng.load_wavebank(wb).unwrap();
        for (name, v) in lines {
            let e = *eng.sounddb.find_cue_by_name(name).expect("routes");
            let r = eng.resolve_cue(&e).expect("resolves");
            let w = r.waves().next().expect("a wave");
            assert_eq!(w.wavebank, wavebank);
            assert_eq!(eng.clip(w.wavebank, w.index).unwrap().samples, vec![v; 400], "{name}");
        }
    }

    /// A cue name of `vo_mattias` in English, taken from the captioned inventory's contexts: the first
    /// one whose hash is a cue of the bank.
    fn a_mattias_cue(sb: &Soundbank) -> String {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../workshop_data/audio_manifest.json");
        let doc: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest).unwrap_or_else(|e| panic!("{}: {e}", manifest.display())))
                .expect("the inventory parses");
        let guids: std::collections::BTreeSet<u32> = sb.cues.iter().map(|c| c.guid).collect();
        doc["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .filter(|e| e["bank"] == "vo_mattias")
            .filter_map(|e| e["context"].as_str())
            .find(|c| !c.is_empty() && guids.contains(&m2(c)))
            .unwrap_or_else(|| panic!("no vo_mattias context in {} names a cue of the bank", manifest.display()))
            .to_string()
    }

    /// ★ `replace_sound_cue` on `vo_mattias` in English: the forked soundbank ships in the English patch
    /// and only the named cue changes.
    #[test]
    fn replace_sound_cue_on_a_voice_over_bank() {
        let entry = m2("vo_mattias.english");
        let probe = named_shipment(
            &scratch("rsc_vo_probe"),
            "probe",
            "  - kind: replace_sound_cue\n    bank: vo_mattias\n    language: english\n    category: vo\n    cue:\n      name: x\n      wave: src/x.wav\n      group_gain_db: 0\n      cue_gain_db: 0\n      pitch_semitones: 0\n      positional: false\n      min_distance: 1\n      max_distance: 2\n      distance_exponent: 1\n      doppler_scale: 1\n      start_limit: 0\n      sound_id: 0\n      priority: 1\n      group_20: 1\n      cue_16: 0\n      clip_hash: 0\n",
        );
        let mut game = stack_for(&[&probe]);
        let retail = Soundbank::parse(&table(&mut game, entry, TYPE_HASH_SOUNDBANK, TYPE_ID_SOUNDBANK)).unwrap();
        let cue = a_mattias_cue(&retail);
        let cue_index = retail.cues.iter().position(|c| c.guid == m2(&cue)).unwrap();

        let dir = scratch("rsc_vo");
        let s = cue_override(&dir, "mattias-cue", "vo_mattias", Some("english"), &cue, &[3; 800]);
        let out = dir.join("_build");
        let report = build::build(&s, Some(&mut game), None, Some(&out), Some(&corpus()), None).expect("builds");
        let english = report
            .placements
            .iter()
            .find(|p| matches!(&p.destination, Destination::LanguagePatch { language, .. } if language == "english"))
            .expect("an English patch");
        let tables = tables_of(block_at(&blocks_of(&out, english), entry));
        assert_eq!(tables.len(), 1, "the soundbank alone");
        let forked = Soundbank::parse(&tables[0].2).unwrap();
        assert_only_cue_changed(&retail, &forked, &[cue_index]);
        let CueBody::SingleTrack { soundbank, group_index, .. } = forked.cues[cue_index].body else {
            panic!("the rewritten cue is single-track")
        };
        assert_eq!((soundbank, group_index as usize), (m2("vo_mattias"), retail.groups.len()));
        let GroupForm::Single { wave, .. } = &forked.groups[group_index as usize].form else { panic!("single-wave") };
        assert_eq!(wave.wavebank, m2("qm_mattias-cue_vo_mattias.english"));
    }

    /// ★ The same override written by hash — the bank as its entry's hash, the cue as its guid — forks
    /// the same cue into the English patch, its wave in an override wavebank named for the entry as
    /// written. A hashed cue the bank does not have, and a hashed localized bank with no language,
    /// are the game check's errors (M0218).
    #[test]
    fn replace_sound_cue_on_a_voice_over_bank_by_hash() {
        let entry = m2("vo_mattias.english");
        let bank = format!("\"0x{entry:08X}\"");
        let dir = scratch("rsc_vo_hash");
        let probe = cue_override(&dir.join("probe"), "probe", &bank, Some("english"), "\"0x00000001\"", &[1; 8]);
        let mut game = stack_for(&[&probe]);
        let problems = mercs2_quartermaster::sound::override_target_problems(&probe.manifest, &mut game);
        assert!(problems.iter().any(|(_, m)| m.contains("has no cue")), "{problems:?}");
        let no_language = cue_override(&dir.join("nolang"), "nolang", &bank, None, "\"0x00000001\"", &[1; 8]);
        let problems = mercs2_quartermaster::sound::override_target_problems(&no_language.manifest, &mut game);
        assert!(problems.iter().any(|(_, m)| m.contains("no game WAD carries")), "{problems:?}");

        let retail = Soundbank::parse(&table(&mut game, entry, TYPE_HASH_SOUNDBANK, TYPE_ID_SOUNDBANK)).unwrap();
        let cue = a_mattias_cue(&retail);
        let cue_index = retail.cues.iter().position(|c| c.guid == m2(&cue)).unwrap();
        let s = cue_override(&dir.join("s"), "mattias-hash", &bank, Some("english"), &format!("\"0x{:08X}\"", m2(&cue)), &[3; 800]);
        assert!(mercs2_quartermaster::sound::override_target_problems(&s.manifest, &mut game).is_empty());
        let out = dir.join("_build");
        let report = build::build(&s, Some(&mut game), None, Some(&out), Some(&corpus()), None).expect("builds");
        let english = report
            .placements
            .iter()
            .find(|p| matches!(&p.destination, Destination::LanguagePatch { language, .. } if language == "english"))
            .expect("an English patch");
        let forked = Soundbank::parse(&tables_of(block_at(&blocks_of(&out, english), entry))[0].2).unwrap();
        assert_only_cue_changed(&retail, &forked, &[cue_index]);
        let CueBody::SingleTrack { soundbank, group_index, .. } = forked.cues[cue_index].body else {
            panic!("the rewritten cue is single-track")
        };
        assert_eq!(soundbank, m2("vo_mattias"), "the fork keeps the game soundbank's own bank hash");
        let GroupForm::Single { wave, .. } = &forked.groups[group_index as usize].form else { panic!("single-wave") };
        assert_eq!(wave.wavebank, m2(&format!("qm_mattias-hash_0x{entry:08X}")));
    }

    /// ★ `replace_sound_wave` on a `vo_stream` line that one of `vo_Fiona`'s variant groups picks among:
    /// every English soundbank that plays the line is forked into the English patch with each
    /// reference to the record moved to the Shipment's override wavebank (its weight kept, the
    /// group's other variants untouched, every group that does not play it byte-identical), and each
    /// cue that reaches a moved group is remeasured. The override wavebank ships to gameplay with the
    /// record's clip hash, its loader registered; the link merges the same banks the load plan
    /// promises. A line the wavebank lacks is the game check's error.
    #[test]
    fn replace_sound_wave_moves_a_line_in_every_group_that_plays_it() {
        let dir = scratch("rsw_vo");
        let line_yaml = |line: &str| {
            format!("  - kind: replace_sound_wave\n    wavebank: vo_stream\n    language: english\n    line: \"{line}\"\n    wave: src/new.wav\n")
        };
        let shipment = |name: &str, line: &str| {
            let d = dir.join(name);
            std::fs::create_dir_all(d.join("src")).unwrap();
            std::fs::write(d.join("src/new.wav"), pcm16_wav(1, 22050, &vec![5; 22050 * 3])).unwrap();
            named_shipment(&d, name, &line_yaml(line))
        };
        let probe = shipment("probe", "0x00000001");
        let mut game = stack_for(&[&probe]);
        let problems = mercs2_quartermaster::sound::override_target_problems(&probe.manifest, &mut game);
        assert!(problems.iter().any(|(_, m)| m.contains("has no line")), "{problems:?}");

        let vo = WavebankFile::parse(&table(&mut game, m2("vo_stream.english"), TYPE_HASH_WAVEBANK, TYPE_ID_WAVEBANK)).unwrap();
        let fiona_entry = m2("vo_fiona.english");
        let fiona = Soundbank::parse(&table(&mut game, fiona_entry, TYPE_HASH_SOUNDBANK, TYPE_ID_SOUNDBANK)).unwrap();
        let unique = |i: u32| vo.records.iter().filter(|r| r.clip_hash == vo.records[i as usize].clip_hash).count() == 1;
        let (variants, wave) = fiona
            .groups
            .iter()
            .enumerate()
            .find_map(|(g, grp)| {
                let ws = grp.waves();
                (ws.len() > 1 && ws.iter().all(|w| w.wavebank == vo.bank_hash) && unique(ws[1].index)).then(|| (g, ws[1]))
            })
            .expect("a vo_Fiona group picking among vo_stream variants");
        let clip = vo.records[wave.index as usize].clip_hash;
        let line = format!("0x{clip:08X}");

        let s = shipment("fiona-line", &line);
        assert!(mercs2_quartermaster::sound::override_target_problems(&s.manifest, &mut game).is_empty());
        let mut shell = None;
        let targets = mercs2_quartermaster::sound::line_targets(&mut game, &mut shell, "vo_stream", Some(mercs2_quartermaster::manifest::Language::English), &line).unwrap();
        assert!(targets.entries.contains(&fiona_entry));
        assert_eq!(targets.from, (vo.bank_hash, wave.index));

        let out = dir.join("_build");
        let report = build::build(&s, Some(&mut game), None, Some(&out), Some(&corpus()), None).expect("builds");
        let english = report
            .placements
            .iter()
            .find(|p| matches!(&p.destination, Destination::LanguagePatch { language, .. } if language == "english"))
            .expect("an English patch");
        let english_blocks = blocks_of(&out, english);
        for entry in &targets.entries {
            block_at(&english_blocks, *entry);
        }
        let mine = m2(&format!("qm_fiona-line_0x{fiona_entry:08X}"));
        let forked = Soundbank::parse(&tables_of(block_at(&english_blocks, fiona_entry))[0].2).unwrap();
        assert_eq!(forked.bank_hash, fiona.bank_hash);
        assert_eq!(forked.groups.len(), fiona.groups.len(), "no group is added: the references move");
        for (g, (a, b)) in fiona.groups.iter().zip(&forked.groups).enumerate() {
            let plays = a.waves().iter().any(|w| (w.wavebank, w.index) == targets.from);
            if !plays {
                assert_eq!(a, b, "group {g} does not play the line and stays as it is");
                continue;
            }
            for (wa, wb) in a.waves().iter().zip(b.waves()) {
                if (wa.wavebank, wa.index) == targets.from {
                    assert_eq!((wb.wavebank, wb.index, wb.weight), (mine, 0, wa.weight), "group {g}");
                } else {
                    assert_eq!(wa, wb, "group {g}'s other variants stay");
                }
            }
        }
        assert!(forked.groups[variants].waves().len() > 1);
        // The cues of the variant group: the longest wave they can pick, the new 3 s line among them.
        let len = |w: &mercs2_audio::soundbank::WaveRef| {
            if (w.wavebank, w.index) == (mine, 0) {
                3.0
            } else {
                mercs2_audio::duration::wave_length_s(&vo.records[w.index as usize]).unwrap()
            }
        };
        let mut measured = 0;
        for (i, cue) in forked.cues.iter().enumerate() {
            let CueBody::SingleTrack { group_index, .. } = cue.body else { continue };
            if usize::from(group_index) != variants {
                continue;
            }
            let GroupForm::Multi(m) = &forked.groups[variants].form else { panic!("a multi-wave group") };
            let want = if m.byte_2c != 0 { -1.0 } else { forked.groups[variants].waves().iter().map(len).fold(0.0, f64::max) as f32 };
            assert_eq!(cue.length_s, want, "cue {i} is remeasured");
            measured += 1;
        }
        assert!(measured > 0, "a cue plays the variant group");

        let overlay = report.placements.iter().find(|p| p.destination == Destination::Overlay).expect("an overlay");
        let wb = WavebankFile::parse(&tables_of(block_at(&blocks_of(&out, overlay), mine))[0].2).unwrap();
        assert_eq!(wb.records.len(), 1);
        assert_eq!(wb.records[0].clip_hash, clip, "the new record keeps the line's clip hash");

        let ids: Vec<String> = vec!["arg:1".into()];
        let inputs = vec![PlanInput { id: &ids[0], shipment: &s }];
        let link_out = dir.join("_link");
        let linked = build::link_installed(&inputs, &mut game, &corpus(), &link_out, None).expect("links");
        for entry in &targets.entries {
            let path = mercs2_quartermaster::sound::block_path(*entry);
            assert!(linked.plan.link_block_paths.contains(&path), "the plan promises {path}");
        }
    }

    /// ★ Two Shipments overriding different cues of one bank: `qm link` merges both into one soundbank
    /// per carrier at the path the plan promises, each cue playing its own Shipment's wavebank; and the
    /// same cue in both is a conflict the plan refuses.
    #[test]
    fn the_link_merges_cue_overrides_of_one_bank() {
        let root = scratch("rsc_link");
        let mut game = GameStack::open(&[vz_wad()]).unwrap();
        let retail = Soundbank::parse(&table(&mut game, m2("ui_hud"), TYPE_HASH_SOUNDBANK, TYPE_ID_SOUNDBANK)).unwrap();
        let a_cue = "ui_PDA_Open_01_st";
        let a_index = retail.cues.iter().position(|c| c.guid == m2(a_cue)).unwrap();
        // A second cue of ui_hud, by a name retail Lua cues (`Sound.CueSound("ui_PDA_Close_01_st")`).
        let names = ["ui_PDA_Close_01_st", "ui_PDA_Accept", "ui_PDA_Cancel", "ui_PDA_Scroll"];
        let b_cue = names
            .iter()
            .find(|n| retail.cues.iter().any(|c| c.guid == m2(n)))
            .unwrap_or_else(|| panic!("none of {names:?} is a cue of ui_hud"));
        let b_index = retail.cues.iter().position(|c| c.guid == m2(b_cue)).unwrap();

        let a = cue_override(&root.join("a"), "pda-open", "ui_hud", None, a_cue, &[1; 100]);
        let b = cue_override(&root.join("b"), "pda-other", "ui_hud", None, b_cue, &[2; 100]);
        let ids: Vec<String> = vec!["arg:1".into(), "arg:2".into()];
        let inputs = vec![PlanInput { id: &ids[0], shipment: &a }, PlanInput { id: &ids[1], shipment: &b }];
        let out = root.join("link");
        let report = build::link_installed(&inputs, &mut game, &corpus(), &out, None).expect("links");
        eprintln!("{}", report.log.join("\n"));
        let path = format!("blocks\\VZ\\mod_{:08x}.block", m2("ui_hud"));
        assert!(report.plan.link_block_paths.contains(&path), "the plan promises the merged bank");
        let overlay = report.placements.iter().find(|p| p.destination == Destination::Overlay).expect("link overlay");
        let shell_patch = report.placements.iter().find(|p| p.destination == Destination::ShellPatch).expect("and its shell patch");
        // The link's shell patch: the merged bank and the front end's scripts block, whose loader loads
        // both Shipments' wavebanks in load order; stamped with shell.wad's CSUM row.
        let shell_blocks = blocks_of(&out, shell_patch);
        block_at(&shell_blocks, m2("ui_hud"));
        let loader = chunk(&shell_scripts(&shell_blocks), "qm_shell_modloader");
        let at = |needle: &str| loader.windows(needle.len()).position(|w| w == needle.as_bytes()).unwrap_or_else(|| panic!("{needle}"));
        assert!(at("qm_pda-open_ui_hud") < at("qm_pda-other_ui_hud"), "load order");
        assert!(report.plan.link_block_paths.contains(&mercs2_quartermaster::link::SHELL_SCRIPT_BLOCKS[0].1.to_string()));
        let shell_path = mercs2_quartermaster::sound::sibling_wad(&vz_wad(), "shell.wad").unwrap();
        assert_eq!(
            mercs2_formats::donor::base_csum(out.join(&shell_patch.name)).unwrap(),
            mercs2_formats::donor::base_csum(&shell_path).unwrap()
        );
        let merged = Soundbank::parse(&tables_of(block_at(&blocks_of(&out, overlay), m2("ui_hud")))[0].2).unwrap();
        let mut changed = [a_index, b_index];
        changed.sort();
        assert_only_cue_changed(&retail, &merged, &changed);
        for (index, shipment) in [(a_index, "pda-open"), (b_index, "pda-other")] {
            let CueBody::SingleTrack { group_index, .. } = merged.cues[index].body else { panic!("single-track") };
            let GroupForm::Single { wave, .. } = &merged.groups[group_index as usize].form else { panic!("single-wave") };
            assert_eq!(wave.wavebank, m2(&format!("qm_{shipment}_ui_hud")));
        }

        let c = cue_override(&root.join("c"), "pda-open-too", "ui_hud", None, a_cue, &[3; 100]);
        let inputs = vec![PlanInput { id: &ids[0], shipment: &a }, PlanInput { id: &ids[1], shipment: &c }];
        match build::link_installed(&inputs, &mut game, &corpus(), &root.join("conflict"), None) {
            Err(build::BuildError::Plan(plan)) => assert!(!plan.ok),
            other => panic!("one cue replaced twice must refuse the link, got {other:?}"),
        }
    }

    /// M0218 and M0220 against the game: an override of a bank or a cue the game does not have, and an
    /// added cue named like one it has — and none of them for real targets and a new name.
    #[test]
    fn sound_game_checks_fire_on_missing_targets_and_shadowed_names() {
        let root = scratch("sound_game_checks");
        let good = cue_override(&root.join("good"), "good", "ui_hud", None, "ui_PDA_Open_01_st", &[1; 10]);
        let no_cue = cue_override(&root.join("nocue"), "nocue", "ui_hud", None, "qm_not_a_cue_of_ui_hud", &[1; 10]);
        let no_bank = cue_override(&root.join("nobank"), "nobank", "qm_not_a_bank", None, "ui_PDA_Open_01_st", &[1; 10]);
        let mut game = GameStack::open(&[vz_wad()]).unwrap();
        let codes = |s: &LoadedShipment, game: &mut GameStack| -> Vec<&'static str> {
            lint::game_checks(&s.manifest, game).iter().map(|d| d.rule.code).collect()
        };
        assert!(!codes(&good, &mut game).contains(&"M0218"));
        assert!(codes(&no_cue, &mut game).contains(&"M0218"));
        assert!(codes(&no_bank, &mut game).contains(&"M0218"));

        let dir = root.join("add");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.wav"), pcm16_wav(1, 22050, &[1; 10])).unwrap();
        // A voice-over cue of English.wad, which the vz.wad-only stack does not hold.
        let english = mercs2_quartermaster::sound::sibling_wad(&vz_wad(), "english.wad").unwrap();
        let mut english = GameStack::open(&[english]).unwrap();
        let mattias = Soundbank::parse(&table(&mut english, m2("vo_mattias.english"), TYPE_HASH_SOUNDBANK, TYPE_ID_SOUNDBANK)).unwrap();
        let vo_cue = a_mattias_cue(&mattias);
        for (cue, fires) in [("ui_PDA_Open_01_st", true), (vo_cue.as_str(), true), ("qm_brand_new_cue", false)] {
            let s = named_shipment(
                &dir,
                "adder",
                &format!(
                    "  - kind: add_sound\n    bank: qm_adder_bank\n    category: ui\n    load_in: [gameplay]\n    cues:\n{}",
                    sound_cue_yaml(cue, "src/a.wav", 0, 0)
                ),
            );
            assert_eq!(codes(&s, &mut game).contains(&"M0220"), fires, "{cue}");
        }
    }

    /// The functions of a master the catalogue's master hooks wrap, which both retail masters define
    /// (`vz/xQ!L.lua`, `dlc01.lua`): the engine calls the first four by name.
    const MASTER_SEAMS: &str = "function LoadSingleton()\nend\nfunction SaveSingleton()\nend\nfunction SaveComplete()\nend\nfunction ResetSingleton()\nend\n";

    /// A level master's source: [`MASTER_SEAMS`] and `_StartPlayerVisibleGameplay` (`vz/xQ!L.lua:858`,
    /// `dlc01.lua:680`), and no top-level `return`.
    const LEVEL_MASTER: &str = "function LoadSingleton()\nend\nfunction SaveSingleton()\nend\nfunction SaveComplete()\nend\nfunction ResetSingleton()\nend\nfunction _StartPlayerVisibleGameplay()\nend\n";

    /// A level WAD holding script `name` compiled from `master`, importing `dep`, and the layer
    /// `<name>_base`.
    fn level_wad(path: &Path, name: &str, base_layer: bool, dep: &str, master: &str) {
        use mercs2_formats::script_meta::{Dep, ScriptMeta};
        use mercs2_formats::types::{TYPE_HASH_LAYER, TYPE_HASH_SCRIPT, TYPE_ID_LAYER, TYPE_ID_SCRIPT};
        use mercs2_formats::ucfx::{write_ucfx_tree, UcfxNode};
        use mercs2_quartermaster::language::{assets_block, Asset};
        let meta = ScriptMeta {
            name: name.to_string(),
            globals: 0,
            inherits: 0,
            deps: vec![Dep { name: dep.to_string(), hash: m2(dep), inherit: false }],
        };
        let luaq = mercs2_luac::compile(master, name).expect("compiles");
        let script = mercs2_formats::scripts_block::build_container(&meta, &luaq);
        let mut assets = vec![Asset { name_hash: m2(name), type_hash: TYPE_HASH_SCRIPT, type_id: TYPE_ID_SCRIPT, container: script }];
        if base_layer {
            assets.push(Asset {
                name_hash: m2(&format!("{name}_base")),
                type_hash: TYPE_HASH_LAYER,
                type_id: TYPE_ID_LAYER,
                container: write_ucfx_tree(&[UcfxNode::leaf(*b"info", vec![0; 4])]),
            });
        }
        let block = assets_block(format!("blocks\\{name}\\{name}.block"), &assets).expect("block");
        let wad = mercs2_formats::patch_wad::build_patch_wad_multi(&[block], 0, &mercs2_formats::patch_wad::FFCS_CERT_BLOB).expect("wad");
        std::fs::write(path, wad).unwrap();
    }

    /// A Shipment whose `level_asset` rows are the chunks of `level_wad`'s block.
    fn level_shipment(dir: &Path, imports: &str, with_base: bool) -> LoadedShipment {
        level_shipment_with(dir, imports, with_base, "")
    }

    /// [`level_shipment`] with more rows after the chunks'.
    fn level_shipment_with(dir: &Path, imports: &str, with_base: bool, more: &str) -> LoadedShipment {
        level_shipment_of(dir, imports, with_base, more, LEVEL_MASTER)
    }

    /// [`level_shipment_with`] whose master is compiled from `master`.
    fn level_shipment_of(dir: &Path, imports: &str, with_base: bool, more: &str, master: &str) -> LoadedShipment {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let wad = dir.join("src/level.wad");
        level_wad(&wad, "qmlevel", with_base, imports, master);
        let block = read_patch_wad(&std::fs::read(&wad).unwrap()).unwrap().blocks.remove(0);
        let raw = mercs2_formats::sges::decompress_sges(&block.compressed_data).unwrap();
        let mut rows = String::from("  - kind: add_level\n    name: qmlevel\n    display: A Level\n");
        rows += more;
        for (i, (e, range)) in mercs2_formats::ucfx::block_chunk_spans(&raw).unwrap().into_iter().enumerate() {
            let file = format!("src/{i}.ucfx");
            std::fs::write(dir.join(&file), &raw[range]).unwrap();
            let ty = mercs2_formats::types::type_name_from_hash(e.type_hash);
            rows += &format!(
                "  - kind: level_asset\n    level: qmlevel\n    type: {ty}\n    name: \"0x{:08X}\"\n    rungs:\n      - {{ block: resident_P000_Q3, file: {file} }}\n",
                e.name_hash
            );
        }
        std::fs::remove_file(&wad).unwrap();
        named_shipment(dir, "qmlevel", &rows)
    }

    /// ★ `add_level`: its assets compile into one WAD in the patch slot, stamped with `vz.wad`'s CSUM,
    /// over a copy of `vz.wad` made at deploy with the digest of the file read, and nothing ships in
    /// an overlay. A script's import the game holds resolves from the base.
    #[test]
    fn add_level_places_the_level_above_a_copy_of_vz() {
        let dir = scratch("add_level");
        let s = level_shipment(&dir, "mrxtask", true);
        let mut game = stack_for(&[&s]);
        let vz = game.paths()[0].to_path_buf();
        let out = dir.join("_build");
        let report = build::build(&s, Some(&mut game), None, Some(&out), None, None).expect("builds");
        assert!(report.wad.is_none(), "nothing ships in an overlay");
        let patch = report
            .placements
            .iter()
            .find(|p| matches!(&p.destination, Destination::LevelPatch { relative, display, .. } if relative == "data/qmlevel-patch.wad" && display == "A Level"))
            .expect("the level's WAD");
        let raw = std::fs::read(out.join("data/qmlevel-patch.wad")).unwrap();
        assert_eq!(patch.sha256, build::sha256_hex(&raw));
        let csum = mercs2_formats::donor::base_csum(&vz).unwrap();
        let wad = read_patch_wad(&raw).unwrap();
        assert_eq!(wad.csum_value, csum, "an overlay carries its base's CSUM");
        assert_eq!(wad.blocks.len(), 1, "assets naming one block ship in it");
        assert_eq!(wad.blocks[0].path_string, "blocks\\qmlevel\\resident_P000_Q3.block");
        assert_eq!(wad.blocks[0].aset_entries.len(), 2, "a row for each asset");
        let copy = report
            .placements
            .iter()
            .find(|p| matches!(&p.destination, Destination::StreamCopy { from, to } if from == "data/vz.wad" && to == "data/qmlevel.wad"))
            .expect("the base copy");
        assert_eq!(copy.bytes as u64, std::fs::metadata(&vz).unwrap().len());
    }

    /// ★ `qm link` compiles a level's whole patch. A Shipment patching a script the level overrides
    /// reaches the level's script, not retail's: its code is spliced into the level's bytecode, which
    /// keeps its own name and DEPS. The linked block holds that script, so the level's own block no
    /// longer does, and the WAD has one row of the key. The patch carries each block once, the linked
    /// resident's LOD rungs among them. `vz`'s link overlay still patches retail's.
    #[test]
    fn link_compiles_the_set_into_the_level() {
        use mercs2_formats::script_meta::{Dep, ScriptMeta};
        use mercs2_formats::scripts_block::{build_container, container_deps, container_info, ScriptsBlock};
        let dir = scratch("link_level");
        let lvl = dir.join("level");
        std::fs::create_dir_all(lvl.join("src")).unwrap();
        // The level's own `mrxtask`, in another name, importing what a retail scan would not read.
        let name = "qmlevel_task";
        let meta = ScriptMeta { name: name.to_string(), globals: 3, inherits: 0, deps: vec![Dep { name: "mrxutil".into(), hash: m2("mrxutil"), inherit: false }] };
        // It keeps the functions qm's hooks wrap on mrxtask (job.completed, job.cancelled), as a level's
        // override of a hook host must: Blow It Up Again's 12 overrides all do.
        let own = mercs2_luac::compile("qm_level_own = 1\nfunction Complete(self)\nend\nfunction Cancel(self)\nend\n", name).unwrap();
        std::fs::write(lvl.join("src/task.ucfx"), build_container(&meta, &own)).unwrap();
        let s = level_shipment_with(
            &lvl,
            "mrxtask",
            true,
            "  - kind: level_asset\n    level: qmlevel\n    type: script\n    name: mrxtask\n    rungs:\n      - { block: resident_P000_Q3, file: src/task.ucfx }\n",
        );
        let mine = dir.join("mine");
        std::fs::create_dir_all(mine.join("src")).unwrap();
        std::fs::write(mine.join("src/a.lua"), "qm_level_probe = 7\n").unwrap();
        let p = named_shipment(&mine, "qmpatcher", "  - kind: patch_lua\n    target: mrxtask\n    append: src/a.lua\n");

        let mut game = stack_for(&[&s, &p]);
        let ids = super::arg_ids(2);
        let out = dir.join("_link");
        let report = build::link_installed(&super::request(&[&s, &p], &ids), &mut game, &corpus(), &out, None).expect("links");
        let patch = report
            .placements
            .iter()
            .find(|q| matches!(&q.destination, Destination::LevelPatch { level, relative, display } if level == "qmlevel" && relative == "data/qmlevel-patch.wad" && display == "A Level"))
            .expect("the level's patch");
        assert_eq!(patch.sha256, build::sha256_hex(&std::fs::read(out.join("data/qmlevel-patch.wad")).unwrap()));

        let wad = read_patch_wad(&std::fs::read(out.join("data/qmlevel-patch.wad")).unwrap()).unwrap();
        let mut paths: Vec<String> = wad.blocks.iter().map(|b| b.path_string.to_ascii_lowercase()).collect();
        paths.sort();
        assert!(paths.windows(2).all(|w| w[0] != w[1]), "each block once: {paths:?}");
        // The linked resident's LOD rungs, which the vz link's blocks carry too.
        assert!(paths.iter().any(|p| p.contains("resident-pmcoutpost_fountain_p001")), "the resident's rungs: {paths:?}");
        let raw = |b: &PatchBlock| ScriptsBlock::parse(&mercs2_formats::sges::decompress_sges(&b.compressed_data).unwrap()).unwrap();
        let holding: Vec<&PatchBlock> = wad.blocks.iter().filter(|b| b.aset_entries.iter().any(|e| e.asset_hash == m2("mrxtask"))).collect();
        assert_eq!(holding.len(), 1, "one row of the key");
        assert_eq!(holding[0].path_string, r"blocks\VZ\resident_P000_Q3.block");
        let linked = raw(holding[0]);
        let entry = &linked.entries[linked.find_script_by_name("mrxtask").unwrap()].bytes;
        assert_eq!(container_info(entry).unwrap().name, name, "the level's script keeps its name");
        assert_eq!(container_deps(entry).unwrap(), vec![m2("mrxutil")], "and its DEPS");
        let lua = linked.extract_lua(linked.find_script_by_name("mrxtask").unwrap()).unwrap();
        assert!(lua.windows(12).any(|w| w == b"qm_level_own"), "its own code");
        assert!(lua.windows(14).any(|w| w == b"qm_level_probe"), "and the Shipment's");
        mercs2_luac::check_loads(&lua).unwrap();
        let own_block = wad.blocks.iter().find(|b| b.path_string == r"blocks\qmlevel\resident_P000_Q3.block").expect("the level's block");
        let own = raw(own_block);
        let at = own.find_script_by_name("qmlevel").expect("the level's other assets stay in its block");
        // The level runs its own master, so qm's world entry and world.begin are spliced onto it.
        let master = own.extract_lua(at).unwrap();
        for needle in ["world.scripts_loaded", "world.begin", "_StartPlayerVisibleGameplay"] {
            assert!(master.windows(needle.len()).any(|w| w == needle.as_bytes()), "the level's master carries {needle}");
        }
        mercs2_luac::check_loads(&master).unwrap();
        // world.sound_exit's host, mrxsoundbootstrap, is vz.wad's resident script, linked into the
        // level's copy of that block.
        let sound = linked.extract_lua(linked.find_script_by_name("mrxsoundbootstrap").unwrap()).unwrap();
        assert!(sound.windows(16).any(|w| w == b"world.sound_exit"), "the level's mrxsoundbootstrap carries world.sound_exit");

        let vz = report.wad.as_ref().expect("the vz link overlay");
        let vz_blocks = read_patch_wad(&std::fs::read(vz).unwrap()).unwrap().blocks;
        let resident = vz_blocks.iter().find(|b| b.path_string == r"blocks\VZ\resident_P000_Q3.block").expect("linked resident");
        let block = raw(resident);
        let at = block.find_script_by_name("mrxtask").unwrap();
        assert_eq!(container_info(&block.entries[at].bytes).unwrap().name, "mrxtask", "retail's stays retail's in vz");
    }

    /// A level whose master cannot carry qm's hooks fails the link naming why: a master defining no
    /// function a master hook wraps, and a master returning from its top level, which would skip the
    /// spliced tail.
    #[test]
    fn a_level_master_qm_cannot_hook_fails_the_link() {
        let no_seam = format!("{MASTER_SEAMS}qm_level_flag = 1\n");
        let returns = format!("{LEVEL_MASTER}return 1\n");
        for (tag, master, why) in [
            ("no_seam", no_seam.as_str(), "hook world.begin, world.retry wraps qmlevel._StartPlayerVisibleGameplay, and qmlevel's main chunk defines no function _StartPlayerVisibleGameplay"),
            ("returns", returns.as_str(), "qmlevel's main chunk can return at instruction"),
        ] {
            let dir = scratch(&format!("level_master_{tag}"));
            let s = level_shipment_of(&dir, "mrxtask", true, "", master);
            let mut game = stack_for(&[&s]);
            let ids = super::arg_ids(1);
            let e = build::link_installed(&super::request(&[&s], &ids), &mut game, &corpus(), &dir.join("_link"), None).unwrap_err();
            let text = e.to_string();
            assert!(text.contains("level qmlevel: ") && text.contains(why), "{tag}: {text}");
        }
    }

    /// A shop item is sold in the levels its `levels` lists, `vz` by default: its catalog and reward rows
    /// are in those levels' `mrxsupportdata` and `mrxrewarddata` and in no other's. A cargo or delivery
    /// vehicle the level's worldentity has no template of, a level no installed Shipment adds, and an
    /// empty `levels` each fail the link, naming the item.
    #[test]
    fn a_shop_item_is_sold_in_the_levels_it_lists() {
        use mercs2_formats::scripts_block::ScriptsBlock;
        let shop = |dir: &Path, id: &str, cargo: &str, levels: Option<&str>| {
            named_shipment(
                dir,
                &id.replace('_', "-"),
                &format!(
                    "  - kind: add_shop_item\n    id: {id}\n    name: {id}\n    icon: vehicles_tank_m1a2\n    shops: [pmc]\n    \
                     type: heavy\n    cash_cost: 1\n    unlocked: true\n    \
                     behaviour: {{ module: mrxcratedelivery, cargo: \"{cargo}\", delivery_vehicle: \"Mi26 (PMC) (Driver)\" }}\n{}",
                    levels.map(|l| format!("    levels: {l}\n")).unwrap_or_default()
                ),
            )
        };
        // Whether `script` of the resident block of the patch at `wad` carries the string `id`.
        let sells = |wad: &Path, script: &str, id: &str| -> bool {
            let wad = read_patch_wad(&std::fs::read(wad).unwrap()).unwrap();
            let resident = wad.blocks.iter().find(|b| b.path_string == r"blocks\VZ\resident_P000_Q3.block").expect("the linked resident");
            let block = ScriptsBlock::parse(&mercs2_formats::sges::decompress_sges(&resident.compressed_data).unwrap()).unwrap();
            let lua = block.extract_lua(block.find_script_by_name(script).unwrap()).unwrap();
            lua.windows(id.len()).any(|w| w == id.as_bytes())
        };
        let dir = scratch("shop_levels");
        let lvl = level_shipment(&dir.join("level"), "mrxtask", true);
        let campaign = shop(&dir.join("campaign"), "qm_shop_campaign", "LAVIII (Minigun)", None);
        let both = shop(&dir.join("both"), "qm_shop_both", "LAVIII (Minigun)", Some("[vz, qmlevel]"));
        let mut game = stack_for(&[&lvl, &campaign, &both]);
        let ids = super::arg_ids(3);
        let out = dir.join("_link");
        let report = build::link_installed(&super::request(&[&lvl, &campaign, &both], &ids), &mut game, &corpus(), &out, None).expect("links");
        let vz = report.wad.as_ref().expect("the vz link overlay");
        let level = out.join("data/qmlevel-patch.wad");
        for script in ["mrxsupportdata", "mrxrewarddata"] {
            assert!(sells(vz, script, "qm_shop_campaign"), "{script}: the default sells in vz");
            assert!(!sells(&level, script, "qm_shop_campaign"), "{script}: and in no custom level");
            assert!(sells(vz, script, "qm_shop_both") && sells(&level, script, "qm_shop_both"), "{script}: a listed level sells it");
        }

        let refused = |tag: &str, cargo: &str, levels: &str| -> String {
            let s = shop(&dir.join(tag), &format!("qm_shop_{tag}"), cargo, Some(levels));
            let mut game = stack_for(&[&lvl, &s]);
            let ids = super::arg_ids(2);
            build::link_installed(&super::request(&[&lvl, &s], &ids), &mut game, &corpus(), &dir.join(format!("_link_{tag}")), None)
                .unwrap_err()
                .to_string()
        };
        let e = refused("missing", "qm_no_such_template", "[vz, qmlevel]");
        assert!(
            e.contains("shop item \"qm_shop_missing\" is sold in vz (`levels`), and vz's worldentity has no template \"qm_no_such_template\""),
            "{e}"
        );
        let e = refused("unknown", "LAVIII (Minigun)", "[vz, qm_no_level]");
        assert!(e.contains("shop item \"qm_shop_unknown\" is sold in \"qm_no_level\" (`levels`), and no installed Shipment adds a level \"qm_no_level\""), "{e}");
        let e = refused("empty", "LAVIII (Minigun)", "[]");
        assert!(e.contains("shop item \"qm_shop_empty\": `levels` is empty, so it is sold in no level"), "{e}");
    }

    /// ★ A set with a level: the link's shell patch carries qm's edit of SHELL, made from `shell.wad`'s
    /// own and byte-identical to the reviewed movie, and `qm_shell_modloader` lists the level on the
    /// Extras page with its Extras fields. The link ships only blocks the plan promised, so the plan
    /// promised the movie's block. A Shipment replacing SHELL beside a level is refused.
    #[test]
    fn a_level_puts_qm_s_shell_edit_and_its_entry_in_the_shell_patch() {
        let dir = scratch("extras_page");
        let s = level_shipment_with(&dir.join("level"), "mrxtask", true, "    mission: A pack\n    details: four missions\n    date: 2008-11-25\n");
        let mut game = stack_for(&[&s]);
        let ids = super::arg_ids(1);
        let out = dir.join("_link");
        let report = build::link_installed(&super::request(&[&s], &ids), &mut game, &corpus(), &out, None).expect("links");
        let shell = report.placements.iter().find(|p| p.destination == Destination::ShellPatch).expect("a shell patch");
        let blocks = blocks_of(&out, shell);
        let path = build::movie_block_path(m2(mercs2_quartermaster::shell_extras::SHELL));
        assert!(report.plan.link_block_paths.contains(&path), "the plan promises {path}: {:?}", report.plan.link_block_paths);
        let movie_block = blocks.iter().find(|b| b.path_string == path).unwrap_or_else(|| panic!("no {path} in the shell patch"));
        let dec = mercs2_formats::sges::decompress_sges(&movie_block.compressed_data).unwrap();
        let parsed = mercs2_formats::ucfx::walk_decompressed_block(&dec, "SHELL").0;
        let container = mercs2_formats::ucfx::get_container_by_type_hash(&parsed, mercs2_formats::types::TYPE_HASH_CFX_PACK, Some(m2("SHELL")))
            .expect("the block carries SHELL's cfx_pack");
        let movie = mercs2_formats::gfx::cfx_pack_movie(&container, "SHELL").unwrap();
        assert_eq!(build::sha256_hex(&movie), mercs2_quartermaster::shell_extras::EDITED_SHELL_SHA256);
        let loader = chunk(&shell_scripts(&blocks), "qm_shell_modloader");
        for needle in ["qmlevel", "A Level", "A pack", "four missions", "onlineListDLCMaps", "onlineSelectDLC"] {
            assert!(has(&loader, needle), "the loader carries {needle}");
        }

        std::fs::create_dir_all(dir.join("shellmod/src")).unwrap();
        std::fs::write(dir.join("shellmod/src/s.gfx"), crate::tiny_gfx_movie()).unwrap();
        let m = named_shipment(&dir.join("shellmod"), "shellmod", "  - kind: add_movie\n    name: SHELL\n    movie: src/s.gfx\n");
        let mut game = stack_for(&[&s, &m]);
        let ids = super::arg_ids(2);
        let e = build::link_installed(&super::request(&[&s, &m], &ids), &mut game, &corpus(), &dir.join("_link2"), None).unwrap_err().to_string();
        assert!(
            e.contains("shellmod: replaces SHELL, and qm edits SHELL itself when the set has a level or a menu item (the Extras page lists qmlevel; menu items: none)"),
            "{e}"
        );
    }

    /// A Shipment adding a main-menu item: a front-end library, its label and help in every installed
    /// language, and an `add_menu_item`. Its strings, written as `add_stringdb_keys`, with the languages
    /// it writes (`langs`, `(table, label text)`).
    fn menu_shipment(dir: &Path, name: &str, langs: &[(&str, &str)], action: &str) -> LoadedShipment {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/modsmenu.lua"), "function Open()\n  print(\"[mods] open\")\nend\n").unwrap();
        let mut contributions = String::from(
            "  - kind: add_script\n    name: modsmenu\n    source: src/modsmenu.lua\n    load: { when: shell.boot, in: [front_end] }\n",
        );
        for (table, text) in langs {
            std::fs::write(dir.join(format!("src/{table}.txt")), format!("[QmTest.Menu.Mods] = {text}\n[QmTest.Menu.ModsHelp] = {text}: the installed mods.\n")).unwrap();
            contributions.push_str(&format!("  - kind: add_stringdb_keys\n    target: {table}\n    strings: src/{table}.txt\n"));
        }
        contributions.push_str(&format!(
            "  - kind: add_menu_item\n    menu: shell.main\n    label: QmTest.Menu.Mods\n    after: SHELL.MainMenu.Options\n    help: QmTest.Menu.ModsHelp\n    action: {action}\n"
        ));
        named_shipment(dir, name, &contributions)
    }

    /// The languages the retail install has a WAD for, which is what the link sets labels in.
    const INSTALLED: [(&str, &str); 5] = [("english", "MODS"), ("french", "MODULES"), ("german", "MODS"), ("italian", "MOD"), ("spanish", "MODS")];

    /// ★ A main-menu item, linked: qm's edit of SHELL (retail's, with the item after OPTIONS, its Enter
    /// sending `qmMenuItem` and its text clips reading `shell_MAINMENU_qm_text`) in the shell patch, the
    /// promised block; the label texture in each installed language's patch; and the dispatcher, naming
    /// the item and its action, in `qm_shell_modloader`. A label missing from an installed language, and
    /// an action whose module the set does not load in the front end, are refused, naming them.
    #[test]
    fn a_menu_item_puts_qm_s_shell_edit_its_labels_and_its_dispatcher_in_the_patches() {
        let dir = scratch("menu_item");
        let s = menu_shipment(&dir.join("mods"), "menu-mods", &INSTALLED, "modsmenu.Open");
        let mut game = stack_for(&[&s]);
        let ids = super::arg_ids(1);
        let out = dir.join("_link");
        let report = build::link_installed(&super::request(&[&s], &ids), &mut game, &corpus(), &out, None).expect("links");
        let shell = report.placements.iter().find(|p| p.destination == Destination::ShellPatch).expect("a shell patch");
        let blocks = blocks_of(&out, shell);
        let path = build::movie_block_path(m2(mercs2_quartermaster::shell_extras::SHELL));
        assert!(report.plan.link_block_paths.contains(&path), "the plan promises {path}");
        let movie_block = blocks.iter().find(|b| b.path_string == path).unwrap_or_else(|| panic!("no {path} in the shell patch"));
        let dec = mercs2_formats::sges::decompress_sges(&movie_block.compressed_data).unwrap();
        let parsed = mercs2_formats::ucfx::walk_decompressed_block(&dec, "SHELL").0;
        let container = mercs2_formats::ucfx::get_container_by_type_hash(&parsed, mercs2_formats::types::TYPE_HASH_CFX_PACK, Some(m2("SHELL")))
            .expect("the block carries SHELL's cfx_pack");
        let movie = mercs2_formats::gfx::cfx_pack_movie(&container, "SHELL").unwrap();
        mercs2_formats::gfx_actions::check_decodes(&movie).expect("the edited SHELL decodes");
        let inflated = mercs2_formats::gfx_stream::inflate(&movie).expect("the edited SHELL inflates");
        for needle in ["FSCommand:qmMenuItem", "QmTest.Menu.Mods", "shell_MAINMENU_qm_text", "qm_item7_btn"] {
            assert!(has(&inflated, needle), "the edited SHELL carries {needle}");
        }
        let loader = chunk(&shell_scripts(&blocks), "qm_shell_modloader");
        for needle in ["qmMenuItem", "QmTest.Menu.Mods", "modsmenu.Open", "menu-mods"] {
            assert!(has(&loader, needle), "the loader carries {needle}");
        }
        let texture = m2("shell_MAINMENU_qm_text");
        let mut languages = Vec::new();
        for p in &report.placements {
            if let Destination::LanguagePatch { language, .. } = &p.destination {
                let lblocks = blocks_of(&out, p);
                let b = block_at(&lblocks, texture);
                assert!(entries_of(b).iter().any(|(n, t, _)| *n == texture && *t == mercs2_formats::types::TYPE_HASH_TEXTURE), "{language}");
                languages.push(language.clone());
            }
        }
        languages.sort();
        assert_eq!(languages, ["english", "french", "german", "italian", "spanish"]);

        let english_only = menu_shipment(&dir.join("en"), "menu-en", &INSTALLED[..1], "modsmenu.Open");
        let mut game = stack_for(&[&english_only]);
        let e = build::link_installed(&super::request(&[&english_only], &ids), &mut game, &corpus(), &dir.join("_link_en"), None)
            .unwrap_err()
            .to_string();
        for language in ["french", "german", "italian", "spanish"] {
            assert!(e.contains(&format!("QmTest.Menu.Mods in {language}")) && e.contains(&format!("QmTest.Menu.ModsHelp in {language}")), "{e}");
        }
        assert!(!e.contains("in english"), "{e}");

        let elsewhere = menu_shipment(&dir.join("elsewhere"), "menu-elsewhere", &INSTALLED, "othermenu.Open");
        let mut game = stack_for(&[&elsewhere]);
        let e = build::link_installed(&super::request(&[&elsewhere], &ids), &mut game, &corpus(), &dir.join("_link_elsewhere"), None)
            .unwrap_err()
            .to_string();
        assert!(e.contains("menu-elsewhere: menu item QmTest.Menu.Mods: action \"othermenu.Open\": no add_script of the installed set named othermenu loads in the front end"), "{e}");
    }

    /// The SHELL movie the link ships, from its shell patch.
    fn linked_shell_movie(out: &Path, report: &build::LinkReport) -> Vec<u8> {
        let shell = report.placements.iter().find(|p| p.destination == Destination::ShellPatch).expect("a shell patch");
        let blocks = blocks_of(out, shell);
        let path = build::movie_block_path(m2(mercs2_quartermaster::shell_extras::SHELL));
        let movie_block = blocks.iter().find(|b| b.path_string == path).unwrap_or_else(|| panic!("no {path} in the shell patch"));
        let dec = mercs2_formats::sges::decompress_sges(&movie_block.compressed_data).unwrap();
        let parsed = mercs2_formats::ucfx::walk_decompressed_block(&dec, "SHELL").0;
        let container = mercs2_formats::ucfx::get_container_by_type_hash(&parsed, mercs2_formats::types::TYPE_HASH_CFX_PACK, Some(m2("SHELL")))
            .expect("the block carries SHELL's cfx_pack");
        mercs2_formats::gfx::cfx_pack_movie(&container, "SHELL").unwrap()
    }

    /// ★ A level and a menu item in one set: SHELL carries qm's Extras edit and the item (both pages'
    /// strings, and the item reachable from the key handler), and the loader carries both pages. A
    /// Shipment that rewrites a retail caption (`SHELL.MainMenu.Options` in french) beside them changes
    /// nothing about how the labels are set: retail's art is split by the text it was drawn from.
    #[test]
    fn a_level_and_a_menu_item_share_qm_s_shell_edit() {
        let dir = scratch("menu_and_level");
        let lvl = level_shipment(&dir.join("level"), "mrxtask", true);
        let item = menu_shipment(&dir.join("mods"), "menu-mods", &INSTALLED, "modsmenu.Open");
        std::fs::create_dir_all(dir.join("fr/src")).unwrap();
        std::fs::write(dir.join("fr/src/french.txt"), "[SHELL.MainMenu.Options] = PARAMETRES DU JEU\n").unwrap();
        let fr = named_shipment(&dir.join("fr"), "fr-captions", "  - kind: edit_stringdb\n    target: french\n    strings: src/french.txt\n");
        let mut game = stack_for(&[&lvl, &item, &fr]);
        let ids = super::arg_ids(3);
        let out = dir.join("_link");
        let report = build::link_installed(&super::request(&[&lvl, &item, &fr], &ids), &mut game, &corpus(), &out, None).expect("links");
        let movie = linked_shell_movie(&out, &report);
        mercs2_formats::gfx_actions::check_decodes(&movie).expect("the edited SHELL decodes");
        let inflated = mercs2_formats::gfx_stream::inflate(&movie).expect("inflates");
        for needle in ["FSCommand:qmMenuItem", "QmTest.Menu.Mods", "qm_item7_btn", "onlineListDLCMaps"] {
            assert!(has(&inflated, needle), "the edited SHELL carries {needle}");
        }
        assert_ne!(build::sha256_hex(&movie), mercs2_quartermaster::shell_extras::EDITED_SHELL_SHA256, "the items are added over the Extras edit");
        let shell = report.placements.iter().find(|p| p.destination == Destination::ShellPatch).expect("a shell patch");
        let loader = chunk(&shell_scripts(&blocks_of(&out, shell)), "qm_shell_modloader");
        for needle in ["onlineSelectDLC", "qmMenuItem", "modsmenu.Open", "qmlevel"] {
            assert!(has(&loader, needle), "the loader carries {needle}");
        }
    }

    /// A page takes as many added items as it has spare bullets (two on the main menu), across the set: a
    /// third fails the link, naming every item and its Shipment.
    #[test]
    fn a_page_refuses_more_items_than_it_has_room_for() {
        let dir = scratch("menu_full");
        let shipment = |tag: &str, label: &str| {
            let d = dir.join(tag);
            std::fs::create_dir_all(d.join("src")).unwrap();
            std::fs::write(d.join("src/m.lua"), "function Open() end\n").unwrap();
            let mut c = format!("  - kind: add_script\n    name: {tag}menu\n    source: src/m.lua\n    load: {{ when: shell.boot, in: [front_end] }}\n");
            for (table, _) in INSTALLED {
                std::fs::write(d.join(format!("src/{table}.txt")), format!("[{label}] = MODS\n")).unwrap();
                c.push_str(&format!("  - kind: add_stringdb_keys\n    target: {table}\n    strings: src/{table}.txt\n"));
            }
            c.push_str(&format!("  - kind: add_menu_item\n    menu: shell.main\n    label: {label}\n    after: SHELL.MainMenu.Options\n    action: {tag}menu.Open\n"));
            named_shipment(&d, &format!("menu-{tag}"), &c)
        };
        let (a, b, c) = (shipment("a", "QmTest.A"), shipment("b", "QmTest.B"), shipment("c", "QmTest.C"));
        let mut game = stack_for(&[&a, &b, &c]);
        let ids = super::arg_ids(3);
        let e = build::link_installed(&super::request(&[&a, &b, &c], &ids), &mut game, &corpus(), &dir.join("_link"), None).unwrap_err().to_string();
        assert!(
            e.contains("menu page shell.main takes 2 added item(s), and the installed set adds 3: QmTest.A (menu-a), QmTest.B (menu-b), QmTest.C (menu-c)"),
            "{e}"
        );
    }

    /// An import neither the level nor the game holds fails the build, naming it and its importer.
    #[test]
    fn add_level_refuses_a_reference_nothing_holds() {
        let dir = scratch("add_level_missing");
        let s = level_shipment(&dir, "qm_no_such_module", true);
        let mut game = stack_for(&[&s]);
        let e = build::build(&s, Some(&mut game), None, Some(&dir.join("_build")), None, None).unwrap_err();
        let text = format!("{e:?}");
        assert!(text.contains(&format!("script 0x{:08X}, named by 0x{:08X}", m2("qm_no_such_module"), m2("qmlevel"))), "{text}");
    }

    /// Assets without `<name>_base` are no level.
    #[test]
    fn add_level_refuses_assets_that_are_not_the_level() {
        let dir = scratch("add_level_not");
        let s = level_shipment(&dir, "mrxtask", false);
        let mut game = stack_for(&[&s]);
        let e = build::build(&s, Some(&mut game), None, Some(&dir.join("_build")), None, None).unwrap_err();
        assert!(format!("{e:?}").contains("are not level"), "{e:?}");
    }

    /// ★ `add_language`: `data/<name>.wad` carries the string table, the fonts forked with their atlas
    /// repointed, the atlases, and English's voice-over tables re-keyed to `<bank>.<name>` (streamed
    /// and embedded wavebanks both); nothing ships in an overlay; and the record copies the
    /// English voice stream with the digest of the file read.
    #[test]
    fn add_language_ships_strings_fonts_and_voice_over_tables() {
        let dir = scratch("add_language");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let s = named_shipment(
            &dir,
            "polski",
            "  - kind: add_language\n    name: polski\n    display: Polski\n    strings: src/strings.txt\n",
        );
        let mut game = stack_for(&[&s]);
        // A key the english table has, written as its hash.
        let english = game
            .container_for_asset(m2("english"), mercs2_formats::types::TYPE_HASH_STRINGDB, mercs2_formats::types::TYPE_ID_STRINGDB)
            .expect("the english string table");
        let key = super::string_entries(&english)[0].0;
        std::fs::write(dir.join("src/strings.txt"), format!("0x{key:08X} = Anuluj\n")).unwrap();
        let out = dir.join("_build");
        let report = build::build(&s, Some(&mut game), None, Some(&out), None, None).expect("builds");
        eprintln!("{}", report.log.join("\n"));
        assert!(report.wad.is_none(), "nothing ships in an overlay");

        let data = report
            .placements
            .iter()
            .find(|p| matches!(&p.destination, Destination::DataWad { relative, display } if relative == "data/polski.wad" && display == "Polski"))
            .expect("the language WAD");
        let blocks = blocks_of(&out, data);
        let main = blocks.iter().find(|b| b.path_string == "blocks\\polski\\polski.block").expect("the main block");
        let main_entries = entries_of(main);
        let names: Vec<u32> = main_entries.iter().map(|t| t.0).collect();
        assert_eq!(
            names,
            vec![m2("polski"), m2("polski_18"), m2("polski_18_main"), m2("polski_20"), m2("polski_20_main")]
        );
        let dec = mercs2_formats::sges::decompress_sges(&main.compressed_data).unwrap();
        let (parsed, _) = walk_decompressed_block(&dec, "main");
        for (font, old_atlas, new_atlas) in
            [(1usize, "english_18_main", "polski_18_main"), (3, "english_20_main", "polski_20_main")]
        {
            let tree = mercs2_formats::ucfx::parse_ucfx_tree(&parsed.containers[font]).unwrap();
            let mtrl = tree.iter().find(|n| &n.tag == b"MTRL").and_then(|n| n.body.clone()).expect("MTRL");
            let has = |h: u32| mtrl.windows(4).any(|w| w == h.to_le_bytes());
            assert!(has(m2(new_atlas)) && !has(m2(old_atlas)), "font {font} names {new_atlas}");
        }

        let vo: Vec<(u32, u32)> = blocks
            .iter()
            .filter(|b| b.path_string.starts_with("blocks\\polski\\vo_"))
            .flat_map(|b| entries_of(b).into_iter().map(|t| (t.0, t.1)))
            .collect();
        let ext = |bank: &str| mercs2_formats::hash::pandemic_hash_m2_extend(m2(bank), ".polski");
        assert!(vo.contains(&(ext("vo_mattias"), TYPE_HASH_SOUNDBANK)), "vo_mattias.polski soundbank");
        assert!(vo.contains(&(ext("vo_mattias"), SOUNDDB_HASH)), "vo_mattias.polski sounddb");
        assert!(vo.contains(&(ext("vo_stream"), TYPE_HASH_WAVEBANK)), "the streamed vo_stream.polski wavebank");
        assert!(vo.contains(&(ext("vo_solanoahj"), TYPE_HASH_WAVEBANK)), "the embedded vo_solanoahj.polski wavebank");
        assert_eq!(ext("vo_stream"), m2("vo_stream.polski"));

        let copy = report
            .placements
            .iter()
            .find(|p| matches!(&p.destination, Destination::StreamCopy { .. }))
            .expect("the voice stream copy");
        assert_eq!(
            copy.destination,
            Destination::StreamCopy {
                from: "data/Audios/vo_stream.english.pws".into(),
                to: "data/Audios/vo_stream.polski.pws".into()
            }
        );
        let source = vz_wad().parent().unwrap().join("Audios/vo_stream.english.pws");
        assert_eq!(copy.bytes as u64, std::fs::metadata(&source).unwrap().len());
        let record: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.join("placement.json")).unwrap()).unwrap();
        assert!(record["placements"].as_array().unwrap().iter().any(|p| p["destination"]["kind"] == "stream_copy"));
    }

    /// The wavebanks of `English.wad` that carry their waves' audio in the table, by bank name: every
    /// wavebank `English.wad` registers but the streamed `vo_stream`.
    const EMBEDDED_VO_WAVEBANKS: [&str; 42] = [
        "vo_allCon001",
        "vo_allCon002",
        "vo_allCon004",
        "vo_chinCon001",
        "vo_chinCon002",
        "vo_chinCon004",
        "vo_gurCon001",
        "vo_gurCon002",
        "vo_helirec001",
        "vo_jetRec001",
        "vo_job_all_Conrad",
        "vo_job_all_gonzalez",
        "vo_job_all_Lo",
        "vo_job_all_Nicholas",
        "vo_job_all_Patterson",
        "vo_job_chin_Chan",
        "vo_job_chin_Chu",
        "vo_job_chin_Lee",
        "vo_job_chin_Sun",
        "vo_job_chin_wu",
        "vo_job_gur_Diaz",
        "vo_job_gur_Huang",
        "vo_job_gur_rojas",
        "vo_job_gur_Vargas",
        "vo_job_gur_Vega",
        "vo_job_heros",
        "vo_job_pir_boyakasha",
        "vo_job_pir_Devilbwoy",
        "vo_job_pir_Jane",
        "vo_job_pir_Stoosh",
        "vo_job_pmc",
        "vo_job_up_Kresge",
        "vo_job_up_Marlowe",
        "vo_job_up_McKinney",
        "vo_job_up_Wahlquist",
        "vo_mechRec001",
        "vo_oilCon001",
        "vo_oilCon002",
        "vo_oilCon021",
        "vo_pmcCon002",
        "vo_pmcCon003",
        "vo_solanoahj",
    ];

    /// `English.wad`, beside the configured `vz.wad`, opened on its own.
    fn english_wad() -> GameStack {
        let path = mercs2_quartermaster::sound::sibling_wad(&vz_wad(), "english.wad").unwrap_or_else(|e| panic!("{e}"));
        GameStack::open(std::slice::from_ref(&path)).unwrap_or_else(|e| panic!("could not open {}: {e}", path.display()))
    }

    /// Every table of `wad` of the three audio types, as `(entry hash, type hash, data body)`.
    fn audio_tables(wad: &mut GameStack) -> Vec<(u32, u32, Vec<u8>)> {
        let mut out = Vec::new();
        for (type_id, type_hash) in
            [(TYPE_ID_SOUNDBANK, TYPE_HASH_SOUNDBANK), (TYPE_ID_SOUNDDB, SOUNDDB_HASH), (TYPE_ID_WAVEBANK, TYPE_HASH_WAVEBANK)]
        {
            for h in wad.asset_hashes(type_id) {
                out.push((h, type_hash, table(wad, h, type_hash, type_id)));
            }
        }
        out
    }

    /// The bank hash of every embedded wavebank among `tables`.
    fn embedded_wavebanks(tables: &[(u32, u32, Vec<u8>)]) -> BTreeSet<u32> {
        tables
            .iter()
            .filter(|t| t.1 == TYPE_HASH_WAVEBANK)
            .map(|t| WavebankFile::parse(&t.2).unwrap_or_else(|e| panic!("wavebank 0x{:08X}: {e}", t.0)))
            .filter(|w| w.stream_name.is_none())
            .map(|w| w.bank_hash)
            .collect()
    }

    /// An engine holding every soundbank and wavebank of `tables`, routing every cue their sounddbs
    /// route.
    fn engine_of(tables: &[(u32, u32, Vec<u8>)]) -> AudioEngine {
        let mut eng = AudioEngine::default();
        let mut catalog = SoundDb::default();
        for (entry, type_hash, body) in tables {
            match *type_hash {
                TYPE_HASH_SOUNDBANK => {
                    eng.load_soundbank(body).unwrap_or_else(|e| panic!("soundbank 0x{entry:08X}: {e:?}"));
                }
                TYPE_HASH_WAVEBANK => {
                    eng.load_wavebank(body).unwrap_or_else(|e| panic!("wavebank 0x{entry:08X}: {e:?}"));
                }
                SOUNDDB_HASH => catalog.merge(&SoundDb::parse(body).unwrap_or_else(|e| panic!("sounddb 0x{entry:08X}: {e:?}"))),
                other => panic!("0x{entry:08X} has type 0x{other:08X}, which is no audio table"),
            }
        }
        eng.set_sounddb(catalog);
        eng
    }

    /// Every wavebank a cue can reach, read from the soundbanks: the group of a single-track cue, the
    /// group of every entry of every sound of every track of a multi-track cue.
    fn reached_wavebanks(banks: &BTreeMap<u32, Soundbank>, cue: &mercs2_audio::CueEntry) -> BTreeSet<u32> {
        let group = |soundbank: u32, index: u16| {
            let sb = banks.get(&soundbank).unwrap_or_else(|| panic!("cue 0x{:08X} names soundbank 0x{soundbank:08X}", cue.guid));
            sb.groups[index as usize].waves().iter().map(|w| w.wavebank).collect::<Vec<_>>()
        };
        let sb = &banks[&cue.bank_hash];
        match &sb.cues[cue.cue_index as usize].body {
            CueBody::SingleTrack { soundbank, group_index, .. } => group(*soundbank, *group_index).into_iter().collect(),
            CueBody::MultiTrack(m) => m
                .tracks
                .iter()
                .flat_map(|t| t.sounds.iter().flat_map(|s| s.entries.iter()))
                .flat_map(|e| group(e.soundbank, e.group_index))
                .collect(),
        }
    }

    /// Start `guid` with the engine's picks at `seed`, run it two seconds in 1/60 s frames, and return
    /// every sample it mixed.
    fn render_cue(eng: &mut AudioEngine, guid: u32, seed: u32) -> Vec<i16> {
        eng.stop_and_flush_all_sounds();
        eng.set_rng_seed(seed);
        eng.cue_sound(guid, None).unwrap_or_else(|e| panic!("cue 0x{guid:08X} refused at start: {e:?}"));
        let mut out = Vec::new();
        for _ in 0..120 {
            eng.tick(1.0 / 60.0);
            out.extend(eng.render(735));
        }
        eng.stop_and_flush_all_sounds();
        out
    }

    /// ★ Census of `English.wad`'s wavebanks: one streams, `vo_stream`, whose waves play from
    /// `vo_stream.pws`; the 42 [`EMBEDDED_VO_WAVEBANKS`] carry 1,498 waves' audio in their tables.
    /// Each is registered as `<bank>.english`. The 26 waves of `vo_job_all_gonzalez` are all-zero
    /// samples; every other embedded wave carries a non-zero byte.
    #[test]
    fn english_wad_embedded_voice_over_wavebank_census() {
        let mut english = english_wad();
        let (mut streamed, mut embedded, mut waves) = (Vec::new(), BTreeSet::new(), 0usize);
        let mut silent: BTreeMap<u32, (usize, usize)> = BTreeMap::new();
        for entry in english.asset_hashes(TYPE_ID_WAVEBANK) {
            let body = table(&mut english, entry, TYPE_HASH_WAVEBANK, TYPE_ID_WAVEBANK);
            let file = WavebankFile::parse(&body).unwrap_or_else(|e| panic!("wavebank 0x{entry:08X}: {e}"));
            assert_eq!(entry, pandemic_hash_m2_extend(file.bank_hash, ".english"), "0x{entry:08X} is <bank>.english");
            match file.stream_name {
                Some(stream) => streamed.push((file.bank_hash, stream)),
                None => {
                    assert!(file.records.iter().all(|r| matches!(r.data, WaveData::Embedded(_))), "0x{entry:08X}: every wave is in the table");
                    waves += file.records.len();
                    embedded.insert(file.bank_hash);
                    let zero = file
                        .records
                        .iter()
                        .filter(|r| matches!(&r.data, WaveData::Embedded(b) if b.iter().all(|&x| x == 0)))
                        .count();
                    if zero > 0 {
                        silent.insert(file.bank_hash, (zero, file.records.len()));
                    }
                }
            }
        }
        assert_eq!(streamed, vec![(m2("vo_stream"), "vo_stream.pws".to_string())]);
        let named: BTreeSet<u32> = EMBEDDED_VO_WAVEBANKS.iter().map(|n| m2(n)).collect();
        assert_eq!(named.len(), EMBEDDED_VO_WAVEBANKS.len(), "the names hash apart");
        assert_eq!(embedded, named);
        assert_eq!(waves, 1498);
        assert_eq!(silent, BTreeMap::from([(m2("vo_job_all_gonzalez"), (26, 26))]), "the waves whose samples are all zero");
    }

    /// ★ `add_language` ships every audio table of `English.wad` under `<bank>.<name>`, byte for byte,
    /// the 42 embedded voice-over wavebanks among them; and each of the 1,492 English cues that reach
    /// an embedded wave plays under the new language's tables: it resolves to the same waves with
    /// English's decoded samples, and rendered through the engine it mixes the same PCM as under
    /// English's tables, audible for every cue but the 26 of `vo_job_all_gonzalez`, whose waves are
    /// all-zero samples.
    #[test]
    fn add_language_embedded_voice_over_cues_play_under_the_new_language() {
        let dir = scratch("add_language_embedded");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let s = named_shipment(
            &dir,
            "polski",
            "  - kind: add_language\n    name: polski\n    display: Polski\n    strings: src/strings.txt\n",
        );
        let mut game = stack_for(&[&s]);
        let english_strings = game
            .container_for_asset(m2("english"), mercs2_formats::types::TYPE_HASH_STRINGDB, mercs2_formats::types::TYPE_ID_STRINGDB)
            .expect("the english string table");
        let key = super::string_entries(&english_strings)[0].0;
        std::fs::write(dir.join("src/strings.txt"), format!("0x{key:08X} = Anuluj\n")).unwrap();
        let out = dir.join("_build");
        let report = build::build(&s, Some(&mut game), None, Some(&out), None, None).expect("builds");
        let data = report
            .placements
            .iter()
            .find(|p| matches!(&p.destination, Destination::DataWad { relative, .. } if relative == "data/polski.wad"))
            .expect("the language WAD");
        let polski: Vec<(u32, u32, Vec<u8>)> = blocks_of(&out, data)
            .iter()
            .filter(|b| b.path_string.starts_with("blocks\\polski\\vo_"))
            .flat_map(tables_of)
            .collect();

        let english = audio_tables(&mut english_wad());
        let embedded = embedded_wavebanks(&english);
        assert_eq!(embedded.len(), EMBEDDED_VO_WAVEBANKS.len());
        assert_eq!(embedded_wavebanks(&polski), embedded, "the new language carries every embedded wavebank");
        for (entry, type_hash, body) in &english {
            let bank = u32::from_le_bytes(body[4..8].try_into().unwrap());
            let rekeyed = pandemic_hash_m2_extend(bank, ".polski");
            let shipped: Vec<&Vec<u8>> = polski.iter().filter(|t| (t.0, t.1) == (rekeyed, *type_hash)).map(|t| &t.2).collect();
            assert_eq!(shipped, vec![body], "English 0x{entry:08X} ships once, unchanged, as 0x{rekeyed:08X}");
        }

        let soundbanks = |tables: &[(u32, u32, Vec<u8>)]| -> BTreeMap<u32, Soundbank> {
            tables
                .iter()
                .filter(|t| t.1 == TYPE_HASH_SOUNDBANK)
                .map(|t| Soundbank::parse(&t.2).unwrap_or_else(|e| panic!("soundbank 0x{:08X}: {e:?}", t.0)))
                .map(|sb| (sb.bank_hash, sb))
                .collect()
        };
        let english_banks = soundbanks(&english);
        let mut english_eng = engine_of(&english);
        let mut polski_eng = engine_of(&polski);
        let cues: Vec<mercs2_audio::CueEntry> = english
            .iter()
            .filter(|t| t.1 == SOUNDDB_HASH)
            .flat_map(|t| SoundDb::parse(&t.2).unwrap().cues)
            .filter(|c| !reached_wavebanks(&english_banks, c).is_disjoint(&embedded))
            .collect();
        assert_eq!(cues.len(), 1492, "the English cues that reach an embedded wavebank");

        let mut silent = Vec::new();
        for (i, cue) in cues.iter().enumerate() {
            let routed = *polski_eng.sounddb.find_cue(cue.guid).unwrap_or_else(|| panic!("cue 0x{:08X} is routed", cue.guid));
            assert_eq!(routed, *cue);
            let resolved = polski_eng.resolve_cue(cue).unwrap_or_else(|e| panic!("cue 0x{:08X} resolves: {e:?}", cue.guid));
            assert_eq!(resolved, english_eng.resolve_cue(cue).unwrap(), "cue 0x{:08X} resolves as in English", cue.guid);
            for w in resolved.waves() {
                let clip = polski_eng.clip(w.wavebank, w.index).unwrap();
                assert!(!clip.samples.is_empty(), "cue 0x{:08X} wave 0x{:08X}/{} carries samples", cue.guid, w.wavebank, w.index);
                assert_eq!(clip, english_eng.clip(w.wavebank, w.index).unwrap(), "cue 0x{:08X}", cue.guid);
            }
            let seed = 0x5EED_0000 + i as u32;
            let played = render_cue(&mut polski_eng, cue.guid, seed);
            let audible = resolved.waves().any(|w| polski_eng.clip(w.wavebank, w.index).unwrap().samples.iter().any(|&v| v != 0));
            if !audible {
                silent.push(cue.guid);
            }
            assert_eq!(played.iter().any(|&v| v != 0), audible, "cue 0x{:08X} mixes audible samples exactly when its waves carry them", cue.guid);
            assert_eq!(played, render_cue(&mut english_eng, cue.guid, seed), "cue 0x{:08X} mixes as in English", cue.guid);
        }
        assert_eq!(silent.len(), 26, "the cues of vo_job_all_gonzalez, whose waves are all-zero samples");
        assert!(silent.iter().all(|g| cues.iter().any(|c| c.guid == *g && c.bank_hash == m2("vo_job_all_gonzalez"))));
    }

    /// M0219: a base language with no fonts to fork (only English ships them), and none for English.
    #[test]
    fn m0219_fires_for_a_base_without_fonts() {
        let dir = scratch("m0219");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/strings.txt"), "0x00000001 = x\n").unwrap();
        for (base, fires) in [("english", false), ("french", true)] {
            let s = named_shipment(
                &dir,
                "lang",
                &format!("  - kind: add_language\n    name: qmlang\n    display: Q\n    strings: src/strings.txt\n    base: {base}\n"),
            );
            let mut game = stack_for(&[&s]);
            let codes: Vec<&str> = lint::game_checks(&s.manifest, &mut game).iter().map(|d| d.rule.code).collect();
            assert_eq!(codes.contains(&"M0219"), fires, "{base}: {codes:?}");
        }
    }
}

// ---------------------------------------------------------------------------
// M0197 (game half) — a script name the game ships
// ---------------------------------------------------------------------------

/// The M0197 findings `game_checks` reports for a Shipment of `contributions`.
fn m0197_of(label: &str, contributions: &str) -> Vec<mercs2_quartermaster::lint::Diagnostic> {
    let dir = scratch(label);
    let s = shipment(&dir, contributions);
    mercs2_quartermaster::lint::game_checks(&s.manifest, &mut retail_game())
        .into_iter()
        .filter(|d| d.rule.code == "M0197")
        .collect()
}

/// A script of `resident` (`mrxplayer`) and one of `scripts_vz` (`wifpmcinterior`), in any case,
/// are names vz.wad carries; a script only `shell.wad` carries is found there; a novel name is quiet.
/// A novel shop module is checked the same way.
#[test]
fn m0197_refuses_a_script_name_the_game_ships() {
    use mercs2_formats::types::TYPE_ID_SCRIPT;
    for name in ["mrxplayer", "WifPmcInterior"] {
        let d = m0197_of(&format!("m0197_{name}"), &format!("  - kind: add_script\n    name: {name}\n    source: src/a.lua\n"));
        assert_eq!(d.len(), 1, "{name}: {d:?}");
        assert!(d[0].message.contains("vz.wad"), "{name}: {}", d[0].message);
        assert_eq!(d[0].severity, mercs2_quartermaster::lint::Severity::Error);
    }

    let game = retail_game();
    let shell = game.open_sibling("shell.wad").expect("shell.wad beside vz.wad");
    let h = mercs2_quartermaster::manifest::asset_hash;
    let shell_only = ["mrxgui_shellonly", "mrxguibootstrap_shellonly", "mrxutil_shell", "shellbootstrap", "mrxguishell"]
        .into_iter()
        .find(|n| shell.has_asset(h(n), TYPE_ID_SCRIPT) && !game.has_asset(h(n), TYPE_ID_SCRIPT))
        .expect("a script shell.wad carries and vz.wad does not");
    let d = m0197_of("m0197_shell", &format!("  - kind: add_script\n    name: {shell_only}\n    source: src/a.lua\n"));
    assert_eq!(d.len(), 1, "{shell_only}: {d:?}");
    assert!(d[0].message.contains("shell.wad") && !d[0].message.contains("vz.wad,"), "{}", d[0].message);

    let d = m0197_of(
        "m0197_shop",
        "  - kind: add_shop_item\n    id: my_strike\n    name: my_strike\n    icon: hud_support_airstrike\n    shops: [pmc]\n    \
         type: airstrike\n    behaviour: { module: mrxplayer, script: src/s.lua }\n",
    );
    assert_eq!(d.len(), 1, "{d:?}");
    assert!(d[0].message.starts_with("novel shop module \"mrxplayer\""), "{}", d[0].message);

    assert!(m0197_of("m0197_novel", "  - kind: add_script\n    name: qm_w2_novel_module\n    source: src/a.lua\n").is_empty());
}

/// A `-patch.wad` overlay is never read for M0197: the Shipment's own installed build carries the
/// script it mints, and a stack holding it (the Workshop's build stack holds `vz-patch.wad`) must
/// not refuse the Shipment's own name.
#[test]
fn m0197_does_not_read_the_stacks_overlays() {
    use mercs2_formats::types::TYPE_ID_SCRIPT;
    let mut game = retail_game();
    let dir = scratch("m0197_overlay");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/a.lua"), "return {}\n").unwrap();
    let s = shipment(&dir, "  - kind: add_script\n    name: qm_w2_overlay_probe\n    source: src/a.lua\n");
    let corpus = corpus_for_tests();
    let report = build::build(&s, Some(&mut game), None, None, Some(&corpus), None).expect("the add_script builds");
    let overlay = report.wad.expect("a WAD");

    let vz = game.paths()[0].to_path_buf();
    let stacked = mercs2_quartermaster::GameStack::open(&[vz, overlay]).expect("vz.wad + the build");
    let h = mercs2_quartermaster::manifest::asset_hash("qm_w2_overlay_probe");
    assert!(stacked.has_asset(h, TYPE_ID_SCRIPT), "the overlay carries the minted script");
    assert!(!stacked.base_has_asset(h, TYPE_ID_SCRIPT), "vz.wad does not");
    let mut stacked = stacked;
    let d: Vec<_> = mercs2_quartermaster::lint::game_checks(&s.manifest, &mut stacked)
        .into_iter()
        .filter(|d| d.rule.code == "M0197")
        .collect();
    assert!(d.is_empty(), "{d:?}");
}

/// The game's own WADs present beside vz.wad are found case-insensitively (`Loading.wad`,
/// `English.wad`), absent ones are not listed, and `-patch.wad` overlays never are.
#[test]
fn the_present_side_wads_are_the_games_own() {
    let game = retail_game();
    let found = game.present_side_wads().expect("the data folder lists");
    let names: Vec<String> =
        found.iter().map(|p| p.file_name().unwrap().to_string_lossy().to_ascii_lowercase()).collect();
    eprintln!("present side WADs: {names:?}");
    for want in ["shell.wad", "loading.wad", "english.wad"] {
        assert!(names.iter().any(|n| n == want), "{want} is beside vz.wad: {names:?}");
    }
    assert!(names.iter().all(|n| !n.ends_with("-patch.wad")), "{names:?}");
    let allowed: Vec<String> = mercs2_quartermaster::game::side_wad_files().iter().map(|f| f.to_ascii_lowercase()).collect();
    assert!(names.iter().all(|n| allowed.contains(n)), "{names:?} beyond {allowed:?}");
}

// ---------------------------------------------------------------------------
// M0198 — an entity key already placed; the entity file
// ---------------------------------------------------------------------------

/// A Shipment at a fresh scratch dir whose `src/e.yaml` is `entities`.
fn placement_shipment(label: &str, entities: &str, contributions: &str) -> discover::LoadedShipment {
    let dir = scratch(label);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/e.yaml"), entities).unwrap();
    shipment(&dir, contributions)
}

/// A key `layers_static`'s block places, and one no layer of the game places.
fn placed_and_free_key(game: &mut mercs2_quartermaster::GameStack) -> (u32, u32) {
    let inputs = game.layer_block("layers_static").unwrap().expect("layers_static in the stack");
    let keys = mercs2_formats::placement::entity_key_set(&inputs.block);
    let placed = *keys.iter().min().expect("layers_static places entities");
    let all = game_keys(game);
    let free = (0x7F00_0000u32..).find(|k| !all.contains_key(k)).expect("a free key");
    (placed, free)
}

/// Every key a layer of the game places, with the layer that places it.
fn game_keys(game: &mut mercs2_quartermaster::GameStack) -> std::collections::BTreeMap<u32, u32> {
    let mut out = std::collections::BTreeMap::new();
    for (layer, c) in game.layer_containers().expect("the game's layers") {
        for k in mercs2_formats::placement::entity_key_set(&c) {
            out.entry(k).or_insert(layer);
        }
    }
    out
}

/// A key some layer of the game places is M0198 for `add_placement` and `add_layer` alike, whatever
/// layer the contribution names, and blocks the build; a key no layer places is quiet. Two records
/// of one file under one key are M0198 for both kinds.
#[test]
fn m0198_refuses_a_key_already_placed() {
    use mercs2_quartermaster::lint;
    let mut game = retail_game();
    let (placed, free) = placed_and_free_key(&mut game);
    let elsewhere = {
        let in_static = mercs2_formats::placement::entity_key_set(&game.layer_block("layers_static").unwrap().unwrap().block);
        *game_keys(&mut game).keys().find(|k| !in_static.contains(k)).expect("a key placed outside layers_static")
    };
    let entity = |key: u32| format!("key: \"0x{key:08X}\"\nmodel: global_barrela\npos: [0, 0, 0]\n");
    let add = "  - kind: add_placement\n    layer: vz_state_pmccon004\n    entity: src/e.yaml\n";
    let new_layer = "  - kind: add_layer\n    name: vz_state_qm_w2_test\n    template: layers_static\n    entities: src/e.yaml\n";

    let taken = placement_shipment("m0198_taken", &entity(placed), add);
    let d = lint::placement_game_checks(&taken.manifest, &taken.root, &mut game);
    assert_eq!(d.iter().map(|d| d.rule.code).collect::<Vec<_>>(), vec!["M0198"], "{d:?}");
    assert!(d[0].message.contains(&format!("0x{placed:08X}")), "{}", d[0].message);
    match build::build(&taken, Some(&mut game), None, None, None, None) {
        Err(BuildError::Blocked(diags)) => assert!(diags.iter().any(|d| d.rule.code == "M0198"), "{diags:?}"),
        Err(e) => panic!("expected the build to block on M0198, got {e}"),
        Ok(_) => panic!("a key the layer places must not build"),
    }
    for c in [add, new_layer] {
        let s = placement_shipment("m0198_elsewhere", &entity(elsewhere), c);
        let d = lint::placement_game_checks(&s.manifest, &s.root, &mut game);
        assert_eq!(d.iter().map(|d| d.rule.code).collect::<Vec<_>>(), vec!["M0198"], "{c}: {d:?}");
        assert!(d[0].message.contains(&format!("0x{elsewhere:08X}")), "{}", d[0].message);
    }

    let fresh = placement_shipment("m0198_fresh", &entity(free), add);
    assert!(lint::placement_game_checks(&fresh.manifest, &fresh.root, &mut game).is_empty());

    let twice = format!(
        "- {{ key: \"0x{free:08X}\", model: a, pos: [0, 0, 0] }}\n- {{ key: \"0x{free:08X}\", model: b, pos: [1, 0, 0] }}\n"
    );
    for c in [add, new_layer] {
        let s = placement_shipment("m0198_twice", &twice, c);
        let d = lint::placement_game_checks(&s.manifest, &s.root, &mut game);
        assert_eq!(d.iter().map(|d| d.rule.code).collect::<Vec<_>>(), vec!["M0198"], "{c}: {d:?}");
        assert!(d[0].message.contains("two records"), "{}", d[0].message);
    }

    // Two contributions adding one key: the second is M0198, naming the first.
    let s = placement_shipment("m0198_two_adds", &entity(free), &format!("{add}{new_layer}"));
    let d = lint::placement_game_checks(&s.manifest, &s.root, &mut game);
    assert_eq!(d.iter().map(|d| (d.rule.code, d.at)).collect::<Vec<_>>(), vec![("M0198", Some(1))], "{d:?}");
    assert!(d[0].message.contains("contributions[0]"), "{}", d[0].message);
}

/// An entity file that does not parse is handled as an `edit_world` edits file is: no lint reads it
/// (the M0198 check reports nothing for it), and the build refuses it as a lowering error naming the
/// file and the reason — here the field the closed schema does not have.
#[test]
fn an_unparseable_entity_file_is_refused_by_name() {
    let mut game = retail_game();
    let bad = "key: \"0x7F000001\"\nmodel: a\nposition: [0, 0, 0]\n";
    let s = placement_shipment(
        "entity_unknown_field",
        bad,
        "  - kind: add_placement\n    layer: vz_state_pmccon004\n    entity: src/e.yaml\n",
    );
    let d = mercs2_quartermaster::lint::placement_game_checks(&s.manifest, &s.root, &mut game);
    assert!(d.is_empty(), "{d:?}");
    match build::build(&s, Some(&mut game), None, None, None, None) {
        Err(BuildError::Lower { index: 0, kind: "add_placement", message }) => {
            assert!(message.contains("e.yaml") && message.contains("unknown field `position`"), "{message}")
        }
        Err(other) => panic!("expected a lowering error naming the file, got {other}"),
        Ok(_) => panic!("an unparseable entity file must not build"),
    }
}

/// An `add_placement` with a fresh key builds, and the shipped layer block places it.
#[test]
fn an_add_placement_with_a_fresh_key_builds_and_places_it() {
    use mercs2_formats::placement_build as pb;
    use mercs2_formats::types::TYPE_HASH_LAYER;
    let mut game = retail_game();
    let (_, free) = placed_and_free_key(&mut game);
    // A layer with all three COMPs, one with no ModelName COMP (its entities take their models from
    // templates), and one of the nine with no COMP at all, named by its hash.
    for layer in ["vz_state_pmc_livedin", "vz_state_pmccon004", "0x27B1EE81"] {
        let hash = mercs2_quartermaster::manifest::asset_hash(layer);
        let (base, entry) = game.layer_by_name(layer).unwrap().unwrap_or_else(|| panic!("{layer} is a retail layer"));
        let s = placement_shipment(
            "add_placement_fresh",
            &format!("key: \"0x{free:08X}\"\nmodel: global_barrela\npos: [10, 2, 30]\nyaw: 90\n"),
            &format!("  - kind: add_placement\n    layer: \"{layer}\"\n    entity: src/e.yaml\n"),
        );
        let report = build::build(&s, Some(&mut game), None, None, None, None).unwrap_or_else(|e| panic!("{layer}: {e}"));
        let on_disk = std::fs::read(report.wad.expect("a WAD")).unwrap();
        let contents = mercs2_formats::patch_wad::read_patch_wad(&on_disk).expect("re-read the WAD");
        let built: Vec<Vec<u8>> = contents
            .blocks
            .iter()
            .map(|b| mercs2_formats::sges::decompress_sges(&b.compressed_data).expect("sges"))
            .filter(|d| pb::find_entry(d, hash, TYPE_HASH_LAYER).is_some())
            .collect();
        assert_eq!(built.len(), 1, "{layer}: one block holds the layer");
        let block = &built[0];
        // The block keeps its entries; only the layer's own container changed.
        let (n, entries) = mercs2_formats::ucfx::parse_block_entry_table(block);
        let (n0, base_entries) = mercs2_formats::ucfx::parse_block_entry_table(&base.block);
        assert_eq!(n, n0, "{layer}: the block's entry count");
        for (i, (e, b)) in entries.iter().zip(&base_entries).enumerate() {
            assert_eq!((e.name_hash, e.type_hash), (b.name_hash, b.type_hash));
            if i != entry {
                assert_eq!(
                    pb::find_entry(block, e.name_hash, e.type_hash).map(|x| x.1),
                    pb::find_entry(&base.block, b.name_hash, b.type_hash).map(|x| x.1),
                    "{layer}: entry {i} keeps its bytes"
                );
            }
        }
        let (_, container) = pb::find_entry(block, hash, TYPE_HASH_LAYER).unwrap();
        let r = pb::read_layer_records(container).unwrap_or_else(|e| panic!("{layer}: {e}"));
        let model = mercs2_quartermaster::manifest::asset_hash("global_barrela");
        assert!(r.models.contains(&(free, model)), "{layer}: the ModelName record");
        // A record that names nothing is named retail's way, "<model> 0x<key>".
        let name = r.names.iter().find(|n| n.0 == free).map(|n| n.1.as_str());
        assert_eq!(name, Some(format!("global_barrela 0x{free:08x}").as_str()), "{layer}: the Name record");
        let t = r.transforms.iter().find(|t| t.0 == free).unwrap_or_else(|| panic!("{layer}: the Transform record"));
        assert_eq!(t.1, [10.0, 2.0, 30.0]);
        assert_eq!(r.flags.iter().find(|f| f.0 == free).map(|f| f.1), Some(pb::FLGS_MODEL_PLACEMENT), "{layer}");
        // Every record the layer shipped is still there.
        let (_, shipped) = pb::find_entry(&base.block, hash, TYPE_HASH_LAYER).unwrap();
        let before = mercs2_formats::placement::entity_key_set(shipped);
        let after = mercs2_formats::placement::entity_key_set(container);
        assert!(before.iter().all(|k| after.contains(k)) && after.len() == before.len() + 1, "{layer}");
    }

    // A block path names no layer, and is refused.
    let s = placement_shipment(
        "add_placement_block_path",
        &format!("key: \"0x{free:08X}\"\nmodel: global_barrela\npos: [0, 0, 0]\n"),
        "  - kind: add_placement\n    layer: layers_static\n    entity: src/e.yaml\n",
    );
    match build::build(&s, Some(&mut game), None, None, None, None) {
        Err(BuildError::Lower { kind: "add_placement", message, .. }) => {
            assert!(message.contains("not the name of a layer"), "{message}")
        }
        Err(e) => panic!("expected the lowering to refuse a block path, got {e}"),
        Ok(_) => panic!("a block path must not build"),
    }
}

/// An `add_layer` builds the new layer beside the template's block's layers: the block gains one
/// last entry, named for the layer, holding exactly the file's entities, and every shipped entry
/// keeps its bytes.
#[test]
fn an_add_layer_is_a_new_last_entry_of_the_templates_block() {
    use mercs2_formats::placement_build as pb;
    use mercs2_formats::types::TYPE_HASH_LAYER;
    let mut game = retail_game();
    let (_, free) = placed_and_free_key(&mut game);
    let base = game.layer_block("vz_state_pmccon040").unwrap().expect("vz_state_pmccon040");
    let s = placement_shipment(
        "add_layer_new",
        &format!("- key: \"0x{free:08X}\"\n  model: global_barrela\n  pos: [1, 2, 3]\n- key: \"0x{:08X}\"\n  model: global_barrela\n  pos: [4, 5, 6]\n", free + 1),
        "  - kind: add_layer\n    name: vz_state_qm_add_layer_test\n    template: vz_state_pmccon040\n    entities: src/e.yaml\n",
    );
    let report = build::build(&s, Some(&mut game), None, None, None, None).unwrap_or_else(|e| panic!("{e}"));
    let on_disk = std::fs::read(report.wad.expect("a WAD")).unwrap();
    let contents = mercs2_formats::patch_wad::read_patch_wad(&on_disk).expect("re-read the WAD");
    let hash = mercs2_quartermaster::manifest::asset_hash("vz_state_qm_add_layer_test");
    let block = contents
        .blocks
        .iter()
        .map(|b| mercs2_formats::sges::decompress_sges(&b.compressed_data).expect("sges"))
        .find(|d| pb::find_entry(d, hash, TYPE_HASH_LAYER).is_some())
        .expect("a block holds the new layer");
    let (n, entries) = mercs2_formats::ucfx::parse_block_entry_table(&block);
    let (n0, base_entries) = mercs2_formats::ucfx::parse_block_entry_table(&base.block);
    assert_eq!(n, n0 + 1);
    assert_eq!((entries.last().unwrap().name_hash, entries.last().unwrap().type_hash), (hash, TYPE_HASH_LAYER));
    for b in &base_entries {
        assert_eq!(pb::find_entry(&block, b.name_hash, b.type_hash).map(|x| x.1), pb::find_entry(&base.block, b.name_hash, b.type_hash).map(|x| x.1));
    }
    let (_, c) = pb::find_entry(&block, hash, TYPE_HASH_LAYER).unwrap();
    let r = pb::read_layer_records(c).unwrap();
    assert_eq!(r.transforms.iter().map(|t| t.0).collect::<Vec<_>>(), [free, free + 1]);
    assert_eq!(r.models.iter().map(|m| m.0).collect::<Vec<_>>(), [free, free + 1]);
    assert!(r.flags.iter().all(|f| f.1 == pb::FLGS_MODEL_PLACEMENT) && r.flags.len() == 2);
    assert_eq!(mercs2_formats::placement::entity_key_set(c).len(), 2, "the new layer holds only the file's entities");
}

/// The Name, ModelName and Transform scaffolding is one body each across every retail layer
/// (`mercs2_probe layer-scaffold`): the game stack reads it without a disagreement.
#[test]
fn the_retail_layers_agree_on_the_placement_scaffolding() {
    let mut game = retail_game();
    let s = game.layer_scaffold().unwrap_or_else(|e| panic!("{e}"));
    for (i, comp) in mercs2_formats::placement_build::PLACEMENT_COMPS.iter().enumerate() {
        assert!(s.comps[i].0.starts_with(comp.as_bytes()), "{comp}");
    }
}

/// The length of the LOD chain `(packed_block_ref, secondary_ref)` encode: `_P000` plus every rung up
/// to the first absent one (0xFFFF), as the engine walks it.
fn chain_len(packed: u32, secondary: u32) -> usize {
    1 + [packed & 0xFFFF, secondary >> 16, secondary & 0xFFFF].iter().take_while(|&&r| r != 0xFFFF).count()
}

/// ★ Re-emitting vz's resident block keeps every row's LOD chain. Its rows name other blocks of vz.wad
/// as `_P001`..`_P003` rungs (the PMC-courtyard paving names `resident-pmcoutpost_fountain_P001`..`_P003`);
/// the re-emit carries those blocks so the writer re-points the rungs. Without them the writer sentinels
/// the rungs and the courtyard renders at its coarsest tier (seen in game, 2026-11-17).
#[test]
fn reemitted_resident_keeps_every_rows_lod_chain() {
    let mut game = retail_game();
    let loaded = build::load_script_blocks(&mut game, link::SCRIPT_BLOCKS, "test").expect("the scripts blocks load");
    let (_, resident_path) = link::SCRIPT_BLOCKS[1];
    let resident = loaded.iter().position(|lb| lb.path == resident_path).expect("the stack has vz's resident block");
    assert!(
        loaded[resident].rung_blocks.iter().any(|b| b.path_string.to_lowercase().contains("resident-pmcoutpost_fountain_p003")),
        "the fountain rungs are carried: {:?}",
        loaded[resident].rung_blocks.iter().map(|b| &b.path_string).collect::<Vec<_>>()
    );

    let blocks = build::script_patch_blocks(&loaded, &std::collections::BTreeSet::from([resident]), "test").expect("re-emits");
    let wad = mercs2_formats::patch_wad::build_patch_wad_multi(&blocks, 0, &mercs2_formats::patch_wad::FFCS_CERT_BLOB).expect("assembles");
    let read = mercs2_formats::patch_wad::read_patch_wad(&wad).expect("reads back");
    let emitted = read.blocks.iter().find(|b| b.path_string == resident_path).expect("the resident block ships");

    let mut checked = 0;
    for row in &emitted.aset_entries {
        let &(packed, secondary, _) = loaded[resident].rows.get(&row.asset_hash).expect("every emitted row is a base row");
        assert_eq!(
            chain_len(row.u32_2, row.u32_1),
            chain_len(packed, secondary),
            "0x{:08X} keeps its LOD chain",
            row.asset_hash
        );
        checked += 1;
    }
    // One row per block entry (`rows` is keyed by hash, and two resident entries share one).
    assert_eq!(checked, loaded[resident].block.entries.len(), "a row for every entry is emitted");
    let deep = loaded[resident].rows.values().filter(|&&(p, s, _)| chain_len(p, s) > 1).count();
    assert!(deep >= 10, "vz's resident has multi-rung rows to keep ({deep})");
}

/// ★ The load plan promises exactly the blocks the link carries as LOD rungs: `linked_rung_paths`,
/// which `link_block_paths` lists, names the blocks `load_script_blocks` carries with `vz.wad`'s
/// scripts blocks and `shell.wad`'s.
#[test]
fn the_plan_promises_the_rungs_the_link_carries() {
    let mut game = retail_game();
    let mut promised = build::linked_rung_paths(&game).expect("the rungs");
    let mut shell = game.open_sibling("shell.wad").expect("shell.wad");
    let vz = build::load_script_blocks(&mut game, link::SCRIPT_BLOCKS, "test").expect("vz's scripts blocks");
    let front = build::load_script_blocks(&mut shell, link::SHELL_SCRIPT_BLOCKS, "test").expect("shell's scripts block");
    let mut carried: Vec<String> = Vec::new();
    for b in vz.iter().chain(&front).flat_map(|lb| &lb.rung_blocks) {
        if !carried.contains(&b.path_string) {
            carried.push(b.path_string.clone());
        }
    }
    assert!(!carried.is_empty(), "the scripts blocks carry rungs");
    promised.sort();
    carried.sort();
    assert_eq!(promised, carried);
}

/// ★ A Shipment's overlay and the link WAD never ship the same block once a deploy drops the plan's
/// `link_block_paths` from the overlay (the Modkit's collapse): `add_outfit` re-emits vz's resident
/// block with its LOD rungs in its own build, and the link re-emits them too. A block in both would
/// be one group partly overriding another, which the deploy refuses.
#[test]
fn an_overlay_and_the_link_share_no_block_after_the_deploy_drops_the_promised_ones() {
    let mut game = retail_game();
    let corpus = corpus_for_tests();
    let dir = scratch("overlay_link_disjoint");
    std::fs::create_dir_all(dir.join("s/src")).unwrap();
    std::fs::write(dir.join("s/src/sean.glb"), cube_glb()).unwrap();
    let s = shipment(
        &dir.join("s"),
        "  - kind: add_outfit\n    name: qm_sean_devlin\n    slug: SeanDevlin\n\
         \x20   display: Sean Devlin\n    wearer: mattias\n    model: src/sean.glb\n\
         \x20   donor: pmc_hum_mattias\n",
    );
    let built = build::build(&s, Some(&mut game), None, Some(&dir.join("build")), Some(&corpus), None).expect("builds");
    let ids = arg_ids(1);
    let linked = build::link_installed(&request(&[&s], &ids), &mut game, &corpus, &dir.join("link"), None).expect("links");

    let paths = |wad: &Path| -> Vec<String> {
        let bytes = std::fs::read(wad).unwrap();
        mercs2_formats::patch_wad::read_patch_wad(&bytes).expect("re-read").blocks.into_iter().map(|b| b.path_string).collect()
    };
    let promised = &linked.plan.link_block_paths;
    let kept: Vec<String> = paths(built.wad.as_ref().expect("an overlay"))
        .into_iter()
        .filter(|p| !promised.iter().any(|q| q.eq_ignore_ascii_case(p)))
        .collect();
    let link_wad = paths(linked.wad.as_ref().expect("a link WAD"));
    let rungs = resident_rungs(&mut game);
    for r in &rungs {
        assert!(link_wad.contains(r), "the link carries {r}");
    }
    assert!(!kept.is_empty(), "the overlay keeps its model block");
    for p in &kept {
        assert!(!link_wad.iter().any(|l| l.eq_ignore_ascii_case(p)), "{p} ships in the overlay after the deploy drops the promised blocks, and in the link WAD");
    }
}

/// `layer` names a layer or a block in full: part of a name is no name.
#[test]
fn a_layer_or_block_is_named_in_full() {
    let mut game = retail_game();
    let by_layer = game.layer_block("vz_merida_tiny").unwrap().expect("a layer of layers_static");
    let by_block = game.layer_block("LAYERS_STATIC").unwrap().expect("the block, in any case");
    assert_eq!((by_layer.block_index, by_layer.path.clone()), (by_block.block_index, by_block.path));
    assert!(game.layer_block("vz_state_pmccon00").unwrap().is_none(), "part of vz_state_pmccon004");
    assert!(game.layer_block("layers_stat").unwrap().is_none(), "part of layers_static");
}
