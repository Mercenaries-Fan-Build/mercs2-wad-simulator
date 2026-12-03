//! Asset catalog for the workshop: every browsable asset in the open WAD, with names resolved
//! through the reference bundle's name pack (`workshop_data/names.bin`) overlaid by the ASET
//! dictionary compiled into the binary. The bundle is found (or downloaded) by
//! [`require_data_home`]; the raw corpora the pack is built from are read only by `--pack-data`
//! ([`load_all_names_raw`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use mercs2_engine::spawn::Archetype;
use mercs2_engine::vehicle::components::VehicleClass;
use mercs2_engine::wad;

/// How the Library previews a category, stated HONESTLY.
///
/// The catalog indexes every ASET type, but only two of them have a faithful preview today. A
/// category whose preview is not implemented says so rather than offering a dead affordance — the
/// standing no-hidden-features rule, and the reason `Preview::None` carries its own explanation
/// instead of the UI inventing one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Preview {
    /// Full pipeline render on the pedestal.
    Render,
    /// 2D plate view (hi-mip streamed).
    Plate,
    /// Its own view in the centre, as said.
    View(&'static str),
    /// Browsable with metadata; no faithful preview yet, and here is why.
    None(&'static str),
}

/// A browsable asset category.
///
/// Plan 02 organises the Library around the retail ASET type-discriminator table rather than
/// around the two types the tool happened to load first: *"Expand the browsable types beyond
/// Models/Textures."* Before this, `AssetIndex::build` kept exactly two type ids and dropped every
/// other ASET row on the floor, so 5,000+ animations, 314 effects, 248 audio banks and every font
/// and string table were invisible to the tool that is supposed to be the content browser.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Model,
    Texture,
    Animation,
    Effect,
    Audio,
    UiGfx,
    FaceFx,
    Text,
    /// World-state placement layers (`vz_state_*` / `layers_static`) — the overlays `edit_world`
    /// and `activate_layer` operate on. They are the Level page's, not a tab of Inspect.
    Layer,
}

impl Kind {
    pub const ALL: [Kind; 9] = [
        Kind::Model,
        Kind::Texture,
        Kind::Animation,
        Kind::Effect,
        Kind::Audio,
        Kind::UiGfx,
        Kind::FaceFx,
        Kind::Text,
        Kind::Layer,
    ];

    /// Inspect's tabs.
    pub const TABS: [Kind; 8] = [
        Kind::Model,
        Kind::Texture,
        Kind::Animation,
        Kind::Effect,
        Kind::Audio,
        Kind::UiGfx,
        Kind::FaceFx,
        Kind::Text,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Model => "MODELS",
            Kind::Texture => "TEXTURES",
            Kind::Animation => "ANIMATIONS",
            Kind::Effect => "EFFECTS",
            Kind::Audio => "AUDIO",
            Kind::UiGfx => "UI / GFX",
            Kind::FaceFx => "FACEFX",
            Kind::Text => "FONTS & TEXT",
            Kind::Layer => "WORLD LAYERS",
        }
    }

    /// Short label for the category strip, where eight of them share one row.
    pub fn short(self) -> &'static str {
        match self {
            Kind::Model => "Models",
            Kind::Texture => "Textures",
            Kind::Animation => "Anims",
            Kind::Effect => "VFX",
            Kind::Audio => "Audio",
            Kind::UiGfx => "UI",
            Kind::FaceFx => "FaceFX",
            Kind::Text => "Text",
            Kind::Layer => "Layers",
        }
    }

    /// The ASET type ids that belong to this category.
    ///
    /// Ids without a constant in `mercs2_formats::types` are spelled numerically and named in a
    /// comment; they come from `aset_type_ids::type_id_for_type_hash`, which is the registry.
    pub fn type_ids(self) -> &'static [u32] {
        use mercs2_formats::types::*;
        match self {
            Kind::Model => &[TYPE_ID_MODEL],
            Kind::Texture => &[TYPE_ID_TEXTURE],
            Kind::Animation => &[TYPE_ID_ANIMATION],
            Kind::Effect => &[TYPE_ID_EFFECT, TYPE_ID_FX_DICTIONARY],
            // wavebank, soundbank, sounddb(13)
            Kind::Audio => &[TYPE_ID_WAVEBANK, TYPE_ID_SOUNDBANK, 13],
            Kind::UiGfx => &[TYPE_ID_CFX_PACK],
            // facefx_animset(5), facefx_actor(34)
            Kind::FaceFx => &[5, 34],
            Kind::Text => &[TYPE_ID_FONT, TYPE_ID_STRINGDB],
            Kind::Layer => &[TYPE_ID_LAYER],
        }
    }

    pub fn preview(self) -> Preview {
        match self {
            Kind::Model => Preview::Render,
            Kind::Texture => Preview::Plate,
            Kind::Animation => Preview::View("plays on the hero, the model you choose for clips"),
            Kind::Effect => Preview::View("plays on the pedestal, in the game's own particle sim"),
            Kind::Audio => Preview::None("playback is not wired into the Library yet"),
            Kind::UiGfx => Preview::View("plays in the viewport"),
            Kind::FaceFx => Preview::View("an actor shows its face poses; a set plays on the character it belongs to"),
            Kind::Text => Preview::View("a string table opens every table side by side; a font, its pages and glyphs"),
            Kind::Layer => Preview::View("every entity of the layer, where the layer places it"),
        }
    }
}

#[derive(Clone)]
pub struct AssetRow {
    pub hash: u32,
    /// The ASET type id of the row's asset (one of its [`Kind::type_ids`]): a Text row is a font or
    /// a string table, an Effects row an effect or the fxdict.
    pub type_id: u32,
    pub block: u16,
    /// The source the row previews from: a wad of the open stack (0 = base, 1.. = overlays;
    /// last-wins), else the first side WAD that holds it (`stack.len() + i`).
    pub src: usize,
    /// Every other source that holds the hash, stack before side WADs.
    pub others: Vec<usize>,
    /// Registry name, when the hash reverses (most placeable content does).
    pub name: Option<String>,
    /// A spawn template's view of a character kit: the template's `Name`. The row loads the kit
    /// (`hash`) showing that template's outfit (`app::KitOutfits`). `None` for an asset row.
    pub template: Option<String>,
    /// A template row's `FactionMarker` (`mercs2_formats::mixr::KitTemplate::faction`): the faction
    /// is the template's, not its kit's. `None` for an asset row.
    pub faction: Option<u32>,
    /// An effect row with no name: the `Name`s of the templates that start it.
    pub started_by: Option<String>,
    /// A model row: what the world's templates that name the model are, by the engine's rule
    /// (`mercs2_engine::worldutil::TemplateRecords::archetypes`: the physics record a template
    /// carries), each archetype once. Empty when no template names the model or every one is a prop.
    pub archetypes: Vec<Archetype>,
}

impl AssetRow {
    /// List label: the template name for a template row, else the registry name when known, else
    /// the raw hash.
    pub fn label(&self) -> String {
        if let Some(t) = &self.template {
            return t.clone();
        }
        match (&self.name, &self.started_by) {
            (Some(n), _) => n.clone(),
            (None, Some(s)) => format!("started by {s}"),
            (None, None) => format!("0x{:08X}", self.hash),
        }
    }

    /// Whether this row is model `hash` showing `template`'s outfit (`None`: no template). A kit's
    /// template rows all share the kit's hash, so the hash alone names every one of them.
    pub fn is(&self, hash: u32, template: Option<&str>) -> bool {
        self.hash == hash && self.template.as_deref() == template
    }

    /// The faction this row lists under in an Inspect Lens: a template row by its own
    /// `FactionMarker`, named through `labels` ([`faction_labels`]); any other row by its name's
    /// prefix before the first `_`, upper-case. A row with neither shows its hash, the way an
    /// unnamed row is labelled everywhere.
    pub fn faction_group(&self, labels: &HashMap<u32, String>) -> String {
        if let Some(f) = self.faction {
            return labels.get(&f).cloned().unwrap_or_else(|| format!("0x{f:08X}"));
        }
        match &self.name {
            Some(n) => n.split('_').next().unwrap_or(n).to_ascii_uppercase(),
            None => format!("0x{:08X}", self.hash),
        }
    }

