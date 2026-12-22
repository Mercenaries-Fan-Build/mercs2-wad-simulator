//! The AI manager's drop-zone queue and its search (PC v1.0): where a support drop or a landing can go near a point.
//!
//! The queue lives at `B = [0x1175E54] + 0x40C8` (`0x014AAAD8`): the active slot list (`+0x000`), 32 records of `0x50`
//! bytes (`+0x080`), the callback pairs (`+0xA80`), the timeouts (`+0xB80`), the count (`+0xC00`) and the serial
//! (`+0xC04`). `Ai.TestDropZone` (`0x5A9B90`) and the pilot's `HeliLand` (`0x549170`) add to it; the AI manager
//! (`0x58E660`) runs it once a frame ([`run`], `0x567890`), one search step (`0x566B80`) per request.
//!
//! The search, per request: the ground under the point (`0x566A40`); then a 3×3 grid of heights, one cell apart
//! (InnerRadius), walked in a square spiral, one row or column of three new samples (`0x414AA0`) a step. Each step
//! the grid is tested: level within InnerHeightTolerance, then a cylinder dropped from above clear (`0x5675E0`) and a
//! box of statics around it that are trees passed over. State 5 is found, 6 is not; the answer goes to the
//! callback as `(found, x, y, z)`.

use mercs2_core::x86::cvttss2si;

/// The queue's records (`cmp ecx, 0x20` at `0x567749`).
pub const SLOTS: usize = 32;
/// `f32 [0xB977D0]`: a record's timeout as `0x567740` sets it (`0x567796`).
const TIMEOUT: f32 = 30.0;
/// `f32 [0xB9B664]`: what `0x567850` sets a record's timeout to.
const KEEP_ALIVE: f32 = 1.0;
/// `f32 [0xBA8990]`: the grid's first row is this many InnerRadius past the point (`0x566A1B`).
const ORIGIN_STEPS: f32 = 3.0;
/// The layer mask every ray and cast of the search carries (`0x566ACF`, `0x566F9D`, `0x567674`).
pub const LAYERS: u32 = 0x502D_BF6E;
/// `f32 [0xDFDDC8]` and `[0xBEAAF4]`: the ground ray's top and bottom (`0x566A54`, `0x566A9A`).
const RAY_TOP: f32 = 1000.0;
const RAY_BOTTOM: f32 = -1000.0;
/// `f32 [0xBEB658]`: the ground with nothing under the point (`0x566A4C`).
const NO_GROUND: f32 = -10000.0;
/// `f32 [0xB9C174]` and `[0xB9B980]`: a cell ray starts this far over the search height and ends `SPAN` below its
/// start (`0x566F78`, `0x566F89`); the ground helper takes `RISE` off a hit (`0x566B12`).
const RISE: f32 = 10.0;
const SPAN: f32 = 20.0;
/// `f32 [0xB92874]`: the most the point may stand off the ground (`0x566BF2`), and the cell step factor.
const TWO: f32 = 2.0;
/// `f32 [0xB92B58]`, `[0xBEAB24]` and `[0xBEAC94]`: a cell holds `trunc((h − y) · 0.1 · 128)` as a signed byte and
/// reads back `y + c · (1/128) · 10` (`0x567014`, `0x56701C`, `0x567076`).
const CELL_ENCODE: f32 = 0.1;
const CELL_SCALE: f32 = 128.0;
const CELL_DECODE: f32 = 0.007_812_5;
/// The byte of a cell whose ray met nothing (`0x567060`), and the floor a met cell is clamped to (`0x56704A`).
const NO_SAMPLE: i8 = -127;
const CELL_FLOOR: i32 = -126;
/// `f32 [0xB9B664]`: a rejected grid lifts the candidate this far over the search height (`0x567207`).
const REJECT_LIFT: f32 = 1.0;
/// The ignore list's capacity (`0x5671BF`, `0x56740E`).
const IGNORE_CAP: usize = 0x40;
/// What a static's vtable `+0xE0` answers (`0x567426`), and the `Label` value that lets the casts pass it
/// (`0x5674F9`): `pandemic_hash_m2("tree")`.
const STATIC_KIND: i32 = 6;
pub const TREE_LABEL: u32 = 0x7124_6D6D;

/// The source block `0x567740` copies into a record (`0x5669B0`), as the binding (`0x5A9D7E`) and `HeliLand`
/// (`0x549363`) build it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DropZoneAsk {
    /// `+0x00` Location.
    pub location: [f32; 3],
    pub search_radius: f32,
    pub inner_radius: f32,
    pub outer_radius: f32,
    pub inner_tolerance: f32,
    pub outer_tolerance: f32,
    pub height_max: f32,
    /// `+0x24`: an object the rays and casts pass over (0 from the binding, the helicopter from `HeliLand`).
    pub key: u32,
    /// `+0x28`: a second object the rays pass over (the binding's is unwritten stack: retail-defect catalog 112).
    pub key2: u32,
    pub water: bool,
    pub no_height_restriction: bool,
}

/// A record (`R = B + 0x80 + 0x50·slot`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DropZoneRecord {
    pub ask: DropZoneAsk,
    /// `+0x04` after the first step: the ground there ([`ground`]); the search's height from then on.
    pub height: f32,
    /// `+0x30`
    pub serial: u32,
    /// `+0x34` / `+0x38` / `+0x3C`: the grid's centre, and the candidate's height.
    pub at: [f32; 3],
    /// `+0x40`: the 3×3 grid, row-major, rows along z (row 0 the lowest z), columns along x.
    pub cells: [i8; 9],
    /// `+0x49`, `+0x4A`
    pub phase: u8,
    pub ring: u8,
    /// `+0x4C`: 0 the start, 1 to 4 the spiral's legs (−z, +x, +z, −x), 5 found, 6 not found.
    pub state: i32,
}

