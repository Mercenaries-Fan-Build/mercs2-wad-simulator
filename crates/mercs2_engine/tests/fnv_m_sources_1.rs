//! The sound system's command and cue report queues against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for its spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`) and feeds the same inputs
//! to the port's own queue. A queue is given and compared as its head (`{count, mask byte, 8 subscriber counts}`), the
//! first four flag bytes and the first four slots, all the specs' cases reach. The specs that jump through SecuROM slots
//! are run with `--dump` of the mid-mission capture.

mod support {
    use mercs2_engine::subscriber_queue::{Layout, SubscriberQueue};
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file, check it is for `function` and the image above, and that every row returned.
    pub fn load(text: &str, function: &str, rows: usize) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        assert_eq!(v.cases.len(), rows, "rows");
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// Put a case's head, flags and slots (inputs `at`, `at + 1`, `at + 2`) into a queue.
    pub fn fill<L: Layout>(q: &mut SubscriberQueue<L>, c: &Case, at: usize)
    where
        L::Slot: AsMut<[u8]>,
    {
        let head = &c.inputs[at];
        q.count = word(head, 0) as i32;
        q.mask = u16::from(head[4]);
        for (k, p) in q.pending.iter_mut().enumerate() {
            *p = word(head, 8 + 4 * k) as i32;
        }
        for i in 0..4 {
            q.flags[i] = u16::from(c.inputs[at + 1][i]);
            let slot = q.slots[i].as_mut();
            let size = slot.len();
            slot.copy_from_slice(&c.inputs[at + 2][size * i..size * (i + 1)]);
        }
    }

    /// Compare a queue with a case's captured head, flags and slots (outputs `at`, `at + 1`, `at + 2`).
    pub fn check<L: Layout>(q: &SubscriberQueue<L>, c: &Case, at: usize)
    where
        L::Slot: AsRef<[u8]>,
    {
        let mut head = vec![0u8; 40];
        head[..4].copy_from_slice(&q.count.to_le_bytes());
        head[4..6].copy_from_slice(&q.mask.to_le_bytes());
        for (k, p) in q.pending.iter().enumerate() {
            head[8 + 4 * k..12 + 4 * k].copy_from_slice(&p.to_le_bytes());
        }
        assert_eq!(c.outputs[at], head, "case {}: the head", c.index);
        let flags: Vec<u8> = q.flags[..4].iter().map(|&f| f as u8).collect();
        assert_eq!(c.outputs[at + 1], flags, "case {}: the flags", c.index);
        let slots: Vec<u8> = q.slots[..4].iter().flat_map(|s| s.as_ref().to_vec()).collect();
        assert_eq!(c.outputs[at + 2], slots, "case {}: the slots", c.index);
    }
}

use mercs2_audio::music::{command_request, take_commands, CommandGate, EngineEvent, SoundQueues, SourceMusicBlock};
use mercs2_engine::subscriber_queue::sound::{SoundQueuesState, CommandQueue, ReportQueue};
use support::{check, fill, load, word};

/// `0x00446340` against the command queue's post.
#[test]
fn fn_00446340_command_post() {
    let v = load(include_str!("fn_vectors/00446340.vec"), "0x00446340", 133);
    let (mut posted, mut dropped, mut gated) = (0, 0, 0);
    for c in &v.cases {
        let mut q = CommandQueue::default();
        fill(&mut q, c, 2);
        q.gate = c.inputs[1][0] != 0;
        let went = q.post(&c.inputs[0][..].try_into().expect("a record"));
        check(&q, c, 0);
        posted += usize::from(went);
        gated += usize::from(q.gate);
        dropped += usize::from(!went && !q.gate);
    }
    assert!(posted > 0 && dropped > 0 && gated > 0, "{posted} {dropped} {gated}");
}

/// `0x005FADF0` against the cue report queue's post.
#[test]
fn fn_005fadf0_report_post() {
    let v = load(include_str!("fn_vectors/005fadf0.vec"), "0x005fadf0", 133);
    let (mut posted, mut dropped, mut gated) = (0, 0, 0);
    for c in &v.cases {
        let mut q = ReportQueue::default();
        fill(&mut q, c, 2);
        q.gate = c.inputs[1][0] != 0;
        let went = q.post(&c.inputs[0][..].try_into().expect("a record"));
        check(&q, c, 0);
        posted += usize::from(went);
        gated += usize::from(q.gate);
        dropped += usize::from(!went && !q.gate);
    }
    assert!(posted > 0 && dropped > 0 && gated > 0, "{posted} {dropped} {gated}");
}

