//! The planner: the search from a goal back to what is true now, over the table of actions
//! ([`crate::actions::ACTIONS`]). Its result is the row of actions an agent runs.
//!
//! Sources: the PC bodies `0x581E80` (one search step), `0x581FD0` (the expansion), `0x5814D0` (the producer
//! test), `0x581100` (the START state), `0x574C40` (the GOAL state); their x360 twins `FUN_822EA808`,
//! `FUN_822EA9A8`, `FUN_822E97F0`, `FUN_822DC468`; and the x360 bodies whose PC twins are moved code:
//! `FUN_822EA340` (the plan's set-up), `FUN_822EA2E0` (link), `FUN_822EA278` (finalize), `FUN_822EAFB8`
//! (release), `FUN_822EA598` (the row of steps), `FUN_822EB0E0` / `FUN_822EB070` (the boarding chain).

use crate::actions::{Action, ACTIONS};

/// The number of condition ids (`0x3C`; the second half of the producer lists starts there, `0x58211B`).
pub const CONDITIONS: u32 = 60;

/// What is known of the world, and what of it is true: bit `id - 1` per condition id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    /// `+0x00`: the ids that are known (START), wanted (GOAL) or touched (an action's groups).
    pub care: u64,
    /// `+0x08`
    pub value: u64,
    /// `+0x10`: the target slot (`agent + 0x144C + 4 * slot`) the state is about, -1 for none.
    pub target: i32,
}

impl State {
    pub const NONE: State = State { care: 0, value: 0, target: -1 };

    /// `0x581490`: the id becomes known with a value.
    pub fn set(&mut self, id: u32, on: bool) {
        let bit = 1u64 << (id - 1);
        self.care |= bit;
        if on {
            self.value |= bit;
        } else {
            self.value &= !bit;
        }
    }

    /// Whether the id is known to be true.
    pub fn is(&self, id: u32) -> bool {
        let bit = 1u64 << (id - 1);
        self.care & self.value & bit != 0
    }
}

/// The expansion goes no deeper than this (`0x581FF1`); a deeper one fails.
const DEPTH_CAP: u32 = 12;
/// The largest number of finalized nodes the 0x80-slot ring takes (`0x582430`).
const RING_CAP: usize = 0x76;
/// The limit while no plan is linked (`0xBEAC98`).
const NO_PLAN_LIMIT: f32 = 9.0e10;
/// The ids the producer test compares (`0x5814FD`): on foot, in a vehicle, helicopter, tank, boat, at a gun.
const PRODUCER_MASK: u64 = 0x5F0;
/// What the unmet test keeps of a state about another target (`0x5820A5`): ids 25..27, 32, 33 and 35 fall out
/// with every id up to 43 that is about a target.
const OTHER_TARGET_KEEP: u64 = 0xFFFF_F803_78FF_FFFF;
/// `HumanBoard`, `HumanStop`, `HumanRun`: what `FUN_822EB0E0` puts in front of a boarding goal.
const BOARDING_CHAIN: [u32; 3] = [0x3FA5_9950, 0x2B9E_F078, 0xA1EC_6483];

/// `FUN_82855980`: the hash of a node from its parent's and its action's name.
fn chain_hash(parent: u32, key: u32) -> u32 {
    let h = (parent ^ 0x811C_9DC5).wrapping_mul(0x0100_0193) ^ key;
    if h == 0 {
        1
    } else {
        h
    }
}

/// A node of the search (0x34 bytes in the exe).
struct Node {
    /// `+0x04`: the next step towards the goal.
    parent: Option<usize>,
    /// `+0x08`
    state: State,
    /// `+0x20`: the action, `None` for START and GOAL.
    action: Option<&'static Action>,
    /// `+0x24`
    f: f32,
    /// `+0x28`
    refs: i32,
    /// `+0x2C`
    hash: u32,
}

const START: usize = 0;
const GOAL: usize = 1;

/// The search over one goal.
struct Search {
    nodes: Vec<Node>,
    /// The open list, cheapest first (`+0x08`).
    open: Vec<usize>,
    /// The finalized nodes by hash (`+0x18`, `+0x220`).
    ring: Vec<(u32, usize)>,
    /// `+0x11`: an action that needs him on foot may be planned for a rider.
    may_leave_seat: bool,
    /// `[0xED9C5C]`
    depth: u32,
}

impl Search {
    /// `0x5826B0`: a node whose state is everything the action needs and does (`+0x70`).
    fn node(&mut self, action: &'static Action) -> usize {
        self.nodes.push(Node { parent: None, state: action.all, action: Some(action), f: 0.0, refs: 0, hash: 0 });
        self.nodes.len() - 1
    }

    /// `0x582640`: a node with no continuation, action, cost, references or hash, whose state is the 24 bytes at `edi` (`+0x08`
    /// care, `+0x10` value, `+0x18` target). The exe takes it off the pool's free list (`[[this + 0x9260] + 0x118]`), growing the
    /// pool through `0x588A30` when the list is empty.
    fn state_node(&mut self, state: &State) -> usize {
        self.nodes.push(Node { parent: None, state: *state, action: None, f: 0.0, refs: 0, hash: 0 });
        self.nodes.len() - 1
    }

