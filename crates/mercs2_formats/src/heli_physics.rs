//! The `_HelicopterPhysics` and `_HelicopterPhysicsAi` components — a helicopter template's two flight
//! records — read by field name through their `schm`, as the executable's loaders read them (`FUN_00659E80`,
//! `FUN_0065A120`). The aircraft owner copies one of them into its actor: the player's when the owner's
//! byte `+0x40` is set, else the AI's (`FUN_00439850`, which gives the AI's record a `Mass` of 0: it
//! has no such field). Record words 1..20 go to the actor's `+0x6C`..`+0xB8` and `KickBack` != 0 to its
//! byte `+0xBC` (`FUN_00450BF0`).

use std::collections::BTreeMap;

use crate::hash::pandemic_hash_m2;
use crate::schema::FieldValue;
use crate::worldentity::{Payload, WorldEntity};

/// The player's record class (container `0x17BC318`).
pub const CLASS: &str = "_HelicopterPhysics";
/// The AI pilot's record class (container `0x17BC368`).
pub const AI_CLASS: &str = "_HelicopterPhysicsAi";

/// One flight record, in record order. Speeds are m/s, angles radians, yaw rates rad/s.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeliPhysics {
    /// Word 0; 0 in an AI record (`0x43986C`: the copy writes 0 before the AI words).
    pub mass: f32,
    pub max_elevation_speed: f32,
    pub max_fwd_speed: f32,
    pub max_right_speed: f32,
    pub fwd_speed_acc: f32,
    pub right_speed_acc: f32,
    pub max_yaw_speed: f32,
    pub yaw_acc: f32,
    pub yaw_damp: f32,
    pub max_pitch: f32,
    pub pitch_accel: f32,
    pub max_roll_fwd: f32,
    pub max_roll_side: f32,
    pub roll_accel: f32,
    pub low_speed_yaw_speed: f32,
    pub low_speed_limit: f32,
    pub hi_speed_yaw_loss: f32,
    pub bank_speed_limit: f32,
    pub max_roll_bank: f32,
    pub bank_yaw_amplification: f32,
    pub fwd_speed_no_input_inertia: f32,
    pub kick_back: u32,
}

impl HeliPhysics {
    /// Record words 1..20 in order: what `FUN_00450BF0` copies to the actor's `+0x6C`..`+0xB8`.
    pub fn flight_words(&self) -> [f32; 20] {
        [
            self.max_elevation_speed,
            self.max_fwd_speed,
            self.max_right_speed,
            self.fwd_speed_acc,
            self.right_speed_acc,
            self.max_yaw_speed,
            self.yaw_acc,
            self.yaw_damp,
            self.max_pitch,
            self.pitch_accel,
            self.max_roll_fwd,
            self.max_roll_side,
            self.roll_accel,
            self.low_speed_yaw_speed,
            self.low_speed_limit,
            self.hi_speed_yaw_loss,
            self.bank_speed_limit,
            self.max_roll_bank,
            self.bank_yaw_amplification,
            self.fwd_speed_no_input_inertia,
        ]
    }
}

/// A helicopter template's two records.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeliRecords {
    pub player: HeliPhysics,
    /// `None` for a template without a `_HelicopterPhysicsAi` record.
    pub ai: Option<HeliPhysics>,
    /// The template's `AiHelicopter` record ([`AI_TUNING_CLASS`]): its 9 words as the pool holds them (stride 0x24), the
    /// pilot's `+0x58`..`+0x7C` (`0x5560C1`). `None` without one.
    pub tuning: Option<[f32; 9]>,
}

/// The AI pilot's tuning class (container `0x17BC8B8`, registrar `0x65CF30`: defaults 10, 80, 20, 30, 20, 5, 1, -1, 20).
pub const AI_TUNING_CLASS: &str = "AiHelicopter";

/// Every `AiHelicopter` record by template key: the 9 little-endian words of its fixed payload.
fn tunings(we: &WorldEntity) -> Result<BTreeMap<u32, [f32; 9]>, String> {
    let mut out = BTreeMap::new();
    for c in we.groups_of(AI_TUNING_CLASS) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{AI_TUNING_CLASS}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            if b.len() < 36 {
                return Err(format!("{AI_TUNING_CLASS}: a record of keys {:08X?} has {} bytes, not 36", r.keys, b.len()));
            }
            let words: [f32; 9] = std::array::from_fn(|i| f32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]));
            for &key in &r.keys {
                if out.insert(key, words).is_some() {
                    return Err(format!("{AI_TUNING_CLASS}: template 0x{key:08X} has two records"));
                }
            }
        }
    }
    Ok(out)
}

