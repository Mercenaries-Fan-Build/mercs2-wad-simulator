//! Mercenaries 1 SW level → Mercs2 data, as probe subcommands.
//!
//! - `mercs1-mesh-blob --msh <file.msh> --out <file.blob>`: decode one Mercs1 `.msh` (LOD1, world transforms
//!   applied) and write the `MESH` blob `inject_static` consumes. Prints the winding agreement so a flipped
//!   strip shows up before any render.
//! - `sw-placements --devkit <Final_Editor_And_Projects_Folders> --out <file.tsv>`: convert every SW
//!   placement (base `SW.wld` plus the mission `SW_*.lyr` layers) into one TSV row. Exits 1 when a placement
//!   has no geometry on disk, a bad quaternion, or a position outside the registration grid.
//! - `donor-scan --wad <vz.wad> [--names <json>] --filter <substr> [--tsv <file>]`: list the Mercs2 models
//!   whose name contains `<substr>` with their STRM group count and bounds, so a donor can be picked from
//!   data.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use mercs2_engine::wad;
use mercs2_formats::mercs1_msh::{read_mercs1_msh, read_mercs1_msh_full};
use mercs2_formats::model_cubeize::describe_model_strms;
use mercs2_formats::model_inject::{mesh_blob_bytes, ExternalMesh};
use mercs2_formats::terrainmesh::TerrainCell;
use mercs2_quartermaster::names::{NameTable, PRODUCTION_NAMES};

/// Mercs2's spatial registration grid: ±4096 m on X and Z, 256 m cells, Y band over [-512, 512) (memory
/// `mercs2-spatial-registration-grid`, read from the PC decompile).
const GRID_HALF_M: f32 = 4096.0;
const Y_BAND_LO: f32 = -512.0;
const Y_BAND_HI: f32 = 512.0;

fn usage(msg: &str) -> i32 {
    eprintln!("{msg}");
    2
}

/// Winding agreement as the probe's `wad-meshes` reports it: the fraction of triangles whose geometric
/// normal points the same way as the vertex normal. Near 1 means the triangle order is CCW-outward.
fn winding_agreement(m: &ExternalMesh) -> Option<f64> {
    if m.normals.is_empty() || m.tris.is_empty() {
        return None;
    }
    let (mut agree, mut total) = (0u64, 0u64);
    for t in &m.tris {
        let (p0, p1, p2) = (m.positions[t[0] as usize], m.positions[t[1] as usize], m.positions[t[2] as usize]);
        let e1 = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
        let e2 = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
        let gn = [
            e1[1] * e2[2] - e1[2] * e2[1],
            e1[2] * e2[0] - e1[0] * e2[2],
            e1[0] * e2[1] - e1[1] * e2[0],
        ];
        let n = m.normals[t[0] as usize];
        if gn[0] * n[0] + gn[1] * n[1] + gn[2] * n[2] > 0.0 {
            agree += 1;
        }
        total += 1;
    }
    Some(agree as f64 / total as f64)
}

/// `mercs1-mesh-inspect --msh <file.msh>`: full decode — materials (with diffuse texture), every LOD
/// group with its triangle count and the materials its segments use, and the collision proxies. The
/// faithful-conversion view of a `.msh`, the input to the model build.
pub fn mesh_inspect(msh: &str) -> i32 {
    if msh.is_empty() {
        return usage("mercs1-mesh-inspect: usage: mercs2_probe mercs1-mesh-inspect --msh <file.msh>");
    }
    let bytes = match fs::read(msh) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("mercs1-mesh-inspect: read {msh}: {e}");
            return 1;
        }
    };
    let model = match read_mercs1_msh_full(&bytes) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("mercs1-mesh-inspect: {msh}: {e}");
            return 1;
        }
    };
    println!("{msh}");
    println!("root node: {}", model.root);
    println!("materials: {}", model.materials.len());
    for (i, m) in model.materials.iter().enumerate() {
        let tex: Vec<String> = m
            .textures
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.is_empty())
            .map(|(s, t)| format!("slot{s}={t}"))
            .collect();
        println!("  [{i}] {:?}  {}", m.name, if tex.is_empty() { "(no texture)".to_string() } else { tex.join(" ") });
    }
    println!("LOD groups: {}", model.lods.len());
    for g in &model.lods {
        let mut mats: Vec<usize> = g.segments.iter().map(|s| s.material).collect();
        mats.sort_unstable();
        mats.dedup();
        let verts: usize = g.segments.iter().map(|s| s.positions.len()).sum();
        println!(
            "  {:?}: {} segments, {} vertices, {} triangles; materials {:?}",
            g.name,
            g.segments.len(),
            verts,
            g.triangles(),
            mats
        );
    }
    let coll_tris: usize = model.collision.iter().map(|c| c.tris.len()).sum();
    println!("collision proxies: {} ({} triangles total)", model.collision.len(), coll_tris);
    for c in &model.collision {
        println!("  {:?}: {} vertices, {} triangles", c.name, c.positions.len(), c.tris.len());
    }
    0
}

/// Decode an uncompressed true-colour Targa (`.tga`, image type 2, 24/32 bpp, BGR(A)) into top-origin
/// RGBA8. Mercs1's `.tga` textures are this form. Colour-mapped or RLE Targas are a hard error.
fn decode_tga(b: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if b.len() < 18 {
        return Err("TGA shorter than its 18-byte header".into());
    }
    let idlen = b[0] as usize;
    if b[1] != 0 {
        return Err("colour-mapped TGA is not supported".into());
    }
    if b[2] != 2 {
        return Err(format!("TGA image type {} is not supported (only 2, uncompressed true-colour)", b[2]));
    }
    let w = u16::from_le_bytes([b[12], b[13]]) as usize;
    let h = u16::from_le_bytes([b[14], b[15]]) as usize;
    let bpp = b[16];
    if bpp != 24 && bpp != 32 {
        return Err(format!("TGA {bpp} bpp is not supported (only 24 or 32)"));
    }
    let top_origin = b[17] & 0x20 != 0;
    let bytes_pp = (bpp / 8) as usize;
    let data_off = 18 + idlen;
    let need = data_off + w * h * bytes_pp;
    if b.len() < need {
        return Err(format!("TGA truncated: need {need} bytes, have {}", b.len()));
    }
    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        let src_row = if top_origin { y } else { h - 1 - y };
        for x in 0..w {
            let si = data_off + (src_row * w + x) * bytes_pp;
            let di = (y * w + x) * 4;
            rgba[di] = b[si + 2]; // R  (file is BGRA)
            rgba[di + 1] = b[si + 1]; // G
            rgba[di + 2] = b[si]; // B
            rgba[di + 3] = if bytes_pp == 4 { b[si + 3] } else { 255 };
        }
    }
    Ok((w as u32, h as u32, rgba))
}

/// `mercs1-tga-png --tga <file.tga> --png <file.png>`: convert a Mercs1 Targa to an 8-bit RGBA PNG,
/// the form qm's `add_model`/`textures:` lowering reads. Reports the alpha range so a flat-opaque map
/// (→ BC1) is told apart from one with real transparency (→ BC3).
pub fn tga_png(tga: &str, png_path: &str) -> i32 {
    if tga.is_empty() || png_path.is_empty() {
        return usage("mercs1-tga-png: usage: mercs2_probe mercs1-tga-png --tga <file.tga> --png <file.png>");
    }
    let bytes = match fs::read(tga) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("mercs1-tga-png: read {tga}: {e}");
            return 1;
        }
    };
    let (w, h, rgba) = match decode_tga(&bytes) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("mercs1-tga-png: {tga}: {e}");
            return 1;
        }
    };
    let (min_a, max_a) = rgba.iter().skip(3).step_by(4).fold((255u8, 0u8), |(lo, hi), &a| (lo.min(a), hi.max(a)));
    let file = match std::fs::File::create(png_path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("mercs1-tga-png: create {png_path}: {e}");
            return 1;
        }
    };
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let r = enc
        .write_header()
        .and_then(|mut wr| wr.write_image_data(&rgba));
    if let Err(e) = r {
        eprintln!("mercs1-tga-png: write {png_path}: {e}");
        return 1;
    }
    println!(
        "{tga}: {w}x{h} -> {png_path} (RGBA8); alpha {min_a}..{max_a}{}",
        if min_a == 255 { " (opaque → BC1)" } else { " (real alpha → BC3)" }
    );
    0
}

