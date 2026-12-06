//! New file (one reason): gate P25 has its own table and runner. The cell grid `[0xDCEC30]` and the 10 Hz counter
//! ([`mercs2_population::cell_grid`]) against the exe's own bytes run on the mid-mission capture.
//!
//! The table `gate_data/p25_cell_grid.tsv` is written by the notes repo's
//! `docs/reverse_engineer/population_spawner/gates/p25_cell_grid_emu.py` (its docstring has the row layout): the
//! capture's grid (50 non-zero cells), then per case the inputs and what the exe left.

use mercs2_population::{floor_to_int, CellGrid, GridTunables, TenHz};

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn f(s: &str) -> f32 {
    f32::from_bits(hex(s))
}

fn num<T: std::str::FromStr>(s: &str) -> T
where
    T::Err: std::fmt::Debug,
{
    s.parse().unwrap_or_else(|e| panic!("{s:?}: {e:?}"))
}

fn point(r: &[&str]) -> [f32; 3] {
    [f(r[0]), f(r[1]), f(r[2])]
}

/// The capture's grid with `diff` (`-`, or `cell=byte,...`) applied.
fn grid_after(cap: &[u8; 0x400], diff: &str) -> [u8; 0x400] {
    let mut g = *cap;
    if diff != "-" {
        for kv in diff.split(',') {
            let (k, v) = kv.split_once('=').unwrap_or_else(|| panic!("{kv:?}"));
            g[num::<usize>(k)] = num(v);
        }
    }
    g
}

struct Counts {
    start: usize,
    cell: usize,
    nine: usize,
    raise: usize,
    write: usize,
    decay: usize,
    tick: usize,
    tenhz: usize,
}

/// Runs the table: every row's port result equals the exe's. Returns the row counts, and how many writes and decays
/// changed the capture's grid.
fn run(text: &str) -> (Counts, usize, usize) {
    let rows: Vec<Vec<&str>> = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').collect()).collect();
    let c = &rows[0];
    assert_eq!(c[0], "capture", "the capture row first");
    let mut cap = [0u8; 0x400];
    for (i, b) in cap.iter_mut().enumerate() {
        *b = u8::from_str_radix(&c[11][2 * i..2 * i + 2], 16).unwrap();
    }
    assert_eq!(cap.iter().filter(|&&b| b != 0).count(), 50, "the mid-mission grid's 50 cells");
    let grid = CellGrid {
        enabled: hex(c[2]),
        span: f(c[3]),
        scale: f(c[4]),
        offset: f(c[5]),
        dwords: hex(c[6]) as i32,
        period: hex(c[7]) as i32,
        counter: hex(c[8]) as i32,
        bytes: cap,
    };
    let (thousand, lag) = (f(c[9]), f(c[10]));
    let mut n = Counts { start: 0, cell: 0, nine: 0, raise: 0, write: 0, decay: 0, tick: 0, tenhz: 0 };
    let (mut writes_changed, mut decays_changed) = (0, 0);
    for r in &rows[1..] {
        let name = r[1];
        match r[0] {
            "start" => {
                let mut g = grid.clone();
                g.start(&GridTunables { enabled: num(r[2]), period: num(r[3]), span: f(r[4]) }, thousand);
                let got = [g.span.to_bits(), g.scale.to_bits(), g.offset.to_bits(), g.dwords as u32, g.period as u32, g.counter as u32];
                let want: Vec<u32> = r[5..11].iter().map(|s| hex(s)).collect();
                assert_eq!(got.as_slice(), want.as_slice(), "{name}: span scale offset dwords period counter");
                assert_eq!(u8::from(g.bytes.iter().all(|&b| b == 0)), num::<u8>(r[11]), "{name}: the cells cleared");
                n.start += 1;
            }
            "cell" => {
                assert_eq!(grid.cell(point(&r[2..5])), num::<u32>(r[5]), "{name}: 0x4E0650");
                n.cell += 1;
            }
            "nine" => {
                let want: Vec<u32> = r[5..14].iter().map(|s| num(s)).collect();
                assert_eq!(grid.nine(point(&r[2..5])).as_slice(), want.as_slice(), "{name}: 0x4E0550");
                n.nine += 1;
            }
            "raise" => {
                let nine: [u32; 9] = std::array::from_fn(|i| num(r[2 + i]));
                let mut g = grid.clone();
                g.raise(&nine, num(r[11]));
                assert_eq!(g.bytes, grid_after(&cap, r[12]), "{name}: 0x4E06E0");
                n.raise += 1;
            }
            "write" => {
                let mut g = grid.clone();
                g.enabled = num(r[2]);
                let count: i32 = num(r[3]);
                let pts: Vec<[f32; 3]> = match r[4] {
                    "-" => Vec::new(),
                    s => s.split(';').map(|p| point(&p.split(',').collect::<Vec<_>>())).collect(),
                };
                g.write(if count > 0 { &pts[..count as usize] } else { &[] });
                let want = grid_after(&cap, r[5]);
                assert_eq!(g.bytes, want, "{name}: 0x028D2000");
                writes_changed += usize::from(want != cap);
                n.write += 1;
            }
            "decay" => {
                let mut g = grid.clone();
                g.dwords = num(r[2]);
                g.counter = 7;
                g.decay().unwrap_or_else(|e| panic!("{name}: {e}"));
                let want = grid_after(&cap, r[3]);
                assert_eq!((g.bytes, g.counter), (want, num(r[4])), "{name}: 0x4E0510");
                decays_changed += usize::from(want != cap);
                n.decay += 1;
            }
            "tick" => {
                let mut g = grid.clone();
                g.enabled = num(r[2]);
                g.counter = num(r[5]);
                g.period = num(r[6]);
                g.tick(num(r[3]), num(r[4])).unwrap_or_else(|e| panic!("{name}: {e}"));
                assert_eq!((g.bytes, g.counter), (grid_after(&cap, r[7]), num::<u32>(r[8]) as i32), "{name}: 0x502547");
                n.tick += 1;
            }
            "tenhz" => {
                let mut t = TenHz { acc: f(r[2]), ticks: num(r[3]), lagged: 0x1234_5678 };
                t.step(f(r[4]), lag);
                assert_eq!((t.acc.to_bits(), t.ticks, t.lagged), (hex(r[5]), num(r[6]), num(r[7])), "{name}: 0x4DF000");
                n.tenhz += 1;
            }
            k => panic!("row kind {k:?}"),
        }
    }
    (n, writes_changed, decays_changed)
}

#[test]
fn the_cell_grid_matches_the_exe() {
    let (n, writes, decays) = run(include_str!("../gate_data/p25_cell_grid.tsv"));
    println!(
        "P25: start {} cell {} nine {} raise {} write {} ({writes} changed the grid) decay {} ({decays} changed it) tick {} tenhz {}",
        n.start, n.cell, n.nine, n.raise, n.write, n.decay, n.tick, n.tenhz
    );
    assert!(n.start > 0 && n.cell > 0 && n.nine > 0 && n.raise > 0 && n.tick > 0 && n.tenhz > 0);
    assert!(writes > 0 && writes < n.write, "some writes raise cells, some (disabled, no points) do not");
    assert!(decays > 0, "the decay halves the capture's cells");
    assert_eq!(floor_to_int(f32::NAN), i32::MIN);
}
