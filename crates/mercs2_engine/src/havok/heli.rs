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

/// `0x439250` (slot `+0x64` of [`AIRCRAFT_OWNER`], `0xBA9784`): the owner's rotor speed, the actor's `+0x3C`
/// ([`HeliActor::rotor`], read through the owner's `+0x140`), 0.0 for an owner without an actor.
pub fn rotor_speed(actor: Option<&HeliActor>) -> f32 {
    actor.map_or(0.0, |a| a.rotor)
}

/// `0x453800`: the entity's turn `q` tilted by the actor's sway angles (`+0x54`, `+0x58`): `q ⊗ a ⊗ b`, `a` the half
/// angle of `+0x54` about the body's x column (`+0xE0`) and `b` of `+0x58` about its z column (`+0x100`), each half
/// angle from the sine table (`(angle · [0xBEA9A8]/[0xD2FA5C] + 1) · 0.5` truncated; the cosine `-0 - [i - 0x800]`).
pub fn sway_tilt(q: Quat, body: Quat, sway: [f32; 2]) -> Quat {
    let steps = 8192.0f32 / std::f32::consts::TAU;
    let half = |angle: f32| {
        let i = ((angle * steps + 1.0) * 0.5) as i32;
        (mercs2_core::sine::sine(i as u32), -0.0 - mercs2_core::sine::sine(i.wrapping_add(-0x800) as u32))
    };
    let (sa, ca) = half(sway[0]);
    let (sb, cb) = half(sway[1]);
    let (x, z) = (body * Vec3::X, body * Vec3::Z);
    let (ax, ay, az) = (sa * x.x, x.y * sa, x.z * sa);
    let (bx, by, bz) = (sb * z.x, z.y * sb, z.z * sb);
    let (qx, qy, qz, qw) = (q.x, q.y, q.z, q.w);
    let w1 = qw * ca - qx * ax - qy * ay - qz * az;
    let x1 = ca * qx + qw * ax - qz * ay + qy * az;
    let y1 = qw * ay + qy * ca + qz * ax - az * qx;
    let z1 = qz * ca - qy * ax + qw * az + ay * qx;
    let w2 = w1 * cb - x1 * bx - y1 * by - z1 * bz;
    let x2 = cb * x1 + w1 * bx - z1 * by + y1 * bz;
    let y2 = w1 * by + y1 * cb + z1 * bx - x1 * bz;
    let z2 = z1 * cb - y1 * bx + w1 * bz + x1 * by;
    Quat::from_xyzw(x2, y2, z2, w2)
}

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
    /// With a `Winch` record: its bone's place in the model (`0x470620` on the node of `WinchBone`), `None` when the
    /// model has no such node.
    pub winch_point: Option<[f32; 3]>,
    /// With a `Winch` record: the hook model its cable builds from, when it is resident ([`super::winch::HookModel`]).
    pub hook: Option<super::winch::HookModel>,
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
                None
            }
        },
        None => None,
    };
    Ok(HeliBuilt { bodies, groups: slots, buoyancy, owner, records, winch_point, hook: None })
}

