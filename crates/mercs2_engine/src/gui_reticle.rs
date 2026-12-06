//! The `GuiReticleUpdate` checker's per-tick update: `FUN_005EF140` (vtable `0x00BBB2E0`, record
//! `0x5EF940`, push `0x5EF750`). It reads the player's reticle block (`player+0x11C` the object under
//! the reticle, `+0x120` the part), the target's health, and the held weapon's scatter, changes its own
//! record in place and returns whether the handlers are posted to.
//!
//! The record is the words of [`mercs2_script::RETICLE_INITIAL`]. Everything the exe reads out of its
//! containers arrives as the arguments of [`step`]; the host (`GameScriptHost::gui_reticle_tick`)
//! fills them from the port's data and stops loudly where the port has none.
//!
//! The exe's bytes were executed against this port in the notes emulator for the gate
//! (`gate_data/hud_reticle/h1_reticle.tsv`, replayed bit for bit by the test below).

/// `[0xBEAC7C]`, `[0xBEAC80]`: the relation values for tier 0 and tier 2.
const RELATION_HOSTILE: f32 = f32::from_bits(0xC2B4_0000);
const RELATION_FRIENDLY: f32 = f32::from_bits(0x42B4_0000);
/// `[0xB97EEC]` 0.01: a target's health shows only above it.
const HEALTH_SHOWN_ABOVE: f32 = f32::from_bits(0x3C23_D70A);
/// `[0xBEAB18]`: the degrees-to-radians factor `0x5EF6BD` applies to `WeaponScatter+0x10`.
const SCATTER_MIN_TO_RADIANS: f32 = f32::from_bits(0x3C8E_F34D);
/// `[0xBEAAEC]` 1.8: the reticle's spread factor (`0x5EF6E0`).
const SPREAD_FACTOR: f32 = f32::from_bits(0x3FE6_6666);
/// `[0xDFDB5C]` -1.0: the hidden health value (`0x5EF498`).
const HEALTH_HIDDEN: f32 = f32::from_bits(0xBF80_0000);
/// `FUN_0051DD80`: `[0xB977F8]` (the least `ScatterMax - ScatterMin` it acts on), `[0xDF5798]` (a
/// `.data` degrees-to-radians value, not the same bits as `[0xBEAB18]`) and `[0xB9C650]` 1.5.
const DYNAMIC_MIN_RANGE: f32 = f32::from_bits(0x38D1_B717);
const DYNAMIC_TO_RADIANS: f32 = f32::from_bits(0x3C8E_FA35);
const DYNAMIC_FACTOR: f32 = f32::from_bits(0x3FC0_0000);

// Word indices of the record (see `mercs2_script::RETICLE_WORDS`).
const W_TARGET: usize = 2;
const W_FLAGS: usize = 3;
const W_RELATION: usize = 4;
const W_SPREAD_X: usize = 7;
const W_SPREAD_Y: usize = 8;
const W_HEALTH: usize = 9;
const W_MAX_HEALTH: usize = 10;
const W_ELAPSED: usize = 11;

/// The player record fields the update reads (`player+0x30`, `+0x58`, `+0x11C`, `+0x120`, `+0x24`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Player {
    /// `+0x30`: -1 while the player has not joined.
    pub viewport: i32,
    /// `+0x58 != 0`.
    pub remote: bool,
    /// `+0x11C`: the object under the reticle (0 = none; a negative value stops the update).
    pub target: i32,
    /// `+0x120`: the part of the target under the reticle.
    pub part: u32,
    /// `+0x24 != 0`: the control source is set, which selects the vehicle weapon.
    pub seated: bool,
}

/// One entry of a target's per-part health table (`[+0x588] & 0x7F` entries of 12 bytes: key, then
/// u16 max at `+4` and u16 cur at `+6`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartHealth {
    pub key: u32,
    pub max: u16,
    pub cur: u16,
}

