//! The job w_hibcells' exe functions against the exe's own bytes: each test reads the vectors file that `mercs2_probe
//! fn-vectors` wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine code run in the
//! emulator on the spec's cases), feeds the same inputs to the port's own item that does the function's work, and compares
//! every captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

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

    /// The little-endian word at byte `off` of a captured block.
    pub fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    /// The little-endian half word at byte `off` of a captured block.
    pub fn half_at(block: &[u8], off: usize) -> u16 {
        u16::from_le_bytes(block[off..off + 2].try_into().expect("a half word is 2 bytes"))
    }
}

use mercs2_core::hibernation::{any_nan, GridEntry, Quantized, HibernationGrid, HibernationScale, Registration, GRID_ORIGIN};

/// One walked slot of the exe's blocks: which block and slot of the spec's buffers it is, and the key the exe holds there.
struct Slot {
    block: usize,
    j: usize,
    key: u32,
}

/// `0x00517710` (`FUN_00517710`, 731 bytes), the radius walk. The spec holds a grid of two cells (`g_grid`: columns `dim`
/// and rows `nrows`), cell 0 chained to an overflow block, each block with up to four entries; a four-row
/// `HibernationControl` container (`tbl`, `rowbuf`); and the scale words the walk reads. The port's item is
/// [`HibernationGrid::rescale`]: the test registers the same entries in a grid (cell by cell, in chain order, each under
/// its ordinal as key), asks it to rescale with the scale words of the case, and answers its distance question the way the
/// exe's container does: the key's own row when the container holds one (a size of 0 holds none), else none (the template
/// stub the spec places at `0x6654B0` answers 0). Every word of both captured blocks is compared: the radius word's low
/// 14 bits against the port's `r14`, every other bit against the input.
#[test]
fn fn_00517710_radius_walk() {
    check_radius_walk(include_str!("fn_vectors/00517710.vec"), None);
}

/// `0x00517710` again with the template stub answering key `0x101` (`00517710_tpl.yaml`): a key without its own row takes the
/// row of its template when the container's flags bit 3 is clear and its size is not 0; the closure answers the same way.
#[test]
fn fn_00517710_radius_walk_with_a_template() {
    check_radius_walk(include_str!("fn_vectors/00517710_tpl.vec"), Some(0x101));
}

