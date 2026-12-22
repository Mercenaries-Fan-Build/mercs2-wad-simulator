//! The map between a person's skeleton and the twelve bodies of his ragdoll: `hkaSkeletonMapper`, made by
//! `FUN_0087DDA0` (createMapping, once a model, from `0x46FCF0`) and run by `FUN_0087C560` (mapPose).
//!
//! Two of them exist a person (owner `+0x2D8`, `+0x2D4`): from the animated pose to the bodies, which places the bodies
//! when the ragdoll starts (`0x43E4F0`), and from the bodies to the skeleton, which poses him from then on (`0x43F6D0`).
//!
//! The arithmetic is glam's, not the exe's x87 order. The bodies and bones are the pairs of one name hash; what a chain is
//! ([`SkeletonMap::between`]) is INFERRED from the capture, whose two mappers it reproduces entry for entry (the test
//! below); `FUN_0087DDA0` itself is not read to the end.

use crate::graph::BonePose;
use crate::pose::{inv_length, ld, qs_set_mul, HkaPose, qs_transform_position, quat_set_mul, quat_shortest_rotation, st};
use mercs2_core::glam::{Quat, Vec3};

/// `pandemic_hash_m2("Bone_Root")`'s place in every lookup of `0x43E4F0` and `0x43F6D0`: the bone whose local transform is the
/// identity while the ragdoll runs (`0x43E50B`, `0x43F7F7`), the hips' body being the entity's own transform.
pub const BONE_ROOT: u32 = 0xFAEF_B386;

/// A rotation and a translation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub rotation: Quat,
    pub translation: Vec3,
}

impl Place {
    pub const IDENTITY: Place = Place { rotation: Quat::IDENTITY, translation: Vec3::ZERO };

    pub fn new(rotation: Quat, translation: Vec3) -> Place {
        Place { rotation, translation }
    }

    /// `self` ∘ `local`.
    pub fn then(&self, local: &Place) -> Place {
        Place { rotation: (self.rotation * local.rotation).normalize(), translation: self.translation + self.rotation * local.translation }
    }

    pub fn inverse(&self) -> Place {
        let r = self.rotation.inverse();
        Place { rotation: r, translation: r * -self.translation }
    }

    pub fn point(&self, p: Vec3) -> Vec3 {
        self.translation + self.rotation * p
    }
}

/// A skeleton as the map reads it (`hkaSkeleton`): the bones' name hashes, parents (−1 none), reference locals, and the
/// bones whose translation is their reference's (`lockTranslation`, the bone record's `+0x04`).
#[derive(Clone, Debug)]
pub struct MapSkeleton {
    pub names: Vec<u32>,
    pub parents: Vec<i16>,
    pub reference: Vec<Place>,
    pub locked: Vec<bool>,
}

/// The model-space pose of `locals`.
pub fn model_pose(parents: &[i16], locals: &[Place]) -> Vec<Place> {
    let mut out: Vec<Place> = Vec::with_capacity(locals.len());
    for (l, &p) in locals.iter().zip(parents) {
        out.push(match usize::try_from(p).ok().and_then(|p| out.get(p)) {
            Some(p) => p.then(l),
            None => *l,
        });
    }
    out
}

/// The locals of the model-space pose `model`.
pub fn local_pose(parents: &[i16], model: &[Place]) -> Vec<Place> {
    model
        .iter()
        .zip(parents)
        .map(|(m, &p)| match usize::try_from(p).ok().and_then(|p| model.get(p)) {
            Some(p) => p.inverse().then(m),
            None => *m,
        })
        .collect()
}

/// One bone driven by one source bone: `D[to] = S[from] ∘ offset` (`0x40` bytes).
#[derive(Clone, Copy, Debug)]
pub struct Simple {
    pub from: usize,
    pub to: usize,
    pub offset: Place,
}

/// A run of bones between two driven ones, whose first is turned so that the run ends in the last one's direction
/// (`0x70` bytes).
#[derive(Clone, Copy, Debug)]
pub struct Chain {
    pub start: Simple,
    pub end: Simple,
}

