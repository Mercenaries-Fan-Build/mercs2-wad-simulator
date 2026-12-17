//! Census of the `PHY2` records (`mercs2_formats::phy2_wrapper`) over every container of the retail
//! `vz.wad`: every `PHY2` chunk decodes, every pointer lands on a record, the node tree is one tree reached
//! from node 0, every shape record names its own element of the packfile's `WpArray`, its kind is that
//! element's class, and every `hkpMoppBvTreeShape` it names decodes with its code and mesh. The counts are
//! pinned.
//!
//! Game-gated: built by the `retail` feature, reads the `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails if it is absent.

use std::collections::BTreeMap;
use std::path::Path;

use mercs2_formats::ffcs::load_ffcs_archive;
use mercs2_formats::havok::{parse_packfile, Shape};
use mercs2_formats::phy2_wrapper::{mopp_object, parse_phy2_records, phy2_packfile, wp_array, Phy2Records};
use mercs2_formats::sges::decompress_block;
use mercs2_formats::ucfx::{extract_chunk_body, walk_decompressed_block};

#[derive(Default, Debug, PartialEq)]
struct Census {
    bodies: usize,
    nodes: usize,
    masses: usize,
    shapes: usize,
    /// Bodies with exactly one node that carries a mass record.
    single_root_bodies: usize,
    /// Joint records, those by kind and those no node names; none is named twice.
    joints: usize,
    joint_kinds: BTreeMap<u32, usize>,
    unnamed_joints: usize,
    /// Nodes on a first-child chain whose parent is null.
    null_parent_under_a_chain: usize,
    nodes_with_mass_and_shape: usize,
    /// Mass records whose `+0x04` is `FLT_MAX`.
    computed_inertia: usize,
    /// Mass records with a nonzero initial linear or angular velocity.
    nonzero_initial_velocity: usize,
    /// Mass records whose flags give a system-group slot other than 0.
    nonzero_group_slot: usize,
    /// Shape records by the class of the `WpArray` element they name.
    classes: BTreeMap<String, usize>,
    /// Shape records whose `+0x10` bit 0 is set.
    second_pass: usize,
    /// `hkpMoppBvTreeShape` elements decoded with their code and mesh.
    mopps_decoded: usize,
}

/// The kind word each `WpArray` class carries in its shape record (`+0x30`).
fn kind_of(class: &str) -> u32 {
    match class {
        "hkpBoxShape" => 0,
        "hkpSphereShape" => 1,
        "hkpCapsuleShape" => 2,
        "hkpConvexVerticesShape" => 3,
        "hkpMoppBvTreeShape" => 4,
        other => panic!("no kind pinned for {other}"),
    }
}

/// Every node reached from node 0 by first-child and next-sibling links; each child's parent the node
/// whose chain it is on or null (counted); the top chain without parents.
fn check_tree(r: &Phy2Records, tag: &str, c: &mut Census) {
    let mut seen = vec![false; r.nodes.len()];
    let mut stack = vec![(0usize, None::<usize>)];
    while let Some((first, parent)) = stack.pop() {
        let mut n = Some(first);
        while let Some(i) = n {
            assert!(!seen[i], "{tag}: node {i} reached twice");
            seen[i] = true;
            match (r.nodes[i].parent, parent) {
                (p, q) if p == q => {}
                (None, Some(_)) => c.null_parent_under_a_chain += 1,
                (p, q) => panic!("{tag}: node {i} has parent {p:?} but is on the chain of {q:?}"),
            }
            if let Some(ch) = r.nodes[i].first_child {
                stack.push((ch, Some(i)));
            }
            n = r.nodes[i].next_sibling;
        }
    }
    let missing: Vec<usize> = (0..seen.len()).filter(|&i| !seen[i]).collect();
    assert!(missing.is_empty(), "{tag}: nodes {missing:?} not reached from node 0");
}

