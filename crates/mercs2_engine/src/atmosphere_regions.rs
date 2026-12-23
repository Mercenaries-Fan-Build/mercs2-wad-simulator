//! Atmosphere regions: which `AtmosphereBase` setting the world shows, and the blend into it.
//!
//! Retail keeps a manager of up to 64 regions — every entity with `AtmosphereBase` records and a
//! `LineRegion` polygon — each with a current setting name, `default` at load (x360 `FUN_8224D320`).
//! Each frame (PC `FUN_006A4480`) it tests a point against every region: an XZ bounding box, then an
//! even-odd crossing count over the polygon. Entering a region changes to that region's setting;
//! leaving one changes to every region still inside in table order, the last winning, or to the global
//! default when none is. A change (x360 `FUN_8224CD48`) blends every float linearly from a snapshot of
//! the current look to the target over the target's `InterpolateTime`; immediate mode
//! (`EnableImmediatelyChangeMode`) makes that 0, a snap. `ChangeLineRegionSetting` (x360
//! `0x82318988`) stores a region's setting, applies it at once when that region is the current one,
//! and clears the region's inside bit so the next frame enters it afresh.
//!
//! The live look's per-frame derive ([`derive`], `FUN_004654D0`: the two sun arcs, the sun colour, the
//! scattering coefficients) and the two constant blocks the shaders read ([`atmosphere_data`],
//! [`light_block`], `FUN_00465630`) are here too.
//!
//! The blend is carried in [`Atmosphere`] space: a setting is its record written over the live look
//! ([`AtmosphereBase::apply_to`]), and the fields the record does not set keep their live values. Cloud
//! fields, which retail copies rather than blends, have no home in [`Atmosphere`].
//!
//! What this does not determine, and what stands in for it:
//! * The global default (retail entity `0x900000CF`, setting `default`) is a record of the
//!   `worldentity` (`Atmosphere`: LightIntensity 1.15, LightTime 0.2, InterpolateTime 20, as the live
//!   dump of the entity has them), handed in with the data. A manager with no data shows
//!   [`Atmosphere::default`] in its place.
//! * Which point retail tests (the entity behind its owner's `+0x14` handle) is NOT DETERMINED; the
//!   caller passes the hero's position, INFERRED from `wifvzatmosphere.lua`, which keys its region
//!   events on the player character.
//! * Retail handles a region's enter or exit inside the per-region loop; here every region's inside bit
//!   is updated first and the changes then run in table order (INFERRED equivalent).
//!
//! A batch can carry a restore time (`fTimeRestore`, the airstrikes' looks do): when its blend
//! completes, the manager blends back to the current setting over that time (`0x4EC400`,
//! `0x4EC3C0`).

use std::cmp::Ordering;
use std::collections::HashMap;

use mercs2_formats::atmosphere::{Atmosphere, BloomParams, GradientTable, ScatterParams};
use mercs2_formats::atmosphere_base::AtmosphereBase;
use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_script::AtmosphereSet;

/// The regions retail's manager holds.
pub const MAX_REGIONS: usize = 64;
/// The entity of the global default setting (PC decomp constant `-0x6FFFFF31`).
pub const GLOBAL_DEFAULT_KEY: u32 = 0x9000_00CF;
/// The global default's `InterpolateTime` as its record ships it, for a manager with no data.
pub const GLOBAL_DEFAULT_INTERPOLATE_TIME: f32 = 20.0;
/// A duration at or below this blends at `t = 0` (x360 `DAT_820F8BB8`).
const DURATION_EPSILON: f32 = 1e-5;
/// The restore time (`+0xB80`) of a look buffer that asks for none: `[0xDFDB5C]`, which the static
/// constructors give the look buffers (`0xB00CC0`, `0xB00CF0`, `0xB00F80`).
const NO_RESTORE: f32 = -1.0;

/// One region's polygon in world XZ: its `lineregion` points with the entity's X and Z added.
#[derive(Clone, Debug, PartialEq)]
pub struct RegionShape {
    pub key: u32,
    pub points: Vec<[f32; 2]>,
}

/// What the manager is built from: the regions in table order and every record. Plain data (`Send`),
/// read on the load thread.
#[derive(Clone, Debug, Default)]
pub struct AtmosphereRegionData {
    pub regions: Vec<RegionShape>,
    pub settings: Vec<AtmosphereBase>,
    /// The setting outside every region: the `default` record of the worldentity's
    /// [`GLOBAL_DEFAULT_KEY`]. `None` only in data built by hand.
    pub global: Option<AtmosphereBase>,
}

impl AtmosphereRegionData {
    /// The regions of a decompressed `layers_static` block: its `AtmosphereBase` records, and for each
    /// distinct record key in record order its `LineRegion` polygon, resolved through `assets` and
    /// placed at the entity's `Transform` X and Z; and, from the `worldentity`'s records
    /// ([`crate::worldutil::TemplateRecords::atmospheres`]), the setting outside every region. A key
    /// with no `LineRegion`, two different `LineRegion`s or no `Transform`, a polygon that does not
    /// read, or a worldentity without that one setting, is an error.
    pub fn load(layers_static: &[u8], assets: &mut crate::asset::AssetSource, worldentity: &[AtmosphereBase]) -> Result<AtmosphereRegionData, String> {
        let default = pandemic_hash_m2("default");
        let mut globals = worldentity.iter().filter(|s| s.entity_key == GLOBAL_DEFAULT_KEY && s.name == default);
        let global = match (globals.next(), globals.next()) {
            (Some(g), None) => g.clone(),
            (None, _) => return Err(format!("the worldentity has no `default` AtmosphereBase record of 0x{GLOBAL_DEFAULT_KEY:08X}")),
            (Some(_), Some(_)) => return Err(format!("the worldentity has two `default` AtmosphereBase records of 0x{GLOBAL_DEFAULT_KEY:08X}")),
        };
        let settings = mercs2_formats::atmosphere_base::atmosphere_bases(layers_static)?;
        let mut line: HashMap<u32, u32> = HashMap::new();
        for (k, asset) in mercs2_formats::placement::component_words(layers_static, "LineRegion")? {
            if line.insert(k, asset).is_some_and(|prev| prev != asset) {
                return Err(format!("entity 0x{k:08X} has two different LineRegion records"));
            }
        }
        let mut keys: Vec<u32> = Vec::new();
        for s in &settings {
            if !keys.contains(&s.entity_key) {
                keys.push(s.entity_key);
            }
        }
        let wanted: std::collections::HashSet<u32> = keys.iter().copied().collect();
        let pos: HashMap<u32, [f32; 3]> = mercs2_formats::placement::placed_entities(layers_static)?
            .into_iter()
            .filter(|e| wanted.contains(&e.key))
            .map(|e| (e.key, e.pos))
            .collect();
        let mut regions = Vec::with_capacity(keys.len());
        for k in keys {
            let asset = *line.get(&k).ok_or_else(|| format!("atmosphere entity 0x{k:08X} has no LineRegion"))?;
            let at = *pos.get(&k).ok_or_else(|| format!("atmosphere entity 0x{k:08X} has no Transform"))?;
            let c = assets.extract_container_typed(asset, mercs2_formats::types::TYPE_HASH_LINEREGION)?;
            let body = mercs2_formats::ucfx::extract_chunk_body(&c, b"data")
                .ok_or_else(|| format!("lineregion 0x{asset:08X}: no data chunk"))?;
            let points = mercs2_formats::lineregion::points(&body).map_err(|e| format!("lineregion 0x{asset:08X}: {e}"))?;
            regions.push(RegionShape { key: k, points: points.into_iter().map(|[x, z]| [at[0] + x, at[2] + z]).collect() });
        }
        Ok(AtmosphereRegionData { regions, settings, global: Some(global) })
    }
}

/// What a `ChangeLineRegionSetting` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingChange {
    /// The region has a record of that name: it is the region's setting now, and `applied_now` when
    /// the region was the current one with another setting.
    Stored { applied_now: bool },
    /// No record of that region has that name. Retail stores and changes nothing then (x360
    /// `0x82318988` acts only on a found record); the inside bit is still cleared.
    NoRecord,
}

#[derive(Clone, Debug)]
struct Region {
    key: u32,
    points: Vec<[f32; 2]>,
    min: [f32; 2],
    max: [f32; 2],
    setting: u32,
    inside: bool,
}

impl Region {
    fn contains(&self, p: [f32; 2]) -> bool {
        if p[0] < self.min[0] || p[0] > self.max[0] || p[1] < self.min[1] || p[1] > self.max[1] {
            return false;
        }
        let mut inside = false;
        let mut j = self.points.len() - 1;
        for i in 0..self.points.len() {
            let ([xi, zi], [xj, zj]) = (self.points[i], self.points[j]);
            if (zi > p[1]) != (zj > p[1]) && p[0] < (xj - xi) * (p[1] - zi) / (zj - zi) + xi {
                inside = !inside;
            }
            j = i;
        }
        inside
    }
}

/// The `AtmosphereBase` records by region key and setting name hash.
type Records = HashMap<(u32, u32), AtmosphereBase>;

/// The manager's region list and records from a block's, every region at `default` and outside.
fn region_list(shapes: Vec<RegionShape>, settings: Vec<AtmosphereBase>) -> Result<(Vec<Region>, Records), String> {
    let default = pandemic_hash_m2("default");
    if shapes.len() > MAX_REGIONS {
        return Err(format!("{} atmosphere regions; retail's manager holds {MAX_REGIONS}", shapes.len()));
    }
    let mut records = Records::new();
    for s in settings {
        if !shapes.iter().any(|r| r.key == s.entity_key) {
            return Err(format!("AtmosphereBase of entity 0x{:08X}, which is no region", s.entity_key));
        }
        records.insert((s.entity_key, s.name), s);
    }
    let mut regions = Vec::with_capacity(shapes.len());
    for r in shapes {
        let Some(first) = r.points.first() else {
            return Err(format!("atmosphere region 0x{:08X} has no points", r.key));
        };
        if !records.contains_key(&(r.key, default)) {
            return Err(format!("atmosphere region 0x{:08X} has no default setting", r.key));
        }
        let (mut min, mut max) = (*first, *first);
        for p in &r.points {
            min = [min[0].min(p[0]), min[1].min(p[1])];
            max = [max[0].max(p[0]), max[1].max(p[1])];
        }
        regions.push(Region { key: r.key, points: r.points, min, max, setting: default, inside: false });
    }
    Ok((regions, records))
}

/// The manager: the regions, their settings, the current one and the blend.
#[derive(Clone, Debug)]
pub struct AtmosphereRegions {
    regions: Vec<Region>,
    records: Records,
    /// The setting outside every region; `None` without the game's data, when
    /// [`Atmosphere::default`] is it.
    global: Option<AtmosphereBase>,
    immediate: bool,
    current: (u32, u32),
    /// The blend's start; `None` until the first change fills it.
    from: Option<Atmosphere>,
    to: Atmosphere,
    /// The start buffer's restore time, its `+0xB80` (`0xDCDFA0`).
    from_restore: f32,
    /// The target buffer's restore time, its `+0xB80` (`0xDCEB30`): at 0 or above, the completion of
    /// the blend goes back to the current setting over that many seconds. A region change writes a
    /// record over the target buffer and leaves this word (`0x4ECB90` copies up to `+0x2F0`).
    to_restore: f32,
    duration: f32,
    elapsed: f32,
    interpolating: bool,
    live: Atmosphere,
    /// The `Begin`..`End` batch: `Some` from `Begin` to `End` (retail's in-batch flag
    /// `DAT_831342BD` and staging buffer `0x82DE32D0`). Its `time_restore` is the buffer's `+0xB80`.
    staging: Option<Atmosphere>,
    /// [`set_data`](Self::set_data) ran and the load reset ([`world_loaded`](Self::world_loaded))
    /// has not.
    reset_pending: bool,
}

impl AtmosphereRegions {
    /// A manager with no regions and no change made: retail's manager at start has no current
    /// setting (`+0x1C` and `+0x20` zero, PROVEN by `ws-light1/orig_mem.tsv` row 24, where
    /// `End(8)` runs with region key 0), and its look is the constructor's, [`Atmosphere::default`].
    /// The object's state is its constructor's, `0x4EB100` (the destructor `0x4EB1D0` puts the same
    /// values back): `+0x10` the blend duration 1.0 (`[0xB9B664]`), `+0x14` elapsed 0, `+0x18`
    /// interpolating off, `+0x1A` immediate off, `+0x1C` / `+0x20` the current region key and setting
    /// name 0.
    pub fn empty() -> AtmosphereRegions {
        AtmosphereRegions {
            regions: Vec::new(),
            records: HashMap::new(),
            global: None,
            immediate: false,
            current: (0, 0),
            from: None,
            to: Atmosphere::default(),
            from_restore: NO_RESTORE,
            to_restore: NO_RESTORE,
            duration: 1.0,
            elapsed: 0.0,
            interpolating: false,
            live: Atmosphere::default(),
            staging: None,
            reset_pending: false,
        }
    }

    /// The data of a world, with the load reset still to come: the global default and the regions
    /// are known, no change is made. The scripts' boot runs between this and
    /// [`world_loaded`](Self::world_loaded), as in retail, where the reset (x360 `FUN_8220E950`)
    /// runs after `SetDefaultAtmosphere`'s `End(8)` (PROVEN: `ws-light1/orig_mem.tsv` has the
    /// manager's region key 0 at the `End`, and the change to `0xBA71C11C` about a second later).
    pub fn set_data(&mut self, data: AtmosphereRegionData) -> Result<(), String> {
        let (regions, records) = region_list(data.regions, data.settings)?;
        self.global = data.global;
        self.regions = regions;
        self.records = records;
        self.reset_pending = true;
        Ok(())
    }