/// `mercs1-texture --tga <file.tga> --name <texname> --out <file.ucfx>`: convert a Mercs1 Targa into a
/// fully-resident Mercs2 texture asset (BC3/DXT5 when the source carries real alpha, else BC1/DXT1),
/// named `<texname>` (its asset hash is `pandemic_hash_m2(texname)`). This is the model's own skin,
/// referenced by the fresh model's MTRL diffuse slot.
pub fn texture(tga: &str, name: &str, out: &str, opaque: bool) -> i32 {
    use mercs2_formats::texture_encode::{encode_bc1, encode_bc3, mip_chain, ucfx_texture};
    if tga.is_empty() || name.is_empty() || out.is_empty() {
        return usage("mercs1-texture: usage: mercs2_probe mercs1-texture --tga <file.tga> --name <texname> --out <file.ucfx> [--opaque]");
    }
    let bytes = match fs::read(tga) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("mercs1-texture: read {tga}: {e}");
            return 1;
        }
    };
    let (w, h, rgba) = match decode_tga(&bytes) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("mercs1-texture: {tga}: {e}");
            return 1;
        }
    };
    let (w, h) = (w as usize, h as usize);
    let has_alpha = rgba.iter().skip(3).step_by(4).any(|&a| a != 255);
    // `--opaque` forces BC1 and discards the alpha channel. A Mercs1 diffuse TGA often carries a
    // spec/mask in alpha rather than a transparency cutout; bound to an alpha-tested Mercs2 material
    // that alpha punches holes in an opaque surface (e.g. a building wall). BC1 leaves no alpha to
    // test, so the surface stays solid.
    let use_alpha = has_alpha && !opaque;
    let (body, fourcc) = if use_alpha {
        let px: Vec<f32> = rgba.iter().map(|&b| b as f32).collect();
        (mip_chain(w, h, 4, &px, |w, h, p| encode_bc3(w, h, p)), *b"DXT5")
    } else {
        let mut px = vec![0.0f32; w * h * 3];
        for i in 0..w * h {
            for k in 0..3 {
                px[i * 3 + k] = rgba[i * 4 + k] as f32;
            }
        }
        (mip_chain(w, h, 3, &px, |w, h, p| encode_bc1(w, h, p)), *b"DXT1")
    };
    let container = ucfx_texture(name, w, h, &fourcc, &body);
    if let Err(e) = fs::write(out, &container) {
        eprintln!("mercs1-texture: write {out}: {e}");
        return 1;
    }
    let hash = mercs2_formats::hash::pandemic_hash_m2(name);
    println!(
        "{tga}: {w}x{h} {}{} -> {out}; '{name}' = 0x{hash:08X}, container {} bytes",
        if use_alpha { "BC3/DXT5" } else { "BC1/DXT1" },
        if has_alpha && opaque { " (alpha dropped: --opaque)" } else { "" },
        container.len()
    );
    0
}

/// `mercs1-mesh-glb --msh <file.msh> --out <file.glb> [--lod <index>]`: export ONE drawable LOD group
/// (real UVs V-flipped by the reader, positions verbatim in Mercs1 model space — Y-up, metres) as a
/// rigid GLB. With `--blob <file.bin>` it also writes the matching `MESH` blob that `inject_static`
/// conforms into a donor group and `model-collision author` bakes collision from.
///
/// A model with more than one LOD group needs `--lod <index>`: merging the groups would overlap
/// coplanar geometry (z-fighting in the render, duplicate coplanar triangles in the MOPP). A
/// single-LOD model may omit `--lod`. `mercs1-mesh-inspect` lists the groups and their indices.
pub fn mesh_glb(msh: &str, out: &str, blob: &str, lod: Option<usize>) -> i32 {
    if msh.is_empty() || out.is_empty() {
        return usage("mercs1-mesh-glb: usage: mercs2_probe mercs1-mesh-glb --msh <file.msh> --out <file.glb> [--blob <file.bin>] [--lod <index>]");
    }
    let bytes = match fs::read(msh) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("mercs1-mesh-glb: read {msh}: {e}");
            return 1;
        }
    };
    let model = match read_mercs1_msh_full(&bytes) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("mercs1-mesh-glb: {msh}: {e}");
            return 1;
        }
    };
    // Export ONE LOD group: a rigid draw group hosts one mesh, and merging LOD rungs overlaps
    // coplanar geometry. Hard-fail on an ambiguous multi-LOD model rather than silently overlap.
    let lod_indices: Vec<usize> = match lod {
        Some(i) if i < model.lods.len() => vec![i],
        Some(i) => {
            eprintln!(
                "mercs1-mesh-glb: {msh}: --lod {i} out of range; the model has {} LOD group(s)",
                model.lods.len()
            );
            return 1;
        }
        None if model.lods.len() <= 1 => (0..model.lods.len()).collect(),
        None => {
            let listing = model
                .lods
                .iter()
                .enumerate()
                .map(|(i, g)| format!("{i}={} ({} tris)", g.name, g.triangles()))
                .collect::<Vec<_>>()
                .join(", ");
            eprintln!(
                "mercs1-mesh-glb: {msh}: {} LOD groups [{listing}]; pass --lod <index> to pick one \
                 (merging them overlaps geometry)",
                model.lods.len()
            );
            return 1;
        }
    };
    let (mut pos, mut nrm, mut uv, mut tris) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for &gi in &lod_indices {
        for s in &model.lods[gi].segments {
            let base = pos.len() as u32;
            pos.extend(s.positions.iter().copied());
            nrm.extend(s.normals.iter().copied());
            uv.extend(s.uvs.iter().copied());
            tris.extend(s.tris.iter().map(|t| [t[0] + base, t[1] + base, t[2] + base]));
        }
    }
    if tris.is_empty() {
        eprintln!("mercs1-mesh-glb: {msh}: no drawable triangles");
        return 1;
    }
    if pos.len() > 65_535 {
        eprintln!("mercs1-mesh-glb: {msh}: {} vertices exceed the u16 rigid cap", pos.len());
        return 1;
    }
    if let Err(e) = mercs2_formats::mesh_import::write_rigid_glb(Path::new(out), &pos, &nrm, &uv, &tris) {
        eprintln!("mercs1-mesh-glb: {e}");
        return 1;
    }
    if !blob.is_empty() {
        let em = ExternalMesh {
            positions: pos.clone(),
            normals: nrm.clone(),
            uvs: uv.clone(),
            tris: tris.clone(),
            ..Default::default()
        };
        match mesh_blob_bytes(&em) {
            Ok(b) => {
                if let Err(e) = fs::write(blob, &b) {
                    eprintln!("mercs1-mesh-glb: write {blob}: {e}");
                    return 1;
                }
                println!("also wrote MESH blob -> {blob} ({} bytes)", b.len());
            }
            Err(e) => {
                eprintln!("mercs1-mesh-glb: MESH blob: {e}");
                return 1;
            }
        }
    }
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for p in &pos {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    println!(
        "{msh}: {} drawable vertices, {} triangles -> {out}; vertex box [{:.2},{:.2},{:.2}]..[{:.2},{:.2},{:.2}]",
        pos.len(),
        tris.len(),
        lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]
    );
    0
}

pub fn mesh_blob(msh: &str, out: &str) -> i32 {
    if msh.is_empty() || out.is_empty() {
        return usage("mercs1-mesh-blob: usage: mercs2_probe mercs1-mesh-blob --msh <file.msh> --out <file.blob>");
    }
    let bytes = match fs::read(msh) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("mercs1-mesh-blob: read {msh}: {e}");
            return 1;
        }
    };
    let model = match read_mercs1_msh(&bytes) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("mercs1-mesh-blob: {msh}: {e}");
            return 1;
        }
    };
    let blob = match mesh_blob_bytes(&model.mesh) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("mercs1-mesh-blob: {e}");
            return 1;
        }
    };
    if let Err(e) = fs::write(out, &blob) {
        eprintln!("mercs1-mesh-blob: write {out}: {e}");
        return 1;
    }
    println!(
        "{msh}: {} segments, {} vertices, {} triangles; nodes used {}, skipped {}",
        model.segments,
        model.mesh.positions.len(),
        model.mesh.tris.len(),
        model.nodes_used.len(),
        model.nodes_skipped.len()
    );
    for (name, why) in &model.nodes_skipped {
        println!("  skipped {name:?}: {why}");
    }
    match winding_agreement(&model.mesh) {
        Some(w) => println!("winding: {:.1}% of triangles agree with their vertex normals", 100.0 * w),
        None => println!("winding: no normals to check"),
    }
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for p in &model.mesh.positions {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    println!(
        "extent: x {:.2} m, y {:.2} m, z {:.2} m (footprint {:.2} m)",
        hi[0] - lo[0],
        hi[1] - lo[1],
        hi[2] - lo[2],
        (hi[0] - lo[0]).max(hi[2] - lo[2])
    );
    println!("wrote {out} ({} bytes)", blob.len());
    0
}

