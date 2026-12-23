//! The command performer and the cue reports of the source music against the exe's own bytes: each test reads the
//! vectors file that `mercs2_probe fn-vectors` wrote for its spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`) and feeds
//! the same inputs to the port's own item. The specs that jump through SecuROM slots are run with `--dump` of the
//! mid-mission capture.

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};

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
}

use mercs2_audio::engine::{drop_ended_cues, CueHandle, ObjectCue, ReportedCue};
use mercs2_audio::music::{command_request, player_case, post_reports, CommandGate, CueReport, EngineEvent, PlayerCase, SoundQueues};
use support::{load, word};

/// The reports a test posts, and nothing else.
#[derive(Default)]
struct Posted(Vec<CueReport>);

impl SoundQueues for Posted {
    fn post(&mut self, _: EngineEvent) {
        panic!("no command is posted here");
    }
    fn take_command(&mut self, _: u32) -> Result<Option<EngineEvent>, String> {
        Err("no command is read here".into())
    }
    fn post_report(&mut self, report: CueReport) {
        self.0.push(report);
    }
    fn take_report(&mut self, _: u32) -> Result<Option<CueReport>, String> {
        Err("no report is read here".into())
    }
}

fn gate_of(object: &[u8], keep: u32) -> CommandGate {
    CommandGate { bytes: object[..16].try_into().expect("sixteen bytes"), keep }
}

/// `0x005FD5B0` against `CommandGate::refuses`: the whole of `eax`.
#[test]
fn fn_005fd5b0_command_gate() {
    let v = load(include_str!("fn_vectors/005fd5b0.vec"), "0x005fd5b0", 164);
    let (mut zero, mut standing, mut passed, mut muted) = (0, 0, 0, 0);
    for c in &v.cases {
        let gate = gate_of(&c.inputs[0], c.input_u32(3));
        let (category, cue) = (c.input_u32(1), c.input_u32(2));
        let refused = gate.refuses(category, cue).expect("a category the object holds");
        assert_eq!(c.output_u32(0), u32::from(refused), "case {}: category {category} cue {cue:#x}", c.index);
        if cue == 0 {
            zero += 1;
        } else if gate.bytes[0xA] != 0 {
            standing += usize::from(refused);
        } else if refused {
            muted += 1;
        } else {
            passed += 1;
        }
    }
    assert!(zero > 0 && standing > 0 && passed > 0 && muted > 0, "{zero} {standing} {passed} {muted}");
}

/// `0x005FD760` against `command_request`: whether the player is asked (`0x00607510`) and with what, and whether a
/// category 6 start is counted (`0x005FFF60`), which the port names and does not run.
#[test]
fn fn_005fd760_command_request() {
    let v = load(include_str!("fn_vectors/005fd760.vec"), "0x005fd760", 176);
    let (mut asked, mut nothing, mut counted) = ([0usize; 5], 0, 0);
    for c in &v.cases {
        let record: [u8; 0x1C] = c.inputs[0][..].try_into().expect("a record");
        let command = EngineEvent::from_record(&record);
        let gate = gate_of(&c.inputs[1], c.input_u32(2));
        let request = command_request(&command, &gate).expect("a category the object holds");
        let calls = v.calls(c.index as usize, 0).expect("calls decode");
        let asked_of: Vec<Vec<u32>> =
            calls.iter().filter(|k| k.stub == "request").map(|k| k.args.iter().map(|a| a.word).collect()).collect();
        let want: Vec<Vec<u32>> = request
            .iter()
            .map(|r| vec![r.key, c.input_u32(3), r.op, r.cue, r.category, u32::from(r.flag), r.param, r.value.to_bits()])
            .collect();
        assert_eq!(asked_of, want, "case {}: {command:?}", c.index);
        let count = calls.iter().filter(|k| k.stub == "count").count();
        let port_counts = request.is_some_and(|r| r.op == 0 && r.category == 6);
        assert_eq!(count, usize::from(port_counts), "case {}: the count of category 6", c.index);
        assert_eq!(calls.len(), asked_of.len() + count, "case {}: no other call", c.index);
        counted += count;
        match request {
            Some(r) => asked[r.op as usize] += 1,
            None => nothing += 1,
        }
    }
    assert!(asked.iter().all(|&n| n > 0) && nothing > 0 && counted > 0, "{asked:?} {nothing} {counted}");
}

