//! The co-op roster, entity table, state-block and session-driver functions (`0x6CD070..0x6D7DA0`) against the exe's own
//! bytes: each test reads the vectors file `mercs2_probe fn-vectors` wrote for the function's spec
//! (`tests/fn_vectors/<va>[_variant].yaml` -> `.vec`), feeds the same inputs to the port's own item and compares every captured
//! output and every call the exe made to the services it reaches.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<name>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<name>.vec`.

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

    /// Every case of the file, asserting that all of them returned and that there are `rows`.
    pub fn rows(v: &Vectors, rows: usize) -> Vec<&Case> {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (rows, 0), "every row returned");
        ok
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// One call a recording stub saw: the stub's index, its argument words and the bytes behind each argument that declares
    /// them (the `calls` output layout `mercs2_probe`'s `fn_vectors` module doc gives).
    pub struct Call {
        pub stub: u32,
        pub words: Vec<u32>,
        pub bytes: Vec<Vec<u8>>,
    }

    /// Decode a `calls` output. `layout[stub]` lists each argument's byte count (0 = a word only).
    pub fn calls(out: &[u8], layout: &[&[usize]]) -> Vec<Call> {
        let n = word(out, 0) as usize;
        // A record is at least its stub index and one more word: a larger count is not this output's.
        assert!(n <= (out.len() - 4) / 8, "calls: {n} records in {} bytes", out.len());
        let mut at = 4;
        let mut v = Vec::new();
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

    /// A block of `N` bytes whose first `b.len()` bytes are `b`.
    pub fn block<const N: usize>(b: &[u8]) -> mercs2_net::roster::Block<N> {
        let mut x = mercs2_net::roster::Block::<N>::zeroed();
        x.bytes[..b.len()].copy_from_slice(b);
        x
    }
}

use mercs2_net::roster::{
    claim_bit16, post_slot_event, send_listener_message, Block, EntityTable, EntityTableHolder, EventEntry, Listener, ListenerMessage, MemberHolder,
    PlayerFlags, PlayerPositions, Roster, RosterHost, RosterRecord, StateBlock, ENTITY_TABLE_SIZE, PLAYER_STRING_ADDRESS, ROSTER_ADDRESS,
};
use mercs2_net::session_driver::{
    clear_driver_tail, construct_slot_table, DriverHost, NetConfig, SessionDriver, SessionObject, Slot, SlotPair, SlotTable31,
    DRIVER_ADDRESS, NET_CONFIG_SIZE, SLOT_TABLES_ADDRESS,
};
use support::{block, calls, load, rows, word};

/// What the services the exe's stubs stood for were asked, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Ev {
    ArrayConstruct(u32, u32, u32, u32),
    Claim,
    Acquire,
    Release60cfc0(u32),
    Release6ce190(u32),
    Alloc(u32, u32),
    Free,
    QueueDelete(u32),
    Begin,
    Room,
    PushNil,
    Post(u32, u32),
    Slot(u32),
    Message(ListenerMessage),
    S6b4bb0,
    S842e70(u32, u32),
    Mark,
    S6d7740,
    Shutdown,
    DestroySend,
    DestroyMember,
    GetPlayer(u32),
    Fill,
    Number(u32),
    Str(u32),
    Bool(bool),
    Callback(u32, u32),
    Drain(u32),
    Dispatch(u32),
    Release5ed390(u32),
    LogLeave(u32),
}

struct Host {
    server: bool,
    claim: u32,
    acquire: u32,
    room: bool,
    alloc_ok: bool,
    s6b4bb0: u32,
    s6d7740: u32,
    ev: Vec<Ev>,
    player: Option<PlayerFlags>,
    drain: Vec<i32>,
    drained: usize,
    /// The Lua stack's value slots as the exe's memory holds them: `top` and `lim` are offsets into `stk`.
    stk: Vec<u8>,
    top: u32,
    lim: u32,
}

impl Host {
    fn new() -> Host {
        Host {
            server: false,
            claim: 0,
            acquire: 0,
            room: false,
            alloc_ok: false,
            s6b4bb0: 0,
            s6d7740: 0,
            ev: Vec::new(),
            player: None,
            drain: Vec::new(),
            drained: 0,
            stk: Vec::new(),
            top: 0,
            lim: 0,
        }
    }

    /// A host whose Lua stack is the spec's `stk` buffer (`top` at `+0x10`, `limit` at `+0x20`).
    fn with_stack(stk: &[u8]) -> Host {
        let mut h = Host::new();
        h.stk = stk.to_vec();
        h.top = 0x10;
        h.lim = 0x20;
        h
    }

    /// The port's events that the exe's recording stubs also saw (the pushes are memory effects, compared through the stack).
    fn stub_events(&self) -> Vec<Ev> {
        self.ev.iter().filter(|e| !matches!(e, Ev::Fill | Ev::Number(_) | Ev::Bool(_))).cloned().collect()
    }
}