/// One placement row, read from an `Object(...) { ... }` block.
#[derive(Debug, Default)]
struct Placement {
    layer: String,
    template: String,
    geometry: String,
    objtype: String,
    pos: Option<[f32; 3]>,
    rot_wxyz: Option<[f32; 4]>,
    team: String,
    netid: String,
}

fn quoted(s: &str) -> Result<&str, String> {
    let t = s.trim();
    t.strip_prefix('"')
        .and_then(|r| r.strip_suffix('"'))
        .ok_or_else(|| format!("expected a quoted string, got {t:?}"))
}

fn floats(inner: &str, n: usize) -> Result<Vec<f32>, String> {
    let vals: Vec<f32> = inner
        .split(',')
        .map(|v| v.trim().parse::<f32>().map_err(|e| format!("bad float {v:?}: {e}")))
        .collect::<Result<_, _>>()?;
    if vals.len() != n {
        return Err(format!("expected {n} values, got {}", vals.len()));
    }
    Ok(vals)
}

fn parse_layer(text: &str, layer: &str, out: &mut Vec<Placement>) -> Result<(), String> {
    let mut cur: Option<Placement> = None;
    // Brace depth inside the open Object (1 = its own block). Braces outside an Object belong to
    // top-level blocks such as `Camera(...) { ... }` and are ignored.
    let mut depth = 0usize;
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim();
        let at = |msg: String| format!("{layer}:{}: {msg}", lineno + 1);
        if let Some(head) = line.strip_prefix("Object(") {
            if cur.is_some() {
                return Err(at("Object started before the previous one closed".into()));
            }
            let inner = head.strip_suffix(");").or_else(|| head.strip_suffix(')')).ok_or_else(|| at(format!("bad Object header {line:?}")))?;
            let parts: Vec<&str> = inner.splitn(3, ',').collect();
            if parts.len() != 3 {
                return Err(at(format!("Object header needs name, template, seq: {line:?}")));
            }
            quoted(parts[0]).map_err(&at)?;
            let template = quoted(parts[1]).map_err(&at)?.to_string();
            parts[2].trim().parse::<i64>().map_err(|e| at(format!("bad seq {:?}: {e}", parts[2])))?;
            cur = Some(Placement { layer: layer.to_string(), template, ..Default::default() });
            depth = 0;
            continue;
        }
        if line == "{" {
            if cur.is_some() {
                depth += 1;
            }
            continue;
        }
        if line == "}" {
            if cur.is_none() {
                continue;
            }
            if depth > 1 {
                depth -= 1;
            } else {
                if let Some(p) = cur.take() {
                    out.push(p);
                }
                depth = 0;
            }
            continue;
        }
        let Some(p) = cur.as_mut() else { continue };
        if let Some(v) = line.strip_prefix("ChildRotation(").and_then(|r| r.strip_suffix(");")) {
            let f = floats(v, 4).map_err(&at)?;
            p.rot_wxyz = Some([f[0], f[1], f[2], f[3]]);
        } else if let Some(v) = line.strip_prefix("ChildPosition(").and_then(|r| r.strip_suffix(");")) {
            let f = floats(v, 3).map_err(&at)?;
            p.pos = Some([f[0], f[1], f[2]]);
        } else if let Some(v) = line.strip_prefix("GeometryFile(").and_then(|r| r.strip_suffix(");")) {
            p.geometry = quoted(v).map_err(&at)?.to_string();
        } else if let Some(v) = line.strip_prefix("objectType(").and_then(|r| r.strip_suffix(");")) {
            p.objtype = quoted(v).map_err(&at)?.to_string();
        } else if let Some(v) = line.strip_prefix("Team(").and_then(|r| r.strip_suffix(");")) {
            p.team = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("NetworkId(").and_then(|r| r.strip_suffix(");")) {
            p.netid = v.trim().to_string();
        }
    }
    if cur.is_some() {
        return Err(format!("{layer}: file ends inside an Object block"));
    }
    Ok(())
}

/// Lower-cased basenames of every `.msh` under a `MODELS` folder, skipping sound and animation trees.
fn model_names_on_disk(root: &Path, out: &mut BTreeSet<String>) -> Result<(), String> {
    let entries = fs::read_dir(root).map_err(|e| format!("read {}: {e}", root.display()))?;
    for entry in entries {
        let path = entry.map_err(|e| format!("read {}: {e}", root.display()))?.path();
        let text = path.to_string_lossy();
        if text.contains("SOUND") || text.contains("ANIMATIONS") {
            continue;
        }
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == "MODELS") {
                collect_msh(&path, out)?;
            } else {
                model_names_on_disk(&path, out)?;
            }
        }
    }
    Ok(())
}

fn collect_msh(dir: &Path, out: &mut BTreeSet<String>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))? {
        let path = entry.map_err(|e| format!("read {}: {e}", dir.display()))?.path();
        if path.is_dir() {
            collect_msh(&path, out)?;
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("msh")) {
            if let Some(stem) = path.file_stem() {
                out.insert(stem.to_string_lossy().to_ascii_lowercase());
            }
        }
    }
    Ok(())
}

fn y_band(y: f32) -> (u8, bool) {
    if y >= Y_BAND_HI {
        (3, true)
    } else if y < Y_BAND_LO {
        (0, true)
    } else {
        (((y - Y_BAND_LO) / 256.0) as u8, false)
    }
}

pub fn sw_placements(devkit: &str, out: &str) -> i32 {
    if devkit.is_empty() || out.is_empty() {
        return usage("sw-placements: usage: mercs2_probe sw-placements --devkit <Final_Editor_And_Projects_Folders> --out <file.tsv>");
    }
    let design = Path::new(devkit).join("Editor/BUILD/DATA/MAP/DESIGN/SW");
    let map_root = Path::new(devkit).join("Editor/BUILD/DATA/MAP");
    let mut files: Vec<(String, PathBuf)> = vec![("base".to_string(), design.join("SW.wld"))];
    let mut lyr: Vec<PathBuf> = match fs::read_dir(&design) {
        Ok(rd) => rd
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("SW_") && n.to_string_lossy().ends_with(".lyr")))
            .collect(),
        Err(e) => {
            eprintln!("sw-placements: read {}: {e}", design.display());
            return 1;
        }
    };
    lyr.sort();
    for p in lyr {
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        files.push((name, p));
    }

    let mut rows: Vec<Placement> = Vec::new();
    for (layer, path) in &files {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("sw-placements: read {}: {e}", path.display());
                return 1;
            }
        };
        if let Err(e) = parse_layer(&text, layer, &mut rows) {
            eprintln!("sw-placements: {e}");
            return 1;
        }
    }

    let mut on_disk = BTreeSet::new();
    if let Err(e) = model_names_on_disk(&map_root, &mut on_disk) {
        eprintln!("sw-placements: {e}");
        return 1;
    }

    let mut missing_field = 0usize;
    let mut bad_norm = 0usize;
    let mut no_msh = 0usize;
    let mut off_grid = 0usize;
    let mut clamped: Vec<String> = Vec::new();
    let mut body = String::from("layer\ttemplate\tgeometry\tobjtype\tx\ty\tz\tqx\tqy\tqz\tqw\tteam\tnetid\thas_msh\ty_band\ty_clamped\n");
    for p in &rows {
        let (Some(pos), Some(w)) = (p.pos, p.rot_wxyz) else {
            missing_field += 1;
            continue;
        };
        if p.geometry.is_empty() {
            missing_field += 1;
            continue;
        }
        // Editor rotation is (W,X,Y,Z); Mercs2's Transform stores (qx,qy,qz,qw).
        let (qw, qx, qy, qz) = (w[0], w[1], w[2], w[3]);
        let norm2 = qx * qx + qy * qy + qz * qz + qw * qw;
        if (norm2 - 1.0).abs() > 1e-2 {
            bad_norm += 1;
        }
        let has = on_disk.contains(&p.geometry.to_ascii_lowercase());
        if !has {
            no_msh += 1;
        }
        if pos[0].abs() > GRID_HALF_M || pos[2].abs() > GRID_HALF_M {
            off_grid += 1;
        }
        let (band, clip) = y_band(pos[1]);
        if clip {
            clamped.push(format!("{} {} y={}", p.layer, p.geometry, pos[1]));
        }
        body.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            p.layer, p.template, p.geometry, p.objtype, pos[0], pos[1], pos[2], qx, qy, qz, qw, p.team, p.netid, has, band, clip
        ));
    }
    if let Err(e) = fs::write(out, body) {
        eprintln!("sw-placements: write {out}: {e}");
        return 1;
    }

    println!("files {}  placements {}", files.len(), rows.len());
    println!("rows missing a field: {missing_field}");
    println!("quaternions not unit (>1e-2): {bad_norm}");
    println!("placements with no .msh on disk: {no_msh}");
    println!("placements outside the +/-4096 m XZ grid: {off_grid}");
    println!("placements Y-clamped (outside [-512, 512)): {}", clamped.len());
    for c in clamped.iter().take(8) {
        println!("  {c}");
    }
    println!("wrote {out}");
    if missing_field + bad_norm + no_msh + off_grid > 0 {
        return 1;
    }
    0
}

