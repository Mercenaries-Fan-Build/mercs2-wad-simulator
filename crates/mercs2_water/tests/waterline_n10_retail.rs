//! Retail gate of `mercs2_water::waterline`: the watermap `Watermap::from_watr_bytes` reads from
//! `vz.wad` is the one the executable holds in the captures `20261021_chris-jacobs-flying-winch` (WI) and
//! `20261103_new-game-first-mission-start` (NG), and the two waterline queries on it equal the
//! executable's.
//!
//! Tables `gate_data/n10_water/query_WI.txt` and `query_NG.txt`, written by
//! [`water_query.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/gate/water_query.py):
//! the captured watermap object's fields (`+0x18`, `+0x1C`, `+0x28`, `+0x30`, `+0x38`), the SHA-256 of its
//! height array (`[+0x3C]`) and of its wet array (`[+0x40]`), and `FUN_004803A0` / `FUN_00480440` (flag 1)
//! executed from the image on 1,500 points per capture.
//!
//! Game-gated: built by the `retail` feature, reads the `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails if it is absent.

mod n10_water;

use std::path::Path;

use mercs2_formats::ffcs::load_ffcs_archive;
use mercs2_formats::sges::decompress_block;
use mercs2_formats::types::{type_id_for_type_hash, TYPE_HASH_WATERMAP};
use mercs2_formats::ucfx::{block_chunk_spans, extract_chunk_body};
use mercs2_water::waterline::Ripples;
use mercs2_water::Watermap;
use n10_water::{check_queries, query_table, ripple_table, sha256_hex};

/// The one watermap of the retail archive: the chunk of type `watermap` in a block an ASET row of that
/// class names, parsed by `Watermap::from_watr_bytes`.
fn retail_watermap() -> Watermap {
    let wad = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
    let mut f = std::fs::File::open(&wad).unwrap_or_else(|e| panic!("open {}: {e}", wad.display()));
    let size = f.metadata().expect("stat vz.wad").len();
    let arch = load_ffcs_archive(&mut f, size).expect("read FFCS tables");
    let type_id = type_id_for_type_hash(TYPE_HASH_WATERMAP).expect("watermap is an asset class");
    let mut found = Vec::new();
    let mut blocks: Vec<u16> = arch.aset.iter().filter(|e| e.type_id == type_id).map(|e| e.block_index()).collect();
    blocks.sort_unstable();
    blocks.dedup();
    for block in blocks {
        let dec = decompress_block(&mut f, &arch.indx, block).unwrap_or_else(|e| panic!("block {block}: {e}"));
        let spans = block_chunk_spans(&dec).unwrap_or_else(|e| panic!("block {block}: {e}"));
        for (entry, range) in spans {
            if entry.type_hash == TYPE_HASH_WATERMAP {
                let watr = extract_chunk_body(&dec[range], b"watr").expect("the watermap container carries a watr chunk");
                found.push(Watermap::from_watr_bytes(&watr).unwrap_or_else(|e| panic!("watr: {e:?}")));
            }
        }
    }
    assert_eq!(found.len(), 1, "vz.wad holds {} watermaps", found.len());
    found.remove(0)
}

/// The `vz.wad` watermap against the captured object, then the query rows on it.
fn gate(table_name: &str, label: &str) {
    let t = query_table(table_name);
    let map = retail_watermap();

    // The object's fields. `FUN_00481710` takes the row stride and x count from +0x1C and the z count
    // from +0x18.
    assert_eq!((map.width(), map.height()), (t.w, t.h), "{label}: grid");
    assert_eq!(map.cell_size().to_bits(), t.cell, "{label}: cell size (+0x28)");
    assert_eq!(map.origin_x.to_bits(), t.origin_x, "{label}: origin x (+0x30)");
    assert_eq!(map.origin_z.to_bits(), t.origin_z, "{label}: origin z (+0x38)");

    // Both arrays, every byte.
    let heights: Vec<u8> = map.heights().iter().flat_map(|h| h.to_le_bytes()).collect();
    assert_eq!(sha256_hex(&heights), t.heights_sha256, "{label}: the {} height bytes at [+0x3C]", heights.len());
    assert_eq!(sha256_hex(map.wet()), t.wet_sha256, "{label}: the {} wet bytes at [+0x40]", map.wet().len());
    for &(index, height, wet) in &t.cells {
        assert_eq!((map.heights()[index].to_bits(), map.wet()[index]), (height, wet), "{label}: cell {index}");
    }

    check_queries(&t, &map, label);
}

#[test]
fn vz_wad_watermap_and_queries_equal_capture_wi() {
    gate("query_WI.txt", "WI on vz.wad");
}

#[test]
fn vz_wad_watermap_and_queries_equal_capture_ng() {
    gate("query_NG.txt", "NG on vz.wad");
}

/// The rows of `gate_data/watermap/maps_rows.tsv`: the static HeightMap and ClipMap of the captures.
struct MapsRows {
    a: u32,
    s: u32,
    b: u32,
    hm_sha256: String,
    cm_sha256: String,
    hm: Vec<(usize, usize, u32)>,
    cm: Vec<(usize, usize, u16)>,
}

