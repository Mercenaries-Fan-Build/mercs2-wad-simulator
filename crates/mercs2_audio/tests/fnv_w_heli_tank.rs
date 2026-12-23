//! The axes the vehicle engine models' speeds are taken along (`vehicle_engine.rs`) against the exe's own bytes: each
//! vectors file in `fn_vectors/` is one function of PC v1.0 run by `mercs2_probe fn-vectors` on the inputs its spec lists.

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// Every row of `text`, a vectors file of `function`: the owner's quaternion (`+0x10`) and the vector it wrote.
    pub fn rows(text: &str, function: &str) -> Vec<(u32, [f32; 4], [u32; 3])> {
        let vectors = Vectors::parse(text).expect("a vectors file");
        assert_eq!(vectors.header("function"), Some(function));
        assert_eq!(vectors.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"));
        assert!(vectors.header("args").is_some_and(|a| a.starts_with("self:")), "the owner is the first argument");
        assert_eq!(vectors.cases.len(), 53, "rows of {function}");
        let word = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"));
        vectors
            .cases
            .iter()
            .map(|c| {
                assert!(c.end == End::Returned, "case {} of {function} returned", c.index);
                let q = std::array::from_fn(|i| f32::from_bits(word(&c.inputs[0], 0x10 + 4 * i)));
                (c.index, q, std::array::from_fn(|i| word(&c.outputs[0], 4 * i)))
            })
            .collect()
    }

    /// An invalid operation (zero times infinity) gives `0xFFC00000` on the x86 the exe was built for and `0x7FC00000` for
    /// the same Rust on arm64. That one pair compares equal; no other word does.
    pub fn same_word(port: u32, exe: u32) -> bool {
        port == exe || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

use mercs2_audio::vehicle_engine::{owner_forward, owner_side};

fn agrees(text: &str, function: &str, port: fn([f32; 4]) -> [f32; 3]) {
    for (case, q, exe) in support::rows(text, function) {
        let got = port(q).map(f32::to_bits);
        assert!(got.iter().zip(&exe).all(|(&p, &e)| support::same_word(p, e)), "case {case}: {q:?}: port {got:08X?}, exe {exe:08X?}");
    }
}

#[test]
fn fn_004309d0_the_forward_axis() {
    agrees(include_str!("fn_vectors/004309d0.vec"), "0x004309d0", owner_forward);
}

#[test]
fn fn_00430a80_the_side_axis() {
    agrees(include_str!("fn_vectors/00430a80.vec"), "0x00430a80", owner_side);
}
