//! What ends or gates a spoken line in `post.rs`, against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same
//! inputs to the port's item, and compares what the exe captured. Each spec's header says which callees it replaced.

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file, check it is for `function` and the image above, and that every row returned.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let stopped: Vec<u32> = v.cases.iter().filter(|c| c.end != End::Returned).map(|c| c.index).collect();
        assert!(stopped.is_empty(), "rows that did not return: {stopped:?}");
        v
    }

    /// The little-endian word at `off` of a buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
}

use mercs2_ai::mind::Known;
use mercs2_ai::post::{
    loads_version, remembered_575e10, AssetError, Chatter, ChatterAsset, ChatterEngine, Cue, LineReport, LineReports,
    Message, Playing, RemarkBoxes, NO_LINE,
};
use mercs2_formats::fn_vectors::Vectors;
use support::{load, word};

/// Where the specs have the manager's records, and the bytes of one.
const RECORDS_AT: u32 = 0x014C_6B6C;
const RECORD: usize = 0x24;
/// The records the specs fill.
const RECORDS: usize = 4;
/// The count of lines being said, the free list and its count, in the `lists` buffer (from `0x14C6AB4`).
const SPOKEN_COUNT: usize = 0x54;
const FREE_LIST: usize = 0x5C;
const FREE_COUNT: usize = 0xB0;
/// Where `004f0ab0.yaml` has the chatter lines its records point at, `0x10` bytes apart.
const LINES_AT: u32 = 0x017C_9400;

fn address_of(record: usize) -> u32 {
    assert!(record < 20, "record {record}");
    RECORDS_AT + (RECORD * record) as u32
}

/// The manager a row gives: its lines being said, its free records and the first four records. A record's `+0x14`, a
/// pointer in the exe, is the port's row and line: line `r` of row 0 for the pointer of the spec's `r`th line.
fn manager(lists: &[u8], records: &[u8], case: u32) -> Chatter {
    let mut chatter = Chatter::default();
    let count = word(lists, SPOKEN_COUNT) as usize;
    assert!(count <= RECORDS, "case {case}: {count} lines");
    let free = word(lists, FREE_COUNT) as usize;
    assert!(free <= 16, "case {case}: {free} free");
    let index = |p: u32| {
        (0..RECORDS).find(|&r| address_of(r) == p).unwrap_or_else(|| panic!("case {case}: a record at {p:#x}"))
    };
    chatter.speaking = (0..count).map(|i| index(word(lists, 4 * i))).collect();
    chatter.silent = vec![0; free];
    for (r, p) in chatter.playing.iter_mut().take(RECORDS).enumerate() {
        let w: [u32; 9] = std::array::from_fn(|k| word(records, RECORD * r + 4 * k));
        let row = match w[5] {
            0 => NO_LINE,
            p if p >= LINES_AT => (p - LINES_AT) / 0x10,
            p => p,
        };
        *p = Playing {
            speaker: w[0],
            seconds: f32::from_bits(w[1]),
            line: w[2],
            voice: w[3],
            a10: w[4],
            row,
            a18: w[6],
            a1c: w[7],
            kind: w[8],
        };
    }
    chatter
}

