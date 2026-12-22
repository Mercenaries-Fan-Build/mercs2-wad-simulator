//! Pass 2 of lane p2_combat: the exe functions of the list that are public items, against the exe's own bytes. Each test
//! reads the vectors file `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` ->
//! `<va>.vec`), feeds the same inputs to the port's own item, and compares the captured outputs bit for bit.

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

    /// A single-precision NaN: exponent all ones, mantissa not zero.
    pub fn is_nan32(bits: u32) -> bool {
        (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0
    }

    /// A signalling-NaN row: any float input is a signalling NaN (a NaN with the top mantissa bit clear). The harness's
    /// emulator keeps such a NaN's bits through `fld m32` / `fld m64`; the processor quiets it at the load, with the
    /// invalid exception masked, as the game runs (Intel's manual; INFERRED here, nobody has run it on hardware). The
    /// port follows the processor, so on these rows only the NaN outputs are compared with the top mantissa bit set on
    /// both sides (main, 2026-12-21). Every other row compares bit for bit.
    pub fn is_signalling_nan_row(float_input_bits: &[u32]) -> bool {
        float_input_bits.iter().any(|&b| is_nan32(b) && (b & 0x0040_0000) == 0)
    }

    /// The NaN an invalid operation gives: `0xFFC00000` on any x86 processor (x87 and SSE alike). The machine these tests
    /// run on is arm64 and gives `0x7FC00000` for the same Rust (main, 2026-12-22). Only that exact pair compares equal;
    /// a NaN with any other payload, or the pair the other way round, is a difference.
    pub fn is_invalid_operation_nan_pair(exe: u32, port: u32) -> bool {
        exe == 0xFFC0_0000 && port == 0x7FC0_0000
    }

    /// Compare one single-precision output of the exe with the port's, under the two NaN rules above.
    pub fn same_f32(exe: u32, port: f32, signalling_row: bool) -> bool {
        let port = port.to_bits();
        if exe == port || is_invalid_operation_nan_pair(exe, port) {
            return true;
        }
        signalling_row && is_nan32(exe) && is_nan32(port) && (exe | 0x0040_0000) == (port | 0x0040_0000)
    }
}

use support::{load, returned, is_signalling_nan_row, same_f32};

/// `CRT double pow wrapper 0x00466010` (cdecl, `xmm0` = x, `xmm1` = y, the rounded result in `xmm0`). The spec is
/// `tests/fn_vectors/00466010.yaml`: the C runtime's `pow` runs from the memory dump (`msvcr80.dll`). The port's item
/// is `firing::crt_pow`, cut out of `shot_cone` without a change of behaviour (`firing.rs`).
#[test]
fn fn_00466010_crt_pow_matches_the_exe_bit_for_bit() {
    let v = load(include_str!("fn_vectors/00466010.vec"), "0x00466010");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (109, 0));
    for c in ok {
        let x = c.input_f32(0);
        let y = c.input_f32(1);
        let snan = is_signalling_nan_row(&[x.to_bits(), y.to_bits()]);
        let port = mercs2_combat::firing::crt_pow(x, y);
        let exe = c.output_u32(0);
        assert!(same_f32(exe, port, snan), "case {}: x {:?} y {:?}: exe {:08x} port {:08x}", c.index, x, y, exe, port.to_bits());
    }
}