/// The fields of one record by name.
struct Named<'a> {
    class: &'a str,
    keys: &'a [u32],
    values: Vec<(u32, FieldValue)>,
}

impl Named<'_> {
    fn get(&self, name: &str) -> Result<FieldValue, String> {
        let hash = pandemic_hash_m2(name);
        self.values.iter().find(|(k, _)| *k == hash).map(|(_, v)| *v).ok_or_else(|| format!("{}: keys {:08X?}: the schema has no field {name}", self.class, self.keys))
    }

    fn num(&self, name: &str) -> Result<f32, String> {
        match self.get(name)? {
            FieldValue::F32(v) => Ok(v),
            other => Err(format!("{}: keys {:08X?}: {name} is {other:?}, not a float", self.class, self.keys)),
        }
    }

    fn word(&self, name: &str) -> Result<u32, String> {
        match self.get(name)? {
            FieldValue::U32(v) => Ok(v),
            other => Err(format!("{}: keys {:08X?}: {name} is {other:?}, not a word", self.class, self.keys)),
        }
    }

    fn record(&self, mass: f32) -> Result<HeliPhysics, String> {
        Ok(HeliPhysics {
            mass,
            max_elevation_speed: self.num("MaxElevationSpeed")?,
            max_fwd_speed: self.num("MaxFwdSpeed")?,
            max_right_speed: self.num("MaxRightSpeed")?,
            fwd_speed_acc: self.num("FwdSpeedAcc")?,
            right_speed_acc: self.num("RightSpeedAcc")?,
            max_yaw_speed: self.num("MaxYawSpeed")?,
            yaw_acc: self.num("YawAcc")?,
            yaw_damp: self.num("YawDamp")?,
            max_pitch: self.num("MaxPitch")?,
            pitch_accel: self.num("PitchAccel")?,
            max_roll_fwd: self.num("MaxRollFwd")?,
            max_roll_side: self.num("MaxRollSide")?,
            roll_accel: self.num("RollAccel")?,
            low_speed_yaw_speed: self.num("LowSpeedYawSpeed")?,
            low_speed_limit: self.num("LowSpeedLimit")?,
            hi_speed_yaw_loss: self.num("HiSpeedYawLoss")?,
            bank_speed_limit: self.num("BankSpeedLimit")?,
            max_roll_bank: self.num("MaxRollBank")?,
            bank_yaw_amplification: self.num("BankYawAmplification")?,
            fwd_speed_no_input_inertia: self.num("FwdSpeedNoInputInertia")?,
            kick_back: self.word("KickBack")?,
        })
    }
}

/// Every record of `class` under each of its keys (the player's with its `Mass`, the AI's with 0). A key
/// with two records or a record that is not fixed-size is an error.
fn records_of(we: &WorldEntity, class: &str, with_mass: bool) -> Result<BTreeMap<u32, HeliPhysics>, String> {
    let mut out = BTreeMap::new();
    for c in we.groups_of(class) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{class}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let f = Named { class, keys: &r.keys, values: c.schema.read_payload(b) };
            let mass = if with_mass { f.num("Mass")? } else { 0.0 };
            let rec = f.record(mass)?;
            for &key in &r.keys {
                if out.insert(key, rec).is_some() {
                    return Err(format!("{class}: template 0x{key:08X} has two records"));
                }
            }
        }
    }
    Ok(out)
}

/// Every helicopter template's records, by template key: the templates with a `_HelicopterPhysics`
/// record, each with its `_HelicopterPhysicsAi` record when it has one. An AI record of a template
/// without a player record is an error.
pub fn template_heli_physics(we: &WorldEntity) -> Result<BTreeMap<u32, HeliRecords>, String> {
    let players = records_of(we, CLASS, true)?;
    let mut ai = records_of(we, AI_CLASS, false)?;
    let tunings = tunings(we)?;
    let mut out = BTreeMap::new();
    for (key, player) in players {
        out.insert(key, HeliRecords { player, ai: ai.remove(&key), tuning: tunings.get(&key).copied() });
    }
    if let Some(key) = ai.keys().next() {
        return Err(format!("{AI_CLASS}: template 0x{key:08X} has no {CLASS} record"));
    }
    Ok(out)
}
