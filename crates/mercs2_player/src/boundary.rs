//! The play-area boundary (`player_code_map.md` §7): the player's two region lists and the per-frame test
//! `0x6A4BB0` that the player update `0x6A0770` runs (`0x6A0A86`).
//!
//! **The lists.** Each is 16 records `{region key, LineRegion shape}`: the inclusion list at `+0x260` (count `+0x2E8`,
//! capacity `+0x2EC`, default record `+0x2E0`) and the exclusion list at `+0x2F0` (count `+0x378`, capacity `+0x37C`,
//! default record `+0x370`), filled by `0x6A4850`. A point is out when an exclusion region holds it, or when there are
//! inclusion regions and none holds it. The region test is `0x45EBB0` ([`LineShape::holds`]).
//!
//! **Server-authoritative.** `AddBoundary` (`0x005DC903`), `RemoveBoundary` (`0x005DCA33`) and `RemoveAllBoundary`
//! (`0x005DCB31`) push `false` on a client (`cmp byte [0xdfbd77], 0`). `DAT_00DFBD77` is `Net.IsClient`.
//!
//! **The out state.** `+0x65` (out), `+0x66` (the step, [`PlayerMode`]), `+0x68` (seconds out) on the player, and the
//! camera's `+0x4F5` (out) / `+0x4F7` (warning) behind `player+0x08` ([`crate::object::BoundaryState`]). The callback
//! `{fn, ctx}` at `+0x380/+0x384` hears the edges of those two camera bytes (`0x6A5420`).

use mercs2_formats::lineregion::LineShape;

use crate::callbacks::{CallbackArg, CallbackRegistry, CallbackSlot};
use crate::object::{PlayerMode, PlayerObject};

/// The net-session role, as published to `DAT_00DFBD74`–`0xDFBD78` by `FUN_006CECF0`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetAuthority {
    /// Not in a networked session: not a client, so boundary operations run.
    #[default]
    Standalone,
    /// Role enum `1` → `Net.IsClient`. Boundary mutations early-out with `false`.
    Client,
    /// Role enum `2` → `Net.IsServer`.
    Server,
    /// Role enum `4` → `Net.IsLobby`.
    Lobby,
}

impl NetAuthority {
    /// `DAT_00DFBD77` — whether boundary mutations must early-out.
    pub fn is_client(self) -> bool {
        self == NetAuthority::Client
    }

    /// `DAT_00DFBD78` — the add (`0x2D20007`) and the remove-all (`0x6A4AB0`) tell the clients first.
    pub fn is_server(self) -> bool {
        self == NetAuthority::Server
    }

    /// Whether this role may perform a boundary mutation, i.e. the `je` at `0x005DCA48` is taken.
    pub fn may_mutate_boundaries(self) -> bool {
        !self.is_client()
    }
}

/// The records of one list (`+0x2EC` / `+0x37C` hold 16 in every capture, `b_dr_players_vz.txt`).
pub const REGION_SLOTS: usize = 16;
/// `GetAllBoundaryGuid`'s buffer: `0x6A53E0` copies at most 0x40 keys.
pub const GUID_LIST_MAX: usize = 0x40;
/// The out timer's steps (`0x6A4F20`): `[0xB9B700]` 5, `[0xB9C174]` 10, `[0xB977CC]` 15, `[0xB9BA6C]` 16 seconds.
pub const OUT_STEPS: [f32; 4] = [5.0, 10.0, 15.0, 16.0];
/// The messages of steps 1..3 (`0xBCE1D8`, `0xBCE1E8`, `0xBCE1F8`), given to `TextBufferAddMessage` (`0x60A120`).
pub const OUT_MESSAGES: [&str; 3] = ["[0x79D6EC74]", "[0x53D4720B]", "[0xF1D1992E]"];
/// `0x6A4FC0`: the effect's opacity is the time out times `[0xBEA9C8]` (1/16) ...
pub const EFFECT_SCALE: f32 = 0.0625;
/// ... no less than `[0xB9854C]` ...
pub const EFFECT_MIN: f32 = 0.2;
/// ... and no more than `[0xB9B664]`.
pub const EFFECT_MAX: f32 = 1.0;

/// One record `{key, shape}`: the region's key and its `LineRegion` asset, placed when it was added (`0x45E970`).
#[derive(Clone, Debug, PartialEq)]
pub struct Region {
    pub key: u32,
    pub shape: LineShape,
}

/// The region test of a record (`0x441810` kind 2 or 4, then `0x45EBB0`) at `(x, z)`.
fn region_holds(r: &Region, x: f32, z: f32) -> bool {
    r.shape.kind_ok() && r.shape.holds(x, z)
}

/// One list: its records in slot order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RegionList {
    records: Vec<Region>,
}

impl RegionList {
    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn records(&self) -> &[Region] {
        &self.records
    }

    /// The key at `i`; past the count the default record's, 0 (`lea eax,[esi+0x2E0]` / `[esi+0x370]`).
    fn key_at(&self, i: usize) -> u32 {
        self.records.get(i).map_or(0, |r| r.key)
    }

    /// The removal of `0x6BC860` and `0x8243D770`: the last record moves into slot `i`.
    fn remove_at(&mut self, i: usize) {
        self.records.swap_remove(i);
    }
}

/// The player's two lists.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoundarySet {
    pub inclusion: RegionList,
    pub exclusion: RegionList,
}

impl BoundarySet {
    /// `0x6A4760` (slot `[0x245F968]`, body `0x6BC860`): true when `key` is already in the list `exclusion` names. A key
    /// found in the other list is taken out of it (the last record into its slot), and the walk goes on.
    pub fn holds_or_moves(&mut self, key: u32, exclusion: bool) -> bool {
        if let Some(i) = self.inclusion.records.iter().position(|r| r.key == key) {
            if !exclusion {
                return true;
            }
            self.inclusion.remove_at(i);
        }
        if let Some(i) = self.exclusion.records.iter().position(|r| r.key == key) {
            if exclusion {
                return true;
            }
            self.exclusion.remove_at(i);
        }
        false
    }

    /// `0x6A4850` (`ecx` = player, `edi` = key, `esi` = shape): the record at the list's end; false when it is full.
    pub fn push(&mut self, key: u32, shape: LineShape, exclusion: bool) -> bool {
        let list = if exclusion { &mut self.exclusion } else { &mut self.inclusion };
        if list.records.len() >= REGION_SLOTS {
            return false;
        }
        list.records.push(Region { key, shape });
        true
    }

    /// The list part of `AddBoundary`'s body `0x2D20000` (`0x2D200D9..0x2D2012C`): already held answers true, a full
    /// list false. The caller has looked the region up, chosen the list and placed the shape.
    pub fn add(&mut self, key: u32, shape: LineShape, exclusion: bool) -> bool {
        if self.holds_or_moves(key, exclusion) {
            return true;
        }
        self.push(key, shape, exclusion)
    }

    /// `RemoveBoundary`'s body `0x6A49A0` (slot `[0x245EBD0]`, a stub in every capture; read from the Xbox 360 twin
    /// `0x8243D770`): the inclusion list, then the exclusion list walked as far as the INCLUSION count, a slot past the
    /// exclusion count reading the default record (key 0). A found record is replaced by the last and true returned.
    pub fn remove(&mut self, key: u32) -> bool {
        let n = self.inclusion.len();
        if let Some(i) = (0..n).find(|&i| self.inclusion.key_at(i) == key) {
            self.inclusion.remove_at(i);
            return true;
        }
        if let Some(i) = (0..n).find(|&i| self.exclusion.key_at(i) == key) {
            if i < self.exclusion.len() {
                self.exclusion.remove_at(i);
            }
            return true;
        }
        false
    }

    /// `0x6A4AB0`: both counts to 0 (slot 0 of each list takes the default record, key 0 here: [`RegionList::key_at`]).
    /// Whether the clients are told first is [`clear_tells_clients`].
    pub fn clear(&mut self) {
        self.inclusion.records.clear();
        self.exclusion.records.clear();
    }

    /// `0x6A53E0`: the inclusion keys, at most [`GUID_LIST_MAX`].
    pub fn inclusion_keys(&self) -> Vec<u32> {
        self.inclusion.records.iter().take(GUID_LIST_MAX).map(|r| r.key).collect()
    }

    /// `0x6A55E0` (`Player.IsPositionOutBoundary`, the GPS start test; slot `[0x245A264]`, body `0x248DA20`): true when
    /// the player has inclusion regions and none holds `(x, z)`. The exclusion list is not read.
    pub fn is_position_out(&self, x: f32, z: f32) -> bool {
        !self.inclusion.is_empty() && !self.inclusion.records.iter().any(|r| region_holds(r, x, z))
    }

    /// `0x6A4B20`'s walk: an exclusion region holds `(x, z)`.
    pub fn excluded(&self, x: f32, z: f32) -> bool {
        self.exclusion.records.iter().any(|r| region_holds(r, x, z))
    }

    /// `0x6A4BB0`'s walk `0x6A4CB0..0x6A4CE3`: an inclusion region holds `(x, z)`.
    pub fn included(&self, x: f32, z: f32) -> bool {
        self.inclusion.records.iter().any(|r| region_holds(r, x, z))
    }

