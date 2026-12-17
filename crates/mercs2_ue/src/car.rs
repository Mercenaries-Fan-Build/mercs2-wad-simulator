//! A car: its tuning record and its wheels.
//!
//! A wheeled vehicle's template carries one `_CarPhysicsV2` record of 97 named fields (one of them
//! three floats) and one `_CarWheel` record a wheel. The game's car code reads every field by its
//! name (`FUN_00658F60`, pc-v10), so the names are the game's own.
//!
//! What the numbers mean is the game's car model, not a general one (its gearbox, torque curve,
//! steering and suspension; the crate's README has the formulas). The units this hands over:
//!
//! * `MaxSpeed`, `ReverseMaxSpeed` and `LowSpeedLimit` are kilometres an hour in the record (the
//!   game multiplies the chassis speed by 3.6 before comparing) and are handed over in units a
//!   second;
//! * the wheel radius and the suspension lengths are metres, handed over in units;
//! * `SteerMaxAngle` is radians (it goes to the wheel's yaw matrix as stored), handed over in
//!   degrees;
//! * `CenterOfMassOffset` is an offset in the model's space, converted as a direction of that
//!   length;
//! * everything else is as stored: `Mass`, `EngineTorque`, the spring strength and damping (both
//!   per unit of mass), the gear ratios, the engine speeds in revolutions a minute.

use crate::data::Game;
use crate::space;
use mercs2_engine::model::Model;
use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::schema::FieldValue;
use mercs2_formats::worldentity::{Value, WorldEntity};

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    /// As stored.
    Plain,
    /// Metres.
    Length,
    /// Kilometres an hour.
    Speed,
    /// Radians.
    Angle,
    /// Three floats: an offset in the model's space, in metres.
    Offset,
}

use Unit::{Angle, Length, Offset, Plain, Speed};

/// The fields of `_CarPhysicsV2` in schema order.
const FIELDS: [(&str, Unit); 97] = [
    ("Mass", Plain),
    ("SteerMaxAngle", Angle),
    ("SteerMaxVisualAngle", Plain),
    ("SteerSpeed", Plain),
    ("SteeringInertia", Plain),
    ("SteerNoInputInertia", Plain),
    ("SteerDiffSignInertia", Plain),
    ("LowSpeedSteerSpeed", Plain),
    ("LowSpeedLimit", Speed),
    ("HighSpeedSteerLoss", Plain),
    ("HighSpeedSteerLossBrakeMulti", Plain),
    ("HighSpeedSteerLossNoThrottleMulti", Plain),
    ("LinearDampening", Plain),
    ("AngDampeningX", Plain),
    ("AngDampeningY", Plain),
    ("AngDampeningZ", Plain),
    ("MaxSpeed", Speed),
    ("EngineTorque", Plain),
    ("HiSpeedGrip", Plain),
    ("ReverseMaxSpeed", Speed),
    ("FrontWheelRadius", Length),
    ("FrontWheelSuspStrength", Plain),
    ("FrontWheelSuspDamp", Plain),
    ("FrontWheelSuspExpLength", Length),
    ("FrontWheelSuspCmpLength", Length),
    ("FrontWheelFrictionFwd", Plain),
    ("FrontWheelFrictionSide", Plain),
    ("FrontEmergencyBrake", Plain),
    ("FrontBrake", Plain),
    ("FrontRev180FrictionMulti", Plain),
    ("RearWheelRadius", Length),
    ("RearWheelSuspStrength", Plain),
    ("RearWheelSuspDamp", Plain),
    ("RearWheelSuspExpLength", Length),
    ("RearWheelSuspCmpLength", Length),
    ("RearWheelFrictionFwd", Plain),
    ("RearWheelFrictionSide", Plain),
    ("RearEmergencyBrake", Plain),
    ("RearBrake", Plain),
    ("RearRev180FrictionMulti", Plain),
    ("GearRatioPrimary", Plain),
    ("GearRatioReverse", Plain),
    ("GearRatio1", Plain),
    ("GearRatio2", Plain),
    ("GearRatio3", Plain),
    ("GearRatio4", Plain),
    ("GearRatio5", Plain),
    ("GearTorqueMultiReverse", Plain),
    ("GearTorqueMulti1", Plain),
    ("GearTorqueMulti2", Plain),
    ("GearTorqueMulti3", Plain),
    ("GearTorqueMulti4", Plain),
    ("GearTorqueMulti5", Plain),
    ("GearMaxRPM", Plain),
    ("GearMinRPM", Plain),
    ("GearOptRPM", Plain),
    ("GearUpshiftRPM", Plain),
    ("GearDownshiftRPM", Plain),
    ("GearSlipRPM", Plain),
    ("TorqueFactorAtMinRPM", Plain),
    ("torqueFactorAtMaxRPM", Plain),
    ("ClutchDelayTime", Plain),
    ("RearToFrontTorqueDistrib", Plain),
    ("DonutSidePower", Plain),
    ("DonutBoost", Plain),
    ("HandBrakeExtraBoost", Plain),
    ("GravityFactor", Plain),
    ("ExtraInvisibleSpringLength", Length),
    ("SuspSteerSwayAmp", Plain),
    ("InertiaTensorX", Plain),
    ("InertiaTensorY", Plain),
    ("InertiaTensorZ", Plain),
    ("CenterOfMassOffset", Offset),
    ("LowSpeedSteerBoost", Plain),
    ("BikeRollAngVelForMaxRoll", Plain),
    ("BikeRollAngleAtLoSpeed", Plain),
    ("BikeRollAngleAtHiSpeed", Plain),
    ("BikeRollAngleFromInput", Plain),
    ("BikeRollStabilityStrength", Plain),
    ("BikeWheeliePitch", Plain),
    ("BikeWheeliePitchStrengthUp", Plain),
    ("BikeWheeliePitchStrengthDown", Plain),
    ("BikeWheeliePitchHiSpeedRatio", Plain),
    ("BikeWheelieSteerAbility", Plain),
    ("BikeWheelieSideDamp", Plain),
    ("BikeExtraDampRoll", Plain),
    ("BikeExtraDampPitch", Plain),
    ("BikeExtraDampYaw", Plain),
    ("BikeAirControlYaw", Plain),
    ("BikeAirControlPitch", Plain),
    ("CanCrush", Plain),
    ("UseIkarugaShape", Plain),
    ("MaxSlope", Plain),
    ("PitAttack", Plain),
    ("PitDefence", Plain),
    ("PitNearWheelFrictionMulit", Plain),
    ("PitFarWheelFrictionMulit", Plain),
];

