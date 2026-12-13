//! Atmosphere / sky / HDR-bloom parameter model — faithful to the game's
//! `Graphics.Atmosphere.*` runtime namespace.
//!
//! In Mercenaries 2 the sky/atmosphere and the HDR tone-map + bloom post chain come from two
//! sources. The named region settings ship as `AtmosphereBase` component records on the
//! `rgn_atmo_*` region entities ([`crate::atmosphere_base`], applied with
//! [`crate::atmosphere_base::AtmosphereBase::apply_to`]). The world's Lua also *assembles* a look
//! by calling a named key/value engine API, bracketed by `Begin()` / `End()` (see
//! `crates/mercs2_script/corpus/mercs2-luacd/src/resident/mrxbootstrap.lua`
//! `SetDefaultAtmosphere`, and the `airstrike_atomsphere_*` FX overrides). This module is the
//! engine-side data model + a parser that ingests exactly that command stream, so `mercs2_engine`
//! can drive its sky/HDR/bloom from the authentic parameters.
//!
//! The namespace (verified across the decompiled Lua corpus + the `.rdata` tunable-name strings in
//! [`docs/mercs2-pdb-analysis/rendering-shaders.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/mercs2-pdb-analysis/rendering-shaders.md)):
//!   float setters   — `SetValue("f…", x)` : fBloom*, fAtmosphereForce/Limit, fLightIntensity, fTimeRestore
//!   color setters   — `SetColorValue("ui…", r,g,b,a)` (0..255) : uiAmbientColor, uiAmbientCube0..5,
//!                     uiGradient0_Color2, uiGradient1_Color1, uiRimColor
//!   typed setters   — SetTime, SetTimeSpeed, SetLightIntensity, SetAmbientColor(3×0..1),
//!                     SetAmbientCube(18×0..1),
//!                     SetInscatteringMultiplier / SetExtinctionMultiplier /
//!                     SetBetaRayMultiplier / SetBetaMieMultiplier / SetHenyeyGreensteinConst
//!
//! The `SetBeta*` / `SetHenyeyGreensteinConst` / `SetInscattering/Extinction` setters reveal a
//! Rayleigh/Mie analytic scattering sky (the same family as Preetham/Nishita): `beta_ray`/`beta_mie`
//! scattering coefficients, a Henyey–Greenstein Mie phase asymmetry `g`, and inscatter/extinction
//! multipliers. Those drive the sky shader; the `fBloom*` set drives the HDR post chain.

/// Rayleigh/Mie analytic-scattering sky parameters (`SetBeta*` / `SetHenyeyGreensteinConst` /
/// `SetInscatteringMultiplier` / `SetExtinctionMultiplier`). Defaults = `mrxbootstrap.lua`
/// `SetDefaultAtmosphere` (the base non-VZ "afternoon" look).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScatterParams {
    pub beta_ray: f32, // SetBetaRayMultiplier    (Rayleigh; blue-biased)  default 0.001
    pub beta_mie: f32, // SetBetaMieMultiplier     (Mie; haze/sun glow)     default 0.01
    pub henyey_greenstein: f32, // SetHenyeyGreensteinConst (Mie phase asymmetry g)  default 0.9
    pub inscattering: f32, // SetInscatteringMultiplier                          default 50.0
    pub extinction: f32, // SetExtinctionMultiplier                            default 0.8
    /// `ScatterTurbinity` (live `L+0x124`): enters only the sun colour's aerosol term (FUN_00464D40).
    /// Default 0, the params constructor's (`FUN_00464860`).
    pub turbinity: f32,
}

impl Default for ScatterParams {
    fn default() -> Self {
        // mrxbootstrap SetDefaultAtmosphere (base game, non-VZ).
        ScatterParams {
            beta_ray: 0.001,
            beta_mie: 0.01,
            henyey_greenstein: 0.9,
            inscattering: 50.0,
            extinction: 0.8,
            turbinity: 0.0,
        }
    }
}

