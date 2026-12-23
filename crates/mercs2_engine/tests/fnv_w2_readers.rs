//! The mount stack's by-name requests (`0x874A80`, `0x874990`) against the exe's own bytes: each test reads the vectors
//! file `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml`), runs the port's walk on
//! six readers that answer as the spec's stubs do, and compares every call (which reader's slot, with which words and
//! key bytes, in which order) and the returned word.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

use mercs2_engine::asset::{mount_key_block_state, mount_queue_load, MountCatalog, MountRequests};
use mercs2_formats::fn_vectors::{End, Vectors};
use std::cell::RefCell;

/// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

/// The lookup answer of each of the specs' six readers.
const LOOKUPS: [i32; 6] = [0, 1, 0, -2, -1, 2];

/// One call a reader's slot received: the stub's name (slot and reader) and the words after `this`, a key as its two words.
type Call = (String, Vec<u32>);

/// A reader with the fixed answers of reader `k` in the specs.
struct Mock<'a> {
    k: usize,
    log: &'a RefCell<Vec<Call>>,
}

impl Mock<'_> {
    fn rec(&self, slot: &str, words: &[u32]) {
        self.log.borrow_mut().push((format!("{slot}{}", self.k), words.to_vec()));
    }
}

impl MountCatalog for Mock<'_> {
    fn reader_id(&mut self) -> u32 {
        self.rec("id", &[]);
        0
    }
    fn carries(&mut self, key: [u32; 2]) -> i32 {
        self.rec("lookup", &key);
        LOOKUPS[self.k]
    }
    fn names_block(&mut self, key: [u32; 2], block: u32, priority: u32) -> u32 {
        self.rec("match", &[key[0], key[1], block, priority]);
        0
    }
}

impl MountRequests for Mock<'_> {
    fn key_block_state(&mut self, key: [u32; 2], priority: u32) -> u32 {
        self.rec("state", &[key[0], key[1], priority]);
        0x300 + self.k as u32
    }
    fn queue_load(&mut self, key: [u32; 2], priority: u32) -> u32 {
        self.rec("queue", &[key[0], key[1], priority]);
        0x400 + self.k as u32
    }
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("a word"))
}

/// Every case of `text` (the vectors of `function`) through `walk`; inputs are the manager, the key, the priority and
/// the readers, outputs eax and the calls.
fn run(text: &str, function: &str, walk: impl Fn(&mut [&mut Mock], [u32; 2], u32) -> u32) {
    let v = Vectors::parse(text).expect("vectors file parses");
    assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
    assert_eq!(v.cases.len(), 55);
    for (index, c) in v.cases.iter().enumerate() {
        assert!(c.end == End::Returned, "case {index} did not return");
        let mgr = c.inputs.iter().find(|i| i.len() == 0x104).expect("the manager input");
        let count = word(mgr, 0x100) as usize;
        assert!(count <= 6, "case {index}: the specs bound the count to 6");
        let key = [word(&c.inputs[1], 0), word(&c.inputs[1], 4)];
        let priority = word(&c.inputs[2], 0);
        let log = RefCell::new(Vec::new());
        let mut mocks: Vec<Mock> = (0..count).map(|k| Mock { k, log: &log }).collect();
        let mut readers: Vec<&mut Mock> = mocks.iter_mut().collect();
        let eax = walk(&mut readers, key, priority);

        let want: Vec<Call> = v
            .calls(index, 1)
            .expect("the calls")
            .into_iter()
            .map(|call| {
                let mut words = Vec::new();
                for a in call.args.iter().filter(|a| a.name != "this") {
                    if a.bytes.is_empty() {
                        words.push(a.word);
                    } else {
                        words.extend([word(&a.bytes, 0), word(&a.bytes, 4)]);
                    }
                }
                (call.stub, words)
            })
            .collect();
        assert_eq!(*log.borrow(), want, "case {index}: calls");
        assert_eq!(eax, c.output_u32(0), "case {index}: eax");
    }
}

#[test]
fn fn_00874a80_mount_key_block_state() {
    run(include_str!("fn_vectors/00874a80.vec"), "0x00874a80", |r, key, priority| mount_key_block_state(r, key, priority));
}

#[test]
fn fn_00874990_mount_queue_load() {
    run(include_str!("fn_vectors/00874990.vec"), "0x00874990", |r, key, priority| mount_queue_load(r, key, priority));
}
