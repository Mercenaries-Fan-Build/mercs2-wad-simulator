//! The co-op replication functions of `layer_sync` against the exe's own bytes (`tests/fn_vectors/<va>[_variant].yaml` ->
//! `.vec`, written by `mercs2_probe fn-vectors`): each test feeds a row's inputs to the port's own item and compares every
//! captured output and every call the exe made into its recording stubs.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str, rows: usize) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "a row did not return");
        assert_eq!(v.cases.len(), rows, "rows of the vectors file");
        v
    }

    /// The bytes of the argument `name`.
    pub fn input<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
        let args = v.header("args").expect("args header");
        let at = args.split(',').position(|a| a.split(':').next() == Some(name)).expect("argument is in the spec");
        &c.inputs[at]
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    pub fn put(b: &mut [u8], off: usize, value: u32) {
        b[off..off + 4].copy_from_slice(&value.to_le_bytes());
    }

    pub fn put_half(b: &mut [u8], off: usize, value: u16) {
        b[off..off + 2].copy_from_slice(&value.to_le_bytes());
    }

    /// The first word of argument `name`, a shorter argument zero-extended.
    pub fn value(v: &Vectors, c: &Case, name: &str) -> u32 {
        let b = input(v, c, name);
        let mut w = [0u8; 4];
        let n = b.len().min(4);
        w[..n].copy_from_slice(&b[..n]);
        u32::from_le_bytes(w)
    }

    /// One call: the stubbed address, the words and the bytes that a test compares.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Call {
        pub at: u32,
        pub words: Vec<u32>,
        pub bytes: Vec<u8>,
    }

    pub fn call(at: u32, words: &[u32], bytes: &[u8]) -> Call {
        Call { at, words: words.to_vec(), bytes: bytes.to_vec() }
    }

    /// Decodes a `calls` output by the header's `# stub:` lines into the address and the raw words and bytes per call.
    pub fn calls(v: &Vectors, out: &[u8]) -> Vec<(u32, Vec<u32>, Vec<Vec<u8>>)> {
        let stubs: Vec<(u32, Vec<usize>)> = v
            .header
            .iter()
            .filter(|(k, _)| k == "stub")
            .map(|(_, line)| {
                let at = line.split_whitespace().find_map(|w| w.strip_prefix("at=0x")).expect("stub address");
                let args = line.split_whitespace().find_map(|w| w.strip_prefix("args=")).unwrap_or("");
                let layout = args
                    .split(',')
                    .filter(|a| !a.is_empty())
                    .map(|a| match a.split_once(':').expect("name:layout").1 {
                        "word" => 0,
                        n => n.parse().expect("a byte count"),
                    })
                    .collect();
                (u32::from_str_radix(at, 16).expect("hex address"), layout)
            })
            .collect();
        let n = word(out, 0) as usize;
        assert!(n <= (out.len() - 4) / 8, "a calls output of {} bytes cannot hold {n} calls", out.len());
        let mut at = 4;
        let mut list = Vec::with_capacity(n);
        for _ in 0..n {
            let stub = word(out, at) as usize;
            at += 8;
            let (target, layout) = &stubs[stub];
            let (mut words, mut bytes) = (Vec::new(), Vec::new());
            for &len in layout {
                words.push(word(out, at));
                at += 4;
                bytes.push(out[at..at + len].to_vec());
                at += len;
            }
            list.push((*target, words, bytes));
        }
        assert_eq!(at, out.len(), "the calls output is decoded to its end");
        list
    }

    /// The exe's calls of a row, each cut to the words and bytes the port's host records for that address.
    pub fn exe_calls(v: &Vectors, out: &[u8]) -> Vec<Call> {
        calls(v, out)
            .into_iter()
            .map(|(at, w, b)| match at {
                0x004B_DD10 | 0x0042_3D10 | 0x006B_A170 | 0x006F_8650 | 0x006F_86E0 | 0x0087_4150
                | 0x0085_D9F0 | 0x0087_32D0 | 0x006F_A8A0 | 0x006F_AF60 | 0x006F_4430 | 0x006B_6620 => call(at, &[], &b[0]),
                0x006B_A070 => call(at, &[w[1]], &b[0]),
                0x006B_A0F0 => call(at, &[w[1]], &b[0]),
                0x006F_B3E0 => call(at, &[], &[b[0].as_slice(), b[1].as_slice()].concat()),
                0x0044_1810 => call(at, &w[..1], &[]),
                0x006C_DAF0 | 0x006C_7620 | 0x0043_2740 | 0x0066_5AF0 | 0x004B_1270 => call(at, &w[..1], &[]),
                0x006B_A2B0 => call(at, &[w[0], w[1] & 0xFF], &[]),
                0x0053_8E40 | 0x006C_76D0 | 0x006C_7740 => call(at, &w, &[]),
                0x0084_0A80 => call(at, &w[..2], &[]),
                0x0085_D5D0 => call(at, &[w[1]], &[]),
                0x005A_2550 => call(at, &w[1..], &[]),
                // the slot's address as its index in the table, and the message's id and flags
                0x0D20_0030 => call(at, &[(w[0] - 0x014F_9F48 - 0x20) / 0x18], &b[1][4..8]),
                _ => call(at, &[], &[]),
            })
            .collect()
    }
}

use mercs2_formats::fn_vectors::{Case, Vectors};
use mercs2_net::event_queue::PAYLOAD_BYTES;
use mercs2_net::layer_sync::*;
use mercs2_net::net_state::{ChannelHost, ChannelSlot, NetStateTable, PlayerWords, SlotMessage, TransformHost};
use support::*;

const PLAYER_A: u32 = 0x014A_3000;
const PLAYER_B: u32 = 0x014A_3500;
const PLAYER_D: u32 = 0x014A_3A00;

/// What the stubs of one spec answer, in call order.
#[derive(Clone, Default)]
struct Answers {
    player_count: Vec<i32>,
    players: Vec<u32>,
    may: bool,
    present: Vec<bool>,
    done: Vec<bool>,
    send: Vec<bool>,
    room: Vec<bool>,
    find: Vec<bool>,
    list: bool,
    transform: bool,
    known: bool,
    ready: bool,
    /// The row replaces `0x6F8410` / `0x6F8650` / `0x6F86E0` by code that reads and writes the faction block.
    state: bool,
    /// The row replaces `0x6FAF60` / `0x6FA8A0` by code that makes their writes to the record.
    writes: bool,
    /// The table behind `[0x1176140]` that `send_owed` was given and `records_done` must be handed.
    table: Option<Vec<u32>>,
}

/// What the `0x6F8D90` tests give `send_owed` as the table behind `[0x1176140]`.
const SENT_TABLE: [u32; 2] = [0x0117_6140, 7];

