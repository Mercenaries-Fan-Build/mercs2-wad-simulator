//! Author NEW `SceneObject` world placements into a decompressed placement block
//! (`layers_static` block 29, or a `vz_state` overlay) WITHOUT disturbing any
//! existing entity. Emits one fresh UCFX sub-block carrying `Name` + `ModelName`
//! + `Transform` COMPs (plus the shared `enum`/`schm`/`flgt`/`flgs` scaffolding)
//! for N new entities, and appends it to the block's entry table so the engine
//! enumerates it. Every original sub-block is preserved byte-for-byte.
//!
//! A layer sub-block is a FLAT UCFX container the way `ucfx::walk_decompressed_block`
//! parses it: `[20-byte UCFX header][16 descriptors ×20][data area][8-byte CSUM]`.
//! `header[4]` = `data_area_off` (= **340**: 20-byte header + 16×20 descriptors);
//! every descriptor's `coff` is RELATIVE to that. The 16 descriptors are, in order:
//! `CHDR`, `enum`, then 3 × (`COMP` marker + `info` + `schm` + `data`), then `flgt`,
//! `flgs`. A `COMP` marker row has `coff == 0xFFFFFFFF` (a container, no body).
//!
//! We CLONE the descriptor scaffolding and the shared bodies (`CHDR`, `enum`, each
//! COMP's `info`/`schm`, `flgt`) VERBATIM from a template sub-block that already has
//! exactly `Name`/`ModelName`/`Transform`, and rebuild only the four per-entity
//! bodies:
//!   - `Name`      `data`: `[u32 key][ascii "<name> 0x<key>"\0][0 flag]`        (variable)
//!   - `ModelName` `data`: `[u32 key][u32 model_hash]`                          (8 B)
//!   - `Transform` `data`: `[u32 key][f32 x,y,z][u32 pad][f32 qx,qy,qz,qw][6 B]` (42 B)
//!   - `flgs`            : `[u32 count=N][N × {u32 key, 32-B per-entity state}]` (keyed)
//!
//! `flgt` is a single 4-byte constant hash — NOT keyed — and is copied verbatim.
//! Because we keep all 16 descriptor rows, `data_area_off` stays 340; we repack the
//! data area contiguously (no alignment — retail packs tight, e.g. a 1353-byte
//! odd-length `Name` body butts straight against the next), recompute every leaf's
//! `coff`/`size`, and recompute the trailing CSUM. The container therefore passes
//! `ucfx::walk_decompressed_block` by construction, and the flgs `count` + the three
//! `data` sizes all agree on N. See `docs/placement_data_format.md`.

use crate::crc32::crc32_mercs2;
use crate::ucfx::parse_block_entry_table;

const HDR: usize = 20;

fn rd_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// A new entity to place: its (unique) entity key, the model asset hash it renders
/// as, its world transform (pos + quat, native game space), and its gameplay name.
#[derive(Debug, Clone)]
pub struct NewEntity {
    pub key: u32,
    pub model_hash: u32,
    pub pos: [f32; 3],
    pub quat: [f32; 4],
    pub name: String,
}

/// Build a `Transform` 42-byte record for one entity.
fn transform_record(key: u32, pos: [f32; 3], quat: [f32; 4]) -> Vec<u8> {
    transform_record_tail(key, pos, quat, [0u8; 6])
}

/// [`transform_record`] with its 6-byte tail given.
fn transform_record_tail(key: u32, pos: [f32; 3], quat: [f32; 4], tail: [u8; 6]) -> Vec<u8> {
    let mut r = transform_head(key, pos, quat);
    r.extend_from_slice(&tail);
    r
}

fn transform_head(key: u32, pos: [f32; 3], quat: [f32; 4]) -> Vec<u8> {
    let mut r = Vec::with_capacity(42);
    r.extend_from_slice(&key.to_le_bytes());
    for v in pos {
        r.extend_from_slice(&v.to_le_bytes());
    }
    r.extend_from_slice(&[0u8; 4]); // pad
    for v in quat {
        r.extend_from_slice(&v.to_le_bytes());
    }
    debug_assert_eq!(r.len(), 36);
    r
}

/// The text a placed entity's `Name` record holds: `"<name> 0x<key>"`, the key as 8 lowercase hex
/// digits, the form of retail's placed names.
pub fn stored_name(name: &str, key: u32) -> String {
    format!("{name} 0x{key:08x}")
}

/// `Name` COMP `data`: one `[u32 key][ascii "<name> 0x<key>"\0][0 flag]` record per
/// entity (mirrors the template's `key + cstring + \0 + \0` layout).
fn name_data(ents: &[NewEntity]) -> Vec<u8> {
    let mut v = Vec::new();
    for e in ents {
        v.extend_from_slice(&e.key.to_le_bytes());
        v.extend_from_slice(stored_name(&e.name, e.key).as_bytes());
        v.push(0); // string NUL
        v.push(0); // per-record flag (0 in retail Name COMPs)
    }
    v
}

/// `ModelName` COMP `data`: one `[u32 key][u32 model_hash]` record per entity.
fn modelname_data(ents: &[NewEntity]) -> Vec<u8> {
    let mut v = Vec::with_capacity(ents.len() * 8);
    for e in ents {
        v.extend_from_slice(&e.key.to_le_bytes());
        v.extend_from_slice(&e.model_hash.to_le_bytes());
    }
    v
}

/// `Transform` COMP `data`: one 42-byte record per entity.
fn transform_data(ents: &[NewEntity]) -> Vec<u8> {
    let mut v = Vec::with_capacity(ents.len() * 42);
    for e in ents {
        v.extend_from_slice(&transform_record(e.key, e.pos, e.quat));
    }
    v
}

/// `flgs` body: `[u32 count=N][N × {u32 key, 32-byte per-entity state}]`. The state
/// payload is cloned from the template (identical across every retail record: a
/// `0x00008000` marker, else zero), keeping the new entities' per-entity flags at
/// the same defaults the engine expects.
fn flgs_data(ents: &[NewEntity], payload: &[u8; 32]) -> Vec<u8> {
    let mut v = Vec::with_capacity(4 + ents.len() * 36);
    v.extend_from_slice(&(ents.len() as u32).to_le_bytes());
    for e in ents {
        v.extend_from_slice(&e.key.to_le_bytes());
        v.extend_from_slice(payload);
    }
    v
}

/// One parsed descriptor row from the template's flat table.
struct Desc {
    row: [u8; 20],
    tag: [u8; 4],
    u0: u32,
    size: u32,
}

/// Byte span (offset, len) of the block-entry container at table index `idx`.
pub fn nth_container_span(block: &[u8], idx: usize) -> Option<(usize, usize)> {
    nth_container(block, idx)
}

/// True if the UCFX container at `idx` carries a `Name` + `ModelName` + `Transform` COMP triple —
/// i.e. can serve as an `append_placements` template.
pub fn container_has_scaffolding(block: &[u8], idx: usize) -> bool {
    let Some((off, len)) = nth_container(block, idx) else { return false; };
    let Some(c) = block.get(off..off + len) else { return false; };
    if c.len() < HDR || &c[0..4] != b"UCFX" { return false; }
    let daf = rd_u32(c, 4) as usize;
    let ndesc = rd_u32(c, 16) as usize;
    if daf != HDR + ndesc * 20 || daf > c.len() { return false; }
    let mut current_comp: Option<String> = None;
    let mut have = (false, false, false);
    for k in 0..ndesc {
        let ro = HDR + k * 20;
        let u0 = rd_u32(c, ro + 4);
        let size = rd_u32(c, ro + 8) as usize;
        if u0 == 0xFFFF_FFFF { current_comp = None; continue; }
        let tag = &c[ro..ro + 4];
        let body_start = daf + u0 as usize;
        let body_end = body_start + size;
        if body_end > c.len() { return false; }
        let body = &c[body_start..body_end];
        if tag == b"info" {
            let n = body.iter().position(|&x| x == 0).unwrap_or(body.len());
            current_comp = Some(String::from_utf8_lossy(&body[..n]).into_owned());
        } else if tag == b"data" {
            match current_comp.as_deref() {
                Some("Name") => have.0 = true,
                Some("ModelName") => have.1 = true,
                Some("Transform") => have.2 = true,
                _ => {}
            }
        }
    }
    have == (true, true, true)
}

fn nth_container(block: &[u8], idx: usize) -> Option<(usize, usize)> {
    let (count, entries) = parse_block_entry_table(block);
    if idx >= count as usize {
        return None;
    }
    let mut off = 4 + count as usize * 16;
    for (i, e) in entries.iter().enumerate() {
        if i == idx {
            return Some((off, e.chunk_size as usize));
        }
        off += e.chunk_size as usize;
    }
    None
}

