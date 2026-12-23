//! The animation node graph's core: the blend node's tracks, the clip sampler, the clip-event queue
//! and the playback-rate draw (`blend_graph.md` §0.4, §0.5 of the NPC-actors notes,
//! <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/blend_graph.md>).
//!
//! Every function here is the exe's, gated by `tests/graph_gates.rs` against the bytes run in the notes
//! emulator (`gates/a1a_graph_emu.py`): Blend Update `0x7386A0`, fade in `0x738360`, fade out `0x7383C0`,
//! remove `0x7387A0`, track allocation `0x738500` (and `0x7385A0`, the same routine with the weight fixed
//! at 1.0); sampler Advance `0x745680` with the event window `0x67AF20` and the queue push `0x67BE70`;
//! the rate draw `0x743950`; Blend Evaluate `0x736EC0` ([`Blend::evaluate`]); GlobalSRT Fixup Evaluate
//! `0x744120` ([`GlobalSrt`]). The Result node (`0x738980`) has no arithmetic: it hands its input's pose
//! on. All arithmetic is the scalar `f32` SSE the exe uses, in the exe's order of operations; the
//! reciprocal square root and the CRT sine and cosine are x87 / double routines, evaluated in `f64`
//! (x87 precision control 53 bits, the main thread's control word `0x027F`).

use mercs2_formats::anim_select::LookupRow;
use std::rc::Rc;

/// Track flag `+0x1E` bit 3: the track fades IN (its eased weight follows the rising curve).
pub const TRACK_FADING_IN: u8 = 0x08;
/// Track flag bit 4: the track is released when its weight reaches zero (`0x738754`).
pub const TRACK_RELEASE: u8 = 0x10;
/// Track flag bit 5: the slot holds a track (`0x738512`, `0x7387AF`).
pub const TRACK_ALLOCATED: u8 = 0x20;

/// `[0xB977F8]`: a track whose weight times eased weight is below this is not drawn, and is released
/// when flagged.
pub const WEIGHT_EPSILON: f32 = f32::from_bits(0x38D1_B717);
/// `[0xBEABFC]` = 1/7: one step of the rate draw's permutation table.
const RATE_STEP: f32 = f32::from_bits(0x3E12_4925);
/// The permutation the rate draw indexes with `(guid ^ clip) & 7` (`0x743967..0x74398C`).
const RATE_PERM: [u8; 8] = [5, 2, 7, 1, 4, 0, 6, 3];
/// The clip hash `FUN_00743CD0` starts every lookup with (`0x743CE5`): "no clip".
pub const NO_CLIP: u32 = 0x9D88_6544;

/// `FUN_00743950`: the playback rate of one clip on one entity, in `[min, max]`:
/// `min + (max - min) * perm[(guid ^ clip) & 7] / 7` — the same for every play of that pair — and
/// `min` when the range is a point (`ucomiss`-equal at `0x743953`).
pub fn draw_playback_rate(guid: u32, clip: u32, min: f32, max: f32) -> f32 {
    if min == max {
        return min;
    }
    let step = f32::from(RATE_PERM[((guid ^ clip) & 7) as usize]) * RATE_STEP;
    step * (max - min) + min
}

/// The playback rate the sampler binding `FUN_00743D80` (`0x743DE7..0x743E12`) sets for a lookup
/// row: 1.0 unless the row's range is positive and ordered (`min > 0` and `max >= min`), then the
/// pair's draw. A row without a range (`-1`, the table's default) plays at 1.0.
pub fn binding_rate(guid: u32, clip: u32, min: f32, max: f32) -> f32 {
    if min > 0.0 && max >= min {
        draw_playback_rate(guid, clip, min, max)
    } else {
        1.0
    }
}

/// `FUN_00743CD0` for one handle past its key, the one lookup both stance nodes' Inits make (the civilian node's four, the
/// soldier cache fill's 29): the row the query keeps (`None` when none survives, or when the winner's `CharacterName` is
/// neither the key's nor the default) answers [`ClipLookup::NONE`] with no draw (`0x743D08`, `0x743D1E`); a row draws
/// two steps of the game LCG `rng` (`mercs2_core::random::Lcg::next_draw`, the game's one stream) and picks one clip of
/// its list, with the row's rate range (`0x743D25..0x743D70`). A row with an empty list is an error: the exe divides by
/// its zero count (`div edi` at `0x743D53`).
pub fn row_lookup(row: Option<&LookupRow>, rng: &mut mercs2_core::random::Lcg) -> Result<ClipLookup, String> {
    let Some(row) = row else { return Ok(ClipLookup::NONE) };
    if row.clips.is_empty() {
        return Err(format!("0x743D53: AnimationLookup row of handle 0x{:08X} lists no clip; the exe divides by its zero count", row.handle));
    }
    Ok(ClipLookup { clip: row.clip_at(rng.next_draw()), min: row.min_time_scale, max: row.max_time_scale })
}

/// The C runtime's (`msvcr80`) `%.3f` of a double, the text `sprintf` writes at `0x738687`. The runtime converts the value to
/// 17 significant decimal digits first and rounds that digit string (half up) at the third decimal, so digits past the
/// 17th are zeros and a tie in the digit string rounds up.
fn fixed3(x: f64) -> String {
    let sign = if x.is_sign_negative() { "-" } else { "" };
    if x.is_infinite() {
        return format!("{sign}1.#IO");
    }
    if x.is_nan() {
        let bits = x.to_bits();
        let kind = if bits == 0xFFF8_0000_0000_0000 {
            return "-1.#IO".to_string();
        } else if bits & 0x0008_0000_0000_0000 != 0 {
            "Q"
        } else {
            "S"
        };
        return format!("{sign}1.#{kind}O");
    }
    let a = x.abs();
    if a == 0.0 {
        return format!("{sign}0.000");
    }
    let sci = format!("{a:.16e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let mut digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).map(|b| b - b'0').collect();
    let mut decpt: i32 = exp.parse::<i32>().unwrap_or(0) + 1;
    let keep = decpt + 3;
    if keep < 17 {
        let round_up = usize::try_from(keep).ok().and_then(|k| digits.get(k)).is_some_and(|&d| d >= 5);
        digits.truncate(usize::try_from(keep).unwrap_or(0));
        if round_up {
            let mut k = digits.len();
            loop {
                if k == 0 {
                    digits.insert(0, 1);
                    decpt += 1;
                    break;
                }
                k -= 1;
                if digits[k] == 9 {
                    digits[k] = 0;
                } else {
                    digits[k] += 1;
                    break;
                }
            }
        }
    }
    let digit_at = |k: i32| usize::try_from(k).ok().and_then(|k| digits.get(k)).copied().unwrap_or(0);
    let mut out = String::from(sign);
    if decpt <= 0 {
        out.push('0');
    } else {
        for k in 0..decpt {
            out.push(char::from(b'0' + digit_at(k)));
        }
    }
    out.push('.');
    for j in 1..=3 {
        out.push(char::from(b'0' + digit_at(decpt - 1 + j)));
    }
    out
}

/// One track of a blend node (`0x24` bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    /// `+0x04`: the node feeding the track (its output port), `None` when unconnected.
    pub source: Option<u32>,
    /// `+0x08`: fade progress in `[0, 1]`.
    pub progress: f32,
    /// `+0x0C`: fade rate per second; 0 = no fade running.
    pub rate: f32,
    /// `+0x10`: the eased weight the progress maps to.
    pub eased: f32,
    /// `+0x14`: the track's own weight.
    pub weight: f32,
    /// `+0x18`: per-bone weights, `None` = 1.0 everywhere.
    pub mask: Option<Vec<f32>>,
    /// `+0x1E`: [`TRACK_FADING_IN`], [`TRACK_RELEASE`], [`TRACK_ALLOCATED`] and the blend mode in the low 3 bits.
    pub flags: u8,
    /// `+0x20`: the blend's owner.
    pub owner: u32,
}

impl Track {
    /// A slot no track occupies.
    pub fn free() -> Track {
        Track { source: None, progress: 0.0, rate: 0.0, eased: 0.0, weight: 0.0, mask: None, flags: 0, owner: 0 }
    }

    /// The weight the blend applies: own weight times eased weight.
    pub fn effective_weight(&self) -> f32 {
        self.weight * self.eased
    }

    /// `0x738360` (fade in over `duration` seconds). A duration under [`WEIGHT_EPSILON`] is instant.
    pub fn fade_in(&mut self, duration: f32) {
        if WEIGHT_EPSILON > duration {
            self.flags |= TRACK_FADING_IN;
            self.rate = 0.0;
            self.progress = 1.0;
            self.eased = 1.0;
            return;
        }
        if self.flags & TRACK_FADING_IN == 0 {
            self.progress = 1.0 - self.progress;
        }
        self.flags |= TRACK_FADING_IN;
        self.rate = 1.0 / duration;
    }

    /// The inline fade-in of the stance nodes (`0x739B44..0x739B6A`, `0x739C9B..`): the progress flips when
    /// the track was not fading in, the flag is set and the rate is the given one.
    pub fn start_fade_in(&mut self, rate: f32) {
        if self.flags & TRACK_FADING_IN == 0 {
            self.progress = 1.0 - self.progress;
        }
        self.flags |= TRACK_FADING_IN;
        self.rate = rate;
    }

    /// The inline fade-out of the stance nodes (`0x73A000..0x73A079`): the progress flips when the track
    /// was fading in, the flag is cleared and the rate is the given one.
    pub fn start_fade_out(&mut self, rate: f32) {
        if self.flags & TRACK_FADING_IN != 0 {
            self.progress = 1.0 - self.progress;
        }
        self.flags &= !TRACK_FADING_IN;
        self.rate = rate;
    }

    /// `0x738290` (`edi` = the track, the skeleton's bone count `[[block+4]+0x10]`): a mask smaller than the bone count is freed
    /// (`0x7382AA`, `+0x18` cleared), a missing one is allocated at `bone_count` entries with the count word `+0x1C` set to it
    /// (`0x7382BC..0x7382E8`), then the first `bone_count` entries take `fill` (`0x738300..0x73830E`). A larger mask a track
    /// already holds stays, with its larger count.
    pub fn fill_mask(&mut self, bone_count: usize, fill: f32) -> Result<(), String> {
        if matches!(&self.mask, Some(m) if m.len() < bone_count) {
            self.mask = None;
        }
        let mask = self.mask.get_or_insert_with(|| vec![0.0; bone_count & 0xFFFF]);
        if mask.len() < bone_count {
            return Err(format!("0x738300: a {bone_count}-bone mask in an allocation of {} entries (the count word is 16 bits)", mask.len()));
        }
        mask[..bone_count].fill(fill);
        Ok(())
    }

    /// `0x738320` (`ecx` = the track, `eax` = the skeleton block, stack: bone index, weight): the one bone's weight in the mask.
    /// A missing mask, or one smaller than the skeleton's bone count (`0x738323`, `0x738333`), is first filled with 1.0 by
    /// `0x738290` ([`Track::fill_mask`], `fld1` at `0x738335`); then `mask[index] = weight` (`0x73834E`). The exe checks no
    /// bound on `index`: one past the mask is a heap overrun, an error here.
    pub fn set_bone_weight(&mut self, bone_count: usize, index: u32, weight: f32) -> Result<(), String> {
        let short = match &self.mask {
            None => true,
            Some(m) => m.len() < bone_count,
        };
        if short {
            self.fill_mask(bone_count, 1.0)?;
        }
        let mask = self.mask.as_mut().ok_or_else(|| "0x738341: the mask is missing after the fill".to_string())?;
        let len = mask.len();
        let slot = mask.get_mut(index as usize).ok_or_else(|| format!("0x73834E: bone index {index} writes past a mask of {len} entries"))?;
        *slot = weight;
        Ok(())
    }

    /// `0x7381D0(skeleton, table)` (`eax` = the track): the per-bone weight mask from a `{bone hash, weight}` table (zero
    /// hash ends it). A mask smaller than the skeleton's `bone_count` (`[[skeleton+4]+0x10]`) is freed (`0x7381F2`, then the
    /// SecuROM forwarder `0x5484D3` clears `+0x18`); a missing one is allocated at `bone_count` entries, the count kept in
    /// the 16-bit word `+0x1C` (`0x73820A`), so a larger mask a track already holds stays, with its larger count. The first
    /// `bone_count` entries are set to 0.0 (`0x738290` with `fldz`), then each table entry whose hash the skeleton's table
    /// finds (`0x8242B0`, else `+0x24`) at a non-negative value takes its weight. The exe writes `mask[value]` with no bound
    /// check: a value past the mask is a heap overrun, an error here.
    pub fn set_bone_mask(&mut self, bone_count: usize, table: &[(u32, f32)], bones: &BoneTable) -> Result<(), String> {
        self.fill_mask(bone_count, 0.0)?;
        let mask = self.mask.as_mut().ok_or_else(|| "0x7381D0: the mask is missing after the fill".to_string())?;
        for &(hash, weight) in table {
            let value = bones.lookup(hash);
            if (value as i32) < 0 {
                continue;
            }
            let len = mask.len();
            let slot = mask.get_mut(value as usize).ok_or_else(|| format!("0x73826F: bone 0x{hash:08X} -> {value} writes past a mask of {len} entries"))?;
            *slot = weight;
        }
        Ok(())
    }

    /// `0x7383C0` (fade out). The progress flips (`p := 1 - p`) when a fade in was running, so the
    /// eased weight continues from where it was.
    pub fn fade_out(&mut self, duration: f32) {
        if WEIGHT_EPSILON > duration {
            self.flags &= !TRACK_FADING_IN;
            self.progress = 1.0;
            self.eased = 0.0;
            self.rate = 0.0;
            return;
        }
        if self.flags & TRACK_FADING_IN != 0 {
            self.progress = 1.0 - self.progress;
        }
        self.flags &= !TRACK_FADING_IN;
        self.rate = 1.0 / duration;
    }
}