/// What the search asks of the world.
pub trait DropZoneWorld {
    /// `0x4157C0` with mask [`LAYERS`], not any-hit, the game collector holding `ignore`: the height of the hit point.
    fn ray(&mut self, from: [f32; 3], to: [f32; 3], ignore: &[u32]) -> Result<Option<f32>, String>;
    /// `0x414AA0` with three rays of mask [`LAYERS`], each collector holding `ignore`: each hit point's height.
    fn rays(&mut self, rays: &[([f32; 3], [f32; 3]); 3], ignore: &[u32]) -> Result<[Option<f32>; 3], String>;
    /// `0x481710` on the watermap `[0xD6AF84]`: the still water's height at (x, z); `None` for dry cells, or no map.
    fn water(&mut self, x: f32, z: f32) -> Option<f32>;
    /// `0x5675E0(radius, drop)`: whether a cylinder of `radius` stood at `bottom` meets anything that is not in
    /// `ignore` on its way `drop` metres down.
    fn probe(&mut self, bottom: [f32; 3], radius: f32, drop: f32, ignore: &[u32]) -> Result<bool, String>;
    /// `0x404160`: the objects whose boxes meet `lo`..`hi`, with the kind each one's vtable `+0xE0` answers.
    fn objects_in_box(&mut self, lo: [f32; 3], hi: [f32; 3]) -> Result<Vec<(u32, i32)>, String>;
    /// `0x6499F0` over the `Label` relation (`0xDF8108`): whether `guid` holds `label`.
    fn has_label(&mut self, guid: u32, label: u32) -> Result<bool, String>;
    /// `0x62E620`'s walk (`0x24723A0`): the objects linked under `guid` that have a physics owner, in the
    /// relation's order.
    fn linked(&mut self, guid: u32) -> Result<Vec<u32>, String>;
}

/// The queue.
#[derive(Clone, Debug)]
pub struct DropZoneQueue {
    list: [usize; SLOTS + 1],
    count: usize,
    records: [DropZoneRecord; SLOTS],
    callbacks: [(i32, i32); SLOTS],
    timeouts: [f32; SLOTS],
    serial: u32,
}

impl Default for DropZoneQueue {
    fn default() -> Self {
        DropZoneQueue { list: [0; SLOTS + 1], count: 0, records: [DropZoneRecord::default(); SLOTS], callbacks: [(0, 0); SLOTS], timeouts: [0.0; SLOTS], serial: 0 }
    }
}

/// What one pass of [`run`]'s loop did with list position `j`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Entry {
    /// The request goes on, or it waits out its timeout: the next position.
    Next,
    /// A request without a callback whose timeout ran out: taken off, the same position again.
    Expired,
    /// A request ended with a callback: the callback is called, then the request is taken off.
    Answer { callback: (i32, i32), found: bool, at: [f32; 3] },
}

impl DropZoneQueue {
    /// `[B + 0xC00]`
    pub fn count(&self) -> usize {
        self.count
    }

    /// The record of list position `j`.
    pub fn at_position(&self, j: usize) -> Option<&DropZoneRecord> {
        (j < self.count).then(|| &self.records[self.list[j]])
    }

    /// `0x567740`: the request in the first free slot (the lowest one the list does not hold, `0x567751`–`0x5677C4`),
    /// its callback pair and a timeout of 30 s; the new serial. 0 when 32 are queued.
    pub fn add(&mut self, ask: &DropZoneAsk, callback: (i32, i32)) -> u32 {
        if self.count >= SLOTS {
            return 0;
        }
        let Some(slot) = (0..SLOTS).find(|s| !self.list[..self.count].contains(s)) else { return 0 };
        self.list[self.count] = slot;
        self.serial = self.serial.wrapping_add(1);
        self.count += 1;
        self.records[slot] = record_set(ask, self.serial);
        self.callbacks[slot] = callback;
        self.timeouts[slot] = TIMEOUT;
        self.serial
    }

    /// `0x5677D0`: the request of `serial` off the list. Its record, callback and timeout stay as they were.
    pub fn remove(&mut self, serial: u32) -> bool {
        let Some(j) = (0..self.count).find(|&j| self.records[self.list[j]].serial == serial) else { return false };
        self.remove_at(j);
        true
    }

    /// `0x567820` → `0x416740`: the record of `serial`. It walks the records `0..count` by slot, not the list
    /// (`0x416752`), so it finds a request only in a slot below the count.
    pub fn find(&self, serial: u32) -> Option<&DropZoneRecord> {
        self.records[..self.count].iter().find(|r| r.serial == serial)
    }

    /// `0x567850`: every listed request of `serial` gets a timeout of 1 s.
    pub fn keep_alive(&mut self, serial: u32) {
        for j in 0..self.count {
            let s = self.list[j];
            if self.records[s].serial == serial {
                self.timeouts[s] = KEEP_ALIVE;
            }
        }
    }

    /// A test's end of the search of `serial`: its state and place.
    #[cfg(test)]
    pub(crate) fn settle(&mut self, serial: u32, state: i32, at: [f32; 3]) {
        let r = self.records.iter_mut().find(|r| r.serial == serial).unwrap_or_else(|| panic!("no record {serial}"));
        (r.state, r.at) = (state, at);
    }

    /// List position `j` off: the later ones move down one (`0x5679A5`–`0x5679C3`).
    pub fn remove_at(&mut self, j: usize) {
        for k in j..self.count {
            self.list[k] = self.list[k + 1];
        }
        self.count -= 1;
    }

