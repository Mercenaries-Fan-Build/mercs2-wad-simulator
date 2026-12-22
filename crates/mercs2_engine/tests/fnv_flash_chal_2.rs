//! The `flash_chal_2` functions of `mercs2_engine::pg_scaleform` (Pandemic's PgScaleform renderer), against the exe's own
//! bytes: each test reads the vectors file `mercs2_probe fn-vectors` wrote for the function's spec
//! (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine code run in the emulator on the spec's cases), feeds
//! the same inputs to the port's own item, and compares every captured output bit for bit.
//!
//! Regenerate a file with `bash handoff/parity/lanes/evidence/flash_chal_2/run.sh <va>`.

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

    /// The little-endian words of a byte slice.
    pub fn words(b: &[u8]) -> Vec<u32> {
        b.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
    }

    /// The bytes of a word slice.
    pub fn bytes(w: &[u32]) -> Vec<u8> {
        w.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    /// An invalid operation gives `0xFFC00000` on any x86 processor; the arm64 machine the tests run on gives `0x7FC00000`
    /// for the same Rust (BRIEF_LANE, "this machine is not an x86"). Those two exact values compare equal; nothing else does.
    pub fn same_f32_bits(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

use mercs2_engine::pg_scaleform::{
    release_held, CommandStream, Element, HeldSlot, PgScaleform, StateRecord, ELEMENT_BASE, ELEMENT_COUNT, ELEMENT_SIZE,
};
use support::{bytes, load, returned, same_f32_bits, words};

/// `0x4B0B60` without the ten elements `0x40B500` builds: 1 row; the first `0x60` bytes of the record (the bump allocator
/// starts zeroed, so the three unwritten words stay zero) and the array constructor stub's arguments (`+0x60`, `0x1C`, `10`,
/// `0x40B500`).
#[test]
fn fn_004b0b60_state_record_without_elements() {
    let v = load(include_str!("fn_vectors/004b0b60.vec"), "0x004b0b60");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (1, 0));
    for c in ok {
        let mut r = StateRecord::default();
        r.construct();
        assert_eq!(bytes(&r.words), c.outputs[1], "case {} record", c.index);
        let calls = words(&c.outputs[2]);
        let record = c.output_u32(0);
        assert_eq!(calls[0], 1);
        assert_eq!(&calls[3..7], &[record + 0x60, 0x1C, 10, 0x40B500], "case {} array constructor arguments", c.index);
    }
}

/// `0x4AFC60`, both vectors files (an object held: 2 rows, the slot empty: 2 rows): the slot after the call is compared whole
/// and the vtable stub's calls (how many, `this`, the flag) word for word.
#[test]
fn fn_004afc60_release_held() {
    for (text, held_rows) in [
        (include_str!("fn_vectors/004afc60.vec"), true),
        (include_str!("fn_vectors/004afc60_null.vec"), false),
    ] {
        let v = load(text, "0x004afc60");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (2, 0));
        for c in ok {
            let before = words(&c.inputs[0]);
            let mut slot = HeldSlot { word0: before[0], held: before[1] };
            let mut seen: Vec<(u32, u32)> = Vec::new();
            release_held(&mut slot, &mut |o, f| seen.push((o, f)));
            assert_eq!(bytes(&[slot.word0, slot.held]), c.outputs[0], "case {} slot", c.index);
            let calls = words(&c.outputs[1]);
            assert_eq!(calls[0] as usize, seen.len(), "case {} number of calls", c.index);
            assert_eq!(held_rows, !seen.is_empty());
            if let Some((o, f)) = seen.first() {
                assert_eq!((calls[3], calls[4]), (*o, *f), "case {} call arguments", c.index);
            }
        }
    }
}

/// `0x4AD650`: the element constructor. 24 rows; the whole 0x1B0-byte element block is compared (the words at `+0x1A0` and
/// `+0x1A2` written, every other byte left as the input's `0xCD` fill), and the recording stub of `0x84E180` was entered once.
#[test]
fn fn_004ad650_element_construct_without_record_initialiser() {
    let v = load(include_str!("fn_vectors/004ad650.vec"), "0x004ad650");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (24, 0));
    for c in ok {
        let blend = u16::from_le_bytes([c.inputs[1][0], c.inputs[1][1]]);
        let mut e = Element::default();
        e.construct(blend);
        let mut block = c.inputs[0].clone();
        block[0x1A0..0x1A2].copy_from_slice(&e.mask.to_le_bytes());
        block[0x1A2..0x1A4].copy_from_slice(&e.blend.to_le_bytes());
        assert_eq!(block, c.outputs[1], "case {} element", c.index);
        assert_eq!(words(&c.outputs[2])[0], 1, "case {} calls of 0x84E180", c.index);
    }
}