/// HDR tone-map + bloom tunables (the `fBloom*` namespace). Defaults are a representative daytime
/// preset drawn from `verify_flash.lua` (the engine's true `.rdata` defaults are not in this build;
/// these read well and are trivially overridden by any world's `SetValue` calls).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BloomParams {
    pub amount: f32,                     // fBloomAmount
    pub multiplier: f32,                 // fBloomMultiplier
    pub threshold: f32,                  // fBloomThreshold          (bright-pass cutoff)
    pub blur_radius: f32,                // fBloomBlurRadius          (0..1 → gaussian sigma scale)
    pub target_luminance: f32,           // fBloomTargetLuminance     (auto-exposure target)
    pub contrast_multiplier: f32, // fBloomContastMultiplier   (sic — verbatim binary misspelling)
    pub contrast_limit: f32,      // fBloomContastLimit        (sic)
    pub adaptive_luminance_scale: f32, // fBloomAdaptiveLuminanceScale
    pub adaptive_luminance_percent: f32, // fBloomAdaptiveLuminancePercent
    pub adaptive_luminance_min: f32,     // BloomAdaptiveLuminanceMin          (P+0x18)
    pub adaptive_luminance_max: f32,     // BloomAdaptiveLuminanceMax          (P+0x1C)
    pub min_key_scale: f32,              // BloomAdaptiveLuminanceMinKeyScale  (P+0x20)
    pub max_key_scale: f32,              // BloomAdaptiveLuminanceMaxKeyScale  (P+0x24)
}

impl Default for BloomParams {
    fn default() -> Self {
        BloomParams {
            amount: 0.5,
            multiplier: 0.8,
            threshold: 0.8,
            blur_radius: 0.5,
            target_luminance: 1.5,
            contrast_multiplier: 0.925,
            contrast_limit: 0.5,
            adaptive_luminance_scale: 15.0,
            adaptive_luminance_percent: 0.49,
            adaptive_luminance_min: 0.01,
            adaptive_luminance_max: 0.8,
            min_key_scale: 2.5,
            max_key_scale: 0.45,
        }
    }
}

/// Bytes of the tone map's monochrome lookup table: 256 entries of 4 bytes (`P+0x39`).
pub const GRADIENT_TABLE_BYTES: usize = 1024;

/// A record's `Gradient0..4` ramps as the exe keeps them (`FUN_004ED1B0`, record `+0x380`): 256 entries
/// of 4 bytes, the bytes in the order of the colour dword's little-endian bytes (red first). All zero
/// where no ramp reaches. The post object's table (`P+0x39`) is the blend of two of these
/// ([`GradientTable::lerp`]); the tone map reads it as a 256 x 1 texture indexed by luminance.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct GradientTable(pub [u8; GRADIENT_TABLE_BYTES]);

impl std::fmt::Debug for GradientTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GradientTable({GRADIENT_TABLE_BYTES} bytes, entry 0 {:?}, entry 255 {:?})", &self.0[..4], &self.0[1020..])
    }
}

impl Default for GradientTable {
    fn default() -> Self {
        GradientTable([0; GRADIENT_TABLE_BYTES])
    }
}

/// f32 1/255 (`[0xBAC8BC]`), the scale `FUN_004A45E0` reads each byte at.
const GRADIENT_BYTE_SCALE: f32 = f32::from_bits(0x3B80_8081);

impl GradientTable {
    /// The identity ramp the exe keeps at `0xE8AE78`: entry `i` is `(i, i, i, 255)`. The new-game
    /// capture holds all 256 entries so; the exe file's bytes there are zero.
    pub fn identity() -> GradientTable {
        let mut t = [0u8; GRADIENT_TABLE_BYTES];
        for i in 0..256 {
            t[4 * i..4 * i + 4].copy_from_slice(&[i as u8, i as u8, i as u8, 255]);
        }
        GradientTable(t)
    }

    /// `FUN_004A45E0`: every byte `b` of `from` and `a` of `to` becomes
    /// `trunc(clamp((a/255 - b/255) * t + b/255, 0, 1) * 255)`, in float32 with the exe's operation order.
    pub fn lerp(from: &GradientTable, to: &GradientTable, t: f32) -> GradientTable {
        let mut out = [0u8; GRADIENT_TABLE_BYTES];
        for (i, o) in out.iter_mut().enumerate() {
            let b = f32::from(from.0[i]) * GRADIENT_BYTE_SCALE;
            let a = f32::from(to.0[i]) * GRADIENT_BYTE_SCALE;
            let v = ((a - b) * t + b).max(0.0).min(1.0);
            *o = ((v * 255.0) as i32 & 0xFF) as u8;
        }
        GradientTable(out)
    }
}

