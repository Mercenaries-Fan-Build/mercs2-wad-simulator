//! Retail gate for the two `PRMT` lists as [`mercs2_formats::model_cubeize`] draws them.
//!
//! A group's `PRMT` holds list A then list B, counted by its `INFO +0x00` and `+0x04`. The loader
//! `FUN_00478270` keeps them apart (`+0x1B4`/`+0x1B8` and `+0x1BC`/`+0x1C0` of the sub-renderable);
//! the colour submitter `0x478710` and the z submitter `0x478EF0` walk list A, the shadow submitters
//! `0x478BB0` and `0x47A860` walk list B and draw a record only when its material's runtime flags
//! have `0x100` (on-disk `0x080`). `ModelMesh::tris` is list A, `ModelMesh::shadow_tris` list B.
//!
//! * The Speed Boat's model (`0xB1EB099F`): group 0 is one list-B record (a two-triangle quad whose
//!   material has on-disk flags `0x0800` and no `0x080`), so no pass of the original draws it and the
//!   colour mesh holds none of it; every group's colour and shadow triangles are its list-A and
//!   list-B records as read straight from the descriptor rows (the codec refuses this container).
//! * Every model container of `vz.wad`: the census of the two lists, the groups whose list A is
//!   empty, and that every list-B triangle of a group with a list A is one of its list-A triangles;
//!   every container the independent codec [`mercs2_formats::model`] decodes draws its list-A
//!   records in colour and its list-B records in shadow.
//!
//! Game-gated: built by the `retail` feature, reads the `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails if it is absent.

use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use mercs2_formats::ffcs::load_ffcs_archive;
use mercs2_formats::model::{Geom, LodBlock, Model, PrimRecord, SubObject};
use mercs2_formats::model_cubeize::{read_model_meshes_segm, ModelMesh};
use mercs2_formats::sges::decompress_block;
use mercs2_formats::texture::{parse_mtrl, MtrlSource};
use mercs2_formats::types::TYPE_HASH_MODEL;
use mercs2_formats::ucfx::{read_ucfx_rows, walk_decompressed_block};

/// `civ_veh_boat_cigarette`, the `ModelName` of the Speed Boat template `0x80006A22`.
const SPEED_BOAT_MODEL: u32 = 0xB1EB_099F;

/// Every model container of the retail `vz.wad`: (block, name hash, container bytes).
fn retail_model_containers() -> Vec<(usize, u32, Vec<u8>)> {
    let wad = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|e| panic!("{e}"));
    let mut f = std::fs::File::open(&wad).expect("open vz.wad");
    let size = f.metadata().expect("stat vz.wad").len();
    let archive = load_ffcs_archive(&mut f, size).expect("read FFCS tables");
    let mut out = Vec::new();
    for block in 0..archive.indx.len() {
        let dec = decompress_block(&mut f, &archive.indx, block as u16).expect("decompress block");
        let (parsed, _) = walk_decompressed_block(&dec, "block");
        for (entry, c) in parsed.entries.iter().zip(parsed.containers.iter()) {
            if entry.type_hash == TYPE_HASH_MODEL {
                out.push((block, entry.name_hash, c.to_vec()));
            }
        }
    }
    out
}

/// The triangles `records` draw from `strip`, de-stripped on their own: record `r` is the strip
/// `strip[r.start .. r.start + r.prims + 2]`, winding alternating from its first index, degenerate
/// triangles and indices past `vertices` dropped.
fn destrip(strip: &[u16], records: &[PrimRecord], vertices: usize) -> Vec<[u32; 3]> {
    let mut out = Vec::new();
    for r in records {
        for k in 0..r.prims as usize {
            let i = r.start as usize + k;
            let (a, b, c) = (strip[i] as u32, strip[i + 1] as u32, strip[i + 2] as u32);
            if a == b || b == c || a == c || [a, b, c].iter().any(|&v| v as usize >= vertices) {
                continue;
            }
            out.push(if k % 2 == 0 { [a, b, c] } else { [a, c, b] });
        }
    }
    out
}

