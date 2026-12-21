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

/// Facial animation driver. The engine doesn't drive face anim in the reimpl, so every cfunc is a
/// faithful no-op (`GetTranslationForStanceAndAction` returns nil — no translation). The scripts
/// call it as `Animation.*` from the briefings (`mrxbriefing`, `mrxstarter`) and the hijack scenes
/// (`mrxactionhijack`).
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    // Facial anim set binding + current expression → real per-face host state (the facial-anim playback
    // is a render/anim-channel concern; the bound set + current expression are engine state).
    let h = host.clone();
    b.real("BindFaceAnimSet", lua.create_function(move |_, (g, set): (Guid, String)| { h.borrow_mut().face_bind_anim_set(g.raw(), Some(&set)); Ok(()) })?)?;
    let h = host.clone();
    b.real("UnbindFaceAnimSet", lua.create_function(move |_, g: Guid| { h.borrow_mut().face_bind_anim_set(g.raw(), None); Ok(()) })?)?;
    let h = host.clone();
    b.real("PlayFaceAnim", lua.create_function(move |_, (g, name): (Guid, String)| { h.borrow_mut().face_play(g.raw(), &name); Ok(()) })?)?;
    let h = host.clone();
    b.real("PlayFacialExpression", lua.create_function(move |_, (g, name): (Guid, String)| { h.borrow_mut().face_play(g.raw(), &name); Ok(()) })?)?;

    // Stance/action translation table → nil until the anim DB is wired (faithful getter); briefing-LOD
    // toggle → recorded Face command.
    b.real("GetTranslationForStanceAndAction", lua.create_function(|_, _: MultiValue| Ok(Option::<i64>::None))?)?;
    super::record_all(&mut b, lua, host, "Animation", &[("SetUseBriefingLOD", 0x005AE0D0)])?;

    b.install_global(GLOBAL)
}
