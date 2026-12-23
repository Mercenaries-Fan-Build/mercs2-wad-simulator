//! The lobby and game-list handler functions (`0x843560..0x844540`, `0x8444A0`, `0x8444C0`) and the account callbacks
//! (`0x847E90..0x848D50`) against the exe's own bytes: each test reads the vectors files that `mercs2_probe fn-vectors`
//! wrote for the function's specs (`tests/fn_vectors/<va>[_variant].yaml` -> `.vec`), feeds the same inputs to the port's
//! own item and compares every captured output and every call the exe made into the SDK, the allocator and the
//! front-end event post, in order, with every argument word that is not an emulator address.
//!
//! The SDK's objects are a fake world the specs poke into free `.bss` (objects at `0x01300000 + 0x100*k` whose first word
//! is a shared vtable; the vtable slot at byte offset `S` of table `t` holds the stub `0x0D200000 + 0x10000*t + 4*S`), so a
//! recorded call names its slot by its stub and its `this` by a fixed address the port is handed the same way.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<name>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<name>.vec`.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_net::game_list::SdkHost;

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases of `v`, every one of which must have returned; `rows` is how many the file holds.
    pub fn all_returned(v: &Vectors, rows: usize) -> Vec<&Case> {
        assert_eq!(v.cases.len(), rows, "the vectors file holds {rows} rows");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
        }
        v.cases.iter().collect()
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// What one stub of a spec stands for, in the order the spec lists them.
    #[derive(Clone, Copy, Debug)]
    pub enum Stub {
        /// `0x96DAC0`.
        Core,
        /// A vtable slot at byte offset `slot`, taking `words` stack/register words including `this`.
        V { slot: u32, words: usize },
        /// `0x9B2CC0(obj)`.
        Release,
        /// `0x9BD950(kind, name, flag)`.
        Create,
        /// `0x9884A0(kind, a, b)`.
        Message,
        /// `0x84ACD0` with `esi` = the block.
        Free,
    }

    /// One call: what it was and the words it was made with (`this` first for a slot).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Ev {
        Core,
        V { slot: u32, words: Vec<u32> },
        Release(u32),
        Create([u32; 3]),
        Message([u32; 3]),
        Free(u32),
    }

    /// Decode a `calls` output (the layout `mercs2_probe`'s `fn_vectors` module doc gives: `u32 count`, then per call `u32
    /// stub index, u32 return address`, then one word per declared argument).
    pub fn decode(out: &[u8], stubs: &[Stub]) -> Vec<Ev> {
        let n = word(out, 0) as usize;
        // A call is at least its stub index and return address: a count the capture cannot hold sizes nothing.
        assert!(n <= (out.len() - 4) / 8, "{n} calls in a capture of {} bytes", out.len());
        let mut at = 4;
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            let stub = stubs[word(out, at) as usize];
            at += 8;
            let mut take = |count: usize| -> Vec<u32> {
                let w = (0..count).map(|i| word(out, at + 4 * i)).collect();
                at += 4 * count;
                w
            };
            v.push(match stub {
                Stub::Core => Ev::Core,
                Stub::V { slot, words } => Ev::V { slot, words: take(words) },
                Stub::Release => Ev::Release(take(1)[0]),
                Stub::Create => {
                    let w = take(3);
                    Ev::Create([w[0], w[1], w[2]])
                }
                Stub::Message => {
                    let w = take(3);
                    Ev::Message([w[0], w[1], w[2]])
                }
                Stub::Free => Ev::Free(take(1)[0]),
            });
        }
        assert_eq!(at, out.len(), "the calls output is decoded to its end");
        v
    }

    /// The SDK as the spec's stubs answered it: `answer(this, slot, n)` is the answer to the n-th call (from 0) of
    /// `slot` on `this`; `core` is what `0x96DAC0` returned; `create` answers `0x9BD950` one value per call.
    pub struct Fake<'a> {
        pub core: u32,
        pub answer: Box<dyn FnMut(u32, u32, usize) -> u64 + 'a>,
        pub create: Vec<u32>,
        pub message: u32,
        pub logins: Vec<(u32, [u8; 32], u32)>,
        pub ev: Vec<Ev>,
        counts: std::collections::HashMap<(u32, u32), usize>,
        creates: usize,
    }

    impl<'a> Fake<'a> {
        pub fn new(core: u32, answer: impl FnMut(u32, u32, usize) -> u64 + 'a) -> Fake<'a> {
            Fake { core, answer: Box::new(answer), create: Vec::new(), message: 0, logins: Vec::new(), ev: Vec::new(), counts: Default::default(), creates: 0 }
        }
    }

    impl SdkHost for Fake<'_> {
        fn core(&mut self) -> u32 {
            self.ev.push(Ev::Core);
            self.core
        }

        fn vcall(&mut self, this: u32, slot: u32, args: &[u32]) -> u64 {
            let mut words = vec![this];
            words.extend_from_slice(args);
            self.ev.push(Ev::V { slot, words });
            let n = self.counts.entry((this, slot)).or_insert(0);
            let nth = *n;
            *n += 1;
            (self.answer)(this, slot, nth)
        }

        fn release(&mut self, obj: u32) {
            self.ev.push(Ev::Release(obj));
        }

        fn create(&mut self, kind: u32, name: u32, flag: u32) -> u32 {
            self.ev.push(Ev::Create([kind, name, flag]));
            let r = self.create[self.creates];
            self.creates += 1;
            r
        }

        fn message(&mut self, kind: u32, a: u32, b: u32) -> u32 {
            self.ev.push(Ev::Message([kind, a, b]));
            self.message
        }

        fn auth_login(&mut self, name_global: u32, password: &[u8; 32], mode: u32) {
            self.logins.push((name_global, *password, mode));
        }
    }

    /// Compare the port's calls with the exe's, call by call.
    pub fn same_calls(case: u32, port: &[Ev], exe: &[Ev]) {
        assert_eq!(port.len(), exe.len(), "case {case}: the number of calls\nport {port:?}\nexe  {exe:?}");
        for (i, (p, e)) in port.iter().zip(exe).enumerate() {
            assert_eq!(p, e, "case {case}: call {i}");
        }
    }
}

