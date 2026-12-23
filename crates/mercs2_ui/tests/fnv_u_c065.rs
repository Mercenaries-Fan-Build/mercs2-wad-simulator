//! The exe's own machine code for the world marks (`mercs2_ui::world_marks`): each vectors file in
//! `tests/fn_vectors/` is one function of the PC v1.0 image run by `mercs2_probe fn-vectors` from the spec of
//! the same name, and each test gives the same inputs to the port's item and compares what comes out.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file, check it is for `function` and the image above, and that every row returned.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty() && v.cases.iter().all(|c| c.end == End::Returned), "every row returns");
        v
    }

    pub fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    pub fn float(b: &[u8], at: usize) -> f32 {
        f32::from_bits(word(b, at))
    }

    pub fn vec3(b: &[u8], at: usize) -> [f32; 3] {
        [float(b, at), float(b, at + 4), float(b, at + 8)]
    }

    pub fn put(b: &mut [u8], at: usize, w: u32) {
        b[at..at + 4].copy_from_slice(&w.to_le_bytes());
    }

    pub fn put3(b: &mut [u8], at: usize, v: [f32; 3]) {
        for (k, f) in v.iter().enumerate() {
            put(b, at + 4 * k, f.to_bits());
        }
    }

    fn signalling(w: u32) -> bool {
        w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 && w & 0x0040_0000 == 0
    }

    /// A signalling NaN loaded on the x87 (`fld`) is quieted by a processor and not by the harness's
    /// emulator: on a row with one among the float inputs `floats`, both sides of a float output word are
    /// compared with the quiet bit set.
    pub fn quiet(floats: &[u8], out: &mut [u8]) {
        if !floats.as_chunks::<4>().0.iter().any(|c| signalling(word(c, 0))) {
            return;
        }
        for at in (0..out.len() / 4).map(|k| 4 * k) {
            let w = word(out, at);
            if w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 {
                put(out, at, w | 0x0040_0000);
            }
        }
    }

    pub fn inputs(c: &Case, i: usize) -> &[u8] {
        &c.inputs[i]
    }

    /// The text up to the terminator.
    pub fn text(b: &[u8]) -> String {
        b.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect()
    }
}

use mercs2_formats::fn_vectors::{Case, RecordedCall, Vectors};
use mercs2_ui::world_marks::{
    any_view_within, clamp_to_screen_edge, faction_icon, mark_source_list, objective_box, objective_box_draws,
    other_player_mark, player_marks, text_mark_draws, BoxView, view_points, waypoint_marks, BoxList, BoxMark, BoxSource, IconAnchor, LocalPlayer, MarkDraw,
    MarkTransform, MarkView, MarkedPlayer, ObjectiveRecord, PlayerTextures, TextMark, TextMarks, WaypointPlayer, BOX_CAP,
    TEXT_MARK_CAP,
};
use support::{float, inputs, put, put3, quiet, text, vec3, word};

/// A list holding `count` marks, as the overlay's count says.
fn filled(count: usize) -> TextMarks {
    assert!(count <= TEXT_MARK_CAP, "the spec bounds the count");
    TextMarks { marks: vec![TextMark { position: [0.0; 3], guid: 0, texture: 0, clamp_to_edge: 0, text: String::new() }; count] }
}

/// The record bytes and counts the exe leaves for the marks `list` holds past `start`, and the check that
/// each text is the number `_snprintf` was given, cut as the caller cuts it. The text bytes themselves go
/// through the two stubbed C functions, so the records' text stays zero.
fn check_added(c: &Case, calls: &[RecordedCall], list: &TextMarks, start: usize, buffer: usize, records: usize, counts_in: usize) {
    let mut want = vec![0u8; 576];
    let mut counts = c.inputs[counts_in].clone();
    for (k, m) in list.marks.iter().enumerate().skip(start) {
        let at = (buffer + 2 * k) * 0x24;
        put3(&mut want, at, m.position);
        put(&mut want, at + 0x0C, m.guid);
        put(&mut want, at + 0x10, m.texture);
        want[at + 0x14] = m.clamp_to_edge;
    }
    put(&mut counts, 4 * buffer, list.marks.len() as u32);
    assert_eq!(c.outputs[records], want, "case {} records", c.index);
    assert_eq!(c.outputs[records + 1], counts, "case {} counts", c.index);
    let printed: Vec<String> = calls
        .iter()
        .filter(|k| k.stub == "snprintf")
        .map(|k| {
            assert_eq!(&k.args[2].bytes, b"%d\0", "case {} format", c.index);
            let mut s = (k.args[3].word as i32).to_string();
            s.truncate(k.args[1].word as usize);
            s
        })
        .collect();
    let texts: Vec<String> = list.marks[start..].iter().filter(|m| !m.text.is_empty()).map(|m| m.text.clone()).collect();
    // A full list or an owner's state refuses a mark after its number was formatted: then the marks that
    // were taken have the first numbers. Otherwise every number has its mark.
    assert!(printed.starts_with(&texts), "case {} numbers {texts:?} {printed:?}", c.index);
    if list.marks.len() < TEXT_MARK_CAP && !matches!(c_owner(c, counts_in), Some(1 | 2)) {
        assert_eq!(texts, printed, "case {} numbers", c.index);
    }
}

