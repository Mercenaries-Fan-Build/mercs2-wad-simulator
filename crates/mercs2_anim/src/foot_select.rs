//! The per-frame pass over every `BoneControllerRuntime` record (`FUN_00694D80` → `FUN_00694320` →
//! `FUN_006945C0`): the foot-placement selection (`+0x60` bit 2), the update cadence (`+0x60` bits 0 and 1) and the
//! list of records whose controllers update this frame.
//!
//! Every frame the exe walks the `BoneControllerRuntime` pool in slot order (`0x17C0110`). For each record
//! `FUN_006945C0` either leaves the record out or lists it as a candidate with a distance key; the candidate
//! list (16 entries) is stable-insertion-sorted by key (`FUN_004E0A20`) whenever it fills and once more at the
//! end, and the first `min(count, [0x1176118])` entries get `+0x60 |= 4` (`0x6945A0`). Every exit of
//! `FUN_006945C0` clears bit 2 of its own record first (`0x6947C6`, `0x694A8D`, `0x694AAF`, `0x694ACD`), so
//! after a frame only the selected records carry it. The Foot Placement node's update (`0x744FD0`) reads the bit.
//!
//! The same pass sets the record's update bits ([`record_pass`]): bit 0 when its controllers update this frame, bit 1
//! when they sample, from a tick counter divided by the periods of a distance band ([`LodTable`]), and queues an
//! update request with a priority. [`frame`] runs the pass over every record, sorts the requests (`0x696E50`) and lists
//! the records whose bits 0–1 are set, at most 192 of them (`0x694D80`): the records the update job `0x695B00` runs
//! for, with `dt` = their `+0x6C` accumulator, which the pass adds the frame `dt` to. [`AnimCpuCap`] is the jobs'
//! wall-clock skip. Nothing calls these yet: the per-human record and the jobs are wired with Update/Evaluate.
//!
//! Gates: [`a1b_foot_selection_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a1b_foot_selection_emu.py)
//! runs the exe's `FUN_006945C0` and `FUN_00694320` on `20261021_chris-jacobs-mid-mission.dmp` (149 records,
//! 46 of them the live humans) in five distance variants; `tests/foot_select_gates.rs` replays the tables.
//! [`a7_cadence_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a7_cadence_emu.py)
//! runs `FUN_00694D80` whole, and the jobs' skip and clock, on the same capture; `tests/cadence_gates.rs` replays them.
//!
//! [`RecordFacts`] are the values the exe reads at its branch points; the selection alone ([`select`]) is over those.

/// `BoneControllerRuntime` `+0x60` bit 2: the record's Foot Placement node is enabled (`0x744FD0`: `+0x65 = 1`
/// iff the record exists with this bit set).
pub const FLAG_FOOT_PLACEMENT: u8 = 0x04;

/// `+0x60` bit 0: the record's controllers update this frame (`0x694A36`).
pub const FLAG_UPDATE: u8 = 0x01;

/// `+0x60` bit 1: the record's controllers sample this frame (`0x694A26`).
pub const FLAG_SAMPLE: u8 = 0x02;

/// `[0x1176118]`: how many of the nearest candidates are selected. `FUN_00693680` stores it from config key
/// `0xBF7F49A0` (`LodMaxFootPins`), which the exe's baked config (`0xBAF190`) sets to 3; the mid-mission capture
/// holds 3.
pub const DEFAULT_KEEP: u32 = 3;

/// `[0x117611C]`: a record is a candidate only when its distance is below this. `FUN_00693680` stores it from config
/// key `0x408FD0AE` (`LodMaxFootPinningDistance`, a string read with `atof`; an absent string stores 0.0), which the
/// exe's baked config sets to 60; the mid-mission capture holds 60.0.
pub const DEFAULT_RANGE: f32 = 60.0;

/// `[0xDFDB5C]`: the distance a record has when the pool record at `0xDF9C90` is missing, not visible or has
/// `+0x34 == 0` (initial data `00 00 80 BF`; the constant -1.0 other code uses, never written).
pub const NO_DISTANCE: f32 = -1.0;

/// `[0xB92B58]`: the distance used instead of a record distance that is not above zero (`0x6947D9` path,
/// `0x694760`; `.rdata` `CD CC CC 3D`).
pub const MIN_DISTANCE: f32 = 0.1;

/// The candidate list holds 0x10 entries (`+0x2000` ids, `+0x2040` keys, `+0x2080` is the next list).
const LIST_ENTRIES: usize = 16;

