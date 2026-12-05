//! The bone controllers of an entity's `BoneControllerRuntime`: what poses a placed prop's (or a
//! parked vehicle's) nodes through its components. The exe builds every controller class in one
//! builder, `FUN_00683D70`, at activation complete (`FUN_006682F0`). It keeps them in one list
//! sorted by each controller's priority (vtable slot 7). Per frame, two animation jobs walk the list:
//! - `FUN_00695B00` calls each controller's update (slot 2) with the dt accumulated on the runtime
//!   (`+0x6C`).
//! - `FUN_00695D10` sets a pose to the skeleton's reference (`0x878340`) and calls each controller's
//!   pose (slot 5) in list order. Then it builds model space.
//!
//! A clip an `AnimationResponse` started is the animation controller's slot 5 (`0x67B5C0`, priority
//! 8). It copies its sampled locals over every bone whose accumulated track weight exceeds
//! `[0xB977F8]` (1e-4). So it runs after a Door (priority 1), and on a bone both touch the clip wins.
//!
//! Spec and gates: the notes repo's
//! [`prop_behaviours/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/prop_behaviours/README.md)
//! and [`gates.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/prop_behaviours/gates.md)
//! (G2 `door_pose_G2_*.tsv`, G3 `door_update_G3.tsv`).

use std::sync::atomic::{AtomicU32, Ordering};

use mercs2_core::{d3dx, sine};
use mercs2_formats::bone_controllers::{
    mask_classes, AnimationResponseRecord, DoorCouplingRecord, DoorRecord, EntityRecords, ANIMATION_RESPONSE, BUILDER_CLASSES, DOOR, MESSAGE_DEFAULT,
};
use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::orchestrator::{activation_state_of, StateMachine, TemplateStates};

/// A message a controller posts through the exe's deferred post `FUN_004E57D0`: the 16-byte record
/// `{u32 type, u32 entity, u32 door name, u8 flag}`. Door types: 0 open, 1 close (both also
/// received), 2 opening, 3 opened, 4 closing, 5 closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DoorMessage {
    pub kind: u32,
    pub entity: u32,
    pub name: u32,
    pub flag: u8,
}

/// Door message types.
pub mod door_message {
    pub const OPEN: u32 = 0;
    pub const CLOSE: u32 = 1;
    pub const OPENING: u32 = 2;
    pub const OPENED: u32 = 3;
    pub const CLOSING: u32 = 4;
    pub const CLOSED: u32 = 5;
}

/// `pandemic_hash_m2("DanglingState")` and `pandemic_hash_m2("GoneState")`: the two
/// `RuntimeModelState` states (`0x00DF9310`, `GetState` `FUN_004D4680`) under which the message
/// handler `0x683C40` changes the door's state without posting.
pub const DANGLING_STATE: u32 = 0x381B_E6A4;
pub const GONE_STATE: u32 = 0xCA26_1E5B;

/// `f32 [0xDF9ED8]` = π/180 (`0x3C8EFA35`): the ctor's degree conversion (`0x6834E8`).
const DEG_TO_RAD: f32 = f32::from_bits(0x3C8E_FA35);

/// `PgDoorBoneController` (vtable `0xBCD5B0`, 0x4C bytes), field for field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DoorController {
    /// `+0x14` the door name.
    pub name: u32,
    /// `+0x18` the HIER node hash it poses.
    pub node: u32,
    /// `+0x1C` the axis of rotation (or of travel).
    pub axis: [f32; 3],
    /// `+0x28` the open angle: radians for a hinged door built from `TYPE` 0, else as recorded.
    pub angle: f32,
    /// `+0x2C` time to open.
    pub open_time: f32,
    /// `+0x30` time to close.
    pub close_time: f32,
    /// `+0x34` the door's clock.
    pub t: f32,
    /// `+0x38` the coupled door this door closes (`DoorCoupling.PrimaryDoorName` when this door is
    /// the secondary).
    pub couple_close: u32,
    /// `+0x3C` the coupled door this door opens (`SecondaryDoorName` when this door is the primary).
    pub couple_open: u32,
    /// `+0x40` the opening clock at which `couple_open` is sent its open message.
    pub couple_open_at: f32,
    /// `+0x44` the closing clock at which `couple_close` is sent its close message.
    pub couple_close_at: f32,
    /// `+0x48` bit 0 sliding; bits 1–3 the state (0 opening, 1 open, 2 closing, 3 closed); bit 4 the
    /// coupled message is sent; bit 5 no state-change messages.
    pub flags: u32,
}

/// The door states (`+0x48` bits 1–3).
pub mod door_state {
    pub const OPENING: u32 = 0;
    pub const OPEN: u32 = 1;
    pub const CLOSING: u32 = 2;
    pub const CLOSED: u32 = 3;
}

impl DoorController {
    /// The controller's priority (vtable slot 7, `0x63EF20`: `mov eax, 1`).
    pub const PRIORITY: u32 = 1;

