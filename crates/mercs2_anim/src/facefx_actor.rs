//! The FaceFX SDK's actor instance (`vtable 0xBD2460`, constructor `0x727320`, destructor `0x7273a0`) and the
//! runtime lists an actor keeps beside its archive data: the anim groups added after load (`actor+0x68`), the user
//! nodes (`actor+0x78`) and the registry of instances (`actor+0x70`).
//!
//! The exe's actor holds pointers to its instances and each instance points back; here the registry is a list of
//! indices into a slice of instances that the caller passes to every function that walks it, so no object borrows
//! another.
//!
//! The interned-name handles of the exe (`[0x17CF0E0]` is the null name) are [`String`]s; a handle's reference count
//! has no counterpart.

use crate::facefx::{player_state, FaceRig, FxPlayer, UNSET_TIME_F32};
use crate::facefx_graph::FaceGraphState;
use mercs2_formats::facefx::{Actor, AnimGroup, NodeKind};

/// `1.0` (`[0xB9B664]`).
const ONE: f32 = 1.0;
/// `2.0` (`[0xB92874]`).
const TWO: f32 = 2.0;
/// `3.0` (`[0xBA8990]`).
const THREE: f32 = 3.0;

/// One smoothed "user value" register of an instance (a `0x28`-byte record at `instance+0x5C`): the value it
/// blends from, the value it blends to, a pending replacement and the blend's rate. [`UNSET_TIME_F32`]
/// (`[0xB97814]`) marks a word that holds nothing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UserValue {
    /// `+0x00`: the actor node (an index into the actor's nodes) this register drives.
    pub node: usize,
    /// `+0x04`: the node's value, refreshed by [`FxActorInstance::refresh_nodes`] (`0x727840`).
    pub value: f32,
    /// `+0x08`: the value the blend starts from.
    pub from: f32,
    /// `+0x0C`: the value the blend ends at; [`UNSET_TIME_F32`] while the register has no target.
    pub to: f32,
    /// `+0x10`: the next target, taken when the blend finishes; [`UNSET_TIME_F32`] for none.
    pub pending: f32,
    /// `+0x14`: the blended value the update leaves.
    pub out: f32,
    /// `+0x18`: blend rate in 1/seconds; 0 makes [`UserValue::out`] follow [`UserValue::to`] at once.
    pub rate: f32,
    /// `+0x1C`: the rate that goes with [`UserValue::pending`].
    pub pending_rate: f32,
    /// `+0x20`: the time the blend started; [`UNSET_TIME_F32`] until the first update.
    pub start: f32,
    /// `+0x24`: how the node takes the value: the word [`FxActorInstance::write_node_words`] (`0x7276f0`) copies
    /// to the node's `+0x20` ([`crate::facefx_graph::NodeWords::user_op`]). The constructor of the record writes 0.
    pub word24: u32,
}

impl UserValue {
    /// The record `0x727bd0` appends for `node`: every word 0 but `+0x20`, which is [`UNSET_TIME_F32`], and
    /// `+0x0C`, which is 0 too (it is a target of 0, not unset).
    pub fn new(node: usize) -> UserValue {
        UserValue {
            node,
            value: 0.0,
            from: 0.0,
            to: 0.0,
            pending: 0.0,
            out: 0.0,
            rate: 0.0,
            pending_rate: 0.0,
            start: UNSET_TIME_F32,
            word24: 0,
        }
    }
}