    /// The load reset's change, once after [`set_data`](Self::set_data): `Change(0x900000CF,
    /// default)` (x360 `FUN_8220E950`, PC `0x4B99A0`'s call at `0x4B9AC6`), in the immediate mode
    /// the scripts have then.
    pub fn world_loaded(&mut self) {
        if std::mem::take(&mut self.reset_pending) {
            self.change(GLOBAL_DEFAULT_KEY, pandemic_hash_m2("default"));
        }
    }

    /// `Graphics.Atmosphere.Begin()` (PC `0x005B16D0`, x360 `FUN_82319248`): the staging buffer
    /// takes the current look, the blend's at its elapsed time while one runs
    /// (`FUN_8224CF08`), else the target buffer, and the batch opens.
    ///
    /// The restore time of the copy (PC `0x4EC0A0`) is the target buffer's when no blend runs. While
    /// one runs the blend (`0x4EDB30`) writes no `+0xB80` into the local it fills, which is
    /// constructed with [`NO_RESTORE`] (`0x4EC0B7`), except where it copies a buffer whole: the start
    /// buffer at `t = 0` and the target at `t = 1`.
    pub fn begin(&mut self) {
        let (mut look, restore) = if self.interpolating {
            let t = self.blend_t();
            let restore = if t == 0.0 {
                self.from_restore
            } else if t == 1.0 {
                self.to_restore
            } else {
                NO_RESTORE
            };
            (lerp(self.from.as_ref().unwrap_or(&self.to), &self.to, t), restore)
        } else {
            (self.to.clone(), self.to_restore)
        };
        look.time_restore = restore;
        self.staging = Some(look);
    }

    /// `Graphics.Atmosphere.End(t)` (PC `0x005B16F0`, x360 `FUN_82319288`): inside a batch the
    /// staging buffer becomes the target and a blend of `t` seconds starts; the start buffer is not
    /// touched, and the immediate mode is not read here (the blend's tick reads it). The staging
    /// buffer's restore time goes with it. Retail runs this (PC `0x4EC370`) only when no blend runs
    /// or the target's `+0xB84` is not above the staging's; the static constructors give that word 0,
    /// it is copied with the buffers and no setter writes it (INFERRED from the direct references),
    /// so it always runs. Outside a batch nothing happens.
    pub fn end(&mut self, t: f32) {
        let Some(staging) = self.staging.take() else {
            return;
        };
        self.to_restore = staging.time_restore;
        self.to = staging;
        self.duration = t;
        self.elapsed = 0.0;
        self.interpolating = true;
        println!("[atmo] End({t}) starts a blend of the batch");
    }

    /// One setter. The keyed setters write the staging buffer of a batch (outside one the next `Begin`
    /// overwrites what they wrote). The typed setters write the live look outside a batch and are
    /// dropped inside one: they test the in-batch flag `[0x1175E53]` and return (PC `0x5B1874`,
    /// `0x5B1C24`; recorded in `sky/end8`, where the sky stays as it is). The ambient and rim colours go
    /// to words of their own that nothing copies (`0x17BA9F0`), so they change nothing either way. A key the
    /// look has no field of is logged by name. Returns whether a value was stored.
    pub fn set(&mut self, s: &AtmosphereSet) -> bool {
        use AtmosphereSet::*;
        let keyed = matches!(s, Value(..) | Color(..));
        let colour = matches!(s, AmbientColor(_) | AmbientCube(_) | RimColor(_));
        let target = match &mut self.staging {
            Some(staging) if keyed => staging,
            None if !keyed && !colour => &mut self.live,
            _ => return false,
        };
        let stored = match s {
            Time(v) => {
                target.time = *v;
                true
            }
            TimeSpeed(v) => {
                target.time_speed = *v;
                true
            }
            LightIntensity(v) => {
                target.light_intensity = *v;
                true
            }
            LightAngle(v) => {
                target.light_angle = *v;
                true
            }
            LightModifier(v) => {
                target.light_multiplier = [v[0], v[1], v[2], 1.0];
                true
            }
            AmbientColor(c) => {
                target.ambient_color[..3].copy_from_slice(c);
                true
            }
            AmbientCube(c) => {
                for face in 0..6 {
                    target.ambient_cube[face][..3].copy_from_slice(&c[face * 3..face * 3 + 3]);
                }
                true
            }
            RimColor(c) => {
                target.rim_color[..3].copy_from_slice(c);
                true
            }
            Turbinity(v) => {
                target.scatter.turbinity = *v;
                true
            }
            Inscattering(v) => {
                target.scatter.inscattering = *v;
                true
            }
            Extinction(v) => {
                target.scatter.extinction = *v;
                true
            }
            BetaRay(v) => {
                target.scatter.beta_ray = *v;
                true
            }
            BetaMie(v) => {
                target.scatter.beta_mie = *v;
                true
            }
            HenyeyGreenstein(v) => {
                target.scatter.henyey_greenstein = *v;
                true
            }
            Value(k, v) => target.set_value(k, *v),
            Color(k, c) => target.set_color_value(k, c[0], c[1], c[2], c[3]),
        };
        if !stored {
            // Graphics.Atmosphere.SetColorValue (`0x5B1430`) or SetValue (`0x5B1200`).
            let at: u32 = if matches!(s, Color(..)) { 0x005B_1430 } else { 0x005B_1200 };
            println!("[unported] 0x{at:08X} Graphics.Atmosphere {s:?}: the look has no field of that key");
        }
        stored
    }

    /// `GetValue(key)`: the live look's field, `None` for a key the look has none of.
    pub fn value(&self, key: &str) -> Option<f32> {
        self.live.get_value(key)
    }

    /// Load `data` as retail's load reset does (x360 `FUN_8220E950`): change to the global default,
    /// then rebuild the region list, every region at `default` and outside. The immediate mode is kept.
    /// More than [`MAX_REGIONS`] regions, a region of no points, a record whose key is no region, or a
    /// region with no `default` record is an error.
    pub fn load(&mut self, data: AtmosphereRegionData) -> Result<(), String> {
        let (regions, records) = region_list(data.regions, data.settings)?;
        self.global = data.global;
        self.change(GLOBAL_DEFAULT_KEY, pandemic_hash_m2("default"));
        self.regions = regions;
        self.records = records;
        Ok(())
    }

    /// The regions and records of a block whose layers loaded after [`load`](Self::load): they become the
    /// region list, every region at `default` and outside, and the look stays as it is. The errors are
    /// [`load`](Self::load)'s.
    pub fn place_regions(&mut self, regions: Vec<RegionShape>, settings: Vec<AtmosphereBase>) -> Result<(), String> {
        (self.regions, self.records) = region_list(regions, settings)?;
        Ok(())
    }

    /// The look to draw this frame.
    pub fn live(&self) -> &Atmosphere {
        &self.live
    }

    /// The current `(region key, setting name hash)`.
    pub fn current(&self) -> (u32, u32) {
        self.current
    }

    /// A region's setting name hash, `None` for a key that is no region.
    pub fn region_setting(&self, key: u32) -> Option<u32> {
        self.regions.iter().find(|r| r.key == key).map(|r| r.setting)
    }

    /// The region keys in table order.
    pub fn region_keys(&self) -> Vec<u32> {
        self.regions.iter().map(|r| r.key).collect()
    }

    /// Whether a blend is running (`IsInterpolating`).
    pub fn is_interpolating(&self) -> bool {
        self.interpolating
    }

    /// `EnableImmediatelyChangeMode(on)`.
    pub fn set_immediate(&mut self, on: bool) {
        self.immediate = on;
    }

    /// `ChangeLineRegionSetting(region, setting)`.
    pub fn change_region_setting(&mut self, key: u32, setting: u32) -> SettingChange {
        let outcome = if self.records.contains_key(&(key, setting)) {
            let applied_now = key == self.current.0 && setting != self.current.1;
            if let Some(r) = self.regions.iter_mut().find(|r| r.key == key) {
                r.setting = setting;
            }
            if applied_now {
                self.change(key, setting);
            }
            SettingChange::Stored { applied_now }
        } else {
            SettingChange::NoRecord
        };
        if let Some(r) = self.regions.iter_mut().find(|r| r.key == key) {
            r.inside = false;
        }
        outcome
    }

    /// One frame: the region selection at `point` (world XZ), then the blend step (PC `0x4EC400`):
    /// while a blend runs, the look at the elapsed time (`t = 1` in immediate mode, which also takes
    /// the elapsed time to the duration); at its end the target, and when the target buffer carries a
    /// restore time, the blend back to the current setting ([`restore`](Self::restore)); then `dt` of
    /// blend time.
    pub fn tick(&mut self, point: [f32; 2], dt: f32) {
        let mut entered = Vec::new();
        let mut exited = Vec::new();
        for (i, r) in self.regions.iter_mut().enumerate() {
            let was = r.inside;
            r.inside = r.contains(point);
            if r.inside && !was {
                entered.push(i);
            } else if was && !r.inside {
                exited.push(i);
            }
        }
        for i in 0..self.regions.len() {
            if entered.contains(&i) {
                let (key, setting) = (self.regions[i].key, self.regions[i].setting);
                println!("[atmo] enter region 0x{key:08X} -> setting 0x{setting:08X}");
                self.change(key, setting);
            }
            if exited.contains(&i) {
                println!("[atmo] exit region 0x{:08X}", self.regions[i].key);
                let inside: Vec<(u32, u32)> = self.regions.iter().filter(|r| r.inside).map(|r| (r.key, r.setting)).collect();
                if inside.is_empty() {
                    self.change(GLOBAL_DEFAULT_KEY, pandemic_hash_m2("default"));
                }
                for (key, setting) in inside {
                    self.change(key, setting);
                }
            }
        }
        if self.interpolating {
            // `comiss elapsed, duration ; jc` at `0x4EC42F`: an unordered pair blends too.
            if self.elapsed.partial_cmp(&self.duration).is_none_or(Ordering::is_lt) {
                if self.duration > 0.0 {
                    let t = if self.immediate {
                        self.elapsed = self.duration;
                        1.0
                    } else {
                        self.blend_t()
                    };
                    let look = lerp(self.from.as_ref().unwrap_or(&self.to), &self.to, t);
                    self.show(look);
                }
            } else {
                self.interpolating = false;
                // The ramp table's last blend step is t = 1.0, which quantises it (`FUN_004EC400`).
                let end = GradientTable::lerp(
                    &self.from.as_ref().unwrap_or(&self.to).monochrome,
                    &self.to.monochrome,
                    1.0,
                );
                self.from = Some(self.to.clone());
                self.from_restore = self.to_restore;
                self.show(self.to.clone());
                self.live.monochrome = end;
                println!("[atmo] blend into 0x{:08X}/0x{:08X} complete", self.current.0, self.current.1);
                if self.to_restore >= 0.0 {
                    self.restore(self.to_restore);
                    self.to_restore = NO_RESTORE;
                }
            }
            self.elapsed += dt;
        }
    }

    /// A blend's `look` becomes the live one, as `0x4EB2C0` writes it. The words that function has no
    /// store for keep their live values: the time speed (`L+4`); the time of day while that speed is
    /// not 0 (`0x4EB2EA..0x4EB318`, a NaN included); `L+0x18`, the light angle; the bloom threshold
    /// and multiplier (look `+0x130` and `+0x134`, which it does not read). The restore time is no
    /// word of the live look, and the grain scale is [`set_boundary_effect`](Self::set_boundary_effect)'s.
    fn show(&mut self, mut look: Atmosphere) {
        if self.live.time_speed != 0.0 {
            look.time = self.live.time;
        }
        look.time_speed = self.live.time_speed;
        look.light_angle = self.live.light_angle;
        look.bloom.threshold = self.live.bloom.threshold;
        look.bloom.multiplier = self.live.bloom.multiplier;
        look.time_restore = self.live.time_restore;
        look.grain_scale = self.live.grain_scale;
        self.live = look;
    }

    /// `0x4EC3C0`: change to the current setting, then the blend takes `secs` when that is 0 or above,
    /// in immediate mode too.
    fn restore(&mut self, secs: f32) {
        self.change(self.current.0, self.current.1);
        if secs >= 0.0 {
            self.duration = secs;
            println!("[atmo] restore of 0x{:08X}/0x{:08X} over {secs:.2} s", self.current.0, self.current.1);
        }
    }

    /// `Graphics.SetBoundaryEffect(v)` (`0x005B2B20`): the grain scale `P+0x30` becomes `v`, and the
    /// ramp table `P+0x39` becomes the current look's ramp faded toward the identity ramp by
    /// `clamp(v · 2, 0, 1)` (`FUN_004A45E0` with `from` the look's ramp, `to` the identity ramp
    /// at `0xE8AE78`, the factor `[0xB92874]` = 2.0). The current look's ramp is the blend's at its
    /// elapsed time while one runs (`FUN_004EC0A0`), else the blend target's.
    pub fn set_boundary_effect(&mut self, v: f32) {
        let current = if self.interpolating {
            GradientTable::lerp(
                &self.from.as_ref().unwrap_or(&self.to).monochrome,
                &self.to.monochrome,
                self.blend_t(),
            )
        } else {
            self.to.monochrome
        };
        self.live.grain_scale = v;
        self.live.monochrome = GradientTable::lerp(&current, &GradientTable::identity(), (v * 2.0).clamp(0.0, 1.0));
    }