    /// `FUN_00683390`, as the builder calls it for `rec` of `entity`. The builder passes
    /// `(entity, TYPE, node, angle, open, close, +0x24 != 0)`, with the name in ECX and `&axis` in
    /// EAX (`FUN_00683D70`).
    /// - Flags: `(old & !9) | (TYPE & 1) | 0x36`, so the door is closed with bits 4 and 5 set.
    ///   `old` is the pool slot's earlier word. No code reads its bits above 5; they are 0 here.
    /// - The `DoorCoupling` walk: a record whose primary is this door sets `couple_open` and
    ///   `couple_open_at`. A record whose secondary is this door sets `couple_close` and
    ///   `couple_close_at = close − PrimaryCloseDelay`. Either match clears bits 4 and 5. The walk
    ///   stops once both are set.
    /// - With `start_open` the ctor posts `{0, entity, name, 0}` (`0x6834BC`).
    /// - With `TYPE == 0` it multiplies the angle by π/180.
    pub fn new(entity: u32, rec: &DoorRecord, couplings: &[DoorCouplingRecord], posts: &mut Vec<DoorMessage>) -> DoorController {
        let mut d = DoorController {
            name: rec.name,
            node: rec.node,
            axis: rec.axis,
            angle: rec.open_angle,
            open_time: rec.time_to_open,
            close_time: rec.time_to_close,
            t: 0.0,
            couple_close: 0,
            couple_open: 0,
            couple_open_at: 0.0,
            couple_close_at: 0.0,
            flags: (rec.kind & 1) | 0x36,
        };
        for c in couplings {
            if c.primary == d.name {
                d.couple_open = c.secondary;
                d.couple_open_at = c.secondary_open_delay;
                d.flags &= 0xFFFF_FFCF;
            } else if c.secondary == d.name {
                d.couple_close = c.primary;
                d.couple_close_at = d.close_time - c.primary_close_delay;
                d.flags &= 0xFFFF_FFCF;
            }
            if d.couple_close != 0 && d.couple_open != 0 {
                break;
            }
        }
        if rec.start_open != 0 {
            posts.push(DoorMessage { kind: door_message::OPEN, entity, name: d.name, flag: 0 });
        }
        if rec.kind == 0 {
            d.angle *= DEG_TO_RAD;
        }
        d
    }

    /// The state, `+0x48` bits 1–3.
    pub fn state(&self) -> u32 {
        (self.flags >> 1) & 7
    }

    /// Whether this is a sliding door (`+0x48` bit 0).
    pub fn sliding(&self) -> bool {
        self.flags & 1 != 0
    }

    /// The update (slot 2, `0x683530`; G3).
    /// - Opening: t += dt. When a `couple_open` door is set, bit 4 was clear on entry and
    ///   t ≥ `couple_open_at`, post `{0, entity, couple_open, 1}` and set bit 4. When t ≥ open
    ///   time: t := close time and the door is open; unless bit 5 is set, post
    ///   `{3, entity, name, 1}` and set bit 5.
    /// - Closing: t −= dt. The `couple_close` door gets `{1, …}` once `couple_close_at` ≥ t. At
    ///   0 ≥ t: t := 0, the door is closed, and `{5, entity, name, 1}` is posted unless bit 5 is set.
    /// - Open and closed: nothing.
    pub fn update(&mut self, dt: f32, entity: u32, posts: &mut Vec<DoorMessage>) {
        let entry = self.flags;
        match self.state() {
            door_state::OPENING => {
                self.t += dt;
                if self.couple_open != 0 && entry & 0x10 == 0 && self.t >= self.couple_open_at {
                    posts.push(DoorMessage { kind: door_message::OPEN, entity, name: self.couple_open, flag: 1 });
                    self.flags |= 0x10;
                }
                if self.t >= self.open_time {
                    self.flags = (self.flags & !0xC) | 2;
                    self.t = self.close_time;
                    if self.flags & 0x20 == 0 {
                        posts.push(DoorMessage { kind: door_message::OPENED, entity, name: self.name, flag: 1 });
                        self.flags |= 0x20;
                    }
                }
            }
            door_state::CLOSING => {
                self.t -= dt;
                if self.couple_close != 0 && entry & 0x10 == 0 && self.couple_close_at >= self.t {
                    posts.push(DoorMessage { kind: door_message::CLOSE, entity, name: self.couple_close, flag: 1 });
                    self.flags |= 0x10;
                }
                if 0.0 >= self.t {
                    self.flags = (self.flags & !8) | 6;
                    self.t = 0.0;
                    if self.flags & 0x20 == 0 {
                        posts.push(DoorMessage { kind: door_message::CLOSED, entity, name: self.name, flag: 1 });
                        self.flags |= 0x20;
                    }
                }
            }
            _ => {}
        }
    }

    /// The message handler (slot 11, `0x683C40`; G3), for a message whose name is this door's.
    /// Open (0) leaves the door opening and close (1) leaves it closing, both with bit 4 clear. The
    /// door posts opening (2) or closing (4) and clears bit 5 only when `model_state`, the entity's
    /// `RuntimeModelState` state of the door's node, exists and is neither [`DANGLING_STATE`] nor
    /// [`GONE_STATE`]. `model_state` is `None` when the entity has no `RuntimeModelState`
    /// (`FUN_00520EF0` found none). Otherwise bit 5 is set and nothing is posted.
    pub fn message(&mut self, msg: &DoorMessage, model_state: Option<u32>, posts: &mut Vec<DoorMessage>) {
        if msg.name != self.name || msg.kind > door_message::CLOSE {
            return;
        }
        let post = matches!(model_state, Some(s) if s != DANGLING_STATE && s != GONE_STATE);
        if post {
            let kind = if msg.kind == door_message::OPEN { door_message::OPENING } else { door_message::CLOSING };
            posts.push(DoorMessage { kind, entity: msg.entity, name: msg.name, flag: msg.flag });
            self.flags &= !0x20;
        } else {
            self.flags |= 0x20;
        }
        if msg.kind == door_message::OPEN {
            self.flags &= !0x1E;
        } else {
            self.flags = (self.flags & !0x1A) | 4;
        }
    }

