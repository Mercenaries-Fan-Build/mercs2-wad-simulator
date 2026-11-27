//! Gates of `mercs2_water::waterline` against the executable's bytes (pc-v10) and the two captures
//! `20261021_chris-jacobs-flying-winch` (WI) and `20261103_new-game-first-mission-start` (NG).
//!
//! Tables in `gate_data/n10_water/`, each written by a generator that executes or reads the executable:
//!
//! - `wave_table.txt`: [`water_wave_table.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/gate/water_wave_table.py).
//!   The 20 records at `0xD6AD80` and the float at `0xD6AF10` as both captures hold them (the generator
//!   requires them to equal what `FUN_00480AF0` writes when executed from the image), and the operands of
//!   the 20 calls of `FUN_004800A0`.
//! - `sine_table.txt`: [`water_sine_table.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/gate/water_sine_table.py).
//!   The SHA-256 of the 8192 floats at `0xCF2900` in both captures.
//! - `query_WI.txt`, `query_NG.txt`: [`water_query.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/gate/water_query.py).
//!   `FUN_004803A0` and `FUN_00480440` (flag 1) executed from the image on 1,500 points per capture,
//!   with the capture's watermap, wave records and time; the returned byte and `*out` of each.
//!
//! The watermap of the query gate is rebuilt here from the cells the table lists (every cell a point
//! addresses); every other cell is dry with a NaN height, so a read of a cell the executable did not
//! address shows in the answer. `waterline_n10_retail.rs` runs the same rows on the `vz.wad` watermap.

mod n10_water;

use mercs2_water::waterline::{sine, SINE_TABLE_LEN, WAVE_RECORDS};
use mercs2_water::{WaterWorld, WaveRecord, WaveTable, Waterline, Watermap};
use n10_water::{check_queries, dec, hex, query_table, rows, sha256_hex, QueryTable};

/// Gate 1: the records `FUN_00480AF0` builds and the amplitude sum, byte for byte as both captures hold
/// them; and `FUN_004800A0` on each call's operands as the table reads them from the image.
#[test]
fn wave_table_equals_the_captures() {
    let built = WaveTable::build();
    let mut records = 0;
    let mut calls = 0;
    let mut offset = None;
    for (key, f) in rows("wave_table.txt") {
        match key.as_str() {
            "call" => {
                let k = dec(&f[0]);
                let r = WaveRecord::new(f32::from_bits(hex(&f[1])), f32::from_bits(hex(&f[2])), f32::from_bits(hex(&f[3])));
                assert_eq!(r, built.records[k], "call {k}: the port's operands differ from the image's");
                calls += 1;
            }
            "rec" => {
                let k = dec(&f[0]);
                let want: Vec<u8> = f[1..6].iter().flat_map(|w| hex(w).to_le_bytes()).collect();
                assert_eq!(built.records[k].to_bytes().as_slice(), want.as_slice(), "record {k} (0xD6AD80 + 0x14*{k})");
                records += 1;
            }
            "offset" => offset = Some(hex(&f[0])),
            other => panic!("wave_table.txt: unknown keyword {other:?}"),
        }
    }
    assert_eq!((calls, records), (WAVE_RECORDS, WAVE_RECORDS));
    assert_eq!(Some(built.offset.to_bits()), offset, "[0xD6AF10]");
    assert_eq!(WaveTable::shared(), &built);
}

/// Gate 2: all 8192 entries of the sine table, by the SHA-256 of their bytes in both captures.
#[test]
fn sine_table_equals_the_captures() {
    let bytes: Vec<u8> = (0..SINE_TABLE_LEN as u32).flat_map(|i| sine(i).to_le_bytes()).collect();
    assert_eq!(bytes.len(), 0x8000);
    let mut entries = 0;
    let mut hashed = false;
    for (key, f) in rows("sine_table.txt") {
        match key.as_str() {
            "sha256" => {
                assert_eq!(sha256_hex(&bytes), f[0], "the table at 0xCF2900");
                hashed = true;
            }
            "entry" => {
                assert_eq!(sine(dec(&f[0]) as u32).to_bits(), hex(&f[1]), "entry {}", f[0]);
                entries += 1;
            }
            other => panic!("sine_table.txt: unknown keyword {other:?}"),
        }
    }
    assert!(hashed && entries == 3);
    // The index is taken modulo the table length, as the listing's `and ecx, 0x1FFF`.
    assert_eq!(sine(SINE_TABLE_LEN as u32 + 5).to_bits(), sine(5).to_bits());
    assert_eq!(sine(0u32.wrapping_sub(0x800)).to_bits(), sine(0x1800).to_bits());
}

