//! The Level page's World state board (`docs/modernization/workshop_pages/level_editor.md`, World state):
//! the level's states, its story switches and its site arcs. A step of an arc, or a switch, applied to the
//! state shown, is shown as a scrub; applying more applies them in turn.

use std::collections::BTreeSet;

use mercs2_engine::layers::LayerRow;
use mercs2_engine::site_arcs::{Arc, Rule, When, STEPS};
use mercs2_formats::hash::pandemic_hash_m2;

use crate::app::commafy as commas;
use crate::gui::theme;
use crate::levelpage::{Catalog, LevelAct, Page};
use crate::levelstate::Kind;

/// What the board shows.
#[derive(Default)]
pub struct BoardUi {
    pub filter: String,
    /// The open arc, by its index in the catalog's, and its chosen step.
    pub arc: Option<usize>,
    pub step: usize,
    /// The open story switch, by its index in the catalog's.
    pub switch: Option<usize>,
}

/// `on` with switch `w` applied: its removals, then its additions that name a layer of the level
/// (`_AddRequest` culls a name with no layer by `Pg.AssetExists`).
pub fn switched(c: &Catalog, w: &mercs2_engine::level_scripts::Switch, on: &BTreeSet<u32>) -> BTreeSet<u32> {
    let mut out = on.clone();
    for n in &w.removed {
        out.remove(&pandemic_hash_m2(n));
    }
    let known: BTreeSet<u32> = c.rows.iter().map(|r| r.hash).collect();
    out.extend(w.added.iter().map(|n| pandemic_hash_m2(n)).filter(|h| known.contains(h)));
    out
}

/// One row: `left` cut to the room `right` leaves, `right` at the right edge.
fn line(ui: &mut egui::Ui, left: &str, right: &str, color: egui::Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), crate::levelpage::ROW), egui::Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 3.0, theme::G3);
    }
    let end = crate::levelpage::row_end(ui, rect, right.to_string());
    let cut = crate::levelpage::row_text(ui, rect, rect.left() + 4.0..=end, left, theme::font(&egui::TextStyle::Body), color);
    if cut {
        resp.on_hover_text(left)
    } else {
        resp
    }
}

fn entities(rows: &[LayerRow], on: &BTreeSet<u32>) -> usize {
    rows.iter().filter(|r| on.contains(&r.hash)).map(|r| r.entities).sum()
}

/// An arc's name: its first target, and how many more.
pub fn arc_label(a: &Arc) -> String {
    match a.targets.len() {
        1 => a.targets[0].clone(),
        n => format!("{} and {} more", a.targets[0], n - 1),
    }
}

/// `on` with the arc's layers those of `step`.
pub fn at_step(a: &Arc, rules: &[Rule], new_game: &BTreeSet<u32>, on: &BTreeSet<u32>, step: usize) -> BTreeSet<u32> {
    let mine: BTreeSet<u32> = a.slots.values().map(|n| pandemic_hash_m2(n)).collect();
    let mut out: BTreeSet<u32> = on.difference(&mine).copied().collect();
    out.extend(a.steps(rules, new_game)[step].iter().copied());
    out
}

/// The board, filling `ui`.
pub fn center(ui: &mut egui::Ui, page: &Page, b: &mut BoardUi) -> Vec<LevelAct> {
    let mut acts = Vec::new();
    let Some(Ok(c)) = page.catalog() else {
        ui.label(egui::RichText::new("Reading the level's layers").color(theme::DIM));
        return acts;
    };
    ui.painter().rect_filled(ui.available_rect_before_wrap(), 0.0, theme::G0);
    egui::Frame::NONE.inner_margin(egui::Margin::same(12)).show(ui, |ui| {
        ui.columns(2, |cols| {
            theme::scroll_vertical().id_salt("level_states").auto_shrink([false, false]).show(&mut cols[0], |ui| {
                states_and_switches(ui, c, page, b, &mut acts);
            });
            arcs_list(&mut cols[1], c, b);
        });
    });
    acts
}

/// The open arc, in the inspector.
pub fn inspector(ui: &mut egui::Ui, page: &Page, b: &mut BoardUi) -> Vec<LevelAct> {
    let mut acts = Vec::new();
    let Some(Ok(c)) = page.catalog() else { return acts };
    let shown = page.state().map(|s| s.on.clone()).unwrap_or_default();
    let new_game = c.states.first().map(|s| s.on.clone()).unwrap_or_default();
    if let Some(w) = b.switch.and_then(|i| c.switches.get(i)) {
        theme::card(ui, "Story switch", Some(&w.mission), |ui| {
            ui.label(egui::RichText::new("The layers its completion removes, then adds").color(theme::DIM));
            if ui.button("Apply to the state shown").on_hover_text("A scrub named for the path it took").clicked() {
                let from = page.state().map_or(String::new(), |s| s.name.clone());
                acts.push(LevelAct::Scrub(format!("{from} + {}", w.mission), switched(c, w, &shown)));
            }
            theme::scroll_vertical().id_salt("switch_names").max_height(300.0).show(ui, |ui| {
                for n in &w.removed {
                    ui.add(egui::Label::new(egui::RichText::new(format!("\u{2212} {n}")).small().color(theme::BAD)).truncate());
                }
                for n in &w.added {
                    let known = c.rows.iter().any(|r| r.hash == pandemic_hash_m2(n));
                    let col = if known { theme::GOOD } else { theme::DIM };
                    let text = if known { format!("+ {n}") } else { format!("+ {n}  (no layer)") };
                    ui.add(egui::Label::new(egui::RichText::new(text).small().color(col)).truncate());
                }
            });
        });
    }
    match b.arc.and_then(|i| c.arcs.get(i)) {
        Some(a) => arc_detail(ui, c, a, b, &new_game, &shown, &mut acts),
        None => {
            ui.weak("No site chosen — pick one of the site arcs.");
        }
    }
    acts
}

