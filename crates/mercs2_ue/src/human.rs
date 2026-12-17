//! A character on foot: what the game's data says of how it moves and which clips it moves in.
//!
//! A character template carries a `_HumanPhysics` record of 33 named floats: its capsule, its
//! speeds, its jump. The Upright stance has a walk, a jog, a run and a sprint, each a logical handle
//! the template's animation identity resolves to a clip ([`crate::anim`]).
//!
//! The record's four speeds and the four clips are one ladder. Each clip carries its root at a
//! steady speed, and that speed is about its tier's: for `mattias` the clips move at 1.55, 4.13, 5.42
//! and 10.33 m/s and the record says 1.5, 4.5, 5.5 and 10. So the handle the engine calls "run" is the
//! record's *jog*, "sprint" its *run* and "full sprint" its *sprint*.
//!
//! The record is the speed, not the clip: `jen`'s record says 2, 5, 7 and 12 m/s over clips that
//! stride at 1.55, 4.65, 6.97 and 10.33, so a clip has to be played faster or slower to keep step
//! (the rule the game scales it by is not decoded; [`Gait::root_speed`] is what a caller needs to
//! scale it itself).
//!
//! The record has no units. Lengths are taken as metres and speeds as metres a second, from the
//! values (a 1.8 m capsule, a non-player's gravity of 9.8) and from the clips' root speeds agreeing
//! with the speed fields.

use crate::data::Game;
use crate::space;
use mercs2_engine::anim::select::{UPRIGHT_FULL_SPRINT_HANDLE, UPRIGHT_IDLE_HANDLE, UPRIGHT_RUN_HANDLE, UPRIGHT_SPRINT_HANDLE, UPRIGHT_WALK_HANDLE};
use mercs2_engine::game_world::load_clips_for_rig;
use mercs2_engine::model::Model;
use mercs2_formats::anim_select::{LookupKey, EQUIPMENT_BARE};
use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::schema::FieldValue;
use mercs2_formats::worldentity::{Value, WorldEntity};

/// A template by its name.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Template {
    pub key: u32,
    /// Its `ModelName`; 0 when it has none.
    pub model: u32,
    /// [`crate::data::ARCHETYPE_PROP`], `_VEHICLE` or `_CHARACTER`.
    pub archetype: u32,
}

/// A character template's `_HumanPhysics` record, in its field order. Lengths in Unreal units,
/// speeds in units a second, angles in degrees; the rest are the record's own numbers.
///
/// The template's `HumanAnimationSystem` holds two more speeds, `MinUprightJogSpeed` and
/// `MinUprightRunSpeed` (2 and 4 m/s for `mattias`). What the game compares with them is not
/// decoded: `mattias`'s jog is 4.5, above his "minimum run speed". They are not handed over.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Movement {
    pub mass: f32,
    pub capsule_radius: f32,
    pub capsule_height: f32,
    pub capsule_crouch_height: f32,
    pub static_friction: f32,
    pub dynamic_friction: f32,
    pub character_strength: f32,
    pub jump_height: f32,
    pub walk_speed: f32,
    pub jog_speed: f32,
    pub run_speed: f32,
    pub sprint_speed: f32,
    pub swim_walk_speed: f32,
    pub swim_jog_speed: f32,
    pub swim_run_speed: f32,
    pub swim_sprint_speed: f32,
    pub carry_walk_speed: f32,
    pub carry_jog_speed: f32,
    pub crouch_walk_speed: f32,
    pub max_air_speed: f32,
    pub max_fall_speed: f32,
    /// Degrees a second.
    pub max_rotation_speed: f32,
    /// Units a second squared.
    pub gravity: f32,
    /// Degrees.
    pub impassable_slope_angle: f32,
    pub fall_distance_light: f32,
    pub fall_distance_heavy: f32,
    pub fall_distance_death: f32,
    pub fall_damage_light: f32,
    pub fall_damage_heavy: f32,
    pub stagger_cooldown: f32,
    pub stagger_reset_seconds: f32,
    pub jump_grace_seconds: f32,
    pub toss_getup_seconds: f32,
}

/// What a `_HumanPhysics` field is measured in, as this library hands it over.
#[derive(Clone, Copy, PartialEq)]
enum Unit {
    /// Metres, or metres a second, or metres a second squared: times Unreal's units a metre.
    Length,
    /// As stored.
    Plain,
}

