//! The aircraft owner's helicopters in the Havok world (owner vtable `0xBA9720`, kind 4): its build slot
//! `0x4393C0` (CreatePhysics with the player record's `Mass`), its activate `0x439540` (the actor
//! [`HeliActor`] on link 0's body, with its contact listener), the actor's applyAction in the world's step,
//! the listener's ground points, and the owner's per-tick `+0xC8` (`0x439920`: the entity follows the body,
//! the driver flag `0x453610`). A child of [`super`] so the world's side stays one module.

use super::*;
use mercs2_formats::heli_physics::{HeliPhysics, HeliRecords};
use mercs2_vehicle::heli::{counts_as_ground, HeliActor, HeliBody, HeliContactEvent, HeliContacts, HeliPointSlots, HeliStep};

/// The aircraft owner's vtable (`0xBA9720`): build slot `+0x120` = `0x4393C0`, activate `+0x124` = `0x439540`,
/// command handler `+0x134` = `0x4396C0`, pilot setter `+0x2C` = `0x439670`, per-tick `+0xC8` = `0x439920`.
pub const AIRCRAFT_OWNER: u32 = 0x00BA_9720;
/// The kind its slot `+0xE0` answers (`0x7A3100`).
pub const AIRCRAFT_KIND: i32 = 4;

/// What the build slot `0x4393C0` leaves on a helicopter's links, before its activate.
pub struct HeliBuilt {
    /// The links' bodies, in link order.
    pub bodies: Vec<BuiltBody>,
    pub groups: [u16; GROUP_SLOTS],
    /// Each body's buoyancy action (`0x431080`: the aircraft owner's `+0xA4` answers yes).
    pub buoyancy: Vec<BuoyancyAction>,
    pub owner: LinkOwner,
    /// The template's two records.
    pub records: HeliRecords,
    /// With a `Winch` record: its bone's place in the model (`0x470620` on the node of `WinchBone`).
    pub winch_point: Option<[f32; 3]>,
}

/// The build slot `0x4393C0` on `model`: CreatePhysics (vtable `+0x128`) with the aircraft class's layer record
/// (`0x417A10` with ECX = 4 at `0x43948B`), quality 3 (`0x4394BB`), two-pass 1 (`0x4394B1`) and the player record's
/// `Mass` (word 0, `fld [edx]` at `0x4394A1`); then each body's buoyancy action. No link's mass is changed (unlike
/// the car's slot). An owner whose model builds no link is an error.
pub fn heli(records: HeliRecords, model: &UnitModel, guid: u32, physics: &crate::worldutil::EntityPhysics, matrix: Matrix, enable: EnableBits, groups: SystemGroups) -> Result<HeliBuilt, String> {
    let class = class_record(AIRCRAFT_OWNER)?;
    let owner = link_owner(guid, AIRCRAFT_OWNER, physics.uncrushable)?;
    let (bodies, slots) = create_physics(&model.physics, &build_args(class, matrix, enable)?, groups, records.player.mass)?;
    if bodies.is_empty() {
        return Err(format!("helicopter 0x{guid:08X}: CreatePhysics built no link, so the activate 0x439540 has no body for its actor"));
    }
    let mut buoyancy = Vec::new();
    if class.attaches_buoyancy {
        let component = physics.buoyancy.map(|b| b.floats());
        for b in &bodies {
            let aabb = b.shape.as_ref().map(|s| s.get_aabb(&IDENTITY_TRANSFORM, 0.0)).transpose().map_err(|e| format!("helicopter 0x{guid:08X}: node {}: {e}", b.node))?;
            let mut a = BuoyancyAction::new();
            a.init(guid, aabb.as_ref(), &b.body.motion.get_inertia_local(), b.body.motion.mass(), component, Some(owner.type_id));
            buoyancy.push(a);
        }
    }
    // `0x445CA0`: the owner's `+0x1D0` is the place `0x688720` finds for `WinchBone` on the helicopter, the zero vector
    // `0x11766F0` when it finds none (`0x445CD9`). INFERRED: `0x688720` answers the model's `HIER` node of that hash.
    let winch_point = match records.winch {
        Some(w) => match model.hier.iter().find(|h| h.hash == w.bone) {
            Some(h) => {
                let m = car_bone_matrix(&model.hier, h.index)?;
                Some([m[12], m[13], m[14]])
            }
            None => {
                println!("[winch] helicopter 0x{guid:08X}: WinchBone 0x{:08X} is no node of its model; the winch hangs from the body's origin (0x445CD9)", w.bone);
                Some([0.0; 3])
            }
        },
        None => None,
    };
    Ok(HeliBuilt { bodies, groups: slots, buoyancy, owner, records, winch_point })
}