fn check_radius_walk(text: &str, template: Option<u32>) {
    let v = support::load(text, "0x00517710");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let (mut compared, mut changed) = (0usize, 0usize);
    for c in ok {
        let (g_grid, g_scale, g_invk, g_rs, g_cont) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3], &c.inputs[5]);
        let (tbl, rowbuf) = (&c.inputs[6], &c.inputs[8]);
        let blocks_in = [&c.inputs[9][..0x1F0], &c.inputs[9][0x1F0..], &c.inputs[10][..]];
        let blocks_out = [&c.outputs[0][..0x1F0], &c.outputs[0][0x1F0..], &c.outputs[1][..]];
        assert_eq!(support::word_at(g_rs, 0), mercs2_core::hibernation::RECORD_RADIUS_SCALE.to_bits(), "the static scale word, case {}", c.index);
        let dim = i32::from(support::half_at(g_grid, 6) as i16);
        let nrows = i32::from(support::half_at(g_grid, 8) as i16);
        let cells = (dim * nrows).clamp(0, 2) as usize;
        let scale = HibernationScale {
            k: 1.0,
            inv_k: f32::from_bits(support::word_at(g_invk, 0)),
            radius_factor: f32::from_bits(support::word_at(g_scale, 4)),
            min_distance: f32::from_bits(support::word_at(g_scale, 0)),
        };
        // The slots the exe walks: cell 0's head and, by its next word, the overflow block; cell 1's head.
        let mut chains: Vec<Vec<usize>> = vec![Vec::new(); cells];
        if cells > 0 {
            chains[0].push(0);
            if support::word_at(blocks_in[0], 0x1E8) != 0 {
                chains[0].push(2);
            }
        }
        if cells > 1 {
            chains[1].push(1);
        }
        let mut slots: Vec<Slot> = Vec::new();
        let mut grid = HibernationGrid::new(HibernationScale::single_player());
        let mut cell_slots: Vec<Vec<usize>> = vec![Vec::new(); cells];
        for (cell, chain) in chains.iter().enumerate() {
            for &block in chain {
                let cnt = i32::from(support::half_at(blocks_in[block], 0x1E4) as i16);
                for j in 0..cnt.clamp(0, 4) as usize {
                    let ordinal = slots.len() as u32;
                    let is_static = support::word_at(blocks_in[block], 0x1E0) >> j & 1 != 0;
                    slots.push(Slot { block, j, key: support::word_at(blocks_in[block], 4 * j) });
                    cell_slots[cell].push(ordinal as usize);
                    let at = [GRID_ORIGIN + (cell as f32) * 256.0 + 10.0, 0.0, GRID_ORIGIN + 10.0];
                    grid.insert(&Registration { key: ordinal, position: at, distance: 100, rings: [0; 3], base: 0, is_static }, false);
                }
            }
        }
        let before: Vec<Vec<_>> = (0..cells).map(|cell| grid.cell_entries(cell as i32).to_vec()).collect();
        let csize = support::word_at(g_cont, 0);
        let own_distance = |exe_key: u32| -> Option<u16> {
            if csize == 0 {
                return None;
            }
            (0..csize.min(4) as usize).find(|&s| support::word_at(tbl, 4 * s) == exe_key).map(|s| support::half_at(rowbuf, 16 * s))
        };
        let template_step = support::word_at(&c.inputs[4], 0) & 8 == 0;
        grid.rescale(scale, |ordinal| {
            let key = slots[ordinal as usize].key;
            own_distance(key).or_else(|| if template_step { template.and_then(own_distance) } else { None })
        });
        // The port's entries against the exe's low 14 bits.
        for (cell, ordinals) in cell_slots.iter().enumerate() {
            let now = grid.cell_entries(cell as i32);
            assert_eq!(now.len(), ordinals.len(), "cell {cell} keeps its entries, case {}", c.index);
            for (e, &o) in now.iter().zip(ordinals) {
                let s = &slots[o];
                let new_word = support::half_at(blocks_out[s.block], 0xA2 + 4 * s.j);
                assert_eq!(e.r14, new_word & 0x3FFF, "r14 of cell {cell} block {} slot {}, case {}", s.block, s.j, c.index);
                compared += 1;
                if new_word & 0x3FFF != support::half_at(blocks_in[s.block], 0xA2 + 4 * s.j) & 0x3FFF {
                    changed += 1;
                }
                let old = before[cell][ordinals.iter().position(|&x| x == o).expect("ordinal in its cell")];
                let mut same = *e;
                same.r14 = old.r14;
                assert_eq!(same, old, "the walk changes only r14, case {}", c.index);
            }
        }
        // Every byte of the exe's blocks: the radius words of the walked slots change in their low 14 bits only, nothing else changes.
        for b in 0..3 {
            for off in 0..0x1F0 {
                let walked_at = |extra: usize| slots.iter().any(|s| s.block == b && off == 0xA2 + 4 * s.j + extra);
                let (i, o) = (blocks_in[b][off], blocks_out[b][off]);
                if walked_at(0) {
                    // the low byte of r14: compared whole against the port's r14 above
                } else if walked_at(1) {
                    assert_eq!((i ^ o) & 0xC0, 0, "bits 14 and 15 of the word at +0xA2 keep their value, case {}", c.index);
                } else {
                    assert_eq!(i, o, "block {b} byte {off:#x} is not written, case {}", c.index);
                }
            }
        }
    }
    assert!(compared > 300, "the vectors walk many entries ({compared})");
    assert!(changed > 100, "the walk changes many radius words ({changed})");
}

