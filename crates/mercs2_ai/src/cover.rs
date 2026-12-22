//! Where someone can stand behind something: the cover manager's search (PC `0x564A00`..`0x5666A0`, x360 `FUN_822CC020` and
//! the functions it runs). The objects around him carry `CoverHintOffset` records; each hint gives one or two places, and a
//! place counts when the enemy does not see it but sees, and is seen from, the place beside or above it.
//!
//! The manager keeps eight requests and works on one at a time, its rays answered a frame later; here [`find`] does one
//! request whole.
//!
//! The record itself (`0x4C` bytes) lands in the fight's record at `inner + 0x140`: [`Cover`].

use mercs2_core::glam::Vec3;

use crate::search::{ObjectBox, WayWorld};

/// `TYPE` (`CoverTypeEnum`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// 0: one place, given with the object.
    Offset,
    /// 1: round; the place is on the far side from the enemy.
    Point,
    /// 2: the object's own box.
    Box,
}

/// `CoverAnimation` (`CoverAnimEnum`): how he comes out of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    None,
    /// 1: he throws himself to the side.
    Dive,
    /// 2: he stands against it and steps out.
    SideStep,
    /// 3: he kneels behind it and gets up.
    Popup,
}

/// `CoverHintOffset` (PC container `0xDF8008`, 64 bytes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoverHint {
    pub shape: Shape,
    /// `Rating`, an index into [`WEIGHTS`].
    pub rating: usize,
    pub way: Way,
    /// `CoverPosition`, in the object's own axes.
    pub at: Vec3,
    /// `FacingYawOrRadius`: degrees for an offset, metres for a point.
    pub yaw_or_radius: f32,
    /// `CoverRange`: the angle it covers, degrees.
    pub range: f32,
    /// `RestrictRadius`: how far from it someone may be to take it.
    pub restrict: f32,
    /// `NoCoverX`, `NoCoverZ`: nobody kneels behind the box's sides across that axis.
    pub no_x: bool,
    pub no_z: bool,
}

impl CoverHint {
    /// The record from its 64 stored bytes; `None` for a type the exe has no branch for.
    pub fn from_le(b: &[u8; 64]) -> Option<CoverHint> {
        let u = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let f = |i: usize| f32::from_bits(u(i));
        Some(CoverHint {
            shape: match u(0x00) {
                0 => Shape::Offset,
                1 => Shape::Point,
                2 => Shape::Box,
                _ => return None,
            },
            rating: (u(0x04) as usize).min(WEIGHTS.len() - 1),
            way: match u(0x08) {
                1 => Way::Dive,
                2 => Way::SideStep,
                3 => Way::Popup,
                _ => Way::None,
            },
            at: Vec3::new(f(0x10), f(0x14), f(0x18)),
            yaw_or_radius: f(0x28),
            range: f(0x2C),
            restrict: f(0x30),
            no_x: u(0x34) != 0,
            no_z: u(0x38) != 0,
        })
    }
}

