//! The behaviours of a person the reactor keeps ([`crate::reactor::Actor`]): how each node chooses among its children,
//! enters, updates and leaves them, and what the nodes that make a person flee do.
//!
//! A node's virtual calls go through [`Tree`]; [`Running`] answers them by the addresses in the node's vtable
//! ([`SLOTS`]), and a slot whose code is not here logs its address once and does nothing (a score answers 0, a body
//! 0, a choice no). The exe's profiler (`[0x1175E52]`, the node's `+0x6C`) is left out. Nothing calls [`run`].

use mercs2_core::d3dx;
use mercs2_core::glam::Vec3;
use mercs2_core::random::Lcg;
use mercs2_formats::hash::pandemic_hash_m2;

use crate::mind::Command;
use crate::post::Message;
use crate::reactor::{
    fake_dead_health, forward, gather, later, log_once, position_or_zero, set_up_actor, velocity_or_zero, Actor, Behaviour, Gathered,
    Path, Reactor, COOLDOWN, FLT_MAX_WORD, PANIC_SECONDS,
};
use crate::search::point_segment_distance_squared;

/// `+0x2C` bit 0: the parent's last choice took the node.
pub const CHOSEN: u32 = 1;
/// Bit 1: the node is entered.
pub const RUNNING: u32 = 2;
/// Bit 3: every choice passes the node by.
pub const SKIP: u32 = 8;
/// Bit 5: the node is discarded once its update has answered.
pub const ONCE: u32 = 0x20;
/// Bit 6: the node is discarded when it is next left.
pub const DISCARD: u32 = 0x40;
/// Bit 7: what a choice answers when it takes no child.
pub const EMPTY_ANSWER: u32 = 0x80;
/// Bit 10: the node is passed by while the actor's `+0x78` is 0.
pub const NEEDS_VIEW: u32 = 0x400;

/// The most children `0x593300` weighs (`0x5936E2`).
const WEIGHED: usize = 100;
/// `[0xB9B664]`: the score of a node that wants to run.
const WANTS: f32 = 1.0;
/// `[0xBA8724]`: "Flee" with its trigger set runs when the draw is above this (`0x5978B8`).
const FLEE_DRAW: f32 = 0.4;
/// `[0xBA8990]`: the score of "RunInPanic" (`0x5971F2`).
const PANIC_SCORE: f32 = 3.0;
/// `[0xB92874]`: how long "RunInDir" runs, seconds (`0x5976CD`).
pub const RUN_SECONDS: f32 = 2.0;
/// `[0xB9C174]`: how far ahead "RunInDir" lays its second point (`0x597567`) and the radius in which a fleeing person
/// alarms the others (`0x5979F1`), metres. The same word as the reactor's cooldown.
pub const RUN_REACH: f32 = COOLDOWN;
/// The seconds out of view after which a fleeing person is deleted, by level of detail (`0x597AA2..0x597AC4`).
const UNSEEN_LIMIT: [f32; 4] = [1.0, 1.0, 4.0, 4.0];
/// The seconds in view after which he is given up, by level of detail (`0x597B02..0x597B2E`).
const SEEN_LIMIT: [f32; 4] = [2.0, 5.0, 10.0, 15.0];
/// The seconds of fleeing after which he is given up, by level of detail (`0x597B46..0x597B68`).
const FLEE_LIMIT: [f32; 4] = [10.0, 10.0, 30.0, 999.0];

/// An empty vtable slot.
const NONE: u32 = 0x006C_8210;

/// The vtable slots of one class of node that its behaviour is told apart by. The body (`+0x28`) is the class's
/// [`crate::reactor::BehaviourClass::run`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slots {
    pub vtable: u32,
    /// `+0x08`: how much the node wants to run.
    pub score: u32,
    /// `+0x0C`: whether it may, choosing among its children.
    pub choose: u32,
    /// `+0x10`: the update; `0x592B50` for a node with children, `0x592600` for a leaf.
    pub update: u32,
    /// `+0x20`: run on entering.
    pub enter_hook: u32,
    /// `+0x24`: run on leaving.
    pub leave_hook: u32,
    /// `+0x3C` of a node with children: what follows when a child is done.
    pub finished: u32,
}

const fn group(vtable: u32, score: u32, choose: u32, enter_hook: u32, leave_hook: u32, finished: u32) -> Slots {
    Slots { vtable, score, choose, update: 0x0059_2B50, enter_hook, leave_hook, finished }
}

const fn leaf(vtable: u32, score: u32, enter_hook: u32, leave_hook: u32) -> Slots {
    Slots { vtable, score, choose: 0x0066_D840, update: 0x0059_2600, enter_hook, leave_hook, finished: NONE }
}

/// The slots of the classes of [`crate::reactor::CLASSES`], from the image's vtables.
pub static SLOTS: [Slots; 18] = [
    group(0x00BB_4458, 0x0078_F600, 0x0059_37A0, NONE, NONE, 0x0077_CB30),
    group(0x00BB_43E0, 0x0078_F600, 0x0059_28B0, NONE, NONE, 0x0059_2FB0),
    leaf(0x00BB_41F0, 0x0059_7ED0, 0x0059_7EF0, 0x0059_8080),
    group(0x00BB_41B0, 0x0059_7860, 0x0059_3300, 0x0059_78D0, NONE, 0x0059_2FB0),
    leaf(0x00BB_4110, 0x0059_6F50, 0x0059_6F80, 0x0059_6FB0),
    leaf(0x00BB_4144, 0x0059_71E0, 0x0059_7220, NONE),
    leaf(0x00BB_4178, 0x0059_74C0, 0x0059_74F0, 0x0059_7670),
    group(0x00BB_4228, 0x0059_86B0, 0x0059_3210, 0x0059_8810, 0x0059_88F0, 0x0059_3290),
    leaf(0x00BB_4268, 0x0059_8CF0, 0x0059_8AE0, NONE),
    leaf(0x00BB_429C, 0x0059_8CF0, 0x0059_8D40, 0x0059_8EC0),
    leaf(0x00BB_42D0, 0x0059_8F70, 0x0059_8FA0, 0x0059_8FF0),
    group(0x00BB_43A0, 0x0078_F600, 0x0059_3300, 0x0059_A170, NONE, 0x0059_2FB0),
    leaf(0x00BB_4304, 0x0059_92C0, 0x0059_92D0, NONE),
    leaf(0x00BB_4338, 0x0059_9580, 0x0059_95E0, 0x0059_98B0),
    leaf(0x00BB_436C, 0x0059_9EE0, 0x0059_9F30, 0x0059_9FA0),
    leaf(0x00BB_40DC, 0x0059_4A20, 0x0059_4A60, 0x0059_4A90),
    leaf(0x00BB_40A8, 0x0059_4810, 0x0059_4840, 0x0059_4890),
    leaf(0x00BB_4420, 0x0078_F600, NONE, NONE),
];

