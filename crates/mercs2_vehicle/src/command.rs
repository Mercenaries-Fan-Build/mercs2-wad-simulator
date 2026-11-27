//! The vehicle-control command ring — the transport between control verbs (player input, AI driving
//! states, Lua) and the per-class drive `HandleCommand` switch (`vehicle_code_map.md` §1).
//!
//! The retail PC rings are **standalone multi-consumer broadcast queues** (not fields inside the
//! per-class controller singletons — that was the Xbox layout). Each is a bounded ring of fixed
//! records with a per-record subscriber bitmask; a consumer registers a bit once (`FUN_004068d0`),
//! then each frame fetches records still carrying its bit, clears the bit, and the ring compacts
//! records nobody wants. **Every subscriber sees every command once** — so replay/HUD/network can
//! watch the same stream the drive model reads.
//!
//! Enqueue = `FUN_00538c90` (car/tank ring `0x011C0230`, cap 0x200) / `FUN_00538d20` (boat ring
//! `0x011C2478`, cap 100) / `0x00538C00` (helicopter ring, count `0x011BF450`, cap 100: the body left
//! at `0x538C29` behind the SecuROM jump compares the count with `0x64`). Record layout (`+0` target
//! handle, `+4` command-id, `+8` float payload, `+0xC` aux). The pump `FUN_00532f80` drains the rings
//! each game-layer tick and dispatches by command-id through the per-class switch.

use crate::components::{VehicleClass, VehicleControls};

/// Command IDs — bit-identical Xbox↔PC (`vehicle_code_map.md` §1.5). The hash function that produced
/// them is UNKNOWN, but the constants are exactly what the ring compares against, so we use them
/// verbatim. (CONFIRM-LIVE only for the *hash*, not the values.)
pub mod cmd {
    /// Turn/steer — car `+0x28` (negated), boat `+0x100`. The players' mappers post it positive left.
    pub const TURN: u32 = 0x3483DBF1;
    /// Brake (Lua `CarBrake`) — car `+0x30`.
    pub const BRAKE: u32 = 0x55B8E0A1;
    /// Reverse — car `+0x2C` or `+0x30` by the drive object's `+0x98`, boat brake and reverse `+0xFC`.
    pub const REVERSE: u32 = 0x0490757F;
    /// Accelerate — car `+0x30` or `+0x2C` by `+0x98`, boat throttle `+0xF8`.
    pub const ACCELERATE: u32 = 0x7D3B632C;
    /// Combined accel/brake axis (car, Lua).
    pub const ACCEL_BRAKE: u32 = 0x460C5913;
    /// The car's `+0x38` channel: the car mapper's gated stick y plus W − S + Space − C.
    pub const CAR_38: u32 = 0x574220AC;
    /// Handbrake — car `+0x34`, boat `+0x104`.
    pub const HANDBRAKE: u32 = 0x37086E0A;
    /// ClearControls — zeroes the drive-obj input fields (all classes).
    pub const CLEAR_CONTROLS: u32 = 0x6C5F1491;
    /// Position/focus ping.
    pub const POSITION_PING: u32 = 0x262E1E47;
    /// SpinHeli (Lua only), gated on `vt+0xE0()==4`: the helicopter actor's `+0x2C`.
    pub const SPIN_HELI: u32 = 0x30FBBF64;
    /// The helicopter actor's `+0x28`, `+0x30` and `+0x34` (`FUN_004396C0`), by the words they write.
    pub const HELI_28: u32 = 0xE6FA6B1B;
    pub const HELI_30: u32 = 0x330850A1;
    pub const HELI_34: u32 = 0x11C78A3C;
    /// The helicopter mapper's `SecondarySwitch` press (`0x699A37`); `FUN_004396C0` does not take it.
    pub const HELI_SECONDARY_SWITCH: u32 = 0xB422F25E;
    /// Skid/burnout notification (emitted by the wheel side-force monitor).
    pub const SKID: u32 = 0x9EAEC21D;
}

