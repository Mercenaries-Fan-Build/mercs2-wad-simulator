//! The replication tables of the network manager's band (`0x6C6220..0x6C8A00`: the transform cache `0x14A2824`, the net
//! state table `[0x1176164]`, the event queue `0x14FF4A0`) against the exe's own bytes: each test reads the vectors file
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same
//! inputs to the port's own item and compares every captured output and every call the exe made to the services it reaches.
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

    /// The cases that returned; every case of every file here must have.
    pub fn returned(v: &Vectors) -> Vec<&Case> {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every row returned");
        ok
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// One call a recording stub saw (the layout `mercs2_probe`'s `fn_vectors` module doc gives for `calls`).
    pub struct Call {
        pub stub: u32,
        pub words: Vec<u32>,
        pub bytes: Vec<Vec<u8>>,
    }

    /// Decode a `calls` output. `layout[stub]` lists each argument's byte count (0 = a word only).
    pub fn calls(out: &[u8], layout: &[&[usize]]) -> Vec<Call> {
        let n = word(out, 0) as usize;
        // each record is at least its two header words: a count the output cannot hold sizes nothing
        assert!(n <= out.len() / 8, "{n} calls in {} bytes", out.len());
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

    /// A free-list link in the exe: an address in the pool at `base`, `0` for none; in the port `index + 1`, `0` for none.
    pub fn link_of(ptr: u32, base: u32) -> u32 {
        if ptr == 0 {
            0
        } else {
            (ptr.wrapping_sub(base)) / 0x28 + 1
        }
    }
}

use mercs2_net::net_state::{
    ChannelHost, ChannelSlot, NetStateTable, CHANNELS,
    sort_by_priority, IndexPool, PoolRecord, InventoryCache, InventoryHost, INDEX_SLOTS, POOL_RECORDS,
    send_priority, send_update, DrainHost, PriorityHost, ReceiveHost, UpdateHost, PlayerWords, SlotMessage,
};
use mercs2_net::event_queue::{
    EventEntry, EventQueue, Post0, Post1, QueueHost, ENTRIES, ENTRIES_AT, ENTRY_BYTES, PAYLOAD_BYTES,
};
use support::{calls, link_of, load, returned, word};

/// A host that records the calls the transform cache's functions make and answers from lists.
#[derive(Default)]
struct Host {
    slot_calls: usize,
    inserts: Vec<(u32, u32)>,
    expired: Vec<[u32; 7]>,
    answers: Vec<bool>,
}

impl InventoryHost for Host {
    fn slot_6c6fb0(&mut self) {
        self.slot_calls += 1;
    }
    fn index_insert(&mut self, container: u32, record: u32) {
        self.inserts.push((container, record));
    }
    fn apply_update(&mut self, entry: &[u32; 7]) -> bool {
        let n = self.expired.len();
        self.expired.push(*entry);
        self.answers.get(n).copied().unwrap_or(false)
    }
    fn object_key(&mut self, _id: u32) -> Option<u32> {
        None
    }
}

/// The cache of `bytes` (the static object, `0x3C` bytes): the words as the exe holds them, counts as lengths of at most 7.
fn cache_from(b: &[u8]) -> InventoryCache {
    InventoryCache {
        flags: b[4],
        flag_10: b[0x10],
        index_pool: word(b, 0x14),
        pool_ptr: word(b, 0x18),
        pool: Vec::new(),
        free_head: word(b, 0x1C),
        pend_ptr: word(b, 0x20),
        pend: vec![0; (word(b, 0x24) & 7) as usize],
        pend_cap: word(b, 0x28) as i32,
        entries_ptr: word(b, 0x2C),
        entries: vec![[0; 7]; (word(b, 0x30) & 7) as usize],
        entries_cap: word(b, 0x34) as i32,
        field_38: word(b, 0x38),
    }
}

/// `0x6C6220`, the constructor of the static cache: `+4 &= 0xFC`, `+0x10` and the words `+0x14..+0x38` cleared, `eax` the object.
#[test]
fn fn_006c6220_construct() {
    let v = load(include_str!("fn_vectors/006c6220.vec"), "0x006c6220");
    let mut flags_seen = [false; 4];
    for c in returned(&v) {
        let input = &c.inputs[0];
        let out = &c.outputs[1];
        let mut cache = cache_from(input);
        cache.construct();
        assert_eq!(c.output_u32(0), 0x014A_2824, "case {} eax", c.index);
        assert_eq!(cache.flags, out[4], "case {} +4", c.index);
        assert_eq!(cache.flag_10, out[0x10], "case {} +0x10", c.index);
        assert_eq!(cache.index_pool, word(out, 0x14), "case {} +0x14", c.index);
        assert_eq!(cache.pool_ptr, word(out, 0x18), "case {} +0x18", c.index);
        assert_eq!(cache.free_head, word(out, 0x1C), "case {} +0x1C", c.index);
        assert_eq!(cache.pend_ptr, word(out, 0x20), "case {} +0x20", c.index);
        assert_eq!(cache.pend.len() as u32, word(out, 0x24), "case {} +0x24", c.index);
        assert_eq!(cache.pend_cap as u32, word(out, 0x28), "case {} +0x28", c.index);
        assert_eq!(cache.entries_ptr, word(out, 0x2C), "case {} +0x2C", c.index);
        assert_eq!(cache.entries.len() as u32, word(out, 0x30), "case {} +0x30", c.index);
        assert_eq!(cache.entries_cap as u32, word(out, 0x34), "case {} +0x34", c.index);
        assert_eq!(cache.field_38, word(out, 0x38), "case {} +0x38", c.index);
        assert_eq!(word(out, 0), 0x00BC_F6F8, "case {} the vtable word the exe writes", c.index);
        flags_seen[(input[4] & 3) as usize] = true;
    }
    assert!(flags_seen.iter().all(|s| *s), "all four values of the low two bits of +4 occur");
}

/// `0x6C6E20` (`ecx` = the cache, one unused stack argument): the bytes the cache's allocations take, `eax`.
#[test]
fn fn_006c6e20_required_bytes() {
    let v = load(include_str!("fn_vectors/006c6e20.vec"), "0x006c6e20");
    let mut seen = std::collections::BTreeSet::new();
    for c in returned(&v) {
        let cache = cache_from(&c.inputs[0]);
        assert_eq!(cache.required_bytes(), c.output_u32(0), "case {}", c.index);
        seen.insert(c.output_u32(0));
    }
    assert!(seen.contains(&0) && seen.contains(&0x1008) && seen.contains(&0x3808), "the base sums occur: {seen:?}");
}

/// `0x6C6E70` (`ecx` = the cache): calls the slot `0x6C6FB0` once, then clears `+0x14..+0x38`.
#[test]
fn fn_006c6e70_release() {
    let v = load(include_str!("fn_vectors/006c6e70.vec"), "0x006c6e70");
    for c in returned(&v) {
        let mut cache = cache_from(&c.inputs[0]);
        let mut host = Host::default();
        cache.release(&mut host);
        let out = &c.outputs[0];
        let seen = calls(&c.outputs[1], &[&[]]);
        assert_eq!(seen.len(), host.slot_calls, "case {} the slot calls", c.index);
        assert_eq!(seen.len(), 1, "case {} one call", c.index);
        assert_eq!(cache.index_pool, word(out, 0x14), "case {}", c.index);
        assert_eq!(cache.pool_ptr, word(out, 0x18), "case {}", c.index);
        assert_eq!(cache.free_head, word(out, 0x1C), "case {}", c.index);
        assert_eq!(cache.pend_ptr, word(out, 0x20), "case {}", c.index);
        assert_eq!(cache.pend.len() as u32, word(out, 0x24), "case {}", c.index);
        assert_eq!(cache.pend_cap as u32, word(out, 0x28), "case {}", c.index);
        assert_eq!(cache.entries_ptr, word(out, 0x2C), "case {}", c.index);
        assert_eq!(cache.entries.len() as u32, word(out, 0x30), "case {}", c.index);
        assert_eq!(cache.entries_cap as u32, word(out, 0x34), "case {}", c.index);
        assert_eq!(cache.field_38, word(out, 0x38), "case {}", c.index);
        assert_eq!(cache.flags, out[4], "case {} +4 stays", c.index);
        assert_eq!(cache.flag_10, out[0x10], "case {} +0x10 stays", c.index);
    }
}

/// The pool of `bytes` (`0x100` records of `0x28`): the fields the port models; the bytes it does not model are compared by
/// the caller.
fn pool_from(b: &[u8]) -> Vec<PoolRecord> {
    (0..POOL_RECORDS)
        .map(|i| {
            let r = &b[i * 0x28..(i + 1) * 0x28];
            PoolRecord {
                key: word(r, 0),
                inventory: [word(r, 4), word(r, 8), word(r, 12), word(r, 16), word(r, 20)],
                flag_18: r[0x18],
                priority_bits: word(r, 0x1C),
                field_20: word(r, 0x20),
                flag_24: r[0x24],
                tag_25: r[0x25],
            }
        })
        .collect()
}

/// `0x6C7000` (`edi` = the cache): the pool's `0x100` records linked into the free list; `+0x1C` the first.
#[test]
fn fn_006c7000_link_free_list() {
    let v = load(include_str!("fn_vectors/006c7000.vec"), "0x006c7000");
    for c in returned(&v) {
        let self_in = &c.inputs[0];
        let pool_in = &c.inputs[1];
        let self_out = &c.outputs[0];
        let pool_out = &c.outputs[1];
        let base = word(self_out, 0x1C);
        assert_eq!(base, word(self_in, 0x18), "case {} the exe's first record is the pool", c.index);
        let mut cache = InventoryCache { pool: pool_from(pool_in), ..InventoryCache::default() };
        cache.link_free_list();
        assert_eq!(cache.free_head, link_of(base, base), "case {} +0x1C", c.index);
        for (i, rec) in cache.pool.iter().enumerate() {
            let at = i * 0x28;
            let out = &pool_out[at..at + 0x28];
            assert_eq!(rec.key, word(out, 0), "case {} record {i} key", c.index);
            assert_eq!(rec.inventory[0], link_of(word(out, 4), base), "case {} record {i} link", c.index);
            for k in 1..5 {
                assert_eq!(rec.inventory[k], word(out, 4 + 4 * k), "case {} record {i} body {k}", c.index);
            }
            assert_eq!(rec.flag_18, out[0x18], "case {} record {i} +0x18", c.index);
            assert_eq!(rec.field_20, word(out, 0x20), "case {} record {i} +0x20", c.index);
            assert_eq!(rec.flag_24, out[0x24], "case {} record {i} +0x24", c.index);
            assert_eq!(rec.priority_bits, word(out, 0x1C), "case {} record {i} +0x1C", c.index);
            // the bytes the port does not model stay as they were in the exe
            for k in [0x19, 0x1A, 0x1B, 0x1C, 0x1D, 0x1E, 0x1F, 0x21, 0x22, 0x23, 0x25, 0x26, 0x27] {
                assert_eq!(out[k], pool_in[at + k], "case {} record {i} byte {k:#x} untouched", c.index);
            }
        }
    }
}

/// `0x6C66F0` (`edx` = the key, `ecx` = 20 payload bytes): takes the head of the free list, `eax` the record or 0; calls
/// `0x50B250` (thiscall, `ecx` = `+0x14`, the address of a local holding the record).
#[test]
fn fn_006c66f0_take_record() {
    let v = load(include_str!("fn_vectors/006c66f0.vec"), "0x006c66f0");
    let (mut empty, mut taken, mut chained) = (0, 0, 0);
    for c in returned(&v) {
        let key = c.input_u32(0);
        let payload = &c.inputs[1];
        let cache_in = &c.inputs[2];
        let pool_in = &c.inputs[3];
        let cache_out = &c.outputs[1];
        let pool_out = &c.outputs[2];
        let head = word(cache_in, 0x1C);
        let base = 0x014A_3000; // the spec's pool global
        let mut cache = cache_from(cache_in);
        cache.free_head = if head == 0 { 0 } else { 1 };
        cache.pool = (0..2)
            .map(|i| {
                let r = &pool_in[i * 0x28..(i + 1) * 0x28];
                PoolRecord {
                    key: word(r, 0),
                    inventory: [link_of(word(r, 4), base), word(r, 8), word(r, 12), word(r, 16), word(r, 20)],
                    flag_18: r[0x18],
                    priority_bits: word(r, 0x1C),
                    field_20: word(r, 0x20),
                    flag_24: r[0x24],
                    tag_25: r[0x25],
                }
            })
            .collect();
        let words = [word(payload, 0), word(payload, 4), word(payload, 8), word(payload, 12), word(payload, 16)];
        let mut host = Host::default();
        let got = cache.take_record(key, &words, &mut host);
        let seen = calls(&c.outputs[3], &[&[0, 4]]);
        match got {
            None => {
                empty += 1;
                assert_eq!(c.output_u32(0), 0, "case {} eax", c.index);
                assert!(seen.is_empty() && host.inserts.is_empty(), "case {} no call", c.index);
            }
            Some(i) => {
                taken += 1;
                assert_eq!(c.output_u32(0), base + i * 0x28, "case {} eax", c.index);
                assert_eq!(seen.len(), 1, "case {} one call", c.index);
                assert_eq!(seen[0].stub, 0, "case {} the insert stub", c.index);
                assert_eq!(host.inserts, vec![(seen[0].words[0], i)], "case {} the call", c.index);
                assert_eq!(seen[0].words[0], word(cache_in, 0x14), "case {} ecx of the call is +0x14", c.index);
                assert_eq!(word(&seen[0].bytes[1], 0), base + i * 0x28, "case {} the local holds the record", c.index);
                let out = &pool_out[0..0x28];
                assert_eq!(cache.pool[0].key, word(out, 0), "case {} key", c.index);
                for k in 0..5 {
                    assert_eq!(cache.pool[0].inventory[k], word(out, 4 + 4 * k), "case {} body {k}", c.index);
                }
                assert_eq!(cache.pool[0].flag_18, out[0x18], "case {} +0x18", c.index);
                assert_eq!(cache.pool[0].field_20, word(out, 0x20), "case {} +0x20", c.index);
                assert_eq!(cache.pool[0].flag_24, out[0x24], "case {} +0x24", c.index);
                assert_eq!(cache.pool[0].priority_bits, word(out, 0x1C), "case {} +0x1C", c.index);
                if word(pool_in, 4) != 0 {
                    chained += 1;
                }
            }
        }
        assert_eq!(cache.free_head, link_of(word(cache_out, 0x1C), base), "case {} +0x1C", c.index);
        assert_eq!(cache_out[0x14..0x1C], cache_in[0x14..0x1C], "case {} +0x14/+0x18 stay", c.index);
        assert_eq!(cache_out[0x20..0x3C], cache_in[0x20..0x3C], "case {} the rest stays", c.index);
        assert_eq!(pool_out[0x28..], pool_in[0x28..], "case {} the second record stays", c.index);
    }
    assert!(empty > 0 && taken > 0 && chained > 0, "empty {empty}, taken {taken}, chained {chained}");
}

/// `0x6C67B0` (`edx` = a record, `xmm0` = a float): stores the float at `+0x1C`, then adds the record to the pending array
/// unless it is there or the array is full.
#[test]
fn fn_006c67b0_add_pending() {
    let v = load(include_str!("fn_vectors/006c67b0.vec"), "0x006c67b0");
    let (mut found, mut added, mut full) = (0, 0, 0);
    for c in returned(&v) {
        let rec_in = &c.inputs[0];
        let prio = c.input_u32(1);
        let cache_in = &c.inputs[2];
        let pend_in = &c.inputs[3];
        let rec = c.output_u32(0);
        let cache_out = &c.outputs[1];
        let pend_out = &c.outputs[2];
        let rec_out = &c.outputs[3];
        let count = word(cache_in, 0x24) as i32;
        assert!((0..=7).contains(&count), "case {} count", c.index);
        let mut cache = cache_from(cache_in);
        cache.pend = (0..count as usize).map(|i| word(pend_in, i * 4)).collect();
        let before = cache.pend.len();
        // a handle is a pool index here and an address in the exe: the record is handle 0, any other word takes the next
        let mut addresses = vec![rec];
        cache.pend = cache
            .pend
            .iter()
            .map(|&a| {
                addresses.iter().position(|&x| x == a).unwrap_or_else(|| {
                    addresses.push(a);
                    addresses.len() - 1
                }) as u32
            })
            .collect();
        cache.pool = vec![PoolRecord { priority_bits: word(rec_in, 0x1C), ..PoolRecord::default() }];
        cache.add_pending(0, f32::from_bits(prio));
        cache.pend = cache.pend.iter().map(|&h| addresses[h as usize]).collect();
        let stored = f32::from_bits(cache.pool[0].priority_bits);
        assert_eq!(stored.to_bits(), word(rec_out, 0x1C), "case {} the float stored at +0x1C", c.index);
        assert_eq!(&rec_out[..0x1C], &rec_in[..0x1C], "case {} the record's other bytes", c.index);
        assert_eq!(cache.pend.len() as u32, word(cache_out, 0x24), "case {} count", c.index);
        assert_eq!(cache.pend_cap as u32, word(cache_out, 0x28), "case {} capacity", c.index);
        for (i, p) in cache.pend.iter().enumerate() {
            assert_eq!(*p, word(pend_out, i * 4), "case {} element {i}", c.index);
        }
        assert_eq!(pend_out[cache.pend.len() * 4..], pend_in[cache.pend.len() * 4..], "case {} the rest stays", c.index);
        if (0..before).any(|i| word(pend_in, i * 4) == rec) {
            found += 1;
        } else if cache.pend.len() > before {
            added += 1;
        } else {
            full += 1;
        }
    }
    assert!(found > 0 && added > 0 && full > 0, "found {found}, added {added}, full {full}");
}

/// `0x6C6EB0` (`esi` = the cache, `+0x14` = the index pool, `+0x18` = the record pool): clears the index pool, relinks the
/// free list, zeroes `+0x24`, `+0x30`, `+0x38`.
#[test]
fn fn_006c6eb0_reset() {
    let v = load(include_str!("fn_vectors/006c6eb0.vec"), "0x006c6eb0");
    for c in returned(&v) {
        let self_in = &c.inputs[0];
        let idx_in = &c.inputs[1];
        let pool_in = &c.inputs[2];
        let self_out = &c.outputs[0];
        let idx_out = &c.outputs[1];
        let pool_out = &c.outputs[2];
        let base = word(self_in, 0x18);
        let mut cache = cache_from(self_in);
        cache.pool = pool_from(pool_in);
        cache.pend = vec![1];
        cache.entries = vec![[1; 7]];
        let mut index = index_from(idx_in);
        cache.reset(&mut index);
        assert_eq!(index.head, word(idx_out, 0), "case {} index +0", c.index);
        assert_eq!(index.slots.len(), INDEX_SLOTS, "case {}", c.index);
        for (i, s) in index.slots.iter().enumerate() {
            assert_eq!(*s, word(idx_out, 0x808 + 4 * i), "case {} index slot {i}", c.index);
        }
        assert_eq!(idx_out[4..0x808], idx_in[4..0x808], "case {} the bytes between stay", c.index);
        assert_eq!(cache.free_head, link_of(word(self_out, 0x1C), base), "case {} +0x1C", c.index);
        assert_eq!(cache.pend.len() as u32, word(self_out, 0x24), "case {} +0x24", c.index);
        assert_eq!(cache.entries.len() as u32, word(self_out, 0x30), "case {} +0x30", c.index);
        assert_eq!(cache.field_38, word(self_out, 0x38), "case {} +0x38", c.index);
        for (i, rec) in cache.pool.iter().enumerate() {
            let out = &pool_out[i * 0x28..(i + 1) * 0x28];
            assert_eq!(rec.key, word(out, 0), "case {} record {i} key", c.index);
            assert_eq!(rec.inventory[0], link_of(word(out, 4), base), "case {} record {i} link", c.index);
            assert_eq!(rec.inventory[1], word(out, 8), "case {} record {i} body", c.index);
            assert_eq!(rec.priority_bits, word(out, 0x1C), "case {} record {i} +0x1C", c.index);
        }
    }
}

/// The entry sweep `0x6C6A50` against one vectors file; `answers` is the list the spec's stub returned, one per call.
fn drop_expired_case(text: &str, answers: &[bool]) {
    let v = load(text, "0x006c6a50");
    let (mut removed, mut kept, mut skipped) = (0, 0, 0);
    for c in returned(&v) {
        let cache_in = &c.inputs[0];
        let arr_in = &c.inputs[1];
        let cache_out = &c.outputs[0];
        let arr_out = &c.outputs[1];
        let count = word(cache_in, 0x30) as i32;
        assert!(count <= 8, "case {} count {count}: the specs' counts are at most 8", c.index);
        let mut cache = cache_from(cache_in);
        cache.entries = (0..count.max(0) as usize)
            .map(|i| {
                let mut e = [0u32; 7];
                for (k, w) in e.iter_mut().enumerate() {
                    *w = word(arr_in, i * 28 + 4 * k);
                }
                e
            })
            .collect();
        let mut host = Host { answers: answers.to_vec(), ..Host::default() };
        cache.apply_updates(&mut host);
        let seen = calls(&c.outputs[2], &[&[28]]);
        assert_eq!(seen.len(), host.expired.len(), "case {} call count", c.index);
        for (k, (call, entry)) in seen.iter().zip(host.expired.iter()).enumerate() {
            let bytes: Vec<u8> = entry.iter().flat_map(|w| w.to_le_bytes()).collect();
            assert_eq!(call.bytes[0], bytes, "case {} call {k} entry", c.index);
        }
        let want_count = if count <= 0 { count as u32 } else { cache.entries.len() as u32 };
        assert_eq!(want_count, word(cache_out, 0x30), "case {} +0x30", c.index);
        for (i, e) in cache.entries.iter().enumerate() {
            for (k, w) in e.iter().enumerate() {
                assert_eq!(*w, word(arr_out, i * 28 + 4 * k), "case {} entry {i} word {k}", c.index);
            }
        }
        // slots between the new and the old count keep the stale copies the exe left (the port drops them); slots past the
        // old count are never touched
        let touched = count.max(0) as usize * 28;
        assert_eq!(arr_out[touched..], arr_in[touched..], "case {} the rest of the array stays", c.index);
        removed += count.max(0) as usize - cache.entries.len();
        kept += cache.entries.len();
        skipped += usize::from(count <= 0);
    }
    assert!(skipped > 0, "a case with no loop");
    assert!(removed > 0 || answers.iter().all(|a| !a), "removals occur when the stub says so");
    assert!(kept > 0 || answers.iter().all(|a| *a), "keeps occur when the stub says so");
}

/// `0x6C6A50` with `0x6F9260` answering 0 for every entry: nothing is removed.
#[test]
fn fn_006c6a50_drop_expired_none() {
    drop_expired_case(include_str!("fn_vectors/006c6a50_none.vec"), &[false; 10]);
}

/// `0x6C6A50` with `0x6F9260` answering 1 for every entry: every entry is removed, the copied-in entry asked next.
#[test]
fn fn_006c6a50_drop_expired_all() {
    drop_expired_case(include_str!("fn_vectors/006c6a50_all.vec"), &[true; 10]);
}

/// `0x6C6A50` with a mixed answer list.
#[test]
fn fn_006c6a50_drop_expired_mix() {
    drop_expired_case(
        include_str!("fn_vectors/006c6a50_mix.vec"),
        &[true, false, false, true, false, true, true, false, false, false],
    );
}

/// A host whose `0x6CDAF0` stub answers an object, nothing, an object, ... as the spec's list does.
struct ObjectHost {
    object_word: u32,
    asked: Vec<u32>,
}

impl InventoryHost for ObjectHost {
    fn slot_6c6fb0(&mut self) {}
    fn index_insert(&mut self, _container: u32, _record: u32) {}
    fn apply_update(&mut self, _entry: &[u32; 7]) -> bool {
        false
    }
    fn object_key(&mut self, id: u32) -> Option<u32> {
        let n = self.asked.len();
        self.asked.push(id);
        if n.is_multiple_of(2) {
            Some(self.object_word)
        } else {
            None
        }
    }
}

/// `0x6C6AD0` (`edi` = the cache, `id` on the stack): removes the first entry whose first word resolves to `id`.
#[test]
fn fn_006c6ad0_remove_by_id() {
    let v = load(include_str!("fn_vectors/006c6ad0.vec"), "0x006c6ad0");
    let (mut removed, mut kept, mut via_table, mut via_object) = (0, 0, 0, 0);
    for c in returned(&v) {
        let cache_in = &c.inputs[0];
        let id = c.input_u32(1);
        let arr_in = &c.inputs[2];
        let table: Vec<u32> = (0..0x200).map(|k| word(&c.inputs[5], 4 + 4 * k)).collect();
        let has_table = word(&c.inputs[3], 0) != 0;
        let count = word(cache_in, 0x30) as usize;
        assert!(count <= 4, "case {}", c.index);
        let mut cache = cache_from(cache_in);
        cache.entries = (0..count)
            .map(|i| {
                let mut e = [0u32; 7];
                for (k, w) in e.iter_mut().enumerate() {
                    *w = word(arr_in, i * 28 + 4 * k);
                }
                e
            })
            .collect();
        let mut host = ObjectHost { object_word: word(&c.inputs[6], 0x20), asked: Vec::new() };
        cache.remove_by_id(id, if has_table { Some(&table) } else { None }, &mut host);
        let seen = calls(&c.outputs[2], &[&[0]]);
        assert_eq!(seen.iter().map(|s| s.words[0]).collect::<Vec<_>>(), host.asked, "case {} the 0x6CDAF0 calls", c.index);
        assert_eq!(cache.entries.len() as u32, word(&c.outputs[0], 0x30), "case {} +0x30", c.index);
        for (i, e) in cache.entries.iter().enumerate() {
            for (k, w) in e.iter().enumerate() {
                assert_eq!(*w, word(&c.outputs[1], i * 28 + 4 * k), "case {} entry {i} word {k}", c.index);
            }
        }
        let touched = count * 28;
        assert_eq!(c.outputs[1][touched..], arr_in[touched..], "case {} the rest of the array stays", c.index);
        removed += usize::from(cache.entries.len() < count);
        kept += usize::from(cache.entries.len() == count);
        via_table += usize::from((0..count).any(|i| word(arr_in, i * 28) & 0xC000_0000 == 0x4000_0000));
        via_object += usize::from(!host.asked.is_empty());
    }
    assert!(removed > 0 && kept > 0 && via_table > 0 && via_object > 0, "{removed} {kept} {via_table} {via_object}");
}

/// `0x6C7030` (`ecx` = n, `esi` = n record pointers): the quicksort by the float at `+0x1C`, `eax` the swap count.
#[test]
fn fn_006c7030_sort_by_priority() {
    let v = load(include_str!("fn_vectors/006c7030.vec"), "0x006c7030");
    let (mut swapped, mut nan_rows) = (0, 0);
    for c in returned(&v) {
        let n = c.input_u32(0) as usize;
        assert!(n <= 6, "case {}", c.index);
        let arr_in = &c.inputs[1];
        let key = |h: u32| f32::from_bits(word(&c.inputs[2 + h as usize], 0x1C));
        let mut handles: Vec<u32> = (0..n as u32).collect();
        let swaps = sort_by_priority(&mut handles, &key);
        assert_eq!(swaps, c.output_u32(0), "case {} swaps", c.index);
        let out = &c.outputs[1];
        for (k, h) in handles.iter().enumerate() {
            assert_eq!(word(out, k * 4), word(arr_in, *h as usize * 4), "case {} element {k}", c.index);
        }
        assert_eq!(out[n * 4..], arr_in[n * 4..], "case {} the rest stays", c.index);
        swapped += usize::from(swaps > 0);
        nan_rows += usize::from((0..n as u32).any(|h| key(h).is_nan()));
    }
    assert!(swapped > 0 && nan_rows > 0, "swapped {swapped}, nan rows {nan_rows}");
}

/// The net state table out of `b`: the bytes of the static table, `shift` = how far into the table `b` starts (0 for the table
/// itself, `0x14` for the embedded object `0x6C7320` is called on); fields below `shift` read as 0.
fn table_from(b: &[u8], shift: usize) -> NetStateTable {
    let at = |x: usize| x - shift;
    let byte = |x: usize| if x >= shift { b[at(x)] } else { 0 };
    let w = |x: usize| if x >= shift { word(b, at(x)) } else { 0 };
    let h = |x: usize| u16::from_le_bytes([b[at(x)], b[at(x) + 1]]);
    NetStateTable {
        flags: byte(4),
        flag_10: byte(0x10),
        flag_18: byte(0x18),
        word_1c: w(0x1C),
        slots: (0..CHANNELS)
            .map(|k| {
                let o = 0x20 + 0x18 * k;
                ChannelSlot {
                    key: w(o + 4),
                    id: h(o + 8),
                    flags: h(o + 0xA),
                    incoming_key: w(o + 0xC),
                    incoming_id: h(o + 0x10),
                    flags_12: h(o + 0x12),
                    flags_14: b[at(o + 0x14)],
                }
            })
            .collect(),
        block: b[at(0x54B0)..at(0x54B0) + 0x80].to_vec(),
        quad: [0, 8, 16, 24].map(|k| u64::from_le_bytes(b[at(0x5530) + k..at(0x5530) + k + 8].try_into().unwrap_or([0; 8]))),
        flag_5550: b[at(0x5550)],
        flag_5551: b[at(0x5551)],
        flag_5552: b[at(0x5552)],
        flag_5553: b[at(0x5553)],
        mask_id: w(0x5554) as i32,
    }
}

/// Every modelled byte of `t` against the exe's `out` bytes (same `shift` as [`table_from`]).
fn assert_table(case: u32, t: &NetStateTable, out: &[u8], shift: usize) {
    let at = |x: usize| x - shift;
    for (k, s) in t.slots.iter().enumerate() {
        let o = 0x20 + 0x18 * k;
        assert_eq!(s.key, word(out, at(o + 4)), "case {case} slot {k} key");
        assert_eq!(s.id, u16::from_le_bytes([out[at(o + 8)], out[at(o + 9)]]), "case {case} slot {k} id");
        assert_eq!(s.flags, u16::from_le_bytes([out[at(o + 0xA)], out[at(o + 0xB)]]), "case {case} slot {k} flags");
        assert_eq!(s.flags_12, u16::from_le_bytes([out[at(o + 0x12)], out[at(o + 0x13)]]), "case {case} slot {k} +0x12");
        assert_eq!(s.flags_14, out[at(o + 0x14)], "case {case} slot {k} +0x14");
        assert_eq!(s.incoming_key, word(out, at(o + 0xC)), "case {case} slot {k} +0xC");
        assert_eq!(s.incoming_id, u16::from_le_bytes([out[at(o + 0x10)], out[at(o + 0x11)]]), "case {case} slot {k} +0x10");
    }
    assert_eq!(t.block, out[at(0x54B0)..at(0x54B0) + 0x80], "case {case} +0x54B0 block");
    for (k, q) in t.quad.iter().enumerate() {
        assert_eq!(q.to_le_bytes(), out[at(0x5530) + 8 * k..at(0x5530) + 8 * k + 8], "case {case} quad {k}");
    }
    assert_eq!(t.flag_5550, out[at(0x5550)], "case {case} +0x5550");
    assert_eq!(t.flag_5551, out[at(0x5551)], "case {case} +0x5551");
    assert_eq!(t.flag_5552, out[at(0x5552)], "case {case} +0x5552");
    assert_eq!(t.flag_5553, out[at(0x5553)], "case {case} +0x5553");
    assert_eq!(t.mask_id as u32, word(out, at(0x5554)), "case {case} +0x5554");
    if shift == 0 {
        assert_eq!(t.flags, out[4], "case {case} +4");
        assert_eq!(t.flag_10, out[0x10], "case {case} +0x10");
        assert_eq!(t.flag_18, out[0x18], "case {case} +0x18");
        assert_eq!(t.word_1c, word(out, 0x1C), "case {case} +0x1C");
    }
}

/// `0x6C7120`, the table constructor: flag bytes, the element constructor over the slots, the id word, `+0x18`, `+0x1C`.
#[test]
fn fn_006c7120_construct() {
    let v = load(include_str!("fn_vectors/006c7120.vec"), "0x006c7120");
    for c in returned(&v) {
        let mut t = table_from(&c.inputs[0], 0);
        t.construct();
        let out = &c.outputs[1];
        assert_eq!(c.output_u32(0), 0x014F_9F48, "case {} eax", c.index);
        assert_table(c.index, &t, out, 0);
        assert_eq!(word(out, 0), 0x00BC_F724, "case {} vtable word", c.index);
        assert_eq!(word(out, 0x14), 0x00BC_F750, "case {} embedded vtable word", c.index);
        for k in 0..CHANNELS {
            assert_eq!(word(out, 0x20 + 0x18 * k), 0x00BB_0A34, "case {} slot {k} vtable word", c.index);
        }
    }
}

/// A host recording the table's calls in order: `(kind, value)`, kind 0 = release (the id), 1 = send, 2 = a slot's init/shutdown.
#[derive(Default)]
struct TableHost {
    events: Vec<(u32, u32)>,
}

impl ChannelHost for TableHost {
    fn slot_init(&mut self, index: u32) {
        self.events.push((2, index));
    }
    fn slot_shutdown(&mut self, index: u32) {
        self.events.push((2, index));
    }
    fn release_id(&mut self, id: i32) {
        self.events.push((0, id as u32));
    }
    fn call_700650(&mut self, arg: u32) {
        self.events.push((1, arg));
    }
    fn player(&mut self, _i: i32) -> Option<PlayerWords> {
        panic!("the init, shutdown and resend functions ask for no player")
    }
    fn revive(&mut self, _character: u32) {
        panic!("the init, shutdown and resend functions revive nothing")
    }
    fn slot_receive(&mut self, _index: u32, _message: &mut SlotMessage) {
        panic!("the init, shutdown and resend functions take no message")
    }
    fn post_event(&mut self, _hash: u32, _value: u32) {
        panic!("the init, shutdown and resend functions post no event")
    }
}

/// The restart's and the message's callees: `0x6CDAF0` answers `players` one call after another, as the spec's list does.
struct RestartRec {
    players: Vec<Option<PlayerWords>>,
    asked: usize,
    events: Vec<(&'static str, Vec<u32>)>,
}

impl RestartRec {
    /// The players of a spec's list `A, A, B, B, none, C, C, D, D` over the objects at `inputs[first..]`.
    fn new(inputs: &[Vec<u8>], first: usize, list: &[Option<usize>]) -> RestartRec {
        let players = list
            .iter()
            .map(|p| p.map(|k| PlayerWords { character: word(&inputs[first + k], 0x20), word_30: word(&inputs[first + k], 0x30) }))
            .collect();
        RestartRec { players, asked: 0, events: Vec::new() }
    }
}

impl ChannelHost for RestartRec {
    fn slot_init(&mut self, _index: u32) {}
    fn slot_shutdown(&mut self, _index: u32) {}
    fn release_id(&mut self, _id: i32) {}
    fn call_700650(&mut self, _arg: u32) {}
    fn player(&mut self, i: i32) -> Option<PlayerWords> {
        let answer = self.players[self.asked];
        self.asked += 1;
        self.events.push(("player", vec![i as u32]));
        answer
    }
    fn revive(&mut self, character: u32) {
        self.events.push(("revive", vec![character]));
    }
    fn slot_receive(&mut self, index: u32, message: &mut SlotMessage) {
        self.events.push(("take", vec![index, u32::from(message.id), u32::from(message.flags)]));
    }
    fn post_event(&mut self, hash: u32, value: u32) {
        self.events.push(("post", vec![hash, value]));
    }
}

/// `0x6C75B0`: the flag byte by the server flag, the revive of every player that has a character, `+0x5552` = 0.
#[test]
fn fn_006c75b0_set_restart() {
    let v = load(include_str!("fn_vectors/006c75b0.vec"), "0x006c75b0");
    let (mut revived, mut skipped, mut off) = (0, 0, 0);
    for c in returned(&v) {
        let tail = &c.inputs[2];
        let players = word(&c.inputs[4], 0) as i32;
        assert!(players <= 4, "case {} players {players}: the spec has four", c.index);
        let mut t = NetStateTable { flag_5550: tail[0], flag_5551: tail[1], flag_5552: tail[2], flag_5553: tail[3], ..NetStateTable::default() };
        let list = [Some(0), Some(0), Some(1), Some(1), None, Some(2), Some(2), Some(3), Some(3)];
        let mut host = RestartRec::new(&c.inputs, 5, &list);
        t.set_restart(c.input_u32(0) as u8, c.inputs[3][0] != 0, players, &mut host);
        let out = &c.outputs[0];
        assert_eq!([t.flag_5550, t.flag_5551, t.flag_5552, t.flag_5553], out[0..4], "case {} +0x5550..3", c.index);
        assert_eq!(out[4..], tail[4..], "case {} the rest", c.index);
        let exe: Vec<(&str, Vec<u32>)> = calls(&c.outputs[1], &[&[0], &[0]])
            .iter()
            .map(|s| (if s.stub == 0 { "player" } else { "revive" }, vec![s.words[0]]))
            .collect();
        assert_eq!(host.events, exe, "case {} calls", c.index);
        let n = host.events.iter().filter(|e| e.0 == "revive").count();
        revived += n;
        skipped += usize::from(players > 0 && n < players as usize);
        off += usize::from(host.events.is_empty());
    }
    assert!(revived > 0 && skipped > 0 && off > 0, "revived {revived}, skipped {skipped}, off {off}");
}

/// `0x6C77B0`: the restart flags of a kind-6 message and which ids reach their slot's method.
#[test]
fn fn_006c77b0_receive() {
    let v = load(include_str!("fn_vectors/006c77b0.vec"), "0x006c77b0");
    let (mut taken, mut refused, mut restarted) = (0, 0, 0);
    for c in returned(&v) {
        let body = &c.inputs[1];
        let mut message = SlotMessage { id: u16::from_le_bytes([body[4], body[5]]), flags: u16::from_le_bytes([body[6], body[7]]) };
        let tail = &c.inputs[6];
        let mut t = NetStateTable { flag_5550: tail[0], flag_5551: tail[1], flag_5552: tail[2], flag_5553: tail[3], ..NetStateTable::default() };
        // the slots the spec maps: index, the captured output they are in and their offset there
        let mapped: [(usize, usize, usize); 5] = [(0, 0, 0), (5, 1, 0), (0x383, 2, 0), (0x384, 2, 0x18), (0x385, 2, 0x30)];
        for (index, out, at) in mapped {
            let input = &c.inputs[3 + out];
            t.slots[index].flags_12 = u16::from_le_bytes([input[at + 0x12], input[at + 0x13]]);
        }
        let list = [Some(0), Some(0)];
        let mut host = RestartRec::new(&c.inputs, 11, &list);
        let players = word(&c.inputs[10], 0) as i32;
        assert!(players <= 1, "case {} players {players}: the spec has one", c.index);
        t.receive(&mut message, c.inputs[8][0] != 0, c.inputs[9][0] != 0, players, &mut host);
        for (index, out, at) in mapped {
            let mut want = c.inputs[3 + out][at..at + 0x18].to_vec();
            want[0x12..0x14].copy_from_slice(&t.slots[index].flags_12.to_le_bytes());
            assert_eq!(want, c.outputs[out][at..at + 0x18], "case {} slot {index}", c.index);
        }
        assert_eq!([t.flag_5550, t.flag_5551, t.flag_5552, t.flag_5553], c.outputs[3][0..4], "case {} +0x5550..3", c.index);
        let layout: [&[usize]; 6] = [&[0, 8], &[0], &[0], &[4], &[0], &[0, 0, 0, 0, 0, 0]];
        let mut exe: Vec<(&str, Vec<u32>)> = Vec::new();
        let mut value = None;
        for s in calls(&c.outputs[4], &layout) {
            match s.stub {
                0 => {
                    let m = &s.bytes[1];
                    let index = (s.words[0] - 0x014F_9F68) / 0x18;
                    let id = u32::from(u16::from_le_bytes([m[4], m[5]]));
                    exe.push(("take", vec![index, id, u32::from(u16::from_le_bytes([m[6], m[7]]))]));
                }
                1 => exe.push(("player", vec![s.words[0]])),
                2 => exe.push(("revive", vec![s.words[0]])),
                3 => assert_eq!(word(&s.bytes[0], 0), word(&c.inputs[13], 0x18), "case {} the event's object", c.index),
                4 => value = Some(s.words[0]),
                _ => exe.push(("post", vec![s.words[0], value.take().expect("0x4B29C0 before the core")])),
            }
        }
        assert_eq!(host.events, exe, "case {} calls", c.index);
        taken += usize::from(host.events.iter().any(|e| e.0 == "take"));
        refused += usize::from(!host.events.iter().any(|e| e.0 == "take"));
        restarted += usize::from(host.events.iter().any(|e| e.0 == "post"));
    }
    assert!(taken > 0 && refused > 0 && restarted > 0, "taken {taken}, refused {refused}, restarted {restarted}");
}

/// `0x6C7390`: run with the stack residue 0 (the harness's stack), every byte of the captured slots equal; with all ones,
/// the flag bits the exe defines (`0x009F`) equal and the others the residue's.
#[test]
fn fn_006c7390_claim_slot() {
    let v = load(include_str!("fn_vectors/006c7390.vec"), "0x006c7390");
    let (mut filled, mut kept, mut client) = (0, 0, 0);
    for c in returned(&v) {
        for residue in [0u16, 0xFFFF] {
            let mut t = NetStateTable { word_1c: word(&c.inputs[4], 0), ..NetStateTable::default() };
            let mapped = [(0usize, 5usize), (1, 6), (2, 7), (5, 8)];
            for (index, input) in mapped {
                let b = &c.inputs[input];
                t.slots[index] = ChannelSlot {
                    key: word(b, 4),
                    id: u16::from_le_bytes([b[8], b[9]]),
                    flags: u16::from_le_bytes([b[0xA], b[0xB]]),
                    incoming_key: word(b, 0xC),
                    incoming_id: u16::from_le_bytes([b[0x10], b[0x11]]),
                    flags_12: u16::from_le_bytes([b[0x12], b[0x13]]),
                    flags_14: b[0x14],
                };
            }
            let before = t.slots.clone();
            let mut cursor = u16::from_le_bytes([c.inputs[9][0], c.inputs[9][1]]);
            let server = c.inputs[10][0] != 0;
            t.claim_slot(c.input_u32(3), c.input_u32(0) as u8, c.input_u32(1) as u8, server, residue, &mut cursor);
            assert_eq!(t.word_1c, word(&c.outputs[0], 0), "case {} +0x1C", c.index);
            // the exe's window-message call and its block, which the port does not make
            let sent = calls(&c.outputs[7], &[&[0, 0, 0, 0]]);
            assert_eq!(sent.len(), 1, "case {} one SendMessageA", c.index);
            assert_eq!(sent[0].words, [0x0002_0002, 0xC123, 0, 0x00ED_B234], "case {} its arguments", c.index);
            let block = &c.outputs[6];
            assert_eq!([word(block, 0), word(block, 0x10), word(block, 0x14)], [0, 0x64, 0x014F_9F64], "case {} its block", c.index);
            assert_eq!(cursor, u16::from_le_bytes([c.outputs[5][0], c.outputs[5][1]]), "case {} cursor", c.index);
            for (out, (index, input)) in mapped.iter().enumerate() {
                let slot = &t.slots[*index];
                let exe = &c.outputs[1 + out];
                let written = *slot != before[*index];
                let mut want = c.inputs[*input].clone();
                want[4..8].copy_from_slice(&slot.key.to_le_bytes());
                want[8..10].copy_from_slice(&slot.id.to_le_bytes());
                let defined = if written { 0x009F } else { 0xFFFF };
                let flags = (u16::from_le_bytes([exe[0xA], exe[0xB]]) & defined) | (slot.flags & !defined);
                assert_eq!(slot.flags & defined, flags & defined, "case {} residue {residue:#x} slot {index} flags", c.index);
                if written {
                    assert_eq!(slot.flags & !defined, residue & !defined, "case {} slot {index} residue bits", c.index);
                }
                want[0xA..0xC].copy_from_slice(&flags.to_le_bytes());
                want[0x14] = slot.flags_14;
                // the exe's residue bits are the harness's zeros
                let mut got = exe.clone();
                if written && residue != 0 {
                    got[0xA..0xC].copy_from_slice(&flags.to_le_bytes());
                }
                assert_eq!(want, got, "case {} residue {residue:#x} slot {index}", c.index);
            }
            assert_eq!(t.slots.iter().zip(before.iter()).enumerate().filter(|(i, (a, b))| a != b && ![0, 1, 2, 5].contains(i)).count(), 0);
            let changed = t.slots != before;
            if residue == 0 {
                filled += usize::from(changed);
                kept += usize::from(server && !changed);
                client += usize::from(!server);
            }
        }
    }
    assert!(filled > 0 && kept > 0 && client > 0, "filled {filled}, kept {kept}, client {client}");
}

/// `0x6C71D0`: every slot's init, the id from the mask, the flag bytes, the cleared tail.
#[test]
fn fn_006c71d0_init() {
    let v = load(include_str!("fn_vectors/006c71d0.vec"), "0x006c71d0");
    let (mut holes, mut full) = (0, 0);
    for c in returned(&v) {
        let mut t = table_from(&c.inputs[0], 0);
        let mut mask = word(&c.inputs[2], 0);
        let mut host = TableHost::default();
        t.init(&mut mask, &mut host);
        let seen = calls(&c.outputs[2], &[&[0]]);
        assert_eq!(seen.len(), CHANNELS, "case {} one call per slot", c.index);
        let this = seen[0].words[0] - 0x20;
        for (k, call) in seen.iter().enumerate() {
            assert_eq!(call.words[0], this + 0x20 + 0x18 * k as u32, "case {} call {k}", c.index);
            assert_eq!(host.events[k], (2, k as u32), "case {} event {k}", c.index);
        }
        assert_eq!(host.events.len(), CHANNELS, "case {} events", c.index);
        assert_table(c.index, &t, &c.outputs[0], 0);
        assert_eq!(mask, word(&c.outputs[1], 0), "case {} the mask", c.index);
        if word(&c.inputs[2], 0) == u32::MAX {
            full += 1;
        } else {
            holes += 1;
        }
    }
    assert!(holes > 0 && full > 0, "holes {holes}, full {full}");
}

/// `0x6C7280`: the id released and cleared, every slot's shutdown, the flag bytes, `0x700650(1)` when `+0x5553` is set.
#[test]
fn fn_006c7280_shutdown() {
    let v = load(include_str!("fn_vectors/006c7280.vec"), "0x006c7280");
    let (mut sent, mut quiet) = (0, 0);
    for c in returned(&v) {
        let mut t = table_from(&c.inputs[0], 0);
        let mut host = TableHost::default();
        let pending = t.flag_5553 != 0;
        t.shutdown(&mut host);
        let seen = calls(&c.outputs[1], &[&[4], &[0], &[0]]);
        assert_eq!(seen.len(), host.events.len(), "case {} call count", c.index);
        let this = seen[1].words[0] - 0x20;
        for (k, (call, ev)) in seen.iter().zip(host.events.iter()).enumerate() {
            let got = match call.stub {
                0 => (0, word(&call.bytes[0], 0)),
                1 => (1, call.words[0]),
                _ => (2, (call.words[0] - this - 0x20) / 0x18),
            };
            assert_eq!(got, *ev, "case {} call {k}", c.index);
        }
        assert_table(c.index, &t, &c.outputs[0], 0);
        if pending {
            sent += 1;
        } else {
            quiet += 1;
        }
    }
    assert!(sent > 0 && quiet > 0, "sent {sent}, quiet {quiet}");
}

/// `0x6C7320` (`ecx` = the table + 0x14, `[0xDFBD78]`): bit 1 of `+0x14` on the slots in use when the flag is set; the tail cleared.
#[test]
fn fn_006c7320_mark_resend() {
    let v = load(include_str!("fn_vectors/006c7320.vec"), "0x006c7320");
    let (mut marked, mut left) = (0, 0);
    for c in returned(&v) {
        let mut t = table_from(&c.inputs[0], 0x14);
        let server = c.inputs[2][0] != 0;
        t.mark_resend(server);
        assert_table(c.index, &t, &c.outputs[0], 0x14);
        // every byte the port does not model (the vtable word at the start, the rest of each slot) is as the exe's input had it
        let mut want = c.inputs[0].clone();
        for (k, s) in t.slots.iter().enumerate() {
            want[0x20 + 0x18 * k + 0x14 - 0x14] = s.flags_14;
        }
        want[0x54B0 - 0x14..0x54B0 - 0x14 + 0x80].copy_from_slice(&t.block);
        for (k, q) in t.quad.iter().enumerate() {
            want[0x5530 - 0x14 + 8 * k..0x5530 - 0x14 + 8 * k + 8].copy_from_slice(&q.to_le_bytes());
        }
        assert_eq!(want, c.outputs[0], "case {} the whole object", c.index);
        if server {
            marked += 1;
        } else {
            left += 1;
        }
    }
    assert!(marked > 0 && left > 0, "marked {marked}, left {left}");
}

/// `0x6C7880` (`edi` = the table, `edx` = the key, `[0x1176194]` the cursor): a slot by key, else a free slot from the cursor.
#[test]
fn fn_006c7880_find_slot() {
    let v = load(include_str!("fn_vectors/006c7880.vec"), "0x006c7880");
    let (mut by_key, mut at_cursor, mut walked, mut none) = (0, 0, 0, 0);
    for c in returned(&v) {
        let key = c.input_u32(0);
        let t = table_from(&c.inputs[1], 0);
        let cursor_in = u16::from_le_bytes([c.inputs[2][0], c.inputs[2][1]]);
        let mut cursor = cursor_in;
        let got = t.find_slot(key, &mut cursor);
        assert_eq!(u32::from(got), c.output_u32(0), "case {} eax", c.index);
        assert_eq!(cursor, u16::from_le_bytes([c.outputs[1][0], c.outputs[1][1]]), "case {} cursor", c.index);
        if t.slots.iter().take(0x384).any(|s| s.key == key) {
            by_key += 1;
        } else if got == 0 {
            none += 1;
        } else if got == cursor_in {
            at_cursor += 1;
        } else {
            walked += 1;
        }
    }
    assert!(by_key > 0 && at_cursor > 0 && walked > 0 && none > 0, "{by_key} {at_cursor} {walked} {none}");
}

/// The event queue out of `b`: the bytes of the static queue, `shift` = how far into the queue `b` starts (0, or `0x18` for the
/// entries alone); the id word is read when `b` reaches `+0x11018`.
fn queue_from(b: &[u8], shift: usize) -> EventQueue {
    let at = |x: usize| x - shift;
    EventQueue {
        flags: if shift == 0 { b[4] } else { 0 },
        flag_10: if shift == 0 { b[0x10] } else { 0 },
        entries: (0..ENTRIES)
            .map(|i| {
                let o = ENTRIES_AT + ENTRY_BYTES * i;
                EventEntry {
                    payload: b[at(o + 4)..at(o + 4) + PAYLOAD_BYTES].try_into().unwrap_or([0; PAYLOAD_BYTES]),
                    incoming_head: b.get(at(o + 0x44)..at(o + 0x80)).and_then(|h| h.try_into().ok()).unwrap_or([0; 0x3C]),
                    flags_80: b.get(at(o + 0x80)).copied().unwrap_or(0),
                    incoming_tail: b.get(at(o + 0x81)..at(o + 0x84)).and_then(|t| t.try_into().ok()).unwrap_or([0; 3]),
                    flags_84: b.get(at(o + 0x84)).copied().unwrap_or(0),
                }
            })
            .collect(),
        mask_id: if b.len() >= at(0x11020) { word(b, at(0x11018)) as i32 } else { 0 },
    }
}

/// Every modelled byte of `q` against the exe's `out` bytes (same `shift` as [`queue_from`]); `with_id` when `out` has `+0x11018`.
fn assert_queue(case: u32, q: &EventQueue, out: &[u8], shift: usize, with_id: bool) {
    let at = |x: usize| x - shift;
    for (i, e) in q.entries.iter().enumerate() {
        let o = ENTRIES_AT + ENTRY_BYTES * i;
        assert_eq!(e.payload[..], out[at(o + 4)..at(o + 4) + PAYLOAD_BYTES], "case {case} entry {i} record");
        assert_eq!(e.flags_80, out.get(at(o + 0x80)).copied().unwrap_or(0), "case {case} entry {i} +0x80");
        assert_eq!(e.flags_84, out.get(at(o + 0x84)).copied().unwrap_or(0), "case {case} entry {i} +0x84");
        // the incoming half, zero where the capture ends before it, as `queue_from` loads it
        let half: [u8; PAYLOAD_BYTES] = std::array::from_fn(|k| out.get(at(o + 0x44) + k).copied().unwrap_or(0));
        assert_eq!(e.incoming(), half, "case {case} entry {i} incoming half");
    }
    if with_id {
        assert_eq!(q.mask_id as u32, word(out, at(0x11018)), "case {case} +0x11018");
    }
    if shift == 0 {
        assert_eq!(q.flags, out[4], "case {case} +4");
        assert_eq!(q.flag_10, out[0x10], "case {case} +0x10");
    }
}

/// A host recording the queue's calls in order: `(kind, value)`, 0 = release (the id), 1 = an entry's init / shutdown / serve,
/// 2 = an entry's receive, 3 = the player count.
struct QueueRec {
    events: Vec<(u32, u32)>,
    players: i32,
    object: u32,
}

impl QueueHost for QueueRec {
    fn entry_init(&mut self, index: u32) {
        self.events.push((1, index));
    }
    fn entry_shutdown(&mut self, index: u32) {
        self.events.push((1, index));
    }
    fn release_id(&mut self, id: i32) {
        self.events.push((0, id as u32));
    }
    fn player_count(&mut self) -> i32 {
        self.events.push((3, 0));
        self.players
    }
    fn entry_serve(&mut self, index: u32) {
        self.events.push((1, index));
    }
    fn entry_receive(&mut self, index: u32) {
        self.events.push((2, index));
    }
    fn object_word(&mut self, arg: u32, _local: &mut u32) -> u32 {
        self.events.push((4, arg));
        self.object
    }
}

/// `0x6C8190`, the queue constructor: flag bytes, the element constructor over the entries, the id word.
#[test]
fn fn_006c8190_construct() {
    let v = load(include_str!("fn_vectors/006c8190.vec"), "0x006c8190");
    for c in returned(&v) {
        let mut q = queue_from(&c.inputs[0], 0);
        q.construct();
        let out = &c.outputs[1];
        assert_eq!(c.output_u32(0), 0x014F_F4A0, "case {} eax", c.index);
        assert_queue(c.index, &q, out, 0, true);
        assert_eq!(word(out, 0), 0x00BC_F9B8, "case {} vtable word", c.index);
        assert_eq!(word(out, 0x14), 0x00BC_F9E8, "case {} embedded vtable word", c.index);
        for i in 0..ENTRIES {
            assert_eq!(word(out, 0x18 + 0x88 * i), 0x00BB_0A74, "case {} entry {i} vtable word", c.index);
        }
    }
}

/// `0x6C8230`: every entry's init, the id from the mask.
#[test]
fn fn_006c8230_init() {
    let v = load(include_str!("fn_vectors/006c8230.vec"), "0x006c8230");
    let (mut holes, mut full) = (0, 0);
    for c in returned(&v) {
        let mut q = queue_from(&c.inputs[1], 0);
        let mut mask = word(&c.inputs[3], 0);
        let mut host = QueueRec { events: Vec::new(), players: 0, object: 0 };
        q.init(&mut mask, &mut host);
        let seen = calls(&c.outputs[2], &[&[0]]);
        assert_eq!(seen.len(), ENTRIES, "case {} one call per entry", c.index);
        for (i, call) in seen.iter().enumerate() {
            assert_eq!(call.words[0], 0x014F_F4B8 + 0x88 * i as u32, "case {} call {i}", c.index);
            assert_eq!(host.events[i], (1, i as u32), "case {} event {i}", c.index);
        }
        assert_eq!(q.mask_id as u32, word(&c.outputs[0], 0), "case {} the id", c.index);
        assert_eq!(mask, word(&c.outputs[1], 0), "case {} the mask", c.index);
        if word(&c.inputs[3], 0) == u32::MAX {
            full += 1;
        } else {
            holes += 1;
        }
    }
    assert!(holes > 0 && full > 0, "holes {holes}, full {full}");
}

/// `0x6C8290`: the id released and cleared, every entry's shutdown.
#[test]
fn fn_006c8290_shutdown() {
    let v = load(include_str!("fn_vectors/006c8290.vec"), "0x006c8290");
    for c in returned(&v) {
        let mut q = queue_from(&c.inputs[1], 0);
        let mut host = QueueRec { events: Vec::new(), players: 0, object: 0 };
        q.shutdown(&mut host);
        let seen = calls(&c.outputs[1], &[&[4], &[0]]);
        assert_eq!(seen.len(), host.events.len(), "case {} call count", c.index);
        for (k, (call, ev)) in seen.iter().zip(host.events.iter()).enumerate() {
            let got = if call.stub == 0 { (0, word(&call.bytes[0], 0)) } else { (1, (call.words[0] - 0x014F_F4B8) / 0x88) };
            assert_eq!(got, *ev, "case {} call {k}", c.index);
        }
        assert_eq!(q.mask_id as u32, word(&c.outputs[0], 0), "case {} the id", c.index);
    }
}

/// `0x6C82D0` (`ecx` = the queue + 0x14, `[0xDFBD78]`): bit 1 of `+0x84` on the entries in use when the flag is set.
#[test]
fn fn_006c82d0_mark_resend() {
    let v = load(include_str!("fn_vectors/006c82d0.vec"), "0x006c82d0");
    let (mut marked, mut left, mut changed) = (0, 0, 0);
    for c in returned(&v) {
        let before = queue_from(&c.inputs[2], 0x18);
        let mut q = before.clone();
        let server = c.inputs[3][0] != 0;
        q.mark_resend(server);
        assert_queue(c.index, &q, &c.outputs[0], 0x18, false);
        // every byte the port does not model (each entry's vtable word and the rest of it) is as the exe's input had it
        let mut want = c.inputs[2].clone();
        for (i, e) in q.entries.iter().enumerate() {
            if let Some(b) = want.get_mut(ENTRY_BYTES * i + 0x84) {
                *b = e.flags_84;
            }
        }
        assert_eq!(want, c.outputs[0], "case {} the whole entry block", c.index);
        changed += usize::from(q != before);
        if server {
            marked += 1;
        } else {
            left += 1;
        }
    }
    assert!(marked > 0 && left > 0 && changed > 0, "marked {marked}, left {left}, changed {changed}");
}

/// `0x6C8330` (`edi` = the queue, `esi` = the key, one stack byte, `[0x1176198]`): an entry by key and kind, else a free one.
#[test]
fn fn_006c8330_claim() {
    let v = load(include_str!("fn_vectors/006c8330.vec"), "0x006c8330");
    let (mut by_key, mut at_cursor, mut walked, mut none) = (0, 0, 0, 0);
    for c in returned(&v) {
        let key = c.input_u32(0);
        let q = queue_from(&c.inputs[1], 0);
        let kind = c.input_u32(2) as u8;
        let cursor_in = u16::from_le_bytes([c.inputs[3][0], c.inputs[3][1]]);
        let mut cursor = cursor_in;
        let got = q.claim(key, kind, &mut cursor);
        assert_eq!(u32::from(got), c.output_u32(0) & 0xFFFF, "case {} eax", c.index);
        assert_eq!(cursor, u16::from_le_bytes([c.outputs[1][0], c.outputs[1][1]]), "case {} cursor", c.index);
        let hit = q.entries.iter().any(|e| e.flags_40() & 1 != 0 && (e.kind() & 3) == u32::from(kind) && kind <= 2 && e.key() == key);
        if hit {
            by_key += 1;
        } else if got == 0 && cursor == cursor_in && q.entries[cursor_in as usize].flags_40() & 1 != 0 {
            none += 1;
        } else if got == cursor_in {
            at_cursor += 1;
        } else {
            walked += 1;
        }
    }
    assert!(by_key > 0 && at_cursor > 0 && walked > 0 && none > 0, "{by_key} {at_cursor} {walked} {none}");
}

/// The pump `0x6C86B0` against one vectors file; `players` is the count the spec's `0x6CDAC0` stub returned.
fn pump_case(text: &str, players: i32) -> (usize, usize) {
    let v = load(text, "0x006c86b0");
    let (mut serve, mut receive) = (0, 0);
    for c in returned(&v) {
        let q = queue_from(&c.inputs[0], 0x18);
        let (net, client, server) = (c.inputs[2][0] != 0, c.inputs[3][0] != 0, c.inputs[4][0] != 0);
        let mut host = QueueRec { events: Vec::new(), players, object: 0 };
        q.pump(net, server, client, &mut host);
        let seen = calls(&c.outputs[0], &[&[], &[0], &[0]]);
        assert_eq!(seen.len(), host.events.len(), "case {} call count", c.index);
        for (k, (call, ev)) in seen.iter().zip(host.events.iter()).enumerate() {
            let at = |w: u32| (w - 0x014F_F4B8) / 0x88;
            let got = match call.stub {
                0 => (3, 0),
                1 => (1, at(call.words[0])),
                _ => (2, at(call.words[0])),
            };
            assert_eq!(got, *ev, "case {} call {k}", c.index);
        }
        serve += host.events.iter().filter(|e| e.0 == 1).count();
        receive += host.events.iter().filter(|e| e.0 == 2).count();
    }
    (serve, receive)
}

/// `0x6C86B0` on the server with one player: the player count is read and nothing is served.
#[test]
fn fn_006c86b0_pump_one_player() {
    let (serve, receive) = pump_case(include_str!("fn_vectors/006c86b0_one.vec"), 1);
    assert_eq!((serve, receive), (0, 0));
}

/// `0x6C86B0` on the server with two players: every entry is served.
#[test]
fn fn_006c86b0_pump_two_players() {
    let (serve, receive) = pump_case(include_str!("fn_vectors/006c86b0_two.vec"), 2);
    assert_eq!((serve, receive), (2 * ENTRIES, 0));
}

/// `0x6C86B0` on a client: the entries with `+0x80` or `+0x40` set are received.
#[test]
fn fn_006c86b0_pump_client() {
    let (serve, receive) = pump_case(include_str!("fn_vectors/006c86b0_cli.vec"), 1);
    assert_eq!(serve, 0);
    assert!(receive > 0, "receive {receive}");
}

/// Runs one post on a local of `fill` bytes and returns the queue after it, the claimed index, the host's events and the cursor.
type PostRun<'a> = &'a dyn Fn(&mut EventQueue, &mut [u8; PAYLOAD_BYTES], &mut u16, &mut QueueRec) -> u16;
type PostOut = (EventQueue, u16, Vec<(u32, u32)>, u16);

fn run_post(
    run: PostRun<'_>,
    q0: &EventQueue,
    cursor0: u16,
    object: u32,
    fill: u8,
) -> PostOut {
    let mut q = q0.clone();
    let mut local = [fill; PAYLOAD_BYTES];
    let mut cursor = cursor0;
    let mut host = QueueRec { events: Vec::new(), players: 0, object };
    let idx = run(&mut q, &mut local, &mut cursor, &mut host);
    (q, idx, host.events, cursor)
}

/// The shared body of the post tests: `queue_slot` is the vectors' input slot of the queue, `run` the port's post.
type PostCase<'a> = &'a dyn Fn(&mut EventQueue, u32, u8, &[u32], &mut [u8; PAYLOAD_BYTES], &mut u16, &mut QueueRec) -> u16;

/// Cases with the record built / not built, and entries claimed by index.
#[derive(Default)]
struct PostCounts {
    built: usize,
    skipped: usize,
    claimed: [usize; 3],
}

/// The entries the post specs capture, in the order of their outputs.
const CAPTURED: [usize; 3] = [0, 3, 5];

/// The harness's stack is all zero, so the port's local is too: the claimed entry then equals the exe's in every byte. What a
/// post does to a local that is not zero is [`post_defined_bits_case`].
fn post_case(
    text: &str,
    function: &str,
    queue_slot: usize,
    run: PostCase<'_>,
    arg_word: &dyn Fn(&[u32]) -> u32,
) -> PostCounts {
    let v = load(text, function);
    let mut counts = PostCounts::default();
    for c in returned(&v) {
        let has = (c.input_u32(0) & 0xFF) as u8;
        let key = c.input_u32(1);
        let args: Vec<u32> = (3..queue_slot).map(|i| c.input_u32(i)).collect();
        let q0 = queue_from(&c.inputs[queue_slot], 0);
        let cursor0 = u16::from_le_bytes([c.inputs[queue_slot + 1][0], c.inputs[queue_slot + 1][1]]);
        let object = word(&c.inputs[queue_slot + 2], 0);
        let go = |q: &mut EventQueue, local: &mut [u8; PAYLOAD_BYTES], cur: &mut u16, host: &mut QueueRec| {
            run(q, key, has, &args, local, cur, host)
        };
        let (qa, idx, events, cursor) = run_post(&go, &q0, cursor0, object, 0x00);
        let slot = CAPTURED.iter().position(|e| *e == usize::from(idx));
        let slot = slot.unwrap_or_else(|| panic!("case {} claimed entry {idx}, not one the spec captures", c.index));
        // each captured entry, whole: the input's bytes with the port's modelled fields over them
        for (out, i) in CAPTURED.iter().enumerate() {
            let at = ENTRIES_AT + ENTRY_BYTES * i;
            let mut want = c.inputs[queue_slot][at..at + ENTRY_BYTES].to_vec();
            want[4..4 + PAYLOAD_BYTES].copy_from_slice(&qa.entries[*i].payload);
            want[0x80] = qa.entries[*i].flags_80;
            want[0x84] = qa.entries[*i].flags_84;
            assert_eq!(want, c.outputs[out], "case {} entry {i}", c.index);
        }
        for (i, (after, before)) in qa.entries.iter().zip(q0.entries.iter()).enumerate() {
            assert!(i == usize::from(idx) || after == before, "case {} entry {i} is not the claimed one and changed", c.index);
        }
        assert_eq!(cursor,u16::from_le_bytes([c.outputs[3][0], c.outputs[3][1]]), "case {} cursor", c.index);
        let seen = calls(&c.outputs[4], &[&[0, 0]]);
        let object_calls: Vec<u32> = events.iter().filter(|e| e.0 == 4).map(|e| e.1).collect();
        assert_eq!(seen.iter().map(|s| s.words[0]).collect::<Vec<_>>(), object_calls, "case {} the 0x6D3A10 calls", c.index);
        assert_eq!(object_calls.len(), usize::from(has != 0), "case {} one call exactly when `has`", c.index);
        if has != 0 {
            assert_eq!(object_calls[0], arg_word(&args), "case {} the call's argument", c.index);
            counts.built += 1;
        } else {
            counts.skipped += 1;
        }
        counts.claimed[slot] += 1;
    }
    assert!(counts.built > 0 && counts.skipped > 0, "built {}, skipped {}", counts.built, counts.skipped);
    counts
}

/// The index pool of `b` (`0x1008` bytes) with the record addresses turned into handles (`index + 1` from `base`).
fn index_from(b: &[u8]) -> IndexPool {
    IndexPool {
        head: word(b, 0),
        absent: word(b, 4),
        values: (0..INDEX_SLOTS).map(|i| word(b, 8 + 4 * i)).collect(),
        slots: (0..INDEX_SLOTS).map(|i| word(b, 0x808 + 4 * i)).collect(),
    }
}

/// `index_from` with every value that is a record address turned into the record's handle.
fn index_handles(b: &[u8], base: u32) -> IndexPool {
    let mut index = index_from(b);
    index.absent = link_of(index.absent, base);
    for v in index.values.iter_mut() {
        *v = link_of(*v, base);
    }
    index
}

/// What the priority lookup's callees answer in one case, taken from the case's tables; the calls are recorded.
struct PriorityRec {
    object: Option<u32>,
    owner: Option<u32>,
    position: Option<[f32; 3]>,
    owner_calls: Vec<u32>,
    scored: Vec<(u32, [u32; 3], u32)>,
}

/// What the stand-in for `0x424770` answers in the tests; the exe's stub leaves `xmm0` alone, so no vector holds a score.
const SCORE: f32 = 7.5;

impl PriorityHost for PriorityRec {
    fn row_object(&mut self, _guid: u32) -> Option<u32> {
        self.object
    }
    fn object_guid(&mut self, object: u32) -> Option<u32> {
        self.owner_calls.push(object);
        self.owner
    }
    fn position(&mut self, _guid: u32) -> Option<[f32; 3]> {
        self.position
    }
    fn score(&mut self, viewers: u32, position: [f32; 3], radius: f32) -> f32 {
        self.scored.push((viewers, position.map(f32::to_bits), radius.to_bits()));
        SCORE
    }
}

/// `0x6C6640` against one vectors file; `null` when the spec's `0x6CDBF0` answers 0.
fn priority_case(text: &str, null: bool) -> (usize, usize, usize) {
    let v = load(text, "0x006c6640");
    let (mut own, mut scored, mut zero) = (0, 0, 0);
    for c in returned(&v) {
        let guid = c.input_u32(1);
        let (rows, rslots, objarr, xf, xslots, chunk) =
            (&c.inputs[2], &c.inputs[4], &c.inputs[5], &c.inputs[6], &c.inputs[8], &c.inputs[10]);
        // the case's tables: one object row and one transform row, both under guid 0x11 in bucket 1
        let has_row = word(rows, 0x0C) != 0 && word(rslots, 4) != u32::MAX && guid == 0x11;
        let object = Some(word(objarr, 8)).filter(|o| has_row && *o != 0);
        let has_xf = word(xf, 0x34) != 0 && word(xslots, 4) != u32::MAX && guid == 0x11;
        let position = has_xf.then(|| [0x40, 0x44, 0x48].map(|o| f32::from_bits(word(chunk, o))));
        let owner = if null { None } else { Some(word(&c.inputs[11], 0x20)) };
        let mut host = PriorityRec { object, owner, position, owner_calls: Vec::new(), scored: Vec::new() };
        let got = send_priority(guid, c.input_u32(0), &mut host);
        let seen = calls(&c.outputs[1], &[&[0], &[0, 20]]);
        let owner_calls: Vec<u32> = seen.iter().filter(|s| s.stub == 0).map(|s| s.words[0]).collect();
        assert_eq!(host.owner_calls, owner_calls, "case {} the 0x6CDBF0 calls", c.index);
        let exe_scored: Vec<_> = seen.iter().filter(|s| s.stub == 1).collect();
        assert_eq!(host.scored.len(), exe_scored.len(), "case {} the 0x424770 calls", c.index);
        match exe_scored.first() {
            Some(call) => {
                let p = &call.bytes[1];
                assert_eq!(word(p, 0), 0x00BA_8FE4, "case {} the point's vtable word", c.index);
                assert_eq!(host.scored[0], (call.words[0], [word(p, 4), word(p, 8), word(p, 12)], word(p, 16)), "case {}", c.index);
                assert_eq!(got.to_bits(), SCORE.to_bits(), "case {} the score is the answer", c.index);
                scored += 1;
            }
            None => {
                assert_eq!(got.to_bits(), c.output_u32(0), "case {} xmm0", c.index);
                if got == 0.0 {
                    zero += 1;
                } else {
                    own += 1;
                }
            }
        }
    }
    (own, scored, zero)
}

/// `0x6C6640`: the object's own guid gives 1.0 with no score, a missing position 0.0, the rest the score call.
#[test]
fn fn_006c6640_send_priority() {
    let (own, scored, zero) = priority_case(include_str!("fn_vectors/006c6640.vec"), false);
    assert!(own > 0 && scored > 0 && zero > 0, "own {own}, scored {scored}, zero {zero}");
    // with `0x424770` run as it is: `xmm0` after it is the answer (`0.0` for no viewer, not the point's radius)
    let v = load(include_str!("fn_vectors/006c6640_real.vec"), "0x006c6640");
    for c in returned(&v) {
        let got = send_priority(c.input_u32(1), c.input_u32(0), &mut NoViewers);
        assert_eq!(got.to_bits(), c.output_u32(0), "case {} xmm0", c.index);
    }
}

/// A host whose `0x424770` answers what the exe's own does for a viewer list with no viewer.
struct NoViewers;

impl PriorityHost for NoViewers {
    fn row_object(&mut self, _guid: u32) -> Option<u32> {
        None
    }
    fn object_guid(&mut self, _object: u32) -> Option<u32> {
        None
    }
    fn position(&mut self, _guid: u32) -> Option<[f32; 3]> {
        Some([12.5, -3.25, 1000.5])
    }
    fn score(&mut self, _viewers: u32, _position: [f32; 3], _radius: f32) -> f32 {
        0.0
    }
}

/// `0x6C6640` when `0x6CDBF0` answers 0.
#[test]
fn fn_006c6640_send_priority_no_owner() {
    assert_eq!(priority_case(include_str!("fn_vectors/006c6640_null.vec"), true), (0, 1, 0));
}

/// What `0x6C6760`'s, `0x6C6D90`'s and `0x6C67F0`'s callees answer, and the calls made to them, in the exe's stub order.
#[derive(Default)]
struct DrainRec {
    built: bool,
    players: i32,
    peer: Option<u32>,
    /// Words `0x6654B0` has answered so far: its `n`th answer is `RESOLVED + n`, as the spec's list.
    resolved: u32,
    filled: bool,
    events: Vec<(&'static str, Vec<u32>)>,
}

/// The first word of the `0x6654B0` list in the drain specs.
const RESOLVED: u32 = 0x0050_0000;

impl UpdateHost for DrainRec {
    fn build_update(&mut self, guid: u32) -> Option<[u32; 7]> {
        self.events.push(("build", vec![guid]));
        self.filled = false;
        self.built.then_some([0; 7])
    }
    fn fill_update(&mut self, s: &[u32; 5], _update: &mut [u32; 7]) {
        self.filled = true;
        self.events.push(("fill", vec![s[1], s[2], s[0], s[3], s[4]]));
    }
    fn player_count(&mut self) -> i32 {
        self.events.push(("players", Vec::new()));
        self.players
    }
    fn session_peer(&mut self) -> Option<u32> {
        self.peer
    }
    fn queue_update(&mut self, server: bool, peer: u32, update: &[u32; 7]) {
        // the bytes of the local the function itself writes: +5 always, +4 when no source was given (the exe's fill stub
        // writes nothing)
        let own = if self.filled { 0xFF00 } else { 0xFFFF };
        self.events.push(("queue", vec![u32::from(server), peer, update[1] & own]));
    }
}

impl DrainHost for DrainRec {
    fn resolve_id(&mut self, id: u32) -> u32 {
        self.events.push(("resolve", vec![id]));
        self.resolved += 1;
        RESOLVED + self.resolved - 1
    }
    fn index_remove(&mut self, key: u32) {
        self.events.push(("forget", vec![key]));
    }
}

/// The exe's recorded calls in the port's form. `names[stub]` is the stub's name; a queue call keeps `+5` of the local, and
/// `+4` with it when no source was given.
fn exe_events(out: &[u8], names: &[&'static str], source: &mut Vec<bool>) -> Vec<(&'static str, Vec<u32>)> {
    let layout: Vec<&[usize]> = names
        .iter()
        .map(|n| -> &[usize] {
            match *n {
                "build" | "forget" => &[0, 0],
                "fill" => &[0, 0, 0, 0, 0],
                "players" => &[],
                "queue" => &[0, 0, 28],
                _ => &[0],
            }
        })
        .collect();
    let mut filled = false;
    calls(out, &layout)
        .iter()
        .map(|s| {
            let name = names[s.stub as usize];
            let words = match name {
                "build" | "forget" => vec![s.words[0]],
                "queue" => {
                    let plus_4 = if filled { 0 } else { u32::from(s.bytes[2][4]) };
                    vec![s.words[0], s.words[1], (u32::from(s.bytes[2][5]) << 8) | plus_4]
                }
                _ => s.words.clone(),
            };
            if name == "build" {
                filled = false;
            }
            if name == "fill" {
                filled = true;
                source.push(true);
            }
            (name, words)
        })
        .collect()
}

/// The records of a spec's small pool at `base` (`b` holds whole records): keys, and the free links as handles.
fn two_records(b: &[u8], base: u32) -> Vec<PoolRecord> {
    (0..b.len() / 0x28)
        .map(|i| {
            let r = &b[i * 0x28..(i + 1) * 0x28];
            PoolRecord {
                key: word(r, 0),
                inventory: [link_of(word(r, 4), base), 0, 0, 0, 0],
                priority_bits: word(r, 0x1C),
                ..PoolRecord::default()
            }
        })
        .collect()
}

/// `0x6C6760`: the record the key maps to goes to the head of the free list, its key cleared, and the key leaves the map.
#[test]
fn fn_006c6760_release_record() {
    let v = load(include_str!("fn_vectors/006c6760.vec"), "0x006c6760");
    let (mut released, mut left) = (0, 0);
    for c in returned(&v) {
        let key = c.input_u32(0);
        let (rec_in, idx_in, cache_in) = (&c.inputs[1], &c.inputs[2], &c.inputs[3]);
        let (rec_out, idx_out, cache_out) = (&c.outputs[0], &c.outputs[1], &c.outputs[2]);
        let base = 0x014A_3000;
        let mut cache = InventoryCache { pool: two_records(rec_in, base), free_head: link_of(word(cache_in, 0x1C), base), ..InventoryCache::default() };
        let mut host = DrainRec::default();
        cache.release_record(key, &index_handles(idx_in, base), &mut host);
        assert_eq!(cache.free_head, link_of(word(cache_out, 0x1C), base), "case {} +0x1C", c.index);
        assert_eq!(cache.pool, two_records(rec_out, base), "case {} records", c.index);
        for i in 0..2 {
            assert_eq!(rec_out[i * 0x28 + 8..(i + 1) * 0x28], rec_in[i * 0x28 + 8..(i + 1) * 0x28], "case {} rest of {i}", c.index);
        }
        assert_eq!(idx_out, idx_in, "case {} the pool is the removal's to write", c.index);
        let mut unused = Vec::new();
        assert_eq!(host.events, exe_events(&c.outputs[3], &["forget"], &mut unused), "case {} calls", c.index);
        if host.events.is_empty() {
            left += 1;
        } else {
            released += 1;
        }
    }
    assert!(released > 0 && left > 0, "released {released}, left {left}");
}

/// `0x6C6D90`: build, fill or mark, and queue with two players and a session object.
#[test]
fn fn_006c6d90_send_update() {
    let v = load(include_str!("fn_vectors/006c6d90.vec"), "0x006c6d90");
    let (mut with_source, mut without, mut queued, mut no_peer) = (0, 0, 0, 0);
    for c in returned(&v) {
        let words = &c.inputs[3];
        let source = (word(&c.inputs[2], 0) != 0).then(|| [0, 4, 8, 12, 16].map(|o| word(words, o)));
        let peer = (word(&c.inputs[5], 0x24) != 0).then(|| word(&c.inputs[7], 0x94));
        let mut host = DrainRec { built: true, players: 2, peer, ..DrainRec::default() };
        send_update(c.input_u32(0), c.input_u32(1) as u8, source.as_ref(), c.inputs[8][0] != 0, &mut host);
        let mut fills = Vec::new();
        assert_eq!(host.events, exe_events(&c.outputs[0], &["build", "fill", "players", "queue"], &mut fills), "case {}", c.index);
        with_source += usize::from(source.is_some());
        without += usize::from(source.is_none());
        queued += usize::from(host.events.iter().any(|e| e.0 == "queue"));
        no_peer += usize::from(peer.is_none());
    }
    assert!(with_source > 0 && without > 0 && queued > 0 && no_peer > 0, "{with_source} {without} {queued} {no_peer}");
}

/// `0x6C6D90` when `0x6C61C0` answers false.
#[test]
fn fn_006c6d90_send_update_refused() {
    let v = load(include_str!("fn_vectors/006c6d90_refused.vec"), "0x006c6d90");
    for c in returned(&v) {
        let mut host = DrainRec { built: false, players: 2, peer: Some(1), ..DrainRec::default() };
        send_update(c.input_u32(0), c.input_u32(1) as u8, None, true, &mut host);
        let mut fills = Vec::new();
        assert_eq!(host.events, exe_events(&c.outputs[0], &["build", "fill", "players"], &mut fills), "case {}", c.index);
        assert_eq!(host.events.len(), 1, "case {}", c.index);
    }
}

/// `0x6C67F0` against one vectors file; `players` is what the spec's `0x6CDAC0` answers.
fn drain_case(text: &str, players: i32) -> (usize, usize, usize) {
    let v = load(text, "0x006c67f0");
    let (mut sent, mut freed, mut queued) = (0, 0, 0);
    for c in returned(&v) {
        let (pool_in, pend_in, idx_in, cache_in) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3]);
        let (pool_out, pend_out, idx_out, cache_out) = (&c.outputs[0], &c.outputs[1], &c.outputs[2], &c.outputs[3]);
        let count = word(cache_in, 0x24);
        assert!(count <= 8, "case {} count {count}: the pool has eight records", c.index);
        // the first pending word is the address of record 0
        let base = word(pend_in, 0);
        let handle = |w: u32| link_of(w, base) - 1;
        let record = |b: &[u8], i: usize| {
            let r = &b[i * 0x28..(i + 1) * 0x28];
            PoolRecord {
                key: word(r, 0),
                inventory: [word(r, 4), word(r, 8), word(r, 12), word(r, 16), word(r, 20)],
                flag_18: r[0x18],
                priority_bits: word(r, 0x1C),
                field_20: word(r, 0x20),
                flag_24: r[0x24],
                tag_25: r[0x25],
            }
        };
        let mut cache = InventoryCache {
            pool: (0..8).map(|i| record(pool_in, i)).collect(),
            free_head: link_of(word(cache_in, 0x1C), base),
            pend: (0..count as usize).map(|i| handle(word(pend_in, i * 4))).collect(),
            pend_cap: word(cache_in, 0x28) as i32,
            ..InventoryCache::default()
        };
        let index = index_handles(idx_in, base);
        let mut host = DrainRec { built: true, players, peer: Some(word(&c.inputs[7], 0x94)), ..DrainRec::default() };
        cache.drain_pending(&index, c.inputs[8][0] != 0, &mut host);
        let mut fills = Vec::new();
        let names = ["resolve", "build", "fill", "players", "queue", "forget"];
        assert_eq!(host.events, exe_events(&c.outputs[4], &names, &mut fills), "case {} calls", c.index);
        assert_eq!(cache.pend.len() as u32, word(cache_out, 0x24), "case {} count", c.index);
        for (i, h) in cache.pend.iter().enumerate() {
            assert_eq!(*h, handle(word(pend_out, i * 4)), "case {} pending {i}", c.index);
        }
        assert_eq!(cache.free_head, link_of(word(cache_out, 0x1C), base), "case {} +0x1C", c.index);
        for i in 0..8 {
            let at = i * 0x28;
            let mut want = record(pool_out, i);
            // a released record's +4 is the free link: an address in the exe, a handle here
            if want.key == 0 && record(pool_in, i).key != 0 {
                want.inventory[0] = link_of(want.inventory[0], base);
                freed += 1;
            }
            assert_eq!(cache.pool[i], want, "case {} record {i}", c.index);
            assert_eq!(pool_out[at + 0x19..at + 0x20], pool_in[at + 0x19..at + 0x20], "case {} record {i} rest", c.index);
        }
        assert_eq!(idx_out, idx_in, "case {} the pool is the removal's to write", c.index);
        sent += host.events.iter().filter(|e| e.0 == "build").count();
        queued += host.events.iter().filter(|e| e.0 == "queue").count();
    }
    (sent, freed, queued)
}

/// `0x6C67F0` with two players: the five highest priorities are sent and queued, the flagged ones released.
#[test]
fn fn_006c67f0_drain_pending() {
    let (sent, freed, queued) = drain_case(include_str!("fn_vectors/006c67f0.vec"), 2);
    assert!(sent > 5 && freed > 0 && queued == sent, "sent {sent}, freed {freed}, queued {queued}");
}

/// `0x6C67F0` with one player: nothing is queued.
#[test]
fn fn_006c67f0_drain_pending_one_player() {
    let (sent, freed, queued) = drain_case(include_str!("fn_vectors/006c67f0_one.vec"), 1);
    assert!(sent > 0 && freed > 0 && queued == 0, "sent {sent}, freed {freed}, queued {queued}");
}

/// What `0x6C6910`'s callees answer in one case, and the calls made to them.
struct ReceiveRec {
    row: u32,
    expected: [u32; 5],
    refuse: bool,
    events: Vec<(u32, Vec<u32>)>,
}

impl InventoryHost for ReceiveRec {
    fn slot_6c6fb0(&mut self) {}
    fn index_insert(&mut self, _container: u32, _record: u32) {}
    fn object_key(&mut self, id: u32) -> Option<u32> {
        self.events.push((0, vec![id]));
        Some(0x77)
    }
    fn apply_update(&mut self, entry: &[u32; 7]) -> bool {
        self.events.push((1, entry.to_vec()));
        self.refuse
    }
}

impl ReceiveHost for ReceiveRec {
    fn row_word(&mut self, _guid: u32) -> u32 {
        self.row
    }
    fn expected_words(&mut self, payload: &[u32; 5]) -> [u32; 5] {
        self.events.push((2, payload.to_vec()));
        self.expected
    }
    fn update_words(&mut self, _update: &[u32; 7], row: u32) -> [u32; 5] {
        self.events.push((3, vec![row]));
        [0; 5]
    }
}

/// `0x6C6910`: a tagged update replaces the id's entry, an untagged one marks the id's record when its words differ.
#[test]
fn fn_006c6910_receive_update() {
    let v = load(include_str!("fn_vectors/006c6910.vec"), "0x006c6910");
    let (mut appended, mut marked, mut left, mut with_row, mut with_table) = (0, 0, 0, 0, 0);
    for c in returned(&v) {
        let words = |b: &[u8], at: usize| -> [u32; 7] { std::array::from_fn(|k| word(b, at + 4 * k)) };
        let update = words(&c.inputs[1], 0);
        let (cache_in, entries_in, rec_in, idx_in) = (&c.inputs[2], &c.inputs[3], &c.inputs[4], &c.inputs[5]);
        let count = word(cache_in, 0x30) as usize;
        assert!(count <= 3, "case {} count {count}: the entry array holds three", c.index);
        let mut cache = InventoryCache {
            entries: (0..count).map(|i| words(entries_in, i * 28)).collect(),
            entries_cap: word(cache_in, 0x34) as i32,
            pool: vec![PoolRecord {
                key: word(rec_in, 0),
                inventory: std::array::from_fn(|k| word(rec_in, 4 + 4 * k)),
                flag_24: rec_in[0x24],
                ..PoolRecord::default()
            }],
            ..InventoryCache::default()
        };
        // the spec's row table: one row, under 0x1234 in bucket 0
        let has_row = word(&c.inputs[11], 0x0C) != 0 && word(&c.inputs[13], 0) != u32::MAX && update[0] == 0x1234;
        let row = if has_row { word(&c.inputs[14], 8) } else { 0 };
        let expected = std::array::from_fn(|k| word(&c.inputs[7], 4 * k));
        // element k of the table behind `[0x1176140]` is the array's word at `+4 + k*4`; the spec's array has element 3
        let table = [0, 0, 0, word(&c.inputs[9], 0x10)];
        let table = (word(&c.inputs[10], 0) != 0).then_some(&table[..]);
        let mut host = ReceiveRec { row, expected, refuse: false, events: Vec::new() };
        cache.receive_update(&update, table, &index_handles(idx_in, 0x014A_3000), &mut host);
        with_table += usize::from(table.is_some());
        let exe: Vec<(u32, Vec<u32>)> = calls(&c.outputs[3], &[&[0], &[28], &[20], &[0, 0]])
            .iter()
            .map(|s| match s.stub {
                0 => (0, vec![s.words[0]]),
                1 => (1, words(&s.bytes[0], 0).to_vec()),
                2 => (2, (0..5).map(|k| word(&s.bytes[0], 4 * k)).collect()),
                _ => (3, vec![s.words[1]]),
            })
            .collect();
        assert_eq!(cache.entries.len() as u32, word(&c.outputs[2], 0x30), "case {} +0x30", c.index);
        for (i, e) in cache.entries.iter().enumerate() {
            assert_eq!(*e, words(&c.outputs[1], i * 28), "case {} entry {i}", c.index);
        }
        assert_eq!(cache.pool[0].flag_24, c.outputs[0][0x24], "case {} record +0x24", c.index);
        let mut want = rec_in.clone();
        want[0x24] = cache.pool[0].flag_24;
        assert_eq!(want, c.outputs[0], "case {} the record", c.index);
        assert_eq!(host.events, exe, "case {} calls", c.index);
        appended += usize::from(update[1] & 0xFF00 != 0 && cache.entries.last() == Some(&update));
        marked += usize::from(cache.pool[0].flag_24 == 1);
        left += usize::from(update[1] & 0xFF00 == 0 && cache.pool[0].flag_24 == 0);
        with_row += usize::from(host.events.iter().any(|e| e.0 == 3 && e.1[0] != 0));
    }
    assert!(appended > 0 && marked > 0 && left > 0 && with_row > 0 && with_table > 0, "{appended} {marked} {left} {with_row} {with_table}");
}

/// `0x6C6910` when `0x6F9260` answers true for a tagged update: the id's entry goes and nothing is appended.
#[test]
fn fn_006c6910_receive_update_refused() {
    let v = load(include_str!("fn_vectors/006c6910_refused.vec"), "0x006c6910");
    let mut removed = 0;
    for c in returned(&v) {
        let words = |b: &[u8], at: usize| -> [u32; 7] { std::array::from_fn(|k| word(b, at + 4 * k)) };
        let update = words(&c.inputs[1], 0);
        let (cache_in, entries_in) = (&c.inputs[2], &c.inputs[3]);
        let count = word(cache_in, 0x30) as usize;
        assert!(count <= 3, "case {} count {count}: the entry array holds three", c.index);
        let mut cache = InventoryCache {
            entries: (0..count).map(|i| words(entries_in, i * 28)).collect(),
            entries_cap: word(cache_in, 0x34) as i32,
            ..InventoryCache::default()
        };
        let mut host = ReceiveRec { row: 0, expected: [0; 5], refuse: true, events: Vec::new() };
        cache.receive_update(&update, None, &IndexPool::default(), &mut host);
        assert_eq!(cache.entries.len() as u32, word(&c.outputs[1], 0x30), "case {} +0x30", c.index);
        for (i, e) in cache.entries.iter().enumerate() {
            assert_eq!(*e, words(&c.outputs[0], i * 28), "case {} entry {i}", c.index);
        }
        let exe: Vec<(u32, Vec<u32>)> = calls(&c.outputs[2], &[&[0], &[28], &[20], &[0, 0]])
            .iter()
            .map(|s| (s.stub, words(&s.bytes[0], 0).to_vec()))
            .collect();
        assert_eq!(host.events, exe, "case {} calls", c.index);
        removed += usize::from(cache.entries.len() < count);
    }
    assert!(removed > 0, "a case removes an entry");
}

/// A host whose `0x424770` answers what the exe's own answered in a standalone run, and only for that run's inputs.
struct Standalone {
    viewers: u32,
    position: [u32; 3],
    radius: u32,
    answer: f32,
    chunk_position: [f32; 3],
    asked: usize,
}

impl PriorityHost for Standalone {
    fn row_object(&mut self, _guid: u32) -> Option<u32> {
        None
    }
    fn object_guid(&mut self, _object: u32) -> Option<u32> {
        None
    }
    fn position(&mut self, _guid: u32) -> Option<[f32; 3]> {
        Some(self.chunk_position)
    }
    fn score(&mut self, viewers: u32, position: [f32; 3], radius: f32) -> f32 {
        assert_eq!(
            (viewers, position.map(f32::to_bits), radius.to_bits()),
            (self.viewers, self.position, self.radius),
            "0x424770 is handed the standalone run's inputs"
        );
        self.asked += 1;
        self.answer
    }
}

/// `0x6C6640` with `0x424770` run as it is on a viewer: the score, not zero, is the answer as it stands. The host's score is
/// what `0x424770` alone answers for the same viewer list and point.
#[test]
fn fn_00424770_score_is_send_priority_answer() {
    let v = load(include_str!("fn_vectors/006c6640_score.vec"), "0x006c6640");
    let score = load(include_str!("fn_vectors/00424770_score.vec"), "0x00424770");
    let (cases, alone) = (returned(&v), returned(&score));
    assert_eq!(cases.len(), alone.len(), "case for case");
    let mut nonzero = 0;
    for (c, s) in cases.iter().zip(alone) {
        assert_eq!(c.inputs[7], s.inputs[3], "case {} the same viewer list", c.index);
        // no object row in this spec: the exe reaches no stub
        assert!(calls(&c.outputs[1], &[&[0]]).is_empty(), "case {} the exe's 0x6CDBF0 calls", c.index);
        let point = &s.inputs[2];
        let mut host = Standalone {
            viewers: s.input_u32(0),
            position: [word(point, 4), word(point, 8), word(point, 12)],
            radius: word(point, 16),
            answer: f32::from_bits(s.output_u32(0)),
            chunk_position: [0x40, 0x44, 0x48].map(|o| f32::from_bits(word(&c.inputs[6], o))),
            asked: 0,
        };
        let got = send_priority(c.input_u32(1), c.input_u32(0), &mut host);
        assert_eq!(host.asked, 1, "case {}", c.index);
        assert_eq!(got.to_bits(), c.output_u32(0), "case {} xmm0", c.index);
        nonzero += usize::from(got != 0.0 && got != 1.0);
    }
    assert!(nonzero > 0, "a case scores neither 0 nor 1");
}

/// A host whose `0x6F90E0` answers what the exe's own wrote in a standalone run for the same update words.
struct RealWords {
    expected: [u32; 5],
    words: [u32; 5],
    from: [u32; 4],
}

impl InventoryHost for RealWords {
    fn slot_6c6fb0(&mut self) {}
    fn index_insert(&mut self, _container: u32, _record: u32) {}
    fn object_key(&mut self, _id: u32) -> Option<u32> {
        None
    }
    fn apply_update(&mut self, _entry: &[u32; 7]) -> bool {
        false
    }
}

impl ReceiveHost for RealWords {
    fn row_word(&mut self, _guid: u32) -> u32 {
        0
    }
    fn expected_words(&mut self, _payload: &[u32; 5]) -> [u32; 5] {
        self.expected
    }
    fn update_words(&mut self, update: &[u32; 7], row: u32) -> [u32; 5] {
        assert_eq!((&update[2..6], row), (&self.from[..], 0), "the standalone run's update words");
        self.words
    }
}

/// `0x6C6910`'s untagged branch with the words `0x6F90E0` really writes: the record is marked when any one of the five
/// differs from `0x6C6BF0`'s and not when all five agree.
#[test]
fn fn_006c6910_receive_update_words() {
    let v = load(include_str!("fn_vectors/006c6910_real.vec"), "0x006c6910");
    let w = load(include_str!("fn_vectors/006f90e0.vec"), "0x006f90e0");
    let alone = returned(&w)[0];
    let (mut marked, mut same) = (0, 0);
    for c in returned(&v) {
        let update: [u32; 7] = std::array::from_fn(|k| word(&c.inputs[1], 4 * k));
        let rec_in = &c.inputs[3];
        let mut cache = InventoryCache {
            pool: vec![PoolRecord {
                key: word(rec_in, 0),
                inventory: std::array::from_fn(|k| word(rec_in, 4 + 4 * k)),
                flag_24: rec_in[0x24],
                ..PoolRecord::default()
            }],
            ..InventoryCache::default()
        };
        let mut host = RealWords {
            expected: std::array::from_fn(|k| word(&c.inputs[5], 4 * k)),
            words: std::array::from_fn(|k| word(&alone.outputs[0], 4 * k)),
            from: std::array::from_fn(|k| word(&alone.inputs[3], 8 + 4 * k)),
        };
        cache.receive_update(&update, None, &index_handles(&c.inputs[4], 0x014A_3000), &mut host);
        let mut want = rec_in.clone();
        want[0x24] = cache.pool[0].flag_24;
        assert_eq!(want, c.outputs[0], "case {} the record", c.index);
        marked += usize::from(c.outputs[0][0x24] == 1);
        same += usize::from(c.outputs[0][0x24] == 0);
    }
    assert_eq!((same, marked), (1, 5), "all five equal, then each word alone");
}

/// A host whose `0x6F8FD0` writes what the exe's own wrote in a standalone run for the same source words, and keeps the
/// local it is then handed to queue.
struct RealFill {
    from: [u32; 5],
    local: Vec<u8>,
    queued: Option<[u32; 7]>,
}

impl UpdateHost for RealFill {
    fn build_update(&mut self, _guid: u32) -> Option<[u32; 7]> {
        Some([0; 7])
    }
    fn fill_update(&mut self, source: &[u32; 5], update: &mut [u32; 7]) {
        assert_eq!(*source, self.from, "the standalone run's source words");
        update[1] = (update[1] & !0xFF) | u32::from(self.local[4]);
        for (k, out) in update.iter_mut().enumerate().skip(2) {
            *out = word(&self.local, 4 * k);
        }
    }
    fn player_count(&mut self) -> i32 {
        2
    }
    fn session_peer(&mut self) -> Option<u32> {
        Some(0x5EE5)
    }
    fn queue_update(&mut self, _server: bool, _peer: u32, update: &[u32; 7]) {
        self.queued = Some(*update);
    }
}

/// `0x6C6D90` with `0x6F8FD0` run as it is: what is queued is the local that was filled, `+4`, `+5` and the five words.
#[test]
fn fn_006c6d90_send_update_fill() {
    let v = load(include_str!("fn_vectors/006c6d90_fill.vec"), "0x006c6d90");
    let w = load(include_str!("fn_vectors/006f8fd0.vec"), "0x006f8fd0");
    let (cases, alone) = (returned(&v), returned(&w));
    assert_eq!(cases.len(), alone.len(), "case for case");
    for (c, s) in cases.iter().zip(alone) {
        let source: [u32; 5] = std::array::from_fn(|k| word(&c.inputs[3], 4 * k));
        let from = [s.input_u32(2), s.input_u32(0), s.input_u32(1), s.input_u32(3), s.input_u32(4)];
        let mut host = RealFill { from, local: s.outputs[0].clone(), queued: None };
        send_update(c.input_u32(0), c.input_u32(1) as u8, Some(&source), c.inputs[8][0] != 0, &mut host);
        let exe = calls(&c.outputs[0], &[&[0, 0], &[], &[0, 0, 28]]);
        let queued = &exe.iter().find(|s| s.stub == 2).expect("the exe queues").bytes[2];
        let got: Vec<u8> = host.queued.expect("the port queues").iter().flat_map(|w| w.to_le_bytes()).collect();
        assert_eq!(got[4..6], queued[4..6], "case {} +4, +5", c.index);
        assert_eq!(got[8..], queued[8..], "case {} the five words", c.index);
    }
}

/// The queue's input slot and `0x6D3A10` argument of each post, and the port's item behind the vectors' words.
const KIND0_QUEUE_SLOT: usize = 17;
const KIND1_QUEUE_SLOT: usize = 15;

fn post0(q: &mut EventQueue, key: u32, has: u8, a: &[u32], local: &mut [u8; PAYLOAD_BYTES], cur: &mut u16, host: &mut QueueRec) -> u16 {
    let p = Post0 {
        a0c: a[0],
        a10: a[1],
        a14: a[2],
        a18: a[3] as u8,
        a1c: a[4] as u8,
        a20: a[5] as u8,
        a24: a[6],
        a28: a[7],
        a2c: a[8],
        a30: a[9] as u8,
        a34: a[10] as u8,
        a38: a[11] as u8,
        a3c: a[12],
        a40: a[13] as u8,
        residue: 0,
    };
    q.post_kind0(key, has, &p, local, cur, host)
}

fn post1(q: &mut EventQueue, key: u32, has: u8, a: &[u32], local: &mut [u8; PAYLOAD_BYTES], cur: &mut u16, host: &mut QueueRec) -> u16 {
    let p = Post1 {
        a0c: a[0],
        a10: a[1] as u8,
        a14: a[2] as u8,
        a18: a[3] as u8,
        a1c: a[4] as u8,
        a20: a[5] as u8,
        a24: a[6],
        a28: a[7],
        a2c: a[8] as u8,
        a30: a[9],
        a34: a[10],
        a38: a[11],
        residue: 0,
    };
    q.post_kind1(key, has, &p, local, cur, host)
}

/// `0x6C83D0`, the kind-0 post on a zero stack: the entry found by key or at the cursor, whole.
#[test]
fn fn_006c83d0_post_kind0() {
    let n = post_case(include_str!("fn_vectors/006c83d0.vec"), "0x006c83d0", KIND0_QUEUE_SLOT, &post0, &|a| a[6]);
    assert!(n.claimed[1] > 0 && n.claimed[2] > 0, "claimed {:?}", n.claimed);
}

/// `0x6C85C0`, the kind-1 post on a zero stack.
#[test]
fn fn_006c85c0_post_kind1() {
    let n = post_case(include_str!("fn_vectors/006c85c0.vec"), "0x006c85c0", KIND1_QUEUE_SLOT, &post1, &|a| a[0]);
    assert!(n.claimed[1] > 0 && n.claimed[2] > 0, "claimed {:?}", n.claimed);
}

/// `0x6C83D0` on a queue with every entry in use: the claim answers 0 and entry 0 takes the record.
#[test]
fn fn_006c83d0_full_post_kind0() {
    let n = post_case(include_str!("fn_vectors/006c83d0_full.vec"), "0x006c83d0", KIND0_QUEUE_SLOT, &post0, &|a| a[6]);
    assert_eq!(n.claimed[1] + n.claimed[2], 0, "claimed {:?}", n.claimed);
}

/// `0x6C85C0` on a queue with every entry in use.
#[test]
fn fn_006c85c0_full_post_kind1() {
    let n = post_case(include_str!("fn_vectors/006c85c0_full.vec"), "0x006c85c0", KIND1_QUEUE_SLOT, &post1, &|a| a[0]);
    assert_eq!(n.claimed[1] + n.claimed[2], 0, "claimed {:?}", n.claimed);
}

/// The bits of the stack record the exe's instructions write (the rest is what the stack held), from the disassembly: the record is
/// the 0x10 dwords at `esp + 0x10` once the three registers are pushed, so `rec + k` is `[esp + 0x10 + k]`; the pre-push
/// `and dword ptr [esp + 0x3c]` of `0x6C83D0` is `rec + 0x38`. Both posts store the key (`+0`), the claimed index (word at `+0x34`),
/// the kind bits (`+0x38` bits 0..1) and the in-use bit (`+0x3C` bit 0); `has` adds the fields of the call.
fn exe_defined_mask(kind: u8, has: u8) -> [u8; PAYLOAD_BYTES] {
    let mut m = [0u8; PAYLOAD_BYTES];
    let mut set = |from: usize, to: usize, bits: u8| {
        for b in m.iter_mut().take(to).skip(from) {
            *b = bits;
        }
    };
    set(0x00, 0x04, 0xFF);
    set(0x34, 0x36, 0xFF);
    set(0x38, 0x39, 0x03);
    set(0x3C, 0x3D, 0x01);
    if has != 0 {
        set(0x30, 0x34, 0xFF);
        if kind == 0 {
            set(0x04, 0x10, 0xFF);
            set(0x10, 0x13, 0xFF);
            set(0x14, 0x1D, 0xFF);
            set(0x20, 0x24, 0xFF);
            set(0x24, 0x25, 0x03);
            set(0x25, 0x26, 0xFF);
        } else {
            set(0x08, 0x0D, 0xFF);
            set(0x10, 0x18, 0xFF);
            set(0x18, 0x19, 0x01);
            set(0x1C, 0x28, 0xFF);
        }
    }
    m
}

/// Both posts against the bits the exe defines (not the bits that happen not to move between two fills of the port's local): the
/// port is run on an all-zero and an all-one local; each result must equal the exe's record on every defined bit and keep the
/// local's bytes on every other.
fn post_defined_bits_case(text: &str, function: &str, kind: u8, queue_slot: usize, run: PostCase<'_>) {
    let v = load(text, function);
    for c in returned(&v) {
        let has = (c.input_u32(0) & 0xFF) as u8;
        let key = c.input_u32(1);
        let args: Vec<u32> = (3..queue_slot).map(|i| c.input_u32(i)).collect();
        let q0 = queue_from(&c.inputs[queue_slot], 0);
        let cursor0 = u16::from_le_bytes([c.inputs[queue_slot + 1][0], c.inputs[queue_slot + 1][1]]);
        let object = word(&c.inputs[queue_slot + 2], 0);
        let go = |q: &mut EventQueue, local: &mut [u8; PAYLOAD_BYTES], cur: &mut u16, host: &mut QueueRec| {
            run(q, key, has, &args, local, cur, host)
        };
        let mask = exe_defined_mask(kind, has);
        for fill in [0x00u8, 0xFF] {
            let (q, idx, _, _) = run_post(&go, &q0, cursor0, object, fill);
            let slot = match idx {
                0 => 0,
                3 => 1,
                5 => 2,
                other => panic!("case {} claimed entry {other}, not one the spec captures", c.index),
            };
            let exe = &c.outputs[slot];
            // the entry around the record: the input's bytes with the port's two flag bytes
            let at = ENTRIES_AT + ENTRY_BYTES * usize::from(idx);
            let mut want = c.inputs[queue_slot][at..at + ENTRY_BYTES].to_vec();
            want[4..4 + PAYLOAD_BYTES].copy_from_slice(&exe[4..4 + PAYLOAD_BYTES]);
            want[0x80] = q.entries[usize::from(idx)].flags_80;
            want[0x84] = q.entries[usize::from(idx)].flags_84;
            assert_eq!(&want, exe, "case {} fill {fill:#x} the entry around the record", c.index);
            for k in 0..PAYLOAD_BYTES {
                assert_eq!(
                    (q.entries[idx as usize].payload[k] ^ exe[4 + k]) & mask[k],
                    0,
                    "case {} fill {fill:#x} record byte {k:#x}",
                    c.index
                );
                assert_eq!(
                    (q.entries[idx as usize].payload[k] ^ fill) & !mask[k],
                    0,
                    "case {} fill {fill:#x} record byte {k:#x}: a bit the exe leaves as the stack had it",
                    c.index
                );
            }
        }
    }
}

/// `0x6C85C0` against every bit the exe defines.
#[test]
fn fn_006c85c0_post_kind1_defined_bits() {
    post_defined_bits_case(
        include_str!("fn_vectors/006c85c0.vec"),
        "0x006c85c0",
        1,
        15,
        &|q, key, has, a, local, cur, host| {
            let p = Post1 {
                a0c: a[0],
                a10: a[1] as u8,
                a14: a[2] as u8,
                a18: a[3] as u8,
                a1c: a[4] as u8,
                a20: a[5] as u8,
                a24: a[6],
                a28: a[7],
                a2c: a[8] as u8,
                a30: a[9],
                a34: a[10],
                a38: a[11],
                residue: 0,
            };
            q.post_kind1(key, has, &p, local, cur, host)
        },
    );
}

/// `0x6C83D0` against every bit the exe defines.
#[test]
fn fn_006c83d0_post_kind0_defined_bits() {
    post_defined_bits_case(include_str!("fn_vectors/006c83d0.vec"), "0x006c83d0", 0, KIND0_QUEUE_SLOT, &post0);
}