/// Each `PRMG` group of a decoded `GEOM`, in row order: (strip, list A, list B, vertex count).
fn codec_groups(g: &Geom) -> Vec<(&[u16], &[PrimRecord], &[PrimRecord], usize)> {
    let mut out = Vec::new();
    for s in &g.subs {
        match s {
            SubObject::Mesh { groups } => out.extend(
                groups.iter().map(|x| (x.strip.as_slice(), x.list_a.as_slice(), x.list_b.as_slice(), x.stream.vertex_count())),
            ),
            SubObject::Skin { groups } => out.extend(
                groups.iter().map(|x| (x.strip.as_slice(), x.list_a.as_slice(), x.list_b.as_slice(), x.stream.vertex_count())),
            ),
        }
    }
    out
}

/// What differs between `cubeize`'s groups and the codec's lists for the same container.
fn compare_with_codec(at: &str, meshes: &[ModelMesh], geom: &Geom, failures: &mut Vec<String>) {
    let groups = codec_groups(geom);
    if groups.len() != meshes.len() {
        failures.push(format!("{at}: the codec has {} groups and model_cubeize {}", groups.len(), meshes.len()));
        return;
    }
    for (m, (strip, a, b, vertices)) in meshes.iter().zip(groups) {
        let gi = m.group_index;
        if m.tris != destrip(strip, a, vertices) {
            failures.push(format!("{at} group {gi}: colour triangles are not its {} list-A records'", a.len()));
        }
        if m.shadow_tris != destrip(strip, b, vertices) {
            failures.push(format!("{at} group {gi}: shadow triangles are not its {} list-B records'", b.len()));
        }
        let widest = a.iter().map(|r| r.prims as u32).max().unwrap_or(0);
        if m.prmt_draw != widest {
            failures.push(format!("{at} group {gi}: prmt_draw {} and the widest list-A record draws {widest}", m.prmt_draw));
        }
    }
}

/// One `PRMG` group read straight from the descriptor rows: its `IBUF` strip, its list-A and list-B
/// records (`INFO +0x00` and `+0x04` of them, in that order in `PRMT`) and its vertex count
/// (`STRM` data bytes / the stride at `STRM` `info +4`).
struct RawGroup {
    strip: Vec<u16>,
    list_a: Vec<PrimRecord>,
    list_b: Vec<PrimRecord>,
    vertices: usize,
}

/// Every `PRMG` group of `c`, in row order, read from the rows alone. The containers the codec
/// refuses (the Speed Boat's carries a state machine) are read this way.
fn raw_groups(c: &[u8]) -> Vec<RawGroup> {
    let rows = read_ucfx_rows(c).unwrap_or_else(|e| panic!("{e}"));
    let data = u32::from_le_bytes(c[4..8].try_into().unwrap()) as usize;
    let body = |i: usize| {
        assert_ne!(rows[i].rel_off, u32::MAX, "row {i} is a marker");
        &c[data + rows[i].rel_off as usize..data + rows[i].rel_off as usize + rows[i].size as usize]
    };
    let kids = |p: usize| {
        let mut out = Vec::new();
        let mut i = p + 1;
        while i < p + 1 + rows[p].x3 as usize {
            out.push(i);
            i += 1 + rows[i].x3 as usize;
        }
        out
    };
    let named = |p: usize, tag: &[u8; 4]| -> usize {
        let k: Vec<usize> = kids(p).into_iter().filter(|&i| &rows[i].tag == tag).collect();
        let [i] = k.as_slice() else { panic!("row {p} has {} {} children", k.len(), String::from_utf8_lossy(tag)) };
        *i
    };
    let u32_at = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let u16_at = |b: &[u8], o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());
    let mut out = Vec::new();
    for p in (0..rows.len()).filter(|&i| &rows[i].tag == b"PRMG" && rows[i].rel_off == u32::MAX) {
        let info = body(named(p, b"INFO"));
        let (na, nb) = (u32_at(info, 0) as usize, u32_at(info, 4) as usize);
        let prmt = body(named(p, b"PRMT"));
        assert_eq!(prmt.len(), 16 * (na + nb), "PRMG row {p}: PRMT of {} bytes and INFO counts {na} + {nb}", prmt.len());
        let mut records: Vec<PrimRecord> = prmt
            .chunks_exact(16)
            .map(|r| PrimRecord {
                material: u32_at(r, 0),
                start: u32_at(r, 4),
                prims: u16_at(r, 8),
                min_index: u16_at(r, 10),
                max_index: u16_at(r, 12),
                unique_count: u16_at(r, 14),
            })
            .collect();
        let list_b = records.split_off(na);
        let (strm, ibuf) = (named(p, b"STRM"), named(p, b"IBUF"));
        let stride = u32_at(body(named(strm, b"info")), 4) as usize;
        let vertices = body(named(strm, b"data")).len() / stride;
        let count = u32_at(body(named(ibuf, b"info")), 0) as usize;
        let strip = body(named(ibuf, b"data"))[..2 * count].chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        out.push(RawGroup { strip, list_a: records, list_b, vertices });
    }
    out
}

