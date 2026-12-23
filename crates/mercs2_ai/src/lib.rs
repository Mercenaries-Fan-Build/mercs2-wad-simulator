//! `mercs2_ai` — AI: the hash-addressed action bus + per-entity perception + component families.
//!
//! **Code map:** [`docs/reverse_engineer/ai_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/ai_code_map.md) (the recovered runtime spine + component
//! census), with `road_graph_ai_driving_code_map.md` for vehicle-AI actuation.
//! **Owned Lua namespace(s):** `Ai`.
//!
//! The exe's AI is compiled code: an agent senses, holds a short stack of goals, and a planner ([`planner`])
//! searches the table of actions ([`actions`]) for the cheapest row that reaches the goal; the agent then runs
//! that row step by step. Lua only gives goals. Beside that:
//!
//! - [`AiActionBus`] — the recovered 1024-slot action ring (`DirectAction` / "Ai 1024"), §2.2;
//! - [`mind::Mind`] and [`fight::Aim`] — one agent's think and the aim and trigger of his fight;
//! - [`RelationMatrix`] — the `Ai.SetRelation` `[-100,100]` attitude matrix, §5 / faction map;
//! - [`components`] — the `Ai*`/`Perception`/`Stimulus`/`Squad` reflection components (§3/§4).
//!
//! The `Ai.*` Lua order surface (`Ai.Goal`, `Ai.SetRelation`, `Ai.SetState`, …) posts to this bus /
//! sets these components via the game's `EngineHost` seam; the goals themselves stay authored content.
//!
//! # Module map
//!
//! | Module | Owns |
//! | --- | --- |
//! | [`actions`] | [`actions::ACTIONS`]: the 58 actions with their conditions, effects and costs. |
//! | [`planner`] | [`planner::plan_for`]: the START state (`0x581100`), the GOAL state (`0x574C40`) and the search (`0x6A48E0`). |
//! | [`bus`] |[`AiActionBus`] / [`AiAction`] / [`RING_CAP`] (`0x400`) / [`goal_action_hash`] — the 1024-slot `DirectAction` ring and verb hashing (`pandemic_hash_m2` of the lowercased verb). Over-cap posts are **dropped, not overwritten**. |
//! | [`relation`] | [`RelationMatrix`] — the *directed* attitude matrix, clamped [`RELATION_MIN`]`..=`[`RELATION_MAX`] (`-100..=100`); unset pairs read `0`. |
//! | [`mind`] | [`mind::Mind`]: the senses, the goal stack, the replan and the runner of the current action (`0x572780`). |
//! | [`fight`] | [`fight::Aim`] (`0x5627B0`) and the weapon's [`fight::WeaponHint`]. |
//! | [`place`] | [`place::Place`]: where and how a fighter stands (`0x561490`): upright, on one knee, lying, the step aside, behind something. |
//! | [`cover`] | [`cover::find`]: the places behind the objects around him (`CoverHintOffset`), and [`cover::Claims`]. |
//! | [`drop_zone`] | [`drop_zone::DropZoneQueue`] and [`drop_zone::run`]: the drop-zone queue (`0x567740`, `0x567890`) and its search (`0x566B80`). |
//! | [`stimulus`] | [`stimulus::Stimuli`]: from how far each person is seen and heard, and how often he is looked at (`0x58B880`). |
//! | [`nav`] | the agent route: [`nav::Route`] / [`nav::RouteNode`] and the authored-path builder [`nav::append_path`] (`FUN_0057D280`). |
//! | [`search`] | [`search::Search`]: the A* that makes a way around things (`0x558270`, `0x57F840`). |
//! | [`state_record`] | the manager's per-GUID state records, the request for the full agent (`0x58F090`) and the sweep that rebuilds the agent list. |
//! | [`agent`] | [`Agent`], the full agent the state-1 transition builds (x360 `FUN_822D8580`), with its anchor block. |
//! | [`components`] | [`AiBehavior`] / [`AiSkill`] / [`Perception`] / [`Stimulus`] / [`Target`] / [`Squad`] / [`PerceptionRecord`] with their m2 class hashes and recovered defaults, plus the [`AiFaction`] key the perception pass needs. |
//!
//! [`AiWorld`] bundles the two world-global pieces (bus + relations). `mercs2_engine` re-exports this
//! crate as `mercs2_engine::ai`, holds an `AiWorld` on its runtime, ticks it each fixed step, and
//! forwards the `Ai.*` bindings into it from the script host.

