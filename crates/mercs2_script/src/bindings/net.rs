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
    ("SendEvent_AddObjective", super::NO_OP_BODY),
    ("SendEvent_RemoveObjective", super::NO_OP_BODY),
    ("SendEvent_TeleportPlayerToHardPoint", 0x005C7E00),
    ("KickPlayer", 0x005C91E0),
    ("SendEvent_AddHqPdaBlip", 0x005CA490),
    ("SendEvent_AddPmcPdaBlip", 0x005CA760),
    ("SendEvent_AddPDAMission", 0x005CA130),
    ("LoadMissionSpiel", 0x005CAE80),
    ("SetBriefingStarters", 0x005CB100),
    ("SetLoadingScreen", 0x005CB450),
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

    /// The gates of the host's session: `[0xDFBD77]` is set when the session mode is 1 (`Net.IsClient`) and `[0xDFBD78]`
    /// when it is 2 (`Net.IsServer`), both stored by `0x6CECF0`. `[0xDFBD74]` (the session object exists with flags
    /// `& 3 == 3`) has no host method: it is taken as set, as in the single-player dump.
    pub fn from_host(client: bool, server: bool) -> NetGates {
        NetGates { b74: 1, b77: u8::from(client), b78: u8::from(server) }
    }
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
    /// A pointer to these characters, which end in a NUL.
    Text(Vec<u8>),
    /// The address of the member object at this offset inside the object whose pointer the exe loads from the global
    /// (`lea ecx, [obj + offset]`).
    Member(u32, u32),
    /// A word whose low byte is this value; its other three bytes are uninitialised stack in the exe (`0x5CB039`
    /// pushes the dword at a stack slot of which only the low byte was written).
    LowByte(u8),
    /// The word the exe loads from this global into `eax` and then `xor al, al`s: the word with its low byte cleared.
    LoadLowByteCleared(u32),
    /// The word the named callee returned.
    Result(u32),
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

/// `0x5CACC0` (`Net.IsMatchmakingInternet`, `Net.IsOnlineEnabled`): the boolean pushed is `[0xDFBD74] != 0` and the
/// session-mode word `[0x17C0BC8]` (written by `0x6B30A2`) equal to 1.
pub fn online_matchmaking(b74: u8, mode: u32) -> bool {
    b74 != 0 && mode == 1
}

/// `0x5CAD10` (`Net.IsPlatformConnected`, `Net.IsConnectedToInternet`, `Net.IsOnlineConnected`): the boolean pushed is
/// `[0x17C0BBF] != 0` (written by `0x6C8F3C`).
pub fn online_platform_flag(flag: u8) -> bool {
    flag != 0
}

/// `0x5CB6B0` `Net.HasPlayerUnlockedCode`: with `[0xDFBD74]` and `[0x17C0BBF]` both non-zero the cfunc pushes
/// `[0xDFBD98] != 0` (through `0x4B86E0`); otherwise it pushes false.
pub fn has_player_unlocked_code(b74: u8, online: u8, code: u8) -> bool {
    b74 != 0 && online != 0 && code != 0
}

/// What a cfunc leaves for Lua: a boolean it pushed (and returns 1), or a result count it returns with nothing pushed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CfuncReturn {
    /// A boolean pushed on the Lua stack; the cfunc returns 1.
    Pushed(bool),
    /// No push; the cfunc returns this many results.
    Count(u32),
}

/// Offset of the byte `Net.IsReadyToTether` tests in the object at `[0x1176158]`.
pub const TETHER_READY_FLAG_OFFSET: usize = 0x39;

/// `0x5CB950` `Net.IsReadyToTether`: with `[0xDFBD74]` and `[0xDFBD77]` both non-zero it returns the count
/// `byte [[0x1176158] + 0x39] != 0` and pushes nothing (`ready_flag` is that byte); otherwise it pushes true.
pub fn is_ready_to_tether(g: NetGates, ready_flag: u8) -> CfuncReturn {
    if g.b74 != 0 && g.b77 != 0 {
        CfuncReturn::Count(u32::from(ready_flag != 0))
    } else {
        CfuncReturn::Pushed(true)
    }
}

/// Offsets in the object at `[0x1176164]` that `Net.DoneReloadingLayers` clears.
pub const DONE_RELOADING_LAYERS_CLEARS: [usize; 2] = [0x5550, 0x5552];

/// `0x5CB900` `Net.DoneReloadingLayers`: when `[0xDFBD78]` is non-zero it stores 0 at `+0x5550` and `+0x5552` of the
/// object at `[0x1176164]` (`obj`, at least 0x5553 bytes); the cfunc then pushes true.
pub fn done_reloading_layers(g: NetGates, obj: &mut [u8]) {
    if g.b78 != 0 {
        for off in DONE_RELOADING_LAYERS_CLEARS {
            if let Some(b) = obj.get_mut(off) {
                *b = 0;
            }
        }
    }
}

/// `0x5C9E80` `Net.SendEvent_ForceClientTether`: when `[0xDFBD74]` is non-zero it calls `0x6B9F90` with a 0x3C-byte
/// record on its stack (`u32 0x24`, then 0x38 zero bytes); the cfunc then pushes true.
pub fn force_client_tether(g: NetGates) -> Vec<EngineCall> {
    if g.b74 == 0 {
        return vec![];
    }
    let mut record = vec![0u8; 0x3C];
    record[..4].copy_from_slice(&0x24u32.to_le_bytes());
    vec![EngineCall { callee: 0x006B_9F90, args: vec![CallArg::Bytes(record)] }]
}

/// `0x5CB800` `Net.SendEvent_JoinPOForceRequest`: with `[0xDFBD74]` and `[0xDFBD78]` both non-zero it calls
/// `0x6C2930` with the object word at `[0x1176158]` and the cfunc pushes true; otherwise it calls nothing and pushes
/// false. Returns the calls and the pushed boolean.
pub fn join_po_force_request(g: NetGates) -> (Vec<EngineCall>, bool) {
    if g.b74 != 0 && g.b78 != 0 {
        (vec![EngineCall { callee: 0x006C_2930, args: vec![CallArg::Load(0x0117_6158)] }], true)
    } else {
        (vec![], false)
    }
}

/// The empty string `0xBA8B09` a cfunc passes on when its string argument cannot be read.
const EMPTY_STRING: u32 = 0x00BA_8B09;

/// `0x59F6D0`: argument 1 as a boolean. Nil reads false and a boolean reads itself; any other value, or no argument,
/// fails (`None`).
pub fn read_bool_arg(arg: Option<&mercs2_luac::rt::Value>) -> Option<bool> {
    match arg {
        Some(mercs2_luac::rt::Value::Nil) => Some(false),
        Some(mercs2_luac::rt::Value::Boolean(b)) => Some(*b),
        _ => None,
    }
}

/// `0x59FA40`: argument 1 as a string; a string reads itself and a number reads as its text; any other value, or no
/// argument, fails (`None`).
pub fn read_string_arg(lua: &Lua, arg: Option<&mercs2_luac::rt::Value>) -> LuaResult<Option<Vec<u8>>> {
    match arg {
        Some(v @ (mercs2_luac::rt::Value::String(_) | mercs2_luac::rt::Value::Number(_))) => {
            Ok(lua.coerce_string(v.clone())?.map(|s| s.as_bytes().to_vec()))
        }
        _ => Ok(None),
    }
}

/// How a cfunc hands a string it read to engine code: a pointer to the characters, or the empty string when the read
/// failed (`0x5CB0B2`, `0x5CB8B2`).
fn name_or_empty(name: Option<&[u8]>) -> CallArg {
    match name {
        Some(n) => CallArg::Text(n.to_vec()),
        None => CallArg::Addr(EMPTY_STRING),
    }
}

/// `cvttss2si`: a float truncated to a 32-bit integer; a NaN or a value outside the range gives `0x80000000`.
pub fn cvttss2si(f: f32) -> i32 {
    if f.is_nan() || f >= 2_147_483_648.0 || f < -2_147_483_648.0 {
        i32::MIN
    } else {
        f as i32
    }
}

/// `0x59F820`: argument 1 as an integer: a number, or a numeric string, truncated by `cvttss2si`; any other value, or
/// no argument, fails (`None`).
pub fn read_int_arg(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> Option<i32> {
    super::number_args::<1>(lua, args).map(|[f]| cvttss2si(f))
}

/// `0x5CA3F0` `Net.SendEvent_RemovePDAMission`: with both gates set, `value` is argument 1 read as an integer; a failed
/// read (`None`) makes the cfunc push nil and return 1 (`0x4B2A50`) and the function returns `None`. A good read
/// calls `0x700B10` with the object word `[0x11761A0]` and the value, then `0x700CC0` with the same two; the cfunc then
/// pushes true. With a gate zero nothing is read or called.
pub fn remove_pda_mission(g: NetGates, value: Option<i32>) -> Option<Vec<EngineCall>> {
    if g.b74 == 0 || g.b78 == 0 {
        return Some(vec![]);
    }
    let v = u32::from_le_bytes(value?.to_le_bytes());
    Some(vec![
        EngineCall { callee: 0x0070_0B10, args: vec![CallArg::Load(0x0117_61A0), CallArg::Word(v)] },
        EngineCall { callee: 0x0070_0CC0, args: vec![CallArg::Load(0x0117_61A0), CallArg::Word(v)] },
    ])
}

/// `0x5CA6B0` `Net.SendEvent_RemoveHqPdaBlip`: with both gates set, argument 1 is read as an integer (`value`); a
/// failed read (`None`) makes the cfunc push nil and return 1 (`0x4B2A50`). A good read calls `0x6FC200` with `edx` = a
/// 0x3C-byte record (`u32 0x13`, the value's low byte at +4, zeros after); the cfunc then pushes true.
pub fn remove_hq_pda_blip(g: NetGates, value: Option<i32>) -> Option<Vec<EngineCall>> {
    if g.b74 == 0 || g.b78 == 0 {
        return Some(vec![]);
    }
    let mut record = vec![0u8; 0x3C];
    record[..4].copy_from_slice(&0x13u32.to_le_bytes());
    record[4] = value?.to_le_bytes()[0];
    Some(vec![EngineCall { callee: 0x006F_C200, args: vec![CallArg::Bytes(record)] }])
}

/// What `0x5C9EF0` reads: the first integer, the optional name and the last integer.
pub type PursuitArgs = (i32, Option<Vec<u8>>, i32);

/// The arguments of `0x5C9EF0` as it reads them: argument 1 as an integer (`0x59F820`; `None` when the read fails),
/// then argument 2 as a string (`0x59FA40`; the next integer is read from argument 3 only after a good string read,
/// otherwise from argument 2), then an integer that is 0 when its read fails.
pub fn read_pursuit_args(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<Option<PursuitArgs>> {
    let Some(first) = read_int_arg(lua, args) else { return Ok(None) };
    let rest: Vec<mercs2_luac::rt::Value> = args.iter().skip(1).cloned().collect();
    let name = read_string_arg(lua, rest.first())?;
    let skip = usize::from(name.is_some());
    let last = read_int_arg(lua, &mercs2_luac::rt::MultiValue::from_vec(rest.into_iter().skip(skip).collect())).unwrap_or(0);
    Ok(Some((first, name, last)))
}

/// `0x5C9EF0` `Net.SendEvent_PursuitMessage`: with both gates set and the arguments read (`read_pursuit_args`; `None`
/// makes the cfunc push nil and return 1), it calls `0x6FC5C0` with `edx` = the name's characters (the empty string
/// when its read failed), `esi` = a zeroed 0x3C-byte record and the stack words first, last; when `0x6FC5C0` answers
/// non-zero (`accepted`) it calls `0x6B9F90` with the record. The cfunc then pushes true.
pub fn pursuit_message(g: NetGates, parsed: Option<(i32, Option<&[u8]>, i32)>, accepted: bool) -> Option<Vec<EngineCall>> {
    if g.b74 == 0 || g.b78 == 0 {
        return Some(vec![]);
    }
    let (first, name, last) = parsed?;
    let mut calls = vec![EngineCall {
        callee: 0x006F_C5C0,
        args: vec![
            name_or_empty(name),
            CallArg::Bytes(vec![0u8; 0x3C]),
            CallArg::Word(u32::from_le_bytes(first.to_le_bytes())),
            CallArg::Word(u32::from_le_bytes(last.to_le_bytes())),
        ],
    }];
    if accepted {
        calls.push(EngineCall { callee: 0x006B_9F90, args: vec![CallArg::Bytes(vec![0u8; 0x3C])] });
    }
    Some(calls)
}

/// The argument readers `0x59F820`, `0x59F780`, `0x59FA40`, `0x59F6D0` and `0x5A0000` walking the arguments of a cfunc:
/// a good read takes one argument and moves the index on; the cfunc decides what a failed read does (stop, or skip the
/// argument and use a default).
pub struct ArgCursor<'a> {
    lua: &'a Lua,
    vals: Vec<mercs2_luac::rt::Value>,
    idx: usize,
}

impl<'a> ArgCursor<'a> {
    /// Starts at argument 1.
    pub fn new(lua: &'a Lua, args: &mercs2_luac::rt::MultiValue) -> Self {
        ArgCursor { lua, vals: args.iter().cloned().collect(), idx: 0 }
    }

    fn cur(&self) -> Option<&mercs2_luac::rt::Value> {
        self.vals.get(self.idx)
    }

    fn one(&self) -> mercs2_luac::rt::MultiValue {
        mercs2_luac::rt::MultiValue::from_vec(self.cur().cloned().into_iter().collect())
    }

    /// Moves past one argument the cfunc did not read.
    pub fn skip(&mut self) {
        self.idx += 1;
    }

    /// A read after which the cfunc moves to the next argument whether it succeeds or not.
    pub fn every<T>(&mut self, read: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        let r = read(self);
        if r.is_none() {
            self.skip();
        }
        r
    }

    /// `0x5A01F0`: the argument as a table.
    pub fn table(&mut self) -> Option<mercs2_luac::rt::Table> {
        let r = match self.cur() {
            Some(mercs2_luac::rt::Value::Table(t)) => Some(t.clone()),
            _ => None,
        };
        if r.is_some() {
            self.idx += 1;
        }
        r
    }

    /// `0x59F820`.
    pub fn int(&mut self) -> Option<i32> {
        let r = read_int_arg(self.lua, &self.one());
        if r.is_some() {
            self.idx += 1;
        }
        r
    }

    /// `0x59F780`.
    pub fn float(&mut self) -> Option<f32> {
        let r = super::number_args::<1>(self.lua, &self.one()).map(|[f]| f);
        if r.is_some() {
            self.idx += 1;
        }
        r
    }

    /// `0x59FA40`.
    pub fn string(&mut self) -> LuaResult<Option<Vec<u8>>> {
        let r = read_string_arg(self.lua, self.cur())?;
        if r.is_some() {
            self.idx += 1;
        }
        Ok(r)
    }

    /// `0x59F6D0`.
    pub fn boolean(&mut self) -> Option<bool> {
        let r = read_bool_arg(self.cur());
        if r.is_some() {
            self.idx += 1;
        }
        r
    }

    /// `0x5A0000`: a light userdata reads as its 32-bit word.
    pub fn userdata(&mut self) -> Option<u32> {
        let r = match self.cur() {
            Some(mercs2_luac::rt::Value::LightUserData(ud)) => Some(ud.0 as usize as u32),
            _ => None,
        };
        if r.is_some() {
            self.idx += 1;
        }
        r
    }
}

/// A zeroed 0x3C-byte record, as the fanfare cfuncs build on their stack before the record builder fills it.
fn zero_record() -> CallArg {
    CallArg::Bytes(vec![0u8; 0x3C])
}

/// The call that posts a fanfare record (`0x6B9F90`).
fn post_record() -> EngineCall {
    EngineCall { callee: 0x006B_9F90, args: vec![zero_record()] }
}

/// What `0x5C9990` (`Net.SendEvent_HVTFanfare`) reads: an integer, two strings and three integers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HvtFanfare {
    /// Argument 1.
    pub first: i32,
    /// Argument 2, the faction id (`0x6FBFD0` takes its characters in `ecx`, loaded at `0x5C9AC9`).
    pub faction: Vec<u8>,
    /// Argument 3.
    pub text: Vec<u8>,
    /// Arguments 4..6.
    pub rest: [i32; 3],
}

/// `0x5C9990`'s argument reads; any failed read is `None` (the cfunc pushes nil).
pub fn read_hvt_fanfare(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<Option<HvtFanfare>> {
    let mut c = ArgCursor::new(lua, args);
    let Some(first) = c.int() else { return Ok(None) };
    let Some(faction) = c.string()? else { return Ok(None) };
    let Some(text) = c.string()? else { return Ok(None) };
    let (Some(a), Some(b), Some(d)) = (c.int(), c.int(), c.int()) else { return Ok(None) };
    Ok(Some(HvtFanfare { first, faction, text, rest: [a, b, d] }))
}

fn int_word(v: i32) -> CallArg {
    CallArg::Word(u32::from_le_bytes(v.to_le_bytes()))
}

/// `0x5C9990` `Net.SendEvent_HVTFanfare`: with `[0xDFBD74]` set and the arguments read (`None` makes the cfunc push nil),
/// calls `0x6FBFD0` (`edi` = a zeroed 0x3C-byte record, `ecx` = the faction id; stack: the first integer, the text, the
/// three integers) and `0x6B9F90` with the record; the cfunc then pushes true.
pub fn hvt_fanfare(g: NetGates, parsed: Option<&HvtFanfare>) -> Option<Vec<EngineCall>> {
    if g.b74 == 0 {
        return Some(vec![]);
    }
    let p = parsed?;
    Some(vec![
        EngineCall {
            callee: 0x006F_BFD0,
            args: vec![
                zero_record(),
                CallArg::Text(p.faction.clone()),
                int_word(p.first),
                CallArg::Text(p.text.clone()),
                int_word(p.rest[0]),
                int_word(p.rest[1]),
                int_word(p.rest[2]),
            ],
        },
        post_record(),
    ])
}

/// What `0x5C9B20` (`Net.SendEvent_UnlockFanfare`) reads: a string, two strings (empty when unreadable), an integer, a
/// light userdata word and an integer (each 0 when unreadable).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnlockFanfare {
    /// Argument 1.
    pub first: Vec<u8>,
    /// Arguments 2 and 3.
    pub names: [Option<Vec<u8>>; 2],
    /// Argument 4.
    pub int4: i32,
    /// Argument 5.
    pub word5: u32,
    /// Argument 6.
    pub int6: i32,
}

/// `0x5C9B20`'s argument reads; a failed first read is `None`.
pub fn read_unlock_fanfare(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<Option<UnlockFanfare>> {
    let mut c = ArgCursor::new(lua, args);
    let Some(first) = c.string()? else { return Ok(None) };
    let mut names = [None, None];
    for slot in names.iter_mut() {
        *slot = c.string()?;
        if slot.is_none() {
            c.skip();
        }
    }
    let int4 = c.int().unwrap_or_else(|| {
        c.skip();
        0
    });
    let word5 = c.userdata().unwrap_or_else(|| {
        c.skip();
        0
    });
    let int6 = c.int().unwrap_or(0);
    Ok(Some(UnlockFanfare { first, names, int4, word5, int6 }))
}

/// `0x5C9B20` `Net.SendEvent_UnlockFanfare`: with `[0xDFBD74]` set and the first string read (`None` makes the cfunc push
/// nil), calls `0x6FC020` (`eax` = the first string; stack: a zeroed 0x3C-byte record, the two names, the integer, the
/// word, the integer) and `0x6B9F90` with the record; the cfunc then pushes true.
pub fn unlock_fanfare(g: NetGates, parsed: Option<&UnlockFanfare>) -> Option<Vec<EngineCall>> {
    if g.b74 == 0 {
        return Some(vec![]);
    }
    let p = parsed?;
    Some(vec![
        EngineCall {
            callee: 0x006F_C020,
            args: vec![
                CallArg::Text(p.first.clone()),
                zero_record(),
                name_or_empty(p.names[0].as_deref()),
                name_or_empty(p.names[1].as_deref()),
                int_word(p.int4),
                CallArg::Word(p.word5),
                int_word(p.int6),
            ],
        },
        post_record(),
    ])
}

/// What `0x5C9CD0` (`Net.SendEvent_BatchUnlockFanfare`) reads: a boolean (passed in `cl`), three strings (empty when
/// unreadable), an integer (0) and a boolean (false when unreadable).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchUnlockFanfare {
    /// Argument 1.
    pub first: bool,
    /// Arguments 2..4.
    pub names: [Option<Vec<u8>>; 3],
    /// Argument 5.
    pub int5: i32,
    /// Argument 6.
    pub flag: bool,
}

