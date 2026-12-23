//! The support-character messages (`0x6CE410`, `0x6CE690`), the release of a claimed bit (`0x248E030`) and the parts of
//! the roster's teardown and leave (`0x6CD120`, `0x6CD590`) that move entry bytes and the unbound-leave text, and the
//! player-pose functions with their two packers (`0x6D2DD0`, `0x6D30F0`), against the exe's own bytes: each test reads the vectors file `mercs2_probe fn-vectors` wrote for its spec
//! (`tests/fn_vectors/<va>[_variant].yaml` -> `.vec`), feeds the same inputs to the port's own item and compares every
//! captured output and every call the exe made.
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
        // A record is at least its stub index and return address: a larger count is not this output's.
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
}

use mercs2_net::game_session::{
    pack_fraction_byte, pack_position, pack_velocity, pose_defaults, pose_for_handle, pose_from_handle, pose_position_pack,
    pose_reset, pose_velocity_pack, ActorMotion, ActorState, PackRange, PoseActorHost, PoseHost, PosePackers, PoseRecord,
    PoseSeatHost, PoseSource, SeatRow,
};
use mercs2_net::roster::{
    receive_support_message, release_bit16, send_support_message, Bit16Host, Block, EventEntry, ListenerMessage, PlayerFlags,
    PlayerPositions, Roster, RosterHost, ScriptTable, SupportHost, SupportMessage, SupportPlayer, SupportRequest,
    SUPPORT_MESSAGE_SIZE, SUPPORT_POOL_FIRST, SUPPORT_POOL_SECOND, UNBOUND_LEAVE_FORMAT_ADDRESS,
};
use support::{calls, load, rows, word};

/// What the port asked its host, one value per exe call that the vectors record.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Ev {
    Ref(u32),
    Ref2(u32),
    Push(u32, Vec<u8>),
    Begin,
    Table(u32),
    SetBool(u32, bool),
    Post(u32, u32, u32),
    /// The table's registry reference handed to the release.
    Release(i32),
    Target(u32),
    Value(u32),
    Nil,
    Float(u32),
    Delete(u32, u8),
    Spawn([u32; 3]),
}

/// The answers a case gives the support functions, and what the port asked.
#[derive(Default)]
struct SupportAnswers {
    /// `0x6FC4A0`: two `(handle, parent)` links.
    links: [(u32, u32); 2],
    unlisted: u32,
    local: i32,
    player: Option<SupportPlayer>,
    row1: Option<u32>,
    row2: Option<u32>,
    position: Option<[f32; 3]>,
    refs: [u32; 2],
    ref2: u32,
    record: Option<i32>,
    table: (bool, i32),
    parents_asked: u32,
    refs_given: usize,
    /// The words the replaced callees log: the slot index, the two pool keys, the object asked for a position, the record id.
    log_index: u32,
    log_key1: u32,
    log_key2: u32,
    log_object: u32,
    log_id: u32,
    ev: Vec<Ev>,
}

impl SupportHost for SupportAnswers {
    fn parent_6fc4a0(&mut self, object: u32) -> u32 {
        self.parents_asked += 1;
        assert!(self.parents_asked < 16, "the case's parent links form a loop");
        self.links.iter().find(|(from, _)| *from == object).map_or(0, |(_, to)| *to)
    }
    fn listed_6b2e80(&mut self, object: u32) -> i32 {
        if object == self.unlisted {
            -1
        } else {
            0
        }
    }
    fn net_ref_56a680(&mut self, object: u32) -> u32 {
        self.ev.push(Ev::Ref(object));
        let answer = self.refs[self.refs_given];
        self.refs_given += 1;
        answer
    }
    fn net_ref_6d3a10(&mut self, value: u32) -> u32 {
        self.ev.push(Ev::Ref2(value));
        self.ref2
    }
    fn local_index_6cd960(&mut self, local: u32) -> i32 {
        assert_eq!(local, 0, "the first local player is asked for");
        self.local
    }
    fn player_6cdaf0(&mut self, index: u32) -> Option<SupportPlayer> {
        self.log_index = index;
        self.player
    }
    fn row_word_5857e0(&mut self, pool: u32, key: u32, offset: u32) -> Option<u32> {
        if pool == SUPPORT_POOL_FIRST {
            assert_eq!(offset, 0);
            self.log_key1 = key;
            self.row1
        } else {
            assert_eq!((pool, offset), (SUPPORT_POOL_SECOND, 8));
            self.log_key2 = key;
            self.row2
        }
    }
    fn position_665af0(&mut self, object: u32) -> Option<[f32; 3]> {
        self.log_object = object;
        self.position
    }
    fn push_64a000(&mut self, queue: u32, message: &SupportMessage) {
        self.ev.push(Ev::Push(queue, message.bytes.to_vec()));
    }
    fn record_59d670(&mut self, id: u32) -> Option<i32> {
        self.log_id = id;
        self.record
    }
    fn delete_4f2a00(&mut self, handle: u32, flag: u8) {
        self.ev.push(Ev::Delete(handle, flag));
    }
    fn spawn_628740(&mut self, position: [f32; 3]) -> u32 {
        self.ev.push(Ev::Spawn(position.map(f32::to_bits)));
        0x5555_0001
    }
    fn resolve_6c6170(&mut self, reference: u32) -> u32 {
        reference ^ 0x5A5A_5A5A
    }
    fn resolve_6b4fa0(&mut self, reference: u32) -> u32 {
        reference ^ 0xA5A5_A5A5
    }
    fn event_begin_59dd70(&mut self) {
        self.ev.push(Ev::Begin);
    }
    fn event_target_5a0290(&mut self, id: u32) {
        self.ev.push(Ev::Target(id));
    }
    fn push_value_4b1270(&mut self, value: u32) {
        self.ev.push(Ev::Value(value));
    }
    fn push_nil_4b2a50(&mut self) {
        self.ev.push(Ev::Nil);
    }
    fn push_float_56a640(&mut self, value: f32) {
        self.ev.push(Ev::Float(value.to_bits()));
    }
    fn table_new_514f10(&mut self, count: u32) -> ScriptTable {
        self.ev.push(Ev::Table(count));
        ScriptTable { ok: self.table.0, reference: self.table.1 }
    }
    fn table_set_bool_59f300(&mut self, _table: &ScriptTable, key_address: u32, value: bool) {
        self.ev.push(Ev::SetBool(key_address, value));
    }
    fn table_release_59dbe0(&mut self, table: &ScriptTable) {
        self.ev.push(Ev::Release(table.reference));
    }
    fn post_event_5a0cc0(&mut self, hash: u32, table: u32, count: u32) {
        self.ev.push(Ev::Post(hash, table, count));
    }
}

