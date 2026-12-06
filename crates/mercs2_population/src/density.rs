//! The ambient density update `DensityUpdate` (`FUN_005051A0`, the last call of the population tick `FUN_00502510`, site
//! `0x502633`) and the dispatchers it drives, ported from the PC v1.0 bytes, plus the spawn-history decay op and the
//! traffic-control gate.
//!
//! Each frame `0x5051A0` takes the largest desired vehicle / people count over the players (`[0xED55C8 + 4i]` /
//! `[0xED55B0 + 4i]`, `i < [0x1175D8C]`), subtracts the live counts (`[0x17610C4]` / `[0x175D8B0]`) and asks for the
//! deficit: vehicles through the batch `0x509680` (at most 10), people through `0x5091E0` (at most 10), then what is
//! still missing through the trickles `0x509620` / `0x509380` (at most 2 each). The vehicle batch picks one of
//! `0x509700` (player mode 7 / 8), `0x5098E0` (flag `[0x1175D70]` clear) or `0x509C50` (flag set) per player; each of
//! those runs its own timers and calls the placer `FUN_00508D90` with a list slot, a count, a flags byte, a float, a
//! byte and a key in `xmm4`. The placer is the [`AmbientPlacer`] seam, ported in [`crate::placer`] (its road lookup
//! `0x4DF720` and spawn `0x50AEC0` are seams there), and this module ends at its call.
//!
//! Which count is which is read from what the live counts count ([`KIND_LISTS`]): `[0x17610C4]` is the count of kind
//! list 1, whose twelve members in the mid-mission capture are all vehicles, and `[0x175D8B0]` that of kind list 0,
//! whose five members are all humans (test `kind_lists_capture`). The code subtracts `[0x17610C4]` from the
//! `[0xED55C8]` maximum (`0x50523F`), so `0xED55C8` and the dispatchers it feeds are the vehicles', and their placer
//! calls take the lanes of type 0 ([`crate::placer::vehicle_lane`]), where the capture's ambient vehicles sit.
//!
//! The state the code keeps is the 45 words `0x198D910..0x198D9C3` ([`DensityState`]), the flag `[0x1175D70]` and the
//! game LCG `[0xDFCBAC]`; gate P1 checks that a frame writes nothing else.
//!
//! The `10` / `5` of `0x5051FF` / `0x505204` are the thresholds of the flag `[0x1175D70]`, not per-tick budgets; people
//! batch 10 and trickle 2 exactly like vehicles (`0x505263`, `0x50528F`).

use std::cmp::Ordering;

use mercs2_core::random::Lcg;

use crate::components::{SpawnFaction, TrafficControl};

/// Players the exe's per-player arrays hold: the timers of `0x198D910..` are three wide, and the dispatchers that
/// bound their index (`0x509244`, `0x5093E1`, `0x509493`) refuse an index above 2.
pub const MAX_PLAYERS: usize = 3;

/// The list slots of the array at `0x17965B8` (stride `0x1218`) the dispatchers hand the placer: slot `p` for the
/// batches (`p <= 1`), slot `p + 2` for the trickles (`0x17989E8 + p * 0x1218`).
pub const LIST_SLOTS: usize = 5;

/// The four `RtPopMembership` kind lists `0x175D8B0 + 0x3814·k` (`k` = a membership row's `+0xF` byte, the kind index
/// `0x504760` hands `0x5001E0`). A list's first word is its live count: `[0x175D8B0]` / `[0x17610C4]` are the counts
/// `0x5051A0` subtracts.
pub const KIND_LISTS: u32 = 0x175_D8B0;
/// The stride between two kind lists.
pub const KIND_LIST_STRIDE: u32 = 0x3814;
/// The kind list of ambient people: in the mid-mission capture all five members are humans (`RTHuman` records),
/// each on a lane of type 1. Its count `[0x175D8B0]` is [`DensityInputs::live_people`].
pub const PEOPLE_KIND: usize = 0;
/// The kind list of ambient vehicles: in the mid-mission capture all twelve members are vehicles
/// (`RuntimeVehicleInventory` records, no `RTHuman`), the player's vehicle among them. Its count `[0x17610C4]` is
/// [`DensityInputs::live_vehicles`].
pub const VEHICLE_KIND: usize = 1;

/// The address of kind list `k`'s live count.
pub const fn kind_list_count(k: usize) -> u32 {
    KIND_LISTS + KIND_LIST_STRIDE * k as u32
}