/// `0x5C9CD0`'s argument reads; a failed first read is `None`.
pub fn read_batch_unlock_fanfare(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<Option<BatchUnlockFanfare>> {
    let mut c = ArgCursor::new(lua, args);
    let Some(first) = c.boolean() else { return Ok(None) };
    let mut names = [None, None, None];
    for slot in names.iter_mut() {
        *slot = c.string()?;
        if slot.is_none() {
            c.skip();
        }
    }
    let int5 = c.int().unwrap_or_else(|| {
        c.skip();
        0
    });
    let flag = c.boolean().unwrap_or(false);
    Ok(Some(BatchUnlockFanfare { first, names, int5, flag }))
}

/// `0x5C9CD0` `Net.SendEvent_BatchUnlockFanfare`: with `[0xDFBD74]` set and the first boolean read (`None` makes the
/// cfunc push nil), calls `0x6FC100` (`eax` = the first string, `cl` = the first boolean; stack: a zeroed 0x3C-byte record, the
/// second and third strings, the integer, a dword whose low byte is the flag) and `0x6B9F90` with the record; the cfunc
/// then pushes true.
pub fn batch_unlock_fanfare(g: NetGates, parsed: Option<&BatchUnlockFanfare>) -> Option<Vec<EngineCall>> {
    if g.b74 == 0 {
        return Some(vec![]);
    }
    let p = parsed?;
    let flag = u8::from(p.flag);
    Some(vec![
        EngineCall {
            callee: 0x006F_C100,
            args: vec![
                name_or_empty(p.names[0].as_deref()),
                CallArg::LowByte(u8::from(p.first)),
                zero_record(),
                name_or_empty(p.names[1].as_deref()),
                name_or_empty(p.names[2].as_deref()),
                int_word(p.int5),
                CallArg::LowByte(flag),
            ],
        },
        post_record(),
    ])
}

/// What `0x5C97D0` (`Net.SendEvent_CardFanfare`) reads: seven strings and a float.
#[derive(Clone, Debug, PartialEq)]
pub struct CardFanfare {
    /// Arguments 1..7.
    pub strings: [Vec<u8>; 7],
    /// Argument 8.
    pub float: f32,
}

/// `0x5C97D0`'s argument reads; any failed read is `None` (the cfunc pushes nil).
pub fn read_card_fanfare(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<Option<CardFanfare>> {
    let mut c = ArgCursor::new(lua, args);
    let mut strings: Vec<Vec<u8>> = Vec::with_capacity(7);
    for _ in 0..7 {
        let Some(s) = c.string()? else { return Ok(None) };
        strings.push(s);
    }
    let Some(float) = c.float() else { return Ok(None) };
    let Ok(strings) = <[Vec<u8>; 7]>::try_from(strings) else { return Ok(None) };
    Ok(Some(CardFanfare { strings, float }))
}

/// `0x5C97D0` `Net.SendEvent_CardFanfare`: with `[0xDFBD74]` set and the arguments read (`None` makes the cfunc push
/// nil), calls `0x6FBF60` (`eax` = the first string, `esi` = a zeroed 0x3C-byte record; stack: strings 2..7, then the
/// float's bits) and `0x6B9F90` with the record; the cfunc then pushes true.
pub fn card_fanfare(g: NetGates, parsed: Option<&CardFanfare>) -> Option<Vec<EngineCall>> {
    if g.b74 == 0 {
        return Some(vec![]);
    }
    let p = parsed?;
    let mut args = vec![CallArg::Text(p.strings[0].clone()), zero_record()];
    args.extend(p.strings[1..].iter().map(|s| CallArg::Text(s.clone())));
    args.push(CallArg::Word(p.float.to_bits()));
    Some(vec![EngineCall { callee: 0x006F_BF60, args }, post_record()])
}

/// `0x5CA900` `Net.SendEvent_RemovePmcPdaBlip`: with both gates set and the object word `[0x11761A0]` non-zero
/// (`obj_present`), calls the method at slot `+0x14` of the member object at `obj + 0xEC18` (`0x4C9F80` in the memory
/// dump) with `ecx` = the member and a zeroed 0x38-byte record on the stack; the cfunc then pushes true.
pub fn remove_pmc_pda_blip(g: NetGates, obj_present: bool) -> Vec<EngineCall> {
    if g.b74 != 0 && g.b78 != 0 && obj_present {
        vec![EngineCall { callee: 0x004C_9F80, args: vec![CallArg::Member(0x0117_61A0, 0xEC18), CallArg::Bytes(vec![0u8; 0x38])] }]
    } else {
        vec![]
    }
}

/// `0x5CAFF0` `Net.UnloadMissionSpiel`: with `[0xDFBD74]` and `[0xDFBD78]` both non-zero it reads argument 1 as a
/// boolean (`flag`, `None` when the read fails, which counts as false) and, when the object word `[0x117618C]` is
/// non-zero (`obj_present`), calls `0x6F64A0` with `eax` = the object word with `al` cleared (`0x5CB041`) and the
/// stack words object, 0, flag; the cfunc then pushes true.
pub fn unload_mission_spiel(g: NetGates, flag: Option<bool>, obj_present: bool) -> Vec<EngineCall> {
    if g.b74 != 0 && g.b78 != 0 && obj_present {
        vec![EngineCall {
            callee: 0x006F_64A0,
            args: vec![CallArg::LoadLowByteCleared(0x0117_618C), CallArg::Load(0x0117_618C), CallArg::Word(0), CallArg::LowByte(u8::from(flag.unwrap_or(false)))],
        }]
    } else {
        vec![]
    }
}

/// `0x5CB080` `Net.SetBriefingInterior`: with both gates set it reads argument 1 as a string (`name`) and, when the
/// object word `[0x117618C]` is non-zero (`obj_present`), calls `0x6F6620` with `edx` = the characters (the empty
/// string when the read failed) and the object word on the stack; the cfunc then pushes true.
pub fn set_briefing_interior(g: NetGates, name: Option<&[u8]>, obj_present: bool) -> Vec<EngineCall> {
    if g.b74 != 0 && g.b78 != 0 && obj_present {
        vec![EngineCall { callee: 0x006F_6620, args: vec![name_or_empty(name), CallArg::Load(0x0117_618C)] }]
    } else {
        vec![]
    }
}

/// `0x5CB880` `Net.SetTutorialMessage`: with both gates set it reads argument 1 as a string (`name`) and, when the
/// object word `[0x11761A0]` is non-zero (`obj_present`), calls `0x700770` with `eax` = the characters (the empty
/// string when the read failed) and the object word on the stack; the cfunc then pushes true.
pub fn set_tutorial_message(g: NetGates, name: Option<&[u8]>, obj_present: bool) -> Vec<EngineCall> {
    if g.b74 != 0 && g.b78 != 0 && obj_present {
        vec![EngineCall { callee: 0x0070_0770, args: vec![name_or_empty(name), CallArg::Load(0x0117_61A0)] }]
    } else {
        vec![]
    }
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

/// `0x5C66C0` `Net.IsMultiplayer`: the boolean pushed is `[0xDFBD74] == 1` and `[0xDFBD75] != 0`.
pub fn is_multiplayer(b74: u8, b75: u8) -> bool {
    b74 == 1 && b75 != 0
}

/// `0x5C6910` `Net.EnterFriendsLobby`: posts net event 0x29 when the session-mode word `[0x17C0BC8]` is 1 and event 0
/// otherwise; the cfunc then pushes true.
pub fn enter_friends_lobby(mode: u32) -> Vec<EngineCall> {
    let kind: u32 = if mode == 1 { 0x29 } else { 0 };
    vec![post_net_event(kind.to_le_bytes().to_vec())]
}

/// `0x5C6D30` `Net.Stop`: posts net event 4; the cfunc then pushes true.
pub fn stop_session() -> Vec<EngineCall> {
    vec![post_net_event(4u32.to_le_bytes().to_vec())]
}

/// `0x5C6D90` `Net.QuitGame`: posts net event 5; the cfunc then pushes true.
pub fn quit_game() -> Vec<EngineCall> {
    vec![post_net_event(5u32.to_le_bytes().to_vec())]
}

/// `0x5C84C0` `Net.SendEvent_CloseFanfare`: with `[0xDFBD74]` and `[0xDFBD78]` both non-zero calls `0x6B9F90` with a
/// 0x3C-byte record (`u32 8`, then zeros); the cfunc then pushes true.
pub fn close_fanfare(g: NetGates) -> Vec<EngineCall> {
    if g.b74 == 0 || g.b78 == 0 {
        return vec![];
    }
    let mut record = vec![0u8; 0x3C];
    record[..4].copy_from_slice(&8u32.to_le_bytes());
    vec![EngineCall { callee: 0x006B_9F90, args: vec![CallArg::Bytes(record)] }]
}

/// What one `sscanf` of `0x5C6AA0` does with an address: the text is scanned as `%d` fields separated by the
/// characters of `seps` (`"%d.%d.%d.%d:%d"` with `...:`, `"%d.%d.%d.%d"` without), each assigned field written to
/// `out` in order; returns how many were assigned. A `%d` skips white space, takes a sign and decimal digits and
/// wraps at 32 bits, as `msvcr80.dll` does.
fn scan_fields(text: &[u8], seps: &[u8], out: &mut [u32; 5]) -> usize {
    let mut at = 0;
    for (i, field) in out.iter_mut().enumerate().take(seps.len() + 1) {
        while text.get(at).is_some_and(|c| matches!(c, b' ' | 9..=13)) {
            at += 1;
        }
        let negative = text.get(at) == Some(&b'-');
        if negative || text.get(at) == Some(&b'+') {
            at += 1;
        }
        let digits = text[at.min(text.len())..].iter().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 {
            return i;
        }
        let v = text[at..at + digits].iter().fold(0u32, |acc, c| acc.wrapping_mul(10).wrapping_add(u32::from(c - b'0')));
        *field = if negative { v.wrapping_neg() } else { v };
        at += digits;
        match seps.get(i) {
            Some(sep) if text.get(at) == Some(sep) => at += 1,
            Some(_) => return i + 1,
            None => {}
        }
    }
    seps.len() + 1
}

/// The record `0x5C6AA0` `Net.ConnectToServer` posts through `0x4BDE40` (0x5C bytes of it are written, except
/// +0x45..+0x47): `u32 2`, the name (at most 63 bytes, zero-filled to +0x43), at +0x44 whether the address parsed,
/// at +0x48..+0x54 the four address numbers and at +0x58 the port. `mode` is `[0x17C0BC8]`: when it is 1 the address
/// is not parsed. `default_port` is `[0x17C0DD8]`, used when four numbers and no port parse. `name` and `address`
/// are the strings the cfunc read, or the buffer `0x17C0CCC` for a read that failed.
pub fn connect_to_server_record(mode: u32, name: &[u8], address: &[u8], default_port: u32) -> Vec<u8> {
    let mut fields = [0u32; 5];
    let mut parsed = false;
    if mode != 1 {
        parsed = scan_fields(address, b"...:", &mut fields) == 5;
        if !parsed && scan_fields(address, b"...", &mut fields) == 4 {
            fields[4] = default_port;
            parsed = true;
        }
    }
    let mut record = vec![0u8; 0x5C];
    record[..4].copy_from_slice(&2u32.to_le_bytes());
    let n = name.len().min(0x3F);
    record[4..4 + n].copy_from_slice(&name[..n]);
    record[0x44] = u8::from(parsed);
    for (i, f) in fields.iter().enumerate() {
        record[0x48 + 4 * i..0x4C + 4 * i].copy_from_slice(&f.to_le_bytes());
    }
    record
}

/// `0x5C6AA0`'s argument reads: the name and the address, each `default` (the buffer `0x17C0CCC`) when its read fails.
/// A failed read leaves the index where it is, so the address is then read from the same argument.
pub fn read_connect_to_server(lua: &Lua, args: &mercs2_luac::rt::MultiValue, default: &[u8]) -> LuaResult<(Vec<u8>, Vec<u8>)> {
    let mut c = ArgCursor::new(lua, args);
    let name = c.string()?.unwrap_or_else(|| default.to_vec());
    let address = c.string()?.unwrap_or_else(|| default.to_vec());
    Ok((name, address))
}

/// What `0x5C6C40` (`Net.StartServer`) reads: three strings and an integer, each `None` when its read fails.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartServerArgs {
    /// The server's name, the level and the master script.
    pub strings: [Option<Vec<u8>>; 3],
    /// The player limit.
    pub max: Option<i32>,
}

/// `0x5C6C40`'s argument reads: a failed read leaves the index where it is.
pub fn read_start_server(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<StartServerArgs> {
    let mut c = ArgCursor::new(lua, args);
    let mut out = StartServerArgs::default();
    for slot in out.strings.iter_mut() {
        *slot = c.string()?;
    }
    out.max = c.int();
    Ok(out)
}

/// `0x5C6C40` `Net.StartServer`: calls `0x6B3560` with the three strings (each failed read gives the buffer
/// `0x17C0BCC`, `0x1175AB8` or `0x1175B78`), the integer (`[0x17C0DD0]` when unread) and 1, then posts the record it
/// returns through `0x4BDE40`; the cfunc then pushes true.
pub fn start_server(p: &StartServerArgs) -> Vec<EngineCall> {
    let text = |i: usize, default: u32| match &p.strings[i] {
        Some(s) => CallArg::Text(s.clone()),
        None => CallArg::Addr(default),
    };
    vec![
        EngineCall {
            callee: 0x006B_3560,
            args: vec![
                text(0, 0x017C_0BCC),
                text(1, 0x0117_5AB8),
                text(2, 0x0117_5B78),
                match p.max {
                    Some(v) => int_word(v),
                    None => CallArg::Load(0x017C_0DD0),
                },
                CallArg::Word(1),
            ],
        },
        EngineCall { callee: POST_NET_EVENT, args: vec![CallArg::Result(0x006B_3560)] },
    ]
}

/// The 0x11-byte record `0x5C6630` builds for `Net.SendEvent_ShowMessage`: two words, a third, the two anchor codes
/// (`left` 1, `right` 2, else 0; `top` 1, `bottom` 2, else 0; compared without regard to ASCII case, as `_stricmp`
/// does) and the low bytes of three integers.
pub fn show_message_record(words: [u32; 3], horizontal: &[u8], vertical: &[u8], bytes: [u8; 3]) -> [u8; 0x11] {
    let code = |text: &[u8], first: &[u8], second: &[u8]| {
        if text.eq_ignore_ascii_case(first) {
            1
        } else if text.eq_ignore_ascii_case(second) {
            2
        } else {
            0
        }
    };
    let mut r = [0u8; 0x11];
    for (i, w) in words.iter().enumerate() {
        r[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
    }
    r[0xC] = code(horizontal, b"left", b"right");
    r[0xD] = code(vertical, b"top", b"bottom");
    r[0xE..].copy_from_slice(&bytes);
    r
}

/// What `0x5C6DF0` (`Net.SendEvent_ShowMessage`) reads: a guid, a texture name, two integers, two anchor names and
/// three integers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShowMessage {
    /// Argument 1 (`0x59FF50`).
    pub guid: u32,
    /// Argument 2.
    pub texture: Vec<u8>,
    /// Arguments 3 and 4.
    pub position: [i32; 2],
    /// Arguments 5 and 6.
    pub anchors: [Vec<u8>; 2],
    /// Arguments 7..9: width, height, time.
    pub size_and_time: [i32; 3],
}

/// `0x5C6DF0`'s argument reads; any failed read is `None` (the cfunc pushes nil).
pub fn read_show_message(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<Option<ShowMessage>> {
    let mut c = ArgCursor::new(lua, args);
    let Some(guid) = c.userdata() else { return Ok(None) };
    let Some(texture) = c.string()? else { return Ok(None) };
    let (Some(x), Some(y)) = (c.int(), c.int()) else { return Ok(None) };
    let Some(horizontal) = c.string()? else { return Ok(None) };
    let Some(vertical) = c.string()? else { return Ok(None) };
    let (Some(w), Some(h), Some(t)) = (c.int(), c.int(), c.int()) else { return Ok(None) };
    Ok(Some(ShowMessage { guid, texture, position: [x, y], anchors: [horizontal, vertical], size_and_time: [w, h, t] }))
}

/// `0x4BDFF0`: an object takes a message when its word at +0x30 is not -1 and its byte at +0x58 is non-zero.
pub fn takes_message(id: i32, flag: u8) -> bool {
    id != -1 && flag != 0
}

/// The object `0x423DC0` finds for a message's guid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MessageTarget {
    /// Its word at +0x2C.
    pub owner: u32,
    /// `0x4BDFF0`'s answer for it (`takes_message`).
    pub live: bool,
}

/// `0x5C6DF0` `Net.SendEvent_ShowMessage`. With `[0xDFBD74]` zero nothing is read and true is pushed. Otherwise
/// `parsed` is `read_show_message`'s answer (`None`: the cfunc pushes nil, and the function returns `None`). It finds
/// the object of the guid with `0x423DC0`; for a `target` that takes messages it asks `0x6CDAC0` for the number of
/// players and, with more than one and a non-zero `context` (`[[[0x1176184]+0x24]+0x5EC4]+0x6C`), sends the record of
/// `show_message_record` through `0x6BB4C0`. True is then pushed.
pub fn show_message(g: NetGates, parsed: Option<&ShowMessage>, target: Option<MessageTarget>, players: i32, context: Option<u32>) -> Option<Vec<EngineCall>> {
    if g.b74 == 0 {
        return Some(vec![]);
    }
    let p = parsed?;
    let mut calls = vec![EngineCall { callee: 0x0042_3DC0, args: vec![CallArg::Word(p.guid), CallArg::Addr(0x00DF_9B90)] }];
    let Some(target) = target.filter(|t| t.live) else { return Some(calls) };
    calls.push(EngineCall { callee: 0x006C_DAC0, args: vec![] });
    if let (true, Some(context)) = (players > 1, context) {
        let word = |v: i32| u32::from_le_bytes(v.to_le_bytes());
        let low = |i: usize| p.size_and_time[i].to_le_bytes()[0];
        let record = show_message_record(
            [mercs2_formats::hash::pandemic_hash_m2_bytes(&p.texture), word(p.position[0]), word(p.position[1])],
            &p.anchors[0],
            &p.anchors[1],
            [low(0), low(1), low(2)],
        );
        calls.push(EngineCall {
            callee: 0x006B_B4C0,
            args: vec![CallArg::Word(target.owner), CallArg::Word(context), CallArg::Bytes(record.to_vec())],
        });
    }
    Some(calls)
}

/// Argument 6 of `0x5C8180`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FanfareLines {
    /// Nil or a boolean (`0x59F6D0`): there are no lines to post.
    Passed,
    /// A table: the number of its rows, which are `t[1]`, `t[2]`, ... up to the first value that is not a table
    /// (`0x59F230`, body `0x3590000`: the index goes to `lua_rawgeti`).
    Rows(usize),
}

/// What `0x5C8180` (`Net.SendEvent_Fanfare`) reads after its five strings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FanfareArgs {
    /// Arguments 1..5.
    pub strings: [Vec<u8>; 5],
    /// Argument 6, `None` when it is neither nil, a boolean nor a table.
    pub lines: Option<FanfareLines>,
    /// Arguments 7 and 8, `None` when either read fails.
    pub numbers: Option<[i32; 2]>,
}

/// `0x5C8180`'s argument reads; `None` when one of the five strings does not read.
pub fn read_fanfare(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<Option<FanfareArgs>> {
    let mut c = ArgCursor::new(lua, args);
    let mut strings: [Vec<u8>; 5] = Default::default();
    for slot in strings.iter_mut() {
        let Some(s) = c.string()? else { return Ok(None) };
        *slot = s;
    }
    let lines = if c.boolean().is_some() {
        Some(FanfareLines::Passed)
    } else {
        match c.table() {
            Some(t) => {
                let mut rows = 0;
                while matches!(t.raw_get::<mercs2_luac::rt::Value>(rows as i64 + 1)?, mercs2_luac::rt::Value::Table(_)) {
                    rows += 1;
                }
                Some(FanfareLines::Rows(rows))
            }
            None => None,
        }
    };
    let numbers = match (c.int(), c.int()) {
        (Some(a), Some(b)) => Some([a, b]),
        _ => None,
    };
    Ok(Some(FanfareArgs { strings, lines, numbers }))
}

/// `0x5C8180` `Net.SendEvent_Fanfare`. With a gate zero nothing is read and true is pushed. Otherwise, with the five
/// strings read, it calls `0x6BB020`, `0x6FBD30` (`eax` = the first string; stack: a zeroed 0x3C-byte record and the
/// other four) and posts the record with `0x6B9F90`; then argument 6 and two integers, whose low bytes go to +4 and +5
/// of a record of kind 7 posted the same way. For a table, each row is read (`sDescription`, `nValue`, `sType`,
/// `nPlayer`) and given to `0x6FBEB0` with a record; when that answers false (the record is full) the record is posted,
/// cleared and given again; after the rows the record is posted (`0x5C83CB`). `added` is what `0x6FBEB0` answers, call
/// by call; where it says nothing, no post is made between rows. The row's fields are not arguments here. Returns the
/// calls and whether true is pushed; false stands for nil, after a failed read (calls made before it stay made).
pub fn fanfare(g: NetGates, parsed: Option<&FanfareArgs>, added: &[bool]) -> (Vec<EngineCall>, bool) {
    if g.b74 == 0 || g.b78 == 0 {
        return (vec![], true);
    }
    let Some(p) = parsed else { return (vec![], false) };
    let text = |i: usize| CallArg::Text(p.strings[i].clone());
    let mut calls = vec![
        EngineCall { callee: 0x006B_B020, args: vec![] },
        EngineCall { callee: 0x006F_BD30, args: vec![text(0), zero_record(), text(1), text(2), text(3), text(4)] },
        post_record(),
    ];
    match p.lines {
        None => return (calls, false),
        Some(FanfareLines::Passed) => {}
        Some(FanfareLines::Rows(rows)) => {
            let add = || EngineCall { callee: 0x006F_BEB0, args: vec![zero_record()] };
            let mut answers = added.iter();
            for _ in 0..rows {
                calls.push(add());
                if answers.next() == Some(&false) {
                    calls.push(post_record());
                    calls.push(add());
                    answers.next();
                }
            }
            calls.push(post_record());
        }
    }
    let Some(numbers) = p.numbers else { return (calls, false) };
    let mut record = vec![0u8; 0x3C];
    record[..4].copy_from_slice(&7u32.to_le_bytes());
    record[4] = numbers[0].to_le_bytes()[0];
    record[5] = numbers[1].to_le_bytes()[0];
    calls.push(EngineCall { callee: 0x006B_9F90, args: vec![CallArg::Bytes(record)] });
    (calls, true)
}

/// `[0x1176138]`, the object the dangerous-building callees take in `edi`.
const BUILDING_LIST: u32 = 0x0117_6138;

/// A building guid whose top nibble is 4 is not passed on (`0x5C9323`).
fn building_call(callee: u32, guid: u32, flags: &[bool]) -> Vec<EngineCall> {
    if guid & 0xF000_0000 == 0x4000_0000 {
        return vec![];
    }
    let mut args = vec![CallArg::Word(guid), CallArg::Load(BUILDING_LIST)];
    args.extend(flags.iter().map(|f| CallArg::LowByte(u8::from(*f))));
    vec![EngineCall { callee, args }]
}

/// The arguments of a dangerous-building verb: a guid (`0x5A0100`) and `N` booleans (`0x59F6D0`); `None` when a read
/// fails.
pub fn read_building_args<const N: usize>(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> Option<(u32, [bool; N])> {
    let mut c = ArgCursor::new(lua, args);
    let guid = c.userdata()?;
    let mut flags = [false; N];
    for flag in flags.iter_mut() {
        *flag = c.boolean()?;
    }
    Some((guid, flags))
}

/// `0x5C9290` `Net.SendEvent_AddDangerousBuilding`: with both gates set and the guid, radar and permanent flags read
/// (`None` makes the cfunc push nil), calls `0x6B52A0` with them unless the guid's top nibble is 4; true is pushed.
pub fn add_dangerous_building(g: NetGates, parsed: Option<(u32, [bool; 2])>) -> Option<Vec<EngineCall>> {
    if g.b74 == 0 || g.b78 == 0 {
        return Some(vec![]);
    }
    let (guid, flags) = parsed?;
    Some(building_call(0x006B_52A0, guid, &flags))
}

/// `0x5C93B0` `Net.SendEvent_RemoveDangerousBuilding`: as `add_dangerous_building` with the guid and the killed flag
/// and the callee `0x6B5330`.
pub fn remove_dangerous_building(g: NetGates, parsed: Option<(u32, [bool; 1])>) -> Option<Vec<EngineCall>> {
    if g.b74 == 0 || g.b78 == 0 {
        return Some(vec![]);
    }
    let (guid, flags) = parsed?;
    Some(building_call(0x006B_5330, guid, &flags))
}

/// `0x5C94C0` `Net.SendEvent_SetOccupiedDangerousBuilding`: with the guid alone and the callee `0x6B53A0`.
pub fn set_occupied_dangerous_building(g: NetGates, parsed: Option<(u32, [bool; 0])>) -> Option<Vec<EngineCall>> {
    if g.b74 == 0 || g.b78 == 0 {
        return Some(vec![]);
    }
    Some(building_call(0x006B_53A0, parsed?.0, &[]))
}

/// `0x5C9560` `Net.SendEvent_AddRandomDangerousBuilding`: with the guid alone and the callee `0x6B5400`.
pub fn add_random_dangerous_building(g: NetGates, parsed: Option<(u32, [bool; 0])>) -> Option<Vec<EngineCall>> {
    if g.b74 == 0 || g.b78 == 0 {
        return Some(vec![]);
    }
    Some(building_call(0x006B_5400, parsed?.0, &[]))
}

/// The arguments of `0x5C7C70`: the player's guid and four numbers (x, y, z, yaw).
pub fn read_teleport_args(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> Option<(u32, [f32; 4])> {
    let mut c = ArgCursor::new(lua, args);
    let guid = c.userdata()?;
    Some((guid, read_floats(&mut c)?))
}

/// Four numbers in a row (`0x59F780`), `None` when one fails.
fn read_floats(c: &mut ArgCursor<'_>) -> Option<[f32; 4]> {
    Some([c.float()?, c.float()?, c.float()?, c.float()?])
}

/// `0x5C7C70` `Net.SendEvent_TeleportPlayer`: with `[0xDFBD74]` set and the arguments read (`None` makes the cfunc push
/// nil), finds the guid's object with `0x423DC0` and, when `[0x117618C]` is non-zero (`engine`), calls `0x6F66B0` with
/// that object, its word at +0x2C (`owner`), x, y, z, the yaw and 0; true is pushed. It moves the player of the guid,
/// not the local hero.
pub fn teleport_player(g: NetGates, parsed: Option<(u32, [f32; 4])>, owner: u32, engine: bool) -> Option<Vec<EngineCall>> {
    if g.b74 == 0 {
        return Some(vec![]);
    }
    let (guid, at) = parsed?;
    let mut calls = vec![EngineCall { callee: 0x0042_3DC0, args: vec![CallArg::Word(guid), CallArg::Addr(0x00DF_9B90)] }];
    if engine {
        let mut args = vec![CallArg::Load(0x0117_618C), CallArg::Word(owner)];
        args.extend(at.iter().map(|f| CallArg::Word(f.to_bits())));
        args.push(CallArg::Word(0));
        calls.push(EngineCall { callee: 0x006F_66B0, args });
    }
    Some(calls)
}

/// The arguments of `0x5C8040`: x, y, z and the yaw.
pub fn read_last_teleport_args(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> Option<[f32; 4]> {
    read_floats(&mut ArgCursor::new(lua, args))
}

/// `0x5C8040` `Net.SetLastHeroTeleportLocation`: with `[0xDFBD74]` set and four numbers read (`None` makes the cfunc
/// push nil), calls `0x4B8720` with them; true is pushed.
pub fn set_last_hero_teleport(g: NetGates, parsed: Option<[f32; 4]>) -> Option<Vec<EngineCall>> {
    if g.b74 == 0 {
        return Some(vec![]);
    }
    let at = parsed?;
    Some(vec![EngineCall { callee: 0x004B_8720, args: at.iter().map(|f| CallArg::Word(f.to_bits())).collect() }])
}

/// What a cfunc leaves on the Lua stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pushed {
    /// A boolean.
    Bool(bool),
    /// Nil, after a failed read.
    Nil,
    /// The port pushes nothing: the exe's answer comes from a callee the port does not have.
    Nothing,
}

/// The engine calls a cfunc makes, in order, and what it pushes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// The calls, which the port leaves out.
    pub calls: Vec<EngineCall>,
    /// The answer.
    pub pushed: Pushed,
}

impl Outcome {
    fn yes(calls: Vec<EngineCall>) -> Outcome {
        Outcome { calls, pushed: Pushed::Bool(true) }
    }
}

/// The characters a cfunc hands on from a Lua string: those before its first NUL.
fn c_chars(mut s: Vec<u8>) -> Vec<u8> {
    if let Some(end) = s.iter().position(|b| *b == 0) {
        s.truncate(end);
    }
    s
}

fn float_word(f: f32) -> CallArg {
    CallArg::Word(f.to_bits())
}

/// `[0x117616C]`, the ring of objective records `0x6C8330` hands out slots of.
const OBJECTIVE_RING: u32 = 0x0117_616C;

/// `0x6B2E80`: asked about a guid whose top nibble is 4 (`0x5C7390`, `0x5C76C0`, `0x5C7918`); `-1` refuses it.
const FIND_GUID: u32 = 0x006B_2E80;

/// The end of the three cfuncs that add an objective: with the gates set, a guid whose top nibble is 4 is first passed to
/// `0x6B2E80` (`found` is whether it answers something other than -1; `None` when the port cannot know) and a refused
/// one pushes false. Otherwise, with a ring at `[0x117616C]`, `post` is made and true is pushed.
fn post_objective(guid: u32, found: Option<bool>, ring: bool, post: EngineCall) -> Outcome {
    let mut calls = Vec::new();
    if guid & 0xF000_0000 == 0x4000_0000 {
        calls.push(EngineCall { callee: FIND_GUID, args: vec![CallArg::Word(guid)] });
        match found {
            Some(true) => {}
            Some(false) => return Outcome { calls, pushed: Pushed::Bool(false) },
            None => return Outcome { calls, pushed: Pushed::Nothing },
        }
    }
    if ring {
        calls.push(post);
    }
    Outcome::yes(calls)
}

/// The fifteen arguments of `0x5C7150`, each with the value the cfunc takes when its read fails.
#[derive(Clone, Debug, PartialEq)]
pub struct RadarObjective {
    /// Argument 1, the name (empty).
    pub name: Vec<u8>,
    /// Arguments 2..4 (0).
    pub f2: [f32; 3],
    /// Arguments 5..7 (0xFF).
    pub i5: [i32; 3],
    /// Arguments 8 and 9 (`[0xBA8990]` = 3.0).
    pub f8: [f32; 2],
    /// Argument 10 (0).
    pub i10: i32,
    /// Argument 11, a guid (0).
    pub guid: u32,
    /// Arguments 12..14 (true, false, false).
    pub flags: [bool; 3],
    /// Argument 15 (0).
    pub i15: i32,
}

/// `0x5C7150`'s reads: a failed one leaves the argument for the next reader.
pub fn read_radar_objective(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<RadarObjective> {
    let mut c = ArgCursor::new(lua, args);
    Ok(RadarObjective {
        name: c.string()?.map(c_chars).unwrap_or_default(),
        f2: std::array::from_fn(|_| c.float().unwrap_or(0.0)),
        i5: std::array::from_fn(|_| c.int().unwrap_or(0xFF)),
        f8: std::array::from_fn(|_| c.float().unwrap_or(3.0)),
        i10: c.int().unwrap_or(0),
        guid: c.userdata().unwrap_or(0),
        flags: [c.boolean().unwrap_or(true), c.boolean().unwrap_or(false), c.boolean().unwrap_or(false)],
        i15: c.int().unwrap_or(0),
    })
}

/// `0x5C7150` `Net.SendEvent_AddRadarObjective`: with both gates set it hashes the name (`0x5C7040`) and calls
/// `0x6C83D0` (`ecx` = the hash, `al` = 1; stack: the ring, arguments 2..7, the guid, arguments 8..10 and 12, 13,
/// argument 14 as a float, argument 15); see `post_objective` for the guid. With a gate zero nothing is read and true
/// is pushed.
pub fn add_radar_objective(g: NetGates, p: &RadarObjective, found: Option<bool>, ring: bool) -> Outcome {
    if g.b74 == 0 || g.b78 == 0 {
        return Outcome::yes(vec![]);
    }
    let mut args = vec![CallArg::Word(name_or_hex_hash(&p.name)), CallArg::LowByte(1), CallArg::Load(OBJECTIVE_RING)];
    args.extend(p.f2.map(float_word));
    args.extend(p.i5.map(int_word));
    args.push(CallArg::Word(p.guid));
    args.extend(p.f8.map(float_word));
    args.push(int_word(p.i10));
    args.push(CallArg::LowByte(u8::from(p.flags[0])));
    args.push(CallArg::LowByte(u8::from(p.flags[1])));
    args.push(float_word(f32::from(u8::from(p.flags[2]))));
    args.push(int_word(p.i15));
    post_objective(p.guid, found, ring, EngineCall { callee: 0x006C_83D0, args })
}

/// The thirteen arguments of `0x5C74B0`, each with the value the cfunc takes when its read fails.
#[derive(Clone, Debug, PartialEq)]
pub struct MarkerObjective {
    /// Arguments 1 and 2, guids (0).
    pub guids: [u32; 2],
    /// Arguments 3..5 (0xFF).
    pub i3: [i32; 3],
    /// Argument 6 (0).
    pub f6: f32,
    /// Argument 7 (0).
    pub i7: i32,
    /// Argument 8 (`[0xB9B664]` = 1.0).
    pub f8: f32,
    /// Argument 9 (`[0xB9BA6C]` = 16.0).
    pub f9: f32,
    /// Argument 10 (false).
    pub b10: bool,
    /// Argument 11 (`[0xB984A8]` = 200.0).
    pub f11: f32,
    /// Argument 12 (`[0xBAD270]` = 300.0).
    pub f12: f32,
    /// Argument 13, a light userdata (0).
    pub u13: u32,
}

/// `0x5C74B0`'s reads: each one moves to the next argument whether it succeeds or not.
pub fn read_marker_objective(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> MarkerObjective {
    let mut c = ArgCursor::new(lua, args);
    MarkerObjective {
        guids: std::array::from_fn(|_| c.every(ArgCursor::userdata).unwrap_or(0)),
        i3: std::array::from_fn(|_| c.every(ArgCursor::int).unwrap_or(0xFF)),
        f6: c.every(ArgCursor::float).unwrap_or(0.0),
        i7: c.every(ArgCursor::int).unwrap_or(0),
        f8: c.every(ArgCursor::float).unwrap_or(1.0),
        f9: c.every(ArgCursor::float).unwrap_or(16.0),
        b10: c.every(ArgCursor::boolean).unwrap_or(false),
        f11: c.every(ArgCursor::float).unwrap_or(200.0),
        f12: c.every(ArgCursor::float).unwrap_or(300.0),
        u13: c.every(ArgCursor::userdata).unwrap_or(0),
    }
}

/// `0x5C74B0` `Net.SendEvent_AddMarkerObjective`: with both gates set it calls `0x6C85C0` (`ecx` = argument 2, `al` = 1;
/// stack: the ring, argument 1, arguments 3..5, argument 6 truncated to an integer, arguments 7 and 8, then argument 6
/// when argument 10 is true and argument 9 when it is not (`0x5C7700`), argument 10 and arguments 11..13); argument 1 is
/// the guid `post_objective` checks.
pub fn add_marker_objective(g: NetGates, p: &MarkerObjective, found: Option<bool>, ring: bool) -> Outcome {
    if g.b74 == 0 || g.b78 == 0 {
        return Outcome::yes(vec![]);
    }
    let mut args = vec![CallArg::Word(p.guids[1]), CallArg::LowByte(1), CallArg::Load(OBJECTIVE_RING), CallArg::Word(p.guids[0])];
    args.extend(p.i3.map(int_word));
    args.push(int_word(cvttss2si(p.f6)));
    args.push(int_word(p.i7));
    args.push(float_word(p.f8));
    args.push(float_word(if p.b10 { p.f6 } else { p.f9 }));
    args.push(CallArg::LowByte(u8::from(p.b10)));
    args.push(float_word(p.f11));
    args.push(float_word(p.f12));
    args.push(CallArg::Word(p.u13));
    post_objective(p.guids[0], found, ring, EngineCall { callee: 0x006C_85C0, args })
}

/// The seven arguments of `0x5C77E0`, each with the value the cfunc takes when its read fails.
#[derive(Clone, Debug, PartialEq)]
pub struct PdaObjective {
    /// Argument 1, the name (empty).
    pub name: Vec<u8>,
    /// Argument 2, a guid (0).
    pub guid: u32,
    /// Argument 3 (`None` passes the empty string).
    pub text: Option<Vec<u8>>,
    /// Arguments 4..6 (0).
    pub i4: [i32; 3],
    /// Argument 7 (5).
    pub i7: i32,
}

/// `0x5C77E0`'s reads: each one moves to the next argument whether it succeeds or not.
pub fn read_pda_objective(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<PdaObjective> {
    let mut c = ArgCursor::new(lua, args);
    Ok(PdaObjective {
        name: c.every(|c| c.string().transpose()).transpose()?.map(c_chars).unwrap_or_default(),
        guid: c.every(ArgCursor::userdata).unwrap_or(0),
        text: c.every(|c| c.string().transpose()).transpose()?.map(c_chars),
        i4: std::array::from_fn(|_| c.every(ArgCursor::int).unwrap_or(0)),
        i7: c.every(ArgCursor::int).unwrap_or(5),
    })
}

/// `0x5C77E0` `Net.SendEvent_AddPdaObjective`: with both gates set it hashes the name (`0x5C7040`) and calls `0x6C84E0`
/// (`ecx` = the hash, `al` = 1; stack: the ring, the guid, argument 3's characters and arguments 4..7).
pub fn add_pda_objective(g: NetGates, p: &PdaObjective, found: Option<bool>, ring: bool) -> Outcome {
    if g.b74 == 0 || g.b78 == 0 {
        return Outcome::yes(vec![]);
    }
    let mut args = vec![
        CallArg::Word(name_or_hex_hash(&p.name)),
        CallArg::LowByte(1),
        CallArg::Load(OBJECTIVE_RING),
        CallArg::Word(p.guid),
        name_or_empty(p.text.as_deref()),
    ];
    args.extend(p.i4.map(int_word));
    args.push(int_word(p.i7));
    post_objective(p.guid, found, ring, EngineCall { callee: 0x006C_84E0, args })
}

/// The queue `0x6C8330` takes a slot from for each removal (its stack argument): radar `0x5C7A52`, marker `0x5C7BFF`,
/// PDA `0x5C7B2B`.
pub const RADAR_QUEUE: u8 = 0;
/// See [`RADAR_QUEUE`].
pub const MARKER_QUEUE: u8 = 1;
/// See [`RADAR_QUEUE`].
pub const PDA_QUEUE: u8 = 2;

/// The id `0x5C79F0` and `0x5C7AC0` remove: the hash (`0x5C7040`) of argument 1, or of the empty string.
pub fn read_removed_name(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<u32> {
    let name = ArgCursor::new(lua, args).string()?.map(c_chars).unwrap_or_default();
    Ok(name_or_hex_hash(&name))
}

/// The id `0x5C7BA0` removes: argument 1 as a guid (`0x5A0100`), or 0.
pub fn read_removed_guid(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> u32 {
    ArgCursor::new(lua, args).userdata().unwrap_or(0)
}

/// `0x5C79F0`, `0x5C7BA0`, `0x5C7AC0` (`Net.SendEvent_RemoveRadarObjective`, `...MarkerObjective`, `...PdaObjective`):
/// with both gates set and a ring at `[0x117616C]`, takes a slot with `0x6C8330` (`edi` = the ring, `esi` = the id;
/// stack: the queue) and writes the record there ([`removal_record`]); true is pushed.
pub fn remove_objective(g: NetGates, id: u32, queue: u8, ring: bool) -> Outcome {
    if g.b74 == 0 || g.b78 == 0 || !ring {
        return Outcome::yes(vec![]);
    }
    let args = vec![CallArg::Load(OBJECTIVE_RING), CallArg::Word(id), CallArg::Word(u32::from(queue))];
    Outcome::yes(vec![EngineCall { callee: 0x006C_8330, args }])
}

/// The bytes of the ring a removal writes into the slot `0x6C8330` answered, as `(offset from the ring, mask, bits)`
/// over little-endian words: the record at slot `+0x1C` (the id, the slot's index at `+0x34`, the queue in the two low
/// bits of `+0x38`, the low bit of `+0x3C` clear) and bit 1 of the slot's flag byte at `+0x9C`. The record's other bytes
/// are a copy of uninitialised stack in the exe.
pub fn removal_record(id: u32, queue: u8, slot: u16) -> [(usize, u32, u32); 5] {
    let base = usize::from(slot) * 0x88;
    [
        (base + 0x1C, 0xFFFF_FFFF, id),
        (base + 0x50, 0x0000_FFFF, u32::from(slot)),
        (base + 0x54, 3, u32::from(queue)),
        (base + 0x58, 1, 0),
        (base + 0x9C, 2, 2),
    ]
}

impl Outcome {
    /// A failed read: nil, and no call.
    fn nil() -> Outcome {
        Outcome { calls: vec![], pushed: Pushed::Nil }
    }
}

/// The arguments of `0x5C8530`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectiveMessage {
    /// Argument 1.
    pub number: i32,
    /// Argument 2.
    pub text: Vec<u8>,
    /// Argument 3.
    pub second: Vec<u8>,
    /// Argument 4, a guid (0 when it does not read).
    pub guid: u32,
}

/// `0x5C8530`'s reads; `None` when one of the first three fails.
pub fn read_objective_message(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<Option<ObjectiveMessage>> {
    let mut c = ArgCursor::new(lua, args);
    let Some(number) = c.int() else { return Ok(None) };
    let Some(text) = c.string()?.map(c_chars) else { return Ok(None) };
    let Some(second) = c.string()?.map(c_chars) else { return Ok(None) };
    Ok(Some(ObjectiveMessage { number, text, second, guid: c.userdata().unwrap_or(0) }))
}

/// `0x5C8530` `Net.SendEvent_ObjectiveMessage`: with `[0xDFBD74]` set and the arguments read (`None` makes the cfunc push
/// nil), calls `0x6FC180` (`edx` = argument 2, `edi` = a zeroed 0x3C-byte record; stack: the integer, argument 3 and the
/// guid) and `0x6B9F90` with the record; true is pushed.
pub fn objective_message(g: NetGates, parsed: Option<&ObjectiveMessage>) -> Outcome {
    if g.b74 == 0 {
        return Outcome::yes(vec![]);
    }
    let Some(p) = parsed else { return Outcome::nil() };
    let args = vec![CallArg::Text(p.text.clone()), zero_record(), int_word(p.number), CallArg::Text(p.second.clone()), CallArg::Word(p.guid)];
    Outcome::yes(vec![EngineCall { callee: 0x006F_C180, args }, post_record()])
}

/// The arguments of `0x5C8680`. Argument 11, a boolean, is read and not passed on.
#[derive(Clone, Debug, PartialEq)]
pub struct SupportEvent {
    /// Argument 1, a guid (`0x59FF50`).
    pub guid: u32,
    /// Arguments 2..4.
    pub floats: [f32; 3],
    /// Arguments 5 and 6: a guid, or an integer, or 0.
    pub pair: [u32; 2],
    /// Arguments 7..10, guids (0).
    pub guids: [u32; 4],
}

/// `0x5C8680`'s reads; `None` when the guid or one of the floats fails. From argument 5 the index moves on after every
/// read.
pub fn read_support(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> Option<SupportEvent> {
    let mut c = ArgCursor::new(lua, args);
    let guid = c.userdata()?;
    let floats = [c.float()?, c.float()?, c.float()?];
    let pair = std::array::from_fn(|_| {
        c.every(|c| c.userdata().or_else(|| c.int().map(|v| u32::from_le_bytes(v.to_le_bytes())))).unwrap_or(0)
    });
    let guids = std::array::from_fn(|_| c.every(ArgCursor::userdata).unwrap_or(0));
    Some(SupportEvent { guid, floats, pair, guids })
}

/// `0x5C8680` `Net.SendEvent_Support`: with `[0xDFBD74]` set and the arguments read (`None` makes the cfunc push nil),
/// calls `0x6CE410` (`eax` = argument 5, `ecx` = the guid, `xmm0` = the first float; stack: `[0x1176180]`, the other two
/// floats, argument 6 and the guids of arguments 9, 7, 8 and 10); true is pushed. The call's third argument here is the
/// one in `xmm0`.
pub fn support_event(g: NetGates, parsed: Option<&SupportEvent>) -> Outcome {
    if g.b74 == 0 {
        return Outcome::yes(vec![]);
    }
    let Some(p) = parsed else { return Outcome::nil() };
    let [a, b, c] = p.floats;
    let [g7, g8, g9, g10] = p.guids;
    let mut args = vec![CallArg::Word(p.pair[0]), CallArg::Word(p.guid), float_word(a), CallArg::Load(0x0117_6180)];
    args.extend([float_word(b), float_word(c)]);
    args.extend([p.pair[1], g9, g7, g8, g10].map(CallArg::Word));
    Outcome::yes(vec![EngineCall { callee: 0x006C_E410, args }])
}

/// The arguments of `0x5C8F50`.
#[derive(Clone, Debug, PartialEq)]
pub struct ShowMovie {
    /// Argument 1.
    pub name: Vec<u8>,
    /// Arguments 2 and 3.
    pub at: [f32; 2],
    /// Argument 4.
    pub flag: bool,
}

/// `0x5C8F50`'s reads; `None` when one fails.
pub fn read_show_movie(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<Option<ShowMovie>> {
    let mut c = ArgCursor::new(lua, args);
    let Some(name) = c.string()?.map(c_chars) else { return Ok(None) };
    let (Some(x), Some(y)) = (c.float(), c.float()) else { return Ok(None) };
    let Some(flag) = c.boolean() else { return Ok(None) };
    Ok(Some(ShowMovie { name, at: [x, y], flag }))
}

/// `0x5C8F50` `Net.SendEvent_ShowMovie`: with both gates set and the arguments read (`None` makes the cfunc push nil),
/// calls `0x700710` (`eax` = the name; stack: `[0x11761A0]`, the two floats and the flag); true is pushed.
pub fn show_movie(g: NetGates, parsed: Option<&ShowMovie>) -> Outcome {
    if g.b74 == 0 || g.b78 == 0 {
        return Outcome::yes(vec![]);
    }
    let Some(p) = parsed else { return Outcome::nil() };
    let args = vec![
        CallArg::Text(p.name.clone()),
        CallArg::Load(0x0117_61A0),
        float_word(p.at[0]),
        float_word(p.at[1]),
        CallArg::LowByte(u8::from(p.flag)),
    ];
    Outcome::yes(vec![EngineCall { callee: 0x0070_0710, args }])
}

/// The bytes `parse_tray_text` works in. The exe's record is the first 0x38; its count of position bytes is a byte, so
/// they reach at most `+0x11F`.
pub const TRAY_TEXT_SPACE: usize = 0x120;

/// `0x5CB9B0`, the parser of a tray slot's text. The plain characters go to `+0x14` (fewer than 12). A `[` starts a tag
/// that ends at the `]`, or at a `:` before it: `tag` (`0x624C70`) is given the rest of the text (at most 0x1FF
/// characters) and answers the tag's type, stored at `+0x10+n`, and its value, stored at `+4n` (at most 4 tags); for
/// type `P` the value is `keep`'s (`0x464400`) answer for the tag closed with `]`. Each `[`, `:` and `]` leaves a byte at
/// `+0x20+k` (k counts in `+0x30`, at most 0x10): the number of plain characters before it, with 0x40 for `:` and 0x80
/// for `]`. A text that breaks a limit clears `+0x14` and `+0x30`. A text with so many tags that `+4n` leaves `record`
/// (which overwrites the caller's stack in the exe) is refused the same way.
pub fn parse_tray_text(text: &[u8], record: &mut [u8; TRAY_TEXT_SPACE], tag: &mut dyn FnMut(&[u8]) -> (u8, u32), keep: &mut dyn FnMut(&[u8]) -> u32) {
    fn refuse(record: &mut [u8; TRAY_TEXT_SPACE]) {
        record[0x30] = 0;
        record[0x14] = 0;
    }
    let (mut pos, mut plain, mut tags) = (0usize, 0usize, 0usize);
    record[0x30] = 0;
    while pos < text.len() {
        if plain >= 12 {
            return refuse(record);
        }
        let c = text[pos];
        record[0x14 + plain] = c;
        let before = plain.to_le_bytes()[0] & 0x3F;
        // The exe writes the position byte in two steps and reads the count again for each: with 16 bytes written the
        // first step lands on the count itself (`0x5CBB28`, `0x5CBAA2`).
        let place = |record: &mut [u8; TRAY_TEXT_SPACE], flag: u8| {
            let first = 0x20 + usize::from(record[0x30]);
            record[first] = (record[first] & 0xC0) | before;
            let second = 0x20 + usize::from(record[0x30]);
            record[second] = (record[second] & 0x3F) | flag;
        };
        match c {
            b'[' => {
                let rest = &text[pos..];
                let Some(close) = rest.iter().position(|b| *b == b']') else { return refuse(record) };
                let length = rest.iter().position(|b| *b == b':').map_or(close, |colon| colon.min(close));
                let (kind, value) = tag(&rest[..rest.len().min(0x1FF)]);
                place(record, 0);
                if 4 * tags + 4 > TRAY_TEXT_SPACE {
                    return refuse(record);
                }
                record[0x10 + tags] = kind;
                record[4 * tags..4 * tags + 4].copy_from_slice(&value.to_le_bytes());
                if kind == b'P' {
                    if length >= 0xFF {
                        return refuse(record);
                    }
                    let mut closed = rest[..length].to_vec();
                    closed.push(b']');
                    record[4 * tags..4 * tags + 4].copy_from_slice(&keep(&closed).to_le_bytes());
                }
                record[0x30] = record[0x30].wrapping_add(1);
                tags += 1;
                // The delimiter is read next.
                pos += length;
                continue;
            }
            b':' | b']' => {
                place(record, if c == b':' { 0x40 } else { 0x80 });
                record[0x30] = record[0x30].wrapping_add(1);
            }
            _ => plain += 1,
        }
        pos += 1;
    }
    if (!text.is_empty() && (plain >= 12 || tags > 4)) || record[0x30] > 0x10 {
        return refuse(record);
    }
    record[0x14 + plain] = 0;
}

/// A 0x3C-byte message record: the kind, then zeros.
fn message_record(kind: u32) -> [u8; 0x3C] {
    let mut record = [0u8; 0x3C];
    record[..4].copy_from_slice(&kind.to_le_bytes());
    record
}

/// The record of `0x5C8A90`: kind 0x18, the parsed text from `+4` (`parse_tray_text`) and the slot's low three bits at
/// `+0x38`.
pub fn tray_text_record(slot: i32, text: &[u8], tag: &mut dyn FnMut(&[u8]) -> (u8, u32), keep: &mut dyn FnMut(&[u8]) -> u32) -> [u8; 0x3C] {
    let mut parsed = [0u8; TRAY_TEXT_SPACE];
    parsed[0x34] = slot.to_le_bytes()[0] & 7;
    parse_tray_text(text, &mut parsed, tag, keep);
    let mut record = message_record(0x18);
    record[4..].copy_from_slice(&parsed[..0x38]);
    record
}

/// The record of `0x5C8C20`: kind 0x18, the name's hash at `+4`, the low bytes of the two integers at `+8` and `+9` and
/// the slot's low three bits with bit 3 at `+0x38`.
pub fn tray_image_record(slot: i32, name: &[u8], size: [i32; 2]) -> [u8; 0x3C] {
    let mut record = message_record(0x18);
    record[4..8].copy_from_slice(&mercs2_formats::hash::pandemic_hash_m2_bytes(name).to_le_bytes());
    record[8] = size[0].to_le_bytes()[0];
    record[9] = size[1].to_le_bytes()[0];
    record[0x38] = (slot.to_le_bytes()[0] & 7) | 8;
    record
}

/// The record of `0x5C8DF0`: kind 0x19 and the slot's low byte at `+4`.
pub fn tray_clear_record(slot: i32) -> [u8; 0x3C] {
    let mut record = message_record(0x19);
    record[4] = slot.to_le_bytes()[0];
    record
}

/// The end of the three tray cfuncs (`0x5C8A90`, `0x5C8C20`, `0x5C8DF0`): with `[0xDFBD74]` set and the arguments read
/// (`guid` is `None` after a failed read: nil is pushed), `0x423DC0` finds the guid's object; for a `target` that takes
/// messages and more than one player (`0x6CDAC0`), `0x6BA020` gets the object's word at `+0x2C` and the record. True is
/// pushed.
pub fn tray_slot_message(g: NetGates, guid: Option<u32>, target: Option<MessageTarget>, players: i32, record: Option<[u8; 0x3C]>) -> Outcome {
    if g.b74 == 0 {
        return Outcome::yes(vec![]);
    }
    let Some(guid) = guid else { return Outcome::nil() };
    let mut calls = vec![EngineCall { callee: 0x0042_3DC0, args: vec![CallArg::Word(guid)] }];
    if let (Some(target), Some(record)) = (target.filter(|t| t.live && players > 1), record) {
        calls.push(EngineCall { callee: 0x006B_A020, args: vec![CallArg::Word(target.owner), CallArg::Bytes(record.to_vec())] });
    }
    Outcome::yes(calls)
}

/// The arguments of `0x5C8A90`: guid, slot and text; `None` when a read fails.
pub fn read_tray_text(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<Option<(u32, i32, Vec<u8>)>> {
    let mut c = ArgCursor::new(lua, args);
    let (Some(guid), Some(slot)) = (c.userdata(), c.int()) else { return Ok(None) };
    Ok(c.string()?.map(|text| (guid, slot, c_chars(text))))
}

/// What `0x5C8C20` reads: guid, slot, image name and two integers.
pub type TrayImage = (u32, i32, Vec<u8>, [i32; 2]);

/// The arguments of `0x5C8C20`; `None` when a read fails.
pub fn read_tray_image(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<Option<TrayImage>> {
    let mut c = ArgCursor::new(lua, args);
    let (Some(guid), Some(slot)) = (c.userdata(), c.int()) else { return Ok(None) };
    let Some(name) = c.string()?.map(c_chars) else { return Ok(None) };
    let (Some(w), Some(h)) = (c.int(), c.int()) else { return Ok(None) };
    Ok(Some((guid, slot, name, [w, h])))
}

/// The arguments of `0x5C8DF0`: guid and slot; `None` when a read fails.
pub fn read_tray_clear(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> Option<(u32, i32)> {
    let mut c = ArgCursor::new(lua, args);
    let (Some(guid), Some(slot)) = (c.userdata(), c.int()) else { return None };
    Some((guid, slot))
}

/// The object `0x5C8900` takes the position of: that of player `number` (`object_of` answers `0x6CDAF0` and its word at
/// +0x20, `None` for no such player); with no such player, or no object, that of the first local player
/// (`first_local`: `0x6CD960`(0)).
pub fn revived_object(number: u32, object_of: &dyn Fn(u32) -> Option<u32>, first_local: &dyn Fn() -> u32) -> u32 {
    let object = match object_of(number) {
        Some(object) => object,
        None => object_of(first_local()).unwrap_or(0),
    };
    if object != 0 {
        return object;
    }
    object_of(first_local()).unwrap_or(object)
}

/// `0x5C8900` `Net.SendEvent_RevivePlayer`: with `[0xDFBD74]` set and the number read (`None` makes the cfunc push nil),
/// reads the transform (`0x665AF0`) of the object `revived_object` picks (`found`: the object and its position; `None`
/// when the port cannot know them, and then only the player lookup `0x6CDAF0` is named) and, with more than one player,
/// calls `0x6BA020` (`edi` = the number; the record {0x17, the number's low byte, the position}). True is pushed.
pub fn revive_player(g: NetGates, number: Option<i32>, found: Option<(u32, [f32; 3])>, players: i32) -> Outcome {
    if g.b74 == 0 {
        return Outcome::yes(vec![]);
    }
    let Some(number) = number else { return Outcome::nil() };
    let word = u32::from_le_bytes(number.to_le_bytes());
    let Some((object, at)) = found else {
        return Outcome::yes(vec![EngineCall { callee: 0x006C_DAF0, args: vec![CallArg::Word(word)] }]);
    };
    let mut calls = vec![EngineCall { callee: 0x0066_5AF0, args: vec![CallArg::Word(object)] }];
    if players > 1 {
        let mut record = message_record(0x17);
        record[4] = number.to_le_bytes()[0];
        for (slot, value) in record[8..20].as_chunks_mut::<4>().0.iter_mut().zip(at) {
            *slot = value.to_le_bytes();
        }
        calls.push(EngineCall { callee: 0x006B_A020, args: vec![CallArg::Word(word), CallArg::Bytes(record.to_vec())] });
    }
    Outcome::yes(calls)
}

/// `0x59FB00`: a string (or a number's text) as its name hash (`0x824270`); `None` for any other value and for a hash
/// of 0.
fn read_name_hash(c: &mut ArgCursor<'_>) -> LuaResult<Option<u32>> {
    let text = c.string()?.map(c_chars);
    Ok(text.map(|t| mercs2_formats::hash::pandemic_hash_m2_bytes(&t)).filter(|h| *h != 0))
}

/// The arguments of `0x5CA020`: guid, integer and name hash; `None` when a read fails.
pub fn read_pursuit_reporting(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<Option<(u32, i32, u32)>> {
    let mut c = ArgCursor::new(lua, args);
    let (Some(guid), Some(number)) = (c.userdata(), c.int()) else { return Ok(None) };
    Ok(read_name_hash(&mut c)?.map(|name| (guid, number, name)))
}

/// `0x5CA020` `Net.SetPursuitReportingState`: with both gates set and the arguments read (`None` makes the cfunc push
/// nil), calls `0x6CDDD0` (`eax` = the guid, `edx` = the name hash; stack: `[0x1176178]` and the integer) when that
/// global is non-zero (`engine`); true is pushed.
pub fn pursuit_reporting(g: NetGates, parsed: Option<(u32, i32, u32)>, engine: bool) -> Outcome {
    if g.b74 == 0 || g.b78 == 0 {
        return Outcome::yes(vec![]);
    }
    let Some((guid, number, name)) = parsed else { return Outcome::nil() };
    if !engine {
        return Outcome::yes(vec![]);
    }
    let args = vec![CallArg::Word(guid), CallArg::Word(name), CallArg::Load(0x0117_6178), int_word(number)];
    Outcome::yes(vec![EngineCall { callee: 0x006C_DDD0, args }])
}

/// The two bytes `0x5CB370` reads: each argument as an integer (0 when it does not read; a failed first read leaves the
/// argument to the second).
pub fn read_cheap_cinematic(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> [u8; 2] {
    let mut c = ArgCursor::new(lua, args);
    std::array::from_fn(|_| c.int().unwrap_or(0).to_le_bytes()[0])
}

/// `0x5CB370` `Net.SetBriefingCheapCinematic`: with both gates set and `[0x117618C]` non-zero (`engine`), calls the
/// method at slot +0x14 of the member at +0xB0 (`0x4CA1F0` by the mid-mission dump's vtable) with a pointer to the two
/// bytes; true is pushed.
pub fn cheap_cinematic(g: NetGates, bytes: [u8; 2], engine: bool) -> Outcome {
    if g.b74 == 0 || g.b78 == 0 || !engine {
        return Outcome::yes(vec![]);
    }
    let args = vec![CallArg::Member(0x0117_618C, 0xB0), CallArg::Bytes(bytes.to_vec())];
    Outcome::yes(vec![EngineCall { callee: 0x004C_A1F0, args }])
}

/// `0x5CB4D0` `Net.SetShootingGalleryBorder`: with both gates set, argument 1 is read through `0x5A0100` (`value`, 0 when
/// it does not read) and, with `[0x11761A0]` non-zero (`engine`), the method at slot +0x14 of the member at +0xF2F4
/// (`0x4CA020` by the mid-mission dump's vtable) gets a pointer to it; true is pushed.
pub fn shooting_gallery_border(g: NetGates, value: u32, engine: bool) -> Outcome {
    if g.b74 == 0 || g.b78 == 0 || !engine {
        return Outcome::yes(vec![]);
    }
    let args = vec![CallArg::Member(0x0117_61A0, 0xF2F4), CallArg::Bytes(value.to_le_bytes().to_vec())];
    Outcome::yes(vec![EngineCall { callee: 0x004C_A020, args }])
}

/// The arguments of `0x5C9600`: two strings and three numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct TextFanfare {
    /// Arguments 1 and 2.
    pub texts: [Vec<u8>; 2],
    /// Arguments 3..5.
    pub numbers: [f32; 3],
}

/// `0x5C9600`'s reads; `None` when one fails.
pub fn read_text_fanfare(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<Option<TextFanfare>> {
    let mut c = ArgCursor::new(lua, args);
    let Some(first) = c.string()?.map(c_chars) else { return Ok(None) };
    let Some(second) = c.string()?.map(c_chars) else { return Ok(None) };
    let (Some(a), Some(b), Some(d)) = (c.float(), c.float(), c.float()) else { return Ok(None) };
    Ok(Some(TextFanfare { texts: [first, second], numbers: [a, b, d] }))
}

/// `0x5C9600` `Net.SendEvent_TextFanfare`: with `[0xDFBD74]` set and the arguments read (`None` makes the cfunc push nil),
/// makes each string a handle with `0x464400` and posts the record {9, the two handles, the three numbers} with
/// `0x6B9F90`; true is pushed. `handles` is what `0x464400` answers; where the port cannot know them, the post carries no
/// record.
pub fn text_fanfare(g: NetGates, parsed: Option<&TextFanfare>, handles: Option<[u32; 2]>) -> Outcome {
    if g.b74 == 0 {
        return Outcome::yes(vec![]);
    }
    let Some(p) = parsed else { return Outcome::nil() };
    let mut calls: Vec<EngineCall> = p.texts.iter().map(|t| EngineCall { callee: 0x0046_4400, args: vec![CallArg::Text(t.clone())] }).collect();
    let record = handles.map(|handles| {
        let mut record = message_record(9);
        for (slot, word) in record[4..24].as_chunks_mut::<4>().0.iter_mut().zip(handles.into_iter().chain(p.numbers.map(f32::to_bits))) {
            *slot = word.to_le_bytes();
        }
        CallArg::Bytes(record.to_vec())
    });
    calls.push(EngineCall { callee: 0x006B_9F90, args: record.into_iter().collect() });
    Outcome::yes(calls)
}

/// The fields `0x5CB560` reads from its table, in the order of their bits (`0xBB81E4`, `0xBB81EC`, `0xBB81F4`,
/// `0xBB8200`).
pub const RECRUITS: [&str; 4] = ["Fiona", "Copter", "Mechanic", "Pilot"];

/// The mask `0x5CB560` builds: the bit of each name of `RECRUITS` whose field of argument 1, a table, is true; 0 when
/// argument 1 is not a table.
pub fn read_recruits(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> LuaResult<u32> {
    let Some(table) = ArgCursor::new(lua, args).table() else { return Ok(0) };
    let mut mask = 0;
    for (bit, name) in RECRUITS.iter().enumerate() {
        if matches!(table.get::<mercs2_luac::rt::Value>(*name)?, mercs2_luac::rt::Value::Boolean(true)) {
            mask |= 1 << bit;
        }
    }
    Ok(mask)
}

/// `0x5CB560` `Net.SendEvent_RecruitsUnlocked`: no gate. With `[0x1176180]` non-zero (`engine`) calls `0x6CE940` with
/// `edx` = a record {0, the byte 3 at +4, the mask at +8}; true is pushed.
pub fn recruits_unlocked(mask: u32, engine: bool) -> Outcome {
    if !engine {
        return Outcome::yes(vec![]);
    }
    let mut record = [0u8; 12];
    record[4] = 3;
    record[8..].copy_from_slice(&mask.to_le_bytes());
    Outcome::yes(vec![EngineCall { callee: 0x006C_E940, args: vec![CallArg::Bytes(record.to_vec())] }])
}

/// A cfunc of this file that reads its arguments, makes calls that are left out and answers true, or nil after a failed
/// read (`None`).
type ReadAndCall = fn(&Lua, &mercs2_luac::rt::MultiValue, NetGates) -> Option<Vec<EngineCall>>;

const READ_AND_CALL: &[(&str, ReadAndCall)] = &[
    ("SendEvent_AddDangerousBuilding", |lua, args, g| add_dangerous_building(g, read_building_args(lua, args))),
    ("SendEvent_RemoveDangerousBuilding", |lua, args, g| remove_dangerous_building(g, read_building_args(lua, args))),
    ("SendEvent_SetOccupiedDangerousBuilding", |lua, args, g| set_occupied_dangerous_building(g, read_building_args(lua, args))),
    ("SendEvent_AddRandomDangerousBuilding", |lua, args, g| add_random_dangerous_building(g, read_building_args(lua, args))),
    // The object's word and `[0x117618C]` are not in the port: only the callee names are used here.
    ("SendEvent_TeleportPlayer", |lua, args, g| teleport_player(g, read_teleport_args(lua, args), 0, true)),
    ("SetLastHeroTeleportLocation", |lua, args, g| set_last_hero_teleport(g, read_last_teleport_args(lua, args))),
];

/// A cfunc of this file that reads its arguments and answers an [`Outcome`]; its calls are left out.
type Posting = fn(&Lua, &mercs2_luac::rt::MultiValue, NetGates) -> LuaResult<Outcome>;

/// The ring at `[0x117616C]` is taken as present, and nothing answers for `0x6B2E80`.
const POSTED: &[(&str, Posting)] = &[
    ("SendEvent_AddRadarObjective", |lua, args, g| Ok(add_radar_objective(g, &read_radar_objective(lua, args)?, None, true))),
    ("SendEvent_AddMarkerObjective", |lua, args, g| Ok(add_marker_objective(g, &read_marker_objective(lua, args), None, true))),
    ("SendEvent_AddPdaObjective", |lua, args, g| Ok(add_pda_objective(g, &read_pda_objective(lua, args)?, None, true))),
    ("SendEvent_RemoveRadarObjective", |lua, args, g| Ok(remove_objective(g, read_removed_name(lua, args)?, RADAR_QUEUE, true))),
    ("SendEvent_RemoveMarkerObjective", |lua, args, g| Ok(remove_objective(g, read_removed_guid(lua, args), MARKER_QUEUE, true))),
    ("SendEvent_RemovePdaObjective", |lua, args, g| Ok(remove_objective(g, read_removed_name(lua, args)?, PDA_QUEUE, true))),
    ("SendEvent_ObjectiveMessage", |lua, args, g| Ok(objective_message(g, read_objective_message(lua, args)?.as_ref()))),
    ("SendEvent_Support", |lua, args, g| Ok(support_event(g, read_support(lua, args).as_ref()))),
    ("SendEvent_ShowMovie", |lua, args, g| Ok(show_movie(g, read_show_movie(lua, args)?.as_ref()))),
    // The players and the guid's object are not in the port: the lookups are named and no record is built.
    ("SendEvent_RevivePlayer", |lua, args, g| Ok(revive_player(g, read_int_arg(lua, args), None, 1))),
    ("SendEvent_SetObjectiveTraySlotText", |lua, args, g| {
        Ok(tray_slot_message(g, read_tray_text(lua, args)?.map(|p| p.0), None, 1, None))
    }),
    ("SendEvent_SetObjectiveTraySlotImage", |lua, args, g| {
        Ok(tray_slot_message(g, read_tray_image(lua, args)?.map(|p| p.0), None, 1, None))
    }),
    ("SendEvent_ClearObjectiveTraySlot", |lua, args, g| Ok(tray_slot_message(g, read_tray_clear(lua, args).map(|p| p.0), None, 1, None))),
    ("SendEvent_TextFanfare", |lua, args, g| Ok(text_fanfare(g, read_text_fanfare(lua, args)?.as_ref(), None))),
    ("SendEvent_RecruitsUnlocked", |lua, args, _| Ok(recruits_unlocked(read_recruits(lua, args)?, true))),
    // The engine objects these three need are taken as present.
    ("SetPursuitReportingState", |lua, args, g| Ok(pursuit_reporting(g, read_pursuit_reporting(lua, args)?, true))),
    ("SetBriefingCheapCinematic", |lua, args, g| Ok(cheap_cinematic(g, read_cheap_cinematic(lua, args), true))),
    ("SetShootingGalleryBorder", |lua, args, g| {
        Ok(shooting_gallery_border(g, ArgCursor::new(lua, args).userdata().unwrap_or(0), true))
    }),
];

/// The cfuncs of this file that call engine code and answer true: `(verb, original cfunc, the calls it makes)`.
type PushTrue = fn(NetGates) -> Vec<EngineCall>;

const PUSH_TRUE: &[(&str, u32, PushTrue)] = &[
    ("ExitFriendsLobby", 0x005C6980, |_| exit_friends_lobby()),
    ("SendEvent_RequestPosition", 0x005C8A50, request_position),
    ("SendEvent_HideMovie", 0x005C9080, hide_movie),
    ("BeginLayerEventGroup", 0x005C90F0, begin_layer_event_group),
    ("EndLayerEventGroup", 0x005C9130, end_layer_event_group),
    ("ApplyCachedFactionRelations", 0x005C9210, |_| apply_cached_faction_relations()),
    ("SendEvent_ForceClientTether", 0x005C9E80, force_client_tether),
    ("SendEvent_RemovePmcPdaBlip", 0x005CA900, |g| remove_pmc_pda_blip(g, true)),
    // `[0x17C0BC8]` is 1: its one writer (`0x6B3010`) stores 1.
    ("EnterFriendsLobby", 0x005C6910, |_| enter_friends_lobby(1)),
    ("SendEvent_CloseFanfare", 0x005C84C0, close_fanfare),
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
/// - `IsReadyToTether` → `true` (`0x5CB950` pushes true unless `[0xDFBD77]` is set; it is 0 in single player).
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
    // `0x5C66C0`: `[0xDFBD74]` is taken as set, `[0xDFBD75]` is the host's answer.
    let h = host.clone();
    b.real("IsMultiplayer", lua.create_function(move |_, ()| Ok(is_multiplayer(1, u8::from(h.borrow().net_is_multiplayer()))))?)?;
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
    let said = std::rc::Rc::new(std::cell::RefCell::new(Vec::<u32>::new()));
    // `0x5C6C40`: reads its arguments and answers true; the server record (`0x6B3560`) and its post are left out, and
    // the host's session start stands for them.
    let h = host.clone();
    let said_start = said.clone();
    b.real("StartServer", lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
        say_unported(&start_server(&read_start_server(lua, &args)?), &said_start);
        h.borrow_mut().net_session_start("server", None);
        Ok(true)
    })?)?;
    // `0x5C6AA0`: the post of the connect record is left out; the host's session start stands for it. The exe pushes
    // true and the shell closes on it (`mrxguishell.lua:689`): nothing in the port then loads the joined level, so no
    // value is answered.
    let h = host.clone();
    let said_connect = said.clone();
    b.real("ConnectToServer", lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
        let name = read_string_arg(lua, args.iter().next())?.map(|n| String::from_utf8_lossy(&n).into_owned());
        say_unported(&[EngineCall { callee: POST_NET_EVENT, args: vec![] }], &said_connect);
        h.borrow_mut().net_session_start("client", name.as_deref());
        Ok(())
    })?)?;
    let h = host.clone();
    // `0x5C69E0`: posts net event 0 ([`enter_lobby`]; the host's session start stands for it) and pushes true.
    let said_lobby = said.clone();
    b.real("EnterLobby", lua.create_function(move |_, _: mercs2_luac::rt::MultiValue| {
        say_unported(&enter_lobby(), &said_lobby);
        h.borrow_mut().net_session_start("lobby", None);
        Ok(true)
    })?)?;
    // Questions, not commands: `0x5C6850` answers false and `ShellBootstrap.Start` branches on it.
    for name in ["AutoServer", "AutoClient", "AutoLobby"] {
        b.real(name, lua.create_function(|_, _: mercs2_luac::rt::MultiValue| Ok(false))?)?;
    }
    // `0x5C6D30`: posts net event 4 ([`stop_session`]; the host's `net_stop` stands for it) and pushes true.
    let h = host.clone();
    let said_stop = said.clone();
    b.real("Stop", lua.create_function(move |_, _: mercs2_luac::rt::MultiValue| {
        say_unported(&stop_session(), &said_stop);
        h.borrow_mut().net_stop();
        Ok(true)
    })?)?;
    // `Net.QuitGame()` (`0x5C6D90`): posts the session's quit (event 5, `0x4BDE40`) and answers true.
    let h = host.clone();
    b.real("QuitGame", lua.create_function(move |_, _: mercs2_luac::rt::MultiValue| {
        h.borrow_mut().net_quit_game();
        Ok(true)
    })?)?;

    // Offline platform/matchmaking getters — all false in an offline single-player boot.
    const OFFLINE_FALSE: &[&str] = &[
        "IsConnectedToInternet", "IsPlatformConnected", "IsMatchmakingInternet", "IsOnlineConnected",
        "HasPlayerUnlockedCode",
    ];
    for &name in OFFLINE_FALSE {
        b.real(name, lua.create_function(|_, ()| Ok(false))?)?;
    }
    // The gates each verb below tests, read from the host's session at the call. `[0xDFBD74]` has no host method.
    let said_b74 = std::rc::Rc::new(std::cell::Cell::new(false));
    let gates: std::rc::Rc<dyn Fn() -> NetGates> = {
        let h = host.clone();
        std::rc::Rc::new(move || {
            if !said_b74.replace(true) {
                println!("[unported] 0x006CECF0 [0xDFBD74]");
            }
            let h = h.borrow();
            NetGates::from_host(h.net_is_client(), h.net_is_server())
        })
    };

    // `0x5CB950`: true unless `[0xDFBD77]` (client mode) is set. In a client session the exe returns the count
    // `[[0x1176158]+0x39] != 0` and pushes nothing; that object is not in the port, so nothing is answered there.
    let g = gates.clone();
    let said_tether = said.clone();
    b.real("IsReadyToTether", lua.create_function(move |_, ()| {
        Ok(match is_ready_to_tether(g(), 0) {
            CfuncReturn::Pushed(v) => mercs2_luac::rt::MultiValue::from_vec(vec![mercs2_luac::rt::Value::Boolean(v)]),
            CfuncReturn::Count(_) => {
                say_unported(&[EngineCall { callee: 0x0117_6158, args: vec![] }], &said_tether);
                mercs2_luac::rt::MultiValue::new()
            }
        })
    })?)?;

    // `0x5C9250` pushes true and does nothing else.
    for name in ["SendEvent_AddSupportItem", "SendEvent_RemoveSupportItem", "SendEvent_EnableHeroWeapons"] {
        b.real(name, lua.create_function(|_, _: mercs2_luac::rt::MultiValue| Ok(true))?)?;
    }

    // The cfuncs that call engine code of other areas and push true: each says `[unported] 0x<callee>` for the call it
    // leaves out (the first time) and records the verb on `net_event`.
    for &(name, _cfunc, calls) in PUSH_TRUE {
        let h = host.clone();
        let said = said.clone();
        let g = gates.clone();
        b.real(name, lua.create_function(move |_, args: mercs2_luac::rt::MultiValue| {
            say_unported(&calls(g()), &said);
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

    // Verbs that read an argument, call engine code behind a gate and push true. The object the call needs
    // (`[0x117618C]`, `[0x11761A0]`) is taken as present.
    let h = host.clone();
    let said_unload = said.clone();
    let g = gates.clone();
    b.real("UnloadMissionSpiel", lua.create_function(move |_, args: mercs2_luac::rt::MultiValue| {
        say_unported(&unload_mission_spiel(g(), read_bool_arg(args.iter().next()), true), &said_unload);
        let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
        h.borrow_mut().net_event("UnloadMissionSpiel", sa);
        Ok(true)
    })?)?;
    let h = host.clone();
    let said_interior = said.clone();
    let g = gates.clone();
    b.real("SetBriefingInterior", lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
        let name = read_string_arg(lua, args.iter().next())?;
        say_unported(&set_briefing_interior(g(), name.as_deref(), true), &said_interior);
        let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
        h.borrow_mut().net_event("SetBriefingInterior", sa);
        Ok(true)
    })?)?;
    let h = host.clone();
    let said_tutorial = said.clone();
    let g = gates.clone();
    b.real("SetTutorialMessage", lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
        let name = read_string_arg(lua, args.iter().next())?;
        say_unported(&set_tutorial_message(g(), name.as_deref(), true), &said_tutorial);
        let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
        h.borrow_mut().net_event("SetTutorialMessage", sa);
        Ok(true)
    })?)?;

    // Verbs that read an integer: a failed read answers one nil (`0x4B2A50`), otherwise the calls are left out and true is pushed.
    for (name, verb) in [
        ("SendEvent_RemovePDAMission", remove_pda_mission as fn(NetGates, Option<i32>) -> Option<Vec<EngineCall>>),
        ("SendEvent_RemoveHqPdaBlip", remove_hq_pda_blip),
    ] {
        let h = host.clone();
        let said = said.clone();
        let g = gates.clone();
        b.real(name, lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
            let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
            let answer = match verb(g(), read_int_arg(lua, &args)) {
                Some(calls) => {
                    say_unported(&calls, &said);
                    mercs2_luac::rt::Value::Boolean(true)
                }
                None => mercs2_luac::rt::Value::Nil,
            };
            h.borrow_mut().net_event(name, sa);
            Ok(answer)
        })?)?;
    }

    // The fanfares `0x5C97D0`, `0x5C9990`, `0x5C9B20`, `0x5C9CD0`: the arguments are read; the record builder and the
    // post through `0x6B9F90` are left out. A failed read answers nil, otherwise true.
    fn fanfare_answer(calls: Option<Vec<EngineCall>>, said: &std::cell::RefCell<Vec<u32>>) -> mercs2_luac::rt::Value {
        match calls {
            Some(calls) => {
                say_unported(&calls, said);
                mercs2_luac::rt::Value::Boolean(true)
            }
            None => mercs2_luac::rt::Value::Nil,
        }
    }
    let (h, said_f, g) = (host.clone(), said.clone(), gates.clone());
    b.real("SendEvent_CardFanfare", lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
        let parsed = read_card_fanfare(lua, &args)?;
        let answer = fanfare_answer(card_fanfare(g(), parsed.as_ref()), &said_f);
        let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
        h.borrow_mut().net_event("SendEvent_CardFanfare", sa);
        Ok(answer)
    })?)?;
    let (h, said_f, g) = (host.clone(), said.clone(), gates.clone());
    b.real("SendEvent_HVTFanfare", lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
        let parsed = read_hvt_fanfare(lua, &args)?;
        let answer = fanfare_answer(hvt_fanfare(g(), parsed.as_ref()), &said_f);
        let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
        h.borrow_mut().net_event("SendEvent_HVTFanfare", sa);
        Ok(answer)
    })?)?;
    let (h, said_f, g) = (host.clone(), said.clone(), gates.clone());
    b.real("SendEvent_UnlockFanfare", lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
        let parsed = read_unlock_fanfare(lua, &args)?;
        let answer = fanfare_answer(unlock_fanfare(g(), parsed.as_ref()), &said_f);
        let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
        h.borrow_mut().net_event("SendEvent_UnlockFanfare", sa);
        Ok(answer)
    })?)?;
    let (h, said_f, g) = (host.clone(), said.clone(), gates.clone());
    b.real("SendEvent_BatchUnlockFanfare", lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
        let parsed = read_batch_unlock_fanfare(lua, &args)?;
        let answer = fanfare_answer(batch_unlock_fanfare(g(), parsed.as_ref()), &said_f);
        let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
        h.borrow_mut().net_event("SendEvent_BatchUnlockFanfare", sa);
        Ok(answer)
    })?)?;

    for &(name, verb) in READ_AND_CALL {
        let (h, said_r, g) = (host.clone(), said.clone(), gates.clone());
        b.real(name, lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
            let answer = match verb(lua, &args, g()) {
                Some(calls) => {
                    say_unported(&calls, &said_r);
                    mercs2_luac::rt::Value::Boolean(true)
                }
                None => mercs2_luac::rt::Value::Nil,
            };
            let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
            h.borrow_mut().net_event(name, sa);
            Ok(answer)
        })?)?;
    }

    for &(name, verb) in POSTED {
        let (h, said_p, g) = (host.clone(), said.clone(), gates.clone());
        b.real(name, lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
            let outcome = verb(lua, &args, g())?;
            say_unported(&outcome.calls, &said_p);
            let answer = match outcome.pushed {
                Pushed::Bool(v) => vec![mercs2_luac::rt::Value::Boolean(v)],
                Pushed::Nil => vec![mercs2_luac::rt::Value::Nil],
                Pushed::Nothing => vec![],
            };
            let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
            h.borrow_mut().net_event(name, sa);
            Ok(mercs2_luac::rt::MultiValue::from_vec(answer))
        })?)?;
    }

    // `0x5C6DF0`: the arguments are read. The object lookup (`0x423DC0`) and the player count (`0x6CDAC0`, which gates
    // the send through `0x6BB4C0`: with one player the exe sends nothing) are left out.
    let (h, said_f, g) = (host.clone(), said.clone(), gates.clone());
    b.real("SendEvent_ShowMessage", lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
        let parsed = read_show_message(lua, &args)?;
        let gate = g();
        let answer = match show_message(gate, parsed.as_ref(), None, 1, None) {
            Some(calls) => {
                say_unported(&calls, &said_f);
                if !calls.is_empty() {
                    say_unported(&[EngineCall { callee: 0x006C_DAC0, args: vec![] }], &said_f);
                }
                mercs2_luac::rt::Value::Boolean(true)
            }
            None => mercs2_luac::rt::Value::Nil,
        };
        let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
        h.borrow_mut().net_event("SendEvent_ShowMessage", sa);
        Ok(answer)
    })?)?;

    // `0x5C8180`: the arguments are read; the record builders and the posts are left out.
    let (h, said_f, g) = (host.clone(), said.clone(), gates.clone());
    b.real("SendEvent_Fanfare", lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
        let parsed = read_fanfare(lua, &args)?;
        // What `0x6FBEB0` answers is not known here.
        let (calls, pushed) = fanfare(g(), parsed.as_ref(), &[]);
        say_unported(&calls, &said_f);
        let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
        h.borrow_mut().net_event("SendEvent_Fanfare", sa);
        Ok(if pushed { mercs2_luac::rt::Value::Boolean(true) } else { mercs2_luac::rt::Value::Nil })
    })?)?;

    // `0x5CB800`: true when both gates are set (the call to `0x6C2930` is left out), false otherwise.
    let h = host.clone();
    let said_join = said.clone();
    let g = gates.clone();
    b.real("SendEvent_JoinPOForceRequest", lua.create_function(move |_, args: mercs2_luac::rt::MultiValue| {
        let (calls, pushed) = join_po_force_request(g());
        say_unported(&calls, &said_join);
        let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
        h.borrow_mut().net_event("SendEvent_JoinPOForceRequest", sa);
        Ok(pushed)
    })?)?;

    // `0x5C9EF0`: the arguments are read. Whether the message posts through `0x6B9F90` depends on the answer of
    // `0x6FC5C0` (another area's, unknown here): the post is left out and logged.
    let h = host.clone();
    let said_pursuit = said.clone();
    let g = gates.clone();
    b.real("SendEvent_PursuitMessage", lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
        let parsed = read_pursuit_args(lua, &args)?;
        let view = parsed.as_ref().map(|(first, name, last)| (*first, name.as_deref(), *last));
        let answer = match pursuit_message(g(), view, false) {
            Some(calls) => {
                say_unported(&calls, &said_pursuit);
                if !calls.is_empty() {
                    say_unported(&[EngineCall { callee: 0x006B_9F90, args: vec![] }], &said_pursuit);
                }
                mercs2_luac::rt::Value::Boolean(true)
            }
            None => mercs2_luac::rt::Value::Nil,
        };
        let sa: Vec<String> = args.iter().map(super::stringify_arg).collect();
        h.borrow_mut().net_event("SendEvent_PursuitMessage", sa);
        Ok(answer)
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
    pub(super) fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// Every case must have returned.
    pub(super) fn all_returned(v: &Vectors) -> Vec<&Case> {
        let other = v.cases.iter().filter(|c| c.end != End::Returned).count();
        assert_eq!(other, 0, "every case must return");
        assert!(!v.cases.is_empty(), "the vectors file has cases");
        v.cases.iter().collect()
    }

    /// The little-endian word at byte `off` of a captured block.
    pub(super) fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    /// One recorded call: the stub's address and, per argument, its word and the bytes behind it (if declared).
    pub(super) struct Recorded {
        pub(super) at: u32,
        pub(super) words: Vec<u32>,
        pub(super) bytes: Vec<Option<Vec<u8>>>,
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
    pub(super) fn calls(v: &Vectors, c: &Case, idx: usize) -> Vec<Recorded> {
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
    pub(super) fn same_calls(port: &[EngineCall], exe: &[Recorded], loads: &[(u32, u32)], case: u32) {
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
                    CallArg::Member(g, _) => {
                        // `loads` gives the marker the spec put in the member's second word; the stub captured 8 bytes at `this`.
                        let want = loads.iter().find(|(a, _)| a == g).expect("the spec names this member's marker").1;
                        let got = e.bytes[i].as_ref().expect("the stub captures the member's first words");
                        assert_eq!(want, word_at(got, 4), "marker behind argument {i}, case {case}");
                    }
                    CallArg::LowByte(b) => assert_eq!(u32::from(*b), e.words[i] & 0xFF, "low byte of argument {i}, case {case}"),
                    CallArg::LoadLowByteCleared(g) => {
                        let want = loads.iter().find(|(a, _)| a == g).expect("the spec pokes this global").1 & 0xFFFF_FF00;
                        assert_eq!(want, e.words[i], "loaded argument {i} with al cleared, case {case}");
                    }
                    CallArg::Result(callee) => {
                        // `loads` gives the word the spec makes the stub at `callee` return.
                        let want = loads.iter().find(|(a, _)| a == callee).expect("the spec names what this callee returns").1;
                        assert_eq!(want, e.words[i], "returned argument {i}, case {case}");
                    }
                    CallArg::Text(t) => {
                        let got = e.bytes[i].as_ref().expect("the stub captures the characters");
                        let len = got.iter().position(|b| *b == 0).expect("the characters end within the capture");
                        assert_eq!(t.as_slice(), &got[..len], "characters of argument {i}, case {case}");
                    }
                }
            }
        }
    }

    /// The host the bindings run on; every method the `Net` verbs under test reach keeps the trait's default.
    struct NetHost {
        guids: Rc<RefCell<mercs2_core::GuidMap>>,
        /// `Net.IsActive` and `Net.GetHostName` of the host's session.
        active: bool,
        host_name: String,
        /// `Net.IsClient` / `Net.IsServer` of the host's session.
        modes: (bool, bool),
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
        fn net_is_client(&self) -> bool {
            self.modes.0
        }
        fn net_is_active(&self) -> bool {
            self.active
        }
        fn net_host_name(&self) -> String {
            self.host_name.clone()
        }
        fn net_is_server(&self) -> bool {
            self.modes.1
        }
        fn net_session_start(&mut self, mode: &str, _host: Option<&str>) {
            self.modes = (mode == "client", mode == "server");
        }
    }

    pub(super) fn bare_host() -> ScriptHost {
        host_in_mode(false, true)
    }

    /// A host whose session is a client (`Net.IsClient`) and/or the server (`Net.IsServer`).
    pub(super) fn host_in_mode(client: bool, server: bool) -> ScriptHost {
        host_with(client, server, false, "")
    }

    /// As [`host_in_mode`], with the session's active flag and host name.
    pub(super) fn host_with(client: bool, server: bool, active: bool, host_name: &str) -> ScriptHost {
        let host: SharedHost =
            Rc::new(RefCell::new(NetHost { guids: Rc::default(), modes: (client, server), active, host_name: host_name.to_string() }));
        let sh = ScriptHost::bare().expect("bare host");
        sh.register_engine_reported(host).expect("register engine");
        sh
    }

    /// Checks the exe pushed the boolean true: returns 1, the top moved by 8 and the slot holds value 1 with tag 1
    /// (LUA_TBOOLEAN). `l_in` is the input index of the lua_State block, `out_l` and `out_stk` the output indexes of
    /// its capture and the stack block's. The frame block `ci` is not compared: it is the C API's own call-frame
    /// bookkeeping, which the port's Lua VM does not keep.
    pub(super) fn pushed_true(c: &Case, l_in: usize, out_l: usize, out_stk: usize) {
        let (l_in, l_out, stk) = (&c.inputs[l_in], &c.outputs[out_l], &c.outputs[out_stk]);
        assert_eq!(word_at(&c.outputs[0], 0), 1, "the exe returns 1, case {}", c.index);
        let top_in = word_at(l_in, 8);
        assert_eq!(word_at(l_out, 8), top_in + 8, "one value pushed, case {}", c.index);
        assert_eq!(word_at(stk, 0x40), 1, "boolean true, case {}", c.index);
        assert_eq!(word_at(stk, 0x44), 1, "LUA_TBOOLEAN tag, case {}", c.index);
    }

    /// The port's binding answers exactly one value, true.
    pub(super) fn binding_pushes_true(sh: &ScriptHost, call: &str) {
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

/// The lane script_c025's `Net` bindings against the exe's own bytes (same method as `fn_vectors_i2_script_01`, whose
/// loader and call-recording helpers it reuses).
#[cfg(test)]
mod fn_vectors_script_c025 {
    use mercs2_formats::fn_vectors::{Case, Vectors};

    use super::fn_vectors_i2_script_01::{all_returned, bare_host, binding_pushes_true, calls, load, pushed_true, same_calls, word_at};
    use super::*;

    /// Checks the exe returned 1 and pushed the boolean `want`: the top moved by 8, value `want`, tag 1.
    pub(super) fn pushed_bool(c: &Case, l_in: usize, want: bool) {
        let (l_in, l_out, stk) = (&c.inputs[l_in], &c.outputs[1], &c.outputs[2]);
        assert_eq!(word_at(&c.outputs[0], 0), 1, "the exe returns 1, case {}", c.index);
        assert_eq!(word_at(l_out, 8), word_at(l_in, 8) + 8, "one value pushed, case {}", c.index);
        assert_eq!(word_at(stk, 0x40), u32::from(want), "the boolean, case {}", c.index);
        assert_eq!(word_at(stk, 0x44), 1, "LUA_TBOOLEAN tag, case {}", c.index);
    }

    /// `0x005CACC0` (`Net.IsMatchmakingInternet`, `Net.IsOnlineEnabled`): `[0xDFBD74] != 0 && [0x17C0BC8] == 1`.
    #[test]
    fn fn_005cacc0_online_matchmaking() {
        let v = load(include_str!("../../tests/fn_vectors/005cacc0.vec"), "0x005cacc0");
        for c in all_returned(&v) {
            // inputs: gate, mode, L, ci, stk.
            pushed_bool(c, 2, online_matchmaking(c.inputs[0][0], word_at(&c.inputs[1], 0)));
        }
    }

    /// `0x005CAD10` (`Net.IsPlatformConnected`, `Net.IsConnectedToInternet`, `Net.IsOnlineConnected`): `[0x17C0BBF] != 0`.
    #[test]
    fn fn_005cad10_online_platform_flag() {
        let v = load(include_str!("../../tests/fn_vectors/005cad10.vec"), "0x005cad10");
        for c in all_returned(&v) {
            // inputs: flag, L, ci, stk.
            pushed_bool(c, 1, online_platform_flag(c.inputs[0][0]));
        }
    }

    /// `0x005CB6B0` `Net.HasPlayerUnlockedCode`.
    #[test]
    fn fn_005cb6b0_has_player_unlocked_code() {
        let v = load(include_str!("../../tests/fn_vectors/005cb6b0.vec"), "0x005cb6b0");
        for c in all_returned(&v) {
            // inputs: gate, online, code, L, ci, stk.
            pushed_bool(c, 3, has_player_unlocked_code(c.inputs[0][0], c.inputs[1][0], c.inputs[2][0]));
        }
    }

    /// `0x005CB950` `Net.IsReadyToTether`: the pushed true, or the count with nothing pushed.
    #[test]
    fn fn_005cb950_is_ready_to_tether() {
        let v = load(include_str!("../../tests/fn_vectors/005cb950.vec"), "0x005cb950");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.IsReadyToTether()");
        for c in all_returned(&v) {
            // inputs: gate (74 at 0, 77 at 3), slot, obj, L, ci, stk.
            let g = NetGates { b74: c.inputs[0][0], b77: c.inputs[0][3], b78: 0 };
            match is_ready_to_tether(g, c.inputs[2][TETHER_READY_FLAG_OFFSET]) {
                CfuncReturn::Pushed(b) => pushed_bool(c, 3, b),
                CfuncReturn::Count(n) => {
                    assert_eq!(word_at(&c.outputs[0], 0), n, "the result count, case {}", c.index);
                    assert_eq!(word_at(&c.outputs[1], 8), word_at(&c.inputs[3], 8), "nothing pushed, case {}", c.index);
                }
            }
        }
    }

    /// `0x005CB900` `Net.DoneReloadingLayers`: clears two bytes of the object at `[0x1176164]`; pushes true.
    #[test]
    fn fn_005cb900_done_reloading_layers() {
        let v = load(include_str!("../../tests/fn_vectors/005cb900.vec"), "0x005cb900");
        for c in all_returned(&v) {
            // inputs: gate, slot, obj, L, ci, stk. outputs: eax, L, stk, obj.
            pushed_true(c, 3, 1, 2);
            let mut obj = c.inputs[2].clone();
            done_reloading_layers(NetGates { b74: 0, b77: 0, b78: c.inputs[0][0] }, &mut obj);
            assert_eq!(obj, c.outputs[3], "the object after the call, case {}", c.index);
        }
    }

    /// `0x005C9E80` `Net.SendEvent_ForceClientTether`: calls `0x6B9F90` with the 0x3C-byte record; pushes true.
    #[test]
    fn fn_005c9e80_force_client_tether() {
        let v = load(include_str!("../../tests/fn_vectors/005c9e80.vec"), "0x005c9e80");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.SendEvent_ForceClientTether()");
        for c in all_returned(&v) {
            // inputs: gate, L, ci, stk. outputs: eax, L, stk, calls.
            pushed_true(c, 1, 1, 2);
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: 0 };
            same_calls(&force_client_tether(g), &calls(&v, c, 3), &[], c.index);
        }
    }

    /// The argument-1 TValue a vectors case put on the stack (`{value word, tag word}` at the stack block's start) as
    /// a Lua value: nil, a boolean, or a number for the tags these vectors use for "something else".
    fn arg_value(stk: &[u8]) -> mercs2_luac::rt::Value {
        match word_at(stk, 4) {
            0 => mercs2_luac::rt::Value::Nil,
            1 => mercs2_luac::rt::Value::Boolean(word_at(stk, 0) != 0),
            _ => mercs2_luac::rt::Value::Number(0.0),
        }
    }

    /// The characters of the string a case's string TValue names (tag 4, characters at +0x10 of the string object
    /// block `s`), or `None` for any other tag.
    fn arg_string(stk: &[u8], s: &[u8]) -> Option<Vec<u8>> {
        (word_at(stk, 4) == 4).then(|| {
            let chars = &s[0x10..];
            chars[..chars.iter().position(|b| *b == 0).expect("the string ends")].to_vec()
        })
    }

    /// The integer a case's argument-1 TValue reads as through the port's `read_int_arg`: a number (tag 3) is the float
    /// in the value word; nil (tag 0) and every other tag (a boolean stands for them) fail.
    fn int_read(sh: &crate::ScriptHost, stk: &[u8]) -> Option<i32> {
        let v = match word_at(stk, 4) {
            3 => mercs2_luac::rt::Value::Number(f32::from_bits(word_at(stk, 0))),
            0 => mercs2_luac::rt::Value::Nil,
            _ => mercs2_luac::rt::Value::Boolean(true),
        };
        read_int_arg(sh.lua(), &mercs2_luac::rt::MultiValue::from_vec(vec![v]))
    }

    /// The exe pushed one nil and returned 1 (`0x4B2A50`): the top moved by 8 and the slot's tag is 0.
    pub(super) fn pushed_nil(c: &Case, l_in: usize) {
        assert_eq!(word_at(&c.outputs[0], 0), 1, "the exe returns 1, case {}", c.index);
        assert_eq!(word_at(&c.outputs[1], 8), word_at(&c.inputs[l_in], 8) + 8, "one value pushed, case {}", c.index);
        assert_eq!(word_at(&c.outputs[2], 0x44), 0, "LUA_TNIL tag, case {}", c.index);
    }

    /// `0x005CA3F0` `Net.SendEvent_RemovePDAMission`: the integer argument and the calls to `0x700B10`, `0x700CC0`.
    #[test]
    fn fn_005ca3f0_remove_pda_mission() {
        let v = load(include_str!("../../tests/fn_vectors/005ca3f0.vec"), "0x005ca3f0");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.SendEvent_RemovePDAMission(3)");
        for c in all_returned(&v) {
            // inputs: gate, L, ci, stk. outputs: eax, L, stk, calls. The spec pokes 0x01234560 at [0x11761A0].
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: c.inputs[0][4] };
            match remove_pda_mission(g, int_read(&sh, &c.inputs[3])) {
                Some(port) => {
                    pushed_true(c, 1, 1, 2);
                    same_calls(&port, &calls(&v, c, 3), &[(0x0117_61A0, 0x0123_4560)], c.index);
                }
                None => {
                    pushed_nil(c, 1);
                    assert!(calls(&v, c, 3).is_empty(), "no call after a failed read, case {}", c.index);
                }
            }
        }
    }

    /// `0x005CA6B0` `Net.SendEvent_RemoveHqPdaBlip`: the integer argument and the call to `0x6FC200`.
    #[test]
    fn fn_005ca6b0_remove_hq_pda_blip() {
        let v = load(include_str!("../../tests/fn_vectors/005ca6b0.vec"), "0x005ca6b0");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.SendEvent_RemoveHqPdaBlip(3)");
        for c in all_returned(&v) {
            // inputs: gate, L, ci, stk. outputs: eax, L, stk, calls.
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: c.inputs[0][4] };
            match remove_hq_pda_blip(g, int_read(&sh, &c.inputs[3])) {
                Some(port) => {
                    pushed_true(c, 1, 1, 2);
                    same_calls(&port, &calls(&v, c, 3), &[], c.index);
                }
                None => {
                    pushed_nil(c, 1);
                    assert!(calls(&v, c, 3).is_empty(), "no call after a failed read, case {}", c.index);
                }
            }
        }
    }

    /// The three argument TValues of `0x5C9EF0`'s vectors (`{value, tag}` at 0, 8 and 16 of the stack block; the string
    /// object block `s` for tag 4) as Lua values: a number is the float in the value word, nil and a boolean stand for
    /// tags 0 and 1, and every other tag (a light userdata, which no reader here takes) as a boolean.
    fn pursuit_values(sh: &crate::ScriptHost, stk: &[u8], s: &[u8]) -> mercs2_luac::rt::MultiValue {
        use mercs2_luac::rt::Value;
        let mut out = Vec::new();
        for i in 0..3 {
            let (word, tag) = (word_at(stk, i * 8), word_at(stk, i * 8 + 4));
            out.push(match tag {
                0 => Value::Nil,
                3 => Value::Number(f32::from_bits(word)),
                4 => Value::String(sh.lua().create_string(arg_string(&stk[i * 8..], s).expect("a string tag")).expect("string")),
                _ => Value::Boolean(true),
            });
        }
        mercs2_luac::rt::MultiValue::from_vec(out)
    }

    /// `0x005C9EF0` `Net.SendEvent_PursuitMessage` against both vectors files: `0x6FC5C0` answering non-zero (the
    /// message posts through `0x6B9F90`) and zero.
    #[test]
    fn fn_005c9ef0_pursuit_message() {
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.SendEvent_PursuitMessage(1, 'x', 2)");
        for (text, accepted) in [(include_str!("../../tests/fn_vectors/005c9ef0.vec"), true), (include_str!("../../tests/fn_vectors/005c9ef0_no.vec"), false)] {
            let v = load(text, "0x005c9ef0");
            for c in all_returned(&v) {
                // inputs: gate (74 at 0, 78 at 4), L, ci, stk, s. outputs: eax, L, stk, calls.
                let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: c.inputs[0][4] };
                let parsed = read_pursuit_args(sh.lua(), &pursuit_values(&sh, &c.inputs[3], &c.inputs[4])).expect("read");
                let view = parsed.as_ref().map(|(first, name, last)| (*first, name.as_deref(), *last));
                match pursuit_message(g, view, accepted) {
                    Some(port) => {
                        pushed_true(c, 1, 1, 2);
                        same_calls(&port, &calls(&v, c, 3), &[], c.index);
                    }
                    None => {
                        pushed_nil(c, 1);
                        assert!(calls(&v, c, 3).is_empty(), "no call after a failed read, case {}", c.index);
                    }
                }
            }
        }
    }

    /// The first `n` argument TValues of a vectors case's stack block (`{value word, tag word}` each) as Lua values; a
    /// string (tag 4) takes its characters from the object block `objs[i]` (+0x10).
    pub(super) fn lua_values(sh: &crate::ScriptHost, stk: &[u8], objs: &[Option<&[u8]>]) -> mercs2_luac::rt::MultiValue {
        use mercs2_luac::rt::Value;
        let mut out = Vec::new();
        for (i, obj) in objs.iter().enumerate() {
            let (word, tag) = (word_at(stk, i * 8), word_at(stk, i * 8 + 4));
            out.push(match tag {
                0 => Value::Nil,
                1 => Value::Boolean(word != 0),
                2 => Value::LightUserData(mercs2_luac::rt::LightUserData(word as usize as *mut std::ffi::c_void)),
                3 => Value::Number(f32::from_bits(word)),
                4 => Value::String(sh.lua().create_string(arg_string(&stk[i * 8..], obj.expect("a string object")).expect("a string tag")).expect("string")),
                other => panic!("tag {other} is not in these vectors"),
            });
        }
        mercs2_luac::rt::MultiValue::from_vec(out)
    }

    /// The port's answer against the exe's push and calls for one case: true with the calls, or nil with none.
    fn check_fanfare(v: &Vectors, c: &Case, port: Option<Vec<EngineCall>>) {
        match port {
            Some(port) => {
                pushed_true(c, 1, 1, 2);
                same_calls(&port, &calls(v, c, 3), &[], c.index);
            }
            None => {
                pushed_nil(c, 1);
                assert!(calls(v, c, 3).is_empty(), "no call after a failed read, case {}", c.index);
            }
        }
    }

    /// `0x005C9990` `Net.SendEvent_HVTFanfare`.
    #[test]
    fn fn_005c9990_hvt_fanfare() {
        let v = load(include_str!("../../tests/fn_vectors/005c9990.vec"), "0x005c9990");
        let sh = bare_host();
        for c in all_returned(&v) {
            // inputs: gate, L, ci, stk, s, u. The strings are arguments 2 and 3.
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: 0 };
            let objs = [None, Some(&c.inputs[4][..]), Some(&c.inputs[5][..]), None, None, None];
            let parsed = read_hvt_fanfare(sh.lua(), &lua_values(&sh, &c.inputs[3], &objs)).expect("read");
            check_fanfare(&v, c, hvt_fanfare(g, parsed.as_ref()));
        }
    }

    /// `0x005C9B20` `Net.SendEvent_UnlockFanfare`.
    #[test]
    fn fn_005c9b20_unlock_fanfare() {
        let v = load(include_str!("../../tests/fn_vectors/005c9b20.vec"), "0x005c9b20");
        let sh = bare_host();
        for c in all_returned(&v) {
            // inputs: gate, L, ci, stk, s, u, v. The strings are arguments 1..3.
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: 0 };
            let objs = [Some(&c.inputs[4][..]), Some(&c.inputs[5][..]), Some(&c.inputs[6][..]), None, None, None];
            let parsed = read_unlock_fanfare(sh.lua(), &lua_values(&sh, &c.inputs[3], &objs)).expect("read");
            check_fanfare(&v, c, unlock_fanfare(g, parsed.as_ref()));
        }
    }

    /// `0x005C9CD0` `Net.SendEvent_BatchUnlockFanfare`.
    #[test]
    fn fn_005c9cd0_batch_unlock_fanfare() {
        let v = load(include_str!("../../tests/fn_vectors/005c9cd0.vec"), "0x005c9cd0");
        let sh = bare_host();
        for c in all_returned(&v) {
            // inputs: gate, L, ci, stk, s, u, v. The strings are arguments 2..4.
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: 0 };
            let objs = [None, Some(&c.inputs[4][..]), Some(&c.inputs[5][..]), Some(&c.inputs[6][..]), None, None];
            let parsed = read_batch_unlock_fanfare(sh.lua(), &lua_values(&sh, &c.inputs[3], &objs)).expect("read");
            check_fanfare(&v, c, batch_unlock_fanfare(g, parsed.as_ref()));
        }
    }

    /// `0x005C97D0` `Net.SendEvent_CardFanfare`.
    #[test]
    fn fn_005c97d0_card_fanfare() {
        let v = load(include_str!("../../tests/fn_vectors/005c97d0.vec"), "0x005c97d0");
        let sh = bare_host();
        for c in all_returned(&v) {
            // inputs: gate, L, ci, stk, then seven string objects. Arguments 1..7 are strings, argument 8 a float.
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: 0 };
            let objs: Vec<Option<&[u8]>> = (4..11).map(|i| Some(&c.inputs[i][..])).chain(std::iter::once(None)).collect();
            let parsed = read_card_fanfare(sh.lua(), &lua_values(&sh, &c.inputs[3], &objs)).expect("read");
            check_fanfare(&v, c, card_fanfare(g, parsed.as_ref()));
        }
    }

    /// The bindings read `[0xDFBD77]` (client) and `[0xDFBD78]` (server) from the host's session, not from a fixed
    /// single-player value: a client session answers `IsReadyToTether` with no pushed value (the exe returns a count) and
    /// `SendEvent_JoinPOForceRequest` with false.
    #[test]
    fn bindings_take_the_gates_from_the_host() {
        let sp = bare_host();
        let tether: bool = sp.eval("return Net.IsReadyToTether()").expect("eval");
        assert!(tether, "a single-player session answers true");
        let join: bool = sp.eval("return Net.SendEvent_JoinPOForceRequest()").expect("eval");
        assert!(join, "a server session answers true");
        // The same installed bindings after the session changes: the gates are read at the call.
        let after: bool = sp
            .eval("Net.ConnectToServer('x') return Net.SendEvent_JoinPOForceRequest() == false and select('#', Net.IsReadyToTether()) == 0")
            .expect("eval");
        assert!(after, "a session that became a client is read at the call");
        let client = super::fn_vectors_i2_script_01::host_in_mode(true, false);
        let none: f64 = client.eval("return select('#', Net.IsReadyToTether())").expect("eval");
        assert_eq!(none, 0.0, "a client session pushes nothing from IsReadyToTether");
        let join: bool = client.eval("return Net.SendEvent_JoinPOForceRequest()").expect("eval");
        assert!(!join, "[0xDFBD78] clear: false");
        let layer: bool = client.eval("return Net.BeginLayerEventGroup()").expect("eval");
        assert!(layer, "BeginLayerEventGroup still answers true (it tests [0xDFBD77] == 0 only for its call)");
    }

    /// `0x005CA900` `Net.SendEvent_RemovePmcPdaBlip`: the virtual call on the member object of `[0x11761A0]`; pushes true.
    #[test]
    fn fn_005ca900_remove_pmc_pda_blip() {
        let v = load(include_str!("../../tests/fn_vectors/005ca900.vec"), "0x005ca900");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.SendEvent_RemovePmcPdaBlip()");
        for c in all_returned(&v) {
            // inputs: gate, slot, obj, vt, L, ci, stk. outputs: eax, L, stk, calls. The member's marker is the word at +0xEC1C.
            pushed_true(c, 4, 1, 2);
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: c.inputs[0][4] };
            let marker = word_at(&c.inputs[2], 0xEC1C);
            same_calls(&remove_pmc_pda_blip(g, true), &calls(&v, c, 3), &[(0x0117_61A0, marker)], c.index);
        }
    }

    /// `0x005CA900`, the branch with `[0x11761A0]` zero: no call, true pushed.
    #[test]
    fn fn_005ca900_remove_pmc_pda_blip_null_object() {
        let v = load(include_str!("../../tests/fn_vectors/005ca900_null.vec"), "0x005ca900");
        for c in all_returned(&v) {
            // inputs: gate, L, ci, stk.
            pushed_true(c, 1, 1, 2);
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: c.inputs[0][4] };
            same_calls(&remove_pmc_pda_blip(g, false), &calls(&v, c, 3), &[], c.index);
        }
    }

    /// `0x005CAFF0` `Net.UnloadMissionSpiel`: the boolean argument and the call to `0x6F64A0`; pushes true.
    #[test]
    fn fn_005caff0_unload_mission_spiel() {
        let v = load(include_str!("../../tests/fn_vectors/005caff0.vec"), "0x005caff0");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.UnloadMissionSpiel(true)");
        for c in all_returned(&v) {
            // inputs: gate (74 at 0, 78 at 4), slot, L, ci, stk. outputs: eax, L, stk, calls.
            pushed_true(c, 2, 1, 2);
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: c.inputs[0][4] };
            let slot = word_at(&c.inputs[1], 0);
            let flag = read_bool_arg(Some(&arg_value(&c.inputs[4])));
            same_calls(&unload_mission_spiel(g, flag, slot != 0), &calls(&v, c, 3), &[(0x0117_618C, slot)], c.index);
        }
    }

    /// `0x005CB080` `Net.SetBriefingInterior`: the string argument and the call to `0x6F6620`; pushes true.
    #[test]
    fn fn_005cb080_set_briefing_interior() {
        let v = load(include_str!("../../tests/fn_vectors/005cb080.vec"), "0x005cb080");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.SetBriefingInterior('x')");
        for c in all_returned(&v) {
            // inputs: gate, slot, L, ci, stk, s. outputs: eax, L, stk, calls.
            pushed_true(c, 2, 1, 2);
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: c.inputs[0][4] };
            let slot = word_at(&c.inputs[1], 0);
            let name = arg_string(&c.inputs[4], &c.inputs[5]);
            same_calls(&set_briefing_interior(g, name.as_deref(), slot != 0), &calls(&v, c, 3), &[(0x0117_618C, slot)], c.index);
        }
    }

    /// `0x005CB880` `Net.SetTutorialMessage`: the string argument and the call to `0x700770`; pushes true.
    #[test]
    fn fn_005cb880_set_tutorial_message() {
        let v = load(include_str!("../../tests/fn_vectors/005cb880.vec"), "0x005cb880");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.SetTutorialMessage('x')");
        for c in all_returned(&v) {
            pushed_true(c, 2, 1, 2);
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: c.inputs[0][4] };
            let slot = word_at(&c.inputs[1], 0);
            let name = arg_string(&c.inputs[4], &c.inputs[5]);
            same_calls(&set_tutorial_message(g, name.as_deref(), slot != 0), &calls(&v, c, 3), &[(0x0117_61A0, slot)], c.index);
        }
    }

    /// `0x005CB800` `Net.SendEvent_JoinPOForceRequest`: with both gates calls `0x6C2930` and pushes true, else false.
    #[test]
    fn fn_005cb800_join_po_force_request() {
        let v = load(include_str!("../../tests/fn_vectors/005cb800.vec"), "0x005cb800");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.SendEvent_JoinPOForceRequest()");
        for c in all_returned(&v) {
            // inputs: gate (74 at 0, 78 at 4), L, ci, stk. The spec pokes the word 0x01234560 at [0x1176158].
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: c.inputs[0][4] };
            let (port_calls, pushed) = join_po_force_request(g);
            pushed_bool(c, 1, pushed);
            same_calls(&port_calls, &calls(&v, c, 3), &[(0x0117_6158, 0x0123_4560)], c.index);
        }
    }
}