    /// The clock half of `0x4EB250`: the live look's time of day (`P+0`) moves by `time_speed · dt`
    /// (`P+4`, `mulss` then `addss`) while the speed is above 0 (a speed of 0, below 0 or NaN leaves the
    /// time). A result below 0 becomes 1.0 (`[0xB9B664]`), one above 1.0 becomes 0.0, anything else
    /// (a NaN included) is stored as it is. The blend step `0x4EC400` that the exe runs first is
    /// [`tick`](Self::tick).
    pub fn advance_time(&mut self, dt: f32) {
        let speed = self.live.time_speed;
        if speed.is_nan() || speed <= 0.0 {
            return;
        }
        let t = speed * dt + self.live.time;
        self.live.time = if t < 0.0 {
            1.0
        } else if t > 1.0 {
            0.0
        } else {
            t
        };
    }

    fn blend_t(&self) -> f32 {
        if self.duration > DURATION_EPSILON {
            self.elapsed / self.duration
        } else {
            0.0
        }
    }

    /// A setting as a look and its blend time: the global default, or a record over the live look.
    fn target(&self, key: u32, setting: u32) -> Option<(Atmosphere, f32)> {
        if key == GLOBAL_DEFAULT_KEY && setting == pandemic_hash_m2("default") {
            return Some(match &self.global {
                Some(g) => {
                    let mut a = self.live.clone();
                    g.apply_to(&mut a);
                    (a, g.interpolate_time)
                }
                None => (Atmosphere::default(), GLOBAL_DEFAULT_INTERPOLATE_TIME),
            });
        }
        let r = self.records.get(&(key, setting))?;
        let mut a = self.live.clone();
        r.apply_to(&mut a);
        Some((a, r.interpolate_time))
    }

    /// `Change(region, setting)` (x360 `FUN_8224CD48`).
    fn change(&mut self, key: u32, setting: u32) {
        let old = self.target(self.current.0, self.current.1);
        let new = self.target(key, setting);
        let (start, (to, interpolate_time)) = match (old, new) {
            (None, None) => return,
            (Some(o), None) => (o.0.clone(), o),
            (None, Some(n)) => (n.0.clone(), n),
            (Some(o), Some(n)) => (o.0, n),
        };
        self.from = Some(match self.from.take() {
            None => start,
            Some(f) if self.interpolating => {
                // `0x4EDB30` into the start buffer: at `t = 1` it copies the target whole, `+0xB80` too.
                if self.blend_t() == 1.0 {
                    self.from_restore = self.to_restore;
                }
                lerp(&f, &self.to, self.blend_t())
            }
            Some(f) => f,
        });
        self.to = to;
        self.duration = if self.immediate { 0.0 } else { interpolate_time };
        self.elapsed = 0.0;
        self.interpolating = true;
        self.current = (key, setting);
        println!("[atmo] change to 0x{key:08X}/0x{setting:08X} over {:.2} s", self.duration);
    }
}

/// `a + (b − a)·t` for every float of the look: `FUN_004EB2C0`'s `(to − from)·t + from`, the same
/// float32 operations.
pub fn lerp(a: &Atmosphere, b: &Atmosphere, t: f32) -> Atmosphere {
    let l = |x: f32, y: f32| x + (y - x) * t;
    let l4 = |x: [f32; 4], y: [f32; 4]| [l(x[0], y[0]), l(x[1], y[1]), l(x[2], y[2]), l(x[3], y[3])];
    let mut ambient_cube = [[0.0; 4]; 6];
    for (i, c) in ambient_cube.iter_mut().enumerate() {
        *c = l4(a.ambient_cube[i], b.ambient_cube[i]);
    }
    let (s, u) = (&a.scatter, &b.scatter);
    let (p, q) = (&a.bloom, &b.bloom);
    Atmosphere {
        time: l(a.time, b.time),
        time_speed: l(a.time_speed, b.time_speed),
        time_restore: l(a.time_restore, b.time_restore),
        // No record carries it, so the blend does not touch `L+0x18`.
        light_angle: b.light_angle,
        light_intensity: l(a.light_intensity, b.light_intensity),
        light_multiplier: l4(a.light_multiplier, b.light_multiplier),
        ambient_color: l4(a.ambient_color, b.ambient_color),
        ambient_cube,
        atmosphere_force: l(a.atmosphere_force, b.atmosphere_force),
        atmosphere_limit: l(a.atmosphere_limit, b.atmosphere_limit),
        haze_limit: l(a.haze_limit, b.haze_limit),
        haze_force: l(a.haze_force, b.haze_force),
        gradient0_color2: l4(a.gradient0_color2, b.gradient0_color2),
        gradient1_color1: l4(a.gradient1_color1, b.gradient1_color1),
        rim_color: l4(a.rim_color, b.rim_color),
        scatter: ScatterParams {
            beta_ray: l(s.beta_ray, u.beta_ray),
            beta_mie: l(s.beta_mie, u.beta_mie),
            henyey_greenstein: l(s.henyey_greenstein, u.henyey_greenstein),
            inscattering: l(s.inscattering, u.inscattering),
            extinction: l(s.extinction, u.extinction),
            turbinity: l(s.turbinity, u.turbinity),
        },
        bloom: BloomParams {
            amount: l(p.amount, q.amount),
            multiplier: l(p.multiplier, q.multiplier),
            threshold: l(p.threshold, q.threshold),
            blur_radius: l(p.blur_radius, q.blur_radius),
            target_luminance: l(p.target_luminance, q.target_luminance),
            contrast_multiplier: l(p.contrast_multiplier, q.contrast_multiplier),
            contrast_limit: l(p.contrast_limit, q.contrast_limit),
            adaptive_luminance_scale: l(p.adaptive_luminance_scale, q.adaptive_luminance_scale),
            adaptive_luminance_percent: l(p.adaptive_luminance_percent, q.adaptive_luminance_percent),
            adaptive_luminance_min: l(p.adaptive_luminance_min, q.adaptive_luminance_min),
            adaptive_luminance_max: l(p.adaptive_luminance_max, q.adaptive_luminance_max),
            min_key_scale: l(p.min_key_scale, q.min_key_scale),
            max_key_scale: l(p.max_key_scale, q.max_key_scale),
        },
        // `FUN_004A45E0` on the two records' ramp tables, `FUN_004EB2C0`'s `P+0x39`.
        monochrome: GradientTable::lerp(&a.monochrome, &b.monochrome, t),
        // Not blended: only `SetBoundaryEffect` writes it.
        grain_scale: a.grain_scale,
    }
}

// ---- The live look's derived fields and its two per-frame constant blocks ----
//
// Each frame the exe derives the sun and the scattering coefficients from the live params
// (`FUN_004654D0`, reached from `FUN_00466B80` through `FUN_004651B0`) and builds the shaders' constant
// structs `atmosphereData` and `globalLightData` from them (`FUN_00465630`). The arithmetic below is in
// the exe's instruction order and float32, the MSVCR80 `__libm_sse2_*` calls as f64 then cast. Its
// constants are the `.rdata` words named beside them; the truncated π and degree factor are the exe's
// own. Spec: atmosphere spec A.3/A.4,
// https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/atmosphere_lighting/atmosphere_spec.md

const HALF: f32 = f32::from_bits(0x3F00_0000); // 0xBBB99C
const DEG_TO_RAD: f32 = f32::from_bits(0x3C8E_F34D); // 0xBEAB18, 0.01745
const RAD_TO_DEG: f32 = f32::from_bits(0x4265_2EEE); // 0xBEAB1C
const PI_3141: f32 = f32::from_bits(0x4049_0624); // 0xBEAB20, 3.141
const SHADOW_TIME_SCALE: f32 = f32::from_bits(0x3F4C_CCCC); // 0xBEB404, 0.8
const SHADOW_TIME_BIAS: f32 = f32::from_bits(0x3DCC_CCCD); // 0xB92B58, 0.1
const HALF_PI_15705: f32 = f32::from_bits(0x3FC9_0624); // 0xBEAD40, 1.5705
const TURBIDITY_SCALE: f32 = f32::from_bits(0x3D3C_C238); // 0xBEAD3C
const TURBIDITY_BIAS: f32 = f32::from_bits(0x3D3B_D7F8); // 0xBEAD38
const AIR_MASS_DEG: f32 = f32::from_bits(0x42BB_C51F); // 0xBEAD34, 93.885
const AIR_MASS_EXP: f32 = f32::from_bits(0xBFA0_624E); // 0xBEAD30, -1.253
const SINE_STEPS: f32 = f32::from_bits(0x4600_0000); // 0xBEA9A8, 8192
const TWO_PI: f32 = f32::from_bits(0x40C9_0FDB); // 0xD69AC0
const AIR_MASS_K: f32 = f32::from_bits(0x3E19_999A); // 0xB9C328, 0.15
const ONE: f32 = f32::from_bits(0x3F80_0000); // 0xB9B664
/// Red, green, blue wavelengths, µm (`0xBEAD2C/28/24`).
const WAVELENGTH: [f32; 3] = [f32::from_bits(0x3F26_6666), f32::from_bits(0x3F11_EB85), f32::from_bits(0x3EF3_3333)];
const AEROSOL_EXP: f32 = f32::from_bits(0xBFA6_6666); // 0xBEAD20, -1.3
const RAYLEIGH_EXP: f32 = f32::from_bits(0xC082_8F5C); // 0xBEAD1C, -4.08
const RAYLEIGH_K: f32 = f32::from_bits(0xBC0F_1D3F); // 0xBEAD18, -0.008735
const NEG_ZERO: f32 = f32::from_bits(0x8000_0000); // 0xBEAA2C
const BETA_RAY: [f32; 3] = [f32::from_bits(0x3A36_C122), f32::from_bits(0x3A9A_85C8), f32::from_bits(0x3B20_3583)]; // 0xBEAF28/24/20
const BETA_RAY_DASH: [f32; 3] = [f32::from_bits(0x382E_8482), f32::from_bits(0x3893_8EE6), f32::from_bits(0x3918_FD05)]; // 0xBEAF1C/18/14
const BETA_MIE: [f32; 3] = [f32::from_bits(0x3BBC_1B9E), f32::from_bits(0x3BF2_7912), f32::from_bits(0x3C2C_4439)]; // 0xBEAF04/00/FC
const BETA_MIE_DASH: [f32; 3] = [f32::from_bits(0x3AAE_D27B), f32::from_bits(0x3AE3_56BC), f32::from_bits(0x3B23_AF17)]; // 0xBEAF10/0C/08
const TWO: f32 = f32::from_bits(0x4000_0000); // 0xB92874
const SHADOW_FADE: f32 = f32::from_bits(0x4248_0000); // 0xB984AC, 50 m
const MINUS_ONE: f32 = f32::from_bits(0xBF80_0000); // 0xDFDB5C

/// What `FUN_004654D0` writes into the live params.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Derived {
    /// `L+0x20`: the unit direction toward the sun (w 0). The lit shaders take its negation.
    pub sun: [f32; 4],
    /// `L+0x30`: toward the shadow sun, the arc at time `0.8·T + 0.1`. The shadow cascades take its
    /// negation (`0x466BEA`–`0x466C40` → view `+0x2BB0`).
    pub shadow_sun: [f32; 4],
    /// `L+0x40`: the sun's colour through the air (`FUN_00464D40`), light intensity included, w 0.
    pub sun_colour: [f32; 4],
    /// `L+0xF0`: the shadow arc with its zenith turned by ±1.5705 (`FUN_00464C40`). No reader is known.
    pub aux: [f32; 4],
    /// `L+0x148`, `+0x154`, `+0x160`, `+0x16C`: βR, βR′, βM, βM′ (`FUN_00464F40`).
    pub beta_ray: [f32; 3],
    pub beta_ray_dash: [f32; 3],
    pub beta_mie: [f32; 3],
    pub beta_mie_dash: [f32; 3],
    /// `L+0x1A8`, `+0x1AC`: the first arc's zenith and azimuth, which the exe caches.
    pub zenith: f32,
    pub azimuth: f32,
}

fn libm(f: fn(f64) -> f64, x: f32) -> f32 {
    f(f64::from(x)) as f32
}

/// `FUN_00466010`: `pow` through f64.
fn powf(a: f32, b: f32) -> f32 {
    f64::from(a).powf(f64::from(b)) as f32
}

/// `0x4654DF`–`0x46551A`: a time of day and the light angle to (zenith, azimuth).
fn sun_angles(time: f32, angle: f32) -> (f32, f32) {
    let az = angle * DEG_TO_RAD;
    if HALF > time {
        ((HALF - time) * PI_3141, az + PI_3141)
    } else {
        ((time - HALF) * PI_3141, az)
    }
}

/// `FUN_00464C40`: the direction of (zenith, azimuth), and the same azimuth at the zenith turned by
/// ±1.5705.
fn sphere_dir(zen: f32, az: f32) -> ([f32; 4], [f32; 4]) {
    let s = libm(f64::sin, zen);
    let caz = libm(f64::cos, az);
    let x = caz * s;
    let y = libm(f64::cos, zen);
    let saz = libm(f64::sin, az);
    let z = saz * s;
    let zen2 = if zen > HALF_PI_15705 { zen + HALF_PI_15705 } else { zen - HALF_PI_15705 };
    let s2 = libm(f64::sin, zen2);
    ([x, y, z, 0.0], [caz * s2, libm(f64::cos, zen2), saz * s2, 0.0])
}