/// Rebuild a layer sub-block container from the scaffolding of `template`, carrying
/// exactly `ents` (see the module docs). Returns the new container bytes
/// (`UCFX` header … `CSUM`). The three data COMPs and `flgs` are regenerated; every
/// other descriptor body is byte-identical to the template.
fn build_layer_container(template: &[u8], ents: &[NewEntity]) -> Result<Vec<u8>, String> {
    if template.len() < HDR || &template[0..4] != b"UCFX" {
        return Err("template is not a UCFX container".into());
    }
    let daf = rd_u32(template, 4) as usize;
    let ndesc = rd_u32(template, 16) as usize;
    if daf != HDR + ndesc * 20 || daf > template.len() {
        return Err(format!(
            "template descriptor table inconsistent (data_area_off={daf}, ndesc={ndesc})"
        ));
    }

    let mut descs = Vec::with_capacity(ndesc);
    for k in 0..ndesc {
        let ro = HDR + k * 20;
        let mut row = [0u8; 20];
        row.copy_from_slice(&template[ro..ro + 20]);
        let mut tag = [0u8; 4];
        tag.copy_from_slice(&template[ro..ro + 4]);
        descs.push(Desc {
            row,
            tag,
            u0: rd_u32(template, ro + 4),
            size: rd_u32(template, ro + 8),
        });
    }

    // Leaf body slice (relative to the data area). None for container markers.
    let body = |u0: u32, size: u32| -> Option<&[u8]> {
        if u0 == 0xFFFF_FFFF {
            return None;
        }
        let s = daf + u0 as usize;
        template.get(s..s + size as usize)
    };

    // Clone the template's 32-byte per-entity flgs state payload (record = 4-byte
    // key + 32-byte payload, after the u32 count header). Zero if absent/short.
    let flgs_payload: [u8; 32] = {
        let mut p = [0u8; 32];
        if let Some(d) = descs.iter().find(|d| &d.tag == b"flgs") {
            if let Some(b) = body(d.u0, d.size) {
                if b.len() >= 4 + 36 {
                    p.copy_from_slice(&b[8..8 + 32]);
                }
            }
        }
        p
    };

    let mut have_comps = (false, false, false); // Name, ModelName, Transform seen
    let mut data_area: Vec<u8> = Vec::new();
    let mut new_rows: Vec<[u8; 20]> = Vec::with_capacity(ndesc);
    let mut current_comp: Option<String> = None;

    for d in &descs {
        let mut row = d.row;
        if d.u0 == 0xFFFF_FFFF {
            // COMP container marker — copy verbatim; its `info` child sets the type.
            current_comp = None;
            new_rows.push(row);
            continue;
        }
        let verbatim = || {
            body(d.u0, d.size)
                .map(|b| b.to_vec())
                .ok_or_else(|| format!("template leaf {:?} body out of bounds", d.tag))
        };
        let new_body: Vec<u8> = match &d.tag {
            b"data" => match current_comp.as_deref() {
                Some("Name") => {
                    have_comps.0 = true;
                    name_data(ents)
                }
                Some("ModelName") => {
                    have_comps.1 = true;
                    modelname_data(ents)
                }
                Some("Transform") => {
                    have_comps.2 = true;
                    transform_data(ents)
                }
                // Any other keyed COMP the template might carry: keep it verbatim
                // (its keys stay the template's; this writer only authors the three).
                _ => verbatim()?,
            },
            b"flgs" => flgs_data(ents, &flgs_payload),
            b"info" => {
                let mut b = verbatim()?;
                let n = b.iter().position(|&x| x == 0).unwrap_or(b.len());
                if n > 0 {
                    let name = String::from_utf8_lossy(&b[..n]).into_owned();
                    // The engine sizes entity REGISTRATION off this COMP's `info`
                    // record-count (the 3rd u32 after the name's NUL, at n+1+8), NOT the
                    // data-body size. For every COMP whose `data` we regenerate it must
                    // equal N, or the engine registers only the template's count of
                    // entities and the regenerated `flgs` then walks past the last
                    // registered key -> FUN_00649c00 miss -> NULL -> AV @0x00655163.
                    // (ucfx-check / load_model_placements read count from data size, so
                    // this mismatch is invisible to them — engine vs parser disagree.)
                    if matches!(name.as_str(), "Name" | "ModelName" | "Transform") {
                        let coff = n + 1 + 8;
                        if coff + 4 <= b.len() {
                            b[coff..coff + 4].copy_from_slice(&(ents.len() as u32).to_le_bytes());
                        }
                    }
                    current_comp = Some(name);
                }
                b
            }
            // CHDR, enum, schm, flgt: shared scaffolding, copied verbatim.
            _ => verbatim()?,
        };
        let coff = data_area.len() as u32;
        data_area.extend_from_slice(&new_body);
        row[4..8].copy_from_slice(&coff.to_le_bytes());
        row[8..12].copy_from_slice(&(new_body.len() as u32).to_le_bytes());
        new_rows.push(row);
    }

    if have_comps != (true, true, true) {
        return Err(format!(
            "template is missing a Name/ModelName/Transform COMP (found {have_comps:?})"
        ));
    }

    // Assemble: UCFX header (verbatim — data_area_off & ndesc unchanged) + the
    // recomputed descriptor rows + the repacked data area + a fresh CSUM.
    let mut out = Vec::with_capacity(daf + data_area.len() + 8);
    out.extend_from_slice(&template[0..HDR]);
    for row in &new_rows {
        out.extend_from_slice(row);
    }
    debug_assert_eq!(out.len(), daf, "data area must start at data_area_off");
    out.extend_from_slice(&data_area);
    let csum = crc32_mercs2(&out);
    out.extend_from_slice(b"CSUM");
    out.extend_from_slice(&csum.to_le_bytes());
    Ok(out)
}