    /// Vehicle class for the Model Workbench inventory, or `None` if not a vehicle, in the 12-type
    /// taxonomy of
    /// [`docs/reverse_engineer/valid_model_structure_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/valid_model_structure_map.md) §6.
    ///
    /// A model a vehicle template names ([`Self::archetypes`]) is a vehicle whatever its name says,
    /// and with no name at all. Its class is the one its name spells ([`named_vehicle_class`]) when
    /// the template's physics simulates that class ([`simulates`]): a truck and a car both run on
    /// `_CarPhysicsV2`, and only the name tells them apart. A name that spells no class, or one the
    /// physics does not simulate, leaves the physics' own class ([`drive_class`]); templates of
    /// several physics with no such name leave `other`.
    ///
    /// A model no vehicle template names is classed by its name alone. The support aircraft, the
    /// destroyers and the emplaced guns are among them: their templates carry no vehicle physics.
    pub fn vehicle_class(&self) -> Option<&'static str> {
        let named = self.name.as_deref().and_then(named_vehicle_class);
        let drives: Vec<VehicleClass> = self
            .archetypes
            .iter()
            .filter_map(|a| match a {
                Archetype::Vehicle(c) => Some(*c),
                _ => None,
            })
            .collect();
        if drives.is_empty() {
            return named;
        }
        if let Some(c) = named.filter(|c| drives.iter().any(|d| simulates(*d).contains(c))) {
            return Some(c);
        }
        match drives.as_slice() {
            [d] => Some(drive_class(*d)),
            _ => Some("other"),
        }
    }

    /// The browser's grouping bucket for this asset: a vehicle by its class
    /// ([`Self::vehicle_class`]), a model a character template names ([`Self::archetypes`]) under
    /// Character, and every other named model by the `<faction>_<domain>_…` naming convention
    /// (characters / buildings / weapons / props / world-state / other). Drives the grouped model
    /// navigator. `Unnamed` = hash-only rows no vehicle or character template names.
    pub fn category(&self) -> &'static str {
        if self.template.is_some() {
            return "Character";
        }
        if let Some(c) = self.vehicle_class() {
            return vehicle_display(c);
        }
        if self.archetypes.contains(&Archetype::Character) {
            return "Character";
        }
        let Some(name) = self.name.as_ref() else { return "Unnamed" };
        let n = name.to_ascii_lowercase();
        if n.contains("hum_") || n.contains("_hum") || n.contains("civ_") || n.contains("merc") {
            "Character"
        } else if n.contains("_bld") || n.contains("building") || n.contains("_hq") {
            "Building"
        } else if n.contains("_wpn") || n.contains("weapon") {
            "Weapon"
        } else if n.contains("vz_state") || n.contains("_state_") {
            "World state"
        } else if n.contains("_prop")
            || n.contains("_env")
            || n.contains("debris")
            || n.contains("foliage")
            || n.contains("plant")
            || n.contains("tree")
        {
            "Prop / scenery"
        } else if n.contains("_veh") {
            "Vehicle (other)"
        } else {
            "Other"
        }
    }
}

/// Where an ANIMS or FACEFX row lists: its group header, an optional sub-group under it, and the
/// row's text within them (the name with what the groups already say taken off). [`name_group`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameGroup {
    pub header: String,
    pub sub: Option<String>,
    pub short: String,
}

/// The header of the named rows that follow none of [`name_group`]'s conventions.
pub const GROUP_OTHER: &str = "OTHER";
/// The header of the hash-only rows.
pub const GROUP_UNNAMED: &str = "UNNAMED";
/// The header of the vehicle-hijack clips.
pub const GROUP_HIJACK: &str = "HIJACK";

/// The group of an animation or FaceFX name, from the naming conventions the retail names follow
/// (tokens split on `_`, matched ignoring case), tried in this order:
///
/// * `<PREFIX><n>_<Job|Contract>_<rest>` — a briefing (`ALL01_Contract_Briefing_No_Starter-Chris`,
///   `GUR_Job_Briefing_Diaz`): under `PREFIX`, in `Contract 01` / `Job`, the row reading `rest`.
/// * `<prefix>_<who>_<job|contract>_<rest>` — one character's briefing set
///   (`player_chris_job_briefing_idle`, `all_starter02_job_briefing_spiel`): under `PREFIX`, in `who`.
/// * any later token ending in `hijack` — a vehicle hijack (`all_ah1z_driverdoor_actionhijack_…`,
///   `pmc04_solano_actionhijack_chris`): under [`GROUP_HIJACK`], in the second token.
/// * `<prefix>_hum_<who>` — a character's face rig (`pmc_hum_mattias`): under `PREFIX`.
///
/// Anything else is under [`GROUP_OTHER`] with its whole name; no name, [`GROUP_UNNAMED`].
pub fn name_group(name: Option<&str>) -> NameGroup {
    let Some(name) = name else {
        return NameGroup { header: GROUP_UNNAMED.into(), sub: None, short: String::new() };
    };
    let t: Vec<&str> = name.split('_').collect();
    let is = |i: usize, words: &[&str]| t.get(i).is_some_and(|w| words.iter().any(|x| w.eq_ignore_ascii_case(x)));
    let rest = |from: usize| t[from..].join(" · ");
    let title = |w: &str| {
        let lower = w.to_ascii_lowercase();
        let mut c = lower.chars();
        c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default()
    };
    const JOB: &[&str] = &["job", "contract"];
    if t.len() > 2 && is(1, JOB) {
        let (letters, digits) = t[0].split_at(t[0].find(|c: char| c.is_ascii_digit()).unwrap_or(t[0].len()));
        if !letters.is_empty() && letters.chars().all(|c| c.is_ascii_alphabetic()) && digits.chars().all(|c| c.is_ascii_digit()) {
            let sub = if digits.is_empty() { title(t[1]) } else { format!("{} {digits}", title(t[1])) };
            return NameGroup { header: letters.to_ascii_uppercase(), sub: Some(sub), short: rest(2) };
        }
    }
    if t.len() > 3 && is(2, JOB) {
        return NameGroup { header: t[0].to_ascii_uppercase(), sub: Some(t[1].to_ascii_lowercase()), short: rest(2) };
    }
    if t.len() > 2 && t[2..].iter().any(|w| w.to_ascii_lowercase().ends_with("hijack")) {
        return NameGroup { header: GROUP_HIJACK.into(), sub: Some(t[1].to_ascii_lowercase()), short: rest(2) };
    }
    if t.len() > 2 && is(1, &["hum"]) {
        return NameGroup { header: t[0].to_ascii_uppercase(), sub: None, short: rest(1) };
    }
    NameGroup { header: GROUP_OTHER.into(), sub: None, short: name.to_string() }
}

/// What opens each Scaleform movie, from `data/ui_movies.tsv`: lower-cased name → (group, parent).
fn ui_movies() -> &'static HashMap<String, (String, Option<String>)> {
    static TABLE: std::sync::OnceLock<HashMap<String, (String, Option<String>)>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        include_str!("../data/ui_movies.tsv")
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
            .skip(1)
            .map(|l| {
                let c: Vec<&str> = l.split('\t').collect();
                let parent = c.get(2).filter(|p| !p.is_empty()).map(|p| p.to_string());
                (c[0].to_ascii_lowercase(), (c[1].to_string(), parent))
            })
            .collect()
    })
}

/// The group of a UI movie: what opens it in the game (`data/ui_movies.tsv`), a movie another one
/// loads into itself in its parent's sub-group, so the PDA's tabs sit under `topbar`. A named movie the
/// table does not hold is under [`GROUP_OTHER`]; no name, [`GROUP_UNNAMED`].
pub fn ui_group(name: Option<&str>) -> NameGroup {
    let Some(name) = name else {
        return NameGroup { header: GROUP_UNNAMED.into(), sub: None, short: String::new() };
    };
    match ui_movies().get(&name.to_ascii_lowercase()) {
        Some((group, parent)) => NameGroup { header: group.clone(), sub: parent.clone(), short: name.to_string() },
        None => NameGroup { header: GROUP_OTHER.into(), sub: None, short: name.to_string() },
    }
}

/// The group a row of `kind` lists under, for the tabs whose lists group by name
/// ([`name_group`] for Anims and FaceFX, [`ui_group`] for UI).
pub fn row_group(kind: Kind, name: Option<&str>) -> NameGroup {
    match kind {
        Kind::UiGfx => ui_group(name),
        _ => name_group(name),
    }
}

/// The order [`name_group`] headers list in: by name, then [`GROUP_OTHER`], then [`GROUP_UNNAMED`].
pub fn name_group_rank(header: &str) -> (u8, &str) {
    match header {
        GROUP_OTHER => (1, header),
        GROUP_UNNAMED => (2, header),
        _ => (0, header),
    }
}

#[cfg(test)]
mod ui_group_tests {
    use super::{ui_group, ui_movies, GROUP_OTHER, GROUP_UNNAMED};

    /// A PDA tab sits under `topbar`, which loads it; `topbar` heads its own group; a movie nothing is
    /// known to open is OTHER, a hash-only row UNNAMED; names match ignoring case.
    #[test]
    fn a_movie_lists_under_what_opens_it() {
        let g = ui_group(Some("Database"));
        assert_eq!((g.header.as_str(), g.sub.as_deref(), g.short.as_str()), ("PDA", Some("topbar"), "Database"));
        let g = ui_group(Some("TOPBAR"));
        assert_eq!((g.header.as_str(), g.sub.as_deref()), ("PDA", None));
        assert_eq!(ui_group(Some("snatch_moment")).header, GROUP_OTHER);
        assert_eq!(ui_group(None).header, GROUP_UNNAMED);
    }