/// The owner's state: the input after the counts.
fn c_owner(c: &Case, counts_in: usize) -> Option<u32> {
    c.inputs.get(counts_in + 1).filter(|b| b.len() == 4).map(|b| word(b, 0))
}

fn calls_of(v: &Vectors, c: &Case) -> Vec<RecordedCall> {
    v.calls(c.index as usize, c.outputs.len() - 1).expect("calls decode")
}

/// The transform a row's slot gives: `None` for index 0x100, the empty page.
fn transform_at(index: u32, table: &[u8]) -> Option<MarkTransform> {
    if index >= 0x100 {
        return None;
    }
    let at = index as usize * 0x20;
    let f = |k: usize| if at + k + 4 <= table.len() { float(table, at + k) } else { 0.0 };
    Some(MarkTransform {
        position: [f(0), f(4), f(8)],
        stamp: if at + 16 <= table.len() { word(table, at + 12) } else { 0 },
        rotation: [f(16), f(20), f(24), f(28)],
    })
}

/// `0x611510` (`other_player_mark`): the lifted point, the clamp flag and the distance in metres.
#[test]
fn fn_00611510_other_player_mark() {
    let v = support::load(include_str!("fn_vectors/00611510.vec"), "0x00611510");
    let (mut near, mut far, mut none) = (0, 0, 0);
    for c in &v.cases {
        let b = usize::from(c.inputs[6][0]);
        let count = word(inputs(c, 7), 4 * b) as usize;
        let mut list = filled(count);
        let transform = transform_at(word(inputs(c, 4), 0), inputs(c, 5)).map(|t| t.position);
        other_player_mark(
            &mut list,
            c.input_u32(0),
            vec3(inputs(c, 2), 0),
            c.input_u32(3),
            transform,
            Some(word(inputs(c, 8), 0)),
        );
        check_added(c, &calls_of(&v, c), &list, count, b, 0, 7);
        match list.marks.get(count) {
            Some(m) if m.text.is_empty() => near += 1,
            Some(_) => far += 1,
            None => none += 1,
        }
    }
    assert!(near > 0 && far > 0 && none > 0, "{near}, {far}, {none}");
}

/// `0x611D50` on one vectors file; `has_record` is whether `0x649C00` finds the waypoint.
fn check_waypoints(v: &Vectors, has_record: bool) -> usize {
    let mut added = 0;
    for c in &v.cases {
        // 00611d50z.yaml has fewer arguments: self, index, xf, p0c, p1c, counts, records.
        let (index, xf, buffer, counts, owner, records_out) = if has_record { (1, 2, 11, 12, 13, 0) } else { (1, 2, 0, 5, 0, 0) };
        let (guids, states, keys, points, b) = if has_record {
            (
                [word(inputs(c, 3), 0), word(inputs(c, 6), 0)],
                [word(inputs(c, 4), 0), word(inputs(c, 7), 0)],
                [word(inputs(c, 5), 0), word(inputs(c, 8), 0)],
                [vec3(inputs(c, 9), 0), vec3(inputs(c, 10), 0)],
                usize::from(c.inputs[buffer][0]),
            )
        } else {
            ([0, 0], [0, 0], [word(inputs(c, 3), 0), word(inputs(c, 4), 0)], [[0.0; 3]; 2], 0)
        };
        let count = word(inputs(c, counts), 4 * b) as usize;
        let mut list = filled(count);
        let live = states.iter().filter(|&&s| s != u32::MAX).count() as i32;
        let mut looked = 0;
        let slots: Vec<Option<WaypointPlayer>> = (0..2)
            .map(|p| {
                let gone = states[p] == u32::MAX;
                let waypoint = (has_record && keys[p] != 0 && !gone && live >= 1).then(|| {
                    looked += 1;
                    points[looked - 1]
                });
                let owner_state = has_record.then(|| word(inputs(c, owner), 0));
                Some(WaypointPlayer { guid: guids[p], gone, waypoint, owner_state })
            })
            .collect();
        // The local player (slot 0) keeps its transform whether it is gone or not.
        let viewer = transform_at(word(inputs(c, index), 0), inputs(c, xf)).map(|t| t.position);
        waypoint_marks(&mut list, live, viewer, &slots);
        let calls = calls_of(v, c);
        if has_record {
            check_added(c, &calls, &list, count, b, records_out, counts);
        } else {
            assert_eq!(list.marks.len(), count, "case {}: no record, no mark", c.index);
            assert_eq!(c.outputs[1], c.inputs[counts], "case {} counts", c.index);
            assert!(c.outputs[0].iter().all(|&x| x == 0), "case {} records", c.index);
        }
        added += list.marks.len() - count;
    }
    added
}

