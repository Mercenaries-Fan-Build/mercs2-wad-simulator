//! `Net` engine binding namespace — luaL_Reg table VA 0x00b998d0, 92 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("Net")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.

use mercs2_luac::rt::{Lua, Result as LuaResult};

use crate::SharedHost;
use super::{Installed, NsBuilder, Required};

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "Net";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "Net";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b998d0;

/// The verbs [`install`] records, with their original cfuncs.
const RECORDED: &[(&str, u32)] = &[
    ("IsEnabled", 0x005C6710),
    ("IsDedicated", 0x005C6850),
    ("ShouldPlayOnline", 0x005CAD50),
    ("DialogBoxPlayOffline", 0x005CAD90),
    ("DialogBoxMustBeSignInToLive", 0x005CAE40),
    ("IsOnlineEnabled", 0x005CACC0),
    ("DialogBoxPlayLocal", 0x005CAD90),
    ("ResetServerList", 0x005C6A40),
    ("EnterFriendsLobby", 0x005C6910),
    ("SendEvent_ShowMessage", 0x005C6DF0),
    ("SendEvent_AddObjective", super::NO_OP_BODY),
    ("SendEvent_RemoveObjective", super::NO_OP_BODY),
    ("SendEvent_AddRadarObjective", 0x005C7150),
    ("SendEvent_RemoveRadarObjective", 0x005C79F0),
    ("SendEvent_AddMarkerObjective", 0x005C74B0),
    ("SendEvent_RemoveMarkerObjective", 0x005C7BA0),
    ("SendEvent_AddPdaObjective", 0x005C77E0),
    ("SendEvent_RemovePdaObjective", 0x005C7AC0),
    ("SetLastHeroTeleportLocation", 0x005C8040),
    ("SendEvent_TeleportPlayer", 0x005C7C70),
    ("SendEvent_TeleportPlayerToHardPoint", 0x005C7E00),
    ("SendEvent_Fanfare", 0x005C8180),
    ("SendEvent_CloseFanfare", 0x005C84C0),
    ("SendEvent_ObjectiveMessage", 0x005C8530),
    ("SendEvent_Support", 0x005C8680),
    ("SendEvent_RecruitsUnlocked", 0x005CB560),
    ("SendEvent_RevivePlayer", 0x005C8900),
    ("SendEvent_SetObjectiveTraySlotText", 0x005C8A90),
    ("SendEvent_SetObjectiveTraySlotImage", 0x005C8C20),
    ("SendEvent_ClearObjectiveTraySlot", 0x005C8DF0),
    ("SendEvent_ShowMovie", 0x005C8F50),
    ("KickPlayer", 0x005C91E0),
    ("SendEvent_AddDangerousBuilding", 0x005C9290),
    ("SendEvent_RemoveDangerousBuilding", 0x005C93B0),
    ("SendEvent_SetOccupiedDangerousBuilding", 0x005C94C0),
    ("SendEvent_AddRandomDangerousBuilding", 0x005C9560),
    ("SendEvent_TextFanfare", 0x005C9600),
    ("SendEvent_CardFanfare", 0x005C97D0),
    ("SendEvent_HVTFanfare", 0x005C9990),
    ("SendEvent_UnlockFanfare", 0x005C9B20),
    ("SendEvent_BatchUnlockFanfare", 0x005C9CD0),
    ("SendEvent_ForceClientTether", 0x005C9E80),
    ("SendEvent_PursuitMessage", 0x005C9EF0),
    ("SetPursuitReportingState", 0x005CA020),
    ("SendEvent_AddHqPdaBlip", 0x005CA490),
    ("SendEvent_RemoveHqPdaBlip", 0x005CA6B0),
    ("SendEvent_AddPmcPdaBlip", 0x005CA760),
    ("SendEvent_RemovePmcPdaBlip", 0x005CA900),
    ("SendEvent_AddPDAMission", 0x005CA130),
    ("SendEvent_RemovePDAMission", 0x005CA3F0),
    ("LoadMissionSpiel", 0x005CAE80),
    ("UnloadMissionSpiel", 0x005CAFF0),
    ("SetBriefingInterior", 0x005CB080),
    ("SetBriefingStarters", 0x005CB100),
    ("SetBriefingCheapCinematic", 0x005CB370),
    ("SetLoadingScreen", 0x005CB450),
    ("SetShootingGalleryBorder", 0x005CB4D0),
    ("SetTutorialMessage", 0x005CB880),
    ("SendEvent_JoinPOForceRequest", 0x005CB800),
    ("SendCustomEvent", 0x005CA990),
    ("DoneReloadingLayers", 0x005CB900),
    ("UpdatePresence", 0x005CB710),
];

