//! The `GuiWeaponEquippedUpdate` checker: the update `0x5F00C0` and push `0x5F01F0` of the registration
//! the factory `0x5F0530` makes (row `0xD12378`, vtable `0xBBB330`, record 0x40 bytes). The update reads
//! the character's weapons and says whether the handlers are posted to; the push builds the table they
//! get (`uNewCurrentGun`, `sReticleType`, ...). The parse (`0x5EFFB0`) runs at `Event.Create`
//! ([`mercs2_script::parse_gui_record`]).
//!
//! The record is the words of [`mercs2_script::EQUIPPED_INITIAL`]. Everything the exe reads out of its
//! containers arrives as the arguments of [`update`] and [`push`]; the host
//! (`GameScriptHost::gui_equipped_tick`) fills them from the port's data and stops loudly where the port
//! has none.
//!
//! The exe's bytes were executed against this port in the notes emulator for the gate
//! (`gate_data/hud_equip/h2_equip.tsv`, replayed bit for bit by the test below).

use mercs2_script::GuiField;

/// `[0xBA8990]`: the maximum lock-on radius pushed when the player has no record (`0x5F04B0`).
const MAX_LOCK_ON_RADIUS: f32 = f32::from_bits(0x4040_0000);

// Word indices of the record (see `mercs2_script::EQUIPPED_WORDS`).
pub const W_PRIMARY: usize = 2;
pub const W_HOLSTERED: usize = 3;
pub const W_SECONDARY: usize = 4;
const W_FLAGS: usize = 6;
/// What changed this tick, the low bits of the flags (`0x5F01AA..0x5F01CE`).
const CHANGED_PRIMARY: u32 = 1;
const CHANGED_HOLSTERED: u32 = 2;
const CHANGED_SECONDARY: u32 = 4;

/// The character's `RuntimeInventory` (container `0x17BF3D8`) words the update reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Inventory {
    /// `+0x00`.
    pub primary: u32,
    /// `+0x04`.
    pub secondary: u32,
    /// `+0x08`: the vehicle weapon.
    pub vehicle: u32,
    /// `+0x0C`.
    pub last_primary: u32,
    /// `+0x10`.
    pub last_secondary: u32,
}

/// One tick of the update (`0x5F00C0`). `rider` is the relation `0xDF8458` (`RiderLink`): `None` when
/// the character has no row, else whether its entry is non-zero. `inventory` is the character's
/// `RuntimeInventory`, `None` without one. `fallback(kind, flag, candidate)` is `FUN_00526F30`, a
/// SecuROM VM function the exe calls when a slot is empty (`0x5F0134`, `0x5F0167`, `0x5F019B`); its
/// result takes the slot's place. Returns whether the handlers are posted to.
pub fn update(
    record: &mut [u32],
    rider: Option<bool>,
    inventory: Option<Inventory>,
    fallback: &mut dyn FnMut(u32, u32, u32) -> u32,
) -> bool {
    record[W_FLAGS] &= !7;
    let (primary, holstered, secondary) = if rider == Some(true) {
        // A rider's weapon is the inventory's vehicle weapon, the other two words 0 (`0x5F00F4..0x5F0110`).
        (inventory.map_or(0, |i| i.vehicle), 0, 0)
    } else {
        let primary = match inventory {
            Some(i) if i.primary != 0 => i.primary,
            other => fallback(0, 1, other.map_or(0, |i| i.last_primary)),
        };
        let holstered = match inventory {
            Some(i) if i.last_primary != 0 => i.last_primary,
            other => fallback(0, 0, other.map_or(0, |i| i.primary)),
        };
        let secondary = match inventory {
            Some(i) if i.secondary != 0 => i.secondary,
            other => fallback(1, 1, other.map_or(0, |i| i.last_secondary)),
        };
        (primary, holstered, secondary)
    };
    for (word, bit, value) in [
        (W_PRIMARY, CHANGED_PRIMARY, primary),
        (W_HOLSTERED, CHANGED_HOLSTERED, holstered),
        (W_SECONDARY, CHANGED_SECONDARY, secondary),
    ] {
        if record[word] != value {
            record[W_FLAGS] |= bit;
            record[word] = value;
        }
    }
    record[W_FLAGS] & 7 != 0
}

