//! Mercenaries 1 `.msh` model reader → rigid [`ExternalMesh`].
//!
//! The `.msh` files in the Mercs1 dev kit (`Editor/BUILD/DATA`) are the Zero-engine editor's source
//! models. The munger reads them in `ModelMunge/Source/Mesh.cpp`; this module follows that reader:
//!
//! - Chunks are a 4-byte tag and a u32 LE size. Containers: `HEDR` > `MSH2` > `MODL` nodes.
//! - A `MODL` node holds `NAME`, `MTYP` (u32), `TRAN` (10 f32: scale3, quat xyzw, trans3, Mesh.cpp:397-456),
//!   an optional `GEOM` (holding `SEGM` draw segments), and child `MODL` nodes.
//! - A `SEGM` holds `POSL` (u32 count, then f32 xyz), `NRML` (u32 count, f32 xyz), `UV0L` (u32 count,
//!   f32 uv), and index data `NDXT` (u32 triangle count, u16 x3) or `STRP` (u32 count, u16 strip with
//!   bit 15 = "do not draw", PlatformCode.cpp:267-330).
//!
//! Frame: the values are kept exactly as the editor wrote them (Zero's left-handed frame). The munger's
//! X and Z flips are its own left-to-right conversion and are not applied here. `TRAN` scale is not applied,
//! because the munger does not apply it either ("To do: apply scale", Mesh.cpp:448).
//!
//! Scope of this reader: LOD1 geometry only. Collision proxies (`cb*`, `ct*`, `cx*`, `collision*`), shadow
//! volumes (`MTYP` 6) and LOD2+ nodes (`l2_`, `l3_`, `l4_`) are skipped. The rigid path needs no bones or
//! weights, so `WGHT`, `ENVL` and `SKIN` data are not read.

use crate::model_inject::ExternalMesh;

/// Quaternion squared length below this is treated as no orientation and rejected.
const ZERO_QUAT_EPS: f32 = 1e-12;

/// One decoded `.msh`: the rigid mesh plus what the walk kept and skipped, for the caller's report.
#[derive(Debug, Clone, Default)]
pub struct Mercs1Model {
    pub mesh: ExternalMesh,
    /// Names of the `MODL` nodes whose geometry was kept, in walk order.
    pub nodes_used: Vec<String>,
    /// Names of the `MODL` nodes skipped (collision, shadow, LOD2+), with the reason.
    pub nodes_skipped: Vec<(String, &'static str)>,
    /// `SEGM` draw segments decoded.
    pub segments: usize,
}

/// Row-vector affine transform: `p' = p * m + t`, the convention of `HandyMatrix` in the munger.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Affine {
    m: [[f32; 3]; 3],
    t: [f32; 3],
}

impl Affine {
    const IDENTITY: Affine = Affine {
        m: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        t: [0.0, 0.0, 0.0],
    };

    /// The munger's `TRAN` matrix (Mesh.cpp:432-456) built from the raw quaternion `(x, y, z, w)`.
    fn from_tran(q: [f32; 4], t: [f32; 3]) -> Result<Affine, String> {
        let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
        let norm2 = w * w + x * x + y * y + z * z;
        if !(norm2 > ZERO_QUAT_EPS) {
            return Err(format!("TRAN quaternion has zero length ({q:?})"));
        }
        let n = 2.0 / norm2;
        let (xn, yn, zn, sn) = (x * n, y * n, z * n, w * n);
        let (xx, xy, xz, xs) = (x * xn, x * yn, x * zn, x * sn);
        let (yy, yz, ys) = (y * yn, y * zn, y * sn);
        let (zz, zs) = (z * zn, z * sn);
        let ss = w * sn;
        Ok(Affine {
            m: [
                [ss + xx - 1.0, xy + zs, xz - ys],
                [xy - zs, ss + yy - 1.0, yz + xs],
                [xz + ys, yz - xs, ss + zz - 1.0],
            ],
            t,
        })
    }

    /// `self` applied first, then `parent`: `p * (self.m * parent.m) + (self.t * parent.m + parent.t)`.
    fn then(&self, parent: &Affine) -> Affine {
        let mut m = [[0.0f32; 3]; 3];
        for (i, row) in m.iter_mut().enumerate() {
            for (j, cell) in row.iter_mut().enumerate() {
                *cell = (0..3).map(|k| self.m[i][k] * parent.m[k][j]).sum();
            }
        }
        let mut t = [0.0f32; 3];
        for (j, out) in t.iter_mut().enumerate() {
            *out = (0..3).map(|k| self.t[k] * parent.m[k][j]).sum::<f32>() + parent.t[j];
        }
        Affine { m, t }
    }

    fn point(&self, p: [f32; 3]) -> [f32; 3] {
        let d = self.dir(p);
        [d[0] + self.t[0], d[1] + self.t[1], d[2] + self.t[2]]
    }

    fn dir(&self, p: [f32; 3]) -> [f32; 3] {
        let mut out = [0.0f32; 3];
        for (j, o) in out.iter_mut().enumerate() {
            *o = (0..3).map(|i| p[i] * self.m[i][j]).sum();
        }
        out
    }
}

