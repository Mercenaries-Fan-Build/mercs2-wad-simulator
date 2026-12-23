//! `0x875530`, reader slot 6, against the exe's bytes: [`mercs2_engine::wad::row_block`].

use mercs2_engine::wad;
use mercs2_formats::ffcs::AsetEntry;
use mercs2_formats::fn_vectors::{End, Vectors};

/// Inputs: the reader (the cached row index at `+0x57C`), key, block, priority, vtable, two 16-byte records, the
/// thread block; output eax, whose `al` is the answer (bits 8-31 are an address).
#[test]
fn fn_00875530_row_names_block() {
    let v = Vectors::parse(include_str!("fn_vectors/00875530.vec")).expect("vectors parse");
    let word = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().expect("a word"));
    assert_eq!(v.cases.len(), 21);
    let mut yes = 0;
    for c in &v.cases {
        assert_eq!(c.end, End::Returned, "case {}", c.index);
        let at = word(&c.inputs[0], 0x57C) as usize * 16;
        assert!(at < 32, "case {}: the spec bounds the row index to 0..=1", c.index);
        let rec = &c.inputs[5];
        let row = AsetEntry {
            asset_hash: word(rec, at),
            secondary_ref: word(rec, at + 4),
            packed_block_ref: word(rec, at + 8),
            type_id: word(rec, at + 12),
        };
        let block = c.input_u32(2);
        let priority = c.input_u32(3) as usize;
        assert!(priority <= 3, "case {}: the spec bounds the priority", c.index);
        let port = u32::from(u32::from(wad::row_block(&row, priority)) == block);
        assert_eq!(port, c.output_u32(0) & 0xFF, "case {}", c.index);
        yes += port;
    }
    assert!(yes > 0 && yes < 21, "both answers are asked for");
}