/// The lane script_net2's `Net` bindings against the exe's own bytes (same method and helpers as the two modules above).
#[cfg(test)]
mod fn_vectors_script_net2 {
    use super::fn_vectors_i2_script_01::{all_returned, bare_host, binding_pushes_true, calls, host_with, load, pushed_true, same_calls, word_at};
    use super::fn_vectors_script_c025::{lua_values, pushed_bool, pushed_nil};
    use super::*;

    /// The characters before the first NUL.
    fn until_nul(b: &[u8]) -> &[u8] {
        &b[..b.iter().position(|c| *c == 0).expect("the string ends")]
    }

    /// The exe pushed one value at stack offset `at` and returned 1: the top moved by 8, the tag is `tag` and, for the
    /// boolean, the value is 1. `l_in` is the input index of the lua_State block; outputs are eax, L, stk.
    fn pushed_at(c: &mercs2_formats::fn_vectors::Case, l_in: usize, at: usize, tag: u32) {
        assert_eq!(word_at(&c.outputs[0], 0), 1, "the exe returns 1, case {}", c.index);
        assert_eq!(word_at(&c.outputs[1], 8), word_at(&c.inputs[l_in], 8) + 8, "one value pushed, case {}", c.index);
        assert_eq!(word_at(&c.outputs[2], at + 4), tag, "the pushed tag, case {}", c.index);
        if tag == 1 {
            assert_eq!(word_at(&c.outputs[2], at), 1, "boolean true, case {}", c.index);
        }
    }

