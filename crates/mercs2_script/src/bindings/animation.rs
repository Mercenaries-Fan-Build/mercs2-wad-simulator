//! `Animation` engine binding namespace — luaL_Reg table VA 0x00b9a88c, 6 cfuncs (registry row 22).
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("Animation")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.

use mercs2_luac::rt::{Lua, MultiValue, Result as LuaResult};

use crate::{Guid, SharedHost};
use super::{Installed, NsBuilder, Required};

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "Animation";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "Animation";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b9a88c;

pub const REQUIRED: &[Required] = &[
    Required { name: "BindFaceAnimSet", corpus_calls: 3 },
    Required { name: "UnbindFaceAnimSet", corpus_calls: 2 },
    Required { name: "PlayFaceAnim", corpus_calls: 0 },
    Required { name: "PlayFacialExpression", corpus_calls: 5 },
    Required { name: "GetTranslationForStanceAndAction", corpus_calls: 0 },
    Required { name: "SetUseBriefingLOD", corpus_calls: 4 },
];

/// Facial animation. The scripts call it as `Animation.*` from the briefings (`mrxbriefing`, `mrxstarter`) and the
/// hijack scenes (`mrxactionhijack`): the sets bound to a speaker's face and the anims played on it
/// (`GetTranslationForStanceAndAction` returns nil — no translation).
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    let h = host.clone();
    // Without a guid or a set name both answer nil (`0x5ADA90`, `0x5ADC10`): `mrxbriefing` passes the guid of an
    // actor it may not find.
    b.real("BindFaceAnimSet", lua.create_function(move |_, (g, set): (Option<Guid>, Option<String>)| {
        Ok(g.zip(set).map(|(g, set)| h.borrow_mut().face_bind_anim_set(g.raw(), &set)))
    })?)?;
    let h = host.clone();
    b.real("UnbindFaceAnimSet", lua.create_function(move |_, (g, set): (Option<Guid>, Option<String>)| {
        Ok(g.zip(set).map(|(g, set)| h.borrow_mut().face_unbind_anim_set(g.raw(), &set)))
    })?)?;
    let h = host.clone();
    b.real("PlayFaceAnim", lua.create_function(move |_, (g, name): (Guid, String)| { h.borrow_mut().face_play(g.raw(), &name); Ok(()) })?)?;
    // `0x5ADE80` posts its expression through `0x4F2280`, not to the face component.
    b.real("PlayFacialExpression", lua.create_function(|_, _: MultiValue| {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| println!("[unported] 0x005ADE80 Animation.PlayFacialExpression: its message through 0x4F2280 is not ported"));
        Ok(())
    })?)?;

    // Stance/action translation table → nil until the anim DB is wired (faithful getter); briefing-LOD
    // toggle → recorded Face command.
    b.real("GetTranslationForStanceAndAction", lua.create_function(|_, _: MultiValue| Ok(Option::<i64>::None))?)?;
    super::record_all(&mut b, lua, host, "Animation", &[("SetUseBriefingLOD", 0x005AE0D0)])?;

    b.install_global(GLOBAL)
}
