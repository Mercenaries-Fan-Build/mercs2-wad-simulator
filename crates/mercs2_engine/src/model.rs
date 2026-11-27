//! A model, assembled from the parts the WAD scatters across blocks.
//!
//! A vehicle is not one container. Its geometry is split across a chain of blocks named
//! `<model>_P00N_Q(3-N)`, coarsest first — the same c3 LOD-block scheme that carries a texture's
//! higher mips (see [`crate::wad::extract_texture_hires`]). Only the RESIDENT (coarsest) block ships
//! the object itself:
//!
//! | chunk | resident `P000` | streamed `P001` / `P002` |
//! |---|---|---|
//! | `HIER` skeleton, `SEGM` segments, `MTRL` materials, `PHY2`, `SWIT`/`CEXE` destruction machine | yes | **absent** |
//! | `GEOM`/`MESH`/`PRMG`/`PRMT`/`IBUF` geometry, `INDX` | yes (coarse meshes) | yes (finer meshes) |
//!
//! So the object is `geometry(rung) x INDX(rung) x SEGM/HIER/MTRL/machine(resident)`. The resident
//! `SEGM` is the **master segment table for the whole chain** — `ch_veh_tank_ztz98` has 130 records
//! serving 12 coarse + 35 + 63 groups — and each rung's `INDX[group]` names a row in it. Resolving a
//! rung against its own (missing) SEGM is what made every vehicle render as a low-poly proxy: the
//! tank's resident block holds 4,435 triangles, its `_P002_Q1` block holds 28,620.
//!
//! Every group keeps its resident SEGM row's LOD mask (byte 3) as the file has it, and the draw gate
//! tests it against the object's `view_state` as retail does; which rungs the selector may pick is
//! the model's minLOD from the finest block loaded ([`LodModel`]). Characters ship a single block and
//! no chain.

use crate::mesh::{self, DrawGroup, Vertex};
use crate::render_state::RenderState;
use crate::wad::{self, Wad};
use mercs2_formats::model_cubeize::{ModelHeader, SegRec};
use mercs2_formats::orchestrator::{HierNode, StateMachine};
use mercs2_formats::render_node;

/// One rung of the chain: the geometry from a single block, already bound to the resident skeleton.
pub struct Rung {
    /// `0` = resident/coarsest, higher = finer (the `N` in `_P00N_`).
    pub level: u8,
    pub block: u16,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// Draw groups, each carrying the node + LOD mask from the RESIDENT `SEGM` record its `INDX`
    /// row named.
    pub draws: Vec<DrawGroup>,
    /// Bounds and rig for this rung's geometry (the rig comes from the resident skeleton).
    pub stats: crate::mesh::ModelStats,
}

impl Rung {
    /// The LOD rungs this block's geometry actually serves (union of its groups' masks).
    pub fn lod_bits(&self) -> u8 {
        self.draws.iter().fold(0u8, |a, d| a | d.lod_mask)
    }

    pub fn triangles(&self) -> u32 {
        self.draws.iter().map(|d| d.index_count / 3).sum()
    }
}

/// The whole object: the resident block's identity, plus every geometry rung the WAD ships for it.
pub struct Model {
    pub name_hash: u32,
    /// The resident container — the authority for skeleton, segments, materials, physics, machine.
    pub resident: Vec<u8>,
    pub header: Option<ModelHeader>,
    pub hier: Vec<HierNode>,
    /// Master segment table: every rung's `INDX` indexes THIS.
    pub segm: Vec<SegRec>,
    pub machine: Option<StateMachine>,
    /// Coarsest first.
    pub rungs: Vec<Rung>,
}

impl Model {
    /// Load and assemble a model by asset hash: walk its LOD-block chain, bind every rung's groups
    /// through the resident `SEGM`/`HIER`/`MTRL`.
    pub fn load(wad: &mut Wad, name_hash: u32) -> Result<Model, String> {
        let lods = wad::extract_model_lods(wad, name_hash)?;
        let resident = lods[0].container.clone();

        let mut rungs = Vec::new();
        for l in &lods {
            // The resident rung binds against itself; finer rungs borrow its SEGM/HIER/MTRL.
            let res = if l.level == lods[0].level { None } else { Some(resident.as_slice()) };
            let (vertices, indices, mut draws, stats) =
                mesh::build_indexed_rung(&l.container, res, None)?;
            // The builder sees one container; only here do we know which rung it is. Exporters rely
            // on this to keep the detail levels apart (they all re-author the same HIER nodes).
            for d in &mut draws {
                d.rung = l.level;
            }
            rungs.push(Rung { level: l.level, block: l.block, vertices, indices, draws, stats });
        }

        Ok(Model {
            name_hash,
            header: mercs2_formats::model_cubeize::parse_model_header(&resident),
            hier: mercs2_formats::orchestrator::parse_hier(&resident),
            segm: mercs2_formats::model_cubeize::parse_segm(&resident),
            machine: mercs2_formats::orchestrator::parse_state_machine(&resident),
            rungs,
            resident,
        })
    }

    /// LOD rung count from the model header (`+0x34`), i.e. `maxLOD`.
    pub fn lod_count(&self) -> u32 {
        self.header.as_ref().map(|h| h.lod_count).unwrap_or(1)
    }

