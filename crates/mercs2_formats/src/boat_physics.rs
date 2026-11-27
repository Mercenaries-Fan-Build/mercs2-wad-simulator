//! The `_BoatPhysics` component — a boat template's 65 handling fields — read by field name through
//! its `schm`, as the executable's loader reads it (`FUN_006584A0`).

use std::collections::BTreeMap;

use crate::hash::pandemic_hash_m2;
use crate::schema::FieldValue;
use crate::worldentity::{Payload, WorldEntity};

/// The `_BoatPhysics` component class.
pub const CLASS: &str = "_BoatPhysics";

/// One `_BoatPhysics` record. Each field is the schema field of the same name in CamelCase
/// (`max_speed_reverse` is `MaxSpeedReverse`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoatPhysics {
    pub mass: f32,
    /// km/h.
    pub max_speed: f32,
    /// km/h.
    pub max_speed_reverse: f32,
    pub steering: f32,
    pub water_drag_side: f32,
    pub water_drag_fwd: f32,
    pub water_drag_up: f32,
    pub ang_damp_yaw: f32,
    pub out_of_water_gravity_factor_up: f32,
    pub out_of_water_gravity_factor_down: f32,
    pub engine_torque_multi_at_collision: f32,
    pub hull_friction: f32,
    pub ang_damp_roll: f32,
    pub ang_damp_pitch: f32,
    pub brake_drag: f32,
    pub no_speed_steering: f32,
    pub low_speed_steering: f32,
    /// km/h.
    pub low_speed_limit: f32,
    pub high_speed_steer_loss: f32,
    pub steer_inertia: f32,
    pub steer_no_input_inertia: f32,
    pub air_ctrl_steering: f32,
    pub engine_torque: f32,
    pub engine_reverse_torque: f32,
    pub engine_inertia: f32,
    /// `EngineTorqueRatio0` … `EngineTorqueRatio3`.
    pub engine_torque_ratio: [f32; 4],
    /// `EngineTorquePos1`, `EngineTorquePos2`.
    pub engine_torque_pos: [f32; 2],
    /// Radians.
    pub roll_from_turning: f32,
    pub roll_inertia: f32,
    /// Radians.
    pub pitch_from_acceleration: f32,
    pub pitch_up_speed: f32,
    pub pitch_down_inertia: f32,
    pub spring_lo_speed_start_offset: f32,
    pub spring_lo_speed_end_offset: f32,
    pub spring_hi_speed_start_offset: f32,
    pub spring_hi_speed_end_offset: f32,
    pub spring_lo_speed_strength: f32,
    pub spring_hi_speed_strength: f32,
    pub spring_lo_speed_dampening: f32,
    pub spring_hi_speed_dampening: f32,
    pub hand_brake_inertia: f32,
    pub hand_brake_steer_boost: f32,
    pub hand_brake_anti_side_drag: f32,
    pub hand_brake_momentum_keep: f32,
    pub shallow_depth: f32,
    pub shallow_lin_damp: f32,
    /// The PC executable's loader asks for `fShallowAngDamp` (`0xBC80BC`), which the schema does not
    /// have, and takes 0: this field does nothing on PC.
    pub shallow_ang_damp: f32,
    pub spring_water_smoothing: f32,
    pub collision_stabilization: f32,
    pub center_of_mass_offset: [f32; 3],
    /// A model node's name hash, 0 for none.
    pub vis_rudder_bone: u32,
    pub vis_rudder_max_angle: f32,
    pub vis_rudder_inertia: f32,
    pub wake_offset: [f32; 3],
    pub wake_rate: f32,
    pub wake_speed: f32,
    pub wake_life_time: f32,
    pub wake_size: f32,
    pub num_samples_per_spring_x: u32,
    pub num_samples_per_spring_z: u32,
    pub flip_on_land_enable: bool,
}

/// The fields of one record by name.
struct Named<'a> {
    keys: &'a [u32],
    values: Vec<(u32, FieldValue)>,
}

impl Named<'_> {
    fn get(&self, name: &str) -> Result<FieldValue, String> {
        let hash = pandemic_hash_m2(name);
        self.values
            .iter()
            .find(|(k, _)| *k == hash)
            .map(|(_, v)| *v)
            .ok_or_else(|| format!("{CLASS}: keys {:08X?}: the schema has no field {name}", self.keys))
    }

    fn num(&self, name: &str) -> Result<f32, String> {
        match self.get(name)? {
            FieldValue::F32(v) => Ok(v),
            other => Err(format!("{CLASS}: keys {:08X?}: {name} is {other:?}, not a float", self.keys)),
        }
    }

    fn vec3(&self, name: &str) -> Result<[f32; 3], String> {
        match self.get(name)? {
            FieldValue::Vec3(v) => Ok(v),
            other => Err(format!("{CLASS}: keys {:08X?}: {name} is {other:?}, not three floats", self.keys)),
        }
    }

    fn word(&self, name: &str) -> Result<u32, String> {
        match self.get(name)? {
            FieldValue::U32(v) => Ok(v),
            other => Err(format!("{CLASS}: keys {:08X?}: {name} is {other:?}, not a word", self.keys)),
        }
    }
}