pub const REQUIRED: &[Required] = &[
    Required { name: "IsPlatformConnected", corpus_calls: 2 },
    Required { name: "IsMultiplayer", corpus_calls: 20 },
    Required { name: "IsConnectedToInternet", corpus_calls: 1 },
    Required { name: "IsEnabled", corpus_calls: 0 },
    Required { name: "IsActive", corpus_calls: 24 },
    Required { name: "IsLobby", corpus_calls: 0 },
    Required { name: "IsClient", corpus_calls: 169 },
    Required { name: "IsServer", corpus_calls: 284 },
    Required { name: "IsDedicated", corpus_calls: 0 },
    Required { name: "AutoLobby", corpus_calls: 2 },
    Required { name: "AutoClient", corpus_calls: 2 },
    Required { name: "AutoServer", corpus_calls: 2 },
    Required { name: "GetHostName", corpus_calls: 4 },
    Required { name: "IsMatchmakingInternet", corpus_calls: 10 },
    Required { name: "IsOnlineConnected", corpus_calls: 4 },
    Required { name: "ShouldPlayOnline", corpus_calls: 0 },
    Required { name: "DialogBoxPlayOffline", corpus_calls: 0 },
    Required { name: "DialogBoxMustBeSignInToLive", corpus_calls: 0 },
    Required { name: "IsOnlineEnabled", corpus_calls: 0 },
    Required { name: "DialogBoxPlayLocal", corpus_calls: 0 },
    Required { name: "EnterLobby", corpus_calls: 4 },
    Required { name: "ResetServerList", corpus_calls: 0 },
    Required { name: "ConnectToServer", corpus_calls: 10 },
    Required { name: "StartServer", corpus_calls: 4 },
    Required { name: "Stop", corpus_calls: 4 },
    Required { name: "QuitGame", corpus_calls: 5 },
    Required { name: "EnterFriendsLobby", corpus_calls: 2 },
    Required { name: "ExitFriendsLobby", corpus_calls: 2 },
    Required { name: "SendEvent_ShowMessage", corpus_calls: 1 },
    Required { name: "SendEvent_AddObjective", corpus_calls: 0 },
    Required { name: "SendEvent_RemoveObjective", corpus_calls: 1 },
    Required { name: "SendEvent_AddRadarObjective", corpus_calls: 3 },
    Required { name: "SendEvent_RemoveRadarObjective", corpus_calls: 3 },
    Required { name: "SendEvent_AddMarkerObjective", corpus_calls: 22 },
    Required { name: "SendEvent_RemoveMarkerObjective", corpus_calls: 26 },
    Required { name: "SendEvent_AddPdaObjective", corpus_calls: 1 },
    Required { name: "SendEvent_RemovePdaObjective", corpus_calls: 1 },
    Required { name: "SetLastHeroTeleportLocation", corpus_calls: 1 },
    Required { name: "SendEvent_TeleportPlayer", corpus_calls: 1 },
    Required { name: "SendEvent_TeleportPlayerToHardPoint", corpus_calls: 1 },
    Required { name: "SendEvent_Fanfare", corpus_calls: 1 },
    Required { name: "SendEvent_CloseFanfare", corpus_calls: 1 },
    Required { name: "SendEvent_ObjectiveMessage", corpus_calls: 2 },
    Required { name: "SendEvent_Support", corpus_calls: 1 },
    Required { name: "SendEvent_AddSupportItem", corpus_calls: 1 },
    Required { name: "SendEvent_RemoveSupportItem", corpus_calls: 1 },
    Required { name: "SendEvent_RecruitsUnlocked", corpus_calls: 5 },
    Required { name: "SendEvent_RevivePlayer", corpus_calls: 4 },
    Required { name: "SendEvent_RequestPosition", corpus_calls: 2 },
    Required { name: "SendEvent_SetObjectiveTraySlotText", corpus_calls: 2 },
    Required { name: "SendEvent_SetObjectiveTraySlotImage", corpus_calls: 1 },
    Required { name: "SendEvent_ClearObjectiveTraySlot", corpus_calls: 1 },
    Required { name: "SendEvent_ShowMovie", corpus_calls: 2 },
    Required { name: "SendEvent_HideMovie", corpus_calls: 2 },
    Required { name: "BeginLayerEventGroup", corpus_calls: 2 },
    Required { name: "EndLayerEventGroup", corpus_calls: 2 },
    Required { name: "GrantAchievement", corpus_calls: 3 },
    Required { name: "KickPlayer", corpus_calls: 0 },
    Required { name: "ApplyCachedFactionRelations", corpus_calls: 2 },
    Required { name: "SendEvent_EnableHeroWeapons", corpus_calls: 0 },
    Required { name: "SendEvent_AddDangerousBuilding", corpus_calls: 1 },
    Required { name: "SendEvent_RemoveDangerousBuilding", corpus_calls: 1 },
    Required { name: "SendEvent_SetOccupiedDangerousBuilding", corpus_calls: 1 },
    Required { name: "SendEvent_AddRandomDangerousBuilding", corpus_calls: 1 },
    Required { name: "SendEvent_TextFanfare", corpus_calls: 1 },
    Required { name: "SendEvent_CardFanfare", corpus_calls: 1 },
    Required { name: "SendEvent_HVTFanfare", corpus_calls: 1 },
    Required { name: "SendEvent_UnlockFanfare", corpus_calls: 1 },
    Required { name: "SendEvent_BatchUnlockFanfare", corpus_calls: 2 },
    Required { name: "SendEvent_ForceClientTether", corpus_calls: 1 },
    Required { name: "SendEvent_PursuitMessage", corpus_calls: 3 },
    Required { name: "SetPursuitReportingState", corpus_calls: 4 },
    Required { name: "SendEvent_AddHqPdaBlip", corpus_calls: 1 },
    Required { name: "SendEvent_RemoveHqPdaBlip", corpus_calls: 1 },
    Required { name: "SendEvent_AddPmcPdaBlip", corpus_calls: 2 },
    Required { name: "SendEvent_RemovePmcPdaBlip", corpus_calls: 2 },
    Required { name: "SendEvent_AddPDAMission", corpus_calls: 2 },
    Required { name: "SendEvent_RemovePDAMission", corpus_calls: 3 },
    Required { name: "LoadMissionSpiel", corpus_calls: 2 },
    Required { name: "UnloadMissionSpiel", corpus_calls: 2 },
    Required { name: "SetBriefingInterior", corpus_calls: 8 },
    Required { name: "SetBriefingStarters", corpus_calls: 4 },
    Required { name: "SetBriefingCheapCinematic", corpus_calls: 10 },
    Required { name: "SetLoadingScreen", corpus_calls: 15 },
    Required { name: "SetShootingGalleryBorder", corpus_calls: 1 },
    Required { name: "SetTutorialMessage", corpus_calls: 2 },
    Required { name: "SendEvent_JoinPOForceRequest", corpus_calls: 1 },
    Required { name: "SendCustomEvent", corpus_calls: 191 },
    Required { name: "DoneReloadingLayers", corpus_calls: 6 },
    Required { name: "IsReadyToTether", corpus_calls: 1 },
    Required { name: "HasPlayerUnlockedCode", corpus_calls: 3 },
    Required { name: "UpdatePresence", corpus_calls: 0 },
];