/// `0x611D50` (`waypoint_marks`): a record at each waypoint with the distance, none without one.
#[test]
fn fn_00611d50_waypoint_marks() {
    let added = check_waypoints(&support::load(include_str!("fn_vectors/00611d50.vec"), "0x00611d50"), true);
    assert!(added > 40, "{added}");
    let none = check_waypoints(&support::load(include_str!("fn_vectors/00611d50z.vec"), "0x00611d50"), false);
    assert_eq!(none, 0);
}

/// `0x611310` on one vectors file: `00611310.yaml`'s arguments.
fn check_players(v: &Vectors, flagged: bool, textures: [u32; 2]) -> (usize, usize) {
    let (mut remote_marks, mut countdowns) = (0, 0);
    for c in &v.cases {
        // self, index, xf, viewpos, p0a, p0b, p0r, p0t, p1a, p1b, p1r, p1t, enabled, buffer, counts, owner, records
        let b = usize::from(c.inputs[13][0]);
        let count = word(inputs(c, 14), 4 * b) as usize;
        let mut list = filled(count);
        let guids = [word(inputs(c, 4), 0), word(inputs(c, 8), 0)];
        let states = [word(inputs(c, 5), 0), word(inputs(c, 9), 0)];
        let remote = [c.inputs[6][0] != 0, c.inputs[10][0] != 0];
        let calls = calls_of(v, c);
        let keys: Vec<u32> = calls.iter().filter(|k| k.stub == "find").map(|k| k.args[1].word).collect();
        // GetTransform's k-th call takes the k-th index word; a player the exe did not look up is given a
        // point, so that a mark the port adds for it shows.
        let at = |guid: u32, skip: usize| match keys.iter().enumerate().skip(skip).find(|(_, &g)| g == guid) {
            Some((k, _)) => transform_at(word(inputs(c, 1), 4 * k), inputs(c, 2)).map(|t| t.position),
            None => Some([1.0, 2.0, 3.0]),
        };
        let view_of = |p: usize| {
            if remote[p] {
                Some(p as u32)
            } else {
                (states[p] as i32 >= 0).then_some(0)
            }
        };
        let owner_state = Some(word(inputs(c, 15), 0));
        let slots: Vec<Option<MarkedPlayer>> = [7usize, 11]
            .iter()
            .enumerate()
            .map(|(p, &t)| {
                Some(MarkedPlayer {
                    guid: guids[p],
                    gone: states[p] == u32::MAX,
                    view: view_of(p),
                    remote: remote[p],
                    in_local_set: false,
                    flagged,
                    counting: c.inputs[t][4] != 0,
                    seconds: float(inputs(c, t), 0),
                    transform: at(guids[p], 1),
                    owner_state,
                })
            })
            .collect();
        let local = LocalPlayer {
            view: view_of(0).map(|r| (r, vec3(inputs(c, 3), 0))),
            transform: keys.first().and_then(|_| transform_at(word(inputs(c, 1), 0), inputs(c, 2)).map(|t| t.position)),
        };
        let live = states.iter().filter(|&&s| s != u32::MAX).count() as i32;
        let textures = PlayerTextures { plain: textures[0], flagged: textures[1] };
        player_marks(&mut list, Some(&local), live, &slots, textures, c.inputs[12][0] != 0);
        check_added(c, &calls, &list, count, b, 0, 14);
        for m in &list.marks[count..] {
            if m.texture != 0 {
                remote_marks += 1;
            } else {
                countdowns += 1;
            }
        }
    }
    (remote_marks, countdowns)
}