use mercs2_net::account::{self, AccountGlobals, FrontEnd, LoginScreen};
use mercs2_net::game_list::{self, Handler};
use mercs2_formats::fn_vectors::End;
use support::{all_returned, decode, load, same_calls, word, Ev, Fake, Stub};

fn handler(addr: u32, bytes: &[u8]) -> Handler {
    Handler { addr, bytes: bytes.try_into().expect("the global is the handler's 0x58 bytes") }
}

/// One destructor: `self` = ecx, `flags` = `[esp+4]`, the 0x58-byte object, then `eax`, the object's bytes and the free calls.
fn check_destructor(text: &str, function: &str, run: impl Fn(&mut Handler, u32) -> game_list::Destroyed) {
    let v = load(text, function);
    let cases = all_returned(&v, 16);
    let mut freed = 0;
    for c in cases {
        let mut obj = handler(c.input_u32(0), &c.inputs[2]);
        let got = run(&mut obj, c.input_u32(1));
        assert_eq!(got.this, c.output_u32(0), "case {}: eax", c.index);
        assert_eq!(obj.bytes.to_vec(), c.outputs[1], "case {}: the object's bytes", c.index);
        let exe = decode(&c.outputs[2], &[Stub::Free]);
        let port: Vec<Ev> = if got.freed { vec![Ev::Free(obj.addr)] } else { vec![] };
        same_calls(c.index, &port, &exe);
        freed += usize::from(got.freed);
    }
    assert!(freed > 0 && freed < 16, "both arms of the flag test are reached");
}

/// `0x843560`: the base handler class's destructor (vtable `0xBE2A2C`).
#[test]
fn fn_00843560_destroy_be2a2c() {
    check_destructor(include_str!("fn_vectors/00843560.vec"), "0x00843560", game_list::destroy_be2a2c);
}

/// `0x843590`: the destructor of the class with vtable `0xBE2AE0`.
#[test]
fn fn_00843590_destroy_be2ae0() {
    check_destructor(include_str!("fn_vectors/00843590.vec"), "0x00843590", game_list::destroy_be2ae0);
}