/// A helicopter in the world: its links' bodies, its actor and action, the listener and its slots.
pub struct HeliHavok {
    pub bodies: Vec<usize>,
    /// Link 0's buoyancy action, whose fraction is the link's `+0x50`.
    buoyancy0: Option<usize>,
    pub actor: Option<HeliActor>,
    contacts: HeliContacts,
    pub slots: HeliPointSlots,
    records: HeliRecords,
    /// The owner's byte `+0x40` as the actor last took it (`0x439670`).
    pilot: bool,
    entity: Entity,
    offset: Vec3,
    turn: Quat,
}

impl HeliHavok {
    /// The record `0x439850` copies: the AI's while `+0x40` is 0 and the template has one (`0x439864`), else the
    /// player's (`0x439902`).
    fn record(&self, pilot: bool) -> &HeliPhysics {
        match (pilot, &self.records.ai) {
            (false, Some(ai)) => ai,
            _ => &self.records.player,
        }
    }
}

/// The body of a helicopter in `world` as its action reaches it.
struct WorldHeliBody<'a> {
    world: &'a mut HavokWorld,
    body: usize,
}

impl HeliBody for WorldHeliBody<'_> {
    fn motion(&self) -> &mercs2_physics::hkp::Motion {
        self.world.motion(self.body)
    }
    fn gravity(&self) -> [f32; 3] {
        let g = self.world.world.gravity;
        [g[0], g[1], g[2]]
    }
    fn wake(&mut self) {
        self.world.activate(self.body);
    }
    fn set_angular_velocity(&mut self, w: [f32; 4]) {
        self.world.motion_mut(self.body).set_angular_velocity(w);
    }
    fn apply_linear_impulse(&mut self, j: [f32; 4]) {
        self.world.motion_mut(self.body).apply_linear_impulse(j);
    }
    fn apply_force(&mut self, dt: f32, f: [f32; 4]) {
        self.world.motion_mut(self.body).apply_force(dt, f);
    }
    fn apply_torque(&mut self, dt: f32, t: [f32; 4]) {
        self.world.motion_mut(self.body).apply_torque(dt, t);
    }
}

/// What a helicopter's applyAction reads for one substep, taken before the world's step.
pub(super) struct HeliFrame {
    guid: u32,
    step: HeliStep,
}

