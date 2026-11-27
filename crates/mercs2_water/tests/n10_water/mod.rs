//! Readers of the waterline gate tables in `gate_data/n10_water/`, and the comparison the plain and
//! the game-gated test share.
//!
//! The tables are written from the executable's bytes and the two captures by
//! [`water_wave_table.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/gate/water_wave_table.py),
//! [`water_sine_table.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/gate/water_sine_table.py) and
//! [`water_query.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/gate/water_query.py).
//! A line starts with a keyword; `#` starts a comment. An unknown keyword is an error.

use std::path::{Path, PathBuf};

use mercs2_water::{WaveTable, Waterline, Watermap};
use sha2::{Digest, Sha256};

pub fn gate_file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data").join("n10_water").join(name)
}

/// The table's lines as keyword and fields, comments dropped.
pub fn rows(name: &str) -> Vec<(String, Vec<String>)> {
    let path = gate_file(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let mut it = l.split_whitespace().map(str::to_string);
            let key = it.next().expect("a keyword");
            (key, it.collect())
        })
        .collect()
}

pub fn hex(s: &str) -> u32 {
    u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("hex field {s:?}: {e}"))
}

pub fn dec(s: &str) -> usize {
    s.parse().unwrap_or_else(|e| panic!("decimal field {s:?}: {e}"))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// What one query left behind: the returned byte, and `*out` as float bits (`None`: not written).
pub type Answer = (bool, Option<u32>);

pub struct Point {
    pub p: [u32; 3],
    pub first: Answer,
    pub full: Answer,
}

/// One `query_<capture>.txt`.
pub struct QueryTable {
    /// The captured watermap object's `+0x18` and `+0x1C`.
    pub h: usize,
    pub w: usize,
    /// `+0x28`, `+0x30`, `+0x38` as float bits.
    pub cell: u32,
    pub origin_x: u32,
    pub origin_z: u32,
    pub heights_sha256: String,
    pub wet_sha256: String,
    /// `[[0xD6AF80] + 0xCA0]` and `[0xD6AF10]` as float bits.
    pub time: u32,
    pub offset: u32,
    /// The cells the points address: index, height bits, wet byte.
    pub cells: Vec<(usize, u32, u8)>,
    pub points: Vec<Point>,
}

fn answer(ret: &str, out: &str) -> Answer {
    let ret = match ret {
        "0" => false,
        "1" => true,
        other => panic!("returned byte {other:?}"),
    };
    (ret, if out == "--------" { None } else { Some(hex(out)) })
}

pub fn query_table(name: &str) -> QueryTable {
    let mut t = QueryTable {
        h: 0,
        w: 0,
        cell: 0,
        origin_x: 0,
        origin_z: 0,
        heights_sha256: String::new(),
        wet_sha256: String::new(),
        time: 0,
        offset: 0,
        cells: Vec::new(),
        points: Vec::new(),
    };
    let mut seen = std::collections::BTreeSet::new();
    for (key, f) in rows(name) {
        seen.insert(key.clone());
        match key.as_str() {
            "map" => {
                t.h = dec(&f[0]);
                t.w = dec(&f[1]);
                t.cell = hex(&f[2]);
                t.origin_x = hex(&f[3]);
                t.origin_z = hex(&f[4]);
            }
            "heights_sha256" => t.heights_sha256 = f[0].clone(),
            "wet_sha256" => t.wet_sha256 = f[0].clone(),
            "time" => t.time = hex(&f[0]),
            "offset" => t.offset = hex(&f[0]),
            "c" => t.cells.push((dec(&f[0]), hex(&f[1]), dec(&f[2]) as u8)),
            "p" => t.points.push(Point {
                p: [hex(&f[0]), hex(&f[1]), hex(&f[2])],
                first: answer(&f[3], &f[4]),
                full: answer(&f[5], &f[6]),
            }),
            other => panic!("{name}: unknown keyword {other:?}"),
        }
    }
    for key in ["map", "heights_sha256", "wet_sha256", "time", "offset", "c", "p"] {
        assert!(seen.contains(key), "{name}: no {key:?} line");
    }
    t
}

/// Runs both queries of every point of the table on `map` with the table's time, and requires the
/// returned byte and `*out` to equal the executable's, bit for bit. Also requires the sample to hold
/// what the generator's mix promises: answers of all three kinds, in both queries.
pub fn check_queries(table: &QueryTable, map: &Watermap, label: &str) {
    let waves = WaveTable::build();
    assert_eq!(waves.offset.to_bits(), table.offset, "{label}: [0xD6AF10]");
    let line = Waterline { watermap: Some(map), waves: &waves, waves_on: true, time: f32::from_bits(table.time) };

    assert!(table.points.len() >= 1500, "{label}: {} points", table.points.len());
    let mut bad = Vec::new();
    let mut kinds = [[0usize; 3]; 2];
    for (n, pt) in table.points.iter().enumerate() {
        let p = pt.p.map(f32::from_bits);
        let got = [line.query_first(p), line.query_full(p)].map(|(ret, out)| (ret, out.map(f32::to_bits)));
        for (q, (got, want)) in got.iter().zip([pt.first, pt.full]).enumerate() {
            kinds[q][match want {
                (true, _) => 0,
                (false, Some(_)) => 1,
                (false, None) => 2,
            }] += 1;
            if *got != want {
                bad.push(format!(
                    "point {n} {p:?} {}: got {got:08x?}, the executable {want:08x?}",
                    ["FUN_004803A0", "FUN_00480440(1)"][q]
                ));
            }
        }
    }
    println!("{label}: {} points; [true, false with a height, false untouched] = {kinds:?}", table.points.len());
    for k in kinds {
        assert!(k.iter().all(|c| *c > 0), "{label}: the sample misses a kind of answer: {kinds:?}");
    }
    assert!(bad.is_empty(), "{label}: {} of {} answers differ:\n{}", bad.len(), 2 * table.points.len(), bad[..bad.len().min(12)].join("\n"));
}
