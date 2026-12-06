//! The ambient driver `FUN_00503020` (the population tick's call at `0x502629`), its own module because its body is
//! the caller of [`crate::roads`], [`crate::placer`] and [`crate::routes`] rather than part of any of them.
//!
//! [`ambient_driver`] is the whole function (gate P17): per player `p < [0x1175D8C]` the head `0x503073..0x503603`
//! ([`player_head`]: the vehicle the player rides or left, the `RtPopMembership` removals, the abandoned vehicle's kind
//! list 2, the physical object's velocity), then the per-player section `0x503603..0x503CA7` ([`player_roads`], gate
//! P14) and the `RtPopMembership` call it makes ([`Membership`], run by [`crate::PopMembership::apply`], gate P16);
//! then the tail `0x503CBE..0x503CE2`: [`level_word`] `0x503D90`, the heights `0x503CF0` ([`surface_height`]
//! `0x504880`), `0x505160` (`[0x245EEF8]` = `0x4CCE40` in every capture; [`turn_point`] `0x504C10` for each player in
//! mode 7 or 8) and `0x504910` ([`ring_point`] `0x5049B0`).
//!
//! What it reads from systems the population does not own comes through [`DriverSource`]: the `RuntimePhysicalLink`
//! owner, the driver lookup `0x5362E0`, the vehicle's mode `0x4F20D0`, the disposer word, `SceneObject` / `Label`
//! rows, the `PhysicsActor` / `PhysicsActorRagdoll` objects, the ground query `0x4423A0` and the waterline query
//! `0x480440`. What it hands to them comes back as [`DriverEvent`]s for the caller to log.

use mercs2_core::sine::sine;
use mercs2_core::x86::cvttss2si;
use mercs2_physics::hkp::ground::GroundAnswer;
use mercs2_physics::hkp::{sse, x87};

use crate::density::{MAX_PLAYERS, PEOPLE_KIND, VEHICLE_KIND};
use crate::membership::{MembershipEnv, MembershipEvent, PopMembership};
use crate::placer::{lane_bounds, lane_select};
use crate::regions::atan2;
use crate::roads::{x87_copy, ActiveRoads, RoadSource, RoadTable};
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

/// `[0xBBB99C]` = 0.5: the per-view block's midpoints and the rounding of the sine table's index.
const HALF: f32 = 0.5;
/// `[0xBEA9A8]` = 8192.0: the sine table's entries a turn.
const TABLE_TURN: f32 = 8192.0;
/// `[0xDCEC10]`, `[0xD69BA4]`, `[0xD2FA5C]` = 2π (`0x40C90FDB`, the same word in every capture; `.data` words that
/// `0x503020`'s callees only read).
const TAU: f32 = f32::from_bits(0x40C9_0FDB);
/// `[0xBBC7EC]` = 0.25: the ring's and the turn's angle step a frame (`0x504928`, `0x504F38`).
const QUARTER: f32 = 0.25;
/// `[0xBEB770]` = 0.349: the ring's swing about the view's heading (`0x504986`).
const RING_SWING: f32 = f32::from_bits(0x3EB2_B020);
/// `[0xBEB768]` = 0.5235: the turn's swing (`0x504FC0`).
const TURN_SWING: f32 = f32::from_bits(0x3F06_0418);
/// `[0xB984AC]` = 50.0: the ring's distance from the eye (`0x504B2D`) and its fill's range (`0x504BD2`).
const RING_DISTANCE: f32 = 50.0;
/// `[0xB9C174]` = 10.0: the height over the surface of the ring's and the turn's points (`0x504B74`, `0x504F0C`).
const OVER_SURFACE: f32 = 10.0;
/// `[0xB9B724]` = 40.0: the radius of the nearest road of the ring's and the turn's points (`0x504B6E`, `0x5050A4`).
const POINT_RADIUS: f32 = 40.0;
/// `[0xB92870]`, `[0xBEAD04]`, `[0xBEB76C]`, `[0xB984A8]`: the turn's four distances ahead (`0x504C1C..0x504C94`).
const TURN_DISTANCES: [f32; 4] = [100.0, 125.0, 175.0, 200.0];
/// `[0xB9C650]` = 1.5: the turn's lead on the stored velocity (`0x504E80`).
const VELOCITY_LEAD: f32 = 1.5;
/// `[0xBBB7B4]` = 2.5 and `[0xBEAC04]` = 180.0: the turn's distance from the height (`0x504E68`, `0x504E70`).
const HEIGHT_SCALE: f32 = 2.5;
const TURN_MAX: f32 = 180.0;
/// `[0xB9B690]` = 0.0: the turn's and its candidate's vertical step (`0x504EC5`, `0x505048`).
const ZERO: f32 = 0.0;
/// `[0xB984A8]` = 200.0: the turn's fill range (`0x505122`).
const TURN_RANGE: f32 = 200.0;
/// The words of the per-view block `0x17961DC + 0x114n` the ring and the turn read: `+0x00..+0x50`.
pub const VIEW_WORDS: usize = 21;
/// The ring's angles `[0x198D8FC + 4p]`: two words, then the turn's angle `[0x198D904]`.
pub const RING_ANGLES: usize = 2;