/// What the target's health records give (`Health` container `0x17BBF58`, `RuntimeHealth` container
/// `0x17BEF78`).
#[derive(Clone, Debug, PartialEq)]
pub enum TargetHealth {
    /// No `Health` record: nothing is shown.
    Absent,
    /// A `Health` record with `byte[+4] & 4` clear: `RuntimeHealth` `(cur, max)` when it has one.
    Whole { runtime: Option<(f32, f32)> },
    /// A `Health` record with `byte[+4] & 4` set: the per-part table (`FUN_006657D0`, a SecuROM VM
    /// thunk) keyed by `player+0x120`; `valid` is `FUN_00435140`'s answer (a VM thunk, read only as
    /// zero / non-zero), `None` is a null table. Without a match `RuntimeHealth` is used.
    Parts { runtime: Option<(f32, f32)>, table: Option<(bool, Vec<PartHealth>)> },
}

/// `RuntimeWeaponProjectile` (`0x17BEC58`) as `FUN_0051DD80` reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Projectile {
    /// `+0x50`: bit `0x08` the weapon is held by a human.
    pub flags: u16,
    /// `+0x48`: the current scatter.
    pub scatter_cur: f32,
}

/// The weapon the reticle reads: the held one on foot, the vehicle's when `player+0x24` is set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Weapon {
    /// `ebx == 0`: nothing is read.
    None,
    Held {
        /// The weapon's `WeaponScatter` row `(ScatterMin +0x10, ScatterMax +0x14)`, `None` without one.
        scatter: Option<(f32, f32)>,
        /// Its `RuntimeWeaponProjectile`.
        projectile: Option<Projectile>,
    },
}

/// What one tick of [`step`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tick {
    /// Whether the handlers are posted to.
    pub posts: bool,
    /// A seated reticle whose vehicle weapon has a `RuntimeWeaponProjectile` reached `0x5EF519..0x5EF6A6`: the
    /// muzzle transform, a 500 m cast through `0x4159B0` and the screen projection (`0x6A38A0`, `0x46A5D0`), all
    /// SecuROM VM thunks or unread, which no stream has ported. UNPORTED (reported by the caller, user rule
    /// 2026-12-05): the block does nothing here, so the record's screen position (`+0x34`, `+0x38`), its
    /// screen byte (`[esp+0x13]`, `0x5EF697`) and the changed flag that block sets (`0x5EF6A1`) are left as they
    /// were, and the tick goes on at `0x5EF6A8` (the scatter) as the exe's does after the block.
    pub vehicle_cast: bool,
}

/// Code the exe runs that retail faults on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unported {
    /// `FUN_0051DD80` reads the cached `WeaponScatter` row of a held weapon that has none
    /// (`0x51DDD8`: `movss xmm0,[edi+0x14]` with `edi == 0`), which faults in retail.
    NoScatterRow,
}

/// `FUN_0051DD80`: the weapon's current scatter above its minimum, for a human-held weapon whose
/// scatter range is wider than `[0xB977F8]`.
pub fn dynamic_scatter(scatter: Option<(f32, f32)>, projectile: Option<Projectile>) -> Result<f32, Unported> {
    let Some(rwp) = projectile else { return Ok(0.0) };
    if rwp.flags & 0x08 == 0 {
        return Ok(0.0);
    }
    let Some((min, max)) = scatter else { return Err(Unported::NoScatterRow) };
    if !(max - min > DYNAMIC_MIN_RANGE) {
        return Ok(0.0);
    }
    Ok((rwp.scatter_cur - min) * DYNAMIC_TO_RADIANS * DYNAMIC_FACTOR)
}

fn f(words: &[u32], i: usize) -> f32 {
    f32::from_bits(words[i])
}