/// A blend node's tracks: a fixed array of slots and the list of active ones in the order they were
/// activated (`+0x28` array, `+0x2C` active pointers, `+0x6C` maximum, `+0x6D` count, `+0x6E` the one
/// active track that carries weight).
#[derive(Clone, Debug, PartialEq)]
pub struct Blend {
    slots: Vec<Track>,
    active: Vec<usize>,
    single: Option<usize>,
    owner: u32,
    /// `+0x70`: the node's name, the constructor's stack argument (`0x738435`); `None` is a null pointer.
    name: Option<String>,
}

impl Blend {
    /// An empty blend of `max_tracks` slots (`0x738420`: count 0, single none, no name).
    pub fn new(max_tracks: usize, owner: u32) -> Blend {
        Blend { slots: vec![Track::free(); max_tracks], active: Vec::new(), single: None, owner, name: None }
    }

    /// The blend with the name `+0x70` holds.
    pub fn with_name(mut self, name: &str) -> Blend {
        self.name = Some(name.to_string());
        self
    }

    /// `0x738630` (vtable `0xBD2DA0` slot 7): the node's description, `sprintf(0x198E0E8, "Blend %s max=%d", name, max)`
    /// with the signed byte `+0x6C` as the maximum. A null name prints as the C runtime's `(null)`.
    pub fn describe(&self) -> String {
        format!("Blend {} max={}", self.name.as_deref().unwrap_or("(null)"), self.slots.len() as u8 as i8)
    }

    /// `0x738660` (vtable `0xBD2DA0` slot 8): the description of the active track at `index`,
    /// `sprintf(0x19C5E10, "Track weight=%.3f", double(weight * eased))`; the product is one single-precision multiply
    /// (`0x73866D`). An index past the active list reads a pointer the exe does not have: an error.
    pub fn describe_track(&self, index: usize) -> Result<String, String> {
        let slot = *self.active.get(index).ok_or_else(|| format!("0x738664: active track {index} of {}", self.active.len()))?;
        Ok(format!("Track weight={}", fixed3(f64::from(self.slots[slot].effective_weight()))))
    }

    /// A blend holding `slots` with the first `active` of them... in the given active order, for a state
    /// read from a capture or a gate row. `single` is the active-list index `+0x6E` holds.
    pub fn from_state(slots: Vec<Track>, active: Vec<usize>, single: Option<usize>, owner: u32) -> Result<Blend, String> {
        if let Some(&bad) = active.iter().find(|&&s| s >= slots.len()) {
            return Err(format!("blend active list names slot {bad} of {}", slots.len()));
        }
        Ok(Blend { slots, active, single, owner, name: None })
    }

    /// `0x738500`: take the first free slot as a fully faded-in track of weight `weight`
    /// (progress 1, eased 1, flags `(old & 0xE8) | 0x28`, no source, no rate, no mask) and activate it.
    /// `0x7385A0` is this routine with `weight` = 1.0 (`[0xB9B664]`); its callers pass 1.0.
    /// An error when every slot is taken: the exe then appends a null track to the active list.
    pub fn add_track(&mut self, weight: f32) -> Result<usize, String> {
        let slot = self
            .slots
            .iter()
            .position(|t| t.flags & TRACK_ALLOCATED == 0)
            .ok_or_else(|| format!("blend of {} tracks is full; the exe's 0x738500 appends a null track", self.slots.len()))?;
        let t = &mut self.slots[slot];
        t.progress = 1.0;
        t.eased = 1.0;
        t.rate = 0.0;
        t.weight = weight;
        t.source = None;
        t.mask = None;
        t.flags = (t.flags & 0xE8) | 0x28;
        t.owner = self.owner;
        self.active.push(slot);
        Ok(slot)
    }

    /// The slot array.
    pub fn slots(&self) -> &[Track] {
        &self.slots
    }

    /// The slot array, writable (a graph connects sources and masks here).
    pub fn slots_mut(&mut self) -> &mut [Track] {
        &mut self.slots
    }

    /// The slots of the active tracks, in active order.
    pub fn active(&self) -> &[usize] {
        &self.active
    }

    /// The active-list index of the one track that carries weight, when exactly one does (`+0x6E`).
    pub fn single(&self) -> Option<usize> {
        self.single
    }

    /// `0x7386A0`: advance every active track's fade by `dt`, re-ease it, release the flagged tracks
    /// that have faded out, and record which one track carries weight. Returns the sources of the
    /// released tracks, which the exe detaches from their output lists (`0x736950`).
    ///
    /// A fade that passes progress 1 stops there (rate 0). The eased weight is the smoothstep of the
    /// progress: `3p² - 2p³` when fading in, `2p³ - 3p² + 1` when out. Tracks with no fade running
    /// keep their eased weight.
    pub fn update(&mut self, dt: f32) -> Vec<u32> {
        let mut detached = Vec::new();
        if self.active.is_empty() {
            self.single = None;
            return detached;
        }
        let mut weighted = 0usize;
        let mut single: Option<usize> = self.single;
        let mut pos: u8 = 0;
        loop {
            let slot = self.active[usize::from(pos)];
            let t = &mut self.slots[slot];
            if t.rate != 0.0 {
                t.progress = t.rate * dt + t.progress;
                if t.progress > 1.0 {
                    t.progress = 1.0;
                    t.rate = 0.0;
                }
                let p = t.progress;
                let p2 = p * p;
                let p3 = p * p2;
                t.eased = if t.flags & TRACK_FADING_IN != 0 { p3 * -2.0 + p2 * 3.0 } else { p3 * 2.0 + p2 * -3.0 + 1.0 };
            }
            if WEIGHT_EPSILON > t.weight * t.eased {
                if t.flags & TRACK_RELEASE != 0 {
                    if let Some(s) = self.remove(usize::from(pos)) {
                        detached.push(s);
                    }
                    pos = pos.wrapping_sub(1);
                }
            } else {
                weighted += 1;
                single = Some(usize::from(pos));
            }
            pos = pos.wrapping_add(1);
            if usize::from(pos) >= self.active.len() {
                break;
            }
        }
        self.single = if weighted == 1 { single } else { None };
        detached
    }

    /// `0x7387A0`: drop the active track at active index `pos` — free its mask, clear its
    /// allocated flag, take the last active entry into its place — and return the source it was fed
    /// by, which the caller detaches.
    fn remove(&mut self, pos: usize) -> Option<u32> {
        let slot = self.active[pos];
        let t = &mut self.slots[slot];
        if t.flags & TRACK_ALLOCATED != 0 {
            t.mask = None;
            t.flags &= !TRACK_ALLOCATED;
        }
        let source = t.source.take();
        let last = self.active.len() - 1;
        self.active[pos] = self.active[last];
        self.active.truncate(last);
        source
    }
}

/// One bone of a node's output pose: the `0x30` bytes the graph passes between nodes, three 4-lane
/// vectors (the fourth lane is carried through every sum and product).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BonePose {
    /// `+0x00`.
    pub translation: [f32; 4],
    /// `+0x10`: x y z w.
    pub rotation: [f32; 4],
    /// `+0x20`.
    pub scale: [f32; 4],
}

impl BonePose {
    /// All twelve lanes zero: the accumulator `0x736F70` clears.
    pub const ZERO: BonePose = BonePose { translation: [0.0; 4], rotation: [0.0; 4], scale: [0.0; 4] };
}

/// A node's output pose, shared by the nodes that read it.
pub type PoseRef = Rc<Vec<BonePose>>;

impl Blend {
    /// `0x736EC0 Evaluate`: the pose of the blend. With one weighted track (`+0x6E`) its source's pose
    /// is passed through untouched, whatever the track's mode and mask. Otherwise each mode-0 track
    /// whose weight (`weight * eased`) exceeds [`WEIGHT_EPSILON`] is summed per bone with the bone's
    /// weight `mask[bone] * weight` (bones below the epsilon are skipped): translation, scale and
    /// quaternion are accumulated scaled by it, the quaternion flipped into the accumulator's
    /// hemisphere first (the sign of the 4-dot decides, `-0 - w` when negative); the bone's weights are
    /// totalled. Then per bone with a total above the epsilon translation and scale are divided by it
    /// and the quaternion normalised (`1 / sqrt` of the squared length in x87 doubles, 0 for a zero
    /// length); a bone with less weight takes `reference`'s bone.
    ///
    /// `source_pose` is asked for the pose of a track's source node, once per track that needs it, in
    /// active order: a weightless track's source is never asked for (it is neither evaluated nor
    /// sampled).
    ///
    /// Then the second pass (`0x737423..0x73817F`, gate A20) runs the weighted tracks in an additive mode (low flag bits 1 or
    /// 2) in active order on the normalised result: mode 1 applies the track's pose on top ([`add_bone`]), mode 2 takes it
    /// off ([`remove_bone`]), each mixed in by the bone's weight ([`mix_bone`]).
    pub fn evaluate<F>(&self, reference: &[BonePose], mut source_pose: F) -> Result<PoseRef, String>
    where
        F: FnMut(u32) -> Result<PoseRef, String>,
    {
        let source_of = |slot: usize| self.slots[slot].source.ok_or_else(|| format!("blend track in slot {slot} carries weight and has no source"));
        if let Some(i) = self.single {
            let slot = *self.active.get(i).ok_or_else(|| format!("blend single index {i} of {} active tracks", self.active.len()))?;
            return source_pose(source_of(slot)?);
        }
        let n = reference.len();
        let mut acc = vec![BonePose::ZERO; n];
        let mut totals = vec![0.0f32; n];
        for &slot in &self.active {
            let t = &self.slots[slot];
            if t.flags & 7 != 0 {
                continue;
            }
            let w = t.weight * t.eased;
            if !(w > WEIGHT_EPSILON) {
                continue;
            }
            let src = source_pose(source_of(slot)?)?;
            if src.len() < n {
                return Err(format!("blend track in slot {slot}: the source pose has {} bones, the skeleton {n}", src.len()));
            }
            for j in 0..n {
                let m = match &t.mask {
                    Some(mask) => *mask.get(j).ok_or_else(|| format!("blend track in slot {slot}: mask of {} bones, the skeleton {n}", mask.len()))?,
                    None => 1.0,
                };
                let wb = m * w;
                if !(wb > WEIGHT_EPSILON) {
                    continue;
                }
                let (s, a) = (&src[j], &mut acc[j]);
                let add_scaled = |acc: &mut [f32; 4], src: &[f32; 4], by: f32| {
                    for (d, v) in acc.iter_mut().zip(src) {
                        *d = *v * by + *d;
                    }
                };
                add_scaled(&mut a.translation, &s.translation, wb);
                add_scaled(&mut a.scale, &s.scale, wb);
                let dot = ((a.rotation[3] * s.rotation[3] + a.rotation[2] * s.rotation[2]) + a.rotation[1] * s.rotation[1])
                    + a.rotation[0] * s.rotation[0];
                let sign_weight = if 0.0 > dot { -0.0 - wb } else { wb };
                add_scaled(&mut a.rotation, &s.rotation, sign_weight);
                totals[j] += wb;
            }
        }
        for ((a, &total), r) in acc.iter_mut().zip(&totals).zip(reference) {
            if total > WEIGHT_EPSILON {
                let inv = 1.0 / total;
                for v in a.translation.iter_mut().chain(a.scale.iter_mut()) {
                    *v *= inv;
                }
                let q = a.rotation;
                let len2 = ((q[3] * q[3] + q[1] * q[1]) + q[2] * q[2]) + q[0] * q[0];
                let inv_len = if len2 == 0.0 { 0.0 } else { (1.0f64 / f64::from(len2).sqrt()) as f32 };
                for (d, v) in a.rotation.iter_mut().zip(q) {
                    *d = inv_len * v;
                }
            } else {
                *a = *r;
            }
        }
        for &slot in &self.active {
            let t = &self.slots[slot];
            let mode = t.flags & 7;
            if mode != 1 && mode != 2 {
                continue;
            }
            let w = t.weight * t.eased;
            if !(w > WEIGHT_EPSILON) {
                continue;
            }
            let src = source_pose(source_of(slot)?)?;
            if src.len() < n {
                return Err(format!("blend track in slot {slot}: the source pose has {} bones, the skeleton {n}", src.len()));
            }
            for (j, a) in acc.iter_mut().enumerate() {
                let m = match &t.mask {
                    Some(mask) => *mask.get(j).ok_or_else(|| format!("blend track in slot {slot}: mask of {} bones, the skeleton {n}", mask.len()))?,
                    None => 1.0,
                };
                let wb = m * w;
                if !(wb > WEIGHT_EPSILON) {
                    continue;
                }
                // Mode 2's two dot products add in the orders of `0x7378F0..0x737932` and `0x737B00..0x737B27`.
                let moved = if mode == 1 { add_bone(&src[j], a) } else { remove_bone(&src[j], a, |x, y, z| (z + x) + y, |x, y, z| (y + x) + z) };
                mix_bone(a, &moved, wb);
            }
        }
        Ok(Rc::new(acc))
    }
}

/// A mode 1 track's bone of the second pass (`0x73753B..0x7378A4`): the delta `d` applied on the accumulated bone `a`, `d * a`
/// (rotation composed unnormalised, scales multiplied per lane), in the exe's operation order.
fn add_bone(d: &BonePose, a: &BonePose) -> BonePose {
    let [a0, a1, a2, a3] = a.translation;
    let [qx, qy, qz, qw] = a.rotation;
    let [t0, t1, t2, t3] = d.translation;
    let [sx, sy, sz, sw] = d.rotation;
    let k = sw * sw - 0.5;
    let dot = (sz * a2 + sy * a1) + sx * a0;
    let e0 = sx * dot + k * a0;
    let e1 = sy * dot + k * a1;
    let e2 = sz * dot + k * a2;
    let e3 = sw * dot + k * a3;
    BonePose {
        translation: [
            t0 + ((sy * a2 - sz * a1) * sw + e0) * 2.0,
            t1 + ((sz * a0 - sx * a2) * sw + e1) * 2.0,
            t2 + ((sx * a1 - sy * a0) * sw + e2) * 2.0,
            t3 + (sw * 0.0 + e3) * 2.0,
        ],
        rotation: [
            sx * qw + (sw * qx + (sy * qz - qy * sz)),
            qw * sy + (qy * sw + (sz * qx - sx * qz)),
            sz * qw + (sw * qz + (sx * qy - sy * qx)),
            sw * qw - ((sz * qz + qy * sy) + sx * qx),
        ],
        scale: [d.scale[0] * a.scale[0], d.scale[1] * a.scale[1], d.scale[2] * a.scale[2], d.scale[3] * a.scale[3]],
    }
}

