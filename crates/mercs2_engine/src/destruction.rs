//! Engine wiring for [`mercs2_destruction`]: where the machines come from, the commands of their scripts performed on
//! the streaming world, and the switched nodes shown.
//!
//! ```text
//! GameplaySystems::machine_pass          // the parts' queue 0x0123B040 → mercs2_destruction::deliver
//!     → Scripted::perform(command, ...)  // spawn, link, unlink; the kills and deletions go to their queues
//!     → take_node_switches → show_nodes  // the draw gate's clause 3 (RenderState::node_enable)
//! ```

use std::collections::HashMap;

use mercs2_core::World;
use mercs2_destruction::{Command, DestructionAssets};
use mercs2_formats::orchestrator::{HierNode, StateMachine};

use crate::game_world::{PieceDress, StreamingWorld};

/// Per-model destruction assets, keyed by model name-hash.
///
/// [`crate::model::Model`] already parses `machine` and `hier` when it loads, but a `Model` is
/// transient — it is flattened into GPU buffers and dropped. This keeps the two pieces the runtime
/// still needs, which is a few hundred bytes per model against re-parsing the resident block.
#[derive(Default)]
pub struct DestructionStore {
    entries: HashMap<u32, (Option<StateMachine>, Vec<HierNode>)>,
}

impl DestructionStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a model's machine + HIER. Call this wherever a model is loaded; idempotent per hash.
    pub fn insert(&mut self, model: u32, machine: Option<StateMachine>, hier: Vec<HierNode>) {
        self.entries.entry(model).or_insert((machine, hier));
    }

    /// Whether the store knows `model`, with a machine or without.
    pub fn contains(&self, model: u32) -> bool {
        self.entries.contains_key(&model)
    }

    /// Whether this model is governed by a destruction machine at all (most props are not).
    pub fn is_destructible(&self, model: u32) -> bool {
        self.entries.get(&model).is_some_and(|(m, _)| m.is_some())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl DestructionAssets for DestructionStore {
    fn machine(&self, model: u32) -> Option<&StateMachine> {
        self.entries.get(&model).and_then(|(m, _)| m.as_ref())
    }
    fn hier(&self, model: u32) -> Option<&[HierNode]> {
        self.entries.get(&model).map(|(_, h)| h.as_slice())
    }
}

/// The nodes one object's machine switched in a step.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeSwitches {
    pub entity: mercs2_core::Entity,
    /// How many nodes its model has.
    pub count: usize,
    /// `(node index, drawn now)`.
    pub nodes: Vec<(usize, bool)>,
}

/// The slice of the render side the node switches need: per-entity render state, get and set.
///
/// Narrow on purpose. [`crate::scene::Scene`] owns a GPU device, so a function taking `&mut Scene`
/// cannot be tested without one; taking this instead makes it a pure data operation with a
/// two-line fake in tests, and a `Scene` with the world's scope ([`ScopedScene`]) satisfies it with
/// the accessors it already had.
pub trait EntityRenderStates {
    fn render_state(&self, e: mercs2_core::Entity) -> Option<&crate::render_state::RenderState>;
    fn set_render_state(&mut self, e: mercs2_core::Entity, rs: crate::render_state::RenderState);
}

/// A scene and the scope it keeps one world's entities under (`scene::WorldScope`).
pub struct ScopedScene<'a> {
    pub scene: &'a mut crate::scene::Scene,
    pub scope: crate::scene::WorldScope,
}

impl EntityRenderStates for ScopedScene<'_> {
    fn render_state(&self, e: mercs2_core::Entity) -> Option<&crate::render_state::RenderState> {
        self.scene.entity_render_state(self.scope, e)
    }
    fn set_render_state(&mut self, e: mercs2_core::Entity, rs: crate::render_state::RenderState) {
        self.scene.set_entity_render_state(self.scope, e, rs);
    }
}

/// Put what a machine switched into the entity's render state, whose node table the draw gate reads (clause 3). The
/// other nodes keep what they have: the vehicle code switches lamps there too.
pub fn show_nodes(states: &mut dyn EntityRenderStates, switches: &NodeSwitches) {
    if switches.nodes.is_empty() {
        return;
    }
    let mut rs = states.render_state(switches.entity).cloned().unwrap_or_default();
    if rs.node_enable.len() < switches.count {
        rs.node_enable.resize(switches.count, true);
    }
    for &(i, on) in &switches.nodes {
        if let Some(node) = rs.node_enable.get_mut(i) {
            *node = on;
        }
    }
    states.set_render_state(switches.entity, rs);
}

/// What a script's commands ask of the queues, beside what [`Scripted::perform`] does itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Asked {
    /// For the kill queue (`FUN_0042BE60`).
    pub kills: Vec<u32>,
    /// For the delete queue (`FUN_004F30D0`).
    pub deletes: Vec<u32>,
    /// The list `0x00ED2260` of collected objects.
    pub collected: Vec<u32>,
    /// Commands or parts of them the port does not do: the handler's address (the command's or the template's hash when
    /// there is none) and what it is.
    pub unported: Vec<(u32, String)>,
}

/// An object whose machine runs a script, and what the script's names are looked up in.
pub(crate) struct Scripted<'a> {
    pub guid: u32,
    pub model: u32,
    pub stream: &'a mut StreamingWorld,
    pub store: &'a DestructionStore,
    pub templates: Option<&'a crate::combat::WeaponTemplates>,
}

