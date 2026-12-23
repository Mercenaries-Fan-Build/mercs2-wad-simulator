//! The per-frame scan of the transform cache (`0x6C6280`) and the per-frame pump of the net state table (`0x6C78E0`)
//! against the exe's own bytes: each test reads the vectors file `mercs2_probe fn-vectors` wrote for a spec
//! (`tests/fn_vectors/<va>*.yaml` -> `.vec`), builds the port's object from the row's inputs, answers the port's host as
//! the spec's stubs answered the exe, and compares every captured byte and the calls in their order.
//!
//! Regenerate a file with `mercs2_probe fn-vectors tests/fn_vectors/<name>.yaml --image <mercs2_unpacked.exe> --dump
//! <mid-mission dump> --out tests/fn_vectors/<name>.vec`.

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

    pub fn put(b: &mut [u8], off: usize, value: u32) {
        b[off..off + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// The input bytes of the spec's argument `name`.
    pub fn arg<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
        let list = v.header("args").expect("an args header");
        let at = list.split(',').position(|a| a.split(':').next() == Some(name));
        &c.inputs[at.unwrap_or_else(|| panic!("no argument {name}"))]
    }

    /// One call: the stub's name and its argument words; an argument with bytes behind it gives those bytes' words
    /// instead of its pointer.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Call(pub String, pub Vec<u32>);

    /// Decode a `calls` output by the file's `# stub:` lines.
    pub fn calls(v: &Vectors, out: &[u8]) -> Vec<Call> {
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
        // each record is at least its two header words: a count the output cannot hold sizes nothing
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
            list.push(Call(name.clone(), words));
        }
        assert_eq!(at, out.len(), "the calls output is decoded to its end");
        list
    }

    /// The `n`th answer of a stub's `returns:` list; a list of one answers every call.
    pub fn answer(list: &[u32], n: usize) -> u32 {
        if list.len() == 1 {
            list[0]
        } else {
            list[n]
        }
    }
}

use mercs2_formats::fn_vectors::{Case, Vectors};
use mercs2_net::net_state::{
    ChannelSlot, DrainHost, IndexPool, NetStateTable, PlayerWords, PoolRecord, PriorityHost, PumpFlags, PumpHost,
    PumpMessage, ScanFlags, ScanHost, TransformCache, TransformHost, UpdateHost, CHANNELS, INDEX_SLOTS, POOL_RECORDS,
};
use support::{answer, arg, calls, load, put, returned, word, Call};

/// The stride of a pool record.
const REC: usize = 0x28;

/// Which of the scan's specs a file is: what its stubs and fixtures answer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scan {
    /// `006c6280.yaml`.
    Main,
    /// `006c6280_empty.yaml`.
    Empty,
    /// `006c6280_fill.yaml`: the fixture at `0x6C6C30`.
    Fill,
    /// `006c6280_score.yaml`: the fixture at `0x6C6640`.
    Score,
}

struct ScanStubs<'a> {
    spec: Scan,
    v: &'a Vectors,
    c: &'a Case,
    log: Vec<Call>,
    /// The stack address the exe's `0x70F640` was handed, as the viewer list's handle.
    viewers: u32,
    /// The rows of the container, in the order of its key table.
    rows: std::vec::IntoIter<(u32, [u32; 5])>,
    /// Calls of `0x6B2E80` and `0x6654B0` so far.
    values: usize,
    resolved: u32,
    /// The guid of the last position asked for.
    scored: u32,
    /// The handle handed to every score.
    score_viewers: Vec<u32>,
    pool_base: u32,
    index_address: u32,
    /// Set by `fill_update`: the exe's stub left byte `+4` of the queued local as the stack had it.
    filled: bool,
}

impl ScanStubs<'_> {
    fn note(&mut self, name: &str, words: &[u32]) {
        self.log.push(Call(name.to_string(), words.to_vec()));
    }
}