/// A mode 2 track's bone of the second pass (`0x7378A9..0x737E41`): the delta `d` taken off the accumulated bone `a`,
/// `inverse(d) * a` (the scale lanes by `1 / s`, lane 3 by `0.0`), in the exe's operation order. The negations are `-0.0 - x`.
/// `sum_d` and `sum_a` add the x, y and z products of the two dot products, of `d`'s and of `a`'s translation: the two places
/// that inline this arithmetic (the second pass and the snapshot's capture, [`captured_pose`]) add them in different orders.
fn remove_bone(d: &BonePose, a: &BonePose, sum_d: fn(f32, f32, f32) -> f32, sum_a: fn(f32, f32, f32) -> f32) -> BonePose {
    const NEG_ZERO: f32 = -0.0;
    let [a0, a1, a2, a3] = a.translation;
    let [qx, qy, qz, qw] = a.rotation;
    let [t0, t1, t2, t3] = d.translation;
    let [sx, sy, sz, sw] = d.rotation;
    let k = sw * sw - 0.5;
    let dt = sum_d(t0 * sx, t1 * sy, t2 * sz);
    let u0 = NEG_ZERO - ((t1 * sz - t2 * sy) * sw + (sx * dt + t0 * k)) * 2.0;
    let u1 = NEG_ZERO - ((sx * t2 - t0 * sz) * sw + (sy * dt + t1 * k)) * 2.0;
    let u2 = NEG_ZERO - ((t0 * sy - sx * t1) * sw + (sz * dt + t2 * k)) * 2.0;
    let u3 = NEG_ZERO - (sw * 0.0 + (sw * dt + t3 * k)) * 2.0;
    let (nx, ny, nz) = (NEG_ZERO - sx, NEG_ZERO - sy, NEG_ZERO - sz);
    let dot = sum_a(nx * a0, ny * a1, nz * a2);
    BonePose {
        translation: [
            (sw * (ny * a2 - nz * a1) + (nx * dot + k * a0)) * 2.0 + u0,
            ((nz * a0 - nx * a2) * sw + (ny * dot + k * a1)) * 2.0 + u1,
            ((nx * a1 - ny * a0) * sw + (nz * dot + k * a2)) * 2.0 + u2,
            (sw * 0.0 + (sw * dot + k * a3)) * 2.0 + u3,
        ],
        rotation: [
            nx * qw + (sw * qx + (ny * qz - qy * nz)),
            ny * qw + (qy * sw + (nz * qx - nx * qz)),
            nz * qw + (sw * qz + (nx * qy - ny * qx)),
            sw * qw - ((nz * qz + ny * qy) + nx * qx),
        ],
        scale: [(1.0 / d.scale[0]) * a.scale[0], (1.0 / d.scale[1]) * a.scale[1], (1.0 / d.scale[2]) * a.scale[2], a.scale[3] * 0.0],
    }
}

/// The pose snapshot's capture `0x735DC0` (gate A21) without its merge (the flag argument 0, the stance dispatch's value): a
/// model instance's pose records (model space) as local poses. `0x68FF00` expands each record (translation lane 3 = 0, scale
/// 1, 1, 1, 0), then from the last bone to the first each bone with a parent takes `inverse(parent) * bone`.
pub fn captured_pose(parents: &[i16], records: &[mercs2_core::PoseRecord]) -> Result<Vec<BonePose>, String> {
    if parents.len() != records.len() {
        return Err(format!("0x735DC0: {} instance records for {} skeleton bones", records.len(), parents.len()));
    }
    let mut pose: Vec<BonePose> = records
        .iter()
        .map(|r| BonePose { translation: [r.pos[0], r.pos[1], r.pos[2], 0.0], rotation: r.quat, scale: [1.0, 1.0, 1.0, 0.0] })
        .collect();
    for i in (0..pose.len()).rev() {
        let Ok(parent) = usize::try_from(parents[i]) else { continue };
        let p = *pose.get(parent).ok_or_else(|| format!("0x735E7F: bone {i}'s parent {parent} is not one of {} bones", parents.len()))?;
        pose[i] = remove_bone(&p, &pose[i], |x, y, z| (z + y) + x, |x, y, z| (z + y) + x);
    }
    Ok(pose)
}

/// The second pass's mix (`0x737E53..0x738124`): `a` takes `1 - w` of itself and `w` of `moved`, the quaternion flipped into
/// `a`'s hemisphere first and normalised after (0 for a zero length).
fn mix_bone(a: &mut BonePose, moved: &BonePose, w: f32) {
    let keep = 1.0 - w;
    for (d, v) in a.scale.iter_mut().zip(moved.scale).chain(a.translation.iter_mut().zip(moved.translation)) {
        *d = v * w + keep * *d;
    }
    let (q, r) = (a.rotation, moved.rotation);
    let dot = ((r[3] * q[3] + r[2] * q[2]) + q[1] * r[1]) + r[0] * q[0];
    let sign_weight = if 0.0 > dot { -0.0 - w } else { w };
    let mut mixed = [0.0f32; 4];
    for (m, (q, r)) in mixed.iter_mut().zip(q.into_iter().zip(r)) {
        *m = keep * q + r * sign_weight;
    }
    let len2 = ((mixed[0] * mixed[0] + mixed[3] * mixed[3]) + mixed[2] * mixed[2]) + mixed[1] * mixed[1];
    let inv_len = if len2 == 0.0 { 0.0 } else { (1.0f64 / f64::from(len2).sqrt()) as f32 };
    for (d, m) in a.rotation.iter_mut().zip(mixed) {
        *d = inv_len * m;
    }
}

/// The Subtract node (vtable `0xBD3520`, slot 2 Evaluate `0x7459F0`, 1615 bytes): the delta of its two inputs. Port 0 (`+0x28`)
/// is the minuend, port 1 (`+0x30`) the subtrahend; the rotation is `in0 * conj(in1)`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Subtract;

impl Subtract {
    /// `0x7459F0` on two poses of the same bone count: each bone through [`subtract_bone`]. The exe takes the count from the
    /// evaluation context's skeleton (`[[ctx+4]+0x10]`), so two poses of different counts are an error. The exe writes the
    /// result over port 0's buffer and releases port 1's to the pool; the port returns a new pose, and the pool's buffers are
    /// not modelled.
    pub fn evaluate(&self, input0: &[BonePose], input1: &[BonePose]) -> Result<PoseRef, String> {
        if input0.len() != input1.len() {
            return Err(format!("subtract of a {}-bone pose and a {}-bone pose", input0.len(), input1.len()));
        }
        Ok(Rc::new(input0.iter().zip(input1).map(|(a, b)| subtract_bone(a, b)).collect()))
    }
}

/// One bone of `0x7459F0`'s loop (`0x745A68..0x746009`), in the exe's operation order (`a` is port 0's bone, `b` port 1's).
/// The constants are `DAT_00B92874` = 2.0, `DAT_00BBB99C` = 0.5, `DAT_00B9B664` = 1.0, `DAT_00BEAA2C` = -0.0 (the negations are
/// `-0.0 - x`, not `0 - x`) and `DAT_00B9B690` = 0.0. `kb = bw*bw - 0.5` is built from the subtrahend's rotation, `ka = aw*aw - 0.5`
/// from the minuend's. The scale of the minuend is multiplied by `1 / s` of the subtrahend per lane (`0x745C48..0x745C6C`), and its
/// lane 3 by `0.0`. The rotation is `a * conj(b)`, unnormalised.
fn subtract_bone(a: &BonePose, b: &BonePose) -> BonePose {
    const TWO: f32 = 2.0;
    const HALF: f32 = 0.5;
    const ONE: f32 = 1.0;
    const NEG_ZERO: f32 = -0.0;
    const ZERO: f32 = 0.0;
    let [b0, b1, b2, b3] = b.translation;
    let [bx, by, bz, bw] = b.rotation;
    let [bs0, bs1, bs2, _] = b.scale;
    let [a0, a1, a2, a3] = a.translation;
    let [ax, ay, az, aw] = a.rotation;
    let [as0, as1, as2, as3] = a.scale;

    // Operand grouping as the exe's SSE sequence adds the terms (`a + (b + c)` where the decompiler prints `a + b + c`).
    let kb = bw * bw - HALF;
    let fb27 = (b2 * bz + b0 * bx) + b1 * by;
    let f35 = NEG_ZERO - ((bx * b2 - b0 * bz) * bw + (by * fb27 + b1 * kb)) * TWO;
    let f33 = NEG_ZERO - ((b1 * bz - b2 * by) * bw + (bx * fb27 + b0 * kb)) * TWO;
    let f25 = NEG_ZERO - ((b0 * by - bx * b1) * bw + (bz * fb27 + b2 * kb)) * TWO;
    let f34 = NEG_ZERO - (bw * ZERO + (bw * fb27 + b3 * kb)) * TWO;
    let f21 = NEG_ZERO - bx;
    let f26 = NEG_ZERO - by;
    let f31 = NEG_ZERO - bz;
    let f28 = ONE / bs0;
    let f29 = ONE / bs1;
    let f22 = ONE / bs2;

    let ka = aw * aw - HALF;
    let fv32 = (az * f25 + ax * f33) + f35 * ay;
    let t0 = a0 + ((ay * f25 - az * f35) * aw + (ax * fv32 + ka * f33)) * TWO;
    let t1 = a1 + ((az * f33 - ax * f25) * aw + (ay * fv32 + f35 * ka)) * TWO;
    let t2 = ((ax * f35 - ay * f33) * aw + (az * fv32 + f25 * ka)) * TWO + a2;
    let t3 = a3 + (aw * ZERO + (aw * fv32 + f34 * ka)) * TWO;

    let r0 = ax * bw + (f21 * aw + (f31 * ay - az * f26));
    let r1 = bw * ay + (f26 * aw + (az * f21 - ax * f31));
    let r2 = az * bw + (f31 * aw + (ax * f26 - f21 * ay));
    let r3 = aw * bw - ((ax * f21 + az * f31) + f26 * ay);

    BonePose {
        translation: [t0, t1, t2, t3],
        rotation: [r0, r1, r2, r3],
        scale: [as0 * f28, f29 * as1, as2 * f22, as3 * ZERO],
    }
}

/// The skeleton's bone-hash table the node inits read (`+0x14` slot count, `+0x20` slot hashes, `+0x1C` the value of
/// each slot, `+0x24` the value of a hash that is not in the table), probed with `FUN_008242B0`
/// ([`mercs2_formats::shader_registry::pool_find`]).
#[derive(Clone, Debug, PartialEq)]
pub struct BoneTable {
    hashes: Vec<u32>,
    values: Vec<u32>,
    missing: u32,
}

impl BoneTable {
    /// An error when the two slot arrays differ in length.
    pub fn new(hashes: Vec<u32>, values: Vec<u32>, missing: u32) -> Result<BoneTable, String> {
        if hashes.len() != values.len() {
            return Err(format!("bone table of {} hashes and {} values", hashes.len(), values.len()));
        }
        Ok(BoneTable { hashes, values, missing })
    }

    /// The value a missing hash takes in a skeleton's table: `+0x24` = `0xFFFFFFFF` in the mid-mission capture's civilian
    /// skeleton `0x1EB535F8`.
    pub const SKELETON_MISSING: u32 = 0xFFFF_FFFF;

    /// A skeleton's table: each bone hash maps to its bone index, a missing hash to [`Self::SKELETON_MISSING`]. The
    /// capture's civilian skeleton (60 bones in 128 slots) holds exactly that: every hash at the first free slot of its
    /// probe from `hash % slots`, its value the bone's index. Its builder is behind a SecuROM thunk (`0x470BC0`), so the
    /// slot count is the capture's ratio (the power of two at or above twice the bone count); the probe `FUN_008242B0`
    /// answers the same for any slot count above the bone count. A hash twice in one skeleton keeps its first bone: the
    /// later bone is not inserted and no hash finds it (model `0x89D8DE72`, bones 31 and 36 both `0xC001694D`: its live
    /// table in the capture `20261021_chris-jacobs-flying-winch` holds 72 hashes for the 73 bones, `0xC001694D` → 31, no
    /// slot with value 36, and `+0x18` = 72; `handoff/parity/ws-weapons38/dup_model_table.txt`). A zero hash is an error:
    /// the probe never finds it.
    pub fn of_skeleton(hashes: &[u32]) -> Result<BoneTable, String> {
        let slots = (2 * hashes.len()).next_power_of_two().max(1);
        let mut keys = vec![0u32; slots];
        let mut values = vec![0u32; slots];
        for (bone, &h) in hashes.iter().enumerate() {
            if h == 0 {
                return Err(format!("skeleton bone {bone} has the hash 0, which the probe never finds"));
            }
            let start = h as usize % slots;
            let slot = (0..slots).map(|i| (start + i) % slots).find(|&s| keys[s] == 0 || keys[s] == h).expect("more slots than bones");
            if keys[slot] == h {
                continue;
            }
            keys[slot] = h;
            values[slot] = bone as u32;
        }
        BoneTable::new(keys, values, Self::SKELETON_MISSING)
    }

    /// The value the node inits take for `hash` (`0x744475..0x744490`): the slot's value, or `+0x24` when the probe misses.
    pub fn lookup(&self, hash: u32) -> u32 {
        match mercs2_formats::shader_registry::pool_find(hash, &self.hashes) {
            Some(slot) => self.values[slot],
            None => self.missing,
        }
    }
}

