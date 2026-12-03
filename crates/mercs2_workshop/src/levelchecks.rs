//! The Level page's Checks board (`docs/modernization/workshop_pages/level_editor.md`, Checks and
//! budgets): what the level holds that the game may not take, and how near it is to the game's limits.
//! Each count is read from the level; each limit cites where the game sets it.

use mercs2_engine::layers::Lifecycle;

use crate::app::commafy as commas;
use crate::gui::theme;
use crate::levelmap::{Density, BLOCK_ROWS};
use crate::levelpage::{LevelAct, Page};

/// Blocks of the hibernation grid's pool: `push 4000; push 0x1F0` at `0x4F217F`, the limit word at
/// `0xDD5768`. One cursor (`0x1175DE0`) hands out the cells' blocks and the chained ones: 3,154 = 1,024 +
/// 2,130 in the mid-mission capture of 2026-10-21. The game livelocked at cursor 4,003.
pub const GRID_POOL: usize = 4000;
/// Cells of the grid, each with a block of its own.
pub const GRID_CELLS: usize = 1024;

/// The mid-mission capture's ECS containers, as `mercs2_probe dump-containers` prints them
/// (`data/README.md`, Pool counts).
pub const POOLS_CAPTURE: &str = include_str!("../data/pools_mid_mission.txt");

/// One ECS container: its rows in the capture, and the `cdbsizes.ini` presize for it, a tick the pool
/// grows past (no refusal path), not a limit.
#[derive(Clone, Debug, PartialEq)]
pub struct PoolRow {
    pub name: String,
    pub capture: u64,
    pub presize: Option<u32>,
}

/// Every container of `capture` (`dump-containers` rows, after its header line) with its presize from
/// `cdbsizes` (the game's `data/cdbsizes.ini`). A row that does not read is an error.
pub fn pools(capture: &str, cdbsizes: &str) -> Result<Vec<PoolRow>, String> {
    let mut budgets = mercs2_core::registry::ComponentRegistry::new();
    if budgets.load_budgets(cdbsizes) == 0 {
        return Err("cdbsizes.ini has no [presize] rows".into());
    }
    let mut out = Vec::new();
    for (i, line) in capture.lines().enumerate().skip(1) {
        let t: Vec<&str> = line.split_whitespace().collect();
        let ok = t.len() >= 11 && t[2] == "id" && t[4] == "count" && t[6] == "stride" && t[8] == "per_page";
        let count = t.get(5).and_then(|c| c.parse::<u64>().ok());
        let (true, Some(capture)) = (ok, count) else {
            return Err(format!("pool capture line {}: {line:?} is not a dump-containers row", i + 1));
        };
        let name = t[10..].join(" ");
        out.push(PoolRow { presize: budgets.budget_for(&name), name, capture });
    }
    Ok(out)
}

/// The chained blocks a state's cells need: each cell past its first 32 rows takes another per 32.
pub fn chains(d: &Density) -> usize {
    d.cells.iter().map(|&n| (n as usize).div_ceil(BLOCK_ROWS as usize).saturating_sub(1)).sum()
}

/// What the draft's own checks find: qm's lint of the item, a key it adds outside its number's range,
/// and a moved entity whose swap partner (`map`, within 5 cm in another layer) stays behind. Each row
/// with whether it is an error.
pub fn draft_rows(d: &crate::leveldraft::Info, map: Option<&crate::levelmap::MapData>) -> Vec<(bool, String)> {
    use mercs2_formats::hash::pandemic_hash_m2;
    use mercs2_quartermaster::manifest::bare_hash;
    let mut out: Vec<(bool, String)> = d.lint.iter().map(|(code, msg, err)| (*err, format!("{code}: {msg}"))).collect();
    let added: Vec<u32> = d.changes.iter().filter(|c| c.added).filter_map(|c| bare_hash(&c.edit.entity)).collect();
    match d.number {
        Some(n) => {
            let range = crate::depot::key_range(n);
            out.extend(added.iter().filter(|k| !range.contains(k)).map(|k| {
                (true, format!("0x{k:08X} is outside item {n}'s keys, 0x{:08X} to 0x{:08X}", range.start(), range.end()))
            }));
        }
        None if !added.is_empty() => out.push((true, format!("the item adds {} entities and has no number", added.len()))),
        None => {}
    }
    if let Some(m) = map {
        let moved: Vec<(u32, u32)> = d
            .changes
            .iter()
            .filter(|c| !c.added && c.edit.pos.is_some())
            .filter_map(|c| Some((pandemic_hash_m2(&c.layer), bare_hash(&c.edit.entity)?)))
            .collect();
        for (layer, key) in &moved {
            for (pl, p) in m.partners(*layer, *key) {
                if !moved.contains(&(pl, p.key)) {
                    out.push((false, format!("0x{key:08X} moved without its swap partner 0x{:08X}", p.key)));
                }
            }
        }
    }
    out
}

