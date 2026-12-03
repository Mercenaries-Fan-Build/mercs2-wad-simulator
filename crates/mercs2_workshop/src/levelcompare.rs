//! The Level page's Compare board (`docs/modernization/workshop_pages/level_editor.md`, Compare): two
//! layers, or two world states, side by side. Two layers are joined by position: an entity of B within
//! 5 cm of one of A is its swap partner, the state change putting one model in the place of another, as
//! a site's ruins sit where its buildings stood. Nothing in the data links them; the position does. Two
//! states are compared by their layers.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, TryRecvError};

use mercs2_engine::asset::AssetSource;
use mercs2_engine::site_arcs::Arc;
use mercs2_engine::worldutil::LAYER_TYPE_HASH;
use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};

use crate::app::commafy as commas;
use crate::gui::theme;
use crate::layerview::{LayerView, Templates};
use crate::levelpage::{Catalog, LevelAct, Page};

/// How near a partner sits, in metres.
pub const WITHIN: f32 = 0.05;

/// One entity, where it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Entity {
    pub key: u32,
    pub label: String,
    pub template: Option<String>,
    pub pos: [f32; 3],
}

impl Entity {
    /// Its template, else its label less the key.
    pub fn kind(&self) -> String {
        self.template.clone().unwrap_or_else(|| self.label.split(' ').next().unwrap_or_default().to_string())
    }
}

/// A position join: pairs (A, B, distance), and what has no partner on each side.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Join {
    pub pairs: Vec<(usize, usize, f32)>,
    pub only_a: Vec<usize>,
    pub only_b: Vec<usize>,
}

/// Pair each entity of `b` with the nearest of `a` within `within`, nearest pairs first, each used once.
pub fn join(a: &[Entity], b: &[Entity], within: f32) -> Join {
    let cell = |p: [f32; 3]| ((p[0] / within).floor() as i64, (p[1] / within).floor() as i64, (p[2] / within).floor() as i64);
    let mut grid: BTreeMap<(i64, i64, i64), Vec<usize>> = BTreeMap::new();
    for (i, e) in a.iter().enumerate() {
        grid.entry(cell(e.pos)).or_default().push(i);
    }
    let mut near: Vec<(f32, usize, usize)> = Vec::new();
    for (j, e) in b.iter().enumerate() {
        let (cx, cy, cz) = cell(e.pos);
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    for &i in grid.get(&(cx + dx, cy + dy, cz + dz)).into_iter().flatten() {
                        let d = (0..3).map(|k| (a[i].pos[k] - e.pos[k]).powi(2)).sum::<f32>().sqrt();
                        if d <= within {
                            near.push((d, i, j));
                        }
                    }
                }
            }
        }
    }
    near.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2)));
    let (mut used_a, mut used_b) = (vec![false; a.len()], vec![false; b.len()]);
    let mut out = Join::default();
    for (d, i, j) in near {
        if !used_a[i] && !used_b[j] {
            used_a[i] = true;
            used_b[j] = true;
            out.pairs.push((i, j, d));
        }
    }
    out.only_a = (0..a.len()).filter(|&i| !used_a[i]).collect();
    out.only_b = (0..b.len()).filter(|&j| !used_b[j]).collect();
    out
}

/// What a side of a comparison is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Side {
    Layer(u32),
    /// A world state, by its index in the catalog's.
    State(usize),
    /// A named set of layers: a step of a site arc.
    Set(String, BTreeSet<u32>),
}

impl Side {
    /// The layers this side turns on: the layer alone, the state's, or the set.
    pub fn layers(&self, c: &Catalog) -> Option<BTreeSet<u32>> {
        match self {
            Side::Layer(h) => Some(BTreeSet::from([*h])),
            Side::State(i) => c.states.get(*i).map(|s| s.on.clone()),
            Side::Set(_, on) => Some(on.clone()),
        }
    }
}

/// A comparison's result.
pub enum Result_ {
    Layers { a: Vec<Entity>, b: Vec<Entity>, join: Join },
    States { only_a: Vec<u32>, only_b: Vec<u32>, both: usize },
}

