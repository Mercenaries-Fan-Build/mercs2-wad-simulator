//! The winch owners' cables in the Havok world (owner vtable `0xBAA1D8`): each cable's links and bodies (the hook from
//! its model, the segments), its chain and limits, and its hook's render object; the world side of
//! `mercs2_vehicle::winch` ([`WinchCable`]), the owners' per-frame update, the handler's records and the bindings' attach
//! and detach. A child of [`super`] so the world's side stays one module.

use super::*;
use mercs2_physics::hkp::body::set_center_of_mass;
use mercs2_physics::hkp::entity::Deactivator;
use mercs2_physics::hkp::joint::JointData;
use mercs2_physics::hkp::raycast::{cast_ray, RayInput, RayOutput};
use mercs2_vehicle::winch::{hook_setup, segment_body, segment_capsule, segment_inertia, sphere_hook_body, CargoHold, HeliOwner, Rebuild, Winch, WinchCable, Winches};

/// The winch hook's model (`0x4352B0(0x42740E1B)`, "global_veh_winch_magnet").
pub const HOOK_MODEL: u32 = 0x4274_0E1B;
/// The room ray's layer mask (`mov esi, 0x23363DA`, `0x443857`).
const ROOM_MASK: u32 = 0x0233_63DA;
/// The hook build's layer record (`0x443AB7`–`0x443AEC`): slot 2 the layer 0x1B, every other −1.
const HOOK_LAYER_RECORD: [Option<i32>; 8] = [Some(-1), Some(-1), Some(0x1B), Some(-1), Some(-1), Some(-1), Some(-1), Some(-1)];
/// The hook build's quality (`0x443783`) and its node bits (`0x443AA8`: 0x80 bytes of 0xFF, `0x443AF3`: 0x400 bits).
const HOOK_QUALITY: i32 = 4;
const HOOK_BIT_WORDS: usize = 32;

/// The hook model as the streamer reads it for a helicopter with a winch.
#[derive(Clone)]
pub struct HookModel {
    pub physics: std::sync::Arc<UnitModel>,
    /// The model resource's box (`+0x1C`..`+0x30`): `+0x2C`, its top, and `+0x20`, its bottom (`0x4437B0`–`0x4437DF`).
    pub top: f32,
    pub bottom: f32,
    /// The resource's `+0x18`, which the render node takes (`0x84AC20`, `0x471FB0`).
    pub flags: u32,
    /// `0x517590` for the hook's key (no SceneObject row, no links): the record's `+0x22`.
    pub wake: u16,
}

/// One winch owner's cable in the world.
pub struct Cable {
    hook: Option<HookModel>,
    /// `+0x4C`: the links' bodies, the hook first, with each body's shape for the mass computer.
    links: Vec<(usize, BodyShape)>,
    /// The winch owner's system-group slots once its first hook build drew them (`0x41B0D0`, owner `+0x16`).
    groups: Option<[u16; GROUP_SLOTS]>,
    /// `+0x218`: the chain instance.
    chain: Option<usize>,
    /// The limits joint between the cargo and the hook, the owner's other constraint (`+0x24` its guid).
    limits: Option<usize>,
    /// `+0x1F0`: the hook's key, 0 for none.
    hook_key: u32,
}

impl Cable {
    pub fn new(hook: Option<HookModel>) -> Cable {
        Cable { hook, links: Vec::new(), groups: None, chain: None, limits: None, hook_key: 0 }
    }
}

/// The world as the winch owner of helicopter `guid` reaches it.
struct CableWorld<'a> {
    game: &'a mut HavokGame,
    world: &'a mut HavokWorld,
    guid: u32,
}

