//! `mercs2_destruction` — how an object breaks: the message → state machine → shown nodes and commands pipeline.
//!
//! **Code map:** [`docs/reverse_engineer/state_machine_destruction_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/state_machine_destruction_code_map.md), with the
//! vehicle-side reading in [`docs/modernization/vehicle_model_spec.md`] §5.
//!
//! # What retail does
//!
//! ```text
//! a part's health crosses its threshold  →  {object, part, DamageMsg  0xC6507EE1}   FUN_00522490
//! the object is killed                   →  {object, part, DestroyMsg 0x1ED7AD78}   FUN_005234F0, 0x0052366A,
//!                                           once for every part that still had health
//!     → the queue 0x0123B040 (FUN_004D51E0)
//!     → the object's RuntimeModelState (0x00DF9310): the rule SetStateOnMsg left for (part, message)
//!     → FUN_004D4010: the old state's Exit script, the store, the new state's Enter script
//!     → Show / Hide / SetRootNode: the nodes drawn (draw gate, clause 3)
//!     +  the other commands, performed by the object's owner ([`Command`])
//! ```
//!
//! An exploding car is the machine's own doing: its `StartDestroyedState` shows the wreck, starts the fire, kills what
//! hangs on it, and starts the emitter `fx_Explosion_Huge`, whose template is the blast.
//!
//! # The split
//!
//! - **Parsing and the interpreter** — `mercs2_formats::orchestrator` ([`ModelState`]).
//! - **Components** — [`RuntimeModelState`] here; [`mercs2_core::Destructible`] holds the node-enable table the render
//!   side reads and the messages that moved the machine.
//! - **This crate** — hands a message to the object's machine and says what it asked for, in order.
//! - **The engine** — posts the messages and performs the commands: they spawn, link, kill and delete objects.

/// Live destruction control — Lua generation for poking a running game's destructibles over the
/// bridge. See the module for why it lives here.
pub mod live;

use mercs2_core::random::Lcg;
use mercs2_core::{Destructible, Entity, ModelRef, World};
use mercs2_formats::orchestrator::{HierNode, MachineCommand, ModelState, StateChange, StateMachine, TemplateStates};

/// `DamageMsg`: a part's health fell through its threshold.
pub const DAMAGE_MSG: u32 = 0xC650_7EE1;
/// `DestroyMsg`: a part, or the object it belongs to, died (`0x0052365F`).
pub const DESTROY_MSG: u32 = 0x1ED7_AD78;
/// The queue `0x0123B040` holds this many messages; a push past it is dropped (`FUN_004D51E0`).
pub const MESSAGE_CAPACITY: usize = 0x200;

/// Where a model's parsed state machine + HIER come from. Mirrors `mercs2_anim`'s `AnimAssets` seam:
/// the systems take a `&dyn` so the asset store can live in the engine without a leaf→leaf edge.
pub trait DestructionAssets {
    /// The destruction state machine for `model`, or `None` if the model has none (most props).
    fn machine(&self, model: u32) -> Option<&StateMachine>;
    /// The model's HIER node table — `SHOW`/`HIDE` walk its parent links to flip whole subtrees.
    fn hier(&self, model: u32) -> Option<&[HierNode]>;
}

/// An object's machine (`0x00DF9310`). The port makes it when the first message reaches the object; until then the object
/// draws its model's `InitState` table, which is what a fresh machine gives.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeModelState(pub ModelState);

/// A command of a state's script, its arguments named as the exe's handler reads them. Hashes are names: an effect or a
/// template is looked up by its name's hash (`FUN_00672F60`).
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// `StartEmitter` (`0x004D28C0`): the template `effect` is spawned at the node `node` and linked to it. A blast is one.
    StartEmitter { effect: u32, node: u32 },
    /// `StopEmitter` (`0x004D2AD0`): what `StartEmitter` left there goes.
    StopEmitter { effect: u32, node: u32 },
    /// `CreateObject` (`0x004D2E20`).
    CreateObject(Piece),
    /// `Kill` (`0x004D4900`): not 0, the object goes to the kill queue; 0, to the delete queue.
    Kill { destroy: bool },
    /// `KillObjectsLinkedToHP` (`0x004D4C40`): every object linked at the hardpoint goes to the kill queue.
    KillLinked { hardpoint: u32 },
    /// `0x82794606` (`0x004D4D20`): every link row whose `+4` word is `link` is cut and its object deleted; each object
    /// deleted becomes the word the rows after it are matched against (`0x4D4DB3`).
    DeleteLinked { link: u32 },
    /// `0x28B83DF1` (`0x004D33E0`): the first link row whose `+4` word is `link` joins the list the next command works on.
    CollectLinked { link: u32 },
    /// `0x780EC3C8` (`0x004D3820`): every part of the listed objects loses this share of its full health; the list is empty
    /// after.
    DamageCollected { share: f32 },
    /// `0x6FDAC686` (`0x004D3310`): the link rows whose `+4` word is `link` are cut; the objects go on alone.
    Unlink { link: u32 },
    /// Any other command, as the script gave it.
    Other { command: u32, args: Vec<u32> },
}