/// What the native reader of the component (`0x65C180`) asks of the fields of a `CoverHintOffset` record: each by its name, with
/// the default it takes when the record does not have the field. The readers are `0x656210` ([`Self::int`]), `0x656720`
/// ([`Self::enumeration`]), `0x656320` ([`Self::float`]) and `0x656610` ([`Self::vec3`]).
pub trait HintFields {
    /// `0x656210`: an integer field.
    fn int(&mut self, field: &'static str, default: u32) -> u32;
    /// `0x656720`: a field of the enumeration `kind`, as its value; `default` is the name of the value taken when the record has
    /// none.
    fn enumeration(&mut self, field: &'static str, kind: &'static str, default: &'static str) -> u32;
    /// `0x656320`: a float field.
    fn float(&mut self, field: &'static str, default: f32) -> f32;
    /// `0x656610`: a field of three floats, zeros when the record has none.
    fn vec3(&mut self, field: &'static str) -> Vec3;
    /// The stream moves on past the record (`0x65C2DD`..`0x65C301`, the stream object's vtable `+0x1C`), after the last field.
    fn end_of_record(&mut self);
}

/// A `CoverHintOffset` record as the native reader builds it: the 64 bytes [`CoverHint::from_le`] reads, and the key it is
/// inserted under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeHint {
    /// `Name`, the key of the row (`0x649180`'s fourth argument) and the word at `+0x3C` of the record.
    pub key: u32,
    pub record: [u8; 64],
}

/// `CoverFireTimer` when the record has none (`0xB92874`), `CoverRange` (`0xBEAC80`) and `RestrictRadius` (`0xB984AC`).
const FIRE_TIMER: f32 = 2.0;
const COVER_RANGE: f32 = 90.0;
const RESTRICT_RADIUS: f32 = 50.0;

impl CoverHint {
    /// `0x65C180`: the record, its fields read in the order `Name`, `Type`, `Rating`, `CoverAnimation`, `CoverFireTimer`,
    /// `CoverPosition`, `FirePosition`, `FacingYawOrRadius` (0 when the record has none), `CoverRange`, `RestrictRadius`,
    /// `NoCoverX`, `NoCoverZ`, into the layout of [`CoverHint::from_le`] (`+0x00` type, `+0x04` rating, `+0x08` animation,
    /// `+0x0C` fire timer, `+0x10` position, `+0x1C` fire position, `+0x28` facing, `+0x2C` range, `+0x30` restrict radius,
    /// `+0x34` and `+0x38` the two bits, `+0x3C` the name); the stream is moved past the record, and the row is inserted into the
    /// container `0xDF8008` under the guid and the name (`0x649180`, which the caller does).
    pub fn read_native(fields: &mut dyn HintFields) -> NativeHint {
        let key = fields.int("Name", 0);
        let shape = fields.enumeration("Type", "CoverTypeEnum", "Offset");
        let rating = fields.enumeration("Rating", "CoverRatingEnum", "None");
        let way = fields.enumeration("CoverAnimation", "CoverAnimEnum", "None");
        let fire_timer = fields.float("CoverFireTimer", FIRE_TIMER);
        let at = fields.vec3("CoverPosition");
        let fire_at = fields.vec3("FirePosition");
        let facing = fields.float("FacingYawOrRadius", 0.0);
        let range = fields.float("CoverRange", COVER_RANGE);
        let restrict = fields.float("RestrictRadius", RESTRICT_RADIUS);
        let no_x = fields.enumeration("NoCoverX", "BoolEnum", "False");
        let no_z = fields.enumeration("NoCoverZ", "BoolEnum", "False");
        fields.end_of_record();
        let mut record = [0u8; 64];
        let mut put = |at: usize, word: u32| record[at..at + 4].copy_from_slice(&word.to_le_bytes());
        put(0x00, shape);
        put(0x04, rating);
        put(0x08, way);
        put(0x0C, fire_timer.to_bits());
        for (i, v) in at.to_array().into_iter().enumerate() {
            put(0x10 + 4 * i, v.to_bits());
        }
        for (i, v) in fire_at.to_array().into_iter().enumerate() {
            put(0x1C + 4 * i, v.to_bits());
        }
        put(0x28, facing.to_bits());
        put(0x2C, range.to_bits());
        put(0x30, restrict.to_bits());
        put(0x34, no_x);
        put(0x38, no_z);
        put(0x3C, key);
        NativeHint { key, record }
    }
}

/// What a request carries (`0x55E39D`..`0x55E759`).
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    /// The spot he is bound to (`outer + 0x7A8`), and how far round it he looks.
    pub center: Vec3,
    pub radius: f32,
    /// Where he saw his enemy last.
    pub enemy: Vec3,
    /// Places he does not take: those he gave up lately, and where the others he knows are.
    pub avoid: Vec<Vec3>,
}

/// An object with hints.
#[derive(Clone, Debug, PartialEq)]
pub struct Covering {
    pub guid: u32,
    pub object: ObjectBox,
    pub hints: Vec<CoverHint>,
}

/// A place behind something.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cover {
    /// `+0x00`
    pub at: Vec3,
    /// `+0x18`: where he is when he has stepped out, or got up.
    pub out_at: Vec3,
    /// `+0x28`
    pub object: u32,
    /// `+0x2C`, `+0x30`, `+0x38`: the events of the HumanStateMachine that take him back in, behind it and out; 0 for none.
    pub step_in: u32,
    pub behind: u32,
    pub step_out: u32,
    /// `+0x3C`, `+0x40`: the way an offset faces (radians) and the angle it covers (degrees); `None` for the other shapes.
    pub faces: Option<(f32, f32)>,
    /// `+0x44`
    pub way: Way,
}

/// What a rating counts (`0xB9B954`).
const WEIGHTS: [f32; 5] = [0.0, 0.1, 0.4, 0.7, 1.0];
/// Nobody looks farther than this (`0xB9B980`).
pub const FARTHEST: f32 = 20.0;
/// No nearer than this (the square, x360 `0x820F8D44`) to a place to avoid.
const APART: f32 = 4.84;
/// How far he steps out (x360 `0x820BB6AC`), and how much higher he is when he has got up (`0xBB3E44`).
const STEP_OUT: f32 = 1.5;
const GET_UP: f32 = 0.9;
/// How far he stands from the side of the object (x360 `0x820D9EDC`).
const OFF_THE_SIDE: f32 = 0.5;
/// Nobody kneels behind a box across an axis it is no longer than this along (x360 `0x820D9EDC`).
const THINNEST: f32 = 0.5;
/// The ground is looked for from this far over a place to this far under it, and the place is this far over the ground,
/// standing and kneeling (x360 `FUN_822CC730`).
const GROUND_FROM: f32 = 0.5;
const GROUND_TO: f32 = 1.5;
const STANDING: f32 = 1.3;
const KNEELING: f32 = 0.4;
/// The layers of the rays to the enemy and of the one to the ground.
const SIGHT_LAYERS: u32 = 0x2008_651A;
const GROUND_LAYERS: u32 = 0x6008_651E;

/// The events of a step to the right and to the left.
const RIGHT: [u32; 3] = [0x4809_F990, 0xD9CE_3342, 0xE2BC_1DDE];
const LEFT: [u32; 3] = [0x5873_AF69, 0x59C8_145D, 0xE2BC_1DDE];
/// Those of a dive, and the one that makes him kneel behind it.
const DIVE_LEFT: u32 = 0x9BCB_D11C;
const DIVE_RIGHT: u32 = 0xA20D_465B;
const KNEEL_BEHIND: u32 = 0x3D37_E829;

/// The nine fields round a box, by number (x360 `0x82DE2FA8`): three along z for each of three along x.
fn field(i: usize) -> Vec3 {
    Vec3::new((i / 3) as f32 - 1.0, 0.0, (i % 3) as f32 - 1.0)
}

/// The field round the box a point is in (`0x565600`, x360 `FUN_822CC670`); 4 is the box itself. `half` is half the box's
/// extent (the exe takes the box and halves it with the constant at `0xBBB99C`), `p` the point in the box's own axes. A
/// coordinate is in the first third only when `-half` is above it and in the last only when it is above `half`: a NaN is
/// in the middle one (the exe's `comiss` and `jbe` take an unordered pair as below or equal).
fn field_of(half: Vec3, p: Vec3) -> usize {
    let third = |v: f32, h: f32| if -h > v { 0 } else if v > h { 2 } else { 1 };
    third(p.x, half.x) * 3 + third(p.z, half.z)
}

/// The two corners for an enemy in each field, and the way out at each (x360 `0x820BB148`, `0x82DE3018`).
const CORNERS: [[(usize, [f32; 2]); 2]; 9] = {
    const L: [f32; 2] = [-1.0, 0.0];
    const R: [f32; 2] = [1.0, 0.0];
    const B: [f32; 2] = [0.0, -1.0];
    const F: [f32; 2] = [0.0, 1.0];
    [
        [(2, L), (6, B)],
        [(0, L), (2, L)],
        [(0, L), (8, F)],
        [(0, B), (6, B)],
        [(4, [0.0; 2]), (4, [0.0; 2])],
        [(2, F), (8, F)],
        [(0, B), (8, R)],
        [(6, R), (8, R)],
        [(2, F), (6, R)],
    ]
};

/// The side he kneels behind, for an enemy in each field: with all sides free (x360 `0x820BB124`), only those across z
/// (`0x820BB190`), only those across x (`0x820BB1B4`).
const OPPOSITE: [usize; 9] = [8, 7, 6, 5, 4, 3, 2, 1, 0];
const OPPOSITE_Z: [usize; 9] = [7, 7, 7, 5, 4, 3, 1, 1, 1];
const OPPOSITE_X: [usize; 9] = [5, 7, 3, 5, 4, 3, 5, 1, 3];

fn heading(v: Vec3) -> f32 {
    v.x.atan2(v.z)
}

/// x360 `FUN_822ED520`: the way out is to the right of the way to the enemy (or along it).
fn to_the_right(way: Vec3, enemy: Vec3) -> bool {
    use std::f32::consts::{PI, TAU};
    let turn = heading(way) - heading(enemy);
    let turn = if turn > PI {
        turn - TAU
    } else if turn < -PI {
        turn + TAU
    } else {
        turn
    };
    turn >= 0.0
}

/// The events of a place with a way out to one side.
fn events(way: Way, right: bool) -> [u32; 3] {
    match way {
        Way::Dive => [0, 0, if right { DIVE_LEFT } else { DIVE_RIGHT }],
        Way::SideStep if right => RIGHT,
        Way::SideStep => LEFT,
        Way::None | Way::Popup => [0; 3],
    }
}

/// `0x5657A0`: an offset covers someone from that side.
pub fn covers_from(cover: &Cover, enemy: Vec3) -> bool {
    let Some((yaw, range)) = cover.faces else { return true };
    let to = (enemy - cover.at).with_y(0.0).normalize_or_zero();
    Vec3::new(yaw.sin(), 0.0, yaw.cos()).dot(to) > (range.to_radians() * 0.5).cos()
}

/// A hint and what it is measured by, while the best is looked for.
struct Looking<'a> {
    request: &'a Request,
    world: &'a mut dyn WayWorld,
    best: Option<(f32, Cover)>,
}

