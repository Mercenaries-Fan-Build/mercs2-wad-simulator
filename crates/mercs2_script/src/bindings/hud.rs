//! `Hud` engine binding namespace — luaL_Reg table VA 0x00b99ff8, 114 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `corpus/mercs2-luacd/src`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("_GuiInternal")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use mercs2_luac::rt::{Function, IntoLuaMulti, Lua, MultiValue, Result as LuaResult, Value};

use crate::attribution::call_handler;
use crate::{Guid, SharedHost};
use super::{Installed, NsBuilder, Required};

/// The Lua side of the HUD's retained-callback registry: the `Function` the script registered plus the
/// context arguments it supplied, keyed by the opaque id `mercs2_ui` holds.
///
/// **Why this exists.** `SetMovieEndCallback` used to go through `record_all`, whose `stringify_arg`
/// maps `Value::Function` → `""`. The closure was destroyed at registration and the resulting tuple was
/// pushed into a Vec nothing drains, so a movie could never report completion — and since
/// `MrxGuiCinematic`'s end callback is what releases `STATE_WAITFORGAME`
/// (`wifmissionflow.lua:44 → MrxState.Exit(STATE_WAITFORGAME, _EndBlockingSequence)`), the whole
/// world-load state machine stalled behind the intro cinematic.
#[derive(Default)]
pub struct HudCallbacks {
    fns: BTreeMap<u32, (Function, Vec<Value>)>,
}

/// Shared handle, published into the Lua app-data exactly as `bindings::event` publishes its
/// `EventManager`.
pub type Cbs = Rc<RefCell<HudCallbacks>>;

/// Drain the widget tree's finished movies and invoke their retained Lua callbacks as
/// `fCallback(unpack(tData))`.
///
/// Called once per tick by the engine's resident pump, mirroring `ScriptHost::fire_*` for the event
/// bus. Errors propagate so a broken handler is visible rather than swallowed.
pub fn pump_hud_callbacks(lua: &Lua, host: &SharedHost, dt: f32) -> LuaResult<()> {
    let Some(cbs) = lua.app_data_ref::<Cbs>().map(|c| c.clone()) else { return Ok(()) };
    let widget_error = |e: mercs2_ui::WidgetError| mercs2_luac::rt::Error::RuntimeError(format!("widget tick: {e}"));
    // The manager's tick `0x006190B0`: the update pass visits the update list one widget at a time, and
    // the script callbacks a widget's tick makes run between one widget and the next; then the activations
    // queued since the last tick are taken. The host has one clock, so the frame clock and the simulation
    // clock are the same `dt` and the game is never paused.
    let has_tree = host.borrow_mut().hud().map(|t| t.update_pass_begin(mercs2_ui::Clock { frame_dt: dt, sim_dt: dt, paused: false })).is_some();
    if has_tree {
        loop {
            let calls = match host.borrow_mut().hud() {
                Some(tree) => tree.update_pass_next().map_err(widget_error)?,
                None => None,
            };
            let Some(calls) = calls else { break };
            for call in calls {
                match call {
                    mercs2_ui::WidgetCall::Complete(id) => {
                        let entry = cbs.borrow_mut().fns.remove(&id);
                        if let Some((f, ctx)) = entry {
                            call_handler(&f, mercs2_luac::rt::MultiValue::from_vec(ctx), "Hud.AnimationComplete");
                        }
                    }
                    mercs2_ui::WidgetCall::Update(id, dt) => {
                        let entry = cbs.borrow().fns.get(&id).cloned();
                        if let Some((f, mut args)) = entry {
                            args.push(Value::Number(dt));
                            call_handler(&f, mercs2_luac::rt::MultiValue::from_vec(args), "Hud.WidgetUpdate");
                        }
                    }
                }
            }
        }
    }
    let fires = match host.borrow_mut().hud() {
        Some(tree) => {
            tree.update_pass_end();
            tree.tick_movies();
            tree.take_movie_end_fires()
        }
        None => Vec::new(),
    };
    for id in fires {
        let entry = cbs.borrow().fns.get(&id).cloned();
        if let Some((f, ctx)) = entry {
            call_handler(&f, mercs2_luac::rt::MultiValue::from_vec(ctx), "Hud.MovieEnd");
        }
    }
    let flash = host.borrow_mut().hud().map(|t| t.take_flash_fires()).unwrap_or_default();
    for (id, param) in flash {
        fire_flash(lua, id, param)?;
    }
    Ok(())
}

/// Run one Flash event handler (`SetFlashEventHandler`) as `fCallback(unpack(tData), sParam)`.
pub fn fire_flash(lua: &Lua, id: u32, param: Option<String>) -> LuaResult<()> {
    let Some(cbs) = lua.app_data_ref::<Cbs>().map(|c| c.clone()) else { return Ok(()) };
    let entry = cbs.borrow().fns.get(&id).cloned();
    if let Some((f, mut args)) = entry {
        if let Some(param) = param {
            args.push(Value::String(lua.create_string(&param)?));
        }
        call_handler(&f, mercs2_luac::rt::MultiValue::from_vec(args), "Hud.Flash");
    }
    Ok(())
}

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
/// Registry row 12 (`0x00DFD508`) names this table **`_GuiInternal`**. It is NOT `Hud`: `Hud` is a
/// Lua global the game's own resident script assigns (`mrxguiinterface.lua:13`, `_G.Hud = HudInterface`),
/// so installing 114 cfuncs under that name squatted on it. Corrected 2026-07-26.
pub const NAMESPACE: &str = "_GuiInternal";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "_GuiInternal";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b99ff8;

/// `[0x00BAC8BC]`, the scale the colour binders put on a `0..255` channel.
const ONE_OVER_255: f32 = f32::from_bits(0x3B80_8081);
/// `[0x00BEAB18]`, π/180: the scale the rotation binders put on degrees.
const DEGREES_TO_RADIANS: f32 = f32::from_bits(0x3C8E_F34D);
/// `[0x00BEAB1C]`, 180/π: the scale `GetImageRotation` puts on the stored radians.
const RADIANS_TO_DEGREES: f32 = f32::from_bits(0x4265_2EEE);
/// `[0x00BEA9C0]`, the scale `GetWidgetColor` puts on the stored channel.
const TIMES_255: f32 = f32::from_bits(0x437F_0000);

/// A widget id argument as a slot index. An absent or negative id names no slot, so the binder answers as
/// it does for an unknown id (`0x005B5874`: nothing).
fn slot(id: Option<i64>) -> u64 {
    id.and_then(|v| u64::try_from(v).ok()).unwrap_or(u64::MAX)
}

/// The widget id the id reader `0x005A0000` takes from argument 1: a handle (the port's ids are numbers), else none.
fn widget_id_arg(args: &MultiValue) -> Option<u64> {
    match (!args.is_empty()).then(|| args.get(0)) {
        Some(Value::Number(n)) if n >= 0.0 => Some(n as u64),
        _ => None,
    }
}

/// Argument `index` (0-based) as the number reader `0x0059F780` reads it; `None` for an absent or unread argument.
fn args_number(args: &MultiValue, index: usize) -> Option<f32> {
    (args.len() > index).then(|| args.get(index)).and_then(|v| number_arg(&v))
}

/// The failure return of the `_GuiInternal` binders: one nil (`0x0085D5D0`, `[top+4] = 0`, `top += 8`, return 1;
/// or `0x004B2A50`).
fn one_nil() -> MultiValue {
    MultiValue::from_vec(vec![Value::Nil])
}

/// A number argument as the exe's number reader (`0x0059F780`) hands it over: a number, or a string Lua coerces.
/// Anything else (nil, a boolean, a table) is "not read" and the binder answers one nil.
fn number_arg(v: &Value) -> Option<f32> {
    match v {
        Value::Number(n) => Some(*n),
        Value::String(s) => s.to_string_lossy().trim().parse::<f64>().ok().map(|n| n as f32),
        _ => None,
    }
}

pub const REQUIRED: &[Required] = &[
    Required { name: "CreateWidget", corpus_calls: 2 },
    Required { name: "DeleteWidget", corpus_calls: 4 },
    Required { name: "SetWidgetLocation", corpus_calls: 6 },
    Required { name: "GetWidgetLocation", corpus_calls: 4 },
    Required { name: "GetWidgetHighlightable", corpus_calls: 0 },
    Required { name: "SetWidgetHighlightable", corpus_calls: 2 },
    Required { name: "SetWidgetCorrectedLocation", corpus_calls: 4 },
    Required { name: "GetWidgetCorrectedLocation", corpus_calls: 4 },
    Required { name: "SetWidgetColor", corpus_calls: 4 },
    Required { name: "GetWidgetColor", corpus_calls: 4 },
    Required { name: "SetWidgetVisible", corpus_calls: 4 },
    Required { name: "GetWidgetVisible", corpus_calls: 2 },
    Required { name: "SetWidgetIgnoresPause", corpus_calls: 2 },
    Required { name: "GetWidgetIgnoresPause", corpus_calls: 2 },
    Required { name: "ActivateWidget", corpus_calls: 4 },
    Required { name: "SetWidgetSleep", corpus_calls: 4 },
    Required { name: "GetWidgetSleep", corpus_calls: 2 },
    Required { name: "PushWidgetToFront", corpus_calls: 4 },
    Required { name: "PushWidgetToBack", corpus_calls: 4 },
    Required { name: "SetWidgetAnchoring", corpus_calls: 2 },
    Required { name: "GetWidgetAnchoring", corpus_calls: 2 },
    Required { name: "InterpolateWidget", corpus_calls: 4 },
    Required { name: "SetWidgetUpdateCallback", corpus_calls: 2 },
    Required { name: "SetWidgetViewport", corpus_calls: 3 },
    Required { name: "GetWidgetViewport", corpus_calls: 1 },
    Required { name: "AddWidgetChild", corpus_calls: 2 },
    Required { name: "SetWidgetChild", corpus_calls: 2 },
    Required { name: "RemoveWidgetChild", corpus_calls: 2 },
    Required { name: "RemoveAllWidgetChildren", corpus_calls: 2 },
    Required { name: "GetWidgetChildren", corpus_calls: 2 },
    Required { name: "SetWidgetFullscreen", corpus_calls: 2 },
    Required { name: "CorrectWidgetForResolution", corpus_calls: 6 },
    Required { name: "SetWidgetUseResolutionCorrection", corpus_calls: 2 },
    Required { name: "SetWidgetUseNewRescale", corpus_calls: 6 },
    Required { name: "GetWidgetHighlightId", corpus_calls: 8 },
    Required { name: "GetWidgetDownId", corpus_calls: 6 },
    Required { name: "CreateImageWidget", corpus_calls: 2 },
    Required { name: "SetImageTexture", corpus_calls: 2 },
    Required { name: "SetImageRotation", corpus_calls: 2 },
    Required { name: "GetImageRotation", corpus_calls: 2 },
    Required { name: "SetImageTextureCoordinates", corpus_calls: 2 },
    Required { name: "GetImageTextureCoordinates", corpus_calls: 4 },
    Required { name: "SetImageTiling", corpus_calls: 4 },
    Required { name: "SetImageTextureTransience", corpus_calls: 6 },
    Required { name: "SetImageClockAnimation", corpus_calls: 2 },
    Required { name: "SetImageClockCallback", corpus_calls: 2 },
    Required { name: "GetImageClockElapsed", corpus_calls: 2 },
    Required { name: "SetImagePieSliceRender", corpus_calls: 4 },
    Required { name: "DisableImagePieSliceRender", corpus_calls: 4 },
    Required { name: "CreateTextWidget", corpus_calls: 2 },
    Required { name: "SetTextText", corpus_calls: 2 },
    Required { name: "GetTextText", corpus_calls: 2 },
    Required { name: "SetTextFont", corpus_calls: 2 },
    Required { name: "SetTextWrapping", corpus_calls: 4 },
    Required { name: "GetTextWrapping", corpus_calls: 0 },
    Required { name: "GetTextWidth", corpus_calls: 4 },
    Required { name: "GetTextHeight", corpus_calls: 2 },
    Required { name: "SetTextJustification", corpus_calls: 2 },
    Required { name: "GetTextJustification", corpus_calls: 2 },
    Required { name: "SetTextScale", corpus_calls: 2 },
    Required { name: "GetTextScale", corpus_calls: 2 },
    Required { name: "SplitText", corpus_calls: 4 },
    Required { name: "AnimateText", corpus_calls: 4 },
    Required { name: "HaltTextAnimation", corpus_calls: 4 },
    Required { name: "MinimapCreate", corpus_calls: 2 },
    Required { name: "MinimapUpdate", corpus_calls: 2 },
    Required { name: "MinimapSetPlayerLocation", corpus_calls: 2 },
    Required { name: "MinimapSetFocusLocation", corpus_calls: 2 },
    Required { name: "MinimapSetRotation", corpus_calls: 2 },
    Required { name: "MinimapSetRange", corpus_calls: 4 },
    Required { name: "SetMinimapOwner", corpus_calls: 4 },
    Required { name: "SetMinimapBorder", corpus_calls: 4 },
    Required { name: "SetMinimapRadius", corpus_calls: 0 },
    Required { name: "MinimapAddObjective", corpus_calls: 4 },
    Required { name: "MinimapAnimateObjectiveSize", corpus_calls: 4 },
    Required { name: "MinimapAnimateObjectiveAlpha", corpus_calls: 4 },
    Required { name: "MinimapAnimateObjectiveSonar", corpus_calls: 4 },
    Required { name: "MinimapUnanimateObjective", corpus_calls: 4 },
    Required { name: "MinimapRemoveObjective", corpus_calls: 2 },
    Required { name: "MinimapDelete", corpus_calls: 2 },
    Required { name: "SetPlayerPDAWidget", corpus_calls: 8 },
    Required { name: "CreateFlashWidget", corpus_calls: 4 },
    Required { name: "SetFlashSwfFile", corpus_calls: 2 },
    Required { name: "SetFlashPlaySpeed", corpus_calls: 4 },
    Required { name: "GetFlashPlaySpeed", corpus_calls: 4 },
    Required { name: "PauseFlash", corpus_calls: 4 },
    Required { name: "PlayFlash", corpus_calls: 4 },
    Required { name: "RestartFlash", corpus_calls: 4 },
    Required { name: "SendFlashInput", corpus_calls: 9 },
    Required { name: "SendFlashLeftAnalogInput", corpus_calls: 4 },
    Required { name: "SendFlashRightAnalogInput", corpus_calls: 4 },
    Required { name: "SetFlashCallback", corpus_calls: 4 },
    Required { name: "CallFlashScriptFunction", corpus_calls: 2 },
    Required { name: "SetFlashPauseMenu", corpus_calls: 2 },
    Required { name: "SetFlashTesselationAllowed", corpus_calls: 4 },
    Required { name: "RemoveFlashPauseMenu", corpus_calls: 2 },
    Required { name: "CreateSpriteWidget", corpus_calls: 2 },
    Required { name: "SetSpriteTexture", corpus_calls: 2 },
    Required { name: "SetSpriteTextureSize", corpus_calls: 2 },
    Required { name: "SetSpriteFrameSize", corpus_calls: 2 },
    Required { name: "AnimateSprite", corpus_calls: 2 },
    Required { name: "HaltSpriteAnimation", corpus_calls: 2 },
    Required { name: "SetSpriteFrame", corpus_calls: 2 },
    Required { name: "CreateMovieWidget", corpus_calls: 4 },
    Required { name: "SetMovieFile", corpus_calls: 2 },
    Required { name: "PlayMovie", corpus_calls: 2 },
    Required { name: "PauseMovie", corpus_calls: 2 },
    Required { name: "StopMovie", corpus_calls: 2 },
    Required { name: "GetMovieCurrentFrameNumber", corpus_calls: 4 },
    Required { name: "SetMovieEndCallback", corpus_calls: 2 },
    Required { name: "RegisterForPdaUpdate", corpus_calls: 4 },
    Required { name: "RemovePdaBlip", corpus_calls: 6 },
    Required { name: "UpdatePdaBlip", corpus_calls: 4 },
    Required { name: "AddPdaMapBlips", corpus_calls: 4 },
];

