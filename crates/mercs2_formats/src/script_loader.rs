//! The engine's script loader: the queue, the stepper and the pump that run a script resource's
//! env, body and `Init` in the order the exe does ([`ScriptQueue`]), and a model of the load passes
//! a set of scripts blocks makes ([`load_passes`]).

use std::cell::RefCell;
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

/// The engine's script loader, read from pc-v10: the queue `0x59CD30`, the stepper `0x59CD70` and the
/// pump's walk `0x5A2BC0`, over script resources named by their name hash.
///
/// - **Queue** ([`Self::queue`]): the script goes to the list head, then each DEPS child is queued in
///   DEPS order, each to the head, so children end up ahead of their parent. A script is queued once:
///   the queued flag (`+0x44 & 0x20`) is set and never cleared by the pump.
/// - **Step** ([`Self::step`]): a script at 5 is ready (true). Otherwise a top-level step bumps the
///   pass counter (`[0x1175F2C]`); a script already stamped with this pass returns; else it stamps
///   itself (`+0x48`), steps each DEPS child and takes target = the lowest of 5 and every child's
///   state. While its state is ≤ the target it climbs one state and runs that state's handler
///   (2 env, 3 body, 4 `Init`, after which it is 5 and ready); reaching the target stops it. So a
///   script below its target ends at the target, and one at its target climbs one state.
/// - **Walk** ([`Self::walk`]): every queued script, head to tail, gets a top-level step; a ready one
///   is unlinked. A script queued during the walk goes to the head and waits for the next walk.
///
/// Every script starts parsed (state 1). Every method takes `&self`, so a handler (a body, an `Init`)
/// may read states and queue more scripts while the walk runs. Live-checked on retail (2026-11-09):
/// with the world's passes `gamebootstrap` then `vz`, [`load_passes`] gives the order the 84 scripts
/// of retail's DEPS cycle ran their bodies in, exactly, and with a `load:` library's pass the order
/// its cycle ran in.
/// State F (`+0x44 & 0xF == 0xF`): a handler failed, or a DEPS child did. Terminal; the walk unlinks
/// it.
pub const FAILED: u8 = 0xF;

#[derive(Debug, Default)]
pub struct ScriptQueue {
    inner: RefCell<QueueState>,
}

#[derive(Debug, Default, Clone)]
struct QueueState {
    /// 2 env built, 3 body ran, 4 Init ran, 5 ready; a script not in the map is still parsed (1).
    state: BTreeMap<u32, u8>,
    mark: BTreeMap<u32, u64>,
    /// The pass counter `[0x1175F2C]`.
    stamp: u64,
    /// The queue, head LAST: a queued script is pushed, the walk goes from the end to the start.
    list: Vec<u32>,
    queued: BTreeSet<u32>,
}

impl ScriptQueue {
    /// A loader where the scripts of `state` are at those states and every other one is parsed.
    pub fn with_states(state: BTreeMap<u32, u8>) -> Self {
        ScriptQueue { inner: RefCell::new(QueueState { state, ..QueueState::default() }) }
    }

    /// `r`'s state: 1 parsed, 2 env built, 3 body ran, 5 ready.
    pub fn state(&self, r: u32) -> u8 {
        self.inner.borrow().state.get(&r).copied().unwrap_or(1)
    }

    /// Every script that left state 1, with its state.
    pub fn states(&self) -> BTreeMap<u32, u8> {
        self.inner.borrow().state.clone()
    }

    /// The pass counter: top-level steps made so far.
    pub fn pass(&self) -> u64 {
        self.inner.borrow().stamp
    }

    /// The pass `r` was last stepped in (`+0x48`); a ready script keeps the pass it became ready in.
    pub fn stamp(&self, r: u32) -> Option<u64> {
        self.inner.borrow().mark.get(&r).copied()
    }

    /// The queued scripts, head first.
    pub fn queued(&self) -> Vec<u32> {
        self.inner.borrow().list.iter().rev().copied().collect()
    }

