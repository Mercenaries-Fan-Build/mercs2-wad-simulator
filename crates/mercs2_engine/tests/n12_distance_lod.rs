//! Gates of `mercs2_engine::render_state`'s distance LOD and fade (render distance §B) against the five
//! v1.0 captures. Tables in `gate_data/n12_distance/`, written by
//! [`B_tables.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_distance/gate/B_tables.py),
//! which requires the section's Python transcription to reproduce every captured value first:
//!
//! - `B_select.tsv`: every selected (render object, view) of the model class `0xBAB0F0`, at the slot's
//!   k or the water reflection's: the captured metric and model fields, and the per-view block
//!   `0x470740` and the selector wrote.
//! - `B_metric.tsv`: every view-1 selection's metric `B(1)+0x36C` and the world matrix, view, box,
//!   eye and position it came from.
//! - `B_fade.tsv`: every view-1 selection's fade `B(1)+0x364` and the alphas of its three records.
//! - `B_faderange.tsv`: every model-class object's fade range `ro+0x1B0/+0x1B4` with the writer that
//!   explains it.

mod n12_distance;

use mercs2_engine::render_state::{self as rs, ViewLod};
use n12_distance::rows;

/// Gate B stage 1: the per-view block from the captured metric, bit for bit, on all 565 rows.
#[test]
fn the_selector_equals_the_captures() {
    let table = rows("B_select.tsv");
    for r in &table {
        let spread = (r.bits("f12_hex") >> 9) & 1 == 1;
        let got: ViewLod = rs::select(r.f("metric"), r.f("k"), r.i("m7c") as i32, r.i("m80") as i32, r.f("m84"), spread);
        let want = (r.i("w34c"), r.i("w34e"), r.i("w350"), r.i("w352"), r.i("w354"));
        let have = (i64::from(got.this_rung), i64::from(got.finer_rung), i64::from(got.coarser_rung), i64::from(got.view_state), i64::from(got.rung as u16));
        assert_eq!(have, want, "line {} ({} {})", r.line, r.s("cap"), r.s("key"));
        assert_eq!(got.frac.to_bits(), r.bits("f358"), "line {} ({} {}): +0x358", r.line, r.s("cap"), r.s("key"));
    }
    assert_eq!(table.len(), 565, "rows of B_select.tsv");
}

/// Control for stage 1: twice the model's LOD unit misses rows.
#[test]
fn a_doubled_lod_unit_misses_selector_rows() {
    let missed = rows("B_select.tsv")
        .iter()
        .filter(|r| {
            let got = rs::select(r.f("metric"), r.f("k"), r.i("m7c") as i32, r.i("m80") as i32, r.f("m84") * 2.0, (r.bits("f12_hex") >> 9) & 1 == 1);
            i64::from(got.rung as u16) != r.i("w354")
        })
        .count();
    assert!(missed > 0, "the doubled unit reproduced every rung");
}

fn array<const N: usize>(r: &n12_distance::Row, prefix: &str) -> [f32; N] {
    std::array::from_fn(|i| r.f(&format!("{prefix}{i}")))
}

/// Gate B stage 2: the metric from the geometry, bit for bit, on all 512 rows: the box path's
/// pairwise D3DX sums and the sphere path's distance.
#[test]
fn the_metric_equals_the_captures() {
    let table = rows("B_metric.tsv");
    let (mut boxes, mut spheres) = (0, 0);
    for r in &table {
        let got = match r.s("path") {
            "box" => {
                boxes += 1;
                rs::metric_box(&array::<16>(r, "world"), &array::<16>(r, "view"), array(r, "bmin"), array(r, "bmax"))
            }
            "sphere" => {
                spheres += 1;
                rs::metric_sphere(array(r, "eye"), array(r, "pos"))
            }
            p => panic!("line {}: path {p}", r.line),
        };
        assert_eq!(got.to_bits(), r.bits("metric"), "line {} ({} {} {})", r.line, r.s("cap"), r.s("key"), r.s("path"));
    }
    assert_eq!((boxes, spheres), (464, 48), "rows of B_metric.tsv");
}

