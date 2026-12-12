//! Global **render / post-FX state** the presentation Lua namespaces drive (`Atmosphere`, `Bloom`,
//! `Graphics`, `Fade`). These cfuncs set the parameters the renderer consumes each frame — sky/scatter
//! params, HDR bloom knobs, gamma/shadow distance, screen fades. The engine owns this parameter state;
//! the render passes read it. This module is that owned state (the rasterization is a separate concern
//! in `mercs2_engine`), so every `Set*`→`Get*` round-trips for real.

use std::collections::HashMap;

/// Sky / atmosphere / scattering parameters. The shipped Lua overwhelmingly drives this through the
/// **generic** `Atmosphere.SetValue(key, v)` / `SetColorValue(key, rgba)` / `SetIntValue(key, i)` API
/// (109 / 78 / n call sites) rather than the typed setters, so the canonical store is three keyed maps;
/// the typed setters (`SetLightIntensity`, `SetAmbientColor`, …) route into the same maps under a
/// canonical key.
#[derive(Clone, Debug, Default)]
pub struct AtmosphereState {
    /// `Begin`/`End` — whether an atmosphere edit block / override is active.
    pub active: bool,
    /// Time-of-day (`SetTime`) and its advance rate (`SetTimeSpeed`).
    pub time: f32,
    pub time_speed: f32,
    /// Named scalar parameters (`SetValue`/`GetValue`).
    pub values: HashMap<String, f32>,
    /// Named color parameters (`SetColorValue`/`GetColorValue`) — RGBA.
    pub colors: HashMap<String, [f32; 4]>,
    /// Named integer parameters (`SetIntValue`/`GetIntValue`).
    pub ints: HashMap<String, i64>,
}

impl AtmosphereState {
    pub fn set_value(&mut self, key: &str, v: f32) {
        self.values.insert(key.to_string(), v);
    }
    pub fn value(&self, key: &str) -> f32 {
        self.values.get(key).copied().unwrap_or(0.0)
    }
    pub fn set_color(&mut self, key: &str, rgba: [f32; 4]) {
        self.colors.insert(key.to_string(), rgba);
    }
    pub fn color(&self, key: &str) -> [f32; 4] {
        self.colors.get(key).copied().unwrap_or([0.0, 0.0, 0.0, 1.0])
    }
    pub fn set_int(&mut self, key: &str, v: i64) {
        self.ints.insert(key.to_string(), v);
    }
    pub fn int(&self, key: &str) -> i64 {
        self.ints.get(key).copied().unwrap_or(0)
    }
}

/// HDR bloom parameters (`Bloom.*`).
#[derive(Clone, Debug)]
pub struct BloomState {
    pub blur_radius: f32,
    pub threshold: f32,
    pub multiplier: f32,
    pub amount: f32,
    pub target_luminance: f32,
    pub adaptive_luminance_percent: f32,
    pub adaptive_luminance_scale: f32,
    /// `Graphics.Contrast.SetLimit` (`0x005B23B0`, stores to `0x017BAEC4`, next to the bloom words
    /// `0x017BAEA8..0x017BAEC0`). Zero until set, like the exe's `.bss`.
    pub contrast_limit: f32,
    /// `Graphics.Contrast.SetMultiplier` (`0x005B2400`, stores to `0x017BAEC8`).
    pub contrast_multiplier: f32,
}

impl Default for BloomState {
    fn default() -> Self {
        BloomState {
            contrast_limit: 0.0,
            contrast_multiplier: 0.0,
            blur_radius: 1.0,
            threshold: 1.0,
            multiplier: 1.0,
            amount: 1.0,
            target_luminance: 0.5,
            adaptive_luminance_percent: 1.0,
            adaptive_luminance_scale: 1.0,
        }
    }
}

/// Global graphics settings (`Graphics.*`).
#[derive(Clone, Debug)]
pub struct GraphicsState {
    pub gamma: f32,
    /// `Graphics.SetShadowBaseDistance`: the first shadow cascade's length in metres
    /// (`[0xDFC2F8]+0x2BC0`). The renderer's constructor sets 10 (`0x85A61D`, from `[0xB9C174]`), so a
    /// level whose scripts never set it still has shadows.
    pub shadow_base_distance: f32,
    pub screen_ratio: f32,
}

impl Default for GraphicsState {
    fn default() -> Self {
        GraphicsState { gamma: 1.0, shadow_base_distance: 10.0, screen_ratio: 16.0 / 9.0 }
    }
}

/// Screen-fade colors (`Fade.*`): each is an RGBA the compositor lerps toward.
#[derive(Clone, Debug, Default)]
pub struct FadeState {
    pub ambient_top: [f32; 4],
    pub ambient_sides: [f32; 4],
    pub terrain: [f32; 4],
    pub camera_fade: [f32; 4],
}

/// The 1024-byte monochrome ramp (256 entries of 4 bytes) `Graphics.Monochrome.SetGradient` writes
/// (`0x005B2450` through `FUN_004A4660` into `0x017BAAA8`, which `.bss` holds zero until written).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonochromeState(pub [u8; 1024]);

impl Default for MonochromeState {
    fn default() -> Self {
        MonochromeState([0; 1024])
    }
}

/// The aggregate render/post-FX parameter state the presentation namespaces drive.
#[derive(Clone, Debug, Default)]
pub struct RenderSettings {
    pub atmosphere: AtmosphereState,
    pub bloom: BloomState,
    pub graphics: GraphicsState,
    pub fade: FadeState,
    pub monochrome: MonochromeState,
}

impl RenderSettings {
    pub fn new() -> Self {
        Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atmosphere_keyed_params_roundtrip() {
        let mut a = AtmosphereState::default();
        a.set_value("fog_density", 0.35);
        a.set_color("sky_top", [0.2, 0.4, 0.9, 1.0]);
        a.set_int("weather", 3);
        assert_eq!(a.value("fog_density"), 0.35);
        assert_eq!(a.color("sky_top"), [0.2, 0.4, 0.9, 1.0]);
        assert_eq!(a.int("weather"), 3);
        // unset keys read the neutral default
        assert_eq!(a.value("nope"), 0.0);
    }

    #[test]
    fn bloom_and_graphics_defaults() {
        let r = RenderSettings::new();
        assert_eq!(r.bloom.threshold, 1.0);
        assert_eq!(r.graphics.gamma, 1.0);
    }
}
