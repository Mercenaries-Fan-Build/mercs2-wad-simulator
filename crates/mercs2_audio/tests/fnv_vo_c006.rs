//! The voice-over manager's table (`[0x01175DBC]` = `0x00D89E68`) against the exe: each test feeds a vectors file's
//! inputs to the `VoManager` method and compares every captured output and every call the exe's code made.

use mercs2_audio::vo::{
    VoHost, VoManager, VoQueue, VoRecord, VoSequence, VoSoundCommand, VoState, VoTalkEvent,
    LINE_CAPACITY, SEQUENCE_CAPACITY,
};
use mercs2_formats::fn_vectors::{Case, End, Vectors};

/// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
/// Bytes of the manager the specs map.
const MGR: usize = 0x52C;
/// Where the exe's manager is (`0x005157B0` addresses it absolutely).
const MGR_AT: u32 = 0x00D8_9E68;

fn load(text: &str, function: &str) -> Vectors {
    let v = Vectors::parse(text).expect("vectors file parses");
    assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
    assert!(!v.cases.is_empty(), "no cases");
    for c in &v.cases {
        assert_eq!(c.end, End::Returned, "case {}: {}", c.index, c.detail);
    }
    v
}

fn word(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn put(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

/// The port's manager holding what the exe's object holds.
fn manager(c: &Case, b: &[u8]) -> VoManager {
    let mut m = VoManager::new();
    let lines = if b.len() > 0x420 { word(b, 0x420) as usize } else { 0 };
    let sequences = if b.len() > 0x524 { word(b, 0x524) as usize } else { 0 };
    assert!(lines <= LINE_CAPACITY, "case {}: {lines} lines", c.index);
    assert!(sequences <= SEQUENCE_CAPACITY, "case {}: {sequences} sequences", c.index);
    for i in 0..3 {
        m.queue_heads[i] = word(b, 0x10 + 4 * i);
    }
    m.cinematic_handle = word(b, 0x1C);
    if b.len() > 0x528 {
        m.set_cinematic_mode(b[0x528] != 0);
    }
    // Every slot, live or not: the exe's writes past the counts are compared too.
    if b.len() == MGR {
        for (i, slot) in m.lines.slots.iter_mut().enumerate() {
            let at = 0x20 + i * 0x20;
            *slot = VoRecord {
                priority: word(b, at) as i32,
                speaker: word(b, at + 4),
                cue: word(b, at + 8),
                voice: word(b, at + 0xC),
                subtitle: b[at + 0x10],
                callback: word(b, at + 0x18),
                args: word(b, at + 0x1C),
            };
        }
        for (i, slot) in m.sequences.slots.iter_mut().enumerate() {
            let at = 0x424 + i * 8;
            *slot = VoSequence { priority: word(b, at) as i32, speaker: word(b, at + 4) };
        }
    }
    m.lines.count = lines;
    m.sequences.count = sequences;
    m
}

/// The manager written back over the case's starting bytes: what the exe's object must hold afterwards.
fn image(m: &VoManager, before: &[u8]) -> Vec<u8> {
    let mut b = before.to_vec();
    for i in 0..3 {
        put(&mut b, 0x10 + 4 * i, m.queue_heads[i]);
    }
    put(&mut b, 0x1C, m.cinematic_handle);
    if b.len() > 0x528 {
        for (i, l) in m.lines.slots.iter().enumerate() {
            let at = 0x20 + i * 0x20;
            put(&mut b, at, l.priority as u32);
            put(&mut b, at + 4, l.speaker);
            put(&mut b, at + 8, l.cue);
            put(&mut b, at + 0xC, l.voice);
            b[at + 0x10] = l.subtitle;
            put(&mut b, at + 0x18, l.callback);
            put(&mut b, at + 0x1C, l.args);
        }
        put(&mut b, 0x420, m.lines.len() as u32);
        for (i, s) in m.sequences.slots.iter().enumerate() {
            put(&mut b, 0x424 + i * 8, s.priority as u32);
            put(&mut b, 0x428 + i * 8, s.speaker);
        }
        put(&mut b, 0x524, m.sequences.len() as u32);
        if m.cinematic_mode() != (before[0x528] != 0) {
            b[0x528] = u8::from(m.cinematic_mode());
        }
    }
    b
}

/// One call out of the manager: the stub's name and the bytes of each thing it was handed.
type Call = (&'static str, Vec<Vec<u8>>);

#[derive(Default)]
struct Recorder {
    calls: Vec<Call>,
}

fn w(v: u32) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

impl VoHost for Recorder {
    fn sound_command(&mut self, c: &VoSoundCommand) {
        self.calls.push(("command", vec![c.bytes().to_vec()]));
    }
    fn talk_event(&mut self, e: &VoTalkEvent) {
        self.calls.push(("talk", vec![e.bytes().to_vec()]));
    }
    fn cinematic_post(&mut self, speaker: u32, name: u32, value: u32) {
        self.calls.push(("post", vec![[w(speaker), w(name), w(value)].concat()]));
    }
    fn show_subtitle(&mut self, index: usize, _line: &VoRecord) {
        self.calls.push(("show", vec![w(MGR_AT + 0x20 + 0x20 * index as u32)]));
    }
    fn clear_subtitle(&mut self) {
        self.calls.push(("lua_push", vec![]));
    }
    fn report(&mut self, callback: u32, args: u32, state: VoState) {
        let text: &[u8] = match state {
            VoState::Cancel => b"cancel\0",
            VoState::Failed => b"failed\0",
        };
        self.calls.push(("report", vec![w(callback), w(args), text.to_vec()]));
    }
    fn subscribe(&mut self, queue: VoQueue) -> u32 {
        let (name, head) = match queue {
            VoQueue::Speakers => ("speakers", 0x1111_1111),
            VoQueue::Speakers2 => ("speakers2", 0x2222_2222),
            VoQueue::Reports => ("reports", 0x3333_3333),
        };
        self.calls.push((name, vec![]));
        head
    }
    fn unsubscribe(&mut self, queue: VoQueue, head: &mut u32) {
        let name = match queue {
            VoQueue::Speakers => "leave_speakers",
            VoQueue::Speakers2 => "leave_speakers2",
            VoQueue::Reports => "leave_reports",
        };
        self.calls.push((name, vec![w(*head)]));
    }
    fn release_cinematic(&mut self, handle: &mut u32) {
        self.calls.push(("release", vec![w(*handle)]));
    }
}

/// The exe's recorded calls in the recorder's shape. The other Lua stubs run inside the same block as `lua_push`,
/// which is called once per block, so they are dropped.
fn exe_calls(v: &Vectors, c: &Case, output: usize) -> Vec<(String, Vec<Vec<u8>>)> {
    v.calls(c.index as usize, output)
        .expect("calls decode")
        .into_iter()
        .filter(|k| !["lua_nil", "lua_get", "lua_is", "lua_call"].contains(&k.stub.as_str()))
        .map(|k| {
            let args = if k.stub == "lua_push" {
                vec![]
            } else {
                k.args
                    .iter()
                    .map(|a| if a.bytes.is_empty() { w(a.word) } else { a.bytes.clone() })
                    .collect()
            };
            (k.stub, args)
        })
        .collect()
}

fn port_calls(r: &Recorder) -> Vec<(String, Vec<Vec<u8>>)> {
    r.calls.iter().map(|(n, a)| ((*n).to_string(), a.clone())).collect()
}

fn al(c: &Case, output: usize) -> bool {
    c.output_u32(output) & 0xFF != 0
}

#[test]
fn fn_00515af0_find_line() {
    let v = load(include_str!("fn_vectors/00515af0.vec"), "0x00515af0");
    for c in &v.cases {
        let m = manager(c, &c.inputs[0]);
        let got = m.find_line(c.input_u32(1), c.input_u32(2)).map_or(-1, |i| i as i32);
        assert_eq!(got, c.output_u32(0) as i32, "case {}", c.index);
    }
}

#[test]
fn fn_00515b20_can_start_line() {
    let v = load(include_str!("fn_vectors/00515b20.vec"), "0x00515b20");
    for c in &v.cases {
        let m = manager(c, &c.inputs[0]);
        assert_eq!(m.can_start_line(c.input_u32(1) as i32, c.input_u32(2)), al(c, 0), "case {}", c.index);
        assert_eq!(image(&m, &c.inputs[0]), c.outputs[1], "case {}", c.index);
    }
}

#[test]
fn fn_00515710_subscribe_queues() {
    let v = load(include_str!("fn_vectors/00515710.vec"), "0x00515710");
    for c in &v.cases {
        let before = &c.inputs[0];
        assert_eq!(before.len(), 0x20, "case {}", c.index);
        let mut m = manager(c, before);
        let mut host = Recorder::default();
        m.subscribe_queues(&mut host);
        assert_eq!(port_calls(&host), exe_calls(&v, c, 0), "case {}", c.index);
        assert_eq!(image(&m, before), c.outputs[1], "case {}", c.index);
    }
}

#[test]
fn fn_00515740_unsubscribe_queues() {
    let v = load(include_str!("fn_vectors/00515740.vec"), "0x00515740");
    for c in &v.cases {
        let before = &c.inputs[0];
        assert_eq!(before.len(), MGR, "case {}", c.index);
        let mut m = manager(c, before);
        let mut host = Recorder::default();
        m.unsubscribe_queues(&mut host);
        assert_eq!(port_calls(&host), exe_calls(&v, c, 0), "case {}", c.index);
        assert_eq!(image(&m, before), c.outputs[1], "case {}", c.index);
    }
}

#[test]
fn fn_00515780_reset_lines() {
    let v = load(include_str!("fn_vectors/00515780.vec"), "0x00515780");
    for c in &v.cases {
        let before = &c.inputs[0];
        let mut m = manager(c, before);
        let mut host = Recorder::default();
        m.reset_lines(&mut host);
        assert_eq!(port_calls(&host), exe_calls(&v, c, 0), "case {}", c.index);
        assert_eq!(image(&m, before), c.outputs[1], "case {}", c.index);
    }
}

#[test]
fn fn_005157b0_line_started() {
    let v = load(include_str!("fn_vectors/005157b0.vec"), "0x005157b0");
    for c in &v.cases {
        // The spec gives no counts: the exe indexes the table without reading them.
        let mut b = c.inputs[0].clone();
        put(&mut b, 0x420, 2);
        put(&mut b, 0x524, 0);
        let m = manager(c, &b);
        let mut host = Recorder::default();
        m.line_started(c.input_u32(1) as usize, &mut host);
        assert_eq!(port_calls(&host), exe_calls(&v, c, 0), "case {}", c.index);
    }
}

#[test]
fn fn_005158c0_stop_line_but_the_lua_block() {
    let v = load(include_str!("fn_vectors/005158c0.vec"), "0x005158c0");
    for c in &v.cases {
        let before = &c.inputs[0];
        let m = manager(c, before);
        let mut host = Recorder::default();
        m.stop_line(c.input_u32(4) as i32, &mut host);
        assert_eq!(port_calls(&host), exe_calls(&v, c, 0), "case {}", c.index);
        assert_eq!(image(&m, before), c.outputs[1], "case {}", c.index);
    }
}

/// Run a method that returns `al`, calls out and rewrites the table, over a vectors file capturing
/// `eax, calls, out:mgr`.
fn check(text: &str, function: &str, run: impl Fn(&mut VoManager, &Case, &mut Recorder) -> bool) {
    let v = load(text, function);
    for c in &v.cases {
        let before = &c.inputs[0];
        assert_eq!(before.len(), MGR, "case {}", c.index);
        let mut m = manager(c, before);
        let mut host = Recorder::default();
        let got = run(&mut m, c, &mut host);
        assert_eq!(got, al(c, 0), "case {}: al", c.index);
        assert_eq!(port_calls(&host), exe_calls(&v, c, 1), "case {}: calls", c.index);
        assert_eq!(image(&m, before), c.outputs[2], "case {}: table", c.index);
    }
}

#[test]
fn fn_005150d0_cancel_lines_but_the_lua_block() {
    check(include_str!("fn_vectors/005150d0.vec"), "0x005150d0", |m, c, h| {
        m.cancel_lines(c.input_u32(1), c.input_u32(2), h)
    });
}

#[test]
fn fn_005151a0_cancel_all_lines_but_the_lua_block() {
    check(include_str!("fn_vectors/005151a0.vec"), "0x005151a0", |m, _, h| m.cancel_all_lines(h));
}

#[test]
fn fn_00515630_add_sequence_but_the_lua_block() {
    check(include_str!("fn_vectors/00515630.vec"), "0x00515630", |m, c, h| {
        m.add_sequence(c.input_u32(1) as i32, c.input_u32(2), h)
    });
}

#[test]
fn fn_00515000_cue_line_but_the_lua_block() {
    check(include_str!("fn_vectors/00515000.vec"), "0x00515000", |m, c, h| {
        let line = VoRecord {
            priority: c.input_u32(1) as i32,
            speaker: c.input_u32(2),
            cue: c.input_u32(3),
            voice: 0,
            subtitle: c.inputs[6][0],
            callback: c.input_u32(4),
            args: c.input_u32(5),
        };
        m.cue_line(line, h)
    });
}

#[test]
fn fn_005156a0_remove_sequence() {
    let v = load(include_str!("fn_vectors/005156a0.vec"), "0x005156a0");
    for c in &v.cases {
        let before = &c.inputs[0];
        let mut m = manager(c, before);
        assert_eq!(m.remove_sequence(c.input_u32(1) as i32, c.input_u32(2)), al(c, 0), "case {}", c.index);
        assert_eq!(image(&m, before), c.outputs[1], "case {}", c.index);
    }
}

#[test]
fn fn_00515850_cut_lines_but_the_lua_block() {
    let v = load(include_str!("fn_vectors/00515850.vec"), "0x00515850");
    for c in &v.cases {
        let before = &c.inputs[0];
        let mut m = manager(c, before);
        let mut host = Recorder::default();
        m.cut_lines(c.input_u32(1), c.input_u32(2) as i32, &mut host);
        assert_eq!(port_calls(&host), exe_calls(&v, c, 0), "case {}: calls", c.index);
        assert_eq!(image(&m, before), c.outputs[1], "case {}: table", c.index);
    }
}
