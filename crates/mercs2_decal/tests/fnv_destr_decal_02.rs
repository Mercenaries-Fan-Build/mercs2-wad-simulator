//! Job `destr_decal_02`: the decaltable type class's methods of the exe (`0x0045DB00`, `0x004CB1C0`, `0x004CB1F0`) run by
//! `mercs2_probe fn-vectors` (`tests/fn_vectors/<va>.vec`) against `mercs2_decal::table`.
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

    /// Every case, each of which must have returned.
    pub fn all_returned(v: &Vectors) -> &[Case] {
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
        }
        &v.cases
    }

    pub fn word(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes(b[o..o + 4].try_into().expect("four bytes"))
    }

    pub fn half(b: &[u8], o: usize) -> u16 {
        u16::from_le_bytes(b[o..o + 2].try_into().expect("two bytes"))
    }
}

use mercs2_decal::table::{DecalTableResource, DecalTypeClass, DECALTABLE_RESOURCE_SIZE};
use support::{all_returned, half, load, word};

/// `0x0045DB00(eax = block, ecx = key pointer)`: inputs the key's two words and the block's own `+0x16` word (the block is
/// filled with 0xCD, so every byte the exe does not write shows); every one of the block's `0x50` bytes after the call is
/// compared with [`DecalTableResource::to_bytes`]. The global `[0x01175984]` the exe stores the block's address in is read
/// back as non-zero only: the port holds no addresses.
#[test]
fn fn_0045db00_decaltable_resource_init() {
    let v = load(include_str!("fn_vectors/0045db00.vec"), "0x0045db00");
    for c in all_returned(&v) {
        let key = [word(&c.inputs[0], 0), word(&c.inputs[0], 4)];
        let old = half(&c.inputs[1], 0x16);
        let got = DecalTableResource::new(key, old).to_bytes();
        assert_eq!(c.outputs[0].len(), DECALTABLE_RESOURCE_SIZE);
        assert_eq!(&got[..], &c.outputs[0][..], "case {} the block's 0x50 bytes", c.index);
        assert_ne!(word(&c.outputs[1], 0), 0, "case {} [0x01175984] holds the block", c.index);
    }
}

/// `0x004CB1C0(key)`: the key's two words in, the block the allocator's first block `0x0C000000` holds (zeroed by the model,
/// so its `+0x16` word is 0) out. EAX, `[0x01175984]` and all `0x50` bytes of the block are compared: EAX and the global are
/// the block's address, the bytes are [`DecalTableResource::create`]'s. The allocator's failure branch (`0x004CB1E0`) is not
/// reached by any row: the bump allocator never fails.
#[test]
fn fn_004cb1c0_decaltable_create_slot() {
    let v = load(include_str!("fn_vectors/004cb1c0.vec"), "0x004cb1c0");
    for c in all_returned(&v) {
        let key = [word(&c.inputs[0], 0), word(&c.inputs[0], 4)];
        let got = DecalTableResource::create(key, 0).to_bytes();
        assert_eq!(c.output_u32(0), 0x0C00_0000, "case {} EAX is the block", c.index);
        assert_eq!(c.output_u32(1), c.output_u32(0), "case {} [0x01175984] is EAX", c.index);
        assert_eq!(&got[..], &c.outputs[2][..], "case {} the block's 0x50 bytes", c.index);
    }
}

/// The type class of one row: `this` (`0x2010` bytes: `+8` the default entry, `+0xC` 0x400 entries, `+0x100C` 0x400 keys,
/// `+0x200C` the address of resource 0) and the four resources `res` (`0x50` bytes each: key at `+4`, flags at `+0x16`).
fn class_of(this: &[u8], res: &[u8]) -> DecalTypeClass {
    let anchor = word(this, 0x200C);
    let index = |p: u32| (p != 0).then(|| ((p - anchor) / DECALTABLE_RESOURCE_SIZE as u32) as usize);
    DecalTypeClass {
        default: index(word(this, 8)),
        keys: (0..DecalTypeClass::SLOTS).map(|i| word(this, 0x100C + 4 * i)).collect(),
        slots: (0..DecalTypeClass::SLOTS).map(|i| index(word(this, 0xC + 4 * i))).collect(),
        resources: (0..res.len() / DECALTABLE_RESOURCE_SIZE)
            .map(|k| DecalTableResource { key: [word(res, 0x50 * k + 4), word(res, 0x50 * k + 8)], flags: half(res, 0x50 * k + 0x16) })
            .collect(),
    }
}

fn check_find(text: &str, function: &str) {
    let v = load(text, function);
    for c in all_returned(&v) {
        let (desc, this, res) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let mut class = class_of(this, res);
        let anchor = word(this, 0x200C);
        let got = class.resolve(word(desc, 4), word(desc, 0));
        let exe = c.output_u32(0);
        let exe_index = (exe != 0).then(|| ((exe - anchor) / DECALTABLE_RESOURCE_SIZE as u32) as usize);
        assert_eq!(got, exe_index, "case {} the resource answered", c.index);
        let after = &c.outputs[1];
        for (k, r) in class.resources.iter().enumerate() {
            assert_eq!(r.flags, half(after, 0x50 * k + 0x16), "case {} resource {k} flags", c.index);
            assert_eq!(r.key, [word(after, 0x50 * k + 4), word(after, 0x50 * k + 8)], "case {} resource {k} key", c.index);
        }
    }
}

/// `0x004CB1F0(desc)` on a class with a default entry: inputs the descriptor `{key, type}`, the class's slot table and the
/// four resources; compared the answered resource and every resource's key and flags word after.
#[test]
fn fn_004cb1f0_type_class_find_by_key() {
    check_find(include_str!("fn_vectors/004cb1f0.vec"), "0x004cb1f0");
}

/// The same method on a class whose default entry is null (`[this+8] = 0`): a key the table does not hold answers 0.
#[test]
fn fn_004cb1f0_nodefault_type_class_find_by_key() {
    check_find(include_str!("fn_vectors/004cb1f0_nodefault.vec"), "0x004cb1f0");
}
