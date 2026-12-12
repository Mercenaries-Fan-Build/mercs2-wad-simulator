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

/// The link-event kinds the front-light rule reads (`0x24864C0`, twin `FUN_822772B0`; the kind at `+0x0C`):
/// 3 the enter (`0x53A703`), 6 the leave's kind-6 post (`0x53AE56`), 0xB the seat change (`0x540B28`, which the
/// port never posts). Any other kind returns at once.
pub const KIND_ENTER: u32 = 3;
pub const KIND_LEAVE: u32 = 6;
pub const KIND_SEAT_CHANGE: u32 = 0xB;

/// Bit 0x01 of the flag byte: the vehicle has a LightFront row (set by `FUN_005149C0` from its kind-3 link row).
pub const BIT_FRONT_ROWS: u8 = 0x01;
/// Bit 0x02: the front lamp is on (the rule's ON path sets it, X360 bit `0x40` of `FUN_822772B0`).
pub const BIT_FRONT_ON: u8 = 0x02;
/// Bit 0x40: the vehicle has a lamp row of any kind (`FUN_005149C0` sets it from `(flag & 0x15) != 0`). The OFF
/// path's gate: only then does it switch part 0 and clear the bits that [`OFF_KEEP`] does not keep.
pub const BIT_LAMP_ROWS: u8 = 0x40;
/// `flag &= 0xD5` on the OFF path (the X360 twin clears `0xAB`, its bit-reversed form): clears bits 0x02, 0x08, 0x20.
pub const OFF_KEEP: u8 = 0xD5;

/// The fields of a link-event message the front-light rule reads: `+0x0C` the kind, `+0x18` the seat, `+0x1C` the
/// old seat, and the byte at `+0x20`, which must be 0 for the rule to act.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeatMessage {
    pub kind: u32,
    pub seat: u32,
    pub old_seat: u32,
    pub flag: u8,
}

/// The front-light rule `0x24864C0` on one message, for a vehicle whose flag byte is `flags`. `driver` is the
/// vehicle's first `d` seat (`0x5361A0(vehicle, 0)`, the seat-type finder, `0x28ED000`), 0 when it has none.
///
/// The order is the exe's, as its X360 decompile (`FUN_822772B0`) branches it:
/// 1. a kind outside 3, 6, 0xB, or a non-zero `flag`: nothing;
/// 2. `old_seat == driver`: the OFF path;
/// 3. else `seat != driver`: nothing;
/// 4. else `seat == driver`: OFF for kind 6, ON for kind 3 or 0xB.
///
/// ON: part 3 on, and bit 0x02 set, when bit 0x01 is set and bit 0x02 is clear.
/// OFF: when bit 0x40 is set, part 0 off (every lamp part, `0x5139D0`'s part 0) and `flags &= 0xD5`. Nothing else.
///
/// Not ported here, and so not sent: the X360 `FUN_82276828` calls for part 4 (flag bit `0x80`, PC) and parts 6, 7 and
/// 8 (the byte after the flag, bits the PC twin does not show; its body is SecuROM VM). Those are open.
pub fn front_lamp_rule(msg: SeatMessage, driver: u32, flags: &mut u8) -> Vec<PartSwitch> {
    if !matches!(msg.kind, KIND_ENTER | KIND_LEAVE | KIND_SEAT_CHANGE) || msg.flag != 0 {
        return Vec::new();
    }
    let off = if msg.old_seat == driver {
        true
    } else if msg.seat != driver {
        return Vec::new();
    } else {
        msg.kind == KIND_LEAVE
    };
    let mut out = Vec::new();
    if off {
        if *flags & BIT_LAMP_ROWS != 0 {
            out.push((0, false));
            *flags &= OFF_KEEP;
        }
    } else if *flags & BIT_FRONT_ROWS != 0 && *flags & BIT_FRONT_ON == 0 {
        out.push((mercs2_formats::vehicle_part::PART_FRONT, true));
        *flags |= BIT_FRONT_ON;
    }
    out
}