/// `FUN_00464D40`: the sun at zenith `theta` through `m` air masses, Rayleigh and aerosol (turbidity)
/// attenuation per wavelength, times the light multiplier and intensity. `cos θ` comes from the sine
/// table at `0xCF2900`.
fn sun_colour(theta: f32, a: &Atmosphere) -> [f32; 4] {
    let beta = a.scatter.turbinity * TURBIDITY_SCALE - TURBIDITY_BIAS;
    let p = powf(AIR_MASS_DEG - theta * RAD_TO_DEG, AIR_MASS_EXP);
    let index = ((SINE_STEPS / TWO_PI) * theta + HALF).trunc() as i32;
    let m = ONE / (p * AIR_MASS_K - crate::water_sim::waterline::sine(index.wrapping_sub(0x800) as u32));
    let mut out = [0.0f32; 4];
    for i in 0..3 {
        let q = (powf(WAVELENGTH[i], AEROSOL_EXP) * m) * beta;
        let aerosol = (f64::from(NEG_ZERO - q)).exp() as f32;
        let r = (powf(WAVELENGTH[i], RAYLEIGH_EXP) * m) * RAYLEIGH_K;
        let rayleigh = f64::from(r).exp() as f32;
        let v = a.light_multiplier[i] * (aerosol * rayleigh);
        out[i] = a.light_intensity * if v > 0.0 { v } else { 0.0 };
    }
    out[3] = a.light_intensity * 0.0;
    out
}

/// `FUN_004654D0` on the live look.
pub fn derive(a: &Atmosphere) -> Derived {
    let (zenith, azimuth) = sun_angles(a.time, a.light_angle);
    let (sun, _) = sphere_dir(zenith, azimuth);
    let (zen2, az2) = sun_angles(a.time * SHADOW_TIME_SCALE + SHADOW_TIME_BIAS, a.light_angle);
    let (shadow_sun, aux) = sphere_dir(zen2, az2);
    let scale = |k: [f32; 3], m: f32| [k[0] * m, k[1] * m, k[2] * m];
    Derived {
        sun,
        shadow_sun,
        sun_colour: sun_colour(zenith, a),
        aux,
        beta_ray: scale(BETA_RAY, a.scatter.beta_ray),
        beta_ray_dash: scale(BETA_RAY_DASH, a.scatter.beta_ray),
        beta_mie: scale(BETA_MIE, a.scatter.beta_mie),
        beta_mie_dash: scale(BETA_MIE_DASH, a.scatter.beta_mie),
        zenith,
        azimuth,
    }
}

/// `atmosphereData` (`FUN_00465630`, ring `0x017E51E0 + 0x70·slot`): `ScatteringConst`,
/// `ScatteringOneOverBeta1Plus2`, `ScatteringBeta1Plus2`, `ScatteringBetaDash1`, `ScatteringBetaDash2`,
/// `ScatteringHG`, `ScatteringTermMultiplier`. Row 5's `y` is `g + 1` (`addss` at `0x465828`).
pub fn atmosphere_data(a: &Atmosphere, d: &Derived) -> [[f32; 4]; 7] {
    let sum = [d.beta_ray[0] + d.beta_mie[0], d.beta_ray[1] + d.beta_mie[1], d.beta_ray[2] + d.beta_mie[2]];
    let g = a.scatter.henyey_greenstein;
    [
        [a.atmosphere_force, ONE / a.atmosphere_limit, a.haze_force, ONE / a.haze_limit],
        [ONE / sum[0], ONE / sum[1], ONE / sum[2], 0.0],
        [sum[0], sum[1], sum[2], 0.0],
        [d.beta_ray_dash[0], d.beta_ray_dash[1], d.beta_ray_dash[2], 0.0],
        [d.beta_mie_dash[0], d.beta_mie_dash[1], d.beta_mie_dash[2], 0.0],
        [ONE - g * g, g + ONE, g * TWO, 0.0],
        [a.scatter.extinction, a.scatter.inscattering, 0.0, 0.0],
    ]
}

/// The view's shadow range as the light block reads it: the near plane (`+0x260`), the end of the
/// shadowed range (`+0x264`) and the four cascade lengths (`+0x950..+0x95C`, ShadowBaseDistance·3^i,
/// `0x859320`–`0x859377`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowRange {
    pub near: f32,
    pub end: f32,
    pub lengths: [f32; 4],
}

impl ShadowRange {
    /// The range of a view with near plane `near` under `Graphics.SetShadowBaseDistance(base)`: the
    /// lengths `base · 3^i` (`0x859320`–`0x859377`, k = `[0xBA8990]` = 3.0; the order of the float32
    /// products is INFERRED, exact for the integer bases the scripts set), and the end at the last split,
    /// `near + Σ lengths`, which is what `+0x264` holds in all five captures (its writer is not read).
    pub fn from_base(near: f32, base: f32) -> ShadowRange {
        let lengths = [base, base * 3.0, base * 9.0, base * 27.0];
        let end = (lengths[3] + (lengths[2] + (lengths[1] + lengths[0]))) + near;
        ShadowRange { near, end, lengths }
    }

    /// The view-depth slabs the four cascades cover: each starts and ends 10/1024 of its length outside its
    /// split (view `+0x47C + 0x114·c`; read from the captures' views, the writer is not read).
    pub fn slabs(&self) -> [[f32; 2]; 4] {
        let mut start = self.near;
        self.lengths.map(|length| {
            let pad = length * (10.0 / 1024.0);
            let slab = [start - pad, start + length + pad];
            start += length;
            slab
        })
    }
}

/// The cascades' world-to-clip matrices (`FUN_00859860`, view `+0xC00`): the shadow view looks from the eye
/// along the sun's travel direction `[0xDFC2F8]+0x2BB0` with +Y up; the whole shadowed frustum's bounds in it
/// set the depth range, its near plane 300 m (`[0xBAD270]`) toward the sun so a caster outside the frustum
/// still casts; and each cascade is cropped to its own slab's bounds in x and y. `corners` are in world space.
pub fn shadow_cascades(eye: glam::Vec3, sun_travel: glam::Vec3, frustum: &[glam::Vec3; 8], slabs: &[[glam::Vec3; 8]; 4]) -> [glam::Mat4; 4] {
    use glam::{Mat4, Vec3, Vec4};
    // FUN_00825540 is handed the eye and the point one step along the sun, and normalizes their difference.
    let z = ((eye + sun_travel) - eye).normalize();
    let x = Vec3::Y.cross(z).normalize_or(Vec3::X);
    let y = z.cross(x);
    let view = Mat4::from_cols(Vec4::new(x.x, y.x, z.x, 0.0), Vec4::new(x.y, y.y, z.y, 0.0), Vec4::new(x.z, y.z, z.z, 0.0), Vec4::new(-eye.dot(x), -eye.dot(y), -eye.dot(z), 1.0));
    let bounds = |m: &Mat4, corners: &[Vec3; 8]| {
        corners.iter().map(|c| m.transform_point3(*c)).fold((Vec3::MAX, Vec3::MIN), |(lo, hi), p| (lo.min(p), hi.max(p)))
    };
    let (lo, hi) = bounds(&view, frustum);
    let near = lo.z - 300.0;
    // The map of lo..hi onto −1..1 in x and y, with depth scale `sz` and offset `tz`.
    let fit = |lo: Vec3, hi: Vec3, sz: f32, tz: f32| {
        let (size, sum) = (hi - lo, hi + lo);
        Mat4::from_cols(
            Vec4::new(2.0 / size.x, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 2.0 / size.y, 0.0, 0.0),
            Vec4::new(0.0, 0.0, sz, 0.0),
            Vec4::new(-sum.x / size.x, -sum.y / size.y, tz, 1.0),
        )
    };
    let whole = fit(lo, hi, 1.0 / (hi.z - near), -near / (hi.z - near)) * view;
    slabs.map(|slab| {
        let (lo, hi) = bounds(&whole, &slab);
        fit(lo, hi, 1.0, 0.0) * whole
    })
}

/// What a caster is tested by in the shadow pass: its box swept along the sun, and the sphere around that
/// (record `+0xBC`, 16 points, and `+0xAC`), in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CasterBounds {
    pub centre: glam::Vec3,
    pub radius: f32,
    pub points: [glam::Vec3; 16],
}

/// The swept bounds of an object at `world` whose own box is `lo..hi` (`0x474436`–`0x474831`). The sweep is
/// long enough to carry the box's far side below `ground` (`[0x127CEB8]`, the height under the camera) by
/// 10 m (`[0xB9C174]`), and at least twice the box's radius in height. `sun` is the shadow sun's travel
/// direction.
pub fn caster_bounds(world: &glam::Mat4, lo: glam::Vec3, hi: glam::Vec3, sun: glam::Vec3, ground: f32) -> CasterBounds {
    let (centre, radius) = ((lo + hi) * 0.5, (hi - lo).length() * 0.5);
    let sun_y = world.inverse().transform_vector3(sun).normalize().y;
    let below = (ground - world.w_axis.y - 10.0).min(0.0);
    let length = ((radius * 2.0 - below) / -sun_y).abs();
    let corner = |i: usize| {
        let pick = |axis: usize| if i >> axis & 1 == 0 { lo[axis] } else { hi[axis] };
        world.transform_point3(glam::Vec3::new(pick(0), pick(1), pick(2))) + if i < 8 { glam::Vec3::ZERO } else { sun * length }
    };
    // Two equal spheres `length` apart, merged (`FUN_00823FD0`), grown by the first row's scale (`0x858198`).
    CasterBounds {
        centre: world.transform_point3(centre) + sun * (length * 0.5),
        radius: (radius + length * 0.5) * world.x_axis.truncate().length(),
        points: std::array::from_fn(corner),
    }
}

/// Which cascades an object casts into (`FUN_00466D40`, `0x467030`–`0x4670B2`): the planes of the camera's
/// shadowed view (record `+0x304`, `+0x31C`), and of its four slabs of view depth (`+0x364`, `+0x3A4`).
#[derive(Clone, Copy, Debug)]
pub struct CasterGate {
    frustum: [glam::Vec4; 6],
    slabs: [[glam::Vec4; 2]; 4],
}

impl CasterGate {
    /// The gate of a view from `eye` whose shadowed range and slabs have these corners: four near, then four
    /// far, each four in the order (−x −y), (+x −y), (−x +y), (+x +y).
    pub fn new(eye: glam::Vec3, frustum: &[glam::Vec3; 8], slabs: &[[glam::Vec3; 8]; 4]) -> CasterGate {
        let plane = |n: glam::Vec3, at: glam::Vec3| n.extend(-n.dot(at));
        let ray = |i: usize| frustum[4 + i] - eye;
        let middle = ray(0) + ray(1) + ray(2) + ray(3);
        let side = |a: usize, b: usize| {
            let n = ray(a).cross(ray(b)).normalize();
            plane(if n.dot(middle) < 0.0 { -n } else { n }, eye)
        };
        let across = (frustum[5] - frustum[4]).cross(frustum[6] - frustum[4]).normalize();
        let forward = if across.dot(middle) < 0.0 { -across } else { across };
        let ends = |c: &[glam::Vec3; 8]| [plane(forward, c[0]), plane(-forward, c[4])];
        let [near, far] = ends(frustum);
        CasterGate { frustum: [side(0, 1), side(1, 3), side(3, 2), side(2, 0), near, far], slabs: slabs.each_ref().map(ends) }
    }

    /// Bit `c` is set when the object casts into cascade `c`; 0 when it casts nowhere.
    pub fn cascades(&self, b: &CasterBounds) -> u8 {
        let distance = |p: &glam::Vec4, at: glam::Vec3| p.truncate().dot(at) + p.w;
        let without = |mask: u8, outside: &dyn Fn(&glam::Vec4) -> bool| {
            (0..4).filter(|&c| self.slabs[c].iter().any(outside)).fold(mask, |m, c| m & !(1 << c))
        };
        // FUN_00858150: the sphere against the view, and against each slab.
        if self.frustum.iter().any(|p| distance(p, b.centre) < -b.radius) {
            return 0;
        }
        let mask = without(0xF, &|p| distance(p, b.centre) < -b.radius);
        if self.frustum.iter().all(|p| distance(p, b.centre) >= b.radius) {
            return mask;
        }
        // FUN_00857C00, for a sphere that crosses the view's edge: the swept box's points the same way.
        let points_outside = |p: &glam::Vec4| b.points.iter().all(|&q| distance(p, q) < 0.0);
        if self.frustum.iter().any(points_outside) {
            return 0;
        }
        without(mask, &points_outside)
    }
}

/// `globalLightData` rows 0–10 (`FUN_00465630`, ring `0x018C1FE0 + 0x1B0·slot`): `dirLightDir`,
/// `dirLightColor`, `rimLightColor`, `ambientCube[6]` (+X, −X, +Y, −Y, +Z, −Z), `shadowFade`,
/// `shadowSlices`. Rows 11–26, `worldShadowProj[4]`, are the shadow view's matrices, copied straight
/// from the view (`0x465C3B`); they are not built here.
pub fn light_block(a: &Atmosphere, d: &Derived, s: &ShadowRange) -> [[f32; 4]; 11] {
    let mut r = [[0.0f32; 4]; 11];
    r[0] = d.sun.map(|c| NEG_ZERO - c);
    r[1] = d.sun_colour;
    r[2] = a.rim_color;
    for face in 0..6 {
        r[3 + face] = std::array::from_fn(|i| a.ambient_cube[face][i] * a.ambient_color[i]);
    }
    let start = s.end - SHADOW_FADE;
    let inv = ONE / (s.end - start);
    r[9] = [start, s.end, inv * MINUS_ONE, inv * s.end];
    let mut sum = s.lengths[0];
    let s0 = s.near + sum;
    sum = s.lengths[1] + sum;
    let s1 = s.near + sum;
    sum = s.lengths[2] + sum;
    let s2 = s.near + sum;
    let s3 = (s.lengths[3] + sum) + s.near;
    r[10] = [s0, s1, s2, s3];
    r
}