/// The bytes of a message the exe writes: not `+1..4`, not bits 3..7 of `+0x38` nor `+0x39..`, and the position only with
/// bit 2 of `+0x38`. The others are stack the exe leaves as it found it.
fn written(mut message: Vec<u8>) -> Vec<u8> {
    message[1..4].fill(0);
    if message[0x38] & 4 == 0 {
        message[0x2C..0x38].fill(0);
    }
    message[0x38] &= 7;
    message[0x39..].fill(0);
    message
}

/// The first word of a global argument of a case.
fn global(c: &mercs2_formats::fn_vectors::Case, index: usize) -> u32 {
    word(&c.inputs[index], 0)
}

/// `0x6CE410`: the message and the calls that fill it.
#[test]
fn fn_006ce410_send_support_message() {
    let v = load(include_str!("fn_vectors/006ce410.vec"), "0x006ce410");
    let (mut seated, mut unseated, mut zero_refs, mut no_player) = (0, 0, 0, 0);
    for c in rows(&v, 22) {
        let plr = &c.inputs[24];
        let mut host = SupportAnswers {
            links: [(global(c, 11), global(c, 12)), (global(c, 13), global(c, 14))],
            unlisted: global(c, 15),
            local: global(c, 16) as i32,
            player: (global(c, 17) != 0).then(|| SupportPlayer { word1c: word(plr, 0x1C), character: word(plr, 0x20) }),
            row1: (global(c, 18) != 0).then(|| global(c, 25)),
            row2: (global(c, 19) != 0).then(|| word(&c.inputs[26], 8)),
            position: (global(c, 23) & 0xFF != 0).then(|| [20, 21, 22].map(|i| f32::from_bits(global(c, i)))),
            refs: [global(c, 27), global(c, 28)],
            ref2: global(c, 29),
            ..SupportAnswers::default()
        };
        let request = SupportRequest {
            object: global(c, 0),
            id: global(c, 1),
            value8: f32::from_bits(global(c, 2)),
            queue: global(c, 3),
            value_c: f32::from_bits(global(c, 4)),
            value10: f32::from_bits(global(c, 5)),
            other: global(c, 6),
            word14: global(c, 7),
            word18: global(c, 8),
            source28: global(c, 9),
            word1c: global(c, 10),
        };
        send_support_message(&mut host, &request);

        let want: Vec<Ev> = calls(&c.outputs[0], &[&[0, 0], &[0, 0], &[0, 64]])
            .iter()
            .map(|k| match k.stub {
                0 => Ev::Ref(k.words[1]),
                1 => Ev::Ref2(k.words[0]),
                _ => {
                    assert_eq!(word(&k.bytes[1], 0), 0, "case {}: the word before the message", c.index);
                    Ev::Push(k.words[0], written(k.bytes[1][4..4 + SUPPORT_MESSAGE_SIZE].to_vec()))
                }
            })
            .collect();
        let got: Vec<Ev> = host
            .ev
            .iter()
            .map(|e| match e {
                Ev::Push(q, m) => Ev::Push(*q, written(m.clone())),
                other => other.clone(),
            })
            .collect();
        assert_eq!(got, want, "case {}: the calls and the message", c.index);
        assert_eq!(host.log_index, word(&c.outputs[1], 0), "case {}: the player slot asked for", c.index);
        assert_eq!(host.log_key1, word(&c.outputs[2], 0), "case {}: the first pool's key", c.index);
        assert_eq!(host.log_key2, word(&c.outputs[3], 0), "case {}: the second pool's key", c.index);
        assert_eq!(host.log_object, word(&c.outputs[4], 0), "case {}: the object asked for a position", c.index);

        match host.ev.last() {
            Some(Ev::Push(_, m)) if m[0x38] & 4 != 0 => seated += 1,
            _ => unseated += 1,
        }
        if want.contains(&Ev::Ref(0)) {
            zero_refs += 1;
        }
        if host.player.is_none() {
            no_player += 1;
        }
    }
    assert!(seated > 0 && unseated > 0 && zero_refs > 0 && no_player > 0, "{seated} {unseated} {zero_refs} {no_player}");
}

/// The x87 rule of BRIEF_LANE.md: the processor quiets a signalling NaN at `fld m32`, the harness's emulator keeps its bits.
/// On a row whose float input is a signalling NaN only, every NaN number the exe pushed gets its top mantissa bit set on
/// both sides. Answers whether the row is one.
fn quiet_pushed_nans(message: &[u8], want: &mut [Ev], got: &mut [Ev]) -> bool {
    let is_nan = |b: u32| (b & 0x7F80_0000) == 0x7F80_0000 && (b & 0x007F_FFFF) != 0;
    let signalling = [8, 0xC, 0x10].iter().any(|&at| is_nan(word(message, at)) && word(message, at) & 0x0040_0000 == 0);
    if signalling {
        for e in want.iter_mut().chain(got.iter_mut()) {
            if let Ev::Float(bits) = e {
                if is_nan(*bits) {
                    *bits |= 0x0040_0000;
                }
            }
        }
    }
    signalling
}

