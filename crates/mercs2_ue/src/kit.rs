//! Character kits: a model of interchangeable parts, and the rules for wearing them together.
//!
//! A person's model is a kit (`mercs2_formats::mixr`): one container holding several heads, bodies,
//! hats and accessories. Each **part** is a skeleton node, and the game shows a part by putting that
//! node's switch into its `visible` state. A kit says which two parts may be worn together, and
//! lists **profiles**: the parts a spawn template may draw from. For each profile the game
//! enumerates every combination the rules allow; a spawned person wears one of them.
//!
//! [`Kit`] hands the parts over as they are, so a caller can assemble a person from them: the
//! mesh with each section's part, the compatibility table, the profiles, and the combinations the
//! game enumerates for each.

use crate::data::{Game, Mesh, Pose};
use mercs2_engine::model::Model;
use mercs2_formats::mixr::Mixr;
use mercs2_formats::orchestrator::machine_node_enable;

/// A kit, to be skinned.
#[derive(Debug)]
pub struct Kit {
    /// Every section of the kit, as authored, with the kit's skeleton and each vertex's bones
    /// ([`Game::skinned_model`]). A section's `node_enabled` is 1 when it is drawn on a person: with
    /// no part worn, or by the one part [`Kit::section_parts`] names for it.
    pub mesh: Mesh,
    /// Per section of [`Kit::mesh`]: the index of the part that shows it, or -1. A section of part
    /// -1 is drawn on everybody when its `node_enabled` is 1, and on nobody when it is 0.
    pub section_parts: Vec<i16>,
    /// One skeleton node hash per part.
    pub parts: Vec<u32>,
    /// `parts × parts`, row-major: 1 when the row's part and the column's may be worn together. It
    /// is not symmetric.
    pub compatible: Vec<u8>,
    /// One hash per profile: what a template's `ModelMixerProfile` holds.
    pub profiles: Vec<u32>,
    /// Per profile, per part: 1 when the profile allows the part.
    pub allowed: Vec<Vec<u8>>,
    /// Per profile: every combination the game enumerates for it, each a bit mask of parts
    /// (`1 << part`), in the game's order (`Mixr::outfits`).
    pub outfits: Vec<Vec<u32>>,
}

/// Each section's part and whether it is drawn, from the node tables: `base` with no part worn and
/// `worn[p]` with part `p` alone. A node a part alone enables is that part's; one `base` enables is
/// everybody's. An error when two parts enable one node, or a part disables a node `base` enables:
/// a mesh per part cannot say either.
fn section_parts(nodes: &[i16], base: &[bool], worn: &[Vec<bool>]) -> Result<Vec<(i16, bool)>, String> {
    // A negative node, or one past the table, is always drawn (`RenderState::node_visible`).
    let on = |table: &[bool], node: i16| node < 0 || table.get(node as usize).copied().unwrap_or(true);
    nodes
        .iter()
        .map(|&node| {
            let by: Vec<usize> = (0..worn.len()).filter(|&p| on(&worn[p], node) != on(base, node)).collect();
            match (on(base, node), by.as_slice()) {
                (true, []) => Ok((-1, true)),
                (false, []) => Ok((-1, false)),
                (false, [p]) => Ok((*p as i16, true)),
                (true, hides) => Err(format!("node {node} is drawn with no part worn and parts {hides:?} hide it")),
                (false, several) => Err(format!("node {node} is shown by parts {several:?}; a section belongs to one part")),
            }
        })
        .collect()
}

impl Game {
    /// Whether the model under this asset hash is a kit (carries a `MIXR`). A model that is not is a
    /// single character or an object, and loads with [`Game::model`].
    pub fn is_kit(&mut self, hash: u32) -> Result<bool, String> {
        let what = |e: String| format!("model 0x{hash:08X}: {e}");
        let model = Model::load(self.assets.base_mut(), hash).map_err(what)?;
        Ok(Mixr::find(&model.resident).map_err(what)?.is_some())
    }

    /// A kit by its model's asset hash. An error when the model carries no `MIXR` (it is not a kit).
    pub fn kit(&mut self, hash: u32) -> Result<Kit, String> {
        let what = |e: String| format!("kit 0x{hash:08X}: {e}");
        let model = Model::load(self.assets.base_mut(), hash).map_err(what)?;
        let mixr = Mixr::find(&model.resident).map_err(what)?.ok_or_else(|| what("the model carries no MIXR: it is not a kit".into()))?;
        let machine = model.machine.as_ref().ok_or_else(|| what("the model has no state machine".into()))?;
        let enabled = |outfit: u32| -> Result<Vec<bool>, String> {
            machine_node_enable(machine, &model.hier, &mixr.outfit_node_states(machine, &model.hier, outfit)?)
        };
        let base = enabled(0).map_err(what)?;
        let worn = (0..mixr.parts.len()).map(|p| enabled(1 << p)).collect::<Result<Vec<_>, _>>().map_err(what)?;
        let mut mesh = self.mesh_of(&model, &|_| false, Pose::Skinned).map_err(what)?;
        let nodes: Vec<i16> = mesh.sections.iter().map(|s| s.node).collect();
        let parts = section_parts(&nodes, &base, &worn).map_err(what)?;
        for (section, (_, drawn)) in mesh.sections.iter_mut().zip(&parts) {
            section.node_enabled = u8::from(*drawn);
        }
        Ok(Kit {
            mesh,
            section_parts: parts.iter().map(|(part, _)| *part).collect(),
            compatible: mixr.compatible.iter().flatten().map(|&c| u8::from(c)).collect(),
            profiles: mixr.profiles.iter().map(|p| p.hash).collect(),
            allowed: mixr.profiles.iter().map(|p| p.allowed.iter().map(|&a| u8::from(a)).collect()).collect(),
            outfits: (0..mixr.profiles.len()).map(|p| mixr.outfits(p)).collect(),
            parts: mixr.parts,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_section_goes_to_the_part_that_shows_it() {
        // Nodes 0..4: 0 drawn on everybody, 1 shown by part 0, 2 by part 1, 3 by nothing.
        let base = [true, false, false, false];
        let worn = [vec![true, true, false, false], vec![true, false, true, false]];
        let got = section_parts(&[0, 1, 2, 3, -1, 9], &base, &worn).unwrap();
        assert_eq!(got, [(-1, true), (0, true), (1, true), (-1, false), (-1, true), (-1, true)]);
        // Two parts showing one node, and a part hiding a node everybody draws, are both errors.
        let both = [vec![true, true, false, false], vec![true, true, false, false]];
        assert!(section_parts(&[1], &base, &both).unwrap_err().contains("shown by parts [0, 1]"));
        let hides = [vec![false, false, false, false]];
        assert!(section_parts(&[0], &base, &hides).unwrap_err().contains("hide it"));
    }
}