// ---- The sky pass's dome and constants (`FUN_0047F2F0`, `FUN_0047CD40`, `FUN_0047F7C0`) ----

/// The dome's grid size by `[Render] SkyDetail` 0, 1, 2 (`0xD2AE74`, indexed by `[0xDFC358]`).
pub const SKY_DOME_SIZES: [u32; 3] = [16, 64, 128];

/// `FUN_0047CD40` with `n` rows and columns: the unit sphere the sky pass draws, `(n + 1)²` vertices,
/// row `j` at polar angle `j·π/n` (y = cos) and column `i` at azimuth `i·2π/n`, the angles accumulated in
/// float32 and their sines and cosines read from the table at `0xCF2900`; and its triangle strip,
/// `2n(n + 2) − 2` indices with a repeated pair between rows. The vertices' texture coordinates are not
/// built: `PgSkyVP` reads the position alone.
pub fn sky_dome(n: u32) -> (Vec<[f32; 3]>, Vec<u32>) {
    let sine = crate::water_sim::waterline::sine;
    let index = |k: f32, angle: f32| (k * angle + HALF) as i32;
    let k_cos = SINE_STEPS / TWO_PI; // 8192 / [0xD69AC0]
    let k_sin = SINE_STEPS / TWO_PI; // 8192 / [0xD69BA4]
    let row_step = f32::from_bits(0x4049_0FDB) / n as f32; // [0xB9285C] π
    let col_step = TWO_PI / n as f32; // [0xBEAB58] 2π
    let mut vertices = Vec::with_capacity(((n + 1) * (n + 1)) as usize);
    let mut polar = 0.0f32;
    for _ in 0..=n {
        let y = NEG_ZERO - sine(index(k_cos, polar).wrapping_sub(0x800) as u32);
        let ring = sine(index(k_sin, polar) as u32);
        let mut azimuth = 0.0f32;
        for _ in 0..=n {
            let x = NEG_ZERO - sine(index(k_cos, azimuth).wrapping_sub(0x800) as u32) * ring;
            let z = sine(index(k_sin, azimuth) as u32) * ring;
            vertices.push([x, y, z]);
            azimuth += col_step;
        }
        polar += row_step;
    }
    let mut indices = Vec::with_capacity((2 * n * (n + 2) - 2) as usize);
    for row in 0..n {
        if row != 0 {
            indices.push(*indices.last().expect("a row before"));
            indices.push((n + 1) * row);
        }
        for col in 0..=n {
            indices.push(row * (n + 1) + col);
            indices.push(col + (row + 1) * (n + 1));
        }
    }
    (vertices, indices)
}

/// The sky pass's `projectParams` (`0x47F852`–`0x47FB19`): the projection's `_33` and `_43`, then
/// `0.8·far` and `1 / (0.99·far − 0.8·far)` in float32, `far` the view distance's far plane.
pub fn sky_project_params(m33: f32, m43: f32, far: f32) -> [f32; 4] {
    let start = far * f32::from_bits(0x3F4C_CCCD); // [0xB9852C] 0.8
    let end = far * f32::from_bits(0x3F7D_70A4); // [0xD2D838] 0.99
    [m33, m43, start, ONE / (end - start)]
}

/// The exe functions this file ports, against the exe's own bytes: each test reads the vectors file
/// `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`) and feeds the same
/// inputs to the private item that does the function's work (private, so the test lives here).
#[cfg(test)]
mod fn_vectors {
    use super::sphere_dir;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// Compares one captured float with the port's value, bit for bit, with two named exceptions (the NaN rules of the
    /// brief). A signalling-NaN row (`snan`): both NaN outputs are quieted (top mantissa bit set) before comparing, since
    /// the harness keeps a signalling NaN's bits through `fld m32` where a real x87 quiets it at the load. An invalid
    /// operation gives `0xFFC00000` on x86 and `0x7FC00000` on this arm64 host for the same Rust: exactly that pair compares
    /// equal, nothing else (no other payload, and not the pair the other way round).
    fn same_float(rust: f32, exe_bits: u32, snan: bool) -> bool {
        let (r, e) = if snan {
            let q = |b: u32| if b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 { b | 0x0040_0000 } else { b };
            (q(rust.to_bits()), q(exe_bits))
        } else {
            (rust.to_bits(), exe_bits)
        };
        r == e || (e == 0xFFC0_0000 && r == 0x7FC0_0000)
    }

    /// `0x464C40`, `sphere_dir` (this file): the zenith and azimuth as the direction `[x, y, z, 0]` written to the block at
    /// esi, and the azimuth at the zenith turned by plus or minus 1.5705 (the second vector) written to the block at edi,
    /// words 0xE0..0xEC. The exe's sine and cosine are msvcr80's, in double, rounded to a float, as the port's `libm`.
    /// Inputs 0 and 1 are the two empty out blocks; zen and az are inputs 2 and 3. The harness fills an out block with
    /// `0xCD` before the call, so every other word of the edi block still holds that fill after the exe, as the port leaves
    /// it. Every row returns. Six rows are not compared: those whose zenith or azimuth is ±3.4028235e38, the largest finite
    /// floats (rows 10, 11, 22, 23, 34 and 35 of `tests/fn_vectors/00464c40.vec`). There the exe's sine and cosine (msvcr80's
    /// `__libm_sse2_sin` and `__libm_sse2_cos`) and the port's `libm` (the host's `f64::sin` and `f64::cos`) disagree in the
    /// value of a sine or cosine, and in the sign of a zero in the first vector's x. The other 334 rows agree bit for bit.
    /// Open (INFERRED cause, the argument reduction of the two libraries differs for arguments this large): the port does not
    /// have msvcr80's sine and cosine. Either that CRT pair is ported as a callee, or main decides these rows are outside
    /// the game's range.
    #[test]
    fn fn_00464c40_sphere_dir() {
        let v = load(include_str!("../tests/fn_vectors/00464c40.vec"), "0x00464c40");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (340, 0));
        let (mut compared, mut excluded) = (0, 0);
        for c in ok {
            let (zen, az) = (c.input_f32(2), c.input_f32(3));
            // The two largest finite floats: the six rows the doc comment names, not compared.
            if zen.abs() == f32::MAX || az.abs() == f32::MAX {
                excluded += 1;
                continue;
            }
            compared += 1;
            let snan = [zen, az].into_iter().any(|x| is_snan(x.to_bits()));
            let (first, second) = sphere_dir(zen, az);
            let (out_a, out_b) = (&c.outputs[0], &c.outputs[1]);
            for (i, g) in first.iter().enumerate() {
                assert!(same_float(*g, word(out_a, 4 * i), snan), "case {} out_a word {i}: rust {:#010x} exe {:#010x}", c.index, g.to_bits(), word(out_a, 4 * i));
            }
            let at = 0xE0 / 4;
            for (i, g) in second.iter().enumerate() {
                assert!(same_float(*g, word(out_b, 4 * (at + i)), snan), "case {} out_b word {}: rust {:#010x} exe {:#010x}", c.index, at + i, g.to_bits(), word(out_b, 4 * (at + i)));
            }
            for w in (0..out_b.len() / 4).filter(|w| !(at..at + 4).contains(w)) {
                assert_eq!(word(out_b, 4 * w), 0xCDCD_CDCD, "case {} out_b word {w} changed by the exe", c.index);
            }
        }
        assert_eq!((compared, excluded), (334, 6));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_formats::schema::FieldValue;

    /// A record of `key` named `name` whose fields are all `v`, its blend time `secs`.
    fn record(key: u32, name: &str, v: f32, secs: f32) -> AtmosphereBase {
        let base = AtmosphereBase::from_fields(key, &fields(name, v)).expect("a full record");
        AtmosphereBase { interpolate_time: secs, ..base }
    }

    fn fields(name: &str, v: f32) -> Vec<(u32, FieldValue)> {
        let floats = [
            "InterpolateTime", "LightMultiplier_X", "LightMultiplier_Y", "LightMultiplier_Z", "LightMultiplier_W",
            "LightIntensity", "LightTime", "SunEmissiveColor_X", "SunEmissiveColor_Y", "SunEmissiveColor_Z",
            "SunEmissiveColor_W", "AmbientColorMultiplier", "AmbientCube0Multiplier", "AmbientCube1Multiplier",
            "AmbientCube2Multiplier", "AmbientCube3Multiplier", "AmbientCube4Multiplier", "AmbientCube5Multiplier",
            "RimColorMultiplier", "ScatterHGg", "ScatterTurbinity", "ScatterInscatteringMultiplier",
            "ScatterExtinctionMultiplier", "ScatterBetaRayMultiplier", "ScatterBetaMieMultiplier", "AtmosphereLimit",
            "AtmosphereForce", "HazeLimit", "HazeForce", "BloomAmount", "BloomMultiplier", "BloomThreshold",
            "BloomBlurRadius", "BloomTargetLuminance", "BloomContastMultiplier", "BloomContastLimit",
            "BloomAdaptiveLuminanceScale", "BloomAdaptiveLuminancePercent", "WindDirection_X", "WindDirection_Y",
            "WindForce", "BloomAdaptiveLuminanceMin", "BloomAdaptiveLuminanceMax", "BloomAdaptiveLuminanceMinKeyScale",
            "BloomAdaptiveLuminanceMaxKeyScale",
        ];
        let words = ["AmbientColor", "AmbientCube0", "AmbientCube1", "AmbientCube2", "AmbientCube3", "AmbientCube4", "AmbientCube5", "RimColor", "Gradient0_Color2", "Gradient1_Color1"];
        let mut out: Vec<(u32, FieldValue)> = floats.iter().map(|n| (pandemic_hash_m2(n), FieldValue::F32(v))).collect();
        out.extend(words.iter().map(|n| (pandemic_hash_m2(n), FieldValue::U32(0xFFFF_FFFF))));
        out.push((pandemic_hash_m2("Name"), FieldValue::U32(pandemic_hash_m2(name))));
        // The five ramps, empty (`Index1 == Index2`); the two colours above are set already.
        for n in 0..5 {
            for field in ["Index1", "Index2", "Color1", "Color2"] {
                let key = pandemic_hash_m2(&format!("Gradient{n}_{field}"));
                if out.iter().all(|(h, _)| *h != key) {
                    out.push((key, FieldValue::U32(0)));
                }
            }
        }
        out
    }

    fn square(key: u32, x0: f32, z0: f32, size: f32) -> RegionShape {
        RegionShape { key, points: vec![[x0, z0], [x0 + size, z0], [x0 + size, z0 + size], [x0, z0 + size]] }
    }

    /// Regions A, B, C (keys 1, 2, 3), squares that all cover (5, 5); each has `default` (A's
    /// LightIntensity 4, B's 2, C's 3) and A also `night` (LightIntensity 9).
    fn three() -> AtmosphereRegions {
        let mut m = AtmosphereRegions::empty();
        m.load(AtmosphereRegionData {
            regions: vec![square(1, 0.0, 0.0, 10.0), square(2, 2.0, 2.0, 10.0), square(3, 4.0, 4.0, 10.0)],
            settings: vec![
                record(1, "default", 4.0, 2.0),
                record(1, "night", 9.0, 2.0),
                record(2, "default", 2.0, 2.0),
                record(3, "default", 3.0, 2.0),
            ],
            global: None,
        })
        .unwrap();
        m
    }

    /// With the worldentity's record the setting outside every region is that record, not the
    /// engine's own default: a load in immediate mode (the scripts turn it on for a load) shows it,
    /// and leaving the last region blends back to it over its own `InterpolateTime`.
    #[test]
    fn the_global_default_is_the_worldentitys_record() {
        let mut m = AtmosphereRegions::empty();
        m.set_immediate(true);
        m.load(AtmosphereRegionData {
            regions: vec![square(1, 0.0, 0.0, 10.0)],
            settings: vec![record(1, "default", 4.0, 2.0)],
            global: Some(record(GLOBAL_DEFAULT_KEY, "default", 1.15, 6.0)),
        })
        .unwrap();
        m.tick([50.0, 50.0], 0.0);
        assert_eq!(m.live().light_intensity, 1.15, "the load shows the record");
        m.tick([5.0, 5.0], 0.0);
        assert_eq!(m.live().light_intensity, 4.0);
        m.set_immediate(false);
        m.tick([50.0, 50.0], 3.0);
        // A tick applies the blend at the time elapsed before it, then adds its own.
        m.tick([50.0, 50.0], 0.0);
        assert!((m.live().light_intensity - (4.0 + (1.15 - 4.0) * 0.5)).abs() < 1e-4, "half way after half its 6 s: {}", m.live().light_intensity);
    }

    fn default() -> u32 {
        pandemic_hash_m2("default")
    }