fn states_and_switches(ui: &mut egui::Ui, c: &Catalog, page: &Page, b: &mut BoardUi, acts: &mut Vec<LevelAct>) {
    theme::card(ui, "World states", Some(&c.states.len().to_string()), |ui| {
        for (i, s) in c.states.iter().enumerate() {
            let on = page.state().is_some_and(|x| x.name == s.name && x.kind == s.kind);
            let kind = match s.kind {
                Kind::NewGame => "",
                Kind::Save(_) => "save · ",
                Kind::Saved(_) => "saved · ",
                Kind::Scrub => "scrub · ",
            };
            let right = format!("{kind}{} · {}", s.on.len(), commas(s.entities(&c.rows)));
            if line(ui, &s.name, &right, if on { theme::BRASS } else { theme::TX }).clicked() && !on {
                acts.push(LevelAct::State(i));
            }
        }
    });
    let switching = c.switches.iter().enumerate().filter(|(_, w)| !w.removed.is_empty() || !w.added.is_empty()).count();
    theme::card(ui, "Story switches", Some(&switching.to_string()), |ui| {
        ui.label(
            egui::RichText::new("A mission's completion. AllCon and ChiCon branch: apply them one by one on the path you choose")
                .color(theme::DIM),
        );
        for (i, w) in c.switches.iter().enumerate().filter(|(_, w)| !w.removed.is_empty() || !w.added.is_empty()) {
            let open = b.switch == Some(i);
            if line(ui, &w.mission, &format!("\u{2212}{} +{}", w.removed.len(), w.added.len()), if open { theme::BRASS } else { theme::TX }).clicked() {
                b.switch = Some(i);
            }
        }
        for w in c.switches.iter().filter(|w| w.stopped.is_some()) {
            ui.label(egui::RichText::new(format!("{}: {}", w.mission, w.stopped.as_deref().unwrap_or_default())).small().color(theme::DIM));
        }
        for (s, e) in &c.story_failed {
            ui.label(egui::RichText::new(format!("{s}: {e}")).color(theme::BAD));
        }
    });
}

fn arcs_list(ui: &mut egui::Ui, c: &Catalog, b: &mut BoardUi) {
    theme::card(ui, "Site arcs", Some(&c.arcs.len().to_string()), |ui| {
        theme::filter_field(ui, &mut b.filter);
        let f = b.filter.trim().to_ascii_lowercase();
        theme::scroll_vertical().id_salt("level_arcs").max_height(ui.available_height() - 40.0).auto_shrink([false, true]).show(ui, |ui| {
            for (i, a) in c.arcs.iter().enumerate() {
                let label = arc_label(a);
                if !f.is_empty() && !label.to_ascii_lowercase().contains(&f) && !a.script.to_ascii_lowercase().contains(&f) {
                    continue;
                }
                let on = b.arc == Some(i);
                if line(ui, &label, &a.script, if on { theme::BRASS } else { theme::TX }).clicked() {
                    b.arc = Some(i);
                    b.step = 0;
                }
            }
        });
    });
}

