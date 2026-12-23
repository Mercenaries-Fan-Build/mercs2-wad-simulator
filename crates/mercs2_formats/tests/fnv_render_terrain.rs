//! The job render_terrain's functions in `mercs2_formats` against the exe's own bytes: each test reads the vectors file
//! that `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the
//! same inputs to the port's item, and compares what the exe captured bit for bit.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned, and how many did not.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    pub fn word(buf: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(buf[at..at + 4].try_into().expect("four bytes"))
    }

    pub fn half(buf: &[u8], at: usize) -> u16 {
        u16::from_le_bytes(buf[at..at + 2].try_into().expect("two bytes"))
    }

    /// An invalid operation (inf - inf, 0 * inf, 0 / 0, the root of a negative) gives `0xFFC00000` on any x86 processor, and
    /// `0x7FC00000` on the arm64 machine these tests run on; the exe's value and that one compare equal. Every other pair
    /// of words, NaN or not, must be identical.
    pub fn same_word(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

use support::{half, load, returned, same_word, word};

/// `0x004A9D50`, the draw-record `qsort` comparator (`terrainmesh::draw_order`). Every case returned; the spec's comments
/// name the case that reaches each branch (first word differs, second word differs, `u16` differs, all equal). Compared:
/// eax, as the signed result.
#[test]
fn fn_004a9d50_draw_order() {
    use mercs2_formats::terrainmesh::{draw_order, DrawSortKey};
    let v = load(include_str!("fn_vectors/004a9d50.vec"), "0x004a9d50");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let key = |b: &[u8]| DrawSortKey { shader: word(b, 0), material: word(b, 4) as i32, prim_count: half(b, 12) };
    let mut seen = [0usize; 3];
    for c in ok {
        let got = draw_order(&key(&c.inputs[0]), &key(&c.inputs[1]));
        let want = c.output_u32(0) as i32;
        assert_eq!(got, want, "case {}: exe {want} port {got}", c.index);
        seen[(want + 1) as usize] += 1;
    }
    assert!(seen.iter().all(|&n| n > 0), "results -1, 0, 1 all occur: {seen:?}");
}

/// `0x004AA640`, the terrain patch constructor, the fade part (`TerrainFade::distances`). Every case returned; the
/// constructor has no input-dependent branch (the drafter reached 85 of 85 instructions). The constructor ran with its own
/// callees (`0x46E3F0`, `0x873F20`) as the exe's code. Compared, as raw words: this+0x1F0, 0x1F4, 0x1F8, 0x200, 0x204,
/// 0x208 and 0x20C, and that this+0x1FC keeps its input word. Not compared: the row copies at this+0x84..0xA8 and
/// 0x210..0x218, the flag word, the vtable and the registration (no port object holds them; `# nan:` rows of the vectors file
/// are x87 loads of those row words). Control word `0x027F`: the compared values are SSE.
#[test]
fn fn_004aa640_terrain_patch_fade_part() {
    use mercs2_formats::terrainmesh::TerrainFade;
    let v = load(include_str!("fn_vectors/004aa640.vec"), "0x004aa640");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    for c in ok {
        let fade = TerrainFade {
            global_start: c.input_f32(3),
            global_end: c.input_f32(4),
            detail_start: c.input_f32(5),
            detail_end: c.input_f32(6),
            detail_size: c.input_f32(7),
        };
        let d = fade.distances();
        let this = &c.outputs[1];
        let at = |off: usize| word(this, off);
        let pairs = [
            (0x1F0, d.global_start.to_bits()),
            (0x1F4, d.global_end.to_bits()),
            (0x1F8, d.global_inv_range.to_bits()),
            (0x200, d.detail_start.to_bits()),
            (0x204, d.detail_end.to_bits()),
            (0x208, d.detail_inv_range.to_bits()),
            (0x20C, d.inv_detail_size.to_bits()),
        ];
        for (off, port) in pairs {
            assert!(same_word(at(off), port), "case {}: this+{off:#X} exe {:#010X} port {port:#010X}", c.index, at(off));
        }
        assert_eq!(at(0x1FC), word(&c.inputs[0], 0x1FC), "case {}: this+0x1FC is not written", c.index);
        assert_eq!(at(0), 0x00BA_CCF0, "case {}: the constructor stores its vtable 0xBACCF0 at this+0", c.index);
    }
}

/// `0x004A9DA0` with its tail `0x004AA009`, the `PRMG` loader, from the draw sort to the bounds (`terrainmesh::sort_draws`
/// and `terrainmesh::draw_bounds`). The spec skips the chunk walk (the chunk reading, the `PRMT` shader lookup and the
/// vertex-buffer creation are not part of the port) and pokes the vertex-data local to a buffer; the draw sort ran through
/// the dump's own `msvcr80` `qsort` with 12 draws, so the quicksort branch and not the insertion sort ran. All 148 cases
/// returned. Compared, bit for bit: the 12 draw records after the sort (all 20 bytes each), all 12 spheres, and the 12
/// boxes of the draws whose primitive count is not zero (the exe leaves the others' box slots unwritten). The vertex
/// stride 0x1C case compares that no sort happened. The draw keys of the seeded cases are all different, so nothing here
/// says how the CRT orders records with equal keys. Control word `0x027F`; the same spec at `0x007F` gives a
/// vectors file whose cases are identical (checked in the handover's evidence). Cases with `+inf` and `-inf` in one axis
/// reach the invalid-operation NaN rule. One case gives vertex 1 the half `0xFFFF` on every axis, the table entry
/// that reads a NaN: it never enters a min or a max, so a draw over that vertex alone keeps the initial `+-60000`.
#[test]
fn fn_004a9da0_prmg_sort_and_bounds() {
    let v = load(include_str!("fn_vectors/004a9da0.vec"), "0x004a9da0");
    check_prmg(&v);
}

fn check_prmg(v: &mercs2_formats::fn_vectors::Vectors) {
    use mercs2_formats::terrainmesh::{draw_bounds, sort_draws, Draw, DrawSortKey};
    let (ok, other) = returned(v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let mut sorted_cases = 0;
    let mut nan_only_draws = 0;
    for c in ok {
        let stride = word(&c.inputs[3], 8);
        let rec = |buf: &[u8], i: usize| {
            let b = &buf[i * 20..i * 20 + 20];
            Draw {
                vertex_shader: word(b, 0),
                material: word(b, 4),
                start_index: word(b, 8),
                prim_count: half(b, 12),
                min_index: half(b, 14),
                max_index: half(b, 16),
                field_18: half(b, 18),
            }
        };
        let mut draws: Vec<Draw> = (0..12).map(|i| rec(&c.inputs[5], i)).collect();
        sort_draws(&mut draws, |d| DrawSortKey { shader: d.vertex_shader, material: d.material as i32, prim_count: d.prim_count }, stride).expect("12 draws");
        if stride == 0x14 {
            sorted_cases += 1;
        }
        for (i, d) in draws.iter().enumerate() {
            assert_eq!(*d, rec(&c.outputs[2], i), "case {}: draw {i} after the sort", c.index);
        }
        let bounds = draw_bounds(&draws, &c.inputs[4]).expect("indices 0..11 of 12 vertices");
        // vertex 1 is 0x14 bytes in; its three halves are the first six bytes there
        if c.inputs[4][20..26] == [0xFF; 6] {
            for (d, b) in draws.iter().zip(&bounds) {
                if d.prim_count != 0 && d.min_index == 1 && d.max_index == 1 {
                    assert_eq!(b.aabb, Some(([60000.0; 3], [-60000.0; 3])), "case {}: a NaN position enters no bound", c.index);
                    nan_only_draws += 1;
                }
            }
        }
        for (i, b) in bounds.iter().enumerate() {
            for k in 0..4 {
                let (exe, port) = (word(&c.outputs[3], i * 16 + 4 * k), b.sphere[k].to_bits());
                assert!(same_word(exe, port), "case {}: draw {i} sphere[{k}] exe {exe:#010X} port {port:#010X}", c.index);
            }
            assert_eq!(b.aabb.is_some(), draws[i].prim_count != 0, "case {}: draw {i} box present", c.index);
            if let Some((min, max)) = b.aabb {
                for k in 0..3 {
                    let (emin, pmin) = (word(&c.outputs[4], i * 24 + 4 * k), min[k].to_bits());
                    let (emax, pmax) = (word(&c.outputs[4], i * 24 + 12 + 4 * k), max[k].to_bits());
                    assert!(same_word(emin, pmin), "case {}: draw {i} min[{k}] exe {emin:#010X} port {pmin:#010X}", c.index);
                    assert!(same_word(emax, pmax), "case {}: draw {i} max[{k}] exe {emax:#010X} port {pmax:#010X}", c.index);
                }
            }
        }
    }
    assert!(sorted_cases > 0 && sorted_cases < v.cases.len(), "both the sorted and the stride-0x1C branch ran");
    assert!(nan_only_draws > 0, "a case reads table entry 0xFFFF as a whole position");
}