impl RosterHost for Host {
    fn array_construct(&mut self, array: u32, size: u32, count: u32, ctor: u32) {
        self.ev.push(Ev::ArrayConstruct(array, size, count, ctor));
    }
    fn claim_id_60cf90(&mut self) -> u32 {
        self.ev.push(Ev::Claim);
        self.claim
    }
    fn acquire_5ed360(&mut self) -> u32 {
        self.ev.push(Ev::Acquire);
        self.acquire
    }
    fn release_60cfc0(&mut self, held: u32) {
        self.ev.push(Ev::Release60cfc0(held));
    }
    fn release_6ce190(&mut self, held: u32) {
        self.ev.push(Ev::Release6ce190(held));
    }
    fn alloc_84ac20(&mut self, size: u32, flag: u32) -> bool {
        self.ev.push(Ev::Alloc(size, flag));
        self.alloc_ok
    }
    fn free_84acd0(&mut self) {
        self.ev.push(Ev::Free);
    }
    fn queue_delete_4f30d0(&mut self, key: u32) {
        self.ev.push(Ev::QueueDelete(key));
    }
    fn is_server(&self) -> bool {
        self.server
    }
    fn call_member_slot(&mut self, vtable_offset: u32) {
        self.ev.push(Ev::Slot(vtable_offset));
    }
    fn call_member_message(&mut self, message: &ListenerMessage) {
        self.ev.push(Ev::Message(*message));
    }
    fn event_begin(&mut self) {
        self.ev.push(Ev::Begin);
    }
    fn lua_room(&mut self) -> bool {
        self.ev.push(Ev::Room);
        self.room
    }
    fn lua_push_nil(&mut self) {
        self.ev.push(Ev::PushNil);
    }
    fn post_5a0cc0(&mut self, hash: u32, table: u32) {
        self.ev.push(Ev::Post(hash, table));
    }
    fn player_6cdaf0(&mut self, index: u32) -> Option<PlayerFlags> {
        self.ev.push(Ev::GetPlayer(index));
        self.player
    }
    fn lua_fill_to_limit(&mut self) {
        self.ev.push(Ev::Fill);
        while self.top < self.lim {
            let at = self.top as usize;
            self.stk[at + 4..at + 8].copy_from_slice(&0u32.to_le_bytes());
            self.top += 8;
        }
        self.top = self.lim;
    }
    fn lua_push_number(&mut self, value: f32) {
        self.ev.push(Ev::Number(value.to_bits()));
        let at = self.top as usize;
        self.stk[at..at + 4].copy_from_slice(&value.to_bits().to_le_bytes());
        self.stk[at + 4..at + 8].copy_from_slice(&3u32.to_le_bytes());
        self.top += 8;
    }
    fn lua_push_string(&mut self, address: u32) {
        self.ev.push(Ev::Str(address));
    }
    fn lua_push_bool(&mut self, value: bool) {
        self.ev.push(Ev::Bool(value));
        let at = self.top as usize;
        self.stk[at + 4..at + 8].copy_from_slice(&1u32.to_le_bytes());
        self.stk[at..at + 4].copy_from_slice(&u32::from(value).to_le_bytes());
        self.top += 8;
    }
    fn call_5a06b0(&mut self, pair: (u32, u32)) {
        self.ev.push(Ev::Callback(pair.0, pair.1));
    }
    fn drain_60ce20(&mut self, handle: u32, _entries: &mut [EventEntry]) -> i32 {
        self.ev.push(Ev::Drain(handle));
        let n = self.drain.get(self.drained).copied().unwrap_or(0);
        self.drained += 1;
        n
    }
    fn dispatch_6b3cf0(&mut self, _entry: &EventEntry, remaining: u32) {
        self.ev.push(Ev::Dispatch(remaining));
    }
    fn release_5ed390(&mut self, held: u32) {
        self.ev.push(Ev::Release5ed390(held));
    }
    fn log_unbound_leave(&mut self, name_address: u32) {
        self.ev.push(Ev::LogLeave(name_address));
    }
}

impl DriverHost for Host {
    fn session_6b4bb0(&mut self) -> u32 {
        self.ev.push(Ev::S6b4bb0);
        self.s6b4bb0
    }
    fn call_842e70(&mut self, a: u32, b: u32) {
        self.ev.push(Ev::S842e70(a, b));
    }
    fn mark_1176347(&mut self) {
        self.ev.push(Ev::Mark);
    }
    fn construct_session_6d7740(&mut self) -> u32 {
        self.ev.push(Ev::S6d7740);
        self.s6d7740
    }
    fn shutdown_6cce70(&mut self) {
        self.ev.push(Ev::Shutdown);
    }
    fn destroy_send_path(&mut self) {
        self.ev.push(Ev::DestroySend);
    }
    fn destroy_member_6d8a80(&mut self) {
        self.ev.push(Ev::DestroyMember);
    }
}

/// The array-construct stub's calls (`stub` index in the spec) as events.
fn array_events(exe: &[support::Call], stub: u32) -> Vec<Ev> {
    exe.iter().filter(|k| k.stub == stub).map(|k| Ev::ArrayConstruct(k.words[0], k.words[1], k.words[2], k.words[3])).collect()
}

/// `0x6CD070`: the roster's static constructor.
#[test]
fn fn_006cd070_roster_construct() {
    let v = load(include_str!("fn_vectors/006cd070.vec"), "0x006cd070");
    for c in rows(&v, 8) {
        let mut r: Roster = block(&c.inputs[0]);
        let mut host = Host::new();
        r.construct(&mut host);
        assert_eq!(word(&c.outputs[0], 0), ROSTER_ADDRESS, "case {}: eax", c.index);
        assert_eq!(r.bytes[..0x34].to_vec(), c.outputs[1], "case {}: the roster's bytes", c.index);
        let exe = calls(&c.outputs[2], &[&[0, 0, 0, 0]]);
        assert_eq!(host.ev, array_events(&exe, 0), "case {}: the array construction", c.index);
        assert_eq!(host.ev.len(), 1);
    }
}

/// `0x6CD0E0`: the six id words cleared.
#[test]
fn fn_006cd0e0_roster_clear_id_words() {
    let v = load(include_str!("fn_vectors/006cd0e0.vec"), "0x006cd0e0");
    for c in rows(&v, 8) {
        let mut r: Roster = block(&c.inputs[0]);
        r.clear_id_words();
        assert_eq!(r.bytes[..0x40].to_vec(), c.outputs[0], "case {}", c.index);
    }
}

/// `0x6CD100`: `+0x18` and `+0x1C` from the two id services.
#[test]
fn fn_006cd100_roster_acquire_ids() {
    let v = load(include_str!("fn_vectors/006cd100.vec"), "0x006cd100");
    for c in rows(&v, 8) {
        let mut r: Roster = block(&c.inputs[0]);
        let mut host = Host::new();
        host.claim = 0xA5A5_0001;
        host.acquire = 0x5A5A_0002;
        r.acquire_ids(&mut host);
        assert_eq!(r.bytes[..0x40].to_vec(), c.outputs[0], "case {}", c.index);
        let exe = calls(&c.outputs[1], &[&[], &[]]);
        let order: Vec<Ev> = exe.iter().map(|k| if k.stub == 0 { Ev::Claim } else { Ev::Acquire }).collect();
        assert_eq!(host.ev, order, "case {}: the calls, in order", c.index);
    }
}