/// A bar of `n` of `of`, red past it.
fn bar(ui: &mut egui::Ui, n: usize, of: usize) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 2.0, theme::G0);
    let f = (n as f32 / of.max(1) as f32).min(1.0);
    let color = if n > of { theme::BAD } else { theme::BRASS };
    p.rect_filled(egui::Rect::from_min_size(rect.min, egui::vec2(rect.width() * f, rect.height())), 2.0, color);
}

fn list(ui: &mut egui::Ui, id: &str, rows: &[String]) {
    egui::CollapsingHeader::new(egui::RichText::new(format!("{} rows", rows.len())).color(theme::DIM)).id_salt(id).show(ui, |ui| {
        theme::scroll_vertical().id_salt(id).max_height(220.0).show(ui, |ui| {
            for r in rows {
                ui.add(egui::Label::new(egui::RichText::new(r).small()).truncate());
            }
        });
    });
}

/// The board, filling `ui`.
pub fn center(ui: &mut egui::Ui, page: &Page) -> Vec<LevelAct> {
    let mut acts = Vec::new();
    ui.painter().rect_filled(ui.available_rect_before_wrap(), 0.0, theme::G0);
    let Some(Ok(c)) = page.catalog() else { return acts };
    let map = page.map().and_then(Result::ok);
    egui::Frame::NONE.inner_margin(egui::Margin::same(12)).show(ui, |ui| {
        if ui.button("Re-check").on_hover_text("Read the level's archives and scripts again").clicked() {
            acts.push(LevelAct::Recheck);
        }
        ui.add_space(6.0);
        ui.columns(2, |cols| {
            let (l, r) = cols.split_at_mut(1);
            theme::scroll_vertical().id_salt("checks_left").auto_shrink([false, false]).show(&mut l[0], |ui| {
                match &page.draft {
                    None => {
                        theme::card(ui, "My draft", None, |ui| {
                            ui.label(egui::RichText::new("No World edit item: choose one on the Draft board").color(theme::DIM));
                        });
                    }
                    Some(Err(e)) => {
                        theme::card(ui, "My draft", None, |ui| {
                            ui.label(egui::RichText::new(e).color(theme::BAD));
                        });
                    }
                    Some(Ok(d)) => {
                        let rows = draft_rows(d, map);
                        let errors = rows.iter().filter(|r| r.0).count();
                        theme::card(ui, "My draft", Some(&format!("{} changes", d.changes.len())), |ui| {
                            if rows.is_empty() {
                                ui.label(egui::RichText::new("qm's lint, the key range and the swap partners find nothing").color(theme::DIM));
                            }
                            for (error, row) in &rows {
                                ui.add(egui::Label::new(egui::RichText::new(row).small().color(if *error { theme::BAD } else { theme::BRASS })).wrap());
                            }
                            if errors > 0 {
                                theme::kv(ui, "errors", egui::RichText::new(errors.to_string()).color(theme::BAD));
                            }
                        });
                    }
                }
                theme::card(ui, "Names with no layer", Some(&c.no_layer.len().to_string()), |ui| {
                    ui.label(egui::RichText::new("Layer names the scripts use; _AddRequest culls each by Pg.AssetExists").color(theme::DIM));
                    let tg = c.no_layer.iter().filter(|(n, _)| n.to_ascii_lowercase().ends_with("_tg")).count();
                    theme::kv(ui, "stand-in pair names (_tg)", egui::RichText::new(tg.to_string()));
                    list(ui, "no_layer", &c.no_layer.iter().map(|(n, w)| format!("{n} · {w}")).collect::<Vec<_>>());
                });
                let unrequested = c.layers.iter().filter(|l| l.lifecycle == Lifecycle::Unrequested).count();
                theme::card(ui, "Layers with no Lua request", Some(&unrequested.to_string()), |ui| {
                    ui.label(egui::RichText::new("No literal or built name in the scripts; it does not mean the layer never loads").color(theme::DIM));
                    if ui.button("Show them").clicked() {
                        acts.push(LevelAct::ShowLifecycle(Lifecycle::Unrequested));
                    }
                });
                theme::card(ui, "Slot and suffix disagree", Some(&c.disagree.len().to_string()), |ui| {
                    ui.label(egui::RichText::new("The slot decides the role").color(theme::DIM));
                    list(ui, "disagree", &c.disagree.iter().map(|(n, s, x)| format!("{n} · slot {s}, name {x}")).collect::<Vec<_>>());
                });
                if let Some(m) = map {
                    theme::card(ui, "Links on a child twice", Some(&m.checks.links_twice.len().to_string()), |ui| {
                        ui.label(egui::RichText::new("Two placed PhysicalLink records name one child; the last wins").color(theme::DIM));
                        list(ui, "links", &m.checks.links_twice.iter().map(|(l, k, n)| format!("{l} · 0x{k:08X} × {n}")).collect::<Vec<_>>());
                    });
                    theme::card(ui, "Template models in no archive", Some(&format!("{} of {}", m.checks.missing_models.len(), m.checks.models)), |ui| {
                        list(ui, "models", &m.checks.missing_models.iter().map(|h| format!("0x{h:08X}")).collect::<Vec<_>>());
                    });
                }
            });
            let ui = &mut r[0];
            if let (Some(m), Some((d, state))) = (map, page.density_shown()) {
                let chained = chains(d);
                theme::card(ui, "Grid blocks", Some(state), |ui| {
                    if let Some(Ok(d)) = &page.draft {
                        let mut on = page.add_draft;
                        let added = d.changes.iter().filter(|c| c.added).count();
                        let moved = d.changes.len() - added;
                        let label = format!("Count my draft: {added} added, {moved} edited, {} new layer(s)", d.new_layers.len());
                        if ui.checkbox(&mut on, label).changed() {
                            acts.push(LevelAct::AddDraft(on));
                        }
                        if on {
                            let (_, unplaced) = crate::levelpage::with_draft(&m.layers, d);
                            if !unplaced.is_empty() {
                                ui.label(
                                    egui::RichText::new(format!("Not counted: {} edit(s) name their entity by name, not key", unplaced.len()))
                                        .small()
                                        .color(theme::BRASS),
                                );
                            }
                        }
                    }
                    theme::kv(ui, "cells, a block each", egui::RichText::new(commas(GRID_CELLS)));
                    theme::kv(ui, "chained blocks", egui::RichText::new(commas(chained)));
                    theme::kv(ui, "of the pool", egui::RichText::new(format!("{} of {}", commas(GRID_CELLS + chained), commas(GRID_POOL))));
                    bar(ui, GRID_CELLS + chained, GRID_POOL);
                    ui.label(
                        egui::RichText::new(
                            "The pool hands out 4,000 blocks from one cursor: a mid-mission capture holds 3,154, its 1,024 cells and 2,130 chained",
                        )
                        .small()
                        .color(theme::DIM),
                    );
                });
                theme::card(ui, "Draw packets", Some("per frame"), |ui| {
                    theme::kv(ui, "packet cap", egui::RichText::new("8,192"));
                    ui.label(egui::RichText::new("FUN_008546A0 stops at 0x2000 packets (cmp at 0x8546A6)").small().color(theme::DIM));
                    theme::kv(ui, "150 runway palms", egui::RichText::new("drew").color(theme::GOOD));
                    theme::kv(ui, "462 runway palms", egui::RichText::new("froze").color(theme::BAD));
                    ui.label(
                        egui::RichText::new("One packet per draw group; the palm 0x799C0CA2 has 34 by density_upgrade_state.md \u{a7}3, so about 240 fit")
                            .small()
                            .color(theme::DIM),
                    );
                });
                match c.pools.as_ref() {
                    None => {}
                    Some(Err(e)) => {
                        theme::card(ui, "Pools", None, |ui| {
                            ui.label(egui::RichText::new(e).color(theme::BAD));
                        });
                    }
                    Some(Ok(rows)) => {
                        let mut rows: Vec<&PoolRow> = rows.iter().collect();
                        let ratio = |r: &PoolRow| r.presize.filter(|&p| p > 0).map_or(0.0, |p| r.capture as f64 / p as f64);
                        rows.sort_by(|a, b| ratio(b).total_cmp(&ratio(a)));
                        let past = rows.iter().filter(|r| ratio(r) > 1.0).count();
                        theme::card(ui, "Pools", Some(&format!("{past} past their presize")), |ui| {
                            ui.label(
                                egui::RichText::new("Rows in the mid-mission capture beside cdbsizes.ini's presize: a pool grows past it; it is not a limit")
                                    .small()
                                    .color(theme::DIM),
                            );
                            theme::scroll_vertical().id_salt("checks_pools").max_height(220.0).show(ui, |ui| {
                                for r in rows {
                                    let presize = r.presize.map_or("no presize".to_string(), |p| commas(p as usize));
                                    let text = format!("{} \u{b7} {} \u{b7} {presize}", r.name, commas(r.capture as usize));
                                    let col = if ratio(r) > 1.0 { theme::BRASS } else { theme::DIM };
                                    ui.add(egui::Label::new(egui::RichText::new(text).small().color(col)).truncate());
                                }
                            });
                        });
                    }
                }
                theme::card(ui, "Far stand-in slot lists", Some("M0246"), |ui| {
                    let max = mercs2_quartermaster::tiny::MAX_CONTAINERS;
                    theme::kv(ui, "placed", egui::RichText::new(format!("{} of {}", commas(m.checks.stand_ins), commas(max))));
                    bar(ui, m.checks.stand_ins, max);
                    ui.label(egui::RichText::new("The registry holds 1,400 (0x0050F26C drops the rest)").small().color(theme::DIM));
                });
            } else {
                ui.label(egui::RichText::new(format!("Reading where the layers are: {} of {}", page.map_progress().0, page.map_progress().1)).color(theme::DIM));
            }
        });
    });
    acts
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The draft's rows: qm's lint as it reads, an added key outside the item's range, and a moved entity
    /// whose partner in another layer stays put; a partner moved along is no row.
    #[test]
    fn the_draft_checks_read_lint_keys_and_partners() {
        use crate::leveldraft::{Change, Info};
        use crate::levelmap::{MapData, Spot, Spots};
        use mercs2_formats::hash::pandemic_hash_m2;
        use mercs2_quartermaster::world::EntityEdit;
        use std::collections::HashMap;
        let change = |layer: &str, key: u32, added: bool| Change {
            layer: layer.into(),
            file: "src/x.yaml".into(),
            edit: EntityEdit { entity: format!("0x{key:08X}"), pos: Some([1.0, 0.0, 0.0]), quat: None, model: None, link: None },
            added,
        };
        let spot = |key: u32| Spot { at: [0.0, 0.0], linked: false, key, stored: [0.0, 0.0, 0.0], quat: [0.0, 0.0, 0.0, 1.0] };
        let m = MapData {
            level: "vz".into(),
            image: Err(String::new()),
            places: Ok(Vec::new()),
            layers: HashMap::from([
                (pandemic_hash_m2("pristine"), Spots::of(vec![spot(1), Spot { at: [50.0, 0.0], stored: [50.0, 0.0, 0.0], ..spot(2) }])),
                (pandemic_hash_m2("ruined"), Spots::of(vec![spot(11)])),
            ]),
            at: HashMap::new(),
            failed: Vec::new(),
            checks: crate::levelmap::LayerChecks::default(),
        };
        let d = Info {
            number: Some(10),
            changes: vec![change("pristine", 1, false), change("pristine", 0x0F00_A001, true), change("pristine", 0x0F00_B001, true)],
            lint: vec![("M0198".into(), "a key two records share".into(), true)],
            new_layers: Vec::new(),
        };
        let rows = draft_rows(&d, Some(&m));
        assert_eq!(rows[0], (true, "M0198: a key two records share".to_string()));
        assert!(rows.iter().any(|r| r.0 && r.1.starts_with("0x0F00B001 is outside item 10")));
        assert!(!rows.iter().any(|r| r.1.starts_with("0x0F00A001")));
        assert!(rows.iter().any(|r| !r.0 && r.1 == "0x00000001 moved without its swap partner 0x0000000B"));
        let both = Info { changes: vec![change("pristine", 1, false), change("ruined", 11, false)], ..Info::default() };
        assert!(draft_rows(&both, Some(&m)).is_empty(), "a partner moved along is no row");
    }

    #[test]
    fn a_cell_chains_a_block_per_32_rows_past_its_first() {
        let mut d = Density { cells: vec![0; GRID_CELLS], outside: 0, entities: 0, layers: 0 };
        d.cells[0] = 32;
        d.cells[1] = 33;
        d.cells[2] = 97;
        assert_eq!(chains(&d), 1 + 3);
    }
}