/// Append a fresh layer sub-block carrying `ents` to a decompressed placement block,
/// cloning the COMP scaffolding of the `template_sub`-th block-entry container (one
/// that has `Name`+`ModelName`+`Transform`, e.g. `layers_static` sub-block 15).
/// Returns the new block bytes.
///
/// `layer_hash` is the appended sub-block's **entry-table name** — the u32 that every
/// existing sub-block sets equal to its own layer ASET `asset_hash` (verified: block-29
/// entries 0/1/2 = 0xB41FC710/0xF52AD72F/0x6FF3D556). The retail engine loads a layer
/// BY NAME-HASH through the asset system (`Pg.LoadLayer`/`LoadAsset("layer", nameHash)`
/// → `FUN_0045E440(m2("layer")=0xE6B81A54, nameHash)` → the layer record), so this must
/// be the same `H` a matching ASET row advertises, or nothing can ever resolve to it.
///
/// The block is `[u32 count][count × 16-byte entries {name,type,field_c,size}][data
/// = the sub-blocks concatenated in entry order]`. We add one LAYER entry
/// (type `0xE6B81A54`, `size` = our container length) and bump the count. Growing
/// the table by 16 bytes shifts every sub-block, but each sub-block is located by
/// cumulative `size` and its child offsets are data-area-relative, so the shift is
/// transparent.
///
/// Refuses `ents` that give one key to two entities: retail places every key once.
pub fn append_placements(
    block: &[u8],
    template_sub: usize,
    ents: &[NewEntity],
    layer_hash: u32,
) -> Result<Vec<u8>, String> {
    if ents.is_empty() {
        return Err("no entities to place".into());
    }
    let mut seen = std::collections::BTreeSet::new();
    if let Some(e) = ents.iter().find(|e| !seen.insert(e.key)) {
        return Err(format!(
            "entity key 0x{:08X} is given to two of the entities to place; each needs its own key",
            e.key
        ));
    }
    let (t_off, t_len) =
        nth_container(block, template_sub).ok_or("template sub-block out of range")?;
    let template = block
        .get(t_off..t_off + t_len)
        .ok_or("template span out of range")?;
    let container = build_layer_container(template, ents)?;
    // The entry-table name is the layer's ASET asset hash H.
    append_entry(block, layer_hash, 0xE6B8_1A54, &container)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::placement::load_model_placements;
    use crate::ucfx::verify_ucfx_container;

    /// Build a minimal-but-valid layer template container with the exact 16-descriptor
    /// shape the real `layers_static` sub-block has: `CHDR, enum, 3×(COMP+info+schm+data),
    /// flgt, flgs`. Bodies are placeholders (the writer regenerates the data COMPs +
    /// flgs); the template's flgs carries a 1-entity `[count][key][32-B payload]` so the
    /// payload clone path is exercised.
    fn synthetic_template() -> Vec<u8> {
        // (tag, body, is_container_marker, f12, f16)
        // Realistic `info` body: name + NUL + 4 trailing u32s; the 3rd (at name_len+1+8)
        // is the per-COMP record COUNT the engine sizes registration off (template = 1).
        let info_body = |name: &str| -> Vec<u8> {
            let mut b = name.as_bytes().to_vec();
            b.push(0);
            b.extend_from_slice(&[0u8; 8]); // u32[0], u32[1]
            b.extend_from_slice(&1u32.to_le_bytes()); // u32[2] = record count
            b.extend_from_slice(&[0u8; 4]); // u32[3]
            b
        };
        let name_info = info_body("Name");
        let mn_info = info_body("ModelName");
        let tf_info = info_body("Transform");
        let mut flgs_body = Vec::new();
        flgs_body.extend_from_slice(&1u32.to_le_bytes()); // count
        flgs_body.extend_from_slice(&0xAAAA_AAAAu32.to_le_bytes()); // template key
        flgs_body.extend_from_slice(&[0u8; 16]);
        flgs_body.extend_from_slice(&0x0000_8000u32.to_le_bytes()); // marker
        flgs_body.extend_from_slice(&[0u8; 12]);
        assert_eq!(flgs_body.len(), 4 + 36);

        let rows: Vec<([u8; 4], Vec<u8>, bool, u32, u32)> = vec![
            (*b"CHDR", vec![0u8; 8], false, 6, 0),
            (*b"enum", vec![7u8; 8], false, 5, 0),
            (*b"COMP", vec![], true, 4, 3),
            (*b"info", name_info, false, 2, 0),
            (*b"schm", vec![1u8; 4], false, 1, 0),
            (*b"data", vec![9u8; 6], false, 0, 0), // Name (regenerated)
            (*b"COMP", vec![], true, 3, 3),
            (*b"info", mn_info, false, 2, 0),
            (*b"schm", vec![2u8; 4], false, 1, 0),
            (*b"data", vec![0u8; 8], false, 0, 0), // ModelName (regenerated)
            (*b"COMP", vec![], true, 2, 3),
            (*b"info", tf_info, false, 2, 0),
            (*b"schm", vec![3u8; 4], false, 1, 0),
            (*b"data", vec![0u8; 42], false, 0, 0), // Transform (regenerated)
            (*b"flgt", 0xE9DA_BB4Au32.to_le_bytes().to_vec(), false, 1, 0),
            (*b"flgs", flgs_body, false, 0, 0),
        ];
        let ndesc = rows.len();
        let daf = HDR + ndesc * 20;

        let mut desc_tbl = Vec::new();
        let mut data_area = Vec::new();
        for (tag, body, marker, f12, f16) in &rows {
            desc_tbl.extend_from_slice(tag);
            if *marker {
                desc_tbl.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // coff = marker
                desc_tbl.extend_from_slice(&0u32.to_le_bytes()); // size
            } else {
                desc_tbl.extend_from_slice(&(data_area.len() as u32).to_le_bytes());
                desc_tbl.extend_from_slice(&(body.len() as u32).to_le_bytes());
                data_area.extend_from_slice(body);
            }
            desc_tbl.extend_from_slice(&f12.to_le_bytes());
            desc_tbl.extend_from_slice(&f16.to_le_bytes());
        }

        let mut c = Vec::new();
        c.extend_from_slice(b"UCFX");
        c.extend_from_slice(&(daf as u32).to_le_bytes()); // data_area_off
        c.extend_from_slice(&0u32.to_le_bytes());
        c.extend_from_slice(&0u32.to_le_bytes());
        c.extend_from_slice(&(ndesc as u32).to_le_bytes());
        c.extend_from_slice(&desc_tbl);
        c.extend_from_slice(&data_area);
        let csum = crc32_mercs2(&c);
        c.extend_from_slice(b"CSUM");
        c.extend_from_slice(&csum.to_le_bytes());
        c
    }

    /// The rebuilt container passes the gate (`verify_ucfx_container` = no issues) and
    /// re-parses to exactly the authored entities — the writer's success criterion.
    #[test]
    fn rebuilt_layer_is_gate_valid_and_reparses() {
        let template = synthetic_template();
        // The template itself is a valid single-entity container.
        assert!(
            verify_ucfx_container(&template, "template", 0xE6B8_1A54).is_none(),
            "synthetic template must itself be gate-valid"
        );

        let ents = vec![
            NewEntity {
                key: 0x00F0_0002,
                model_hash: 0x9F2B_CEBE,
                pos: [10.0, -2.0, 30.0],
                quat: [0.0, 0.0, 0.0, 1.0],
                name: "propA".into(),
            },
            NewEntity {
                key: 0x00F0_0003,
                model_hash: 0x9F2B_CEBE,
                pos: [11.0, -2.0, 31.0],
                quat: [0.0, 0.0, 0.0, 1.0],
                name: "propB".into(),
            },
        ];
        let out = build_layer_container(&template, &ents).expect("build");

        // Gate: no "exceeds container" / CSUM issues.
        let issues = verify_ucfx_container(&out, "rebuilt", 0xE6B8_1A54);
        assert!(issues.is_none(), "gate issues: {issues:?}");

        // data_area_off unchanged (16 descriptors), CSUM trailer present.
        assert_eq!(rd_u32(&out, 4) as usize, HDR + 16 * 20);
        assert_eq!(&out[out.len() - 8..out.len() - 4], b"CSUM");

        // Re-parse: both entities present with the right model + position.
        let placed = load_model_placements(&out);
        assert_eq!(placed.len(), 2, "both authored entities must re-parse");
        for e in &ents {
            let p = placed
                .iter()
                .find(|p| p.key == e.key)
                .unwrap_or_else(|| panic!("key {:08X} missing", e.key));
            assert_eq!(p.model_hash, e.model_hash);
            assert_eq!(p.pos, e.pos);
        }

        // ★Regression guard for the AV @0x00655163 (2026-08-02): the ENGINE sizes
        // entity registration off each COMP's `info` record-count (3rd u32 after the
        // name NUL), NOT the data-body size. If a regenerated COMP's info keeps the
        // template's count while data/flgs grow to N, the engine registers too few
        // entities and the flgs walk NULL-derefs. ucfx-check / load_model_placements
        // read count from data size, so ONLY this explicit check catches the mismatch.
        let daf = rd_u32(&out, 4) as usize;
        let ndesc = rd_u32(&out, 16) as usize;
        let mut info_seen = 0usize;
        for k in 0..ndesc {
            let ro = 20 + k * 20;
            if &out[ro..ro + 4] == b"info" {
                let coff = rd_u32(&out, ro + 4) as usize;
                let body = &out[daf + coff..];
                let nl = body.iter().position(|&b| b == 0).unwrap();
                assert_eq!(
                    rd_u32(body, nl + 1 + 8) as usize,
                    ents.len(),
                    "info.count must equal N — the engine's registration size"
                );
                info_seen += 1;
            }
        }
        assert_eq!(info_seen, 3, "expected Name/ModelName/Transform info descriptors");
    }

    /// Two of the entities to place under one key are refused, naming the key, before anything is
    /// built; distinct keys append.
    #[test]
    fn appending_two_entities_under_one_key_is_refused() {
        let template = synthetic_template();
        let mut block = Vec::new();
        block.extend_from_slice(&1u32.to_le_bytes());
        block.extend_from_slice(&0x1111_1111u32.to_le_bytes());
        block.extend_from_slice(&0xE6B8_1A54u32.to_le_bytes());
        block.extend_from_slice(&0u32.to_le_bytes());
        block.extend_from_slice(&(template.len() as u32).to_le_bytes());
        block.extend_from_slice(&template);
        let ent = |key: u32| NewEntity {
            key,
            model_hash: 0x9F2B_CEBE,
            pos: [0.0, 0.0, 0.0],
            quat: [0.0, 0.0, 0.0, 1.0],
            name: "prop".into(),
        };
        let e = append_placements(&block, 0, &[ent(0x00F0_0002), ent(0x00F0_0002)], 0x2222_2222).unwrap_err();
        assert!(e.contains("0x00F00002"), "{e}");
        assert!(append_placements(&block, 0, &[ent(0x00F0_0002), ent(0x00F0_0003)], 0x2222_2222).is_ok());
    }
}

/// Single-entity convenience wrapper over [`append_placements`]. `layer_hash` is the
/// appended sub-block's entry-table name (the layer's ASET `asset_hash` H).
#[allow(clippy::too_many_arguments)]
pub fn append_placement(
    block: &[u8],
    template_sub: usize,
    key: u32,
    name: &str,
    model_hash: u32,
    pos: [f32; 3],
    quat: [f32; 4],
    layer_hash: u32,
) -> Result<Vec<u8>, String> {
    append_placements(
        block,
        template_sub,
        &[NewEntity {
            key,
            model_hash,
            pos,
            quat,
            name: name.to_string(),
        }],
        layer_hash,
    )
}

// ── in-place: one entity into (or out of) an existing layer sub-block ───────────────────────────

/// The `flgs` state of an entity whose records are `Name`, `ModelName` and `Transform`: bit 111
/// (byte 13, `0x80`) alone, the bit of `ModelName`. A layer's `flgs` sets bit `i` when the key has
/// a record in the class the worldentity's `flgt` lists at `i`, as the worldentity's own `flgs`
/// does: 19,387 of the 19,434 retail layer records, the other 47 setting the bit of a
/// `PointLocation` record the measuring probe does not split. `ModelName` is `flgt[111]`; `Name`
/// and `Transform` are not in `flgt` (`mercs2_probe layer-scaffold`).
pub const FLGS_MODEL_PLACEMENT: [u8; 32] = {
    let mut p = [0u8; 32];
    p[13] = 0x80;
    p
};

/// The `flgs` state of a `TinyGeometryObject` placement: bit 111 (byte 13, `0x80`) alone. Every
/// retail placement of a TINY model carries exactly this state (1,208 of 1,208). Bit 111 is not
/// theirs alone: 55 placements of other models carry it too, 31 with no other bit.
pub const FLGS_TINY_GEOMETRY_OBJECT: [u8; 32] = FLGS_MODEL_PLACEMENT;

/// The `flgs` state of a hi-res terrain cell's entity (`Name`, `TerrainObject` and `Transform`
/// records): bit 213 (byte 26, `0x20`) alone, as all 400 retail `TerrainObject` entities carry it
/// (`mercs2_probe playground-layer --describe`).
pub const FLGS_TERRAIN_OBJECT: [u8; 32] = {
    let mut p = [0u8; 32];
    p[26] = 0x20;
    p
};

/// The COMPs a placement has records in, in the order a layer that has all three lists them.
pub const PLACEMENT_COMPS: [&str; 3] = ["Name", "ModelName", "Transform"];

/// The `info` (record count 0) and `schm` bodies of a layer's [`PLACEMENT_COMPS`]: what a COMP a
/// layer lacks is built from. Every PC retail layer that has one of the three carries the same two
/// bodies for it, the record count aside (`mercs2_probe layer-scaffold`: 914, 346 and 914 layers,
/// one variant each).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerScaffold {
    /// `(info, schm)` of each of [`PLACEMENT_COMPS`], in that order.
    pub comps: [(Vec<u8>, Vec<u8>); 3],
}

