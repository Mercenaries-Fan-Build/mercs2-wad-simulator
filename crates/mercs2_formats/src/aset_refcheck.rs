//! Every ASET row's LOD block references resolve inside the WAD's OWN block table, and each block a
//! chain names holds that asset exactly once.
//!
//! A patch WAD carries ASET rows copied out of a source WAD. Each row packs up to four block
//! indices — `_P000` (`packed_block_ref` hi16) plus `_P001`/`_P002`/`_P003` — and those indices are
//! relative to the archive that owns the row. Copying a block out of an 11,370-block `vz.wad` into a
//! 29-block patch therefore leaves the finer LOD rungs pointing at indices that do not exist in the
//! patch. The engine reads INDX out of range, decodes whatever bytes sit there as a page index and
//! `packed_field`, and can end up sizing a streaming buffer at hundreds of gigabytes. That request
//! can never be satisfied, the node stays pending, so the pending count never drains and the
//! world-streaming gate (`FUN_004b9af0`) never releases — a spinning hang with no crash and no error.
//!
//! Every WAD that loads has zero dangling refs (measured: retail base `vz.wad` 30645 rows; our
//! WORKING dlc01 port patch 5451 rows), while the wardrobe builds that hang carry 22 each.
//! NOTE: there is no Pandemic-shipped `vz-patch.wad` — every vz-patch is a build of ours.
//!
//! Every rung of a chain has to hold its asset exactly once. Rungs install coarsest first, and the
//! ring consumer (`0x4b1160`) re-queues a rung that arrives before the one above it.
//!
//! `mercs2_probe`'s `aset_refcheck` binary and the Workshop's Depot check chain run [`check`].

use crate::aset_type_ids::type_id_for_type_hash;
use crate::ffcs::load_ffcs_archive;
use crate::sges::decompress_block;
use crate::ucfx::parse_block_entry_table;
use std::collections::HashMap;
use std::fs::File;
use std::path::Path;

/// What [`check`] found in one WAD.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefReport {
    pub rows: usize,
    pub blocks: usize,
    /// Rungs of multi-rung chains checked for holding their asset; 0 when a ref dangles (not checked).
    pub rungs: usize,
    /// `(row, asset hash, rung, block)` of every rung naming a block outside the WAD's table.
    pub dangling: Vec<(usize, u32, usize, u16)>,
    /// `(row, asset hash, rung, block, times held)` of every rung whose block does not hold its asset
    /// exactly once.
    pub unheld: Vec<(usize, u32, usize, u16, usize)>,
}

impl RefReport {
    pub fn ok(&self) -> bool {
        self.dangling.is_empty() && self.unheld.is_empty()
    }
}

/// Check the WAD at `path`. An error when it cannot be opened, parsed or a block it names decompressed.
pub fn check(path: &Path) -> Result<RefReport, String> {
    let mut file = File::open(path).map_err(|e| format!("{}: OPEN FAILED: {e}", path.display()))?;
    let size = file.metadata().map(|m| m.len()).map_err(|e| format!("{}: {e}", path.display()))?;
    let archive = load_ffcs_archive(&mut file, size).map_err(|e| format!("{}: PARSE FAILED: {e}", path.display()))?;

    let blocks = archive.indx.len();
    // rung label by position in `lod_chain()`: index 0 is always _P000, then the non-sentinel
    // halves in _P001, _P002, _P003 order.
    let mut dangling: Vec<(usize, u32, usize, u16)> = Vec::new();
    for (row, e) in archive.aset.iter().enumerate() {
        for (rung, blk) in e.lod_chain().iter().enumerate() {
            if (*blk as usize) >= blocks {
                dangling.push((row, e.asset_hash, rung, *blk));
            }
        }
    }

    let mut held: HashMap<u16, HashMap<(u32, u32), usize>> = HashMap::new();
    let (mut unheld, mut rungs) = (Vec::new(), 0usize);
    if dangling.is_empty() {
        for (row, e) in archive.aset.iter().enumerate() {
            let chain = e.lod_chain();
            if chain.len() < 2 {
                continue;
            }
            for (rung, blk) in chain.iter().enumerate() {
                if !held.contains_key(blk) {
                    let dec = decompress_block(&mut file, &archive.indx, *blk).map_err(|err| format!("{}: block {blk}: {err}", path.display()))?;
                    let (_, entries) = parse_block_entry_table(&dec);
                    let mut counts = HashMap::new();
                    for ent in entries {
                        if let Some(type_id) = type_id_for_type_hash(ent.type_hash) {
                            *counts.entry((ent.name_hash, type_id)).or_insert(0usize) += 1;
                        }
                    }
                    held.insert(*blk, counts);
                }
                rungs += 1;
                let count = held[blk].get(&(e.asset_hash, e.type_id)).copied().unwrap_or(0);
                if count != 1 {
                    unheld.push((row, e.asset_hash, rung, *blk, count));
                }
            }
        }
    }
    Ok(RefReport { rows: archive.aset.len(), blocks, rungs, dangling, unheld })
}
