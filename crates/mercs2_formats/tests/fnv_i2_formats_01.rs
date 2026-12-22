//! Harness vectors for the lane `i2_formats_01`: FaceFX archive array serializers of the exe (`0x72BEA0`),
//! read against the port's `facefx::parse_archive`. Each `.vec` beside `fn_vectors/` is the exe's output
//! for one function, written by `mercs2_probe fn-vectors` from the spec beside it.
//!
//! The harness's stream stub records the exe's reads (width in bytes, in order) and writes nothing back, so
//! the exe cannot be fed archive bytes. The test lays out an archive whose bone-weight section follows the
//! exe's recorded read widths and the exe's name-serializer calls, and requires the port to parse it whole
//! and give back the values placed in it. A difference in order, width or count fails the parse or the values.

use mercs2_formats::facefx::{parse_archive, read_animset};
use mercs2_formats::fn_vectors::{End, Vectors};

mod support {
    use mercs2_formats::fn_vectors::Vectors;

    /// The image the vectors were recorded from (`game-files/canonical/dumps/mercs2_unpacked.exe`).
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The harness's buffer placement (mercs2_probe `fn_vectors.rs`): each argument buffer takes the next
    /// address, starting at `HARNESS_POOL + 0x100`, and `next = (next + size + 0x100 + 0xF) & !0xF`.
    const HARNESS_POOL: u32 = 0x0E00_0000;

    pub fn harness_addresses(sizes: &[u32]) -> Vec<u32> {
        let mut next = HARNESS_POOL + 0x100;
        sizes
            .iter()
            .map(|&size| {
                let at = next;
                next = (next + size + 0x100 + 0xF) & !0xF;
                at
            })
            .collect()
    }

    pub fn u32_at(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
    }

    /// One call a recording stub received: the stub's name and its argument words.
    pub struct Call {
        pub stub: String,
        pub words: Vec<u32>,
    }

    /// Decode a `calls` output (`u32 count`, then per call `u32 stub index`, `u32 return address`, and per
    /// argument of that stub `u32 word` followed by the bytes it declared). The header's `# stub:` lines give
    /// each stub's index, name and argument layout.
    pub fn decode_calls(v: &Vectors, bytes: &[u8]) -> Vec<Call> {
        let mut stubs: Vec<(u32, String, Vec<u32>)> = Vec::new();
        for (k, line) in &v.header {
            if k != "stub" {
                continue;
            }
            let f: Vec<&str> = line.split(' ').collect();
            assert_eq!(f.len(), 4, "stub line {line:?}");
            let args = f[3].strip_prefix("args=").expect("args=").split(',').filter(|a| !a.is_empty());
            let sizes = args
                .map(|a| match a.split_once(':').expect("name:size").1 {
                    "word" => 0,
                    n => n.parse().expect("byte count"),
                })
                .collect();
            stubs.push((f[0].parse().expect("index"), f[1].to_string(), sizes));
        }
        let mut at = 0;
        let count = u32_at(bytes, at);
        at += 4;
        let mut out = Vec::new();
        for _ in 0..count {
            let index = u32_at(bytes, at);
            at += 8;
            let (_, name, sizes) = stubs.iter().find(|s| s.0 == index).expect("a declared stub");
            let mut words = Vec::new();
            for extra in sizes {
                words.push(u32_at(bytes, at));
                at += 4 + *extra as usize;
            }
            out.push(Call { stub: name.clone(), words });
        }
        assert_eq!(at, bytes.len(), "the calls output has bytes after its last call");
        out
    }

    /// Little-endian archive writer: the primitives the reader takes apart.
    #[derive(Default)]
    pub struct W(pub Vec<u8>);
    impl W {
        pub fn u16(&mut self, v: u16) -> &mut Self {
            self.0.extend(v.to_le_bytes());
            self
        }
        pub fn u32(&mut self, v: u32) -> &mut Self {
            self.0.extend(v.to_le_bytes());
            self
        }
        pub fn f32(&mut self, v: f32) -> &mut Self {
            self.u32(v.to_bits())
        }
        pub fn string(&mut self, s: &str) -> &mut Self {
            self.u16(1).u32(s.len() as u32);
            self.0.extend(s.as_bytes());
            self
        }
        pub fn name(&mut self, i: u32) -> &mut Self {
            self.u16(1).u32(i)
        }
        pub fn named(&mut self, i: u32) -> &mut Self {
            self.u16(0).u16(0).name(i)
        }
    }
}

use support::{decode_calls, harness_addresses, u32_at, W};

/// The weight placed in element `i`.
fn weight(i: usize) -> f32 {
    0.25 + i as f32
}

/// An anim set whose one anim (version 2, no curves) ends its bone-weight section as `section` lays it out.
/// The first three names are the set, its actor and the anim; `names` more follow for the bone names.
fn animset_with(section: &[u8], names: usize) -> Vec<u8> {
    let mut table = vec!["Set".to_string(), "NewActor".to_string(), "Hello".to_string()];
    table.extend((0..names).map(|i| format!("Bone{i}")));
    let mut w = W::default();
    w.0.extend(b"FACE");
    w.u32(mercs2_formats::facefx::SDK_VERSION).string("L").string("P").u32(1000).u16(0).u16(0).u32(table.len() as u32);
    for n in &table {
        w.u16(0).string(n);
    }
    w.u32(0);
    w.named(0).u16(0).name(1);
    w.named(0).u16(0).u16(0).u32(1);
    w.named(2).u16(2).u32(0);
    w.u16(0).u32(0);
    w.u16(0).u32(0);
    w.f32(0.1).f32(0.2);
    w.0.extend(section);
    w.string("").string("");
    w.0
}