/// Read two layers' entities. Run it on a worker.
pub(crate) fn read_layers(vz_wad: &str, own: Option<&str>, a: (u32, String), b: (u32, String)) -> Result<(Vec<Entity>, Vec<Entity>), String> {
    let mut assets = AssetSource::shipped(vz_wad, own)?;
    let we = assets.ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH)?.ok_or("worldentity: in no open archive")?;
    let t = Templates::of(WorldEntity::parse(&we).map_err(|e| format!("worldentity: {e}"))?)?;
    let mut read = |(hash, label): (u32, String)| -> Result<Vec<Entity>, String> {
        let c = assets.ecs_container(LAYER_TYPE_HASH, hash)?.ok_or_else(|| format!("{label}: no container"))?;
        let v = LayerView::read(hash, label.clone(), 0, &c, &t).map_err(|e| format!("{label}: {e}"))?;
        Ok(v.entities.iter().map(|e| Entity { key: e.key, label: e.label(), template: e.template.clone(), pos: e.pos }).collect())
    };
    Ok((read(a)?, read(b)?))
}

/// The board's state.
#[derive(Default)]
pub struct CompareUi {
    pub a: Option<Side>,
    pub b: Option<Side>,
    asked: Option<(Side, Side)>,
    worker: Option<Receiver<Result<(Vec<Entity>, Vec<Entity>), String>>>,
    pub result: Option<Result<Result_, String>>,
}

impl CompareUi {
    /// Compare `a` and `b`: two states at once, two layers on a worker.
    pub fn compare(&mut self, page: &Page, source: &crate::levelpage::Source, a: Side, b: Side) {
        self.a = Some(a.clone());
        self.b = Some(b.clone());
        self.asked = Some((a.clone(), b.clone()));
        self.result = None;
        self.worker = None;
        let Some(Ok(c)) = page.catalog() else { return };
        match (&a, &b) {
            (Side::Layer(x), Side::Layer(y)) => {
                let label = |h: u32| c.layers.iter().find(|l| l.hash == h).map_or_else(|| format!("0x{h:08X}"), |l| l.label.clone());
                let (la, lb) = ((*x, label(*x)), (*y, label(*y)));
                let (vz, own) = (source.vz_wad.clone(), source.own.as_ref().map(|p| p.to_string_lossy().into_owned()));
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let _ = tx.send(read_layers(&vz, own.as_deref(), la, lb));
                });
                self.worker = Some(rx);
            }
            // Any side that is more than one layer: the layers each turns on.
            _ => {
                self.result = Some(match (a.layers(c), b.layers(c)) {
                    (Some(x), Some(y)) => Ok(Result_::States {
                        only_a: x.difference(&y).copied().collect(),
                        only_b: y.difference(&x).copied().collect(),
                        both: x.intersection(&y).count(),
                    }),
                    _ => Err("a side names a world state the catalog no longer holds".into()),
                });
            }
        }
    }

    /// Take a finished read.
    pub fn poll(&mut self) {
        let Some(rx) = &self.worker else { return };
        match rx.try_recv() {
            Ok(r) => {
                self.result = Some(r.map(|(a, b)| {
                    let join = join(&a, &b, WITHIN);
                    Result_::Layers { a, b, join }
                }));
                self.worker = None;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.result = Some(Err("the comparison's reader stopped before it finished".into()));
                self.worker = None;
            }
        }
    }

    pub fn is_reading(&self) -> bool {
        self.worker.is_some()
    }
}

/// The suggested pairs: each destroy set's pristine and destroyed layers, each outpost's staging and
/// captured layers.
pub fn suggested(arcs: &[Arc]) -> Vec<(String, String, String)> {
    let mut out = BTreeSet::new();
    for a in arcs {
        for (from, to) in [("sPristineLayer", "sDestroyedLayer"), ("sStagingLayer", "sCapturedLayer")] {
            if let (Some(f), Some(t)) = (a.slots.get(from), a.slots.get(to)) {
                out.insert((f.clone(), t.clone(), crate::levelstates::arc_label(a)));
            }
        }
    }
    out.into_iter().collect()
}