    fn set_state(&self, r: u32, s: u8) {
        self.inner.borrow_mut().state.insert(r, s);
    }

    /// `0x59CD30`: queue `r` and, through `deps`, its DEPS children.
    pub fn queue(&self, r: u32, deps: &dyn Fn(u32) -> Vec<u32>) {
        {
            let mut q = self.inner.borrow_mut();
            if !q.queued.insert(r) {
                return;
            }
            q.list.push(r);
        }
        for c in deps(r) {
            self.queue(c, deps);
        }
    }

    /// A ready script released to no reference (`0x59C730`, after its `Deinit`): it goes from 5 to 3
    /// (`0x649D20`) and leaves the queue with its queued flag cleared — the new-game capture's 15
    /// released scripts read state 3 with `+0x44 & 0x20` clear — so a later queue steps it again,
    /// from 3: its `Init` runs and its body does not.
    pub fn release(&self, r: u32) {
        let mut q = self.inner.borrow_mut();
        q.state.insert(r, 3);
        q.queued.remove(&r);
        q.list.retain(|&x| x != r);
    }

    /// A destroyed script: its state, stamp and queue entry are gone, so a later load reads it anew
    /// and starts it at state 1.
    pub fn forget(&self, r: u32) {
        let mut q = self.inner.borrow_mut();
        q.state.remove(&r);
        q.mark.remove(&r);
        q.queued.remove(&r);
        q.list.retain(|&x| x != r);
    }

    /// `0x59CD70`: step `r` (`top` for a step the walk makes); true when it is ready. `run` is the
    /// handler of the state the script climbs to; its error stops the step and is returned.
    pub fn step<E>(
        &self,
        r: u32,
        top: bool,
        deps: &dyn Fn(u32) -> Vec<u32>,
        run: &mut dyn FnMut(Stage, u32) -> Result<(), E>,
    ) -> Result<bool, E> {
        if self.state(r) == 5 {
            return Ok(true);
        }
        if self.state(r) == FAILED {
            return Ok(false);
        }
        {
            let mut q = self.inner.borrow_mut();
            if top {
                q.stamp += 1;
            }
            let stamp = q.stamp;
            if q.mark.get(&r) == Some(&stamp) {
                return Ok(false);
            }
            q.mark.insert(r, stamp);
        }
        let mut target = 5;
        for c in deps(r) {
            self.step(c, false, deps, run)?;
            if self.state(c) == FAILED {
                // A child at F sends its parent to F (`0x59CD70`'s child loop).
                self.set_state(r, FAILED);
                return Ok(false);
            }
            target = target.min(self.state(c));
        }
        while self.state(r) <= target {
            let s = self.state(r) + 1;
            self.set_state(r, s);
            let stage = match s {
                2 => Stage::Env,
                3 => Stage::Body,
                _ => Stage::Init,
            };
            // A handler that fails sends the script to F (`0x59CE78`).
            if let Err(e) = run(stage, r) {
                self.set_state(r, FAILED);
                return Err(e);
            }
            if stage == Stage::Init {
                self.set_state(r, 5);
                return Ok(true);
            }
            if s == target {
                return Ok(false);
            }
        }
        Ok(false)
    }

