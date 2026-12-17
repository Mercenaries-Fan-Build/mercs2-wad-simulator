//! `model-collision` — a model container's drawing groups and collision, and the collision authored
//! from the model's own mesh.
//!
//! Usage:
//!   mercs2_probe model-collision report <container.ucfx>
//!   mercs2_probe model-collision author <container.ucfx> <mesh.blob> <out.ucfx>
//!
//! `report` prints the header box, every `PRMG` group (vertex and index counts, draw count, cull
//! bounds, the box of its decoded positions), how far any vertex reaches past the header box, the CSUM
//! check, and the `PHY2` (its 12 prefix words, Havok class counts, each mesh shape's box).
//!
//! `author` is for a container made by `inject_static` with one drawn group (the `MESH` blob's
//! geometry) and the donor's `PHY2`:
//! 1. hides every neutralised group's leftover donor geometry
//!    (`model_inject::collapse_undrawn_groups_in_place`);
//! 2. checks the blob is the geometry the drawn group carries, vertex for vertex, so the collision is
//!    in the render mesh's frame;
//! 3. builds one `WpMeshShape16` + MOPP from the blob's triangles (`phy2_build::build_phy2_multi_hashed`),
//!    with the 48-byte `PHY2` prefix retail single-mesh bodies carry (the container's owner hash kept in
//!    word 1), and splices it (`phy2_container::replace_phy2_in_container`);
//! 4. gates the result (below) and writes it only when every gate passes. Exit 0 = written, 1 = a gate
//!    failed or an input is wrong, 2 = usage.
//!
//! Gates: CSUM; no zero-size group buffer; no vertex past the header box; the prefix is the retail
//! single-mesh form; the `PHY2` re-parses with
//! one `WpArray`, one `WpMeshShape16`, one `hkpMoppBvTreeShape`, one `hkpMoppCode` and no hull; every
//! re-parsed triangle sits on the blob triangle within one quantization step; the wrapper chain and the
//! shape binding walk (`validate_multi_wrapper_chain`, `validate_multi_shape_binding`); the MOPP decodes
//! cleanly to keys `[0..ntris)`, every triangle's own box query returns it (no miss), and a box far
//! outside the mesh is pruned.

use mercs2_formats::crc32::crc32_mercs2;
use mercs2_formats::havok::{parse_phy2_body, Shape};
use mercs2_formats::model_inject::{
    assert_no_empty_drawing_group, collapse_undrawn_groups_in_place, group_draw_report, mesh_blob_parse,
};
use mercs2_formats::mopp;
use mercs2_formats::phy2_build::{
    build_phy2_multi_hashed, build_shared_mesh_set, validate_multi_shape_binding, validate_multi_wrapper_chain,
    MeshSoup,
};
use mercs2_formats::phy2_container::{phy2_span_in_container, replace_phy2_in_container};
use mercs2_formats::ucfx::{parse_ucfx_tree, UcfxNode};

use crate::dlc_census::group_positions;

/// A single-shape MOPP's child jumps are 16-bit; qm's `follow_geometry` splits a mesh above this many
/// triangles (`mercs2_quartermaster::build::regenerate_prop_collision`). One shape is asked for here,
/// so a larger mesh is refused rather than split.
const MAX_ONE_SHAPE_TRIS: usize = 8000;

pub fn run(args: &[String]) -> i32 {
    let r = match args.first().map(String::as_str) {
        Some("report") if args.len() == 2 => report(&args[1]),
        Some("author") if args.len() == 4 => author(&args[1], &args[2], &args[3]),
        _ => {
            eprintln!(
                "usage: mercs2_probe model-collision report <container.ucfx>\n       \
                 mercs2_probe model-collision author <container.ucfx> <mesh.blob> <out.ucfx>"
            );
            return 2;
        }
    };
    match r {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("model-collision: {e}");
            1
        }
    }
}

type Aabb = ([f32; 3], [f32; 3]);