impl TransformHost for ScanStubs<'_> {
    fn slot_6c6fb0(&mut self) {
        self.note("slot_6c6fb0", &[]);
    }
    fn index_insert(&mut self, container: u32, record: u32) {
        let address = self.pool_base + record * REC as u32;
        self.note("insert", &[container, address]);
    }
    fn entry_expired(&mut self, entry: &[u32; 7]) -> bool {
        self.note("expired", entry);
        true
    }
    fn object_key(&mut self, id: u32) -> Option<u32> {
        self.note("object_key", &[id]);
        None
    }
}

impl PriorityHost for ScanStubs<'_> {
    fn row_object(&mut self, guid: u32) -> Option<u32> {
        // `0x648D80` and the two array reads run in the exe: the player table of the row's inputs
        let rows = arg(self.v, self.c, "rows");
        if word(rows, 0x0C) == 0 {
            return None;
        }
        (word(arg(self.v, self.c, "rkeys"), 8) == guid).then(|| word(arg(self.v, self.c, "objarr"), 8))
    }
    fn object_guid(&mut self, object: u32) -> Option<u32> {
        self.note("owner_of", &[object]);
        Some(word(arg(self.v, self.c, "ret"), 0x20))
    }
    fn position(&mut self, guid: u32) -> Option<[f32; 3]> {
        self.scored = guid;
        // the specs' `0x665AF0` stub answers false; the score fixture replaces the whole of `0x6C6640`, and records nothing
        if self.spec == Scan::Score {
            return Some([0.0; 3]);
        }
        self.note("position", &[guid]);
        None
    }
    fn score(&mut self, viewers: u32, _position: [f32; 3], _radius: f32) -> f32 {
        self.score_viewers.push(viewers);
        self.scored as i32 as f32
    }
}

impl UpdateHost for ScanStubs<'_> {
    fn build_update(&mut self, guid: u32) -> Option<[u32; 7]> {
        self.note("build", &[guid]);
        self.filled = false;
        (self.spec == Scan::Main).then_some([0; 7])
    }
    fn fill_update(&mut self, source: &[u32; 5], _update: &mut [u32; 7]) {
        let [w0, w1, w2, w3, w4] = *source;
        self.filled = true;
        self.note("fill_update", &[w1, w2, w0, w3, w4]);
    }
    fn player_count(&mut self) -> i32 {
        self.note("players", &[]);
        2
    }
    fn session_peer(&mut self) -> Option<u32> {
        Some(0x5EE5)
    }
    fn queue_update(&mut self, server: bool, peer: u32, update: &[u32; 7]) {
        let flag = if self.filled { 0 } else { update[1] & 0xFF };
        self.note("queue", &[u32::from(server), peer, flag, (update[1] >> 8) & 0xFF]);
    }
}

impl DrainHost for ScanStubs<'_> {
    fn resolve_id(&mut self, id: u32) -> u32 {
        self.note("resolve", &[id]);
        let n = self.resolved;
        self.resolved += 1;
        match self.spec {
            Scan::Main => 0x50_0000 + n,
            _ => 0x50_0000,
        }
    }
    fn index_remove(&mut self, key: u32) {
        let index = self.index_address;
        self.note("forget", &[key, index]);
    }
}

impl ScanHost for ScanStubs<'_> {
    fn viewers(&mut self) -> u32 {
        self.note("viewers", &[]);
        self.viewers
    }
    fn local_slot(&mut self) -> i32 {
        self.note("slot", &[0]);
        0
    }
    fn player_words(&mut self, i: i32) -> Option<PlayerWords> {
        self.note("player", &[i as u32]);
        match self.spec {
            Scan::Main => {
                let me = arg(self.v, self.c, "me");
                Some(PlayerWords { character: word(me, 0x20), word_30: word(me, 0x30) })
            }
            _ => None,
        }
    }
    fn next_row(&mut self) -> Option<(u32, [u32; 5])> {
        self.rows.next()
    }
    fn row_flags(&mut self, guid: u32) -> Option<u16> {
        self.note("flags", &[guid, 0x17C_02D8]);
        let row = arg(self.v, self.c, "row");
        Some(u16::from_le_bytes([row[0x18], row[0x19]]))
    }
    fn table_value(&mut self, guid: u32) -> i32 {
        self.note("value", &[guid]);
        let n = self.values;
        self.values += 1;
        answer(&[u32::MAX, 3, u32::MAX, 3], n) as i32
    }
    fn fill_missing(&mut self, guid: u32, word_2: &mut u32, word_3: &mut u32) {
        if self.spec == Scan::Fill {
            // the fixture at `0x6C6C30` records nothing; what it writes is what reaches the record
            *word_3 = 0x55;
            *word_2 = 0x66;
        } else {
            self.note("fill", &[guid, *word_3, *word_2]);
        }
    }
}

