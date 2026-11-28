//! `FUN_0055D860` (the avoidance stage, agent `+0x918`) against the exe's bytes: `follower/avoid_cases.tsv` holds, for
//! each of the 14 human agents of the mid-mission capture (`20261021_chris-jacobs-mid-mission`) and 56 block states,
//! what the PC bytes did when run in the emulator (generator: the AI runtime notes' `gen/avoid_table.py`): the move
//! vector and the block after, and every call the stage made to the ledge test `0x57C2E0`, the probe `0x55AD10`, the
//! box silhouette `0x57A830` (SecuROM VM entries in both PC builds: recorders there, answering by each case's policy),
//! the world box query `0x404630` (a recorder answering with the capture's real box owners), the owner's vtable
//! `+0xB8` and `0x665AF0` (both executed, their answers tapped). MSVCR80's atan2 and floor and d3dx9_36 ran from the
//! capture's own modules. The port must ask the same questions with the same bits, in the same order, and leave the
//! same vector and block, bit for bit.

use mercs2_ai::avoidance::{owner_is_terrain, AvoidAgent, AvoidBlock, AvoidanceWorld};
use mercs2_core::{BoxOwner, BoxPenetrations, WorldBox};

fn hexes(s: &str) -> Vec<u32> {
    s.split(' ').filter(|w| !w.is_empty()).map(|w| u32::from_str_radix(w, 16).unwrap_or_else(|e| panic!("{w}: {e}"))).collect()
}

fn f(w: u32) -> f32 {
    f32::from_bits(w)
}

fn v3(w: &[u32]) -> [f32; 3] {
    [f(w[0]), f(w[1]), f(w[2])]
}

fn bits3(v: [f32; 3]) -> [u32; 3] {
    v.map(f32::to_bits)
}

struct Call {
    kind: char,
    input: Vec<u32>,
    output: Vec<u32>,
}

/// The exe's calls, replayed in order: each port call must be the next one, with the exe's input bits.
struct Replay {
    calls: Vec<Call>,
    next: usize,
    owners: Vec<BoxOwner>,
}

impl Replay {
    /// The exe's `+0xB8` answers for the owners it reached (the port reads the kind the box query gave instead).
    fn drain_terrain(&mut self) -> Result<(), String> {
        while let Some(c) = self.calls.get(self.next).filter(|c| c.kind == 'K') {
            let g = c.input[0];
            let o = self.owners.iter().find(|o| o.guid == g).ok_or_else(|| format!("+0xB8 on {g:#x}, not an owner of the last box"))?;
            if owner_is_terrain(o.kind) != (c.output[0] != 0) {
                return Err(format!("+0xB8 of {g:#x} (kind {}): exe {}", o.kind, c.output[0]));
            }
            self.next += 1;
        }
        Ok(())
    }

    fn take(&mut self, kind: char, input: &[u32]) -> Result<Vec<u32>, String> {
        self.drain_terrain()?;
        let c = self.calls.get(self.next).ok_or_else(|| format!("the port made a {kind} call the exe did not make"))?;
        if c.kind != kind {
            return Err(format!("call {}: the port made {kind}, the exe {}", self.next, c.kind));
        }
        if c.input != input {
            return Err(format!("call {} ({kind}): port {input:08x?}\n  exe {:08x?}", self.next, c.input));
        }
        self.next += 1;
        Ok(c.output.clone())
    }
}

impl AvoidanceWorld for Replay {
    fn ledge(&mut self, from: [f32; 3], to: [f32; 3]) -> Result<Option<f32>, String> {
        let input: Vec<u32> = bits3(from).into_iter().chain(bits3(to)).collect();
        let o = self.take('L', &input)?;
        Ok((o[0] != 0).then(|| f(o[1])))
    }

    fn probe(&mut self, _agent: &AvoidAgent, heading: f32, distance: f32) -> Result<Option<f32>, String> {
        let o = self.take('P', &[heading.to_bits(), distance.to_bits()])?;
        Ok((o[0] != 0).then(|| f(o[1])))
    }

    fn box_penetrations(&mut self, q: &WorldBox) -> Result<BoxPenetrations, String> {
        let mut input: Vec<u32> = q.size.to_array().map(f32::to_bits).to_vec();
        input.extend(q.matrix.iter().flatten().map(|x| x.to_bits()));
        input.push(q.layer_mask);
        let o = self.take('B', &input)?;
        let owners: Vec<BoxOwner> = (0..o[0] as usize).map(|k| BoxOwner { guid: o[1 + 2 * k], kind: o[2 + 2 * k] as i32 }).collect();
        self.owners = owners.clone();
        Ok(BoxPenetrations { owners, pairs: o[0] })
    }

    fn has_transform(&mut self, guid: u32) -> Result<bool, String> {
        let o = self.take('T', &[guid])?;
        Ok(o[0] != 0)
    }

    fn silhouette(&mut self, guid: u32, pos: [f32; 3], normal: [f32; 3], margin: f32) -> Result<Option<([f32; 3], [f32; 3])>, String> {
        let mut input = vec![guid];
        input.extend(bits3(pos));
        input.extend(bits3(normal));
        input.push(margin.to_bits());
        let o = self.take('S', &input)?;
        Ok((o[0] == 2).then(|| (v3(&o[1..4]), v3(&o[4..7]))))
    }
}