    /// `FUN_822EA1F8`
    fn set_parent(&mut self, node: usize, parent: Option<usize>) {
        self.nodes[node].parent = parent;
        let hash = match parent {
            Some(p) => {
                self.nodes[p].refs += 1;
                self.nodes[p].hash
            }
            None => 0,
        };
        self.nodes[node].hash = self.nodes[node].action.map_or(0, |a| chain_hash(hash, a.key));
    }

    /// `FUN_822EA2E0`: `node` continues with `to` unless it already has a continuation that is as cheap. Returns
    /// the one of the two that is not used, for the caller to release.
    fn link(&mut self, node: usize, to: usize) -> Option<usize> {
        match self.nodes[node].parent {
            Some(p) if self.nodes[p].f <= self.nodes[to].f => Some(to),
            old => {
                self.set_parent(node, Some(to));
                old
            }
        }
    }

    /// PC `0x582460`, x360 `FUN_822EAFB8`: a reference less; the last one frees the node, and with it one of its continuation's.
    /// A freed node leaves the open list (the first link that is it, `+0x00` is the next), goes on the pool's free list
    /// (`[[this + 0x14] + 0x9260] + 0x118`) and its hash (`+0x2C`) leaves the table of finalized nodes (`0x582930`, which
    /// removes one entry of that key, the one its lookup `0x8242B0` finds, whichever node it holds). Returns the freed nodes
    /// in the order they were freed. The exe also takes the open list's reference of a freed node that is on it (`0x58249B`,
    /// a second decrement of a node that is gone); the nodes here are not reused, so that count is not kept.
    fn release(&mut self, node: Option<usize>) -> Vec<usize> {
        let mut freed = Vec::new();
        let mut next = node;
        while let Some(n) = next {
            self.nodes[n].refs -= 1;
            if self.nodes[n].refs > 0 {
                break;
            }
            if let Some(i) = self.open.iter().position(|&o| o == n) {
                self.open.remove(i);
            }
            let key = self.nodes[n].hash;
            if let Some(i) = self.ring.iter().position(|r| r.0 == key) {
                self.ring.remove(i);
            }
            freed.push(n);
            next = self.nodes[n].parent;
        }
        freed
    }

    /// `FUN_822EA278`: what is left to meet is now what the action itself needs, and the cost is the action's on
    /// top of the rest of the row's.
    fn finalize(&mut self, node: usize) {
        let (Some(a), Some(p)) = (self.nodes[node].action, self.nodes[node].parent) else { return };
        self.nodes[node].state = a.pre;
        if a.pre.target == -1 {
            self.nodes[node].state.target = self.nodes[p].state.target;
        }
        self.nodes[node].f = a.weight * a.cost + a.cost + self.nodes[p].f;
    }

    /// `0x581FB0`: what a new node may cost: no more than the best plan so far.
    fn limit(&self) -> f32 {
        self.nodes[START].parent.map_or(NO_PLAN_LIMIT, |p| self.nodes[p].f)
    }

    /// `0x5814D0`: whether the action can be thought of at all from the state: the kind of place he is in must
    /// fit, or he may leave his seat for it.
    fn fits(&self, state: &State, a: &Action) -> bool {
        if (state.value ^ a.pre.value) & a.pre.care & PRODUCER_MASK == 0 {
            return true;
        }
        self.may_leave_seat && a.pre.care & a.pre.value & 0x10 != 0 && state.value & state.care & 0x140 == 0
    }

    /// `0x581FD0`: what is true after `from` is laid over `base` and compared with what `goal` wants. Nothing
    /// missing: `from` continues with `goal`. Otherwise each missing condition takes the actions that give it. At
    /// the top (`out`) each of them becomes an open node; below, each missing condition must be met at once.
    /// `fin` finalizes `from` when it is an action.
    fn expand(&mut self, from: usize, goal: usize, base: State, fin: bool, mut out: Option<&mut Vec<usize>>) -> bool {
        self.depth += 1;
        if self.depth > DEPTH_CAP {
            self.depth -= 1;
            return false;
        }
        let s = self.nodes[from].state;
        let merged = State { care: base.care | s.care, value: (base.value & !s.care) | s.value, target: s.target };
        let g = self.nodes[goal].state;
        let seen = if s.target != -1 && s.target != g.target { merged.value & OTHER_TARGET_KEEP } else { merged.value };
        let mut unmet = (g.value ^ seen) & g.care;
        let mut goal_ref = Some(goal);
        if unmet == 0 {
            let unused = self.link(from, goal);
            if out.is_some() && unused == Some(goal) && self.nodes[goal].refs == 1 {
                goal_ref = None;
            }
            self.release(unused);
        } else {
            let mut any = false;
            while unmet != 0 {
                let id = unmet.trailing_zeros() + 1;
                unmet &= unmet - 1;
                let wanted = g.value & (1 << (id - 1)) != 0;
                let producers: Vec<&'static Action> = ACTIONS.iter().filter(|a| a.gives(id, wanted)).collect();
                self.nodes[goal].refs += producers.len() as i32;
                for a in &producers {
                    any |= self.offer(from, goal, &merged, a, out.as_deref_mut());
                }
                self.nodes[goal].refs -= producers.len() as i32;
                if out.is_none() && self.nodes[from].parent.is_none() {
                    self.depth -= 1;
                    return false;
                }
            }
            if !any {
                self.depth -= 1;
                return false;
            }
        }
        if out.is_some() {
            self.release(goal_ref);
        }
        if fin {
            self.finalize(from);
            if self.ring.len() < RING_CAP {
                self.ring.push((self.nodes[from].hash, from));
            }
        }
        // a success leaves the depth as it is (`0x582446`)
        true
    }