/// The net-state bytes the `Net` cfuncs test before they call engine code: `[0xDFBD74]`, `[0xDFBD77]`, `[0xDFBD78]`.
/// Their writer is `0x6CECF0` (`0x6CEEBA` stores `0xDFBD74`); no other lane's state is modelled here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetGates {
    /// `[0xDFBD74]`.
    pub b74: u8,
    /// `[0xDFBD77]`.
    pub b77: u8,
    /// `[0xDFBD78]`.
    pub b78: u8,
}

impl NetGates {
    /// The bytes in the mid-mission single-player memory dump (`dump-read 0xDFBD74`: `01 00 00 00 01 01`).
    pub const SINGLE_PLAYER: NetGates = NetGates { b74: 1, b77: 0, b78: 1 };
}

/// One argument of a call into engine code that another area holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallArg {
    /// A plain word.
    Word(u32),
    /// An address constant of the exe's image (a pointer to a static string).
    Addr(u32),
    /// The word the exe loads from this global at the call (an engine object pointer).
    Load(u32),
    /// The leading bytes of a record the callee receives by pointer.
    Bytes(Vec<u8>),
}

/// A call a cfunc makes into engine code the port does not have. The binding says `[unported] 0x<callee>` for it
/// and leaves out what the callee would do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineCall {
    /// The callee's address.
    pub callee: u32,
    /// Its arguments in the order the exe passes them (a register argument first).
    pub args: Vec<CallArg>,
}

/// `0x4BDE40`: appends a 0xD0-byte record to the local net-event ring; the record's first word is the event kind.
const POST_NET_EVENT: u32 = 0x004B_DE40;

fn post_net_event(record: Vec<u8>) -> EngineCall {
    EngineCall { callee: POST_NET_EVENT, args: vec![CallArg::Bytes(record)] }
}

/// `0x5C69E0` `Net.EnterLobby`: posts net event 0 (`0x5C69E0`); the cfunc then pushes true.
pub fn enter_lobby() -> Vec<EngineCall> {
    vec![post_net_event(0u32.to_le_bytes().to_vec())]
}

/// `0x5C6980` `Net.ExitFriendsLobby`: posts net event 0x2A (`0x5C6992`); the cfunc then pushes true.
pub fn exit_friends_lobby() -> Vec<EngineCall> {
    vec![post_net_event(0x2Au32.to_le_bytes().to_vec())]
}

/// `0x5C8A50` `Net.SendEvent_RequestPosition`: calls `0x6C2A00` with no argument when `[0xDFBD74]` is non-zero
/// (`0x5C8A57`); the cfunc then pushes true.
pub fn request_position(g: NetGates) -> Vec<EngineCall> {
    if g.b74 != 0 {
        vec![EngineCall { callee: 0x006C_2A00, args: vec![] }]
    } else {
        vec![]
    }
}

/// `0x5C9080` `Net.SendEvent_HideMovie`: when `[0xDFBD74]` and `[0xDFBD78]` are both non-zero, calls `0x700710` with
/// the empty string `0xBA8B09` in `eax`, the object at `[0x11761A0]` and three zero words (`0x5C9093..0x5C90AC`);
/// the cfunc then pushes true.
pub fn hide_movie(g: NetGates) -> Vec<EngineCall> {
    if g.b74 != 0 && g.b78 != 0 {
        vec![EngineCall {
            callee: 0x0070_0710,
            args: vec![CallArg::Addr(0x00BA_8B09), CallArg::Load(0x0117_61A0), CallArg::Word(0), CallArg::Word(0), CallArg::Word(0)],
        }]
    } else {
        vec![]
    }
}

/// `0x5C90F0` `Net.BeginLayerEventGroup`: calls `0x6F9BF0` with no argument when `[0xDFBD77]` is zero (`0x5C90F7`);
/// the cfunc then pushes true.
pub fn begin_layer_event_group(g: NetGates) -> Vec<EngineCall> {
    if g.b77 == 0 {
        vec![EngineCall { callee: 0x006F_9BF0, args: vec![] }]
    } else {
        vec![]
    }
}