/// The GlobalSRT Fixup node (`0xBD33A8`): sets one bone of its input pose, the skeleton's `GlobalSRT`
/// bone, to a root transform made of a yaw about Y and a lean about Z (`0x744120`).
#[derive(Clone, Debug, PartialEq)]
pub struct GlobalSrt {
    /// `+0x28`: the bone it sets.
    pub bone: usize,
    /// `+0x2C`: yaw in radians about the Y axis.
    pub yaw: f32,
    /// `+0x30`: lean in radians about the Z axis.
    pub lean: f32,
    /// `+0x34`: the bone's Y translation.
    pub y_offset: f32,
    /// `+0x40`: the bone's translation x y z before the last [`GlobalSrt::apply`].
    pub saved_translation: [f32; 3],
    /// `+0x50`: the bone's rotation x y z w before the last [`GlobalSrt::apply`].
    pub saved_rotation: [f32; 4],
    /// `+0x4C`: a counter the constructor `0x744390` adds 1 to on unzeroed memory (retail-defect catalog #88; held as the
    /// zeroed memory's 1) and Init `0x744460` moves to one past `max(counter, 0x3F800001)` (the bit pattern of 1.0 plus 1,
    /// `0x7444B2..0x74450C`). Nothing the port runs reads it.
    pub counter: u32,
}

impl GlobalSrt {
    /// The node for the resolved bone: yaw, lean and offset 0, the saved transform identity, the counter as the
    /// constructor leaves zeroed memory.
    pub fn new(bone: usize) -> GlobalSrt {
        GlobalSrt { bone, yaw: 0.0, lean: 0.0, y_offset: 0.0, saved_translation: [0.0; 3], saved_rotation: [0.0, 0.0, 0.0, 1.0], counter: 1 }
    }

    /// The hash of the bone `0x744460` looks up (`[0x245D88C]`, loaded at `0x51DC88`): `pandemic_hash_m2("GlobalSRT")`.
    pub const BONE_HASH: u32 = 0xCBC1_EB51;

    /// `0x744460`: the node's bone is the skeleton's `GlobalSRT` entry; yaw, lean and offset 0, the saved transform identity,
    /// the counter one past `max(counter, 0x3F800001)`.
    pub fn init(&mut self, bones: &BoneTable) {
        self.bone = bones.lookup(Self::BONE_HASH) as usize;
        self.yaw = 0.0;
        self.lean = 0.0;
        self.y_offset = 0.0;
        self.saved_translation = [0.0; 3];
        self.saved_rotation = [0.0, 0.0, 0.0, 1.0];
        self.counter = self.counter.max(1.0f32.to_bits() + 1).wrapping_add(1);
    }

    /// `0x744120`: records the bone's current translation and rotation, then replaces the bone with
    /// translation `(0, y_offset, 0, 0)`, rotation `yaw-about-Y * lean-about-Z` (the Hamilton product in
    /// the exe's SSE order) and unit scale. Returns the input pose with that one bone changed.
    pub fn apply(&mut self, input: &[BonePose]) -> Result<PoseRef, String> {
        let bone = *input.get(self.bone).ok_or_else(|| format!("GlobalSRT bone {} of a {}-bone pose", self.bone, input.len()))?;
        self.saved_translation = [bone.translation[0], bone.translation[1], bone.translation[2]];
        self.saved_rotation = bone.rotation;
        let a = crate::pose::quat_axis_angle([0.0, 1.0, 0.0, 0.0], self.yaw);
        let b = crate::pose::quat_axis_angle([0.0, 0.0, 1.0, 0.0], self.lean);
        let c0 = a[1] * b[2] - a[2] * b[1];
        let c1 = a[2] * b[0] - b[2] * a[0];
        let c2 = b[1] * a[0] - a[1] * b[0];
        let p0 = a[3] * b[0] + c0;
        let p1 = a[3] * b[1] + c1;
        let p2 = a[3] * b[2] + c2;
        let x = b[3] * a[0] + p0;
        let y = a[1] * b[3] + p1;
        let z = a[2] * b[3] + p2;
        let w = a[3] * b[3] - ((a[2] * b[2] + a[1] * b[1]) + a[0] * b[0]);
        let mut out = input.to_vec();
        out[self.bone] =
            BonePose { translation: [0.0, self.y_offset, 0.0, 0.0], rotation: [x, y, z, w], scale: [1.0, 1.0, 1.0, 1.0] };
        Ok(Rc::new(out))
    }
}

/// A clip event: `time` seconds into the clip, and the two words the queue carries (`+4`, `+8`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipEvent {
    pub time: f32,
    pub a: u32,
    pub b: u32,
}

/// The clip a sampler plays: its hash, duration (clip object `+0xC`) and event list (asset `+0x28`,
/// `0xC` bytes each).
#[derive(Clone, Debug, PartialEq)]
pub struct SamplerClip {
    pub hash: u32,
    pub duration: f32,
    /// Asset `+0x4C`: the clip's root speed (`0x7457C0` multiplies it by the rate).
    pub root_speed: f32,
    pub events: Vec<ClipEvent>,
    /// The binding's per-track bone name hashes (asset `+0x18`, one per transform track of the animation object at `+0x1C`):
    /// what `0x745900` matches the skeleton's bone hashes against.
    pub track_bones: Vec<u32>,
}

/// The priority class of the hold a sampler keeps on its clip asset (`push 3` at `0x745891`, `mov ecx, 3` at `0x7458D8`).
pub const SAMPLER_HOLD_PRIORITY: usize = 3;
/// Sampler flag `+0x40` bit 2: the last Advance wrapped (loop) or reached the end (once).
pub const SAMPLER_WRAPPED: u8 = 0x04;
/// Advance flag bit 0: loop.
pub const ADVANCE_LOOP: u8 = 0x01;
/// Advance flag bit 1: collect and queue the clip events over the step.
pub const ADVANCE_EVENTS: u8 = 0x02;

/// `0x67AF20` returns at most this many events per call (`mov esi, 0x10`).
const EVENT_WINDOW_MAX: usize = 16;

/// The clip sampler node (`0x50` bytes, vtable `0xBD3330`).
#[derive(Clone, Debug, PartialEq)]
pub struct Sampler {
    /// `+0x28` → clip; `None` is "(no anim)".
    pub clip: Option<SamplerClip>,
    /// `+0x30`: playback time in the clip, seconds.
    pub time: f32,
    /// `+0x34`: playback rate.
    pub rate: f32,
    /// `+0x38`: `1 / rate`.
    pub inv_rate: f32,
    /// `+0x40`.
    pub flags: u8,
    /// `+0x44`: the owning entity's guid.
    pub owner: u32,
    /// `+0x48`: the AnimationLookup Handle the clip was resolved for.
    pub handle: u32,
    /// `+0x3C`: the skeleton's bone name hashes seen by the first evaluation (the exe keeps the evaluation context pointer; `None` before it).
    pub bones: Option<Vec<u32>>,
    /// `+0x2C`: `0x745900`'s map, one `u16` per skeleton bone: the index of the clip track that drives it, [`NO_TRACK`] when none does.
    pub track_map: Vec<u16>,
}

/// `0x745900`'s entry for a bone no track of the clip drives (`or eax, 0xFFFFFFFF`, stored as a `u16`).
pub const NO_TRACK: u16 = 0xFFFF;

/// The skeleton a sampler evaluates against (the evaluation context `0x745200` takes in `[ebp+0xC]`): its bone name hashes (`[ctx+0x10]`)
/// and its reference pose (`[skeleton+0x14]`), one entry per bone (`[skeleton+0x10]`).
pub struct SamplerReference<'a> {
    pub bone_hashes: &'a [u32],
    pub pose: &'a [BonePose],
}

/// What `FUN_00743CD0` leaves for one AnimationLookup handle: the clip hash and the playback-rate range of the
/// picked row. With no row it holds the "no clip" hash and `-1.0` (`[0xDFDB5C]`) for both ends (`0x743CE5..0x743CF0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipLookup {
    pub clip: u32,
    pub min: f32,
    pub max: f32,
}

impl ClipLookup {
    pub const NONE: ClipLookup = ClipLookup { clip: NO_CLIP, min: -1.0, max: -1.0 };
}

/// An animation asset as `FUN_00874150` returns it: the type word (`+0x14`; `2` and `4` are clips) and the clip it carries.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimAsset {
    pub kind: u16,
    pub clip: SamplerClip,
}

impl AnimAsset {
    /// `0x743DD7..0x743DE5`: the type words the sampler binding accepts.
    fn is_clip(&self) -> bool {
        self.kind == 2 || self.kind == 4
    }
}

/// `0x743D80`: the asset for a lookup result and the rate to play it at. The asset named by `lookup.clip` is
/// taken when it exists and is a clip, with the rate of [`binding_rate`]; otherwise the "no clip" asset
/// (`0x9D886544`) is fetched and the rate stays 1.0 (`0x743E20..0x743E54`). `find` is `FUN_00874150`.
pub fn resolve_asset<F>(guid: u32, lookup: &ClipLookup, mut find: F) -> (Option<AnimAsset>, f32)
where
    F: FnMut(u32) -> Option<AnimAsset>,
{
    match find(lookup.clip) {
        Some(a) if a.is_clip() => {
            let rate = binding_rate(guid, lookup.clip, lookup.min, lookup.max);
            (Some(a), rate)
        }
        _ => (find(NO_CLIP), 1.0),
    }
}

impl Sampler {
    /// The sampler's inline constructor (`0x738A88..0x738AD8`, repeated per sampler in the owner's constructor): no asset,
    /// time 0, rate 1.0 (`[0xB9B664]`), flags 3, no owner, no handle.
    pub fn new() -> Sampler {
        Sampler { clip: None, time: 0.0, rate: 1.0, inv_rate: 1.0, flags: 0x03, owner: 0, handle: 0, bones: None, track_map: Vec::new() }
    }

    /// `0x7457D0` (slot 7 of vtable `0xBD3330` and of `0xBD34B0`): the sampler's description,
    /// `sprintf(0x198E068, "Animation Sampler anim=%s tsize=%d", s, 0)` with `s` the string `(no anim)` (`0xBD347C`) when no
    /// asset is bound (`+0x28` zero) and the empty string (`0xBA8B09`) otherwise.
    pub fn describe(&self) -> String {
        let anim = if self.clip.is_none() { "(no anim)" } else { "" };
        format!("Animation Sampler anim={anim} tsize=0")
    }

    /// `0x745570` (`esi` = the node, `edx` = the asset handed to the bind `0x745860`): the constructor of the sampler of vtable
    /// `0xBD34B0` on the node's memory as it stands. No asset (`+0x28` 0; the bind with the asset in `edx` is
    /// [`Sampler::bind`]'s work), time `+0x30` 0.0, rate `+0x34` and its inverse `+0x38` 1.0 (`[0xB9B664]`), the evaluation
    /// context `+0x3C` and the track map `+0x2C` empty, and the flag byte `+0x40` keeps bits 3..7 and takes bit 2 clear and
    /// bits 0 and 1 set (`(f & 0xFB) | 3`, `0x74557B..0x745593`). The node header (type byte `+0x04` = 5, word `+0x08` = 0xB,
    /// `+0x1C` masked with `0x80`, the owner word `+0x24`, the vtable) is not a field of this type.
    pub fn construct(&mut self) {
        self.flags = (self.flags & 0xFB) | 0x03;
        self.time = 0.0;
        self.rate = 1.0;
        self.inv_rate = 1.0;
        self.clip = None;
        self.bones = None;
        self.track_map.clear();
    }

    /// `0x743FB0` (`esi` = the node, `ecx` = `owner`, `eax` = `handle`, one stack word stored at `+0x24`): the constructor of the
    /// sampler of vtable `0xBD3330` that is made for an AnimationLookup handle. The node starts as [`Sampler::construct`] leaves it
    /// (no asset, time 0.0, rate and inverse 1.0, no skeleton, no track map, flag byte `(f & 0xFB) | 3`), `owner` goes to `+0x44` and
    /// `handle` to `+0x48`. A non-zero `handle` draws its clip and rate with `lookup(owner, handle)` (`0x743E60(owner, handle, 1, &rate)`),
    /// binds the asset (vtable slot `+0x60`, [`Sampler::set_asset`]) and then sets the rate (slot `+0x50`, [`Sampler::set_rate`]).
    /// The type has no field for the node header (`+0x1C` masked with `0x80`, `+0x24`, the type byte, `+0x08`) or for the byte
    /// `+0x4C` (set to 1).
    pub fn construct_bound<L, A, R>(&mut self, owner: u32, handle: u32, lookup: L, acquire: A, release: R) -> Result<(), String>
    where
        L: FnOnce(u32, u32) -> (Option<AnimAsset>, f32),
        A: FnMut(u32, usize),
        R: FnMut(u32, usize),
    {
        self.construct();
        self.owner = owner;
        self.handle = handle;
        if handle != 0 {
            let (asset, rate) = lookup(owner, handle);
            self.set_asset(asset, acquire, release)?;
            self.set_rate(rate);
        }
        Ok(())
    }

    /// `0x745900`: the track map against the skeleton's bone hashes. Each bone takes the first clip track whose bone hash equals its own,
    /// [`NO_TRACK`] when there is none. Without a clip the exe reads the asset through a null pointer: an error.
    fn build_track_map(&mut self) -> Result<(), String> {
        let clip = self.clip.as_ref().ok_or("sampler without a clip: the track map reads the asset's track hashes")?;
        let bones = self.bones.as_ref().ok_or("track map built before the first evaluation")?;
        self.track_map = bones.iter().map(|b| clip.track_bones.iter().position(|t| t == b).map_or(NO_TRACK, |i| i as u16)).collect();
        Ok(())
    }