/// The game as a row gives it: what each callee answers, and what it was asked.
#[derive(Default)]
struct Host {
    log: Vec<Call>,
    answers: Answers,
    used: std::collections::HashMap<u32, usize>,
    objects: Vec<(u32, SyncPlayer)>,
    marked: Vec<u32>,
    last_player: u32,
    part: u8,
    bits: Vec<u32>,
    bit_counts: Vec<u32>,
    reads: usize,
    refs: u32,
    stack: Vec<u8>,
    top: usize,
    entry: LayerEntry,
    found: bool,
    /// The port's table of a `0x6F9B50` row, and the word the row's `[0x1176164]` holds for it.
    table_at: Option<*const NetStateTable>,
    table_word: u32,
}

impl Host {
    fn say(&mut self, at: u32, words: &[u32], bytes: &[u8]) {
        self.log.push(call(at, words, bytes));
    }

    /// The next answer of the stub at `at`; a stub with one value in its spec repeats it where `repeat` says so.
    fn next<T: Copy>(used: &mut std::collections::HashMap<u32, usize>, at: u32, list: &[T], repeat: bool) -> T {
        let n = used.entry(at).or_insert(0);
        let i = if repeat { 0 } else { *n };
        *n += 1;
        list[i]
    }

    fn push(&mut self, value: u32) {
        if value != 0 {
            put(&mut self.stack, self.top, value);
            put(&mut self.stack, self.top + 4, 2);
        } else {
            put(&mut self.stack, self.top + 4, 0);
        }
        self.top += 8;
    }

    /// The word the exe holds for `table`: the row's `[0x1176164]` when `table` is the one the row dispatched on.
    fn table_word_of(&self, table: &NetStateTable) -> u32 {
        if self.table_at.is_some_and(|at| std::ptr::eq(at, table)) {
            self.table_word
        } else {
            0
        }
    }
}

impl PlayerTable for Host {
    fn player_count(&mut self) -> i32 {
        self.say(0x006C_DAC0, &[], &[]);
        Host::next(&mut self.used, 0x006C_DAC0, &self.answers.player_count, false)
    }

    fn player(&mut self, i: i32) -> Option<SyncPlayer> {
        self.say(0x006C_DAF0, &[i as u32], &[]);
        let repeat = self.answers.players.len() == 1;
        let at = Host::next(&mut self.used, 0x006C_DAF0, &self.answers.players, repeat);
        self.last_player = at;
        self.objects.iter().find(|(a, _)| *a == at).map(|(_, p)| *p)
    }
}

impl TransformHost for Host {
    fn slot_6c6fb0(&mut self) {
        panic!("no faction function calls 0x6C6FB0");
    }
    fn index_insert(&mut self, _container: u32, record: u32) {
        panic!("no faction function inserts the record {record}");
    }
    fn entry_expired(&mut self, _entry: &[u32; 7]) -> bool {
        panic!("no faction function calls 0x6F9260");
    }
    fn object_key(&mut self, id: u32) -> Option<u32> {
        PlayerTable::player(self, id as i32).map(|p| p.character)
    }
}

impl FactionHost for Host {
    fn may_apply(&mut self) -> bool {
        self.say(0x006C_DC90, &[], &[]);
        self.answers.may
    }

    fn is_present(&mut self, value: u32) -> bool {
        self.say(0x0043_2740, &[value], &[]);
        let repeat = self.answers.present.len() == 1;
        Host::next(&mut self.used, 0x0043_2740, &self.answers.present, repeat)
    }

    fn post_message(&mut self, record: [u32; 3]) {
        let bytes: Vec<u8> = record.iter().flat_map(|w| w.to_le_bytes()).collect();
        self.say(0x0042_3D10, &[], &bytes);
    }

    fn fill_relations(&mut self, sync: &FactionSync, message: &mut [u8; FACTION_MESSAGE]) {
        // the replaced 0x6F8410 of the specs is not a recording stub
        message[4] = self.part;
        if self.answers.state {
            message[5] = sync.relations[0x120];
        }
    }

    fn fill_records(&mut self, sync: &FactionSync, message: &mut [u8; FACTION_MESSAGE]) {
        if self.answers.state {
            message[5] = sync.records.count;
            message[6] = sync.records.sent[0];
        } else {
            self.say(0x006F_8650, &[], message);
        }
    }

    fn records_done(
        &mut self,
        sync: &mut FactionSync,
        table: Option<&[u32]>,
        message: &[u8; FACTION_MESSAGE],
    ) -> bool {
        assert_eq!(table, self.answers.table.as_deref(), "the table 0x6F86E0 reads");
        if self.answers.state {
            sync.records.sent[0] = 1;
            return true;
        }
        self.say(0x006F_86E0, &[], message);
        let repeat = self.answers.done.len() == 1;
        Host::next(&mut self.used, 0x006F_86E0, &self.answers.done, repeat)
    }

    fn send_faction(&mut self, player: i32, message: &[u8; FACTION_MESSAGE]) -> bool {
        self.say(0x006B_A0F0, &[player as u32], message);
        let repeat = self.answers.send.len() == 1;
        Host::next(&mut self.used, 0x006B_A0F0, &self.answers.send, repeat)
    }
}

impl GroupHost for Host {
    fn post_event(&mut self, event: [u32; 4]) {
        let bytes: Vec<u8> = event.iter().flat_map(|w| w.to_le_bytes()).collect();
        self.say(0x004B_DD10, &[], &bytes);
    }

    fn mark_player(&mut self, _i: i32) {
        self.marked.push(self.last_player);
    }

    fn owe_player(&mut self, i: i32) {
        self.say(0x006B_A2B0, &[i as u32, 0], &[]);
    }
}

impl LayerScript for Host {
    fn begin_call(&mut self) {
        self.say(0x0059_DD70, &[], &[]);
    }

    fn has_room(&mut self) -> bool {
        self.say(0x0085_D5D0, &[1], &[]);
        Host::next(&mut self.used, 0x0085_D5D0, &self.answers.room, false)
    }

    fn push_handle(&mut self, value: u32) {
        self.push(value);
    }

    fn push_layer_name(&mut self) {
        self.say(0x0085_D9F0, &[], b"layer\0");
    }

    fn push_object(&mut self, value: u32) {
        self.say(0x004B_1270, &[value], &[]);
    }

    fn take_ref(&mut self) -> u32 {
        // the replaced 0x5A0970 of the specs counts in steps of 0x100
        self.refs += 0x100;
        self.refs
    }

    fn call(&mut self, object: u32, module: u32, mode: u32, value: u32, name: u32) {
        self.say(0x005A_2550, &[object, module, 0, 0, mode, value, name], &[]);
    }

    fn find_layer(&mut self, value: u32, name: u32) -> Option<&mut LayerEntry> {
        let mut key = value.to_le_bytes().to_vec();
        key.extend_from_slice(&name.to_le_bytes());
        self.say(0x0087_4150, &[], &key);
        if Host::next(&mut self.used, 0x0087_4150, &self.answers.find, false) {
            self.found = true;
            Some(&mut self.entry)
        } else {
            None
        }
    }
}

