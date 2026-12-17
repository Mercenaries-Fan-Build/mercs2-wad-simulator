//! `qm` CLI tests that need the retail game stack, exercised as a subprocess.
//!
//! `qm build` and `qm link` open the game stack, so these are game-gated: built by the `retail`
//! feature (`cargo xtask retail-test`), they read the retail vz.wad named by the repo-root
//! `.mercs2-local.toml`, fail if it is absent, and hand it to `qm` explicitly with `--game` — never
//! through `qm`'s own discovery. The hermetic CLI tests are in `cli.rs`.

mod common {
    pub mod cli;
}

use common::cli::{code, fixture, link, qm, read_json, scratch, shipment, EXIT_FINDINGS};
use std::path::{Path, PathBuf};

/// The retail `vz.wad` the repo-root `.mercs2-local.toml` names; panics when it cannot.
fn retail_vz_wad() -> PathBuf {
    mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|e| panic!("{e}"))
}

// ---------------------------------------------------------------------------
// The real build, through the CLI
// ---------------------------------------------------------------------------

fn solid_png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&vec![0x80u8; (width * height * 4) as usize])
            .unwrap();
    }
    out
}

/// `qm build` produces a real overlay WAD against the retail stack.
#[test]
fn build_emits_a_wad_and_its_digest() {
    let vz = retail_vz_wad();
    // Dimensions must match the target: a replacement is same-hash and fully resident, so a
    // mismatch is a legitimate hard error rather than something to paper over.
    let hash = mercs2_formats::hash::pandemic_hash_m2("al_hum_boss_ub");
    let (w, h) = target_dimensions(&vz, hash);

    let dir = scratch("realbuild");
    std::fs::write(dir.join("src/t.png"), solid_png(w, h)).unwrap();
    let s = shipment(
        &dir,
        "  - kind: replace_texture
    target: al_hum_boss_ub
    image: src/t.png
",
    );
    let out_dir = dir.join("out");
    let out = qm(&[
        "build",
        s.to_str().unwrap(),
        "--game",
        vz.to_str().unwrap(),
        "--out",
        out_dir.to_str().unwrap(),
    ]);
    assert_eq!(
        code(&out),
        0,
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let wad = out_dir.join("cli-test.wad");
    assert!(wad.is_file(), "the WAD must be on disk");

    // Verified BY HASH: the recorded digest must be the digest of what was written.
    let recorded = std::fs::read_to_string(out_dir.join("cli-test.wad.sha256")).unwrap();
    let actual = mercs2_quartermaster::sha256_hex(&std::fs::read(&wad).unwrap());
    assert!(
        recorded.starts_with(&actual),
        "recorded {recorded:?} does not match the file's {actual}"
    );

    // The placement record is what makes a deploy reversible.
    assert!(out_dir.join("placement.json").is_file());
    assert!(out_dir.join("build.log").is_file());
}

// ---------------------------------------------------------------------------
// The field guide's example
// ---------------------------------------------------------------------------

/// The fenced blocks of `section` (a `### ` heading's text) of `text`: language and body, in order.
fn fences(text: &str, section: &str) -> Vec<(String, String)> {
    let heading = format!("### {section}");
    let mut lines = text.lines().skip_while(|l| *l != heading);
    assert!(lines.next().is_some(), "no heading {heading:?}");
    let mut out = Vec::new();
    let mut open: Option<(String, String)> = None;
    for line in lines {
        match &mut open {
            Some(_) if line == "```" => out.extend(open.take()),
            Some((_, body)) => {
                body.push_str(line);
                body.push('\n');
            }
            None if line.starts_with("### ") => break,
            None => open = line.strip_prefix("```").map(|lang| (lang.to_string(), String::new())),
        }
    }
    assert!(open.is_none(), "{heading:?} has an unclosed fence");
    out
}

/// A one-metre box as a `.glb` with its own faces, normals and UVs, whose glTF JSON holds the members of
/// `json` (`"materials": [...]`).
fn box_glb(json: &str) -> Vec<u8> {
    let (mut pos, mut nrm, mut uv, mut idx) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for axis in 0..3 {
        for sign in [-1.0f32, 1.0] {
            let first = (pos.len() / 12) as u16;
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            for (a, b) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let (mut p, mut n) = ([0.0f32; 3], [0.0f32; 3]);
                p[axis] = 0.5 * sign;
                p[u] = 0.5 * a * sign;
                p[v] = 0.5 * b;
                p[1] += 0.5;
                n[axis] = sign;
                pos.extend(p.iter().flat_map(|f| f.to_le_bytes()));
                nrm.extend(n.iter().flat_map(|f| f.to_le_bytes()));
                uv.extend([(a + 1.0) / 2.0, (b + 1.0) / 2.0].iter().flat_map(|f| f.to_le_bytes()));
            }
            idx.extend([0u16, 1, 2, 0, 2, 3].iter().flat_map(|i| (first + i).to_le_bytes()));
        }
    }
    let views: Vec<(usize, usize)> = [&pos, &nrm, &uv, &idx]
        .iter()
        .scan(0, |at, b| {
            let view = (*at, b.len());
            *at += b.len();
            Some(view)
        })
        .collect();
    let bin: Vec<u8> = [pos, nrm, uv, idx].concat();
    let mut gltf: serde_json::Value = serde_json::from_str(&format!("{{{json}}}")).unwrap_or_else(|e| panic!("{json}: {e}"));
    let views: Vec<_> = views.iter().map(|(at, len)| serde_json::json!({ "buffer": 0, "byteOffset": at, "byteLength": len })).collect();
    gltf["asset"] = serde_json::json!({ "version": "2.0" });
    gltf["scenes"] = serde_json::json!([{ "nodes": [0] }]);
    gltf["nodes"] = serde_json::json!([{ "mesh": 0 }]);
    gltf["meshes"] = serde_json::json!([{ "primitives": [{
        "attributes": { "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2 }, "indices": 3, "material": 0
    }] }]);
    gltf["buffers"] = serde_json::json!([{ "byteLength": bin.len() }]);
    gltf["bufferViews"] = views.into();
    gltf["accessors"] = serde_json::json!([
        { "bufferView": 0, "componentType": 5126, "count": 24, "type": "VEC3", "min": [-0.5, 0.0, -0.5], "max": [0.5, 1.0, 0.5] },
        { "bufferView": 1, "componentType": 5126, "count": 24, "type": "VEC3" },
        { "bufferView": 2, "componentType": 5126, "count": 24, "type": "VEC2" },
        { "bufferView": 3, "componentType": 5123, "count": 36, "type": "SCALAR" },
    ]);
    let mut text = serde_json::to_vec(&gltf).unwrap();
    text.resize(text.len().next_multiple_of(4), b' ');
    let mut out = b"glTF".to_vec();
    for word in [2, (12 + 8 + text.len() + 8 + bin.len()) as u32, text.len() as u32] {
        out.extend(word.to_le_bytes());
    }
    out.extend(b"JSON");
    out.extend(&text);
    out.extend((bin.len() as u32).to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(&bin);
    out
}

/// Every string of `value`, at any depth.
fn strings(value: &serde_norway::Value) -> Vec<&str> {
    match value {
        serde_norway::Value::String(s) => vec![s],
        serde_norway::Value::Sequence(items) => items.iter().flat_map(strings).collect(),
        serde_norway::Value::Mapping(map) => map.values().flat_map(strings).collect(),
        _ => Vec::new(),
    }
}

/// ★ The Shipment `docs/modding/field_guide.md` shows lints and builds as written. Its YAML is written to
/// the path each fence's first line names, its one JSON fence goes into the model, and every other file
/// the manifest names is made: a box for a `.glb`, a solid image for a `.png`.
#[test]
fn the_field_guide_example_builds() {
    let vz = retail_vz_wad();
    let guide = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/modding/field_guide.md");
    let text = std::fs::read_to_string(&guide).unwrap_or_else(|e| panic!("{}: {e}", guide.display()));
    let fences = fences(&text, "Package it as a Shipment");
    let of = |lang: &str| fences.iter().filter(|(l, _)| l == lang).map(|(_, b)| b.as_str()).collect::<Vec<_>>();

    let root = scratch("field-guide").join("my-crate");
    std::fs::create_dir_all(root.join("src")).unwrap();
    for body in of("yaml") {
        let first = body.lines().next().unwrap_or_default();
        let path = first.strip_prefix("# my-crate/").unwrap_or_else(|| panic!("the fence starts {first:?}, not with its file's path"));
        std::fs::write(root.join(path), body).unwrap();
    }
    let [json] = of("json")[..] else { panic!("the example has {} json fences, not 1", of("json").len()) };
    let manifest = std::fs::read_to_string(root.join("manifest.yaml")).expect("a fence for manifest.yaml");
    let manifest: serde_norway::Value = serde_norway::from_str(&manifest).expect("the manifest is YAML");
    for file in strings(&manifest).into_iter().filter(|s| s.starts_with("src/")) {
        let path = root.join(file);
        match path.extension().and_then(|e| e.to_str()) {
            Some("glb") => std::fs::write(&path, box_glb(json)).unwrap(),
            Some("png") => std::fs::write(&path, solid_png(64, 64)).unwrap(),
            _ => assert!(path.is_file(), "the example names {file} and no fence gives it"),
        }
    }

    let shipment = root.to_str().unwrap();
    let vz = vz.to_str().unwrap();
    for args in [vec!["lint", shipment], vec!["lint", shipment, "--with-game", "--game", vz], vec!["build", shipment, "--game", vz]] {
        let out = qm(&args);
        assert_eq!(
            code(&out),
            0,
            "qm {}\nstdout: {}\nstderr: {}",
            args[0],
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert!(root.join("_build/my-crate.wad").is_file(), "the WAD the guide names is written");
}

/// The target texture's real dimensions in the retail stack.
fn target_dimensions(vz: &Path, hash: u32) -> (u32, u32) {
    let mut stack = mercs2_quartermaster::GameStack::open(&[vz.to_path_buf()])
        .unwrap_or_else(|e| panic!("open the game stack {}: {e}", vz.display()));
    let tex = stack
        .texture(hash)
        .unwrap_or_else(|| panic!("texture 0x{hash:08X} is not in {}", vz.display()));
    (tex.width, tex.height)
}

// ---------------------------------------------------------------------------
// qm lint --with-game
// ---------------------------------------------------------------------------

/// `qm lint --with-game` runs M0197's game half and M0198: an `add_script` named like the resident
/// `mrxplayer` and an `add_placement` key `layers_static`'s block already places are findings, exit 1.
#[test]
fn lint_with_game_reports_a_taken_script_name_and_entity_key() {
    let vz = retail_vz_wad();
    let mut stack = mercs2_quartermaster::GameStack::open(std::slice::from_ref(&vz)).expect("the game stack");
    let block = stack.layer_block("layers_static").unwrap().expect("layers_static").block;
    let placed = *mercs2_formats::placement::entity_key_set(&block).iter().min().expect("a placed key");

    let dir = scratch("lint-with-game");
    std::fs::write(dir.join("src/a.lua"), "return {}\n").unwrap();
    std::fs::write(dir.join("src/e.yaml"), format!("key: \"0x{placed:08X}\"\nmodel: global_barrela\npos: [0, 0, 0]\n")).unwrap();
    let s = shipment(
        &dir,
        "  - kind: add_script\n    name: mrxplayer\n    source: src/a.lua\n  \
         - kind: add_placement\n    layer: vz_state_pmccon004\n    entity: src/e.yaml\n",
    );
    let out = qm(&["lint", s.to_str().unwrap(), "--with-game", "--game", vz.to_str().unwrap()]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code(&out), EXIT_FINDINGS, "stderr: {stderr}");
    assert!(stderr.contains("M0197") && stderr.contains("M0198"), "{stderr}");
}

// ---------------------------------------------------------------------------
// qm extract-tiny
// ---------------------------------------------------------------------------

/// `qm extract-tiny` writes the stand-in's model under `<out>/src/`; run again, it refuses the file
/// now there (exit 2) and leaves it as it is.
#[test]
fn extract_tiny_never_writes_over_a_file() {
    let vz = retail_vz_wad();
    let dir = scratch("extract-tiny");
    let model = "vz_state_pmc_pristine_tinygeometry_tgr15_tgc33_0x00143d9d";
    let args = ["extract-tiny", model, "--out", dir.to_str().unwrap(), "--game", vz.to_str().unwrap()];
    let out = qm(&args);
    assert_eq!(code(&out), 0, "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let glb = dir.join(format!("src/{model}.glb"));
    assert!(std::fs::metadata(&glb).is_ok_and(|m| m.len() > 0), "{}", glb.display());
    std::fs::write(&glb, b"by hand").unwrap();
    let again = qm(&args);
    let stderr = String::from_utf8_lossy(&again.stderr);
    assert_eq!(code(&again), 2, "stderr: {stderr}");
    assert!(stderr.contains("exists; it is left as it is"), "{stderr}");
    assert_eq!(std::fs::read(&glb).unwrap(), b"by hand");
}

// ---------------------------------------------------------------------------
// qm build's default output
// ---------------------------------------------------------------------------

/// With no `--out`, `qm build` writes under `<shipment>/_build`. `qm build` needs a game stack.
#[test]
fn build_default_out_is_root_underscore_build() {
    let vz = retail_vz_wad();
    let dir = scratch("default-out");
    std::fs::write(dir.join("src/cli-test.ini"), b"[x]\n").unwrap();
    let s = shipment(&dir, "  - kind: place_file\n    file: src/cli-test.ini\n    dest: scripts\n");
    let out = qm(&["build", s.to_str().unwrap(), "--game", vz.to_str().unwrap()]);
    assert_eq!(code(&out), 0, "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(dir.join("_build/placement.json").is_file());
    assert!(dir.join("_build/scripts/cli-test.ini").is_file());
    assert!(!dir.join("build").exists(), "the old default is not written");
}

// ---------------------------------------------------------------------------
// `qm link` — exit codes and the plan file
// ---------------------------------------------------------------------------

/// The names in a directory, sorted.
fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_unstable();
    names
}

/// Exit 1: the set's load plan is not ok (`dup-runtime` and `m2-sdk` both ship `m2-sdk.dll`:
/// M0162 and M0207). The plan is written and is the explanation; nothing else is — no link WAD, no
/// placement record.
///
/// `qm link` opens the game stack before it plans. The corpus only has to be a directory: a plan
/// that is not ok never reaches the linker.
#[test]
fn link_plan_not_ok_exits_1_writes_the_plan_and_links_nothing() {
    let vz = retail_vz_wad();
    let dir = scratch("ln-not-ok");
    let out = dir.join("out");
    let o = link(
        &[
            "--request",
            &fixture("request.dup-runtime.json"),
            "--game",
            vz.to_str().unwrap(),
            "--corpus",
            dir.join("src").to_str().unwrap(),
        ],
        &out,
    );
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert_eq!(code(&o), EXIT_FINDINGS, "stderr: {stderr}");
    assert!(stderr.contains("M0207"), "{stderr}");
    let plan = read_json(&out.join("load-plan.json"));
    assert_eq!(plan["ok"], false);
    assert_eq!(plan["producer"], "link");
    assert_eq!(listing(&out), ["load-plan.json"], "only the plan is written");
}

/// Exit 0: an ok plan. `m2-sdk` touches no script and no string table, yet the link still splices
/// qm's hook dispatcher, loader entries and core hooks onto their hosts (W-a), needing no corpus: the
/// plan, the link WAD, the shell patch with the front end's hooks and their placements are written.
///
/// Needs a game stack for the same reason as the exit-1 case.
#[test]
fn link_ok_plan_exits_0_and_writes_the_plan() {
    let vz = retail_vz_wad();
    let dir = scratch("ln-ok");
    let out = dir.join("out");
    let o = link(
        &[
            &fixture("shipments/m2-sdk"),
            "--game",
            vz.to_str().unwrap(),
            "--corpus",
            dir.join("src").to_str().unwrap(),
        ],
        &out,
    );
    assert_eq!(code(&o), 0, "stderr: {}", String::from_utf8_lossy(&o.stderr));
    let stdout = String::from_utf8_lossy(&o.stdout);
    for host in ["vz", "mrxsoundbootstrap", "shellbootstrap", "mrxsound"] {
        assert!(stdout.contains(&format!("linked {host} in")), "{host}: {stdout}");
    }
    assert!(stdout.contains("quartermaster-modloader"), "{stdout}");
    let plan = read_json(&out.join("load-plan.json"));
    assert_eq!(plan["ok"], true);
    assert_eq!(plan["producer"], "link");
    let placement = read_json(&out.join("placement.json"));
    let placed = placement["placements"].as_array().expect("placements array");
    assert_eq!(placed.len(), 3, "the link overlay, the shell patch and the load plan: {placed:?}");
    assert_eq!(
        listing(&out),
        ["load-plan.json", "placement.json", "scripts", "zz-quartermaster-link.shell-patch.wad", "zz-quartermaster-link.wad"],
        "the link WAD, the shell patch, and the plan's game-folder copy under scripts/"
    );
    assert_eq!(listing(&out.join("scripts")), ["load-plan.json"]);
    assert_eq!(
        std::fs::read(out.join("scripts/load-plan.json")).unwrap(),
        std::fs::read(out.join("load-plan.json")).unwrap(),
        "the game folder gets the plan qm wrote"
    );
}

// ---------------------------------------------------------------------------
// `qm link` — the front end's sound loader
// ---------------------------------------------------------------------------

/// A PCM16 mono WAV of `samples`.
fn wav(samples: &[i16]) -> Vec<u8> {
    let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&22050u32.to_le_bytes());
    out.extend_from_slice(&44100u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    out
}

/// A Shipment named `name` at `dir` replacing `cue` of `ui_hud` with a short WAV.
fn ui_hud_override(dir: &Path, name: &str, cue: &str) -> PathBuf {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/new.wav"), wav(&[3; 200])).unwrap();
    std::fs::write(
        dir.join("manifest.yaml"),
        format!(
            "format: 2\nshipment: {{ name: {name}, version: 1.0.0, target: retail }}\ncontributions:\n  - kind: replace_sound_cue\n    bank: ui_hud\n    category: ui\n    cue:\n      name: {cue}\n      wave: src/new.wav\n      group_gain_db: 0\n      cue_gain_db: 0\n      pitch_semitones: 0\n      positional: false\n      min_distance: 1\n      max_distance: 2\n      distance_exponent: 1\n      doppler_scale: 1\n      start_limit: 0\n      sound_id: 0\n      priority: 1\n      group_20: 1\n      cue_16: 0\n      clip_hash: 0\n"
        ),
    )
    .unwrap();
    dir.to_path_buf()
}

/// ★ Two Shipments overriding `ui_hud` cues link, through the CLI, into ONE front-end scripts block
/// in the link's shell patch: its `qm_shell_modloader` loads both override wavebanks, in the plan's
/// order (the request order here, which the names sort against), and the plan lists the block.
#[test]
fn link_puts_both_front_end_loads_in_one_shell_block_in_plan_order() {
    let vz = retail_vz_wad();
    let dir = scratch("ln-front-end");
    let zeta = ui_hud_override(&dir.join("zeta"), "zeta-sound", "ui_PDA_Open_01_st");
    let alpha = ui_hud_override(&dir.join("alpha"), "alpha-sound", "ui_PDA_Accept");
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mercs2_script/corpus/mercs2-luacd/src");
    let out = dir.join("out");
    let o = link(
        &[
            zeta.to_str().unwrap(),
            alpha.to_str().unwrap(),
            "--game",
            vz.to_str().unwrap(),
            "--corpus",
            corpus.to_str().unwrap(),
        ],
        &out,
    );
    assert_eq!(code(&o), 0, "stdout: {}\nstderr: {}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let plan = read_json(&out.join("load-plan.json"));
    assert_eq!(plan["order"].as_array().unwrap().len(), 2);
    assert!(plan["link_block_paths"].as_array().unwrap().iter().any(|p| p == "blocks\\Shell\\resident_P000_Q3.block"));

    let wad = std::fs::read(out.join(mercs2_quartermaster::build::LINK_SHELL_PATCH_NAME)).expect("the link's shell patch");
    let blocks = mercs2_formats::patch_wad::read_patch_wad(&wad).expect("re-read").blocks;
    let scripts: Vec<_> = blocks.iter().filter(|b| b.path_string == "blocks\\Shell\\resident_P000_Q3.block").collect();
    assert_eq!(scripts.len(), 1, "one front-end scripts block");
    let dec = mercs2_formats::sges::decompress_sges(&scripts[0].compressed_data).unwrap();
    let block = mercs2_formats::scripts_block::ScriptsBlock::parse(&dec).unwrap();
    block.verify_csums().expect("every CSUM verifies");
    let loader = block.extract_lua(block.find_script_by_name("qm_shell_modloader").expect("the loader")).unwrap();
    let at = |needle: &str| loader.windows(needle.len()).position(|w| w == needle.as_bytes());
    let (z, a) = (at("qm_zeta-sound_ui_hud").expect("zeta's load"), at("qm_alpha-sound_ui_hud").expect("alpha's load"));
    assert!(z < a, "the plan's order: zeta, then alpha");
}