pub mod actions;
pub mod agent;
pub mod avoidance;
pub mod behaviours;
pub mod bus;
pub mod components;
pub mod cover;
pub mod drop_zone;
#[cfg(test)]
mod fn_vectors_support;
pub mod fight;
pub mod heli;
pub mod lob;
pub mod mind;
pub mod mount;
pub mod nav;
pub mod place;
pub mod planner;
pub mod post;
pub mod reactor;
pub mod relation;
pub mod road_driver;
pub mod road_graph;
pub mod search;
pub mod state_record;
pub mod stimulus;

pub use agent::{Agent, AgentInputs, AnchorRecord, RiderSeat, SeatController};
pub use state_record::{AgentBuild, AgentHandle, AgentReadiness, StateRecord};
pub use bus::{goal_action_hash, AiAction, AiActionBus, RING_CAP};
pub use components::{
    AiBehavior, AiFaction, AiSkill, Perception, PerceptionRecord, Squad, Stimulus, Target,
};
pub use relation::{RelationMatrix, RELATION_MAX, RELATION_MIN};

/// The host-owned AI mechanism: the action ring + the relation matrix, the two pieces the `Ai.*` Lua
/// surface drives directly. An AI actor's per-entity state (Perception/Stimulus/records) lives on ECS
/// components in the `World`; this bundles the world-global AI state the script host holds and ticks.
///
/// The game's `EngineHost` impl forwards `Ai.Goal`/`Ai.SetRelation`/… here; [`tick`](Self::tick) runs
/// the per-entity perception update over the world each fixed step (idle until AI entities exist, the
/// same data-driven way the vehicle/combat systems idle until their components are spawned).
#[derive(Default)]
pub struct AiWorld {
    /// The 1024-slot `DirectAction` ring — goals/orders posted for the (data/Lua) brain to consume.
    pub bus: AiActionBus,
    /// The `[-100,100]` directed attitude matrix behind `Ai.SetRelation`/`GetRelation`.
    pub relations: RelationMatrix,
    /// The AI manager's (`[0x1175E54]`) u16 `+0x11408`: the system group the Ai listener's complete
    /// `FUN_0066B710` gives every link of an Ai human (`0x66B776`–`0x66B77C`). It is 0 in all five
    /// captures (manager `0x014A6A10`, the word at `0x014B7E18`).
    ///
    /// Its only store is `0x5902F3`, in the manager's slot +0xC `0x5902B0` (x360 `FUN_822F9C40`). That
    /// slot takes the next value of the counter `[[0x117504C] + 0x39C]` the human activation
    /// `0x4255C0` draws from, which is never 0. What runs that slot is not read.
    ///
    /// Stand-in: the port holds the captured 0 and does not port the draw.
    pub physics_group: u16,
    /// The manager's per-GUID state records (`+0x24C8`, [`state_record`]).
    pub records: Vec<StateRecord>,
    /// The full agents the state-1 transitions built ([`agent`]), indexed by [`AgentHandle`].
    pub agents: Vec<Agent>,
    /// The manager's agent list (`+0x10`, PC `0x014A6A20`), as the last sweep rebuilt it.
    pub agent_list: Vec<AgentHandle>,
    /// x360 `DAT_82DE698F`: the AI-state requests do nothing when it is set (`FUN_822F8998`). INFERRED to be
    /// `[0xDFBD77]` on PC, which reads 0 in all five captures. The port is the host, so it stays false.
    pub networked_client: bool,
    /// Who means to stand behind what.
    pub claims: cover::Claims,
    /// `0x1175E0C` ([`mind::MindWorld::throw_wait`]).
    pub throw_wait: f32,
    /// What everyone gives others to see and hear.
    pub stimuli: stimulus::Stimuli,
    /// What `Ai.SetState` said of a person since his mind last asked, in order.
    said: std::collections::BTreeMap<u32, Vec<(String, bool)>>,
    /// The orders and the off word of those who have no full agent yet, as the scripts gave them: what the exe keeps in a
    /// small agent (state 2, 2000 bytes, `0x570370`). The state records do not show it.
    small: std::collections::BTreeMap<u32, (mind::Orders, bool)>,
    /// The drop-zone queue (`[0x1175E54] + 0x40C8`), shared so that its run can lend the script host a callback while
    /// the requests a callback adds go in ([`drop_zone::run`]).
    pub drop_zones: std::rc::Rc<std::cell::RefCell<drop_zone::DropZoneQueue>>,
}