/// `0x5C9130` `Net.EndLayerEventGroup`: calls `0x6F9C90` with no argument when `[0xDFBD77]` is zero; the cfunc then
/// pushes true.
pub fn end_layer_event_group(g: NetGates) -> Vec<EngineCall> {
    if g.b77 == 0 {
        vec![EngineCall { callee: 0x006F_9C90, args: vec![] }]
    } else {
        vec![]
    }
}

/// `0x5C9210` `Net.ApplyCachedFactionRelations`: calls `0x6F8AE0` with no argument; the cfunc then pushes true.
pub fn apply_cached_faction_relations() -> Vec<EngineCall> {
    vec![EngineCall { callee: 0x006F_8AE0, args: vec![] }]
}

/// `0x5C9170` `Net.GrantAchievement`: `name` is argument 1 read as a string (`0x59FA40`), `None` when that read
/// fails. A name posts net event 0x32 with the name copied by `strncpy(…, 0x7F)` into the record's bytes 4..0x83
/// (zero-padded) and byte 0x83 zero; the record is 0x84 bytes here (`0x5C91AB..0x5C91C9`). The cfunc pushes nothing.
pub fn grant_achievement(name: Option<&[u8]>) -> Vec<EngineCall> {
    let Some(name) = name else { return vec![] };
    let mut record = vec![0u8; 0x84];
    record[..4].copy_from_slice(&0x32u32.to_le_bytes());
    let n = name.len().min(0x7F);
    record[4..4 + n].copy_from_slice(&name[..n]);
    vec![post_net_event(record)]
}

/// `0x5C7040`: the hash a `Net.SendEvent_*` cfunc gives a name argument. The Pandemic name hash (`0x824270`), unless
/// the text is `0`, `x` or `X`, then eight hexadecimal digits of either case: then the digits' value
/// (`0x5C7051..0x5C70xx`).
pub fn name_or_hex_hash(text: &[u8]) -> u32 {
    let hash = mercs2_formats::hash::pandemic_hash_m2_bytes(text);
    let hex_form = text.len() == 10
        && text[0] == b'0'
        && text[1].eq_ignore_ascii_case(&b'x')
        && text[2..].iter().all(|c| c.to_ascii_lowercase().is_ascii_hexdigit());
    if !hex_form {
        return hash;
    }
    text[2..].iter().fold(0u32, |acc, c| acc.wrapping_mul(16).wrapping_add((*c as char).to_digit(16).unwrap_or(0)))
}

/// The cfuncs of this file that call engine code and answer true: `(verb, original cfunc, the calls it makes)`.
type PushTrue = fn(NetGates) -> Vec<EngineCall>;

const PUSH_TRUE: &[(&str, u32, PushTrue)] = &[
    ("ExitFriendsLobby", 0x005C6980, |_| exit_friends_lobby()),
    ("SendEvent_RequestPosition", 0x005C8A50, request_position),
    ("SendEvent_HideMovie", 0x005C9080, hide_movie),
    ("BeginLayerEventGroup", 0x005C90F0, begin_layer_event_group),
    ("EndLayerEventGroup", 0x005C9130, end_layer_event_group),
    ("ApplyCachedFactionRelations", 0x005C9210, |_| apply_cached_faction_relations()),
];

/// Say `[unported] 0x<callee>` for each engine call the first time it is made.
fn say_unported(calls: &[EngineCall], said: &std::cell::RefCell<Vec<u32>>) {
    for c in calls {
        if !said.borrow().contains(&c.callee) {
            said.borrow_mut().push(c.callee);
            println!("[unported] 0x{:08X}", c.callee);
        }
    }
}

/// Session/host query getters that gate control flow in the game Lua and therefore need real bodies
/// returning the single-player-faithful default. All of these are `false` in an SP boot; `IsServer`
/// (below) is the lone `true` because the retail engine runs the local SP game as its own authoritative
/// server (scripts guard authoritative logic with `if Net.IsServer() then ...`).
///
/// Notes on the corpus-confirmed values:
/// - `IsActive` → `false`: `pircon002.lua:475` splits the mission cash reward in half and sets a
///   Player2 bonus when `Net.IsActive()`; the `else` branch (full reward, no P2) is the SP path. A
///   `true` here would silently halve SP rewards.
/// - `IsMultiplayer`/`IsClient` → `false`: SP is a single local player, never a joined client.
/// - `AutoClient`/`AutoServer`/`AutoLobby` → `false`: `gamebootstrap.Start()` only auto-connects /
///   auto-hosts when these are set; `false` routes a normal boot to the shell / `LoadLevel` path.
/// - `IsPlatformConnected`/`IsConnectedToInternet`/`IsMatchmakingInternet`/`IsOnlineConnected` →
///   `false`: no online/matchmaking session in an offline SP boot.
/// - `IsReadyToTether` → `false`: co-op tether has no meaning without a second player.
/// - `HasPlayerUnlockedCode` → `false`: retail default until the player enters a promo/unlock code
///   (gates the extra wardrobe outfit in `wifpmcinterior.lua`).

