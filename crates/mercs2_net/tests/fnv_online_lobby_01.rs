//! The lobby class's functions (`0x8445D0..0x847760`, vtable `0xBE3030`) against the exe's own bytes: each test reads the
//! vectors file that `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`),
//! feeds the same inputs to the port's own item and compares every captured output and every call the exe made into EA's
//! lobby SDK (recorded by stubs: a vtable slot or a function of the SDK).
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_net::lobby::LobbySdk;

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned, and how many did not.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// One call a recording stub saw: the stub's index, its argument words and the bytes behind each argument that
    /// declares them (the layout `mercs2_probe`'s `fn_vectors` module doc gives for the `calls` output).
    pub struct Call {
        pub stub: u32,
        pub words: Vec<u32>,
        pub bytes: Vec<Vec<u8>>,
    }

    /// Decode a `calls` output. `layout[stub]` lists each argument's byte count (0 = a word only).
    pub fn calls(out: &[u8], layout: &[&[usize]]) -> Vec<Call> {
        let n = word(out, 0) as usize;
        let mut at = 4;
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            let stub = word(out, at);
            at += 8;
            let mut words = Vec::new();
            let mut bytes = Vec::new();
            for &len in layout[stub as usize] {
                words.push(word(out, at));
                at += 4;
                bytes.push(out[at..at + len].to_vec());
                at += len;
            }
            v.push(Call { stub, words, bytes });
        }
        assert_eq!(at, out.len(), "the calls output is decoded to its end");
        v
    }

    /// What one stub of a spec stands for.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Callee {
        /// A vtable slot: the object's address and the slot offset. The stub's first word is the object (`ecx`).
        Slot(u32, u32),
        /// A function of the exe the port does not have: its address. The stub's words are the pushed arguments (a
        /// `thiscall` has the object first).
        Ext(u32),
        /// Not an SDK call (a C runtime function the port does itself): left out of the comparison.
        Skip,
    }

    /// One call the port made: the arguments with a block's pointer replaced by 0, and the block's bytes.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Made {
        pub callee: Callee,
        pub args: Vec<u32>,
        pub buf: Vec<u8>,
    }

    /// The SDK the port's function calls: records every call in order and answers each from `rules` (0 when none matches).
    pub struct Host {
        pub made: Vec<Made>,
        pub rules: Vec<(Callee, u32)>,
    }

    impl Host {
        pub fn new(rules: &[(Callee, u32)]) -> Host {
            Host { made: Vec::new(), rules: rules.to_vec() }
        }

        fn record(&mut self, callee: Callee, args: &[u32], buf: &[u8]) -> u32 {
            self.made.push(Made { callee, args: args.to_vec(), buf: buf.to_vec() });
            self.rules.iter().find(|(c, _)| *c == callee).map_or(0, |(_, v)| *v)
        }
    }

    impl LobbySdk for Host {
        fn vcall(&mut self, object: u32, slot: u32, args: &[u32]) -> u32 {
            self.record(Callee::Slot(object, slot), args, &[])
        }

        fn ext(&mut self, address: u32, args: &[u32]) -> u32 {
            self.record(Callee::Ext(address), args, &[])
        }

        fn vcall_buf(&mut self, object: u32, slot: u32, args: &[u32], buf_at: usize, buf: &[u8]) -> u32 {
            let mut a = args.to_vec();
            a[buf_at] = 0;
            self.record(Callee::Slot(object, slot), &a, buf)
        }
    }

    /// The calls of the exe's stubs as the port's host would have seen them: a slot stub's first word is the object, an
    /// argument that declares bytes becomes 0 with its bytes in `buf`, and the stubs standing for `Skip` are dropped.
    pub fn expected(exe: &[Call], callees: &[Callee]) -> Vec<Made> {
        let mut out = Vec::new();
        for k in exe {
            let callee = callees[k.stub as usize];
            if callee == Callee::Skip {
                continue;
            }
            let mut args = Vec::new();
            let mut buf = Vec::new();
            for (w, b) in k.words.iter().zip(&k.bytes) {
                if b.is_empty() {
                    args.push(*w);
                } else {
                    args.push(0);
                    buf.extend_from_slice(b);
                }
            }
            match callee {
                Callee::Slot(_, slot) => out.push(Made { callee: Callee::Slot(args[0], slot), args: args[1..].to_vec(), buf }),
                _ => out.push(Made { callee, args, buf }),
            }
        }
        out
    }

    /// Compare the port's calls with the exe's. The arguments of the stubs in `byte_stubs` are compared in their low byte
    /// only: the exe pushes `edx` after a `setz dl`, so the upper three bytes are what `edx` held and the callee reads a byte.
    pub fn assert_calls(host: &Host, exe: &[Call], callees: &[Callee], byte_stubs: &[u32], what: &str) {
        let want = expected(exe, callees);
        let kept: Vec<u32> = exe.iter().filter(|k| callees[k.stub as usize] != Callee::Skip).map(|k| k.stub).collect();
        assert_eq!(host.made.len(), want.len(), "{what}: number of calls into the SDK");
        for (i, (got, want)) in host.made.iter().zip(&want).enumerate() {
            let mask = if byte_stubs.contains(&kept[i]) { 0xFF } else { u32::MAX };
            let g: Vec<u32> = got.args.iter().map(|w| w & mask).collect();
            let w: Vec<u32> = want.args.iter().map(|w| w & mask).collect();
            assert_eq!((got.callee, &g, &got.buf), (want.callee, &w, &want.buf), "{what}: call {i} into the SDK");
        }
    }
}