impl HavokGame {
    /// The helicopters of `ecs` against the world, as [`Self::sync_cars`] does the cars: the ones gone are torn down,
    /// a built one is put in (links, buoyancy actions, then the activate `0x439540`'s actor on link 0 with its
    /// listener), each one's physics follows its entity's Dormant, and each actor takes its entity's controls and
    /// its owner's pilot flag.
    pub fn sync_helis(&mut self, ecs: &mut World, world: &mut HavokWorld) -> Result<(), String> {
        let mut gone: Vec<u32> = self.helis.iter().filter(|(_, h)| !ecs.contains(h.entity) || ecs.get::<&mercs2_vehicle::components::Vehicle>(h.entity).is_err()).map(|(&g, _)| g).collect();
        gone.sort_unstable();
        for guid in gone {
            self.remove_heli(world, guid)?;
        }
        let built: Vec<Entity> = ecs.query::<(Entity, &HeliBuilt)>().iter().map(|(e, _)| e).collect();
        for e in built {
            let at = ecs.get::<&mercs2_core::Transform>(e).map(|t| (t.translation, t.rotation)).map_err(|_| format!("helicopter entity {e:?} carries no Transform: where its body stands in its frame is not known"))?;
            let b = ecs.remove_one::<HeliBuilt>(e).map_err(|_| format!("helicopter entity {e:?}: its build is gone between the query and its removal"))?;
            self.put_heli(world, e, at, b)?;
        }
        let mut guids: Vec<u32> = self.helis.keys().copied().collect();
        guids.sort_unstable();
        for guid in guids {
            let (entity, bodies) = {
                let h = &self.helis[&guid];
                (h.entity, h.bodies.clone())
            };
            let on = ecs.get::<&mercs2_vehicle::components::Dormant>(entity).is_err();
            for b in bodies.iter().copied() {
                if on {
                    self.physics_on(world, b);
                } else {
                    self.physics_off(world, b);
                }
            }
            // The pilot setter `0x439670` (owner `+0x2C`, from the link event slot `0x433430`): on a change, the
            // record copied again (`0x439850`, `0x450BF0`).
            let flag = self.links.owner_flag_40(guid).unwrap_or(false);
            let h = self.helis.get_mut(&guid).ok_or_else(|| format!("helicopter 0x{guid:08X} left the world while its owners were synced"))?;
            if flag != h.pilot {
                h.pilot = flag;
                let rec = *h.record(flag);
                if let Some(a) = h.actor.as_mut() {
                    a.set_record(&rec);
                }
            }
            // The command handler `0x4396C0`, here from the controls the helicopter ring wrote: each input the
            // actor's word; a payload other than 0 wakes the body (`0x4396D8`).
            let controls = ecs.get::<&mercs2_vehicle::components::VehicleControls>(entity).map(|c| c.heli).ok();
            if let (Some(c), Some(a)) = (controls, h.actor.as_mut()) {
                a.inputs = c;
                if c.iter().any(|&p| p != 0.0) {
                    world.activate(bodies[0]);
                }
            }
        }
        Ok(())
    }

    /// The links and the actor of one built helicopter; its physics off until [`Self::sync_helis`] turns it on.
    fn put_heli(&mut self, world: &mut HavokWorld, entity: Entity, at: (Vec3, Quat), b: HeliBuilt) -> Result<(), String> {
        let HeliBuilt { bodies, buoyancy, owner, records, winch_point, .. } = b;
        let guid = owner.guid;
        if self.helis.contains_key(&guid) {
            return Err(format!("helicopter 0x{guid:08X} is put in the Havok world twice"));
        }
        // The winch component's activate `0x66A620`: an owner for a guid that has none in the pool `0x17BF8D8`.
        if let (Some(rec), Some(point)) = (records.winch, winch_point) {
            self.winches.borrow_mut().owners.entry(guid).or_insert_with(|| mercs2_vehicle::winch::Winch::new(guid, rec, point));
        }
        if !buoyancy.is_empty() && buoyancy.len() != bodies.len() {
            return Err(format!("helicopter 0x{guid:08X}: {} bodies and {} buoyancy actions", bodies.len(), buoyancy.len()));
        }
        self.note_built(guid);
        // The activate `0x439540`'s actor, unless the owner's `+0x15` is set (`0x439569`): its init `0x453090` reads
        // the driver (`0x5362E0`) and casts for the ground under link 0's body.
        let pilot = self.links.owner_flag_40(guid).unwrap_or(false);
        let actor = if owner.flag_15 {
            None
        } else {
            let seats = self.car_inputs.seats.as_mut().ok_or_else(|| format!("helicopter 0x{guid:08X}: the actor's init 0x453090 asks for the driver (0x5362E0), and the frame has not supplied the seats (HavokGame::car_inputs)"))?;
            let driver = car_driver(guid, seats) != 0;
            let (p, _) = bodies[0].body.motion.transform();
            let on_ground = self.heli_on_ground(world, p)?;
            let record = match (pilot, &records.ai) {
                (false, Some(ai)) => ai,
                _ => &records.player,
            };
            Some(HeliActor::new(record, guid, driver, on_ground))
        };
        let contacts = HeliContacts::default();
        let mut buoyancy = buoyancy.into_iter();
        let mut handles = Vec::with_capacity(bodies.len());
        let mut buoyancy0 = None;
        for (k, built) in bodies.into_iter().enumerate() {
            let WorldBody { mut body, shape, collision_filter_info, quality_type } =
                built.into_world_body().map_err(|e| format!("helicopter 0x{guid:08X} link {k}: {e}"))?.ok_or_else(|| format!("helicopter 0x{guid:08X} link {k}: its body has no shape"))?;
            if k == 0 {
                // The listener ctor `0x450C80`: entity and contact listener added, the body's `+0x96` 0.
                body.process_contact_callback_delay = 0;
                body.contact_listeners.push(Box::new(contacts.clone()));
            }
            let e = world.create_entity(body, shape, collision_filter_info, quality_type);
            let mut actions = Vec::new();
            if let Some(action) = buoyancy.next() {
                let h = world.create_action(vec![e]);
                self.buoyancy.insert(h, LinkedBuoyancy { action, body: e, submerged: 0.0 });
                actions.push(h);
                if k == 0 {
                    buoyancy0 = Some(h);
                }
            }
            // The actor's node after the buoyancy action on link 0's list (addAction `0x8DAE30`, `0x439661`).
            if k == 0 && actor.is_some() {
                let h = world.create_action(vec![e]);
                self.heli_actions.insert(h, guid);
                actions.push(h);
            }
            // Link `+0x5A`: the aircraft slot does not write it; 0 from the link ctor (`0x41C5AC`).
            self.links.insert_body(e, Link { owner, actions, wake_on_add: false, physics_on: false });
            handles.push(e);
        }
        *contacts.body.lock().map_err(|_| "the helicopter listener's lock is poisoned".to_string())? = Some(handles[0]);
        let mut h = HeliHavok { bodies: handles.clone(), buoyancy0, actor, contacts, slots: HeliPointSlots::default(), records, pilot, entity, offset: Vec3::ZERO, turn: Quat::IDENTITY };
        let (p, q) = world.motion(handles[0]).transform();
        let inverse = at.1.inverse();
        h.offset = inverse * (p - at.0);
        h.turn = inverse * q;
        self.helis.insert(guid, h);
        Ok(())
    }