/// `0x0058C7C0` against `SoundQueuesState::take_command`: the answer, the buffer (untouched when nothing is taken) and the
/// queue, with the handle 0 and with a subscriber's.
#[test]
fn fn_0058c7c0_command_pop() {
    let v = load(include_str!("fn_vectors/0058c7c0.vec"), "0x0058c7c0", 362);
    let (mut taken, mut unsubscribed, mut cleared) = (0, 0, 0);
    for c in &v.cases {
        let handle = c.input_u32(0);
        let mut queues = SoundQueuesState::default();
        fill(&mut queues.commands, c, 3);
        queues.commands.gate = c.inputs[2][0] != 0;
        let mask_before = queues.commands.mask;
        let got = queues.take_command(handle).expect("a handle a subscribe answers, or 0");
        assert_eq!(c.output_u32(0), u32::from(got.is_some()), "case {}: the answer", c.index);
        // The record the port answers carries no padding: compare its bytes, and the three after the flag with the slot.
        match got {
            Some(command) => {
                assert_eq!(c.outputs[1][..0x19], command.record()[..0x19], "case {}: the buffer", c.index);
                let from = (0..4).find(|&i| c.inputs[5][28 * i..28 * i + 0x19] == command.record()[..0x19]).expect("a slot of the window");
                assert_eq!(c.outputs[1][0x19..], c.inputs[5][28 * from + 0x19..28 * from + 28], "case {}: the padding", c.index);
                taken += 1;
            }
            None => assert!(c.outputs[1].iter().all(|&b| b == 0xCD), "case {}: the buffer is untouched", c.index),
        }
        check(&queues.commands, c, 2);
        unsubscribed += usize::from(handle == 0);
        cleared += usize::from(handle == 0 && mask_before != 0 && queues.commands.mask == 0);
    }
    assert!(taken > 0 && unsubscribed > 0 && cleared > 0, "{taken} {unsubscribed} {cleared}");
}

/// `0x004F2320`, asked for one slot, against `SoundQueuesState::take_report`.
#[test]
fn fn_004f2320_report_pop() {
    let v = load(include_str!("fn_vectors/004f2320.vec"), "0x004f2320", 362);
    let (mut taken, mut cleared) = (0, 0);
    for c in &v.cases {
        let handle = c.input_u32(0);
        let mut queues = SoundQueuesState::default();
        fill(&mut queues.reports, c, 4);
        queues.reports.gate = c.inputs[3][0] != 0;
        let mask_before = queues.reports.mask;
        let got = queues.take_report(handle).expect("a handle a subscribe answers, or 0");
        assert_eq!(c.output_u32(0), u32::from(got.is_some()), "case {}: the answer", c.index);
        match got {
            Some(report) => {
                assert_eq!(c.outputs[1], report.record(), "case {}: the buffer", c.index);
                taken += 1;
            }
            None => assert!(c.outputs[1].iter().all(|&b| b == 0xCD), "case {}: the buffer is untouched", c.index),
        }
        check(&queues.reports, c, 2);
        cleared += usize::from(handle == 0 && mask_before != 0 && queues.reports.mask == 0);
    }
    assert!(taken > 0 && cleared > 0, "{taken} {cleared}");
}

/// `0x0058C910` against the command queue's unsubscribe.
#[test]
fn fn_0058c910_command_unsubscribe() {
    let v = load(include_str!("fn_vectors/0058c910.vec"), "0x0058c910", 255);
    let (mut left, mut compacted) = (0, 0);
    for c in &v.cases {
        let mut handle = word(&c.inputs[0], 0);
        let mut q = CommandQueue::default();
        fill(&mut q, c, 1);
        let count = q.count;
        q.unsubscribe(&mut handle).expect("a handle a subscribe answers, or 0");
        assert_eq!(c.output_u32(0), handle, "case {}: the handle's word", c.index);
        check(&q, c, 1);
        left += usize::from(word(&c.inputs[0], 0) != 0);
        compacted += usize::from(q.count < count);
    }
    assert!(left > 0 && compacted > 0, "{left} {compacted}");
}

/// `0x004F2490` against the cue report queue's unsubscribe.
#[test]
fn fn_004f2490_report_unsubscribe() {
    let v = load(include_str!("fn_vectors/004f2490.vec"), "0x004f2490", 255);
    let (mut left, mut compacted) = (0, 0);
    for c in &v.cases {
        let mut handle = word(&c.inputs[0], 0);
        let mut q = ReportQueue::default();
        fill(&mut q, c, 1);
        let count = q.count;
        q.unsubscribe(&mut handle).expect("a handle a subscribe answers, or 0");
        assert_eq!(c.output_u32(0), handle, "case {}: the handle's word", c.index);
        check(&q, c, 1);
        left += usize::from(word(&c.inputs[0], 0) != 0);
        compacted += usize::from(q.count < count);
    }
    assert!(left > 0 && compacted > 0, "{left} {compacted}");
}