/// What the head reads of a physical object through its vtable: `+0xE0` (the kind; 1 sends the head to the object's
/// `PhysicsActorRagdoll` row) is [`DriverSource::physics_actor`]'s answer, `+0x4C` (the velocity) [`DriverSource::velocity`]'s.
pub trait DriverSource {
    /// The `RuntimePhysicalLink` owner of `key`: the probe of the attached-key index `0xDF9160` (`0x5030A4..0x503148`;
    /// `mercs2_core::RuntimePhysicalLinks::owner_of`), 0 for none.
    fn link_owner(&self, key: u32) -> Result<u32, String>;
    /// The driver lookup `0x5362E0` (`eax` = vehicle; `[0x245F464]` = `0x2466660` in every capture): the guid in the
    /// vehicle's driver seat, compared with the player at `0x5032B0`.
    fn driver(&self, vehicle: u32) -> Result<u32, String>;
    /// `0x4F20D0` (`eax` = vehicle; `[0x245F2BC]` = `0x2465370` in every capture, a walk of the vehicle's `Label`
    /// rows `0xDF8108` through `0x6499F0`): the mode the section stores at `[0xED558C + 4p]`.
    fn vehicle_mode(&self, vehicle: u32) -> Result<i32, String>;
    /// `[[0xED3B0C] + 4]` bit 1 (`test byte [eax+4], 2`, `0x503337` / `0x503401`): the disposer is on.
    fn disposer_on(&self) -> Result<bool, String>;
    /// The byte `+0x1A` of `key`'s `SceneObject` row (`0x5857E0` on `0x17C02D8`, `0x5033CE`), `None` for no row.
    fn scene_flags(&self, key: u32) -> Result<Option<u8>, String>;
    /// `0x649440(0xDF8108, 0xF956736B, key)` (`0x5033F3`): `key` has the `Label` "disposable".
    fn disposable(&self, key: u32) -> Result<bool, String>;
    /// `key`'s `PhysicsActor` object (`0x17BF8A0`'s row, `0x503520` / `0x503567`; its word non-zero): its kind
    /// (vtable `+0xE0`, `0x503589`); `None` for no row or a null object.
    fn physics_actor(&self, key: u32) -> Result<Option<u32>, String>;
    /// `key`'s `PhysicsActorRagdoll` row (`0x5857E0` on `0x17BF928`, `0x503597`) with a non-null object whose byte
    /// `+0x130` is set: the head takes that object instead of the actor.
    fn ragdoll_active(&self, key: u32) -> Result<bool, String>;
    /// The velocity (vtable `+0x4C(&out)`, `0x5035C5`) of `key`'s actor, or of its ragdoll object when `ragdoll`.
    fn velocity(&self, key: u32, ragdoll: bool) -> Result<[f32; 3], String>;
    /// The ground query `FUN_004423A0(x, z, &h, &n)` (`mercs2_physics::hkp::ground::ground_query`); the driver reads
    /// only `h`, which a miss writes too (+0.0).
    fn ground(&self, x: f32, z: f32) -> Result<GroundAnswer, String>;
    /// The waterline query `FUN_00480440(point, &h, flag)` (`mercs2_water::Waterline::query_480440`; `ret 4`).
    fn water(&self, point: [f32; 3], flag: u8) -> Result<(bool, Option<f32>), String>;
}