use mercs2_net::lobby::{
    core_notify, delete_one_word, forward_address, init_record14, peer_address, send_to_peer, send_request, wait_queue_text, Lobby, LOBBY_SIZE, RECORD14_SIZE, VTABLE_BE2FA0,
    VTABLE_BE2FB8,
};
use support::{assert_calls, calls, load, returned, word, Callee, Host};

const M: u32 = 0x017D_0200;
const X: u32 = 0x017D_0600;
const S: u32 = 0x017D_0000;
const COMPONENT: u32 = 0x017D_0400;

/// Slot stubs of `0x844770.yaml`, in the spec's order: the manager's slot `0x2C`, then the sub-object's.
const SLOTS_844770: [Callee; 10] = [
    Callee::Slot(M, 0x2C),
    Callee::Slot(S, 0x00),
    Callee::Slot(S, 0x08),
    Callee::Slot(S, 0x10),
    Callee::Slot(S, 0x20),
    Callee::Slot(S, 0x28),
    Callee::Slot(S, 0x30),
    Callee::Slot(S, 0x38),
    Callee::Slot(S, 0x48),
    Callee::Slot(S, 0x18),
];
const LAYOUT_844770: [&[usize]; 10] = [&[0], &[0, 0], &[0, 0], &[0, 0], &[0, 0], &[0, 0], &[0, 0], &[0, 0], &[0, 0, 0], &[0, 0]];

/// Stubs of `0x8446C0.yaml`: the manager maker, the manager's slots `0x30` and `0x14`, the last object's slot 0, the creators.
fn callees_8446c0() -> Vec<Callee> {
    let mut v = vec![Callee::Ext(0x0098_3460), Callee::Slot(M, 0x30), Callee::Slot(M, 0x14), Callee::Slot(X, 0)];
    v.extend(mercs2_net::lobby::COMPONENT_CREATORS.iter().map(|a| Callee::Ext(*a)));
    v
}

fn rules_8446c0() -> Vec<(Callee, u32)> {
    vec![(Callee::Ext(0x0098_3460), M), (Callee::Slot(M, 0x30), COMPONENT), (Callee::Slot(M, 0x14), X), (Callee::Slot(X, 0), 0x55)]
}

/// `0x844880` (`ecx` = the 0x14-byte record).
#[test]
fn fn_00844880_init_record14() {
    let v = load(include_str!("fn_vectors/00844880.vec"), "0x00844880");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (22, 0), "every row returned");
    for c in ok {
        let mut b = c.inputs[0].clone();
        let mut rec = [0u8; RECORD14_SIZE];
        rec.copy_from_slice(&b[..RECORD14_SIZE]);
        init_record14(&mut rec);
        b[..RECORD14_SIZE].copy_from_slice(&rec);
        assert_eq!(b, c.outputs[1], "case {}: the record's bytes", c.index);
    }
}