/// A helicopter in the world: its links' bodies, its actor and action, the listener and its slots.
pub struct HeliHavok {
    pub bodies: Vec<usize>,
    /// Link 0's buoyancy action, whose fraction is the link's `+0x50`.
    pub(super) buoyancy0: Option<usize>,
    /// The owner's `+0x16`, its first system-group slot.
    pub(super) group: u16,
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
    /// listener), each one's physics follows its entity's Dormant, and each actor takes its owner's pilot flag. The
    /// controls reach the actor from the owner queue at the first substep's start ([`Self::heli_command`]).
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
        }
        Ok(())
    }

    /// The helicopter owner's command handler `0x4396C0` for one record of the owner queue (`0x40EE00`): nothing for a
    /// guid with no helicopter or a helicopter with no actor (`0x4396CC`); a payload other than 0, or a NaN, wakes the
    /// actor's body (`0x4396DA`–`0x4396FD`) before the id is looked at; then the id's word ([`HeliActor::command`]).
    pub fn heli_command(&mut self, world: &mut HavokWorld, rec: &mercs2_vehicle::CommandRecord) {
        let Some(h) = self.helis.get_mut(&rec.target) else { return };
        let Some(a) = h.actor.as_mut() else { return };
        if rec.payload != 0.0 {
            world.activate(h.bodies[0]);
        }
        a.command(rec.id, rec.payload);
    }

    /// The helicopter owner's message handler `0x4397A0` for a message to `guid`: nothing without a helicopter or an
    /// actor (`[owner+0x140]` null, `0x4397A6`); else [`HeliActor::owner_message`] with the vector and the body's motion
    /// `+0xF0`, the reference `0x4515E0` reads. The senders, `0x4B16B0` on the state machine's controller events, are
    /// not ported: nothing calls this in play.
    pub fn heli_message(&mut self, world: &HavokWorld, guid: u32, key: u32, vector: [f32; 3]) {
        let Some(h) = self.helis.get_mut(&guid) else { return };
        let Some(a) = h.actor.as_mut() else { return };
        let r = world.motion(h.bodies[0]).deactivation_ref_position[0];
        a.owner_message(key, vector, [r[0], r[1], r[2]]);
    }

    /// The links and the actor of one built helicopter; its physics off until [`Self::sync_helis`] turns it on.
    fn put_heli(&mut self, world: &mut HavokWorld, entity: Entity, at: (Vec3, Quat), b: HeliBuilt) -> Result<(), String> {
        let HeliBuilt { bodies, buoyancy, owner, records, winch_point, hook, groups } = b;
        let guid = owner.guid;
        if self.helis.contains_key(&guid) {
            return Err(format!("helicopter 0x{guid:08X} is put in the Havok world twice"));
        }
        // The winch component's activate `0x66A620`: an owner for a guid that has none in the pool `0x17BF8D8`.
        if let Some(rec) = records.winch {
            self.winches.borrow_mut().owners.entry(guid).or_insert_with(|| mercs2_vehicle::winch::Winch::new(guid, rec, winch_point));
            self.add_cable(guid, hook);
        }
        if !buoyancy.is_empty() && buoyancy.len() != bodies.len() {
            return Err(format!("helicopter 0x{guid:08X}: {} bodies and {} buoyancy actions", bodies.len(), buoyancy.len()));
        }
        self.note_built(guid);
        static SENDER_LOGGED: std::sync::Once = std::sync::Once::new();
        SENDER_LOGGED.call_once(|| println!("[unported] 0x004B16B0 the model state machine's controller events (damage states) are not run in play, so nothing sends a helicopter 0x840FD56A (crash), 0xC43322C3 (destroyed) or 0x28AC1A25 (hit spin) to its owner's handler 0x4397A0 ([`HavokGame::heli_message`]): no helicopter crashes, runs down destroyed or spins when hit (owner: vehicles/damage)"));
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
                built.into_world_body().map_err(|e| format!("helicopter 0x{guid:08X} link {k}: {e}"))?;
            let shape = shape.ok_or_else(|| format!("helicopter 0x{guid:08X} link {k}: its body has no shape"))?;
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
        let mut h = HeliHavok { bodies: handles.clone(), buoyancy0, group: groups[0], actor, contacts, slots: HeliPointSlots::default(), records, pilot, entity, offset: Vec3::ZERO, turn: Quat::IDENTITY };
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

    /// A helicopter's links, actions and bodies out of the world, its winch owner's cable first.
    fn remove_heli(&mut self, world: &mut HavokWorld, guid: u32) -> Result<(), String> {
        self.drop_cable(world, guid);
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
                        // Owner byte `+0xC4`: set on a winch's cargo (`0x44341B`).
                        let winched = owner.is_some_and(|o| self.winched(o.guid));
                        let ground = counts_as_ground(normal, [up[0], up[1], up[2]], mass, owner.map(|o| o.type_id), winched);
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
                        let a = self.links.get(body_a).map(|l| (l.owner.guid, l.owner.type_id));
                        let b = self.links.get(body_b).map(|l| (l.owner.guid, l.owner.type_id));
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
    /// link 0 is in the world: the entity follows link 0's body (`0x42F8C0`), then with an actor the driver flag
    /// (`0x453610`, the driver lookup `0x5362E0`) and the entity's sway tilt ([`sway_tilt`], `0x453800`, set through
    /// the owner's `+0x110`; the exe sets it twice from the same transform). The network arm (`0x4399A2`) is not
    /// ported.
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
                let mut sway = None;
                if let Some(a) = self.helis.get_mut(&guid).and_then(|h| h.actor.as_mut()) {
                    a.driver_update(driver);
                    sway = Some(a.sway);
                }
                if let (Some(sway), Ok(mut t)) = (sway, ecs.get::<&mut mercs2_core::Transform>(entity)) {
                    t.rotation = sway_tilt(t.rotation, world.motion(body).transform().1, sway);
                }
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

    /// The entity the owner's tick writes, and the first body's place and turn in that entity's frame.
    pub(super) fn frame(&self) -> (Entity, Vec3, Quat) {
        (self.entity, self.offset, self.turn)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The original in flight (`copter_winch_mem/1219_145020`, frames 4758 and 4759): the body's columns (`+0xE0`,
    /// `+0xF0`, `+0x100`) and the actor's sway (`+0x54`, `+0x58`) of one frame give the up axis the pilot's turn
    /// (agent `+0x290`) holds in the next, within 0.02°; the untilted body is 3.2° off.
    #[test]
    fn the_sway_tilt_is_the_pilot_turn_of_the_original() {
        let f = f32::from_bits;
        let x = Vec3::new(f(0xBF7F_CBFB), f(0xB6BA_AC00), f(0x3D23_2E04));
        let y = Vec3::new(f(0xBC43_9C4E), f(0x3F74_3E93), f(0xBE99_3FC2));
        let z = Vec3::new(f(0xBD1B_AE00), f(0xBE99_5EF4), f(0xBF74_0CF2));
        let body = Quat::from_mat3(&mercs2_core::glam::Mat3::from_cols(x, y, z)).normalize();
        let sway = [f(0xBC17_BFE3), f(0x3D6D_025D)];
        let agent = Quat::from_xyzw(f(0x3D02_F20D), f(0xBF7C_CD8D), f(0x3E1D_2F92), f(0x3C7B_E82B));
        let up = |q: Quat| q * Vec3::Y;
        let off = |a: Vec3, b: Vec3| a.normalize().dot(b.normalize()).clamp(-1.0, 1.0).acos().to_degrees();
        assert!(off(up(sway_tilt(body, body, sway)), up(agent)) < 0.02, "{}", off(up(sway_tilt(body, body, sway)), up(agent)));
        assert!(off(up(body), up(agent)) > 3.0);
        assert_eq!(sway_tilt(body, body, [0.0, 0.0]), body);
    }
}