/// `0x00607610` against `player_case`: the callee each request's operation runs, with its key and cue. Operations 3 and
/// 4 look the key up among the object records first and call nothing without one.
#[test]
fn fn_00607610_player_cases_part() {
    let v = load(include_str!("fn_vectors/00607610.vec"), "0x00607610", 111);
    let mut seen = std::collections::BTreeSet::new();
    let (mut ignored, mut unrecorded) = (0, 0);
    for c in &v.cases {
        let count = word(&c.inputs[2], 4);
        assert!(count <= 3, "case {}: count {count}", c.index);
        let records = [word(&c.inputs[6], 0), word(&c.inputs[7], 0)];
        let mut want: Vec<(&str, Vec<u32>)> = Vec::new();
        for i in 0..count as usize {
            let at = |o: usize| word(&c.inputs[3], 0x28 * i + o);
            let (key, cue) = (at(4), at(8));
            let case = player_case(at(0));
            let record = records.contains(&key);
            match case {
                Some(PlayerCase::Start) => want.push(("start", vec![key, cue])),
                Some(PlayerCase::Stop) => want.push(("stop", vec![key, cue])),
                Some(PlayerCase::Case603480) => want.push(("other", vec![key])),
                Some(PlayerCase::StopEndless) if record => want.push(("endless", vec![0, 0, 1])),
                Some(PlayerCase::HoldResume) if record => want.push(("hold", vec![cue])),
                Some(PlayerCase::StopEndless | PlayerCase::HoldResume) => unrecorded += 1,
                None => ignored += 1,
            }
            seen.extend(case.map(|k| k as u8));
        }
        let calls = v.calls(c.index as usize, 0).expect("calls decode");
        // The words the port decides: the start's key and cue; the record handed to the last two is the exe's own.
        let got: Vec<(&str, Vec<u32>)> = calls
            .iter()
            .map(|k| {
                let words: Vec<u32> = k.args.iter().map(|a| a.word).collect();
                let kept = match k.stub.as_str() {
                    "start" => words[..2].to_vec(),
                    "endless" | "hold" => words[1..].to_vec(),
                    _ => words,
                };
                (k.stub.as_str(), kept)
            })
            .collect();
        assert_eq!(got, want, "case {}", c.index);
    }
    assert!(seen.len() == 5 && ignored > 0 && unrecorded > 0, "{seen:?} {ignored} {unrecorded}");
}

/// `0x00607B90` against `post_reports`: the records posted, in order, from the player's list.
#[test]
fn fn_00607b90_post_reports() {
    let v = load(include_str!("fn_vectors/00607b90.vec"), "0x00607b90", 112);
    let mut most = 0;
    for c in &v.cases {
        let count = word(&c.inputs[0], 0x158) as i32;
        assert!(count <= 3, "case {}: count {count}", c.index);
        // The player's list: `{key, cue, status, handle, category}`.
        let mut listed: Vec<CueReport> = (0..count.max(0) as usize)
            .map(|i| {
                let at = |k: usize| word(&c.inputs[1], 20 * i + 4 * k);
                CueReport { key: at(0), cue: at(1), status: at(2), handle: at(3), category: at(4) }
            })
            .collect();
        most = most.max(listed.len());
        let mut queues = Posted::default();
        post_reports(&mut listed, &mut queues);
        assert!(listed.is_empty());
        let calls = v.calls(c.index as usize, 0).expect("calls decode");
        let posted: Vec<Vec<u8>> = calls.iter().map(|k| k.args[0].bytes.clone()).collect();
        let want: Vec<Vec<u8>> = queues.0.iter().map(|r| r.record().to_vec()).collect();
        assert_eq!(posted, want, "case {}", c.index);
    }
    assert_eq!(most, 3);
}