/// What one slot of an exe block holds, as the grid entry the port keeps: key, state, rings, position word, `ylo`, `base` and
/// the static bit.
type SlotFields = (u32, u8, [u8; 3], u32, u8, u16, bool);

fn slot_fields(blk: &[u8], j: usize) -> SlotFields {
    (
        support::word_at(blk, 4 * j),
        blk[0x80 + j],
        [blk[0x140 + 3 * j], blk[0x141 + 3 * j], blk[0x142 + 3 * j]],
        support::word_at(blk, 0xA0 + 4 * j),
        blk[0x120 + j],
        support::half_at(blk, 0x1A0 + 2 * j),
        support::word_at(blk, 0x1E0) >> j & 1 != 0,
    )
}

/// The slots of the chain that starts at block 0 of the spec's three-block pool, in chain order.
fn chain_slots(pool: &[u8]) -> Vec<SlotFields> {
    let mut out = Vec::new();
    let mut b = Some(0usize);
    while let Some(i) = b {
        let blk = &pool[i * 0x1F0..(i + 1) * 0x1F0];
        let cnt = i32::from(support::half_at(blk, 0x1E4) as i16);
        out.extend((0..cnt.clamp(0, 4) as usize).map(|j| slot_fields(blk, j)));
        b = match (support::word_at(blk, 0x1E8) != 0, i) {
            (true, 0) => Some(1),
            (true, 1) => Some(2),
            _ => None,
        };
    }
    out
}