    /// `0x5A2BC0`'s walk: a top-level step for every queued script, head to tail; a ready one is
    /// unlinked. A script queued meanwhile (at the head) is first stepped by the next walk. A script whose
    /// handler failed is at F (`0x59CE78`) and unlinked; the walk goes on with the rest and returns the first error.
    pub fn walk<E>(&self, deps: &dyn Fn(u32) -> Vec<u32>, run: &mut dyn FnMut(Stage, u32) -> Result<(), E>) -> Result<(), E> {
        let mut first = None;
        let mut i = self.inner.borrow().list.len();
        while i > 0 {
            i -= 1;
            let Some(&r) = self.inner.borrow().list.get(i) else { continue };
            let ready = match self.step(r, true, deps, run) {
                Ok(ready) => ready,
                Err(e) => {
                    first.get_or_insert(e);
                    false
                }
            };
            if ready || self.state(r) == FAILED {
                let mut inner = self.inner.borrow_mut();
                if let Some(at) = inner.list.iter().position(|&x| x == r) {
                    inner.list.remove(at);
                }
            }
        }
        first.map_or(Ok(()), Err)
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
    // A DEPS entry naming no script of the graph is passed over (M0209 reports it).
    let deps = |r: u32| -> Vec<u32> {
        g.deps.get(&r).into_iter().flatten().copied().filter(|d| g.names.contains_key(d)).collect()
    };
    let q = ScriptQueue::default();
    let mut out = Vec::new();
    for &r in roots {
        if !g.names.contains_key(&r) {
            return Err(format!("the loader root 0x{r:08X} is no script of the linked blocks"));
        }
        out.push(model_pass(g, &q, r, false, &deps)?);
    }
    let settled = q.states();
    let unloaded: BTreeSet<u32> = g.names.keys().copied().filter(|h| !settled.contains_key(h)).collect();
    let depended: BTreeSet<u32> = unloaded.iter().flat_map(|&h| deps(h)).filter(|d| unloaded.contains(d)).collect();
    let late: BTreeSet<u32> =
        unloaded.iter().copied().filter(|h| !depended.contains(h) || extra.contains(h)).collect();
    for r in late {
        let q = ScriptQueue::with_states(settled.clone());
        out.push(model_pass(g, &q, r, true, &deps)?);
    }
    Ok(out)
}

/// One pass of [`load_passes`]: queue `root`, then walk until nothing is queued, recording every
/// stage. A walk that changes nothing is an error naming what is stuck.
fn model_pass(g: &DepsGraph, q: &ScriptQueue, root: u32, by_name: bool, deps: &dyn Fn(u32) -> Vec<u32>) -> Result<LoadPass, String> {
    q.queue(root, deps);
    let mut pass = LoadPass { root, by_name, events: Vec::new(), early: Vec::new() };
    while !q.queued().is_empty() {
        let was = (q.states(), q.queued().len());
        q.walk::<String>(deps, &mut |stage, r| {
            pass.events.push((stage, r));
            if stage == Stage::Body {
                for d in deps(r) {
                    if q.state(d) < 3 && !pass.early.contains(&(r, d)) {
                        pass.early.push((r, d));
                    }
                }
            }
            Ok(())
        })?;
        if (q.states(), q.queued().len()) == was {
            let stuck: Vec<String> = q.queued().iter().map(|&h| g.name(h)).collect();
            return Err(format!("the loader model stopped with {} queued and none advancing", stuck.join(", ")));
        }
    }
    Ok(pass)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deps_of<'a>(edges: &'a [(u32, &'a [u32])]) -> impl Fn(u32) -> Vec<u32> + 'a {
        move |r| edges.iter().find(|(n, _)| *n == r).map(|(_, d)| d.to_vec()).unwrap_or_default()
    }

    /// `0x59CD30` puts the parent at the head first and then each child, so for P → [A, B], A → [C]
    /// the list reads B, C, A, P; the walk runs them in that order, each one's env, body and Init
    /// before the next.
    #[test]
    fn the_walk_runs_the_list_head_first_each_script_whole() {
        const P: u32 = 1;
        const A: u32 = 2;
        const B: u32 = 3;
        const C: u32 = 4;
        let edges: [(u32, &[u32]); 2] = [(P, &[A, B]), (A, &[C])];
        let deps = deps_of(&edges);
        let q = ScriptQueue::default();
        q.queue(P, &deps);
        assert_eq!(q.queued(), vec![B, C, A, P]);
        let mut events = Vec::new();
        q.walk::<()>(&deps, &mut |s, r| {
            events.push((s, r));
            Ok(())
        })
        .unwrap();
        let want: Vec<(Stage, u32)> =
            [B, C, A, P].iter().flat_map(|&r| [(Stage::Env, r), (Stage::Body, r), (Stage::Init, r)]).collect();
        assert_eq!(events, want);
        assert!(q.queued().is_empty());
        assert_eq!(q.pass(), 4, "one pass per list node");
        assert_eq!((q.stamp(B), q.stamp(C), q.stamp(A), q.stamp(P)), (Some(1), Some(2), Some(3), Some(4)));
    }

    /// The stepper stops a script below its target AT the target, and climbs one at its target by
    /// one state: a parent whose child holds at 3 runs its body in one pass and its Init in the next.
    #[test]
    fn a_script_at_its_target_climbs_one_state() {
        const P: u32 = 1;
        const K: u32 = 2;
        let edges: [(u32, &[u32]); 1] = [(P, &[K])];
        let deps = deps_of(&edges);
        let q = ScriptQueue::with_states(BTreeMap::from([(K, 2)]));
        let mut events = Vec::new();
        let mut run = |s: Stage, r: u32| -> Result<(), ()> {
            events.push((s, r));
            Ok(())
        };
        // No children: the target is 5, so from 2 the script runs its body and its Init.
        assert!(q.step(K, true, &deps, &mut run).unwrap());
        assert_eq!(events, vec![(Stage::Body, K), (Stage::Init, K)]);

        let q = ScriptQueue::with_states(BTreeMap::from([(K, 3)]));
        let held = |r: u32| if r == P { vec![K] } else { Vec::new() };
        // A child the parent's step cannot advance (it was stamped this pass) holds its state.
        let mut events = Vec::new();
        q.inner.borrow_mut().stamp = 7;
        q.inner.borrow_mut().mark.insert(K, 8);
        assert!(!q.step(P, true, &held, &mut |s, r| -> Result<(), ()> {
            events.push((s, r));
            Ok(())
        })
        .unwrap());
        assert_eq!(events, vec![(Stage::Env, P), (Stage::Body, P)], "below its target 3: ends at 3");
        q.inner.borrow_mut().mark.insert(K, 9);
        let mut events = Vec::new();
        assert!(q.step(P, true, &held, &mut |s, r| -> Result<(), ()> {
            events.push((s, r));
            Ok(())
        })
        .unwrap());
        assert_eq!(events, vec![(Stage::Init, P)], "at its target 3: climbs to 4, runs Init, is ready");
    }

    /// A released script sits at 3 off the queue; queued again, the walk runs its `Init` alone. A
    /// forgotten one starts over at 1 and runs env, body and `Init`.
    #[test]
    fn a_released_script_requeues_into_its_init_and_a_forgotten_one_starts_over() {
        const K: u32 = 1;
        let deps = |_: u32| Vec::new();
        let q = ScriptQueue::default();
        let mut events = Vec::new();
        let mut run = |s: Stage, r: u32| -> Result<(), ()> {
            events.push((s, r));
            Ok(())
        };
        q.queue(K, &deps);
        q.walk(&deps, &mut run).unwrap();
        assert_eq!(q.state(K), 5);
        q.release(K);
        assert_eq!((q.state(K), q.queued()), (3, vec![]));
        q.queue(K, &deps);
        assert_eq!(q.queued(), vec![K], "the queued flag was cleared");
        q.walk(&deps, &mut run).unwrap();
        assert_eq!(q.state(K), 5);
        q.forget(K);
        assert_eq!((q.state(K), q.stamp(K)), (1, None));
        q.queue(K, &deps);
        q.walk(&deps, &mut run).unwrap();
        let want = [Stage::Env, Stage::Body, Stage::Init, Stage::Init, Stage::Env, Stage::Body, Stage::Init];
        assert_eq!(events, want.iter().map(|&s| (s, K)).collect::<Vec<_>>());
    }
}