/// What `CreateObject` pushes, `p0` first (`0x004D2E30`..`0x004D2E7A`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    /// `p0`, not 0: the spawn record's bit 0 (`0x004D2FB6`).
    pub flag: bool,
    /// `p1`: the node the piece appears at; `p4`'s place when 0 (`0x004D2EC5`).
    pub at: u32,
    /// `p2`: the template's name (`0x004D2E9B`); the object's `OSMParameter` row named `p4`, else `p2`, replaces it by its
    /// value (`0x004D2E7E`, `0x004D2E8F`).
    pub template: u32,
    /// `p3`: the state the piece's own machine enters at `node`.
    pub state: u32,
    /// `p4`: the node of the object's model the piece is made of.
    pub node: u32,
}

/// What the command `0xBD3403A0` queues (`0x004D49E0`, queued by `0x004D5460`): 16 bytes of the 24-byte queue
/// record; its `+0x10` and `+0x14` words are zero.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QueuedRecord {
    /// `+0`: a draw of the game's random state spread between the command's third and fourth popped words, read as floats.
    pub value: f32,
    /// `+4`: the object the command runs for (the handler's second argument).
    pub guid: u32,
    /// `+8`: the command's first popped word.
    pub first: u32,
    /// `+0xC`: the command's second popped word.
    pub second: u32,
}

/// `0x004D49E0(ctx, guid)`, the handler the table `FUN_004D0980` holds under the key `0xBD3403A0`: the four words
/// the command pops, `popped[0]` first (the interpreter's stack top), one draw of the game's random state `rng`
/// (`[0xDFCBAC]`, two steps: [`Lcg::next_unit`]) and the record it hands to `0x004D5460`, which links it at the tail
/// of the list `[0x16CF2EC]`/`[0x16CF2F0]`: `value = (p4 − p3)·t + p3` with `p3 = popped[2]` and `p4 = popped[3]`
/// read as floats. The list is not ported, so this logs `[unported] 0x004D5460` and returns the record.
pub fn queued_record(rng: &mut Lcg, popped: [u32; 4], guid: u32) -> QueuedRecord {
    let [first, second, p3, p4] = popped;
    let (p3, p4) = (f32::from_bits(p3), f32::from_bits(p4));
    let t = rng.next_unit();
    println!("[unported] 0x004D5460 the record queue [0x016CF2EC]: command 0xBD3403A0's record for object 0x{guid:08X} is not queued");
    QueuedRecord { value: (p4 - p3) * t + p3, guid, first, second }
}

/// What `0x004D34D0` finds for one entry of the collected list: the object's word (`iVar8` at `0x004D35D5`, the word the
/// queue record's `+0` holds), the raw word at the object's `+0x588` and its part rows (12 bytes each from `object + 0`, the
/// node hash first; `0x004D3773`, `0x004D37E1`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectParts {
    /// The word the object is known by in the message queue record.
    pub object: u32,
    /// The raw word at `+0x588`, unmasked: the exe uses `& 0x7F` of it as the row count (`0x004D3773`, `0x004D37DE`).
    pub count_word: u32,
    /// The part rows in order, three words each; as many as the caller can read (the exe reads rows `0..count`, and for a count
    /// past `rows.len()` the port stops at the last row it was given).
    pub rows: Vec<[u32; 3]>,
}

/// One 12-byte record `0x004D51E0` puts on the message queue `0x0123B040` from the stack the handler built: `+0` the
/// object's word, `+4` the part's node (`[esp+0x20]`, `0x004D37C0`), `+8` the popped word (`[esp+0x24]`, `0x004D37C4`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartMessage {
    /// `+0`.
    pub object: u32,
    /// `+4`.
    pub node: u32,
    /// `+8`.
    pub word: u32,
}

