//! Gate P21: the spawn's view test `FUN_0053D550` ([`Anchors::out_of_view`]) and the frustum test `FUN_008575D0` it
//! calls per view ([`sphere_in_block`]) against the exe's bytes run in the notes emulator
//! ([`p21_view_test_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/population_spawner/gates/p21_view_test_emu.py)),
//! the SecuROM VM helper `0x1A551C0` included (identical tables under both cpuid sets), on
//! `20261103_new-game-first-mission-start.dmp` and `20261021_chris-jacobs-mid-mission.dmp`.
//!
//! Cases (8): each capture as it is (one view), with no view, and with a second view whose planes put everything
//! outside, then inside. Per case 249 spheres: at the eye, along the view's forward from 0.5 to 3000 m (either side of
//! the far plane), behind it, off its sides, above and below, radii 0, 5, 1000, -1, -0.0, infinite and NaN, NaN
//! centres, 160 random points. The table (`gate_data/p21_view_test.tsv`) holds each case's blocks
//! (`0x17961D0 + 0x114n`), the block the helper handed the loop (edi at `0x53D584`), and per sphere `0x53D550`'s al and
//! `0x8575D0`'s answer on each view's block alone.

use mercs2_population::{sphere_in_block, Anchors, RegionInputs, VIEW_BLOCK_WORDS};

fn table() -> Vec<Vec<String>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p21_view_test.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').map(str::to_string).collect()).collect()
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn anchors(views: usize, blocks: &[[u32; VIEW_BLOCK_WORDS]]) -> Anchors {
    let mut b = [[0u32; VIEW_BLOCK_WORDS]; 3];
    b[..blocks.len()].copy_from_slice(blocks);
    Anchors {
        region: RegionInputs { players: views as i32, use_look_ahead: [0; 3], look_ahead: [[0.0; 3]; 3], eye: [[0.0; 3]; 3] },
        players: 0,
        keys: [0; 3],
        positions: [[0.0; 3]; 3],
        blocks: b,
        view_angle: [0.0; 3],
    }
}

#[test]
fn the_view_test_matches_the_exe() {
    let rows = table();
    let mut views = 0usize;
    let mut blocks: Vec<[u32; VIEW_BLOCK_WORDS]> = Vec::new();
    let (mut cases, mut queries) = (0, 0);
    let mut answers = [0usize; 3];
    let mut out = [0usize; 2];
    for r in &rows {
        let name = &r[1];
        match r[0].as_str() {
            "case" => {
                cases += 1;
                views = r[3].parse().unwrap();
                blocks.clear();
            }
            "blk" => blocks.push(std::array::from_fn(|j| hex(&r[3 + j]))),
            "edi" => {
                // the VM helper hands the loop the first block: 0x17961D0, the per-view blocks 0x503E20 writes
                for v in &r[2..] {
                    assert_eq!(hex(v), 0x0179_61D0, "{name}: the block 0x53D550 tests first");
                }
            }
            "q" => {
                queries += 1;
                let sphere: [f32; 4] = std::array::from_fn(|j| f32::from_bits(hex(&r[2 + j])));
                assert_eq!(blocks.len(), views, "{name}: every view's block is in the table");
                let a = anchors(views, &blocks);
                let al: u32 = r[6].parse().unwrap();
                let got = a.out_of_view(sphere);
                assert_eq!(u32::from(got), al, "{name}: 0x53D550 on {:08X?}", sphere.map(f32::to_bits));
                out[usize::from(got)] += 1;
                for n in 0..3 {
                    let t = &r[7 + n];
                    if t == "-" {
                        assert!(n >= views, "{name}: view {n} has no answer");
                        continue;
                    }
                    let want: u32 = t.parse().unwrap();
                    assert_eq!(sphere_in_block(&blocks[n], sphere), want, "{name}: 0x8575D0 view {n} on {:08X?}", sphere.map(f32::to_bits));
                    answers[want as usize] += 1;
                }
            }
            other => panic!("unknown row kind {other:?}"),
        }
    }
    assert_eq!(cases, 8);
    assert_eq!(queries, 8 * 249);
    assert!(answers.iter().all(|&n| n >= 100), "0x8575D0's three answers each reached: {answers:?}");
    assert!(out.iter().all(|&n| n >= 300), "0x53D550 answers both ways: {out:?}");
}