/// `FUN_004FD6E0` (thiscall: `ecx` = the SceneObject row's 0x20-byte buffer, `eax` = the 0x20-byte frame; `ret` pops 0).
/// The spec is `tests/fn_vectors/004fd6e0.yaml`. The exe writes the position (three floats through x87, `+0x00`–`+0x0C`)
/// and the rotation (four i16 of x × 32000, `+0x0C`–`+0x14`); the port's item is `round_spawn::scene_row_frame`, which the
/// two callers in `round_spawn.rs` now use (cut out of their inline pair, no change of behaviour). The bytes from `+0x14`
/// on are not written by the exe: they must hold the bytes the row had before the call (the case's input).
#[test]
fn fn_004fd6e0_scene_row_frame_matches_the_exe_bit_for_bit() {
    use mercs2_combat::round_spawn::scene_row_frame;
    let v = load(include_str!("fn_vectors/004fd6e0.vec"), "0x004fd6e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (166, 0));
    for c in ok {
        let src = &c.inputs[1];
        assert_eq!(src.len(), 0x20, "case {}: the frame is 0x20 bytes", c.index);
        let f = |at: usize| f32::from_le_bytes([src[at], src[at + 1], src[at + 2], src[at + 3]]);
        let pos = [f(0), f(4), f(8)];
        let quat = [f(0x10), f(0x14), f(0x18), f(0x1C)];
        let input_bits: Vec<u32> = pos.iter().chain(quat.iter()).map(|x| x.to_bits()).collect();
        let snan = is_signalling_nan_row(&input_bits);
        let (row_pos, row_quat) = scene_row_frame(pos, quat);
        let exe = &c.outputs[0];
        assert_eq!(exe.len(), 0x20, "case {}: the row is 0x20 bytes", c.index);
        for (i, p) in row_pos.iter().enumerate() {
            let e = u32::from_le_bytes([exe[4 * i], exe[4 * i + 1], exe[4 * i + 2], exe[4 * i + 3]]);
            assert!(same_f32(e, *p, snan), "case {}: position {i}: exe {e:08x} port {:08x}", c.index, p.to_bits());
        }
        let port_quat: Vec<u8> = row_quat.iter().flat_map(|q| q.to_le_bytes()).collect();
        assert_eq!(&exe[0x0C..0x14], port_quat.as_slice(), "case {}: rotation i16s, pos {:?} quat {:?}", c.index, pos, quat);
        let dst_in = &c.inputs[0];
        assert_eq!(dst_in.len(), 0x20, "case {}: the row is 0x20 bytes", c.index);
        assert_eq!(&exe[0x14..], &dst_in[0x14..], "case {}: the exe writes only +0x00..+0x14", c.index);
    }
}

/// `FUN_00531620` (cdecl: `template` and `model` on the stack, the key in `esi`; `ret` pops 0): put a round in the pool.
/// The spec is `tests/fn_vectors/00531620.yaml`: the table `0x00ED9718` (80 rows of 16 bytes), the count `0x01175DEC` and
/// the next key `0x01175DF0` are globals the spec gives, and the exe reads and writes them. The port's item is
/// `RoundPool::add`; the pool is built from the case's table bytes and the answer is the exe's `al`, the table, the count
/// and the next key. The exe's `model` byte is read as its low bit (`and bl,1`); the port takes a bool, so the spec gives
/// 0 or 1 only. The row's `+0x0E` (age) is the port's field and is kept as the slot held it.
#[test]
fn fn_00531620_pool_add_matches_the_exe_bit_for_bit() {
    use mercs2_combat::round_spawn::{PoolEntry, RoundPool};
    const ROWS: usize = 0x500 / 16;
    let v = load(include_str!("fn_vectors/00531620.vec"), "0x00531620");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (110, 0));
    for c in ok {
        let template = c.input_u32(0);
        let model = c.input_u32(1);
        assert!(model <= 1, "case {}: the caller passes a bool", c.index);
        let key = c.input_u32(2);
        let table_in = &c.inputs[3];
        assert_eq!(table_in.len(), 0x500, "case {}: the table is 0x500 bytes", c.index);
        let word = |b: &[u8], at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        let half = |b: &[u8], at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
        let entries: Vec<PoolEntry> = (0..ROWS)
            .map(|i| {
                let r = &table_in[16 * i..16 * i + 16];
                PoolEntry { template: word(r, 0), key: word(r, 4), instance: word(r, 8), flags: half(r, 0xC), age: half(r, 0xE) }
            })
            .collect();
        let mut pool = RoundPool { entries, count: c.input_u32(4), next_key: c.input_u32(5) };
        let port = pool.add(template, model != 0, key);
        let exe_table = &c.outputs[0];
        assert_eq!(exe_table.len(), 0x500, "case {}: the table is captured whole", c.index);
        assert_eq!(c.output_u32(3) & 0xFF, u32::from(port), "case {}: the answer (template {template}, key {key}, model {model})", c.index);
        let mut port_table = Vec::with_capacity(0x500);
        for e in &pool.entries {
            port_table.extend_from_slice(&e.template.to_le_bytes());
            port_table.extend_from_slice(&e.key.to_le_bytes());
            port_table.extend_from_slice(&e.instance.to_le_bytes());
            port_table.extend_from_slice(&e.flags.to_le_bytes());
            port_table.extend_from_slice(&e.age.to_le_bytes());
        }
        assert_eq!(port_table.as_slice(), exe_table.as_slice(), "case {}: the table after the add", c.index);
        assert_eq!(pool.count, c.output_u32(1), "case {}: the count", c.index);
        assert_eq!(pool.next_key, c.output_u32(2), "case {}: the next key", c.index);
    }
}