/// What `0x5051A0` and its dispatchers read besides their own state, per frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DensityInputs {
    /// `[0x1175D8C]`: the players `0x5051A0` takes the largest desired count over.
    pub players: i32,
    /// `[0x1175D80]`: the players the dispatchers walk.
    pub focus: i32,
    /// `[0xED55C8 + 4i]`: desired vehicles per player (written by the region select `0x4D60E0`).
    pub desired_vehicles: [i32; MAX_PLAYERS],
    /// `[0xED55B0 + 4i]`: desired people per player (same writer).
    pub desired_people: [i32; MAX_PLAYERS],
    /// `[0x17610C4]` ([`kind_list_count`]`(`[`VEHICLE_KIND`]`)`): live ambient vehicles.
    pub live_vehicles: i32,
    /// `[0x175D8B0]` ([`kind_list_count`]`(`[`PEOPLE_KIND`]`)`): live ambient people.
    pub live_people: i32,
    /// `[0xED558C + 4p]`: the per-player mode the dispatch branches on (7 and 8 take `0x509700`; 0 takes `0x5098E0`'s
    /// first arm; `mode[0]` also sets the flag and doubles the vehicle count).
    pub mode: [i32; MAX_PLAYERS],
    /// `[0xED5620 + 4p]`: the vehicle batch skips a player above 250 (`0x5096AD`); for modes 7 / 8 the people
    /// dispatch needs it below 15 (`0x509212`, `0x5093B2`).
    pub range: [f32; MAX_PLAYERS],
    /// `[0xED562C + 4p]`: selects `0x509C50`'s arm: below 6, above 15, or between (NaN included, `0x509D6B`).
    pub band: [f32; MAX_PLAYERS],
    /// `[0x1175D88]`: the flag is set unless `10.0 > crowd` (`0x505211`; NaN sets it).
    pub crowd: f32,
    /// `[0xED27B4]`: non-zero drops the people demand to 0 (`0x505223`, `0x505231`).
    pub people_off: u32,
    /// `[0x14BAEE0]`: the frame time every timer adds.
    pub dt: f32,
}

/// The exe's own state of the density update: the flag `[0x1175D70]` and the 45 words `0x198D910..0x198D9C3`.
/// Timers are per player (index `p`); a timer reset to a negative draw waits that long before it can fire again.
///
/// Retail starts it all zero, which is [`Default`]: in the on-disk v1.0 image (`archived-2-disk-dump`, sha256
/// `ada55455…`) both the flag and the 45 words lie past `.data`'s raw size (0x209000 of 0xE032B4 bytes), in the part the
/// loader zero-fills, and no code outside the dispatchers `0x509269..0x509C94` addresses the range (no reset).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DensityState {
    /// `[0x1175D70]`: set when player 0's mode is 7 / 8, when desired vehicles < 10 and people < 5, or when
    /// `!(10.0 > crowd)` (`0x5051EF..0x50522A`). Picks `0x509C50` over `0x5098E0` and the trickles' longer waits.
    pub sparse: bool,
    /// `0x198D910 + 4p`: the people batch timer (`0x509240`, fires above 0.1).
    pub people_batch: [f32; MAX_PLAYERS],
    /// `0x198D91C + 4p`: the people trickle timer (`0x5093E0`, fires above 0.5).
    pub people_trickle: [f32; MAX_PLAYERS],
    /// `0x198D928 + 4p`: the vehicle trickle timer (`0x509490`, fires above 0.5).
    pub vehicle_trickle: [f32; MAX_PLAYERS],
    /// `0x198D934 + 4p`: the vehicle trickle's rotating start into its flags table (`0x509524`).
    pub trickle_cursor: [i32; MAX_PLAYERS],
    /// `0x198D940 + 0xC*k + 4p`: `0x509700`'s four timers (fire above 0.25, 0.15, 0.39, 0.29 as a double).
    pub special: [[f32; MAX_PLAYERS]; 4],
    /// `0x198D970 + 0xC*k + 4p`: `0x5098E0`'s four timers (fire above 0.1, 0.5, 0.79, 2.89 as a double).
    pub crowded: [[f32; MAX_PLAYERS]; 4],
    /// `0x198D9A0 + 0xC*k + 4p`: `0x509C50`'s three timers (fire above 1.6 and 0.89 as doubles, and 1.0).
    pub thin: [[f32; MAX_PLAYERS]; 3],
}

impl DensityState {
    /// The state from the exe's 45 words at `0x198D910` (`trickle_cursor` as signed integers, every other word a float)
    /// and the flag `[0x1175D70]`.
    pub fn from_words(words: &[u32; 45], sparse: bool) -> DensityState {
        let f = |i: usize| f32::from_bits(words[i]);
        let row = |base: usize| [f(base), f(base + 1), f(base + 2)];
        DensityState {
            sparse,
            people_batch: row(0),
            people_trickle: row(3),
            vehicle_trickle: row(6),
            trickle_cursor: [words[9] as i32, words[10] as i32, words[11] as i32],
            special: [row(12), row(15), row(18), row(21)],
            crowded: [row(24), row(27), row(30), row(33)],
            thin: [row(36), row(39), row(42)],
        }
    }

