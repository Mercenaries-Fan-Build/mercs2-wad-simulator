//! The brake and reverse lamp rule `FUN_00514250` (PC v1.0) and its message scan `FUN_00514120`.
//!
//! `FUN_00514120` drains its own subscriber channel of the car/tank ring `0x011C0230` and, for each
//! target key in a batch, calls `FUN_00514250(key, param_1, param_2)`, which decides the lit state of
//! part 1 (LightBrake) and part 2 (LightReverse) and sends only a change to the switch `0x5139D0`.
//!
//! Slot names (owner = `FUN_00432740(key)`, the entity's owner object; proofs in
//! `handoff/parity/HANDOVER_LIGHTS_14.md`):
//! * `vf+0xE0` = owner kind (`0x646200` returns 2 for the car owner, `0x69F800` 3 for the tank owner);
//! * `vf+0x34` (`0x430950`) = linear velocity (`vf+0x4C`, body `+0x1A0`) dotted with the body's
//!   local +Z axis (`vf+0x54`, `0x4309D0`): the signed forward speed;
//! * `vf+0x13C` (`0x437230`) = drive object present and `vf+0x34() < 0`: moving backward;
//! * `vf+0x140` (`0x4371C0`) = drive object `+0x30`: the brake input;
//! * `a[0x56]` (`+0x158`) = the car's drive object (CarPhysicsV2 action), `+0x34` its handbrake;
//! * `a[0x50]` (`+0x140`) = the tank's actor, `+0x28` its throttle (`FUN_00441900` writes it from
//!   `0x7D3B632C` and clears it on `0x6C5F1491`).

use crate::command::{cmd, CommandRecord};

/// `[0x00B9B690]`.
pub const T0: f32 = 0.0;
/// `[0x00B92B58]` (bytes `CDCCCC3D`).
pub const T1: f32 = 0.1;

/// Bit 3 of the record's flag byte: part 1 lit.
pub const BIT_BRAKE: u8 = 0x08;
/// Bit 5 of the record's flag byte: part 2 lit.
pub const BIT_REVERSE: u8 = 0x20;

/// What `FUN_00514250` reads of a wheeled owner (kind 2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheeledInputs {
    /// `vf+0x13C() != 0`.
    pub moving_backward: bool,
    /// `vf+0x140()`.
    pub brake_input: f32,
    /// `[a[0x56] + 0x34]` when `a[0x56]` is not null.
    pub handbrake: Option<f32>,
}

/// What it reads of a tracked owner (kind 3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackedInputs {
    /// `[a[0x50] + 0x28]`, 0 when `a[0x50]` is null.
    pub throttle: f32,
    /// `vf+0x34()`.
    pub forward_speed: f32,
}

/// The owner kind and its inputs; other kinds return at once (nothing changes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OwnerInputs {
    Wheeled(WheeledInputs),
    Tracked(TrackedInputs),
}

/// The wanted `(brake, reverse)` lit states, after `param_2` (`off`) forced both to 0.
pub fn lamp_wanted(inputs: OwnerInputs, param_1: f32, off: bool) -> (bool, bool) {
    let (brake, reverse) = match inputs {
        OwnerInputs::Wheeled(w) => {
            let reverse = w.moving_backward && param_1 > T0;
            let brake = !reverse && (w.brake_input > 0.0 || w.handbrake.is_some_and(|h| h > T0));
            (brake, reverse)
        }
        OwnerInputs::Tracked(t) => {
            let big = t.throttle.abs() >= T1;
            let eff = if big { t.throttle } else { 0.0 };
            let neg = big && 0.0 > eff;
            if eff > 0.0 {
                if t.forward_speed < 0.0 {
                    (false, true)
                } else {
                    (true, false)
                }
            } else {
                (neg && t.forward_speed < 0.0, false)
            }
        }
    };
    if off {
        (false, false)
    } else {
        (brake, reverse)
    }
}

/// A change to send to the switch `0x5139D0`: `(part, on)`.
pub type PartSwitch = (u32, bool);

/// The flag byte after `FUN_00514250` and the switches it sends, part 1 first, only on a change.
pub fn apply_wanted(flags: &mut u8, brake: bool, reverse: bool) -> Vec<PartSwitch> {
    let mut out = Vec::new();
    if (*flags & BIT_BRAKE != 0) != brake {
        *flags = (*flags & !BIT_BRAKE) | if brake { BIT_BRAKE } else { 0 };
        out.push((1, brake));
    }
    if (*flags & BIT_REVERSE != 0) != reverse {
        *flags = (*flags & !BIT_REVERSE) | if reverse { BIT_REVERSE } else { 0 };
        out.push((2, reverse));
    }
    out
}

/// One call `FUN_00514120` makes of `FUN_00514250`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LampCall {
    pub key: u32,
    pub param_1: f32,
    pub off: bool,
}