impl LayerScaffold {
    /// Read from `layers` (layer sub-block containers): each COMP's `info` with its record count
    /// zeroed, and its `schm`. Two layers that differ in either, and a COMP no layer has, are
    /// errors naming the COMP.
    pub fn read<'a>(layers: impl IntoIterator<Item = &'a [u8]>) -> Result<LayerScaffold, String> {
        let mut found: [Option<(Vec<u8>, Vec<u8>)>; 3] = [None, None, None];
        for c in layers {
            let roots = crate::ucfx::parse_ucfx_tree(c)?;
            for (i, comp) in PLACEMENT_COMPS.iter().enumerate() {
                merge_scaffold(&mut found[i], &roots, comp)?;
            }
        }
        let [name, model, transform] = found;
        let need = |f: Option<(Vec<u8>, Vec<u8>)>, comp: &str| f.ok_or_else(|| format!("no layer has a {comp} COMP"));
        Ok(LayerScaffold { comps: [need(name, "Name")?, need(model, "ModelName")?, need(transform, "Transform")?] })
    }

    fn comp(&self, i: usize) -> crate::ucfx::UcfxNode {
        use crate::ucfx::UcfxNode;
        let (info, schm) = &self.comps[i];
        UcfxNode::marker(
            *b"COMP",
            vec![UcfxNode::leaf(*b"info", info.clone()), UcfxNode::leaf(*b"schm", schm.clone()), UcfxNode::leaf(*b"data", Vec::new())],
        )
    }
}

/// Take the `info` (record count zeroed) and `schm` of `roots`' COMP named `comp` into `found`;
/// a pair that differs from the one `found` holds is an error naming the COMP.
fn merge_scaffold(found: &mut Option<(Vec<u8>, Vec<u8>)>, roots: &[crate::ucfx::UcfxNode], comp: &str) -> Result<(), String> {
    let Some(at) = comp_nodes(roots, comp) else { return Ok(()) };
    let kids = &roots[at].children;
    let mut info = kids.first().and_then(|n| n.body.clone()).ok_or_else(|| format!("{comp} COMP has no info"))?;
    let o = comp.len() + 1 + 8;
    if info.len() < o + 4 {
        return Err(format!("{comp} COMP info is {} bytes, short of its record count", info.len()));
    }
    info[o..o + 4].fill(0);
    let schm = kids
        .iter()
        .find(|n| &n.tag == b"schm")
        .and_then(|n| n.body.clone())
        .ok_or_else(|| format!("{comp} COMP has no schm"))?;
    match found {
        None => *found = Some((info, schm)),
        Some(f) if f.0 == info && f.1 == schm => {}
        Some(_) => return Err(format!("two layers give the {comp} COMP different info or schm bodies")),
    }
    Ok(())
}

/// The `info` (record count zeroed) and `schm` bodies of the COMP named `comp`, read from `layers`
/// as [`LayerScaffold::read`] reads the three placement COMPs. Two layers that differ in either, and
/// a COMP no layer has, are errors naming the COMP.
pub fn comp_scaffold<'a>(layers: impl IntoIterator<Item = &'a [u8]>, comp: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
    let mut found = None;
    for c in layers {
        merge_scaffold(&mut found, &crate::ucfx::parse_ucfx_tree(c)?, comp)?;
    }
    found.ok_or_else(|| format!("no layer has a {comp} COMP"))
}

/// The COMP that places a hi-res terrain cell: `{u32 key, u32 terrainmesh hash}` records, joined
/// by key to the entity's `Transform` (`placement::load_terrain_tiles`). Retail carries its 400
/// records in one `layers_static` layer whose COMPs are `Name`, `TerrainObject` and `Transform`
/// (`mercs2_probe playground-layer --describe`).
pub const TERRAIN_COMP: &str = "TerrainObject";

/// A hi-res terrain cell to place: its entity key, the `0x7C569307` terrainmesh it draws, the cell
/// centre and rotation, the `Transform` record's 6-byte tail (`Parent` template key and flags,
/// `docs/placement_data_format.md` §2.5; every retail cell's is `11 69 00 80 00 00`, §2.9a), and
/// its gameplay name.
#[derive(Debug, Clone)]
pub struct NewTerrain {
    pub key: u32,
    pub terrainmesh_hash: u32,
    pub pos: [f32; 3],
    pub quat: [f32; 4],
    pub tail: [u8; 6],
    pub name: String,
}

/// The `TerrainObject` records of a layer sub-block, `(key, terrainmesh hash)` in stored order.
/// Its `info` record count must equal the records its `data` holds; a layer with no
/// `TerrainObject` COMP has none.
pub fn read_terrain_records(container: &[u8]) -> Result<Vec<(u32, u32)>, String> {
    let roots = crate::ucfx::parse_ucfx_tree(container)?;
    if comp_nodes(&roots, TERRAIN_COMP).is_none() {
        return Ok(Vec::new());
    }
    let (data, stated) = comp_data(&roots, TERRAIN_COMP)?;
    let recs = split_records(data, TERRAIN_COMP, Some(8))?;
    if stated as usize != recs.len() {
        return Err(format!("{TERRAIN_COMP} info counts {stated} records and its data holds {}", recs.len()));
    }
    Ok(recs.iter().map(|(k, r)| (*k, rd_u32(r, 4))).collect())
}

/// Add one hi-res terrain cell to a layer sub-block that has the [`PLACEMENT_COMPS`]: a record in its
/// `Name`, `TerrainObject` and `Transform` COMPs and in `flgs` (state `flgs`), each at its key's place
/// in ascending key order, each COMP's `info` record count raised by one; it has no `ModelName`
/// record. A layer without a `TerrainObject` COMP is given one before its `flgt`, from `comp` (the
/// `info`, count zeroed, and `schm` of [`comp_scaffold`]). Every other record keeps its bytes.
/// Refuses a key the layer already has, and a `comp` whose `info` does not name `TerrainObject`.
pub fn insert_terrain(
    container: &[u8],
    t: &NewTerrain,
    form: StoredName,
    comp: &(Vec<u8>, Vec<u8>),
    flgs: [u8; 32],
) -> Result<Vec<u8>, String> {
    use crate::ucfx::UcfxNode;
    let mut roots = crate::ucfx::parse_ucfx_tree(container)?;
    if comp_nodes(&roots, TERRAIN_COMP).is_none() {
        let (info, schm) = comp;
        let named = info.len() >= TERRAIN_COMP.len() + 1 + 16 && info[..TERRAIN_COMP.len() + 1] == *format!("{TERRAIN_COMP}\0").as_bytes();
        if !named {
            return Err(format!("the {TERRAIN_COMP} scaffold's info does not name {TERRAIN_COMP}"));
        }
        let at = roots.iter().position(|n| &n.tag == b"flgt").ok_or("the layer has no flgt")?;
        let node = UcfxNode::marker(
            *b"COMP",
            vec![UcfxNode::leaf(*b"info", info.clone()), UcfxNode::leaf(*b"schm", schm.clone()), UcfxNode::leaf(*b"data", Vec::new())],
        );
        roots.insert(at, node);
    }
    let mut r = raw_records(&roots)?;
    let k = t.key;
    let (data, stated) = comp_data(&roots, TERRAIN_COMP)?;
    let mut terr = split_records(data, TERRAIN_COMP, Some(8))?;
    if stated as usize != terr.len() {
        return Err(format!("{TERRAIN_COMP} info counts {stated} records and its data holds {}", terr.len()));
    }
    if r.models.iter().any(|x| x.0 == k) {
        return Err(format!("the layer already has an entity 0x{k:08X} (ModelName)"));
    }
    insert_sorted(&mut r.names, k, name_record(k, &t.name, form)?, "Name")?;
    let mut rec = k.to_le_bytes().to_vec();
    rec.extend_from_slice(&t.terrainmesh_hash.to_le_bytes());
    insert_sorted(&mut terr, k, rec, TERRAIN_COMP)?;
    insert_sorted(&mut r.transforms, k, transform_record_tail(k, t.pos, t.quat, t.tail), "Transform")?;
    let mut fl = k.to_le_bytes().to_vec();
    fl.extend_from_slice(&flgs);
    insert_sorted(&mut r.flags, k, fl, "flgs")?;
    write_records(&mut roots, &r)?;
    set_comp(&mut roots, TERRAIN_COMP, terr.iter().flat_map(|(_, b)| b.iter().copied()).collect(), terr.len())?;
    Ok(crate::ucfx::write_ucfx_tree(&roots))
}

/// `container` with each of [`PLACEMENT_COMPS`] it lacks added, with no records, from `scaffold`,
/// before its `flgt` row; every other row keeps its bytes. The engine's layer installer
/// (`FUN_00654940`) reads each COMP through the deserializer its `info` class name selects
/// (`worldentity_container_format.md` §3.1), so a COMP's place among the others does not matter:
/// retail layers keep no one order (265 of 923 in name order). A container without `flgt` or
/// `flgs` is refused.
pub fn with_comps(container: &[u8], scaffold: &LayerScaffold) -> Result<Vec<u8>, String> {
    let mut roots = crate::ucfx::parse_ucfx_tree(container)?;
    flgs_body(&roots)?;
    let at = roots.iter().position(|n| &n.tag == b"flgt").ok_or("the layer has no flgt")?;
    let missing: Vec<crate::ucfx::UcfxNode> =
        (0..PLACEMENT_COMPS.len()).filter(|&i| comp_nodes(&roots, PLACEMENT_COMPS[i]).is_none()).map(|i| scaffold.comp(i)).collect();
    if missing.is_empty() {
        return Ok(container.to_vec());
    }
    roots.splice(at..at, missing);
    Ok(crate::ucfx::write_ucfx_tree(&roots))
}