impl Looking<'_> {
    /// What a place is worth: the nearer the better, by the rating's weight (`0x5659AA`..`0x5659CD`). `None` when it is out of
    /// reach.
    fn worth(&self, at: Vec3, rating: usize) -> Option<f32> {
        let reach = self.request.radius * self.request.radius;
        let far = (self.request.center - at).with_y(0.0).length_squared();
        (far <= reach).then(|| reach - (far / reach).clamp(0.0, 1.0) * WEIGHTS[rating])
    }

    /// `0x5656A0` (x360 `FUN_822CC730`): the place, put over the ground under it.
    fn on_ground(&mut self, at: Vec3, way: Way) -> Option<Vec3> {
        let hit = self.world.ray(at + Vec3::Y * GROUND_FROM, at - Vec3::Y * GROUND_TO, GROUND_LAYERS, 0)?;
        Some(hit.point + Vec3::Y * if way == Way::Popup { KNEELING } else { STANDING })
    }

    /// `0x565330`
    fn avoided(&self, at: Vec3) -> bool {
        self.request.avoid.iter().any(|a| a.distance_squared(at) < APART)
    }

    fn blocked(&mut self, from: Vec3, to: Vec3) -> bool {
        self.world.ray(from, to, SIGHT_LAYERS, 0).is_some()
    }

    /// The places at the two sides, each with the way out from it. The hint has room for one: the second takes the place of
    /// the first when it is in reach, over ground and not avoided, and only the one left is looked at from the enemy
    /// (`0x565AF0`, `0x566030`). So he may go to the farther one, or to none.
    fn beside(&mut self, hint: &CoverHint, object: u32, sides: [(Vec3, Vec3, [u32; 3]); 2]) {
        let mut last = None;
        for (at, way, [step_in, behind, step_out]) in sides {
            let Some(worth) = self.worth(at, hint.rating).filter(|w| self.best.is_none_or(|b| b.0 < *w)) else { continue };
            let Some(at) = self.on_ground(at, hint.way).filter(|at| !self.avoided(*at)) else { continue };
            last = Some((worth, Cover { at, out_at: at + way * STEP_OUT, object, step_in, behind, step_out, faces: None, way: hint.way }));
        }
        let (Some((_, c)), enemy) = (last, self.request.enemy) else { return };
        // the mask 4 of three rays (`0x5653B0`): the enemy sees him outside and not inside, and nothing is between the two
        if !self.blocked(c.out_at, c.at) && !self.blocked(enemy, c.out_at) && self.blocked(enemy, c.at) {
            self.best = last;
        }
    }

    /// A place he kneels at and gets up from.
    fn below(&mut self, hint: &CoverHint, object: u32, at: Vec3, faces: Option<(f32, f32)>) {
        let Some(worth) = self.worth(at, hint.rating).filter(|w| self.best.is_none_or(|b| b.0 < *w)) else { return };
        let unplaced = Cover { at, out_at: at, object, step_in: 0, behind: KNEEL_BEHIND, step_out: 0, faces, way: hint.way };
        if !covers_from(&unplaced, self.request.enemy) {
            return;
        }
        let Some(at) = self.on_ground(at, hint.way) else { return };
        let (out_at, enemy) = (at + Vec3::Y * GET_UP, self.request.enemy);
        // the mask 1 of two rays
        if self.avoided(at) || !self.blocked(enemy, at) || self.blocked(enemy, out_at) {
            return;
        }
        self.best = Some((worth, Cover { at, out_at, ..unplaced }));
    }

    /// `0x565880`, `0x565AF0`, `0x566030`
    fn hint(&mut self, c: &Covering, hint: &CoverHint) {
        let place = |p: Vec3| c.object.pos + c.object.quat * p;
        let half = (c.object.max - c.object.min) * 0.5;
        let near = |at: Vec3| at.distance_squared(self.request.center) <= hint.restrict * hint.restrict;
        match hint.shape {
            Shape::Offset => {
                let at = place(hint.at);
                let yaw = hint.yaw_or_radius.to_radians();
                let faces = heading(c.object.quat * Vec3::new(yaw.sin(), 0.0, -yaw.cos()));
                if near(at) {
                    self.below(hint, c.guid, at, Some((faces, hint.range)));
                }
            }
            Shape::Point => {
                let middle = place(hint.at);
                if !near(middle) || self.worth(middle, hint.rating).is_none() {
                    return;
                }
                let radius = if hint.yaw_or_radius == 0.0 { half.x.max(half.z) } else { hint.yaw_or_radius };
                let to = (self.request.enemy - middle).normalize_or_zero();
                let at = middle - to * (radius + OFF_THE_SIDE);
                let side = |way: Vec3| (at, way, events(hint.way, to_the_right(way, to)));
                self.beside(hint, c.guid, [side(Vec3::new(-to.z, 0.0, to.x)), side(Vec3::new(to.z, 0.0, -to.x))]);
            }
            Shape::Box => {
                let back = c.object.quat.inverse();
                let inside = |p: Vec3| field_of(half, back * (p - c.object.pos));
                let enemy = inside(self.request.enemy);
                if inside(self.request.center) == 4 || enemy == 4 {
                    return;
                }
                let thick = |h: f32| h * 2.0 > THINNEST;
                let (x, z) = (!hint.no_x && thick(half.x), !hint.no_z && thick(half.z));
                let half = half + Vec3::splat(OFF_THE_SIDE);
                if hint.way != Way::Popup {
                    let side = |(corner, [x, z]): (usize, [f32; 2])| {
                        let (at, way) = (field(corner) * half, Vec3::new(x, 0.0, z));
                        // the way to the enemy is measured from the corner in metres to his field's number, as in the exe
                        let events = events(hint.way, to_the_right(way, field(enemy) - at));
                        (place(at - way * STEP_OUT), c.object.quat * way, events)
                    };
                    self.beside(hint, c.guid, CORNERS[enemy].map(side));
                    return;
                }
                let side = match (x, z) {
                    (true, true) => OPPOSITE[enemy],
                    (true, false) => OPPOSITE_X[enemy],
                    (false, true) => OPPOSITE_Z[enemy],
                    // the exe reads before its table here
                    (false, false) => return,
                };
                self.below(hint, c.guid, place(field(side) * half), None);
            }
        }
    }
}