/// `0x6CDD20`: the listener's scalar deleting destructor.
#[test]
fn fn_006cdd20_listener_destruct() {
    let v = load(include_str!("fn_vectors/006cdd20.vec"), "0x006cdd20");
    let mut freed = 0;
    for c in rows(&v, 10) {
        let mut l: Listener = block(&c.inputs[0]);
        let flags = word(&c.inputs[1], 0);
        let mut host = Host::new();
        l.destruct(flags, &mut host);
        assert_eq!(l.bytes.to_vec(), c.outputs[0], "case {}", c.index);
        let exe = calls(&c.outputs[1], &[&[0]]);
        assert_eq!(host.ev.len(), exe.len(), "case {}: the free", c.index);
        freed += exe.len();
    }
    assert!(freed > 0);
}

/// `0x6CDD70`: the member holder's open.
#[test]
fn fn_006cdd70_member_holder_open() {
    let v = load(include_str!("fn_vectors/006cdd70.vec"), "0x006cdd70");
    for c in rows(&v, 1) {
        let mut m: MemberHolder = block(&c.inputs[0]);
        let mut host = Host::new();
        host.claim = 0xC3C3_0003;
        m.open(&mut host);
        assert_eq!(m.bytes.to_vec(), c.outputs[0], "case {}", c.index);
        let exe = calls(&c.outputs[1], &[&[0], &[0], &[]]);
        let order: Vec<Ev> = exe.iter().map(|k| if k.stub == 0 { Ev::Slot(4) } else { Ev::Claim }).collect();
        assert_eq!(host.ev, order, "case {}: the calls, in order", c.index);
    }
}

/// `0x6CDD90`: the member holder's close.
#[test]
fn fn_006cdd90_member_holder_close() {
    let v = load(include_str!("fn_vectors/006cdd90.vec"), "0x006cdd90");
    for c in rows(&v, 8) {
        let mut m: MemberHolder = block(&c.inputs[0]);
        let mut host = Host::new();
        m.close(&mut host);
        assert_eq!(m.bytes.to_vec(), c.outputs[0], "case {}", c.index);
        let exe = calls(&c.outputs[1], &[&[0], &[0], &[4]]);
        let order: Vec<Ev> = exe
            .iter()
            .map(|k| match k.stub {
                2 => Ev::Release60cfc0(word(&k.bytes[0], 0)),
                _ => Ev::Slot(8),
            })
            .collect();
        assert_eq!(host.ev, order, "case {}: the calls, in order", c.index);
        assert_eq!(host.ev[0], Ev::Release60cfc0(word(&c.inputs[0], 0x58)), "case {}: the id released", c.index);
    }
}

/// `0x6CDDD0`: the listener message.
#[test]
fn fn_006cddd0_send_listener_message() {
    let v = load(include_str!("fn_vectors/006cddd0.vec"), "0x006cddd0");
    let (mut sent, mut quiet) = (0, 0);
    for c in rows(&v, 11) {
        let mut host = Host::new();
        host.server = c.inputs[4][0] != 0;
        send_listener_message(&mut host, word(&c.inputs[0], 0), word(&c.inputs[1], 0), c.inputs[3][0]);
        let exe = calls(&c.outputs[0], &[&[0, 0x1C]]);
        let want: Vec<Ev> = exe
            .iter()
            .map(|k| {
                let m = &k.bytes[1];
                Ev::Message(ListenerMessage { word10: word(m, 0x10), word14: word(m, 0x14), low2: m[0x18] & 3 })
            })
            .collect();
        assert_eq!(host.ev, want, "case {}: the message", c.index);
        if want.is_empty() {
            quiet += 1;
        } else {
            sent += 1;
        }
    }
    assert!(sent > 0 && quiet > 0);
}

fn table_from(b: &[u8]) -> EntityTable {
    assert_eq!(b.len(), ENTITY_TABLE_SIZE);
    block(b)
}

/// `0x6CDE90`: the net entity table's initialise.
#[test]
fn fn_006cde90_entity_table_init() {
    let v = load(include_str!("fn_vectors/006cde90.vec"), "0x006cde90");
    for c in rows(&v, 2) {
        let mut t = table_from(&c.inputs[0]);
        t.init();
        assert_eq!(t.bytes.to_vec(), c.outputs[1], "case {}", c.index);
        assert_ne!(word(&c.outputs[0], 0), 0, "case {}: eax is the table", c.index);
    }
}

/// `0x6CDEE0`: the net entity table's clear.
#[test]
fn fn_006cdee0_entity_table_clear() {
    let v = load(include_str!("fn_vectors/006cdee0.vec"), "0x006cdee0");
    for c in rows(&v, 2) {
        let mut t = table_from(&c.inputs[0]);
        t.clear();
        assert_eq!(t.bytes.to_vec(), c.outputs[0], "case {}", c.index);
    }
}

fn holder(b: &[u8], table: Option<Box<EntityTable>>) -> EntityTableHolder {
    EntityTableHolder { word14: word(b, 0x14), byte18: b[0x18], table }
}

/// `0x6CDF60`: the holder allocates its table (the allocator answers a block).
#[test]
fn fn_006cdf60_holder_allocate_ok() {
    let v = load(include_str!("fn_vectors/006cdf60_ok.vec"), "0x006cdf60");
    for c in rows(&v, 5) {
        let mut h = holder(&c.inputs[0], None);
        let mut host = Host::new();
        host.alloc_ok = true;
        h.allocate(&mut host);
        assert_eq!(host.ev, vec![Ev::Alloc(0x17008, 1)], "case {}", c.index);
        let out = &c.outputs[0];
        assert_eq!(out[..0x1C].to_vec(), c.inputs[0][..0x1C].to_vec(), "case {}: the words before +0x1C", c.index);
        assert_eq!(out[0x20..].to_vec(), c.inputs[0][0x20..].to_vec(), "case {}: the words after +0x1C", c.index);
        assert_ne!(word(out, 0x1C), 0, "case {}: the exe keeps a block", c.index);
        let t = h.table.as_ref().expect("the port keeps a table");
        assert!(t.bytes.iter().all(|b| *b == 0), "case {}: the allocator's block is zero and is initialised to zero", c.index);
        assert_eq!((h.word14, h.byte18), (word(&c.inputs[0], 0x14), c.inputs[0][0x18]), "case {}", c.index);
    }
}