/// The update-request list holds 0x400 `(priority, entity)` pairs (`ctx+0x0000..+0x2000`; `0x694A5A`, `0x694AF9`).
pub const REQUEST_ENTRIES: usize = 0x400;

/// `0x694EC0`: `FUN_00694D80` stops at the 0xC0th record with update bits (`cmp ecx, 0xBF`).
pub const LISTED_MAX: usize = 0xC0;

/// `[0xDFAE30]`: the capacity of the listed-record array `0xDF9F18` (192 in the exe's data and the capture).
pub const LIST_CAPACITY: usize = 192;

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

/// The head of `FUN_006945C0` (`0x694668..0x6947D9`): the early exit, or the flags its later steps start from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Head {
    Early,
    Run {
        /// `[esp+0x2C]`: the record updates this frame; every path that sets it also sets the sample flag `[esp+0x13]`
        /// and clears `eligible`.
        update: bool,
        /// `[esp+0x14]`: 1 for a claimed entity (`0x694660`), 2 for animation state 4 (`0x694788`).
        priority: i32,
        /// `[esp+0x12]`.
        eligible: bool,
        /// `bl`: `FUN_00538E00` answered a record (`0x6946D4`).
        animated: bool,
        /// `[esp+0x20]`: its state is 0 (`0x6946DC`).
        state_zero: bool,
    },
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

    fn head(&self) -> Head {
        let (mut update, mut eligible, mut priority) = (false, true, 0);
        if self.claimed {
            (update, eligible, priority) = (true, false, 1);
        }
        if self.flags & 0x10 != 0 || (self.flags & 8 == 0 && self.timer > 0.0) {
            (update, eligible) = (true, false);
        }
        let (mut animated, mut state_zero) = (false, false);
        if !update {
            if self.flags & 8 == 0 {
                if self.flags & 0x20 != 0 && self.controller_count == 1 && self.vehicle_gate == Some(false) {
                    return Head::Early;
                }
            } else if let Some(state) = self.animation_state {
                animated = true;
                if state == 0 {
                    state_zero = true;
                } else if state == 4 {
                    (update, eligible, priority) = (true, false, 2);
                }
            }
        }
        Head::Run { update, priority, eligible, animated, state_zero }
    }

    /// `[esp+0x12]` at `0x694991`: what clears it after the head, on the path where the record does not update yet
    /// (`0x6947E4..0x6948DD`).
    fn still_eligible(&self, eligible: bool, update: bool, state_zero: bool, key: f32) -> bool {
        eligible && (update || !(state_zero || self.flags & 0x40 != 0 || self.human_layer == Some(0x19) || 0.0 > key))
    }

    /// The decision, in the order of `FUN_006945C0` (`0x694668..0x694996`).
    pub fn outcome(&self, t: &Tunables) -> Outcome {
        let Head::Run { update, eligible, state_zero, .. } = self.head() else { return Outcome::Early };
        let key = self.distance_key();
        if self.still_eligible(eligible, update, state_zero, key) && t.range > key {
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

/// The candidate list `ctx+0x2000` / `ctx+0x2040` as the pass fills it (`0x6949A5..0x694A0B`), and its sort at the end
/// of `FUN_00694320` (`0x694403..0x694421`).
struct Candidates {
    list: Vec<(u32, f32)>,
    sorted: bool,
    keep: usize,
}

impl Candidates {
    fn new(t: &Tunables) -> Candidates {
        Candidates { list: Vec::with_capacity(LIST_ENTRIES), sorted: true, keep: t.keep }
    }

    fn push(&mut self, entity: u32, key: f32) {
        self.list.push((entity, key));
        self.sorted = false;
        if self.list.len() == LIST_ENTRIES {
            insertion_sort(&mut self.list);
            self.list.truncate(self.keep);
            self.sorted = true;
        }
    }

    fn finish(mut self) -> Selection {
        if !self.sorted {
            insertion_sort(&mut self.list);
        }
        Selection { list: self.list, keep: self.keep }
    }
}

/// `FUN_00694320` over `records` (pool slot order): the candidate list and the selection.
pub fn select(records: &[RecordFacts], t: &Tunables) -> Selection {
    let mut list = Candidates::new(t);
    for r in records {
        if let Outcome::Candidate(key) = r.outcome(t) {
            list.push(r.entity, key);
        }
    }
    list.finish()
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

/// One row of a LOD class: the class's distance band up to `distance`, and its two periods in ticks (`0x6948F0`,
/// `0x694920`, `0x694938`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LodRow {
    pub distance: f32,
    /// `+4`: the period of bit 0.
    pub update_ticks: u32,
    /// `+8`: the period of bit 1.
    pub sample_ticks: u32,
}

/// The rows of a LOD class (`0x3C` bytes, five rows of 12).
pub const LOD_ROWS: usize = 5;

/// The LOD classes, in table order (`0xEDC8D8`, one per name hash at `0xB984F8`, filled by `FUN_00694BD0` from
/// `FUN_00693680`): `LodDefault`, `LodPassenger`, `LodDriver`, `LodGunner`, `LodRiderEnterExit`, `LodRagdoll`.
pub const LOD_CLASSES: usize = 6;

/// `LodPassenger`: the class `0x694855` picks when the rider record's word has neither bit 3 nor bit 0, bit 1 clear.
pub const CLASS_PASSENGER: usize = 1;
/// `LodDriver`: the rider record's word has bit 0 (`0x694849`).
pub const CLASS_DRIVER: usize = 2;
/// `LodRiderEnterExit`: the enter/exit animation state is neither 0 nor 4 (`0x694869`).
pub const CLASS_RIDER_ENTER_EXIT: usize = 4;
/// `LodRagdoll`: `+0x60 & 0x40` (`0x694874`).
pub const CLASS_RAGDOLL: usize = 5;

/// The LOD table `0xEDC8D8` (`[class][row]`). Row 0 is the band for a negative distance (an entity outside the view);
/// rows 1–4 are searched in order for the first whose distance is not below the record's (`0x6948F0`).
#[derive(Clone, Debug, PartialEq)]
pub struct LodTable {
    rows: [[LodRow; LOD_ROWS]; LOD_CLASSES],
}

impl LodTable {
    pub fn new(rows: [[LodRow; LOD_ROWS]; LOD_CLASSES]) -> LodTable {
        LodTable { rows }
    }

    /// The table as `FUN_00694BD0` builds it from the `[animation]` section of the exe's baked config (`0xBAF190`:
    /// `LodDefault -1 30 30` / `25 1 1` / `60 2 2` / `80 3 3` / `1000 30 30`, …): each line a row, a negative distance
    /// in row 0, the row after the last line's given distance `FLT_MAX` (`[0xBEA9AC]`, `0x694CB5`), rows past it 0.
    /// The mid-mission capture holds exactly these values. The port reads no startup config, so it holds the values
    /// the shipped config gives.
    pub fn shipped() -> LodTable {
        let r = |distance: f32, ticks: u32| LodRow { distance, update_ticks: ticks, sample_ticks: ticks };
        let zero = LodRow { distance: 0.0, update_ticks: 0, sample_ticks: 0 };
        let out = r(-1.0, 30);
        let far = r(f32::MAX, 30);
        LodTable::new([
            [out, r(25.0, 1), r(60.0, 2), r(80.0, 3), far],
            [out, r(5.0, 1), r(10.0, 2), far, zero],
            [out, r(5.0, 1), r(10.0, 2), r(20.0, 4), far],
            [out, r(15.0, 1), r(30.0, 2), r(60.0, 4), far],
            [out, r(60.0, 1), r(100.0, 2), far, zero],
            [out, r(60.0, 1), r(100.0, 2), far, zero],
        ])
    }

    /// The row the pass reads for `key` in `class` (`0x6948C1..0x694904`): row 0 when `0 > key`; else the first of
    /// rows 1–4 whose distance is not below `key`; when none is (a NaN or larger key), the exe's pointer runs one row
    /// past the class, into the next class's row 0. Past the last class it reads `0xEDCA40`, zero periods, and the
    /// divide at `0x694920` faults: an error.
    fn row(&self, class: usize, key: f32) -> Result<LodRow, String> {
        if 0.0 > key {
            return Ok(self.rows[class][0]);
        }
        match self.rows[class][1..].iter().find(|row| row.distance >= key) {
            Some(row) => Ok(*row),
            None if class + 1 < LOD_CLASSES => Ok(self.rows[class + 1][0]),
            None => Err(format!(
                "0x694920: LOD class {class}'s rows end below the distance {key} (bits 0x{:08X}): retail reads the row at 0xEDCA40 past the table, whose period is 0, and divides by it",
                key.to_bits()
            )),
        }
    }
}

/// The values `FUN_00694D80`'s pass reads outside the configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct CadenceConfig {
    pub lod: LodTable,
    /// `[0xD050F4]`: ticks are simulation frames (`LodTickFormat 1`; with 0 the tick count adds 0, `0x694906`).
    pub frame_ticks: bool,
}

impl CadenceConfig {
    /// `LodTickFormat 1` and [`LodTable::shipped`], the values the exe's baked config gives (`FUN_00693680`; the
    /// mid-mission capture holds them).
    pub fn shipped() -> CadenceConfig {
        CadenceConfig { lod: LodTable::shipped(), frame_ticks: true }
    }
}

/// The `BoneControllerRuntime` record's bytes the pass reads and writes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CadenceRecord {
    pub entity: u32,
    /// `+0x24`.
    pub controller_count: u32,
    /// `+0x49`: set by the idx42 build (`0x689E6E`); forces bit 0 with priority 1 (`0x69497C`).
    pub rebuilt: bool,
    /// `+0x4C`: 1 hands `+0x70` to the record of the entity the RTHuman record links (`0x694E72`); 2 on that record.
    pub handoff: u32,
    /// `+0x54`: the tick count over the update period last seen.
    pub update_tick: u32,
    /// `+0x58`: the tick count over the sample period last seen.
    pub sample_tick: u32,
    /// `+0x5C`: frames with update bits since the update job last ran (it zeroes it, `0x695BA7`).
    pub pending: i32,
    /// `+0x60`.
    pub flags: u8,
    /// `+0x64`.
    pub timer: f32,
    /// `+0x68`: the record's tick offset.
    pub phase: u32,
    /// `+0x6C`: the time the update job hands the controllers as `dt` (`0x695B89`), then zeroes.
    pub accumulated: f32,
    /// `+0x70`, as bits (`fld` / `fstp` copies it, `0x694EA7`).
    pub handoff_value: u32,
}