/// `0x4AD540`: the base constructor, 5 rows (both magic words, one of them, neither, all ones). Window 0 (`+0..+0x30`) and
/// window 1 (`+0x6C030..+0x6C058`) are compared whole, the array constructor stub's call (`+0x30`, `0x1B0`, `0x400`,
/// `0x4AD650`) word for word, and `eax`.
#[test]
fn fn_004ad540_construct_base() {
    let v = load(include_str!("fn_vectors/004ad540.vec"), "0x004ad540");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (5, 0));
    for c in ok {
        let object = c.input_u32(0);
        // the input fields are the words at +4 and +8; +0xC is overwritten by the exe before it is read
        let w0 = words(&c.inputs[1]);
        let mut g = PgScaleform { ident: [w0[0], w0[1], 0], ..Default::default() };
        g.construct_base(object, 0x1234);
        let got0 = [
            g.vtable, g.ident[0], g.ident[1], g.ident[2], g.buffer_index, g.element_counts[0], g.element_counts[1],
            g.tail_words[0], g.tail_words[1], g.tail_words[2], g.tail_words[3],
        ];
        // +0x2C is not written by the exe (a dump byte), so only the first eleven words are compared
        assert_eq!(bytes(&got0), c.outputs[1][..44], "case {} window 0", c.index);
        let mut want1 = g.list_block.to_vec();
        want1.extend_from_slice(&g.viewport);
        assert_eq!(bytes(&want1), c.outputs[2], "case {} window 1", c.index);
        assert_eq!(c.output_u32(0), object, "case {} eax", c.index);
        let calls = words(&c.outputs[3]);
        assert_eq!(calls[0], 1, "case {} number of calls", c.index);
        assert_eq!(calls[1], 0, "case {} stub", c.index);
        assert_eq!(&calls[3..7], &[object + ELEMENT_BASE as u32, ELEMENT_SIZE as u32, ELEMENT_COUNT as u32, 0x4AD650], "case {} array constructor arguments", c.index);
        assert_eq!(g.elements.len(), ELEMENT_COUNT);
        assert!(g.elements.iter().all(|e| e.mask == 0xFFFF && e.blend == 0x1234));
    }
}

/// `0x4AEE50`: push two type-3 commands over a scaled data block. Every returned row compares the data block (0x100 bytes),
/// the command buffer (0x100 bytes), the data offset and the command word count.
#[test]
fn fn_004aee50_push_scaled_pair() {
    let v = load(include_str!("fn_vectors/004aee50.vec"), "0x004aee50");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (173, 0));
    for c in ok {
        let src = words(&c.inputs[0]);
        let mut s = [0u32; 8];
        s.copy_from_slice(&src[..8]);
        let mut data = words(&c.inputs[1]);
        let mut cmds = words(&c.inputs[2]);
        let mut st = CommandStream {
            data_offset: c.input_u32(3),
            data_ptr: c.input_u32(4),
            command_words: c.input_u32(6),
            first_count: c.input_u32(7),
            first_tag: c.input_u32(8),
            second_count: c.input_u32(9),
            second_tag: c.input_u32(10),
        };
        st.push_scaled_pair(&s, &mut data, &mut cmds);
        let want_data = words(&c.outputs[0]);
        let want_cmds = words(&c.outputs[1]);
        for (i, (g, w)) in data.iter().zip(&want_data).enumerate() {
            // the four words the port multiplies: the second half of the block just written
            let block = (st.data_offset / 4) as usize - 8;
            let product = (block + 4..block + 8).contains(&i);
            let ok = if product { same_f32_bits(*w, *g) } else { g == w };
            assert!(ok, "case {} data word {i}: exe {w:#x} port {g:#x}", c.index);
        }
        assert_eq!(cmds, want_cmds, "case {} commands", c.index);
        assert_eq!(st.data_offset, c.output_u32(2), "case {} data offset", c.index);
        assert_eq!(st.command_words, c.output_u32(3), "case {} command words", c.index);
    }
}