    /// `0x745200` (slot 2) `Evaluate`: the sampler's output pose, one record per bone of `reference`.
    ///
    /// Without a clip (`[this+0x28]` or the asset's animation object at `+0x1C` is null) every bone is the rest record: translation 0,
    /// rotation (0, 0, 0, 1), scale 1 in all four lanes (`0x7454E1..0x745546`). Otherwise the first evaluation keeps the skeleton's bone
    /// hashes and builds the track map; `sample_tracks(time)` is Havok `sampleTracks` of the animation at the sampler's time
    /// (`[this+0x30]`), one transform per clip track; each bone then takes its mapped track's transform (`0x41F2C0` copies the twelve words),
    /// and a bone without a track follows the mode in the low two bits of `+0x40` (`0x745370..0x74541F`): 1 zeroes all twelve lanes, 2 takes the
    /// rest record, 3 the reference pose's bone. Mode 0 leaves the pooled buffer as it was, which has no content to port: an error.
    ///
    /// The map is built at the first evaluation after a [`Sampler::bind`], which clears `+0x3C` (`0x4F2531`).
    pub fn evaluate<F>(&mut self, reference: &SamplerReference, sample_tracks: F) -> Result<PoseRef, String>
    where
        F: FnOnce(f32) -> Result<Vec<BonePose>, String>,
    {
        let n = reference.bone_hashes.len();
        if reference.pose.len() != n {
            return Err(format!("reference pose of {} bones for {n} bone hashes", reference.pose.len()));
        }
        let rest = BonePose { translation: [0.0; 4], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 4] };
        if self.clip.is_none() {
            return Ok(Rc::new(vec![rest; n]));
        }
        if self.bones.is_none() {
            self.bones = Some(reference.bone_hashes.to_vec());
            self.build_track_map()?;
        }
        let clip = self.clip.as_ref().expect("checked above");
        let tracks = sample_tracks(self.time)?;
        if tracks.len() != clip.track_bones.len() {
            return Err(format!("clip 0x{:08X}: sampleTracks returned {} transforms for {} tracks", clip.hash, tracks.len(), clip.track_bones.len()));
        }
        if self.track_map.len() != n {
            return Err(format!("track map of {} bones for a skeleton of {n}", self.track_map.len()));
        }
        let mode = self.flags & 3;
        let mut out = Vec::with_capacity(n);
        for (b, &m) in self.track_map.iter().enumerate() {
            out.push(if m != NO_TRACK {
                tracks[m as usize]
            } else {
                match mode {
                    1 => BonePose::ZERO,
                    2 => rest,
                    3 => reference.pose[b],
                    _ => return Err(format!("bone {b} has no track and the sampler's mode is 0: the exe leaves the pooled buffer's old content")),
                }
            });
        }
        Ok(Rc::new(out))
    }

    /// `0x744050` (`eax` = `handle`, `ecx` = `guid`): bind the sampler to the clip a lookup resolved. The wrapped bit
    /// clears, the skeleton flag `+0x3C` clears (the SecuROM forwarder `0x4F2531`, so the next evaluation keeps the
    /// skeleton's hashes again and rebuilds the track map), and the owner and handle are stored; with a non-zero handle
    /// the asset of [`resolve_asset`] is set (`SetAsset 0x745860`, whose track-map rebuild `0x7458A2` then never runs) and
    /// the rate set (`SetRate 0x745640`). Returns whether the sampler then holds a clip other than the "no clip" one.
    pub fn bind<F>(&mut self, guid: u32, handle: u32, lookup: &ClipLookup, find: F) -> bool
    where
        F: FnMut(u32) -> Option<AnimAsset>,
    {
        self.flags &= !SAMPLER_WRAPPED;
        self.bones = None;
        self.owner = guid;
        self.handle = handle;
        if handle != 0 {
            let (asset, rate) = resolve_asset(guid, lookup, find);
            self.clip = asset.map(|a| a.clip);
            self.set_rate(rate);
        }
        matches!(&self.clip, Some(c) if c.hash != NO_CLIP)
    }

    /// `0x745860` (`SetAsset`, `ecx` = the node, one stack argument = the asset): bind the sampler to `asset`. The same
    /// asset (`+0x28` equal to the argument, `0x74586B`; two assets never share a clip hash) changes nothing. Otherwise a
    /// held asset gives its class-3 hold back through `release` (`0x7458C0`), the asset is stored, and a new one takes the
    /// class-3 hold through `acquire` (the asset's own vtable slot `+0x30` with `3`, `0x745886..0x745895`); then, with
    /// the skeleton recorded (`+0x3C` non-zero, `0x7458A2`), the track map is rebuilt (`0x745900`). Storing no asset
    /// returns at once (`0x74587F`) and keeps the track map. Both callbacks take the clip hash and the priority
    /// [`SAMPLER_HOLD_PRIORITY`]; the exe's stream-manager lock around each (`0x745886` / `0x74589C`) has no counterpart.
    pub fn set_asset<A, R>(&mut self, asset: Option<AnimAsset>, mut acquire: A, release: R) -> Result<(), String>
    where
        A: FnMut(u32, usize),
        R: FnMut(u32, usize),
    {
        if asset.as_ref().map(|a| a.clip.hash) == self.clip.as_ref().map(|c| c.hash) {
            return Ok(());
        }
        self.release_asset(release);
        self.clip = asset.map(|a| a.clip);
        if let Some(clip) = &self.clip {
            acquire(clip.hash, SAMPLER_HOLD_PRIORITY);
            if self.bones.is_some() {
                self.build_track_map()?;
            }
        }
        Ok(())
    }

    /// `0x7458C0` (`eax` = the node): give back the class-3 hold on the bound asset (`[node+0x28]`): one release of
    /// the clip at [`SAMPLER_HOLD_PRIORITY`] through `release`, which is the asset manager's `0x873F80` (the port's
    /// `AssetRegistry::release` is the same count, per asset and priority). With no asset the exe reads through a
    /// null pointer; its callers test `+0x28` first, so no release is made here.
    pub fn release_asset<R: FnMut(u32, usize)>(&self, mut release: R) {
        if let Some(clip) = &self.clip {
            release(clip.hash, SAMPLER_HOLD_PRIORITY);
        }
    }

    /// `0x745800` (`ecx` = the node; the destructor body behind the SecuROM slot `[0x24551A8]`, native at `0x41AF32`):
    /// a bound asset gives its hold back ([`Sampler::release_asset`]), the track map `+0x2C` is freed, the header word
    /// `+0x08` loses its low two bits and the vtable goes back to the node base `0xBD2CCC` (not fields of this type).
    /// The asset word `+0x28` is left as it was.
    pub fn destruct<R: FnMut(u32, usize)>(&mut self, release: R) {
        self.release_asset(release);
        self.track_map = Vec::new();
    }

    /// `0x745780` (slot 10 of vtables `0xBD3330` and `0xBD34B0`): the wrapped bit of the flag byte `+0x40`.
    pub fn wrapped(&self) -> bool {
        self.flags & SAMPLER_WRAPPED != 0
    }

    /// `0x745790(x)` (slot 11): whether a step of `x` seconds reaches the clip's end, `rate * x + time >= duration` in
    /// `f32` (`0x74579B..0x7457AA`; an unordered comparison answers no). An error without a clip (the exe reads through a
    /// null pointer).
    pub fn ends_within(&self, x: f32) -> Result<bool, String> {
        let clip = self.clip.as_ref().ok_or("0x745790: sampler without a clip")?;
        Ok(self.rate * x + self.time >= clip.duration)
    }

    /// `0x745640`: set the rate and its reciprocal.
    pub fn set_rate(&mut self, rate: f32) {
        self.rate = rate;
        self.inv_rate = 1.0 / rate;
    }

    /// `0x745630`: the time in rate-independent units, `time * (1 / rate)`. The exe returns the product in
    /// `st0` unrounded (x87 control word `0x027F`: the product of two floats is exact in 53 bits).
    pub fn local_time(&self) -> f64 {
        f64::from(self.inv_rate) * f64::from(self.time)
    }

    /// `0x745600`: set the time from rate-independent units, clamped to the clip's duration. An error
    /// without a clip (the exe reads the clip's duration through a null pointer).
    pub fn set_local_time(&mut self, x: f32) -> Result<(), String> {
        let clip = self.clip.as_ref().ok_or("sampler without a clip: SetTime reads the clip's duration")?;
        self.time = self.rate * x;
        if self.time > clip.duration {
            self.time = clip.duration;
        }
        Ok(())
    }

    /// `0x745670`: the duration in rate-independent units, `duration * (1 / rate)`.
    pub fn local_duration(&self) -> Result<f64, String> {
        let clip = self.clip.as_ref().ok_or("sampler without a clip: Duration reads the clip's duration")?;
        Ok(f64::from(clip.duration) * f64::from(self.inv_rate))
    }

    /// `0x7457C0`: the clip's root speed times the rate, returned unrounded in `st0` (exact in 53 bits).
    pub fn root_speed(&self) -> Result<f64, String> {
        let clip = self.clip.as_ref().ok_or("sampler without a clip: RootSpeed reads the asset's root speed")?;
        Ok(f64::from(clip.root_speed) * f64::from(self.rate))
    }

    /// `0x745680 Advance(dt, flags, guid)`: clear the wrapped bit; with [`ADVANCE_EVENTS`] queue the
    /// clip events the step `rate * dt` passes over (`0x67AF20`, each pushed to `queue` as
    /// `(a, b, guid)`); move the time by `rate * dt`; at or past the end loop (subtract the duration
    /// as often as needed, setting the wrapped bit each time) with [`ADVANCE_LOOP`], else stop at the
    /// duration and set the bit. Without a clip only the bit is set.
    ///
    /// An error when the clip's duration is not positive and the step must wrap: the exe's
    /// subtraction loops never end there.
    pub fn advance(&mut self, dt: f32, flags: u8, guid: u32, queue: &mut ClipEventQueue) -> Result<(), String> {
        self.flags &= !SAMPLER_WRAPPED;
        let looped = flags & ADVANCE_LOOP != 0;
        if flags & ADVANCE_EVENTS != 0 {
            if let Some(clip) = &self.clip {
                for ev in event_window(&clip.events, clip.duration, self.time, self.rate * dt, looped)? {
                    queue.push(ev.a, ev.b, guid);
                }
            }
        }
        self.time = self.rate * dt + self.time;
        let Some(clip) = &self.clip else {
            self.flags |= SAMPLER_WRAPPED;
            return Ok(());
        };
        if looped && self.time >= clip.duration && !(clip.duration > 0.0) {
            return Err(format!("clip 0x{:08X} has duration {}; looping it never ends", clip.hash, clip.duration));
        }
        if looped {
            while self.time >= clip.duration {
                self.time -= clip.duration;
                self.flags |= SAMPLER_WRAPPED;
            }
        } else if self.time >= clip.duration {
            self.time = clip.duration;
            self.flags |= SAMPLER_WRAPPED;
        }
        Ok(())
    }
}

/// `0x67AF20`: the events a step of `step` seconds from `time` passes over, at most 16, in list
/// order. A step at least as long as the clip, looping, returns the first events outright. Otherwise
/// the start is reduced into `[0, duration)`, events with `start <= t < start + step` are taken, and
/// when the window runs past the end and the clip loops, events with `t < start + step - duration`.
/// An error when the start must be reduced by a duration that is not positive: the exe's loop never
/// ends there.
pub fn event_window(events: &[ClipEvent], duration: f32, time: f32, step: f32, looped: bool) -> Result<Vec<ClipEvent>, String> {
    let cap = events.len().min(EVENT_WINDOW_MAX);
    let mut out = Vec::new();
    if events.is_empty() {
        return Ok(out);
    }
    if step >= duration && looped {
        return Ok(events[..cap].to_vec());
    }
    let mut start = time;
    if start >= duration && !(duration > 0.0) {
        return Err(format!("clip duration {duration}: reducing the time {time} into it never ends"));
    }
    while start >= duration {
        start -= duration;
    }
    let mut end = start + step;
    for ev in events {
        if ev.time >= start && end > ev.time {
            out.push(*ev);
            if out.len() == cap {
                return Ok(out);
            }
        }
    }
    if !(end > duration) || !looped {
        return Ok(out);
    }
    end -= duration;
    for ev in events {
        if end > ev.time {
            out.push(*ev);
            if out.len() == cap {
                return Ok(out);
            }
        }
    }
    Ok(out)
}

/// One queued clip event (`0x1211B70 + 12 * i`) with the producer mask (`0x1212770 + i`) in force
/// when it was pushed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueuedClipEvent {
    pub a: u32,
    pub b: u32,
    pub guid: u32,
    pub mask: u8,
}

/// The clip-event queue `0x67BE70` fills: 256 slots, its subscriber mask (`0x1211B4C`, stamped on each entry) and one
/// unread count per subscriber (`0x1211B50`). The game's queue is `mercs2_engine::subscriber_queue::ClipEventQueueGame`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipEventQueue {
    entries: Vec<QueuedClipEvent>,
    counters: [u32; 8],
    /// `0x1211B4C`, the subscribers: stamped on every entry pushed.
    pub mask: u8,
    /// `0x1212870`: while set the push does nothing.
    pub blocked: bool,
}

/// The queue's capacity (`cmp eax, 0x100` at `0x67BE9E`).
pub const CLIP_EVENT_QUEUE_CAPACITY: usize = 0x100;

impl ClipEventQueue {
    pub fn new() -> ClipEventQueue {
        ClipEventQueue { entries: Vec::new(), counters: [0; 8], mask: 0, blocked: false }
    }

    /// `0x67BE70`: queue `(a, b, guid)` unless blocked or full (a full queue drops it, as the exe
    /// does), stamp the mask, and count it against each set mask bit.
    pub fn push(&mut self, a: u32, b: u32, guid: u32) {
        if self.blocked || self.entries.len() >= CLIP_EVENT_QUEUE_CAPACITY {
            return;
        }
        self.entries.push(QueuedClipEvent { a, b, guid, mask: self.mask });
        for (bit, c) in self.counters.iter_mut().enumerate() {
            *c += u32::from(self.mask >> bit & 1);
        }
    }