/// The best place of all the hints around him.
pub fn find(request: &Request, around: &[Covering], world: &mut dyn WayWorld) -> Option<Cover> {
    let mut looking = Looking { request, world, best: None };
    for c in around {
        for hint in &c.hints {
            looking.hint(c, hint);
        }
    }
    looking.best.map(|b| b.1)
}

/// Who means to stand where (`RuntimeClaimCover`, x360 `FUN_822EDA60` and `FUN_823D9E10`): of two at one place the nearer
/// keeps it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Claims(Vec<Claim>);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Claim {
    object: u32,
    who: u32,
    worth: f32,
    at: Vec3,
    left: f32,
}

/// How long a claim stands, what another's counts against one's own, and how near (the square) is the same place.
const CLAIM_FOR: f32 = 2.0;
const OTHERS: f32 = 1.1;
const SAME_PLACE: f32 = 1.0;

impl Claims {
    pub fn tick(&mut self, dt: f32) {
        self.0.retain_mut(|c| {
            c.left -= dt;
            c.left > 0.0
        });
    }

    /// Claims the place for `who`; not when it is someone else's who is nearer.
    pub fn claim(&mut self, who: u32, object: u32, at: Vec3, worth: f32) -> bool {
        self.claim_for(who, object, at, worth, CLAIM_FOR)
    }