/// The driver's words that live across frames.
#[derive(Clone, Debug, PartialEq)]
pub struct DriverState {
    /// `[0x198D8EC + 4p]`: the vehicle the player was last taken as riding, 0 for none.
    pub vehicles: [u32; MAX_PLAYERS],
    /// `[0xED558C + 4p]`: the section's mode (a passenger's keeps its last value).
    pub mode: [i32; MAX_PLAYERS],
    /// `[0xED557C + 4p]`: the nearest road.
    pub road: [u32; MAX_PLAYERS],
    /// `[0xED563C + 4p]`.
    pub kind: [u32; MAX_PLAYERS],
    /// `[0xED562C + 4p]`.
    pub speed_along: [f32; MAX_PLAYERS],
    /// `[0x1796584 + 12p]`: the velocity the head read (`0x5035EB`; kept when the player has no physical object).
    pub velocity: [[f32; 3]; MAX_PLAYERS],
    /// `[0xED5620 + 4i]`: the height over the surface of position `i` (`0x503D66`).
    pub heights: [f32; MAX_PLAYERS],
    /// `[0x1175D84]` / `[0x1175D88]`: the largest and the smallest of those heights (`0x503D7B`, `0x503D83`).
    pub height_max: f32,
    pub height_min: f32,
    /// `[0xED27B8]`: [`level_word`]'s answer.
    pub level: u32,
    /// `[0x198D8FC + 4p]`: the ring's angles.
    pub ring_angle: [f32; RING_ANGLES],
    /// `[0x198D904]`: the turn's angle (one for all players).
    pub turn_angle: f32,
    /// `[0x198D908]`: the turn's distance index.
    pub turn_index: i32,
}

impl Default for DriverState {
    /// The loader's zero fill (the words lie past `.data`'s raw size; INFERRED for the ones not scanned).
    fn default() -> Self {
        DriverState {
            vehicles: [0; MAX_PLAYERS],
            mode: [0; MAX_PLAYERS],
            road: [0; MAX_PLAYERS],
            kind: [0; MAX_PLAYERS],
            speed_along: [0.0; MAX_PLAYERS],
            velocity: [[0.0; 3]; MAX_PLAYERS],
            heights: [0.0; MAX_PLAYERS],
            height_max: 0.0,
            height_min: 0.0,
            level: 0,
            ring_angle: [0.0; RING_ANGLES],
            turn_angle: 0.0,
            turn_index: 0,
        }
    }
}

/// What `0x503E20` (the tick's `0x5025CC`) leaves for the driver.
#[derive(Clone, Debug, PartialEq)]
pub struct DriverInputs {
    /// `[0x1175D8C]`: the players with a transform (the head's and the ring's count).
    pub players: usize,
    /// `[0x1175D80]`: the joined players (the heights' and the turn's count).
    pub views: usize,
    /// `[0xED564C + 4p]`: the players' guids.
    pub keys: [u32; MAX_PLAYERS],
    /// `0x1796554 + 12p` (array B): their positions (`0x503F24`, `0x503F5A..0x503F64`).
    pub positions: [[f32; 3]; MAX_PLAYERS],
    /// `0x1796530 + 12n` (array A): the eyes.
    pub eyes: [[f32; 3]; MAX_PLAYERS],
    /// The per-view block `0x17961DC + 0x114n`, words `+0x00..+0x50` (written by `0x504400` / `0x856ED0`, not ported).
    pub view_blocks: [[f32; VIEW_WORDS]; MAX_PLAYERS],
}

/// What a frame of the driver writes outside its [`DriverState`], in the exe's order: the route lists, the look-ahead,
/// and what it hands to systems the population does not own (the caller logs those).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DriverEvent {
    /// Route list `L`'s count set to 0 (`0x50308E` list p + 2, `0x5030D2` list p, before a fill `0x504BE9`, `0x505139`).
    Clear(usize),
    /// The route list fill `0x4DFCC0` of list `L` ([`crate::fill_route`]).
    Fill(usize, RouteRequest),
    /// `0x504C10`'s look-ahead `0x179650C + 12p` (`0x504F1A..0x504F40`), with its flag `[0xED5598 + 4p]` = 1 (`0x504F53`).
    Turned { player: usize, look_ahead: [f32; 3] },
    /// The `RtPopMembership` consumer's notifies and `RtPathMember` calls.
    Membership(MembershipEvent),
    /// `0x4E6270` (`esi` = `[0xED3B0C] + 0xE10`, `edi` = the vehicle, `0x503343`): a vehicle the player now drives,
    /// handed to the disposer (unported).
    DisposerRemove { vehicle: u32 },
    /// `0x4E6110` (`ecx` = the vehicle, `eax` = &(0, 0, 0, 5.0), stack `[0xED3B0C] + 0xE10`, 0; `0x503469`): the
    /// vehicle the player left, handed to the disposer (unported).
    DisposerAdd { vehicle: u32 },
    /// `0x50346E..0x5034C2`: the vehicle the player left loses its `InitialVelocity` row (map `0x17BC010`: the
    /// probe and `0x64A0D0`, `[0x17BC040]` + 1, with `[0xCFB58A]` set `0x6656D0(vehicle)` with the type
    /// `[0x17BBFFC]`); the component is not ported.
    InitialVelocityRemove { vehicle: u32, notified: bool },
}

