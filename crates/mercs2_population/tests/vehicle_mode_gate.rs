//! Gate P23: the ambient driver's vehicle mode `FUN_004F20D0` = `FUN_02465370` ([`label_mode`]) against the exe's
//! bytes run in the notes emulator
//! ([`p23_vehicle_mode_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/population_spawner/gates/p23_vehicle_mode_emu.py))
//! on the mid-mission and new-game captures with the SecuROM VM (the label `0x655C39E6`'s helper `0x1A54030`,
//! descriptor `0x2457960`; identical tables under both cpuid sets).
//!
//! Cases (372): the three vehicles gate P17 asked about, as captured; each with each label read rewritten to each of
//! the eight compared labels and 0; each with its first two reads rewritten to every pair of those nine. The table
//! holds the labels the exe read, in order, and its answer: the port, given those labels, must answer the same mode
//! after reading the same number of them.

use mercs2_population::label_mode;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

#[test]
fn the_vehicle_mode_equals_the_exe() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p23_vehicle_mode.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut cases = 0;
    let mut vm = 0;
    let mut failures = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
        let r: Vec<&str> = line.split('\t').collect();
        assert_eq!((r[0], r.len()), ("case", 5), "row {line:?}");
        let eax = hex(r[3]) as i32;
        let reads: Vec<u32> = if r[4] == "-" { Vec::new() } else { r[4].split(',').map(hex).collect() };
        if reads.last() == Some(&0x655C_39E6) {
            vm += 1;
        }
        let got = label_mode(&reads);
        if got != (eax, reads.len()) {
            failures.push(format!("{}: exe {eax} after {} labels, port {got:?}", r[1], reads.len()));
        }
        cases += 1;
    }
    println!("P23: {cases} cases, {vm} through the VM helper 0x1A54030");
    assert!(failures.is_empty(), "{} of {cases} cases differ:\n{}", failures.len(), failures.join("\n"));
    assert_eq!((cases, vm), (372, 53));
}