/// SP-faithful boot slice. The control-flow session/host getters get real bodies returning the SP
/// default (`IsServer` → `true`; everything in [`REAL_FALSE_GETTERS`] → `false`). Every other cfunc —
/// replication (`SendCustomEvent`, all `SendEvent_*`), lobby/session control (`StartServer`,
/// `ConnectToServer`, `EnterLobby`, …), the net-routed briefing/HUD setters, telemetry
/// (`GrantAchievement`, `UpdatePresence`) and the uncalled online-dialog helpers — is a faithful
/// no-op stub for a single-player boot. The `mercs2_net` session/host model is wired at a separate
/// seam, deliberately not here.
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    // Session-mode getters → the real NetState (default: SP is its own offline server).
    let h = host.clone();
    b.real("IsServer", lua.create_function(move |_, ()| Ok(h.borrow().net_is_server()))?)?;
    let h = host.clone();
    b.real("IsClient", lua.create_function(move |_, ()| Ok(h.borrow().net_is_client()))?)?;
    let h = host.clone();
    b.real("IsActive", lua.create_function(move |_, ()| Ok(h.borrow().net_is_active()))?)?;
    let h = host.clone();
    b.real("IsMultiplayer", lua.create_function(move |_, ()| Ok(h.borrow().net_is_multiplayer()))?)?;
    let h = host.clone();
    b.real("IsLobby", lua.create_function(move |_, ()| Ok(h.borrow().net_is_lobby()))?)?;
    let h = host.clone();
    b.real("GetHostName", lua.create_function(move |_, ()| Ok(h.borrow().net_host_name()))?)?;

    // Registered by the console builds only (PS3 `0x005370B8`); the DLC levels' sound bootstraps call it
    // (`dlctest01_soundbootstrap.lua:188`).
    let h = host.clone();
    b.extra(
        "DLCGetMountPoint",
        lua.create_function(move |_, ()| h.borrow().net_dlc_mount_point().map_err(|e| mercs2_luac::rt::Error::RuntimeError(format!("Net.DLCGetMountPoint: {e}"))))?,
    )?;

    // Session control → the real NetState.
    let h = host.clone();
    b.real("StartServer", lua.create_function(move |_, _: mercs2_luac::rt::MultiValue| { h.borrow_mut().net_session_start("server", None); Ok(()) })?)?;
    let h = host.clone();
    b.real("ConnectToServer", lua.create_function(move |_, hn: Option<String>| { h.borrow_mut().net_session_start("client", hn.as_deref()); Ok(()) })?)?;
    let h = host.clone();
    // `0x5C69E0`: posts net event 0 ([`enter_lobby`]; the host's session start stands for it) and pushes true.
    let said_lobby = std::cell::RefCell::new(Vec::<u32>::new());
    b.real("EnterLobby", lua.create_function(move |_, _: mercs2_luac::rt::MultiValue| {
        say_unported(&enter_lobby(), &said_lobby);
        h.borrow_mut().net_session_start("lobby", None);
        Ok(true)
    })?)?;
    // Questions, not commands: `0x5C6850` answers false and `ShellBootstrap.Start` branches on it.
    for name in ["AutoServer", "AutoClient", "AutoLobby"] {
        b.real(name, lua.create_function(|_, _: mercs2_luac::rt::MultiValue| Ok(false))?)?;
    }
    let h = host.clone();
    b.real("Stop", lua.create_function(move |_, _: mercs2_luac::rt::MultiValue| { h.borrow_mut().net_stop(); Ok(()) })?)?;
    // `Net.QuitGame()` (`0x5C6D90`): posts the session's quit (event 5, `0x4BDE40`) and answers true.
    let h = host.clone();
    b.real("QuitGame", lua.create_function(move |_, _: mercs2_luac::rt::MultiValue| {
        h.borrow_mut().net_quit_game();
        Ok(true)
    })?)?;

    // Offline platform/matchmaking getters — all false in an offline single-player boot.
    const OFFLINE_FALSE: &[&str] = &[
        "IsConnectedToInternet", "IsPlatformConnected", "IsMatchmakingInternet", "IsOnlineConnected",
        "IsReadyToTether", "HasPlayerUnlockedCode",
    ];
    for &name in OFFLINE_FALSE {
        b.real(name, lua.create_function(|_, ()| Ok(false))?)?;
    }

    // `0x5C9250` pushes true and does nothing else.
    for name in ["SendEvent_AddSupportItem", "SendEvent_RemoveSupportItem", "SendEvent_EnableHeroWeapons"] {
        b.real(name, lua.create_function(|_, _: mercs2_luac::rt::MultiValue| Ok(true))?)?;
    }

    // The cfuncs that call engine code of other areas and push true: each says `[unported] 0x<callee>` for the call it
    // leaves out (the first time) and records the verb on `net_event`.
    let said = std::rc::Rc::new(std::cell::RefCell::new(Vec::<u32>::new()));
    for &(name, _cfunc, calls) in PUSH_TRUE {
        let h = host.clone();
        let said = said.clone();
        b.real(name, lua.create_function(move |_, args: mercs2_luac::rt::MultiValue| {
            say_unported(&calls(NetGates::SINGLE_PLAYER), &said);
            let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
            h.borrow_mut().net_event(name, sa);
            Ok(true)
        })?)?;
    }
    // `0x5C9170`: argument 1 as a string (`0x59FA40`: a string, or a number's text); the cfunc pushes nothing.
    let h = host.clone();
    let said_grant = said.clone();
    b.real("GrantAchievement", lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
        let name = match args.iter().next() {
            Some(v @ (mercs2_luac::rt::Value::String(_) | mercs2_luac::rt::Value::Number(_))) => lua.coerce_string(v.clone())?,
            _ => None,
        };
        let name_bytes = name.as_ref().map(|s| s.as_bytes().to_vec());
        say_unported(&grant_achievement(name_bytes.as_deref()), &said_grant);
        let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
        h.borrow_mut().net_event("GrantAchievement", sa);
        Ok(())
    })?)?;

    // Mission events, online dialogs, presence → recorded on `net_event`; nothing reads the log.
    for &(name, cfunc) in RECORDED {
        let h = host.clone();
        let unported = super::UnportedVerb::new(&format!("Net.{name}"), cfunc);
        b.real(name, lua.create_function(move |_, args: mercs2_luac::rt::MultiValue| {
            let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
            let acted = h.borrow_mut().net_event(name, sa);
            unported.note(acted);
            Ok(())
        })?)?;
    }

    b.install_global(GLOBAL)
}