/// A weapon's `WeaponUI` row (container `0x17BCA48`, 24 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WeaponUi {
    /// `+0x00`: the id pushed as `uNewCurrentGun` / `uNewCurrentExplosive`.
    pub id: u32,
    /// `+0x04`: `uReticleTexture`.
    pub texture: u32,
    /// `+0x08`: 1 = "straight (bottom)", any other value "curved".
    pub health_type: u32,
    /// `+0x0C`: 1 = "Homing", 3 = "Laser", 4 = "None", any other value "Normal".
    pub reticle_type: u32,
    /// `+0x14 != 0`.
    pub crosshair: bool,
}

/// What the push reads besides the record: the `WeaponUI` and `HomingWeapon` (container `0x17BE618`,
/// `+0x00` the type) rows by weapon guid, and whether the owner has a player record (`0x423DC0`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PushRows {
    pub ui: Vec<(u32, WeaponUi)>,
    pub homing: Vec<(u32, u32)>,
    pub player: bool,
}

/// The table's fields so far when the push reaches code the port does not have.
#[derive(Clone, Debug, PartialEq)]
pub struct Stinger {
    pub fields: Vec<(&'static str, GuiField)>,
}

/// The push (`0x5F01F0`): the fields of the table the handlers get, in the exe's order. A weapon with a
/// `HomingWeapon` row of any type but 3 takes the Stinger reticle's size from the projection
/// (`0x5F0378..0x5F04C2`: `0x491040`, `0x5EFD70`, `0x96BCA0`, unread) when the owner has a player
/// record, which is [`Stinger`] here; without one it pushes `nMaxLockOnRadius`.
pub fn push(record: &[u32], rows: &PushRows) -> Result<Vec<(&'static str, GuiField)>, Stinger> {
    let ui = |guid: u32| rows.ui.iter().find(|(g, _)| *g == guid).map(|(_, u)| *u);
    let mut fields: Vec<(&'static str, GuiField)> = Vec::new();
    let flags = record[W_FLAGS];
    if flags & CHANGED_PRIMARY != 0 {
        let weapon = record[W_PRIMARY];
        match ui(weapon) {
            Some(u) => {
                fields.push(("uNewCurrentGun", GuiField::Handle(u.id)));
                fields.push((
                    "sReticleType",
                    GuiField::Str(match u.reticle_type {
                        1 => "Homing",
                        3 => "Laser",
                        4 => "None",
                        _ => "Normal",
                    }),
                ));
                fields.push((
                    "sReticleHealthType",
                    GuiField::Str(if u.health_type == 1 { "straight (bottom)" } else { "curved" }),
                ));
                fields.push(("uReticleTexture", GuiField::Handle(u.texture)));
                fields.push(("bReticleCrosshair", GuiField::Bool(u.crosshair)));
            }
            None if weapon == 0 => {
                fields.push(("uNewCurrentGun", GuiField::Num(0.0)));
                fields.push(("sReticleType", GuiField::Str("None")));
            }
            None => {
                fields.push(("uNewCurrentGun", GuiField::Handle(1)));
                fields.push(("sReticleType", GuiField::Str("Normal")));
            }
        }
        fields.push(("uNewCurrentGunGuid", GuiField::Handle(weapon)));
        if let Some((_, kind)) = rows.homing.iter().find(|(g, _)| *g == weapon) {
            if *kind != 3 {
                if rows.player {
                    return Err(Stinger { fields });
                }
                fields.push(("nMaxLockOnRadius", GuiField::Num(MAX_LOCK_ON_RADIUS)));
            }
        }
    }
    if flags & CHANGED_SECONDARY != 0 {
        let field = match ui(record[W_SECONDARY]) {
            Some(u) => GuiField::Handle(u.id),
            None => GuiField::Num(0.0),
        };
        fields.push(("uNewCurrentExplosive", field));
    }
    Ok(fields)
}

#[cfg(test)]
mod gate {
    //! The exe's parse `0x5EFFB0` and `0x5EF000`, update `0x5F00C0` and push `0x5F01F0` executed in the
    //! notes emulator (`docs/reverse_engineer/hud_pda/gates/gen_h2_equipped.py`) against this port, bit
    //! for bit: every record word after every tick, the return value, every call to the VM fallback
    //! `FUN_00526F30` and the table's fields. The two negative tables come from the same emulator with
    //! one exe input changed; the port must disagree with them.
    use super::*;
    use mercs2_script::{parse_gui_record, GuiEvent, ParseFault, EQUIPPED_INITIAL};

    const POSITIVE: &str = include_str!("../gate_data/hud_equip/h2_equip.tsv");
    const NEG_INIT: &str = include_str!("../gate_data/hud_equip/h2_neg_init.tsv");
    const NEG_RADIUS: &str = include_str!("../gate_data/hud_equip/h2_neg_radius.tsv");
    /// The owner and character the generator writes into the record's first two words.
    const OWNER: u32 = 0x4000_0014;
    const CHAR: u32 = 0x4000_4E98;

    fn hex(s: &str) -> u32 {
        u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("hex {s:?}: {e}"))
    }

    fn inventory(s: &str) -> Option<Inventory> {
        if s == "-" {
            return None;
        }
        let w: Vec<u32> = s.split(',').map(hex).collect();
        Some(Inventory { primary: w[0], secondary: w[1], vehicle: w[2], last_primary: w[3], last_secondary: w[4] })
    }

    fn rows(ui: &str, homing: &str, player: &str) -> PushRows {
        let ui = if ui == "-" {
            Vec::new()
        } else {
            ui.split(';')
                .map(|e| {
                    let (guid, row) = e.split_once('=').unwrap();
                    let f: Vec<u32> = row.split(',').map(hex).collect();
                    (hex(guid), WeaponUi { id: f[0], texture: f[1], health_type: f[2], reticle_type: f[3], crosshair: f[4] != 0 })
                })
                .collect()
        };
        let homing = if homing == "-" {
            Vec::new()
        } else {
            homing
                .split(';')
                .map(|e| {
                    let (guid, row) = e.split_once('=').unwrap();
                    (hex(guid), hex(row.split(',').next().unwrap()))
                })
                .collect()
        };
        PushRows { ui, homing, player: player == "1" }
    }

    fn show(fields: &[(&'static str, GuiField)]) -> String {
        let items: Vec<String> = fields
            .iter()
            .map(|(k, v)| match v {
                GuiField::Handle(h) => format!("{k}=h:{h:X}"),
                GuiField::Num(n) => format!("{k}=f:{:08X}", n.to_bits()),
                GuiField::Str(s) => format!("{k}=s:{s}"),
                GuiField::Bool(b) => format!("{k}=b:{}", u8::from(*b)),
            })
            .collect();
        format!("{{{}}}", items.join(";"))
    }

    /// Replay `table`; returns (rows replayed, rows whose result differs from the emulator's).
    fn replay(table: &str) -> (usize, Vec<String>) {
        let mut rows_replayed = 0;
        let mut bad = Vec::new();
        let mut case = String::new();
        let mut record = Vec::new();
        for line in table.lines().filter(|l| !l.starts_with('#')) {
            let c: Vec<&str> = line.split('\t').collect();
            if c[0] == "P" {
                assert_eq!(c.len(), 9, "{line}");
                rows_replayed += 1;
                bad.extend(replay_parse(&c));
                continue;
            }
            assert_eq!(c.len(), 14, "{line}");
            if c[1] != case {
                case = c[1].to_string();
                record = EQUIPPED_INITIAL.to_vec();
                record[0] = OWNER;
                record[1] = CHAR;
            }
            rows_replayed += 1;
            let label = format!("{} tick {}", c[1], c[2]);
            let rider = match c[3] {
                "-" => None,
                v => Some(v == "1"),
            };
            let fb: Vec<u32> = c[5].split(',').map(hex).collect();
            let mut calls: Vec<String> = Vec::new();
            let mut fallback = |kind: u32, flag: u32, cand: u32| {
                calls.push(format!("{kind:X}:{flag:X}:{cand:X}"));
                match (kind, flag) {
                    (0, 1) => fb[0],
                    (0, 0) => fb[1],
                    (1, 1) => fb[2],
                    other => panic!("{label}: the exe never calls the fallback with {other:?}"),
                }
            };
            let ret = update(&mut record, rider, inventory(c[4]), &mut fallback);
            let calls = if calls.is_empty() { "-".to_string() } else { calls.join(";") };
            let want_record: Vec<u32> = c[11].split(' ').map(hex).collect();
            if u8::from(ret) != c[10].parse::<u8>().unwrap() {
                bad.push(format!("{label}: returns {ret}, the exe {}", c[10]));
            }
            if record != want_record {
                bad.push(format!("{label}: record {record:08X?}, the exe {want_record:08X?}"));
            }
            if calls != c[12] {
                bad.push(format!("{label}: fallback calls {calls}, the exe {}", c[12]));
            }
            if ret {
                let got = match push(&record, &rows(c[6], c[7], c[8])) {
                    Ok(fields) => ("ok", show(&fields)),
                    Err(Stinger { fields }) => ("homing", show(&fields)),
                };
                if got.0 != c[9] || got.1 != c[13] {
                    bad.push(format!("{label}: pushes {} {}, the exe {} {}", got.0, got.1, c[9], c[13]));
                }
            } else if c[13] != "-" {
                bad.push(format!("{label}: the exe pushed {} with no post", c[13]));
            }
        }
        (rows_replayed, bad)
    }

    /// `P which case nargs read player | ret record error`.
    fn replay_parse(c: &[&str]) -> Vec<String> {
        let mut bad = Vec::new();
        let label = format!("parse {} {}", c[1], c[2]);
        let event = match c[1] {
            "equip" => GuiEvent::WeaponEquippedUpdate,
            "reticle" => GuiEvent::ReticleUpdate,
            other => panic!("{other}"),
        };
        let owner = (c[3].parse::<u32>().unwrap() >= 1 && c[4] == "1").then_some(u64::from(OWNER));
        let player = match c[5] {
            "-" => None,
            v => Some(u64::from(hex(v))),
        };
        let got = parse_gui_record(event, owner, |_| player).unwrap();
        let exe_ret = c[6] == "1";
        if got.is_ok() != exe_ret {
            bad.push(format!("{label}: the port's parse is {got:?}, the exe returns {}", c[6]));
            return bad;
        }
        let message = match got {
            Ok(_) | Err(ParseFault::NoOwner) => "-",
            Err(ParseFault::NotAPlayer) => "Not a player",
            Err(ParseFault::NoCharacter) => "Not a valid character",
        };
        if message != c[8] {
            bad.push(format!("{label}: error {message:?}, the exe {:?}", c[8]));
        }
        if let Ok(record) = got {
            let want: Vec<u32> = c[7].split(' ').map(hex).collect();
            // The generator pre-fills the record with 0xDEADBEEF and the flag bytes with 0xFF / 0xDE: the
            // parse leaves the words it does not write, which the exe's allocator zeroes (0x84AC20).
            let same = match event {
                GuiEvent::WeaponEquippedUpdate => {
                    record[..6] == want[..6] && want[6] == 0xF8 && record[6] == 0 && record.len() == 7
                }
                _ => {
                    record[..3] == want[..3]
                        && record[3] & 0x00FF_FFFF == want[3] & 0x00FF_FFFF
                        && record[4..] == want[4..]
                }
            };
            if !same {
                bad.push(format!("{label}: record {record:08X?}, the exe {want:08X?}"));
            }
        }
        bad
    }

    #[test]
    fn the_parse_update_and_push_equal_the_exes_bytes_executed() {
        let (rows, bad) = replay(POSITIVE);
        assert!(rows > 500, "{rows} rows");
        assert!(bad.is_empty(), "{} of {rows} rows differ, first: {:#?}", bad.len(), &bad[..bad.len().min(5)]);
        println!("[equipped gate] {rows} rows replayed bit for bit against 0x5EFFB0, 0x5EF000, 0x5F00C0 and push 0x5F01F0");
    }

    #[test]
    fn a_record_that_starts_with_a_weapon_disagrees() {
        // The parse zeroes +0x28; a table generated from a record that starts with a weapon has no
        // first-tick post for it, and the port must not match it.
        let (rows, bad) = replay(NEG_INIT);
        assert!(!bad.is_empty(), "the gate matched a table generated from the wrong initial record");
        println!("[equipped gate] negative control (+0x28 starts nonzero): {} of {rows} rows differ", bad.len());
    }

    #[test]
    fn an_exe_whose_max_lock_on_radius_is_4_disagrees() {
        let (rows, bad) = replay(NEG_RADIUS);
        assert!(!bad.is_empty(), "the gate matched a table generated with [0xBA8990] = 4.0");
        println!("[equipped gate] negative control ([0xBA8990] = 4.0): {} of {rows} rows differ", bad.len());
    }
}
