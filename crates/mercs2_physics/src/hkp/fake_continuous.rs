//! The game's fake-continuous action of kind 4 (pc-v10 vtable `0xBAA3B0`, 0x44 bytes): a body that
//! collides with nothing itself (its collidable is on the disabled layer) and is kept out of the
//! world by a ray from where it was to where it is, one radius ahead, each frame.
//!
//! The common owner setup `0x431760` calls `0x432280` for every owner. It reads
//! `PhysicsPropertyFakeContinuous` (container `0x17BC048`, `0x43228E`); for a `TYPE` of 1 every link
//! body that is neither fixed nor keyframed gets this action (constructor `0x4507E0(body, guid, r)`,
//! `r` = half the smallest side of the body's box, `0x432366`–`0x43239D`) and its collidable is set
//! through `0x41ECC0` to layer `0x18` (the disabled layer). The step is slot 9 `0x4508A0(dt, first)`,
//! which the substep walker `0x416AD0` calls with the substep time and (substep index == 0).
//! Listing: `handoff/parity/ws-grenread11/action_4507e0_450fe0.txt`.

/// The action's vtable.
pub const VTABLE: u32 = 0x00BA_A3B0;
/// The kind the action maker passes `0x41D0E0` for a `TYPE` of 1 (`0x4322B2`–`0x4322AF`: the kind is
/// 4 for 1, 5 for any other value).
pub const KIND: u32 = 4;
/// `f32 [0xB929D8]`: the radius is held at least this (`0x450828`–`0x45083B`).
const MIN_RADIUS: f32 = 0.001;
/// `f32 [0xB92B58]`: the age under which the ray's mask is the narrower one (`0x450992`).
const YOUNG: f32 = 0.1;
/// The ray's layer mask from the age [`YOUNG`] (`0x4509B5`) and after it (`0x4509AE`).
const MASK_YOUNG: u32 = 0x2217_6F6E;
const MASK_OLD: u32 = 0x2237_6F6E;
/// `f32 [0xBBB99C]`: the factor on the normal part and on the part along the surface when the struck
/// owner's vtable `+0xE0` does not answer 1 (`0x450BD8`).
const HALF: f32 = 0.5;
/// `f32 [0xB92B58]` and `[0xB9854C]`: the factors on the normal part and on the part along the surface
/// when the struck owner's vtable `+0xE0` answers 1 (`0x450A6C`–`0x450A7A`).
const SOFT_NORMAL: f32 = 0.1;
const SOFT_ALONG: f32 = 0.2;

/// The ray the step casts: the segment, the mask and the guid it ignores (the action's `+0x34`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FakeRay {
    pub from: [f32; 3],
    pub to: [f32; 3],
    pub layer_mask: u32,
    pub ignore: u32,
}

/// What the ray struck (the record `0x4159B0` fills: normal `+0x00`, point `+0x0C`, link `+0x18`,
/// owner `+0x20`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FakeHit {
    pub point: [f32; 3],
    pub normal: [f32; 3],
    /// The struck owner's guid (`+0x20`); 0 for none.
    pub owner_guid: u32,
    /// Whether the struck owner's vtable `+0xE0` answers 1 (`0x4509F6`–`0x450A00`).
    pub soft: bool,
}

/// The event the step sends after a strike (`0x4123C0` with the speed along the normal), when the hit
/// has an owner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FakeImpact {
    pub owner_guid: u32,
    pub normal: [f32; 3],
    /// n · v before the strike (negative on an approach).
    pub speed_along_normal: f32,
}

/// What one step does to the body.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct FakeStep {
    /// setLinearVelocity (the fourth lane 0), after a strike on an approach.
    pub velocity: Option<[f32; 3]>,
    /// setPosition (the fourth lane 0): the struck point plus the normal times the radius.
    pub position: Option<[f32; 3]>,
    pub impact: Option<FakeImpact>,
}

/// The action's own fields.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FakeContinuousAction {
    /// `+0x28`..`+0x30`: where the body was at the last step.
    pub previous: [f32; 3],
    /// `+0x34`: the owner's guid.
    pub guid: u32,
    /// `+0x38`: the radius.
    pub radius: f32,
    /// `+0x3C`: the age, summed from the steps' times.
    pub age: f32,
    /// `+0x40`: set by the first ray step.
    pub started: bool,
}

fn normalized(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 0.0 {
        [v[0] / l, v[1] / l, v[2] / l]
    } else {
        [0.0; 3]
    }
}

impl FakeContinuousAction {
    /// The constructor `0x4507E0(body, guid, r)` on a body at `position`: the radius held to at least
    /// 0.001 (`comiss`; a NaN takes the floor), age 0, flag clear.
    pub fn new(position: [f32; 3], guid: u32, radius: f32) -> FakeContinuousAction {
        let radius = if radius > MIN_RADIUS { radius } else { MIN_RADIUS };
        FakeContinuousAction { previous: position, guid, radius, age: 0.0, started: false }
    }

    /// The radius the action maker gives: half of the smallest side of the body's box (`0x432366`–`0x4323A5`).
    pub fn radius_of(aabb_min: [f32; 3], aabb_max: [f32; 3]) -> f32 {
        let (x, y, z) = (aabb_max[0] - aabb_min[0], aabb_max[1] - aabb_min[1], aabb_max[2] - aabb_min[2]);
        let m = if y > x { x } else { y };
        let m = if z > m { m } else { z };
        m * HALF
    }

