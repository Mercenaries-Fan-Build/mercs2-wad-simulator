//! Gate: the shadow cascades' matrices ([`shadow_cascades`], `FUN_00859860`) against the ones five captures
//! of the running game hold (table `gate_data/n13_atmosphere/C_cascades.tsv`, written by
//! [`C_cascades.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/atmosphere_lighting/gates/C_cascades.py)).
//!
//! The exe works in float32 at world coordinates of thousands of metres, so the last bits follow the order
//! of its instructions. What the matrices are for is which texel of a 1024-texel tile a point lands on: the
//! gate is that every corner of every slab lands within half a texel, and at the same depth to the map's
//! own bias.

use glam::{Mat4, Vec3};
use mercs2_engine::atmosphere_regions::{shadow_cascades, ShadowRange};

struct View {
    name: String,
    eye: Vec3,
    sun_travel: Vec3,
    frustum: [Vec3; 8],
    slabs: [[Vec3; 8]; 4],
    want: [Mat4; 4],
}

fn views() -> Vec<View> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/n13_atmosphere/C_cascades.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let words = |s: &str| -> Vec<f32> { s.split(' ').map(|w| f32::from_bits(u32::from_str_radix(w, 16).unwrap_or_else(|e| panic!("{w:?}: {e}")))).collect() };
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.starts_with("capture\t"))
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            assert_eq!(f.len(), 4, "{l}");
            let (v, m) = (words(f[2]), words(f[3]));
            assert_eq!((v.len(), m.len()), (126, 64), "{}", f[0]);
            let point = |i: usize| Vec3::new(v[3 * i], v[3 * i + 1], v[3 * i + 2]);
            View {
                name: format!("{} view {}", f[0], f[1]),
                eye: point(0),
                sun_travel: point(1),
                frustum: std::array::from_fn(|i| point(2 + i)),
                slabs: std::array::from_fn(|c| std::array::from_fn(|i| point(10 + 8 * c + i))),
                // D3D's row-vector rows are glam's column-vector columns.
                want: std::array::from_fn(|c| Mat4::from_cols_slice(&m[16 * c..16 * c + 16])),
            }
        })
        .collect()
}

/// The largest distance, in texels of a 1024-texel tile, and in depth, between where the two sets of
/// matrices put the slabs' corners.
fn worst(v: &View, got: &[Mat4; 4]) -> (f32, f32) {
    let (mut texels, mut depth) = (0f32, 0f32);
    for c in 0..4 {
        for p in v.slabs[c] {
            let d = (got[c].transform_point3(p) - v.want[c].transform_point3(p)).abs();
            texels = texels.max(d.x.max(d.y) * 512.0);
            depth = depth.max(d.z);
        }
    }
    (texels, depth)
}

#[test]
fn the_cascades_are_the_captured_views() {
    let views = views();
    assert_eq!(views.len(), 10);
    for v in &views {
        let (texels, depth) = worst(v, &shadow_cascades(v.eye, v.sun_travel, &v.frustum, &v.slabs));
        println!("[n13] {}: {texels:.4} texels, {depth:e} of depth", v.name);
        assert!(texels < 0.5 && depth < 9.536744e-7, "{}: {texels} texels, {depth:e} of depth", v.name);
    }
}

/// Control: the sun turned by half a degree moves the corners by more than the bound in every view.
#[test]
fn a_turned_sun_misses_the_captured_views() {
    for v in &views() {
        let turned = glam::Quat::from_axis_angle(Vec3::new(0.6, 0.0, 0.8), 0.5f32.to_radians()) * v.sun_travel;
        let (texels, _) = worst(v, &shadow_cascades(v.eye, turned, &v.frustum, &v.slabs));
        assert!(texels > 0.5, "{}: {texels} texels", v.name);
    }
}

/// The captured views' slabs (view `+0x47C + 0x114·c`), at near 1 and base distance 10.
#[test]
fn the_slabs_overlap_their_splits_as_captured() {
    let want = [[0.902_343_75, 11.097_656], [10.707_031, 41.292_97], [40.121_094, 131.878_9], [128.363_28, 403.636_72]];
    assert_eq!(ShadowRange::from_base(1.0, 10.0).slabs(), want);
}