/// What the schedulers and the bodies ask of one actor's tree and of the game around it: the nodes' virtual calls, by
/// node index, and what the ported bodies call.
pub trait Tree {
    fn actor(&mut self) -> &mut Actor;
    /// `[0x1175E6C]`.
    fn clock(&self) -> f32;
    /// The game's one generator, `[0xDFCBAC]`.
    fn rng(&mut self) -> &mut Lcg;
    /// `+0x08`.
    fn score(&mut self, node: usize) -> f32;
    /// `+0x0C`.
    fn choose(&mut self, node: usize, dt: f32) -> bool;
    /// `+0x10`: 0 goes on, 1 or the node's own name is done, anything else is for the nodes above.
    fn update(&mut self, node: usize, dt: f32) -> u32;
    /// `+0x18`.
    fn enter(&mut self, node: usize);
    /// `+0x1C`.
    fn leave(&mut self, node: usize);
    /// `+0x20`.
    fn enter_hook(&mut self, node: usize);
    /// `+0x24`.
    fn leave_hook(&mut self, node: usize);
    /// `+0x28`.
    fn body(&mut self, node: usize, dt: f32) -> u32;
    /// `+0x3C` of `node`, whose child `child` is done: what the node's update then answers, `None` to go on with the
    /// next child.
    fn finished(&mut self, node: usize, child: usize) -> Option<u32>;
    /// `0x592850`, then the child's `+0x04`: takes a discarded child out of its parent.
    fn unlink(&mut self, child: usize);
    /// The child's `+0x00` with 1: frees it.
    fn free(&mut self, child: usize);
    /// `0x665AF0`.
    fn position(&mut self, guid: u32) -> Option<[f32; 3]>;
    /// `0x593FB0` (native `0x649780`): whether the row of `guid` in the pool `0xDF9990` holds an object (`+0x1C`) whose
    /// `+0x24` is `0x4294EBA2`; a fleeing such person bars "Cower".
    fn bars_cower(&mut self, guid: u32) -> bool;
    /// `0x4F30D0`: queues the entity for deletion.
    fn delete(&mut self, guid: u32);
    /// [`Reactor::flee_within`].
    fn flee_within(&mut self, at: [f32; 3], radius: f32, force: bool);
    /// [`Reactor::watch_panic`].
    fn watch_panic(&mut self, guid: u32);
    /// What a body asks of the person `guid`, as the minds' orders do (`0x4BDEE0`).
    fn command(&mut self, guid: u32, command: Command);
    /// Code at `address` that is not ported was reached.
    fn unported(&mut self, address: u32, what: &str);
}

/// The nodes under `node`, in sibling order (`+0x64`, then `+0x60`).
fn children<T: Tree + ?Sized>(tree: &mut T, node: usize) -> Vec<usize> {
    let all = &tree.actor().behaviours.all;
    (0..all.len()).filter(|&i| all[i].parent == Some(node)).collect()
}

fn node_of<T: Tree + ?Sized>(tree: &mut T, node: usize) -> &mut Behaviour {
    &mut tree.actor().behaviours.all[node]
}

/// The period gate every scheduler starts with: adds `dt` to the accumulator; while the period of the level of detail
/// is above it, `None`; else zeroes it and answers the time it held (`comiss period, sum; jbe go`, so a NaN goes).
fn due(accumulated: &mut f32, periods: [f32; 4], lod: u32, dt: f32) -> Option<f32> {
    let sum = dt + *accumulated;
    *accumulated = sum;
    if periods[lod.min(3) as usize] > sum {
        return None;
    }
    *accumulated = 0.0;
    Some(sum)
}

/// The gates every choice puts before a child's score: not skipped, the level of detail its bits 8 and 9 ask for, and
/// for bit 10 the actor's `+0x78`.
fn passes<T: Tree + ?Sized>(tree: &mut T, node: usize) -> bool {
    let actor = tree.actor();
    let flags = actor.behaviours.all[node].flags;
    let need = (flags >> 8 & 2) + (flags >> 8 & 1);
    flags & SKIP == 0 && actor.lod as i32 >= need as i32 && (flags & NEEDS_VIEW == 0 || actor.near_view != 0)
}

/// The child passes the gates, scores above 0 and says yes to its own choice.
fn offer<T: Tree + ?Sized>(tree: &mut T, child: usize, dt: f32) -> bool {
    passes(tree, child) && tree.score(child) > 0.0 && tree.choose(child, dt)
}

/// The start of a choice: the node's own period gate on `+0x54`. `Some(answer)` while it is not up.
fn not_due<T: Tree + ?Sized>(tree: &mut T, node: usize, dt: f32) -> Option<bool> {
    let lod = tree.actor().lod;
    let b = node_of(tree, node);
    match due(&mut b.score_time, b.score_periods, lod, dt) {
        Some(_) => None,
        None => Some(b.answer),
    }
}

fn clear_chosen<T: Tree + ?Sized>(tree: &mut T, kids: &[usize]) {
    for &c in kids {
        node_of(tree, c).flags &= !CHOSEN;
    }
}

fn take<T: Tree + ?Sized>(tree: &mut T, node: usize, child: usize) -> bool {
    node_of(tree, child).flags |= CHOSEN;
    node_of(tree, node).answer = true;
    true
}

fn take_none<T: Tree + ?Sized>(tree: &mut T, node: usize) -> bool {
    let b = node_of(tree, node);
    b.answer = b.flags & EMPTY_ANSWER != 0;
    b.answer
}

/// `0x5937A0` (the actor's `+0x0C`): takes every child that may run ([`offer`]).
pub fn start_all<T: Tree + ?Sized>(tree: &mut T, node: usize, dt: f32) -> bool {
    if let Some(answer) = not_due(tree, node, dt) {
        return answer;
    }
    let mut any = false;
    for c in children(tree, node) {
        node_of(tree, c).flags &= !CHOSEN;
        if offer(tree, c, dt) {
            node_of(tree, c).flags |= CHOSEN;
            any = true;
        }
    }
    if any {
        node_of(tree, node).answer = true;
        true
    } else {
        take_none(tree, node)
    }
}

/// `0x5928B0` ("HighLevel"): takes the first child that may run.
pub fn first_able<T: Tree + ?Sized>(tree: &mut T, node: usize, dt: f32) -> bool {
    if let Some(answer) = not_due(tree, node, dt) {
        return answer;
    }
    let kids = children(tree, node);
    clear_chosen(tree, &kids);
    for &c in &kids {
        if offer(tree, c, dt) {
            return take(tree, node, c);
        }
    }
    take_none(tree, node)
}

