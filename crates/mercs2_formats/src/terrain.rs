//! Mercenaries 2 low-resolution world terrain loader.
//!
//! Ports the parsing/mapping logic of `tools/terrain_extractor.py` +
//! `tools/ucfx_mesh_codec.py` (the `_read_low_res_terrain_toc`,
//! `_read_lrterrain_object_records`, `_parse_prmg_body` / `decode_submesh`
//! flat-STRM path, and the world-placement formula). See
//! `docs/format_reference.md` §13 and `docs/placement_data_format.md` §2.9.
//!
//! Coordinates stay ENTIRELY in native game space (left-handed, +Y up). The
//! Python reference contains UE/glTF coordinate flips — those are NOT ported.
//!
//! Inputs:
//!   * `low_res_block`      — decompressed `low_res_terrain_P000_Q3` block:
//!                            401-entry 16 B TOC + back-to-back UCFX containers.
//!   * `layers_static_block`— decompressed `layers_static_P000_Q3` block:
//!                            173 UCFX sub-blocks; sub-block 13 holds the
//!                            `LowResTerrainObject` COMP (tile -> mesh_hash).

use crate::texture::TextureData;

/// 20x20 grid, 400 m tiles, origin at -3800 m (tile centers -3800..3800).
const GRID: usize = 20;
const TILE_SPAN_M: f32 = 400.0;
const ORIGIN_M: f32 = -3800.0;

/// The `LowResTerrainObject` COMP lives in `layers_static` sub-block 13
/// (verified retail Mercenaries 2 PC build).
const LRTERRAIN_SUB_BLOCK_INDEX: usize = 13;

const CHUNK_HDR: usize = 20;
const CONTAINER_SENTINEL: u32 = 0xFFFF_FFFF;

/// A merged, world-space terrain mesh in native game coordinates.
pub struct TerrainMesh {
    pub positions: Vec<[f32; 3]>,
    /// Per-vertex unit normals, decoded from the tile vertex (`normal.xyz` f16 @8-13 — verified
    /// 100% unit-length via `--terrain-probe`). Tiles are only translated on assembly, so these
    /// pass through unrotated. Used for real terrain relief shading (replacing a flat up-normal).
    pub normals: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
    /// Per-tile index ranges `(cell = row*20+col, index_start, index_count)` so the renderer can hide
    /// an individual low-res tile when its hi-res terrainmesh counterpart is resident (the LOD swap).
    pub tile_draws: Vec<(usize, u32, u32)>,
    /// Number of grid cells that got a placed tile (expect 400).
    pub tiles_placed: usize,
    /// Number of tile UCFX containers decoded (expect 400).
    pub tiles_decoded: usize,
    /// TOC entry count read from `low_res_block[0]` (expect 401).
    pub toc_entry_count: u32,
    /// Shared `vz_lrterrain` DXT1 atlas, when the texture entry parsed.
    pub texture: Option<TextureData>,
}

fn read_u16_le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn read_u32_le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
/// Decode a little-endian IEEE-754 half-float (matches `model_cubeize::read_f16_le`).
fn read_f16_le(b: &[u8], o: usize) -> f32 {
    let h = u16::from_le_bytes([b[o], b[o + 1]]);
    let sign = (h >> 15) & 1;
    let exp = (h >> 10) & 0x1f;
    let frac = (h & 0x3ff) as u32;
    let val = if exp == 0 {
        (frac as f32 / 1024.0) * 2f32.powi(-14)
    } else if exp == 0x1f {
        if frac == 0 {
            f32::INFINITY
        } else {
            f32::NAN
        }
    } else {
        (1.0 + frac as f32 / 1024.0) * 2f32.powi(exp as i32 - 15)
    };
    if sign == 1 {
        -val
    } else {
        val
    }
}