    /// Every row of `data/ui_movies.tsv` names a group and its evidence, and a parent is a movie the
    /// table lists in the same group.
    #[test]
    fn the_table_is_whole() {
        let body = include_str!("../data/ui_movies.tsv");
        for line in body.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).skip(1) {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c.len(), 4, "{line}");
            assert!(!c[1].is_empty() && !c[3].is_empty(), "{line}");
            if !c[2].is_empty() {
                let parent = ui_movies().get(&c[2].to_ascii_lowercase()).unwrap_or_else(|| panic!("{line}: parent not listed"));
                assert_eq!(parent.0, c[1], "{line}: parent in another group");
            }
        }
    }
}

#[cfg(test)]
mod name_group_tests {
    use super::{name_group, NameGroup};

    fn g(name: &str) -> (String, Option<String>, String) {
        let NameGroup { header, sub, short } = name_group(Some(name));
        (header, sub, short)
    }

    /// Retail ANIMS and FACEFX names, one per convention.
    #[test]
    fn retail_names_group_by_their_convention() {
        let s = |x: &str| Some(x.to_string());
        assert_eq!(g("ALL01_Contract_Briefing_No_Starter-Chris"), ("ALL".into(), s("Contract 01"), "Briefing · No · Starter-Chris".into()));
        assert_eq!(g("all01_contract_briefing_yes_herochair-chris").1, s("Contract 01"));
        assert_eq!(g("ALL_Job_Briefing_Conrad"), ("ALL".into(), s("Job"), "Briefing · Conrad".into()));
        // The number is kept as written: GUR001 and GUR01 are two contracts as far as the names say.
        assert_eq!(g("GUR001_Contract_Briefing_Chris").1, s("Contract 001"));
        assert_eq!(g("player_chris_job_briefing_idle"), ("PLAYER".into(), s("chris"), "job · briefing · idle".into()));
        assert_eq!(g("all_starter02_job_briefing_greeting_angry"), ("ALL".into(), s("starter02"), "job · briefing · greeting · angry".into()));
        assert_eq!(
            g("all_ah1z_driverdoor_actionhijack_getin_section01_fb"),
            ("HIJACK".into(), s("ah1z"), "driverdoor · actionhijack · getin · section01 · fb".into())
        );
        assert_eq!(g("all_mi35_drivervehicle_solanoactionhijack_getin_section01_fb").1, s("mi35"));
        assert_eq!(g("pmc04_solano_actionhijack_chris"), ("HIJACK".into(), s("solano"), "actionhijack · chris".into()));
        assert_eq!(g("pmc_hum_mattias"), ("PMC".into(), None, "hum · mattias".into()));
        assert_eq!(g("gr_hum_boss_fake"), ("GR".into(), None, "hum · boss · fake".into()));
        assert_eq!(g("all_aisoldiermale_bare_upright_idle_fb"), ("OTHER".into(), None, "all_aisoldiermale_bare_upright_idle_fb".into()));
        assert_eq!(g("wxfm0u"), ("OTHER".into(), None, "wxfm0u".into()));
        assert_eq!(name_group(None).header, "UNNAMED");
    }
}

/// Display-cased category name for a `vehicle_class()` token.
fn vehicle_display(c: &str) -> &'static str {
    match c {
        "helicopter" => "Helicopter",
        "tank" => "Tank",
        "apc" => "APC",
        "vtol" => "VTOL",
        "jet" => "Jet",
        "car" => "Car",
        "truck" => "Truck",
        "van" => "Van",
        "semi" => "Semi",
        "trailer" => "Trailer",
        "towed" => "Towed",
        "motorcycle" => "Motorcycle",
        "boat" => "Boat",
        _ => "Vehicle (other)",
    }
}

/// The order the model navigator lists its category groups in.
pub const CATEGORY_ORDER: &[&str] = &[
    "Helicopter", "Tank", "APC", "VTOL", "Jet", "Car", "Truck", "Van", "Semi", "Trailer", "Towed",
    "Motorcycle", "Boat", "Vehicle (other)", "Character", "Building", "Weapon", "Prop / scenery",
    "World state", "Other", "Unnamed",
];

/// Sort rank for a category (unknown categories sort last).
pub fn category_order(cat: &str) -> usize {
    CATEGORY_ORDER.iter().position(|&c| c == cat).unwrap_or(CATEGORY_ORDER.len())
}

/// The vehicle class a model name spells: the token after `_veh_` in
/// `<faction>_veh_<class>_<name>`, through [`classify_vehicle_token`]. `None` for a name with no
/// `_veh_` token.
pub fn named_vehicle_class(name: &str) -> Option<&'static str> {
    let n = name.to_ascii_lowercase();
    let cls = n.split("_veh_").nth(1)?.split('_').next().unwrap_or("");
    Some(classify_vehicle_token(cls))
}

/// The class of a vehicle known only by its physics: `_CarPhysicsV2` is a car, `_TankPhysics` a
/// tank, `_BoatPhysics` a boat, `_HelicopterPhysics` a helicopter, `_JetPhysics` a jet.
pub fn drive_class(d: VehicleClass) -> &'static str {
    match d {
        VehicleClass::Car => "car",
        VehicleClass::Bike => "motorcycle",
        VehicleClass::Tank => "tank",
        VehicleClass::Boat => "boat",
        VehicleClass::Helicopter => "helicopter",
        VehicleClass::Jet => "jet",
    }
}

/// The name classes a physics simulates: every class retail's vehicle templates pair it with
/// (`mercs2_probe model-names` prints the pairs). The wheeled APCs run on the car physics and the
/// tracked ones on the tank physics; the F-35B has a helicopter template and a jet one.
pub fn simulates(d: VehicleClass) -> &'static [&'static str] {
    match d {
        VehicleClass::Car => &["car", "truck", "van", "semi", "trailer", "towed", "motorcycle", "apc"],
        VehicleClass::Bike => &["motorcycle"],
        VehicleClass::Tank => &["tank", "apc"],
        VehicleClass::Boat => &["boat"],
        VehicleClass::Helicopter => &["helicopter", "vtol"],
        VehicleClass::Jet => &["jet", "vtol"],
    }
}

/// Normalise a `_veh_<token>_` class token into the model-structure-map taxonomy.
pub fn classify_vehicle_token(cls: &str) -> &'static str {
    if cls.contains("heli") || cls.starts_with("uh1") || cls.contains("huey") || cls.contains("copter") {
        "helicopter"
    } else if cls.contains("boat") || cls.contains("ship") {
        "boat"
    } else if cls.contains("tank") {
        "tank"
    } else if cls.contains("apc") {
        "apc"
    } else if cls.contains("vtol") || cls.contains("f35") || cls.contains("harrier") {
        "vtol"
    } else if cls.contains("moto") || cls.contains("bike") {
        "motorcycle"
    } else if cls.contains("semi") {
        "semi"
    } else if cls.contains("trailer") {
        "trailer"
    } else if cls.contains("van") {
        "van"
    } else if cls.contains("towed") || cls.contains("artillery") || cls.contains("howitzer") {
        "towed"
    } else if cls.contains("truck") {
        "truck"
    } else if cls == "car" || cls.contains("car") {
        "car"
    } else if cls.contains("jet") || cls.contains("plane") || cls.contains("a10") || cls.contains("f117") {
        "jet"
    } else {
        "other"
    }
}

/// The names of an effect's templates for its row: the first, then how many more.
fn started_by_label(starters: &[crate::vfxview::StartedBy]) -> Option<String> {
    let first = &starters.first()?.template;
    Some(match starters.len() {
        1 => first.clone(),
        n => format!("{first} +{}", n - 1),
    })
}

#[derive(Clone)]
pub struct AssetIndex {
    /// One row list per [`Kind`], parallel to `Kind::ALL`. A `Vec` of lists rather than a field
    /// per category: eight named fields would need eight matches to iterate, and the two that
    /// existed already had to be listed by hand in `rows`, `build` and `apply_names`.
    rows: Vec<Vec<AssetRow>>,
    pub names: HashMap<u32, String>,
    /// The world's templates that name a model (`mercs2_formats::mixr::kit_templates`), as given to
    /// [`Self::add_kit_templates`] — what a kit preview reads its outfits from.
    pub kit_templates: Vec<mercs2_formats::mixr::KitTemplate>,
    /// Every world template that names a model — what [`faction_labels`] learns its pairs from.
    pub world_templates: Vec<mercs2_formats::mixr::KitTemplate>,
    /// Every template's `Rotor` records with the keys that carry them — what a vehicle preview reads
    /// its rotors from (`mercs2_formats::rotor::model_rotors_in` over [`Self::world_templates`]).
    pub rotor_records: Vec<(Vec<u32>, mercs2_formats::rotor::RotorRecord)>,
    /// The keys of the templates carrying `_HelicopterPhysics` (`mercs2_formats::rotor::helicopter_keys`):
    /// a model one of them names spins its rotors at that physics' rotor speed.
    pub helicopter_keys: std::collections::BTreeSet<u32>,
    /// Each `FactionMarker`'s group label ([`faction_labels`]), kept current with the names.
    pub faction_labels: HashMap<u32, String>,
    /// The templates that start each effect, by the effect's hash.
    pub effect_starters: HashMap<u32, Vec<crate::vfxview::StartedBy>>,
    /// The source a level is open from: Inspect lists only that source's rows, while the rest of the
    /// stack still resolves what those rows reference. `None` lists everything.
    pub level_src: Option<usize>,
    /// Every ASET type id of the stack and side WADs, with the hashes its rows carry, sorted and
    /// unique: the lists of a type no [`Kind`] claims (terrain meshes, scripts, templates).
    pub by_type: HashMap<u32, Vec<u32>>,
    /// The PTHS path of every block a layer's ASET row names in the stack, sorted and unique: the
    /// blocks a manifest's `layer` may name in full (`GameStack::layer_block`).
    pub layer_blocks: Vec<String>,
}