/// What a frame of the driver produced besides its state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DriverFrame {
    pub events: Vec<DriverEvent>,
}

/// The population's state and the sources the driver reads.
pub struct DriverWorld<'a> {
    pub roads: &'a mut RoadTable,
    pub road_src: &'a dyn RoadSource,
    pub active: &'a ActiveRoads,
    pub members: &'a mut PopMembership,
    pub src: &'a dyn DriverSource,
    /// `[0xDFBD77]`: a network client.
    pub is_client: bool,
    /// `[0xCFB58A]`: the ECS notifies run.
    pub notify: bool,
}

impl DriverWorld<'_> {
    /// A membership removal of `member` when it has a row ([`Membership::Drop`]: the head's `0x5031C5`, `0x503261`,
    /// `0x5032CC`, `0x50338A`; the row test then `0x5006A0`, `0x506030`, the map's remove and `0x6656D0`).
    fn drop_member(&mut self, member: u32, frame: &mut DriverFrame) -> Result<(), String> {
        self.apply(&Membership::Drop { member }, frame)
    }

    fn apply(&mut self, m: &Membership, frame: &mut DriverFrame) -> Result<(), String> {
        let mut out = Vec::new();
        let mut env = MembershipEnv { roads: &mut *self.roads, src: self.road_src, is_client: self.is_client, notify: self.notify };
        self.members.apply(&mut env, m, &mut out)?;
        frame.events.extend(out.into_iter().map(DriverEvent::Membership));
        Ok(())
    }
}

/// `FUN_00504880` (`eax` = &point; returns `xmm0`): the height of the surface under `point`. The ground query at
/// (x, z) (`fld` / `fstp` copies); the waterline query `0x480440` with flag 0 at (x, ground, z); a wet answer above the
/// ground (`comiss; ja`, so not a NaN) is the answer, else the ground's (also when the query answers false).
pub fn surface_height(src: &dyn DriverSource, p: [f32; 3]) -> Result<f32, String> {
    let g = src.ground(x87_copy(p[0]), x87_copy(p[2]))?;
    let (wet, h) = src.water([p[0], g.h, p[2]], 0)?;
    if !wet {
        return Ok(g.h);
    }
    let w = h.ok_or("0x5048F1: the waterline query answered true without its height")?;
    Ok(if w > g.h { w } else { g.h })
}

/// `FUN_004F20D0` = `[0x245F2BC]` = `FUN_02465370` (gate P23) over the `Label` values its iterator `0x6499F0(0xDF8108,
/// 1, 1)` / `0x649A80` hands it in order (the vehicle's own rows, then its template's): `0x45847B03` → 6, `0x6EF7DE1B`
/// → 8, `0x800DC82E` → 7, `0x9CDBD62D` → 3, `0x655C39E6` → 4 (the VM helper `0x1A54030` with descriptor `0x2457960`
/// entered at `0x2465558`, P23: 4 whatever mode was taken before, under both cpuid sets), each at once;
/// `0x2B8D1FDF` → 1 when nothing was taken yet, `0xC686AE99` → 5, `0xCE27C791` → 2 unless 5 was taken (the walk goes
/// on); the end: what was taken (0 for none). With the number of labels read.
pub fn label_mode(labels: &[u32]) -> (i32, usize) {
    let mut taken = 0;
    for (i, &label) in labels.iter().enumerate() {
        match label {
            0x4584_7B03 => return (6, i + 1),
            0x6EF7_DE1B => return (8, i + 1),
            0x800D_C82E => return (7, i + 1),
            0x9CDB_D62D => return (3, i + 1),
            0x655C_39E6 => return (4, i + 1),
            0x2B8D_1FDF if taken == 0 => taken = 1,
            0xC686_AE99 => taken = 5,
            0xCE27_C791 if taken != 5 => taken = 2,
            _ => {}
        }
    }
    (taken, labels.len())
}

/// `FUN_00503D90` (`eax` = the mode of player 0 when the head took it as driving, else 0; stdcall `[esp+0x4C]`):
/// `[0xED27B8]`. Modes 3 and 5: 1; 6: 2; 7 and 8: 0; others (4 and outside 3..8, the jump table `0x503E00`): by the
/// word, 1: 4, 2: 5, else 3.
pub fn level_word(mode: i32, word_4c: i32) -> u32 {
    match mode.wrapping_sub(3) as u32 {
        0 | 2 => 1,
        3 => 2,
        4 | 5 => 0,
        _ => match word_4c {
            1 => 4,
            2 => 5,
            _ => 3,
        },
    }
}

