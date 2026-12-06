//! `MIXR` — a character kit model's part mixer.
//!
//! A kit model (the crowd and faction soldier models: one container holding several heads, bodies
//! and accessories) carries a top-level `MIXR` marker whose children name its swappable **parts**,
//! say which parts may be shown together, and list **profiles** — the part sets a spawn template
//! may draw from. A template picks a profile through its `ModelMixerProfile` component, whose
//! payload is the profile's hash.
//!
//! Layout, as the exe's `MIXR` loader reads it (relocated body at `0x02461CB0` in `.securom`,
//! reached from the model chunk dispatcher's `cmp eax,'MIXR'` at `0x024622E5`):
//!
//! ```text
//! MIXR  marker
//!   INFO  6 bytes   u16 (skipped), u16 part_count -> mixer+0, u16 profile_count -> mixer+4
//!   NAME  part_count × u32         one HIER node hash per part -> mixer+0x14
//!   EXMX  part_count² × u8         row-major; 1 = the two parts may be shown together -> mixer+0x1C
//!   PROF  profile_count × { u32 profile hash -> mixer+0x18 ; part_count × u8 allowed -> mixer+0x20 }
//! ```
//!
//! A part is shown by its node's switch entering `visible` (`0x517FB5D1`): the spawn path at
//! `0x004D03F3` walks the selector's per-part bytes and, for each set byte, sets the part node's
//! state to `visible`. Every draw group of a kit hangs under exactly one part node.
//!
//! [`Mixr::outfits`] is a port of the exe's outfit enumeration — the outer loop at `0x006A1BEC` and
//! the recursive `FUN_00460710` — which builds, per profile, the list of part bitmasks the spawn-time
//! selector chooses from. Which entry a given spawn shows is decided by that selector
//! (`FUN_004609A0`, SecuROM-virtualized), [`OutfitSelector`] here.

use crate::orchestrator::{default_state_index, HierNode, StateMachine};
use crate::ucfx::{parse_ucfx_tree, UcfxNode};
use crate::ucfx_codec::{exact_len, leaf, marker, u16_at, u32_at};
use crate::worldentity::{Payload, SubKey, WorldEntity};
use std::collections::BTreeMap;

/// The `visible` switch state (`pandemic_hash_m2("visible")`) a shown part's node enters.
pub const STATE_VISIBLE: u32 = 0x517F_B5D1;

/// One profile: its hash and which parts it allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub hash: u32,
    pub allowed: Vec<bool>,
}

/// A decoded `MIXR`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mixr {
    /// `INFO`'s first u16, which the loader steps over.
    pub info_word: u16,
    /// One HIER node hash per part (`NAME`).
    pub parts: Vec<u32>,
    /// `compatible[a][b]`: parts `a` and `b` may be shown together (`EXMX` byte != 0).
    pub compatible: Vec<Vec<bool>>,
    pub profiles: Vec<Profile>,
}

impl Mixr {
    /// The `MIXR` of a model container, or `None` when it carries none. An error when a `MIXR` is
    /// present but not exactly `[INFO, NAME, EXMX, PROF]` with the lengths its counts imply.
    pub fn find(container: &[u8]) -> Result<Option<Mixr>, String> {
        let roots = parse_ucfx_tree(container)?;
        let found: Vec<&UcfxNode> = roots.iter().filter(|n| &n.tag == b"MIXR").collect();
        match found[..] {
            [] => Ok(None),
            [m] => Mixr::from_node(m).map(Some),
            _ => Err(format!("{} top-level MIXR rows; a model carries at most one", found.len())),
        }
    }

    fn from_node(n: &UcfxNode) -> Result<Mixr, String> {
        let kids = marker(n, b"MIXR", "top level")?;
        let tags: Vec<String> = kids.iter().map(UcfxNode::tag_str).collect();
        if tags != ["INFO", "NAME", "EXMX", "PROF"] {
            return Err(format!("MIXR is [{}]; it is [INFO, NAME, EXMX, PROF]", tags.join(", ")));
        }
        Mixr::from_bodies(
            leaf(&kids[0], b"INFO", "MIXR")?,
            leaf(&kids[1], b"NAME", "MIXR")?,
            leaf(&kids[2], b"EXMX", "MIXR")?,
            leaf(&kids[3], b"PROF", "MIXR")?,
        )
    }

    /// Decode from the four child bodies.
    pub fn from_bodies(info: &[u8], name: &[u8], exmx: &[u8], prof: &[u8]) -> Result<Mixr, String> {
        exact_len(info, 6, "MIXR INFO")?;
        let (info_word, n, p) = (u16_at(info, 0), u16_at(info, 2) as usize, u16_at(info, 4) as usize);
        // The enumerator keeps part sets as `1 << part` in one u32.
        if n > 32 {
            return Err(format!("MIXR INFO counts {n} parts; the exe's part masks hold 32"));
        }
        exact_len(name, 4 * n, &format!("MIXR NAME of {n} parts"))?;
        exact_len(exmx, n * n, &format!("MIXR EXMX of {n}x{n} parts"))?;
        exact_len(prof, p * (4 + n), &format!("MIXR PROF of {p} profiles over {n} parts"))?;
        let parts = (0..n).map(|i| u32_at(name, 4 * i)).collect();
        let compatible = (0..n).map(|a| (0..n).map(|b| exmx[a * n + b] != 0).collect()).collect();
        let profiles = (0..p)
            .map(|k| {
                let r = &prof[k * (4 + n)..(k + 1) * (4 + n)];
                Profile { hash: u32_at(r, 0), allowed: r[4..].iter().map(|&b| b != 0).collect() }
            })
            .collect();
        Ok(Mixr { info_word, parts, compatible, profiles })
    }

    /// The index of the profile with this hash.
    pub fn profile_index(&self, hash: u32) -> Option<usize> {
        self.profiles.iter().position(|p| p.hash == hash)
    }

