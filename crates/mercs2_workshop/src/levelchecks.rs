//! The Level page's Checks board (`docs/modernization/workshop_pages/level_editor.md`, Checks and
//! budgets): what the level holds that the game may not take, and how near it is to the game's limits.
//! Each count is read from the level; each limit cites where the game sets it.

use mercs2_engine::layers::Lifecycle;

use crate::app::commafy as commas;
use crate::gui::theme;
use crate::levelmap::{Density, BLOCK_ROWS};
use crate::levelpage::{LevelAct, Page};

/// Blocks of the hibernation grid's pool (`hibernation_grid.md` §1; the game livelocked at cursor 4,003).
pub const GRID_POOL: usize = 4000;
/// Cells of the grid, each with a block of its own.
pub const GRID_CELLS: usize = 1024;

/// The chained blocks a state's cells need: each cell past its first 32 rows takes another per 32.
pub fn chains(d: &Density) -> usize {
    d.cells.iter().map(|&n| (n as usize).div_ceil(BLOCK_ROWS as usize).saturating_sub(1)).sum()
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
                    theme::kv(ui, "cells, a block each", egui::RichText::new(commas(GRID_CELLS)));
                    theme::kv(ui, "chained blocks", egui::RichText::new(commas(chained)));
                    theme::kv(ui, "of the pool", egui::RichText::new(format!("{} of {}", commas(GRID_CELLS + chained), commas(GRID_POOL))));
                    bar(ui, GRID_CELLS + chained, GRID_POOL);
                    ui.label(
                        egui::RichText::new("Inferred: that the cells' blocks count against the 4,000, as chained ids start at 1,024 in a capture")
                            .small()
                            .color(theme::DIM),
                    );
                });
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
