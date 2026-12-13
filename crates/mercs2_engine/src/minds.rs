//! The minds of the soldiers in the world: what [`crate::ai::mind::Mind`] is told of it each step, and what its orders do to
//! a person's body and weapon. The orders go where the player's pad sends his: the body through
//! [`crate::locomotion::BodyOrders`] into the character step, the trigger through [`crate::combat::firing`].
//!
//! The exe thinks for its agents at `0x58E9C0`, in the AI update the frame runs at `0x4C978B`, right after the sweep of the
//! agents' records (`0x58D6F0`); the frame's weapon pass comes later, so a shot leaves in the step its trigger goes down.
//! It thinks for as many agents a frame as fit in 4 ms (`0xD17A88`); here every agent thinks every step.

use std::cell::RefCell;
use std::collections::BTreeSet;

use mercs2_core::glam::Vec3;
use mercs2_core::{Entity, GuidMap, PhysicsQuery, Transform, World};

use crate::ai::fight::WeaponFacts;
use crate::ai::mind::{Command, Own, Person};
use crate::ai::planner::StartFacts;
use crate::combat::components::{RuntimeInventory, RuntimeWeapon};
use crate::combat::firing;
use crate::game_world::{HardpointLookup, StreamingWorld};
use crate::locomotion::BodyOrders;
use crate::player::{LocomotionInput, Stance};
use mercs2_physics::hkp::character::HumanPhysicsActor;

/// The eyes' height over the feet (`0xBEAE28`, added to the place of the agent at `0x562C7C`).
const EYES: f32 = 1.3;
/// The hard point of someone's model that is looked at and aimed at (`Perception` `HardPoint` of every human template
/// read), and its height over the feet of one whose model has none yet (the original's aim at the standing hero:
/// 1.66 over ground at 0.06, scene `ai/soldier_fights`).
const AIM_POINT: u32 = 0x705C_4508;
const AIM_HEIGHT: f32 = 1.6;
/// `Perception` and `Stimulus` of "VZ Soldier": what someone without a record of his own sees and shows. INFERRED.
const PLAIN_EYES: [f32; 3] = [1.0, 1.0, 180.0];
const PLAIN_SIGHT: [f32; 2] = [90.0, 2.5];

/// Someone on his feet, as the minds see him.
struct Body {
    guid: u32,
    entity: Entity,
    pos: Vec3,
    /// [`AIM_POINT`] in the world.
    point: Vec3,
    facing: Vec3,
    faction: u32,
    sight: [f32; 2],
    dead: bool,
    seated: bool,
}