/// Names backed by a deliberate **faithful no-op** stub: every widget/image/text/minimap/flash/
/// sprite/movie/pda *mutator* (create/set/show/hide/update/animate/play/…). The retail bodies drive
/// the Scaleform GFx HUD overlay; this build renders no GFx HUD yet, so a silent no-op is the
/// faithful behavior — the game's Lua HUD managers (`mrxguiinterface`, `mrxguimanager`) run their
/// control flow unchanged, they simply produce no on-screen overlay. Getters are handled separately
/// in [`install`] (real bodies returning sane defaults so no Lua arithmetic hits `nil`).
const STUB_NAMES: &[&str] = &[
    // --- widget lifecycle / transform / state (mutators) ---
    "CreateWidget",
    "DeleteWidget",
    "SetWidgetLocation",
    "SetWidgetHighlightable",
    "SetWidgetCorrectedLocation",
    "SetWidgetColor",
    "SetWidgetVisible",
    "SetWidgetIgnoresPause",
    "ActivateWidget",
    "SetWidgetSleep",
    "PushWidgetToFront",
    "PushWidgetToBack",
    "SetWidgetAnchoring",
    "SetWidgetUpdateCallback",
    "SetWidgetViewport",
    "AddWidgetChild",
    "SetWidgetChild",
    "RemoveWidgetChild",
    "RemoveAllWidgetChildren",
    "SetWidgetFullscreen",
    "CorrectWidgetForResolution",
    "SetWidgetUseResolutionCorrection",
    "SetWidgetUseNewRescale",
    // --- image widget (mutators) ---
    "CreateImageWidget",
    "SetImageTexture",
    "SetImageRotation",
    "SetImageTextureCoordinates",
    "SetImageTiling",
    "SetImageTextureTransience",
    "SetImageClockAnimation",
    "SetImageClockCallback",
    "SetImagePieSliceRender",
    "DisableImagePieSliceRender",
    // --- text widget (mutators) ---
    "CreateTextWidget",
    "SetTextText",
    "SetTextFont",
    "SetTextWrapping",
    "SetTextJustification",
    "SetTextScale",
    "SplitText",
    "AnimateText",
    "HaltTextAnimation",
    // --- minimap (mutators) ---
    "MinimapCreate",
    "MinimapUpdate",
    "MinimapSetPlayerLocation",
    "MinimapSetFocusLocation",
    "MinimapSetRotation",
    "MinimapSetRange",
    "SetMinimapOwner",
    "SetMinimapBorder",
    "SetMinimapRadius",
    "MinimapAddObjective",
    "MinimapAnimateObjectiveSize",
    "MinimapAnimateObjectiveAlpha",
    "MinimapAnimateObjectiveSonar",
    "MinimapUnanimateObjective",
    "MinimapRemoveObjective",
    "MinimapDelete",
    "SetPlayerPDAWidget",
    // --- flash widget (mutators) ---
    "CreateFlashWidget",
    "SetFlashSwfFile",
    "SetFlashPlaySpeed",
    "PauseFlash",
    "PlayFlash",
    "RestartFlash",
    "SendFlashInput",
    "SendFlashLeftAnalogInput",
    "SendFlashRightAnalogInput",
    "SetFlashCallback",
    "CallFlashScriptFunction",
    "SetFlashPauseMenu",
    "SetFlashTesselationAllowed",
    "RemoveFlashPauseMenu",
    // --- sprite widget (mutators) ---
    "CreateSpriteWidget",
    "SetSpriteTexture",
    "SetSpriteTextureSize",
    "SetSpriteFrameSize",
    "AnimateSprite",
    "HaltSpriteAnimation",
    "SetSpriteFrame",
    // --- movie widget (mutators) ---
    "CreateMovieWidget",
    "SetMovieFile",
    "PlayMovie",
    "PauseMovie",
    "StopMovie",
    // --- PDA blips (mutators) ---
    "RegisterForPdaUpdate",
    "RemovePdaBlip",
    "UpdatePdaBlip",
    "AddPdaMapBlips",
];

/// `GuiSetDialogBoxMode` (`0x0060F110`, mask `0x101FFE`, flag 0) and `GuiSetSupportMenuMode`
/// (`0x0060EF90`, mask `0x7FFFFE`, flag 1), registered into `_G` by the routine at `0x028C10C0`. Each takes
/// at least two arguments: a handle that is a userdata with a non-zero value, then nil or a boolean (nil
/// reads as false). When the handle names a joined player (the exe looks the record up in the player pool
/// and tests its first dword) the install thunk `0x006A2220(bool, mask, 0, flag)` runs and the cfunc answers
/// true; every other path answers false and touches nothing. Full userdata (tag 7) is never minted by this
/// host, so it reads as no handle.
fn install_input_capture(lua: &Lua, host: &SharedHost) -> LuaResult<()> {
    for (name, mask, flag) in [("GuiSetDialogBoxMode", 0x101ffe_u32, false), ("GuiSetSupportMenuMode", 0x7ffffe_u32, true)] {
        let hh = host.clone();
        let f = lua.create_function(move |_, args: MultiValue| {
            let on = match (args.len() > 1).then(|| args.get(1)) {
                Some(Value::Nil) => false,
                Some(Value::Boolean(b)) => b,
                _ => return Ok(false),
            };
            let Some(guid) = Guid::from_value(&args.get(0)).opt() else { return Ok(false) };
            let mut host = hh.borrow_mut();
            let Some(mut world) = host.player_world() else { return Ok(false) };
            if world.roster.by_guid(guid).is_none() {
                return Ok(false);
            }
            world.set_input_capture(on, mask, flag);
            Ok(true)
        })?;
        lua.globals().set(name, f)?;
    }
    Ok(())
}

/// `strncpy(buf, s, 0xFE)` with the last byte zeroed: what `0x5BC8D0` keeps of a blip's texture.
const BLIP_TEXT_MAX: usize = 0xFE;

/// One blip table, or a table of them, as `0x5BC8D0(widget-if-Flash, table, add)` reads it. When element 1 is a table
/// every element that is a table is a blip; otherwise the table holds the 15 fields: 1 name, 2 texture, 3 x, 4 z,
/// 5 rotation, 6-9 strings, 10 a boolean, 11-12 strings, 13-15 booleans (13 is the record's sticky). The store
/// changes at once (`0x60B840` / `0x60BF60`); a Flash widget's movie is then told `AddBlip` (every add) or `UpdateBlip`
/// (an update the store did not take), with the 15 fields, the strings expanded (`0x5BC820`) and the numbers as the
/// floats they were read into (`0x5BCA65`).
fn pda_blips(lua: &Lua, host: &SharedHost, flash: Option<u64>, t: &mercs2_luac::rt::Table, add: bool) -> LuaResult<()> {
    if matches!(t.get::<Value>(1)?, Value::Table(_)) {
        for i in 1..=t.len() {
            if let Value::Table(sub) = t.get::<Value>(i)? {
                pda_blips(lua, host, flash, &sub, add)?;
            }
        }
        return Ok(());
    }
    // The readers' answers for a field of another type are not read (INFERRED: empty text, 0, false).
    let text = |i: usize| -> LuaResult<String> {
        Ok(lua.coerce_string(t.get::<Value>(i)?)?.map(|s| s.to_string_lossy().to_string()).unwrap_or_default())
    };
    let number = |i: usize| -> LuaResult<f32> { Ok(super::pg::lua_number(Some(&t.get::<Value>(i)?)).unwrap_or(0.0)) };
    let boolean = |i: usize| -> LuaResult<bool> { Ok(matches!(t.get::<Value>(i)?, Value::Boolean(true))) };
    let name = text(1)?;
    let full_texture = text(2)?;
    let mut cut = full_texture.len().min(BLIP_TEXT_MAX);
    while !full_texture.is_char_boundary(cut) {
        cut -= 1;
    }
    let texture = full_texture[..cut].to_string();
    let (x, z, rotation) = (number(3)?, number(4)?, number(5)?);
    use mercs2_ui::FlashArg;
    let args = vec![
        FlashArg::Named(name.clone()),
        FlashArg::Named(full_texture),
        FlashArg::Number(x as f64),
        FlashArg::Number(z as f64),
        FlashArg::Number(rotation as f64),
        FlashArg::Named(text(6)?),
        FlashArg::Named(text(7)?),
        FlashArg::Named(text(8)?),
        FlashArg::Named(text(9)?),
        FlashArg::Bool(boolean(10)?),
        FlashArg::Named(text(11)?),
        FlashArg::Named(text(12)?),
        FlashArg::Bool(boolean(13)?),
        FlashArg::Bool(boolean(14)?),
        FlashArg::Bool(boolean(15)?),
    ];
    let fields = mercs2_ui::PdaBlipFields { name, texture, x, z, rotation, sticky: boolean(13)? };
    let mut g = host.borrow_mut();
    let Some(tree) = g.hud() else { return Ok(()) };
    let invoke = if add {
        // `0x5BCC35`: a `marker_mc` blip is not stored; its `AddBlip` still goes.
        if !fields.texture.eq_ignore_ascii_case(mercs2_ui::pda_map::MARKER_TEXTURE) {
            tree.pda_map().add(&fields);
        }
        Some("AddBlip")
    } else {
        (!tree.pda_map().update(&fields)).then_some("UpdateBlip")
    };
    if let (Some(widget), Some(name)) = (flash, invoke) {
        tree.request_flash(widget, mercs2_ui::FlashRequest::Invoke { name: name.into(), args });
    }
    Ok(())
}

/// The widget a PDA binding's first argument names, and whether it is a Flash one (`0x5BCECB..0x5BCEFB`). `Err` names
/// an id that resolves to no widget: retail reads `[0 + 0x10]` there and stops.
fn pda_widget(host: &SharedHost, id: i64, binding: &str, at: &str) -> Result<(u64, bool), ()> {
    let mut g = host.borrow_mut();
    match g.hud_ref().and_then(|t| u64::try_from(id).ok().and_then(|id| t.get(id).map(|w| (id, w.flash.is_some())))) {
        Some(found) => Ok(found),
        None => {
            g.log("hud", &format!("{binding}({id}): no widget has that id; retail reads [0+0x10] at {at} and crashes (retail defect)"));
            Err(())
        }
    }
}

