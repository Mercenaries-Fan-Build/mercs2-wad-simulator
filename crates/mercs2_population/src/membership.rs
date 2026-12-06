//! New file (one reason): the `RtPopMembership` container `0x17BFA68` and its consumer are a component of their own
//! that the ambient driver `0x503020` ([`crate::driver`]), the spawn (`0x50AD88`), `0x5005C2`, `0x4DAEFC`, `0x508C96`
//! and others call, not a part of any one of them.
//!
//! The consumer, ported from the PC v1.0 bytes and gated by gate P16 (`tests/membership_gate.rs`):
//! - the make `FUN_00504680` ([`PopMembership::make`]; `push ecx; jmp [0x245025C]` = `0x4E0F26`, the client test,
//!   then `0x504688`), the leave `FUN_00504720` and the inline removal of `0x503020`'s modes 7 / 8
//!   (`0x503AE4..0x503CA7`) as one removal ([`PopMembership::leave`]), the add `FUN_00504760` ([`PopMembership::add`]);
//! - the map `0x17BFA80` ([`ComponentMap`] of [`RtPopMembership`] rows) and its change counter `[0x17BFAB0]` (the map's
//!   `+0x30`, [`ComponentMap::revision`]; `0x5E0580` adds 1 to `[container + 0x48]`, the same word);
//! - the four kind lists `0x175D8B0 + 0x3814·k` ([`KindList`]): the remove `0x5006A0` = `0x56AFE0`
//!   ([`PopMembership::remove_kinds`]) and the add `0x5001E0` = `0x4B7520` ([`KindList::add`]);
//! - the road entries' counters `+0x40..+0x8B` ([`crate::RoadEntry::counters`]): the add `0x5060F0` (the moved body
//!   `0x24700A0`) and the remove `FUN_00506030`;
//! - the `RtPathMember` records (container `0xDF9810`) the two keep, in the population's state ([`PathMembers`]).
//!
//! The ECS notifies the consumer makes (`0x665590` on an add, `0x6656D0` on a removal; the ECS's, not ported) are
//! returned as [`MembershipEvent`]s for the caller to log and carry on.

use crate::components::RtPopMembership;
use crate::regions::ComponentMap;
use crate::roads::{component_row, x87_copy, KeyTable, RoadContainer, RoadSource, RoadTable};

/// The kind lists: `0x56AFE0` walks `0x175D8B0 + 0x3814·k` while below `0x176F10C`, k = 0..3.
pub const KIND_COUNT: usize = 4;
/// A kind list's table: `0x8242B0` with `[0x245FFD4]` = 0x500 (both captures; the slot is written at run time),
/// `0x5FD4A0` / `0x62E630` step modulo 0x500.
pub const KIND_TABLE_SLOTS: usize = 0x500;
/// A kind list's array cap `+0x3810` (0x400 in both captures).
pub const KIND_LIST_CAP: usize = 0x400;

/// One of the four kind lists `0x175D8B0 + 0x3814·k`: a key table (count `+0`, the word `0x5051A0` reads as the live
/// count; values `+8`; keys `+0x1408`) and the members' array `+0x2808` (count `+0x380C`, cap `+0x3810`).
#[derive(Clone, Debug, PartialEq)]
pub struct KindList {
    pub table: KeyTable<u32>,
    /// The array's words, all [`KindList::cap`] of them (a removal leaves the moved-from word behind it).
    pub members: Vec<u32>,
    /// `+0x380C`.
    pub count: usize,
    /// `+0x3810`.
    pub cap: usize,
}

impl Default for KindList {
    fn default() -> Self {
        KindList::new()
    }
}

impl KindList {
    /// An empty list: a 0x500-slot table, an array of [`KIND_LIST_CAP`] zero words.
    pub fn new() -> KindList {
        KindList {
            table: KeyTable::with_slots(KIND_TABLE_SLOTS).expect("0x500 slots"),
            members: vec![0; KIND_LIST_CAP],
            count: 0,
            cap: KIND_LIST_CAP,
        }
    }