/// `0x6CDF60`: the allocator answers nothing.
#[test]
fn fn_006cdf60_holder_allocate_fail() {
    let v = load(include_str!("fn_vectors/006cdf60_fail.vec"), "0x006cdf60");
    for c in rows(&v, 5) {
        let mut h = holder(&c.inputs[0], Some(Box::new(EntityTable::zeroed())));
        let mut host = Host::new();
        h.allocate(&mut host);
        assert!(h.table.is_none(), "case {}", c.index);
        let out = &c.outputs[0];
        assert_eq!(word(out, 0x1C), 0, "case {}: +0x1C", c.index);
        assert_eq!(out[..0x1C].to_vec(), c.inputs[0][..0x1C].to_vec(), "case {}", c.index);
        assert_eq!(out[0x20..].to_vec(), c.inputs[0][0x20..].to_vec(), "case {}", c.index);
        let exe = calls(&c.outputs[1], &[&[0, 0]]);
        assert_eq!(exe.len(), 1);
        assert_eq!((exe[0].words[0], exe[0].words[1]), (0x17008, 1), "case {}: the request", c.index);
        assert_eq!(host.ev, vec![Ev::Alloc(0x17008, 1)], "case {}", c.index);
    }
}

/// `0x6CDFA0`: the holder frees a table (cleared first).
#[test]
fn fn_006cdfa0_holder_free_table() {
    let v = load(include_str!("fn_vectors/006cdfa0_table.vec"), "0x006cdfa0");
    for c in rows(&v, 2) {
        let mut want = table_from(&c.inputs[1]);
        want.clear();
        assert_eq!(want.bytes.to_vec(), c.outputs[1], "case {}: the exe cleared the table before freeing it", c.index);
        let mut h = holder(&c.inputs[0], Some(Box::new(table_from(&c.inputs[1]))));
        let mut host = Host::new();
        h.free(&mut host);
        assert!(h.table.is_none() && h.word14 == 0 && h.byte18 == 0, "case {}", c.index);
        let out = &c.outputs[0];
        assert_eq!(out[0x14..0x18].to_vec(), vec![0; 4]);
        assert_eq!(out[0x18], 0);
        assert_eq!(out[0x1C..0x20].to_vec(), vec![0; 4]);
        assert_eq!(out[..0x14].to_vec(), c.inputs[0][..0x14].to_vec(), "case {}", c.index);
        assert_eq!(out[0x19..0x1C].to_vec(), c.inputs[0][0x19..0x1C].to_vec(), "case {}", c.index);
        assert_eq!(host.ev, vec![Ev::Free], "case {}", c.index);
        assert_eq!(calls(&c.outputs[2], &[&[0]]).len(), 1, "case {}: the exe frees once", c.index);
    }
}

/// `0x6CDFA0`: no table.
#[test]
fn fn_006cdfa0_holder_free_none() {
    let v = load(include_str!("fn_vectors/006cdfa0_none.vec"), "0x006cdfa0");
    for c in rows(&v, 5) {
        let mut h = holder(&c.inputs[0], None);
        let mut host = Host::new();
        h.free(&mut host);
        assert!(host.ev.is_empty(), "case {}", c.index);
        let out = &c.outputs[0];
        assert_eq!((word(out, 0x14), out[0x18], word(out, 0x1C)), (h.word14, h.byte18, 0), "case {}", c.index);
        assert_eq!(calls(&c.outputs[1], &[&[0]]).len(), 0, "case {}: no call", c.index);
    }
}

/// `0x6CDFF0`: the holder releases `+0x14` and clears the table.
#[test]
fn fn_006cdff0_holder_release() {
    let v = load(include_str!("fn_vectors/006cdff0.vec"), "0x006cdff0");
    for c in rows(&v, 2) {
        let mut h = holder(&c.inputs[0], Some(Box::new(table_from(&c.inputs[1]))));
        let mut host = Host::new();
        h.release(&mut host);
        let exe = calls(&c.outputs[2], &[&[4]]);
        assert_eq!(host.ev, vec![Ev::Release6ce190(word(&exe[0].bytes[0], 0))], "case {}", c.index);
        assert_eq!(host.ev[0], Ev::Release6ce190(word(&c.inputs[0], 0x14)), "case {}", c.index);
        assert_eq!(h.word14, 0);
        let out = &c.outputs[0];
        assert_eq!(word(out, 0x14), 0, "case {}", c.index);
        assert_eq!(out[..0x14].to_vec(), c.inputs[0][..0x14].to_vec(), "case {}", c.index);
        assert_eq!(out[0x18..].to_vec(), c.inputs[0][0x18..].to_vec(), "case {}: the pointer at +0x1C is kept", c.index);
        assert_eq!(h.table.as_ref().expect("table").bytes.to_vec(), c.outputs[1], "case {}: the cleared table", c.index);
    }
}

/// `0x6CE150`: claim the lowest clear bit of the low 16 bits.
#[test]
fn fn_006ce150_claim_bit16() {
    let v = load(include_str!("fn_vectors/006ce150.vec"), "0x006ce150");
    let (mut free, mut full) = (0, 0);
    for c in rows(&v, 24) {
        let mut set = word(&c.inputs[0], 0);
        let r = claim_bit16(&mut set);
        assert_eq!(r as u32, word(&c.outputs[0], 0), "case {}: eax", c.index);
        assert_eq!(set, word(&c.outputs[1], 0), "case {}: the set", c.index);
        if r == 0 {
            full += 1;
        } else {
            free += 1;
        }
    }
    assert!(free > 0 && full > 0);
}