/// `FUN_0068B520` (cdecl, `eax` = the HumanHit record, ret pops 0): which side of the man's middle the hit sits on. The spec
/// is `tests/fn_vectors/0068b520.yaml`. The exe's record is the port's `HumanHit` from `+0x40` on: its `+0x08` is the
/// struct's `at` (`+0x48`), `+0x14` its `yaw` (`+0x54`), `+0x18` and `+0x20` its `pos` (`+0x58`, `+0x60`). The exe reads
/// no other field; the port's `hit_side` reads `at[0]`, `at[2]`, `yaw`, `pos[0]` and `pos[2]`.
#[test]
fn fn_0068b520_hit_side_matches_the_exe_bit_for_bit() {
    use mercs2_combat::human_hit::HumanHit;
    let v = load(include_str!("fn_vectors/0068b520.vec"), "0x0068b520");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (139, 0));
    for c in ok {
        let r = &c.inputs[0];
        assert_eq!(r.len(), 0x28, "case {}: the record is 0x28 bytes", c.index);
        let f = |at: usize| f32::from_le_bytes([r[at], r[at + 1], r[at + 2], r[at + 3]]);
        let hit = HumanHit {
            age: f(0),
            at: [f(0x08), f(0x0C), f(0x10)],
            yaw: f(0x14),
            pos: [f(0x18), f(0x1C), f(0x20)],
            dir: [0.0; 3],
            head: false,
        };
        let port = hit.hit_side() as u32;
        assert_eq!(c.output_u32(0), port, "case {}: yaw {} pos {:?} at {:?}", c.index, f(0x14), [f(0x18), f(0x20)], [f(0x08), f(0x10)]);
    }
}

/// `FUN_0068B390` (`eax` = the HumanHit record, one stack argument `from_behind`; `ret 4`): which way the shot went past the
/// man's heading, 0 to 3. The spec is `tests/fn_vectors/0068b390.yaml`: the record's `yaw` (`+0x14`) and `dir` (`+0x24` the x
/// and `+0x2C` the z, the port's `dir[0]` and `dir[2]`); the port's item is `HumanHit::shot_side`. The exe reads only the low
/// bit of `from_behind`, the port takes a bool, so the spec gives 0 or 1.
#[test]
fn fn_0068b390_shot_side_matches_the_exe_bit_for_bit() {
    use mercs2_combat::human_hit::HumanHit;
    let v = load(include_str!("fn_vectors/0068b390.vec"), "0x0068b390");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (116, 0));
    for c in ok {
        let r = &c.inputs[0];
        assert_eq!(r.len(), 0x30, "case {}: the record is 0x30 bytes", c.index);
        let f = |at: usize| f32::from_le_bytes([r[at], r[at + 1], r[at + 2], r[at + 3]]);
        let from_behind = c.input_u32(1);
        assert!(from_behind <= 1, "case {}: the caller passes a bool", c.index);
        let hit = HumanHit {
            age: 0.0,
            at: [0.0; 3],
            yaw: f(0x14),
            pos: [0.0; 3],
            dir: [f(0x24), 0.0, f(0x2C)],
            head: false,
        };
        let port = hit.shot_side(from_behind != 0) as u32;
        assert_eq!(c.output_u32(0), port, "case {}: yaw {} dir {:?} from_behind {}", c.index, f(0x14), [f(0x24), f(0x2C)], from_behind);
    }
}