    /// One producer of one missing condition (`0x582175`..`0x5822DF`).
    fn offer(&mut self, from: usize, goal: usize, merged: &State, a: &'static Action, out: Option<&mut Vec<usize>>) -> bool {
        let state = self.nodes[from].state;
        if !self.fits(&state, a) {
            return false;
        }
        // `0x5821AC`: what needs id 47 (boarding) is never found by someone on foot; it has its own chain
        if a.pre.care & (1 << 46) != 0 && self.nodes[START].state.value & 0x10 != 0 {
            return false;
        }
        if (a.weight + 1.0) * a.cost + self.nodes[goal].f > self.limit() {
            return false;
        }
        let hash = chain_hash(self.nodes[goal].hash, a.key);
        let start = self.nodes[START].state;
        if let Some(&(_, known)) = self.ring.iter().find(|r| r.0 == hash) {
            if self.nodes[known].parent == Some(goal) {
                return false;
            }
            return match out {
                Some(out) => {
                    out.insert(0, known);
                    true
                }
                None => self.expand(from, known, start, false, None),
            };
        }
        let n = self.node(a);
        self.nodes[n].hash = hash;
        if self.expand(n, goal, *merged, true, None) {
            let done = match out {
                Some(out) => {
                    out.insert(0, n);
                    true
                }
                None => self.expand(from, n, start, false, None),
            };
            if done {
                return true;
            }
        }
        self.release(Some(n));
        false
    }

    /// `FUN_822EB070`: an action put before `next` whatever it needs.
    fn put_before(&mut self, key: u32, next: usize) -> usize {
        let Some(a) = ACTIONS.iter().find(|a| a.key == key) else { return next };
        let n = self.node(a);
        let unused = self.link(n, next);
        self.release(unused);
        self.finalize(n);
        n
    }

    /// `0x581E80`, until the open list is empty (`0x6A48E0`).
    fn run(&mut self) {
        while !self.open.is_empty() {
            let goal = self.open.remove(0);
            let mut out = Vec::new();
            self.depth = 0;
            let start = self.nodes[START].state;
            if self.expand(START, goal, start, false, Some(&mut out)) {
                for n in out {
                    // before the first that is not cheaper (`0x581EF2`)
                    let at = self.open.iter().position(|&o| self.nodes[o].f >= self.nodes[n].f).unwrap_or(self.open.len());
                    self.open.insert(at, n);
                    self.nodes[n].refs += 1;
                }
            } else {
                self.release(Some(goal));
            }
        }
    }
}

/// `0x6A48E0` with `FUN_822EA340` before and `FUN_822EA598` after it: the cheapest row of actions that makes
/// `goal` true from `start`, in the order they are run; `None` when there is none. `chain` is a list of action
/// names a goal may bring with it (goal kinds 0x07 and 0x25): the search then starts from what the first needs.
/// `may_leave_seat`: [`Search::fits`]. The START and GOAL nodes are made by `0x582640` ([`Search::state_node`]) with the
/// reference of the plan's own hold on top (x360 `FUN_822EA340` adds one at `+0x28` of each, after `FUN_822EB1C0`, the twin of
/// `0x582640`).
pub fn plan(start: &State, goal: &State, chain: &[u32], may_leave_seat: bool) -> Option<Vec<&'static Action>> {
    let mut s = Search { nodes: Vec::new(), open: Vec::new(), ring: Vec::new(), may_leave_seat, depth: 0 };
    for state in [start, goal] {
        let n = s.state_node(state);
        s.nodes[n].refs += 1;
    }
    let mut head = GOAL;
    for &key in chain.iter().rev() {
        head = s.put_before(key, head);
    }
    // `FUN_822EB0E0`: someone on foot who is to board runs there, stops and boards
    if goal.is(10) && start.value & 0x10 != 0 {
        for key in BOARDING_CHAIN {
            head = s.put_before(key, head);
        }
    }
    s.nodes[head].refs += 1;
    s.open.push(head);
    s.run();
    let mut steps = Vec::new();
    let mut at = s.nodes[START].parent;
    while let Some(n) = at {
        steps.extend(s.nodes[n].action);
        at = s.nodes[n].parent;
    }
    (!steps.is_empty()).then_some(steps)
}

/// What the START builder `0x581100` reads of the agent.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StartFacts {
    /// `inner + 0x14`, the low byte ([`crate::Agent::kind`]).
    pub kind: u8,
    /// `inner + 0x14` bits 17..20, signed: 1 crouched, 2 the third stance, else standing.
    pub stance: i8,
    /// `inner + 0x10` is `0x1E5B33F7` (the crouch's name on the body's state): crouched too.
    pub body_crouched: bool,
    /// `inner + 0x39C`: the vehicle ridden.
    pub in_vehicle: bool,
    /// `outer + 0x1365` bit 0: in the air (helicopter).
    pub airborne: bool,
    /// The slot in the hand (`inner + 0x4E8`) holds a weapon with flag 0x10.
    pub weapon_ready: bool,
    /// `inner + 0x37C`, its length.
    pub speed: f32,
    /// `inner + 0x18` bit 7.
    pub flag_26: bool,
    /// The target slots 2 to 5 (`outer + 0x1454 ..= 0x1460`) are taken.
    pub targets: [bool; 4],
}