/// The floats of a [`CarTuning`]: one a field, three for the centre of mass offset.
pub const CAR_VALUES: usize = 99;

/// A car template's `_CarPhysicsV2` record: its fields in schema order, the centre of mass offset
/// as three. The header names each index.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CarTuning {
    pub values: [f32; CAR_VALUES],
}

/// One wheel of a car: the bones the game poses for it, as indices into the model's skeleton
/// ([`crate::data::Mesh::bones`]), and its axle.
///
/// The game's wheel pose controller puts the suspended wheel's place on `position`, turns `yaw`
/// with the steering on a front wheel, and spins `spin` about its own X. A record that names no
/// bone for one of the three means the suspension bone (`FUN_0044DF60`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CarWheel {
    pub suspension: u32,
    pub yaw: u32,
    pub spin: u32,
    pub position: u32,
    /// 0 a front wheel, which steers; 1 a rear wheel.
    pub rear: u32,
}

/// Every record of `class` the template `key` has, each as its values by field name hash.
fn records_of(we: &WorldEntity, class: &str, key: u32) -> Result<Vec<Vec<(u32, FieldValue)>>, String> {
    let mut out = Vec::new();
    for component in we.groups_of(class) {
        for record in component.records.iter().filter(|r| r.keys.contains(&key)) {
            let values = component.decode(&record.payload)?;
            if values.len() != component.schema.fields.len() {
                return Err(format!("{class}: a record of {} values against {} schema fields", values.len(), component.schema.fields.len()));
            }
            let mut fields = Vec::with_capacity(values.len());
            for (field, value) in component.schema.fields.iter().zip(values) {
                match value {
                    Value::Field(v) => fields.push((field.name_hash, v)),
                    Value::Text(_) => return Err(format!("{class}: field 0x{:08X} is text", field.name_hash)),
                }
            }
            out.push(fields);
        }
    }
    Ok(out)
}