/// An actor instance (`this` of `0x727320`, 0x68 bytes): one face component's hold on an actor.
#[derive(Debug, Clone, PartialEq)]
pub struct FxActorInstance<'a> {
    /// `+0x08`: the actor; set once by [`FxActorInstance::set_actor`] and never replaced.
    pub actor: Option<&'a Actor>,
    /// `+0x0C`: while the player is stopped, the update resets the graph's nodes only when this is set.
    pub active: bool,
    /// `+0x10`: the embedded player (`0x40` bytes, vtable `0xBD2484`; its state is at instance `+0x4C`).
    pub player: FxPlayer<'a>,
    /// `+0x50` (data), `+0x54` (capacity), `+0x58` (count): 8-byte entries, an actor node (index) and the
    /// node's word at `node+0x50`, copied by [`FxActorInstance::refresh_nodes`].
    pub nodes: Vec<(usize, f32)>,
    /// `+0x5C` (data), `+0x60` (capacity), `+0x64` (count): the user value registers.
    pub user_values: Vec<UserValue>,
}

impl<'a> FxActorInstance<'a> {
    /// The constructor (`0x727320`, `this` in `esi`): no actor, the player as [`FxPlayer::new`] makes it, both
    /// arrays empty. The constructor then calls `0x7274c0` with a null actor, which returns at once.
    pub fn new() -> FxActorInstance<'a> {
        FxActorInstance { actor: None, active: false, player: FxPlayer::new(), nodes: Vec::new(), user_values: Vec::new() }
    }

    /// `0x727bd0` (`node` in `eax`, `this` in `esi`): append a register for `node` and return true, or return
    /// false when a register for it exists.
    pub fn add_user_value(&mut self, node: usize) -> bool {
        if self.user_values.iter().any(|r| r.node == node) {
            return false;
        }
        self.user_values.push(UserValue::new(node));
        true
    }

    /// `0x727840` (vtable `0xBD2460` slot 5): copy every node word of the entry list into the entry, then every
    /// register's node value into the register. `node_word50` gives the word at `node+0x50` and `node_value` the
    /// node's value (vtable `+0x18` of the node, returned in `st0`). [`FxActorInstance::refresh_from_graph`] takes
    /// both from the actor's graph.
    pub fn refresh_nodes(&mut self, node_word50: impl Fn(usize) -> f32, mut node_value: impl FnMut(usize) -> f32) {
        for e in &mut self.nodes {
            e.1 = node_word50(e.0);
        }
        for r in &mut self.user_values {
            r.value = node_value(r.node);
        }
    }

    /// [`FxActorInstance::refresh_nodes`] (`0x727840`) on `graph`, the words of the actor `rig` was made from. The
    /// words at `+0x50` are all read before the first `GetValue`, as in the exe; a `GetValue` can write them.
    pub fn refresh_from_graph(&mut self, rig: &FaceRig, graph: &mut FaceGraphState) {
        let word50: Vec<f32> = graph.nodes.iter().map(|w| w.previous).collect();
        self.refresh_nodes(
            |n| word50.get(n).copied().unwrap_or(UNSET_TIME_F32),
            |n| rig.node_value(n, graph).unwrap_or(UNSET_TIME_F32),
        );
    }

    /// `0x7276f0` (vtable `0xBD2460` slot 4, `this` in `ecx`): each entry of the list at `+0x50` goes to its node's
    /// `+0x50`, then each register gives its node the blended value (`+0x14` to the node's `+0x1C`) and the operation
    /// (`+0x24` to `+0x20`). The exe moves the two floats through the x87 stack, which quiets a signalling NaN; the
    /// copy here keeps the bits.
    pub fn write_node_words(&self, graph: &mut FaceGraphState) {
        for &(node, word) in &self.nodes {
            if let Some(w) = graph.nodes.get_mut(node) {
                w.previous = word;
            }
        }
        for r in &self.user_values {
            if let Some(w) = graph.nodes.get_mut(r.node) {
                w.user = r.out;
                w.user_op = r.word24 as i32;
            }
        }
    }

    /// The update (`0x7278f0`, `thiscall(this, f32 anim_time, f64 clock)`, `ret 0xC`, returns the state): blends
    /// every register toward its target, then runs the player on the actor's graph
    /// ([`FxPlayer::update_graph`]). In the stopped state with `active` clear it returns 4; with `active` set it
    /// unsets every node's value, track and user words, gives the current-time nodes the clock and returns 2.
    /// `graph` and `rig` are those of the instance's actor.
    ///
    /// A register is skipped while its target is unset. An unset start becomes the clock (as f32). A rate of 0
    /// copies the target to the output. Otherwise `t = (clock - start) * rate`: at `t >= 1` with a pending target
    /// the pending target, rate and start replace the current ones and `t` becomes 0; the output is `from` at
    /// `t <= 0`, `to` at `t >= 1`, else `((2 from - 2 to) t + (3 to - 3 from)) t t + from`, every operation in f32.
    pub fn update(&mut self, graph: &mut FaceGraphState, rig: &FaceRig, anim_time: f32, clock: f64) -> i32 {
        let clock32 = clock as f32;
        for r in &mut self.user_values {
            if r.to == UNSET_TIME_F32 {
                continue;
            }
            if r.start == UNSET_TIME_F32 {
                r.start = clock32;
            }
            if r.rate == 0.0 {
                r.out = r.to;
                continue;
            }
            let mut t = (clock32 - r.start) * r.rate;
            if t >= ONE && r.pending != UNSET_TIME_F32 {
                r.start = clock32;
                r.from = r.to;
                r.to = r.pending;
                r.rate = r.pending_rate;
                r.pending = UNSET_TIME_F32;
                t = 0.0;
            }
            let (from, to) = (r.from, r.to);
            r.out = if 0.0 >= t {
                from
            } else if t >= ONE {
                to
            } else {
                let a = from * TWO - to * TWO;
                let b = to * THREE - from * THREE;
                (a * t + b) * t * t + from
            };
        }
        if self.player.state != player_state::STOPPED {
            return self.player.update_graph(graph, rig, anim_time, clock);
        }
        if !self.active {
            return player_state::STOPPED;
        }
        if self.actor.is_some() {
            graph.reset_nodes();
            graph.set_time(clock);
        }
        player_state::PLAYING
    }

    /// `0x7274c0` (`this`, the actor in `eax`): with no actor yet and a given one, take it (also as the player's),
    /// drop both arrays, register `id` (this instance's index in the caller's slice) in the actor's instance
    /// list, and add a register for each of the actor's user nodes in order.
    ///
    /// The entry list at `+0x50` takes `(node, unset)` for each `FxDeltaNode` of the actor, in node order: the exe
    /// takes the actor's node group of the class `0x7310d0` returns (`0x72d510` looks it up in the group table at
    /// `actor+0x38`) and appends each of its nodes whose class derives from that class.
    pub fn set_actor(&mut self, id: usize, actor: &'a Actor, runtime: &mut FxActorRuntime<'a>) {
        if self.actor.is_some() {
            return;
        }
        self.actor = Some(actor);
        self.nodes.clear();
        self.user_values.clear();
        self.player.actor = Some(actor);
        runtime.instances.push(id);
        self.nodes.extend(
            actor.nodes.iter().enumerate().filter(|(_, n)| matches!(n.kind, NodeKind::Delta)).map(|(i, _)| (i, UNSET_TIME_F32)),
        );
        for &n in &runtime.user_nodes {
            self.add_user_value(n);
        }
    }

    /// The destructor's work (`0x7273a0`): with an actor, remove `id` from the actor's instance list (the first
    /// match; the count falls by one), then free both arrays and release the player's two names. The scalar
    /// deleting wrapper `0x727370` only adds the free of the object.
    pub fn destroy(&mut self, id: usize, runtime: Option<&mut FxActorRuntime<'a>>) {
        if let (Some(_), Some(rt)) = (self.actor, runtime) {
            if let Some(i) = rt.instances.iter().position(|&x| x == id) {
                rt.instances.remove(i);
            }
        }
        self.user_values.clear();
        self.nodes.clear();
        self.player.group_name.clear();
        self.player.anim_name.clear();
    }
}