/// `0x00517EC0` (`FUN_00517ec0`, 458 bytes), the slot removal under `HibernationGrid::remove` and `::moved`: the last
/// entry of the cell's last block moves into the removed slot of the entity's block. The spec holds a cell of up to three
/// blocks and the container the moved entry's row comes from. The port keeps a cell's entries in a `Vec` in the chain's
/// order, and removes with `swap_remove`: the test registers the chain's slots in order (each under its ordinal as key),
/// removes the entry of the exe's slot with [`HibernationGrid::remove`], and compares the order of what is left (every
/// slot field, read from the exe's input through the ordinals) with the chain the exe leaves. The exe returns the removed
/// slot's state byte in `eax` (stored at `0x517F2B`, read back at `0x518088` after the `pop edi`): the test compares it
/// with that slot's input byte. The port's grid takes no arbitrary state byte through its public items, so on the port's
/// side `remove` is checked only to answer the state the entry holds (0, as registered), not the row's byte. Not compared,
/// because the port holds nothing of it: the free of an emptied block, the moved entry's SceneObject block word, the
/// entity's `0xFFF` mark and the free stack. Rows where the key is not among the entity's block's entries (the exe then
/// takes slot `count`, and writes) are not compared at all: the port's `remove` has no such input.
#[test]
fn fn_00517ec0_slot_removal_order() {
    let text = include_str!("fn_vectors/00517ec0.vec");
    let v = support::load(text, "0x00517ec0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let (mut removed_rows, mut moved_rows, mut skipped) = (0usize, 0usize, 0usize);
    for c in ok {
        let (key, out3_in, pool_in, ent) = (support::word_at(&c.inputs[0], 0), &c.inputs[1], &c.inputs[13], &c.inputs[2]);
        let (out3_out, pool_out) = (&c.outputs[1], &c.outputs[2]);
        let e_block = usize::from(support::half_at(ent, 0x18) & 0xFFF);
        let eb = &pool_in[e_block * 0x1F0..(e_block + 1) * 0x1F0];
        let ecnt = i32::from(support::half_at(eb, 0x1E4) as i16);
        let Some(j) = (0..ecnt.clamp(0, 4) as usize).find(|&j| support::word_at(eb, 4 * j) == key) else {
            skipped += 1;
            continue;
        };
        // The port: one cell, the chain's slots in order; the exe's slot is the ordinal of block e_block, slot j.
        let before = chain_slots(pool_in);
        let mut before_in_blocks = Vec::new();
        let mut b = Some(0usize);
        while let Some(i) = b {
            let cnt = i32::from(support::half_at(&pool_in[i * 0x1F0..], 0x1E4) as i16);
            before_in_blocks.extend((0..cnt.clamp(0, 4) as usize).map(|s| (i, s)));
            b = match (support::word_at(&pool_in[i * 0x1F0..], 0x1E8) != 0, i) {
                (true, 0) => Some(1),
                (true, 1) => Some(2),
                _ => None,
            };
        }
        let victim = before_in_blocks.iter().position(|&(i, s)| i == e_block && s == j).expect("the entity's block is in the chain");
        let mut grid = HibernationGrid::new(HibernationScale::single_player());
        for (ordinal, f) in before.iter().enumerate() {
            let at = [GRID_ORIGIN + 10.0, 0.0, GRID_ORIGIN + 10.0];
            grid.insert(&Registration { key: ordinal as u32, position: at, distance: 100, rings: f.2, base: f.5, is_static: f.6 }, false);
        }
        assert_eq!(support::word_at(&c.outputs[0], 0), u32::from(before[victim].1), "eax is the removed slot's state, case {}", c.index);
        let held = grid.entry(victim as u32).map(|e| e.state);
        assert!(held.is_some(), "the victim is registered, case {}", c.index);
        assert_eq!(grid.remove(victim as u32), held, "remove answers the removed entry's state, case {}", c.index);
        let after_port: Vec<SlotFields> = grid
            .cell_entries(0)
            .iter()
            .map(|e| {
                assert_eq!(e.rings, before[e.key as usize].2, "rings travel with the entry, case {}", c.index);
                before[e.key as usize]
            })
            .collect();
        let after_exe = chain_slots(pool_out);
        assert_eq!(after_port, after_exe, "the chain after removing slot {j} of block {e_block}, case {}", c.index);
        if !out3_in.is_empty() {
            assert_eq!(out3_out[..], before[victim].2[..], "the removed entry's rings are copied out, case {}", c.index);
        }
        removed_rows += 1;
        if victim + 1 != before.len() {
            moved_rows += 1;
        }
    }
    assert_eq!((removed_rows, moved_rows, skipped), (30, 24, 29),"rows compared (removed, of them with a move) and not compared (not found)");
}

/// `0x005187B0` (`FUN_005187b0`, 114 bytes), whether any of four floats is a NaN (`esi` points at them; the C runtime's
/// `_isnan` runs from the dump as the code the game ran). The port's item is [`any_nan`]; the exe answers in `al`, which the
/// test compares as a bool against the port's.
#[test]
fn fn_005187b0_any_nan() {
    let text = include_str!("fn_vectors/005187b0.vec");
    let v = support::load(text, "0x005187b0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let (mut nan_rows, mut plain_rows) = (0usize, 0usize);
    for c in ok {
        let q = [0, 1, 2, 3].map(|i| f32::from_bits(support::word_at(&c.inputs[0], 4 * i)));
        let exe = c.outputs[0][0];
        assert!(exe <= 1, "the exe answers 0 or 1 in al, case {}", c.index);
        assert_eq!(any_nan(q), exe == 1, "any NaN among {q:?}, case {}", c.index);
        if exe == 1 {
            nan_rows += 1;
        } else {
            plain_rows += 1;
        }
    }
    assert!(nan_rows >= 4 && plain_rows >= 4, "both answers occur ({nan_rows}, {plain_rows})");
}

/// `0x005180A0` (`FUN_005180a0`, 116 bytes), the slot rewrite under `HibernationGrid::moved`. The spec gives one 0x1F0-byte
/// block (four entries) and the arguments the caller pushes: the position word, `ylo`, `base` and the static byte. The port's
/// item is [`GridEntry::rewrite`] (what `moved`'s same-cell arm calls). For a key found in the block, the test decodes the
/// block's slot into the port's [`GridEntry`], rewrites it with the decoded arguments, writes the entry back into a copy of
/// the input block (position word, `ylo`, `base`, static bit) and compares that copy with the exe's whole output block. For a
/// key the block does not hold the exe writes slot `count`, past the entries, which the port has no counterpart of: those rows
/// compare that every byte outside that slot is unchanged.
#[test]
fn fn_005180a0_slot_rewrite() {
    let text = include_str!("fn_vectors/005180a0.vec");
    let v = support::load(text, "0x005180a0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let (mut found, mut missing) = (0usize, 0usize);
    for c in ok {
        let (key, qptr, ylo, base, flag, blk) = (support::word_at(&c.inputs[1], 0), &c.inputs[2], support::word_at(&c.inputs[3], 0), support::word_at(&c.inputs[4], 0), support::word_at(&c.inputs[5], 0), &c.inputs[7]);
        assert_eq!(c.outputs[1], c.inputs[0], "the entity row is not written, case {}", c.index);
        let cnt = i32::from(support::half_at(blk, 0x1E4) as i16);
        let slot = (0..cnt.clamp(0, 4) as usize).find(|&j| support::word_at(blk, 4 * j) == key);
        let out = &c.outputs[0];
        let Some(j) = slot else {
            missing += 1;
            let s = cnt.max(0) as usize;
            for off in 0..0x1F0 {
                let in_slot = (4 * s..4 * s + 4).contains(&off) || (0xA0 + 4 * s..0xA4 + 4 * s).contains(&off) || off == 0x120 + s || (0x1A0 + 2 * s..0x1A2 + 2 * s).contains(&off);
                let mask_byte = off == 0x1E0 + s / 8;
                if !in_slot && !mask_byte {
                    assert_eq!(out[off], blk[off], "byte {off:#x} of the block is not written, case {}", c.index);
                }
            }
            continue;
        };
        found += 1;
        let w = support::word_at(blk, 0xA0 + 4 * j);
        let mut e = GridEntry {
            key,
            q: Quantized { cell: 7, bx: w as u8, bz: (w >> 8) as u8, ylo: blk[0x120 + j], yhi: (w >> 30) as u8 },
            r14: (w >> 16) as u16 & 0x3FFF,
            rings: [blk[0x140 + 3 * j], blk[0x141 + 3 * j], blk[0x142 + 3 * j]],
            base: support::half_at(blk, 0x1A0 + 2 * j),
            is_static: support::word_at(blk, 0x1E0) >> j & 1 != 0,
            state: blk[0x80 + j],
        };
        let n = support::word_at(qptr, 0);
        let q = Quantized { cell: 7, bx: n as u8, bz: (n >> 8) as u8, ylo: ylo as u8, yhi: (n >> 30) as u8 };
        e.rewrite(q, (n >> 16) as u16 & 0x3FFF, base as u16, flag as u8 != 0);
        let mut want = blk.clone();
        let pos = u32::from(e.q.bx) | u32::from(e.q.bz) << 8 | u32::from(e.r14 | u16::from(e.q.yhi) << 14) << 16;
        want[0xA0 + 4 * j..0xA4 + 4 * j].copy_from_slice(&pos.to_le_bytes());
        want[0x120 + j] = e.q.ylo;
        want[0x1A0 + 2 * j..0x1A2 + 2 * j].copy_from_slice(&e.base.to_le_bytes());
        let mask = support::word_at(blk, 0x1E0) & !(1 << j) | u32::from(e.is_static) << j;
        want[0x1E0..0x1E4].copy_from_slice(&mask.to_le_bytes());
        assert_eq!(*out, want, "the block after the rewrite of slot {j}, case {}", c.index);
        assert_eq!((e.key, e.rings, e.state, e.q.cell), (key, [blk[0x140 + 3 * j], blk[0x141 + 3 * j], blk[0x142 + 3 * j]], blk[0x80 + j], 7), "the rewrite keeps the key, rings and state, case {}", c.index);
    }
    assert!(found > 30 && missing > 5, "both arms are reached (found {found}, missing {missing})");
}