/// `0x004D34D0(ctx, guid)`, the handler the table `FUN_004D0980` holds under the key `0x03E481C0`: `word` is the word the
/// command pops (`0x004D34DF`..`0x004D34E6`), `collected` the list `[0x01175CE4]` count / `0x00ED2260` array. For each
/// listed entry in order `find` answers what the exe's walk of the owner's link rows and the object set `0x017BEFD0` gives
/// (`None`: no row, no object, or no object word: the entry is skipped, `0x004D360A`, `0x004D3763`, `0x004D376D`); for each of
/// the object's part nodes in row order one [`PartMessage`] is queued (`0x004D37C8`). The list is empty on every exit
/// (`0x004D34FC`, `0x004D3803`). The queue itself is `GameplaySystems::post_part_message`'s: the caller posts the returned
/// messages in order.
pub fn message_collected(collected: &mut Vec<u32>, word: u32, mut find: impl FnMut(u32) -> Option<ObjectParts>) -> Vec<PartMessage> {
    let mut out = Vec::new();
    for entry in collected.drain(..) {
        let Some(found) = find(entry) else { continue };
        let count = (found.count_word & 0x7F) as usize; // `test [eax+0x588],0x7F` 0x4D3773; `and edx,0x7F` 0x4D37DE
        out.extend(found.rows.iter().take(count).map(|row| PartMessage { object: found.object, node: row[0], word }));
    }
    out
}

/// `0x15C02DA4`: the node of a `CreateObject` that makes nothing when the model has no place for it (`0x004D2EDB`).
pub const NO_PIECE_NODE: u32 = 0x15C0_2DA4;

impl Command {
    fn new((command, args): MachineCommand) -> Command {
        let name = mercs2_formats::hash::pandemic_hash_m2;
        match (command, &args[..]) {
            (c, &[effect, node]) if c == name("startemitter") => Command::StartEmitter { effect, node },
            (c, &[effect, node]) if c == name("stopemitter") => Command::StopEmitter { effect, node },
            (c, &[flag, at, template, state, node]) if c == name("createobject") => Command::CreateObject(Piece { flag: flag != 0, at, template, state, node }),
            (c, &[arg]) if c == name("kill") => Command::Kill { destroy: arg != 0 },
            (c, &[hardpoint]) if c == name("killobjectslinkedtohp") => Command::KillLinked { hardpoint },
            (0x8279_4606, &[link]) => Command::DeleteLinked { link },
            (0x28B8_3DF1, &[link]) => Command::CollectLinked { link },
            (0x780E_C3C8, &[share]) => Command::DamageCollected { share: f32::from_bits(share) },
            (0x6FDA_C686, &[link]) => Command::Unlink { link },
            _ => Command::Other { command, args },
        }
    }
}

/// What a message did to an object's machine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Moved {
    /// The nodes whose enable changed: `(node index, drawn now)`. Only these are the machine's to switch: the lamps and
    /// other parts the vehicle code switches keep their own state.
    pub nodes: Vec<(usize, bool)>,
    /// What the scripts asked for, in order.
    pub commands: Vec<Command>,
    /// The state changes the message made, in order: `(node, state)`, each one `OnStateChange(guid, node, state)` of the
    /// object's script (`0x004D4010`, call `0x4D41BA`).
    pub state_changes: Vec<StateChange>,
}