/// A free record's link word in the exe is an address in the pool; a live record's same word is payload. The specs keep
/// every payload word 0 past [`POOL_RECORDS`], so a small word is always a link.
fn link_in(value: u32, base: u32) -> u32 {
    let off = value.wrapping_sub(base);
    if off < (POOL_RECORDS * REC) as u32 && off.is_multiple_of(REC as u32) {
        off / REC as u32 + 1
    } else {
        value
    }
}

fn link_out(value: u32, base: u32) -> u32 {
    if (1..=POOL_RECORDS as u32).contains(&value) {
        base + (value - 1) * REC as u32
    } else {
        value
    }
}

/// Runs one scan file and returns, per case, how many updates were built.
fn check_scan(text: &str, spec: Scan) -> Vec<usize> {
    let v = load(text, "0x006c6280");
    let mut builds_per_case = Vec::new();
    for c in returned(&v) {
        let n = c.index;
        let cache_in = arg(&v, c, "cache");
        let pool_in = arg(&v, c, "pool");
        let idx_in = arg(&v, c, "idx");
        let pend_in = arg(&v, c, "pend");
        let gates = arg(&v, c, "gates");
        let base = word(cache_in, 0x18);
        let exe = calls(&v, c.outputs.last().expect("the calls"));

        let records = pool_in.len() / REC;
        let mut pool = vec![PoolRecord::default(); POOL_RECORDS];
        let mut priorities = [0.0f32; POOL_RECORDS];
        for i in 0..records {
            let r = &pool_in[i * REC..(i + 1) * REC];
            pool[i] = PoolRecord {
                key: word(r, 0),
                body: [link_in(word(r, 4), base), word(r, 8), word(r, 12), word(r, 16), word(r, 20)],
                flag_18: r[0x18],
                field_20: word(r, 0x20),
                flag_24: r[0x24],
                tag_25: r[0x25],
            };
            priorities[i] = f32::from_bits(word(r, 0x1C));
        }
        let ecount = word(cache_in, 0x30);
        assert!(ecount <= 4, "case {n}: entry count");
        assert_eq!(word(cache_in, 0x24), 0, "case {n}: the cases start with nothing pending");
        let entries = if ecount == 0 {
            Vec::new()
        } else {
            let e = arg(&v, c, "entries");
            (0..ecount as usize).map(|k| std::array::from_fn(|w| word(e, 28 * k + 4 * w))).collect()
        };
        let free = word(cache_in, 0x1C);
        let mut cache = TransformCache {
            flags: cache_in[4],
            flag_10: cache_in[0x10],
            index_pool: word(cache_in, 0x14),
            pool_ptr: base,
            pool,
            free_head: if free == 0 { 0 } else { link_in(free, base) },
            pend_ptr: word(cache_in, 0x20),
            pend: Vec::new(),
            pend_cap: word(cache_in, 0x28) as i32,
            entries_ptr: word(cache_in, 0x2C),
            entries,
            entries_cap: word(cache_in, 0x34) as i32,
            field_38: word(cache_in, 0x38),
        };
        let absent = word(idx_in, 4);
        let index = IndexPool {
            head: word(idx_in, 0),
            absent: if absent == 0 { 0 } else { link_in(absent, base) },
            values: (0..INDEX_SLOTS)
                .map(|k| {
                    let value = word(idx_in, 8 + 4 * k);
                    if value == 0 { 0 } else { link_in(value, base) }
                })
                .collect(),
            slots: (0..INDEX_SLOTS).map(|k| word(idx_in, 0x808 + 4 * k)).collect(),
        };
        let list = arg(&v, c, "list");
        let count = word(list, 8) as usize;
        assert!(count <= 16, "case {n}: rows");
        let rows: Vec<(u32, [u32; 5])> = (0..count)
            .filter_map(|i| {
                let key = word(arg(&v, c, "keys"), 4 * i);
                let data = arg(&v, c, "data");
                (key != u32::MAX).then(|| (key, std::array::from_fn(|w| word(data, 20 * i + 4 * w))))
            })
            .collect();
        let mut host = ScanStubs {
            spec,
            v: &v,
            c,
            log: Vec::new(),
            // the address the exe handed `0x70F640` (a case that stops at the gates makes no such call)
            viewers: exe.iter().find(|call| call.0 == "viewers").map_or(0, |call| call.1[0]),
            rows: rows.into_iter(),
            values: 0,
            resolved: 0,
            scored: 0,
            score_viewers: Vec::new(),
            pool_base: base,
            index_address: word(cache_in, 0x14),
            filled: false,
        };
        if spec == Scan::Score {
            assert_eq!(word(&c.outputs[3], 0), host.viewers, "case {n}: 0x6C6640 is handed what 0x70F640 filled");
        }
        let gate = |i: usize| gates[i] != 0;
        let flags = ScanFlags { net: gate(0), flag_75: gate(1), flag_8b: gate(0x17), client: gate(3), server: gate(4) };
        cache.scan(flags, &mut priorities, &index, &mut host);

        // the calls: what the stubs saw, a call's stack-address arguments left out
        let mut wanted = Vec::new();
        let mut filled = false;
        for call in &exe {
            let words = match call.0.as_str() {
                "viewers" => Vec::new(),
                // the second word is the local it fills
                "position" => vec![call.1[0]],
                "build" => {
                    filled = false;
                    vec![call.1[0]]
                }
                "fill_update" => {
                    filled = true;
                    call.1.clone()
                }
                "queue" => {
                    let flag = if filled { 0 } else { call.1[3] & 0xFF };
                    vec![call.1[0], call.1[1], flag, (call.1[3] >> 8) & 0xFF]
                }
                _ => call.1.clone(),
            };
            wanted.push(Call(call.0.clone(), words));
        }
        assert_eq!(host.log, wanted, "case {n}: the calls");
        assert!(host.score_viewers.iter().all(|&seen| seen == host.viewers), "case {n}: the viewer list scored with");
        let builds = exe.iter().filter(|call| call.0 == "build").count();
        builds_per_case.push(builds);

        // the cache's 0x3C bytes
        let mut cache_out = cache_in.to_vec();
        put(&mut cache_out, 0x1C, link_out(cache.free_head, base));
        put(&mut cache_out, 0x24, cache.pend.len() as u32);
        put(&mut cache_out, 0x30, cache.entries.len() as u32);
        put(&mut cache_out, 0x38, cache.field_38);
        assert_eq!(cache_out, c.outputs[0], "case {n}: the cache");

        // the pool's records, with +0x1C
        let mut pool_out = pool_in.to_vec();
        for (i, (r, priority)) in cache.pool.iter().zip(&priorities).take(records).enumerate() {
            let at = i * REC;
            put(&mut pool_out, at, r.key);
            put(&mut pool_out, at + 4, link_out(r.body[0], base));
            for k in 1..5 {
                put(&mut pool_out, at + 4 + 4 * k, r.body[k]);
            }
            pool_out[at + 0x18] = r.flag_18;
            put(&mut pool_out, at + 0x1C, priority.to_bits());
            put(&mut pool_out, at + 0x20, r.field_20);
            pool_out[at + 0x24] = r.flag_24;
            pool_out[at + 0x25] = r.tag_25;
        }
        assert_eq!(pool_out, c.outputs[1], "case {n}: the pool");
        assert!(cache.pool[records..].iter().all(|r| *r == PoolRecord::default()), "case {n}: records past the buffer");

        // the pending array: the live handles, and untouched past every place a handle was pushed to
        let live = cache.pend.len();
        let out = &c.outputs[2];
        for (k, &handle) in cache.pend.iter().enumerate() {
            assert_eq!(word(out, 4 * k), base + handle * REC as u32, "case {n}: pending {k}");
        }
        let pushed = 4 * (live + builds);
        assert!(pushed <= out.len(), "case {n}: {pushed} bytes pushed");
        assert_eq!(out[pushed..], pend_in[pushed..], "case {n}: past the pushed handles");
        if spec == Scan::Main || spec == Scan::Empty {
            // the bytes past the pool's buffer, which the sweep walked and left
            assert!(c.outputs[3].iter().all(|&b| b == 0), "case {n}: past the pool");
        }
    }
    builds_per_case
}

