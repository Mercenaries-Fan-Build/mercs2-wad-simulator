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

use mercs2_formats::bone_controllers::{DoorCouplingRecord, DoorRecord};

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
            angle: 0.785_398_2,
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
