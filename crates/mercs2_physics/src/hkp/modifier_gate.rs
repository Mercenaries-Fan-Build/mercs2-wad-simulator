//! Table gates of the constraint modifier chain's Jacobian build (G-M2: the island step's dispatch `0x8FD4E0`
//! with `FUN_00A1C940`'s soft-contact (0x17) and mass-changer (0x18) cases over the contact builder
//! `FUN_00A209B0`) and of the solve and export over the stream it writes (G-M3: `FUN_00A2F840`, `FUN_00A3CE20`),
//! against the exe's bytes run in the notes emulator.
//!
//! The generator is the notes repo's
//! [`vehicle_bodies/gate/car_modifier.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_modifier.py)
//! `build`: on eight contact managers of `20261021_chris-jacobs-flying-winch` (1, 2, 3, 4, 6, 7, 16 and 20 points,
//! one with the fixed body as A) it runs `0xA209B0(atom, q, 1, &w)` for no chain and `0xA1C940(head, 0x30, q, &w)`
//! for six chains (0x18 both ways round, 0x17 with the plant's factors and with A > 1, 0x17 over 0x18, 0x18 over
//! 0x17), with the accumulators the exe's `0x8EDCF0` builds for the manager's dynamic body and the fixed one
//! (`cap`) or a second dynamic body (`dyn`), and dataA as held, all 1.0 (`clamp`) or with a NaN distance and a NaN
//! dataA (`nan`). q is the new-game capture's job query, which [`QueryIn::new`] reproduces (checked here). Every row
//! ran twice under two fills of the stack, the schema buffer, the chain atoms' and q's unwritten bytes, with equal
//! outputs, and wrote nothing but the schema, dataA and the atom's info. A record's words are those its writer
//! writes; an opcode-1 header's first word is held as its two low bytes (the rest is the buffer's residue plus
//! FLT_EPSILON, which no reader reads).

use std::collections::HashMap;

use super::contact::{ConstraintModifier, ContactManager, ContactPoint, ContactPointProperties};
use super::solver::{build_constraint, tag, Accumulator, AccumulatorKind, QueryIn, SchemaRecord};
use super::world::World;

const BASE: &str = include_str!("gate_data/modifier/build_base_WI.tsv");
const ROWS: &str = include_str!("gate_data/modifier/build_rows_WI.tsv");

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn words(s: &str) -> Vec<u32> {
    s.split(',').map(hex).collect()
}

fn table(text: &str) -> Vec<HashMap<String, String>> {
    let mut lines = text.lines().filter(|l| !l.starts_with('#'));
    let head: Vec<&str> = lines.next().expect("a header line").split('\t').collect();
    lines.map(|l| head.iter().zip(l.split('\t')).map(|(k, v)| (k.to_string(), v.to_string())).collect()).collect()
}

/// An accumulator from its 32 words (`+0x00` type, `+0x01` identity, `+0x04` deactivation class).
fn accumulator(w: &[u32]) -> Accumulator {
    let f = |k: usize| [0, 1, 2, 3].map(|j| f32::from_bits(w[4 * k + j]));
    let kind = match w[0] & 0xFF {
        0 => AccumulatorKind::Dynamic { deactivation_class: w[1] as u8 },
        1 => AccumulatorKind::Fixed,
        t => panic!("accumulator type {t}"),
    };
    Accumulator { kind, matrix_is_identity: (w[0] >> 8) & 0xFF != 0, linear_velocity: f(1), angular_velocity: f(2), inv_inertia_and_mass: f(3), sum_linear_velocity: f(4), rotation: [f(5), f(6), f(7)] }
}

/// The chain text of the tables: `type:A:B` head first, `-` for none.
fn chain(s: &str) -> Vec<ConstraintModifier> {
    if s == "-" {
        return Vec::new();
    }
    s.split(',')
        .map(|a| {
            let p: Vec<u32> = a.split(':').map(hex).collect();
            let (factor_a, factor_b) = (f32::from_bits(p[1]), f32::from_bits(p[2]));
            match p[0] {
                0x17 => ConstraintModifier::SoftContact { factor_a, factor_b },
                0x18 => ConstraintModifier::MassChanger { factor_a, factor_b },
                t => panic!("atom type {t:#X}"),
            }
        })
        .collect()
}

