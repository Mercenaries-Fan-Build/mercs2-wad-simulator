//! The winch owner (vtable `0xBAA1D8`, `PgPhysicsActorWinch`, pool `0x17BF8D8` by the guid of the helicopter that has a
//! `Winch` record): its state `+0x140`, the cable's segment count `+0x50` and the part of a segment `+0x16C`, the cargo
//! `+0x170`, the time without cargo `+0x168`; its command handler (vtable `+0x134`, `0x445830`), its per-frame update
//! (vtable `+4`, `0x442C50`: the state's arm, the length change `0x445710`, the cargo's release tests), its attach
//! (`0x443100` → `0x4432F0`) and its detach (`0x443450`).
//!
//! Here too: the cable's build `0x4436B0`, rebuild `0x443FF0` and reel `0x444700`, the placement `0x443F40` and the
//! force arms of `0x442C50`, run on the world through [`WinchCable`]; the cable's bodies and the rebuild's chain data
//! and limits.

use mercs2_formats::heli_physics::WinchRecord;
use mercs2_physics::hkp::body::{construct, set_center_of_mass, BodyShape, BuiltBody, Cinfo};
use mercs2_physics::hkp::chain::BallSocketChain;
use mercs2_physics::hkp::inertia::{shape_mass_properties, MassShape};
use mercs2_physics::hkp::joint::RagdollLimits;
use mercs2_physics::hkp::shape::{CapsuleShape, Convex, SphereShape};
use mercs2_physics::hkp::Motion;

/// The states of `+0x140`, as `Object.SetWinchState` (`0x5D2350`) names them (the hashes it compares, in index order).
pub mod state {
    pub const RETRACTED: u32 = 0;
    pub const DEPLOYED: u32 = 1;
    pub const DEPLOYING: u32 = 2;
    pub const RETRACTING: u32 = 3;
    /// `pandemic_hash_m2` of "retracted", "deployed", "deploying", "retracting" (`0x5D23BA`–`0x5D23D2`).
    pub const NAME_HASHES: [u32; 4] = [0xA62D_3A27, 0x07D7_44CF, 0x0A76_5168, 0xBB52_2D10];
    /// What `Object.GetWinchState` (`0x5D2250`) answers for each.
    pub const NAMES: [&str; 4] = ["retracted", "deployed", "deploying", "retracting"];
}

/// The two records of the helicopter ring the handler `0x445830` takes.
pub mod msg {
    /// The `SecondarySwitch` press (`0x44584E`): deploy, release the cargo, or retract.
    pub const SECONDARY_SWITCH: u32 = 0xB422_F25E;
    /// `0x445843`: a payload over 0 retracts a deployed or deploying cable.
    pub const RETRACT: u32 = 0xA4E4_316F;
}

/// The sounds the handler posts (`0x423AC0` with `{0, owner, 7, 0, -1.0, 0x27DE7135, sound, 0x27DE7135}`).
pub mod sound {
    /// Deploy or retract (`0x44593A`, `0x4459AF`).
    pub const TOGGLE: u32 = 0x95C1_0CD5;
    /// The cargo let go (`0x4458D5`).
    pub const RELEASE: u32 = 0x9B54_30D6;
}

/// `0xBEB504`: segments per metre of `Length` and of the autodrop length.
const SEGMENTS_PER_METRE: f32 = 6.25;
/// `0xDFDCCC` (the owner's `+0x150`, `0x44293D`): half a segment's length (read 0.08 in the flying-winch capture too).
const HALF_SEGMENT: f32 = 0.08;
/// `0xDFDB60`: metres a second the cable pays out while deploying (6.0 in the flying-winch capture).
const DEPLOY_SPEED: f32 = 6.0;
/// `0xBA8990`: metres a second it is taken in while retracting.
const RETRACT_SPEED: f32 = 3.0;
/// `0x442960`, `0x44298E`: the least segment counts of the cable and of the autodrop.
const MIN_SEGMENTS: i32 = 7;
const MIN_AUTODROP: i32 = 4;
/// `0x4432F0`: a cargo is hung only from a cable of this many segments or more (`cmp [ebp+0x50], 7`).
const HANG_SEGMENTS: i32 = 7;
/// `0xB9B688`: the cargo's top is this far under the cable's end when `Object.AttachCargoToWinch` places it (`0x5D212C`).
pub const HANG_GAP: f32 = 0.3;

/// What the winch did that others hear of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WinchEvent {
    /// A sound posted for the helicopter (`0x423AC0`).
    Sound { owner: u32, sound: u32 },
    /// `0x4463E0`: `Event.ObjectWinched` with `{owner, cargo, kind}`, kind 1 the attach (`0x443437`), 2 the detach
    /// (`0x443490`).
    Winched { owner: u32, cargo: u32, kind: u32 },
}

/// Why a cargo is not hung (`0x44310C`, `0x4432F0`): each gate returns without an attach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachRefused {
    /// `+0x140` is neither deployed nor deploying (`0x443116`).
    NotDeployed,
    /// The cargo has no physics owner, carries the refused `ConnectPoint` type, answers no to `+0xC0`, or has no first
    /// link with a body (`0x443141`–`0x4431A8`).
    NoCargo,
    /// The cable has fewer than 7 segments (`0x44331B`).
    ShortCable,
}

/// The helicopter's physics owner (`0x432740(+0x10)`) as the winch reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeliOwner {
    /// `+0x16`, its system group.
    pub group: u16,
    /// Vtable `+0x4C` (`0x430400`): its first link's body's linear velocity.
    pub velocity: [f32; 3],
    /// Vtable `+0xF4` answers a link (`0x42C040`).
    pub has_link: bool,
    /// `0x442C89`–`0x442CBF`: `+0x15` clear, a first link, and that link's `+0x50` not over 0.0.
    pub flying: bool,
}

/// What the attach `0x443100` finds of the cargo before it hangs it (`0x4432F0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CargoHold {
    /// The hang matrix (`0x443620` and the `ConnectPoint` walk, else `0x4450B0`).
    pub hang: [[f32; 4]; 4],
    /// The first link's serial `+0x60` (`+0x174`).
    pub serial: u32,
    /// The cargo owner's `+0x16`.
    pub group: u16,
}

/// What the rebuild `0x443FF0` makes in the world.
#[derive(Clone, Debug, PartialEq)]
pub struct Rebuild {
    pub chain: BallSocketChain,
    /// The limits between the cargo and the hook, when the cargo's body is found (`0x444121`).
    pub limits: Option<RagdollLimits>,
    pub hook_com: [f32; 3],
    /// The segments' inertia mass.
    pub inertia_mass: f32,
}

/// A cable link's body as `0x445F30` reads it: the three axis rows (`+0xE0`, `+0xF0`, `+0x100`, x y z each) and its place
/// (`+0x110`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinkFrame {
    pub axes: [[f32; 3]; 3],
    pub place: [f32; 3],
}

/// A winch's cable record `{+0 count, +4 points}` (`+0x208` and 8 further bytes of the owner): the cable's points as
/// [`Winch::snapshot`] (`0x445F30`) lists them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CableSnapshot {
    /// `+0`: the points in use.
    pub count: u32,
    /// `+4`: the block, `max_segments + 1` points long once allocated.
    pub points: Vec<[f32; 3]>,
}