    /// `0x6A56A0(player, place, out)`: the nearest point of the regions to `at`, with its distance. The distance starts
    /// at `f32::MAX` (`[0xBEA9AC]`). Each inclusion region of kind 2 or 4, and each exclusion region that holds `at`
    /// (`0x45EBB0`), gives its nearest point and distance (`nearest`, the exe's `0x45EDA0(place, shape, &point)`); one
    /// replaces the best when `best > distance` (`comiss; jbe`, so a NaN never does). The point is `None` while none has.
    pub fn nearest_boundary_point<F>(&self, at: [f32; 3], mut nearest: F) -> (f32, Option<[f32; 3]>)
    where
        F: FnMut(&Region, [f32; 3]) -> (f32, [f32; 3]),
    {
        let mut best = f32::MAX;
        let mut point = None;
        let inclusion = self.inclusion.records.iter().filter(|r| r.shape.kind_ok());
        let exclusion = self.exclusion.records.iter().filter(|r| region_holds(r, at[0], at[2]));
        for r in inclusion.chain(exclusion) {
            let (distance, p) = nearest(r, at);
            if best > distance {
                best = distance;
                point = Some(p);
            }
        }
        (best, point)
    }

    /// `0x6A5650(player, out)`: [`Self::nearest_boundary_point`] from the character's place `at` (`0x665AF0`); a character
    /// with no place answers `f32::MAX` (`[0xBEA9AC]`, `0x6A5681`) and no point.
    pub fn nearest_point_to_character<F>(&self, at: Option<[f32; 3]>, nearest: F) -> (f32, Option<[f32; 3]>)
    where
        F: FnMut(&Region, [f32; 3]) -> (f32, [f32; 3]),
    {
        match at {
            Some(at) => self.nearest_boundary_point(at, nearest),
            None => (f32::MAX, None),
        }
    }
}

/// `0x6A4AB0`'s notice (`0x6A4AB0..0x6A4ACE`): the clients are told (`0x700AB0`, each of the 64 client slots through its
/// vtable `+0x14`) before the lists are emptied, when this machine is the server (`DAT_00DFBD78`), the player is joined and
/// not remote (`+0x30` not -1, `+0x58` 0) and the session object `[0x11761A0]` exists.
pub fn clear_tells_clients(p: &PlayerObject, authority: NetAuthority, session_present: bool) -> bool {
    authority.is_server() && p.is_joined() && !p.remote && session_present
}

/// `Player.IsBoundaryDeath(uCharacter)` (`0x005DD040`), on the player `FUN_006CDB70` finds for the character: true when
/// the step `+0x66` is 4 unless the player is joined and remote (`0x005DD0B7..0x005DD0C7`), or when the character is
/// not alive (`0x6A1850`: its health row above `[0xB97EEC]` 0.01, no row counting as alive) and the camera's out byte
/// is set (`0x005DD0C9..0x005DD0DF`).
pub fn is_boundary_death(p: &PlayerObject, character_alive: bool) -> bool {
    (p.mode == PlayerMode::BOUNDARY_DEATH && !p.is_remote()) || (!character_alive && p.boundary.out_of_bounds)
}

/// What the tick asks of the engine, in the order the exe does it.
#[derive(Clone, Debug, PartialEq)]
pub enum BoundaryAct {
    /// `MrxUtil.SetBoundaryEffect(bOutBoundary, fOpacity)` through `0x5A0CC0` (module `0xA8395434`, name at
    /// `0xBB55DC`).
    Effect { out: bool, opacity: f32 },
    /// `0x6A4FC0`'s part for a player with a seat (`+0x24` > 0, `0x6A507C`): the push of the vehicle.
    VehiclePush,
    /// `TextBufferAddMessage` (`0x60A120`) with one of [`OUT_MESSAGES`].
    Message(&'static str),
    /// `0x6A4E00`, the boundary death.
    Death,
}

/// The gates `0x6A4BB0` tests before anything (`0x6A4BB8..0x6A4C32`); any one closed and the tick does nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoundaryGates {
    /// `[0x1175FB0]+0x30`, the GUI manager's byte, is set.
    pub gui_byte: bool,
    /// `+0x450` is `0x57B5E35A`, `pandemic_hash_m2("ingame")`.
    pub in_game: bool,
    /// The word at `+2` of the character's `RtDamageFlags` row (container `0x17C0238`; 0 without a row).
    pub invincible: u16,
}

/// The `RtDamageFlags` bits that hold the tick: `0x200` (`MrxState`, tested inline at `0x6A4BFB`), `0x20` (`Fanfare`)
/// and `0x100` (`HQ`) through `0x5264F0`.
pub const GATE_INVINCIBLE_BITS: u16 = 0x200 | 0x20 | 0x100;

impl BoundaryGates {
    /// Whether the tick runs for `p`: a joined remote player (`+0x30` not -1, `+0x58` set) is skipped too.
    pub fn open(&self, p: &PlayerObject) -> bool {
        !p.is_remote() && !self.gui_byte && self.in_game && self.invincible & GATE_INVINCIBLE_BITS == 0
    }
}

/// `0x6A5420` (slot `[0x2458FB0]`, body `0x2477F50`): with a callback (`+0x380` > 0), "warning" is camera `+0x4F5`
/// and `+0x4F7`, "out" is `+0x4F5` without the warning; each edge against `+0x388` / `+0x389` fires the callback with
/// `(player, "warning" | "out", "enter" | "exit")` (`0x6A54F0`, `0xBCE208` / `0xBCE210`, `0xBB3C00` / `0xBB3BF8`), and
/// the two bytes are stored.
pub fn report_edges(p: &mut PlayerObject, callbacks: &mut CallbackRegistry) {
    let slot = CallbackSlot::Boundary(p.slot);
    if callbacks.bound_to(slot).is_none() {
        return;
    }
    let warn = p.boundary.out_of_bounds && p.boundary.in_warning_zone;
    let out = p.boundary.out_of_bounds && !warn;
    for (kind, now, before) in [("warning", warn, p.boundary_reported.0), ("out", out, p.boundary_reported.1)] {
        if now != before {
            let action = if now { "enter" } else { "exit" };
            callbacks.fire(slot, vec![CallbackArg::Guid(p.guid), CallbackArg::Text(kind.into()), CallbackArg::Text(action.into())]);
        }
    }
    p.boundary_reported = (warn, out);
}

/// `0x6A4D20`: back inside. The out state is cleared; a camera that was out gets `SetBoundaryEffect(false, 0)`; the
/// callback hears the edge.
fn inside(p: &mut PlayerObject, callbacks: &mut CallbackRegistry, acts: &mut Vec<BoundaryAct>) {
    p.boundary_out = false;
    p.boundary_time = 0.0;
    p.mode = PlayerMode(0);
    if p.boundary.out_of_bounds {
        acts.push(BoundaryAct::Effect { out: false, opacity: 0.0 });
    }
    p.boundary.out_of_bounds = false;
    report_edges(p, callbacks);
}

/// `0x6A4DD0` (and `0x6A4B79`, the same for an exclusion region): out. The effect at the time out so far
/// (`0x6A4FC0`), the callback, then the timer (`0x6A4F20`).
fn outside(p: &mut PlayerObject, dt: f32, callbacks: &mut CallbackRegistry, acts: &mut Vec<BoundaryAct>) {
    p.boundary_out = true;
    p.boundary.out_of_bounds = true;
    out_effect(p, acts);
    report_edges(p, callbacks);
    step_timer(p, dt, acts);
}

/// `0x6A4FC0`'s opacity (`0x6A4FC1..0x6A4FF8`): the time out times [`EFFECT_SCALE`], no less than [`EFFECT_MIN`] and no
/// more than [`EFFECT_MAX`]. Both `comiss` are unordered for a NaN, so a NaN passes, as `clamp` passes it.
pub fn effect_opacity(time_out: f32) -> f32 {
    (time_out * EFFECT_SCALE).clamp(EFFECT_MIN, EFFECT_MAX)
}

/// `0x6A4FC0(player)`: `MrxUtil.SetBoundaryEffect(true, opacity)` (`0x6A5077`), then, for a player whose `+0x24` is above
/// 0 (signed, `0x6A507C`), the push of its vehicle.
fn out_effect(p: &PlayerObject, acts: &mut Vec<BoundaryAct>) {
    acts.push(BoundaryAct::Effect { out: true, opacity: effect_opacity(p.boundary_time) });
    if p.control_source as i64 > 0 {
        acts.push(BoundaryAct::VehiclePush);
    }
}

/// `0x6A4F20`: the time out grows by `dt`; one step a call, each when the time is past its bound (`comiss; jbe`):
/// 0 → 1, 2, 3 with a message, 3 → 4 with the death; at 4 the time is put back to 0.
fn step_timer(p: &mut PlayerObject, dt: f32, acts: &mut Vec<BoundaryAct>) {
    let t = dt + p.boundary_time;
    p.boundary_time = t;
    match p.mode.0 {
        0..=2 => {
            let i = usize::from(p.mode.0);
            if t > OUT_STEPS[i] {
                p.mode = PlayerMode(p.mode.0 + 1);
                acts.push(BoundaryAct::Message(OUT_MESSAGES[i]));
            }
        }
        3 => {
            if t > OUT_STEPS[3] {
                p.mode = PlayerMode::BOUNDARY_DEATH;
                acts.push(BoundaryAct::Death);
            }
        }
        4 => p.boundary_time = 0.0,
        _ => {}
    }
}