    /// `0x005C66C0` `Net.IsMultiplayer`.
    #[test]
    fn fn_005c66c0_is_multiplayer() {
        let v = load(include_str!("../../tests/fn_vectors/005c66c0.vec"), "0x005c66c0");
        for c in all_returned(&v) {
            // inputs: gate (74, 75), L, ci, stk.
            pushed_bool(c, 1, is_multiplayer(c.inputs[0][0], c.inputs[0][1]));
        }
    }

    /// Runs a session getter's binding on a host that answers the vectors' byte and compares the boolean.
    fn getter(text: &str, function: &str, call: &str, host: fn(bool) -> crate::ScriptHost) {
        let v = load(text, function);
        for c in all_returned(&v) {
            // inputs: the byte, L, ci, stk.
            let sh = host(c.inputs[0][0] != 0);
            let answer: bool = sh.eval(&format!("return {call}")).expect("eval");
            pushed_bool(c, 1, answer);
        }
    }

    /// `0x005C6750` `Net.IsActive`: `[0xDFBD75]` is the host's `net_is_active`.
    #[test]
    fn fn_005c6750_is_active() {
        getter(include_str!("../../tests/fn_vectors/005c6750.vec"), "0x005c6750", "Net.IsActive()", |b| host_with(false, false, b, ""));
    }