impl Game {
    /// The tuning of the car template `key`. An error when the template has no one
    /// `_CarPhysicsV2` record, or the record's schema is not the 97 fields this knows by name.
    pub fn car_tuning(&mut self, key: u32) -> Result<CarTuning, String> {
        let (we, _) = self.world_templates()?;
        let what = |e: String| format!("car tuning of template 0x{key:08X}: {e}");
        let mut records = records_of(we, "_CarPhysicsV2", key).map_err(what)?;
        if records.len() != 1 {
            return Err(what(format!("{} _CarPhysicsV2 records", records.len())));
        }
        let record = records.remove(0);
        if record.len() != FIELDS.len() {
            return Err(what(format!("a record of {} fields; this knows {}", record.len(), FIELDS.len())));
        }
        let mut values = [0.0f32; CAR_VALUES];
        let mut at = 0;
        for ((hash, value), (name, unit)) in record.into_iter().zip(FIELDS) {
            if hash != pandemic_hash_m2(name) {
                return Err(what(format!("field 0x{hash:08X} where {name} is expected")));
            }
            match (unit, value) {
                (Offset, FieldValue::Vec3(v)) => {
                    // A direction keeps its length through the conversion; this one is in metres.
                    let d = space::direction(v);
                    for k in 0..3 {
                        values[at + k] = space::length(d[k]);
                    }
                    at += 3;
                    continue;
                }
                (Offset, other) | (_, other @ FieldValue::Vec3(_)) => return Err(what(format!("{name} is {other:?}"))),
                (_, FieldValue::F32(v)) => {
                    values[at] = match unit {
                        Plain | Offset => v,
                        Length => space::length(v),
                        // Kilometres an hour to metres a second, then to units.
                        Speed => space::length(v / 3.6),
                        Angle => v.to_degrees(),
                    }
                }
                // A flag or a count: handed over as the number it is.
                (Plain, FieldValue::U8(v)) => values[at] = f32::from(v),
                (Plain, FieldValue::U16(v)) => values[at] = f32::from(v),
                (Plain, FieldValue::U32(v) | FieldValue::Bits(v)) => values[at] = v as f32,
                (_, other) => return Err(what(format!("{name} is {other:?}"))),
            }
            at += 1;
        }
        debug_assert_eq!(at, CAR_VALUES);
        Ok(CarTuning { values })
    }

    /// The wheels of the car template `key`, in the order of its `_CarWheel` records, on the
    /// skeleton of `model`. An error when the template has none, a record's schema is not the five
    /// fields this knows, or a bone is not one bone of the model.
    pub fn car_wheels(&mut self, key: u32, model: u32) -> Result<Vec<CarWheel>, String> {
        let what = |e: String| format!("wheels of template 0x{key:08X} on model 0x{model:08X}: {e}");
        let records = {
            let (we, _) = self.world_templates()?;
            records_of(we, "_CarWheel", key).map_err(what)?
        };
        if records.is_empty() {
            return Err(what("no _CarWheel record".into()));
        }
        let loaded = Model::load(self.assets.base_mut(), model).map_err(what)?;
        let (_, _, _, stats) = loaded.flatten();
        let rig = stats.skin_data().rig;
        let bone = |hash: u32| -> Result<u32, String> {
            let mut found = rig.iter().enumerate().filter(|(_, b)| b.name_hash == hash).map(|(i, _)| i as u32);
            match (found.next(), found.next()) {
                (Some(i), None) => Ok(i),
                (None, _) => Err(format!("no bone is named 0x{hash:08X}")),
                (Some(_), Some(_)) => Err(format!("more than one bone is named 0x{hash:08X}")),
            }
        };
        let names = ["SuspBone", "VisYawBone", "VisRotBone", "VisPosBone", "Axle"].map(pandemic_hash_m2);
        let mut wheels = Vec::with_capacity(records.len());
        for record in records {
            let mut words = [0u32; 5];
            for (word, name) in words.iter_mut().zip(names) {
                let mut found = record.iter().filter(|(h, _)| *h == name);
                *word = match (found.next(), found.next()) {
                    (Some((_, FieldValue::U32(v) | FieldValue::Bits(v))), None) => *v,
                    (other, _) => return Err(what(format!("field 0x{name:08X} of a _CarWheel record is {other:?}"))),
                };
            }
            if record.len() != names.len() {
                return Err(what(format!("a _CarWheel record of {} fields; this knows {}", record.len(), names.len())));
            }
            let [suspension, yaw, spin, position, axle] = words;
            // A wheel's own bone for a pose it names none for is its suspension bone.
            let or_suspension = |h: u32| if h == 0 { suspension } else { h };
            wheels.push(CarWheel {
                suspension: bone(suspension).map_err(what)?,
                yaw: bone(or_suspension(yaw)).map_err(what)?,
                spin: bone(or_suspension(spin)).map_err(what)?,
                position: bone(or_suspension(position)).map_err(what)?,
                rear: u32::from(axle != 0),
            });
        }
        Ok(wheels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fields_fill_every_value() {
        let floats: usize = FIELDS.iter().map(|(_, u)| if *u == Offset { 3 } else { 1 }).sum();
        assert_eq!(floats, CAR_VALUES);
        let mut names: Vec<&str> = FIELDS.iter().map(|(n, _)| *n).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), FIELDS.len(), "a field is named twice");
    }
}