const TER_MAGIC: &[u8; 4] = b"TERR";
// Munger constants (CloneWarsTerrain.h): file-name field width, texture-layer and water-layer counts,
// per-vertex alpha layer count, the foliage-cluster shift, and the version that added foliage.
const TER_MAX_FILENAME: usize = 32;
const TER_TILE_TEXTURES: usize = 16;
const TER_WATER_LAYERS: usize = 16;
const TER_WATER_INFO_BYTES: usize = 36; // 8 floats + one Color (u32), no padding
const TER_FOLIAGE_VERSION: u32 = 11;
const TER_DECAL_TILE_BYTES: usize = 44; // iGridX/Z/Index (3 u32) + 8 UV floats (cpp 304-315)

/// One CloneWars `.TER` heightmap, parsed per `CloneWarsTerrain.cpp::Read()`. The disk height array is
/// `world_size` rows of `world_size` i16; only the central `n`×`n` window (`n = gridMaxX-gridMinX`) is
/// terrain, offset by `hmap_offset` each side. Heights scale by `granularity`. `GetHeight` flips rows
/// (`height[(n-1)-row][col]`), which [`TerrainGrid::sample`] applies through its `flip_rows` argument.
struct TerrainGrid {
    n: usize,
    world_size: usize,
    hmap_offset: usize,
    cell_m: f32,
    origin_m: f32,
    granularity: f32,
    file_ver: u32,
    heights_at: usize,
    /// Per-vertex alpha splat: `world_size`² × 16 bytes (one weight per texture layer), after the
    /// height, color and light planes. `alpha[row][col][layer]` (cpp 424-432, `GetAlpha` flips rows).
    alpha_at: usize,
    /// Where the full munger parse ends; equals the file length when the decode is closed.
    eof_at: usize,
    /// The 16 texture layers, `(main, detail)` names (lowercased, empty when unused).
    layers: Vec<(String, String)>,
    bytes: Vec<u8>,
}

impl TerrainGrid {
    fn open(path: &str) -> Result<TerrainGrid, String> {
        let bytes = fs::read(path).map_err(|e| format!("read {path}: {e}"))?;
        if bytes.len() < 0x100 || &bytes[0..4] != TER_MAGIC {
            return Err(format!("{path}: not a CloneWars .TER (no TERR magic)"));
        }
        let read_u32 = |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
        let read_i16 = |o: usize| i16::from_le_bytes([bytes[o], bytes[o + 1]]);
        let read_f32 = |o: usize| f32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);

        // ---- Header::Read (cpp 75-129) ----
        let file_ver = read_u32(4);
        if !(17..=21).contains(&file_ver) {
            return Err(format!("{path}: .TER version {file_ver} outside the editor's supported 17..=21"));
        }
        let (min_x, max_x) = (read_i16(0x08), read_i16(0x0C));
        let (min_z, max_z) = (read_i16(0x0A), read_i16(0x0E));
        let n = (max_x - min_x) as usize;
        if n == 0 || n != (max_z - min_z) as usize {
            return Err(format!("{path}: grid not square ({min_x},{min_z})..({max_x},{max_z})"));
        }
        // Exheader: v8 is a fixed 18 floats; later versions store its byte size as a u32, then that many
        // bytes read into the struct starting at tile_textures_per_meter[0] (cpp 100-113). The struct
        // layout (CloneWarsTerrain.h): ttpm[16]=64B, texmodes[16]=16B, texrots[16]=64B, then the scalars.
        let (exhdr_at, sizeof_ex) =
            if file_ver == 8 { (0x10usize, 18 * 4usize) } else { (0x14usize, read_u32(0x10) as usize) };
        let granularity = read_f32(exhdr_at + 144);
        let cell_m = read_f32(exhdr_at + 148);
        let world_size = read_u32(exhdr_at + 156) as usize; // hmap_size field (+164) is past SW's 164-byte exheader
        let grids_per_foliage = (read_u32(exhdr_at + 160) as usize).max(1); // cpp 98/207 (SW: 2)
        if world_size < n {
            return Err(format!("{path}: world_size {world_size} smaller than hmap_size {n}"));
        }
        let hmap_offset = (world_size - n) / 2;

        // ---- CloneWarsTerrain::Read, variable sections before the height array ----
        let mut o = exhdr_at + sizeof_ex;
        // Texture layers: 16 × (MainTexture[32] + DetailTexture[32]), null-terminated, lowercased (cpp 226-232).
        let cstr = |at: usize| {
            let end = (at..at + TER_MAX_FILENAME).find(|&i| bytes[i] == 0).unwrap_or(at + TER_MAX_FILENAME);
            String::from_utf8_lossy(&bytes[at..end]).to_lowercase()
        };
        let mut layers: Vec<(String, String)> = Vec::new();
        for i in 0..TER_TILE_TEXTURES {
            let base = o + i * (TER_MAX_FILENAME + TER_MAX_FILENAME);
            layers.push((cstr(base), cstr(base + TER_MAX_FILENAME)));
        }
        o += TER_TILE_TEXTURES * (TER_MAX_FILENAME + TER_MAX_FILENAME); // main + detail names (cpp 226-229)
        o += TER_WATER_LAYERS * (TER_WATER_INFO_BYTES + TER_MAX_FILENAME); // WaterInfo + name (cpp 253-262)
        if file_ver >= 18 {
            let n_decal_tex = if file_ver >= 21 { 16 } else { 8 }; // MAX_ROAD_DECALS vs _8 (cpp 273-277)
            o += n_decal_tex * TER_MAX_FILENAME; // decal texture names (cpp 279-281)
            let n_tiles = read_u32(o) as usize; // _iNumDecalTiles (cpp 297)
            o += 4 + n_tiles * TER_DECAL_TILE_BYTES; // decal tiles (cpp 302-323)
        }
        if file_ver >= 19 {
            let n_clusters = read_u32(o) as usize; // foliage cluster list (cpp 341-350): 6 words each
            o += 4 + n_clusters * 24;
            let n_models = read_u32(o) as usize; // foliage model list (cpp 352-362): 7 words each
            o += 4 + n_models * 28;
        }
        let heights_at = o;
        let plane = world_size * world_size;
        // alpha follows the height (×2), color (×4) and light (×4) planes (cpp 390-432).
        let alpha_at = heights_at + plane * (2 + 4 + 4);
        if alpha_at + plane * TER_TILE_TEXTURES > bytes.len() {
            return Err(format!("{path}: {world_size}x{world_size} planes at 0x{heights_at:X} run past the file"));
        }