/// The world the winch owner's cable is in (the engine's Havok world).
pub trait WinchCable {
    /// `0x432740(+0x10)`: the helicopter's physics owner; `None` when there is none or it is of kind 9.
    fn helicopter(&mut self) -> Option<HeliOwner>;
    /// `0x445D40`: `local` (`+0x1D0`) in the world by the helicopter's first link's body.
    fn to_world(&self, local: [f32; 3]) -> [f32; 3];
    /// `0x4352B0(0x42740E1B)` found and `0x441810` true: the hook model's (`+0x2C`, `+0x20`).
    fn hook_model(&mut self) -> Result<Option<(f32, f32)>, String>;
    /// The room ray `0x4159B0` (mask `0x23363DA`, the helicopter ignored): a hit.
    fn room_blocked(&mut self, from: [f32; 3], to: [f32; 3]) -> Result<bool, String>;
    /// `0x443A3C`–`0x443CAE`: the hook from its model at `place`; false when `0x415FF0` gives the model no data.
    fn add_hook(&mut self, w: &Winch, place: [f32; 4], filter: u32) -> Result<bool, String>;
    /// `0x443D7D`–`0x443E54`: a segment at `place`.
    fn add_segment(&mut self, w: &Winch, place: [f32; 4], filter: u32) -> Result<(), String>;
    /// `0x443CC7`–`0x443D7B`, then `0x443DBB`–`0x443E54`: the first link of a cable without a hook model, or whose hook
    /// model gave no body: [`sphere_hook_body`] at `place`, linked as a segment.
    fn add_sphere_hook(&mut self, w: &Winch, place: [f32; 4], filter: u32) -> Result<(), String>;
    /// `0x443E5D`–`0x443EAE` on the last link's body.
    fn push_last(&mut self, velocity: [f32; 3]);
    /// Link `index`'s body's place (`+0x38` → `+0x110`), the zero vector for a link with none.
    fn link_place(&self, index: usize) -> [f32; 3];
    /// `+0x218` is set.
    fn has_chain(&self) -> bool;
    /// `0x432740(cargo)` found: its vtable `+0x60`.
    fn cargo_mass(&self, cargo: u32) -> Option<f32>;
    /// `0x433690(serial)` on the cargo's owner finds a link with a body.
    fn cargo_link_found(&self, cargo: u32, serial: u32) -> bool;
    /// The rebuild's world part.
    fn rebuild(&mut self, w: &Winch, r: Rebuild) -> Result<(), String>;
    /// `0x444660`.
    fn release(&mut self);
    /// `0x444748`–`0x4447F9` on the last link.
    fn remove_last_link(&mut self);
    /// Link `index`'s body `+0x2C` = `filter`, then `0x8D9FE0(body, 0, 1)` when it is in a world.
    fn set_link_filter(&mut self, index: usize, filter: u32);
    /// `0x44496A`–`0x444A8A`: the hook's render object and object go.
    fn drop_hook(&mut self);
    /// `0x443F5F`–`0x443FAE`: the chain data's last pivot B.
    fn set_last_pivot(&mut self, pivot: [f32; 3]);
    /// `0x40E060` on the first link.
    fn hook_mass(&self) -> f32;
    /// `[[0x117504C]+0x23C]+0x10`.
    fn gravity(&self) -> [f32; 4];
    /// `0x416C60` on the first link's body.
    fn push_hook(&mut self, dt: f32, f: [f32; 4]);
    /// `0x432740(cargo)` and its vtable `+0xF4` link: `Some` with the link's body's mass, `Some(None)` for a link with no body.
    fn cargo_body(&self, cargo: u32) -> Option<Option<f32>>;
    /// `0x416C60` on the cargo's first link's body.
    fn push_cargo(&mut self, cargo: u32, dt: f32, f: [f32; 4]);
    /// `0x41D780` / `0x41D730` on the cargo's first link.
    fn cargo_velocity(&self, cargo: u32) -> [f32; 3];
    fn set_cargo_velocity(&mut self, cargo: u32, v: [f32; 3]);
    /// `0x432740(cargo)` found: its vtable `+0xC0`.
    fn cargo_can_winch(&self, cargo: u32) -> Option<bool>;
    /// `0x44312D`–`0x4432BE`: the cargo's hold, `None` at a refusing gate.
    fn cargo_hold(&mut self, cargo: u32) -> Result<Option<CargoHold>, String>;
    /// The cargo owner's `+0xC4` (`0x44341B`, `0x4434B9`); clearing it also wakes its bodies (vtable `+0x24`).
    fn set_winched(&mut self, cargo: u32, on: bool);
    /// A part of the path that is not ported, said once.
    fn unported(&mut self, what: &str);
}

/// Every winch owner by its helicopter's guid (the pool `0x17BF8D8`), with what they did that the scripts have not heard
/// yet. Shared by the Havok step (which owns the owners' updates and the ring's records) and the script host (the
/// `Object.*Winch*` bindings and `Event.ObjectWinched`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Winches {
    pub owners: std::collections::BTreeMap<u32, Winch>,
    /// The posts since the scripts last heard them, in order.
    pub events: Vec<WinchEvent>,
}

impl Winches {
    /// `Object.IsWinched` (`0x5D1EA0`): the owner whose cargo `cargo` is. The exe finds it through the constraints of the
    /// cargo's body (`0x8DD770`, the constraint's owner `+0x24` and that owner's `+0x170`); the port has no cable
    /// constraint and asks the owners.
    pub fn winched_by(&self, cargo: u32) -> Option<u32> {
        if cargo == 0 {
            return None;
        }
        self.owners.values().find(|w| w.cargo == cargo).map(|w| w.owner)
    }
}

/// One winch owner.
#[derive(Clone, Debug, PartialEq)]
pub struct Winch {
    /// `+0x10`: the helicopter's guid.
    pub owner: u32,
    pub record: WinchRecord,
    /// What `0x688720` answers for the winch bone `+0x154` on the helicopter (`0x445CB9`); `None` when it finds none.
    pub bone: Option<[f32; 3]>,
    /// `+0x1D0`: the winch bone's place as `0x445CA0` last stored it (the constructor's zero vector before).
    pub point: [f32; 3],
    /// `+0x1DC`: that place in the world (`0x445D40`).
    pub at: [f32; 3],
    /// `+0x144`..`+0x14C`: the helicopter's velocity at the last update.
    pub last_velocity: [f32; 3],
    /// `+0x140`
    pub state: u32,
    /// `+0x50`: the cable's segments.
    pub segments: i32,
    /// `+0x160`: the most segments.
    pub max_segments: i32,
    /// `+0x200`: at this many segments or fewer a retracting cable lets its cargo go.
    pub autodrop_segments: i32,
    /// `+0x16C`: the part of a segment paid out or taken in.
    pub part: f32,
    /// `+0x170`: the cargo's guid, 0 for none.
    pub cargo: u32,
    /// `+0x174`: the serial of the cargo's link the cable holds.
    pub cargo_link: u32,
    /// `+0x168`: seconds with no cargo on a cable that is out.
    pub idle: f32,
    /// `+0x180`..`+0x1BC`: the cargo's hang matrix, by rows (the attach `0x443100` writes it; read only with a cargo).
    pub hang: [[f32; 4]; 4],
    /// `+0x1F4`, `+0x1F8`: the hook model's top and bottom (the first build's, `0x4437D7`, `0x443807`).
    pub hook_top: f32,
    pub hook_bottom: f32,
    /// `+0x1FC`: seconds the deployed cable has been stretched ([`Self::stretch_check`]); 0.0 from the constructor
    /// (`0x442915`).
    pub stretched: f32,
}

impl Winch {
    /// The constructor `0x442850` from the activate `0x66A620`.
    pub fn new(owner: u32, record: WinchRecord, bone: Option<[f32; 3]>) -> Winch {
        let max_segments = ((record.length * SEGMENTS_PER_METRE + 1.0) as i32).max(MIN_SEGMENTS);
        let autodrop_segments = ((record.autodrop_length * SEGMENTS_PER_METRE) as i32).max(MIN_AUTODROP);
        Winch {
            owner,
            record,
            bone,
            point: [0.0; 3],
            at: [0.0; 3],
            last_velocity: [0.0; 3],
            cargo_link: 0,
            state: if record.deployed { state::DEPLOYED } else { state::RETRACTED },
            segments: 0,
            max_segments,
            autodrop_segments,
            part: 0.0,
            cargo: 0,
            idle: 0.0,
            hang: [[0.0; 4]; 4],
            hook_top: 0.0,
            hook_bottom: 0.0,
            stretched: 0.0,
        }
    }

    /// The rebuild `0x443FF0`'s chain data over the cargo (when its body `0x433690(+0x174)` is found, `0x444121`) and the cable's links,
    /// hook first, ending at the helicopter's winch point slid by the part paid out (`0x4444D1`–`0x444541`).
    pub fn chain_data(&self, cargo: bool) -> BallSocketChain {
        let mut d = BallSocketChain::new();
        d.tau = CHAIN_TAU;
        if cargo {
            let t = self.hang[3];
            d.add_link([t[0], t[1], t[2]], [0.0, self.hook_bottom - HOOK_PIVOT_GAP, 0.0]);
        }
        let n = self.segments;
        for k in 0..n {
            let length = if k == 0 { self.hook_top } else { HALF_SEGMENT };
            let to = if k == n - 1 {
                let [x, y, z] = self.point;
                [x, y + self.part * HALF_SEGMENT * 2.0, z]
            } else {
                // `[0xBEAA2C]` (−0) − `+0x150`.
                [0.0, -HALF_SEGMENT, 0.0]
            };
            d.add_link([0.0, length, 0.0], to);
        }
        d
    }

    /// The rebuild's limits between the cargo and the hook (`0x4441DE`–`0x4442F9`): the hang matrix's second row the
    /// cargo's twist axis, its third its plane axis; the hook's (0, 1, 0) and (0, 0, 1); twist ±180°, cone to 1°,
    /// plane 1°..1°, every tau `[0xB92B58]`.
    pub fn cargo_limits(&self) -> RagdollLimits {
        let row = |r: usize| [self.hang[r][0], self.hang[r][1], self.hang[r][2]];
        let mut l = RagdollLimits::new();
        l.set_in_body_space(row(2), [0.0, 0.0, 1.0], row(1), [0.0, 1.0, 0.0]);
        l.twist.min_angle = DEGREE * -180.0;
        l.twist.max_angle = DEGREE * 180.0;
        l.cone.max_angle = DEGREE;
        l.plane.min_angle = DEGREE;
        l.plane.max_angle = DEGREE;
        l.twist.tau = LIMITS_TAU;
        l.cone.tau = LIMITS_TAU;
        l.plane.tau = LIMITS_TAU;
        l
    }