/// The sine table's entry 0x800 before `index` negated (`-0.0 - [0xCF2900 + 4((i - 0x800) & 0x1FFF)]`): the cosine.
fn cosine(index: i32) -> f32 {
    sse::sub(NEG_ZERO, sine(index.wrapping_sub(0x800) as u32))
}

/// The heading of a view block's two midpoints (`0x5049EC..0x504A91`, `0x504C48..0x504D8B`): `y = -0.0 - dx`; 0 when
/// `dz` and `y` both equal 0 (`ucomiss`, `lahf; test ah, 0x44`: a NaN calls it), else `atan2(y, dz)`.
pub(crate) fn view_heading(dx: f32, dz: f32) -> f32 {
    let y = sse::sub(NEG_ZERO, dx);
    if dz == 0.0 && y == 0.0 {
        0.0
    } else {
        atan2(y, dz)
    }
}

/// `w + (to - w) · 0.5` (`subss`, `mulss`, `addss` in that order).
pub(crate) fn mid(w: f32, to: f32) -> f32 {
    sse::add(w, sse::mul(sse::sub(to, w), HALF))
}

/// `FUN_005049B0` (`eax` = p, stdcall the swing angle `f`; `0x504996`): the ring point 50 m from the eye along the
/// view's heading turned by `f`, its nearest road and, when that is a new road, the fill of route list p + 2.
/// 1. The view block's midpoints `a = +0x38 → +0x50`, `b = +0x30 → +0x48`, `c = +0x08 → +0x20`, `d = +0x00 → +0x18`;
///    the heading of `(b - d, a - c)` (`atan2(-0 - (b - d), a - c)`, 0 when both are 0);
/// 2. `k = 8192 / 2π`; `e1 = cvtt(0.5 - k·heading)`, `e2 = cvtt(k·f + 0.5)`; with `s`/`c` the table's sine / cosine,
///    the direction `(s1·c2 - c1·s2, c1·c2 + s2·s1)` times 50.0 added to the eye's x and z (`0x504AFA..0x504B63`);
/// 3. y = [`surface_height`] + 10.0; the nearest road `0x4DF0C0` within 40.0 of lane type 0;
/// 4. the road equal to `[0xED557C + 4p]`, or 0, or its lookup `0x4DF720` false: nothing; else list p + 2 cleared and
///    filled from the road at the nearest `t` (an x87 copy), range 50.0, side 1.
pub fn ring_point(st: &DriverState, inp: &DriverInputs, p: usize, f: f32, w: &mut DriverWorld, frame: &mut DriverFrame) -> Result<(), String> {
    let r = &inp.view_blocks[p];
    let rw = |o: usize| r[o / 4];
    let q = inp.eyes[p];
    let a = mid(rw(0x38), rw(0x50));
    let b = mid(rw(0x30), rw(0x48));
    let c = mid(rw(0x08), rw(0x20));
    let d = mid(rw(0x00), rw(0x18));
    let heading = view_heading(sse::sub(b, d), sse::sub(a, c));
    let k = sse::div(TABLE_TURN, TAU);
    let e1 = cvttss2si(sse::sub(HALF, sse::mul(k, heading)));
    let e2 = cvttss2si(sse::add(sse::mul(k, f), HALF));
    let (s1, c1) = (sine(e1 as u32), cosine(e1));
    let (s2, c2) = (sine(e2 as u32), cosine(e2));
    let ux = sse::sub(sse::mul(s1, c2), sse::mul(c1, s2));
    let uz = sse::add(sse::mul(c1, c2), sse::mul(s2, s1));
    let x = sse::add(sse::mul(ux, RING_DISTANCE), q[0]);
    let z = sse::add(q[2], sse::mul(uz, RING_DISTANCE));
    let h = surface_height(w.src, [x, q[1], z])?;
    let pt = [x, sse::add(h, OVER_SURFACE), z];
    let near = w.roads.nearest(w.road_src, w.active, pt, POINT_RADIUS, 0)?;
    if near.key == st.road[p] || near.key == 0 {
        return Ok(());
    }
    if w.roads.lookup(w.road_src, near.key)?.is_none() {
        return Ok(());
    }
    frame.events.push(DriverEvent::Clear(p + 2));
    frame.events.push(DriverEvent::Fill(p + 2, RouteRequest { road: near.key, t: x87_copy(near.t), range: RING_DISTANCE, side: 1 }));
    Ok(())
}