    /// One pass of `0x567890`'s loop at list position `j` (`0x5678B0`–`0x5679A3`): one search step; a request still
    /// searching is left; an ended one is answered when it has a callback, else its timeout runs down by `dt` and it
    /// goes at 0.
    pub fn step(&mut self, j: usize, dt: f32, world: &mut dyn DropZoneWorld) -> Result<Entry, String> {
        let slot = self.list[j];
        step(&mut self.records[slot], world)?;
        let r = &self.records[slot];
        if r.state <= 4 {
            return Ok(Entry::Next);
        }
        let callback = self.callbacks[slot];
        if callback.0 | callback.1 != 0 {
            return Ok(Entry::Answer { callback, found: r.state == 5, at: r.at });
        }
        self.timeouts[slot] -= dt;
        Ok(if self.timeouts[slot] > 0.0 { Entry::Next } else { Entry::Expired })
    }
}

/// `0x5669B0`: the record of `ask` with `serial`; the grid's centre starts at the point, three InnerRadius on along z.
fn record_set(ask: &DropZoneAsk, serial: u32) -> DropZoneRecord {
    let [x, y, z] = ask.location;
    DropZoneRecord { ask: *ask, height: y, serial, at: [x, y, ask.inner_radius * ORIGIN_STEPS + z], cells: [0; 9], phase: 0, ring: 0, state: 0 }
}

/// `0x567890(B, dt)`: every listed request takes one step; an answer is delivered by `deliver` (the exe calls the Lua
/// callback there, `0x5A06B0`) before the request is taken off. `queue` is borrowed only between the steps, so a
/// callback may add to it: what it adds is stepped in the same pass (`0x5679D0` reads the count each time).
pub fn run(
    queue: &std::cell::RefCell<DropZoneQueue>,
    dt: f32,
    world: &mut dyn DropZoneWorld,
    deliver: &mut dyn FnMut((i32, i32), bool, [f32; 3]),
) -> Result<(), String> {
    let mut j = 0;
    loop {
        let entry = {
            let mut q = queue.borrow_mut();
            if j >= q.count {
                return Ok(());
            }
            q.step(j, dt, world)?
        };
        match entry {
            Entry::Next => j += 1,
            Entry::Expired => queue.borrow_mut().remove_at(j),
            Entry::Answer { callback, found, at } => {
                deliver(callback, found, at);
                queue.borrow_mut().remove_at(j);
            }
        }
    }
}

/// `0x566A40(R)`: the ground at the point. The ray from 1000 m over it to 1000 m under it, its collector holding
/// `+0x24`, and `+0x28` when that is not 0 (`0x566A68`–`0x566AA2`); then the still water there; the higher of (the
/// water, else the hit less 10 m, else −10000) and (the hit, else −10000).
pub fn ground(ask: &DropZoneAsk, world: &mut dyn DropZoneWorld) -> Result<f32, String> {
    let [x, _, z] = ask.location;
    let keys = [ask.key, ask.key2];
    let ignore = if ask.key2 != 0 { &keys[..] } else { &keys[..1] };
    let (mut a, mut b) = (NO_GROUND, NO_GROUND);
    if let Some(hit) = world.ray([x, RAY_TOP, z], [x, RAY_BOTTOM, z], ignore)? {
        b = hit;
        a = hit - RISE;
    }
    if let Some(w) = world.water(x, z) {
        a = w;
    }
    Ok(if a > b { a } else { b })
}

/// The leg a step walks (`[0x5675CC + 4·state]`).
#[derive(Clone, Copy)]
enum Leg {
    /// States 0 and 1: a new row at −z.
    Back,
    /// State 2: a new column at +x.
    Right,
    /// State 3: a new row at +z.
    Forward,
    /// State 4: a new column at −x.
    Left,
}