/// `0x005FA280` against `SoundQueuesState::start`: the two queues' subscribes. The exe also gives the performer's
/// message handle (`+0`, the stub's answer) and subscribes another report reader, which the spec gives a handle already.
#[test]
fn fn_005fa280_start_part() {
    let v = load(include_str!("fn_vectors/005fa280.vec"), "0x005fa280", 83);
    let (mut both, mut neither) = (0, 0);
    for c in &v.cases {
        let perf = &c.inputs[2];
        let mut queues = SoundQueuesState::default();
        let mut block = SourceMusicBlock::initial();
        block.report_reader = word(&c.inputs[4], 0);
        queues.command_reader = word(perf, 4);
        queues.commands.mask = u16::from(c.inputs[5][0]);
        queues.reports.mask = u16::from(c.inputs[6][0]);
        let (had_report, had_command) = (block.report_reader != 0, queues.command_reader != 0);
        queues.start(&mut block);
        assert_eq!(c.output_u32(0), block.report_reader, "case {}: the report reader", c.index);
        let mut want = perf.clone();
        want[..4].copy_from_slice(&0x44u32.to_le_bytes());
        want[4..8].copy_from_slice(&queues.command_reader.to_le_bytes());
        assert_eq!(c.outputs[1], want, "case {}: the performer", c.index);
        assert_eq!(c.output_u32(2), u32::from(queues.commands.mask), "case {}: the command mask", c.index);
        assert_eq!(c.output_u32(3), u32::from(queues.reports.mask), "case {}: the report mask", c.index);
        both += usize::from(!had_report && !had_command);
        neither += usize::from(had_report && had_command);
    }
    assert!(both > 0 && neither > 0, "{both} {neither}");
}

/// `0x005FA320` against `SoundQueuesState::stop`: the two queues' unsubscribes. The exe also unsubscribes the message
/// reader (a stub) and the report reader at `[this+0x60]+0xC` (0 in every case).
#[test]
fn fn_005fa320_stop_part() {
    let v = load(include_str!("fn_vectors/005fa320.vec"), "0x005fa320", 84);
    let (mut left, mut idle) = (0, 0);
    for c in &v.cases {
        let perf = &c.inputs[2];
        let mut queues = SoundQueuesState::default();
        let mut block = SourceMusicBlock::initial();
        block.report_reader = word(&c.inputs[4], 0);
        queues.command_reader = word(perf, 4);
        fill(&mut queues.commands, c, 5);
        fill(&mut queues.reports, c, 8);
        let had = block.report_reader != 0 || queues.command_reader != 0;
        queues.stop(&mut block).expect("handles a subscribe answers, or 0");
        assert_eq!(c.output_u32(0), block.report_reader, "case {}: the report reader", c.index);
        let mut want = perf.clone();
        want[4..8].copy_from_slice(&queues.command_reader.to_le_bytes());
        assert_eq!(c.outputs[1], want, "case {}: the performer", c.index);
        check(&queues.commands, c, 2);
        check(&queues.reports, c, 5);
        left += usize::from(had);
        idle += usize::from(!had);
    }
    assert!(left > 0 && idle > 0, "{left} {idle}");
}

/// `0x005FD5F0`'s command loop against `take_commands` over the command queue, each command through `command_request`:
/// the requests made of the player, in order, and the queue the loop leaves.
#[test]
fn fn_005fd5f0_command_loop_part() {
    let v = load(include_str!("fn_vectors/005fd5f0.vec"), "0x005fd5f0", 173);
    let (mut none, mut several) = (0, 0);
    for c in &v.cases {
        let reader = word(&c.inputs[0], 4);
        let gate = CommandGate { bytes: c.inputs[1][..16].try_into().expect("sixteen bytes"), keep: c.input_u32(2) };
        let player = word(&c.inputs[3], 0);
        let mut queues = SoundQueuesState::default();
        fill(&mut queues.commands, c, 4);
        let mut commands: Vec<EngineEvent> = Vec::new();
        take_commands(&mut queues, reader, |command| commands.push(command)).expect("a handle a subscribe answers, or 0");
        check(&queues.commands, c, 1);
        let want: Vec<Vec<u32>> = commands
            .iter()
            .filter_map(|command| command_request(command, &gate).expect("a category the object holds"))
            .map(|r| vec![r.key, player, r.op, r.cue, r.category, u32::from(r.flag), r.param, r.value.to_bits()])
            .collect();
        let calls = v.calls(c.index as usize, 0).expect("calls decode");
        assert_eq!(calls.first().map(|k| k.stub.as_str()), Some("messages"), "case {}: the message queue first", c.index);
        // The flag is pushed as a word of which the exe writes one byte and `0x00607510` reads one (`0x006075C4`); the
        // three above it are whatever the stack held.
        let asked: Vec<Vec<u32>> = calls
            .iter()
            .filter(|k| k.stub == "request")
            .map(|k| k.args.iter().enumerate().map(|(i, a)| if i == 5 { a.word & 0xFF } else { a.word }).collect())
            .collect();
        assert_eq!(asked, want, "case {}", c.index);
        none += usize::from(asked.is_empty());
        several += usize::from(asked.len() > 1);
    }
    assert!(none > 0 && several > 0, "{none} {several}");
}