/// An anim set whose one anim (version 6, one curve with no keys of its own) holds `keys` as its bulk key block,
/// all of them given to the curve by the per-curve count. `block` is the key block as the exe's word read lays it.
fn animset_with_key_block(block: &[u8]) -> Vec<u8> {
    let total = (block.len() / 16) as u32;
    let mut w = W::default();
    w.0.extend(b"FACE");
    w.u32(mercs2_formats::facefx::SDK_VERSION).string("L").string("P").u32(1000).u16(0).u16(0).u32(4);
    for n in ["Set", "NewActor", "Hello", "Jaw"] {
        w.u16(0).string(n);
    }
    w.u32(0);
    w.named(0).u16(0).name(1);
    w.named(0).u16(0).u16(0).u32(1);
    w.named(2).u16(6).u16(0).u32(1);
    w.named(3).u16(1).u32(0);
    w.u32(total);
    w.0.extend(block);
    if total != 0 {
        w.u16(0).u32(1).u32(total);
    }
    w.f32(0.1).f32(0.2);
    w.u16(0).u32(0);
    w.string("").string("").u32(u32::MAX);
    w.0
}

#[test]
fn fn_0072bca0_anim_key_block_word_read_follows_the_exes_read_width() {
    let text = include_str!("fn_vectors/0072bca0.vec");
    let v = Vectors::parse(text).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(v.header("image_sha256"), Some(support::IMAGE_SHA256));
    assert_eq!(v.header("function"), Some("0x0072bca0"));
    assert_eq!(v.cases.len(), 6);
    let mut compared = 0;
    for case in &v.cases {
        assert_eq!(case.end, End::Returned, "case {}", case.index);
        // `words` is edi: the caller (0x72B1BA / 0x72B1BC) passes the key count * 4.
        let words = case.input_u32(1) as usize;
        let calls = decode_calls(&v, &case.outputs[0]);
        assert_eq!(calls.len(), 1, "case {}: one underlying read", case.index);
        assert_eq!(calls[0].stub, "rd");
        let bytes = calls[0].words[2] as usize;
        assert_eq!(bytes, words * 4, "case {}: the read is words * 4 bytes", case.index);

        let floats: Vec<f32> = (0..bytes / 4).map(|i| i as f32 * 0.5).collect();
        let block: Vec<u8> = floats.iter().flat_map(|f| f.to_le_bytes()).collect();
        let archive = parse_archive(&animset_with_key_block(&block), read_animset).unwrap_or_else(|e| panic!("case {}: {e}", case.index));
        let got: Vec<[f32; 4]> = archive.root.group.anims[0].curves[0].keys.iter().map(|k| k.0).collect();
        let want: Vec<[f32; 4]> = floats.chunks(4).map(|c| [c[0], c[1], c[2], c[3]]).collect();
        assert_eq!(got, want, "case {}", case.index);
        compared += 1;
    }
    assert_eq!(compared, 6);
}

#[test]
fn fn_0072bea0_anim_bone_weight_array_follows_the_exes_read_order() {
    let text = include_str!("fn_vectors/0072bea0.vec");
    let v = Vectors::parse(text).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(v.header("image_sha256"), Some(support::IMAGE_SHA256));
    assert_eq!(v.header("function"), Some("0x0072bea0"));
    assert_eq!(v.cases.len(), 7);
    // arr is 12 bytes, strm 0x44: the stream's address is what the name stub returns and what `eax` holds.
    let stream = harness_addresses(&[12, 0x44])[1];
    let mut compared = 0;
    for case in &v.cases {
        assert_eq!(case.end, End::Returned, "case {}", case.index);
        let n = u32_at(&case.inputs[0], 8) as usize;
        assert_eq!(case.output_u32(0), stream, "case {}: eax", case.index);
        // The array after the call: element pointer, capacity, count.
        assert_eq!((u32_at(&case.outputs[1], 4), u32_at(&case.outputs[1], 8)), (n as u32, n as u32), "case {}: this", case.index);
        let calls = decode_calls(&v, &case.outputs[2]);

        // Lay the section out in the order and widths the exe read it. A 2-byte read is a version word; a
        // name call is the table form of a name (u16 1, u32 index: the load path of 0x7286D0 reads a u16 then
        // a u32); the first 4-byte read is the count; each later 4-byte read is an element's f32.
        let mut section = W::default();
        let (mut names, mut counted, mut weights) = (0usize, false, 0usize);
        for c in &calls {
            match c.stub.as_str() {
                "rd" => match c.words[2] {
                    2 => {
                        section.u16(0);
                    }
                    4 if !counted => {
                        counted = true;
                        section.u32(n as u32);
                    }
                    4 => {
                        section.f32(weight(weights));
                        weights += 1;
                    }
                    other => panic!("case {}: the exe read {other} bytes", case.index),
                },
                "name" => {
                    assert_eq!(c.words[0], stream, "case {}: name stream", case.index);
                    section.name(3 + names as u32);
                    names += 1;
                }
                "release" | "free" => {}
                other => panic!("case {}: stub {other}", case.index),
            }
        }
        assert_eq!((names, weights), (n, n), "case {}: one name and one weight per element", case.index);

        let archive = parse_archive(&animset_with(&section.0, n), read_animset).unwrap_or_else(|e| panic!("case {}: {e}", case.index));
        let got = &archive.root.group.anims[0].bone_weights;
        let want: Vec<(String, f32)> = (0..n).map(|i| (format!("Bone{i}"), weight(i))).collect();
        assert_eq!(got, &want, "case {}", case.index);
        compared += 1;
    }
    assert_eq!(compared, 7);
}