/// `0x6C6280`, the gates, the walk of the rows, the record update and take, and the sweep of stale records.
#[test]
fn fn_006c6280_scan_rows() {
    let builds = check_scan(include_str!("fn_vectors/006c6280.vec"), Scan::Main);
    assert_eq!(builds.len(), 30, "the spec's cases");
    assert!(builds.contains(&0) && builds.contains(&1), "{builds:?}");
}

/// `0x6C6280` with an empty free list, and with a record reached through the pool's absent slot.
#[test]
fn fn_006c6280_empty_free_list() {
    assert_eq!(check_scan(include_str!("fn_vectors/006c6280_empty.vec"), Scan::Empty).len(), 2);
}

/// `0x6C6280` with `0x6C6C30` writing the two payload words it is handed (a fixture: no dump holds its body).
#[test]
fn fn_006c6280_fill_words_reach_the_record() {
    assert_eq!(check_scan(include_str!("fn_vectors/006c6280_fill.vec"), Scan::Fill).len(), 3);
}

/// `0x6C6280` with scores that differ (a fixture at `0x6C6640`): the float kept per record, the order of the drain and
/// the viewer list.
#[test]
fn fn_006c6280_score_priority_order() {
    let builds = check_scan(include_str!("fn_vectors/006c6280_score.vec"), Scan::Score);
    assert_eq!(builds, [5, 3, 3], "five sends a frame, or all that fit the pending array");
}