/// One manager of the base table, as the port holds it.
struct Base {
    instance: u32,
    atom_at: u32,
    props_at: u32,
    manager: ContactManager,
    acc: HashMap<&'static str, (Vec<Accumulator>, (usize, usize))>,
    q: QueryIn,
}

fn base(r: &HashMap<String, String>) -> Base {
    let n: usize = r["n"].parse().expect("n");
    let mut m = ContactManager::new(0, 1, 1);
    m.atom.num_reserved_contact_points = r["reserved"].parse().expect("reserved");
    let info = words(&r["info"]);
    m.atom.info_flags = info[0] as u16;
    m.atom.info_index = info[1] as u16;
    m.atom.info_data = std::array::from_fn(|k| f32::from_bits(info[2 + k]));
    let pts = words(&r["points"]);
    let props = words(&r["properties"]);
    for k in 0..n {
        let v = |o: usize| [0, 1, 2, 3].map(|j| f32::from_bits(pts[8 * k + o + j]));
        m.atom.points.push(ContactPoint { position: v(0), separating_normal: v(4) });
        let p = &props[5 * k..5 * k + 5];
        m.atom.properties.push(ContactPointProperties {
            impulse: f32::from_bits(p[0]),
            solver_data: f32::from_bits(p[1]),
            user_data: p[2],
            friction: p[3] as u8,
            restitution: (p[3] >> 8) as u8,
            max_impulse: (p[3] >> 16) as u8,
            flags: (p[3] >> 24) as u8,
            data_a: f32::from_bits(p[4]),
        });
    }
    let mut acc = HashMap::new();
    for (key, idx) in [("cap", "idx_cap"), ("dyn", "idx_dyn")] {
        let pair: Vec<Vec<u32>> = r[&format!("acc_{key}")].split(';').map(words).collect();
        let ix: Vec<usize> = r[idx].split(',').map(|s| s.parse().expect("index")).collect();
        let mut accs = vec![Accumulator::fixed(); 3];
        accs[ix[0]] = accumulator(&pair[0]);
        accs[ix[1]] = accumulator(&pair[1]);
        acc.insert(key, (accs, (ix[0], ix[1])));
    }
    let q = words(&r["q"]).into_iter().map(f32::from_bits).collect::<Vec<_>>();
    let q = QueryIn {
        sub_delta_time: q[0],
        micro_sub_delta_time: q[1],
        sub_inv_delta_time: q[2],
        frame_delta_time: q[3],
        frame_inv_delta_time: q[4],
        inv_num_steps: q[5],
        friction_max_factor: q[6],
        rhs_factor: q[7],
        virt_mass_factor: q[8],
        friction_rhs_factor: q[9],
        tau: q[10],
        damping: q[11],
    };
    Base { instance: hex(&r["instance"]), atom_at: hex(&r["atom"]), props_at: hex(&r["props"]), manager: m, acc, q }
}

/// The port's schema in the table's text: each record's words, an opcode-1 header as its byte 1, the two
/// accumulator indices, `+8` and `+0xC`.
fn schema_text(schema: &[SchemaRecord], b: &Base) -> String {
    schema_text_of(schema, &[b])
}

