//! New file (one reason): the spawned units' despawn walk `FUN_00502280` (the population tick's call after the driver)
//! with `FUN_005020E0`, its distance test `FUN_00501F20` and the lists' removal `0x508760` (`[0x2458EE4]` =
//! `FUN_006D6430` in both captures), over the object `[0x1175D7C]` = `0x14B7EA0` that the creator's `0x4E8EB0` fills
//! (gate P24).
//!
//! The object: list A at `+0x10` (keys, count `+0x814`), list B at `+0x81C` (the creator's spawns, count `+0x1020`,
//! cap `+0x1024` = 0x200), and a key set at `+0x1028` (count `+0x1028`, the miss value `+0x102C`, values `+0x1030`,
//! keys `+0x1830`, 0x200 slots, `0x8242B0`).

use mercs2_physics::hkp::sse;

use crate::density::MAX_PLAYERS;
use crate::lists::KeySet;
use crate::membership::{MembershipEnv, MembershipEvent, PopMembership};

/// The lists' and the key set's slots (`0x500E14`: the cap 0x200; `0x5021A3`: `push 0x200`).
pub const SPAWNED_SLOTS: usize = 0x200;
/// `0x502286`: the cursor's step over list B, and `0x5022BC`'s count.
pub const WALK_STEP: i32 = 20;
/// `0x50213B`: a walk despawns at most two units (`cmp [esp+0x1C], 2; jge`).
pub const WALK_DESPAWNS: i32 = 2;
/// `0x50217F`: a walk keeps at most 32 keys without a transform (`cmp ebx, 0x20; jge`).
pub const WALK_GONE: usize = 0x20;
/// The squared radii `0x501F20` reads: `[0xBEAB3C]` 2500, `[0xBEA9B0]` 10000, `[0xBEAEB4]` 40000, `[0xBEAEB0]` 62500,
/// `[0xBEAAA8]` 160000 (`.rdata`); `[0xD1E408]` 19600, `[0xD1E40C]` 6400, `[0xD1E410]` 25600, `[0xD1E414]` 22500
/// (`.data`, the image's values, which both captures hold).
const R_2500: f32 = 2500.0;
const R_10000: f32 = 10000.0;
const R_40000: f32 = 40000.0;
const R_62500: f32 = 62500.0;
const R_160000: f32 = 160000.0;
const NEAR_WIDE: f32 = 19600.0;
const NEAR_TIGHT: f32 = 6400.0;
const FAR_WIDE: f32 = 25600.0;
const FAR_TIGHT: f32 = 22500.0;
/// `[0xB92874]` = 2.0: the view test's sphere radius (`0x5020B1`).
const VIEW_RADIUS: f32 = 2.0;
/// The `Label` `0x2B8D1FDF` (`0x5021EC`; `0x4F20D0`'s mode-1 label) `0x649440` tests.
pub const LABEL_KEEP: u32 = 0x2B8D_1FDF;

/// The object `[0x1175D7C]`'s lists and key set.
#[derive(Clone, Debug, PartialEq)]
pub struct SpawnedUnits {
    /// List A `+0x10` (count `+0x814`).
    pub a: Vec<u32>,
    /// List B `+0x81C` (count `+0x1020`): the creator's spawns (`0x4E8EB0`).
    pub b: Vec<u32>,
    /// The key set `+0x1028` (values `+0x1030`, keys `+0x1830`).
    pub set: KeySet,
    /// `+0x102C`: the value a key the set lacks reads (`0x5021CB`; 0 in both captures).
    pub miss: u32,
    /// `[0x198D8E8]`: list B's walk cursor.
    pub cursor: i32,
}

impl Default for SpawnedUnits {
    /// The load image's state (both captures' new-game words: empty lists and set, cursor 0).
    fn default() -> Self {
        SpawnedUnits { a: Vec::new(), b: Vec::new(), set: KeySet::new(SPAWNED_SLOTS), miss: 0, cursor: 0 }
    }
}

impl SpawnedUnits {
    /// `0x4E8EB0` (`eax` = the object, `edx` = the key): list B gains the key when below its cap.
    pub fn push(&mut self, key: u32) {
        if self.b.len() < SPAWNED_SLOTS {
            self.b.push(key);
        }
    }

