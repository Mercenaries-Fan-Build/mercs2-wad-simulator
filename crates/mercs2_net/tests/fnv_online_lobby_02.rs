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

        // The functions tested with this host make none of the calls below; the others use `record::Host`.
        fn vcall_data(&mut self, _: u32, _: u32, _: &[mercs2_net::game_list::Arg<'_>]) -> u64 {
            unreachable!("no call with pointed bytes")
        }

        fn login_service(&mut self) -> u32 {
            unreachable!("no login service")
        }

        fn string_buffer(&mut self, _: u32) -> u32 {
            unreachable!("no string buffer")
        }

        fn string_buffer_drop(&mut self, _: u32) {
            unreachable!("no string buffer")
        }

        fn persona(&mut self, _: u32) -> u32 {
            unreachable!("no persona record")
        }

        fn persona_drop(&mut self, _: u32) {
            unreachable!("no persona record")
        }

        fn result_failed(&mut self, _: u32) -> bool {
            unreachable!("no result object")
        }

        fn result_value(&mut self, _: u32, _: u32, _: u32) -> Vec<u8> {
            unreachable!("no result object")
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
use mercs2_net::game_list::{self, Arg, Handler};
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

/// One call the port made: movie, name, the argument words, count, flag. A word the exe leaves as it was is `None`.
type InvokeCall = (u32, u32, Vec<Option<u32>>, u32, u32);

impl FrontEnd for FakeFrontEnd {
    fn movie(&mut self) -> u32 {
        0x777
    }

    fn invoke(&mut self, movie: u32, name: u32, args: &[Arg<'_>], count: u32, flag: u32) {
        let args = args
            .iter()
            .map(|a| match a {
                Arg::Unset => None,
                Arg::Word(w) => Some(*w),
                Arg::Data(_) => unreachable!("these events point at no bytes"),
            })
            .collect();
        self.calls.push((movie, name, args, count, flag));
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

/// The host, the front end and the decoder of the functions whose calls point at bytes: the port's calls go into one
/// log, in order, and the exe's recorded calls are read into the same shape.
mod record {
    use mercs2_formats::fn_vectors::Case;
    use mercs2_net::account::FrontEnd;
    use mercs2_net::game_list::{Arg, SdkHost};
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::support::word;

    /// One argument word the port gave.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Word {
        Unset,
        Value(u32),
        Data(Vec<u8>),
    }

    fn own(args: &[Arg<'_>]) -> Vec<Word> {
        args.iter()
            .map(|a| match a {
                Arg::Unset => Word::Unset,
                Arg::Word(w) => Word::Value(*w),
                Arg::Data(d) => Word::Data(d.to_vec()),
            })
            .collect()
    }

    pub fn words(values: &[u32]) -> Vec<Word> {
        values.iter().map(|&w| Word::Value(w)).collect()
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Call {
        Core,
        V { this: u32, slot: u32, args: Vec<Word> },
        LoginService,
        BufferNew(u32),
        BufferDrop(u32),
        Persona(u32),
        PersonaDrop(u32),
        Failed(u32),
        Value { result: u32, key: u32, length: u32 },
        Invoke { movie: u32, name: u32, args: Vec<Word>, count: u32, flag: u32 },
    }

    pub type Log = Rc<RefCell<Vec<Call>>>;

    pub struct Host<'a> {
        pub log: Log,
        /// The answer to a virtual call: `this`, the slot.
        pub answer: Box<dyn FnMut(u32, u32) -> u64 + 'a>,
        /// What `0x96F8A0` answers.
        pub failed: bool,
        /// The block `0x96FA20` leaves, cut or zero-filled to the length asked for.
        pub value: Vec<u8>,
    }

    /// The addresses the specs' stubs hand out.
    pub const CORE: u32 = 0x0130_0000;
    pub const SERVICE: u32 = 0x0130_0100;
    /// What the port's host hands out for the SDK objects the exe builds on its own stack.
    pub const BUFFER: u32 = 0xB0FF;
    pub const PERSONA: u32 = 0x9E50;

    impl Host<'_> {
        pub fn new(log: &Log) -> Self {
            Host { log: log.clone(), answer: Box::new(|_, _| 0), failed: false, value: Vec::new() }
        }

        fn push(&self, call: Call) {
            self.log.borrow_mut().push(call);
        }
    }

    impl SdkHost for Host<'_> {
        fn core(&mut self) -> u32 {
            self.push(Call::Core);
            CORE
        }
        fn vcall(&mut self, this: u32, slot: u32, args: &[u32]) -> u64 {
            self.push(Call::V { this, slot, args: words(args) });
            (self.answer)(this, slot)
        }
        fn vcall_data(&mut self, this: u32, slot: u32, args: &[Arg<'_>]) -> u64 {
            self.push(Call::V { this, slot, args: own(args) });
            (self.answer)(this, slot)
        }
        fn login_service(&mut self) -> u32 {
            self.push(Call::LoginService);
            SERVICE
        }
        fn string_buffer(&mut self, size: u32) -> u32 {
            self.push(Call::BufferNew(size));
            BUFFER
        }
        fn string_buffer_drop(&mut self, buffer: u32) {
            self.push(Call::BufferDrop(buffer));
        }
        fn persona(&mut self, name_global: u32) -> u32 {
            self.push(Call::Persona(name_global));
            PERSONA
        }
        fn persona_drop(&mut self, persona: u32) {
            self.push(Call::PersonaDrop(persona));
        }
        fn result_failed(&mut self, result: u32) -> bool {
            self.push(Call::Failed(result));
            self.failed
        }
        fn result_value(&mut self, result: u32, key: u32, length: u32) -> Vec<u8> {
            self.push(Call::Value { result, key, length });
            let mut block = self.value.clone();
            assert!(length <= 0x40, "a text of at most 64 bytes, not {length}");
            block.resize(length as usize, 0);
            block
        }
        fn release(&mut self, _: u32) {
            unreachable!("no SDK object is released")
        }
        fn create(&mut self, _: u32, _: u32, _: u32) -> u32 {
            unreachable!("no SDK object is made")
        }
        fn message(&mut self, _: u32, _: u32, _: u32) -> u32 {
            unreachable!("no message is made")
        }
        fn auth_login(&mut self, _: u32, _: &[u8; 32], _: u32) {
            unreachable!("no password request")
        }
    }

    /// The front end as the specs poked it: the movie word `[[0x1176054] + 0xA884]` is 0x777.
    pub struct Movie(pub Log);

    impl FrontEnd for Movie {
        fn movie(&mut self) -> u32 {
            0x777
        }
        fn invoke(&mut self, movie: u32, name: u32, args: &[Arg<'_>], count: u32, flag: u32) {
            self.0.borrow_mut().push(Call::Invoke { movie, name, args: own(args), count, flag });
        }
    }

    /// One recorded argument of the exe: the word, and the bytes behind it where the spec records them.
    pub type Recorded = (u32, Vec<u8>);

    /// The exe's calls in the `calls` output `out` of `case`: `(stub index, arguments)`. `stubs[i]` gives, per argument
    /// of stub `i`, how many bytes are recorded behind it (0 for a plain word).
    pub fn exe_calls(case: &Case, out: usize, stubs: &[&[usize]]) -> Vec<(usize, Vec<Recorded>)> {
        let out = &case.outputs[out];
        let n = word(out, 0) as usize;
        assert!(n <= (out.len() - 4) / 8, "case {}: {n} calls in a capture of {} bytes", case.index, out.len());
        let mut at = 4;
        let mut calls = Vec::new();
        for _ in 0..n {
            let stub = word(out, at) as usize;
            at += 8;
            let mut args = Vec::new();
            for &length in stubs[stub] {
                let value = word(out, at);
                at += 4;
                args.push((value, out[at..at + length].to_vec()));
                at += length;
            }
            calls.push((stub, args));
        }
        assert_eq!(at, out.len(), "case {}: the calls output is decoded to its end", case.index);
        calls
    }

    pub fn values(args: &[Recorded]) -> Vec<u32> {
        args.iter().map(|a| a.0).collect()
    }

    /// The port's event against the exe's invoke (`esi`, `edi`, the array's address and bytes, the count, the flag).
    /// An array of `count` elements (or the one word of an event with no argument) is compared word for word: a word
    /// the port leaves unset must be an element's second word, a string's fourth, or the value of an element of type 0.
    /// A pointer to bytes must point into the recorded block, where the bytes and their NUL stand.
    pub fn same_invoke(case: u32, port: &Call, exe: &[Recorded]) {
        let Call::Invoke { movie, name, args, count, flag } = port else {
            panic!("case {case}: the port made {port:?} where the exe posts an event");
        };
        assert_eq!((*movie, *name, *count, *flag), (exe[0].0, exe[1].0, exe[3].0, exe[4].0), "case {case}: the event");
        let (base, block) = (exe[2].0, &exe[2].1);
        assert_eq!(args.len(), if *count == 0 { 1 } else { 4 * *count as usize }, "case {case}: the array's words");
        for (i, arg) in args.iter().enumerate() {
            match arg {
                Word::Value(w) => assert_eq!(*w, word(block, 4 * i), "case {case}: array word {i}"),
                Word::Data(bytes) => {
                    let at = word(block, 4 * i).wrapping_sub(base) as usize;
                    assert_eq!(at % 4, 0, "case {case}: word {i} points {at} bytes past the array");
                    assert_eq!(&block[at..at + bytes.len()], &bytes[..], "case {case}: the text of word {i}");
                    assert_eq!(block[at + bytes.len()], 0, "case {case}: the NUL after the text of word {i}");
                }
                Word::Unset => {
                    let kind = word(block, 4 * (i & !3));
                    let allowed = i % 4 == 1 || (i % 4 == 3 && (kind == 4 || kind == 0)) || (i % 4 == 2 && kind == 0);
                    assert!(allowed, "case {case}: the port leaves word {i} of an element of type {kind} unset");
                }
            }
        }
    }
}

use record::{exe_calls, same_invoke, values, words, Call, Host, Log, Movie, Word};

/// `0x848990`: the account form's message box.
#[test]
fn fn_00848990_account_form_message() {
    let v = load(include_str!("fn_vectors/00848990.vec"), "0x00848990");
    let mut texts = std::collections::HashSet::new();
    for c in all_returned(&v, 15) {
        let mut screen = screen_of(&c.inputs[4]);
        let mut globals = account_inputs(&c.inputs[5]);
        let log = Log::default();
        let field = (c.input_u32(2) != 0).then_some(&c.inputs[6][..]);
        account::account_form_message(&mut screen, &mut globals, &mut Movie(log.clone()), c.input_u32(1), field);
        assert_eq!(screen.bytes.to_vec(), c.outputs[0], "case {}: the screen's bytes", c.index);
        assert_eq!(globals.bytes.to_vec(), c.outputs[1], "case {}: the account region", c.index);
        let exe = exe_calls(c, 2, &[&[0, 0, 96, 0, 0]]);
        let port = log.borrow();
        assert_eq!((port.len(), exe.len()), (1, 1), "case {}: one event", c.index);
        same_invoke(c.index, &port[0], &exe[0].1);
        texts.insert((word(&exe[0].1[2].1, 16), word(&exe[0].1[2].1, 24)));
    }
    assert!(texts.iter().any(|t| t.0 == 0), "the arm with no known field name is reached");
}

/// `0x848AE0` and `0x848BC0`: the login error event, in every row.
fn check_login_error(text: &str, function: &str, rows: usize, screen_at: usize, saved_at: usize, run: LoginError) {
    let v = load(text, function);
    let (mut boxes, mut errors) = (0, 0);
    for c in all_returned(&v, rows) {
        let mut screen = screen_of(&c.inputs[screen_at]);
        let log = Log::default();
        run(&mut screen, &mut Movie(log.clone()), c.input_u32(1), &c.inputs[saved_at]);
        assert_eq!(screen.bytes.to_vec(), c.outputs[0], "case {}: the screen's bytes", c.index);
        let exe = exe_calls(c, 1, &[&[0, 0, 96, 0, 0], &[0, 0, 0, 0]]);
        let port = log.borrow();
        assert_eq!(port.len(), 1, "case {}: one event", c.index);
        let (stub, event) = exe.last().expect("a call");
        assert_eq!(*stub, 0, "case {}: the event comes last", c.index);
        same_invoke(c.index, &port[0], event);
        if exe.len() == 2 {
            // The array constructor: the array posted afterwards, two elements of 16 bytes.
            assert_eq!(values(&exe[0].1), [event[2].0, 16, 2, 0x006C_EA50], "case {}: the elements", c.index);
            boxes += 1;
        } else {
            assert_eq!(exe.len(), 1, "case {}: the event only", c.index);
            errors += 1;
        }
    }
    assert!(boxes > 0 && errors > 0, "both events are reached");
}

type LoginError = fn(&mut LoginScreen, &mut Movie, u32, &[u8]);

/// `0x848AE0`: the login error event, the state stored after it.
#[test]
fn fn_00848ae0_login_error() {
    check_login_error(include_str!("fn_vectors/00848ae0.vec"), "0x00848ae0", 9, 2, 3, |s, m, state, name| {
        account::login_error(s, m, state, name)
    });
}

/// `0x848BC0`: the login error event, the state stored before it.
#[test]
fn fn_00848bc0_login_error_after_state() {
    check_login_error(include_str!("fn_vectors/00848bc0.vec"), "0x00848bc0", 7, 4, 5, |s, m, state, name| {
        account::login_error_after_state(s, m, state, name)
    });
}

/// `0x847FE0`: the login request's callback, with an error and without.
#[test]
fn fn_00847fe0_login_result() {
    let failed = load(include_str!("fn_vectors/00847fe0_failed.vec"), "0x00847fe0");
    let mut ids = std::collections::HashSet::new();
    for c in all_returned(&failed, 14) {
        let log = Log::default();
        let mut host = Host::new(&log);
        host.failed = true;
        let result = account::SdkResult { addr: c.input_u32(0), text: b"", status: word(&c.inputs[2], 0x20) };
        account::login_result(&mut host, &mut Movie(log.clone()), &result, &c.inputs[3]);
        let exe = exe_calls(c, 0, &[&[0, 0, 160, 0, 0], &[0, 0, 0, 0], &[0]]);
        assert_eq!(exe.iter().map(|e| e.0).collect::<Vec<_>>(), [2, 1, 0], "case {}: the exe's calls", c.index);
        assert_eq!(values(&exe[1].1), [exe[2].1[2].0, 16, 2, 0x006C_EA50], "case {}: the elements", c.index);
        let port = log.borrow();
        assert_eq!(port.len(), 2, "case {}: the port's calls", c.index);
        assert_eq!(port[0], Call::Failed(exe[0].1[0].0), "case {}: the error test", c.index);
        same_invoke(c.index, &port[1], &exe[2].1);
        ids.insert(exe[2].1[2].1[32..45].to_vec());
    }
    assert_eq!(ids.len(), 4, "the four message ids are reached");

    let ok = load(include_str!("fn_vectors/00847fe0_ok.vec"), "0x00847fe0");
    for c in all_returned(&ok, 3) {
        let log = Log::default();
        let mut host = Host::new(&log);
        let result = account::SdkResult { addr: c.input_u32(0), text: b"", status: word(&c.inputs[2], 0x20) };
        account::login_result(&mut host, &mut Movie(log.clone()), &result, b"");
        let exe = exe_calls(c, 0, &[&[0, 0, 96, 0, 0], &[0, 0, 0, 0], &[0], &[], &[0, 0, 0, 0]]);
        assert_eq!(exe.iter().map(|e| e.0).collect::<Vec<_>>(), [2, 1, 0, 3, 4], "case {}: the exe's calls", c.index);
        assert_eq!(values(&exe[1].1), [exe[2].1[2].0, 16, 6, 0x006C_EA50], "case {}: the elements", c.index);
        let port = log.borrow();
        assert_eq!(port.len(), 4, "case {}: the port's calls", c.index);
        assert_eq!(port[0], Call::Failed(exe[0].1[0].0), "case {}: the error test", c.index);
        same_invoke(c.index, &port[1], &exe[2].1);
        assert_eq!(port[2], Call::LoginService, "case {}: the service", c.index);
        let request = values(&exe[4].1);
        let expected = Call::V { this: request[0], slot: 0x44, args: words(&request[1..]) };
        assert_eq!(port[3], expected, "case {}: slot +0x44", c.index);
    }
}

/// `0x848D50`: the persona list, positive, zero and negative counts.
#[test]
fn fn_00848d50_login_personas() {
    let stubs: [&[usize]; 8] =
        [&[0], &[0, 0], &[], &[0, 0], &[0, 0], &[0, 0, 0, 0, 0], &[0], &[0, 0, 4, 0, 0]];
    let variants = [
        (include_str!("fn_vectors/00848d50_some.vec"), 2, 2u64),
        (include_str!("fn_vectors/00848d50_one.vec"), 2, 1),
        (include_str!("fn_vectors/00848d50_none.vec"), 2, 0),
        (include_str!("fn_vectors/00848d50_neg.vec"), 1, 0x8000_0000),
    ];
    for (text, rows, count) in variants {
        let v = load(text, "0x00848d50");
        for c in all_returned(&v, rows) {
            let mut globals = account_inputs(&c.inputs[1]);
            let log = Log::default();
            let mut host = Host::new(&log);
            host.answer = Box::new(move |_, slot| match slot {
                4 => count,
                8 => 0x5555,
                _ => 0,
            });
            account::login_personas(&mut host, &mut Movie(log.clone()), &mut globals, c.input_u32(0));
            assert_eq!(globals.bytes.to_vec(), c.outputs[0], "case {}: the account region", c.index);
            let exe = exe_calls(c, 1, &stubs);
            let port = log.borrow();
            assert_eq!(port.len(), exe.len(), "case {}: the number of calls\n{port:?}", c.index);
            // The persona record is a local of the exe: one address in all its calls, the host's token in the port's.
            let record = exe.iter().find(|e| e.0 == 5).map(|e| e.1[0].0);
            for (call, (stub, args)) in port.iter().zip(&exe) {
                let w = values(args);
                let slot = |slot: u32| Call::V { this: w[0], slot, args: words(&w[1..]) };
                let expected = match *stub {
                    0 => slot(4),
                    1 => slot(8),
                    2 => Call::LoginService,
                    3 => slot(0x4C),
                    4 => {
                        assert_eq!(Some(w[1]), record, "case {}: slot +0x48 gets the record", c.index);
                        Call::V { this: w[0], slot: 0x48, args: words(&[record::PERSONA]) }
                    }
                    5 => {
                        assert_eq!(w[2..], [0, 0, 0], "case {}: the record's three zero words", c.index);
                        Call::Persona(w[1])
                    }
                    6 => {
                        assert_eq!(Some(w[0]), record, "case {}: the record is destroyed", c.index);
                        Call::PersonaDrop(record::PERSONA)
                    }
                    _ => {
                        same_invoke(c.index, call, args);
                        continue;
                    }
                };
                assert_eq!(*call, expected, "case {}: a call", c.index);
            }
        }
    }
}

/// `0x847F40`: the terms request's callback. The exe's arm for a block that cannot be had is not in the port.
#[test]
fn fn_00847f40_terms_received() {
    let v = load(include_str!("fn_vectors/00847f40.vec"), "0x00847f40");
    let (mut texts, mut errors) = (0, 0);
    for c in all_returned(&v, 8) {
        let owner = account::RequestOwner { bytes: c.inputs[3][..].try_into().expect("the owner is 0x20 bytes") };
        let text = &c.inputs[5];
        let result = account::SdkResult { addr: c.input_u32(1), text, status: word(&c.inputs[4], 0x20) };
        let log = Log::default();
        let mut host = Host::new(&log);
        host.value = b"the terms".to_vec();
        account::terms_received(&mut host, &owner, &result);
        let exe = exe_calls(c, 0, &[&[0, 0, 0, 0], &[0, 0, 0, 0], &[0, 0], &[0]]);
        let port = log.borrow();
        if exe.len() == 1 {
            let w = values(&exe[0].1);
            assert_eq!(*port, [Call::V { this: w[0], slot: 0x1C, args: words(&w[1..]) }], "case {}", c.index);
            errors += 1;
            continue;
        }
        // The exe: the block's allocation, the value's write, the listener, the free. The port allocates with Rust's.
        assert_eq!(exe.iter().map(|e| e.0).collect::<Vec<_>>(), [2, 1, 0, 3], "case {}: the exe's calls", c.index);
        let (alloc, value, listen) = (values(&exe[0].1), values(&exe[1].1), values(&exe[2].1));
        let length = alloc[0];
        assert_eq!(alloc[1], 1, "case {}: the allocation's second word", c.index);
        assert_eq!((value[3], listen[3]), (length, length), "case {}: one length", c.index);
        assert_eq!((listen[2], exe[3].1[0].0), (value[2], value[2]), "case {}: one block", c.index);
        let mut block = host.value.clone();
        assert!(length <= 0x40, "case {}: a text of at most 64 bytes", c.index);
        block.resize(length as usize, 0);
        let expected = [
            Call::Value { result: value[0], key: value[1], length },
            Call::V {
                this: listen[0],
                slot: 0x1C,
                args: vec![Word::Value(listen[1]), Word::Data(block), Word::Value(listen[3])],
            },
        ];
        assert_eq!(*port, expected, "case {}", c.index);
        texts += 1;
    }
    assert!(texts > 0 && errors > 0, "both arms of the status test are reached");
}

/// The calls of the two requests (`0x847E90`, `0x8482F0`) from the exe's record, in the port's shape. `build` is the
/// builder's slot and how many words and pointed bytes it takes; the buffer's address, a local of the exe, is the same
/// in all four calls and is the host's token on the port's side.
fn request_calls(case: u32, exe: &[(usize, Vec<record::Recorded>)], build_slot: u32) -> Vec<Call> {
    let buffer = exe[0].1[0].0;
    let is_buffer = |w: u32| {
        assert_eq!(w, buffer, "case {case}: the string buffer's address");
        Word::Value(record::BUFFER)
    };
    exe.iter()
        .map(|(stub, args)| {
            let w = values(args);
            match *stub {
                0 => Call::BufferNew(w[2]),
                1 => {
                    is_buffer(w[0]);
                    Call::BufferDrop(record::BUFFER)
                }
                2 => Call::Core,
                3 => Call::V { this: w[0], slot: 4, args: vec![] },
                5 => Call::V { this: w[0], slot: 4, args: vec![] },
                4 => {
                    let mut out = vec![is_buffer(w[1])];
                    for (value, bytes) in &args[2..] {
                        out.push(match bytes.len() {
                            0 => Word::Value(*value),
                            // The name: the port passes the string without its NUL.
                            64 => {
                                let end = bytes.iter().position(|&b| b == 0).expect("a NUL in the name");
                                Word::Data(bytes[..end].to_vec())
                            }
                            _ => Word::Data(bytes.clone()),
                        });
                    }
                    Call::V { this: w[0], slot: build_slot, args: out }
                }
                _ => Call::V {
                    this: w[0],
                    slot: 8,
                    args: vec![is_buffer(w[1]), Word::Data(args[2].1.clone()), Word::Value(w[3]), Word::Value(w[4])],
                },
            }
        })
        .collect()
}

/// What the core's slots answer in the two requests' specs: `core +4` the builder first and then the object whose `+4`
/// gives the sender.
fn request_host<'a>(log: &Log) -> Host<'a> {
    let mut host = Host::new(log);
    let mut core_calls = 0;
    host.answer = Box::new(move |this, slot| match (this, slot) {
        (record::CORE, 4) => {
            core_calls += 1;
            [0x0130_0400, 0x0130_0800][core_calls - 1]
        }
        (0x0130_0800, 4) => 0x0130_0C00,
        _ => 0,
    });
    host
}

/// `0x847E90`: the terms request.
#[test]
fn fn_00847e90_request_terms() {
    let v = load(include_str!("fn_vectors/00847e90.vec"), "0x00847e90");
    let stubs: [&[usize]; 7] = [&[0, 0, 0], &[0], &[], &[0], &[0, 0, 0], &[0], &[0, 0, 24, 0, 0]];
    for c in all_returned(&v, 4) {
        let log = Log::default();
        account::request_terms(&mut request_host(&log), c.input_u32(0));
        let exe = request_calls(c.index, &exe_calls(c, 0, &stubs), 0x14);
        assert_eq!(*log.borrow(), exe, "case {}", c.index);
    }
}

/// `0x8482F0`: the login request and the name it keeps.
#[test]
fn fn_008482f0_request_login() {
    let v = load(include_str!("fn_vectors/008482f0.vec"), "0x008482f0");
    let stubs: [&[usize]; 7] =
        [&[0, 0, 0], &[0], &[], &[0], &[0, 0, 64, 32, 8, 0, 0, 0], &[0], &[0, 0, 24, 0, 0]];
    for c in all_returned(&v, 4) {
        let log = Log::default();
        let mut saved = b"an earlier name".to_vec();
        let got = account::request_login(&mut request_host(&log), &mut saved, &c.inputs[1], c.input_u32(0));
        assert_eq!(u8::from(got), (c.output_u32(0) & 0xFF) as u8, "case {}: al", c.index);
        // The global holds the name and its NUL; the bytes after them are as the spec filled them.
        let mut global = c.inputs[2].clone();
        assert!(saved.len() < global.len(), "case {}: a name shorter than the capture", c.index);
        global[..saved.len()].copy_from_slice(&saved);
        global[saved.len()] = 0;
        assert_eq!(global, c.outputs[1], "case {}: the saved name", c.index);
        let exe = request_calls(c.index, &exe_calls(c, 2, &stubs), 0x18);
        assert_eq!(*log.borrow(), exe, "case {}", c.index);
    }
}
