//! Infill job r2_combat_b: exe functions of `projectile.rs`, `inventory.rs` and `stats.rs` against the exe's own bytes.
//! Each test reads the vectors file `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` ->
//! `<va>.vec`), feeds the same inputs to the port's own item, and compares every captured output bit for bit.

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

    /// The float fields of the 0x30-byte ray record that `0x00409510` loads with x87 `fld m32`.
    const RECORD_FLOATS: [usize; 8] = [0x00, 0x04, 0x08, 0x0C, 0x10, 0x14, 0x18, 0x2C];

    fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    /// A float whose exponent is all ones, mantissa not zero, top mantissa bit clear.
    fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// Whether a float input of the record is a signalling NaN.
    pub fn row_has_snan(record: &[u8]) -> bool {
        RECORD_FLOATS.iter().any(|&at| is_snan(word(record, at)))
    }

    /// The signalling-NaN allowance (BRIEF_LANE.md, "Signalling NaNs"): the harness's emulator keeps a signalling NaN's bits
    /// through `fld m32` where the processor quiets it (INFERRED from Intel's manual, not run on hardware), and the port
    /// follows the processor. On a row with such an input only, the top mantissa bit of every NaN float output is set on both
    /// sides before they are compared.
    pub fn quiet_nans(record: &mut [u8]) {
        for at in RECORD_FLOATS {
            let bits = word(record, at);
            if bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 {
                record[at..at + 4].copy_from_slice(&(bits | 0x0040_0000).to_le_bytes());
            }
        }
    }
}

use support::{load, returned};

/// `FUN_00527C30` (`esi` = the character's key; the answer is `eax`; the stub `0x00526F30` records its calls). The spec is
/// `tests/fn_vectors/00527c30.yaml`; the port's item is `inventory::held_secondary`. The exe's own `0x5857E0` runs on a synthetic
/// keyed container; `0x526F30` (a SecuROM slot to the carry-edge walk `0x024693E0`) is a recording stub answering `0x2A2A2A2A`.
/// The test builds, per row, the world the container describes (a `RuntimeInventory` with its `+4` and `+0x10` weapons, or none
/// when the exe found no row) with carried decoys (a primary, an unequipped secondary, the `+0x10` weapon as an equipped secondary
/// ahead of the weapon the stub answers). It compares the exe's `eax` and the stub's recorded arguments (the character's key,
/// class 1, equipped 1, the excluded weapon) with the port's answer: the `+4` weapon when the exe returns it with no call to the
/// stub; else the first carried equipped secondary that is not the excluded key the exe passed. What is NOT compared with the
/// exe is that walk itself (`switch::pick` against `0x024693E0`).
#[test]
fn fn_00527c30_held_secondary_matches_the_exe_with_the_carry_walk_stubbed() {
    use hecs::Entity;
    use mercs2_combat::components::{CarriedBy, Equipment, EquipmentType, RuntimeInventory};
    use std::collections::HashMap;

    const STUB_ANSWER: u32 = 0x2A2A_2A2A;
    let v = load(include_str!("fn_vectors/00527c30.vec"), "0x00527c30");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (11, 0));
    let word = |b: &[u8], at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    let (mut via_row, mut via_pick, mut no_row) = (0, 0, 0);
    for c in ok {
        let key = c.input_u32(0);
        let (keys, rows) = (&c.inputs[1], &c.inputs[2]);
        // the exe's table: key 0x20000001's slot is 1 (`(0x9E3779B9 * key) mod 8`); the row is found when the slot holds the key
        let row_found = key == 0x2000_0001 && word(keys, 4) == key;
        let (plus4, plus10) = (word(rows, 0x24), word(rows, 0x30));
        let exe_eax = c.output_u32(0);
        let calls = &c.outputs[1];
        let n_calls = word(calls, 0) as usize;

        let mut world = mercs2_core::World::new();
        let mut keys_of: HashMap<Entity, u32> = HashMap::new();
        let mut ent = |world: &mut mercs2_core::World, k: u32| {
            let e = world.spawn(());
            keys_of.insert(e, k);
            e
        };
        let holder = world.spawn(());
        let weapon = |class, flags, seq| (Equipment { class, ..Equipment::default() }, CarriedBy { holder, flags, seq, hardpoint: 0 });
        let primary = world.spawn(weapon(EquipmentType::Primary, CarriedBy::EQUIPPED, 0));
        let unequipped = world.spawn(weapon(EquipmentType::Secondary, 0, 2));
        if row_found {
            let equipped = (plus4 != 0).then(|| ent(&mut world, plus4));
            let last = (plus10 != 0).then(|| ent(&mut world, plus10));
            if let Some(l) = last {
                world.insert(l, weapon(EquipmentType::Secondary, CarriedBy::EQUIPPED, 1)).expect("the entity is in the world");
            }
            world.insert_one(holder, RuntimeInventory { equipped_secondary: equipped, last_secondary: last, ..Default::default() }).expect("the holder is in the world");
        }
        // the weapon the stub answers with; when the row's `+0x10` is that very key, that weapon already is it
        if !(row_found && plus10 == STUB_ANSWER) {
            let answer = world.spawn(weapon(EquipmentType::Secondary, CarriedBy::EQUIPPED, 5));
            keys_of.insert(answer, STUB_ANSWER);
        }
        let _ = (primary, unequipped);

        let port = mercs2_combat::inventory::held_secondary(&world, holder);
        let port_key = port.map(|e| *keys_of.get(&e).expect("the port answered an entity of the case"));
        if row_found && plus4 != 0 {
            via_row += 1;
            assert_eq!(n_calls, 0, "case {}: a set +4 returns before the pick", c.index);
            assert_eq!(exe_eax, plus4, "case {}: the exe returns +4", c.index);
            assert_eq!(port_key, Some(plus4), "case {}: the port returns the +4 weapon", c.index);
        } else {
            if row_found {
                via_pick += 1;
            } else {
                no_row += 1;
            }
            assert_eq!(n_calls, 1, "case {}: the exe asks the pick once", c.index);
            // per call: stub index, return address, then the four argument words
            assert_eq!(word(calls, 4), 0, "case {}: the stub is the pick", c.index);
            assert_eq!(word(calls, 8), 0x0052_7C5D, "case {}: called from 0x00527C58", c.index);
            let args: Vec<u32> = (0..4).map(|i| word(calls, 12 + 4 * i)).collect();
            let excluded = args[3];
            assert_eq!(&args[..3], &[key, 1, 1], "case {}: the character, class 1, equipped 1", c.index);
            assert_eq!(excluded, if row_found { plus10 } else { 0 }, "case {}: the excluded weapon is +0x10 of the row, or 0 without a row", c.index);
            assert_eq!(exe_eax, STUB_ANSWER, "case {}: the exe returns the pick's answer", c.index);
            // the pick's contract at that call, applied to the carried weapons the world holds
            let model = if excluded == STUB_ANSWER { None } else { Some(STUB_ANSWER) };
            assert_eq!(port_key, model, "case {}: the port's pick under the exe's excluded weapon {excluded:#x}", c.index);
        }
    }
    assert!(via_row >= 3 && via_pick >= 3 && no_row >= 3, "every branch is reached: {via_row} {via_pick} {no_row}");
}