    /// The queued events, oldest first.
    pub fn entries(&self) -> &[QueuedClipEvent] {
        &self.entries
    }

    /// The per-mask-bit counters.
    pub fn counters(&self) -> [u32; 8] {
        self.counters
    }
}

impl Default for ClipEventQueue {
    fn default() -> Self {
        ClipEventQueue::new()
    }
}

/// The word `+0x08` every node constructor writes: bits 0 and 1 set, one reference.
pub const NODE_WORD_FRESH: u16 = 0x000B;
/// The reference-count bits of the word `+0x08` (`[0x245D7F0]`).
const NODE_REF_MASK: u16 = 0xFFF8;
/// Word `+0x08` bit 2: a count of 0 does not delete the node.
const NODE_KEEP: u16 = 0x0004;
/// Byte `+0x1C` bit 3: the node has been evaluated in this pass.
pub const NODE_EVALUATED: u8 = 0x08;
/// Byte `+0x1C` bit 4: the node has been advanced in this pass.
pub const NODE_ADVANCED: u8 = 0x10;
/// The slots of the output list (`+0x0C..+0x1B`): the byte after them is the count's `+0x1C`, so a fifth entry would
/// overwrite it although the count's three bits reach 7.
pub const NODE_OUTPUTS: usize = 4;
/// The entries of an ordering list; its count word is at `+0x80`.
pub const ORDER_LIST_CAPACITY: usize = 32;

/// A list the ordering walk fills: up to [`ORDER_LIST_CAPACITY`] nodes, the count at `+0x80`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OrderList {
    nodes: Vec<u32>,
}

impl OrderList {
    /// A list that already holds `nodes`.
    pub fn from_nodes(nodes: Vec<u32>) -> Result<OrderList, String> {
        if nodes.len() > ORDER_LIST_CAPACITY {
            return Err(format!("ordering list of {} entries, capacity {ORDER_LIST_CAPACITY}", nodes.len()));
        }
        Ok(OrderList { nodes })
    }

    /// The registered nodes, in registration order.
    pub fn nodes(&self) -> &[u32] {
        &self.nodes
    }

    fn push(&mut self, node: u32) -> Result<(), String> {
        if self.nodes.len() == ORDER_LIST_CAPACITY {
            return Err(format!("0x7459C3: ordering list of {ORDER_LIST_CAPACITY} entries is full"));
        }
        self.nodes.push(node);
        Ok(())
    }
}

/// What a link slot held before [`NodeHeader::connect`] put a new source in it.
pub enum Replaced<'a> {
    /// Nothing (`[slot+4]` null).
    Nothing,
    /// The connecting node itself.
    Itself,
    /// Another node, which the slot leaves.
    Other(&'a mut NodeHeader),
}

/// The header every graph node starts with (vtable of the base: `0xBD2CCC`), the fields that have an effect: who holds
/// the node, which link slots it feeds and which pass marks it carries. The vtable word `+0x00` and the type byte `+0x04`
/// are the Rust type.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NodeHeader {
    /// `+0x08`: bits 0..1 (set by every constructor, cleared by the destructors), bit 2 keeps the node at count 0, bits 3..15
    /// the reference count.
    pub word_08: u16,
    /// `+0x0C`: the link slots the node feeds; the first [`NodeHeader::output_count`] are live.
    pub outputs: [u32; NODE_OUTPUTS],
    /// `+0x1C`: bits 0..2 the output count, bit 3 [`NODE_EVALUATED`], bit 4 [`NODE_ADVANCED`], bit 7 the byte the ordering walk
    /// was given.
    pub byte_1c: u8,
    /// `+0x20`: the ordering walk's marks.
    pub order: u32,
    /// `+0x24`: the owner, the constructor's argument.
    pub owner: u32,
}

impl NodeHeader {
    /// The header writes of every node constructor, on the header as it stands: `+0x1C &= 0x80`, the word `+0x08` =
    /// [`NODE_WORD_FRESH`], `+0x24` = the owner (`0x745577..0x7455A9`, `0x742D1A..0x742D35`). `+0x20` is not written.
    pub fn construct(&mut self, owner: u32) {
        self.byte_1c &= 0x80;
        self.word_08 = NODE_WORD_FRESH;
        self.owner = owner;
    }

    /// A header of a new allocation: [`NodeHeader::construct`] on zeros.
    pub fn constructed(owner: u32) -> NodeHeader {
        let mut node = NodeHeader::default();
        node.construct(owner);
        node
    }

    /// The reference count, word `+0x08` bits 3..15.
    pub fn refs(&self) -> u16 {
        self.word_08 >> 3
    }

    /// The live entries of the output list, `+0x1C` bits 0..2.
    pub fn output_count(&self) -> usize {
        usize::from(self.byte_1c & 7)
    }

    fn set_output_count(&mut self, n: u8) {
        self.byte_1c = (self.byte_1c & !7) | (n & 7);
    }

    fn add_refs(&mut self, by: u16) {
        self.word_08 = (self.word_08 & NODE_REF_MASK).wrapping_add(by.wrapping_mul(8)) | (self.word_08 & 7);
    }

    /// `0x6895D0` (`ecx` = the node): drop one reference (16-bit, so a count of 0 wraps). True when the node is then deleted
    /// (slot 1 with 1): the count is 0 and bit 2 is clear.
    #[must_use]
    pub fn release(&mut self) -> bool {
        self.add_refs(0xFFFF);
        self.word_08 & NODE_REF_MASK == 0 && self.word_08 & NODE_KEEP == 0
    }

    /// `0x736950` (`ecx` = the source node, the link slot): the slot leaves the output list, its place taken by the last
    /// entry (`0x73697F..0x736994`), and the node drops a reference ([`NodeHeader::release`]). A slot not in the list changes
    /// nothing. True when the node is deleted.
    #[must_use]
    pub fn unlink(&mut self, slot: u32) -> bool {
        let n = self.output_count().min(NODE_OUTPUTS);
        let Some(i) = self.outputs[..n].iter().position(|&s| s == slot) else { return false };
        self.set_output_count(n as u8 - 1);
        self.outputs[i] = self.outputs[n - 1];
        self.release()
    }

    /// `0x7369E0` (`esi` = this source, `edi` = the link slot): the source takes a reference for the call, the node the slot
    /// held leaves ([`NodeHeader::unlink`]), the slot joins the output list and the source takes the link's reference and
    /// gives back the call's. Returns the calls of a delete slot it makes: 1 when the replaced node is deleted; a source
    /// that held no reference of its own and replaces itself is deleted twice. An error when the list is full (the exe
    /// writes over the count byte `+0x1C`).
    pub fn connect(&mut self, slot: u32, replaced: Replaced) -> Result<u8, String> {
        self.add_refs(1);
        let deleted = match replaced {
            Replaced::Nothing => false,
            Replaced::Itself => self.unlink(slot),
            Replaced::Other(old) => old.unlink(slot),
        };
        let n = self.output_count();
        if n >= NODE_OUTPUTS {
            return Err(format!("0x736A0C: the output list of {NODE_OUTPUTS} slots is full"));
        }
        self.outputs[n] = slot;
        self.set_output_count(n as u8 + 1);
        self.add_refs(1);
        Ok(u8::from(deleted) + u8::from(self.release()))
    }

    /// `0x736A80(dt)`: nothing when the node has been advanced in this pass; otherwise its inputs are advanced (`inputs`
    /// calls this on each, in input order), then the node itself (slot `+0x40`), and the mark is set.
    pub fn advance<I, O>(&mut self, dt: f32, inputs: I, own: O)
    where
        I: FnOnce(f32),
        O: FnOnce(f32),
    {
        if self.byte_1c & NODE_ADVANCED != 0 {
            return;
        }
        inputs(dt);
        own(dt);
        self.byte_1c |= NODE_ADVANCED;
    }

    /// The node's step of `0x736B30`: after the walk of its inputs, the advanced mark clears.
    pub fn reset_advanced(&mut self) {
        self.byte_1c &= !NODE_ADVANCED;
    }

    /// The node's step of `0x736900`: after the walk of its inputs, the evaluated mark clears.
    pub fn reset_evaluated(&mut self) {
        self.byte_1c &= !NODE_EVALUATED;
    }

    /// `0x735DB0` (slot 6, `+0x18`): the pass marks, `+0x1C` bits 3..6, clear (`AND 0x87`).
    pub fn clear_pass_marks(&mut self) {
        self.byte_1c &= 0x87;
    }

    /// `0x736E60` (slot 5, `+0x14` of the composites): with a node inside (`+0x28`), that node's evaluated marks clear
    /// (`child`, its slot `+0x14`) and then the composite's own. Without one nothing changes.
    pub fn reset_evaluated_through<F: FnOnce()>(&mut self, child: Option<F>) {
        if let Some(child) = child {
            child();
            self.reset_evaluated();
        }
    }

    /// The gate a composite puts round the node it evaluates (`0x742CD7..0x742CFA`): `evaluate` runs once per pass.
    pub fn evaluate_once<F: FnOnce() -> Result<(), String>>(&mut self, evaluate: F) -> Result<(), String> {
        if self.byte_1c & NODE_EVALUATED == 0 {
            evaluate()?;
            self.byte_1c |= NODE_EVALUATED;
        }
        Ok(())
    }

    /// `0x745990` (slot 19 of the sampler vtables; `ecx` = the node, `ret 0x10`: an unread word, `flag`, two lists): a node
    /// with mark bit 0 does nothing. Otherwise `+0x1C` bit 7 takes the low bit of `flag`; the node joins `first` when `flag`
    /// is 0 and `+0x20 & 0xFFF3FF9B` is 0, and joins `always`; then `+0x20 |= 0x80000` and the evaluated mark clears.
    pub fn register(&mut self, node: u32, flag: u8, first: &mut OrderList, always: &mut OrderList) -> Result<(), String> {
        let marks = self.order;
        if marks & 1 != 0 {
            return Ok(());
        }
        self.byte_1c = (self.byte_1c & 0x7F) | (flag << 7);
        if flag == 0 && marks & 0xFFF3_FF9B == 0 {
            first.push(node)?;
        }
        always.push(node)?;
        self.order |= 0x8_0000;
        self.byte_1c &= !NODE_EVALUATED;
        Ok(())
    }

    /// `0x736E10` (slot 19 of the composites): a composite with mark bit 0 does nothing. Otherwise `+0x1C` bit 7 takes the low
    /// bit of `flag`, `child` orders the node inside it (slot `+0x4C`), `+0x20 |= 1` and the evaluated mark clears.
    pub fn order_through<F: FnOnce() -> Result<(), String>>(&mut self, flag: u8, child: F) -> Result<(), String> {
        if self.order & 1 != 0 {
            return Ok(());
        }
        self.byte_1c = (self.byte_1c & 0x7F) | (flag << 7);
        child()?;
        self.order |= 1;
        self.byte_1c &= !NODE_EVALUATED;
        Ok(())
    }

    /// `0x736D00` (slot 18 of the composites): the marks become those of the node inside (its slot `+0x48`), 0 without one.
    pub fn refresh_order(&mut self, child: Option<u32>) -> u32 {
        self.order = child.unwrap_or(0);
        self.order
    }
}

/// The `AnimationHandles` value `0x68ACE6` builds an [`EmoteNode`] for.
pub const EMOTE_HANDLE: u32 = 0x7EB2_7FFB;
/// The `AnimationHandles` value `0x68ACE6` builds an [`AimTreeNode`] for.
pub const AIM_TREE_HANDLE: u32 = 0xD6FE_195E;

/// The link slot of the Result node inside a composite (`[composite+0x28]+0x28`), the one slot an [`EmoteNode`] has.
const EMOTE_RESULT_SLOT: u32 = 1;

/// What the [`EmoteNode`] constructor reads of the entity's row in the pool `0x17BF428`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EmoteRow {
    /// Row `+0x1C`: the handle of the clip or asset.
    pub handle: u32,
    /// Row `+0x20`: the node loops and never finishes.
    pub looping: u8,
    /// Row `+0x22`: non-zero makes the sampler draw `handle` from the AnimationLookup ([`Sampler::construct_bound`]);
    /// zero binds the asset `0x43D200(handle)` returns.
    pub by_lookup: u8,
}

/// The sampler inside an [`EmoteNode`], with its node header.
#[derive(Clone, Debug, PartialEq)]
pub struct EmoteSampler {
    pub node: NodeHeader,
    pub sampler: Sampler,
}

/// The composite node of vtable `0xBD32E0`, which names itself "EMOTE" (`0x743680`): one sampler behind a Result node.
/// Handle [`EMOTE_HANDLE`].
#[derive(Clone, Debug, PartialEq)]
pub struct EmoteNode {
    pub node: NodeHeader,
    /// The header of the Result node `+0x28`.
    pub result: NodeHeader,
    /// `+0x2C`: the entity's guid.
    pub guid: u32,
    /// `+0x30`: the row's loop byte.
    pub looping: u8,
    /// `+0x34`: the sampler; `None` without a row or an asset, and then `+0x28` is null too.
    pub child: Option<EmoteSampler>,
    /// The pose the Result node's input `+0x28` holds. Owned, not a [`PoseRef`]: the node lives in a component.
    pose: Option<Vec<BonePose>>,
}

