//! Mercenaries 2 world-placement loader (`layers_static`, WAD block index 29).
//!
//! Ports `tools/placement_extractor.py` (the layers_static path only). See
//! `docs/placement_data_format.md` §2. Iterates all 173 UCFX sub-blocks, walks
//! each CHDR/COMP chunk table (generalising `terrain::read_lrterrain_object_records`),
//! and pulls every `Transform` + `Name` COMP, matching them by u32 entity key.
//!
//! Coordinates stay ENTIRELY in native game space (left-handed, +Y up). The
//! Python reference contains UE/glTF coordinate flips — those are NOT ported.
//!
//! Input: `layers_static_block` — decompressed `layers_static_P000_Q3` block:
//! 173 UCFX sub-blocks; each has a CHDR chunk table of COMP components whose
//! `info`/`data` child offsets are RELATIVE to `data_area_start`.

const CHUNK_HDR: usize = 20;

/// One world placement: entity key, optional name, world position + rotation
/// quaternion, and the sub-block it came from.
#[derive(Debug, Clone)]
pub struct Placement {
    pub key: u32,
    pub name: Option<String>,
    pub pos: [f32; 3],
    pub quat: [f32; 4],
    pub sub_block: u16,
}

fn read_u32_le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn read_f32_le(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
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

/// One COMP component within a sub-block: its `info` type name and the absolute
/// byte span of its `data` child.
struct CompChild {
    info_name: Option<String>,
    data: Option<(usize, usize)>,
}

/// Public COMP inventory record for a single COMP in a sub-block: its `info`
/// type name, the payload stride declared by its `schm` child (bytes after the
/// entity key; total record stride = 4 + payload_stride), and the absolute byte
/// span of its `data` child inside the whole block buffer.
#[derive(Debug, Clone)]
pub struct CompInfo {
    pub sub_block: u16,
    pub info_name: Option<String>,
    pub payload_stride: Option<u32>,
    pub data_off: Option<usize>,
    pub data_size: Option<usize>,
}

/// The `Transform` COMP record stride: `u32 key + XYZ + pad + quat(xyzw) + 6-byte tail`. Established
/// empirically, NOT from the `schm` word — see `tests/placement_roundtrip_survey.rs`, which found the
/// schema stride reads 52 while the operative record is 42 (100,491 records tiled and cross-checked).
pub const TRANSFORM_STRIDE: usize = 42;
/// The `ModelName` COMP record stride: `u32 entity_key + u32 model_hash`.
pub const MODELNAME_STRIDE: usize = 8;

/// Patch a `Transform` record's position and/or rotation IN PLACE, matched by entity `key`.
///
/// This is the write half the survey proved bounded: it rewrites only the pos (`+4/+8/+12`) and quat
/// (`+20..+32`) fields, leaving the `+16` pad, the `+36` tail, and every other byte exactly where they
/// were — so a no-op reproduces the block, and an edit changes nothing but the two fields. Returns
/// the number of records patched (0 if the key is not a placement in this block).
pub fn patch_transform(
    block: &mut [u8],
    key: u32,
    pos: Option<[f32; 3]>,
    quat: Option<[f32; 4]>,
) -> usize {
    RecordIndex::read(block).patch_transform(block, key, pos, quat)
}

/// Patch a `ModelName` record's `model_hash` IN PLACE, matched by entity `key` — the reskin edit
/// (point a placed entity at a different model). Returns the number of records patched.
pub fn patch_model(block: &mut [u8], key: u32, model_hash: u32) -> usize {
    RecordIndex::read(block).patch_model(block, key, model_hash)
}

/// The byte offset of every `Transform` and `ModelName` record of a block, by entity key, read in
/// one walk. [`patch_transform`] and [`patch_model`] rewrite fields inside a record and never move
/// one, so an index read once serves every patch of the same block.
#[derive(Debug, Clone, Default)]
pub struct RecordIndex {
    transforms: std::collections::HashMap<u32, Vec<usize>>,
    models: std::collections::HashMap<u32, Vec<usize>>,
}

impl RecordIndex {
    pub fn read(block: &[u8]) -> RecordIndex {
        let mut index = RecordIndex::default();
        for c in comp_inventory(block) {
            let (Some(off), Some(size)) = (c.data_off, c.data_size) else { continue };
            let (stride, into) = match c.info_name.as_deref() {
                Some("Transform") => (TRANSFORM_STRIDE, &mut index.transforms),
                Some("ModelName") => (MODELNAME_STRIDE, &mut index.models),
                _ => continue,
            };
            let mut o = off;
            while o + stride <= off + size && o + stride <= block.len() {
                into.entry(read_u32_le(block, o)).or_default().push(o);
                o += stride;
            }
        }
        index
    }

    /// [`patch_transform`] on the block this index was read from.
    pub fn patch_transform(&self, block: &mut [u8], key: u32, pos: Option<[f32; 3]>, quat: Option<[f32; 4]>) -> usize {
        let spans = self.transforms.get(&key).map(Vec::as_slice).unwrap_or_default();
        for o in spans {
            if let Some(p) = pos {
                block[o + 4..o + 8].copy_from_slice(&p[0].to_le_bytes());
                block[o + 8..o + 12].copy_from_slice(&p[1].to_le_bytes());
                block[o + 12..o + 16].copy_from_slice(&p[2].to_le_bytes());
            }
            if let Some(q) = quat {
                block[o + 20..o + 24].copy_from_slice(&q[0].to_le_bytes());
                block[o + 24..o + 28].copy_from_slice(&q[1].to_le_bytes());
                block[o + 28..o + 32].copy_from_slice(&q[2].to_le_bytes());
                block[o + 32..o + 36].copy_from_slice(&q[3].to_le_bytes());
            }
        }
        spans.len()
    }

    /// [`patch_model`] on the block this index was read from.
    pub fn patch_model(&self, block: &mut [u8], key: u32, model_hash: u32) -> usize {
        let spans = self.models.get(&key).map(Vec::as_slice).unwrap_or_default();
        for o in spans {
            block[o + 4..o + 8].copy_from_slice(&model_hash.to_le_bytes());
        }
        spans.len()
    }

    /// The byte offset of each `Transform` and `ModelName` record of `key`.
    pub fn offsets(&self, key: u32) -> impl Iterator<Item = usize> + '_ {
        [&self.transforms, &self.models].into_iter().filter_map(move |m| m.get(&key)).flatten().copied()
    }
}

/// Recompute the `CSUM` trailer of each container of `block` (a decompressed block: its entry table,
/// then its containers) that holds one of the byte offsets `at`: CRC-32 ([`crate::crc32::crc32_mercs2`])
/// of the container's bytes before its `CSUM` tag. The patches above write fields inside a container
/// and leave its trailer as it was; a block that ships needs this after them. Returns how many
/// trailers were written. An offset outside every container, or a container with no `CSUM` trailer,
/// is an error.
pub fn reseal(block: &mut [u8], at: &std::collections::BTreeSet<usize>) -> Result<usize, String> {
    let spans = crate::ucfx::block_chunk_spans(block)?;
    let mut sealed = 0;
    let mut left: std::collections::BTreeSet<usize> = at.clone();
    for (i, (_, r)) in spans.iter().enumerate() {
        let inside: Vec<usize> = left.range(r.clone()).copied().collect();
        if inside.is_empty() {
            continue;
        }
        for o in &inside {
            left.remove(o);
        }
        let tag = r.end.checked_sub(8).filter(|&t| t >= r.start && &block[t..t + 4] == b"CSUM").ok_or_else(|| {
            format!("entry {i} (bytes {}..{}) ends in no CSUM trailer", r.start, r.end)
        })?;
        let sum = crate::crc32::crc32_mercs2(&block[r.start..tag]);
        block[tag + 4..tag + 8].copy_from_slice(&sum.to_le_bytes());
        sealed += 1;
    }
    match left.first() {
        Some(o) => Err(format!("byte {o} is in no container of the block")),
        None => Ok(sealed),
    }
}

/// Enumerate EVERY COMP across every UCFX sub-block of a decompressed block (both
/// `layers_static` and `vz_state`-style overlay blocks use the same UCFX/CHDR/COMP
/// layout with data-relative child offsets). Reports each COMP's info type-name,
/// `schm` payload stride, and data span. Used by the `--comp-probe`.
pub fn comp_inventory(block: &[u8]) -> Vec<CompInfo> {
    let ucfx_positions = find_all(block, b"UCFX");
    let mut out = Vec::new();
    for (si, &ucfx_pos) in ucfx_positions.iter().enumerate() {
        let block_end = if si + 1 < ucfx_positions.len() {
            ucfx_positions[si + 1]
        } else {
            block.len()
        };
        for c in walk_sub_block_comps_full(block, ucfx_pos, block_end) {
            out.push(CompInfo {
                sub_block: si as u16,
                info_name: c.info_name,
                payload_stride: c.payload_stride,
                data_off: c.data.map(|(o, _)| o),
                data_size: c.data.map(|(_, s)| s),
            });
        }
    }
    out
}

/// Like `walk_sub_block_comps` but also captures each COMP's `schm` payload
/// stride (`schm[4:8]` per docs §2.6).
struct CompChildFull {
    info_name: Option<String>,
    payload_stride: Option<u32>,
    data: Option<(usize, usize)>,
}

