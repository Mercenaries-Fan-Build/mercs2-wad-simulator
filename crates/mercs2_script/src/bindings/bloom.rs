//! `Graphics.Bloom` engine binding namespace — rows at 0x00b9a6b0, 7 cfuncs.
//!
//! Retail has no global `Bloom`: `{"Bloom", 0xFFFFFFFF}` opens the sub-table at `0x00B9A6A8` inside
//! the `Graphics` luaL_Reg (`0x00B9A4D0`), so the shipped Lua calls `Graphics.Bloom.*`.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.

use mercs2_luac::rt::{Lua, Result as LuaResult};

use crate::SharedHost;
use super::{Installed, NsBuilder, Required};

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "Graphics.Bloom";
/// The path the table is reached by in Lua.
pub const GLOBAL: &str = "Graphics.Bloom";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b9a6b0;

pub const REQUIRED: &[Required] = &[
    Required { name: "SetBlurRadius", corpus_calls: 1 },
    Required { name: "SetThreshold", corpus_calls: 1 },
    Required { name: "SetMultiplier", corpus_calls: 1 },
    Required { name: "SetAmount", corpus_calls: 0 },
    Required { name: "SetTargetLuminance", corpus_calls: 0 },
    Required { name: "SetAdaptiveLuminancePercent", corpus_calls: 0 },
    Required { name: "SetAdaptiveLuminanceScale", corpus_calls: 0 },
];

/// HDR-bloom post tuning setters — presentation only. The fixed-function renderer has no bloom pass,
/// so each is a faithful no-op. All are setters; none return a value the game's Lua reads.
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    // HDR bloom parameters → the real `mercs2_core::BloomState` (the render pass reads them).
    macro_rules! bset {
        ($name:literal, |$bl:ident, $v:ident| $body:block) => {{
            let h = host.clone();
            // A first argument that is no number stores nothing and returns nil, as `0x005B23B0`'s
            // sibling setters do.
            b.real($name, lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
                let n = super::number_args::<1>(lua, &args);
                if let (Some([$v]), Some(rs)) = (n, h.borrow_mut().render_state()) { let $bl = &mut rs.bloom; $body }
                Ok(super::nil_unless(n.is_some()))
            })?)?;
        }};
    }
    bset!("SetBlurRadius", |bl, v| { bl.blur_radius = v; });
    bset!("SetThreshold", |bl, v| { bl.threshold = v; });
    bset!("SetMultiplier", |bl, v| { bl.multiplier = v; });
    bset!("SetAmount", |bl, v| { bl.amount = v; });
    bset!("SetTargetLuminance", |bl, v| { bl.target_luminance = v; });
    bset!("SetAdaptiveLuminancePercent", |bl, v| { bl.adaptive_luminance_percent = v; });
    bset!("SetAdaptiveLuminanceScale", |bl, v| { bl.adaptive_luminance_scale = v; });

    b.install_child("Graphics", "Bloom")
}