/// What the pass reads of the world for one record, besides the record's own bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RecordReads {
    /// [`RecordFacts::claimed`].
    pub claimed: bool,
    /// [`RecordFacts::animation_state`].
    pub animation_state: Option<u32>,
    /// [`RecordFacts::vehicle_gate`].
    pub vehicle_gate: Option<bool>,
    /// [`RecordFacts::human_layer`].
    pub human_layer: Option<u32>,
    /// [`RecordFacts::distance`].
    pub distance: Option<DistanceRecord>,
    /// The first word of the entity's record in container `0x17BD808`, reached through its pool-`0xDF8458` record
    /// (`0x6947F5..0x69482E`); read when the animation state is 0. `None` when there is none. Its bits pick the class
    /// (`LodDriver`, `LodPassenger`, `LodGunner`): INFERRED to be the rider's seat record from the class names.
    pub rider_word: Option<u32>,
    /// The RTHuman record's (container `0x17BF9C8`) `+0x40` when its `+0x3C` has bit `0x400` (`0x694E88..0x694E90`).
    pub handoff_to: Option<u32>,
    /// The entity's position (`0x665AF0`), read in the briefing pass only.
    pub position: Option<[f32; 3]>,
}

impl RecordReads {
    fn facts(&self, r: &CadenceRecord) -> RecordFacts {
        RecordFacts {
            entity: r.entity,
            flags: r.flags,
            timer: r.timer,
            controller_count: r.controller_count,
            claimed: self.claimed,
            animation_state: self.animation_state,
            vehicle_gate: self.vehicle_gate,
            human_layer: self.human_layer,
            distance: self.distance,
        }
    }
}