/// Template-to-template counts of a join's pairs, most first.
pub fn swaps(a: &[Entity], b: &[Entity], j: &Join) -> Vec<((String, String), usize)> {
    let mut n: BTreeMap<(String, String), usize> = BTreeMap::new();
    for &(i, k, _) in &j.pairs {
        *n.entry((a[i].kind(), b[k].kind())).or_default() += 1;
    }
    let mut v: Vec<_> = n.into_iter().collect();
    v.sort_by(|x, y| y.1.cmp(&x.1).then(x.0.cmp(&y.0)));
    v
}

fn kinds(of: &[Entity], idx: &[usize]) -> Vec<(String, usize)> {
    let mut n: BTreeMap<String, usize> = BTreeMap::new();
    for &i in idx {
        *n.entry(of[i].kind()).or_default() += 1;
    }
    let mut v: Vec<_> = n.into_iter().collect();
    v.sort_by(|x, y| y.1.cmp(&x.1).then(x.0.cmp(&y.0)));
    v
}

/// The pairs as Copy list writes them: a header, then one tab-separated row per pair.
pub fn copy_list(a: &[Entity], b: &[Entity], j: &Join) -> String {
    let mut rows = vec!["a_key\ta\tb_key\tb\tdistance_m".to_string()];
    for &(i, k, d) in &j.pairs {
        rows.push(format!("0x{:08X}\t{}\t0x{:08X}\t{}\t{d:.3}", a[i].key, a[i].label, b[k].key, b[k].label));
    }
    rows.join("\n")
}

fn side_label(c: &Catalog, s: &Side) -> String {
    match s {
        Side::Layer(h) => c.layers.iter().find(|l| l.hash == *h).map_or_else(|| format!("0x{h:08X}"), |l| l.label.clone()),
        Side::State(i) => c.states.get(*i).map_or_else(|| "?".into(), |s| s.name.clone()),
        Side::Set(name, _) => name.clone(),
    }
}

/// A picker of every state and layer.
fn picker(ui: &mut egui::Ui, id: &str, c: &Catalog, now: &Option<Side>) -> Option<Side> {
    let mut chosen = None;
    let text = now.as_ref().map_or_else(|| "choose…".into(), |s| side_label(c, s));
    egui::ComboBox::from_id_salt(id).selected_text(text).width(ui.available_width() - 8.0).height(420.0).show_ui(ui, |ui| {
        theme::eyebrow(ui, "World states");
        for (i, s) in c.states.iter().enumerate() {
            if ui.selectable_label(*now == Some(Side::State(i)), &s.name).clicked() {
                chosen = Some(Side::State(i));
            }
        }
        theme::eyebrow(ui, "Layers");
        for l in &c.layers {
            if ui.selectable_label(*now == Some(Side::Layer(l.hash)), &l.label).clicked() {
                chosen = Some(Side::Layer(l.hash));
            }
        }
    });
    chosen
}

/// What the board asks of the app beyond the page.
pub enum CompareAct {
    Level(LevelAct),
    /// Compare these.
    Run(Side, Side),
}