impl EmoteNode {
    /// `0x7437B0` (`eax` = `owner`, `ecx` = `guid`, stack = the node). `row` is what `0x5857E0` finds in pool `0x17BF428`
    /// for `guid`; `lookup` is `0x743E60` and `asset` is `0x43D200`.
    pub fn new<L, F, A, R>(owner: u32, guid: u32, row: Option<EmoteRow>, lookup: L, asset: F, mut acquire: A, release: R) -> Result<EmoteNode, String>
    where
        L: FnOnce(u32, u32) -> (Option<AnimAsset>, f32),
        F: FnOnce(u32) -> Option<AnimAsset>,
        A: FnMut(u32, usize),
        R: FnMut(u32, usize),
    {
        let mut out = EmoteNode {
            node: NodeHeader::constructed(owner),
            result: NodeHeader::default(),
            guid,
            looping: 0,
            child: None,
            pose: None,
        };
        let Some(row) = row else { return Ok(out) };
        out.looping = row.looping;
        let mut sampler = Sampler::new();
        if row.by_lookup != 0 {
            sampler.construct_bound(guid, row.handle, lookup, &mut acquire, release)?;
        } else {
            let Some(found) = asset(row.handle) else { return Ok(out) };
            sampler.set_asset(Some(found), &mut acquire, release)?;
        }
        let mut node = NodeHeader::constructed(owner);
        out.result = NodeHeader::constructed(owner);
        node.connect(EMOTE_RESULT_SLOT, Replaced::Nothing)?;
        out.child = Some(EmoteSampler { node, sampler });
        Ok(out)
    }

    /// `0x7436F0` (slot 2) `Evaluate`. Without a sampler the output is a copy of the skeleton's reference pose, when the
    /// call gives one (`0x743701..0x743769`). With one the sampler is evaluated once per pass through the Result node and
    /// the output is that node's input.
    pub fn evaluate<F>(&mut self, reference: Option<&SamplerReference>, sample_tracks: F) -> Result<Option<PoseRef>, String>
    where
        F: FnOnce(u32, f32) -> Result<Vec<BonePose>, String>,
    {
        let Some(child) = &mut self.child else {
            return Ok(reference.map(|r| Rc::new(r.pose.to_vec())));
        };
        let pose = &mut self.pose;
        self.result.evaluate_once(|| {
            let reference = reference.ok_or("0x74378A: a sampler is evaluated without a skeleton")?;
            let hash = child.sampler.clip.as_ref().map_or(0, |c| c.hash);
            *pose = Some(child.sampler.evaluate(reference, |time| sample_tracks(hash, time))?.to_vec());
            Ok(())
        })?;
        Ok(self.pose.clone().map(Rc::new))
    }

    /// `0x736E60` (slot 5): the graph's walk before a pass; the next [`EmoteNode::evaluate`] samples again.
    pub fn reset_evaluated(&mut self) {
        let result = &mut self.result;
        self.node.reset_evaluated_through(self.child.is_some().then_some(|| result.reset_evaluated()));
    }

    /// `0x743690` (slot 10): a node that does not loop and has a sampler answers the sampler's [`Sampler::wrapped`].
    pub fn finished(&self) -> bool {
        self.looping == 0 && self.child.as_ref().is_some_and(|c| c.sampler.wrapped())
    }

    /// `0x7436C0(x)` (slot 11): the same guards as [`EmoteNode::finished`], then the sampler's [`Sampler::ends_within`].
    pub fn finishes_within(&self, x: f32) -> Result<bool, String> {
        match &self.child {
            Some(c) if self.looping == 0 => c.sampler.ends_within(x),
            _ => Ok(false),
        }
    }

    /// `0x743900(dt)` (slot 16): the sampler advances by `dt`, queueing its clip events and looping when the row says so.
    pub fn update(&mut self, dt: f32, queue: &mut ClipEventQueue) -> Result<(), String> {
        let flags = u8::from(self.looping != 0) | ADVANCE_EVENTS;
        match &mut self.child {
            Some(c) => c.sampler.advance(dt, flags, self.guid, queue),
            None => Ok(()),
        }
    }

    /// The releases of `0x7438C0` (slot 1), in its order: the sampler (`0x6895D0`), then the Result node, then the composite's
    /// own word loses bits 0 and 1. Returns whether each was deleted, sampler first.
    pub fn release_children(&mut self) -> [bool; 2] {
        let sampler = self.child.as_mut().is_some_and(|c| c.node.release());
        let result = self.child.is_some() && self.result.release();
        self.node.word_08 &= 0xFFFC;
        [sampler, result]
    }

    /// `0x7438C0`: [`EmoteNode::release_children`], and the sampler's own destructor ([`Sampler::destruct`]). The deleted
    /// Result node cuts its input (`0x7389CD..0x7389DA`), which drops the sampler's last reference.
    pub fn destruct<R: FnMut(u32, usize)>(&mut self, release: R) {
        let [sampler_gone, result_gone] = self.release_children();
        if let Some(c) = &mut self.child {
            let cut = result_gone && c.node.unlink(EMOTE_RESULT_SLOT);
            if sampler_gone || cut {
                c.sampler.destruct(release);
            }
        }
    }
}

/// The entity's object in the pool `0x17BF888`, what an [`AimTreeNode`] reads of it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AimTreeActor {
    /// The object's vtable slot `+0xE0`; only 1 passes.
    pub kind: u32,
    /// `+0x170`, read by the constructor.
    pub word_170: u32,
    /// The byte `+0x2F4`; the update needs it non-zero.
    pub byte_2f4: u8,
    /// The record at `+0x2F0`: its point `+0x34`.
    pub from: [f32; 3],
    /// The record's quaternion `+0x44`.
    pub rotation: [f32; 4],
    /// The record's point `+0x54`.
    pub to: [f32; 3],
}

/// The clip handles of the [`AimTreeNode`] by offset `+0x2C`, `+0x30`, `+0x34`, `+0x38`, `+0x3C`, for mode 3 (`0x742DA9`).
pub const AIM_TREE_HANDLES_MODE_3: [u32; 5] = [0x0C29_AA2E, 0x786C_14D6, 0xD1B0_8A0F, 0x5CA0_1AB4, 0x5CA0_1AB4];
/// The clip handles for modes 1 and 2 (`0x742DC8`).
pub const AIM_TREE_HANDLES: [u32; 5] = [0xCF41_12F7, 0x6521_3F9B, 0xBF5E_C7C3, 0x7F92_258E, 0x7F92_258E];
/// `[0xDFC20C]`, radians per degree.
const AIM_TREE_DEG: f32 = f32::from_bits(0x3C8E_FA35);
/// `[0xB9776C]`: the weight of the mixer's second track at construction and of its fourth at each update.
const AIM_TREE_BASE_WEIGHT: f32 = 0.75;
/// `[0xDFDB4C]`: the rate of the two angles' smoothing, per second.
const AIM_TREE_SMOOTHING: f32 = 12.0;

/// The mixer's source ids: the three clips are 0..2 and the Subtract node is 3.
const AIM_TREE_SUBTRACT: u32 = 3;
/// The link slots inside the tree: the Subtract node's two inputs, the mixer's four tracks, the Result node's input.
const AIM_SLOT_SUBTRACT: [u32; 2] = [1, 2];
const AIM_SLOT_TRACK: [u32; 4] = [3, 4, 5, 6];
const AIM_SLOT_RESULT: u32 = 7;

/// The nodes inside an [`AimTreeNode`].
#[derive(Clone, Debug, PartialEq)]
pub struct AimTreeChildren {
    /// The samplers at `+0x2C`, `+0x30`, `+0x34`, `+0x38`, `+0x3C`: three clips, then the pair the Subtract node takes.
    pub samplers: [Sampler; 5],
    pub sampler_nodes: [NodeHeader; 5],
    /// The header of the Subtract node `+0x40` (`+0x38` minus `+0x3C`).
    pub subtract: NodeHeader,
    /// The header of the mixer `+0x44`.
    pub blend_node: NodeHeader,
    /// The mixer `+0x44`: tracks `+0x48`, `+0x4C`, `+0x50` over the three clips, `+0x54` (mode 1) over the Subtract node.
    pub blend: Blend,
    /// The header of the Result node `+0x28`.
    pub result: NodeHeader,
    /// The pose the Result node's input holds.
    pose: Option<PoseRef>,
}

/// The composite node of vtable `0xBD3288`, which names itself "TEST" (`0x742CC0`): three clips mixed by the two angles
/// between a point and a target, with an additive clip on top. Handle [`AIM_TREE_HANDLE`].
#[derive(Clone, Debug, PartialEq)]
pub struct AimTreeNode {
    pub node: NodeHeader,
    /// `+0x58`: the entity's guid.
    pub guid: u32,
    /// `+0x5C`: the smoothed mix of the three clips.
    pub mix: f32,
    /// `+0x60`: the smoothed point of the three clips' length they are held at.
    pub hold: f32,
    /// `+0x64`: 1, 2 or 3 from the actor's `+0x170`.
    pub mode: u32,
    /// `+0x68`: the angles have been set once.
    pub primed: u8,
    /// `+0x28..+0x54`: `None` when the constructor found no actor of kind 1.
    pub children: Option<AimTreeChildren>,
}

impl AimTreeNode {
    /// `0x742D10` (`eax` = `owner`, stack = the node, `guid`). `actor` is the object `0x5857E0` finds in pool `0x17BF888`.
    /// Without one of kind 1 only the node's own fields are set. The mode is 1 for `word_170` 0, 2 for `word_170 - 4 <= 1`
    /// (unsigned), 3 otherwise (`0x742D88..0x742DA2`). The samplers are made in the order `+0x2C`, `+0x30`, `+0x34`, `+0x3C`,
    /// `+0x38`, each with the handle of the mode ([`Sampler::construct_bound`], `0x743F20`); `lookup` is `0x743E60`.
    pub fn new<L, A, R>(owner: u32, guid: u32, actor: Option<&AimTreeActor>, mut lookup: L, mut acquire: A, mut release: R) -> Result<AimTreeNode, String>
    where
        L: FnMut(u32, u32) -> (Option<AnimAsset>, f32),
        A: FnMut(u32, usize),
        R: FnMut(u32, usize),
    {
        let mut out = AimTreeNode { node: NodeHeader::constructed(owner), guid, mix: 0.0, hold: 0.0, mode: 1, primed: 0, children: None };
        let Some(actor) = actor.filter(|a| a.kind == 1) else { return Ok(out) };
        if actor.word_170 != 0 {
            out.mode = if actor.word_170.wrapping_sub(4) <= 1 { 2 } else { 3 };
        }
        let handles = if out.mode == 3 { AIM_TREE_HANDLES_MODE_3 } else { AIM_TREE_HANDLES };
        let mut samplers: [Sampler; 5] = std::array::from_fn(|_| Sampler::new());
        for i in [0, 1, 2, 4, 3] {
            samplers[i].construct_bound(guid, handles[i], &mut lookup, &mut acquire, &mut release)?;
        }
        let mut sampler_nodes = [NodeHeader::constructed(owner); 5];
        let mut subtract = NodeHeader::constructed(owner);
        let mut blend_node = NodeHeader::constructed(owner);
        let result = NodeHeader::constructed(owner);
        let mut blend = Blend::new(4, owner);
        for weight in [0.0, AIM_TREE_BASE_WEIGHT, 0.0, 1.0] {
            blend.add_track(weight)?;
        }
        let top = &mut blend.slots_mut()[3];
        top.flags = (top.flags & 0xF9) | 1;
        sampler_nodes[3].connect(AIM_SLOT_SUBTRACT[0], Replaced::Nothing)?;
        sampler_nodes[4].connect(AIM_SLOT_SUBTRACT[1], Replaced::Nothing)?;
        for (i, node) in sampler_nodes.iter_mut().take(3).enumerate() {
            node.connect(AIM_SLOT_TRACK[i], Replaced::Nothing)?;
            blend.slots_mut()[i].source = Some(i as u32);
        }
        subtract.connect(AIM_SLOT_TRACK[3], Replaced::Nothing)?;
        blend.slots_mut()[3].source = Some(AIM_TREE_SUBTRACT);
        blend_node.connect(AIM_SLOT_RESULT, Replaced::Nothing)?;
        out.children = Some(AimTreeChildren { samplers, sampler_nodes, subtract, blend_node, blend, result, pose: None });
        Ok(out)
    }

    /// `0x742CD0` (slot 2) `Evaluate`: the mixer through the Result node, once per pass, and the output is that node's input.
    /// `sample_tracks(clip, time)` is Havok `sampleTracks`. An error without the inner nodes (the exe reads through them).
    pub fn evaluate<F>(&mut self, reference: &SamplerReference, mut sample_tracks: F) -> Result<PoseRef, String>
    where
        F: FnMut(u32, f32) -> Result<Vec<BonePose>, String>,
    {
        let c = self.children.as_mut().ok_or("0x742CD4: the aim tree has no Result node")?;
        let (samplers, blend, pose) = (&mut c.samplers, &c.blend, &mut c.pose);
        c.result.evaluate_once(|| {
            let mut sample = |s: &mut Sampler| {
                let hash = s.clip.as_ref().map_or(0, |clip| clip.hash);
                s.evaluate(reference, |time| sample_tracks(hash, time))
            };
            *pose = Some(blend.evaluate(reference.pose, |source| match source {
                AIM_TREE_SUBTRACT => {
                    let playing = sample(&mut samplers[3])?;
                    let held = sample(&mut samplers[4])?;
                    Subtract.evaluate(&playing, &held)
                }
                i => sample(samplers.get_mut(i as usize).ok_or_else(|| format!("aim tree mixer source {i}"))?),
            })?);
            Ok(())
        })?;
        c.pose.clone().ok_or_else(|| "0x742D03: the Result node was marked evaluated without a pose".to_string())
    }

    /// `0x736E60` (slot 5): the graph's walk before a pass; the next [`AimTreeNode::evaluate`] mixes again.
    pub fn reset_evaluated(&mut self) {
        let result = self.children.as_mut().map(|c| &mut c.result);
        self.node.reset_evaluated_through(result.map(|r| || r.reset_evaluated()));
    }