/// One think of every agent. Answers their orders, by guid.
pub fn think(
    world: &World,
    guids: &RefCell<GuidMap>,
    stream: &mut StreamingWorld,
    ai: &mut crate::ai::AiWorld,
    solid: &dyn PhysicsQuery,
    dt: f32,
    reported: &mut BTreeSet<u32>,
) -> Vec<(u32, Vec<Command>)> {
    if ai.agent_list.is_empty() {
        return Vec::new();
    }
    let mut bodies: Vec<Body> = {
        let guids = guids.borrow();
        world
            .query::<(Entity, &HumanPhysicsActor, &Transform, &mercs2_core::Health)>()
            .iter()
            .filter_map(|(entity, actor, t, health)| {
                let guid = guids.key_of(entity)?;
                let facing = t.rotation * Vec3::Z;
                Some(Body {
                    guid,
                    entity,
                    pos: t.translation,
                    point: t.translation + Vec3::Y * AIM_HEIGHT,
                    facing: Vec3::new(facing.x, 0.0, facing.z).normalize_or_zero(),
                    faction: stream.faction_of(guid),
                    sight: stream.stimulus(guid).unwrap_or(PLAIN_SIGHT),
                    dead: health.cur <= 0.0,
                    seated: actor.seated,
                })
            })
            .collect()
    };
    for b in &mut bodies {
        match stream.instance_hardpoint(HardpointLookup::FindTransforms, b.guid, AIM_POINT) {
            Ok(Some(m)) => b.point = Vec3::new(m[12], m[13], m[14]),
            Ok(None) => {}
            Err(e) => {
                if reported.insert(AIM_POINT) {
                    println!("[mind] the aim point of 0x{:08X} is taken {AIM_HEIGHT} m over the feet: {e}", b.guid);
                }
            }
        }
    }
    let stream: &StreamingWorld = stream;
    let mut orders = Vec::new();
    for handle in ai.agent_list.clone() {
        let guid = ai.agent(handle).guid;
        let Some(me) = bodies.iter().find(|b| b.guid == guid) else { continue };
        if me.dead {
            continue;
        }
        let ordered = ai.agent(handle).mind.goal().map_or(0, |g| g.target);
        let eyes = me.pos + Vec3::Y * EYES;
        let [vision, hearing, view] = stream.perception(guid).unwrap_or(PLAIN_EYES);
        let people: Vec<Person> = bodies
            .iter()
            .filter(|b| b.guid != guid)
            .map(|b| {
                let relation = ai.feeling((guid, me.faction), (b.guid, b.faction)) as f32;
                // only who is disliked or to be attacked is looked for: nothing in the port asks about the others yet
                let way = b.point - eyes;
                let near = way.length_squared() < (b.sight[0] * vision * 1.5).powi(2);
                let matters = relation < 0.0 || ordered == b.guid;
                let in_view = matters && near && !b.dead && solid.raycast(eyes, way.normalize_or_zero(), way.length()).is_none();
                Person { guid: b.guid, pos: b.point, velocity: Vec3::ZERO, relation, visibility: b.sight[0], audibility: b.sight[1], in_view, dead: b.dead }
            })
            .collect();
        let weapon = weapon_of(world, guids, stream, me.entity);
        let agent = ai.agent_mut(handle);
        let posture = world.get::<&mercs2_core::HumanState>(me.entity).map(|s| s.stance).unwrap_or(0);
        let own = Own {
            guid,
            pos: me.pos,
            eyes,
            facing: me.facing,
            vision,
            hearing,
            view_cos: (view * 0.5).to_radians().cos(),
            start: StartFacts {
                kind: agent.kind(),
                stance: i8::from(posture == crate::combat::reload::STANCE_CROUCHED),
                in_vehicle: agent.vehicle != 0,
                weapon_ready: weapon.is_some(),
                ..StartFacts::default()
            },
            seat_link: me.seated,
            weapon,
        };
        let commands = agent.mind.think(&own, &people, dt, &mut |what, address| {
            if reported.insert(address) {
                println!("[mind] {what} (0x{address:X}) is not ported (first met by 0x{guid:08X}): he stands through it");
            }
        });
        let doing = agent.mind.action().map_or("nothing", |a| a.name);
        if agent.doing != doing {
            println!("[mind] 0x{guid:08X}: {} -> {doing}, against 0x{:08X}", agent.doing, agent.mind.target().unwrap_or(0));
            agent.doing = doing;
        }
        if !commands.is_empty() {
            orders.push((guid, commands));
        }
    }
    orders
}

/// The primary weapon in someone's hands, with the AI's hint for it; none without a hint (the AI does not use it).
fn weapon_of(world: &World, guids: &RefCell<GuidMap>, stream: &StreamingWorld, owner: Entity) -> Option<WeaponFacts> {
    let weapon = world.get::<&RuntimeInventory>(owner).ok()?.equipped_primary?;
    let held = world.get::<&RuntimeWeapon>(weapon).ok()?.flags & 0x10 != 0;
    let guid = guids.borrow().key_of(weapon)?;
    Some(WeaponFacts { guid, hint: stream.weapon_hint(guid)?, held })
}

/// What the orders do to the bodies: kinds 1 to 3 of `0x426D90`.
pub fn order_bodies(world: &mut World, guids: &RefCell<GuidMap>, orders: &[(u32, Vec<Command>)]) -> Result<(), String> {
    for (guid, commands) in orders {
        let Some(e) = guids.borrow().entity_of(*guid) else { continue };
        let mut body = world.get::<&BodyOrders>(e).map(|b| b.0).unwrap_or_default();
        for c in commands {
            match *c {
                Command::Move(to) => body.move_dir = to,
                Command::Look(to) => body.aim = to,
                Command::Hold(mode) => body.stance = Some(if mode == 2 { Stance::Aim } else { Stance::Neutral }),
                _ => {}
            }
        }
        world.insert_one(e, BodyOrders(LocomotionInput { ..body })).map_err(|err| format!("the mind's orders for 0x{guid:08X}: {err}"))?;
    }
    Ok(())
}

/// What the orders do to the weapons, through the fire path the player's mapper calls.
pub fn order_weapons(weapons: &mut dyn crate::onfoot::MapperWeapons, orders: &[(u32, Vec<Command>)]) -> Result<(), String> {
    for c in orders.iter().flat_map(|(_, c)| c) {
        match *c {
            Command::AimAt { weapon, point } => {
                crate::onfoot::on_records(weapons, weapon, |r, _| Ok(firing::set_aim_target(weapon, Some(r.weapon), point.to_array())))?;
            }
            Command::Press { weapon } => {
                crate::onfoot::on_records(weapons, weapon, |r, h| firing::trigger_press(r, weapon, false, h))?;
            }
            Command::Release { weapon } => {
                crate::onfoot::on_records(weapons, weapon, |r, h| firing::trigger_release(r, weapon, firing::RELEASE_AIM, true, h))?;
            }
            _ => {}
        }
    }
    Ok(())
}