/// `0x566B80(R)`: one step of the search.
pub fn step(r: &mut DropZoneRecord, world: &mut dyn DropZoneWorld) -> Result<(), String> {
    if r.state == 5 || r.state == 6 {
        return Ok(());
    }
    let n = cvttss2si(r.ask.search_radius / r.ask.inner_radius);
    if r.state == 0 && r.phase == 0 {
        let h0 = ground(&r.ask, world)?;
        if !r.ask.water && !r.ask.no_height_restriction {
            // `0x401750` (x87 fabs) against 2.0, `fcomip; jbe`: a NaN goes on
            let off = (r.height - h0).abs();
            if off > TWO {
                r.state = 6;
                return Ok(());
            }
        }
        r.height = h0;
        r.at[1] = h0;
    }
    // F+0x23: cleared by the priming steps of state 0 only (`0x566C37`, `0x566C6F`)
    let mut judge = true;
    let leg = match r.state {
        0 => {
            r.phase = r.phase.wrapping_add(1);
            if r.phase == 3 {
                r.phase = 0;
                r.state = 1;
            } else {
                judge = false;
            }
            Leg::Back
        }
        1 => {
            r.phase = r.phase.wrapping_add(1);
            if i32::from(r.phase as i8) == 2 * i32::from(r.ring as i8) + 1 {
                r.ring = r.ring.wrapping_add(1);
                if i32::from(r.ring as i8) > n {
                    r.state = 6;
                    return Ok(());
                }
                r.phase = 0;
                r.state = 2;
            }
            Leg::Back
        }
        2 => {
            r.phase = r.phase.wrapping_add(1);
            if i32::from(r.phase as i8) == 2 * i32::from(r.ring as i8) - 1 {
                r.phase = 0;
                r.state = 3;
            }
            Leg::Right
        }
        3 => {
            r.phase = r.phase.wrapping_add(1);
            if i32::from(r.phase as i8) == 2 * i32::from(r.ring as i8) {
                r.phase = 0;
                r.state = 4;
            }
            Leg::Forward
        }
        4 => {
            r.phase = r.phase.wrapping_add(1);
            if i32::from(r.phase as i8) == 2 * i32::from(r.ring as i8) {
                r.phase = 0;
                r.state = 1;
            }
            Leg::Left
        }
        // `ja 0x566F73`: no state above 4 is ever set before a step
        _ => return Err(format!("0x566C4F: drop-zone record {} in state {}", r.serial, r.state)),
    };
    let ir = r.ask.inner_radius;
    // the three cells the leg moves onto (row-major index), and where each is sampled
    let mut targets = [0usize; 3];
    let mut samples = [[0.0f32; 2]; 3];
    match leg {
        Leg::Back => {
            for c in 0..3 {
                r.cells[6 + c] = r.cells[3 + c];
                r.cells[3 + c] = r.cells[c];
                targets[c] = c;
                samples[c] = [(c as i32 - 1) as f32 * ir + r.at[0], r.at[2] - ir * TWO];
            }
            // `0x566CEF`: (−0.0 − ir) + z
            r.at[2] += -0.0 - ir;
        }
        Leg::Forward => {
            for c in 0..3 {
                r.cells[c] = r.cells[3 + c];
                r.cells[3 + c] = r.cells[6 + c];
                targets[c] = 6 + c;
                samples[c] = [(c as i32 - 1) as f32 * ir + r.at[0], ir * TWO + r.at[2]];
            }
            r.at[2] += ir;
        }
        Leg::Right => {
            for row in 0..3 {
                r.cells[3 * row] = r.cells[3 * row + 1];
                r.cells[3 * row + 1] = r.cells[3 * row + 2];
                targets[row] = 3 * row + 2;
                samples[row] = [ir * TWO + r.at[0], (row as i32 - 1) as f32 * ir + r.at[2]];
            }
            r.at[0] += ir;
        }
        Leg::Left => {
            for row in 0..3 {
                r.cells[3 * row + 2] = r.cells[3 * row + 1];
                r.cells[3 * row + 1] = r.cells[3 * row];
                targets[row] = 3 * row;
                samples[row] = [r.at[0] - ir * TWO, (row as i32 - 1) as f32 * ir + r.at[2]];
            }
            r.at[0] += -0.0 - ir;
        }
    }
    // `0x566F73`: three rays down through y + 10 .. (y + 10) − 20, keys `+0x24` and `+0x28` as `0x521780` adds them
    // (a zero key is not added; the records' bytes +0x29 / +0x2A that would add each key's links are unwritten stack,
    // taken as 0, the key alone: retail-defect catalog 113)
    let top = r.height + RISE;
    let bottom = top - SPAN;
    let rays = samples.map(|[x, z]| ([x, top, z], [x, bottom, z]));
    let keys: Vec<u32> = [r.ask.key, r.ask.key2].into_iter().filter(|&k| k != 0).collect();
    let hits = world.rays(&rays, &keys)?;
    for (k, hit) in hits.iter().enumerate() {
        r.cells[targets[k]] = match hit {
            Some(h) => {
                let c = cvttss2si((h - r.height) * CELL_ENCODE * CELL_SCALE) as i8;
                i32::from(c).max(CELL_FLOOR) as i8
            }
            None => NO_SAMPLE,
        };
    }
    // `0x567086`: the nine samples, then their least and greatest (`0x5670CC`), walked column by column
    let sample = |c: i8| if c == NO_SAMPLE { -f32::MAX } else { f32::from(c) * CELL_DECODE * RISE + r.height };
    let mut min = f32::MAX;
    let mut max = -f32::MAX;
    for col in 0..3 {
        for row in 0..3 {
            let s = sample(r.cells[3 * row + col]);
            if min > s {
                min = s;
            }
            if s > max {
                max = s;
            }
        }
    }
    if !judge {
        return Ok(());
    }
    judge_grid(r, min, max, world)
}