/// `0x6A4BB0(player, dt)` at the character's place `at` (`0x665AF0`, the default point when it has no transform):
/// exclusion first, then the inclusion list; a player with no inclusion region and outside every exclusion region is
/// left as it is. Returns what the engine owes, in order.
pub fn boundary_tick(
    p: &mut PlayerObject,
    set: &BoundarySet,
    gates: BoundaryGates,
    at: [f32; 3],
    dt: f32,
    callbacks: &mut CallbackRegistry,
) -> Vec<BoundaryAct> {
    let mut acts = Vec::new();
    if !gates.open(p) {
        return acts;
    }
    let (x, z) = (at[0], at[2]);
    if !exclusion_tick(p, set, (x, z), dt, callbacks, &mut acts) && !set.inclusion.is_empty() {
        if set.included(x, z) {
            inside(p, callbacks, &mut acts);
        } else {
            outside(p, dt, callbacks, &mut acts);
        }
    }
    acts
}

/// `0x6A4B20(player, place, dt)`: an exclusion region holds the place ([`BoundarySet::excluded`]): the player is out
/// ([`outside`]) and the answer is true.
fn exclusion_tick(
    p: &mut PlayerObject,
    set: &BoundarySet,
    at: (f32, f32),
    dt: f32,
    callbacks: &mut CallbackRegistry,
    acts: &mut Vec<BoundaryAct>,
) -> bool {
    if !set.excluded(at.0, at.1) {
        return false;
    }
    outside(p, dt, callbacks, acts);
    true
}

/// `0x6A0770`'s other branch (`0x6A0A90..0x6A0B1B`), with the boundaries off (`[0xCF281A]` 0): a camera still out
/// gets `SetBoundaryEffect(false, 0)`.
pub fn boundaries_off(p: &PlayerObject) -> Option<BoundaryAct> {
    p.boundary.out_of_bounds.then_some(BoundaryAct::Effect { out: false, opacity: 0.0 })
}

/// `SetOutBoundary`'s body `0x6A4340` (slot `[0x2459FCC]`, `0x632740` in the mid-mission capture): the camera's out
/// byte takes `on`; clearing a set byte first runs the camera's `0x714390(camera, 0)`, which is
/// `SetBoundaryEffect(false, 0)` (`0x7143E7..0x714461`), the act returned.
pub fn set_out_boundary(p: &mut PlayerObject, on: bool) -> Option<BoundaryAct> {
    let owed = p.boundary.out_of_bounds != on && !on;
    p.boundary.out_of_bounds = on;
    owed.then_some(BoundaryAct::Effect { out: false, opacity: 0.0 })
}

/// `0x6A5390` (`eax` = the source camera object, the stack argument the player; the caller is `0x6A1CD0`, at `0x6A1E6A`):
/// a source camera whose kind (`[[source]+0x2C]`, `source.0`) is not 4 gives its out byte (`+0x4F5`, `source.1`) to the
/// player's own camera (`+0x08`, `has_camera`), as [`set_out_boundary`] does: clearing a set byte owes the camera's
/// `SetBoundaryEffect(false, 0)`, the act returned.
pub fn adopt_camera_out(p: &mut PlayerObject, has_camera: bool, source: Option<(u32, bool)>) -> Option<BoundaryAct> {
    let (kind, out) = source?;
    if kind == 4 || !has_camera {
        return None;
    }
    set_out_boundary(p, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: f32, z: f32, size: f32) -> LineShape {
        LineShape::place(2, &[[0.0, 0.0], [size, 0.0], [size, size], [0.0, size]], x, z)
    }

    fn gates() -> BoundaryGates {
        BoundaryGates { gui_byte: false, in_game: true, invincible: 0x1 }
    }

    #[test]
    fn a_key_in_the_other_list_moves_and_a_held_key_answers_true() {
        let mut s = BoundarySet::default();
        assert!(s.add(1, square(0.0, 0.0, 10.0), false));
        assert!(s.add(2, square(0.0, 0.0, 10.0), false));
        assert!(s.add(3, square(0.0, 0.0, 10.0), false));
        assert!(s.add(2, square(0.0, 0.0, 10.0), false), "held");
        assert_eq!(s.inclusion_keys(), vec![1, 2, 3]);
        assert!(s.add(1, square(0.0, 0.0, 10.0), true), "moved");
        assert_eq!(s.inclusion_keys(), vec![3, 2], "the last record took slot 0");
        assert_eq!(s.exclusion.records()[0].key, 1);
    }

    #[test]
    fn a_full_list_refuses() {
        let mut s = BoundarySet::default();
        for k in 0..REGION_SLOTS as u32 {
            assert!(s.add(k + 1, square(0.0, 0.0, 1.0), false));
        }
        assert!(!s.add(99, square(0.0, 0.0, 1.0), false));
        assert_eq!(s.inclusion.len(), REGION_SLOTS);
    }

    #[test]
    fn remove_walks_the_exclusion_list_only_as_far_as_the_inclusion_count() {
        let mut s = BoundarySet::default();
        s.add(1, square(0.0, 0.0, 1.0), false);
        s.add(7, square(0.0, 0.0, 1.0), true);
        s.add(8, square(0.0, 0.0, 1.0), true);
        assert!(!s.remove(8), "slot 0 only: the inclusion count is 1");
        assert!(s.remove(7));
        assert_eq!(s.exclusion.records()[0].key, 8);
        s.clear();
        assert!(!s.remove(0), "no inclusion record, no walk");
    }

    #[test]
    fn the_position_test_reads_the_inclusion_list_only() {
        let mut s = BoundarySet::default();
        assert!(!s.is_position_out(500.0, 500.0), "no regions");
        s.add(5, square(0.0, 0.0, 10.0), true);
        assert!(!s.is_position_out(5.0, 5.0), "an exclusion region is not read");
        s.add(6, square(100.0, 100.0, 10.0), false);
        assert!(s.is_position_out(5.0, 5.0));
        assert!(!s.is_position_out(105.0, 105.0));
    }

    #[test]
    fn the_timer_steps_once_a_call_past_5_10_15_and_16_seconds() {
        let mut p = PlayerObject::joined_local(0, 0x4000_0014);
        let mut set = BoundarySet::default();
        set.add(1, square(0.0, 0.0, 10.0), false);
        let mut cbs = CallbackRegistry::default();
        let mut log = Vec::new();
        let dt = 0.25;
        for _ in 0..80 {
            log.extend(boundary_tick(&mut p, &set, gates(), [50.0, 0.0, 50.0], dt, &mut cbs));
        }
        let msgs: Vec<_> = log.iter().filter_map(|a| if let BoundaryAct::Message(m) = a { Some(*m) } else { None }).collect();
        assert_eq!(msgs, OUT_MESSAGES.to_vec());
        assert_eq!(log.iter().filter(|a| **a == BoundaryAct::Death).count(), 1);
        assert_eq!(p.mode, PlayerMode::BOUNDARY_DEATH);
        // 0.25 * 65 = 16.25 > 16 at the 65th call: the death; the 66th puts the time back to 0 and every later adds dt.
        assert!(p.boundary_time < 4.0);
        let first = log.iter().find_map(|a| if let BoundaryAct::Effect { out: true, opacity } = a { Some(*opacity) } else { None });
        assert_eq!(first, Some(EFFECT_MIN));
    }

    #[test]
    fn the_effect_follows_the_time_out_and_coming_back_clears_it() {
        let mut p = PlayerObject::joined_local(0, 0x4000_0014);
        let mut set = BoundarySet::default();
        set.add(1, square(0.0, 0.0, 10.0), false);
        let mut cbs = CallbackRegistry::default();
        p.boundary_time = 8.0;
        let acts = boundary_tick(&mut p, &set, gates(), [50.0, 0.0, 50.0], 0.1, &mut cbs);
        assert_eq!(acts[0], BoundaryAct::Effect { out: true, opacity: 0.5 });
        let acts = boundary_tick(&mut p, &set, gates(), [5.0, 0.0, 5.0], 0.1, &mut cbs);
        assert_eq!(acts, vec![BoundaryAct::Effect { out: false, opacity: 0.0 }]);
        assert_eq!((p.boundary_out, p.boundary_time, p.mode), (false, 0.0, PlayerMode(0)));
        let acts = boundary_tick(&mut p, &set, gates(), [5.0, 0.0, 5.0], 0.1, &mut cbs);
        assert!(acts.is_empty(), "inside and not out: no effect");
    }

    #[test]
    fn a_closed_gate_or_no_region_does_nothing() {
        let mut p = PlayerObject::joined_local(0, 0x4000_0014);
        let mut cbs = CallbackRegistry::default();
        let set = BoundarySet::default();
        assert!(boundary_tick(&mut p, &set, gates(), [50.0, 0.0, 50.0], 1.0, &mut cbs).is_empty());
        let mut set = BoundarySet::default();
        set.add(1, square(0.0, 0.0, 10.0), false);
        let closed = BoundaryGates { in_game: false, ..gates() };
        assert!(boundary_tick(&mut p, &set, closed, [50.0, 0.0, 50.0], 1.0, &mut cbs).is_empty());
        for bit in [0x20, 0x100, 0x200] {
            let held = BoundaryGates { invincible: bit, ..gates() };
            assert!(boundary_tick(&mut p, &set, held, [50.0, 0.0, 50.0], 1.0, &mut cbs).is_empty());
        }
        assert!(!p.boundary_out);
    }

    #[test]
    fn an_exclusion_region_is_out_even_with_no_inclusion_region() {
        let mut p = PlayerObject::joined_local(0, 0x4000_0014);
        let mut cbs = CallbackRegistry::default();
        let mut set = BoundarySet::default();
        set.add(9, square(0.0, 0.0, 10.0), true);
        let acts = boundary_tick(&mut p, &set, gates(), [5.0, 0.0, 5.0], 0.1, &mut cbs);
        assert!(matches!(acts[0], BoundaryAct::Effect { out: true, .. }));
        assert!(p.boundary_out && p.boundary.out_of_bounds);
    }

    #[test]
    fn the_callback_hears_out_enter_and_exit_once_each() {
        let mut p = PlayerObject::joined_local(0, 0x4000_0014);
        let mut set = BoundarySet::default();
        set.add(1, square(0.0, 0.0, 10.0), false);
        let mut cbs = CallbackRegistry::default();
        let id = cbs.mint();
        cbs.bind(CallbackSlot::Boundary(0), id);
        boundary_tick(&mut p, &set, gates(), [5.0, 0.0, 5.0], 0.1, &mut cbs);
        assert!(cbs.take_fires().is_empty());
        boundary_tick(&mut p, &set, gates(), [50.0, 0.0, 5.0], 0.1, &mut cbs);
        boundary_tick(&mut p, &set, gates(), [60.0, 0.0, 5.0], 0.1, &mut cbs);
        let fires = cbs.take_fires();
        assert_eq!(fires.len(), 1);
        assert_eq!(fires[0].args, vec![CallbackArg::Guid(0x4000_0014), CallbackArg::Text("out".into()), CallbackArg::Text("enter".into())]);
        boundary_tick(&mut p, &set, gates(), [5.0, 0.0, 5.0], 0.1, &mut cbs);
        let fires = cbs.take_fires();
        assert_eq!(fires[0].args[2], CallbackArg::Text("exit".into()));
    }

    #[test]
    fn boundary_death_is_the_step_or_a_dead_character_out() {
        let mut p = PlayerObject::joined_local(0, 0x2);
        assert!(!is_boundary_death(&p, true));
        p.mode = PlayerMode::BOUNDARY_DEATH;
        assert!(is_boundary_death(&p, true), "step 4 of a local player");
        p.mode = PlayerMode(0);
        p.boundary.out_of_bounds = true;
        assert!(!is_boundary_death(&p, true));
        assert!(is_boundary_death(&p, false), "dead while out");
    }

    #[test]
    fn set_out_boundary_owes_the_camera_call_only_when_clearing_a_set_byte() {
        let mut p = PlayerObject::joined_local(0, 0x2);
        assert_eq!(set_out_boundary(&mut p, true), None);
        assert_eq!(set_out_boundary(&mut p, false), Some(BoundaryAct::Effect { out: false, opacity: 0.0 }));
        assert_eq!(set_out_boundary(&mut p, false), None);
    }
}