/// The lane i2_script_01's `Net` bindings against the exe's own bytes: each test reads the vectors file that
/// `mercs2_probe fn-vectors` wrote for one exe function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), runs the
/// port's item on the same inputs and compares what the exe pushed on the Lua stack and the calls it made into engine
/// code (recorded by stubs) with what the port's item gives. Regenerate a file with
/// `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`
/// (`005c7040` also takes `--dump <mid-mission dump>`).
#[cfg(test)]
mod fn_vectors_i2_script_01 {
    use std::cell::RefCell;
    use std::rc::Rc;

    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    use super::*;
    use crate::{EngineHost, ScriptHost, SharedHost};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// Every case must have returned.
    fn all_returned(v: &Vectors) -> Vec<&Case> {
        let other = v.cases.iter().filter(|c| c.end != End::Returned).count();
        assert_eq!(other, 0, "every case must return");
        assert!(!v.cases.is_empty(), "the vectors file has cases");
        v.cases.iter().collect()
    }

    /// The little-endian word at byte `off` of a captured block.
    fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    /// One recorded call: the stub's address and, per argument, its word and the bytes behind it (if declared).
    struct Recorded {
        at: u32,
        words: Vec<u32>,
        bytes: Vec<Option<Vec<u8>>>,
    }

    /// The stubs the header declares: `(address, per-argument byte count or None for a plain word)`.
    fn stubs(v: &Vectors) -> Vec<(u32, Vec<Option<usize>>)> {
        let mut out = Vec::new();
        for (k, val) in &v.header {
            if k != "stub" {
                continue;
            }
            // `<i> <name> at=0x<addr> args=<name>:<word|N>,...`
            let at = val.split_whitespace().find_map(|t| t.strip_prefix("at=0x")).expect("stub address");
            let args = val.split_whitespace().find_map(|t| t.strip_prefix("args=")).unwrap_or("");
            let list = args
                .split(',')
                .filter(|a| !a.is_empty())
                .map(|a| {
                    let (_, n) = a.rsplit_once(':').expect("arg is name:kind");
                    if n == "word" { None } else { Some(n.parse::<usize>().expect("byte count")) }
                })
                .collect();
            out.push((u32::from_str_radix(at, 16).expect("hex address"), list));
        }
        out
    }

    /// Decode the `calls` capture (`outputs[idx]`): `u32 count`, then per call `u32 stub index, u32 return address`
    /// and per argument its word followed by its bytes when the stub declares them.
    fn calls(v: &Vectors, c: &Case, idx: usize) -> Vec<Recorded> {
        let stubs = stubs(v);
        let b = &c.outputs[idx];
        let n = word_at(b, 0) as usize;
        let mut off = 4;
        let mut out = Vec::new();
        for _ in 0..n {
            let (at, args) = &stubs[word_at(b, off) as usize];
            off += 8;
            let (mut words, mut bytes) = (Vec::new(), Vec::new());
            for a in args {
                words.push(word_at(b, off));
                off += 4;
                bytes.push(a.map(|len| {
                    let s = b[off..off + len].to_vec();
                    off += len;
                    s
                }));
            }
            out.push(Recorded { at: *at, words, bytes });
        }
        assert_eq!(off, b.len(), "the calls capture is read to its end");
        out
    }

    /// The port's calls against the exe's recorded ones: the same callees in the same order with the same arguments.
    /// `loads` gives the word the spec poked at each global a `CallArg::Load` names.
    fn same_calls(port: &[EngineCall], exe: &[Recorded], loads: &[(u32, u32)], case: u32) {
        assert_eq!(port.len(), exe.len(), "the number of engine calls, case {case}");
        for (p, e) in port.iter().zip(exe) {
            assert_eq!(p.callee, e.at, "the callee, case {case}");
            assert_eq!(p.args.len(), e.words.len(), "the argument count of 0x{:08X}, case {case}", p.callee);
            for (i, a) in p.args.iter().enumerate() {
                match a {
                    CallArg::Word(w) | CallArg::Addr(w) => assert_eq!(*w, e.words[i], "argument {i}, case {case}"),
                    CallArg::Load(g) => {
                        let want = loads.iter().find(|(a, _)| a == g).expect("the spec pokes this global").1;
                        assert_eq!(want, e.words[i], "loaded argument {i}, case {case}");
                    }
                    CallArg::Bytes(b) => assert_eq!(Some(b), e.bytes[i].as_ref(), "record bytes of argument {i}, case {case}"),
                }
            }
        }
    }

    /// The host the bindings run on; every method the `Net` verbs under test reach keeps the trait's default.
    struct NetHost {
        guids: Rc<RefCell<mercs2_core::GuidMap>>,
    }