/// Bit 0x04 of the flag byte: the vehicle has a LightBrake row (`FUN_005149C0`).
pub const BIT_BRAKE_ROWS: u8 = 0x04;
/// Bit 0x10 of the flag byte: the vehicle has a LightReverse row (`FUN_005149C0`).
pub const BIT_REVERSE_ROWS: u8 = 0x10;

/// The row bits `FUN_005149C0` puts in a vehicle's flag byte from the `TYPE` of its `VehiclePart` rows: 1 sets
/// [`BIT_BRAKE_ROWS`], 2 [`BIT_REVERSE_ROWS`], 3 [`BIT_FRONT_ROWS`]; [`BIT_LAMP_ROWS`] when any of the three
/// (`(flag & 0x15) != 0`) is set. Other types set none of them.
pub fn row_flags(kinds: impl IntoIterator<Item = u32>) -> u8 {
    let mut f = 0u8;
    for k in kinds {
        f |= match k {
            1 => BIT_BRAKE_ROWS,
            2 => BIT_REVERSE_ROWS,
            3 => BIT_FRONT_ROWS,
            _ => 0,
        };
    }
    if f & (BIT_FRONT_ROWS | BIT_BRAKE_ROWS | BIT_REVERSE_ROWS) != 0 {
        f |= BIT_LAMP_ROWS;
    }
    f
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

    #[test]
    fn row_bits_follow_the_part_types() {
        assert_eq!(row_flags([]), 0);
        assert_eq!(row_flags([3]), BIT_FRONT_ROWS | BIT_LAMP_ROWS);
        assert_eq!(row_flags([1, 2]), BIT_BRAKE_ROWS | BIT_REVERSE_ROWS | BIT_LAMP_ROWS);
        assert_eq!(row_flags([1, 2, 3, 3]), 0x01 | 0x04 | 0x10 | 0x40);
        assert_eq!(row_flags([4, 6, 7, 8]), 0, "the other part types are no lamp rows");
    }

    fn msg(kind: u32, seat: u32, old_seat: u32) -> SeatMessage {
        SeatMessage { kind, seat, old_seat, flag: 0 }
    }

    const DRIVER: u32 = 0x1000;
    const OTHER: u32 = 0x2000;

    #[test]
    fn front_on_on_enter_and_seat_change_in_the_driver_seat() {
        // kind 3 into the driver seat, rows present, lamp off: part 3 on, bit 0x02 set.
        let mut f = BIT_FRONT_ROWS;
        assert_eq!(front_lamp_rule(msg(KIND_ENTER, DRIVER, 0), DRIVER, &mut f), vec![(3, true)]);
        assert_eq!(f, BIT_FRONT_ROWS | BIT_FRONT_ON);
        // kind 0xB into the driver seat: the same ON path.
        let mut g = BIT_FRONT_ROWS;
        assert_eq!(front_lamp_rule(msg(KIND_SEAT_CHANGE, DRIVER, OTHER), DRIVER, &mut g), vec![(3, true)]);
        assert_eq!(g, BIT_FRONT_ROWS | BIT_FRONT_ON);
    }

    #[test]
    fn front_on_is_not_sent_twice_or_without_rows() {
        let mut lit = BIT_FRONT_ROWS | BIT_FRONT_ON;
        assert!(front_lamp_rule(msg(KIND_ENTER, DRIVER, 0), DRIVER, &mut lit).is_empty(), "already on");
        assert_eq!(lit, BIT_FRONT_ROWS | BIT_FRONT_ON);
        let mut no_rows = BIT_LAMP_ROWS;
        assert!(front_lamp_rule(msg(KIND_ENTER, DRIVER, 0), DRIVER, &mut no_rows).is_empty(), "no LightFront rows");
        assert_eq!(no_rows, BIT_LAMP_ROWS);
    }

    #[test]
    fn front_off_on_leave_from_the_driver_seat_clears_the_lamp_bits() {
        // kind 6 into the driver seat: OFF path. Part 0 off, and flag &= 0xD5 clears 0x02, 0x08, 0x20.
        let mut f = BIT_LAMP_ROWS | BIT_FRONT_ROWS | BIT_FRONT_ON | 0x08 | 0x20 | 0x04;
        assert_eq!(front_lamp_rule(msg(KIND_LEAVE, DRIVER, 0), DRIVER, &mut f), vec![(0, false)]);
        assert_eq!(f, BIT_LAMP_ROWS | BIT_FRONT_ROWS | 0x04);
        assert_eq!(f & OFF_KEEP, f, "the mask keeps every bit it leaves");
    }

    #[test]
    fn front_off_when_the_old_seat_is_the_driver_seat() {
        // kind 3 or 0xB whose old seat is the driver seat: OFF even though the seat is another one.
        for kind in [KIND_ENTER, KIND_SEAT_CHANGE] {
            let mut f = BIT_LAMP_ROWS | BIT_FRONT_ON;
            assert_eq!(front_lamp_rule(msg(kind, OTHER, DRIVER), DRIVER, &mut f), vec![(0, false)], "kind {kind:#x}");
            assert_eq!(f, BIT_LAMP_ROWS);
        }
        // kind 6 whose old seat is the driver seat: OFF as well.
        let mut g = BIT_LAMP_ROWS | BIT_FRONT_ON;
        assert_eq!(front_lamp_rule(msg(KIND_LEAVE, OTHER, DRIVER), DRIVER, &mut g), vec![(0, false)]);
    }

    #[test]
    fn front_swap_driver_seat_in_and_out() {
        // seat == driver with old != driver is ON for 0xB, and old == driver with seat != driver is OFF for 0xB.
        let mut f = BIT_FRONT_ROWS | BIT_LAMP_ROWS;
        assert_eq!(front_lamp_rule(msg(KIND_SEAT_CHANGE, DRIVER, OTHER), DRIVER, &mut f), vec![(3, true)]);
        assert_eq!(front_lamp_rule(msg(KIND_SEAT_CHANGE, OTHER, DRIVER), DRIVER, &mut f), vec![(0, false)]);
        assert_eq!(f, BIT_FRONT_ROWS | BIT_LAMP_ROWS, "ON set 0x02, the OFF path's mask cleared it again");
    }

    #[test]
    fn front_nothing_for_another_seat_or_kind_or_flag() {
        let mut f = BIT_FRONT_ROWS | BIT_LAMP_ROWS;
        assert!(front_lamp_rule(msg(KIND_ENTER, OTHER, 0x3000), DRIVER, &mut f).is_empty(), "neither seat is the driver seat");
        assert_eq!(f, BIT_FRONT_ROWS | BIT_LAMP_ROWS, "flag untouched");
        for kind in [2, 7, 0xA, 0xC] {
            assert!(front_lamp_rule(msg(kind, DRIVER, 0), DRIVER, &mut f).is_empty(), "kind {kind:#x} never reaches the lamp logic");
        }
        let mut g = BIT_FRONT_ROWS;
        let busy = SeatMessage { flag: 1, ..msg(KIND_ENTER, DRIVER, 0) };
        assert!(front_lamp_rule(busy, DRIVER, &mut g).is_empty(), "[+0x20] must be 0");
        assert_eq!(g, BIT_FRONT_ROWS);
    }

    #[test]
    fn front_without_a_driver_seat_matches_the_exe_with_zero() {
        // A vehicle with no `d` seat has driver 0. A kind 3 event with old seat 0 (the port's default) takes the OFF path.
        let mut f = BIT_LAMP_ROWS | BIT_FRONT_ROWS | BIT_FRONT_ON;
        assert_eq!(front_lamp_rule(msg(KIND_ENTER, OTHER, 0), 0, &mut f), vec![(0, false)]);
        assert_eq!(f, BIT_LAMP_ROWS | BIT_FRONT_ROWS);
        // Without the lamp rows the OFF path sends nothing and clears nothing.
        let mut g = BIT_FRONT_ROWS | BIT_FRONT_ON;
        assert!(front_lamp_rule(msg(KIND_ENTER, OTHER, 0), 0, &mut g).is_empty());
        assert_eq!(g, BIT_FRONT_ROWS | BIT_FRONT_ON);
    }
}