/// Hand `entity` the message `message` for its part `node`. `None`: nothing moved, because the entity has no model, its
/// model no machine, or the machine no rule for this message. An error: a machine whose `SetState`s never end.
pub fn deliver(world: &mut World, assets: &dyn DestructionAssets, entity: Entity, node: u32, message: u32) -> Result<Option<Moved>, String> {
    let Some(model) = world.get::<&ModelRef>(entity).ok().map(|m| m.model) else { return Ok(None) };
    let (Some(sm), Some(hier)) = (assets.machine(model), assets.hier(model)) else { return Ok(None) };
    let template = TemplateStates::new();
    let name = |e: String| format!("entity {entity:?} model 0x{model:08X}: {e}");
    let held = world.get::<&RuntimeModelState>(entity).ok().map(|s| s.0.clone());
    let mut state = match held {
        Some(s) => s,
        None => ModelState::activate(sm, hier, &template).map_err(name)?.0,
    };
    let (states, before) = (state.states.clone(), state.node_enable(sm, hier).map_err(name)?);
    let (commands, state_changes) = state.message(sm, hier, &template, node, message).map_err(name)?;
    if states == state.states && commands.is_empty() {
        return Ok(None);
    }
    let after = state.node_enable(sm, hier).map_err(name)?;
    let nodes = changed(&before, &after);
    let mut d = world.get::<&Destructible>(entity).map(|d| (*d).clone()).unwrap_or_default();
    d.deliver(message);
    if d.node_enable.len() == after.len() {
        for &(i, on) in &nodes {
            d.node_enable[i] = on;
        }
    } else {
        d.node_enable = after;
    }
    world.insert(entity, (RuntimeModelState(state), d)).map_err(|_| name("the entity is gone".to_string()))?;
    Ok(Some(Moved { nodes, commands: commands.into_iter().map(Command::new).collect(), state_changes }))
}

fn changed(before: &[bool], after: &[bool]) -> Vec<(usize, bool)> {
    before.iter().zip(after).enumerate().filter(|(_, (b, a))| b != a).map(|(i, (_, a))| (i, *a)).collect()
}

