//! The `AtmosphereBase` component: the named atmosphere settings of the `rgn_atmo_*` region entities,
//! read by field name through the component's `schm`.
//!
//! The records ship in `vz.wad` block 29 (`layers_static`), in the placed layer
//! `vz_atmosphere_regions`: 56 records of 740 bytes (185 fields), keyed by entity, several to an
//! entity, each named by the `pandemic_hash_m2` of its `Name` (`default`, `night`, `warzone`, …). The
//! `worldentity` carries 22 more ([`worldentity_atmosphere_bases`]): the settings of two templates
//! (7 and 14) and the `default` of the entity `0x900000CF`, the setting outside every region. A
//! region entity's polygon is its `LineRegion` component ([`crate::lineregion`]). The runtime that
//! selects and blends them is `mercs2_engine::atmosphere_regions`.
//!
//! A colour field is a u32 whose byte 0 is red (`r | g<<8 | b<<16 | a<<24`), read as each byte times
//! f32 1/255, times its `…Multiplier` field ([`colour`]). The multiplier on all four channels is PROVEN for `RimColor` (its
//! alpha reaches the live parameters as 1.12) and INFERRED for the others.
//!
//! [`AtmosphereBase::apply_to`] writes the fields that have a home in
//! [`crate::atmosphere::Atmosphere`]. The other carried fields (`SunEmissiveColor`, wind) have none
//! there.

use crate::atmosphere::{Atmosphere, BloomParams, GradientTable};
use crate::hash::pandemic_hash_m2;
use crate::schema::FieldValue;

/// The `AtmosphereBase` component class.
pub const CLASS: &str = "AtmosphereBase";

/// One `AtmosphereBase` record.
#[derive(Clone, Debug, PartialEq)]
pub struct AtmosphereBase {
    /// The entity the record is on: its region.
    pub entity_key: u32,
    /// `Name`: the setting's name hash.
    pub name: u32,
    /// `InterpolateTime`: seconds of the blend that ends at this setting.
    pub interpolate_time: f32,
    /// `LightMultiplier_X/Y/Z/W`.
    pub light_multiplier: [f32; 4],
    /// `LightIntensity`.
    pub light_intensity: f32,
    /// `LightTime`: the time of day, 0..1.
    pub light_time: f32,
    /// `SunEmissiveColor_X/Y/Z/W`.
    pub sun_emissive_color: [f32; 4],
    /// `AmbientColor` × `AmbientColorMultiplier`, rgba.
    pub ambient_color: [f32; 4],
    /// `AmbientCube0..5` × `AmbientCube0..5Multiplier`, rgba.
    pub ambient_cube: [[f32; 4]; 6],
    /// `RimColor` × `RimColorMultiplier`, rgba.
    pub rim_color: [f32; 4],
    /// `Gradient0_Color2`, rgba.
    pub gradient0_color2: [f32; 4],
    /// `Gradient1_Color1`, rgba.
    pub gradient1_color1: [f32; 4],
    /// `ScatterHGg`: the Henyey-Greenstein `g`.
    pub scatter_hg_g: f32,
    /// `ScatterTurbinity`.
    pub scatter_turbinity: f32,
    /// `ScatterInscatteringMultiplier`.
    pub scatter_inscattering: f32,
    /// `ScatterExtinctionMultiplier`.
    pub scatter_extinction: f32,
    /// `ScatterBetaRayMultiplier`.
    pub scatter_beta_ray: f32,
    /// `ScatterBetaMieMultiplier`.
    pub scatter_beta_mie: f32,
    /// `AtmosphereLimit`.
    pub atmosphere_limit: f32,
    /// `AtmosphereForce`.
    pub atmosphere_force: f32,
    /// `HazeLimit`.
    pub haze_limit: f32,
    /// `HazeForce`.
    pub haze_force: f32,
    /// `BloomAmount`, `BloomMultiplier`, `BloomThreshold`, `BloomBlurRadius`, `BloomTargetLuminance`,
    /// `BloomContastMultiplier`, `BloomContastLimit`, `BloomAdaptiveLuminanceScale`,
    /// `BloomAdaptiveLuminancePercent`, `BloomAdaptiveLuminanceMin`, `...Max`, `...MinKeyScale`,
    /// `...MaxKeyScale`.
    pub bloom: BloomParams,
    /// `WindDirection_X/Y`, as authored (retail normalises the blended pair).
    pub wind_direction: [f32; 2],
    /// `WindForce`.
    pub wind_force: f32,
    /// `Gradient0..4_Index1/Index2/Color1/Color2` built into the record's ramp table
    /// ([`GradientTable::build`]).
    pub monochrome: GradientTable,
}