/// Both lists and the four records after a call, against what the exe left over the bytes it began with.
fn manager_agrees(chatter: &Chatter, lists_exe: &[u8], records_exe: &[u8], lists_before: &[u8], case: u32) {
    let before = word(lists_before, SPOKEN_COUNT) as usize;
    let free_before = word(lists_before, FREE_COUNT) as usize;
    assert_eq!(word(lists_exe, SPOKEN_COUNT) as usize, chatter.speaking.len(), "case {case}: lines being said");
    assert_eq!(word(lists_exe, FREE_COUNT) as usize, chatter.silent.len(), "case {case}: free records");
    for i in 0..RECORDS {
        if i < chatter.speaking.len() {
            assert_eq!(word(lists_exe, 4 * i), address_of(chatter.speaking[i]), "case {case}: line {i}");
        } else if before == chatter.speaking.len() {
            assert_eq!(word(lists_exe, 4 * i), word(lists_before, 4 * i), "case {case}: entry {i}");
        }
    }
    for i in 0..20 {
        let at = FREE_LIST + 4 * i;
        if i >= free_before && i < chatter.silent.len() {
            assert_eq!(word(lists_exe, at), address_of(chatter.silent[i]), "case {case}: free entry {i}");
        } else {
            assert_eq!(word(lists_exe, at), word(lists_before, at), "case {case}: free entry {i}");
        }
    }
    for (r, p) in chatter.playing.iter().take(RECORDS).enumerate() {
        let exe: [u32; 9] = std::array::from_fn(|k| word(records_exe, RECORD * r + 4 * k));
        let pointer = if p.row == NO_LINE {
            0
        } else if exe[5] >= LINES_AT {
            LINES_AT + 0x10 * p.row
        } else {
            p.row
        };
        let port = [p.speaker, p.seconds.to_bits(), p.line, p.voice, p.a10, pointer, p.a18, p.a1c, p.kind];
        assert_eq!(exe, port, "case {case}: record {r}");
    }
}

/// The port's calls, and the chatter lines' bytes, which a dropped line changes.
#[derive(Default)]
struct Game {
    stops: Vec<(u32, u32)>,
    talk: Vec<(u32, f32)>,
    lines: Vec<u8>,
    dropped: u32,
}

impl ChatterEngine for Game {
    fn stop_line(&mut self, speaker: u32, line: u32) {
        self.stops.push((speaker, line));
    }
    fn cue(&mut self, _cue: &Cue) {
        unreachable!("neither channel sends a cue")
    }
    fn request_asset(&mut self, _hash: u32) {
        unreachable!("neither channel asks for an asset")
    }
    fn release_asset(&mut self, _hash: u32) {
        unreachable!("neither channel gives an asset back")
    }
    fn open_channels(&mut self) -> [u32; 3] {
        unreachable!("neither reader opens a channel")
    }
    fn close_channels(&mut self, _channels: [u32; 3]) {
        unreachable!("neither reader closes a channel")
    }
}

impl LineReports for Game {
    fn talking(&mut self, speaker: u32, value: f32) {
        self.talk.push((speaker, value));
    }
    fn drop_line(&mut self, voice: u32, row: usize, line: usize) {
        assert_eq!((voice, row), (0, 0), "the spec's records have voice 0");
        assert!(line < RECORDS, "line {line}");
        self.lines[0x10 * line + 0xB] &= 0xEF;
        self.dropped += 1;
    }
}

/// The `(speaker, line)` of each call of the `stop` stub; its first argument is `[0x1175DBC]`.
fn stops_of(v: &Vectors, case: usize, output: usize) -> Vec<(u32, u32)> {
    let calls = v.calls(case, output).expect("the calls decode");
    calls
        .iter()
        .map(|call| {
            assert_eq!((call.stub.as_str(), call.args[0].word), ("stop", 0x0BAD_F00D), "case {case}");
            (call.args[1].word, call.args[2].word)
        })
        .collect()
}