impl Default for FxActorInstance<'_> {
    fn default() -> Self {
        FxActorInstance::new()
    }
}

/// The registry walks of [`FxActorRuntime`] take instances wherever they are embedded.
impl<'a> AsMut<FxActorInstance<'a>> for FxActorInstance<'a> {
    fn as_mut(&mut self) -> &mut FxActorInstance<'a> {
        self
    }
}

/// What an actor keeps at runtime beside its archive data (`actor+0x68..+0x80`).
#[derive(Debug, Clone, PartialEq)]
pub struct FxActorRuntime<'a> {
    /// The archive's actor: group 0 is the default group (`+0x4C`), the rest are the array at `+0x5C`.
    pub actor: &'a Actor,
    /// `+0x68` (list), `+0x6C` (size): the groups added by [`FxActorRuntime::add_anim_group`], shared by every
    /// instance of the actor. The exe holds copies; the port refers to the loaded sets' groups, so that a player
    /// can keep playing an anim of one while the list changes.
    pub added_groups: Vec<&'a AnimGroup>,
    /// `+0x70` (list), `+0x74` (size): the registered instances, as indices into the slice the caller passes.
    pub instances: Vec<usize>,
    /// `+0x78` (data), `+0x7C` (capacity), `+0x80` (count): the user nodes (indices into `actor.nodes`).
    pub user_nodes: Vec<usize>,
}

