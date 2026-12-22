//! The Minimap's objectives (new file: the list, its three animations and their update are one system of the exe,
//! `0x0061ECD0..0x00621600`, too large for `widget.rs`). The draw is `mercs2_engine::widget_pass`'s.
//!
//! A node (`0x44` bytes, `0x00620830`) lives on the pending list `+0x7E8` from its add until the merge `0x00620710`
//! puts the pending list in front of the drawn list `+0x7E4`; both are newest first. The name table `+0x1DC` (count)
//! indexes every node of both lists by its name's hash until the merge frees a node marked for removal.

/// `[0xBEAA2C]`: the `-0.0` a speed is negated from (`0x0061ED93`) and a heading is taken off (`0x0062068C`).
const NEG_ZERO: f32 = -0.0;
/// `[0xBEAAD4]` = `0x437F0042`: the alpha's scale to a byte (`0x0061EF2B`).
const ALPHA_TO_BYTE: f32 = f32::from_bits(0x437F_0042);
/// `2^63`: the bound of the 64-bit integer `fistp` writes (`0x0061EF47`).
const TWO_POW_63: f64 = 9_223_372_036_854_775_808.0;
/// `[0xBEAC5C]` = `0x3B80805F`: a byte's scale to 0..1 in the alpha and sonar animations (`0x0061EF04`, `0x005B9E3F`).
pub const BYTE_TO_UNIT: f32 = f32::from_bits(0x3B80_805F);

/// Node flags `+0x40`.
pub mod flags {
    /// The node has a texture (`0x00620960`); without one the draw puts a black square under it.
    pub const TEXTURED: u8 = 1;
    /// `bSticky`: drawn outside the radius, pinned to the rim (`0x0061FD52`, `0x006206AA`).
    pub const STICKY: u8 = 2;
    /// Set on each pending node by the merge (`0x00620725`).
    pub const MERGED: u8 = 4;
    /// `MinimapRemoveObjective` (`0x02483829`): the merge frees it.
    pub const REMOVE: u8 = 8;
    /// `bRotate`: turns with the map (`0x0061FD7D`).
    pub const ROTATE: u8 = 0x10;
    /// `bOriented`: takes its guid's heading (`0x00620659`).
    pub const ORIENTED: u8 = 0x20;
}

/// `0x00620830`'s cap: no node is added while the name table holds `0xBF` (`0x00620897`).
pub const OBJECTIVE_CAP: usize = 0xBF;

/// What `MinimapAddObjective` (`0x005B96E0`) hands `0x00620830`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectiveArgs {
    pub name: u32,
    pub pos: [f32; 3],
    /// Bytes r, g, b, a from the low end; `0xFFFFFFFF` when the colour was not read.
    pub colour: u32,
    pub size: [f32; 2],
    pub texture: u32,
    pub guid: u64,
    pub sticky: bool,
    pub rotate: bool,
    pub oriented: bool,
    pub layer: i32,
}

/// One node of `0x00620830`.
#[derive(Clone, Debug, PartialEq)]
pub struct Objective {
    /// `+0x00`: bytes r, g, b, a from the low end.
    pub colour: u32,
    /// `+0x04..+0x0C`: the place, or the offset from the guid's place.
    pub pos: [f32; 3],
    /// `+0x10`, `+0x14`: half width and half height, in viewport units.
    pub size: [f32; 2],
    /// `+0x18`: radians.
    pub angle: f32,
    /// `+0x1C`, `+0x20`: where `0x00620620` last put it on the screen.
    pub screen: [f32; 2],
    /// `+0x24`.
    pub name: u32,
    /// `+0x28`: the texture's name hash, 0 for none.
    pub texture: u32,
    /// `+0x2C`.
    pub guid: u64,
    /// `+0x30`: 1..7; the draw runs layer 7 first.
    pub layer: i8,
    /// `+0x3C`: newest first.
    pub anims: Vec<Anim>,
    /// `+0x40`: [`flags`].
    pub flags: u8,
}

/// An animation (`+0x0C` duration, 0 or less for none; `+0x10` its kind).
#[derive(Clone, Debug, PartialEq)]
pub struct Anim {
    pub duration: f32,
    pub kind: AnimKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AnimKind {
    Size(SizeAnim),
    Alpha(AlphaAnim),
    Sonar(SonarAnim),
}

impl AnimKind {
    /// `+0x10`: what `MinimapUnanimateObjective` names by `size`, `alpha` and `sonar`.
    pub fn type_id(&self) -> u32 {
        match self {
            AnimKind::Size(_) => 0,
            AnimKind::Alpha(_) => 1,
            AnimKind::Sonar(_) => 2,
        }
    }
}

/// Vtable `0xBBC900` (`0x38` bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct SizeAnim {
    /// `+0x14`, `+0x18`.
    pub min: [f32; 2],
    /// `+0x1C`, `+0x20`.
    pub max: [f32; 2],
    /// `+0x24`, `+0x28`.
    pub speed: [f32; 2],
    /// `+0x2C`.
    pub one_way: bool,
    /// `+0x30`, `+0x34`: the node's size at the start, put back by the destructor `0x0061ECF0`.
    pub saved: [f32; 2],
}

/// Vtable `0xBBC90C` (`0x38` bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct AlphaAnim {
    /// `+0x14`.
    pub min: f32,
    /// `+0x18`.
    pub max: f32,
    /// `+0x1C`.
    pub speed: f32,
    /// `+0x20`.
    pub one_way: bool,
    /// `+0x24..+0x30`: the node's colour bytes at the start, put back by the destructor `0x0061EE50`.
    pub saved: [u32; 4],
    /// `+0x34`.
    pub alpha: f32,
}

/// Vtable `0xBBC918` (`0x80` bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct SonarAnim {
    /// `+0x14`.
    pub texture: u32,
    /// `+0x18`.
    pub total: i32,
    /// `+0x1C`: at most 8.
    pub visible: i32,
    /// `+0x20`.
    pub min: f32,
    /// `+0x24`.
    pub max: f32,
    /// `+0x28`.
    pub delay: f32,
    /// `+0x2C`, clamped to 0..1.
    pub alpha_at_min: f32,
    /// `+0x30`, clamped to 0..1.
    pub alpha_at_max: f32,
    /// `+0x34`.
    pub grow: f32,
    /// `+0x40..+0x4C`.
    pub rgba: [f32; 4],
    /// `+0x50`.
    pub timer: f32,
    /// `+0x54`.
    pub spawned: i32,
    /// `+0x58`.
    pub count: i32,
    /// `+0x5C..+0x78`.
    pub blips: [f32; 8],
}

/// What `MinimapAnimateObjectiveSonar` (`0x005B9E90`) hands the constructor `0x0061EF70`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SonarArgs {
    pub texture: u32,
    pub total: i32,
    pub visible: i32,
    pub min: f32,
    pub max: f32,
    pub delay: f32,
    pub alpha_at_min: f32,
    pub alpha_at_max: f32,
    pub grow: f32,
    pub colour: u32,
}

/// `[0xB9B664]`.
const ONE: f32 = 1.0;

/// `0 > v` gives 0, `v > 1` gives 1 (`0x0061EFB5`); a NaN stays, as it does through `clamp`.
fn clamp_unit(v: f32) -> f32 {
    v.clamp(0.0, ONE)
}