        // ---- walk the remaining arrays to EOF so the decode is provably closed (cpp 401-524) ----
        let eof_at = {
            let mut o = heights_at + plane * 2; // height i16 (cpp 390-399)
            o += plane * 4; // color  (cpp 402-410)
            o += plane * 4; // light  (cpp 413-421)
            o += plane * TER_TILE_TEXTURES; // alpha (cpp 424-432)
            if file_ver >= TER_FOLIAGE_VERSION {
                // The cpp sizes these by `world_clusters = world_size >> CLUSTER_BITS` (128), but SW.TER
                // ships them at `foliageblock_size = world_size / grids_per_foliage` (256) — PROVEN by
                // walking to EOF: with 256 the parse lands exactly at the file end, with 128 it is
                // 0x60000 short. The shipped editor differs from this header copy's CLUSTER_BITS here.
                let fb = world_size / grids_per_foliage;
                o += fb * fb * 2; // height-min  (cpp 462)
                o += fb * fb * 2; // height-max  (cpp 464)
                o += fb * fb * 4; // info        (cpp 466)
                if file_ver == TER_FOLIAGE_VERSION {
                    let fb = world_size / 2; // grids_per_foliage (SW=2); old format (cpp 471)
                    o += fb * fb;
                } else if file_ver < 15 {
                    o += plane / 2; // old 4-layer (cpp 478)
                } else {
                    o += (world_size / 2) * (n / 4 + 2 * (hmap_offset / 4)); // new 4-layer (cpp 485-493)
                }
                if file_ver >= 13 { o += plane / 4; } // nogo zones (cpp 503)
                if file_ver >= 14 { o += plane / 8; } // go zones   (cpp 512)
            }
            if file_ver >= 20 && o + 4 <= bytes.len() {
                let cutter = read_u32(o) as usize; // terrain cutter (cpp 517-524)
                o += 4 + cutter;
            }
            o
        };

        Ok(TerrainGrid {
            n,
            world_size,
            hmap_offset,
            cell_m,
            origin_m: min_x as f32 * cell_m,
            granularity,
            file_ver,
            heights_at,
            alpha_at,
            eof_at,
            layers,
            bytes,
        })
    }

    /// Splat weight of texture `layer` (0..16, raw index into [`TerrainGrid::layers`]) at grid `(col, row)`.
    fn alpha(&self, col: usize, row: usize, layer: usize) -> u8 {
        let dr = row + self.hmap_offset;
        let dc = col + self.hmap_offset;
        self.bytes[self.alpha_at + (dr * self.world_size + dc) * TER_TILE_TEXTURES + layer]
    }

    /// Height at grid column `col`, row `row` (both in `0..n`), in metres. The kept window is centred in
    /// the `world_size`-wide disk rows, so each index is shifted by `hmap_offset`.
    fn height(&self, col: usize, row: usize) -> f32 {
        let dr = row + self.hmap_offset;
        let dc = col + self.hmap_offset;
        let o = self.heights_at + (dr * self.world_size + dc) * 2;
        i16::from_le_bytes([self.bytes[o], self.bytes[o + 1]]) as f32 * self.granularity
    }

    /// Sample at world (x, z), or `None` outside the grid.
    fn sample(&self, x: f32, z: f32, flip_rows: bool) -> Option<f32> {
        let cx = ((x - self.origin_m) / self.cell_m).floor();
        let cz = ((z - self.origin_m) / self.cell_m).floor();
        if cx < 0.0 || cz < 0.0 || cx >= self.n as f32 || cz >= self.n as f32 {
            return None;
        }
        let col = cx as usize;
        let row = if flip_rows { self.n - 1 - cz as usize } else { cz as usize };
        Some(self.height(col, row))
    }

    /// Bilinearly-interpolated height at world `(x, z)`, or `None` outside the grid. Flooring to one
    /// 8 m SW cell (as [`sample`] does) terraces the finer (~3 m) Mercs2 grid; this interpolates the
    /// four surrounding samples so the displaced relief is smooth.
    fn sample_bilinear(&self, x: f32, z: f32, flip_rows: bool) -> Option<f32> {
        let fx = (x - self.origin_m) / self.cell_m;
        let fz = (z - self.origin_m) / self.cell_m;
        if fx < 0.0 || fz < 0.0 || fx >= (self.n - 1) as f32 || fz >= (self.n - 1) as f32 {
            return None;
        }
        let (x0, z0) = (fx.floor() as usize, fz.floor() as usize);
        let (tx, tz) = (fx - x0 as f32, fz - z0 as f32);
        let row = |cz: usize| if flip_rows { self.n - 1 - cz } else { cz };
        let h00 = self.height(x0, row(z0));
        let h10 = self.height(x0 + 1, row(z0));
        let h01 = self.height(x0, row(z0 + 1));
        let h11 = self.height(x0 + 1, row(z0 + 1));
        let a = h00 + (h10 - h00) * tx;
        let b = h01 + (h11 - h01) * tx;
        Some(a + (b - a) * tz)
    }
}

/// `terrainmesh-heightmap --cell <ucfx|0xHASH> --out <png> [--size N]`: rasterize a terrain cell's ground Y
/// to a grayscale PNG (brighter = higher), so a displaced cell's relief is visible without the game, and a
/// cell with baked decal overlays shows them as flat blobs. `--cell 0xHASH` pulls the cell from `vz.wad`.
/// Workshop's `--render` only draws model chunks, not terrainmesh, so this is the offline look at terrain.
pub fn terrainmesh_heightmap(cell_path: &str, out_png: &str, size: usize, splat: bool) -> i32 {
    if cell_path.is_empty() || out_png.is_empty() {
        return usage("terrainmesh-heightmap: usage: mercs2_probe terrainmesh-heightmap --cell <ucfx|0xHASH> --out <png> [--size N] [--splat]");
    }
    let bytes = if let Some(hash) = cell_path.strip_prefix("0x").and_then(|s| u32::from_str_radix(s, 16).ok()) {
        let vz = match wad::resolve_vz_wad(None) {
            Some(p) => p,
            None => {
                eprintln!("terrainmesh-heightmap: no vz.wad found (set MERCS2_GAME_DIR or VZ_WAD)");
                return 1;
            }
        };
        let mut w = match wad::open(&vz) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("terrainmesh-heightmap: open {vz}: {e}");
                return 1;
            }
        };
        // Terrain cells are type 0x7C569307, not model — use the typed extractor.
        match wad::extract_container_typed(&mut w, hash, 0x7C56_9307) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("terrainmesh-heightmap: extract 0x{hash:08X}: {e}");
                return 1;
            }
        }
    } else {
        match fs::read(cell_path) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("terrainmesh-heightmap: read {cell_path}: {e}");
                return 1;
            }
        }
    };
    let cell = match TerrainCell::decode(&bytes) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("terrainmesh-heightmap: decode {cell_path}: {e}");
            return 1;
        }
    };
    let n = size.clamp(16, 2048);
    // When `splat` is set, carry each vertex's COLOR (the terrain splat weights RGBA) so the map shows
    // the dominant texture layer per cell (R=dirt, G=grass, B=concrete, A=stone) instead of height.
    let mut pts: Vec<[f32; 3]> = Vec::new();
    let mut cols: Vec<[f32; 4]> = Vec::new();
    for (g, geom) in cell.geoms.iter().enumerate() {
        for (p, prmg) in geom.prmgs.iter().enumerate() {
            let vc = prmg.vertices.len() / prmg.stride.max(1) as usize;
            for i in 0..vc {
                pts.push(cell.cell_position(g, p, i));
                if splat {
                    cols.push(prmg.color(i).ok().flatten().unwrap_or([0.0; 4]));
                }
            }
        }
    }
    if pts.is_empty() {
        eprintln!("terrainmesh-heightmap: {cell_path}: no vertices");
        return 1;
    }
    let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for c in &pts {
        for k in 0..3 {
            lo[k] = lo[k].min(c[k]);
            hi[k] = hi[k].max(c[k]);
        }
    }
    let (ex, ez) = ((hi[0] - lo[0]).max(1e-3), (hi[2] - lo[2]).max(1e-3));
    let pixel = |c: &[f32; 3]| {
        let px = (((c[0] - lo[0]) / ex) * (n - 1) as f32) as usize;
        let pz = (((c[2] - lo[2]) / ez) * (n - 1) as f32) as usize;
        (px, pz)
    };
    let mut rgba = vec![0u8; n * n * 4];
    if splat {
        // Colour each pixel by its vertex's dominant splat layer (R=dirt, G=grass, B=concrete, A=stone).
        const PAL: [[u8; 3]; 4] = [[166, 118, 73], [92, 160, 68], [150, 150, 150], [120, 110, 95]];
        let (mut dom, mut strength) = (vec![usize::MAX; n * n], vec![0f32; n * n]);
        for (vi, c) in pts.iter().enumerate() {
            let col = cols[vi];
            let d = (0..4).max_by(|&a, &b| col[a].partial_cmp(&col[b]).unwrap_or(std::cmp::Ordering::Equal)).unwrap();
            let (px, pz) = pixel(c);
            for dz in 0..2 {
                for dx in 0..2 {
                    let (x, z) = ((px + dx).min(n - 1), (pz + dz).min(n - 1));
                    let idx = z * n + x;
                    if col[d] >= strength[idx] {
                        strength[idx] = col[d];
                        dom[idx] = d;
                    }
                }
            }
        }
        for (i, &d) in dom.iter().enumerate() {
            let (x, z) = (i % n, i / n);
            let dst = ((n - 1 - z) * n + x) * 4;
            let p = if d < 4 { [PAL[d][0], PAL[d][1], PAL[d][2], 255] } else { [0, 0, 32, 255] };
            rgba[dst..dst + 4].copy_from_slice(&p);
        }
    } else {
        let mut ybuf = vec![f32::NEG_INFINITY; n * n];
        for c in &pts {
            let (px, pz) = pixel(c);
            // Splat 2x2 so the ~3 m grid fills a finer raster; keep the highest Y per pixel.
            for dz in 0..2 {
                for dx in 0..2 {
                    let (x, z) = ((px + dx).min(n - 1), (pz + dz).min(n - 1));
                    let idx = z * n + x;
                    if c[1] > ybuf[idx] {
                        ybuf[idx] = c[1];
                    }
                }
            }
        }
        // Colour-map over the 2nd..98th percentile of the rasterised Y, so a lone overlay vertex far
        // below or above the ground (decal pads, water) does not wash the relief into one flat grey.
        let mut finite: Vec<f32> = ybuf.iter().copied().filter(|v| v.is_finite()).collect();
        finite.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let pct = |p: f32| finite[((finite.len() as f32 - 1.0) * p) as usize];
        let (c_lo, c_hi) = (pct(0.02), pct(0.98));
        let cspan = (c_hi - c_lo).max(1e-3);
        for (i, &y) in ybuf.iter().enumerate() {
            let (x, z) = (i % n, i / n);
            let dst = ((n - 1 - z) * n + x) * 4;
            let p = if y.is_finite() {
                let v = (((y - c_lo) / cspan).clamp(0.0, 1.0) * 255.0) as u8;
                [v, v, v, 255]
            } else {
                [0, 0, 32, 255]
            };
            rgba[dst..dst + 4].copy_from_slice(&p);
        }
    }
    let file = match std::fs::File::create(out_png) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("terrainmesh-heightmap: create {out_png}: {e}");
            return 1;
        }
    };
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), n as u32, n as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    match enc.write_header().and_then(|mut w| w.write_image_data(&rgba)) {
        Ok(()) => {}
        Err(e) => {
            eprintln!("terrainmesh-heightmap: write {out_png}: {e}");
            return 1;
        }
    }
    println!(
        "{cell_path}: {} vertices, XZ {:.0}x{:.0} m, Y {:.1}..{:.1} m -> {out_png} ({n}x{n})",
        pts.len(),
        ex,
        ez,
        lo[1],
        hi[1]
    );
    0
}