impl Scripted<'_> {
    /// Perform one command on the streaming world; what belongs on a queue goes into `asked`.
    pub fn perform(&mut self, command: &Command, world: &mut World, asked: &mut Asked) -> Result<(), String> {
        let guid = self.guid;
        match command {
            Command::StartEmitter { effect, node } => {
                if self.stream.start_emitter(world, guid, *effect, *node)?.is_none() {
                    asked.unported.push((*effect, format!("StartEmitter at node 0x{node:08X}: no template of that name, or no such node on the model: nothing starts")));
                }
            }
            Command::StopEmitter { effect, node } => {
                for child in self.stream.linked_at(guid, *node, Some(*effect)) {
                    self.stream.physical_link_remove(guid, child)?;
                    asked.deletes.push(child);
                }
            }
            Command::CreateObject(piece) => {
                let template = self.remapped(piece);
                let Some((state, table)) = mercs2_destruction::piece_state(self.store, self.model, piece.node, piece.state)? else { return Ok(()) };
                if !self.stream.create_piece(world, guid, piece, template, PieceDress { model: self.model, table }, state)? {
                    asked.unported.push((template, "CreateObject: no template of that name: no piece".to_string()));
                }
            }
            Command::Kill { destroy: true } => asked.kills.push(guid),
            Command::Kill { destroy: false } => asked.deletes.push(guid),
            Command::KillLinked { hardpoint } => asked.kills.extend(self.stream.linked_at(guid, *hardpoint, None)),
            Command::DeleteLinked { link } => {
                // `0x4D4D20`: the rows whose `+4` word is the argument go (`0x4D4D9F`); each one deleted becomes the word
                // the rows after it are matched against (`local_34 = iVar2`, `0x4D4DB3`).
                let mut word = *link;
                for child in self.stream.linked_under(guid) {
                    if self.stream.link_word(child) == Some(word) {
                        self.stream.physical_link_remove(guid, child)?;
                        asked.deletes.push(child);
                        word = child;
                    }
                }
            }
            Command::CollectLinked { link } => asked.collected.extend(self.stream.linked_by_word(guid, *link).first()),
            Command::DamageCollected { share } => {
                // `0x004D3C80`: every part of each loses `share` of its full health. All of it is the object's death
                // (`0x00522490`'s test for a part left); a smaller share needs the parts' own damage, which is not ported.
                let listed = std::mem::take(&mut asked.collected);
                if *share >= 1.0 {
                    asked.kills.extend(listed);
                } else if !listed.is_empty() {
                    asked.unported.push((0x004D_3820, format!("a damage of {share} of each part of what hangs on it")));
                }
            }
            Command::Unlink { link } => {
                for child in self.stream.linked_by_word(guid, *link) {
                    self.stream.physical_link_remove(guid, child)?;
                }
            }
            Command::Other { command, args } => asked.unported.push((*command, format!("the command 0x{command:08X} with {args:08X?}"))),
        }
        Ok(())
    }

    /// The template name of a piece: the object's `OSMParameter` row (its own, else its template's) named after the piece's
    /// node, else after the script's name, puts its value in its place (`0x004D2E7E`, `0x004D2E8F`).
    fn remapped(&self, piece: &mercs2_destruction::Piece) -> u32 {
        let rows = self.templates.and_then(|t| {
            let rows = &t.osm_parameter;
            rows.get(&self.guid).or_else(|| rows.get(&self.stream.template_of(self.guid)?))
        });
        let value = |name: u32| rows.and_then(|r| r.iter().find(|r| r.0 == name)).map(|r| r.1);
        value(piece.node).or_else(|| value(piece.template)).unwrap_or(piece.template)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A two-line stand-in for the render side, so it is testable without a GPU.
    #[derive(Default)]
    struct FakeStates(HashMap<mercs2_core::Entity, crate::render_state::RenderState>);
    impl EntityRenderStates for FakeStates {
        fn render_state(&self, e: mercs2_core::Entity) -> Option<&crate::render_state::RenderState> {
            self.0.get(&e)
        }
        fn set_render_state(&mut self, e: mercs2_core::Entity, rs: crate::render_state::RenderState) {
            self.0.insert(e, rs);
        }
    }

    /// The switched nodes reach the predicate the renderer calls; the level of detail and the other nodes stay.
    #[test]
    fn switched_nodes_reach_the_draw_gate() {
        let mut w = World::new();
        let e = w.spawn((1u8,));
        let mut st = FakeStates::default();
        show_nodes(&mut st, &NodeSwitches { entity: e, count: 4, nodes: vec![] });
        assert!(st.render_state(e).is_none(), "nothing switched, nothing written");
        st.set_render_state(e, crate::render_state::RenderState { lod: 2, view_state: 0x04, node_enable: vec![true, false, true, false] });
        show_nodes(&mut st, &NodeSwitches { entity: e, count: 4, nodes: vec![(2, false), (3, true), (9, true)] });
        let rs = st.render_state(e).unwrap();
        assert_eq!(rs.node_enable, [true, false, false, true], "node 1 was the vehicle code's");
        assert_eq!((rs.lod, rs.view_state), (2, 0x04));
        assert!(!rs.node_visible(2) && rs.node_visible(3) && rs.node_visible(-1));
    }

    #[test]
    fn a_model_with_no_machine_is_not_destructible() {
        let mut s = DestructionStore::new();
        s.insert(9, None, Vec::new());
        assert!(s.contains(9) && !s.is_destructible(9) && !s.contains(8));
        assert!(s.machine(9).is_none());
        assert!(s.hier(9).is_some(), "hier is still served even without a machine");
        s.insert(9, Some(StateMachine { switch_slots: vec![], nodes: vec![] }), Vec::new());
        assert_eq!((s.is_destructible(9), s.len()), (false, 1), "the first read of a model stays");
    }
}