/// Control for stage 2: the view moved 1 m in depth gives none of the box metrics.
#[test]
fn a_moved_view_misses_every_box_metric() {
    let table = rows("B_metric.tsv");
    let hits = table
        .iter()
        .filter(|r| r.s("path") == "box")
        .filter(|r| {
            let mut view = array::<16>(r, "view");
            view[14] -= 1.0;
            rs::metric_box(&array::<16>(r, "world"), &view, array(r, "bmin"), array(r, "bmax")).to_bits() == r.bits("metric")
        })
        .count();
    assert_eq!(hits, 0, "box metrics survived a 1 m view move");
}

/// Gate B fade: the fade and the three record alphas on all 512 rows. The one `tree_grown` row (MM, a
/// tree entity whose tracker grew R by 1.01 after the fade was taken, section D) is checked by that
/// explanation: the R its captured fade implies is R/1.01 to 1e-6.
#[test]
fn the_fade_and_record_alphas_equal_the_captures() {
    let table = rows("B_fade.tsv");
    let (mut exact, mut grown) = (0, 0);
    for r in &table {
        let at = format!("line {} ({} {})", r.line, r.s("cap"), r.s("key"));
        let fade = rs::fade(r.f("metric"), r.f("start"), r.f("rng"), r.i("smooth") == 1);
        let captured = r.f("fade");
        match r.s("class") {
            "exact" => {
                exact += 1;
                assert_eq!(fade.to_bits(), captured.to_bits(), "{at}: fade");
            }
            "tree_grown" => {
                grown += 1;
                let (metric, start) = (f64::from(r.f("metric")), f64::from(r.f("start")));
                assert!((f64::from(r.f("rng")) * 3.0 - start).abs() <= 1e-4 * start, "{at}: not the tree form R, R/3");
                let implied = (3.0 * metric / (4.0 - f64::from(captured))) / start;
                assert!((implied - 1.0 / 1.01).abs() <= 1e-6, "{at}: implied R ratio {implied}");
            }
            c => panic!("{at}: class {c}"),
        }
        let a = rs::record_alphas(r.f("frac"), r.f("m88"), r.f("a19c"), captured);
        assert_eq!(a.coarser.to_bits(), r.bits("r35e"), "{at}: +0x35E");
        assert_eq!(a.finer.to_bits(), r.bits("r35c"), "{at}: +0x35C");
        assert_eq!(a.shared.to_bits(), r.bits("r360"), "{at}: +0x360");
    }
    assert_eq!((exact, grown), (511, 1), "rows of B_fade.tsv");
}

/// Gate B fade range: every row the steady-state writer explains is reproduced bit for bit from its
/// wake radius, grid scale and radius (`0x466AC7`–`0x466B03`).
#[test]
fn the_steady_fade_range_equals_the_captures() {
    let mut n = 0;
    for r in rows("B_faderange.tsv").iter().filter(|r| r.s("writer") == "steady") {
        let wake = rs::wake_radius(r.i("wake_u16") as u16, r.f("gridk"));
        let (start, range) = rs::fade_range(wake, r.f("radius"));
        assert_eq!((start.to_bits(), range.to_bits()), (r.bits("b1b0"), r.bits("b1b4")), "line {} ({} {})", r.line, r.s("cap"), r.s("key"));
        n += 1;
    }
    assert_eq!(n, 1079, "steady rows of B_faderange.tsv");
}

// ── §C: the TINY stand-ins' slot states, from `C_tables.py` ─────────────────────────────────────

/// A `C_slot.tsv` row's object as the slot rule reads it; `-` is an absent component.
fn tiny_object(r: &n12_distance::Row) -> rs::TinySlotObject {
    let present = |c: &str| r.s(c) != "0";
    rs::TinySlotObject {
        scene_object: present("so").then(|| (r.bits("so_flags18_hex") as u16, r.bits("so_b1a_hex") as u8)),
        fade_copy: present("p").then(|| r.f("p28")),
        runtime_health: present("rh").then(|| r.f("rh4")),
        health: present("h").then(|| r.f("h0")),
    }
}