/// `_HumanPhysics`'s fields in schema order, each with its unit. The schema stores each name's hash.
const HUMAN_PHYSICS: [(&str, Unit); 33] = [
    ("Mass", Unit::Plain),
    ("ProxyCapsuleRadius", Unit::Length),
    ("ProxyCapsuleHeight", Unit::Length),
    ("ProxyCapsuleCrouchHeight", Unit::Length),
    ("StaticFriction", Unit::Plain),
    ("DynamicFriction", Unit::Plain),
    ("CharacterStrength", Unit::Plain),
    ("JumpHeight", Unit::Length),
    ("UprightWalkSpeed", Unit::Length),
    ("UprightJogSpeed", Unit::Length),
    ("UprightRunSpeed", Unit::Length),
    ("UprightSprintSpeed", Unit::Length),
    ("SwimWalkSpeed", Unit::Length),
    ("SwimJogSpeed", Unit::Length),
    ("SwimRunSpeed", Unit::Length),
    ("SwimSprintSpeed", Unit::Length),
    ("CarryWalkSpeed", Unit::Length),
    ("CarryJogSpeed", Unit::Length),
    ("CrouchWalkSpeed", Unit::Length),
    ("MaxAirSpeed", Unit::Length),
    ("MaxFallSpeed", Unit::Length),
    ("MaxRotationSpeed", Unit::Plain),
    ("Gravity", Unit::Length),
    ("ImpassableSlopeAngle", Unit::Plain),
    ("FallDistanceLight", Unit::Length),
    ("FallDistanceHeavy", Unit::Length),
    ("FallDistanceDeath", Unit::Length),
    ("FallDamageLight", Unit::Plain),
    ("FallDamageHeavy", Unit::Plain),
    ("StaggerCooldown", Unit::Plain),
    ("StaggerResetSeconds", Unit::Plain),
    ("JumpGraceSeconds", Unit::Plain),
    ("TossGetupSeconds", Unit::Plain),
];

/// One gait: its clip, and how fast the clip carries the character's root.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Gait {
    pub clip: u32,
    /// Units a second, steady over the clip.
    pub root_speed: f32,
}

/// The clips an unarmed character of a template stands and moves in.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Locomotion {
    pub idle: u32,
    pub walk: Gait,
    pub jog: Gait,
    pub run: Gait,
    pub sprint: Gait,
}

/// The clips an unarmed character leaves the ground, is in the air and lands in.
///
/// The game's `HumanStateTable` (`0xECE70371`) orders them: a take-off (`Upright.JumpTakeoffStationary`
/// or `...Moving`) goes to `Upright.Jump` as the character leaves the ground; that goes to
/// `InAir.Jump` when it completes, or to `InAir.Fall` when the character starts falling. Touching
/// the ground from a jump goes to `Upright.JumpLandStationary`, or `...Moving` when moving; from a
/// fall, always to the stationary landing. A landing goes to the idle when it completes. `in_air`
/// and `fall` loop (their `ActionTable` rows' Looping cell is TRUE); the others play once.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AirClips {
    pub takeoff_standing: u32,
    pub takeoff_moving: u32,
    pub jump: u32,
    pub in_air: u32,
    pub fall: u32,
    pub land_standing: u32,
    pub land_moving: u32,
}

/// The animation handles of [`AirClips`], in its field order: the `ActionTable` rows
/// `Upright.JumpTakeoffStationary`, `Upright.JumpTakeoffMoving`, `Upright.Jump`, `InAir.Jump`,
/// `InAir.Fall`, `Upright.JumpLandStationary`, `Upright.JumpLandMoving`.
const AIR_HANDLES: [u32; 7] = [0x5FBA_740F, 0xE420_6E46, 0x0EAD_0BA5, 0x40D0_2E97, 0x1ABF_5039, 0xD1F2_EE32, 0x42F2_AB41];