/// Game-gated: the checks of retail `vz`.
#[cfg(all(test, feature = "retail"))]
mod retail {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// Every container of the capture reads, beside the retail install's presizes: `Name` passes its tick
    /// about twelvefold, `SceneObject` stays under its own.
    #[test]
    fn the_capture_pools_read_beside_the_presizes() {
        let ini = std::path::Path::new(&crate::app::retail_vz_wad()).with_file_name("cdbsizes.ini");
        let rows = pools(POOLS_CAPTURE, &std::fs::read_to_string(&ini).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(rows.len(), 334);
        let row = |n: &str| rows.iter().find(|r| r.name == n).unwrap_or_else(|| panic!("{n}")).clone();
        assert_eq!((row("Name").capture, row("Name").presize), (82_666, Some(6_912)));
        assert_eq!((row("SceneObject").capture, row("SceneObject").presize), (102_089, Some(161_280)));
        assert!(pools("header\nnot a row\n", "[presize]\nName 1\n").unwrap_err().contains("line 2"));
    }

    #[test]
    fn the_checks_of_vz() {
        let vz = crate::app::retail_vz_wad();
        let read = mercs2_engine::layers::LevelLayers::read(&vz, "vz", None, |_| None).unwrap();
        let c = crate::levelpage::Catalog::of(&read);
        let tg = c.no_layer.iter().filter(|(n, _)| n.to_ascii_lowercase().ends_with("_tg")).count();
        assert_eq!((c.no_layer.len(), tg), (65, 28));
        let disagree: Vec<&str> = c.disagree.iter().map(|(n, _, _)| n.as_str()).collect();
        assert_eq!(disagree, ["vz_state_gurjob005_captured", "vz_state_pirjob002_01_captured"]);
        let want = crate::levelmap::Want {
            vz_wad: vz,
            level: "vz".into(),
            own: None,
            layers: read.rows.iter().map(|r| (r.hash, r.name.clone().unwrap_or_default())).collect(),
        };
        let m = crate::levelmap::read(&want, &AtomicUsize::new(0)).unwrap();
        assert_eq!(m.checks.links_twice.len(), 9);
        assert_eq!((m.checks.stand_ins, m.checks.missing_models.len(), m.checks.models), (1208, 275, 2026));
        let d = Density::of(&m.layers, &read.master.new_game("vz", &read.rows));
        assert_eq!(chains(&d), 2018);
    }
}