/// `cvttss2si`: truncation toward zero, `0x80000000` for NaN and anything out of the `i32` range.
fn cvttss2si(x: f32) -> i32 {
    if x.is_nan() || x >= 2_147_483_648.0 || x < -2_147_483_648.0 {
        i32::MIN
    } else {
        x as i32
    }
}

/// The request list `ctx+0` (`(priority, entity)` pairs) and the candidate list, as `FUN_00694320` fills them.
struct PassLists {
    requests: Vec<(i32, u32)>,
    candidates: Candidates,
}

impl PassLists {
    fn request(&mut self, priority: i32, entity: u32) {
        if self.requests.len() < REQUEST_ENTRIES {
            self.requests.push((priority, entity));
        }
    }
}

/// `FUN_006945C0(dt, entity, record, ctx)` on one record, whose world reads are `reads`, with `ticks` the tick count
/// (`[[0x1175CDC]+0x38]`, the simulation frame, when [`CadenceConfig::frame_ticks`]).
fn record_pass(
    rec: &mut CadenceRecord,
    reads: &RecordReads,
    dt: f32,
    ticks: u32,
    cfg: &CadenceConfig,
    t: &Tunables,
    lists: &mut PassLists,
) -> Result<(), String> {
    let facts = reads.facts(rec);
    let (head_update, mut priority, eligible, animated, state_zero) = match facts.head() {
        Head::Early => {
            rec.flags &= 0xF8;
            return Ok(());
        }
        Head::Run { update, priority, eligible, animated, state_zero } => (update, priority, eligible, animated, state_zero),
    };
    let (mut update, mut sample) = (head_update, head_update);
    // 0x694684..0x6946A3: the countdown runs down on the path that forces the update
    if (rec.flags & 0x10 != 0 || (rec.flags & 8 == 0 && rec.timer > 0.0)) && rec.timer > 0.0 {
        rec.timer -= dt;
    }
    let key = facts.distance_key();
    if !update {
        let mut class = 0;
        if animated {
            class = if state_zero {
                match reads.rider_word {
                    None => 0,
                    Some(w) if w & 8 != 0 => 0,
                    Some(w) if w & 1 != 0 => CLASS_DRIVER,
                    Some(w) => ((w & 2) | 1) as usize,
                }
            } else {
                CLASS_RIDER_ENTER_EXIT
            };
        }
        if rec.flags & 0x40 != 0 {
            class = CLASS_RAGDOLL;
        }
        let row = cfg.lod.row(class, key).map_err(|e| format!("{e} (entity 0x{:08X})", rec.entity))?;
        let base = rec.phase.wrapping_add(if cfg.frame_ticks { ticks } else { 0 });
        let q = base.checked_div(row.update_ticks).ok_or_else(|| format!("0x694920: entity 0x{:08X}: LOD class {class} row period 0", rec.entity))?;
        if q != rec.update_tick {
            rec.update_tick = q;
            update = true;
        }
        let q = base.checked_div(row.sample_ticks).ok_or_else(|| format!("0x694938: entity 0x{:08X}: LOD class {class} row period 0", rec.entity))?;
        if q != rec.sample_tick {
            rec.sample_tick = q;
            sample = true;
        }
        // 0x694948..0x694977: a record with a distance that did not tick updates anyway, at a lower priority
        if !update && key > 0.0 && priority == 0 && class != CLASS_DRIVER && class != CLASS_PASSENGER {
            priority = cvttss2si(key).wrapping_add(500);
            (update, sample) = (true, true);
        }
        if rec.rebuilt {
            update = true;
            priority = 1;
        }
    }
    // 0x694991: the ticks above set the update flags only; `eligible` is what the head and its checks left
    if facts.still_eligible(eligible, head_update, state_zero, key) && t.range > key {
        lists.candidates.push(rec.entity, key);
    }
    rec.flags = (rec.flags & 0xFC) | (u8::from(sample) << 1) | u8::from(update);
    if update || sample {
        rec.pending = rec.pending.wrapping_add(1);
    }
    if rec.pending > 0 || priority != 0 {
        let p = if priority != 0 {
            priority
        } else if key > 0.0 {
            cvttss2si(key).wrapping_add(10)
        } else {
            1000
        };
        lists.request(p, rec.entity);
    }
    rec.flags &= !FLAG_FOOT_PLACEMENT;
    Ok(())
}