/// One chunk: its tag and the byte range of its body inside the buffer.
#[derive(Debug, Clone, Copy)]
struct Chunk {
    tag: [u8; 4],
    body: usize,
    end: usize,
}

/// Every chunk directly inside `start..end`. A chunk whose size runs past `end` is an error.
fn chunks(buf: &[u8], start: usize, end: usize) -> Result<Vec<Chunk>, String> {
    let mut out = Vec::new();
    let mut o = start;
    while o < end {
        if o + 8 > end {
            return Err(format!("truncated chunk header at 0x{o:X}"));
        }
        let tag = [buf[o], buf[o + 1], buf[o + 2], buf[o + 3]];
        let size = u32::from_le_bytes([buf[o + 4], buf[o + 5], buf[o + 6], buf[o + 7]]) as usize;
        let body = o + 8;
        let chunk_end = body
            .checked_add(size)
            .filter(|&e| e <= end)
            .ok_or_else(|| {
                format!(
                    "chunk {} at 0x{o:X} claims {size} bytes past its parent",
                    String::from_utf8_lossy(&tag)
                )
            })?;
        out.push(Chunk { tag, body, end: chunk_end });
        o = chunk_end;
    }
    Ok(out)
}

fn find<'a>(list: &'a [Chunk], tag: &[u8; 4]) -> Option<&'a Chunk> {
    list.iter().find(|c| &c.tag == tag)
}

fn read_u32(buf: &[u8], at: usize, end: usize) -> Result<u32, String> {
    if at + 4 > end {
        return Err(format!("read past chunk end at 0x{at:X}"));
    }
    Ok(u32::from_le_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]]))
}

fn read_f32(buf: &[u8], at: usize, end: usize) -> Result<f32, String> {
    Ok(f32::from_bits(read_u32(buf, at, end)?))
}

fn read_u16(buf: &[u8], at: usize, end: usize) -> Result<u16, String> {
    if at + 2 > end {
        return Err(format!("read past chunk end at 0x{at:X}"));
    }
    Ok(u16::from_le_bytes([buf[at], buf[at + 1]]))
}

/// A chunk of `count` records, each `floats` f32 values, after its u32 count.
fn counted_floats(buf: &[u8], c: &Chunk, floats: usize, what: &str) -> Result<Vec<Vec<f32>>, String> {
    let n = read_u32(buf, c.body, c.end).map_err(|e| format!("{what}: {e}"))? as usize;
    let need = 4 + n * floats * 4;
    if need > c.end - c.body {
        return Err(format!("{what}: {n} records need {need} bytes, chunk has {}", c.end - c.body));
    }
    let mut rows = Vec::with_capacity(n);
    for i in 0..n {
        let base = c.body + 4 + i * floats * 4;
        let row = (0..floats)
            .map(|k| read_f32(buf, base + k * 4, c.end))
            .collect::<Result<Vec<f32>, String>>()?;
        rows.push(row);
    }
    Ok(rows)
}

/// Triangles from a `NDXT` chunk: u32 triangle count, then three u16 indices per triangle.
fn ndxt_triangles(buf: &[u8], c: &Chunk) -> Result<Vec<[u32; 3]>, String> {
    let n = read_u32(buf, c.body, c.end)? as usize;
    let need = 4 + n * 6;
    if need > c.end - c.body {
        return Err(format!("NDXT: {n} triangles need {need} bytes, chunk has {}", c.end - c.body));
    }
    let mut tris = Vec::with_capacity(n);
    for i in 0..n {
        let base = c.body + 4 + i * 6;
        let mut t = [0u32; 3];
        for (k, slot) in t.iter_mut().enumerate() {
            *slot = u32::from(read_u16(buf, base + k * 2, c.end)?);
        }
        tris.push(t);
    }
    Ok(tris)
}

/// Triangles from a `STRP` chunk: u32 index count, then u16 indices. Mirrors the munger's
/// `GetNumIndicesFromPS2StripData` / `WriteIndexBufferFromPS2StripData` (PlatformCode.cpp:267-330).
///
/// Bit 15 of an index means "do not draw the triangle ending here". Each drawn index `i >= 2` forms the
/// triangle `(i-2, i-1, i)`. Within one run of drawn indices the winding alternates, as in a D3D strip.
/// A degenerate join repeats an index, so triangles with a repeated vertex are dropped.
fn strp_triangles(buf: &[u8], c: &Chunk) -> Result<Vec<[u32; 3]>, String> {
    let n = read_u32(buf, c.body, c.end)? as usize;
    if 4 + n * 2 > c.end - c.body {
        return Err(format!("STRP: {n} indices need {} bytes, chunk has {}", 4 + n * 2, c.end - c.body));
    }
    let mut idx = Vec::with_capacity(n);
    for i in 0..n {
        idx.push(read_u16(buf, c.body + 4 + i * 2, c.end)?);
    }
    let mut tris = Vec::new();
    let mut prev_drawn = false;
    let mut k = 0usize;
    for i in 2..n {
        let drawn = idx[i] & 0x8000 == 0;
        if !drawn {
            prev_drawn = false;
            continue;
        }
        k = if prev_drawn { k + 1 } else { 0 };
        prev_drawn = true;
        let a = u32::from(idx[i - 2] & 0x7fff);
        let b = u32::from(idx[i - 1] & 0x7fff);
        let cc = u32::from(idx[i] & 0x7fff);
        if a == b || b == cc || a == cc {
            continue;
        }
        tris.push(if k % 2 == 0 { [a, b, cc] } else { [b, a, cc] });
    }
    Ok(tris)
}