impl<'a> FxActorRuntime<'a> {
    pub fn new(actor: &'a Actor) -> FxActorRuntime<'a> {
        FxActorRuntime { actor, added_groups: Vec::new(), instances: Vec::new(), user_nodes: Vec::new() }
    }

    /// `AddAnimGroup` (`0x726430`, the group's anim set in `eax`; its caller is the Lua binding `0x5ada90`): false
    /// when a group of that name is in the added list, the array or the default group; else append the group to
    /// the added list and return true. The exe then links the group's anims to the actor's nodes
    /// (`0x72b900`); the port binds a curve to its node per use ([`crate::facefx::FaceRig::bind`]).
    ///
    /// [`FxPlayer::start_in`] searches the added list first.
    pub fn add_anim_group(&mut self, group: &'a AnimGroup) -> bool {
        let known = self.added_groups.iter().any(|g| g.name == group.name) || self.actor.groups.iter().any(|g| g.name == group.name);
        if known {
            return false;
        }
        self.added_groups.push(group);
        true
    }

    /// `0x7265b0` (the group name in the caller's register): false when the added list has no group of the name;
    /// else stop every registered instance whose player is not stopped, has an actor and plays a group of that
    /// name, take the group out of the list and return true.
    pub fn remove_anim_group<I: AsMut<FxActorInstance<'a>>>(&mut self, instances: &mut [I], name: &str) -> bool {
        let Some(at) = self.added_groups.iter().position(|g| g.name == name) else { return false };
        for &i in &self.instances {
            let p = &mut instances[i].as_mut().player;
            if p.state != player_state::STOPPED && p.group_name == name && p.actor.is_some() {
                p.stop();
            }
        }
        self.added_groups.remove(at);
        true
    }

    /// `0x726800` (the node name in `eax`): false when a user node of that name exists or the actor has no node of
    /// it (`FindNode`, the first match, [`crate::facefx::FaceRig::bind`] maps names the same way); else append the
    /// node to the user nodes, add a register for it to every registered instance, and return true.
    pub fn add_user_node<I: AsMut<FxActorInstance<'a>>>(&mut self, instances: &mut [I], name: &str) -> bool {
        if self.user_nodes.iter().any(|&n| self.actor.nodes[n].name == name) {
            return false;
        }
        let Some(node) = self.actor.nodes.iter().position(|n| n.name == name) else { return false };
        self.user_nodes.push(node);
        for &i in &self.instances {
            instances[i].as_mut().add_user_value(node);
        }
        true
    }
}