impl AiWorld {
    pub fn new() -> Self {
        AiWorld::default()
    }

    /// `0x58F5D0` (x360 `FUN_822F8FA0`), which every script call for a person goes through: his agent's orders and
    /// whether it is off. Right after the spawn he has no agent yet; the exe then makes him a small one, for one with an
    /// `Ai` record (`thinks`), and the full agent takes over what it holds ([`Self::take_over`]). `None` for anybody else.
    ///
    /// Not asked: the exe makes none for someone whose health is 0 (`0x58F65D`).
    fn scripted(&mut self, guid: u32, thinks: bool) -> Option<(&mut mind::Orders, &mut bool)> {
        if let Some(handle) = self.state_record(guid).and_then(|r| r.agent) {
            let mind = &mut self.agent_mut(handle).mind;
            return Some((&mut mind.orders, &mut mind.off));
        }
        thinks.then(|| {
            let small = self.small.entry(guid).or_default();
            (&mut small.0, &mut small.1)
        })
    }

    /// `FUN_822D82C8`: the full agent has what the scripts said to the small one.
    pub(crate) fn take_over(&mut self, guid: u32) {
        let Some(handle) = self.state_record(guid).and_then(|r| r.agent) else { return };
        if let Some((orders, off)) = self.small.remove(&guid) {
            let mind = &mut self.agent_mut(handle).mind;
            (mind.orders, mind.off) = (orders, off);
        }
    }

    /// `Ai.Goal` (`0x5A70B0`, `0x58F710`): an order for the agent of `guid` (`thinks`: he has an `Ai` record). `None`
    /// refuses a verb whose goal kind is not read; otherwise the handle `Ai.RemoveGoal` takes: 0 without an agent, -1 when
    /// he has no room for more.
    pub fn give_goal(&mut self, guid: u32, thinks: bool, verb: &str, target: u32, at: Option<[f32; 3]>, weight: f32) -> Option<i64> {
        let kind = mind::verb_kind(mercs2_formats::hash::pandemic_hash_m2(verb))?;
        Some(self.order_goal(guid, thinks, mind::Goal { weight, at: at.map(mercs2_core::glam::Vec3::from), ..mind::Goal::of(kind, target) }))
    }

    /// The same for "Enter" (`0x5A6130`): a seat of the vehicle `target` that `role`, the hash of its name, will do with
    /// ([`mind::role_seats`]).
    pub fn give_seat(&mut self, guid: u32, thinks: bool, target: u32, role: u32, weight: f32) -> i64 {
        self.order_goal(guid, thinks, mind::Goal { weight, seats: mind::role_seats(role), ..mind::Goal::of(planner::kind::USE, target) })
    }

    /// The same for `Ai.Deliver` (`0x5A8FF0`): kind 0x1A at `at`, weight 5.0 (`0xB9B700`), with the cargo's drop height.
    pub fn give_deliver(&mut self, guid: u32, thinks: bool, at: [f32; 3], height: f32) -> i64 {
        self.order_goal(guid, thinks, mind::Goal { weight: 5.0, at: Some(at.into()), drop_height: height, ..mind::Goal::of(planner::kind::DELIVER, 0) })
    }

    /// The same for "PathMove" (`0x5A62E0`): along the path entity `path`, which he joins at `at`.
    pub fn give_path(&mut self, guid: u32, thinks: bool, path: u32, at: mercs2_core::glam::Vec3, along: mind::Along, weight: f32) -> i64 {
        self.order_goal(guid, thinks, mind::Goal { weight, at: Some(at), along: Some(along), ..mind::Goal::of(planner::kind::PATH, path) })
    }