impl CableWorld<'_> {
    fn cable(&self) -> &Cable {
        &self.game.cables[&self.guid]
    }

    fn cable_mut(&mut self) -> &mut Cable {
        self.game.cables.get_mut(&self.guid).expect("a winch owner's cable is made with its helicopter")
    }

    /// The physics owner's links by guid (`0x432740`, `[R + 0x4C]`).
    fn owner_bodies(&self, guid: u32) -> Vec<BroadphaseHandle> {
        self.game.links.owner_links(guid).to_vec()
    }

    /// `0x41D5D0`: a pending add cancelled, then the body added at once unless `+0x64` is set.
    fn physics_on_now(&mut self, body: usize) {
        if self.game.cancel_add(self.world, body) {
            self.game.links.by_body.get_mut(&body).expect("a cable body carries its link").physics_on = false;
        }
        if self.game.links.of(body, "added at once").physics_on {
            return;
        }
        self.world.add_entity(body, DO_NOT_ACTIVATE, &mut self.game.links);
        self.game.links.by_body.get_mut(&body).expect("a cable body carries its link").physics_on = true;
    }

    /// `0x443DBB`–`0x443E54`: a built link body's link (`0x41C530`, `0x41CF90`, `0x41C5E0`), setDeactivator never
    /// (`0x8D52D0(1)`), the owner's `+0xA8`, and its physics on at once (`0x41D5D0`).
    fn add_link_body(&mut self, b: BuiltBody) -> Result<(), String> {
        let shape = b.shape.clone().ok_or("0x8D5570: a cable link without its shape")?;
        let WorldBody { mut body, shape: root, collision_filter_info, quality_type } = b.into_world_body()?;
        body.set_deactivator(Deactivator::Never, None);
        let e = self.world.create_entity(body, root, collision_filter_info, quality_type);
        self.game.links.insert_body(e, Link { owner: self.owner(), actions: Vec::new(), wake_on_add: false, physics_on: false });
        self.cable_mut().links.push((e, shape));
        self.physics_on_now(e);
        Ok(())
    }

    /// The cable's links' owner (`0x41C5E0`): the winch owner, whose `+0x10` is its helicopter's guid.
    fn owner(&self) -> LinkOwner {
        LinkOwner { guid: self.guid, type_id: WINCH_KIND, flag_15: false, uncrushable: None }
    }

    /// The hook body, link 0.
    fn hook_body(&self) -> Option<usize> {
        self.cable().links.first().map(|l| l.0)
    }

    /// `0x433690(serial)` on the cargo's owner (`0x56A350`): the body of its link with that serial.
    fn cargo_link(&self, cargo: u32, serial: u32) -> Option<usize> {
        self.game.links.owner_links(cargo).iter().find_map(|&h| match h {
            BroadphaseHandle::Entity(b) if self.game.links.serial(h).ok() == Some(serial) => Some(b),
            _ => None,
        })
    }

    /// The box-face hang `0x4450B0(link, hook)`: two rays through the owner's box (`0x431480`, its links' shapes at the
    /// identity) at its x and z centre, down from over its top and up from under its bottom, cast on the body's shape in
    /// its own frame (vtable `+0x20`); the hit nearest the hook in the world gives the translation and row 1 (0, ±1, 0);
    /// no hit: the identity at (centre x, top, centre z).
    fn box_face(&self, owner: &[BroadphaseHandle], body: usize, hook: [f32; 3]) -> Result<[[f32; 4]; 4], String> {
        let b = self.world.object_box(owner, false);
        let (min, max) = ([b[0], b[1], b[2]], [b[3], b[4], b[5]]);
        let h = max[1] - min[1];
        let (cx, cy, cz) = ((max[0] + min[0]) * 0.5, (max[1] + min[1]) * 0.5, (max[2] + min[2]) * 0.5);
        let shape = self.world.narrowphase.body(body).shape.as_ref().ok_or_else(|| format!("0x4450B0: the cargo's body {body} has no shape to cast on"))?;
        let (p, q) = self.world.motion(body).transform();
        let mut best: Option<(f32, [f32; 3], f32)> = None;
        for (from_y, to_y, up) in [(cy + h, cy - h, 1.0), (cy - h, cy + h, -1.0)] {
            let input = RayInput { from: [cx, from_y, cz, 0.0], to: [cx, to_y, cz, 0.0], filter_info: 0, filter: None };
            let mut out = RayOutput::new();
            cast_ray(shape, &input, &mut out)?;
            let f = out.hit_fraction;
            if f.partial_cmp(&1.0) != Some(std::cmp::Ordering::Less) {
                continue;
            }
            let (from, to) = ([cx, from_y, cz], [cx, to_y, cz]);
            let local: [f32; 3] = std::array::from_fn(|i| (to[i] - from[i]) * f + from[i]);
            let w = p + q * Vec3::from(local);
            let (dx, dy, dz) = (w.x - hook[0], w.y - hook[1], w.z - hook[2]);
            let d = (dx * dx + dz * dz) + dy * dy;
            if best.is_none_or(|(bd, _, _)| bd > d) {
                best = Some((d, local, up));
            }
        }
        Ok(match best {
            Some((_, t, up)) => [[1.0, 0.0, 0.0, 0.0], [0.0, up, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [t[0], t[1], t[2], 1.0]],
            None => [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [cx, max[1], cz, 1.0]],
        })
    }
}

