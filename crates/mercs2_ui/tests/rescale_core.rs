//! Gate G2a: [`mercs2_ui::rescale`] against the exe's own rescale core `0x00627DA0`, executed per widget
//! on three retail memory captures (generator `hud_pda/gates/g2_rescale_emu.py`; `g2/new_game.tsv`,
//! `g2/mid_mission.tsv` and `g2/flying_winch.tsv` are its `g2_rescale_<capture>.tsv` for the
//! `20261103_new-game-first-mission-start`, `20261021_chris-jacobs-mid-mission` and
//! `20261021_chris-jacobs-flying-winch` captures;
//! [`GATES.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/hud_pda/GATES.md)
//! G2a). Each table row holds the inputs the core read, the rect it handed `+0x24`, and the rect the
//! capture held at `+0x40`, every float as its f32 bits.
//!
//! The port must return the emulated bits on every row. The one relaxation: where the emulated value is
//! a NaN, any NaN matches, because the x86 default NaN (`0xFFC00000`) is not the AArch64 one
//! (`0x7FC00000`). On the rows where the emulated rect equals the captured one, the port also equals the
//! captured bits. The rows where they differ are listed by slot; GATES.md names them as the INFERRED
//! cached rects.

use mercs2_ui::{rescale, RescaleInputs};

struct Table {
    name: &'static str,
    text: &'static str,
    rows: usize,
    /// Slots whose captured rect differs from the core's result on the captured inputs.
    stale: &'static [u32],
}

const TABLES: [Table; 3] = [
    Table {
        name: "new game first mission start",
        text: include_str!("g2/new_game.tsv"),
        rows: 372,
        stale: &[226, 227, 228, 229, 230, 231],
    },
    Table {
        name: "mid-mission",
        text: include_str!("g2/mid_mission.tsv"),
        rows: 440,
        stale: &[224, 230],
    },
    Table {
        name: "flying winch",
        text: include_str!("g2/flying_winch.tsv"),
        rows: 447,
        stale: &[224],
    },
];

fn bits4(s: &str) -> [u32; 4] {
    let v: Vec<u32> = s.split(',').map(|h| u32::from_str_radix(h, 16).expect("hex f32 bits")).collect();
    v.try_into().expect("four f32 bits")
}

fn f4(s: &str) -> [f32; 4] {
    bits4(s).map(f32::from_bits)
}

fn same(got: f32, want: u32) -> bool {
    if f32::from_bits(want).is_nan() {
        got.is_nan()
    } else {
        got.to_bits() == want
    }
}

#[test]
fn the_port_returns_the_exe_rescale_bits_on_every_captured_widget() {
    for t in &TABLES {
        let aspect_bits = t
            .text
            .lines()
            .next()
            .and_then(|l| l.split("aspect bits ").nth(1))
            .and_then(|r| r.split_whitespace().next())
            .unwrap_or_else(|| panic!("{}: the header names the aspect bits", t.name));
        let aspect = f32::from_bits(u32::from_str_radix(aspect_bits, 16).expect("aspect bits"));
        let mut lines = t.text.lines().filter(|l| !l.starts_with('#'));
        let header: Vec<&str> = lines.next().expect("column header").split('\t').collect();
        let col = |name: &str| header.iter().position(|h| *h == name).unwrap_or_else(|| panic!("column {name}"));
        let (slot, vp, vw, vh, mode, ha, va, rc, rp, parent, rect, prect, pcorr, emu, cap) = (
            col("slot"),
            col("viewport"),
            col("vp_w"),
            col("vp_h"),
            col("mode"),
            col("hanchor"),
            col("vanchor"),
            col("rescorr"),
            col("relparent"),
            col("parent"),
            col("rect"),
            col("parent_rect"),
            col("parent_corrected"),
            col("emulated"),
            col("captured"),
        );
        let mut rows = 0;
        let mut stale = Vec::new();
        for line in lines {
            let f: Vec<&str> = line.split('\t').collect();
            let num = |i: usize| -> i64 { f[i].parse().unwrap_or_else(|_| panic!("{}: number in column {i}: {line}", t.name)) };
            let has_parent = f[parent] != "0x00000000";
            let inputs = RescaleInputs {
                viewport: (num(vp) >= 0).then(|| [num(vw) as i32 as f32, num(vh) as i32 as f32]),
                aspect,
                rect: f4(f[rect]),
                mode: num(mode) as u32,
                h_anchor: num(ha) as u32,
                v_anchor: num(va) as u32,
                resolution_correction: num(rc) != 0,
                parent_frames: (num(rp) != 0 && has_parent).then(|| (f4(f[prect]), f4(f[pcorr]))),
            };
            let got = rescale(&inputs);
            let want = bits4(f[emu]);
            assert!(
                got.iter().zip(want).all(|(g, w)| same(*g, w)),
                "{} slot {}: port {:08X?} vs the exe's core {:08X?}; inputs {inputs:?}",
                t.name,
                f[slot],
                got.map(f32::to_bits),
                want
            );
            let captured = bits4(f[cap]);
            if want == captured {
                assert!(got.iter().zip(captured).all(|(g, w)| same(*g, w)), "{} slot {}: port vs captured", t.name, f[slot]);
            } else {
                stale.push(num(slot) as u32);
            }
            rows += 1;
        }
        assert_eq!(rows, t.rows, "{}: every live widget slot of the capture", t.name);
        assert_eq!(stale, t.stale, "{}: the rows whose captured rect is not the core's result on the captured inputs", t.name);
    }
}

/// The core's branches no capture row reaches (`g2/synthetic.tsv`, the generator's `--synthetic` form):
/// a negative viewport index, modes 1/2/3 and an out-of-range one, every anchor pair including
/// out-of-range values, `+0x60` off and on, the design frame and a parent's, two aspects. Every
/// synthetic widget has a parent; `relparent` decides whether the core uses it.
#[test]
fn the_port_returns_the_exe_rescale_bits_on_every_synthetic_branch() {
    let text = include_str!("g2/synthetic.tsv");
    let mut lines = text.lines().filter(|l| !l.starts_with('#'));
    let header: Vec<&str> = lines.next().expect("column header").split('\t').collect();
    let col = |name: &str| header.iter().position(|h| *h == name).unwrap_or_else(|| panic!("column {name}"));
    let mut rows = 0;
    for line in lines {
        let f: Vec<&str> = line.split('\t').collect();
        let num = |name: &str| -> i64 { f[col(name)].parse().unwrap_or_else(|_| panic!("number in {name}: {line}")) };
        let inputs = RescaleInputs {
            viewport: (num("viewport") >= 0).then(|| [num("vp_w") as i32 as f32, num("vp_h") as i32 as f32]),
            aspect: f32::from_bits(u32::from_str_radix(f[col("aspect")], 16).expect("aspect bits")),
            rect: f4(f[col("rect")]),
            mode: num("mode") as u32,
            h_anchor: num("hanchor") as u32,
            v_anchor: num("vanchor") as u32,
            resolution_correction: num("rescorr") != 0,
            parent_frames: (num("relparent") != 0).then(|| (f4(f[col("parent_rect")]), f4(f[col("parent_corrected")]))),
        };
        let got = rescale(&inputs);
        let want = bits4(f[col("emulated")]);
        assert!(
            got.iter().zip(want).all(|(g, w)| same(*g, w)),
            "synthetic case {}: port {:08X?} vs the exe's core {:08X?}; inputs {inputs:?}",
            f[col("case")],
            got.map(f32::to_bits),
            want
        );
        rows += 1;
    }
    assert_eq!(rows, 137, "every synthetic case");
}