    #[test]
    fn the_polygon_test_is_the_box_then_the_crossing_count() {
        // An L: the square (0,0)-(10,10) without its top-right quarter.
        let r = Region {
            key: 1,
            points: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 5.0], [5.0, 5.0], [5.0, 10.0], [0.0, 10.0]],
            min: [0.0, 0.0],
            max: [10.0, 10.0],
            setting: 0,
            inside: false,
        };
        assert!(r.contains([2.0, 2.0]));
        assert!(r.contains([8.0, 2.0]));
        assert!(r.contains([2.0, 8.0]));
        assert!(!r.contains([8.0, 8.0]), "inside the box, outside the polygon");
        assert!(!r.contains([12.0, 2.0]), "outside the box");
        assert!(!r.contains([2.0, -1.0]), "outside the box");
    }

    #[test]
    fn entering_changes_to_the_region_and_leaving_all_returns_to_the_default() {
        let mut m = three();
        assert_eq!(m.current(), (GLOBAL_DEFAULT_KEY, default()));
        m.tick([1.0, 1.0], 0.1);
        assert_eq!(m.current(), (1, default()));
        m.tick([-5.0, -5.0], 0.1);
        assert_eq!(m.current(), (GLOBAL_DEFAULT_KEY, default()));
    }

    #[test]
    fn leaving_one_changes_to_the_last_region_still_inside() {
        let mut m = three();
        m.tick([5.0, 5.0], 0.1);
        // All three entered in table order: the last change wins.
        assert_eq!(m.current(), (3, default()));
        // Out of C only (x 4..14 lost below 4), still in A and B: A then B, B last.
        m.tick([3.0, 3.0], 0.1);
        assert_eq!(m.current(), (2, default()));
        // Out of B too: A.
        m.tick([1.0, 1.0], 0.1);
        assert_eq!(m.current(), (1, default()));
    }

    #[test]
    fn a_change_blends_linearly_over_the_target_interpolate_time() {
        let mut m = three();
        let from = Atmosphere::default().light_intensity;
        // The change happens in this frame's selection and the blend starts at t = 0.
        m.tick([1.0, 1.0], 1.0);
        assert_eq!(m.live().light_intensity, from);
        assert!(m.is_interpolating());
        // 1 s of 2: half way.
        m.tick([1.0, 1.0], 1.0);
        assert_eq!(m.live().light_intensity, from + (4.0 - from) * 0.5);
        m.tick([1.0, 1.0], 1.0);
        assert_eq!(m.live().light_intensity, 4.0);
        assert!(!m.is_interpolating());
    }

    #[test]
    fn immediate_mode_snaps() {
        let mut m = three();
        m.set_immediate(true);
        m.tick([1.0, 1.0], 0.1);
        assert_eq!(m.live().light_intensity, 4.0);
        assert!(!m.is_interpolating());
    }

    #[test]
    fn a_setting_for_the_current_region_applies_at_once() {
        let mut m = three();
        m.set_immediate(true);
        m.tick([1.0, 1.0], 0.1);
        assert_eq!(m.change_region_setting(1, pandemic_hash_m2("night")), SettingChange::Stored { applied_now: true });
        assert_eq!(m.current(), (1, pandemic_hash_m2("night")));
        m.tick([1.0, 1.0], 0.1);
        assert_eq!(m.live().light_intensity, 9.0);
    }

    #[test]
    fn a_setting_for_another_region_waits_for_its_entry() {
        let mut m = three();
        assert_eq!(m.change_region_setting(1, pandemic_hash_m2("night")), SettingChange::Stored { applied_now: false });
        assert_eq!(m.current(), (GLOBAL_DEFAULT_KEY, default()));
        assert_eq!(m.region_setting(1), Some(pandemic_hash_m2("night")));
        m.set_immediate(true);
        m.tick([1.0, 1.0], 0.1);
        assert_eq!(m.current(), (1, pandemic_hash_m2("night")));
        assert_eq!(m.live().light_intensity, 9.0);
    }

    #[test]
    fn a_name_the_region_has_no_record_of_changes_nothing() {
        let mut m = three();
        assert_eq!(m.change_region_setting(2, pandemic_hash_m2("night")), SettingChange::NoRecord);
        assert_eq!(m.region_setting(2), Some(default()));
        assert_eq!(m.change_region_setting(0, default()), SettingChange::NoRecord);
    }

    /// `Begin` copies the target buffer to staging, the setters write staging, and `End(t)` makes
    /// it the target over `t` seconds (x360 `0x82319248`, `0x82319288`); the blend then runs as any
    /// other, linearly.
    #[test]
    fn end_blends_the_batch_over_its_seconds() {
        let mut m = AtmosphereRegions::empty();
        m.set_data(AtmosphereRegionData { regions: Vec::new(), settings: Vec::new(), global: Some(record(GLOBAL_DEFAULT_KEY, "default", 1.15, 1.0)) }).unwrap();
        m.world_loaded();
        m.tick([0.0, 0.0], 2.0);
        m.tick([0.0, 0.0], 0.0);
        let before = m.live().light_intensity;
        assert_eq!(before, 1.15);
        m.begin();
        assert!(!m.set(&AtmosphereSet::LightIntensity(9.0)), "a typed setter is dropped in a batch");
        m.set(&AtmosphereSet::Value("fLightIntensity".to_string(), 5.0));
        m.set(&AtmosphereSet::Value("fBloomAmount".to_string(), 0.75));
        assert_eq!(m.live().light_intensity, before, "the batch writes staging, not the live look");
        m.end(8.0);
        assert!(m.is_interpolating());
        m.tick([0.0, 0.0], 4.0);
        m.tick([0.0, 0.0], 0.0);
        assert!((m.live().light_intensity - (before + (5.0 - before) * 0.5)).abs() < 1e-5, "half way after 4 of 8 s");
        m.tick([0.0, 0.0], 4.0);
        m.tick([0.0, 0.0], 0.0);
        assert_eq!((m.live().light_intensity, m.live().bloom.amount), (5.0, 0.75));
        assert!(!m.is_interpolating());
        m.end(8.0);
        assert!(!m.is_interpolating(), "End outside a batch does nothing");
    }

    #[test]
    fn immediate_mode_snaps_a_batch_and_ends_it_the_next_frame() {
        let mut m = AtmosphereRegions::empty();
        m.set_immediate(true);
        m.begin();
        m.set(&AtmosphereSet::Value("fLightIntensity".to_string(), 5.0));
        m.end(8.0);
        m.tick([0.0, 0.0], 0.1);
        assert_eq!(m.live().light_intensity, 5.0);
        assert!(m.is_interpolating(), "this frame snaps; the next one completes");
        m.tick([0.0, 0.0], 0.1);
        assert!(!m.is_interpolating(), "the elapsed time was taken to the duration (0x4EC4C7)");
    }

    /// `airstrike_atomsphere_carpetbomb.lua`'s batch: every key it sets, then `End()` (0 s). The
    /// strike look shows on the first frame after, and `fTimeRestore` = 0.6 blends back to the
    /// region's look, once.
    #[test]
    fn a_strike_look_blends_back_over_its_restore_time() {
        let mut m = three();
        m.set_immediate(true);
        m.tick([1.0, 1.0], 0.1);
        m.tick([1.0, 1.0], 0.1);
        m.set_immediate(false);
        let region = m.live().clone();
        assert!(!m.is_interpolating());
        carpet_bomb(&mut m);
        m.tick([1.0, 1.0], 0.1);
        assert_eq!((m.live().light_intensity, m.live().bloom.amount), (0.25, 0.1), "the strike look");
        assert!(m.is_interpolating());
        assert_eq!((m.duration, m.elapsed), (0.6, 0.1), "the restore's blend, one frame in");
        m.tick([1.0, 1.0], 0.2);
        m.tick([1.0, 1.0], 0.3);
        assert!(m.live().light_intensity > 0.25 && m.live().light_intensity < 4.0, "{}", m.live().light_intensity);
        m.tick([1.0, 1.0], 0.1);
        m.tick([1.0, 1.0], 0.1);
        assert!(!m.is_interpolating());
        assert_eq!(*m.live(), region, "the region's look, every word the strike set");
        m.tick([1.0, 1.0], 0.1);
        assert!(!m.is_interpolating(), "no second restore");
        // A batch that sets no restore time asks for none.
        m.begin();
        m.set(&AtmosphereSet::Value("fLightIntensity".to_string(), 7.0));
        m.end(0.0);
        m.tick([1.0, 1.0], 0.1);
        m.tick([1.0, 1.0], 0.1);
        assert_eq!((m.live().light_intensity, m.is_interpolating()), (7.0, false));
    }

    /// A region change while a strike blends leaves the target buffer's restore time: the region's
    /// blend ends, restores onto itself once and stops.
    #[test]
    fn a_region_change_during_a_strike_keeps_the_restore_word_once() {
        let mut m = three();
        m.set_immediate(true);
        m.tick([1.0, 1.0], 0.1);
        m.tick([1.0, 1.0], 0.1);
        m.set_immediate(false);
        m.begin();
        m.set(&AtmosphereSet::Value("fTimeRestore".to_string(), 3.0));
        m.set(&AtmosphereSet::Value("fLightIntensity".to_string(), 0.25));
        m.end(10.0);
        m.tick([1.0, 1.0], 0.1);
        m.change_region_setting(1, pandemic_hash_m2("night"));
        assert_eq!(m.to_restore, 3.0);
        // night's 2 s, then the restore's 3 s.
        m.tick([1.0, 1.0], 2.0);
        m.tick([1.0, 1.0], 0.1);
        assert_eq!((m.duration, m.to_restore, m.is_interpolating()), (3.0, NO_RESTORE, true));
        assert_eq!(m.live().light_intensity, 9.0);
        m.tick([1.0, 1.0], 3.0);
        m.tick([1.0, 1.0], 0.1);
        assert_eq!((m.live().light_intensity, m.is_interpolating()), (9.0, false));
    }

    /// With a time speed, a blend leaves the clock and the speed to the live look (`0x4EB2C0`).
    #[test]
    fn a_blend_keeps_a_running_clock() {
        let mut m = three();
        assert!(m.set(&AtmosphereSet::TimeSpeed(0.25)));
        assert!(m.set(&AtmosphereSet::Time(0.5)));
        assert!(m.set(&AtmosphereSet::LightAngle(12.0)));
        for _ in 0..4 {
            m.tick([1.0, 1.0], 1.0);
            let l = m.live();
            assert_eq!((l.time, l.time_speed, l.light_angle), (0.5, 0.25, 12.0));
        }
        assert_eq!(m.live().light_intensity, 4.0);
    }

    fn carpet_bomb(m: &mut AtmosphereRegions) {
        m.begin();
        let white = [128.0 / 255.0, 128.0 / 255.0, 128.0 / 255.0, 1.0];
        for key in ["uiAmbientColor", "uiAmbientCube0", "uiAmbientCube1", "uiAmbientCube2", "uiAmbientCube3", "uiAmbientCube4", "uiAmbientCube5", "uiRimColor"] {
            assert!(m.set(&AtmosphereSet::Color(key.to_string(), white)), "{key}");
        }
        for (key, v) in [
            ("fAtmosphereForce", 0.0),
            ("fAtmosphereLimit", 200.0),
            ("fBloomAdaptiveLuminancePercent", 0.098),
            ("fBloomAdaptiveLuminanceScale", 3.0),
            ("fBloomAmount", 0.1),
            ("fBloomBlurRadius", 0.1),
            ("fBloomContastLimit", 0.1),
            ("fBloomContastMultiplier", 0.185),
            ("fBloomMultiplier", 0.08),
            ("fBloomTargetLuminance", 0.1),
            ("fBloomThreshold", 0.1),
            ("fLightIntensity", 0.25),
            ("fTimeRestore", 0.6),
        ] {
            assert!(m.set(&AtmosphereSet::Value(key.to_string(), v)), "{key}");
        }
        m.end(0.0);
    }

    /// Outside a batch `SetLightIntensity` writes the live look and a colour writes nothing (README 1.5).
    #[test]
    fn outside_a_batch_typed_setters_write_the_live_look() {
        let mut m = AtmosphereRegions::empty();
        assert!(m.set(&AtmosphereSet::LightIntensity(3.5)));
        assert_eq!(m.live().light_intensity, 3.5);
        let ambient = m.live().ambient_color;
        assert!(!m.set(&AtmosphereSet::AmbientColor([0.1, 0.2, 0.3])));
        assert_eq!(m.live().ambient_color, ambient);
    }

    /// The load reset comes after the scripts' batch: with `set_data` the manager has no current
    /// setting until `world_loaded`, and the first change blends nothing from a look of its own.
    #[test]
    fn the_load_reset_runs_after_the_boot_batch() {
        let mut m = AtmosphereRegions::empty();
        m.set_data(AtmosphereRegionData { regions: Vec::new(), settings: Vec::new(), global: Some(record(GLOBAL_DEFAULT_KEY, "default", 1.15, 20.0)) }).unwrap();
        assert_eq!(m.current(), (0, 0));
        m.begin();
        m.set(&AtmosphereSet::Value("fLightIntensity".to_string(), 1.0));
        m.end(8.0);
        m.set_immediate(true);
        m.tick([0.0, 0.0], 0.1);
        assert_eq!(m.live().light_intensity, 1.0);
        m.world_loaded();
        assert_eq!(m.current(), (GLOBAL_DEFAULT_KEY, default()));
        m.tick([0.0, 0.0], 0.1);
        assert_eq!(m.live().light_intensity, 1.15, "the global default's record, snapped");
    }

    #[test]
    fn a_record_off_every_region_or_a_region_without_default_is_an_error() {
        let mut m = AtmosphereRegions::empty();
        let e = m.load(AtmosphereRegionData { regions: vec![square(1, 0.0, 0.0, 1.0)], settings: vec![record(2, "default", 1.0, 1.0)], global: None });
        assert!(e.unwrap_err().contains("no region"));
        let e = m.load(AtmosphereRegionData { regions: vec![square(1, 0.0, 0.0, 1.0)], settings: vec![record(1, "night", 1.0, 1.0)], global: None });
        assert!(e.unwrap_err().contains("no default"));
    }

    /// A record whose ramp runs entries 0..=255 from `(0,0,0,0)` to `(1,0,0,0)`: red rises, the rest stay 0.
    fn red_ramp(key: u32, name: &str, secs: f32) -> AtmosphereBase {
        use mercs2_formats::atmosphere_base::{GradientStops, GRADIENTS};
        let mut stops = [GradientStops { index1: 0, index2: 0, color1: 0, color2: 0 }; GRADIENTS];
        stops[0] = GradientStops { index1: 0, index2: 255, color1: 0, color2: 0x0000_00FF };
        AtmosphereBase { monochrome: GradientTable::build(&stops).unwrap(), ..record(key, name, 1.0, secs) }
    }

    /// `SetBoundaryEffect(v)` sets the grain scale to `v` and fades the look's ramp toward the identity
    /// ramp by `clamp(2v, 0, 1)` (`0x005B2B20`): `v = 0.25` is half way, `0.5` and over the identity
    /// ramp; a blend keeps the grain scale.
    #[test]
    fn the_boundary_effect_sets_the_grain_and_fades_the_ramp() {
        let mut m = AtmosphereRegions::empty();
        m.set_immediate(true);
        m.load(AtmosphereRegionData {
            regions: vec![square(1, 0.0, 0.0, 10.0)],
            settings: vec![red_ramp(1, "default", 2.0), red_ramp(1, "night", 2.0)],
            global: None,
        })
        .unwrap();
        m.tick([5.0, 5.0], 0.0);
        let entry = |m: &AtmosphereRegions, i: usize| -> [i32; 4] { std::array::from_fn(|j| i32::from(m.live().monochrome.0[4 * i + j])) };
        let near = |a: [i32; 4], b: [i32; 4]| a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 1);
        assert_eq!(m.live().grain_scale, 0.0);
        assert!(near(entry(&m, 200), [200, 0, 0, 0]), "the record's ramp: {:?}", entry(&m, 200));

        m.set_boundary_effect(0.25);
        assert_eq!(m.live().grain_scale, 0.25);
        assert!(near(entry(&m, 200), [200, 100, 100, 127]), "half way to (i, i, i, 255): {:?}", entry(&m, 200));
        m.set_boundary_effect(0.5);
        assert!(near(entry(&m, 200), [200, 200, 200, 255]), "the identity ramp: {:?}", entry(&m, 200));
        m.set_boundary_effect(3.0);
        assert!(near(entry(&m, 200), [200, 200, 200, 255]), "clamped: {:?}", entry(&m, 200));
        assert_eq!(m.live().grain_scale, 3.0);
        m.set_boundary_effect(0.0);
        assert!(near(entry(&m, 200), [200, 0, 0, 0]), "no effect: the record's ramp again: {:?}", entry(&m, 200));

        // A running blend: the grain scale stays, the ramp is the blend's until the next call.
        m.set_boundary_effect(0.25);
        m.set_immediate(false);
        assert_eq!(m.change_region_setting(1, pandemic_hash_m2("night")), SettingChange::Stored { applied_now: true });
        m.tick([5.0, 5.0], 1.0);
        m.tick([5.0, 5.0], 0.0);
        assert!(m.is_interpolating());
        assert_eq!(m.live().grain_scale, 0.25, "the blend does not write it");
        m.set_boundary_effect(0.5);
        assert!(near(entry(&m, 200), [200, 200, 200, 255]));
    }
}

