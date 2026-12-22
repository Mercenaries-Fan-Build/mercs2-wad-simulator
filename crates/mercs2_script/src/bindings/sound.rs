//! `Sound` engine binding namespace — luaL_Reg table VA 0x00b98c98, 88 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("Sound")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use mercs2_luac::rt::{Function, Lua, MultiValue, Result as LuaResult, Value};

use crate::attribution::call_handler;
use super::{Installed, NsBuilder, Required};
use crate::{Guid, MusicStateArgs, SharedHost};

/// The bank-operation callbacks the scripts registered: the last id minted, and each id's function
/// and context.
type BankCallbacks = Rc<RefCell<(u32, BTreeMap<u32, (Function, Vec<Value>)>)>>;

/// Run the callbacks of every bank operation the engine finished, as `fCallback(unpack(tData))`.
pub fn pump_bank_callbacks(lua: &Lua, host: &SharedHost) -> LuaResult<()> {
    let Some(cbs) = lua.app_data_ref::<BankCallbacks>().map(|c| c.clone()) else { return Ok(()) };
    let done = host.borrow_mut().sound_take_bank_callbacks();
    for id in done {
        let entry = cbs.borrow_mut().1.remove(&id);
        if let Some((f, args)) = entry {
            call_handler(&f, MultiValue::from_vec(args), "Sound.BankCallback");
        }
    }
    Ok(())
}

/// A cue's voice id, `0` → nil.
///
/// Deliberately **not** a [`Guid`]: a voice id is minted by the audio mixer, not by the engine's GUID
/// allocator, and nothing in the Lua corpus round-trips it — the shipped `Sound.StopSound` addresses
/// a sound by `(emitter, cue)`, never by the value `CueSound` returned, and no call site type-checks
/// it. Making it lightuserdata would be an assertion the corpus does not support.
fn voice_opt(v: u64) -> Option<i64> {
    if v == 0 { None } else { Some(v as i64) }
}

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "Sound";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "Sound";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b98c98;

