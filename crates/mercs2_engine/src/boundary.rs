//! The play-area boundary in the player update `0x6A0770` (`0x6A0A62..0x6A0B1B`), for each player of the roster:
//! with the boundaries on (`[0xCF281A]`, the startup config's key `0x74EB1432`, 1 in the exe's data) the tick
//! `0x6A4BB0` ([`mercs2_player::boundary::boundary_tick`]), else a camera still out is cleared; then what the boundary
//! owes runs: `MrxUtil.SetBoundaryEffect`, `TextBufferAddMessage` and the boundary death `0x6A4E00`.

use std::cell::RefCell;
use std::rc::Rc;

use mercs2_player::boundary::{boundaries_off, boundary_tick, BoundaryAct, BoundaryGates};
use mercs2_player::NetAuthority;
use mercs2_script::mercs2_luac::rt::Value;
use mercs2_script::{EngineHost, ScriptHost};

use crate::script_host::{GameScriptHost, GuiPost};

type Host = Rc<RefCell<GameScriptHost>>;

/// `pandemic_hash_m2("MrxUtil")`, the module `0x5A0CC0` calls `SetBoundaryEffect` in (`0xA8395434`, name at `0xBB55DC`).
const MRXUTIL: u32 = 0xA839_5434;
/// `pandemic_hash_m2("ingame")`: the state `+0x450` must hold (`0x6A4BDA`).
const STATE_INGAME: u32 = 0x57B5_E35A;
/// The template the boundary death spawns at the character (`0x6A4E1D`, `0x672F60` by its name hash; the name is not
/// known).
const DEATH_TEMPLATE: u32 = 0x4D62_A088;

/// One frame of the boundary for every player, then its acts.
pub fn update(sh: &ScriptHost, host: &Host, enabled: bool, dt: f32) {
    // `0x6A0A62`: `0x6CDC90` (slot `[0x2459304]`, body `0x6BF3C0`) is true without a net session (`[0xDFBD75]` 0).
    if host.borrow().player().net != NetAuthority::Standalone {
        println!("[unported] 0x006BF3CC boundary gate in a net session: the session's bytes [0x1176190] / [0x117618B] (owner: Net stream) are not read, so the boundary does not run");
        return;
    }
    let players = host.borrow().player().roster.all_players();
    for player in players {
        tick_player(host, player, enabled, dt);
    }
    let acts = std::mem::take(&mut host.borrow_mut().player_mut().boundary_acts);
    for (slot, act) in acts {
        run_act(sh, host, slot, act);
    }
}

fn tick_player(host: &Host, player: u64, enabled: bool, dt: f32) {
    let mut h = host.borrow_mut();
    let Some((slot, character)) = h.player().roster.by_guid(player).map(|p| (p.slot, p.character)) else { return };
    if !enabled {
        let act = h.player().roster.by_guid(player).and_then(boundaries_off);
        let mut w = h.player_mut();
        if let Some(p) = w.roster.by_guid_mut(player) {
            p.boundary.out_of_bounds = false;
        }
        if let Some(act) = act {
            w.boundary_acts.push((slot, act));
        }
        return;
    }
    let gates = BoundaryGates {
        // `[0x1175FB0]+0x30`: the GUI manager's byte, which the port does not hold; 0 in both vz captures
        // (`b_dr_gates.txt`, `b_dr_walkout3_globals.txt`).
        gui_byte: false,
        in_game: h.play_state_hash() == Some(STATE_INGAME),
        invincible: h.damage_flags_word(character),
    };
    // `0x665AF0`, else the point `[0x11766F0]` (the origin in the captures).
    let at = h.boundary_transform(character).unwrap_or([0.0; 3]);
    let mut w = h.player_mut();
    let w = &mut *w;
    let Some(p) = w.roster.by_guid_mut(player) else { return };
    let set = &w.boundaries[usize::from(slot)];
    let acts = boundary_tick(p, set, gates, at, dt, &mut w.callbacks);
    w.boundary_acts.extend(acts.into_iter().map(|a| (slot, a)));
}

fn run_act(sh: &ScriptHost, host: &Host, slot: u8, act: BoundaryAct) {
    match act {
        BoundaryAct::Effect { out, opacity } => {
            // `0x5A0CC0`: a module not ready or a missing function calls nothing; its error is dropped.
            if let Err(e) = sh.call_object_script(MRXUTIL, "SetBoundaryEffect", vec![Value::Boolean(out), Value::Number(opacity)]) {
                println!("[boundary] MrxUtil.SetBoundaryEffect({out}, {opacity}): {e:?}");
            }
        }
        BoundaryAct::Message(text) => {
            // `TextBufferAddMessage` (x360 `0x8236EC70`): the event and its `sMessage`, for no player.
            host.borrow_mut().post_gui(GuiPost {
                event_type: "TextBufferAddMessage",
                player: None,
                fields: Vec::new(),
                texts: vec![("sMessage".to_string(), text.to_string())],
            });
        }
        BoundaryAct::VehiclePush => {
            println!("[unported] 0x006A5086 boundary push of player slot {slot}'s vehicle (0x6A5650 nearest point, the body's impulse 0x42BD90): not ported");
        }
        BoundaryAct::Death => death(host, slot),
    }
}

/// `0x6A4E00(player)`: the template `0x4D62A088` spawned at the character, a seated character put out (`0x53AD30(c,
/// 1)`), then the character killed (`0x42BE60`).
fn death(host: &Host, slot: u8) {
    let Some((character, seat)) = host.borrow().player().roster.get(u32::from(slot)).map(|p| (p.character, p.control_source)) else { return };
    let at = host.borrow().boundary_transform(character);
    if let Some(at) = at {
        let (guids, stream) = {
            let h = host.borrow();
            (h.guids(), h.stream())
        };
        let template = guids.borrow().key_by_name_hash(DEATH_TEMPLATE);
        match (template, stream) {
            (Some(t), Some(sw)) => {
                // `0x6746D0(world, template, place, no rotation, 0, 0)`: Pg.Spawn's call with its net flag 0.
                if let Err(e) = sw.borrow_mut().spawn(t, at, 0.0, false, false) {
                    println!("[boundary] 0x006A4E35 the death's spawn of 0x{t:08X}: {e}");
                }
            }
            (None, _) => println!("[boundary] 0x006A4E22 no template of name hash 0x{DEATH_TEMPLATE:08X} (0x672F60): nothing spawned"),
            (_, None) => println!("[boundary] 0x006A4E35 no streaming world: the death's template is not spawned"),
        }
    }
    if seat as i64 > 0 {
        if let Ok(c) = u32::try_from(character) {
            host.borrow_mut().exit_now(c);
        }
    }
    if host.borrow().rt_human_flags(character).is_some_and(|f| f & 0x800 != 0) {
        println!("[unported] 0x004F9E10 boundary death of 0x{character:08X}: its RTHuman +0x3C bit 0x800 call (owner: humans) is not ported");
    }
    println!("[unported] 0x006A4E72 boundary death of 0x{character:08X}: its RuntimeHijackState row (0x17C0468, owner: vehicle hijack) is not held, so MrxActionHijack.ActionHijackCancel is not called for it");
    host.borrow_mut().object_kill(character);
}