    /// The 45 words at `0x198D910` this state stands for (the inverse of [`from_words`](Self::from_words)).
    pub fn to_words(&self) -> [u32; 45] {
        let mut w = [0u32; 45];
        let mut put = |base: usize, row: &[f32; MAX_PLAYERS]| {
            for (i, v) in row.iter().enumerate() {
                w[base + i] = v.to_bits();
            }
        };
        put(0, &self.people_batch);
        put(3, &self.people_trickle);
        put(6, &self.vehicle_trickle);
        for (k, row) in self.special.iter().enumerate() {
            put(12 + 3 * k, row);
        }
        for (k, row) in self.crowded.iter().enumerate() {
            put(24 + 3 * k, row);
        }
        for (k, row) in self.thin.iter().enumerate() {
            put(36 + 3 * k, row);
        }
        for (i, c) in self.trickle_cursor.iter().enumerate() {
            w[9 + i] = *c as u32;
        }
        w
    }
}

/// One call of the placer `FUN_00508D90`, as the dispatchers make it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlaceRequest {
    /// The call instruction's address (one of the 27 sites in `0x509326..0x50A057`).
    pub site: u32,
    /// `ecx`: the list slot (see [`LIST_SLOTS`]).
    pub slot: usize,
    /// First stack argument: how many to place.
    pub count: i32,
    /// Second: the flags byte `0x508D90` decodes (bits `0x10`, `8`, `4`, `2`, `1`; `0x508DA7..0x508DE0`).
    pub flags: u32,
    /// Third: the float `0x508D90` scales by `[0xB92874]` and compares with each candidate's `+0x38`
    /// (`[0xDFDB60]` = 6.0 from the vehicle batch, 0.0 from the trickles and the people batch).
    pub gate: f32,
    /// `xmm4`: the key the list scan `0x4DFF10` tests each entry's range against.
    pub reach: f32,
    /// Fourth argument (a byte): 1 from every vehicle call (one spawn per lane of type 0), 0 from every people call;
    /// `0x508D90` takes its group path (one spawn of 1 or 2 on the first lane of type 1) when it is 0.
    pub individual: bool,
}

/// The placer seam (`FUN_00508D90`): place up to `count` from the request's list and return how many were placed. It
/// draws from the game LCG itself when it places (`0x508FDD`, `0x509106`, `0x45D910`).
pub trait AmbientPlacer {
    fn place(&mut self, req: &PlaceRequest, rng: &mut Lcg) -> Result<i32, String>;
}

/// `[0xDFDB60]`: the float every vehicle batch call passes (no store to it in `.text`; 6.0 in the exe and both
/// captures).
const BATCH_GATE: f32 = 6.0;

/// A call's stack arguments and key: count, flags, gate, reach, individual.
type Args = (i32, u32, f32, f32, bool);

/// `DensityUpdate` (`FUN_005051A0`): one frame of the ambient density update.
pub fn density_update(
    inp: &DensityInputs,
    st: &mut DensityState,
    rng: &mut Lcg,
    placer: &mut dyn AmbientPlacer,
) -> Result<(), String> {
    if inp.players > MAX_PLAYERS as i32 {
        return Err(format!("0x5051D0: {} players read past the three-wide desired arrays at 0xED55C8 / 0xED55B0", inp.players));
    }
    if inp.focus > MAX_PLAYERS as i32 {
        return Err(format!("0x50969C: {} players index past the three-wide timers at 0x198D940", inp.focus));
    }
    let (mut vehicles, mut people) = desired(inp);
    let mode0 = inp.mode[0];
    st.sparse = sparse_flag(inp);
    if inp.people_off != 0 {
        people = 0;
    } else if !st.sparse && mode0 != 0 {
        vehicles = vehicles.wrapping_add(vehicles);
    }
    let mut vehicles = vehicles.wrapping_sub(inp.live_vehicles);
    let mut people = people.wrapping_sub(inp.live_people);
    if vehicles > 0 {
        vehicles -= vehicle_batch(inp, st, rng, placer, vehicles.min(10))?;
    }
    if people > 0 {
        people -= people_walk(inp, st, rng, placer, people.min(10), people_batch)?;
    }
    if vehicles > 0 {
        vehicle_trickle_walk(inp, st, rng, placer, vehicles.min(2))?;
    }
    if people > 0 {
        people_walk(inp, st, rng, placer, people.min(2), people_trickle)?;
    }
    Ok(())
}

/// The largest desired vehicles and people over `[0x1175D8C]` players (at least player 0's, `0x5051BE..0x5051EB`).
fn desired(inp: &DensityInputs) -> (i32, i32) {
    let mut vehicles = inp.desired_vehicles[0];
    let mut people = inp.desired_people[0];
    for i in 1..inp.players.max(1) as usize {
        vehicles = vehicles.max(inp.desired_vehicles[i]);
        people = people.max(inp.desired_people[i]);
    }
    (vehicles, people)
}