fn colour_bytes(c: u32) -> [u32; 4] {
    [c & 0xFF, (c >> 8) & 0xFF, (c >> 16) & 0xFF, c >> 24]
}

impl SonarAnim {
    /// The binding's zeroed object and the constructor `0x0061EF70`. With no growth and some visible blips the
    /// blips are laid out from the largest down and every blip counts as spawned (`0x0061F075..0x0061F0AC`); the
    /// drawn count `+0x58` stays 0.
    pub fn new(a: SonarArgs) -> SonarAnim {
        let [r, g, b, al] = colour_bytes(a.colour).map(|v| v as f32 * BYTE_TO_UNIT);
        let mut s = SonarAnim {
            texture: a.texture,
            total: a.total,
            visible: if a.visible > 8 { 8 } else { a.visible },
            min: a.min,
            max: a.max,
            delay: a.delay,
            alpha_at_min: clamp_unit(a.alpha_at_min),
            alpha_at_max: clamp_unit(a.alpha_at_max),
            grow: a.grow,
            rgba: [r, g, b, al],
            timer: 0.0,
            spawned: 0,
            count: 0,
            blips: [0.0; 8],
        };
        if s.grow == 0.0 && s.visible > 0 {
            let step = (s.max - s.min) / s.visible as f32;
            let mut v = s.max;
            for i in 0..s.visible as usize {
                s.blips[i] = v;
                v -= step;
            }
            s.spawned = s.visible;
            s.total = s.visible;
        }
        s
    }

    /// `qsort` (MSVCR80) of the drawn blips with the comparator `0x0061F3F0` (1 when the second is above the first,
    /// else 0). At most 8 elements, so the CRT's `shortsort` runs alone: each pass moves the first of the smallest
    /// to the end, which leaves them largest first.
    fn sort(&mut self) {
        let n = self.count.clamp(0, 8) as usize;
        if n < 2 {
            return;
        }
        let mut hi = n - 1;
        while hi > 0 {
            let mut max = 0;
            for p in 1..=hi {
                if self.blips[max] > self.blips[p] {
                    max = p;
                }
            }
            self.blips.swap(max, hi);
            hi -= 1;
        }
    }

    /// The 7-float move `+0x60..+0x7B` to `+0x5C` (`0x0061F153`): the last blip stays.
    fn shift(&mut self) {
        self.blips.copy_within(1..8, 0);
    }

    /// The update `0x0061F0C0`.
    fn step(&mut self, dt: f32) {
        if self.count >= 2 {
            self.sort();
        }
        for i in 0..self.count.clamp(0, 8) as usize {
            self.blips[i] += self.grow * dt;
        }
        if self.spawned < self.total {
            self.timer -= dt;
            if 0.0 > self.timer {
                self.spawned += 1;
                self.timer = self.delay;
                if self.count >= self.visible {
                    if self.grow > 0.0 {
                        self.shift();
                    }
                    self.count -= 1;
                }
                let v = if self.grow >= 0.0 { self.min } else { self.max };
                match usize::try_from(self.count).ok().filter(|&i| i < 8) {
                    Some(i) => self.blips[i] = v,
                    None => println!(
                        "[retail-defect] 0x0061F18D the sonar's blip {} is written outside its 8 (visible {}): the exe writes over its own count (catalog 111); not written",
                        self.count, self.visible
                    ),
                }
                self.count += 1;
                if self.count >= 2 {
                    self.sort();
                }
            }
        }
        if self.count > 0 {
            while self.blips[0] > self.max {
                self.count -= 1;
                self.shift();
                if self.count <= 0 {
                    break;
                }
            }
            while self.count > 0 && self.count <= 8 && self.min > self.blips[self.count as usize - 1] {
                self.count -= 1;
            }
        }
    }

    /// The blips the draw `0x0061F230` shows: each blip's size and alpha, the alpha `(r - min) / (max - min)` of the
    /// way from the alpha at the largest to the one at the smallest, clamped to 0..1.
    pub fn drawn(&self) -> Vec<(f32, f32)> {
        let span = self.alpha_at_min - self.alpha_at_max;
        let inv = ONE / (self.max - self.min);
        (0..self.count.clamp(0, 8) as usize)
            .map(|i| {
                let r = self.blips[i];
                let a = (r - self.min) * inv * span + self.alpha_at_max;
                (r, clamp_unit(a))
            })
            .collect()
    }
}

impl Anim {
    /// The update (vtable `+4`).
    fn step(&mut self, node: &mut NodeFields, dt: f32) {
        match &mut self.kind {
            AnimKind::Size(s) => size_step(s, node.size, dt),
            AnimKind::Alpha(a) => alpha_step(a, node.colour, dt),
            AnimKind::Sonar(s) => s.step(dt),
        }
    }

    /// The destructor (vtable `+0`): a size animation puts the node's size back (`0x0061ECF0`), an alpha animation its
    /// colour (`0x0061EE50`); the free the exe's version ends with is the Rust drop.
    fn finish(&self, node: &mut NodeFields) {
        match &self.kind {
            AnimKind::Size(s) => *node.size = s.saved,
            AnimKind::Alpha(a) => *node.colour = (a.saved[3] << 24) | (a.saved[2] << 16) | (a.saved[1] << 8) | a.saved[0],
            AnimKind::Sonar(_) => {}
        }
    }
}

/// The node fields an animation reads and writes.
struct NodeFields<'a> {
    size: &'a mut [f32; 2],
    colour: &'a mut u32,
}

/// `0x0061ED20`: each axis grows by its speed; past the largest it starts again from the smallest (one way, growing)
/// or turns back; under the smallest it starts again from the largest (one way, shrinking) or turns back.
fn size_step(s: &mut SizeAnim, size: &mut [f32; 2], dt: f32) {
    let axes = size.iter_mut().zip(s.speed.iter_mut()).zip(s.min.iter().zip(&s.max));
    for ((v, speed), (&min, &max)) in axes {
        *v += dt * *speed;
        if *v > max {
            if s.one_way && *speed >= 0.0 {
                *v = min;
            } else {
                *speed = NEG_ZERO - speed.abs();
            }
        } else if min > *v {
            if s.one_way && 0.0 > *speed {
                *v = max;
            } else {
                *speed = speed.abs();
            }
        }
    }
}

/// `0x0061EE90`: the alpha moves by its speed between the two bounds as the size does, and the node's colour is
/// the saved r, g, b under the alpha's byte (`fistp` with truncation of `alpha * [0xBEAAD4]`).
fn alpha_step(a: &mut AlphaAnim, colour: &mut u32, dt: f32) {
    a.alpha += a.speed * dt;
    if a.alpha > a.max {
        if a.one_way && a.speed >= 0.0 {
            a.alpha = a.min;
        } else {
            a.alpha = a.max;
            a.speed = NEG_ZERO - a.speed.abs();
        }
    } else if a.min > a.alpha {
        if a.one_way && 0.0 > a.speed {
            a.alpha = a.max;
        } else {
            a.alpha = a.min;
            a.speed = a.speed.abs();
        }
    }
    let scaled = (f64::from(a.alpha) * f64::from(ALPHA_TO_BYTE)).trunc();
    // `fistp` with truncation: a value outside the 64-bit integer range, or a NaN, is the indefinite integer
    // `0x8000000000000000`, whose low dword is 0. `as i64` would saturate instead, and its low dword is not 0.
    let byte = if (-TWO_POW_63..TWO_POW_63).contains(&scaled) { scaled as i64 as u32 } else { 0 };
    *colour = (byte << 24) | (a.saved[2] << 16) | (a.saved[1] << 8) | a.saved[0];
}