    /// `0x005C67D0` `Net.IsClient`: `[0xDFBD77]` is the host's `net_is_client`.
    #[test]
    fn fn_005c67d0_is_client() {
        getter(include_str!("../../tests/fn_vectors/005c67d0.vec"), "0x005c67d0", "Net.IsClient()", |b| host_with(b, false, false, ""));
    }

    /// `0x005C6810` `Net.IsServer`: `[0xDFBD78]` is the host's `net_is_server`.
    #[test]
    fn fn_005c6810_is_server() {
        getter(include_str!("../../tests/fn_vectors/005c6810.vec"), "0x005c6810", "Net.IsServer()", |b| host_with(false, b, false, ""));
    }

    /// `0x005C68E0` `Net.GetHostName`: pushes the host name's characters.
    #[test]
    fn fn_005c68e0_get_host_name() {
        let v = load(include_str!("../../tests/fn_vectors/005c68e0.vec"), "0x005c68e0");
        for c in all_returned(&v) {
            // inputs: host, L, ci, stk. outputs: eax, L, calls.
            assert_eq!(word_at(&c.outputs[0], 0), 1, "the exe returns 1, case {}", c.index);
            let pushed = calls(&v, c, 2);
            assert_eq!(pushed.len(), 1, "one string pushed, case {}", c.index);
            let want = until_nul(pushed[0].bytes[0].as_ref().expect("the characters")).to_vec();
            let name = std::str::from_utf8(until_nul(&c.inputs[0])).expect("an ASCII name");
            let sh = host_with(false, true, false, name);
            let got: String = sh.eval("return Net.GetHostName()").expect("eval");
            assert_eq!(got.into_bytes(), want, "the pushed name, case {}", c.index);
        }
    }

