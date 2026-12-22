//! Job `destr_decal_02`: the destruction command `0x03E481C0`'s handler `FUN_004D34D0`, run by `mercs2_probe fn-vectors` on the
//! memory dump's heap (`tests/fn_vectors/004d34d0.vec`) against `mercs2_destruction::message_collected`.

use mercs2_destruction::{message_collected, ObjectParts, PartMessage};
use mercs2_formats::fn_vectors::End;

mod support {
    use mercs2_formats::fn_vectors::Vectors;

    /// The exe image the vectors were run on: the `image_sha256` header of the vectors file.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check that its header names this function and this image.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("the vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        v
    }

    pub fn word(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes(b[o..o + 4].try_into().expect("four bytes"))
    }
}

use support::word;

/// What the exe's walk finds for `(owner, entry)` in the dump the vectors ran on: `(the object's word, the index of the
/// object's node table among the vectors' captures)`. Every other pair is not found (a row-less owner, an entry the owner's
/// rows do not hold, or an object the set does not hold).
const FOUND: [((u32, u32), (u32, usize)); 5] = [
    ((0x0012_2502, 0xDCD8_DA86), (0x4004_9385, 0)),
    ((0x000F_B01E, 0x1992_50EA), (0x4004_91EB, 1)),
    ((0x000F_B01E, 0xB9A0_C454), (0x4004_91E5, 2)),
    ((0x4004_9E7C, 0x0337_A96D), (0x4004_9E7D, 3)),
    ((0x4004_9E7C, 0xDF0C_7B6A), (0x4004_9E7E, 4)),
];

/// Compared: the port item against the exe on the part-message half. NOT tested: the lookup half. `FOUND` is the exe's own answer
/// for the dump's five (owner, entry) pairs (the object word it is checked against in the record's `+0`), and the node tables are
/// read from the exe's captured memory (raw count word at `+0x588`, 12-byte rows): the port's `RuntimeNodeHealth` rows live in
/// `mercs2_combat`, which this crate cannot depend on, so the test cannot build them from the port's own type.
/// Raw counts with bits above `0x7F` (0x181, 0x83, 0x85, 0x80, 0xFF) reach the item's `& 0x7F`.
///
/// `FUN_004D34D0(ctx, guid)`. Inputs: the interpreter stack `ctx`, the owner `guid`, the collected list `[0x1175CE4]` /
/// `0xED2260`. The link relation and the object set are the dump's; the five node tables `FOUND` names are captured after the
/// run (the function writes none of them). Compared with the item's answer: the queue's count, its 0x600 bytes of records, the
/// emptied list, and the node the last push leaves on the stack. The stack's top (one lower) is worked out by this test: the
/// item takes the popped word as an argument and has no stack. Not compared: the cursor's free-list bookkeeping
/// (`[0xEDBAC0]`, the node's refcount, `[0xDF915C]`), which the port's walk replaces, and `0x004D51E0`'s group byte and
/// per-bit counters.
fn check(text: &str) {
    let v = support::load(text, "0x004d34d0");
    assert!(!v.cases.is_empty());
    let mut messages_seen = 0;
    for c in &v.cases {
        assert_eq!(c.end, End::Returned, "case {}", c.index);
        let (ctx, guid) = (&c.inputs[1], c.input_u32(2));
        let (count, list) = (word(&c.inputs[4], 0) as i32, &c.inputs[5]);
        assert!(count <= (list.len() / 4) as i32, "case {}: list count {count} is past the entries the case holds", c.index);
        let top = word(ctx, 4) as usize;
        let popped = word(ctx, 8 + 4 * (top - 1));
        let mut collected: Vec<u32> = (0..count.max(0) as usize).map(|i| word(list, 4 * i)).collect();
        // The object's raw count word and every 12-byte row the capture holds, unmasked: the port item masks.
        let parts_of = |object: u32, k: usize| {
            let table = &c.outputs[5 + k];
            let rows = (0..table.len() / 12).map(|i| [word(table, 12 * i), word(table, 12 * i + 4), word(table, 12 * i + 8)]).collect();
            ObjectParts { object, count_word: word(table, 0x588), rows }
        };
        let got = message_collected(&mut collected, popped, |entry| {
            FOUND.iter().find(|f| f.0 == (guid, entry)).map(|&(_, (object, k))| parts_of(object, k))
        });
        messages_seen += got.len();

        // The stack: the top is one lower; the last push leaves the part's node above it.
        let mut stack = ctx.clone();
        stack[4..8].copy_from_slice(&((top - 1) as u32).to_le_bytes());
        if let Some(last) = got.last() {
            let at = 8 + 4 * top;
            stack[at..at + 4].copy_from_slice(&last.node.to_le_bytes());
        }
        assert_eq!(c.outputs[0], stack, "case {} ctx", c.index);

        // The queue: the records in order, every other byte as the poked empty queue left it.
        assert_eq!(word(&c.outputs[1], 0) as usize, got.len(), "case {} queue count", c.index);
        let mut records = vec![0u8; c.outputs[2].len()];
        for (i, m) in got.iter().enumerate() {
            let PartMessage { object, node, word } = *m;
            for (j, w) in [object, node, word].into_iter().enumerate() {
                records[12 * i + 4 * j..12 * i + 4 * j + 4].copy_from_slice(&w.to_le_bytes());
            }
        }
        assert_eq!(c.outputs[2], records, "case {} records", c.index);
        assert_eq!(word(&c.outputs[3], 0), 0, "case {} list count", c.index);
        assert!(collected.is_empty(), "case {} the port's list", c.index);
    }
    assert!(messages_seen > 0);
}

/// The set's flag word `[0x17BEFD0]` as the dump holds it (bit 3 set).
#[test]
fn fn_004d34d0_message_collected() {
    check(include_str!("fn_vectors/004d34d0.vec"));
}

/// The same cases with bit 3 clear: a key the set does not hold takes the exe's fallback, and the dump's rows find no object
/// there, so the port's answer for it is the same `None`.
#[test]
fn fn_004d34d0_noflag_message_collected() {
    check(include_str!("fn_vectors/004d34d0_noflag.vec"));
}
