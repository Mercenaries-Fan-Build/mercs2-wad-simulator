//! `Atmosphere` engine binding namespace — luaL_Reg table VA 0x00b9a578, 37 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("Atmosphere")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.

use mercs2_luac::rt::{Lua, Result as LuaResult};

use crate::{Guid, SharedHost};
use super::{Installed, NsBuilder, Required};

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "Atmosphere";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "Atmosphere";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b9a578;

pub const REQUIRED: &[Required] = &[
    Required { name: "Begin", corpus_calls: 11 },
    Required { name: "End", corpus_calls: 11 },
    Required { name: "SetTime", corpus_calls: 1 },
    Required { name: "SetTimeSpeed", corpus_calls: 1 },
    Required { name: "SetLightIntensity", corpus_calls: 1 },
    Required { name: "SetLightModifier", corpus_calls: 0 },
    Required { name: "SetLightAngle", corpus_calls: 0 },
    Required { name: "SetAmbientColor", corpus_calls: 1 },
    Required { name: "SetAmbientCube", corpus_calls: 1 },
    Required { name: "SetRimColor", corpus_calls: 0 },
    Required { name: "SetTurbinity", corpus_calls: 0 },
    Required { name: "SetInscatteringMultiplier", corpus_calls: 1 },
    Required { name: "SetExtinctionMultiplier", corpus_calls: 1 },
    Required { name: "SetBetaRayMultiplier", corpus_calls: 1 },
    Required { name: "SetBetaMieMultiplier", corpus_calls: 1 },
    Required { name: "SetHenyeyGreensteinConst", corpus_calls: 1 },
    Required { name: "SetAtmosphere", corpus_calls: 0 },
    Required { name: "SetHaze", corpus_calls: 0 },
    Required { name: "SetWindDirection", corpus_calls: 0 },
    Required { name: "SetParticlesPerSecond", corpus_calls: 0 },
    Required { name: "Change", corpus_calls: 0 },
    Required { name: "ChangeLineRegionSetting", corpus_calls: 20 },
    Required { name: "GetLineRegionSetting", corpus_calls: 0 },
    Required { name: "GetLineRegion", corpus_calls: 0 },
    Required { name: "Restore", corpus_calls: 0 },
    Required { name: "GetCurrentSetting", corpus_calls: 0 },
    Required { name: "EnableImmediatelyChangeMode", corpus_calls: 2 },
    Required { name: "SetRainSpeed", corpus_calls: 0 },
    Required { name: "SetRainDensity", corpus_calls: 0 },
    Required { name: "GetValue", corpus_calls: 3 },
    Required { name: "SetValue", corpus_calls: 109 },
    Required { name: "GetColorValue", corpus_calls: 0 },
    Required { name: "SetColorValue", corpus_calls: 78 },
    Required { name: "GetIntValue", corpus_calls: 0 },
    Required { name: "SetIntValue", corpus_calls: 0 },
    Required { name: "IsInterpolating", corpus_calls: 1 },
    Required { name: "SetSky", corpus_calls: 5 },
];