/// Each `FactionMarker` value, labelled with the model-name prefix it pairs with most often across
/// `templates` whose model has a name (upper-case, e.g. `HUD_faction_AN` → `AL`) — the spelling the
/// rest of the catalog groups under. Prefixes tied for most are joined with `/`. A marker no named
/// template carries has no label.
pub fn faction_labels(
    templates: &[mercs2_formats::mixr::KitTemplate],
    names: &HashMap<u32, String>,
) -> HashMap<u32, String> {
    let mut pairs: HashMap<u32, std::collections::BTreeMap<String, usize>> = HashMap::new();
    for t in templates {
        let (Some(f), Some(model)) = (t.faction, names.get(&t.model)) else { continue };
        let prefix = model.split('_').next().unwrap_or(model).to_ascii_uppercase();
        *pairs.entry(f).or_default().entry(prefix).or_default() += 1;
    }
    pairs
        .into_iter()
        .map(|(f, counts)| {
            let top = counts.values().copied().max().unwrap_or(0);
            let label: Vec<String> = counts.into_iter().filter(|(_, n)| *n == top).map(|(p, _)| p).collect();
            (f, label.join("/"))
        })
        .collect()
}

impl AssetIndex {
    pub fn rows(&self, kind: Kind) -> &[AssetRow] {
        self.rows
            .get(Kind::ALL.iter().position(|k| *k == kind).unwrap_or(0))
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// The 3D models. Kept as a named accessor because most of the app is about them.
    pub fn models(&self) -> &[AssetRow] {
        self.rows(Kind::Model)
    }

    pub fn textures(&self) -> &[AssetRow] {
        self.rows(Kind::Texture)
    }

    /// Whether Inspect lists `row`: everything, or with a level open, what that level's WAD holds.
    pub fn in_level(&self, row: &AssetRow) -> bool {
        self.level_src.is_none_or(|s| row.src == s)
    }

    /// How many assets a category lists — for the category strip's counts.
    pub fn count(&self, kind: Kind) -> usize {
        match self.level_src {
            None => self.rows(kind).len(),
            Some(_) => self.rows(kind).iter().filter(|r| self.in_level(r)).count(),
        }
    }

    /// Build the catalog from EVERY open WAD's ASET table (base + overlays, in stack order — a
    /// later wad's row wins, the game's patch rule), then the `side` WADs
    /// (`mercs2_quartermaster::game::side_wad_files`),
    /// which add the hashes the stack does not hold and are listed as other sources of the ones it
    /// does. ALL model ASETs are listed, not just
    /// primaries: shared/instanced meshes (recruits like Misha/Ewan/Fiona, costume skins, world
    /// props) ride as SUB-ENTRIES and have no primary row — `extract_container` falls back to
    /// sub-entries, so they load fine once listed. `names` may be empty at boot — the app loads
    /// the (multi-second) name corpora on a background thread and calls [`Self::apply_names`]
    /// when they arrive, so the window opens immediately.
    pub fn build(wads: &[wad::Wad], side: &[wad::Wad], names: HashMap<u32, String>) -> AssetIndex {
        // type_id -> which category it lands in, derived from `Kind::type_ids` so the mapping is
        // stated once. An id no category claims is skipped rather than guessed at.
        let mut of_type: HashMap<u32, usize> = HashMap::new();
        for (i, k) in Kind::ALL.iter().enumerate() {
            for t in k.type_ids() {
                of_type.insert(*t, i);
            }
        }
        let mut buckets: Vec<HashMap<u32, AssetRow>> =
            (0..Kind::ALL.len()).map(|_| HashMap::new()).collect();
        let n = wads.len();
        let mut by_type: HashMap<u32, Vec<u32>> = HashMap::new();
        let layer_blocks: std::collections::BTreeSet<String> = wads
            .iter()
            .flat_map(|w| {
                wad::aset_blocks_for_type_id(w, mercs2_formats::types::TYPE_ID_LAYER)
                    .into_iter()
                    .map(|b| w.block_path(b).to_string())
            })
            .collect();
        for (src, w) in wads.iter().chain(side).enumerate() {
            let primary_block: HashMap<u32, u16> = wad::model_list(w).into_iter().collect();
            for (hash, ty, _) in wad::all_asets(w) {
                by_type.entry(ty).or_default().push(hash);
                let Some(&i) = of_type.get(&ty) else { continue };
                // Only models carry a primary block here; the rest are reached through their own
                // ASET row, so 0 is the honest "not resolved by this index" value.
                let block = if ty == wad::MODEL_ASET_TYPE_ID {
                    primary_block.get(&hash).copied().unwrap_or(0)
                } else {
                    0
                };
                let fresh = AssetRow { hash, type_id: ty, block, src, others: Vec::new(), name: None, template: None, faction: None, started_by: None, archetypes: Vec::new() };
                match buckets[i].get_mut(&hash) {
                    None => {
                        buckets[i].insert(hash, fresh);
                    }
                    Some(r) if r.src == src => {}
                    // A later stack wad wins; the copy it shadows is another source.
                    Some(r) if src < n => {
                        let shadowed = r.src;
                        *r = AssetRow { others: std::mem::take(&mut r.others), ..fresh };
                        r.others.push(shadowed);
                    }
                    Some(r) => {
                        if !r.others.contains(&src) {
                            r.others.push(src);
                        }
                    }
                }
            }
        }
        let mut idx = AssetIndex {
            rows: buckets.into_iter().map(|b| b.into_values().collect()).collect(),
            names: HashMap::new(),
            kit_templates: Vec::new(),
            world_templates: Vec::new(),
            rotor_records: Vec::new(),
            helicopter_keys: std::collections::BTreeSet::new(),
            faction_labels: HashMap::new(),
            effect_starters: HashMap::new(),
            level_src: None,
            by_type: by_type
                .into_iter()
                .map(|(ty, mut hs)| {
                    hs.sort_unstable();
                    hs.dedup();
                    (ty, hs)
                })
                .collect(),
            layer_blocks: layer_blocks.into_iter().collect(),
        };
        idx.apply_names(names);
        idx
    }

    /// Add one model row per kit template (`app::load_kit_templates`: a template that picks a
    /// character-kit outfit), labelled by the template's `Name`, beside its kit's own row. A template
    /// whose model has no row in the catalog adds nothing. `world` is every template that names a
    /// model, which the faction labels are learned from. The rotor records and helicopter keys are
    /// kept for vehicle previews. Every model row takes the archetypes of the templates that name it
    /// ([`AssetRow::archetypes`]). Returns how many rows were added.
    pub fn add_kit_templates(&mut self, t: &crate::app::KitTemplates) -> usize {
        let (templates, world) = (&t.kits, &t.all);
        let Some(mi) = Kind::ALL.iter().position(|k| *k == Kind::Model) else { return 0 };
        self.world_templates = world.to_vec();
        self.rotor_records = t.rotors.clone();
        self.helicopter_keys = t.helicopters.clone();
        self.effect_starters = t.effect_starters.clone();
        for r in self.rows[mi].iter_mut() {
            r.archetypes = t.archetypes.get(&r.hash).cloned().unwrap_or_default();
        }
        let mut added = Vec::new();
        for t in templates {
            let (Some(name), Some(kit)) = (&t.name, self.rows[mi].iter().find(|r| r.hash == t.model && r.template.is_none()))
            else {
                continue;
            };
            added.push(AssetRow { template: Some(name.clone()), faction: t.faction, ..kit.clone() });
        }
        let n = added.len();
        self.rows[mi].extend(added);
        self.kit_templates = templates.to_vec();
        let names = std::mem::take(&mut self.names);
        self.apply_names(names);
        n
    }

    /// Attach a (new) hash→name map: resolve every row's label and re-sort — named assets first
    /// (alphabetical), unnamed by hash, so the browsable content sits up top.
    pub fn apply_names(&mut self, names: HashMap<u32, String>) {
        self.names = names;
        let order = |a: &AssetRow, b: &AssetRow| match (&a.name, &b.name) {
            (Some(x), Some(y)) => x.cmp(y),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.hash.cmp(&b.hash),
        };
        for rows in self.rows.iter_mut() {
            for r in rows.iter_mut() {
                r.name = self.names.get(&r.hash).cloned();
                r.started_by = self.effect_starters.get(&r.hash).and_then(|s| started_by_label(s));
            }
            rows.sort_by(order);
        }
        self.faction_labels = faction_labels(&self.world_templates, &self.names);
    }
}

/// The workshop's bundled reference data (`workshop_data/`): everything the tool consults that
/// is NOT a game-distributed file — the merged name pack, registry rows, spawnable templates,
/// ECS schemas, the decompiled-Lua corpus. Built by `--pack-data`, resolved here so the app runs
/// self-contained (no repo checkout needed). Resolution is [`crate::chains::data`]: this run's
/// choice, `MERCS2_WORKSHOP_DATA`, the saved setting, then `workshop_data/` next to the exe, a
/// `workshop_data/` walk-up from the CWD, and the copy [`crate::fetch`] installs.
///
/// A source a person set that is not a COMPLETE bundle (it holds [`BUNDLE_MANIFEST`], which
/// `--pack-data` writes after every other file) is an error naming it — never passed over for the
/// next source. The searched steps count only a complete bundle, so the committed, partial
/// `workshop_data/` of a repo checkout (the audio manifest, no `names.bin`) does not count.
///
/// The downloaded copy counts only when it is the pinned bundle ([`crate::chains::data_chain`]);
/// when one is there but is not, the error says why.
///
/// This is the lookup alone; [`require_data_home`] adds the automatic download.
pub fn data_home() -> Result<PathBuf, String> {
    let chain = crate::chains::data();
    chain.in_use().map(Path::to_path_buf).ok_or_else(|| {
        let mut e = chain.unresolved("the reference data");
        if let Some(note) = unpinned_download_note(crate::fetch::installed_dir()) {
            e.push_str(&format!("\n  {note}"));
        }
        e
    })
}

/// Why the downloaded copy at `dir` is passed over, when it is a complete bundle that is not the
/// pinned one ([`crate::fetch::installed_pin_mismatch`]); `None` when there is no such copy.
fn unpinned_download_note(dir: Option<PathBuf>) -> Option<String> {
    let dir = dir.filter(|d| crate::chains::is_complete_bundle(d))?;
    crate::fetch::installed_pin_mismatch(&dir)
        .map(|why| format!("the downloaded copy is not the pinned bundle, so it is not used: {why}"))
}

/// The file `--pack-data` writes last into a bundle; its presence is what makes a folder a
/// complete bundle for [`data_home`].
pub const BUNDLE_MANIFEST: &str = "manifest.json";

/// The reference bundle, found through [`data_home`] or, when nothing is set and none is found,
/// downloaded and installed through [`crate::fetch::install`]. A source a person set that is broken
/// is an error, never downloaded over. A failed download is an error carrying where to download
/// the bundle by hand and where to put it. `report` receives the download's stage for the boot
/// loading screen.
pub fn require_data_home(report: &mut impl FnMut(f32, &'static str)) -> Result<PathBuf, String> {
    let chain = crate::chains::data();
    if let Some(home) = chain.in_use() {
        return Ok(home.to_path_buf());
    }
    if !chain.is_empty() {
        return Err(chain.unresolved("the reference data"));
    }
    report(0.02, "reference data (downloading workshop_data)");
    if let Some(note) = unpinned_download_note(crate::fetch::installed_dir()) {
        eprintln!("[data] {note}; the pinned install replaces it");
    }
    eprintln!(
        "[data] no complete workshop_data bundle found — downloading {} from {}",
        crate::fetch::ASSET,
        crate::fetch::release_page()
    );
    let installed = crate::fetch::install(&mut |e| {
        if let crate::fetch::Event::Progress(m) = e {
            eprintln!("[data] {m}");
        }
    })
    .map_err(|e| {
        format!(
            "no complete workshop_data reference bundle found (a folder holding {BUNDLE_MANIFEST}; \
             searched MERCS2_WORKSHOP_DATA, the Settings data folder, workshop_data next to the \
             executable, workshop_data in the working directory and its parents, and the downloaded \
             copy), and downloading it failed: {e}. {}",
            crate::fetch::manual_install_help()
        )
    })?;
    eprintln!("[data] installed workshop_data to {}", installed.display());
    Ok(installed)
}

/// The full name map: the bundle's name pack (`workshop_data/names.bin`) overlaid by the embedded
/// ASET dictionary. An error when the bundle cannot be found or downloaded, or its pack is
/// missing or unreadable.
pub fn load_all_names() -> Result<HashMap<u32, String>, String> {
    load_all_names_staged(|_, _| {})
}

/// [`load_all_names`] with per-stage progress reporting (`fraction 0..1`, stage label) — drives
/// the app's boot loading screen.
pub fn load_all_names_staged(
    mut report: impl FnMut(f32, &'static str),
) -> Result<HashMap<u32, String>, String> {
    let home = require_data_home(&mut report)?;
    let pack = home.join("names.bin");
    if !pack.is_file() {
        return Err(format!(
            "the reference bundle {} has no names.bin. {}",
            home.display(),
            crate::fetch::manual_install_help()
        ));
    }
    report(0.10, "bundled name pack");
    let mut names = load_names_pack(&pack)?;
    // The curated ASET dictionary is applied last and overrides the pack.
    names.extend(embedded_aset_names());
    Ok(names)
}

/// The ASET hash→name dictionary compiled into the binary (`data/aset_names.tsv`, written by
/// `aset_export --embed-tsv` from the rainbow table and this crate's name fragments). Each entry's
/// name hashes to its key; a hash match alone does not prove the name is the one the game used.
const EMBEDDED_ASET_NAMES: &str = include_str!("../data/aset_names.tsv");

/// Parse [`EMBEDDED_ASET_NAMES`] (`0xHASH\tname` per line, `#` comments).
pub fn embedded_aset_names() -> HashMap<u32, String> {
    let mut out = HashMap::new();
    for line in EMBEDDED_ASET_NAMES.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let Some((h, name)) = line.split_once('\t') else { continue };
        if let Ok(h) = u32::from_str_radix(h.trim().trim_start_matches("0x"), 16) {
            out.insert(h, name.trim().to_string());
        }
    }
    out
}

/// The RAW corpora merge behind `--pack-data` when this crate's `data/production_names.json` is
/// absent, merged lowest→highest priority: the Jul-08 devkit strings, the bone-name candidates,
/// the rainbow table, the ASET-derived name fragments, then the live registry dump. The fragments
/// and the live registry dump are committed in this crate's `data/` ([`crate_data_file`]), the
/// block-string harvest in this repository's `docs/data/` ([`repo_data_file`]); every other source
/// is a dev-machine file named by `.mercs2-local.toml` (searched upward from `start`): the
/// `jul08_strings`, `bone_name_candidates` and `rainbow_table` keys. A missing key or file is an
/// error naming it.
pub fn load_all_names_raw(start: &Path) -> Result<HashMap<u32, String>, String> {
    use mercs2_formats::game_paths;
    // 57k authored strings from the devkit Xbox build — resolves engine command/message names
    // (SetStateOnMsg, KillObjectsLinkedToHP, …) that the retail exe strips.
    let mut names = load_name_lines(&game_paths::local_config_jul08_strings(start)?)?;
    names.extend(load_name_lines(&game_paths::local_config_bone_name_candidates(start)?)?);
    names.extend(load_rainbow_json(&game_paths::local_config_rainbow_table(start)?)?);
    // Names cracked from the WAD's own naming convention rather than a wordlist: a texture
    // `X_dm`/`X_nm`/`X_sm` names its own model `X`, so a named texture yields its model's exact
    // preimage. Textures resolve ~95% but models only ~46%, so this closes a gap the rainbow
    // table structurally cannot — it is what makes most unnamed vehicle/prop models (the whole
    // aircraft roster: A-10, AC-130, C-130, Predator, Pave Low, AH-1Z, MiG-27, …) browsable.
    // Produced by `wad_simulator --bin asset_gap_probe --emit`; every entry is a verified preimage.
    // The block-string harvest goes under the fragments: a fragment's name wins over a harvested one.
    names.extend(load_harvested_names(&repo_data_file("aset_block_strings.json")?)?);
    for f in ASET_NAME_FRAGMENTS {
        names.extend(load_rainbow_json(&crate_data_file(f)?)?);
    }
    names.extend(load_names_csv(&crate_data_file("live_registry_hashes.csv")?)?);
    Ok(names)
}

/// `<this crate>/data/<name>` in the checkout this binary was built from — the committed name
/// lookups (`data/README.md`) — or an error naming the missing file. Read by `--pack-data`, which
/// runs from a checkout; a released binary carries `names.bin` instead.
pub fn crate_data_file(name: &str) -> Result<PathBuf, String> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("data").join(name);
    if p.is_file() {
        Ok(p)
    } else {
        Err(format!(
            "{} is not a file (committed in the checkout {} was built from)",
            p.display(),
            env!("CARGO_PKG_NAME")
        ))
    }
}

/// `docs/data/<name>` of the checkout this binary was built from
/// ([`mercs2_formats::game_paths::repo_root`]) — the tooling tables the dev tools read and write —
/// or an error naming the missing file. Read only from a checkout, like [`crate_data_file`].
pub fn repo_data_file(name: &str) -> Result<PathBuf, String> {
    let p = mercs2_formats::game_paths::repo_root().join("docs").join("data").join(name);
    if p.is_file() {
        Ok(p)
    } else {
        Err(format!(
            "{} is not a file (committed in the checkout {} was built from)",
            p.display(),
            env!("CARGO_PKG_NAME")
        ))
    }
}

// ── names.bin: the merged hash→name map in a load-fast binary layout. ──
// magic "M2NAMES1" | u32 count | count × (u32 hash, u32 blob_offset) | u32 blob_len | blob
// (strings NUL-terminated in the blob; entries sorted by hash).
const NAMES_PACK_MAGIC: &[u8; 8] = b"M2NAMES1";

/// Write the merged name map as `names.bin` (see the format note above).
pub fn write_names_pack(path: &Path, names: &HashMap<u32, String>) -> std::io::Result<()> {
    let mut entries: Vec<(&u32, &String)> = names.iter().collect();
    entries.sort_by_key(|(h, _)| **h);
    let mut table = Vec::with_capacity(entries.len() * 8);
    let mut blob: Vec<u8> = Vec::new();
    for (h, n) in &entries {
        table.extend_from_slice(&h.to_le_bytes());
        table.extend_from_slice(&(blob.len() as u32).to_le_bytes());
        blob.extend_from_slice(n.as_bytes());
        blob.push(0);
    }
    let mut out = Vec::with_capacity(16 + table.len() + blob.len());
    out.extend_from_slice(NAMES_PACK_MAGIC);
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    out.extend_from_slice(&table);
    out.extend_from_slice(&(blob.len() as u32).to_le_bytes());
    out.extend_from_slice(&blob);
    std::fs::write(path, out)
}

/// How many names a `names.bin` holds, from its header alone — no blob parse, so the settings page
/// can validate a picked bundle without paying the full load. `None` if it is not a names pack.
pub fn names_pack_count(path: &Path) -> Option<u32> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 12];
    std::io::Read::read_exact(&mut f, &mut head).ok()?;
    if &head[0..8] != NAMES_PACK_MAGIC {
        return None;
    }
    Some(u32::from_le_bytes(head[8..12].try_into().ok()?))
}