/// One `Gradient<N>` of a record: the entries `index1..=index2` ramp from `color1` to `color2`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GradientStops {
    pub index1: i32,
    pub index2: i32,
    pub color1: u32,
    pub color2: u32,
}

/// The five gradients, `Gradient0` first.
pub const GRADIENTS: usize = 5;

impl GradientTable {
    /// `FUN_004ED1B0`: the five gradients, in order, each through `FUN_004A4660`. A gradient whose
    /// `index1 >= index2` (signed) writes nothing; one of `index1..=index2` writes entries `index1`
    /// through `index2` inclusive, each byte `trunc(channel · 255)`, the channel starting at the
    /// unpacked `color1` and gaining `(color2 − color1) · (1 / (index2 − index1))` per entry, all float32.
    /// Later gradients overwrite shared entries. An entry past 255 or below 0 is an error: the exe
    /// would write outside the 1024 bytes.
    pub fn build(stops: &[GradientStops; GRADIENTS]) -> Result<GradientTable, String> {
        let mut table = GradientTable::default();
        for (n, s) in stops.iter().enumerate() {
            table
                .fill(s.index1, s.index2, unpack(s.color1), unpack(s.color2))
                .map_err(|e| format!("Gradient{n}: {e}"))?;
        }
        Ok(table)
    }

    /// `FUN_004A4660`: the ramp of one gradient written into this table, the loop `build` runs per
    /// gradient and `Graphics.Monochrome.SetGradient` (`0x005B2450`) runs on its arguments as given.
    /// `index1 >= index2` (signed) writes nothing; otherwise entries `index1..=index2` get each byte
    /// `trunc(channel · 255)`, the channel starting at `color1` and gaining `(color2 − color1) ·
    /// (1 / (index2 − index1))` per entry, all float32. An entry past 255 or below 0 is an error: the
    /// exe would write outside the 1024 bytes.
    pub fn fill(&mut self, index1: i32, index2: i32, color1: [f32; 4], color2: [f32; 4]) -> Result<(), String> {
        if index1 >= index2 {
            return Ok(());
        }
        if index1 < 0 || index2 > 255 {
            return Err(format!("entries {index1}..={index2} lie outside the 256-entry table"));
        }
        let inv = 1.0f32 / (index2 - index1) as f32;
        let step: [f32; 4] = std::array::from_fn(|j| (color2[j] - color1[j]) * inv);
        let mut cur = color1;
        for i in index1..=index2 {
            for j in 0..4 {
                self.0[4 * i as usize + j] = ((cur[j] * 255.0) as i32 & 0xFF) as u8;
                cur[j] += step[j];
            }
        }
        Ok(())
    }
}