#[derive(Default)]
struct Accum {
    mesh: ExternalMesh,
    nodes_used: Vec<String>,
    nodes_skipped: Vec<(String, &'static str)>,
    segments: usize,
}

fn node_name(buf: &[u8], kids: &[Chunk]) -> String {
    match find(kids, b"NAME") {
        Some(c) => {
            let raw = &buf[c.body..c.end];
            let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
            String::from_utf8_lossy(&raw[..end]).into_owned()
        }
        None => String::new(),
    }
}

/// Why a `MODL` node is skipped for the LOD1 rigid read, or `None` to keep it.
fn skip_reason(mtyp: u32, name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    if mtyp == 6 {
        return Some("shadow volume (MTYP 6)");
    }
    if ["cb", "ct", "cx", "collision"].iter().any(|p| lower.starts_with(p)) {
        return Some("collision proxy");
    }
    if ["l2_", "l3_", "l4_"].iter().any(|p| lower.starts_with(p)) {
        return Some("LOD2+ node");
    }
    None
}

/// A `MODL` node's local transform from its `TRAN` chunk, or identity when it has none.
fn node_affine(buf: &[u8], kids: &[Chunk]) -> Result<Affine, String> {
    match find(kids, b"TRAN") {
        Some(t) => {
            if t.end - t.body < 40 {
                return Err(format!("TRAN has {} bytes, needs 40", t.end - t.body));
            }
            let f = |k: usize| read_f32(buf, t.body + k * 4, t.end);
            Affine::from_tran([f(3)?, f(4)?, f(5)?, f(6)?], [f(7)?, f(8)?, f(9)?])
        }
        None => Ok(Affine::IDENTITY),
    }
}

fn walk_modl(buf: &[u8], c: &Chunk, parent: &Affine, acc: &mut Accum) -> Result<(), String> {
    let kids = chunks(buf, c.body, c.end)?;
    let name = node_name(buf, &kids);
    let mtyp = match find(&kids, b"MTYP") {
        Some(m) => read_u32(buf, m.body, m.end)?,
        None => 0,
    };
    if let Some(reason) = skip_reason(mtyp, &name) {
        acc.nodes_skipped.push((name, reason));
        return Ok(());
    }
    let local = node_affine(buf, &kids).map_err(|e| format!("node {name:?}: {e}"))?;
    let world = local.then(parent);
    acc.nodes_used.push(name.clone());
    if let Some(geom) = find(&kids, b"GEOM") {
        for seg in chunks(buf, geom.body, geom.end)? {
            if &seg.tag == b"SEGM" {
                decode_segment(buf, &seg, &world, &name, acc)?;
            }
        }
    }
    for child in kids.iter().filter(|k| &k.tag == b"MODL") {
        walk_modl(buf, child, &world, acc)?;
    }
    Ok(())
}

fn decode_segment(buf: &[u8], seg: &Chunk, world: &Affine, node: &str, acc: &mut Accum) -> Result<(), String> {
    let kids = chunks(buf, seg.body, seg.end)?;
    let what = |s: &str| format!("node {node:?} SEGM {s}");
    let posl = find(&kids, b"POSL").ok_or_else(|| what("has no POSL"))?;
    let positions = counted_floats(buf, posl, 3, &what("POSL"))?;
    let nv = positions.len();
    if nv == 0 {
        return Err(what("POSL is empty"));
    }
    let normals = match find(&kids, b"NRML") {
        Some(c) => {
            let v = counted_floats(buf, c, 3, &what("NRML"))?;
            if v.len() != nv {
                return Err(what(&format!("NRML has {} vertices, POSL has {nv}", v.len())));
            }
            Some(v)
        }
        None => None,
    };
    let uvs = match find(&kids, b"UV0L") {
        Some(c) => {
            let v = counted_floats(buf, c, 2, &what("UV0L"))?;
            if v.len() != nv {
                return Err(what(&format!("UV0L has {} vertices, POSL has {nv}", v.len())));
            }
            Some(v)
        }
        None => None,
    };
    let tris = match (find(&kids, b"NDXT"), find(&kids, b"STRP")) {
        (Some(c), _) => ndxt_triangles(buf, c)?,
        (None, Some(c)) => strp_triangles(buf, c)?,
        (None, None) => return Err(what("has neither NDXT nor STRP")),
    };
    if let Some(bad) = tris.iter().flatten().find(|&&i| i as usize >= nv) {
        return Err(what(&format!("index {bad} is past the {nv} vertices")));
    }

    let base = acc.mesh.positions.len() as u32;
    for p in &positions {
        acc.mesh.positions.push(world.point([p[0], p[1], p[2]]));
    }
    match normals {
        Some(ns) => {
            for n in &ns {
                let d = world.dir([n[0], n[1], n[2]]);
                let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                acc.mesh.normals.push(if len > 0.0 { [d[0] / len, d[1] / len, d[2] / len] } else { d });
            }
        }
        None => acc.mesh.normals.extend(std::iter::repeat([0.0f32; 3]).take(nv)),
    }
    match uvs {
        Some(uv) => acc.mesh.uvs.extend(uv.iter().map(|u| [u[0], u[1]])),
        None => acc.mesh.uvs.extend(std::iter::repeat([0.0f32; 2]).take(nv)),
    }
    acc.mesh
        .tris
        .extend(tris.iter().map(|t| [t[0] + base, t[1] + base, t[2] + base]));
    acc.segments += 1;
    Ok(())
}

/// Decode a Mercs1 `.msh` into a rigid [`ExternalMesh`] (LOD1 geometry, world transforms applied).
pub fn read_mercs1_msh(buf: &[u8]) -> Result<Mercs1Model, String> {
    let top = chunks(buf, 0, buf.len())?;
    let hedr = find(&top, b"HEDR").ok_or("no HEDR chunk: not a Mercs1 .msh")?;
    let hedr_kids = chunks(buf, hedr.body, hedr.end)?;
    let msh2 = find(&hedr_kids, b"MSH2").ok_or("HEDR has no MSH2 chunk")?;
    let msh2_kids = chunks(buf, msh2.body, msh2.end)?;
    let mut acc = Accum::default();
    for modl in msh2_kids.iter().filter(|k| &k.tag == b"MODL") {
        walk_modl(buf, modl, &Affine::IDENTITY, &mut acc)?;
    }
    if acc.mesh.tris.is_empty() {
        return Err("no LOD1 triangles were kept".into());
    }
    Ok(Mercs1Model {
        mesh: acc.mesh,
        nodes_used: acc.nodes_used,
        nodes_skipped: acc.nodes_skipped,
        segments: acc.segments,
    })
}

// ---------------------------------------------------------------------------------------------
// Full decode: materials, per-LOD-group segments (with material index), and collision proxies.
// The LOD1-only `read_mercs1_msh` above stays for the placement/mesh-blob callers; the faithful
// model conversion needs everything the `.msh` carries, so it uses `read_mercs1_msh_full`.
// ---------------------------------------------------------------------------------------------

/// One material from the `.msh` `MATL` list (munger `Mesh.cpp:182-200,461-500`): its name, texture
/// names by slot (slot 0 = diffuse `TX0D`, 1 = bump `TX1D`, …, extension stripped as the munger does),
/// and its `DATA` floats (render params / flags).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mercs1Material {
    pub name: String,
    /// Texture name per slot; a slot with no `TX<n>D` is an empty string.
    pub textures: Vec<String>,
    pub data: Vec<f32>,
}