    /// `FUN_006D6430` (`eax` = the object, `esi` = the key): the first `key` of list B, then of list A, gives its slot
    /// to the list's last key (`0x6D6465` adds `[0x2460410]` = -1 to B's count, `0x6D64B1` subtracts 1 from A's).
    pub fn remove(&mut self, key: u32) {
        for list in [&mut self.b, &mut self.a] {
            if let Some(i) = list.iter().position(|&k| k == key) {
                list.swap_remove(i);
            }
        }
    }

    /// The set's value for `key` (`0x8242B0` on `+0x1830`, `0x5021A3..0x5021DF`), `miss` without a slot.
    pub fn value(&self, key: u32) -> u32 {
        self.set.get(key).map_or(self.miss, |v| v as u32)
    }
}

/// What the walk reads of the game.
pub trait DespawnSource {
    /// `0x665AF0` (`edi` = key, `esi` = &out; `al`): the key's translation, `None` without a transform.
    fn transform(&mut self, key: u32) -> Result<Option<[f32; 3]>, String>;
    /// `0x649440(eax = 0xDF8108, ecx = 0x2B8D1FDF, key)` (`ret 4`): the key has the `Label` [`LABEL_KEEP`].
    fn labelled(&mut self, key: u32) -> Result<bool, String>;
    /// `0x4B3C10` (`[0x245F128]` = `0x53D550` in the mid-mission capture; [`crate::Anchors::out_of_view`]).
    fn out_of_view(&mut self, sphere: [f32; 4]) -> Result<bool, String>;
    /// `0x4F30D0` (`esi` = `{key, 0, 0, 0, 0}`): the deferred delete queue `0x016E9778`.
    fn delete(&mut self, key: u32) -> Result<(), String>;
}

/// What `0x501F20` reads besides its arguments: `[0x1175D80]`, the eyes `0x1796530 + 12i`, the look-ahead points
/// `0x179650C + 12i`, their flags `[0xED5598 + 4i]` and `[0x1175D70]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DespawnInputs {
    pub views: usize,
    pub eyes: [[f32; 3]; MAX_PLAYERS],
    pub look_ahead: [[f32; 3]; MAX_PLAYERS],
    pub turned: [u32; MAX_PLAYERS],
    pub sparse: bool,
}

/// `FUN_00501F20(&pos, mode)` (cdecl): the unit at `pos` may go. With no view, yes. Per view `i`, the squared radii
/// (near, far) by `mode`: 0 → (2500, 10000); 3 → (40000, 62500); else (19600, 25600), or (6400, 22500) when view `i`
/// has not turned and `[0x1175D70]` is clear. A turned view (`[0xED5598 + 4i]` set) takes (2500, 160000) and the
/// distance to its look-ahead point; else the smaller of that and the distance to its eye (`comiss; jbe`: a NaN keeps
/// the look-ahead's), each `(z - z')² + (x - x')²`. Below near (`comiss; ja`): no, at once; below far: the unit is near
/// a view. Near none: yes; else the view test `0x4B3C10` on the sphere (x, y, z, 2.0) answers.
pub fn may_despawn(pos: [f32; 3], mode: u32, inp: &DespawnInputs, src: &mut dyn DespawnSource) -> Result<bool, String> {
    if inp.views > MAX_PLAYERS {
        return Err(format!("0x501F2F: {} views overrun the three-slot arrays 0x1796530 / 0xED5598", inp.views));
    }
    let (x, z) = (pos[0], pos[2]);
    let mut near_any = false;
    for i in 0..inp.views {
        let tight = inp.turned[i] == 0 && !inp.sparse;
        let (mut near, mut far) = match mode {
            0 => (R_2500, R_10000),
            3 => (R_40000, R_62500),
            _ if tight => (NEAR_TIGHT, FAR_TIGHT),
            _ => (NEAR_WIDE, FAR_WIDE),
        };
        let l = inp.look_ahead[i];
        let dl = sq_dist(x, z, l);
        let d = if inp.turned[i] != 0 {
            (near, far) = (R_2500, R_160000);
            dl
        } else {
            let de = sq_dist(x, z, inp.eyes[i]);
            if dl > de {
                de
            } else {
                dl
            }
        };
        if near > d {
            return Ok(false);
        }
        if far > d {
            near_any = true;
        }
    }
    if !near_any {
        return Ok(true);
    }
    src.out_of_view([x, pos[1], z, VIEW_RADIUS])
}

