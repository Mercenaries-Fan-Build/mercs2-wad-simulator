//! Retail gates for the collision readers the Havok contact port stands on, against the terrain cell
//! whose collision the capture `20261103_new-game-first-mission-start.dmp` holds: the cell centred at world
//! (−1800, 2200), block `c30829_P000_Q3`. Its `hkpMoppCode` is byte-identical to the captured one (sha256
//! pinned below) and its `WpMeshShape16` is the captured triangle collection at `0x291E7000`.
//!
//! Game-gated: built by the `retail` feature, reads the `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails if it is absent.

use std::path::Path;

use mercs2_formats::ffcs::load_ffcs_archive;
use mercs2_formats::havok::{find_packfiles, MeshShape, MeshTriangle, Shape};
use mercs2_formats::mopp::{extract_mopp_with_info, query_aabb, MoppInfo};
use mercs2_formats::sges::decompress_block;
use sha2::{Digest, Sha256};

/// The cell's block (`PTHS` path).
const CELL_BLOCK: &str = r"blocks\VZ\c30829_P000_Q3.block";

/// The decompressed cell block.
fn cell_block() -> Vec<u8> {
    let wad = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|e| panic!("{e}"));
    let mut f = std::fs::File::open(&wad).unwrap_or_else(|e| panic!("open {}: {e}", wad.display()));
    let size = f.metadata().expect("stat vz.wad").len();
    let arch = load_ffcs_archive(&mut f, size).expect("read FFCS tables");
    let block = arch
        .paths
        .iter()
        .position(|p| p == CELL_BLOCK)
        .unwrap_or_else(|| panic!("vz.wad has no block {CELL_BLOCK}"));
    decompress_block(&mut f, &arch.indx, block as u16).expect("decompress the cell block")
}

/// The cell's one `hkpMoppCode` and its frame.
fn cell_mopp(block: &[u8]) -> (Vec<u8>, MoppInfo) {
    let mut mopps = extract_mopp_with_info(block);
    assert_eq!(mopps.len(), 1, "{CELL_BLOCK} carries one hkpMoppCode");
    mopps.remove(0)
}

/// The cell's one `WpMeshShape16`.
fn cell_mesh(block: &[u8]) -> MeshShape {
    let mut meshes: Vec<MeshShape> = find_packfiles(block)
        .into_iter()
        .flat_map(|(_, pf)| pf.shapes)
        .filter_map(|s| match s {
            Shape::Mesh(m) => Some(m),
            _ => None,
        })
        .collect();
    assert_eq!(meshes.len(), 1, "{CELL_BLOCK} carries one WpMeshShape16");
    meshes.remove(0)
}