    /// `0x453503`–`0x4535FA`: the init's ground test, the world's ray from 1 m over the body's place straight down
    /// (`0x5851B0`); the helicopter is in the air when it stands more than 0.5 m over the hit. With no hit it is in the
    /// air. The test's first arm (a lookup in `0x17BF8F0`, its `+0x170`) is not read: logged.
    fn heli_on_ground(&mut self, world: &HavokWorld, p: Vec3) -> Result<bool, String> {
        self.note_unported("0x4534A3: the helicopter init's lookup in 0x17BF8F0 (+0x170) before its ground ray is not read; the ray decides".to_string());
        let ray = GameRay { from: [p.x, p.y + 1.0, p.z], to: [p.x, p.y - 1000.0, p.z], layer_mask: GROUND_SURFACE_MASK, ignore: &[], any_hit: false, cache: None };
        Ok(match self.game_ray(world, &ray)? {
            Some((hit, _)) => !(p.y > hit.point[1] + 0.5),
            None => false,
        })
    }

    /// The winch owner's command handler (vtable `+0x134`, `0x445830`) for one record of the helicopter ring addressed to
    /// its helicopter. A record for a guid with no winch owner goes nowhere, as the exe's dispatch finds no owner.
    pub fn winch_command(&mut self, rec: &mercs2_vehicle::CommandRecord) {
        let mut w = self.winches.borrow_mut();
        let mercs2_vehicle::winch::Winches { owners, events, .. } = &mut *w;
        if let Some(owner) = owners.get_mut(&rec.target) {
            owner.message(rec.id, rec.payload, events);
        }
    }