    /// The pose (slot 5, `0x683670`; G2): the 12 words `{t[4], q[4], s[4]}` the function leaves at the
    /// door bone's local, from the skeleton's reference local `reference` of that bone
    /// (`skeleton + 0x14 + 0x30·bone`, in the same layout).
    /// - M = `D3DXMatrixRotationQuaternion(D3DXQuaternionNormalize(q))` with row 3 = (t, 1);
    ///   S = `D3DXMatrixScaling(s)`; R = `D3DXMatrixMultiply(S, M)` (`0x68E3D0`); qR = `FUN_008231D0(R)`.
    /// - Closed (state 3): translation R row 3, rotation qR.
    /// - Hinged (bit 0 clear): frac = t / (close time in states 1 and 2, else open time); axis
    ///   a = `D3DXVec3TransformNormal(axis, R)`, qA = `FUN_0040B470(a, angle·frac)`; the rotation is
    ///   the product of qA and qR in the operation order of `0x683670`; translation R row 3.
    /// - Sliding (bit 0 set): rotation qR, translation R row 3 + axis · (angle·frac).
    /// - Scale (1, 1, 1) (`[0xB9B664]`) and the fourth words 0 in every state.
    ///
    /// The exe's `D3DXQuaternionNormalize` runs `RSQRTSS`, which the CPU defines; the correctly rounded
    /// reciprocal square root of `mercs2_core::d3dx` stands in for it.
    pub fn pose(&self, reference: &[f32; 12]) -> [f32; 12] {
        let rot = d3dx::matrix_rotation_quaternion(d3dx::quaternion_normalize([reference[4], reference[5], reference[6], reference[7]]));
        let mut m = [0.0f32; 16];
        for (r, row) in rot.iter().enumerate() {
            m[4 * r..4 * r + 3].copy_from_slice(row);
        }
        m[12..16].copy_from_slice(&[reference[0], reference[1], reference[2], 1.0]);
        let r = d3dx::matrix_multiply(&d3dx::matrix_scaling(reference[8], reference[9], reference[10]), &m);
        let qr = d3dx::matrix_to_quaternion(&r);
        let (t, q) = if self.state() == door_state::CLOSED {
            ([r[12], r[13], r[14]], qr)
        } else {
            let span = if matches!(self.state(), door_state::OPEN | door_state::CLOSING) { self.close_time } else { self.open_time };
            let frac = self.t / span;
            if self.sliding() {
                let a = self.angle * frac;
                ([r[12] + self.axis[0] * a, r[13] + self.axis[1] * a, (self.axis[2] * a) + r[14]], qr)
            } else {
                let [rx, ry, rz, rw] = qr;
                let [ax, ay, az, aw] = sine::axis_angle(d3dx::vec3_transform_normal(self.axis, &r), self.angle * frac);
                (
                    [r[12], r[13], r[14]],
                    [
                        ((rw * ax + aw * rx) - az * ry) + ay * rz,
                        ((aw * ry + rw * ay) + az * rx) - rz * ax,
                        ((az * rw - ay * rx) + aw * rz) + ry * ax,
                        ((rw * aw - ax * rx) - ry * ay) - az * rz,
                    ],
                )
            }
        };
        [t[0], t[1], t[2], 0.0, q[0], q[1], q[2], q[3], 1.0, 1.0, 1.0, 0.0]
    }
}

/// The animation controller (`FUN_00693BB0` creates it, vtable `0xBCD358`, 0x18 bytes) of an entity
/// with `AnimationResponse` records: the clips those records start. Its pose (slot 5, `0x67B5C0`) is
/// the clip pose, priority 8.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimationController {
    /// The records whose `Message` is `"default"`: the clips started at activation (`0x668F60`).
    pub default_responses: Vec<AnimationResponseRecord>,
}

impl AnimationController {
    /// The controller's priority (vtable slot 7 of `0xBCD358`).
    pub const PRIORITY: u32 = 8;
}

/// One entry of the `BoneControllerRuntime`'s list.
#[derive(Clone, Debug, PartialEq)]
pub enum BoneController {
    Door(DoorController),
    Animation(AnimationController),
}

impl BoneController {
    /// The controller's priority (vtable slot 7): the list is sorted by it, ascending, and the pose
    /// pass calls each controller's pose in that order.
    pub fn priority(&self) -> u32 {
        match self {
            BoneController::Door(_) => DoorController::PRIORITY,
            BoneController::Animation(_) => AnimationController::PRIORITY,
        }
    }
}

/// A [`BUILDER_CLASSES`] class `FUN_00683D70` builds a controller for that this module does not yet
/// port: its exe class, how many objects of the five retail captures it drives
/// ([`gates/census_driven_nodes.tsv`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/prop_behaviours/gates/census_driven_nodes.tsv),
/// README §1), and the part of `plan.md` that ports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotYetPorted {
    pub class: &'static str,
    pub exe: &'static str,
    pub census: &'static str,
    pub part: &'static str,
}

/// The classes the builder reads whose controller this module builds.
pub const BUILT: [&str; 2] = [DOOR, ANIMATION_RESPONSE];