impl AtmosphereBase {
    /// Read a record from its key and its `(field-name-hash, value)` pairs. An error naming the field
    /// when one is missing or of another type.
    pub fn from_fields(entity_key: u32, fields: &[(u32, FieldValue)]) -> Result<AtmosphereBase, String> {
        let get = |name: &str| {
            let h = pandemic_hash_m2(name);
            fields
                .iter()
                .find(|(k, _)| *k == h)
                .map(|(_, v)| *v)
                .ok_or_else(|| format!("{CLASS}: no {name} field"))
        };
        let f = |name: &str| match get(name)? {
            FieldValue::F32(v) => Ok(v),
            other => Err(format!("{CLASS}: {name} is {other:?}, not an f32")),
        };
        let word = |name: &str| match get(name)? {
            FieldValue::U32(v) => Ok(v),
            other => Err(format!("{CLASS}: {name} is {other:?}, not a 32-bit word")),
        };
        let rgba = |name: &str| -> Result<[f32; 4], String> { Ok(unpack(word(name)?)) };
        let colour = |name: &str| -> Result<[f32; 4], String> { Ok(colour(word(name)?, f(&format!("{name}Multiplier"))?)) };
        let xyzw = |name: &str| -> Result<[f32; 4], String> {
            Ok([f(&format!("{name}_X"))?, f(&format!("{name}_Y"))?, f(&format!("{name}_Z"))?, f(&format!("{name}_W"))?])
        };
        let mut ambient_cube = [[0.0; 4]; 6];
        for (i, c) in ambient_cube.iter_mut().enumerate() {
            *c = colour(&format!("AmbientCube{i}"))?;
        }
        let mut stops = [GradientStops { index1: 0, index2: 0, color1: 0, color2: 0 }; GRADIENTS];
        for (n, s) in stops.iter_mut().enumerate() {
            *s = GradientStops {
                index1: word(&format!("Gradient{n}_Index1"))? as i32,
                index2: word(&format!("Gradient{n}_Index2"))? as i32,
                color1: word(&format!("Gradient{n}_Color1"))?,
                color2: word(&format!("Gradient{n}_Color2"))?,
            };
        }
        let monochrome = GradientTable::build(&stops).map_err(|e| format!("{CLASS}: {e}"))?;
        Ok(AtmosphereBase {
            entity_key,
            name: word("Name")?,
            interpolate_time: f("InterpolateTime")?,
            light_multiplier: xyzw("LightMultiplier")?,
            light_intensity: f("LightIntensity")?,
            light_time: f("LightTime")?,
            sun_emissive_color: xyzw("SunEmissiveColor")?,
            ambient_color: colour("AmbientColor")?,
            ambient_cube,
            rim_color: colour("RimColor")?,
            gradient0_color2: rgba("Gradient0_Color2")?,
            gradient1_color1: rgba("Gradient1_Color1")?,
            scatter_hg_g: f("ScatterHGg")?,
            scatter_turbinity: f("ScatterTurbinity")?,
            scatter_inscattering: f("ScatterInscatteringMultiplier")?,
            scatter_extinction: f("ScatterExtinctionMultiplier")?,
            scatter_beta_ray: f("ScatterBetaRayMultiplier")?,
            scatter_beta_mie: f("ScatterBetaMieMultiplier")?,
            atmosphere_limit: f("AtmosphereLimit")?,
            atmosphere_force: f("AtmosphereForce")?,
            haze_limit: f("HazeLimit")?,
            haze_force: f("HazeForce")?,
            bloom: BloomParams {
                amount: f("BloomAmount")?,
                multiplier: f("BloomMultiplier")?,
                threshold: f("BloomThreshold")?,
                blur_radius: f("BloomBlurRadius")?,
                target_luminance: f("BloomTargetLuminance")?,
                contrast_multiplier: f("BloomContastMultiplier")?,
                contrast_limit: f("BloomContastLimit")?,
                adaptive_luminance_scale: f("BloomAdaptiveLuminanceScale")?,
                adaptive_luminance_percent: f("BloomAdaptiveLuminancePercent")?,
                adaptive_luminance_min: f("BloomAdaptiveLuminanceMin")?,
                adaptive_luminance_max: f("BloomAdaptiveLuminanceMax")?,
                min_key_scale: f("BloomAdaptiveLuminanceMinKeyScale")?,
                max_key_scale: f("BloomAdaptiveLuminanceMaxKeyScale")?,
            },
            wind_direction: [f("WindDirection_X")?, f("WindDirection_Y")?],
            wind_force: f("WindForce")?,
            monochrome,
        })
    }

    /// Write this setting into `a`: time of day (`LightTime`, only while `a.time_speed` is 0, as
    /// retail writes it), the light multiplier and intensity, ambient colour and cube (rgba), rim
    /// colour, the two gradient colours, the scatter constants with the turbidity, both height layers
    /// (`AtmosphereLimit`/`Force`, `HazeLimit`/`Force`) and the bloom fields. The record does not set
    /// `time_speed`, `time_restore` or `light_angle`; they keep the values `a` has.
    pub fn apply_to(&self, a: &mut Atmosphere) {
        if a.time_speed == 0.0 {
            a.time = self.light_time;
        }
        a.light_multiplier = self.light_multiplier;
        a.light_intensity = self.light_intensity;
        a.ambient_color = self.ambient_color;
        a.ambient_cube = self.ambient_cube;
        a.rim_color = self.rim_color;
        a.gradient0_color2 = self.gradient0_color2;
        a.gradient1_color1 = self.gradient1_color1;
        a.scatter.henyey_greenstein = self.scatter_hg_g;
        a.scatter.turbinity = self.scatter_turbinity;
        a.scatter.inscattering = self.scatter_inscattering;
        a.scatter.extinction = self.scatter_extinction;
        a.scatter.beta_ray = self.scatter_beta_ray;
        a.scatter.beta_mie = self.scatter_beta_mie;
        a.atmosphere_limit = self.atmosphere_limit;
        a.atmosphere_force = self.atmosphere_force;
        a.haze_limit = self.haze_limit;
        a.haze_force = self.haze_force;
        a.bloom = self.bloom;
        a.monochrome = self.monochrome;
    }
}