/// `FUN_00514120`'s scan of one drained batch: per distinct target key (first occurrence order), `param_1`
/// is the payload of the last `0x0490757F` record at or after that key's first record and `off` is whether
/// the last `0x6C5F1491` payload is above 0; both carry over from the previous key of the batch (they are
/// set to 0 once per batch, `0x514170`/`0x514176`). A record of any other id (`0x55B8E0A1` included) only
/// marks the key as seen.
pub fn scan_batch(records: &[CommandRecord]) -> Vec<LampCall> {
    let mut seen = vec![false; records.len()];
    let mut param_1 = 0.0f32;
    let mut off = false;
    let mut out = Vec::new();
    for i in 0..records.len() {
        if seen[i] {
            continue;
        }
        let key = records[i].target;
        for j in i..records.len() {
            if !seen[j] && records[j].target == key {
                match records[j].id {
                    cmd::REVERSE => param_1 = records[j].payload,
                    cmd::CLEAR_CONTROLS => off = records[j].payload > 0.0,
                    _ => {}
                }
                seen[j] = true;
            }
        }
        out.push(LampCall { key, param_1, off });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wheeled(back: bool, brake: f32, hb: Option<f32>) -> OwnerInputs {
        OwnerInputs::Wheeled(WheeledInputs { moving_backward: back, brake_input: brake, handbrake: hb })
    }
    fn tracked(throttle: f32, v: f32) -> OwnerInputs {
        OwnerInputs::Tracked(TrackedInputs { throttle, forward_speed: v })
    }

    #[test]
    fn wheeled_branches() {
        // reverse: backward and param_1 above T0.
        assert_eq!(lamp_wanted(wheeled(true, 0.0, None), 0.5, false), (false, true));
        // reverse wins over a brake input.
        assert_eq!(lamp_wanted(wheeled(true, 1.0, Some(1.0)), 0.5, false), (false, true));
        // backward but param_1 not above T0 (equal): no reverse, the brake input shows.
        assert_eq!(lamp_wanted(wheeled(true, 1.0, None), 0.0, false), (true, false));
        // not backward: param_1 irrelevant.
        assert_eq!(lamp_wanted(wheeled(false, 0.0, None), 1.0, false), (false, false));
        // brake input, handbrake above T0, handbrake at T0, no drive object.
        assert_eq!(lamp_wanted(wheeled(false, 0.2, None), 0.0, false), (true, false));
        assert_eq!(lamp_wanted(wheeled(false, 0.0, Some(0.1)), 0.0, false), (true, false));
        assert_eq!(lamp_wanted(wheeled(false, 0.0, Some(0.0)), 0.0, false), (false, false));
        assert_eq!(lamp_wanted(wheeled(false, -1.0, None), 0.0, false), (false, false));
        // off forces both.
        assert_eq!(lamp_wanted(wheeled(true, 1.0, Some(1.0)), 1.0, true), (false, false));
    }

    #[test]
    fn tracked_branches() {
        // throttle forward: speed >= 0 brake lamp, speed < 0 reverse lamp.
        assert_eq!(lamp_wanted(tracked(0.5, 1.0), 0.0, false), (true, false));
        assert_eq!(lamp_wanted(tracked(0.5, 0.0), 0.0, false), (true, false));
        assert_eq!(lamp_wanted(tracked(0.5, -1.0), 0.0, false), (false, true));
        // below the threshold counts as 0: nothing, whatever the speed.
        assert_eq!(lamp_wanted(tracked(0.05, -1.0), 0.0, false), (false, false));
        assert_eq!(lamp_wanted(tracked(-0.05, -1.0), 0.0, false), (false, false));
        // exactly T1 counts as big.
        assert_eq!(lamp_wanted(tracked(T1, 1.0), 0.0, false), (true, false));
        assert_eq!(lamp_wanted(tracked(-T1, -1.0), 0.0, false), (true, false));
        // negative throttle: brake lamp only while speed < 0.
        assert_eq!(lamp_wanted(tracked(-0.5, -1.0), 0.0, false), (true, false));
        assert_eq!(lamp_wanted(tracked(-0.5, 0.0), 0.0, false), (false, false));
        assert_eq!(lamp_wanted(tracked(-0.5, 1.0), 0.0, false), (false, false));
        // off forces both.
        assert_eq!(lamp_wanted(tracked(0.5, -1.0), 0.0, true), (false, false));
    }

    #[test]
    fn only_changes_are_sent() {
        let mut f = 0u8;
        assert_eq!(apply_wanted(&mut f, true, false), vec![(1, true)]);
        assert_eq!(f, BIT_BRAKE);
        assert!(apply_wanted(&mut f, true, false).is_empty());
        assert_eq!(apply_wanted(&mut f, false, true), vec![(1, false), (2, true)]);
        assert_eq!(f, BIT_REVERSE);
        assert_eq!(apply_wanted(&mut f, false, false), vec![(2, false)]);
        assert_eq!(f, 0);
        let mut g = 0xD5u8;
        apply_wanted(&mut g, true, true);
        assert_eq!(g, 0xD5 | BIT_BRAKE | BIT_REVERSE, "other bits stay");
    }

    #[test]
    fn scan_groups_by_key_and_carries_over() {
        let r = |t, id, p| CommandRecord::new(t, id, p);
        let calls = scan_batch(&[
            r(1, cmd::REVERSE, 0.5),
            r(2, cmd::BRAKE, 1.0),
            r(1, cmd::REVERSE, 0.75),
            r(1, cmd::CLEAR_CONTROLS, 1.0),
            r(3, cmd::TURN, 0.2),
        ]);
        assert_eq!(
            calls,
            vec![
                LampCall { key: 1, param_1: 0.75, off: true },
                LampCall { key: 2, param_1: 0.75, off: true },
                LampCall { key: 3, param_1: 0.75, off: true },
            ]
        );
        let c = scan_batch(&[r(1, cmd::CLEAR_CONTROLS, 0.0)]);
        assert_eq!(c, vec![LampCall { key: 1, param_1: 0.0, off: false }]);
        assert!(scan_batch(&[]).is_empty());
    }
}
