//! `Event.Boundary` containment: whether a subject is inside a region, as the PC v1.0 exe decides it.
//!
//! The exe's per-subject containment is `FUN_005F3790` (267 bytes, native). For a region whose shape is a
//! `LineRegion` (its class `0x6310807F`, mode 3 in the parse's shape word) it fetches the subject's position
//! (`FUN_00665AF0`), looks up the region's lineregion record (`0x45F050` → `0x4E92A0`, the class lookup), requires
//! its kind to be 2 or 4 (`FUN_00441810`), and runs the polygon's even-odd test (`FUN_0045EBB0`). The polygon is
//! in XZ: the subject's Y does not enter the answer.
//!
//! This module is that decision, on the engine's [`LineShape`]. It does not look up the record or the position;
//! the caller supplies both. Gate: `tests/boundary_containment_gate.rs` runs the exe's own `FUN_005F3790` in the
//! notes emulator on the new-game capture, for `region_vza_beach`, and asserts this function agrees on every row
//! of `gate_data/boundary_containment_v10.tsv`.
//!
//! Not in this module (documented remainder, see `handoff/parity/ws-events2/map_events2.md`): the sphere and
//! circle modes (1 and 2, a float radius from two pools; the 3D `dist² <= r²` test), and the state machine
//! (`FUN_02475570`, `FUN_005F3CE0`) with the any-subject list.

use mercs2_formats::lineregion::LineShape;

/// The exe's containment for one subject against a `LineRegion`: `Some(inside)` when the exe writes its inside byte
/// and returns 1, `None` when it returns 0 (the record's kind is neither 2 nor 4, `FUN_00441810`).
///
/// `subject` is the subject's world position, `[x, y, z]` as the object transform holds it. Only X and Z are read.
pub fn lineregion_contains(shape: &LineShape, subject: [f32; 3]) -> Option<bool> {
    if !shape.kind_ok() {
        return None;
    }
    Some(shape.holds(subject[0], subject[2]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square() -> LineShape {
        LineShape::place(2, &[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]], 100.0, -50.0)
    }

    #[test]
    fn inside_and_outside_follow_the_polygon() {
        let s = square();
        assert_eq!(lineregion_contains(&s, [105.0, 0.0, -45.0]), Some(true));
        assert_eq!(lineregion_contains(&s, [99.0, 0.0, -45.0]), Some(false), "outside the bounds");
    }

    #[test]
    fn y_does_not_enter_the_answer() {
        let s = square();
        assert_eq!(lineregion_contains(&s, [105.0, 500.0, -45.0]), lineregion_contains(&s, [105.0, -500.0, -45.0]));
        assert_eq!(lineregion_contains(&s, [105.0, 500.0, -45.0]), Some(true));
    }

    #[test]
    fn another_kind_is_not_contained() {
        let s = LineShape { kind: 3, ..square() };
        assert_eq!(lineregion_contains(&s, [105.0, 0.0, -45.0]), None);
    }
}
