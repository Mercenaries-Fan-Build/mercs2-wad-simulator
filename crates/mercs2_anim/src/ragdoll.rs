//! The map between a person's skeleton and the twelve bodies of his ragdoll: `hkaSkeletonMapper`, made by
//! `FUN_0087DDA0` (createMapping, once a model, from `0x46FCF0`) and run by `FUN_0087C560` (mapPose).
//!
//! Two of them exist a person (owner `+0x2D8`, `+0x2D4`): from the animated pose to the bodies, which places the bodies
//! when the ragdoll starts (`0x43E4F0`), and from the bodies to the skeleton, which poses him from then on (`0x43F6D0`).
//!
//! The arithmetic is glam's, not the exe's x87 order. The bodies and bones are the pairs of one name hash; what a chain is
//! ([`SkeletonMap::between`]) is INFERRED from the capture, whose two mappers it reproduces entry for entry (the test
//! below); `FUN_0087DDA0` itself is not read to the end.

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
        let of_person = |body: usize| person.names.iter().position(|n| *n == bodies.names[body]).ok_or_else(|| format!("0x87DDA0: the skeleton has no bone 0x{:08X}, which the ragdoll needs", bodies.names[body]));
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
