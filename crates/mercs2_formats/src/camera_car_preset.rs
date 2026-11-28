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

/// The car camera `FUN_006A59D0` builds when no link of the rider's seat gives a preset and the rider
/// has a `ControllerCar` (`0x6A6401`–`0x6A6822`: the constructor `0x715D20` called with constants, no
/// record): chase 7.5 (`[0xD2D87C]`), top distance −1 (`[0xDFDB5C]`), focus (0, 1.25 `[0xB9C5D8]`, 1.0),
/// reset time 0.5 after the /12 the record path applies (`[0xBBB99C]`, so 6.0 here), rest pitch −0.25
/// (`[0xBEAC14]`), spring 2.0 / 1.0, in-vehicle eye (0, 1.5, 0.1) and pitch 0.1 both ways, FOV 55
/// (`[0xBEB5AC]`) → 65 (`[0xBEB5B0]`) at 150 km/h (`[0xBCDB94]`). The two `.data` words hold the same
/// values in all five captures.
pub const DEFAULT_CAR_CAMERA: CameraCarPreset = CameraCarPreset {
    stick_length: 7.5,
    stick_length_at_max_fov_speed: -1.0,
    focus_offset: [0.0, 1.25, 1.0],
    yaw_reset_time: 6.0,
    default_pitch: -0.25,
    spring_strength: 2.0,
    spring_dampening: 1.0,
    first_person_offset: [0.0, 1.5, f32::from_bits(0x3DCC_CCCD)],
    first_person_pitch: f32::from_bits(0x3DCC_CCCD),
    first_person_reverse_offset: [0.0, 1.5, f32::from_bits(0x3DCC_CCCD)],
    first_person_reverse_pitch: f32::from_bits(0x3DCC_CCCD),
    default_fov: 55.0,
    max_fov: 65.0,
    fov_max_speed: 150.0,
};

/// Every template's `CameraCarPresetLink` records, by template key, as `(SeatName, the preset)` in
/// record order, as `FUN_006A59D0` resolves them (`0x6A5D2E`–`0x6A63FB`): the preset is the
/// `CameraCarPreset` record of the link's `PresetTemplate` (`0x6A6276`). On a miss the container's
/// alias `0x6654B0` is tried, which answers 0 for a template key (bit 31 set), so such a link gives
/// `None` and the scan goes on to the seat's next link (`0x6A63E3`). A `PresetTemplate` that is an
/// instance key without a record is an error: its alias (the instance's `Transform` parent) is not
/// held here. A seat may be linked more than once; the first link that gives a preset is the one.
pub fn template_camera_car_presets(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<(u32, Option<CameraCarPreset>)>>, String> {
    let presets = camera_car_presets(we)?;
    let mut out: BTreeMap<u32, Vec<(u32, Option<CameraCarPreset>)>> = BTreeMap::new();
    for c in we.groups_of(LINK_CLASS) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{LINK_CLASS}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let f = Named { class: LINK_CLASS, keys: &r.keys, values: c.schema.read_payload(b) };
            let seat = f.word("SeatName")?;
            let template = f.word("PresetTemplate")?;
            let preset = presets.get(&template).copied();
            if preset.is_none() && (template as i32) > 0 {
                return Err(format!(
                    "{LINK_CLASS}: keys {:08X?}: PresetTemplate 0x{template:08X} is an instance key without a {CLASS}; its alias 0x6654B0 (the instance's Transform parent) is not held here",
                    r.keys
                ));
            }
            for &k in &r.keys {
                out.entry(k).or_default().push((seat, preset));
            }
        }
    }
    Ok(out)
}