/// `FUN_00671CB0` (cdecl, `eax` = the weapon record, `edi` = the WeaponProjectileBase row; ret 0): the ProjectileBase arm
/// of the weapon record. The spec is `tests/fn_vectors/00671cb0.yaml`; its record is an `out` buffer that starts as zero,
/// so the stale bits the exe keeps (`flags & 0xC0`, `state & 0xC0`) are zero in every case. The port's item is
/// `WeaponListener::ProjectileBase { special_case_type, clip_size }.record()`, which takes its stale bits as 0. The
/// record's fields are laid out at the exe's offsets (`components.rs` `RuntimeWeapon`: aim target `+0x00`, aim direction
/// `+0x0C`, owner `+0x18`, player `+0x1C`, last round `+0x20`, reserve `+0x24`, flags `+0x26`, parent `+0x28`, fire delay
/// `+0x2C`, clip `+0x30`, state `+0x32`); the bytes the exe never writes (`+0x22`, `+0x23`, `+0x31`, `+0x34` on) are zero in
/// both. Not covered: a non-zero stale residue (the port's record has no input for it), so the function is open for that part.
#[test]
fn fn_00671cb0_proj_base_record_matches_the_exe_bit_for_bit() {
    use mercs2_combat::components::RuntimeWeapon;
    use mercs2_combat::inventory::WeaponListener;
    let v = load(include_str!("fn_vectors/00671cb0.vec"), "0x00671cb0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (77, 0));
    for c in ok {
        let row = &c.inputs[1];
        assert_eq!(row.len(), 0x20, "case {}: the row is 0x20 bytes", c.index);
        let special = u32::from(row[4]);
        let clip = u16::from_le_bytes([row[0x1C], row[0x1D]]);
        let w: RuntimeWeapon = WeaponListener::ProjectileBase { special_case_type: special, clip_size: clip }.record();
        let mut port = [0u8; 0x40];
        for (i, f) in w.aim_target.iter().enumerate() {
            port[4 * i..4 * i + 4].copy_from_slice(&f.to_le_bytes());
        }
        for (i, f) in w.aim_dir.iter().enumerate() {
            port[0x0C + 4 * i..0x0C + 4 * i + 4].copy_from_slice(&f.to_le_bytes());
        }
        port[0x18..0x1C].copy_from_slice(&w.owner.to_le_bytes());
        port[0x1C..0x20].copy_from_slice(&w.player.to_le_bytes());
        port[0x20..0x24].copy_from_slice(&w.last_round.to_le_bytes());
        port[0x24..0x26].copy_from_slice(&w.reserve.to_le_bytes());
        port[0x26] = w.flags;
        port[0x28..0x2C].copy_from_slice(&w.parent.to_le_bytes());
        port[0x2C..0x30].copy_from_slice(&w.fire_delay.to_le_bytes());
        port[0x30..0x32].copy_from_slice(&w.clip.to_le_bytes());
        port[0x32] = w.state;
        assert_eq!(c.outputs[0].as_slice(), &port[..], "case {}: special {special} clip {clip}", c.index);
    }
}

/// `FUN_00519250` (cdecl, `eax` = the RuntimeWeaponProjectile row, ret 0): the default-built row. The spec is
/// `tests/fn_vectors/00519250.yaml`; its row starts as zero. The port's item is `RuntimeWeaponProjectile::default`. PART
/// ONLY: this test compares the words the port's struct holds, `+0x04` (the handle key, 0) and `+0x30..+0x58` (the zero
/// fields, with the flags word's stale bits zero). The vtable at `+0x00` is pinned to the exe's constant, not compared with
/// the port (the port has no vtable). Not compared, and not in the port's default: the counter-derived handle words at `+0x08`, `+0x18` and `+0x28` (`[0x00DF9CC0]`, `[0x017BC810]`, `[0x017BC6D0]` minus
/// 1), the scatter container handle at `+0x10` (`0x017BC7C8`, where the port has `scatter: None`) and the container at
/// `+0x20` (`0x017BC688`). The function is open for those words.
#[test]
fn fn_00519250_row_default_matches_the_exe_in_the_ported_fields() {
    use mercs2_combat::components::RuntimeWeaponProjectile;
    let v = load(include_str!("fn_vectors/00519250.vec"), "0x00519250");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (1, 0));
    let w = RuntimeWeaponProjectile::default();
    let mut port = [0u8; 0x60];
    port[0x04..0x08].copy_from_slice(&w.handle.to_le_bytes());
    port[0x30..0x34].copy_from_slice(&w.ammo_template.to_le_bytes());
    port[0x34..0x38].copy_from_slice(&w.hard_point.to_le_bytes());
    port[0x3C..0x40].copy_from_slice(&w.interval.to_le_bytes());
    port[0x40..0x44].copy_from_slice(&w.cone_player.to_le_bytes());
    port[0x44..0x48].copy_from_slice(&w.cone_ai.to_le_bytes());
    port[0x48..0x4C].copy_from_slice(&w.scatter_cur.to_le_bytes());
    port[0x4C..0x50].copy_from_slice(&w.magazine.to_le_bytes());
    port[0x50..0x52].copy_from_slice(&w.flags.to_le_bytes());
    port[0x52] = w.rounds_this_hold;
    port[0x53] = w.tracer_round;
    port[0x54] = w.bullets_per_shot;
    port[0x55] = w.barrel_cycle;
    port[0x56] = w.barrel_count;
    port[0x57] = w.first_magazine;
    let exe = &ok[0].outputs[0];
    assert_eq!(exe.len(), 0x60, "the row is 0x60 bytes");
    assert_eq!(&exe[0x04..0x08], &port[0x04..0x08], "the handle key at +0x04");
    assert_eq!(&exe[0x30..0x58], &port[0x30..0x58], "the fields +0x30..+0x58");
    // The port has no vtable: this pins the exe's own fixed word at +0x00 (`MOV dword ptr [EAX],0xDF9C90`, 0x00519252), so
    // the vectors' first output byte is checked too. It compares the exe with the exe's constant, not with the port.
    assert_eq!(&exe[0x00..0x04], &0x00DF_9C90u32.to_le_bytes(), "the vtable the exe writes at +0x00");
}