/// `0x8435B0`: the destructor of the class with vtable `0xBE2B24`.
#[test]
fn fn_008435b0_destroy_be2b24() {
    check_destructor(include_str!("fn_vectors/008435b0.vec"), "0x008435b0", game_list::destroy_be2b24);
}

/// `0x8435F0`: the destructor of the three-vtable handler.
#[test]
fn fn_008435f0_destroy_three_vtables() {
    check_destructor(include_str!("fn_vectors/008435f0.vec"), "0x008435f0", game_list::destroy_three_vtables);
}

/// `0x843620`: the destructor of the class with vtable `0xBE2910`.
#[test]
fn fn_00843620_destroy_be2910() {
    check_destructor(include_str!("fn_vectors/00843620.vec"), "0x00843620", game_list::destroy_be2910);
}

/// `0x8444A0`: forward to the FESL core's sub-object.
#[test]
fn fn_008444a0_forward_to_core_sub() {
    let v = load(include_str!("fn_vectors/008444a0.vec"), "0x008444a0");
    let stubs = [Stub::Core, Stub::V { slot: 0x40, words: 1 }, Stub::V { slot: 0x38, words: 2 }];
    for c in all_returned(&v, 16) {
        let mut host = Fake::new(0x0130_0000, |_, slot, _| if slot == 0x40 { 0x0130_0100 } else { 0 });
        game_list::forward_to_core_sub(&mut host, c.input_u32(0));
        same_calls(c.index, &host.ev, &decode(&c.outputs[0], &stubs));
    }
}

/// `0x843F60`: the game-slot clear, in four variants (count 0, negative, three slots, the list gone at the end).
#[test]
fn fn_00843f60_clear_game_slots() {
    let stubs = [
        Stub::Core,
        Stub::V { slot: 0x3C, words: 1 },
        Stub::V { slot: 0x20, words: 1 },
        Stub::V { slot: 0x24, words: 2 },
        Stub::V { slot: 0x14, words: 1 },
        Stub::V { slot: 0x24, words: 1 },
        Stub::V { slot: 0x30, words: 15 },
    ];
    let (core, list, g1, g2) = (0x0130_0000u32, 0x0130_0100u32, 0x0130_0400u32, 0x0130_0500u32);
    // (text, rows, the answer to the count call, the games the list gives out, the answers of core's +0x3C in order)
    type Answer = Vec<u32>;
    let variants: [(&str, Answer, Answer, Answer, Vec<u64>); 4] = [
        (include_str!("fn_vectors/00843f60_n0.vec"), vec![0], vec![], vec![], vec![]),
        (include_str!("fn_vectors/00843f60_n_neg.vec"), vec![-5i32 as u32], vec![], vec![], vec![]),
        (include_str!("fn_vectors/00843f60_n3.vec"), vec![3], vec![g1, 0, g2], vec![], vec![]),
        (
            include_str!("fn_vectors/00843f60_n1_nolist.vec"),
            vec![1],
            vec![g1],
            vec![],
            vec![u64::from(list), u64::from(list), 0],
        ),
    ];
    let mut stores = 0;
    for (text, count, games, _unused, lists) in variants {
        let v = load(text, "0x00843f60");
        for c in all_returned(&v, 5) {
            let mut h = handler(c.input_u32(0), &c.inputs[1]);
            let mut host = Fake::new(core, |this, slot, n| match (this, slot) {
                (_, 0x3C) if !lists.is_empty() => lists[n],
                (_, 0x3C) => u64::from(list),
                (_, 0x20) => u64::from(count[0]),
                (_, 0x24) if this == list => u64::from(games[n]),
                _ => 0,
            });
            game_list::clear_game_slots(&mut host, &mut h);
            assert_eq!(h.bytes.to_vec(), c.outputs[0], "case {}: the handler's bytes", c.index);
            same_calls(c.index, &host.ev, &decode(&c.outputs[1], &stubs));
            stores += usize::from(word(&c.outputs[0], 8) == count[0]);
        }
    }
    assert_eq!(stores, 20, "+8 holds the count after every row");
}