/// The exe's list record of a report.
fn listed_record(r: &CueReport) -> Vec<u8> {
    [r.key, r.cue, r.status, r.handle, r.category].iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// `0x00603C10`'s report against `CueReport::of_start`: the list and its count, with an instance (the first file) and
/// without one (the second), with the flag set and clear.
#[test]
fn fn_00603c10_start_report() {
    let made = load(include_str!("fn_vectors/00603c10.vec"), "0x00603c10", 95);
    let none = load(include_str!("fn_vectors/00603c10_none.vec"), "0x00603c10", 79);
    // The case's inputs: the record, the list's words and its bytes before.
    for (v, record_at, list_at, instance_at) in [(&made, 6, 10, Some(8)), (&none, 6, 8, None)] {
        let (mut listed, mut silent) = (0, 0);
        for c in &v.cases {
            let (cue, category, flag) = (c.input_u32(1), c.input_u32(2), c.input_u32(3));
            let key = word(&c.inputs[record_at], 0);
            let mut count = word(&c.inputs[list_at], 4);
            let mut list = c.inputs[list_at + 1].clone();
            if flag & 0xFF != 0 {
                let handle = instance_at.map(|i: usize| word(&c.inputs[i], 8));
                let report = CueReport::of_start(key, cue, category, handle);
                assert!(count < 2, "case {}: count {count}", c.index);
                let at = 20 * count as usize;
                list[at..at + 20].copy_from_slice(&listed_record(&report));
                count += 1;
                listed += 1;
            } else {
                silent += 1;
            }
            assert_eq!(c.output_u32(0), count, "case {}: the count", c.index);
            assert_eq!(c.outputs[1], list, "case {}: the list", c.index);
        }
        assert!(listed > 0 && silent > 0, "{listed} {silent}");
    }
}

/// `0x006036C0`'s walk of a record's links against `drop_ended_cues`: which links leave and the end reports listed.
/// An instance is playing when the first of the two with its handle has a state other than 2.
#[test]
fn fn_006036c0_drop_ended_cues() {
    let v = load(include_str!("fn_vectors/006036c0.vec"), "0x006036c0", 128);
    let (mut all_left, mut two_stayed, mut silent, mut reports) = (0, 0, 0, 0);
    for c in &v.cases {
        let key = word(&c.inputs[2], 0);
        let instances: Vec<(u32, u32)> = [11, 12].iter().map(|&i| (word(&c.inputs[i], 0x14C), word(&c.inputs[i], 0x164))).collect();
        let playing = |h: CueHandle| instances.iter().find(|(handle, _)| *handle == h.0).is_some_and(|&(_, state)| state != 2);
        let mut cues = Vec::new();
        let mut reported = Vec::new();
        for link in &c.inputs[3..6] {
            let (cue, handle, category) = (word(link, 0), CueHandle(word(link, 8)), word(link, 0x10));
            cues.push(ObjectCue { cue, handle, held: false });
            if link[0xC] != 0 {
                reported.push(ReportedCue { handle, key, cue, category });
            }
        }
        // Each started cue has a handle of its own, so the three links do.
        let links: Vec<u32> = cues.iter().map(|l| l.handle.0).collect();
        assert!(links[0] != links[1] && links[1] != links[2] && links[0] != links[2], "case {}: {links:?}", c.index);
        let mut kept = cues.clone();
        let mut listed = Vec::new();
        drop_ended_cues(key, &mut kept, &mut reported, playing, &mut listed);
        for (i, link) in cues.iter().enumerate() {
            let stays = kept.iter().any(|k| k.handle == link.handle);
            let data = word(&c.outputs[2 + i], 0);
            assert_eq!(data != 0, stays, "case {}: link {i} stays", c.index);
            if stays {
                assert_eq!(data, word(&c.inputs[3 + i], 0x1C), "case {}: link {i} node as it was", c.index);
            }
        }
        assert_eq!(c.output_u32(0), listed.len() as u32, "case {}: the report count", c.index);
        let mut list = c.inputs[16].clone();
        for (i, report) in listed.iter().enumerate() {
            list[20 * i..20 * i + 20].copy_from_slice(&listed_record(report));
        }
        assert_eq!(c.outputs[1], list, "case {}: the reports", c.index);
        let stayed = (0..3).filter(|&i| word(&c.outputs[2 + i], 0) != 0).count();
        assert_eq!(c.output_u32(5), stayed as u32, "case {}: the record's link count", c.index);
        all_left += usize::from(stayed == 0);
        // Two instances: at most two links stay.
        two_stayed += usize::from(stayed == 2);
        silent += usize::from(stayed < 3 && listed.is_empty());
        reports += listed.len();
    }
    assert!(all_left > 0 && two_stayed > 0 && silent > 0 && reports > 0, "{all_left} {two_stayed} {silent} {reports}");
}