    impl EngineHost for NetHost {
        fn pg_spawn_from_camera(&mut self, _: &crate::CameraSpawnArgs) -> Result<u64, String> {
            Err("this host models no camera".to_string())
        }
        fn pg_find_point_from_camera(&mut self, _: &crate::CameraPointArgs) -> Result<Option<[f32; 3]>, String> {
            Err("this host models no camera".to_string())
        }
        fn log(&mut self, _source: &str, _msg: &str) {}
        fn guids(&self) -> Rc<RefCell<mercs2_core::GuidMap>> {
            self.guids.clone()
        }
        fn object_activation_state(&self, _guid: u64) -> Option<u8> {
            None
        }
        fn object_has_ai_row(&self, _guid: u64) -> bool {
            false
        }
        fn object_ai_agent_live(&self, _guid: u64) -> bool {
            false
        }
        fn object_physics_owner_links(&self, _guid: u64) -> Option<usize> {
            None
        }
        fn object_hibernation_distance(&self, _guid: u64) -> f32 {
            -1.0
        }
        fn get_level_name(&self) -> String {
            "vz".into()
        }
        fn guid_by_name(&mut self, _name: &str) -> u64 {
            0
        }
        fn pg_spawn(&mut self, _spawn: &crate::SpawnArgs) -> Result<u64, String> {
            Ok(1)
        }
        fn object_set_name(&mut self, _guid: u64, _name: &str) {}
        fn object_set_position(&mut self, _guid: u64, _pos: [f32; 3]) {}
        fn object_set_yaw(&mut self, _guid: u64, _yaw: f32) {}
        fn teleport_hero(&mut self, _pos: [f32; 3]) {}
    }

    fn bare_host() -> ScriptHost {
        let host: SharedHost = Rc::new(RefCell::new(NetHost { guids: Rc::default() }));
        let sh = ScriptHost::bare().expect("bare host");
        sh.register_engine_reported(host).expect("register engine");
        sh
    }

    /// Checks the exe pushed the boolean true: returns 1, the top moved by 8 and the slot holds value 1 with tag 1
    /// (LUA_TBOOLEAN). `l_in` is the input index of the lua_State block, `out_l` and `out_stk` the output indexes of
    /// its capture and the stack block's. The frame block `ci` is not compared: it is the C API's own call-frame
    /// bookkeeping, which the port's Lua VM does not keep.
    fn pushed_true(c: &Case, l_in: usize, out_l: usize, out_stk: usize) {
        let (l_in, l_out, stk) = (&c.inputs[l_in], &c.outputs[out_l], &c.outputs[out_stk]);
        assert_eq!(word_at(&c.outputs[0], 0), 1, "the exe returns 1, case {}", c.index);
        let top_in = word_at(l_in, 8);
        assert_eq!(word_at(l_out, 8), top_in + 8, "one value pushed, case {}", c.index);
        assert_eq!(word_at(stk, 0x40), 1, "boolean true, case {}", c.index);
        assert_eq!(word_at(stk, 0x44), 1, "LUA_TBOOLEAN tag, case {}", c.index);
    }

    /// The port's binding answers exactly one value, true.
    fn binding_pushes_true(sh: &ScriptHost, call: &str) {
        let count: f64 = sh.eval(&format!("return select('#', {call})")).expect("eval");
        assert_eq!(count, 1.0, "{call} returns one value");
        let v: bool = sh.eval(&format!("return {call}")).expect("eval");
        assert!(v, "{call} returns true");
    }

    /// `0x005C6980` `Net.ExitFriendsLobby`: posts net event 0x2A and pushes true.
    #[test]
    fn fn_005c6980_exit_friends_lobby() {
        let v = load(include_str!("../../tests/fn_vectors/005c6980.vec"), "0x005c6980");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.ExitFriendsLobby()");
        for c in all_returned(&v) {
            pushed_true(c, 0, 1, 2);
            same_calls(&exit_friends_lobby(), &calls(&v, c, 3), &[], c.index);
        }
    }

    /// `0x005C69E0` `Net.EnterLobby`: posts net event 0 and pushes true. The port's binding keeps its host session
    /// start for the event and answers the exe's true.
    #[test]
    fn fn_005c69e0_enter_lobby() {
        let v = load(include_str!("../../tests/fn_vectors/005c69e0.vec"), "0x005c69e0");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.EnterLobby()");
        for c in all_returned(&v) {
            pushed_true(c, 0, 1, 2);
            same_calls(&enter_lobby(), &calls(&v, c, 3), &[], c.index);
        }
    }