pub const REQUIRED: &[Required] = &[
    Required { name: "TestCueSound", corpus_calls: 0 },
    Required { name: "TestStopSound", corpus_calls: 0 },
    Required { name: "TestPauseSound", corpus_calls: 0 },
    Required { name: "CueSound", corpus_calls: 118 },
    Required { name: "StopSound", corpus_calls: 29 },
    Required { name: "PauseSound", corpus_calls: 0 },
    Required { name: "SetCategoryVolume", corpus_calls: 0 },
    Required { name: "SetCategoryPitch", corpus_calls: 0 },
    Required { name: "LockListenerPosition", corpus_calls: 8 },
    Required { name: "BindMusicCue", corpus_calls: 4 },
    Required { name: "ClearMusicCues", corpus_calls: 2 },
    Required { name: "TransitionMusic", corpus_calls: 45 },
    Required { name: "SetDynamicMusic", corpus_calls: 14 },
    Required { name: "IsDynamicMusic", corpus_calls: 2 },
    Required { name: "SetTimerUpdateMusic", corpus_calls: 4 },
    Required { name: "AddFactionMusic", corpus_calls: 4 },
    Required { name: "SetFactionMusic", corpus_calls: 4 },
    Required { name: "LockFactionMusic", corpus_calls: 8 },
    Required { name: "IsFactionLockedMusic", corpus_calls: 2 },
    Required { name: "SetActionLevelsMusic", corpus_calls: 8 },
    Required { name: "LockActionLevelMusic", corpus_calls: 15 },
    Required { name: "IsActionLevelLockedMusic", corpus_calls: 0 },
    Required { name: "SetHostilityDecayRateMusic", corpus_calls: 0 },
    Required { name: "SetSourceMusic", corpus_calls: 2 },
    Required { name: "SetSourceEnterMusic", corpus_calls: 0 },
    Required { name: "SetSourceExitMusic", corpus_calls: 0 },
    Required { name: "SetSourceMusicTransition", corpus_calls: 2 },
    Required { name: "ClearSourceMusicTransitions", corpus_calls: 2 },
    Required { name: "AddSourceMusicEntryState", corpus_calls: 2 },
    Required { name: "ClearSourceMusicEntryStates", corpus_calls: 2 },
    Required { name: "SetActionThresholdsMusic", corpus_calls: 8 },
    Required { name: "SetRootFactionRegionMusic", corpus_calls: 2 },
    Required { name: "SetHijackMusic", corpus_calls: 2 },
    Required { name: "ActivateFactionRegionMusic", corpus_calls: 2 },
    Required { name: "AddMusicState", corpus_calls: 58 },
    Required { name: "AddMusicTransition", corpus_calls: 66 },
    Required { name: "AddMusicSourcePlaylist", corpus_calls: 2 },
    Required { name: "ClearMusicSourcePlaylist", corpus_calls: 2 },
    Required { name: "RemoveMusicSourcePlaylist", corpus_calls: 0 },
    Required { name: "AddCueToMusicSourcePlaylist", corpus_calls: 2 },
    Required { name: "LoadBank", corpus_calls: 0 },
    Required { name: "UnloadBank", corpus_calls: 0 },
    Required { name: "LoadSoundBank", corpus_calls: 0 },
    Required { name: "LoadWaveBank", corpus_calls: 0 },
    Required { name: "UnloadSoundBank", corpus_calls: 0 },
    Required { name: "UnloadWaveBank", corpus_calls: 0 },
    Required { name: "LoadTempBank", corpus_calls: 2 },
    Required { name: "UnloadTempBank", corpus_calls: 2 },
    Required { name: "LoadBankWithCallback", corpus_calls: 2 },
    Required { name: "UnloadBankWithCallback", corpus_calls: 2 },
    Required { name: "RequestAmbienceBank", corpus_calls: 2 },
    Required { name: "SetStreamBlockDumping", corpus_calls: 0 },
    Required { name: "SilenceAmbience", corpus_calls: 0 },
    Required { name: "CueAmbience", corpus_calls: 2 },
    Required { name: "StopAmbience", corpus_calls: 2 },
    Required { name: "SetMessageFiltering", corpus_calls: 0 },
    Required { name: "DefineReverbPreset", corpus_calls: 2 },
    Required { name: "SetReverbPreset", corpus_calls: 4 },
    Required { name: "SetReverb", corpus_calls: 2 },
    Required { name: "SetLowPassFilterSettings", corpus_calls: 0 },
    Required { name: "SetLowPassFilter", corpus_calls: 0 },
    Required { name: "SetSurvivalMode", corpus_calls: 4 },
    Required { name: "SetVehicleEngineBoost", corpus_calls: 3 },
    Required { name: "SetCinematicMode", corpus_calls: 0 },
    Required { name: "ForceActionTransition", corpus_calls: 0 },
    Required { name: "GetMaxDuration", corpus_calls: 0 },
    Required { name: "ClearFadeCategories", corpus_calls: 0 },
    Required { name: "AddFadeCategory", corpus_calls: 0 },
    Required { name: "FadeCategoryDown", corpus_calls: 2 },
    Required { name: "FadeCategoryUp", corpus_calls: 2 },
    Required { name: "GetCategoryVolume", corpus_calls: 0 },
    Required { name: "ClearPitchCategories", corpus_calls: 0 },
    Required { name: "AddPitchCategory", corpus_calls: 0 },
    Required { name: "PitchCategoryActivate", corpus_calls: 2 },
    Required { name: "PitchCategoryDeactivate", corpus_calls: 2 },
    Required { name: "GetCategoryPitch", corpus_calls: 0 },
    Required { name: "SetSystemPause", corpus_calls: 0 },
    Required { name: "SetPauseFilter", corpus_calls: 0 },
    Required { name: "RegisterReadyCallback", corpus_calls: 2 },
    Required { name: "OpenStreamFile", corpus_calls: 4 },
    Required { name: "CloseStreamFile", corpus_calls: 2 },
    Required { name: "GetAudioDir", corpus_calls: 6 },
    Required { name: "OverrideUserMusic", corpus_calls: 1 },
    Required { name: "RestoreUserMusic", corpus_calls: 1 },
    Required { name: "StopAndFlushAllSounds", corpus_calls: 4 },
    Required { name: "SetMasterVolume", corpus_calls: 11 },
    Required { name: "_SummonEd", corpus_calls: 0 },
    Required { name: "_GetLibVersion", corpus_calls: 6 },
];