/// The on-foot camera: where its eye and the point it looks at are, by how far the view is tilted.
///
/// These numbers are the game's code, not its archives. The on-foot camera class of the PC exe
/// (v1.0, vtable `0x00BD2100`) keeps a pitch parameter `t` between 0 and 1 (`camera + 0x61C`; the
/// look input is added to it and it is clamped in `FUN_0071DC40`), and every frame evaluates two
/// quadratic Bezier curves at it (`FUN_0070CCA0`): one for the eye, one for the point looked at.
/// Each curve's three control points are copied from `.data`, the eye's from `0x00DFBE88` and the
/// look point's from `0x00DFBEAC`, as `(x, y, z)` in a frame that is `y` up and `z` behind the
/// character (the offset is turned by the camera's yaw plus pi). Every `x` is 0: the camera has no
/// shoulder offset.
///
/// So the camera does not orbit a point. At `t = 0` the eye is 3.5 above and 1.4 behind, looking
/// 47 degrees down at a point 2.0 up; at `t = 1` it is 0.5 above and 1.25 behind, looking 50 degrees
/// up at the same height; halfway it is 2.05 above and 2.16 behind, looking 7.9 degrees down.
///
/// The numbers have no units in the exe and the frame's origin is not read. They are taken as
/// metres from the character's feet because one frame captured from the running game with the
/// camera at rest (the eye 2.09 m above and 2.16 m behind the hero's spawn point, looking 7.5
/// degrees down) lies on the curves at their middle.
///
/// The same class has more tables this does not hand over: one it uses crouched (`0x00DFBED0`),
/// and others whose conditions are not decoded.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OnFootCamera {
    /// The eye's three control points, each `[behind, above]` the character's feet, in units.
    pub eye: [[f32; 2]; 3],
    /// The looked-at point's three control points, the same way.
    pub look: [[f32; 2]; 3],
    /// The field of view in degrees with nothing in the hands (`0x00BEAE2C`, 0.95975 radians; the
    /// held weapon's `HumanCameraModifier` multiplies it). Whether it is measured top to bottom or
    /// side to side is not read.
    pub fov_degrees: f32,
    /// The pitch parameter the camera is taken to rest at: the middle, which is where the captured
    /// frame lies. What sets it in the game is not found.
    pub rest: f32,
}

/// The eye's control points at `0x00DFBE88`, `(x, y up, z behind)`.
const ON_FOOT_EYE: [[f32; 3]; 3] = [[0.0, 3.5, 1.4], [0.0, 2.1, 3.0], [0.0, 0.5, 1.25]];
/// The look point's control points at `0x00DFBEAC`.
const ON_FOOT_LOOK: [[f32; 3]; 3] = [[0.0, 2.0, 0.0], [0.0, 1.5, 0.0], [0.0, 2.0, 0.0]];
/// The dword at `0x00BEAE2C`.
const ON_FOOT_FOV_RADIANS: u32 = 0x3F75_B22C;

/// The on-foot camera of the game's code, converted.
pub fn on_foot_camera() -> OnFootCamera {
    let behind_above = |points: [[f32; 3]; 3]| points.map(|[_, up, behind]| [space::length(behind), space::length(up)]);
    OnFootCamera {
        eye: behind_above(ON_FOOT_EYE),
        look: behind_above(ON_FOOT_LOOK),
        fov_degrees: f32::from_bits(ON_FOOT_FOV_RADIANS).to_degrees(),
        rest: 0.5,
    }
}

impl OnFootCamera {
    /// The eye and the looked-at point at pitch parameter `t`, each `[behind, above]`.
    pub fn at(&self, t: f32) -> ([f32; 2], [f32; 2]) {
        let bezier = |p: &[[f32; 2]; 3]| {
            let (a, b, c) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t), t * t);
            [a * p[0][0] + b * p[1][0] + c * p[2][0], a * p[0][1] + b * p[1][1] + c * p[2][1]]
        };
        (bezier(&self.eye), bezier(&self.look))
    }
}

/// The one record of `class` the template `key` has, as its float fields by name hash.
fn floats_of(we: &WorldEntity, class: &str, key: u32) -> Result<Vec<(u32, f32)>, String> {
    let mut found = we.groups_of(class).flat_map(|c| c.records.iter().filter(|r| r.keys.contains(&key)).map(move |r| (c, r)));
    let (component, record) = found.next().ok_or_else(|| format!("template 0x{key:08X} has no {class} record"))?;
    if found.next().is_some() {
        return Err(format!("template 0x{key:08X} has more than one {class} record"));
    }
    let values = component.decode(&record.payload)?;
    if values.len() != component.schema.fields.len() {
        return Err(format!("{class}: a record of {} values against {} schema fields", values.len(), component.schema.fields.len()));
    }
    Ok(component
        .schema
        .fields
        .iter()
        .zip(values)
        .filter_map(|(field, value)| match value {
            Value::Field(FieldValue::F32(v)) => Some((field.name_hash, v)),
            _ => None,
        })
        .collect())
}

impl Game {
    /// The template named `name`, as the worldentity's `Name` records spell it (case is not told
    /// apart, as the game's name hash does not).
    pub fn template(&mut self, name: &str) -> Result<Template, String> {
        let (_, templates) = self.world_templates()?;
        let mut keys = templates.names.iter().filter(|(_, n)| n.eq_ignore_ascii_case(name)).map(|(k, _)| *k);
        let key = keys.next().ok_or_else(|| format!("no template is named {name:?}"))?;
        if keys.next().is_some() {
            return Err(format!("more than one template is named {name:?}"));
        }
        Ok(Template {
            key,
            model: templates.models.get(&key).copied().unwrap_or(0),
            archetype: match templates.archetypes.get(&key) {
                None | Some(mercs2_engine::spawn::Archetype::Prop) => crate::data::ARCHETYPE_PROP,
                Some(mercs2_engine::spawn::Archetype::Vehicle(_)) => crate::data::ARCHETYPE_VEHICLE,
                Some(mercs2_engine::spawn::Archetype::Character) => crate::data::ARCHETYPE_CHARACTER,
            },
        })
    }