    /// The winch owners' per-frame update (vtable `+4`, `0x442C50`) after the owners' updates, then each cargo placed
    /// under its owner's cable. STAND-IN for the cable (`mercs2_vehicle::winch`): the exe's cargo hangs from the last
    /// body of a chain of Havok bodies; here its bodies are set straight under the winch bone, at the cable's length and
    /// the gap `Object.AttachCargoToWinch` leaves over its box (`0x5D2129`), turned as they are, moving with the
    /// helicopter's body. Said once in the log.
    pub fn winch_updates(&mut self, world: &mut HavokWorld, dt: f32) -> Result<(), String> {
        let owners: Vec<u32> = self.winches.borrow().owners.keys().copied().collect();
        if owners.is_empty() {
            return Ok(());
        }
        for guid in owners {
            let Some(h) = self.helis.get(&guid) else { continue };
            let body = h.bodies[0];
            // `0x445D40`: the point in the world by link 0's body's transform (`+0xE0`..`+0x118`) → `+0x1DC`.
            let (p, q) = world.motion(body).transform();
            let velocity = world.motion(body).linear_velocity();
            let mut w = self.winches.borrow_mut();
            let mercs2_vehicle::winch::Winches { owners, events } = &mut *w;
            let Some(winch) = owners.get_mut(&guid) else { continue };
            // `0x443018`, `0x433690`: the cargo is held while its owner is in the world.
            let held = winch.cargo != 0 && self.units.get(&u64::from(winch.cargo)).is_some_and(|u| !u.bodies.is_empty());
            winch.update(dt, held, events);
            if winch.cargo == 0 {
                continue;
            }
            let Some(unit) = self.units.get(&u64::from(winch.cargo)) else { continue };
            // `0x4315F0`: the top of the cargo's box over its first body, its bodies' shapes at the identity.
            let (up, uq) = world.motion(unit.bodies[0]).transform();
            let mut top = f32::MIN;
            for &b in &unit.bodies {
                let local = uq.inverse() * (world.motion(b).transform().0 - up);
                let aabb = world.narrowphase.body(b).shape.get_aabb(&IDENTITY_TRANSFORM, 0.0);
                top = top.max(local.y + aabb.max[1]);
            }
            let hook = p + q * Vec3::from(winch.point);
            let at = hook - Vec3::new(0.0, winch.hook_offset(top), 0.0);
            for &b in &unit.bodies.clone() {
                let (bp, bq) = world.motion(b).transform();
                let np = at + (bp - up);
                world.activate(b);
                let m = world.motion_mut(b);
                m.set_position_and_rotation([np.x, np.y, np.z, 0.0], bq.to_array());
                m.set_linear_velocity([velocity.x, velocity.y, velocity.z, 0.0]);
                m.set_angular_velocity([0.0; 4]);
            }
        }
        self.note_unported("0x4436B0: the winch's cable (a chain of Havok bodies under hkpBallSocketChainData) is not ported; its cargo is set straight under the winch bone at the cable's length".to_string());
        Ok(())
    }

    /// What the pilot's record update `0x5561F0` reads of the winch owner of `heli` and of its cargo. The cable's end is
    /// the STAND-IN's ([`Self::winch_updates`]): straight under the winch bone at the cable's length, moving with the body.
    pub fn winch_facts(&self, world: &HavokWorld, heli: u32) -> Option<crate::ai::heli::WinchFacts> {
        let w = self.winches.borrow();
        let winch = w.owners.get(&heli)?;
        let body = self.helis.get(&heli)?.bodies[0];
        let (p, q) = world.motion(body).transform();
        let velocity = world.motion(body).linear_velocity();
        let point = p + q * Vec3::from(winch.point);
        let load = self.units.get(&u64::from(winch.cargo)).filter(|u| winch.cargo != 0 && !u.bodies.is_empty()).map(|u| {
            let b = u.bodies[0];
            let aabb = world.narrowphase.body(b).shape.get_aabb(&IDENTITY_TRANSFORM, 0.0);
            crate::ai::heli::Load {
                pos: world.motion(b).transform().0,
                velocity: world.motion(b).linear_velocity(),
                mass: world.motion(b).mass(),
                size: Vec3::new(aabb.max[0] - aabb.min[0], aabb.max[1] - aabb.min[1], aabb.max[2] - aabb.min[2]),
            }
        });
        Some(crate::ai::heli::WinchFacts {
            state: winch.state,
            length: winch.record.length,
            point,
            hook: point - Vec3::new(0.0, winch.cable_length(), 0.0),
            hook_velocity: velocity,
            cargo: winch.cargo,
            load,
        })
    }