impl WinchCable for CableWorld<'_> {
    fn helicopter(&mut self) -> Option<HeliOwner> {
        let h = self.game.helis.get(&self.guid)?;
        let body = *h.bodies.first()?;
        let flag_15 = self.game.links.get(body).is_some_and(|l| l.owner.flag_15);
        let submerged = h.buoyancy0.and_then(|a| self.game.buoyancy.get(&a)).map_or(0.0, |b| b.submerged);
        let v = self.world.motion(body).linear_velocity();
        Some(HeliOwner { group: h.group, velocity: v.to_array(), has_link: true, flying: !flag_15 && submerged.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) })
    }

    fn to_world(&self, local: [f32; 3]) -> [f32; 3] {
        let Some(&body) = self.game.helis.get(&self.guid).and_then(|h| h.bodies.first()) else { return local };
        let (p, q) = self.world.motion(body).transform();
        (p + q * Vec3::from(local)).to_array()
    }

    fn hook_model(&mut self) -> Result<Option<(f32, f32)>, String> {
        Ok(self.cable().hook.as_ref().map(|h| (h.top, h.bottom)))
    }

    /// `0x4159B0(world, from, to, out, 0x23363DA, guid, 0, 0)` (body `0x491640`): the collector ignoring the helicopter's
    /// guid, no any-hit byte, no cache; then `0x4157C0`.
    fn room_blocked(&mut self, from: [f32; 3], to: [f32; 3]) -> Result<bool, String> {
        let ignore = [self.guid];
        let ray = GameRay { from, to, layer_mask: ROOM_MASK, ignore: &ignore, any_hit: false, cache: None };
        Ok(self.game.game_ray(self.world, &ray)?.is_some())
    }

    /// `0x443A3C`–`0x443CAE`: the hook's bodies from its model (`0x41B0D0` with the owner, its layer record, quality 4,
    /// every node bit; queued and the queue flushed at once, `0x413E90`); its key (`[[0x1176108]+0x10]++`) and Full
    /// render object (`0x84AC20`, `0x471FB0`, `0x649CB0`); then on its body the setup ([`hook_setup`]), the filter and
    /// `0x8D9FE0(body, 0, 1)`.
    fn add_hook(&mut self, w: &Winch, place: [f32; 4], filter: u32) -> Result<bool, String> {
        let Some(hook) = self.cable().hook.clone() else { return Ok(false) };
        let mut matrix = IDENTITY_MATRIX;
        matrix[12] = place[0];
        matrix[13] = place[1];
        matrix[14] = place[2];
        let args = BuildArgs {
            matrix,
            layer_record: HOOK_LAYER_RECORD,
            quality: HOOK_QUALITY,
            extra_shape: None,
            subsystem_bits: 0,
            owner_merges: false,
            enable: EnableBits { words: vec![u32::MAX; HOOK_BIT_WORDS] },
            quality_promotion: false,
            layer_global: LAYER_GLOBAL,
            stabilized: false,
            two_pass: false,
        };
        let held = self.cable().groups;
        let (built, slots) = {
            let counter = self.game.system_groups.clone();
            let mut counter = counter.borrow_mut();
            let groups = match held {
                Some(g) => SystemGroups::Owner(g),
                None => SystemGroups::Allocate { counter: &mut counter },
            };
            build_bodies(&hook.physics.physics, &args, groups)?
        };
        self.cable_mut().groups = Some(slots);
        let mut added = Vec::new();
        for b in built {
            let Some(shape) = b.shape.clone() else { continue };
            let WorldBody { body, shape: root, collision_filter_info, quality_type } = b.into_world_body()?;
            let e = self.world.create_entity(body, root, collision_filter_info, quality_type);
            self.game.links.insert_body(e, Link { owner: self.owner(), actions: Vec::new(), wake_on_add: false, physics_on: false });
            self.game.physics_on(self.world, e);
            added.push((e, shape));
        }
        self.game.flush(self.world);
        let guids = self.game.guids.clone().ok_or("0x443B42: the winch hook's key and render object need the guid map, which the Havok game was not given")?;
        {
            let mut g = guids.borrow_mut();
            let key = g.mint_runtime();
            let node = g.new_render_node(mercs2_core::RenderNode::constructed(mercs2_core::RenderNodeClass::Full, HOOK_MODEL, hook.flags));
            g.set_render_object(key, node, || Ok(hook.wake))?;
            drop(g);
            self.cable_mut().hook_key = key;
        }
        let Some((e, shape)) = added.into_iter().next() else { return Ok(false) };
        hook_setup(self.world.motion_mut(e), &shape, w.hook_bottom)?;
        self.cable_mut().links.push((e, shape));
        self.world.set_entity_filter_info(e, filter);
        if self.world.entities.bodies[e].in_world() {
            self.world.update_collision_filter_on_entity(e, true, true, &mut self.game.links);
        }
        Ok(true)
    }

    /// `0x443D7D`–`0x443E54`: the segment body ([`segment_body`] on the owner's capsule `+0x1E8`), its link
    /// (`0x41C530`, `0x41CF90`, `0x41C5E0`), setDeactivator never (`0x8D52D0(1)`), the owner's `+0xA8`, and its
    /// physics on at once (`0x41D5D0`).
    fn add_segment(&mut self, _: &Winch, place: [f32; 4], filter: u32) -> Result<(), String> {
        self.add_link_body(segment_body(&segment_capsule(), filter, place)?)
    }

    /// `0x443CC7`–`0x443D7B`: the sphere hook ([`sphere_hook_body`] of `+0x1F4`, `+0x1F8`), then linked as a segment.
    fn add_sphere_hook(&mut self, w: &Winch, place: [f32; 4], filter: u32) -> Result<(), String> {
        self.add_link_body(sphere_hook_body(w.hook_top, w.hook_bottom, filter, place)?)
    }

    /// `0x443E5D`–`0x443EAE`: the wake `0x8DDA50`, then with a motion type other than 7 the velocity `0x8D53B0`.
    fn push_last(&mut self, velocity: [f32; 3]) {
        let Some(&(e, _)) = self.cable().links.last() else { return };
        self.world.activate(e);
        if self.world.motion(e).motion_type != 7 {
            self.world.motion_mut(e).set_linear_velocity([velocity[0], velocity[1], velocity[2], 0.0]);
        }
    }

    /// The body's transform translation (`+0x110`); every cable link has a body.
    fn link_place(&self, index: usize) -> [f32; 3] {
        match self.cable().links.get(index) {
            Some(&(e, _)) => {
                let t = self.world.motion(e).translation;
                [t[0], t[1], t[2]]
            }
            None => [0.0; 3],
        }
    }

    fn has_chain(&self) -> bool {
        self.cable().chain.is_some()
    }

    /// Vtable `+0x60` (`0x430C10` in every class read): the sum of its links' bodies' masses (x87, stored as floats), 0
    /// once one of them is 0.
    fn cargo_mass(&self, cargo: u32) -> Option<f32> {
        let links = self.owner_bodies(cargo);
        if links.is_empty() {
            return None;
        }
        let mut sum = 0.0f32;
        for h in links {
            let BroadphaseHandle::Entity(b) = h else { continue };
            let m = self.world.motion(b).mass();
            if m == 0.0 {
                return Some(0.0);
            }
            sum = (f64::from(m) + f64::from(sum)) as f32;
        }
        Some(sum)
    }

    fn cargo_link_found(&self, cargo: u32, serial: u32) -> bool {
        self.cargo_link(cargo, serial).is_some()
    }

    /// The rebuild's world part (`0x444054`–`0x444648`): with the cargo's body, the limits joint (cargo, hook) added
    /// (`0x8E4910(.., 1)`, `0x416A50`); the hook's centre of mass (`0x8D5290`); each segment's inertia at the mass;
    /// the chain over the cargo's body, the links and the helicopter's first body (`0x8E92E0`, priority 1), added by
    /// `0x416A50` (its first two entities' physics on at once, `0x41D5D0`).
    fn rebuild(&mut self, w: &Winch, r: Rebuild) -> Result<(), String> {
        let heli = *self.game.helis.get(&self.guid).and_then(|h| h.bodies.first()).ok_or("0x443FF0: the helicopter has no first link")?;
        let cargo = if r.limits.is_some() { self.cargo_link(w.cargo, w.cargo_link) } else { None };
        let links: Vec<usize> = self.cable().links.iter().map(|l| l.0).collect();
        let hook = *links.first().ok_or("0x443FF0: a rebuild with no link")?;
        if let (Some(l), Some(c)) = (r.limits, cargo) {
            let j = self.world.entities.create_joint(c, hook, JointData::RagdollLimits(l), 1);
            self.physics_on_now(c);
            self.physics_on_now(hook);
            self.world.add_joint(j, &mut self.game.links);
            self.cable_mut().limits = Some(j);
        }
        let shapes: Vec<BodyShape> = self.cable().links.iter().map(|l| l.1.clone()).collect();
        set_center_of_mass(self.world.motion_mut(hook), Some(&shapes[0]), [r.hook_com[0], r.hook_com[1], r.hook_com[2], 0.0])?;
        for (k, &e) in links.iter().enumerate().skip(1) {
            segment_inertia(self.world.motion_mut(e), &shapes[k], r.inertia_mass)?;
        }
        let mut entities: Vec<usize> = cargo.into_iter().collect();
        entities.extend(&links);
        entities.push(heli);
        let (a, b) = (entities[0], entities[1]);
        let chain = self.world.entities.create_chain(entities, r.chain, 1);
        self.cable_mut().chain = Some(chain);
        self.physics_on_now(a);
        self.physics_on_now(b);
        self.world.add_chain(chain, &mut self.game.links);
        Ok(())
    }

    /// `0x444660`: the owner's constraints (`0x443EE0`, by the instance's `+0x24`; INFERRED order: the limits joint, then
    /// the chain) out of the world (`0x8DC110`) and released; `+0x218` cleared.
    fn release(&mut self) {
        if let Some(j) = self.cable_mut().limits.take() {
            self.world.remove_joint(j, &mut self.game.links);
            self.world.release_joint(j);
        }
        if let Some(c) = self.cable_mut().chain.take() {
            self.world.remove_chain(c, &mut self.game.links);
            self.world.release_chain(c);
        }
    }

    /// `0x444748`–`0x4447F9`: the last link's physics off (`0x41D630`), off the walker list, and out of the owner
    /// (`+0xAC`, `0x430CD0`), its body released.
    fn remove_last_link(&mut self) {
        let Some((e, _)) = self.cable_mut().links.pop() else { return };
        self.game.physics_off(self.world, e);
        self.game.links.remove_body(e);
        self.world.release_entity(e);
    }

    fn set_link_filter(&mut self, index: usize, filter: u32) {
        let Some(&(e, _)) = self.cable().links.get(index) else { return };
        self.world.set_entity_filter_info(e, filter);
        if self.world.entities.bodies[e].in_world() {
            self.world.update_collision_filter_on_entity(e, true, true, &mut self.game.links);
        }
    }

    /// `0x44496A`–`0x444A8A`: the key's render object off its record and freed (`0x649DE0`); `+0x1F0` 0. The key's
    /// object `0x4F30D0` holds nothing else in the port.
    fn drop_hook(&mut self) {
        let key = std::mem::take(&mut self.cable_mut().hook_key);
        if key == 0 {
            return;
        }
        let Some(guids) = self.game.guids.clone() else { return };
        let mut g = guids.borrow_mut();
        let Some(object) = g.runtime_scene(key).map(|r| r.render_object).filter(|&o| o != 0) else { return };
        g.destroy_render_node(object);
        if let Err(e) = g.clear_render_object(key) {
            drop(g);
            self.game.note_unported(format!("0x649DE0 on the winch hook 0x{key:08X}: {e}"));
        }
    }

    fn set_last_pivot(&mut self, pivot: [f32; 3]) {
        let Some(c) = self.cable().chain else { return };
        if let Some(l) = self.world.entities.chains[c].data.links.last_mut() {
            l.pivot_b = pivot;
        }
    }

    fn hook_mass(&self) -> f32 {
        self.hook_body().map_or(0.0, |e| self.world.motion(e).mass())
    }

    fn gravity(&self) -> [f32; 4] {
        self.world.world.gravity
    }

    fn push_hook(&mut self, dt: f32, f: [f32; 4]) {
        let Some(e) = self.hook_body() else { return };
        self.world.activate(e);
        self.world.motion_mut(e).apply_force(dt, f);
    }

    fn cargo_body(&self, cargo: u32) -> Option<Option<f32>> {
        match self.owner_bodies(cargo).first()? {
            BroadphaseHandle::Entity(b) => Some(Some(self.world.motion(*b).mass())),
            BroadphaseHandle::Phantom(_) => Some(None),
        }
    }

    fn push_cargo(&mut self, cargo: u32, dt: f32, f: [f32; 4]) {
        let Some(&BroadphaseHandle::Entity(b)) = self.owner_bodies(cargo).first() else { return };
        self.world.activate(b);
        self.world.motion_mut(b).apply_force(dt, f);
    }

    fn cargo_velocity(&self, cargo: u32) -> [f32; 3] {
        match self.owner_bodies(cargo).first() {
            Some(&BroadphaseHandle::Entity(b)) => self.world.motion(b).linear_velocity().to_array(),
            _ => [0.0; 3],
        }
    }

    /// `0x41D730` (its body behind the slot `[0x24550C8]` is not read): the velocity set on the link's body.
    fn set_cargo_velocity(&mut self, cargo: u32, v: [f32; 3]) {
        let Some(&BroadphaseHandle::Entity(b)) = self.owner_bodies(cargo).first() else { return };
        self.world.motion_mut(b).set_linear_velocity([v[0], v[1], v[2], 0.0]);
    }

    /// Vtable `+0xC0`: `0x772570` (yes) in every class read but the dynamic prop's `0x43D020`, which says no only when
    /// `[0xDFBD75]` is 1 and the owner's `+0x132` is set; that byte is 0 in all five captures (`ws-release1/w5_dfbd75.txt`).
    fn cargo_can_winch(&self, cargo: u32) -> Option<bool> {
        (!self.game.links.owner_links(cargo).is_empty()).then_some(true)
    }

    /// `0x44312D`–`0x4432BE`: the cargo's owner (`0x432740`); its `ConnectPoint` rows (`0x649440`, `0x6499F0` on
    /// `0xDF7708`) are not read, so neither the refusal of type `0xD2111B26` nor a node is found, and the hang is the box
    /// face's ([`CableWorld::box_face`]); its first link (`+0xF4`) with a body (`0x41D1C0`); the hook's place
    /// (`0x443620`); the link's serial and the owner's group.
    fn cargo_hold(&mut self, cargo: u32) -> Result<Option<CargoHold>, String> {
        let owner = self.owner_bodies(cargo);
        let Some(&first) = owner.first() else { return Ok(None) };
        self.game.note_unported("0x443147, 0x4431D4: a winch cargo's ConnectPoint rows (container 0xDF7708) are not read; the hang is the box face's (0x4450B0)".to_string());
        let BroadphaseHandle::Entity(body) = first else { return Ok(None) };
        let hook = match self.hook_body() {
            Some(h) => self.world.motion(h).translation,
            None => [0.0; 4],
        };
        let hang = self.box_face(&owner, body, [hook[0], hook[1], hook[2]])?;
        let serial = self.game.links.serial(first)?;
        let group = self.game.units.get(&u64::from(cargo)).and_then(|u| u.group).ok_or_else(|| format!("0x4433A9: the winch cargo 0x{cargo:08X}'s owner +0x16 is not held (an owner the port built with no group slots)"))?;
        Ok(Some(CargoHold { hang, serial, group }))
    }

    /// `+0xC4` set (`0x44341B`) or cleared (`0x4434B9`); on the clear the owner's `+0x24` (`0x4302F0`) wakes each body of
    /// its links (`0x8DDAC0`). A car's mass property arm (`0x4434CE`–`0x44358A`, kind 2) is not ported.
    fn set_winched(&mut self, cargo: u32, on: bool) {
        if on {
            self.game.winched.insert(cargo);
            return;
        }
        self.game.winched.remove(&cargo);
        for h in self.owner_bodies(cargo) {
            if let BroadphaseHandle::Entity(b) = h {
                self.world.activate(b);
            }
        }
        if self.game.links.owner_links(cargo).first().and_then(|&h| self.game.links.get_handle(h)).is_some_and(|l| l.owner.type_id == CAR_KIND) {
            self.game.note_unported("0x4434CE: the winch detach's car arm (property 0x2006 on each link's body, 0x8DC8B0 / 0x8DC7A0) is not ported".to_string());
        }
    }

    fn unported(&mut self, what: &str) {
        self.game.note_unported(what.to_string());
    }
}