/// The classes the builder reads whose controller this module does not build. An entity carrying one
/// keeps the reference pose for that controller's nodes; [`BoneControllerRuntime::build`] says so once
/// per class.
pub const KNOWN_NOT_YET_PORTED: [NotYetPorted; 15] = [
    NotYetPorted { class: "BoneCtrlLookAt", exe: "vt 0xBCD6D0, 0x20 B", census: "inside the ~30 vehicles at rest (README §1)", part: "plan part 4 item 6" },
    NotYetPorted { class: "BoneCtrlRotationCopy", exe: "vt 0xBCD718, 0x3C B", census: "no row in README §1", part: "plan part 4 item 6" },
    NotYetPorted { class: "BoneCtrlLocalRotation", exe: "vt 0xBCD640, 0x48 B", census: "1 model, 0x757EAE95 of template 0x8000A166 (README §1)", part: "plan part 4 item 5" },
    NotYetPorted { class: "BoneCtrlLocalTranslation", exe: "vt 0xBCD688, 0x48 B", census: "no row in README §1", part: "plan part 4 (not itemised)" },
    NotYetPorted { class: "BoneCtrlStrapOn", exe: "FUN_00677420, 0x15C B", census: "humans (README §1: not counted among props)", part: "plan part 4 item 6" },
    NotYetPorted { class: "BoneCtrlTentacle", exe: "FUN_00678ED0, 0x90 B", census: "humans (README §1: not counted among props)", part: "plan part 4 item 6" },
    NotYetPorted { class: "BoneCtrlJostle", exe: "FUN_0068D310 path", census: "no row in README §1", part: "plan part 4 item 6" },
    NotYetPorted { class: "BoneCtrlWind", exe: "FUN_0067F870, 0xA0 B", census: "9 palms in the mid-mission capture (README §1)", part: "plan part 4 item 2" },
    NotYetPorted { class: "_CarPhysicsV2", exe: "vt 0xBCD490, 0x268 B", census: "inside the ~30 vehicles at rest (README §1)", part: "plan part 4 item 4" },
    NotYetPorted { class: "_BoatPhysics", exe: "vt 0xBCD4D8, 0x2C B", census: "inside the ~30 vehicles at rest (README §1)", part: "plan part 4 item 4" },
    NotYetPorted { class: "BoneCtrlPhysicsActor", exe: "FUN_006823F0, vt 0xBCD520, 0x3C B", census: "5 objects: pmcoutpost_gate, ocoutpost_wallgate x2, tripodmount, uh1huey (README §1)", part: "plan part 4 item 3" },
    NotYetPorted { class: "Rotor", exe: "vt 0xBCD5F8, 0x2C B", census: "2 objects: uh1huey (4 controllers), md500 (README §1)", part: "plan part 4 item 1" },
    NotYetPorted { class: "BoneCtrlFakeWheel", exe: "vt 0xBCD568, 0x34 B", census: "inside the ~30 vehicles at rest (README §1)", part: "plan part 4 item 4" },
    NotYetPorted { class: "Turret", exe: "activation listener 44, complete 0x668A30", census: "inside the ~30 vehicles at rest (README §1)", part: "plan part 4 item 4" },
    NotYetPorted { class: "VehicleAnimationSet", exe: "activation listener 43, complete 0x668A30", census: "no row in README §1", part: "plan part 4 (not itemised)" },
];

/// `BoneControllerRuntime` `+0x60` bits the builder `FUN_00683D70` sets, each by OR-ing it into the byte
/// (PROVEN, `0x684E95`, `0x685621`, `0x685845`, `0x68589A`, `0x685A0D`). The builder never writes `0x01`,
/// `0x02` or `0x80`; where those are set is OPEN. The bits' names are not known; each is named by its
/// value and the condition that sets it.
pub mod runtime_flags {
    /// `0x684E95`: the entity is found in the table at `0xDF9A..`, and its `+0x22C` object's `+0x90`
    /// object has vtable `0xBCD970`.
    pub const FLAG_0X08: u8 = 0x08;
    /// `0x685A0D`: the call `0x649440` returned non-zero.
    pub const FLAG_0X10: u8 = 0x10;
    /// `0x685621` (a `_CarPhysicsV2` controller, vtable `0xBCD490`), `0x685845` (a `_BoatPhysics`
    /// controller, vtable `0xBCD4D8`, when the record's `+0xE0` is not 0), `0x68589A` (a
    /// `BoneCtrlPhysicsActor` controller, vtable `0xBCD520`).
    pub const FLAG_0X20: u8 = 0x20;
}

/// The exe's `BoneControllerRuntime` object (`FUN_00683D70`'s `this`, vtable `0xDF9C90`, 0x8C bytes),
/// of one entity: its controllers in priority order, its flags byte, and the door messages posted and
/// not yet delivered.
///
/// PROVEN from the five retail captures: every `BoneControllerRuntime` record (294 of them) holds a
/// pointer to an object with vtable `0xDF9C90`; its controller list head is at `+0x14` and its count at
/// `+0x24`.
#[derive(Clone, Debug, PartialEq)]
pub struct BoneControllerRuntime {
    entity: u32,
    flags: u8,
    controllers: Vec<BoneController>,
    unported: u32,
    posts: Vec<DoorMessage>,
}

/// The [`KNOWN_NOT_YET_PORTED`] classes already announced in this process.
static ANNOUNCED: AtomicU32 = AtomicU32::new(0);