/// Load `names.bin`; an error naming the file when it cannot be read or is not a well-formed pack.
pub fn load_names_pack(path: &Path) -> Result<HashMap<u32, String>, String> {
    let t0 = std::time::Instant::now();
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let bad = |what: &str| format!("{} is not a readable name pack: {what}", path.display());
    if data.len() < 16 || &data[0..8] != NAMES_PACK_MAGIC {
        return Err(bad("no M2NAMES1 header"));
    }
    let count = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
    let table_end = 12 + count * 8;
    if data.len() < table_end + 4 {
        return Err(bad("truncated entry table"));
    }
    let blob_len = u32::from_le_bytes([
        data[table_end],
        data[table_end + 1],
        data[table_end + 2],
        data[table_end + 3],
    ]) as usize;
    let blob = data
        .get(table_end + 4..table_end + 4 + blob_len)
        .ok_or_else(|| bad("truncated string blob"))?;
    let mut names = HashMap::with_capacity(count);
    for i in 0..count {
        let e = 12 + i * 8;
        let hash = u32::from_le_bytes([data[e], data[e + 1], data[e + 2], data[e + 3]]);
        let off = u32::from_le_bytes([data[e + 4], data[e + 5], data[e + 6], data[e + 7]]) as usize;
        let end = blob
            .get(off..)
            .and_then(|s| s.iter().position(|&b| b == 0))
            .ok_or_else(|| bad(&format!("entry {i} has no NUL-terminated name")))?
            + off;
        names.insert(hash, String::from_utf8_lossy(&blob[off..end]).into_owned());
    }
    eprintln!(
        "[names] {} names from bundled pack {} ({:.2}s)",
        names.len(),
        path.display(),
        t0.elapsed().as_secs_f32()
    );
    Ok(names)
}