/// The machine of a piece made of `node` of `model` in `state` ([`Piece`]) and its node-enable table. `None` for a model
/// without a machine.
pub fn piece_state(assets: &dyn DestructionAssets, model: u32, node: u32, state: u32) -> Result<Option<(RuntimeModelState, Vec<bool>)>, String> {
    let (Some(sm), Some(hier)) = (assets.machine(model), assets.hier(model)) else { return Ok(None) };
    let (state, _) = ModelState::piece(sm, hier, node, state).map_err(|e| format!("a piece of model 0x{model:08X}: {e}"))?;
    let table = state.node_enable(sm, hier)?;
    Ok(Some((RuntimeModelState(state), table)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_formats::orchestrator::{StateDef, SwitchNodeDef, CMD_SET_ROOT_NODE, STATE_INIT, STATE_PRISTINE, STATE_WRECK};

    const HULL: u32 = 0x765C_D254;
    const BODY: u32 = 0x255E_AB53;
    const WRECK: u32 = 0x75F1_F74D;
    const DOOR: u32 = 0x166F_A74C;
    const DOOR_PANEL: u32 = 0x5F77_0AC5;
    const DAMAGED: u32 = 0x1D55_75A1;
    const DESTROYED: u32 = 0x7687_DF41;
    const DETACHED: u32 = 0xA530_B827;
    const OFF: u32 = 0xCE60_3754;
    const FIRE: u32 = 0xC666_6A25;
    const BLAST: u32 = 0x09EC_0A9B;
    const DEBRIS: u32 = 0x6A5C_2678;
    const BLAST_NODE: u32 = 0x70B6_D66B;

    struct Car(StateMachine, Vec<HierNode>);
    impl DestructionAssets for Car {
        fn machine(&self, m: u32) -> Option<&StateMachine> {
            (m == 7).then_some(&self.0)
        }
        fn hier(&self, _m: u32) -> Option<&[HierNode]> {
            Some(&self.1)
        }
    }

    fn cmd(name: &str, args: &[u32]) -> Vec<u32> {
        raw(mercs2_formats::hash::pandemic_hash_m2(name), args)
    }
    fn raw(command: u32, args: &[u32]) -> Vec<u32> {
        args.iter().flat_map(|&a| [1, a]).chain([2, command]).collect()
    }
    fn state(name_hash: u32, enter: &[Vec<u32>], exit: &[Vec<u32>]) -> StateDef {
        let script = |s: &[Vec<u32>]| if s.is_empty() { vec![] } else { s.concat().into_iter().chain([3]).collect() };
        StateDef { name_hash, enter: script(enter), exit: script(exit) }
    }

    /// The hull and one door of `oc_veh_truck_ext`, their scripts as shipped (`sm_dump 0x0E9502CF --all`), shortened to the
    /// commands that differ in kind.
    fn car() -> Car {
        let hull = SwitchNodeDef {
            name_hash: HULL,
            states: vec![
                state(STATE_INIT, &[cmd("setstate", &[STATE_PRISTINE, HULL])], &[]),
                state(
                    STATE_PRISTINE,
                    &[
                        cmd("show", &[BODY]),
                        cmd("setstateonmsg", &[DAMAGED, DAMAGE_MSG, HULL]),
                        cmd("setstateonmsg", &[STATE_WRECK, DESTROY_MSG, HULL]),
                    ],
                    &[cmd("hide", &[BODY])],
                ),
                state(
                    DAMAGED,
                    &[cmd("show", &[BODY]), cmd("setstateonmsg", &[0, DAMAGE_MSG, HULL]), cmd("startemitter", &[FIRE, BODY])],
                    &[cmd("hide", &[BODY]), cmd("stopemitter", &[FIRE, BODY])],
                ),
                state(
                    STATE_WRECK,
                    &[
                        cmd("setstateonmsg", &[0, DESTROY_MSG, HULL]),
                        cmd("show", &[WRECK]),
                        raw(0x28B8_3DF1, &[0x4E2D_1534]),
                        raw(0x780E_C3C8, &[1.0f32.to_bits()]),
                        cmd("kill", &[0x5940_9867]),
                        cmd("setstate", &[DESTROYED, HULL]),
                        cmd("startemitter", &[BLAST, BLAST_NODE]),
                    ],
                    &[cmd("hide", &[WRECK])],
                ),
                state(DESTROYED, &[cmd("show", &[WRECK])], &[cmd("hide", &[WRECK])]),
            ],
        };
        let door = SwitchNodeDef {
            name_hash: DOOR,
            states: vec![
                state(STATE_INIT, &[cmd("setstate", &[STATE_PRISTINE, DOOR])], &[]),
                state(STATE_PRISTINE, &[cmd("show", &[DOOR_PANEL]), cmd("setstateonmsg", &[OFF, DESTROY_MSG, DOOR])], &[cmd("hide", &[DOOR_PANEL])]),
                state(OFF, &[cmd("createobject", &[1, DOOR_PANEL, DEBRIS, DETACHED, DOOR])], &[]),
                state(DETACHED, &[raw(CMD_SET_ROOT_NODE, &[DOOR]), cmd("show", &[DOOR_PANEL])], &[]),
            ],
        };
        let node = |index, hash, parent| HierNode { index, hash, parent, local: [0.0; 16], bbox_min: [0.0; 3], bbox_max: [0.0; 3] };
        Car(
            StateMachine { switch_slots: vec![BODY, WRECK, DOOR_PANEL], nodes: vec![hull, door] },
            vec![node(0, 1, None), node(1, HULL, Some(0)), node(2, WRECK, Some(1)), node(3, BODY, Some(1)), node(4, DOOR, Some(0)), node(5, DOOR_PANEL, Some(4))],
        )
    }

    fn spawn(world: &mut World) -> Entity {
        world.spawn((ModelRef { model: 7 }, Destructible::default()))
    }

    /// The wreck is shown for the body, and the blast, which the script starts after it has left the state, comes out with
    /// everything else the state asked for, in the script's order.
    #[test]
    fn a_destroyed_car_shows_its_wreck_and_asks_for_its_blast() {
        let (car, mut w) = (car(), World::new());
        let e = spawn(&mut w);
        let moved = deliver(&mut w, &car, e, HULL, DESTROY_MSG).unwrap().unwrap();
        assert_eq!(moved.nodes, [(2, true), (3, false)]);
        assert_eq!(
            moved.commands,
            [
                Command::CollectLinked { link: 0x4E2D_1534 },
                Command::DamageCollected { share: 1.0 },
                Command::Kill { destroy: true },
                Command::StartEmitter { effect: BLAST, node: BLAST_NODE },
            ]
        );
        let d = w.get::<&Destructible>(e).unwrap();
        assert!(d.draws(2) && !d.draws(3) && d.draws(5), "the wreck, not the body; the door is its own switch node");
    }

    /// `0x004D4010` tells the object's script after the new state's Enter has run, so a `SetState` inside that Enter is
    /// told first (call `0x4D41BA`, after the Enter script's `0x4D40E0`): the wreck state sets `Destroyed` before its own
    /// change is reported. A message that moves nothing reports nothing.
    #[test]
    fn each_state_change_is_reported_after_its_enter_ran() {
        let (car, mut w) = (car(), World::new());
        let e = spawn(&mut w);
        let dead = deliver(&mut w, &car, e, HULL, DESTROY_MSG).unwrap().unwrap();
        assert_eq!(dead.state_changes, [(HULL, DESTROYED), (HULL, STATE_WRECK)]);
        assert_eq!(deliver(&mut w, &car, e, HULL, DESTROY_MSG).unwrap(), None);
        let door = deliver(&mut w, &car, e, DOOR, DESTROY_MSG).unwrap().unwrap();
        assert_eq!(door.state_changes, [(DOOR, OFF)]);
    }

    /// A rule outlives the state that set it: the burning state has none for `DestroyMsg`, the pristine one's still holds.
    #[test]
    fn a_car_that_burns_first_still_explodes() {
        let (car, mut w) = (car(), World::new());
        let e = spawn(&mut w);
        let burning = deliver(&mut w, &car, e, HULL, DAMAGE_MSG).unwrap().unwrap();
        assert_eq!(burning.commands, [Command::StartEmitter { effect: FIRE, node: BODY }]);
        assert!(burning.nodes.is_empty(), "the body is hidden by the exit and shown by the enter");
        assert_eq!(deliver(&mut w, &car, e, HULL, DAMAGE_MSG).unwrap(), None, "its rule was taken away");
        let dead = deliver(&mut w, &car, e, HULL, DESTROY_MSG).unwrap().unwrap();
        assert_eq!(dead.commands.first(), Some(&Command::StopEmitter { effect: FIRE, node: BODY }));
        assert_eq!(dead.commands.last(), Some(&Command::StartEmitter { effect: BLAST, node: BLAST_NODE }));
        assert_eq!(deliver(&mut w, &car, e, HULL, DESTROY_MSG).unwrap(), None, "it dies once");
    }

    /// `CreateObject`'s third argument is the template and its fifth the node (`0x004D2E4C`, `0x004D2E37`); the piece's own
    /// machine shows that node's subtree and nothing else.
    #[test]
    fn a_door_comes_off_as_a_piece_of_the_cars_model() {
        let (car, mut w) = (car(), World::new());
        let e = spawn(&mut w);
        let moved = deliver(&mut w, &car, e, DOOR, DESTROY_MSG).unwrap().unwrap();
        let piece = Piece { flag: true, at: DOOR_PANEL, template: DEBRIS, state: DETACHED, node: DOOR };
        assert_eq!(moved.commands, [Command::CreateObject(piece)]);
        assert_eq!(moved.nodes, [(5, false)]);
        let (state, table) = piece_state(&car, 7, piece.node, piece.state).unwrap().unwrap();
        assert_eq!(table, [false, false, false, false, true, true]);
        assert_eq!(state.0.root, Some(4));
    }

    /// What the vehicle code switched (a lamp) is not touched by a machine that did not move it.
    #[test]
    fn a_switched_node_keeps_its_state() {
        let (car, mut w) = (car(), World::new());
        let e = spawn(&mut w);
        w.get::<&mut Destructible>(e).unwrap().node_enable = vec![true, true, false, true, false, true];
        deliver(&mut w, &car, e, HULL, DESTROY_MSG).unwrap();
        assert_eq!(w.get::<&Destructible>(e).unwrap().node_enable, [true, true, true, false, false, true]);
    }

    /// The clause 3 of the draw gate: an ungoverned node (-1) always draws, and so does everything while
    /// the machine has not run.
    #[test]
    fn draw_gate_defaults_to_visible() {
        let mut d = Destructible::default();
        assert!(d.draws(-1));
        assert!(d.draws(5), "empty table = machine has not run = draw");
        d.node_enable = vec![true, false, true];
        assert!(d.draws(0));
        assert!(!d.draws(1), "a HIDDEN node must not draw");
        assert!(d.draws(99), "out of range falls back to visible, never panics");
    }

    /// A model without a machine, a message nothing waits for and a part the machine does not have move nothing.
    #[test]
    fn nothing_moves_without_a_rule() {
        let (car, mut w) = (car(), World::new());
        let plain = w.spawn((ModelRef { model: 8 }, Destructible::default()));
        assert_eq!(deliver(&mut w, &car, plain, HULL, DESTROY_MSG).unwrap(), None);
        let e = spawn(&mut w);
        assert_eq!(deliver(&mut w, &car, e, HULL, 0x1234_5678).unwrap(), None);
        assert_eq!(deliver(&mut w, &car, e, 0xC851_B695, DESTROY_MSG).unwrap(), None);
    }
}