impl ChannelHost for Host {
    fn slot_init(&mut self, index: u32) {
        panic!("0x6F9B50 does not initialise slot {index}");
    }
    fn slot_shutdown(&mut self, index: u32) {
        panic!("0x6F9B50 does not shut slot {index} down");
    }
    fn release_id(&mut self, id: i32) {
        panic!("0x6F9B50 does not release id {id}");
    }
    fn call_700650(&mut self, arg: u32) {
        panic!("0x6F9B50 does not call 0x700650({arg})");
    }
    fn player(&mut self, i: i32) -> Option<PlayerWords> {
        panic!("no row of 0x6F9B50 reads player {i} through the table");
    }
    fn revive(&mut self, character: u32) {
        self.say(0x006C_7620, &[character], &[]);
    }
    fn slot_receive(&mut self, index: u32, message: &mut SlotMessage) {
        let mut bytes = message.id.to_le_bytes().to_vec();
        bytes.extend_from_slice(&message.flags.to_le_bytes());
        self.say(0x0D20_0030, &[index], &bytes);
    }
    fn post_event(&mut self, hash: u32, value: u32) {
        panic!("no row of 0x6F9B50 posts the event 0x{hash:08X} {value}");
    }
}

impl DispatchHost for Host {
    fn after_revive(&mut self, character: u32, table: &mut NetStateTable) {
        self.say(0x006C_76D0, &[character, self.table_word_of(table)], &[]);
    }
    fn serve_kind_5(&mut self, character: u32, table: &mut NetStateTable) {
        self.say(0x006C_7740, &[character, self.table_word_of(table)], &[]);
    }
}

impl WeaponHost for Host {
    fn object_count(&mut self) -> i32 {
        0
    }
    fn object(&mut self, i: i32) -> u32 {
        panic!("object {i} is read through WeaponWorld");
    }
    fn template_of(&mut self, object: u32) -> i32 {
        panic!("template of {object} is read through WeaponWorld");
    }
    fn owner_a(&mut self, object: u32) -> Option<u32> {
        panic!("row of {object} is read through WeaponWorld");
    }
    fn owner_b(&mut self, object: u32) -> Option<u32> {
        panic!("row of {object} is read through WeaponWorld");
    }
    fn position(&mut self, object: u32) -> Option<[f32; 3]> {
        panic!("position of {object} is read through WeaponWorld");
    }
    fn spawn(&mut self, template: i32, _position: [f32; 3]) -> u32 {
        panic!("template {template} is spawned through WeaponWorld");
    }
}

impl StreamHost for Host {
    fn serialize_key(&mut self, _stream: &mut BitStream, key: &mut u32) {
        self.say(0x006F_4430, &[], &key.to_le_bytes());
    }
    fn serialize_handle(&mut self, _stream: &mut BitStream, handle: &mut u32) {
        self.say(0x006B_6620, &[], &handle.to_le_bytes());
    }
    fn write_bits(&mut self, value: u32, bits: u32) {
        self.say(0x0084_0A80, &[value, bits], &[]);
    }
    fn read_bits(&mut self, bits: u32) -> u32 {
        // the replaced 0x840AF0 of the spec logs the bit counts and answers from its list
        self.bit_counts.push(bits);
        let value = self.bits[self.reads];
        self.reads += 1;
        value
    }
}

impl ReplicaHost for Host {
    fn same_list(&mut self, current: &[u8; PAYLOAD_BYTES], incoming: &[u8; PAYLOAD_BYTES]) -> bool {
        // the exe passes each half from `+4`
        self.say(0x006F_B3E0, &[], &[&incoming[4..], &current[4..]].concat());
        self.answers.list
    }
    fn remove(&mut self, current: &mut [u8; PAYLOAD_BYTES]) {
        if self.answers.writes {
            // the replaced 0x6FAF60 of the spec is not a recording stub
            current[0x36] &= 0xFE;
        } else {
            self.say(0x006F_AF60, &[], current);
        }
    }
    fn has_transform(&mut self, object: u32) -> bool {
        self.say(0x0066_5AF0, &[object], &[]);
        self.answers.transform
    }
    fn resource(&mut self, name: [u32; 2]) -> u32 {
        let bytes: Vec<u8> = name.iter().flat_map(|w| w.to_le_bytes()).collect();
        self.say(0x0087_32D0, &[], &bytes);
        if self.answers.known { 0x00A0_1234 } else { 0 }
    }
    fn resource_ready(&mut self, resource: u32) -> bool {
        self.say(0x0044_1810, &[resource], &[]);
        self.answers.ready
    }
    fn build(&mut self, incoming: &mut [u8; PAYLOAD_BYTES]) {
        if self.answers.writes {
            // the replaced 0x6FA8A0 of the spec is not a recording stub
            incoming[0x36] |= 1;
            if incoming[0x38] & 3 == 1 {
                put(incoming, 4, 0x1122_3344);
            }
        } else {
            self.say(0x006F_A8A0, &[], incoming);
        }
    }
}

fn slot_of(b: &[u8]) -> ChannelSlot {
    ChannelSlot { key: word(b, 4), id: half(b, 8), flags: half(b, 0xA), flags_12: half(b, 0x12), flags_14: b[0x14] }
}

fn slot_into(b: &mut [u8], s: &ChannelSlot) {
    put(b, 4, s.key);
    put_half(b, 8, s.id);
    put_half(b, 0xA, s.flags);
    put_half(b, 0x12, s.flags_12);
    b[0x14] = s.flags_14;
}

fn layer_of(b: &[u8]) -> LayerRecord {
    LayerRecord { slot: slot_of(b), incoming_key: word(b, 0xC), incoming_id: half(b, 0x10) }
}

fn layer_into(b: &mut [u8], r: &LayerRecord) {
    slot_into(b, &r.slot);
    put(b, 0xC, r.incoming_key);
    put_half(b, 0x10, r.incoming_id);
}

fn replica_of(b: &[u8]) -> Replica64 {
    let mut r = Replica64::default();
    r.entry.payload.copy_from_slice(&b[4..0x44]);
    r.set_incoming(&std::array::from_fn(|k| b[0x44 + k]));
    r.entry.flags_84 = b[0x84];
    r
}

fn replica_into(b: &mut [u8], r: &Replica64) {
    b[4..0x44].copy_from_slice(&r.entry.payload);
    b[0x44..0x84].copy_from_slice(&r.incoming());
    b[0x84] = r.entry.flags_84;
}

fn records_of(b: &[u8]) -> FactionRecords {
    let mut r = FactionRecords { count: b[0], ..FactionRecords::default() };
    for (i, pair) in r.pairs.iter_mut().enumerate() {
        *pair = [word(b, 4 + 8 * i), word(b, 8 + 8 * i)];
    }
    r.sent.copy_from_slice(&b[0x204..0x244]);
    r
}