/// One `hkaSkeletonMapper`, from the skeleton it was made for to [`Self::target`].
#[derive(Clone, Debug)]
pub struct SkeletonMap {
    pub target: MapSkeleton,
    pub simple: Vec<Simple>,
    pub chains: Vec<Chain>,
    /// The target's bones no entry drives and no chain passes.
    pub unmapped: Vec<usize>,
}

/// `0x87BBA5` (getBoneChain): from `end` up to `start`, or to the first bone at index 0 or under when it does not meet it.
fn bone_chain(parents: &[i16], start: usize, end: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut b = end;
    while b > 0 && b != start {
        out.insert(0, b);
        b = usize::try_from(parents[b]).unwrap_or(0);
    }
    out.insert(0, b);
    out
}

/// `0x87A430(skeleton, name, compare)` as `0x87DDA0` calls it: the index of the first bone with that name, `None`
/// where the exe answers -1. The exe compares the bones' name strings (`[skeleton+0xC][i]+0`, `+0x10` of them) through
/// `compare` (0: equal; a null `compare` takes the function in slot `[0x245D698]`); the port's skeletons name their
/// bones by hash.
pub fn find_bone(names: &[u32], name: u32) -> Option<usize> {
    names.iter().position(|n| *n == name)
}

/// `0x87C1C0`: the shortest turn from one direction to another.
fn turn(from: Vec3, to: Vec3) -> Quat {
    match (from.try_normalize(), to.try_normalize()) {
        (Some(a), Some(b)) => Quat::from_rotation_arc(a, b),
        _ => Quat::IDENTITY,
    }
}

impl SkeletonMap {
    /// The map from `source` to `target`: an entry for each name both carry, in the order of `order` (the ragdoll's
    /// bones), its offset the reference poses' difference; a chain from a ragdoll bone's parent to the bone wherever the
    /// person's own bone is not the direct child of the parent's.
    pub fn between(source: &MapSkeleton, target: &MapSkeleton, ragdoll_is_source: bool) -> Result<SkeletonMap, String> {
        let (s, t) = (model_pose(&source.parents, &source.reference), model_pose(&target.parents, &target.reference));
        let (bodies, person) = if ragdoll_is_source { (source, target) } else { (target, source) };
        let of_person = |body: usize| find_bone(&person.names, bodies.names[body]).ok_or_else(|| format!("0x87DDA0: the skeleton has no bone 0x{:08X}, which the ragdoll needs", bodies.names[body]));
        let entry = |body: usize| -> Result<Simple, String> {
            let bone = of_person(body)?;
            let (from, to) = if ragdoll_is_source { (body, bone) } else { (bone, body) };
            Ok(Simple { from, to, offset: s[from].inverse().then(&t[to]) })
        };
        let simple = (0..bodies.names.len()).map(entry).collect::<Result<Vec<_>, _>>()?;
        let mut chains = Vec::new();
        for body in 0..bodies.names.len() {
            let Ok(parent) = usize::try_from(bodies.parents[body]) else { continue };
            if usize::try_from(person.parents[of_person(body)?]).ok() != Some(of_person(parent)?) {
                chains.push(Chain { start: entry(parent)?, end: entry(body)? });
            }
        }
        let mut free = vec![true; target.names.len()];
        for e in &simple {
            free[e.to] = false;
        }
        for c in &chains {
            for &b in bone_chain(&target.parents, c.start.to, c.end.to).iter().skip(1) {
                free[b] = false;
            }
        }
        let unmapped = (0..free.len()).filter(|&b| free[b]).collect();
        Ok(SkeletonMap { target: target.clone(), simple, chains, unmapped })
    }