/// A layer container with no entities on the shared rows of `carrier` (a layer of the block it
/// will go in): `carrier`'s `CHDR`, `enum` and `flgt` bodies, [`PLACEMENT_COMPS`] with no records
/// from `scaffold`, and an empty `flgs`. `carrier`'s COMPs are left out. A carrier lacking one of
/// those rows, or with a top-level row of another tag, is refused.
pub fn empty_layer(carrier: &[u8], scaffold: &LayerScaffold) -> Result<Vec<u8>, String> {
    use crate::ucfx::UcfxNode;
    let roots = crate::ucfx::parse_ucfx_tree(carrier)?;
    if let Some(n) = roots.iter().find(|n| !matches!(&n.tag, b"CHDR" | b"enum" | b"COMP" | b"flgt" | b"flgs")) {
        return Err(format!("the carrier layer has a {:?} row, which a layer is not known to carry", String::from_utf8_lossy(&n.tag)));
    }
    let body = |tag: &[u8; 4]| {
        roots
            .iter()
            .find(|n| &n.tag == tag)
            .and_then(|n| n.body.clone())
            .ok_or_else(|| format!("the carrier layer has no {}", String::from_utf8_lossy(tag)))
    };
    let mut out = vec![UcfxNode::leaf(*b"CHDR", body(b"CHDR")?), UcfxNode::leaf(*b"enum", body(b"enum")?)];
    out.extend((0..PLACEMENT_COMPS.len()).map(|i| scaffold.comp(i)));
    out.push(UcfxNode::leaf(*b"flgt", body(b"flgt")?));
    out.push(UcfxNode::leaf(*b"flgs", 0u32.to_le_bytes().to_vec()));
    Ok(crate::ucfx::write_ucfx_tree(&out))
}

/// `block` with one entry added last: `name_hash`, `type_hash`, a zero third word, and
/// `container`. Every other entry and container keeps its bytes.
pub fn append_entry(block: &[u8], name_hash: u32, type_hash: u32, container: &[u8]) -> Result<Vec<u8>, String> {
    let (count, entries) = parse_block_entry_table(block);
    let table_end = 4 + count as usize * 16;
    let covered = table_end + entries.iter().map(|e| e.chunk_size as usize).sum::<usize>();
    if covered != block.len() {
        return Err(format!("the block's entries cover {covered} of its {} bytes", block.len()));
    }
    let mut out = Vec::with_capacity(block.len() + 16 + container.len());
    out.extend_from_slice(&(count + 1).to_le_bytes());
    out.extend_from_slice(&block[4..table_end]);
    out.extend_from_slice(&name_hash.to_le_bytes());
    out.extend_from_slice(&type_hash.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(container.len() as u32).to_le_bytes());
    out.extend_from_slice(&block[table_end..]);
    out.extend_from_slice(container);
    Ok(out)
}

/// The keyed records of one layer sub-block's `Name`, `ModelName` and `Transform` COMPs and its
/// `flgs`, each in stored order.
#[derive(Debug, Clone, PartialEq)]
pub struct LayerRecords {
    /// `(key, "<name> 0x<key>")`.
    pub names: Vec<(u32, String)>,
    /// `(key, model hash)`.
    pub models: Vec<(u32, u32)>,
    /// `(key, position, rotation, tail)`.
    pub transforms: Vec<(u32, [f32; 3], [f32; 4], [u8; 6])>,
    /// `(key, state)`.
    pub flags: Vec<(u32, [u8; 32])>,
}

/// The COMP whose `info` names `comp`, as (info node, data node) indices into `roots`' children.
fn comp_nodes(roots: &[crate::ucfx::UcfxNode], comp: &str) -> Option<usize> {
    roots.iter().position(|n| {
        &n.tag == b"COMP"
            && n.children.first().and_then(|i| i.body.as_deref()).is_some_and(|b| {
                let len = b.iter().position(|&x| x == 0).unwrap_or(b.len());
                &b[..len] == comp.as_bytes()
            })
    })
}

/// The `data` body of the COMP named `comp`, and the record count its `info` states.
fn comp_data<'a>(roots: &'a [crate::ucfx::UcfxNode], comp: &str) -> Result<(&'a [u8], u32), String> {
    let at = comp_nodes(roots, comp).ok_or_else(|| format!("the layer has no {comp} COMP"))?;
    let kids = &roots[at].children;
    let info = kids.first().and_then(|n| n.body.as_deref()).ok_or_else(|| format!("{comp} COMP has no info"))?;
    let data = kids
        .iter()
        .find(|n| &n.tag == b"data")
        .and_then(|n| n.body.as_deref())
        .ok_or_else(|| format!("{comp} COMP has no data"))?;
    let len = comp.len();
    if info.len() < len + 1 + 12 {
        return Err(format!("{comp} COMP info is {} bytes, short of its record count", info.len()));
    }
    Ok((data, rd_u32(info, len + 1 + 8)))
}

fn flgs_body(roots: &[crate::ucfx::UcfxNode]) -> Result<&[u8], String> {
    roots
        .iter()
        .find(|n| &n.tag == b"flgs")
        .and_then(|n| n.body.as_deref())
        .ok_or_else(|| "the layer has no flgs".to_string())
}

/// Split `data` into its records, each `(key, the record's bytes)`: a `Name` record is a key, a
/// NUL-terminated string and a flag byte; the others are `stride` bytes.
fn split_records(data: &[u8], comp: &str, stride: Option<usize>) -> Result<Vec<(u32, Vec<u8>)>, String> {
    let mut out = Vec::new();
    let mut o = 0usize;
    while o < data.len() {
        if o + 4 > data.len() {
            return Err(format!("{comp} data ends inside a key at +{o}"));
        }
        let key = rd_u32(data, o);
        let end = match stride {
            Some(s) => o + s,
            None => {
                let z = data[o + 4..]
                    .iter()
                    .position(|&b| b == 0)
                    .map(|p| o + 4 + p)
                    .ok_or_else(|| format!("Name record 0x{key:08X} has no NUL"))?;
                z + 2
            }
        };
        if end > data.len() {
            return Err(format!("{comp} record 0x{key:08X} runs past its data"));
        }
        out.push((key, data[o..end].to_vec()));
        o = end;
    }
    Ok(out)
}

/// A layer sub-block's keyed records, each kept as its stored bytes.
struct RawRecords {
    names: Vec<(u32, Vec<u8>)>,
    models: Vec<(u32, Vec<u8>)>,
    transforms: Vec<(u32, Vec<u8>)>,
    flags: Vec<(u32, Vec<u8>)>,
}

fn raw_records(roots: &[crate::ucfx::UcfxNode]) -> Result<RawRecords, String> {
    let mut lists = Vec::new();
    for (comp, stride) in [("Name", None), ("ModelName", Some(8)), ("Transform", Some(42))] {
        let (data, stated) = comp_data(roots, comp)?;
        let recs = split_records(data, comp, stride)?;
        if stated as usize != recs.len() {
            return Err(format!("{comp} info counts {stated} records and its data holds {}", recs.len()));
        }
        lists.push(recs);
    }
    let fl = flgs_body(roots)?;
    let count = if fl.len() >= 4 { rd_u32(fl, 0) as usize } else { usize::MAX };
    if fl.len() < 4 || fl.len() != 4 + 36 * count {
        return Err(format!("flgs is {} bytes and does not hold its stated records", fl.len()));
    }
    let flags = split_records(&fl[4..], "flgs", Some(36))?;
    let transforms = lists.pop().expect("three lists");
    let models = lists.pop().expect("three lists");
    let names = lists.pop().expect("three lists");
    Ok(RawRecords { names, models, transforms, flags })
}

/// Read the keyed records of a layer sub-block. Each COMP's `info` record count must equal the
/// records its `data` holds, and `flgs`' count the records it holds.
pub fn read_layer_records(container: &[u8]) -> Result<LayerRecords, String> {
    let roots = crate::ucfx::parse_ucfx_tree(container)?;
    let raw = raw_records(&roots)?;
    let f = |r: &[u8], o: usize| f32::from_bits(rd_u32(r, o));
    Ok(LayerRecords {
        names: raw
            .names
            .iter()
            .map(|(k, r)| (*k, String::from_utf8_lossy(&r[4..r.len() - 2]).into_owned()))
            .collect(),
        models: raw.models.iter().map(|(k, r)| (*k, rd_u32(r, 4))).collect(),
        transforms: raw
            .transforms
            .iter()
            .map(|(k, r)| {
                let mut tail = [0u8; 6];
                tail.copy_from_slice(&r[36..42]);
                (*k, [f(r, 4), f(r, 8), f(r, 12)], [f(r, 20), f(r, 24), f(r, 28), f(r, 32)], tail)
            })
            .collect(),
        flags: raw
            .flags
            .iter()
            .map(|(k, r)| {
                let mut p = [0u8; 32];
                p.copy_from_slice(&r[4..36]);
                (*k, p)
            })
            .collect(),
    })
}

