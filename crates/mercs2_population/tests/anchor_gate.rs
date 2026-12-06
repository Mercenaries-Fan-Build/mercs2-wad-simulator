//! Gate P3: [`local_anchors`] (`FUN_00503E20`'s local-player branch: the camera eye `0x1796530`, the look-ahead
//! `0x179650C` = the eye plus the flat forward `0x40DFD0` × 15.0 or 5.0, the flag `[0xED5598]`, the counts
//! `[0x1175D80]` / `[0x1175D8C]`, the players' positions `0x1796554` and GUIDs `0xED564C`, the view block
//! `0x17961D0 + 0x114n` copied by `0x504400` and the view angle `[0xED5614 + 4n]` of `0x504320..0x5043EC`) against the
//! exe's bytes run in the notes emulator
//! ([`p3_anchors_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/population_spawner/gates/p3_anchors_emu.py))
//! on `20261103_new-game-first-mission-start.dmp` and `20261021_chris-jacobs-mid-mission.dmp`.
//!
//! Cases (98): each capture as it is (both heroes have a link owner: 15.0); the flags poisoned first; the link index
//! emptied and the hero's owner word zeroed (5.0); the camera owner at index 1; the hero not joined (no anchor); the
//! forward row straight up, zero, negative zero, X only, Z only, underflowing, subnormal, overflowing, infinite and NaN
//! in X, NaN in Z, NaN in Y, unnormalised, each with and without the link; 40 random forward rows; a NaN, an infinite
//! and a large eye; render slot 1's record with signalling NaNs (the x87 copy quiets them), with corners that collapse
//! (the angle's skipped atan2), that leave only X or only Z apart, with a NaN Z, with signed zeros, and 12 random
//! corner sets; the hero's character naming no object (GetTransform false: no B row).
//!
//! The table (`gate_data/p3_anchors.tsv`, numbers only) holds, per case, what the script read for each player
//! (`GetPlayer`, its joined and remote words, the camera owner's index, eye and forward rows, the character, its link
//! owner, its GetTransform `0x665AF0` and render slot 1's record) and the words `0x503E20` left. The port gets the
//! joined local views and must give both counts and every word of A, C, the flags, B, the GUIDs, the angles and the
//! blocks it counts, bit for bit.

use mercs2_population::{local_anchors, LocalView, VIEW_BLOCK_WORDS};

fn table() -> Vec<Vec<String>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p3_anchors.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').map(str::to_string).collect()).collect()
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn words(f: &[String]) -> [f32; 3] {
    [0, 1, 2].map(|j| f32::from_bits(hex(&f[j])))
}

fn block(f: &[String]) -> [u32; VIEW_BLOCK_WORDS] {
    std::array::from_fn(|j| hex(&f[j]))
}

/// Out row columns: A at 4, C at 13, the flags at 22, B at 25, the GUIDs at 34, the angles at 37, the blocks from 40.
const B_COL: usize = 25;
const G_COL: usize = 34;
const W_COL: usize = 37;
const V_COL: usize = 40;

#[test]
fn local_anchors_match_the_exe() {
    let rows = table();
    let mut views: Vec<LocalView> = Vec::new();
    let mut cases = 0;
    let mut counted = 0;
    let mut linked = [0usize; 2];
    let mut transforms = [0usize; 2];
    let mut quieted = 0;
    let mut skipped_atan2 = 0;
    for r in &rows {
        match r[0].as_str() {
            "case" => views.clear(),
            "view" => {
                let name = &r[1];
                if r[3] == "0" {
                    continue; // GetPlayer returned no player: 0x503E8B skips it
                }
                let joined: i32 = r[4].parse().unwrap();
                if joined == -1 {
                    continue; // 0x503E95: not joined
                }
                assert!(joined >= 0 && r[5] == "0", "{name}: player {} is not local (joined {joined}, remote {}); its branch is not ported", r[2], r[5]);
                let link_owner = if r[14] == "-" { 0 } else { hex(&r[14]) };
                linked[usize::from(link_owner != 0)] += 1;
                let has = r[15] == "1";
                transforms[usize::from(has)] += 1;
                let blk = block(&r[19..]);
                quieted += blk.iter().filter(|&&w| f32::from_bits(w).is_nan() && w & 0x0040_0000 == 0).count();
                views.push(LocalView {
                    eye: words(&r[7..10]),
                    forward: words(&r[10..13]),
                    link_owner,
                    key: hex(&r[13]),
                    transform: has.then(|| words(&r[16..19])),
                    block: blk,
                });
            }
            "out" => {
                let name = &r[1];
                cases += 1;
                let n: usize = r[2].parse().unwrap();
                let nb: usize = r[3].parse().unwrap();
                let got = local_anchors(&views).unwrap_or_else(|e| panic!("{name}: {e}"));
                assert_eq!(got.views(), n, "{name}: [0x1175D80]");
                assert_eq!(got.players, nb, "{name}: [0x1175D8C]");
                for p in 0..nb {
                    assert_eq!(got.positions[p].map(f32::to_bits), words(&r[B_COL + 3 * p..]).map(f32::to_bits), "{name}: B {p}");
                    assert_eq!(got.keys[p], hex(&r[G_COL + p]), "{name}: GUID {p}");
                }
                for p in 0..n {
                    let a = words(&r[4 + 3 * p..]);
                    let c = words(&r[13 + 3 * p..]);
                    assert_eq!(got.region.eye[p].map(f32::to_bits), a.map(f32::to_bits), "{name}: eye {p}");
                    assert_eq!(got.region.look_ahead[p].map(f32::to_bits), c.map(f32::to_bits), "{name}: look-ahead {p}");
                    assert_eq!(got.region.use_look_ahead[p], hex(&r[22 + p]), "{name}: flag {p}");
                    let want = block(&r[V_COL + VIEW_BLOCK_WORDS * p..]);
                    for (j, (g, w)) in got.blocks[p].iter().zip(want.iter()).enumerate() {
                        assert_eq!(g, w, "{name}: view {p} block word {j} (+0x{:X})", 4 * j);
                    }
                    let angle = hex(&r[W_COL + p]);
                    assert_eq!(got.view_angle[p].to_bits(), angle, "{name}: view angle {p}");
                    skipped_atan2 += usize::from(angle == 0x8000_0000);
                    counted += 1;
                }
            }
            other => panic!("unknown row kind {other:?}"),
        }
    }
    assert_eq!(cases, 98);
    assert_eq!(counted, 97, "every case but the unjoined one counts one player");
    assert!(linked[0] > 0 && linked[1] > 0, "both look-ahead distances are exercised: {linked:?}");
    assert!(transforms[0] > 0 && transforms[1] > 0, "a character with and without a transform: {transforms:?}");
    assert!(quieted >= 2, "signalling NaNs reach the x87 copy: {quieted}");
    assert!(skipped_atan2 >= 2, "the angle's skipped atan2 is reached: {skipped_atan2}");
}