#[test]
fn the_speed_boats_cockpit_quad_is_in_list_b_alone_and_draws_in_no_pass() {
    let all = retail_model_containers();
    // The resident container: the one with the model's MTRL (its LOD blocks are GEOM alone).
    let resident: Vec<&(usize, u32, Vec<u8>)> = all
        .iter()
        .filter(|(_, h, c)| *h == SPEED_BOAT_MODEL && parse_mtrl(c, MtrlSource::Model).is_ok_and(|m| !m.is_empty()))
        .collect();
    let [(block, _, container)] = resident.as_slice() else {
        panic!("0x{SPEED_BOAT_MODEL:08X}: {} resident containers", resident.len())
    };
    let materials = parse_mtrl(container, MtrlSource::Model).unwrap_or_else(|e| panic!("{e:?}"));
    let meshes = read_model_meshes_segm(container, None).unwrap_or_else(|e| panic!("block {block}: {e}"));
    let groups = raw_groups(container);
    assert_eq!(meshes.len(), groups.len());
    for (m, g) in meshes.iter().zip(&groups) {
        assert_eq!(m.tris, destrip(&g.strip, &g.list_a, g.vertices), "group {}: colour triangles", m.group_index);
        assert_eq!(m.shadow_tris, destrip(&g.strip, &g.list_b, g.vertices), "group {}: shadow triangles", m.group_index);
    }

    let quad = &groups[0];
    assert!(quad.list_a.is_empty(), "group 0 list A: {:?}", quad.list_a);
    assert_eq!(quad.list_b.len(), 1, "group 0 list B: {:?}", quad.list_b);
    let flags = materials[quad.list_b[0].material as usize].flags;
    assert_eq!(flags, 0x0800, "the quad's material flags");
    assert_eq!(flags & 0x0080, 0, "the quad's material is no shadow caster, so 0x478BB0 skips it");

    let mesh = &meshes[0];
    assert!(mesh.tris.is_empty() && mesh.submeshes.is_empty(), "group 0 draws {} colour triangles", mesh.tris.len());
    assert_eq!(mesh.prmt_draw, 0);
    assert_eq!(mesh.shadow_tris.len(), 2);
    assert_eq!(mesh.shadow_submeshes.len(), 1);
    assert_eq!((mesh.shadow_submeshes[0].material_index, mesh.shadow_submeshes[0].tri_count), (quad.list_b[0].material as usize, 2));

    // Every other group draws in colour.
    for m in &meshes[1..] {
        assert!(!m.tris.is_empty() && m.prmt_draw > 0, "group {} draws no colour triangle", m.group_index);
    }
}