impl HavokGame {
    /// The winch owners' per-frame update (vtable `+4`, `0x442C50`) after the owners' updates, each on its cable.
    pub fn winch_updates(&mut self, world: &mut HavokWorld, dt: f32) -> Result<(), String> {
        let winches = self.winches.clone();
        let guids: Vec<u32> = winches.borrow().owners.keys().copied().collect();
        for guid in guids {
            let mut w = winches.borrow_mut();
            let Winches { owners, events } = &mut *w;
            let Some(winch) = owners.get_mut(&guid) else { continue };
            winch.update(dt, &mut CableWorld { game: self, world, guid }, events)?;
        }
        Ok(())
    }

    /// The winch owner's command handler (vtable `+0x134`, `0x445830`) for one record of the helicopter ring addressed to
    /// its helicopter. A record for a guid with no winch owner goes nowhere, as the exe's dispatch finds no owner.
    pub fn winch_command(&mut self, world: &mut HavokWorld, rec: &mercs2_vehicle::CommandRecord) -> Result<(), String> {
        let winches = self.winches.clone();
        let mut w = winches.borrow_mut();
        let Winches { owners, events } = &mut *w;
        let Some(winch) = owners.get_mut(&rec.target) else { return Ok(()) };
        winch.message(rec.id, rec.payload, &mut CableWorld { game: self, world, guid: rec.target }, events)
    }

