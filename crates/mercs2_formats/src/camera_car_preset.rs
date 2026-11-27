//! The car camera's tunables: `CameraCarPreset` records (80 bytes, 14 fields) and the
//! `CameraCarPresetLink` records by which a vehicle template names, per seat, the preset its riders'
//! car camera is built from. Read by field name through each class's `schm`.
//!
//! The car camera's constructor `FUN_00715D20` (called from `FUN_006A59D0` at `0x6A65A5`) takes the
//! fourteen fields in this order and keeps `YawResetTime` as `YawResetTime / 12` (`[0xBEB5B4]` = 1/12,
//! `0x6A6540`). In the capture `20261103_new-game-first-mission-start` the hero's camera (car class,
//! vtable `0xBD2060`, driving the Speed Boat) holds the values of the record the Speed Boat's
//! `Seat_Driver` link names, `Cigarette_Driver` `0x8000A410`.

use std::collections::BTreeMap;

use crate::hash::pandemic_hash_m2;
use crate::schema::FieldValue;
use crate::worldentity::{Payload, WorldEntity};

/// The `CameraCarPreset` component class.
pub const CLASS: &str = "CameraCarPreset";
/// The `CameraCarPresetLink` component class.
pub const LINK_CLASS: &str = "CameraCarPresetLink";

/// One `CameraCarPreset` record. Each field is the schema field of the same name in CamelCase.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraCarPreset {
    /// Chase distance at rest, metres.
    pub stick_length: f32,
    /// Chase distance at `FovMaxSpeed`; a negative value means `StickLength`.
    pub stick_length_at_max_fov_speed: f32,
    /// The point the camera looks at, from the vehicle's origin: x and z turn with the vehicle's
    /// heading, y is used as its absolute value (`FUN_00716C30`).
    pub focus_offset: [f32; 3],
    /// Seconds × 12 the camera holds a free look before it starts back (`FUN_00717780`).
    pub yaw_reset_time: f32,
    /// The pitch the camera rests at, radians, negative looking down.
    pub default_pitch: f32,
    /// The heading spring's stiffness, per second (`FUN_0070D360`).
    pub spring_strength: f32,
    /// The heading spring's damping, per frame.
    pub spring_dampening: f32,
    /// The in-vehicle view's eye, from the vehicle's origin.
    pub first_person_offset: [f32; 3],
    /// The in-vehicle view's pitch, radians.
    pub first_person_pitch: f32,
    /// The in-vehicle view's eye while looking back.
    pub first_person_reverse_offset: [f32; 3],
    /// The in-vehicle view's pitch while looking back.
    pub first_person_reverse_pitch: f32,
    /// Field of view at rest, degrees.
    pub default_fov: f32,
    /// Field of view at `FovMaxSpeed`, degrees.
    pub max_fov: f32,
    /// The speed, km/h, at which the field of view and the chase distance reach their top values.
    pub fov_max_speed: f32,
}

/// The fields of one record by name.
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

/// Every `CameraCarPreset` record, by the key of the template that carries it. A key with two
/// records, a record that is not fixed-size, or a field the schema lacks or types otherwise, is an
/// error.
pub fn camera_car_presets(we: &WorldEntity) -> Result<BTreeMap<u32, CameraCarPreset>, String> {
    let mut out = BTreeMap::new();
    for c in we.groups_of(CLASS) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{CLASS}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let f = Named { class: CLASS, keys: &r.keys, values: c.schema.read_payload(b) };
            let preset = CameraCarPreset {
                stick_length: f.num("StickLength")?,
                stick_length_at_max_fov_speed: f.num("StickLengthAtMaxFovSpeed")?,
                focus_offset: f.vec3("FocusOffset")?,
                yaw_reset_time: f.num("YawResetTime")?,
                default_pitch: f.num("DefaultPitch")?,
                spring_strength: f.num("SpringStrength")?,
                spring_dampening: f.num("SpringDampening")?,
                first_person_offset: f.vec3("FirstPersonOffset")?,
                first_person_pitch: f.num("FirstPersonPitch")?,
                first_person_reverse_offset: f.vec3("FirstPersonReverseOffset")?,
                first_person_reverse_pitch: f.num("FirstPersonReversePitch")?,
                default_fov: f.num("DefaultFov")?,
                max_fov: f.num("MaxFov")?,
                fov_max_speed: f.num("FovMaxSpeed")?,
            };
            for &k in &r.keys {
                if out.insert(k, preset).is_some() {
                    return Err(format!("{CLASS}: template 0x{k:08X} has two records"));
                }
            }
        }
    }
    Ok(out)
}

/// Every template's `CameraCarPresetLink` records, by template key, as `(SeatName, the preset)` in
/// record order: the preset is the `CameraCarPreset` record of the link's `PresetTemplate`. A link
/// whose `PresetTemplate` carries no `CameraCarPreset`, or a template linking one seat twice, is an
/// error.
pub fn template_camera_car_presets(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<(u32, CameraCarPreset)>>, String> {
    let presets = camera_car_presets(we)?;
    let mut out: BTreeMap<u32, Vec<(u32, CameraCarPreset)>> = BTreeMap::new();
    for c in we.groups_of(LINK_CLASS) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{LINK_CLASS}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let f = Named { class: LINK_CLASS, keys: &r.keys, values: c.schema.read_payload(b) };
            let seat = f.word("SeatName")?;
            let template = f.word("PresetTemplate")?;
            let preset = *presets.get(&template).ok_or_else(|| {
                format!("{LINK_CLASS}: keys {:08X?}: PresetTemplate 0x{template:08X} carries no {CLASS}", r.keys)
            })?;
            for &k in &r.keys {
                let links = out.entry(k).or_default();
                if links.iter().any(|(s, _)| *s == seat) {
                    return Err(format!("{LINK_CLASS}: template 0x{k:08X} links seat 0x{seat:08X} twice"));
                }
                links.push((seat, preset));
            }
        }
    }
    Ok(out)
}