impl Mercs1Material {
    /// The diffuse texture name (slot 0), or `""` if the material has none.
    pub fn diffuse(&self) -> &str {
        self.textures.first().map(String::as_str).unwrap_or("")
    }
}

/// One drawable segment: world-space geometry (V flipped, `Mesh.cpp:715`) and its material index
/// into [`Mercs1ModelFull::materials`].
#[derive(Debug, Clone, Default)]
pub struct Mercs1Segment {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub tris: Vec<[u32; 3]>,
    pub material: usize,
}

/// One LOD group — a `MODL` child of the root named `L1_*` / `L12_*` / `L3_*` — and the drawable
/// segments it holds, each with its own material.
#[derive(Debug, Clone, Default)]
pub struct Mercs1LodGroup {
    pub name: String,
    pub segments: Vec<Mercs1Segment>,
}

impl Mercs1LodGroup {
    pub fn triangles(&self) -> usize {
        self.segments.iter().map(|s| s.tris.len()).sum()
    }
}

/// One collision proxy (`cb*` / `ct*` / `cx*` / `collision*`): world-space triangle soup.
#[derive(Debug, Clone, Default)]
pub struct Mercs1Collision {
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub tris: Vec<[u32; 3]>,
}

/// The full decode of a `.msh`: its materials, LOD groups and collision proxies, each kept separate.
#[derive(Debug, Clone, Default)]
pub struct Mercs1ModelFull {
    pub root: String,
    pub materials: Vec<Mercs1Material>,
    pub lods: Vec<Mercs1LodGroup>,
    pub collision: Vec<Mercs1Collision>,
}

fn read_string(buf: &[u8], c: &Chunk) -> String {
    let raw = &buf[c.body..c.end];
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).into_owned()
}

/// Strip a trailing extension (`"name.tga"` → `"name"`), as the munger does for texture names.
fn strip_ext(s: &str) -> String {
    match s.rfind('.') {
        Some(i) => s[..i].to_string(),
        None => s.to_string(),
    }
}