    /// mapPose `0x87C560` in its mode 2: the target's model pose from the source's model pose, with the target's own
    /// `locals` for what no source bone drives: the entries, the chains (the first bone's turn, the bones between), the
    /// unmapped bones under their parents, and the locked translations (`0x87B9B0`).
    pub fn map(&self, source: &[Place], locals: &[Place]) -> Vec<Place> {
        let parents = &self.target.parents;
        let mut out = model_pose(parents, locals);
        for e in &self.simple {
            out[e.to] = source[e.from].then(&e.offset);
        }
        for c in &self.chains {
            let (start, end) = (c.start.to, c.end.to);
            out[start] = source[c.start.from].then(&c.start.offset);
            let run = bone_chain(parents, start, end);
            let mut tip = locals[end].translation;
            for &b in run[1..run.len() - 1].iter().rev() {
                tip = locals[b].point(tip);
            }
            let tip = out[start].point(tip);
            let goal = source[c.end.from].point(c.end.offset.translation);
            let origin = out[start].translation;
            out[start].rotation = (turn(tip - origin, goal - origin) * out[start].rotation).normalize();
            for k in 1..run.len() - 1 {
                out[run[k]] = out[run[k - 1]].then(&locals[run[k]]);
            }
        }
        let parent = |b: usize| usize::try_from(parents[b]).ok();
        for &b in &self.unmapped {
            out[b] = match parent(b) {
                Some(p) => out[p].then(&locals[b]),
                None => locals[b],
            };
        }
        for b in (0..out.len()).filter(|&b| self.target.locked[b]) {
            out[b].translation = match parent(b) {
                Some(p) => out[p].point(locals[b].translation),
                None => locals[b].translation,
            };
        }
        out
    }
}

/// The skeleton `hkaSkeletonMapper +0xC` points at, as `0x87C560`, `0x87B7D0` and `0x87B9B0` read it: the parent indices
/// (skeleton `+4`), the bones' lock bytes (the record each `+0xC` pointer reaches, `+4`) and the reference poses (`+0x14`,
/// `0x30` bytes a bone). The bone count is the length of the three.
#[derive(Clone, Debug, PartialEq)]
pub struct MapperSkeleton {
    pub parents: Vec<i16>,
    pub locked: Vec<bool>,
    pub reference: Vec<BonePose>,
}

/// One `hkaSkeletonMapper::SimpleMapping` (`0x40` bytes): `+0` the source bone, `+2` the target bone, `+0x10` the offset
/// transform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SimpleMapping {
    pub from: u16,
    pub to: u16,
    pub offset: BonePose,
}

/// One `hkaSkeletonMapper::ChainMapping` (`0x70` bytes): `+0` / `+2` the chain's first and last source bones, `+4` / `+6` its
/// first and last target bones, `+0x10` the offset of the first and `+0x40` the offset of the last.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChainMapping {
    pub start_from: u16,
    pub end_from: u16,
    pub start_to: u16,
    pub end_to: u16,
    pub start_offset: BonePose,
    pub end_offset: BonePose,
}

/// The mapper `0x87C560` reads (`hkaSkeletonMapper`): `+0xC` the target skeleton, `+0x10` / `+0x14` the simple mappings,
/// `+0x1C` / `+0x20` the chain mappings, `+0x28` / `+0x2C` the unmapped bones and `+0x34` the byte that lets the unmapped
/// bones run.
#[derive(Clone, Debug, PartialEq)]
pub struct SkeletonMapper {
    pub target: MapperSkeleton,
    pub simple: Vec<SimpleMapping>,
    pub chains: Vec<ChainMapping>,
    pub unmapped: Vec<u16>,
    pub run_unmapped: bool,
}

fn bone<T: Copy>(of: &[T], index: usize, what: &str) -> Result<T, String> {
    of.get(index).copied().ok_or_else(|| format!("0x87C560: {what} {index} of {}", of.len()))
}

fn slot<'a>(of: &'a mut [BonePose], index: usize, what: &str) -> Result<&'a mut BonePose, String> {
    let len = of.len();
    of.get_mut(index).ok_or_else(|| format!("0x87C560: {what} {index} of {len}"))
}

/// `0x87BBA5` (through the thunk `0x52808D`): the bones from `start` to `end` along the parents, and whether the walk met
/// `start`. From `end` (when its index as a signed short is above 0) the walk takes each bone until it reaches `start` or
/// a bone whose index is not above 0, each put at the front of the array; `start` is put at the front last, whether or
/// not the walk met it; the flag is that the last bone reached is not negative.
pub fn bone_chain_87bba5(parents: &[i16], start: u16, end: u16) -> Result<(Vec<u16>, bool), String> {
    let mut reached = end;
    let mut walked = Vec::new();
    if (end as i16) > 0 {
        loop {
            if reached == start {
                break;
            }
            walked.push(reached);
            let parent = *parents.get((reached as i16) as usize).ok_or_else(|| format!("0x87BBA5: bone {reached} of {}", parents.len()))?;
            reached = parent as u16;
            if (reached as i16) <= 0 {
                break;
            }
        }
    }
    let mut run = vec![start];
    run.extend(walked.iter().rev());
    Ok((run, (reached as i16) >= 0))
}