/// One 0x10-byte ring record (rings 4/5). Consumers key on `id`, filter on `target`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CommandRecord {
    /// `+0` — target vehicle handle ([`crate::components::Vehicle::handle`]).
    pub target: u32,
    /// `+4` — command id (see [`cmd`]).
    pub id: u32,
    /// `+8` — float payload.
    pub payload: f32,
    /// `+0xC` — aux/flags.
    pub aux: u32,
}

impl CommandRecord {
    pub fn new(target: u32, id: u32, payload: f32) -> Self {
        Self { target, id, payload, aux: 0 }
    }
}

/// A standalone multi-consumer broadcast ring (rings 4/5 of §1.2). Capacity is the exe's cap
/// (`0x200` car/tank, `100` boat/heli). Subscriber bits: up to 8 channels (`FUN_004068d0` allocates
/// `1<<n`, max 8).
pub struct CommandRing {
    cap: usize,
    /// Live records; `mask[i]` is the subscriber bitmask still carrying record `i`.
    records: Vec<CommandRecord>,
    mask: Vec<u8>,
    /// Bits currently allocated to consumers (`mask |= 1<<n`).
    allocated: u8,
    /// The `lock` byte (`DAT_011c2458`): while set, enqueues are dropped (the exe's guard). We keep
    /// it for fidelity; the win32 CriticalSection is elided (single sim thread).
    pub locked: bool,
}

impl CommandRing {
    /// The car/tank ring (`0x011C0230`, cap `0x200`).
    pub fn car() -> Self {
        Self::with_capacity(0x200)
    }
    /// The boat ring (`0x011C2478`, cap `100`).
    pub fn boat_heli() -> Self {
        Self::with_capacity(100)
    }
    /// The helicopter ring (`0x011BF450`, cap `100`).
    pub fn helicopter() -> Self {
        Self::with_capacity(100)
    }

    pub fn with_capacity(cap: usize) -> Self {
        Self {
            cap,
            records: Vec::new(),
            mask: Vec::new(),
            allocated: 0,
            locked: false,
        }
    }

    /// Register a consumer, returning its channel bit (`FUN_004068d0`: scan mask, `mask |= 1<<n`).
    /// Up to 8 channels; returns `None` when exhausted.
    pub fn subscribe(&mut self) -> Option<u8> {
        for n in 0..8u8 {
            let bit = 1u8 << n;
            if self.allocated & bit == 0 {
                self.allocated |= bit;
                return Some(bit);
            }
        }
        None
    }

    /// Enqueue a record to **all** current subscribers (`FUN_00538c90`/`FUN_00538d20`): if unlocked
    /// and under cap, append the record tagged with every allocated subscriber bit. Returns whether
    /// it was accepted.
    pub fn enqueue(&mut self, rec: CommandRecord) -> bool {
        if self.locked || self.records.len() >= self.cap {
            return false;
        }
        self.records.push(rec);
        self.mask.push(self.allocated);
        true
    }

    /// Drain the records still carrying `channel`, clearing the bit and compacting records nobody
    /// wants (the per-frame fetch, e.g. `FUN_0040ea90`). Records with other subscribers' bits
    /// survive for those consumers.
    pub fn drain_channel(&mut self, channel: u8) -> Vec<CommandRecord> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.records.len() {
            if self.mask[i] & channel != 0 {
                out.push(self.records[i]);
                self.mask[i] &= !channel;
            }
            if self.mask[i] == 0 {
                // nobody wants it anymore → compact
                self.records.remove(i);
                self.mask.remove(i);
            } else {
                i += 1;
            }
        }
        out
    }

    /// Live record count (for tests / diagnostics).
    pub fn len(&self) -> usize {
        self.records.len()
    }
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