    /// `0x5006A0`'s step for this list: the table remove `0x50B550` = `0x62E630` ([`KeyTable::remove`]), then the
    /// array's first index holding the member (`0x56B029`, below the count): the count - 1, and the last member moved
    /// into that index unless it was the last (`0x56B04C`).
    pub fn remove(&mut self, member: u32) -> Result<(), String> {
        self.table.remove(member)?;
        if let Some(i) = self.members[..self.count].iter().position(|&m| m == member) {
            self.count -= 1;
            if i != self.count {
                self.members[i] = self.members[self.count];
            }
        }
        Ok(())
    }

    /// `FUN_005001E0` = `[0x245DF1C]` = `0x4B7520` (`edi` = the list; cdecl member; `ret 4`): nothing on a network
    /// client (`[0xDFBD77]`), for a member the table holds (`0x8242B0` on `+0x1408`) or with no room (`+0x3810 -
    /// +0x380C` = 0); else the table insert `0x50B2F0` = `0x5FD4A0` with value 0, then, below the cap (`jge`), the member
    /// at the array's count and the count + 1.
    pub fn add(&mut self, member: u32, is_client: bool) -> Result<(), String> {
        if is_client || self.table.probe(member).is_some() || self.cap == self.count {
            return Ok(());
        }
        self.table.insert(member, 0)?;
        if self.count < self.cap {
            self.members[self.count] = member;
            self.count += 1;
        }
        Ok(())
    }
}

/// The `RtPathMember` records (container `0xDF9810`) the counters' add and remove keep: (road, member) pairs, in the
/// order added.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PathMembers {
    pub rows: Vec<(u32, u32)>,
}

impl PathMembers {
    /// `0x649180(0xDF9810, road, 0, member, &member)` (`ret 0x14`): with the container's flags bit 0 (several rows per
    /// key), a row of `road` whose value is `member` is rewritten (`0x6491C2`, `0x64938E`), else a row is added.
    pub fn insert(&mut self, road: u32, member: u32) {
        if !self.rows.contains(&(road, member)) {
            self.rows.push((road, member));
        }
    }

    /// `[[0xDF9810] + 0x70](road, member)` (thiscall, `ret 8`): the row of `road` and `member` erased. The erase's body
    /// is not read (INFERRED from its arguments and the insert's pairing); gate P16 checks the calls.
    pub fn erase(&mut self, road: u32, member: u32) {
        if let Some(i) = self.rows.iter().position(|&r| r == (road, member)) {
            self.rows.remove(i);
        }
    }
}

/// What the consumer hands to systems outside the population, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MembershipEvent {
    /// `0x665590(member, [0x17BFA6C])` (`0x5047F0`): the ECS add notify, after an add that grew the map, when
    /// `[0xCFB58A]` is set. The ECS is not ported: the caller logs it.
    Added { member: u32, type_word: i32 },
    /// `0x6656D0(member)` with `eax` = `[0x17BFA6C]` (`0x503BBB`, `0x503C9F`, and `0x5E0580`'s tail through
    /// `[0x2455738]` = `0x4A89C6`): the ECS remove notify, when `[0xCFB58A]` is set. The caller logs it.
    Removed { member: u32, type_word: i32 },
    /// `0x649180` (`0x24700CC`): the `RtPathMember` insert, kept in [`PopMembership::path_members`].
    PathInsert { road: u32, member: u32 },
    /// `[[0xDF9810] + 0x70]` (`0x506079`): the `RtPathMember` erase, kept in [`PopMembership::path_members`].
    PathErase { road: u32, member: u32 },
}

/// What the consumer reads outside its own state.
pub struct MembershipEnv<'a> {
    /// The runtime road table, whose entries' counters the consumer keeps (and `0x5060F0` builds entries in).
    pub roads: &'a mut RoadTable,
    pub src: &'a dyn RoadSource,
    /// `[0xDFBD77]`: a network client (`Net.IsClient`).
    pub is_client: bool,
    /// `[0xCFB58A]` set: the ECS notifies run.
    pub notify: bool,
}