/// Parse the `MATL` material list: a u32 count (`MoveStartPosBecauseMeshFormatIsBroken(4)`,
/// `Mesh.cpp:191`) then one `MATD` per material. A `.msh` with no `MATL` yields no materials.
fn parse_materials(buf: &[u8], msh2_kids: &[Chunk]) -> Result<Vec<Mercs1Material>, String> {
    let matl = match find(msh2_kids, b"MATL") {
        Some(c) => c,
        None => return Ok(Vec::new()),
    };
    if matl.end - matl.body < 4 {
        return Err("MATL is shorter than its count word".into());
    }
    let mut out = Vec::new();
    for md in chunks(buf, matl.body + 4, matl.end)?.iter().filter(|c| &c.tag == b"MATD") {
        let kids = chunks(buf, md.body, md.end)?;
        let name = match find(&kids, b"NAME") {
            Some(c) => read_string(buf, c),
            None => String::new(),
        };
        let mut textures: Vec<String> = Vec::new();
        for i in 0..10u8 {
            if let Some(c) = find(&kids, &[b'T', b'X', b'0' + i, b'D']) {
                if textures.len() <= i as usize {
                    textures.resize(i as usize + 1, String::new());
                }
                textures[i as usize] = strip_ext(&read_string(buf, c));
            }
        }
        let data = match find(&kids, b"DATA") {
            Some(c) => {
                let n = (c.end - c.body) / 4;
                (0..n).map(|k| read_f32(buf, c.body + k * 4, c.end)).collect::<Result<Vec<f32>, String>>()?
            }
            None => Vec::new(),
        };
        out.push(Mercs1Material { name, textures, data });
    }
    Ok(out)
}

/// Decode one `SEGM` into a standalone [`Mercs1Segment`] (world transform applied, V flipped, material
/// index from `MATI`). Mirrors [`decode_segment`] but keeps the segment separate instead of merging.
fn decode_full_segment(buf: &[u8], seg: &Chunk, world: &Affine) -> Result<Mercs1Segment, String> {
    let kids = chunks(buf, seg.body, seg.end)?;
    let posl = find(&kids, b"POSL").ok_or("SEGM has no POSL")?;
    let positions = counted_floats(buf, posl, 3, "POSL")?;
    let nv = positions.len();
    if nv == 0 {
        return Err("SEGM POSL is empty".into());
    }
    let normals = match find(&kids, b"NRML") {
        Some(c) => {
            let v = counted_floats(buf, c, 3, "NRML")?;
            if v.len() != nv {
                return Err(format!("NRML has {} vertices, POSL has {nv}", v.len()));
            }
            Some(v)
        }
        None => None,
    };
    let uvs = match find(&kids, b"UV0L") {
        Some(c) => {
            let v = counted_floats(buf, c, 2, "UV0L")?;
            if v.len() != nv {
                return Err(format!("UV0L has {} vertices, POSL has {nv}", v.len()));
            }
            Some(v)
        }
        None => None,
    };
    let tris = match (find(&kids, b"NDXT"), find(&kids, b"STRP")) {
        (Some(c), _) => ndxt_triangles(buf, c)?,
        (None, Some(c)) => strp_triangles(buf, c)?,
        (None, None) => return Err("SEGM has neither NDXT nor STRP".into()),
    };
    if let Some(bad) = tris.iter().flatten().find(|&&i| i as usize >= nv) {
        return Err(format!("index {bad} is past the {nv} vertices"));
    }
    let material = match find(&kids, b"MATI") {
        Some(c) => read_u32(buf, c.body, c.end)? as usize,
        None => 0,
    };
    let mut s = Mercs1Segment { material, ..Default::default() };
    for p in &positions {
        s.positions.push(world.point([p[0], p[1], p[2]]));
    }
    match normals {
        Some(ns) => {
            for n in &ns {
                let d = world.dir([n[0], n[1], n[2]]);
                let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                s.normals.push(if len > 0.0 { [d[0] / len, d[1] / len, d[2] / len] } else { d });
            }
        }
        None => s.normals.extend(std::iter::repeat([0.0f32; 3]).take(nv)),
    }
    match uvs {
        // Zero's V runs up; the munger inverts it (Mesh.cpp:715).
        Some(uv) => s.uvs.extend(uv.iter().map(|u| [u[0], 1.0 - u[1]])),
        None => s.uvs.extend(std::iter::repeat([0.0f32; 2]).take(nv)),
    }
    s.tris = tris;
    Ok(s)
}

/// True for a `MODL` node name that is a collision proxy (`cb*` / `ct*` / `cx*` / `collision*`),
/// matching [`skip_reason`].
fn is_collision(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ["cb", "ct", "cx", "collision"].iter().any(|p| lower.starts_with(p))
}

/// True for a LOD-group node name: a letter `L`/`l` immediately followed by a digit (`L1_small6`,
/// `L12_big2`, `L3_big3`). The `.msh` groups a model's draw meshes under these by `PRNT` reference.
fn is_lod_node(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() >= 2 && (b[0] == b'L' || b[0] == b'l') && b[1].is_ascii_digit()
}

/// One decoded `MODL` node of a `.msh`: its name, its `PRNT` reference (the parent name, the `.msh`'s
/// hierarchy), and any drawable segments it carries (world transforms applied).
struct Node {
    name: String,
    prnt: String,
    segs: Vec<Mercs1Segment>,
}