/// The SDK object `0x844000` and `0x844060` make, and the filter object `0x8440F0` opens, as the specs' stubs hand them out.
const SDK_OBJECT: u32 = 0x0130_0100;
const FILTER: u32 = 0x0130_0200;
/// What the final slot `+0xAC` answers in the specs.
const FINAL_ANSWER: u64 = 0x1234_5678;

/// The three entries of the filter table the specs poke at `0x01320000` (kind, w1, count, w3, array) and their value arrays at
/// `0x01320100`.
const FILTER_VALUES_0: [u32; 2] = [0xAAAA, 0xBBBB];
const FILTER_VALUES_1: [u32; 1] = [0xCCCC];
const FILTER_VALUES_2: [u32; 0] = [];

fn filter_table() -> [game_list::FilterEntry<'static>; 3] {
    [
        game_list::FilterEntry { kind: 1, w1: 0x11, w3: 0x22, values: &FILTER_VALUES_0 },
        game_list::FilterEntry { kind: 3, w1: 0x33, w3: 0x44, values: &FILTER_VALUES_1 },
        game_list::FilterEntry { kind: 0, w1: 0x55, w3: 0x66, values: &FILTER_VALUES_2 },
    ]
}

/// The table word of a case: 0 is no table, the poked address is the table above.
fn table_of(word: u32) -> Option<[game_list::FilterEntry<'static>; 3]> {
    match word {
        0 => None,
        0x0132_0000 => Some(filter_table()),
        other => panic!("the spec gives no table at 0x{other:08X}"),
    }
}

fn sdk_stubs_844000() -> Vec<Stub> {
    vec![
        Stub::Release,
        Stub::Create,
        Stub::V { slot: 0x84, words: 2 },
        Stub::V { slot: 0x14, words: 2 },
        Stub::V { slot: 0x24, words: 3 },
        Stub::V { slot: 0xAC, words: 1 },
    ]
}

/// `0x844000`: release the old SDK object, make a new one, set it up and answer its final slot.
#[test]
fn fn_00844000_restart_sdk_object() {
    let v = load(include_str!("fn_vectors/00844000.vec"), "0x00844000");
    let stubs = sdk_stubs_844000();
    let mut released = 0;
    for c in all_returned(&v, 12) {
        let mut h = handler(c.input_u32(0), &c.inputs[1]);
        let mut host = Fake::new(0x0130_0000, |_, slot, _| if slot == 0xAC { FINAL_ANSWER } else { 0 });
        host.create = vec![SDK_OBJECT];
        let eax = game_list::restart_sdk_object(&mut host, &mut h);
        assert_eq!(u64::from(eax), u64::from(c.output_u32(0)), "case {}: eax", c.index);
        assert_eq!(h.bytes.to_vec(), c.outputs[1], "case {}: the handler's bytes", c.index);
        same_calls(c.index, &host.ev, &decode(&c.outputs[2], &stubs));
        released += usize::from(matches!(host.ev.first(), Some(Ev::Release(_))));
    }
    assert!(released > 0 && released < 12, "both arms of the old-object test are reached");
}

/// `0x844060`: the same with a filter table, in three variants (filters open, the object cannot be made, a filter does not open).
#[test]
fn fn_00844060_restart_sdk_object_with_filters() {
    let mut stubs = sdk_stubs_844000();
    stubs.extend([Stub::V { slot: 0x40, words: 1 }, Stub::V { slot: 0x34, words: 5 }, Stub::V { slot: 0x0C, words: 2 }]);
    let variants = [
        (include_str!("fn_vectors/00844060_ok.vec"), SDK_OBJECT, FILTER),
        (include_str!("fn_vectors/00844060_nocreate.vec"), 0, FILTER),
        (include_str!("fn_vectors/00844060_fail.vec"), SDK_OBJECT, 0),
    ];
    let mut filtered = 0;
    for (text, made, opened) in variants {
        let v = load(text, "0x00844060");
        for c in all_returned(&v, 9) {
            let mut h = handler(c.input_u32(0), &c.inputs[3]);
            let mut host = Fake::new(0x0130_0000, |_, slot, _| match slot {
                0xAC => FINAL_ANSWER,
                0x34 => u64::from(opened),
                _ => 0,
            });
            host.create = vec![made];
            let table = table_of(c.input_u32(2));
            let eax = game_list::restart_sdk_object_with_filters(
                &mut host,
                &mut h,
                c.input_u32(1) as i32,
                table.as_ref().map(|t| &t[..]),
            );
            assert_eq!(u64::from(eax), u64::from(c.output_u32(0)), "case {}: eax", c.index);
            assert_eq!(h.bytes.to_vec(), c.outputs[1], "case {}: the handler's bytes", c.index);
            same_calls(c.index, &host.ev, &decode(&c.outputs[2], &stubs));
            filtered += host.ev.iter().filter(|e| matches!(e, Ev::V { slot: 0x34, .. })).count();
        }
    }
    assert!(filtered > 0, "the filter walk is reached");
}