/// `0x593300` ("Flee", "WalkTheSidewalks"): keeps the running child if it may still run; else picks one child at random,
/// each weighted by its score (one draw). A child that is gated out, or scores above 0 and says no, weighs 0; a score
/// that is not above 0 goes into the sum as it is.
pub fn keep_or_weighted<T: Tree + ?Sized>(tree: &mut T, node: usize, dt: f32) -> bool {
    if let Some(answer) = not_due(tree, node, dt) {
        return answer;
    }
    let kids = children(tree, node);
    clear_chosen(tree, &kids);
    for &c in &kids {
        if node_of(tree, c).flags & RUNNING != 0 && offer(tree, c, dt) {
            return take(tree, node, c);
        }
    }
    let mut weights = [0.0f32; WEIGHED];
    let mut total = 0.0f32;
    for (weight, &c) in weights.iter_mut().zip(&kids) {
        if passes(tree, c) {
            let score = tree.score(c);
            // `comiss score, 0; jbe`: an unordered score is kept too.
            *weight = if score > 0.0 && !tree.choose(c, dt) { 0.0 } else { score };
        }
        total += *weight;
    }
    // `comiss 0, total; jnc`: a NaN total draws.
    if total > 0.0 || total.is_nan() {
        let mut pick = tree.rng().next_unit() * total;
        for (weight, &c) in weights.iter().zip(&kids) {
            pick -= *weight;
            if 0.0 > pick {
                return take(tree, node, c);
            }
        }
    }
    take_none(tree, node)
}

/// Leaves a running child, and discards it when its bit 6 says so.
fn drop_child<T: Tree + ?Sized>(tree: &mut T, child: usize) {
    tree.leave(child);
    node_of(tree, child).flags &= !RUNNING;
    if node_of(tree, child).flags & DISCARD != 0 {
        tree.unlink(child);
        tree.free(child);
    }
}

/// `0x592B50` (the `+0x10` of a node with children). When its period is up: the node's body, whose answer above 0 is the
/// update's; else the running children that were not chosen are left, the chosen ones that are not running entered,
/// and each running one updated with the time accumulated. A child that answers 1 or its own name is left and the
/// node's `+0x3C` says whether to stop; any other answer leaves every running child and is the update's.
///
/// When the last child is done with, the exe ends by calling the node's own `+0x38` and returning what it answers
/// (`0x592EF9`). That slot is `0x811D30` (`xor eax, eax`) in all five vtables of a node with children, so the answer
/// here is 0.
pub fn tick_group<T: Tree + ?Sized>(tree: &mut T, node: usize, dt: f32) -> u32 {
    let lod = tree.actor().lod;
    let b = node_of(tree, node);
    let Some(time) = due(&mut b.phase, b.periods, lod, dt) else {
        return 0;
    };
    let answer = tree.body(node, time);
    if answer != 0 {
        return answer;
    }
    for c in children(tree, node) {
        let flags = node_of(tree, c).flags;
        if flags & RUNNING != 0 && flags & CHOSEN == 0 {
            drop_child(tree, c);
        }
    }
    for c in children(tree, node) {
        let flags = node_of(tree, c).flags;
        if flags & RUNNING == 0 && flags & CHOSEN != 0 {
            node_of(tree, c).flags |= RUNNING;
            tree.enter(c);
        }
    }
    for c in children(tree, node) {
        if node_of(tree, c).flags & RUNNING == 0 {
            continue;
        }
        let answer = tree.update(c, time);
        if answer == 0 {
            continue;
        }
        let b = node_of(tree, c);
        if b.flags & ONCE != 0 {
            b.flags |= DISCARD;
        }
        if answer == 1 || answer == b.name {
            tree.leave(c);
            node_of(tree, c).flags &= !RUNNING;
            let discard = node_of(tree, c).flags & DISCARD != 0;
            if discard {
                tree.unlink(c);
            }
            let out = tree.finished(node, c);
            if discard {
                tree.free(c);
            }
            if let Some(out) = out {
                return out;
            }
        } else {
            for k in children(tree, node) {
                if node_of(tree, k).flags & RUNNING != 0 {
                    drop_child(tree, k);
                }
            }
            return answer;
        }
    }
    0
}

/// `0x592600` (the `+0x10` of a leaf): when the period is up, the body with the time accumulated.
pub fn tick_leaf<T: Tree + ?Sized>(tree: &mut T, node: usize, dt: f32) -> u32 {
    let lod = tree.actor().lod;
    let b = node_of(tree, node);
    match due(&mut b.phase, b.periods, lod, dt) {
        Some(time) => tree.body(node, time),
        None => 0,
    }
}

/// `0x592210` (a leaf's `+0x18`; a node with children reaches it through `0x592AE0`): stamps `+0x28` and runs the hook.
pub fn enter_node<T: Tree + ?Sized>(tree: &mut T, node: usize) {
    let clock = tree.clock();
    node_of(tree, node).since = clock;
    tree.enter_hook(node);
}

/// `0x592350` (a leaf's `+0x1C`): runs the hook and makes the next choice due at once (`+0x54` = `FLT_MAX`).
pub fn leave_node<T: Tree + ?Sized>(tree: &mut T, node: usize) {
    tree.leave_hook(node);
    node_of(tree, node).score_time = FLT_MAX_WORD;
}

/// `0x592AF0` (the `+0x1C` of a node with children): leaves the running children, then the node ([`leave_node`]).
pub fn leave_group<T: Tree + ?Sized>(tree: &mut T, node: usize) {
    for c in children(tree, node) {
        if node_of(tree, c).flags & RUNNING != 0 {
            drop_child(tree, c);
        }
    }
    leave_node(tree, node);
}

/// `0x592FB0` (the `+0x3C` of most nodes with children): chooses again with no time passed; what the node's update then
/// answers is the answer, and 1 when it takes nothing.
pub fn choose_again<T: Tree + ?Sized>(tree: &mut T, node: usize) -> u32 {
    if tree.choose(node, 0.0) {
        tree.update(node, 0.0)
    } else {
        1
    }
}

/// `0x597ED0`: "FakeDead" runs while its health is under 1.
pub fn fake_dead_score(health: f32) -> f32 {
    if WANTS > health {
        WANTS
    } else {
        0.0
    }
}

/// `0x597860`: "Flee" keeps running; with its trigger byte set it starts on a draw above 0.4.
pub fn flee_score(flags: u32, trigger: u32, rng: &mut Lcg) -> f32 {
    if flags & RUNNING != 0 || (trigger & 0xFF != 0 && rng.next_unit() > FLEE_DRAW) {
        WANTS
    } else {
        0.0
    }
}

/// `0x596F50`: "Cower" once the clock is past the time it is barred until.
pub fn cower_score(clock: f32, barred_until: f32) -> f32 {
    if clock > barred_until {
        WANTS
    } else {
        0.0
    }
}

/// `0x5971E0`: "RunInPanic", 3, once the clock is past the time it is barred until.
pub fn panic_score(clock: f32, barred_until: f32) -> f32 {
    if clock > barred_until {
        PANIC_SCORE
    } else {
        0.0
    }
}

/// `0x5974C0`: "RunInDir" while its trigger byte is set.
pub fn run_in_dir_score(trigger: u32) -> f32 {
    if trigger & 0xFF != 0 {
        WANTS
    } else {
        0.0
    }
}

/// `0x594A20`: "PathFollower" while it holds points and `+0x3C0` is 0.
pub fn path_score(path: &Path) -> f32 {
    if path.count > 0 && path.at_3c0 == 0 {
        WANTS
    } else {
        0.0
    }
}