/// `0x87BC10(skeleton, start, out)`: appends to `out` every bone below `start`, in index order, `start` itself left
/// out and what `out` holds kept. One flag byte per bone (the count is `parents`'), `start`'s set; each later bone whose
/// parent's flag is set takes a flag and is appended. A `start` of -1 (`0xFFFF`) sets the byte before the flags, which
/// is the one a root's parent index -1 reads, so every bone is appended. With any other `start` the exe reads that byte
/// unset by it, for a root after `start`: an error here, as is every other index the exe would use beside an array.
pub fn bone_descendants(parents: &[i16], start: u16, out: &mut Vec<u16>) -> Result<(), String> {
    let from_root = start == u16::MAX;
    let mut below = vec![false; parents.len()];
    if !from_root {
        let first = below.get_mut(usize::from(start)).ok_or_else(|| format!("0x87BC10: bone {} of {}", start as i16, parents.len()))?;
        *first = true;
    }
    let mut b = start.wrapping_add(1);
    while i32::from(b as i16) < parents.len() as i32 {
        let index = usize::try_from(b as i16).map_err(|_| format!("0x87BC10: bone {} of {}", b as i16, parents.len()))?;
        let parent = parents[index];
        let marked = match usize::try_from(parent) {
            Ok(p) => *below.get(p).ok_or_else(|| format!("0x87BC10: bone {index} has the parent {p}, of {}", parents.len()))?,
            Err(_) if parent == -1 && from_root => true,
            Err(_) => return Err(format!("0x87BC10: bone {index} has the parent {parent} below start {}", start as i16)),
        };
        if marked {
            below[index] = true;
            out.push(b);
        }
        b = b.wrapping_add(1);
    }
    Ok(())
}

/// The direction `0x87C560` takes between two points: each of the four lanes `a - b` stored as a float.
fn lane_differences(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [0, 1, 2, 3].map(|l| st(ld(a[l]) - ld(b[l])))
}

/// `0x87CCEF..0x87CD8E`, `0x87CDD1..0x87CE7F`: the direction scaled to unit length, every lane multiplied by
/// `1 / sqrt(x² + y² + z²)` (the sum `(x² + y²) + z²` stored as a float), 0 when the sum is 0.
fn unit_direction(d: [f32; 4]) -> [f32; 4] {
    let n = st((ld(d[0]) * ld(d[0]) + ld(d[1]) * ld(d[1])) + ld(d[2]) * ld(d[2]));
    let f = inv_length(n);
    d.map(|v| st(ld(f) * ld(v)))
}