/// The flag `[0x1175D70]` `0x5051A0` writes first (`0x5051EF..0x50522A`) and the spawn then reads (its `0x501F20`
/// bands): player 0's mode 7 or 8, or fewer than 10 desired vehicles and 5 people, or `!(10.0 > crowd)`.
pub fn sparse_flag(inp: &DensityInputs) -> bool {
    let (vehicles, people) = desired(inp);
    is_special(inp.mode[0]) || (vehicles < 10 && people < 5) || !above(10.0, inp.crowd)
}

fn is_special(mode: i32) -> bool {
    mode == 7 || mode == 8
}

/// `a > b` as `comiss a, b` / `ja` reads it: false when either is NaN.
pub(crate) fn above(a: f32, b: f32) -> bool {
    a.partial_cmp(&b) == Some(Ordering::Greater)
}

/// `a >= b` as `comiss a, b` / `jae` reads it: false when either is NaN.
pub(crate) fn at_least(a: f32, b: f32) -> bool {
    matches!(a.partial_cmp(&b), Some(Ordering::Greater | Ordering::Equal))
}

/// The batch list of player `p` (`0x17965B8 + p * 0x1218`), none above player 1 (`0x5097BB`, `0x5099A1`, `0x509D43`,
/// `0x50924D`).
fn batch_slot(p: usize) -> Option<usize> {
    (p <= 1).then_some(p)
}

/// One placer call from `site`, or 0 without a list (the dispatchers' `test reg,reg; je` before each call).
fn call(placer: &mut dyn AmbientPlacer, rng: &mut Lcg, site: u32, slot: Option<usize>, args: Args) -> Result<i32, String> {
    let (count, flags, gate, reach, individual) = args;
    match slot {
        Some(slot) => placer.place(&PlaceRequest { site, slot, count, flags, gate, reach, individual }, rng),
        None => Ok(0),
    }
}

/// The vehicle batch's arguments (`gate` = [`BATCH_GATE`], `individual` = 1).
fn vehicle(count: i32, flags: u32, reach: f32) -> Args {
    (count, flags, BATCH_GATE, reach, true)
}

/// `FUN_00509680`: the vehicle batch. Each player in turn (while fewer than `n` are placed) gets at most `min(n, 2)`.
fn vehicle_batch(inp: &DensityInputs, st: &mut DensityState, rng: &mut Lcg, placer: &mut dyn AmbientPlacer, n: i32) -> Result<i32, String> {
    let per = if n > 2 { 2 } else { n };
    if n <= 0 {
        return Ok(0);
    }
    let mut placed = 0;
    let mut p = 0usize;
    while (p as i32) < inp.focus {
        if !above(inp.range[p], 250.0) {
            placed += if is_special(inp.mode[p]) {
                special(inp, st, rng, placer, p, per)?
            } else if !st.sparse {
                crowded(inp, st, rng, placer, p, per)?
            } else {
                thin(inp, st, rng, placer, p, per)?
            };
        }
        p += 1;
        if placed >= n {
            break;
        }
    }
    Ok(placed)
}

/// `FUN_00509700`: modes 7 and 8. Four timers; each one that fired calls the placer while fewer than `n` are placed and
/// resets to 0 whether or not anything was placed.
fn special(inp: &DensityInputs, st: &mut DensityState, rng: &mut Lcg, placer: &mut dyn AmbientPlacer, p: usize, n: i32) -> Result<i32, String> {
    for row in st.special.iter_mut() {
        row[p] += inp.dt;
    }
    let t = st.special;
    let fired = [t[0][p] > 0.25, t[1][p] > 0.15, t[2][p] > 0.39, f64::from(t[3][p]) > 0.29];
    let slot = batch_slot(p);
    let mut placed = 0;
    if fired[0] && n > 0 {
        placed = call(placer, rng, 0x5097F9, slot, vehicle(1, 0xA, 20.0))?;
        st.special[0][p] = 0.0;
    }
    if fired[1] && placed < n {
        placed += call(placer, rng, 0x509836, slot, vehicle(1, 8, 15.0))?;
        st.special[1][p] = 0.0;
    }
    if fired[2] && placed < n {
        placed += call(placer, rng, 0x509874, slot, vehicle(1, 0xE, 20.0))?;
        st.special[2][p] = 0.0;
    }
    if fired[3] && placed < n {
        placed += call(placer, rng, 0x5098B5, slot, vehicle(1, 0xC, 15.0))?;
        st.special[3][p] = 0.0;
    }
    Ok(placed)
}