    /// A helicopter's links, actions and bodies out of the world.
    fn remove_heli(&mut self, world: &mut HavokWorld, guid: u32) -> Result<(), String> {
        let h = self.helis.remove(&guid).ok_or_else(|| format!("helicopter 0x{guid:08X} is taken out of the Havok world without being in it"))?;
        self.winches.borrow_mut().owners.remove(&guid);
        for e in h.bodies {
            self.physics_off(world, e);
            if let Some(link) = self.links.remove_body(e) {
                for action in link.actions {
                    self.buoyancy.remove(&action);
                    self.heli_actions.remove(&action);
                    world.release_action(action);
                }
            }
            world.release_entity(e);
        }
        Ok(())
    }

    /// What each helicopter action reads in the next substep, by action: the listener's count, link 0's fraction,
    /// the owner's `+0x15` and the clock `[0xDFBD84]`. An error without the frame's clock.
    pub(super) fn heli_frames(&self) -> Result<HashMap<usize, HeliFrame>, String> {
        let mut out = HashMap::new();
        for (&action, &guid) in &self.heli_actions {
            let h = &self.helis[&guid];
            let clock = self.car_inputs.clock.ok_or_else(|| format!("helicopter 0x{guid:08X}: its action reads the clock [0xDFBD84], which the frame has not supplied (HavokGame::car_inputs)"))?;
            let submerged = h.buoyancy0.and_then(|a| self.buoyancy.get(&a)).map(|b| b.submerged);
            let owner = self.links.get(h.bodies[0]).map(|l| l.owner.flag_15).unwrap_or(false);
            out.insert(action, HeliFrame { guid, step: HeliStep { contacts: h.slots.count(), submerged, owner_flag_15: owner, clock } });
        }
        Ok(out)
    }

    /// Each helicopter action's slot 8 (`0x4391D0`).
    pub(super) fn heli_may_sleep(&self) -> Vec<(usize, bool)> {
        self.heli_actions.iter().map(|(&a, g)| (a, self.helis[g].actor.as_ref().is_none_or(|x| x.may_sleep()))).collect()
    }

    /// The listeners' callbacks of the step just taken (`0x451140` confirmed, `0x451360` removed, `0x450CF0` added),
    /// decided on the world as it stands after it.
    pub(super) fn heli_contacts(&mut self, world: &HavokWorld) -> Result<(), String> {
        let mut guids: Vec<u32> = self.helis.keys().copied().collect();
        guids.sort_unstable();
        for guid in guids {
            let events: Vec<HeliContactEvent> = {
                let h = &self.helis[&guid];
                std::mem::take(&mut *h.contacts.events.lock().map_err(|_| "the helicopter listener's lock is poisoned".to_string())?)
            };
            for ev in events {
                match ev {
                    HeliContactEvent::Confirmed { id, other, normal, .. } => {
                        let me = self.helis[&guid].bodies[0];
                        let up = world.motion(me).rotation[1];
                        let mass = world.motion(other).mass();
                        let owner = self.links.get(other).map(|l| l.owner);
                        // Owner byte `+0xC4`: 0 on the terrain, static and aircraft owners of the flying-winch capture;
                        // the port holds no other value.
                        let ground = counts_as_ground(normal, [up[0], up[1], up[2]], mass, owner.map(|o| o.type_id), false);
                        let h = self.helis.get_mut(&guid).ok_or_else(|| format!("helicopter 0x{guid:08X} left the world while its contacts were read"))?;
                        if ground {
                            h.slots.add(id);
                        }
                        let tipped = h.actor.as_ref().is_some_and(|a| a.rest_check || a.flag_e5) || 0.25 > up[1];
                        if tipped && (mass == 0.0 || mass > 500.0) {
                            self.note_unported("0x4512D3: a helicopter's contact while tipped over or unsettled: the point's speed test and the message 0x42BE60 are not ported".to_string());
                        }
                    }
                    HeliContactEvent::Removed { id, body_a, body_b } => {
                        // `0x4513BF`–`0x4513CD`: a point between two bodies of one owner is not looked for.
                        let a = self.links.get(body_a).map(|l| l.owner.guid);
                        let b = self.links.get(body_b).map(|l| l.owner.guid);
                        if a.is_some() && a == b {
                            continue;
                        }
                        self.helis.get_mut(&guid).ok_or_else(|| format!("helicopter 0x{guid:08X} left the world while its contacts were read"))?.slots.remove(id);
                    }
                    HeliContactEvent::Added { .. } => {
                        self.note_unported("0x450CF0: a helicopter's added contact (its rotor strike above +0xE0 and the knock-back of people, KickBack) is not ported".to_string());
                    }
                }
            }
        }
        Ok(())
    }

