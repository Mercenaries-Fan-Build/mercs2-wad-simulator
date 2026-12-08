//! Gate: `Event.Boundary`'s containment against the PC v1.0 exe's own `FUN_005F3790`, for `region_vza_beach`.
//!
//! The table `gate_data/boundary_containment_v10.tsv` was written by running the exe's native containment in the
//! notes emulator on the new-game capture (`handoff/parity/ws-events2/gen_boundary_containment.py`): the position
//! fetch `FUN_00665AF0` and the class lookup `0x45F050` are hooked to the row's point and the region's record; the
//! containment, the kind test and the polygon test are the exe's bytes. Each row is one subject point, with the
//! exe's return value and its inside byte.
//!
//! The region is `gate_data/boundary_region_vza_beach.tsv`: the asset `0xF4AD777D`'s ten local points, placed at the
//! entity's X and Z with f32 adds, exactly as `LineShape::place` does.
//!
//! The negative control moves the region by 10 m in Z. A gate that the wrong region still passed would be no gate.

use mercs2_formats::lineregion::LineShape;
use mercs2_script::boundary::lineregion_contains;

fn bits(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?} is not f32 bits: {e}"))
}

fn f(s: &str) -> f32 {
    f32::from_bits(bits(s))
}

/// The region as the table states it: the kind, the entity's placement and the local points.
fn region(extra_z: f32) -> LineShape {
    let text = include_str!("../gate_data/boundary_region_vza_beach.tsv");
    let mut kind = None;
    let mut entity_x = None;
    let mut entity_z = None;
    let mut local: Vec<[f32; 2]> = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
        let c: Vec<&str> = line.split('\t').collect();
        match c[0] {
            "kind" => kind = Some(c[1].parse::<u16>().expect("kind")),
            "entity_x_bits" => entity_x = Some(f(c[1])),
            "entity_z_bits" => entity_z = Some(f(c[1])),
            "point" => local.push([f(c[1]), f(c[2])]),
            other => panic!("unknown region line {other:?}"),
        }
    }
    assert_eq!(local.len(), 10, "region_vza_beach has ten points");
    LineShape::place(
        kind.expect("kind"),
        &local,
        entity_x.expect("entity_x"),
        entity_z.expect("entity_z") + extra_z,
    )
}

/// The exe's rows: (label, subject, return value, inside byte).
fn exe_rows() -> Vec<(String, [f32; 3], u32, u8)> {
    let text = include_str!("../gate_data/boundary_containment_v10.tsv");
    let mut rows = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
        let c: Vec<&str> = line.split('\t').collect();
        if c[0] == "label" {
            continue;
        }
        assert_eq!(c.len(), 6, "a row of six columns: {line:?}");
        rows.push((
            c[0].to_string(),
            [f(c[1]), f(c[2]), f(c[3])],
            c[4].parse().expect("eax"),
            c[5].parse().expect("inside"),
        ));
    }
    rows
}

#[test]
fn containment_matches_pc_v10_on_every_row() {
    let shape = region(0.0);
    let rows = exe_rows();
    assert_eq!(rows.len(), 50, "the table's rows");
    let inside = rows.iter().filter(|r| r.3 == 1).count();
    assert!(inside > 0 && inside < rows.len(), "the rows must show both answers: {inside} inside of {}", rows.len());
    let mut mismatches = Vec::new();
    for (label, subject, eax, exe_inside) in &rows {
        assert_eq!(*eax, 1, "the exe returned 0 for {label}: the row is not a containment answer");
        let got = lineregion_contains(&shape, *subject);
        if got != Some(*exe_inside == 1) {
            mismatches.push(format!("{label}: port {got:?}, exe inside {exe_inside}"));
        }
    }
    assert!(mismatches.is_empty(), "{} mismatch(es) against PC v1.0:\n{}", mismatches.len(), mismatches.join("\n"));
}

#[test]
fn negative_control_a_moved_region_disagrees() {
    let moved = region(10.0);
    let disagreements = exe_rows()
        .iter()
        .filter(|(_, subject, _, exe_inside)| lineregion_contains(&moved, *subject) != Some(*exe_inside == 1))
        .count();
    assert!(disagreements > 0, "a region moved by 10 m must disagree with the exe on some row");
}