/// Where a make or an add puts a member: the arguments of `0x504680` (cdecl road, lane, lane2, t, side, kind, last;
/// `edi` = direction) and of `0x504760` (the same but t in `xmm0`, `eax` = direction).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MemberAt {
    pub road: u32,
    pub lane: i32,
    pub lane2: i32,
    pub t: f32,
    pub side: f32,
    /// The kind list's index (the row's `+0xF`; `0x504802` uses the whole argument, so a `u8` holds every index it can
    /// take without writing past the lists).
    pub kind: u8,
    pub last: u32,
    pub direction: i32,
}

/// The arguments of `0x551C60` ([`PopMembership::vehicle_ahead`]) its answer depends on: `&point`, `skip`, `lane`,
/// `direction`, `t`, `road` and `mode` (the last).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AheadQuery {
    pub point: [f32; 3],
    pub skip: u32,
    pub lane: i32,
    pub direction: i32,
    pub t: f32,
    pub road: u32,
    pub mode: i32,
}

/// What `0x551C60` answers ([`PopMembership::vehicle_ahead`]): the key (0 for none) and what it wrote through its
/// pointers — `&t_found` and `&speed` always, `&position` and `&distance` once the member's transform was read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AheadAnswer {
    pub key: u32,
    pub t_found: f32,
    pub position: Option<[f32; 3]>,
    pub distance: Option<f32>,
    pub speed: f32,
}

/// The `RtPopMembership` container `0x17BFA68` with the state its consumer keeps.
#[derive(Clone, Debug, PartialEq)]
pub struct PopMembership {
    /// The map `0x17BFA80` (`+0x30` = `[0x17BFAB0]`).
    pub map: ComponentMap<RtPopMembership>,
    /// `[0x17BFA6C]` (`movsx` word): the container's type, the notifies' argument (0xF0 in both captures).
    pub type_word: i16,
    pub lists: [KindList; KIND_COUNT],
    pub path_members: PathMembers,
    /// `[0x246028C]`: 0 in the exe image; the first call of `0x5060F0` goes through its SecuROM stub `0x24E8860`
    /// (the VM `0x1AAFF10`), which writes 1 here, then `[0x2458858]` = `0x24700A0`, before the body runs
    /// (`handoff/parity/ws-density19/q2_first_call.py` on the new-game and 7-percent captures). The body compares a lane's
    /// type with it (`0x24701AF`).
    pub type_one: u32,
    /// `[0x2458858]` = `0x24700A0`: the first call has gone through the stub.
    pub materialized: bool,
}

impl PopMembership {
    /// An empty container with the map given and the SecuROM slot as the exe image holds it (0, not yet
    /// materialized).
    pub fn new(map: ComponentMap<RtPopMembership>, type_word: i16) -> PopMembership {
        PopMembership {
            map,
            type_word,
            lists: std::array::from_fn(|_| KindList::new()),
            path_members: PathMembers::default(),
            type_one: 0,
            materialized: false,
        }
    }

    /// `0x5857E0` on `0x17BFA68` (and the inline copies at `0x503AE4` / `0x503BC3`): with the container's flags bit 3
    /// (own rows only; `0x28` in both captures), the map's probe `0x64A090`, the row when it stopped at the key. Bit 3
    /// clear sends the key through `0x649C00` (the template path, unported): an error.
    pub fn row(&self, member: u32) -> Result<Option<RtPopMembership>, String> {
        if self.map.flags & 8 == 0 {
            return Err(format!(
                "0x5857E9: RtPopMembership flags 0x{:X} (bit 3 clear) send 0x{member:08X} through 0x649C00 (unported)",
                self.map.flags
            ));
        }
        Ok(self.map.find(member)?.map(|s| self.map.rows[s]))
    }