/// `FUN_004D5880` (cdecl with four stack floats, `ret 0x10`; `eax` = the node, `esi` = the 12-byte record): a part's health
/// record. The spec is `tests/fn_vectors/004d5880.yaml`; `floor` runs from the memory dump (`msvcr80.dll`). The port's item is
/// `PartHealth::new(node, health, pass, threshold)`. The exe's second health argument is never read (it is overwritten with
/// the clamped first), so the port's one-health signature is the whole function; three cases give a different second
/// health to show it. PART: the NaN health, pass and threshold rows end `left` at the import
/// `KERNEL32.dll!GetModuleHandleA` (floor's NaN error path has no model): they are not compared, and the test asserts they
/// are exactly those three rows, so nothing is skipped silently. The record's bytes `+0x0A`/`+0x0B` are not written by the
/// exe and are not compared.
#[test]
fn fn_004d5880_part_health_matches_the_exe_bit_for_bit() {
    use mercs2_combat::damage::PartHealth;
    use mercs2_formats::fn_vectors::End;
    let v = load(include_str!("fn_vectors/004d5880.vec"), "0x004d5880");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (30, 3), "the rows that ran and the three NaN rows that end left at GetModuleHandleA");
    let left: Vec<u32> = v.cases.iter().filter(|c| c.end != End::Returned).map(|c| c.index).collect();
    assert_eq!(left, vec![11u32, 17, 24], "the rows left at the import are the NaN health, pass and threshold rows");
    for c in ok {
        let node = c.input_u32(0);
        let health = c.input_f32(2);
        // The exe never reads its second health (0x004D58B7..0x004D58C8 overwrite that slot with the clamped first), so the
        // last three cases give a different one and the one-health item must still agree.
        let pass = c.input_f32(4);
        let threshold = c.input_f32(5);
        let p = PartHealth::new(node, health, pass, threshold);
        let exe = &c.outputs[0];
        assert_eq!(exe.len(), 12, "case {}: the record is 12 bytes", c.index);
        let got = [
            u32::from_le_bytes([exe[0], exe[1], exe[2], exe[3]]),
            u32::from(u16::from_le_bytes([exe[4], exe[5]])),
            u32::from(u16::from_le_bytes([exe[6], exe[7]])),
            u32::from(exe[8]),
            u32::from(exe[9]),
        ];
        let port = [p.node, u32::from(p.max), u32::from(p.cur), u32::from(p.pass), u32::from(p.threshold)];
        assert_eq!(got, port, "case {}: node {node:#x} health {health:?} pass {pass:?} threshold {threshold:?}", c.index);
    }
}
