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
//! - [`perception::update_perception`] — the per-entity perception-record maintenance, §2.4;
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
//! | [`perception`] | [`update_perception`] — recomputes every [`PerceptionRecord`] from observer positions, sight range and the relation matrix. Records are derived and reset each pass. |
//! | [`nav`] | the agent route: [`nav::Route`] / [`nav::RouteNode`] and the authored-path builder [`nav::append_path`] (`FUN_0057D280`). |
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
pub mod bus;
pub mod components;
pub mod nav;
pub mod perception;
pub mod planner;
pub mod relation;
pub mod state_record;

pub use agent::{Agent, AgentInputs, AnchorRecord, RiderSeat, SeatController};
pub use state_record::{AgentBuild, AgentHandle, AgentReadiness, StateRecord};
pub use bus::{goal_action_hash, AiAction, AiActionBus, RING_CAP};
pub use components::{
    AiBehavior, AiFaction, AiSkill, Perception, PerceptionRecord, Squad, Stimulus, Target,
};
pub use perception::update_perception;
pub use relation::{RelationMatrix, RELATION_MAX, RELATION_MIN};

use mercs2_core::World;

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
}

impl AiWorld {
    pub fn new() -> Self {
        AiWorld::default()
    }

    /// `Ai.Goal(guid, goal)` — hash the goal verb and post it to the action ring (`DirectAction`).
    /// Returns whether the ring accepted it (false = the 1024-slot budget was full). The goal string
    /// is authored content; here we address it by hash exactly as the engine does.
    pub fn goal(&mut self, guid: u32, goal: &str) -> bool {
        self.bus.direct_action(guid, goal_action_hash(goal))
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

    /// Per-fixed-step AI update: recompute every entity's perception record from the world + relations
    /// (§2.4). Idle when no AI entities carry perception components. The action ring is drained by the
    /// (data/Lua) brain consumer, not here.
    pub fn tick(&mut self, world: &mut World) {
        update_perception(world, &self.relations);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `Ai.*` surface roundtrips through `AiWorld`: a goal posts to the ring; a relation set/gets.
    #[test]
    fn aiworld_goal_posts_and_relation_roundtrips() {
        let mut ai = AiWorld::new();
        assert!(ai.goal(0x1000, "Attack"));
        assert_eq!(ai.bus.len(), 1);
        assert_eq!(ai.bus.drain()[0].hash, goal_action_hash("attack"));

        ai.set_relation(1, 2, -100);
        assert_eq!(ai.get_relation(1, 2), -100);
        assert_eq!(ai.get_relation(2, 1), 0);
    }

    /// `AiWorld::tick` runs the perception update: a hostile observer becomes visible in the target's
    /// record — proving the world-global mechanism drives the per-entity records end to end.
    #[test]
    fn tick_updates_perception_records() {
        use mercs2_core::glam::Vec3;
        use mercs2_core::{Transform, World};

        let mut world = World::new();
        world.spawn((Perception::default(), Transform::from_translation(Vec3::ZERO), AiFaction(1)));
        let t = world.spawn((
            PerceptionRecord::default(),
            Target::default(),
            Stimulus::default(),
            Transform::from_translation(Vec3::new(40.0, 0.0, 0.0)),
            AiFaction(2),
        ));

        let mut ai = AiWorld::new();
        ai.set_relation(1, 2, -80);
        ai.tick(&mut world);
        assert_eq!(world.get::<&PerceptionRecord>(t).unwrap().hostile_aware, 1);
    }
}
