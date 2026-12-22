//! The mount stack's walkers (`0x874A30`..`0x874C70`) and the archive reader's initialiser (`0x874D50`) against the exe's own
//! bytes: each test reads the vectors file `mercs2_probe fn-vectors` wrote for the function's spec
//! (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same inputs to the port's own item, and compares the calls the walker
//! made on its readers (which reader's slot, with which words and key bytes, in which order) and every value it returned.
//!
//! In the exe the five readers each have their own recording stub per vtable slot (`lookupK`, `idK`, `blocksK`, ...), with a fixed
//! answer written in the spec; the `Mock` readers below carry the same answers (the table beside each test is the spec's own).
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

mod support {
    use mercs2_engine::asset::MountReader;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use std::cell::RefCell;
    use std::rc::Rc;

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// One call a reader's slot received: the stub's name (slot and reader) and the words after `this`, a key as its two words.
    pub type Call = (String, Vec<u32>);
    pub type Log = Rc<RefCell<Vec<Call>>>;

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned; every case of these specs returns.
    pub fn all_returned(v: &Vectors) -> Vec<&Case> {
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "a case did not return");
        v.cases.iter().collect()
    }

    pub fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("a word"))
    }

    pub fn key(b: &[u8]) -> [u32; 2] {
        [word(b, 0), word(b, 4)]
    }

    /// One stub the spec declared, from a `# stub: <index> <name> at=0x<address> args=<name>:word|<N>,...` header line: its
    /// name and its arguments (name, bytes recorded behind the word; 0 for a plain word).
    struct Stub {
        index: u32,
        name: String,
        args: Vec<(String, usize)>,
    }

    fn stubs(v: &Vectors) -> Vec<Stub> {
        v.header
            .iter()
            .filter(|(k, _)| k == "stub")
            .map(|(_, line)| {
                let f: Vec<&str> = line.split(' ').collect();
                assert_eq!(f.len(), 4, "stub line {line:?}");
                let list = f[3].strip_prefix("args=").expect("args=");
                let args = list
                    .split(',')
                    .filter(|a| !a.is_empty())
                    .map(|a| {
                        let (n, w) = a.split_once(':').expect("name:word");
                        (n.to_string(), if w == "word" { 0 } else { w.parse().expect("bytes") })
                    })
                    .collect();
                Stub { index: f[0].parse().expect("index"), name: f[1].to_string(), args }
            })
            .collect()
    }

    /// The calls the exe's stubs recorded in output `output` of case `c`, as [`Call`]s: `this` dropped, a key's 8 bytes as two
    /// words. The output is `u32 count`, then per call `u32 stub index`, `u32 return address`, per argument of that stub its
    /// `u32 word` and, when the stub declared bytes, those bytes.
    pub fn exe_calls(v: &Vectors, c: &Case, output: usize) -> Vec<Call> {
        let stubs = stubs(v);
        let b = &c.outputs[output];
        let mut at = 0usize;
        let mut take = |n: usize| {
            let s = &b[at..at + n];
            at += n;
            s
        };
        let count = word(take(4), 0);
        let mut out = Vec::new();
        for _ in 0..count {
            let idx = word(take(4), 0);
            let _return_address = take(4);
            let stub = stubs.iter().find(|s| s.index == idx).expect("a declared stub");
            let mut words = Vec::new();
            for (name, bytes) in &stub.args {
                let w = word(take(4), 0);
                let behind = take(*bytes);
                if name == "this" {
                    continue;
                }
                if *bytes == 0 {
                    words.push(w);
                } else {
                    words.push(word(behind, 0));
                    words.push(word(behind, 4));
                }
            }
            out.push((stub.name.clone(), words));
        }
        assert_eq!(at, b.len(), "bytes after the last call");
        out
    }

    /// A reader with the fixed answers of reader `k` in the specs, logging each call it receives.
    pub struct Mock {
        pub k: usize,
        pub lookup: i32,
        pub id: u32,
        pub log: Log,
    }

    impl Mock {
        fn rec(&self, slot: &str, words: &[u32]) {
            self.log.borrow_mut().push((format!("{slot}{}", self.k), words.to_vec()));
        }
    }

    impl MountReader for Mock {
        fn lookup(&mut self, key: [u32; 2]) -> i32 {
            self.rec("lookup", &key);
            self.lookup
        }
        fn clear_block_state(&mut self, block: u32) {
            self.rec("clear", &[block]);
        }
        fn block_matches(&mut self, key: [u32; 2], count: u32, extra: u32) -> u32 {
            self.rec("match", &[key[0], key[1], count, extra]);
            0x300 + self.k as u32
        }
        fn raise_blocks(&mut self, key: [u32; 2], count: u32) {
            self.rec("raise", &[key[0], key[1], count]);
        }
        fn lower_blocks(&mut self, key: [u32; 2], count: u32) {
            self.rec("lower", &[key[0], key[1], count]);
        }
        fn block_count(&mut self, key: [u32; 2]) -> u32 {
            self.rec("blocks", &key);
            0x100 + self.k as u32
        }
        fn set_block_state(&mut self, key: [u32; 2], count: u32, state: u32) {
            self.rec("set", &[key[0], key[1], count, state]);
        }
        fn block_state(&mut self, block: u32) -> u32 {
            self.rec("state", &[block]);
            0x200 + self.k as u32
        }
        fn put_block_state(&mut self, block: u32, state: u32) {
            self.rec("put", &[block, state]);
        }
        fn id(&mut self) -> u32 {
            self.rec("id", &[]);
            self.id
        }
    }

    /// The five readers a spec's manager holds, each with its (lookup answer, id) from the spec.
    pub fn readers(table: [(i32, u32); 5], log: &Log) -> Vec<Mock> {
        table.iter().enumerate().map(|(k, &(lookup, id))| Mock { k, lookup, id, log: log.clone() }).collect()
    }

    /// The case's manager (the 0x104-byte input; reader count at `+0x100`) as the first `count` readers.
    pub fn manager_count(c: &Case) -> usize {
        let mgr = c.inputs.iter().find(|i| i.len() == 0x104).expect("the manager input");
        let n = word(mgr, 0x100) as usize;
        assert!(n <= 5, "the specs bound the count to 5");
        n
    }

    /// Run `walk` on the case's readers and compare its calls with the exe's output `calls_at`.
    pub fn check<F>(v: &Vectors, c: &Case, table: [(i32, u32); 5], calls_at: usize, mut walk: F) -> u32
    where
        F: FnMut(&mut [&mut dyn MountReader]) -> u32,
    {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let mut mocks = readers(table, &log);
        let n = manager_count(c);
        let mut refs: Vec<&mut dyn MountReader> = mocks.iter_mut().take(n).map(|m| m as &mut dyn MountReader).collect();
        let eax = walk(&mut refs);
        assert_eq!(*log.borrow(), exe_calls(v, c, calls_at), "case {}: calls", c.index);
        eax
    }
}