/// `FUN_00409510` (`ecx` = the 0x30-byte source record, `eax` = the destination, filled 0xCD before the call; the destination
/// after the call is captured). The spec is `tests/fn_vectors/00409510.yaml`; the port's item is
/// `projectile::copy_ray_record`. The exe loads eight of the fields with x87 `fld m32`: on a row where one of those inputs is
/// a signalling NaN the harness keeps its bits where the processor quiets it, so `snan_rule` applies (see its comment).
#[test]
fn fn_00409510_copy_ray_record_matches_the_exe_bit_for_bit() {
    use mercs2_combat::projectile::{copy_ray_record, RAY_RECORD_SIZE};
    let v = load(include_str!("fn_vectors/00409510.vec"), "0x00409510");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (205, 0));
    let mut snan_rows = 0;
    for c in ok {
        let src = &c.inputs[0];
        assert_eq!(src.len(), RAY_RECORD_SIZE);
        let mut s = [0u8; RAY_RECORD_SIZE];
        s.copy_from_slice(src);
        let mut dst = [0xCDu8; RAY_RECORD_SIZE];
        copy_ray_record(&s, &mut dst);
        let mut exe = c.outputs[0].clone();
        let mut port = dst.to_vec();
        if support::row_has_snan(&s) {
            snan_rows += 1;
            support::quiet_nans(&mut exe);
            support::quiet_nans(&mut port);
        }
        assert_eq!(port, exe, "case {}: the destination after", c.index);
    }
    assert!(snan_rows >= 8, "signalling-NaN rows are in the vectors: {snan_rows}");
}

/// `FUN_00408A50` (`ecx` = the 0x74-byte slot inside a 0x80-byte buffer; the buffer after the call is captured, `eax` is the
/// buffer's address and is not compared). The spec is `tests/fn_vectors/00408a50.yaml`; the port's item is
/// `projectile::reset_ray_slot`. The exe has one path; every word of the buffer is random in some case, so each written
/// word is shown overwritten and each other word shown untouched, the bytes after the slot included.
#[test]
fn fn_00408a50_reset_ray_slot_matches_the_exe_bit_for_bit() {
    use mercs2_combat::projectile::{reset_ray_slot, RAY_SLOT_SIZE};
    let v = load(include_str!("fn_vectors/00408a50.vec"), "0x00408a50");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (193, 0));
    for c in ok {
        let before = &c.inputs[0];
        assert_eq!(before.len(), 0x80);
        let mut slot = [0u8; RAY_SLOT_SIZE];
        slot.copy_from_slice(&before[..RAY_SLOT_SIZE]);
        reset_ray_slot(&mut slot);
        let mut after = before.clone();
        after[..RAY_SLOT_SIZE].copy_from_slice(&slot);
        assert_eq!(&after[..], &c.outputs[1][..], "case {}: the slot after", c.index);
    }
}