    /// The hook's centre of mass in its body (`0x4443AE`): its bottom, 1 m lower when `+0x170` holds no cargo guid
    /// (`0x4440F0`, `0x444410`; a guid without an object keeps 0, `0x4440F6`).
    pub fn hook_center_of_mass(&self, cargo: bool) -> [f32; 3] {
        [0.0, self.hook_bottom + if cargo { 0.0 } else { -1.0 }, 0.0]
    }
}

/// `[0xD2D840]`: the chain's tau.
const CHAIN_TAU: f32 = 0.6;
/// `[0xBEAB10]`: the hook's pivot of the cargo's link sits this far under its bottom.
const HOOK_PIVOT_GAP: f32 = 0.005;
/// `[0xD69BF4]`: one degree in radians.
const DEGREE: f32 = f32::from_bits(0x3C8E_FA35);
/// `[0xB92B58]`.
const LIMITS_TAU: f32 = 0.1;
/// `[0xBEAB3C]`: the segments' inertia mass, the cargo's share added.
const SEGMENT_INERTIA_MASS: f32 = 2500.0;
/// `[0xDFDB58]`, `[0xB9C5D0]`.
const CARGO_SHARE: f32 = 3.5;
const CARGO_SHARE_MAX: f32 = 20000.0;

/// `+0x158`, written 0x1B by the build (`0x443747`): the first link's filter after a detach (`0x4435DD`).
const LINK_FILTER: u32 = 0x1B;
/// `[0xDFDB50]`: a helicopter falling faster than this pulls its hook down (`0x442DB3`).
const FALL_SPEED: f32 = -5.0;
/// `[0xDFDB54]`: the most of the cargo's mass the force arm pulls (`0x442EED`).
const CARGO_PULL_MASS: f32 = 1400.0;
/// `[0xBB3E44]`, `[0xB92B58]`: the shares of the cargo's own and the helicopter's x and z velocity (`0x442F52`–`0x442F9A`).
const CARGO_KEEP: f32 = 0.9;
const CARGO_FOLLOW: f32 = 0.1;
/// `[0xB9B700]`, `[0xB9B688]`: a segment's mass and damping.
const SEGMENT_MASS: f32 = 5.0;
const SEGMENT_DAMPING: f32 = 0.3;
/// `[0xBEB70C]`, `[0xD2D82C]`, `[0xD2D838]`: the hook's inertia mass, mass and damping.
const HOOK_INERTIA_MASS: f32 = 102400.0;
const HOOK_MASS: f32 = 320.0;
const HOOK_DAMPING: f32 = f32::from_bits(0x3F7D_70A4);
/// The build's cinfo (`0x443766`–`0x443783`): motion type 2, quality 4.
const CABLE_MOTION_TYPE: u8 = 2;
const CABLE_QUALITY: i8 = 4;

/// The cable's collision filter info for a group (`0x443751`–`0x443758`): `(group << 16) | 0x1B`.
pub fn cable_filter(group: u16) -> u32 {
    (u32::from(group) << 16) | 0x1B
}

impl Winch {
    /// `0x44396B`–`0x4439F0`: where the build's `i`-th body of `n` starts, under the winch point `at` (`+0x1DC`); `first`
    /// is how far the first one reaches over its origin (`+0x1F4` in a first build, else `+0x150`).
    pub fn segment_place(&self, i: i32, n: i32, first: f32, at: [f32; 3]) -> [f32; 4] {
        let slide = HALF_SEGMENT * self.part * 2.0;
        let y = if i == 0 { 0.0 } else { (i as f32 * 2.0 - 1.0) * HALF_SEGMENT + first };
        let below = (n - 1) as f32 * HALF_SEGMENT * 2.0;
        [at[0], ((y - first) - below) + slide + at[1], at[2], 0.0]
    }
}

/// The build's segment body (`0x443D7D`–`0x443E19`): the build's cinfo with `filter` at `place`, the capsule's properties
/// at 2500 kg (`0x94BC10`), mass 5 and both dampings 0.3; the body `0x8D5570`.
pub fn segment_body(capsule: &CapsuleShape, filter: u32, place: [f32; 4]) -> Result<BuiltBody, String> {
    let mp = shape_mass_properties(MassShape::Capsule(capsule), SEGMENT_INERTIA_MASS)?;
    let c = Cinfo {
        filter_info: filter,
        shape: Some(BodyShape::Convex(Convex::Capsule(capsule.clone()))),
        position: place,
        inertia: mp.inertia,
        com: mp.com,
        mass: SEGMENT_MASS,
        linear_damping: SEGMENT_DAMPING,
        angular_damping: SEGMENT_DAMPING,
        friction: 0.0,
        motion_type: CABLE_MOTION_TYPE,
        quality: CABLE_QUALITY,
        ..Cinfo::new()
    };
    construct(c)
}

/// The hook without a model (`0x443CC7`–`0x443D7B`): the owner's sphere `+0x1EC` (`0x8A92B0`, radius `top`, `+0x1F4`), its
/// properties at 102400 kg (`0x94BC10`), mass 320, centre of mass (0, `bottom`, 0) (`+0x1F8`), both dampings 0.99; the
/// build's cinfo with `filter` at `place`, then the body `0x8D5570` as a segment's.
pub fn sphere_hook_body(top: f32, bottom: f32, filter: u32, place: [f32; 4]) -> Result<BuiltBody, String> {
    let sphere = SphereShape { radius: top };
    let mp = shape_mass_properties(MassShape::Sphere(&sphere), HOOK_INERTIA_MASS)?;
    let c = Cinfo {
        filter_info: filter,
        shape: Some(BodyShape::Convex(Convex::Sphere(sphere))),
        position: place,
        inertia: mp.inertia,
        com: [0.0, bottom, 0.0, 0.0],
        mass: HOOK_MASS,
        linear_damping: HOOK_DAMPING,
        angular_damping: HOOK_DAMPING,
        friction: 0.0,
        motion_type: CABLE_MOTION_TYPE,
        quality: CABLE_QUALITY,
        ..Cinfo::new()
    };
    construct(c)
}

/// The hook's motion from its model (`0x443BDB`–`0x443C91`): the model's body is a sphere motion already (PROVEN for
/// `0x42740E1B`), so its motion type 2 (`0x8D50D0` → `0x6B15E0`) returns at `0x6B1602`; its own shape's properties at
/// 102400 kg give its inertia (`0x8D4C50`), then mass 320 (`0x8D4BF0`), centre of mass (0, `bottom`, 0) (`0x8D5290`),
/// both dampings 0.99. The filter (`0x443CA4`) is the caller's.
pub fn hook_setup(m: &mut Motion, shape: &BodyShape, bottom: f32) -> Result<(), String> {
    let mp = shape_mass_properties(mass_shape(shape), HOOK_INERTIA_MASS)?;
    m.set_inertia_local([mp.inertia[0][0], mp.inertia[1][1], mp.inertia[2][2]]);
    m.set_mass(HOOK_MASS);
    set_center_of_mass(m, Some(shape), [0.0, bottom, 0.0, 0.0])?;
    m.linear_damping = HOOK_DAMPING;
    m.angular_damping = HOOK_DAMPING;
    Ok(())
}

/// The winch owner's segment capsule `+0x1E8` (its constructor's, read in both captures, `ws-release1/w2_segshape.txt`):
/// radius 0.03, vertices (0, ±0.09, 0).
pub fn segment_capsule() -> CapsuleShape {
    let r = f32::from_bits(0x3CF5_C28F);
    let y = f32::from_bits(0x3DB8_51EB);
    CapsuleShape { radius: r, vertex_a: [0.0, y, 0.0, r], vertex_b: [0.0, -y, 0.0, r] }
}

/// The rebuild's step on a segment (`0x4443F0`–`0x44447E`): its shape's properties at `mass` give its inertia and its
/// centre of mass.
pub fn segment_inertia(motion: &mut Motion, shape: &BodyShape, mass: f32) -> Result<(), String> {
    let mp = shape_mass_properties(mass_shape(shape), mass)?;
    motion.set_inertia_local([mp.inertia[0][0], mp.inertia[1][1], mp.inertia[2][2]]);
    set_center_of_mass(motion, Some(shape), mp.com)
}

/// A body's shape as the inertia computer `0x94AF80` takes it, by its type.
fn mass_shape(shape: &BodyShape) -> MassShape<'_> {
    match shape {
        BodyShape::Convex(Convex::Sphere(s)) => MassShape::Sphere(s),
        BodyShape::Convex(Convex::Capsule(c)) => MassShape::Capsule(c),
        BodyShape::Convex(Convex::Vertices(v)) => MassShape::ConvexVertices(v),
        s => MassShape::Other(s.shape_type()),
    }
}

/// The mass the rebuild takes the segments' inertia at (`0x44436A`–`0x4443A5`): 2500, and with a cargo object of mass
/// `m` min(3.5·m, 20000) + 2500. The compare is the x87's unrounded product, the value its f32 store.
pub fn segment_inertia_mass(cargo_mass: Option<f32>) -> f32 {
    let Some(m) = cargo_mass else { return SEGMENT_INERTIA_MASS };
    let share = f64::from(m) * f64::from(CARGO_SHARE);
    let share = if f64::from(CARGO_SHARE_MAX) > share { share as f32 } else { CARGO_SHARE_MAX };
    share + SEGMENT_INERTIA_MASS
}