    /// `0x743230(dt)` (slot 16). Nothing unless the actor is there, is of kind 1 and has byte `+0x2F4` set. The direction
    /// `to - from`, normalised (`0x401630`), is taken into the frame of the record's quaternion; the two angles are
    /// `acos - 90 degrees` of its projections (`0x7433CB`, `0x74345B`). The angle up is held at -30 degrees or more, and
    /// gives `u = clamp((90 + up) / 120)`; the angle across gives `t = clamp((45 + across) / 90)`. Mode 3 takes `(hold, mix)`
    /// = `(u, t)`, the others `(t, 1 - u)`. After the first call both are smoothed by `clamp(dt * 12)`. The clips `+0x34`,
    /// `+0x30`, `+0x2C` are held at `duration * hold`; the mixer's weights follow `mix` (below one half: 0, `2 mix`,
    /// `1 - 2 mix`; otherwise `2 mix - 1`, `1 - (2 mix - 1)`, 0; the fourth 0.75); the sampler `+0x38` advances looping; and
    /// the Result node's graph is reset (`0x736B30`) and advanced (`0x736A80`), which runs the mixer's update.
    pub fn update(&mut self, dt: f32, actor: Option<&AimTreeActor>, queue: &mut ClipEventQueue) -> Result<(), String> {
        let Some(actor) = actor.filter(|a| a.kind == 1 && a.byte_2f4 != 0) else { return Ok(()) };
        let c = self.children.as_mut().ok_or("0x743574: the aim tree has no inner nodes")?;
        let [nx, ny, nz] = mercs2_core::d3dx::normalize(std::array::from_fn(|i| actor.to[i] - actor.from[i]));
        let [x, y, z, w] = actor.rotation;
        let s = 2.0 / (((z * z + w * w) + x * x) + y * y);
        let ws = w * s;
        let half_pi = AIM_TREE_DEG * 90.0;
        let angle = |v: f32| f64::from(v).acos() as f32 - half_pi;

        let a = ((x * s) * x + w * ws) - 1.0;
        let b = (y * s) * x + z * ws;
        let d = (z * s) * x - y * ws;
        let across = angle((d * nz + b * ny) + a * nx);

        let zs = z * s;
        let up_z = (w * ws + z * zs) - 1.0;
        let up_y = y * zs - x * ws;
        let up_x = y * ws + x * zs;
        let mut up = angle((up_z * nz + up_y * ny) + up_x * nx);

        let lowest = AIM_TREE_DEG * -30.0;
        // `comiss; ja`: an angle that is not above the lowest, a NaN too, takes the lowest.
        up = if up > lowest { up } else { lowest };
        // The exe's clamps are two `comiss` each and `f32::clamp` answers the same: a NaN and -0.0 pass through.
        let u = ((half_pi + up) / (half_pi - lowest)).clamp(0.0, 1.0);
        let t = ((AIM_TREE_DEG * 45.0 + across) / half_pi).clamp(0.0, 1.0);
        let (mut hold, mut mix) = if self.mode == 3 { (u, t) } else { (t, 1.0 - u) };
        if self.primed != 0 {
            let k = (dt * AIM_TREE_SMOOTHING).clamp(0.0, 1.0);
            hold = (hold - self.hold) * k + self.hold;
            mix = (mix - self.mix) * k + self.mix;
        } else {
            self.primed = 1;
        }
        self.hold = hold;
        self.mix = mix;

        for i in [2, 1, 0] {
            let sampler = &mut c.samplers[i];
            let duration = sampler.clip.as_ref().ok_or("0x743584: an aim tree sampler without a clip")?.duration;
            sampler.set_local_time(duration * self.hold)?;
        }
        let twice = mix * 2.0;
        let weights = if 0.5 > mix {
            [0.0, twice, 1.0 - twice]
        } else {
            let high = twice - 1.0;
            [high, 1.0 - high, 0.0]
        };
        for (slot, weight) in c.blend.slots_mut().iter_mut().zip([weights[0], weights[1], weights[2], AIM_TREE_BASE_WEIGHT]) {
            slot.weight = weight;
        }
        c.samplers[3].advance(dt, ADVANCE_LOOP, self.guid, queue)?;
        c.result.reset_advanced();
        let blend = &mut c.blend;
        c.result.advance(dt, |dt| drop(blend.update(dt)), |_| {});
        Ok(())
    }

    /// The releases of `0x743050` (slot 1 through `0x743030`), in its order: the samplers `+0x34`, `+0x30`, `+0x2C`, `+0x38`,
    /// `+0x3C`, the Subtract node, the mixer, the Result node; then the composite's own word loses bits 0 and 1. Returns
    /// whether each was deleted, in that order. The exe tests no pointer: an error without the inner nodes.
    pub fn release_children(&mut self) -> Result<[bool; 8], String> {
        let c = self.children.as_mut().ok_or("0x74305C: the aim tree's destructor reads through a null sampler")?;
        let s = &mut c.sampler_nodes;
        let gone = [
            s[2].release(),
            s[1].release(),
            s[0].release(),
            s[3].release(),
            s[4].release(),
            c.subtract.release(),
            c.blend_node.release(),
            c.result.release(),
        ];
        self.node.word_08 &= 0xFFFC;
        Ok(gone)
    }

    /// `0x743050`: [`AimTreeNode::release_children`] and every sampler's destructor ([`Sampler::destruct`]): the deleted
    /// Result node cuts the mixer, whose tracks and then the Subtract node's inputs let the samplers go (`0x7384B0`,
    /// `0x746040`).
    pub fn destruct<R: FnMut(u32, usize)>(&mut self, mut release: R) -> Result<(), String> {
        self.release_children()?;
        for sampler in self.children.iter_mut().flat_map(|c| c.samplers.iter_mut()) {
            sampler.destruct(&mut release);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bone table of the civilian skeleton `0x1EB535F8` in `20261021_chris-jacobs-mid-mission.dmp` (shared by
    /// `0x4004B451` and `0x4004B452`): the 128 hash slots at `+0x20` (`0x1E2B9E00`) and the 128 values at `+0x1C`
    /// (`0x1E2D2800`).
    const CAPTURE_HASHES: [u32; 128] = [
        0xFA900D00, 0, 0, 0, 0x07628784, 0x1CE73684, 0xFAEFB386, 0x248E1087, 0x705C4508, 0x2164EF09, 0, 0, 0, 0x1226F58D, 0xF450ED0D, 0, 0, 0,
        0x76853D12, 0xD34F7713, 0, 0, 0, 0, 0x02C94E18, 0x23F6F598, 0x67F90B9A, 0x3120671B, 0x24C5009C, 0x27ECDD1B, 0, 0, 0, 0, 0x901F6D22,
        0xBEFC09A2, 0x5CCB4A24, 0xCA0061A5, 0x328C1F25, 0, 0xBA8CA3A8, 0x76CDB1A9, 0, 0, 0, 0xEB6F1B2D, 0, 0, 0, 0xE1BB4731, 0, 0, 0, 0x24928DB5,
        0, 0, 0, 0, 0, 0xA6221FBB, 0, 0x163F93BD, 0x7F5D343E, 0x94E1E33E, 0x0CC71F3F, 0, 0xA76C9842, 0, 0xC2299AC4, 0x97234644, 0x5FB3BEC6,
        0x8DEFBC44, 0, 0, 0xA3A5094A, 0, 0, 0x2CCBCECD, 0, 0xA6EFDD4F, 0x31DB4F50, 0xCBC1EB51, 0x94380B52, 0, 0, 0, 0, 0, 0x5CA49BD8, 0x20F635D9, 0,
        0xC187105B, 0x0163705C, 0xB6E4575B, 0x54C6C05E, 0, 0, 0, 0, 0xB2C9CE63, 0x8C243564, 0x81B632E3, 0, 0, 0, 0xA6269CE9, 0, 0, 0, 0x4C7733ED, 0,
        0x03719EEF, 0xB63A7F6F, 0, 0, 0xFA761573, 0, 0, 0, 0x49FB1AF7, 0, 0, 0, 0, 0, 0, 0x05EA68FE, 0x66A26CFF,
    ];
    const CAPTURE_VALUES: [u32; 128] = [
        0x37, 0, 0, 0, 0x1D, 0x1E, 0x02, 0x36, 0x11, 0x1C, 0, 0, 0, 0x06, 0x2C, 0, 0, 0, 0x04, 0x2B, 0, 0, 0, 0, 0x25, 0x29, 0x22, 0x0A, 0x03, 0x31,
        0, 0, 0, 0, 0x07, 0x14, 0x35, 0x21, 0x2A, 0, 0x27, 0x34, 0, 0, 0, 0x16, 0, 0, 0, 0x2D, 0, 0, 0, 0x38, 0, 0, 0, 0, 0, 0x18, 0, 0x39, 0x1B,
        0x20, 0x24, 0, 0x05, 0, 0x08, 0x0B, 0x2E, 0x30, 0, 0, 0x12, 0, 0, 0x26, 0, 0x0F, 0x01, 0, 0x3A, 0, 0, 0, 0, 0, 0x0C, 0x28, 0, 0x10, 0x09,
        0x1F, 0x33, 0, 0, 0, 0, 0x13, 0x19, 0x2F, 0, 0, 0, 0x1A, 0, 0, 0, 0x0E, 0, 0x15, 0x3B, 0, 0, 0x17, 0, 0, 0, 0x23, 0, 0, 0, 0, 0, 0, 0x32,
        0x0D,
    ];

    /// The skeleton's bones in index order, rebuilt into a table, give the capture's 128 slots exactly, and the missing value.
    #[test]
    fn a_skeleton_table_equals_the_capture() {
        let mut bones = vec![0u32; 60];
        for (&h, &v) in CAPTURE_HASHES.iter().zip(&CAPTURE_VALUES) {
            if h != 0 {
                bones[v as usize] = h;
            }
        }
        assert!(bones.iter().all(|&h| h != 0), "the capture's values are the bone indices 0..59");
        let t = BoneTable::of_skeleton(&bones).unwrap();
        assert_eq!(t.hashes, CAPTURE_HASHES.to_vec());
        assert_eq!(t.values, CAPTURE_VALUES.to_vec());
        assert_eq!(t.lookup(GlobalSrt::BONE_HASH), 0);
        assert_eq!(t.lookup(0x1234_5678), 0xFFFF_FFFF);
    }

    /// The live rule of model `0x89D8DE72` (bones 31 and 36 share a hash; the table keeps 31 and holds one hash fewer
    /// than the bones): the first bone of a repeated hash, the later one in no slot.
    #[test]
    fn a_skeleton_with_a_repeated_hash_keeps_its_first_bone() {
        let t = BoneTable::of_skeleton(&[5, 9, 5]).unwrap();
        assert_eq!((t.lookup(5), t.lookup(9)), (0, 1));
        assert_eq!(t.hashes.iter().filter(|&&h| h != 0).count(), 2, "the later bone is not inserted");
        assert!(!t.values.iter().zip(&t.hashes).any(|(&v, &h)| h != 0 && v == 2), "no slot holds bone 2");
        assert!(BoneTable::of_skeleton(&[5, 0]).unwrap_err().contains("bone 1 has the hash 0"));
    }

    /// `0x743CD0`: no row, no draw; a row draws twice; a row with an empty clip list is the exe's divide by zero.
    #[test]
    fn a_row_lookup_draws_twice_per_row_and_refuses_an_empty_list() {
        use mercs2_core::random::Lcg;
        let row = |clips: Vec<u32>| LookupRow {
            handle: 0xF71C_4238,
            character: 0,
            gender: 0,
            primary_equipment_class: 0,
            primary_equipment_name: 0,
            in_use_equipment_class: 0,
            in_use_equipment_name: 0,
            clips,
            min_time_scale: 0.9,
            max_time_scale: 1.0,
        };
        let mut rng = Lcg::new(1);
        assert_eq!(row_lookup(None, &mut rng).unwrap(), ClipLookup::NONE);
        assert_eq!(rng.state, 1);
        let mut twice = Lcg::new(1);
        let d = twice.next_draw();
        let got = row_lookup(Some(&row(vec![10, 11, 12])), &mut rng).unwrap();
        assert_eq!((got.clip, got.min, got.max, rng.state), ([10, 11, 12][(d % 3) as usize], 0.9, 1.0, twice.state));
        let e = row_lookup(Some(&row(Vec::new())), &mut rng).unwrap_err();
        assert!(e.starts_with("0x743D53:"), "{e}");
    }
}

#[cfg(test)]
mod fn_vectors {
    use super::{Sampler, SamplerClip};
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `0x745900` (`Sampler::build_track_map`) against the exe's own bytes: `tests/fn_vectors/00745900.yaml` run by
    /// `mercs2_probe fn-vectors` on `mercs2_unpacked.exe`. Every case is compared. The exe's track count comes from the
    /// animation object (`clip+0x1C`, `+0x10`); the port reads the table's length, so the cases keep the two equal.
    #[test]
    fn fn_00745900_track_map() {
        const FN_745900: &str = include_str!("../tests/fn_vectors/00745900.vec");
        let v = Vectors::parse(FN_745900).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00745900"));
        assert_eq!(v.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"));
        assert_eq!(v.cases.len(), 6, "the spec's six cases");
        let word = |b: &[u8], off: usize| u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
            let ntracks = word(&c.inputs[2], 0x10) as usize;
            let bones = word(&c.inputs[5], 0x10) as usize;
            assert_eq!(bones, 8, "the spec keeps eight bones");
            assert!(ntracks <= 16, "the spec's table is sixteen words");
            assert_eq!(word(&c.outputs[0], 0x2C), 0x0C00_0000, "case {}: the map is the first bump block", c.index);
            let table: Vec<u32> = (0..ntracks).map(|i| word(&c.inputs[3], 4 * i)).collect();
            let hashes: Vec<u32> = (0..bones).map(|i| word(&c.inputs[6], 4 * i)).collect();
            let mut s = Sampler::new();
            s.clip = Some(SamplerClip { hash: 0, duration: 0.0, root_speed: 0.0, events: Vec::new(), track_bones: table });
            s.bones = Some(hashes);
            s.build_track_map().expect("a clip and bones");
            let exe: Vec<u16> = (0..bones).map(|i| u16::from_le_bytes([c.outputs[1][2 * i], c.outputs[1][2 * i + 1]])).collect();
            assert_eq!(s.track_map, exe, "case {}: the bone-to-track map", c.index);
        }
    }
}
