//! Gate: `Event.Boundary`'s state machine against the PC v1.0 exe, step by step.
//!
//! `gate_data/boundary_sequence_v10.tsv` was written by `handoff/parity/ws-events3/gen_boundary_sequence.py`: the exe's
//! parse (`FUN_005F3A40`), test (`FUN_005F3CE0`) through the runtime wrapper (`0x02475570`, the capture's slot target),
//! and fire (`FUN_005F3DF0`) run in the notes emulator on the new-game capture. Each row is one step: the parse's
//! flags, or one tick's test result, flags and (when it fired) the handler's arguments. The inputs the emulator was
//! fed (the Lua arguments, the transform of each guid at that tick, the roster) are in the same row.
//!
//! The port is driven with the same inputs and must give the same answer on every row. The negative control clears
//! bit0 at creation (the reading of the PC parse that the decompile suggests, which the bytes do not show): it must
//! disagree on the rows that start inside.

use std::cell::RefCell;
use std::collections::HashMap;

use mercs2_formats::lineregion::LineShape;
use mercs2_script::boundary::{BoundaryRecord, BoundaryWorld, RosterSlot};

const REGION: u64 = 0x0013_6949;

/// The region's placed polygon, from `gate_data/boundary_region_vza_beach.tsv` (the asset's ten points, placed at the
/// entity's X and Z with f32 adds, as `LineShape::place` does). The table stores every float as its bits.
fn region_shape() -> LineShape {
    let text = include_str!("../gate_data/boundary_region_vza_beach.tsv");
    let mut kind = None;
    let mut entity_x = None;
    let mut entity_z = None;
    let mut local: Vec<[f32; 2]> = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
        let c: Vec<&str> = line.split('\t').collect();
        match c[0] {
            "kind" => kind = Some(c[1].parse::<u16>().expect("kind")),
            "entity_x_bits" => entity_x = Some(f32_bits(c[1])),
            "entity_z_bits" => entity_z = Some(f32_bits(c[1])),
            "point" => local.push([f32_bits(c[1]), f32_bits(c[2])]),
            other => panic!("unknown region line {other:?}"),
        }
    }
    assert_eq!(local.len(), 10, "region_vza_beach has ten points");
    LineShape::place(kind.expect("kind"), &local, entity_x.expect("entity_x"), entity_z.expect("entity_z"))
}

fn f32_bits(s: &str) -> f32 {
    f32::from_bits(u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?} is not f32 bits: {e}")))
}

fn hex(s: &str) -> u64 {
    u64::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?} is not hex: {e}"))
}

/// The entity's position as the exe's transform holds it for a tick's `I` (inside) or `O` (outside). Y is the entity's
/// Y, which the polygon does not read; X is the placed origin, and `O` is 400 m east of it.
fn point(inside: bool) -> [f32; 3] {
    let x = -1470.06f32;
    let y = -31.254549f32;
    let z = 2678.8455f32;
    if inside {
        [x, y, z]
    } else {
        [x + 400.0, y, z]
    }
}

/// One row of the table.
#[derive(Clone, Debug)]
struct Row {
    seq: String,
    step: String,
    subject: String,
    action: String,
    roster: String,
    pos: String,
    eax: u8,
    w: u16,
    fired: String,
    string: String,
    subject_pushed: String,
    region_pushed: String,
    w_after: u16,
}

fn load() -> Vec<Vec<Row>> {
    let text = include_str!("../gate_data/boundary_sequence_v10.tsv");
    let mut seqs: Vec<Vec<Row>> = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
        let c: Vec<&str> = line.split('\t').collect();
        if c[0] == "seq" {
            continue;
        }
        assert_eq!(c.len(), 13, "a row of thirteen columns: {line:?}");
        let row = Row {
            seq: c[0].into(),
            step: c[1].into(),
            subject: c[2].into(),
            action: c[3].into(),
            roster: c[4].into(),
            pos: c[5].into(),
            eax: c[6].parse().expect("eax"),
            w: hex(c[7]) as u16,
            fired: c[8].into(),
            string: c[9].into(),
            subject_pushed: c[10].into(),
            region_pushed: c[11].into(),
            w_after: if c[12] == "-" { 0 } else { hex(c[12]) as u16 },
        };
        if row.step == "parse" {
            seqs.push(vec![row]);
        } else {
            seqs.last_mut().expect("a tick row follows its parse row").push(row);
        }
    }
    seqs
}

/// The sequence's inputs, as the exe's world gave them to the emulator.
struct ScriptedWorld {
    roster: [Option<RosterSlot>; 2],
    positions: RefCell<HashMap<u64, [f32; 3]>>,
    region: LineShape,
}

impl BoundaryWorld for ScriptedWorld {
    fn transform(&self, guid: u64) -> Option<[f32; 3]> {
        if guid == REGION {
            return Some([-1470.06, -31.254549, 2678.8455]);
        }
        self.positions.borrow().get(&guid).copied()
    }
    fn roster_slot(&self, slot: u32) -> Option<RosterSlot> {
        self.roster.get(slot as usize).copied().flatten()
    }
    fn region_shape(&self, region: u64) -> Option<LineShape> {
        (region == REGION).then(|| self.region.clone())
    }
}

/// `guid:flag|guid:flag` (the roster's slot text) → the roster; `-` slots are empty.
fn roster_of(text: &str) -> [Option<RosterSlot>; 2] {
    let mut out = [None, None];
    for (i, part) in text.split('|').enumerate() {
        if part == "-" {
            continue;
        }
        let (guid, joined) = part.split_once(':').expect("slot as guid:joined");
        out[i] = Some(RosterSlot { character: hex(guid), joined: joined == "1" });
    }
    out
}

