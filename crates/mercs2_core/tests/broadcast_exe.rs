//! `mercs2_core::broadcast` against the exe: `broadcast/queue_table.tsv` is the exe's own post / consume /
//! compact / subscribe bodies run on the mid-mission capture (`20261021_chris-jacobs-mid-mission`) through the
//! N10 emulator, step by step, with the queue state after each step (generator: the AI runtime notes'
//! `gen/queue_table.py`).
//!
//! - `ai`: the AI message ring as the capture holds it (10 records waiting for channel 2), then
//!   `FUN_004CEBA0` / `FUN_00423D10` steps: u16 masks, 12-byte records.
//! - `cmd`: the entity command queue (empty, channel 0 subscribed), then `FUN_004BDEE0` / `FUN_00406F20` /
//!   `FUN_00407040` steps: u8 masks, 24-byte records. `FUN_00406F20` copies one record per call.
//! - `wev`: the weapon event queue `0x01271990` (empty, channels 0..8 subscribed), then `FUN_00520DB0` /
//!   `FUN_004F4050` / `FUN_004F4190` steps: u16 masks, 16-byte records `{weapon, hash, 0, character}`;
//!   `guard` rows set or clear its guard byte `0x01276190` and the exe's post and read run under it.
//!
//! Every step's return value, copied records and the full state after it must match.

use mercs2_core::broadcast::{BroadcastQueue, Channel, ChannelMask, Posted};

struct Row {
    queue: String,
    op: String,
    args: String,
    ret: String,
    out: Vec<Vec<u32>>,
    count: usize,
    reg: u32,
    pend: Vec<i32>,
    recs: Vec<(u32, Vec<u32>)>,
}

/// A `name value` field; the `initial` rows write a bare `-` for the step fields they have none of.
fn field<'a>(f: &'a str, name: &str) -> &'a str {
    if f == "-" {
        return "";
    }
    f.strip_prefix(name).unwrap_or_else(|| panic!("field {f:?} is not `{name}`")).trim_start()
}

fn words(s: &str) -> Vec<u32> {
    s.split('.').map(|w| u32::from_str_radix(w, 16).unwrap_or_else(|e| panic!("{w}: {e}"))).collect()
}

fn rows() -> Vec<Row> {
    include_str!("broadcast/queue_table.tsv")
        .lines()
        .map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            assert_eq!(c.len(), 9, "{l}");
            let out = field(c[4], "out");
            let recs = field(c[8], "recs");
            Row {
                queue: c[0].into(),
                op: c[1].into(),
                args: c[2].into(),
                ret: field(c[3], "ret").into(),
                out: if out.is_empty() || out == "-" { Vec::new() } else { out.split(' ').map(words).collect() },
                count: field(c[5], "count").parse().unwrap(),
                reg: u32::from_str_radix(field(c[6], "reg"), 16).unwrap(),
                pend: field(c[7], "pend").split(',').map(|p| p.parse().unwrap()).collect(),
                recs: if recs.is_empty() {
                    Vec::new()
                } else {
                    recs.split(' ')
                        .map(|r| {
                            let (m, w) = r.split_once(':').unwrap();
                            (u32::from_str_radix(m, 16).unwrap(), words(w))
                        })
                        .collect()
                },
            }
        })
        .collect()
}

fn check<const N: usize, M: ChannelMask + Into<u32> + TryFrom<u32>>(q: &BroadcastQueue<[u32; N], M>, r: &Row, step: usize)
where
    <M as TryFrom<u32>>::Error: std::fmt::Debug,
{
    let at = format!("{} step {step} ({} {})", r.queue, r.op, r.args);
    assert_eq!(q.len(), r.count, "{at}: count");
    assert_eq!(q.subscribed().into(), r.reg, "{at}: subscribed set");
    assert_eq!(q.pending(), &r.pend[..], "{at}: pending");
    let got: Vec<(u32, Vec<u32>)> = q.records().iter().map(|(rec, m)| ((*m).into(), rec.to_vec())).collect();
    assert_eq!(got, r.recs, "{at}: records");
}

fn run<const N: usize, M: ChannelMask + Into<u32> + TryFrom<u32>>(name: &str, ops: &[Row])
where
    <M as TryFrom<u32>>::Error: std::fmt::Debug,
{
    let init = &ops[0];
    assert_eq!(init.op, "initial", "{name}: the first row is the capture's state");
    let rec = |w: &[u32]| -> [u32; N] { w.try_into().unwrap_or_else(|_| panic!("{name}: a record of {} words", w.len())) };
    let mut q = BroadcastQueue::<[u32; N], M>::from_state(
        init.recs.iter().map(|(m, w)| (rec(w), M::try_from(*m).unwrap())).collect(),
        M::try_from(init.reg).unwrap(),
        init.pend.clone(),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    check(&q, init, 0);
    let mut guarded = false;
    for (i, r) in ops.iter().enumerate().skip(1) {
        match r.op.as_str() {
            "post" => {
                let want = if guarded { Posted::Closed } else { Posted::Queued };
                assert_eq!(q.post(rec(&words(&r.args))), want, "{name} step {i}");
            }
            "guard" => {
                guarded = r.args == "1";
                if guarded {
                    q.close();
                } else {
                    q.open();
                }
            }
            "consume" => {
                let mut a = r.args.split(' ');
                assert_eq!(a.next(), Some("ch"));
                let ch: u32 = a.next().unwrap().parse().unwrap();
                assert_eq!(a.next(), Some("cap"));
                // `None`: the command queue's FUN_00406F20 copies one record per call.
                let cap = match a.next().unwrap() {
                    "None" => 1,
                    n => n.parse().unwrap(),
                };
                let mut out = vec![[0u32; N]; cap];
                let n = q.consume(Channel(ch), &mut out);
                assert_eq!(n.to_string(), r.ret, "{name} step {i}: copied");
                let got: Vec<Vec<u32>> = out[..n].iter().map(|o| o.to_vec()).collect();
                assert_eq!(got, r.out, "{name} step {i}: the records copied");
            }
            "subscribe" => {
                let ch = q.subscribe().unwrap_or_else(|| panic!("{name} step {i}: no free channel"));
                // The exe returns ~index.
                assert_eq!(format!("{:08x}", !ch.0), r.ret, "{name} step {i}: the handle");
            }
            other => panic!("{name} step {i}: unknown op {other}"),
        }
        check(&q, r, i);
    }
}

#[test]
fn the_ai_ring_reads_as_the_exe_does() {
    let all = rows();
    let ops: Vec<Row> = all.into_iter().filter(|r| r.queue == "ai").collect();
    assert_eq!(ops.len(), 8);
    run::<3, u16>("ai", &ops);
}

#[test]
fn the_command_queue_reads_as_the_exe_does() {
    let all = rows();
    let ops: Vec<Row> = all.into_iter().filter(|r| r.queue == "cmd").collect();
    assert_eq!(ops.len(), 11);
    run::<6, u8>("cmd", &ops);
}

#[test]
fn the_weapon_event_queue_reads_as_the_exe_does() {
    let all = rows();
    let ops: Vec<Row> = all.into_iter().filter(|r| r.queue == "wev").collect();
    assert_eq!(ops.len(), 22);
    run::<4, u16>("wev", &ops);
}