fn maps_rows() -> MapsRows {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/watermap/maps_rows.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let hex = |s: &str| u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("hex {s:?}: {e}"));
    let dec = |s: &str| s.parse::<usize>().unwrap_or_else(|e| panic!("decimal {s:?}: {e}"));
    let mut rows = MapsRows { a: 0, s: 0, b: 0, hm_sha256: String::new(), cm_sha256: String::new(), hm: vec![], cm: vec![] };
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
        let f: Vec<&str> = line.split_whitespace().collect();
        match f[0] {
            "map" => (rows.a, rows.s, rows.b) = (hex(f[2]), hex(f[4]), hex(f[6])),
            "hm_sha256" => rows.hm_sha256 = f[1].to_string(),
            "cm_sha256" => rows.cm_sha256 = f[1].to_string(),
            "hm" => rows.hm.push((dec(f[1]), dec(f[2]), hex(f[3]))),
            "cm" => rows.cm.push((dec(f[1]), dec(f[2]), hex(f[3]) as u16)),
            other => panic!("maps_rows.tsv: unknown keyword {other:?}"),
        }
    }
    rows
}

/// `Watermap::static_maps` on the `vz.wad` watermap with the amplitude sum `WaveTable` builds equals the two
/// images `FUN_004834D0` leaves in memory in all five captures: the wave table's sum, `S` and `B` bit for
/// bit, the SHA-256 of both images, and the sampled texels.
#[test]
fn static_maps_on_vz_wad_equal_the_captured_textures() {
    let rows = maps_rows();
    let map = retail_watermap();
    let a = mercs2_water::WaveTable::shared().offset;
    assert_eq!(a.to_bits(), rows.a, "[0xD6AF10]");
    let m = map.static_maps(a).expect("a map read from a watr chunk");
    assert_eq!((m.width, m.height), (256, 256));
    assert_eq!((m.scale.to_bits(), m.bias.to_bits()), (rows.s, rows.b), "S and B");
    let hm: Vec<u8> = m.height_map.iter().flat_map(|v| v.to_le_bytes()).collect();
    let cm: Vec<u8> = m.clip_map.iter().flat_map(|v| v.to_le_bytes()).collect();
    assert_eq!(sha256_hex(&hm), rows.hm_sha256, "HeightMap bytes");
    assert_eq!(sha256_hex(&cm), rows.cm_sha256, "ClipMap bytes");
    for &(i, j, bits) in &rows.hm {
        assert_eq!(m.height_map[j * 256 + i].to_bits(), bits, "HeightMap ({i}, {j})");
    }
    for &(i, j, v) in &rows.cm {
        assert_eq!(m.clip_map[j * 256 + i], v, "ClipMap ({i}, {j})");
    }
    assert!(rows.hm.len() >= 8 && rows.cm.len() >= 8);
}

/// `Watermap::height_scaling_params` on the `vz.wad` watermap with the wave table's amplitude sum equals the
/// HeightScalingParams (c58) of the new-game capture's packet 1331, bit for bit.
#[test]
fn height_scaling_params_on_vz_wad_equal_packet_1331() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/frame/ng_rows.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let line = text.lines().find(|l| l.starts_with("hsp\t")).expect("row hsp");
    let want: Vec<u32> = line.split('\t').nth(1).expect("words").split(' ').map(|w| u32::from_str_radix(w, 16).expect("hex")).collect();
    let got = retail_watermap().height_scaling_params(mercs2_water::WaveTable::shared().offset).expect("a map read from a watr chunk");
    assert_eq!(got.map(f32::to_bits).as_slice(), want.as_slice(), "c58: got {got:?}");
}

/// `FUN_00481B30` on the `vz.wad` watermap: the element the executable appended for each of 300 adds
/// per capture (`gate_data/n10_water/ripples_<capture>.txt`), its seven fields bit for bit. Half the
/// adds sit on shore cells whose Layer 2 is not 255, so the bilinear of Layer 2 is exercised.
#[test]
fn ripple_add_on_vz_wad_equals_the_executable() {
    let map = retail_watermap();
    for name in ["ripples_WI.txt", "ripples_MM.txt", "ripples_NG_inj40.txt"] {
        let t = ripple_table(name);
        assert!(t.adds.len() >= 300, "{name}: {} adds", t.adds.len());
        let mut off_255 = 0;
        for (n, a) in t.adds.iter().enumerate() {
            let v: Vec<f32> = a.iter().map(|w| f32::from_bits(*w)).collect();
            let mut list = Ripples::default();
            assert!(list.add(Some(&map), [v[0], v[1], v[2]], v[3], v[4], v[5], v[6]));
            let e = list.list[0];
            let got = [e.x, e.y, e.z, e.t0, e.amplitude, e.speed, e.life].map(f32::to_bits);
            assert_eq!(got.as_slice(), &a[7..14], "{name}: add {n} at {:?}", &v[..3]);
            off_255 += usize::from(mercs2_water::waterline::layer2_sample(&map, v[0], v[2]) != 255.0);
        }
        assert!(off_255 > 50, "{name}: only {off_255} adds off Layer-2 value 255");
    }
}