/// `0x4F0AB0`: the stop calls, both lists, the records, the chatter lines' bytes and the records sent to `0x4F2280`.
#[test]
fn fn_004f0ab0_line_reports() {
    let v = load(include_str!("fn_vectors/004f0ab0.vec"), "0x004f0ab0");
    assert!(v.cases.len() >= 100, "{}", v.cases.len());
    let (mut started, mut ended, mut failed) = (0, 0, 0);
    for c in &v.cases {
        let waiting = word(&c.inputs[1], 0) as usize;
        assert!(waiting <= 3, "case {}: {waiting} reports", c.index);
        let given = &c.inputs[0];
        let reports: Vec<LineReport> = (0..waiting)
            .map(|i| LineReport {
                speaker: word(given, 20 * i),
                cue: word(given, 20 * i + 4),
                kind: word(given, 20 * i + 12),
            })
            .collect();
        let (lists, records) = (&c.inputs[3], &c.inputs[4]);
        let mut chatter = manager(lists, records, c.index);
        let mut game = Game { lines: c.inputs[5].clone(), ..Game::default() };
        chatter.line_reports(&reports, &mut game);

        assert_eq!(stops_of(&v, c.index as usize, 0), game.stops, "case {}: stops", c.index);
        manager_agrees(&chatter, &c.outputs[1], &c.outputs[2], lists, c.index);
        assert_eq!(c.outputs[3], game.lines, "case {}: chatter lines", c.index);
        let told = word(&c.outputs[5], 0) as usize;
        assert_eq!(told, game.talk.len(), "case {}: {:?}", c.index, game.talk);
        for (i, &(speaker, value)) in game.talk.iter().enumerate() {
            assert!(i < 4, "case {}: {i} told", c.index);
            let r = &c.outputs[4][20 * i..20 * i + 20];
            let exe = (word(r, 0), word(r, 4), word(r, 8), word(r, 12), r[16]);
            assert_eq!(exe, (speaker, 0xD388_246C, value.to_bits(), (-1.0f32).to_bits(), 1), "case {}", c.index);
            if value == 0.0 {
                ended += 1;
            } else {
                started += 1;
            }
        }
        failed += game.dropped;
    }
    assert!(started > 3 && ended > 5 && failed > 5,"started {started} ended {ended} failed {failed}");
}

/// Where `004f07e0.yaml` has the assets' pointers, by voice.
fn asset_of(voice: u32) -> Option<u32> {
    matches!(voice, 0x101 | 0x102).then_some(voice)
}

/// `0x4F07E0`: the calls in order (stops and remarks, each remark's message as far as the exe writes it), the asset
/// each remark is judged in, both lists and the records.
#[test]
fn fn_004f07e0_cut_off_speakers() {
    #[derive(Debug, PartialEq)]
    enum Call {
        Stop(u32, u32),
        /// The words 0..5 and 7..11 of the message, its priority byte and its urgent bit.
        Say([u32; 9], u8, u8),
    }
    let written = |w: &[u32]| {
        let words = [w[0], w[1], w[2], w[3], w[4], w[7], w[8], w[9], w[10]];
        let [priority, flags, ..] = w[11].to_le_bytes();
        Call::Say(words, priority, flags & 1)
    };
    let v = load(include_str!("fn_vectors/004f07e0.vec"), "0x004f07e0");
    assert!(v.cases.len() >= 90, "{}", v.cases.len());
    let (mut stopped, mut said) = (0, 0);
    for c in &v.cases {
        let waiting = word(&c.inputs[2], 0) as usize;
        assert!(waiting <= 4, "case {}: {waiting} speakers", c.index);
        let guids: Vec<u32> = (0..waiting).map(|i| word(&c.inputs[1], 4 * i)).collect();
        let voices = &c.inputs[5];
        let (lists, records) = (&c.inputs[8], &c.inputs[9]);
        let mut chatter = manager(lists, records, c.index);
        let mut game = Game::default();
        let chatter_set = |guid: u32| (guid <= 4).then(|| word(voices, 4 * guid as usize));
        let mut calls = Vec::new();
        let mut judged = Vec::new();
        let count = word(&c.inputs[4], 4);
        chatter.cut_off(&guids, c.input_u32(0) != 0, &mut game, chatter_set, |_, game, voice, message| {
            calls.extend(game.stops.drain(..).map(|(speaker, line)| Call::Stop(speaker, line)));
            // The exe judges and says only in an asset that is there, as `Chatter::say_remark` does.
            if let Some(asset) = asset_of(voice) {
                judged.push(asset);
                calls.push(written(&message.to_words()));
            }
        });
        calls.extend(game.stops.drain(..).map(|(speaker, line)| Call::Stop(speaker, line)));

        let exe: Vec<Call> = v
            .calls(c.index as usize, 0)
            .expect("the calls decode")
            .iter()
            .map(|call| match call.stub.as_str() {
                "stop" => Call::Stop(call.args[1].word, call.args[2].word),
                "say" => {
                    // The message, `here` 0 and the number of rows `0x45CEA0` answered.
                    assert_eq!((call.args[1].word, call.args[2].word), (0, count), "case {}", c.index);
                    let bytes = &call.args[0].bytes;
                    written(&std::array::from_fn::<u32, 12, _>(|k| word(bytes, 4 * k)))
                }
                other => panic!("case {}: a call of {other}", c.index),
            })
            .collect();
        assert_eq!(exe, calls, "case {}", c.index);
        let logged = word(&c.outputs[4], 0) as usize;
        assert_eq!(logged, judged.len(), "case {}: assets", c.index);
        for (i, &asset) in judged.iter().enumerate() {
            assert!(i < 8, "case {}: {i} assets", c.index);
            assert_eq!(word(&c.outputs[3], 4 * i), asset, "case {}: asset {i}", c.index);
        }
        manager_agrees(&chatter, &c.outputs[1], &c.outputs[2], lists, c.index);
        stopped += exe.iter().filter(|c| matches!(c, Call::Stop(..))).count();
        said += judged.len();
    }
    assert!(stopped > 30 && said > 30, "stopped {stopped} said {said}");
}

