//! The ambient driver `FUN_00503020` (the population tick's call at `0x502629`), its own module because its body is
//! the caller of [`crate::roads`], [`crate::placer`] and [`crate::routes`] rather than part of any of them.
//!
//! Ported so far: the per-player section `0x503603..0x503CA7` after the head ([`player_roads`], gate P14): the road
//! nearest the player, where the player stands across it, the lane, the route list fill's request and the
//! `RtPopMembership` call it makes, which [`Membership`] carries to its consumer [`crate::PopMembership::apply`]
//! (`0x504680` / `0x504720` and the 7 / 8 path's inline removal `0x503AE4..0x503CA7`, gate P16).
//!
//! Not ported (hard errors or absent, by address):
//! - the head `0x503020..0x503603`: the `RtPopMembership` removals of the player and its vehicle, the link parent
//!   (`0xDF9160`), the physical object (`0x17BF8A0`) and its velocity (`+0x4C`), the mode (`0x4F20D0` / the frame's
//!   `+0x28`); [`PlayerFrame`] takes what it leaves;
//! - the tail `0x503CBE..` (`0x503D90` with the frame's `+0x4C` / `+0x58`, `0x503CF0`, `0x505160`, `0x504910`).

use mercs2_physics::hkp::{sse, x87};

use crate::density::{PEOPLE_KIND, VEHICLE_KIND};
use crate::placer::{lane_bounds, lane_select};
use crate::roads::{ActiveRoads, RoadSource, RoadTable};
use crate::routes::RouteRequest;

/// `[0xB9B980]` = 20.0: the nearest road's radius (`0x50361C`), and `[0xD2316C]` = 20.0, the outside distance below
/// which player 0 still sets the frame's `+0x4C` (`0x5039AF`).
const NEAR_RADIUS: f32 = 20.0;
const OUTSIDE_NEAR: f32 = 20.0;
/// `[0xB92874]` = 2.0: the forward vector's `2 / |q|²` (`0x5036DF`).
const TWO: f32 = 2.0;
/// `[0xB9B664]` = 1.0.
const ONE: f32 = 1.0;
/// `[0xBEAA2C]` = -0.0.
const NEG_ZERO: f32 = -0.0;
/// `[0xB97744]` = 4.0: the speed at which player 0's `+0x4C` is 2 (`0x5039CF`).
const FAST: f32 = 4.0;
/// `[0xB929D8]` = 0.001 and `[0xBEAE20]` = 0.999: the fill's `t` clamp (`0x503A87..0x503AB7`).
const T_LOW: f32 = 0.001;
const T_HIGH: f32 = 0.999;
/// `[0xB984A8]` = 200.0: the fill's range (`0x503ABD`).
pub const FILL_RANGE: f32 = 200.0;
/// The route lists the section fills: players 0 and 1 (`0x503A7E`: `cmp esi, 2; jge`).
pub const FILLED_LISTS: usize = 2;

/// What the head of `0x503020` leaves for player `p` at `0x503603`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerFrame {
    /// `p` (`[esp+0x14]`).
    pub index: usize,
    /// `edi`: the mode the section stores at `[0xED558C + 4p]` (`0x503606`).
    pub mode: i32,
    /// `[0xED564C + 4p]` (= `[esp+0x1C]` until `0x503856`): the player.
    pub key: u32,
    /// `[0x198D8EC + 4p]`: the vehicle the head took the player as riding, 0 for none.
    pub vehicle: u32,
    /// `[esp+0x1B]`: set at `0x503310` when the head took the player as riding `vehicle`.
    pub riding: bool,
    /// `[esp+0x38]`: the player's link parent (the `0xDF9160` index, `0x503148`), 0 for none.
    pub parent: u32,
    /// `ebp` non-zero (the physical object of `0x17BF8A0`): `[esp+0x2C..0x34]`, its velocity (`+0x4C` call at
    /// `0x5035C5`); `None` when the head found none.
    pub velocity: Option<[f32; 3]>,
    /// `[esp+0x70..0x78]`: the copy of `0x1796554 + 12p` (`0x5030D8`).
    pub point: [f32; 3],
}

/// The frame words the section keeps across players: `[esp+0x40..0x48]` (the forward vector, set to (0, 0, 1) before
/// the loop and rewritten only when the player has a transform, `0x503686`) and `[esp+0x4C]` (0 before the loop,
/// written only for player 0; the tail passes it to `0x503D90`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DriverCarry {
    pub forward: [f32; 3],
    pub word_4c: i32,
}

impl Default for DriverCarry {
    fn default() -> Self {
        DriverCarry { forward: [0.0, 0.0, ONE], word_4c: 0 }
    }
}