fn walk_sub_block_comps_full(data: &[u8], ucfx_pos: usize, block_end: usize) -> Vec<CompChildFull> {
    let mut out = Vec::new();
    if ucfx_pos + 8 > data.len() {
        return out;
    }
    let ucfx_size = read_u32_le(data, ucfx_pos + 4) as usize;
    let search_end = (ucfx_pos + ucfx_size + 200).min(data.len());
    let chdr_pos = match data[ucfx_pos..search_end]
        .windows(4)
        .position(|w| w == b"CHDR")
    {
        Some(p) => ucfx_pos + p,
        None => return out,
    };
    if chdr_pos + 20 > data.len() {
        return out;
    }
    let chdr_entries = read_u32_le(data, chdr_pos + 12) as usize;

    let mut pos = chdr_pos + 20;
    let mut chunks: Vec<(Vec<u8>, Vec<([u8; 4], usize, usize)>)> = Vec::new();
    for _ in 0..chdr_entries {
        if pos + CHUNK_HDR > block_end {
            break;
        }
        let tag = &data[pos..pos + 4];
        if tag != b"COMP" && tag != b"enum" && tag != b"flgt" && tag != b"flgs" {
            break;
        }
        let num_children = read_u32_le(data, pos + 16) as usize;
        let mut children = Vec::with_capacity(num_children);
        let mut child_pos = pos + CHUNK_HDR;
        for _ in 0..num_children {
            if child_pos + CHUNK_HDR > block_end {
                break;
            }
            let mut ctag = [0u8; 4];
            ctag.copy_from_slice(&data[child_pos..child_pos + 4]);
            let coff = read_u32_le(data, child_pos + 4) as usize;
            let csz = read_u32_le(data, child_pos + 8) as usize;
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
        let mut payload_stride: Option<u32> = None;
        let mut data_child: Option<(usize, usize)> = None;
        for (ctag, coff, csz) in children {
            let abs_off = data_area_start + coff;
            if ctag == b"info" && abs_off + csz <= data.len() {
                let raw = &data[abs_off..abs_off + csz];
                if let Some(nul) = raw.iter().position(|&b| b == 0) {
                    if nul > 0 {
                        info_name = Some(String::from_utf8_lossy(&raw[..nul]).into_owned());
                    }
                }
            } else if ctag == b"schm" && abs_off + 8 <= data.len() {
                payload_stride = Some(read_u32_le(data, abs_off + 4));
            } else if ctag == b"data" {
                data_child = Some((abs_off, *csz));
            }
        }
        out.push(CompChildFull {
            info_name,
            payload_stride,
            data: data_child,
        });
    }
    out
}

/// Walk one UCFX sub-block's CHDR chunk table and return every COMP's info-name
/// + data span. Generalises `terrain::read_lrterrain_object_records`: instead of
/// stopping at `LowResTerrainObject`, it collects ALL COMPs. COMP child offsets
/// are relative to `data_area_start` (the end of the chunk descriptor table).
fn walk_sub_block_comps(data: &[u8], ucfx_pos: usize, block_end: usize) -> Vec<CompChild> {
    let mut out = Vec::new();
    if ucfx_pos + 8 > data.len() {
        return out;
    }
    let ucfx_size = read_u32_le(data, ucfx_pos + 4) as usize;

    // CHDR chunk within this sub-block.
    let search_end = (ucfx_pos + ucfx_size + 200).min(data.len());
    let chdr_pos = match data[ucfx_pos..search_end]
        .windows(4)
        .position(|w| w == b"CHDR")
    {
        Some(p) => ucfx_pos + p,
        None => return out,
    };
    if chdr_pos + 20 > data.len() {
        return out;
    }
    let chdr_entries = read_u32_le(data, chdr_pos + 12) as usize;

    // Walk the CHDR chunk table: COMP/enum/flgt/flgs rows, each with children.
    let mut pos = chdr_pos + 20;
    let mut chunks: Vec<(Vec<u8>, Vec<([u8; 4], usize, usize)>)> = Vec::new();
    for _ in 0..chdr_entries {
        if pos + CHUNK_HDR > block_end {
            break;
        }
        let tag = &data[pos..pos + 4];
        if tag != b"COMP" && tag != b"enum" && tag != b"flgt" && tag != b"flgs" {
            break;
        }
        let num_children = read_u32_le(data, pos + 16) as usize;
        let mut children = Vec::with_capacity(num_children);
        let mut child_pos = pos + CHUNK_HDR;
        for _ in 0..num_children {
            if child_pos + CHUNK_HDR > block_end {
                break;
            }
            let mut ctag = [0u8; 4];
            ctag.copy_from_slice(&data[child_pos..child_pos + 4]);
            let coff = read_u32_le(data, child_pos + 4) as usize;
            let csz = read_u32_le(data, child_pos + 8) as usize;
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
            if ctag == b"info" && abs_off + csz <= data.len() {
                let raw = &data[abs_off..abs_off + csz];
                if let Some(nul) = raw.iter().position(|&b| b == 0) {
                    if nul > 0 {
                        info_name = Some(String::from_utf8_lossy(&raw[..nul]).into_owned());
                    }
                }
            } else if ctag == b"data" {
                data_child = Some((abs_off, *csz));
            }
        }
        out.push(CompChild {
            info_name,
            data: data_child,
        });
    }
    out
}

/// Parse a `Transform` COMP `data` blob into (key -> (pos, quat)) records.
/// Each record is 42 bytes: u32 key + XYZ + pad + quat(xyzw) + 6-byte tail.
fn parse_transform_records(data: &[u8], off: usize, size: usize) -> Vec<(u32, [f32; 3], [f32; 4])> {
    const STRIDE: usize = 42;
    let mut out = Vec::new();
    let n = size / STRIDE;
    for i in 0..n {
        let r = off + i * STRIDE;
        if r + STRIDE > data.len() {
            break;
        }
        let key = read_u32_le(data, r);
        let pos = [
            read_f32_le(data, r + 4),
            read_f32_le(data, r + 8),
            read_f32_le(data, r + 12),
        ];
        let quat = [
            read_f32_le(data, r + 20),
            read_f32_le(data, r + 24),
            read_f32_le(data, r + 28),
            read_f32_le(data, r + 32),
        ];
        out.push((key, pos, quat));
    }
    out
}

/// Parse a `Transform` COMP `data` blob into `(key, Parent)`: the `Parent` field (`0x79450675`,
/// payload `+0x20` = record `+0x24`) is the entity's worldentity template, 0 for none
/// (`docs/placement_data_format.md` §2.5).
fn parse_transform_parents(data: &[u8], off: usize, size: usize) -> Vec<(u32, u32)> {
    const STRIDE: usize = 42;
    let mut out = Vec::new();
    for i in 0..size / STRIDE {
        let r = off + i * STRIDE;
        if r + STRIDE > data.len() {
            break;
        }
        out.push((read_u32_le(data, r), read_u32_le(data, r + 36)));
    }
    out
}

/// Every placed entity's template (`Transform.Parent`) in a decompressed placement block, by entity
/// key; entities with no template (`Parent` 0) are left out. Retail resolves a placed entity's
/// components through it (`FUN_00649a80`), so an entity carries its template's records — e.g. the
/// `PopulationSimpleSpawner`s of the template it was placed from.
pub fn transform_parents(block: &[u8]) -> std::collections::HashMap<u32, u32> {
    let ucfx_positions = find_all(block, b"UCFX");
    let mut out = std::collections::HashMap::new();
    for (si, &ucfx_pos) in ucfx_positions.iter().enumerate() {
        let block_end = ucfx_positions.get(si + 1).copied().unwrap_or(block.len());
        for c in walk_sub_block_comps_full(block, ucfx_pos, block_end) {
            let (Some("Transform"), Some((off, size))) = (c.info_name.as_deref(), c.data) else { continue };
            for (k, parent) in parse_transform_parents(block, off, size) {
                if parent != 0 {
                    out.entry(k).or_insert(parent);
                }
            }
        }
    }
    out
}

/// One placed entity: every `Transform` record of a placement block is one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedEntity {
    pub key: u32,
    pub pos: [f32; 3],
    pub quat: [f32; 4],
    /// `Transform.Parent`: the worldentity template, 0 for none.
    pub parent: u32,
    /// The record's trailing u16 (`+0x28`): the Transform reader `FUN_0063D7C0` (`0x63D886..0x63D8EE`)
    /// spreads it over SceneObject `+0x1A` (bit 9 → bit 2, bits 0..3 → bits 4..7) and `+0x1B`
    /// (`0x40 | bit10 << 5 | bit8 << 4 | bits 7..4`).
    pub flags: u16,
    /// The entity has its own `TerrainObject` or `LowResTerrainObject` record.
    pub terrain: bool,
    /// Its `LowResTerrainObject` payload word 0: the low-res tile mesh (asset type `0x1602815C`).
    pub low_res_mesh: Option<u32>,
}

impl PlacedEntity {
    /// SceneObject `+0x1A` bit 2 (from Transform flag bit 9).
    pub const NON_STATIC_FLAG: u16 = 0x200;

    /// Whether retail registers the entity in the hibernation grid as static (`FUN_00516280`): not
    /// terrain and SceneObject `+0x1A` bit 2 clear ([`docs/reverse_engineer/hibernation_grid.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/hibernation_grid.md) §2).
    pub fn is_static(&self) -> bool {
        !self.terrain && self.flags & Self::NON_STATIC_FLAG == 0
    }
}