/// `0x56711B`–`0x5675C5`: the grid's least and greatest height against the water, the level test, then the two casts
/// and the box of trees between them.
fn judge_grid(r: &mut DropZoneRecord, min: f32, mut max: f32, world: &mut dyn DropZoneWorld) -> Result<(), String> {
    let a = r.ask;
    let water = world.water(r.at[0], r.at[2]).unwrap_or(-f32::MAX);
    if a.water {
        // `0x567187`: the water must stand more than InnerHeightTolerance over the grid
        if water - max > a.inner_tolerance {
            r.at[1] = water - a.inner_tolerance;
        } else {
            return Ok(());
        }
    } else {
        if water > max {
            max = water;
        }
        // `0x5671E4`: a cell with no sample rejects the grid, as does one not level within InnerHeightTolerance
        if min != -f32::MAX && a.inner_tolerance > max - min {
            r.at[1] = min;
        } else {
            r.at[1] = r.height + REJECT_LIFT;
            return Ok(());
        }
    }
    // `0x5671AA`: the ignore list, `+0x24` and what hangs from it (`0x62E620`, 0x40 at most)
    let mut ignore: Vec<u32> = Vec::new();
    if a.key != 0 {
        ignore.push(a.key);
        for g in world.linked(a.key)? {
            if ignore.len() == IGNORE_CAP {
                break;
            }
            ignore.push(g);
        }
    }
    let [x, y, z] = r.at;
    // `0x567222`: Cast A, the InnerRadius cylinder from OuterHeightTolerance over the candidate down by
    // OuterHeightTolerance − InnerHeightTolerance
    let a_drop = a.outer_tolerance - a.inner_tolerance;
    let a_top = (a.inner_tolerance + y) + a_drop;
    if world.probe([x, a_top, z], a.inner_radius, a_drop, &ignore)? {
        return Ok(());
    }
    // `0x567360`: the statics that are trees in the box around Cast B's path go on the ignore list
    let b_drop = a.height_max - a.outer_tolerance;
    let b_top = (a.outer_tolerance + y) + b_drop;
    let or = a.outer_radius;
    let lo = [-or + x, (-0.0 - b_drop) + b_top, -or + z];
    let hi = [or + x, b_top + b_drop, or + z];
    for (guid, kind) in world.objects_in_box(lo, hi)? {
        // `0x56740E`: the walk ends at a full list; `0x56754A`: a guid of 0 is not added
        if ignore.len() >= IGNORE_CAP {
            break;
        }
        if kind == STATIC_KIND && world.has_label(guid, TREE_LABEL)? && guid != 0 {
            ignore.push(guid);
        }
    }
    // `0x567576`: Cast B, the OuterRadius cylinder from HeightMax over the candidate down by HeightMax −
    // OuterHeightTolerance
    if !world.probe([x, b_top, z], or, b_drop, &ignore)? {
        r.state = 5;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Flat ground at the height the original's ray met on the test map (`6.1035156e-5`, its film of
    /// `supply/drop_zone_answers`), no water, nothing standing; boxes (x0, z0, x1, z1, top) stand on it.
    struct Flat {
        ground: f32,
        boxes: Vec<[f32; 5]>,
        probes: usize,
    }

    impl Flat {
        fn height(&self, x: f32, z: f32) -> f32 {
            self.boxes.iter().filter(|b| x >= b[0] && x <= b[2] && z >= b[1] && z <= b[3]).map(|b| b[4]).fold(self.ground, f32::max)
        }
    }

    impl DropZoneWorld for Flat {
        fn ray(&mut self, from: [f32; 3], _: [f32; 3], _: &[u32]) -> Result<Option<f32>, String> {
            Ok(Some(self.height(from[0], from[2])))
        }
        fn rays(&mut self, rays: &[([f32; 3], [f32; 3]); 3], _: &[u32]) -> Result<[Option<f32>; 3], String> {
            Ok(rays.map(|(f, t)| Some(self.height(f[0], f[2])).filter(|h| *h <= f[1] && *h >= t[1])))
        }
        fn water(&mut self, _: f32, _: f32) -> Option<f32> {
            None
        }
        fn probe(&mut self, bottom: [f32; 3], radius: f32, drop: f32, _: &[u32]) -> Result<bool, String> {
            self.probes += 1;
            let low = bottom[1] - drop;
            Ok(self.boxes.iter().any(|b| bottom[0] + radius >= b[0] && bottom[0] - radius <= b[2] && bottom[2] + radius >= b[1] && bottom[2] - radius <= b[3] && b[4] >= low))
        }
        fn objects_in_box(&mut self, _: [f32; 3], _: [f32; 3]) -> Result<Vec<(u32, i32)>, String> {
            Ok(Vec::new())
        }
        fn has_label(&mut self, _: u32, _: u32) -> Result<bool, String> {
            Ok(false)
        }
        fn linked(&mut self, _: u32) -> Result<Vec<u32>, String> {
            Ok(Vec::new())
        }
    }

    const FLAT: f32 = 6.103_515_6e-5;

    /// The designator's ground-drop numbers the film asked with (`mrxsupportdesignator.lua:277`, default cargo and
    /// helicopter).
    fn ask(x: f32, y: f32, z: f32) -> DropZoneAsk {
        DropZoneAsk { location: [x, y, z], search_radius: 6.0, inner_radius: 3.0, outer_radius: 13.0, inner_tolerance: 2.0, outer_tolerance: 10.5, height_max: 24.0, ..Default::default() }
    }

    fn answers(q: &std::cell::RefCell<DropZoneQueue>, w: &mut Flat, frames: usize) -> Vec<(usize, bool, [f32; 3])> {
        let mut out = Vec::new();
        for f in 1..=frames {
            run(q, 0.01, w, &mut |_, found, at| out.push((f, found, at))).unwrap();
        }
        out
    }

    /// The film: open ground found at call + 3 at the point itself; 40 m up refused at call + 1 with the record's
    /// first centre; Water on dry ground runs the spiral out at call + 28 at (−36, −6) of the hero.
    #[test]
    fn the_films_three_answers() {
        let q = std::cell::RefCell::new(DropZoneQueue::default());
        assert_eq!(q.borrow_mut().add(&ask(200.0, 0.0, 230.0), (1, 0)), 1);
        assert_eq!(q.borrow_mut().add(&ask(230.0, 40.0, 230.0), (2, 0)), 2);
        let mut wet = ask(170.0, 0.0, 200.0);
        wet.water = true;
        assert_eq!(q.borrow_mut().add(&wet, (3, 0)), 3);
        let mut w = Flat { ground: FLAT, boxes: Vec::new(), probes: 0 };
        let got = answers(&q, &mut w, 40);
        assert_eq!(got, vec![(1, false, [230.0, 40.0, 239.0]), (3, true, [200.0, FLAT, 230.0]), (28, false, [164.0, FLAT, 194.0])]);
        assert_eq!(w.probes, 2, "Cast A and Cast B once, for the open ground");
        assert_eq!(q.borrow().count(), 0);
    }

    /// A roof over the start: the start test refuses it at once (the film's barrack, (−30, 0, 69)).
    #[test]
    fn a_roof_is_refused_at_the_start() {
        let q = std::cell::RefCell::new(DropZoneQueue::default());
        q.borrow_mut().add(&ask(170.0, 0.0, 260.0), (1, 0));
        let mut w = Flat { ground: FLAT, boxes: vec![[160.0, 250.0, 180.0, 270.0, 6.0]], probes: 0 };
        assert_eq!(answers(&q, &mut w, 5), vec![(1, false, [170.0, 0.0, 269.0])]);
    }

    /// The film's car: the ray meets its top (1.8728), the grid's floor reads back 0.075927734 (−23 cells of 10/128),
    /// level within 2 m, so the candidate is the grid's lowest sample.
    #[test]
    fn a_car_top_reads_back_through_the_cells() {
        let car = 1.872_802_7_f32;
        let q = std::cell::RefCell::new(DropZoneQueue::default());
        q.borrow_mut().add(&ask(230.0, 0.0, 200.0), (1, 0));
        let mut w = Flat { ground: FLAT, boxes: vec![[229.0, 199.0, 231.0, 201.0, car]], probes: 0 };
        // the casts pass over the car in the original (it is no static); this world says nothing stands
        w.boxes[0][4] = car;
        let mut seen = Vec::new();
        for f in 1..=3 {
            run(&q, 0.01, &mut WithoutProbes(&mut w), &mut |_, found, at| seen.push((f, found, at))).unwrap();
        }
        assert_eq!(seen, vec![(3, true, [230.0, 0.075_927_734, 200.0])]);
    }

    struct WithoutProbes<'a>(&'a mut Flat);

    impl DropZoneWorld for WithoutProbes<'_> {
        fn ray(&mut self, f: [f32; 3], t: [f32; 3], i: &[u32]) -> Result<Option<f32>, String> {
            self.0.ray(f, t, i)
        }
        fn rays(&mut self, r: &[([f32; 3], [f32; 3]); 3], i: &[u32]) -> Result<[Option<f32>; 3], String> {
            self.0.rays(r, i)
        }
        fn water(&mut self, x: f32, z: f32) -> Option<f32> {
            self.0.water(x, z)
        }
        fn probe(&mut self, _: [f32; 3], _: f32, _: f32, _: &[u32]) -> Result<bool, String> {
            Ok(false)
        }
        fn objects_in_box(&mut self, l: [f32; 3], h: [f32; 3]) -> Result<Vec<(u32, i32)>, String> {
            self.0.objects_in_box(l, h)
        }
        fn has_label(&mut self, g: u32, l: u32) -> Result<bool, String> {
            self.0.has_label(g, l)
        }
        fn linked(&mut self, g: u32) -> Result<Vec<u32>, String> {
            self.0.linked(g)
        }
    }

    /// `0x567740`: 32 at most, the lowest free slot, serials counting on; `0x5677D0` takes the right one off.
    #[test]
    fn the_queue_holds_32_and_reuses_the_lowest_slot() {
        let mut q = DropZoneQueue::default();
        for k in 1..=32 {
            assert_eq!(q.add(&ask(0.0, 0.0, 0.0), (k, 0)), k as u32);
        }
        assert_eq!(q.add(&ask(0.0, 0.0, 0.0), (99, 0)), 0);
        assert!(q.remove(5));
        assert!(!q.remove(5));
        assert_eq!(q.add(&ask(0.0, 0.0, 0.0), (33, 0)), 33);
        assert_eq!(q.list[31], 4, "slot 4 came free and is the new last entry");
        assert_eq!(q.find(33).map(|r| r.serial), Some(33));
    }

    /// A request without a callback (`HeliLand`'s) stays 30 s after it ends, less with `0x567850`.
    #[test]
    fn a_request_without_a_callback_waits_out_its_timeout() {
        let q = std::cell::RefCell::new(DropZoneQueue::default());
        let serial = q.borrow_mut().add(&ask(0.0, 40.0, 0.0), (0, 0));
        let mut w = Flat { ground: FLAT, boxes: Vec::new(), probes: 0 };
        let mut delivered = 0;
        run(&q, 1.0, &mut w, &mut |_, _, _| delivered += 1).unwrap();
        assert_eq!((q.borrow().count(), q.borrow().find(serial).map(|r| r.state)), (1, Some(6)));
        q.borrow_mut().keep_alive(serial);
        run(&q, 1.0, &mut w, &mut |_, _, _| delivered += 1).unwrap();
        assert_eq!((q.borrow().count(), delivered), (0, 0));
    }
}