/// Replace the `data` body of the COMP named `comp` and set its `info` record count.
fn set_comp(roots: &mut [crate::ucfx::UcfxNode], comp: &str, data: Vec<u8>, count: usize) -> Result<(), String> {
    let at = comp_nodes(roots, comp).ok_or_else(|| format!("the layer has no {comp} COMP"))?;
    let kids = &mut roots[at].children;
    let info = kids[0].body.as_mut().ok_or_else(|| format!("{comp} COMP has no info"))?;
    let o = comp.len() + 1 + 8;
    info[o..o + 4].copy_from_slice(&(count as u32).to_le_bytes());
    let node = kids.iter_mut().find(|n| &n.tag == b"data").ok_or_else(|| format!("{comp} COMP has no data"))?;
    node.body = Some(data);
    Ok(())
}

fn write_records(roots: &mut [crate::ucfx::UcfxNode], r: &RawRecords) -> Result<(), String> {
    for (comp, list) in [("Name", &r.names), ("ModelName", &r.models), ("Transform", &r.transforms)] {
        set_comp(roots, comp, list.iter().flat_map(|(_, b)| b.iter().copied()).collect(), list.len())?;
    }
    let mut fl = Vec::with_capacity(4 + 36 * r.flags.len());
    fl.extend_from_slice(&(r.flags.len() as u32).to_le_bytes());
    for (_, b) in &r.flags {
        fl.extend_from_slice(b);
    }
    let node = roots.iter_mut().find(|n| &n.tag == b"flgs").ok_or("the layer has no flgs")?;
    node.body = Some(fl);
    Ok(())
}

/// Insert `rec` for `key` into a key-sorted list at the first position whose key is larger.
fn insert_sorted(list: &mut Vec<(u32, Vec<u8>)>, key: u32, rec: Vec<u8>, comp: &str) -> Result<(), String> {
    if list.windows(2).any(|w| w[0].0 >= w[1].0) {
        return Err(format!("the layer's {comp} records are not in ascending key order"));
    }
    if list.iter().any(|x| x.0 == key) {
        return Err(format!("the layer already has an entity 0x{key:08X} ({comp})"));
    }
    let at = list.partition_point(|x| x.0 < key);
    list.insert(at, (key, rec));
    Ok(())
}

/// How an inserted entity's `Name` record stores its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredName {
    /// `"<name> 0x<key>"`, as 60,136 `layers_static` placements store theirs; the name index
    /// registers the whole string, so a bare-name lookup does not reach the entity.
    Suffixed,
    /// The name alone, as retail `vz_base` stores the locations scripts look up by name
    /// (`PlayerLocation_Start`, key `0x0009F304`). The name index registers it as-is
    /// (`docs/reverse_engineer/object_entity_core_code_map.md` §4.0, `Pg.GetGuidByName`).
    Bare,
}

/// Add one entity to a layer sub-block in place: a record in its `Name`, `ModelName` and
/// `Transform` COMPs and in `flgs` (state `flgs`), each at its key's place in the ascending key
/// order every retail layer keeps, with each COMP's `info` record count raised by one. Every other
/// record keeps its bytes. The new `Transform` record's tail is zero. Refuses a key the layer
/// already has. The name is stored [`StoredName::Suffixed`].
pub fn insert_entity(container: &[u8], e: &NewEntity, flgs: [u8; 32]) -> Result<Vec<u8>, String> {
    insert_entity_as(container, e, StoredName::Suffixed, flgs)
}

/// A `Name` record for `key`: the key, the name stored as `form` says, its NUL and a zero flag
/// byte. A bare name must be non-empty and hold no NUL, since the record ends at its first NUL.
fn name_record(key: u32, name: &str, form: StoredName) -> Result<Vec<u8>, String> {
    let stored = match form {
        StoredName::Suffixed => stored_name(name, key),
        StoredName::Bare => {
            if name.is_empty() || name.contains('\0') {
                return Err(format!("entity 0x{key:08X}: a bare name must be non-empty and hold no NUL, got {name:?}"));
            }
            name.to_string()
        }
    };
    let mut r = key.to_le_bytes().to_vec();
    r.extend_from_slice(stored.as_bytes());
    r.extend_from_slice(&[0, 0]);
    Ok(r)
}

/// [`insert_entity`] with the `Name` record stored as `form` says. A bare name must be non-empty
/// and hold no NUL, since the record ends at its first NUL. A key the layer's `TerrainObject` COMP
/// has is refused too.
pub fn insert_entity_as(container: &[u8], e: &NewEntity, form: StoredName, flgs: [u8; 32]) -> Result<Vec<u8>, String> {
    let mut roots = crate::ucfx::parse_ucfx_tree(container)?;
    let mut r = raw_records(&roots)?;
    let k = e.key;
    if read_terrain_records(container)?.iter().any(|x| x.0 == k) {
        return Err(format!("the layer already has an entity 0x{k:08X} ({TERRAIN_COMP})"));
    }
    insert_sorted(&mut r.names, k, name_record(k, &e.name, form)?, "Name")?;
    let mut model = k.to_le_bytes().to_vec();
    model.extend_from_slice(&e.model_hash.to_le_bytes());
    insert_sorted(&mut r.models, k, model, "ModelName")?;
    insert_sorted(&mut r.transforms, k, transform_record(k, e.pos, e.quat), "Transform")?;
    let mut fl = k.to_le_bytes().to_vec();
    fl.extend_from_slice(&flgs);
    insert_sorted(&mut r.flags, k, fl, "flgs")?;
    write_records(&mut roots, &r)?;
    Ok(crate::ucfx::write_ucfx_tree(&roots))
}

/// Take one entity out of a layer sub-block: its `Name`, `ModelName`, `Transform` and `flgs`
/// records, each COMP's `info` record count lowered by one. The entity must have all four.
pub fn remove_entity(container: &[u8], key: u32) -> Result<Vec<u8>, String> {
    let mut roots = crate::ucfx::parse_ucfx_tree(container)?;
    let mut r = raw_records(&roots)?;
    for (comp, list) in [
        ("Name", &mut r.names),
        ("ModelName", &mut r.models),
        ("Transform", &mut r.transforms),
        ("flgs", &mut r.flags),
    ] {
        let p = list
            .iter()
            .position(|x| x.0 == key)
            .ok_or_else(|| format!("the layer has no {comp} record for 0x{key:08X}"))?;
        list.remove(p);
    }
    write_records(&mut roots, &r)?;
    Ok(crate::ucfx::write_ucfx_tree(&roots))
}

/// A block with its `index`-th entry's container replaced: the entry table keeps every name, type
/// and third word, and that entry's size becomes the new container's.
pub fn replace_entry(block: &[u8], index: usize, container: &[u8]) -> Result<Vec<u8>, String> {
    let (count, entries) = parse_block_entry_table(block);
    if index >= count as usize {
        return Err(format!("the block has {count} entries; there is no entry {index}"));
    }
    let table_end = 4 + count as usize * 16;
    let mut out = Vec::with_capacity(block.len() + container.len());
    out.extend_from_slice(&count.to_le_bytes());
    let mut at = table_end;
    let mut bodies = Vec::with_capacity(entries.len());
    for (i, e) in entries.iter().enumerate() {
        let end = at + e.chunk_size as usize;
        let body = block.get(at..end).ok_or_else(|| format!("block entry {i} runs past the block"))?;
        bodies.push(if i == index { container } else { body });
        at = end;
    }
    if at != block.len() {
        return Err(format!("the block's entries cover {at} of its {} bytes", block.len()));
    }
    for (i, e) in entries.iter().enumerate() {
        out.extend_from_slice(&e.name_hash.to_le_bytes());
        out.extend_from_slice(&e.type_hash.to_le_bytes());
        out.extend_from_slice(&e.field_c.to_le_bytes());
        out.extend_from_slice(&(bodies[i].len() as u32).to_le_bytes());
    }
    for b in bodies {
        out.extend_from_slice(b);
    }
    Ok(out)
}

/// The `index` of the entry named `name_hash` with type `type_hash` in a block, and its container.
pub fn find_entry(block: &[u8], name_hash: u32, type_hash: u32) -> Option<(usize, &[u8])> {
    let (count, entries) = parse_block_entry_table(block);
    let mut at = 4 + count as usize * 16;
    for (i, e) in entries.iter().enumerate() {
        let end = at + e.chunk_size as usize;
        if e.name_hash == name_hash && e.type_hash == type_hash {
            return block.get(at..end).map(|c| (i, c));
        }
        at = end;
    }
    None
}

#[cfg(test)]
mod in_place_tests {
    use super::*;
    use crate::ucfx::{write_ucfx_tree, UcfxNode};

    fn comp(name: &str, count: u32, data: Vec<u8>) -> UcfxNode {
        let mut info = name.as_bytes().to_vec();
        info.push(0);
        for w in [0x1234u32, 1, count, 0] {
            info.extend_from_slice(&w.to_le_bytes());
        }
        UcfxNode::marker(
            *b"COMP",
            vec![UcfxNode::leaf(*b"info", info), UcfxNode::leaf(*b"schm", vec![1, 2, 3, 4]), UcfxNode::leaf(*b"data", data)],
        )
    }