/// `sw-terrain-splat-apply --cell <displaced.ucfx> --ter <SW.TER> --center-x <x> --center-z <z>
/// --dirt <0xH> --grass <0xH> --concrete <0xH> --stone <0xH> --hash <0xH> --out <ucfx>`: give a displaced
/// cell SW's ground. It drops the VZ decal-overlay patches (materials flagged 0x0080), conforms every
/// ground draw to ONE canonical SW terrain material ([dirt base + dirt/grass/concrete/stone detail layers],
/// `PgTerrainMeshVP4D`/`FP4D`), writes each ground vertex's COLOR to SW's per-vertex splat weights for those
/// four layers, then rebuilds the collision from the ground-only mesh. The container re-encodes faithfully.
pub fn terrain_splat_apply(
    cell_path: &str,
    ter: &str,
    center: [f32; 2],
    tex: [u32; 4], // dirt, grass, concrete, stone
    cell_hash: u32,
    out: &str,
) -> i32 {
    const FP4D: u32 = 0x93B4_ED44; // PgTerrainMeshFP4D
    const VP4D: u32 = 0x1E3E_7DD4; // PgTerrainMeshVP4D
    const MARKER: u32 = 0xA3CD_72A7; // TERRAIN_LAYER_MARKER
    const SW_LAYER: [usize; 4] = [0, 1, 8, 3]; // SW.TER layer index for dirt, grass, concrete, stone
    if cell_path.is_empty() || ter.is_empty() || out.is_empty() || cell_hash == 0 || tex.iter().any(|&h| h == 0) {
        return usage("sw-terrain-splat-apply: usage: mercs2_probe sw-terrain-splat-apply --cell <ucfx> --ter <SW.TER> --center-x <x> --center-z <z> --dirt <0xH> --grass <0xH> --concrete <0xH> --stone <0xH> --hash <0xH> --out <ucfx>");
    }
    let bytes = match fs::read(cell_path) {
        Ok(b) => b,
        Err(e) => return fail(&format!("read {cell_path}: {e}")),
    };
    let mut cell = match TerrainCell::decode(&bytes) {
        Ok(c) => c,
        Err(e) => return fail(&format!("decode {cell_path}: {e}")),
    };
    let grid = match TerrainGrid::open(ter) {
        Ok(g) => g,
        Err(e) => return fail(&e),
    };
    let (lo, hi) = match cell.edge_extent() {
        Ok(v) => v,
        Err(e) => return fail(&format!("edge_extent: {e}")),
    };
    let (ccx, ccz) = ((lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5);

    // Canonical SW ground material: clone a 4-detail ground template (keeps the 4D shaders and the User
    // UV block), repoint base0 + the four detail layers to the SW textures, keep base1 and the UV block.
    let tmpl = match cell.mtrl.materials.iter().position(|m| m.flags == 0 && m.tail[0] == FP4D) {
        Some(i) => i,
        None => return fail("no 4-detail (FP4D) ground material to use as the SW template"),
    };
    let mut canon_mat = cell.mtrl.materials[tmpl].clone();
    let base1 = canon_mat.textures.get(1).copied().unwrap_or(tex[0]);
    canon_mat.textures = vec![
        tex[0], base1, // base0 = dirt, base1 kept (shared detail, resolves from vz.wad)
        tex[0], MARKER, // detail0 dirt
        tex[1], MARKER, // detail1 grass
        tex[2], MARKER, // detail2 concrete
        tex[3], MARKER, // detail3 stone
    ];
    canon_mat.tail[0] = FP4D;
    let canon_block = cell.mtrl.blocks[tmpl];
    cell.mtrl.materials.push(canon_mat);
    cell.mtrl.blocks.push(canon_block);
    let canon = (cell.mtrl.materials.len() - 1) as u32;

    let overlay: Vec<bool> = cell.mtrl.materials.iter().map(|m| m.flags != 0).collect();
    let sw = |x: f32, z: f32, l: usize| {
        let (swx, swz) = (center[0] + (x - ccx), center[1] + (z - ccz));
        let (cx, cz) = (((swx - grid.origin_m) / grid.cell_m).floor(), ((swz - grid.origin_m) / grid.cell_m).floor());
        if cx < 0.0 || cz < 0.0 || cx >= grid.n as f32 || cz >= grid.n as f32 {
            return 0.0;
        }
        grid.alpha(cx as usize, cz as usize, l) as f32
    };

    let mut kept: Vec<mercs2_formats::terrainmesh::Geom> = Vec::new();
    let (mut dropped, mut recolored) = (0usize, 0usize);
    for mut geom in cell.geoms.drain(..) {
        let is_ground = geom.prmgs.iter().any(|p| {
            p.draws.iter().chain(&p.alt_draws).any(|d| overlay.get(d.material as usize) == Some(&false))
        });
        if !is_ground {
            dropped += 1;
            continue;
        }
        let poff = geom.poff;
        for prmg in &mut geom.prmgs {
            for d in prmg.draws.iter_mut().chain(prmg.alt_draws.iter_mut()) {
                d.material = canon;
                d.vertex_shader = VP4D;
            }
            let vc = prmg.vertices.len() / prmg.stride.max(1) as usize;
            for i in 0..vc {
                let p = prmg.position(i);
                let (x, z) = (p[0] + poff[0], p[2] + poff[2]);
                let w = [
                    sw(x, z, SW_LAYER[0]),
                    sw(x, z, SW_LAYER[1]),
                    sw(x, z, SW_LAYER[2]),
                    sw(x, z, SW_LAYER[3]),
                ];
                let sum = w.iter().sum::<f32>();
                let rgba = if sum > 0.0 {
                    [w[0] / sum, w[1] / sum, w[2] / sum, w[3] / sum]
                } else {
                    [1.0, 0.0, 0.0, 0.0] // no SW coverage here → pure dirt
                };
                if prmg.set_color(i, rgba).unwrap_or(false) {
                    recolored += 1;
                }
            }
        }
        kept.push(geom);
    }
    cell.geoms = kept;
    println!(
        "SW splat: dropped {dropped} overlay patch(es), conformed {} ground patch(es) to canonical material {canon}, recolored {recolored} vertices",
        cell.geoms.len()
    );
    if let Err(e) = cell.rebuild_collision(cell_hash) {
        return fail(&format!("rebuild_collision: {e}"));
    }
    let outb = match cell.encode() {
        Ok(b) => b,
        Err(e) => return fail(&format!("encode: {e}")),
    };
    if let Err(e) = fs::write(out, &outb) {
        return fail(&format!("write {out}: {e}"));
    }
    println!("wrote {out} ({} bytes)", outb.len());
    0
}

fn fail(msg: &str) -> i32 {
    eprintln!("sw-terrain-splat-apply: {msg}");
    1
}

/// `sw-terrain-splat --ter <SW.TER> --center-x <x> --center-z <z> [--radius <m>] [--out <png>]`: report the
/// per-vertex texture splat over a region — which of the 16 layers cover it and by how much — so the SW
/// ground textures that matter can be converted, and (with `--out`) a dominant-layer colour map.
pub fn terrain_splat(ter: &str, center: [f32; 2], radius: f32, out_png: Option<String>) -> i32 {
    if ter.is_empty() {
        return usage("sw-terrain-splat: usage: mercs2_probe sw-terrain-splat --ter <SW.TER> --center-x <x> --center-z <z> [--radius <m>] [--out <png>]");
    }
    let grid = match TerrainGrid::open(ter) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("sw-terrain-splat: {e}");
            return 1;
        }
    };
    // Region in grid cells (x+ z+ convention, no row flip — the winning placement frame).
    let to_cell = |w: f32| ((w - grid.origin_m) / grid.cell_m).floor() as isize;
    let (c0, c1) = (to_cell(center[0] - radius).max(0), to_cell(center[0] + radius).min(grid.n as isize - 1));
    let (r0, r1) = (to_cell(center[1] - radius).max(0), to_cell(center[1] + radius).min(grid.n as isize - 1));
    if c0 > c1 || r0 > r1 {
        eprintln!("sw-terrain-splat: region ({},{}) r{radius} is outside the heightmap", center[0], center[1]);
        return 1;
    }
    let (cols, rows) = ((c1 - c0 + 1) as usize, (r1 - r0 + 1) as usize);
    let mut totals = [0u64; TER_TILE_TEXTURES];
    let mut dominant = vec![0usize; cols * rows];
    for (ri, row) in (r0..=r1).enumerate() {
        for (ci, col) in (c0..=c1).enumerate() {
            let (mut best, mut best_a) = (0usize, 0u8);
            for l in 0..TER_TILE_TEXTURES {
                let a = grid.alpha(col as usize, row as usize, l);
                totals[l] += a as u64;
                if a > best_a {
                    best_a = a;
                    best = l;
                }
            }
            dominant[ri * cols + ci] = best;
        }
    }
    let grand: u64 = totals.iter().sum::<u64>().max(1);
    println!(
        "splat over {cols}x{rows} grid cells ({:.0} m) around ({}, {}):",
        (cols as f32) * grid.cell_m,
        center[0],
        center[1]
    );
    let mut order: Vec<usize> = (0..TER_TILE_TEXTURES).collect();
    order.sort_by(|&a, &b| totals[b].cmp(&totals[a]));
    for l in order {
        if totals[l] == 0 {
            continue;
        }
        let name = if grid.layers[l].0.is_empty() { "<empty>" } else { &grid.layers[l].0 };
        println!("  layer {l:2}  {:5.1}%  {name}", 100.0 * totals[l] as f64 / grand as f64);
    }
    if let Some(png) = out_png {
        // 16 distinct colours for the dominant-layer map.
        const PAL: [[u8; 3]; 16] = [
            [166, 118, 73], [92, 160, 68], [120, 100, 40], [150, 150, 150], [110, 90, 70], [120, 95, 72],
            [70, 130, 60], [85, 140, 70], [180, 180, 180], [60, 50, 45], [130, 110, 95], [140, 120, 100],
            [190, 190, 90], [210, 200, 150], [100, 85, 70], [105, 90, 75],
        ];
        let mut rgba = vec![0u8; cols * rows * 4];
        for (i, &d) in dominant.iter().enumerate() {
            let (x, z) = (i % cols, i / cols);
            let dst = ((rows - 1 - z) * cols + x) * 4; // north up
            rgba[dst..dst + 4].copy_from_slice(&[PAL[d][0], PAL[d][1], PAL[d][2], 255]);
        }
        match std::fs::File::create(&png).map_err(|e| e.to_string()).and_then(|f| {
            let mut enc = png::Encoder::new(std::io::BufWriter::new(f), cols as u32, rows as u32);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().and_then(|mut w| w.write_image_data(&rgba)).map_err(|e| e.to_string())
        }) {
            Ok(()) => println!("dominant-layer map -> {png} ({cols}x{rows})"),
            Err(e) => {
                eprintln!("sw-terrain-splat: write {png}: {e}");
                return 1;
            }
        }
    }
    0
}