/// `0x6CE690`: the two message types through the script event calls.
#[test]
fn fn_006ce690_receive_support_message() {
    let v = load(include_str!("fn_vectors/006ce690.vec"), "0x006ce690");
    let layout: &[&[usize]] = &[
        &[4, 0, 0, 0],
        &[4],
        &[8, 0, 0],
        &[0, 0, 4, 0, 0, 0],
        &[4],
        &[0, 4],
        &[0, 4],
        &[4],
        &[0, 4],
        &[0, 0],
        &[12],
    ];
    let (mut rosters, mut posted, mut spawned, mut deleted, mut released, mut nils) = (0, 0, 0, 0, 0, 0);
    let mut snan_rows = 0;
    for c in rows(&v, 42) {
        let plr = &c.inputs[4];
        let mut message = SupportMessage::zeroed();
        message.bytes.copy_from_slice(&c.inputs[0]);
        let mut host = SupportAnswers {
            player: (global(c, 1) != 0).then(|| SupportPlayer { word1c: word(plr, 0x1C), character: word(plr, 0x20) }),
            row1: (global(c, 2) != 0).then(|| global(c, 5)),
            row2: (global(c, 3) != 0).then(|| word(&c.inputs[6], 8)),
            table: (global(c, 7) & 0xFF != 0, global(c, 8) as i32),
            record: (global(c, 9) != 0).then(|| word(&c.inputs[10], 0x40) as i32),
            ..SupportAnswers::default()
        };
        let mut stand_in = global(c, 11);
        let answer = receive_support_message(&mut host, &mut stand_in, &message);

        assert_eq!(u32::from(answer), word(&c.outputs[0], 0) & 0xFF, "case {}: al", c.index);
        let mut want: Vec<Ev> = calls(&c.outputs[1], layout)
            .iter()
            .map(|k| match k.stub {
                0 => {
                    assert_eq!(k.words[1], 4, "case {}: eax of the table call", c.index);
                    Ev::Table(k.words[3])
                }
                1 => Ev::Begin,
                2 => Ev::SetBool(k.words[1], k.words[2] & 0xFF != 0),
                3 => {
                    assert_eq!((k.words[4], k.words[5]), (0, 0), "case {}: the post's last arguments", c.index);
                    Ev::Post(k.words[0], k.words[1], k.words[3])
                }
                4 => Ev::Release(word(&k.bytes[0], 0) as i32),
                5 => Ev::Target(k.words[0]),
                6 => Ev::Value(k.words[0]),
                7 => Ev::Nil,
                8 => Ev::Float(k.words[0]),
                9 => Ev::Delete(k.words[0], k.words[1] as u8),
                _ => Ev::Spawn([0, 4, 8].map(|o| word(&k.bytes[0], o))),
            })
            .collect();
        let mut got = host.ev.clone();
        snan_rows += usize::from(quiet_pushed_nans(&c.inputs[0], &mut want, &mut got));
        assert_eq!(got, want, "case {}: the calls, in order", c.index);
        assert_eq!(host.log_index, word(&c.outputs[2], 0), "case {}: the player slot asked for", c.index);
        assert_eq!(host.log_key1, word(&c.outputs[3], 0), "case {}: the first pool's key", c.index);
        assert_eq!(host.log_key2, word(&c.outputs[4], 0), "case {}: the second pool's key", c.index);
        assert_eq!(host.log_id, word(&c.outputs[5], 0), "case {}: the record id asked for", c.index);
        assert_eq!(stand_in, word(&c.outputs[6], 0), "case {}: the stand-in object word", c.index);

        for e in &want {
            match e {
                Ev::Table(_) => rosters += 1,
                Ev::Post(0x762C_8F61, ..) => posted += 1,
                Ev::Spawn(_) => spawned += 1,
                Ev::Delete(..) => deleted += 1,
                Ev::Release(_) => released += 1,
                Ev::Nil => nils += 1,
                _ => {}
            }
        }
    }
    assert!(rosters > 0 && posted > 0 && spawned > 0 && deleted > 0 && released > 0 && nils > 0);
    assert_eq!(snan_rows, 1, "the vectors hold one signalling-NaN row");
}

/// The word array `0x1A54030` answers and what was asked of it.
struct Bits {
    words: Vec<u16>,
    asked: Vec<bool>,
}

impl Bit16Host for Bits {
    fn words_1a54030(&mut self) -> &mut [u16] {
        self.asked.push(false);
        &mut self.words
    }
    fn compact_6ce210(&mut self) {
        self.asked.push(true);
    }
}

/// `0x248E030`: the release of a claimed bit.
#[test]
fn fn_0248e030_release_bit16() {
    let v = load(include_str!("fn_vectors/0248e030.vec"), "0x0248e030");
    let (mut compacted, mut cleared_words, mut untouched) = (0, 0, 0);
    for c in rows(&v, 16) {
        let mut held = global(c, 0);
        let mut set = global(c, 1);
        let mut table = [0u32; 16];
        for (i, t) in table.iter_mut().enumerate() {
            *t = word(&c.inputs[2], 4 * i);
        }
        let count = global(c, 3) as i32;
        let mut host = Bits {
            words: c.inputs[4].as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect(),
            asked: Vec::new(),
        };
        release_bit16(&mut held, &mut set, &mut table, count, &mut host);

        assert_eq!(held, word(&c.outputs[0], 0), "case {}: the held word", c.index);
        assert_eq!(set, word(&c.outputs[1], 0), "case {}: the set", c.index);
        let exe_table: Vec<u32> = (0..16).map(|i| word(&c.outputs[2], 4 * i)).collect();
        assert_eq!(table.to_vec(), exe_table, "case {}: the table", c.index);
        let exe_words: Vec<u16> = c.outputs[3].as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
        assert_eq!(host.words, exe_words, "case {}: the words", c.index);
        let want: Vec<bool> = calls(&c.outputs[4], &[&[0, 0], &[]]).iter().map(|k| k.stub == 1).collect();
        assert_eq!(host.asked, want, "case {}: the calls", c.index);

        compacted += usize::from(want.contains(&true));
        cleared_words += usize::from(want.len() == 1);
        untouched += usize::from(want.is_empty());
    }
    assert!(compacted > 0 && cleared_words > 0 && untouched > 0);
}

/// The range registers of a packer row, in the specs' argument order: `xmm1`, `xmm2`, `xmm3`, `xmm4`, `xmm5`, `xmm7` at
/// inputs 2..8.
fn packer_row(c: &mercs2_formats::fn_vectors::Case) -> ([f32; 3], PackRange) {
    let float = |i: usize| f32::from_bits(global(c, i));
    let v = [0, 4, 8].map(|o| f32::from_bits(word(&c.inputs[0], o)));
    (v, PackRange { lo: [float(2), float(6), float(7)], hi: [float(5), float(3), float(4)] })
}

