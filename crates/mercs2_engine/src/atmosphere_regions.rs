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
//! * The restore time the target buffer carries (`+0xB80`) is NOT DETERMINED and not modelled.

use std::collections::HashMap;

use mercs2_formats::atmosphere::{Atmosphere, BloomParams, ScatterParams};
use mercs2_formats::atmosphere_base::AtmosphereBase;
use mercs2_formats::hash::pandemic_hash_m2;

/// The regions retail's manager holds.
pub const MAX_REGIONS: usize = 64;
/// The entity of the global default setting (PC decomp constant `-0x6FFFFF31`).
pub const GLOBAL_DEFAULT_KEY: u32 = 0x9000_00CF;
/// The global default's `InterpolateTime` as its record ships it, for a manager with no data.
pub const GLOBAL_DEFAULT_INTERPOLATE_TIME: f32 = 20.0;
/// A duration at or below this blends at `t = 0` (x360 `DAT_820F8BB8`).
const DURATION_EPSILON: f32 = 1e-5;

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

/// The manager: the regions, their settings, the current one and the blend.
#[derive(Clone, Debug)]
pub struct AtmosphereRegions {
    regions: Vec<Region>,
    records: HashMap<(u32, u32), AtmosphereBase>,
    /// The setting outside every region; `None` without the game's data, when
    /// [`Atmosphere::default`] is it.
    global: Option<AtmosphereBase>,
    immediate: bool,
    current: (u32, u32),
    /// The blend's start; `None` until the first change fills it.
    from: Option<Atmosphere>,
    to: Atmosphere,
    duration: f32,
    elapsed: f32,
    interpolating: bool,
    live: Atmosphere,
}

impl AtmosphereRegions {
    /// A manager with no regions, showing the global default.
    pub fn empty() -> AtmosphereRegions {
        let mut m = AtmosphereRegions {
            regions: Vec::new(),
            records: HashMap::new(),
            global: None,
            immediate: false,
            current: (0, 0),
            from: None,
            to: Atmosphere::default(),
            duration: 0.0,
            elapsed: 0.0,
            interpolating: false,
            live: Atmosphere::default(),
        };
        m.change(GLOBAL_DEFAULT_KEY, pandemic_hash_m2("default"));
        m
    }

    /// Load `data` as retail's load reset does (x360 `FUN_8220E950`): change to the global default,
    /// then rebuild the region list, every region at `default` and outside. The immediate mode is kept.
    /// More than [`MAX_REGIONS`] regions, a region of no points, a record whose key is no region, or a
    /// region with no `default` record is an error.
    pub fn load(&mut self, data: AtmosphereRegionData) -> Result<(), String> {
        let default = pandemic_hash_m2("default");
        if data.regions.len() > MAX_REGIONS {
            return Err(format!("{} atmosphere regions; retail's manager holds {MAX_REGIONS}", data.regions.len()));
        }
        let mut records = HashMap::new();
        for s in data.settings {
            if !data.regions.iter().any(|r| r.key == s.entity_key) {
                return Err(format!("AtmosphereBase of entity 0x{:08X}, which is no region", s.entity_key));
            }
            records.insert((s.entity_key, s.name), s);
        }
        let mut regions = Vec::with_capacity(data.regions.len());
        for r in data.regions {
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
        self.global = data.global;
        self.change(GLOBAL_DEFAULT_KEY, default);
        self.regions = regions;
        self.records = records;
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

    /// One frame: the region selection at `point` (world XZ), then the blend, then `dt` of blend time.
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
            if self.elapsed < self.duration {
                if self.duration > 0.0 {
                    let t = if self.immediate { 1.0 } else { self.blend_t() };
                    self.live = lerp(self.from.as_ref().expect("a change fills the blend start"), &self.to, t);
                }
            } else {
                self.interpolating = false;
                self.from = Some(self.to.clone());
                self.live = self.to.clone();
                println!("[atmo] blend into 0x{:08X}/0x{:08X} complete", self.current.0, self.current.1);
            }
            self.elapsed += dt;
        }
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
            Some(f) if self.interpolating => lerp(&f, &self.to, self.blend_t()),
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

/// `a + (b − a)·t` for every float of the look.
fn lerp(a: &Atmosphere, b: &Atmosphere, t: f32) -> Atmosphere {
    let l = |x: f32, y: f32| x + (y - x) * t;
    let l3 = |x: [f32; 3], y: [f32; 3]| [l(x[0], y[0]), l(x[1], y[1]), l(x[2], y[2])];
    let l4 = |x: [f32; 4], y: [f32; 4]| [l(x[0], y[0]), l(x[1], y[1]), l(x[2], y[2]), l(x[3], y[3])];
    let mut ambient_cube = [[0.0; 3]; 6];
    for (i, c) in ambient_cube.iter_mut().enumerate() {
        *c = l3(a.ambient_cube[i], b.ambient_cube[i]);
    }
    let (s, u) = (&a.scatter, &b.scatter);
    let (p, q) = (&a.bloom, &b.bloom);
    Atmosphere {
        time: l(a.time, b.time),
        time_speed: l(a.time_speed, b.time_speed),
        time_restore: l(a.time_restore, b.time_restore),
        light_intensity: l(a.light_intensity, b.light_intensity),
        ambient_color: l3(a.ambient_color, b.ambient_color),
        ambient_cube,
        atmosphere_force: l(a.atmosphere_force, b.atmosphere_force),
        atmosphere_limit: l(a.atmosphere_limit, b.atmosphere_limit),
        gradient0_color2: l4(a.gradient0_color2, b.gradient0_color2),
        gradient1_color1: l4(a.gradient1_color1, b.gradient1_color1),
        rim_color: l4(a.rim_color, b.rim_color),
        scatter: ScatterParams {
            beta_ray: l(s.beta_ray, u.beta_ray),
            beta_mie: l(s.beta_mie, u.beta_mie),
            henyey_greenstein: l(s.henyey_greenstein, u.henyey_greenstein),
            inscattering: l(s.inscattering, u.inscattering),
            extinction: l(s.extinction, u.extinction),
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
        },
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
            "WindForce",
        ];
        let words = ["AmbientColor", "AmbientCube0", "AmbientCube1", "AmbientCube2", "AmbientCube3", "AmbientCube4", "AmbientCube5", "RimColor", "Gradient0_Color2", "Gradient1_Color1"];
        let mut out: Vec<(u32, FieldValue)> = floats.iter().map(|n| (pandemic_hash_m2(n), FieldValue::F32(v))).collect();
        out.extend(words.iter().map(|n| (pandemic_hash_m2(n), FieldValue::U32(0xFFFF_FFFF))));
        out.push((pandemic_hash_m2("Name"), FieldValue::U32(pandemic_hash_m2(name))));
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

    #[test]
    fn a_record_off_every_region_or_a_region_without_default_is_an_error() {
        let mut m = AtmosphereRegions::empty();
        let e = m.load(AtmosphereRegionData { regions: vec![square(1, 0.0, 0.0, 1.0)], settings: vec![record(2, "default", 1.0, 1.0)], global: None });
        assert!(e.unwrap_err().contains("no region"));
        let e = m.load(AtmosphereRegionData { regions: vec![square(1, 0.0, 0.0, 1.0)], settings: vec![record(1, "night", 1.0, 1.0)], global: None });
        assert!(e.unwrap_err().contains("no default"));
    }
}
