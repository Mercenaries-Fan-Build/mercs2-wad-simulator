//! The stack word `0x6D3A10` is handed by the net state table's pump (`0x6C78E0`) and by the event queue's posts, against
//! the exe's own bytes. Each entry is a fixture that fills the stack below it with a chosen word and jumps to the function,
//! so the vectors (`tests/fn_vectors/<va>_residue.yaml` -> `.vec`) show what the exe does with it; `0x6D3A10` runs as it
//! is, and the port's host answers from the vectors of `0x6D3A10` run alone.
//!
//! Regenerate a file with `mercs2_probe fn-vectors tests/fn_vectors/<name>.yaml --image <mercs2_unpacked.exe> --out
//! tests/fn_vectors/<name>.vec`.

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

    /// The input bytes of the spec's argument `name`.
    pub fn arg<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
        let list = v.header("args").expect("an args header");
        let at = list.split(',').position(|a| a.split(':').next() == Some(name));
        &c.inputs[at.unwrap_or_else(|| panic!("no argument {name}"))]
    }

    /// The `calls` output as (stub name, argument words); an argument with bytes behind it gives those bytes' words.
    pub fn calls(v: &Vectors, out: &[u8]) -> Vec<(String, Vec<u32>)> {
        let stubs: Vec<(String, Vec<usize>)> = v
            .header
            .iter()
            .filter(|(k, _)| k == "stub")
            .map(|(_, line)| {
                let name = line.split_whitespace().nth(1).expect("a stub name").to_string();
                let args = line.split_once("args=").map_or("", |(_, a)| a.trim());
                let lens = args
                    .split(',')
                    .filter(|a| !a.is_empty())
                    .map(|a| a.split(':').nth(1).and_then(|n| n.parse().ok()).unwrap_or(0))
                    .collect();
                (name, lens)
            })
            .collect();
        let n = word(out, 0) as usize;
        assert!(n <= out.len() / 8, "{n} calls in {} bytes", out.len());
        let mut at = 4;
        let mut list = Vec::with_capacity(n);
        for _ in 0..n {
            let (name, lens) = &stubs[word(out, at) as usize];
            at += 8;
            let mut words = Vec::new();
            for &len in lens {
                let pointer = word(out, at);
                at += 4;
                if len == 0 {
                    words.push(pointer);
                } else {
                    words.extend((0..len / 4).map(|i| word(out, at + 4 * i)));
                    at += len;
                }
            }
            list.push((name.clone(), words));
        }
        assert_eq!(at, out.len(), "the calls output is decoded to its end");
        list
    }
}

use mercs2_formats::fn_vectors::{Case, Vectors};
use mercs2_net::event_queue::{EventQueue, Post0, Post1, QueueHost, ENTRIES_AT, ENTRY_BYTES, PAYLOAD_BYTES};
use mercs2_net::net_state::{ChannelSlot, NetStateTable, PumpFlags, PumpHost, PumpMessage};
use support::{arg, calls, load, returned, word};

/// What `0x6D3A10` leaves in the local for (`word`, `local`), from the vectors of that function run alone.
fn callee_word(queued: u32, local: u32) -> u32 {
    let v = load(include_str!("fn_vectors/006d3a10.vec"), "0x006d3a10");
    returned(&v)
        .iter()
        .find(|c| c.input_u32(0) == queued && word(&c.inputs[1], 0) == local)
        .map(|c| word(&c.outputs[0], 0))
        .unwrap_or_else(|| panic!("006d3a10.vec has no case for word 0x{queued:08X}, local 0x{local:08X}"))
}

/// A post's one callee, `0x6D3A10`; a post calls no other method.
struct Poster;

impl QueueHost for Poster {
    fn entry_init(&mut self, index: u32) {
        panic!("a post initialised entry {index}");
    }
    fn entry_shutdown(&mut self, index: u32) {
        panic!("a post shut entry {index} down");
    }
    fn release_id(&mut self, id: i32) {
        panic!("a post released id {id}");
    }
    fn player_count(&mut self) -> i32 {
        panic!("a post counted the players");
    }
    fn entry_serve(&mut self, index: u32) {
        panic!("a post served entry {index}");
    }
    fn entry_receive(&mut self, index: u32) {
        panic!("a post received entry {index}");
    }
    fn object_word(&mut self, arg: u32, local: &mut u32) -> u32 {
        *local = callee_word(arg, *local);
        *local
    }
}