    /// Slot 9 `0x4508A0(dt, first)` on a body at `position` with linear velocity `velocity`; `ray` is the
    /// world ray `0x4159B0` (the first hit along the segment). Without `first` only the age grows.
    pub fn step(&mut self, dt: f32, first: bool, position: [f32; 3], velocity: [f32; 3], ray: &mut dyn FnMut(&FakeRay) -> Result<Option<FakeHit>, String>) -> Result<FakeStep, String> {
        let mut out = FakeStep::default();
        if first {
            let way = normalized([position[0] - self.previous[0], position[1] - self.previous[1], position[2] - self.previous[2]]);
            let end = [way[0] * self.radius + position[0], way[1] * self.radius + position[1], way[2] * self.radius + position[2]];
            if !self.started {
                self.previous[1] = position[1];
                self.started = true;
            }
            let layer_mask = if YOUNG > self.age { MASK_YOUNG } else { MASK_OLD };
            let hit = ray(&FakeRay { from: self.previous, to: end, layer_mask, ignore: self.guid })?;
            let mut now = position;
            if let Some(h) = hit {
                let n = h.normal;
                let dot = n[2] * velocity[2] + n[1] * velocity[1] + n[0] * velocity[0];
                if dot < 0.0 {
                    let (normal_part, along_part) = if h.soft { (SOFT_NORMAL, SOFT_ALONG) } else { (HALF, HALF) };
                    let vn = [n[0] * dot, n[1] * dot, n[2] * dot];
                    let v = [0, 1, 2].map(|i| (velocity[i] - vn[i]) * along_part - vn[i] * normal_part);
                    out.velocity = Some(v);
                }
                let p = [0, 1, 2].map(|i| h.point[i] + n[i] * self.radius);
                out.position = Some(p);
                now = p;
                if h.owner_guid != 0 {
                    out.impact = Some(FakeImpact { owner_guid: h.owner_guid, normal: n, speed_along_normal: dot });
                }
            }
            self.previous = now;
        }
        self.age += dt;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn floor(from: [f32; 3], to: [f32; 3]) -> Option<FakeHit> {
        (from[1] >= 0.0 && to[1] < 0.0).then(|| {
            let t = from[1] / (from[1] - to[1]);
            FakeHit { point: [0, 1, 2].map(|i| from[i] + (to[i] - from[i]) * t), normal: [0.0, 1.0, 0.0], owner_guid: 0, soft: false }
        })
    }

    /// A strike on the ground reflects the normal part and halves both parts, the 6.82 -> 3.42 up and
    /// 12.33 -> 6.2 along of the recording, and puts the body one radius above the point.
    #[test]
    fn a_strike_reflects_and_halves() {
        let mut a = FakeContinuousAction::new([0.0, 0.2, 0.0], 7, 0.1);
        a.previous = [0.0, 0.3, 0.0];
        a.started = true;
        let mut cast = |r: &FakeRay| Ok(floor(r.from, r.to));
        let s = a.step(0.01, true, [0.1, 0.05, 0.0], [12.33, -6.82, 0.0], &mut cast).unwrap();
        let v = s.velocity.expect("an approach changes the velocity");
        assert!((v[0] - 6.165).abs() < 1e-4 && (v[1] - 3.41).abs() < 1e-4 && v[2] == 0.0, "{v:?}");
        let p = s.position.expect("a strike places the body");
        assert!((p[1] - 0.1).abs() < 1e-5, "{p:?}");
        assert_eq!(a.previous, p);
    }

    /// Off the first substep only the age grows, and a body moving away is placed but keeps its velocity.
    #[test]
    fn a_later_substep_only_ages_and_a_departure_keeps_its_velocity() {
        let mut a = FakeContinuousAction::new([0.0, 1.0, 0.0], 7, 0.1);
        let mut never = |_: &FakeRay| -> Result<Option<FakeHit>, String> { Err("no ray off the first substep".into()) };
        assert_eq!(a.step(0.0083, false, [0.0, 1.0, 0.0], [0.0; 3], &mut never).unwrap(), FakeStep::default());
        assert_eq!(a.age, 0.0083);
        let mut hit = |_: &FakeRay| Ok(Some(FakeHit { point: [0.0; 3], normal: [0.0, 1.0, 0.0], owner_guid: 9, soft: false }));
        let s = a.step(0.0083, true, [0.0, 0.1, 0.0], [0.0, 2.0, 0.0], &mut hit).unwrap();
        assert!(s.velocity.is_none() && s.position == Some([0.0, 0.1, 0.0]) && s.impact.map(|i| i.owner_guid) == Some(9));
    }

    /// The radius is half the smallest side, held to 0.001.
    #[test]
    fn the_radius_is_half_the_smallest_side() {
        assert_eq!(FakeContinuousAction::radius_of([0.0; 3], [0.4, 0.2, 0.6]), 0.1);
        assert_eq!(FakeContinuousAction::new([0.0; 3], 1, 0.0).radius, 0.001);
    }
}