use mercs2_engine::asset::{
    mount_block_count, mount_block_state, mount_blocks_match, mount_clear_block_state, mount_lower_blocks, mount_put_block_state,
    mount_raise_blocks, mount_set_block_state,
};
use mercs2_engine::wad::ReaderState;
use support::{all_returned, check, key, load, word};

/// `0x874A30`: inputs mgr, key, then the five readers and their vtables; outputs eax, calls. Spec: lookup answers 1, 0, -1, -2, 0.
#[test]
fn fn_00874a30_mount_block_count() {
    let v = load(include_str!("fn_vectors/00874a30.vec"), "0x00874a30");
    let table = [(1, 0), (0, 0), (-1, 0), (-2, 0), (0, 0)];
    let cases = all_returned(&v);
    assert_eq!(cases.len(), 39);
    for c in cases {
        let k = key(&c.inputs[1]);
        let eax = check(&v, c, table, 1, |r| mount_block_count(r, k));
        assert_eq!(eax, c.output_u32(0), "case {}: eax", c.index);
    }
}

/// `0x874AD0` with the six bytes after its prologue restored (`mov esi,[edi+0x100]`, poked in the spec; the exe has them behind a
/// SecuROM slot): inputs mgr, key, count; output calls. Spec: lookup answers 1, 0, -1, 1, 2. Part of the function: see the spec.
#[test]
fn fn_00874ad0_mount_set_block_state_with_the_slot_bytes_poked() {
    let v = load(include_str!("fn_vectors/00874ad0.vec"), "0x00874ad0");
    let table = [(1, 0), (0, 0), (-1, 0), (1, 0), (2, 0)];
    let cases = all_returned(&v);
    assert_eq!(cases.len(), 47);
    for c in cases {
        let k = key(&c.inputs[1]);
        let n = word(&c.inputs[2], 0);
        check(&v, c, table, 0, |r| {
            mount_set_block_state(r, k, n);
            0
        });
    }
}

/// `0x874B10`: inputs mgr, id, block; output calls. Spec: ids 7, 5, 7, 9, 5.
#[test]
fn fn_00874b10_mount_clear_block_state() {
    let v = load(include_str!("fn_vectors/00874b10.vec"), "0x00874b10");
    let table = [(0, 7), (0, 5), (0, 7), (0, 9), (0, 5)];
    let cases = all_returned(&v);
    assert_eq!(cases.len(), 43);
    for c in cases {
        let (id, block) = (word(&c.inputs[1], 0), word(&c.inputs[2], 0));
        check(&v, c, table, 0, |r| {
            mount_clear_block_state(r, id, block);
            0
        });
    }
}