/// `(z - p.z)² + (x - p.x)²` in that order (`0x50200C..0x50202D`).
fn sq_dist(x: f32, z: f32, p: [f32; 3]) -> f32 {
    let dx = sse::sub(x, p[0]);
    let dz = sse::sub(z, p[2]);
    sse::add(sse::mul(dz, dz), sse::mul(dx, dx))
}

/// Which list a walk reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnedList {
    A,
    B,
}

/// `FUN_005020E0(eax = n, list, start)` (cdecl): over `min(count, n)` keys from `start` (wrapping at the count) until
/// two went: a key without a transform is kept for removal (at most 32); else the mode is 3 when the set's value is not
/// 0, else 1 with the label [`LABEL_KEEP`], else 0; [`may_despawn`] true: the key goes to the delete queue `0x4F30D0`.
/// Then each kept key leaves both lists ([`SpawnedUnits::remove`]). The keys sent to the queue, in order.
pub fn despawn_walk(
    units: &mut SpawnedUnits,
    which: SpawnedList,
    n: i32,
    start: i32,
    inp: &DespawnInputs,
    src: &mut dyn DespawnSource,
) -> Result<Vec<u32>, String> {
    let list = match which {
        SpawnedList::A => &units.a,
        SpawnedList::B => &units.b,
    };
    let count = list.len() as i32;
    let n = if count < n { count } else { n };
    let mut gone = Vec::new();
    let mut deleted = Vec::new();
    let mut i = 0;
    while i < n && (deleted.len() as i32) < WALK_DESPAWNS {
        let idx = start.wrapping_add(i).checked_rem(count).ok_or("0x502154: idiv by a zero count")?;
        let key = *usize::try_from(idx)
            .ok()
            .and_then(|j| list.get(j))
            .ok_or_else(|| format!("0x502165: index {idx} of {count} reads the word past the list ([list + 0x800])"))?;
        match src.transform(key)? {
            None => {
                if gone.len() < WALK_GONE {
                    gone.push(key);
                }
            }
            Some(pos) => {
                let mode = if units.value(key) != 0 {
                    3
                } else if src.labelled(key)? {
                    1
                } else {
                    0
                };
                if may_despawn(pos, mode, inp, src)? {
                    src.delete(key)?;
                    deleted.push(key);
                }
            }
        }
        i += 1;
    }
    for key in gone {
        units.remove(key);
    }
    Ok(deleted)
}

/// The fourth delete listener of the table `0x00DCEB80` (`[0x00DCEBC4]` = 4 in both captures: `0x006B7720`,
/// `0x006C4EB0`, `0x00540460`, `0x00501ED0`), `FUN_00501ED0(key)` (cdecl, `esi` = key throughout), which the delete
/// queue's consumer `FUN_004F2A90` calls for a record whose `+7` low nibble is 0 (`0x004F2B44`), before the
/// deactivation: a deleted key leaves the population. In order:
/// - `0x4E5630(eax = key)` (`[0x245F948]` = `0x6BC3F0` in both captures, the disposer's table `0x16D686C`): not ported,
///   the caller reports it (the disposer `0x4E6110` / `0x4E6270` is not ported either);
/// - `0x50B4B0(edi = [0x1175D7C] + 0x1028, ecx = key)` (`[0x245E1A0]` = `0x4DC880` in both captures): key 0 or a key the
///   set lacks, nothing; else its slot cleared, the count down by one, and each key of the run after it taken out and
///   put back from `key & [0x245D850]` (`0x1FF`) on (`0x50B250`, wrapping `& 0x1FF`) — [`KeySet::remove`];
/// - its `RtPopMembership` row (`0x5857E0` on `0x17BFA68`): with one, the leave `0x504720` (esi = key,
///   [`PopMembership::leave`]);
/// - `0x508760(eax = [0x1175D7C], esi = key)`: lists B and A ([`SpawnedUnits::remove`]);
/// - `0x58F0F0([0x1175E54], key)` (`[0x245F7D4]`, the AI's): not ported, the caller reports it.
pub fn unit_deleted(
    units: &mut SpawnedUnits,
    members: &mut PopMembership,
    env: &mut MembershipEnv,
    key: u32,
    out: &mut Vec<MembershipEvent>,
) -> Result<(), String> {
    if key != 0 {
        units.set.remove(key, "0x4DC880")?;
    }
    if members.row(key)?.is_some() {
        members.leave(env, key, out)?;
    }
    units.remove(key);
    Ok(())
}

