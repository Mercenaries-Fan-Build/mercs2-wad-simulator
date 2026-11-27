//! The engine's script loader: the queue, the stepper and the pump that run a script resource's
//! env, body and `Init` in the order the exe does, over the DEPS graph of the scripts blocks.

use std::collections::{BTreeMap, BTreeSet};

use crate::scripts_block::{container_deps, container_info, ScriptsBlock};
use crate::types::TYPE_HASH_SCRIPT;

/// Every script of `blocks`, by name hash: its INFO name and its DEPS hashes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DepsGraph {
    pub names: BTreeMap<u32, String>,
    pub deps: BTreeMap<u32, Vec<u32>>,
}

impl DepsGraph {
    /// The graph of every script entry of `blocks`. A container whose INFO or DEPS does not read is an
    /// error naming it.
    pub fn of<'b>(blocks: impl IntoIterator<Item = &'b ScriptsBlock>) -> Result<Self, String> {
        let mut g = DepsGraph::default();
        for block in blocks {
            for e in block.entries.iter().filter(|e| e.type_hash == TYPE_HASH_SCRIPT) {
                let name = container_info(&e.bytes).map_err(|m| format!("script 0x{:08X}: INFO: {m}", e.name_hash))?.name;
                let deps = container_deps(&e.bytes).map_err(|m| format!("script {name}: DEPS: {m}"))?;
                g.names.insert(e.name_hash, name);
                g.deps.insert(e.name_hash, deps);
            }
        }
        Ok(g)
    }

    pub fn name(&self, hash: u32) -> String {
        self.names.get(&hash).cloned().unwrap_or_else(|| format!("0x{hash:08X}"))
    }
}

/// A stage of one script's load: the loader's state-2, state-3 and state-4 handlers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// The module's environment is built (`_MODULES[name]`, `_THIS`, `[1]` = its name); its table
    /// exists but holds nothing of its body yet.
    Env,
    /// The body runs.
    Body,
    /// `Init` runs.
    Init,
}

/// One pass of the engine's script loader: one root queued, then pumped until every queued script is
/// ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadPass {
    /// The script queued.
    pub root: u32,
    /// Whether it is loaded by name at a time the model cannot order; false for the engine's own
    /// sequence (`mercs2_quartermaster::imports::LinkChecks::roots`).
    pub by_name: bool,
    /// Every stage the pass ran, in order.
    pub events: Vec<(Stage, u32)>,
    /// Every `(script, dependency)` whose dependency's body had not run when the script's body ran,
    /// in the order the bodies ran: what the script's top-level code reads from the dependency is not
    /// there yet (the dependency's table fills when its body runs).
    pub early: Vec<(u32, u32)>,
}

/// The engine's script loader over a [`DepsGraph`], read from pc-v10: queue `0x59CD30` (push the
/// script at the list head, then queue each DEPS child, so children end up ahead of it; a script is
/// queued once), step `0x59CD70` (a script climbs at most one state past the lowest of its direct
/// children, once per pump pass, guarded by the pass stamp) and pump `0x5A2BC0` (step every queued
/// script head to tail; unlink each one that is ready). Every script starts parsed (state 1); a DEPS
/// entry naming no script of the graph is passed over (M0209 reports it). Live-checked on retail
/// (2026-11-09): with the world's passes `gamebootstrap` then `vz`, the model gives the order the 84
/// scripts of retail's DEPS cycle ran their bodies in, exactly, and with a `load:` library's pass the
/// order its cycle ran in.
struct Loader<'g> {
    g: &'g DepsGraph,
    /// 2 env built, 3 body ran, 4 Init ran, 5 ready; a script not in the map is still parsed (1).
    state: BTreeMap<u32, u8>,
    mark: BTreeMap<u32, u64>,
    stamp: u64,
}

impl<'g> Loader<'g> {
    fn state(&self, r: u32) -> u8 {
        self.state.get(&r).copied().unwrap_or(1)
    }