/// `0x5978D0` (the enter hook of "Flee"): spends the trigger and draws how long to flee, 25 to 34 seconds (`+0x74`).
pub fn flee_enter(flee: &mut Behaviour, rng: &mut Lcg) {
    flee.at_70 &= !0xFF;
    flee.at_74 = ((rng.next_draw() % 10 + 25) as f32).to_bits();
}

/// What `0x597A50` does with a fleeing person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GivenUp {
    No,
    /// Out of view too long: deleted (`0x4F30D0`).
    Delete,
    /// Fled long enough: `0x596BD0` is called for him (what that does is not read).
    Call596BD0,
}

/// `0x597A50` (the "Flee" node): counts the time out of view (`+0x78`) or in view (`+0x7C`), and once either, or the
/// whole flight, passes the limit of the level of detail, gives the person up, one time (`+0x80`).
pub fn flee_timers(flee: &mut Behaviour, near_view: u8, lod: u32, clock: f32, dt: f32) -> GivenUp {
    if flee.at_80 != 0 {
        return GivenUp::No;
    }
    let (unseen, seen) = if near_view != 0 {
        (0.0, f32::from_bits(flee.at_7c) + dt)
    } else {
        (f32::from_bits(flee.at_78) + dt, 0.0)
    };
    flee.at_78 = unseen.to_bits();
    flee.at_7c = seen.to_bits();
    let lod = lod.min(3) as usize;
    let given = if unseen > UNSEEN_LIMIT[lod] {
        GivenUp::Delete
    } else if seen > SEEN_LIMIT[lod] || clock - flee.since > FLEE_LIMIT[lod] {
        GivenUp::Call596BD0
    } else {
        return GivenUp::No;
    };
    flee.at_80 = 1;
    given
}

/// The node of the name `name` in the actor's table.
fn named<T: Tree + ?Sized>(tree: &mut T, name: &str) -> Option<usize> {
    tree.actor().behaviours.of(pandemic_hash_m2(name))
}

/// `0x597930` (the body of "Flee"): bars "Cower" for someone [`Tree::bars_cower`] names, counts toward giving him up
/// ([`flee_timers`]), alarms the people around him and wakes those who watch, and answers 1 when his time is over.
pub fn flee_body<T: Tree + ?Sized>(tree: &mut T, node: usize, dt: f32) -> u32 {
    let guid = tree.actor().guid;
    let clock = tree.clock();
    if tree.bars_cower(guid) {
        if let Some(c) = named(tree, "Cower") {
            let b = node_of(tree, c);
            b.at_70 = later(f32::from_bits(b.at_70), clock + PANIC_SECONDS).to_bits();
        }
    }
    let actor = tree.actor();
    let (near_view, lod) = (actor.near_view, actor.lod);
    match flee_timers(&mut actor.behaviours.all[node], near_view, lod, clock, dt) {
        GivenUp::No => {}
        GivenUp::Delete => tree.delete(guid),
        GivenUp::Call596BD0 => tree.unported(0x0059_6BD0, "the call for a person whose flight is over"),
    }
    let at = tree.position(guid).unwrap_or([0.0; 3]);
    tree.flee_within(at, RUN_REACH, false);
    tree.watch_panic(guid);
    let clock = tree.clock();
    let b = node_of(tree, node);
    // `comiss duration, elapsed; jbe done`.
    if f32::from_bits(b.at_74) > clock - b.since {
        0
    } else {
        1
    }
}

/// `0x5974F0` (the enter hook of "RunInDir"): lays a path of two points to be run, where the person stands and
/// [`RUN_REACH`] along the direction in `+0x74..+0x7C`, and starts "PathFollower" at its first point. The exe copies all
/// 64 points (`0x595AD0`), the other 62 from whatever its stack holds; the port leaves them.
pub fn run_in_dir_enter<T: Tree + ?Sized>(tree: &mut T, node: usize) {
    let guid = tree.actor().guid;
    let from = tree.position(guid).unwrap_or([0.0; 3]);
    let b = node_of(tree, node);
    let step = [b.at_74, b.at_78, b.at_7c].map(|w| f32::from_bits(w) * RUN_REACH);
    let to = [from[0] + step[0], from[1] + step[1], from[2] + step[2]];
    if named(tree, "PathFollower").is_none() {
        return;
    }
    let path = &mut tree.actor().path;
    path.points[0] = from;
    path.points[1] = to;
    path.flags[0] = 1;
    path.flags[1] = 1;
    path.count = 2;
    path.cursor = 0;
}

/// `0x597680` (the body of "RunInDir"): the runner's crowd sound (`0x596C70`), and after [`RUN_SECONDS`] `0x596BD0` and
/// done.
pub fn run_in_dir_body<T: Tree + ?Sized>(tree: &mut T, node: usize) -> u32 {
    tree.unported(0x0059_6C70, "the crowd sound of a runner");
    let clock = tree.clock();
    if clock - node_of(tree, node).since > RUN_SECONDS {
        tree.unported(0x0059_6BD0, "the call for a person whose run is over");
        1
    } else {
        0
    }
}

/// `0x597670` (the leave hook of "RunInDir"): clears the trigger.
pub fn run_in_dir_leave(node: &mut Behaviour) {
    node.at_70 &= !0xFF;
}

/// `0x594A60` (the enter hook of "PathFollower"): no push from neighbours, full speed.
pub fn path_enter(path: &mut Path) {
    path.push = [0.0; 3];
    path.share = 1.0;
}

/// `0x594A90` (the leave hook of "PathFollower"): the person stands (a move order of zero).
pub fn path_leave<T: Tree + ?Sized>(tree: &mut T) {
    let guid = tree.actor().guid;
    tree.command(guid, Command::Move(Vec3::ZERO));
}