/// `[0xBEAF40]`: the squared distance of a record whose position (or the briefing anchor) is not answered (1.0e6).
pub const BRIEFING_FAR: f32 = 1_000_000.0;

/// `FUN_00694AE0` on one record, run instead of [`record_pass`] while `[0x117605E]` is set (`Animation.SetUseBriefingLOD`,
/// `0x5AE119`): bits 0 and 1 set, bit 2 clear, and a request whose priority is the truncated squared distance to the
/// briefing anchor (`[[0xDFC2F8]+0xEB8]`'s row `+0x40`), `((Δz² + Δy²) + Δx²)` in single precision.
fn briefing_pass(rec: &mut CadenceRecord, reads: &RecordReads, anchor: Option<[f32; 3]>, lists: &mut PassLists) {
    rec.flags = (rec.flags & !FLAG_FOOT_PLACEMENT) | FLAG_UPDATE | FLAG_SAMPLE;
    if lists.requests.len() >= REQUEST_ENTRIES {
        return;
    }
    let d2 = match (anchor, reads.position) {
        (Some(q), Some(p)) => {
            let (dx, dy, dz) = (p[0] - q[0], p[1] - q[1], p[2] - q[2]);
            dz * dz + dy * dy + dx * dx
        }
        _ => BRIEFING_FAR,
    };
    lists.request(cvttss2si(d2), rec.entity);
}

