//! Gate P3: [`local_anchors`] (`FUN_00503E20`'s local-player branch: the camera eye `0x1796530`, the look-ahead
//! `0x179650C` = the eye plus the flat forward `0x40DFD0` × 15.0 or 5.0, the flag `[0xED5598]`, the count
//! `[0x1175D80]`) against the exe's bytes run in the notes emulator
//! ([`p3_anchors_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/population_spawner/gates/p3_anchors_emu.py))
//! on `20261103_new-game-first-mission-start.dmp` and `20261021_chris-jacobs-mid-mission.dmp`.
//!
//! Cases (79): each capture as it is (both heroes have a link owner: 15.0); the flags poisoned first; the link index
//! emptied and the hero's owner word zeroed (5.0); the camera owner at index 1; the hero not joined (no anchor); the
//! forward row straight up, zero, negative zero, X only, Z only, underflowing, subnormal, overflowing, infinite and NaN
//! in X, NaN in Z, NaN in Y, unnormalised, each with and without the link; 40 random forward rows; a NaN, an infinite
//! and a large eye.
//!
//! The table (`gate_data/p3_anchors.tsv`, numbers only) holds, per case, what the script read for each player
//! (`GetPlayer`, its joined and remote words, the camera owner's index, eye and forward rows, the character and its
//! link owner) and the words `0x503E20` left. The port gets the joined local views and must give the count, and the
//! eye, look-ahead and flag of every player it counts, bit for bit.

use mercs2_population::{local_anchors, LocalView};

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

#[test]
fn local_anchors_match_the_exe() {
    let rows = table();
    let mut views: Vec<LocalView> = Vec::new();
    let mut cases = 0;
    let mut counted = 0;
    let mut linked = [0usize; 2];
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
                views.push(LocalView { eye: words(&r[7..10]), forward: words(&r[10..13]), link_owner });
            }
            "out" => {
                let name = &r[1];
                cases += 1;
                let n: usize = r[2].parse().unwrap();
                let got = local_anchors(&views).unwrap_or_else(|e| panic!("{name}: {e}"));
                assert_eq!(got.players as usize, n, "{name}: count");
                for p in 0..n {
                    let a = words(&r[4 + 3 * p..]);
                    let c = words(&r[13 + 3 * p..]);
                    assert_eq!(got.eye[p].map(f32::to_bits), a.map(f32::to_bits), "{name}: eye {p}");
                    assert_eq!(got.look_ahead[p].map(f32::to_bits), c.map(f32::to_bits), "{name}: look-ahead {p}");
                    assert_eq!(got.use_look_ahead[p], hex(&r[22 + p]), "{name}: flag {p}");
                    counted += 1;
                }
            }
            other => panic!("unknown row kind {other:?}"),
        }
    }
    assert_eq!(cases, 79);
    assert_eq!(counted, 78, "every case but the unjoined one counts one player");
    assert!(linked[0] > 0 && linked[1] > 0, "both look-ahead distances are exercised: {linked:?}");
}