/// What a pump spec's stubs answer (`returns:`).
#[derive(Clone, Copy)]
struct Answers {
    players: &'static [u32],
    send: &'static [u32],
    player: u32,
    begin: u32,
    end: u32,
    busy: &'static [u32],
    transmit: u32,
}

const SENT: Answers =
    Answers { players: &[2], send: &[1], player: 0x014A_7000, begin: 1, end: 1, busy: &[0], transmit: 1 };

struct PumpStubs<'a> {
    v: &'a Vectors,
    c: &'a Case,
    a: Answers,
    log: Vec<Call>,
    server: bool,
    counts: usize,
    sends: usize,
    words: usize,
    busies: usize,
    /// The player object's two marked bytes (`+0x460..+0x464`).
    marks: Vec<u8>,
    /// The Lua state, its call info and the cell at its top, as `0x85D5D0` and the push leave them.
    lua: Vec<u8>,
    ci: Vec<u8>,
    cell: Vec<u8>,
}

impl PumpStubs<'_> {
    fn note(&mut self, name: &str, words: &[u32]) {
        self.log.push(Call(name.to_string(), words.to_vec()));
    }

    fn message(m: &PumpMessage) -> [u32; 2] {
        [m.word_0, u32::from(m.id) | u32::from(m.flags) << 16]
    }

    /// The vtable word of slot `index`, from the row's inputs.
    fn vtable(&self, index: u32) -> u32 {
        word(arg(self.v, self.c, "slots"), 0x18 * index as usize)
    }
}

