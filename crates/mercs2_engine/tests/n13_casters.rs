//! Gate: which objects cast into which cascade ([`CasterGate`], `FUN_00466D40` with `FUN_00858150` and
//! `FUN_00857C00`) and the bounds they are tested by ([`caster_bounds`]), against the candidates and masks three
//! captures of the running game still hold on the render thread's stack (table
//! `gate_data/n13_atmosphere/F_casters.tsv`, written by
//! [`F_casters.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/atmosphere_lighting/gates/F_casters.py)).

use glam::{Mat4, Vec3};
use mercs2_engine::atmosphere_regions::{caster_bounds, CasterBounds, CasterGate};

struct Caster {
    mask: u8,
    bounds: CasterBounds,
    /// The box's corner and edges in the world, the sweep's length, the box's radius, the origin's height and
    /// the object's y axis.
    corner: Vec3,
    edges: [Vec3; 3],
    length: f32,
    radius: f32,
    origin_y: f32,
    up: Vec3,
}

struct View {
    name: String,
    sun: Vec3,
    ground: f32,
    gate: CasterGate,
    cascades: [Mat4; 4],
    casters: Vec<Caster>,
}

fn views() -> Vec<View> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/n13_atmosphere/F_casters.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let words = |s: &str| -> Vec<f32> { s.split(' ').map(|w| f32::from_bits(u32::from_str_radix(w, 16).unwrap_or_else(|e| panic!("{w:?}: {e}")))).collect() };
    let mut views: Vec<View> = Vec::new();
    for l in text.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = l.split('\t').collect();
        let v = words(f[2]);
        let point = |i: usize| Vec3::new(v[i], v[i + 1], v[i + 2]);
        if f[0] == "view" {
            assert_eq!(v.len(), 7 + 24 * 5 + 64, "{}", f[1]);
            // The exe's corners go around the view: the third and fourth of each end swap places here.
            let corners = |at: usize| std::array::from_fn(|i| point(at + 3 * [0, 1, 3, 2, 4, 5, 7, 6][i]));
            views.push(View {
                name: f[1].to_string(),
                sun: point(0),
                ground: v[6],
                gate: CasterGate::new(point(3), &corners(7), &std::array::from_fn(|c| corners(31 + 24 * c))),
                cascades: std::array::from_fn(|c| Mat4::from_cols_slice(&v[127 + 16 * c..143 + 16 * c])),
                casters: Vec::new(),
            });
        } else {
            assert_eq!(v.len(), 22, "{l}");
            let view = views.last_mut().expect("a caster follows its view");
            let (corner, edges, length) = (point(4), [point(7), point(10), point(13)], v[16]);
            let points = std::array::from_fn(|i| {
                let on_box = (0..3).filter(|a| i >> a & 1 == 1).fold(corner, |p, a| p + edges[a]);
                if i < 8 { on_box } else { on_box + view.sun * length }
            });
            view.casters.push(Caster {
                mask: u8::from_str_radix(f[1], 16).unwrap_or_else(|e| panic!("{l}: {e}")),
                bounds: CasterBounds { centre: point(0), radius: v[3], points },
                corner,
                edges,
                length,
                radius: v[17],
                origin_y: v[18],
                up: point(19),
            });
        }
    }
    views
}

/// Every object of three frames gets the mask retail gave it: 655 casters and over 3000 that cast nothing.
#[test]
fn the_casters_are_the_captured_ones() {
    let views = views();
    assert_eq!(views.iter().map(|v| v.casters.iter().filter(|c| c.mask != 0).count()).collect::<Vec<_>>(), [131, 264, 260]);
    for v in &views {
        let wrong: Vec<(usize, u8, u8)> = v.casters.iter().enumerate().map(|(i, c)| (i, v.gate.cascades(&c.bounds), c.mask)).filter(|(_, got, want)| got != want).collect();
        println!("[n13] {}: {} of {} objects differ: {wrong:?}", v.name, wrong.len(), v.casters.len());
        assert!(wrong.is_empty(), "{}: (object, mask, the exe's) {wrong:?}", v.name);
    }
}

/// Control: the port's rule before, a caster taken in each cascade whose box its own sphere touches in the
/// light's view, gets scores of the same objects wrong in every frame, most by leaving a cascade out.
#[test]
fn the_light_box_rule_misses_the_captured_casters() {
    for v in &views() {
        let (mut wrong, mut missing, mut before, mut retail) = (0, 0, 0u32, 0u32);
        for c in &v.casters {
            // The unswept sphere around the box.
            let (centre, radius) = (c.corner + (c.edges[0] + c.edges[1] + c.edges[2]) * 0.5, c.radius);
            let touches = |vp: &Mat4| {
                let p = vp.transform_point3(centre);
                let r = |row: usize| radius * vp.row(row).truncate().length();
                p.x.abs() <= 1.0 + r(0) && p.y.abs() <= 1.0 + r(1) && p.z >= -r(2) && p.z <= 1.0 + r(2)
            };
            let got = (0..4).filter(|&k| touches(&v.cascades[k])).fold(0u8, |m, k| m | 1 << k);
            wrong += usize::from(got != c.mask);
            missing += usize::from(c.mask & !got != 0);
            before += got.count_ones();
            retail += c.mask.count_ones();
        }
        println!("[n13] {}: {wrong} of {} objects differ, {missing} lack a cascade retail has; {before} draws over the cascades against {retail}", v.name, v.casters.len());
        assert!(wrong > 50, "{}: {wrong}", v.name);
    }
}

/// The sweep, rebuilt from the object's own box and the ground height the capture holds, within 2% of its
/// length. An object is left out when the box its points make does not give its y axis (its box is flat, or
/// its matrix has moved since the bounds were made).
#[test]
fn the_bounds_are_the_captured_sweeps() {
    for v in &views() {
        let mut same = 0;
        for c in &v.casters {
            // A matrix with the captured y axis, height and box: the box's own axes are the world's here.
            let [x, y, z] = c.edges.map(|e| e.length());
            if x.min(y).min(z) < 1e-2 {
                continue;
            }
            let rotation = Mat4::from_cols((c.edges[2] / z).extend(0.0), (c.edges[1] / y).extend(0.0), (c.edges[0] / x).extend(0.0), glam::Vec4::W);
            if (rotation.y_axis.truncate() - c.up).length() > 1e-3 {
                continue;
            }
            let world = Mat4::from_translation(Vec3::Y * c.origin_y) * rotation;
            let lo = world.inverse().transform_point3(c.corner);
            let got = caster_bounds(&world, lo, lo + Vec3::new(z, y, x), v.sun, v.ground);
            let length = (got.points[8] - got.points[0]).dot(v.sun);
            assert!((length - c.length).abs() < 0.02 * c.length, "{}: a sweep of {length} against {}", v.name, c.length);
            same += 1;
            assert!(got.centre.distance(c.bounds.centre) < 0.02 * c.length, "{}: {} against {}", v.name, got.centre, c.bounds.centre);
            assert!((got.radius - c.bounds.radius).abs() < 0.02 * c.length, "{}: {} against {}", v.name, got.radius, c.bounds.radius);
        }
        println!("[n13] {}: {same} of {} sweeps rebuilt", v.name, v.casters.len());
        assert!(same * 10 > v.casters.len() * 9, "{}: {same} of {}", v.name, v.casters.len());
    }
}