/// `FUN_005098E0`: the flag clear. Four timers; mode 0 and every other mode (bar 7 / 8) run different call sets.
fn crowded(inp: &DensityInputs, st: &mut DensityState, rng: &mut Lcg, placer: &mut dyn AmbientPlacer, p: usize, n: i32) -> Result<i32, String> {
    for row in st.crowded.iter_mut() {
        row[p] += inp.dt;
    }
    let t = st.crowded;
    let fired = [t[0][p] > 0.1, t[1][p] > 0.5, t[2][p] > 0.79, f64::from(t[3][p]) > 2.89];
    let slot = batch_slot(p);
    let up_to_2 = |placed: i32| (n - placed).min(2);
    let mut placed = 0;
    if inp.mode[p] == 0 {
        if fired[3] && n > 0 && slot.is_some() && call(placer, rng, 0x5099F2, slot, vehicle(1, 6, 50.0))? != 0 {
            // 0x509A06: one counted, whatever the placer returned
            placed = 1;
            st.crowded[3][p] = 0.0;
        }
        if fired[0] {
            if placed < n {
                placed += call(placer, rng, 0x509A35, slot, vehicle(2, 2, 110.0))?;
            }
            st.crowded[0][p] = 0.0;
        }
        if fired[1] && placed < n {
            placed += call(placer, rng, 0x509A82, slot, vehicle(up_to_2(placed), 0xA, 110.0))?;
            st.crowded[1][p] = 0.0;
        }
        if fired[2] && placed < n {
            placed += call(placer, rng, 0x509ADA, slot, vehicle(up_to_2(placed), 2, 120.0))?;
            st.crowded[2][p] = 0.0;
        }
    } else {
        if fired[0] {
            if n > 0 {
                placed = call(placer, rng, 0x509B21, slot, vehicle(2, 0, 110.0))?;
                if placed < n {
                    placed += call(placer, rng, 0x509B4E, slot, vehicle(2, 2, 110.0))?;
                }
            }
            st.crowded[0][p] = 0.0;
        }
        if fired[1] && placed < n {
            placed += call(placer, rng, 0x509B97, slot, vehicle(up_to_2(placed), 0xA, 110.0))?;
            st.crowded[1][p] = 0.0;
        }
        if fired[2] && placed < n {
            placed += call(placer, rng, 0x509BE3, slot, vehicle(up_to_2(placed), 8, 115.0))?;
            st.crowded[2][p] = 0.0;
        }
        if fired[3] && placed < n {
            placed += call(placer, rng, 0x509C22, slot, vehicle(1, 0x16, 110.0))?;
            st.crowded[3][p] = 0.0;
        }
    }
    Ok(placed)
}

/// `FUN_00509C50` (`ecx` = the player): the flag set. Three timers; the arm is chosen by `band` against 6 and 15. A
/// timer resets only when its call placed something (some never reset). The first timer firing draws once from the
/// game LCG (`0x509CDF`), whatever arm runs.
fn thin(inp: &DensityInputs, st: &mut DensityState, rng: &mut Lcg, placer: &mut dyn AmbientPlacer, p: usize, n: i32) -> Result<i32, String> {
    for row in st.thin.iter_mut() {
        row[p] += inp.dt;
    }
    let t = st.thin;
    let f0 = f64::from(t[0][p]) > 1.6;
    let f1 = f64::from(t[1][p]) > 0.89;
    let f_draw = f0 && rng.next_unit() > 0.5;
    let f2 = t[2][p] > 1.0;
    let slot = batch_slot(p);
    let has_list = slot.is_some();
    let up_to_2 = |placed: i32| (n - placed).min(2);
    let band = inp.band[p];
    let mut placed = 0;
    if 6.0 > band {
        if f1 && n > 0 && has_list {
            let mut got = call(placer, rng, 0x509DA1, slot, vehicle(1, 6, 60.0))?;
            if got == 0 {
                got = call(placer, rng, 0x509DC4, slot, vehicle(1, 6, 70.0))?;
            }
            if got != 0 {
                st.thin[1][p] = 0.0;
                placed = 1;
            }
        }
        if f0 && placed < n && has_list {
            let got = call(placer, rng, 0x509E14, slot, vehicle(up_to_2(placed), 2, 100.0))?;
            if got != 0 {
                st.thin[0][p] = 0.0;
                placed += got;
            }
        }
        if f2 && placed < n && has_list {
            let got = call(placer, rng, 0x509E61, slot, vehicle(up_to_2(placed), 7, 110.0))?;
            if got != 0 {
                st.thin[0][p] = 0.0;
                placed += got;
            }
        }
        if f_draw && placed < n && has_list {
            let got = call(placer, rng, 0x509EBA, slot, vehicle(up_to_2(placed), 3, 120.0))?;
            if got != 0 {
                st.thin[2][p] = 0.0;
                placed += got;
            }
        }
    } else if band > 15.0 {
        if f0 && n > 0 && has_list {
            let got = call(placer, rng, 0x509F17, slot, vehicle(1, 8, 138.0))?;
            if got != 0 {
                placed = got;
                st.thin[0][p] = 0.0;
            }
        }
        if f_draw && placed < n && has_list {
            placed += call(placer, rng, 0x509F53, slot, vehicle(2, 8, 120.0))?;
        }
        if f1 && placed < n && has_list {
            let got = call(placer, rng, 0x509F87, slot, vehicle(1, 0xA, 140.0))?;
            if got != 0 {
                placed += got;
                st.thin[1][p] = 0.0;
            }
        }
        if f2 && placed < n {
            placed += call(placer, rng, 0x509FCE, slot, vehicle(1, 2, 130.0))?;
        }
    } else {
        if f0 && n > 0 {
            placed = call(placer, rng, 0x50A019, slot, vehicle(1, 0, 120.0))?;
            st.thin[0][p] = 0.0;
        }
        if f1 && placed < n {
            placed += call(placer, rng, 0x50A057, slot, vehicle(1, 2, 130.0))?;
            st.thin[1][p] = 0.0;
        }
    }
    Ok(placed)
}