/// f32 1/255, the record reader's byte scale (`[0xBAC8BC]` = `0x3B808081`).
const ONE_255TH: f32 = f32::from_bits(0x3B80_8081);

/// A packed colour word as the record reader unpacks it (`FUN_004EAEA0`): each byte, red first, times
/// f32 1/255.
pub fn unpack(word: u32) -> [f32; 4] {
    word.to_le_bytes().map(|b| f32::from(b) * ONE_255TH)
}

/// A packed colour times its multiplier, as `FUN_004ED6F0` scales the unpacked lanes: `(byte · 1/255) ·
/// multiplier`, all four. The order is the exe's: `(byte / 255) · multiplier` and `byte · (multiplier /
/// 255)` differ from it by an ulp on retail records (`mercs2_engine` test `n13_atmosphere_blocks`).
pub fn colour(word: u32, multiplier: f32) -> [f32; 4] {
    unpack(word).map(|c| c * multiplier)
}

/// Every `AtmosphereBase` record of a decompressed placement block or a layer container
/// ([`crate::ucfx::placement_containers`]), in record order. A malformed block, a second
/// `AtmosphereBase` group, a group with no readable `schm`, data that does not divide into records, a
/// record missing a field, or two records of one key with one name is an error.
pub fn atmosphere_bases(block: &[u8]) -> Result<Vec<AtmosphereBase>, String> {
    let (containers, issues) = crate::ucfx::placement_containers(block, CLASS);
    if !issues.is_empty() {
        return Err(format!("{CLASS}: the UCFX walk reported {issues:?}"));
    }
    let mut out: Vec<AtmosphereBase> = Vec::new();
    let mut groups = 0usize;
    for c in &containers {
        for g in crate::schema::parse_comp_groups(c) {
            if g.name.as_deref() != Some(CLASS) {
                continue;
            }
            groups += 1;
            if groups > 1 {
                return Err(format!("{CLASS}: a second COMP group; one schema is the only case handled"));
            }
            let schema = g.schema().ok_or_else(|| format!("{CLASS}: the COMP group has no readable schm"))?;
            let data = g.data.as_deref().ok_or_else(|| format!("{CLASS}: the COMP group has no data"))?;
            let recs = schema.deserialize_records(data).ok_or_else(|| {
                format!("{CLASS}: {} data bytes do not divide into {}-byte records", data.len(), schema.record_stride())
            })?;
            for r in recs {
                let rec = AtmosphereBase::from_fields(r.entity_key, &r.fields).map_err(|e| format!("key 0x{:08X}: {e}", r.entity_key))?;
                if out.iter().any(|o| o.entity_key == rec.entity_key && o.name == rec.name) {
                    return Err(format!("{CLASS}: entity 0x{:08X} has two records named 0x{:08X}", rec.entity_key, rec.name));
                }
                out.push(rec);
            }
        }
    }
    Ok(out)
}