fn aabb<'a>(pts: impl IntoIterator<Item = &'a [f32; 3]>) -> Aabb {
    let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for p in pts {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    (lo, hi)
}

fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn fmt_box(b: &Aabb) -> String {
    format!(
        "[{:.3}, {:.3}, {:.3}]..[{:.3}, {:.3}, {:.3}] (size {:.3} x {:.3} x {:.3} m)",
        b.0[0],
        b.0[1],
        b.0[2],
        b.1[0],
        b.1[1],
        b.1[2],
        b.1[0] - b.0[0],
        b.1[1] - b.0[1],
        b.1[2] - b.0[2]
    )
}

/// The container's header box: descriptor row 0's `INFO`, min `+4`, max `+16`.
fn header_box(tree: &[UcfxNode]) -> Result<Aabb, String> {
    let info = tree
        .iter()
        .find(|n| &n.tag == b"INFO")
        .and_then(|n| n.body.as_ref())
        .ok_or("container has no top-level INFO")?;
    if info.len() < 28 {
        return Err(format!("top-level INFO is {} bytes; the box needs 28", info.len()));
    }
    Ok((
        [f32_at(info, 4), f32_at(info, 8), f32_at(info, 12)],
        [f32_at(info, 16), f32_at(info, 20), f32_at(info, 24)],
    ))
}

/// Every `PRMG` group's children, in descriptor order (the order `model_inject` numbers groups in).
fn prmg_groups(nodes: &[UcfxNode]) -> Vec<&[UcfxNode]> {
    fn walk<'a>(nodes: &'a [UcfxNode], out: &mut Vec<&'a [UcfxNode]>) {
        for n in nodes {
            if &n.tag == b"PRMG" {
                out.push(&n.children);
            }
            walk(&n.children, out);
        }
    }
    let mut out = Vec::new();
    walk(nodes, &mut out);
    out
}

/// A group's `PRMG` `INFO` cull bounds: center `+20`, radius `+32`, min `+36`, max `+48`.
fn cull_bounds(group: &[UcfxNode]) -> Result<([f32; 3], f32, Aabb), String> {
    let b = group
        .iter()
        .find(|n| &n.tag == b"INFO")
        .and_then(|n| n.body.as_ref())
        .ok_or("a group has no PRMG INFO")?;
    if b.len() < 60 {
        return Err(format!("PRMG INFO is {} bytes; the cull bounds need 60", b.len()));
    }
    let v = |o: usize| [f32_at(b, o), f32_at(b, o + 4), f32_at(b, o + 8)];
    Ok((v(20), f32_at(b, 32), (v(36), v(48))))
}

/// The stored CSUM and the CRC of everything before the trailer.
fn csum_check(c: &[u8]) -> Result<(u32, u32), String> {
    let n = c.len();
    if n < 8 || &c[n - 8..n - 4] != b"CSUM" {
        return Err("container does not end in a CSUM trailer".into());
    }
    Ok((u32_at(c, n - 4), crc32_mercs2(&c[..n - 8])))
}

fn describe(c: &[u8]) -> Result<(), String> {
    let tree = parse_ucfx_tree(c)?;
    let hb = header_box(&tree)?;
    let (stored, computed) = csum_check(c)?;
    println!("  {} bytes; CSUM stored 0x{stored:08X}, computed 0x{computed:08X} ({})", c.len(), if stored == computed { "match" } else { "MISMATCH" });
    println!("  header box {}", fmt_box(&hb));
    let draws = group_draw_report(c)?;
    let groups = prmg_groups(&tree);
    if draws.len() != groups.len() {
        return Err(format!("{} groups by descriptor walk, {} by the tree", draws.len(), groups.len()));
    }
    let (mut all, mut reach) = (Vec::new(), 0f32);
    for (gi, g) in groups.iter().enumerate() {
        let pos = group_positions(g)?;
        let (cen, rad, cb) = cull_bounds(g)?;
        let pb = aabb(&pos);
        println!(
            "  group {gi}: {} vertices, {} indices, draw count {} ({})",
            pos.len(),
            draws[gi].1,
            draws[gi].2,
            if draws[gi].2 > 0 { "draws" } else { "does not draw" }
        );
        println!("    cull bounds center [{:.3}, {:.3}, {:.3}] radius {rad:.3} box {}", cen[0], cen[1], cen[2], fmt_box(&cb));
        println!("    vertex box {}", fmt_box(&pb));
        for v in &pos {
            for k in 0..3 {
                reach = reach.max(hb.0[k] - v[k]).max(v[k] - hb.1[k]);
            }
        }
        all.extend(pos);
    }
    println!("  all {} vertices: box {}; furthest reach past the header box {reach:.3} m", all.len(), fmt_box(&aabb(&all)));

    let (ps, pl) = phy2_span_in_container(c).ok_or("container has no PHY2")?;
    let body = &c[ps..ps + pl];
    if body.len() < 48 {
        return Err(format!("PHY2 body is {} bytes, shorter than the 48-byte prefix", body.len()));
    }
    let words: Vec<String> = (0..12).map(|i| format!("0x{:X}", u32_at(body, i * 4))).collect();
    println!("  PHY2 {} bytes; prefix words {}", body.len(), words.join(" "));
    let pf = parse_phy2_body(body)?;
    println!("    Havok {} packfile {} bytes", pf.version, pf.size);
    for (k, v) in &pf.class_counts {
        println!("    {k} x{v}");
    }
    for s in &pf.shapes {
        if let Shape::Mesh(m) = s {
            println!("    WpMeshShape16 {} triangles {} vertices, box {}", m.indices.len(), m.vertices.len(), fmt_box(&aabb(&m.vertices)));
        }
    }
    Ok(())
}