/// The board, filling `ui`.
pub fn center(ui: &mut egui::Ui, page: &Page, cu: &mut CompareUi) -> Vec<CompareAct> {
    let mut acts = Vec::new();
    ui.painter().rect_filled(ui.available_rect_before_wrap(), 0.0, theme::G0);
    let Some(Ok(c)) = page.catalog() else { return acts };
    egui::Frame::NONE.inner_margin(egui::Margin::same(12)).show(ui, |ui| {
        ui.columns(2, |cols| {
            let (left, right) = cols.split_at_mut(1);
            let ui = &mut left[0];
            theme::card(ui, "A and B", None, |ui| {
                ui.horizontal(|ui| {
                    ui.label("A");
                    if let Some(s) = picker(ui, "compare-a", c, &cu.a) {
                        cu.a = Some(s);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("B");
                    if let Some(s) = picker(ui, "compare-b", c, &cu.b) {
                        cu.b = Some(s);
                    }
                });
                let ready = cu.a.is_some() && cu.b.is_some() && !cu.is_reading();
                if ui.add_enabled(ready, egui::Button::new("Compare")).clicked() {
                    acts.push(CompareAct::Run(cu.a.clone().expect("checked"), cu.b.clone().expect("checked")));
                }
            });
            theme::card(ui, "Suggested", None, |ui| {
                let s = suggested(&c.arcs);
                theme::scroll_vertical().id_salt("compare_suggested").max_height(ui.available_height() - 30.0).show(ui, |ui| {
                    for (from, to, site) in &s {
                        let r = ui.add(egui::Label::new(egui::RichText::new(format!("{site}: {from} \u{2192} {to}"))).truncate().sense(egui::Sense::click()));
                        if r.clicked() {
                            acts.push(CompareAct::Run(Side::Layer(pandemic_hash_m2(from)), Side::Layer(pandemic_hash_m2(to))));
                        }
                    }
                });
            });
            theme::scroll_vertical().id_salt("compare_results").auto_shrink([false, false]).show(&mut right[0], |ui| {
                results(ui, c, cu, &mut acts);
            });
        });
    });
    acts
}

fn results(ui: &mut egui::Ui, c: &Catalog, cu: &CompareUi, acts: &mut Vec<CompareAct>) {
    if cu.is_reading() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(egui::RichText::new("Reading both layers").color(theme::DIM));
        });
        return;
    }
    let (Some(a), Some(b)) = (&cu.a, &cu.b) else { return };
    match &cu.result {
        None => {}
        Some(Err(e)) => {
            ui.label(egui::RichText::new(e).color(theme::BAD));
        }
        Some(Ok(Result_::States { only_a, only_b, both })) => {
            let name = |h: &u32| c.layers.iter().find(|l| l.hash == *h).map_or_else(|| format!("0x{h:08X}"), |l| l.label.clone());
            theme::card(ui, "Layers", Some(&format!("{both} in both")), |ui| {
                for (title, set) in [(format!("Only in {}", side_label(c, a)), only_a), (format!("Only in {}", side_label(c, b)), only_b)] {
                    theme::eyebrow(ui, &format!("{title} · {}", set.len()));
                    let mut names: Vec<String> = set.iter().map(name).collect();
                    names.sort_by_key(|n| n.to_ascii_lowercase());
                    for n in names {
                        ui.add(egui::Label::new(n).truncate());
                    }
                }
            });
        }
        Some(Ok(Result_::Layers { a: ea, b: eb, join: j })) => {
            theme::card(ui, "Plan", Some(&format!("{} swaps · {} only A · {} only B", j.pairs.len(), j.only_a.len(), j.only_b.len())), |ui| {
                plan(ui, ea, eb, j);
            });
            theme::card(ui, "Swaps", Some(&format!("{} of {}", j.pairs.len(), eb.len())), |ui| {
                for ((f, t), n) in swaps(ea, eb, j).iter().take(10) {
                    ui.add(egui::Label::new(format!("{n} \u{d7} {f} \u{2192} {t}")).truncate());
                }
            });
            theme::card(ui, &format!("Only in {}", side_label(c, b)), Some(&j.only_b.len().to_string()), |ui| {
                for (k, n) in kinds(eb, &j.only_b).iter().take(8) {
                    ui.add(egui::Label::new(format!("{n} \u{d7} {k}")).truncate());
                }
            });
            ui.horizontal(|ui| {
                if ui.button("Copy list").on_hover_text("Each pair as a tab-separated row").clicked() {
                    ui.ctx().copy_text(copy_list(ea, eb, j));
                }
                if let (Side::Layer(x), Side::Layer(y)) = (a, b) {
                    if ui.button("Open A and B").on_hover_text("Both layers on, in the plan").clicked() {
                        acts.push(CompareAct::Level(LevelAct::Scrub(
                            format!("{} and {}", side_label(c, a), side_label(c, b)),
                            BTreeSet::from([*x, *y]),
                        )));
                        acts.push(CompareAct::Level(LevelAct::Board(crate::levelpage::Board::World)));
                        acts.push(CompareAct::Level(LevelAct::Mode(crate::levelmap::Mode::Plan)));
                    }
                }
            });
        }
    }
}