/// The Minimap objective bindings `0x5B96E0` (add), `0x5B9A10` (size), `0x5B9C80` (alpha), `0x5B9E90` (sonar), `0x5BA1E0`
/// (unanimate) and `0x5BA360` (remove), on [`mercs2_ui::objectives`]. Each answers nothing, or one nil when the id
/// (`0x5A0000`) names no widget or a required argument does not read (`0x4B2A50`); a widget that is not a Minimap
/// (type 3) is the same nil. The readers: a name is hashed (`0x59FB00`: a string or a number's text, a hash of 0 fails),
/// a number (`0x59F780`), a vector three numbers (`0x59FC30`), a flag a boolean or nil as false (`0x59F6D0`), a guid a
/// light userdata (`0x5A0100`); an optional one that does not read takes its default and is passed over.
fn install_minimap_objectives(lua: &Lua, b: &mut NsBuilder, host: &SharedHost) -> LuaResult<()> {
    use mercs2_ui::objectives::{AlphaAnim, Anim, AnimKind, ObjectiveArgs, SizeAnim, SonarAnim, SonarArgs};
    use super::pg::lua_number;
    struct Args {
        v: MultiValue,
    }
    impl Args {
        fn at(&self, i: usize) -> Option<Value> {
            (i < self.v.len()).then(|| self.v.get(i))
        }
        fn number(&self, i: usize) -> Option<f32> {
            lua_number(self.at(i).as_ref())
        }
        fn name(&self, lua: &Lua, i: usize) -> LuaResult<Option<u32>> {
            let Some(v) = self.at(i) else { return Ok(None) };
            Ok(lua.coerce_string(v)?.map(|s| mercs2_formats::hash::pandemic_hash_m2_bytes(&s.as_bytes())).filter(|&h| h != 0))
        }
        fn flag(&self, i: usize) -> Option<bool> {
            match self.at(i)? {
                Value::Boolean(b) => Some(b),
                Value::Nil => Some(false),
                _ => None,
            }
        }
        fn vector(&self, i: usize) -> Option<[f32; 3]> {
            Some([self.number(i)?, self.number(i + 1)?, self.number(i + 2)?])
        }
        /// `0x5B9805..0x5B987F`: each channel clamped to 0..255 (`[0xBEA9C0]`) and truncated, alpha 0xFF; not read, white.
        fn colour(&self, i: usize) -> u32 {
            match self.vector(i) {
                Some(c) => {
                    let [r, g, b] = c.map(|v| v.clamp(0.0, 255.0) as u32);
                    0xFF00_0000 | (b << 16) | (g << 8) | r
                }
                None => 0xFFFF_FFFF,
            }
        }
    }
    let nil = || MultiValue::from_vec(vec![Value::Nil]);
    // The id and the widget it names, when that is a Minimap.
    let minimap = |hh: &SharedHost, args: &Args| -> Option<u64> {
        let Some(Value::Number(n)) = args.at(0) else { return None };
        let id = u64::try_from(n as i64).ok()?;
        hh.borrow().hud_ref().and_then(|t| t.get(id)).and_then(|w| w.minimap.as_ref()).map(|_| id)
    };
    // `0x5B96E0` → `0x620830(widget, name, x, y, z, colour, w, h, texture, guid, sticky, rotate, oriented, layer)`.
    let hh = host.clone();
    b.real("MinimapAddObjective", lua.create_function(move |lua, v: MultiValue| {
        let args = Args { v };
        let Some(id) = minimap(&hh, &args) else { return Ok(nil()) };
        let (Some(name), Some(pos)) = (args.name(lua, 1)?, args.vector(2)) else { return Ok(nil()) };
        let guid = match args.at(8) {
            Some(g @ Value::LightUserData(_)) => Guid::from_value(&g).raw(),
            _ => 0,
        };
        // `0x5B98F3`: the texture's name, else a light userdata's own value (`0x5AE130`), else none.
        let texture = match (args.name(lua, 11)?, args.at(11)) {
            (Some(h), _) => h,
            (None, Some(Value::LightUserData(ud))) => u32::try_from(ud.0 as usize).map_err(|_| {
                mercs2_luac::rt::Error::RuntimeError(format!("MinimapAddObjective: the light userdata {:p} does not fit 0x5AE130's 32-bit read", ud.0))
            })?,
            _ => 0,
        };
        let a = ObjectiveArgs {
            name,
            pos,
            colour: args.colour(5),
            size: [args.number(9).unwrap_or(3.0), args.number(10).unwrap_or(3.0)],
            texture,
            guid,
            sticky: args.flag(12).unwrap_or(true),
            rotate: args.flag(13).unwrap_or(false),
            oriented: args.flag(14).unwrap_or(false),
            layer: args.number(15).map_or(7, |n| n as i32),
        };
        let at = if guid != 0 { hh.borrow().minimap_objective_place(guid) } else { None };
        if let Some(t) = hh.borrow_mut().hud() {
            t.minimap_objectives(id, |o, project| o.add(&a, &|_| at, project));
        }
        Ok(MultiValue::new())
    })?)?;
    // The three animations: the node by name (`0x620EB0`), its animation of the same kind ended (`0x61F440`), and the
    // new one put at the head of its list.
    for (name, kind) in [("MinimapAnimateObjectiveSize", 0u32), ("MinimapAnimateObjectiveAlpha", 1), ("MinimapAnimateObjectiveSonar", 2)] {
        let hh = host.clone();
        b.real(name, lua.create_function(move |lua, v: MultiValue| {
            let args = Args { v };
            let Some(id) = minimap(&hh, &args) else { return Ok(nil()) };
            let Some(objective) = args.name(lua, 1)? else { return Ok(nil()) };
            let Some(duration) = args.number(2) else { return Ok(nil()) };
            // `0x5B9A10`: min w, min h, max w, max h, then one-way (false), speeds (`[0xB9C174]` = 10).
            // `0x5B9C80`: min, max, then one-way (false), speed (`[0xBBB99C]` = 0.5).
            // `0x5B9E90`: texture, total, visible, min, max, delay, alpha at min, alpha at max, then growth
            // (`[0xDFDB60]`), colour (white).
            enum New {
                Size([f32; 2], [f32; 2], bool, [f32; 2]),
                Alpha(f32, f32, bool, f32),
                Sonar(SonarArgs),
            }
            let new = match kind {
                0 => {
                    let (Some(w0), Some(h0), Some(w1), Some(h1)) = (args.number(3), args.number(4), args.number(5), args.number(6)) else { return Ok(nil()) };
                    New::Size([w0, h0], [w1, h1], args.flag(7).unwrap_or(false), [args.number(8).unwrap_or(10.0), args.number(9).unwrap_or(10.0)])
                }
                1 => {
                    let (Some(a0), Some(a1)) = (args.number(3), args.number(4)) else { return Ok(nil()) };
                    New::Alpha(a0, a1, args.flag(5).unwrap_or(false), args.number(6).unwrap_or(0.5))
                }
                _ => {
                    let Some(texture) = args.name(lua, 3)? else { return Ok(nil()) };
                    let n: Vec<f32> = match (4..11).map(|i| args.number(i)).collect::<Option<Vec<f32>>>() {
                        Some(n) => n,
                        None => return Ok(nil()),
                    };
                    // `[0xDFDB60]` = 6.0 in the file's .data and in the vz and mid-mission dumps (`ws-pda5/p5_dfdb60.txt`).
                    let grow = args.number(11).unwrap_or(6.0);
                    New::Sonar(SonarArgs {
                        texture,
                        total: n[0] as i32,
                        visible: n[1] as i32,
                        min: n[2],
                        max: n[3],
                        delay: n[4],
                        alpha_at_min: n[5],
                        alpha_at_max: n[6],
                        grow,
                        colour: args.colour(12),
                    })
                }
            };
            if let Some(t) = hh.borrow_mut().hud() {
                t.minimap_objectives(id, |o, _| {
                    let Some(node) = o.find_mut(objective) else { return };
                    node.end_anims_of(kind);
                    let kind = match new {
                        New::Size(min, max, one_way, speed) => AnimKind::Size(SizeAnim::new(node.size, min, max, one_way, speed)),
                        New::Alpha(min, max, one_way, speed) => AnimKind::Alpha(AlphaAnim::new(node.colour, min, max, one_way, speed)),
                        New::Sonar(s) => AnimKind::Sonar(SonarAnim::new(s)),
                    };
                    node.anims.insert(0, Anim { duration, kind });
                });
            }
            Ok(MultiValue::new())
        })?)?;
    }
    // `0x5BA1E0`: the kind by `_stricmp` with `size`, `alpha`, `sonar` (`0x61F440`) or `all` (`0x61F410`); another
    // word does nothing. The kind is read by `0x59FA40` (a string or a number's text).
    let hh = host.clone();
    b.real("MinimapUnanimateObjective", lua.create_function(move |lua, v: MultiValue| {
        let args = Args { v };
        let Some(id) = minimap(&hh, &args) else { return Ok(nil()) };
        let Some(objective) = args.name(lua, 1)? else { return Ok(nil()) };
        let Some(word) = args.at(2).map(|v| lua.coerce_string(v)).transpose()?.flatten() else { return Ok(nil()) };
        let word = String::from_utf8_lossy(&word.as_bytes()).to_ascii_lowercase();
        if let Some(t) = hh.borrow_mut().hud() {
            t.minimap_objectives(id, |o, _| {
                let Some(node) = o.find_mut(objective) else { return };
                match word.as_str() {
                    "size" => node.end_anims_of(0),
                    "alpha" => node.end_anims_of(1),
                    "sonar" => node.end_anims_of(2),
                    "all" => node.end_all_anims(),
                    _ => {}
                }
            });
        }
        Ok(MultiValue::new())
    })?)?;
    // `0x5BA360` → `0x620E60`: the node is marked; the merge `0x620710` frees it.
    let hh = host.clone();
    b.real("MinimapRemoveObjective", lua.create_function(move |lua, v: MultiValue| {
        let args = Args { v };
        let Some(id) = minimap(&hh, &args) else { return Ok(nil()) };
        let Some(objective) = args.name(lua, 1)? else { return Ok(nil()) };
        if let Some(t) = hh.borrow_mut().hud() {
            t.minimap_objectives(id, |o, _| o.remove(objective));
        }
        Ok(MultiValue::new())
    })?)?;
    Ok(())
}

/// The PDA map's bindings: `AddPdaMapBlips` (`0x5BCE70`, body `0x2470290`), `UpdatePdaBlip` (`0x5BCF90`),
/// `RemovePdaBlip` (`0x5BD0C0`) and `RegisterForPdaUpdate` (`0x5BC730`), on the store `WidgetTree` holds.
fn install_pda_map(lua: &Lua, b: &mut NsBuilder, host: &SharedHost) -> LuaResult<()> {
    let nil = || MultiValue::from_vec(vec![Value::Nil]);
    let id_of = |args: &MultiValue| match (!args.is_empty()).then(|| args.get(0)) {
        Some(Value::Number(n)) => Some(n as i64),
        _ => None,
    };
    let hh = host.clone();
    // `0x5BC730`: the id (`0x5A0000`) and the flag (`0x59F6D0`, nil reads false) or one nil; an id that names no widget is
    // the binder's error (`0x4B2A50`, one nil). True registers (`0x60CD90`), false unregisters (`0x60CCF0`).
    b.real("RegisterForPdaUpdate", lua.create_function(move |_, args: MultiValue| {
        let Some(id) = id_of(&args) else { return Ok(nil()) };
        let on = match (args.len() > 1).then(|| args.get(1)) {
            Some(Value::Boolean(b)) => b,
            Some(Value::Nil) => false,
            _ => return Ok(nil()),
        };
        let mut g = hh.borrow_mut();
        let known = g.hud_ref().is_some_and(|t| u64::try_from(id).ok().is_some_and(|id| t.get(id).is_some()));
        if !known {
            g.log("hud", &format!("RegisterForPdaUpdate({id}): no widget has that id (0x5BC7DF -> 0x4B2A50)"));
            return Ok(nil());
        }
        if let Some(tree) = g.hud() {
            if on {
                tree.pda_map().register(id as u64);
            } else {
                tree.pda_map().unregister();
            }
        }
        Ok(MultiValue::new())
    })?)?;
    for (name, add) in [("AddPdaMapBlips", true), ("UpdatePdaBlip", false)] {
        let hh = host.clone();
        // An id (`0x5A0000`) or one nil; fewer than two arguments or a second that is not a table does nothing.
        b.real(name, lua.create_function(move |lua, args: MultiValue| {
            let Some(id) = id_of(&args) else { return Ok(nil()) };
            let Ok((widget, is_flash)) = pda_widget(&hh, id, name, if add { "0x5BCEEF" } else { "0x5BD00F" }) else { return Ok(MultiValue::new()) };
            let Some(Value::Table(t)) = (args.len() > 1).then(|| args.get(1)) else { return Ok(MultiValue::new()) };
            let flash = is_flash.then_some(widget);
            if !add {
                pda_blips(lua, &hh, flash, &t, false)?;
                return Ok(MultiValue::new());
            }
            // `0x2470290`: each element that is a table is a blip; a table of one element that is not a table is itself
            // the blip (`0x24702CB`, `[0x2460290]` = 1 in the capture, then `0x247031A`).
            let n = t.len();
            if n == 1 && !matches!(t.get::<Value>(1)?, Value::Table(_)) {
                pda_blips(lua, &hh, flash, &t, true)?;
                return Ok(MultiValue::new());
            }
            for i in 1..=n {
                if let Value::Table(sub) = t.get::<Value>(i)? {
                    pda_blips(lua, &hh, flash, &sub, true)?;
                }
            }
            Ok(MultiValue::new())
        })?)?;
    }
    let hh = host.clone();
    // `0x5BD0C0`: the id or one nil; the name (`0x59FA40`) or one nil; the first record of that name goes (`0x60BFF0`), and
    // a Flash widget's movie is told `RemoveBlip(name)`.
    b.real("RemovePdaBlip", lua.create_function(move |lua, args: MultiValue| {
        let Some(id) = id_of(&args) else { return Ok(nil()) };
        let Ok((widget, is_flash)) = pda_widget(&hh, id, "RemovePdaBlip", "0x5BD139") else { return Ok(MultiValue::new()) };
        let name = match (args.len() > 1).then(|| args.get(1)).map(|v| lua.coerce_string(v)).transpose()?.flatten() {
            Some(s) => s.to_string_lossy().to_string(),
            None => return Ok(nil()),
        };
        let mut g = hh.borrow_mut();
        if let Some(tree) = g.hud() {
            tree.pda_map().remove(&name);
            if is_flash {
                tree.request_flash(widget, mercs2_ui::FlashRequest::Invoke { name: "RemoveBlip".into(), args: vec![mercs2_ui::FlashArg::Named(name)] });
            }
        }
        Ok(MultiValue::new())
    })?)?;
    Ok(())
}