/// `0x8440F0`: the filter table walk, in three variants (every filter opens, the second does not, the first does not).
#[test]
fn fn_008440f0_apply_filters() {
    let stubs = [Stub::V { slot: 0x40, words: 1 }, Stub::V { slot: 0x34, words: 5 }, Stub::V { slot: 0x0C, words: 2 }];
    let variants: [(&str, Vec<u64>); 3] = [
        (include_str!("fn_vectors/008440f0_ok.vec"), vec![u64::from(FILTER); 3]),
        (include_str!("fn_vectors/008440f0_fail2.vec"), vec![u64::from(FILTER), 0]),
        (include_str!("fn_vectors/008440f0_fail1.vec"), vec![0]),
    ];
    let (mut trues, mut falses) = (0, 0);
    for (text, opens) in variants {
        let v = load(text, "0x008440f0");
        for c in all_returned(&v, 7) {
            let mut h = handler(c.input_u32(1), &c.inputs[3]);
            let mut host = Fake::new(0x0130_0000, |_, slot, n| if slot == 0x34 { opens[n] } else { 0 });
            let table = table_of(c.input_u32(0));
            let got = game_list::apply_filters(&mut host, &h, table.as_ref().map(|t| &t[..]), c.input_u32(2) as i32);
            assert_eq!(u8::from(got), (c.output_u32(0) & 0xFF) as u8, "case {}: al", c.index);
            same_calls(c.index, &host.ev, &decode(&c.outputs[1], &stubs));
            trues += usize::from(got);
            falses += usize::from(!got);
            h.set_word(0, 0);
        }
    }
    assert!(trues > 0 && falses > 0, "both answers are reached");
}

/// `0x844540`: each game's id and name to the listener (counts 0 to 3, NULL entries, two and three games).
#[test]
fn fn_00844540_forward_game_ids() {
    let v = load(include_str!("fn_vectors/00844540.vec"), "0x00844540");
    let stubs = [Stub::V { slot: 0x38, words: 1 }, Stub::V { slot: 0x34, words: 1 }, Stub::V { slot: 0x1C, words: 4 }];
    // The arrays the spec pokes: 0x01320200 = K4, NULL, K5, K6, 0x01320220 = NULL, K5, K6 and 0x01320240 = K4, K5, K6.
    let (k4, k5, k6) = (0x0130_0400u32, 0x0130_0500u32, 0x0130_0600u32);
    let first = [k4, 0, k5, k6];
    let second = [0, k5, k6];
    let third = [k4, k5, k6];
    // The id calls leave edx = the stub's address (0x0D2100E0, table B slot +0x38).
    const STUB_38_B: u64 = 0x0D21_00E0;
    for c in all_returned(&v, 8) {
        // The exe's `ecx` is the handler's `+4` sub-object, a block at 0x01310000 here: the handler is 4 bytes below it.
        let mut bytes = [0u8; game_list::HANDLER_LEN];
        bytes[4..].copy_from_slice(&c.inputs[4][..game_list::HANDLER_LEN - 4]);
        let h = Handler { addr: c.input_u32(0) - 4, bytes };
        let games: &[u32] = match c.input_u32(1) {
            0x0132_0200 => &first,
            0x0132_0220 => &second,
            0x0132_0240 => &third,
            0 => &[],
            other => panic!("the spec pokes no array at 0x{other:08X}"),
        };
        let count = c.input_u32(2) as usize;
        assert!(count <= games.len(), "case {}: {count} games", c.index);
        let (mut ids, mut names) = (0, 0);
        let mut host = Fake::new(0x0130_0000, |_, slot, _| match slot {
            0x38 => {
                ids += 1;
                (STUB_38_B << 32) | [0x1111, 0x2222, 0x3333][ids - 1]
            }
            0x34 => {
                names += 1;
                [0x4444, 0x5555, 0x6666][names - 1]
            }
            _ => 0,
        });
        game_list::forward_game_ids(&mut host, &h, &games[..count]);
        same_calls(c.index, &host.ev, &decode(&c.outputs[0], &stubs));
    }
}