/// `0x874B50`: inputs mgr, id, block; outputs eax, calls. Spec: ids 7, 5, 7, 9, 5.
#[test]
fn fn_00874b50_mount_block_state() {
    let v = load(include_str!("fn_vectors/00874b50.vec"), "0x00874b50");
    let table = [(0, 7), (0, 5), (0, 7), (0, 9), (0, 5)];
    let cases = all_returned(&v);
    assert_eq!(cases.len(), 43);
    for c in cases {
        let (id, block) = (word(&c.inputs[1], 0), word(&c.inputs[2], 0));
        let eax = check(&v, c, table, 1, |r| mount_block_state(r, id, block));
        assert_eq!(eax, c.output_u32(0), "case {}: eax", c.index);
    }
}

/// `0x874BA0`: inputs mgr, id, block, state; output calls. Spec: ids 7, 5, 7, 9, 5.
#[test]
fn fn_00874ba0_mount_put_block_state() {
    let v = load(include_str!("fn_vectors/00874ba0.vec"), "0x00874ba0");
    let table = [(0, 7), (0, 5), (0, 7), (0, 9), (0, 5)];
    let cases = all_returned(&v);
    assert_eq!(cases.len(), 46);
    for c in cases {
        let (id, block, state) = (word(&c.inputs[1], 0), word(&c.inputs[2], 0), word(&c.inputs[3], 0));
        check(&v, c, table, 0, |r| {
            mount_put_block_state(r, id, block, state);
            0
        });
    }
}

/// `0x874BF0`: inputs mgr, key, count; output calls. Spec: lookup answers 0, 1, -1, 2, 1.
#[test]
fn fn_00874bf0_mount_raise_blocks() {
    let v = load(include_str!("fn_vectors/00874bf0.vec"), "0x00874bf0");
    let table = [(0, 0), (1, 0), (-1, 0), (2, 0), (1, 0)];
    let cases = all_returned(&v);
    assert_eq!(cases.len(), 47);
    for c in cases {
        let (k, n) = (key(&c.inputs[1]), word(&c.inputs[2], 0));
        check(&v, c, table, 0, |r| {
            mount_raise_blocks(r, k, n);
            0
        });
    }
}

/// `0x874C30`: as `0x874BF0` with slot 8. Spec: lookup answers 0, 1, -1, 2, 1.
#[test]
fn fn_00874c30_mount_lower_blocks() {
    let v = load(include_str!("fn_vectors/00874c30.vec"), "0x00874c30");
    let table = [(0, 0), (1, 0), (-1, 0), (2, 0), (1, 0)];
    let cases = all_returned(&v);
    assert_eq!(cases.len(), 47);
    for c in cases {
        let (k, n) = (key(&c.inputs[1]), word(&c.inputs[2], 0));
        check(&v, c, table, 0, |r| {
            mount_lower_blocks(r, k, n);
            0
        });
    }
}

/// `0x874C70`: inputs eax, mgr, key, id, count, extra; outputs eax, calls. Spec: (id, lookup) = (7, 0), (5, 0), (9, 1), (5, 2), (7, 0).
#[test]
fn fn_00874c70_mount_blocks_match() {
    let v = load(include_str!("fn_vectors/00874c70.vec"), "0x00874c70");
    let table = [(0, 7), (0, 5), (1, 9), (2, 5), (0, 7)];
    let cases = all_returned(&v);
    assert_eq!(cases.len(), 75);
    for c in cases {
        let (eax_in, k, id) = (word(&c.inputs[0], 0), key(&c.inputs[2]), word(&c.inputs[3], 0));
        let (n, extra) = (word(&c.inputs[4], 0), word(&c.inputs[5], 0));
        let eax = check(&v, c, table, 1, |r| mount_blocks_match(r, eax_in, k, id, n, extra));
        // The function returns a bool in `al`; bits 8-31 are the last lookup's answer, which the port reproduces.
        assert_eq!(eax, c.output_u32(0), "case {}: eax", c.index);
    }
}

/// `0x874D50`: input the reader (0x5B4 bytes); output the reader after the call. The port's `ReaderState::write_into` writes every
/// field the function stores; every other byte of the reader is as the input had it.
#[test]
fn fn_00874d50_reader_state_new() {
    let v = load(include_str!("fn_vectors/00874d50.vec"), "0x00874d50");
    let cases = all_returned(&v);
    assert_eq!(cases.len(), 8);
    for c in cases {
        let mut reader = c.inputs[0].clone();
        assert_eq!(reader.len(), 0x5B4);
        ReaderState::new().write_into(&mut reader).expect("a reader image");
        assert_eq!(reader, c.outputs[0], "case {}", c.index);
    }
}