/// `0x844860` (`ecx` = the one-word object, stack: flags).
#[test]
fn fn_00844860_delete_one_word() {
    let v = load(include_str!("fn_vectors/00844860.vec"), "0x00844860");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (8, 0), "every row returned");
    for c in ok {
        let flags = c.input_u32(1);
        let mut b = c.inputs[0].clone();
        let mut w = word(&b, 0);
        let free = delete_one_word(&mut w, VTABLE_BE2FA0, flags);
        b[0..4].copy_from_slice(&w.to_le_bytes());
        assert_eq!(b, c.outputs[1], "case {}: the object's bytes", c.index);
        let exe = calls(&c.outputs[2], &[&[]]);
        assert_eq!(free, !exe.is_empty(), "case {}: the free is called when bit 0 is set", c.index);
    }
}

/// `0x844770` (`esi` = the lobby): the sub-object set-up.
#[test]
fn fn_00844770_setup_sub() {
    let v = load(include_str!("fn_vectors/00844770.vec"), "0x00844770");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (33, 0), "every row returned");
    for c in ok {
        let mut lob = Lobby::new(0);
        lob.bytes.copy_from_slice(&c.inputs[0]);
        let mut host = Host::new(&[(SLOTS_844770[0], S)]);
        lob.setup_sub(&mut host);
        assert_eq!(lob.bytes.to_vec(), c.outputs[0], "case {}: the lobby's bytes", c.index);
        let exe = calls(&c.outputs[1], &LAYOUT_844770);
        assert_calls(&host, &exe, &SLOTS_844770, &[9], &format!("case {}", c.index));
        assert_eq!(LOBBY_SIZE, c.outputs[0].len());
    }
}