/// Flatten every `MODL` node at or under `c` into `out`, recording each node's `PRNT` and decoding its
/// segments with the transform chain from `parent` (shadow volumes, `MTYP` 6, carry no segments). The
/// `.msh` is a flat node list under `MSH2`; this also handles any chunk nesting.
fn collect_nodes(buf: &[u8], c: &Chunk, parent: &Affine, out: &mut Vec<Node>) -> Result<(), String> {
    let kids = chunks(buf, c.body, c.end)?;
    let name = node_name(buf, &kids);
    let prnt = match find(&kids, b"PRNT") {
        Some(p) => read_string(buf, p),
        None => String::new(),
    };
    let mtyp = match find(&kids, b"MTYP") {
        Some(m) => read_u32(buf, m.body, m.end)?,
        None => 0,
    };
    let world = node_affine(buf, &kids).map_err(|e| format!("node {name:?}: {e}"))?.then(parent);
    let mut segs = Vec::new();
    if mtyp != 6 {
        if let Some(geom) = find(&kids, b"GEOM") {
            for seg in chunks(buf, geom.body, geom.end)? {
                if &seg.tag == b"SEGM" {
                    segs.push(decode_full_segment(buf, &seg, &world).map_err(|e| format!("node {name:?}: {e}"))?);
                }
            }
        }
    }
    out.push(Node { name, prnt, segs });
    for child in kids.iter().filter(|k| &k.tag == b"MODL") {
        collect_nodes(buf, child, &world, out)?;
    }
    Ok(())
}

/// The LOD group a drawable node belongs to: walk its `PRNT` chain to the first `L<n>` ancestor
/// ([`is_lod_node`]); if there is none, the top of the chain (the model root), or the node itself.
fn lod_group_of(name: &str, prnt_of: &std::collections::HashMap<&str, &str>) -> String {
    let mut cur = name;
    for _ in 0..64 {
        if is_lod_node(cur) {
            return cur.to_string();
        }
        match prnt_of.get(cur) {
            Some(p) if !p.is_empty() && *p != cur => cur = p,
            _ => break,
        }
    }
    cur.to_string()
}