/// Sky / atmosphere / tone / bloom-value setters — presentation only. The fixed-function renderer
/// carries a single fixed light + fog and does not honor these runtime sky/tone tweaks, so the
/// setter/change surface is a faithful no-op, and the uncalled getters (region settings, color/
/// int values) return nil. `ChangeLineRegionSetting` and `EnableImmediatelyChangeMode` drive the
/// host's atmosphere regions (`EngineHost::atmosphere_change_region_setting` /
/// `atmosphere_set_immediate`).
///
/// Two getters ARE read by the game and are backed with faithful neutral defaults:
/// - `IsInterpolating` gates `bSafeToBegin = not Atmosphere.IsInterpolating()` → `false` (no transition
///   in flight, so the game proceeds).
/// - `GetValue(key)` feeds bloom-parameter arithmetic → `0.0` (a neutral numeric the callers accept).
///
/// The game addresses this whole surface as `Graphics.Atmosphere.*` (every observed call site); this
/// table installs as the `Atmosphere` global and is *also* mirrored onto the `Graphics` global below so
/// those lookups resolve. `Graphics` installs earlier in `install_all`, so its table already exists.
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    // Typed single-value setter → a canonical named key in the atmosphere value store.
    macro_rules! aset {
        ($name:literal, $key:literal) => {{
            let h = host.clone();
            b.real($name, lua.create_function(move |_, v: f32| {
                if let Some(rs) = h.borrow_mut().render_state() { rs.atmosphere.set_value($key, v); }
                Ok(())
            })?)?;
        }};
    }

    // --- generic named-parameter store (the dominant real usage: SetValue×109, SetColorValue×78). ---
    let h = host.clone();
    b.real("SetValue", lua.create_function(move |_, (key, v): (String, f32)| {
        if let Some(rs) = h.borrow_mut().render_state() { rs.atmosphere.set_value(&key, v); }
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("GetValue", lua.create_function(move |_, key: String| {
        Ok(h.borrow().render_state_ref().map(|rs| rs.atmosphere.value(&key)).unwrap_or(0.0))
    })?)?;
    let h = host.clone();
    b.real("SetColorValue", lua.create_function(move |_, (key, r, g, bl, a): (String, f32, f32, f32, Option<f32>)| {
        if let Some(rs) = h.borrow_mut().render_state() { rs.atmosphere.set_color(&key, [r, g, bl, a.unwrap_or(1.0)]); }
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("GetColorValue", lua.create_function(move |_, key: String| {
        let c = h.borrow().render_state_ref().map(|rs| rs.atmosphere.color(&key)).unwrap_or([0.0, 0.0, 0.0, 1.0]);
        Ok((c[0], c[1], c[2], c[3]))
    })?)?;
    let h = host.clone();
    b.real("SetIntValue", lua.create_function(move |_, (key, v): (String, i64)| {
        if let Some(rs) = h.borrow_mut().render_state() { rs.atmosphere.set_int(&key, v); }
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("GetIntValue", lua.create_function(move |_, key: String| {
        Ok(h.borrow().render_state_ref().map(|rs| rs.atmosphere.int(&key)).unwrap_or(0))
    })?)?;

    // --- edit block + time of day ---
    let h = host.clone();
    b.real("Begin", lua.create_function(move |_, _: mercs2_luac::rt::MultiValue| { if let Some(rs) = h.borrow_mut().render_state() { rs.atmosphere.active = true; } Ok(()) })?)?;
    let h = host.clone();
    b.real("End", lua.create_function(move |_, _: mercs2_luac::rt::MultiValue| { if let Some(rs) = h.borrow_mut().render_state() { rs.atmosphere.active = false; } Ok(()) })?)?;
    let h = host.clone();
    b.real("SetTime", lua.create_function(move |_, t: f32| { if let Some(rs) = h.borrow_mut().render_state() { rs.atmosphere.time = t; } Ok(()) })?)?;
    let h = host.clone();
    b.real("SetTimeSpeed", lua.create_function(move |_, s: f32| { if let Some(rs) = h.borrow_mut().render_state() { rs.atmosphere.time_speed = s; } Ok(()) })?)?;

    // --- typed scalar setters routed into the value store under canonical keys ---
    aset!("SetLightIntensity", "light_intensity");
    aset!("SetLightModifier", "light_modifier");
    aset!("SetLightAngle", "light_angle");
    aset!("SetTurbinity", "turbinity");
    aset!("SetInscatteringMultiplier", "inscattering");
    aset!("SetExtinctionMultiplier", "extinction");
    aset!("SetBetaRayMultiplier", "beta_ray");
    aset!("SetBetaMieMultiplier", "beta_mie");
    aset!("SetHenyeyGreensteinConst", "henyey_greenstein");
    aset!("SetHaze", "haze");
    aset!("SetRainSpeed", "rain_speed");
    aset!("SetRainDensity", "rain_density");
    // SetSky is the shared `return 0` no-op in every retail build (pc-v10-drmfree `0x006D5640`,
    // x360-retail `0x828280B0`, PS3 `0x0051a358`): its name argument selects nothing.
    b.stub("SetSky", lua.create_function(|_, _: mercs2_luac::rt::MultiValue| Ok(()))?)?;
    // A region's named setting (x360 `0x82318988`): the region is a handle, the name is hashed.
    let h = host.clone();
    b.real("ChangeLineRegionSetting", lua.create_function(move |_, (region, name): (Guid, String)| {
        h.borrow_mut()
            .atmosphere_change_region_setting(region.raw(), mercs2_formats::hash::pandemic_hash_m2(&name))
            .map_err(mercs2_luac::rt::Error::RuntimeError)
    })?)?;
    // Immediate-change mode (PC `0x005B1100`): a missing or non-boolean argument writes false.
    let h = host.clone();
    b.real("EnableImmediatelyChangeMode", lua.create_function(move |_, on: mercs2_luac::rt::Value| {
        let on = matches!(on, mercs2_luac::rt::Value::Boolean(true));
        h.borrow_mut().atmosphere_set_immediate(on).map_err(mercs2_luac::rt::Error::RuntimeError)
    })?)?;
    // typed color setters → color store
    let h = host.clone();
    b.real("SetAmbientColor", lua.create_function(move |_, (r, g, bl, a): (f32, f32, f32, Option<f32>)| {
        if let Some(rs) = h.borrow_mut().render_state() { rs.atmosphere.set_color("ambient", [r, g, bl, a.unwrap_or(1.0)]); }
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("SetRimColor", lua.create_function(move |_, (r, g, bl, a): (f32, f32, f32, Option<f32>)| {
        if let Some(rs) = h.borrow_mut().render_state() { rs.atmosphere.set_color("rim", [r, g, bl, a.unwrap_or(1.0)]); }
        Ok(())
    })?)?;

    // Always `false`, so the game proceeds (`not IsInterpolating()`): this binding does not read the
    // host's atmosphere-region blend, which retail's returns (manager `+0x18`).
    b.real("IsInterpolating", lua.create_function(|_, _: mercs2_luac::rt::MultiValue| Ok(false))?)?;

    // UNBACKED residue: the rest of the preset/region/interpolation engine (Change/GetLineRegion*/
    // Restore/GetCurrentSetting/SetAtmosphere) + multi-face ambient cube + wind/
    // particle-rate emitters — need the sky-transition + particle subsystems. Honest no-ops.
    super::record_all(&mut b, lua, host, "Atmosphere", &[
        "SetAmbientCube", "SetAtmosphere", "SetWindDirection", "SetParticlesPerSecond", "Change",
        "GetLineRegionSetting", "GetLineRegion", "Restore", "GetCurrentSetting",
    ])?;

    let installed = b.install_global(GLOBAL)?;

    // Mirror onto `Graphics.Atmosphere`, the name every call site actually uses.
    if let (Ok(gfx), Ok(atmo)) = (
        lua.globals().get::<mercs2_luac::rt::Table>("Graphics"),
        lua.globals().get::<mercs2_luac::rt::Table>(GLOBAL),
    ) {
        let _ = gfx.set("Atmosphere", atmo);
    }

    Ok(installed)
}
