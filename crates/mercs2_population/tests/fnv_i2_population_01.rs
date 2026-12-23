//! The exe's own bytes against the port's public items of `mercs2_population`, for the functions of infill lane
//! `i2_population_01`. Each test reads the vectors file `mercs2_probe fn-vectors` wrote for one exe function
//! (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds every row's inputs to the port's item and compares every
//! captured output bit for bit.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned, and how many did not: the exe's `fault`, `limit`, `left` and `badstack` rows.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
}

use mercs2_population::lists::KeySet;
use mercs2_population::runtime_spawner::RuntimeSpawner;
use mercs2_population::spawner::spawner_is_unique;
use support::{load, returned, word};

/// A runtime spawner holding only the two words `0x4E4AF0` reads, the owner (`+0x24`) and the name (`+0x20`).
fn spawner(owner: u32, name: u32) -> RuntimeSpawner {
    RuntimeSpawner {
        position: [0.0; 3],
        rotation: [0.0; 4],
        spawner_name: name,
        owner,
        hard_point: 0,
        unit_list: 0,
        door: 0,
        squad_name: 0,
        path: 0,
        wakeup_effect: 0,
        unit_array: None,
        window_prop: 0,
        unit: 0,
        released_unit: 0,
        unit_timer: 0.0,
        node_key: 0,
        seat: 0,
        cycle: 0.0,
        wakeup: 0.0,
        throttle: 0.0,
        throttle_acc: 0.0,
        seconds_per_cycle: 0.0,
        escape_radius: 0.0,
        active_radius: 0.0,
        skip_chance: 0.0,
        not_active_chance: 0.0,
        deactivate_chance: 0.0,
        ramp: 0.0,
        radius_type: 0,
        state: 0,
        spawner_type: 0,
        group: 0,
        path_count: 0,
        weighting: 0,
        max_skips: 0,
        max_no_skips: 0,
        skip_run: 0,
        no_skip_run: 0,
        flags: 0,
    }
}

/// A family's key table: `slots` words, the first eight from the row's global, the rest 0 as the image has them
/// (the spec's comment cites the bytes read).
fn key_table(given: &[u8], slots: usize) -> KeySet {
    let mut keys = vec![0u32; slots];
    for (i, k) in keys.iter_mut().take(given.len() / 4).enumerate() {
        *k = word(given, 4 * i);
    }
    KeySet { keys, values: vec![0; slots], count: 0 }
}

/// `FUN_004E4AF0`: `spawner::spawner_is_unique` on every row of `004e4af0.vec`. Arguments in the spec's order: ecx, the
/// candidate pointer, its block, then per family (Window, Path, Hardpoint, NoModel) the key table, the list's pointer array,
/// the count and three spawner blocks.
#[test]
fn fn_004e4af0_spawner_is_unique() {
    let v = load(include_str!("fn_vectors/004e4af0.vec"), "0x004e4af0");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    let (mut unique, mut duplicate, mut walked_unique) = (0, 0, 0);
    let mut by_family = [0usize; 4];
    for c in rows {
        let owner = c.input_u32(0);
        let candidate = spawner(0, word(&c.inputs[2], 0x20));
        let sizes = [0x100usize, 0x80, 0x100, 0x80];
        let tables: Vec<KeySet> = (0..4).map(|f| key_table(&c.inputs[3 + 6 * f], sizes[f])).collect();
        let blocks: Vec<Vec<RuntimeSpawner>> = (0..4)
            .map(|f| {
                let count = word(&c.inputs[5 + 6 * f], 0) as usize;
                (0..count).map(|i| spawner(word(&c.inputs[6 + 6 * f + i], 0x24), word(&c.inputs[6 + 6 * f + i], 0x20))).collect()
            })
            .collect();
        let lists: Vec<Vec<&RuntimeSpawner>> = blocks.iter().map(|b| b.iter().collect()).collect();
        let got = spawner_is_unique(owner, &candidate, [(&tables[0], &lists[0]), (&tables[1], &lists[1]), (&tables[2], &lists[2]), (&tables[3], &lists[3])]);
        assert_eq!(got, (c.output_u32(0) & 0xFF) != 0, "case {}: AL", c.index);
        if got {
            unique += 1;
            // A unique answer with some family's key table holding the owner: that family's list was walked in full.
            if (0..4).any(|f| tables[f].find(owner).is_some()) {
                walked_unique += 1;
            }
        } else {
            duplicate += 1;
            // The first family whose table holds the owner and whose list holds the name decides: the exe's order.
            let f = (0..4).find(|&f| tables[f].find(owner).is_some() && lists[f].iter().any(|s| s.owner == owner && s.spawner_name == candidate.spawner_name));
            by_family[f.expect("a duplicate answer has a deciding family")] += 1;
        }
    }
    assert!(unique > 20 && duplicate > 20, "the rows reach both answers: {unique} unique, {duplicate} duplicate");
    assert!(by_family.iter().all(|&n| n > 5), "every family decides some duplicate row: {by_family:?}");
    assert!(walked_unique > 20, "unique answers include rows that walked a list: {walked_unique}");
}