/// The vectors tests of the private items `step_timer` (`0x6A4F20`) and `inside` (`0x6A4D20`). They sit here because the
/// items are private; each reads the vectors file the harness wrote for its spec in `tests/fn_vectors/`.
#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    /// `0x006A4F20` (`step_timer`), every row, steps included. The message thunk `0x60A120` (a SecuROM VM stub in every
    /// capture: no native body exists) and the death `0x6A4E00` are replaced in the spec by recorders that keep, in the
    /// player block, the key pointer the call was given (`+0x70`) and whether the death was called with the player
    /// (`+0x74` is the pushed pointer minus the player, `+0x78` the called flag). The test derives the exe's act from
    /// those words (the key pointer leads to one of the three strings the spec captures from the image) and compares it
    /// with the port's acts, then compares the whole block. What the callees do once called is not compared.
    #[test]
    fn fn_006a4f20_timer_steps_and_their_calls() {
        const KEYS: [u32; 3] = [0x00BC_E1D8, 0x00BC_E1E8, 0x00BC_E1F8];
        let v = load(include_str!("../tests/fn_vectors/006a4f20.vec"), "0x006a4f20");
        let (mut compared, mut messages, mut deaths) = (0, 0, 0);
        for c in v.cases.iter() {
            assert_eq!(c.end, End::Returned, "every row returns, case {}", c.index);
            compared += 1;
            let block = &c.inputs[0];
            let mut p = PlayerObject {
                mode: PlayerMode(block[102]),
                boundary_time: f32::from_bits(word_at(block, 104)),
                ..PlayerObject::default()
            };
            let mut acts = Vec::new();
            step_timer(&mut p, c.input_f32(1), &mut acts);
            let out = &c.outputs[1];
            assert_eq!(p.mode.0, out[102], "the mode byte, case {}", c.index);
            assert_eq!(p.boundary_time.to_bits(), word_at(out, 104), "the timer in the block, case {}", c.index);
            assert_eq!(p.boundary_time.to_bits(), c.output_u32(0), "the timer as xmm0, case {}", c.index);
            // The acts the exe made: the message call (key pointer in +0x70) or the death call (flag at +0x78).
            let (key_ptr, death_arg, death_called) = (word_at(out, 0x70), word_at(out, 0x74), word_at(out, 0x78));
            let exe_acts = if death_called == 1 {
                assert_eq!((key_ptr, death_arg), (0, 0), "the death was given the player, case {}", c.index);
                deaths += 1;
                vec![BoundaryAct::Death]
            } else {
                assert_eq!((death_arg, death_called), (0, 0), "no death call, case {}", c.index);
                match KEYS.iter().position(|&k| k == key_ptr) {
                    Some(i) => {
                        let s = &c.outputs[2 + i];
                        let text = std::str::from_utf8(&s[..s.iter().position(|&b| b == 0).expect("a NUL ends the key")]).expect("the key is ASCII");
                        let message = OUT_MESSAGES.iter().find(|m| **m == text).expect("a key the port has");
                        messages += 1;
                        vec![BoundaryAct::Message(message)]
                    }
                    None => {
                        assert_eq!(key_ptr, 0, "no message call, case {}", c.index);
                        Vec::new()
                    }
                }
            };
            assert_eq!(acts, exe_acts, "the acts, case {}", c.index);
            // The whole block: the input with only the bytes the port writes replaced (the recorders' words as the acts say).
            let mut expected = block.clone();
            expected[102] = p.mode.0;
            expected[104..108].copy_from_slice(&p.boundary_time.to_bits().to_le_bytes());
            match acts.first() {
                Some(BoundaryAct::Message(m)) => {
                    let i = OUT_MESSAGES.iter().position(|o| o == m).expect("a known message");
                    expected[0x70..0x74].copy_from_slice(&KEYS[i].to_le_bytes());
                }
                Some(BoundaryAct::Death) => expected[0x78..0x7C].copy_from_slice(&1u32.to_le_bytes()),
                _ => {}
            }
            assert_eq!(out, &expected, "the whole player block, case {}", c.index);
        }
        assert!(compared > 0, "the vectors file has rows");
        assert!(messages >= 30 && deaths >= 8, "the vectors reach the steps: {messages} messages, {deaths} deaths");
    }

    /// `0x006A4D20` (`inside`), both paths. With the camera's out byte 0 the exe jumps past the effect call
    /// (`je 0x6A4DBC`); with it set the exe resets the script's Lua stack, pushes `false` and `0.0` and calls `0x5A0CC0`
    /// (module `0xA8395434`, name `0xBB55DC`, two arguments), which the spec replaces by a recorder (its words are in
    /// the player block at `+0x390..+0x39C`). The test compares the port's act with what the exe left on the Lua stack
    /// and in the recorder, and every block whole. The callback at `+0x380` is kept 0 by the spec, so `report_edges`
    /// is compared only in its early return.
    #[test]
    fn fn_006a4d20_inside_both_paths() {
        let v = load(include_str!("../tests/fn_vectors/006a4d20.vec"), "0x006a4d20");
        let (mut compared, mut effects) = (0, 0);
        for c in v.cases.iter() {
            assert_eq!(c.end, End::Returned, "every row returns, case {}", c.index);
            compared += 1;
            // The inputs in the spec's order: player, cam, script, the global's word, L, ci, stk.
            let (player_in, cam_in, l_in, stk_in) = (&c.inputs[0], &c.inputs[1], &c.inputs[4], &c.inputs[6]);
            assert_eq!((player_in.len(), cam_in.len(), l_in.len(), stk_in.len()), (0x3C0, 0x500, 0x30, 0x110), "the spec's blocks");
            let mut p = PlayerObject {
                mode: PlayerMode(player_in[102]),
                boundary_time: f32::from_bits(word_at(player_in, 104)),
                boundary_out: player_in[101] != 0,
                boundary_reported: (player_in[904] != 0, player_in[905] != 0),
                boundary: crate::object::BoundaryState {
                    out_of_bounds: cam_in[1269] != 0,
                    in_warning_zone: cam_in[1271] != 0,
                },
                ..PlayerObject::default()
            };
            let mut callbacks = CallbackRegistry::default();
            let mut acts = Vec::new();
            inside(&mut p, &mut callbacks, &mut acts);
            let (player_out, cam_out, l_out, stk_out) = (&c.outputs[0], &c.outputs[1], &c.outputs[2], &c.outputs[3]);
            // The exe's effect call: the recorder's called flag, its registers and argument count.
            let called = word_at(player_out, 0x39C) == 1;
            assert_eq!(called, cam_in[1269] != 0, "the exe calls the effect exactly when the camera was out, case {}", c.index);
            let mut expected_l = l_in.clone();
            let mut expected_stk = stk_in.clone();
            let mut expected_calls = [0u32; 4];
            if called {
                effects += 1;
                assert_eq!(acts.len(), 1, "one effect act, case {}", c.index);
                let BoundaryAct::Effect { out, opacity } = acts[0] else { panic!("an Effect act, case {}", c.index) };
                // The module hash, the name pointer and the two arguments (`0x6A4D44..0x6A4DB7`), then the Lua stack the
                // call found: the stack reset to its base and the two values pushed (a boolean, a number).
                expected_calls = [0xA839_5434, 0x00BB_55DC, 2, 1];
                assert_eq!(word_at(stk_out, 0), u32::from(out), "the boolean pushed, case {}", c.index);
                assert_eq!(word_at(stk_out, 4), 1, "its tag LUA_TBOOLEAN, case {}", c.index);
                assert_eq!(word_at(stk_out, 8), opacity.to_bits(), "the number pushed, case {}", c.index);
                assert_eq!(word_at(stk_out, 12), 3, "its tag LUA_TNUMBER, case {}", c.index);
                expected_stk[0..4].copy_from_slice(&u32::from(out).to_le_bytes());
                expected_stk[4..8].copy_from_slice(&1u32.to_le_bytes());
                expected_stk[8..12].copy_from_slice(&opacity.to_bits().to_le_bytes());
                expected_stk[12..16].copy_from_slice(&3u32.to_le_bytes());
                // top = base + 2 values.
                expected_l[8..12].copy_from_slice(&(word_at(l_in, 12) + 16).to_le_bytes());
            } else {
                assert!(acts.is_empty(), "the camera was not out, so no effect, case {}", c.index);
            }
            assert_eq!(l_out, &expected_l, "the whole lua_State block, case {}", c.index);
            assert_eq!(stk_out, &expected_stk, "the whole Lua stack, case {}", c.index);
            assert_eq!(p.mode.0, player_out[102], "the mode, case {}", c.index);
            assert_eq!(p.boundary_time.to_bits(), word_at(player_out, 104), "the timer, case {}", c.index);
            assert_eq!(p.boundary_out, player_out[101] != 0, "boundary_out, case {}", c.index);
            assert_eq!(p.boundary_reported, (player_out[904] != 0, player_out[905] != 0), "the reported edges, case {}", c.index);
            assert_eq!(p.boundary.out_of_bounds, cam_out[1269] != 0, "the camera out byte, case {}", c.index);
            assert_eq!(p.boundary.in_warning_zone, cam_out[1271] != 0, "the camera warning byte, case {}", c.index);
            // The whole blocks: each input with only the bytes the port writes replaced. The reported edges and the
            // warning byte are left as they came in (the port's report_edges returns early and writes nothing).
            let mut expected_player = player_in.clone();
            expected_player[101] = u8::from(p.boundary_out);
            expected_player[102] = p.mode.0;
            expected_player[104..108].copy_from_slice(&p.boundary_time.to_bits().to_le_bytes());
            for (i, w) in expected_calls.iter().enumerate() {
                expected_player[0x390 + 4 * i..0x394 + 4 * i].copy_from_slice(&w.to_le_bytes());
            }
            assert_eq!(player_out, &expected_player, "the whole player block, case {}", c.index);
            let mut expected_cam = cam_in.clone();
            expected_cam[1269] = u8::from(p.boundary.out_of_bounds);
            assert_eq!(cam_out, &expected_cam, "the whole camera block, case {}", c.index);
        }
        assert!(compared > 0, "the vectors file has rows");
        assert!(effects >= 20 && effects + 20 <= compared, "both paths are reached: {effects} of {compared} rows call the effect");
    }
}

