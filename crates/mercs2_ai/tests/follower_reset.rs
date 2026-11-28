//! The follower reset (x360 `FUN_822E2318`, the AI agent ctor's follower init; PC copy in SecuROM VM code) against
//! the captures: `follower/reset_cases.tsv` holds the follower block of every captured agent whose follower has no
//! cursor (`+0x2CC` = 0), the state in which the step `FUN_00579D40` leaves the reset's fields alone (21 agents of
//! `20261021_chris-jacobs-mid-mission`, `-flying-winch` and `mattias-nilson-jacket-skin`; generator: the AI runtime
//! notes' `gen/follower_reset_table.py`).
//!
//! - Every field the reset writes and only the step changes once a cursor exists, bit for bit on all 21: no cursor
//!   and no look-ahead node, `+0x318` / `+0x31C` / `+0x328` / `+0x354` = 0, `+0x32C` / `+0x330` = 2.0, no blocked or
//!   goal entity, and in `+0x360` bit 0x01 set with 0x02 and 0x08 clear.
//! - The base, tension and width (`+0x344` / `+0x358` / `+0x35C`) and the ignored entity: 14 agents hold the reset's
//!   2.0 / 0.5 / 0.4 and 0, which is the PC evidence for those three constants. Six of the other seven hold the on-foot
//!   setup's 1.5 / 0.8 / box width (`FUN_0055AC80`; four of them with the ignored entity 0, which that setup never
//!   writes, so another writer ran since); one seated agent holds base 7.0 with the reset's tension and width (writer
//!   not read).
//! - The reset leaves every other field as it was.

use mercs2_ai::nav::{Cursor, Follower, FOLLOW_FOLLOWED, FOLLOW_GUARD, FOLLOW_UNGUARDED};
use mercs2_core::glam::Vec3;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"))
}

/// A follower whose every field holds a marker, so a field the reset does not write keeps it.
fn marked(flags: u8) -> Follower {
    let m = f32::from_bits(0x7FC0_1234);
    let v = Vec3::splat(m);
    Follower {
        cursor: Cursor { node: Some(7), t: m },
        ahead: Cursor { node: Some(9), t: m },
        target: v,
        ahead_tangent: v,
        next_pos: v,
        cursor_tangent: v,
        cursor_point: v,
        lateral: m,
        distance: m,
        tangent_dot: m,
        target_dot: m,
        reject_time: m,
        cast_distance: m,
        cast_timer: m,
        repair_timer: m,
        blocked: 0xDEAD,
        ignore: 0xDEAD,
        goal_entity: 0xDEAD,
        base: m,
        offset: m,
        tension: m,
        width: m,
        flags,
    }
}

#[test]
fn the_reset_reproduces_every_captured_follower_without_a_cursor() {
    let rows: Vec<Vec<&str>> = include_str!("follower/reset_cases.tsv").lines().map(|l| l.split('\t').collect()).collect();
    assert_eq!(rows.len(), 21);
    let mut untouched_since_ctor = 0;
    for c in &rows {
        assert_eq!(c[0], "case");
        let w: Vec<u32> = c[9..23].iter().map(|s| hex(s)).collect();
        let (cursor, ahead, lateral, distance, reject, cast_d, cast_t, blocked, ignore, goal, base, offset, tension, width) =
            (w[0], w[1], w[2], w[3], w[4], w[5], w[6], w[7], w[8], w[9], w[10], w[11], w[12], w[13]);
        let flags = u8::from_str_radix(c[23], 16).unwrap();
        let mut r = marked(0xFF);
        r.reset();
        let at = format!("{} agent {}", c[1], c[2]);
        assert_eq!((cursor, ahead), (0, 0), "{at}");
        assert_eq!((r.cursor.node, r.ahead.node), (None, None), "{at}");
        for (name, got, want) in [
            ("+0x318", r.lateral, lateral),
            ("+0x31C", r.distance, distance),
            ("+0x328", r.reject_time, reject),
            ("+0x32C", r.cast_distance, cast_d),
            ("+0x330", r.cast_timer, cast_t),
            ("+0x354", r.offset, offset),
        ] {
            assert_eq!(got.to_bits(), want, "{at} {name}");
        }
        assert_eq!((r.blocked, r.goal_entity), (blocked, goal), "{at}");
        // +0x360: the bits the reset writes; the rest (END, high nibble) are the game's since.
        let written = FOLLOW_GUARD | FOLLOW_FOLLOWED | FOLLOW_UNGUARDED;
        assert_eq!(flags & written, r.flags & written, "{at} +0x360 {flags:02x}");
        if (base, tension, width, ignore) == (r.base.to_bits(), r.tension.to_bits(), r.width.to_bits(), r.ignore) {
            untouched_since_ctor += 1;
        }
        // Not written: the marker survives.
        assert_eq!(r.cursor.t.to_bits(), 0x7FC0_1234);
        assert_eq!(r.ahead.t.to_bits(), 0x7FC0_1234);
        assert_eq!(r.target.x.to_bits(), 0x7FC0_1234);
        assert_eq!(r.repair_timer.to_bits(), 0x7FC0_1234);
        assert_eq!(r.tangent_dot.to_bits(), 0x7FC0_1234);
        assert_eq!(r.flags & !written, 0xFF & !written);
    }
    assert_eq!(untouched_since_ctor, 14);
}

/// `+0x360`: x360 `& 0x2F | 0x80` is PC `& 0xF4 | 0x01` (bit b of x360 = bit 7 − b of PC).
#[test]
fn the_reset_flags_are_the_mirrored_x360_mask() {
    for b in 0..=255u8 {
        let mut r = marked(b);
        r.reset();
        assert_eq!(r.flags, (b & 0xF4) | 0x01);
    }
}