/// The ASET-derived name fragments committed in this crate's `data/` (same JSON shape as the
/// rainbow table), each a set of preimages derived from the WAD:
///   `aset_discovered_names` — texture-base -> model naming convention (`X_dm` names `X`)
///   `aset_expanded_names`   — slot-grammar expansion of seed names (road/clip/atlas families)
///   `aset_external_names`   — block-path stems mined from the CONSOLE WADs (`aset_external_mine`).
///                             The PC bake strips generated-asset names; the PS3/Xbox builds ship an
///                             uncompressed block-path table that still spells them, and a block path
///                             IS the asset's name. Biggest single source of model names (+510).
///   `aset_model_names`      — per-model derivation from the textures the model ITSELF uses
///                             (`mercs2_probe --bin model_namer`): the model name is an
///                             order-preserving token SUBSEQUENCE of one of its texture names, which
///                             catches the middle-token case (`civ_hum_casualfemale_ub_c` ->
///                             `civ_hum_casualfemale_c`) that no suffix-strip can reach.
///   `aset_roster_names`     — model roots from the game roster × the `<faction>_veh_<class>_<name>`
///                             grammar
///   `aset_variant_names`    — decorated variants of named models (`vz_veh_tank_amx30_base`)
/// The notes repo's `aset_block_strings.json` (identifiers harvested out of decompressed block
/// payloads) is not one of them: a harvested run that hashes to an asset can be collision debris
/// (`-ufzc9`, `.j0x.`), so it is read through [`load_harvested_names`].
const ASET_NAME_FRAGMENTS: [&str; 6] = [
    "aset_discovered_names.json",
    "aset_expanded_names.json",
    "aset_model_names.json",
    "aset_external_names.json",
    "aset_roster_names.json",
    "aset_variant_names.json",
];

/// Load the decompiled-Lua corpus for reference search: `(display path, content, lowercased)`,
/// from the reference bundle's `lua/` and `lua_dlc/` (~7 MB total). The display path keeps the
/// bank the script ships in (`lua/resident/mrxmusic.lua`), because a module can ship in more than
/// one bank and each copy is its own script. An error when the bundle cannot be found or
/// downloaded, lacks either folder, or holds a script that cannot be read.
pub fn load_lua_corpus() -> Result<Vec<(String, String, String)>, String> {
    lua_corpus_at(&require_data_home(&mut |_, _| {})?)
}

/// The Lua corpus of the reference bundle at `home`, as [`load_lua_corpus`] reads it.
pub fn lua_corpus_at(home: &Path) -> Result<Vec<(String, String, String)>, String> {
    let mut out = Vec::new();
    for (tag, sub) in [("lua", "lua"), ("dlc", "lua_dlc")] {
        let d = home.join(sub);
        if !d.is_dir() {
            return Err(format!(
                "the reference bundle {} has no {sub}/ folder. {}",
                home.display(),
                crate::fetch::manual_install_help()
            ));
        }
        collect_lua(&d, &d, tag, &mut out)?;
    }
    eprintln!("[lua] reference corpus: {} scripts", out.len());
    Ok(out)
}

/// The Lua corpus of the reference bundle the corpus gates are pinned to — the
/// `mercs2-workshop-data.zip` that [`crate::fetch::PINNED`] names (`data/workshop_data_pin.env`),
/// the one CI downloads and the install fetches — as (folder, scripts). A gate run over any other
/// bundle fails on the count, so a stale or partial bundle cannot pass on fewer scripts. Moving
/// the pin to another release means these counts change with it.
#[cfg(test)]
pub const PINNED_CORPUS: [(&str, usize); 2] = [("lua", 675), ("lua_dlc", 39)];

#[cfg(test)]
mod lua_corpus_tests {
    use super::collect_lua;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("mercs2-workshop-{name}-{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).expect("clear the scratch dir");
        }
        std::fs::create_dir_all(&dir).expect("make the scratch dir");
        dir
    }

    /// A module that ships in two banks is two scripts, and each keeps its bank in its path.
    #[test]
    fn a_script_keeps_the_bank_it_ships_in() {
        let root = scratch("banks");
        for bank in ["resident", "shell"] {
            std::fs::create_dir_all(root.join(bank)).expect("bank dir");
            std::fs::write(root.join(bank).join("mrxmusic.lua"), format!("-- {bank}\n")).expect("write");
        }
        let mut out = Vec::new();
        collect_lua(&root, &root, "lua", &mut out).expect("collects");
        let paths: Vec<&str> = out.iter().map(|(p, _, _)| p.as_str()).collect();
        assert_eq!(paths, vec!["lua/resident/mrxmusic.lua", "lua/shell/mrxmusic.lua"]);
        std::fs::remove_dir_all(&root).expect("clean up");
    }

    /// A script that cannot be read stops the load with its name, rather than leaving the corpus
    /// one script short with nothing said.
    #[test]
    fn an_unreadable_script_is_an_error_naming_it() {
        let root = scratch("unreadable");
        std::fs::write(root.join("bad.lua"), [0xff, 0xfe, 0x00]).expect("write");
        let mut out = Vec::new();
        let err = collect_lua(&root, &root, "lua", &mut out).expect_err("not UTF-8");
        assert!(err.contains("bad.lua"), "{err}");
        std::fs::remove_dir_all(&root).expect("clean up");
    }
}