/// `0x611310` (`player_marks`): who gets a mark, which texture, and the seconds.
#[test]
fn fn_00611310_player_marks() {
    let textures = [0x1111_1111, 0x2222_2222];
    let plain = support::load(include_str!("fn_vectors/00611310.vec"), "0x00611310");
    let (marks, countdowns) = check_players(&plain, false, textures);
    assert!(marks > 0 && countdowns > 0, "{marks}, {countdowns}");
    let flagged = support::load(include_str!("fn_vectors/00611310b.vec"), "0x00611310");
    // 00611310b.yaml: self, index, xf, viewpos, ... the same order.
    let (marks, _) = check_players(&flagged, true, textures);
    assert!(marks > 0, "the second texture");
    let inset = support::load(include_str!("fn_vectors/00611310c.vec"), "0x00611310");
    for c in &inset.cases {
        // self, index, xf, p0a, p0r, p1a, p1r, counts, records
        let count = word(inputs(c, 7), 0) as usize;
        let mut list = filled(count);
        let slot = MarkedPlayer {
            guid: word(inputs(c, 5), 0),
            gone: false,
            view: Some(1),
            remote: true,
            in_local_set: true,
            flagged: false,
            counting: false,
            seconds: 0.0,
            transform: Some([1.0; 3]),
            owner_state: None,
        };
        let local = LocalPlayer { view: Some((0, [0.0; 3])), transform: None };
        player_marks(&mut list, Some(&local), 2, &[Some(slot)], PlayerTextures { plain: 1, flagged: 2 }, false);
        assert_eq!(list.marks.len(), count, "case {}", c.index);
        assert_eq!(c.outputs[1], c.inputs[7], "case {} counts", c.index);
        assert!(c.outputs[0].iter().all(|&x| x == 0), "case {} records", c.index);
    }
}

/// `0x610840` (`faction_icon`): whether the icon is pushed, where, and with which texture.
#[test]
fn fn_00610840_faction_icon() {
    let v = support::load(include_str!("fn_vectors/00610840.vec"), "0x00610840");
    let (mut pushed, mut not) = (0, 0);
    for c in &v.cases {
        // guid, self, row, record, index, xf, n, near, points
        let count = usize::from(u16::from_le_bytes([c.inputs[6][0], c.inputs[6][1]]));
        assert!(count <= 3, "case {}: the spec bounds the count", c.index);
        let views: Vec<[f32; 3]> = (0..count.saturating_sub(1)).map(|k| vec3(inputs(c, 8), 12 * k)).collect();
        let has = c.input_u32(0) != 0;
        let record = inputs(c, 3);
        let icon = faction_icon(
            has.then(|| word(inputs(c, 2), 0)),
            has.then(|| IconAnchor { point: vec3(record, 0), height: float(record, 12) }),
            transform_at(word(inputs(c, 4), 0), inputs(c, 5)),
            &views,
            float(inputs(c, 7), 0),
        );
        let calls = calls_of(&v, c);
        let pushes: Vec<&RecordedCall> = calls.iter().filter(|k| k.stub == "icon").collect();
        match icon {
            Some(i) => {
                assert_eq!(pushes.len(), 1, "case {}", c.index);
                let mut want = vec![0u8; 12];
                put3(&mut want, 0, i.position);
                assert_eq!(pushes[0].args[0].bytes, want, "case {} position", c.index);
                assert_eq!([pushes[0].args[1].word, pushes[0].args[2].word, pushes[0].args[3].word], [i.texture, 0, 0], "case {}", c.index);
                pushed += 1;
            }
            None => {
                assert!(pushes.is_empty(), "case {}", c.index);
                not += 1;
            }
        }
    }
    assert!(pushed > 10 && not > 5, "{pushed}, {not}");
}

/// `0x612560` on one vectors file. `answers` is whether the object answers the query; the six floats it
/// would write are not compared (the stubbed query writes none).
fn check_boxes(v: &Vectors, answers: bool) -> usize {
    let mut moved = 0;
    for c in &v.cases {
        // self, record, index, xf, buffer, counts, slots
        let b = usize::from(c.inputs[4][0]);
        let r = inputs(c, 1);
        let record = ObjectiveRecord {
            flags: r[0],
            height: float(r, 8),
            size: float(r, 12),
            params: vec3(r, 20),
            word_28: word(r, 40),
            shift: vec3(r, 48),
            position: vec3(r, 60),
            offset: vec3(r, 72),
            anchor: vec3(r, 96),
        };
        let old = inputs(c, 6);
        let at = b * 0x68;
        let slot = BoxMark { age: word(old, at + 0x0C), flags: old[at + 0x64], ..BoxMark::default() };
        let mut list = BoxList { slots: vec![slot], count: 0, overflowed: false };
        let transform = transform_at(word(inputs(c, 2), 0), inputs(c, 3));
        let bounds = answers.then_some([0.0; 6]);
        assert!(objective_box(&mut list, &record, bounds, [0.0; 6], transform), "case {}", c.index);
        let m = &list.slots[0];
        let mut want = old.to_vec();
        put3(&mut want, at, m.position);
        put(&mut want, at + 0x0C, m.age);
        for k in 0..4 {
            put(&mut want, at + 0x10 + 4 * k, m.rotation[k].to_bits());
        }
        put3(&mut want, at + 0x20, m.anchor);
        put3(&mut want, at + 0x2C, m.offset);
        put(&mut want, at + 0x38, m.size.to_bits());
        put3(&mut want, at + 0x3C, m.params);
        put(&mut want, at + 0x48, m.word_28);
        want[at + 0x64] = m.flags;
        let mut got = c.outputs[0].clone();
        for side in [&mut got, &mut want] {
            side[at + 0x4C..at + 0x64].fill(0);
        }
        quiet(r, &mut got);
        quiet(r, &mut want);
        assert_eq!(got, want, "case {} slot", c.index);
        let mut counts = c.inputs[5].clone();
        put(&mut counts, 4 * b, 1);
        assert_eq!(c.outputs[1], counts, "case {} counts", c.index);
        moved += usize::from(transform.is_some());
    }
    moved
}