/// `[0xB92874]`: how far along his path the point "PathFollower" heads for is, metres (`0x594B51`).
const AIM_AHEAD: f32 = 2.0;
/// `[0xBA8990]`: how far the point he looks at and turns by is (`0x594C7D`).
const LOOK_AHEAD: f32 = 3.0;
/// `[0xDFDDD8]`: the least share of the speed a turn leaves (`0x594D0C`).
const TURN_MIN: f32 = 0.7;
/// `[0xBBB99C]`: how long the head's look holds (`0x594D8C`), and the least share a slower neighbour leaves (`0x5950DF`).
const HALF: f32 = 0.5;
/// `[0xB977F8]`: a relative velocity whose square is below this pushes nothing (`0x59517B`).
const STILL: f32 = f32::from_bits(0x38D1_B717);
/// `[0xB97744]`: the furthest ahead in time a neighbour is met (`0x5951EE`).
const MEET_WITHIN: f32 = 4.0;
/// `[0xB984AC]`: how far from a player the bump's words are heard (`0x5952C4`).
const BUMP_HEARD: f32 = 50.0;
/// The kinds of the message of a bump, running (`0x5952DF`) and walking (`0x5952F3`).
const BUMP_RUNNING: u32 = 0x253C_FD09;
const BUMP_WALKING: u32 = 0x438C_974D;
/// `[0xBBC7EC]`: a neighbour this near the path ahead slows him, and his share is the distance times this; a bump is a
/// meeting within this many seconds (`0x595063`, `0x5950C3`, `0x59529B`).
const QUARTER: f32 = 0.25;
/// `[0xDFDB5C]`: turns a push to the other side (`0x5953F0`).
const OTHER_SIDE: f32 = -1.0;
/// `[0xB92B58]`: the weight a neighbour's push loses per metre (`0x595412`).
const PUSH_FALL: f32 = 0.1;
/// `[0xBEAD6C]`: the stick of a point flagged to be run to (`0x59559E`).
const RUN_STICK: f32 = 0.67;
/// `[0xBB3B5C]`: how much of the push is added to the direction (`0x5955AC`).
const PUSH_SHARE: f32 = 0.85;
/// `[0xBA9050]`: the ground part of the direction, squared, above which he looks along it (`0x595720`).
const LOOK_ABOVE: f32 = 0.01;
/// The radius in which a point is reached: `[0xB9B664]`, `[0xB9854C]` for the last one (`0x5957B0`, `0x5957BA`).
const REACHED: f32 = 1.0;
const REACHED_LAST: f32 = 0.2;
/// `[0xBEAE60]`: the squared distance within which a point he has passed counts as reached (`0x5957D2`).
const PASSED_SQ: f32 = 9.0;
/// `[0xB9B700]`: how far ahead of him he looks around (`0x5959D9`).
const LOOK_AROUND_AHEAD: f32 = 5.0;

/// The point of the index `i`; the path's writers keep the index within its 64 points.
fn point(points: &[[f32; 3]; 64], i: i32) -> [f32; 3] {
    usize::try_from(i).ok().and_then(|i| points.get(i)).copied().unwrap_or_default()
}