/// Every record of `C_records.tsv` registered (`0x50F260`: N slots at 2.0, none drawn) and its slots
/// evaluated in order with `rule`, from the objects of `C_slot.tsv`: `(cap, key) → (record, the
/// stand-in's visibility changes)`.
fn tiny_registered(rule: impl Fn(&mut rs::TinyRecord, usize, &rs::TinySlotObject) -> Option<bool>) -> std::collections::BTreeMap<(String, String), (rs::TinyRecord, Vec<bool>)> {
    let mut out = std::collections::BTreeMap::new();
    let slots = rows("C_slot.tsv");
    for rec in rows("C_records.tsv") {
        let key = (rec.s("cap").to_string(), rec.s("key_hex").to_string());
        let mut objects: Vec<&n12_distance::Row> = slots.iter().filter(|s| s.s("cap") == key.0 && s.s("key_hex") == key.1).collect();
        objects.sort_by_key(|s| s.i("slot"));
        let n = rec.i("n") as usize;
        assert_eq!(objects.len(), n, "line {}: {} slot rows for N = {n}", rec.line, objects.len());
        let mut record = rs::TinyRecord::new(n);
        let mut notes = Vec::new();
        for (s, o) in objects.iter().enumerate() {
            assert_eq!(o.i("slot") as usize, s, "line {}", o.line);
            notes.extend(rule(&mut record, s, &tiny_object(o)));
        }
        assert!(out.insert(key, (record, notes)).is_none(), "line {}: a second record of the key", rec.line);
    }
    out
}

/// Gate C, the slot rule `FUN_0050FBA0` and its two transitions `0x50F5E0` / `0x50F6B0`: from
/// registration, every one of the 10,582 slots of the five captures takes its captured state, and
/// every record its captured drawn count, floats and stand-in flag (`+0x10` bit 0 set exactly when
/// the count is 0, `0x004E8E20`).
#[test]
fn the_tiny_slot_rule_equals_the_captures() {
    let records = tiny_registered(|rec, s, o| rec.eval(s, o));
    let mut slots = 0;
    for r in rows("C_slot.tsv") {
        let (rec, _) = &records[&(r.s("cap").to_string(), r.s("key_hex").to_string())];
        assert_eq!(rec.floats[r.i("slot") as usize].to_bits(), r.bits("state"), "line {} ({} {} slot {})", r.line, r.s("cap"), r.s("key_hex"), r.s("slot"));
        slots += 1;
    }
    assert_eq!(slots, 10582, "rows of C_slot.tsv");
    let mut flagged = 0;
    for r in rows("C_records.tsv") {
        let (rec, notes) = &records[&(r.s("cap").to_string(), r.s("key_hex").to_string())];
        let n = rec.len();
        assert_eq!(i64::from(rec.drawn), r.i("drawn_count"), "line {}: drawn count", r.line);
        let want: Vec<u32> = r.s("floats").split(',').take(n).map(|h| u32::from_str_radix(h, 16).expect("float bits")).collect();
        let have: Vec<u32> = rec.floats[..n].iter().map(|f| f.to_bits()).collect();
        assert_eq!(have, want, "line {}: the first N floats", r.line);
        // The last visibility change agrees with the count it left.
        if let Some(&on) = notes.last() {
            assert_eq!(on, rec.drawn != 0, "line {}: last 0x50F9E0 call", r.line);
        }
        if r.s("ro") == "1" {
            assert_eq!(r.i("ro_bit0") == 1, rec.drawn == 0, "line {}: renderable +0x10 bit 0", r.line);
            assert_eq!(r.i("ro_n") as usize, n, "line {}: renderable +0x1E4", r.line);
            flagged += usize::from(rec.drawn == 0);
        }
    }
    assert!(flagged > 0, "no captured stand-in has every slot hidden");
    // The registry the game keeps registers each record the same way.
    let slots = rows("C_slot.tsv");
    let mut registries: std::collections::BTreeMap<String, rs::TinyRegistry> = Default::default();
    for r in rows("C_records.tsv") {
        let cap = r.s("cap").to_string();
        let mine: Vec<&n12_distance::Row> = slots.iter().filter(|s| s.s("cap") == cap && s.s("key_hex") == r.s("key_hex")).collect();
        let mut ordered = mine.clone();
        ordered.sort_by_key(|s| s.i("slot"));
        let guids: Vec<u32> = ordered.iter().map(|s| s.bits("guid_hex")).collect();
        let key = r.bits("key_hex");
        registries
            .entry(cap.clone())
            .or_default()
            .register(key, guids, |g| tiny_object(mine.iter().find(|s| s.bits("guid_hex") == g).expect("a slot row of the GUID")))
            .unwrap_or_else(|e| panic!("line {}: {e}", r.line));
        let (direct, _) = &records[&(cap.clone(), r.s("key_hex").to_string())];
        assert_eq!(registries[&cap].record(key), Some(direct), "line {}: the registry's record", r.line);
    }
}