/// `0x8444C0`: the USERID message.
#[test]
fn fn_008444c0_send_userid() {
    let v = load(include_str!("fn_vectors/008444c0.vec"), "0x008444c0");
    let stubs = [
        Stub::Message,
        Stub::Core,
        Stub::V { slot: 0x58, words: 1 },
        Stub::V { slot: 0x24, words: 1 },
        Stub::V { slot: 0x38, words: 1 },
        Stub::V { slot: 0x3C, words: 4 },
        Stub::V { slot: 0x40, words: 1 },
        Stub::V { slot: 0x2C, words: 5 },
    ];
    for c in all_returned(&v, 30) {
        let mut host = Fake::new(0x0130_0000, |_, slot, _| match slot {
            0x58 => 0x0130_0100,
            0x24 => 0x0130_0200,
            // The id call leaves edx = the vtable address 0x01301000 it loaded before the call.
            0x38 => (0x0130_1000u64 << 32) | 0x1234,
            0x40 => 0x0130_0300,
            _ => 0,
        });
        host.message = 0x0130_0C00;
        game_list::send_userid(&mut host, c.input_u32(0), c.input_u32(1));
        same_calls(c.index, &host.ev, &decode(&c.outputs[0], &stubs));
    }
}

/// What the front end's invoke `0x61C550` was called with: `esi`, `edi`, the argument array's bytes, the count and the flag.
#[derive(Debug, PartialEq, Eq)]
struct Invoke {
    movie: u32,
    name: u32,
    array: Vec<u8>,
    count: u32,
    flag: u32,
}

/// Decode a `calls` output of a spec whose only stub is `0x61C550` with `array_len` bytes behind its array argument
/// (the arguments are `esi`, `edi`, the array's address, its bytes, the count, the flag).
fn decode_invokes(out: &[u8], array_len: usize) -> Vec<Invoke> {
    let n = word(out, 0) as usize;
    assert!(n <= (out.len() - 4) / 8, "{n} invokes in a capture of {} bytes", out.len());
    let mut at = 4;
    let mut v = Vec::new();
    for _ in 0..n {
        assert_eq!(word(out, at), 0, "the only stub is the invoke");
        at += 8;
        let (movie, name) = (word(out, at), word(out, at + 4));
        at += 12;
        let array = out[at..at + array_len].to_vec();
        at += array_len;
        v.push(Invoke { movie, name, array, count: word(out, at), flag: word(out, at + 4) });
        at += 8;
    }
    assert_eq!(at, out.len(), "the calls output is decoded to its end");
    v
}

/// The front end as the specs poked it: the movie word `[[0x1176054] + 0xA884]` is 0x777. Each call keeps its words; a word the
/// exe wrote is compared, a word it did not (`None`) is not.
struct FakeFrontEnd {
    calls: Vec<InvokeCall>,
}

/// One call the port made: movie, name, the argument words, count, flag.
type InvokeCall = (u32, u32, Vec<Option<u32>>, u32, u32);

impl FrontEnd for FakeFrontEnd {
    fn movie(&mut self) -> u32 {
        0x777
    }

    fn invoke(&mut self, movie: u32, name: u32, args: &[Option<u32>], count: u32, flag: u32) {
        self.calls.push((movie, name, args.to_vec(), count, flag));
    }
}