/// The block's `0x244` bytes; `+1..+4` are not modelled and keep `before`'s unless the block was cleared.
fn records_into(before: &[u8], r: &FactionRecords, cleared: bool) -> Vec<u8> {
    let mut b = before.to_vec();
    b[0] = r.count;
    if cleared {
        b[1..4].fill(0);
    }
    for (i, pair) in r.pairs.iter().enumerate() {
        put(&mut b, 4 + 8 * i, pair[0]);
        put(&mut b, 8 + 8 * i, pair[1]);
    }
    b[0x204..0x244].copy_from_slice(&r.sent);
    b
}

/// The reference table behind `[0x1176140]` as the spec lays it out: element `k` at `+4 + 4k` of the array.
fn ref_table(array: &[u8]) -> Vec<u32> {
    (0..0x200).map(|k| word(array, 4 + 4 * k)).collect()
}

/// The four masks: `0xEDAD24..29` and `0xED27FF`.
fn owed_of(sync: &mut FactionSync, masks: &[u8], ff: &[u8]) {
    sync.owed_relations = masks[1];
    sync.owed_records = masks[2];
    sync.owed_ad27 = masks[3];
    sync.owed_27ff = ff[0];
}

fn owed_bytes(sync: &FactionSync, masks: &[u8]) -> Vec<u8> {
    vec![masks[0], sync.owed_relations, sync.owed_records, sync.owed_ad27, masks[4]]
}

#[test]
fn fn_006f8cc0_reset() {
    let v = load(include_str!("fn_vectors/006f8cc0.vec"), "0x006f8cc0", 1);
    for c in &v.cases {
        let (records, second, relations) = (input(&v, c, "records"), input(&v, c, "second"), input(&v, c, "relations"));
        let (masks, ff) = (input(&v, c, "masks"), input(&v, c, "mask_ff"));
        let mut sync = FactionSync { records: records_of(records), ..FactionSync::default() };
        sync.second.copy_from_slice(&second[..0x244]);
        sync.relations.copy_from_slice(&relations[..0x12C]);
        owed_of(&mut sync, masks, ff);
        sync.reset();
        assert_eq!(records_into(records, &sync.records, true), c.outputs[0], "case {}", c.index);
        let mut after = second.to_vec();
        after[..0x244].copy_from_slice(&sync.second);
        assert_eq!(after, c.outputs[1], "case {}", c.index);
        let mut after = relations.to_vec();
        after[..0x12C].copy_from_slice(&sync.relations);
        assert_eq!(after, c.outputs[2], "case {}", c.index);
        assert_eq!(owed_bytes(&sync, masks), c.outputs[3], "case {}", c.index);
        assert_eq!(vec![sync.owed_27ff], c.outputs[4], "case {}", c.index);
    }
}

#[test]
fn fn_006f8d10_clear_owed() {
    let v = load(include_str!("fn_vectors/006f8d10.vec"), "0x006f8d10", 1);
    for c in &v.cases {
        let (masks, ff) = (input(&v, c, "masks"), input(&v, c, "mask_ff"));
        let mut sync = FactionSync::default();
        owed_of(&mut sync, masks, ff);
        sync.clear_owed();
        assert_eq!(owed_bytes(&sync, masks), c.outputs[0], "case {}", c.index);
        assert_eq!(vec![sync.owed_27ff], c.outputs[1], "case {}", c.index);
    }
}

#[test]
fn fn_006f8d30_owe() {
    let v = load(include_str!("fn_vectors/006f8d30.vec"), "0x006f8d30", 8);
    for c in &v.cases {
        let (sent, parts) = (input(&v, c, "sent"), input(&v, c, "parts"));
        let (masks, ff) = (input(&v, c, "masks"), input(&v, c, "mask_ff"));
        let mut sync = FactionSync::default();
        sync.records.count = input(&v, c, "count")[0];
        sync.records.sent.copy_from_slice(sent);
        sync.relations[0x120..0x12C].copy_from_slice(parts);
        owed_of(&mut sync, masks, ff);
        sync.owe(value(&v, c, "player") as u8, value(&v, c, "all") as u8 != 0);
        assert_eq!(sync.records.sent.to_vec(), c.outputs[0], "case {}", c.index);
        assert_eq!(sync.relations[0x120..0x12C].to_vec(), c.outputs[1], "case {}", c.index);
        assert_eq!(owed_bytes(&sync, masks), c.outputs[2], "case {}", c.index);
        assert_eq!(vec![sync.owed_27ff], c.outputs[3], "case {}", c.index);
    }
}

#[test]
fn fn_006f9d50_reset() {
    let v = load(include_str!("fn_vectors/006f9d50.vec"), "0x006f9d50", 12);
    for c in &v.cases {
        let before = input(&v, c, "rec");
        let mut rec = layer_of(before);
        let mut cursor = half(input(&v, c, "cursor"), 0);
        rec.reset(&mut cursor);
        let mut after = before.to_vec();
        layer_into(&mut after, &rec);
        assert_eq!(after, c.outputs[0], "case {}", c.index);
        let mut word_after = input(&v, c, "cursor").to_vec();
        put_half(&mut word_after, 0, cursor);
        assert_eq!(word_after, c.outputs[1], "case {}", c.index);
    }
}

#[test]
fn fn_006fa550_reset() {
    let v = load(include_str!("fn_vectors/006fa550.vec"), "0x006fa550", 11);
    for c in &v.cases {
        let before = input(&v, c, "rec");
        let mut rec = replica_of(before);
        let mut cursor = half(input(&v, c, "cursor"), 0);
        rec.reset(&mut cursor);
        let mut after = before.to_vec();
        replica_into(&mut after, &rec);
        assert_eq!(after, c.outputs[0], "case {}", c.index);
        let mut word_after = input(&v, c, "cursor").to_vec();
        put_half(&mut word_after, 0, cursor);
        assert_eq!(word_after, c.outputs[1], "case {}", c.index);
    }
}

#[test]
fn fn_006f9bf0_begin_group() {
    let v = load(include_str!("fn_vectors/006f9bf0.vec"), "0x006f9bf0", 8);
    for c in &v.cases {
        let mut table = NetStateTable::default();
        let slot = input(&v, c, "slot");
        table.slots[900] = slot_of(slot);
        let mut flags = EventGroupFlags { host: value(&v, c, "group") as u8, client: value(&v, c, "group_client") as u8 };
        let roles = Roles { client: value(&v, c, "client") != 0, server: value(&v, c, "server") != 0 };
        let flag_word = value(&v, c, "flags") as u16;
        let stale = StaleWords {
            key: value(&v, c, "key"),
            flags: flag_word,
            event: value(&v, c, "event") | (u32::from(flag_word) << 16),
        };
        let mut host = Host::default();
        begin_layer_event_group(&mut flags, roles, word(input(&v, c, "state"), 4), &mut table, stale, &mut host);
        assert_eq!(vec![flags.host], c.outputs[0], "case {}", c.index);
        assert_eq!(vec![flags.client], c.outputs[1], "case {}", c.index);
        let mut after = slot.to_vec();
        slot_into(&mut after, &table.slots[900]);
        assert_eq!(after, c.outputs[2], "case {}", c.index);
        assert_eq!(host.log, exe_calls(&v, &c.outputs[3]), "case {}", c.index);
    }
}