#[test]
fn every_phy2_record_set_in_vz_wad_decodes() {
    let wad = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
    let mut f = std::fs::File::open(&wad).unwrap_or_else(|e| panic!("open {}: {e}", wad.display()));
    let size = f.metadata().expect("stat vz.wad").len();
    let arch = load_ffcs_archive(&mut f, size).expect("read FFCS tables");
    let mut c = Census::default();
    for block in 0..arch.indx.len() {
        let dec = decompress_block(&mut f, &arch.indx, block as u16).unwrap_or_else(|e| panic!("block {block}: {e}"));
        let (parsed, _) = walk_decompressed_block(&dec, "census");
        for (k, container) in parsed.containers.iter().enumerate() {
            let Some(body) = extract_chunk_body(container, b"PHY2") else { continue };
            let tag = format!("block {block} container {k} (0x{:08X})", parsed.entries[k].name_hash);
            let r = parse_phy2_records(&body).unwrap_or_else(|e| panic!("{tag}: {e}"));
            assert_eq!(r.header.name_hash, parsed.entries[k].name_hash, "{tag}: the header's name hash");
            let (pk, raw) = phy2_packfile(&body).unwrap_or_else(|e| panic!("{tag}: {e}"));
            assert!(!r.nodes.is_empty(), "{tag}: no node");
            check_tree(&r, &tag, &mut c);
            c.bodies += 1;
            c.nodes += r.nodes.len();
            c.masses += r.masses.len();
            c.shapes += r.shapes.len();
            c.single_root_bodies += usize::from(r.roots().len() == 1);
            c.joints += r.joints.len();
            for j in &r.joints {
                *c.joint_kinds.entry(j.kind).or_default() += 1;
            }
            let mut mass_users = vec![0usize; r.masses.len()];
            let mut shape_users = vec![0usize; r.shapes.len()];
            let mut joint_users = vec![0usize; r.joints.len()];
            for n in &r.nodes {
                if let Some(j) = n.joint {
                    joint_users[j] += 1;
                }
                c.nodes_with_mass_and_shape += usize::from(n.mass.is_some() && n.shape.is_some());
                if let Some(m) = n.mass {
                    mass_users[m] += 1;
                }
                if let Some(s) = n.shape {
                    shape_users[s] += 1;
                }
            }
            assert!(mass_users.iter().all(|&u| u == 1), "{tag}: mass record users {mass_users:?}");
            c.unnamed_joints += joint_users.iter().filter(|&&u| u == 0).count();
            assert!(joint_users.iter().all(|&u| u <= 1), "{tag}: joint record users {joint_users:?}");
            assert!(shape_users.iter().all(|&u| u == 1), "{tag}: shape record users {shape_users:?}");
            for m in &r.masses {
                c.computed_inertia += usize::from(m.inertia[0].to_bits() == 0x7F7F_FFFF);
                c.nonzero_initial_velocity += usize::from(m.linear_velocity.iter().chain(&m.angular_velocity).any(|v| *v != 0.0));
                c.nonzero_group_slot += usize::from((m.flags >> 5) & 15 != 0);
            }
            let array = wp_array(pk, &raw).unwrap_or_else(|e| panic!("{tag}: {e}"));
            let mut index_users = vec![0usize; array.len()];
            for s in &r.shapes {
                let i = s.shape_index() as usize;
                let e = array.get(i).unwrap_or_else(|| panic!("{tag}: shape index {i} past the {}-element WpArray", array.len()));
                assert_eq!(s.kind(), kind_of(&e.class), "{tag}: kind of a {} record", e.class);
                *c.classes.entry(e.class.clone()).or_default() += 1;
                c.second_pass += usize::from(s.pass_flags() & 1 == 1);
                index_users[i] += 1;
                if e.class == "hkpMoppBvTreeShape" {
                    mopp_object(pk, &raw, e.src).unwrap_or_else(|err| panic!("{tag}: shape index {i}: {err}"));
                    c.mopps_decoded += 1;
                }
            }
            assert!(index_users.iter().all(|&u| u <= 1), "{tag}: WpArray elements named by more than one record {index_users:?}");
        }
    }
    let classes: BTreeMap<String, usize> = [("hkpBoxShape", 724), ("hkpCapsuleShape", 11), ("hkpConvexVerticesShape", 18638), ("hkpMoppBvTreeShape", 4380), ("hkpSphereShape", 2)].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    let want = Census {
        bodies: 1964,
        nodes: 40243,
        masses: 16488,
        shapes: 23755,
        single_root_bodies: 769,
        joints: 469,
        joint_kinds: [(4, 448), (5, 7), (7, 7), (8, 7)].into_iter().collect(),
        unnamed_joints: 14,
        null_parent_under_a_chain: 400,
        nodes_with_mass_and_shape: 0,
        computed_inertia: 3770,
        nonzero_initial_velocity: 314,
        nonzero_group_slot: 0,
        classes,
        second_pass: 532,
        mopps_decoded: 4380,
    };
    assert_eq!(c, want);
}