/// Per-class `HandleCommand` switch — writes a drained record into the vehicle's drive-obj fields.
///
/// Car = `FUN_00437300`, heli = `FUN_004396C0`, boat = `FUN_00435790` (`FUN_00441900` is the tank
/// owner's; the car's handler stands in for it here). `payload` is the record's `+8` float. `reverse`
/// is the car's reverse regime ([`crate::components::VehicleRuntime::reverse`]), which the car handler
/// reads as its drive object's `+0x98 == 0`; the other classes do not read it. Returns `true` if the id
/// was recognised for this class.
pub fn handle_command(class: VehicleClass, ctrl: &mut VehicleControls, reverse: bool, rec: &CommandRecord) -> bool {
    match class {
        VehicleClass::Car | VehicleClass::Bike | VehicleClass::Tank => handle_command_car(ctrl, reverse, rec),
        VehicleClass::Helicopter => handle_command_heli(ctrl, rec),
        VehicleClass::Boat => handle_command_boat(ctrl, rec),
        VehicleClass::Jet => false,
    }
}

/// `[0xBEAF3C]`: the combined axis's split.
const ACCEL_BRAKE_SPLIT: f32 = f32::from_bits(0xBC23_D70A);

/// Car/tank `HandleCommand` (`FUN_00437300`, drive obj `actor+0x158`). Each case writes one field:
///
/// * Turn: `+0x28 = clamp(−0.0 − payload, −1, 1)` (`0x4374F2`): the drive object holds positive right
///   for the record's positive left. Then, while the actor's `vt[0x30]()` is true, `+0x28` goes
///   through [`crate::controls::steering_curve`]; what `vt[0x30]` tests is not determined, and the
///   curve is not applied here.
/// * Accelerate to `+0x30`, Reverse to `+0x2C`, while `+0x98 == 0`; the other way round otherwise
///   (`0x4376E0`, `0x4374D0`). With `+0x98 == 0` read as the reverse regime (from the combined axis
///   and the brake: both put a full 1.0 in `+0x30` for the push against the regime's direction, which
///   is a brake), the throttle accelerates and the reverse brakes going forward, and the other way
///   round going backward.
/// * Brake to `+0x30`; Handbrake to `+0x34`; the `+0x38` channel clamped to [−1, 1].
/// * The combined axis `v`: `v ≥ −0.01` gives `{+0x2C = 0, +0x30 = 1}` in the reverse regime, else
///   `{+0x2C = v, +0x30 = 0}`; `v < −0.01` gives `{+0x2C = 0, +0x30 = 1}` going forward, else
///   `{+0x2C = −v, +0x30 = 0}`.
/// * ClearControls zeroes `+0x28..+0x38`.
///
/// A payload whose square is above `1e-4` also zeroes the drive object's `+0x26C` and wakes the body
/// (`0x437330`–`0x437368`), neither of which this model holds.
fn handle_command_car(ctrl: &mut VehicleControls, reverse: bool, rec: &CommandRecord) -> bool {
    let v = rec.payload;
    match rec.id {
        cmd::TURN => ctrl.turn = (-0.0 - v).clamp(-1.0, 1.0),
        cmd::ACCELERATE if reverse => ctrl.brake = v,
        cmd::ACCELERATE => ctrl.accel = v,
        cmd::REVERSE if reverse => ctrl.accel = v,
        cmd::REVERSE => ctrl.brake = v,
        cmd::BRAKE => ctrl.brake = v,
        cmd::HANDBRAKE => ctrl.handbrake = v,
        cmd::CAR_38 => ctrl.channel_38 = v.clamp(-1.0, 1.0),
        cmd::ACCEL_BRAKE => {
            let against = if ACCEL_BRAKE_SPLIT > v { !reverse } else { reverse };
            (ctrl.accel, ctrl.brake) = match (against, ACCEL_BRAKE_SPLIT > v) {
                (true, _) => (0.0, 1.0),
                (false, true) => (-0.0 - v, 0.0),
                (false, false) => (v, 0.0),
            };
        }
        cmd::CLEAR_CONTROLS => {
            ctrl.turn = 0.0;
            ctrl.accel = 0.0;
            ctrl.brake = 0.0;
            ctrl.handbrake = 0.0;
            ctrl.channel_38 = 0.0;
        }
        cmd::POSITION_PING => { /* world-pos ping FUN_008d5ba0/b70 — no drive-state change */ }
        _ => return false,
    }
    true
}