/// The exe's own bytes against the queue's small functions (`tests/fn_vectors/*.vec`, made by `mercs2_probe fn-vectors`).
#[cfg(test)]
mod fn_vectors {
    use super::*;
    use crate::fn_vectors_support::{load, returned, word};

    /// `0x5669B0`: a record of the request and its serial. The exe copies the floats through the x87 (`fld` / `fstp`; no row
    /// holds a signalling NaN, so what the x87 does with one is not tested) and leaves the grid's nine bytes `+0x40` as the
    /// slot held them, where the port clears them.
    #[test]
    fn fn_005669b0_record_set() {
        let v = load(include_str!("../tests/fn_vectors/005669b0.vec"), "0x005669b0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (261, 0));
        for c in ok {
            let (src, dst) = (&c.inputs[0], &c.outputs[0]);
            let f = |off: usize| f32::from_bits(word(src, off));
            let ask = DropZoneAsk {
                location: [f(0), f(4), f(8)],
                search_radius: f(0xC),
                inner_radius: f(0x10),
                outer_radius: f(0x14),
                inner_tolerance: f(0x18),
                outer_tolerance: f(0x1C),
                height_max: f(0x20),
                key: word(src, 0x24),
                key2: word(src, 0x28),
                water: src[0x2C] != 0,
                no_height_restriction: src[0x2D] != 0,
            };
            let r = record_set(&ask, c.input_u32(1));
            let floats = [
                r.ask.location[0],
                r.ask.location[1],
                r.ask.location[2],
                r.ask.search_radius,
                r.ask.inner_radius,
                r.ask.outer_radius,
                r.ask.inner_tolerance,
                r.ask.outer_tolerance,
                r.ask.height_max,
            ];
            for (i, p) in floats.iter().enumerate() {
                assert_eq!(p.to_bits(), word(dst, 4 * i), "case {} float {i}", c.index);
            }
            assert_eq!(r.height.to_bits(), word(dst, 4), "case {} height", c.index);
            assert_eq!((r.ask.key, r.ask.key2), (word(dst, 0x24), word(dst, 0x28)), "case {}", c.index);
            // the exe copies the two bytes as they are, the port holds them as bools
            assert_eq!((r.ask.water, r.ask.no_height_restriction), (dst[0x2C] != 0, dst[0x2D] != 0), "case {}", c.index);
            assert_eq!(r.serial, word(dst, 0x30), "case {} serial", c.index);
            assert_eq!(r.at[0].to_bits(), word(dst, 0x34));
            assert_eq!(r.at[1].to_bits(), word(dst, 0x38));
            // `mulss` and `addss` of the exe's SSE unit: the host's default NaN aside, the same bits
            let z = (r.at[2].to_bits(), word(dst, 0x3C));
            assert!(z.0 == z.1 || (cfg!(not(target_arch = "x86_64")) && z.0 == 0x7FC0_0000 && z.1 == 0xFFC0_0000), "case {} z {z:x?}", c.index);
            assert_eq!((r.phase, r.ring, r.state), (dst[0x49], dst[0x4A], word(dst, 0x4C) as i32), "case {}", c.index);
            assert_eq!(&dst[0x40..0x49], &c.inputs[2][0x40..0x49], "the exe leaves the grid as the slot held it");
            assert_eq!(r.cells, [0; 9], "the port starts it clear");
        }
    }

    /// The queue as the exe's block `B` holds it: the 32 list words `[B]` (the port's 33rd is the word at `B + 0x80`, which
    /// the exe reads past a full list: the first word of record 0), the count `[B + 0xC00]`, the records' serials
    /// `B + 0x80 + 0x50 * slot + 0x30` and the timeouts `B + 0xB80 + 4 * slot`. The exe's count is signed and both functions
    /// leave at once for a count of 0 or less (`jle`): the port's count is taken as 0 then. Above 32 the exe goes on into
    /// the records, reading their words as slot numbers; the port's list has 33 words and does not model that, so those
    /// rows are not run through it (the tests count them).
    fn queue_of(b: &[u8]) -> DropZoneQueue {
        let mut q = DropZoneQueue::default();
        for i in 0..=SLOTS {
            q.list[i] = word(b, 4 * i) as usize;
        }
        q.count = usize::try_from(word(b, 0xC00) as i32).unwrap_or(0).min(SLOTS + 1);
        for s in 0..SLOTS {
            q.records[s].serial = word(b, 0x80 + 0x50 * s + 0x30);
            q.timeouts[s] = f32::from_bits(word(b, 0xB80 + 4 * s));
        }
        q
    }

    /// `0x5677D0`: the request of a serial leaves the list; the later ones move down, the word past the end moves too.
    #[test]
    fn fn_005677d0_remove() {
        // two files: counts -4..8 and 9..34, list words over all 32 slots, serials 0..3 in all 32 records
        let (mut found, mut empty, mut beyond, mut rows) = (0, 0, 0, 0);
        for text in [include_str!("../tests/fn_vectors/005677d0.vec"), include_str!("../tests/fn_vectors/005677d0_b.vec")] {
            let v = load(text, "0x005677d0");
            let (ok, other) = returned(&v);
            assert_eq!((ok.len(), other), (70, 0));
            for c in ok {
                rows += 1;
                let count = word(&c.inputs[0], 0xC00) as i32;
                let out = &c.outputs[0];
                if count > SLOTS as i32 {
                    beyond += 1;
                    continue;
                }
                let mut q = queue_of(&c.inputs[0]);
                let was = q.count;
                let got = q.remove(c.input_u32(1));
                assert_eq!(got, c.output_u32(1) as u8 != 0, "case {} count {count}", c.index);
                if count <= 0 {
                    empty += 1;
                    assert_eq!(&c.inputs[0], out, "case {}: an empty list is left as it is", c.index);
                }
                assert_eq!(word(out, 0xC00) as i32, if got { count - 1 } else { count }, "case {} count", c.index);
                for i in 0..SLOTS {
                    assert_eq!(q.list[i] as u32, word(out, 4 * i), "case {} list[{i}]", c.index);
                }
                found += usize::from(got && q.count + 1 == was);
            }
        }
        assert_eq!(rows, 140);
        assert!(found > 10 && empty > 0 && beyond > 0, "found {found} empty {empty} beyond {beyond}");
    }

    /// `0x567850`: every listed request of a serial gets a timeout of 1 s; the others keep theirs.
    #[test]
    fn fn_00567850_keep_alive() {
        // two files: counts -4..8 and 9..34, list words over all 32 slots, timeouts -5..5 (so one over 1.0 must come down)
        let (mut changed, mut lowered, mut beyond, mut rows) = (0, 0, 0, 0);
        for text in [include_str!("../tests/fn_vectors/00567850.vec"), include_str!("../tests/fn_vectors/00567850_b.vec")] {
            let v = load(text, "0x00567850");
            let (ok, other) = returned(&v);
            assert_eq!((ok.len(), other), (70, 0));
            for c in ok {
                rows += 1;
                let out = &c.outputs[0];
                if word(&c.inputs[0], 0xC00) as i32 > SLOTS as i32 {
                    beyond += 1;
                    continue;
                }
                let mut q = queue_of(&c.inputs[0]);
                let before = q.timeouts;
                q.keep_alive(c.input_u32(1));
                for s in 0..SLOTS {
                    assert_eq!(q.timeouts[s].to_bits(), word(out, 0xB80 + 4 * s), "case {} timeout[{s}]", c.index);
                }
                assert_eq!(&out[..0xB80], &c.inputs[0][..0xB80], "case {}: list and records are left", c.index);
                assert_eq!(word(out, 0xC00), word(&c.inputs[0], 0xC00), "case {} count", c.index);
                changed += usize::from(q.timeouts != before);
                lowered += (0..SLOTS).filter(|&s| before[s] > 1.0 && q.timeouts[s] == 1.0).count();
            }
        }
        assert_eq!(rows, 140);
        assert!(changed > 10 && lowered > 0 && beyond > 0, "changed {changed} lowered {lowered} beyond {beyond}");
    }
}

/// The exe's own bytes against `DropZoneQueue::add` (`tests/fn_vectors/00567740.vec`).
#[cfg(test)]
mod fn_vectors_i2_ai_01 {
    use super::*;
    use crate::fn_vectors_support::{load, returned, word};