fn block_of(w: &[u32]) -> AvoidBlock {
    AvoidBlock {
        dir: v3(&w[0..3]),
        target: v3(&w[3..6]),
        side_point: v3(&w[6..9]),
        prev_side_point: v3(&w[9..12]),
        hold: f(w[12]),
        turn: f(w[13]),
        age: f(w[14]),
        word40: w[15],
        flags: w[16] as u8,
    }
}

/// The block's 17 words `+0x04..+0x44`, the bytes of `+0x44` above the flag byte taken from `before`.
fn words_of(b: &AvoidBlock, before: &[u32]) -> Vec<u32> {
    let mut w: Vec<u32> = [b.dir, b.target, b.side_point, b.prev_side_point].iter().flat_map(|v| bits3(*v)).collect();
    w.extend([b.hold.to_bits(), b.turn.to_bits(), b.age.to_bits(), b.word40, (before[16] & !0xFF) | u32::from(b.flags)]);
    w
}

#[test]
fn the_avoidance_stage_equals_the_executable() {
    let table = include_str!("follower/avoid_cases.tsv");
    let mut bad = Vec::new();
    let (mut rows, mut moved, mut calls) = (0usize, 0usize, [0usize; 6]);
    let mut agents = std::collections::BTreeSet::new();
    for line in table.lines() {
        let c: Vec<&str> = line.split('\t').collect();
        assert_eq!(c.len(), 8, "row {rows}: {} columns", c.len());
        let name = format!("{} {}", c[1], c[0]);
        let a = hexes(c[2]);
        let agent = AvoidAgent {
            entity: a[0],
            vehicle: a[1],
            pos: v3(&a[2..5]),
            quat: [f(a[5]), f(a[6]), f(a[7]), f(a[8])],
            box_min: v3(&a[9..12]),
            box_max: v3(&a[12..15]),
            normal: v3(&a[15..18]),
            dt: f(a[18]),
        };
        let before = hexes(c[3]);
        let mut block = block_of(&before);
        let mut v = v3(&hexes(c[4]));
        let vout = hexes(c[5]);
        let after = hexes(c[6]);
        let recorded: Vec<Call> = c[7]
            .split(';')
            .filter(|s| !s.is_empty())
            .map(|s| {
                let p: Vec<&str> = s.split('|').collect();
                Call { kind: p[0].chars().next().expect("a call kind"), input: hexes(p[1]), output: hexes(p[2]) }
            })
            .collect();
        for r in &recorded {
            calls["LPBKTS".find(r.kind).unwrap_or_else(|| panic!("{name}: call kind {}", r.kind))] += 1;
        }
        let mut world = Replay { calls: recorded, next: 0, owners: Vec::new() };
        rows += 1;
        agents.insert(c[1].to_string());
        moved += usize::from(c[4] != c[5]);
        let ran = block.update(&agent, &mut v, &mut world).and_then(|()| world.drain_terrain());
        if let Err(e) = ran {
            bad.push(format!("{name}: {e}"));
            continue;
        }
        if world.next != world.calls.len() {
            bad.push(format!("{name}: the port made {} of the exe's {} calls", world.next, world.calls.len()));
            continue;
        }
        if bits3(v).to_vec() != vout {
            bad.push(format!("{name}: vector port {:08x?} exe {vout:08x?}", bits3(v)));
        }
        let got = words_of(&block, &before);
        if got != after {
            bad.push(format!("{name}: block port {got:08x?}\n  exe {after:08x?}"));
        }
    }
    println!("[avoid] {rows} cases on {} agents ({moved} moved the vector), calls L/P/B/K/T/S {calls:?}, {} differ", agents.len(), bad.len());
    assert!(bad.is_empty(), "{} of {rows} cases differ from the exe:\n{}", bad.len(), bad.iter().take(10).cloned().collect::<Vec<_>>().join("\n"));
    assert_eq!(rows, 784, "cases");
    assert_eq!(agents.len(), 14, "agents");
    assert!(calls.iter().all(|&n| n > 0), "a call kind the gate needs is missing: {calls:?}");
}

/// The agent ctor's block writes (x360 `FUN_822BDAD0`): `+0x34` −1.0, `+0x38` 0, `+0x3C` 10.0, the side bits of `+0x40`
/// cleared, `+0x44 & 0xDC` (x360 `& 0x3B`, bits mirrored); the points and the other bits stay as they were.
#[test]
fn the_ctor_reset_writes_its_subset_of_the_block() {
    let m = f(0x7FC0_1234);
    for flags in 0..=255u8 {
        let mut b = AvoidBlock { dir: [m; 3], target: [m; 3], side_point: [m; 3], prev_side_point: [m; 3], hold: m, turn: m, age: m, word40: 0xFFFF_FFFF, flags };
        b.reset();
        assert_eq!((b.hold, b.turn, b.age), (-1.0, 0.0, 10.0));
        assert_eq!(b.word40, 0xFFFF_FFF8);
        assert_eq!(b.flags, flags & 0xDC);
        for p in [b.dir, b.target, b.side_point, b.prev_side_point] {
            assert_eq!(bits3(p), [0x7FC0_1234; 3]);
        }
    }
}