impl PumpHost for PumpStubs<'_> {
    fn is_server(&mut self) -> bool {
        self.server
    }
    fn player_count(&mut self) -> i32 {
        self.note("players", &[]);
        let n = self.counts;
        self.counts += 1;
        answer(self.a.players, n) as i32
    }
    fn send(&mut self, channel: u32, message: &PumpMessage) -> bool {
        let [a, b] = Self::message(message);
        self.note("send", &[channel, a, b]);
        let n = self.sends;
        self.sends += 1;
        answer(self.a.send, n) != 0
    }
    fn object_word(&mut self, queued: u32, local: &mut u32) -> u32 {
        // a file without the stub's words ran `0x6D3A10` itself: its answer is what that function alone leaves
        if !self.v.header("args").is_some_and(|l| l.split(',').any(|x| x.split(':').next() == Some("words"))) {
            *local = callee_word(queued, *local);
            return *local;
        }
        self.note("word", &[queued]);
        let n = self.words;
        self.words += 1;
        let words = arg(self.v, self.c, "words");
        // the stub answers one address after another; the specs that run short of words repeat the first
        let at = 4 * n;
        word(words, if at < words.len() { at } else { 0 })
    }
    fn slot_serve(&mut self, index: u32, _slot: &mut ChannelSlot) {
        self.note("serve", &[index]);
    }
    fn slot_apply(&mut self, index: u32, slot: &mut ChannelSlot) {
        match self.vtable(index) {
            // `0x6F9DF0` itself ran: with these slot bytes it clears bit 2 of `+0x14`
            0x00BB_0A34 => slot.flags_14 &= !0x4,
            // the fixture at `0x6C7190`
            0x0101_0141 => self.server = true,
            _ => self.note("apply", &[index]),
        }
    }
    fn local_slot(&mut self) -> i32 {
        self.note("slot", &[0]);
        0
    }
    fn player_object(&mut self, i: i32) -> Option<u32> {
        self.note("player", &[i as u32]);
        (self.a.player != 0).then_some(self.a.player)
    }
    fn player_word_30(&mut self, _player: u32) -> u32 {
        word(arg(self.v, self.c, "me"), 0x30)
    }
    fn player_word_450(&mut self, _player: u32) -> u32 {
        word(arg(self.v, self.c, "me"), 0x450)
    }
    fn set_player_461(&mut self, _player: u32) {
        self.marks[1] = 1;
    }
    fn set_player_462(&mut self, _player: u32) {
        self.marks[2] = 1;
    }
    fn call_5a4440(&mut self) {
        self.note("mark", &[]);
    }
    fn call_700590(&mut self, value: u32) -> bool {
        self.note("begin", &[value]);
        self.a.begin != 0
    }
    fn call_700650(&mut self, value: u32) -> bool {
        self.note("end", &[value]);
        self.a.end != 0
    }
    fn script_state(&mut self) -> u32 {
        word(arg(self.v, self.c, "gobj"), 0x18)
    }
    fn post_event(&mut self, hash: u32, value: u32) {
        let state = word(arg(self.v, self.c, "gobj"), 0x18);
        self.note("open", &[state]);
        // `0x85D5D0` with one slot asked for, then the push of the number (`mercs2_script` owns this stack)
        let top = word(&self.lua, 8);
        let used = (top as i32 - word(&self.lua, 0x0C) as i32) >> 3;
        if used < 0x800 {
            let reach = top + 8;
            if word(&self.ci, 8) < reach {
                put(&mut self.ci, 8, reach);
            }
            put(&mut self.cell, 0, (value as f32).to_bits());
            put(&mut self.cell, 4, 3);
            put(&mut self.lua, 8, reach);
        }
        self.note("core", &[hash, 0x00BA_D428, 1, 0, 0]);
    }
    fn peer(&mut self) -> Option<u32> {
        (word(arg(self.v, self.c, "sobj"), 0x24) != 0).then_some(0x014A_6900)
    }
    fn peer_busy(&mut self, peer: u32, value: u32) -> bool {
        self.note("busy", &[peer, value]);
        let n = self.busies;
        self.busies += 1;
        answer(self.a.busy, n) != 0
    }
    fn transmit(&mut self, channel: u32, peer: u32, message: &PumpMessage) -> bool {
        let [a, b] = Self::message(message);
        self.note("transmit", &[channel, peer, a, b]);
        self.a.transmit != 0
    }
    fn delivered(&mut self, queued: u32, _table: &mut NetStateTable) {
        self.note("delivered", &[queued, 0x014F_9F48]);
    }
}