    /// `0x005C6910` `Net.EnterFriendsLobby`.
    #[test]
    fn fn_005c6910_enter_friends_lobby() {
        let v = load(include_str!("../../tests/fn_vectors/005c6910.vec"), "0x005c6910");
        binding_pushes_true(&bare_host(), "Net.EnterFriendsLobby()");
        for c in all_returned(&v) {
            // inputs: mode, L, ci, stk. outputs: eax, L, stk, calls.
            pushed_true(c, 1, 1, 2);
            same_calls(&enter_friends_lobby(word_at(&c.inputs[0], 0)), &calls(&v, c, 3), &[], c.index);
        }
    }

    /// `0x005C6D30` `Net.Stop`.
    #[test]
    fn fn_005c6d30_stop() {
        let v = load(include_str!("../../tests/fn_vectors/005c6d30.vec"), "0x005c6d30");
        binding_pushes_true(&bare_host(), "Net.Stop()");
        for c in all_returned(&v) {
            pushed_true(c, 0, 1, 2);
            same_calls(&stop_session(), &calls(&v, c, 3), &[], c.index);
        }
    }

    /// `0x005C6D90` `Net.QuitGame`.
    #[test]
    fn fn_005c6d90_quit_game() {
        let v = load(include_str!("../../tests/fn_vectors/005c6d90.vec"), "0x005c6d90");
        binding_pushes_true(&bare_host(), "Net.QuitGame()");
        for c in all_returned(&v) {
            pushed_true(c, 0, 1, 2);
            same_calls(&quit_game(), &calls(&v, c, 3), &[], c.index);
        }
    }