    /// The same for `left` seconds: what `0x538B50` does with a seat (the rows of `0x17BF5BC`, by the seat alone).
    pub fn claim_for(&mut self, who: u32, object: u32, at: Vec3, worth: f32, left: f32) -> bool {
        let taken = |c: &Claim| c.object == object && c.who != who && worth < c.worth * OTHERS && (c.at - at).with_y(0.0).length_squared() < SAME_PLACE;
        if object == 0 || self.0.iter().any(taken) {
            return false;
        }
        self.0.retain(|c| c.who != who);
        self.0.push(Claim { object, who, worth, at, left });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::Struck;
    use mercs2_core::glam::Quat;

    /// The container of the scene `ai/soldier_takes_cover` on a floor at 0, and nothing else.
    struct Yard(ObjectBox);

    impl WayWorld for Yard {
        fn sweep(&mut self, _: Vec3, _: Quat, _: Vec3, _: Vec3, _: u32) -> Option<Struck> {
            None
        }
        fn ray(&mut self, from: Vec3, to: Vec3, layers: u32, _: u32) -> Option<Struck> {
            let struck = |point: Vec3, fraction: f32| Some(Struck { point, fraction, owner: 1, kind: 0 });
            if layers == GROUND_LAYERS {
                let t = from.y / (from.y - to.y);
                return struck(from.lerp(to, t), t);
            }
            (1..200).map(|i| i as f32 / 200.0).find_map(|t| {
                let p = self.0.quat.inverse() * (from.lerp(to, t) - self.0.pos);
                (p.cmpge(self.0.min) & p.cmple(self.0.max)).all().then(|| struck(p, t))?
            })
        }
        fn object(&mut self, _: u32) -> Option<ObjectBox> {
            Some(self.0)
        }
        fn water(&mut self, _: Vec3) -> Option<f32> {
            None
        }
        fn hints(&mut self, _: u32) -> Vec<(u32, Vec3)> {
            Vec::new()
        }
    }

    /// The place, the way out and the events the original chose (run 1213_065031: at (-8.26, 2.80), out at (-8.26, 1.30),
    /// to the right), from the place, box and record of `_port_containera`.
    #[test]
    fn the_container_gives_the_originals_place() {
        let object = ObjectBox {
            pos: Vec3::new(-6.504, 0.01, 5.0),
            quat: Quat::from_rotation_y(90f32.to_radians()),
            min: Vec3::new(-3.2, 0.0, -1.26),
            max: Vec3::new(3.2, 2.6, 1.26),
        };
        let hint = CoverHint { shape: Shape::Box, rating: 4, way: Way::SideStep, at: Vec3::ZERO, yaw_or_radius: 0.0, range: 120.0, restrict: 50.0, no_x: false, no_z: false };
        let request = Request { center: Vec3::new(0.0, 0.06, 14.0), radius: 20.0, enemy: Vec3::new(0.0, 1.66, 0.0), avoid: Vec::new() };
        let around = [Covering { guid: 0x4000_002A, object, hints: vec![hint] }];
        let c = find(&request, &around, &mut Yard(object)).expect("a place");
        assert!(c.at.distance(Vec3::new(-8.263, 1.3, 2.8)) < 0.02, "{c:?}");
        assert!(c.out_at.distance(Vec3::new(-8.263, 1.3, 1.3)) < 0.02, "{c:?}");
        assert_eq!([c.step_in, c.behind, c.step_out], RIGHT);
        // run 1213_042709 (the container 6.504 m to the side too): the enemy at (-8.53, -1.58) gives (-4.74, 2.80), and with
        // that one given up (-6.77, 8.70)
        let request = Request { enemy: Vec3::new(-8.53, 1.66, -1.58), ..request };
        let c = find(&request, &around, &mut Yard(object)).expect("a place");
        assert!(c.at.distance(Vec3::new(-4.743, 1.3, 2.799)) < 0.02, "{c:?}");
        let request = Request { avoid: vec![c.at], ..request };
        let c = find(&request, &around, &mut Yard(object)).expect("a place");
        assert!(c.at.distance(Vec3::new(-6.765, 1.3, 8.702)) < 0.02, "{c:?}");
    }

    #[test]
    fn the_nearer_one_keeps_a_place() {
        let mut claims = Claims::default();
        assert!(claims.claim(1, 9, Vec3::ZERO, 50.0));
        assert!(!claims.claim(2, 9, Vec3::X * 0.5, 40.0));
        assert!(claims.claim(2, 9, Vec3::X * 5.0, 40.0));
        claims.tick(2.1);
        assert!(claims.claim(2, 9, Vec3::X * 0.5, 40.0));
    }
}

/// The exe's functions of this file against the exe's own bytes (`tests/fn_vectors/<va>.yaml`, run by `mercs2_probe
/// fn-vectors` on the PC v1.0 image into `<va>.vec`).
#[cfg(test)]
mod fn_vectors_i2_ai_02 {
    use super::*;
    use crate::fn_vectors_support::{load, returned, word};