    /// `Object.AttachCargoToWinch` (`0x5D1FE0`) on the world: the winch owner of `heli` (pool `0x17BF8D8`; none, nothing);
    /// its hook's place (`0x443620`), and nothing while that is the zero vector `0x11766F0`; the cargo, at `cargo_at` by
    /// GetTransform `0x665AF0`, set at the hook less (0, top of its box + 0.3, 0) turned by its rotation
    /// (`0x5D20EF`–`0x5D21A4`: the box `0x4315F0`, `[0xB9B688]`, `0x824EF0`, SetTransform `0x6658B0`; its bodies move with
    /// it rigidly, INFERRED: what moves an owner's bodies on SetTransform is not read); then the attach `0x443100`.
    /// Answers where the cargo went, for the caller's SetTransform of its row.
    pub fn winch_attach(&mut self, world: &mut HavokWorld, cargo: u32, heli: u32, cargo_at: Option<(Vec3, Quat)>) -> Result<Option<Vec3>, String> {
        let winches = self.winches.clone();
        let mut w = winches.borrow_mut();
        let Winches { owners, events } = &mut *w;
        let Some(winch) = owners.get_mut(&heli) else {
            println!("[winch] Object.AttachCargoToWinch(0x{cargo:08X}, 0x{heli:08X}): no winch owner (0x4B2A50)");
            return Ok(None);
        };
        let hook = self.cables.get(&heli).and_then(|c| c.links.first()).map_or([0.0; 4], |l| world.motion(l.0).translation);
        if hook[0] == 0.0 && hook[1] == 0.0 && hook[2] == 0.0 {
            return Ok(None);
        }
        let mut placed = None;
        if let Some((pos, rot)) = cargo_at {
            let links = self.links.owner_links(cargo).to_vec();
            let top = if links.is_empty() { 0.0 } else { world.object_box(&links, false)[4] };
            let out = rot * Vec3::new(0.0, -0.0 - (top + mercs2_vehicle::winch::HANG_GAP), 0.0);
            let to = Vec3::new(hook[0] + out.x, out.y + hook[1], out.z + hook[2]);
            for h in links {
                if let BroadphaseHandle::Entity(b) = h {
                    let (bp, bq) = world.motion(b).transform();
                    let np = to + (bp - pos);
                    world.activate(b);
                    world.motion_mut(b).set_position_and_rotation([np.x, np.y, np.z, 0.0], bq.to_array());
                }
            }
            placed = Some(to);
        }
        if let Err(why) = winch.attach(cargo, &mut CableWorld { game: self, world, guid: heli }, events)? {
            println!("[winch] Object.AttachCargoToWinch(0x{cargo:08X}, 0x{heli:08X}): refused by 0x443100 ({why:?})");
        }
        Ok(placed)
    }