/// Control for gate C: without the fade clause (`0x50FC22`) the rule misses captured slots.
#[test]
fn the_tiny_slot_rule_without_the_fade_misses_slots() {
    let records = tiny_registered(|rec, s, o| rec.eval(s, &rs::TinySlotObject { fade_copy: None, ..*o }));
    let missed = rows("C_slot.tsv")
        .iter()
        .filter(|r| records[&(r.s("cap").to_string(), r.s("key_hex").to_string())].0.floats[r.i("slot") as usize].to_bits() != r.bits("state"))
        .count();
    assert!(missed > 0, "dropping the fade clause reproduced every slot");
}

/// Gate C, the vertex shaders' view of the records (census row d): for slots `s ≡ 3 (mod 4)` the
/// shader reads `2·f[s] − f[s−2]`, not `f[s]`. Per capture, the slots where that differs from the
/// registry, by (state, shader value, `f[s−2]`), are what `C_records.tsv`'s header states.
#[test]
fn the_tiny_vertex_shader_reads_component_3_as_retail_does() {
    use std::collections::BTreeMap;
    let mut got: BTreeMap<&str, (usize, BTreeMap<(i32, i32, i32), usize>)> = BTreeMap::new();
    let table = rows("C_records.tsv");
    for r in &table {
        let floats: Vec<f32> = r.s("floats").split(',').map(|h| f32::from_bits(u32::from_str_radix(h, 16).expect("float bits"))).collect();
        let n = r.i("n") as usize;
        let entry = got.entry(r.s("cap")).or_default();
        for s in (3..n).step_by(4) {
            entry.0 += 1;
            let v = rs::tiny_vertex_value(&floats, s as f32);
            if v != floats[s] {
                *entry.1.entry((floats[s] as i32, v as i32, floats[s - 2] as i32)).or_default() += 1;
            }
            // Every other component reads its own float.
            for c in [s - 3, s - 2, s - 1] {
                assert_eq!(rs::tiny_vertex_value(&floats, c as f32).to_bits(), floats[c].to_bits(), "line {} slot {c}", r.line);
            }
        }
    }
    let want: BTreeMap<&str, (usize, BTreeMap<(i32, i32, i32), usize>)> = [
        ("NG", 423, vec![((1, -1, 3), 8), ((3, 5, 1), 10)]),
        ("WI", 681, vec![((1, -1, 3), 10), ((3, 5, 1), 12)]),
        ("MM", 680, vec![((1, -1, 3), 10), ((1, 0, 2), 4), ((2, 3, 1), 2), ((3, 5, 1), 12)]),
        ("CL", 79, vec![((1, -1, 3), 3), ((3, 5, 1), 3)]),
        ("MN", 79, vec![((1, -1, 3), 3), ((3, 5, 1), 3)]),
    ]
    .into_iter()
    .map(|(cap, slots, kinds)| (cap, (slots, kinds.into_iter().collect())))
    .collect();
    assert_eq!(got, want);
    // What each role keeps: intact shown (1) by PgMeshTinyVP only, ruin shown (3) by _Ruin only.
    for (value, intact, ruin) in [(1.0, true, false), (2.0, false, false), (3.0, false, true), (4.0, false, false), (-1.0, false, false), (5.0, false, false)] {
        assert_eq!((rs::tiny_vertex_kept(value, false), rs::tiny_vertex_kept(value, true)), (intact, ruin), "value {value}");
    }
}