#[test]
fn fn_006f9c90_end_group() {
    let v = load(include_str!("fn_vectors/006f9c90.vec"), "0x006f9c90", 9);
    for c in &v.cases {
        let mut table = NetStateTable::default();
        let slot = input(&v, c, "slot");
        table.slots[901] = slot_of(slot);
        let mut flags = EventGroupFlags { host: value(&v, c, "group") as u8, client: value(&v, c, "group_client") as u8 };
        let roles = Roles { client: value(&v, c, "client") != 0, server: value(&v, c, "server") != 0 };
        let stale = StaleWords { key: value(&v, c, "key"), flags: value(&v, c, "flags") as u16, event: 0 };
        let players = value(&v, c, "count") as i32;
        assert!(players <= 6, "case {}: {players} players", c.index);
        let player = |name: &str| {
            let b = input(&v, c, name);
            SyncPlayer { character: 0, word_30: word(b, 0x30), byte_58: b[0x58] }
        };
        let mut host = Host {
            answers: Answers {
                players: vec![PLAYER_A, 0, PLAYER_A, PLAYER_A, 0, PLAYER_B, PLAYER_D, PLAYER_A, PLAYER_A],
                ..Answers::default()
            },
            objects: vec![(PLAYER_A, player("pa")), (PLAYER_B, player("pb")), (PLAYER_D, player("pd"))],
            ..Host::default()
        };
        end_layer_event_group(&mut flags, roles, players, &mut table, stale, &mut host);
        assert_eq!(vec![flags.host], c.outputs[0], "case {}", c.index);
        assert_eq!(vec![flags.client], c.outputs[1], "case {}", c.index);
        let mut after = slot.to_vec();
        slot_into(&mut after, &table.slots[901]);
        assert_eq!(after, c.outputs[2], "case {}", c.index);
        for (k, at) in [PLAYER_A, PLAYER_B, PLAYER_D].into_iter().enumerate() {
            assert_eq!(vec![u8::from(host.marked.contains(&at))], c.outputs[3 + k], "case {} player {k}", c.index);
        }
        assert_eq!(host.log, exe_calls(&v, &c.outputs[6]), "case {}", c.index);
    }
}

#[test]
fn fn_006f90e0_reconcile_words() {
    let v = load(include_str!("fn_vectors/006f90e0_row.vec"), "0x006f90e0", 65);
    for c in &v.cases {
        let body = input(&v, c, "body");
        let update: [u32; 7] = std::array::from_fn(|k| word(body, 4 * k));
        let mut log = Vec::new();
        let words = reconcile_words(&update, value(&v, c, "row"), &mut |row, at18| {
            log.push(call(0x0053_8E40, &[row, 0x00DF_9110, at18], &[]));
            0x00C0_FFEE
        });
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        assert_eq!(bytes, c.outputs[0], "case {}", c.index);
        assert_eq!(log, exe_calls(&v, &c.outputs[1]), "case {}", c.index);
    }
}

/// The world of a `0x6F9670` row: the tables the spec's replaced callees read.
struct WeaponWorld<'a> {
    v: &'a Vectors,
    c: &'a Case,
    spawned: Vec<(i32, [f32; 3])>,
}

impl WeaponWorld<'_> {
    fn table(&self, name: &str, object: u32) -> u32 {
        word(input(self.v, self.c, name), 4 * object as usize)
    }
    /// The word `+off` of the row buffer a pool's table points at.
    fn row(&self, pointer: u32, off: usize) -> Option<u32> {
        match pointer {
            0 => None,
            0x014A_4300 => Some(word(input(self.v, self.c, "row"), off)),
            0x014A_4340 => Some(word(input(self.v, self.c, "held"), off)),
            other => panic!("case {}: no row at 0x{other:08X}", self.c.index),
        }
    }
}

impl WeaponHost for WeaponWorld<'_> {
    fn object_count(&mut self) -> i32 {
        let n = value(self.v, self.c, "count") as i32;
        assert!(n <= 4, "case {}: {n} objects", self.c.index);
        n
    }
    fn object(&mut self, i: i32) -> u32 {
        word(input(self.v, self.c, "objects"), 4 * i as usize)
    }
    fn template_of(&mut self, object: u32) -> i32 {
        self.table("templates", object) as i32
    }
    fn owner_a(&mut self, object: u32) -> Option<u32> {
        self.row(self.table("rows_a", object), 0x18)
    }
    fn owner_b(&mut self, object: u32) -> Option<u32> {
        self.row(self.table("rows_b", object), 0)
    }
    fn position(&mut self, object: u32) -> Option<[f32; 3]> {
        let places = input(self.v, self.c, "places");
        let at = 16 * object as usize;
        let xyz = std::array::from_fn(|k| f32::from_bits(word(places, at + 4 * k)));
        (places[at + 12] != 0).then_some(xyz)
    }
    fn spawn(&mut self, template: i32, position: [f32; 3]) -> u32 {
        self.spawned.push((template, position));
        0x5555
    }
}

#[test]
fn fn_006f9670_find_or_spawn() {
    let v = load(include_str!("fn_vectors/006f9670.vec"), "0x006f9670", 22);
    for c in &v.cases {
        let at = input(&v, c, "position");
        let position: [f32; 3] = std::array::from_fn(|k| f32::from_bits(word(at, 4 * k)));
        let template = value(&v, c, "template") as i32;
        let mut world = WeaponWorld { v: &v, c, spawned: Vec::new() };
        let found = find_or_spawn_weapon(value(&v, c, "reconcile") as u8 != 0, template, position, &mut world);
        assert_eq!(found, c.output_u32(0), "case {}", c.index);
        let log = &c.outputs[1];
        assert_eq!(world.spawned.len() as u32, word(log, 16), "case {}: spawns", c.index);
        for (spawned, at) in &world.spawned {
            assert_eq!((*spawned as u32, word(log, 8), word(log, 12)), (word(log, 0), 0, 0), "case {}", c.index);
            assert_eq!(at.map(f32::to_bits), position.map(f32::to_bits), "case {}", c.index);
        }
    }
}