#[test]
fn every_retail_groups_list_b_draws_only_list_a_triangles_except_the_shadow_only_groups() {
    let all = retail_model_containers();
    let mut failures = Vec::new();
    let (mut groups, mut with_b, mut colour_tris, mut shadow_tris, mut no_prmt) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let (mut checked_by_codec, mut b_outside_a) = (0usize, Vec::new());
    let mut shadow_only: BTreeSet<(u32, usize)> = BTreeSet::new();
    let mut neither = Vec::new();
    for (block, hash, c) in &all {
        let at = format!("block {block} container 0x{hash:08X}");
        let rows = read_ucfx_rows(c).unwrap_or_else(|e| panic!("{at}: {e}"));
        for (p, r) in rows.iter().enumerate().filter(|(_, r)| &r.tag == b"PRMG") {
            if !rows[p + 1..p + 1 + r.x3 as usize].iter().any(|k| &k.tag == b"PRMT") {
                no_prmt += 1;
            }
        }
        let meshes = match read_model_meshes_segm(c, None) {
            Ok(m) => m,
            Err(e) => {
                failures.push(format!("{at}: {e}"));
                continue;
            }
        };
        let geom = Model::decode(c).map(|m| m.geom).or_else(|_| LodBlock::decode(c).map(|l| l.geom));
        if let Ok(geom) = &geom {
            checked_by_codec += 1;
            compare_with_codec(&at, &meshes, geom, &mut failures);
        }
        for m in &meshes {
            groups += 1;
            colour_tris += m.tris.len();
            shadow_tris += m.shadow_tris.len();
            if !m.shadow_tris.is_empty() {
                with_b += 1;
            }
            match (m.tris.is_empty(), m.shadow_tris.is_empty()) {
                (true, false) => {
                    shadow_only.insert((*hash, m.group_index));
                }
                (true, true) => neither.push(format!("{at} group {}", m.group_index)),
                (false, _) => {
                    let key = |t: &[u32; 3]| {
                        let mut s = *t;
                        s.sort_unstable();
                        s
                    };
                    let a: HashSet<[u32; 3]> = m.tris.iter().map(key).collect();
                    let outside = m.shadow_tris.iter().filter(|t| !a.contains(&key(t))).count();
                    if outside > 0 {
                        b_outside_a.push(format!("{at} group {}: {outside} of {} list-B triangles", m.group_index, m.shadow_tris.len()));
                    }
                }
            }
        }
    }
    eprintln!(
        "model containers {}, {checked_by_codec} also decoded by the codec; groups {groups} ({with_b} with list B, \
         {no_prmt} PRMG without PRMT); colour triangles {colour_tris}, shadow triangles {shadow_tris}",
        all.len()
    );
    eprintln!("shadow-only groups {}: {shadow_only:08X?}", shadow_only.len());
    eprintln!("groups drawing in neither list: {}: {neither:?}", neither.len());
    eprintln!("groups with list-B triangles outside list A: {}: {b_outside_a:?}", b_outside_a.len());
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
    assert!(b_outside_a.is_empty(), "list-B triangles outside list A:\n{}", b_outside_a.join("\n"));
    assert!(neither.is_empty(), "groups that draw in neither list:\n{}", neither.join("\n"));
    assert_eq!(no_prmt, 0, "PRMG groups without a PRMT");
    assert_eq!((groups, with_b, colour_tris, shadow_tris), (57_083, 57_083, 15_750_435, 15_669_232), "groups, with list B, colour and shadow triangles");
    let want: BTreeSet<(u32, usize)> = [
        (0x044E_DB9C, 1),
        (0x0C95_FF35, 0),
        (0x299E_2340, 1),
        (0x36B4_3DD1, 0),
        (0x4D72_B2BC, 1),
        (0x4FC2_D374, 1),
        (0x60E7_FFEB, 1),
        (0x74EB_59B1, 0),
        (0x7990_5D82, 0),
        (0x9619_5816, 0),
        (0xA176_803B, 1),
        (0xB1EB_099F, 0),
        (0xD4E8_8AFD, 0),
        (0xEC6C_211D, 0),
        (0xFB89_A3B1, 5),
    ]
    .into_iter()
    .collect();
    assert_eq!(shadow_only, want, "the groups whose one record is in list B");
}