/// A's only entities, B's only entities and the pairs, in X and Z.
fn plan(ui: &mut egui::Ui, a: &[Entity], b: &[Entity], j: &Join) {
    let side = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side * 0.7), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 4.0, theme::G0);
    let all: Vec<[f32; 3]> = a.iter().chain(b).map(|e| e.pos).collect();
    if all.is_empty() {
        return;
    }
    let lo = all.iter().fold([f32::MAX; 2], |m, q| [m[0].min(q[0]), m[1].min(q[2])]);
    let hi = all.iter().fold([f32::MIN; 2], |m, q| [m[0].max(q[0]), m[1].max(q[2])]);
    let (c, s) = crate::levelmap::Screen::framing(rect, lo, hi);
    let screen = crate::levelmap::Screen { rect, centre: c, scale: s };
    let at = |e: &Entity| screen.to_screen([e.pos[0], e.pos[2]]);
    for &(_, k, _) in &j.pairs {
        p.circle_filled(at(&b[k]), 2.5, theme::BRASS);
    }
    for &i in &j.only_a {
        p.circle_filled(at(&a[i]), 2.5, theme::BAD);
    }
    for &k in &j.only_b {
        p.circle_filled(at(&b[k]), 2.5, theme::GOOD);
    }
    let legend = format!("swap {}   only A {}   only B {}", commas(j.pairs.len()), commas(j.only_a.len()), commas(j.only_b.len()));
    p.text(rect.left_bottom() + egui::vec2(8.0, -8.0), egui::Align2::LEFT_BOTTOM, legend, theme::font(&egui::TextStyle::Monospace), theme::DIM);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(key: u32, t: &str, pos: [f32; 3]) -> Entity {
        Entity { key, label: format!("{t} {key}"), template: Some(t.into()), pos }
    }

    #[test]
    fn partners_are_the_nearest_within_five_centimetres_each_used_once() {
        let a = vec![e(1, "wall", [0.0, 0.0, 0.0]), e(2, "wall", [10.0, 0.0, 0.0]), e(3, "tower", [20.0, 0.0, 0.0])];
        let b = vec![e(4, "wall_ruin", [0.01, 0.0, 0.0]), e(5, "wall_ruin", [0.03, 0.0, 0.0]), e(6, "fire", [10.04, 0.0, 0.0]), e(7, "x", [30.0, 0.0, 0.0])];
        let j = join(&a, &b, WITHIN);
        assert_eq!(j.pairs.iter().map(|p| (p.0, p.1)).collect::<Vec<_>>(), [(0, 0), (1, 2)]);
        assert_eq!((&j.only_a, &j.only_b), (&vec![2], &vec![1, 3]));
        assert_eq!(swaps(&a, &b, &join(&a, &b, WITHIN)), [(("wall".to_string(), "fire".to_string()), 1), (("wall".to_string(), "wall_ruin".to_string()), 1)]);
        let text = copy_list(&a, &b, &j);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            ["a_key\ta\tb_key\tb\tdistance_m", "0x00000001\twall 1\t0x00000004\twall_ruin 4\t0.010", "0x00000002\twall 2\t0x00000006\tfire 6\t0.040"]
        );
    }

    /// A layer is a side of one layer: a state against a layer, or two arc steps, compare as sets.
    #[test]
    fn a_side_is_the_layers_it_turns_on() {
        let c = Catalog {
            states: vec![crate::levelstate::WorldState { name: "s".into(), kind: crate::levelstate::Kind::NewGame, on: BTreeSet::from([1, 2]) }],
            ..crate::levelpage::tests::catalog()
        };
        assert_eq!(Side::Layer(7).layers(&c), Some(BTreeSet::from([7])));
        assert_eq!(Side::State(0).layers(&c), Some(BTreeSet::from([1, 2])));
        assert_eq!(Side::State(5).layers(&c), None);
        assert_eq!(Side::Set("step 2".into(), BTreeSet::from([3])).layers(&c), Some(BTreeSet::from([3])));
    }
}