/// `FUN_00502280`: the cursor `[0x198D8E8]` + 20, 0 at or past list B's count; list A walked whole from 0, then 20
/// keys of list B from the cursor. The keys sent to the delete queue, in order.
pub fn despawn_tick(units: &mut SpawnedUnits, inp: &DespawnInputs, src: &mut dyn DespawnSource) -> Result<Vec<u32>, String> {
    units.cursor = units.cursor.wrapping_add(WALK_STEP);
    if units.cursor >= units.b.len() as i32 {
        units.cursor = 0;
    }
    let n = units.a.len() as i32;
    let mut out = despawn_walk(units, SpawnedList::A, n, 0, inp, src)?;
    let start = units.cursor;
    out.extend(despawn_walk(units, SpawnedList::B, WALK_STEP, start, inp, src)?);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::membership::MemberAt;
    use crate::regions::ComponentMap;
    use crate::roads::{PathSpline, RoadContainer, RoadSource, RoadTable};

    struct NoRoads;

    impl RoadSource for NoRoads {
        fn own_row(&self, _: RoadContainer, _: u32) -> Option<&[u32]> {
            None
        }
        fn template_of(&self, _: u32) -> u32 {
            0
        }
        fn transform(&self, _: u32) -> Option<([f32; 3], [f32; 4])> {
            None
        }
        fn path(&self, _: u32) -> Option<&PathSpline> {
            None
        }
    }

    /// `0x501ED0` takes a deleted key out of the despawn set (the run after its slot moved back), its `RtPopMembership`
    /// row and kind list, and lists B / A; a key the population never held changes nothing. Controls: the other keys
    /// keep their slots, rows and list places.
    #[test]
    fn a_deleted_unit_leaves_the_set_its_row_and_both_lists() {
        let (a, b, c) = (0x4000_0200u32, 0x4000_0400u32, 0x4000_0201u32);
        let mut units = SpawnedUnits::default();
        units.b = vec![a, b, c];
        units.a = vec![b];
        // a and b share the start slot 0 (key & 0x1FF): b sits in slot 1, c (start 1) in slot 2.
        for (k, v) in [(a, 7), (b, 8), (c, 9)] {
            units.set.insert(k, v, "test").unwrap();
        }
        assert_eq!((units.set.find(b), units.set.find(c)), (Some(1), Some(2)));
        let mut map = ComponentMap::new();
        map.flags = 0x28;
        let mut members = PopMembership::new(map, 0xF0);
        let (mut table, src) = (RoadTable::new(), NoRoads);
        let mut env = MembershipEnv { roads: &mut table, src: &src, is_client: false, notify: true };
        let mut out = Vec::new();
        for (k, kind) in [(a, 1u8), (b, 0u8)] {
            let at = MemberAt { road: 0, lane: 1, lane2: 1, t: 0.5, side: 0.0, kind, last: 0, direction: 1 };
            members.make(&mut env, k, &at, &mut out).unwrap();
        }
        out.clear();

        unit_deleted(&mut units, &mut members, &mut env, a, &mut out).unwrap();
        assert_eq!(units.set.find(a), None);
        assert_eq!((units.set.find(b), units.set.find(c)), (Some(0), Some(1)), "the run after a's slot moved back");
        assert_eq!((units.set.get(b), units.set.get(c), units.set.count), (Some(8), Some(9), 2));
        assert_eq!(members.row(a).unwrap(), None, "a's row left");
        assert!(members.row(b).unwrap().is_some(), "control: b keeps its row");
        assert_eq!(members.lists[1].count, 0, "a left its kind list");
        assert_eq!(out, vec![MembershipEvent::Removed { member: a, type_word: 0xF0 }]);
        assert_eq!((units.b.clone(), units.a.clone()), (vec![c, b], vec![b]), "the last key takes a's place");

        out.clear();
        unit_deleted(&mut units, &mut members, &mut env, b, &mut out).unwrap();
        assert_eq!((units.b.clone(), units.a.clone()), (vec![c], vec![]), "b left both lists");
        assert_eq!(members.row(b).unwrap(), None);

        let before = (units.clone(), members.map.count);
        out.clear();
        unit_deleted(&mut units, &mut members, &mut env, 0x4000_0999, &mut out).unwrap();
        unit_deleted(&mut units, &mut members, &mut env, 0, &mut out).unwrap();
        assert_eq!((units, members.map.count), before, "a key the population never held: nothing");
        assert!(out.is_empty());
    }
}