/// [`schema_text`] with the records' manager indices into `bases`.
fn schema_text_of(schema: &[SchemaRecord], bases: &[&Base]) -> String {
    let w = |xs: &[f32]| xs.iter().map(|x| format!("{:08X}", x.to_bits())).collect::<Vec<_>>().join(":");
    let info = |m: usize| bases[m].atom_at + 0x18;
    schema
        .iter()
        .map(|r| match r {
            SchemaRecord::Header { acc_a, acc_b, manager } => format!("1:14:{:08X}:{:08X}:{:08X}", acc_a | acc_b << 16, bases[*manager].props_at, bases[*manager].instance),
            SchemaRecord::ModifierHeader { acc_a, acc_b, manager } => format!("1:00:{:08X}:00000000:{:08X}", acc_a | acc_b << 16, bases[*manager].instance),
            SchemaRecord::Single { opcode, row } => format!("{opcode:X}:{}", w(row)),
            SchemaRecord::Pair(row) => format!("13:{}", w(row)),
            SchemaRecord::Friction { row, manager } => format!("15:{}:{:08X}", w(row), info(*manager)),
            SchemaRecord::Rolling { row, manager } => format!("16:{}:{:08X}", w(row), info(*manager)),
            SchemaRecord::InvMasses { a, b } => format!("17:{}:{}", w(a), w(b)),
            joint => panic!("a contact's build wrote {joint:?}"),
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// The data variants the generator applies before the build.
fn apply_data(m: &mut ContactManager, data: &str) {
    match data {
        "cap" => {}
        "clamp" | "nan" => {
            for p in &mut m.atom.properties {
                p.data_a = 1.0;
            }
            if data == "nan" {
                m.atom.points[0].separating_normal[3] = f32::from_bits(0x7FC0_0000);
                if let Some(p) = m.atom.properties.get_mut(1) {
                    p.data_a = f32::from_bits(0x7FC0_0001);
                }
            }
        }
        d => panic!("data variant {d:?}"),
    }
}

/// One row through the port: (schema, dataA, info) in the table's text.
fn run(b: &Base, chain: Vec<ConstraintModifier>, acc: &str, data: &str) -> (String, String, String) {
    let mut m = b.manager.clone();
    m.modifiers = chain;
    apply_data(&mut m, data);
    let (accs, ab) = &b.acc[acc];
    let mut schema = Vec::new();
    build_constraint(&mut m, 0, &b.q, accs, *ab, &mut schema);
    let data_a = m.atom.properties.iter().map(|p| format!("{:08X}", p.data_a.to_bits())).collect::<Vec<_>>().join(",");
    let a = &m.atom;
    let info = [format!("{:04X}", a.info_flags), format!("{:04X}", a.info_index)].into_iter().chain(a.info_data.iter().map(|x| format!("{:08X}", x.to_bits()))).collect::<Vec<_>>().join(",");
    (schema_text(&schema, b), data_a, info)
}

/// G-M2: every row's schema records (tags included), each point's dataA and the atom's info after the build are
/// the port's [`build_constraint`]. The table's q is the new-game job query [`QueryIn::new`] reproduces from that
/// capture's world and step. Controls (pinned): the restore record untagged, and each mass changer's and soft
/// contact's factors swapped. The `nan` rows (a NaN distance, a NaN dataA) show the soft contact's ordered `>`:
/// a store on an unordered compare would leave other words there.
#[test]
fn the_modifier_build_is_the_exes() {
    let mut world = World { current_psi_time: f32::from_bits(0x4263_B9B8), ..World::default() };
    let step = world.step_begin(f32::from_bits(0x3C88_164F), &mut []);
    let q = QueryIn::new(&world.solver_info, &step);
    let bases: HashMap<u32, Base> = table(BASE).iter().map(|r| (hex(&r["manager"]), base(r))).collect();
    assert_eq!(bases.len(), 8);
    for b in bases.values() {
        assert_eq!(b.q, q, "the table's query is the new-game job's, which QueryIn::new reproduces");
    }
    let rows = table(ROWS);
    assert_eq!(rows.len(), 272);
    let (mut untagged, mut swapped, mut by_chain) = (0, 0, HashMap::<String, usize>::new());
    for r in &rows {
        let b = &bases[&hex(&r["manager"])];
        let ch = chain(&r["chain"]);
        let got = run(b, ch.clone(), &r["acc"], &r["data"]);
        let want = (r["schema"].clone(), r["dataA"].clone(), r["info"].clone());
        assert_eq!(got, want, "manager {} chain {} acc {} data {}", r["manager"], r["chain"], r["acc"], r["data"]);
        *by_chain.entry(r["chain"].clone()).or_default() += 1;
        // Control: the restore record's first word left untagged.
        let mut m = b.manager.clone();
        m.modifiers = ch.clone();
        apply_data(&mut m, &r["data"]);
        let (accs, ab) = &b.acc[r["acc"].as_str()];
        let mut schema = Vec::new();
        build_constraint(&mut m, 0, &b.q, accs, *ab, &mut schema);
        if let Some(SchemaRecord::InvMasses { a, .. }) = schema.iter_mut().rev().find(|r| matches!(r, SchemaRecord::InvMasses { .. })) {
            let orig = accs[ab.0].inv_inertia_and_mass[0];
            assert_eq!(a[0].to_bits(), tag(orig, 0x17).to_bits());
            a[0] = orig;
            untagged += usize::from(schema_text(&schema, b) != r["schema"]);
        }
        // Control: every modifier's factors swapped.
        let swap: Vec<ConstraintModifier> = ch
            .iter()
            .map(|m| match *m {
                ConstraintModifier::SoftContact { factor_a, factor_b } => ConstraintModifier::SoftContact { factor_a: factor_b, factor_b: factor_a },
                ConstraintModifier::MassChanger { factor_a, factor_b } => ConstraintModifier::MassChanger { factor_a: factor_b, factor_b: factor_a },
            })
            .collect();
        if !swap.is_empty() {
            swapped += usize::from(run(b, swap, &r["acc"], &r["data"]) != want);
        }
    }
    println!("[modifier-build] rows {} by chain {by_chain:?}; controls: restore untagged {untagged}, factors swapped {swapped}", rows.len());
    assert_eq!((untagged, swapped), (128, 224), "the pinned counts: every row with a mass changer, every row with a chain");
}

/// The words of a solved accumulator from `+0x10` (velocities, inverse inertia and mass, the sums, the rows).
fn accumulator_words(a: &Accumulator) -> Vec<String> {
    let mut v = Vec::new();
    for lane in [a.linear_velocity, a.angular_velocity, a.inv_inertia_and_mass, a.sum_linear_velocity, a.rotation[0], a.rotation[1], a.rotation[2]] {
        v.extend(lane.iter().map(|x| format!("{:08X}", x.to_bits())));
    }
    v
}

/// One two-body island of the solve table through the port, with a hook on the schema before the solve: (schema,
/// accumulators, elemTemp, properties, info) in the table's text.
fn solve_island(x: &Base, y: &Base, ch: Vec<ConstraintModifier>, base_words: &[String], edit: impl Fn(&mut Vec<SchemaRecord>)) -> [String; 5] {
    use super::slab::Slab;
    use super::solver::{export, solve, ExportTargets};
    let mut world = World { current_psi_time: f32::from_bits(0x4263_B9B8), ..World::default() };
    let step = world.step_begin(f32::from_bits(0x3C88_164F), &mut []);
    let mut acc = x.acc["dyn"].0.clone();
    assert_eq!(x.acc["dyn"].1, (1, 2));
    let mut managers = Slab::default();
    let mut mx = x.manager.clone();
    mx.modifiers = ch;
    let ix = managers.insert(mx);
    let iy = managers.insert(y.manager.clone());
    let mut schema = Vec::new();
    build_constraint(&mut managers[ix], ix, &x.q, &acc, (1, 2), &mut schema);
    build_constraint(&mut managers[iy], iy, &y.q, &acc, (1, 0), &mut schema);
    let text = schema_text_of(&schema, &[x, y]);
    edit(&mut schema);
    let mut elem = vec![0.0f32; schema.iter().map(SchemaRecord::elem_temps).sum()];
    solve(&world.solver_info, &step, &schema, &mut acc, &mut elem);
    export(&world.solver_info, &step, &elem, &schema, &acc, ExportTargets { managers: &mut managers, joints: &mut Slab::default(), chains: &mut Slab::default() });
    let mut accs = accumulator_words(&acc[0]);
    for (k, a) in acc[1..].iter().enumerate() {
        accs.extend(base_words[32 * k..32 * k + 4].iter().cloned());
        accs.extend(accumulator_words(a));
    }
    let hexes = |v: Vec<f32>| v.iter().map(|x| format!("{:08X}", x.to_bits())).collect::<Vec<_>>().join(",");
    let props = [ix, iy].iter().flat_map(|&m| managers[m].atom.properties.iter().flat_map(|p| [p.impulse, p.solver_data]).collect::<Vec<_>>()).collect();
    let info = [ix, iy].iter().flat_map(|&m| managers[m].atom.info_data[1..7].to_vec()).collect();
    [text, accs.join(","), hexes(elem), hexes(props), hexes(info)]
}

/// G-M3, the solve: `gate_data/modifier/solve_WI.tsv` (the generator's `solve`): three two-body islands of the
/// flying-winch capture's managers, each X's atom built with one of the seven chains on accumulators (1, 2) and
/// then Y's atom with none on (1, 0), so Y's rows act on accumulator 1 after X's restore record; then the exe's
/// solver `0xA2F840(si, schemas, accumulators, elemTemp)` (the new-game capture's solver info, which
/// [`World`] reproduces) and export `0xA3CE20`, each run under two fills. Every row's schema, the three
/// accumulators after the solve (from `+0x10`; accumulators 1 and 2 with their first four words as built),
/// elemTemp, every point's impulse and solverData and each atom's friction results are the port's
/// [`super::solver::solve`] and [`super::solver::export`]. Controls (pinned): the solve with the
/// [`SchemaRecord::InvMasses`] records left out (all 12 mass-changer rows differ), and with the restore record's
/// opcode byte cleared (8 of the 12 then differ in impulses or friction results: Y's rows, after X's restore
/// record, read accumulator 1's tagged inverse inertia x).
#[test]
fn the_modifier_solve_is_the_exes() {
    let bases: HashMap<u32, Base> = table(BASE).iter().map(|r| (hex(&r["manager"]), base(r))).collect();
    let base_rows: HashMap<u32, HashMap<String, String>> = table(BASE).into_iter().map(|r| (hex(&r["manager"]), r)).collect();
    let rows = table(include_str!("gate_data/modifier/solve_WI.tsv"));
    assert_eq!(rows.len(), 21);
    let (mut skipped, mut untagged) = (0, 0);
    for r in &rows {
        let (x, y) = (&bases[&hex(&r["x"])], &bases[&hex(&r["y"])]);
        let words: Vec<String> = base_rows[&hex(&r["x"])]["acc_dyn"].split(';').flat_map(|s| s.split(',').map(str::to_string).collect::<Vec<_>>()).collect();
        let want = [r["schema"].clone(), r["accumulators"].clone(), r["elem"].clone(), r["props"].clone(), r["info"].clone()];
        let got = solve_island(x, y, chain(&r["chain"]), &words, |_| {});
        for (k, name) in ["schema", "accumulators", "elem", "props", "info"].iter().enumerate() {
            assert_eq!(got[k], want[k], "x {} y {} chain {}: {name}", r["x"], r["y"], r["chain"]);
        }
        let no_inv = solve_island(x, y, chain(&r["chain"]), &words, |s| s.retain(|r| !matches!(r, SchemaRecord::InvMasses { .. })));
        skipped += usize::from(no_inv[1..] != want[1..]);
        let plain = solve_island(x, y, chain(&r["chain"]), &words, |s| {
            if let Some(SchemaRecord::InvMasses { a, .. }) = s.iter_mut().rev().find(|r| matches!(r, SchemaRecord::InvMasses { .. })) {
                a[0] = f32::from_bits(a[0].to_bits() & !0xFF);
            }
        });
        // elemTemp, properties and friction results only: a difference there is a row reading the tag.
        untagged += usize::from(plain[2..] != want[2..]);
    }
    println!("[modifier-solve] rows {}; controls: InvMasses left out {skipped}, restore untagged (impulses differ) {untagged}", rows.len());
    assert_eq!((skipped, untagged), (12, 8), "the pinned counts");
}