/// The request sort `0x696E50` (its body runs from `[0x2458E9C]`, a SecuROM-moved copy, capture `0x2476B60`): an
/// iterative quicksort on the signed priorities, the pivot the middle element `(lo + hi) >> 1`, Hoare partitioning; the
/// left part is pushed before the right, so the right part is sorted first. Not stable: equal priorities come out in the
/// order its swaps leave them.
pub fn sort_requests(a: &mut [(i32, u32)]) {
    if a.len() <= 1 {
        return;
    }
    let mut stack: Vec<(isize, isize)> = vec![(0, a.len() as isize - 1)];
    while let Some((lo, hi)) = stack.pop() {
        let pivot = a[((lo + hi) >> 1) as usize].0;
        let (mut i, mut j) = (lo, hi);
        if lo <= hi {
            loop {
                while a[i as usize].0 < pivot {
                    i += 1;
                }
                while a[j as usize].0 > pivot {
                    j -= 1;
                }
                if i > j {
                    break;
                }
                a.swap(i as usize, j as usize);
                i += 1;
                j -= 1;
                if i > j {
                    break;
                }
            }
        }
        // pushed left then right (0x2476C3F, 0x2476C51); the stack pops the right part first
        let mut push = Vec::with_capacity(2);
        if lo < j {
            push.push((lo, j));
        }
        if i < hi {
            push.push((i, hi));
        }
        stack.extend(push);
    }
}

/// What the briefing mode reads (`[0x117605E]` set, `Animation.SetUseBriefingLOD`): the anchor position, `None` when
/// `[[0xDFC2F8]+0xEB8]` holds no table.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Briefing {
    pub anchor: Option<[f32; 3]>,
}

/// One frame of `FUN_00694D80`'s pass, as it leaves the request and candidate lists and the listed records.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// The update requests, sorted (`ctx+0`).
    pub requests: Vec<(i32, u32)>,
    pub selection: Selection,
    /// The entities listed into `0xDF9F18`, in order: the records the update job runs for this frame.
    pub listed: Vec<u32>,
}

/// `FUN_00694D80(dt)` over `records` (the pool in slot order) and their world reads `reads`, with `ticks` the frame
/// count `[[0x1175CDC]+0x38]` and `briefing` the briefing mode:
///
/// - when `dt > 0` (`0x694DD1`), `FUN_00694320`: per record, `+0x6C += dt` (`0x694392`) then [`record_pass`] (or the
///   briefing pass); the request sort; the candidate sort; bit 2 on the first `min(count, keep)` candidates;
/// - the walk of the sorted requests (`0x694E02..0x694F6A`): a record with bits 0–1 hands `+0x70` on when `+0x4C` is 1
///   ([`RecordReads::handoff_to`]), then is listed, until the 0xC0th.
///
/// Not ported: the event drain `0x694070` at its head (a SecuROM-moved body that walks seven component-event queues,
/// all empty in the mid-mission capture, where it changes no record; the gate runs it); the list entries' pointer
/// words (`+8` the controllers' Result root and `+0x10` their `+0x20`, written by controller slot 1 `0x68A840`; `+0xC`
/// from the record's cached model handle `0x4350E0`), which the jobs read and the port reaches through the record. An
/// entity with a request and no record is an error (retail dereferences null at `0x694E66`).
pub fn frame(
    records: &mut [CadenceRecord],
    reads: &[RecordReads],
    dt: f32,
    ticks: u32,
    briefing: Option<Briefing>,
    cfg: &CadenceConfig,
    t: &Tunables,
) -> Result<Frame, String> {
    if records.len() != reads.len() {
        return Err(format!("{} records and {} reads", records.len(), reads.len()));
    }
    let index = |records: &[CadenceRecord], entity: u32| records.iter().position(|r| r.entity == entity);
    let mut lists = PassLists { requests: Vec::new(), candidates: Candidates::new(t) };
    let selection = if dt > 0.0 {
        for (rec, rd) in records.iter_mut().zip(reads) {
            rec.accumulated += dt;
            match briefing {
                None => record_pass(rec, rd, dt, ticks, cfg, t, &mut lists)?,
                Some(b) => briefing_pass(rec, rd, b.anchor, &mut lists),
            }
        }
        sort_requests(&mut lists.requests);
        let selection = lists.candidates.finish();
        for &(entity, _) in selection.selected() {
            let i = index(records, entity).ok_or_else(|| format!("0x69459F: selected entity 0x{entity:08X} has no BoneControllerRuntime record"))?;
            records[i].flags |= FLAG_FOOT_PLACEMENT;
        }
        selection
    } else {
        lists.candidates.finish()
    };
    let mut listed = Vec::new();
    let mut counted = 0usize;
    for &(_, entity) in &lists.requests {
        let i = index(records, entity).ok_or_else(|| format!("0x694E66: requested entity 0x{entity:08X} has no BoneControllerRuntime record (retail reads through null)"))?;
        if records[i].flags & (FLAG_UPDATE | FLAG_SAMPLE) == 0 {
            continue;
        }
        if records[i].handoff == 1 {
            if let Some(j) = reads[i].handoff_to.and_then(|to| index(records, to)) {
                records[j].handoff = 2;
                records[j].handoff_value = x87_copy(records[i].handoff_value);
            }
            records[i].handoff = 0;
        }
        if counted == LISTED_MAX - 1 {
            break;
        }
        counted += 1;
        if listed.len() < LIST_CAPACITY {
            listed.push(entity);
        }
    }
    Ok(Frame { requests: lists.requests, selection, listed })
}