fn collect_lua(root: &Path, dir: &Path, tag: &str, out: &mut Vec<(String, String, String)>) -> Result<(), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut paths = Vec::new();
    for e in rd {
        paths.push(e.map_err(|e| format!("{}: {e}", dir.display()))?.path());
    }
    paths.sort();
    for p in paths {
        if p.is_dir() {
            collect_lua(root, &p, tag, out)?;
        } else if p.extension().and_then(|x| x.to_str()) == Some("lua") {
            let content = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            let rel = p.strip_prefix(root).map_err(|e| format!("{}: {e}", p.display()))?;
            let rel = rel.to_string_lossy().replace('\\', "/");
            let lower = content.to_ascii_lowercase();
            out.push((format!("{tag}/{rel}"), content, lower));
        }
    }
    Ok(())
}

/// Hash a plain name-per-line list (bone-name candidates, devkit strings) into hash → name.
fn load_name_lines(path: &Path) -> Result<HashMap<u32, String>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut map = HashMap::new();
    for line in text.lines() {
        let n = line.trim();
        if !n.is_empty() {
            map.insert(mercs2_formats::hash::pandemic_hash_m2(n), n.to_string());
        }
    }
    eprintln!("[names] {} name-per-line entries from {}", map.len(), path.display());
    Ok(map)
}

/// Parse the rainbow table (`{"pandemic_hash_m2": {"0xHEX": ["name", …]}}`) into hash → first name.
pub(crate) fn load_rainbow_json(path: &Path) -> Result<HashMap<u32, String>, String> {
    load_rainbow_json_where(path, |_, _| true)
}

/// The names HARVESTED from block bytes (`aset_block_strings.json`): only the identifier-shaped
/// ones ([`mercs2_formats::hash::is_identifier_shaped`]), minus every `(hash, name)` in this crate's
/// `data/rejected_names.json`.
fn load_harvested_names(path: &Path) -> Result<HashMap<u32, String>, String> {
    let rejected = load_rainbow_json(&crate_data_file("rejected_names.json")?)?;
    load_rainbow_json_where(path, |h, n| {
        mercs2_formats::hash::is_identifier_shaped(n) && rejected.get(&h).map(String::as_str) != Some(n)
    })
}

/// [`load_rainbow_json`] keeping, per hash, the first candidate `keep` accepts.
fn load_rainbow_json_where(path: &Path, keep: impl Fn(u32, &str) -> bool) -> Result<HashMap<u32, String>, String> {
    let t0 = std::time::Instant::now();
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let root = serde_json::from_str::<serde_json::Value>(&text)
        .map_err(|e| format!("{}: bad JSON: {e}", path.display()))?;
    let obj = root
        .get("pandemic_hash_m2")
        .and_then(|v| v.as_object())
        .ok_or_else(|| format!("{}: no `pandemic_hash_m2` object", path.display()))?;
    let mut map = HashMap::new();
    for (hex, names) in obj {
        let Ok(h) = u32::from_str_radix(hex.trim_start_matches("0x"), 16) else { continue };
        let first = names.as_array().and_then(|a| a.iter().filter_map(|v| v.as_str()).find(|n| keep(h, n)));
        if let Some(n) = first {
            map.insert(h, n.to_string());
        }
    }
    eprintln!(
        "[names] {} rainbow-table names from {} ({:.1}s)",
        map.len(),
        path.display(),
        t0.elapsed().as_secs_f32()
    );
    Ok(map)
}

/// Parse the registry dump (`name,pandemic_hash_m2_hex,…`) into hash → name.
fn load_names_csv(path: &Path) -> Result<HashMap<u32, String>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut map = HashMap::new();
    for line in text.lines().skip(1) {
        let mut cols = line.split(',');
        let (Some(name), Some(hex)) = (cols.next(), cols.next()) else { continue };
        let Some(h) = hex.strip_prefix("0x").and_then(|h| u32::from_str_radix(h, 16).ok()) else {
            continue;
        };
        map.entry(h).or_insert_with(|| name.to_string());
    }
    eprintln!("[names] {} registry names from {}", map.len(), path.display());
    Ok(map)
}