/// Every placed entity of a decompressed placement block, in data order. A `Transform` data chunk
/// that does not divide into 42-byte records, or a key with two `Transform` records, is an error.
pub fn placed_entities(block: &[u8]) -> Result<Vec<PlacedEntity>, String> {
    const STRIDE: usize = 42;
    let ucfx_positions = find_all(block, b"UCFX");
    let mut out = Vec::new();
    let mut terrain = std::collections::HashSet::new();
    let mut low_res = std::collections::HashMap::new();
    for (si, &ucfx_pos) in ucfx_positions.iter().enumerate() {
        let block_end = ucfx_positions.get(si + 1).copied().unwrap_or(block.len());
        for c in walk_sub_block_comps_full(block, ucfx_pos, block_end) {
            let Some((off, size)) = c.data else { continue };
            match c.info_name.as_deref() {
                Some("Transform") => {
                    if size % STRIDE != 0 || off + size > block.len() {
                        return Err(format!("sub-block {si}: Transform data of {size} bytes at {off} is not whole {STRIDE}-byte records"));
                    }
                    let parents = parse_transform_parents(block, off, size);
                    for (i, ((key, pos, quat), (_, parent))) in parse_transform_records(block, off, size).into_iter().zip(parents).enumerate() {
                        let r = off + i * STRIDE;
                        let flags = u16::from_le_bytes([block[r + 40], block[r + 41]]);
                        out.push(PlacedEntity { key, pos, quat, parent, flags, terrain: false, low_res_mesh: None });
                    }
                }
                Some(name @ ("TerrainObject" | "LowResTerrainObject")) => {
                    let stride = 4 + c.payload_stride.ok_or_else(|| format!("sub-block {si}: {name} has no schm"))? as usize;
                    if size % stride != 0 || off + size > block.len() || stride < 8 {
                        return Err(format!("sub-block {si}: {name} data of {size} bytes at {off} is not whole {stride}-byte records"));
                    }
                    for i in 0..size / stride {
                        let r = off + i * stride;
                        terrain.insert(read_u32_le(block, r));
                        if name == "LowResTerrainObject" && low_res.insert(read_u32_le(block, r), read_u32_le(block, r + 4)).is_some() {
                            return Err(format!("entity 0x{:08X} has two LowResTerrainObject records", read_u32_le(block, r)));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    for e in &mut out {
        if !seen.insert(e.key) {
            return Err(format!("entity 0x{:08X} has two Transform records", e.key));
        }
        e.terrain = terrain.contains(&e.key);
        e.low_res_mesh = low_res.get(&e.key).copied();
    }
    Ok(out)
}

/// Parse a `Name` COMP `data` blob into (key -> name) records. Each record is
/// `[u32 key][ascii "EntityName 0xKEY"][NUL][u8 flag]`; the stored string is the full
/// `"Name 0xHEXID"` — we keep the bare name portion (before the trailing hex id). A record with an
/// empty string yields no name.
///
/// The flag is ONE byte: `0x00` in most Name COMPs, `0x01` in the locator/starter-name COMP
/// (sub-block 33: `PmcCon001_Start1`, `Starter_*`, …). The next record's key starts right after it,
/// and a key's low byte can itself be `0x00` (`vz_state_pmccon004` places `0x00105200` "VZ Heavy
/// (RPG)" right after a `0x00` flag), so nothing past the flag is skipped. Measured over every Name
/// COMP of retail `vz.wad`'s 923 layers: this layout consumes each one exactly, with every flag
/// `0x00` or `0x01`.
fn parse_name_records(data: &[u8], off: usize, size: usize) -> Vec<(u32, String)> {
    parse_raw_name_records(data, off, size)
        .into_iter()
        .map(|(k, s)| match s.rfind(" 0x") {
            Some(i) => (k, s[..i].to_string()),
            None => (k, s),
        })
        .collect()
}

/// Every placed entity's `Name` string as stored — `"<name> 0x<KEY>"`, or a bare name for the
/// suffix-less ones — by entity key, in data order. Retail's name index registers exactly this string
/// (`Pg.GetGuidByName`, [`docs/reverse_engineer/object_entity_core_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/object_entity_core_code_map.md) §4.0).
pub fn placed_names(block: &[u8]) -> Vec<(u32, String)> {
    let ucfx_positions = find_all(block, b"UCFX");
    let mut out = Vec::new();
    for (si, &ucfx_pos) in ucfx_positions.iter().enumerate() {
        let block_end = ucfx_positions.get(si + 1).copied().unwrap_or(block.len());
        for c in walk_sub_block_comps_full(block, ucfx_pos, block_end) {
            if let (Some("Name"), Some((off, size))) = (c.info_name.as_deref(), c.data) {
                out.extend(parse_raw_name_records(block, off, size));
            }
        }
    }
    out
}

/// [`parse_name_records`] without stripping the ` 0x<KEY>` suffix.
fn parse_raw_name_records(data: &[u8], off: usize, size: usize) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    if off + size > data.len() {
        return out;
    }
    let blob = &data[off..off + size];
    let mut p = 0usize;
    while p + 4 < blob.len() {
        let key = u32::from_le_bytes([blob[p], blob[p + 1], blob[p + 2], blob[p + 3]]);
        p += 4;
        // The string runs to the next NUL.
        let start = p;
        while p < blob.len() && blob[p] != 0 {
            p += 1;
        }
        let s = String::from_utf8_lossy(&blob[start..p]).into_owned();
        // Past the NUL and the one flag byte.
        p += 2;
        if s.is_empty() {
            continue;
        }
        out.push((key, s));
    }
    out
}

/// Every entity key present in a decompressed placement block — the union of the
/// `Transform`, `ModelName` and `Name` COMP keys across all UCFX sub-blocks. Used
/// when authoring new placements to allocate fresh, non-colliding entity keys.
pub fn entity_key_set(block: &[u8]) -> std::collections::HashSet<u32> {
    let ucfx_positions = find_all(block, b"UCFX");
    let mut keys = std::collections::HashSet::new();
    for (si, &ucfx_pos) in ucfx_positions.iter().enumerate() {
        let block_end = if si + 1 < ucfx_positions.len() {
            ucfx_positions[si + 1]
        } else {
            block.len()
        };
        for c in walk_sub_block_comps_full(block, ucfx_pos, block_end) {
            let Some((off, size)) = c.data else { continue };
            match c.info_name.as_deref() {
                Some("Transform") => {
                    for (k, _, _) in parse_transform_records(block, off, size) {
                        keys.insert(k);
                    }
                }
                Some("ModelName") => {
                    for (k, _) in parse_model_name_records(block, off, size) {
                        keys.insert(k);
                    }
                }
                Some("Name") => {
                    for (k, _) in parse_name_records(block, off, size) {
                        keys.insert(k);
                    }
                }
                _ => {}
            }
        }
    }
    keys
}

/// Load all world placements from a decompressed `layers_static` block.
///
/// Iterates every UCFX sub-block, walks its COMP table, matches `Name` COMP
/// records to `Transform` COMP records by u32 entity key (within the sub-block),
/// and emits one `Placement` per Transform record. No coordinate flips.
pub fn load_placements(layers_static_block: &[u8]) -> Result<Vec<Placement>, String> {
    let ucfx_positions = find_all(layers_static_block, b"UCFX");
    if ucfx_positions.is_empty() {
        return Err("no UCFX sub-blocks found in layers_static".into());
    }

    // Two passes so names match transforms by entity key GLOBALLY, not per sub-block: a locator's
    // `Name` COMP and its `Transform` COMP can live in DIFFERENT UCFX sub-blocks (verified: contract
    // start locators like `PmcCon001_Start1` split this way — the per-sub-block match dropped their
    // name/position). Entity keys are globally unique within `layers_static` (the same key cross-refs
    // vz_state overlays), so a global key→name map is correct.
    let mut names: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
    let mut transforms: Vec<(u16, u32, [f32; 3], [f32; 4])> = Vec::new();
    for (si, &ucfx_pos) in ucfx_positions.iter().enumerate() {
        let block_end = if si + 1 < ucfx_positions.len() {
            ucfx_positions[si + 1]
        } else {
            layers_static_block.len()
        };
        for c in &walk_sub_block_comps(layers_static_block, ucfx_pos, block_end) {
            let Some((off, size)) = c.data else { continue };
            match c.info_name.as_deref() {
                Some("Transform") => {
                    for (k, pos, quat) in parse_transform_records(layers_static_block, off, size) {
                        transforms.push((si as u16, k, pos, quat));
                    }
                }
                Some("Name") => {
                    for (k, n) in parse_name_records(layers_static_block, off, size) {
                        names.entry(k).or_insert(n);
                    }
                }
                _ => {}
            }
        }
    }

    let out: Vec<Placement> = transforms
        .into_iter()
        .map(|(sub_block, key, pos, quat)| Placement {
            key,
            name: names.get(&key).cloned(),
            pos,
            quat,
            sub_block,
        })
        .collect();

    if out.is_empty() {
        return Err("no Transform COMP records found in layers_static".into());
    }
    Ok(out)
}

/// Parse a `{u32 entity_key, u32 asset_hash}` COMP (8-byte records) — `TerrainObject` (the asset is a
/// `0x7C569307` terrainmesh) and `ScrubObject` (a `0x600B904E` ground-cover package) both have this
/// shape. Join with the entity's `Transform` (same key) for the world placement — this is how the 400
/// hi-res terrain tiles are positioned (the c3 cell-id in the block NAME is unrelated to the tile's
/// world position).
fn parse_terrain_object_records(data: &[u8], off: usize, size: usize) -> Vec<(u32, u32)> {
    const STRIDE: usize = 8;
    let mut out = Vec::new();
    if off + size > data.len() {
        return out;
    }
    let n = size / STRIDE;
    for i in 0..n {
        let r = off + i * STRIDE;
        if r + STRIDE > data.len() {
            break;
        }
        out.push((read_u32_le(data, r), read_u32_le(data, r + 4)));
    }
    out
}

/// One hi-res terrain tile placement: its `0x7C569307` terrainmesh asset hash and the world
/// transform (pos + quat, native game space) of its owning entity.
#[derive(Debug, Clone)]
pub struct TerrainTile {
    pub key: u32,
    pub terrainmesh_hash: u32,
    pub pos: [f32; 3],
    pub quat: [f32; 4],
}

/// Load every hi-res terrain-tile placement from a decompressed UCFX block: parse the `TerrainObject`
/// COMP (`key -> terrainmesh_hash`) and join it to the `Transform` COMP (`key -> pos/quat`) by entity
/// key within each sub-block. Coordinates stay native game space (LH, +Y up); no flips.
///
/// Fails, naming the keys, when a `TerrainObject` record has no `Transform` in its sub-block. No retail
/// record does: all 400 `TerrainObject` records across every `layers_static` / `vz_state_*` layer have
/// one (`tests/terrainmesh_retail.rs::every_terrain_and_scrub_object_has_a_transform`). A tile without a
/// position cannot be placed, so it is an error rather than a tile silently missing from the world.
pub fn load_terrain_tiles(block: &[u8]) -> Result<Vec<TerrainTile>, String> {
    let (joined, orphans) = load_keyed_asset_placements(block, "TerrainObject");
    if !orphans.is_empty() {
        return Err(format!(
            "TerrainObject record(s) with no Transform in their sub-block: {:08X?}",
            orphans
        ));
    }
    Ok(joined
        .into_iter()
        .map(|(key, terrainmesh_hash, pos, quat)| TerrainTile {
            key,
            terrainmesh_hash,
            pos,
            quat,
        })
        .collect())
}

/// One ground-cover placement: its `0x600B904E` scrub asset hash and the world transform of its owning
/// entity. The scrub's patch origins are relative to `pos` — the centre of the terrain cell whose ground
/// it covers (`terrainmesh::TerrainCell` cell-local frame).
#[derive(Debug, Clone)]
pub struct ScrubPlacement {
    pub key: u32,
    pub scrub_hash: u32,
    pub pos: [f32; 3],
    pub quat: [f32; 4],
}

/// Load every `ScrubObject` placement from a decompressed UCFX block (the `{key, scrub_hash}` COMP joined
/// to `Transform` by key within each sub-block). Fails, naming the keys, when a `ScrubObject` record has
/// no `Transform` in its sub-block — such a scrub has no position. No retail record does (1,043/1,043).
pub fn load_scrub_placements(block: &[u8]) -> Result<Vec<ScrubPlacement>, String> {
    let (joined, orphans) = load_keyed_asset_placements(block, "ScrubObject");
    if !orphans.is_empty() {
        return Err(format!(
            "ScrubObject record(s) with no Transform in their sub-block: {:08X?}",
            orphans
        ));
    }
    Ok(joined
        .into_iter()
        .map(|(key, scrub_hash, pos, quat)| ScrubPlacement {
            key,
            scrub_hash,
            pos,
            quat,
        })
        .collect())
}

/// A `{key, asset_hash}` COMP named `comp`, joined to `Transform` by key within each sub-block:
/// `(joined (key, asset, pos, quat), keys with no Transform)`.
type KeyedPlacements = (Vec<(u32, u32, [f32; 3], [f32; 4])>, Vec<u32>);

fn load_keyed_asset_placements(block: &[u8], comp: &str) -> KeyedPlacements {
    let ucfx_positions = find_all(block, b"UCFX");
    let mut out = Vec::new();
    let mut orphans = Vec::new();
    for (si, &ucfx_pos) in ucfx_positions.iter().enumerate() {
        let block_end = if si + 1 < ucfx_positions.len() {
            ucfx_positions[si + 1]
        } else {
            block.len()
        };
        let mut xform: std::collections::HashMap<u32, ([f32; 3], [f32; 4])> =
            std::collections::HashMap::new();
        let mut terr: Vec<(u32, u32)> = Vec::new();
        for c in walk_sub_block_comps_full(block, ucfx_pos, block_end) {
            let Some((off, size)) = c.data else { continue };
            match c.info_name.as_deref() {
                Some("Transform") => {
                    for (k, p, q) in parse_transform_records(block, off, size) {
                        xform.entry(k).or_insert((p, q));
                    }
                }
                Some(name) if name == comp => {
                    terr.extend(parse_terrain_object_records(block, off, size));
                }
                _ => {}
            }
        }
        for (key, asset) in terr {
            match xform.get(&key) {
                Some(&(pos, quat)) => out.push((key, asset, pos, quat)),
                None => orphans.push(key),
            }
        }
    }
    (out, orphans)
}

/// A parsed `LightObject` ECS component record (reflection class `0x97e8ee92`) — a placed dynamic
/// light. The field order is taken verbatim from the reflection deserialize template
/// `FUN_006622e0` (Ghidra decomp) and `crates/mercs2_workshop/data/mercs2-ecs/05_presentation_audio_fx.md`:
///
/// ```text
/// FUN_00656210(0)          -> int   light_type / id     (reflected field 0)
/// FUN_00656610(0)          -> rgb   color  (3 floats)    (reflected fields 1..3)
/// FUN_00656320(0) x 9      -> float params[9]            (reflected fields 4..12)
/// ```
///
/// giving a reflection stride of `0x34` (4 + 12 + 36 = 52 bytes). On disk each COMP `data` record
/// is prefixed with the u32 entity key (the same `[key][payload]` layout every other COMP uses —
/// Transform, Name, HibernationControl), so the on-disk record stride is `4 + 0x34 = 56` bytes.
///
/// The nine floats all default to `0.0` in the shipping `.rdata` (their live values arrive from the
/// level stream); the semantic *names* below are INFERRED from the class purpose and corroborated by
/// the UE port bindings ([`docs/ue_game_bindings.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/ue_game_bindings.md) → PointLight: color, `Intensity`,
/// `AttenuationRadius`). We therefore keep all nine raw floats. The light's render node reads payload
/// `+0x18` (`params[2]`) as its range and `+0x24` (`params[5]`) as its cone angle (`FUN_004A7120`,
/// `FUN_004A7660`), and `+0x28`/`+0x2C`/`+0x30` (`params[6..9]`) are the runtime intensity / range /
/// cone scales a LightAnimation writes (`0x4A80DA`; shipped 1.0).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightObject {
    /// Reflected int field 0 — light type / id (point vs spot vs ..., engine-internal enum).
    pub light_type: u32,
    /// Reflected rgb color (fields 1..3), linear 0..1.
    pub color: [f32; 3],
    /// Reflected floats (fields 4..12): intensity, radius/attenuation, falloff, cone angles, …
    /// (exact per-slot semantics inferred; see the type doc). Kept raw so nothing is lost.
    pub params: [f32; 9],
}

impl LightObject {
    /// Reflection class hash (`pandemic_hash_m2("LightObject")`).
    pub const HASH: u32 = 0x97e8_ee92;
    /// Reflected payload stride (int + rgb + 9 floats) = 52 bytes.
    pub const PAYLOAD_STRIDE: usize = 0x34;
    /// On-disk COMP record stride: u32 entity key + reflected payload = 56 bytes.
    pub const RECORD_STRIDE: usize = 4 + Self::PAYLOAD_STRIDE;

    /// From one record payload (no key): `light_type`, rgb, nine floats.
    pub fn from_payload(p: &[u8]) -> LightObject {
        assert_eq!(p.len(), Self::PAYLOAD_STRIDE, "a LightObject payload is {} bytes", Self::PAYLOAD_STRIDE);
        let f = |o: usize| read_f32_le(p, o);
        LightObject { light_type: read_u32_le(p, 0), color: [f(4), f(8), f(12)], params: std::array::from_fn(|j| f(16 + 4 * j)) }
    }

    /// `light_type` = point/omni. **Pinned empirically** — see [`is_spot`](Self::is_spot).
    pub const TYPE_POINT: u32 = 2;
    /// `light_type` = spot/cone. **Pinned empirically** — see [`is_spot`](Self::is_spot).
    pub const TYPE_SPOT: u32 = 3;

    /// Is this a spot/cone light (vs a point/omni)?
    ///
    /// **Pinned empirically** by `mercs2_probe --bin light_type_probe` over all **1406 authored lights**
    /// in `vz.wad`: exactly two `light_type` values exist — `2` (1392 lights) and `3` (14 lights). Type 3
    /// is the spot type, on two independent witnesses: (a) every type-3 light is *named* `Light_spot_*`
    /// (e.g. `Light_spot_large_yellow`), and (b) only type 3 **varies** `params[4]`/`params[5]`, which
    /// type 2 freezes at the constants `0.524`/`0.785` rad (= 30°/45°) — i.e. the unused cone defaults.
    /// The parameter set matches WildStar's `WSLight` (`ConeLength`/`ConeFallOffMin`/`ConeFallOffMax`,
    /// [`docs/reverse_engineer/saboteur_mercs2_crossval_render_physics.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/saboteur_mercs2_crossval_render_physics.md)).
    pub fn is_spot(&self) -> bool {
        self.light_type == Self::TYPE_SPOT
    }

    /// Inferred light intensity (`params[0]`; UE `Intensity`). Ranges 0.4–8 (point) / 5–20 (spot).
    pub fn intensity(&self) -> f32 {
        self.params[0]
    }

    /// Attenuation radius / cone length in native game metres (`params[2]`) — WildStar's `ConeLength`.
    ///
    /// **Re-pinned** from `params[1]` by the census: `params[2]` is metre-scale and varies per light
    /// (a 9 m lamp, a 45 m spot throw; range 1.5–55), while `params[1]` sits at ~1.0 (range 0.01–5) and
    /// is **0 on spots** — reading it as the radius gave every light a ~1 m reach and discarded every
    /// spot as `radius <= 0`. `params[1]`'s true role (falloff exponent / source size) is still open.
    pub fn radius(&self) -> f32 {
        self.params[2]
    }

    /// Inner cone half-angle in radians (`params[4]`) — WildStar `ConeFallOffMin`; the fully-lit core.
    /// Meaningless on a point light (frozen at 0.524 = 30°).
    pub fn cone_inner(&self) -> f32 {
        self.params[4]
    }

    /// The spot cone's full angle in radians (`params[5]`, payload `+0x24`), clamped to 0..π as the
    /// spot light's render node takes it (`FUN_004A7660`, which bounds the cone with tan(angle/2)).
    /// Meaningless on a point light (frozen at 0.785).
    pub fn cone_angle(&self) -> f32 {
        self.params[5].clamp(0.0, std::f32::consts::PI)
    }
}

impl PlacedLight {
    /// The spot cone axis: the placement's local **−Y (down)** rotated by [`quat`](Self::quat).
    ///
    /// **Pinned empirically** (`light_type_probe`): rotating each candidate local axis by the 14 authored
    /// spot quats, **−Y points downward for 14/14** (y ∈ [−0.95, −0.37]) — the ceiling/pole-mounted aim
    /// you'd expect — while +Z scatters up and down (no convention) and +X stays horizontal (it's the
    /// right axis). Meaningless for point lights.
    pub fn cone_axis(&self) -> [f32; 3] {
        let q = self.quat;
        let (u, w) = ([q[0], q[1], q[2]], q[3]);
        let cross = |a: [f32; 3], b: [f32; 3]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let v = [0.0f32, -1.0, 0.0]; // local down
        let c1 = cross(u, v);
        let t = cross(u, [c1[0] + w * v[0], c1[1] + w * v[1], c1[2] + w * v[2]]);
        [v[0] + 2.0 * t[0], v[1] + 2.0 * t[1], v[2] + 2.0 * t[2]]
    }
}

/// Parse a `LightObject` COMP `data` blob into (entity_key -> [`LightObject`]) records. Each record
/// is [`LightObject::RECORD_STRIDE`] (56) bytes: `{u32 key, u32 light_type, f32 r,g,b, f32 params[9]}`.
fn parse_light_records(data: &[u8], off: usize, size: usize) -> Vec<(u32, LightObject)> {
    const STRIDE: usize = LightObject::RECORD_STRIDE;
    let mut out = Vec::new();
    if off + size > data.len() {
        return out;
    }
    let n = size / STRIDE;
    for i in 0..n {
        let r = off + i * STRIDE;
        if r + STRIDE > data.len() {
            break;
        }
        out.push((read_u32_le(data, r), LightObject::from_payload(&data[r + 4..r + STRIDE])));
    }
    out
}

/// The keys of every record of component `class` in a decompressed placement block (records
/// `[u32 key][payload]` at the class's `schm` stride; `PointLocation`, the one class here with a string
/// in its records, `[u32 key][32 bytes][cstring]`). A chunk that does not divide into records is an
/// error.
/// The entity keys of every record of each class of `classes` in a decompressed placement block, by the
/// class's index in `classes`, in one walk of the block. A class without a `schm`, or whose data is not
/// whole records, is an error.
pub fn component_keys_of(block: &[u8], classes: &[&str]) -> Result<Vec<std::collections::HashSet<u32>>, String> {
    let ucfx_positions = find_all(block, b"UCFX");
    let mut out = vec![std::collections::HashSet::new(); classes.len()];
    for (si, &ucfx_pos) in ucfx_positions.iter().enumerate() {
        let block_end = ucfx_positions.get(si + 1).copied().unwrap_or(block.len());
        for c in walk_sub_block_comps_full(block, ucfx_pos, block_end) {
            let Some(k) = c.info_name.as_deref().and_then(|n| classes.iter().position(|&x| x == n)) else { continue };
            let class = classes[k];
            let Some((off, size)) = c.data else { continue };
            let stride = 4 + c.payload_stride.ok_or_else(|| format!("sub-block {si}: {class} has no schm"))? as usize;
            if size % stride != 0 || off + size > block.len() {
                return Err(format!("sub-block {si}: {class} data of {size} bytes is not whole {stride}-byte records"));
            }
            out[k].extend((0..size / stride).map(|i| read_u32_le(block, off + i * stride)));
        }
    }
    Ok(out)
}

pub fn component_keys(block: &[u8], class: &str) -> Result<std::collections::HashSet<u32>, String> {
    let ucfx_positions = find_all(block, b"UCFX");
    let mut out = std::collections::HashSet::new();
    for (si, &ucfx_pos) in ucfx_positions.iter().enumerate() {
        let block_end = ucfx_positions.get(si + 1).copied().unwrap_or(block.len());
        for c in walk_sub_block_comps_full(block, ucfx_pos, block_end) {
            if c.info_name.as_deref() != Some(class) {
                continue;
            }
            let Some((off, size)) = c.data else { continue };
            if class == "PointLocation" {
                out.extend(point_location_keys(block.get(off..off + size).ok_or_else(|| format!("sub-block {si}: {class} data of {size} bytes at {off} is past the block"))?).map_err(|e| format!("sub-block {si}: {e}"))?);
                continue;
            }
            let stride = 4 + c.payload_stride.ok_or_else(|| format!("sub-block {si}: {class} has no schm"))? as usize;
            if size % stride != 0 || off + size > block.len() {
                return Err(format!("sub-block {si}: {class} data of {size} bytes is not whole {stride}-byte records"));
            }
            out.extend((0..size / stride).map(|i| read_u32_le(block, off + i * stride)));
        }
    }
    Ok(out)
}

/// Each record of component `class`: its key and the first word of its payload, the asset hash in the
/// classes that name one (`Path`, `LineRegion`). A chunk that does not divide into records is an error.
pub fn component_words(block: &[u8], class: &str) -> Result<Vec<(u32, u32)>, String> {
    let ucfx_positions = find_all(block, b"UCFX");
    let mut out = Vec::new();
    for (si, &ucfx_pos) in ucfx_positions.iter().enumerate() {
        let block_end = ucfx_positions.get(si + 1).copied().unwrap_or(block.len());
        for c in walk_sub_block_comps_full(block, ucfx_pos, block_end) {
            if c.info_name.as_deref() != Some(class) {
                continue;
            }
            let Some((off, size)) = c.data else { continue };
            let stride = 4 + c.payload_stride.ok_or_else(|| format!("sub-block {si}: {class} has no schm"))? as usize;
            if stride < 8 || size % stride != 0 || off + size > block.len() {
                return Err(format!("sub-block {si}: {class} data of {size} bytes is not whole {stride}-byte records"));
            }
            out.extend((0..size / stride).map(|i| (read_u32_le(block, off + i * stride), read_u32_le(block, off + i * stride + 4))));
        }
    }
    Ok(out)
}

/// Each record of component `class`: its key and its whole payload as little-endian words (the record the class's
/// container holds at run time when the payload is plain words, as the road classes' are: `Road`, `LaneData`,
/// `LaneZeroDirection`, `PopulationDynamicRoad`). A chunk that does not divide into records, or a payload that is not
/// whole words, is an error.
pub fn component_rows(block: &[u8], class: &str) -> Result<Vec<(u32, Vec<u32>)>, String> {
    let mut out = Vec::new();
    for (k, payload) in component_payloads(block, class)? {
        if payload.is_empty() || !payload.len().is_multiple_of(4) {
            return Err(format!("{class}: a {}-byte payload is not whole words", payload.len()));
        }
        out.push((k, payload.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect()));
    }
    Ok(out)
}

/// Each record of component `class` in data order: its key and its payload bytes as stored (the schema's
/// `payload_stride`). A chunk that does not divide into records is an error.
pub fn component_payloads(block: &[u8], class: &str) -> Result<Vec<(u32, Vec<u8>)>, String> {
    let ucfx_positions = find_all(block, b"UCFX");
    let mut out = Vec::new();
    for (si, &ucfx_pos) in ucfx_positions.iter().enumerate() {
        let block_end = ucfx_positions.get(si + 1).copied().unwrap_or(block.len());
        for c in walk_sub_block_comps_full(block, ucfx_pos, block_end) {
            if c.info_name.as_deref() != Some(class) {
                continue;
            }
            let Some((off, size)) = c.data else { continue };
            let payload = c.payload_stride.ok_or_else(|| format!("sub-block {si}: {class} has no schm"))? as usize;
            let stride = 4 + payload;
            if !size.is_multiple_of(stride) || off + size > block.len() {
                return Err(format!("sub-block {si}: {class} data of {size} bytes is not whole {stride}-byte records"));
            }
            for i in 0..size / stride {
                let at = off + i * stride;
                out.push((read_u32_le(block, at), block[at + 4..at + stride].to_vec()));
            }
        }
    }
    Ok(out)
}

/// The component classes of every entity key a placement block's records name. `Transform` and `Name`
/// have their own readers ([`placed_entities`], [`placed_names`]) and are left out.
pub fn entity_classes(block: &[u8]) -> Result<std::collections::HashMap<u32, std::collections::BTreeSet<String>>, String> {
    let classes: std::collections::BTreeSet<String> = comp_inventory(block).into_iter().filter_map(|c| c.info_name).collect();
    let mut out: std::collections::HashMap<u32, std::collections::BTreeSet<String>> = std::collections::HashMap::new();
    for class in classes.iter().filter(|c| !matches!(c.as_str(), "Transform" | "Name")) {
        for k in component_keys(block, class)? {
            out.entry(k).or_default().insert(class.clone());
        }
    }
    Ok(out)
}

/// The keys of a `PointLocation` data chunk (native reader `FUN_00656AD0`). An unterminated string or a
/// cut record is an error.
fn point_location_keys(data: &[u8]) -> Result<Vec<u32>, String> {
    const FIXED: usize = 4 + 32;
    let mut out = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let text = data.get(at + FIXED..).ok_or_else(|| format!("PointLocation record at {at}: cut short"))?;
        let len = text.iter().position(|&b| b == 0).ok_or_else(|| format!("PointLocation record at {at}: its text is not terminated"))?;
        out.push(read_u32_le(data, at));
        at += FIXED + len + 1;
    }
    Ok(out)
}

/// Every placed entity's own `LightObject` in a decompressed placement block, by key. A data chunk
/// that does not divide into records, or a key with two different records, is an error.
pub fn placed_light_objects(block: &[u8]) -> Result<std::collections::HashMap<u32, LightObject>, String> {
    let ucfx_positions = find_all(block, b"UCFX");
    let mut out = std::collections::HashMap::new();
    for (si, &ucfx_pos) in ucfx_positions.iter().enumerate() {
        let block_end = ucfx_positions.get(si + 1).copied().unwrap_or(block.len());
        for c in walk_sub_block_comps_full(block, ucfx_pos, block_end) {
            let (Some("LightObject"), Some((off, size))) = (c.info_name.as_deref(), c.data) else { continue };
            if size % LightObject::RECORD_STRIDE != 0 || off + size > block.len() {
                return Err(format!("sub-block {si}: LightObject data of {size} bytes is not whole records"));
            }
            for (k, l) in parse_light_records(block, off, size) {
                if out.insert(k, l).is_some_and(|prev| prev != l) {
                    return Err(format!("entity 0x{k:08X} has two different LightObject records"));
                }
            }
        }
    }
    Ok(out)
}

/// One placed dynamic light: its `LightObject` params joined to the owning entity's `Transform`
/// (world position) by u32 key within the sub-block, plus the optional gameplay `Name`.
#[derive(Debug, Clone)]
pub struct PlacedLight {
    pub key: u32,
    pub name: Option<String>,
    pub pos: [f32; 3],
    /// Placement rotation (xyzw). A **spot** light ([`LightObject::is_spot`]) aims its cone along this
    /// rotation; point/omni lights ignore it.
    pub quat: [f32; 4],
    pub light: LightObject,
    pub sub_block: u16,
}

impl PlacedLight {
    /// World position (native game space, LH +Y up) — the light's placement.
    pub fn position(&self) -> [f32; 3] {
        self.pos
    }
}

/// Harvest every placed `LightObject` from a decompressed UCFX block (`layers_static` or a
/// `vz_state` overlay), joining each light to its entity `Transform` (world position) and `Name`
/// by key within the sub-block. Records without a matching `Transform` are skipped (their world
/// position is unknown). Coordinates stay native game space; no flips.
pub fn light_inventory(block: &[u8]) -> Vec<PlacedLight> {
    let ucfx_positions = find_all(block, b"UCFX");
    let mut out: Vec<PlacedLight> = Vec::new();
    for (si, &ucfx_pos) in ucfx_positions.iter().enumerate() {
        let block_end = if si + 1 < ucfx_positions.len() {
            ucfx_positions[si + 1]
        } else {
            block.len()
        };
        let comps = walk_sub_block_comps(block, ucfx_pos, block_end);

        // Keep the rotation too: a spot light aims its cone along the placement quat.
        let mut transforms: std::collections::HashMap<u32, ([f32; 3], [f32; 4])> =
            std::collections::HashMap::new();
        let mut names: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
        let mut lights: Vec<(u32, LightObject)> = Vec::new();
        for c in &comps {
            let Some((off, size)) = c.data else { continue };
            match c.info_name.as_deref() {
                Some("Transform") => {
                    for (k, p, q) in parse_transform_records(block, off, size) {
                        transforms.entry(k).or_insert((p, q));
                    }
                }
                Some("Name") => {
                    for (k, n) in parse_name_records(block, off, size) {
                        names.entry(k).or_insert(n);
                    }
                }
                Some("LightObject") => {
                    lights.extend(parse_light_records(block, off, size));
                }
                _ => {}
            }
        }

        for (key, light) in lights {
            let Some(&(pos, quat)) = transforms.get(&key) else {
                continue;
            };
            out.push(PlacedLight {
                key,
                name: names.get(&key).cloned(),
                pos,
                quat,
                light,
                sub_block: si as u16,
            });
        }
    }
    out
}

/// Yaw (radians) around +Y from a placement quaternion: `2 * atan2(qy, qw)`.
pub fn yaw_from_quat(quat: &[f32; 4]) -> f32 {
    2.0 * quat[1].atan2(quat[3])
}

/// One prop placement: the entity key, the model asset hash it renders as (the `ModelName`
/// COMP record's second u32 = `pandemic_hash_m2(model-name)` = the model ASET `asset_hash`),
/// its world transform (pos + full quat, native game space — no flip), and the optional
/// gameplay name (from the `Name` COMP).
#[derive(Debug, Clone)]
pub struct ModelPlacement {
    pub key: u32,
    pub model_hash: u32,
    pub pos: [f32; 3],
    pub quat: [f32; 4],
    pub name: Option<String>,
}

/// Parse a `ModelName` COMP `data` blob into (key -> model_hash) records. Each record is
/// `{u32 entity_key, u32 model_hash}` (8-byte stride); the model_hash is the model ASET
/// asset_hash (== `pandemic_hash_m2(model-name)`).
fn parse_model_name_records(data: &[u8], off: usize, size: usize) -> Vec<(u32, u32)> {
    const STRIDE: usize = 8;
    let mut out = Vec::new();
    if off + size > data.len() {
        return out;
    }
    let n = size / STRIDE;
    for i in 0..n {
        let r = off + i * STRIDE;
        if r + STRIDE > data.len() {
            break;
        }
        out.push((read_u32_le(data, r), read_u32_le(data, r + 4)));
    }
    out
}

/// One `LandingZone` COMP record: the world entity that is a transit touchdown pad, which player
/// slot it serves, and which landing-zone index it belongs to.
///
/// `slot` is the `1`/`2` the game's Lua passes to `Pg.GetAllLandingZones(n)`
/// (`corpus/mercs2-luacd/src/resident/mrxtransit.lua:328-329`) — it is the **co-op player slot**,
/// not a category: `Reset()` zips the two returned lists index-by-index into
/// `{uLocation1 = tZones1[i], uLocation2 = tZones2[i]}` (`:334-341`) and the only consumer of
/// `uLocation2` is `MrxUtil.TeleportHeroesToLocations({uLocation1, uLocation2})` (`:89-90`), i.e.
/// hero N lands on pad N. Every name/position/blip derives from `uLocation1` alone (`:29,104,189`).
///
/// `zone` is the index the Lua uses as `nIndex` — the key of `_tLandingZones` and the number
/// mission scripts hard-code (`MrxTransit.SetLocationIsNuked(30, true)`,
/// `corpus/mercs2-luacd/src/vz/wifmissionflow.lua:1245`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LandingZoneRecord {
    /// The u32 world-data entity key of the touchdown-pad object (joins to `Transform`/`Name`).
    pub key: u32,
    /// Co-op player slot this pad serves: `1` or `2`.
    pub slot: u32,
    /// Landing-zone index (the Lua's `nIndex`). 1-based, sparse — see [`load_landing_zones`].
    pub zone: u32,
}

/// Parse a `LandingZone` COMP `data` blob into records. Each record is **12 bytes**:
/// `{u32 entity_key, u32 Player, u32 Id}` — a 4-byte key plus the component's declared 8-byte
/// payload, the same `[key][payload]` layout every other keyed COMP in this block uses.
///
/// The two payload fields are named by the COMP's own `schm` chunk (2 fields, `payload_stride = 8`,
/// both type 5 / u32): field 0 hashes to `Player` (`0x600E3B1E`) at offset 0, field 1 to `Id`
/// (`0xB7D01BFE`) at offset 4. The runtime container agrees on the width — the engine's container
/// census lists `LandingZone` as type id 120, name-hash `0x2A20B640`, **stride 8**, pool cap 32
/// (research repo [`docs/reverse_engineer/object_entity_core_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/object_entity_core_code_map.md?plain=1#L1506), and the class
/// deserializer `FUN_0065C610` in `crates/mercs2_workshop/data/mercs2-ecs/07_gameplay_state_health_mission.md:194` —
/// whose field guesses "type/enabled" and "linked entity" the `schm` hashes above correct).
///
/// NOTE `docs/ecs_components.md:105,136` records this COMP as
/// `272 (stride 276)` with "2 entities". That is a decoder artifact: the old Python extractor
/// mis-derived the stride and swallowed each 276-byte `data` chunk as a single record. The real
/// content is 23 records per chunk, 46 across the two. Three checks pin stride 12 independently of
/// the `schm`:
///
/// 1. Both retail `data` chunks are 276 bytes = 23 × 12 exactly.
/// 2. Read at stride 12 the entity keys are strictly ascending across both chunks — the invariant
///    every keyed COMP here obeys; no other stride produces it.
/// 3. `Player` is only ever 1 or 2 and `Id` yields exactly 23 distinct values —
///    `1..8, 12, 15..18, 20..25, 27..30` — each appearing once per slot. That set is *precisely*
///    the set of zone numbers the shipped Lua references, and the seven gaps (9, 10, 11, 13, 14,
///    19, 26) are precisely the numbers that appear nowhere in the corpus. See
///    `corpus/mercs2-luacd/src/vz/wifhqdata.lua` `_tHqConfigs`, whose `nLandingZone` /
///    `nAltLandingZone` fields enumerate 2..30, and `mrxtransit.lua:343`, which flags `Id` 6
///    (`MecHq`, wifhqdata.lua:548-549) as `bFake`. Every one of the 46 keys also joins to a
///    `Name` COMP of the form `NN_<region>_<site>_lz_player{one,two}` where `NN` == `Id`.
fn parse_landing_zone_records(data: &[u8], off: usize, size: usize) -> Vec<LandingZoneRecord> {
    const STRIDE: usize = 12;
    let mut out = Vec::new();
    if off + size > data.len() {
        return out;
    }
    let n = size / STRIDE;
    for i in 0..n {
        let r = off + i * STRIDE;
        if r + STRIDE > data.len() {
            break;
        }
        out.push(LandingZoneRecord {
            key: read_u32_le(data, r),
            slot: read_u32_le(data, r + 4),
            zone: read_u32_le(data, r + 8),
        });
    }
    out
}

/// Load every `LandingZone` transit-pad record from a decompressed UCFX block (retail vz: the
/// `layers_static` block 29, sub-block 117, in two `data` chunks of 276 bytes).
///
/// Returns the records in on-disk order. Retail vz yields 46: 23 landing zones × 2 player slots.
/// The index set is sparse — `1..8, 12, 15..18, 20..25, 27..30` — so callers that build the Lua
/// table must key by [`LandingZoneRecord::zone`], NOT by position: `MrxTransit.Reset` stores
/// `_tLandingZones[nIndex]` straight from the iteration key
/// (`corpus/mercs2-luacd/src/resident/mrxtransit.lua:334-342`) and mission scripts index it by
/// absolute zone number.
///
/// `LandingZone` is a first-class ECS component: hash `0x2A20B640`, see the reflection name table
/// in `crates/ucfx_byteswap/src/convert.rs:762`.
pub fn load_landing_zones(block: &[u8]) -> Vec<LandingZoneRecord> {
    let ucfx_positions = find_all(block, b"UCFX");
    let mut out: Vec<LandingZoneRecord> = Vec::new();
    for (si, &ucfx_pos) in ucfx_positions.iter().enumerate() {
        let block_end = if si + 1 < ucfx_positions.len() {
            ucfx_positions[si + 1]
        } else {
            block.len()
        };
        for c in walk_sub_block_comps_full(block, ucfx_pos, block_end) {
            let Some((off, size)) = c.data else { continue };
            if c.info_name.as_deref() == Some("LandingZone") {
                out.extend(parse_landing_zone_records(block, off, size));
            }
        }
    }
    out
}

/// Load every `ModelName` prop placement from a decompressed UCFX block (exterior
/// `layers_static` block 29, or an interior `vz_state_*` block such as 667), joined to its
/// `Transform` (pos + full quat) and `Name` COMP by u32 entity key within each sub-block.
///
/// The `ModelName` COMP is the entity->mesh link the engine uses for discrete props/furniture
/// (buildings are baked into c3 cells). One `ModelPlacement` is emitted per `ModelName` record
/// that has a matching `Transform` in the same sub-block; records without a Transform are
/// skipped (their world position is unknown). Coordinates stay entirely in native game space
/// (left-handed, +Y up) — no flips. The full quaternion is preserved (16% of props carry
/// pitch/roll, not just yaw).
pub fn load_model_placements(block: &[u8]) -> Vec<ModelPlacement> {
    let ucfx_positions = find_all(block, b"UCFX");
    let mut out: Vec<ModelPlacement> = Vec::new();
    for (si, &ucfx_pos) in ucfx_positions.iter().enumerate() {
        let block_end = if si + 1 < ucfx_positions.len() {
            ucfx_positions[si + 1]
        } else {
            block.len()
        };

        let mut xform: std::collections::HashMap<u32, ([f32; 3], [f32; 4])> =
            std::collections::HashMap::new();
        let mut names: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
        let mut models: Vec<(u32, u32)> = Vec::new();
        for c in walk_sub_block_comps_full(block, ucfx_pos, block_end) {
            let Some((off, size)) = c.data else { continue };
            match c.info_name.as_deref() {
                Some("Transform") => {
                    for (k, p, q) in parse_transform_records(block, off, size) {
                        xform.entry(k).or_insert((p, q));
                    }
                }
                Some("Name") => {
                    for (k, n) in parse_name_records(block, off, size) {
                        names.entry(k).or_insert(n);
                    }
                }
                Some("ModelName") => {
                    models.extend(parse_model_name_records(block, off, size));
                }
                _ => {}
            }
        }

        for (key, model_hash) in models {
            let Some(&(pos, quat)) = xform.get(&key) else {
                continue;
            };
            out.push(ModelPlacement {
                key,
                model_hash,
                pos,
                quat,
                name: names.get(&key).cloned(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A block of two sealed containers.
    fn two_containers() -> Vec<u8> {
        let sealed = |body: &[u8]| {
            let mut c = b"UCFX".to_vec();
            c.extend_from_slice(body);
            let sum = crate::crc32::crc32_mercs2(&c);
            c.extend_from_slice(b"CSUM");
            c.extend_from_slice(&sum.to_le_bytes());
            c
        };
        let (a, b) = (sealed(&[1, 2, 3, 4]), sealed(&[5, 6]));
        let mut block = 2u32.to_le_bytes().to_vec();
        for (name, c) in [(0xAu32, &a), (0xB, &b)] {
            for w in [name, crate::types::TYPE_HASH_LAYER, 0, c.len() as u32] {
                block.extend_from_slice(&w.to_le_bytes());
            }
        }
        block.extend_from_slice(&a);
        block.extend_from_slice(&b);
        block
    }

    /// A byte written into a container leaves its CSUM stale until it is resealed; reseal writes the
    /// trailer of that container alone, and of an untouched one changes nothing.
    #[test]
    fn reseal_rewrites_the_trailer_of_each_container_written_into() {
        let block = two_containers();
        let first = 4 + 2 * 16 + 4;
        assert_eq!(reseal(&mut block.clone(), &[first].into()).map(|n| (n, ())), Ok((1, ())));
        let mut resealed = block.clone();
        reseal(&mut resealed, &[first].into()).unwrap();
        assert_eq!(resealed, block, "resealing an unchanged container changes nothing");

        // The first container is bytes 36..52: its CSUM covers 36..44, its value is at 48..52.
        let sealed = |b: &[u8]| crate::crc32::crc32_mercs2(&b[36..44]).to_le_bytes() == b[48..52];
        let mut edited = block.clone();
        edited[first] = 9;
        assert!(!sealed(&edited));
        reseal(&mut edited, &[first].into()).unwrap();
        assert!(sealed(&edited));
        let second = 4 + 2 * 16 + 16;
        assert_eq!(&edited[second..], &block[second..], "the other container is as it was");
        let past = edited.len() + 5;
        assert!(reseal(&mut edited, &[past].into()).unwrap_err().contains("in no container"));
    }

    /// A Transform record is exactly 42 bytes: key + XYZ + pad + quat + 6-tail.
    #[test]
    fn transform_record_stride_42() {
        // Two back-to-back records; second key must be read at +42.
        let mut d = vec![0u8; 84];
        d[0..4].copy_from_slice(&0x1111_1111u32.to_le_bytes());
        d[4..8].copy_from_slice(&12.5f32.to_le_bytes()); // x
        d[8..12].copy_from_slice(&(-3.0f32).to_le_bytes()); // y
        d[12..16].copy_from_slice(&7.0f32.to_le_bytes()); // z
        d[32..36].copy_from_slice(&1.0f32.to_le_bytes()); // qw
        d[42..46].copy_from_slice(&0x2222_2222u32.to_le_bytes());
        let recs = parse_transform_records(&d, 0, 84);
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].0, 0x1111_1111);
        assert_eq!(recs[0].1, [12.5, -3.0, 7.0]);
        assert_eq!(recs[0].2, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(recs[1].0, 0x2222_2222);
    }

    /// `Parent` is the u32 at record `+0x24`: the first layers_static Transform record, verbatim
    /// (`docs/placement_data_format.md` §2.5), names template `0x80004DA5`
    /// (`_outskirt_wallchurchshort`).
    #[test]
    fn transform_parent_is_the_word_after_the_quaternion() {
        let d: Vec<u8> = vec![
            0x85, 0x6e, 0x08, 0x00, 0x53, 0x10, 0x30, 0x45, 0xfb, 0x7b, 0x39, 0x41, 0x58, 0x56, 0xae, 0x43, //
            0x00, 0x00, 0x00, 0x00, 0x95, 0xef, 0x12, 0xb6, 0xbd, 0x64, 0x7a, 0x3f, 0xac, 0xa4, 0xa1, 0x35, //
            0xee, 0x21, 0x55, 0x3e, 0xa5, 0x4d, 0x00, 0x80, 0x16, 0x04,
        ];
        assert_eq!(parse_transform_parents(&d, 0, d.len()), [(0x0008_6E85, 0x8000_4DA5)]);
    }

    /// A `PointLocation` record's length follows its text, so the next record starts past the
    /// terminator; a record cut short or with no terminator is an error.
    #[test]
    fn point_location_records_end_at_their_text() {
        let record = |key: u32, text: &str| {
            let mut r = key.to_le_bytes().to_vec();
            r.extend_from_slice(&[0; 32]);
            r.extend_from_slice(text.as_bytes());
            r.push(0);
            r
        };
        let d = [record(0x0A, "door"), record(0x0B, ""), record(0x0C, "gate")].concat();
        assert_eq!(point_location_keys(&d).unwrap(), [0x0A, 0x0B, 0x0C]);
        assert!(point_location_keys(&d[..d.len() - 1]).unwrap_err().contains("not terminated"));
        assert!(point_location_keys(&d[..10]).unwrap_err().contains("cut short"));
    }

    /// A LandingZone record is 12 bytes `{u32 key, u32 slot, u32 zone}`. Bytes are the first three
    /// REAL retail records, verbatim from the head of the first `LandingZone` `data` chunk in vz
    /// `layers_static` block 29 / sub-block 117. They encode zone 2's two pads (keys 0x000C7447 and
    /// 0x000C7448, slots 1 and 2 — note the pair is adjacent in key order) followed by zone 1's
    /// player-1 pad.
    #[test]
    fn landing_zone_record_stride_12() {
        let d: Vec<u8> = vec![
            0x47, 0x74, 0x0c, 0x00, 0x01, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, //
            0x48, 0x74, 0x0c, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, //
            0xea, 0x78, 0x0d, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
        ];
        let recs = parse_landing_zone_records(&d, 0, d.len());
        assert_eq!(recs.len(), 3);
        assert_eq!(
            recs[0],
            LandingZoneRecord {
                key: 816_199,
                slot: 1,
                zone: 2
            }
        );
        assert_eq!(
            recs[1],
            LandingZoneRecord {
                key: 816_200,
                slot: 2,
                zone: 2
            }
        );
        assert_eq!(
            recs[2],
            LandingZoneRecord {
                key: 882_922,
                slot: 1,
                zone: 1
            }
        );
        // The stride invariant that pins 12: keys ascend monotonically across the whole table.
        assert!(recs.windows(2).all(|w| w[0].key < w[1].key));
    }

    /// Name records are `[u32 key][ascii name 0xHEXID\0][u8 flag]`; the bare name is kept.
    #[test]
    fn name_record_strips_hex_id() {
        let mut d = Vec::new();
        d.extend_from_slice(&0x00AB_CDEFu32.to_le_bytes());
        d.extend_from_slice(b"pmc_interior 0xABCDEF\0\0");
        let recs = parse_name_records(&d, 0, d.len());
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].0, 0x00AB_CDEF);
        assert_eq!(recs[0].1, "pmc_interior");
    }

    /// The flag is one byte, and the next key starts right after it even when that key's low byte
    /// is `0x00`. These are retail bytes: `vz_state_pmccon004`'s Name COMP at `+0x5316` has
    /// `VZ Soldier 0x001051ff` with flag `0x00`, then the key `0x00105200` (`00 52 10 00`), then
    /// `VZ Heavy (RPG) 0x00105200`; the third record carries flag `0x01`, as the starter COMP's do.
    #[test]
    fn name_record_flag_is_one_byte_and_a_key_may_start_with_zero() {
        let mut d = Vec::new();
        d.extend_from_slice(&0x0010_51FFu32.to_le_bytes());
        d.extend_from_slice(b"VZ Soldier 0x001051ff\0\x00");
        d.extend_from_slice(&0x0010_5200u32.to_le_bytes());
        d.extend_from_slice(b"VZ Heavy (RPG) 0x00105200\0\x01");
        d.extend_from_slice(&0x0010_5201u32.to_le_bytes());
        d.extend_from_slice(b"VZ Heavy (Light MG) 0x00105201\0\x00");
        let recs = parse_name_records(&d, 0, d.len());
        assert_eq!(
            recs,
            vec![
                (0x0010_51FF, "VZ Soldier".to_string()),
                (0x0010_5200, "VZ Heavy (RPG)".to_string()),
                (0x0010_5201, "VZ Heavy (Light MG)".to_string()),
            ]
        );
    }

    /// A ModelName record is `{u32 key, u32 model_hash}` at 8-byte stride.
    #[test]
    fn model_name_record_stride_8() {
        let mut d = vec![0u8; 16];
        d[0..4].copy_from_slice(&0xAAAA_0001u32.to_le_bytes());
        d[4..8].copy_from_slice(&0x5B72_4250u32.to_le_bytes());
        d[8..12].copy_from_slice(&0xAAAA_0002u32.to_le_bytes());
        d[12..16].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        let recs = parse_model_name_records(&d, 0, 16);
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0], (0xAAAA_0001, 0x5B72_4250));
        assert_eq!(recs[1], (0xAAAA_0002, 0xDEAD_BEEF));
    }

    /// A LightObject record is 56 bytes: {u32 key, u32 type, f32 r,g,b, f32 params[9]} — the
    /// reflection field order from FUN_006622e0 (int + rgb + 9 floats), prefixed by the entity key.
    #[test]
    fn light_object_record_stride_56() {
        assert_eq!(LightObject::RECORD_STRIDE, 56);
        assert_eq!(LightObject::PAYLOAD_STRIDE, 0x34);
        let mut d = vec![0u8; LightObject::RECORD_STRIDE * 2];
        // rec0
        d[0..4].copy_from_slice(&0x0009_5c10u32.to_le_bytes()); // key
        d[4..8].copy_from_slice(&1u32.to_le_bytes()); // light_type
        d[8..12].copy_from_slice(&1.0f32.to_le_bytes()); // r
        d[12..16].copy_from_slice(&0.5f32.to_le_bytes()); // g
        d[16..20].copy_from_slice(&0.25f32.to_le_bytes()); // b
        d[20..24].copy_from_slice(&8.0f32.to_le_bytes()); // params[0] = intensity
        d[24..28].copy_from_slice(&1.0f32.to_le_bytes()); // params[1] (role open; ~1.0 in real data)
        d[28..32].copy_from_slice(&12.5f32.to_le_bytes()); // params[2] = radius / cone length (pinned)
        d[36..40].copy_from_slice(&0.262f32.to_le_bytes()); // params[4] = inner cone half-angle (rad)
        d[40..44].copy_from_slice(&0.524f32.to_le_bytes()); // params[5] = cone angle (rad)
        d[52..56].copy_from_slice(&0.75f32.to_le_bytes()); // params[8] (last float, at +32)
                                                           // rec1 key must be read exactly at +56.
        d[56..60].copy_from_slice(&0x0009_5c11u32.to_le_bytes());
        d[60..64].copy_from_slice(&2u32.to_le_bytes());

        let recs = parse_light_records(&d, 0, d.len());
        assert_eq!(recs.len(), 2);
        let (k0, l0) = recs[0];
        assert_eq!(k0, 0x0009_5c10);
        assert_eq!(l0.light_type, 1);
        assert_eq!(l0.color, [1.0, 0.5, 0.25]);
        assert_eq!(l0.intensity(), 8.0);
        // Pinned layout: radius/cone-length is params[2], cone half-angles are params[4]/params[5]
        // (see `LightObject::is_spot` — pinned empirically over all 1406 authored lights).
        assert_eq!(l0.radius(), 12.5);
        assert_eq!(l0.cone_inner(), 0.262);
        assert_eq!(l0.cone_angle(), 0.524);
        assert!(!l0.is_spot()); // light_type 1 here is neither the point (2) nor spot (3) value
        assert_eq!(l0.params[8], 0.75);
        assert_eq!(recs[1].0, 0x0009_5c11);
        assert_eq!(recs[1].1.light_type, 2);
        assert_eq!(LightObject::HASH, 0x97e8_ee92);
    }

    /// `light_inventory` joins each LightObject to its entity Transform by key and drops any light
    /// whose key has no Transform (unknown world position).
    #[test]
    fn light_inventory_joins_transform_and_drops_orphan() {
        // Build a minimal one-sub-block UCFX/CHDR/COMP fixture with a Transform COMP and a
        // LightObject COMP. Layout mirrors walk_sub_block_comps: UCFX(hdr) .. CHDR(hdr, entries) ..
        // COMP rows (each: 20B hdr + child descriptors) .. data area (children, offsets relative to
        // the end of the descriptor table).
        fn u32b(v: u32) -> [u8; 4] {
            v.to_le_bytes()
        }
        // --- data-area children (built first so we know their sizes/offsets) ---
        // Transform: two records (light key 0x10 present, plus an orphan-free extra 0x11).
        let mut xform = Vec::new();
        for (key, x) in [(0x10u32, 100.0f32), (0x11u32, 7.0f32)] {
            let mut r = vec![0u8; 42];
            r[0..4].copy_from_slice(&u32b(key));
            r[4..8].copy_from_slice(&x.to_le_bytes()); // pos.x
            r[32..36].copy_from_slice(&1.0f32.to_le_bytes()); // qw
            xform.extend_from_slice(&r);
        }
        // LightObject: key 0x10 (joins) + key 0x99 (orphan, no Transform -> dropped).
        let mut lights = Vec::new();
        for (key, inten) in [(0x10u32, 5.0f32), (0x99u32, 9.0f32)] {
            let mut r = vec![0u8; LightObject::RECORD_STRIDE];
            r[0..4].copy_from_slice(&u32b(key));
            r[8..12].copy_from_slice(&1.0f32.to_le_bytes()); // r
            r[20..24].copy_from_slice(&inten.to_le_bytes()); // intensity
            lights.extend_from_slice(&r);
        }
        let info_t = b"Transform\0";
        let info_l = b"LightObject\0";

        // Descriptor table = 2 COMP rows. Each COMP row: 20B header (tag, _, _, _, num_children) +
        // num_children * 20B child descriptors {ctag, coff(rel data_area), csz, _, _}.
        // COMP0 (Transform): children info, data. COMP1 (LightObject): children info, data.
        let comp_hdr = |num_children: u32| {
            let mut h = vec![0u8; CHUNK_HDR];
            h[0..4].copy_from_slice(b"COMP");
            h[16..20].copy_from_slice(&u32b(num_children));
            h
        };
        let child = |tag: &[u8; 4], coff: u32, csz: u32| {
            let mut h = vec![0u8; CHUNK_HDR];
            h[0..4].copy_from_slice(tag);
            h[4..8].copy_from_slice(&u32b(coff));
            h[8..12].copy_from_slice(&u32b(csz));
            h
        };
        // Compute data-area child offsets (relative to data_area_start), laid out in order:
        // [info_t][xform][info_l][lights].
        let off_info_t = 0u32;
        let off_xform = off_info_t + info_t.len() as u32;
        let off_info_l = off_xform + xform.len() as u32;
        let off_lights = off_info_l + info_l.len() as u32;

        let mut table = Vec::new();
        table.extend(comp_hdr(2));
        table.extend(child(b"info", off_info_t, info_t.len() as u32));
        table.extend(child(b"data", off_xform, xform.len() as u32));
        table.extend(comp_hdr(2));
        table.extend(child(b"info", off_info_l, info_l.len() as u32));
        table.extend(child(b"data", off_lights, lights.len() as u32));

        let mut data_area = Vec::new();
        data_area.extend_from_slice(info_t);
        data_area.extend_from_slice(&xform);
        data_area.extend_from_slice(info_l);
        data_area.extend_from_slice(&lights);

        // Assemble block: UCFX header (size covers CHDR onwards is not required by the walker beyond
        // the +200 search window), CHDR header (entries=2), the descriptor table, then the data area.
        let mut chdr = vec![0u8; 20];
        chdr[0..4].copy_from_slice(b"CHDR");
        chdr[12..16].copy_from_slice(&u32b(2)); // chdr_entries
        let mut block = Vec::new();
        let mut ucfx = vec![0u8; 8];
        ucfx[0..4].copy_from_slice(b"UCFX");
        // ucfx_size: any value; the CHDR search window is ucfx_pos..ucfx_pos+ucfx_size+200.
        ucfx[4..8].copy_from_slice(&u32b(8));
        block.extend_from_slice(&ucfx);
        block.extend_from_slice(&chdr);
        block.extend_from_slice(&table);
        block.extend_from_slice(&data_area);

        let placed = light_inventory(&block);
        assert_eq!(
            placed.len(),
            1,
            "only the light with a matching Transform survives"
        );
        assert_eq!(placed[0].key, 0x10);
        assert_eq!(placed[0].pos, [100.0, 0.0, 0.0]);
        assert_eq!(placed[0].light.intensity(), 5.0);
        assert_eq!(placed[0].light.color, [1.0, 0.0, 0.0]);
    }

    /// A pure-yaw quaternion sample is unit length, and yaw round-trips.
    #[test]
    fn quat_unit_length_and_yaw() {
        let yaw = 1.2345f32;
        let q = [0.0, (yaw * 0.5).sin(), 0.0, (yaw * 0.5).cos()];
        let mag = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
        assert!((mag - 1.0).abs() < 1e-5, "quat mag {mag}");
        assert!((yaw_from_quat(&q) - yaw).abs() < 1e-4);
    }
}