/// The vectors tests of ap_player_boundary: `0x6A4AB0`, `0x6A4DD0` and `0x6A4FC0`. Each reads the vectors file the harness
/// wrote for its spec in `tests/fn_vectors/` and compares the port's item with every captured word.
#[cfg(test)]
mod fn_vectors_ap_player_boundary {
    use super::*;
    use crate::object::BoundaryState;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    const KEYS: [u32; 3] = [0x00BC_E1D8, 0x00BC_E1E8, 0x00BC_E1F8];

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    fn put(block: &mut [u8], off: usize, w: u32) {
        block[off..off + 4].copy_from_slice(&w.to_le_bytes());
    }

    /// An act as bits, so that a NaN opacity compares by its bits.
    fn key(a: &BoundaryAct) -> (u8, u32, u32) {
        match a {
            BoundaryAct::Effect { out, opacity } => (0, u32::from(*out), opacity.to_bits()),
            BoundaryAct::VehiclePush => (1, 0, 0),
            BoundaryAct::Message(m) => (2, OUT_MESSAGES.iter().position(|o| o == m).map_or(99, |i| i as u32), 0),
            BoundaryAct::Death => (3, 0, 0),
        }
    }

    /// The blocks the exe's `lua_State` / stack leave after `SetBoundaryEffect(out, opacity)`: the top at base + 16, the
    /// recorder words at `L+0x20..+0x2C` (module hash, name pointer, argument count, called) and the two pushed values.
    fn expect_effect(l_in: &[u8], stk_in: &[u8], out: bool, opacity: f32) -> (Vec<u8>, Vec<u8>) {
        let mut l = l_in.to_vec();
        let mut stk = stk_in.to_vec();
        put(&mut l, 8, word_at(l_in, 12) + 16);
        for (i, w) in [0xA839_5434u32, 0x00BB_55DC, 2, 1].iter().enumerate() {
            put(&mut l, 0x20 + 4 * i, *w);
        }
        for (i, w) in [u32::from(out), 1, opacity.to_bits(), 3].iter().enumerate() {
            put(&mut stk, 4 * i, *w);
        }
        (l, stk)
    }

    fn seat_of(player: &[u8]) -> u64 {
        i64::from(word_at(player, 0x24) as i32) as u64
    }

    /// `0x006A4FC0`, the effect and the push's gate, every row. The vehicle push itself (after the lookup `0x648D80`, which
    /// the spec's recorder answers with -1) is not compared: the rows with a seat above 0 end at that `jl`.
    #[test]
    fn fn_006a4fc0_effect_and_push_gate() {
        let v = load(include_str!("../tests/fn_vectors/006a4fc0.vec"), "0x006a4fc0");
        let (mut pushes, mut plain, mut nan) = (0, 0, 0);
        for c in v.cases.iter() {
            assert_eq!(c.end, End::Returned, "every row returns, case {}", c.index);
            // The inputs in the spec's order: player, script, gscript, L, ci, stk.
            let (player_in, l_in, stk_in) = (&c.inputs[0], &c.inputs[3], &c.inputs[5]);
            let p = PlayerObject {
                boundary_time: f32::from_bits(word_at(player_in, 104)),
                control_source: seat_of(player_in),
                ..PlayerObject::default()
            };
            let mut acts = Vec::new();
            out_effect(&p, &mut acts);
            let Some(BoundaryAct::Effect { out: true, opacity }) = acts.first().cloned() else { panic!("the first act is the effect, case {}", c.index) };
            let (l_exp, stk_exp) = expect_effect(l_in, stk_in, true, opacity);
            assert_eq!(&c.outputs[1], &l_exp, "the whole lua_State block, case {}", c.index);
            assert_eq!(&c.outputs[2], &stk_exp, "the whole Lua stack (the opacity pushed), case {}", c.index);
            // The lookup's recorder wrote player+0x3A0 exactly when the exe reached the push.
            let reached = word_at(&c.outputs[0], 0x3A0) == 1;
            assert_eq!(acts.len(), 1 + usize::from(reached), "the push act follows the lookup, case {}", c.index);
            assert_eq!(acts.get(1).map(key), reached.then_some(key(&BoundaryAct::VehiclePush)), "the push act, case {}", c.index);
            let mut player_exp = player_in.clone();
            put(&mut player_exp, 0x3A0, u32::from(reached));
            assert_eq!(&c.outputs[0], &player_exp, "the whole player block, case {}", c.index);
            pushes += usize::from(reached);
            plain += usize::from(!reached);
            nan += usize::from(opacity.is_nan());
        }
        assert!(pushes >= 5 && plain >= 20 && nan >= 1, "both gates and a NaN are reached: {pushes} {plain} {nan}");
    }