/// Below this he stands still (`0xBEABC8`).
pub const STILL_SPEED: f64 = 0.1;
/// Above this he is fast (`0xB9B700`).
pub const FAST_SPEED: f32 = 5.0;

/// `0x581100`: the state a plan starts from. Ids 1 to 59 are always known.
pub fn start_state(f: &StartFacts) -> State {
    let mut s = State { care: (1 << 59) - 1, value: 0, target: -1 };
    match (f.stance, f.body_crouched) {
        (1, _) | (_, true) => s.set(2, true),
        (2, _) => s.set(3, true),
        _ => s.set(1, true),
    }
    s.set(4, f.airborne);
    s.set(5, f.kind == 0);
    if f.in_vehicle {
        s.set(6, true);
        s.set(10, !matches!(f.kind, 0 | 6 | 7));
        s.set(7, f.kind == 3);
        s.set(8, f.kind == 2);
        s.set(9, f.kind == 4);
    }
    s.set(11, f.kind == 7);
    s.set(12, f.kind == 6);
    // `0x581276`: without a test
    s.set(13, true);
    s.set(14, f.weapon_ready);
    s.set(21, f64::from(f.speed) < STILL_SPEED);
    s.set(24, f.speed > FAST_SPEED);
    s.set(26, f.flag_26);
    for (i, on) in f.targets.iter().enumerate() {
        s.set(44 + i as u32, *on);
    }
    s
}

/// The goal kinds (the first word of a goal record), as `0x574C40` switches on them.
pub mod kind {
    pub const TAKE: u32 = 0x01;
    pub const GO_AND_STOP: u32 = 0x02;
    pub const TURN: u32 = 0x04;
    pub const FLEE: u32 = 0x05;
    /// Along a path, as a script says ("PathMove", `0x5A6340`).
    pub const PATH: u32 = 0x07;
    /// Along a path from where he left it (`0x569560`): what `AiPatrol` gives. Nothing in the port gives it yet.
    pub const PATROL: u32 = 0x0B;
    pub const ROADS: u32 = 0x0D;
    pub const IDLE: u32 = 0x11;
    pub const BOARD: u32 = 0x12;
    pub const CONVERSE: u32 = 0x13;
    pub const AIM: u32 = 0x14;
    pub const ATTACK: u32 = 0x15;
    pub const COVER: u32 = 0x16;
    pub const INVESTIGATE: u32 = 0x17;
    pub const ALARM: u32 = 0x18;
    /// A winch cargo to a place (`Ai.Deliver`, `0x5A8FF0`).
    pub const DELIVER: u32 = 0x1A;
    pub const USE: u32 = 0x1C;
    pub const EXIT: u32 = 0x1D;
    pub const STOP: u32 = 0x1E;
    pub const MOVE: u32 = 0x20;
    pub const LAND: u32 = 0x21;
    pub const TAKE_OFF: u32 = 0x22;
    pub const SCAN: u32 = 0x23;
}

/// The actions a goal brings with it (its word `+0x1C`): the one of "PathMove" is `0xD1686C` (`0x5A6391`).
pub fn goal_chain(kind: u32) -> &'static [u32] {
    match kind {
        kind::PATH => &[0x9125_C15F],
        _ => &[],
    }
}

/// `0x574C40`: what must be true for a goal of `kind`, with the target slot it is about. `None` for a kind the
/// switch has no state for: 0x25 brings a chain of actions ([`goal_chain`]), 0x0B takes the state of the leg it is on,
/// and 0x1F is no goal.
pub fn goal_state(kind: u32, on_foot: bool) -> Option<State> {
    let (ids, target): (&[u32], i32) = match kind {
        // all there is to it is in its chain
        kind::PATH => (&[], 1),
        kind::TAKE => (&[36], 1),
        kind::GO_AND_STOP => (&[21, 25], 1),
        kind::TURN => (&[32], 1),
        kind::FLEE => (&[26, 57], 1),
        0x09 | kind::USE => (&[37], 1),
        0x0A => (&[25], 1),
        0x0C => (&[42], 1),
        kind::ROADS => (&[53], -1),
        0x0E => (&[43], 1),
        0x0F => (&[34], 1),
        0x10 => (&[1, 21], -1),
        kind::IDLE => (&[54], -1),
        kind::BOARD => (&[10], 5),
        kind::CONVERSE => (&[59], 1),
        kind::AIM => (&[15], 1),
        kind::ATTACK => (&[35], 2),
        kind::COVER => (&[16], 1),
        kind::INVESTIGATE => (&[28], 1),
        kind::ALARM => (&[29], 1),
        kind::DELIVER => (&[41], 1),
        0x1B => (&[38], 1),
        kind::EXIT => (&[5, 57], -1),
        kind::STOP => (&[21], -1),
        kind::MOVE if on_foot => (&[21, 25], 1),
        kind::MOVE => (&[25], 1),
        kind::LAND => (&[], 1),
        kind::TAKE_OFF => (&[4], 1),
        kind::SCAN => (&[30], 1),
        0x24 => (&[31], -1),
        0x26 => (&[55], -1),
        0x27 => (&[56], -1),
        _ => return None,
    };
    let mut s = State { target, ..State::NONE };
    for id in ids {
        s.set(*id, true);
    }
    if kind == kind::LAND {
        s.set(4, false);
    }
    Some(s)
}