    /// The driver's call ([`crate::driver::player_roads`]'s [`crate::Membership`]): a make is [`PopMembership::make`]
    /// (lane2 = lane, last = 0); a leave (`0x503A62`) and a drop (`0x503AE4` / `0x503BC3`) remove the member only when
    /// it has a row ([`PopMembership::row`]).
    pub fn apply(&mut self, env: &mut MembershipEnv, m: &crate::Membership, out: &mut Vec<MembershipEvent>) -> Result<(), String> {
        match *m {
            crate::Membership::Make { member, road, lane, t, side, kind, direction } => {
                let at = MemberAt { road, lane, lane2: lane, t, side, kind, last: 0, direction };
                self.make(env, member, &at, out)?;
            }
            crate::Membership::Leave { member } | crate::Membership::Drop { member } => {
                if self.row(member)?.is_some() {
                    self.leave(env, member, out)?;
                }
            }
        }
        Ok(())
    }

    /// `FUN_00504680` (answers `al`):
    /// - a network client (`0x4E0F26`) or a member ≤ 0 (signed, `jle` at `0x5046A0`): false;
    /// - a row with the same road, lane (`movsx +0xC`) and direction (`movsx +0xE`): `+4` = t, `+0x10` = last, true (the
    ///   side, kind and lane2 stay);
    /// - a row that differs: [`PopMembership::leave`] (`0x5046DD`);
    /// - then [`PopMembership::add`] with the side through `fld` / `fstp` (`0x5046E6`, `0x5046FB`); true.
    pub fn make(&mut self, env: &mut MembershipEnv, member: u32, at: &MemberAt, out: &mut Vec<MembershipEvent>) -> Result<bool, String> {
        if env.is_client || member as i32 <= 0 {
            return Ok(false);
        }
        if let Some(r) = self.row(member)? {
            if r.road == at.road && i32::from(r.lane) == at.lane && i32::from(r.direction) == at.direction {
                let s = self.map.find(member)?.ok_or("0x5046CE: the row vanished")?;
                self.map.rows[s].t = at.t;
                self.map.rows[s].last = at.last;
                return Ok(true);
            }
            self.leave(env, member, out)?;
        }
        self.add(env, member, &MemberAt { side: x87_copy(at.side), ..*at }, out)?;
        Ok(true)
    }

    /// `FUN_00504760` (`esi` = member):
    /// - member 0: nothing;
    /// - the row: road, t, side, the lane's and lane2's low bytes, the direction (0: `(lane > 0) ? 1 : -1`, `setg` on
    ///   the whole lane), the kind, last; into the map through `0x64A600` ([`ComponentMap::insert`]: a held key's row is
    ///   overwritten in place);
    /// - when the map's count changed: `[0x17BFAB0]` + 1 and, with `[0xCFB58A]` set, `0x665590(member, type)`;
    /// - [`PopMembership::remove_kinds`], then kind list `kind` adds the member ([`KindList::add`]; `edi` =
    ///   `0x175D8B0 + 0x3814·kind`, `0x5047FE`);
    /// - road ≠ 0: the counters' add `0x5060F0(lane)` (`eax` = member, `edi` = road).
    pub fn add(&mut self, env: &mut MembershipEnv, member: u32, at: &MemberAt, out: &mut Vec<MembershipEvent>) -> Result<(), String> {
        if member == 0 {
            return Ok(());
        }
        let direction = if at.direction == 0 { if at.lane > 0 { 1 } else { -1 } } else { at.direction };
        let row = RtPopMembership {
            road: at.road,
            t: at.t,
            side: at.side,
            lane: at.lane as u8 as i8,
            lane2: at.lane2 as u8 as i8,
            direction: direction as u8 as i8,
            kind: at.kind,
            last: at.last,
        };
        let before = self.map.count;
        self.map.insert(member, row)?;
        if self.map.count != before {
            self.map.revision = self.map.revision.wrapping_add(1);
            if env.notify {
                out.push(MembershipEvent::Added { member, type_word: i32::from(self.type_word) });
            }
        }
        self.remove_kinds(member)?;
        let kind = at.kind;
        let list = self.lists.get_mut(usize::from(kind)).ok_or_else(|| {
            format!("0x504802: kind {kind} indexes past the four kind lists (retail adds to 0x175D8B0 + 0x3814·{kind})")
        })?;
        list.add(member, env.is_client)?;
        if at.road != 0 {
            self.add_counters(env, member, at.road, at.lane, out)?;
        }
        Ok(())
    }