/// One tick of `FUN_005EF140` on `record`. `player` is `None` when the owner's player lookup found no
/// record (the table's default entry, whose first word is 0, `0x5EF19C`..`0x5EF1A4`); `tier` is
/// `FUN_006C0A40(target)`.
pub fn step(
    record: &mut [u32],
    player: Option<&Player>,
    dt: f32,
    tier: i32,
    health: &TargetHealth,
    weapon: &Weapon,
) -> Result<Tick, Unported> {
    assert_eq!(record.len(), mercs2_script::RETICLE_WORDS, "a reticle record is {} words", mercs2_script::RETICLE_WORDS);
    let idle = Tick { posts: false, vehicle_cast: false };
    let Some(player) = player else { return Ok(idle) };
    if player.viewport == -1 || player.remote || player.target < 0 {
        return Ok(idle);
    }
    let target = player.target as u32;
    let mut changed = false;
    let retarget = record[W_TARGET] != target;
    if retarget {
        record[W_TARGET] = target;
        record[W_ELAPSED] = 0.0f32.to_bits();
        changed = true;
    } else {
        record[W_ELAPSED] = (dt + f(record, W_ELAPSED)).to_bits();
    }
    let relation = match tier {
        0 => RELATION_HOSTILE,
        2 => RELATION_FRIENDLY,
        _ => 0.0,
    };
    if relation != f(record, W_RELATION) {
        record[W_RELATION] = relation.to_bits();
        changed = true;
    }

    // The target's health (`0x5EF24A..0x5EF42F`): `shown` is whether a value was found, `locked` that
    // it is above 0.01.
    let found: Option<(f32, f32)> = match health {
        TargetHealth::Absent => None,
        TargetHealth::Whole { runtime } => *runtime,
        TargetHealth::Parts { runtime, table } => {
            let mut part = None;
            if let Some((valid, entries)) = table {
                if player.part != 0 && *valid {
                    for e in entries.iter().filter(|e| e.key == player.part) {
                        part = Some((f32::from(e.cur), f32::from(e.max)));
                    }
                }
            }
            part.or(*runtime)
        }
    };
    let locked = found.is_some_and(|(cur, _)| cur > HEALTH_SHOWN_ABOVE);
    let old_locked = (record[W_FLAGS] & 0xFF) as u8;
    if old_locked != u8::from(locked) {
        record[W_FLAGS] = (record[W_FLAGS] & !0xFF) | u32::from(locked);
        changed = true;
    }
    let mut lost = false;
    if !locked {
        if changed {
            record[W_RELATION] = 0.0f32.to_bits();
        }
        lost = old_locked != 0 && !retarget;
    }
    match found {
        Some((cur, max)) if locked || lost => {
            if !(cur == f(record, W_HEALTH) && max == f(record, W_MAX_HEALTH)) {
                let cur = if locked { cur } else { 0.0 };
                record[W_MAX_HEALTH] = max.to_bits();
                changed = true;
                record[W_HEALTH] = cur.to_bits();
            }
        }
        _ => {
            if f(record, W_HEALTH) >= 0.0 {
                record[W_MAX_HEALTH] = HEALTH_HIDDEN.to_bits();
                changed = true;
                record[W_HEALTH] = HEALTH_HIDDEN.to_bits();
            }
        }
    }

    // The weapon (`0x5EF4AF..0x5EF718`).
    let mut spread_posted = false;
    let mut vehicle_cast = false;
    if let Weapon::Held { scatter, projectile } = weapon {
        if player.seated && projectile.is_some() {
            vehicle_cast = true;
        }
        if let Some((min, _)) = scatter {
            let from_min = min * SCATTER_MIN_TO_RADIANS;
            let dynamic = dynamic_scatter(*scatter, *projectile)?;
            let spread = if from_min > dynamic { from_min } else { dynamic } * SPREAD_FACTOR;
            spread_posted = true;
            if spread != f(record, W_SPREAD_X) || spread != f(record, W_SPREAD_Y) {
                record[W_SPREAD_X] = spread.to_bits();
                record[W_SPREAD_Y] = spread.to_bits();
                changed = true;
            }
        }
    }
    // The screen position byte (`+0x2D`) is set only by the vehicle cast, which does nothing here ([`Tick::vehicle_cast`]).
    let mut posts = changed;
    if (record[W_FLAGS] >> 8) & 0xFF != 0 {
        record[W_FLAGS] &= !0xFF00;
        posts = true;
    }
    if (record[W_FLAGS] >> 16) & 0xFF != u32::from(spread_posted) {
        record[W_FLAGS] = (record[W_FLAGS] & !0xFF_0000) | (u32::from(spread_posted) << 16);
        posts = true;
    }
    Ok(Tick { posts, vehicle_cast })
}