/// `FUN_00504C10` (`eax` = p; entered from `0x4CCE40` for a player in mode 7 or 8): the look-ahead of a player who is
/// turning, and the fill of route list p.
/// 1. The view block's midpoints `p0..p2 = +0x30..+0x38 → +0x48..+0x50`, `q0..q2 = +0x00..+0x08 → +0x18..+0x20`,
///    `d = p - q`; `e = cvtt(0.5 - k·heading(d0, d2))`, `s` / `c` its sine and cosine;
/// 2. the distance `min(((1 - |d1 / |d||) · height) · 2.5, 180)` with `height` = `[0xED5620 + 4p]` (`|d|` the x87
///    root of `((d2² + d1²) + d0²)`; 0 for `|d1 / |d||` when the root is 0; `comiss; ja` keeps it below 180, a NaN
///    gives 180);
/// 3. the point `eye + (s·dist, 0·dist, c·dist) + 1.5 · [0x1796584 + 12p]`; its y = [`surface_height`] + 10.0 is the
///    look-ahead `0x179650C + 12p` (x, z the point's), and the flag `[0xED5598 + 4p]` = 1;
/// 4. the turn's angle `[0x198D904]` + 0.25 (less 2π past 2π); `i1 = cvtt(k·angle + 0.5)`, `i2 = cvtt((sine(i1) ·
///    0.5235) · k + 0.5)`; the index `[0x198D908]` steps 0..3 (`cmp 3; jl`, else 0) and picks the distance 100 / 125 /
///    175 / 200; the candidate `eye + (c3·s - c·s3, 0, c·c3 + s3·s) · distance` with its y the ground's `h` (`0x4423A0`,
///    its answer not tested);
/// 5. the nearest road within 40.0 of lane type 0; none, or its lookup false: nothing; else list p cleared and filled
///    from the road at its `t`, range 200.0, side 1.
pub fn turn_point(st: &mut DriverState, inp: &DriverInputs, p: usize, w: &mut DriverWorld, frame: &mut DriverFrame) -> Result<(), String> {
    let r = &inp.view_blocks[p];
    let rw = |o: usize| r[o / 4];
    let q = inp.eyes[p];
    let d0 = sse::sub(mid(rw(0x30), rw(0x48)), mid(rw(0x00), rw(0x18)));
    let d1 = sse::sub(mid(rw(0x34), rw(0x4C)), mid(rw(0x04), rw(0x1C)));
    let d2 = sse::sub(mid(rw(0x38), rw(0x50)), mid(rw(0x08), rw(0x20)));
    let heading = view_heading(d0, d2);
    let k = sse::div(TABLE_TURN, TAU);
    let e = cvttss2si(sse::sub(HALF, sse::mul(k, heading)));
    let (s, c) = (sine(e as u32), cosine(e));
    let len2 = sse::add(sse::add(sse::mul(d2, d2), sse::mul(d1, d1)), sse::mul(d0, d0));
    let root = x87::fsqrt(len2);
    let ratio = if root == 0.0 { 0.0 } else { sse::mul(sse::div(ONE, x87::st(root)), d1) };
    let ratio = f32::from_bits(ratio.to_bits() & 0x7FFF_FFFF);
    let reach = sse::mul(sse::mul(sse::sub(ONE, ratio), st.heights[p]), HEIGHT_SCALE);
    let reach = if TURN_MAX > reach { reach } else { TURN_MAX };
    let v = st.velocity[p];
    let lead = [sse::mul(v[0], VELOCITY_LEAD), sse::mul(v[1], VELOCITY_LEAD), sse::mul(v[2], VELOCITY_LEAD)];
    let x = sse::add(sse::add(sse::mul(s, reach), q[0]), lead[0]);
    let y = sse::add(sse::add(q[1], sse::mul(reach, ZERO)), lead[1]);
    let z = sse::add(sse::add(q[2], sse::mul(c, reach)), lead[2]);
    let h = surface_height(w.src, [x, y, z])?;
    frame.events.push(DriverEvent::Turned { player: p, look_ahead: [x, sse::add(h, OVER_SURFACE), z] });
    let mut angle = sse::add(st.turn_angle, QUARTER);
    st.turn_angle = angle;
    if angle > TAU {
        angle = sse::sub(angle, TAU);
        st.turn_angle = angle;
    }
    let i1 = cvttss2si(sse::add(sse::mul(k, angle), HALF));
    let i2 = cvttss2si(sse::add(sse::mul(sse::mul(sine(i1 as u32), TURN_SWING), k), HALF));
    let (s3, c3) = (sine(i2 as u32), cosine(i2));
    let ux = sse::sub(sse::mul(c3, s), sse::mul(c, s3));
    let uz = sse::add(sse::mul(c, c3), sse::mul(s3, s));
    let idx = if st.turn_index < 3 { st.turn_index + 1 } else { 0 };
    let dist = *usize::try_from(idx)
        .ok()
        .and_then(|i| TURN_DISTANCES.get(i))
        .ok_or_else(|| format!("0x505032: the turn index {idx} reads past the four distances"))?;
    st.turn_index = idx;
    let cx = sse::add(sse::mul(ux, dist), q[0]);
    let cz = sse::add(sse::mul(uz, dist), q[2]);
    let g = w.src.ground(x87_copy(cx), x87_copy(cz))?;
    let near = w.roads.nearest(w.road_src, w.active, [cx, g.h, cz], POINT_RADIUS, 0)?;
    if near.key == 0 || w.roads.lookup(w.road_src, near.key)?.is_none() {
        return Ok(());
    }
    frame.events.push(DriverEvent::Clear(p));
    frame.events.push(DriverEvent::Fill(p, RouteRequest { road: near.key, t: x87_copy(near.t), range: TURN_RANGE, side: 1 }));
    Ok(())
}