/// One post of the port: the queue, the vectors' input words, the record local, the stack word and the cursor.
type PostRun<'a> = &'a dyn Fn(&mut EventQueue, &[u32], &mut [u8; PAYLOAD_BYTES], u32, &mut u16) -> u16;

/// One post on an empty queue, the record and the local below it started as the stack word, against the exe's entry 5 (the
/// cursor's) byte for byte. Returns the word each case stored at record `+0x30`.
fn check_post(text: &str, post: PostRun<'_>) -> Vec<u32> {
    let v = load(text, "0x006c7190");
    let mut stored = Vec::new();
    for c in returned(&v) {
        let residue = word(arg(&v, c, "residue"), 0);
        let inputs: Vec<u32> = (0..).map_while(|i| (c.inputs[i].len() == 4).then(|| c.input_u32(i))).collect();
        let mut local = [0u8; PAYLOAD_BYTES];
        for chunk in local.chunks_mut(4) {
            chunk.copy_from_slice(&residue.to_le_bytes());
        }
        let mut q = EventQueue::default();
        let mut cursor = 5u16;
        let index = post(&mut q, &inputs, &mut local, residue, &mut cursor);
        // the exe returns the claimed entry's address
        let entry_at = 0x014F_F4A0 + (ENTRIES_AT + ENTRY_BYTES * usize::from(index)) as u32;
        assert_eq!(c.output_u32(1), entry_at, "case {}: the claimed entry", c.index);
        assert_eq!(index, 5, "case {}: the captured entry", c.index);
        let exe = &c.outputs[0];
        let entry = &q.entries[5];
        assert_eq!(exe.len(), ENTRY_BYTES, "case {}: one entry captured", c.index);
        assert_eq!(entry.payload[..], exe[4..4 + PAYLOAD_BYTES], "case {}: the record", c.index);
        assert_eq!(entry.flags_84, exe[0x84], "case {}: +0x84", c.index);
        assert_eq!(entry.incoming()[..], exe[4 + PAYLOAD_BYTES..0x84], "case {}: the incoming half", c.index);
        stored.push(word(&entry.payload, 0x30));
    }
    stored
}

/// `0x6C83D0` with the stack word chosen: a plain `a.a24` is stored with that word's bit 31, a tagged one as it is, 0 as
/// 0; with `has` 0 the word stays the stack's.
#[test]
fn fn_006c83d0_residue_post_kind0() {
    let stored = check_post(include_str!("fn_vectors/006c83d0_residue.vec"), &|q, w, local, residue, cursor| {
        // eax, ecx, the queue, then the fields of `Post0`
        let a = &w[3..];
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
            residue,
        };
        q.post_kind0(w[1], w[0] as u8, &p, local, cursor, &mut Poster)
    });
    assert_eq!(stored, [0x9111_1111, 0x7777_7777, 0x8000_0005, 0, 0x1111_1111, 0x8000_0000]);
}

/// `0x6C85C0`, the same for `a.a0c`.
#[test]
fn fn_006c85c0_residue_post_kind1() {
    let stored = check_post(include_str!("fn_vectors/006c85c0_residue.vec"), &|q, w, local, residue, cursor| {
        let a = &w[3..];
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
            residue,
        };
        q.post_kind1(w[1], w[0] as u8, &p, local, cursor, &mut Poster)
    });
    assert_eq!(stored, [0x9111_1111, 0x7777_7777, 0x8000_0005, 0, 0x1111_1111, 0x8000_0000]);
}

/// The pump's callees as `006c78e0_residue.yaml` stubs them: two players, both joined, every send and transmit taken, the
/// peer not busy. The messages sent are recorded as the exe's stubs record theirs.
struct Pump<'a> {
    v: &'a Vectors,
    c: &'a Case,
    server: bool,
    messages: Vec<(String, Vec<u32>)>,
}

impl Pump<'_> {
    fn words(channel: u32, message: &PumpMessage) -> Vec<u32> {
        vec![channel, message.word_0, u32::from(message.id) | u32::from(message.flags) << 16]
    }
}