/// The atmosphere object's static constructor `0x4EB100`, its destructor `0x4EB1D0` and the clock step `0x4EB250`
/// against the exe's own bytes (`tests/fn_vectors/<va>.vec`, from the spec beside each).
#[cfg(test)]
mod fn_vectors_w_atmos {
    use super::AtmosphereRegions;
    use mercs2_formats::fn_vectors::{End, MarkKind, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The bytes of the object that the port models, as the exe lays them out at `+0x10..+0x24`: the blend duration,
    /// elapsed time, the interpolating byte (`+0x18`), the immediate byte (`+0x1A`) and the current region key and
    /// setting (`+0x1C`, `+0x20`). `+0x19` has no port field: the constructor and destructor write 0 there and the tests
    /// assert that of the exe's bytes.
    fn modelled(m: &AtmosphereRegions) -> [(usize, Vec<u8>); 6] {
        [
            (0x10, m.duration.to_bits().to_le_bytes().to_vec()),
            (0x14, m.elapsed.to_bits().to_le_bytes().to_vec()),
            (0x18, vec![u8::from(m.interpolating)]),
            (0x1A, vec![u8::from(m.immediate)]),
            (0x1C, m.current.0.to_le_bytes().to_vec()),
            (0x20, m.current.1.to_le_bytes().to_vec()),
        ]
    }

    fn check_object(case: u32, obj: &[u8], at: usize) {
        let m = AtmosphereRegions::empty();
        for (off, want) in modelled(&m) {
            assert_eq!(&obj[at + off..at + off + want.len()], want.as_slice(), "case {case}: object +{off:#x}");
        }
        assert_eq!(obj[at + 0x19], 0, "case {case}: object +0x19");
    }

    fn all_zero(case: u32, what: &str, b: &[u8]) {
        assert!(b.iter().all(|&x| x == 0), "case {case}: {what} is not zeroed by the exe");
    }

    /// `0x4EB1D0`, the object's destructor body (called by the deleting destructor `0x4EB1B0` and at exit by `0xB00450`; it
    /// ends on the abstract base's vtable). It puts the fields back to the values the constructor `0x4EB100` gives, so the
    /// port's [`AtmosphereRegions::empty`] is compared with it (`ecx` the object, 0x30 bytes, random before): `+0x10` 1.0, `+0x14` 0.0,
    /// the bytes `+0x18..+0x1A` 0, `+0x1C` and `+0x20` 0, and the globals `0xED3A00` / `0xED3900` (0x100 bytes each),
    /// `0xED3B00` (8) and `0xED2AEC` (20) zeroed. Input 0 is the object. The port's [`AtmosphereRegions::empty`] holds the
    /// first six; the globals have no port counterpart (the effect handles `0x4EC8B0` keeps and two buffers nothing in the
    /// port reads) and are asserted zero of the exe only. The vtable word and `+4..+0xF` are not compared (no port field).
    #[test]
    fn fn_004eb1d0_atmosphere_object_destructor() {
        let v = load(include_str!("../tests/fn_vectors/004eb1d0.vec"), "0x004eb1d0");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (37, 0));
        for c in ok {
            check_object(c.index, &c.outputs[0], 0);
            assert_eq!(word(&c.outputs[0], 0), 0x00BB_13DC, "case {}: vtable", c.index);
            all_zero(c.index, "0xED3A00", &c.outputs[1]);
            all_zero(c.index, "0xED3900", &c.outputs[2]);
            all_zero(c.index, "0xED3B00", &c.outputs[3]);
            all_zero(c.index, "0xED2AEC", &c.outputs[4]);
        }
    }

    /// `0x4EB100`, the static constructor of the object at `0x14B7E7C`: the same field values as `0x4EB1D0` on the global (vtable
    /// `0xBB13FC`), the flags byte `+4` masked with `0xFC`, and the same globals zeroed; returns the object's address.
    /// Output 0 is `eax`, 1 the object's 0x24 bytes, 2..5 the four globals. The flags byte is checked against the input
    /// byte (input 0 holds the object before).
    #[test]
    fn fn_004eb100_atmosphere_object_static_init() {
        let v = load(include_str!("../tests/fn_vectors/004eb100.vec"), "0x004eb100");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (37, 0));
        for c in ok {
            assert_eq!(c.output_u32(0), 0x014B_7E7C, "case {}: eax", c.index);
            check_object(c.index, &c.outputs[1], 0x14B_7E7C - 0x14B_7E7C);
            assert_eq!(word(&c.outputs[1], 0), 0x00BB_13FC, "case {}: vtable", c.index);
            assert_eq!(c.outputs[1][4], c.inputs[0][4] & 0xFC, "case {}: flags byte", c.index);
            all_zero(c.index, "0xED3A00", &c.outputs[2]);
            all_zero(c.index, "0xED3900", &c.outputs[3]);
            all_zero(c.index, "0xED3B00", &c.outputs[4]);
            all_zero(c.index, "0xED2AEC", &c.outputs[5]);
        }
    }

    /// An invalid operation gives `0xFFC00000` on x86 and `0x7FC00000` on this arm64 host for the same Rust: exactly that
    /// pair compares equal, nothing else.
    fn same_float(rust: f32, exe_bits: u32) -> bool {
        rust.to_bits() == exe_bits || (exe_bits == 0xFFC0_0000 && rust.to_bits() == 0x7FC0_0000)
    }

    /// `0x4EB250`, the clock half: the live time `P+0` moves by `P+4 · dt` while the speed is above 0, below 0 becomes 1.0,
    /// above 1.0 becomes 0.0 ([`AtmosphereRegions::advance_time`]). Input 0 is `dt`, 3 the live params block `L` (time at
    /// `+0x10`, speed at `+0x14`), 2 the manager whose `+0x104` word is `L` (0: the exe does nothing); output 0 is `L` after.
    /// Every other byte of `L` is the same after as before, and the speed is unchanged. The rows the file marks as two NaN
    /// operands of different payloads (SSE keeps the first, the emulator the larger significand) are counted and not compared.
    #[test]
    fn fn_004eb250_atmosphere_clock_step() {
        let v = load(include_str!("../tests/fn_vectors/004eb250.vec"), "0x004eb250");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (184, 0));
        let (mut compared, mut nulls, mut moved, mut wrapped_low, mut wrapped_high, mut held) = (0, 0, 0, 0, 0, 0);
        for c in ok {
            if v.marks(c.index).iter().any(|m| m.kind == MarkKind::SseTwoNans) {
                continue;
            }
            let (dt, mgr, before, after) = (c.input_f32(0), &c.inputs[2], &c.inputs[3], &c.outputs[0]);
            let mut m = AtmosphereRegions::empty();
            m.live.time = f32::from_bits(word(before, 0x10));
            m.live.time_speed = f32::from_bits(word(before, 0x14));
            if word(mgr, 0x104) != 0 {
                m.advance_time(dt);
            } else {
                nulls += 1;
            }
            assert!(same_float(m.live.time, word(after, 0x10)), "case {}: time rust {:#010x} exe {:#010x}", c.index, m.live.time.to_bits(), word(after, 0x10));
            assert_eq!(word(after, 0x14), word(before, 0x14), "case {}: speed", c.index);
            for w in (0..16).filter(|&w| w != 4) {
                assert_eq!(word(after, 4 * w), word(before, 4 * w), "case {}: word {w} of L changed", c.index);
            }
            compared += 1;
            let (t0, speed, t1) = (f32::from_bits(word(before, 0x10)), f32::from_bits(word(before, 0x14)), f32::from_bits(word(after, 0x10)));
            if word(mgr, 0x104) != 0 {
                if t1 == 1.0 && speed > 0.0 && t0 != 1.0 {
                    wrapped_low += 1;
                } else if t1 == 0.0 && speed > 0.0 && t0 != 0.0 {
                    wrapped_high += 1;
                } else if t1.to_bits() != t0.to_bits() {
                    moved += 1;
                } else {
                    held += 1;
                }
            }
        }
        assert!(compared > 100 && nulls > 0 && moved > 0 && wrapped_low > 0 && wrapped_high > 0 && held > 0,
            "compared {compared} null {nulls} moved {moved} low {wrapped_low} high {wrapped_high} held {held}");
    }
}