/// Runs one pump file and returns, per case, the four bytes at `+0x5550` after it.
fn check_pump(text: &str, a: Answers) -> Vec<[u8; 4]> {
    let v = load(text, "0x006c78e0");
    let has = |name: &str| v.header("args").is_some_and(|l| l.split(',').any(|x| x.split(':').next() == Some(name)));
    let client_path = has("lua");
    let mut states = Vec::new();
    for c in returned(&v) {
        let n = c.index;
        let gates = arg(&v, c, "gates");
        let mut table = NetStateTable::default();
        let slots = has("slots").then(|| arg(&v, c, "slots"));
        if let Some(bytes) = slots {
            assert_eq!(bytes.len(), CHANNELS * 0x18, "case {n}: the slots");
            for (i, slot) in table.slots.iter_mut().enumerate() {
                let s = &bytes[0x18 * i..0x18 * (i + 1)];
                slot.key = word(s, 4);
                slot.id = u16::from_le_bytes([s[8], s[9]]);
                slot.flags = u16::from_le_bytes([s[0xA], s[0xB]]);
                slot.flags_12 = u16::from_le_bytes([s[0x12], s[0x13]]);
                slot.flags_14 = s[0x14];
            }
        }
        let before = table.slots.clone();
        table.block = arg(&v, c, "queued").to_vec();
        let sent = arg(&v, c, "sent");
        table.quad = std::array::from_fn(|k| u64::from(word(sent, 8 * k)) | u64::from(word(sent, 8 * k + 4)) << 32);
        let state = arg(&v, c, "state");
        (table.flag_5550, table.flag_5551, table.flag_5552, table.flag_5553) =
            (state[0], if state.len() > 1 { state[1] } else { 0 }, state[2], state[3]);
        let mut host = PumpStubs {
            v: &v,
            c,
            a,
            log: Vec::new(),
            server: gates[4] != 0,
            counts: 0,
            sends: 0,
            words: 0,
            busies: 0,
            marks: if client_path { arg(&v, c, "me")[0x460..0x464].to_vec() } else { vec![0; 4] },
            lua: if client_path { arg(&v, c, "lua").to_vec() } else { Vec::new() },
            ci: if client_path { arg(&v, c, "ci").to_vec() } else { Vec::new() },
            cell: if client_path { arg(&v, c, "cell").to_vec() } else { Vec::new() },
        };
        let flags = PumpFlags {
            net: gates[0] != 0,
            client: gates[3] != 0,
            flag_1176190: has("f190") && arg(&v, c, "f190")[0] != 0,
        };
        // the harness's stack is zero where the pump's local lies
        table.pump(flags, 0, &mut host);

        let exe: Vec<Call> = calls(&v, c.outputs.last().expect("the calls"))
            .into_iter()
            .map(|Call(name, words)| {
                let words = match name.as_str() {
                    // the address of the local `0x6D3A10` writes through
                    "word" => vec![words[0]],
                    // the stack address of the event's state local
                    "core" => vec![words[0], words[1], words[3], words[4], words[5]],
                    // the stub takes the slot's address
                    "serve" | "apply" => vec![words[0].wrapping_sub(0x014F_9F68) / 0x18],
                    _ => words,
                };
                Call(name, words)
            })
            .collect();
        assert_eq!(host.log, exe, "case {n}: the calls");

        // +0x54B0, +0x5530 and +0x5550: everything the function writes in the table
        let mut tail = table.block.clone();
        for q in table.quad {
            tail.extend_from_slice(&q.to_le_bytes());
        }
        tail.extend([table.flag_5550, table.flag_5551, table.flag_5552, table.flag_5553]);
        assert_eq!(tail, c.outputs[0], "case {n}: the table's tail");
        if client_path {
            assert_eq!(host.marks, c.outputs[1], "case {n}: the player's bytes");
            assert_eq!(host.lua, c.outputs[2], "case {n}: the Lua state");
            assert_eq!(host.ci, c.outputs[3], "case {n}: the call info");
            assert_eq!(host.cell, c.outputs[4], "case {n}: the pushed cell");
        }
        for (i, (slot, was)) in table.slots.iter().zip(&before).enumerate() {
            let cleared = slots.is_some() && host.vtable(i as u32) == 0x00BB_0A34;
            let expect = ChannelSlot { flags_14: if cleared { was.flags_14 & !0x4 } else { was.flags_14 }, ..*was };
            assert_eq!(*slot, expect, "case {n}: slot {i}");
        }
        states.push([table.flag_5550, table.flag_5551, table.flag_5552, table.flag_5553]);
    }
    states
}