impl PumpHost for Pump<'_> {
    fn is_server(&mut self) -> bool {
        self.server
    }
    fn player_count(&mut self) -> i32 {
        2
    }
    fn send(&mut self, channel: u32, message: &PumpMessage) -> bool {
        self.messages.push(("send".to_string(), Self::words(channel, message)));
        true
    }
    fn object_word(&mut self, queued: u32, local: &mut u32) -> u32 {
        *local = callee_word(queued, *local);
        *local
    }
    fn script_state(&mut self) -> u32 {
        word(arg(self.v, self.c, "gobj"), 0x18)
    }
    fn slot_serve(&mut self, _index: u32, _slot: &mut ChannelSlot) {}
    fn slot_apply(&mut self, _index: u32, _slot: &mut ChannelSlot) {}
    fn local_slot(&mut self) -> i32 {
        0
    }
    fn player_object(&mut self, _i: i32) -> Option<u32> {
        Some(0x014A_7000)
    }
    fn player_word_30(&mut self, _player: u32) -> u32 {
        word(arg(self.v, self.c, "me"), 0x30)
    }
    fn player_word_450(&mut self, _player: u32) -> u32 {
        0
    }
    fn set_player_461(&mut self, _player: u32) {}
    fn set_player_462(&mut self, _player: u32) {}
    fn call_5a4440(&mut self) {}
    fn call_700590(&mut self, _value: u32) -> bool {
        true
    }
    fn call_700650(&mut self, _value: u32) -> bool {
        true
    }
    fn post_event(&mut self, _hash: u32, _value: u32) {}
    fn peer(&mut self) -> Option<u32> {
        Some(0x014A_6900)
    }
    fn peer_busy(&mut self, _peer: u32, _value: u32) -> bool {
        false
    }
    fn transmit(&mut self, channel: u32, _peer: u32, message: &PumpMessage) -> bool {
        self.messages.push(("transmit".to_string(), Self::words(channel, message)));
        true
    }
    fn delivered(&mut self, _queued: u32, _table: &mut NetStateTable) {}
}

/// `0x6C78E0` with the stack word behind its local chosen: a server and a client send each plain queued word with that
/// word's bit 31, and a client that ends a restart in the same call sends it with the script state's instead.
#[test]
fn fn_006c78e0_residue_pump() {
    let v = load(include_str!("fn_vectors/006c78e0_residue.vec"), "0x006c7190");
    let mut firsts = Vec::new();
    for c in returned(&v) {
        let gates = arg(&v, c, "gates");
        let state = arg(&v, c, "state");
        let slots = arg(&v, c, "slots");
        let mut table = NetStateTable::default();
        for (i, slot) in table.slots.iter_mut().enumerate() {
            slot.flags_12 = u16::from_le_bytes([slots[0x18 * i + 0x12], slots[0x18 * i + 0x13]]);
            slot.flags_14 = slots[0x18 * i + 0x14];
        }
        table.block = arg(&v, c, "queued").to_vec();
        (table.flag_5550, table.flag_5551, table.flag_5552, table.flag_5553) = (state[0], state[1], state[2], state[3]);
        let mut host = Pump { v: &v, c, server: gates[4] != 0, messages: Vec::new() };
        let flags = PumpFlags { net: gates[0] != 0, client: gates[3] != 0, flag_1176190: false };
        table.pump(flags, word(arg(&v, c, "residue"), 0), &mut host);

        let exe: Vec<(String, Vec<u32>)> = calls(&v, c.outputs.last().expect("the calls"))
            .into_iter()
            .filter_map(|(name, words)| match name.as_str() {
                "send" => Some((name, words)),
                // channel, peer, the message
                "transmit" => Some((name, vec![words[0], words[2], words[3]])),
                _ => None,
            })
            .collect();
        assert_eq!(host.messages, exe, "case {}: the messages", c.index);
        let mut tail = table.block.clone();
        for q in table.quad {
            tail.extend_from_slice(&q.to_le_bytes());
        }
        tail.extend([table.flag_5550, table.flag_5551, table.flag_5552, table.flag_5553]);
        assert_eq!(tail, c.outputs[0], "case {}: the table's tail", c.index);
        firsts.push(host.messages.first().map(|(_, w)| w[1]));
    }
    // the stack word's bit 31 on a server and a client, not after the restart's store of the script state
    assert_eq!(firsts, [Some(0x8000_0055), Some(0x55), Some(0x8000_0055), Some(0x8000_0055), Some(0x55)]);
}