/// `0x612560` (`objective_box`): every byte of the slot but the six floats of the query.
#[test]
fn fn_00612560_objective_box_but_bounds() {
    let moved = check_boxes(&support::load(include_str!("fn_vectors/00612560.vec"), "0x00612560"), true);
    assert!(moved > 40, "{moved}");
    let moved = check_boxes(&support::load(include_str!("fn_vectors/00612560q.vec"), "0x00612560"), false);
    assert!(moved > 10, "{moved}");
}

/// `0x6128C0` (`objective_box_draws`): every bar's two corners and colour, in order.
#[test]
fn fn_006128c0_objective_box_draws() {
    let v = support::load(include_str!("fn_vectors/006128c0.vec"), "0x006128c0");
    let (mut bars, mut none, mut all, mut some) = (0, 0, 0, 0);
    for c in &v.cases {
        // box, view, ax, ay, colour, lx, ly, lz, hx, hy, hz, context, v0, v1, m0, m1
        let n = c.input_u32(1) as usize;
        let calls = calls_of(&v, c);
        if word(inputs(c, 11), 0) == 0 {
            assert!(calls.is_empty(), "case {}: no context, no calls", c.index);
            continue;
        }
        let record = inputs(c, 0);
        let size = inputs(c, 12 + n);
        let matrix = inputs(c, 14 + n);
        let colour: [f32; 4] = std::array::from_fn(|k| float(inputs(c, 4), 4 * k));
        let draws = objective_box_draws(&BoxView {
            position: vec3(record, 0),
            rotation: std::array::from_fn(|k| float(record, 16 + 4 * k)),
            bounds: std::array::from_fn(|k| c.input_f32(5 + k)),
            size: [word(size, 0) as i32, word(size, 4) as i32],
            to_clip: std::array::from_fn(|k| float(matrix, 4 * k)),
            arm: [c.input_f32(2), c.input_f32(3)],
            colour,
        });
        assert_eq!(calls.len(), draws.len(), "case {} number of bars", c.index);
        for (k, (got, want)) in calls.iter().zip(&draws).enumerate() {
            let MarkDraw::Bar { from, to, colour } = want else { panic!("case {}: not a bar", c.index) };
            let at = [got.args[1].word, got.args[2].word, got.args[3].word, got.args[4].word];
            assert_eq!(at, [from[0], from[1], to[0], to[1]].map(f32::to_bits), "case {} bar {k}", c.index);
            let constants: Vec<u32> = got.args[5..12].iter().map(|a| a.word).collect();
            let one = 1.0f32.to_bits();
            assert_eq!(constants, [0, 0, one, one, 0, one, one], "case {} bar {k}", c.index);
            assert_eq!(got.args[12].bytes, colour.iter().flat_map(|f| f.to_bits().to_le_bytes()).collect::<Vec<u8>>(), "case {} colour", c.index);
        }
        bars += draws.len();
        none += usize::from(draws.is_empty());
        all += usize::from(draws.len() == 8);
        some += usize::from(!draws.is_empty() && draws.len() < 8);
    }
    assert!(bars > 200 && none > 5 && all > 10 && some > 0, "{bars}, {none}, {all}, {some}");
}