    /// Every outfit the exe enumerates for profile `profile` (an index into [`Self::profiles`]), as
    /// part bitmasks (`1 << part`), in the order the exe stores them. Empty when the profile allows
    /// no part (the exe makes no call then).
    pub fn outfits(&self, profile: usize) -> Vec<u32> {
        self.outfit_picks(profile).iter().map(|picks| picks.iter().fold(0, |m, p| m | (1 << p.part))).collect()
    }

    /// [`Self::outfits`] as the picks each outfit makes, in the order the enumerator makes them:
    /// one part from each exclusion class it branched on, with that class's pivot as its slot
    /// ([`Pick`]). The classes an outfit passes through depend on its earlier picks — a head that
    /// rules out every hat has no hat class, and since `EXMX` is not symmetric a part can open a
    /// class of its own after a pick that leaves it available — so outfits differ in how many
    /// picks they make and at which position a slot comes.
    pub fn outfit_picks(&self, profile: usize) -> Vec<Vec<Pick>> {
        self.enumerate_profile(profile, None)
    }

    /// The run table the builder's top-level `FUN_00460710` call fills (mixer `+0x30[slot]`): for each
    /// member of the top-level exclusion class, in order, the index in [`Self::outfits`] at which that
    /// member's outfits start (`0x46086F`: the slot's list length before the member's recursion).
    /// Empty when the top-level call finds no class (`0x4607D8` skips the table).
    pub fn outfit_runs(&self, profile: usize) -> Vec<usize> {
        let mut runs = Vec::new();
        self.enumerate_profile(profile, Some(&mut runs));
        runs
    }

    fn enumerate_profile(&self, profile: usize, runs: Option<&mut Vec<usize>>) -> Vec<Vec<Pick>> {
        let n = self.parts.len();
        // Outer loop (0x006A1C03): start from every bit set, clear the parts the profile disallows,
        // pivot on the lowest allowed part.
        let mut avail = u32::MAX;
        for (c, &ok) in self.profiles[profile].allowed.iter().enumerate() {
            if !ok {
                avail ^= 1 << c;
            }
        }
        let mut out = Vec::new();
        if let Some(pivot) = (0..n).find(|&c| avail & (1 << c) != 0) {
            self.enumerate(avail, &mut Vec::new(), pivot, &mut out, runs);
        }
        out
    }

    /// `FUN_00460710(avail, chosen, pivot, profile, top)`: collect the pivot's exclusion class from
    /// the available parts, then branch on each member. `chosen` is the exe's part mask kept as the
    /// picks in the order they were made. `runs` is the top-level call's run table (`None` below it).
    fn enumerate(&self, avail: u32, chosen: &mut Vec<Pick>, pivot: usize, out: &mut Vec<Vec<Pick>>, mut runs: Option<&mut Vec<usize>>) {
        let n = self.parts.len();
        if pivot >= n {
            return;
        }
        let mut avail = avail;
        let mut class: Vec<usize> = Vec::new();
        let mut next: Option<usize> = None;
        for i in 0..n {
            let bit = 1u32 << i;
            if avail & bit == 0 {
                continue;
            }
            if !self.compatible[pivot][i] {
                // A class member is incompatible with the pivot and with every member so far.
                if class.iter().rev().any(|&j| self.compatible[j][i]) {
                    continue;
                }
                class.push(i);
                avail &= !bit;
            } else if next.is_none() {
                next = Some(i);
            }
        }
        if class.is_empty() {
            // 0x004607DC: the pivot's bit is added whether or not it was available.
            let mut worn = chosen.clone();
            worn.push(Pick { slot: pivot, part: pivot });
            out.push(worn);
            return;
        }
        for &c in &class {
            if let Some(runs) = runs.as_deref_mut() {
                runs.push(out.len());
            }
            chosen.push(Pick { slot: pivot, part: c });
            let mut rest = avail;
            for k in 0..n {
                if !self.compatible[c][k] {
                    rest &= !(1 << k);
                }
            }
            match next {
                Some(p) => self.enumerate(rest, chosen, p, out, None),
                None => out.push(chosen.clone()),
            }
            chosen.pop();
        }
    }

    /// The parts of an outfit bitmask, as indices.
    pub fn parts_of(&self, outfit: u32) -> Vec<usize> {
        (0..self.parts.len()).filter(|&i| outfit & (1 << i) != 0).collect()
    }

    /// A template's profile index and that profile's outfits, in the exe's order. An error when the
    /// template's `ModelMixerProfile` names no profile of this kit (retail's `OC Soldier (Bench Press)`
    /// carries the allied kit's).
    pub fn template_outfits(&self, t: &KitTemplate) -> Result<(usize, Vec<u32>), String> {
        let pi = self.profile_index(t.profile).ok_or_else(|| {
            format!("template {:?} picks profile 0x{:08X}, which this kit does not carry", t.label(), t.profile)
        })?;
        Ok((pi, self.outfits(pi)))
    }

    /// [`Self::template_outfits`] as [`Self::outfit_picks`].
    pub fn template_picks(&self, t: &KitTemplate) -> Result<(usize, Vec<Vec<Pick>>), String> {
        let (pi, _) = self.template_outfits(t)?;
        Ok((pi, self.outfit_picks(pi)))
    }

    /// Outfit number `n` — counted from 1, as `--render-outfit "<template>#n"` takes it — as one
    /// listing line: `#n: parts [..]`.
    pub fn outfit_line(&self, n: usize, outfit: u32) -> String {
        format!("#{n}: parts {:?}", self.parts_of(outfit))
    }