/// `0x6D2DD0`: the eight bytes of a packed position, and nothing written past them.
#[test]
fn fn_006d2dd0_pack_position() {
    let v = load(include_str!("fn_vectors/006d2dd0.vec"), "0x006d2dd0");
    let mut top_bit = 0;
    for c in rows(&v, 72) {
        let (value, range) = packer_row(c);
        let got = pack_position(value, range);
        assert_eq!(got.to_le_bytes().to_vec(), c.outputs[0][..8], "case {}: the packed position", c.index);
        assert_eq!(c.outputs[0][8..], [0xCD; 4], "case {}: eight bytes are written", c.index);
        top_bit += usize::from(got >> 63 != 0);
    }
    assert!(top_bit > 0, "a NaN z reaches bit 63");
}

/// `0x6D30F0`: the four bytes of a packed velocity, and nothing written past them.
#[test]
fn fn_006d30f0_pack_velocity() {
    let v = load(include_str!("fn_vectors/006d30f0.vec"), "0x006d30f0");
    for c in rows(&v, 72) {
        let (value, range) = packer_row(c);
        let got = pack_velocity(value, range);
        assert_eq!(got.to_le_bytes().to_vec(), c.outputs[0][..4], "case {}: the packed velocity", c.index);
        assert_eq!(c.outputs[0][4..], [0xCD; 4], "case {}: four bytes are written", c.index);
    }
}

/// `0x6D09E0` with its packer: the answer and the destination's bytes.
#[test]
fn fn_006d09e0_packed_position_offset() {
    let v = load(include_str!("fn_vectors/006d09e0_packed.vec"), "0x006d09e0");
    let (mut packed, mut refused) = (0, 0);
    for c in rows(&v, 75) {
        let [a, b] = [0, 1].map(|i| [0, 4, 8].map(|o| f32::from_bits(word(&c.inputs[i], o))));
        let mut dest = c.inputs[2].clone();
        let got = pose_position_pack(&mut PosePackers, &a, &b, &mut dest);
        assert_eq!(u32::from(got), word(&c.outputs[0], 0) & 0xFF, "case {}: al", c.index);
        assert_eq!(dest, c.outputs[1], "case {}: the destination", c.index);
        packed += usize::from(got);
        refused += usize::from(!got);
    }
    assert!(packed > 0 && refused > 0);
}

/// `0x6D0AD0` with its packer.
#[test]
fn fn_006d0ad0_packed_velocity() {
    let v = load(include_str!("fn_vectors/006d0ad0_packed.vec"), "0x006d0ad0");
    for c in rows(&v, 45) {
        let value = [0, 4, 8].map(|o| f32::from_bits(word(&c.inputs[1], o)));
        let mut dest = c.inputs[0].clone();
        pose_velocity_pack(&mut PosePackers, &value, &mut dest);
        assert_eq!(dest, c.outputs[0], "case {}: the destination", c.index);
    }
}

/// Runs `run` on every row's record with the real packers and compares the record and the bytes past it.
fn check_packed_record(text: &str, function: &str, run: impl Fn(&mut PoseRecord)) {
    let v = load(text, function);
    for c in rows(&v, 22) {
        let input = &c.inputs[0];
        let mut record = PoseRecord { bytes: [0; 0x1E] };
        record.bytes.copy_from_slice(&input[..0x1E]);
        run(&mut record);
        assert_eq!(record.bytes.to_vec(), c.outputs[0][..0x1E], "case {}: the record", c.index);
        assert_eq!(input[0x1E..], c.outputs[0][0x1E..], "case {}: bytes past the record", c.index);
    }
}

/// `0x6D0B60` with both packers.
#[test]
fn fn_006d0b60_packed_reset() {
    check_packed_record(include_str!("fn_vectors/006d0b60_packed.vec"), "0x006d0b60", |r| {
        pose_reset(&mut PosePackers, r)
    });
}

/// `0x6D1620` with both packers.
#[test]
fn fn_006d1620_packed_defaults() {
    check_packed_record(include_str!("fn_vectors/006d1620_packed.vec"), "0x006d1620", |r| {
        pose_defaults(&mut PosePackers, r)
    });
}

/// The answers a case gives `0x6D1070`'s callees. With `real` set the packers run; else they record the three floats and
/// the first eight bytes behind the destination.
struct Actor {
    real: bool,
    row9c8: Option<u16>,
    row888: Option<u32>,
    kind: i32,
    state: ActorState,
    position: [f32; 3],
    velocity: [f32; 3],
    is_character: bool,
    transform: Option<[f32; 3]>,
    name: Option<u32>,
    packed: Vec<(u32, [u32; 3], Vec<u8>)>,
    /// The words the replaced callees log: the two pool keys, the character test's handle, the transform's handle, the
    /// name table's handle.
    logs: [u32; 5],
}

impl PoseHost for Actor {
    fn pack_position(&mut self, delta: [f32; 3], dest: &mut [u8]) {
        if self.real {
            PosePackers.pack_position(delta, dest);
        } else {
            self.packed.push((0, delta.map(f32::to_bits), dest[..8].to_vec()));
        }
    }
    fn pack_velocity(&mut self, v: [f32; 3], dest: &mut [u8]) {
        if self.real {
            PosePackers.pack_velocity(v, dest);
        } else {
            self.packed.push((1, v.map(f32::to_bits), dest[..8].to_vec()));
        }
    }
}

impl PoseActorHost for Actor {
    fn row_17bf9c8(&mut self, handle: u32) -> Option<u16> {
        self.logs[0] = handle;
        self.row9c8
    }
    fn row_17bf888(&mut self, handle: u32) -> Option<u32> {
        self.logs[1] = handle;
        self.row888
    }
    fn actor_kind(&mut self, _actor: u32) -> i32 {
        self.kind
    }
    fn actor_state(&mut self, _actor: u32) -> ActorState {
        self.state
    }
    fn actor_position(&mut self, _actor: u32) -> [f32; 3] {
        self.position
    }
    fn actor_velocity(&mut self, _actor: u32) -> [f32; 3] {
        self.velocity
    }
    fn actor_motion(&mut self, _actor: u32) -> ActorMotion {
        unreachable!("0x6D1070 reads no motion");
    }
    fn is_player_character_6cd880(&mut self, handle: u32) -> bool {
        self.logs[2] = handle;
        self.is_character
    }
    fn position_665af0(&mut self, handle: u32) -> Option<[f32; 3]> {
        self.logs[3] = handle;
        self.transform
    }
    fn name_hash_423dc0(&mut self, handle: u32) -> Option<u32> {
        self.logs[4] = handle;
        self.name
    }
}