    /// `0x567740`: the request in the first free slot. Input 0 is the queue block (the list words `+0`, the count `+0xC00`, the
    /// serial `+0xC04`), input 1 the 0x30-byte request, inputs 2 and 3 the callback pair; output 0 the block after, output 1
    /// `eax`. Compared: the list, the count, the serial, the callback pair and the timeout of the slot, the record's
    /// words the request and serial fix (the grid's nine bytes `+0x40` are left as the slot held them by the exe, which the
    /// port clears: `fn_005669b0_record_set` says so), and that no other word of the block changed.
    #[test]
    fn fn_00567740_add() {
        let v = load(include_str!("../tests/fn_vectors/00567740.vec"), "0x00567740");
        let (ok, other) = returned(&v);
        assert_eq!(other, 0);
        let (mut full, mut added, mut skipped_taken) = (0, 0, 0);
        for c in &ok {
            let (b, src) = (&c.inputs[0], &c.inputs[1]);
            let out = &c.outputs[0];
            let count = word(b, 0xC00) as i32;
            let mut q = DropZoneQueue::default();
            for i in 0..=SLOTS {
                q.list[i] = word(b, 4 * i) as usize;
            }
            q.count = usize::try_from(count).unwrap_or(0).min(SLOTS + 1);
            q.serial = word(b, 0xC04);
            let f = |o: usize| f32::from_bits(word(src, o));
            let ask = DropZoneAsk {
                location: [f(0), f(4), f(8)],
                search_radius: f(0xC),
                inner_radius: f(0x10),
                outer_radius: f(0x14),
                inner_tolerance: f(0x18),
                outer_tolerance: f(0x1C),
                height_max: f(0x20),
                key: word(src, 0x24),
                key2: word(src, 0x28),
                water: src[0x2C] != 0,
                no_height_restriction: src[0x2D] != 0,
            };
            let got = q.add(&ask, (c.input_u32(2) as i32, c.input_u32(3) as i32));
            assert_eq!(got, c.output_u32(1), "case {} serial returned", c.index);
            if count >= SLOTS as i32 {
                full += 1;
                assert_eq!(&out[..], &b[..], "case {}: a full queue is left as it was", c.index);
                continue;
            }
            added += 1;
            let slot = q.list[q.count - 1];
            assert_eq!(q.count as u32, word(out, 0xC00), "case {} count", c.index);
            assert_eq!(q.serial, word(out, 0xC04), "case {} serial counter", c.index);
            for i in 0..SLOTS {
                assert_eq!(q.list[i] as u32, word(out, 4 * i), "case {} list[{i}]", c.index);
            }
            assert_eq!(slot as u32, (0..32u32).find(|s| !(0..count as usize).any(|j| word(b, 4 * j) == *s)).unwrap_or(99), "case {} slot", c.index);
            assert_eq!((q.callbacks[slot].0 as u32, q.callbacks[slot].1 as u32), (word(out, 0xA80 + 8 * slot), word(out, 0xA84 + 8 * slot)), "case {} callbacks", c.index);
            assert_eq!(q.timeouts[slot].to_bits(), word(out, 0xB80 + 4 * slot), "case {} timeout", c.index);
            let r = &q.records[slot];
            let rec = 0x80 + 0x50 * slot;
            let floats = [r.ask.location[0], r.ask.location[1], r.ask.location[2], r.ask.search_radius, r.ask.inner_radius, r.ask.outer_radius, r.ask.inner_tolerance, r.ask.outer_tolerance, r.ask.height_max];
            for (i, x) in floats.iter().enumerate() {
                assert_eq!(x.to_bits(), word(out, rec + 4 * i), "case {} record float {i}", c.index);
            }
            assert_eq!((r.ask.key, r.ask.key2, r.serial), (word(out, rec + 0x24), word(out, rec + 0x28), word(out, rec + 0x30)), "case {} record words", c.index);
            assert_eq!((r.ask.water, r.ask.no_height_restriction), (out[rec + 0x2C] != 0, out[rec + 0x2D] != 0), "case {} record bytes", c.index);
            assert_eq!((r.at[0].to_bits(), r.at[1].to_bits(), r.at[2].to_bits()), (word(out, rec + 0x34), word(out, rec + 0x38), word(out, rec + 0x3C)), "case {} record grid centre", c.index);
            assert_eq!((r.phase, r.ring, r.state), (out[rec + 0x49], out[rec + 0x4A], word(out, rec + 0x4C) as i32), "case {} record state", c.index);
            // everything else in the block is as it was (the slot's grid bytes and padding included)
            let mut before = b.clone();
            let mut after = out.clone();
            for blk in [&mut before, &mut after] {
                for w in [0xC00, 0xC04, 0xA80 + 8 * slot, 0xA84 + 8 * slot, 0xB80 + 4 * slot] {
                    blk[w..w + 4].fill(0);
                }
                blk[4 * (q.count - 1)..4 * q.count].fill(0);
                blk[rec..rec + 0x50].fill(0);
            }
            assert_eq!(before, after, "case {}: the rest of the block is left as it was", c.index);
            skipped_taken += usize::from((0..count as usize).any(|j| word(b, 4 * j) == 0));
        }
        assert!(full > 3 && added > 20 && skipped_taken > 3, "full {full} added {added} slot-0-taken {skipped_taken}");
    }
}