#[test]
fn fn_006f9d70_send() {
    let files = [
        (include_str!("fn_vectors/006f9d70.vec"), 12, 2, true),
        (include_str!("fn_vectors/006f9d70_refused.vec"), 3, 2, false),
        (include_str!("fn_vectors/006f9d70_one.vec"), 3, 1, true),
    ];
    for (text, rows, count, accepted) in files {
        let v = load(text, "0x006f9d70", rows);
        for c in &v.cases {
            let before = input(&v, c, "rec");
            let mut rec = layer_of(before);
            let mut host = Host { answers: Answers { player_count: vec![count], ..Answers::default() }, ..Host::default() };
            let mut sent = Vec::new();
            let result = rec.send(&mut host, &mut |message, edi| {
                sent.push(call(0x006B_A070, &[edi], &message));
                accepted
            });
            host.log.extend(sent);
            assert_eq!(u8::from(result), c.outputs[0][0], "case {}", c.index);
            let mut after = before.to_vec();
            layer_into(&mut after, &rec);
            assert_eq!(after, c.outputs[1], "case {}", c.index);
            assert_eq!(host.log, exe_calls(&v, &c.outputs[2]), "case {}", c.index);
        }
    }
}

#[test]
fn fn_006fa580_send() {
    let files = [
        (include_str!("fn_vectors/006fa580.vec"), 4, 2, true),
        (include_str!("fn_vectors/006fa580_refused.vec"), 1, 2, false),
        (include_str!("fn_vectors/006fa580_one.vec"), 1, 1, true),
    ];
    for (text, rows, count, accepted) in files {
        let v = load(text, "0x006fa580", rows);
        for c in &v.cases {
            let before = input(&v, c, "rec");
            let mut rec = replica_of(before);
            let mut host = Host { answers: Answers { player_count: vec![count], ..Answers::default() }, ..Host::default() };
            let mut sent = Vec::new();
            let result = rec.send(&mut host, &mut |message| {
                sent.push(call(0x006B_A170, &[], message));
                accepted
            });
            host.log.extend(sent);
            assert_eq!(u8::from(result), c.outputs[0][0], "case {}", c.index);
            let mut after = before.to_vec();
            replica_into(&mut after, &rec);
            assert_eq!(after, c.outputs[1], "case {}", c.index);
            assert_eq!(host.log, exe_calls(&v, &c.outputs[2]), "case {}", c.index);
        }
    }
}

#[test]
fn fn_006f9170_serialize_reconcile() {
    let v = load(include_str!("fn_vectors/006f9170.vec"), "0x006f9170", 10);
    for c in &v.cases {
        let before = input(&v, c, "rec");
        let mut record = ReconcileRecord {
            key: word(before, 0),
            flag_4: before[4],
            flag_5: before[5],
            handles: std::array::from_fn(|k| word(before, 8 + 4 * k)),
            extra: word(before, 0x18),
        };
        let s = input(&v, c, "stream");
        let mut stream = BitStream { mode: word(s, 0), buffer: word(s, 4) != 0, bits: word(s, 8) };
        let answers = input(&v, c, "answers");
        let mut host = Host { bits: (0..4).map(|k| word(answers, 4 * k)).collect(), ..Host::default() };
        let result = serialize_reconcile(&mut record, &mut stream, &mut host);
        assert_eq!(u8::from(result), c.outputs[0][0], "case {}", c.index);
        let mut after = before.to_vec();
        put(&mut after, 0, record.key);
        after[4] = record.flag_4;
        after[5] = record.flag_5;
        for (k, handle) in record.handles.iter().enumerate() {
            put(&mut after, 8 + 4 * k, *handle);
        }
        put(&mut after, 0x18, record.extra);
        assert_eq!(after, c.outputs[1], "case {}", c.index);
        let mut s_after = s.to_vec();
        put(&mut s_after, 8, stream.bits);
        assert_eq!(s_after, c.outputs[2], "case {}", c.index);
        let mut counts = vec![0u8; 16];
        for (k, n) in host.bit_counts.iter().enumerate() {
            put(&mut counts, 4 * k, *n);
        }
        assert_eq!(counts, c.outputs[3], "case {}: bit counts read", c.index);
        assert_eq!(host.log, exe_calls(&v, &c.outputs[4]), "case {}", c.index);
        // the handle calls name the record's four words in order
        let pointers: Vec<u32> =
            calls(&v, &c.outputs[4]).iter().filter(|(at, ..)| *at == 0x006B_6620).map(|(_, w, _)| w[0]).collect();
        assert!(pointers.windows(2).all(|p| p[1] == p[0] + 4), "case {}", c.index);
    }
}

#[test]
fn fn_006f9b50_dispatch() {
    let v = load(include_str!("fn_vectors/006f9b50.vec"), "0x006f9b50", 20);
    for c in &v.cases {
        let msg = input(&v, c, "msg");
        let mut message = SlotMessage { id: half(msg, 4), flags: half(msg, 6) };
        let roles = Roles { client: value(&v, c, "client") != 0, server: value(&v, c, "server") != 0 };
        let mut table = NetStateTable::default();
        table.slots[10] = slot_of(input(&v, c, "slot10"));
        table.slots[900] = slot_of(input(&v, c, "slot900"));
        let refs = ref_table(input(&v, c, "refarr"));
        let mut host = Host {
            table_at: Some(&table as *const NetStateTable),
            table_word: value(&v, c, "tbl"),
            ..Host::default()
        };
        dispatch_layer_message(word(msg, 0), &mut message, roles, 0, &mut table, Some(&refs), &mut host);
        assert_eq!(table.slots[10].flags_12.to_le_bytes().to_vec(), c.outputs[0], "case {}", c.index);
        assert_eq!(table.slots[900].flags_12.to_le_bytes().to_vec(), c.outputs[1], "case {}", c.index);
        assert_eq!(host.log, exe_calls(&v, &c.outputs[2]), "case {}", c.index);
    }
}

#[test]
fn fn_006f8d90_send_owed() {
    let accepted = Answers {
        player_count: vec![2; 5],
        players: vec![PLAYER_A, PLAYER_A, PLAYER_B, PLAYER_B],
        done: vec![true, false],
        send: vec![true],
        table: Some(SENT_TABLE.to_vec()),
        ..Answers::default()
    };
    let refused = Answers { done: vec![true], send: vec![false, true, false], ..accepted.clone() };
    let one = Answers { player_count: vec![1], table: accepted.table.clone(), ..Answers::default() };
    let alone = Answers {
        player_count: vec![2, 1, 1],
        players: vec![0, PLAYER_B, 0],
        done: vec![true],
        table: accepted.table.clone(),
        ..Answers::default()
    };
    let files = [
        (include_str!("fn_vectors/006f8d90.vec"), 14, accepted),
        (include_str!("fn_vectors/006f8d90_refused.vec"), 2, refused),
        (include_str!("fn_vectors/006f8d90_one.vec"), 1, one),
        (include_str!("fn_vectors/006f8d90_alone.vec"), 1, alone),
    ];
    for (text, rows, answers) in files {
        let v = load(text, "0x006f8d90", rows);
        let has = |name: &str| v.header("args").is_some_and(|a| a.split(',').any(|x| x.split(':').next() == Some(name)));
        for c in &v.cases {
            let mut sync = FactionSync {
                owed_relations: value(&v, c, "owed_rel") as u8,
                owed_records: value(&v, c, "owed_rec") as u8,
                ..FactionSync::default()
            };
            let mut host = Host { answers: answers.clone(), ..Host::default() };
            if has("parts") {
                sync.relations[0x120..0x12C].copy_from_slice(input(&v, c, "parts"));
                host.part = value(&v, c, "part") as u8;
            }
            for (name, at) in [("pa", PLAYER_A), ("pb", PLAYER_B)] {
                if has(name) {
                    let b = input(&v, c, name);
                    host.objects.push((at, SyncPlayer { character: 0, word_30: word(b, 0x30), byte_58: b[0x58] }));
                }
            }
            sync.send_owed(value(&v, c, "server") != 0, Some(&SENT_TABLE), &mut host);
            // the one-player file captures the masks alone
            assert_eq!(vec![sync.owed_relations, sync.owed_records], c.outputs[0], "case {}", c.index);
            if has("parts") {
                assert_eq!(sync.relations[0x120..0x12C].to_vec(), c.outputs[1], "case {}", c.index);
            }
            // 0x6CDAC0 is a recording stub in these specs
            let last = c.outputs.len() - 1;
            assert_eq!(host.log, exe_calls(&v, &c.outputs[last]), "case {}", c.index);
        }
    }
}