fn minus(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// `0x5940E0` (`ecx` the path record, `eax` the out): the point before the cursor, or, with the cursor at or below 0,
/// the first point mirrored back through itself from the second.
pub fn previous_point(points: &[[f32; 3]; 64], cursor: i32) -> [f32; 3] {
    if cursor > 0 {
        point(points, cursor - 1)
    } else {
        minus(points[0], minus(points[1], points[0]))
    }
}

/// `0x594170` (the out, the position, the path record and the distance on the stack): the point `reach` metres on from
/// `from` along the path. When the foot of `from` on the segment he is on is already that far off in the ground plane,
/// the point `reach` from him towards that foot; else on from the foot through the following segments, ending at the
/// last point; a rest that is not above 0 once he has moved on answers the point he is walking to.
pub fn point_ahead(from: [f32; 3], path: &Path, reach: f32) -> [f32; 3] {
    let start = path.cursor as i32;
    let mut cursor = start;
    let mut end = point(&path.points, cursor);
    let d = minus(end, previous_point(&path.points, cursor));
    let length = ((d[2] * d[2] + d[1] * d[1]) + d[0] * d[0]).sqrt();
    let mut unit = [0.0f32; 3];
    if length != 0.0 {
        let inverse = 1.0 / length;
        unit = [inverse * d[0], d[1] * inverse, d[2] * inverse];
    }
    let to = minus(end, from);
    // How far the segment's end is past the foot of `from`.
    let mut left = (to[2] * unit[2] + to[1] * unit[1]) + to[0] * unit[0];
    let foot = [end[0] - unit[0] * left, end[1] - unit[1] * left, end[2] - unit[2] * left];
    let (dx, dz) = (foot[0] - from[0], foot[2] - from[2]);
    let off = f64::from(dz * dz + dx * dx).sqrt();
    // `fcomip off, reach; jc`: an unordered distance goes on along the path.
    if off >= f64::from(reach) {
        let n = d3dx::normalize(minus(foot, from));
        return [from[0] + n[0] * reach, from[1] + n[1] * reach, from[2] + n[2] * reach];
    }
    let mut rest = reach - off as f32;
    if left >= rest {
        let n = d3dx::normalize(minus(end, foot));
        return [n[0] * rest + foot[0], n[1] * rest + foot[1], n[2] * rest + foot[2]];
    }
    // `comiss rest, 0; jbe`: an unordered rest ends here too.
    while rest > 0.0 {
        if left >= rest {
            let base = previous_point(&path.points, cursor);
            return [base[0] + unit[0] * rest, base[1] + unit[1] * rest, base[2] + unit[2] * rest];
        }
        rest -= left;
        if cursor >= path.count.wrapping_sub(1) {
            return point(&path.points, path.count.wrapping_sub(1));
        }
        cursor += 1;
        end = point(&path.points, cursor);
        let d = minus(end, previous_point(&path.points, cursor));
        left = ((d[2] * d[2] + d[1] * d[1]) + d[0] * d[0]).sqrt();
        let inverse = 1.0 / left;
        unit = [d[0] * inverse, d[1] * inverse, d[2] * inverse];
    }
    point(&path.points, start)
}

/// What "PathFollower"'s body asks of the game beyond [`Tree`].
pub trait Stroll: Tree {
    /// The game, to be asked about him and those around him.
    fn around(&self) -> &dyn Bystander;
    /// `0x4F10D0`: posts a message to the players' chatter.
    fn post_message(&mut self, message: Message);
}

/// `0x595940` (the "PathFollower" node): once the clock reaches `+0x4CC`, draws the next look 1 to 2 seconds on, lists
/// the entities of the three lists of `0x59B200` within reach of a point 5 m ahead of him (`0x59B0E0`, at most 32 in
/// all) and reads his own radius.
pub fn look_around<T: Stroll + ?Sized>(tree: &mut T) {
    let clock = tree.clock();
    if tree.actor().path.next_look > clock {
        return;
    }
    let draw = tree.rng().next_unit();
    let actor = tree.actor();
    actor.path.next_look = (draw + clock) + 1.0;
    let guid = actor.guid;
    let (mut near, mut radii) = (actor.path.near, actor.path.near_radius);
    let world = tree.around();
    let ahead = forward(world.rotation(guid)).map(|c| c * LOOK_AROUND_AHEAD);
    let position = position_or_zero(guid, &|g| world.position(g));
    let at = [position[0] + ahead[0], position[1] + ahead[1], position[2] + ahead[2]];
    let mut count = 0;
    for list in 0..3 {
        let mut out = Gathered { count: &mut count, guids: &mut near, values: &mut radii };
        gather(&world.nearby(list), at, guid, 32, &mut out, &|g| world.position(g), &|g| world.radius(g));
    }
    let radius = world.radius(guid).unwrap_or(0.0);
    let path = &mut tree.actor().path;
    path.near = near;
    path.near_radius = radii;
    path.near_count = count as i32;
    path.radius = radius;
}

/// The first stage of `0x594AF0` (`0x594B42..0x594C5D`): the unit direction from `at` to the point he heads for, the
/// one [`AIM_AHEAD`] along his path when he is in view at detail 2 or 3, else the point at the cursor; zero when he is
/// on it.
fn heading<T: Stroll + ?Sized>(tree: &mut T, at: [f32; 3]) -> [f32; 3] {
    let actor = tree.actor();
    let target = if actor.near_view != 0 && actor.lod as i32 >= 2 {
        point_ahead(at, &actor.path, AIM_AHEAD)
    } else {
        point(&actor.path.points, actor.path.cursor as i32)
    };
    let d = minus(target, at);
    let length = ((d[0] * d[0] + d[2] * d[2]) + d[1] * d[1]).sqrt();
    if length == 0.0 {
        return [0.0; 3];
    }
    let inverse = 1.0 / length;
    [inverse * d[0], d[1] * inverse, d[2] * inverse]
}

/// The second stage (`0x594C63..0x594D99`, in view at detail 3): points his head at the point [`LOOK_AHEAD`] along the
/// path and answers the share of the speed the turn towards it leaves; 1 and nothing else otherwise.
fn turn_and_look<T: Stroll + ?Sized>(tree: &mut T, at: [f32; 3], heading: [f32; 3]) -> f32 {
    let actor = tree.actor();
    if actor.near_view == 0 || (actor.lod as i32) < 3 {
        return 1.0;
    }
    let ahead = point_ahead(at, &actor.path, LOOK_AHEAD);
    let n = d3dx::normalize(minus(ahead, at));
    let dot = (heading[0] * n[0] + n[2] * heading[2]) + n[1] * heading[1];
    let clock = tree.clock();
    if let Some(head) = named(tree, "HeadLook") {
        let b = node_of(tree, head);
        b.at_74 = ahead[0].to_bits();
        b.at_78 = ahead[1].to_bits();
        b.at_7c = ahead[2].to_bits();
        b.at_70 = (clock + HALF).to_bits();
    }
    // `comiss 0.7, dot; jbe`: an unordered dot is kept.
    if TURN_MIN > dot {
        TURN_MIN
    } else {
        dot
    }
}

/// The share a slower neighbour at `q`, moving at `v`, leaves him (`0x594F86..0x595122`), `None` when he does not slow
/// for him: the neighbour moves on ahead, slower than he does, within half a metre of the next two metres of his way.
fn slowed_by<T: Stroll + ?Sized>(tree: &mut T, at: [f32; 3], heading: [f32; 3], q: [f32; 3], v: [f32; 3]) -> Option<f32> {
    let along = (v[0] * heading[0] + v[2] * heading[2]) + v[1] * heading[1];
    if along <= 0.0 || along.is_nan() {
        return None;
    }
    let guid = tree.actor().guid;
    let world = tree.around();
    let own = velocity_or_zero(guid, &|g| world.velocity(g));
    let faster = (own[0] * own[0] + own[1] * own[1]) + own[2] * own[2] > (v[0] * v[0] + v[1] * v[1]) + v[2] * v[2];
    let end = Vec3::new(heading[0] * AIM_AHEAD + at[0], heading[1] * AIM_AHEAD + at[1], heading[2] * AIM_AHEAD + at[2]);
    let in_the_way = QUARTER > point_segment_distance_squared(Vec3::from_array(q), end, Vec3::from_array(at));
    if !(faster && in_the_way) {
        return None;
    }
    let e = minus(at, q);
    // The x87 product of the root and `[0xBBC7EC]`, and that stored as f32.
    let product = f64::from((e[2] * e[2] + e[1] * e[1]) + e[0] * e[0]).sqrt() * f64::from(QUARTER);
    let stored = product as f32;
    Some(if f64::from(HALF) > product {
        HALF
    } else if stored > 1.0 {
        1.0
    } else {
        stored
    })
}

/// The push a meeting with the neighbour `other` asks for, with its weight (`0x595139..0x595431`): sideways from where
/// he is predicted to be, on the side he is heading; `None` when they do not meet within [`MEET_WITHIN`] and a metre.
/// Sends the message of a bump on the way.
fn met<T: Stroll + ?Sized>(
    tree: &mut T,
    at: [f32; 3],
    heading: [f32; 3],
    other: (u32, f32),
    q: [f32; 3],
    v: [f32; 3],
) -> Option<([f32; 3], f32)> {
    let relative = minus(heading, v);
    let speed_sq = (relative[2] * relative[2] + relative[1] * relative[1]) + relative[0] * relative[0];
    if STILL > speed_sq {
        return None;
    }
    let e = minus(at, q);
    let dot = (e[2] * relative[2] + e[1] * relative[1]) + e[0] * relative[0];
    let t = d3dx::neg_zero_minus(dot / speed_sq);
    // `comiss 0, t; jnc` and `comiss t, 4; ja`: an unordered time goes on.
    if 0.0 >= t || t > MEET_WITHIN {
        return None;
    }
    let mine = [heading[0] * t + at[0], heading[1] * t + at[1], heading[2] * t + at[2]];
    let theirs = [v[0] * t + q[0], v[1] * t + q[1], v[2] * t + q[2]];
    let (dx, dz) = (mine[0] - theirs[0], mine[2] - theirs[2]);
    let apart_sq = dz * dz + dx * dx;
    if apart_sq > 1.0 {
        return None;
    }
    let (guid, path) = {
        let actor = tree.actor();
        (actor.guid, &actor.path)
    };
    let (own, run) = (path.radius, path.flags.get(path.cursor as usize).is_some_and(|f| f & 1 != 0));
    let (neighbour, radius) = other;
    if own > 0.0 && radius > 0.0 && QUARTER > t {
        let sum = own + radius;
        if sum * sum > apart_sq {
            let args = if run { [BUMP_RUNNING, neighbour, 0, 0, 0, 0, 0] } else { [BUMP_WALKING, neighbour, 0, 0, 1, 0, 0] };
            let mut message = Message::default();
            message.fill(guid, args, BUMP_HEARD);
            tree.post_message(message);
        }
    }
    let to = minus(theirs, at);
    let length = ((to[2] * to[2] + to[1] * to[1]) + to[0] * to[0]).sqrt();
    let mut side = d3dx::normalize([d3dx::neg_zero_minus(to[2]), 0.0, to[0]]);
    if 0.0 > (side[0] * heading[0] + side[2] * heading[2]) + side[1] * heading[1] {
        side = side.map(|c| c * OTHER_SIDE);
    }
    // Both compares (`0x595421`, `0x59542B`) keep a NaN, as `clamp` does.
    Some((side, (1.0 - length * PUSH_FALL).clamp(0.0, 1.0)))
}

/// The third stage (`0x594DA9..0x595556`, at detail 3): [`look_around`], then over the neighbours ahead of him the
/// share of the speed a slower one leaves and the mean of the pushes away from those he will meet, towards which
/// `+0x4D0` eases at 4 per second, at 1 when the mean has no ground part.
fn give_way<T: Stroll + ?Sized>(tree: &mut T, at: [f32; 3], heading: [f32; 3], dt: f32) {
    look_around(tree);
    let path = &tree.actor().path;
    let (near, radii, count) = (path.near, path.near_radius, path.near_count);
    let mut sum = [0.0f32; 3];
    let mut pushes = 0i32;
    let mut share = 1.0f32;
    let count = usize::try_from(count).unwrap_or(0);
    for (&neighbour, &radius) in near.iter().zip(&radii).take(count) {
        let world = tree.around();
        let q = position_or_zero(neighbour, &|g| world.position(g));
        let v = velocity_or_zero(neighbour, &|g| world.velocity(g));
        let d = minus(q, at);
        // `comiss 0, dot; ja`: behind him; an unordered neighbour is taken as ahead.
        if 0.0 > (d[0] * heading[0] + d[2] * heading[2]) + d[1] * heading[1] {
            continue;
        }
        if let Some(s) = slowed_by(tree, at, heading, q, v) {
            share = s;
        }
        if let Some((side, weight)) = met(tree, at, heading, (neighbour, radius), q, v) {
            pushes += 1;
            sum[1] += side[1] * weight;
            sum[2] += side[2] * weight;
            sum[0] += weight * side[0];
        }
    }
    let mean = if pushes > 0 {
        let k = 1.0 / pushes as f32;
        [k * sum[0], sum[1] * k, sum[2] * k]
    } else {
        sum
    };
    let rate = if mean[0] * mean[0] + mean[2] * mean[2] > 0.0 { 4.0 } else { 1.0 };
    let factor = rate * dt;
    let path = &mut tree.actor().path;
    for (push, mean) in path.push.iter_mut().zip(mean) {
        *push += (mean - *push) * factor;
    }
    path.share = share;
}

/// The fourth stage (`0x595580..0x595760`): the move order, the direction with the push at the stick of the node's
/// `+0x70` (or [`RUN_STICK`] for a point flagged to be run to) times the shares, which `+0x74` keeps; and, when the
/// direction has a ground part, the order to look along it.
fn walk_on<T: Stroll + ?Sized>(tree: &mut T, node: usize, heading: [f32; 3], turn: f32) {
    let actor = tree.actor();
    let guid = actor.guid;
    let path = &actor.path;
    let mut stick = f32::from_bits(actor.behaviours.all[node].at_70);
    if path.flags.get(path.cursor as usize).is_some_and(|f| f & 1 != 0) {
        stick = RUN_STICK;
    }
    let v = [
        path.push[0] * PUSH_SHARE + heading[0],
        path.push[1] * PUSH_SHARE + heading[1],
        path.push[2] * PUSH_SHARE + heading[2],
    ];
    let length = ((v[2] * v[2] + v[1] * v[1]) + v[0] * v[0]).sqrt();
    let mut dir = [0.0f32; 3];
    if length != 0.0 {
        let inverse = 1.0 / length;
        dir = [inverse * v[0], v[1] * inverse, v[2] * inverse];
    }
    let speed = path.share * stick * turn;
    node_of(tree, node).at_74 = speed.to_bits();
    tree.command(guid, Command::Move(Vec3::new(dir[0] * speed, dir[1] * speed, dir[2] * speed)));
    if dir[2] * dir[2] + dir[0] * dir[0] > LOOK_ABOVE {
        tree.command(guid, Command::Look(Vec3::from_array(dir)));
    }
}

/// The last stage (`0x595765..0x5958A1`): moves the cursor on when the point at it is within reach on the ground, or
/// near and passed along the leg to the next; after the last point the path is empty.
fn advance(path: &mut Path, at: [f32; 3]) {
    let cursor = path.cursor as i32;
    let last = path.count.wrapping_sub(1);
    let target = point(&path.points, cursor);
    let (dx, dz) = (target[0] - at[0], target[2] - at[2]);
    let away_sq = dz * dz + dx * dx;
    let reach = if cursor < last { REACHED } else { REACHED_LAST };
    let mut reached = reach * reach > away_sq;
    if !reached && PASSED_SQ > away_sq {
        let past = minus(at, target);
        let next = point(&path.points, if cursor < last { cursor + 1 } else { last });
        let leg = minus(next, target);
        reached = (leg[2] * past[2] + leg[1] * past[1]) + leg[0] * past[0] > 0.0;
    }
    if reached {
        if cursor < last {
            path.cursor += 1;
        } else {
            path.count = 0;
            path.cursor = 0;
        }
    }
}

/// `0x594AF0` (the body of "PathFollower"; `ecx` the node, `dt` on the stack): walks the person on along his path, in
/// stages: the heading, the head's look and the turn, giving way to those around him (at detail 3; else no push and
/// full speed), the orders, and the cursor. Answers 0.
pub fn path_follow<T: Stroll + ?Sized>(tree: &mut T, node: usize, dt: f32) -> u32 {
    let guid = tree.actor().guid;
    let at = tree.position(guid).unwrap_or([0.0; 3]);
    let heading = heading(tree, at);
    let turn = turn_and_look(tree, at, heading);
    if tree.actor().lod == 3 {
        give_way(tree, at, heading, dt);
    } else {
        let path = &mut tree.actor().path;
        path.push = [0.0; 3];
        path.share = 1.0;
    }
    walk_on(tree, node, heading, turn);
    advance(&mut tree.actor().path, at);
    0
}

/// What the behaviours ask of the game.
pub trait Bystander {
    /// `0x665AF0`.
    fn position(&self, guid: u32) -> Option<[f32; 3]>;
    /// The rotation `[x, y, z, w]` `0x665AF0` gives with it.
    fn rotation(&self, guid: u32) -> Option<[f32; 4]>;
    /// The velocity of `guid`'s object, the pool `0x17BF8A0` row's vtable `+0x4C` (`0x593DD0`, `0x594E42`).
    fn velocity(&self, guid: u32) -> Option<[f32; 3]>;
    /// The `+4` of `guid`'s `_HumanPhysics` row (pool `0x17BC228`), the record's proxy capsule radius.
    fn radius(&self, guid: u32) -> Option<f32>;
    /// The entities of list `list` (0, 1, 2) of the three `0x59B200` walks, in its order: the lists `0x402AE0`,
    /// `0x43CB80` and `0x435D40` answer. What each holds is not identified.
    fn nearby(&self, list: usize) -> Vec<u32>;
    /// `0x4F10D0`.
    fn post_message(&mut self, message: Message);
    /// The `+4` of `guid`'s `RuntimeHealth` row.
    fn health(&self, guid: u32) -> Option<f32>;
    /// [`Tree::bars_cower`].
    fn bars_cower(&self, guid: u32) -> bool;
    /// `0x4F30D0`.
    fn delete(&mut self, guid: u32);
    /// An order for the body of `guid`, for the same taker as the minds' orders (`order_bodies`).
    fn command(&mut self, guid: u32, command: Command);
}

/// One actor of the reactor being run.
pub struct Running<'a> {
    pub reactor: &'a mut Reactor,
    /// The index of the actor in [`Reactor::actors`].
    pub who: usize,
    pub rng: &'a mut Lcg,
    pub world: &'a mut dyn Bystander,
}