    /// The removal `FUN_00504720` (`esi` = member) makes, which `0x503020`'s modes 7 / 8 make inline for a member with
    /// a row (`0x503B4A..0x503BC3`, `0x503C2E..0x503CA7`): [`PopMembership::remove_kinds`]; with a row whose road is
    /// not 0, the counters' remove `0x506030(member, road)` with the row's lane (`movsx +0xC`); the map's remove
    /// (`0x5E0580` / inline: with slots, the probe, `0x64A0D0` when it stopped at the key); `[0x17BFAB0]` + 1; with
    /// `[0xCFB58A]` set, `0x6656D0(member)`. `0x504720` does all of it for a member with no row too.
    pub fn leave(&mut self, env: &mut MembershipEnv, member: u32, out: &mut Vec<MembershipEvent>) -> Result<(), String> {
        self.remove_kinds(member)?;
        if let Some(r) = self.row(member)? {
            if r.road != 0 {
                self.sub_counters(env, member, r.road, i32::from(r.lane), out)?;
            }
        }
        self.map.remove(member)?;
        self.map.revision = self.map.revision.wrapping_add(1);
        if env.notify {
            out.push(MembershipEvent::Removed { member, type_word: i32::from(self.type_word) });
        }
        Ok(())
    }

    /// `FUN_005518C0` (cdecl point, lane, direction, road, &positions, &distances, &sides, max, count; `eax` = &along;
    /// plain `ret`), as the spawn calls it (`0x50AF67`), gate P20: the `RtPathMember` rows of `road` (the cursor
    /// `0x6499F0` / `0x649A80` on `0xDF9810`; a member 0 is skipped, `0x551946`) whose [`PopMembership::row`] has road
    /// `road` (`+0`) and lane `lane` (`+0xC`, `movsx`), whose transform `0x665AF0` ([`RoadSource::transform`]) exists,
    /// and whose distance to `point` — the x87 root `0x401740` of `(dz² + dy²) + dx²`, member less point — is below
    /// `max` (`fld max; fcomip; jbe`: equal or unordered is not); each one counted, and the walk stops when the count
    /// reaches `count` (signed `jge` after the add, so a count of 0 or less stops at the first). The count does not
    /// depend on the walk's order. For each counted member the exe also writes the caller's arrays (position,
    /// distance, the side flag `+0xE` against `direction` when `&sides` is not 0, the speed along the road through
    /// `0x432740` and the actor's vcall `+0x4C`); the spawn passes locals it never reads, so the port answers the
    /// count only and does not take `direction`.
    pub fn members_near(&self, src: &dyn RoadSource, point: [f32; 3], lane: i32, road: u32, max: f32, count: i32) -> Result<u32, String> {
        use mercs2_physics::hkp::{sse, x87};
        let mut n: i32 = 0;
        for &(r, member) in &self.path_members.rows {
            if r != road || member == 0 {
                continue;
            }
            let Some(row) = self.row(member)? else { continue };
            if row.road != road || i32::from(row.lane) != lane {
                continue;
            }
            let Some((at, _)) = src.transform(member) else { continue };
            let d = [sse::sub(at[0], point[0]), sse::sub(at[1], point[1]), sse::sub(at[2], point[2])];
            let sum = sse::add(sse::add(sse::mul(d[2], d[2]), sse::mul(d[1], d[1])), sse::mul(d[0], d[0]));
            if x87::ld(max) > x87::fsqrt(sum) {
                n += 1;
                if n >= count {
                    break;
                }
            }
        }
        Ok(n as u32)
    }