    /// The state index per switch node of `sm` that shows exactly `outfit`: the node's `visible`
    /// state for a worn part, its default state otherwise. Mirrors the spawn loop at `0x004D03F3`,
    /// which looks each worn part's node up in the model's HIER and, when found, sets that node's
    /// state to `visible`; a worn part whose node is not in the HIER is passed over there too.
    /// An error when a worn part's node is in the HIER but no switch node of `sm` gives it a
    /// `visible` state — the exe's setter for that case is not read.
    pub fn outfit_node_states(&self, sm: &StateMachine, hier: &[HierNode], outfit: u32) -> Result<Vec<usize>, String> {
        let mut chosen: Vec<usize> = sm.nodes.iter().map(default_state_index).collect();
        for p in self.parts_of(outfit) {
            let node = self.parts[p];
            if !hier.iter().any(|h| h.hash == node) {
                continue;
            }
            let slot = sm
                .nodes
                .iter()
                .position(|n| n.name_hash == node)
                .ok_or_else(|| format!("part {p} node 0x{node:08X} is in the HIER but no switch node controls it"))?;
            chosen[slot] = sm.nodes[slot]
                .states
                .iter()
                .position(|s| s.name_hash == STATE_VISIBLE)
                .ok_or_else(|| format!("part {p} node 0x{node:08X}'s switch has no visible state"))?;
        }
        Ok(chosen)
    }
}

/// A kit model's spawn-time outfit selector: the mixer's per-slot outfit lists and cursors (mixer
/// `+0x24`, `+0x28` counts, `+0x2C` cursors) and the PC selector `FUN_004609A0` over them, which the
/// ModelName listener's complete calls once per activation of a human wearing the model
/// (`FUN_004CFED0`, call `0x4D03E1`: ecx = model resource `+0xC8`, edi = `ModelMixerProfile`).
///
/// Slot `1 + i` holds [`Mixr::outfits`]`(i)`; slot 0 is never filled (the builder's loop
/// `0x6A1C03..0x6A1CA4` passes `slot = profile + 1`). Run on the mid-mission capture's OC Soldier kit
/// mixer by the notes emulator (`npc_actors/gates/g3_selector_emu.py`), the selector returns the
/// profile slot's mask at its cursor and advances the cursor, wrapping to 0 after the last entry; a
/// profile the kit does not list selects slot 0, and an empty slot 0 gives every part (`0xFFFFFFFF`)
/// without moving a cursor. A listed profile whose slot is empty falls back to slot 0 the same way
/// (the Xbox selector `FUN_82291AA8`; no PC kit read has such a profile).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutfitSelector {
    lists: Vec<Vec<u32>>,
    cursors: Vec<usize>,
}

impl OutfitSelector {
    /// A selector over the per-slot outfit lists `lists` (slot 0 first, each in its stored order),
    /// every cursor at 0. The stored order is not [`Mixr::outfits`]' order: the loader interleaves
    /// and shuffles each list with the game LCG (`FUN_004603A0`).
    pub fn from_lists(lists: Vec<Vec<u32>>) -> OutfitSelector {
        OutfitSelector { cursors: vec![0; lists.len()], lists }
    }

    /// The per-slot outfit lists, slot 0 first.
    pub fn lists(&self) -> &[Vec<u32>] {
        &self.lists
    }

    /// Slot `slot`'s cursor.
    pub fn cursor(&self, slot: usize) -> usize {
        self.cursors[slot]
    }

    /// Set slot `slot`'s cursor (a selector restored to a captured mixer's state).
    pub fn set_cursor(&mut self, slot: usize, cursor: usize) {
        self.cursors[slot] = cursor;
    }

    /// The part mask the next activation of a human with `ModelMixerProfile` `profile` shows, and
    /// the cursor advance it makes.
    pub fn select(&mut self, mixr: &Mixr, profile: u32) -> u32 {
        let slot = mixr.profile_index(profile).map_or(0, |i| i + 1);
        let slot = if self.lists[slot].is_empty() { 0 } else { slot };
        if self.lists[slot].is_empty() {
            return u32::MAX;
        }
        let mask = self.lists[slot][self.cursors[slot]];
        self.cursors[slot] = (self.cursors[slot] + 1) % self.lists[slot].len();
        mask
    }
}

/// `FUN_004603A0(eax = run table, src, dst, total)`: the outfit list of one profile in the order the
/// builder stores it. `runs` is [`Mixr::outfit_runs`] (each run's first index in `list`, the list being
/// [`Mixr::outfits`]); `draw` is the game LCG's integer draw (`Lcg::next_draw`, two steps of
/// `DAT_00DFCBAC`, `0x460510..0x46052D`).
///
/// Each run's indices are shuffled in run order — per element `k`, `j = draw() % len` and indices `k`
/// and `j` swap (`0x460510..0x46054F`; a run of one still draws once) — so the call makes
/// `2 * list.len()` LCG steps. The list is then interleaved: rounds over the runs in order take
/// each run's next index (`0x460572`); after the last run, while the runs' remaining counts differ
/// from run 0's, one more index is taken from the LAST run whose remaining count exceeds run 0's, or
/// from run 0 when none does (`0x4605AE..0x46061E`: `cmovg` against the fixed run-0 count). Once the
/// remaining counts all equal run 0's the extra step stops for the rest of the call.
///
/// Errors where the exe's result is undefined: no runs (the top-level class was empty), runs that do
/// not ascend to at most `list.len()`.
pub fn shuffle_outfit_list(draw: &mut dyn FnMut() -> u32, runs: &[usize], list: &[u32]) -> Result<Vec<u32>, String> {
    let total = list.len();
    let n = runs.len();
    if n == 0 || total == 0 {
        return Err(format!("outfit shuffle over {n} runs and {total} outfits; the exe's table is empty"));
    }
    let mut lens = Vec::with_capacity(n);
    for i in 0..n {
        let end = if i + 1 < n { runs[i + 1] } else { total };
        if runs[i] > end || end > total {
            return Err(format!("outfit run {i} starts at {} and ends at {end} of {total} outfits", runs[i]));
        }
        lens.push(end - runs[i]);
    }
    let mut perm: Vec<Vec<usize>> = Vec::with_capacity(n);
    for i in 0..n {
        let len = lens[i];
        let mut p: Vec<usize> = (runs[i]..runs[i] + len).collect();
        for k in 0..len {
            let j = (draw() as usize) % len;
            p.swap(k, j);
        }
        perm.push(p);
    }
    let mut cursor = vec![0usize; n];
    let mut out = Vec::with_capacity(total);
    let (mut run, mut scan) = (0usize, true);
    let take = |r: usize, cursor: &mut [usize], out: &mut Vec<u32>| -> Result<(), String> {
        let at = *perm[r].get(cursor[r]).ok_or_else(|| format!("outfit run {r} has no index left at {}", cursor[r]))?;
        out.push(list[at]);
        cursor[r] += 1;
        Ok(())
    };
    loop {
        if cursor[run] < lens[run] {
            take(run, &mut cursor, &mut out)?;
        }
        if run + 1 < n {
            run += 1;
        } else {
            if scan {
                let rem0 = lens[0] - cursor[0];
                let (mut pick, mut unequal) = (0, false);
                for r in 1..n {
                    let rem = lens[r] - cursor[r];
                    unequal |= rem != rem0;
                    if rem > rem0 {
                        pick = r;
                    }
                }
                scan = unequal;
                if unequal {
                    take(pick, &mut cursor, &mut out)?;
                }
            }
            run = 0;
        }
        if out.len() >= total {
            return Ok(out);
        }
    }
}