/// The head of `FUN_00503020` for player `p` (`0x503073..0x503603`); `None` when the player rides a vehicle someone
/// else drives (`0x5032B2`), which skips the section (`0x503305`):
/// 1. list p + 2's and list p's counts 0; `[0xED557C]`, `[0xED563C]`, `[0xED562C]` of p 0;
/// 2. the player's `RuntimePhysicalLink` owner ([`DriverSource::link_owner`]). With one (the player sits in it):
///    the player's `RtPopMembership` row removed; a vehicle `[0x198D8EC + 4p]` other than the owner removed and the
///    word 0; the owner's driver ([`DriverSource::driver`]) other than the player: the player's row removed again (when
///    it has one) and the section skipped; else riding, the word = the owner and, when it changed, the owner off the
///    kind lists (`0x5006A0`) and handed to the disposer when it is on; the mode `0x4F20D0` (player 0's to the tail);
///    the object is the owner;
/// 3. without one: a vehicle in the word (the player left it) loses its row, goes to the disposer (a `SceneObject` row
///    whose `+0x1A` bit 2 is clear or that is labelled "disposable", the disposer on), loses its `InitialVelocity` row
///    and joins kind list 2 (`0x5001E0` on `0x17648D8`); the word 0. The object is the player, the mode 0;
/// 4. the object's velocity ([`DriverSource::physics_actor`]: a kind-1 actor with an active ragdoll answers the
///    ragdoll's) into `[0x1796584 + 12p]` and the frame.
pub fn player_head(st: &mut DriverState, inp: &DriverInputs, p: usize, word_58: &mut i32, w: &mut DriverWorld, frame: &mut DriverFrame) -> Result<Option<PlayerFrame>, String> {
    let key = inp.keys[p];
    frame.events.push(DriverEvent::Clear(p + 2));
    frame.events.push(DriverEvent::Clear(p));
    st.road[p] = 0;
    st.kind[p] = 0;
    st.speed_along[p] = 0.0;
    let point = inp.positions[p];
    let parent = w.src.link_owner(key)?;
    let (object, mode, riding);
    if parent != 0 {
        w.drop_member(key, frame)?;
        let changed = st.vehicles[p] != parent;
        if changed {
            w.drop_member(st.vehicles[p], frame)?;
            st.vehicles[p] = 0;
        }
        if w.src.driver(parent)? != key {
            w.drop_member(key, frame)?;
            return Ok(None);
        }
        riding = true;
        st.vehicles[p] = parent;
        if changed {
            w.members.remove_kinds(parent)?;
            if w.src.disposer_on()? {
                frame.events.push(DriverEvent::DisposerRemove { vehicle: parent });
            }
        }
        mode = w.src.vehicle_mode(parent)?;
        if p == 0 {
            *word_58 = mode;
        }
        object = parent;
    } else {
        let left = st.vehicles[p];
        if left != 0 {
            w.drop_member(left, frame)?;
            if let Some(flags) = w.src.scene_flags(left)? {
                if (flags & 4 == 0 || w.src.disposable(left)?) && w.src.disposer_on()? {
                    frame.events.push(DriverEvent::DisposerAdd { vehicle: left });
                }
            }
            frame.events.push(DriverEvent::InitialVelocityRemove { vehicle: left, notified: w.notify });
            w.members.lists[2].add(left, w.is_client)?;
            st.vehicles[p] = 0;
        }
        riding = false;
        mode = 0;
        object = key;
    }
    let velocity = match w.src.physics_actor(object)? {
        None => None,
        Some(kind) => {
            let ragdoll = kind == 1 && w.src.ragdoll_active(object)?;
            let v = w.src.velocity(object, ragdoll)?;
            st.velocity[p] = v;
            Some(v)
        }
    };
    Ok(Some(PlayerFrame { index: p, mode, key, vehicle: st.vehicles[p], riding, parent, velocity, point }))
}