/// `0x005E3290`'s reads of `Sound.DefineReverbPreset`'s arguments: argument 1 a number (`0x59F820`), argument 2 a name
/// whose hash is not 0 (`0x59FB00`; a string, or a number read as its text), arguments 3..17 numbers (`0x59F780`).
fn reverb_preset_args_good(lua: &Lua, args: &MultiValue) -> bool {
    use mercs2_formats::hash::pandemic_hash_m2;
    if super::number_args::<1>(lua, args).is_none() {
        return false;
    }
    let named = match args.iter().nth(1) {
        Some(Value::String(s)) => pandemic_hash_m2(&s.to_string_lossy()) != 0,
        Some(Value::Number(n)) => pandemic_hash_m2(&n.to_string()) != 0,
        _ => false,
    };
    named && super::number_args::<15>(lua, &MultiValue::from_vec(args.iter().skip(2).cloned().collect())).is_some()
}

/// Cue playback + the dual-deck music FSM + category volumes, forwarded to the audio system through
/// [`crate::EngineHost`] (the real host backs it with `mercs2_audio::AudioEngine`). A `0` voice id
/// maps to Lua `nil`. The ~50 remaining faction/action/source-music + bank cfuncs are a later pass.
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    // --- cue playback ---
    // ⚠ The call shape is `Sound.CueSound(uEmitter, sCue)` / `Sound.StopSound(uEmitter, sCue)` — the
    // **emitter handle comes first**, and `0` is the "no emitter, play 2D" form:
    // `pmccon002.lua:164` `Sound.CueSound(uAlarm, "fol_alarm_bldg_01")`,
    // `pmccon001.lua:496` `Sound.CueSound(Pg.GetGuidByName("PMC001_EntourageScorpion"), "exp_bust_thru_wall")`,
    // `wifvzboundary.lua:87-89` `Sound.CueSound(0, "ui_static")` / `Sound.StopSound(0, "ui_static")`,
    // `mine.lua:64` `Sound.StopSound(uGuid, "wpn_bomb_timer_01_finalstage")`.
    //
    // An earlier single-`String` signature read the emitter as the cue name (silently playing cue
    // `"268435456"`); once `Pg.GetGuidByName` returns lightuserdata that same signature **raises**,
    // which would abort the caller's chain. Hence the explicit `(Guid, String)`.
    //
    // The emitter reaches the host: the shim (`FUN_005E0FF0`) posts `{object, cue hash}` and the
    // sound player starts the cue through the object's emitter record, whose emitter follows the
    // object every frame (`mercs2_audio::AudioEngine::cue_sound_on_object`); object 0 plays 2D.
    let h = host.clone();
    b.real("CueSound", lua.create_function(move |_, (emitter, cue): (Guid, String)| {
        Ok(voice_opt(h.borrow_mut().sound_cue(emitter.raw(), &cue)))
    })?)?;
    // Stop/pause are addressed by `(emitter, cue)`, but the host's stop is keyed by the voice id
    // `sound_cue` minted and there is no `(emitter, cue) → voice` index yet, so a cue-addressed stop
    // reaches no voice. Forwarding the emitter keeps the arity honest without inventing a mapping;
    // the index needs a host seam (burn-down).
    let h = host.clone();
    b.real("StopSound", lua.create_function(move |_, (emitter, _cue): (Guid, Option<String>)| {
        h.borrow_mut().sound_stop(emitter.raw());
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("PauseSound", lua.create_function(move |_, (emitter, _cue): (Guid, Option<String>)| {
        h.borrow_mut().sound_pause(emitter.raw());
        Ok(())
    })?)?;
    let h = host.clone();
    let said = std::cell::Cell::new(false);
    b.real("StopAndFlushAllSounds", lua.create_function(move |_, ()| {
        if !said.replace(true) {
            println!("[unported] 0x006034B0 0x0082FBF0 Sound.StopAndFlushAllSounds: the category stop and the flush are the host's, the running flag [0xDF67F4] is not read");
        }
        h.borrow_mut().sound_stop_all();
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("CueAmbience", lua.create_function(move |_, cue: String| Ok(voice_opt(h.borrow_mut().sound_cue_ambience(&cue))))?)?;
    let h = host.clone();
    b.real("StopAmbience", lua.create_function(move |_, ()| { h.borrow_mut().sound_stop_ambience(); Ok(()) })?)?;

    // --- category volumes / fades ---
    let h = host.clone();
    b.real("SetCategoryVolume", lua.create_function(move |_, (cat, vol): (String, f32)| { h.borrow_mut().sound_set_category_volume(&cat, vol); Ok(()) })?)?;
    let h = host.clone();
    b.real("SetMasterVolume", lua.create_function(move |_, vol: f32| { h.borrow_mut().sound_set_master_volume(vol); Ok(()) })?)?;
    let h = host.clone();
    b.real("FadeCategoryDown", lua.create_function(move |_, cat: String| { h.borrow_mut().sound_fade_category(&cat, true); Ok(()) })?)?;
    let h = host.clone();
    b.real("FadeCategoryUp", lua.create_function(move |_, cat: String| { h.borrow_mut().sound_fade_category(&cat, false); Ok(()) })?)?;

    // --- dual-deck music FSM ---
    let h = host.clone();
    b.real("TransitionMusic", lua.create_function(move |_, state: String| Ok(h.borrow_mut().sound_transition_music(&state)))?)?;
    let h = host.clone();
    // `Sound.AddMusicState(name, p1, p2, p3, p4, p5[, p6])` (`0x005E1FA0`): p1/p3/p4 read as floats
    // (`0x0059F780`), p2/p5 as integers truncated toward zero (`0x0059F820`, `cvttss2si`; p5 keeps its
    // low byte). A missing or non-numeric argument among the first five is an argument error
    // (`0x005E209B`); a missing 7th is 0.0 (`0x005E20C1`).
    b.real("AddMusicState", lua.create_function(move |_, (name, p1, p2, p3, p4, p5, p6): (String, f32, i32, f32, f32, i32, Option<f32>)| {
        let args = MusicStateArgs { p1, p2, p3, p4, p5: p5 as u8, p6: p6.unwrap_or(0.0) };
        h.borrow_mut().sound_add_music_state(&name, args).map_err(mercs2_luac::rt::Error::RuntimeError)
    })?)?;
    let h = host.clone();
    // `Sound.AddMusicTransition(from, to, a, b, c)` (`0x005E2110`): a float, b and c integers.
    b.real("AddMusicTransition", lua.create_function(move |_, (from, to, a, b, c): (String, String, f32, i32, i32)| {
        h.borrow_mut().sound_add_music_transition(&from, &to, a, b, c).map_err(mercs2_luac::rt::Error::RuntimeError)
    })?)?;
    let h = host.clone();
    // `Sound.AddFactionMusic(name)` (`0x005E1800`).
    b.real("AddFactionMusic", lua.create_function(move |_, name: String| {
        h.borrow_mut().sound_add_faction_music(&name).map_err(mercs2_luac::rt::Error::RuntimeError)
    })?)?;
    let h = host.clone();
    b.real("SetDynamicMusic", lua.create_function(move |_, on: bool| { h.borrow_mut().sound_set_dynamic_music(on); Ok(()) })?)?;
    let h = host.clone();
    b.real("IsDynamicMusic", lua.create_function(move |_, ()| Ok(h.borrow().sound_is_dynamic_music()))?)?;
    let h = host.clone();
    // `Sound.BindMusicCue(cue, state)` (`0x005E14A0`): the cue first, then the state.
    b.real("BindMusicCue", lua.create_function(move |_, (cue, state): (String, String)| {
        h.borrow_mut().sound_bind_music_cue(&cue, &state).map_err(mercs2_luac::rt::Error::RuntimeError)
    })?)?;
    let h = host.clone();
    // `Sound.ClearMusicCues(state)` (`0x005E1580`).
    b.real("ClearMusicCues", lua.create_function(move |_, state: String| { h.borrow_mut().sound_clear_music_cues(&state); Ok(()) })?)?;
    let h = host.clone();
    // `Sound.LockActionLevelMusic(lock)` (`0x005E1B00`): the boolean argument is required.
    b.real("LockActionLevelMusic", lua.create_function(move |_, lock: bool| { h.borrow_mut().sound_lock_action_level_music(lock); Ok(()) })?)?;
    let h = host.clone();
    // `Sound.SetFactionMusic(name)` (`0x005E1880`).
    b.real("SetFactionMusic", lua.create_function(move |_, name: String| { h.borrow_mut().sound_set_faction_music(&name); Ok(()) })?)?;
    let h = host.clone();
    // `Sound.ActivateFactionRegionMusic()` (`0x005E1CC0`).
    b.real("ActivateFactionRegionMusic", lua.create_function(move |_, ()| { h.borrow_mut().sound_activate_faction_region_music(); Ok(()) })?)?;
    let h = host.clone();
    // `Sound.SetRootFactionRegionMusic(name)` (`0x005E1C40`).
    b.real("SetRootFactionRegionMusic", lua.create_function(move |_, name: String| { h.borrow_mut().sound_set_root_faction_region_music(&name); Ok(()) })?)?;
    let h = host.clone();
    // `Sound.LockFactionMusic(lock)` (`0x005E18F0`): the boolean argument is required.
    b.real("LockFactionMusic", lua.create_function(move |_, lock: bool| { h.borrow_mut().sound_lock_faction_music(lock); Ok(()) })?)?;
    let h = host.clone();
    // `Sound.SetActionLevelsMusic(l1, l2, l3, l4)` (`0x005E19C0`): four floats, all required.
    b.real("SetActionLevelsMusic", lua.create_function(move |_, (l1, l2, l3, l4): (f32, f32, f32, f32)| {
        h.borrow_mut().sound_set_action_levels_music([l1, l2, l3, l4]);
        Ok(())
    })?)?;
    let h = host.clone();
    // `Sound.SetHostilityDecayRateMusic(rate)` (`0x005E1BD0`).
    b.real("SetHostilityDecayRateMusic", lua.create_function(move |_, rate: f32| { h.borrow_mut().sound_set_hostility_decay_rate_music(rate); Ok(()) })?)?;
    let h = host.clone();
    // `Sound.SetActionThresholdsMusic(state, t0, t1)` (`0x005E1E10`).
    b.real("SetActionThresholdsMusic", lua.create_function(move |_, (state, t0, t1): (String, f32, f32)| {
        h.borrow_mut().sound_set_action_thresholds_music(&state, t0, t1);
        Ok(())
    })?)?;
    let h = host.clone();
    // `Sound.SetHijackMusic(success, resume)` (`0x005E1ED0`).
    b.real("SetHijackMusic", lua.create_function(move |_, (success, resume): (String, String)| {
        h.borrow_mut().sound_set_hijack_music(&success, &resume);
        Ok(())
    })?)?;
    let h = host.clone();
    // `Sound.SetSourceMusic(state)` (`0x005E1CF0`).
    b.real("SetSourceMusic", lua.create_function(move |_, state: String| { h.borrow_mut().sound_set_source_music(&state); Ok(()) })?)?;
    let h = host.clone();
    // `Sound.AddSourceMusicEntryState(state)` (`0x005E1D60`).
    b.real("AddSourceMusicEntryState", lua.create_function(move |_, state: String| {
        h.borrow_mut().sound_add_source_music_entry_state(&state).map_err(mercs2_luac::rt::Error::RuntimeError)
    })?)?;
    let h = host.clone();
    // `Sound.ClearSourceMusicEntryStates()` (`0x005E1DF0`).
    b.real("ClearSourceMusicEntryStates", lua.create_function(move |_, ()| { h.borrow_mut().sound_clear_source_music_entry_states(); Ok(()) })?)?;

    // `Sound.LockListenerPosition(bLock)` (`FUN_005E1430`, `mrxsound.lua` Enter/ExitScopeView): while set,
    // the listener keeps its pose (`FUN_00608AA0` skips the camera at `0x00608ACE`).
    let h = host.clone();
    b.real("LockListenerPosition", lua.create_function(move |_, lock: bool| {
        h.borrow_mut().sound_lock_listener(lock);
        Ok(())
    })?)?;

    // --- info ---
    let h = host.clone();
    b.real("GetAudioDir", lua.create_function(move |_, ()| Ok(h.borrow().sound_audio_dir()))?)?;
    let h = host.clone();
    b.real("_GetLibVersion", lua.create_function(move |_, ()| Ok(h.borrow().sound_lib_version()))?)?;

    // --- test cue variants ---
    // `Sound.TestCueSound(sCue)` (shim `FUN_005E0DB0`) takes one argument, the cue name
    // (`FUN_0059FA40`, hashed by `FUN_00824270` at `0x005E0DFB`), and finds the object itself: local
    // player slot 0 (`FUN_006CD960(0)`, `0x005E0E04`: the first joined, local record's index `+0x2C`)
    // → that player (`FUN_006CDAF0`, `0x005E0E0A`) → its attached character `+0x20` (`0x005E0E16`) —
    // the lookup `Player.GetLocalCharacter()` with no argument makes (`0x005DE1F2`..`0x005DE21F`).
    // With no such player, or one with no character (`0x005E0E14` / `0x005E0E1B`), it posts nothing;
    // otherwise it posts the `CueSound` message `{0, character, 4, 0, −1.0, hash, 0}`
    // (`0x005E0E29`..`0x005E0E54`), so the cue plays on the character's emitter. It returns no value
    // (`xor eax, eax` at `0x005E0E5A`).
    let h = host.clone();
    b.real("TestCueSound", lua.create_function(move |_, cue: String| {
        let character = h.borrow().player_world_ref().and_then(|w| w.roster.local().map(|p| p.character));
        if let Some(character) = character.filter(|&c| c != 0) {
            h.borrow_mut().sound_cue(character, &cue);
        }
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("TestStopSound", lua.create_function(move |_, (emitter, _cue): (Guid, Option<String>)| {
        h.borrow_mut().sound_stop(emitter.raw());
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("TestPauseSound", lua.create_function(move |_, (emitter, _cue): (Guid, Option<String>)| {
        h.borrow_mut().sound_pause(emitter.raw());
        Ok(())
    })?)?;

    // --- faithful-default GETTERS (game reads the return; no host state modelled yet) ---
    // `Sound.IsFactionLockedMusic()` (`0x005E1960`) and `Sound.IsActionLevelLockedMusic()`
    // (`0x005E1B70`) return the lock bytes of the music system.
    let h = host.clone();
    b.real("IsFactionLockedMusic", lua.create_function(move |_, _: MultiValue| Ok(h.borrow().sound_is_faction_locked_music()))?)?;
    let h = host.clone();
    b.real("IsActionLevelLockedMusic", lua.create_function(move |_, _: MultiValue| Ok(h.borrow().sound_is_action_level_locked_music()))?)?;
    // cue length lookup → 0 duration (no bank metadata loaded).
    b.real("GetMaxDuration", lua.create_function(|_, _: MultiValue| Ok(0.0f32))?)?;
    // category volume/pitch reads → neutral (unity gain / unity pitch).
    b.real("GetCategoryVolume", lua.create_function(|_, _: MultiValue| Ok(1.0f32))?)?;
    b.real("GetCategoryPitch", lua.create_function(|_, _: MultiValue| Ok(1.0f32))?)?;
    // `Sound.OpenStreamFile(path, alias)` (`FUN_005E4020`) takes two strings and returns nothing;
    // `Sound.CloseStreamFile(name)` (`FUN_005E40D0`) takes one.
    let h = host.clone();
    b.real("OpenStreamFile", lua.create_function(move |_, (path, alias): (String, String)| {
        h.borrow_mut().sound_open_stream_file(&path, &alias);
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("CloseStreamFile", lua.create_function(move |_, (name, _alias): (String, Option<String>)| {
        h.borrow_mut().sound_close_stream_file(&name);
        Ok(())
    })?)?;

    // --- Category pitch → `AudioEngine::set_category_pitch`. ---
    let h = host.clone();
    b.real("SetCategoryPitch", lua.create_function(move |_, (cat, pitch, length): (String, f32, Option<f32>)| {
        h.borrow_mut().sound_set_category_pitch(&cat, pitch, length.unwrap_or(0.0));
        Ok(())
    })?)?;

    // --- Bank residency → the real `BankManager` (`AudioEngine::load_*/unload_bank`). Returns whether
    // the request was accepted; the Lua completion callback is deferred (banks tick to complete). ---
    for (verb, wave) in [("LoadBank", false), ("LoadSoundBank", false), ("LoadWaveBank", true), ("LoadTempBank", false)] {
        let h = host.clone();
        let is_wave = wave;
        b.real(verb, lua.create_function(move |_, name: String| {
            Ok(h.borrow_mut().sound_load_bank(&name, is_wave))
        })?)?;
    }
    for (verb, wave) in [("UnloadBank", false), ("UnloadSoundBank", false), ("UnloadWaveBank", true), ("UnloadTempBank", false)] {
        let h = host.clone();
        b.real(verb, lua.create_function(move |_, name: String| {
            Ok(h.borrow_mut().sound_unload_bank(&name, wave))
        })?)?;
    }
    // `MrxSoundBanks._SubmitAssetRequest` (`mrxsoundbanks.lua:58`) passes the bank, its type and
    // `_FlagAssetOpComplete`, and counts its batch down only when that runs, so the callback is kept.
    let callbacks: BankCallbacks = Rc::new(RefCell::new((0, BTreeMap::new())));
    lua.set_app_data(callbacks.clone());
    for (verb, load) in [("LoadBankWithCallback", true), ("UnloadBankWithCallback", false)] {
        let h = host.clone();
        let cbs = callbacks.clone();
        b.real(verb, lua.create_function(move |_, (name, kind, f, ctx): (String, Option<String>, Option<Function>, Option<Value>)| {
            let id = {
                let mut c = cbs.borrow_mut();
                c.0 += 1;
                c.0
            };
            let wave = kind.as_deref() == Some("wavebank");
            let accepted = h.borrow_mut().sound_bank_op_with_callback(&name, wave, load, id);
            if let (true, Some(f)) = (accepted, f) {
                cbs.borrow_mut().1.insert(id, (f, super::unpack_ctx(ctx)));
            }
            Ok(accepted)
        })?)?;
    }
    let h = host.clone();
    b.real("RequestAmbienceBank", lua.create_function(move |_, name: String| {
        Ok(h.borrow_mut().sound_request_ambience_bank(&name))
    })?)?;

    // --- source music, reverb/low-pass DSP, audio-mode toggles → recorded on `sound_cmd`; no mixer
    // or music director reads the log. ---
    // `0x005E3290` reads its 17 arguments and keeps none: argument 1 a number (`0x59F820`), argument 2 a name whose hash is
    // not 0 (`0x59FB00`), arguments 3..17 numbers (`0x59F780`). It answers nothing after a good read and one nil after a
    // bad one (`0x4B2A50`), and no engine system acts on it, so it says no `[unported]` line.
    let h = host.clone();
    b.real("DefineReverbPreset", lua.create_function(move |lua, args: MultiValue| {
        let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
        h.borrow_mut().sound_cmd("DefineReverbPreset", sa);
        Ok(super::nil_unless(reverb_preset_args_good(lua, &args)))
    })?)?;

    use super::NO_OP_BODY as NOP;
    for (name, cfunc) in [
        ("SetTimerUpdateMusic", 0x005E17A0),
        ("SetSourceEnterMusic", NOP),
        ("SetSourceExitMusic", NOP),
        ("SetSourceMusicTransition", NOP),
        ("ClearSourceMusicTransitions", NOP),
        ("AddMusicSourcePlaylist", 0x005E2230),
        ("ClearMusicSourcePlaylist", 0x005E22D0),
        ("RemoveMusicSourcePlaylist", 0x005E2340),
        ("AddCueToMusicSourcePlaylist", 0x005E23C0),
        ("SetStreamBlockDumping", 0x005E3010),
        ("SilenceAmbience", 0x005E3080),
        ("SetMessageFiltering", 0x005E31E0),
        ("SetReverbPreset", 0x005E34C0),
        ("SetReverb", 0x005E3540),
        ("SetLowPassFilterSettings", 0x005E35B0),
        ("SetLowPassFilter", 0x005E3670),
        ("SetSurvivalMode", 0x005E36E0),
        ("SetVehicleEngineBoost", 0x005E3770),
        ("SetCinematicMode", NOP),
        ("ForceActionTransition", 0x005E3830),
        ("ClearFadeCategories", 0x005E3900),
        ("AddFadeCategory", NOP),
        ("ClearPitchCategories", NOP),
        ("AddPitchCategory", NOP),
        ("PitchCategoryActivate", 0x005E3B80),
        ("PitchCategoryDeactivate", 0x005E3C90),
        ("SetSystemPause", 0x005E3DF0),
        ("SetPauseFilter", 0x005E3E70),
        ("RegisterReadyCallback", 0x005E3EE0),
        // `0x005E4180` calls `[0x19C6170]`'s vtable slot `+0x44` (`0xBE1D8C` holds `0x6C8210`, a lone `ret`) and returns no value.
        ("OverrideUserMusic", NOP),
        // `0x005E41C0` calls `[0x19C6170]`'s vtable slot `+0x48` (`0xBE1D90` holds `0x6C8210`, a lone `ret`) and returns no value.
        ("RestoreUserMusic", NOP),
        ("_SummonEd", NOP),
    ] {
        let h = host.clone();
        let unported = super::UnportedVerb::new(&format!("Sound.{name}"), cfunc);
        b.real(name, lua.create_function(move |_, args: MultiValue| {
            let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
            let acted = h.borrow_mut().sound_cmd(name, sa);
            unported.note(acted);
            Ok(())
        })?)?;
    }

    b.install_global(GLOBAL)
}