/// `0x8446C0` (`esi` = the lobby, stack: the flag byte).
#[test]
fn fn_008446c0_start_services() {
    let v = load(include_str!("fn_vectors/008446c0.vec"), "0x008446c0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (6, 0), "every row returned");
    let callees = callees_8446c0();
    let layout: [&[usize]; 11] = [&[0, 0, 0, 0, 0], &[0], &[0], &[0, 0], &[0], &[0], &[0], &[0], &[0], &[0], &[0]];
    for c in ok {
        let flag = c.input_u32(1) & 0xFF != 0;
        let mut lob = Lobby::new(0);
        lob.bytes.copy_from_slice(&c.inputs[0]);
        let mut host = Host::new(&rules_8446c0());
        let r = lob.start_services(&mut host, flag);
        assert_eq!(lob.bytes.to_vec(), c.outputs[0], "case {}: the lobby's bytes", c.index);
        assert_eq!(r, c.output_u32(2), "case {}: eax", c.index);
        let exe = calls(&c.outputs[1], &layout);
        assert_calls(&host, &exe, &callees, &[], &format!("case {}", c.index));
    }
}

/// `0x8445D0` (`eax` = the lobby, stack: version, flag), both variants of the spec.
#[test]
fn fn_008445d0_start() {
    let mut callees = vec![
        Callee::Ext(0x0097_E4F0),
        Callee::Ext(0x0097_E690),
        Callee::Ext(0x0096_D770),
        Callee::Slot(0x017D_0800, 4),
        Callee::Ext(0x0098_3460),
        Callee::Slot(M, 0x30),
        Callee::Slot(M, 0x14),
        Callee::Slot(X, 0),
    ];
    callees.extend(mercs2_net::lobby::COMPONENT_CREATORS.iter().map(|a| Callee::Ext(*a)));
    callees.push(Callee::Slot(M, 0x2C));
    callees.extend(SLOTS_844770[1..9].iter().copied());
    callees.push(SLOTS_844770[9]);
    callees.extend([
        Callee::Ext(0x0098_4A70),
        Callee::Ext(0x0096_DAD0),
        Callee::Slot(0x017D_0A00, 4),
        Callee::Slot(0x017D_0A00, 0x18),
        Callee::Ext(0x0096_DAC0),
        Callee::Skip,
    ]);
    let layout: Vec<&[usize]> = vec![
        &[0, 0],
        &[],
        &[],
        &[0, 0, 0],
        &[0, 0, 0, 0, 0],
        &[0],
        &[0],
        &[0, 0],
        &[0],
        &[0],
        &[0],
        &[0],
        &[0],
        &[0],
        &[0],
        &[0],
        &[0, 0],
        &[0, 0],
        &[0, 0],
        &[0, 0],
        &[0, 0],
        &[0, 0],
        &[0, 0],
        &[0, 0, 0],
        &[0, 0],
        &[0],
        &[],
        &[0, 0],
        &[0],
        &[],
        &[0, 0, 12, 12, 0],
    ];
    assert_eq!(layout.len(), callees.len());
    let byte_stub = callees.iter().position(|c| *c == Callee::Slot(S, 0x18)).unwrap() as u32;
    for (text, name, core, answers, n) in [
        (include_str!("fn_vectors/008445d0_ok.vec"), "ok", 0u32, 1u32, 7usize),
        (include_str!("fn_vectors/008445d0_zero.vec"), "zero", 0x017D_0C00, 0, 7),
    ] {
        let v = load(text, "0x008445d0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (n, 0), "{name}: every row returned");
        for c in ok {
            let mut lob = Lobby::new(word(&c.inputs[0], 0x1F0));
            lob.bytes.copy_from_slice(&c.inputs[0]);
            let mut rules = rules_8446c0();
            rules.extend([
                (Callee::Slot(M, 0x2C), S),
                (Callee::Ext(0x0096_D770), 0x017D_0800),
                (Callee::Ext(0x0098_4A70), answers),
                (Callee::Ext(0x0096_DAD0), 0x017D_0A00),
                (Callee::Ext(0x0096_DAC0), core),
            ]);
            let mut host = Host::new(&rules);
            let flag = c.input_u32(2) & 0xFF != 0;
            let al = lob.start(&mut host, c.input_u32(1), flag);
            // The exe's `_snprintf` is a recording stub that writes nothing: its bytes at `+0x164..+0x1A4` are the cleared
            // buffer, and the port's are checked against the text the exe's recorded call asks for, below.
            let mut want_bytes = c.outputs[0].clone();
            assert!(want_bytes[0x164..0x1A4].iter().all(|b| *b == 0), "{name} case {}: the exe cleared the buffer", c.index);
            want_bytes[0x164..0x1A4].copy_from_slice(&lob.bytes[0x164..0x1A4]);
            assert_eq!(lob.bytes.to_vec(), want_bytes, "{name} case {}: the lobby's bytes", c.index);
            assert_eq!(u32::from(al), c.output_u32(2) & 0xFF, "{name} case {}: al", c.index);
            let exe = calls(&c.outputs[1], &layout);
            assert_calls(&host, &exe, &callees, &[byte_stub], &format!("{name} case {}", c.index));
            // The one call the port does itself: `_snprintf(+0x164, 0x3F, "%s_ver_%d", "mercs2-pc", version)`.
            let fmt = exe.last().expect("the exe calls snprintf last");
            assert_eq!(fmt.words[0], lob.addr.wrapping_add(0x164), "{name} case {}: the buffer the exe formats into", c.index);
            assert_eq!(fmt.words[1], 0x3F);
            let text = |b: &[u8]| String::from_utf8(b[..b.iter().position(|x| *x == 0).unwrap()].to_vec()).unwrap();
            let want = text(&fmt.bytes[2]).replacen("%s", &text(&fmt.bytes[3]), 1).replacen("%d", &(fmt.words[4] as i32).to_string(), 1);
            assert_eq!(text(&lob.bytes[0x164..0x1A4]), want, "{name} case {}: the name text", c.index);
        }
    }
}

/// `0x8449A0` and `0x8448A0` are covered below; the destructor of the lobby is tested in `fn_008449a0_destroy`.
#[test]
fn fn_008448a0_delete_one_word() {
    let v = load(include_str!("fn_vectors/008448a0.vec"), "0x008448a0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (8, 0), "every row returned");
    for c in ok {
        let mut b = c.inputs[0].clone();
        let mut w = word(&b, 0);
        let free = delete_one_word(&mut w, VTABLE_BE2FB8, c.input_u32(1));
        b[0..4].copy_from_slice(&w.to_le_bytes());
        assert_eq!(b, c.outputs[1], "case {}: the object's bytes", c.index);
        let exe = calls(&c.outputs[2], &[&[]]);
        assert_eq!(free, !exe.is_empty(), "case {}: the free is called when bit 0 is set", c.index);
    }
}

/// `0x8449A0` (`ecx` = the lobby, stack: flags).
#[test]
fn fn_008449a0_destroy() {
    let v = load(include_str!("fn_vectors/008449a0.vec"), "0x008449a0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (8, 0), "every row returned");
    for c in ok {
        let mut lob = Lobby::new(0);
        lob.bytes.copy_from_slice(&c.inputs[0]);
        let free = lob.destroy(c.input_u32(1));
        assert_eq!(lob.bytes.to_vec(), c.outputs[1], "case {}: the lobby's bytes", c.index);
        let exe = calls(&c.outputs[2], &[&[]]);
        assert_eq!(free, !exe.is_empty(), "case {}: the free is called when bit 0 is set", c.index);
    }
}

/// `0x8448C0` (`esi` = the lobby): the constructor.
#[test]
fn fn_008448c0_construct() {
    let v = load(include_str!("fn_vectors/008448c0.vec"), "0x008448c0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (8, 0), "every row returned");
    for c in ok {
        // The harness captures the object's own address in the global `[0x117645C]`.
        let this = c.output_u32(1);
        let mut lob = Lobby::new(this);
        lob.bytes.copy_from_slice(&c.inputs[0]);
        let g = lob.construct();
        assert_eq!(lob.bytes.to_vec(), c.outputs[0], "case {}: the lobby's bytes", c.index);
        assert_eq!(g.instance, c.output_u32(1), "case {}: [0x117645C]", c.index);
        assert_eq!(g.sub_b4, c.output_u32(2), "case {}: [0x1176434]", c.index);
    }
}

/// `0x844810`: the FESL core notification.
#[test]
fn fn_00844810_core_notify() {
    let v = load(include_str!("fn_vectors/00844810.vec"), "0x00844810");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (1, 0), "every row returned");
    let callees = [
        Callee::Ext(0x0096_DAC0),
        Callee::Slot(0x017D_0C00, 0x48),
        Callee::Slot(0x017D_0D00, 0x28),
        Callee::Slot(0x017D_0E00, 0x14),
        Callee::Slot(0x017D_0E00, 0x50),
    ];
    let layout: [&[usize]; 5] = [&[], &[0], &[0], &[0, 0], &[0]];
    for c in ok {
        let mut host = Host::new(&[
            (callees[0], 0x017D_0C00),
            (callees[1], 0x017D_0D00),
            (callees[2], 0x017D_0E00),
        ]);
        let al = core_notify(&mut host);
        assert_eq!(u32::from(al), c.output_u32(0) & 0xFF, "case {}: al", c.index);
        let exe = calls(&c.outputs[1], &layout);
        assert_calls(&host, &exe, &callees, &[], &format!("case {}", c.index));
    }
}

/// `0x847450` (`ecx` = the SDK object, `eax` = user, stack: arg1, arg2).
#[test]
fn fn_00847450_send_request() {
    let v = load(include_str!("fn_vectors/00847450.vec"), "0x00847450");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (29, 0), "every row returned");
    let callees = [Callee::Slot(0x017D_0000, 8)];
    let layout: [&[usize]; 1] = [&[0, 0, 24, 0, 0]];
    for c in ok {
        let mut host = Host::new(&[]);
        send_request(&mut host, S, c.input_u32(1), c.input_u32(2), c.input_u32(3));
        let exe = calls(&c.outputs[0], &layout);
        assert_calls(&host, &exe, &callees, &[], &format!("case {}", c.index));
    }
}

/// `0x845720` (stack: the object).
#[test]
fn fn_00845720_wait_queue_text() {
    let callees = [Callee::Slot(S, 0x0C), Callee::Slot(S, 0x08), Callee::Skip];
    let layout: [&[usize]; 3] = [&[0], &[0], &[0, 44, 0, 0]];
    for (text, queue, number) in [
        (include_str!("fn_vectors/00845720_a.vec"), 12u32, 3u32),
        (include_str!("fn_vectors/00845720_b.vec"), 0xFFFF_FFFF, 0),
        (include_str!("fn_vectors/00845720_c.vec"), 0x7FFF_FFFF, 0x8000_0000),
    ] {
        let v = load(text, "0x00845720");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (1, 0), "every row returned");
        for c in ok {
            let mut host = Host::new(&[(callees[0], queue), (callees[1], number)]);
            let text = wait_queue_text(&mut host, S);
            let exe = calls(&c.outputs[0], &layout);
            assert_calls(&host, &exe, &callees, &[], &format!("case {}", c.index));
            let f = exe.last().expect("the exe formats last");
            let fmt = &f.bytes[1];
            let fmt = String::from_utf8(fmt[..fmt.iter().position(|x| *x == 0).unwrap()].to_vec()).unwrap();
            let want = fmt.replacen("%i", &(f.words[2] as i32).to_string(), 1).replacen("%i", &(f.words[3] as i32).to_string(), 1);
            assert_eq!(text, want, "case {}: the text", c.index);
        }
    }
}

/// The peer-address getters `0x8460C0..0x8463D0` (stack: `arg`): one port item, tested on each of the eight functions over five
/// variants of the objects the walk meets (S missing; P missing; P equal to R; N missing; the whole path).
macro_rules! peer_getter_test {
    ($name:ident, $fn:literal, $va:literal, $slot:expr) => {
        #[test]
        fn $name() {
            let (c_obj, a_obj, s_obj, p_obj, n_obj, other) = (0x017D_0C00, 0x017D_0D00, S_OBJ, P_OBJ, N_OBJ, 0x017D_0E80);
            let callees = [
                Callee::Ext(0x0096_DAC0),
                Callee::Slot(c_obj, 0x40),
                Callee::Slot(a_obj, 0x40),
                Callee::Slot(s_obj, 0x4C),
                Callee::Slot(s_obj, 0x38),
                Callee::Slot(p_obj, 0x38),
                Callee::Slot(n_obj, $slot),
            ];
            let layout: [&[usize]; 7] = [&[], &[0], &[0], &[0, 0], &[0], &[0], &[0]];
            // (vectors, S, P, R, N) as `gen_peer_getters.sh` made them.
            let variants: [(&str, u32, u32, u32, u32); 5] = [
                (include_str!(concat!("fn_vectors/", $fn, "_v1.vec")), 0, 0, 0, 0),
                (include_str!(concat!("fn_vectors/", $fn, "_v2.vec")), s_obj, 0, 0, 0),
                (include_str!(concat!("fn_vectors/", $fn, "_v3.vec")), s_obj, p_obj, p_obj, 0),
                (include_str!(concat!("fn_vectors/", $fn, "_v4.vec")), s_obj, p_obj, other, 0),
                (include_str!(concat!("fn_vectors/", $fn, "_v5.vec")), s_obj, p_obj, other, n_obj),
            ];
            for (text, s, p, r, n) in variants {
                let v = load(text, $va);
                let (ok, other_rows) = returned(&v);
                assert_eq!((ok.len(), other_rows), (3, 0), "every row returned");
                for c in ok {
                    let mut host = Host::new(&[
                        (callees[0], c_obj),
                        (callees[1], a_obj),
                        (callees[2], s),
                        (callees[3], p),
                        (callees[4], r),
                        (callees[5], n),
                        (callees[6], 0x55),
                    ]);
                    let got = peer_address(&mut host, c.input_u32(0), $slot);
                    assert_eq!(got, c.output_u32(0), "case {}: eax", c.index);
                    let exe = calls(&c.outputs[1], &layout);
                    assert_calls(&host, &exe, &callees, &[], &format!("case {}", c.index));
                }
            }
        }
    };
}

const S_OBJ: u32 = 0x017D_0E00;
const P_OBJ: u32 = 0x017D_0F00;
const N_OBJ: u32 = 0x017D_1400;

peer_getter_test!(fn_008460c0_peer_address, "008460c0", "0x008460c0", 0x04);
peer_getter_test!(fn_00846130_peer_address, "00846130", "0x00846130", 0x08);
peer_getter_test!(fn_008461a0_peer_address, "008461a0", "0x008461a0", 0x0C);
peer_getter_test!(fn_00846210_peer_address, "00846210", "0x00846210", 0x10);
peer_getter_test!(fn_00846280_peer_address, "00846280", "0x00846280", 0x14);
peer_getter_test!(fn_008462f0_peer_address, "008462f0", "0x008462f0", 0x18);
peer_getter_test!(fn_00846360_peer_address, "00846360", "0x00846360", 0x1C);
peer_getter_test!(fn_008463d0_peer_address, "008463d0", "0x008463d0", 0x20);

const C_OBJ: u32 = 0x017D_0C00;
const A_OBJ: u32 = 0x017D_0D00;

/// `0x8450D0`: the peer state 4 notification (v1: no session; v2: the whole path).
#[test]
fn fn_008450d0_set_peer_state_4() {
    let callees = [Callee::Ext(0x0096_DAC0), Callee::Slot(C_OBJ, 0x40), Callee::Slot(A_OBJ, 0x44), Callee::Slot(0x017D_0E00, 0x84)];
    let layout: [&[usize]; 4] = [&[], &[0], &[0], &[0, 0]];
    for (text, session, n) in [
        (include_str!("fn_vectors/008450d0_v1.vec"), 0, 1usize),
        (include_str!("fn_vectors/008450d0_v2.vec"), A_OBJ, 1),
    ] {
        let v = load(text, "0x008450d0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (n, 0), "every row returned");
        for c in ok {
            let mut host =
                Host::new(&[(callees[0], C_OBJ), (callees[1], session), (callees[2], 0x017D_0E00)]);
            mercs2_net::lobby::set_peer_state_4(&mut host);
            let exe = calls(&c.outputs[0], &layout);
            assert_calls(&host, &exe, &callees, &[], &format!("case {}", c.index));
        }
    }
}

/// `0x844F60` (`eax` = the lobby).
#[test]
fn fn_00844f60_flag_b0_and_notify() {
    let v = load(include_str!("fn_vectors/00844f60.vec"), "0x00844f60");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (8, 0), "every row returned");
    let callees = [Callee::Ext(0x0084_4000), Callee::Ext(0x0096_DAC0), Callee::Slot(C_OBJ, 0x3C), Callee::Slot(A_OBJ, 0x54)];
    let layout: [&[usize]; 4] = [&[], &[], &[0], &[0, 0]];
    for c in ok {
        let mut lob = Lobby::new(0);
        lob.bytes.copy_from_slice(&c.inputs[0]);
        let mut host = Host::new(&[(callees[1], C_OBJ), (callees[2], A_OBJ)]);
        lob.flag_b0_and_notify(&mut host);
        assert_eq!(lob.bytes.to_vec(), c.outputs[0], "case {}: the lobby's bytes", c.index);
        let exe = calls(&c.outputs[1], &layout);
        assert_calls(&host, &exe, &callees, &[], &format!("case {}", c.index));
    }
}

/// `0x846D00` (stack: arg1, arg2), five variants of the objects the two walks meet.
#[test]
fn fn_00846d00_forward_address() {
    let (q, s, t, a2) = (0x017D_0E00, 0x017D_1000, 0x017D_1400, 0x017D_0F00);
    let callees = [
        Callee::Ext(0x0096_DAC0),
        Callee::Slot(C_OBJ, 0x40),
        Callee::Slot(A_OBJ, 0x44),
        Callee::Slot(A_OBJ, 0x40),
        Callee::Slot(q, 0x3C),
        Callee::Slot(a2, 0x3C),
        Callee::Slot(s, 4),
        Callee::Slot(t, 0x1C),
    ];
    let layout: [&[usize]; 8] = [&[], &[0], &[0], &[0], &[0], &[0, 0], &[0], &[0, 0]];
    // (vectors, Q, count, S, T) as `gen_fwd_send.sh` made them.
    let variants: [(&str, u32, u32, u32, u32); 5] = [
        (include_str!("fn_vectors/00846d00_v1.vec"), 0, 0, 0, 0),
        (include_str!("fn_vectors/00846d00_v2.vec"), q, 1, 0, 0),
        (include_str!("fn_vectors/00846d00_v3.vec"), q, 2, 0, 0),
        (include_str!("fn_vectors/00846d00_v4.vec"), q, 3, s, 0),
        (include_str!("fn_vectors/00846d00_v5.vec"), q, 0xFFFF_FFFF, s, t),
    ];
    for (text, qret, cnt, sret, tret) in variants {
        let v = load(text, "0x00846d00");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (3, 0), "every row returned");
        for c in ok {
            let mut host = Host::new(&[
                (callees[0], C_OBJ),
                (callees[1], A_OBJ),
                (callees[2], qret),
                (callees[3], a2),
                (callees[4], cnt),
                (callees[5], sret),
                (callees[6], tret),
            ]);
            forward_address(&mut host, c.input_u32(0), c.input_u32(1));
            let exe = calls(&c.outputs[0], &layout);
            assert_calls(&host, &exe, &callees, &[], &format!("case {}", c.index));
        }
    }
}

/// `0x846010` (stack: lobby, a2, a3, a4), seven variants of the objects the walk meets.
#[test]
fn fn_00846010_send_to_peer() {
    let (e, p, r) = (0x017D_0E00, 0x017D_0F00, 0x017D_0E80);
    let callees = [
        Callee::Ext(0x0096_DAC0),
        Callee::Slot(C_OBJ, 0x40),
        Callee::Slot(A_OBJ, 0x40),
        Callee::Slot(e, 0x4C),
        Callee::Slot(e, 0x38),
        Callee::Slot(p, 0x2C),
    ];
    let layout: [&[usize]; 6] = [&[], &[0], &[0], &[0, 0], &[0], &[0, 0, 0, 0, 0]];
    // (vectors, X, E, P, R, result of slot 0x2C) as `gen_fwd_send.sh` made them.
    let variants: [(&str, u32, u32, u32, u32, u32); 7] = [
        (include_str!("fn_vectors/00846010_v1.vec"), 0, 0, 0, 0, 0),
        (include_str!("fn_vectors/00846010_v2.vec"), A_OBJ, 0, 0, 0, 0),
        (include_str!("fn_vectors/00846010_v3.vec"), A_OBJ, e, 0, 0, 0),
        (include_str!("fn_vectors/00846010_v4.vec"), A_OBJ, e, p, p, 0),
        (include_str!("fn_vectors/00846010_v5.vec"), A_OBJ, e, p, r, 0xFFFF_FFFF),
        (include_str!("fn_vectors/00846010_v6.vec"), A_OBJ, e, p, r, 0),
        (include_str!("fn_vectors/00846010_v7.vec"), A_OBJ, e, p, r, 0xFFFF_FFFE),
    ];
    for (text, x, eret, pret, rret, fret) in variants {
        let v = load(text, "0x00846010");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (6, 0), "every row returned");
        for c in ok {
            let mut lob = Lobby::new(0);
            lob.bytes.copy_from_slice(&c.inputs[0]);
            let mut host = Host::new(&[
                (callees[0], C_OBJ),
                (callees[1], x),
                (callees[2], eret),
                (callees[3], pret),
                (callees[4], rret),
                (callees[5], fret),
            ]);
            let got = send_to_peer(&mut host, &lob, c.input_u32(1), c.input_u32(2), c.input_u32(3));
            assert_eq!(u32::from(got), c.output_u32(0) & 0xFF, "case {}: al", c.index);
            let exe = calls(&c.outputs[1], &layout);
            assert_calls(&host, &exe, &callees, &[], &format!("case {}", c.index));
        }
    }
}