/// `FUN_004602C0(ecx = count, src, dst)`: a plain permutation of one outfit list with the game LCG. The index table
/// `perm[i] = i` (`0x4602F0`), then per element `i` in order `j = draw() % count` and `perm[i]`, `perm[j]` swap
/// (`0x460310..0x46034F`, two steps of `DAT_00DFCBAC` per element, written back at `0x460351`); then `dst[perm[i]] =
/// src[i]` (`0x460370..0x460384`): a scatter, not a gather.
///
/// The count is clamped to 0x400 (`0x4602D5`): a longer list would leave the rest of `dst` (fresh allocator memory) unwritten,
/// which is an error here, not a value.
pub fn permute_outfit_list(draw: &mut dyn FnMut() -> u32, list: &[u32]) -> Result<Vec<u32>, String> {
    let n = list.len();
    if n > 0x400 {
        return Err(format!("0x004602D5: an outfit list of {n} entries; the permutation covers 1024 and leaves the rest of the list unwritten"));
    }
    let mut perm: Vec<usize> = (0..n).collect();
    for i in 0..n {
        let j = (draw() as usize) % n;
        perm.swap(i, j);
    }
    let mut out = vec![0u32; n];
    for (i, &at) in perm.iter().enumerate() {
        out[at] = list[i];
    }
    Ok(out)
}

/// The MIXR loader's post-step `0x02F90000` (plain x86 in `.securom`, `edi` = the mixer), which stores each slot's outfit
/// list in its final order. `slots` is, slot 0 first, each slot's list as the builder made it and its run table (the
/// starts [`Mixr::outfit_runs`] gives). Per slot in order (`0x2F90003..0x2F900E1`): an empty list stays empty and draws
/// nothing; a run table of more than one run (`[table + 0x80] > 1`, `0x2F9007B`) takes the shuffle
/// [`shuffle_outfit_list`] (`FUN_004603A0`), else the permutation [`permute_outfit_list`] (`FUN_004602C0`). Gate G3c runs
/// the post-step from the bytes on constructed mixers.
pub fn store_outfit_lists(draw: &mut dyn FnMut() -> u32, slots: &[(Vec<u32>, Vec<usize>)]) -> Result<Vec<Vec<u32>>, String> {
    let mut out = Vec::with_capacity(slots.len());
    for (list, runs) in slots {
        out.push(if list.is_empty() {
            Vec::new()
        } else if runs.len() > 1 {
            shuffle_outfit_list(draw, runs, list)?
        } else {
            permute_outfit_list(draw, list)?
        });
    }
    Ok(out)
}

impl Mixr {
    /// The mixer's selector as its model resource leaves the loader: slot 0 empty, slot `1 + p` profile `p`'s outfits
    /// ([`Self::outfits`], the builder `0x6A1BF0` / `FUN_00460710`) stored by the post-step [`store_outfit_lists`] with
    /// `draw`, the game LCG; every cursor at 0.
    pub fn selector(&self, draw: &mut dyn FnMut() -> u32) -> Result<OutfitSelector, String> {
        let mut slots = vec![(Vec::new(), Vec::new())];
        for p in 0..self.profiles.len() {
            slots.push((self.outfits(p), self.outfit_runs(p)));
        }
        Ok(OutfitSelector::from_lists(store_outfit_lists(draw, &slots)?))
    }
}

/// One pick of an outfit ([`Mixr::outfit_picks`]): `part`, from the exclusion class whose pivot is
/// `slot` (the part the enumerator collected the class around).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pick {
    pub slot: usize,
    pub part: usize,
}

/// The part `outfit` picks from the slot holding `slot` (a slot of [`slots`]), or `None` when it
/// makes no pick there.
pub fn pick_in(outfit: &[Pick], slot: &[usize]) -> Option<usize> {
    outfit.iter().find(|p| slot.contains(&p.part)).map(|p| p.part)
}