    /// `0x005C84C0` `Net.SendEvent_CloseFanfare`.
    #[test]
    fn fn_005c84c0_close_fanfare() {
        let v = load(include_str!("../../tests/fn_vectors/005c84c0.vec"), "0x005c84c0");
        binding_pushes_true(&bare_host(), "Net.SendEvent_CloseFanfare()");
        for c in all_returned(&v) {
            // inputs: gate (74 at 0, 78 at 4), L, ci, stk. outputs: eax, L, stk, calls.
            pushed_true(c, 1, 1, 2);
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: c.inputs[0][4] };
            same_calls(&close_fanfare(g), &calls(&v, c, 3), &[], c.index);
        }
    }

    /// `0x005C6630`: the message record, with the anchors matched as `_stricmp` matches them.
    #[test]
    fn fn_005c6630_show_message_record() {
        let v = load(include_str!("../../tests/fn_vectors/005c6630.vec"), "0x005c6630");
        for c in all_returned(&v) {
            // inputs: rec, eax, ecx, a1, h, v, a4, a5, a6, hs, vs. outputs: rec (0x14 bytes, the last 3 untouched).
            let w = |i: usize| word_at(&c.inputs[i], 0);
            let low = |i: usize| c.inputs[i][0];
            let got = show_message_record([w(1), w(2), w(3)], until_nul(&c.inputs[9]), until_nul(&c.inputs[10]), [low(6), low(7), low(8)]);
            assert_eq!(got[..], c.outputs[0][..0x11], "the record, case {}", c.index);
            assert_eq!(c.outputs[0][0x11..], [0xCD; 3], "nothing past the record, case {}", c.index);
        }
    }

    /// `0x005C6AA0` `Net.ConnectToServer`: the two string reads and the posted record.
    #[test]
    fn fn_005c6aa0_connect_to_server() {
        let v = load(include_str!("../../tests/fn_vectors/005c6aa0.vec"), "0x005c6aa0");
        let sh = bare_host();
        let none: f64 = sh.eval("return select('#', Net.ConnectToServer('a', '1.2.3.4'))").expect("eval");
        assert_eq!(none, 0.0, "the binding answers no value");
        for c in all_returned(&v) {
            // inputs: mode, dport, dflt, L, ci, stk, name, addr, locale. outputs: eax, L, stk, calls.
            pushed_true(c, 3, 1, 2);
            let objs = [Some(&c.inputs[6][..]), Some(&c.inputs[7][..])];
            let dflt = until_nul(&c.inputs[2]);
            let (name, address) = read_connect_to_server(sh.lua(), &lua_values(&sh, &c.inputs[5], &objs), dflt).expect("read");
            let got = connect_to_server_record(word_at(&c.inputs[0], 0), &name, &address, word_at(&c.inputs[1], 0));
            let exe = calls(&v, c, 3);
            assert_eq!(exe.len(), 1, "one post, case {}", c.index);
            assert_eq!(exe[0].at, POST_NET_EVENT, "the callee, case {}", c.index);
            let record = exe[0].bytes[0].as_ref().expect("the record");
            // +0x45..+0x47 are not written by the exe.
            assert_eq!(got[..0x45], record[..0x45], "the record's head, case {}", c.index);
            assert_eq!(got[0x48..], record[0x48..], "the record's numbers, case {}", c.index);
        }
    }

    /// `0x005C6DF0` `Net.SendEvent_ShowMessage` against its three vectors files: two players, one player and no
    /// argument.
    #[test]
    fn fn_005c6df0_show_message() {
        use mercs2_luac::rt::{LightUserData, MultiValue, Value};
        let sh = bare_host();
        sh.lua().globals().set("G", Value::LightUserData(LightUserData(7 as *mut std::ffi::c_void))).expect("set a guid");
        binding_pushes_true(&sh, "Net.SendEvent_ShowMessage(G, 'Icon', 1, 2, 'left', 'top', 3, 4, 5)");
        let nil: bool = sh.eval("return Net.SendEvent_ShowMessage() == nil").expect("eval");
        assert!(nil, "a message with no argument answers nil");
        let files = [
            (include_str!("../../tests/fn_vectors/005c6df0.vec"), 2, true),
            (include_str!("../../tests/fn_vectors/005c6df0_sp.vec"), 1, true),
            (include_str!("../../tests/fn_vectors/005c6df0_noargs.vec"), 2, false),
        ];
        for (text, players, has_args) in files {
            let v = load(text, "0x005c6df0");
            for c in all_returned(&v) {
                // inputs: gate, slot, mgr, m0, deep, m2, obj, L, ci, stk, s, u, w. outputs: eax, L, stk, calls.
                let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: 0 };
                let objs = [None, Some(&c.inputs[10][..]), None, None, Some(&c.inputs[11][..]), Some(&c.inputs[12][..]), None, None, None];
                let args = if has_args { lua_values(&sh, &c.inputs[9], &objs) } else { MultiValue::new() };
                let parsed = read_show_message(sh.lua(), &args).expect("read");
                let target = (word_at(&c.inputs[1], 0) != 0).then(|| MessageTarget {
                    owner: word_at(&c.inputs[6], 0x2C),
                    live: takes_message(i32::from_le_bytes(c.inputs[6][0x30..0x34].try_into().expect("4 bytes")), c.inputs[6][0x58]),
                });
                let context = (word_at(&c.inputs[3], 0x24) != 0).then(|| word_at(&c.inputs[5], 0x6C));
                match show_message(g, parsed.as_ref(), target, players, context) {
                    Some(port) => {
                        pushed_at(c, 7, 0x48, 1);
                        same_calls(&port, &calls(&v, c, 3), &[], c.index);
                    }
                    None => {
                        pushed_at(c, 7, 0x48, 0);
                        assert!(calls(&v, c, 3).is_empty(), "no call after a failed read, case {}", c.index);
                    }
                }
            }
        }
    }

    /// `0x005C8180` `Net.SendEvent_Fanfare`, with argument 6 nil, a boolean or unreadable.
    #[test]
    fn fn_005c8180_fanfare_without_a_table() {
        let v = load(include_str!("../../tests/fn_vectors/005c8180.vec"), "0x005c8180");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.SendEvent_Fanfare('t', '', '', '', '', {}, 2, 0)");
        let nil: bool = sh.eval("return Net.SendEvent_Fanfare('victory', 3) == nil").expect("eval");
        assert!(nil, "a fanfare with two arguments answers nil");
        // The rows of a table: the consecutive `t[1..]` that are tables.
        for (lua, want) in [
            ("{}", 0),
            ("{ key = 1 }", 0),
            ("{ key = {} }", 0),
            ("{ 1, {} }", 0),
            ("{ { sType = 'a' } }", 1),
            ("{ {}, {}, 'x', {} }", 2),
        ] {
            let table: mercs2_luac::rt::Table = sh.eval(&format!("return {lua}")).expect("eval");
            let mut args = vec![mercs2_luac::rt::Value::Nil; 8];
            for slot in args.iter_mut().take(5) {
                *slot = mercs2_luac::rt::Value::String(sh.lua().create_string("s").expect("string"));
            }
            args[5] = mercs2_luac::rt::Value::Table(table);
            args[6] = mercs2_luac::rt::Value::Number(1.0);
            args[7] = mercs2_luac::rt::Value::Number(2.0);
            let parsed = read_fanfare(sh.lua(), &mercs2_luac::rt::MultiValue::from_vec(args)).expect("read").expect("five strings");
            assert_eq!(parsed.lines, Some(FanfareLines::Rows(want)), "{lua}");
            assert_eq!(parsed.numbers, Some([1, 2]), "the integers follow the table: {lua}");
        }
        for c in all_returned(&v) {
            // inputs: gate (74 at 0, 78 at 4), L, ci, stk, a, b, c, d, e. outputs: eax, L, stk, calls.
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: c.inputs[0][4] };
            let s = |i: usize| Some(&c.inputs[i][..]);
            let objs = [s(4), s(5), s(6), s(7), s(8), None, None, None];
            let parsed = read_fanfare(sh.lua(), &lua_values(&sh, &c.inputs[3], &objs)).expect("read");
            let (port, pushed) = fanfare(g, parsed.as_ref(), &[]);
            if pushed {
                pushed_true(c, 1, 1, 2);
            } else {
                pushed_nil(c, 1);
            }
            same_calls(&port, &calls(&v, c, 3), &[], c.index);
        }
    }

    /// `0x005C8180` with a table for argument 6: three rows with `0x6FBEB0` refusing the third (`005c8180_rows`), and no
    /// row (`005c8180_norows`). The reads of the row's fields are compared by their names; their values are not.
    #[test]
    fn fn_005c8180_fanfare_rows() {
        let sh = bare_host();
        for (text, rows, added) in [
            (include_str!("../../tests/fn_vectors/005c8180_rows.vec"), 3, &[true, true, false, true][..]),
            (include_str!("../../tests/fn_vectors/005c8180_norows.vec"), 0, &[][..]),
        ] {
            let v = load(text, "0x005c8180");
            for c in all_returned(&v) {
                // inputs: gate, L, ci, stk, a, b, c, d, e. outputs: eax, L, stk, calls.
                let s = |i: usize| c.inputs[i].clone();
                let lua_string = |i: usize| {
                    let chars = s(i);
                    let chars = &chars[0x10..];
                    let text = &chars[..chars.iter().position(|b| *b == 0).expect("the string ends")];
                    mercs2_luac::rt::Value::String(sh.lua().create_string(text).expect("string"))
                };
                let table: mercs2_luac::rt::Table = sh.eval(&format!("local t = {{}} for i = 1, {rows} do t[i] = {{}} end return t")).expect("eval");
                let mut args: Vec<_> = (4..9).map(lua_string).collect();
                args.push(mercs2_luac::rt::Value::Table(table));
                args.push(mercs2_luac::rt::Value::Number(f32::from_bits(word_at(&c.inputs[3], 48))));
                args.push(mercs2_luac::rt::Value::Number(f32::from_bits(word_at(&c.inputs[3], 56))));
                let parsed = read_fanfare(sh.lua(), &mercs2_luac::rt::MultiValue::from_vec(args)).expect("read");
                let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: c.inputs[0][4] };
                let (port, pushed) = fanfare(g, parsed.as_ref(), added);
                assert!(pushed, "case {}", c.index);
                pushed_true(c, 1, 1, 2);
                // `0x59F230` (the next row) and the field reads `0x59E3B0` / `0x59E300` are recorded apart.
                let (reads, mut exe): (Vec<_>, Vec<_>) = calls(&v, c, 3).into_iter().partition(|e| matches!(e.at, 0x0059_F230 | 0x0059_E3B0 | 0x0059_E300 | 0x005A_01F0));
                // Of `0x6FBEB0`'s arguments only the record is compared: the three field values are not written by a stub.
                for e in exe.iter_mut().filter(|e| e.at == 0x006F_BEB0) {
                    e.words.truncate(1);
                    e.bytes.truncate(1);
                }
                same_calls(&port, &exe, &[], c.index);
                let got: Vec<(u32, u32)> = reads.iter().filter(|e| e.at != 0x005A_01F0).map(|e| (e.at, e.words[0])).collect();
                let mut want = Vec::new();
                for row in 1..=rows as u32 {
                    want.push((0x0059_F230, row));
                    want.extend([(0x0059_E3B0, 0x00BB_8180), (0x0059_E300, 0x00BB_8190), (0x0059_E3B0, 0x00BB_8198), (0x0059_E300, 0x00BB_81A0)]);
                }
                want.push((0x0059_F230, rows as u32 + 1));
                assert_eq!(got, want, "the row reads, case {}", c.index);
            }
        }
    }

    /// The binding answers true for good arguments and nil for none.
    fn answers_true_then_nil(sh: &crate::ScriptHost, good: &str, bad: &str) {
        sh.lua()
            .globals()
            .set("G", mercs2_luac::rt::Value::LightUserData(mercs2_luac::rt::LightUserData(7 as *mut std::ffi::c_void)))
            .expect("set a guid");
        binding_pushes_true(sh, good);
        let nil: bool = sh.eval(&format!("return {bad} == nil")).expect("eval");
        assert!(nil, "{bad} answers nil");
    }

    /// The exe's push and calls against the port's answer for one case of a cfunc that pushes true, or nil after a
    /// failed read. `l_in` is the lua_State block's input index and `at` the stack offset the value lands at.
    fn check_read_and_call(v: &mercs2_formats::fn_vectors::Vectors, c: &mercs2_formats::fn_vectors::Case, l_in: usize, at: usize, port: Option<Vec<EngineCall>>, loads: &[(u32, u32)]) {
        match port {
            Some(port) => {
                pushed_at(c, l_in, at, 1);
                same_calls(&port, &calls(v, c, 3), loads, c.index);
            }
            None => {
                pushed_at(c, l_in, at, 0);
                assert!(calls(v, c, 3).is_empty(), "no call after a failed read, case {}", c.index);
            }
        }
    }

    /// A port item for a dangerous-building cfunc with `N` booleans after its guid.
    type BuildingItem<const N: usize> = fn(NetGates, Option<(u32, [bool; N])>) -> Option<Vec<EngineCall>>;

    /// A dangerous-building cfunc's vectors against the port's item: inputs gate, obj, L, ci, stk.
    fn building<const N: usize>(text: &str, function: &str, item: BuildingItem<N>) {
        let v = load(text, function);
        let sh = bare_host();
        for c in all_returned(&v) {
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: c.inputs[0][4] };
            let values = lua_values(&sh, &c.inputs[4], &[None, None, None]);
            let parsed = read_building_args::<N>(sh.lua(), &values);
            check_read_and_call(&v, c, 2, 0x40, item(g, parsed), &[(BUILDING_LIST, word_at(&c.inputs[1], 0))]);
        }
    }

    /// `0x005C9290` `Net.SendEvent_AddDangerousBuilding`.
    #[test]
    fn fn_005c9290_add_dangerous_building() {
        answers_true_then_nil(&bare_host(), "Net.SendEvent_AddDangerousBuilding(G, true, nil)", "Net.SendEvent_AddDangerousBuilding(G)");
        building(include_str!("../../tests/fn_vectors/005c9290.vec"), "0x005c9290", add_dangerous_building);
    }

    /// `0x005C93B0` `Net.SendEvent_RemoveDangerousBuilding`.
    #[test]
    fn fn_005c93b0_remove_dangerous_building() {
        answers_true_then_nil(&bare_host(), "Net.SendEvent_RemoveDangerousBuilding(G, false)", "Net.SendEvent_RemoveDangerousBuilding()");
        building(include_str!("../../tests/fn_vectors/005c93b0.vec"), "0x005c93b0", remove_dangerous_building);
    }

    /// `0x005C94C0` `Net.SendEvent_SetOccupiedDangerousBuilding`.
    #[test]
    fn fn_005c94c0_set_occupied_dangerous_building() {
        answers_true_then_nil(&bare_host(), "Net.SendEvent_SetOccupiedDangerousBuilding(G)", "Net.SendEvent_SetOccupiedDangerousBuilding(1)");
        building(include_str!("../../tests/fn_vectors/005c94c0.vec"), "0x005c94c0", set_occupied_dangerous_building);
    }

    /// `0x005C9560` `Net.SendEvent_AddRandomDangerousBuilding`.
    #[test]
    fn fn_005c9560_add_random_dangerous_building() {
        answers_true_then_nil(&bare_host(), "Net.SendEvent_AddRandomDangerousBuilding(G)", "Net.SendEvent_AddRandomDangerousBuilding()");
        building(include_str!("../../tests/fn_vectors/005c9560.vec"), "0x005c9560", add_random_dangerous_building);
    }

    /// `0x005C7C70` `Net.SendEvent_TeleportPlayer`, with its no-argument vectors.
    #[test]
    fn fn_005c7c70_teleport_player() {
        answers_true_then_nil(&bare_host(), "Net.SendEvent_TeleportPlayer(G, 1, 2, 3, 4)", "Net.SendEvent_TeleportPlayer(G, 1, 2, 3)");
        for (text, has_args) in [(include_str!("../../tests/fn_vectors/005c7c70.vec"), true), (include_str!("../../tests/fn_vectors/005c7c70_noargs.vec"), false)] {
            let v = load(text, "0x005c7c70");
            let sh = bare_host();
            for c in all_returned(&v) {
                // inputs: gate, slot, eng, obj, L, ci, stk.
                let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: 0 };
                let values = if has_args { lua_values(&sh, &c.inputs[6], &[None; 5]) } else { mercs2_luac::rt::MultiValue::new() };
                let engine = word_at(&c.inputs[2], 0);
                let port = teleport_player(g, read_teleport_args(sh.lua(), &values), word_at(&c.inputs[3], 0x2C), engine != 0);
                check_read_and_call(&v, c, 4, 0x48, port, &[(0x0117_618C, engine)]);
            }
        }
    }

    /// `0x005C8040` `Net.SetLastHeroTeleportLocation`.
    #[test]
    fn fn_005c8040_set_last_hero_teleport() {
        answers_true_then_nil(&bare_host(), "Net.SetLastHeroTeleportLocation(1, 2, 3, 4)", "Net.SetLastHeroTeleportLocation(1, 2, 3)");
        let v = load(include_str!("../../tests/fn_vectors/005c8040.vec"), "0x005c8040");
        let sh = bare_host();
        for c in all_returned(&v) {
            // inputs: gate, L, ci, stk.
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: 0 };
            let values = lua_values(&sh, &c.inputs[3], &[None; 4]);
            check_read_and_call(&v, c, 1, 0x40, set_last_hero_teleport(g, read_last_teleport_args(sh.lua(), &values)), &[]);
        }
    }

    /// `0x005C6C40` `Net.StartServer`.
    #[test]
    fn fn_005c6c40_start_server() {
        let v = load(include_str!("../../tests/fn_vectors/005c6c40.vec"), "0x005c6c40");
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.StartServer('n', 'l', 's')");
        for c in all_returned(&v) {
            // inputs: dmax, d1, d2, d3, L, ci, stk, s, u, w, locale. outputs: eax, L, stk, calls.
            pushed_true(c, 4, 1, 2);
            let objs = [Some(&c.inputs[7][..]), Some(&c.inputs[8][..]), Some(&c.inputs[9][..]), None];
            let parsed = read_start_server(sh.lua(), &lua_values(&sh, &c.inputs[6], &objs)).expect("read");
            let loads = [(0x017C_0DD0, word_at(&c.inputs[0], 0)), (0x006B_3560, 0x0BAD_F00D)];
            same_calls(&start_server(&parsed), &calls(&v, c, 3), &loads, c.index);
        }
    }
}

/// The lane script_net3's `Net` bindings against the exe's own bytes (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`).
#[cfg(test)]
mod fn_vectors_script_net3 {
    use super::fn_vectors_i2_script_01::{all_returned, bare_host, binding_pushes_true, calls, load, same_calls, word_at};
    use super::fn_vectors_script_c025::lua_values;
    use super::*;
    use mercs2_formats::fn_vectors::{Case, Vectors};

    /// The guid argument the binding tests pass: one whose top nibble is not 4.
    fn set_guids(sh: &crate::ScriptHost) {
        use mercs2_luac::rt::{LightUserData, Value};
        for (name, word) in [("G", 7usize), ("G4", 0x4000_0001)] {
            sh.lua().globals().set(name, Value::LightUserData(LightUserData(word as *mut std::ffi::c_void))).expect("set a guid");
        }
    }

    /// How many values `call` returns.
    fn count(sh: &crate::ScriptHost, call: &str) -> f64 {
        sh.eval(&format!("return select('#', {call})")).expect("eval")
    }

    /// What the exe pushed: it returns 1, the top moved by 8 and the slot at stack offset `at` holds `want`. `l_in` is
    /// the input index of the lua_State block; outputs are eax, L, stk.
    fn pushed(c: &Case, l_in: usize, at: usize, want: Pushed) {
        assert_eq!(word_at(&c.outputs[0], 0), 1, "the exe returns 1, case {}", c.index);
        assert_eq!(word_at(&c.outputs[1], 8), word_at(&c.inputs[l_in], 8) + 8, "one value pushed, case {}", c.index);
        let (value, tag) = (word_at(&c.outputs[2], at), word_at(&c.outputs[2], at + 4));
        match want {
            Pushed::Bool(b) => assert_eq!((value, tag), (u32::from(b), 1), "the boolean, case {}", c.index),
            Pushed::Nil => assert_eq!(tag, 0, "nil, case {}", c.index),
            Pushed::Nothing => panic!("the vectors give the port every answer, case {}", c.index),
        }
    }

    /// The arguments of a case whose stack block is input `stk`: `count` values, with the string objects `objs` as
    /// `(argument index from 0, input index)`.
    fn arguments(sh: &crate::ScriptHost, c: &Case, stk: usize, count: usize, objs: &[(usize, usize)]) -> mercs2_luac::rt::MultiValue {
        let mut list: Vec<Option<&[u8]>> = vec![None; count];
        for &(arg, input) in objs {
            list[arg] = Some(&c.inputs[input][..]);
        }
        lua_values(sh, &c.inputs[stk], &list)
    }

    /// The gate bytes of a case whose input 0 is the block at `0xDFBD74`.
    fn gates_of(c: &Case) -> NetGates {
        NetGates { b74: c.inputs[0][0], b77: 0, b78: c.inputs[0][4] }
    }

    /// An adding cfunc's vectors against the port: inputs gate, ring, L, ci, stk and then the strings; `found` is what
    /// the file's `0x6B2E80` stub answers.
    fn adding(text: &str, function: &str, found: bool, port: impl Fn(&crate::ScriptHost, &Case, NetGates, Option<bool>, bool) -> Outcome) {
        let v = load(text, function);
        let sh = bare_host();
        for c in all_returned(&v) {
            let ring = word_at(&c.inputs[1], 0);
            let got = port(&sh, c, gates_of(c), Some(found), ring != 0);
            pushed(c, 2, 0x80, got.pushed);
            same_calls(&got.calls, &calls(&v, c, 3), &[(OBJECTIVE_RING, ring)], c.index);
        }
    }

    /// `0x005C7150` `Net.SendEvent_AddRadarObjective`.
    #[test]
    fn fn_005c7150_add_radar_objective() {
        let sh = bare_host();
        set_guids(&sh);
        binding_pushes_true(&sh, "Net.SendEvent_AddRadarObjective('n', 1, 2, 3)");
        assert_eq!(count(&sh, "Net.SendEvent_AddRadarObjective('n', 1, 2, 3, 4, 5, 6, 7, 8, 9, G4)"), 0.0, "0x6B2E80 is not in the port");
        for (text, found) in [(include_str!("../../tests/fn_vectors/005c7150.vec"), true), (include_str!("../../tests/fn_vectors/005c7150_ref.vec"), false)] {
            adding(text, "0x005c7150", found, |sh, c, g, found, ring| {
                // The string object is input 5 of the full file; the refusal file's strings are all nil.
                let objs: &[(usize, usize)] = if c.inputs.len() > 5 { &[(0, 5)] } else { &[] };
                let parsed = read_radar_objective(sh.lua(), &arguments(sh, c, 4, 16, objs)).expect("read");
                add_radar_objective(g, &parsed, found, ring)
            });
        }
    }

    /// `0x005C7150` with arguments 12..15 absent: the boolean readers fail and the defaults are passed.
    #[test]
    fn fn_005c7150_add_radar_objective_with_eleven_arguments() {
        let v = load(include_str!("../../tests/fn_vectors/005c7150_short.vec"), "0x005c7150");
        let sh = bare_host();
        for c in all_returned(&v) {
            // inputs: gate, ring, L, ci, stk, s.
            let parsed = read_radar_objective(sh.lua(), &arguments(&sh, c, 4, 11, &[(0, 5)])).expect("read");
            let got = add_radar_objective(gates_of(c), &parsed, Some(true), true);
            pushed(c, 2, 0x58, got.pushed);
            same_calls(&got.calls, &calls(&v, c, 3), &[(OBJECTIVE_RING, word_at(&c.inputs[1], 0))], c.index);
        }
    }

    /// An empty string where an integer is read, as `mrxtaskobjectivedeliver.lua:439` and `:451` pass: `0x5C7150` leaves
    /// it for the guid reader, `0x5C74B0` moves past it.
    #[test]
    fn fn_005c7150_and_005c74b0_empty_string_for_an_integer() {
        let sh = bare_host();
        let v = load(include_str!("../../tests/fn_vectors/005c7150_str.vec"), "0x005c7150");
        for c in all_returned(&v) {
            // inputs: gate, ring, L, ci, stk, n, s, locale.
            let parsed = read_radar_objective(sh.lua(), &arguments(&sh, c, 4, 16, &[(0, 5), (9, 6)])).expect("read");
            let got = add_radar_objective(gates_of(c), &parsed, None, true);
            pushed(c, 2, 0x80, got.pushed);
            same_calls(&got.calls, &calls(&v, c, 3), &[(OBJECTIVE_RING, word_at(&c.inputs[1], 0))], c.index);
        }
        let v = load(include_str!("../../tests/fn_vectors/005c74b0_str.vec"), "0x005c74b0");
        for c in all_returned(&v) {
            // inputs: gate, ring, L, ci, stk, s, locale.
            let got = add_marker_objective(gates_of(c), &read_marker_objective(sh.lua(), &arguments(&sh, c, 4, 16, &[(6, 5)])), None, true);
            pushed(c, 2, 0x80, got.pushed);
            same_calls(&got.calls, &calls(&v, c, 3), &[(OBJECTIVE_RING, word_at(&c.inputs[1], 0))], c.index);
        }
    }

    /// `0x005C74B0` `Net.SendEvent_AddMarkerObjective`.
    #[test]
    fn fn_005c74b0_add_marker_objective() {
        let sh = bare_host();
        set_guids(&sh);
        binding_pushes_true(&sh, "Net.SendEvent_AddMarkerObjective(G, G, 1, 2, 3)");
        assert_eq!(count(&sh, "Net.SendEvent_AddMarkerObjective(G4, G)"), 0.0, "0x6B2E80 is not in the port");
        for (text, found) in [(include_str!("../../tests/fn_vectors/005c74b0.vec"), true), (include_str!("../../tests/fn_vectors/005c74b0_ref.vec"), false)] {
            adding(text, "0x005c74b0", found, |sh, c, g, found, ring| {
                add_marker_objective(g, &read_marker_objective(sh.lua(), &arguments(sh, c, 4, 16, &[])), found, ring)
            });
        }
    }

    /// `0x005C77E0` `Net.SendEvent_AddPdaObjective`.
    #[test]
    fn fn_005c77e0_add_pda_objective() {
        let sh = bare_host();
        set_guids(&sh);
        binding_pushes_true(&sh, "Net.SendEvent_AddPdaObjective('n', G, 't', 1, 2, 3, 4)");
        assert_eq!(count(&sh, "Net.SendEvent_AddPdaObjective('n', G4)"), 0.0, "0x6B2E80 is not in the port");
        for (text, found) in [(include_str!("../../tests/fn_vectors/005c77e0.vec"), true), (include_str!("../../tests/fn_vectors/005c77e0_ref.vec"), false)] {
            adding(text, "0x005c77e0", found, |sh, c, g, found, ring| {
                let objs: &[(usize, usize)] = if c.inputs.len() > 6 { &[(0, 5), (2, 6)] } else { &[] };
                let parsed = read_pda_objective(sh.lua(), &arguments(sh, c, 4, 16, objs)).expect("read");
                add_pda_objective(g, &parsed, found, ring)
            });
        }
    }