/// The default message is what [`Chatter::cut_off`] fills: its unwritten words are 0.
#[test]
fn a_remark_message_is_a_filled_one() {
    let mut message = Message::default();
    message.fill(1, [2, 3, 4, 5, 6, 7, 0], 50.0);
    assert_eq!((message.voice, message.priority, message.flags), (0, 0, 0));
}

/// `0x4F0490`: the states at `+0xF204` for the pairs the script gives.
#[test]
fn fn_004f0490_record_mission_states() {
    let v = load(include_str!("fn_vectors/004f0490.vec"), "0x004f0490");
    assert!(v.cases.len() >= 10, "{}", v.cases.len());
    let mut states = std::collections::BTreeSet::new();
    for c in &v.cases {
        let count = word(&c.inputs[2], 0) as usize;
        assert!(count <= 4, "case {}: {count} pairs", c.index);
        let pairs: Vec<(u32, u32)> =
            (0..count).map(|i| (word(&c.inputs[1], 8 * i), word(&c.inputs[1], 8 * i + 4))).collect();
        let mut chatter = Chatter {
            mission_keys: c.inputs[4].clone(),
            mission_rows: c.inputs[5].clone(),
            mission_states: c.inputs[6].iter().map(|&b| b as i8).collect(),
            ..Chatter::default()
        };
        chatter.record_mission_states(&pairs);
        let held: Vec<u8> = chatter.mission_states.iter().map(|&s| s as u8).collect();
        assert_eq!(c.outputs[0], held, "case {}: {pairs:x?}", c.index);
        assert_eq!(word(&c.outputs[1], 0) as usize, count, "case {}: pairs walked", c.index);
        assert!(chatter.missions_answered);
        states.extend(held);
    }
    assert!((0..=3).all(|s| states.contains(&s)), "{states:?}");
}

/// `0x4EF4BD..0x4EF4CD`: eax of the version test.
#[test]
fn fn_004ef4bd_loads_version() {
    let v = load(include_str!("fn_vectors/004ef4bd.vec"), "0x004ef4bd");
    assert!(v.cases.len() >= 30, "{}", v.cases.len());
    let mut taken = 0;
    for c in &v.cases {
        let got = loads_version(c.input_u32(0), word(&c.inputs[1], 0));
        assert_eq!(c.output_u32(0), u32::from(got), "case {}: version {:#x}", c.index, c.input_u32(0));
        taken += u32::from(got);
    }
    assert!(taken >= 4 && (taken as usize) < v.cases.len(), "{taken}");
}

/// The cue record of 24 bytes.
fn cue_of(b: &[u8]) -> Cue {
    let flag = b[16];
    Cue {
        speaker: word(b, 0),
        kind: word(b, 4),
        a08: word(b, 8),
        seconds: f32::from_bits(word(b, 12)),
        flag,
        a14: word(b, 20),
    }
}