    /// `FUN_00551C60` (cdecl &point, skip, lane, direction, t, road, &position, &distance, &speed, &t_found, mode; plain
    /// `ret` at `0x551E6D` / `0x552020` / `0x552036`), gate P26. The `RtPathMember` rows of `road` in the cursor's order
    /// (`0x6499F0` / `0x649A80` on `0xDF9810`); each member other than `skip` (`0x551D04`) with a [`PopMembership::row`]
    /// on `road`: a kind-2 row (`+0xF`) with `+0x10` bit 0 is passed over and with bit 1 skips the lane tests; else its
    /// lane (`+0xC`, `movsx`) must be `lane` and, unless `mode` is 2, its direction (`+0xE`) `direction`, negated for
    /// mode 1. Of those the one behind (`t` above its `+4`, the largest from 0.0 up) and the one ahead (above `t`, the
    /// smallest up to 1.0), the later one on a tie (`comiss; jb`). With `direction` > 0 the one ahead, else the one
    /// behind: `t_found` its t, `speed` 0.0; none answers key 0. Its transform ([`RoadSource::transform`]; none: key 0):
    /// the position, the distance (the x87 root `0x401740` of `(dz² + dy²) + dx²`, member less point, stored f32); its
    /// actor and velocity (`velocity`: `0x432740`, `None` for no actor, which answers the key with speed 0.0; else the
    /// vcall `+0x4C`), and the speed, the root of `(vy² + vz²) + vx²`, negated (`fchs`) unless the velocity's dot with
    /// the member's forward — the z axis of its quaternion scaled by `2 / |q|²` (`[0xB92874]`) — is above 0.0
    /// (`[0xB9B690]`, `comiss; jbe`).
    pub fn vehicle_ahead(&self, src: &dyn RoadSource, velocity: &mut dyn FnMut(u32) -> Result<Option<[f32; 3]>, String>, q: &AheadQuery) -> Result<AheadAnswer, String> {
        use mercs2_physics::hkp::{sse, x87};
        let any_direction = q.mode == 2;
        let want_direction = if q.mode == 1 { q.direction.wrapping_neg() } else { q.direction };
        let (mut behind, mut behind_t) = (0u32, 0.0f32);
        let (mut ahead, mut ahead_t) = (0u32, 1.0f32);
        for &(r, member) in &self.path_members.rows {
            if r != q.road || member == q.skip {
                continue;
            }
            let Some(row) = self.row(member)? else { continue };
            if row.road != q.road {
                continue;
            }
            let lane_free = row.kind == 2 && {
                if row.last & 1 != 0 {
                    continue;
                }
                row.last & 2 != 0
            };
            if !lane_free && (i32::from(row.lane) != q.lane || (!any_direction && i32::from(row.direction) != want_direction)) {
                continue;
            }
            if q.t > row.t && row.t >= behind_t {
                (behind, behind_t) = (member, row.t);
            }
            if row.t > q.t && ahead_t >= row.t {
                (ahead, ahead_t) = (member, row.t);
            }
        }
        let (key, t_found) = if q.direction > 0 { (ahead, ahead_t) } else { (behind, behind_t) };
        let mut out = AheadAnswer { key: 0, t_found, position: None, distance: None, speed: 0.0 };
        if key == 0 {
            return Ok(out);
        }
        let Some((at, quat)) = src.transform(key) else { return Ok(out) };
        out.position = Some(at);
        let [qx, qy, qz, qw] = quat;
        let n = sse::div(2.0, sse::add(sse::add(sse::add(sse::mul(qx, qx), sse::mul(qy, qy)), sse::mul(qz, qz)), sse::mul(qw, qw)));
        let (a, b) = (sse::mul(qz, n), sse::mul(qw, n));
        let forward = [
            sse::add(sse::mul(qy, b), sse::mul(qx, a)),
            sse::sub(sse::mul(qy, a), sse::mul(qx, b)),
            sse::sub(sse::add(sse::mul(qw, b), sse::mul(qz, a)), 1.0),
        ];
        let d = [sse::sub(at[0], q.point[0]), sse::sub(at[1], q.point[1]), sse::sub(at[2], q.point[2])];
        let sum = sse::add(sse::add(sse::mul(d[2], d[2]), sse::mul(d[1], d[1])), sse::mul(d[0], d[0]));
        out.distance = Some(x87::st(x87::fsqrt(sum)));
        out.key = key;
        let Some(v) = velocity(key)? else { return Ok(out) };
        let dot = sse::add(sse::add(sse::mul(v[2], forward[2]), sse::mul(v[1], forward[1])), sse::mul(forward[0], v[0]));
        let root = x87::fsqrt(sse::add(sse::add(sse::mul(v[1], v[1]), sse::mul(v[2], v[2])), sse::mul(v[0], v[0])));
        out.speed = x87::st(if dot > 0.0 { root } else { -root });
        Ok(out)
    }