impl BoneControllerRuntime {
    /// `FUN_00683D70` for `entity` with `records`: one controller per record of each built class, in a
    /// list sorted ascending by priority (equal priorities keep the builder's order: the order of the
    /// records, INFERRED), and `+0x60` flags 0 (`mov byte [ebx+0x60], 0` at `0x683DD4`, PROVEN).
    ///
    /// A class of `records` on [`KNOWN_NOT_YET_PORTED`] builds no controller, is listed by
    /// [`Self::unported`], and is announced on stderr once per process. A class on neither list is an
    /// error naming the class hash and the entity, as is a class bit past [`BUILDER_CLASSES`].
    pub fn build(entity: u32, records: &EntityRecords) -> Result<BoneControllerRuntime, String> {
        let mut rt = BoneControllerRuntime { entity, flags: 0, controllers: Vec::new(), unported: 0, posts: Vec::new() };
        if records.classes >> BUILDER_CLASSES.len() != 0 {
            return Err(format!("entity 0x{entity:08X}: class mask 0x{:08X} names a class past the builder's {}", records.classes, BUILDER_CLASSES.len()));
        }
        for class in mask_classes(records.classes) {
            let hash = pandemic_hash_m2(class);
            if BUILT.contains(&class) {
                continue;
            }
            match KNOWN_NOT_YET_PORTED.iter().position(|n| n.class == class) {
                Some(k) => {
                    let bit = 1u32 << BUILDER_CLASSES.iter().position(|c| *c == class).expect("a mask class is a builder class");
                    rt.unported |= bit;
                    if ANNOUNCED.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
                        let n = &KNOWN_NOT_YET_PORTED[k];
                        eprintln!("[bone-controllers] {} (0x{hash:08X}; exe {}; census {}; {}) is not ported: entity 0x{entity:08X} keeps the reference pose for it", n.class, n.exe, n.census, n.part);
                    }
                }
                None => return Err(format!("entity 0x{entity:08X}: bone-controller class {class} (0x{hash:08X}) is neither built nor on the known-not-yet-ported list")),
            }
        }
        if records.carries(DOOR) {
            if records.doors.is_empty() {
                return Err(format!("entity 0x{entity:08X}: its class mask names Door but it has no Door record"));
            }
            for d in &records.doors {
                rt.controllers.push(BoneController::Door(DoorController::new(entity, d, &records.door_couplings, &mut rt.posts)));
            }
        }
        if records.carries(ANIMATION_RESPONSE) {
            let default_responses: Vec<AnimationResponseRecord> = records.animation_responses.iter().filter(|r| r.message == MESSAGE_DEFAULT).copied().collect();
            if !default_responses.is_empty() {
                rt.controllers.push(BoneController::Animation(AnimationController { default_responses }));
            }
        }
        rt.controllers.sort_by_key(BoneController::priority);
        Ok(rt)
    }

    /// The entity.
    pub fn entity(&self) -> u32 {
        self.entity
    }

    /// The controllers, in the order the pose pass calls them.
    pub fn controllers(&self) -> &[BoneController] {
        &self.controllers
    }

    /// The `+0x60` flags byte.
    pub fn flags(&self) -> u8 {
        self.flags
    }

    /// Whether every bit of `bits` is set in the flags byte.
    pub fn has_flags(&self, bits: u8) -> bool {
        self.flags & bits == bits
    }

    /// OR `bits` into the flags byte, as the builder and the code that sets `0x01`, `0x02`, `0x04` and
    /// `0x80` do.
    pub fn or_flags(&mut self, bits: u8) {
        self.flags |= bits;
    }

    /// Clear `bits` of the flags byte: `FUN_006945C0` clears `0x04` on every record at every exit
    /// (`0x6947C6`, `0x694A8D`, `0x694AAF`, `0x694ACD`) and writes `0x01` and `0x02` (`0x694A38`).
    pub fn clear_flags(&mut self, bits: u8) {
        self.flags &= !bits;
    }

    /// The [`KNOWN_NOT_YET_PORTED`] classes this entity carries, in builder order.
    pub fn unported(&self) -> Vec<&'static str> {
        mask_classes(self.unported)
    }

    /// The door messages the controllers posted since the last call (a door built with its start-open
    /// word posts one when it is built).
    pub fn take_posts(&mut self) -> Vec<DoorMessage> {
        std::mem::take(&mut self.posts)
    }

    /// Post `msg` to this entity's doors, as a message sent to the entity reaches the deferred post
    /// (`FUN_004E57D0`): it waits with the messages the doors posted and is delivered by the next
    /// [`Self::deliver`] pass.
    pub fn post(&mut self, msg: DoorMessage) {
        self.posts.push(msg);
    }

    /// The update pass (`FUN_00695B00`): each controller's update (slot 2) with `dt`, in list order.
    pub fn update(&mut self, dt: f32) {
        let entity = self.entity;
        for c in &mut self.controllers {
            if let BoneController::Door(d) = c {
                d.update(dt, entity, &mut self.posts);
            }
        }
    }

    /// Deliver `msg` to every controller (slot 11); `model_state` is the entity's `RuntimeModelState`
    /// state of the node of each door named by `msg` (see [`DoorController::message`]).
    pub fn deliver(&mut self, msg: &DoorMessage, model_state: impl Fn(u32) -> Option<u32>) {
        for c in &mut self.controllers {
            if let BoneController::Door(d) = c {
                let state = model_state(d.node);
                d.message(msg, state, &mut self.posts);
            }
        }
    }
}