    /// A layer of entities 10 and 30.
    fn layer() -> Vec<u8> {
        let mut names = Vec::new();
        let mut models = Vec::new();
        let mut tf = Vec::new();
        let mut fl = 2u32.to_le_bytes().to_vec();
        for k in [10u32, 30] {
            names.extend_from_slice(&k.to_le_bytes());
            names.extend_from_slice(format!("e{k} 0x{k:08x}").as_bytes());
            names.extend_from_slice(&[0, 0]);
            models.extend_from_slice(&k.to_le_bytes());
            models.extend_from_slice(&(k + 1000).to_le_bytes());
            let mut rec = transform_record(k, [k as f32, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]);
            rec[36..42].copy_from_slice(&[1, 2, 0, 0x80, 0, 0]);
            tf.extend_from_slice(&rec);
            fl.extend_from_slice(&k.to_le_bytes());
            fl.extend_from_slice(&[7u8; 32]);
        }
        write_ucfx_tree(&[
            UcfxNode::leaf(*b"CHDR", vec![0; 8]),
            UcfxNode::leaf(*b"enum", vec![9; 4]),
            comp("Name", 2, names),
            comp("ModelName", 2, models),
            comp("Transform", 2, tf),
            UcfxNode::leaf(*b"flgt", vec![0x4a, 0xbb, 0xda, 0xe9]),
            UcfxNode::leaf(*b"flgs", fl),
        ])
    }

    fn entity(key: u32) -> NewEntity {
        NewEntity {
            key,
            model_hash: 0xabcd,
            pos: [1.0, 0.0, 2.0],
            quat: [0.0, 0.0, 0.0, 1.0],
            name: "tinygeometry_tgr01_tgc02".into(),
        }
    }

    #[test]
    fn an_inserted_entity_lands_in_key_order_and_raises_every_count() {
        let out = insert_entity(&layer(), &entity(20), FLGS_TINY_GEOMETRY_OBJECT).unwrap();
        let r = read_layer_records(&out).unwrap();
        assert_eq!(r.names.iter().map(|x| x.0).collect::<Vec<_>>(), [10, 20, 30]);
        assert_eq!(r.names[1].1, "tinygeometry_tgr01_tgc02 0x00000014");
        assert_eq!(r.models[1], (20, 0xabcd));
        assert_eq!(r.transforms[1], (20, [1.0, 0.0, 2.0], [0.0, 0.0, 0.0, 1.0], [0; 6]));
        assert_eq!(r.flags.iter().map(|x| x.0).collect::<Vec<_>>(), [10, 20, 30]);
        assert_eq!(r.flags[1].1, FLGS_TINY_GEOMETRY_OBJECT);
        // and removing it again gives back the layer it was inserted into
        assert_eq!(remove_entity(&out, 20).unwrap(), layer());
    }

    #[test]
    fn a_key_the_layer_has_is_refused() {
        let e = insert_entity(&layer(), &entity(30), FLGS_TINY_GEOMETRY_OBJECT).unwrap_err();
        assert!(e.contains("already has an entity 0x0000001E"), "{e}");
        let e = remove_entity(&layer(), 99).unwrap_err();
        assert!(e.contains("no Name record"), "{e}");
    }

    #[test]
    fn the_tiny_geometry_object_state_is_bit_111_alone() {
        let set: Vec<usize> = (0..256).filter(|b| FLGS_TINY_GEOMETRY_OBJECT[b / 8] >> (b % 8) & 1 == 1).collect();
        assert_eq!(set, [111]);
    }

    #[test]
    fn replacing_an_entry_resizes_it_and_keeps_the_others() {
        let mut block = 2u32.to_le_bytes().to_vec();
        for (name, size) in [(1u32, 3u32), (2, 2)] {
            for w in [name, 0xE6B8_1A54, 7, size] {
                block.extend_from_slice(&w.to_le_bytes());
            }
        }
        block.extend_from_slice(&[1, 1, 1, 2, 2]);
        let out = replace_entry(&block, 0, &[9, 9, 9, 9, 9]).unwrap();
        let (n, e) = parse_block_entry_table(&out);
        assert_eq!((n, e[0].chunk_size, e[1].chunk_size, e[0].field_c), (2, 5, 2, 7));
        assert_eq!(&out[out.len() - 7..], &[9, 9, 9, 9, 9, 2, 2]);
        assert_eq!(find_entry(&out, 2, 0xE6B8_1A54).map(|(i, c)| (i, c.to_vec())), Some((1, vec![2, 2])));
    }

    /// The scaffold of [`layer`]: each COMP's `info` with its count zeroed, and its `schm`.
    fn scaffold() -> LayerScaffold {
        LayerScaffold::read([layer().as_slice()]).unwrap()
    }

    /// A layer of `rows` between `CHDR`/`enum` and `flgt`/`flgs`, its `flgs` holding `flags`.
    fn layer_of(rows: Vec<UcfxNode>, flags: &[u32]) -> Vec<u8> {
        let mut fl = (flags.len() as u32).to_le_bytes().to_vec();
        for k in flags {
            fl.extend_from_slice(&k.to_le_bytes());
            fl.extend_from_slice(&[7u8; 32]);
        }
        let mut all = vec![UcfxNode::leaf(*b"CHDR", vec![0; 8]), UcfxNode::leaf(*b"enum", vec![9; 4])];
        all.extend(rows);
        all.push(UcfxNode::leaf(*b"flgt", vec![0x4a, 0xbb, 0xda, 0xe9]));
        all.push(UcfxNode::leaf(*b"flgs", fl));
        write_ucfx_tree(&all)
    }

    #[test]
    fn the_scaffold_zeroes_each_count_and_refuses_two_that_differ() {
        let s = scaffold();
        assert_eq!(s.comps[1].0[b"ModelName".len() + 1 + 8..][..4], [0, 0, 0, 0]);
        assert_eq!(s.comps[2].1, vec![1, 2, 3, 4]);
        let mut other = comp("Transform", 0, Vec::new());
        other.children[1] = UcfxNode::leaf(*b"schm", vec![5]);
        let odd = layer_of(vec![other], &[]);
        let e = LayerScaffold::read([layer().as_slice(), odd.as_slice()]).unwrap_err();
        assert!(e.contains("Transform COMP different"), "{e}");
        let only_name = layer_of(vec![comp("Name", 0, Vec::new())], &[]);
        assert!(LayerScaffold::read([only_name.as_slice()]).unwrap_err().contains("no layer has a ModelName COMP"));
    }

    /// A layer without a `ModelName` COMP takes one, with no records, before `flgt`; its other
    /// rows keep their bytes, and an entity then inserts into all three.
    #[test]
    fn a_layer_without_a_model_comp_takes_one_and_then_the_entity() {
        let ai = comp("Ai", 1, 10u32.to_le_bytes().to_vec());
        let mut names = 10u32.to_le_bytes().to_vec();
        names.extend_from_slice(b"guard 0x0000000a\0\0");
        let tf = transform_record(10, [1.0, 2.0, 3.0], [0.0, 0.0, 0.0, 1.0]);
        let shipped = layer_of(vec![ai.clone(), comp("Name", 1, names.clone()), comp("Transform", 1, tf.clone())], &[10]);
        let out = with_comps(&shipped, &scaffold()).unwrap();
        let roots = crate::ucfx::parse_ucfx_tree(&out).unwrap();
        let tags: Vec<String> = roots
            .iter()
            .map(|n| match &n.tag {
                b"COMP" => String::from_utf8_lossy(n.children[0].body.as_deref().unwrap().split(|&b| b == 0).next().unwrap()).into_owned(),
                t => String::from_utf8_lossy(t).into_owned(),
            })
            .collect();
        assert_eq!(tags, ["CHDR", "enum", "Ai", "Name", "Transform", "ModelName", "flgt", "flgs"]);
        assert_eq!(roots[2], ai);
        let model = &roots[5].children;
        assert_eq!((model[0].body.as_deref(), model[2].body.as_deref()), (Some(scaffold().comps[1].0.as_slice()), Some(&[][..])));
        // A layer that has all three is given back as it was.
        assert_eq!(with_comps(&layer(), &scaffold()).unwrap(), layer());

        let placed = insert_entity(&out, &entity(20), FLGS_MODEL_PLACEMENT).unwrap();
        let r = read_layer_records(&placed).unwrap();
        assert_eq!(r.models, [(20, 0xabcd)]);
        assert_eq!(r.names.iter().map(|x| x.0).collect::<Vec<_>>(), [10, 20]);
        assert_eq!(r.flags.iter().map(|x| x.0).collect::<Vec<_>>(), [10, 20]);
        assert_eq!(r.flags[1].1, FLGS_MODEL_PLACEMENT);
    }

    /// A layer with no COMP at all (retail has nine) takes all three; one without `flgs` is
    /// refused.
    #[test]
    fn an_empty_layer_takes_all_three_comps() {
        let empty = layer_of(Vec::new(), &[]);
        let out = insert_entity(&with_comps(&empty, &scaffold()).unwrap(), &entity(5), FLGS_MODEL_PLACEMENT).unwrap();
        let r = read_layer_records(&out).unwrap();
        assert_eq!((r.names.len(), r.models.len(), r.transforms.len(), r.flags.len()), (1, 1, 1, 1));
        let no_flgs = write_ucfx_tree(&[UcfxNode::leaf(*b"CHDR", vec![0; 8]), UcfxNode::leaf(*b"flgt", vec![0; 4])]);
        assert!(with_comps(&no_flgs, &scaffold()).unwrap_err().contains("no flgs"));
    }