/// The full atmosphere state a world assembles via `Graphics.Atmosphere.*`. One value per key in
/// the namespace; unknown keys are ignored on parse so the model is forward-compatible.
///
/// It is the port's form of the live params `L = [[0xE7ADFC]+0x104]`; each field names its `L` offset
/// where the exe's derive or constant blocks read it. The fields the `mrxbootstrap.lua` preset does not
/// set default to the params constructor's values (`FUN_00464860`, `p = L+0x10`).
#[derive(Clone, Debug, PartialEq)]
pub struct Atmosphere {
    pub time: f32,         // SetTime           0..1 time of day (0.3 = afternoon default)
    pub time_speed: f32,   // SetTimeSpeed      day/night advance rate (0 = frozen)
    pub time_restore: f32, // fTimeRestore      seconds to lerp back after an FX override
    /// `L+0x18`, degrees: the sun's azimuth. No shipped script calls `SetLightAngle`; −150 is the
    /// constructor's (`[0xBEAD50]`), and all five retail captures hold it.
    pub light_angle: f32,
    pub light_intensity: f32, // SetLightIntensity / fLightIntensity  (global sun/key scale)
    /// `LightMultiplier_X/Y/Z/W` (`L+0x50`): the sun colour's per-channel scale (FUN_00464D40).
    pub light_multiplier: [f32; 4],
    /// `L+0x70`, rgba: AmbientColor × its multiplier. The alpha lane reaches the light block.
    pub ambient_color: [f32; 4],
    /// `L+0x80 + 16·face`, rgba: AmbientCube0..5 × their multipliers.
    pub ambient_cube: [[f32; 4]; 6],
    pub atmosphere_force: f32, // fAtmosphereForce  (particulate/ash density force)
    pub atmosphere_limit: f32, // fAtmosphereLimit  (max scatter distance)
    /// `HazeLimit` (`L+0x140`) and `HazeForce` (`L+0x144`): the second height-density layer.
    pub haze_limit: f32,
    pub haze_force: f32,
    pub gradient0_color2: [f32; 4], // uiGradient0_Color2  (sky gradient band)
    pub gradient1_color1: [f32; 4], // uiGradient1_Color1  (sky gradient band)
    pub rim_color: [f32; 4], // uiRimColor
    pub scatter: ScatterParams,
    pub bloom: BloomParams,
    /// The record's `Gradient0..4` ramps (`FUN_004ED1B0`); all zero until a record applies.
    pub monochrome: GradientTable,
    /// `P+0x30`, the tone map's grain scale (`filterParams.z`). No record carries it: only
    /// `Graphics.SetBoundaryEffect` (`0x005B2B20`) writes it, and the blend leaves it alone. The
    /// post object holds 0 until then (new-game capture `0x20389900+8`).
    pub grain_scale: f32,
}

impl Default for Atmosphere {
    fn default() -> Self {
        // mrxbootstrap.lua SetDefaultAtmosphere — the base-game default look.
        Atmosphere {
            time: 0.3,
            time_speed: 0.0,
            time_restore: 1.0,
            light_angle: -150.0,
            light_intensity: 1.0,
            light_multiplier: [1.0; 4],
            // Alpha lanes: the constructor's 1.0 (`L+0x7C`) and 0.5 (the cube faces).
            ambient_color: [0.45, 0.45, 0.45, 1.0],
            ambient_cube: [
                [0.42, 0.44, 0.49, 0.5],
                [0.40, 0.48, 0.47, 0.5],
                [0.60, 0.67, 0.68, 0.5],
                [0.31, 0.27, 0.12, 0.5],
                [0.30, 0.35, 0.40, 0.5],
                [0.45, 0.47, 0.37, 0.5],
            ],
            atmosphere_force: 0.0,
            atmosphere_limit: 100.0,
            haze_limit: 200.0,
            haze_force: 2.0,
            gradient0_color2: [0.0, 0.0, 1.0, 0.0],
            gradient1_color1: [0.0, 0.0, 1.0, 0.0],
            rim_color: [0.5, 0.5, 0.5, 1.0],
            scatter: ScatterParams::default(),
            bloom: BloomParams::default(),
            monochrome: GradientTable::default(),
            grain_scale: 0.0,
        }
    }
}