    /// How a character of the template `key` moves on foot: its `_HumanPhysics` record. An error when
    /// the template has none, or the record's schema is not the 33 fields this knows by name.
    pub fn human_movement(&mut self, key: u32) -> Result<Movement, String> {
        let (we, _) = self.world_templates()?;
        let physics = floats_of(we, "_HumanPhysics", key)?;
        if physics.len() != HUMAN_PHYSICS.len() {
            return Err(format!("_HumanPhysics: {} float fields, not the {} known by name", physics.len(), HUMAN_PHYSICS.len()));
        }
        let mut fields = [0f32; 33];
        for (n, ((hash, value), (name, unit))) in physics.iter().zip(HUMAN_PHYSICS).enumerate() {
            if *hash != pandemic_hash_m2(name) {
                return Err(format!("_HumanPhysics: field {n} is 0x{hash:08X}, not {name}"));
            }
            if !value.is_finite() {
                return Err(format!("_HumanPhysics.{name} of template 0x{key:08X} is {value}"));
            }
            fields[n] = if unit == Unit::Length { space::length(*value) } else { *value };
        }
        let [mass, capsule_radius, capsule_height, capsule_crouch_height, static_friction, dynamic_friction, character_strength, jump_height, walk_speed, jog_speed, run_speed, sprint_speed, swim_walk_speed, swim_jog_speed, swim_run_speed, swim_sprint_speed, carry_walk_speed, carry_jog_speed, crouch_walk_speed, max_air_speed, max_fall_speed, max_rotation_speed, gravity, impassable_slope_angle, fall_distance_light, fall_distance_heavy, fall_distance_death, fall_damage_light, fall_damage_heavy, stagger_cooldown, stagger_reset_seconds, jump_grace_seconds, toss_getup_seconds] = fields;
        Ok(Movement {
            mass,
            capsule_radius,
            capsule_height,
            capsule_crouch_height,
            static_friction,
            dynamic_friction,
            character_strength,
            jump_height,
            walk_speed,
            jog_speed,
            run_speed,
            sprint_speed,
            swim_walk_speed,
            swim_jog_speed,
            swim_run_speed,
            swim_sprint_speed,
            carry_walk_speed,
            carry_jog_speed,
            crouch_walk_speed,
            max_air_speed,
            max_fall_speed,
            max_rotation_speed,
            gravity,
            impassable_slope_angle,
            fall_distance_light,
            fall_distance_heavy,
            fall_distance_death,
            fall_damage_light,
            fall_damage_heavy,
            stagger_cooldown,
            stagger_reset_seconds,
            jump_grace_seconds,
            toss_getup_seconds,
        })
    }

    /// The clips an unarmed character of the template `key` stands and moves in, on the skeleton of
    /// `model`: the Upright idle, and the four gaits with the speed each clip carries its root at.
    /// An error when the selection gives no one clip for a handle, or a clip does not bind to the
    /// model, or a gait's clip does not move its root.
    pub fn locomotion(&mut self, key: u32, model: u32) -> Result<Locomotion, String> {
        let what = |e: String| format!("locomotion of template 0x{key:08X} on model 0x{model:08X}: {e}");
        if self.humans.is_none() {
            self.humans = Some(mercs2_engine::game_world::HumanAnimData::load(&mut self.assets)?);
        }
        let humans = self.humans.as_ref().expect("loaded above");
        let lookup = LookupKey::new(humans.identity_of_key(key).map_err(what)?, EQUIPMENT_BARE);
        let handles = [UPRIGHT_IDLE_HANDLE, UPRIGHT_WALK_HANDLE, UPRIGHT_RUN_HANDLE, UPRIGHT_SPRINT_HANDLE, UPRIGHT_FULL_SPRINT_HANDLE];
        let mut clips = [0u32; 5];
        for (clip, handle) in clips.iter_mut().zip(handles) {
            *clip = humans.clip(handle, &lookup).map_err(what)?;
        }
        let loaded = Model::load(self.assets.base_mut(), model).map_err(what)?;
        let (_, _, _, stats) = loaded.flatten();
        let rig = stats.skin_data().rig;
        let nodes: Vec<u32> = rig.iter().map(|b| b.name_hash).collect();
        let bound = load_clips_for_rig(self.assets.base_mut(), &nodes, &clips[1..]);
        let mut gaits = [Gait::default(); 4];
        for ((gait, &clip), anim) in gaits.iter_mut().zip(&clips[1..]).zip(bound) {
            let anim = anim.ok_or_else(|| what(format!("clip 0x{clip:08X} is in no animation group that binds to the model")))?;
            let c = &anim.clip;
            // The root's travel on the ground over the clip, short of its last key, which is its first again.
            let over = c.duration * 0.999;
            let metres = mercs2_engine::pose::clip_root_speed(&rig, &c.sample_local(0.0), &c.sample_local(over), &anim.track_to_hier, anim.num_transform_tracks, over);
            if !(metres.is_finite() && metres > 0.0) {
                return Err(what(format!("clip 0x{clip:08X} carries its root at {metres} m/s")));
            }
            *gait = Gait { clip, root_speed: space::length(metres) };
        }
        Ok(Locomotion { idle: clips[0], walk: gaits[0], jog: gaits[1], run: gaits[2], sprint: gaits[3] })
    }

