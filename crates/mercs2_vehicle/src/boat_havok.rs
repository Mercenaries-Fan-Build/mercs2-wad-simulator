//! A boat's place in the Havok world (`mercs2_physics::hkp::HavokWorld`): the handle of its rigid
//! body, the handle of the action its actor is, and the contact count its listener keeps.
//!
//! The boat owner builds one body through CreatePhysics and one action for it (owner slot 73,
//! `0x435660`, which ends in addAction `0x8DAE30`); the game's link on the body adds the action when
//! the body enters the world and wakes the body, a boat's link having its `+0x5A` set
//! ([`LINK_WAKES_ON_ADD`]). Sources: the notes repo's
//! [`islands_followup.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/islands_followup.md)
//! §5.3 and §8, and `step_and_integrate.md` §1.3 for the listener's count.
//!
//! In the world's step the action is applied with every other action of the active islands
//! (`FUN_008F2650`): [`BoatHavok::apply_action`] hands the actor the body's motion and the contact
//! count the listener (vtable `0xBAA310`, [`ContactPointCounter`]) kept in the last step's collide.

use mercs2_physics::hkp::body::WorldBody;
use mercs2_physics::hkp::{ContactPointCounter, HavokWorld, Motion, StepInfo};

use crate::boat::{Boat, BoatBody, BoatInput};

/// The game link's `+0x5A` on a boat's body: 1 on the three boats of the capture
/// `20261021_chris-jacobs-flying-winch` and on the boat of `20261103_new-game-first-mission-start`
/// (`n9/game/gate_activation.py`), so the link's entity-added callback `0x41C190` wakes the body in
/// the add. Its writer for the boat is `0x435639`; the value is the captures'.
pub const LINK_WAKES_ON_ADD: bool = true;

/// A boat's body and action in the Havok world, and the contact count its listener keeps.
pub struct BoatHavok {
    /// The handle of the boat's rigid body.
    pub body: usize,
    /// The handle of the boat's action, whose one entity is the body.
    pub action: usize,
    /// A clone of the counter the boat's body holds as its contact listener.
    contacts: ContactPointCounter,
}

impl BoatHavok {
    /// The boat's body as an entity of `world`, outside it until it is added, and the action on it.
    /// `boat.body` is the boat's rigid body without listeners; the boat's contact listener
    /// (`0x446460`: a [`ContactPointCounter`], process-contact delay 0) is added here.
    pub fn new(world: &mut HavokWorld, boat: WorldBody) -> BoatHavok {
        let WorldBody { mut body, shape, collision_filter_info, quality_type } = boat;
        let contacts = ContactPointCounter::default();
        body.process_contact_callback_delay = 0;
        body.contact_listeners.push(Box::new(contacts.clone()));
        let body = world.create_entity(body, shape, collision_filter_info, quality_type);
        let action = world.create_action(vec![body]);
        BoatHavok { body, action, contacts }
    }

    /// The boat listener's count (`+0x18`): the contact points on the boat's body now.
    pub fn contact_points(&self) -> i32 {
        self.contacts.count()
    }

    /// The boat's action in the world's step: the listener's count as the actor's contact count, then
    /// the actor's `applyAction` (`FUN_00447260`) on the body ([`WorldBoatBody`]).
    pub fn apply_action(&self, boat: &mut Boat, input: &BoatInput, world: &mut HavokWorld, info: &StepInfo) -> Result<(), String> {
        let count = self.contacts.count();
        boat.drive.contacts = u32::try_from(count).map_err(|_| format!("the boat's contact listener counts {count} points"))?;
        boat.apply_action(&mut WorldBoatBody { world, body: self.body }, input, info)
    }
}

/// The body `body` of `world` as the boat action's body: the wake `FUN_008DDA50` is the world's
/// activate, and the five motion slots are the body's motion's.
pub struct WorldBoatBody<'a> {
    pub world: &'a mut HavokWorld,
    pub body: usize,
}

impl BoatBody for WorldBoatBody<'_> {
    fn motion(&self) -> &Motion {
        self.world.motion(self.body)
    }
    fn wake(&mut self) {
        self.world.activate(self.body);
    }
    fn set_linear_velocity(&mut self, v: [f32; 4]) {
        self.world.motion_mut(self.body).set_linear_velocity(v);
    }
    fn set_angular_velocity(&mut self, w: [f32; 4]) {
        self.world.motion_mut(self.body).set_angular_velocity(w);
    }
    fn apply_linear_impulse(&mut self, impulse: [f32; 4]) {
        self.world.motion_mut(self.body).apply_linear_impulse(impulse);
    }
    fn apply_point_impulse(&mut self, impulse: [f32; 4], point: [f32; 4]) {
        self.world.motion_mut(self.body).apply_point_impulse(impulse, point);
    }
    fn apply_angular_impulse(&mut self, impulse: [f32; 4]) {
        self.world.motion_mut(self.body).apply_angular_impulse(impulse);
    }
}