/// The halfExtents (`+0x20`, x y z) of the boxes `0x2947A4B0`, `0x29F974A0`, `0x21C56FC0`, `0x296AE920` of the
/// capture `20261021_chris-jacobs-flying-winch`, bit for bit as `mercs2_physics`'s retail test pins them
/// (`body_construction_retail.rs`, `CAPTURED_BOX_HALF_EXTENTS`).
const CAPTURED_BOX_HALF_EXTENTS: [[u32; 3]; 4] = [
    [0x4049E791, 0x3FC43F32, 0x3F9EA690],
    [0x3FCD9A8D, 0x3C8840DE, 0x3EB9948E],
    [0x3F0B293D, 0x412DF464, 0x3F0B293D],
    [0x403D0108, 0x3D9DEDF2, 0x3D04C059],
];

/// A `hkpBoxShape` reads its half extents at `+32` (its convex radius at `+16`), as the physics reader does: each
/// captured box is found among the `vz.wad` packfiles' boxes bit for bit, and each shape's source names an
/// `hkpBoxShape` object in the packfile's virtual fixups.
#[test]
fn a_retail_box_reads_its_half_extents_at_plus_32() {
    let wad = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
    let mut f = std::fs::File::open(&wad).unwrap_or_else(|e| panic!("open {}: {e}", wad.display()));
    let size = f.metadata().expect("stat vz.wad").len();
    let arch = load_ffcs_archive(&mut f, size).expect("read FFCS tables");
    let mut boxes: Vec<[u32; 3]> = Vec::new();
    for block in 0..arch.indx.len() {
        let dec = decompress_block(&mut f, &arch.indx, block as u16).unwrap_or_else(|e| panic!("block {block}: {e}"));
        let (parsed, _) = walk_decompressed_block(&dec, "boxes");
        for (k, container) in parsed.containers.iter().enumerate() {
            let Some(body) = extract_chunk_body(container, b"PHY2") else { continue };
            let tag = format!("block {block} container {k} (0x{:08X})", parsed.entries[k].name_hash);
            let (pk, raw) = phy2_packfile(&body).unwrap_or_else(|e| panic!("{tag}: {e}"));
            let pf = parse_packfile(pk).unwrap_or_else(|e| panic!("{tag}: {e}"));
            assert_eq!(pf.sources.len(), pf.shapes.len(), "{tag}: one source per shape");
            for (shape, src) in pf.shapes.iter().zip(&pf.sources) {
                let Shape::Box { half_extents } = shape else { continue };
                let class = raw.vfixups.iter().find(|(s, _)| s == src).map(|(_, c)| c.as_str());
                assert_eq!(class, Some("hkpBoxShape"), "{tag}: the source 0x{src:X} of a box");
                boxes.push(half_extents.map(f32::to_bits));
            }
        }
    }
    assert!(!boxes.is_empty(), "no box in vz.wad's packfiles");
    for he in CAPTURED_BOX_HALF_EXTENTS {
        assert!(boxes.contains(&he), "no packfile box with the captured half extents {he:08X?}");
    }
}