    fn deps(&self, r: u32) -> impl Iterator<Item = u32> + 'g {
        let g = self.g;
        g.deps.get(&r).into_iter().flatten().copied().filter(move |d| g.names.contains_key(d))
    }

    fn queue(&self, r: u32, list: &mut Vec<u32>, queued: &mut BTreeSet<u32>) {
        if !queued.insert(r) {
            return;
        }
        list.insert(0, r);
        for c in self.deps(r) {
            self.queue(c, list, queued);
        }
    }

    fn step(&mut self, r: u32, top: bool, pass: &mut LoadPass) -> bool {
        if self.state(r) == 5 {
            return true;
        }
        if top {
            self.stamp += 1;
        }
        if self.mark.get(&r) == Some(&self.stamp) {
            return false;
        }
        self.mark.insert(r, self.stamp);
        let mut target = 5;
        for c in self.deps(r) {
            self.step(c, false, pass);
            target = target.min(self.state(c));
        }
        while self.state(r) <= target {
            let s = self.state(r) + 1;
            self.state.insert(r, s);
            match s {
                2 => pass.events.push((Stage::Env, r)),
                3 => {
                    pass.events.push((Stage::Body, r));
                    for d in self.deps(r) {
                        if self.state(d) < 3 && !pass.early.contains(&(r, d)) {
                            pass.early.push((r, d));
                        }
                    }
                }
                _ => {
                    pass.events.push((Stage::Init, r));
                    self.state.insert(r, 5);
                    return true;
                }
            }
            if s == target {
                return false;
            }
        }
        false
    }

    fn pump(&mut self, mut list: Vec<u32>, pass: &mut LoadPass) -> Result<(), String> {
        while !list.is_empty() {
            let was = (self.state.clone(), list.len());
            for r in list.clone() {
                if self.step(r, true, pass) {
                    list.retain(|&x| x != r);
                }
            }
            if (self.state.clone(), list.len()) == was {
                let stuck: Vec<String> = list.iter().map(|&h| self.g.name(h)).collect();
                return Err(format!("the loader model stopped with {} queued and none advancing", stuck.join(", ")));
            }
        }
        Ok(())
    }
}

/// Every load pass the engine makes over `g`. First the engine's own sequence: each of `roots` in
/// turn, every one pumped until ready before the next is queued (the world: `gamebootstrap`, then the
/// level's master; the front end: `shellbootstrap`). Every script that leaves unloaded then loads in a
/// pass of its own, started from the state the sequence left, rooted at each unloaded script no other
/// unloaded script depends on, and at each of `extra` still unloaded (a library's `load:`, a literal
/// by-name route). Those are loaded by name at a time the model cannot order, so each is run on its
/// own.
pub fn load_passes(g: &DepsGraph, roots: &[u32], extra: &BTreeSet<u32>) -> Result<Vec<LoadPass>, String> {
    let mut ld = Loader { g, state: BTreeMap::new(), mark: BTreeMap::new(), stamp: 0 };
    let mut out = Vec::new();
    for &r in roots {
        if !g.names.contains_key(&r) {
            return Err(format!("the loader root 0x{r:08X} is no script of the linked blocks"));
        }
        let mut list = Vec::new();
        ld.queue(r, &mut list, &mut BTreeSet::new());
        let mut pass = LoadPass { root: r, by_name: false, events: Vec::new(), early: Vec::new() };
        ld.pump(list, &mut pass)?;
        out.push(pass);
    }
    let settled = ld.state.clone();
    let unloaded: BTreeSet<u32> = g.names.keys().copied().filter(|h| !settled.contains_key(h)).collect();
    let depended: BTreeSet<u32> = unloaded.iter().flat_map(|&h| ld.deps(h)).filter(|d| unloaded.contains(d)).collect();
    let late: BTreeSet<u32> =
        unloaded.iter().copied().filter(|h| !depended.contains(h) || extra.contains(h)).collect();
    for r in late {
        ld.state = settled.clone();
        let mut list = Vec::new();
        ld.queue(r, &mut list, &mut BTreeSet::new());
        let mut pass = LoadPass { root: r, by_name: true, events: Vec::new(), early: Vec::new() };
        ld.pump(list, &mut pass)?;
        out.push(pass);
    }
    Ok(out)
}
