//! The foot-placement selection: which `BoneControllerRuntime` records get their `+0x60` bit 2 each frame
//! (`FUN_00694320`, with the per-record decision in `FUN_006945C0`).
//!
//! Every frame the exe walks the `BoneControllerRuntime` pool in slot order (`0x17C0110`). For each record
//! `FUN_006945C0` either leaves the record out or lists it as a candidate with a distance key; the candidate
//! list (16 entries) is stable-insertion-sorted by key (`FUN_004E0A20`) whenever it fills and once more at the
//! end, and the first `min(count, [0x1176118])` entries get `+0x60 |= 4` (`0x6945A0`). Every exit of
//! `FUN_006945C0` clears bit 2 of its own record first (`0x6947C6`, `0x694A8D`, `0x694AAF`, `0x694ACD`), so
//! after a frame only the selected records carry it. The Foot Placement node's update (`0x744FD0`) reads the bit.
//!
//! Gate: [`a1b_foot_selection_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a1b_foot_selection_emu.py)
//! runs the exe's `FUN_006945C0` and `FUN_00694320` on `20261021_chris-jacobs-mid-mission.dmp` (149 records,
//! 46 of them the live humans) in five distance variants; `tests/foot_select_gates.rs` replays the tables.
//!
//! This module is the decision and the list, over the values the exe reads at its branch points
//! ([`RecordFacts`]). It does not own the pool or the flags byte: the caller clears bit 2 of every record it
//! passed and sets [`FLAG_FOOT_PLACEMENT`] on [`Selection::selected`]. The other outputs of `FUN_006945C0`
//! (the per-record update cadence in bits 0 and 1, `+0x54/+0x58/+0x5C/+0x6C`, the update-request list) are not
//! part of the selection and are not ported here.

/// `BoneControllerRuntime` `+0x60` bit 2: the record's Foot Placement node is enabled (`0x744FD0`: `+0x65 = 1`
/// iff the record exists with this bit set).
pub const FLAG_FOOT_PLACEMENT: u8 = 0x04;

/// `[0x1176118]` as the exe's initial data holds it (`0x1176118`: `03 00 00 00`): how many of the nearest
/// candidates are selected. `FUN_00693680` overwrites it when the config has key `0xBF7F49A0`.
pub const DEFAULT_KEEP: u32 = 3;

/// `[0x117611C]` as the exe's initial data holds it (`00 00 70 42`): a record is a candidate only when its
/// distance is below this. `FUN_00693680` overwrites it when the config has key `0x408FD0AE` (a string read
/// with `atof`; an absent string stores 0.0).
pub const DEFAULT_RANGE: f32 = 60.0;

/// `[0xDFDB5C]`: the distance a record has when the pool record at `0xDF9C90` is missing, not visible or has
/// `+0x34 == 0` (initial data `00 00 80 BF`; the constant -1.0 other code uses, never written).
pub const NO_DISTANCE: f32 = -1.0;

/// `[0xB92B58]`: the distance used instead of a record distance that is not above zero (`0x6947D9` path,
/// `0x694760`; `.rdata` `CD CC CC 3D`).
pub const MIN_DISTANCE: f32 = 0.1;

/// The candidate list holds 0x10 entries (`+0x2000` ids, `+0x2040` keys, `+0x2080` is the next list).
const LIST_ENTRIES: usize = 16;

/// `[0x1176118]` and `[0x117611C]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tunables {
    keep: usize,
    range: f32,
}

impl Tunables {
    /// The values `FUN_006945C0` and `FUN_00694320` read. At 16 candidates the exe sorts and stores `keep` as
    /// the new count; a `keep` of 16 or more would make the next candidate overwrite the key array, so the
    /// exe never runs with one: it is refused.
    pub fn new(keep: u32, range: f32) -> Result<Tunables, String> {
        if keep as usize >= LIST_ENTRIES {
            return Err(format!("foot-placement keep count {keep}: the exe's candidate list holds {LIST_ENTRIES} entries and stores `keep` as its count after a sort, so keep must be below {LIST_ENTRIES}"));
        }
        Ok(Tunables { keep: keep as usize, range })
    }
}

impl Default for Tunables {
    fn default() -> Tunables {
        Tunables { keep: DEFAULT_KEEP as usize, range: DEFAULT_RANGE }
    }
}

/// The pool-`0xDF9C90` record `FUN_006945C0` reads the distance from (`0x694705..0x69474D`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DistanceRecord {
    /// `+0x20`.
    pub flags: u8,
    /// `+0x34 != 0`.
    pub field_34_set: bool,
    /// `+0x28`.
    pub value: f32,
}