#[test]
fn fn_006f8d90_writes_faction_state() {
    let v = load(include_str!("fn_vectors/006f8d90_writes.vec"), "0x006f8d90", 3);
    for c in &v.cases {
        let mut sync = FactionSync {
            records: records_of(input(&v, c, "block")),
            owed_relations: value(&v, c, "owed_rel") as u8,
            owed_records: value(&v, c, "owed_rec") as u8,
            ..FactionSync::default()
        };
        sync.relations[0x120..0x12C].copy_from_slice(input(&v, c, "parts"));
        let answers = Answers {
            player_count: vec![2; 5],
            players: vec![PLAYER_A, PLAYER_A, PLAYER_B, PLAYER_B],
            send: vec![true],
            state: true,
            table: Some(SENT_TABLE.to_vec()),
            ..Answers::default()
        };
        let mut host = Host { answers, part: value(&v, c, "part") as u8, ..Host::default() };
        for (name, at) in [("pa", PLAYER_A), ("pb", PLAYER_B)] {
            let b = input(&v, c, name);
            host.objects.push((at, SyncPlayer { character: 0, word_30: word(b, 0x30), byte_58: b[0x58] }));
        }
        sync.send_owed(value(&v, c, "server") != 0, Some(&SENT_TABLE), &mut host);
        assert_eq!(vec![sync.owed_relations, sync.owed_records], c.outputs[0], "case {}", c.index);
        assert_eq!(sync.relations[0x120..0x12C].to_vec(), c.outputs[1], "case {}", c.index);
        assert_eq!(sync.records.sent[..4].to_vec(), c.outputs[2], "case {}", c.index);
        assert_eq!(host.log, exe_calls(&v, &c.outputs[3]), "case {}", c.index);
    }
}

#[test]
fn fn_006f8bb0_apply_staged() {
    let all = Answers { may: true, present: vec![true], players: vec![PLAYER_A], ..Answers::default() };
    let refused = Answers { may: false, ..all.clone() };
    let unknown = Answers { players: vec![0], ..all.clone() };
    let absent = Answers { present: vec![true, false], ..all.clone() };
    let files = [
        (include_str!("fn_vectors/006f8bb0.vec"), 7, all),
        (include_str!("fn_vectors/006f8bb0_refused.vec"), 1, refused),
        (include_str!("fn_vectors/006f8bb0_unknown.vec"), 2, unknown),
        (include_str!("fn_vectors/006f8bb0_absent.vec"), 1, absent),
    ];
    for (text, rows, answers) in files {
        let v = load(text, "0x006f8bb0", rows);
        let has = |name: &str| v.header("args").is_some_and(|a| a.split(',').any(|x| x.split(':').next() == Some(name)));
        for c in &v.cases {
            let block = input(&v, c, "block");
            let mut sync = FactionSync {
                records: records_of(block),
                flag_118a: value(&v, c, "flag") as u8,
                ..FactionSync::default()
            };
            let mut host = Host { answers: answers.clone(), ..Host::default() };
            if has("pa") {
                let character = word(input(&v, c, "pa"), 0x20);
                host.objects.push((PLAYER_A, SyncPlayer { character, word_30: 0, byte_58: 0 }));
            }
            let refs = has("refarr").then(|| ref_table(input(&v, c, "refarr")));
            let before_count = sync.records.count;
            sync.apply_staged(value(&v, c, "client") != 0, refs.as_deref(), &mut host);
            let cleared = before_count != 0 && sync.records.count == 0 || sync.flag_118a == 0;
            assert_eq!(records_into(block, &sync.records, cleared), c.outputs[0], "case {}", c.index);
            assert_eq!(vec![sync.flag_118a], c.outputs[1], "case {}", c.index);
            assert_eq!(host.log, exe_calls(&v, &c.outputs[2]), "case {}", c.index);
        }
    }
}

/// A host for the script handlers: the Lua stack bytes, the found layer and the stubs' answers.
fn script_host(v: &Vectors, c: &Case, room: &[bool], find: &[bool]) -> Host {
    let has = |name: &str| v.header("args").is_some_and(|a| a.split(',').any(|x| x.split(':').next() == Some(name)));
    let mut host = Host {
        answers: Answers { room: room.to_vec(), find: find.to_vec(), ..Answers::default() },
        stack: input(v, c, "stack").to_vec(),
        ..Host::default()
    };
    if has("entry") {
        let e = input(v, c, "entry");
        host.entry = LayerEntry { counts: std::array::from_fn(|k| half(e, 0xC + 2 * k)), flags_18: e[0x18] };
    }
    host
}

#[test]
fn fn_006f9790_layer_added() {
    let files: [(&str, usize, &[bool], &[bool]); 2] = [
        (include_str!("fn_vectors/006f9790.vec"), 7, &[true, true], &[true]),
        (include_str!("fn_vectors/006f9790_noroom.vec"), 1, &[false, false], &[false]),
    ];
    for (text, rows, room, find) in files {
        let v = load(text, "0x006f9790", rows);
        for c in &v.cases {
            let mut host = script_host(&v, c, room, find);
            let result = apply_layer_added(value(&v, c, "value"), value(&v, c, "flag") as u8, &mut host);
            assert_eq!(u8::from(result), c.outputs[0][0], "case {}", c.index);
            assert_eq!(host.stack, c.outputs[1], "case {}", c.index);
            assert_eq!(vec![host.entry.flags_18], c.outputs[2], "case {}", c.index);
            assert_eq!(host.log, exe_calls(&v, &c.outputs[3]), "case {}", c.index);
        }
    }
}