    /// Every draw group in the object that survives the render gate, as `(rung, group)`: clause 2 on
    /// the group's SEGM row's LOD mask and clause 3 on its node, over every loaded block.
    pub fn visible_draws<'a>(&'a self, state: &RenderState) -> Vec<(&'a Rung, &'a DrawGroup)> {
        let mut out = Vec::new();
        for r in &self.rungs {
            for d in r.draws.iter().filter(|d| state.segment_visible(d.lod_mask, d.node)) {
                out.push((r, d));
            }
        }
        out
    }

    /// Total triangles across the whole chain (all rungs) — the "raid array" reassembled.
    pub fn triangles(&self) -> u32 {
        self.rungs.iter().map(|r| r.triangles()).sum()
    }

    /// Flatten every rung into ONE vertex/index buffer with rebased draw groups — the shape both the
    /// renderer and the workshop want to upload. Each group keeps its SEGM row's LOD mask, so a
    /// consumer runs the normal draw gate against the object's `view_state`.
    pub fn flatten(&self) -> (Vec<Vertex>, Vec<u32>, Vec<DrawGroup>, mesh::ModelStats) {
        let (mut verts, mut indices, mut draws) = (Vec::new(), Vec::new(), Vec::new());
        let mut stats: Option<mesh::ModelStats> = None;
        for r in &self.rungs {
            let (vbase, ibase) = (verts.len() as u32, indices.len() as u32);
            verts.extend_from_slice(&r.vertices);
            indices.extend(r.indices.iter().map(|x| x + vbase));
            draws.extend(r.draws.iter().cloned().map(|mut g| {
                g.index_start += ibase;
                g
            }));
            match &mut stats {
                Some(s) => s.absorb(&r.stats),
                None => stats = Some(r.stats.clone()),
            }
        }
        let mut stats = stats.unwrap_or_else(|| self.rungs[0].stats.clone());
        stats.vertices = verts.len();
        (verts, indices, draws, stats)
    }
}

/// What the LOD selector reads of a model (`M`): the header fields `FUN_00470D60` copies at load,
/// minLOD, the per-rung SEGM row lists `M+0x94`, and the box and radius its render object gets at
/// activation.
#[derive(Clone, Debug, PartialEq)]
pub struct LodModel {
    /// `M+0x7C` (header `+0x34`): the rung count; the top rung is one less.
    pub rung_count: i32,
    /// `M+0x80`: the lowest set bit of the slot mask of the finest block loaded.
    pub min_lod: i32,
    /// `M+0x84` (header `+0x38`): the LOD unit distance.
    pub unit: f32,
    /// `M+0x88` (header `+0x3C`): the crossfade sharpness.
    pub sharpness: f32,
    /// `M+0x18` (header `+0x1C`) bit 9: the object's view state spreads over three rungs.
    pub spread: bool,
    /// `M+0x8C..+0x93` (header `+0x40..+0x47`): one u16 rung mask per streaming slot; slot `s` is the
    /// block `_P00N` with `N = 3 − s`.
    pub slot_masks: [u16; 4],
    /// `M+0x94`: for each rung L, the SEGM rows whose LOD mask has bit L, ascending (the load
    /// finaliser `0x46FEA5`–`0x470004`).
    pub rung_rows: Vec<Vec<u32>>,
    /// The render object's box `ro+0x94..+0xA8` at activation ([`render_node::posed_box`]) and the
    /// radius `ro+0x90` derived from it.
    pub posed_box: ([f32; 3], [f32; 3]),
    pub radius: f32,
}

impl LodModel {
    /// The per-rung row lists from SEGM byte 3 (`M+0x50` rows, `M+0x4C` count).
    pub fn rung_rows(segm: &[SegRec], rung_count: i32) -> Vec<Vec<u32>> {
        (0..rung_count.max(0) as u32)
            .map(|l| (0..segm.len() as u32).filter(|&i| l < 8 && segm[i as usize].state_mask >> l & 1 == 1).collect())
            .collect()
    }

    /// minLOD for the finest loaded block `level` (`_P00N`): `ctz(M+0x8C[3 − N])` as the writers
    /// `0x46FE79`, `0x47048A` and `0x4704E7` store it. A slot whose mask is 0 has no rung to give: an
    /// error.
    pub fn min_lod_for(slot_masks: &[u16; 4], level: u8) -> Result<i32, String> {
        let slot = 3usize.checked_sub(level as usize).ok_or_else(|| format!("block _P{level:03} has no streaming slot"))?;
        match slot_masks[slot] {
            0 => Err(format!("streaming slot {slot} (block _P{level:03}) has an empty rung mask")),
            m => Ok(m.trailing_zeros() as i32),
        }
    }
}

impl Model {
    /// The model's [`LodModel`], with every block of its chain loaded: minLOD from the finest one.
    pub fn lod(&self) -> Result<LodModel, String> {
        let h = mercs2_formats::model_cubeize::model_header_bytes(&self.resident).ok_or("no INFO header")?;
        if h.len() < 0x48 {
            return Err(format!("the INFO header is {} bytes; the LOD fields end at 0x48", h.len()));
        }
        let u32_at = |o: usize| u32::from_le_bytes([h[o], h[o + 1], h[o + 2], h[o + 3]]);
        let u16_at = |o: usize| u16::from_le_bytes([h[o], h[o + 1]]);
        let rung_count = u32_at(0x34) as i32;
        let slot_masks = [u16_at(0x40), u16_at(0x42), u16_at(0x44), u16_at(0x46)];
        let finest = self.rungs.iter().map(|r| r.level).max().ok_or("a model with no block")?;
        let enable = render_node::activation_enable(&self.resident)?;
        let posed_box = render_node::posed_box(&self.resident, &enable)?;
        Ok(LodModel {
            rung_count,
            min_lod: LodModel::min_lod_for(&slot_masks, finest)?,
            unit: f32::from_bits(u32_at(0x38)),
            sharpness: f32::from_bits(u32_at(0x3C)),
            spread: u32_at(0x1C) >> 9 & 1 == 1,
            slot_masks,
            rung_rows: LodModel::rung_rows(&self.segm, rung_count),
            radius: render_node::box_sphere(posed_box.0, posed_box.1).1,
            posed_box,
        })
    }
}