impl Atmosphere {
    /// Apply one `SetValue("fKey", v)` float setter. Unknown keys ignored (returns false).
    pub fn set_value(&mut self, key: &str, v: f32) -> bool {
        match key {
            "fBloomAmount" => self.bloom.amount = v,
            "fBloomMultiplier" => self.bloom.multiplier = v,
            "fBloomThreshold" => self.bloom.threshold = v,
            "fBloomBlurRadius" => self.bloom.blur_radius = v,
            "fBloomTargetLuminance" => self.bloom.target_luminance = v,
            "fBloomContastMultiplier" => self.bloom.contrast_multiplier = v, // (sic)
            "fBloomContastLimit" => self.bloom.contrast_limit = v,           // (sic)
            "fBloomAdaptiveLuminanceScale" => self.bloom.adaptive_luminance_scale = v,
            "fBloomAdaptiveLuminancePercent" => self.bloom.adaptive_luminance_percent = v,
            "fAtmosphereForce" => self.atmosphere_force = v,
            "fAtmosphereLimit" => self.atmosphere_limit = v,
            "fLightIntensity" => self.light_intensity = v,
            "fTimeRestore" => self.time_restore = v,
            _ => return false,
        }
        true
    }

    /// What `GetValue("fKey")` reads: the field [`set_value`](Self::set_value) writes under that key,
    /// `None` for a key it does not know.
    pub fn get_value(&self, key: &str) -> Option<f32> {
        Some(match key {
            "fBloomAmount" => self.bloom.amount,
            "fBloomMultiplier" => self.bloom.multiplier,
            "fBloomThreshold" => self.bloom.threshold,
            "fBloomBlurRadius" => self.bloom.blur_radius,
            "fBloomTargetLuminance" => self.bloom.target_luminance,
            "fBloomContastMultiplier" => self.bloom.contrast_multiplier, // (sic)
            "fBloomContastLimit" => self.bloom.contrast_limit,           // (sic)
            "fBloomAdaptiveLuminanceScale" => self.bloom.adaptive_luminance_scale,
            "fBloomAdaptiveLuminancePercent" => self.bloom.adaptive_luminance_percent,
            "fAtmosphereForce" => self.atmosphere_force,
            "fAtmosphereLimit" => self.atmosphere_limit,
            "fLightIntensity" => self.light_intensity,
            "fTimeRestore" => self.time_restore,
            _ => return None,
        })
    }

    /// Apply one `SetColorValue("uiKey", r,g,b,a)` (components 0..255) color setter. Ignored if
    /// unknown (returns false). Stored normalised to 0..1.
    pub fn set_color_value(&mut self, key: &str, r: f32, g: f32, b: f32, a: f32) -> bool {
        let c = [r / 255.0, g / 255.0, b / 255.0, a / 255.0];
        match key {
            "uiAmbientColor" => self.ambient_color[..3].copy_from_slice(&c[..3]),
            "uiAmbientCube0" => self.ambient_cube[0][..3].copy_from_slice(&c[..3]),
            "uiAmbientCube1" => self.ambient_cube[1][..3].copy_from_slice(&c[..3]),
            "uiAmbientCube2" => self.ambient_cube[2][..3].copy_from_slice(&c[..3]),
            "uiAmbientCube3" => self.ambient_cube[3][..3].copy_from_slice(&c[..3]),
            "uiAmbientCube4" => self.ambient_cube[4][..3].copy_from_slice(&c[..3]),
            "uiAmbientCube5" => self.ambient_cube[5][..3].copy_from_slice(&c[..3]),
            "uiGradient0_Color2" => self.gradient0_color2 = c,
            "uiGradient1_Color1" => self.gradient1_color1 = c,
            "uiRimColor" => self.rim_color = c,
            _ => return false,
        }
        true
    }

    /// Ingest a block of `Graphics.Atmosphere.*(…)` command lines — exactly the form a world's Lua
    /// issues — mutating this atmosphere. Lines that are not Atmosphere setters are skipped; this is
    /// deliberately permissive so a full Lua function body can be fed in verbatim.
    pub fn apply_script(&mut self, src: &str) {
        for line in src.lines() {
            self.apply_line(line);
        }
    }

    /// Parse a fresh atmosphere from a command block (starts from [`Default`]).
    pub fn parse_script(src: &str) -> Atmosphere {
        let mut a = Atmosphere::default();
        a.apply_script(src);
        a
    }