/// An `f32` through `fld` / `fstp`: a signalling NaN comes out quiet; every other value is unchanged.
fn x87_copy(bits: u32) -> u32 {
    if bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 {
        bits | 0x0040_0000
    } else {
        bits
    }
}

/// The update and evaluate jobs' wall-clock skip (`0x695B19..0x695B31`, `0x695D2B..0x695D4A`): on the main thread
/// (the game's thread index 0), with the cap on, a job that starts after its budget is spent returns without running.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimCpuCap {
    /// `[0x117605F]`, config key `0x5C17DBB7` (`AnimCpuCapEnabled`, `0x4C36D2`: the int `!= 0`).
    pub enabled: bool,
    /// `[0xD05F34]`, `AnimCpuCapUpdatePhaseMilliseconds`.
    pub update_ms: f32,
    /// `[0xD071FC]`, config key `0xA7D3FA58` (`AnimCpuCapTotalMilliseconds`).
    pub total_ms: f32,
}

impl AnimCpuCap {
    /// `AnimCpuCapEnabled 0`, `1.0`, `4.0`: the exe's baked config (`0xBAF190`, `[pcwin]`), as the mid-mission
    /// capture holds them. The port reads no startup config, so it holds the values the shipped config gives.
    pub fn shipped() -> AnimCpuCap {
        AnimCpuCap { enabled: false, update_ms: 1.0, total_ms: 4.0 }
    }

    /// `0x695B00`: the update job skips when `update_spent` (`[0xEDC8A8]`) is not below the update budget
    /// (`comiss` / `jae`: a NaN does not skip).
    pub fn update_skips(&self, main_thread: bool, update_spent: f32) -> bool {
        main_thread && self.enabled && update_spent >= self.update_ms
    }

    /// `0x695D10`: the evaluate job skips when `evaluate_spent + update_spent` (`[0xEDC6FC] + [0xEDC8A8]`, single
    /// precision) is not below the total budget.
    pub fn evaluate_skips(&self, main_thread: bool, update_spent: f32, evaluate_spent: f32) -> bool {
        main_thread && self.enabled && evaluate_spent + update_spent >= self.total_ms
    }
}

/// `[0xB984AC]`: the most milliseconds [`elapsed_ms`] answers.
pub const ELAPSED_CAP_MS: f32 = 50.0;