/// HUD binding surface, wired to the retained-mode `mercs2_ui::WidgetTree` on the host (via the
/// `EngineHost::hud`/`hud_ref` seam). Every widget/image/text/sprite/movie/flash/minimap node is real
/// scene-graph state: create mints a handle, the mutators write the node's fields, and the getters read
/// them back (`Set*`→`Get*` round-trip). The GFx rasterization of the tree is a separate render pass;
/// the render/callback/animation-only cfuncs (callbacks, interpolation, pie-slice) stay
/// faithful no-ops until that pass + the input/anim seams exist (see burn-down).
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;
    use mercs2_ui::WidgetKind;

    // The retained-callback table, published as app-data so `pump_hud_callbacks` can find it — the same
    // mechanism `bindings::event` uses for `EventManager`.
    let cbs: Cbs = Rc::new(RefCell::new(HudCallbacks::default()));
    lua.set_app_data(cbs.clone());

    // # Why a widget id is `i64` here and not a [`Guid`]
    //
    // Every *other* handle on this surface converted to lightuserdata (see [`crate::guid`]), but the
    // widget id did not, because two shipped call sites say it is a number in retail:
    // `mrxguidialogbox.lua:331-333` does `local nId = _GuiInternal.GetWidgetHighlightId()` and then
    // branches on `if nId ~= 0 then` before comparing `nId` against `oOption.BasicData.uId`; and
    // `mrxguipda.lua:111,151` clears the PDA widget with the literal `_GuiInternal.SetPlayerPDAWidget
    // (oPda:GetOwner(), 0)`. A lightuserdata is truthy and never equal to `0`, so both of those would
    // be wrong. Nothing in the corpus type-checks a widget id as `"userdata"` either — the 114
    // `"userdata"` comparisons are on player/object/viewport handles and texture names.
    //
    // The ids are still used as table keys (`WidgetIdIndex[uId]`, `mrxguibase.lua:407/891/1443`),
    // which integers satisfy. **`GetWidgetChildren` must keep returning the same type it takes**, or
    // that index lookup misses.
    //
    // The **viewport** id likewise stays `i64`, matching `Player.GetViewportId` (`player.rs`), whose
    // `-1` = "not joined" is a value the shipped code reads rather than a miss. `mrxguibase.lua:137`
    // does check `"userdata" ~= type(uViewportId)`, but only past an `if not Net.IsMultiplayer() then
    // return true` early-out, so it is unreachable on a single-player boot — not enough to overrule
    // the `-1` contract. Confirm-live if a multiplayer session is ever brought up.
    //
    // create(kind) → handle; single-value setter on a widget field; getter reading a widget field.
    macro_rules! create {
        ($name:literal, $kind:expr) => {{
            let hh = host.clone();
            b.real($name, lua.create_function(move |_, _: MultiValue| {
                Ok(hh.borrow_mut().hud().map(|t| t.create($kind) as i64).unwrap_or(0))
            })?)?;
        }};
    }
    macro_rules! wset {
        ($name:literal, $t:ty, |$wd:ident, $v:ident| $body:block) => {{
            let hh = host.clone();
            b.real($name, lua.create_function(move |_, (wid, $v): (i64, $t)| {
                if let Some(tree) = hh.borrow_mut().hud() {
                    if let Some($wd) = tree.get_mut(wid as u64) { $body }
                }
                Ok(())
            })?)?;
        }};
    }
    // Every getter binder (`0x005B5xxx`..`0x005BC570`): an absent id, an unknown id or a widget of the wrong type
    // (the body answers `None`) pushes one nil (`0x0085D5D0` then `[top+4]=0`, or `0x004B2A50`); there is no default.
    macro_rules! wget {
        ($name:literal, |$wd:ident| $body:expr) => {{
            let hh = host.clone();
            b.real($name, lua.create_function(move |lua, args: MultiValue| {
                let found = widget_id_arg(&args).and_then(|id| hh.borrow().hud_ref().and_then(|t| t.get(id)).and_then(|$wd| $body));
                match found {
                    Some(v) => v.into_lua_multi(lua),
                    None => Ok(MultiValue::from_vec(vec![Value::Nil])),
                }
            })?)?;
        }};
    }

    // --- widget lifecycle ---
    create!("CreateWidget", WidgetKind::Container);
    create!("CreateImageWidget", WidgetKind::Image);
    create!("CreateTextWidget", WidgetKind::Text);
    create!("CreateSpriteWidget", WidgetKind::Sprite);
    create!("CreateMovieWidget", WidgetKind::Movie);
    create!("CreateFlashWidget", WidgetKind::Flash);
    // `MinimapCreate(x, y, radius, texture, texW, texH, hAnchor, vAnchor, worldXMin, worldXMax, worldZMin,
    // worldZMax)` (`0x5B8CB0`, `mrxguibase.lua:1440`): the constructor `0x61F720` recentres the widget on
    // `(x, y)`, sets its radius (`0x61FBD0`) and keeps the four world numbers; `SetUpMinimap` passes
    // `x1 + radius, y1 + radius, radius` (`mrxguibase.lua:1727`). Every number is required by the exe's
    // readers (`0x59F780`): a missing one is the call's error return and no widget is made (`0x4B2A50`).
    {
        let hh = host.clone();
        b.real("MinimapCreate", lua.create_function(move |_, args: (Option<f32>, Option<f32>, Option<f32>, Value, Option<f32>, Option<f32>, Value, Value, Option<f32>, Option<f32>, Option<f32>, Option<f32>)| {
            let (Some(x), Some(y), Some(radius), _, Some(_), Some(_), _, _, Some(x0), Some(x1), Some(z0), Some(z1)) = args else { return Ok(0i64) };
            Ok(hh.borrow_mut().hud().map(|t| {
                let id = t.create(WidgetKind::Minimap);
                if let Err(e) = t.minimap_construct(id, x, y, radius, [x0, x1, z0, z1]) {
                    println!("[hud] MinimapCreate widget {id}: the rect could not be placed: {e:?}");
                }
                id as i64
            }).unwrap_or(0))
        })?)?;
    }
    let hh = host.clone();
    b.real("DeleteWidget", lua.create_function(move |_, wid: Option<i64>| {
        if let Some(t) = hh.borrow_mut().hud() { t.delete(slot(wid)); }
        Ok(())
    })?)?;
    // `MinimapDelete` (`0x5BA430`): the widget table entry of a Minimap widget (`[widget+0x10] == 3`) is unlinked
    // (`0x618CF0`) and the widget deleted through its virtual destructor; an absent id, an unknown id or another
    // widget type answers one nil and deletes nothing.
    let hh = host.clone();
    b.real("MinimapDelete", lua.create_function(move |_, args: MultiValue| {
        let mut host = hh.borrow_mut();
        let Some(id) = widget_id_arg(&args) else { return Ok(one_nil()) };
        let Some(t) = host.hud() else { return Ok(one_nil()) };
        if !t.get_mut(id).is_some_and(|w| w.minimap.is_some()) {
            return Ok(one_nil());
        }
        t.delete(id);
        Ok(MultiValue::new())
    })?)?;

    // --- widget transform / state ---
    let hh = host.clone();
    // A widget location is a RECT `[x1, y1, x2, y2]`, and `Widget:GetLocation()` destructures four
    // values back out (`mrxguibase.lua:759`).
    //
    // `FUN_005B4FA0` (`https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/hud_widget_code_map.md` §3.2) reads the current rect, then
    // each of the four coordinates through `FUN_0059F780` (`lua_isnumber`, then `lua_tonumber`): one
    // that is not a number keeps the current value. Given `x1` and `y1` and neither far corner, it
    // moves the widget (vtbl `+0x14`, `0x00627270`: the offset is added to all four, so the size is
    // kept), as `MrxGuiLoadScreen.InitSaveIcon`'s `oText:SetLocation(128, 68)` does; any other mix
    // sets the whole rect (vtbl `+0x10`, `0x00627360`), as `MrxGuiHudFactionGauge`'s
    // `SetLocation(nX2, nil, nX2, nil)` does. The trailing "resize children" flag is read by
    // `FUN_0059F6D0` and is true when absent (`0x005B513C`); it is the recursion argument of both calls.
    b.real("SetWidgetLocation", lua.create_function(move |_, (wid, x1, y1, x2, y2, resize): (i64, Value, Value, Value, Value, Option<bool>)| {
        let args = [&x1, &y1, &x2, &y2].map(|v| super::pg::lua_number(Some(v)));
        let resize = resize.unwrap_or(true);
        let mut host = hh.borrow_mut();
        let Some(t) = host.hud() else { return Ok(()) };
        let Some(w) = t.get(wid as u64) else { return Ok(()) };
        let current = w.location;
        let done = match args {
            [Some(x), Some(y), None, None] => t.move_to(wid as u64, [x, y], resize),
            _ => t.set_rect(wid as u64, std::array::from_fn(|i| args[i].unwrap_or(current[i])), resize),
        };
        done.map_err(|e| mercs2_luac::rt::Error::RuntimeError(format!("SetWidgetLocation: {e}")))
    })?)?;
    let hh = host.clone();
    b.real("SetWidgetCorrectedLocation", lua.create_function(move |_, (wid, x1, y1, x2, y2): (i64, f32, f32, Option<f32>, Option<f32>)| {
        if let Some(t) = hh.borrow_mut().hud() { if let Some(w) = t.get_mut(wid as u64) { w.corrected_location = [x1, y1, x2.unwrap_or(x1), y2.unwrap_or(y1)]; } }
        Ok(())
    })?)?;
    let hh = host.clone();
    // `0x005B5560`: an absent channel is −255 (`[0x00BEB2E4]`); every channel is multiplied by 1/255
    // (`[0x00BAC8BC]`); vtable `+0x48` runs only when at least one channel was given, with the
    // propagate flag (`0x0059F6D0`, true when absent).
    b.real("SetWidgetColor", lua.create_function(move |_, (wid, r, g, bl, a, propagate): (Option<i64>, Option<f32>, Option<f32>, Option<f32>, Option<f32>, Option<bool>)| {
        if r.is_none() && g.is_none() && bl.is_none() && a.is_none() {
            return Ok(());
        }
        let channel = |v: Option<f32>| v.unwrap_or(-255.0) * ONE_OVER_255;
        let rgba = [channel(r), channel(g), channel(bl), channel(a)];
        let mut host = hh.borrow_mut();
        let Some(t) = host.hud() else { return Ok(()) };
        if t.get(slot(wid)).is_none() {
            return Ok(());
        }
        t.set_color(slot(wid), rgba, propagate.unwrap_or(true))
            .map_err(|e| mercs2_luac::rt::Error::RuntimeError(format!("SetWidgetColor: {e}")))
    })?)?;
    // `0x005B5B50` → `0x00618DD0`; the id is read raw and the manager checks it.
    let hh = host.clone();
    // The id reader `0x005A0000` and the boolean reader `0x0059F6D0` answer 0 for an absent argument (the
    // argument index is past the stack top) and for a value of the wrong type (the boolean reader takes
    // a boolean or nil; nil reads as false); the binder then pushes nil and calls nothing
    // (`0x005B5B80`, `0x005B5BBA`). An explicit nil boolean activates with false.
    b.real("ActivateWidget", lua.create_function(move |_, args: MultiValue| {
        let id = match (args.len() > 0).then(|| args.get(0)) {
            Some(Value::Number(n)) => Some(n as i64),
            _ => None,
        };
        let on = match (args.len() > 1).then(|| args.get(1)) {
            Some(Value::Boolean(b)) => Some(b),
            Some(Value::Nil) => Some(false),
            _ => None,
        };
        let (Some(id), Some(on)) = (id, on) else {
            return Ok(MultiValue::from_vec(vec![Value::Nil]));
        };
        let mut host = hh.borrow_mut();
        let Some(t) = host.hud() else { return Ok(MultiValue::new()) };
        if t.get(slot(Some(id))).is_none() {
            return Ok(MultiValue::new());
        }
        t.activate(slot(Some(id)), on)
            .map_err(|e| mercs2_luac::rt::Error::RuntimeError(format!("ActivateWidget: {e}")))?;
        Ok(MultiValue::new())
    })?)?;
    // The flag goes down the widget's subtree (`WidgetTree::set_visible`).
    let hh = host.clone();
    b.real("SetWidgetVisible", lua.create_function(move |_, (wid, visible): (i64, bool)| {
        if let Some(tree) = hh.borrow_mut().hud() {
            tree.set_visible(wid as u64, visible);
        }
        Ok(())
    })?)?;
    wset!("SetWidgetIgnoresPause", bool, |w, v| { w.ignores_pause = v; });
    {
        let hh = host.clone();
        b.real("SetWidgetSleep", lua.create_function(move |_, (wid, sleep): (i64, bool)| {
            if let Some(tree) = hh.borrow_mut().hud() {
                tree.set_sleep(wid as u64, sleep);
            }
            Ok(())
        })?)?;
    }
    wset!("SetWidgetHighlightable", bool, |w, v| { w.highlightable = v; });
    // `Widget:SetAnchoring` passes both axes (`mrxguibase.lua:808`). `0x005B5E70`: below −0.5 is
    // left/top, above 0.5 right/bottom, anything else centre; a missing axis keeps its value.
    let hh = host.clone();
    b.real("SetWidgetAnchoring", lua.create_function(move |_, (wid, h, v): (i64, Option<f32>, Option<f32>)| {
        // Horizontal: below −0.5 → 0 (left), above 0.5 → 1 (right), else 2 (centre); vertical: 3, 4, 2.
        let side = |n: f32, low: u32, high: u32| if n < -0.5 { low } else if n > 0.5 { high } else { 2 };
        let (h, v) = (h.map(|n| side(n, 0, 1)), v.map(|n| side(n, 3, 4)));
        let mut host = hh.borrow_mut();
        let Some(t) = host.hud() else { return Ok(()) };
        if t.get(wid as u64).is_none() {
            return Ok(());
        }
        t.set_anchoring(wid as u64, h, v)
            .map_err(|e| mercs2_luac::rt::Error::RuntimeError(format!("SetWidgetAnchoring: {e}")))
    })?)?;
    // `0x005B6D70`: the rescale core on the widget (vtbl `+0x5C`).
    let hh = host.clone();
    // An absent or unknown id answers one nil (`0x005B6D70`, `0x0085D5D0` then `[top+4]=0`); a found widget answers nothing.
    b.real("CorrectWidgetForResolution", lua.create_function(move |_, wid: Option<i64>| {
        let mut host = hh.borrow_mut();
        let Some(t) = host.hud() else { return Ok(MultiValue::new()) };
        let wid = slot(wid);
        if t.get(wid).is_none() {
            return Ok(one_nil());
        }
        t.correct_for_resolution(wid)
            .map_err(|e| mercs2_luac::rt::Error::RuntimeError(format!("CorrectWidgetForResolution: {e}")))?;
        Ok(MultiValue::new())
    })?)?;
    // `0x005B6E10` takes a boolean and raises without one.
    wset!("SetWidgetUseResolutionCorrection", bool, |w, v| { w.use_resolution_correction = v; });
    // `0x005B6EE0` takes a boolean, as the resolution-correction setter does, and `0x00627C00` writes it
    // down the whole child subtree; nothing is recomputed.
    let hh = host.clone();
    b.real("SetWidgetUseNewRescale", lua.create_function(move |_, (wid, on): (i64, bool)| {
        if let Some(t) = hh.borrow_mut().hud() { t.set_use_new_rescale(wid as u64, on); }
        Ok(())
    })?)?;
    wset!("SetWidgetViewport", i64, |w, v| { w.viewport = v as i32; });
    let hh = host.clone();
    // `0x005B6BC0`: an absent or unknown id answers one nil. A boolean (the reader `0x0059F6D0` also takes
    // nil, as false) goes to `set_fullscreen_flag`. Otherwise the argument must be a string or a number
    // (reader `0x0059FA40`; anything else answers one nil, `0x004B2A50`), and the first letter lower-cased
    // picks the mode: f (1), l (2), o (0), p (3); any other letter, or a number, does nothing.
    b.real("SetWidgetFullscreen", lua.create_function(move |_, args: MultiValue| {
        use mercs2_ui::Fullscreen;
        let nil = || Ok(MultiValue::from_vec(vec![Value::Nil]));
        let id = match (args.len() > 0).then(|| args.get(0)) {
            Some(Value::Number(n)) if n >= 0.0 => n as u64,
            _ => return nil(),
        };
        let mut host = hh.borrow_mut();
        let Some(t) = host.hud() else { return Ok(MultiValue::new()) };
        if t.get(id).is_none() {
            return nil();
        }
        let done = match (args.len() > 1).then(|| args.get(1)) {
            Some(Value::Boolean(on)) => t.set_fullscreen_flag(id, on),
            Some(Value::Nil) => t.set_fullscreen_flag(id, false),
            Some(Value::String(s)) => {
                let mode = match s.to_string_lossy().bytes().next().map(|c| c.to_ascii_lowercase()) {
                    Some(b'f') => Fullscreen::On,
                    Some(b'l') => Fullscreen::Letterbox,
                    Some(b'o') => Fullscreen::Off,
                    Some(b'p') => Fullscreen::PanAndScan,
                    _ => return Ok(MultiValue::new()),
                };
                t.set_fullscreen(id, mode)
            }
            Some(Value::Number(_)) => return Ok(MultiValue::new()),
            _ => return nil(),
        };
        done.map_err(|e| mercs2_luac::rt::Error::RuntimeError(format!("SetWidgetFullscreen: {e}")))?;
        Ok(MultiValue::new())
    })?)?;

    // --- tree / z-order ---
    for (name, front) in [("PushWidgetToFront", true), ("PushWidgetToBack", false)] {
        let hh = host.clone();
        b.real(name, lua.create_function(move |_, wid: Option<i64>| {
            if let Some(t) = hh.borrow_mut().hud() { if front { t.push_to_front(slot(wid)) } else { t.push_to_back(slot(wid)) } }
            Ok(())
        })?)?;
    }
    for name in ["AddWidgetChild", "SetWidgetChild"] {
        let hh = host.clone();
        b.real(name, lua.create_function(move |_, (parent, child): (Option<i64>, i64)| {
            if let Some(t) = hh.borrow_mut().hud() { t.add_child(slot(parent), child as u64); }
            Ok(())
        })?)?;
    }
    let hh = host.clone();
    b.real("RemoveWidgetChild", lua.create_function(move |_, (parent, child): (Option<i64>, i64)| {
        if let Some(t) = hh.borrow_mut().hud() { t.remove_child(slot(parent), child as u64); }
        Ok(())
    })?)?;
    let hh = host.clone();
    b.real("RemoveAllWidgetChildren", lua.create_function(move |_, parent: Option<i64>| {
        if let Some(t) = hh.borrow_mut().hud() { t.remove_all_children(slot(parent)); }
        Ok(())
    })?)?;

    // --- image widget ---
    // `0x005B7110`: arg 2 is read by `0x0059FB00` first: a string, or a number as its `%.14g` text
    // (`0x00634470`, `luaV_tostring` `0x00865B30`), hashed by `Hash_String` `0x00824270`; a hash of 0 (an
    // empty string) fails that read. Then by `0x005AE130` (`[0x0245DB14]` = `0x028BA000` -> `0x005A0000`):
    // a light userdata's own value (the HUD posts a `WeaponUI` TEXTURE this way). Anything else, nil
    // included, is 0. `0x006B8800` stores the value at the widget's `+0x130`; its texture request
    // (`0x00618760`) is the widget pass's fetch by that hash.
    let hh = host.clone();
    b.real("SetImageTexture", lua.create_function(move |lua, (wid, texture): (i64, Value)| {
        let named = match lua.coerce_string(texture.clone())? {
            Some(s) => mercs2_formats::hash::pandemic_hash_m2_bytes(&s.as_bytes()),
            None => 0,
        };
        let hash = match texture {
            _ if named != 0 => named,
            Value::LightUserData(ud) => u32::try_from(ud.0 as usize).map_err(|_| {
                mercs2_luac::rt::Error::RuntimeError(format!("SetImageTexture: the light userdata {:p} does not fit 0x005A0000's 32-bit read", ud.0))
            })?,
            _ => 0,
        };
        if let Some(tree) = hh.borrow_mut().hud() {
            if let Some(i) = tree.get_mut(wid as u64).and_then(|w| w.image.as_mut()) {
                i.texture = hash;
            }
        }
        Ok(())
    })?)?;
    // `0x005B7210`: an image or sprite widget and a number (degrees, stored as radians at `+0x150`); anything
    // else raises. An unknown id answers nothing.
    let hh = host.clone();
    b.real("SetImageRotation", lua.create_function(move |_, (wid, degrees): (Option<i64>, Option<f32>)| {
        let mut host = hh.borrow_mut();
        let Some(w) = host.hud().and_then(|t| t.get_mut(slot(wid))) else { return Ok(()) };
        let (Some(degrees), true) = (degrees, w.image.is_some() || w.sprite.is_some()) else {
            return Err(mercs2_luac::rt::Error::RuntimeError("SetImageRotation: needs an image or sprite widget and a number (0x005B7210)".into()));
        };
        let radians = degrees * DEGREES_TO_RADIANS;
        match (w.image.as_mut(), w.sprite.as_mut()) {
            (Some(i), _) => i.rotation = radians,
            (_, Some(s)) => s.rotation = radians,
            _ => unreachable!("checked above"),
        }
        Ok(())
    })?)?;
    wset!("SetImageTiling", bool, |w, v| { if let Some(i) = w.image.as_mut() { i.tiling = v; } });
    // `0x005B7B60`: an Image widget (`[widget+0x10] == 1`) and two numbers, degrees; `0x0061D800` stores them as
    // radians at `+0x1B0`/`+0x1B4` and sets the flag `+0x1B8`. Any other arguments answer nothing.
    let hh = host.clone();
    // An absent id, a widget that is not an Image or a number that is not read answers one nil and stores nothing;
    // a store answers nothing.
    b.real("SetImagePieSliceRender", lua.create_function(move |_, (wid, start, end): (Option<i64>, Value, Value)| {
        let mut host = hh.borrow_mut();
        let Some(i) = host.hud().and_then(|t| t.get_mut(slot(wid))).and_then(|w| w.image.as_mut()) else { return Ok(one_nil()) };
        let (Some(start), Some(end)) = (number_arg(&start), number_arg(&end)) else { return Ok(one_nil()) };
        i.pie = Some([start * DEGREES_TO_RADIANS, end * DEGREES_TO_RADIANS]);
        Ok(MultiValue::new())
    })?)?;
    // `0x005B7D29` clears the flag byte `+0x1B8`.
    let hh = host.clone();
    b.real("DisableImagePieSliceRender", lua.create_function(move |_, wid: Option<i64>| {
        let mut host = hh.borrow_mut();
        if let Some(i) = host.hud().and_then(|t| t.get_mut(slot(wid))).and_then(|w| w.image.as_mut()) {
            i.pie = None;
        }
        Ok(())
    })?)?;
    let hh = host.clone();
    // `0x005B7420`: the widget id (`0x005A0000`), then up to four numbers (reader `0x0059F780`) that replace the Image's
    // coordinates `+0x140..+0x14C` one by one; an argument that is not read keeps that coordinate. An absent id, an
    // unknown id or a widget that is not an Image answers one nil; a store answers nothing.
    b.real("SetImageTextureCoordinates", lua.create_function(move |_, args: MultiValue| {
        let mut host = hh.borrow_mut();
        let Some(i) = widget_id_arg(&args).and_then(|id| host.hud().and_then(|t| t.get_mut(id))).and_then(|w| w.image.as_mut()) else { return Ok(one_nil()) };
        for (n, c) in i.tex_coords.iter_mut().enumerate() {
            if let Some(v) = args_number(&args, n + 1) {
                *c = v;
            }
        }
        Ok(MultiValue::new())
    })?)?;

    // --- text widget ---
    wset!("SetTextText", String, |w, v| { if let Some(x) = w.text.as_mut() { x.text = v; } });
    wset!("SetTextFont", String, |w, v| { if let Some(x) = w.text.as_mut() { x.font = v; } });
    wset!("SetTextWrapping", bool, |w, v| { if let Some(x) = w.text.as_mut() { x.wrapping = v; } });
    // `0x005B83E0`: an absent or unknown id answers one nil; so does a widget that is not a Text one
    // (`[widget+0x10] == 2`) and an argument that is neither a string nor a number (reader `0x0059FA40`).
    // The first letter lower-cased picks the value stored at `+0x150`: l 0, r 1, c 2; any other letter, or
    // a number, stores nothing.
    let hh = host.clone();
    b.real("SetTextJustification", lua.create_function(move |_, args: MultiValue| {
        let nil = || Ok(MultiValue::from_vec(vec![Value::Nil]));
        let id = match (args.len() > 0).then(|| args.get(0)) {
            Some(Value::Number(n)) if n >= 0.0 => n as u64,
            _ => return nil(),
        };
        let mut host = hh.borrow_mut();
        let Some(t) = host.hud() else { return Ok(MultiValue::new()) };
        let Some(text) = t.get_mut(id).and_then(|w| w.text.as_mut()) else { return nil() };
        match (args.len() > 1).then(|| args.get(1)) {
            Some(Value::String(s)) => match s.to_string_lossy().bytes().next().map(|c| c.to_ascii_lowercase()) {
                Some(b'l') => text.justification = 0,
                Some(b'r') => text.justification = 1,
                Some(b'c') => text.justification = 2,
                _ => {}
            },
            Some(Value::Number(_)) => {}
            _ => return nil(),
        }
        Ok(MultiValue::new())
    })?)?;
    // `0x005B85F0`: a Text widget (`[widget+0x10] == 2`) and a number (reader `0x0059F780`, argument 2) go to the Text
    // class's scale setter `0x00622D00`: it stores the number at `+0x144` unless it compares equal to the stored one
    // (so a `-0` over a `0` is not stored; a NaN is), and, when `+0x130 != 0`, flags `+0x13E` and runs the re-layout
    // `0x00627C90` once (`+0x13F`). The port keeps no object behind `+0x130` or the flags `+0x13E`/`+0x13F`: the
    // re-layout is not done, and a store logs it. An absent id, an unknown id, another type or an unread number answers
    // one nil; a store answers nothing.
    let hh = host.clone();
    b.real("SetTextScale", lua.create_function(move |_, args: MultiValue| {
        let mut host = hh.borrow_mut();
        let Some(x) = widget_id_arg(&args).and_then(|id| host.hud().and_then(|t| t.get_mut(id))).and_then(|w| w.text.as_mut()) else { return Ok(one_nil()) };
        let Some(scale) = args_number(&args, 1) else { return Ok(one_nil()) };
        if scale != x.scale {
            x.scale = scale;
            println!("[unported] 0x00627C90 the text re-layout after SetTextScale: the port has no state for +0x130 / +0x13F");
        }
        Ok(MultiValue::new())
    })?)?;

    // --- sprite widget ---
    wset!("SetSpriteTexture", String, |w, v| { if let Some(s) = w.sprite.as_mut() { s.texture = v; } });
    wset!("SetSpriteFrame", i64, |w, v| { if let Some(s) = w.sprite.as_mut() { s.frame = v as u32; } });
    let hh = host.clone();
    b.real("SetSpriteTextureSize", lua.create_function(move |_, (wid, x, y): (Option<i64>, f32, f32)| {
        if let Some(t) = hh.borrow_mut().hud() { if let Some(w) = t.get_mut(slot(wid)) { if let Some(s) = w.sprite.as_mut() { s.texture_size = [x, y]; } } }
        Ok(())
    })?)?;
    let hh = host.clone();
    b.real("SetSpriteFrameSize", lua.create_function(move |_, (wid, x, y): (Option<i64>, f32, f32)| {
        if let Some(t) = hh.borrow_mut().hud() { if let Some(w) = t.get_mut(slot(wid)) { if let Some(s) = w.sprite.as_mut() { s.frame_size = [x, y]; } } }
        Ok(())
    })?)?;

    // --- movie widget ---
    // `nil` clears the movie — `MrxGuiAttractMode:77` closes the attract screen with
    // `oMovie:SetMovie(nil)` (via `MovieWidget:SetMovie`, `mrxguibase.lua:1387`), so this setter
    // must accept a nil filename and reset to "no movie" rather than erroring.
    wset!("SetMovieFile", Option<String>, |w, v| {
        if let Some(m) = w.movie.as_mut() { m.file = v.unwrap_or_default(); }
    });
    // `MovieWidget:Play(bLoop)` (`mrxguibase.lua:1391`). Starting playback re-arms the end latch, so a
    // widget replayed after its callback already fired can complete again.
    wset!("PlayMovie", Option<bool>, |w, v| {
        if let Some(m) = w.movie.as_mut() { m.playing = true; m.end_fired = false; m.looping = v.unwrap_or(false); }
    });
    wset!("PauseMovie", Option<bool>, |w, _v| { if let Some(m) = w.movie.as_mut() { m.playing = false; } });
    // Stop is an explicit cancel: it must NOT fire the end callback, or a script that stops a movie
    // early would get the same completion signal as one that watched it through.
    wset!("StopMovie", Option<bool>, |w, _v| {
        if let Some(m) = w.movie.as_mut() { m.playing = false; m.frame = 0; m.end_fired = true; }
    });

    // `_GuiInternal.InterpolateWidget(uId, nTime, x1, y1, x2, y2, r, g, b, a, fComplete, tData,
    //  u1, v1, u2, v2, nRotation, nRotationDirection, nElapsedTime)` — `mrxguibase.lua:715/717`.
    //
    // **The single most load-bearing callback in the GUI.** `MrxGuiBase`'s animation queue advances by
    // handing `_HandleAnimationComplete` in as `fComplete` and continuing the chain when the engine
    // calls it back (`mrxguibase.lua:635-720`). Routed through `record_all` — as this was — the closure
    // is stringified to `""` and the queue stalls at its first entry, taking with it every fade, every
    // menu transition, and the cinematic fade-in that starts the intro movie.
    //
    // Binder `0x005B60F0`: the point (x1, y1) and the colour are required (`lua_error` without them); (x2, y2)
    // absent is the two-point form (the far corner is read as 0 and the size is kept); the colour is scaled
    // by 1/255, so the −4096 the game passes for "leave it" is a negative channel. The UV and rotation
    // arguments (13-18) are read only for image and sprite widgets and set up an interpolation of those
    // (`0x0061D440`), which has no model here, so a value there is a hard error; `nElapsedTime` (19) is read
    // by the binder and what it does to the start state is not determined, so a value there is too.
    let hh = host.clone();
    let cbs_interp = cbs.clone();
    b.real("InterpolateWidget", lua.create_function(move |_, args: MultiValue| {
        let a: Vec<Value> = args.into_vec();
        let num = |i: usize| -> Option<f32> {
            match a.get(i) {
                Some(Value::Number(n)) => Some(*n as f32),
                _ => None,
            }
        };
        let err = |m: &str| mercs2_luac::rt::Error::RuntimeError(format!("InterpolateWidget: {m}"));
        let id = slot(num(0).map(|v| v as i64));
        let mut g = hh.borrow_mut();
        let Some(tree) = g.hud() else { return Ok(()) };
        let Some(kind) = tree.get(id).map(|w| w.kind) else { return Ok(()) };
        let duration = num(1).unwrap_or(0.0);
        let (Some(x1), Some(y1)) = (num(2), num(3)) else { return Err(err("the target point (x1, y1) is required (0x005B60F0)")) };
        let (target, keep_size) = match (num(4), num(5)) {
            (Some(x2), Some(y2)) => ([x1, y1, x2, y2], false),
            _ => ([x1, y1, 0.0, 0.0], true),
        };
        let (Some(r), Some(gr), Some(bl), Some(al)) = (num(6), num(7), num(8), num(9)) else {
            return Err(err("the target colour (r, g, b, a) is required (0x005B60F0)"));
        };
        let color = [r, gr, bl, al].map(|c| c * ONE_OVER_255);
        // Image widgets: the texture coordinates (13-16, all four or the current ones) and the rotation
        // (17 with the direction 18, both or none: degrees × π/180, direction 0 when absent).
        let image_target = match kind {
            WidgetKind::Image => {
                let w = tree.get(id).and_then(|w| w.image.as_ref()).expect("an image widget holds image data");
                let uv = match (num(12), num(13), num(14), num(15)) {
                    (Some(u1), Some(v1), Some(u2), Some(v2)) => [u1, v1, u2, v2],
                    _ => w.tex_coords,
                };
                let (rotation, direction) = match (num(16), num(17)) {
                    (Some(deg), Some(dir)) => (deg * DEGREES_TO_RADIANS, dir),
                    _ => (w.rotation, 0.0),
                };
                Some((uv, rotation, direction))
            }
            WidgetKind::Sprite => {
                if (12..=17).any(|i| !matches!(a.get(i), None | Some(Value::Nil))) {
                    return Err(err("a UV or rotation target on a sprite widget is read by the binder (0x005B60F0) and set up by the sprite class, which is not ported"));
                }
                None
            }
            _ => None,
        };
        if !matches!(a.get(18), None | Some(Value::Nil)) {
            return Err(err("nElapsedTime (0x005B6423) is read by the binder; its effect on the start state is not determined"));
        }
        let f = match a.get(10) {
            Some(Value::Function(f)) => Some(f.clone()),
            _ => None,
        };
        let ctx = super::unpack_ctx(a.get(11).cloned());
        let old = tree.get(id).and_then(|w| w.complete_callback);
        let new = f.is_some().then(|| tree.mint_callback());
        tree.interpolate(id, duration, target, color, keep_size, new);
        if let (Some((uv, rotation, direction)), Some(image)) = (image_target, tree.get_mut(id).and_then(|w| w.image.as_mut())) {
            image.interpolate(duration, uv, rotation, direction);
        }
        let mut retained = cbs_interp.borrow_mut();
        if let Some(old) = old {
            // A callback still waiting is released without being called (`0x006277B0`).
            retained.fns.remove(&old);
        }
        if let (Some(new), Some(f)) = (new, f) {
            retained.fns.insert(new, (f, ctx));
        }
        Ok(())
    })?)?;

    // `_GuiInternal.SetMovieEndCallback(uId, fCallback, tData)` `0x005BC640` — `mrxguibase.lua:1404`,
    // reached as `oMovie:SetEndCallback(HideSlow, {oWidget})` from `MrxGuiCinematic.ShowMovie:139`.
    //
    // The `Function` and its context table are retained here; `mercs2_ui` holds only the opaque id, the
    // way retail holds a Lua ref rather than a closure. `pump_hud_callbacks` dispatches on completion.
    let hh = host.clone();
    let cbs_movie = cbs.clone();
    b.real("SetMovieEndCallback", lua.create_function(move |_, (wid, f, ctx): (Option<i64>, Option<Function>, Option<Value>)| {
        let id = match (&f, hh.borrow_mut().hud()) {
            (Some(_), Some(tree)) => {
                let id = tree.mint_callback();
                tree.set_movie_end_callback(slot(wid), Some(id)).then_some(id)
            }
            // A nil callback clears the registration; a host with no widget tree is a no-op.
            (None, Some(tree)) => {
                tree.set_movie_end_callback(slot(wid), None);
                None
            }
            _ => None,
        };
        if let (Some(id), Some(f)) = (id, f) {
            cbs_movie.borrow_mut().fns.insert(id, (f, super::unpack_ctx(ctx)));
        }
        Ok(())
    })?)?;

    // `_GuiInternal.SetWidgetUpdateCallback(uId, fCallback, tData)` `0x005B6460` — `mrxguibase.lua:517`.
    // A nil callback clears it. `pump_widget_updates` runs it as `fCallback(unpack(tData), nDeltaTime)`,
    // which is `HandleUpdate(oWidget, nDeltaTime)` (`mrxguishell.lua:331`).
    let hh = host.clone();
    let cbs_update = cbs.clone();
    b.real("SetWidgetUpdateCallback", lua.create_function(move |_, (wid, f, ctx): (Option<i64>, Option<Function>, Option<Value>)| {
        let mut g = hh.borrow_mut();
        let Some(tree) = g.hud() else { return Ok(()) };
        let Some(old) = tree.get(slot(wid)).map(|w| w.update_callback) else { return Ok(()) };
        let id = f.as_ref().map(|_| tree.mint_callback());
        tree.set_update_callback(slot(wid), id);
        let mut retained = cbs_update.borrow_mut();
        if let Some(old) = old {
            retained.fns.remove(&old);
        }
        if let (Some(id), Some(f)) = (id, f) {
            retained.fns.insert(id, (f, super::unpack_ctx(ctx)));
        }
        Ok(())
    })?)?;

    // --- flash widget ---
    // `SetFlashSwfFile(uId, sName, fCallback, tData)` `FUN_005BA720`; `oFlash:SetSwfFile(nil)` unloads
    // (`mrxguishell.lua:584`). The callback runs once the movie is up.
    let hh = host.clone();
    let cbs_swf = cbs.clone();
    b.real("SetFlashSwfFile", lua.create_function(move |_, (wid, file, f, ctx): (i64, Option<String>, Option<Function>, Option<Value>)| {
        let mut g = hh.borrow_mut();
        let Some(tree) = g.hud() else { return Ok(MultiValue::new()) };
        // An unknown id or a widget that is not a Flash one (`[w+0x10] != 6`) answers one nil, before anything is
        // read or requested (`0x005BA720`, `0x004B2A50`).
        if !tree.get(slot(Some(wid))).is_some_and(|w| w.flash.is_some()) {
            return Ok(one_nil());
        }
        let done = f.as_ref().map(|_| tree.mint_callback());
        if let Some(w) = tree.get_mut(wid as u64).and_then(|w| w.flash.as_mut()) {
            w.swf = file.clone().unwrap_or_default();
        }
        tree.request_flash(wid as u64, mercs2_ui::FlashRequest::Open { file, done });
        if let (Some(id), Some(f)) = (done, f) {
            cbs_swf.borrow_mut().fns.insert(id, (f, super::unpack_ctx(ctx)));
        }
        Ok(MultiValue::new())
    })?)?;
    // `0x005BA850`: a Flash widget (`[widget+0x10] == 6`) and a number (reader `0x0059F780`, argument 2) store the
    // number at `+0x1D0` and answer nothing; an absent id, an unknown id, another widget type or an unread number
    // answers one nil.
    let hh = host.clone();
    b.real("SetFlashPlaySpeed", lua.create_function(move |_, args: MultiValue| {
        let mut host = hh.borrow_mut();
        let Some(f) = widget_id_arg(&args).and_then(|id| host.hud().and_then(|t| t.get_mut(id))).and_then(|w| w.flash.as_mut()) else { return Ok(one_nil()) };
        let Some(speed) = args_number(&args, 1) else { return Ok(one_nil()) };
        f.play_speed = speed;
        Ok(MultiValue::new())
    })?)?;
    // `PauseFlash` (`0x5BA9F0`, store `0x61BF60`: `[widget+0x1D4] = 1`) and `PlayFlash` (`0x5BAAB0`, `0x61BFA0`:
    // `[widget+0x1D4] = 0`): a Flash widget (`[widget+0x10] == 6`) answers nothing; an absent id, an unknown id or
    // another widget type answers one nil (`0x85D5D0`, `0x4B2A50`). The Flash player behind `+0x1E0` is not ported.
    for (name, playing) in [("PauseFlash", false), ("PlayFlash", true)] {
        let hh = host.clone();
        b.real(name, lua.create_function(move |_, args: MultiValue| {
            let mut host = hh.borrow_mut();
            let Some(f) = widget_id_arg(&args).and_then(|id| host.hud().and_then(|t| t.get_mut(id))).and_then(|w| w.flash.as_mut()) else { return Ok(one_nil()) };
            f.playing = playing;
            Ok(MultiValue::new())
        })?)?;
    }
    // `RestartFlash` (`0x5BAB70`, body `0x61BFE0`): a Flash widget restarts its player; an absent id, an unknown id or
    // another widget type answers one nil. `0x61BFE0` never writes `+0x1D4`, so the play state is left alone.
    let hh = host.clone();
    b.real("RestartFlash", lua.create_function(move |_, args: MultiValue| {
        let mut host = hh.borrow_mut();
        let Some(id) = widget_id_arg(&args) else { return Ok(one_nil()) };
        let Some(tree) = host.hud() else { return Ok(one_nil()) };
        if !tree.get(id).is_some_and(|w| w.flash.is_some()) {
            return Ok(one_nil());
        }
        tree.request_flash(id, mercs2_ui::FlashRequest::Restart);
        Ok(MultiValue::new())
    })?)?;
    // `SetFlashTesselationAllowed(uId, bAllowed)` (`0x5BB0A0`): a Flash widget (`[widget+0x10] == 6`) and a boolean
    // argument 2 (reader `0x59F6D0`: a boolean, or nil as false; anything else is not read) go to `0x61B4D0`, which sets
    // or clears bit `0x1000` of the player's `+0x1C` word; answers nothing. An absent id, an unknown id, another widget
    // type or an unread argument answers one nil. The Flash player behind `[widget+0x1E0]` is not ported.
    let hh = host.clone();
    b.real("SetFlashTesselationAllowed", lua.create_function(move |_, args: MultiValue| {
        let mut host = hh.borrow_mut();
        let Some(id) = widget_id_arg(&args) else { return Ok(one_nil()) };
        if !host.hud().and_then(|t| t.get_mut(id)).is_some_and(|w| w.flash.is_some()) {
            return Ok(one_nil());
        }
        let allowed = match (args.len() > 1).then(|| args.get(1)) {
            Some(Value::Boolean(v)) => v,
            Some(Value::Nil) => false,
            _ => return Ok(one_nil()),
        };
        println!("[unported] 0x0061B4D0 SetFlashTesselationAllowed({id}, {allowed}): the Flash player's tessellation bit");
        Ok(MultiValue::new())
    })?)?;
    // `HaltSpriteAnimation(uId)` (`0x5BC000`): a Sprite widget (`[widget+0x10] == 7`) whose `+0x1F5` animating byte is
    // set clears it and calls `0x627CD0` (the re-layout counter at `+0xE4`); answers nothing. An absent id, an unknown
    // id or another widget type answers one nil.
    let hh = host.clone();
    b.real("HaltSpriteAnimation", lua.create_function(move |_, args: MultiValue| {
        let mut host = hh.borrow_mut();
        let Some(s) = widget_id_arg(&args).and_then(|id| host.hud().and_then(|t| t.get_mut(id))).and_then(|w| w.sprite.as_mut()) else { return Ok(one_nil()) };
        if s.animating {
            s.animating = false;
            println!("[unported] 0x00627CD0 the re-layout counter after HaltSpriteAnimation: the port has no state for +0xE4");
        }
        Ok(MultiValue::new())
    })?)?;
    // `SetFlashCallback(uId, sEvent, fCallback, tData)` `FUN_005BAF90`. The context is what
    // `FlashWidget:SetFlashEventHandler` packs for `_FlashCallback` (`mrxguibase.lua:1266`).
    let hh = host.clone();
    let cbs_flash = cbs.clone();
    b.real("SetFlashCallback", lua.create_function(move |_, (wid, event, f, ctx): (i64, String, Option<Function>, Option<Value>)| {
        let mut g = hh.borrow_mut();
        let Some(tree) = g.hud() else { return Ok(()) };
        let id = f.as_ref().map(|_| tree.mint_callback());
        if let Some(flash) = tree.get_mut(wid as u64).and_then(|w| w.flash.as_mut()) {
            match id {
                Some(id) => {
                    flash.callbacks.insert(event, id);
                }
                None => {
                    flash.callbacks.remove(&event);
                }
            }
        }
        if let (Some(id), Some(f)) = (id, f) {
            cbs_flash.borrow_mut().fns.insert(id, (f, super::unpack_ctx(ctx)));
        }
        Ok(())
    })?)?;
    // `CallFlashScriptFunction(uId, sName, ...)` `FUN_005BB170`; `FlashWidget:CallActionScriptCallback`
    // unpacks its argument table after the widget and the name (`mrxguibase.lua:1274`).
    let hh = host.clone();
    b.real("CallFlashScriptFunction", lua.create_function(move |_, (wid, name, rest): (i64, String, MultiValue)| {
        let args = rest
            .into_iter()
            .map(|v| match v {
                Value::Nil => Ok(mercs2_ui::FlashArg::Nil),
                Value::Boolean(b) => Ok(mercs2_ui::FlashArg::Bool(b)),
                Value::Number(n) => Ok(mercs2_ui::FlashArg::Number(n as f64)),
                Value::String(s) => Ok(mercs2_ui::FlashArg::Text(s.to_string_lossy().to_string())),
                other => Err(mercs2_luac::rt::Error::RuntimeError(format!(
                    "CallFlashScriptFunction({name}): cannot hand a movie a {}",
                    other.type_name()
                ))),
            })
            .collect::<LuaResult<Vec<_>>>()?;
        if let Some(tree) = hh.borrow_mut().hud() {
            tree.request_flash(wid as u64, mercs2_ui::FlashRequest::Invoke { name, args });
        }
        Ok(())
    })?)?;
    // `SendFlashInput(uId, nButton, sAction)` `FUN_005BAC20`: `h` holds, `r` releases, anything else
    // presses.
    let hh = host.clone();
    b.real("SendFlashInput", lua.create_function(move |_, (wid, button, action): (i64, i64, Option<String>)| {
        use mercs2_ui::FlashAction;
        let action = match action.as_deref().and_then(|a| a.chars().next()) {
            Some('h') => FlashAction::Hold,
            Some('r') => FlashAction::Release,
            _ => FlashAction::Press,
        };
        if let Some(tree) = hh.borrow_mut().hud() {
            tree.request_flash(wid as u64, mercs2_ui::FlashRequest::Input { button, action });
        }
        Ok(())
    })?)?;
    // `SetFlashPauseMenu(uId, bInMission, sLastMission, nMissionTime, nPercentComplete)` (`0x5BB4E0`,
    // `mrxguipausescreen.lua:206`): a widget that is not a Flash one is the binder's error (`0x5BB588` → `0x4B2A50`);
    // the percent is clamped to 0..1, scaled to 0..100 and rounded into a byte (`0x5BB63F..0x5BB679`). The widget
    // becomes the pause menu (`[0x1175F4C]`, `0x5BB6C5`) and its movie is told `doneLoadingFlash` through the
    // funnel (`0x5BB6BE` → `0x61C550`).
    let hh = host.clone();
    b.real("SetFlashPauseMenu", lua.create_function(move |_, (wid, in_mission, last, time, percent): (i64, Option<bool>, Option<String>, Option<f32>, Option<f32>)| {
        let mut g = hh.borrow_mut();
        let is_flash = g.hud_ref().and_then(|t| t.get(wid as u64)).is_some_and(|w| w.flash.is_some());
        if !is_flash {
            g.log("hud", &format!("SetFlashPauseMenu({wid}): not a Flash widget (0x5BB588 -> 0x4B2A50)"));
            return Ok(());
        }
        let percent = (percent.unwrap_or(0.0).clamp(0.0, 1.0) * 100.0 + 0.5) as u8;
        g.log(
            "unported",
            &format!(
                "0x005A4820 SetFlashPauseMenu({wid}, {in_mission:?}, {last:?}, {time:?}, {percent}): the mission info into [0x1175F30]+0xC44..0xC6C (owner: profile and saves)"
            ),
        );
        g.set_flash_pause_menu(Some(wid as u64));
        if let Some(tree) = g.hud() {
            tree.request_flash(wid as u64, mercs2_ui::FlashRequest::Invoke { name: "doneLoadingFlash".into(), args: Vec::new() });
        }
        Ok(())
    })?)?;
    // `RemoveFlashPauseMenu(uId)` (`0x5BB6F0`): the pause menu is cleared when it is this widget (`0x5BB795`).
    let hh = host.clone();
    b.real("RemoveFlashPauseMenu", lua.create_function(move |_, wid: Option<i64>| {
        let mut g = hh.borrow_mut();
        if g.flash_pause_menu() == Some(slot(wid)) {
            g.set_flash_pause_menu(None);
        }
        Ok(())
    })?)?;
    // `SetPlayerPDAWidget(uPlayer, uId)` (`0x5BA500`): the player is resolved first (`0x59FF50`, the Players container);
    // the widget is stored before it is checked (`0x5BA5E1`), and a widget that is not a Flash one is then the
    // binder's error, which does not raise.
    let hh = host.clone();
    b.real("SetPlayerPDAWidget", lua.create_function(move |_, (player, wid): (Guid, Option<i64>)| {
        let mut g = hh.borrow_mut();
        let id = slot(wid);
        if id != 0 && !g.hud_ref().and_then(|t| t.get(id)).is_some_and(|w| w.flash.is_some()) {
            g.log("hud", &format!("SetPlayerPDAWidget({:#x}, {id}): not a Flash widget (0x5BA60F -> 0x4B2A50)", player.raw()));
            return Ok(());
        }
        g.set_player_pda_widget(player.raw(), id);
        Ok(())
    })?)?;
    install_pda_map(lua, &mut b, host)?;
    for (name, right) in [("SendFlashLeftAnalogInput", false), ("SendFlashRightAnalogInput", true)] {
        let hh = host.clone();
        // `SendFlashLeftAnalogInput` (`0x5BAD50`: stores at `+0x4A4`, `+0x4A8`, flag `+0x4B4`) and
        // `SendFlashRightAnalogInput` (`0x5BAE70`: `+0x4AC`, `+0x4B0`, flag `+0x4B5`): a Flash widget and two numbers
        // (reader `0x59F780`, arguments 2 and 3) are queued as the stick values; answers nothing. An absent id, an
        // unknown id, another widget type or an unread number answers one nil.
        b.real(name, lua.create_function(move |_, args: MultiValue| {
            let mut host = hh.borrow_mut();
            let Some(id) = widget_id_arg(&args) else { return Ok(one_nil()) };
            let Some(tree) = host.hud() else { return Ok(one_nil()) };
            if !tree.get(id).is_some_and(|w| w.flash.is_some()) {
                return Ok(one_nil());
            }
            let (Some(x), Some(y)) = (args_number(&args, 1), args_number(&args, 2)) else { return Ok(one_nil()) };
            tree.request_flash(id, mercs2_ui::FlashRequest::Analog { right, x, y });
            Ok(MultiValue::new())
        })?)?;
    }

    // --- minimap ---
    wset!("MinimapSetRotation", f32, |w, v| { if let Some(m) = w.minimap.as_mut() { m.rotation = v; } });
    wset!("MinimapSetRange", f32, |w, v| { if let Some(m) = w.minimap.as_mut() { m.set_range(v); } });
    // `SetMinimapRadius` (`0x5B9600` → `0x61FBD0`): the rect becomes the centre +- the radius.
    {
        let hh = host.clone();
        // An absent id, a widget that is not a Minimap or a radius that is not a number answers one nil (`0x005B9600`,
        // `0x004B2A50`); a set answers nothing.
        b.real("SetMinimapRadius", lua.create_function(move |_, (wid, v): (Option<i64>, Value)| {
            let mut host = hh.borrow_mut();
            let Some(t) = host.hud() else { return Ok(MultiValue::new()) };
            if !t.get_mut(slot(wid)).is_some_and(|w| w.minimap.is_some()) {
                return Ok(one_nil());
            }
            let Some(v) = number_arg(&v) else { return Ok(one_nil()) };
            if let Err(e) = t.minimap_set_radius(slot(wid), v) {
                println!("[hud] SetMinimapRadius widget {}: {e:?}", slot(wid));
            }
            Ok(MultiValue::new())
        })?)?;
    }
    // The minimap owner is a **player handle**, not a widget id: `mrxguibase.lua:1419` is
    // `_GuiInternal.SetMinimapOwner(self.BasicData.uId, uGuid)` reached from `Widget:SetOwner(uGuid)`,
    // which gates on `"userdata" ~= type(uGuid)` at :853. An `i64` here raised on every owner set.
    // `0x5B93C0`: a Minimap widget's owner; a player owner also takes the widget at its `+0x394` (`0x5B9493`).
    let hh = host.clone();
    b.real("SetMinimapOwner", lua.create_function(move |_, (wid, v): (i64, Guid)| {
        let mut g = hh.borrow_mut();
        let is_minimap = g.hud().and_then(|t| t.get_mut(wid as u64)).and_then(|w| w.minimap.as_mut()).map(|m| m.owner = v.raw()).is_some();
        if is_minimap {
            g.set_minimap_owner(wid as u64, v.raw());
        }
        Ok(())
    })?)?;
    let hh = host.clone();
    b.real("MinimapSetPlayerLocation", lua.create_function(move |_, (wid, x, y): (Option<i64>, f32, f32)| {
        if let Some(t) = hh.borrow_mut().hud() { if let Some(w) = t.get_mut(slot(wid)) { if let Some(m) = w.minimap.as_mut() { m.player_location = [x, y]; } } }
        Ok(())
    })?)?;
    let hh = host.clone();
    b.real("MinimapSetFocusLocation", lua.create_function(move |_, (wid, x, y): (Option<i64>, f32, f32)| {
        if let Some(t) = hh.borrow_mut().hud() { if let Some(w) = t.get_mut(slot(wid)) { if let Some(m) = w.minimap.as_mut() { m.focus_location = [x, y]; } } }
        Ok(())
    })?)?;
    // `MinimapUpdate(id, x, y, fx, fy, fz, fx, fy, fz, rotation)` (`0x5B8EE0`): the focus to `+0x190..+0x198`
    // and the rotation to `+0x148`. The first two numbers go to the recentre `0x61FB60` (`CustomData.nCorrectedX/Y`;
    // the corpus Lua never sets them, so they arrive nil and the recentre is skipped).
    let hh = host.clone();
    b.real("MinimapUpdate", lua.create_function(move |_, (wid, x, y, fx, fy, fz, _gx, _gy, _gz, rotation): (Option<i64>, Option<f32>, Option<f32>, f32, f32, f32, f32, f32, f32, f32)| {
        if let Some(t) = hh.borrow_mut().hud() {
            if t.get_mut(slot(wid)).is_some_and(|w| w.minimap.is_some()) {
                if let (Some(x), Some(y)) = (x, y) {
                    if let Err(e) = t.minimap_recentre(slot(wid), x, y) {
                        println!("[hud] MinimapUpdate widget {}: recentre: {e:?}", slot(wid));
                    }
                }
            }
            if let Some(m) = t.get_mut(slot(wid)).and_then(|w| w.minimap.as_mut()) {
                m.focus = [fx, fy, fz];
                m.focus_location = [fx, fz];
                m.rotation = rotation;
            }
        }
        Ok(())
    })?)?;
    // `SetMinimapBorder(id, texture, w, h)` (`0x5B94C0`).
    let hh = host.clone();
    b.real("SetMinimapBorder", lua.create_function(move |_, (wid, name, w, h): (Option<i64>, String, f32, f32)| {
        if let Some(t) = hh.borrow_mut().hud() {
            if let Some(m) = t.get_mut(slot(wid)).and_then(|w| w.minimap.as_mut()) {
                m.border = Some((name, w, h));
            }
        }
        Ok(())
    })?)?;
    install_minimap_objectives(lua, &mut b, host)?;

    // --- getters: read the real widget state (was fixed defaults) ---
    wget!("GetWidgetVisible", |w| Some(w.visible)); // 0x005B5920
    wget!("GetWidgetHighlightable", |w| Some(w.highlightable)); // 0x005B5310
    wget!("GetWidgetIgnoresPause", |w| Some(w.ignores_pause)); // 0x005B5AA0
    wget!("GetWidgetSleep", |w| Some(w.sleep)); // 0x005B5CE0
    // `0x005B5FE0`: each axis is tested against 1 and 2 (1 → 1.0, 2 → 0.0, else −1.0), the vertical one
    // too, though the vertical anchor is stored as 3 top / 4 bottom / 2 centre: a bottom or top anchor
    // reads back as −1.0.
    wget!("GetWidgetAnchoring", |w| {
        let axis = |v: u32| match v { 1 => 1.0f32, 2 => 0.0, _ => -1.0 };
        Some((axis(w.h_anchor), axis(w.v_anchor)))
    });
    // Four returns, not two — see the `SetWidgetLocation` note above.
    wget!("GetWidgetLocation",
        |w| Some((w.location[0], w.location[1], w.location[2], w.location[3]))); // 0x005B51A0
    wget!("GetWidgetCorrectedLocation",
        |w| Some((w.corrected_location[0], w.corrected_location[1], w.corrected_location[2], w.corrected_location[3]))); // 0x005B54B0
    wget!("GetWidgetColor", |w| Some((w.color[0] * TIMES_255, w.color[1] * TIMES_255, w.color[2] * TIMES_255, w.color[3] * TIMES_255))); // 0x005B5750
    // `0x005B7300`: the rotation in degrees (× `[0x00BEAB1C]`), 360 taken off while it is above 360.
    // A widget that is neither an Image nor a Sprite (type 1 / 7) answers nil (`0x005B7318`).
    wget!("GetImageRotation", |w| {
        let radians = w.image.as_ref().map(|i| i.rotation).or(w.sprite.as_ref().map(|s| s.rotation))?;
        let mut degrees = radians * RADIANS_TO_DEGREES;
        while 360.0 < degrees {
            degrees -= 360.0;
        }
        Some(degrees)
    });
    // `0x005B75C0`: nil unless the widget is an Image (type 1).
    wget!("GetImageTextureCoordinates", |w| w.image.as_ref().map(|i| (i.tex_coords[0], i.tex_coords[1], i.tex_coords[2], i.tex_coords[3])));
    // the Text getters answer nil unless the widget is Text (type 2): `0x005B7EC0`, `0x005B8170`, `0x005B86D0`, `0x005B8240`, `0x005B8310`
    wget!("GetTextText", |w| w.text.as_ref().map(|x| x.text.clone()));
    wget!("GetTextWrapping", |w| w.text.as_ref().map(|x| x.wrapping));
    // `0x005B84F0`: one nil for an absent id, an unknown id or a widget that is not a Text one; else `+0x150` as the
    // word `0x00BB65F4` "left" / `0x00BB65FC` "right" / `0x00BB6604` "center", nil (a NULL string, `0x0085D9F0`) for any other value.
    wget!("GetTextJustification", |w| w.text.as_ref().and_then(|x| match x.justification {
        0 => Some("left".to_string()),
        1 => Some("right".to_string()),
        2 => Some("center".to_string()),
        _ => None,
    }));
    wget!("GetTextScale", |w| w.text.as_ref().map(|x| x.scale));
    // Text metrics: a rough monospace estimate off the real string + scale (renderer refines later).
    wget!("GetTextWidth", |w| w.text.as_ref().map(|x| x.text.chars().count() as f32 * 8.0 * x.scale));
    wget!("GetTextHeight", |w| w.text.as_ref().map(|x| 16.0 * x.scale));
    // `0x005BA930`: nil unless the widget is Flash (type 6); `0x005BC570`: nil unless Movie (type 4)
    wget!("GetFlashPlaySpeed", |w| w.flash.as_ref().map(|f| f.play_speed));
    wget!("GetMovieCurrentFrameNumber", |w| w.movie.as_ref().map(|m| m.frame as i64));
    let hh = host.clone();
    // Returns (idList, size) — the game destructures `local tIds, nSize = GetWidgetChildren(uId)`.
    b.real("GetWidgetChildren", lua.create_function(move |lua, wid: i64| {
        let kids = hh.borrow().hud_ref().map(|t| t.children(wid as u64)).unwrap_or_default();
        let n = kids.len() as i64;
        let list = lua.create_sequence_from(kids.into_iter().map(|k| k as i64))?;
        Ok((list, n))
    })?)?;
    // Input-picking / viewport-rect getters — no picker/rect model yet → neutral.
    b.real("GetWidgetViewport", lua.create_function(|_, _: MultiValue| Ok((0.0f32, 0.0f32, 0.0f32, 0.0f32)))?)?;
    b.real("GetWidgetHighlightId", lua.create_function(|_, _: MultiValue| Ok(0i64))?)?;
    b.real("GetWidgetDownId", lua.create_function(|_, _: MultiValue| Ok(0i64))?)?;
    b.real("GetImageClockElapsed", lua.create_function(|_, _: MultiValue| Ok(0.0f32))?)?;

    // Names newly backed above; everything else in STUB_NAMES stays a faithful no-op (render/callback/
    // animation-only cfuncs with no state to hold — see the module burn-down note).
    const BACKED: &[&str] = &[
        "CreateWidget", "CreateImageWidget", "CreateTextWidget", "CreateSpriteWidget", "CreateMovieWidget",
        "CreateFlashWidget", "MinimapCreate", "DeleteWidget", "MinimapDelete", "SetWidgetLocation",
        "SetWidgetCorrectedLocation", "SetWidgetColor", "SetWidgetVisible", "SetWidgetIgnoresPause",
        "SetWidgetSleep", "SetWidgetHighlightable", "SetWidgetAnchoring", "SetWidgetViewport",
        "SetWidgetFullscreen", "CorrectWidgetForResolution", "PushWidgetToFront", "PushWidgetToBack", "AddWidgetChild", "SetWidgetChild",
        "ActivateWidget", "InterpolateWidget",
        "RemoveWidgetChild", "RemoveAllWidgetChildren", "SetImageTexture", "SetImageRotation",
        "SetImageTiling", "SetImageTextureCoordinates", "SetImagePieSliceRender", "DisableImagePieSliceRender", "SetTextText", "SetTextFont", "SetTextWrapping",
        "SetTextJustification", "SetTextScale", "SetSpriteTexture", "SetSpriteFrame", "SetSpriteTextureSize",
        "SetSpriteFrameSize", "SetMovieFile", "PlayMovie", "PauseMovie", "StopMovie", "SetFlashSwfFile",
        "SetFlashPlaySpeed", "PlayFlash", "PauseFlash", "RestartFlash", "SetFlashCallback",
        "CallFlashScriptFunction", "SendFlashInput", "SendFlashLeftAnalogInput", "SendFlashRightAnalogInput",
        "SetFlashPauseMenu", "RemoveFlashPauseMenu", "SetPlayerPDAWidget",
        "SetFlashTesselationAllowed", "HaltSpriteAnimation",
        "RegisterForPdaUpdate", "AddPdaMapBlips", "UpdatePdaBlip", "RemovePdaBlip",
        "SetWidgetUpdateCallback", "SetWidgetUseResolutionCorrection", "SetWidgetUseNewRescale", "MinimapSetRotation",
        "MinimapSetRange", "SetMinimapRadius", "SetMinimapOwner", "MinimapSetPlayerLocation",
        "MinimapSetFocusLocation", "MinimapAddObjective", "MinimapRemoveObjective", "MinimapUpdate", "SetMinimapBorder",
        "MinimapAnimateObjectiveSize", "MinimapAnimateObjectiveAlpha", "MinimapAnimateObjectiveSonar", "MinimapUnanimateObjective",
    ];
    // The non-backed widget residue (callbacks / interpolation / pie-slice / clock / text+sprite
    // animation / flash VM input) → recorded HUD commands; no widget runtime reads them.
    let residue: Vec<(&'static str, u32)> = STUB_NAMES
        .iter()
        .copied()
        .filter(|n| !BACKED.contains(n))
        .map(|n| (n, residue_cfunc(n)))
        .collect();
    super::record_all(&mut b, lua, host, "Hud", &residue)?;

    let installed = b.install_global(GLOBAL)?;
    install_input_capture(lua, host)?;
    // `_GuiInternal` is the internal alias for this same widget table (`MrxGuiBase` drives the HUD
    // through it — identical method set). Bind the alias to the installed table. `nVersion` marks the
    // newer engine that handles widget-tree recursion (child visibility etc.) natively, so `MrxGuiBase`
    // skips its Lua child-walk fallbacks (the final PC build sets it).
    if let Ok(hud) = lua.globals().get::<mercs2_luac::rt::Table>(GLOBAL) {
        let _ = hud.set("nVersion", 2i64);
        let _ = lua.globals().set("_GuiInternal", hud);
    }
    Ok(installed)
}

/// The original cfunc of a recorded residue name (`_GuiInternal` rows); 0 for a name not listed here.
fn residue_cfunc(name: &str) -> u32 {
    match name {
        "SetImageTextureTransience" => 0x005B7770,
        "SetImageClockAnimation" => 0x005B7840,
        "SetImageClockCallback" => 0x005B7990,
        "SplitText" => 0x005B8790,
        "AnimateText" => 0x005B8AC0,
        "HaltTextAnimation" => 0x005B8BE0,
        "AnimateSprite" => 0x005BBEC0,
        _ => 0,
    }
}