/// `0x6CE270`, `0x6CE2A0`, `0x6CE370`: the state block clears.
#[test]
fn fn_006ce270_state_block_clear_all() {
    let v = load(include_str!("fn_vectors/006ce270.vec"), "0x006ce270");
    for c in rows(&v, 6) {
        let mut b: StateBlock = block(&c.inputs[0]);
        b.clear_all();
        assert_eq!(b.bytes.to_vec(), c.outputs[0], "case {}", c.index);
    }
}

#[test]
fn fn_006ce2a0_state_block_clear_words() {
    let v = load(include_str!("fn_vectors/006ce2a0.vec"), "0x006ce2a0");
    for c in rows(&v, 6) {
        let mut b: StateBlock = block(&c.inputs[0]);
        b.clear_words();
        assert_eq!(b.bytes.to_vec(), c.outputs[0], "case {}", c.index);
    }
}

#[test]
fn fn_006ce370_state_block_clear_table() {
    let v = load(include_str!("fn_vectors/006ce370.vec"), "0x006ce370");
    for c in rows(&v, 6) {
        let mut b: StateBlock = block(&c.inputs[0]);
        b.clear_table();
        assert_eq!(b.bytes.to_vec(), c.outputs[0], "case {}", c.index);
    }
}

/// `0x6CE2C0`: the state block's init.
#[test]
fn fn_006ce2c0_state_block_init() {
    let v = load(include_str!("fn_vectors/006ce2c0.vec"), "0x006ce2c0");
    for c in rows(&v, 6) {
        let mut b: StateBlock = block(&c.inputs[0]);
        let mut host = Host::new();
        host.claim = 0x3C3C_0007;
        b.init(&mut host);
        assert_eq!(b.bytes.to_vec(), c.outputs[0], "case {}", c.index);
        assert_eq!(host.ev, vec![Ev::Claim], "case {}", c.index);
        assert_eq!(calls(&c.outputs[1], &[&[]]).len(), 1);
    }
}

/// `0x6CE300`: the state block's release.
#[test]
fn fn_006ce300_state_block_release() {
    let v = load(include_str!("fn_vectors/006ce300.vec"), "0x006ce300");
    let (mut with_key, mut without) = (0, 0);
    for c in rows(&v, 17) {
        let mut b: StateBlock = block(&c.inputs[0]);
        let mut host = Host::new();
        b.release(&mut host);
        assert_eq!(b.bytes.to_vec(), c.outputs[0], "case {}", c.index);
        let exe = calls(&c.outputs[1], &[&[8], &[4]]);
        let want: Vec<Ev> = exe
            .iter()
            .map(|k| {
                if k.stub == 0 {
                    assert_eq!(k.bytes[0][4..].to_vec(), vec![0; 4], "the record's bytes after the key are zero");
                    Ev::QueueDelete(word(&k.bytes[0], 0))
                } else {
                    Ev::Release60cfc0(word(&k.bytes[0], 0))
                }
            })
            .collect();
        assert_eq!(host.ev, want, "case {}: the calls, in order", c.index);
        if word(&c.inputs[0], 0x18) != 0 {
            with_key += 1;
        } else {
            without += 1;
        }
    }
    assert!(with_key > 0 && without > 0);
}

fn post_slot_variant(text: &str, room: bool) {
    let v = load(text, "0x006ce3a0");
    let (mut posted, mut quiet, mut pushed) = (0, 0, 0);
    for c in rows(&v, 11) {
        let mut host = Host::new();
        host.server = c.inputs[1][0] != 0;
        host.room = room;
        post_slot_event(&mut host, word(&c.inputs[0], 0x40) as i32);
        let exe = calls(&c.outputs[0], &[&[4], &[0, 0], &[0, 0, 4, 0, 0, 0]]);
        let mut want = Vec::new();
        for k in &exe {
            match k.stub {
                0 => want.push(Ev::Begin),
                1 => want.push(Ev::Room),
                _ => {
                    // The exe pushes a nil exactly when the room stub answered non-zero: the Lua stack shows it.
                    want.push(Ev::Post(k.words[0], k.words[1]));
                }
            }
        }
        // The exe's push sits between the room test and the post.
        let top_in = word(&c.inputs[4], 8);
        let top_out = word(&c.outputs[1], 8);
        let pushed_exe = top_out == top_in.wrapping_add(8);
        if pushed_exe {
            let at = want.iter().position(|e| *e == Ev::Room).map(|i| i + 1).expect("room precedes the push");
            want.insert(at, Ev::PushNil);
            assert_eq!(c.outputs[2][0x14..0x18].to_vec(), vec![0; 4], "case {}: the nil's type word", c.index);
            pushed += 1;
        } else {
            assert_eq!(top_out, top_in, "case {}: the top is left", c.index);
            assert_eq!(c.outputs[2].to_vec(), c.inputs[5].to_vec(), "case {}: the Lua stack is left", c.index);
        }
        assert_eq!(host.ev, want, "case {}: the calls, in order", c.index);
        if want.is_empty() {
            quiet += 1;
        } else {
            posted += 1;
        }
    }
    assert!(posted > 0 && quiet > 0);
    assert_eq!(pushed > 0, room);
}

/// `0x6CE3A0`: the slot event post, the Lua stack with room.
#[test]
fn fn_006ce3a0_post_slot_event_room() {
    post_slot_variant(include_str!("fn_vectors/006ce3a0_room.vec"), true);
}

/// `0x6CE3A0`: the Lua stack full.
#[test]
fn fn_006ce3a0_post_slot_event_noroom() {
    post_slot_variant(include_str!("fn_vectors/006ce3a0_noroom.vec"), false);
}