/// A cue's 24 bytes against the exe's, the three bytes after the flag aside: the port holds the flag byte alone.
fn assert_cue(exe: &[u8], port: &Cue, case: u32) {
    let exe = cue_of(exe);
    let words = |c: &Cue| [c.speaker, c.kind, c.a08, c.seconds.to_bits(), u32::from(c.flag), c.a14];
    assert_eq!(words(&exe), words(port), "case {case}");
}

/// `0x5733D0`: the 24 bytes at mind `+0x1734`.
#[test]
fn fn_005733d0_store_a_cue() {
    let v = load(include_str!("fn_vectors/005733d0.vec"), "0x005733d0");
    assert!(v.cases.len() >= 40, "{}", v.cases.len());
    let (mut stored, mut full) = (0, 0);
    for c in &v.cases {
        let before = cue_of(&c.inputs[1]);
        let mut boxes = RemarkBoxes { cue: before, ..RemarkBoxes::default() };
        boxes.store_cue(&cue_of(&c.inputs[0]));
        assert_cue(&c.outputs[0], &boxes.cue, c.index);
        if before.flag == 0 {
            stored += 1;
        } else {
            full += 1;
        }
    }
    assert!(stored > 5 && full > 5, "stored {stored} full {full}");
}

/// `0x5734C0`: the 48 bytes at mind `+0x17F4` and the byte `+0x1824`.
#[test]
fn fn_005734c0_store_an_urgent_message() {
    let v = load(include_str!("fn_vectors/005734c0.vec"), "0x005734c0");
    assert!(v.cases.len() >= 20, "{}", v.cases.len());
    for c in &v.cases {
        let message = Message::from_words(std::array::from_fn(|k| word(&c.inputs[0], 4 * k)));
        let mut boxes = RemarkBoxes::default();
        boxes.store_urgent(&message);
        let held: Vec<u8> = boxes.urgent.to_words().iter().flat_map(|w| w.to_le_bytes()).collect();
        assert_eq!(&c.outputs[0][..48], &held[..], "case {}", c.index);
        assert_eq!((c.outputs[0][48], boxes.urgent_waiting), (1, true), "case {}", c.index);
    }
}

/// `0x575E10`: al and the value written.
#[test]
fn fn_00575e10_remembered_attitude() {
    let v = load(include_str!("fn_vectors/00575e10.vec"), "0x00575e10");
    assert!(v.cases.len() >= 60, "{}", v.cases.len());
    let (mut capped, mut none) = (0, 0);
    for c in &v.cases {
        // The spec's one record is that of guid 1.
        let record = &c.inputs[5];
        let known = Known { at_e4: f32::from_bits(word(record, 0)), flags_e8: word(record, 4), ..Known::default() };
        let got = remembered_575e10((c.input_u32(0) == 1).then_some(&known));
        assert_eq!(c.output_u32(0) & 0xFF, u32::from(got.is_some()), "case {}", c.index);
        let written = got.map_or(0x5555_5555, f32::to_bits);
        assert_eq!(word(&c.outputs[1], 0), written, "case {}", c.index);
        match got {
            None => none += 1,
            Some(x) if x.to_bits() != known.at_e4.to_bits() => capped += 1,
            Some(_) => {}
        }
    }
    assert!(capped > 3 && none > 0, "capped {capped} none {none}");
}

/// A version the loader does not take names itself in the error.
#[test]
fn a_refused_version_is_named() {
    let data: Vec<u8> = [4u32, 0].iter().flat_map(|w| w.to_le_bytes()).collect();
    let refused = ChatterAsset::read(&data, &mut |_| 0).expect_err("version 4 is not taken");
    assert_eq!(refused, AssetError::Version(4));
    assert!(refused.to_string().contains("version 4"), "{refused}");
    assert_eq!(ChatterAsset::read(&data[..2], &mut |_| 0), Err(AssetError::Short));
}
