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
    /// The exe also takes the open list's reference of a freed node that is on it (a second decrement, of a node that is gone)
    /// and puts the node on the pool's free list (`[[this + 0x14] + 0x9260] + 0x118`); `0x582930` runs for each freed node.
    fn release(&mut self, node: Option<usize>) {
        let mut next = node;
        while let Some(n) = next {
            self.nodes[n].refs -= 1;
            if self.nodes[n].refs > 0 {
                return;
            }
            self.open.retain(|&o| o != n);
            self.ring.retain(|&(_, r)| r != n);
            next = self.nodes[n].parent;
        }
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
/// `may_leave_seat`: [`Search::fits`]. The START and GOAL nodes are made as `0x582640` makes them (a node off the pool's free
/// list at `[this + 0x9260] + 0x118`, its state copied from the argument, the continuation, action, cost, references and hash
/// zero) with the reference of the plan's own hold on top.
pub fn plan(start: &State, goal: &State, chain: &[u32], may_leave_seat: bool) -> Option<Vec<&'static Action>> {
    let fixed = |state: &State| Node { parent: None, state: *state, action: None, f: 0.0, refs: 1, hash: 0 };
    let mut s = Search { nodes: vec![fixed(start), fixed(goal)], open: Vec::new(), ring: Vec::new(), may_leave_seat, depth: 0 };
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