    /// A removing cfunc's vectors against the port: inputs gate, ringp, ring, L, ci, stk and then the string. `slot` is
    /// what the file's `0x6C8330` stub answers in its low 16 bits.
    fn removing(text: &str, function: &str, queue: u8, slot: u16, id: impl Fn(&crate::ScriptHost, &Case) -> u32) {
        let v: Vectors = load(text, function);
        let sh = bare_host();
        for c in all_returned(&v) {
            let ringp = word_at(&c.inputs[1], 0);
            let id = id(&sh, c);
            let got = remove_objective(gates_of(c), id, queue, ringp != 0);
            pushed(c, 3, 0x40, got.pushed);
            same_calls(&got.calls, &calls(&v, c, 3), &[(OBJECTIVE_RING, ringp)], c.index);
            let (before, after) = (&c.inputs[2], &c.outputs[4]);
            let mut written = vec![false; before.len()];
            if !got.calls.is_empty() {
                for (at, mask, bits) in removal_record(id, queue, slot) {
                    assert_eq!(word_at(after, at) & mask, bits & mask, "the ring word at 0x{at:X}, case {}", c.index);
                }
                // The 0x40-byte record and the flag byte are all the exe writes.
                let base = usize::from(slot) * 0x88;
                written[base + 0x1C..base + 0x5C].fill(true);
                assert_eq!(after[base + 0x9C], before[base + 0x9C] | 2, "the flag byte, case {}", c.index);
                written[base + 0x9C] = true;
            }
            for (at, touched) in written.iter().enumerate() {
                assert!(*touched || after[at] == before[at], "the ring byte 0x{at:X} is not written, case {}", c.index);
            }
        }
    }

    /// A removing cfunc's file with no ring: inputs gate, ringp, L, ci, stk, ...
    fn removing_without_a_ring(text: &str, function: &str, queue: u8) {
        let v = load(text, function);
        for c in all_returned(&v) {
            let got = remove_objective(gates_of(c), 0, queue, word_at(&c.inputs[1], 0) != 0);
            pushed(c, 2, 0x40, got.pushed);
            same_calls(&got.calls, &calls(&v, c, 3), &[], c.index);
        }
    }

    fn removed_name(sh: &crate::ScriptHost, c: &Case) -> u32 {
        read_removed_name(sh.lua(), &arguments(sh, c, 5, 8, &[(0, 6)])).expect("read")
    }

    /// `0x005C79F0` `Net.SendEvent_RemoveRadarObjective`.
    #[test]
    fn fn_005c79f0_remove_radar_objective() {
        binding_pushes_true(&bare_host(), "Net.SendEvent_RemoveRadarObjective('n')");
        removing(include_str!("../../tests/fn_vectors/005c79f0.vec"), "0x005c79f0", RADAR_QUEUE, 3, removed_name);
        removing_without_a_ring(include_str!("../../tests/fn_vectors/005c79f0_noring.vec"), "0x005c79f0", RADAR_QUEUE);
    }

    /// `0x005C7AC0` `Net.SendEvent_RemovePdaObjective`.
    #[test]
    fn fn_005c7ac0_remove_pda_objective() {
        binding_pushes_true(&bare_host(), "Net.SendEvent_RemovePdaObjective('n')");
        removing(include_str!("../../tests/fn_vectors/005c7ac0.vec"), "0x005c7ac0", PDA_QUEUE, 1, removed_name);
        removing_without_a_ring(include_str!("../../tests/fn_vectors/005c7ac0_noring.vec"), "0x005c7ac0", PDA_QUEUE);
    }

    /// `0x005C7BA0` `Net.SendEvent_RemoveMarkerObjective`.
    #[test]
    fn fn_005c7ba0_remove_marker_objective() {
        let sh = bare_host();
        set_guids(&sh);
        binding_pushes_true(&sh, "Net.SendEvent_RemoveMarkerObjective(G)");
        removing(include_str!("../../tests/fn_vectors/005c7ba0.vec"), "0x005c7ba0", MARKER_QUEUE, 2, |sh, c| {
            read_removed_guid(sh.lua(), &arguments(sh, c, 5, 8, &[]))
        });
        removing_without_a_ring(include_str!("../../tests/fn_vectors/005c7ba0_noring.vec"), "0x005c7ba0", MARKER_QUEUE);
    }

    /// `0x005C8530` `Net.SendEvent_ObjectiveMessage`.
    #[test]
    fn fn_005c8530_objective_message() {
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.SendEvent_ObjectiveMessage(1, 'a', 'b')");
        assert!(sh.eval::<bool>("return Net.SendEvent_ObjectiveMessage(1) == nil").expect("eval"), "one argument answers nil");
        let v = load(include_str!("../../tests/fn_vectors/005c8530.vec"), "0x005c8530");
        for c in all_returned(&v) {
            // inputs: gate, L, ci, stk, s, u.
            let parsed = read_objective_message(sh.lua(), &arguments(&sh, c, 3, 8, &[(1, 4), (2, 5)])).expect("read");
            let got = objective_message(gates_of(c), parsed.as_ref());
            pushed(c, 1, 0x40, got.pushed);
            same_calls(&got.calls, &calls(&v, c, 3), &[], c.index);
        }
    }

    /// `0x005C8680` `Net.SendEvent_Support`; the float passed in `xmm0` is the fourth capture.
    #[test]
    fn fn_005c8680_support_event() {
        let sh = bare_host();
        set_guids(&sh);
        binding_pushes_true(&sh, "Net.SendEvent_Support(G, 1, 2, 3, G, 4)");
        assert!(sh.eval::<bool>("return Net.SendEvent_Support(G, 1, 2) == nil").expect("eval"), "a missing float answers nil");
        let v = load(include_str!("../../tests/fn_vectors/005c8680.vec"), "0x005c8680");
        for c in all_returned(&v) {
            // inputs: gate, obj, L, ci, stk. outputs: eax, L, stk, calls, xmm0.
            let parsed = read_support(sh.lua(), &arguments(&sh, c, 4, 16, &[]));
            let mut got = support_event(gates_of(c), parsed.as_ref());
            pushed(c, 2, 0x80, got.pushed);
            if let Some(call) = got.calls.first_mut() {
                assert_eq!(call.args.remove(2), CallArg::Word(word_at(&c.outputs[4], 0)), "the float in xmm0, case {}", c.index);
            }
            same_calls(&got.calls, &calls(&v, c, 3), &[(0x0117_6180, word_at(&c.inputs[1], 0))], c.index);
        }
        let v = load(include_str!("../../tests/fn_vectors/005c8680_noargs.vec"), "0x005c8680");
        for c in all_returned(&v) {
            // inputs: gate, L, ci, stk.
            let got = support_event(gates_of(c), read_support(sh.lua(), &mercs2_luac::rt::MultiValue::new()).as_ref());
            pushed(c, 1, 0, got.pushed);
            same_calls(&got.calls, &calls(&v, c, 3), &[], c.index);
        }
    }

    /// `0x005C9600` `Net.SendEvent_TextFanfare`, the `0x464400` stub answering two marker handles.
    #[test]
    fn fn_005c9600_text_fanfare() {
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.SendEvent_TextFanfare('a', 'b', 1, 2, 3)");
        assert!(sh.eval::<bool>("return Net.SendEvent_TextFanfare('a', 'b', 1, 2) == nil").expect("eval"), "no third number answers nil");
        let v = load(include_str!("../../tests/fn_vectors/005c9600.vec"), "0x005c9600");
        for c in all_returned(&v) {
            // inputs: gate, L, ci, stk, s, u.
            let parsed = read_text_fanfare(sh.lua(), &arguments(&sh, c, 3, 8, &[(0, 4), (1, 5)])).expect("read");
            let got = text_fanfare(gates_of(c), parsed.as_ref(), Some([0x1111_1111, 0x2222_2222]));
            assert_eq!(word_at(&c.outputs[0], 0), 1, "the exe returns 1, case {}", c.index);
            pushed(c, 1, 0x40, got.pushed);
            // `0x59E0B0` frees two locals nothing was put in.
            let exe: Vec<_> = calls(&v, c, 3).into_iter().filter(|e| e.at != 0x0059_E0B0).collect();
            same_calls(&got.calls, &exe, &[], c.index);
        }
    }

    /// `0x005CB560` `Net.SendEvent_RecruitsUnlocked`: no gate, the field names in the order read, the record's kind bytes
    /// and the answer. A stub cannot write a field's value, so every bit is clear in the vectors; the port's mask is
    /// checked against the exe's bit order alone.
    #[test]
    fn fn_005cb560_recruits_unlocked() {
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.SendEvent_RecruitsUnlocked({})");
        for (lua, mask) in [("{}", 0), ("{ Fiona = true }", 1), ("{ Copter = true }", 2), ("{ Mechanic = true }", 4), ("{ Pilot = true, Fiona = 1 }", 8)] {
            let table: mercs2_luac::rt::Table = sh.eval(&format!("return {lua}")).expect("eval");
            let args = mercs2_luac::rt::MultiValue::from_vec(vec![mercs2_luac::rt::Value::Table(table)]);
            assert_eq!(read_recruits(sh.lua(), &args).expect("read"), mask, "{lua}");
        }
        for (text, is_table) in [(include_str!("../../tests/fn_vectors/005cb560.vec"), true), (include_str!("../../tests/fn_vectors/005cb560_notable.vec"), false)] {
            let v = load(text, "0x005cb560");
            for c in all_returned(&v) {
                // inputs: obj, L, ci, stk.
                let got = recruits_unlocked(0, word_at(&c.inputs[0], 0) != 0);
                pushed(c, 1, 0x40, got.pushed);
                let (posts, reads): (Vec<_>, Vec<_>) = calls(&v, c, 3).into_iter().partition(|e| e.at == 0x006C_E940);
                assert_eq!(got.calls.len(), posts.len(), "posted or not, case {}", c.index);
                for (p, e) in got.calls.iter().zip(&posts) {
                    let CallArg::Bytes(record) = &p.args[0] else { panic!("the record") };
                    let exe = e.bytes[0].as_ref().expect("the record");
                    // +5..+7 are not written by the exe.
                    assert_eq!((&record[..5], &record[8..]), (&exe[..5], &exe[8..]), "the record, case {}", c.index);
                }
                let names: Vec<u32> = reads.iter().filter(|e| e.at == 0x0059_E190).map(|e| e.words[0]).collect();
                let want: &[u32] = if is_table { &[0x00BB_81E4, 0x00BB_81EC, 0x00BB_81F4, 0x00BB_8200] } else { &[] };
                assert_eq!(names, want, "the fields read, case {}", c.index);
            }
        }
    }

    /// `0x005CA020` `Net.SetPursuitReportingState`.
    #[test]
    fn fn_005ca020_pursuit_reporting() {
        let sh = bare_host();
        set_guids(&sh);
        binding_pushes_true(&sh, "Net.SetPursuitReportingState(G, 1, 'a')");
        assert!(sh.eval::<bool>("return Net.SetPursuitReportingState(G, 1) == nil").expect("eval"), "no name answers nil");
        let v = load(include_str!("../../tests/fn_vectors/005ca020.vec"), "0x005ca020");
        for c in all_returned(&v) {
            // inputs: gate, obj, L, ci, stk, s.
            let parsed = read_pursuit_reporting(sh.lua(), &arguments(&sh, c, 4, 8, &[(2, 5)])).expect("read");
            let obj = word_at(&c.inputs[1], 0);
            let got = pursuit_reporting(gates_of(c), parsed, obj != 0);
            pushed(c, 2, 0x40, got.pushed);
            same_calls(&got.calls, &calls(&v, c, 3), &[(0x0117_6178, obj)], c.index);
        }
    }

    /// A method call through a member's vtable: the port names the method the dump's vtable holds, the exe's run calls
    /// the stub in that slot. Compared: whether it is called, and the bytes behind its argument.
    fn same_method(port: &[EngineCall], method: u32, v: &Vectors, c: &Case) {
        let exe = calls(v, c, 3);
        assert_eq!(port.len(), exe.len(), "called or not, case {}", c.index);
        for (p, e) in port.iter().zip(&exe) {
            assert_eq!(p.callee, method, "the method, case {}", c.index);
            assert_eq!(Some(&p.args[1]), e.bytes[1].as_ref().map(|b| CallArg::Bytes(b.clone())).as_ref(), "the bytes, case {}", c.index);
        }
    }

    /// `0x005CB370` `Net.SetBriefingCheapCinematic`.
    #[test]
    fn fn_005cb370_cheap_cinematic() {
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.SetBriefingCheapCinematic(1, 2)");
        let v = load(include_str!("../../tests/fn_vectors/005cb370.vec"), "0x005cb370");
        for c in all_returned(&v) {
            // inputs: gate, slot, obj, vt, L, ci, stk.
            let bytes = read_cheap_cinematic(sh.lua(), &arguments(&sh, c, 6, 8, &[]));
            let got = cheap_cinematic(gates_of(c), bytes, word_at(&c.inputs[1], 0) != 0);
            pushed(c, 4, 0x40, got.pushed);
            same_method(&got.calls, 0x004C_A1F0, &v, c);
        }
    }

    /// `0x005CB4D0` `Net.SetShootingGalleryBorder`.
    #[test]
    fn fn_005cb4d0_shooting_gallery_border() {
        let sh = bare_host();
        set_guids(&sh);
        binding_pushes_true(&sh, "Net.SetShootingGalleryBorder(G)");
        let v = load(include_str!("../../tests/fn_vectors/005cb4d0.vec"), "0x005cb4d0");
        for c in all_returned(&v) {
            // inputs: gate, slot, obj, vt, L, ci, stk.
            let value = ArgCursor::new(sh.lua(), &arguments(&sh, c, 6, 8, &[])).userdata().unwrap_or(0);
            let got = shooting_gallery_border(gates_of(c), value, word_at(&c.inputs[1], 0) != 0);
            pushed(c, 4, 0x40, got.pushed);
            same_method(&got.calls, 0x004C_A020, &v, c);
        }
    }

    /// `0x005CB9B0`: the whole record block the parser wrote and the calls to `0x624C70` and `0x464400`.
    #[test]
    fn fn_005cb9b0_parse_tray_text() {
        let v = load(include_str!("../../tests/fn_vectors/005cb9b0.vec"), "0x005cb9b0");
        // What the `0x624C70` stub answers, one per call; its out word is left 0.
        const KINDS: [u8; 6] = [0x50, 0x41, 0x42, 0x43, 0x50, 0x44];
        for c in all_returned(&v) {
            // inputs: s, arg, rec. outputs: rec, calls.
            let text = &c.inputs[0][..c.inputs[0].iter().position(|b| *b == 0).expect("the text ends")];
            let before = &c.inputs[2];
            assert_eq!(before.len(), 0x140, "the record buffer, case {}", c.index);
            let mut record = [0u8; TRAY_TEXT_SPACE];
            record.copy_from_slice(&before[..TRAY_TEXT_SPACE]);
            let exe = calls(&v, c, 1);
            let mut made: Vec<(u32, Vec<u8>)> = Vec::new();
            let mut tags = 0;
            let log = std::cell::RefCell::new(&mut made);
            parse_tray_text(
                text,
                &mut record,
                &mut |rest| {
                    log.borrow_mut().push((0x0062_4C70, rest.to_vec()));
                    tags += 1;
                    (KINDS[tags - 1], 0)
                },
                &mut |closed| {
                    log.borrow_mut().push((0x0046_4400, closed.to_vec()));
                    0x0BAD_F00D
                },
            );
            assert_eq!(record[..], c.outputs[0][..TRAY_TEXT_SPACE], "the record, case {}", c.index);
            assert_eq!(c.outputs[0][TRAY_TEXT_SPACE..], before[TRAY_TEXT_SPACE..], "nothing past it, case {}", c.index);
            assert_eq!(made.len(), exe.len(), "the number of calls, case {}", c.index);
            for ((callee, chars), e) in made.iter().zip(&exe) {
                assert_eq!(*callee, e.at, "the callee, case {}", c.index);
                let got = e.bytes[0].as_ref().expect("the stub captures the characters");
                // `0x624C70` takes 16-bit characters.
                let want: Vec<u8> = if e.at == 0x0062_4C70 {
                    chars.iter().flat_map(|b| [*b, 0]).chain([0, 0]).collect()
                } else {
                    chars.iter().copied().chain([0]).collect()
                };
                let n = want.len().min(got.len());
                assert_eq!(got[..n], want[..n], "the characters given to 0x{callee:08X}, case {}", c.index);
            }
        }
    }

    /// The player count `0x6CDAC0` reads from the table of a tray or revive case: the entries whose word at +0x30 is not
    /// -1, `p0` and `p1` being the blocks of those inputs.
    fn player_count(c: &Case, table: usize, p0: usize) -> i32 {
        if word_at(&c.inputs[table], 0) == 0 {
            return 0;
        }
        (p0..p0 + 2).filter(|i| word_at(&c.inputs[*i], 0x30) != u32::MAX).count() as i32
    }

    /// A tray cfunc's vectors against the port: inputs gate, slot, obj, pcount, pmask, pages, page, ents, p0, p1, L, ci,
    /// stk and then the strings. The calls to the parser's callees are the parser's test.
    fn tray(text: &str, function: &str, port: impl Fn(&crate::ScriptHost, &Case) -> Option<(u32, [u8; 0x3C])>) {
        let v = load(text, function);
        let sh = bare_host();
        for c in all_returned(&v) {
            let target = (word_at(&c.inputs[1], 0) != 0).then(|| MessageTarget {
                owner: word_at(&c.inputs[2], 0x2C),
                live: takes_message(i32::from_le_bytes(c.inputs[2][0x30..0x34].try_into().expect("4 bytes")), c.inputs[2][0x58]),
            });
            let parsed = port(&sh, c);
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: 0 };
            let got = tray_slot_message(g, parsed.map(|p| p.0), target, player_count(c, 3, 8), parsed.map(|p| p.1));
            pushed(c, 10, 0x40, got.pushed);
            let exe: Vec<_> = calls(&v, c, 3).into_iter().filter(|e| e.at == 0x0042_3DC0 || e.at == 0x006B_A020).collect();
            same_calls(&got.calls, &exe, &[], c.index);
        }
    }

    /// `0x005C8A90` `Net.SendEvent_SetObjectiveTraySlotText`.
    #[test]
    fn fn_005c8a90_set_tray_text() {
        let sh = bare_host();
        set_guids(&sh);
        binding_pushes_true(&sh, "Net.SendEvent_SetObjectiveTraySlotText(G, 1, 'a')");
        assert!(sh.eval::<bool>("return Net.SendEvent_SetObjectiveTraySlotText(G, 1) == nil").expect("eval"), "no text answers nil");
        tray(include_str!("../../tests/fn_vectors/005c8a90.vec"), "0x005c8a90", |sh, c| {
            let parsed = read_tray_text(sh.lua(), &arguments(sh, c, 12, 8, &[(2, 13)])).expect("read");
            parsed.map(|(guid, slot, text)| {
                // The `0x624C70` stub answers `P` and then `A`.
                let mut kinds = [0x50u8, 0x41].into_iter();
                let record = tray_text_record(slot, &text, &mut |_| (kinds.next().expect("two tags at most"), 0), &mut |_| 0x0BAD_F00D);
                (guid, record)
            })
        });
    }

    /// `0x005C8C20` `Net.SendEvent_SetObjectiveTraySlotImage`.
    #[test]
    fn fn_005c8c20_set_tray_image() {
        let sh = bare_host();
        set_guids(&sh);
        binding_pushes_true(&sh, "Net.SendEvent_SetObjectiveTraySlotImage(G, 1, 'a', 2, 3)");
        assert!(sh.eval::<bool>("return Net.SendEvent_SetObjectiveTraySlotImage(G, 1, 'a', 2) == nil").expect("eval"), "no height answers nil");
        tray(include_str!("../../tests/fn_vectors/005c8c20.vec"), "0x005c8c20", |sh, c| {
            let parsed = read_tray_image(sh.lua(), &arguments(sh, c, 12, 8, &[(2, 13)])).expect("read");
            parsed.map(|(guid, slot, name, size)| (guid, tray_image_record(slot, &name, size)))
        });
    }

    /// `0x005C8DF0` `Net.SendEvent_ClearObjectiveTraySlot`.
    #[test]
    fn fn_005c8df0_clear_tray_slot() {
        let sh = bare_host();
        set_guids(&sh);
        binding_pushes_true(&sh, "Net.SendEvent_ClearObjectiveTraySlot(G, 1)");
        assert!(sh.eval::<bool>("return Net.SendEvent_ClearObjectiveTraySlot(G) == nil").expect("eval"), "no slot answers nil");
        tray(include_str!("../../tests/fn_vectors/005c8df0.vec"), "0x005c8df0", |sh, c| {
            read_tray_clear(sh.lua(), &arguments(sh, c, 12, 8, &[])).map(|(guid, slot)| (guid, tray_clear_record(slot)))
        });
    }

    /// `0x005C8900` `Net.SendEvent_RevivePlayer`, with the player table standing for `0x6CDAF0` and `0x6CD960`.
    #[test]
    fn fn_005c8900_revive_player() {
        binding_pushes_true(&bare_host(), "Net.SendEvent_RevivePlayer(1)");
        assert!(bare_host().eval::<bool>("return Net.SendEvent_RevivePlayer() == nil").expect("eval"), "no number answers nil");
        let v = load(include_str!("../../tests/fn_vectors/005c8900.vec"), "0x005c8900");
        let sh = bare_host();
        for c in all_returned(&v) {
            // inputs: gate, pcount, pmask, pages, page, ents, p0, p1, rows, index, rmask, rpages, rpage, at, L, ci, stk.
            let number = read_int_arg(sh.lua(), &arguments(&sh, c, 16, 8, &[]));
            let entries = if word_at(&c.inputs[1], 0) == 0 { 0 } else { 2 };
            let players: Vec<&[u8]> = (6..6 + entries).map(|i| &c.inputs[i][..]).collect();
            let object_of = |n: u32| players.iter().find(|p| n <= 1 && word_at(p, 0x2C) == n).map(|p| word_at(p, 0x20));
            let first_local = || players.iter().find(|p| word_at(p, 0x30) != u32::MAX && p[0x58] == 0).map_or(u32::MAX, |p| word_at(p, 0x2C));
            let object = revived_object(number.map_or(0, |n| u32::from_le_bytes(n.to_le_bytes())), &object_of, &first_local);
            let at = [0, 4, 8].map(|o| f32::from_bits(word_at(&c.inputs[13], o)));
            let g = NetGates { b74: c.inputs[0][0], b77: 0, b78: 0 };
            let got = revive_player(g, number, Some((object, at)), player_count(c, 1, 6));
            pushed(c, 14, 0x40, got.pushed);
            let exe = calls(&v, c, 3);
            assert_eq!(got.calls.is_empty(), exe.is_empty(), "calls or none, case {}", c.index);
            if let Some(transform) = got.calls.first() {
                // `0x665AF0` asks the stubbed probe `0x6496B0` for the object.
                assert_eq!((exe[0].at, CallArg::Word(exe[0].words[1])), (0x0064_96B0, transform.args[0].clone()), "the object, case {}", c.index);
                same_calls(&got.calls[1..], &exe[1..], &[], c.index);
            }
        }
    }

    /// `0x005C8F50` `Net.SendEvent_ShowMovie`.
    #[test]
    fn fn_005c8f50_show_movie() {
        let sh = bare_host();
        binding_pushes_true(&sh, "Net.SendEvent_ShowMovie('m', 1, 2, true)");
        assert!(sh.eval::<bool>("return Net.SendEvent_ShowMovie('m', 1, 2) == nil").expect("eval"), "no flag answers nil");
        let v = load(include_str!("../../tests/fn_vectors/005c8f50.vec"), "0x005c8f50");
        for c in all_returned(&v) {
            // inputs: gate, obj, L, ci, stk, s.
            let parsed = read_show_movie(sh.lua(), &arguments(&sh, c, 4, 8, &[(0, 5)])).expect("read");
            let got = show_movie(gates_of(c), parsed.as_ref());
            pushed(c, 2, 0x40, got.pushed);
            same_calls(&got.calls, &calls(&v, c, 3), &[(0x0117_61A0, word_at(&c.inputs[1], 0))], c.index);
        }
    }
}