/// Runs the port's `0x6D1070` on a row's inputs.
fn run_pose_from_handle(c: &mercs2_formats::fn_vectors::Case, real: bool) -> (bool, PoseRecord, Actor) {
    let three = |i: usize| [i, i + 1, i + 2].map(|k| f32::from_bits(global(c, k)));
    let actor = &c.inputs[8];
    let index = global(c, 3) as usize;
    assert!(index < 2, "case {}: the spec's table has two rows", c.index);
    let anchor = [0, 4, 8].map(|o| f32::from_bits(word(&c.inputs[21], 12 * index + o)));
    let mut host = Actor {
        real,
        row9c8: (global(c, 4) != 0).then(|| word(&c.inputs[6], 0x3C) as u16),
        row888: (global(c, 5) != 0).then(|| global(c, 7)),
        kind: global(c, 9) as i32,
        state: ActorState {
            word1e0: word(actor, 0x1E0),
            byte224: actor[0x224],
            byte2f4: actor[0x2F4],
            float17c: f32::from_bits(word(actor, 0x17C)),
        },
        position: three(15),
        velocity: three(18),
        is_character: global(c, 10) & 0xFF != 0,
        transform: (global(c, 11) & 0xFF != 0).then(|| three(12)),
        name: (global(c, 23) != 0).then(|| word(&c.inputs[24], 4)),
        packed: Vec::new(),
        logs: [0; 5],
    };
    let source = PoseSource { byte4: c.inputs[0][4], word84: word(&c.inputs[0], 0x84) };
    let mut record = PoseRecord { bytes: [0; 0x1E] };
    record.bytes.copy_from_slice(&c.inputs[2]);
    let answer = pose_from_handle(&mut host, &mut record, source, global(c, 1), &anchor);
    (answer, record, host)
}

/// `0x6D1070` with both packers: the whole record, packed words included.
#[test]
fn fn_006d1070_packed_record() {
    let v = load(include_str!("fn_vectors/006d1070_packed.vec"), "0x006d1070");
    for c in rows(&v, 43) {
        let (answer, record, host) = run_pose_from_handle(c, true);
        assert_eq!(u32::from(answer), word(&c.outputs[0], 0) & 0xFF, "case {}: al", c.index);
        assert_eq!(record.bytes.to_vec(), c.outputs[1], "case {}: the record", c.index);
        let exe_logs = [2, 3, 4, 5, 6].map(|i| word(&c.outputs[i], 0));
        assert_eq!(host.logs, exe_logs, "case {}: the handles the callees were given", c.index);
    }
}

/// `0x6D1070`: the pose record filled from a handle's actor, a player's character or nothing.
#[test]
fn fn_006d1070_pose_from_handle() {
    let v = load(include_str!("fn_vectors/006d1070.vec"), "0x006d1070");
    let (mut refused, mut velocity, mut named, mut flagged) = (0, 0, 0, 0);
    for c in rows(&v, 43) {
        let (answer, record, host) = run_pose_from_handle(c, false);

        assert_eq!(u32::from(answer), word(&c.outputs[0], 0) & 0xFF, "case {}: al", c.index);
        assert_eq!(record.bytes.to_vec(), c.outputs[1], "case {}: the record", c.index);
        let exe: Vec<(u32, [u32; 3], Vec<u8>)> = calls(&c.outputs[2], &[&[12, 16], &[12, 16]])
            .iter()
            .map(|k| (k.stub, [0, 4, 8].map(|o| word(&k.bytes[0], o)), k.bytes[1][..8].to_vec()))
            .collect();
        assert_eq!(host.packed, exe, "case {}: the packer calls", c.index);
        let exe_logs = [3, 4, 5, 6, 7].map(|i| word(&c.outputs[i], 0));
        assert_eq!(host.logs, exe_logs, "case {}: the handles the callees were given", c.index);

        refused += usize::from(!answer);
        velocity += usize::from(exe.iter().filter(|k| k.0 == 1).count() == 2);
        named += usize::from(host.logs[4] != 0);
        flagged += usize::from(record.bytes[0xC] & 1 != 0);
    }
    assert!(refused > 0 && velocity > 0 && named > 0 && flagged > 0, "{refused} {velocity} {named} {flagged}");
}

/// The answers a case gives `0x6D1CB0`'s callees and the words the replaced ones log, at the offsets (in words) of the
/// spec's block: 0..2 the three pool keys, 3 the character test, 4 the transform, 5 the name table, 6 `0x4E0BD0`, 7
/// `0x58FCC0`, 8 and 9 `0x649440`, 10 `0x42BF80`, 11 `0x527500`, 12 `0x538E40`, 13 and 14 `0x6D2CF0`, 15 and 16 `0x6886A0`,
/// 17 `0x6D26E0`, 18 `0x538E40`'s `edi`, 19 `0x58FCC0`'s `edi`.
struct Seat {
    /// The global `[0x1175E54]`, which `0x58FCC0` takes in `edi` and a host reads itself.
    world: u32,
    actor: Actor,
    motion: ActorMotion,
    row_flag: Option<bool>,
    first: u32,
    second: u32,
    row649: Option<(u32, u32)>,
    looked_up: u32,
    of_527500: u32,
    of_538e40: u32,
    index: i32,
    seat_row: Option<SeatRow>,
    translation: Option<[f32; 3]>,
    check: bool,
    logs: [u32; 20],
}

impl PoseHost for Seat {
    fn pack_position(&mut self, delta: [f32; 3], dest: &mut [u8]) {
        self.actor.pack_position(delta, dest);
    }
    fn pack_velocity(&mut self, v: [f32; 3], dest: &mut [u8]) {
        self.actor.pack_velocity(v, dest);
    }
}