    /// A new layer given two entities, the larger key first, one named bare and one suffixed, reads
    /// back as exactly those two in key order, with a clean CSUM; an empty bare name is refused.
    #[test]
    fn a_new_layer_takes_a_suffixed_and_a_bare_named_entity() {
        let fresh = empty_layer(&layer(), &scaffold()).unwrap();
        let mut spawn = entity(0x00E0_0002);
        spawn.name = "PlayerLocation_Start".into();
        spawn.pos = [3.0, -13.5, 4.0];
        let mut building = entity(0x00E0_0001);
        building.name = "pydowntown_bld_apartment04".into();
        building.model_hash = 0x8B8D_5168;
        let one = insert_entity_as(&fresh, &spawn, StoredName::Bare, FLGS_MODEL_PLACEMENT).unwrap();
        let out = insert_entity(&one, &building, FLGS_MODEL_PLACEMENT).unwrap();
        assert!(crate::ucfx::verify_ucfx_container(&out, "new layer", crate::types::TYPE_HASH_LAYER).is_none());
        assert_eq!(&out[out.len() - 8..out.len() - 4], b"CSUM");
        assert_eq!(
            u32::from_le_bytes(out[out.len() - 4..].try_into().unwrap()),
            crc32_mercs2(&out[..out.len() - 8])
        );
        let r = read_layer_records(&out).unwrap();
        assert_eq!(
            r.names,
            [(0x00E0_0001, "pydowntown_bld_apartment04 0x00e00001".to_string()), (0x00E0_0002, "PlayerLocation_Start".to_string())]
        );
        assert_eq!(r.models, [(0x00E0_0001, 0x8B8D_5168), (0x00E0_0002, 0xabcd)]);
        assert_eq!(r.transforms[1], (0x00E0_0002, [3.0, -13.5, 4.0], [0.0, 0.0, 0.0, 1.0], [0; 6]));
        assert_eq!(r.flags.iter().map(|f| (f.0, f.1)).collect::<Vec<_>>(), [(0x00E0_0001, FLGS_MODEL_PLACEMENT), (0x00E0_0002, FLGS_MODEL_PLACEMENT)]);
        spawn.name.clear();
        let e = insert_entity_as(&fresh, &spawn, StoredName::Bare, FLGS_MODEL_PLACEMENT).unwrap_err();
        assert!(e.contains("bare name must be non-empty"), "{e}");
    }

    /// A layer given a model entity and then a terrain cell takes a `TerrainObject` COMP before its
    /// `flgt` and reads back as both: the cell's `Name`, `TerrainObject`, `Transform` (with its tail)
    /// and `flgs` records, no `ModelName` record, and `load_terrain_tiles` finds the tile. A second
    /// cell goes into the same COMP in key order; a key the layer has is refused either way.
    #[test]
    fn a_terrain_cell_round_trips_beside_a_model_entity() {
        let mut info = b"TerrainObject\0".to_vec();
        for w in [0x6C82_EBE5u32, 0, 7, 0] {
            info.extend_from_slice(&w.to_le_bytes());
        }
        let schm = vec![1, 0, 0, 0, 4, 0, 0, 0];
        let shipped = layer_of(vec![comp("Name", 0, Vec::new()), UcfxNode::marker(
            *b"COMP",
            vec![UcfxNode::leaf(*b"info", info.clone()), UcfxNode::leaf(*b"schm", schm.clone()), UcfxNode::leaf(*b"data", Vec::new())],
        )], &[]);
        let tcomp = comp_scaffold([shipped.as_slice()], TERRAIN_COMP).unwrap();
        assert_eq!(&tcomp.0[b"TerrainObject".len() + 1 + 8..][..4], [0, 0, 0, 0]);
        assert_eq!(tcomp.1, schm);
        assert!(comp_scaffold([layer().as_slice()], TERRAIN_COMP).unwrap_err().contains("no layer has a TerrainObject COMP"));

        let fresh = empty_layer(&layer(), &scaffold()).unwrap();
        let one = insert_entity(&fresh, &entity(0x00E0_0001), FLGS_MODEL_PLACEMENT).unwrap();
        let state = FLGS_TERRAIN_OBJECT;
        let set: Vec<usize> = (0..256).filter(|b| state[b / 8] >> (b % 8) & 1 == 1).collect();
        assert_eq!(set, [213]);
        let cell = NewTerrain {
            key: 0x00E0_0003,
            terrainmesh_hash: 0xA241_BC0C,
            pos: [2600.0, 0.0, -1000.0],
            quat: [0.0, 0.0, 0.0, 1.0],
            tail: [0x11, 0x69, 0x00, 0x80, 0x00, 0x00],
            name: "playground_terrain".into(),
        };
        let out = insert_terrain(&one, &cell, StoredName::Suffixed, &tcomp, state).unwrap();
        assert!(crate::ucfx::verify_ucfx_container(&out, "terrain layer", crate::types::TYPE_HASH_LAYER).is_none());
        assert_eq!(u32::from_le_bytes(out[out.len() - 4..].try_into().unwrap()), crc32_mercs2(&out[..out.len() - 8]));
        let roots = crate::ucfx::parse_ucfx_tree(&out).unwrap();
        assert_eq!(roots.iter().position(|n| &n.tag == b"flgt").unwrap() - 1, comp_nodes(&roots, TERRAIN_COMP).unwrap());
        assert_eq!(read_terrain_records(&out).unwrap(), [(0x00E0_0003, 0xA241_BC0C)]);
        let r = read_layer_records(&out).unwrap();
        assert_eq!(r.names[1], (0x00E0_0003, "playground_terrain 0x00e00003".to_string()));
        assert_eq!(r.models, [(0x00E0_0001, 0xabcd)]);
        assert_eq!(r.transforms[1], (0x00E0_0003, [2600.0, 0.0, -1000.0], [0.0, 0.0, 0.0, 1.0], cell.tail));
        assert_eq!(r.flags.iter().map(|f| (f.0, f.1)).collect::<Vec<_>>(), [(0x00E0_0001, FLGS_MODEL_PLACEMENT), (0x00E0_0003, state)]);
        let block = append_entry(&0u32.to_le_bytes(), 1, crate::types::TYPE_HASH_LAYER, &out).unwrap();
        let tiles = crate::placement::load_terrain_tiles(&block).unwrap();
        assert_eq!(tiles.len(), 1);
        assert_eq!((tiles[0].key, tiles[0].terrainmesh_hash, tiles[0].pos, tiles[0].quat), (cell.key, cell.terrainmesh_hash, cell.pos, cell.quat));

        let mut second = cell.clone();
        second.key = 0x00E0_0002;
        second.terrainmesh_hash = 0x1234_5678;
        let two = insert_terrain(&out, &second, StoredName::Suffixed, &tcomp, state).unwrap();
        assert_eq!(read_terrain_records(&two).unwrap(), [(0x00E0_0002, 0x1234_5678), (0x00E0_0003, 0xA241_BC0C)]);
        let e = insert_terrain(&out, &cell, StoredName::Suffixed, &tcomp, state).unwrap_err();
        assert!(e.contains("already has an entity 0x00E00003"), "{e}");
        let e = insert_terrain(&out, &NewTerrain { key: 0x00E0_0001, ..cell.clone() }, StoredName::Suffixed, &tcomp, state).unwrap_err();
        assert!(e.contains("already has an entity 0x00E00001"), "{e}");
        let e = insert_entity(&out, &entity(0x00E0_0003), FLGS_MODEL_PLACEMENT).unwrap_err();
        assert!(e.contains("already has an entity 0x00E00003"), "{e}");
        let e = insert_terrain(&one, &cell, StoredName::Suffixed, &scaffold().comps[0], state).unwrap_err();
        assert!(e.contains("does not name TerrainObject"), "{e}");
    }

    /// A new layer keeps the carrier's `CHDR`, `enum` and `flgt`, drops its COMPs and records, and
    /// appended to a block is its last entry.
    #[test]
    fn an_empty_layer_is_built_on_the_carriers_shared_rows() {
        let c = layer();
        let fresh = empty_layer(&c, &scaffold()).unwrap();
        let r = read_layer_records(&fresh).unwrap();
        assert!(r.names.is_empty() && r.models.is_empty() && r.transforms.is_empty() && r.flags.is_empty());
        let roots = crate::ucfx::parse_ucfx_tree(&fresh).unwrap();
        let shipped = crate::ucfx::parse_ucfx_tree(&c).unwrap();
        for tag in [b"CHDR", b"enum", b"flgt"] {
            let body = |rs: &[UcfxNode]| rs.iter().find(|n| &n.tag == tag).and_then(|n| n.body.clone());
            assert_eq!(body(&roots), body(&shipped));
        }
        let odd = write_ucfx_tree(&[UcfxNode::leaf(*b"CHDR", vec![0; 8]), UcfxNode::leaf(*b"UNIQ", vec![0; 4])]);
        assert!(empty_layer(&odd, &scaffold()).unwrap_err().contains("\"UNIQ\" row"));

        let mut block = 1u32.to_le_bytes().to_vec();
        for w in [1u32, 0xE6B8_1A54, 7, c.len() as u32] {
            block.extend_from_slice(&w.to_le_bytes());
        }
        block.extend_from_slice(&c);
        let out = append_entry(&block, 2, 0xE6B8_1A54, &fresh).unwrap();
        assert_eq!(find_entry(&out, 2, 0xE6B8_1A54).map(|(i, b)| (i, b.to_vec())), Some((1, fresh.clone())));
        assert_eq!(find_entry(&out, 1, 0xE6B8_1A54).map(|(i, b)| (i, b.to_vec())), Some((0, c)));
        assert!(append_entry(&out[..out.len() - 1], 3, 0xE6B8_1A54, &fresh).unwrap_err().contains("cover"));
    }
}