/// The values `FUN_006945C0` reads for one `BoneControllerRuntime` record, each where the exe reads it. A value
/// the exe reads only on some paths is `None` when the exe does not reach it; the decision never uses it then.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RecordFacts {
    pub entity: u32,
    /// `+0x60` on entry.
    pub flags: u8,
    /// `+0x64` (a countdown the exe decrements on the `flags & 0x10` / timer path).
    pub timer: f32,
    /// `+0x24`.
    pub controller_count: u32,
    /// `0x694668`: the entity's object has a record in the pool at `0xDF9B90` whose first word is not 0 (INFERRED:
    /// the player, who is the only record with it in the mid-mission capture).
    pub claimed: bool,
    /// `FUN_00538E00` on the pool at `0xDF8408` (read when `flags & 8`): `[result + 4]`; `None` when the result
    /// is null.
    pub animation_state: Option<u32>,
    /// For `flags & 0x20` and `controller_count == 1`: `Some(FUN_00431270(..) != 0)` when `FUN_00696F60` returned
    /// non-zero, `None` when it returned 0.
    pub vehicle_gate: Option<bool>,
    /// `[[physics actor + 0x2B4] + 0x2C] & 0x1F` (`0x6948B0`), read when the entity's physics actor reports
    /// type 1 through vtable slot `+0xE0` (`0x6948A2`); `None` otherwise.
    pub human_layer: Option<u32>,
    /// The `0xDF9C90`-pool record, `None` when the entity has none.
    pub distance: Option<DistanceRecord>,
}

/// What `FUN_006945C0` does with one record, as far as the selection is concerned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    /// Left through `0x6947C6` (`+0x60 &= 0xF8`): not listed.
    Early,
    /// Ran to the end and did not list the record.
    Unlisted,
    /// Listed with this distance key.
    Candidate(f32),
}

impl RecordFacts {
    /// The distance key `FUN_006945C0` computes (`0x6946E4`, `0x694705..0x6947D9`).
    pub fn distance_key(&self) -> f32 {
        match self.distance {
            Some(r) if r.flags & 1 != 0 && r.field_34_set => {
                if r.value <= 0.0 {
                    MIN_DISTANCE
                } else {
                    r.value
                }
            }
            _ => NO_DISTANCE,
        }
    }

    /// The decision, in the order of `FUN_006945C0` (`0x694668..0x694996`).
    pub fn outcome(&self, t: &Tunables) -> Outcome {
        // `update` is the exe's bVar2 at [esp+0x2C]; every path that sets it clears `eligible` ([esp+0x12]).
        let mut update = false;
        let mut eligible = true;
        if self.claimed {
            update = true;
            eligible = false;
        }
        if self.flags & 0x10 != 0 || (self.flags & 8 == 0 && self.timer > 0.0) {
            update = true;
            eligible = false;
        }
        let mut state_zero = false;
        if !update {
            if self.flags & 8 == 0 {
                if self.flags & 0x20 != 0 && self.controller_count == 1 && self.vehicle_gate == Some(false) {
                    return Outcome::Early;
                }
            } else if let Some(state) = self.animation_state {
                if state == 0 {
                    state_zero = true;
                } else if state == 4 {
                    update = true;
                    eligible = false;
                }
            }
        }
        let key = self.distance_key();
        if !update {
            if state_zero || self.flags & 0x40 != 0 || self.human_layer == Some(0x19) || 0.0 > key {
                eligible = false;
            }
        }
        if eligible && t.range > key {
            Outcome::Candidate(key)
        } else {
            Outcome::Unlisted
        }
    }
}

/// The candidate list at the end of the pass.
#[derive(Clone, Debug, PartialEq)]
pub struct Selection {
    list: Vec<(u32, f32)>,
    keep: usize,
}

/// The exe's stable insertion sort (`FUN_004E0A20`): ascending, equal keys keep their order.
fn insertion_sort(list: &mut [(u32, f32)]) {
    for i in 1..list.len() {
        let item = list[i];
        let mut j = i;
        while j > 0 && list[j - 1].1 > item.1 {
            list[j] = list[j - 1];
            j -= 1;
        }
        list[j] = item;
    }
}

/// `FUN_00694320` over `records` (pool slot order): the candidate list and the selection.
pub fn select(records: &[RecordFacts], t: &Tunables) -> Selection {
    let mut list: Vec<(u32, f32)> = Vec::with_capacity(LIST_ENTRIES);
    let mut sorted = true;
    for r in records {
        if let Outcome::Candidate(key) = r.outcome(t) {
            list.push((r.entity, key));
            sorted = false;
            if list.len() == LIST_ENTRIES {
                insertion_sort(&mut list);
                list.truncate(t.keep);
                sorted = true;
            }
        }
    }
    if !sorted {
        insertion_sort(&mut list);
    }
    Selection { list, keep: t.keep }
}

impl Selection {
    /// The entities that get [`FLAG_FOOT_PLACEMENT`], nearest first.
    pub fn selected(&self) -> &[(u32, f32)] {
        &self.list[..self.list.len().min(self.keep)]
    }

    /// The whole list as the exe leaves it at `ctx+0x2000` / `ctx+0x2040`.
    pub fn list(&self) -> &[(u32, f32)] {
        &self.list
    }
}