/// `0x694CD0`: the milliseconds between the performance-counter values `start` (`[0xEDC8B0]`) and `now`, at
/// `frequency` (`[0x17D40C0]`): `(now − start) · 1000 / frequency` in the main thread's 53-bit x87 precision, stored to
/// single precision; above [`ELAPSED_CAP_MS`] (compared before the store) the answer is the cap. The difference and the
/// frequency are unsigned 64-bit (each `fild`ed as its low 63 bits plus `2⁶³` for the top bit, `0x694CE6..0x694D4B`),
/// so a counter that went back reads as a huge difference: the cap. An error for a frequency of 2⁵³ or more, which
/// double precision does not hold exactly as `fild` does.
pub fn elapsed_ms(start: u64, now: u64, frequency: u64) -> Result<f32, String> {
    if frequency >= 1 << 53 {
        return Err(format!("0x694CD0: counter frequency {frequency} is beyond 2^53"));
    }
    let ticks_ms = (u128::from(now.wrapping_sub(start)) * 1000) as f64;
    let ms = ticks_ms / frequency as f64;
    Ok(if ms > f64::from(ELAPSED_CAP_MS) { ELAPSED_CAP_MS } else { ms as f32 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(entity: u32) -> CadenceRecord {
        CadenceRecord {
            entity,
            controller_count: 1,
            rebuilt: false,
            handoff: 0,
            update_tick: 0,
            sample_tick: 0,
            pending: 0,
            flags: 0,
            timer: 0.0,
            phase: 0,
            accumulated: 0.0,
            handoff_value: 0,
        }
    }

    fn seen(d: f32) -> RecordReads {
        RecordReads {
            claimed: false,
            animation_state: None,
            vehicle_gate: None,
            human_layer: None,
            distance: Some(DistanceRecord { flags: 1, field_34_set: true, value: d }),
            rider_word: None,
            handoff_to: None,
            position: None,
        }
    }

    /// A record that does not tick updates anyway with a distance (priority `trunc(d) + 500`); without one it waits
    /// for its period; dt ≤ 0 runs no pass; `+0x6C` collects dt.
    #[test]
    fn the_cadence_forces_seen_records_and_waits_on_unseen_ones() {
        let cfg = CadenceConfig::shipped();
        let t = Tunables::default();
        let mut recs = [record(1), record(2)];
        let unseen = RecordReads { distance: None, ..seen(0.0) };
        let reads = [seen(70.5), unseen];
        // frame 0: both ticks equal the records' (0): record 1 is forced, record 2 waits
        let f = frame(&mut recs, &reads, 0.5, 0, None, &cfg, &t).unwrap();
        assert_eq!(f.requests, vec![(570, 1)]);
        assert_eq!(f.listed, vec![1]);
        assert_eq!((recs[0].flags & 3, recs[1].flags & 3, recs[0].pending, recs[1].pending), (3, 0, 1, 0));
        // frame 30: the out-of-view row's period (30) ticks for record 2: priority 1000 (no distance)
        let f = frame(&mut recs, &reads, 0.5, 30, None, &cfg, &t).unwrap();
        assert_eq!(f.requests, vec![(80, 1), (1000, 2)], "record 1 ticked in its 80 m row (period 3): trunc(70.5) + 10");
        assert_eq!((recs[1].update_tick, recs[1].sample_tick, recs[1].flags & 3), (1, 1, 3));
        assert_eq!(recs[0].accumulated, 1.0);
        let before = recs;
        let f = frame(&mut recs, &reads, 0.0, 31, None, &cfg, &t).unwrap();
        assert!(f.requests.is_empty() && f.listed.is_empty());
        assert_eq!(recs, before, "dt 0 runs no pass");
    }

    /// The divide past the table (`0x694920`): a NaN distance in the last class runs off the table.
    #[test]
    fn a_nan_distance_in_the_ragdoll_class_is_the_exes_divide_by_zero() {
        let lod = LodTable::shipped();
        assert_eq!(lod.row(0, f32::NAN).unwrap(), LodTable::shipped().rows[1][0], "one row past the class: the next class's row 0");
        assert!(lod.row(CLASS_RAGDOLL, f32::NAN).unwrap_err().starts_with("0x694920:"));
        assert_eq!(lod.row(CLASS_RAGDOLL, -1.0).unwrap().update_ticks, 30);
    }

    /// `cvttss2si` saturates to `0x80000000`, as the priorities need.
    #[test]
    fn priorities_truncate_as_cvttss2si() {
        assert_eq!(cvttss2si(70.9), 70);
        assert_eq!(cvttss2si(-0.5), 0);
        assert_eq!(cvttss2si(f32::MAX), i32::MIN);
        assert_eq!(cvttss2si(f32::NAN), i32::MIN);
    }

    /// The cap skips only on the main thread with the cap on; a NaN never skips.
    #[test]
    fn the_cpu_cap_skips_only_when_enabled_on_the_main_thread() {
        let off = AnimCpuCap::shipped();
        assert!(!off.update_skips(true, 99.0) && !off.evaluate_skips(true, 99.0, 99.0));
        let on = AnimCpuCap { enabled: true, ..off };
        assert!(on.update_skips(true, 1.0) && !on.update_skips(true, 0.999) && !on.update_skips(false, 9.0) && !on.update_skips(true, f32::NAN));
        assert!(on.evaluate_skips(true, 2.0, 2.0) && !on.evaluate_skips(true, 2.0, 1.5));
        assert_eq!(elapsed_ms(0, 10_000, 10_000_000).unwrap(), 1.0);
        assert_eq!(elapsed_ms(0, 600_000, 10_000_000).unwrap(), ELAPSED_CAP_MS);
        assert_eq!(elapsed_ms(100, 0, 10_000_000).unwrap(), ELAPSED_CAP_MS, "a counter that went back is a huge unsigned difference");
    }
}
