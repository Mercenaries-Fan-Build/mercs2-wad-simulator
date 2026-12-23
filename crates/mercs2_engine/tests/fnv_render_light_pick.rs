//! The choice of a draw's lights and what builds its list, against the exe's own bytes (`tests/fn_vectors/`). The
//! specs beside each vectors file say what is run and what is poked.

use mercs2_engine::scene::{
    box_separating_axis, list_visible_lights, object_light_row, view_box_test, view_sphere_test, CullView,
    DrawLightCandidate, DrawLightPacket, DrawLightRing, DrawnBounds, LightBounds, LightList, ListedLight,
    ManagedLight, OrientedBox, PlaceholderLights, QueryAnswer,
};
use mercs2_formats::fn_vectors::{Case, End, Vectors};

/// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

fn load(text: &str, function: &str, rows: usize) -> Vectors {
    let v = Vectors::parse(text).expect("vectors file parses");
    assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
    assert_eq!(v.cases.len(), rows);
    for c in &v.cases {
        assert_eq!(c.end, End::Returned, "case {}", c.index);
    }
    v
}

fn word(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn half(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn f(b: &[u8], off: usize) -> f32 {
    f32::from_bits(word(b, off))
}

fn floats<const N: usize>(b: &[u8], off: usize) -> [f32; N] {
    std::array::from_fn(|i| f(b, off + 4 * i))
}

/// The recorded stub calls of a `calls` capture: per call the argument words. Every stub of these specs takes `args`
/// words, and no row makes more than `most` calls.
fn calls(b: &[u8], args: usize, most: u32) -> Vec<Vec<u32>> {
    let count = word(b, 0);
    assert!(count <= most, "call count {count} of the capture");
    let size = 8 + 4 * args;
    assert_eq!(b.len(), 4 + size * count as usize, "calls capture fully decoded");
    (0..count as usize).map(|n| (0..args).map(|i| word(b, 4 + n * size + 8 + 4 * i)).collect()).collect()
}

/// The culling part of a view record held in `b`, whose byte 0 is the record's offset `origin`: six distances
/// `+0xB4`, six normals `+0xCC`, the occluder count `+0x214`, its distance pairs `+0x114` and normals `+0x154`.
fn cull_view(b: &[u8], origin: usize) -> CullView {
    let at = |off: usize| f(b, off - origin);
    let plane = |normal: usize, d: usize| [at(normal), at(normal + 4), at(normal + 8), at(d)];
    let count = word(b, 0x214 - origin) as i32;
    assert!(count <= 8, "the record holds eight occluders, the row says {count}");
    CullView {
        planes: std::array::from_fn(|i| plane(0xCC + 12 * i, 0xB4 + 4 * i)),
        occluders: (0..count.max(0) as usize)
            .map(|i| [plane(0x154 + 0x18 * i, 0x114 + 8 * i), plane(0x160 + 0x18 * i, 0x118 + 8 * i)])
            .collect(),
    }
}

/// `0x004A5DC0`: the box-against-box test. 1209 rows; the port names the axis that separated, and the rows reach each
/// of the fifteen exits and the meeting case.
#[test]
fn fn_004a5dc0_box_separating_axis() {
    let v = load(include_str!("fn_vectors/004a5dc0.vec"), "0x004a5dc0", 1209);
    let mut seen = [0usize; 16];
    for c in &v.cases {
        seen[check_box(c).unwrap_or(15)] += 1;
    }
    assert!(seen.iter().all(|&n| n > 0), "every axis separates some row and some rows meet: {seen:?}");
}

/// One box row: the port's meet/apart answer against the exe's. Returns the axis the port names.
fn check_box(c: &Case) -> Option<usize> {
    let oriented = |matrix: &[u8], corners: &[u8]| OrientedBox {
        min: floats(corners, 0),
        max: floats(corners, 12),
        matrix: floats(matrix, 0),
    };
    let light = oriented(&c.inputs[0], &c.inputs[2]);
    let drawn = oriented(&c.inputs[1], &c.inputs[3]);
    let axis = box_separating_axis(&light, &drawn);
    assert_eq!(axis.is_none(), c.output_u32(0) & 0xFF != 0, "case {}: separating axis {:?}", c.index, axis);
    axis
}

/// `0x004A5DC0` within two ulps of the boundary, on rows each of which answers differently for some other order of one
/// of the additions. 82 rows.
#[test]
fn fn_004a5dc0_order_of_additions() {
    let v = load(include_str!("fn_vectors/004a5dc0_order.vec"), "0x004a5dc0", 82);
    let meeting = v.cases.iter().filter(|c| check_box(c).is_none()).count();
    assert!(meeting > 0 && meeting < v.cases.len(), "both answers occur: {meeting} meet");
}

/// `0x00858150` within two ulps of the boundary, the same way for the sums of the radius scale and of the plane
/// distance. 12 rows. The harness divides exactly where a processor's `rcpps` estimates, and the port takes the
/// capture processor's estimate, which moves a transformed point by one ulp; these rows are ones on which both give
/// the same answer. The same holds for the box rows of [`fn_00857a90_order_of_additions`].
#[test]
fn fn_00858150_order_of_additions() {
    let v = load(include_str!("fn_vectors/00858150_order.vec"), "0x00858150", 12);
    for c in &v.cases {
        check_sphere_view(c);
    }
}

/// One view-sphere row. Returns the view, the result and the mask the port leaves.
fn check_sphere_view(c: &Case) -> (CullView, u32, u32) {
    let view = cull_view(&c.inputs[0], 0);
    let sphere = &c.inputs[2];
    let mut mask = word(&c.inputs[3], 0);
    let got = view_sphere_test(&view, &floats(&c.inputs[1], 0), floats(sphere, 0), f(sphere, 12), &mut mask);
    assert_eq!(got, c.output_u32(0), "case {}", c.index);
    assert_eq!(mask, word(&c.outputs[1], 0), "case {} mask", c.index);
    (view, got, mask)
}

/// One view-box row. Returns the view, the result and the mask the port leaves.
fn check_box_view(c: &Case) -> (CullView, bool, u32) {
    let view = cull_view(&c.inputs[0], 0);
    let corners = &c.inputs[2];
    let mut mask = word(&c.inputs[3], 0);
    let got = view_box_test(&view, &floats(&c.inputs[1], 0), floats(corners, 0), floats(corners, 12), &mut mask);
    assert_eq!(got, c.output_u32(0) & 0xFF != 0, "case {}", c.index);
    assert_eq!(mask, word(&c.outputs[1], 0), "case {} mask", c.index);
    (view, got, mask)
}

/// `0x00857A90` / `0x00857C00` with one corner within two ulps of a plane, the same way for each corner's sum against a
/// view plane and against an occluder's two planes. 148 rows.
#[test]
fn fn_00857a90_order_of_additions() {
    let v = load(include_str!("fn_vectors/00857a90_order.vec"), "0x00857a90", 148);
    for c in &v.cases {
        check_box_view(c);
    }
}

/// `0x004A68F0` whole with its one light's radius within two ulps of the sphere test's boundary, on an input where
/// another order of the three squares' sum answers differently. 1 row.
#[test]
fn fn_004a68f0_whole_order_of_additions() {
    let v = load(include_str!("fn_vectors/004a68f0_whole_order.vec"), "0x004a68f0", 1);
    let mut reached = Reached::default();
    for c in &v.cases {
        let sphere = &c.inputs[33];
        check_choice(c, Some((floats(sphere, 0), f(sphere, 12))), &mut reached);
    }
}

/// The occluder bits of the masks of a file's rows: how many were cleared and how many of the tested ones stayed.
#[derive(Default, Debug)]
struct Occluders {
    cleared: u32,
    kept: u32,
}

impl Occluders {
    fn count(&mut self, view: &CullView, before: u32, after: u32) {
        let tested = (1u32 << view.occluders.len()) - 1;
        self.cleared += (before & !after).count_ones();
        self.kept += (before & after & tested).count_ones();
    }

    fn assert_both(&self) {
        assert!(self.cleared >= 9 && self.kept >= 9, "occluder bits cleared and kept: {self:?}");
    }
}

/// `0x00858150`: the sphere test of a view, its result and the occluder mask it writes. 65 rows.
#[test]
fn fn_00858150_view_sphere_test() {
    let v = load(include_str!("fn_vectors/00858150.vec"), "0x00858150", 65);
    let mut results = [0usize; 3];
    let mut occluders = Occluders::default();
    for c in &v.cases {
        let (view, got, mask) = check_sphere_view(c);
        results[got as usize] += 1;
        occluders.count(&view, word(&c.inputs[3], 0), mask);
    }
    assert!(results.iter().all(|&n| n > 0), "every result occurs: {results:?}");
    occluders.assert_both();
}

/// `0x00857A90` and `0x00857C00` with eight points: the box test of a view and the occluder mask it writes. 74 rows.
#[test]
fn fn_00857a90_view_box_test() {
    let v = load(include_str!("fn_vectors/00857a90.vec"), "0x00857a90", 74);
    let mut outside = 0;
    let mut occluders = Occluders::default();
    for c in &v.cases {
        let (view, got, mask) = check_box_view(c);
        outside += usize::from(!got);
        occluders.count(&view, word(&c.inputs[3], 0), mask);
    }
    assert!(outside > 0 && outside < v.cases.len(), "both results occur");
    occluders.assert_both();
}

/// `0x004A6590`: the visible list of a view, the order of the update calls and the count. 52 rows.
#[test]
fn fn_004a6590_list_visible_lights() {
    let v = load(include_str!("fn_vectors/004a6590.vec"), "0x004a6590", 52);
    let mut listed = 0;
    for c in &v.cases {
        let entries = &c.inputs[1];
        let count = word(&c.inputs[3], 0) as usize;
        assert!(count <= 8, "the specs hold eight light nodes, the row says {count}");
        let index = half(&c.inputs[6], 0);
        let view = cull_view(&c.inputs[if index == 0 { 4 } else { 5 }], 0xB4);
        let lights: Vec<ManagedLight> = (0..count)
            .map(|i| {
                let n = &c.inputs[8 + i];
                ManagedLight {
                    hidden: n[0x10] & 1 == 1,
                    intensity: f(n, 0x1F0),
                    bounds: LightBounds {
                        matrix: floats(n, 0x40),
                        centre: floats(n, 0x84),
                        radius: f(n, 0x90),
                        min: floats(n, 0x94),
                        max: floats(n, 0xA0),
                    },
                }
            })
            .collect();
        let mut updated = Vec::new();
        let visible = list_visible_lights(&lights, &view, |i| updated.push(i));
        let address = |i: &usize| word(entries, 4 * i);
        let want: Vec<u32> = visible.iter().map(address).collect();
        assert_eq!(updated, visible, "case {}", c.index);
        let got: Vec<u32> = calls(&c.outputs[0], 1, 8).iter().map(|k| k[0]).collect();
        assert_eq!(got, want, "case {} update calls", c.index);
        assert_eq!(word(&c.outputs[2], 0), count as u32, "case {} count", c.index);
        assert_eq!(word(&c.outputs[2], 4), visible.len() as u32, "case {} visible count", c.index);
        for i in 0..8 {
            let expected = want.get(i).copied().unwrap_or_else(|| word(&c.inputs[2], 4 * i));
            assert_eq!(word(&c.outputs[1], 4 * i), expected, "case {} visible entry {i}", c.index);
        }
        listed += visible.len();
    }
    assert!(listed > 20, "lights listed over all rows: {listed}");
}

/// `0x004A5D70`: the light list's swap-remove; the four entries, the count and each node's slot. 22 rows.
#[test]
fn fn_004a5d70_light_list_remove() {
    let v = load(include_str!("fn_vectors/004a5d70.vec"), "0x004a5d70", 22);
    for c in &v.cases {
        let entries = &c.inputs[4];
        let handles: [u32; 4] = std::array::from_fn(|i| word(entries, 4 * i));
        // the list's words 0..3 hold n0, n1, n2 and the removed node
        let nodes = [&c.inputs[1], &c.inputs[2], &c.inputs[3], &c.inputs[0]];
        let mut slots: std::collections::BTreeMap<u32, i32> =
            handles.iter().zip(nodes).map(|(h, n)| (*h, word(n, 0x1F4) as i32)).collect();
        let mut list = LightList { entries: [0; 0x400], count: word(&c.inputs[5], 0) as i32 };
        list.entries[..4].copy_from_slice(&handles);
        assert!(list.remove(handles[3], &mut slots), "case {}", c.index);
        for i in 0..4 {
            assert_eq!(list.entries[i], word(&c.outputs[0], 4 * i), "case {} entry {i}", c.index);
        }
        assert_eq!(list.count, word(&c.outputs[1], 0) as i32, "case {} count", c.index);
        let after = [&c.outputs[3], &c.outputs[4], &c.outputs[5], &c.outputs[2]];
        for (i, (h, n)) in handles.iter().zip(after).enumerate() {
            assert_eq!(slots[h], word(n, 0x1F4) as i32, "case {} node {i} slot", c.index);
        }
    }
}

/// `0x005280B0`: a whole object's row, kept in its word `+0x346`; the call it makes to the choice, the row it returns
/// (AX) and the word it leaves. The choice itself is a routine poked over `0x004A68F0` that answers the row's own
/// value. 28 rows.
#[test]
fn fn_005280b0_object_light_row() {
    let v = load(include_str!("fn_vectors/005280b0.vec"), "0x005280b0", 28);
    let (mut chosen, mut reused) = (0, 0);
    let mut answers = std::collections::BTreeSet::new();
    for c in &v.cases {
        let object = word(&c.inputs[1], 0).wrapping_sub(0x300);
        let mut cached = half(&c.inputs[0], 0x346);
        let answer = half(&c.inputs[3], 0);
        let mut asked = 0;
        let row = object_light_row(&mut cached, || {
            asked += 1;
            answer
        });
        assert_eq!(c.output_u32(0) as u16, row, "case {}", c.index);
        assert_eq!(half(&c.outputs[2], 0x346), cached, "case {} word +0x346", c.index);
        let made = &c.outputs[1];
        assert_eq!(word(made, 4), asked, "case {} choices made", c.index);
        if asked == 1 {
            let scene = word(&c.inputs[2], 0);
            let arguments = [word(made, 8), word(made, 12), word(made, 16), word(made, 20)];
            assert_eq!(arguments, [scene + 0x430, object + 0x40, object + 0x94, object + 0x84], "case {}", c.index);
            answers.insert(answer);
            chosen += 1;
        } else {
            reused += 1;
        }
    }
    assert!(chosen > 0 && reused > 0, "both branches: {chosen} chosen, {reused} reused");
    assert!(answers.len() >= 4, "different rows were stored: {answers:?}");
}

/// The bytes of a packet, `+0x000..+0x2A4`. The exe copies 0x2B0 bytes; the last 12 are stack words no instruction of
/// the builder writes, and they are not part of the packet.
const PACKET_BYTES: usize = 0x2A4;

fn packet(b: &[u8]) -> DrawLightPacket {
    DrawLightPacket {
        points: std::array::from_fn(|i| floats(b, 0x30 * i)),
        spots: std::array::from_fn(|i| floats(b, 0x180 + 0x40 * i)),
        point_mask: std::array::from_fn(|i| word(b, 0x280 + 4 * i)),
        spot_mask: std::array::from_fn(|i| word(b, 0x290 + 4 * i)),
        class: word(b, 0x2A0),
    }
}

fn packet_words(p: &DrawLightPacket) -> Vec<u32> {
    let floats = p.points.iter().flatten().chain(p.spots.iter().flatten()).map(|w| w.to_bits());
    let words: Vec<u32> =
        floats.chain(p.point_mask).chain(p.spot_mask).chain(std::iter::once(p.class)).collect();
    assert_eq!(words.len() * 4, PACKET_BYTES);
    words
}

fn placeholders(point: &[u8], spot: &[u8]) -> PlaceholderLights {
    PlaceholderLights { point: floats(point, 0), spot: floats(spot, 0) }
}

/// What the rows of a whole-choice file reached.
#[derive(Default, Debug)]
struct Reached {
    built: usize,
    without_light: usize,
    full_ring: usize,
    eight_points: usize,
    four_spots: usize,
    occluded: usize,
    aged_out: usize,
}

/// One row of the whole-choice vectors: the port's [`DrawLightRing::choose`] against the row number, the ring head, the
/// four ring rows, every light's last-visible frame and every query's call count.
fn check_choice(c: &Case, sphere: Option<([f32; 3], f32)>, reached: &mut Reached) {
    let count = word(&c.inputs[8], 0) as usize;
    assert!(count <= 14, "the specs hold fourteen light nodes, the row says {count}");
    let list = &c.inputs[7];
    let mut lights: Vec<ListedLight> = (0..count)
        .map(|i| {
            assert_eq!(word(list, 4 * i), 0x019F_3000 + 0x300 * i as u32, "case {}: list order", c.index);
            let n = &c.inputs[19 + i];
            let at = usize::from(half(n, 0x1C0));
            assert!(at < 3, "the query ring has three entries");
            let id = word(n, 0x1C4 + 4 * at);
            ListedLight {
                bounds: LightBounds {
                    matrix: floats(n, 0x40),
                    centre: [0.0; 3],
                    radius: f(n, 0x90),
                    min: floats(n, 0x94),
                    max: floats(n, 0xA0),
                },
                candidate: DrawLightCandidate {
                    query: (id != 0xFFFF).then_some(id),
                    last_visible_frame: word(n, 0x1D0),
                    kind: word(n, 0x1E0) as i32,
                },
                point_record: floats(n, 0x210),
                spot_record: floats(n, 0x220),
            }
        })
        .collect();
    let drawn = DrawnBounds {
        oriented_box: OrientedBox { min: floats(&c.inputs[2], 0), max: floats(&c.inputs[2], 12), matrix: floats(&c.inputs[1], 0) },
        sphere,
    };
    let mut ring =
        DrawLightRing { head: half(&c.inputs[5], 0), buffer: word(&c.inputs[6], 0), ..Default::default() };
    assert!(ring.buffer < 2);
    const ROWS: [(usize, usize); 4] = [(0, 2), (0, 511), (1, 2), (1, 511)];
    for (k, &(buffer, row)) in ROWS.iter().enumerate() {
        ring.rows[buffer][row] = packet(&c.inputs[15 + k]);
    }
    let queries: [&[u8]; 4] = std::array::from_fn(|i| c.inputs[9 + i].as_slice());
    let mut asked = [0u32; 4];
    let frame = word(&c.inputs[3], 0);
    let enabled = word(&c.inputs[4], 0) >> 4 & 1 == 1;
    let empty = placeholders(&c.inputs[13], &c.inputs[14]);
    let head_before = ring.head;
    let row = ring.choose(
        &mut lights,
        &drawn,
        frame,
        enabled,
        |q| {
            asked[q as usize] += 1;
            let query = queries[q as usize];
            if word(query, 0) == 0 {
                reached.occluded += usize::from(word(query, 4) == 0);
                QueryAnswer::Pixels(word(query, 4))
            } else {
                QueryAnswer::NotReady
            }
        },
        &empty,
    );
    assert_eq!(c.output_u32(0) as u16, row, "case {} row", c.index);
    assert_eq!(half(&c.outputs[1], 0), ring.head, "case {} head", c.index);
    for (q, &times) in asked.iter().enumerate() {
        let out = &c.outputs[2 + q];
        assert_eq!(word(out, 8), times, "case {} query {q} calls", c.index);
        if times > 0 {
            // GetData(&pixels, 4, D3DGETDATA_FLUSH)
            assert_eq!((word(out, 12), word(out, 16)), (4, 1), "case {} query {q} arguments", c.index);
        }
    }
    for (i, light) in lights.iter().enumerate() {
        assert_eq!(word(&c.outputs[6 + i], 0), light.candidate.last_visible_frame, "case {} light {i} frame", c.index);
        reached.aged_out += usize::from(frame.wrapping_sub(light.candidate.last_visible_frame) > 3);
    }
    for i in count..14 {
        assert_eq!(word(&c.outputs[6 + i], 0), word(&c.inputs[19 + i], 0x1D0), "case {} unlisted light {i}", c.index);
    }
    for (k, &(buffer, row)) in ROWS.iter().enumerate() {
        let out = &c.outputs[20 + k];
        let exe: Vec<u32> = (0..PACKET_BYTES / 4).map(|i| word(out, 4 * i)).collect();
        assert_eq!(packet_words(&ring.rows[buffer][row]), exe, "case {} buffer {buffer} row {row}", c.index);
    }
    if row != 1 {
        reached.built += 1;
        let written = &ring.rows[ring.buffer as usize][usize::from(row)];
        if ROWS.contains(&(ring.buffer as usize, usize::from(row))) {
            reached.eight_points += usize::from(written.class & 1 == 1 && written.points.iter().all(|p| *p != empty.point));
            reached.four_spots += usize::from(written.class & 2 == 2 && written.spots.iter().all(|s| *s != empty.spot));
        }
    } else if ring.head == head_before {
        reached.without_light += 1;
    } else {
        reached.full_ring += 1;
    }
}

fn assert_reached(r: &Reached) {
    assert!(
        r.built >= 8 && r.without_light >= 2 && r.full_ring >= 2 && r.eight_points >= 1 && r.four_spots >= 1,
        "{r:?}"
    );
    assert!(r.occluded >= 4 && r.aged_out >= 2, "{r:?}");
}

/// `0x004A66F0` whole, with the box test, the packet builder and the query's `GetData` (a poked routine) running.
/// 31 rows.
#[test]
fn fn_004a66f0_choose_draw_lights() {
    let v = load(include_str!("fn_vectors/004a66f0_whole.vec"), "0x004a66f0", 31);
    let mut reached = Reached::default();
    for c in &v.cases {
        check_choice(c, None, &mut reached);
    }
    assert_reached(&reached);
}

/// `0x004A68F0` whole, the same with the sphere test. 34 rows.
#[test]
fn fn_004a68f0_choose_draw_lights_with_sphere() {
    let v = load(include_str!("fn_vectors/004a68f0_whole.vec"), "0x004a68f0", 34);
    let mut reached = Reached::default();
    for c in &v.cases {
        let sphere = &c.inputs[33];
        check_choice(c, Some((floats(sphere, 0), f(sphere, 12))), &mut reached);
    }
    assert_reached(&reached);
}

/// The light-ring part of `0x00853E00`: the buffer toggled, the packet with no light in rows 0 and 1 and the head at
/// 2. The rows of the other buffer stay. The rest of the function is not compared. 14 rows: first frames (the packet is
/// packed from the placeholders) and six later ones (the stored packet is copied), two of them with a stored packet
/// that no packing of their placeholders gives.
#[test]
fn fn_00853e00_light_ring_reset() {
    let v = load(include_str!("fn_vectors/00853e00.vec"), "0x00853e00", 14);
    let (mut later, mut distinct) = (0, 0);
    for c in &v.cases {
        let empty = placeholders(&c.inputs[4], &c.inputs[5]);
        let mut ring =
            DrawLightRing { head: half(&c.inputs[0], 0), buffer: word(&c.inputs[1], 0), ..Default::default() };
        for buffer in 0..2 {
            for row in 0..2 {
                ring.rows[buffer][row] = packet(&c.inputs[6 + buffer][0x2B0 * row..]);
            }
        }
        if word(&c.inputs[2], 0) & 1 == 1 {
            // a later frame: the ring holds the packet of its first one (the block's `+0x40`)
            later += 1;
            let stored = packet(&c.inputs[3][0x40..]);
            distinct += usize::from(stored.class != 0 && stored.points[0] != empty.point);
            ring.empty = Some(stored);
        }
        ring.begin_frame(&empty);
        assert_eq!(half(&c.outputs[0], 0), ring.head, "case {} head", c.index);
        assert_eq!(word(&c.outputs[1], 0), ring.buffer, "case {} buffer", c.index);
        for buffer in 0..2 {
            for row in 0..2 {
                let out = &c.outputs[3 + buffer][0x2B0 * row..];
                let exe: Vec<u32> = (0..PACKET_BYTES / 4).map(|i| word(out, 4 * i)).collect();
                assert_eq!(packet_words(&ring.rows[buffer][row]), exe, "case {} buffer {buffer} row {row}", c.index);
            }
        }
    }
    assert_eq!(later, 6);
    assert!(distinct >= 2, "rows whose stored packet differs from a packed one: {distinct}");
}