/// `0x571E70`: plans for a goal. A goal that says id 57 makes it true at the start too (`0x571F9E`; what `HumanExit`
/// needs). `overriding`: the goal is from the second stack (`outer + 0x2A4`).
pub fn plan_for(kind: u32, goal: &State, facts: &StartFacts, seat_link: bool, overriding: bool, chain: &[u32]) -> Option<Vec<&'static Action>> {
    let mut start = start_state(facts);
    if goal.care & (1 << 56) != 0 {
        start.set(57, goal.is(57));
    }
    let may_leave_seat = if facts.kind == 7 {
        overriding || kind == kind::EXIT || (kind == kind::FLEE && !seat_link)
    } else {
        overriding || !seat_link || kind == kind::EXIT
    };
    plan(&start, goal, chain, may_leave_seat)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON_FOOT: StartFacts = StartFacts {
        kind: 0,
        stance: 0,
        body_crouched: false,
        in_vehicle: false,
        airborne: false,
        weapon_ready: true,
        speed: 0.0,
        flag_26: false,
        targets: [false; 4],
    };

    fn names(kind: u32, f: &StartFacts) -> Vec<&'static str> {
        let Some(goal) = goal_state(kind, f.kind == 0) else { return Vec::new() };
        plan_for(kind, &goal, f, f.in_vehicle, false, goal_chain(kind)).unwrap_or_default().iter().map(|a| a.name).collect()
    }

    fn seated(kind: u8) -> StartFacts {
        StartFacts { kind, in_vehicle: true, ..ON_FOOT }
    }

    /// The first steps of the 41 people of the mid-mission dump by goal kind and seat (HANDOVER_AI_PLAN_2P
    /// section 6), and of the original's soldier in `ai/plan_action_probe`.
    #[test]
    fn the_first_steps_are_the_captured_ones() {
        let attack = |f: StartFacts| StartFacts { targets: [true, false, false, false], ..f };
        assert_eq!(names(kind::IDLE, &ON_FOOT), ["HumanIdle"]);
        assert_eq!(names(kind::ATTACK, &attack(ON_FOOT)), ["HumanCombat"]);
        assert_eq!(names(kind::COVER, &ON_FOOT), ["HumanTakeCover"]);
        assert_eq!(names(kind::ATTACK, &attack(seated(7))), ["TurretAttack"]);
        assert_eq!(names(kind::ATTACK, &attack(seated(3))), ["HeliTakeoff", "HeliAttack"]);
        assert_eq!(names(kind::ATTACK, &attack(StartFacts { airborne: true, ..seated(3) })), ["HeliAttack"]);
        assert_eq!(names(kind::IDLE, &seated(3)), ["HeliIdle"]);
        assert_eq!(names(kind::IDLE, &seated(7)), ["TurretIdle"]);
        assert_eq!(names(kind::ROADS, &seated(1)), ["CarDriveRoads"]);
        assert_eq!(names(kind::ATTACK, &attack(seated(1))), ["CarAttack"]);
        assert_eq!(names(kind::IDLE, &seated(6)), ["CarPassengerIdle"]);
        assert_eq!(names(kind::EXIT, &seated(1)), ["HumanExit"]);
        assert_eq!(names(kind::SCAN, &seated(7)), ["ScanFromVehicle"]);
    }

    /// One who stands goes straight to the alarm; one who crouches stands up first.
    #[test]
    fn the_alarm_is_triggered_standing() {
        assert_eq!(names(kind::ALARM, &ON_FOOT), ["humanTriggerAlarm"]);
        assert_eq!(names(kind::ALARM, &StartFacts { stance: 1, ..ON_FOOT }), ["HumanStand", "humanTriggerAlarm"]);
    }

    /// Boarding is the fixed chain: run there, stop, board; stand up before it when crouched.
    #[test]
    fn boarding_runs_there_first() {
        assert_eq!(names(kind::BOARD, &ON_FOOT), ["HumanRun", "HumanStop", "HumanBoard"]);
        assert_eq!(names(kind::BOARD, &StartFacts { stance: 1, ..ON_FOOT }), ["HumanStand", "HumanRun", "HumanStop", "HumanBoard"]);
    }

    /// Going somewhere runs rather than walks (cost 8 against 12), and stops there.
    #[test]
    fn a_place_is_run_to() {
        assert_eq!(names(kind::MOVE, &ON_FOOT), ["HumanRun", "HumanStop"]);
        assert_eq!(names(kind::MOVE, &seated(1)), ["CarMove"]);
    }

    /// A path is followed from where it begins for him: he runs there first, as the original does however slow he is told
    /// to go along it (scene `ai/soldier_path`).
    #[test]
    fn the_beginning_of_a_path_is_run_to() {
        assert_eq!(names(kind::PATH, &ON_FOOT), ["HumanRun", "MindPathMove"]);
        assert_eq!(names(kind::PATH, &StartFacts { stance: 1, ..ON_FOOT }), ["HumanStand", "HumanRun", "MindPathMove"]);
        assert_eq!(names(kind::PATH, &seated(1)), ["CarMove", "MindPathMove"]);
    }

    /// Attacking needs a threat in slot 2 only from a vehicle or a gun: without it a driver has no plan.
    #[test]
    fn a_driver_without_a_threat_has_no_attack() {
        assert_eq!(names(kind::ATTACK, &seated(1)), Vec::<&str>::new());
        assert_eq!(names(kind::ATTACK, &ON_FOOT), ["HumanCombat"]);
    }

    /// `0x581100` on someone standing on foot with a weapon: ids 1, 5, 13, 14 and 21, all others known false.
    #[test]
    fn the_start_state_of_a_soldier() {
        let s = start_state(&ON_FOOT);
        assert_eq!((s.care, s.value, s.target), ((1 << 59) - 1, 0x10_3011, -1));
    }
}