/// FNV-1a 64 over the keys' little-endian bytes.
fn fnv1a64(keys: &[u32]) -> u64 {
    keys.iter()
        .flat_map(|k| k.to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

/// Query boxes (f32 bit patterns, cell-local frame) and the keys the exe returns for them, in the exe's
/// order. The boxes are rows of a 3,504-box comparison set: seeded random columns and boxes over the
/// cell, one box 1 m outside the frame (−205..−201 on x), a 5 m column, and the same column with x
/// inverted. The set includes the boxes where the cut lower bound, the diagonal splits and the clamp
/// decide the result.
///
/// The expected keys were produced by `pcvm.py`, the emulator of the exe's query VM (`FUN_00A12380` →
/// `FUN_00A49960` → `FUN_00A48E10`) beside [`havok_contact/n1/mopp/mopp_vm.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n1/mopp/mopp_vm.md) in the notes repo, run on
/// the captured code bytes (identical to this cell's, sha256 below) with its quantizer on the x87 PC=53
/// model (`f32((x - off) * w)` in double), the model `query_aabb` uses. They are not output of this
/// crate. With the quantizer on PC=24 instead the emulator returns the same keys for all 3,504 boxes.
/// "query #N" is the row's index in that set.
const QUERIES: &[([u32; 3], [u32; 3], &[u32])] = &[
    // query #0
    ([0xc29181d2, 0xc2f00000, 0xc30b9449], [0xc2847977, 0x43960000, 0xc30ad619], &[290]),
    // query #1
    ([0x417a9397, 0xc2f00000, 0xc25cad8a], [0x41821433, 0x43960000, 0xc248574f], &[831, 825, 838, 837]),
    // query #2
    ([0xc3393f72, 0xc2f00000, 0xc1cda0a9], [0xc33887da, 0x43960000, 0xc1c6399d], &[16777341, 16777371]),
    // query #3
    ([0xc1ec5f50, 0xc2f00000, 0x430418f2], [0xc1e253f5, 0x43960000, 0x4306586a], &[33554848, 33554849, 33554850, 33554851]),
    // query #4
    ([0x4247dd06, 0xc2f00000, 0x4333eff1], [0x425efb38, 0x43960000, 0x4337ea88], &[16779250, 16779251, 16779279, 16779303, 16779304, 16779289, 16779280, 16779281, 16779269]),
    // query #5
    ([0x433d2316, 0xc2f00000, 0xc336aead], [0x4345b97d, 0x43960000, 0xc333c5a4], &[33554505, 33554532, 33554507, 33554508, 33554509, 33554575, 33554553]),
    // query #6
    ([0xc30f6a1e, 0xc2f00000, 0xc31c9cb9], [0xc30c50dd, 0x43960000, 0xc314727f], &[123, 124, 141, 142, 158, 159]),
    // query #7
    ([0xc3025d8e, 0xc2f00000, 0x42021100], [0xc2f7f02d, 0x43960000, 0x42110334], &[16778156, 16778157, 16778158, 16778159, 16778177, 16778193]),
    // query #8
    ([0x41a37808, 0xc2f00000, 0xc32fbbd9], [0x41a8632f, 0x43960000, 0xc32da887], &[350, 371]),
    // query #9
    ([0x42913f48, 0xc2f00000, 0xc1f4e5e6], [0x42978ebd, 0x43960000, 0xc1c5fc9d], &[16777455, 16777462, 16777472]),
    // query #10
    ([0xc1aab9a7, 0xc2f00000, 0xc2a5623e], [0xc15648ad, 0x43960000, 0xc297644f], &[596, 599, 597, 604, 607, 608]),
    // query #11
    ([0xc2d08509, 0xc2f00000, 0x41d8ed33], [0xc2c5ff2b, 0x43960000, 0x420f7a90], &[918, 919, 933, 926, 934, 935, 936, 16778179, 16778178, 937, 938, 984, 985, 994, 995, 1003, 1004]),
    // query #12
    ([0x42b22179, 0xc2f00000, 0xc2a91ed6], [0x42c5bc2c, 0x43960000, 0xc2a6b94f], &[33554596, 33554597, 33554598, 33554608, 33554609, 33554601, 33554599, 33554602]),
    // query #13
    ([0xc2010f43, 0xc2f00000, 0x42cd5b12], [0xc1f5d326, 0x43960000, 0x42d727cb], &[1241, 1236, 1237, 1319]),
    // query #14
    ([0xc33c0652, 0xc2f00000, 0x4284d7db], [0xc3345fd0, 0x43960000, 0x4290521f], &[16778279, 16778278, 16778290, 16778306, 16778307, 16778291, 16778292, 16778293, 16778308, 16778309, 16778323]),
    // query #15
    ([0x43155689, 0xc2f00000, 0xc2991242], [0x431c4c0e, 0x43960000, 0xc28d2aee], &[16777558, 16777559, 16777578, 16777601, 16777598, 16777599, 16777600, 16777625, 16777647, 16777648, 16777649]),
    // query #16
    ([0x41ebf87b, 0xc2f00000, 0xc1a6fc56], [0x421798ca, 0x43960000, 0xc136ce00], &[33554705, 33554711, 33554712, 33554713, 33554706, 877, 882, 33554714, 33554726, 33554716, 33554721, 887, 33554717, 890]),
    // query #18
    ([0x4262b9e1, 0xc2f00000, 0x4346c99c], [0x4281cf05, 0x43960000, 0x4349a5d6], &[16779308, 16779290, 16779291, 16779292, 16779293, 16779294, 16779309, 16779310]),
    // query #27
    ([0xc25fd3bb, 0xc2f00000, 0x41c63d56], [0xc239b30c, 0x43960000, 0x41fd8753], &[973, 978, 974, 975, 976, 979, 993, 996, 997, 998, 999, 1009, 1015]),
    // query #28
    ([0x408b7b5d, 0xc2f00000, 0x4242711b], [0x4132095d, 0x43960000, 0x4244ad5e], &[1091, 1092]),
    // query #126
    ([0xc332eaba, 0xc2f00000, 0xc2be4c13], [0xc32c30b9, 0x43960000, 0xc2b070ef], &[16777314, 16777315, 507, 508, 509, 510, 16777316, 16777317, 16777318]),
    // query #132
    ([0xc313a487, 0xc2f00000, 0x41286db4], [0xc30a1d45, 0x43960000, 0x413dec43], &[16778024, 16778025, 16778055, 16778077, 16778094, 16778078, 16778079, 16778056]),
    // query #135
    ([0xc348cff5, 0xc2f00000, 0xc0573eba], [0xc3444b33, 0x43960000, 0xbea8d2a8], &[16777356, 16777361, 16778027, 16777341, 16777371]),
    // query #280
    ([0x42fc7a30, 0xc2f00000, 0xc30320ed], [0x430158a6, 0x43960000, 0xc3001caa], &[33554544, 33554540, 33554545, 33554548, 33554551, 33554554, 33554556, 33554557]),
    // query #290
    ([0x431980c2, 0xc2f00000, 0xc2904363], [0x431be8ed, 0x43960000, 0xc27c3761], &[16777601, 16777599, 16777600, 16777647, 16777648, 16777674, 16777700]),
    // query #360
    ([0xc1f4ef7e, 0xc2f00000, 0x425c0e2e], [0xc1c023cd, 0x43960000, 0x426a9a89], &[1015, 1016, 1001, 1118, 1019, 1023]),
    // query #545
    ([0xc298d385, 0xc2f00000, 0x4299a4de], [0xc298b549, 0x43960000, 0x429fc2cf], &[1045, 1037, 1040]),
    // query #568
    ([0x4306493d, 0xc2f00000, 0xc318ae9c], [0x430abaf5, 0x43960000, 0xc31050ce], &[33554510, 33554532, 33554544, 33554540, 33554545]),
    // query #635
    ([0x430ff443, 0xc2f00000, 0x433d914f], [0x431992b6, 0x43960000, 0x4343c61f], &[16779536, 16779568, 16779585, 16779596]),
    // query #643
    ([0xc31c0785, 0xc2f00000, 0x4312f8dc], [0xc3197ac4, 0x43960000, 0x4313f09a], &[16779025, 16779038, 16779039]),
    // query #3501
    ([0xc34d0000, 0xc2f00000, 0x00000000], [0xc3490000, 0x43960000, 0x40a00000], &[16777356, 16777361, 16778027]),
    // query #3502
    ([0x00000000, 0xc2f00000, 0x00000000], [0x40a00000, 0x43960000, 0x40a00000], &[723, 892, 983, 989, 966, 1060, 1061, 1065, 977]),
    // query #3503
    ([0x40a00000, 0xc2f00000, 0x00000000], [0x00000000, 0x43960000, 0x40a00000], &[1061, 1065, 977]),
];

#[test]
fn terrain_cell_mopp_query_returns_the_exes_keys() {
    let block = cell_block();
    let (code, info) = cell_mopp(&block);
    assert_eq!(code.len(), 51_631);
    assert_eq!(
        format!("{:x}", Sha256::digest(&code)),
        "dadd77fd37a0bf8253b05afd7365be754af4155f5b891998f2d41ef8d455d445",
        "the cell's MOPP bytes are the captured code at 0x291DA650"
    );
    // hkpMoppCode+0x10..+0x1C, as captured at 0x291DA630.
    assert_eq!(
        info.offset.map(f32::to_bits).iter().chain([info.ints_per_unit.to_bits()].iter()).copied().collect::<Vec<_>>(),
        [0xC348_028E, 0xC2DA_BEE6, 0xC348_028E, 0x4722_8D49]
    );
    for (i, (lo, hi, want)) in QUERIES.iter().enumerate() {
        let (lo, hi) = (lo.map(f32::from_bits), hi.map(f32::from_bits));
        let got = query_aabb(&code, &info, lo, hi).unwrap_or_else(|e| panic!("row {i}: {e}"));
        assert_eq!(got, *want, "row {i}: box [{lo:?}, {hi:?}]");
    }
    // All space: the emulator's 4,308-key sequence (count, first keys and FNV-1a 64 of the whole order).
    let all = query_aabb(&code, &info, [-1e30; 3], [1e30; 3]).expect("all-space query");
    assert_eq!(all.len(), 4308);
    assert_eq!(all[..8], [0, 13, 14, 1, 33, 42, 49, 50]);
    assert_eq!(fnv1a64(&all), 0x5150_68f0_3a8a_c4f1);
}

/// The cell's `WpMeshShape16` against the capture (`dump-read` of
/// `20261103_new-game-first-mission-start.dmp`): the shape at `0x291E7000`, its subpart array at
/// `0x291E7030` (stride 0x30), triangle arrays at `0x291E70C0`, `0x291E9BF0` and `0x291EE6D0`, and the
/// vertex pool at `0x291EF9B0` (6 bytes per vertex).
#[test]
fn terrain_cell_wpmesh16_matches_the_capture() {
    let mesh = cell_mesh(&cell_block());
    // 0x291E7014 disableWelding, 0x291E7018 radius.
    assert_eq!((mesh.disable_welding, mesh.radius.to_bits()), (0, 0x3C23_D70A));
    let counts: Vec<usize> = mesh.subparts.iter().map(|s| s.triangles.len()).collect();
    assert_eq!(counts, [1379, 2393, 536], "0x291E7054 / 0x291E7084 / 0x291E70B4");
    assert_eq!(mesh.num_triangles(), 4308);
    assert_eq!(mesh.pool.len(), 2302, "indices 0..=2301");
    // Every subpart's origin and scale (0x291E7030 / 0x291E7060 / 0x291E7090 and +0x10).
    for (s, sp) in mesh.subparts.iter().enumerate() {
        assert_eq!(sp.origin.map(f32::to_bits), [0xC347_FFFF, 0xC2C6_B9C7, 0xC347_FFFF, 0], "subpart {s} origin");
        assert_eq!(sp.scale.map(f32::to_bits), [0x3BC8_00C7, 0x3AC6_5EF1, 0x3BC8_00C7, 0x3F80_0000], "subpart {s} scale");
        assert!(sp.triangles.iter().all(|t| t.extrusion == 10), "subpart {s}: every extrusion length is 10");
    }
    let tri = |i: [u16; 3]| MeshTriangle { indices: i, extrusion: 10 };
    assert_eq!(
        mesh.subparts[0].triangles[..6],
        [tri([0, 1, 2]), tri([2, 3, 4]), tri([4, 3, 5]), tri([5, 3, 6]), tri([7, 8, 9]), tri([9, 8, 10])]
    );
    assert_eq!(
        mesh.subparts[1].triangles[..4],
        [tri([142, 1019, 143]), tri([143, 1019, 144]), tri([1019, 146, 144]), tri([1019, 1020, 146])]
    );
    assert_eq!(
        mesh.subparts[2].triangles[..4],
        [tri([212, 213, 2184]), tri([2185, 2186, 2187]), tri([2187, 2186, 2188]), tri([2188, 2186, 2189])]
    );
    // Pool entries read at 0x291EF9B0 + 6·i.
    for (i, q) in [
        (0usize, [0u16, 38997, 0]),
        (1, [0, 38861, 655]),
        (2, [655, 38784, 0]),
        (142, [0, 29904, 13762]),
        (143, [655, 29905, 13762]),
        (1019, [0, 29933, 14417]),
        (212, [40631, 722, 0]),
        (213, [40631, 942, 655]),
        (2184, [41287, 283, 0]),
    ] {
        assert_eq!(mesh.pool[i], q, "pool vertex {i}");
    }
    // The first triangle of each subpart as getChildShape (0x725600) builds it: `f32(origin + f32(scale ·
    // q))` per lane from the captured frame and pool entries above; w = origin.w + scale.w = 1.0. The
    // key-0 row is the one <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n1/wpmesh/wpmesh16.md> §4 lists.
    let w = 0x3F80_0000;
    for (key, want) in [
        (0x0000_0000u32, [[0xC347_FFFFu32, 0xC221_5F15, 0xC347_FFFF, w], [0xC347_FFFF, 0xC222_31DA, 0xC344_008B, w], [0xC344_008B, 0xC222_A92F, 0xC347_FFFF, w]]),
        (0x0100_0000, [[0xC347_FFFF, 0xC258_6B29, 0xC2E8_0117, w], [0xC347_FFFF, 0xC258_3E38, 0xC2E0_022F, w], [0xC344_008B, 0xC258_699D, 0xC2E8_0117, w]]),
        (0x0200_0000, [[0x423F_FBA0, 0xC2C4_8A4F, 0xC347_FFFF, w], [0x423F_FBA0, 0xC2C3_DFD6, 0xC344_008B, w], [0x424F_FFB0, 0xC2C5_DE7C, 0xC347_FFFF, w]]),
    ] {
        let t = mesh.child_triangle(key).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(t.vertices.map(|v| v.map(f32::to_bits)), want, "key 0x{key:08x}");
        assert_eq!((t.radius.to_bits(), t.welding_info, t.welding_type), (0x3C23_D70A, 0, 6));
        assert_eq!((t.extrusion, t.is_extruded), ([0.0, -10.0, 0.0, 0.0], true));
    }
    assert_eq!(mesh.locate(0x0200_0217), Ok((2, 535)), "the last key");
    assert!(mesh.locate(0x0200_0218).is_err());
}