    fn order_goal(&mut self, guid: u32, thinks: bool, goal: mind::Goal) -> i64 {
        let Some((orders, _)) = self.scripted(guid, thinks) else { return 0 };
        orders.push(goal).map_or(-1, i64::from)
    }

    /// `Ai.RemoveGoal` (x360 `FUN_822F9188`): the order of a handle goes, 0 for all of them. Whether there was one.
    pub fn take_goal(&mut self, guid: u32, thinks: bool, handle: u32) -> bool {
        self.scripted(guid, thinks).is_some_and(|(orders, _)| orders.remove(handle))
    }

    /// `Ai.Enable` (x360 `FUN_82311898`): an agent that is off senses and does nothing (`outer + 0x7CC`).
    pub fn enable(&mut self, guid: u32, thinks: bool, on: bool) {
        if let Some((_, off)) = self.scripted(guid, thinks) {
            *off = !on;
        }
    }

    /// `Ai.SetState`: one flag of a person's `AiBehavior`. Whether there is such a flag. Scripts set it right after the
    /// spawn, before he has an agent: it is kept for [`Self::behavior`].
    pub fn set_state(&mut self, guid: u32, name: &str, on: bool) -> bool {
        let known = AiBehavior::default().set_state(name, on);
        if known {
            self.said.entry(guid).or_default().push((name.to_string(), on));
        }
        known
    }

    /// What the agent of `guid` may not do: `template`, what his template says, with the scripts' words over it.
    pub fn behavior(&mut self, handle: AgentHandle, template: AiBehavior) -> AiBehavior {
        let guid = self.agent(handle).guid;
        let said = self.said.remove(&guid);
        let behavior = self.agent_mut(handle).mind.behavior.get_or_insert(template);
        for (name, on) in said.into_iter().flatten() {
            behavior.set_state(&name, on);
        }
        *behavior
    }

    /// How `who` feels about `whom`, each a person with his faction (`0x5880D0`, the lookup x360 `FUN_822F02C0`): what is
    /// said of the two themselves, else of the one and the other's faction, else the same for his own faction. With
    /// nothing said, two of one faction like each other at 100, others are indifferent.
    pub fn feeling(&self, who: (u32, u32), whom: (u32, u32)) -> i32 {
        [(who.0, whom.0), (who.0, whom.1), (who.1, whom.0), (who.1, whom.1)]
            .into_iter()
            .filter(|p| p.0 != 0 && p.1 != 0)
            .find_map(|(a, b)| self.relations.said(a, b))
            .unwrap_or(if who.1 != 0 && who.1 == whom.1 { RELATION_MAX } else { 0 })
    }

    /// The factions' `Relationship` records (container `0xDF7F08`): what `Ai.SetRelation` writes over. One that is set
    /// already stays.
    pub fn seed_relations(&mut self, records: impl Iterator<Item = (u32, u32, f32)>) {
        for (from, to, value) in records {
            if self.relations.said(from, to).is_none() {
                self.relations.set(from, to, value as i32);
            }
        }
    }

    /// `Ai.DirectAction(guid, actionHash)` — post a pre-hashed action to the ring.
    pub fn direct_action(&mut self, guid: u32, action_hash: u32) -> bool {
        self.bus.direct_action(guid, action_hash)
    }

    /// The `Ai.*` **order surface** (`Role`/`Anchor`/`Squad`/`Deploy`/`SetHaste`/`RemoveGoal`/…): post
    /// the order verb, hash-addressed, to the same 1024-ring the (data/Lua) brain consumes. This is the
    /// mechanism the engine owns for every order directive — there is no compiled per-verb body (AI code
    /// map §5/§8); the verb *is* the identity and the parameters are brain-consumed content.
    pub fn order(&mut self, guid: u32, verb: &str) -> bool {
        self.bus.direct_action(guid, goal_action_hash(verb))
    }

    /// `Ai.SetRelation(from, to, value)` — set the directed attitude, clamped `[-100,100]`.
    pub fn set_relation(&mut self, from: u32, to: u32, value: i32) {
        self.relations.set(from, to, value);
    }