    /// The clips an unarmed character of the template `key` jumps, falls and lands in, on the
    /// skeleton of `model`. An error when the selection gives no one clip for a handle, or a clip is
    /// in no animation group that binds to the model.
    pub fn air_clips(&mut self, key: u32, model: u32) -> Result<AirClips, String> {
        let what = |e: String| format!("air clips of template 0x{key:08X} on model 0x{model:08X}: {e}");
        if self.humans.is_none() {
            self.humans = Some(mercs2_engine::game_world::HumanAnimData::load(&mut self.assets)?);
        }
        let humans = self.humans.as_ref().expect("loaded above");
        let lookup = LookupKey::new(humans.identity_of_key(key).map_err(what)?, EQUIPMENT_BARE);
        let mut clips = [0u32; 7];
        for (clip, handle) in clips.iter_mut().zip(AIR_HANDLES) {
            *clip = humans.clip(handle, &lookup).map_err(what)?;
        }
        let loaded = Model::load(self.assets.base_mut(), model).map_err(what)?;
        let (_, _, _, stats) = loaded.flatten();
        let nodes: Vec<u32> = stats.skin_data().rig.iter().map(|b| b.name_hash).collect();
        for (&clip, bound) in clips.iter().zip(load_clips_for_rig(self.assets.base_mut(), &nodes, &clips)) {
            if bound.is_none() {
                return Err(what(format!("clip 0x{clip:08X} is in no animation group that binds to the model")));
            }
        }
        let [takeoff_standing, takeoff_moving, jump, in_air, fall, land_standing, land_moving] = clips;
        Ok(AirClips { takeoff_standing, takeoff_moving, jump, in_air, fall, land_standing, land_moving })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The curves pass through the one frame captured from the running game: with the camera at
    /// rest the eye was 2.09 m above and 2.16 m behind the hero's spawn point, looking 7.5 degrees
    /// down. A straight blend through the middle control point would put the eye 3.0 m behind.
    #[test]
    fn the_on_foot_camera_rests_where_the_running_game_was_seen_to() {
        assert!(ON_FOOT_EYE.iter().chain(&ON_FOOT_LOOK).all(|p| p[0] == 0.0), "a control point is off to one side");
        let camera = on_foot_camera();
        let (eye, look) = camera.at(camera.rest);
        assert!((eye[0] - 216.0).abs() < 1.0 && (eye[1] - 209.0).abs() < 5.0, "{eye:?}");
        let down = ((eye[1] - look[1]) / (eye[0] - look[0])).atan().to_degrees();
        assert!((down - 7.5).abs() < 0.5, "{down}");
        assert!((camera.fov_degrees - 55.0).abs() < 0.02, "{}", camera.fov_degrees);
    }

    /// The view tilts one way all along the curve, from steeply down to steeply up.
    #[test]
    fn the_on_foot_camera_tilts_one_way_from_end_to_end() {
        let camera = on_foot_camera();
        let pitch = |t: f32| {
            let (eye, look) = camera.at(t);
            ((look[1] - eye[1]) / (eye[0] - look[0])).atan().to_degrees()
        };
        let steps: Vec<f32> = (0..=100).map(|i| pitch(i as f32 / 100.0)).collect();
        assert!(steps.windows(2).all(|w| w[0] < w[1]), "{steps:?}");
        assert!((steps[0] + 47.0).abs() < 0.5 && (steps[100] - 50.2).abs() < 0.5, "{} to {}", steps[0], steps[100]);
    }
}