/// `FUN_00509620`: the vehicle trickle. Each player not in mode 7 / 8 gets at most `min(n, 2)` from `0x509490`.
fn vehicle_trickle_walk(inp: &DensityInputs, st: &mut DensityState, rng: &mut Lcg, placer: &mut dyn AmbientPlacer, n: i32) -> Result<i32, String> {
    let per = if n > 2 { 2 } else { n };
    if n <= 0 {
        return Ok(0);
    }
    let mut placed = 0;
    let mut p = 0usize;
    while (p as i32) < inp.focus {
        if !is_special(inp.mode[p]) {
            placed += vehicle_trickle(inp, st, rng, placer, p, per)?;
        }
        p += 1;
        if placed >= n {
            break;
        }
    }
    Ok(placed)
}

/// `FUN_00509490` (`eax` = the player): one vehicle from the trickle list, trying the flags `10, 14, 16, 20` from a
/// start that advances every firing. Only a placement resets the timer (to a negative draw).
fn vehicle_trickle(inp: &DensityInputs, st: &mut DensityState, rng: &mut Lcg, placer: &mut dyn AmbientPlacer, p: usize, n: i32) -> Result<i32, String> {
    const FLAGS: [u32; 4] = [10, 14, 16, 20];
    if p > 2 {
        return Ok(0);
    }
    st.vehicle_trickle[p] += inp.dt;
    if !above(st.vehicle_trickle[p], 0.5) || n <= 0 {
        return Ok(0);
    }
    let reach = if st.sparse { 50.0 } else { 30.0 };
    let cursor = st.trickle_cursor[p].wrapping_add(1) % 4;
    st.trickle_cursor[p] = cursor;
    for k in 0..4 {
        let i = (k + cursor) % 4;
        let flags = *usize::try_from(i)
            .ok()
            .and_then(|i| FLAGS.get(i))
            .ok_or_else(|| format!("0x509567: trickle cursor {cursor} indexes below the flags table"))?;
        let got = call(placer, rng, 0x509576, Some(p + 2), (1, flags, 0.0, reach, true))?;
        if got != 0 {
            let u = rng.next_unit();
            st.vehicle_trickle[p] = u * if st.sparse { -2.0 } else { -0.25 };
            return Ok(got);
        }
    }
    Ok(0)
}

/// A per-player people dispatcher (`0x509240` / `0x5093E0`).
type PeopleEach = fn(&DensityInputs, &mut DensityState, &mut Lcg, &mut dyn AmbientPlacer, usize, i32) -> Result<i32, String>;

/// `FUN_005091E0` / `FUN_00509380`: the people batch / trickle walk. Each player not in mode 7 / 8 (or in it with
/// `range < 15`) gets `min(n, 2)` (`0x40B160`) from the per-player dispatcher.
fn people_walk(inp: &DensityInputs, st: &mut DensityState, rng: &mut Lcg, placer: &mut dyn AmbientPlacer, n: i32, each: PeopleEach) -> Result<i32, String> {
    if n <= 0 {
        return Ok(0);
    }
    let mut placed = 0;
    let mut p = 0usize;
    while (p as i32) < inp.focus {
        if !is_special(inp.mode[p]) || !at_least(inp.range[p], 15.0) {
            placed += each(inp, st, rng, placer, p, n.min(2))?;
        }
        p += 1;
        if placed >= n {
            break;
        }
    }
    Ok(placed)
}