/// The `RtPopMembership` call the section makes for a player, in its order; [`crate::PopMembership::apply`] runs it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Membership {
    /// `0x504680` (cdecl road, lane, lane, t, side, kind, 0; `eax` = member, `edi` = direction): riding
    /// (`0x503A19`): the vehicle, the lane's direction and kind 1 ([`VEHICLE_KIND`], `push 1` at `0x5039FD`); else
    /// (`0x503A4A`) the player, 1 for a negative lane and -1 otherwise, and kind 0 ([`PEOPLE_KIND`], `push 0` at
    /// `0x503A25`). `t` is the nearest road's (unclamped), `side` the distance across the road. `kind` is the row's
    /// `+0xF` and the index of the kind list `0x504760` adds the member to.
    Make { member: u32, road: u32, lane: i32, t: f32, side: f32, kind: u8, direction: i32 },
    /// No lane (`0x503A54`): when the player has an `RtPopMembership` row (`0x5857E0` on `0x17BFA68`), `0x504720`
    /// (`esi` = the player). The row test is the consumer's.
    Leave { member: u32 },
    /// Modes 7 and 8 (`0x503AE4`, `0x503BC3`): the player's, then the vehicle's (`[0x198D8EC + 4p]`) row, when it has
    /// one, removed inline: `0x5006A0`, `0x506030`, the container's remove `0x64A0D0`, `[0x17BFAB0]` + 1 and the
    /// notify `0x6656D0`. The row test is the consumer's.
    Drop { member: u32 },
}

/// What the section writes for player `p` (the head zeroed the three words, `0x5030B4..0x5030C2`).
#[derive(Clone, Debug, PartialEq)]
pub struct PlayerRoads {
    /// `[0xED558C + 4p]`.
    pub mode: i32,
    /// `[0xED557C + 4p]`: the nearest road (`0x50364A`).
    pub road: u32,
    /// `[0xED563C + 4p]`: with a lane, 2 when the player has a link parent, else 1 (`0x503993`); 0 otherwise.
    pub kind: u32,
    /// `[0xED562C + 4p]`: |velocity · the road's direction| inside the road (0 < t < 1), else |velocity · forward|; 0
    /// with no physical object (`0x5039A0`).
    pub speed_along: f32,
    pub memberships: Vec<Membership>,
    /// The fill `0x4DFCC0` of route list `p` (`0x503ADA`), for players below [`FILLED_LISTS`].
    pub fill: Option<RouteRequest>,
}

/// The forward vector `0x503693..0x50373A` of the player's quaternion: `s = 2 / (((x² + y²) + z²) + w²)`,
/// `a = s·z`, `b = s·w`; `(a·x + b·y, a·y - b·x, (a·z + b·w) - 1)`, the rotation's third row.
pub fn quaternion_forward(q: [f32; 4]) -> [f32; 3] {
    let [x, y, z, w] = q;
    let n = sse::add(sse::add(sse::add(sse::mul(x, x), sse::mul(y, y)), sse::mul(z, z)), sse::mul(w, w));
    let s = sse::div(TWO, n);
    let (a, b) = (sse::mul(s, z), sse::mul(s, w));
    [
        sse::add(sse::mul(a, x), sse::mul(b, y)),
        sse::sub(sse::mul(a, y), sse::mul(b, x)),
        sse::sub(sse::add(sse::mul(a, z), sse::mul(b, w)), ONE),
    ]
}