/// `0x6C78E0` on a server with two players whose sends are taken: the restart message, the queued words, the slots and
/// the closing message.
#[test]
fn fn_006c78e0_srv_pump() {
    let states = check_pump(include_str!("fn_vectors/006c78e0_srv.vec"), SENT);
    assert_eq!(states.len(), 7);
}

/// What `0x6D3A10` leaves in the local for (`word`, `local`), from the vectors of that function run alone.
fn callee_word(queued: u32, local: u32) -> u32 {
    let v = load(include_str!("fn_vectors/006d3a10.vec"), "0x006d3a10");
    returned(&v)
        .iter()
        .find(|c| c.input_u32(0) == queued && word(&c.inputs[1], 0) == local)
        .map(|c| word(&c.outputs[0], 0))
        .unwrap_or_else(|| panic!("006d3a10.vec has no case for word 0x{queued:08X}, local 0x{local:08X}"))
}

/// `0x6C78E0` on a server with `0x6D3A10` run as it is: the local it is handed carries bit 31 from one queued word to the
/// next, so a plain word sent after one with the bit set goes out with it.
#[test]
fn fn_006c78e0_carry_pump() {
    let states = check_pump(include_str!("fn_vectors/006c78e0_carry.vec"), SENT);
    assert_eq!(states.len(), 3);
}

/// `0x6C78E0` on a server whose sends are refused.
#[test]
fn fn_006c78e0_srvno_send_refused() {
    let states = check_pump(include_str!("fn_vectors/006c78e0_srvno.vec"), Answers { send: &[0], ..SENT });
    assert_eq!(states.len(), 3);
}

/// `0x6C78E0` when the second player leaves between the first count and the next.
#[test]
fn fn_006c78e0_srvdrop_player_leaves() {
    let states =
        check_pump(include_str!("fn_vectors/006c78e0_srvdrop.vec"), Answers { players: &[2, 1, 1, 1], ..SENT });
    assert_eq!(states.len(), 3);
}

/// `0x6C78E0` below two players: it returns after the count.
#[test]
fn fn_006c78e0_one_player() {
    let states = check_pump(include_str!("fn_vectors/006c78e0_one.vec"), Answers { players: &[1], ..SENT });
    assert_eq!(states, [[1, 0, 0, 0], [0, 0, 0, 0]]);
}

/// `0x6C78E0` on a client: the slots applied, the local player, `0x700590` / `0x700650`, the flagged message and the end
/// of the restart.
#[test]
fn fn_006c78e0_cli_pump() {
    let states = check_pump(include_str!("fn_vectors/006c78e0_cli.vec"), SENT);
    assert_eq!(states.len(), 10);
}

/// `0x6C78E0` on a client: a slot cleared by its own method, a full Lua stack, the server flag set under its feet, and
/// the queued words.
#[test]
fn fn_006c78e0_clitail_pump() {
    let states = check_pump(include_str!("fn_vectors/006c78e0_clitail.vec"), SENT);
    assert_eq!(states.len(), 7);
}

/// `0x6C78E0` on a client with no player object and every answer false.
#[test]
fn fn_006c78e0_clino_refused() {
    let a = Answers { send: &[0], player: 0, begin: 0, end: 0, transmit: 0, ..SENT };
    assert_eq!(check_pump(include_str!("fn_vectors/006c78e0_clino.vec"), a).len(), 4);
}

/// `0x6C78E0` on a client whose peer is busy or refuses, and with one player.
#[test]
fn fn_006c78e0_clibusy_peer_busy() {
    let a = Answers { players: &[1], busy: &[1, 0], transmit: 0, ..SENT };
    assert_eq!(check_pump(include_str!("fn_vectors/006c78e0_clibusy.vec"), a).len(), 2);
}
