//! `Graphics.Monochrome` engine binding namespace — the sub-table `{"Monochrome", 0xFFFFFFFF}` opens
//! at `0x00B9A728` inside the `Graphics` luaL_Reg (`0x00B9A4D0`); its one row is at `0x00B9A730`.
//!
//! Retail has no global `Monochrome`: the table is reached as `Graphics.Monochrome`, which is how
//! the shipped Lua calls it (`mrxbootstrap.lua` `SetDefaultAtmosphere`).

use mercs2_luac::rt::{Lua, Result as LuaResult};
use mercs2_formats::atmosphere::GradientTable;

use crate::SharedHost;
use super::{Installed, NsBuilder, Required};

/// Stable coverage key (unique per luaL_Reg table).
pub const NAMESPACE: &str = "Graphics.Monochrome";
/// The path the table is reached by in Lua.
pub const GLOBAL: &str = "Graphics.Monochrome";
/// First row of the sub-table in the unpacked image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b9a730;

pub const REQUIRED: &[Required] = &[Required { name: "SetGradient", corpus_calls: 2 }];

/// `SetGradient(index1, index2, r1, g1, b1, a1, r2, g2, b2, a2)` (`0x005B2450`): two numbers
/// truncated to integers, then two four-number colours, passed to `FUN_004A4660` with the global
/// ramp table at `0x017BAAA8` as destination ([`GradientTable::fill`]).
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    let h = host.clone();
    // Any of the ten numbers missing or no number: nothing written, one nil returned
    // (`0x005B2478`, `0x005B24D4`). An entry outside 0..=255 makes `FUN_004A4660` write past the 1024
    // bytes, so the port stops there.
    b.real("SetGradient", lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
        let Some([i1, i2, r1, g1, b1, a1, r2, g2, b2, a2]) = super::number_args::<10>(lua, &args) else {
            return Ok(super::nil_unless(false));
        };
        if let Some(rs) = h.borrow_mut().render_state() {
            let mut table = GradientTable(rs.monochrome.0);
            table
                .fill(i1 as i32, i2 as i32, [r1, g1, b1, a1], [r2, g2, b2, a2])
                .map_err(|e| mercs2_luac::rt::Error::RuntimeError(format!("Graphics.Monochrome.SetGradient (FUN_004A4660 writes outside its table): {e}")))?;
            rs.monochrome.0 = table.0;
        }
        Ok(super::nil_unless(true))
    })?)?;

    b.install_child("Graphics", "Monochrome")
}