/// `FUN_00509240` (`edi` = the player): a people batch firing draws a key `62 + 8u` and a count `min(draw & 3, 1)`,
/// calls the placer and always resets the timer to a negative draw.
fn people_batch(inp: &DensityInputs, st: &mut DensityState, rng: &mut Lcg, placer: &mut dyn AmbientPlacer, p: usize, n: i32) -> Result<i32, String> {
    if p > 2 {
        return Ok(0);
    }
    st.people_batch[p] += inp.dt;
    if !above(st.people_batch[p], 0.1) || n <= 0 {
        return Ok(0);
    }
    let reach = rng.next_unit() * 8.0 + 62.0;
    let count = (rng.next_draw() & 3).min(1) as i32;
    let got = call(placer, rng, 0x509326, batch_slot(p), (count, 0xA, 0.0, reach, false))?;
    st.people_batch[p] = rng.next_unit() * if st.sparse { -2.0 } else { -0.25 };
    Ok(got)
}

/// `FUN_005093E0` (`esi` = the player): people from the trickle list (key 8); always resets the timer to a negative
/// draw (`[0xDFDB5C]` = -1.0 when the flag is set).
fn people_trickle(inp: &DensityInputs, st: &mut DensityState, rng: &mut Lcg, placer: &mut dyn AmbientPlacer, p: usize, n: i32) -> Result<i32, String> {
    if p > 2 {
        return Ok(0);
    }
    st.people_trickle[p] += inp.dt;
    if !above(st.people_trickle[p], 0.5) || n <= 0 {
        return Ok(0);
    }
    let got = call(placer, rng, 0x50943B, Some(p + 2), (1, 0xA, 0.0, 8.0, false))?;
    st.people_trickle[p] = rng.next_unit() * if st.sparse { -1.0 } else { -0.25 };
    Ok(got)
}

/// The spawn-density **decay op**: halve every byte of a packed 4-byte spawn-history accumulator with
/// no cross-byte borrow — exactly PC `FUN_004e0510`'s `(word >> 1) & 0x7f7f7f7f`. Applied on each
/// sim-seconds overflow so recent-spawn history ages out (a zone that spawned recently is throttled).
pub fn decay_spawn_history(word: u32) -> u32 {
    (word >> 1) & 0x7f7f_7f7f
}