impl SkeletonMapper {
    /// `0x87B7D0` (mapPose mode 1) and `0x87B9B0` (mode 2): for every locked bone of the target skeleton the model-space
    /// translation, four lanes: a root bone takes the translation `at` gives; any other bone takes `parent.t + rotate(parent.q, t)`
    /// of the parent's record in `out` (the compose of `0x8783B0`, translation lanes only). Mode 1 reads the
    /// translations from the skeleton's reference poses, mode 2 from `locals`.
    fn lock_translations(&self, from_locals: Option<&[BonePose]>, out: &mut [BonePose]) -> Result<(), String> {
        for b in 0..self.target.locked.len() {
            if !self.target.locked[b] {
                continue;
            }
            let t = match from_locals {
                Some(locals) => bone(locals, b, "local")?.translation,
                None => bone(&self.target.reference, b, "reference bone")?.translation,
            };
            let translation = match usize::try_from(bone(&self.target.parents, b, "parent")?) {
                Ok(p) => {
                    let parent = bone(out, p, "output bone")?;
                    qs_set_mul(&parent, &BonePose { translation: t, rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 4] }).translation
                }
                Err(_) => t,
            };
            slot(out, b, "output bone")?.translation = translation;
        }
        Ok(())
    }

    /// `0x87C560(mapper, source, locals, out, mode)` (mapPose): the target pose `out` from the source model pose and the
    /// target's local records. The simple mappings first (`out[to] = source[from] * offset`, [`qs_set_mul`]); then for each
    /// chain its first bone the same way; the end point `tip` (the end bone's local translation carried up the run's inner
    /// bones by their locals, last by the first bone's own transform, `0x88EC30`) and the goal point (the translation of
    /// `source[end_from]` times `end_offset`), each less the first bone's translation and scaled to unit length; the first
    /// bone's rotation turned by `0x87C1C0` between the two (`0x423F80(turn, rotation)`, not normalised); and every bone after
    /// the first down to the last composed on its parent's record with its local. Then, when `run_unmapped` is set, each unmapped bone: a root
    /// copies its local, any other is its parent's record times its local. Last, mode 1 runs `0x87B7D0`, mode 2
    /// `0x87B9B0`, any other mode nothing. The profiler markers (`0x87C560`'s TLS and RDTSC records) do not touch the
    /// result. Records the exe would read beside an array are errors here.
    pub fn map_pose(&self, source: &[BonePose], locals: &[BonePose], out: &mut [BonePose], mode: i32) -> Result<(), String> {
        for e in &self.simple {
            let placed = qs_set_mul(&bone(source, usize::from(e.from), "source bone")?, &e.offset);
            *slot(out, usize::from(e.to), "output bone")? = placed;
        }
        for c in &self.chains {
            let (start, end) = (usize::from(c.start_to), usize::from(c.end_to));
            let first = qs_set_mul(&bone(source, usize::from(c.start_from), "source bone")?, &c.start_offset);
            *slot(out, start, "output bone")? = first;
            let goal = qs_set_mul(&bone(source, usize::from(c.end_from), "source bone")?, &c.end_offset).translation;
            let (run, _) = bone_chain_87bba5(&self.target.parents, c.start_to, c.end_to)?;
            let mut tip = bone(locals, end, "local")?.translation;
            for i in (1..run.len().saturating_sub(1)).rev() {
                tip = qs_transform_position(&bone(locals, usize::from(run[i]), "local")?, tip);
            }
            tip = qs_transform_position(&first, tip);
            let from = unit_direction(lane_differences(tip, first.translation));
            let to = unit_direction(lane_differences(goal, first.translation));
            let turned = quat_set_mul(quat_shortest_rotation(from, to), first.rotation);
            slot(out, start, "output bone")?.rotation = turned;
            for k in 1..run.len().saturating_sub(1) {
                let (b, p) = (usize::from(run[k]), usize::from(run[k - 1]));
                let placed = qs_set_mul(&bone(out, p, "output bone")?, &bone(locals, b, "local")?);
                *slot(out, b, "output bone")? = placed;
            }
        }
        if self.run_unmapped {
            for &b in &self.unmapped {
                let b = usize::from(b);
                let local = bone(locals, b, "local")?;
                let placed = match usize::try_from(bone(&self.target.parents, b, "parent")?) {
                    Ok(p) => qs_set_mul(&bone(out, p, "output bone")?, &local),
                    Err(_) => local,
                };
                *slot(out, b, "output bone")? = placed;
            }
        }
        match mode {
            1 => self.lock_translations(None, out),
            2 => self.lock_translations(Some(locals), out),
            _ => Ok(()),
        }
    }

    /// `0x87D4C0(mapper, source, target, mode)`: mapPose over two `hkaPose`s. The source's model records are brought up to
    /// date (`0x879550`, `0x878AE0`), the target's local records are brought up to date from its model records (`0x879540`,
    /// `0x878640`), the target's model records are brought up to date and handed out for writing (`0x878D80`: `0x878AE0`
    /// then `0x878290`), and [`SkeletonMapper::map_pose`] maps the source's model records, with the target's local records,
    /// onto the target's model records.
    pub fn map_poses(&self, source: &mut HkaPose, target: &mut HkaPose, mode: i32) -> Result<(), String> {
        source.sync_model_space();
        target.bring_all_local_up_to_date()?;
        target.sync_model_space();
        target.access_all_model_space();
        self.map_pose(&source.model, &target.local, &mut target.model, mode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn floats(s: &str) -> Vec<f32> {
        s.split(',').map(|w| f32::from_bits(u32::from_str_radix(w, 16).unwrap())).collect()
    }

    fn place(f: &[f32]) -> Place {
        Place::new(Quat::from_xyzw(f[4], f[5], f[6], f[7]), Vec3::new(f[0], f[1], f[2]))
    }

    /// The capture's two skeletons, and the rows of its two mappers.
    fn captured() -> (MapSkeleton, MapSkeleton, Vec<Vec<&'static str>>) {
        let rows: Vec<Vec<&str>> = include_str!("gate_data/ragdoll_map.tsv").lines().skip(1).map(|l| l.split('\t').collect()).collect();
        let skeleton = |which: &str| {
            let mut s = MapSkeleton { names: Vec::new(), parents: Vec::new(), reference: Vec::new(), locked: Vec::new() };
            for r in rows.iter().filter(|r| r[0] == which) {
                s.names.push(u32::from_str_radix(r[1], 16).unwrap());
                s.parents.push(r[2].parse().unwrap());
                s.locked.push(r[3] == "1");
                s.reference.push(place(&floats(r[4])));
            }
            s
        };
        (skeleton("ragdoll"), skeleton("person"), rows.clone())
    }

    #[test]
    fn the_two_maps_are_the_captured_ones() {
        let (ragdoll, person, rows) = captured();
        assert_eq!((ragdoll.names.len(), person.names.len()), (12, 60));
        for (which, map) in [("to_person", SkeletonMap::between(&ragdoll, &person, true).unwrap()), ("to_ragdoll", SkeletonMap::between(&person, &ragdoll, false).unwrap())] {
            let of = |kind: &str| rows.iter().filter(|r| r[0] == which && r[1] == kind).cloned().collect::<Vec<_>>();
            let simple = of("simple");
            assert_eq!(map.simple.len(), simple.len());
            for (e, r) in map.simple.iter().zip(&simple) {
                assert_eq!(format!("{},{}", e.from, e.to), r[2], "{which}");
                let want = place(&floats(r[3]));
                assert!((e.offset.translation - want.translation).length() < 3.0e-6 && e.offset.rotation.dot(want.rotation).abs() > 1.0 - 1.0e-6, "{which} {}: {:?} for {want:?}", r[2], e.offset);
            }
            let chains: Vec<String> = of("chain").iter().map(|r| r[2].to_string()).collect();
            assert_eq!(map.chains.iter().map(|c| format!("{},{},{},{}", c.start.from, c.end.from, c.start.to, c.end.to)).collect::<Vec<_>>(), chains, "{which}");
            let unmapped = of("unmapped");
            let want: Vec<usize> = unmapped.iter().flat_map(|r| r[2].split(',').filter(|w| !w.is_empty()).map(|w| w.parse().unwrap())).collect();
            assert_eq!(map.unmapped, want, "{which}");
        }
    }

    /// The reference pose goes to the bodies and back unchanged.
    #[test]
    fn the_reference_pose_comes_back() {
        let (ragdoll, person, _) = captured();
        let (to_person, to_ragdoll) = (SkeletonMap::between(&ragdoll, &person, true).unwrap(), SkeletonMap::between(&person, &ragdoll, false).unwrap());
        let model = model_pose(&person.parents, &person.reference);
        let bodies = to_ragdoll.map(&model, &ragdoll.reference);
        let mut locals = person.reference.clone();
        let root = person.names.iter().position(|n| *n == BONE_ROOT).unwrap();
        locals[root] = Place::IDENTITY;
        let hips = bodies[0].inverse();
        let bodies: Vec<Place> = bodies.iter().map(|b| hips.then(b)).collect();
        let back = to_person.map(&bodies, &locals);
        for (b, (m, w)) in back.iter().zip(&model).enumerate().skip(2) {
            let w = hips.then(w);
            assert!((m.translation - w.translation).length() < 2.0e-3, "bone {b}: {m:?} for {w:?}");
        }
    }
}