    /// `0x005C8A50` `Net.SendEvent_RequestPosition`: calls `0x6C2A00` when `[0xDFBD74]` is non-zero, pushes true.
    #[test]
    fn fn_005c8a50_request_position() {
        let v = load(include_str!("../../tests/fn_vectors/005c8a50.vec"), "0x005c8a50");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.SendEvent_RequestPosition()");
        for c in all_returned(&v) {
            // inputs: gate, L, ci, stk. outputs: eax, L, stk, calls.
            pushed_true(c, 1, 1, 2);
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: 0 };
            same_calls(&request_position(g), &calls(&v, c, 3), &[], c.index);
        }
    }

    /// `0x005C9080` `Net.SendEvent_HideMovie`: with `[0xDFBD74]` and `[0xDFBD78]` both non-zero calls `0x700710`;
    /// pushes true.
    #[test]
    fn fn_005c9080_hide_movie() {
        let v = load(include_str!("../../tests/fn_vectors/005c9080.vec"), "0x005c9080");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.SendEvent_HideMovie()");
        for c in all_returned(&v) {
            // inputs: gate (8 bytes: 74 at 0, 78 at 4), L, ci, stk.
            pushed_true(c, 1, 1, 2);
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: c.inputs[0][4] };
            // The spec pokes the word 0x01234560 at [0x11761A0].
            let loads = [(0x0117_61A0u32, 0x0123_4560u32)];
            same_calls(&hide_movie(g), &calls(&v, c, 3), &loads, c.index);
        }
    }

    /// `0x005C90F0` `Net.BeginLayerEventGroup`: calls `0x6F9BF0` when `[0xDFBD77]` is zero; pushes true.
    #[test]
    fn fn_005c90f0_begin_layer_event_group() {
        let v = load(include_str!("../../tests/fn_vectors/005c90f0.vec"), "0x005c90f0");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.BeginLayerEventGroup()");
        for c in all_returned(&v) {
            pushed_true(c, 1, 1, 2);
            let g = NetGates { b74: 0, b77: c.inputs[0][3], b78: 0 };
            same_calls(&begin_layer_event_group(g), &calls(&v, c, 3), &[], c.index);
        }
    }

    /// `0x005C9130` `Net.EndLayerEventGroup`: calls `0x6F9C90` when `[0xDFBD77]` is zero; pushes true.
    #[test]
    fn fn_005c9130_end_layer_event_group() {
        let v = load(include_str!("../../tests/fn_vectors/005c9130.vec"), "0x005c9130");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.EndLayerEventGroup()");
        for c in all_returned(&v) {
            pushed_true(c, 1, 1, 2);
            let g = NetGates { b74: 0, b77: c.inputs[0][3], b78: 0 };
            same_calls(&end_layer_event_group(g), &calls(&v, c, 3), &[], c.index);
        }
    }

    /// `0x005C9210` `Net.ApplyCachedFactionRelations`: calls `0x6F8AE0`; pushes true.
    #[test]
    fn fn_005c9210_apply_cached_faction_relations() {
        let v = load(include_str!("../../tests/fn_vectors/005c9210.vec"), "0x005c9210");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.ApplyCachedFactionRelations()");
        for c in all_returned(&v) {
            pushed_true(c, 0, 1, 2);
            same_calls(&apply_cached_faction_relations(), &calls(&v, c, 3), &[], c.index);
        }
    }

    /// `0x005C9250` (`SendEvent_AddSupportItem`, `SendEvent_RemoveSupportItem`, `SendEvent_EnableHeroWeapons`): pushes
    /// true.
    #[test]
    fn fn_005c9250_push_true() {
        let v = load(include_str!("../../tests/fn_vectors/005c9250.vec"), "0x005c9250");
        let sh = bare_host();
        for call in ["Net.SendEvent_AddSupportItem()", "Net.SendEvent_RemoveSupportItem()", "Net.SendEvent_EnableHeroWeapons()"] {
            binding_pushes_true(&sh, call);
        }
        for c in all_returned(&v) {
            pushed_true(c, 0, 1, 2);
        }
    }

    /// `0x005C9170` `Net.GrantAchievement`: argument 1 as a string; a string posts net event 0x32 with the name in a
    /// 0x84-byte record; nothing is pushed and the cfunc returns 0. The vectors' cases are strings, nil, a boolean and
    /// a light userdata; the exe's number path (tag 3, `0x865B30`) is not in them.
    #[test]
    fn fn_005c9170_grant_achievement() {
        let v = load(include_str!("../../tests/fn_vectors/005c9170.vec"), "0x005c9170");
        let sh = bare_host();
        let none: f64 = sh.eval("return select('#', Net.GrantAchievement('x'))").expect("eval");
        assert_eq!(none, 0.0, "the binding returns no value");
        for c in all_returned(&v) {
            // inputs: L, ci, stk, s. outputs: eax, L, stk, calls.
            assert_eq!(word_at(&c.outputs[0], 0), 0, "the exe returns 0, case {}", c.index);
            assert_eq!(word_at(&c.outputs[1], 8), word_at(&c.inputs[0], 8), "nothing pushed, case {}", c.index);
            let tag = word_at(&c.inputs[2], 4);
            let s = &c.inputs[3];
            let name: Option<&[u8]> = if tag == 4 {
                let chars = &s[0x10..];
                Some(&chars[..chars.iter().position(|b| *b == 0).expect("the string ends")])
            } else {
                None
            };
            same_calls(&grant_achievement(name), &calls(&v, c, 3), &[], c.index);
            if let Some(n) = name {
                let lua_arg: String = n.iter().map(|b| format!("\\{b:03}")).collect();
                let r: Result<(), _> = sh.eval(&format!("Net.GrantAchievement(\"{lua_arg}\")"));
                assert!(r.is_ok(), "the binding accepts the string, case {}", c.index);
            }
        }
    }

    /// `0x005C7040`: the name hash, or the value of a `0x` + eight hex digits text.
    #[test]
    fn fn_005c7040_name_or_hex_hash() {
        let v = load(include_str!("../../tests/fn_vectors/005c7040.vec"), "0x005c7040");
        for c in all_returned(&v) {
            let s = &c.inputs[0];
            let text = &s[..s.iter().position(|b| *b == 0).expect("the text ends")];
            assert_eq!(name_or_hex_hash(text), word_at(&c.outputs[0], 0), "the result, case {}", c.index);
        }
    }
}