impl Winch {

    /// `Object.SetWinchState` (`0x5D2350`): the state whose name hashes to `name`; `false` for another name (then the
    /// binding pushes nothing and the state stays).
    pub fn set_state_named(&mut self, name: u32) -> bool {
        match state::NAME_HASHES.iter().position(|&h| h == name) {
            Some(i) => {
                self.state = i as u32;
                true
            }
            None => false,
        }
    }

    /// `Object.GetWinchState` (`0x5D2250`).
    pub fn state_name(&self) -> &'static str {
        state::NAMES.get(self.state as usize).copied().unwrap_or("retracted")
    }

    /// The cable's length now: its segments, 0.16 m each (`+0x150` · 2).
    pub fn cable_length(&self) -> f32 {
        self.segments as f32 * HALF_SEGMENT * 2.0
    }

    /// The command handler `0x445830` for one record of the helicopter ring.
    pub fn message(&mut self, id: u32, value: f32, c: &mut dyn WinchCable, out: &mut Vec<WinchEvent>) -> Result<(), String> {
        let owner = self.owner;
        match id {
            msg::SECONDARY_SWITCH if value > 0.0 => {
                if self.state == state::RETRACTED || (self.state == state::RETRACTING && self.idle_part_zero()) {
                    out.push(WinchEvent::Sound { owner, sound: sound::TOGGLE });
                    self.state = state::DEPLOYING;
                } else if self.cargo != 0 && self.segments <= self.autodrop_segments {
                    out.push(WinchEvent::Sound { owner, sound: sound::RELEASE });
                    self.detach(c, out)?;
                } else if self.state == state::DEPLOYED || self.state == state::DEPLOYING {
                    out.push(WinchEvent::Sound { owner, sound: sound::TOGGLE });
                    self.state = state::RETRACTING;
                }
            }
            msg::RETRACT if value > 0.0 && (self.state == state::DEPLOYED || self.state == state::DEPLOYING) => {
                out.push(WinchEvent::Sound { owner, sound: sound::TOGGLE });
                self.state = state::RETRACTING;
            }
            _ => {}
        }
        Ok(())
    }

    /// `0x44587F`: a retracting cable is deployed again by the press only while the owner's `+0x1FC` is 0.0.
    fn idle_part_zero(&self) -> bool {
        self.stretched == 0.0
    }

    /// The attach `0x443100`: refused unless deployed or deploying (`0x443116`) and the cargo's gates pass
    /// ([`WinchCable::cargo_hold`]); the cargo it had is let go (`0x4432CB`), then `0x4432F0` hangs this one.
    pub fn attach(&mut self, cargo: u32, c: &mut dyn WinchCable, out: &mut Vec<WinchEvent>) -> Result<Result<(), AttachRefused>, String> {
        if self.state != state::DEPLOYED && self.state != state::DEPLOYING {
            return Ok(Err(AttachRefused::NotDeployed));
        }
        let Some(hold) = c.cargo_hold(cargo)? else { return Ok(Err(AttachRefused::NoCargo)) };
        self.detach(c, out)?;
        self.hang(cargo, hold, c, out)
    }

    /// `0x4432F0`: with the cable deployed or deploying and 7 segments or more, the hang matrix, cargo and link
    /// (`0x443325`–`0x443345`); `0x444AC0` (logged); the release; the first link's filter the cargo's group
    /// (`0x4433A6`–`0x443400`); the rebuild; the cargo owner's `+0xC4`; the event of kind 1.
    fn hang(&mut self, cargo: u32, hold: CargoHold, c: &mut dyn WinchCable, out: &mut Vec<WinchEvent>) -> Result<Result<(), AttachRefused>, String> {
        if self.state != state::DEPLOYED && self.state != state::DEPLOYING {
            return Ok(Err(AttachRefused::NotDeployed));
        }
        if self.segments < HANG_SEGMENTS {
            return Ok(Err(AttachRefused::ShortCable));
        }
        self.hang = hold.hang;
        self.cargo = cargo;
        self.cargo_link = hold.serial;
        c.unported("0x444AC0: the winch's attach and detach messages to the network session (0x6CDAC0, 0x6C1EE0) are not sent");
        c.release();
        if self.segments > 0 {
            c.set_link_filter(0, cable_filter(hold.group));
        }
        self.rebuild(c)?;
        c.set_winched(cargo, true);
        out.push(WinchEvent::Winched { owner: self.owner, cargo, kind: 1 });
        Ok(Ok(()))
    }

    /// The detach `0x443450`: with a cargo, `0x444AC0` (logged), the event of kind 2 (`0x443498`), the cargo owner's
    /// `+0xC4` cleared and its bodies woken (`0x4434B9`, vtable `+0x24`), `+0x170` and `+0x174` 0, the release, the
    /// first link's filter `+0x158` (`0x4435DD`), the rebuild, and the time without cargo 0 (`0x443607`).
    pub fn detach(&mut self, c: &mut dyn WinchCable, out: &mut Vec<WinchEvent>) -> Result<(), String> {
        if self.cargo == 0 {
            return Ok(());
        }
        out.push(WinchEvent::Winched { owner: self.owner, cargo: self.cargo, kind: 2 });
        c.set_winched(self.cargo, false);
        self.cargo = 0;
        self.cargo_link = 0;
        c.release();
        if self.segments > 0 {
            c.set_link_filter(0, LINK_FILTER);
        }
        self.rebuild(c)?;
        self.idle = 0.0;
        Ok(())
    }

    /// The per-frame update `0x442C50`.
    /// - The helicopter's owner missing, of kind 9, its `+0x15` set, with no first link or that link in water (`+0x50` over
    ///   0.0): the whole cable is reeled in when there is one or the state is not 0 (`0x443083`).
    /// - Else `0x445CA0` and, when the bone moved, the placement `0x443F40`; `0x445D40`; the state's arm (table `0x4430E8`);
    ///   the force arms ([`Self::forces`]); `+0x144` the helicopter's velocity; the cargo's release tests
    ///   (`0x442FDF`–`0x44303B`); `0x444B70`; the time without cargo; `0x4459E0`.
    pub fn update(&mut self, dt: f32, c: &mut dyn WinchCable, out: &mut Vec<WinchEvent>) -> Result<(), String> {
        let heli = c.helicopter().filter(|h| h.flying);
        let Some(h) = heli else {
            if self.state != state::RETRACTED || self.segments != 0 {
                self.reel(-1, c, out)?;
            }
            self.tail(c);
            return Ok(());
        };
        if self.find_bone() {
            self.place(c);
        }
        self.at = c.to_world(self.point);
        match self.state {
            state::RETRACTED => {
                if self.segments != 0 {
                    self.reel(-1, c, out)?;
                }
                self.part = 0.0;
            }
            state::DEPLOYED => {
                if self.segments == 0 {
                    self.build(-1, c)?;
                }
            }
            _ => self.change_length(dt, c, out)?,
        }
        if self.segments > 0 {
            self.forces(dt, h.velocity, c);
        }
        self.last_velocity = h.velocity;
        if self.cargo != 0 {
            let short = self.state == state::RETRACTING && self.segments <= self.autodrop_segments;
            if short || self.state == state::RETRACTED {
                self.detach(c, out)?;
            } else {
                match c.cargo_can_winch(self.cargo) {
                    None => self.detach(c, out)?,
                    Some(can) => {
                        if !can {
                            self.detach(c, out)?;
                        }
                        if !c.cargo_link_found(self.cargo, self.cargo_link) {
                            self.detach(c, out)?;
                        }
                    }
                }
            }
        }
        c.unported("0x444B70: the winch's magnet pick-up (a cargo near the hook of a cable out over 2 s) is not ported");
        if self.cargo == 0 && self.state != state::RETRACTED {
            self.idle += dt;
        }
        self.stretch_check(dt, c, out)?;
        self.tail(c);
        Ok(())
    }

    /// `0x4459E0`: a deployed cable of two links or more is stretched when one pair of neighbouring links is at least
    /// twice its rest length apart (`[0xB97744]` = 4 on the squares) or the pairs' mean squared stretch is at least
    /// `[0xBEB684]` (1.21); the rest length is `+0x150` · 2 for links 0 and 1 and `+0x1F4` + `+0x150` past them. While
    /// stretched `+0x1FC` gathers the frame's time; else it is 0 unless the cable is retracting (0 too in state 0).
    /// Past `[0xB9854C]` (0.2 s) the cargo is let go (`0x443450`) and `+0x1FC` is 0, or with no cargo the cable
    /// retracts.
    fn stretch_check(&mut self, dt: f32, c: &mut dyn WinchCable, out: &mut Vec<WinchEvent>) -> Result<(), String> {
        let mut over = false;
        let mut gather = false;
        if self.state == state::DEPLOYED && self.segments > 1 {
            let mut pairs = 0;
            let mut sum = 0.0f32;
            for i in 1..self.segments as usize {
                let (a, b) = (c.link_place(i - 1), c.link_place(i));
                let (dx, dy, dz) = (b[0] - a[0], b[1] - a[1], b[2] - a[2]);
                let d2 = dz * dz + dy * dy + dx * dx;
                let rest = if i == 1 { HALF_SEGMENT * 2.0 } else { self.hook_top + HALF_SEGMENT };
                let ratio = d2 / (rest * rest);
                if ratio >= 4.0 {
                    over = true;
                    break;
                }
                pairs += 1;
                sum += ratio;
            }
            gather = over || (pairs > 0 && sum / pairs as f32 >= f32::from_bits(0x3F9A_E148));
        } else if self.state == state::RETRACTED {
            self.stretched = 0.0;
        }
        if gather {
            self.stretched += dt;
        } else if self.state != state::RETRACTING {
            self.stretched = 0.0;
        }
        if self.stretched > f32::from_bits(0x3E4C_CCCD) {
            if self.cargo != 0 {
                self.detach(c, out)?;
                self.stretched = 0.0;
            } else {
                self.state = state::RETRACTING;
            }
        }
        Ok(())
    }

    /// `0x44309A`: with no link, the owner's `+0x1C0` list through `0x445F30` / `0x446170` (not read).
    fn tail(&self, c: &mut dyn WinchCable) {
        if self.segments == 0 {
            c.unported("0x4430A0: with no cable, the winch owner's +0x1C0 list (0x445F30, 0x446170) is not read");
        }
    }

    /// `0x445F30`: the cable's point list into `rec` (the winch's record `+0x208` + 8 · `+0x204`). With fewer than 2 segments
    /// the list is freed (`0x84ACD0`, when `rec.count` is not 0) and `rec.count` is 0. Else a record with `count` 0 gets a
    /// block of `max_segments + 1` points (`0x84AC20`; its size saturates at `0xFFFFFFFF` when the product with 12
    /// overflows, `0x445F56`–`0x445F64`); `count` is `segments`, one more while the part is exactly 0.0 (`0x445F7E`–`0x445F92`).
    /// Point 0 is the vector (0, −0 − `+0x150`, 0) through link 1's matrix (its three axes, `w` 0, then its place, `w` 1) by
    /// `D3DXVec3TransformCoord` (`0x96BC70`, `rcpps_one` as [`mercs2_core::d3dx::vec3_transform_coord`] takes it); points 1
    /// up to `count − 1` are the links' places (`+0x110` of the body); the last is the winch bone's place in the world
    /// (`+0x1DC`, through an x87 `fld`/`fstp`). `link(i)` is the link `i`'s body as [`LinkFrame`] and is called only below
    /// `segments`. A list shorter than `count` is an error (the exe would write past its block).
    pub fn snapshot(&self, rec: &mut CableSnapshot, link: &dyn Fn(usize) -> LinkFrame, rcpps_one: u32) -> Result<(), String> {
        use mercs2_physics::hkp::sse;
        use mercs2_physics::hkp::x87::{ld, st};
        if self.segments < 2 {
            if rec.count != 0 {
                rec.points = Vec::new();
            }
            rec.count = 0;
            return Ok(());
        }
        if rec.count == 0 {
            let bytes = u64::from((self.max_segments as u32).wrapping_add(1)) * 12;
            if bytes > u64::from(u32::MAX) {
                return Err(format!("0x84AC20 asked for 0xFFFFFFFF bytes: {} segments at most", self.max_segments));
            }
            let points = (bytes / 12) as usize;
            rec.points = Vec::new();
            rec.points.try_reserve_exact(points).map_err(|e| format!("0x84AC20 {bytes} bytes: {e}"))?;
            rec.points.resize(points, [0.0; 3]);
        }
        let mut count = self.segments as u32;
        if self.part == 0.0 {
            count += 1;
        }
        rec.count = count;
        if rec.points.len() < count as usize {
            return Err(format!("0x445F30: {count} points into a block of {}", rec.points.len()));
        }
        let first = link(1);
        let m = [
            first.axes[0][0], first.axes[0][1], first.axes[0][2], 0.0,
            first.axes[1][0], first.axes[1][1], first.axes[1][2], 0.0,
            first.axes[2][0], first.axes[2][1], first.axes[2][2], 0.0,
            first.place[0], first.place[1], first.place[2], 1.0,
        ];
        rec.points[0] = mercs2_core::d3dx::vec3_transform_coord([0.0, sse::sub(-0.0, HALF_SEGMENT), 0.0], &m, rcpps_one)?;
        let last = count as usize - 1;
        for i in 1..last {
            rec.points[i] = link(i).place;
        }
        rec.points[last] = self.at.map(|v| st(ld(v)));
        Ok(())
    }

    /// `0x445CA0`: the bone's place (`0x688720`, the zero vector `0x11766F0` when there is none) stored in `+0x1D0`; true
    /// when it differs from what was there (`ucomiss`).
    fn find_bone(&mut self) -> bool {
        let p = self.bone.unwrap_or([0.0; 3]);
        if p == self.point {
            return false;
        }
        self.point = p;
        true
    }

    /// The placement `0x443F40` (body `0x50A0A7`): with a chain whose data has links, the last link's pivot B is the bone
    /// slid by the part paid out; then deploying with part 0.0 and the most segments is deployed (`0x443FDC`).
    fn place(&mut self, c: &mut dyn WinchCable) {
        if c.has_chain() {
            let [x, y, z] = self.point;
            c.set_last_pivot([x, y + self.part * HALF_SEGMENT * 2.0, z]);
        }
        if self.state == state::DEPLOYING && self.part.to_bits() & 0x7FFF_FFFF == 0 && self.max_segments == self.segments {
            self.state = state::DEPLOYED;
        }
    }

    /// The force arms of `0x442C50` (`0x442D82`–`0x442FB0`), with m the first link's mass (`0x40E060`) and a the
    /// helicopter's vertical acceleration ((v.y − `+0x148`)·(1/dt)):
    /// - `0x442E56`: when v.y < −5 (`[0xDFDB50]`), or deploying with no cargo, gravity·m·3 (`[0xBA8990]`) on the hook;
    /// - `0x442EA6`: when a < 0, (0, a·m·2, 0) on the hook; then with a cargo whose owner has a first link, `0x442F47`
    ///   (0, a·min(m_c, 1400)·2, 0) on its body when it has one, and its x and z velocity 0.9 of its own and 0.1 of the
    ///   helicopter's (`[0xBB3E44]`, `[0xB92B58]`).
    fn forces(&self, dt: f32, v: [f32; 3], c: &mut dyn WinchCable) {
        let m = c.hook_mass();
        let a = (v[1] - self.last_velocity[1]) * (1.0 / dt);
        if FALL_SPEED > v[1] || (self.state == state::DEPLOYING && self.cargo == 0) {
            let g = c.gravity();
            let k = m * RETRACT_SPEED;
            c.push_hook(dt, [g[0] * k, g[1] * k, g[2] * k, g[3] * k]);
        }
        if 0.0 > a {
            c.push_hook(dt, [0.0, a * m * 2.0, 0.0, 0.0]);
            if self.cargo == 0 {
                return;
            }
            let Some(body) = c.cargo_body(self.cargo) else { return };
            if let Some(mc) = body {
                let mc = if CARGO_PULL_MASS > mc { mc } else { CARGO_PULL_MASS };
                c.push_cargo(self.cargo, dt, [0.0, a * mc * 2.0, 0.0, 0.0]);
            }
            let vc = c.cargo_velocity(self.cargo);
            c.set_cargo_velocity(self.cargo, [v[0] * CARGO_FOLLOW + vc[0] * CARGO_KEEP, vc[1], v[2] * CARGO_FOLLOW + vc[2] * CARGO_KEEP]);
        }
    }

    /// The build `0x4436B0`: `n` segments more (−1 for all there is room for; a first build makes 2, part 0). Nothing
    /// without a helicopter that has links. Then the release; the cable's filter of the helicopter's group; on a first
    /// build the hook model's top and bottom (else 0.3 and −0.3) and the room ray, which on a hit sets the state 0 and
    /// builds nothing; each body placed ([`Self::segment_place`]): the first of a first build the hook from its model,
    /// the others segments, each pushed with the helicopter's velocity; then the rebuild.
    pub fn build(&mut self, n: i32, c: &mut dyn WinchCable) -> Result<(), String> {
        let room = self.max_segments - self.segments;
        let mut n = if n == -1 || n > room { room } else { n };
        if n <= 0 {
            return Ok(());
        }
        if n < 2 && self.segments == 0 {
            n = 2;
            self.part = 0.0;
        }
        let Some(h) = c.helicopter().filter(|h| h.has_link) else { return Ok(()) };
        c.release();
        let filter = cable_filter(h.group);
        let mut model = false;
        let first = if self.segments == 0 {
            match c.hook_model()? {
                Some((top, bottom)) => {
                    self.hook_top = top;
                    self.hook_bottom = bottom;
                    model = true;
                }
                None => {
                    self.hook_top = HANG_GAP;
                    self.hook_bottom = -HANG_GAP;
                }
            }
            self.find_bone();
            self.at = c.to_world(self.point);
            let [x, y, z] = self.at;
            let drop = (f64::from(self.hook_top.abs()) + f64::from(self.hook_bottom.abs())) + f64::from(HALF_SEGMENT) * f64::from(SEGMENT_MASS);
            let to = [x, (f64::from(y) - drop) as f32, z];
            if c.room_blocked([x, y + LIMITS_TAU, z], to)? {
                self.state = state::RETRACTED;
                return Ok(());
            }
            self.hook_top
        } else {
            HALF_SEGMENT
        };
        for i in 0..n {
            let place = self.segment_place(i, n, first, self.at);
            if i == 0 && self.segments == 0 {
                // `0x443BC7`: a model that gave no link falls to the sphere (`0x443CC7`, the links still 0).
                if !(model && c.add_hook(self, place, filter)?) {
                    c.add_sphere_hook(self, place, filter)?;
                }
            } else {
                c.add_segment(self, place, filter)?;
            }
            self.segments += 1;
            c.push_last(h.velocity);
        }
        self.rebuild(c)
    }

    /// The rebuild `0x443FF0`: nothing with a chain or no link, or without the helicopter's owner (kind 9 or no first link);
    /// else the chain over the cargo (its body found, `0x444121`) and the links, the limits with that body, the hook's
    /// centre of mass by `+0x170` (`0x4440F0`) and the segments' inertia mass by the cargo's object (`0x444109`).
    pub fn rebuild(&mut self, c: &mut dyn WinchCable) -> Result<(), String> {
        if c.has_chain() || self.segments == 0 {
            return Ok(());
        }
        if !c.helicopter().is_some_and(|h| h.has_link) {
            return Ok(());
        }
        let mass = if self.cargo != 0 { c.cargo_mass(self.cargo) } else { None };
        let body = mass.is_some() && c.cargo_link_found(self.cargo, self.cargo_link);
        let r = Rebuild { chain: self.chain_data(body), limits: body.then(|| self.cargo_limits()), hook_com: self.hook_center_of_mass(self.cargo != 0), inertia_mass: segment_inertia_mass(mass) };
        c.rebuild(self, r)
    }

    /// The reel `0x444700`: `n` links fewer (−1, or leaving fewer than 2, all of them); the cargo goes when the cable is
    /// left at the autodrop length or shorter (`0x444734`); the release; each link from the last off
    /// ([`WinchCable::remove_last_link`]); the links that newly reach the last four take the helicopter's filter
    /// (`0x4448C3`–`0x444938`); then the rebuild while a link is left, else the hook's render object goes, state 0, part 0.
    pub fn reel(&mut self, n: i32, c: &mut dyn WinchCable, out: &mut Vec<WinchEvent>) -> Result<(), String> {
        let n = if n == -1 || self.segments - n < 2 { self.segments } else { n };
        if self.segments - n <= self.autodrop_segments {
            self.detach(c, out)?;
        }
        c.release();
        for _ in 0..n.max(0) {
            if self.segments > 0 {
                c.remove_last_link();
                self.segments -= 1;
            }
        }
        if let Some(h) = c.helicopter() {
            let filter = cable_filter(h.group);
            let first = 4 - n.min(4);
            let mut k = self.segments - 1;
            for i in 0..4 {
                if k < 0 {
                    break;
                }
                if i >= first {
                    c.set_link_filter(k as usize, filter);
                }
                k -= 1;
            }
        }
        if self.segments > 0 {
            return self.rebuild(c);
        }
        c.drop_hook();
        self.state = state::RETRACTED;
        self.part = 0.0;
        Ok(())
    }

    /// `0x445710`: the cable pays out (deploying) or is taken in (retracting) by its speed, a segment at a time.
    fn change_length(&mut self, dt: f32, c: &mut dyn WinchCable, out: &mut Vec<WinchEvent>) -> Result<(), String> {
        let deploying = match self.state {
            state::DEPLOYING => true,
            state::RETRACTING => false,
            _ => return Ok(()),
        };
        let speed = if deploying { DEPLOY_SPEED } else { RETRACT_SPEED };
        let left = if deploying { self.part } else { 1.0 - self.part };
        let step = speed * dt / (HALF_SEGMENT * 2.0);
        if left > step {
            let rest = left - step;
            self.part = if deploying { rest } else { 1.0 - rest };
            return Ok(());
        }
        if deploying && self.max_segments == self.segments {
            self.part = 0.0;
            return Ok(());
        }
        let over = step - left;
        let mut n = over as i32;
        let frac = over - n as f32;
        if frac > 0.0 {
            n += 1;
            self.part = if deploying { 1.0 - frac } else { frac };
        } else {
            self.part = if deploying { 0.0 } else { 1.0 };
        }
        if n > 0 {
            if deploying {
                self.build(n, c)?;
            } else {
                self.reel(n, c, out)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(deployed: bool) -> WinchRecord {
        WinchRecord { length: 4.0, bone: 0x1234, magnet_radius: 2.0, deployed, autodrop_length: 1.0 }
    }

    /// A world whose helicopter flies with room under it: its links counted, its chain a flag, its filter stores and
    /// hook pushes kept.
    #[derive(Default)]
    struct Counted {
        links: i32,
        chain: bool,
        filters: Vec<(usize, u32)>,
        hook_forces: Vec<[f32; 4]>,
        velocity: [f32; 3],
        no_model: bool,
        spheres: i32,
        /// The links' places, by index; a link past them is at the origin.
        places: Vec<[f32; 3]>,
    }

    impl WinchCable for Counted {
        fn helicopter(&mut self) -> Option<HeliOwner> {
            Some(HeliOwner { group: 0x11, velocity: self.velocity, has_link: true, flying: true })
        }
        fn to_world(&self, local: [f32; 3]) -> [f32; 3] {
            local
        }
        fn hook_model(&mut self) -> Result<Option<(f32, f32)>, String> {
            Ok((!self.no_model).then(|| (f32::from_bits(0x3E65_1006), f32::from_bits(0xBE24_7302))))
        }
        fn room_blocked(&mut self, _: [f32; 3], _: [f32; 3]) -> Result<bool, String> {
            Ok(false)
        }
        fn add_hook(&mut self, _: &Winch, _: [f32; 4], _: u32) -> Result<bool, String> {
            self.links += 1;
            Ok(true)
        }
        fn add_segment(&mut self, _: &Winch, _: [f32; 4], _: u32) -> Result<(), String> {
            self.links += 1;
            Ok(())
        }
        fn add_sphere_hook(&mut self, _: &Winch, _: [f32; 4], _: u32) -> Result<(), String> {
            self.links += 1;
            self.spheres += 1;
            Ok(())
        }
        fn push_last(&mut self, _: [f32; 3]) {}
        fn link_place(&self, index: usize) -> [f32; 3] {
            self.places.get(index).copied().unwrap_or([0.0; 3])
        }
        fn has_chain(&self) -> bool {
            self.chain
        }
        fn cargo_mass(&self, _: u32) -> Option<f32> {
            Some(150.0)
        }
        fn cargo_link_found(&self, _: u32, _: u32) -> bool {
            true
        }
        fn rebuild(&mut self, _: &Winch, _: Rebuild) -> Result<(), String> {
            self.chain = true;
            Ok(())
        }
        fn release(&mut self) {
            self.chain = false;
        }
        fn remove_last_link(&mut self) {
            self.links -= 1;
        }
        fn set_link_filter(&mut self, index: usize, filter: u32) {
            self.filters.push((index, filter));
        }
        fn drop_hook(&mut self) {}
        fn set_last_pivot(&mut self, _: [f32; 3]) {}
        fn hook_mass(&self) -> f32 {
            320.0
        }
        fn gravity(&self) -> [f32; 4] {
            [0.0, -9.8, 0.0, 0.0]
        }
        fn push_hook(&mut self, _: f32, f: [f32; 4]) {
            self.hook_forces.push(f);
        }
        fn cargo_body(&self, _: u32) -> Option<Option<f32>> {
            Some(Some(150.0))
        }
        fn push_cargo(&mut self, _: u32, _: f32, _: [f32; 4]) {}
        fn cargo_velocity(&self, _: u32) -> [f32; 3] {
            [0.0; 3]
        }
        fn set_cargo_velocity(&mut self, _: u32, _: [f32; 3]) {}
        fn cargo_can_winch(&self, _: u32) -> Option<bool> {
            Some(true)
        }
        fn cargo_hold(&mut self, _: u32) -> Result<Option<CargoHold>, String> {
            Ok(Some(CargoHold { hang: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 1.0, 0.0, 1.0]], serial: 1, group: 0x0D }))
        }
        fn set_winched(&mut self, _: u32, _: bool) {}
        fn unported(&mut self, _: &str) {}
    }

    /// The constructor's counts: `Length · 6.25 + 1` segments (at least 7), the autodrop's `· 6.25` (at least 4).
    #[test]
    fn the_constructor_counts_segments_as_the_exe() {
        let w = Winch::new(7, record(false), None);
        assert_eq!((w.max_segments, w.autodrop_segments, w.state), (26, 6, state::RETRACTED));
        let short = Winch::new(7, WinchRecord { length: 0.5, autodrop_length: 0.1, ..record(true) }, None);
        assert_eq!((short.max_segments, short.autodrop_segments, short.state), (7, 4, state::DEPLOYED));
    }

    /// A cable set deployed is built whole in its next update, as many links as segments; the cargo hangs, the first
    /// link takes the cargo's group (`0x4433EB`) and the event says so (kind 1).
    #[test]
    fn deployed_builds_the_whole_cable_and_hangs_the_cargo() {
        let mut w = Winch::new(7, record(false), None);
        let mut c = Counted::default();
        assert!(w.set_state_named(0x07D7_44CF));
        let mut out = Vec::new();
        assert_eq!(w.attach(9, &mut c, &mut out), Ok(Err(AttachRefused::ShortCable)));
        w.update(0.01, &mut c, &mut out).unwrap();
        assert_eq!((w.segments, c.links, c.chain), (26, 26, true));
        assert_eq!(w.attach(9, &mut c, &mut out), Ok(Ok(())));
        assert_eq!(c.filters, vec![(0, 0x000D_001B)]);
        assert_eq!(out, vec![WinchEvent::Winched { owner: 7, cargo: 9, kind: 1 }]);
        assert_eq!(w.state_name(), "deployed");
    }

    /// Without the hook model the cable's first link is the sphere (`0x443CC7`): one, then segments; its radius and centre
    /// are the no-model top and bottom, 0.3 and −0.3 (`0x4437E7`).
    #[test]
    fn without_the_hook_model_the_first_link_is_the_sphere() {
        let mut w = Winch::new(7, record(false), None);
        let mut c = Counted { no_model: true, ..Counted::default() };
        assert!(w.set_state_named(0x07D7_44CF));
        w.update(0.01, &mut c, &mut Vec::new()).unwrap();
        assert_eq!((w.segments, c.links, c.spheres), (26, 26, 1));
        assert_eq!((w.hook_top, w.hook_bottom), (HANG_GAP, -HANG_GAP));
        let b = sphere_hook_body(w.hook_top, w.hook_bottom, 0x0011_001B, [0.0; 4]).unwrap();
        assert!(matches!(b.shape, Some(BodyShape::Convex(Convex::Sphere(SphereShape { radius }))) if radius == HANG_GAP));
    }

    /// `0x4459E0`: links 0 and 1 twice their rest length (`+0x150` · 2) apart stretch the cable; past 0.2 s of it the
    /// cargo is let go and the time is 0 again, and a stretched cable with no cargo retracts. A slack cable keeps 0.
    #[test]
    fn a_stretched_cable_lets_the_cargo_go_then_retracts() {
        let mut w = Winch::new(7, record(true), None);
        let mut c = Counted::default();
        let mut out = Vec::new();
        w.update(0.1, &mut c, &mut out).unwrap();
        w.attach(9, &mut c, &mut out).unwrap().unwrap();
        assert_eq!(w.stretched, 0.0);
        c.places = vec![[0.0; 3], [0.0, -HALF_SEGMENT * 4.0, 0.0]];
        w.update(0.1, &mut c, &mut out).unwrap();
        w.update(0.1, &mut c, &mut out).unwrap();
        assert_eq!((w.cargo, w.stretched), (9, 0.2));
        out.clear();
        w.update(0.1, &mut c, &mut out).unwrap();
        assert_eq!((w.cargo, w.stretched, w.state), (0, 0.0, state::DEPLOYED));
        assert!(out.contains(&WinchEvent::Winched { owner: 7, cargo: 9, kind: 2 }));
        for _ in 0..3 {
            w.update(0.1, &mut c, &mut out).unwrap();
        }
        assert_eq!(w.state, state::RETRACTING);
        let mut slack = Winch::new(7, record(true), None);
        let mut d = Counted { places: vec![[0.0; 3], [0.0, -HALF_SEGMENT * 2.0, 0.0]], ..Counted::default() };
        for _ in 0..5 {
            slack.update(0.1, &mut d, &mut out).unwrap();
        }
        assert_eq!((slack.stretched, slack.state), (0.0, state::DEPLOYED));
    }

    /// The pilot's two presses: the first lets the cargo go only on a cable at the autodrop length or shorter, else it
    /// retracts; retracting to the autodrop length lets the cargo go (`0x444734`), and the first link takes `+0x158` back.
    #[test]
    fn the_press_retracts_and_the_short_cable_drops_the_cargo() {
        let mut w = Winch::new(7, record(true), None);
        let mut c = Counted::default();
        let mut out = Vec::new();
        w.update(0.01, &mut c, &mut out).unwrap();
        w.attach(9, &mut c, &mut out).unwrap().unwrap();
        out.clear();
        w.message(msg::SECONDARY_SWITCH, 1.0, &mut c, &mut out).unwrap();
        assert_eq!(w.state, state::RETRACTING);
        assert_eq!(w.cargo, 9);
        let mut t = 0.0;
        while w.cargo != 0 {
            w.update(0.01, &mut c, &mut out).unwrap();
            t += 0.01;
            assert!(t < 10.0, "the cargo is never let go");
        }
        assert_eq!(out.last(), Some(&WinchEvent::Winched { owner: 7, cargo: 9, kind: 2 }));
        assert!(c.filters.contains(&(0, LINK_FILTER)));
        assert!(w.segments <= w.autodrop_segments);
        assert_eq!(w.segments, c.links);
    }

    /// A retracting cable taken in to its last segment is retracted (`0x444A9A`) and stays so: the original's winch
    /// answered "retracted" about 1.5 s after the copter drop's release (`0x444700` 31 times, frames 3198..3257 of
    /// golden `1218_145816`).
    #[test]
    fn a_cable_taken_in_whole_is_retracted() {
        let mut w = Winch::new(7, WinchRecord { length: 5.0, ..record(true) }, None);
        let mut c = Counted::default();
        let mut out = Vec::new();
        w.update(1.0 / 60.0, &mut c, &mut out).unwrap();
        assert_eq!(w.segments, 32);
        w.message(msg::SECONDARY_SWITCH, 1.0, &mut c, &mut out).unwrap();
        assert_eq!(w.state, state::RETRACTING);
        let mut t = 0.0;
        while w.state == state::RETRACTING {
            w.update(1.0 / 60.0, &mut c, &mut out).unwrap();
            t += 1.0 / 60.0;
            assert!(t < 10.0, "the cable is never retracted");
        }
        assert_eq!((w.state, w.segments, w.part, c.links, c.chain), (state::RETRACTED, 0, 0.0, 0, false));
        assert!((1.5..1.8).contains(&t), "taken in over {t} s");
        w.update(1.0 / 60.0, &mut c, &mut out).unwrap();
        assert_eq!(w.state_name(), "retracted");
    }

    /// The reel by one link of a 26-link cable rewrites the one link that newly reaches the last four (`0x4448C3`): index
    /// 21 of the 25 left, with the helicopter's group.
    #[test]
    fn the_reel_rewrites_the_link_that_reaches_the_last_four() {
        let mut w = Winch::new(7, record(true), None);
        let mut c = Counted::default();
        let mut out = Vec::new();
        w.update(0.01, &mut c, &mut out).unwrap();
        w.reel(1, &mut c, &mut out).unwrap();
        assert_eq!((w.segments, c.filters.as_slice()), (25, &[(21, 0x0011_001B)][..]));
    }

    /// The force arms: a helicopter falling faster than 5 m/s pulls the hook by gravity·m·3; one accelerating down
    /// pulls it by (0, a·m·2, 0).
    #[test]
    fn the_force_arms_pull_the_hook() {
        let mut w = Winch::new(7, record(true), None);
        let mut c = Counted::default();
        let mut out = Vec::new();
        w.update(0.5, &mut c, &mut out).unwrap();
        c.hook_forces.clear();
        c.velocity = [0.0, -6.0, 0.0];
        w.update(0.5, &mut c, &mut out).unwrap();
        assert_eq!(c.hook_forces, vec![[0.0, -9.8 * 960.0, 0.0, 0.0], [0.0, -12.0 * 320.0 * 2.0, 0.0, 0.0]]);
    }

    /// The copter drop's 6000 ms dump (`copter_winch_dump/1218_213453`, `ws-release1/w4_owner.txt`): owner `0x1EDEC400`
    /// with 32 links, part 0, winch point 0, hook top 0x3E651006 and bottom 0xBE247302, the hang matrix the identity at
    /// (0x3B2D9500, 0x3F8AA3AE, 0xBC6459C0). Its chain data `0x1ED87D40` (`w1_chain_inst.txt`), its 33 links at `0x1EDD6000`
    /// (`w4_chain_links.txt`) and the limits data `0x1EE045C0` (`w1_limits_inst.txt`), word for word; the cargo of 150 kg
    /// gives the segments' 3025 kg.
    #[test]
    fn the_rebuilds_data_is_the_captures() {
        let mut w = Winch::new(0x4000_002B, record(true), None);
        w.segments = 32;
        w.hook_top = f32::from_bits(0x3E65_1006);
        w.hook_bottom = f32::from_bits(0xBE24_7302);
        w.hang = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [f32::from_bits(0x3B2D_9500), f32::from_bits(0x3F8A_A3AE), f32::from_bits(0xBC64_59C0), 1.0]];
        let d = w.chain_data(true);
        assert_eq!([d.tau, d.damping, d.cfm, d.max_error_distance].map(f32::to_bits), [0x3F19_999A, 0x3F80_0000, 0x324C_CCCD, 0x3DCC_CCCD]);
        let y = |b: u32| [0, b, 0];
        let mut want = vec![([0x3B2D_9500, 0x3F8A_A3AE, 0xBC64_59C0], y(0xBE29_91BA)), (y(0x3E65_1006), y(0xBDA3_D70A))];
        want.extend((2..32).map(|_| (y(0x3DA3_D70A), y(0xBDA3_D70A))));
        want.push((y(0x3DA3_D70A), [0; 3]));
        let got: Vec<([u32; 3], [u32; 3])> = d.links.iter().map(|l| (l.pivot_a.map(f32::to_bits), l.pivot_b.map(f32::to_bits))).collect();
        assert_eq!(got, want);
        let l = w.cargo_limits();
        let f = f32::from_bits;
        let axes = [[0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]];
        let want = RagdollLimits {
            frames: mercs2_physics::hkp::joint::LocalFrames { axes_a: axes, pivot_a: [0.0; 3], axes_b: axes, pivot_b: [0.0; 3] },
            twist: mercs2_physics::hkp::joint::TwistLimit { enabled: true, twist_axis: 0, reference_axis: 1, min_angle: f(0xC049_0FDB), max_angle: f(0x4049_0FDB), tau: f(0x3DCC_CCCD) },
            cone: mercs2_physics::hkp::joint::ConeLimit { enabled: true, axis_a: 0, axis_b: 0, mode: 0, offset_memory: 0x10, min_angle: -100.0, max_angle: f(0x3C8E_FA35), tau: f(0x3DCC_CCCD) },
            plane: mercs2_physics::hkp::joint::ConeLimit { enabled: true, axis_a: 0, axis_b: 1, mode: 1, offset_memory: 0, min_angle: f(0x3C8E_FA35), max_angle: f(0x3C8E_FA35), tau: f(0x3DCC_CCCD) },
        };
        assert_eq!(l, want);
        assert_eq!(segment_inertia_mass(Some(150.0)), 3025.0);
        assert_eq!(segment_inertia_mass(Some(6000.0)), 22500.0);
        assert_eq!(segment_inertia_mass(None), 2500.0);
        assert_eq!(w.hook_center_of_mass(true)[1].to_bits(), 0xBE24_7302);
    }

    /// The copter drop's 6000 ms dump: segment 1 `0x1EF11600` (`ws-release1/w4_seg1_body.txt`) after the rebuild at 3025
    /// kg, on the helicopter's group 0x11; the hook `0x1EF15800` (`w4_hook_body.txt`) on the cargo's group 0x0D, its hull
    /// the captured one (`0x1FD9D350`). Each word the build and the rebuild write.
    #[test]
    fn the_cable_bodies_are_the_captures() {
        let mut s = segment_body(&segment_capsule(), cable_filter(0x11), [1.0, 2.0, 3.0, 0.0]).unwrap();
        let shape = s.shape.clone().unwrap();
        segment_inertia(&mut s.body.motion, &shape, segment_inertia_mass(Some(150.0))).unwrap();
        let m = &s.body.motion;
        assert_eq!((s.collision_filter_info, s.quality_type, m.motion_type), (0x0011_001B, 4, 2));
        assert_eq!(s.allowed_penetration_depth.to_bits(), 0x3C44_9BA6);
        assert_eq!((s.body.material.friction.to_bits(), s.body.material.restitution.to_bits()), (0, 0x3ECC_CCCD));
        assert_eq!((m.linear_damping.to_bits(), m.angular_damping.to_bits(), m.object_radius.to_bits()), (0x3E99_999A, 0x3E99_999A, 0x3E02_557C));
        assert_eq!((m.max_linear_velocity, m.max_angular_velocity, m.deactivation_class), (0x7F, 0x7F, 2));
        assert_eq!(m.inertia_and_mass_inv.map(f32::to_bits), [0x3D9D_76DD, 0x3D9D_76DD, 0x3D9D_76DD, 0x3E4C_CCCD]);
        assert_eq!(m.com_local.map(f32::to_bits), [0, 0x2F96_CEA7, 0xA1B2_BBFF, 0]);

        let hull = mercs2_physics::hkp::shape::ConvexVerticesShape {
            radius: f32::from_bits(0x3D4C_CCCD),
            aabb_half_extents: [0x3E4E_3382, 0x3E14_2CA1, 0x3E4E_3382, 0].map(f32::from_bits),
            aabb_center: [0x349C_0000, 0x3CE5_B0F6, 0xB4BC_0000, 0].map(f32::from_bits),
            rotated_vertices: HOOK_BLOCKS.iter().map(|b| b.map(|r| r.map(f32::from_bits))).collect(),
            num_vertices: 24,
            plane_equations: Vec::new(),
        };
        let c = Cinfo { shape: Some(BodyShape::Convex(Convex::Vertices(hull))), motion_type: 2, quality: 4, ..Cinfo::new() };
        let mut h = construct(c).unwrap();
        let shape = h.shape.clone().unwrap();
        hook_setup(&mut h.body.motion, &shape, f32::from_bits(0xBE24_7302)).unwrap();
        h.collision_filter_info = cable_filter(0x0D);
        let m = &h.body.motion;
        assert_eq!((h.collision_filter_info, m.motion_type), (0x000D_001B, 2));
        assert_eq!((m.linear_damping.to_bits(), m.angular_damping.to_bits(), m.object_radius.to_bits()), (0x3F7D_70A4, 0x3F7D_70A4, 0x3F18_0D0D));
        assert_eq!(m.inertia_and_mass_inv.map(f32::to_bits), [0x3A45_2C6B, 0x3A45_2C6B, 0x3A45_2C6B, 0x3B4C_CCCD]);
        assert_eq!(m.com_local.map(f32::to_bits), [0, 0xBE24_7302, 0, 0]);
    }

    /// The hook's hull at `0x1FD9D3B0`: six blocks of four vertices.
    const HOOK_BLOCKS: [[[u32; 4]; 3]; 6] = [
        [[0xBE4E336E, 0xBE37BB28, 0xBE11CE56, 0xBE11CE55], [0xBD845F2C, 0xBDEEED05, 0xBD845F1E, 0xBD845F1F], [0x33175342, 0x32E62803, 0xBE11CE51, 0x3E11CE55]],
        [[0xBE01EADC, 0xBE01EADC, 0xBDADFEEF, 0xBD761178], [0xBDEEED04, 0xBDEEED04, 0x3E30E2BF, 0x3E30E2C0], [0xBE01EAD7, 0x3E01EADC, 0x33186814, 0x3D761088]],
        [[0xBD761176, 0xB5DB99AB, 0xB5D56D43, 0xB42D8D14], [0x3E30E2BF, 0xBD845E6A, 0xBD845F2B, 0xBDEEED04], [0xBD76107B, 0x3E4E336A, 0xBE4E3399, 0x3E37BB25]],
        [[0xB34E7B1C, 0xB2039048, 0x32C4A8D4, 0x3D761084], [0x3E30E2BF, 0xBDEEED04, 0x3E30E2BD, 0x3E30E2BF], [0x3DADFEEE, 0xBE37BB25, 0xBDADFEEB, 0x3D76116D]],
        [[0x3D761088, 0x3DADFEEE, 0x3E01EADB, 0x3E01EADE], [0x3E30E2BF, 0x3E30E2BE, 0xBDEEED04, 0xBDEEED03], [0xBD76116F, 0xB2B1F272, 0xBE01EADB, 0x3E01EAD6]],
        [[0x3E11CE54, 0x3E11CE59, 0x3E37BB23, 0x3E4E3395], [0xBD845F36, 0xBD845F2F, 0xBDEEED04, 0xBD845E66], [0xBE11CE53, 0x3E11CE4E, 0x31A78427, 0xB2058BD1]],
    ];

    /// Detach twice fires one event: the Lua `DetachCargoFromWinch` after the release finds no cargo.
    #[test]
    fn a_second_detach_is_silent() {
        let mut w = Winch::new(7, record(true), None);
        let mut c = Counted::default();
        let mut out = Vec::new();
        w.update(0.01, &mut c, &mut out).unwrap();
        w.attach(9, &mut c, &mut out).unwrap().unwrap();
        out.clear();
        w.detach(&mut c, &mut out).unwrap();
        w.detach(&mut c, &mut out).unwrap();
        assert_eq!(out, vec![WinchEvent::Winched { owner: 7, cargo: 9, kind: 2 }]);
    }
}