fn arc_detail(ui: &mut egui::Ui, c: &Catalog, a: &Arc, b: &mut BoardUi, new_game: &BTreeSet<u32>, shown: &BTreeSet<u32>, acts: &mut Vec<LevelAct>) {
    let steps = a.steps(&c.rules, new_game);
    theme::card(ui, "Arc", Some(&a.class), |ui| {
        ui.add(egui::Label::new(egui::RichText::new(arc_label(a)).color(theme::TX)).truncate());
        ui.label(egui::RichText::new(&a.script).monospace().color(theme::DIM));
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(3.0, 3.0);
            for (i, name) in STEPS.iter().enumerate() {
                let label = format!("{} {}  {}", i + 1, name, commas(entities(&c.rows, &steps[i])));
                if theme::pill(ui, &label, b.step == i).clicked() {
                    b.step = i;
                }
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("Apply this step").on_hover_text("The state shown, with this site at this step").clicked() {
                let from = page_name(c, shown);
                acts.push(LevelAct::Scrub(format!("{from} · {} {}", arc_label(a), STEPS[b.step]), at_step(a, &c.rules, new_game, shown, b.step)));
            }
            if ui.button("Plan this step").on_hover_text("The state shown with this site at this step, in plan by role").clicked() {
                let from = page_name(c, shown);
                acts.push(LevelAct::Scrub(format!("{from} · {} {}", arc_label(a), STEPS[b.step]), at_step(a, &c.rules, new_game, shown, b.step)));
                acts.push(LevelAct::Board(crate::levelpage::Board::World));
                acts.push(LevelAct::Mode(crate::levelmap::Mode::Plan));
            }
            let before = b.step.checked_sub(1);
            if ui
                .add_enabled(before.is_some(), egui::Button::new("Compare steps"))
                .on_hover_text("Open Compare on the step before and this one")
                .clicked()
            {
                if let Some(p) = before {
                    let side = |i: usize| crate::levelcompare::Side::Set(format!("{} {} {}", arc_label(a), i + 1, STEPS[i]), steps[i].clone());
                    acts.push(LevelAct::Compare(side(p), side(b.step)));
                }
            }
        });
    });
    theme::card(ui, "This step", None, |ui| {
        let done: Vec<&Rule> = c.rules.iter().filter(|r| r.class == a.class && r.when == When::Done).collect();
        for (slot, name) in &a.slots {
            let h = pandemic_hash_m2(name);
            let on = steps[b.step].contains(&h);
            // At the target down step, what completing it marks.
            let mark = done.iter().find(|r| &r.slot == slot).filter(|_| b.step == 2).map(|r| if r.add { "marked for addition" } else { "marked for removal" });
            let what = mark.unwrap_or(if on { "on" } else { "off" });
            let n = c.rows.iter().find(|r| r.hash == h).map_or(0, |r| r.entities);
            let color = if mark.is_some() { theme::BRASS } else if on { theme::TX } else { theme::FAINT };
            // The slot, `sDefenseLayer` read as Defense; the layer it names on hover.
            let short = slot.strip_prefix('s').and_then(|x| x.strip_suffix("Layer")).unwrap_or(slot);
            line(ui, short, &format!("{what} · {}", commas(n)), color).on_hover_text(name);
        }
        let cited: BTreeSet<&str> = c.rules.iter().filter(|r| r.class == a.class).map(|r| r.source.as_str()).collect();
        ui.label(egui::RichText::new(cited.into_iter().collect::<Vec<_>>().join("; ")).small().color(theme::DIM));
    });
    theme::card(ui, "Saves", None, |ui| {
        for s in c.states.iter().filter(|s| matches!(s.kind, Kind::Save(_))) {
            let step = a.step_of(&c.rules, new_game, &s.on);
            let text = step.map_or("no step".to_string(), |i| format!("{} {}", i + 1, STEPS[i]));
            line(ui, &s.name, &text, if step.is_some() { theme::TX } else { theme::BAD });
        }
    });
}

fn page_name(c: &Catalog, shown: &BTreeSet<u32>) -> String {
    c.states.iter().find(|s| &s.on == shown).map_or_else(|| "state".to_string(), |s| s.name.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn a_step_replaces_only_the_arcs_layers() {
        let rules = mercs2_engine::site_arcs::rules();
        let a = Arc {
            script: "s".into(),
            class: "MrxTaskJobDestroySet".into(),
            targets: vec!["T".into(), "U".into()],
            slots: BTreeMap::from([("sPristineLayer".to_string(), "p".to_string()), ("sDestroyedLayer".to_string(), "x".to_string())]),
        };
        let h = pandemic_hash_m2;
        let on = BTreeSet::from([h("p"), h("other")]);
        assert_eq!(at_step(&a, &rules, &on, &on, 3), BTreeSet::from([h("x"), h("other")]));
        assert_eq!(arc_label(&a), "T and 1 more");
    }
}

/// Game-gated: a story switch applied to New game.
#[cfg(all(test, feature = "retail"))]
mod retail {
    use super::*;

    /// PmcCon003 takes its 5 removals off New game and puts on those of its 65 additions the level has a
    /// layer of.
    #[test]
    fn a_switch_removes_then_adds_the_layers_the_level_has() {
        let vz = crate::app::retail_vz_wad();
        let read = mercs2_engine::layers::LevelLayers::read(&vz, "vz", None, |_| None).unwrap();
        let c = crate::levelpage::Catalog::of(&read);
        let w = c.switches.iter().find(|w| w.mission == "PmcCon003").expect("PmcCon003");
        let new_game = c.states[0].on.clone();
        let after = switched(&c, w, &new_game);
        let known: BTreeSet<u32> = c.rows.iter().map(|r| r.hash).collect();
        assert!(w.removed.iter().all(|n| !after.contains(&pandemic_hash_m2(n))));
        let added: BTreeSet<u32> = w.added.iter().map(|n| pandemic_hash_m2(n)).filter(|h| known.contains(h)).collect();
        assert!(added.is_subset(&after));
        assert!(after.is_subset(&new_game.union(&added).copied().collect()));
        eprintln!("PmcCon003: {} of {} additions have a layer", added.len(), w.added.len());
    }
}