    /// `0x565600`: the field of the box a point is in, from the box's `min x`, `min z`, `max x`, `max z` (`+0x00`, `+0x08`,
    /// `+0x0C`, `+0x14`) and the point's `x`, `z` (`+0x00`, `+0x08`). The exe halves the extent itself; the callers of
    /// `field_of` pass the halved extent, so the test does the same with the box's own corners.
    #[test]
    fn fn_00565600_field_of() {
        let v = load(include_str!("../tests/fn_vectors/00565600.vec"), "0x00565600");
        let (ok, other) = returned(&v);
        assert_eq!(other, 0);
        assert_eq!(ok.len(), 500);
        let mut seen = [0usize; 9];
        for c in ok {
            let (b, p) = (&c.inputs[0], &c.inputs[1]);
            let f = |bytes: &Vec<u8>, off: usize| f32::from_bits(word(bytes, off));
            let (min, max) = (Vec3::new(f(b, 0), 0.0, f(b, 8)), Vec3::new(f(b, 12), 0.0, f(b, 20)));
            let half = (max - min) * 0.5;
            let got = field_of(half, Vec3::new(f(p, 0), 0.0, f(p, 8)));
            assert_eq!(got as u32, c.output_u32(0), "case {}", c.index);
            seen[got] += 1;
        }
        assert!(seen.iter().all(|&n| n > 0), "every field is reached: {seen:?}");
    }
}