    /// The owner's per-tick `+0xC8` (`0x439920`, from `0x50FCC0` at `0x4C9923`) of every helicopter not dormant whose
    /// link 0 is in the world: the entity follows link 0's body (`0x42F8C0`), then the driver flag (`0x453610`, the
    /// driver lookup `0x5362E0`). The sway's tilt of the entity (`0x453800`, `+0x110`) and the network arm
    /// (`0x4399A2`) are not ported: logged.
    pub fn heli_owner_ticks(&mut self, ecs: &mut World, world: &HavokWorld) -> Result<(), String> {
        let mut guids: Vec<u32> = self.helis.keys().copied().collect();
        guids.sort_unstable();
        for guid in guids {
            let (entity, body, offset, turn, has_actor) = {
                let h = &self.helis[&guid];
                (h.entity, h.bodies[0], h.offset, h.turn, h.actor.is_some())
            };
            if !world.entities.bodies[body].in_world() || ecs.get::<&mercs2_vehicle::components::Dormant>(entity).is_ok() {
                continue;
            }
            if let Ok(mut t) = ecs.get::<&mut mercs2_core::Transform>(entity) {
                let (p, q) = world.motion(body).transform();
                let rotation = q * turn.inverse();
                t.translation = p - rotation * offset;
                t.rotation = rotation;
            }
            let _ = ecs.insert_one(entity, BodyVelocity(world.motion(body).linear_velocity()));
            if has_actor {
                let seats = self.car_inputs.seats.as_mut().ok_or_else(|| format!("helicopter 0x{guid:08X}: its owner's tick 0x453610 asks for the driver (0x5362E0), and the frame has not supplied the seats"))?;
                let driver = car_driver(guid, seats) != 0;
                if let Some(a) = self.helis.get_mut(&guid).and_then(|h| h.actor.as_mut()) {
                    a.driver_update(driver);
                }
                self.note_unported("0x453800: the helicopter's sway tilt of its entity (+0x54, +0x58 through owner +0x110) is not ported; the entity takes the body's rotation".to_string());
            }
        }
        Ok(())
    }

    /// The helicopter `guid`'s actor and link 0's body, for the views and tests.
    pub fn heli(&self, guid: u32) -> Option<&HeliHavok> {
        self.helis.get(&guid)
    }
}

impl HeliHavok {
    /// The template's flight records and AI tuning, which the AI pilot's record takes (`0x556080`).
    pub fn records(&self) -> &HeliRecords {
        &self.records
    }
}

/// The world's step's arm for a helicopter action: applyAction `0x453760` on link 0's body with the frame taken
/// before the step.
pub(super) fn apply(helis: &mut std::collections::BTreeMap<u32, HeliHavok>, frames: &HashMap<usize, HeliFrame>, world: &mut HavokWorld, action: usize, table: &[f32; 256], dt: f32) -> Result<(), String> {
    let f = frames.get(&action).ok_or_else(|| format!("helicopter action {action} has no frame"))?;
    let h = helis.get_mut(&f.guid).ok_or_else(|| format!("helicopter 0x{:08X}'s action without its helicopter", f.guid))?;
    let body = h.bodies[0];
    let a = h.actor.as_mut().ok_or_else(|| format!("helicopter 0x{:08X}: an action without an actor", f.guid))?;
    a.apply_action(&mut WorldHeliBody { world, body }, &f.step, table, dt);
    Ok(())
}
