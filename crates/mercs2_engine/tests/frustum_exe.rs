//! Gate of `mercs2_engine::projection::{frustum, view_frustum}` (`FUN_00856ED0` and the frustum part of
//! `FUN_00858F30`) against the executable.
//!
//! `gate_data/frustum/frustum_rows.txt`, written by
//! <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/water_surface/frustum/frustum_rows.py>:
//! - `slot` rows: per capture the words of both view slots as the capture holds them, and 22 rows whose
//!   words the exe bytes of `FUN_00858F30` wrote after the record, the viewport or the aspect was poked;
//!   the row's inputs are the viewport, the back buffer and the record, and the words the view matrix
//!   `S+0xAA0`, the camera-to-world `S+0xAE0`, the corners `S+0x44..0xA3`, normals `S+0xA4..0xEB`,
//!   distances `S+0xEC..0x103` and world normals `S+0x104..0x14B`;
//! - `direct` rows: `FUN_00856ED0` executed on vectors whose z is not 1 (some negative).

use mercs2_engine::projection::{build, frustum, view_frustum, ViewRecord, Viewport};

fn f32s(tokens: &[&str]) -> Vec<f32> {
    tokens.iter().map(|t| f32::from_bits(u32::from_str_radix(t, 16).unwrap())).collect()
}

fn words(tokens: &[&str]) -> Vec<u32> {
    tokens.iter().map(|t| u32::from_str_radix(t, 16).unwrap()).collect()
}

fn bits(v: impl IntoIterator<Item = f32>) -> Vec<u32> {
    v.into_iter().map(f32::to_bits).collect()
}

fn lines() -> Vec<Vec<&'static str>> {
    include_str!("../gate_data/frustum/frustum_rows.txt").lines().filter(|l| !l.starts_with('#')).map(|l| l.split(' ').collect()).collect()
}

#[test]
fn view_frustum_equals_the_executable_on_every_slot_row() {
    let (mut slots, mut with_record) = (0, 0);
    let mut it = lines().into_iter();
    while let Some(head) = it.next() {
        if head[0] != "slot" {
            continue;
        }
        let name = head[1].to_string();
        let vp = it.next().unwrap();
        assert_eq!(vp[0], "vp");
        let ints: Vec<i32> = vp[1..7].iter().map(|v| v.parse().unwrap()).collect();
        let viewport = Viewport { rect: [ints[0], ints[1], ints[2], ints[3]], back_buffer: [ints[4], ints[5]], scale: f32s(&vp[7..8])[0], aspect: [f32s(&vp[8..9])[0], f32s(&vp[9..10])[0]] };
        let rec = it.next().unwrap();
        assert_eq!(rec[0], "rec");
        let (record, c2w): (Option<ViewRecord>, [f32; 16]) = if rec[1] == "none" {
            (None, std::array::from_fn(|i| if i % 5 == 0 { 1.0 } else { 0.0 }))
        } else {
            let v = f32s(&rec[1..]);
            (Some(ViewRecord { near: v[16], far: v[17], fov: v[18], params: [0.0; 5], e74: v[19] }), v[..16].try_into().unwrap())
        };
        let out = it.next().unwrap();
        assert_eq!(out[0], "out");
        let want = words(&out[1..]);
        assert_eq!(it.next().unwrap(), ["end"]);
        let projection = build(&viewport, record.as_ref());
        let got = view_frustum(&projection, &c2w).unwrap_or_else(|e| panic!("{name}: {e}"));
        let f = &got.frustum;
        let got_words = bits(
            got.view
                .into_iter()
                .chain(got.camera_to_world)
                .chain(f.corners.iter().flatten().copied())
                .chain(f.view_normals.iter().flatten().copied())
                .chain(f.plane_d)
                .chain(f.world_normals.iter().flatten().copied()),
        );
        assert_eq!(got_words, want, "{name}");
        slots += 1;
        with_record += usize::from(record.is_some());
    }
    assert_eq!(slots, 185 - 80, "5 captures x (2 slots + 19 synthetic rows)");
    assert!(with_record > 60, "{with_record} rows with a record");
}

#[test]
fn frustum_equals_fun_00856ed0_on_every_direct_row() {
    let mut n = 0;
    let mut it = lines().into_iter();
    while let Some(head) = it.next() {
        if head[0] != "direct" {
            continue;
        }
        let input = it.next().unwrap();
        assert_eq!(input[0], "in");
        let v = f32s(&input[1..]);
        let p: [[f32; 3]; 4] = std::array::from_fn(|j| [v[2 + 3 * j], v[3 + 3 * j], v[4 + 3 * j]]);
        let m: [f32; 16] = v[14..30].try_into().unwrap();
        let out = it.next().unwrap();
        let want = words(&out[1..]);
        let f = frustum(v[0], v[1], &p, &m).unwrap_or_else(|e| panic!("{}: {e}", head[1]));
        let got = bits(
            f.corners
                .iter()
                .flatten()
                .copied()
                .chain(f.view_normals.iter().flatten().copied())
                .chain(f.plane_d)
                .chain(f.world_normals.iter().flatten().copied()),
        );
        assert_eq!(got, want, "{}", head[1]);
        n += 1;
    }
    assert_eq!(n, 80);
}