/// What `GetState` (`FUN_004D4680`) answers the Door message handler for the door's `node` of `entity`
/// (the `model_state` of [`BoneControllerRuntime::deliver`]).
///
/// The answer is known only while the entity's machine stands where activation left it:
/// [`activation_state_of`]. `machine_moved` is the caller's knowledge that a state change has reached
/// the entity since (a damage message delivered, a `SetState`); nothing here can follow the machine
/// further, so a model with a machine whose machine moved is an error naming the entity and the node.
/// A model with no machine has no `RuntimeModelState` to move: `Ok(None)`.
pub fn door_model_state(entity: u32, machine: Option<&StateMachine>, template: &TemplateStates, node: u32, machine_moved: bool) -> Result<Option<u32>, String> {
    if machine.is_some() && machine_moved {
        return Err(format!(
            "entity 0x{entity:08X}: its model's state machine has moved since activation, so GetState (FUN_004D4680) of door node 0x{node:08X} is not known (plan part 3 ports node states after activation)"
        ));
    }
    Ok(activation_state_of(machine, template, node))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> u32 {
        u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    fn controller(flags: u32, t: u32, open: u32, close: u32, couple_open: u32, couple_close: u32, thr_open: u32, thr_close: u32) -> DoorController {
        DoorController {
            name: 0x1BC8_ADC4,
            node: 0x5E99_F424,
            axis: [1.0, 0.0, 0.0],
            angle: std::f32::consts::FRAC_PI_4,
            open_time: f32::from_bits(open),
            close_time: f32::from_bits(close),
            t: f32::from_bits(t),
            couple_close,
            couple_open,
            couple_open_at: f32::from_bits(thr_open),
            couple_close_at: f32::from_bits(thr_close),
            flags,
        }
    }

    fn posts(s: &str) -> Vec<DoorMessage> {
        if s == "-" {
            return Vec::new();
        }
        s.split(';')
            .map(|p| {
                let f: Vec<&str> = p.split('/').collect();
                DoorMessage { kind: f[0].parse().unwrap(), entity: hex(f[1]), name: hex(f[2]), flag: f[3].parse().unwrap() }
            })
            .collect()
    }

    /// G3: the update `0x683530` and the message handler `0x683C40` give, row for row, the flags,
    /// clock and posts the exe's own bytes give (`gate_data/prop_behaviours/door_update_G3.tsv`,
    /// generated by the notes' `door_update_gate.py`). The clock is compared bit for bit.
    #[test]
    fn g3_update_and_message_match_the_exe_row_for_row() {
        let table = include_str!("../gate_data/prop_behaviours/door_update_G3.tsv");
        let mut rows = 0;
        let mut declared = None;
        for line in table.lines() {
            if let Some(n) = line.strip_prefix("#rows\t") {
                declared = Some(n.parse::<usize>().unwrap());
                continue;
            }
            if line.starts_with('#') {
                continue;
            }
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c.len(), 17, "{line}");
            let (flags, t, open, close) = (hex(c[2]), hex(c[3]), hex(c[5]), hex(c[6]));
            let mut got = Vec::new();
            let d = match c[1] {
                "update" => {
                    let mut d = controller(flags, t, open, close, hex(c[7]), hex(c[8]), hex(c[9]), hex(c[10]));
                    d.update(f32::from_bits(hex(c[4])), 0x000C_C784, &mut got);
                    d
                }
                "message" => {
                    let mut d = controller(flags, t, open, close, 0, 0, 0, 0);
                    let m: Vec<&str> = c[11].split('/').collect();
                    let msg = DoorMessage { kind: m[0].parse().unwrap(), entity: 0x000C_C784, name: hex(m[1]), flag: m[2].parse().unwrap() };
                    let state = if c[12] == "1" { Some(hex(c[13])) } else { None };
                    d.message(&msg, state, &mut got);
                    d
                }
                other => panic!("row kind {other}"),
            };
            assert_eq!(d.flags, hex(c[14]), "flags: {line}");
            assert_eq!(d.t.to_bits(), hex(c[15]), "t: {line}");
            assert_eq!(got, posts(c[16]), "posts: {line}");
            rows += 1;
        }
        assert_eq!(Some(rows), declared, "every row of the table was checked");
        assert!(rows > 1000, "{rows} rows");
    }

    /// G2: `0x683670` executed byte for byte (the generator runs the exe's bytes and the capture's
    /// `d3dx9_36` module, hooking no import) on the new-game capture (the NG spotlights) and the
    /// flying-winch capture (the WI sliding and hinged doors), with the door's state, clock, axis and
    /// angle as recorded or replaced by the synthetic rows. Each row's 12 output words match bit for bit.
    ///
    /// `RSQRTSS` inside `D3DXQuaternionNormalize` is CPU-defined and in neither image: the generator
    /// returns the correctly rounded reciprocal square root, as `mercs2_core::d3dx` does. The `refrot_*`
    /// rows (`rsqrt_sensitive` = 1: the reference rotation is a synthetic (1, 2, 3, 4)/√30, so the
    /// normalisation's last ulp reaches the output) hold only under that stand-in; they are not facts
    /// about the exe, and are counted apart.
    #[test]
    fn g2_pose_matches_the_exe_row_for_row() {
        let words = |s: &str| -> Vec<u32> { s.split(' ').map(hex).collect() };
        let f = |w: &[u32]| -> Vec<f32> { w.iter().map(|b| f32::from_bits(*b)).collect() };
        let mut rows = 0;
        let mut stand_in_rows = 0;
        for (table, want_rows) in [
            (include_str!("../gate_data/prop_behaviours/door_pose_G2_NG.tsv"), 17),
            (include_str!("../gate_data/prop_behaviours/door_pose_G2_WI.tsv"), 56),
        ] {
            let mut declared = None;
            let mut n = 0;
            for line in table.lines() {
                if let Some(c) = line.strip_prefix("#rows\t") {
                    declared = Some(c.parse::<usize>().unwrap());
                    continue;
                }
                if line.starts_with('#') {
                    continue;
                }
                let c: Vec<&str> = line.split('\t').collect();
                assert_eq!(c.len(), 18, "{line}");
                let (state, sliding) = (c[6].parse::<u32>().unwrap(), c[8].parse::<u32>().unwrap());
                let axis = f(&words(c[9]));
                let door = DoorController {
                    name: hex(&c[2][2..]),
                    node: hex(&c[3][2..]),
                    axis: [axis[0], axis[1], axis[2]],
                    angle: f32::from_bits(hex(c[10])),
                    open_time: f32::from_bits(hex(c[11])),
                    close_time: f32::from_bits(hex(c[12])),
                    t: f32::from_bits(hex(c[7])),
                    couple_close: 0,
                    couple_open: 0,
                    couple_open_at: 0.0,
                    couple_close_at: 0.0,
                    flags: (state << 1) | sliding,
                };
                let reference: [f32; 12] = f(&words(c[13])).try_into().unwrap();
                let got: Vec<u32> = door.pose(&reference).iter().map(|x| x.to_bits()).collect();
                assert_eq!(got, words(c[14]), "{}: {line}", c[5]);
                if c[16] == "1" {
                    assert!(c[5].starts_with("refrot_"), "{}", c[5]);
                    stand_in_rows += 1;
                }
                n += 1;
            }
            assert_eq!(Some(n), declared);
            assert_eq!(n, want_rows);
            rows += n;
        }
        assert_eq!(rows, 73);
        assert_eq!(stand_in_rows, 15, "the rows that hold only under the correctly rounded RSQRTSS stand-in");
    }

    /// The ctor `FUN_00683390` on the spotlight's own Door: closed, bits 4 and 5 set, 45 degrees
    /// as the capture's 0.7853982 rad (`0x3F490FDB`), and the start-open post.
    #[test]
    fn the_ctor_converts_degrees_and_posts_the_start_open() {
        let rec = DoorRecord { kind: 0, name: 0x1BC8_ADC4, node: 0x5E99_F424, axis: [1.0, 0.0, 0.0], open_angle: 45.0, time_to_open: 1.5, time_to_close: 1.5, start_open: 1 };
        let mut posts = Vec::new();
        let d = DoorController::new(0x000C_C784, &rec, &[], &mut posts);
        assert_eq!(d.flags & 0x3F, 0x36);
        assert_eq!(d.state(), door_state::CLOSED);
        assert_eq!(d.angle.to_bits(), 0x3F49_0FDB);
        assert_eq!(posts, vec![DoorMessage { kind: door_message::OPEN, entity: 0x000C_C784, name: 0x1BC8_ADC4, flag: 0 }]);
        let slide = DoorRecord { kind: 1, open_angle: 2.4, ..rec };
        let s = DoorController::new(1, &slide, &[], &mut Vec::new());
        assert!(s.sliding());
        assert_eq!(s.angle, 2.4, "a sliding door keeps its distance");
    }

    fn spotlight_records() -> EntityRecords {
        use mercs2_formats::bone_controllers::class_mask;
        EntityRecords {
            classes: class_mask([DOOR, ANIMATION_RESPONSE].into_iter()),
            doors: vec![DoorRecord { kind: 0, name: 0x1BC8_ADC4, node: 0x5E99_F424, axis: [1.0, 0.0, 0.0], open_angle: 45.0, time_to_open: 1.5, time_to_close: 1.5, start_open: 1 }],
            door_couplings: Vec::new(),
            animation_responses: vec![AnimationResponseRecord { name: 0xF762_18DD, message_type: 0, message: MESSAGE_DEFAULT, animation: 0x68C0_FEB2, looped: 1 }],
        }
    }

    /// The spotlight's runtime (NG capture: one Door at 45 degrees and one animation controller, two
    /// in all): the Door first (priority 1), the animation controller after it (priority 8), flags 0,
    /// and the Door's start-open post waiting.
    #[test]
    fn the_spotlight_builds_a_door_then_an_animation_controller() {
        let mut rt = BoneControllerRuntime::build(0x000C_C784, &spotlight_records()).unwrap();
        assert_eq!(rt.controllers().len(), 2);
        assert!(matches!(rt.controllers()[0], BoneController::Door(_)));
        assert!(matches!(rt.controllers()[1], BoneController::Animation(_)));
        assert!(rt.controllers().windows(2).all(|w| w[0].priority() <= w[1].priority()));
        assert_eq!(rt.flags(), 0, "mov byte [ebx+0x60], 0 at 0x683DD4");
        assert!(rt.unported().is_empty());
        assert_eq!(rt.take_posts(), vec![DoorMessage { kind: door_message::OPEN, entity: 0x000C_C784, name: 0x1BC8_ADC4, flag: 0 }]);
        assert!(rt.take_posts().is_empty());
    }

    /// An `AnimationResponse` whose `Message` is not `"default"` starts no clip at activation.
    #[test]
    fn only_default_responses_make_the_animation_controller() {
        let mut r = spotlight_records();
        r.animation_responses[0].message = 0x1234;
        let rt = BoneControllerRuntime::build(1, &r).unwrap();
        assert_eq!(rt.controllers().len(), 1);
    }

    /// The flags byte gains bits through `or_flags` and loses only the bits `clear_flags` names.
    #[test]
    fn flags_accumulate_and_clear() {
        let mut rt = BoneControllerRuntime::build(1, &spotlight_records()).unwrap();
        rt.or_flags(runtime_flags::FLAG_0X08);
        rt.or_flags(runtime_flags::FLAG_0X20);
        assert_eq!(rt.flags(), 0x28);
        assert!(rt.has_flags(0x20) && !rt.has_flags(0x10));
        rt.or_flags(0x04);
        rt.clear_flags(0x04);
        assert_eq!(rt.flags(), 0x28);
        rt.clear_flags(0x28);
        assert_eq!(rt.flags(), 0);
    }

    /// Every class the builder reads is built or on the not-yet-ported list, exactly once, and a class
    /// on the list builds no controller but is reported.
    #[test]
    fn every_builder_class_is_built_or_listed() {
        for c in BUILDER_CLASSES {
            let built = BUILT.contains(&c);
            let listed = KNOWN_NOT_YET_PORTED.iter().filter(|n| n.class == c).count();
            assert_eq!(usize::from(built) + listed, 1, "{c}");
        }
        for n in &KNOWN_NOT_YET_PORTED {
            assert!(BUILDER_CLASSES.contains(&n.class), "{}", n.class);
        }
        for c in BUILDER_CLASSES {
            let records = EntityRecords { classes: mercs2_formats::bone_controllers::class_mask(std::iter::once(c)), ..spotlight_records() };
            let records = if BUILT.contains(&c) { records } else { EntityRecords { doors: Vec::new(), animation_responses: Vec::new(), ..records } };
            let rt = BoneControllerRuntime::build(7, &records).unwrap_or_else(|e| panic!("{c}: {e}"));
            assert_eq!(rt.unported(), if BUILT.contains(&c) { Vec::new() } else { vec![c] }, "{c}");
        }
    }

    /// A class bit that is on neither list is an error naming the entity (and, for a named class,
    /// its hash).
    #[test]
    fn a_class_on_neither_list_is_an_error() {
        let e = BoneControllerRuntime::build(0x00AB_CDEF, &EntityRecords { classes: 1 << BUILDER_CLASSES.len(), ..Default::default() }).unwrap_err();
        assert!(e.contains("0x00ABCDEF"), "{e}");
        let e = BoneControllerRuntime::build(0x00AB_CDEF, &EntityRecords { classes: class_bits(DOOR), ..Default::default() }).unwrap_err();
        assert!(e.contains("Door"), "{e}");
    }

    fn class_bits(c: &str) -> u32 {
        mercs2_formats::bone_controllers::class_mask(std::iter::once(c))
    }

    /// Messages reach the doors with each door's own node state, and the update pass runs the clocks.
    #[test]
    fn messages_and_updates_reach_the_doors() {
        let mut rt = BoneControllerRuntime::build(0x000C_C784, &spotlight_records()).unwrap();
        rt.take_posts();
        let open = DoorMessage { kind: door_message::OPEN, entity: 0x000C_C784, name: 0x1BC8_ADC4, flag: 0 };
        rt.deliver(&open, |node| {
            assert_eq!(node, 0x5E99_F424);
            Some(1)
        });
        assert_eq!(rt.take_posts(), vec![DoorMessage { kind: door_message::OPENING, entity: 0x000C_C784, name: 0x1BC8_ADC4, flag: 0 }]);
        rt.update(2.0);
        assert_eq!(rt.take_posts(), vec![DoorMessage { kind: door_message::OPENED, entity: 0x000C_C784, name: 0x1BC8_ADC4, flag: 1 }]);
        let BoneController::Door(d) = &rt.controllers()[0] else { panic!("door first") };
        assert_eq!(d.state(), door_state::OPEN);
    }

    /// A model with a machine whose machine moved after activation is an unknown answer, an error
    /// naming the entity and the node; an unmoved machine answers as activation left it, and a model
    /// without a machine has no state to ask.
    #[test]
    fn a_moved_machine_is_an_unknown_model_state() {
        use mercs2_formats::orchestrator::{StateDef, SwitchNodeDef, STATE_PRISTINE};
        let node = SwitchNodeDef { name_hash: 0xAAAA, states: vec![StateDef { name_hash: STATE_PRISTINE, enter: Vec::new(), exit: Vec::new() }] };
        let sm = StateMachine { switch_slots: Vec::new(), nodes: vec![node] };
        let t = TemplateStates::new();
        assert_eq!(door_model_state(1, Some(&sm), &t, 0xAAAA, false), Ok(Some(STATE_PRISTINE)));
        assert_eq!(door_model_state(1, Some(&sm), &t, 0xBBBB, false), Ok(Some(0)));
        assert_eq!(door_model_state(1, None, &t, 0xAAAA, true), Ok(None));
        let e = door_model_state(0x000C_C784, Some(&sm), &t, 0xBBBB, true).unwrap_err();
        assert!(e.contains("0x000CC784") && e.contains("0x0000BBBB"), "{e}");
    }

    /// The coupling walk: primary → `couple_open` at the secondary-open delay; secondary →
    /// `couple_close` at close − the primary-close delay; each match clears bits 4 and 5.
    #[test]
    fn the_ctor_reads_its_couplings() {
        let rec = DoorRecord { kind: 0, name: 0xA, node: 1, axis: [0.0, 1.0, 0.0], open_angle: 90.0, time_to_open: 0.5, time_to_close: 0.5, start_open: 0 };
        let couplings = [
            DoorCouplingRecord { primary: 0xA, secondary: 0xB, primary_close_delay: 0.1, secondary_open_delay: 0.2 },
            DoorCouplingRecord { primary: 0xC, secondary: 0xA, primary_close_delay: 0.1, secondary_open_delay: 0.3 },
        ];
        let d = DoorController::new(9, &rec, &couplings, &mut Vec::new());
        assert_eq!((d.couple_open, d.couple_open_at), (0xB, 0.2));
        assert_eq!((d.couple_close, d.couple_close_at), (0xC, 0.5 - 0.1));
        assert_eq!(d.flags & 0x30, 0);
    }
}