/// Heli `HandleCommand`: the helicopter owner's `FUN_004396C0`, which writes the helicopter actor at
/// `owner+0x140` and stores each payload as it comes; the clear zeroes all four words.
fn handle_command_heli(ctrl: &mut VehicleControls, rec: &CommandRecord) -> bool {
    match rec.id {
        cmd::HELI_28 => ctrl.heli[0] = rec.payload,   // actor +0x28
        cmd::SPIN_HELI => ctrl.heli[1] = rec.payload, // actor +0x2C
        cmd::HELI_30 => ctrl.heli[2] = rec.payload,   // actor +0x30
        cmd::HELI_34 => ctrl.heli[3] = rec.payload,   // actor +0x34
        cmd::CLEAR_CONTROLS => ctrl.heli = [0.0; 4],
        _ => return false,
    }
    true
}

/// Boat `HandleCommand`: the boat owner's `FUN_00435790` (vtable `0xBA9200` slot 77), which writes
/// the boat actor at `owner+0x140` and stores each payload as it comes (`0x435813`, `0x43593E`,
/// `0x435955`, `0x43597A`; the clear at `0x435991`). Before the id is read, a payload that is not
/// 0.0 wakes the actor's body (`0x4357AE`–`0x4357DA`, [`VehicleControls::boat_wake`]).
///
/// The handler's branch for [`cmd::POSITION_PING`] (`0x43582A`–`0x435931`) is not one of these
/// stores: it sets the body's rotation to its heading about the world's up (`0x823BC0`, `0x823980`,
/// `0x8D5BA0`) and its position 3.0 higher (`0x8D5B70`). The ring's pump refuses that record for a
/// boat (`pump_ring` in `system.rs`); here it is an id this function does not take.
fn handle_command_boat(ctrl: &mut VehicleControls, rec: &CommandRecord) -> bool {
    if rec.payload != 0.0 || rec.payload.is_nan() {
        ctrl.boat_wake = true;
    }
    match rec.id {
        cmd::ACCELERATE => ctrl.boat_throttle = rec.payload, // actor +0xF8
        cmd::REVERSE => ctrl.boat_brake = rec.payload,       // actor +0xFC
        cmd::TURN => ctrl.boat_turn = rec.payload,           // actor +0x100
        cmd::HANDBRAKE => ctrl.boat_handbrake = rec.payload, // actor +0x104
        cmd::CLEAR_CONTROLS => {
            ctrl.boat_throttle = 0.0;
            ctrl.boat_brake = 0.0;
            ctrl.boat_turn = 0.0;
            ctrl.boat_handbrake = 0.0;
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: u32, payload: f32) -> CommandRecord {
        CommandRecord { target: 1, id, payload, aux: 0 }
    }

    /// The helicopter's handler (`FUN_004396C0`) takes its own four ids, each to one word of the
    /// actor as it comes, and none of the boat's; the clear zeroes the four.
    #[test]
    fn helicopter_commands_write_its_four_words() {
        let mut c = VehicleControls::default();
        for (id, payload) in [(cmd::HELI_28, 0.25), (cmd::SPIN_HELI, -0.5), (cmd::HELI_30, 0.75), (cmd::HELI_34, -1.0)] {
            assert!(handle_command(VehicleClass::Helicopter, &mut c, false, &record(id, payload)));
        }
        assert_eq!(c.heli, [0.25, -0.5, 0.75, -1.0]);
        for id in [cmd::ACCELERATE, cmd::REVERSE, cmd::TURN, cmd::HANDBRAKE, cmd::HELI_SECONDARY_SWITCH] {
            assert!(!handle_command(VehicleClass::Helicopter, &mut c, false, &record(id, 1.0)), "{id:#x} is not the helicopter's");
        }
        assert!(handle_command(VehicleClass::Helicopter, &mut c, false, &record(cmd::CLEAR_CONTROLS, 0.0)));
        assert_eq!(c.heli, [0.0; 4]);
    }

    /// The boat's handler stores each payload as it comes.
    #[test]
    fn boat_commands_store_raw() {
        let mut c = VehicleControls::default();
        for (id, payload) in [(cmd::ACCELERATE, 0.5), (cmd::REVERSE, 0.25), (cmd::TURN, 2.0), (cmd::HANDBRAKE, 1.0)] {
            assert!(handle_command(VehicleClass::Boat, &mut c, false, &record(id, payload)));
        }
        assert_eq!((c.boat_throttle, c.boat_brake, c.boat_turn, c.boat_handbrake), (0.5, 0.25, 2.0, 1.0));
    }

    /// The boat's handler asks for its body to be woken by a payload that is not 0.0, a NaN and an
    /// id it does not know included, and not by a 0.0 or a −0.0.
    #[test]
    fn a_nonzero_boat_payload_asks_for_the_wake() {
        for (id, payload, wake) in [(cmd::ACCELERATE, 0.0, false), (cmd::TURN, -0.0, false), (cmd::CLEAR_CONTROLS, 0.0, false), (cmd::TURN, -0.5, true), (cmd::HELI_28, 1.0, true), (cmd::ACCELERATE, f32::NAN, true)] {
            let mut c = VehicleControls::default();
            handle_command(VehicleClass::Boat, &mut c, false, &record(id, payload));
            assert_eq!(c.boat_wake, wake, "{id:#x} with {payload}");
        }
    }

    /// The car's handler: Turn negated and clamped (the keyboard's 2 becomes −1), the throttle and
    /// reverse swapped by the regime, the handbrake and the +0x38 channel apart, the combined axis
    /// split at −0.01, and the clear.
    #[test]
    fn car_commands_follow_the_executables_table() {
        let mut c = VehicleControls::default();
        let car = |c: &mut VehicleControls, reverse, id, payload| {
            assert!(handle_command(VehicleClass::Car, c, reverse, &record(id, payload)));
        };
        car(&mut c, false, cmd::TURN, 2.0);
        assert_eq!(c.turn, -1.0);
        car(&mut c, false, cmd::TURN, -0.25);
        assert_eq!(c.turn, 0.25);

        car(&mut c, false, cmd::ACCELERATE, 0.75);
        car(&mut c, false, cmd::REVERSE, 0.5);
        assert_eq!((c.accel, c.brake), (0.75, 0.5));
        car(&mut c, true, cmd::ACCELERATE, 0.25);
        car(&mut c, true, cmd::REVERSE, 1.0);
        assert_eq!((c.accel, c.brake), (1.0, 0.25));

        car(&mut c, false, cmd::HANDBRAKE, 1.0);
        car(&mut c, false, cmd::CAR_38, -2.0);
        assert_eq!((c.handbrake, c.channel_38), (1.0, -1.0));

        car(&mut c, false, cmd::ACCEL_BRAKE, -0.005);
        assert_eq!((c.accel, c.brake), (-0.005, 0.0));
        car(&mut c, false, cmd::ACCEL_BRAKE, -0.5);
        assert_eq!((c.accel, c.brake), (0.0, 1.0));
        car(&mut c, true, cmd::ACCEL_BRAKE, -0.5);
        assert_eq!((c.accel, c.brake), (0.5, 0.0));
        car(&mut c, true, cmd::ACCEL_BRAKE, 0.5);
        assert_eq!((c.accel, c.brake), (0.0, 1.0));

        car(&mut c, false, cmd::CLEAR_CONTROLS, 0.0);
        assert_eq!((c.turn, c.accel, c.brake, c.handbrake, c.channel_38), (0.0, 0.0, 0.0, 0.0, 0.0));
    }
}