    /// `Ai.GetRelation(from, to)` — the directed attitude (`0` if unset).
    pub fn get_relation(&self, from: u32, to: u32) -> i32 {
        self.relations.get(from, to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A verb whose kind is not read is refused; a goal for someone without an agent goes nowhere.
    #[test]
    fn a_goal_needs_a_known_verb_and_an_agent() {
        let mut ai = AiWorld::new();
        assert_eq!(ai.give_goal(0x1000, false, "Admire", 0, None, 4.5), None);
        assert_eq!(ai.give_goal(0x1000, false, "Attack", 0, None, 4.5), Some(0));
    }

    /// What a script orders right after the spawn, and that he is off, waits for the agent; the handles go on counting.
    #[test]
    fn orders_given_before_he_has_an_agent_are_kept() {
        let mut ai = AiWorld::new();
        assert_eq!([0, 1, 2].map(|_| ai.give_goal(7, true, "Idle", 0, None, 4.5)), [Some(1), Some(2), Some(3)]);
        assert!(ai.take_goal(7, true, 1) && !ai.take_goal(7, true, 1));
        ai.enable(7, true, true);
        ai.enable(7, true, false);
        let inputs = |_: u32| -> Result<AgentInputs, String> { Ok(AgentInputs { transform: None, anchor: None, seat: None, perception: None, carrier: 0, carrier_perception: None }) };
        let mut rng = mercs2_core::random::Lcg::game();
        let mut build = AgentBuild { rng: &mut rng, inputs: &inputs };
        ai.request_full_agent(7, AgentReadiness::NotReady, &mut build).unwrap();
        ai.enable(8, false, false);
        ai.retry_pending(|_| Ok(AgentReadiness::Ready), &mut build).unwrap();
        ai.request_full_agent(8, AgentReadiness::Ready, &mut build).unwrap();
        let mind = |ai: &AiWorld, guid| ai.agent(ai.state_record(guid).and_then(|r| r.agent).unwrap()).mind.clone();
        assert!(mind(&ai, 7).off && mind(&ai, 7).orders.first().is_some());
        assert!(!mind(&ai, 8).off, "one who does not think has nothing to keep");
        assert_eq!(ai.give_goal(7, true, "Idle", 0, None, 4.5), Some(4));
        ai.enable(7, true, true);
        assert!(!mind(&ai, 7).off);
    }

    /// A flag a script sets right after the spawn waits for the agent; the template's other flags stay.
    #[test]
    fn a_state_said_before_he_has_an_agent_is_kept() {
        let mut ai = AiWorld::new();
        assert!(ai.set_state(7, "NoGrenades", true) && !ai.set_state(7, "NoSuchFlag", true));
        let inputs = |_: u32| -> Result<AgentInputs, String> { Ok(AgentInputs { transform: None, anchor: None, seat: None, perception: None, carrier: 0, carrier_perception: None }) };
        let mut rng = mercs2_core::random::Lcg::game();
        ai.request_full_agent(7, AgentReadiness::Ready, &mut AgentBuild { rng: &mut rng, inputs: &inputs }).unwrap();
        let handle = ai.state_record(7).and_then(|r| r.agent).unwrap();
        let template = AiBehavior { no_crouch: true, ..AiBehavior::default() };
        assert_eq!(ai.behavior(handle, template), AiBehavior { no_crouch: true, no_grenades: true, ..AiBehavior::default() });
        ai.set_state(7, "NoGrenades", false);
        assert_eq!(ai.behavior(handle, template), template);
    }

    /// What is said of two people goes before what is said of their factions.
    #[test]
    fn a_feeling_is_the_persons_own_before_his_factions() {
        let mut ai = AiWorld::new();
        ai.seed_relations([(1, 2, -100.0), (2, 3, 50.0)].into_iter());
        assert_eq!(ai.feeling((10, 1), (20, 2)), -100);
        assert_eq!(ai.feeling((20, 2), (10, 1)), 0);
        assert_eq!(ai.feeling((10, 1), (11, 1)), 100, "one faction");
        ai.set_relation(1, 2, -34);
        ai.seed_relations([(1, 2, -100.0)].into_iter());
        assert_eq!(ai.feeling((10, 1), (20, 2)), -34, "what a script said stays");
        ai.set_relation(10, 20, 100);
        assert_eq!(ai.feeling((10, 1), (20, 2)), 100);
    }
}