/// The exe's own bytes against the search's small functions (`tests/fn_vectors/*.vec`, made by `mercs2_probe fn-vectors`).
#[cfg(test)]
mod fn_vectors {
    use super::*;
    use crate::fn_vectors_support::{load, returned, word};

    fn node(parent: Option<usize>, f: f32) -> Node {
        Node { parent, state: State::NONE, action: None, f, refs: 0, hash: 0 }
    }

    /// A state from the exe's four words: care and value, low word then high.
    fn state_of(b: &[u8], off: usize) -> State {
        let two = |o: usize| u64::from(word(b, o)) | u64::from(word(b, o + 4)) << 32;
        State { care: two(off), value: two(off + 8), target: -1 }
    }

    /// `0x5814D0(eax = the action's needs, state, may_leave_seat)`.
    #[test]
    fn fn_005814d0_fits() {
        let v = load(include_str!("../tests/fn_vectors/005814d0.vec"), "0x005814d0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (455, 0));
        let mut yes = 0;
        for c in ok {
            let search = Search { nodes: Vec::new(), open: Vec::new(), ring: Vec::new(), may_leave_seat: c.input_u32(2) as u8 != 0, depth: 0 };
            let action = Action { name: "", key: 0, slots: [0; 5], cost: 0.0, weight: 0.0, pre: state_of(&c.inputs[0], 0), effect: State::NONE, all: State::NONE };
            let got = search.fits(&state_of(&c.inputs[1], 0), &action);
            assert_eq!(got, c.output_u32(0) as u8 != 0, "case {}", c.index);
            yes += usize::from(got);
        }
        assert!(yes > 20 && yes < 400, "fits {yes}");
    }

    /// `0x581FB0(eax = the search)`: the cost of the best plan so far, or the limit while there is none. The one fault is the
    /// search whose first node is NULL.
    #[test]
    fn fn_00581fb0_limit() {
        let v = load(include_str!("../tests/fn_vectors/00581fb0.vec"), "0x00581fb0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (26, 1));
        let (mut best, mut none) = (0, 0);
        for c in ok {
            // [0] the search, [1] its first node `START` (its word `+4` the next step), [2] that node (its `f` at `+0x24`)
            let has_parent = word(&c.inputs[1], 4) != 0;
            let f = if has_parent { f32::from_bits(word(&c.inputs[2], 0x24)) } else { 0.0 };
            let search = Search { nodes: vec![node(has_parent.then_some(1), 0.0), node(None, f)], open: Vec::new(), ring: Vec::new(), may_leave_seat: false, depth: 0 };
            assert_eq!(search.limit().to_bits(), c.output_u32(0), "case {}", c.index);
            if has_parent {
                best += 1;
            } else {
                none += 1;
            }
        }
        assert!(best > 0 && none > 0, "best {best} none {none}");
    }
}

/// The exe's own bytes against the node pool's functions (`tests/fn_vectors/*.vec`, made by `mercs2_probe fn-vectors`).
#[cfg(test)]
mod fn_vectors_r2_planner {
    use super::*;
    use crate::fn_vectors_support::{load, returned, word};

    /// `0x582640(eax = P, edi = state)`: `[P + 0x9260]` is the pool Q, `[Q + 0x118]` its free list. The node comes off the list; an
    /// empty list grows the pool (`0x588A30`, body `0x4D9460`, through the allocator `0x84AC20`: the vectors ran it with a bump
    /// allocator whose first block is at `0x0C000000`); a pool of `0x40` blocks gives none. The pool has no Rust value, so the
    /// rows where the exe gives no node, and the free list's new head, are checked on the exe's words only.
    #[test]
    fn fn_00582640_state_node() {
        let v = load(include_str!("../tests/fn_vectors/00582640.vec"), "0x00582640");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (77, 0));
        let (mut listed, mut grown, mut none) = (0, 0, 0);
        for c in ok {
            // inputs: [0] P's word `+0x9260`, [1] the state, [2] that word, [3] Q, [4] the first free node; outputs: that node, Q, the second, the block at 0x0C000000
            let (state, q, n1) = (&c.inputs[1], &c.inputs[3], &c.inputs[4]);
            let (free, blocks) = (word(q, 0x118), word(q, 0x100));
            let exe: Option<&[u8]> = if free != 0 {
                listed += 1;
                assert_eq!(word(&c.outputs[1], 0x118), word(n1, 0), "case {}: the list's head is the node's old next", c.index);
                Some(&c.outputs[0])
            } else if blocks < 0x40 {
                grown += 1;
                Some(&c.outputs[3])
            } else {
                none += 1;
                None
            };
            let Some(exe) = exe else { continue };
            let two = |o: usize| u64::from(word(state, o)) | u64::from(word(state, o + 4)) << 32;
            let given = State { care: two(0), value: two(8), target: word(state, 16) as i32 };
            let mut search = Search { nodes: Vec::new(), open: Vec::new(), ring: Vec::new(), may_leave_seat: false, depth: 0 };
            let n = search.state_node(&given);
            let got = &search.nodes[n];
            let words = |o: usize| u64::from(word(exe, o)) | u64::from(word(exe, o + 4)) << 32;
            assert_eq!(word(exe, 0x00), 0, "case {}: +0", c.index);
            assert_eq!(got.parent, None, "case {}", c.index);
            assert_eq!(word(exe, 0x04), 0, "case {}: +4", c.index);
            assert_eq!((words(0x08), words(0x10), word(exe, 0x18) as i32), (got.state.care, got.state.value, got.state.target), "case {}: state", c.index);
            assert_eq!(word(exe, 0x20), 0, "case {}: +0x20", c.index);
            assert!(got.action.is_none(), "case {}", c.index);
            assert_eq!(word(exe, 0x24), got.f.to_bits(), "case {}: +0x24", c.index);
            assert_eq!(word(exe, 0x28) as i32, got.refs, "case {}: +0x28", c.index);
            assert_eq!(word(exe, 0x2C), got.hash, "case {}: +0x2C", c.index);
        }
        assert!(listed > 20 && grown > 0 && none > 0, "listed {listed} grown {grown} none {none}");
        println!("0x582640: rows 77, node from the free list {listed}, node from a grown pool {grown}, no node (pool at 0x40 blocks) {none}");
    }

    /// The four nodes of a vectors row (`n0..n3`, `0x34` bytes each, empty when the case gave NULL), the search `s` and the directory
    /// of their addresses `dir` (the words that every pointer of the row is compared against), as a [`Search`]: the open list
    /// from `S+0x08` through the nodes' `+0x00`, the finalized nodes from the table at `S+0x18` (values `S+0x20`, keys `S+0x220`).
    struct Row {
        search: Search,
        /// The free list at `[[S+0x14]+0x9260]+0x118`, head first, as node numbers.
        free: Vec<usize>,
    }

    fn row(s: &[u8], q: &[u8], nodes: [&[u8]; 4], dir: &[u8]) -> Row {
        let dirs: Vec<u32> = (0..4).map(|i| word(dir, 4 * i)).collect();
        let at = |p: u32| if p == 0 { None } else { dirs.iter().position(|&d| d == p) };
        let list: Vec<Node> = nodes
            .iter()
            .map(|n| {
                if n.is_empty() {
                    Node { parent: None, state: State::NONE, action: None, f: 0.0, refs: 0, hash: 0 }
                } else {
                    Node { parent: at(word(n, 4)), state: State::NONE, action: None, f: 0.0, refs: word(n, 0x28) as i32, hash: word(n, 0x2C) }
                }
            })
            .collect();
        let chain = |head: u32| {
            let mut out = Vec::new();
            let mut cur = at(head);
            while let Some(i) = cur {
                assert!(out.len() < 8, "a loop in the chain");
                out.push(i);
                cur = at(word(nodes[i], 0));
            }
            out
        };
        let open = chain(word(s, 8));
        let ring = (0..128)
            .filter(|&slot| word(s, 0x220 + 4 * slot) != 0)
            .map(|slot| (word(s, 0x220 + 4 * slot), at(word(s, 0x20 + 4 * slot)).unwrap_or(usize::MAX)))
            .collect();
        Row { search: Search { nodes: list, open, ring, may_leave_seat: false, depth: 0 }, free: chain(word(q, 0x118)) }
    }

    /// `0x582460(eax = node, [esp+4] = S)` with the table delete `0x582930` (a SecuROM slot, body `0x02F20000`, run from the dump),
    /// on a graph of four nodes, the open list, the table of finalized nodes and the pool's free list. Inputs: `[0]` node, `[1]` S,
    /// `[2]` word `+0x9260`, `[3]` Q, `[4..8]` the nodes, `[8]` the directory; outputs: S, Q, the nodes. Not compared: a freed
    /// node's own `+0x28` when the exe took the open list's reference of it (`0x58249B`: the port's one less, see
    /// [`Search::release`]) and the slots a cluster's entries sit in (the table compares as a set).
    fn release_vectors(vec: &str, spec: &str) {
        let v = load(vec, "0x00582460");
        let (ok, other) = returned(&v);
        assert_eq!(other, 0, "{spec}");
        let (mut freed_rows, mut survived, mut nothing, mut on_open, mut by_key, mut deep) = (0, 0, 0, 0, 0, 0);
        let mut twins = 0;
        for c in &ok {
            let (s, q) = (&c.inputs[1], &c.inputs[3]);
            let nodes_in = [&c.inputs[4][..], &c.inputs[5], &c.inputs[6], &c.inputs[7]];
            let dir = &c.inputs[8];
            let before = row(s, q, nodes_in, dir);
            let dirs: Vec<u32> = (0..4).map(|i| word(dir, 4 * i)).collect();
            let first = (c.inputs[0].len() >= 4).then(|| word(&c.inputs[0], 0)).filter(|&p| p != 0).and_then(|p| dirs.iter().position(|&d| d == p));
            let nodes_out = [&c.outputs[2][..], &c.outputs[3], &c.outputs[4], &c.outputs[5]];
            let exe = row(&c.outputs[0], &c.outputs[1], nodes_out, dir);

            let mut port = Search { nodes: before.search.nodes.iter().map(|n| Node { parent: n.parent, state: n.state, action: None, f: 0.0, refs: n.refs, hash: n.hash }).collect(), open: before.search.open.clone(), ring: before.search.ring.clone(), may_leave_seat: false, depth: 0 };
            let freed = port.release(first);

            assert_eq!(port.open, exe.search.open, "{spec} case {}: the open list", c.index);
            let (mut a, mut b) = (port.ring.clone(), exe.search.ring.clone());
            a.sort_unstable();
            b.sort_unstable();
            assert_eq!(a, b, "{spec} case {}: the finalized nodes", c.index);
            // `[S+0x18]`, the table's count: one less per entry taken out
            let removed = (before.search.ring.len() - port.ring.len()) as u32;
            assert_eq!(word(&c.outputs[0], 0x18), word(s, 0x18).wrapping_sub(removed), "{spec} case {}: the table's count", c.index);
            let mut pushed: Vec<usize> = freed.clone();
            pushed.reverse();
            assert_eq!(pushed, exe.free, "{spec} case {}: the free list, last freed first", c.index);
            for i in 0..4 {
                if nodes_in[i].is_empty() {
                    continue;
                }
                let was_on_open = before.search.open.contains(&i);
                let second = i32::from(freed.contains(&i) && was_on_open);
                assert_eq!(word(nodes_out[i], 0x28) as i32, port.nodes[i].refs - second, "{spec} case {}: refs of node {i}", c.index);
                assert_eq!(word(nodes_out[i], 4), word(nodes_in[i], 4), "{spec} case {}: parent of node {i}", c.index);
                assert_eq!(word(nodes_out[i], 0x2C), word(nodes_in[i], 0x2C), "{spec} case {}: key of node {i}", c.index);
                on_open += usize::from(freed.contains(&i) && was_on_open);
            }
            let hit = |k: u32| before.search.ring.iter().find(|r| r.0 == k).map(|r| r.1);
            let entries = |k: u32| before.search.ring.iter().filter(|r| r.0 == k).count();
            twins += usize::from(freed.iter().any(|&f| entries(before.search.nodes[f].hash) > 1));
            if let Some(&f) = freed.first() {
                if let Some(r) = hit(before.search.nodes[f].hash) {
                    by_key += usize::from(r != f);
                }
            }
            freed_rows += usize::from(!freed.is_empty());
            nothing += usize::from(first.is_none());
            survived += usize::from(first.is_some() && freed.is_empty());
            deep += usize::from(freed.len() > 1);
        }
        assert!(freed_rows > 10 && survived > 3 && nothing > 0 && on_open > 0 && deep > 0, "{spec}: freed {freed_rows} survived {survived} nothing {nothing} on open {on_open} deep {deep} by key {by_key}");
        // only spec D's table holds two entries of one key
        assert_eq!(twins > 0, spec == "D", "{spec}: rows that freed a node whose key the table holds twice: {twins}");
        println!("{spec}: rows {} freed {freed_rows} survived {survived} null node {nothing} freed from the open list {on_open} more than one freed {deep} entry of another node removed {by_key}", ok.len());
    }

    /// The table holds two entries of one key (slot 5 = `n0`, slot 6 = `n1`, both `0x1005`): freeing `n0` takes out one.
    #[test]
    fn fn_00582460_release_d_two_entries_of_one_key() {
        release_vectors(include_str!("../tests/fn_vectors/00582460_d.vec"), "D");
    }

    /// The open list `n1, n2, n0, n3` and the parents `n0 -> n1 -> n2 -> n3`.
    #[test]
    fn fn_00582460_release_a() {
        release_vectors(include_str!("../tests/fn_vectors/00582460.vec"), "A");
    }

    /// The node is the head of the open list `n0, n3, n2`; the table holds `n2` under the node's key.
    #[test]
    fn fn_00582460_release_b_head_and_entry_of_another_node() {
        release_vectors(include_str!("../tests/fn_vectors/00582460_b.vec"), "B");
    }

    /// The open list `n1, n2` does not hold the node.
    #[test]
    fn fn_00582460_release_c_node_not_on_the_open_list() {
        release_vectors(include_str!("../tests/fn_vectors/00582460_c.vec"), "C");
    }
}