fn find_all(data: &[u8], needle: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + needle.len() <= data.len() {
        if &data[i..i + needle.len()] == needle {
            out.push(i);
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

// ---------------------------------------------------------------------------
//   TOC parse (mirrors _read_low_res_terrain_toc)
// ---------------------------------------------------------------------------

/// Map `TOC.hash1` -> UCFX iteration index (0..N-1) for the low_res_terrain block.
///
/// Entry 0 stores the count in u32[0] but its u32[1] is a real mesh hash1.
/// Each entry `j`'s UCFX container is at `data_base + Σ sizes[1..j]`. Entries
/// whose UCFX has `u3 < 10` (the dummy tile + the texture container) are
/// filtered out (matching `iter_ucfx_containers`), so iteration indices past
/// them are shifted. Returns `(hash1 -> iter_idx, toc_entry_count)`.
fn read_low_res_terrain_toc(data: &[u8]) -> (std::collections::HashMap<u32, usize>, u32) {
    let mut out = std::collections::HashMap::new();
    if data.len() < 16 {
        return (out, 0);
    }
    let n_entries = read_u32_le(data, 0) as usize;
    if n_entries < 2 || n_entries > 100_000 || data.len() < n_entries * 16 {
        return (out, n_entries as u32);
    }
    let toc_area_end = n_entries * 16;
    // First UCFX magic just past the TOC = data_base.
    let data_base = match data[toc_area_end..(toc_area_end + 64).min(data.len())]
        .windows(4)
        .position(|w| w == b"UCFX")
    {
        Some(p) => toc_area_end + p,
        None => return (out, n_entries as u32),
    };

    // Cumulative container offsets: expected_off[0] = data_base, then += size[j].
    let mut expected_off = Vec::with_capacity(n_entries);
    expected_off.push(data_base);
    for j in 1..n_entries {
        let sz = read_u32_le(data, j * 16) as usize;
        expected_off.push(expected_off[j - 1] + sz);
    }

    let mut iter_idx = 0usize;
    for j in 0..n_entries {
        let off = expected_off[j];
        if off + 20 > data.len() || &data[off..off + 4] != b"UCFX" {
            continue;
        }
        let u3 = read_u32_le(data, off + 16);
        if u3 < 10 || u3 > 50_000 {
            continue; // dummy tile (u3=3) and texture container are filtered out
        }
        let h1 = read_u32_le(data, j * 16 + 4);
        out.insert(h1, iter_idx);
        iter_idx += 1;
    }
    (out, n_entries as u32)
}

// ---------------------------------------------------------------------------
//   LowResTerrainObject COMP (mirrors _read_lrterrain_object_records)
// ---------------------------------------------------------------------------

/// Ordered `mesh_hash` list from `LowResTerrainObject` COMP (record i = cell
/// (row=i/20, col=i%20)). Empty if the COMP is not found.
fn read_lrterrain_object_records(layers_static: &[u8]) -> Vec<u32> {
    let ucfx_positions = find_all(layers_static, b"UCFX");
    if LRTERRAIN_SUB_BLOCK_INDEX >= ucfx_positions.len() {
        return Vec::new();
    }
    let ucfx_pos = ucfx_positions[LRTERRAIN_SUB_BLOCK_INDEX];
    if ucfx_pos + 8 > layers_static.len() {
        return Vec::new();
    }
    let ucfx_size = read_u32_le(layers_static, ucfx_pos + 4) as usize;
    let block_end = if LRTERRAIN_SUB_BLOCK_INDEX + 1 < ucfx_positions.len() {
        ucfx_positions[LRTERRAIN_SUB_BLOCK_INDEX + 1]
    } else {
        layers_static.len()
    };

    // CHDR chunk within this sub-block.
    let search_end = (ucfx_pos + ucfx_size + 200).min(layers_static.len());
    let chdr_pos = match layers_static[ucfx_pos..search_end]
        .windows(4)
        .position(|w| w == b"CHDR")
    {
        Some(p) => ucfx_pos + p,
        None => return Vec::new(),
    };
    if chdr_pos + 20 > layers_static.len() {
        return Vec::new();
    }
    let chdr_entries = read_u32_le(layers_static, chdr_pos + 12) as usize;

    // Walk the CHDR chunk table: COMP/enum/flgt/flgs rows, each with children.
    let mut pos = chdr_pos + 20;
    // Collect (tag, children:(ctag,coff,csz)).
    let mut chunks: Vec<(Vec<u8>, Vec<([u8; 4], usize, usize)>)> = Vec::new();
    for _ in 0..chdr_entries {
        if pos + CHUNK_HDR > block_end {
            break;
        }
        let tag = &layers_static[pos..pos + 4];
        if tag != b"COMP" && tag != b"enum" && tag != b"flgt" && tag != b"flgs" {
            break;
        }
        let num_children = read_u32_le(layers_static, pos + 16) as usize;
        let mut children = Vec::with_capacity(num_children);
        let mut child_pos = pos + CHUNK_HDR;
        for _ in 0..num_children {
            if child_pos + CHUNK_HDR > block_end {
                break;
            }
            let mut ctag = [0u8; 4];
            ctag.copy_from_slice(&layers_static[child_pos..child_pos + 4]);
            let coff = read_u32_le(layers_static, child_pos + 4) as usize;
            let csz = read_u32_le(layers_static, child_pos + 8) as usize;
            children.push((ctag, coff, csz));
            child_pos += CHUNK_HDR;
        }
        chunks.push((tag.to_vec(), children));
        pos = child_pos;
    }
    let data_area_start = pos;

    for (tag, children) in &chunks {
        if tag != b"COMP" {
            continue;
        }
        let mut info_name: Option<String> = None;
        let mut data_child: Option<(usize, usize)> = None;
        for (ctag, coff, csz) in children {
            let abs_off = data_area_start + coff;
            if ctag == b"info" && abs_off + csz <= layers_static.len() {
                let raw = &layers_static[abs_off..abs_off + csz];
                if let Some(nul) = raw.iter().position(|&b| b == 0) {
                    if nul > 0 {
                        info_name = Some(String::from_utf8_lossy(&raw[..nul]).into_owned());
                    }
                }
            } else if ctag == b"data" {
                data_child = Some((abs_off, *csz));
            }
        }
        if info_name.as_deref() == Some("LowResTerrainObject") {
            if let Some((off, size)) = data_child {
                let n_records = size / 12;
                let mut out = Vec::with_capacity(n_records);
                for i in 0..n_records {
                    let rec_off = off + i * 12;
                    if rec_off + 12 > layers_static.len() {
                        break;
                    }
                    // record = (entity_key u32, mesh_hash u32, scene_object_id u32)
                    let mesh_hash = read_u32_le(layers_static, rec_off + 4);
                    out.push(mesh_hash);
                }
                return out;
            }
        }
    }
    Vec::new()
}

// ---------------------------------------------------------------------------
//   UCFX container iteration + GEOM/PRMG flat-row walk
// ---------------------------------------------------------------------------

struct Container {
    /// Absolute offset of this container's `UCFX` magic in the block.
    ucfx_off: usize,
    data_base: usize,
    /// Flat chunk rows: (tag, [u0,u1,u2,u3]).
    chunks: Vec<([u8; 4], [u32; 4])>,
}

/// Iterate UCFX containers in `data` (u3 in [10, 50000]) — mirrors `iter_ucfx_containers`.
fn iter_ucfx_containers(data: &[u8]) -> Vec<Container> {
    let mut out = Vec::new();
    for ucfx_off in find_all(data, b"UCFX") {
        if ucfx_off + 20 > data.len() {
            continue;
        }
        let u0 = read_u32_le(data, ucfx_off + 4);
        let u3 = read_u32_le(data, ucfx_off + 16);
        if u3 < 10 || u3 > 50_000 {
            continue;
        }
        if ucfx_off + 20 + (u3 as usize) * CHUNK_HDR > data.len() {
            continue;
        }
        let data_base = ucfx_off + u0 as usize;
        if data_base >= data.len() {
            continue;
        }
        let mut chunks = Vec::with_capacity(u3 as usize);
        for i in 0..u3 as usize {
            let cpos = ucfx_off + 20 + i * CHUNK_HDR;
            let mut tag = [0u8; 4];
            tag.copy_from_slice(&data[cpos..cpos + 4]);
            let cu = [
                read_u32_le(data, cpos + 4),
                read_u32_le(data, cpos + 8),
                read_u32_le(data, cpos + 12),
                read_u32_le(data, cpos + 16),
            ];
            chunks.push((tag, cu));
        }
        out.push(Container {
            ucfx_off,
            data_base,
            chunks,
        });
    }
    out
}

/// Each GEOM container owns the next `u3` flat chunk rows — mirrors
/// `_iter_geom_child_row_slices`.
fn geom_child_row_slices(chunks: &[([u8; 4], [u32; 4])]) -> Vec<Vec<([u8; 4], [u32; 4])>> {
    let mut out = Vec::new();
    let mut ii = 0;
    while ii < chunks.len() {
        let (tag, u) = &chunks[ii];
        if tag == b"GEOM" && u[0] == CONTAINER_SENTINEL {
            let n = u[3] as usize;
            if n > 0 && ii + 1 + n <= chunks.len() {
                out.push(chunks[ii + 1..ii + 1 + n].to_vec());
            }
            ii += 1 + n;
        } else {
            ii += 1;
        }
    }
    out
}

struct PrmgBody {
    vb_off: usize,
    vb_len: usize,
    ib_off: usize,
    ib_len: usize,
}

/// Extract VB/IB offsets from a GEOM child slice — mirrors `_parse_prmg_body`
/// (the flat STRM/IBUF path used by terrain tiles; no PRMG row).
fn parse_prmg_body(body: &[([u8; 4], [u32; 4])]) -> Option<PrmgBody> {
    let (mut vb_off, mut vb_len, mut ib_off, mut ib_len) = (0usize, 0usize, 0usize, 0usize);
    let (mut got_vb, mut got_ib) = (false, false);

    let mut j = 0;
    while j < body.len() {
        let (bt, bu) = &body[j];
        if bt == b"STRM" && bu[0] == CONTAINER_SENTINEL {
            let nch = bu[3] as usize;
            if nch > 0 && j + 1 + nch <= body.len() {
                let strm_rows = &body[j + 1..j + 1 + nch];
                let mut decl_seen = false;
                for (st, su) in strm_rows {
                    let lt = st.to_ascii_lowercase();
                    if &lt == b"decl" {
                        decl_seen = true;
                    } else if &lt == b"data" && decl_seen {
                        vb_off = su[0] as usize;
                        vb_len = su[1] as usize;
                        got_vb = true;
                        break;
                    }
                }
            }
            j += 1 + nch;
        } else if bt == b"IBUF" && bu[0] == CONTAINER_SENTINEL {
            let nch = bu[3] as usize;
            if nch > 0 && j + 1 + nch <= body.len() {
                let ib_rows = &body[j + 1..j + 1 + nch];
                for (it, iu) in ib_rows {
                    if &it.to_ascii_lowercase() == b"data" {
                        ib_off = iu[0] as usize;
                        ib_len = iu[1] as usize;
                        got_ib = true;
                        break;
                    }
                }
            }
            j += 1 + nch;
        } else {
            j += 1;
        }
    }

    if got_vb && got_ib && vb_len > 0 && ib_len >= 6 {
        Some(PrmgBody {
            vb_off,
            vb_len,
            ib_off,
            ib_len,
        })
    } else {
        None
    }
}

/// D3D9 triangle-strip -> triangle list, skipping sentinel/degenerate triplets
/// (mirrors `u16_strip_to_tris`).
fn strip_to_tris(indices: &[u16]) -> Vec<[u32; 3]> {
    let mut tris = Vec::new();
    if indices.len() < 3 {
        return tris;
    }
    for i in 0..indices.len() - 2 {
        let (a, b, c) = (indices[i], indices[i + 1], indices[i + 2]);
        if a == 65535 || b == 65535 || c == 65535 {
            continue;
        }
        if a == b || b == c || a == c {
            continue;
        }
        if i % 2 == 0 {
            tris.push([a as u32, b as u32, c as u32]);
        } else {
            tris.push([a as u32, c as u32, b as u32]);
        }
    }
    tris
}

/// Decode one terrain tile: flat f16 vertex buffer + triangle-strip IBUF.
/// Returns (local positions, per-vertex normals, triangles). Vertex layout (16 B stride, verified
/// via `--terrain-probe`): `pos.xyz f16 @0-5, w=1.0 @6, normal.xyz f16 @8-13, 1.0 @14` — the @8-13
/// lanes are a unit normal (NOT a UV; the render UV is synthesized from world XZ downstream). NO
/// coordinate flips.
fn decode_tile(
    data: &[u8],
    data_base: usize,
    sub: &PrmgBody,
) -> Option<(Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[u32; 3]>)> {
    let vb_abs = data_base + sub.vb_off;
    let ib_abs = data_base + sub.ib_off;
    if vb_abs + sub.vb_len > data.len() || ib_abs + sub.ib_len > data.len() {
        return None;
    }
    let n_idx = sub.ib_len / 2;
    let mut indices = Vec::with_capacity(n_idx);
    for k in 0..n_idx {
        indices.push(read_u16_le(data, ib_abs + k * 2));
    }
    if indices.is_empty() {
        return None;
    }
    let max_idx = indices
        .iter()
        .copied()
        .filter(|&x| x != 65535)
        .max()
        .unwrap_or(0) as usize;
    let n_verts = max_idx + 1;
    if n_verts == 0 || sub.vb_len % n_verts != 0 {
        return None;
    }
    let stride = sub.vb_len / n_verts;
    if stride < 8 {
        return None;
    }

    // RCA: dump the raw per-vertex stride bytes (esp. the tail beyond pos+w+uv @12) to reveal
    // whether the terrain verts carry splat weights / vertex colour / a 2nd UV. Gated by env.
    if std::env::var("MERCS2_TERRAIN_DBG").is_ok() {
        eprintln!(
            "[terrain-dbg] tile: {n_verts} verts, stride {stride} B, vb_len {}",
            sub.vb_len
        );
        for v in 0..n_verts.min(8) {
            let o = vb_abs + v * stride;
            let row: Vec<String> = (0..stride)
                .map(|k| format!("{:02x}", data[o + k]))
                .collect();
            let tail: Vec<u8> = (12..stride).map(|k| data[o + k]).collect();
            eprintln!(
                "[terrain-dbg]   v{v}: {}  | tail@12 = {tail:?}",
                row.join(" ")
            );
        }
    }

    let mut positions = Vec::with_capacity(n_verts);
    let mut normals = Vec::with_capacity(n_verts);
    for v in 0..n_verts {
        let o = vb_abs + v * stride;
        let x = read_f16_le(data, o);
        let y = read_f16_le(data, o + 2);
        let z = read_f16_le(data, o + 4);
        if !x.is_finite() || !y.is_finite() || !z.is_finite() {
            return None;
        }
        positions.push([x, y, z]);
        // Normal.xyz f16 @8-13 (verified unit-length). Renormalise defensively; fall back to up.
        let n = if stride >= 14 {
            let (nx, ny, nz) = (
                read_f16_le(data, o + 8),
                read_f16_le(data, o + 10),
                read_f16_le(data, o + 12),
            );
            let len = (nx * nx + ny * ny + nz * nz).sqrt();
            if len > 1e-4 && nx.is_finite() && ny.is_finite() && nz.is_finite() {
                [nx / len, ny / len, nz / len]
            } else {
                [0.0, 1.0, 0.0]
            }
        } else {
            [0.0, 1.0, 0.0]
        };
        normals.push(n);
    }

    let tris = strip_to_tris(&indices);
    if tris.is_empty() {
        return None;
    }
    let need = tris
        .iter()
        .flat_map(|t| t.iter())
        .copied()
        .max()
        .unwrap_or(0) as usize
        + 1;
    if need > positions.len() {
        return None;
    }
    Some((positions, normals, tris))
}

// ---------------------------------------------------------------------------
//   Terrain texture (vz_lrterrain DXT1 atlas)
// ---------------------------------------------------------------------------

/// Find and decode the shared `vz_lrterrain` DXT1 atlas. The texture container
/// is the TOC entry with `u3 < 10` carrying INFO + NAME + DXT1 chunks
/// (docs §13.4.2). Returns `None` if not found / not parseable.
fn extract_terrain_texture(data: &[u8]) -> Option<TextureData> {
    use crate::texsize::{dxt_format, dxt_mip_count};

    for ucfx_off in find_all(data, b"UCFX") {
        if ucfx_off + 20 > data.len() {
            continue;
        }
        let u0 = read_u32_le(data, ucfx_off + 4) as usize;
        let u3 = read_u32_le(data, ucfx_off + 16) as usize;
        // Texture container: small chunk count (u3=3: INFO/NAME/DXT1), not a mesh tile.
        if u3 == 0 || u3 >= 10 {
            continue;
        }
        if ucfx_off + 20 + u3 * CHUNK_HDR > data.len() {
            continue;
        }
        let data_base = ucfx_off + u0;
        let mut info: Option<(usize, usize)> = None;
        let mut body: Option<(usize, usize)> = None;
        for i in 0..u3 {
            let cpos = ucfx_off + 20 + i * CHUNK_HDR;
            let tag = &data[cpos..cpos + 4];
            let coff = read_u32_le(data, cpos + 4) as usize;
            let csz = read_u32_le(data, cpos + 8) as usize;
            if coff == CONTAINER_SENTINEL as usize {
                continue;
            }
            let abs = data_base + coff;
            if abs + csz > data.len() {
                continue;
            }
            match tag {
                b"INFO" if info.is_none() => info = Some((abs, csz)),
                // Pixel data chunk: DXT1 (terrain) or a generic BODY leaf.
                b"DXT1" | b"BODY" if body.is_none() => body = Some((abs, csz)),
                _ => {}
            }
        }
        let (Some((is, isz)), Some((bs, bsz))) = (info, body) else {
            continue;
        };
        if isz < 18 {
            continue;
        }
        let info_b = &data[is..is + isz];
        let width = read_u16_le(info_b, 0) as u32;
        let height = read_u16_le(info_b, 2) as u32;
        let declared_mips = read_u16_le(info_b, 6) as u32;
        let fourcc = &info_b[14..18];
        let format = match fourcc {
            b"DXT1" => crate::texture::TexFormat::Bc1,
            b"DXT5" => crate::texture::TexFormat::Bc3,
            _ => continue,
        };
        if width == 0 || height == 0 || width > 8192 || height > 8192 {
            continue;
        }
        let all_mips = data[bs..bs + bsz].to_vec();
        let (block_px, texel_pitch, _) = dxt_format(format.fourcc())?;
        let wb = (width as usize).div_ceil(block_px).max(1);
        let hb = (height as usize).div_ceil(block_px).max(1);
        let mip0_len = (wb * hb * texel_pitch).min(all_mips.len());
        let mip0 = all_mips[..mip0_len].to_vec();
        let mip_count = declared_mips
            .max(1)
            .min(dxt_mip_count(width as usize, height as usize) as u32);
        return Some(TextureData {
            width,
            height,
            format,
            mip0,
            all_mips,
            mip_count,
        });
    }
    None
}

// ---------------------------------------------------------------------------
//   Public entry
// ---------------------------------------------------------------------------

/// World X/Z center for cell `(row, col)` (placement formula, native game space).
fn tile_world_center(row: usize, col: usize) -> (f32, f32) {
    let cx = ORIGIN_M + col as f32 * TILE_SPAN_M;
    let cz = ORIGIN_M + row as f32 * TILE_SPAN_M;
    (cx, cz)
}

/// Load + merge the 20x20 low-resolution terrain grid into one world-space mesh.
///
/// Ports `terrain_extractor.py`: decode every UCFX tile (flat STRM/IBUF), map
/// each grid cell to a tile via `LowResTerrainObject.mesh_hash -> TOC.hash1 ->
/// iter index`, and offset each tile's local vertices to its placement center.
/// All coordinates are native game space (LH, +Y up); no flips are applied.
pub fn load_terrain(
    low_res_block: &[u8],
    layers_static_block: &[u8],
) -> Result<TerrainMesh, String> {
    // 1) Decode every UCFX tile in file (iteration) order.
    let containers = iter_ucfx_containers(low_res_block);
    let mut tiles: Vec<(Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[u32; 3]>)> = Vec::new();
    for c in &containers {
        for rows in geom_child_row_slices(&c.chunks) {
            if let Some(sub) = parse_prmg_body(&rows) {
                if let Some(tile) = decode_tile(low_res_block, c.data_base, &sub) {
                    tiles.push(tile);
                }
                break; // one mesh group per tile
            }
        }
    }
    let tiles_decoded = tiles.len();

    // 2) TOC: hash1 -> iter index.
    let (hash_to_idx, toc_entry_count) = read_low_res_terrain_toc(low_res_block);

    // 3) LowResTerrainObject records: cell (row,col) -> mesh_hash.
    let records = read_lrterrain_object_records(layers_static_block);

    let texture = extract_terrain_texture(low_res_block);

    if tiles_decoded != GRID * GRID {
        return Err(format!(
            "decoded {tiles_decoded} tiles, expected {} (toc_entry_count={toc_entry_count}, \
             containers={}, records={})",
            GRID * GRID,
            containers.len(),
            records.len(),
        ));
    }
    if records.len() != GRID * GRID {
        return Err(format!(
            "LowResTerrainObject records = {}, expected {} (toc_entry_count={toc_entry_count}, \
             tiles_decoded={tiles_decoded})",
            records.len(),
            GRID * GRID,
        ));
    }
    if hash_to_idx.is_empty() {
        return Err("low_res_terrain TOC produced no hash1 -> index map".into());
    }

    // 4) Grid assignment: cell i -> mesh_hash -> iter index. Unmatched cells
    //    fall back to a unique unused iter index (mirrors the Python fallback).
    let mut grid_idx: Vec<Option<usize>> = vec![None; GRID * GRID];
    let mut used = std::collections::HashSet::new();
    for (i, &mesh_hash) in records.iter().enumerate() {
        if let Some(&idx) = hash_to_idx.get(&mesh_hash) {
            if idx < tiles_decoded {
                grid_idx[i] = Some(idx);
                used.insert(idx);
            }
        }
    }
    let unmatched: Vec<usize> = (0..GRID * GRID)
        .filter(|&i| grid_idx[i].is_none())
        .collect();
    if !unmatched.is_empty() {
        let spare: Vec<usize> = (0..tiles_decoded).filter(|i| !used.contains(i)).collect();
        if unmatched.len() == spare.len() {
            for (&cell, &idx) in unmatched.iter().zip(spare.iter()) {
                grid_idx[cell] = Some(idx);
                used.insert(idx);
            }
        }
    }

    // 5) Merge: offset each cell's tile to its world placement center. Tiles are only translated,
    //    so per-vertex normals pass through unrotated. Record each tile's index range so the renderer
    //    can hide a low-res tile when its hi-res terrainmesh counterpart is resident (LOD swap).
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut tile_draws: Vec<(usize, u32, u32)> = Vec::new();
    let mut tiles_placed = 0usize;
    for row in 0..GRID {
        for col in 0..GRID {
            let cell = row * GRID + col;
            let Some(idx) = grid_idx[cell] else { continue };
            let (verts, tnorms, tris) = &tiles[idx];
            let (cx, cz) = tile_world_center(row, col);
            let base = positions.len() as u32;
            let idx_start = indices.len() as u32;
            for (p, n) in verts.iter().zip(tnorms.iter()) {
                positions.push([p[0] + cx, p[1], p[2] + cz]);
                normals.push(*n);
            }
            for t in tris {
                indices.push(base + t[0]);
                indices.push(base + t[1]);
                indices.push(base + t[2]);
            }
            tile_draws.push((cell, idx_start, indices.len() as u32 - idx_start));
            tiles_placed += 1;
        }
    }

    Ok(TerrainMesh {
        positions,
        normals,
        indices,
        tile_draws,
        tiles_placed,
        tiles_decoded,
        toc_entry_count,
        texture,
    })
}

/// Every tile's material: the one `MTRL` record of each tile container, in the order
/// [`load_terrain`] decodes the tiles (file order, not grid order). A tile whose `MTRL` does not
/// parse, or holds another count of records than one, is an error.
pub fn tile_materials(low_res_block: &[u8]) -> Result<Vec<crate::texture::MtrlMaterial>, String> {
    let mut out = Vec::new();
    for c in &iter_ucfx_containers(low_res_block) {
        if !geom_child_row_slices(&c.chunks).iter().any(|rows| parse_prmg_body(rows).is_some()) {
            continue; // not a mesh tile (load_terrain's per-tile gate)
        }
        let tile = out.len();
        let mut materials = crate::texture::parse_mtrl(&low_res_block[c.ucfx_off..], crate::texture::MtrlSource::LowResTerrain)
            .map_err(|e| format!("low-res terrain tile {tile}: MTRL: {e}"))?;
        if materials.len() != 1 {
            return Err(format!("low-res terrain tile {tile}: {} materials, expected 1", materials.len()));
        }
        out.extend(materials.pop());
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
//   Stage-1 RCA probe: per-tile MTRL materials + the @12 per-vertex scalar
// ---------------------------------------------------------------------------

/// Per-tile RCA facts, in the SAME iteration order as [`load_terrain`]'s tiles.
pub struct TileProbe {
    /// MTRL texture-asset hashes referenced by this tile (empty if no MTRL parsed).
    pub materials: Vec<u32>,
    /// Vertex count decoded for the tile.
    pub verts: usize,
    /// Byte stride of the tile's vertex buffer (expected 16).
    pub stride: usize,
    /// The per-vertex f16 scalar at byte offset 12: (min, max, mean).
    pub w12: (f32, f32, f32),
    /// Count of this tile's vertices whose @12 value lies in [0,1].
    pub w12_in01: usize,
    /// The two constant lanes @6 and @14 were 1.0 for every vertex of the tile.
    pub lane6_all_one: bool,
    pub lane14_all_one: bool,
    /// Count of vertices where the vec3 (f16@8, f16@10, f16@12) has |length-1| < 0.03,
    /// i.e. the @8-13 lanes read as a unit NORMAL rather than uv+scalar.
    pub unit_normal_verts: usize,
}

/// Headless RCA over the low_res terrain block (Stage 1 of the splat/LOD spec):
/// for every decoded tile, parse its `MTRL` chunk (reusing the verified
/// [`crate::texture::parse_mtrl`]) and characterise the `@12` per-vertex f16
/// scalar. Produces the numbers the shader stages are gated on — it does NOT
/// build a mesh and applies no coordinate transforms. A tile whose `MTRL` does not parse is an
/// error.
pub fn probe_terrain(low_res_block: &[u8]) -> Result<Vec<TileProbe>, crate::texture::MtrlError> {
    let containers = iter_ucfx_containers(low_res_block);
    let mut out = Vec::new();
    for c in &containers {
        let Some(sub) = geom_child_row_slices(&c.chunks)
            .iter()
            .find_map(|rows| parse_prmg_body(rows))
        else {
            continue; // not a mesh tile (matches load_terrain's per-tile gate)
        };
        // MTRL: reuse the verified packed-record parser on this container's slice
        // (offsets in parse_mtrl are resolved relative to the UCFX magic).
        let materials: Vec<u32> = crate::texture::parse_mtrl(
            &low_res_block[c.ucfx_off..],
            crate::texture::MtrlSource::LowResTerrain,
        )?
        .into_iter()
        .flat_map(|m| m.textures)
        .collect();

        // Walk the vertex buffer to characterise the @12 scalar + the two 1.0 lanes.
        let vb_abs = c.data_base + sub.vb_off;
        let ib_abs = c.data_base + sub.ib_off;
        if vb_abs + sub.vb_len > low_res_block.len() || ib_abs + sub.ib_len > low_res_block.len() {
            continue;
        }
        let n_idx = sub.ib_len / 2;
        let mut max_idx = 0usize;
        for k in 0..n_idx {
            let idx = read_u16_le(low_res_block, ib_abs + k * 2);
            if idx != 0xFFFF {
                max_idx = max_idx.max(idx as usize);
            }
        }
        let n_verts = max_idx + 1;
        if n_verts == 0 || sub.vb_len % n_verts != 0 {
            continue;
        }
        let stride = sub.vb_len / n_verts;
        if stride < 16 {
            continue;
        }
        let (mut wmin, mut wmax, mut wsum) = (f32::INFINITY, f32::NEG_INFINITY, 0.0f32);
        let mut in01 = 0usize;
        let (mut lane6, mut lane14) = (true, true);
        let mut unit_normal = 0usize;
        for v in 0..n_verts {
            let o = vb_abs + v * stride;
            let w = read_f16_le(low_res_block, o + 12);
            if w.is_finite() {
                wmin = wmin.min(w);
                wmax = wmax.max(w);
                wsum += w;
                if (0.0..=1.0).contains(&w) {
                    in01 += 1;
                }
            }
            if (read_f16_le(low_res_block, o + 6) - 1.0).abs() > 1e-3 {
                lane6 = false;
            }
            if (read_f16_le(low_res_block, o + 14) - 1.0).abs() > 1e-3 {
                lane14 = false;
            }
            // Test the @8-13 lanes as a unit normal vec3.
            let nx = read_f16_le(low_res_block, o + 8);
            let ny = read_f16_le(low_res_block, o + 10);
            let nz = w;
            let len = (nx * nx + ny * ny + nz * nz).sqrt();
            if (len - 1.0).abs() < 0.03 {
                unit_normal += 1;
            }
        }
        out.push(TileProbe {
            materials,
            verts: n_verts,
            stride,
            w12: (wmin, wmax, wsum / n_verts.max(1) as f32),
            w12_in01: in01,
            lane6_all_one: lane6,
            lane14_all_one: lane14,
            unit_normal_verts: unit_normal,
        });
    }
    Ok(out)
}

/// A low-res terrain tile's bounding sphere `(centre, radius)`, tile-local metres: its single `BNDS`
/// (a direct child of a top-level `GEOM`, 40 bytes: centre xyz, radius, box min xyz, box max xyz), as
/// the tile loader `FUN_004A8690` reads it and the tile's render node (`FUN_004A8A00`) copies it.
pub fn lowres_tile_sphere(container: &[u8]) -> Result<([f32; 3], f32), String> {
    let tree = crate::ucfx::parse_ucfx_tree(container)?;
    let mut found = Vec::new();
    for g in tree.iter().filter(|n| &n.tag == b"GEOM") {
        for c in g.children.iter().filter(|c| &c.tag == b"BNDS") {
            found.push(c.body.as_deref().ok_or("a BNDS row has no body")?);
        }
    }
    let [b] = found.as_slice() else {
        return Err(format!("{} BNDS under the top-level GEOMs, expected 1", found.len()));
    };
    if b.len() != 40 {
        return Err(format!("BNDS is {} bytes, expected 40", b.len()));
    }
    let f = |i: usize| f32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]);
    Ok(([f(0), f(1), f(2)], f(3)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_matches_d3d9_winding() {
        // Even i -> (a,b,c); odd i -> (a,c,b); sentinel/degenerate skipped.
        let idx = [0u16, 1, 2, 3, 65535, 4, 5, 6];
        let tris = strip_to_tris(&idx);
        // (0,1,2) even, (1,3->2 has 65535 next? no) let's assert the first two.
        assert_eq!(tris[0], [0, 1, 2]);
        assert_eq!(tris[1], [1, 3, 2]); // odd index -> swapped
                                        // Triplets touching 65535 are dropped.
        assert!(tris.iter().all(|t| !t.contains(&65535)));
    }

    #[test]
    fn tile_center_formula() {
        assert_eq!(tile_world_center(0, 0), (-3800.0, -3800.0));
        assert_eq!(tile_world_center(19, 19), (3800.0, 3800.0));
        assert_eq!(tile_world_center(1, 2), (-3000.0, -3400.0));
    }

    #[test]
    fn terrain_vertex_layout_from_captured_bytes() {
        // A real captured 16-byte terrain vertex (tile 1, v0; MERCS2_TERRAIN_DBG). RCA-corrected
        // layout: pos.xyz f16 @0-5, w=1.0 @6, NORMAL.xyz f16 @8-13, 1.0 @14. (The spec's
        // "uv @8-11, scalar @12" is wrong: @8-13 is a unit normal; @12 is normal.z, not a weight.)
        let v: [u8; 16] = [
            0x80, 0x58, 0xa4, 0x4d, 0x40, 0xda, 0x00, 0x3c, 0x7c, 0x33, 0xc4, 0x3b, 0xb2, 0x2a,
            0x00, 0x3c,
        ];
        // Position decodes finite (x = 144.0, z = -200.0 for this vertex).
        assert!((read_f16_le(&v, 0) - 144.0).abs() < 0.5);
        assert!(read_f16_le(&v, 2).is_finite());
        assert!((read_f16_le(&v, 4) - (-200.0)).abs() < 0.5);
        // The two constant lanes @6 and @14 are exactly 1.0.
        assert_eq!(read_f16_le(&v, 6), 1.0);
        assert_eq!(read_f16_le(&v, 14), 1.0);
        // @8/@10/@12 form a UNIT normal — the decisive RCA finding.
        let nx = read_f16_le(&v, 8);
        let ny = read_f16_le(&v, 10);
        let nz = read_f16_le(&v, 12);
        let len = (nx * nx + ny * ny + nz * nz).sqrt();
        assert!((len - 1.0).abs() < 0.03, "@8-13 not unit-length: len={len}");
        // @12 (= normal.z) is a signed component, NOT a [0,1] blend weight.
        assert!((-1.0..=1.0).contains(&nz));
    }

    #[test]
    fn f16_decode_known_values() {
        // 0x3C00 = 1.0, 0x4000 = 2.0, 0xC000 = -2.0, 0x0000 = 0.0.
        let b = [0x00u8, 0x3C, 0x00, 0x40, 0x00, 0xC0, 0x00, 0x00];
        assert_eq!(read_f16_le(&b, 0), 1.0);
        assert_eq!(read_f16_le(&b, 2), 2.0);
        assert_eq!(read_f16_le(&b, 4), -2.0);
        assert_eq!(read_f16_le(&b, 6), 0.0);
    }

    #[test]
    fn planar_uv_projection_matches_python() {
        // Python: v = 1 - (z + 4000) / 8000 (D3D9 V-flip). At world (x=-4000, z=-4000):
        // u = 0.0, v = 1.0 (image top = south). At (x=+4000, z=+4000): u=1.0, v=0.0.
        let (u, v) = planar_world_xz_to_uv(-4000.0, -4000.0);
        assert!((u - 0.0).abs() < 1e-4 && (v - 1.0).abs() < 1e-4);
        let (u, v) = planar_world_xz_to_uv(4000.0, 4000.0);
        assert!((u - 1.0).abs() < 1e-4 && (v - 0.0).abs() < 1e-4);
        let (u, v) = planar_world_xz_to_uv(0.0, 0.0);
        assert!((u - 0.5).abs() < 1e-4 && (v - 0.5).abs() < 1e-4);
        // Out-of-range clamps.
        let (u, v) = planar_world_xz_to_uv(-5000.0, 5000.0);
        assert_eq!((u, v), (0.0, 0.0));
    }
}

// ===========================================================================
//   High-level tile-merge port of `tools/terrain_extractor.py`
//   (appended — do NOT modify pre-existing pub items above.)
// ===========================================================================
//
// Ports the merge half of `terrain_extractor.py::extract_merged_terrain` into
// an in-memory struct. OBJ/GLB export code, the aux-texture manifest walk, and
// the seam-matching jigsaw solver are NOT ported (see module-level docs +
// task brief). Callers wanting placement metadata drive the existing
// `load_terrain(low, layers_static)` entry; this entry is the single-blob
// fallback (cell := iteration index, row-major).

/// World-XZ full-continent span used by the planar UV projection into the
/// shared `vz_lrterrain` atlas. Verified from `layers_static` placements: tile
/// centers −3800..+3800 in 400 m steps, tile-local extent ±200 m → world spans
/// [−4000, 4000] on both X and Z (8000 m square).
pub const TERRAIN_WORLD_MIN_M: f32 = -4000.0;
pub const TERRAIN_WORLD_SPAN_M: f32 = 8000.0;
/// The master `vz_lrterrain` atlas is authored with image row 0 = game south,
/// image row 2047 = game north; glTF UV convention is v=0 at image bottom, so
/// v must be flipped for the planar projection. See `terrain_extractor.py`
/// `_TEXTURE_V_FLIP` (verified by placement-density correlation).
pub const TERRAIN_UV_V_FLIP: bool = true;
/// Tile-local half-span (m). Ocean placeholders are single-quad tiles ≤±200 m.
const TILE_LOCAL_HALF_SPAN_M: f32 = 200.0;

/// Axis-aligned bounds in native game space (LH, +Y up).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldBounds {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl WorldBounds {
    pub fn empty() -> Self {
        Self {
            min: [f32::INFINITY; 3],
            max: [f32::NEG_INFINITY; 3],
        }
    }
    pub fn extend(&mut self, p: [f32; 3]) {
        for i in 0..3 {
            if p[i] < self.min[i] {
                self.min[i] = p[i];
            }
            if p[i] > self.max[i] {
                self.max[i] = p[i];
            }
        }
    }
}

/// UV extents over the master `vz_lrterrain` atlas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UvBounds {
    pub min_u: f32,
    pub max_u: f32,
    pub min_v: f32,
    pub max_v: f32,
}

/// Source of the (row,col) -> tile-iter-index mapping in a merged terrain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridSource {
    /// Recovered from `LowResTerrainObject.mesh_hash` -> TOC hash1 -> iter idx.
    MetadataLookup,
    /// No `layers_static` supplied — cell := tile-iter-index (row-major).
    /// Placement is only correct if the block's iteration order happens to
    /// match `lrterrain_rXX_cYY` naming (retail: 397/400 differ; useful only
    /// for diagnostics or heightfield-shape work).
    IterationFallback,
}

/// One cell of the 20x20 placement grid in a [`MergedTerrain`].
#[derive(Debug, Clone)]
pub struct TerrainCell {
    /// `row * 20 + col`.
    pub cell: usize,
    pub row: usize,
    pub col: usize,
    /// Iteration index of the tile that fills this cell (see
    /// `iter_ucfx_containers` order).
    pub tile_iter_index: usize,
    /// Half-open range within [`MergedTerrain::indices`] for this cell's tris.
    pub index_start: u32,
    pub index_count: u32,
    /// Half-open range within [`MergedTerrain::positions`] for this cell's verts.
    pub vertex_start: u32,
    pub vertex_count: u32,
    /// MTRL texture-asset hashes for this tile (usually 1: `vz_lrterrain`).
    /// Empty if MTRL parsing yielded nothing.
    pub material_hashes: Vec<u32>,
    /// World-space tile center (X, Z; Y is baked into the vertices).
    pub center_x: f32,
    pub center_z: f32,
    /// Per-tile height extents (game Y).
    pub min_y: f32,
    pub max_y: f32,
    /// True for the flat single-quad ocean placeholders (≤8 verts, Δy < 1 m).
    pub is_ocean: bool,
}

/// The 400-tile merge, stitched into a single indexed textured world mesh.
///
/// Vertices and normals are in native game space (LH, +Y up); nothing is
/// flipped. UVs project world XZ into the shared `vz_lrterrain` atlas per
/// [`planar_world_xz_to_uv`]. `cells[cell]` is `None` where no tile was
/// placed (mismatched metadata or too few tiles decoded).
#[derive(Debug, Clone)]
pub struct MergedTerrain {
    /// Merged world-space vertex positions.
    pub positions: Vec<[f32; 3]>,
    /// Per-vertex unit normals (decoded from the tile VB; passthrough on
    /// assembly since tiles are only translated).
    pub normals: Vec<[f32; 3]>,
    /// Planar UVs synthesized from world XZ (source stream has no UVs).
    pub uvs: Vec<[f32; 2]>,
    /// Triangle-list indices into `positions`.
    pub indices: Vec<u32>,
    /// Per-cell placement records, indexed by `row * 20 + col`.
    pub cells: Vec<Option<TerrainCell>>,
    /// AABB over `positions`.
    pub world_bounds: WorldBounds,
    /// AABB over `uvs`.
    pub uv_bounds: UvBounds,
    /// Iteration indices of tiles classified as ocean placeholders.
    pub ocean_tile_iter_indices: Vec<usize>,
    /// Shared `vz_lrterrain` DXT1 atlas when the texture container parses.
    pub texture: Option<TextureData>,
    /// Placed cell count (expect 400 on a good pairing).
    pub tiles_placed: usize,
    /// Decoded tile count (expect 400 for the retail low_res block).
    pub tiles_decoded: usize,
    /// UCFX containers seen in the block (mesh tiles + dummies, before filter).
    pub containers_seen: usize,
    /// TOC `n_entries` read from `block[0]` (expect 401 for retail).
    pub toc_entry_count: u32,
    /// How the (row, col) -> tile mapping was resolved.
    pub grid_source: GridSource,
}

/// Planar world-XZ -> `vz_lrterrain` UV projection with the D3D9 V-flip.
/// Clamped to `[0, 1]`. Port of `terrain_extractor.py::_world_xz_to_uv`.
pub fn planar_world_xz_to_uv(x: f32, z: f32) -> (f32, f32) {
    let mut u = (x - TERRAIN_WORLD_MIN_M) / TERRAIN_WORLD_SPAN_M;
    let mut v = (z - TERRAIN_WORLD_MIN_M) / TERRAIN_WORLD_SPAN_M;
    if TERRAIN_UV_V_FLIP {
        v = 1.0 - v;
    }
    if u < 0.0 {
        u = 0.0;
    } else if u > 1.0 {
        u = 1.0;
    }
    if v < 0.0 {
        v = 0.0;
    } else if v > 1.0 {
        v = 1.0;
    }
    (u, v)
}

/// Classify a decoded tile as a flat "ocean" placeholder — mirrors
/// `terrain_extractor.py::extract_merged_terrain` (≤8 verts, |Δy| < 1 m).
fn is_ocean_tile(verts: &[[f32; 3]]) -> bool {
    if verts.len() > 8 || verts.is_empty() {
        return verts.is_empty();
    }
    let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
    for v in verts {
        if v[1] < lo {
            lo = v[1];
        }
        if v[1] > hi {
            hi = v[1];
        }
    }
    (hi - lo) < 1.0
}

/// Top-level in-memory merge of the `low_res_terrain_P000_Q3` block.
///
/// Reuses [`iter_ucfx_containers`] / [`geom_child_row_slices`] /
/// [`parse_prmg_body`] / [`decode_tile`] / [`extract_terrain_texture`] plus
/// [`crate::texture::parse_mtrl`], then stitches every decoded tile into one
/// indexed mesh with synthesized planar UVs, per-cell material hashes, world
/// bounds, and ocean-tile classification.
///
/// This entry does **not** consume `layers_static` and does **not** run the
/// seam-matching jigsaw solver (parked, see task brief). Cell placement is
/// `cell := tile_iter_index` (row-major). For metadata-driven placement, use
/// the existing [`load_terrain`] entry with a `layers_static` block.
///
/// Fails when zero tiles decode. A partial decode (< 400) is still returned
/// with `tiles_placed < 400` and `cells[cell] == None` for unpopulated cells.
pub fn merge_tiles(block: &[u8]) -> Result<MergedTerrain, String> {
    let containers = iter_ucfx_containers(block);
    let containers_seen = containers.len();

    struct DecodedTile {
        positions: Vec<[f32; 3]>,
        normals: Vec<[f32; 3]>,
        tris: Vec<[u32; 3]>,
        materials: Vec<u32>,
        is_ocean: bool,
        min_y: f32,
        max_y: f32,
    }

    let mut tiles: Vec<DecodedTile> = Vec::new();
    for c in &containers {
        for rows in geom_child_row_slices(&c.chunks) {
            let Some(sub) = parse_prmg_body(&rows) else { continue };
            let Some((positions, normals, tris)) = decode_tile(block, c.data_base, &sub) else {
                break;
            };
            // MTRL is resolved relative to the UCFX magic (parse_mtrl uses UcfxView),
            // so pass this container's slice — matches probe_terrain.
            let materials: Vec<u32> = crate::texture::parse_mtrl(
                &block[c.ucfx_off..],
                crate::texture::MtrlSource::LowResTerrain,
            )
            .map_err(|e| format!("tile container at {:#x}: {e}", c.ucfx_off))?
            .into_iter()
            .flat_map(|m| m.textures)
            .collect();
            let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
            for p in &positions {
                if p[1] < lo {
                    lo = p[1];
                }
                if p[1] > hi {
                    hi = p[1];
                }
            }
            let is_ocean = is_ocean_tile(&positions);
            tiles.push(DecodedTile {
                positions,
                normals,
                tris,
                materials,
                is_ocean,
                min_y: lo,
                max_y: hi,
            });
            break;
        }
    }
    let tiles_decoded = tiles.len();
    if tiles_decoded == 0 {
        return Err(format!(
            "merge_tiles: no drawable UCFX tile decoded from block \
             (containers_seen={containers_seen}, block_len={})",
            block.len()
        ));
    }

    let (_hash_to_idx, toc_entry_count) = read_low_res_terrain_toc(block);
    let texture = extract_terrain_texture(block);

    let ocean_tile_iter_indices: Vec<usize> = tiles
        .iter()
        .enumerate()
        .filter_map(|(i, t)| if t.is_ocean { Some(i) } else { None })
        .collect();

    // Cell placement (fallback: cell := iter idx, row-major). Only the first
    // GRID*GRID tiles participate; any trailing tiles are ignored.
    let cell_count = GRID * GRID;
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut cells: Vec<Option<TerrainCell>> = vec![None; cell_count];
    let mut world_bounds = WorldBounds::empty();
    let mut uv_min_u = f32::INFINITY;
    let mut uv_max_u = f32::NEG_INFINITY;
    let mut uv_min_v = f32::INFINITY;
    let mut uv_max_v = f32::NEG_INFINITY;
    let mut tiles_placed = 0usize;

    let placeable = tiles.len().min(cell_count);
    for tile_iter_index in 0..placeable {
        let tile = &tiles[tile_iter_index];
        let row = tile_iter_index / GRID;
        let col = tile_iter_index % GRID;
        let cell = row * GRID + col;
        let (cx, cz) = tile_world_center(row, col);

        let base = positions.len() as u32;
        let idx_start = indices.len() as u32;
        for (p, n) in tile.positions.iter().zip(tile.normals.iter()) {
            let world = [p[0] + cx, p[1], p[2] + cz];
            let (u, v) = planar_world_xz_to_uv(world[0], world[2]);
            positions.push(world);
            normals.push(*n);
            uvs.push([u, v]);
            world_bounds.extend(world);
            if u < uv_min_u {
                uv_min_u = u;
            }
            if u > uv_max_u {
                uv_max_u = u;
            }
            if v < uv_min_v {
                uv_min_v = v;
            }
            if v > uv_max_v {
                uv_max_v = v;
            }
        }
        for t in &tile.tris {
            indices.push(base + t[0]);
            indices.push(base + t[1]);
            indices.push(base + t[2]);
        }
        let vertex_count = tile.positions.len() as u32;
        let index_count = (indices.len() as u32) - idx_start;
        cells[cell] = Some(TerrainCell {
            cell,
            row,
            col,
            tile_iter_index,
            index_start: idx_start,
            index_count,
            vertex_start: base,
            vertex_count,
            material_hashes: tile.materials.clone(),
            center_x: cx,
            center_z: cz,
            min_y: tile.min_y,
            max_y: tile.max_y,
            is_ocean: tile.is_ocean,
        });
        tiles_placed += 1;
    }

    if positions.is_empty() {
        world_bounds = WorldBounds {
            min: [0.0; 3],
            max: [0.0; 3],
        };
        uv_min_u = 0.0;
        uv_max_u = 0.0;
        uv_min_v = 0.0;
        uv_max_v = 0.0;
    }

    // Silence dead-code lint for the exported constant — the ocean cutoff is
    // documented in `TILE_LOCAL_HALF_SPAN_M` and used by callers reasoning
    // about placement radius; keep the reference resolved.
    let _ = TILE_LOCAL_HALF_SPAN_M;

    Ok(MergedTerrain {
        positions,
        normals,
        uvs,
        indices,
        cells,
        world_bounds,
        uv_bounds: UvBounds {
            min_u: uv_min_u,
            max_u: uv_max_u,
            min_v: uv_min_v,
            max_v: uv_max_v,
        },
        ocean_tile_iter_indices,
        texture,
        tiles_placed,
        tiles_decoded,
        containers_seen,
        toc_entry_count,
        grid_source: GridSource::IterationFallback,
    })
}