impl Objective {
    /// `0x0061F490`: each animation with a duration loses `dt` of it and ends (its destructor runs) when none is
    /// left; the rest update.
    pub fn step_anims(&mut self, dt: f32) {
        let mut anims = std::mem::take(&mut self.anims);
        let mut kept = Vec::with_capacity(anims.len());
        for mut anim in anims.drain(..) {
            let mut fields = NodeFields { size: &mut self.size, colour: &mut self.colour };
            if anim.duration > 0.0 {
                anim.duration -= dt;
                if anim.duration <= 0.0 {
                    anim.finish(&mut fields);
                    continue;
                }
            }
            anim.step(&mut fields, dt);
            kept.push(anim);
        }
        self.anims = kept;
    }

    /// `0x0061F440(type)`: every animation of the kind ends, in list order.
    pub fn end_anims_of(&mut self, type_id: u32) {
        let anims = std::mem::take(&mut self.anims);
        for anim in anims {
            if anim.kind.type_id() == type_id {
                anim.finish(&mut NodeFields { size: &mut self.size, colour: &mut self.colour });
            } else {
                self.anims.push(anim);
            }
        }
    }

    /// `0x0061F410`: every animation ends.
    pub fn end_all_anims(&mut self) {
        for anim in std::mem::take(&mut self.anims) {
            anim.finish(&mut NodeFields { size: &mut self.size, colour: &mut self.colour });
        }
    }

    /// `0x00620620`: the place is the node's own, offset by its guid's when that guid has one (`0x00665AF0`); an
    /// oriented node takes `-0.0 - heading` (`0x00823BC0`); then the screen point (`0x00621460`, pinned to the rim
    /// when sticky).
    pub fn place(&mut self, place: &dyn Fn(u64) -> Option<([f32; 3], f32)>, project: &dyn Fn(f32, f32, bool) -> [f32; 2]) {
        let (mut x, mut z) = (self.pos[0], self.pos[2]);
        if self.guid != 0 {
            if let Some((at, heading)) = place(self.guid) {
                x += at[0];
                z += at[2];
                if self.flags & flags::ORIENTED != 0 {
                    self.angle = NEG_ZERO - heading;
                }
            }
        }
        self.screen = project(x, z, self.flags & flags::STICKY != 0);
    }
}

impl SizeAnim {
    pub fn new(node_size: [f32; 2], min: [f32; 2], max: [f32; 2], one_way: bool, speed: [f32; 2]) -> SizeAnim {
        SizeAnim { min, max, speed, one_way, saved: node_size }
    }
}

impl AlphaAnim {
    pub fn new(node_colour: u32, min: f32, max: f32, one_way: bool, speed: f32) -> AlphaAnim {
        let saved = colour_bytes(node_colour);
        AlphaAnim { min, max, speed, one_way, saved, alpha: saved[3] as f32 * BYTE_TO_UNIT }
    }
}

/// The two lists of a Minimap.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Objectives {
    /// `+0x7E4`, the drawn list, head first.
    pub active: Vec<Objective>,
    /// `+0x7E8`, head first.
    pub pending: Vec<Objective>,
}

impl Objectives {
    /// The name table's count `+0x1DC`.
    pub fn count(&self) -> usize {
        self.active.len() + self.pending.len()
    }

    /// `0x00620EB0` (slot body `0x03070000`): the node the name table holds for `name`.
    pub fn find_mut(&mut self, name: u32) -> Option<&mut Objective> {
        self.pending.iter_mut().chain(self.active.iter_mut()).find(|o| o.name == name)
    }

    /// `0x00620830`: a name the table holds is the same node again (its removal mark cleared, its animations kept);
    /// otherwise a new node at the head of the pending list, unless the table is full. The fields are set, the
    /// heading cleared, then it is placed (`0x00620620`) and its animations step by 0 (`0x0061F490`). (A texture is
    /// also asked of the GUI's texture manager, `0x00618760`; the widget pass fetches by hash.)
    pub fn add(&mut self, a: &ObjectiveArgs, place: &dyn Fn(u64) -> Option<([f32; 3], f32)>, project: &dyn Fn(f32, f32, bool) -> [f32; 2]) {
        let full = self.count() >= OBJECTIVE_CAP;
        let node = match self.find_mut(a.name) {
            Some(node) => {
                node.flags &= !flags::REMOVE;
                node
            }
            None if full => return,
            None => {
                self.pending.insert(
                    0,
                    Objective { colour: 0, pos: [0.0; 3], size: [0.0; 2], angle: 0.0, screen: [0.0; 2], name: a.name, texture: 0, guid: 0, layer: 7, anims: Vec::new(), flags: 0 },
                );
                &mut self.pending[0]
            }
        };
        node.name = a.name;
        node.pos = a.pos;
        node.size = a.size;
        node.texture = a.texture;
        node.colour = a.colour;
        node.guid = a.guid;
        let keep = node.flags & !(flags::TEXTURED | flags::STICKY | flags::ROTATE | flags::ORIENTED);
        node.flags = keep
            | if a.texture != 0 { flags::TEXTURED } else { 0 }
            | if a.sticky { flags::STICKY } else { 0 }
            | if a.rotate { flags::ROTATE } else { 0 }
            | if a.oriented { flags::ORIENTED } else { 0 };
        node.angle = 0.0;
        node.layer = a.layer.clamp(1, 7) as i8;
        node.place(place, project);
        node.step_anims(0.0);
    }

    /// `MinimapRemoveObjective`'s `0x00620E60` (slot body `0x024837C0`): the node is marked; the merge frees it.
    pub fn remove(&mut self, name: u32) {
        if let Some(node) = self.find_mut(name) {
            node.flags |= flags::REMOVE;
        }
    }

    /// The part of the update `0x00620280` that walks the drawn list (`0x0062057A`): each node is placed and its
    /// animations step.
    pub fn update(&mut self, dt: f32, place: &dyn Fn(u64) -> Option<([f32; 3], f32)>, project: &dyn Fn(f32, f32, bool) -> [f32; 2]) {
        for node in &mut self.active {
            node.place(place, project);
            node.step_anims(dt);
        }
    }

    /// The list part of `0x00620710`: every pending node is marked merged and the pending list goes in front of the
    /// drawn one; then each node marked for removal leaves the lists and the name table, its animations ending.
    pub fn merge(&mut self) {
        if !self.pending.is_empty() {
            let mut list = std::mem::take(&mut self.pending);
            for node in &mut list {
                node.flags |= flags::MERGED;
            }
            list.append(&mut self.active);
            self.active = list;
        }
        self.active.retain(|node| node.flags & flags::REMOVE == 0);
    }

    /// `0x006209F0` (the stack argument the Minimap; the Minimap destructor `0x0061F860` calls it): every node of the
    /// drawn list and then of the pending list, each from its head, leaves the name table (`0x006218D0`, its name
    /// in `ECX`), has its animations destroyed in list order (vtable slot 0 with 1) and is freed; both heads end 0.
    pub fn clear(&mut self) {
        for list in [&mut self.active, &mut self.pending] {
            for mut node in std::mem::take(list) {
                node.end_all_anims();
            }
        }
    }