impl Running<'_> {
    fn slots(&mut self, node: usize) -> Option<(Slots, u32, &'static str)> {
        let class = self.actor().behaviours.all.get(node)?.class?;
        SLOTS.iter().find(|s| s.vtable == class.vtable).map(|s| (*s, class.run, class.name))
    }

    fn missing(&mut self, address: u32, name: &str, what: &str) {
        self.unported(address, &format!("{name}: {what}"));
    }
}

impl Tree for Running<'_> {
    fn actor(&mut self) -> &mut Actor {
        &mut self.reactor.actors[self.who]
    }

    fn clock(&self) -> f32 {
        self.reactor.clock
    }

    fn rng(&mut self) -> &mut Lcg {
        self.rng
    }

    fn score(&mut self, node: usize) -> f32 {
        let Some((slots, _, name)) = self.slots(node) else { return 0.0 };
        let clock = self.reactor.clock;
        let actor = &self.reactor.actors[self.who];
        let b = &actor.behaviours.all[node];
        match slots.score {
            0x0078_F600 => WANTS,
            0x0059_7ED0 => fake_dead_score(f32::from_bits(b.at_70)),
            0x0059_7860 => flee_score(b.flags, b.at_70, self.rng),
            0x0059_6F50 => cower_score(clock, f32::from_bits(b.at_70)),
            0x0059_71E0 => panic_score(clock, f32::from_bits(b.at_84)),
            0x0059_74C0 => run_in_dir_score(b.at_70),
            0x0059_4A20 => path_score(&actor.path),
            other => {
                self.missing(other, name, "its score");
                0.0
            }
        }
    }

    fn choose(&mut self, node: usize, dt: f32) -> bool {
        let Some((slots, _, name)) = self.slots(node) else { return false };
        match slots.choose {
            0x0066_D840 => true,
            0x0059_37A0 => start_all(self, node, dt),
            0x0059_28B0 => first_able(self, node, dt),
            0x0059_3300 => keep_or_weighted(self, node, dt),
            other => {
                self.missing(other, name, "its choice among its children");
                false
            }
        }
    }

    fn update(&mut self, node: usize, dt: f32) -> u32 {
        let Some((slots, _, _)) = self.slots(node) else { return 0 };
        if slots.update == 0x0059_2B50 {
            tick_group(self, node, dt)
        } else {
            tick_leaf(self, node, dt)
        }
    }

    fn enter(&mut self, node: usize) {
        enter_node(self, node);
    }

    fn leave(&mut self, node: usize) {
        let Some((slots, _, _)) = self.slots(node) else { return };
        if slots.update == 0x0059_2B50 {
            leave_group(self, node);
        } else {
            leave_node(self, node);
        }
    }

    fn enter_hook(&mut self, node: usize) {
        let Some((slots, _, name)) = self.slots(node) else { return };
        match slots.enter_hook {
            NONE => {}
            0x0059_78D0 => flee_enter(&mut self.reactor.actors[self.who].behaviours.all[node], self.rng),
            0x0059_74F0 => run_in_dir_enter(self, node),
            0x0059_4A60 => path_enter(&mut self.actor().path),
            // "WalkTheSidewalks"'s entry and body, which lay the walker's next path, are not ported: the path left of a
            // run is emptied here, so that "PathFollower" stops him instead of walking him at what is left of it for
            // ever (a wall in the way).
            0x0059_A170 => {
                self.missing(0x0059_A170, name, "what it does on entering: the path left of a run is emptied");
                let path = &mut self.actor().path;
                path.count = 0;
                path.cursor = 0;
            }
            other => self.missing(other, name, "what it does on entering"),
        }
    }

    fn leave_hook(&mut self, node: usize) {
        let Some((slots, _, name)) = self.slots(node) else { return };
        match slots.leave_hook {
            NONE => {}
            0x0059_7670 => run_in_dir_leave(node_of(self, node)),
            0x0059_4A90 => path_leave(self),
            other => self.missing(other, name, "what it does on leaving"),
        }
    }

    fn body(&mut self, node: usize, dt: f32) -> u32 {
        let Some((_, run, name)) = self.slots(node) else { return 0 };
        match run {
            0x0081_1D30 => 0,
            0x0059_7930 => flee_body(self, node, dt),
            0x0059_7680 => run_in_dir_body(self, node),
            0x0059_4AF0 => path_follow(self, node, dt),
            other => {
                self.missing(other, name, "its body");
                0
            }
        }
    }

    fn finished(&mut self, node: usize, _child: usize) -> Option<u32> {
        let (slots, _, name) = self.slots(node)?;
        match slots.finished {
            0x0059_2FB0 => Some(choose_again(self, node)),
            0x0077_CB30 => None,
            other => {
                self.missing(other, name, "what follows when a child is done");
                None
            }
        }
    }

    fn unlink(&mut self, child: usize) {
        self.unported(0x0059_2850, "the removal of a one-time behaviour: it is only taken from its parent");
        node_of(self, child).parent = None;
    }

    fn free(&mut self, _child: usize) {}

    fn position(&mut self, guid: u32) -> Option<[f32; 3]> {
        self.world.position(guid)
    }

    fn bars_cower(&mut self, guid: u32) -> bool {
        self.world.bars_cower(guid)
    }

    fn delete(&mut self, guid: u32) {
        self.world.delete(guid);
    }

    fn flee_within(&mut self, at: [f32; 3], radius: f32, force: bool) {
        let world: &dyn Bystander = self.world;
        self.reactor.flee_within(at, radius, force, &|g| world.position(g));
    }

    fn watch_panic(&mut self, guid: u32) {
        let world: &dyn Bystander = self.world;
        self.reactor.watch_panic(guid, &|g| world.position(g), self.rng);
    }

    fn command(&mut self, guid: u32, command: Command) {
        self.world.command(guid, command);
    }

    fn unported(&mut self, address: u32, what: &str) {
        log_once(&mut self.reactor.logged, address, what);
    }
}

impl Stroll for Running<'_> {
    fn around(&self) -> &dyn Bystander {
        self.world
    }

    fn post_message(&mut self, message: Message) {
        self.world.post_message(message);
    }
}

/// `0x593F50` with the behaviours: on an actor's first run his name table and "FakeDead"'s health (`0x597E60`), then every
/// time his `+0x0C` and `+0x10`.
pub fn run(reactor: &mut Reactor, who: usize, dt: f32, rng: &mut Lcg, world: &mut dyn Bystander) {
    let Some(actor) = reactor.actors.get_mut(who) else { return };
    let health = world.health(actor.guid);
    set_up_actor(actor, |actor, node| {
        if let Some(b) = actor.behaviours.all.get_mut(node) {
            if b.class.map(|c| c.name) == Some("FakeDead") {
                b.at_70 = fake_dead_health(health).to_bits();
            }
        }
    });
    let mut running = Running { reactor, who, rng, world };
    running.choose(0, dt);
    running.update(0, dt);
}