/// Game-gated: the contract's swap pairs on retail.
#[cfg(all(test, feature = "retail"))]
mod retail {
    use super::*;

    #[test]
    fn the_suggested_pairs_swap_as_the_contract_counts() {
        let vz = crate::app::retail_vz_wad();
        let r = mercs2_engine::layers::LevelLayers::read(&vz, "vz", None, |_| None).unwrap();
        let rules = mercs2_engine::site_arcs::rules();
        let arcs = mercs2_engine::site_arcs::arcs(&r.scripts, &r.targets, &rules).found;
        let s = suggested(&arcs);
        let known: BTreeSet<u32> = r.rows.iter().map(|l| l.hash).collect();
        let (mut pd, mut sc) = ((0, 0, 0), (0, 0, 0));
        for (from, to, _) in s.iter().filter(|(f, t, _)| known.contains(&pandemic_hash_m2(f)) && known.contains(&pandemic_hash_m2(t))) {
            let (a, b) = read_layers(&vz, None, (pandemic_hash_m2(from), from.clone()), (pandemic_hash_m2(to), to.clone())).unwrap();
            let j = join(&a, &b, WITHIN);
            let tally = if to.to_ascii_lowercase().contains("captured") { &mut sc } else { &mut pd };
            *tally = (tally.0 + 1, tally.1 + j.pairs.len(), tally.2 + b.len());
            match from.to_ascii_lowercase().as_str() {
                "vz_state_chijob006_c_pristine" => assert_eq!((j.pairs.len(), a.len(), b.len()), (11, 11, 11)),
                "vz_state_alljob001_03_staging2" => assert_eq!((j.pairs.len(), a.len(), b.len()), (51, 76, 90)),
                "vz_state_oiljob008_d_pristine" => assert_eq!((j.pairs.len(), a.len(), b.len()), (3, 4, 3)),
                _ => {}
            }
        }
        // (pairs of layers, partners, entities of B)
        assert_eq!((pd, sc), ((48, 97, 104), (16, 406, 946)));
    }

    /// The Swaps card: AllJob001_03's captured outpost swaps 28 walls for the Allied ones. The Only in B
    /// card: Maracaibo's ruined city adds 31, 22 and 15 fires before anything else.
    #[test]
    fn the_swaps_and_only_in_b_cards_read_as_the_contract_counts() {
        let vz = crate::app::retail_vz_wad();
        let read = |from: &str, to: &str| {
            let (a, b) = read_layers(&vz, None, (pandemic_hash_m2(from), from.into()), (pandemic_hash_m2(to), to.into())).unwrap();
            let j = join(&a, &b, WITHIN);
            (a, b, j)
        };
        let (a, b, j) = read("Vz_State_AllJob001_03_Staging2", "Vz_State_AllJob001_03_Captured");
        let s = swaps(&a, &b, &j);
        assert!(s.contains(&(("_vzoutpost_walla".to_string(), "_vzoutpost_walla_AL".to_string()), 28)), "{s:?}");
        let (_, b, j) = read("vz_state_mar_city_pristine", "vz_state_mar_city_ruined");
        let k = kinds(&b, &j.only_b);
        assert_eq!(
            k[..3],
            [
                ("global_particle_firetiny_infinite_placeable".to_string(), 31),
                ("global_particle_firesmall_infinite_placeable".to_string(), 22),
                ("global_particle_firemediumsmoke_infinite_placeable".to_string(), 15),
            ]
        );
    }
}