    /// The draw's order (`0x0061FD10`): layer 7 down to 1, each in list order.
    pub fn draw_order(&self) -> impl Iterator<Item = &Objective> {
        (1..=7i8).rev().flat_map(move |layer| self.active.iter().filter(move |o| o.layer == layer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(name: u32) -> ObjectiveArgs {
        ObjectiveArgs { name, pos: [1.0, 2.0, 3.0], colour: 0xFF00_80FF, size: [3.0, 3.0], texture: 0, guid: 0, sticky: true, rotate: false, oriented: false, layer: 7 }
    }

    fn no_place(_: u64) -> Option<([f32; 3], f32)> {
        None
    }

    fn at(x: f32, z: f32, _: bool) -> [f32; 2] {
        [x, z]
    }

    /// `0x00620830` then `0x00620710`: a new node waits on the pending list, is drawn after the merge, newest first;
    /// a removed one leaves at the next merge, and a re-add before it keeps the node.
    #[test]
    fn nodes_are_drawn_after_the_merge_newest_first() {
        let mut o = Objectives::default();
        o.add(&args(1), &no_place, &at);
        o.add(&args(2), &no_place, &at);
        assert!(o.active.is_empty());
        assert_eq!(o.count(), 2);
        o.merge();
        assert_eq!(o.active.iter().map(|n| n.name).collect::<Vec<_>>(), [2, 1]);
        assert!(o.active.iter().all(|n| n.flags & flags::MERGED != 0));
        o.remove(1);
        o.add(&args(1), &no_place, &at);
        o.merge();
        assert_eq!(o.count(), 2, "the re-add cleared the mark");
        o.remove(2);
        o.merge();
        assert_eq!(o.active.iter().map(|n| n.name).collect::<Vec<_>>(), [1]);
    }

    /// The cap `0xBF` (`0x00620897`): the table's count includes nodes marked for removal until the merge.
    #[test]
    fn the_table_holds_at_most_0xbf() {
        let mut o = Objectives::default();
        for n in 0..0xC0u32 {
            o.add(&args(n + 1), &no_place, &at);
        }
        assert_eq!(o.count(), OBJECTIVE_CAP);
    }

    /// `0x00620620`: a guid's place offsets the node's; the screen point comes from the projection, pinned when sticky.
    #[test]
    fn a_guid_node_is_placed_from_its_guid() {
        let mut o = Objectives::default();
        let a = ObjectiveArgs { guid: 7, oriented: true, ..args(1) };
        o.add(&a, &|g| (g == 7).then_some(([10.0, 0.0, 20.0], 0.5)), &|x, z, pin| [x + if pin { 100.0 } else { 0.0 }, z]);
        let n = &o.pending[0];
        assert_eq!(n.screen, [111.0, 23.0]);
        assert_eq!(n.angle.to_bits(), (-0.5f32).to_bits());
    }

    /// `0x0061ED20` with `0x0061ECF0`: a two-way size bounces at the bounds; ending it puts the size back.
    #[test]
    fn a_size_animation_bounces_and_restores() {
        let mut o = Objectives::default();
        o.add(&args(1), &no_place, &at);
        let n = &mut o.pending[0];
        n.end_anims_of(0);
        let s = SizeAnim::new(n.size, [2.0, 2.0], [4.0, 4.0], false, [10.0, 10.0]);
        n.anims.insert(0, Anim { duration: 0.0, kind: AnimKind::Size(s) });
        n.step_anims(0.2);
        assert_eq!(n.size, [5.0, 5.0]);
        let AnimKind::Size(s) = &n.anims[0].kind else { unreachable!() };
        assert_eq!(s.speed, [-10.0, -10.0]);
        n.end_anims_of(0);
        assert_eq!(n.size, [3.0, 3.0]);
        assert!(n.anims.is_empty());
    }

    /// `0x0061EE90`: the alpha byte is `trunc(alpha * 255.00101)` over the saved colour; a duration ends it.
    #[test]
    fn an_alpha_animation_writes_the_byte_and_ends_with_its_duration() {
        let mut o = Objectives::default();
        o.add(&args(1), &no_place, &at);
        let n = &mut o.pending[0];
        let a = AlphaAnim::new(n.colour, 0.0, 1.0, false, -0.5);
        n.anims.insert(0, Anim { duration: 1.0, kind: AnimKind::Alpha(a) });
        n.step_anims(0.5);
        let AnimKind::Alpha(a) = &n.anims[0].kind else { unreachable!() };
        let want = (f64::from(a.alpha) * f64::from(ALPHA_TO_BYTE)).trunc() as u32;
        assert_eq!(n.colour, (want << 24) | 0x0000_80FF);
        n.step_anims(0.5);
        assert!(n.anims.is_empty());
        assert_eq!(n.colour, 0xFF00_80FF);
    }

    /// `0x0061F0C0`: blips are born at the smallest size every `delay`, grow, are kept largest first, and leave past
    /// the largest; at most `visible` are drawn.
    #[test]
    fn sonar_blips_are_born_grow_and_leave() {
        let mut s = SonarAnim::new(SonarArgs { texture: 1, total: 999_999, visible: 2, min: 4.0, max: 32.0, delay: 0.5, alpha_at_min: 1.0, alpha_at_max: 1.0, grow: 32.0, colour: 0xFFFF_FFFF });
        s.step(0.25);
        assert_eq!((s.count, s.blips[0]), (1, 4.0));
        s.step(0.25);
        s.step(0.25);
        assert_eq!(s.count, 1, "the timer reached 0, which is not below it");
        s.step(0.25);
        assert_eq!(s.count, 2);
        assert!(s.blips[0] > s.blips[1]);
        for _ in 0..40 {
            s.step(0.25);
            assert!(s.count <= 2);
            assert!(s.drawn().iter().all(|&(r, _)| r <= 32.0));
        }
    }

    /// `0x0061EF70`: with no growth the blips are laid out and all spawned, but none is drawn.
    #[test]
    fn a_still_sonar_draws_nothing() {
        let s = SonarAnim::new(SonarArgs { texture: 1, total: 4, visible: 2, min: 2.0, max: 8.0, delay: 1.0, alpha_at_min: 0.0, alpha_at_max: 1.0, grow: 0.0, colour: 0xFFFF_FFFF });
        assert_eq!((s.spawned, s.total, s.count), (2, 2, 0));
        assert_eq!(&s.blips[..2], &[8.0, 5.0]);
        assert!(s.drawn().is_empty());
    }

    /// The original's vz capture (`runs/menus/gps_route_vz/1219_160729`, dump at 12 s; `ws-pda5/p5_mm_obj.txt`,
    /// `p5_mm_node1.txt`, `p5_mm_node2.txt`, `p5_slot2.txt`, `p5_ent_b3651.txt`): the Minimap `[0xEDB21C]` holds two
    /// objectives, the GPS beacon (no guid) and a mission objective on guid `0xB3651` (offset `(0, 2, 0)` from its
    /// SceneObject row). Both are sticky; their screen points `+0x1C/+0x20` come out bit for bit from the widget's
    /// centre, radius, rotation, focus and range and the slot's scale.
    #[test]
    fn the_vz_capture_places_its_two_objectives() {
        let frame = crate::widget::MinimapFrame { centre: [1641.0, 868.5], radius: 50.0, scale: 2.25, aspect: 1.0 };
        // `+0x190..+0x198` (the owner's `+0x170` is (66, -36.48, 206)), `+0x148`.
        let focus = [f32::from_bits(0x4280_AA49), f32::from_bits(0xC20D_FC9A), f32::from_bits(0x434B_F8FC)];
        let rotation = f32::from_bits(0x3F30_32CB);
        let project = |x: f32, z: f32, pin: bool| frame.project(focus, 150.0, rotation, x, z, pin).0;
        let mut o = Objectives::default();
        let gps = ObjectiveArgs { name: 0x9B05_7595, pos: [-200.0, 0.0, 164.0], colour: 0xFFFF_FFFF, size: [10.666667; 2], texture: 0x8E95_AED8, guid: 0, sticky: true, rotate: false, oriented: false, layer: 4 };
        let mission = ObjectiveArgs { name: 0xC074_5706, pos: [0.0, 2.0, 0.0], colour: 0xFF00_C8FF, size: [10.666667; 2], texture: 0x58AD_0AD8, guid: 0xB3651, sticky: true, rotate: false, oriented: false, layer: 5 };
        let row = [f32::from_bits(0xC4B8_BB49), f32::from_bits(0xC20D_AA80), f32::from_bits(0x4527_56B5)];
        let place = |g: u64| (g == 0xB3651).then_some((row, 0.0));
        o.add(&mission, &place, &project);
        o.add(&gps, &place, &project);
        o.merge();
        let got: Vec<_> = o.active.iter().map(|n| (n.name, n.screen.map(f32::to_bits), n.flags & 7, n.layer, n.size[0].to_bits())).collect();
        assert_eq!(
            got,
            [(0x9B05_7595, [0x44D6_EA7B, 0x446E_DA68], 7, 4, 0x412A_AAAB), (0xC074_5706, [0x44DA_FABE, 0x444F_C187], 7, 5, 0x412A_AAAB)]
        );
    }

    /// The draw's order: layer 7 first, list order inside a layer.
    #[test]
    fn the_draw_runs_layer_seven_first() {
        let mut o = Objectives::default();
        o.add(&ObjectiveArgs { layer: 4, ..args(1) }, &no_place, &at);
        o.add(&ObjectiveArgs { layer: 9, ..args(2) }, &no_place, &at);
        o.add(&ObjectiveArgs { layer: 4, ..args(3) }, &no_place, &at);
        o.merge();
        assert_eq!(o.draw_order().map(|n| n.name).collect::<Vec<_>>(), [2, 3, 1]);
    }
}

/// The exe's own machine code (`mercs2_probe fn-vectors` on `tests/fn_vectors/*.yaml`) against the animation steps
/// above, row by row: the exe's captured bytes against the port's values, bit for bit.
#[cfg(test)]
mod fn_vectors {
    use super::{alpha_step, size_step, Anim, AnimKind, AlphaAnim, Objective, SizeAnim, SonarAnim};
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `0x0061EE90`: the vectors the exe made on the image the workspace's notes name.
    const ALPHA_VECTORS: &str = include_str!("../tests/fn_vectors/0061ee90.vec");
    /// `0x0061ED20`.
    const SIZE_VECTORS: &str = include_str!("../tests/fn_vectors/0061ed20.vec");
    /// `0x0061F490`.
    const STEP_ANIMS_VECTORS: &str = include_str!("../tests/fn_vectors/0061f490.vec");
    /// `0x0061F0C0`.
    const SONAR_VECTORS: &str = include_str!("../tests/fn_vectors/0061f0c0.vec");

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_signalling(bits: u32) -> bool {
        (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0 && (bits & 0x0040_0000) == 0
    }

    /// Brief, signalling-NaN rule: the harness keeps a signalling NaN's bits through `fld` and a real x87 quiets it at
    /// the load, so on a row with a signalling-NaN input both sides get the top mantissa bit set on their NaN outputs.
    fn quieten(bits: u32) -> u32 {
        if f32::from_bits(bits).is_nan() { bits | 0x0040_0000 } else { bits }
    }

    /// Brief, invalid-operation rule: the exe's `0xFFC00000` (x86) and the port's `0x7FC00000` (arm64) for the same
    /// invalid operation compare equal; nothing else is loosened.
    fn same_f32(snan_row: bool, exe: u32, port: u32) -> bool {
        let (e, p) = if snan_row { (quieten(exe), quieten(port)) } else { (exe, port) };
        e == p || (e == 0xFFC0_0000 && p == 0x7FC0_0000)
    }

    #[test]
    fn fn_0061ee90_alpha_step() {
        let v = Vectors::parse(ALPHA_VECTORS).expect("vectors parse");
        assert_eq!(v.header("function"), Some("0x0061ee90"));
        let (mut compared, mut snan_rows) = (0usize, 0usize);
        let mut returned = 0usize;
        for case in &v.cases {
            assert_eq!(case.end, End::Returned, "case {}: the exe did not return", case.index);
            returned += 1;
            let this_in = &case.inputs[0];
            let colour_in = word(&case.inputs[1], 0);
            let dt_bits = word(&case.inputs[2], 0);
            let this_out = &case.outputs[0];
            let colour_out = word(&case.outputs[1], 0);
            // The exe writes +0x1C (speed), +0x34 (alpha) and the colour dword; every other byte of the node is unchanged.
            for (i, (a, b)) in this_in.iter().zip(this_out).enumerate() {
                if !(0x1C..0x20).contains(&i) && !(0x34..0x38).contains(&i) {
                    assert_eq!(a, b, "case {}: byte {i:#x} outside the written range", case.index);
                }
            }
            let snan_row = [0x14, 0x18, 0x1C, 0x34].iter().any(|&o| is_signalling(word(this_in, o)))
                || is_signalling(dt_bits);
            snan_rows += usize::from(snan_row);

            let mut a = AlphaAnim {
                min: f32::from_bits(word(this_in, 0x14)),
                max: f32::from_bits(word(this_in, 0x18)),
                speed: f32::from_bits(word(this_in, 0x1C)),
                one_way: this_in[0x20] != 0,
                saved: [word(this_in, 0x24), word(this_in, 0x28), word(this_in, 0x2C), word(this_in, 0x30)],
                alpha: f32::from_bits(word(this_in, 0x34)),
            };
            let mut colour = colour_in;
            alpha_step(&mut a, &mut colour, f32::from_bits(dt_bits));

            assert!(
                same_f32(snan_row, word(this_out, 0x1C), a.speed.to_bits()),
                "case {}: speed exe {:#010x} port {:#010x}",
                case.index,
                word(this_out, 0x1C),
                a.speed.to_bits()
            );
            assert!(
                same_f32(snan_row, word(this_out, 0x34), a.alpha.to_bits()),
                "case {}: alpha exe {:#010x} port {:#010x}",
                case.index,
                word(this_out, 0x34),
                a.alpha.to_bits()
            );
            assert_eq!(colour_out, colour, "case {}: colour exe {colour_out:#010x} port {colour:#010x}", case.index);
            compared += 1;
        }
        // 6 rows carry a signalling-NaN input (the generator's edge values); they compare under the quieting rule.
        assert_eq!((returned, compared, snan_rows), (303, 303, 6), "rows");
    }

    /// `0x0061ED20`: the size's two axes under the same rule as the alpha, on the owner's `+0x10` and `+0x14`.
    #[test]
    fn fn_0061ed20_size_step() {
        let v = Vectors::parse(SIZE_VECTORS).expect("vectors parse");
        assert_eq!(v.header("function"), Some("0x0061ed20"));
        let (mut compared, mut snan_rows) = (0usize, 0usize);
        for case in &v.cases {
            assert_eq!(case.end, End::Returned, "case {}: the exe did not return", case.index);
            let this_in = &case.inputs[0];
            let owner_in = &case.inputs[1];
            let dt_bits = word(&case.inputs[2], 0);
            let this_out = &case.outputs[0];
            let owner_out = &case.outputs[1];
            // The exe writes the owner's +0x10, +0x14 and the node's speed words +0x24, +0x28; nothing else.
            for (i, (a, b)) in owner_in.iter().zip(owner_out).enumerate() {
                if !(0x10..0x18).contains(&i) {
                    assert_eq!(a, b, "case {}: owner byte {i:#x} outside the size", case.index);
                }
            }
            for (i, (a, b)) in this_in.iter().zip(this_out).enumerate() {
                if !(0x24..0x2C).contains(&i) {
                    assert_eq!(a, b, "case {}: node byte {i:#x} outside the speeds", case.index);
                }
            }
            let snan_row = [0x14, 0x18, 0x1C, 0x20, 0x24, 0x28].iter().any(|&o| is_signalling(word(this_in, o)))
                || [0x10, 0x14].iter().any(|&o| is_signalling(word(owner_in, o)))
                || is_signalling(dt_bits);
            snan_rows += usize::from(snan_row);

            let mut s = SizeAnim {
                min: [f32::from_bits(word(this_in, 0x14)), f32::from_bits(word(this_in, 0x18))],
                max: [f32::from_bits(word(this_in, 0x1C)), f32::from_bits(word(this_in, 0x20))],
                speed: [f32::from_bits(word(this_in, 0x24)), f32::from_bits(word(this_in, 0x28))],
                one_way: this_in[0x2C] != 0,
                saved: [f32::from_bits(word(this_in, 0x30)), f32::from_bits(word(this_in, 0x34))],
            };
            let mut size = [f32::from_bits(word(owner_in, 0x10)), f32::from_bits(word(owner_in, 0x14))];
            size_step(&mut s, &mut size, f32::from_bits(dt_bits));

            let exe_size = [word(owner_out, 0x10), word(owner_out, 0x14)];
            let exe_speed = [word(this_out, 0x24), word(this_out, 0x28)];
            for k in 0..2 {
                assert!(
                    same_f32(snan_row, exe_size[k], size[k].to_bits()),
                    "case {}: size[{k}] exe {:#010x} port {:#010x}",
                    case.index,
                    exe_size[k],
                    size[k].to_bits()
                );
                assert!(
                    same_f32(snan_row, exe_speed[k], s.speed[k].to_bits()),
                    "case {}: speed[{k}] exe {:#010x} port {:#010x}",
                    case.index,
                    exe_speed[k],
                    s.speed[k].to_bits()
                );
            }
            compared += 1;
        }
        // 10 rows carry a signalling-NaN input; they compare under the quieting rule.
        assert_eq!((v.cases.len(), compared, snan_rows), (340, 340, 10), "rows");
    }

    /// `0x0061F490`: the list walk over an alpha node and a size node, both stepping (no node ends in these rows).
    #[test]
    fn fn_0061f490_step_anims() {
        let v = Vectors::parse(STEP_ANIMS_VECTORS).expect("vectors parse");
        assert_eq!(v.header("function"), Some("0x0061f490"));
        let mut compared = 0usize;
        for case in &v.cases {
            assert_eq!(case.end, End::Returned, "case {}: the exe did not return", case.index);
            let obj_in = &case.inputs[0];
            let dt_bits = word(&case.inputs[1], 0);
            let (a_in, b_in) = (&case.inputs[2], &case.inputs[3]);
            let (obj_out, a_out, b_out) = (&case.outputs[0], &case.outputs[1], &case.outputs[2]);
            // Written by the exe: the objective's colour and size, each node's duration, the alpha's speed and alpha,
            // the size's speeds. Every other byte of the three blocks is unchanged.
            let untouched = |input: &[u8], output: &[u8], written: &[std::ops::Range<usize>], what: &str| {
                for (i, (a, b)) in input.iter().zip(output).enumerate() {
                    if !written.iter().any(|r| r.contains(&i)) {
                        assert_eq!(a, b, "case {}: {what} byte {i:#x} outside the written range", case.index);
                    }
                }
            };
            untouched(obj_in, obj_out, &[0..4, 0x10..0x18], "objective");
            untouched(a_in, a_out, &[0xC..0x10, 0x1C..0x20, 0x34..0x38], "alpha node");
            untouched(b_in, b_out, &[0xC..0x10, 0x24..0x2C], "size node");

            let fl = |b: &[u8], o: usize| f32::from_bits(word(b, o));
            let snan_row = [0x10, 0x14].iter().any(|&o| is_signalling(word(obj_in, o)))
                || [0xC, 0x14, 0x18, 0x1C, 0x34].iter().any(|&o| is_signalling(word(a_in, o)))
                || [0xC, 0x14, 0x18, 0x1C, 0x20, 0x24, 0x28].iter().any(|&o| is_signalling(word(b_in, o)))
                || is_signalling(dt_bits);

            let alpha = AlphaAnim {
                min: fl(a_in, 0x14),
                max: fl(a_in, 0x18),
                speed: fl(a_in, 0x1C),
                one_way: a_in[0x20] != 0,
                saved: [word(a_in, 0x24), word(a_in, 0x28), word(a_in, 0x2C), word(a_in, 0x30)],
                alpha: fl(a_in, 0x34),
            };
            let size = SizeAnim {
                min: [fl(b_in, 0x14), fl(b_in, 0x18)],
                max: [fl(b_in, 0x1C), fl(b_in, 0x20)],
                speed: [fl(b_in, 0x24), fl(b_in, 0x28)],
                one_way: b_in[0x2C] != 0,
                saved: [fl(b_in, 0x30), fl(b_in, 0x34)],
            };
            let mut o = Objective {
                colour: word(obj_in, 0),
                pos: [0.0; 3],
                size: [fl(obj_in, 0x10), fl(obj_in, 0x14)],
                angle: 0.0,
                screen: [0.0; 2],
                name: 0,
                texture: 0,
                guid: 0,
                layer: 7,
                anims: vec![
                    Anim { duration: fl(a_in, 0xC), kind: AnimKind::Alpha(alpha) },
                    Anim { duration: fl(b_in, 0xC), kind: AnimKind::Size(size) },
                ],
                flags: 0,
            };
            o.step_anims(f32::from_bits(dt_bits));

            // The exe's node pointer at +0x3C is unchanged (no node ends), so the list still holds both nodes.
            assert_eq!(o.anims.len(), 2, "case {}: the list", case.index);
            assert_eq!(word(obj_out, 0), o.colour, "case {}: colour", case.index);
            let exe_size = [word(obj_out, 0x10), word(obj_out, 0x14)];
            let exe_alpha_speed = word(a_out, 0x1C);
            let exe_alpha = word(a_out, 0x34);
            let exe_dur_a = word(a_out, 0xC);
            let exe_dur_b = word(b_out, 0xC);
            let exe_speed_b = [word(b_out, 0x24), word(b_out, 0x28)];
            let Anim { duration: pa, kind: AnimKind::Alpha(pal) } = &o.anims[0] else { panic!("case {}: node A kind", case.index) };
            let Anim { duration: pb, kind: AnimKind::Size(psz) } = &o.anims[1] else { panic!("case {}: node B kind", case.index) };
            let checks = [
                ("size.x", same_f32(snan_row, exe_size[0], o.size[0].to_bits())),
                ("size.y", same_f32(snan_row, exe_size[1], o.size[1].to_bits())),
                ("duration A", same_f32(snan_row, exe_dur_a, pa.to_bits())),
                ("duration B", same_f32(snan_row, exe_dur_b, pb.to_bits())),
                ("alpha speed", same_f32(snan_row, exe_alpha_speed, pal.speed.to_bits())),
                ("alpha", same_f32(snan_row, exe_alpha, pal.alpha.to_bits())),
                ("size speed x", same_f32(snan_row, exe_speed_b[0], psz.speed[0].to_bits())),
                ("size speed y", same_f32(snan_row, exe_speed_b[1], psz.speed[1].to_bits())),
            ];
            for (what, ok) in checks {
                assert!(ok, "case {}: {what} differs from the exe", case.index);
            }
            compared += 1;
        }
        assert_eq!((v.cases.len(), compared), (3, 3), "rows");
    }

    /// `0x0061F0C0`, `SonarAnim::step`: the exe run with the dump's own `msvcr80` `qsort` (the spec's `libraries`), which calls
    /// back into the comparator `0x0061F3F0`. Every row is compared: the timer, spawned, count and all eight blips; every
    /// other byte of the node is unchanged. The rows keep `visible` in 1..8 and `count` in 0..8, as the constructor does.
    #[test]
    fn fn_0061f0c0_sonar_step() {
        let v = Vectors::parse(SONAR_VECTORS).expect("vectors parse");
        assert_eq!(v.header("function"), Some("0x0061f0c0"));
        let (mut compared, mut snan_rows) = (0usize, 0usize);
        for case in &v.cases {
            assert_eq!(case.end, End::Returned, "case {}: the exe did not return", case.index);
            let (a_in, a_out) = (&case.inputs[0], &case.outputs[0]);
            let dt_bits = word(&case.inputs[1], 0);
            for (i, (x, y)) in a_in.iter().zip(a_out).enumerate() {
                if !(0x50..0x7C).contains(&i) {
                    assert_eq!(x, y, "case {}: byte {i:#x} outside the written range", case.index);
                }
            }
            let fl = |o: usize| f32::from_bits(word(a_in, o));
            let snan_row = [0x20, 0x24, 0x28, 0x34, 0x50, 0x5C, 0x60, 0x64, 0x68, 0x6C, 0x70, 0x74, 0x78]
                .iter()
                .any(|&o| is_signalling(word(a_in, o)))
                || is_signalling(dt_bits);
            snan_rows += usize::from(snan_row);

            let mut s = SonarAnim {
                texture: 0,
                total: word(a_in, 0x18) as i32,
                visible: word(a_in, 0x1C) as i32,
                min: fl(0x20),
                max: fl(0x24),
                delay: fl(0x28),
                alpha_at_min: 0.0,
                alpha_at_max: 0.0,
                grow: fl(0x34),
                rgba: [0.0; 4],
                timer: fl(0x50),
                spawned: word(a_in, 0x54) as i32,
                count: word(a_in, 0x58) as i32,
                blips: std::array::from_fn(|k| fl(0x5C + 4 * k)),
            };
            s.step(f32::from_bits(dt_bits));

            assert_eq!(s.spawned, word(a_out, 0x54) as i32, "case {}: spawned", case.index);
            assert_eq!(s.count, word(a_out, 0x58) as i32, "case {}: count", case.index);
            assert!(same_f32(snan_row, word(a_out, 0x50), s.timer.to_bits()), "case {}: timer exe {:#010x} port {:#010x}", case.index, word(a_out, 0x50), s.timer.to_bits());
            for k in 0..8 {
                let exe = word(a_out, 0x5C + 4 * k);
                assert!(same_f32(snan_row, exe, s.blips[k].to_bits()), "case {}: blip {k} exe {exe:#010x} port {:#010x}", case.index, s.blips[k].to_bits());
            }
            compared += 1;
        }
        assert_eq!((v.cases.len(), compared), (600, 600), "rows");
        assert!(snan_rows > 0, "the rows reach a signalling-NaN input");
    }
}

/// The exe's own machine code (`mercs2_probe fn-vectors` on `tests/fn_vectors/*.yaml`) for the lane `i2_ui_01`'s items of
/// this file, row by row: the exe's captured bytes against the port's values, bit for bit.
#[cfg(test)]
mod fn_vectors_i2_ui_01 {
    use super::{Anim, AnimKind, AlphaAnim, NodeFields, SizeAnim, SonarAnim, SonarArgs};
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors parse");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        for case in &v.cases {
            assert_eq!(case.end, End::Returned, "case {}: the exe did not return", case.index);
        }
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_signalling(bits: u32) -> bool {
        (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0 && (bits & 0x0040_0000) == 0
    }

    /// One float word against the port's, bit for bit, under the two NaN allowances main set: on a row with a
    /// signalling-NaN input the NaN outputs of both sides get the top mantissa bit set first (the harness keeps a
    /// signalling NaN through an x87 load, a processor quiets it), and an invalid operation gives `0xFFC00000` on an
    /// x86 processor but `0x7FC00000` on the arm64 machine the tests run on, so that pair compares equal.
    fn same_f32(snan_row: bool, exe: u32, port: u32) -> bool {
        let q = |b: u32| if snan_row && f32::from_bits(b).is_nan() { b | 0x0040_0000 } else { b };
        let (e, p) = (q(exe), q(port));
        e == p || (e == 0xFFC0_0000 && p == 0x7FC0_0000)
    }

    /// The recording stub's calls: `u32 count`, then per call `u32 stub index, u32 return address` and one word per
    /// argument (`argc` words here).
    fn calls(blob: &[u8], argc: usize) -> Vec<Vec<u32>> {
        let n = word(blob, 0) as usize;
        (0..n).map(|i| (0..argc).map(|k| word(blob, 4 + i * (8 + 4 * argc) + 8 + 4 * k)).collect()).collect()
    }

    /// `0x0061ECF0`: the size animation's destructor puts the node's size back from `+0x30` / `+0x34` (the port's
    /// `Anim::finish`); the exe's own writes to the vtable word and its free (a stub here, called exactly when bit 0
    /// of the flags is set) are the Rust drop's.
    #[test]
    fn fn_0061ecf0_size_anim_destroy() {
        let v = load(include_str!("../tests/fn_vectors/0061ecf0.vec"), "0x0061ecf0");
        for case in &v.cases {
            let (a, owner, flags) = (&case.inputs[0], &case.inputs[1], word(&case.inputs[2], 0));
            let (a_out, owner_out) = (&case.outputs[0], &case.outputs[1]);
            let saved = [word(a, 0x30), word(a, 0x34)];
            let snan_row = saved.iter().chain(&[word(owner, 0x10), word(owner, 0x14)]).any(|&w| is_signalling(w));
            for (i, (x, y)) in owner.iter().zip(owner_out).enumerate() {
                if !(0x10..0x18).contains(&i) {
                    assert_eq!(x, y, "case {}: owner byte {i:#x} outside the size", case.index);
                }
            }
            for (i, (x, y)) in a.iter().zip(a_out).enumerate() {
                if !(0..4).contains(&i) {
                    assert_eq!(x, y, "case {}: animation byte {i:#x} outside the vtable word", case.index);
                }
            }
            assert_eq!(word(a_out, 0), 0x00BB_C8F4, "case {}: the vtable word the exe leaves", case.index);
            let made = calls(&case.outputs[2], 0);
            assert_eq!(made.len() as u32, flags & 1, "case {}: the free is called when flags bit 0 is set", case.index);
            let anim = Anim {
                duration: 0.0,
                kind: AnimKind::Size(SizeAnim { min: [0.0; 2], max: [0.0; 2], speed: [0.0; 2], one_way: false, saved: saved.map(f32::from_bits) }),
            };
            let mut size = [f32::from_bits(word(owner, 0x10)), f32::from_bits(word(owner, 0x14))];
            let mut colour = 0u32;
            anim.finish(&mut NodeFields { size: &mut size, colour: &mut colour });
            for (k, port) in size.iter().enumerate() {
                let exe = word(owner_out, 0x10 + 4 * k);
                assert!(same_f32(snan_row, exe, port.to_bits()), "case {}: size[{k}] exe {exe:#010x} port {:#010x}", case.index, port.to_bits());
            }
            assert_eq!(colour, 0, "case {}: the size animation leaves the colour", case.index);
        }
        assert!(v.cases.len() >= 60, "rows: {}", v.cases.len());
    }

    /// `0x0061EE50`: the alpha animation's destructor puts the node's colour back from the four saved bytes
    /// `+0x24..+0x30` (`Anim::finish`); the exe ORs the dwords unmasked, which the port's shifts do the same.
    #[test]
    fn fn_0061ee50_alpha_anim_destroy() {
        let v = load(include_str!("../tests/fn_vectors/0061ee50.vec"), "0x0061ee50");
        for case in &v.cases {
            let (a, owner, flags) = (&case.inputs[0], &case.inputs[1], word(&case.inputs[2], 0));
            let (a_out, owner_out) = (&case.outputs[0], &case.outputs[1]);
            for (i, (x, y)) in owner.iter().zip(owner_out).enumerate() {
                if !(0..4).contains(&i) {
                    assert_eq!(x, y, "case {}: owner byte {i:#x} outside the colour", case.index);
                }
            }
            for (i, (x, y)) in a.iter().zip(a_out).enumerate() {
                if !(0..4).contains(&i) {
                    assert_eq!(x, y, "case {}: animation byte {i:#x} outside the vtable word", case.index);
                }
            }
            assert_eq!(word(a_out, 0), 0x00BB_C8F4, "case {}: the vtable word the exe leaves", case.index);
            assert_eq!(calls(&case.outputs[2], 0).len() as u32, flags & 1, "case {}: the free is called when flags bit 0 is set", case.index);
            let anim = Anim {
                duration: 0.0,
                kind: AnimKind::Alpha(AlphaAnim {
                    min: 0.0,
                    max: 0.0,
                    speed: 0.0,
                    one_way: false,
                    saved: [word(a, 0x24), word(a, 0x28), word(a, 0x2C), word(a, 0x30)],
                    alpha: 0.0,
                }),
            };
            let mut size = [0.0f32; 2];
            let mut colour = word(owner, 0);
            anim.finish(&mut NodeFields { size: &mut size, colour: &mut colour });
            assert_eq!(word(owner_out, 0), colour, "case {}: colour exe {:#010x} port {colour:#010x}", case.index, word(owner_out, 0));
            assert_eq!(size, [0.0; 2], "case {}: the alpha animation leaves the size", case.index);
        }
        assert!(v.cases.len() >= 60, "rows: {}", v.cases.len());
    }

    /// `0x0061EF70`: the sonar animation's constructor body (`SonarAnim::new`), every word it writes. The exe's
    /// request of the texture from the GUI's texture manager (`0x00618760`, a stub here) is not the port's: the exe
    /// makes it exactly when `[[0x01175FB0]+0x60]` is nonzero, with the texture hash as the second argument.
    #[test]
    fn fn_0061ef70_sonar_new() {
        let v = load(include_str!("../tests/fn_vectors/0061ef70.vec"), "0x0061ef70");
        let (mut laid_out, mut asked) = (0, 0);
        for case in &v.cases {
            let (a, tex, visible) = (&case.inputs[0], case.input_u32(1), case.input_u32(2) as i32);
            let args = SonarArgs {
                texture: tex,
                total: word(&case.inputs[4], 0) as i32,
                visible,
                min: f32::from_bits(word(&case.inputs[3], 0)),
                max: f32::from_bits(word(&case.inputs[5], 0)),
                delay: f32::from_bits(word(&case.inputs[6], 0)),
                alpha_at_min: f32::from_bits(word(&case.inputs[7], 0)),
                alpha_at_max: f32::from_bits(word(&case.inputs[8], 0)),
                grow: f32::from_bits(word(&case.inputs[9], 0)),
                colour: word(&case.inputs[10], 0),
            };
            assert!(a.iter().all(|&b| b == 0), "case {}: the binding hands the constructor a zeroed object", case.index);
            let out = &case.outputs[0];
            let s = SonarAnim::new(args);
            let written = |i: usize| (0x14..0x38).contains(&i) || (0x40..0x50).contains(&i) || (0x54..0x58).contains(&i) || (0x5C..0x7C).contains(&i);
            for (i, b) in out.iter().enumerate() {
                if !written(i) {
                    assert_eq!(*b, 0, "case {}: byte {i:#x} outside the written ranges", case.index);
                }
            }
            let mut want: Vec<(usize, u32, bool)> = vec![
                (0x14, s.texture, false),
                (0x18, s.total as u32, false),
                (0x1C, s.visible as u32, false),
                (0x20, s.min.to_bits(), true),
                (0x24, s.max.to_bits(), true),
                (0x28, s.delay.to_bits(), true),
                (0x2C, s.alpha_at_min.to_bits(), true),
                (0x30, s.alpha_at_max.to_bits(), true),
                (0x34, s.grow.to_bits(), true),
                (0x54, s.spawned as u32, false),
                (0x50, s.timer.to_bits(), true),
                (0x58, s.count as u32, false),
            ];
            want.extend(s.rgba.iter().enumerate().map(|(k, f)| (0x40 + 4 * k, f.to_bits(), true)));
            want.extend(s.blips.iter().enumerate().map(|(k, f)| (0x5C + 4 * k, f.to_bits(), true)));
            for (off, port, float) in want {
                let exe = word(out, off);
                let ok = if float { same_f32(false, exe, port) } else { exe == port };
                assert!(ok, "case {} word {off:#x}: exe {exe:#010x} port {port:#010x} (visible {visible}, grow {:#010x})", case.index, word(&case.inputs[9], 0));
            }
            let made = calls(&case.outputs[1], 2);
            // The dump argument's input is its one overridden field, `[[0x01175FB0]+0x60]`.
            let manager_has_textures = word(&case.inputs[11], 0) != 0;
            assert_eq!(made.len(), usize::from(manager_has_textures), "case {}: the texture request", case.index);
            asked += made.len();
            if let Some(call) = made.first() {
                assert_eq!(call[1], tex, "case {}: the request names the texture", case.index);
            }
            laid_out += usize::from(s.spawned > 0);
        }
        assert!(laid_out > 0 && asked > 0, "the rows reach the blip layout ({laid_out}) and the texture request ({asked})");
    }
}