impl PoseActorHost for Seat {
    fn row_17bf9c8(&mut self, handle: u32) -> Option<u16> {
        self.logs[0] = handle;
        self.actor.row9c8
    }
    fn row_17bf888(&mut self, handle: u32) -> Option<u32> {
        self.logs[1] = handle;
        self.actor.row888
    }
    fn actor_kind(&mut self, _actor: u32) -> i32 {
        self.actor.kind
    }
    fn actor_state(&mut self, _actor: u32) -> ActorState {
        self.actor.state
    }
    fn actor_position(&mut self, _actor: u32) -> [f32; 3] {
        self.actor.position
    }
    fn actor_velocity(&mut self, _actor: u32) -> [f32; 3] {
        self.actor.velocity
    }
    fn actor_motion(&mut self, _actor: u32) -> ActorMotion {
        self.motion
    }
    fn is_player_character_6cd880(&mut self, handle: u32) -> bool {
        self.logs[3] = handle;
        self.actor.is_character
    }
    fn position_665af0(&mut self, handle: u32) -> Option<[f32; 3]> {
        self.logs[4] = handle;
        self.actor.transform
    }
    fn name_hash_423dc0(&mut self, handle: u32) -> Option<u32> {
        self.logs[5] = handle;
        self.actor.name
    }
}

impl PoseSeatHost for Seat {
    fn row_flag_423dc0(&mut self, handle: u32) -> Option<bool> {
        self.logs[5] = handle;
        self.row_flag
    }
    fn call_4e0bd0(&mut self, handle: u32) -> u32 {
        self.logs[6] = handle;
        self.first
    }
    fn call_58fcc0(&mut self, handle: u32) -> u32 {
        (self.logs[7], self.logs[19]) = (handle, self.world);
        self.second
    }
    fn row_649440(&mut self, first: u32, second: u32) -> Option<(u32, u32)> {
        (self.logs[8], self.logs[9]) = (first, second);
        self.row649
    }
    fn call_42bf80(&mut self, word: u32) -> u32 {
        self.logs[10] = word;
        self.looked_up
    }
    fn call_527500(&mut self, handle: u32) -> u32 {
        self.logs[11] = handle;
        self.of_527500
    }
    fn call_538e40(&mut self, word: u32, key: u32) -> u32 {
        (self.logs[12], self.logs[18]) = (word, key);
        self.of_538e40
    }
    fn index_6d2cf0(&mut self, first: u32, second: u32) -> i32 {
        (self.logs[13], self.logs[14]) = (first, second);
        self.index
    }
    fn row_17bec08(&mut self, handle: u32) -> Option<SeatRow> {
        self.logs[2] = handle;
        self.seat_row
    }
    fn translation_6886a0(&mut self, handle: u32, hash: u32) -> Option<[f32; 3]> {
        (self.logs[15], self.logs[16]) = (handle, hash);
        self.translation
    }
    fn call_6d26e0(&mut self, handle: u32, _record: &mut PoseRecord) -> bool {
        self.logs[17] = handle;
        self.check
    }
}

/// Runs the port's `0x6D1CB0` on a row's inputs; `world` is the global `0x58FCC0` takes.
fn run_pose_for_handle(c: &mercs2_formats::fn_vectors::Case, real: bool, world: u32) -> (bool, PoseRecord, Seat) {
    let float = |i: usize| f32::from_bits(global(c, i));
    let three = |i: usize| [i, i + 1, i + 2].map(float);
    let body = &c.inputs[9];
    let at = |o: usize| f32::from_bits(word(body, o));
    let index = global(c, 1) as usize;
    assert!(index < 2, "case {}: the spec's table has two rows", c.index);
    let named = &c.inputs[25];
    let row3 = &c.inputs[41];
    let mut host = Seat {
        world,
        actor: Actor {
            real,
            row9c8: (global(c, 5) != 0).then(|| word(&c.inputs[7], 0x3C) as u16),
            row888: (global(c, 6) != 0).then(|| global(c, 8)),
            kind: global(c, 10) as i32,
            state: ActorState {
                word1e0: word(body, 0x1E0),
                byte224: body[0x224],
                byte2f4: body[0x2F4],
                float17c: at(0x17C),
            },
            position: three(16),
            velocity: three(19),
            is_character: global(c, 11) & 0xFF != 0,
            transform: (global(c, 12) & 0xFF != 0).then(|| three(13)),
            name: (global(c, 24) != 0).then(|| word(named, 4)),
            packed: Vec::new(),
            logs: [0; 5],
        },
        motion: ActorMotion { float140: at(0x140), float148: at(0x148), float14c: at(0x14C), float154: at(0x154) },
        row_flag: (global(c, 24) != 0).then(|| word(named, 0x1C) != 0 && c.inputs[26][0x1C] != 0),
        first: global(c, 27),
        second: global(c, 28),
        row649: (global(c, 29) != 0).then(|| (word(&c.inputs[40], 0), word(&c.inputs[40], 4))),
        looked_up: global(c, 30),
        of_527500: global(c, 31),
        of_538e40: global(c, 32),
        index: global(c, 33) as i32,
        seat_row: (global(c, 36) != 0).then(|| SeatRow {
            position: [0, 4, 8].map(|o| f32::from_bits(word(row3, o))),
            byte26: row3[0x26],
        }),
        translation: (global(c, 34) != 0).then(|| three(37)),
        check: global(c, 35) & 0xFF != 0,
        logs: [0; 20],
    };
    let server = c.inputs[4][0] != 0;
    let anchor = [0, 4, 8].map(|o| f32::from_bits(word(&c.inputs[22], 12 * index + o)));
    let source = PoseSource { byte4: c.inputs[3][4], word84: word(&c.inputs[3], 0x84) };
    let mut record = PoseRecord { bytes: [0; 0x1E] };
    record.bytes.copy_from_slice(&c.inputs[0]);
    let answer = pose_for_handle(&mut host, &mut record, server, &anchor, global(c, 2), source);
    (answer, record, host)
}