/// `0x611860` (`text_mark_draws`): the quads and the texts, in order, with what the two draw helpers are
/// given.
#[test]
fn fn_00611860_text_mark_draws() {
    let v = support::load(include_str!("fn_vectors/00611860.vec"), "0x00611860");
    let (mut sprites, mut texts, mut faded) = (0, 0, 0);
    for c in &v.cases {
        // self, view, bufarg, vt, context, current, aspect, v0, v1, e0, e1, m0, m1, counts, records
        let n = c.input_u32(1) as usize;
        let b = c.input_u32(2) as usize;
        let cur = usize::from(c.inputs[5][0]);
        // No draw context: the exe draws nothing (the port's caller has no context to test).
        if word(inputs(c, 4), 0) == 0 {
            assert!(calls_of(&v, c).is_empty(), "case {}: no context, no calls", c.index);
            continue;
        }
        let count = word(inputs(c, 13), 4 * b) as usize;
        assert!(count <= 3, "case {}: the spec bounds the count", c.index);
        let records = inputs(c, 14);
        let list = TextMarks {
            marks: (0..count)
                .map(|k| {
                    let at = (b + 2 * k) * 0x24;
                    TextMark {
                        position: vec3(records, at),
                        guid: word(records, at + 12),
                        texture: word(records, at + 16),
                        clamp_to_edge: records[at + 20],
                        text: text(&records[at + 21..at + 36]),
                    }
                })
                .collect(),
        };
        let size = inputs(c, 7 + cur);
        let matrix = inputs(c, 11 + n);
        let view = MarkView {
            eye: vec3(inputs(c, 9 + cur), 0),
            size: [word(size, 0) as i32, word(size, 4) as i32],
            to_clip: std::array::from_fn(|k| float(matrix, 4 * k)),
            aspect: float(inputs(c, 6), 0),
            scale: float(inputs(c, 7 + n), 12),
        };
        // The stub answers 1, 0, 1 by the order of the calls, one a mark.
        let asked = std::cell::Cell::new(0);
        let draws = text_mark_draws(&list, &view, |_| {
            let k = asked.replace(asked.get() + 1);
            k != 1
        });
        let calls = calls_of(&v, c);
        let drawn: Vec<&RecordedCall> = calls.iter().filter(|k| k.stub == "quad" || k.stub == "text").collect();
        let hashes: Vec<u32> = calls.iter().filter(|k| k.stub == "resident").map(|k| k.args[0].word).collect();
        assert_eq!(drawn.len(), draws.len(), "case {} number of draws", c.index);
        let mut sprite_hashes = Vec::new();
        for (got, want) in drawn.iter().zip(&draws) {
            match want {
                MarkDraw::Sprite { texture, centre, half, colour, z } => {
                    assert_eq!(got.stub, "quad", "case {}", c.index);
                    sprite_hashes.push(*texture);
                    assert_eq!([got.args[1].word, got.args[2].word, got.args[3].word, got.args[4].word], [4, 0x019B_3020, z.to_bits(), 1]);
                    let [x0, x1] = [centre[0] - half[0], centre[0] + half[0]];
                    let [y0, y1] = [centre[1] - half[1], centre[1] + half[1]];
                    let corners = [[x0, y0, 0.0, 0.0], [x0, y1, 0.0, 1.0], [x1, y0, 1.0, 0.0], [x1, y1, 1.0, 1.0]];
                    for (k, corner) in corners.iter().enumerate() {
                        let vertex = &got.args[0].bytes[0x30 * k..0x30 * k + 0x20];
                        let expect: Vec<u8> = corner.iter().chain(colour.iter()).flat_map(|f| f.to_bits().to_le_bytes()).collect();
                        assert_eq!(vertex, expect, "case {} vertex {k}", c.index);
                    }
                    faded += usize::from(colour[3] != 1.0);
                    sprites += 1;
                }
                MarkDraw::Bar { .. } => panic!("case {}: a text mark draws no bar", c.index),
                MarkDraw::Text { position, text: line, colour } => {
                    assert_eq!(got.stub, "text", "case {}", c.index);
                    let cmd = &got.args[1].bytes;
                    assert_eq!([word(cmd, 0x1C), word(cmd, 0x20)], position.map(f32::to_bits), "case {} text at", c.index);
                    for (k, f) in colour.iter().enumerate() {
                        assert_eq!(word(cmd, 0x30 + 4 * k), f.to_bits(), "case {} text colour", c.index);
                    }
                    assert_eq!(&text(&cmd[0x56..]), line, "case {} text", c.index);
                    texts += 1;
                }
            }
        }
        assert_eq!(hashes, sprite_hashes, "case {} textures", c.index);
    }
    assert!(sprites > 10 && texts > 5 && faded > 2, "{sprites}, {texts}, {faded}");
}

/// `0x6106A0` (`view_points`): the twelve bytes of each view from 1 up, and nothing past them.
#[test]
fn fn_006106a0_view_points() {
    let v = support::load(include_str!("fn_vectors/006106a0.vec"), "0x006106a0");
    let mut unrolled = 0;
    for c in &v.cases {
        let count = usize::from(u16::from_le_bytes([c.inputs[0][0], c.inputs[0][1]]));
        assert!(count <= 8, "case {}: the spec bounds the count", c.index);
        let mut views = vec![[0.0f32; 3]];
        views.extend((1..8).map(|i| vec3(inputs(c, i), 0)));
        views.truncate(count);
        let points = view_points(&views);
        let mut want = vec![0u8; 84];
        for (k, p) in points.iter().enumerate() {
            put3(&mut want, 12 * k, *p);
        }
        let floats: Vec<u8> = c.inputs[1..].concat();
        let mut got = c.outputs[0].clone();
        quiet(&floats, &mut got);
        quiet(&floats, &mut want);
        assert_eq!(got, want, "case {}", c.index);
        unrolled += usize::from(count >= 5);
    }
    assert!(unrolled >= 4, "the unrolled loop is reached");
}