    /// Apply a single line if it is a `Graphics.Atmosphere.<Method>(args)` call. Returns true if the
    /// line was a recognised setter that changed state.
    pub fn apply_line(&mut self, line: &str) -> bool {
        let Some(rest) = line.trim().strip_prefix("Graphics.Atmosphere.") else {
            return false;
        };
        let Some(open) = rest.find('(') else {
            return false;
        };
        let method = rest[..open].trim();
        let Some(close) = rest.rfind(')') else {
            return false;
        };
        let args = parse_args(&rest[open + 1..close]);
        let f = |i: usize| -> f32 {
            args.get(i)
                .and_then(|s| s.parse::<f32>().ok())
                .unwrap_or(0.0)
        };
        match method {
            "SetValue" if args.len() >= 2 => return self.set_value(unquote(&args[0]), f(1)),
            "SetColorValue" if args.len() >= 5 => {
                return self.set_color_value(unquote(&args[0]), f(1), f(2), f(3), f(4))
            }
            "SetTime" => self.time = f(0),
            "SetTimeSpeed" => self.time_speed = f(0),
            "SetLightIntensity" => self.light_intensity = f(0),
            "SetAmbientColor" if args.len() >= 3 => self.ambient_color[..3].copy_from_slice(&[f(0), f(1), f(2)]),
            "SetAmbientCube" if args.len() >= 18 => {
                for face in 0..6 {
                    self.ambient_cube[face][..3].copy_from_slice(&[f(face * 3), f(face * 3 + 1), f(face * 3 + 2)]);
                }
            }
            "SetBetaRayMultiplier" => self.scatter.beta_ray = f(0),
            "SetBetaMieMultiplier" => self.scatter.beta_mie = f(0),
            "SetHenyeyGreensteinConst" => self.scatter.henyey_greenstein = f(0),
            "SetInscatteringMultiplier" => self.scatter.inscattering = f(0),
            "SetExtinctionMultiplier" => self.scatter.extinction = f(0),
            _ => return false,
        }
        true
    }
}