    /// `Object.DetachCargoFromWinch` (`0x5D21C0`): the detach `0x443450` of `heli`'s winch owner.
    pub fn winch_detach(&mut self, world: &mut HavokWorld, heli: u32) -> Result<(), String> {
        let winches = self.winches.clone();
        let mut w = winches.borrow_mut();
        let Winches { owners, events } = &mut *w;
        let Some(winch) = owners.get_mut(&heli) else { return Ok(()) };
        winch.detach(&mut CableWorld { game: self, world, guid: heli }, events)
    }

    /// Whether the physics owner `guid`'s `+0xC4` is set (a winch hangs it).
    pub fn winched(&self, guid: u32) -> bool {
        self.winched.contains(&guid)
    }

    /// The cable of the helicopter `guid` out of the world with its helicopter: the release, every link off, the hook's
    /// render object gone.
    pub(super) fn drop_cable(&mut self, world: &mut HavokWorld, guid: u32) {
        if !self.cables.contains_key(&guid) {
            return;
        }
        let mut c = CableWorld { game: self, world, guid };
        c.release();
        while !c.cable().links.is_empty() {
            c.remove_last_link();
        }
        c.drop_hook();
        self.cables.remove(&guid);
    }

    /// Each winch hook's key and its body's place, the hook's RuntimeSceneObject frame written from the body (INFERRED:
    /// the writer of the hook's frame in the exe is not read; `0x442C50` and the owner's `+0xC8`, `ret 4`, do not write it).
    pub fn winch_hooks(&self, world: &HavokWorld) -> Vec<(u32, Vec3, Quat)> {
        let mut out = Vec::new();
        for c in self.cables.values() {
            let Some(&(e, _)) = c.links.first() else { continue };
            if c.hook_key == 0 {
                continue;
            }
            let (p, q) = world.motion(e).transform();
            if let Some(guids) = &self.guids {
                if let Some(r) = guids.borrow_mut().runtime_scene_mut(c.hook_key) {
                    r.pos = p.to_array();
                    r.quat = q.to_array();
                    r.stamp = r.stamp.wrapping_add(1);
                }
            }
            out.push((c.hook_key, p, q));
        }
        out
    }