/// `FUN_00503020` whole (gate P17): the carry (forward (0, 0, 1), `[esp+0x4C]` 0, `[esp+0x58]` 0); per player `p <
/// [0x1175D8C]` [`player_head`], then [`player_roads`] with its `RtPopMembership` call and the fill of list p; then the
/// tail: `[0xED27B8]` = [`level_word`]; `0x503CF0`: for `i < [0x1175D80]` the height of position i over
/// [`surface_height`] (`y - h`) into `[0xED5620 + 4i]`, their largest and smallest (player 0's both, then `comiss`, so a
/// NaN replaces neither) into `[0x1175D84]` / `[0x1175D88]`; `0x505160` → `0x4CCE40`: for `p < [0x1175D80]` in mode 7
/// or 8 [`turn_point`]; `0x504910`: for `p < [0x1175D8C]` the ring's angle + 0.25 (less 2π past 2π), the swing
/// `sine(cvtt(k·angle + 0.5)) · 0.349`, [`ring_point`].
pub fn ambient_driver(st: &mut DriverState, inp: &DriverInputs, w: &mut DriverWorld) -> Result<DriverFrame, String> {
    if inp.players > MAX_PLAYERS || inp.views > MAX_PLAYERS {
        return Err(format!(
            "0x503073 / 0x503D11: {} players and {} views overrun the three-slot arrays 0xED564C / 0x1796554",
            inp.players, inp.views
        ));
    }
    let mut frame = DriverFrame::default();
    let mut carry = DriverCarry::default();
    let mut word_58 = 0i32;
    for p in 0..inp.players {
        let Some(f) = player_head(st, inp, p, &mut word_58, w, &mut frame)? else { continue };
        let out = player_roads(w.roads, w.road_src, w.active, &mut carry, &f)?;
        st.mode[p] = out.mode;
        st.road[p] = out.road;
        st.kind[p] = out.kind;
        st.speed_along[p] = out.speed_along;
        for m in &out.memberships {
            w.apply(m, &mut frame)?;
        }
        if let Some(req) = out.fill {
            frame.events.push(DriverEvent::Fill(p, req));
        }
    }
    st.level = level_word(word_58, carry.word_4c);
    let (mut max, mut min) = (0.0f32, 0.0f32);
    for i in 0..inp.views {
        let pos = inp.positions[i];
        let d = sse::sub(pos[1], surface_height(w.src, pos)?);
        if i == 0 {
            (max, min) = (d, d);
        } else {
            if d > max {
                max = d;
            }
            if min > d {
                min = d;
            }
        }
        st.heights[i] = d;
    }
    st.height_max = max;
    st.height_min = min;
    for p in 0..inp.views {
        if st.mode[p] == 7 || st.mode[p] == 8 {
            turn_point(st, inp, p, w, &mut frame)?;
        }
    }
    for p in 0..inp.players {
        let slot = st.ring_angle.get_mut(p).ok_or_else(|| format!("0x50491F: player {p}'s ring angle is 0x198D904, the turn's"))?;
        let mut angle = sse::add(*slot, QUARTER);
        *slot = angle;
        if angle > TAU {
            angle = sse::sub(angle, TAU);
            *slot = angle;
        }
        let k = sse::div(TABLE_TURN, TAU);
        let swing = sse::mul(sine(cvttss2si(sse::add(sse::mul(k, angle), HALF)) as u32), RING_SWING);
        ring_point(st, inp, p, swing, w, &mut frame)?;
    }
    Ok(frame)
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

    /// The jump table `0x503E00` (modes 3..8: `0x503DAC`, `0x503DC6`, `0x503DAC`, `0x503DB9`, `0x503D9F`, `0x503D9F`)
    /// and the word's arm `0x503DC6`.
    #[test]
    fn the_level_word_follows_the_jump_table() {
        let modes = [3, 4, 5, 6, 7, 8];
        assert_eq!(modes.map(|m| level_word(m, 0)), [1, 3, 1, 2, 0, 0]);
        assert_eq!(modes.map(|m| level_word(m, 2)), [1, 5, 1, 2, 0, 0]);
        assert_eq!([-1, 0, 2, 9, i32::MIN].map(|m| [0, 1, 2, 3, -1].map(|w| level_word(m, w))), [[3, 4, 5, 3, 3]; 5]);
    }
}