    /// `FUN_005006A0` = `[0x245F3C8]` = `0x56AFE0` (cdecl member): [`KindList::remove`] on each of the four lists.
    pub fn remove_kinds(&mut self, member: u32) -> Result<(), String> {
        for l in &mut self.lists {
            l.remove(member)?;
        }
        Ok(())
    }

    /// `0x5060F0` = `[0x2458858]`: the stub on the first call (see [`PopMembership::type_one`]), then the body
    /// `0x24700A0` (`edi` = road, `eax` = member; cdecl lane; answers `al`, which `0x504760` does not read):
    /// - road 0: false;
    /// - the `RtPathMember` insert (`0x649180`);
    /// - the road's entry, built by `0x506220` when missing; none: false;
    /// - with a `LaneData` row: the lane's type ([`lane_type`], `0x4DF280` behind an obfuscated call returning to
    ///   `0x24701AF`) equal to [`PopMembership::type_one`]: `+0x44` += the type; else type 0: `+0x40` += the VM helper
    ///   `0x1A551C0`'s answer (descriptor `0x245B526`), [`VM_TYPE0_ADD`];
    /// - the lane counter + 1 ([`lane_counter`]: past lane 3 the index the obfuscated path `0x247020A` computes, 3 in
    ///   every run of gate P16); true.
    fn add_counters(&mut self, env: &mut MembershipEnv, member: u32, road: u32, lane: i32, out: &mut Vec<MembershipEvent>) -> Result<bool, String> {
        if !self.materialized {
            self.type_one = 1;
            self.materialized = true;
        }
        if road == 0 {
            return Ok(false);
        }
        self.path_members.insert(road, member);
        out.push(MembershipEvent::PathInsert { road, member });
        let lanes = component_row(env.src, RoadContainer::LaneData, road).map(|r| r.to_vec());
        let Some(entry) = env.roads.entry_built_mut(env.src, road)? else { return Ok(false) };
        if let Some(lanes) = lanes {
            let ty = lane_type(&lanes, lane)?;
            if ty == self.type_one {
                entry.counters[1] = entry.counters[1].wrapping_add(ty);
            } else if ty == 0 {
                entry.counters[0] = entry.counters[0].wrapping_add(VM_TYPE0_ADD);
            }
        }
        let c = lane_counter(lane);
        entry.counters[c] = entry.counters[c].wrapping_add(1);
        Ok(true)
    }