/// `0x6CE9A0`: the 31-slot table's constructor.
#[test]
fn fn_006ce9a0_slot_table31_construct() {
    let v = load(include_str!("fn_vectors/006ce9a0.vec"), "0x006ce9a0");
    for c in rows(&v, 7) {
        let mut t: SlotTable31 = block(&c.inputs[1]);
        let mut host = Host::new();
        t.construct(SLOT_TABLES_ADDRESS, &mut host);
        assert_eq!(t.bytes.to_vec(), c.outputs[1], "case {}", c.index);
        assert_eq!(word(&c.outputs[0], 0), SLOT_TABLES_ADDRESS, "case {}: eax", c.index);
        let exe = calls(&c.outputs[2], &[&[0, 0, 0, 0]]);
        assert_eq!(host.ev, array_events(&exe, 0), "case {}", c.index);
    }
}

/// `0x6CE9D0`: the 31-slot table's reset.
#[test]
fn fn_006ce9d0_slot_table31_reset() {
    let v = load(include_str!("fn_vectors/006ce9d0.vec"), "0x006ce9d0");
    for c in rows(&v, 8) {
        let mut t: SlotTable31 = block(&c.inputs[0]);
        t.reset();
        assert_eq!(t.bytes.to_vec(), c.outputs[0], "case {}", c.index);
    }
}

/// `0x6CEA10`: the slot pair's reset.
#[test]
fn fn_006cea10_slot_pair_reset() {
    let v = load(include_str!("fn_vectors/006cea10.vec"), "0x006cea10");
    for c in rows(&v, 8) {
        let mut t: SlotPair = block(&c.inputs[0]);
        t.reset();
        assert_eq!(t.bytes.to_vec(), c.outputs[0], "case {}", c.index);
    }
}

/// `0x6CEB30`: the slot constructor.
#[test]
fn fn_006ceb30_slot_construct() {
    let v = load(include_str!("fn_vectors/006ceb30.vec"), "0x006ceb30");
    for c in rows(&v, 8) {
        let mut t: Slot = block(&c.inputs[0]);
        t.construct();
        assert_eq!(t.bytes.to_vec(), c.outputs[0], "case {}", c.index);
    }
}

/// `0x6CEBA0`: the driver tail clear.
#[test]
fn fn_006ceba0_driver_tail_clear() {
    let v = load(include_str!("fn_vectors/006ceba0.vec"), "0x006ceba0");
    for c in rows(&v, 8) {
        let mut t: Block<0x2A> = block(&c.inputs[0]);
        clear_driver_tail(&mut t);
        assert_eq!(t.bytes.to_vec(), c.outputs[0], "case {}", c.index);
    }
}

/// `0x6CEA60`: the session driver's static constructor.
#[test]
fn fn_006cea60_session_driver_construct() {
    let v = load(include_str!("fn_vectors/006cea60.vec"), "0x006cea60");
    for c in rows(&v, 8) {
        let mut d: SessionDriver = block(&c.inputs[0]);
        let mut host = Host::new();
        d.construct(&mut host);
        assert_eq!(word(&c.outputs[0], 0), DRIVER_ADDRESS, "case {}: eax", c.index);
        assert_eq!(d.bytes.to_vec(), c.outputs[1], "case {}", c.index);
        let exe = calls(&c.outputs[2], &[&[0, 0, 0, 0]]);
        assert_eq!(host.ev, array_events(&exe, 0), "case {}", c.index);
    }
}

/// `0x6CEB10`: the 62-slot table's constructor.
#[test]
fn fn_006ceb10_slot_table62_construct() {
    let v = load(include_str!("fn_vectors/006ceb10.vec"), "0x006ceb10");
    for c in rows(&v, 1) {
        let mut host = Host::new();
        construct_slot_table(&mut host, SLOT_TABLES_ADDRESS);
        assert_eq!(word(&c.outputs[0], 0), SLOT_TABLES_ADDRESS, "case {}: eax", c.index);
        let exe = calls(&c.outputs[1], &[&[0, 0, 0, 0]]);
        assert_eq!(host.ev, array_events(&exe, 0), "case {}", c.index);
    }
}

fn init_variant(text: &str, alloc_ok: bool, stubs: &[&[usize]]) {
    let v = load(text, "0x006cebc0");
    let (mut made, mut none_alloc, mut skipped, mut text_written) = (0, 0, 0, 0);
    for c in rows(&v, 9) {
        let mut d: SessionDriver = block(&c.inputs[0]);
        let mut cfg: NetConfig = block(&c.inputs[1]);
        assert_eq!(cfg.bytes.len(), NET_CONFIG_SIZE);
        let first = cfg.u32_at(0);
        let b0c = cfg.u8_at(0xC);
        let mut host = Host::new();
        host.alloc_ok = alloc_ok;
        host.s6b4bb0 = 0x6B4B_0001;
        host.claim = 0x60CF_0002;
        host.s6d7740 = 0x6D77_0003;
        d.init(&mut cfg, &mut host);
        assert_eq!(d.bytes.to_vec(), c.outputs[0], "case {}: the driver", c.index);
        assert_eq!(cfg.bytes.to_vec(), c.outputs[1], "case {}: the configuration", c.index);
        assert_eq!(c.outputs[2][0], 1, "case {}: [0x1176347]", c.index);
        let exe = calls(&c.outputs[3], stubs);
        let want: Vec<Ev> = exe
            .iter()
            .map(|k| match k.stub {
                0 => Ev::S6b4bb0,
                1 => Ev::Claim,
                2 => Ev::S842e70(k.words[0], k.words[1]),
                3 => Ev::S6d7740,
                _ => Ev::Alloc(k.words[0], k.words[1]),
            })
            .collect();
        // The byte `[0x1176347]` = 1 is a store, not a call: the port's mark comes after 0x60CF90 and before 0x842E70.
        assert_eq!(host.ev.iter().position(|e| *e == Ev::Mark), Some(2), "case {}: the mark's place", c.index);
        // With the allocator answering a block the exe's `0x84AC20` is the harness's bump allocator, not a recording stub: the
        // allocation shows as the call's effect (`+0x24` from `0x6D7740`), not in the stub calls.
        let calls_only: Vec<Ev> = host.ev.iter().filter(|e| **e != Ev::Mark && !(alloc_ok && matches!(e, Ev::Alloc(..)))).cloned().collect();
        assert_eq!(calls_only, want, "case {}: the calls, in order", c.index);
        assert_eq!(host.ev.contains(&Ev::Alloc(0x5EC8, 1)), first != 0, "case {}: the allocation", c.index);
        if first == 0 {
            skipped += 1;
            assert_eq!(word(&c.outputs[0], 0x24), word(&c.inputs[0], 0x24), "case {}: +0x24 is left", c.index);
        } else if alloc_ok {
            made += 1;
        } else {
            none_alloc += 1;
            assert_eq!(word(&c.outputs[0], 0x24), 0);
        }
        if b0c == 0 {
            text_written += 1;
            assert_eq!(&cfg.bytes[0xC..0x14], b"hostname");
        }
    }
    assert!(skipped > 0 && text_written > 0);
    assert_eq!(made > 0, alloc_ok);
    assert_eq!(none_alloc > 0, !alloc_ok);
}