#[cfg(test)]
mod download_note_tests {
    use super::{unpinned_download_note, BUNDLE_MANIFEST};
    use crate::fetch::{pin_record, INSTALLED_PIN, PINNED};

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("m2ws_note_{name}_{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).expect("clear the scratch dir");
        }
        std::fs::create_dir_all(&dir).expect("make the scratch dir");
        dir
    }

    /// A complete downloaded copy without the pin's record is named as not used, with the reason;
    /// the pinned copy, an incomplete folder and no folder at all carry no note.
    #[test]
    fn an_unpinned_downloaded_copy_is_named_with_its_reason() {
        let dir = scratch("unpinned");
        assert_eq!(unpinned_download_note(None), None);
        assert_eq!(unpinned_download_note(Some(dir.join("absent"))), None);
        assert_eq!(unpinned_download_note(Some(dir.clone())), None, "no manifest: not a bundle");

        std::fs::write(dir.join(BUNDLE_MANIFEST), "{}").unwrap();
        let note = unpinned_download_note(Some(dir.clone())).expect("a bundle without the pin record");
        assert_eq!(
            note,
            format!(
                "the downloaded copy is not the pinned bundle, so it is not used: {}",
                crate::fetch::installed_pin_mismatch(&dir).expect("no record")
            )
        );

        std::fs::write(dir.join(INSTALLED_PIN), pin_record(&PINNED)).unwrap();
        assert_eq!(unpinned_download_note(Some(dir.clone())), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::AssetRow;

    /// An effect row with no name reads as its templates, and a name wins.
    #[test]
    fn an_unnamed_effect_labels_by_the_templates_that_start_it() {
        use super::started_by_label;
        let by = |t: &str| crate::vfxview::StartedBy { template: t.to_string(), starter: Default::default(), duration_var: 0.0 };
        assert_eq!(started_by_label(&[]), None);
        assert_eq!(started_by_label(&[by("VZ C4 Explosion")]).as_deref(), Some("VZ C4 Explosion"));
        assert_eq!(started_by_label(&[by("A"), by("B"), by("C")]).as_deref(), Some("A +2"));
        let mut r = row(0x1234, None);
        assert_eq!(r.label(), "0x00001234");
        r.started_by = Some("VZ C4 Explosion".into());
        assert_eq!(r.label(), "started by VZ C4 Explosion");
        r.name = Some("global_explosion_c4".into());
        assert_eq!(r.label(), "global_explosion_c4");
    }

    fn row(hash: u32, template: Option<&str>) -> AssetRow {
        AssetRow { hash, type_id: 0, block: 0, src: 0, others: Vec::new(), name: None, template: template.map(str::to_string), faction: None, started_by: None, archetypes: Vec::new() }
    }

    /// Retail models with the physics of the templates that name them (`mercs2_probe model-names`).
    #[test]
    fn a_vehicle_template_decides_the_class_and_the_name_refines_it() {
        use mercs2_engine::spawn::Archetype::{self, Character, Vehicle};
        use mercs2_engine::vehicle::components::VehicleClass::{Boat, Car, Helicopter, Jet, Tank};
        let class = |name: Option<&str>, archetypes: &[Archetype]| {
            let mut r = row(1, None);
            r.name = name.map(str::to_string);
            r.archetypes = archetypes.to_vec();
            (r.vehicle_class(), r.category())
        };
        // The pirate technical 0x19676216 (`T300` templates) under the name a grammar sweep gave
        // it, and a car the table has no name for (0x3CAC72AB, `RTR (crappy)`).
        assert_eq!(class(Some("proutpost_bld_hq_ruin_lod.propattach07_ruin_lod1"), &[Vehicle(Car)]), (Some("car"), "Car"));
        assert_eq!(class(None, &[Vehicle(Car)]), (Some("car"), "Car"));
        // The name tells a truck, a semi and a wheeled APC from a car, and a tracked APC from a tank.
        assert_eq!(class(Some("vz_veh_truck_m35"), &[Vehicle(Car)]), (Some("truck"), "Truck"));
        assert_eq!(class(Some("civ_veh_semi_austin"), &[Vehicle(Car)]).0, Some("semi"));
        assert_eq!(class(Some("pmc_veh_motorcycle_r71_sidecar"), &[Vehicle(Car)]).0, Some("motorcycle"));
        assert_eq!(class(Some("ch_veh_apc_wz551"), &[Vehicle(Car), Vehicle(Boat)]).0, Some("apc"));
        assert_eq!(class(Some("gr_veh_apc_m113"), &[Vehicle(Tank)]), (Some("apc"), "APC"));
        assert_eq!(class(Some("al_veh_vtol_f35b"), &[Vehicle(Jet), Vehicle(Helicopter)]).0, Some("vtol"));
        assert_eq!(class(Some("vz_veh_helicopter_mi35hind"), &[Vehicle(Helicopter)]).0, Some("helicopter"));
        // `global_veh_fordf150` spells the vehicle where the class goes: the physics' class is left.
        assert_eq!(class(Some("global_veh_fordf150"), &[Vehicle(Car)]), (Some("car"), "Car"));
        // A class the physics does not simulate does not stand, and several physics with no
        // class they share leave `other`.
        assert_eq!(class(Some("vz_veh_truck_m38_cab116_damage_nk"), &[Vehicle(Boat)]).0, Some("boat"));
        assert_eq!(class(None, &[Vehicle(Car), Vehicle(Boat)]), (Some("other"), "Vehicle (other)"));
        // No vehicle template: the name alone. The A-10's templates carry no vehicle physics.
        assert_eq!(class(Some("al_veh_plane_a10"), &[]), (Some("jet"), "Jet"));
        assert_eq!(class(None, &[]), (None, "Unnamed"));
        // A character template: 0x34FF6DBD is `vz_hum_deathsquad_a`, which the table had as a building.
        assert_eq!(class(Some("commercial_bld_corner04x26a"), &[Character]), (None, "Character"));
        assert_eq!(class(None, &[Character]), (None, "Character"));
    }

    /// Every class a physics simulates is one the name classifier can produce, and each physics
    /// simulates its own class.
    #[test]
    fn a_physics_simulates_classes_the_names_spell() {
        use mercs2_engine::vehicle::components::VehicleClass::{Bike, Boat, Car, Helicopter, Jet, Tank};
        for d in [Car, Bike, Tank, Boat, Helicopter, Jet] {
            assert!(super::simulates(d).contains(&super::drive_class(d)), "{d:?}");
            for c in super::simulates(d) {
                assert_eq!(super::classify_vehicle_token(c), *c, "{d:?} simulates {c}, which no name token spells");
            }
        }
    }

    #[test]
    fn a_kit_template_row_is_only_its_own_template() {
        let soldier = row(0x45CC_35FE, Some("Allied Soldier"));
        let officer = row(0x45CC_35FE, Some("Allied Officer"));
        let kit = row(0x45CC_35FE, None);
        assert!(soldier.is(0x45CC_35FE, Some("Allied Soldier")));
        assert!(!officer.is(0x45CC_35FE, Some("Allied Soldier")));
        assert!(!kit.is(0x45CC_35FE, Some("Allied Soldier")));
        assert!(kit.is(0x45CC_35FE, None));
        assert!(!soldier.is(0x45CC_35FE, None));
        assert!(!soldier.is(0x4D4F_42B5, Some("Allied Soldier")));
    }

    /// Every name fragment `--pack-data` merges is committed in this crate, parses, and holds only
    /// names that hash to their keys; the harvested block strings are not among them.
    #[test]
    fn the_name_fragments_load_from_the_crate() {
        assert!(!super::ASET_NAME_FRAGMENTS.contains(&"aset_block_strings.json"));
        for f in super::ASET_NAME_FRAGMENTS {
            let p = super::crate_data_file(f).unwrap_or_else(|e| panic!("{e}"));
            let names = super::load_rainbow_json(&p).unwrap_or_else(|e| panic!("{e}"));
            assert!(!names.is_empty(), "{f} holds no names");
            for (h, n) in &names {
                assert_eq!(m2(n), *h, "{f}: {n} does not hash to 0x{h:08X}");
            }
        }
        assert!(super::crate_data_file("production_names.json").is_ok());
    }

    /// The harvest keeps identifier-shaped names, drops debris by shape and by the reject list, and
    /// falls through to a hash's next candidate when its first is dropped.
    #[test]
    fn harvested_names_drop_debris() {
        let rejected = super::load_rainbow_json(&super::crate_data_file("rejected_names.json").unwrap()).unwrap();
        assert_eq!(rejected.len(), 42);
        for (h, n) in &rejected {
            assert_eq!(m2(n), *h, "{n}");
        }
        let dir = std::env::temp_dir().join(format!("harvest_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("harvest.json");
        let real = "all_md500_driverdoor_actionhijack_getin_loopf_fb";
        let doc = serde_json::json!({ "pandemic_hash_m2": {
            "0x9C94874B": [real],
            "0xEB74016B": ["-ufzc9"],
            "0x862155E2": ["wxfm0u"],
            "0x0000BEEF": [".j0x.", "telephone"],
        }});
        std::fs::write(&p, doc.to_string()).unwrap();
        let got = super::load_harvested_names(&p).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got.get(&0x9C94_874B).map(String::as_str), Some(real));
        assert!(!got.contains_key(&0xEB74_016B));
        assert!(!got.contains_key(&0x8621_55E2));
        assert_eq!(got.get(&0x0000_BEEF).map(String::as_str), Some("telephone"));
    }

    /// The production table `names.bin` is packed from holds none of the rejected debris.
    #[test]
    fn the_production_table_holds_no_rejected_name() {
        let rejected = super::load_rainbow_json(&super::crate_data_file("rejected_names.json").unwrap()).unwrap();
        let p = super::crate_data_file("production_names.json").unwrap();
        let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        let table = doc["pandemic_hash_m2"].as_object().expect("pandemic_hash_m2 object");
        assert_eq!(doc["count"].as_u64(), Some(table.len() as u64), "the count field is the table's size");
        for (h, n) in &rejected {
            assert_ne!(table.get(&format!("0x{h:08X}")).and_then(|v| v.as_str()), Some(n.as_str()), "{n}");
        }
    }

    use mercs2_formats::hash::pandemic_hash_m2 as m2;
    use mercs2_formats::mixr::KitTemplate;
    use std::collections::HashMap;

    fn template(model: u32, faction: &str, name: &str) -> KitTemplate {
        KitTemplate { name: Some(name.into()), model, faction: Some(m2(faction)), ..Default::default() }
    }

    /// Retail pairs, from `kit_templates --factions`: the oc executive kit is worn by OC executives
    /// and by the VZ defector; the civilian aid-worker kit only by civilians.
    fn retail_like() -> (Vec<KitTemplate>, HashMap<u32, String>) {
        let (exec, aid) = (0x2EF7_E3C3, 0x01ED_3D6F);
        let names = HashMap::from([
            (exec, "oc_hum_super_executive".to_string()),
            (aid, "civ_hum_super_aidworkerfemale".to_string()),
        ]);
        let templates = vec![
            template(exec, "HUD_faction_OC", "OC Executive"),
            template(exec, "HUD_faction_OC", "OC Executive (Phone)"),
            template(exec, "HUD_faction_VZ", "VZ Oil Company Defector"),
            template(aid, "HUD_faction_CV", "Aid Worker (Female)"),
        ];
        (templates, names)
    }

    /// A marker is labelled with the prefix it pairs with most; a marker only carried by a template
    /// on another faction's kit takes that kit's prefix, which is all the data says about it.
    #[test]
    fn a_faction_marker_is_labelled_by_the_prefix_it_pairs_with() {
        let (templates, names) = retail_like();
        let labels = super::faction_labels(&templates, &names);
        assert_eq!(labels[&m2("HUD_faction_OC")], "OC");
        assert_eq!(labels[&m2("HUD_faction_CV")], "CIV");
        assert_eq!(labels[&m2("HUD_faction_VZ")], "OC");
    }

    #[test]
    fn prefixes_tied_for_a_marker_are_both_shown() {
        let names = HashMap::from([(1, "al_hum_a".to_string()), (2, "civ_hum_b".to_string())]);
        let templates = vec![template(1, "HUD_faction_AN", "a"), template(2, "HUD_faction_AN", "b")];
        assert_eq!(super::faction_labels(&templates, &names)[&m2("HUD_faction_AN")], "AL/CIV");
    }

    /// A template row groups by its own marker, so the defector sits with its faction rather than
    /// its kit's; an asset row by its name's prefix; a nameless row by its hash.
    #[test]
    fn a_row_groups_by_its_template_faction_else_its_name_prefix() {
        let labels = HashMap::from([(m2("HUD_faction_VZ"), "VZ".to_string())]);
        let mut defector = row(0x2EF7_E3C3, Some("VZ Oil Company Defector"));
        defector.name = Some("oc_hum_super_executive".into());
        defector.faction = Some(m2("HUD_faction_VZ"));
        assert_eq!(defector.faction_group(&labels), "VZ");
        let mut hero = row(0x1234, None);
        hero.name = Some("pmc_hum_mattias".into());
        assert_eq!(hero.faction_group(&labels), "PMC");
        assert_eq!(row(0xDEAD_BEEF, None).faction_group(&labels), "0xDEADBEEF");
    }
}