/// Full decode of a `.msh`: materials, every LOD group (drawable meshes grouped by their `L<n>` `PRNT`
/// ancestor) with its segments and their material indices, and the collision proxies — each kept
/// separate, nothing merged or dropped. Node transforms are applied to every vertex.
pub fn read_mercs1_msh_full(buf: &[u8]) -> Result<Mercs1ModelFull, String> {
    let top = chunks(buf, 0, buf.len())?;
    let hedr = find(&top, b"HEDR").ok_or("no HEDR chunk: not a Mercs1 .msh")?;
    let hedr_kids = chunks(buf, hedr.body, hedr.end)?;
    let msh2 = find(&hedr_kids, b"MSH2").ok_or("HEDR has no MSH2 chunk")?;
    let msh2_kids = chunks(buf, msh2.body, msh2.end)?;
    let materials = parse_materials(buf, &msh2_kids)?;

    let mut nodes = Vec::new();
    for modl in msh2_kids.iter().filter(|k| &k.tag == b"MODL") {
        collect_nodes(buf, modl, &Affine::IDENTITY, &mut nodes)?;
    }
    let prnt_of: std::collections::HashMap<&str, &str> =
        nodes.iter().map(|n| (n.name.as_str(), n.prnt.as_str())).collect();

    let mut model = Mercs1ModelFull { materials, ..Default::default() };
    // The root is the node with no PRNT; fall back to the first node.
    model.root = nodes
        .iter()
        .find(|n| n.prnt.is_empty())
        .or_else(|| nodes.first())
        .map(|n| n.name.clone())
        .unwrap_or_default();

    // Group drawable segments by their LOD node, preserving first-seen order.
    let mut lod_index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for n in &nodes {
        if n.segs.is_empty() {
            continue;
        }
        if is_collision(&n.name) {
            let mut col = Mercs1Collision { name: n.name.clone(), ..Default::default() };
            for s in &n.segs {
                let base = col.positions.len() as u32;
                col.positions.extend(s.positions.iter().copied());
                col.tris.extend(s.tris.iter().map(|t| [t[0] + base, t[1] + base, t[2] + base]));
            }
            model.collision.push(col);
            continue;
        }
        let group = lod_group_of(&n.name, &prnt_of);
        let idx = *lod_index.entry(group.clone()).or_insert_with(|| {
            model.lods.push(Mercs1LodGroup { name: group, segments: Vec::new() });
            model.lods.len() - 1
        });
        model.lods[idx].segments.extend(n.segs.iter().cloned());
    }

    if model.lods.is_empty() {
        return Err("no drawable LOD groups were found".into());
    }
    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = tag.to_vec();
        v.extend_from_slice(&(body.len() as u32).to_le_bytes());
        v.extend_from_slice(body);
        v
    }

    fn f32s(vals: &[f32]) -> Vec<u8> {
        vals.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn counted(n: u32, payload: &[u8]) -> Vec<u8> {
        let mut v = n.to_le_bytes().to_vec();
        v.extend_from_slice(payload);
        v
    }

    fn tran(quat: [f32; 4], trans: [f32; 3]) -> Vec<u8> {
        let mut vals = vec![1.0, 1.0, 1.0];
        vals.extend_from_slice(&quat);
        vals.extend_from_slice(&trans);
        chunk(b"TRAN", &f32s(&vals))
    }

    /// A `.msh` with one `MODL` named `part` holding one `SEGM` built from the given vertices and index chunk.
    fn msh_with(positions: &[[f32; 3]], node_extra: &[u8], index_chunk: &[u8]) -> Vec<u8> {
        let flat: Vec<f32> = positions.iter().flatten().copied().collect();
        let n = positions.len() as u32;
        let normals: Vec<f32> = (0..positions.len()).flat_map(|_| [0.0, 1.0, 0.0]).collect();
        let uvs: Vec<f32> = (0..positions.len()).flat_map(|i| [i as f32, 0.0]).collect();
        let mut seg = chunk(b"POSL", &counted(n, &f32s(&flat)));
        seg.extend(chunk(b"NRML", &counted(n, &f32s(&normals))));
        seg.extend(chunk(b"UV0L", &counted(n, &f32s(&uvs))));
        seg.extend_from_slice(index_chunk);
        let mut modl_body = chunk(b"NAME", b"part\0");
        modl_body.extend(chunk(b"MTYP", &4u32.to_le_bytes()));
        modl_body.extend_from_slice(node_extra);
        modl_body.extend(chunk(b"GEOM", &chunk(b"SEGM", &seg)));
        let modl = chunk(b"MODL", &modl_body);
        chunk(b"HEDR", &chunk(b"MSH2", &modl))
    }

    const TRI_VERTS: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
    const QUAD_VERTS: [[f32; 3]; 4] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 1.0]];

    fn ndxt(tris: &[[u16; 3]]) -> Vec<u8> {
        let payload: Vec<u8> = tris.iter().flatten().flat_map(|i| i.to_le_bytes()).collect();
        chunk(b"NDXT", &counted(tris.len() as u32, &payload))
    }

    fn strp(idx: &[u16]) -> Vec<u8> {
        let payload: Vec<u8> = idx.iter().flat_map(|i| i.to_le_bytes()).collect();
        chunk(b"STRP", &counted(idx.len() as u32, &payload))
    }

    #[test]
    fn identity_node_keeps_positions_and_indices() {
        let m = read_mercs1_msh(&msh_with(&TRI_VERTS, &[], &ndxt(&[[0, 1, 2]]))).expect("parse");
        assert_eq!(m.mesh.positions, TRI_VERTS.to_vec());
        assert_eq!(m.mesh.tris, vec![[0, 1, 2]]);
        assert_eq!(m.mesh.uvs[1], [1.0, 0.0]);
        assert_eq!(m.segments, 1);
        assert_eq!(m.nodes_used, vec!["part".to_string()]);
    }

    #[test]
    fn tran_uses_the_munger_matrix() {
        // Quaternion (0, sin45, 0, cos45) with translation (5,0,0): the munger's matrix sends (1,0,0) to (0,0,-1).
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let node = tran([0.0, s, 0.0, s], [5.0, 0.0, 0.0]);
        let m = read_mercs1_msh(&msh_with(&TRI_VERTS, &node, &ndxt(&[[0, 1, 2]]))).expect("parse");
        let p = m.mesh.positions[1];
        assert!((p[0] - 5.0).abs() < 1e-5, "x {p:?}");
        assert!(p[1].abs() < 1e-5, "y {p:?}");
        assert!((p[2] + 1.0).abs() < 1e-5, "z {p:?}");
    }

    #[test]
    fn zero_quaternion_is_rejected() {
        let node = tran([0.0; 4], [0.0; 3]);
        let err = read_mercs1_msh(&msh_with(&TRI_VERTS, &node, &ndxt(&[[0, 1, 2]]))).unwrap_err();
        assert!(err.contains("zero length"), "{err}");
    }

    #[test]
    fn strip_winding_alternates_within_a_run() {
        // Indices 0,1,2,3 all drawn: (0,1,2) then, odd position, (2,1,3).
        let m = read_mercs1_msh(&msh_with(&QUAD_VERTS, &[], &strp(&[0, 1, 2, 3]))).expect("parse");
        assert_eq!(m.mesh.tris, vec![[0, 1, 2], [2, 1, 3]]);
    }

    #[test]
    fn strip_do_not_draw_bit_starts_a_new_run() {
        // Index 2 carries bit 15 (do not draw): the only triangle is (1,2,3) with the run restarted.
        let m = read_mercs1_msh(&msh_with(&QUAD_VERTS, &[], &strp(&[0, 1, 0x8002, 3]))).expect("parse");
        assert_eq!(m.mesh.tris, vec![[1, 2, 3]]);
    }

    #[test]
    fn index_past_the_vertices_is_rejected() {
        let err = read_mercs1_msh(&msh_with(&TRI_VERTS, &[], &ndxt(&[[0, 1, 9]]))).unwrap_err();
        assert!(err.contains("past the 3 vertices"), "{err}");
    }

    #[test]
    fn collision_proxies_are_skipped() {
        let msh = {
            let mut seg = chunk(b"POSL", &counted(3, &f32s(&[0.0; 9])));
            seg.extend(ndxt(&[[0, 1, 2]]));
            let mut body = chunk(b"NAME", b"cbvbp_wei46\0");
            body.extend(chunk(b"MTYP", &4u32.to_le_bytes()));
            body.extend(chunk(b"GEOM", &chunk(b"SEGM", &seg)));
            let mut msh2 = chunk(b"MODL", &body);
            msh2.extend(chunk(b"MODL", &chunk(b"NAME", b"part\0")));
            chunk(b"HEDR", &chunk(b"MSH2", &msh2))
        };
        let err = read_mercs1_msh(&msh).unwrap_err();
        assert!(err.contains("no LOD1 triangles"), "{err}");
    }

    #[test]
    fn blob_has_the_inject_static_layout() {
        let m = read_mercs1_msh(&msh_with(&TRI_VERTS, &[], &ndxt(&[[0, 1, 2]]))).expect("parse");
        let blob = crate::model_inject::mesh_blob_bytes(&m.mesh).expect("blob");
        // 12-byte header, 3 positions, 3 normals (12 bytes each), 3 uvs (8 bytes each), 1 triangle (12 bytes).
        assert_eq!(blob.len(), 12 + 3 * 12 + 3 * 12 + 3 * 8 + 12);
        assert_eq!(&blob[0..4], b"MESH");
        assert_eq!(u32::from_le_bytes([blob[4], blob[5], blob[6], blob[7]]), 3);
        assert_eq!(u32::from_le_bytes([blob[8], blob[9], blob[10], blob[11]]), 1);
        assert_eq!(f32::from_le_bytes([blob[12 + 12], blob[12 + 13], blob[12 + 14], blob[12 + 15]]), 1.0);
    }

    /// One `SEGM` (3 verts, one triangle, material index `mati`), with a V coordinate to check the flip.
    fn seg_chunk(mati: u32) -> Vec<u8> {
        let pos = counted(3, &f32s(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]));
        let nrm = counted(3, &f32s(&[0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0]));
        let uv = counted(3, &f32s(&[0.0, 0.25, 1.0, 0.0, 0.0, 1.0]));
        let mut s = chunk(b"POSL", &pos);
        s.extend(chunk(b"NRML", &nrm));
        s.extend(chunk(b"UV0L", &uv));
        s.extend(chunk(b"MATI", &mati.to_le_bytes()));
        s.extend(chunk(b"NDXT", &counted(1, &[0, 0, 1, 0, 2, 0])));
        chunk(b"SEGM", &s)
    }

    /// A flat `MODL` node: NAME + MTYP(4) + optional PRNT + optional GEOM(one SEGM).
    fn flat_node(name: &str, prnt: &str, seg: Option<&[u8]>) -> Vec<u8> {
        let mut b = chunk(b"NAME", format!("{name}\0").as_bytes());
        b.extend(chunk(b"MTYP", &4u32.to_le_bytes()));
        if !prnt.is_empty() {
            b.extend(chunk(b"PRNT", format!("{prnt}\0").as_bytes()));
        }
        if let Some(s) = seg {
            b.extend(chunk(b"GEOM", s));
        }
        chunk(b"MODL", &b)
    }

    #[test]
    fn full_reader_groups_by_lod_prnt_reads_materials_and_collision() {
        // MATL: one material, diffuse "brick.tga" (extension stripped to "brick").
        let matd = {
            let mut b = chunk(b"NAME", b"m0\0");
            b.extend(chunk(b"TX0D", b"brick.tga\0"));
            b.extend(chunk(b"DATA", &f32s(&[1.0, 0.0])));
            chunk(b"MATD", &b)
        };
        let matl = {
            let mut b = 1u32.to_le_bytes().to_vec();
            b.extend(matd);
            chunk(b"MATL", &b)
        };
        // Flat nodes: root → L1_body (grouping) → draw mesh; and a collision box under the root.
        let seg = seg_chunk(0);
        let mut msh2 = matl;
        msh2.extend(flat_node("root", "", None));
        msh2.extend(flat_node("L1_body", "root", None));
        msh2.extend(flat_node("draw", "L1_body", Some(&seg)));
        msh2.extend(flat_node("cb_hull", "root", Some(&seg_chunk(0))));
        let msh = chunk(b"HEDR", &chunk(b"MSH2", &msh2));

        let m = read_mercs1_msh_full(&msh).expect("full decode");
        assert_eq!(m.root, "root");
        assert_eq!(m.materials.len(), 1);
        assert_eq!(m.materials[0].diffuse(), "brick");
        // The draw mesh groups under its L-node ancestor, not its own name.
        assert_eq!(m.lods.len(), 1);
        assert_eq!(m.lods[0].name, "L1_body");
        assert_eq!(m.lods[0].triangles(), 1);
        assert_eq!(m.lods[0].segments[0].material, 0);
        // V is flipped (0.25 → 0.75) per Mesh.cpp:715.
        assert_eq!(m.lods[0].segments[0].uvs[0], [0.0, 0.75]);
        // The collision box is kept separate, not drawn.
        assert_eq!(m.collision.len(), 1);
        assert_eq!(m.collision[0].name, "cb_hull");
        assert_eq!(m.collision[0].tris.len(), 1);
    }
}