/// The traffic-control gate: given a zone's [`TrafficControl`] rule, may a unit on `faction`'s list
/// spawn? `banned`/`single` name the faction referenced by `BanFaction`/`SingleFaction` (data-authored
/// on the zone; `None` if the rule doesn't apply). Vehicles vs peds is read off [`SpawnFaction`].
///
/// Semantics from the `TrafficControlEnum` members (§9): `Default` all; `NoTraffic` none; `NoVehicles`
/// peds only; `NoPeds` vehicles only; `BanFaction` all but the banned one; `SingleFaction` only the one.
pub fn traffic_allows(
    control: TrafficControl,
    faction: SpawnFaction,
    banned: Option<SpawnFaction>,
    single: Option<SpawnFaction>,
) -> bool {
    match control {
        TrafficControl::Default => true,
        TrafficControl::NoTraffic => false,
        TrafficControl::NoVehicles => !faction.is_vehicle(),
        TrafficControl::NoPeds => faction.is_vehicle(),
        TrafficControl::BanFaction => banned != Some(faction),
        TrafficControl::SingleFaction => single == Some(faction),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The decay op halves each byte independently with no borrow across byte boundaries.
    #[test]
    fn decay_is_per_byte_halving() {
        // 0x01 in each byte → >>1 would borrow across bytes; the & 0x7f7f7f7f mask prevents it.
        assert_eq!(decay_spawn_history(0x0101_0101), 0x0000_0000);
        assert_eq!(decay_spawn_history(0xFFFF_FFFF), 0x7F7F_7F7F);
        assert_eq!(decay_spawn_history(0x80_80_80_80), 0x40_40_40_40);
        // A single byte 0x10 halves to 0x08; neighbours stay put.
        assert_eq!(decay_spawn_history(0x00_10_00_20), 0x00_08_00_10);
    }

    /// The traffic gate matches the `TrafficControlEnum` semantics for every member.
    #[test]
    fn traffic_gate_semantics() {
        use SpawnFaction::*;
        // Default: everything.
        assert!(traffic_allows(TrafficControl::Default, Vz, None, None));
        assert!(traffic_allows(TrafficControl::Default, Vehicle, None, None));
        // NoTraffic: nothing.
        assert!(!traffic_allows(TrafficControl::NoTraffic, Ped, None, None));
        // NoVehicles: peds yes, vehicles no.
        assert!(traffic_allows(TrafficControl::NoVehicles, Ped, None, None));
        assert!(!traffic_allows(TrafficControl::NoVehicles, Vehicle, None, None));
        // NoPeds: vehicles yes, peds no.
        assert!(!traffic_allows(TrafficControl::NoPeds, Ped, None, None));
        assert!(traffic_allows(TrafficControl::NoPeds, Vehicle, None, None));
        // BanFaction: all but the banned one.
        assert!(!traffic_allows(TrafficControl::BanFaction, Gur, Some(Gur), None));
        assert!(traffic_allows(TrafficControl::BanFaction, Vz, Some(Gur), None));
        // SingleFaction: only the one.
        assert!(traffic_allows(TrafficControl::SingleFaction, Chi, None, Some(Chi)));
        assert!(!traffic_allows(TrafficControl::SingleFaction, Vz, None, Some(Chi)));
    }

    /// The constants the dispatchers read, as the exe holds them (`.rdata`; the doubles at `0xBEB908..0xBEB930`).
    #[test]
    fn constants_are_the_exes_bits() {
        let f = [
            (0.25f32, 0x3E80_0000u32), // 0xBBC7EC
            (0.15, 0x3E19_999A),       // 0xB9C328
            (0.39, 0x3EC7_AE14),       // 0xBEB938
            (0.1, 0x3DCC_CCCD),        // 0xB92B58
            (0.79, 0x3F4A_3D71),       // 0xBEB928
            (BATCH_GATE, 0x40C0_0000), // 0xDFDB60
        ];
        for (v, bits) in f {
            assert_eq!(v.to_bits(), bits);
        }
        let d = [(2.89f64, 0x4007_1EB8_51EB_851Fu64), (0.29, 0x3FD2_8F5C_28F5_C28F), (1.6, 0x3FF9_9999_9999_999A), (0.89, 0x3FEC_7AE1_47AE_147B)];
        for (v, bits) in d {
            assert_eq!(v.to_bits(), bits);
        }
    }

    struct Refuse;
    impl AmbientPlacer for Refuse {
        fn place(&mut self, req: &PlaceRequest, _: &mut Lcg) -> Result<i32, String> {
            Err(format!("placer 0x508D90 not ported (site 0x{:08X})", req.site))
        }
    }

    fn inputs() -> DensityInputs {
        DensityInputs {
            players: 1,
            focus: 1,
            desired_vehicles: [2, 0, 0],
            desired_people: [2, 0, 0],
            live_vehicles: 0,
            live_people: 0,
            mode: [6, 0, 0],
            range: [0.0; 3],
            band: [0.0; 3],
            crowd: 0.0,
            people_off: 0,
            dt: 1.0 / 60.0,
        }
    }

    /// A placer error ends the frame as an error (the seam is loud when nothing answers it).
    #[test]
    fn a_placer_error_is_the_frames_error() {
        let mut st = DensityState { people_batch: [1.0; 3], ..DensityState::default() };
        let err = density_update(&inputs(), &mut st, &mut Lcg::new(1), &mut Refuse).unwrap_err();
        assert!(err.contains("0x00509326"), "{err}");
    }

    /// More players than the arrays hold is a hard error naming the read.
    #[test]
    fn four_players_is_an_error() {
        let mut st = DensityState::default();
        let inp = DensityInputs { players: 4, ..inputs() };
        assert!(density_update(&inp, &mut st, &mut Lcg::new(1), &mut Refuse).unwrap_err().starts_with("0x5051D0"));
    }

    /// NaN in `[0x1175D88]` sets the flag (`comiss` / `jbe` at `0x505211`).
    #[test]
    fn a_nan_crowd_sets_the_flag() {
        let mut st = DensityState::default();
        let inp = DensityInputs {
            desired_vehicles: [12, 0, 0],
            desired_people: [6, 0, 0],
            live_vehicles: 24,
            live_people: 6,
            crowd: f32::NAN,
            ..inputs()
        };
        density_update(&inp, &mut st, &mut Lcg::new(1), &mut Refuse).unwrap();
        assert!(st.sparse);
        let inp = DensityInputs { crowd: 9.99, ..inp };
        density_update(&inp, &mut st, &mut Lcg::new(1), &mut Refuse).unwrap();
        assert!(!st.sparse);
    }

    #[test]
    fn words_round_trip() {
        let mut w = [0u32; 45];
        for (i, v) in w.iter_mut().enumerate() {
            *v = 0x3F80_0000 + i as u32;
        }
        w[9] = 3;
        w[10] = u32::MAX;
        assert_eq!(DensityState::from_words(&w, true).to_words(), w);
    }

    /// Retail's start state (zero-filled `.data`, see [`DensityState`]) is the default.
    #[test]
    fn the_start_state_is_retail_zero() {
        assert_eq!(DensityState::default(), DensityState::from_words(&[0; 45], false));
        assert_eq!(DensityState::default().to_words(), [0; 45]);
    }
}