    /// What the pilot's record update `0x5561F0` reads of the winch owner of `heli` and of its cargo: the hook's place
    /// and velocity are link 0's body's (`0x443620`; the owner's `+0x4C`, `0x430400`), the zero vector with no link.
    pub fn winch_facts(&self, world: &HavokWorld, heli: u32) -> Option<crate::ai::heli::WinchFacts> {
        let w = self.winches.borrow();
        let winch = w.owners.get(&heli)?;
        let hook = self.cables.get(&heli).and_then(|c| c.links.first()).map(|l| l.0);
        let (hook_pos, hook_velocity) = match hook {
            Some(e) => (world.motion(e).transform().0, world.motion(e).linear_velocity()),
            None => (Vec3::ZERO, Vec3::ZERO),
        };
        let first = self.links.owner_links(winch.cargo).first().filter(|_| winch.cargo != 0).and_then(|&h| match h {
            BroadphaseHandle::Entity(b) => Some(b),
            BroadphaseHandle::Phantom(_) => None,
        });
        let load = first.and_then(|b| {
            let aabb = world.narrowphase.body(b).shape.as_ref()?.get_aabb(&IDENTITY_TRANSFORM, 0.0);
            Some(crate::ai::heli::Load {
                pos: world.motion(b).transform().0,
                velocity: world.motion(b).linear_velocity(),
                mass: world.motion(b).mass(),
                size: Vec3::new(aabb.max[0] - aabb.min[0], aabb.max[1] - aabb.min[1], aabb.max[2] - aabb.min[2]),
            })
        });
        Some(crate::ai::heli::WinchFacts { state: winch.state, length: winch.record.length, point: Vec3::from(winch.at), hook: hook_pos, hook_velocity, cargo: winch.cargo, load })
    }

    /// The cable of a helicopter put in the world with its winch owner.
    pub(super) fn add_cable(&mut self, guid: u32, hook: Option<HookModel>) {
        self.cables.entry(guid).or_insert_with(|| Cable::new(hook));
    }
}