/// The slots of a profile's outfits ([`Mixr::outfit_picks`]): the exclusion classes the outfits
/// pick from, a class being the parts picked with one pivot, and classes that share a part joined
/// into one slot. Which parts are left for a class depends on earlier picks, so one class can be
/// reached through different pivots (retail `pr_hum_super_thug`: `{12, 13, 14}` from pivot 12,
/// just `{14}` from pivot 14 after a head that rules out 12 and 13). In order of their lowest
/// part, each holding its parts in the order the outfits first pick them.
pub fn slots(picks: &[Vec<Pick>]) -> Vec<Vec<usize>> {
    let mut classes: Vec<(usize, Vec<usize>)> = Vec::new();
    for p in picks.iter().flatten() {
        match classes.iter_mut().find(|(s, _)| *s == p.slot) {
            Some((_, parts)) if parts.contains(&p.part) => {}
            Some((_, parts)) => parts.push(p.part),
            None => classes.push((p.slot, vec![p.part])),
        }
    }
    let mut out: Vec<Vec<usize>> = Vec::new();
    for (_, class) in classes {
        let (shared, mut rest): (Vec<Vec<usize>>, Vec<Vec<usize>>) =
            out.into_iter().partition(|s| s.iter().any(|p| class.contains(p)));
        let mut joined: Vec<usize> = Vec::new();
        for p in shared.into_iter().flatten().chain(class) {
            if !joined.contains(&p) {
                joined.push(p);
            }
        }
        rest.push(joined);
        out = rest;
    }
    out.sort_by_key(|s| s.iter().min().copied());
    out
}

/// The outfit (an index into `picks`) whose pick from `slot` (a slot of [`slots`]) is `part` —
/// `None` for no pick from it — and that keeps the most of `from`'s picks from the other `slots`;
/// the first such outfit in the exe's order. `None` when no outfit picks `part` from `slot`.
pub fn nearest_pick(picks: &[Vec<Pick>], slots: &[Vec<usize>], from: &[Pick], slot: &[usize], part: Option<usize>) -> Option<usize> {
    let kept = |outfit: &[Pick]| {
        slots.iter().filter(|s| s.as_slice() != slot && pick_in(outfit, s) == pick_in(from, s)).count()
    };
    picks
        .iter()
        .enumerate()
        .filter(|(_, o)| pick_in(o, slot) == part)
        // `max_by_key` keeps the LAST of equal keys; the reversal makes it the first.
        .rev()
        .max_by_key(|(_, o)| kept(o))
        .map(|(i, _)| i)
}

/// One template of the resident `worldentity` that names a model: its key, `Name`, `ModelName`,
/// `ModelMixerProfile` (0 when it carries none), `FactionMarker`, `FaceFXActor` and riders.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KitTemplate {
    pub key: u32,
    pub name: Option<String>,
    pub model: u32,
    pub profile: u32,
    /// The template's `FactionMarker`: `pandemic_hash_m2` of the faction's HUD icon name
    /// (`HUD_faction_AN`, `_CH`, `_CV`, `_GR`, `_OC`, `_PR`, `_VZ` in retail). It belongs to the
    /// template, not the model: one kit model is worn by templates of different factions.
    pub faction: Option<u32>,
    /// The `facefxactor` asset of the template's face: `HumanAnimationSystem` record `+8`, which PC
    /// `0x65ae10` reads as `FaceFXActor` and every actor resolver of the exe asks for (bind
    /// `0x5adb4d`, the component ctor `0x686aa6`). `None` when the field is 0 or the template has no
    /// such record: the game then has no face to bind. It is not the model's name: `pmc_hum_jen`
    /// wears `pmc_hum_jennifer`.
    pub face_actor: Option<u32>,
    /// The template keys its `Rider` records seat (record `+4`), one per seat hash (record `+0`) in the
    /// order the container adds them.
    pub riders: Vec<u32>,
}

impl KitTemplate {
    /// The template's `Name`, or its key in hex when it has none.
    pub fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| format!("0x{:08X}", self.key))
    }
}

