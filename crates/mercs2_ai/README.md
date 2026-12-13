# mercs2_ai

The AI of the Mercenaries 2 reimplementation: what an agent senses, what he wants, what he plans and what he does.

## What it is

The exe's AI is compiled code. Once per AI update each agent thinks (`0x572780`): he looks at the people around him, the
worst enemy gives him a goal, a planner searches a table of 58 actions for the cheapest row that reaches the goal, and he
runs that row step by step. Lua only gives orders, which weigh against his own goals.

`AiWorld` holds the agents, the relations and the message ring. `mercs2_engine` re-exports this crate as
`mercs2_engine::ai`; its `minds` module tells each mind about the world and carries its commands to the body and the weapon,
the same way the player's pad does.

## Modules

| Module | Owns | Source |
| --- | --- | --- |
| `actions` | `ACTIONS`: the 58 actions with needs, effects and cost | the records at `0x017A88E8` |
| `planner` | `plan_for`: the START state, the GOAL state, the search | `0x581100`, `0x574C40`, `0x6A48E0` |
| `mind` | `Mind`: senses, goal stack (4), the scripts' orders (16), replan, the runner of the current action | `0x572780`, `0x571E70`, `0x581D60` |
| `fight` | `Aim`: aim, trigger, bursts and the new magazine; `WeaponHint` | `0x5627B0`, `0x587BC0` |
| `place` | `Place`: where and how a fighter stands: upright, on one knee, lying, the step aside | `0x561490`, `0xD17BF8` |
| `relation` | `RelationMatrix`: how one feels about another, -100 to 100 | `0x5880D0` |
| `agent`, `state_record` | the agent object and the manager's records of it | `FUN_822D8580`, `0x58F090` |
| `nav`, `avoidance` | routes, the follower, the steer, the avoidance | `docs/reverse_engineer/ai_runtime` |
| `bus` | `AiActionBus`: the 1024-slot message ring `0x423D10` | `ai_code_map.md` §2.2 |
| `components` | the `Ai*` reflection components and their hashes | `ai_code_map.md` §3, §4 |

## Usage

```rust
use mercs2_ai::mind::relation_flags;
use mercs2_ai::planner::{goal_state, kind, plan_for, StartFacts};
use mercs2_ai::AiWorld;

// Someone crouched who is to set off an alarm stands up first.
let crouched = StartFacts { stance: 1, ..StartFacts::default() };
let goal = goal_state(kind::ALARM, true).unwrap();
let plan = plan_for(kind::ALARM, &goal, &crouched, false, false, &[]).unwrap();
assert_eq!(plan.iter().map(|a| a.name).collect::<Vec<_>>(), ["HumanStand", "humanTriggerAlarm"]);

// Two people whose factions hate each other, and what that allows.
let mut ai = AiWorld::new();
ai.set_relation(1, 2, -100);
assert_eq!(ai.feeling((0x10, 1), (0x20, 2)), -100);
assert_ne!(relation_flags(-100.0) & mercs2_ai::mind::MAY_ATTACK, 0);
```

## Notes

* An enemy is whoever is liked less than -33. That is data (a table each agent points at), not a comparison in the code.
* `Ai.Goal` answers the order's handle, counted from 1; `Ai.RemoveGoal` with handle 0 takes all of them back.
* An action whose body is not ported is planned for and then stood through; the engine logs it once (`[mind]`).
* A mind asks its questions of the world through `mind::MindWorld`: free ways, random numbers, what is not ported.
* The ring drops posts over its 1024 slots, it does not wrap; `AiActionBus::dropped()` counts them.
* `AiBehavior::set_state(name, on)` is case-insensitive and returns `false` for a name it does not know.