    /// `0x006A4DD0` (`outside`), every row: the player's out flag, the camera's out byte, the effect and the vehicle gate of
    /// `0x6A4FC0`, the timer step of `0x6A4F20` with its message or death call. The callback at `+0x380` is kept 0 by the
    /// spec, so `report_edges` is compared only in its early return. The vehicle push is not compared (see above).
    #[test]
    fn fn_006a4dd0_outside() {
        let v = load(include_str!("../tests/fn_vectors/006a4dd0.vec"), "0x006a4dd0");
        let (mut compared, mut messages, mut deaths, mut pushes) = (0, 0, 0, 0);
        for c in v.cases.iter() {
            assert_eq!(c.end, End::Returned, "every row returns, case {}", c.index);
            compared += 1;
            // The inputs in the spec's order: player, dt, cam, script, gscript, L, ci, stk.
            let (player_in, cam_in, l_in, stk_in) = (&c.inputs[0], &c.inputs[2], &c.inputs[5], &c.inputs[7]);
            let mut p = PlayerObject {
                mode: PlayerMode(player_in[102]),
                boundary_time: f32::from_bits(word_at(player_in, 104)),
                boundary_out: player_in[101] != 0,
                boundary_reported: (player_in[904] != 0, player_in[905] != 0),
                control_source: seat_of(player_in),
                boundary: BoundaryState { out_of_bounds: cam_in[1269] != 0, in_warning_zone: cam_in[1271] != 0 },
                ..PlayerObject::default()
            };
            let mut callbacks = CallbackRegistry::default();
            let mut acts = Vec::new();
            outside(&mut p, c.input_f32(1), &mut callbacks, &mut acts);
            let (player_out, cam_out, l_out, stk_out) = (&c.outputs[0], &c.outputs[1], &c.outputs[2], &c.outputs[3]);
            let Some(BoundaryAct::Effect { out: true, opacity }) = acts.first().cloned() else { panic!("the first act is the effect, case {}", c.index) };
            // The exe's acts, from what its recorders kept: the vehicle lookup flag (+0x3A0), the message key pointer (+0x70)
            // and the death call (+0x74 argument, +0x78 flag).
            let mut exe_acts = vec![BoundaryAct::Effect { out: true, opacity }];
            let reached = word_at(player_out, 0x3A0) == 1;
            if reached {
                exe_acts.push(BoundaryAct::VehiclePush);
                pushes += 1;
            }
            let (key_ptr, death_arg, death_called) = (word_at(player_out, 0x70), word_at(player_out, 0x74), word_at(player_out, 0x78));
            if death_called == 1 {
                assert_eq!((key_ptr, death_arg), (0, 0), "the death was given the player, case {}", c.index);
                exe_acts.push(BoundaryAct::Death);
                deaths += 1;
            } else {
                assert_eq!((death_arg, death_called), (0, 0), "no death call, case {}", c.index);
                if let Some(i) = KEYS.iter().position(|&k| k == key_ptr) {
                    let s = &c.outputs[4 + i];
                    let text = std::str::from_utf8(&s[..s.iter().position(|&b| b == 0).expect("a NUL ends the key")]).expect("the key is ASCII");
                    exe_acts.push(BoundaryAct::Message(OUT_MESSAGES.iter().find(|m| **m == text).expect("a key the port has")));
                    messages += 1;
                } else {
                    assert_eq!(key_ptr, 0, "no message call, case {}", c.index);
                }
            }
            let port_keys: Vec<_> = acts.iter().map(key).collect();
            let exe_keys: Vec<_> = exe_acts.iter().map(key).collect();
            assert_eq!(port_keys, exe_keys, "the acts in order, case {}", c.index);
            let (l_exp, stk_exp) = expect_effect(l_in, stk_in, true, opacity);
            assert_eq!(l_out, &l_exp, "the whole lua_State block, case {}", c.index);
            assert_eq!(stk_out, &stk_exp, "the whole Lua stack, case {}", c.index);
            let mut player_exp = player_in.clone();
            player_exp[101] = u8::from(p.boundary_out);
            player_exp[102] = p.mode.0;
            put(&mut player_exp, 104, p.boundary_time.to_bits());
            put(&mut player_exp, 0x3A0, u32::from(reached));
            match exe_acts.last() {
                Some(BoundaryAct::Message(m)) => put(&mut player_exp, 0x70, KEYS[OUT_MESSAGES.iter().position(|o| o == m).expect("a known message")]),
                Some(BoundaryAct::Death) => put(&mut player_exp, 0x78, 1),
                _ => {}
            }
            assert_eq!(player_out, &player_exp, "the whole player block, case {}", c.index);
            let mut cam_exp = cam_in.clone();
            cam_exp[1269] = u8::from(p.boundary.out_of_bounds);
            assert_eq!(cam_out, &cam_exp, "the whole camera block, case {}", c.index);
        }
        assert!(compared > 0, "the vectors file has rows");
        assert!(messages >= 3 && deaths >= 2 && pushes >= 3, "the steps and the gate are reached: {messages} messages, {deaths} deaths, {pushes} pushes");
    }

    /// `0x006A4AB0`, the lists emptied (`BoundarySet::clear`) and the clients' notice (`clear_tells_clients`), every row.
    /// Slot 0's default record is compared as the exe leaves it (the spec keeps the default records 0, which is what the
    /// port reads past a count); the shape word of slot 0 is not held by the port.
    #[test]
    fn fn_006a4ab0_clear_and_notice() {
        let v = load(include_str!("../tests/fn_vectors/006a4ab0.vec"), "0x006a4ab0");
        let (mut told, mut silent) = (0, 0);
        for c in v.cases.iter() {
            assert_eq!(c.end, End::Returned, "every row returns, case {}", c.index);
            // The inputs in the spec's order: player, server, session.
            let (player_in, server, session) = (&c.inputs[0], word_at(&c.inputs[1], 0), word_at(&c.inputs[2], 0));
            let mut set = BoundarySet::default();
            for i in 0..word_at(player_in, 0x2E8) as usize {
                assert!(set.push(word_at(player_in, 0x260 + 8 * i), LineShape::place(2, &[[0.0, 0.0]], 0.0, 0.0), false), "inclusion record {i} fits");
            }
            for i in 0..word_at(player_in, 0x378) as usize {
                assert!(set.push(word_at(player_in, 0x2F0 + 8 * i), LineShape::place(2, &[[0.0, 0.0]], 0.0, 0.0), true), "exclusion record {i} fits");
            }
            let p = PlayerObject { viewport: word_at(player_in, 0x30) as i32, remote: player_in[0x58] != 0, ..PlayerObject::default() };
            let authority = if server & 0xFF != 0 { NetAuthority::Server } else { NetAuthority::Standalone };
            let tells = clear_tells_clients(&p, authority, session != 0);
            set.clear();
            let out = &c.outputs[0];
            assert_eq!(word_at(out, 0x2E8) as usize, set.inclusion.len(), "the inclusion count, case {}", c.index);
            assert_eq!(word_at(out, 0x378) as usize, set.exclusion.len(), "the exclusion count, case {}", c.index);
            assert_eq!(word_at(out, 0x260), set.inclusion.key_at(0), "the inclusion slot 0 key, case {}", c.index);
            assert_eq!(word_at(out, 0x2F0), set.exclusion.key_at(0), "the exclusion slot 0 key, case {}", c.index);
            let mut exp = player_in.clone();
            for off in [0x260, 0x264, 0x2E8, 0x2F0, 0x2F4, 0x378] {
                put(&mut exp, off, 0);
            }
            assert_eq!(out, &exp, "the whole player block, case {}", c.index);
            // `calls`: a u32 count, then per call the stub index, the return address and the argument word.
            let calls = &c.outputs[1];
            let n = word_at(calls, 0);
            assert_eq!(n == 1, tells, "the notice 0x700AB0 is called exactly when the port says, case {}", c.index);
            assert!(n <= 1, "at most one notice, case {}", c.index);
            if n == 1 {
                assert_eq!(word_at(calls, 12), session, "the notice is given the session object, case {}", c.index);
                told += 1;
            } else {
                silent += 1;
            }
        }
        assert!(told >= 3 && silent >= 20, "both outcomes are reached: {told} told, {silent} silent");
    }

    /// The acts the exe made, from what its recorders kept: the effect (the `lua_State` recorder's called word `+0x2C`,
    /// the two values it left on the Lua stack), the vehicle lookup flag (`+0x3A0`), the message key pointer (`+0x70`) and
    /// the death call (`+0x74` argument, `+0x78` flag).
    fn exe_acts(player_out: &[u8], l_out: &[u8], stk_out: &[u8], strings: [&[u8]; 3]) -> Vec<BoundaryAct> {
        let mut acts = Vec::new();
        if word_at(l_out, 0x2C) == 1 {
            acts.push(BoundaryAct::Effect { out: word_at(stk_out, 0) != 0, opacity: f32::from_bits(word_at(stk_out, 8)) });
        }
        if word_at(player_out, 0x3A0) == 1 {
            acts.push(BoundaryAct::VehiclePush);
        }
        let (key_ptr, death_arg, death_called) = (word_at(player_out, 0x70), word_at(player_out, 0x74), word_at(player_out, 0x78));
        if death_called == 1 {
            assert_eq!((key_ptr, death_arg), (0, 0), "the death was given the player");
            acts.push(BoundaryAct::Death);
        } else {
            assert_eq!((death_arg, death_called), (0, 0), "no death call");
            if let Some(i) = KEYS.iter().position(|&k| k == key_ptr) {
                let s = strings[i];
                let text = std::str::from_utf8(&s[..s.iter().position(|&b| b == 0).expect("a NUL ends the key")]).expect("the key is ASCII");
                acts.push(BoundaryAct::Message(OUT_MESSAGES.iter().find(|m| **m == text).expect("a key the port has")));
            } else {
                assert_eq!(key_ptr, 0, "no message call");
            }
        }
        acts
    }