/// `0x6107A0` (`any_view_within`): AL over the squared radius, with and without height.
#[test]
fn fn_006107a0_any_view_within() {
    let v = support::load(include_str!("fn_vectors/006107a0.vec"), "0x006107a0");
    let (mut hit, mut miss) = (0, 0);
    for c in &v.cases {
        let count = usize::from(u16::from_le_bytes([c.inputs[3][0], c.inputs[3][1]]));
        assert!(count <= 4, "case {}: the spec bounds the count", c.index);
        let views: Vec<[f32; 3]> = (0..count.saturating_sub(1)).map(|k| vec3(inputs(c, 4), 12 * k)).collect();
        let near = any_view_within(&views, vec3(inputs(c, 1), 0), c.input_f32(0), c.input_u32(2) & 0xFF != 0);
        assert_eq!(c.output_u32(0) & 0xFF, u32::from(near), "case {}", c.index);
        hit += usize::from(near);
        miss += usize::from(!near && count > 1);
    }
    assert!(hit > 0 && miss > 0, "both answers: {hit}, {miss}");
}

/// `0x6115F0` (`clamp_to_screen_edge`): the point and the alpha it leaves.
#[test]
fn fn_006115f0_clamp_to_screen_edge() {
    let v = support::load(include_str!("fn_vectors/006115f0.vec"), "0x006115f0");
    let (mut set, mut kept) = (0, 0);
    for c in &v.cases {
        let mut ndc = vec3(inputs(c, 0), 0);
        let mut alpha = float(inputs(c, 1), 0);
        let before = alpha.to_bits();
        clamp_to_screen_edge(&mut ndc, &mut alpha);
        let mut want = vec![0u8; 12];
        put3(&mut want, 0, ndc);
        assert_eq!(c.outputs[0], want, "case {} point", c.index);
        assert_eq!(c.output_u32(1), alpha.to_bits(), "case {} alpha", c.index);
        set += usize::from(alpha == 1.0);
        kept += usize::from(alpha.to_bits() == before);
    }
    assert!(set > 0 && kept > 0, "both: {set}, {kept}");
}

/// `0x611720` on one vectors file; `owner` turns the state word into what `0x6CDB70` found.
fn check_push(file: &str, owner: impl Fn(u32) -> Option<u32>) -> (usize, usize) {
    let v = support::load(file, "0x00611720");
    let (mut added, mut refused) = (0, 0);
    for c in &v.cases {
        let b = usize::from(c.inputs[6][0]);
        let count = word(inputs(c, 7), 4 * b) as usize;
        assert!(count <= TEXT_MARK_CAP, "case {}: the spec bounds the count", c.index);
        let mut list = TextMarks { marks: vec![TextMark { position: [0.0; 3], guid: 0, texture: 0, clamp_to_edge: 0, text: String::new() }; count] };
        let calls = v.calls(c.index as usize, 2).expect("calls decode");
        let copied = calls.iter().find(|k| k.stub == "strncpy").map(|k| text(&k.args[1].bytes));
        let guid = c.input_u32(2);
        let string = if c.inputs[4].is_empty() { String::new() } else { text(&c.inputs[4]) };
        let mark = TextMark {
            position: vec3(inputs(c, 1), 0),
            guid,
            texture: c.input_u32(3),
            clamp_to_edge: c.input_u32(5) as u8,
            text: string,
        };
        let did = list.push(mark, owner(c.input_u32(8)));
        let mut want = vec![0u8; 576];
        let mut counts = c.inputs[7].clone();
        if did {
            let m = &list.marks[count];
            let at = (b + 2 * count) * 0x24;
            put3(&mut want, at, m.position);
            put(&mut want, at + 0x0C, m.guid);
            put(&mut want, at + 0x10, m.texture);
            want[at + 0x14] = m.clamp_to_edge;
            put(&mut counts, 4 * b, list.marks.len() as u32);
            // The text goes through strncpy, which the stub only records.
            if !c.inputs[4].is_empty() {
                assert_eq!(copied.as_deref(), Some(m.text.as_str()), "case {} text", c.index);
            } else {
                assert_eq!(copied, None, "case {} no copy", c.index);
                assert!(m.text.is_empty());
            }
        } else {
            assert_eq!(copied, None, "case {} refused, nothing copied", c.index);
        }
        let floats = c.inputs[1].clone();
        let mut got = c.outputs[0].clone();
        quiet(&floats, &mut got);
        quiet(&floats, &mut want);
        assert_eq!(got, want, "case {} records", c.index);
        assert_eq!(c.outputs[1], counts, "case {} counts", c.index);
        for k in calls.iter().filter(|k| k.stub == "owner") {
            assert_eq!(k.args[0].word, guid, "case {} owner of", c.index);
        }
        added += usize::from(did);
        refused += usize::from(!did);
    }
    (added, refused)
}