/// `0x6CEBC0`: the session driver's init, the allocator answering a block.
#[test]
fn fn_006cebc0_session_driver_init_ok() {
    init_variant(include_str!("fn_vectors/006cebc0_ok.vec"), true, &[&[], &[], &[0, 0], &[0]]);
}

/// `0x6CEBC0`: the allocator answering nothing.
#[test]
fn fn_006cebc0_session_driver_init_fail() {
    init_variant(include_str!("fn_vectors/006cebc0_fail.vec"), false, &[&[], &[], &[0, 0], &[0], &[0, 0]]);
}

fn object_variant(text: &str, function: &str, full: bool, send_path: bool) {
    let v = load(text, function);
    for c in rows(&v, 4) {
        assert_eq!(word(&c.inputs[1], 0x5EC4) != 0, send_path, "case {}: the file's side of the +0x5EC4 test", c.index);
        let mut o = SessionObject::zeroed();
        o.bytes.copy_from_slice(&c.inputs[1]);
        let mut host = Host::new();
        if full {
            o.destruct(0x0160_0000, &mut host);
        } else {
            o.destruct_base(0x0160_0000, &mut host);
        }
        // The pointer at +0x5EC4 is the emulator's address of the send object: the exe leaves it or clears it.
        let exe = calls(&c.outputs[1], &[&[0], &[0], &[0, 0]]);
        let mut want: Vec<Ev> = Vec::new();
        for k in &exe {
            want.push(match k.stub {
                0 => Ev::Shutdown,
                1 => Ev::DestroyMember,
                _ => Ev::DestroySend,
            });
        }
        assert_eq!(host.ev, want, "case {}: the calls, in order", c.index);
        let sent = word(&c.inputs[1], 0x5EC4) != 0;
        if full {
            assert_eq!(host.ev.contains(&Ev::DestroySend), sent, "case {}: the send object is destroyed when set", c.index);
            assert_eq!(word(&c.outputs[0], 0x5EC4), 0, "case {}: +0x5EC4 cleared", c.index);
        }
        let mut got = o.bytes.to_vec();
        if !full {
            // The base destructor leaves +0x5EC4 alone.
            assert_eq!(word(&c.outputs[0], 0x5EC4), word(&c.inputs[1], 0x5EC4));
        }
        got.truncate(0x5EC8);
        assert_eq!(got, c.outputs[0], "case {}: the object's bytes", c.index);
    }
}

/// `0x6D77E0`: the session object's destructor, `+0x5EC4` set.
#[test]
fn fn_006d77e0_session_object_destruct() {
    object_variant(include_str!("fn_vectors/006d77e0.vec"), "0x006d77e0", true, true);
}

/// `0x6D77E0` with `+0x5EC4` = 0: no send path object to destroy.
#[test]
fn fn_006d77e0_nosend_session_object_destruct() {
    object_variant(include_str!("fn_vectors/006d77e0_nosend.vec"), "0x006d77e0", true, false);
}

/// `0x6D7DA0`: the base destructor.
#[test]
fn fn_006d7da0_session_object_destruct_base() {
    object_variant(include_str!("fn_vectors/006d7da0.vec"), "0x006d7da0", false, true);
}

fn player_from(rec: &[u8]) -> Option<PlayerFlags> {
    Some(PlayerFlags { joined: word(rec, 0x30) != 0xFFFF_FFFF, local: rec[0x58] == 0 })
}

/// `0x6CD6D0` in one variant of the stubs: `with_player` says whether `0x6CDAF0` answered the record, `room` what `0x85D5D0` answered.
fn notify_variant(text: &str, with_player: bool, room: bool) {
    let v = load(text, "0x006cd6d0");
    let (mut called, mut skipped, mut pushed) = (0, 0, 0);
    for c in rows(&v, 14) {
        let mut r: Roster = block(&c.inputs[0]);
        let mut host = Host::with_stack(&c.inputs[4]);
        host.room = room;
        host.player = if with_player { player_from(&c.inputs[5]) } else { None };
        r.notify_players(&mut host);
        assert_eq!(r.bytes.to_vec(), c.outputs[0], "case {}: the roster", c.index);
        assert_eq!(host.stk, c.outputs[2], "case {}: the Lua stack", c.index);
        let top_in = word(&c.inputs[3], 8);
        assert_eq!(word(&c.outputs[1], 8).wrapping_sub(top_in), host.top - 0x10, "case {}: the top", c.index);
        assert_eq!(word(&c.outputs[1], 0xC), word(&c.inputs[3], 0xC), "case {}: the limit", c.index);
        let exe = calls(&c.outputs[3], &[&[0], &[0, 0], &[0], &[0, 4, 8, 0, 0]]);
        let want: Vec<Ev> = exe
            .iter()
            .map(|k| match k.stub {
                0 => Ev::GetPlayer(k.words[0]),
                1 => Ev::Room,
                2 => Ev::Str(k.words[0]),
                _ => Ev::Callback(word(&k.bytes[2], 0), word(&k.bytes[2], 4)),
            })
            .collect();
        assert_eq!(host.stub_events(), want, "case {}: the calls, in order", c.index);
        if want.iter().any(|e| matches!(e, Ev::Callback(..))) {
            called += 1;
        } else {
            skipped += 1;
        }
        if host.ev.iter().any(|e| matches!(e, Ev::Number(_))) {
            pushed += 1;
        }
        assert!(host.ev.iter().all(|e| !matches!(e, Ev::Str(a) if *a != PLAYER_STRING_ADDRESS)));
    }
    assert!(skipped > 0);
    assert_eq!(called > 0, with_player);
    assert_eq!(pushed > 0, with_player && room);
}