    /// The whole blocks after `acts` and the player `p`: each input with only the bytes the port writes replaced.
    fn compare(index: u32, p: &PlayerObject, acts: &[BoundaryAct], ins: [&[u8]; 4], outs: [&[u8]; 4], strings: [&[u8]; 3]) {
        let [player_in, cam_in, l_in, stk_in] = ins;
        let [player_out, cam_out, l_out, stk_out] = outs;
        let exe = exe_acts(player_out, l_out, stk_out, strings);
        let port_keys: Vec<_> = acts.iter().map(key).collect();
        let exe_keys: Vec<_> = exe.iter().map(key).collect();
        assert_eq!(port_keys, exe_keys, "the acts in order, case {index}");
        let (mut l_exp, mut stk_exp) = (l_in.to_vec(), stk_in.to_vec());
        if let Some(BoundaryAct::Effect { out, opacity }) = acts.first() {
            (l_exp, stk_exp) = expect_effect(l_in, stk_in, *out, *opacity);
        }
        assert_eq!(l_out, &l_exp[..], "the whole lua_State block, case {index}");
        assert_eq!(stk_out, &stk_exp[..], "the whole Lua stack, case {index}");
        let mut player_exp = player_in.to_vec();
        player_exp[101] = u8::from(p.boundary_out);
        player_exp[102] = p.mode.0;
        put(&mut player_exp, 104, p.boundary_time.to_bits());
        put(&mut player_exp, 0x3A0, u32::from(acts.contains(&BoundaryAct::VehiclePush)));
        match acts.last() {
            Some(BoundaryAct::Message(m)) => put(&mut player_exp, 0x70, KEYS[OUT_MESSAGES.iter().position(|o| o == m).expect("a known message")]),
            Some(BoundaryAct::Death) => put(&mut player_exp, 0x78, 1),
            _ => {}
        }
        assert_eq!(player_out, &player_exp[..], "the whole player block, case {index}");
        let mut cam_exp = cam_in.to_vec();
        cam_exp[1269] = u8::from(p.boundary.out_of_bounds);
        assert_eq!(cam_out, &cam_exp[..], "the whole camera block, case {index}");
    }

    /// A region as the exe's shape block gives it: the kind word `+0x14` and the byte `+0x16` the spec's region-test
    /// recorder answers. A square round the place (0.5, 0.5) and the origin holds them, one far away holds neither.
    fn region(key: u32, shape: &[u8], at: (f32, f32)) -> Region {
        let kind = u16::from_le_bytes([shape[0x14], shape[0x15]]);
        let square = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
        let (cx, cz) = if shape[0x16] != 0 { (0.0, 0.0) } else { (10.0, 10.0) };
        let r = Region { key, shape: LineShape::place(kind, &square, cx, cz) };
        assert_eq!(r.shape.holds(at.0, at.1), shape[0x16] != 0, "the port's region test agrees with the recorder's byte");
        r
    }

    /// `0x006A4B20` (the exclusion walk and the out it runs), every row. The region test `0x45EBB0` is replaced in the
    /// spec by a recorder that answers the shape's byte; a null shape is not generated (the port's `Region` always has
    /// one). Rows with a count below 0 (the exe walks nothing) are the port's empty list.
    #[test]
    fn fn_006a4b20_exclusion_then_out() {
        let v = load(include_str!("../tests/fn_vectors/006a4b20.vec"), "0x006a4b20");
        let (mut outs, mut nones) = (0, 0);
        for c in v.cases.iter() {
            assert_eq!(c.end, End::Returned, "every row returns, case {}", c.index);
            // The inputs in the spec's order: player, place, dt, cam, sx0, sx1, script, gscript, L, ci, stk.
            let (player_in, cam_in, l_in, stk_in) = (&c.inputs[0], &c.inputs[3], &c.inputs[8], &c.inputs[10]);
            let mut set = BoundarySet::default();
            for i in 0..(word_at(player_in, 0x378) as i32).clamp(0, 2) as usize {
                assert!(set.push(word_at(player_in, 0x2F0 + 8 * i), region(0, &c.inputs[4 + i], (0.5, 0.5)).shape, true), "record {i} fits");
            }
            let mut p = PlayerObject {
                mode: PlayerMode(player_in[102]),
                boundary_time: f32::from_bits(word_at(player_in, 104)),
                boundary_out: player_in[101] != 0,
                boundary_reported: (player_in[904] != 0, player_in[905] != 0),
                control_source: seat_of(player_in),
                boundary: BoundaryState { out_of_bounds: cam_in[1269] != 0, in_warning_zone: cam_in[1271] != 0 },
                ..PlayerObject::default()
            };
            let mut acts = Vec::new();
            let answer = exclusion_tick(&mut p, &set, (0.5, 0.5), c.input_f32(2), &mut CallbackRegistry::default(), &mut acts);
            assert_eq!(word_at(&c.outputs[0], 0) & 0xFF, u32::from(answer), "al, case {}", c.index);
            compare(
                c.index,
                &p,
                &acts,
                [player_in, cam_in, l_in, stk_in],
                [&c.outputs[1], &c.outputs[2], &c.outputs[3], &c.outputs[4]],
                [&c.outputs[5], &c.outputs[6], &c.outputs[7]],
            );
            outs += usize::from(answer);
            nones += usize::from(!answer);
        }
        assert!(outs >= 8 && nones >= 6, "both answers are reached: {outs} out, {nones} not");
    }

    /// `0x006A4BB0` (`boundary_tick`), every row: the gates, the place, the exclusion walk, the inclusion walk and what
    /// each path runs. The answer `al` is whether the player was found out (the port's out effect). The callees that
    /// read the game's tables are replaced in the spec by recorders (the row of `0x5857E0`, the place of `0x665AF0`, the
    /// region test `0x45EBB0`); a null shape is not generated.
    #[test]
    fn fn_006a4bb0_boundary_tick() {
        let v = load(include_str!("../tests/fn_vectors/006a4bb0.vec"), "0x006a4bb0");
        let (mut outs, mut ins, mut closed, mut idle) = (0, 0, 0, 0);
        for c in v.cases.iter() {
            assert_eq!(c.end, End::Returned, "every row returns, case {}", c.index);
            // The inputs in the spec's order: player, dt, cam, si0, si1, sx0, sx1, gui, row, gguiptr, origin, script,
            // gscript, L, ci, stk.
            let (player_in, cam_in, gui, row, origin, l_in, stk_in) = (&c.inputs[0], &c.inputs[2], &c.inputs[7], &c.inputs[8], &c.inputs[10], &c.inputs[13], &c.inputs[15]);
            let at = if gui[0x50] != 0 {
                [f32::from_bits(word_at(gui, 0x54)), f32::from_bits(word_at(gui, 0x58)), f32::from_bits(word_at(gui, 0x5C))]
            } else {
                [f32::from_bits(word_at(origin, 0)), f32::from_bits(word_at(origin, 4)), f32::from_bits(word_at(origin, 8))]
            };
            let mut set = BoundarySet::default();
            for i in 0..(word_at(player_in, 0x2E8) as usize).min(2) {
                assert!(set.push(word_at(player_in, 0x260 + 8 * i), region(0, &c.inputs[3 + i], (at[0], at[2])).shape, false), "inclusion record {i} fits");
            }
            for i in 0..(word_at(player_in, 0x378) as usize).min(2) {
                assert!(set.push(word_at(player_in, 0x2F0 + 8 * i), region(0, &c.inputs[5 + i], (at[0], at[2])).shape, true), "exclusion record {i} fits");
            }
            let mut p = PlayerObject {
                viewport: word_at(player_in, 0x30) as i32,
                remote: player_in[0x58] != 0,
                mode: PlayerMode(player_in[102]),
                boundary_time: f32::from_bits(word_at(player_in, 104)),
                boundary_out: player_in[101] != 0,
                boundary_reported: (player_in[904] != 0, player_in[905] != 0),
                control_source: seat_of(player_in),
                boundary: BoundaryState { out_of_bounds: cam_in[1269] != 0, in_warning_zone: cam_in[1271] != 0 },
                ..PlayerObject::default()
            };
            let gates = BoundaryGates {
                gui_byte: gui[0x30] != 0,
                in_game: word_at(player_in, 0x450) == 0x57B5_E35A,
                invincible: if word_at(gui, 0x40) != 0 { u16::from_le_bytes([row[2], row[3]]) } else { 0 },
            };
            let acts = boundary_tick(&mut p, &set, gates, at, c.input_f32(1), &mut CallbackRegistry::default());
            let found_out = acts.iter().any(|a| matches!(a, BoundaryAct::Effect { out: true, .. }));
            assert_eq!(word_at(&c.outputs[0], 0) & 0xFF, u32::from(found_out), "al, case {}", c.index);
            compare(
                c.index,
                &p,
                &acts,
                [player_in, cam_in, l_in, stk_in],
                [&c.outputs[1], &c.outputs[2], &c.outputs[3], &c.outputs[4]],
                [&c.outputs[5], &c.outputs[6], &c.outputs[7]],
            );
            if !gates.open(&p) {
                closed += 1;
            } else if found_out {
                outs += 1;
            } else if acts.is_empty() {
                idle += 1;
            } else {
                ins += 1;
            }
        }
        assert!(outs >= 8 && ins >= 3 && closed >= 8 && idle >= 3, "every path is reached: {outs} out, {ins} back inside, {closed} gated, {idle} idle");
    }