#[cfg(test)]
mod gate {
    //! The exe's `FUN_005EF140` and push `0x5EF750` executed in the notes emulator
    //! (`docs/reverse_engineer/hud_pda/gates/gen_h1_reticle.py`) against this port, bit for bit: every
    //! record word after every tick, the return value, and the seven pushed values. The two negative
    //! tables come from the same emulator with one exe input changed; the port must disagree with them.
    use super::*;
    use mercs2_script::{reticle_payload, GuiArg, RETICLE_INITIAL};

    const POSITIVE: &str = include_str!("../gate_data/hud_reticle/h1_reticle.tsv");
    const NEG_SCALE: &str = include_str!("../gate_data/hud_reticle/h1_reticle_neg_scale.tsv");
    const NEG_INIT: &str = include_str!("../gate_data/hud_reticle/h1_reticle_neg_init.tsv");
    /// The owner and character the generator writes into the record's first two words.
    const OWNER: u32 = 0x4000_0014;
    const CHAR: u32 = 0x4000_4E98;

    fn hex(s: &str) -> u32 {
        u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("hex {s:?}: {e}"))
    }

    fn pair(s: &str) -> Option<(f32, f32)> {
        if s == "-" {
            return None;
        }
        let (a, b) = s.split_once(',').unwrap_or_else(|| panic!("pair {s:?}"));
        Some((f32::from_bits(hex(a)), f32::from_bits(hex(b))))
    }

    fn health(s: &str) -> TargetHealth {
        let mut p = s.splitn(3, ':');
        match p.next().unwrap() {
            "none" => TargetHealth::Absent,
            "whole" => TargetHealth::Whole { runtime: pair(p.next().unwrap()) },
            "parts" => {
                let runtime = pair(p.next().unwrap());
                let table = match p.next().unwrap() {
                    "-" => None,
                    t => {
                        let (valid, entries) = t.split_once('/').unwrap();
                        let entries = entries
                            .split(';')
                            .filter(|e| !e.is_empty())
                            .map(|e| {
                                let mut f = e.split(':');
                                PartHealth { key: hex(f.next().unwrap()), max: f.next().unwrap().parse().unwrap(), cur: f.next().unwrap().parse().unwrap() }
                            })
                            .collect();
                        Some((valid == "1", entries))
                    }
                };
                TargetHealth::Parts { runtime, table }
            }
            other => panic!("health {other:?}"),
        }
    }

    fn weapon(s: &str) -> Weapon {
        let mut p = s.splitn(3, ':');
        match p.next().unwrap() {
            "none" => Weapon::None,
            "held" => {
                let scatter = pair(p.next().unwrap());
                let projectile = match p.next().unwrap() {
                    "-" => None,
                    t => {
                        let (flags, cur) = t.split_once(',').unwrap();
                        Some(Projectile { flags: hex(flags) as u16, scatter_cur: f32::from_bits(hex(cur)) })
                    }
                };
                Weapon::Held { scatter, projectile }
            }
            other => panic!("weapon {other:?}"),
        }
    }

    fn player(s: &str) -> Option<Player> {
        if s == "-" {
            return None;
        }
        let f: Vec<&str> = s.split(',').collect();
        Some(Player { viewport: f[0].parse().unwrap(), remote: f[1] == "1", target: hex(f[2]) as i32, part: hex(f[3]), seated: f[4] == "1" })
    }

    /// Replay `table`; returns (rows replayed, rows whose result differs from the emulator's).
    fn replay(table: &str) -> (usize, Vec<String>) {
        let mut rows = 0;
        let mut bad = Vec::new();
        let mut case = String::new();
        let mut record = Vec::new();
        for line in table.lines().filter(|l| !l.starts_with('#')) {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c.len(), 11, "{line}");
            if c[0] != case {
                case = c[0].to_string();
                record = RETICLE_INITIAL.to_vec();
                record[0] = OWNER;
                record[1] = CHAR;
            }
            rows += 1;
            let dt = f32::from_bits(hex(c[3]));
            let result = step(&mut record, player(c[2]).as_ref(), dt, c[4].parse().unwrap(), &health(c[5]), &weapon(c[6]));
            let label = format!("{} tick {}", c[0], c[1]);
            // The emulator stops a case at the vehicle cast (the generator's "cast" rows end their case): the port
            // must reach it on exactly those rows; the record after it is not compared.
            match (c[7], result) {
                ("cast", Ok(Tick { vehicle_cast: true, .. })) => continue,
                ("ok", Ok(Tick { posts: ret, vehicle_cast: false })) => {
                    let want_record: Vec<u32> = c[9].split(' ').map(hex).collect();
                    if u8::from(ret) != c[8].parse::<u8>().unwrap() {
                        bad.push(format!("{label}: returns {ret}, the exe {}", c[8]));
                    }
                    if record != want_record {
                        bad.push(format!("{label}: record {record:08X?}, the exe {want_record:08X?}"));
                    }
                    if ret {
                        let got: Vec<String> = reticle_payload(&record)
                            .iter()
                            .map(|a| match a {
                                GuiArg::Num(n) => format!("n{:08X}", n.to_bits()),
                                GuiArg::Nil => "x".to_string(),
                                other => panic!("{other:?}"),
                            })
                            .collect();
                        if got.join(" ") != c[10] {
                            bad.push(format!("{label}: pushes {}, the exe {}", got.join(" "), c[10]));
                        }
                    }
                }
                (want, got) => bad.push(format!("{label}: the exe says {want}, the port {got:?}")),
            }
        }
        (rows, bad)
    }

    #[test]
    fn the_update_and_push_equal_the_exes_bytes_executed() {
        let (rows, bad) = replay(POSITIVE);
        assert!(rows > 500, "{rows} rows");
        assert!(bad.is_empty(), "{} of {rows} rows differ, first: {:#?}", bad.len(), &bad[..bad.len().min(5)]);
        println!("[reticle gate] {rows} ticks replayed bit for bit against FUN_005EF140 and push 0x5EF750");
    }

    #[test]
    fn a_record_that_starts_with_no_lock_flag_set_disagrees() {
        // The parse leaves +0x2C = 1, so the first tick always posts. A table generated from a record
        // that starts with 0 has no first-tick post, and the port must not match it.
        let (rows, bad) = replay(NEG_INIT);
        assert!(!bad.is_empty(), "the gate matched a table generated from the wrong initial record");
        println!("[reticle gate] negative control (+0x2C starts 0): {} of {rows} rows differ", bad.len());
    }

    #[test]
    fn an_exe_whose_spread_factor_is_1_9_disagrees() {
        let (rows, bad) = replay(NEG_SCALE);
        assert!(!bad.is_empty(), "the gate matched a table generated with [0xBEAAEC] = 1.9");
        println!("[reticle gate] negative control ([0xBEAAEC] = 1.9): {} of {rows} rows differ", bad.len());
    }

    #[test]
    fn a_human_held_weapon_without_a_scatter_row_is_a_fault_in_the_exe() {
        // 0x51DDD8 reads [edi+0x14] with edi == 0.
        assert_eq!(dynamic_scatter(None, Some(Projectile { flags: 0x08, scatter_cur: 1.5 })), Err(Unported::NoScatterRow));
        assert_eq!(dynamic_scatter(None, Some(Projectile { flags: 0x10, scatter_cur: 1.5 })), Ok(0.0));
        assert_eq!(dynamic_scatter(None, None), Ok(0.0));
    }
}
