//! Job r3_inventory: the client's apply of the replicated relation table (`0x006F8AE0`) against the exe's own bytes.

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function`, for the image above, and that every row returned.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        v
    }

    pub fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    /// The signalling-NaN allowance (BRIEF_LANE.md, "Signalling NaNs"): the harness's emulator keeps a signalling NaN's
    /// bits through `fld m32` / `fstp m32` where the processor quiets it (INFERRED from Intel's manual, not run on
    /// hardware), and the port follows the processor. On an input that is a signalling NaN the exe's recorded word gets
    /// its top mantissa bit set.
    pub fn quiet_if_signalling(input: u32, recorded: u32) -> u32 {
        let signalling = input & 0x7F80_0000 == 0x7F80_0000 && input & 0x007F_FFFF != 0 && input & 0x0040_0000 == 0;
        if signalling { recorded | 0x0040_0000 } else { recorded }
    }
}

use mercs2_faction::factions::{apply_cached_relations, RELATION_TABLE_LEN};
use mercs2_formats::hash::pandemic_hash_m2;
use support::{load, quiet_if_signalling, word};

/// The stubs of `tests/fn_vectors/006f8ae0.yaml`, by their position.
const LOOKUP: u32 = 0;
const SET: u32 = 1;
const ROOM: u32 = 2;
const CALL: u32 = 3;

/// `FUN_006F8AE0`, spec `tests/fn_vectors/006f8ae0.yaml`: the port's `set` and `call` against the exe's recorded calls.
/// The name lookup `0x42BF80` answers `4096 + n` for its `n`-th call, so each `set` shows which key went where.
#[test]
fn fn_006f8ae0_apply_cached_relations_sets_each_pair() {
    let v = load(include_str!("fn_vectors/006f8ae0.vec"), "0x006f8ae0");
    let (mut clients, mut others, mut quieted) = (0, 0, 0);
    for c in &v.cases {
        let client = c.inputs[0][0] != 0;
        let raw = &c.inputs[1];
        assert_eq!(raw.len(), 4 * RELATION_TABLE_LEN, "case {}: the table", c.index);
        let mut table = [0.0f32; RELATION_TABLE_LEN];
        for (k, slot) in table.iter_mut().enumerate() {
            *slot = f32::from_bits(word(raw, 4 * k));
        }

        let mut sets = Vec::new();
        let mut called = None;
        // the number of sets the port had made when it asked for the script call: the exe calls after the last one
        let mut sets_before_call = None;
        let made = std::cell::Cell::new(0);
        apply_cached_relations(
            client,
            &table,
            |from, to, value| {
                sets.push((from, to, value));
                made.set(made.get() + 1);
            },
            |module, function| {
                called = Some((module, function));
                sets_before_call = Some(made.get());
            },
        );

        let calls = &c.outputs[0];
        let n = word(calls, 0) as usize;
        let mut at = 4;
        // the next call of the exe: its stub and its argument words
        let mut next = |args: usize| {
            let stub = word(calls, at);
            let words: Vec<u32> = (0..args).map(|i| word(calls, at + 8 + 4 * i)).collect();
            at += 8 + 4 * args;
            (stub, words)
        };
        if !client {
            others += 1;
            assert_eq!((n, sets.len(), called), (0, 0, None), "case {}: off a client nothing is called", c.index);
            continue;
        }
        clients += 1;
        assert_eq!(sets.len(), RELATION_TABLE_LEN, "case {}: one set per pair", c.index);
        assert_eq!(sets_before_call, Some(RELATION_TABLE_LEN), "case {}: the script call comes after the last set", c.index);
        assert_eq!(n, 3 * sets.len() + 2, "case {}: two lookups and a set per pair, then the script call", c.index);
        for (k, &(from, to, value)) in sets.iter().enumerate() {
            let key = 4096 + 2 * k as u32;
            assert_eq!(next(1), (LOOKUP, vec![pandemic_hash_m2(to)]), "case {} pair {k}: the faction set toward", c.index);
            assert_eq!(next(1), (LOOKUP, vec![pandemic_hash_m2(from)]), "case {} pair {k}: the faction that holds it", c.index);
            let (stub, words) = next(3);
            let expected = quiet_if_signalling(word(raw, 4 * k), words[2]);
            quieted += usize::from(expected != words[2]);
            assert_eq!(stub, SET, "case {} pair {k}", c.index);
            assert_eq!([words[0], words[1], expected], [key + 1, key, value.to_bits()], "case {} pair {k}", c.index);
        }
        assert_eq!(next(0).0, ROOM, "case {}: the room check of the script stack", c.index);
        let (stub, words) = next(6);
        let (module, function) = called.expect("the port asked for the script call");
        assert_eq!(stub, CALL, "case {}", c.index);
        // the name is the exe's own string at 0x00BD187C; then the module hash, one argument, no results
        assert_eq!(function, "NetInitializeClientFactionRelations", "case {}", c.index);
        assert_eq!([words[0], words[1]], [0x00BD_187C, pandemic_hash_m2(module)], "case {}", c.index);
        assert_eq!(&words[3..], &[1, 0, 0], "case {}: one argument, no results, no error function", c.index);
    }
    assert!(clients > 0 && others > 0 && quieted > 0, "{clients} {others} {quieted}");
}