    /// `0x006A5390`, every row: the source camera's kind (a vtable method the spec keeps as code), its out byte and the
    /// player's own camera. The port's item is [`adopt_camera_out`]; the clearing call `0x714390` is a recorded stub, the
    /// port's act is the call. Source camera absent and player camera absent are rows.
    #[test]
    fn fn_006a5390_adopt_camera_out() {
        let v = load(include_str!("../tests/fn_vectors/006a5390.vec"), "0x006a5390");
        let (mut called, mut copied, mut skipped) = (0, 0, 0);
        for c in v.cases.iter() {
            assert_eq!(c.end, End::Returned, "every row returns, case {}", c.index);
            // The inputs in the spec's order: src, player, cam, vt, code; the outputs: player, cam, calls.
            let (src, player_in, cam_in) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
            let source = (src.len() >= 0x500).then(|| (word_at(src, 0x4F8), src[0x4F5] != 0));
            let has_camera = word_at(player_in, 8) != 0;
            let mut p = PlayerObject { boundary: BoundaryState { out_of_bounds: cam_in[0x4F5] != 0, in_warning_zone: false }, ..PlayerObject::default() };
            let act = adopt_camera_out(&mut p, has_camera, source);
            let n = word_at(&c.outputs[2], 0);
            assert_eq!(n == 1, act.is_some(), "the clearing call is the port's act, case {}", c.index);
            assert!(n <= 1, "at most one call, case {}", c.index);
            if n == 1 {
                assert_eq!(word_at(&c.outputs[2], 16), 0, "the call's second argument is 0, case {}", c.index);
                assert_eq!(act, Some(BoundaryAct::Effect { out: false, opacity: 0.0 }), "the act, case {}", c.index);
                called += 1;
            }
            let mut cam_exp = cam_in.clone();
            match source {
                Some((kind, out)) if kind != 4 && has_camera => {
                    cam_exp[0x4F5] = u8::from(out);
                    copied += 1;
                }
                _ => skipped += 1,
            }
            assert_eq!(p.boundary.out_of_bounds, cam_exp[0x4F5] != 0, "the port's camera byte, case {}", c.index);
            assert_eq!(&c.outputs[1], &cam_exp, "the whole camera block, case {}", c.index);
            assert_eq!(&c.outputs[0], player_in, "the player block is read only, case {}", c.index);
        }
        assert!(called >= 2 && copied >= 6 && skipped >= 3, "every path is reached: {called} calls, {copied} copies, {skipped} skips");
    }

    /// What `0x45EDA0`'s recorder in the specs gives for the shape block `s`: its distance (`+0x20`) and the point
    /// (`+0x18`, 0, `+0x1C`). The port has no `0x45EDA0`; the test hands the port's walk the recorder's values.
    fn recorded_nearest(s: &[u8]) -> (f32, [f32; 3]) {
        (f32::from_bits(word_at(s, 0x20)), [f32::from_bits(word_at(s, 0x18)), 0.0, f32::from_bits(word_at(s, 0x1C))])
    }

    fn bits3(p: [f32; 3]) -> [u32; 3] {
        p.map(f32::to_bits)
    }

    /// The out block after a walk: the three words of the point when one was written, else the input.
    fn out_block(out_in: &[u8], point: Option<[f32; 3]>) -> Vec<u8> {
        let mut e = out_in.to_vec();
        if let Some(p) = point {
            for (i, w) in bits3(p).iter().enumerate() {
                put(&mut e, 4 * i, *w);
            }
        }
        e
    }

    /// `0x006A56A0` (`BoundarySet::nearest_boundary_point`), every row. The per-region nearest point `0x45EDA0` is a
    /// recorder in the spec (its distance and point are words of the shape block) and the port's walk is handed the same
    /// values; the region test `0x45EBB0` is the shape's byte. A null shape is not generated.
    #[test]
    fn fn_006a56a0_nearest_boundary_point() {
        let v = load(include_str!("../tests/fn_vectors/006a56a0.vec"), "0x006a56a0");
        let (mut found, mut none, mut ties) = (0, 0, 0);
        for c in v.cases.iter() {
            assert_eq!(c.end, End::Returned, "every row returns, case {}", c.index);
            // The inputs in the spec's order: player, place, out, si0, si1, sx0, sx1.
            let (player_in, place, out_in) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
            let at = [f32::from_bits(word_at(place, 0)), f32::from_bits(word_at(place, 4)), f32::from_bits(word_at(place, 8))];
            let mut set = BoundarySet::default();
            let mut shapes: Vec<(u32, &Vec<u8>)> = Vec::new();
            for i in 0..(word_at(player_in, 0x2E8) as usize).min(2) {
                let key = word_at(player_in, 0x260 + 8 * i);
                assert!(set.push(key, region(key, &c.inputs[3 + i], (at[0], at[2])).shape, false), "inclusion record {i} fits");
                shapes.push((key, &c.inputs[3 + i]));
            }
            for i in 0..(word_at(player_in, 0x378) as usize).min(2) {
                let key = word_at(player_in, 0x2F0 + 8 * i);
                assert!(set.push(key, region(key, &c.inputs[5 + i], (at[0], at[2])).shape, true), "exclusion record {i} fits");
                shapes.push((key, &c.inputs[5 + i]));
            }
            let (best, point) = set.nearest_boundary_point(at, |r, _| {
                let (_, s) = shapes.iter().find(|(k, _)| *k == r.key).expect("a region of the set");
                recorded_nearest(s)
            });
            assert_eq!(best.to_bits(), c.output_u32(0), "the distance in xmm0, case {}", c.index);
            assert_eq!(&c.outputs[1], &out_block(out_in, point), "the whole out block, case {}", c.index);
            if point.is_some() {
                found += 1;
            } else {
                none += 1;
            }
            ties += usize::from(shapes.len() == 2 && recorded_nearest(shapes[0].1).0.to_bits() == recorded_nearest(shapes[1].1).0.to_bits());
        }
        assert!(found >= 20 && none >= 6 && ties >= 1, "both outcomes and a tie are reached: {found} found, {none} none, {ties} ties");
    }

    /// `0x006A5650` (`BoundarySet::nearest_point_to_character`), every row: the character's place from the recorder of
    /// `0x665AF0` (a byte says whether it has one), then the walk of `0x6A56A0` run as the exe has it.
    #[test]
    fn fn_006a5650_nearest_point_to_character() {
        let v = load(include_str!("../tests/fn_vectors/006a5650.vec"), "0x006a5650");
        let (mut placed, mut unplaced) = (0, 0);
        for c in v.cases.iter() {
            assert_eq!(c.end, End::Returned, "every row returns, case {}", c.index);
            // The inputs in the spec's order: player, out, si0, sx0, gui, gguiptr.
            let (player_in, out_in, gui) = (&c.inputs[0], &c.inputs[1], &c.inputs[4]);
            let at = [f32::from_bits(word_at(gui, 0x54)), f32::from_bits(word_at(gui, 0x58)), f32::from_bits(word_at(gui, 0x5C))];
            let mut set = BoundarySet::default();
            let mut shapes: Vec<(u32, &Vec<u8>)> = Vec::new();
            if word_at(player_in, 0x2E8) != 0 {
                let key = word_at(player_in, 0x260);
                assert!(set.push(key, region(key, &c.inputs[2], (at[0], at[2])).shape, false), "the inclusion record fits");
                shapes.push((key, &c.inputs[2]));
            }
            if word_at(player_in, 0x378) != 0 {
                let key = word_at(player_in, 0x2F0);
                assert!(set.push(key, region(key, &c.inputs[3], (at[0], at[2])).shape, true), "the exclusion record fits");
                shapes.push((key, &c.inputs[3]));
            }
            let (best, point) = set.nearest_point_to_character((gui[0x50] != 0).then_some(at), |r, _| {
                let (_, s) = shapes.iter().find(|(k, _)| *k == r.key).expect("a region of the set");
                recorded_nearest(s)
            });
            assert_eq!(best.to_bits(), c.output_u32(0), "the distance in xmm0, case {}", c.index);
            assert_eq!(&c.outputs[1], &out_block(out_in, point), "the whole out block, case {}", c.index);
            if gui[0x50] != 0 {
                placed += 1;
            } else {
                unplaced += 1;
                assert_eq!(best, f32::MAX, "no place: f32::MAX, case {}", c.index);
            }
        }
        assert!(placed >= 15 && unplaced >= 5, "both outcomes are reached: {placed} placed, {unplaced} not");
    }
}