/// Smoothstep that is 0 at the edge (`d = 0`) and 1 at `d >= w`, for the taper ring.
fn edge_taper(w: f32, d: f32) -> f32 {
    let t = (d / w).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// `sw-terrain-displace --cell <in.ucfx> --ter <SW.TER> --center <swx> <swz> [--taper <m>] --hash <0xH>
/// --out <out.ucfx>`: reshape a real Mercs2 terrain cell to the SW heightmap. The cell's ground is moved
/// to SW's relief sampled around `center` (the SW world point placed at the cell centre), tapered to the
/// template's flat height over the outer `taper` metres so the pinned cell edges keep their seam, then the
/// `WpMeshShape16 + MOPP` collision is rebuilt from the reshaped mesh. The container re-encodes faithfully.
pub fn terrain_displace(cell_path: &str, ter: &str, center: [f32; 2], taper_w: f32, cell_hash: u32, out: &str) -> i32 {
    if cell_path.is_empty() || ter.is_empty() || out.is_empty() || cell_hash == 0 {
        return usage("sw-terrain-displace: usage: mercs2_probe sw-terrain-displace --cell <in.ucfx> --ter <SW.TER> --center-x <swx> --center-z <swz> [--taper <m>] --hash <0xH> --out <out.ucfx>");
    }
    let bytes = match fs::read(cell_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("sw-terrain-displace: read {cell_path}: {e}");
            return 1;
        }
    };
    let mut cell = match TerrainCell::decode(&bytes) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("sw-terrain-displace: decode {cell_path}: {e}");
            return 1;
        }
    };
    let grid = match TerrainGrid::open(ter) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("sw-terrain-displace: {e}");
            return 1;
        }
    };
    let (lo, hi) = match cell.edge_extent() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("sw-terrain-displace: edge_extent: {e}");
            return 1;
        }
    };
    let (ccx, ccz) = ((lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5);
    // SW ground keeps its OWN absolute elevation: the SW datum (SW ground at `center`) maps to itself,
    // so the reshaped interior sits at SW's real heights (downtown Pyongyang ≈ 19.5 m, above the sea).
    // Anchoring to the template cell's own centre height instead put the whole level UNDERWATER — the
    // PMC-compound cell sits in an excavation at ≈ −14 m, below the water line (verified in-game
    // 2026-12-01: the player spawned chest-deep in water). `anchor == datum` ⇒ target(x,z) = SW(x,z)
    // absolute.
    let datum = match grid.sample_bilinear(center[0], center[1], false) {
        Some(d) => d,
        None => {
            eprintln!("sw-terrain-displace: SW.TER has no height at the datum point SW ({}, {})", center[0], center[1]);
            return 1;
        }
    };
    let anchor = datum;
    // REPLACE the ground with SW's shape (not add relief to vz's): each interior vertex is SET to SW's
    // absolute height — `anchor + (SW(x,z) − datum)` — by returning the delta from its CURRENT height
    // `old_y` to that target. vz's own terrain shape is erased in the interior; the outer `taper` m
    // blends to the pinned cell edge (`t → 0`) so the seam with the neighbouring cells stays closed.
    // SW's `x+ z+` convention (no row flip) won the placement check. A reshaped (t > 0) vertex that
    // maps outside SW.TER's grid is a hard failure (flagged below), never a silent fallback.
    let outside_sw = std::cell::Cell::new(false);
    let dy = |x: f32, z: f32, old_y: f32| -> f32 {
        let d_edge = (x - lo[0]).min(hi[0] - x).min(z - lo[1]).min(hi[1] - z).max(0.0);
        let t = edge_taper(taper_w, d_edge);
        if t == 0.0 {
            return 0.0; // exact cell-edge vertices never move (displace pins them)
        }
        let swx = center[0] + (x - ccx);
        let swz = center[1] + (z - ccz);
        let h = match grid.sample_bilinear(swx, swz, false) {
            Some(h) => h,
            None => {
                outside_sw.set(true);
                return 0.0;
            }
        };
        let target = anchor + (h - datum);
        t * (target - old_y)
    };
    let report = match cell.displace_with_height(dy) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("sw-terrain-displace: displace: {e}");
            return 1;
        }
    };
    if outside_sw.get() {
        eprintln!(
            "sw-terrain-displace: a reshaped (interior) cell vertex maps outside SW.TER's grid around SW ({}, {}) — the cell reaches past SW's coverage there; nothing written",
            center[0], center[1]
        );
        return 1;
    }
    println!(
        "reshaped cell {}x{} m to SW centred on SW ({}, {}), anchor {:.2} m, datum {:.2} m, taper {} m: {} vertices moved, {} renormalised, {} geoms rebuilt",
        (hi[0] - lo[0]).round(),
        (hi[1] - lo[1]).round(),
        center[0],
        center[1],
        anchor,
        datum,
        taper_w,
        report.moved_vertices,
        report.renormalized_vertices,
        report.edited_geoms.len()
    );
    if let Err(e) = cell.rebuild_collision(cell_hash) {
        eprintln!("sw-terrain-displace: rebuild_collision: {e}");
        return 1;
    }
    let outb = match cell.encode() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("sw-terrain-displace: encode: {e}");
            return 1;
        }
    };
    if let Err(e) = fs::write(out, &outb) {
        eprintln!("sw-terrain-displace: write {out}: {e}");
        return 1;
    }
    println!("rebuilt collision; wrote {out} ({} bytes)", outb.len());
    0
}