/// Every template with a `ModelName`, in key order. An error when a `ModelName`,
/// `ModelMixerProfile` or `FactionMarker` payload is not one u32, or a key carries two different
/// values of one of them.
pub fn kit_templates(we: &WorldEntity) -> Result<Vec<KitTemplate>, String> {
    let u32_values = |class: &str| -> Result<BTreeMap<u32, u32>, String> {
        let mut out: BTreeMap<u32, u32> = BTreeMap::new();
        for c in we.groups_of(class) {
            for r in &c.records {
                let v = match &r.payload {
                    Payload::Fixed(b) if b.len() == 4 => u32_at(b, 0),
                    p => return Err(format!("{class}: payload {p:?} is not one u32")),
                };
                for &k in &r.keys {
                    if let Some(old) = out.insert(k, v) {
                        if old != v {
                            return Err(format!("{class}: key 0x{k:08X} has 0x{old:08X} and 0x{v:08X}"));
                        }
                    }
                }
            }
        }
        Ok(out)
    };
    let models = u32_values("ModelName")?;
    let profiles = u32_values("ModelMixerProfile")?;
    let factions = u32_values("FactionMarker")?;
    let mut names: BTreeMap<u32, String> = BTreeMap::new();
    for (n, keys) in we.names()? {
        for &k in keys {
            names.insert(k, n.clone());
        }
    }
    let mut faces: BTreeMap<u32, u32> = BTreeMap::new();
    for c in we.groups_of("HumanAnimationSystem") {
        for r in &c.records {
            let face = match &r.payload {
                Payload::Fixed(b) if b.len() == 0x34 => u32_at(b, 8),
                p => return Err(format!("HumanAnimationSystem: payload {p:?} is not the 0x34-byte record")),
            };
            for &k in &r.keys {
                if let Some(old) = faces.insert(k, face) {
                    if old != face {
                        return Err(format!("HumanAnimationSystem: key 0x{k:08X} has FaceFXActor 0x{old:08X} and 0x{face:08X}"));
                    }
                }
            }
        }
    }
    // One row per (template, seat hash): the reader `0x63B670` adds each record under its word 0
    // ([`WorldEntity::link_rows`], container `0xDF8388`), so a later record for a seat rewrites the row.
    let mut riders: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for (k, rows) in we.link_rows("Rider", SubKey::Word(0))? {
        let seated = rows
            .into_iter()
            .map(|r| match r.record.len() {
                8 => Ok(u32_at(r.record, 4)),
                n => Err(format!("Rider: template 0x{k:08X}: a record of {n} bytes is not a seat hash and a template key")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        riders.insert(k, seated);
    }
    Ok(models
        .iter()
        .map(|(&key, &model)| KitTemplate {
            key,
            name: names.get(&key).cloned(),
            model,
            profile: profiles.get(&key).copied().unwrap_or(0),
            faction: factions.get(&key).copied(),
            face_actor: faces.get(&key).copied().filter(|&f| f != 0),
            riders: riders.remove(&key).unwrap_or_default(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    // The allied elite kit 0x4D4F42B5's MIXR bodies, copied from retail vz.wad (block c31659).
    // Parts: 0-4 heads, 5/6 upper bodies, 7 lower body, 8/9 and 11 gear, 10 glasses, 12 helmet,
    // 13 a node with no geometry.
    const INFO: [u8; 6] = [0x01, 0x00, 0x0E, 0x00, 0x02, 0x00];
    const NAME: [u32; 14] = [
        0x0B7460D1, 0x720AA71A, 0xCC95CB33, 0xCA70CB6A, 0xEE710F17, 0x43D76F47, 0x19D96BC0, 0x7FAF4D16, 0x641CE36F,
        0x5A1F1248, 0xF822EED0, 0x19AA2340, 0x9D64FBAD, 0x244DDF2E,
    ];
    const EXMX: [[u8; 14]; 14] = [
        [0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1],
        [0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1],
        [0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1],
        [0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1],
        [0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1],
        [1, 1, 1, 1, 1, 0, 0, 1, 1, 1, 1, 1, 1, 1],
        [1, 1, 1, 1, 1, 0, 0, 1, 1, 1, 1, 1, 1, 1],
        [1, 1, 1, 1, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1],
        [1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 1, 1, 1, 1],
        [1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 1, 1, 1, 1],
        [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 1, 1],
        [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 1],
        [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 1],
        [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0],
    ];
    const JUNGLE: (u32, [u8; 14]) = (0x351013C5, [0, 0, 0, 1, 0, 1, 1, 1, 1, 1, 1, 0, 1, 1]);
    const NIGHT_VISION: (u32, [u8; 14]) = (0xF79D3014, [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 1, 0, 1]);

    fn elite() -> Mixr {
        let name: Vec<u8> = NAME.iter().flat_map(|h| h.to_le_bytes()).collect();
        let exmx: Vec<u8> = EXMX.iter().flatten().copied().collect();
        let mut prof = Vec::new();
        for (h, flags) in [JUNGLE, NIGHT_VISION] {
            prof.extend_from_slice(&h.to_le_bytes());
            prof.extend_from_slice(&flags);
        }
        Mixr::from_bodies(&INFO, &name, &exmx, &prof).expect("decode")
    }

    #[test]
    fn decodes_the_elite_kit() {
        let m = elite();
        assert_eq!(m.parts.len(), 14);
        assert_eq!(m.profiles.len(), 2);
        assert_eq!(m.profile_index(0xF79D3014), Some(1));
        assert!(m.compatible[10][12] && !m.compatible[11][12] && !m.compatible[3][3]);
    }

    #[test]
    fn jungle_elite_outfits() {
        // One head (3), one of the two upper bodies, the lower body, one of 8/9, glasses, helmet, 13.
        let m = elite();
        let got: Vec<Vec<usize>> = m.outfits(0).iter().map(|&o| m.parts_of(o)).collect();
        assert_eq!(
            got,
            vec![
                vec![3, 5, 7, 8, 10, 12, 13],
                vec![3, 5, 7, 9, 10, 12, 13],
                vec![3, 6, 7, 8, 10, 12, 13],
                vec![3, 6, 7, 9, 10, 12, 13],
            ]
        );
    }

    #[test]
    fn a_template_resolves_to_its_profile_outfits() {
        let m = elite();
        let jungle = KitTemplate { key: 0x8000_6E40, name: Some("Jungle Elite".into()), model: 0x4D4F_42B5, profile: 0x3510_13C5, ..Default::default() };
        let (pi, outfits) = m.template_outfits(&jungle).unwrap();
        assert_eq!((pi, outfits.len()), (0, 4));
        assert_eq!(m.outfit_line(1, outfits[0]), "#1: parts [3, 5, 7, 8, 10, 12, 13]");

        let stray = KitTemplate { key: 0x1234, model: 0x4D4F_42B5, profile: 0xDEAD_BEEF, ..Default::default() };
        assert_eq!(stray.label(), "0x00001234");
        assert_eq!(
            m.template_outfits(&stray).unwrap_err(),
            "template \"0x00001234\" picks profile 0xDEADBEEF, which this kit does not carry"
        );
    }

    #[test]
    fn night_vision_elite_outfits() {
        // Any of the five heads × two upper bodies × two gear pieces, always with the lower body,
        // the night-vision piece 11 and 13 — and never the glasses (10) or helmet (12).
        let m = elite();
        let got = m.outfits(1);
        assert_eq!(got.len(), 20);
        for o in &got {
            let p = m.parts_of(*o);
            assert_eq!(p.iter().filter(|&&i| i <= 4).count(), 1, "{p:?}");
            assert!(p.contains(&7) && p.contains(&11) && p.contains(&13), "{p:?}");
            assert!(!p.contains(&10) && !p.contains(&12), "{p:?}");
        }
        assert_eq!(m.parts_of(got[0]), vec![0, 5, 7, 8, 11, 13]);
    }

    fn hier_of(hashes: &[u32]) -> Vec<HierNode> {
        hashes
            .iter()
            .enumerate()
            .map(|(index, &hash)| HierNode {
                index,
                hash,
                parent: None,
                local: [0.0; 16],
                bbox_min: [0.0; 3],
                bbox_max: [0.0; 3],
            })
            .collect()
    }

    /// Each kit switch node has the states `[0x0ACE072A, visible]` with no init script (retail elite kit).
    fn kit_machine(nodes: &[u32]) -> StateMachine {
        use crate::orchestrator::{StateDef, SwitchNodeDef};
        StateMachine {
            switch_slots: nodes.to_vec(),
            nodes: nodes
                .iter()
                .map(|&n| SwitchNodeDef {
                    name_hash: n,
                    states: vec![
                        StateDef { name_hash: 0x0ACE_072A, ..Default::default() },
                        StateDef { name_hash: STATE_VISIBLE, ..Default::default() },
                    ],
                })
                .collect(),
        }
    }

    #[test]
    fn picks_are_the_outfits_in_pick_order() {
        let m = elite();
        for profile in 0..m.profiles.len() {
            let picks = m.outfit_picks(profile);
            let masks: Vec<u32> = picks.iter().map(|o| o.iter().fold(0, |m, p| m | (1 << p.part))).collect();
            assert_eq!(masks, m.outfits(profile));
        }
        // Night vision: a head, an upper body, the lower body, a gear piece, the night-vision piece
        // and 13, picked in that order, each from the class of the lowest part it could be.
        let first: Vec<(usize, usize)> = m.outfit_picks(1)[0].iter().map(|p| (p.slot, p.part)).collect();
        assert_eq!(first, vec![(0, 0), (5, 5), (7, 7), (8, 8), (11, 11), (13, 13)]);
    }

    #[test]
    fn slots_are_the_classes_in_pivot_order() {
        let m = elite();
        assert_eq!(slots(&m.outfit_picks(1)), vec![vec![0, 1, 2, 3, 4], vec![5, 6], vec![7], vec![8, 9], vec![11], vec![13]]);
    }

    /// `pr_hum_super_thug` in small: one class reached from pivot 12 as `{12, 14}` and, after a
    /// head that rules out 12, from pivot 14 as `{14}` — one slot.
    #[test]
    fn classes_sharing_a_part_are_one_slot() {
        let o = |parts: &[(usize, usize)]| parts.iter().map(|&(slot, part)| Pick { slot, part }).collect::<Vec<_>>();
        let picks = vec![o(&[(0, 0), (12, 12)]), o(&[(0, 0), (12, 14)]), o(&[(0, 2), (14, 14)])];
        assert_eq!(slots(&picks), vec![vec![0, 2], vec![12, 14]]);
        assert_eq!(pick_in(&picks[2], &[12, 14]), Some(14));
    }

    /// Retail `civ_hum_super_business`'s hats in small: heads 0/1, body 2, hat 3, part 4. Hat 3
    /// allows 4 but 4 rules out 3 (`EXMX` is not symmetric), so after the hat 4 opens a class of
    /// its own: head 1 picks `[1, 2, 3, 4]`. Head 0 rules out the hat, so 4 follows the body:
    /// `[0, 2, 4]`. 4 is one slot either way.
    #[test]
    fn a_part_keeps_its_slot_at_any_pick_position() {
        let c = |rows: [[u8; 5]; 5]| rows.iter().map(|r| r.iter().map(|&b| b != 0).collect()).collect();
        let m = Mixr {
            info_word: 1,
            parts: vec![0; 5],
            compatible: c([
                [0, 0, 1, 0, 1],
                [0, 0, 1, 1, 1],
                [1, 1, 0, 1, 1],
                [0, 1, 1, 0, 1],
                [1, 1, 1, 0, 0],
            ]),
            profiles: vec![Profile { hash: 0, allowed: vec![true; 5] }],
        };
        let picks = m.outfit_picks(0);
        let parts: Vec<Vec<usize>> = picks.iter().map(|o| o.iter().map(|p| p.part).collect()).collect();
        assert_eq!(parts, vec![vec![0, 2, 4], vec![1, 2, 3, 4]]);
        assert_eq!(slots(&picks), vec![vec![0, 1], vec![2], vec![3], vec![4]]);
        assert_eq!(pick_in(&picks[0], &[3]), None);
        assert_eq!(pick_in(&picks[0], &[4]), Some(4));
        assert_eq!(pick_in(&picks[1], &[4]), Some(4));
    }

    #[test]
    fn nearest_pick_keeps_the_other_slots() {
        // Slots 0 (heads 0/1), 2 (2/3), 4 (4/5/6).
        let o = |parts: &[(usize, usize)]| parts.iter().map(|&(slot, part)| Pick { slot, part }).collect::<Vec<_>>();
        let picks = vec![
            o(&[(0, 0), (2, 2), (4, 4)]),
            o(&[(0, 0), (2, 3), (4, 4)]),
            o(&[(0, 1), (2, 2)]),
            o(&[(0, 1), (2, 3), (4, 5)]),
            o(&[(0, 1), (2, 3), (4, 6)]),
        ];
        let s = slots(&picks);
        assert_eq!(s, vec![vec![0, 1], vec![2, 3], vec![4, 5, 6]]);
        // From [0, 3, 4], head 1 keeps the 3: the first outfit doing so is [1, 3, 5].
        assert_eq!(nearest_pick(&picks, &s, &picks[1], &s[0], Some(1)), Some(3));
        // From [1, 3, 6], 2 keeps head 1: [1, 2].
        assert_eq!(nearest_pick(&picks, &s, &picks[4], &s[1], Some(2)), Some(2));
        // "No pick from the last slot" is [1, 2].
        assert_eq!(nearest_pick(&picks, &s, &picks[4], &s[2], None), Some(2));
        // Ties go to the first outfit in the exe's order.
        assert_eq!(nearest_pick(&picks, &s, &[], &s[2], Some(4)), Some(0));
        assert_eq!(nearest_pick(&picks, &s, &picks[0], &s[0], Some(7)), None);
    }

    #[test]
    fn outfit_node_states_show_the_worn_parts() {
        let m = elite();
        // The 13 real part nodes have switches and HIER nodes; part 13 (0x244DDF2E) has neither.
        let sm = kit_machine(&NAME[..13]);
        let hier = hier_of(&NAME[..13]);
        let outfit = m.outfits(0)[0]; // [3, 5, 7, 8, 10, 12, 13]
        let chosen = m.outfit_node_states(&sm, &hier, outfit).expect("states");
        let visible: Vec<usize> = (0..chosen.len()).filter(|&i| chosen[i] == 1).collect();
        assert_eq!(visible, vec![3, 5, 7, 8, 10, 12]);
    }

    #[test]
    fn outfit_node_states_refuse_a_part_without_a_switch() {
        let m = elite();
        let sm = kit_machine(&NAME[1..13]); // part 0's node lost its switch
        let hier = hier_of(&NAME[..13]);
        let err = m.outfit_node_states(&sm, &hier, 1 << 0).unwrap_err();
        assert!(err.contains("no switch node"), "{err}");
    }

    /// The run table starts one run at each head of the top-level class: the outfit at a run's start
    /// picks that head first, the one before it the previous head.
    #[test]
    fn outfit_runs_start_at_each_top_level_member() {
        let m = elite();
        for profile in 0..2 {
            let picks = m.outfit_picks(profile);
            let runs = m.outfit_runs(profile);
            assert_eq!(runs[0], 0);
            assert!(!runs.is_empty() && runs.windows(2).all(|w| w[0] < w[1]), "{runs:?}");
            // Jungle allows one head (3), night vision all five.
            assert_eq!(runs.len(), if profile == 0 { 1 } else { 5 }, "profile {profile}: {runs:?}");
            for (i, &r) in runs.iter().enumerate() {
                assert_eq!(picks[r][0].slot, picks[0][0].slot);
                if i > 0 {
                    assert_ne!(picks[r][0].part, picks[r - 1][0].part, "run {i} starts where the top-level member changes");
                }
            }
            assert_eq!(picks.len(), m.outfits(profile).len());
        }
    }

    /// Hand-worked: runs of 2 and 1 outfits, draws 1, 1 (run 0: index swaps 0<->1, then 1<->1) and 0
    /// (run 1). Round 1 takes run 0's first index (1) and run 1's (2); run 0 has 1 left against its
    /// own 1, run 1 has 0, so the extra step takes run 0's second index (0).
    #[test]
    fn shuffle_outfit_list_interleaves_and_takes_the_extra_from_run_zero() {
        let mut draws = [1u32, 1, 0].into_iter();
        let mut draw = || draws.next().expect("one draw per outfit");
        let out = shuffle_outfit_list(&mut draw, &[0, 2], &[10, 20, 30]).unwrap();
        assert_eq!(out, vec![20, 30, 10]);
        assert!(draws.next().is_none(), "3 outfits, 3 draws");
    }

    /// The extra index comes from the last run holding more than run 0.
    #[test]
    fn shuffle_outfit_list_extra_comes_from_the_last_longer_run() {
        let mut draw = || 0u32;
        // Runs of 1, 3, 2 outfits; draw 0 swaps each index with the run's first, leaving the runs
        // [0], [3, 1, 2], [5, 4]. Round 1 takes 0, 3, 5; run 0 is empty and runs 1 and 2 hold 2 and 1,
        // so the extra comes from run 2 (the last above run 0's count), 4. Round 2 takes 1; then
        // only run 1 is above run 0's count: 2.
        let out = shuffle_outfit_list(&mut draw, &[0, 1, 4], &[0, 1, 2, 3, 4, 5]).unwrap();
        assert_eq!(out, vec![0, 3, 5, 4, 1, 2]);
    }

    #[test]
    fn shuffle_outfit_list_refuses_an_empty_table() {
        let mut draw = || 0u32;
        assert!(shuffle_outfit_list(&mut draw, &[], &[1]).is_err());
        assert!(shuffle_outfit_list(&mut draw, &[0, 2], &[1]).unwrap_err().contains("run 0"));
    }

    /// Hand-worked: draws 2, 0, 2 over three outfits swap perm 0<->2 ([2, 1, 0]), 1<->0 ([1, 2, 0]), 2<->2; then
    /// dst[perm[i]] = src[i] scatters 10 to 1, 20 to 2, 30 to 0.
    #[test]
    fn permute_outfit_list_swaps_then_scatters() {
        let mut draws = [2u32, 0, 2].into_iter();
        let mut draw = || draws.next().expect("one draw per outfit");
        assert_eq!(permute_outfit_list(&mut draw, &[10, 20, 30]).unwrap(), vec![30, 10, 20]);
        assert!(draws.next().is_none(), "3 outfits, 3 draws");
        let mut none = || -> u32 { panic!("an empty list draws nothing") };
        assert!(permute_outfit_list(&mut none, &[]).unwrap().is_empty());
        assert!(permute_outfit_list(&mut || 0, &[0; 0x401]).unwrap_err().contains("0x004602D5"));
    }

    /// The post-step's dispatch: an empty slot draws nothing, one run (or none) permutes, several runs shuffle.
    #[test]
    fn store_outfit_lists_picks_the_permutation_or_the_shuffle_per_slot() {
        let mut n = 0u32;
        let mut draw = || {
            n += 1;
            0
        };
        let slots = vec![(vec![], vec![]), (vec![1, 2], vec![0]), (vec![3, 4, 5], vec![0, 1]), (vec![6], vec![])];
        let out = store_outfit_lists(&mut draw, &slots).unwrap();
        // draw 0 everywhere: the permutation leaves [1, 2] (swap 0<->0, 1<->0 -> perm [1, 0], scatter 1 to 1, 2 to 0)
        assert_eq!(out, vec![vec![], vec![2, 1], shuffle_outfit_list(&mut || 0, &[0, 1], &[3, 4, 5]).unwrap(), vec![6]]);
        assert_eq!(n, 6, "one draw per stored outfit");
    }

    #[test]
    fn refuses_a_wrong_length() {
        let err = Mixr::from_bodies(&INFO, &[0; 52], &[0; 196], &[0; 36]).unwrap_err();
        assert!(err.contains("NAME of 14 parts"), "{err}");
    }
}