/// `guid=I|guid=O` for one tick → the inside flag of each track.
fn positions_of(text: &str) -> HashMap<u64, bool> {
    let mut out = HashMap::new();
    if text == "-" {
        return out;
    }
    for part in text.split('|') {
        let (guid, state) = part.split_once('=').expect("track as guid=I/O");
        out.insert(hex(guid), state == "I");
    }
    out
}

fn world_for(setup: &Row) -> ScriptedWorld {
    let positions = positions_of(&setup.pos).into_iter().map(|(g, inside)| (g, point(inside))).collect();
    ScriptedWorld { roster: roster_of(&setup.roster), positions: RefCell::new(positions), region: region_shape() }
}

/// One mismatch: the sequence, the step, and what differs.
fn check_steps(seq: &[Row], rec: &mut BoundaryRecord, world: &ScriptedWorld, mismatches: &mut Vec<String>) -> (usize, usize) {
    let mut fires = 0;
    let mut quiet = 0;
    for step in &seq[1..] {
        *world.positions.borrow_mut() = positions_of(&step.pos).into_iter().map(|(g, inside)| (g, point(inside))).collect();
        let fired = rec.test(world).unwrap_or_else(|e| panic!("{} step {}: the port stops here: {e:?}", step.seq, step.step));
        let got_eax = u8::from(fired);
        if got_eax != step.eax {
            mismatches.push(format!("{} step {}: test {got_eax} vs exe {}", step.seq, step.step, step.eax));
        }
        if (step.fired == "1") != fired {
            mismatches.push(format!("{} step {}: fired {fired} vs exe column {}", step.seq, step.step, step.fired));
        }
        if rec.flags != step.w {
            mismatches.push(format!("{} step {}: flags after test {:#06x} vs exe {:#06x}", step.seq, step.step, rec.flags, step.w));
        }
        if fired {
            fires += 1;
            let args = rec.fire();
            if args.state != step.string {
                mismatches.push(format!("{} step {}: state {:?} vs exe {:?}", step.seq, step.step, args.state, step.string));
            }
            let (subj_val, subj_type) = pushed(&step.subject_pushed);
            let (reg_val, reg_type) = pushed(&step.region_pushed);
            let subj_ok = match args.subject {
                Some(g) => subj_type == 2 && subj_val == g,
                None => subj_type == 0,
            };
            let reg_ok = match args.region {
                Some(g) => reg_type == 2 && reg_val == g,
                None => reg_type == 0,
            };
            if !subj_ok {
                mismatches.push(format!("{} step {}: subject {:?} vs exe {} ", step.seq, step.step, args.subject, step.subject_pushed));
            }
            if !reg_ok {
                mismatches.push(format!("{} step {}: region {:?} vs exe {}", step.seq, step.step, args.region, step.region_pushed));
            }
            if rec.flags != step.w_after {
                mismatches.push(format!("{} step {}: flags after fire {:#06x} vs exe {:#06x}", step.seq, step.step, rec.flags, step.w_after));
            }
        } else {
            quiet += 1;
            if step.string != "-" || step.w_after != step.w {
                mismatches.push(format!("{} step {}: the exe row records a fire state the port did not reach", step.seq, step.step));
            }
        }
    }
    (fires, quiet)
}

/// `0x40000101/2` → (value, type).
fn pushed(text: &str) -> (u64, u8) {
    let (value, ty) = text.split_once('/').expect("value/type");
    (hex(value), ty.parse().expect("type"))
}

#[test]
fn every_step_of_the_exe_sequences_matches_the_port() {
    let seqs = load();
    assert!(seqs.len() >= 20, "the table holds the sequences: {}", seqs.len());
    let mut mismatches = Vec::new();
    let (mut fires, mut quiet, mut parsed) = (0usize, 0usize, 0usize);
    for seq in &seqs {
        let setup = &seq[0];
        let world = world_for(setup);
        let subject = hex(&setup.subject);
        let mut rec = BoundaryRecord::create(&world, subject, REGION, &setup.action, false)
            .unwrap_or_else(|e| panic!("{}: the parse fails: {e:?}", setup.seq));
        parsed += 1;
        if rec.flags != setup.w {
            mismatches.push(format!("{} parse: flags {:#06x} vs exe {:#06x}", setup.seq, rec.flags, setup.w));
        }
        let (f, q) = check_steps(seq, &mut rec, &world, &mut mismatches);
        fires += f;
        quiet += q;
    }
    assert!(mismatches.is_empty(), "{} mismatch(es) against PC v1.0:\n{}", mismatches.len(), mismatches.join("\n"));
    assert!(parsed >= 20 && fires > 0 && quiet > 0, "the table must show both answers: {parsed} sequences, {fires} fires, {quiet} quiet");
}

/// Negative control: the reading that clears bit0 at creation (what the decompile's `& 0xFFFE` suggests) disagrees with
/// the exe on the sequences that start inside, so the gate would catch it.
#[test]
fn negative_control_clearing_bit0_at_creation_disagrees() {
    let mut disagreements = 0;
    for seq in &load() {
        let setup = &seq[0];
        if setup.w & 1 == 0 {
            continue;
        }
        let world = world_for(setup);
        let mut rec = BoundaryRecord::create(&world, hex(&setup.subject), REGION, &setup.action, false).expect("the parse");
        rec.flags &= !1;
        let mut ignored = Vec::new();
        check_steps(seq, &mut rec, &world, &mut ignored);
        disagreements += ignored.len();
    }
    assert!(disagreements > 0, "the variant must disagree with the exe on some row");
}