/// Which world frame the placements use. For each sign convention on X and Z (and whether the
/// heightmap's rows are read flipped), count how many base placements sit within `tol` metres of the
/// terrain under them. The convention that puts the most objects on the ground is the placement frame.
pub fn terrain_check(ter: &str, tsv: &str) -> i32 {
    if ter.is_empty() || tsv.is_empty() {
        return usage("sw-terrain-check: usage: mercs2_probe sw-terrain-check --ter <SW.TER> --tsv <placements.tsv>");
    }
    let grid = match TerrainGrid::open(ter) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("sw-terrain-check: {e}");
            return 1;
        }
    };
    let text = match fs::read_to_string(tsv) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("sw-terrain-check: read {tsv}: {e}");
            return 1;
        }
    };
    let mut rows: Vec<(String, f32, f32, f32)> = Vec::new();
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 7 || f[0] != "base" {
            continue;
        }
        let parse = |s: &str| s.parse::<f32>().map_err(|e| format!("bad coordinate {s:?}: {e}"));
        match (parse(f[4]), parse(f[5]), parse(f[6])) {
            (Ok(x), Ok(y), Ok(z)) => rows.push((f[3].to_string(), x, y, z)),
            (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
                eprintln!("sw-terrain-check: {e}");
                return 1;
            }
        }
    }
    let tol = 3.0f32;
    let file_len = grid.bytes.len();
    println!(
        "ver {}  heightmap {}x{} (world {}) at {} m/grid, origin {} m, granularity {}; heights @0x{:X}; \
         decode {} (parse end 0x{:X} vs file 0x{:X}); base placements {}",
        grid.file_ver,
        grid.n,
        grid.n,
        grid.world_size,
        grid.cell_m,
        grid.origin_m,
        grid.granularity,
        grid.heights_at,
        if grid.eof_at == file_len { "CLOSED" } else { "NOT CLOSED" },
        grid.eof_at,
        file_len,
        rows.len()
    );
    for (i, (main, detail)) in grid.layers.iter().enumerate() {
        if !main.is_empty() || !detail.is_empty() {
            println!("  texture layer {i}: main {main:?}  detail {detail:?}");
        }
    }
    println!("convention            inside  on-ground(±{tol} m)  median |dy| m");
    let mut best: Option<(String, f64)> = None;
    for &sx in &[1.0f32, -1.0] {
        for &sz in &[1.0f32, -1.0] {
            for &flip in &[false, true] {
                let mut inside = 0usize;
                let mut on = 0usize;
                let mut diffs: Vec<f32> = Vec::new();
                for (_, x, y, z) in &rows {
                    if let Some(h) = grid.sample(sx * x, sz * z, flip) {
                        inside += 1;
                        let d = (h - y).abs();
                        diffs.push(d);
                        if d <= tol {
                            on += 1;
                        }
                    }
                }
                diffs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                let median = diffs.get(diffs.len() / 2).copied().unwrap_or(f32::NAN);
                let label = format!("x{} z{} rows{}", if sx > 0.0 { "+" } else { "-" }, if sz > 0.0 { "+" } else { "-" }, if flip { " flipped" } else { "" });
                let frac = if inside > 0 { on as f64 / inside as f64 } else { 0.0 };
                println!("{label:<21} {inside:>6}  {on:>6} ({:5.1}%)     {median:8.2}", 100.0 * frac);
                if best.as_ref().is_none_or(|(_, b)| frac > *b) {
                    best = Some((label, frac));
                }
            }
        }
    }
    if let Some((label, frac)) = best {
        println!("best convention: {label} ({:.1}% on the ground)", 100.0 * frac);
    }
    0
}

pub fn donor_scan(wadpath: &str, names_arg: Option<String>, filter: &str, tsv: Option<String>) -> i32 {
    if filter.is_empty() {
        return usage("donor-scan: usage: mercs2_probe donor-scan --filter <name substring> [--names <json>] [--tsv <file>]");
    }
    let names_path: PathBuf = match names_arg {
        Some(p) => PathBuf::from(p),
        None => Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(PRODUCTION_NAMES),
    };
    let names = match NameTable::load(&names_path) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("donor-scan: names {}: {e}", names_path.display());
            return 1;
        }
    };
    let mut w = match wad::open(wadpath) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("donor-scan: open {wadpath}: {e}");
            return 1;
        }
    };
    let needle = filter.to_ascii_lowercase();
    let mut out = String::from("hash\tname\tgroups\tfootprint_m\theight_m\n");
    let mut count = 0usize;
    for (hash, _) in wad::model_list_all(&w) {
        let Some(name) = names.reverse(hash).map(str::to_string) else { continue };
        if !name.to_ascii_lowercase().contains(&needle) {
            continue;
        }
        let container = match wad::extract_container(&mut w, hash) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("donor-scan: 0x{hash:08X} {name}: {e}");
                return 1;
            }
        };
        let strms = match describe_model_strms(&container) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("donor-scan: 0x{hash:08X} {name}: {e}");
                return 1;
            }
        };
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for s in &strms {
            if let Some((l, h)) = s.bbox {
                for k in 0..3 {
                    lo[k] = lo[k].min(l[k]);
                    hi[k] = hi[k].max(h[k]);
                }
            }
        }
        if lo[0] > hi[0] {
            continue;
        }
        let footprint = (hi[0] - lo[0]).max(hi[2] - lo[2]);
        let height = hi[1] - lo[1];
        out.push_str(&format!("0x{hash:08X}\t{name}\t{}\t{footprint:.2}\t{height:.2}\n", strms.len()));
        count += 1;
    }
    match tsv {
        Some(path) => {
            if let Err(e) = fs::write(&path, &out) {
                eprintln!("donor-scan: write {path}: {e}");
                return 1;
            }
            println!("{count} models matching {filter:?} -> {path}");
        }
        None => print!("{out}"),
    }
    0
}
