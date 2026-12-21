//! `Graphics.Atmosphere` engine binding namespace — rows at 0x00b9a578, 37 cfuncs.
//!
//! Retail has no global `Atmosphere`: `{"Atmosphere", 0xFFFFFFFF}` opens the sub-table at
//! `0x00B9A570` inside the `Graphics` luaL_Reg (`0x00B9A4D0`), so the shipped Lua calls
//! `Graphics.Atmosphere.*`.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.

use mercs2_luac::rt::{Lua, MultiValue, Result as LuaResult};

use crate::{AtmosphereSet, Guid, SharedHost};
use super::{nil_unless, number_args, Installed, NsBuilder, Required};

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "Graphics.Atmosphere";
/// The path the table is reached by in Lua.
pub const GLOBAL: &str = "Graphics.Atmosphere";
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

/// The look the sky shows lives in the host's atmosphere regions, and this namespace is its edit
/// surface: `Begin` copies the current look to a staging buffer, the setters write the staging
/// buffer, and `End(t)` makes it the blend's target over `t` seconds (PC `0x005B16D0` / `0x005B16F0`,
/// x360 `0x82319248` / `0x82319288`; atmosphere README sections 1.4, 1.5). There is no second store
/// here: a host that has no regions refuses every call.
///
/// Parts of the surface nobody has ported are named in [`install`]'s `record_all` list; the host
/// logs each.
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    // The exe's setters read their numbers with `lua_isnumber`: a missing or non-number argument
    // stores nothing and returns one nil (`0x005B2368`).
    macro_rules! typed {
        ($name:literal, $n:literal, |$v:ident| $set:expr) => {{
            let h = host.clone();
            b.real($name, lua.create_function(move |lua, args: MultiValue| {
                let Some($v) = number_args::<$n>(lua, &args) else {
                    return Ok(nil_unless(false));
                };
                h.borrow_mut().atmosphere_set($set).map_err(mercs2_luac::rt::Error::RuntimeError)?;
                Ok(nil_unless(true))
            })?)?;
        }};
    }
    typed!("SetTime", 1, |v| AtmosphereSet::Time(v[0]));
    typed!("SetTimeSpeed", 1, |v| AtmosphereSet::TimeSpeed(v[0]));
    typed!("SetLightIntensity", 1, |v| AtmosphereSet::LightIntensity(v[0]));
    typed!("SetLightAngle", 1, |v| AtmosphereSet::LightAngle(v[0]));
    typed!("SetLightModifier", 3, |v| AtmosphereSet::LightModifier(v));
    typed!("SetAmbientColor", 3, |v| AtmosphereSet::AmbientColor(v));
    typed!("SetAmbientCube", 18, |v| AtmosphereSet::AmbientCube(v));
    typed!("SetRimColor", 3, |v| AtmosphereSet::RimColor(v));
    typed!("SetTurbinity", 1, |v| AtmosphereSet::Turbinity(v[0]));
    typed!("SetInscatteringMultiplier", 1, |v| AtmosphereSet::Inscattering(v[0]));
    typed!("SetExtinctionMultiplier", 1, |v| AtmosphereSet::Extinction(v[0]));
    typed!("SetBetaRayMultiplier", 1, |v| AtmosphereSet::BetaRay(v[0]));
    typed!("SetBetaMieMultiplier", 1, |v| AtmosphereSet::BetaMie(v[0]));
    typed!("SetHenyeyGreensteinConst", 1, |v| AtmosphereSet::HenyeyGreenstein(v[0]));

    // The keyed setters (`SetValue×109`, `SetColorValue×78` in the shipped Lua).
    let h = host.clone();
    b.real("SetValue", lua.create_function(move |_, (key, v): (String, f32)| {
        h.borrow_mut().atmosphere_set(AtmosphereSet::Value(key, v)).map_err(mercs2_luac::rt::Error::RuntimeError)
    })?)?;
    let h = host.clone();
    b.real("SetColorValue", lua.create_function(move |_, (key, r, g, bl, a): (String, f32, f32, f32, Option<f32>)| {
        h.borrow_mut().atmosphere_set(AtmosphereSet::Color(key, [r, g, bl, a.unwrap_or(255.0)])).map_err(mercs2_luac::rt::Error::RuntimeError)
    })?)?;
    // The live look's value; a key the engine has no field of reads 0, the number the bloom
    // arithmetic of the callers accepts.
    let h = host.clone();
    b.real("GetValue", lua.create_function(move |_, key: String| {
        let v = h.borrow().atmosphere_value(&key).map_err(mercs2_luac::rt::Error::RuntimeError)?;
        Ok(v.unwrap_or(0.0))
    })?)?;

    // The edit block: `End`'s argument is the blend's seconds, `0` when the call gives none
    // (x360 `0x82319288`: the read's count below 1 leaves `DAT_820BAF14`).
    let h = host.clone();
    b.real("Begin", lua.create_function(move |_, _: MultiValue| {
        h.borrow_mut().atmosphere_begin().map_err(mercs2_luac::rt::Error::RuntimeError)
    })?)?;
    let h = host.clone();
    b.real("End", lua.create_function(move |lua, args: MultiValue| {
        let t = number_args::<1>(lua, &args).map_or(0.0, |[t]| t);
        h.borrow_mut().atmosphere_end(t).map_err(mercs2_luac::rt::Error::RuntimeError)
    })?)?;

    // SetSky is the shared `return 0` no-op in every retail build (pc-v10-drmfree `0x006D5640`,
    // x360-retail `0x828280B0`, PS3 `0x0051a358`): its name argument selects nothing.
    b.stub("SetSky", lua.create_function(|_, _: MultiValue| Ok(()))?)?;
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

    // The manager's `+0x18`: a blend is running.
    let h = host.clone();
    b.real("IsInterpolating", lua.create_function(move |_, _: MultiValue| {
        h.borrow().atmosphere_is_interpolating().map_err(mercs2_luac::rt::Error::RuntimeError)
    })?)?;

    // UNPORTED: the rest of the preset/region/interpolation engine (Change/GetLineRegion*/Restore/
    // GetCurrentSetting/SetAtmosphere), the haze and rain setters, the integer and colour getters,
    // and the wind/particle-rate emitters — the particle and rain systems own them. The host
    // records each call.
    super::record_all(&mut b, lua, host, "Graphics.Atmosphere", &[
        ("SetAtmosphere", 0x005B1E10), ("SetHaze", 0x005B1ED0), ("SetRainSpeed", 0x005B2610), ("SetRainDensity", 0x005B2660),
        ("SetWindDirection", 0x005B1F90), ("SetParticlesPerSecond", 0x005B25C0), ("Change", 0x005B0C50),
        ("GetLineRegionSetting", 0x005B0E10), ("GetLineRegion", 0x005B0EC0), ("Restore", 0x005B1020),
        ("GetCurrentSetting", 0x005B1090), ("SetIntValue", 0x005B15F0), ("GetIntValue", 0x005B1540), ("GetColorValue", 0x005B12A0),
    ])?;

    b.install_child("Graphics", "Atmosphere")
}