/// `0x611720` (`TextMarks::push`): the record, the count, the text, the full list and the owner's state.
#[test]
fn fn_00611720_text_mark_push() {
    let (added, refused) = check_push(include_str!("fn_vectors/00611720.vec"), Some);
    assert!(added >= 5 && refused >= 3, "{added}, {refused}");
    let (added, refused) = check_push(include_str!("fn_vectors/00611720n.vec"), |_| None);
    assert!(added >= 2 && refused >= 1, "no record: {added}, {refused}");
}

/// `0x6126A0` (`BoxList::push`): the slot's bytes, the count and the overflow byte.
#[test]
fn fn_006126a0_box_push() {
    let v = support::load(include_str!("fn_vectors/006126a0.vec"), "0x006126a0");
    let (mut written, mut full) = (0, 0);
    for c in &v.cases {
        let b = usize::from(c.inputs[13][0]);
        let count = word(inputs(c, 14), 4 * b) as usize;
        assert!(count <= BOX_CAP, "case {}: the spec bounds the count", c.index);
        let old = inputs(c, 15);
        let slot = |j: usize| {
            let at = (2 * j + b) * 0x68;
            if at + 0x68 <= old.len() {
                BoxMark { age: word(old, at + 0x0C), flags: old[at + 0x64], ..BoxMark::default() }
            } else {
                BoxMark::default()
            }
        };
        let mut list = BoxList { slots: (0..count).map(slot).collect(), count, overflowed: c.inputs[16][0] != 0 };
        if count < BOX_CAP {
            list.slots.push(slot(count));
        }
        let source = inputs(c, 3);
        let bounds: [f32; 6] = std::array::from_fn(|k| float(inputs(c, 2), 4 * k));
        let did = list.push(&BoxSource {
            position: vec3(source, 0),
            age: word(source, 12),
            rotation: std::array::from_fn(|k| float(source, 16 + 4 * k)),
            anchor: vec3(inputs(c, 4), 0),
            offset: vec3(inputs(c, 1), 0),
            word_28: c.input_u32(5),
            size: c.input_f32(6),
            from_marker_bit_2: c.input_u32(7) & 1 != 0,
            from_query: c.input_u32(8) & 1 != 0,
            params: [c.input_f32(9), c.input_f32(10), c.input_f32(11)],
            from_marker_bit_6: c.input_u32(12) & 1 != 0,
            bounds,
        });
        let mut want = c.inputs[15].clone();
        let mut counts = c.inputs[14].clone();
        if did {
            let m = &list.slots[count];
            let at = (2 * count + b) * 0x68;
            put3(&mut want, at, m.position);
            put(&mut want, at + 0x0C, m.age);
            for k in 0..4 {
                put(&mut want, at + 0x10 + 4 * k, m.rotation[k].to_bits());
            }
            put3(&mut want, at + 0x20, m.anchor);
            put3(&mut want, at + 0x2C, m.offset);
            put(&mut want, at + 0x38, m.size.to_bits());
            put3(&mut want, at + 0x3C, m.params);
            put(&mut want, at + 0x48, m.word_28);
            for k in 0..6 {
                put(&mut want, at + 0x4C + 4 * k, m.bounds[k].to_bits());
            }
            want[at + 0x64] = m.flags;
            put(&mut counts, 4 * b, list.count as u32);
        }
        assert_eq!(c.outputs[0], want, "case {} slots", c.index);
        assert_eq!(c.outputs[1], counts, "case {} counts", c.index);
        assert_eq!(c.outputs[2][0] != 0, list.overflowed, "case {} overflow", c.index);
        written += usize::from(did);
        full += usize::from(!did);
    }
    assert!(written > 20 && full >= 2, "{written}, {full}");
}

/// `0x610C40` (`mark_source_list`): which getter is called and what is stored.
#[test]
fn fn_00610c40_mark_source_list() {
    let v = support::load(include_str!("fn_vectors/00610c40.vec"), "0x00610c40");
    let mut listed = 0;
    for c in &v.cases {
        let list = mark_source_list(c.input_u32(0) as u8);
        let calls = v.calls(c.index as usize, 1).expect("calls decode");
        let called: Vec<&str> = calls.iter().map(|k| k.stub.as_str()).collect();
        match list {
            Some(n) => {
                assert_eq!(called, vec![format!("g{n}")], "case {}", c.index);
                assert_eq!(c.output_u32(0), 0x100 + n as u32, "case {}", c.index);
                listed += 1;
            }
            None => {
                assert!(called.is_empty(), "case {}", c.index);
                assert_eq!(c.output_u32(0), 0xCDCD_CDCD, "case {}", c.index);
            }
        }
    }
    assert!(listed >= 6, "{listed}");
}