fn same_invokes(case: u32, port: &FakeFrontEnd, exe: &[Invoke]) {
    assert_eq!(port.calls.len(), exe.len(), "case {case}: the number of front-end calls");
    for (i, ((movie, name, args, count, flag), e)) in port.calls.iter().zip(exe).enumerate() {
        assert_eq!((*movie, *name, *count, *flag), (e.movie, e.name, e.count, e.flag), "case {case}: call {i}");
        for (w, arg) in args.iter().enumerate() {
            if let Some(value) = arg {
                assert_eq!(*value, word(&e.array, 4 * w), "case {case}: call {i} argument word {w}");
            }
        }
    }
}

fn account_inputs(region: &[u8]) -> AccountGlobals {
    AccountGlobals { bytes: region.try_into().expect("the region is 0x47 bytes") }
}

fn screen_of(bytes: &[u8]) -> LoginScreen {
    LoginScreen { bytes: bytes.try_into().expect("the screen is 0x18 bytes") }
}

/// `0x848900`: clear the account and post the event.
#[test]
fn fn_00848900_clear_account() {
    let v = load(include_str!("fn_vectors/00848900.vec"), "0x00848900");
    for c in all_returned(&v, 8) {
        let mut screen = screen_of(&c.inputs[2]);
        let mut globals = account_inputs(&c.inputs[3]);
        let mut fe = FakeFrontEnd { calls: Vec::new() };
        account::clear_account(&mut screen, &mut globals, &mut fe, c.input_u32(1));
        assert_eq!(screen.bytes.to_vec(), c.outputs[0], "case {}: the screen's bytes", c.index);
        assert_eq!(globals.bytes.to_vec(), c.outputs[1], "case {}: the account region", c.index);
        same_invokes(c.index, &fe, &decode_invokes(&c.outputs[2], 4));
    }
}

/// `0x848CA0`: the account changed (empty and non-empty names).
#[test]
fn fn_00848ca0_account_changed() {
    let v = load(include_str!("fn_vectors/00848ca0.vec"), "0x00848ca0");
    let mut empty = 0;
    for c in all_returned(&v, 9) {
        let mut screen = screen_of(&c.inputs[1]);
        let mut globals = account_inputs(&c.inputs[2]);
        empty += usize::from(globals.bytes[account::OFF_NAME] == 0);
        let mut fe = FakeFrontEnd { calls: Vec::new() };
        account::account_changed(&mut screen, &mut globals, &mut fe);
        assert_eq!(screen.bytes.to_vec(), c.outputs[0], "case {}: the screen's bytes", c.index);
        assert_eq!(globals.bytes.to_vec(), c.outputs[1], "case {}: the account region", c.index);
        same_invokes(c.index, &fe, &decode_invokes(&c.outputs[2], 12));
    }
    assert!(empty > 0 && empty < 9, "both arms of the name test are reached");
}

/// `0x848430`: the `A&B` flags; a string with no `&` is the exe's fault.
#[test]
fn fn_00848430_parse_and_flags() {
    let v = load(include_str!("fn_vectors/00848430.vec"), "0x00848430");
    assert_eq!(v.cases.len(), 17);
    let (mut faults, mut returned) = (0, 0);
    for c in &v.cases {
        let mut globals = account_inputs(&c.inputs[1]);
        let got = account::parse_and_flags(&mut globals, &c.inputs[0]);
        match c.end {
            End::Returned => {
                assert_eq!(got, Some(true), "case {}: the answer", c.index);
                assert_eq!((c.output_u32(0) & 0xFF) as u8, 1, "case {}: al", c.index);
                assert_eq!(globals.bytes.to_vec(), c.outputs[1], "case {}: the account region", c.index);
                returned += 1;
            }
            End::Fault => {
                assert_eq!(got, None, "case {}: the exe faults on a string with no '&'", c.index);
                assert!(c.detail.contains("0x0084845B") || c.detail.contains("0x0084845b"), "case {}: {}", c.index, c.detail);
                faults += 1;
            }
            other => panic!("case {}: unexpected end {other:?}", c.index),
        }
    }
    assert_eq!((returned, faults), (15, 2));
}

