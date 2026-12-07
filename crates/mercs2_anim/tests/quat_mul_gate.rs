//! Gate A17 (unit): `mercs2_anim::pose::quat_set_mul` against the exe's quaternion product `0x423F80` (`out = a * b`, `ret 8`),
//! run in the notes emulator (`gates/a17_hand_fixup_emu.py`, notes folder `npc_actors`, the quaternion rows).
//!
//! Table `gate_data/a17/a17_quat_mul_0x423f80.tsv`, numbers only (floats as f32 bit patterns). Per row: the case name, the
//! operand A (words x y z w), the operand B (words x y z w) and the exe's product (words x y z w).

use mercs2_anim::pose::quat_set_mul;

const TABLE: &str = include_str!("../gate_data/a17/a17_quat_mul_0x423f80.tsv");

fn word(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

#[test]
fn quat_set_mul_equals_the_exe_bit_for_bit() {
    let mut rows = 0;
    let mut swapped_differs = 0;
    for line in TABLE.lines().filter(|l| !l.starts_with('#') && !l.starts_with("case\t")) {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 13, "row {line:?}");
        let quat = |at: usize| -> [f32; 4] { [0, 1, 2, 3].map(|k| f32::from_bits(word(f[at + k]))) };
        let (a, b, exe) = (quat(1), quat(5), quat(9));
        let out = quat_set_mul(a, b);
        for k in 0..4 {
            assert_eq!(out[k].to_bits(), exe[k].to_bits(), "{} lane {k}: a {a:?} b {b:?}", f[0]);
        }
        rows += 1;
        if quat_set_mul(b, a).map(f32::to_bits) != exe.map(f32::to_bits) {
            swapped_differs += 1;
        }
    }
    assert_eq!(rows, 256, "the table has 256 rows");
    // negative control: the product does not commute, so the exe's operand order is observable
    assert!(swapped_differs > 0, "the swapped product matched the exe on every row");
}