/// `0x6D1CB0` with both packers: the whole record, packed words included.
#[test]
fn fn_006d1cb0_packed_record() {
    let v = load(include_str!("fn_vectors/006d1cb0_packed.vec"), "0x006d1cb0");
    for c in rows(&v, 51) {
        let (answer, record, _) = run_pose_for_handle(c, true, 0);
        assert_eq!(u32::from(answer), word(&c.outputs[0], 0) & 0xFF, "case {}: al", c.index);
        assert_eq!(record.bytes.to_vec(), c.outputs[1], "case {}: the record", c.index);
    }
}

/// `0x6D1CB0`: the whole record of a player, through `0x6D1620`, `0x6D1070`, `0x6D09E0` and `0x6D3800`.
#[test]
fn fn_006d1cb0_pose_for_handle() {
    let v = load(include_str!("fn_vectors/006d1cb0.vec"), "0x006d1cb0");
    let (mut server_rows, mut refused, mut seat_rows, mut angles, mut keyed) = (0, 0, 0, 0, 0);
    for c in rows(&v, 54) {
        let (answer, record, host) = run_pose_for_handle(c, false, global(c, 42));
        let server = c.inputs[4][0] != 0;

        assert_eq!(u32::from(answer), word(&c.outputs[0], 0) & 0xFF, "case {}: al", c.index);
        assert_eq!(record.bytes.to_vec(), c.outputs[1], "case {}: the record", c.index);
        let exe: Vec<(u32, [u32; 3], Vec<u8>)> = calls(&c.outputs[2], &[&[12, 8], &[12, 8]])
            .iter()
            .map(|k| (k.stub, [0, 4, 8].map(|o| word(&k.bytes[0], o)), k.bytes[1].clone()))
            .collect();
        assert_eq!(host.actor.packed, exe, "case {}: the packer calls", c.index);
        let exe_logs: Vec<u32> = (0..20).map(|i| word(&c.outputs[3], 4 * i)).collect();
        assert_eq!(host.logs.to_vec(), exe_logs, "case {}: the callees' arguments", c.index);

        server_rows += usize::from(server);
        refused += usize::from(!answer);
        seat_rows += usize::from(host.logs[6] != 0);
        angles += usize::from(!server && record.bytes[0x19] != 0x7F);
        keyed += usize::from(host.logs[18] > 1);
    }
    assert!(server_rows > 0 && refused > 0 && seat_rows > 0 && angles > 0, "{server_rows} {refused} {seat_rows} {angles}");
    assert!(keyed > 0, "a key other than 0 and 1 reaches 0x538E40");
}

/// `0x6D3800`: a value's place in a range as one byte.
#[test]
fn fn_006d3800_pack_fraction_byte() {
    let v = load(include_str!("fn_vectors/006d3800.vec"), "0x006d3800");
    for c in rows(&v, 76) {
        let got = pack_fraction_byte(
            f32::from_bits(global(c, 0)),
            f32::from_bits(global(c, 1)),
            f32::from_bits(global(c, 2)),
        );
        assert_eq!(got, c.outputs[0][0], "case {}: the byte", c.index);
        assert_eq!(&c.outputs[0][1..], &[0xCD; 3], "case {}: one byte is written", c.index);
    }
}

/// What the roster's teardown and leave ask, for the two vectors files of this job.
#[derive(Debug, PartialEq, Eq)]
enum RosterEv {
    Drain(u32),
    Dispatch(Vec<u8>, u32),
    Release60cfc0(u32),
    Release5ed390(u32),
    GetPlayer(u32),
    Begin,
    Room,
    Str(u32),
    Callback(u32, u32),
    LogLeave(u32),
}

#[derive(Default)]
struct RosterAnswers {
    /// The count the drain answers first; 0 after it.
    first_drain: i32,
    drains: usize,
    /// The Lua stack's value slots; `top` is an offset into them.
    stk: Vec<u8>,
    top: usize,
    ev: Vec<RosterEv>,
}

impl RosterAnswers {
    fn push_slot(&mut self, value: u32, kind: u32) {
        self.stk[self.top..self.top + 4].copy_from_slice(&value.to_le_bytes());
        self.stk[self.top + 4..self.top + 8].copy_from_slice(&kind.to_le_bytes());
        self.top += 8;
    }
}

impl RosterHost for RosterAnswers {
    fn array_construct(&mut self, _array: u32, _size: u32, _count: u32, _ctor: u32) {
        unreachable!("neither function constructs an array");
    }
    fn claim_id_60cf90(&mut self) -> u32 {
        unreachable!("neither function claims an id");
    }
    fn acquire_5ed360(&mut self) -> u32 {
        unreachable!("neither function calls 0x5ED360");
    }
    fn release_60cfc0(&mut self, held: u32) {
        self.ev.push(RosterEv::Release60cfc0(held));
    }
    fn release_6ce190(&mut self, _held: u32) {
        unreachable!("neither function calls 0x6CE190");
    }
    fn alloc_84ac20(&mut self, _size: u32, _flag: u32) -> bool {
        unreachable!("neither function allocates");
    }
    fn free_84acd0(&mut self) {
        unreachable!("neither function frees");
    }
    fn queue_delete_4f30d0(&mut self, _key: u32) {
        unreachable!("neither function queues a delete");
    }
    fn is_server(&self) -> bool {
        unreachable!("neither function reads the server flag");
    }
    fn call_member_slot(&mut self, _vtable_offset: u32) {
        unreachable!("neither function calls a member");
    }
    fn call_member_message(&mut self, _message: &ListenerMessage) {
        unreachable!("neither function sends a listener message");
    }
    fn event_begin(&mut self) {
        self.ev.push(RosterEv::Begin);
    }
    fn lua_room(&mut self) -> bool {
        self.ev.push(RosterEv::Room);
        true
    }
    fn lua_push_nil(&mut self) {
        unreachable!("neither function pushes nil");
    }
    fn post_5a0cc0(&mut self, _hash: u32, _table: u32) {
        unreachable!("neither function posts an event");
    }
    fn player_6cdaf0(&mut self, index: u32) -> Option<PlayerFlags> {
        self.ev.push(RosterEv::GetPlayer(index));
        None
    }
    fn lua_fill_to_limit(&mut self) {
        unreachable!("no player is answered");
    }
    fn lua_push_number(&mut self, value: f32) {
        self.push_slot(value.to_bits(), 3);
    }
    fn lua_push_string(&mut self, address: u32) {
        self.ev.push(RosterEv::Str(address));
    }
    fn lua_push_bool(&mut self, value: bool) {
        self.push_slot(u32::from(value), 1);
    }
    fn call_5a06b0(&mut self, pair: (u32, u32)) {
        self.ev.push(RosterEv::Callback(pair.0, pair.1));
    }
    fn drain_60ce20(&mut self, handle: u32, entries: &mut [EventEntry]) -> i32 {
        self.ev.push(RosterEv::Drain(handle));
        self.drains += 1;
        if self.drains > 1 {
            return 0;
        }
        let n = self.first_drain;
        assert!(n <= 3, "the spec's counts are at most 3");
        for (i, entry) in entries.iter_mut().take(n.max(0) as usize).enumerate() {
            entry[..4].copy_from_slice(&(i as u32).to_le_bytes());
            entry[0x11C..].copy_from_slice(&(i as u32).to_le_bytes());
        }
        n
    }
    fn dispatch_6b3cf0(&mut self, entry: &EventEntry, remaining: u32) {
        self.ev.push(RosterEv::Dispatch(entry.to_vec(), remaining));
    }
    fn release_5ed390(&mut self, held: u32) {
        self.ev.push(RosterEv::Release5ed390(held));
    }
    fn log_unbound_leave(&mut self, name_address: u32) {
        self.ev.push(RosterEv::LogLeave(name_address));
    }
}