/// `0x8484D0`: the password global and the login request.
#[test]
fn fn_008484d0_store_password() {
    let v = load(include_str!("fn_vectors/008484d0.vec"), "0x008484d0");
    for c in all_returned(&v, 7) {
        let mut globals = account_inputs(&c.inputs[1]);
        let mut host = Fake::new(0x0130_0000, |_, _, _| 0);
        let got = account::store_password(&mut host, &mut globals, &c.inputs[0]);
        assert_eq!(u8::from(got), (c.output_u32(0) & 0xFF) as u8, "case {}: al", c.index);
        assert_eq!(globals.bytes.to_vec(), c.outputs[1], "case {}: the account region", c.index);
        // The exe's calls: the getter 0x96DAD0 (no words), then slot +0x44 (this, name, the local copy's address, its bytes, mode).
        let out = &c.outputs[2];
        assert_eq!(word(out, 0), 2, "case {}: two calls", c.index);
        assert_eq!(word(out, 4), 0, "case {}: the getter first", c.index);
        let at = 12;
        assert_eq!(word(out, at), 1, "case {}: then slot +0x44", c.index);
        let (this, name, _addr) = (word(out, at + 8), word(out, at + 12), word(out, at + 16));
        let copy = &out[at + 20..at + 52];
        let mode = word(out, at + 52);
        assert_eq!(this, 0x0130_0000, "case {}: the login service", c.index);
        assert_eq!(host.logins.len(), 1, "case {}: one login request", c.index);
        let (port_name, port_copy, port_mode) = host.logins[0];
        assert_eq!((port_name, port_mode), (name, mode), "case {}: the request's words", c.index);
        let len = c.inputs[0].iter().position(|&b| b == 0).expect("a NUL in the input");
        assert_eq!(&port_copy[..=len], &copy[..=len], "case {}: the local copy up to its NUL", c.index);
    }
}

/// `0x843640`: the lobby start (the server name's copy and the SDK object restart it ends with).
#[test]
fn fn_00843640_start_lobby() {
    let v = load(include_str!("fn_vectors/00843640.vec"), "0x00843640");
    let mut stubs = vec![Stub::Core, Stub::Release, Stub::Create];
    stubs.extend([
        Stub::V { slot: 0x3C, words: 1 },
        Stub::V { slot: 0x04, words: 2 },
        Stub::V { slot: 0x58, words: 1 },
        Stub::V { slot: 0x1C, words: 13 },
        Stub::V { slot: 0x60, words: 1 },
        Stub::V { slot: 0x84, words: 2 },
        Stub::V { slot: 0x14, words: 2 },
        Stub::V { slot: 0x24, words: 3 },
        Stub::V { slot: 0xAC, words: 1 },
    ]);
    for c in all_returned(&v, 12) {
        let exe = decode(&c.outputs[1], &stubs);
        // The handler's address is the word the first slot +4 call carries; the 9th argument of slot +0x1C is the address of a
        // stack local, which the port passes as 0.
        let addr = match &exe[2] {
            Ev::V { slot: 4, words } => words[1],
            other => panic!("case {}: the third call is slot +4, not {other:?}", c.index),
        };
        let exe: Vec<Ev> = exe
            .into_iter()
            .map(|e| match e {
                Ev::V { slot: 0x1C, mut words } => {
                    words[9] = 0;
                    Ev::V { slot: 0x1C, words }
                }
                other => other,
            })
            .collect();
        let mut h = handler(addr, &c.inputs[0]);
        let mut host = Fake::new(0x0130_0000, |_, slot, _| match slot {
            0x3C => 0x0130_0100,
            0x58 => 0x0130_0200,
            0xAC => FINAL_ANSWER,
            _ => 0,
        });
        host.create = vec![0x0130_0300];
        let eax = game_list::start_lobby(&mut host, &mut h, &c.inputs[1]);
        assert_eq!(eax, c.output_u32(2), "case {}: eax", c.index);
        assert_eq!(h.bytes.to_vec(), c.outputs[0], "case {}: the handler's bytes", c.index);
        same_calls(c.index, &host.ev, &exe);
    }
}