/// `0x6CD6D0`: no player record.
#[test]
fn fn_006cd6d0_notify_players_no_player() {
    notify_variant(include_str!("fn_vectors/006cd6d0_null.vec"), false, true);
}

/// `0x6CD6D0`: players, the Lua stack with room.
#[test]
fn fn_006cd6d0_notify_players_room() {
    notify_variant(include_str!("fn_vectors/006cd6d0_room.vec"), true, true);
}

/// `0x6CD6D0`: players, the Lua stack without room.
#[test]
fn fn_006cd6d0_notify_players_noroom() {
    notify_variant(include_str!("fn_vectors/006cd6d0_noroom.vec"), true, false);
}

fn leave_variant(text: &str, room: bool) {
    let v = load(text, "0x006cd590");
    let (mut called, mut quiet, mut zeroed_rec) = (0, 0, 0);
    for c in rows(&v, 14) {
        let mut r: Roster = block(&c.inputs[2]);
        let mut pos: PlayerPositions = block(&c.inputs[9]);
        let mut host = Host::with_stack(&c.inputs[8]);
        host.room = room;
        let exe = calls(&c.outputs[4], &[&[4], &[0, 0], &[0], &[0, 4, 8, 0, 0]]);
        let name = exe.iter().find(|k| k.stub == 2).map(|k| k.words[0]).unwrap_or(0x1234);
        let p = &c.inputs[1];
        r.leave_player(&mut pos, word(&c.inputs[3], 0) != 0, name, word(p, 0x40) as i32, p[0x44] != 0, &mut host);
        assert_eq!(r.bytes.to_vec(), c.outputs[0], "case {}: the roster", c.index);
        assert_eq!(pos.bytes.to_vec(), c.outputs[1], "case {}: the positions", c.index);
        assert_eq!(host.stk, c.outputs[3], "case {}: the Lua stack", c.index);
        assert_eq!(word(&c.outputs[2], 8).wrapping_sub(word(&c.inputs[7], 8)), host.top - 0x10, "case {}: the top", c.index);
        let want: Vec<Ev> = exe
            .iter()
            .map(|k| match k.stub {
                0 => Ev::Begin,
                1 => Ev::Room,
                2 => Ev::Str(k.words[0]),
                _ => Ev::Callback(word(&k.bytes[2], 0), word(&k.bytes[2], 4)),
            })
            .collect();
        assert_eq!(host.stub_events(), want, "case {}: the calls, in order", c.index);
        if want.is_empty() {
            quiet += 1;
        } else {
            called += 1;
        }
        if r.u8_at(0x10) == 0 && word(p, 0x40) < 2 && c.inputs[2][0x34 + 0x4C * word(p, 0x40) as usize] != 0 {
            zeroed_rec += 1;
        }
    }
    assert!(called > 0 && quiet > 0, "called {called} quiet {quiet}");
    assert!(zeroed_rec > 0, "a record byte was cleared in {zeroed_rec} rows");
}

/// `0x6CD590`: a player leaves, the Lua stack with room (the network flag set; the branch with it clear is not run).
#[test]
fn fn_006cd590_leave_player_room() {
    leave_variant(include_str!("fn_vectors/006cd590_room.vec"), true);
}

/// `0x6CD590`: the Lua stack without room.
#[test]
fn fn_006cd590_leave_player_noroom() {
    leave_variant(include_str!("fn_vectors/006cd590_noroom.vec"), false);
}

fn teardown_variant(text: &str, drain: &[i32]) {
    let v = load(text, "0x006cd120");
    for c in rows(&v, 6) {
        let mut r: Roster = block(&c.inputs[0]);
        let mut host = Host::new();
        host.drain = drain.to_vec();
        r.teardown(&mut host);
        assert_eq!(r.bytes.to_vec(), c.outputs[0], "case {}: the roster", c.index);
        let exe = calls(&c.outputs[1], &[&[0, 0, 0], &[0, 0, 0], &[4], &[4], &[0]]);
        let want: Vec<Ev> = exe
            .iter()
            .map(|k| match k.stub {
                0 => Ev::Drain(k.words[2]),
                1 => Ev::Dispatch(k.words[2]),
                2 => Ev::Release60cfc0(word(&k.bytes[0], 0)),
                3 => Ev::Release5ed390(word(&k.bytes[0], 0)),
                _ => Ev::GetPlayer(k.words[0]),
            })
            .collect();
        assert_eq!(host.ev, want, "case {}: the calls, in order", c.index);
    }
}

/// `0x6CD120`: nothing to drain.
#[test]
fn fn_006cd120_teardown_nothing() {
    teardown_variant(include_str!("fn_vectors/006cd120_zero.vec"), &[0]);
}

/// `0x6CD120`: one drain of three entries.
#[test]
fn fn_006cd120_teardown_three() {
    teardown_variant(include_str!("fn_vectors/006cd120_n3.vec"), &[3, 0]);
}

/// `0x6CD120`: a negative count, then two entries.
#[test]
fn fn_006cd120_teardown_negative() {
    teardown_variant(include_str!("fn_vectors/006cd120_neg.vec"), &[-1, 2, 0]);
}

/// `0x6CD060`: the roster record's constructor.
#[test]
fn fn_006cd060_roster_record_construct() {
    let v = load(include_str!("fn_vectors/006cd060.vec"), "0x006cd060");
    for c in rows(&v, 6) {
        let mut r: RosterRecord = block(&c.inputs[0]);
        r.construct();
        assert_eq!(r.bytes.to_vec(), c.outputs[1], "case {}", c.index);
        assert_ne!(word(&c.outputs[0], 0), 0, "case {}: eax is the record", c.index);
    }
}
