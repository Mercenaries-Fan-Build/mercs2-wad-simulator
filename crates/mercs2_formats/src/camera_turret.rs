//! The roof gun's records: `CameraTurret` (the camera class 9 a gunner's seat rides, built by `FUN_006A59D0`
//! through the constructor `FUN_00722C70`, vtable `0xBD2200`) and `Turret` (the gun's two rotating nodes
//! and their limits). Read by field name through each class's `schm`.
//!
//! The constructor's field map (the row's offset, the object's offset) is in the handover
//! `HANDOVER_GUNNER_3T.md` §4a: YawSpeed `+0x668`, PitchSpeed `+0x66C`, PitchMin/Max `+0x670/+0x674`,
//! YawMin/Max `+0x678/+0x67C`, CameraOffset `+0x680`, FocusOffset `+0x68C`, CameraBlendTime `+0x69C`.

use std::collections::BTreeMap;

use crate::hash::pandemic_hash_m2;
use crate::schema::FieldValue;
use crate::worldentity::{Payload, WorldEntity};

/// The `CameraTurret` component class.
pub const CAMERA_CLASS: &str = "CameraTurret";
/// The `Turret` component class.
pub const TURRET_CLASS: &str = "Turret";

/// One `CameraTurret` record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraTurret {
    /// The seat this camera is for (`SeatName`).
    pub seat_name: u32,
    pub yaw_speed: f32,
    pub yaw_max: f32,
    pub yaw_min: f32,
    pub yaw_input_inertia: f32,
    pub yaw_no_input_inertia: f32,
    pub pitch_speed: f32,
    pub pitch_max: f32,
    pub pitch_min: f32,
    pub pitch_input_inertia: f32,
    pub pitch_no_input_inertia: f32,
    pub vertical_sand_paper: f32,
    pub close_dist: f32,
    pub far_range: f32,
    pub close_aim_assist: f32,
    pub far_aim_assist: f32,
    /// The camera's place relative to the turret's node.
    pub camera_offset: [f32; 3],
    /// The point the camera looks at relative to the turret's node.
    pub focus_offset: [f32; 3],
    /// The name of the `Turret` record the camera follows (`TurretName`).
    pub turret_name: u32,
    /// The glide time into this camera, seconds (the object's `+0x69C`).
    pub camera_blend_time: f32,
}

/// One `Turret` record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Turret {
    pub name: u32,
    pub bone_yaw: u32,
    pub min_yaw: f32,
    pub max_yaw: f32,
    pub max_yaw_speed: f32,
    pub max_yaw_accel: f32,
    pub bone_pitch: u32,
    pub min_pitch: f32,
    pub max_pitch: f32,
    pub max_pitch_speed: f32,
    pub max_pitch_accel: f32,
}

struct Named<'a> {
    class: &'static str,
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
            .ok_or_else(|| format!("{}: keys {:08X?}: the schema has no field {name}", self.class, self.keys))
    }

    fn num(&self, name: &str) -> Result<f32, String> {
        match self.get(name)? {
            FieldValue::F32(v) => Ok(v),
            other => Err(format!("{}: keys {:08X?}: {name} is {other:?}, not a float", self.class, self.keys)),
        }
    }

    fn vec3(&self, name: &str) -> Result<[f32; 3], String> {
        match self.get(name)? {
            FieldValue::Vec3(v) => Ok(v),
            other => Err(format!("{}: keys {:08X?}: {name} is {other:?}, not three floats", self.class, self.keys)),
        }
    }

    fn word(&self, name: &str) -> Result<u32, String> {
        match self.get(name)? {
            FieldValue::U32(v) => Ok(v),
            other => Err(format!("{}: keys {:08X?}: {name} is {other:?}, not a word", self.class, self.keys)),
        }
    }
}

/// Every template's `CameraTurret` records, by template key, in record order.
pub fn template_camera_turrets(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<CameraTurret>>, String> {
    let mut out: BTreeMap<u32, Vec<CameraTurret>> = BTreeMap::new();
    for c in we.groups_of(CAMERA_CLASS) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{CAMERA_CLASS}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let f = Named { class: CAMERA_CLASS, keys: &r.keys, values: c.schema.read_payload(b) };
            let row = CameraTurret {
                seat_name: f.word("SeatName")?,
                yaw_speed: f.num("YawSpeed")?,
                yaw_max: f.num("YawMax")?,
                yaw_min: f.num("YawMin")?,
                yaw_input_inertia: f.num("YawInputInertia")?,
                yaw_no_input_inertia: f.num("YawNoInputInertia")?,
                pitch_speed: f.num("PitchSpeed")?,
                pitch_max: f.num("PitchMax")?,
                pitch_min: f.num("PitchMin")?,
                pitch_input_inertia: f.num("PitchInputInertia")?,
                pitch_no_input_inertia: f.num("PitchNoInputInertia")?,
                vertical_sand_paper: f.num("VerticalSandPaper")?,
                close_dist: f.num("CloseDist")?,
                far_range: f.num("FarRange")?,
                close_aim_assist: f.num("CloseAimAssist")?,
                far_aim_assist: f.num("FarAimAssist")?,
                camera_offset: f.vec3("CameraOffset")?,
                focus_offset: f.vec3("FocusOffset")?,
                turret_name: f.word("TurretName")?,
                camera_blend_time: f.num("CameraBlendTime")?,
            };
            for &k in &r.keys {
                out.entry(k).or_default().push(row);
            }
        }
    }
    Ok(out)
}

/// Every template's `Turret` records, by template key, in record order.
pub fn template_turrets(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<Turret>>, String> {
    let mut out: BTreeMap<u32, Vec<Turret>> = BTreeMap::new();
    for c in we.groups_of(TURRET_CLASS) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{TURRET_CLASS}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let f = Named { class: TURRET_CLASS, keys: &r.keys, values: c.schema.read_payload(b) };
            let row = Turret {
                name: f.word("NAME")?,
                bone_yaw: f.word("BoneYaw")?,
                min_yaw: f.num("MinYaw")?,
                max_yaw: f.num("MaxYaw")?,
                max_yaw_speed: f.num("MaxYawSpeed")?,
                max_yaw_accel: f.num("MaxYawAccel")?,
                bone_pitch: f.word("BonePitch")?,
                min_pitch: f.num("MinPitch")?,
                max_pitch: f.num("MaxPitch")?,
                max_pitch_speed: f.num("MaxPitchSpeed")?,
                max_pitch_accel: f.num("MaxPitchAccel")?,
            };
            for &k in &r.keys {
                out.entry(k).or_default().push(row);
            }
        }
    }
    Ok(out)
}