/// The capture's watermap with only the cells the table lists: the rest dry, with a NaN height.
fn listed_cells(t: &QueryTable) -> Watermap {
    let n = t.w * t.h;
    let mut heights = vec![f32::NAN; n];
    let mut wet = vec![0u8; n];
    for &(index, height, w) in &t.cells {
        heights[index] = f32::from_bits(height);
        wet[index] = w;
    }
    Watermap::from_parts(t.w, t.h, f32::from_bits(t.cell), f32::from_bits(t.origin_x), f32::from_bits(t.origin_z), heights, wet)
}

/// Gate 3, capture WI: both queries on the generator's 1,500 points.
#[test]
fn queries_equal_the_executable_on_capture_wi() {
    let t = query_table("query_WI.txt");
    check_queries(&t, &listed_cells(&t), "WI");
}

/// Gate 3, capture NG.
#[test]
fn queries_equal_the_executable_on_capture_ng() {
    let t = query_table("query_NG.txt");
    check_queries(&t, &listed_cells(&t), "NG");
}

/// `[0xD6AF80] == 0`: no wave term, so both queries give the static height; `[0xD6AF84] == 0`: false
/// with `*out` not written.
#[test]
fn no_water_object_and_no_watermap() {
    let t = query_table("query_NG.txt");
    let map = listed_cells(&t);
    let waves = WaveTable::build();
    let mut line = Waterline { watermap: Some(&map), waves: &waves, waves_on: false, time: f32::from_bits(t.time) };
    let mut compared = 0;
    for pt in t.points.iter().filter(|pt| pt.full.0) {
        let p = pt.p.map(f32::from_bits);
        // A point under the surface by more than the amplitude sum is under the static height too.
        let deep = [p[0], p[1] - 2.0 * waves.offset, p[2]];
        let hs = line.static_height(p[0], p[2]).expect("a wet point");
        assert_eq!(line.query_first(deep), (true, Some(hs)));
        assert_eq!(line.query_full(deep), (true, Some(hs)));
        compared += 1;
    }
    assert!(compared > 100);
    line.watermap = None;
    let p = t.points[0].p.map(f32::from_bits);
    assert_eq!(line.query_first(p), (false, None));
    assert_eq!(line.query_full(p), (false, None));
    assert_eq!(line.static_height(p[0], p[2]), None);
}

/// Flag 0 of `FUN_00480440` adds `FUN_00481CA0`; the query refuses it.
#[test]
#[should_panic(expected = "0x481CA0")]
fn flag_zero_is_refused() {
    let waves = WaveTable::build();
    let line = Waterline { watermap: None, waves: &waves, waves_on: true, time: 0.0 };
    line.query_480440([0.0, 0.0, 0.0], 0);
}

/// A grid that is not square is refused: the executable and `Watermap` take the row stride from
/// different header words.
#[test]
#[should_panic(expected = "0x48125B")]
fn a_grid_that_is_not_square_is_refused() {
    let map = Watermap::from_parts(3, 2, 32.0, 0.0, 0.0, vec![0.0; 6], vec![255; 6]);
    mercs2_water::waterline::static_height(&map, 1.0, 1.0);
}

/// `WaterWorld`'s clock as `FUN_00466B80` steps it: a float sum from zero, stored as the query's time
/// only with a watermap loaded.
#[test]
fn water_world_clock() {
    let mut world = WaterWorld::new();
    let dt = f32::from_bits(0x3C88_164F);
    world.advance_waterline_clock(dt);
    world.advance_waterline_clock(dt);
    assert_eq!(world.waterline().time, 0.0);
    assert!(world.waterline().watermap.is_none());
    let t = query_table("query_NG.txt");
    world.set_watermap(listed_cells(&t));
    assert_eq!(world.waterline().time, 0.0);
    world.advance_waterline_clock(dt);
    assert_eq!(world.waterline().time.to_bits(), ((dt + dt) + dt).to_bits());
    let line = world.waterline();
    assert!(line.waves_on && line.watermap.is_some());
    assert_eq!(line.waves, WaveTable::shared());
}