    /// `FUN_00506030` (cdecl member, road; `eax` = lane): the road's entry by the probe only (none: nothing); the
    /// `RtPathMember` erase `[[0xDF9810] + 0x70](road, member)`; with a `LaneData` row, the lane's type 1: `+0x44` - 1,
    /// type 0: `+0x40` - 1; then the lane counter - 1 ([`lane_counter`]; past lane 3 as 3, `0x5060C8`).
    fn sub_counters(&mut self, env: &mut MembershipEnv, member: u32, road: u32, lane: i32, out: &mut Vec<MembershipEvent>) -> Result<(), String> {
        let lanes = component_row(env.src, RoadContainer::LaneData, road).map(|r| r.to_vec());
        let Some(entry) = env.roads.entry_mut(road) else { return Ok(()) };
        self.path_members.erase(road, member);
        out.push(MembershipEvent::PathErase { road, member });
        if let Some(lanes) = lanes {
            match lane_type(&lanes, lane)? {
                1 => entry.counters[1] = entry.counters[1].wrapping_sub(1),
                0 => entry.counters[0] = entry.counters[0].wrapping_sub(1),
                _ => {}
            }
        }
        let c = lane_counter(lane);
        entry.counters[c] = entry.counters[c].wrapping_sub(1);
        Ok(())
    }
}

/// The VM helper `0x1A551C0`'s answer on `0x5060F0`'s type-0 path (`0x24701C3..0x24701D4`): 1 in every run of gate
/// P16 (80 type-0 adds, under two sets of cpuid / rdtsc answers).
pub const VM_TYPE0_ADD: u32 = 1;

/// `FUN_004DF280` (`eax` = lane, `ecx` = the `LaneData` row): the type word of lane `|lane|` (`cdq; xor; sub`), 3 above
/// lane 3 (unsigned, so `i32::MIN` too).
pub fn lane_type(lanes: &[u32], lane: i32) -> Result<u32, String> {
    let a = lane.unsigned_abs();
    if a > 3 {
        return Ok(3);
    }
    lanes.get(4 * a as usize).copied().ok_or_else(|| format!("0x4DF291: LaneData row of {} words", lanes.len()))
}

/// The counter of a lane in [`crate::RoadEntry::counters`] (word `+0x40` = index 0): below -3 as -3, then lanes
/// -1..-3 at `+4(0x12 - lane)` (`+0x4C..+0x54`, `0x5060B9` / `0x24701F6`), lanes 0..3 at `+0x58 + 4 lane`, above 3 as
/// 3 (`0x5060CD` / `0x2470251`).
pub fn lane_counter(lane: i32) -> usize {
    let l = lane.clamp(-3, 3);
    if l < 0 {
        (0x12 - l) as usize - 0x10
    } else {
        6 + l as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lane_counters_sit_where_the_bytes_put_them() {
        // +0x4C, +0x50, +0x54 for lanes -1, -2, -3; +0x58..+0x64 for 0..3
        assert_eq!([-1, -2, -3, -7].map(lane_counter), [3, 4, 5, 5]);
        assert_eq!([0, 1, 2, 3, 9].map(lane_counter), [6, 7, 8, 9, 9]);
        assert_eq!(lane_counter(i32::MIN), 5);
    }

    #[test]
    fn a_lanes_type_is_its_word_and_3_past_lane_3() {
        let lanes: Vec<u32> = (0..16).collect();
        assert_eq!([0, 1, -1, 2, -3, 4, -4, i32::MIN].map(|l| lane_type(&lanes, l).unwrap()), [0, 4, 4, 8, 12, 3, 3, 3]);
    }

    #[test]
    fn a_kind_list_removal_moves_the_last_member_in() {
        let mut l = KindList::new();
        for m in [11, 12, 13] {
            l.add(m, false).unwrap();
        }
        l.remove(11).unwrap();
        assert_eq!((&l.members[..3], l.count, l.table.len()), (&[13, 12, 13][..], 2, 2));
        l.add(12, false).unwrap();
        assert_eq!(l.count, 2, "a member the table holds is not added twice");
        l.add(14, true).unwrap();
        assert_eq!(l.count, 2, "nothing on a client");
    }
}
