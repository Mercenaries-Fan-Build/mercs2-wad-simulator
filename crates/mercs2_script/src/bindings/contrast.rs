//! `Graphics.Contrast` engine binding namespace — the sub-table `{"Contrast", 0xFFFFFFFF}` opens at
//! `0x00B9A708` inside the `Graphics` luaL_Reg (`0x00B9A4D0`); its two rows start at `0x00B9A710`.
//!
//! Retail has no global `Contrast`: the table is reached as `Graphics.Contrast`, which is how the
//! shipped Lua calls it (`mrxbootstrap.lua` `SetDefaultAtmosphere`).

use mercs2_luac::rt::{Lua, Result as LuaResult};

use crate::SharedHost;
use super::{Installed, NsBuilder, Required};

/// Stable coverage key (unique per luaL_Reg table).
pub const NAMESPACE: &str = "Graphics.Contrast";
/// The path the table is reached by in Lua.
pub const GLOBAL: &str = "Graphics.Contrast";
/// First row of the sub-table in the unpacked image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b9a710;

pub const REQUIRED: &[Required] = &[
    Required { name: "SetLimit", corpus_calls: 1 },
    Required { name: "SetMultiplier", corpus_calls: 1 },
];

/// `SetLimit` (`0x005B23B0`) and `SetMultiplier` (`0x005B2400`) each read one number and store it to
/// a fixed global float (`0x017BAEC4`, `0x017BAEC8`).
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    // A first argument that is no number stores nothing and returns nil (`0x005B23CA..0x005B23DF`).
    let h = host.clone();
    b.real("SetLimit", lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
        let v = super::number_args::<1>(lua, &args);
        if let (Some([v]), Some(rs)) = (v, h.borrow_mut().render_state()) { rs.bloom.contrast_limit = v; }
        Ok(super::nil_unless(v.is_some()))
    })?)?;
    let h = host.clone();
    b.real("SetMultiplier", lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
        let v = super::number_args::<1>(lua, &args);
        if let (Some([v]), Some(rs)) = (v, h.borrow_mut().render_state()) { rs.bloom.contrast_multiplier = v; }
        Ok(super::nil_unless(v.is_some()))
    })?)?;

    b.install_child("Graphics", "Contrast")
}