/// `0x6CD120`: the entries the drain writes reach the dispatch, each whole and in order.
#[test]
fn fn_006cd120_entries_teardown_dispatches_the_drained_entries() {
    let v = load(include_str!("fn_vectors/006cd120_entries.vec"), "0x006cd120");
    let mut dispatched = 0;
    for c in rows(&v, 5) {
        let mut r: Roster = Block::zeroed();
        r.bytes.copy_from_slice(&c.inputs[0]);
        let mut host = RosterAnswers { first_drain: global(c, 1) as i32, ..RosterAnswers::default() };
        r.teardown(&mut host);
        assert_eq!(r.bytes.to_vec(), c.outputs[0], "case {}: the roster", c.index);

        let exe = calls(&c.outputs[1], &[&[0, 288, 0], &[4], &[4], &[0]]);
        let release = exe.iter().find(|k| k.stub == 1).expect("the handle is released");
        let mut want = Vec::new();
        for k in &exe {
            want.push(match k.stub {
                0 => {
                    assert_eq!(k.words[0], release.words[0] - 4, "case {}: ecx is the roster + 0x14", c.index);
                    dispatched += 1;
                    RosterEv::Dispatch(k.bytes[1].clone(), k.words[2])
                }
                1 => RosterEv::Release60cfc0(word(&k.bytes[0], 0)),
                2 => RosterEv::Release5ed390(word(&k.bytes[0], 0)),
                _ => RosterEv::GetPlayer(k.words[0]),
            });
        }
        // The drain is replaced code, not a recording stub: its handle is compared by 006cd120_n3.
        let got: Vec<RosterEv> = host.ev.into_iter().filter(|e| !matches!(e, RosterEv::Drain(_))).collect();
        assert_eq!(got, want, "case {}: the calls, in order", c.index);
    }
    assert_eq!(dispatched, 6, "one, two and three entries");
}

/// `0x6CD590` with `[0x17C0BC8]` zero: the text is formatted and logged before the rest.
#[test]
fn fn_006cd590_unbound_leave_player_logs_first() {
    let v = load(include_str!("fn_vectors/006cd590_unbound.vec"), "0x006cd590");
    let mut with_callback = 0;
    for c in rows(&v, 4) {
        let mut r: Roster = Block::zeroed();
        r.bytes.copy_from_slice(&c.inputs[2]);
        let mut pos: PlayerPositions = Block::zeroed();
        pos.bytes.copy_from_slice(&c.inputs[9]);
        let exe = calls(&c.outputs[4], &[&[4], &[0, 0], &[0], &[0, 4, 8, 0, 0], &[0, 0, 0, 0], &[0]]);
        let text = exe.iter().find(|k| k.stub == 4).expect("the text is formatted");
        assert_eq!((text.words[1], text.words[2]), (0x7F, UNBOUND_LEAVE_FORMAT_ADDRESS), "case {}: size, format", c.index);
        let name = text.words[3];
        let p = &c.inputs[1];
        let mut host = RosterAnswers { stk: c.inputs[8].clone(), top: 0x10, ..RosterAnswers::default() };
        r.leave_player(&mut pos, word(&c.inputs[3], 0) != 0, name, word(p, 0x40) as i32, p[0x44] != 0, &mut host);

        assert_eq!(r.bytes.to_vec(), c.outputs[0], "case {}: the roster", c.index);
        assert_eq!(pos.bytes.to_vec(), c.outputs[1], "case {}: the positions", c.index);
        assert_eq!(host.stk, c.outputs[3], "case {}: the Lua stack", c.index);
        // The state's top (+8) moves by one value slot for each push; nothing else of the state is written.
        let mut state = c.inputs[7].clone();
        let top = word(&state, 8) + (host.top as u32 - 0x10);
        state[8..12].copy_from_slice(&top.to_le_bytes());
        assert_eq!(state, c.outputs[2], "case {}: the Lua state", c.index);
        let mut want = Vec::new();
        for k in &exe {
            want.push(match k.stub {
                0 => RosterEv::Begin,
                1 => RosterEv::Room,
                2 => RosterEv::Str(k.words[0]),
                3 => RosterEv::Callback(word(&k.bytes[2], 0), word(&k.bytes[2], 4)),
                4 => RosterEv::LogLeave(k.words[3]),
                _ => {
                    assert_eq!(k.words[0], text.words[0], "case {}: the formatted buffer is logged", c.index);
                    continue;
                }
            });
        }
        assert_eq!(host.ev, want, "case {}: the calls, in order", c.index);
        with_callback += usize::from(want.iter().any(|e| matches!(e, RosterEv::Callback(..))));
    }
    assert!(with_callback > 0 && with_callback < 4);
}
