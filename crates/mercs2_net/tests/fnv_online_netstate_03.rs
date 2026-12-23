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