#[test]
fn fn_006f98a0_layer_removed() {
    let files: [(&str, usize, &[bool]); 2] = [
        (include_str!("fn_vectors/006f98a0.vec"), 2, &[true, false]),
        (include_str!("fn_vectors/006f98a0_name.vec"), 1, &[false, true]),
    ];
    for (text, rows, room) in files {
        let v = load(text, "0x006f98a0", rows);
        for c in &v.cases {
            let mut host = script_host(&v, c, room, &[]);
            let result = apply_layer_removed(value(&v, c, "value"), &mut host);
            assert_eq!(u8::from(result), c.outputs[0][0], "case {}", c.index);
            assert_eq!(host.stack, c.outputs[1], "case {}", c.index);
            assert_eq!(host.log, exe_calls(&v, &c.outputs[2]), "case {}", c.index);
        }
    }
}

#[test]
fn fn_006f9960_layer_reloaded() {
    let files: [(&str, usize, &[bool]); 2] = [
        (include_str!("fn_vectors/006f9960.vec"), 8, &[true, true]),
        (include_str!("fn_vectors/006f9960_none.vec"), 2, &[false, true]),
    ];
    for (text, rows, find) in files {
        let v = load(text, "0x006f9960", rows);
        for c in &v.cases {
            let mut host = script_host(&v, c, &[true, true], find);
            let result = apply_layer_reloaded(value(&v, c, "value"), value(&v, c, "flag") as u8, &mut host);
            assert_eq!(u8::from(result), c.outputs[0][0], "case {}", c.index);
            assert_eq!(host.stack, c.outputs[1], "case {}", c.index);
            assert_eq!(vec![host.entry.flags_18], c.outputs[2], "case {}", c.index);
            assert_eq!(host.log, exe_calls(&v, &c.outputs[3]), "case {}", c.index);
        }
    }
}

#[test]
fn fn_006f9df0_apply_layer_record() {
    let v = load(include_str!("fn_vectors/006f9df0.vec"), "0x006f9df0", 28);
    for c in &v.cases {
        let before = input(&v, c, "rec");
        let mut rec = layer_of(before);
        let mut table = NetStateTable::default();
        let (slot900, slot901) = (input(&v, c, "slot900"), input(&v, c, "slot901"));
        table.slots[900] = slot_of(slot900);
        table.slots[901] = slot_of(slot901);
        let mut flags = EventGroupFlags { host: value(&v, c, "group") as u8, client: value(&v, c, "group_client") as u8 };
        assert_eq!(value(&v, c, "count"), 0, "case {}: the spec gives no players", c.index);
        let stale = if rec.incoming_id == BEGIN_SLOT {
            let flag_word = value(&v, c, "bflags") as u16;
            StaleWords {
                key: value(&v, c, "bkey"),
                flags: flag_word,
                event: value(&v, c, "bevent") | (u32::from(flag_word) << 16),
            }
        } else {
            StaleWords { key: value(&v, c, "ekey"), flags: value(&v, c, "eflags") as u16, event: 0 }
        };
        let mut script = script_host(&v, c, &[true; 4], &[true, true]);
        let mut group_host = Host::default();
        let mut group = GroupContext {
            flags: &mut flags,
            roles: Roles { client: value(&v, c, "client") != 0, server: value(&v, c, "server") != 0 },
            state_hash: word(input(&v, c, "gamestate"), 4),
            players: 0,
            table: &mut table,
            stale,
            host: &mut group_host,
        };
        rec.apply(value(&v, c, "server") != 0, &mut group, &mut script);
        let mut after = before.to_vec();
        layer_into(&mut after, &rec);
        assert_eq!(after, c.outputs[0], "case {}", c.index);
        assert_eq!(script.stack, c.outputs[1], "case {}", c.index);
        assert_eq!(vec![script.entry.flags_18], c.outputs[2], "case {}", c.index);
        assert_eq!(vec![flags.host], c.outputs[3], "case {}", c.index);
        assert_eq!(vec![flags.client], c.outputs[4], "case {}", c.index);
        for (k, (slot, index)) in [(slot900, 900), (slot901, 901)].into_iter().enumerate() {
            let mut slot_after = slot.to_vec();
            slot_into(&mut slot_after, &table.slots[index]);
            assert_eq!(slot_after, c.outputs[5 + k], "case {} slot {index}", c.index);
        }
        // a record runs script calls or the group's event, never both
        let mut log = script.log;
        log.extend(group_host.log);
        assert_eq!(log, exe_calls(&v, &c.outputs[7]), "case {}", c.index);
    }
}

#[test]
fn fn_006fa5e0_writes_reach_the_record() {
    let v = load(include_str!("fn_vectors/006fa5e0_writes.vec"), "0x006fa5e0", 3);
    let answers = Answers { transform: true, known: true, ready: true, writes: true, ..Answers::default() };
    for c in &v.cases {
        let before = input(&v, c, "rec");
        let mut rec = replica_of(before);
        let mut host = Host { answers: answers.clone(), ..Host::default() };
        let refs = ref_table(input(&v, c, "refarr"));
        rec.apply(value(&v, c, "server") != 0, Some(&refs), &mut host);
        let mut after = before.to_vec();
        replica_into(&mut after, &rec);
        assert_eq!(after, c.outputs[0], "case {}", c.index);
        assert_eq!(host.log, exe_calls(&v, &c.outputs[1]), "case {}", c.index);
    }
}

#[test]
fn fn_006fa5e0_apply_replica() {
    let yes = Answers { list: true, transform: true, known: true, ready: true, ..Answers::default() };
    let unready = Answers { list: false, ready: false, ..yes.clone() };
    let unknown = Answers { known: false, ..yes.clone() };
    let unplaced = Answers { transform: false, ..yes.clone() };
    let files = [
        (include_str!("fn_vectors/006fa5e0.vec"), 52, yes),
        (include_str!("fn_vectors/006fa5e0_unready.vec"), 2, unready),
        (include_str!("fn_vectors/006fa5e0_unknown.vec"), 1, unknown),
        (include_str!("fn_vectors/006fa5e0_unplaced.vec"), 1, unplaced),
    ];
    for (text, rows, answers) in files {
        let v = load(text, "0x006fa5e0", rows);
        let has = |name: &str| v.header("args").is_some_and(|a| a.split(',').any(|x| x.split(':').next() == Some(name)));
        for c in &v.cases {
            let before = input(&v, c, "rec");
            let mut rec = replica_of(before);
            let mut host = Host { answers: answers.clone(), ..Host::default() };
            let refs = has("refarr").then(|| ref_table(input(&v, c, "refarr")));
            rec.apply(value(&v, c, "server") != 0, refs.as_deref(), &mut host);
            let mut after = before.to_vec();
            replica_into(&mut after, &rec);
            assert_eq!(after, c.outputs[0], "case {}", c.index);
            assert_eq!(host.log, exe_calls(&v, &c.outputs[1]), "case {}", c.index);
        }
    }
}