/// Every template's `_BoatPhysics` record, by template key. A key with two records, a record that is
/// not fixed-size, or a field the schema lacks or types otherwise, is an error.
pub fn template_boat_physics(we: &WorldEntity) -> Result<BTreeMap<u32, BoatPhysics>, String> {
    let mut out = BTreeMap::new();
    for c in we.groups_of(CLASS) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{CLASS}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let f = Named { keys: &r.keys, values: c.schema.read_payload(b) };
            let boat = BoatPhysics {
                mass: f.num("Mass")?,
                max_speed: f.num("MaxSpeed")?,
                max_speed_reverse: f.num("MaxSpeedReverse")?,
                steering: f.num("Steering")?,
                water_drag_side: f.num("WaterDragSide")?,
                water_drag_fwd: f.num("WaterDragFwd")?,
                water_drag_up: f.num("WaterDragUp")?,
                ang_damp_yaw: f.num("AngDampYaw")?,
                out_of_water_gravity_factor_up: f.num("OutOfWaterGravityFactorUp")?,
                out_of_water_gravity_factor_down: f.num("OutOfWaterGravityFactorDown")?,
                engine_torque_multi_at_collision: f.num("EngineTorqueMultiAtCollision")?,
                hull_friction: f.num("HullFriction")?,
                ang_damp_roll: f.num("AngDampRoll")?,
                ang_damp_pitch: f.num("AngDampPitch")?,
                brake_drag: f.num("BrakeDrag")?,
                no_speed_steering: f.num("NoSpeedSteering")?,
                low_speed_steering: f.num("LowSpeedSteering")?,
                low_speed_limit: f.num("LowSpeedLimit")?,
                high_speed_steer_loss: f.num("HighSpeedSteerLoss")?,
                steer_inertia: f.num("SteerInertia")?,
                steer_no_input_inertia: f.num("SteerNoInputInertia")?,
                air_ctrl_steering: f.num("AirCtrlSteering")?,
                engine_torque: f.num("EngineTorque")?,
                engine_reverse_torque: f.num("EngineReverseTorque")?,
                engine_inertia: f.num("EngineInertia")?,
                engine_torque_ratio: [
                    f.num("EngineTorqueRatio0")?,
                    f.num("EngineTorqueRatio1")?,
                    f.num("EngineTorqueRatio2")?,
                    f.num("EngineTorqueRatio3")?,
                ],
                engine_torque_pos: [f.num("EngineTorquePos1")?, f.num("EngineTorquePos2")?],
                roll_from_turning: f.num("RollFromTurning")?,
                roll_inertia: f.num("RollInertia")?,
                pitch_from_acceleration: f.num("PitchFromAcceleration")?,
                pitch_up_speed: f.num("PitchUpSpeed")?,
                pitch_down_inertia: f.num("PitchDownInertia")?,
                spring_lo_speed_start_offset: f.num("SpringLoSpeedStartOffset")?,
                spring_lo_speed_end_offset: f.num("SpringLoSpeedEndOffset")?,
                spring_hi_speed_start_offset: f.num("SpringHiSpeedStartOffset")?,
                spring_hi_speed_end_offset: f.num("SpringHiSpeedEndOffset")?,
                spring_lo_speed_strength: f.num("SpringLoSpeedStrength")?,
                spring_hi_speed_strength: f.num("SpringHiSpeedStrength")?,
                spring_lo_speed_dampening: f.num("SpringLoSpeedDampening")?,
                spring_hi_speed_dampening: f.num("SpringHiSpeedDampening")?,
                hand_brake_inertia: f.num("HandBrakeInertia")?,
                hand_brake_steer_boost: f.num("HandBrakeSteerBoost")?,
                hand_brake_anti_side_drag: f.num("HandBrakeAntiSideDrag")?,
                hand_brake_momentum_keep: f.num("HandBrakeMomentumKeep")?,
                shallow_depth: f.num("ShallowDepth")?,
                shallow_lin_damp: f.num("ShallowLinDamp")?,
                shallow_ang_damp: f.num("ShallowAngDamp")?,
                spring_water_smoothing: f.num("SpringWaterSmoothing")?,
                collision_stabilization: f.num("CollisionStabilization")?,
                center_of_mass_offset: f.vec3("CenterOfMassOffset")?,
                vis_rudder_bone: f.word("VisRudderBone")?,
                vis_rudder_max_angle: f.num("VisRudderMaxAngle")?,
                vis_rudder_inertia: f.num("VisRudderInertia")?,
                wake_offset: f.vec3("WakeOffset")?,
                wake_rate: f.num("WakeRate")?,
                wake_speed: f.num("WakeSpeed")?,
                wake_life_time: f.num("WakeLifeTime")?,
                wake_size: f.num("WakeSize")?,
                num_samples_per_spring_x: f.word("NumSamplesPerSpringX")?,
                num_samples_per_spring_z: f.word("NumSamplesPerSpringZ")?,
                flip_on_land_enable: f.word("FlipOnLandEnable")? != 0,
            };
            for &k in &r.keys {
                if out.insert(k, boat).is_some() {
                    return Err(format!("{CLASS}: template 0x{k:08X} has two records"));
                }
            }
        }
    }
    Ok(out)
}