/// Every `AtmosphereBase` record of the `worldentity`, one for each key that shares it, in record
/// order: the settings its templates carry (`Atmosphere (interior)`, `Will_atmospheres`) and the
/// `default` of the entity `0x900000CF` `Atmosphere`, which is the setting outside every region. A
/// record that is not fixed-size or lacks a field is an error.
pub fn worldentity_atmosphere_bases(we: &crate::worldentity::WorldEntity) -> Result<Vec<AtmosphereBase>, String> {
    let mut out = Vec::new();
    for c in we.groups_of(CLASS) {
        for r in &c.records {
            let crate::worldentity::Payload::Fixed(b) = &r.payload else {
                return Err(format!("{CLASS}: a worldentity record of keys {:08X?} is not fixed-size", r.keys));
            };
            let fields = c.schema.read_payload(b);
            for &key in &r.keys {
                out.push(AtmosphereBase::from_fields(key, &fields).map_err(|e| format!("worldentity key 0x{key:08X}: {e}"))?);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names this reader looks fields up by hash to the retail schema's words (`vz.wad` block 29,
    /// the `AtmosphereBase` `schm`), and the two setting names to the records' `Name`s.
    #[test]
    fn names_hash_to_the_schema() {
        assert_eq!(pandemic_hash_m2("Name"), 0x1DE5_C824);
        assert_eq!(pandemic_hash_m2("InterpolateTime"), 0x7E02_3219);
        assert_eq!(pandemic_hash_m2("LightIntensity"), 0xF560_8B92);
        assert_eq!(pandemic_hash_m2("LightTime"), 0x51CE_839C);
        assert_eq!(pandemic_hash_m2("AmbientColor"), 0x6D80_F820);
        assert_eq!(pandemic_hash_m2("AmbientColorMultiplier"), 0xAD4A_08A5);
        assert_eq!(pandemic_hash_m2("RimColorMultiplier"), 0xE2DF_1CF5);
        assert_eq!(pandemic_hash_m2("night"), 0xBB74_C311);
        assert_eq!(pandemic_hash_m2("default"), 0xBA71_C11C);
    }

    /// Every field the reader needs, typed as the schema types it; `f32`s distinct per field so a
    /// crossed wire shows.
    fn fields() -> Vec<(u32, FieldValue)> {
        let mut v: Vec<(u32, FieldValue)> = Vec::new();
        let mut n = 1.0f32;
        let mut f = |v: &mut Vec<(u32, FieldValue)>, name: &str| {
            v.push((pandemic_hash_m2(name), FieldValue::F32(n)));
            n += 1.0;
        };
        for name in [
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
        ] {
            f(&mut v, name);
        }
        for name in ["AmbientColor", "AmbientCube0", "AmbientCube1", "AmbientCube2", "AmbientCube3", "AmbientCube4", "AmbientCube5", "RimColor", "Gradient0_Color2", "Gradient1_Color1"] {
            v.push((pandemic_hash_m2(name), FieldValue::U32(0xFFC4_A29D)));
        }
        v.push((pandemic_hash_m2("Name"), FieldValue::U32(pandemic_hash_m2("night"))));
        for n in 0..GRADIENTS {
            for field in ["Index1", "Index2", "Color1", "Color2"] {
                let name = format!("Gradient{n}_{field}");
                if v.iter().all(|(h, _)| *h != pandemic_hash_m2(&name)) {
                    v.push((pandemic_hash_m2(&name), FieldValue::U32(0)));
                }
            }
        }
        v
    }

    /// A ramp covers its entries inclusively and nothing else; a flat ramp is one value; an empty or
    /// reversed one writes nothing; one past the table is an error.
    #[test]
    fn a_gradient_fills_index1_through_index2() {
        let mut stops = [GradientStops { index1: 0, index2: 0, color1: 0, color2: 0 }; GRADIENTS];
        stops[2] = GradientStops { index1: 3, index2: 6, color1: 0x4030_2010, color2: 0x4030_2010 };
        stops[3] = GradientStops { index1: 9, index2: 9, color1: 0xFFFF_FFFF, color2: 0xFFFF_FFFF };
        stops[4] = GradientStops { index1: 12, index2: 11, color1: 0xFFFF_FFFF, color2: 0xFFFF_FFFF };
        let t = GradientTable::build(&stops).unwrap().0;
        let entry = |i: usize| t[4 * i..4 * i + 4].to_vec();
        assert_eq!(entry(2), [0; 4]);
        assert_eq!(entry(3), entry(6));
        assert_ne!(entry(3), [0; 4]);
        assert_eq!(entry(7), [0; 4]);
        assert_eq!(entry(9), [0; 4], "index1 == index2 is skipped");
        assert_eq!(entry(12), [0; 4]);
        stops[0] = GradientStops { index1: 250, index2: 256, color1: 0, color2: 0 };
        assert!(GradientTable::build(&stops).unwrap_err().contains("Gradient0"));
    }

    /// `fill` is one gradient of `build` on float colours, and the identity ramp is `(i, i, i, 255)`.
    #[test]
    fn fill_is_one_build_gradient_and_the_identity_ramp_is_grey() {
        let mut stops = [GradientStops { index1: 0, index2: 0, color1: 0, color2: 0 }; GRADIENTS];
        stops[0] = GradientStops { index1: 10, index2: 99, color1: 0x4030_2010, color2: 0xC0B0_A090 };
        let mut t = GradientTable::default();
        t.fill(10, 99, unpack(0x4030_2010), unpack(0xC0B0_A090)).unwrap();
        assert_eq!(t, GradientTable::build(&stops).unwrap());
        assert!(t.fill(0, 256, [0.0; 4], [0.0; 4]).is_err());
        let id = GradientTable::identity();
        assert!((0..256).all(|i| id.0[4 * i..4 * i + 4] == [i as u8, i as u8, i as u8, 255]));
    }

    /// A later gradient overwrites the entry a segment end shares with the next segment's start.
    #[test]
    fn a_later_gradient_wins_a_shared_entry() {
        let mut stops = [GradientStops { index1: 0, index2: 0, color1: 0, color2: 0 }; GRADIENTS];
        stops[0] = GradientStops { index1: 0, index2: 4, color1: 0x0000_0000, color2: 0x0000_0064 };
        stops[1] = GradientStops { index1: 4, index2: 8, color1: 0x0000_00C8, color2: 0x0000_00C8 };
        let t = GradientTable::build(&stops).unwrap().0;
        assert_eq!(t[16], t[20]);
        assert_ne!(t[16], 100);
    }

    #[test]
    fn reads_every_field_by_name() {
        let r = AtmosphereBase::from_fields(0x000C_C5DC, &fields()).unwrap();
        assert_eq!((r.entity_key, r.name, r.interpolate_time), (0x000C_C5DC, 0xBB74_C311, 1.0));
        assert_eq!(r.light_multiplier, [2.0, 3.0, 4.0, 5.0]);
        assert_eq!((r.light_intensity, r.light_time), (6.0, 7.0));
        // 0xFFC4A29D: byte 0 is red (157), then 162, 196, 255; each times f32 1/255, then times
        // AmbientColorMultiplier (12).
        let k = f32::from_bits(0x3B80_8081);
        let c = [157.0 * k * 12.0, 162.0 * k * 12.0, 196.0 * k * 12.0, 255.0 * k * 12.0];
        assert_eq!(r.ambient_color, c);
        assert_eq!(r.gradient0_color2, [157.0 * k, 162.0 * k, 196.0 * k, 255.0 * k]);
        assert_eq!(r.bloom.amount, 30.0);
        assert_eq!(r.wind_direction, [39.0, 40.0]);
        assert_eq!(r.wind_force, 41.0);
        assert_eq!(
            (r.bloom.adaptive_luminance_min, r.bloom.adaptive_luminance_max, r.bloom.min_key_scale, r.bloom.max_key_scale),
            (42.0, 43.0, 44.0, 45.0)
        );
    }

    #[test]
    fn a_missing_or_mistyped_field_is_an_error() {
        let mut f = fields();
        f.retain(|(h, _)| *h != pandemic_hash_m2("HazeLimit"));
        assert!(AtmosphereBase::from_fields(1, &f).unwrap_err().contains("HazeLimit"));
        let mut f = fields();
        let at = f.iter().position(|(h, _)| *h == pandemic_hash_m2("RimColor")).unwrap();
        f[at].1 = FieldValue::F32(1.0);
        assert!(AtmosphereBase::from_fields(1, &f).unwrap_err().contains("RimColor"));
    }

    #[test]
    fn applies_the_fields_atmosphere_has() {
        let r = AtmosphereBase::from_fields(1, &fields()).unwrap();
        let mut a = Atmosphere::default();
        r.apply_to(&mut a);
        assert_eq!((a.time, a.light_intensity), (7.0, 6.0));
        assert_eq!((a.ambient_color, a.ambient_cube), (r.ambient_color, r.ambient_cube));
        assert_eq!(a.scatter.henyey_greenstein, r.scatter_hg_g);
        assert_eq!((a.light_multiplier, a.scatter.turbinity), (r.light_multiplier, r.scatter_turbinity));
        assert_eq!((a.haze_limit, a.haze_force), (r.haze_limit, r.haze_force));
        assert_eq!(a.light_angle, Atmosphere::default().light_angle);
        assert_eq!(a.bloom, r.bloom);
        assert_eq!(a.time_restore, Atmosphere::default().time_restore);
        // A running clock keeps its time.
        let mut a = Atmosphere { time_speed: 0.5, time: 0.25, ..Atmosphere::default() };
        r.apply_to(&mut a);
        assert_eq!(a.time, 0.25);
    }
}