/// Split a comma-separated argument list, respecting double-quoted strings, trimming whitespace.
fn parse_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_str = false;
    for ch in s.chars() {
        match ch {
            '"' => {
                in_str = !in_str;
                cur.push(ch);
            }
            ',' if !in_str => {
                out.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

fn unquote(s: &str) -> &str {
    s.trim().trim_matches('"')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_mrxbootstrap_afternoon() {
        let a = Atmosphere::default();
        assert_eq!(a.time, 0.3);
        assert_eq!(a.scatter.beta_ray, 0.001);
        assert_eq!(a.scatter.beta_mie, 0.01);
        assert_eq!(a.scatter.henyey_greenstein, 0.9);
        assert_eq!(a.scatter.inscattering, 50.0);
        assert_eq!(a.scatter.extinction, 0.8);
        assert_eq!(a.ambient_color, [0.45, 0.45, 0.45, 1.0]);
        // The fields the preset leaves: FUN_00464860's values.
        assert_eq!((a.light_angle, a.light_multiplier, a.scatter.turbinity), (-150.0, [1.0; 4], 0.0));
        assert_eq!((a.haze_limit, a.haze_force), (200.0, 2.0));
    }

    #[test]
    fn parses_mrxbootstrap_default_block() {
        // Verbatim from crates/mercs2_script/corpus/mercs2-luacd/src/resident/mrxbootstrap.lua SetDefaultAtmosphere.
        let src = r#"
  Graphics.Atmosphere.Begin()
  Graphics.Atmosphere.SetTime(0.3)
  Graphics.Atmosphere.SetSky("afternoon")
  Graphics.Atmosphere.SetTimeSpeed(0)
  Graphics.Atmosphere.SetAmbientCube(0.42, 0.44, 0.49, 0.4, 0.48, 0.47, 0.6, 0.67, 0.68, 0.31, 0.27, 0.12, 0.3, 0.35, 0.4, 0.45, 0.47, 0.37)
  Graphics.Atmosphere.SetAmbientColor(0.45, 0.45, 0.45)
  Graphics.Atmosphere.SetLightIntensity(1)
  Graphics.Atmosphere.SetInscatteringMultiplier(50)
  Graphics.Atmosphere.SetExtinctionMultiplier(0.8)
  Graphics.Atmosphere.SetBetaRayMultiplier(0.001)
  Graphics.Atmosphere.SetBetaMieMultiplier(0.01)
  Graphics.Atmosphere.SetHenyeyGreensteinConst(0.9)
  Graphics.Atmosphere.End(8)
"#;
        // Start from a NON-default to prove the parser actually sets each field.
        let mut a = Atmosphere {
            time: 9.0,
            light_intensity: 9.0,
            ambient_color: [9.0, 9.0, 9.0, 9.0],
            scatter: ScatterParams {
                beta_ray: 9.0,
                beta_mie: 9.0,
                henyey_greenstein: 9.0,
                inscattering: 9.0,
                extinction: 9.0,
                turbinity: 9.0,
            },
            ..Atmosphere::default()
        };
        a.apply_script(src);
        assert_eq!(a.time, 0.3);
        assert_eq!(a.time_speed, 0.0);
        assert_eq!(a.light_intensity, 1.0);
        // The script sets colour channels; the alpha lane keeps what it had.
        assert_eq!(a.ambient_color, [0.45, 0.45, 0.45, 9.0]);
        assert_eq!(a.ambient_cube[0], [0.42, 0.44, 0.49, 0.5]);
        assert_eq!(a.ambient_cube[5], [0.45, 0.47, 0.37, 0.5]);
        assert_eq!(a.scatter.beta_ray, 0.001);
        assert_eq!(a.scatter.beta_mie, 0.01);
        assert_eq!(a.scatter.henyey_greenstein, 0.9);
        assert_eq!(a.scatter.inscattering, 50.0);
        assert_eq!(a.scatter.extinction, 0.8);
    }

    #[test]
    fn parses_verify_flash_bloom_preset() {
        // Verbatim bloom block from crates/mercs2_script/corpus/mercs2-luacd/src/resident/verify_flash.lua.
        let src = r#"
  Graphics.Atmosphere.SetValue("fBloomAdaptiveLuminancePercent", 0.49)
  Graphics.Atmosphere.SetValue("fBloomAdaptiveLuminanceScale", 15)
  Graphics.Atmosphere.SetValue("fBloomAmount", 0.5)
  Graphics.Atmosphere.SetValue("fBloomBlurRadius", 0.5)
  Graphics.Atmosphere.SetValue("fBloomContastLimit", 0.5)
  Graphics.Atmosphere.SetValue("fBloomContastMultiplier", 0.925)
  Graphics.Atmosphere.SetValue("fBloomMultiplier", 0.8)
  Graphics.Atmosphere.SetValue("fBloomTargetLuminance", 1.5)
  Graphics.Atmosphere.SetValue("fBloomThreshold", 0.8)
  Graphics.Atmosphere.SetColorValue("uiGradient0_Color2", 0, 0, 255, 0)
  Graphics.Atmosphere.SetColorValue("uiRimColor", 128, 128, 128, 255)
"#;
        let a = Atmosphere::parse_script(src);
        assert_eq!(a.bloom.adaptive_luminance_percent, 0.49);
        assert_eq!(a.bloom.adaptive_luminance_scale, 15.0);
        assert_eq!(a.bloom.amount, 0.5);
        assert_eq!(a.bloom.blur_radius, 0.5);
        assert_eq!(a.bloom.contrast_limit, 0.5);
        assert_eq!(a.bloom.contrast_multiplier, 0.925);
        assert_eq!(a.bloom.multiplier, 0.8);
        assert_eq!(a.bloom.target_luminance, 1.5);
        assert_eq!(a.bloom.threshold, 0.8);
        assert_eq!(a.gradient0_color2, [0.0, 0.0, 1.0, 0.0]);
        // 128/255 ≈ 0.50196
        assert!((a.rim_color[0] - 0.50196).abs() < 1e-4);
        assert_eq!(a.rim_color[3], 1.0);
    }

    #[test]
    fn set_value_reports_unknown_keys() {
        let mut a = Atmosphere::default();
        assert!(a.set_value("fBloomAmount", 2.0));
        assert_eq!(a.bloom.amount, 2.0);
        assert!(!a.set_value("fNotAThing", 1.0));
        assert!(!a.set_color_value("uiNope", 1.0, 1.0, 1.0, 1.0));
    }

    #[test]
    fn ignores_non_atmosphere_lines() {
        let mut a = Atmosphere::default();
        assert!(!a.apply_line("import(\"MrxUtil\")"));
        assert!(!a.apply_line("  Event.Create(Event.TimerRelative, {0.1}, _GraphicsAto, {guid})"));
        assert!(!a.apply_line("function OnActivate(guid)"));
        assert!(a.apply_line("  Graphics.Atmosphere.SetValue(\"fBloomAmount\", 1.25)"));
        assert_eq!(a.bloom.amount, 1.25);
    }
}