fn report(path: &str) -> Result<(), String> {
    let c = std::fs::read(path).map_err(|e| format!("read {path}: {e}"))?;
    println!("{path}");
    describe(&c)
}

fn gate(ok: bool, what: String) -> Result<(), String> {
    if ok {
        println!("  PASS {what}");
        Ok(())
    } else {
        Err(format!("gate FAILED: {what}"))
    }
}

fn author(container: &str, blob: &str, out: &str) -> Result<(), String> {
    let mut c = std::fs::read(container).map_err(|e| format!("read {container}: {e}"))?;
    let mesh = mesh_blob_parse(&std::fs::read(blob).map_err(|e| format!("read {blob}: {e}"))?)?;
    if mesh.tris.is_empty() {
        return Err(format!("{blob} has no triangles"));
    }
    if mesh.tris.len() > MAX_ONE_SHAPE_TRIS {
        return Err(format!(
            "{blob} has {} triangles; one MOPP shape holds at most {MAX_ONE_SHAPE_TRIS}",
            mesh.tris.len()
        ));
    }
    println!("input {container}");
    describe(&c)?;

    // 1. Hide the neutralised groups' leftover geometry.
    let collapsed = collapse_undrawn_groups_in_place(&mut c)?;
    println!("collapsed undrawn group(s) {collapsed:?} to the origin; cull bounds set to the header box");

    // 2. The blob must be the drawn group's geometry: same frame, vertex for vertex.
    let tree = parse_ucfx_tree(&c)?;
    let hb = header_box(&tree)?;
    let draws = group_draw_report(&c)?;
    let groups = prmg_groups(&tree);
    let drawn: Vec<usize> = draws.iter().filter(|d| d.2 > 0).map(|d| d.0).collect();
    if drawn.len() != 1 {
        return Err(format!("expected exactly one drawn group, found {drawn:?}"));
    }
    let gpos = group_positions(groups[drawn[0]])?;
    if gpos.len() != mesh.positions.len() {
        return Err(format!(
            "drawn group {} holds {} vertices, the blob {}: the blob is not this container's mesh",
            drawn[0],
            gpos.len(),
            mesh.positions.len()
        ));
    }
    // A half-float keeps 11 significant bits: rounding moves a value by at most |v| * 2^-11.
    let (mut worst, mut worst_tol) = (0f32, 0f32);
    for (a, b) in gpos.iter().zip(&mesh.positions) {
        for k in 0..3 {
            let tol = b[k].abs() * 2f32.powi(-11) + 1e-6;
            let d = (a[k] - b[k]).abs();
            if d > tol {
                return Err(format!("drawn group vertex {a:?} vs blob {b:?}: off by {d} > half-float rounding {tol}"));
            }
            if d > worst {
                worst = d;
                worst_tol = tol;
            }
        }
    }
    let blob_box = aabb(&mesh.positions);
    println!(
        "frame: drawn group {} equals the blob vertex for vertex (worst {worst:.5} m, its rounding bound {worst_tol:.5} m)",
        drawn[0]
    );
    println!("  blob box        {}", fmt_box(&blob_box));
    println!("  drawn group box {}", fmt_box(&aabb(&gpos)));
    println!("  header box      {}", fmt_box(&hb));

    // 3. Author the PHY2 from the blob's triangles and splice it.
    let (ps, pl) = phy2_span_in_container(&c).ok_or("container has no PHY2 to replace")?;
    let old = c[ps..ps + pl].to_vec();
    if old.len() < 48 {
        return Err("container PHY2 is shorter than the 48-byte prefix".into());
    }
    let soup: MeshSoup = (mesh.tris.clone(), mesh.positions.clone());
    let owner = u32_at(&old, 4);
    let authored = build_phy2_multi_hashed(owner, std::slice::from_ref(&soup))?;
    // The prefix of a single-WpMeshShape16 body, as retail writes it:
    //   [0x39, owner hash, 2, 1, 1, 0, 0, pool vertex count, packfile size, 0, 0, 0]
    // (retail props 0x86D7CF92 and 0xE8EB75D7 — `model-collision report` — and all 400 terrain cells,
    // docs/terrain_cell_format.md §8). The donor's own prefix is NOT kept: its words describe its own
    // shape set (words 3 and 4 = 18 = its 16 hulls + 2 meshes, word 6 = 182 = its hulls' plane count),
    // which this body no longer has. `build_phy2_multi_hashed` writes word 2 as the shape count (1);
    // retail writes 2 for one shape, so word 2 is set here. Word 1 keeps the container's owner hash
    // (the donor's, which its HIER root also carries).
    let mut body = authored[..48].to_vec();
    body[8..12].copy_from_slice(&2u32.to_le_bytes());
    body.extend_from_slice(&authored[48..]);
    let new_c = replace_phy2_in_container(&c, ps, pl, &body)?;

    // 4. Gates over the written bytes.
    println!("gates:");
    let (stored, computed) = csum_check(&new_c)?;
    gate(stored == computed, format!("CSUM 0x{stored:08X} == CRC 0x{computed:08X}"))?;
    let mut blk = vec![0u8; 20];
    blk[16..20].copy_from_slice(&(new_c.len() as u32).to_le_bytes());
    blk.extend_from_slice(&new_c);
    assert_no_empty_drawing_group(&blk)?;
    gate(true, "no group has a zero-size vertex or index buffer".into())?;
    let tree = parse_ucfx_tree(&new_c)?;
    let mut reach = 0f32;
    for g in prmg_groups(&tree) {
        for v in group_positions(g)? {
            for k in 0..3 {
                reach = reach.max(hb.0[k] - v[k]).max(v[k] - hb.1[k]);
            }
        }
    }
    gate(reach <= 1e-3, format!("no vertex past the header box (furthest {reach:.4} m)"))?;

    let (ps2, pl2) = phy2_span_in_container(&new_c).ok_or("written container has no PHY2")?;
    let wb = &new_c[ps2..ps2 + pl2];
    gate(wb == body.as_slice(), format!("PHY2 body in place ({} bytes)", wb.len()))?;
    let pf = parse_phy2_body(wb)?;
    for (class, want) in [("WpArray", 1u32), ("WpMeshShape16", 1), ("hkpMoppBvTreeShape", 1), ("hkpMoppCode", 1)] {
        let got = pf.class_counts.get(class).copied().unwrap_or(0);
        gate(got == want, format!("{class} x{got} (want {want})"))?;
    }
    let hulls = pf.class_counts.get("hkpConvexVerticesShape").copied().unwrap_or(0);
    gate(hulls == 0, format!("hkpConvexVerticesShape x{hulls} (want 0)"))?;
    let meshes: Vec<_> = pf
        .shapes
        .iter()
        .filter_map(|s| match s {
            Shape::Mesh(m) => Some(m),
            _ => None,
        })
        .collect();
    gate(meshes.len() == 1, format!("{} WpMeshShape16 shape(s) decoded (want 1)", meshes.len()))?;
    let m = meshes[0];
    gate(m.indices.len() == mesh.tris.len(), format!("{} triangles re-parsed (blob {})", m.indices.len(), mesh.tris.len()))?;
    let cbox = aabb(&m.vertices);
    // One quantization step per axis: the pool is u16 over the mesh's extent.
    let step: [f32; 3] = std::array::from_fn(|k| (blob_box.1[k] - blob_box.0[k]) / 65535.0);
    let mut tri_err = 0f32;
    for (t, (pt, bt)) in m.indices.iter().zip(&mesh.tris).enumerate() {
        for j in 0..3 {
            let (a, b) = (m.vertices[pt[j] as usize], mesh.positions[bt[j] as usize]);
            for k in 0..3 {
                let d = (a[k] - b[k]).abs();
                if d > step[k] + 1e-5 {
                    return Err(format!("gate FAILED: triangle {t} corner {j} re-parsed {a:?}, blob {b:?}"));
                }
                tri_err = tri_err.max(d);
            }
        }
    }
    gate(true, format!("every re-parsed triangle sits on its blob triangle (worst {tri_err:.5} m, step {:.5} m)", step.iter().cloned().fold(0f32, f32::max)))?;
    let frame_ok = (0..3).all(|k| (cbox.0[k] - blob_box.0[k]).abs() <= step[k] + 1e-5 && (cbox.1[k] - blob_box.1[k]).abs() <= step[k] + 1e-5);
    gate(frame_ok, format!("collision box {} == render box {}", fmt_box(&cbox), fmt_box(&blob_box)))?;

    let sms = build_shared_mesh_set(std::slice::from_ref(&soup))?;
    let want: [u32; 12] = [0x39, owner, 2, 1, 1, 0, 0, sms.pool.len() as u32, pf.size as u32, 0, 0, 0];
    let got: Vec<u32> = (0..12).map(|i| u32_at(wb, i * 4)).collect();
    gate(got == want, format!("PHY2 prefix {got:X?} is the retail single-mesh form {want:X?}"))?;

    let pkend = 48 + u32_at(wb, 32) as usize;
    validate_multi_wrapper_chain(wb, pkend, &sms.pool, &[mesh.tris.len() as u32])?;
    gate(true, format!("wrapper chain walks from body offset {pkend}"))?;
    validate_multi_shape_binding(wb, 1)?;
    gate(true, "WpArray binds one distinct shape".into())?;

    let mopps = mopp::extract_mopp_with_info(wb);
    gate(mopps.len() == 1, format!("{} hkpMoppCode buffer(s) (want 1)", mopps.len()))?;
    let (code, info) = &mopps[0];
    let dec = mopp::decode(code);
    gate(dec.error.is_none() && dec.consumed == code.len(), format!("MOPP decodes cleanly, {} of {} bytes walked", dec.consumed, code.len()))?;
    let n = mesh.tris.len() as u32;
    let (keys, range, missing) = dec.key_summary();
    gate(
        keys.len() == n as usize && range == Some((0, n - 1)) && missing.is_empty(),
        format!("MOPP keys: {} distinct, range {range:?}, {} missing (want [0..{n}))", keys.len(), missing.len()),
    )?;
    let tri_box = |t: usize| aabb(m.indices[t].iter().map(|&i| &m.vertices[i as usize]));
    let mut misses = Vec::new();
    for t in 0..m.indices.len() {
        let (lo, hi) = tri_box(t);
        if !mopp::query_aabb(code, info, lo, hi).contains(&(t as u32)) {
            misses.push(t);
        }
    }
    gate(misses.is_empty(), format!("no-miss: every one of {n} triangles is returned by its own box query (misses {misses:?})"))?;
    let em = (0..3).map(|k| cbox.1[k] - cbox.0[k]).fold(1f32, f32::max);
    let far = mopp::query_aabb(code, info, [cbox.1[0] + em + 50.0, cbox.0[1], cbox.0[2]], [cbox.1[0] + em + 60.0, cbox.1[1], cbox.1[2]]).len();
    let (t0lo, t0hi) = tri_box(0);
    let near0 = mopp::query_aabb(code, info, t0lo, t0hi).len();
    gate(far < n as usize && near0 < n as usize, format!("pruning: far box {far} of {n}, triangle 0's box {near0} of {n}"))?;

    std::fs::write(out, &new_c).map_err(|e| format!("write {out}: {e}"))?;
    println!("wrote {out}");
    describe(&new_c)
}