/// The restore of a batch's look (`0x4EC400`, `0x4EC3C0`, `0x4EC370`, `0x4EC0A0`) and the words of the live look the
/// blend `0x4EB2C0` keeps, against the exe's own bytes (`tests/fn_vectors/<va>.vec`, from the spec beside each).
#[cfg(test)]
mod fn_vectors_w_restore {
    use super::{lerp, AtmosphereRegions, GLOBAL_DEFAULT_KEY, NO_RESTORE};
    use mercs2_formats::atmosphere::Atmosphere;
    use mercs2_formats::fn_vectors::{Case, End, MarkKind, Vectors};
    use mercs2_formats::hash::pandemic_hash_m2;

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The vectors file of `function`, every row of which returned.
    fn load(text: &str, function: &str, rows: usize) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.iter().filter(|c| c.end == End::Returned).count(), rows);
        assert_eq!(v.cases.len(), rows);
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// Rows whose SSE operation had two NaN operands of different payloads: the emulator keeps the other one.
    fn two_nans(v: &Vectors, c: &Case) -> bool {
        v.marks(c.index).iter().any(|m| m.kind == MarkKind::SseTwoNans)
    }

    /// An invalid operation gives `0xFFC00000` on x86 and `0x7FC00000` on this arm64 host for the same Rust: exactly that
    /// pair compares equal, nothing else.
    fn same_float(rust: f32, exe_bits: u32) -> bool {
        rust.to_bits() == exe_bits || (exe_bits == 0xFFC0_0000 && rust.to_bits() == 0x7FC0_0000)
    }

    /// The `calls` capture: per call the stub's index, the return address and `words` argument words, `words` by stub.
    fn calls(out: &[u8], words: &[usize]) -> Vec<(u32, u32, Vec<u32>)> {
        let n = word(out, 0);
        assert!(n <= 8, "{n} calls");
        let mut at = 4;
        let list = (0..n)
            .map(|_| {
                let (stub, ret) = (word(out, at), word(out, at + 4));
                let args = (0..words[stub as usize]).map(|i| word(out, at + 8 + 4 * i)).collect::<Vec<_>>();
                at += 8 + 4 * args.len();
                (stub, ret, args)
            })
            .collect();
        assert_eq!(at, out.len());
        list
    }

    /// A manager in the state `mgr` holds from `+0x10`: duration, elapsed, the interpolating and immediate bytes.
    fn manager(mgr: &[u8]) -> AtmosphereRegions {
        let mut m = AtmosphereRegions::empty();
        m.duration = float(mgr, 0);
        m.elapsed = float(mgr, 4);
        m.interpolating = mgr[8] != 0;
        m.immediate = mgr[0xA] != 0;
        m
    }

    fn look(light_intensity: f32) -> Atmosphere {
        Atmosphere { light_intensity, ..Atmosphere::default() }
    }

    /// `0x4EC400` with the real `0x4EC3C0` under it ([`AtmosphereRegions::tick`] of a manager with no regions). The blend
    /// `0x4EB2C0` and the change `0x4EBF90` are recording stubs. The port's blend goes from intensity 0 to 1, so the live
    /// intensity is the `t` the exe passes; the current setting has no record, so the port's change does nothing, as the
    /// stub. Compared: duration, elapsed, the interpolating byte, the current pair, both buffers' `+0xB80` and the calls.
    #[test]
    fn fn_004ec400_atmosphere_blend_step_and_restore() {
        let v = load(include_str!("../tests/fn_vectors/004ec400.vec"), "0x004ec400", 267);
        let untouched = f32::from_bits(0x7FAB_CDEF);
        let (mut compared, mut restores, mut completions, mut blends, mut snaps) = (0, 0, 0, 0, 0);
        for c in &v.cases {
            if two_nans(&v, c) {
                continue;
            }
            let (dt, mgr) = (c.input_f32(0), &c.inputs[1]);
            let mut m = manager(mgr);
            m.current = (word(mgr, 0xC), word(mgr, 0x10));
            m.to_restore = float(&c.inputs[2], 0);
            m.from_restore = float(&c.inputs[3], 0);
            m.from = Some(look(0.0));
            m.to = look(1.0);
            m.live = look(untouched);
            m.tick([0.0, 0.0], dt);

            let out = &c.outputs[1];
            assert!(same_float(m.duration, word(out, 0)), "case {}: duration {:#010x} exe {:#010x}", c.index, m.duration.to_bits(), word(out, 0));
            assert!(same_float(m.elapsed, word(out, 4)), "case {}: elapsed {:#010x} exe {:#010x}", c.index, m.elapsed.to_bits(), word(out, 4));
            // The byte is tested against 0 and only ever written 0.
            assert_eq!(m.interpolating, out[8] != 0, "case {}: interpolating", c.index);
            assert!(out[8] == 0 || out[8] == mgr[8], "case {}: interpolating byte", c.index);
            assert_eq!(&out[9..12], &mgr[9..12], "case {}: +0x19..", c.index);
            assert_eq!((m.current.0, m.current.1), (word(out, 0xC), word(out, 0x10)), "case {}: current", c.index);
            assert_eq!(word(out, 0x14), word(mgr, 0x14), "case {}: after the pair", c.index);
            assert_eq!(m.to_restore.to_bits(), word(&c.outputs[2], 0), "case {}: target +0xB80", c.index);
            assert_eq!(m.from_restore.to_bits(), word(&c.outputs[3], 0), "case {}: start +0xB80", c.index);

            let restored = m.to_restore.to_bits() != word(&c.inputs[2], 0);
            let completed = mgr[8] != 0 && !m.interpolating;
            let blended = m.live.light_intensity.to_bits() != untouched.to_bits();
            let got = calls(&c.outputs[0], &[1, 2]);
            let mut want: Vec<(u32, u32, usize)> = Vec::new();
            if blended {
                want.push((0, if completed { 0x004E_C457 } else { 0x004E_C4DC }, 1));
                let t = if completed { 1.0 } else { m.live.light_intensity };
                assert!(t == f32::from_bits(got[0].2[0]) || same_float(t, got[0].2[0]), "case {}: t {:#010x} exe {:#010x}", c.index, t.to_bits(), got[0].2[0]);
            }
            if restored {
                want.push((1, 0x004E_C3DB, 2));
                assert_eq!(got.last().expect("a change").2, [m.current.0, m.current.1], "case {}: change's pair", c.index);
            }
            assert_eq!(got.iter().map(|(s, r, a)| (*s, *r, a.len())).collect::<Vec<_>>(), want, "case {}: calls", c.index);
            compared += 1;
            restores += u32::from(restored);
            completions += u32::from(completed);
            blends += u32::from(blended && !completed);
            snaps += u32::from(blended && !completed && m.immediate);
        }
        assert!(compared > 200 && restores > 0 && completions > restores && blends > 0 && snaps > 0,
            "compared {compared} restores {restores} completions {completions} blends {blends} snaps {snaps}");
    }

    /// `0x4EC3C0` ([`AtmosphereRegions::restore`]) with the change `0x4EBF90` a recording stub: it is called with the
    /// current pair, then the duration is `secs` when that is 0 or above. The port runs twice: on the vector's pair, which
    /// has no record (no change, as the stub), and on the global default, where its change runs and the override follows.
    #[test]
    fn fn_004ec3c0_atmosphere_restore() {
        let v = load(include_str!("../tests/fn_vectors/004ec3c0.vec"), "0x004ec3c0", 131);
        let (mut overrides, mut kept) = (0, 0);
        for c in &v.cases {
            let (mgr, secs) = (&c.inputs[0], c.input_f32(2));
            let mut m = AtmosphereRegions::empty();
            m.duration = float(mgr, 0x10);
            m.elapsed = float(mgr, 0x14);
            m.current = (word(mgr, 0x1C), word(mgr, 0x20));
            m.restore(secs);
            let out = &c.outputs[1];
            assert_eq!(m.duration.to_bits(), word(out, 0x10), "case {}: duration", c.index);
            assert_eq!(&out[..0x10], &mgr[..0x10], "case {}: +0..+0x10", c.index);
            assert_eq!(&out[0x14..], &mgr[0x14..], "case {}: +0x14..", c.index);
            assert_eq!(calls(&c.outputs[0], &[2]), [(0, 0x004E_C3DB, vec![m.current.0, m.current.1])], "case {}: change", c.index);
            assert_eq!(word(&c.outputs[2], 0), 1, "case {}: [0xDCD430]", c.index);

            let mut g = AtmosphereRegions::empty();
            g.current = (GLOBAL_DEFAULT_KEY, pandemic_hash_m2("default"));
            g.restore(secs);
            let changed = g.interpolating && g.elapsed == 0.0;
            let want = if secs >= 0.0 { secs } else { super::GLOBAL_DEFAULT_INTERPOLATE_TIME };
            assert!(changed && g.duration.to_bits() == want.to_bits(), "case {}: change then override", c.index);
            if secs >= 0.0 {
                overrides += 1;
            } else {
                kept += 1;
            }
        }
        assert!(overrides > 0 && kept > 0);
    }

    /// `0x4EC370`, `End`'s stage ([`AtmosphereRegions::end`]): the target takes the staging buffer's restore time, the
    /// blend its seconds. The rows where the exe refuses (a blend runs and the target's `+0xB84` is above the staging
    /// buffer's) have no port side: the game never gives that word another value than 0.
    #[test]
    fn fn_004ec370_atmosphere_end_stage() {
        let v = load(include_str!("../tests/fn_vectors/004ec370.vec"), "0x004ec370", 155);
        let (mut taken, mut refused) = (0, 0);
        for c in &v.cases {
            let mgr = &c.inputs[0];
            let (t, stg_b80, stg_b84) = (c.input_f32(2), float(&c.inputs[3], 0), word(&c.inputs[4], 0));
            let (to_b80, to_b84) = (float(&c.inputs[5], 0), word(&c.inputs[6], 0));
            let out = &c.outputs[1];
            if mgr[0x18] != 0 && (to_b84 as i32) > (stg_b84 as i32) {
                assert_eq!(out, mgr, "case {}: refused", c.index);
                assert_eq!((word(&c.outputs[2], 0), word(&c.outputs[3], 0)), (to_b80.to_bits(), to_b84), "case {}: refused", c.index);
                assert!(calls(&c.outputs[0], &[0]).is_empty(), "case {}: refused", c.index);
                refused += 1;
                continue;
            }
            let mut m = AtmosphereRegions::empty();
            m.duration = float(mgr, 0x10);
            m.elapsed = float(mgr, 0x14);
            m.interpolating = mgr[0x18] != 0;
            m.to_restore = to_b80;
            m.staging = Some(Atmosphere { time_restore: stg_b80, ..Atmosphere::default() });
            m.end(t);
            assert_eq!(m.duration.to_bits(), word(out, 0x10), "case {}: duration", c.index);
            assert_eq!(m.elapsed.to_bits(), word(out, 0x14), "case {}: elapsed", c.index);
            assert_eq!(u8::from(m.interpolating), out[0x18], "case {}: interpolating", c.index);
            assert_eq!(out[0x19], 1, "case {}: +0x19", c.index);
            assert_eq!(&out[..0x10], &mgr[..0x10], "case {}: +0..+0x10", c.index);
            assert_eq!(&out[0x1A..], &mgr[0x1A..], "case {}: +0x1A..", c.index);
            assert_eq!(m.to_restore.to_bits(), word(&c.outputs[2], 0), "case {}: target +0xB80", c.index);
            assert_eq!(word(&c.outputs[3], 0), stg_b84, "case {}: target +0xB84", c.index);
            assert_eq!(calls(&c.outputs[0], &[0]).iter().map(|call| call.0).collect::<Vec<_>>(), [0], "case {}: 0x4EC8B0", c.index);
            taken += 1;
        }
        assert!(taken > 0 && refused > 0, "taken {taken} refused {refused}");
    }

    /// `0x4EC0A0`'s restore word, as `Begin` passes it the staging buffer ([`AtmosphereRegions::begin`]).
    #[test]
    fn fn_004ec0a0_atmosphere_begin_restore_word() {
        let v = load(include_str!("../tests/fn_vectors/004ec0a0.vec"), "0x004ec0a0", 140);
        let (mut from, mut to, mut none) = (0, 0, 0);
        for c in &v.cases {
            let mgr = &c.inputs[0];
            let mut m = AtmosphereRegions::empty();
            m.duration = float(mgr, 0x10);
            m.elapsed = float(mgr, 0x14);
            m.interpolating = mgr[0x18] != 0;
            m.from_restore = float(&c.inputs[3], 0);
            m.to_restore = float(&c.inputs[4], 0);
            m.begin();
            let got = m.staging.as_ref().expect("a batch").time_restore;
            assert_eq!(got.to_bits(), word(&c.outputs[0], 0), "case {}: +0xB80", c.index);
            assert_eq!(word(&c.outputs[0], 4), 0, "case {}: +0xB84", c.index);
            if got == NO_RESTORE {
                none += 1;
            } else if got.to_bits() == m.to_restore.to_bits() {
                to += 1;
            } else {
                from += 1;
            }
        }
        assert!(from > 0 && to > 0 && none > 0, "from {from} to {to} none {none}");
    }

    /// `0x4EB2C0`, the words of the live look it keeps ([`AtmosphereRegions::show`]): the time speed, `L+0x18`, the time
    /// while the speed is not 0, and the bloom threshold and multiplier, which it does not read (the look words hold the
    /// marker `0x4E7A11D5`; nothing the function writes does). Only these words are compared.
    #[test]
    fn fn_004eb2c0_atmosphere_blend_keeps() {
        let v = load(include_str!("../tests/fn_vectors/004eb2c0.vec"), "0x004eb2c0", 49);
        const MARK: [u8; 4] = [0xD5, 0x11, 0x7A, 0x4E];
        let (mut written, mut kept) = (0, 0);
        for c in &v.cases {
            let (l, t) = (&c.inputs[0], c.input_f32(2));
            let mut m = AtmosphereRegions::empty();
            m.live.time = float(l, 0x10);
            m.live.time_speed = float(l, 0x14);
            m.live.light_angle = float(l, 0x28);
            let bloom = (m.live.bloom.threshold, m.live.bloom.multiplier);
            let from = Atmosphere { time: float(&c.inputs[3], 0), ..Atmosphere::default() };
            let mut to = Atmosphere { time: float(&c.inputs[4], 0), time_speed: 7.0, light_angle: 33.0, ..Atmosphere::default() };
            (to.bloom.threshold, to.bloom.multiplier) = (99.0, 98.0);
            m.show(lerp(&from, &to, t));

            let out = &c.outputs[0];
            // The capture starts `0x10` bytes before `P`; nothing writes there.
            assert_eq!(&out[..0x10], &l[..0x10], "case {}: the bytes before P", c.index);
            assert!(same_float(m.live.time, word(out, 0x10)), "case {}: time {:#010x} exe {:#010x}", c.index, m.live.time.to_bits(), word(out, 0x10));
            assert_eq!(m.live.time_speed.to_bits(), word(out, 0x14), "case {}: speed", c.index);
            assert_eq!(m.live.light_angle.to_bits(), word(out, 0x28), "case {}: L+0x18", c.index);
            assert_eq!((m.live.bloom.threshold, m.live.bloom.multiplier), bloom, "case {}: bloom", c.index);
            for capture in &c.outputs {
                assert!(capture.windows(4).all(|w| w != MARK), "case {}: a bloom threshold or multiplier word was read", c.index);
            }
            if float(l, 0x14) == 0.0 {
                written += 1;
            } else {
                kept += 1;
            }
        }
        assert!(written > 0 && kept > 0);
    }
}