/// `FUN_00503020`'s per-player section `0x503603..0x503CA7` (gate P14).
///
/// Modes 7 and 8: the two [`Membership::Drop`]s, nothing else. Otherwise:
/// 1. the nearest road `0x4DF0C0` ([`RoadTable::nearest`], radius 20.0, lane type 0) → `[0xED557C + 4p]`;
/// 2. its lookup `0x4DF720`; false: done;
/// 3. the player's transform `0x665AF0`: when there is one, the carried forward = [`quaternion_forward`];
/// 4. the road's frame `0x4DC990` at the nearest `t` ([`crate::PathSpline::frame`]) and lane bounds `0x4DF3B0`;
/// 5. across = `((ac.z·dz + ac.y·dy) + dx·ac.x)` with `d` = the point - the frame's point, along =
///    `((dir.x·fx + dir.y·fy) + dir.z·fz)`; a negative across (`comiss`) is negated (`-0.0 - x`) and marks the side;
/// 6. with a physical object: its speed `sqrt((vx² + vz²) + vy²)` and the dot of the velocity with the road's
///    direction when `0 < t < 1` (`0x5038B9`), else with the forward, its absolute value;
/// 7. the lane select `0x502650` ([`lane_select`]); a lane: `[0xED563C + 4p]` = (parent ≠ 0) + 1;
/// 8. player 0, when a lane was found or the outside distance is below 20.0: `[esp+0x4C]` = 1 with no parent, else 2
///    at a speed of at least 4.0 (`jae`, so not for a NaN), else 1;
/// 9. the membership call ([`Membership::Make`] / [`Membership::Leave`]);
/// 10. players 0 and 1: the fill of list `p` from the road at `t` clamped into `[0.001, 0.999]` (a NaN passes), range
///     200.0, side = the lane's direction (0 with no lane).
pub fn player_roads(
    table: &mut RoadTable,
    src: &dyn RoadSource,
    active: &ActiveRoads,
    carry: &mut DriverCarry,
    f: &PlayerFrame,
) -> Result<PlayerRoads, String> {
    let mut out = PlayerRoads { mode: f.mode, road: 0, kind: 0, speed_along: 0.0, memberships: Vec::new(), fill: None };
    if f.mode == 7 || f.mode == 8 {
        out.memberships = vec![Membership::Drop { member: f.key }, Membership::Drop { member: f.vehicle }];
        return Ok(out);
    }
    let near = table.nearest(src, active, f.point, NEAR_RADIUS, 0)?;
    let (road, t) = (near.key, near.t);
    out.road = road;
    let Some(view) = table.lookup(src, road)? else { return Ok(out) };
    if let Some((_, q)) = src.transform(f.key) {
        carry.forward = quaternion_forward(q);
    }
    let path = src.path(view.path).ok_or_else(|| format!("0x50376B: road 0x{road:08X}'s path 0x{:08X} is gone after its lookup", view.path))?;
    let frame = path.frame(&view.entry.matrix, t)?;
    let (_, lo, hi) = lane_bounds(&view.lanes);
    let p = f.point;
    let (o, dir, ac) = (frame.point, frame.direction, frame.across);
    let (dx, dy, dz) = (sse::sub(p[0], o[0]), sse::sub(p[1], o[1]), sse::sub(p[2], o[2]));
    let across = sse::add(sse::add(sse::mul(ac[2], dz), sse::mul(ac[1], dy)), sse::mul(dx, ac[0]));
    let fw = carry.forward;
    let along = sse::add(sse::add(sse::mul(dir[0], fw[0]), sse::mul(dir[1], fw[1])), sse::mul(dir[2], fw[2]));
    let negative = 0.0 > across;
    let side = if negative { sse::sub(NEG_ZERO, across) } else { across };
    let mut speed = 0.0f32;
    if let Some(v) = f.velocity {
        speed = x87::st(x87::fsqrt(sse::add(sse::add(sse::mul(v[0], v[0]), sse::mul(v[2], v[2])), sse::mul(v[1], v[1]))));
        let dot = if t > 0.0 && ONE > t {
            sse::add(sse::add(sse::mul(dir[2], v[2]), sse::mul(dir[1], v[1])), sse::mul(dir[0], v[0]))
        } else {
            sse::add(sse::add(sse::mul(v[0], fw[0]), sse::mul(v[1], fw[1])), sse::mul(v[2], fw[2]))
        };
        out.speed_along = f32::from_bits(dot.to_bits() & 0x7FFF_FFFF);
    }
    let sel = lane_select(&view.lanes, &lo, &hi, side, negative, along);
    if sel.hit.is_some() {
        out.kind = u32::from(f.parent != 0) + 1;
    }
    if f.index == 0 && (sel.hit.is_some() || OUTSIDE_NEAR > sel.outside.unwrap_or(0.0)) {
        carry.word_4c = if f.parent != 0 && speed >= FAST { 2 } else { 1 };
    }
    let direction = match sel.hit {
        Some((lane, dr)) => {
            out.memberships.push(if f.riding {
                Membership::Make { member: f.vehicle, road, lane, t, side, kind: VEHICLE_KIND as u8, direction: dr }
            } else {
                let direction = if lane < 0 { 1 } else { -1 };
                Membership::Make { member: f.key, road, lane, t, side, kind: PEOPLE_KIND as u8, direction }
            });
            dr
        }
        None => {
            out.memberships.push(Membership::Leave { member: f.key });
            0
        }
    };
    if road != 0 && f.index < FILLED_LISTS {
        // f32::clamp tests `t < min` then `t > max`, the two `comiss`: a NaN passes.
        let tc = t.clamp(T_LOW, T_HIGH);
        out.fill = Some(RouteRequest { road, t: tc, range: FILL_RANGE, side: direction });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_identity_quaternion_faces_z() {
        assert_eq!(quaternion_forward([0.0, 0.0, 0.0, 1.0]), [0.0, 0.0, 1.0]);
    }

    #[test]
    fn the_carry_starts_at_z_and_word_4c_zero() {
        assert_eq!(DriverCarry::default(), DriverCarry { forward: [0.0, 0.0, 1.0], word_4c: 0 });
    }
}
