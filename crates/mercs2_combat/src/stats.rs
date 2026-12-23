//! Weapon and ammo template records, read by field name from the resident `worldentity`.
//!
//! A weapon's authored values live in its worldentity template ("Assault Rifle" `0x8000436F`,
//! "Carbine" `0x80007212`, …) and in the ammo template its `WeaponProjectileBase.AmmoTemplate` names
//! ("Carbine Bullet" `0x8000AF92`). The exe reads them through its component containers
//! (`FUN_005857E0` with the container in `ecx`): `WeaponProjectileBase` `0x017BC778`, `WeaponScatter`
//! `0x017BC7C8`, `WeaponBarrel` `0x017BC728` (`FUN_00666220` at `0x006664A4` takes its first word as the
//! muzzle hardpoint), `Equipment` `0x017BCDB8`, `ProjectilePhysics` `0x017BCB88`. [`WeaponTemplates::read`]
//! reads every such record of the container by template key, by schema field name (each field's name
//! hash is `pandemic_hash_m2(name)`); a record that is not fixed-size, a field the schema lacks or types
//! otherwise, or a key with two records of a class, is an error. Field layouts and roles:
//! [`weapons_damage/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/weapons_damage/README.md)
//! §2.1, §4, §5.4.

use std::collections::BTreeMap;

use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::schema::FieldValue;
use mercs2_formats::worldentity::{Payload, WorldEntity};

/// One record's fields by name.
struct Fields<'a> {
    class: &'static str,
    keys: &'a [u32],
    values: Vec<(u32, FieldValue)>,
    schema: &'a mercs2_formats::schema::ComponentSchema,
}

impl Fields<'_> {
    /// The 32-bit word at `offset` of the record, where the exe reads the record by offset.
    fn word_at(&self, offset: u16) -> Result<u32, String> {
        let f = self
            .schema
            .fields
            .iter()
            .find(|f| f.byte_offset == offset && f.bit_width == 0)
            .ok_or_else(|| format!("{}: keys {:08X?}: the schema has no field at +0x{offset:X}", self.class, self.keys))?;
        match self.values.iter().find(|(k, _)| *k == f.name_hash).map(|(_, v)| *v) {
            Some(FieldValue::U32(v)) => Ok(v),
            v => Err(format!("{}: keys {:08X?}: +0x{offset:X} is {v:?}, not a 32-bit word", self.class, self.keys)),
        }
    }

    fn get(&self, name: &str) -> Result<FieldValue, String> {
        let hash = pandemic_hash_m2(name);
        self.values
            .iter()
            .find(|(k, _)| *k == hash)
            .map(|(_, v)| *v)
            .ok_or_else(|| format!("{}: keys {:08X?}: the schema has no field {name}", self.class, self.keys))
    }

    fn wrong(&self, name: &str, v: FieldValue, want: &str) -> String {
        format!("{}: keys {:08X?}: {name} is {v:?}, not {want}", self.class, self.keys)
    }

    fn f32(&self, name: &str) -> Result<f32, String> {
        match self.get(name)? {
            FieldValue::F32(v) => Ok(v),
            v => Err(self.wrong(name, v, "a float")),
        }
    }

    /// A 32-bit word: a `Hash`, `Enum` or `Int` field.
    fn word(&self, name: &str) -> Result<u32, String> {
        match self.get(name)? {
            FieldValue::U32(v) => Ok(v),
            v => Err(self.wrong(name, v, "a 32-bit word")),
        }
    }

    fn byte(&self, name: &str) -> Result<u8, String> {
        match self.get(name)? {
            FieldValue::U8(v) => Ok(v),
            v => Err(self.wrong(name, v, "a byte")),
        }
    }

    fn short(&self, name: &str) -> Result<u16, String> {
        match self.get(name)? {
            FieldValue::U16(v) => Ok(v),
            v => Err(self.wrong(name, v, "a 16-bit field")),
        }
    }

    fn bit(&self, name: &str) -> Result<bool, String> {
        match self.get(name)? {
            FieldValue::Bits(v) => Ok(v != 0),
            v => Err(self.wrong(name, v, "a bit field")),
        }
    }

    /// A bit field whose name is not known, by its name hash.
    fn bit_of_hash(&self, hash: u32) -> Result<bool, String> {
        match self.values.iter().find(|(k, _)| *k == hash).map(|(_, v)| *v) {
            Some(FieldValue::Bits(v)) => Ok(v != 0),
            Some(v) => Err(self.wrong(&format!("0x{hash:08X}"), v, "a bit field")),
            None => Err(format!("{}: keys {:08X?}: the schema has no field 0x{hash:08X}", self.class, self.keys)),
        }
    }
}

/// Every record of `class` by template key, each decoded by `build`.
fn read_class<T: Copy>(
    we: &WorldEntity,
    class: &'static str,
    build: impl Fn(&Fields) -> Result<T, String>,
) -> Result<BTreeMap<u32, T>, String> {
    let mut out = BTreeMap::new();
    for c in we.groups_of(class) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{class}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let f = Fields { class, keys: &r.keys, values: c.schema.read_payload(b), schema: &c.schema };
            let v = build(&f)?;
            for &k in &r.keys {
                if out.insert(k, v).is_some() {
                    return Err(format!("{class}: template 0x{k:08X} has two records"));
                }
            }
        }
    }
    Ok(out)
}

/// The first record of `class` each template holds, by template key. A template can hold several records of a
/// class (`ModifierKey` does: `weapon_fields.tsv`'s `record` column, 0-based in data order); the exe's row
/// fetch `0x00649440` with `ecx` = 0 takes the row labelled 0, which is record 0, so the later records are not
/// read here (INFERRED: the label is the record's ordinal, from the captured `(0, key)` pairs).
fn read_class_first<T: Copy>(
    we: &WorldEntity,
    class: &'static str,
    build: impl Fn(&Fields) -> Result<T, String>,
) -> Result<BTreeMap<u32, T>, String> {
    let mut out = BTreeMap::new();
    for c in we.groups_of(class) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{class}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let f = Fields { class, keys: &r.keys, values: c.schema.read_payload(b), schema: &c.schema };
            let v = build(&f)?;
            for &k in &r.keys {
                out.entry(k).or_insert(v);
            }
        }
    }
    Ok(out)
}

/// Every record of `class` each template holds, in data order, by template key.
fn read_class_all<T: Copy>(
    we: &WorldEntity,
    class: &'static str,
    build: impl Fn(&Fields) -> Result<T, String>,
) -> Result<BTreeMap<u32, Vec<T>>, String> {
    let mut out: BTreeMap<u32, Vec<T>> = BTreeMap::new();
    for c in we.groups_of(class) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{class}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let f = Fields { class, keys: &r.keys, values: c.schema.read_payload(b), schema: &c.schema };
            let v = build(&f)?;
            for &k in &r.keys {
                out.entry(k).or_default().push(v);
            }
        }
    }
    Ok(out)
}

/// The ParticleKey (`0x00DF8710`) of a thing for `name`: the record whose NAME is `name`, else the template's default record
/// (NAME 0) (INFERRED: `0x6D3680` answering the default for a name the template has no record of; HANDOVER_IMPACT_19T section
/// 1.3 and 1.4 leave it open). `None` for a template with neither.
pub fn particle_key_of(rows: &[(u32, u32)], name: u32) -> Option<u32> {
    rows.iter().find(|r| r.0 == name).or_else(|| rows.iter().find(|r| r.0 == 0)).map(|r| r.1)
}

/// `WeaponProjectileBase` (container `0x017BC778`, stride 0x28; schema writer `FUN_0065CA70`): the
/// gun's firing record. Offsets are the exe record's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeaponProjectileBase {
    /// `+0x00` FireType, `WeaponProjectileTypeEnum` value (0 Automatic, 1 SemiAutomatic, 2 Burst).
    pub fire_type: u32,
    /// `+0x04` SpecialCaseType.
    pub special_case_type: u32,
    /// `+0x08` AmmoTemplate: the template key of the round it spawns.
    pub ammo_template: u32,
    /// `+0x0C` iHideMagazineOnFire.
    pub hide_magazine_on_fire: u8,
    /// `+0x0D` iTracerRound.
    pub tracer_round: u8,
    /// `+0x0E` iBulletsPerShot.
    pub bullets_per_shot: u8,
    /// `+0x0F` iRoundsPerReload.
    pub rounds_per_reload: u8,
    /// `+0x10` RateOfFire, rounds a minute.
    pub rate_of_fire: f32,
    /// `+0x14` MaxAimAngle, degrees.
    pub max_aim_angle: f32,
    /// `+0x18` MaxAimAngleAi, degrees.
    pub max_aim_angle_ai: f32,
    /// `+0x1C` iClipSize.
    pub clip_size: u16,
    /// `+0x1E` MaxAmmoReserve, in magazines (`0xFFFF` = infinite).
    pub max_ammo_reserve: u16,
    /// `+0x20` FireFromReticle, `BoolEnum` value.
    pub fire_from_reticle: u32,
    /// `+0x24` FirstMagazine.
    pub first_magazine: u8,
    /// `+0x25` iMultipleMagazines.
    pub multiple_magazines: u8,
    /// `+0x26` FakeUIMultiplier.
    pub fake_ui_multiplier: u8,
    /// `+0x27` MaxAmmoReserveModifier: magazines added per upgrade level.
    pub max_ammo_reserve_modifier: u8,
}

/// `WeaponScatter` (container `0x017BC7C8`, stride 0x1C; schema writer `FUN_0065CC50`), degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeaponScatter {
    /// `+0x00` LowSkillScatter.
    pub low_skill_scatter: f32,
    /// `+0x04` CenterBias.
    pub center_bias: f32,
    /// `+0x08` ScatterAimModeMin.
    pub aim_mode_min: f32,
    /// `+0x0C` ScatterAimModeMax.
    pub aim_mode_max: f32,
    /// `+0x10` ScatterMin.
    pub min: f32,
    /// `+0x14` ScatterMax.
    pub max: f32,
    /// `+0x18` ScatterPerShot.
    pub per_shot: f32,
}

/// `WeaponBarrel` (container `0x017BC728`, stride 4): the muzzle hardpoint, a HIER node name of the
/// weapon's own model (`hp_barreltip_a` `0xB1486EF3` on hand guns). The exe's loader is `FUN_0065C9E0` (component table
/// `0x00650748`): the schema field `Hardpoint` (`0x00BC7760`) read by name with the default 0 (`FUN_00656210`), the row inserted
/// into `0x017BC728` (`FUN_0064A600`), the row count `0x017BC770` raised for a new row and, with `[0x00CFB58A]` set, the key
/// reported to `FUN_00665590` with the container's id `[0x017BC72C]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WeaponBarrel {
    pub hard_point: u32,
}

/// `WeaponEffects` (container `0x017BC688`), read by offset as `FUN_00666220` reads it (`0x00666728`–
/// `0x0066675B`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WeaponEffects {
    /// `+0x00` MuzzleFlashHardpoint.
    pub muzzle_flash_hardpoint: u32,
    /// `+0x04` MuzzleFlashTemplate.
    pub muzzle_flash_template: u32,
    /// `+0x08` ShellEjectHardpoint.
    pub shell_eject_hardpoint: u32,
    /// `+0x0C` the shell-eject template (field name hash `0x1EFECDEA`, not cracked).
    pub shell_eject_template: u32,
}

/// The `RedEffectComponent` row of a template: the effect an instance of the template plays (`FUN_00488D70` reads it,
/// [`crate::stats`]'s one reader of the class). The muzzle flash template `0x8000AED5` is
/// `{NAME 0x6ADEED35 global_muzzleflash_blue, Duration 0.02, AutoDelete 1}`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RedEffect {
    /// `NAME`: the effect asset's name hash.
    pub effect: u32,
    /// `Duration`: seconds the effect emits.
    pub duration: f32,
    /// `ParticlesPerMeter`: the particles an instance emits a metre it moves.
    pub particles_per_meter: f32,
    /// `AutoDelete`: the instance deletes itself when the effect ends.
    pub auto_delete: u32,
}

/// `WeaponRecoilVehicle` (container `0x017BC6D8`, stride 8; schema writer `FUN_0065C930`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeaponRecoilVehicle {
    /// `+0x00` PhysicalRecoil.
    pub physical_recoil: f32,
    /// `+0x04` ControllerName: a template key (`FUN_00666220` stores it at RWP+0x38).
    pub controller_name: u32,
}

/// `Equipment` (container `0x017BCDB8`): how a human carries the item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EquipmentRecord {
    /// `TYPE`, `EquipmentTypeEnum` value.
    pub equipment_type: u32,
    /// `EquipmentClass`: the animation class (`rifle` `0xD0459A41`, `Pistol`, …).
    pub equipment_class: u32,
    /// `EquipmentName`.
    pub equipment_name: u32,
    /// `EquipLocalHardpoint`: the item's own node.
    pub equip_local_hardpoint: u32,
    /// `EquipRemoteHardpoint`: the carrier's node (`bone_attach_rhand` `0xF450ED0D`).
    pub equip_remote_hardpoint: u32,
    /// `OffhandEquipLocalHardpoint`.
    pub offhand_equip_local_hardpoint: u32,
    /// `OffhandEquipRemoteHardpoint` (`bone_attach_lhand` `0xFA761573`).
    pub offhand_equip_remote_hardpoint: u32,
    /// `bDualWield`.
    pub dual_wield: bool,
}

impl EquipmentRecord {
    /// `TYPE` as the slot class: `EquipmentTypeEnum` has the members 0 Primary and 1 Secondary (registered in
    /// `FUN_0064AC50`, `0x0064C44A` / `0x0064C470`, count 2 at `0x0064C454`), and the exe tests only `== 0`
    /// (SetAllWeapons' bucket test `cmp [eax],0` at `0x005BF324`): 0 is Primary, any other value Secondary.
    pub fn slot_class(&self) -> crate::components::EquipmentType {
        match self.equipment_type {
            0 => crate::components::EquipmentType::Primary,
            _ => crate::components::EquipmentType::Secondary,
        }
    }

    /// The row as the carried item's [`crate::components::Equipment`]: the slot class, the animation class and
    /// name (`+0x04`, `+0x08`) and the hand attach's two hardpoints (`+0x0C`, `+0x10`).
    pub fn component(&self) -> crate::components::Equipment {
        crate::components::Equipment {
            class: self.slot_class(),
            equipment_class: self.equipment_class,
            equipment_name: self.equipment_name,
            local_hardpoint: self.equip_local_hardpoint,
            remote_hardpoint: self.equip_remote_hardpoint,
        }
    }
}

/// One `EquipmentDock` row (container `0x00DF7988`, id 76, stride 28): a node of the carrier an item can be
/// stowed at. The dock pick `FUN_00526C70` reads `+0x08` (`0x526DF0`) and the attach `FUN_00527030` reads
/// `+0x04` and `+0x08` of the row it returns (`0x5270D6`, `0x5270D9`); the weapon change reads `+0x0C` / `+0x10` of the
/// dock pick (`0x527540`: the stow action) and `+0x14` / `+0x18` of the row at the weapon's hardpoint (`0x527730`: the
/// equip action), Idle or Run by `0x51DB20`. `+0x00` `Priority` has no ported reader.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EquipmentDock {
    /// `+0x04` `LocalHardpoint`: the item's own node (`hp_dock_left` `0x8EE9CC77`).
    pub local_hardpoint: u32,
    /// `+0x08` `RemoteHardpoint`: the carrier's node (`bone_attach_backleft` `0xDF2D0826`).
    pub remote_hardpoint: u32,
    /// `+0x0C` `StowIdleHumanAction`, `+0x10` `StowRunHumanAction`, `+0x14` `EquipIdleHumanAction`, `+0x18`
    /// `EquipRunHumanAction`: the state machine actions of the stow and the draw at this dock.
    pub stow_idle: u32,
    pub stow_run: u32,
    pub equip_idle: u32,
    pub equip_run: u32,
}

/// Every template's `EquipmentDock` rows, in record order, by template key (a template holds several). The
/// dock pick's cursor (`FUN_006499F0(.., 1, 1)` from the split `0x4B2D96`) walks the Carbine's four rows in
/// that order on the new-game capture (notes `weapons_damage/gates/run_holster_attach.py`, `no_model`:
/// `0x84FDD93A`, `0xDF2D0826`, `0x3846CB35`, `0x1627E091`); other templates' order is INFERRED to be the same.
pub fn read_equipment_docks(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<EquipmentDock>>, String> {
    const CLASS: &str = "EquipmentDock";
    let mut out: BTreeMap<u32, Vec<EquipmentDock>> = BTreeMap::new();
    for c in we.groups_of(CLASS) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{CLASS}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let f = Fields { class: CLASS, keys: &r.keys, values: c.schema.read_payload(b), schema: &c.schema };
            let dock = EquipmentDock {
                local_hardpoint: f.word("LocalHardpoint")?,
                remote_hardpoint: f.word("RemoteHardpoint")?,
                stow_idle: f.word("StowIdleHumanAction")?,
                stow_run: f.word("StowRunHumanAction")?,
                equip_idle: f.word("EquipIdleHumanAction")?,
                equip_run: f.word("EquipRunHumanAction")?,
            };
            for &k in &r.keys {
                out.entry(k).or_default().push(dock);
            }
        }
    }
    Ok(out)
}

/// `ProjectilePhysics` (container `0x017BCB88`, stride 0x28): the round's damage and ballistics. The exe's loader is
/// `FUN_0065DC00` (the same insert and count as [`WeaponBarrel`]'s, into `0x017BCB88`, count `0x017BCBD0`, id `0x017BCB8C`):
/// each field read by name with a default when the schema lacks it (`FUN_00656320`): `Mass` 0.02 (`0x00BBB9D0`), `Damage`
/// 10.0 (`0x00B9C174`), `DamageDropoff` 0, `DamageDropoffStart` 0, `DamageDropoffStop` 0, `DamageMinimum` 10.0, `GravityScale`
/// 0, `HeroMultiplier` 1.0, and the enum `FiredFromWeapon` (`FUN_00656720`, enum names at `0x00BC607C`/`0x00BC6084`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectilePhysics {
    /// `+0x00` Mass.
    pub mass: f32,
    /// `+0x04` Damage (schema field `DAMAGE`).
    pub damage: f32,
    /// `+0x08` DamageDropoff, damage lost a metre past the start.
    pub damage_dropoff: f32,
    /// `+0x0C` DamageDropoffStart, metres.
    pub damage_dropoff_start: f32,
    /// `+0x10` DamageDropoffStop, metres.
    pub damage_dropoff_stop: f32,
    /// `+0x14` DamageMinimum.
    pub damage_minimum: f32,
    /// `+0x18` GravityScale.
    pub gravity_scale: f32,
    /// `+0x1C` HeroMultiplier: scales the damage of a hero-fired round.
    pub hero_multiplier: f32,
    /// `+0x20` FiredFromWeapon, enum value.
    pub fired_from_weapon: u32,
}

/// `ControllerVelocity`: the round's speed, metres a second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ControllerVelocity {
    pub min_velocity: f32,
    pub max_velocity: f32,
    /// The spawn speed.
    pub velocity: f32,
    pub accel: f32,
    pub accel_time: f32,
    /// The speed factor of a hero-fired round.
    pub human_boost: f32,
}

/// Every `WeaponProjectileBase` record of `we`, by template key: the one reader ([`WeaponTemplates::read`] and the
/// engine's activation listener table use it).
pub fn read_projectile_base(we: &WorldEntity) -> Result<BTreeMap<u32, WeaponProjectileBase>, String> {
    read_class(we, "WeaponProjectileBase", |f| {
        Ok(WeaponProjectileBase {
            fire_type: f.word("FireType")?,
            special_case_type: f.word("SpecialCaseType")?,
            ammo_template: f.word("AmmoTemplate")?,
            hide_magazine_on_fire: f.byte("iHideMagazineOnFire")?,
            tracer_round: f.byte("iTracerRound")?,
            bullets_per_shot: f.byte("iBulletsPerShot")?,
            rounds_per_reload: f.byte("iRoundsPerReload")?,
            rate_of_fire: f.f32("RateOfFire")?,
            max_aim_angle: f.f32("MaxAimAngle")?,
            max_aim_angle_ai: f.f32("MaxAimAngleAi")?,
            clip_size: f.short("iClipSize")?,
            max_ammo_reserve: f.short("MaxAmmoReserve")?,
            fire_from_reticle: f.word("FireFromReticle")?,
            first_magazine: f.byte("FirstMagazine")?,
            multiple_magazines: f.byte("iMultipleMagazines")?,
            fake_ui_multiplier: f.byte("FakeUIMultiplier")?,
            max_ammo_reserve_modifier: f.byte("MaxAmmoReserveModifier")?,
        })
    })
}

/// `WeaponThrown`'s ammo fields (container `0x017BC9A8`): `GetMaxReserveAmmo` (`0x5EA930`) reads the count at `+0x04`
/// and the per-upgrade count at `+0x08` for a thrown weapon (`MaxAmmoReserve`, `MaxAmmoReserveModifier`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WeaponThrown {
    /// `+0x00` AmmoTemplate: what is thrown (`0x51A301`).
    pub ammo_template: u32,
    /// `+0x04` MaxAmmoReserve.
    pub max_ammo_reserve: u32,
    /// `+0x08` MaxAmmoReserveModifier.
    pub max_ammo_reserve_modifier: u32,
    /// `+0x30` bit 1, the second byte-field of the row (name hash `0xD0B65ED6`, unnamed): `0x51A260`'s test at `0x51A352`
    /// (`and dl, 2`) picks the hand the prop hangs on, `bone_attach_lhand` when set, `bone_attach_rhand` when clear.
    pub left_handed: bool,
}

/// Every weapon and ammo record of the worldentity, by template key.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WeaponTemplates {
    pub projectile_base: BTreeMap<u32, WeaponProjectileBase>,
    pub thrown: BTreeMap<u32, WeaponThrown>,
    /// `TriggerOnTimer` `+0x00`: how long after its making a thing goes off, in seconds.
    pub timer: BTreeMap<u32, f32>,
    /// `TimerResponse` `+0x00`: what comes in its place then.
    pub timer_response: BTreeMap<u32, u32>,
    pub scatter: BTreeMap<u32, WeaponScatter>,
    pub barrel: BTreeMap<u32, WeaponBarrel>,
    pub effects: BTreeMap<u32, WeaponEffects>,
    pub recoil_vehicle: BTreeMap<u32, WeaponRecoilVehicle>,
    pub equipment: BTreeMap<u32, EquipmentRecord>,
    pub projectile_physics: BTreeMap<u32, ProjectilePhysics>,
    pub controller_velocity: BTreeMap<u32, ControllerVelocity>,
    /// `DamageKey.DamageKey`: the `DamageKeyEnum` value hash (the damage matrix column key).
    pub damage_key: BTreeMap<u32, u32>,
    /// `ModifierKey.ModifierKey`: the `ModifierKeyEnum` value hash of the template (the matrix row key of a body
    /// hit's surface: the struck object's ModifierKey row, `0x00530B6B` `0x00631FB0`). Car is `pandemic_hash_m2("Car")`.
    pub modifier_key: BTreeMap<u32, u32>,
    /// `ParticleKey` (container `0x00DF8710`): every `(NAME, ParticleKeyEnum value)` record of the template, in data order. The
    /// effect table E row of a hit on the thing ([`particle_key_of`]).
    pub particle_key: BTreeMap<u32, Vec<(u32, u32)>>,
    /// `SoundKey` (container `0x00DF8790`): every `(NAME, SoundKeyEnum value)` record of the template, in data order. The key a
    /// hit sound's material pair is made of (`FUN_00632150`, [`particle_key_of`] takes the one named, else the default).
    pub sound_key: BTreeMap<u32, Vec<(u32, u32)>>,
    /// `RedEffectComponent`: the effect each template plays when instanced, by template key (the muzzle flash templates
    /// among them). The first row of a template that holds several.
    pub red_effect: BTreeMap<u32, RedEffect>,
    /// `Explosive`: the templates that go off.
    pub explosive: BTreeMap<u32, Explosive>,
    /// `SpawnOnDeath`: what each template's death spawns.
    pub spawn_on_death: BTreeMap<u32, Vec<SpawnOnDeath>>,
    /// `NodeHealth`: the parts of each template that have a health of their own, full.
    pub node_health: BTreeMap<u32, Vec<crate::damage::PartHealth>>,
    /// `GenericLOD`: what stands for an object of the template by how far the camera is: an explosion's picture.
    pub generic_lod: BTreeMap<u32, Vec<GenericLod>>,
    /// `OSMParameter` (`0x00DF8B10`): per template, `(name, value)`: a name a state's script uses, and what this template
    /// puts in its place.
    pub osm_parameter: BTreeMap<u32, Vec<(u32, u32)>>,
    /// `ExplosionFudge.ForceFudgeFactor` (container `0x017BC638`): the factor on a blast's push of an object of the template.
    pub explosion_fudge: BTreeMap<u32, f32>,
    /// `CameraShake` (container `0x017BCE58`): what each template does to the camera when it wakes.
    pub camera_shake: BTreeMap<u32, CameraShake>,
    /// `FlightNoise` (container `0x017BCBD8`): how each round template wanders in flight.
    pub flight_noise: BTreeMap<u32, crate::round_spawn::FlightNoise>,
    /// `Ribbon` (container `0x017BE898`): the ribbon each template draws behind itself.
    pub ribbon: BTreeMap<u32, Ribbon>,
}

/// A `Ribbon` row (stride `0x2C`), read by its complete `0x0066E810`. Its `Frequency` (`+0x1C`) and `Duration` (`+0x20`)
/// have no reader there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ribbon {
    /// `+0x00` Model: the one whose material the ribbon draws with.
    pub model: u32,
    /// `+0x04` MaterialNode: the material's name in it.
    pub material: u32,
    /// `+0x08` Color0: the D3DCOLOR of a point at the end of its life.
    pub old_colour: u32,
    /// `+0x0C` Color1: that of a new one.
    pub new_colour: u32,
    /// `+0x10` Life: how long a point lives, seconds.
    pub life: f32,
    /// `+0x14` Length: the metres of ribbon the picture runs over once.
    pub picture_length: f32,
    /// `+0x18` WIDTH: metres across.
    pub width: f32,
    /// `+0x24` MinimumSpeed: no point is added below it, metres a second.
    pub least_speed: f32,
    /// `+0x28` DisabledAtStart: it waits to be started.
    pub stopped: bool,
}

/// A `CameraShake` row, read by its complete `0x00667B00`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraShake {
    /// `+0x00` `CameraShakeTypeEnum`.
    pub kind: u32,
    /// `+0x04`.
    pub amplitude: f32,
    /// `+0x08`, seconds.
    pub duration: f32,
    /// `+0x0C`: not 0 posts nothing.
    pub dormant: u32,
}

impl WeaponTemplates {
    /// Every record of the seven classes in `we`.
    pub fn read(we: &WorldEntity) -> Result<WeaponTemplates, String> {
        Ok(WeaponTemplates {
            projectile_base: read_projectile_base(we)?,
            thrown: read_class(we, "WeaponThrown", |f| {
                Ok(WeaponThrown {
                    ammo_template: f.word("AmmoTemplate")?,
                    max_ammo_reserve: f.word("MaxAmmoReserve")?,
                    max_ammo_reserve_modifier: f.word("MaxAmmoReserveModifier")?,
                    left_handed: f.bit_of_hash(0xD0B6_5ED6)?,
                })
            })?,
            timer: read_class(we, "TriggerOnTimer", |f| f.f32("TIME"))?,
            timer_response: read_class(we, "TimerResponse", |f| f.word("SpawnGuid"))?,
            scatter: read_class(we, "WeaponScatter", |f| {
                Ok(WeaponScatter {
                    low_skill_scatter: f.f32("LowSkillScatter")?,
                    center_bias: f.f32("CenterBias")?,
                    aim_mode_min: f.f32("ScatterAimModeMin")?,
                    aim_mode_max: f.f32("ScatterAimModeMax")?,
                    min: f.f32("ScatterMin")?,
                    max: f.f32("ScatterMax")?,
                    per_shot: f.f32("ScatterPerShot")?,
                })
            })?,
            barrel: read_class(we, "WeaponBarrel", |f| Ok(WeaponBarrel { hard_point: f.word("HardPoint")? }))?,
            effects: read_class(we, "WeaponEffects", |f| {
                Ok(WeaponEffects {
                    muzzle_flash_hardpoint: f.word_at(0x0)?,
                    muzzle_flash_template: f.word_at(0x4)?,
                    shell_eject_hardpoint: f.word_at(0x8)?,
                    shell_eject_template: f.word_at(0xC)?,
                })
            })?,
            recoil_vehicle: read_class(we, "WeaponRecoilVehicle", |f| {
                Ok(WeaponRecoilVehicle { physical_recoil: f.f32("PhysicalRecoil")?, controller_name: f.word("ControllerName")? })
            })?,
            equipment: read_equipment(we)?,
            projectile_physics: read_projectile_physics(we)?,
            controller_velocity: read_class(we, "ControllerVelocity", |f| {
                Ok(ControllerVelocity {
                    min_velocity: f.f32("MinVelocity")?,
                    max_velocity: f.f32("MaxVelocity")?,
                    velocity: f.f32("Velocity")?,
                    accel: f.f32("Accel")?,
                    accel_time: f.f32("AccelTime")?,
                    human_boost: f.f32("HumanBoost")?,
                })
            })?,
            damage_key: read_class(we, "DamageKey", |f| f.word("DamageKey"))?,
            modifier_key: read_class_first(we, "ModifierKey", |f| f.word("ModifierKey"))?,
            particle_key: read_class_all(we, "ParticleKey", |f| Ok((f.word("NAME")?, f.word("ParticleKey")?)))?,
            sound_key: read_class_all(we, "SoundKey", |f| Ok((f.word("NAME")?, f.word("SoundKey")?)))?,
            red_effect: read_class_first(we, "RedEffectComponent", |f| {
                Ok(RedEffect { effect: f.word("NAME")?, duration: f.f32("Duration")?, particles_per_meter: f.f32("ParticlesPerMeter")?, auto_delete: f.word("AutoDelete")? })
            })?,
            explosive: read_class(we, "Explosive", |f| {
                Ok(Explosive {
                    radius: f.f32("Radius")?,
                    max_age: f.f32("MaxAge")?,
                    max_force: f.f32("MaxForce")?,
                    min_force_falloff: f.f32("MinForceFalloff")?,
                    damage: f.f32("DAMAGE")?,
                    min_damage: f.f32("MinDamage")?,
                    arc: f.f32("Arc")?,
                    detail: f.word("Detail")?,
                })
            })?,
            spawn_on_death: read_spawn_on_death(we)?,
            node_health: read_class_rows(we, "NodeHealth", |f| {
                Ok(crate::damage::PartHealth::new(f.word("NAME")?, f.f32("Health")?, f.f32("DamagePassThrough")?, f.f32("DamageThreshhold")?))
            })?,
            generic_lod: read_class_rows(we, "GenericLOD", |f| Ok(GenericLod { near: f.f32("START")?, far: f.f32("END")?, template: f.word("Template")? }))?,
            osm_parameter: read_class_rows(we, "OSMParameter", |f| Ok((f.word("NAME")?, f.word("iRemappingValue")?)))?,
            explosion_fudge: read_class(we, "ExplosionFudge", |f| f.f32("ForceFudgeFactor"))?,
            camera_shake: read_class_first(we, "CameraShake", |f| {
                Ok(CameraShake { kind: f.word("TYPE")?, amplitude: f.f32("Amplitude")?, duration: f.f32("Duration")?, dormant: f.word("Dormant")? })
            })?,
            flight_noise: read_class(we, "FlightNoise", |f| {
                Ok(crate::round_spawn::FlightNoise {
                    angles: [f.f32("Pitch")?, f.f32("Yaw")?, f.f32("Roll")?],
                    damping: f.f32("Damping")?,
                    crouch_modifier: f.f32("CrouchModifier")?,
                    self_correcting: f.word_at(0x14)?,
                })
            })?,
            ribbon: read_class(we, "Ribbon", |f| {
                Ok(Ribbon {
                    model: f.word("Model")?,
                    material: f.word("MaterialNode")?,
                    old_colour: f.word("Color0")?,
                    new_colour: f.word("Color1")?,
                    life: f.f32("Life")?,
                    picture_length: f.f32("Length")?,
                    width: f.f32("WIDTH")?,
                    least_speed: f.f32("MinimumSpeed")?,
                    stopped: f.word("DisabledAtStart")? == 1,
                })
            })?,
        })
    }
}

/// Every `Equipment` record of `we` by template key (the one reader of the class, for [`WeaponTemplates`]
/// and the streaming world's spawns).
pub fn read_equipment(we: &WorldEntity) -> Result<BTreeMap<u32, EquipmentRecord>, String> {
    read_class(we, "Equipment", equipment_record)
}

/// The words of a `SoundEffect` row (container `0x017BDFD8`, 28 bytes) the sound translator reads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SoundEffectRow {
    /// `+0x00`: the sound set, the `Sounds` tables' first key.
    pub sound_set: u32,
    /// `+0x04` (`Engine`): 1 or more gives the object an engine (`0x0066DAF0`).
    pub engine: u32,
    /// `+0x08` (`CreationEvent`): 1 gives the object a sound when its activation completes (`0x0066DB17`).
    pub creation_event: u32,
    /// `+0x0C` (`CreationProbability`): how often it does, 0 to 1 (`0x0066DB6C`).
    pub creation_probability: f32,
    /// `+0x10`: the name hash of the bank holding the player's own sounds of it; 0 for none.
    pub bank: u32,
}

/// Every `SoundEffect` record of `we` by key.
pub fn read_sound_effects(we: &WorldEntity) -> Result<BTreeMap<u32, SoundEffectRow>, String> {
    read_class(we, "SoundEffect", |f| Ok(SoundEffectRow {
            sound_set: f.word_at(0x00)?,
            engine: f.word_at(0x04)?,
            creation_event: f.word_at(0x08)?,
            creation_probability: f.f32("CreationProbability")?,
            bank: f.word_at(0x10)?,
        }))
}

/// A `MusicSource` row (container `0x17BE0C8`, 8 bytes): music with a place, as `0x0066DD80` hands it to the
/// source music.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MusicSourceRow {
    /// `+0x00`: the name hash of the playlist the object plays. The schema's name for the field is not known.
    pub playlist: u32,
    /// `+0x04` (`Range`): the radius within which the object is heard.
    pub radius: f32,
}

fn music_source_row(f: &Fields) -> Result<MusicSourceRow, String> {
    Ok(MusicSourceRow { playlist: f.word_at(0x00)?, radius: f.f32("Range")? })
}

/// Every `MusicSource` record of `we` by template key.
pub fn read_music_sources(we: &WorldEntity) -> Result<BTreeMap<u32, MusicSourceRow>, String> {
    read_class(we, "MusicSource", music_source_row)
}

/// Every placed entity's own `MusicSource` record in a decompressed placement block or a layer container, by entity
/// key, decoded as [`read_music_sources`] decodes a template's; an entity without one has its template's. Errors are
/// those of [`read_placed_equipment`].
pub fn read_placed_music_sources(block: &[u8]) -> Result<BTreeMap<u32, MusicSourceRow>, String> {
    read_placed(block, "MusicSource", music_source_row)
}

/// A weapon's `WeaponUI` row (container `0x17BCA48`, 24 bytes), as the HUD push `0x5F01F0` reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WeaponUi {
    /// `+0x00` (`TEXTURE`): the id pushed as `uNewCurrentGun` / `uNewCurrentExplosive`.
    pub id: u32,
    /// `+0x04` (`ReticleTexture`): `uReticleTexture`.
    pub texture: u32,
    /// `+0x08` (`ReticleHealthType`): 1 = "straight (bottom)", any other value "curved".
    pub health_type: u32,
    /// `+0x0C` (`ReticleType`): 1 = "Homing", 3 = "Laser", 4 = "None", any other value "Normal".
    pub reticle_type: u32,
    /// `+0x14 != 0` (`bReticleCrosshair`, a byte: `cmp byte [esi+0x14], 0` at `0x5F02D3`).
    pub crosshair: bool,
}

/// Every `WeaponUI` record of `we` by template key.
pub fn read_weapon_ui(we: &WorldEntity) -> Result<BTreeMap<u32, WeaponUi>, String> {
    read_class(we, "WeaponUI", |f| {
        Ok(WeaponUi {
            id: f.word("TEXTURE")?,
            texture: f.word("ReticleTexture")?,
            health_type: f.word("ReticleHealthType")?,
            reticle_type: f.word("ReticleType")?,
            crosshair: f.byte("bReticleCrosshair")? != 0,
        })
    })
}

/// Every `HomingWeapon` record's `TYPE` (`+0x00`, container `0x17BE618`, which the HUD push `0x5F01F0` reads at
/// `0x5F0358`) by template key.
pub fn read_homing_weapon_types(we: &WorldEntity) -> Result<BTreeMap<u32, u32>, String> {
    read_class(we, "HomingWeapon", |f| f.word("TYPE"))
}

/// Every `ProjectilePhysics` record of `we` by template key (the one reader of the class, for [`WeaponTemplates`]
/// and the streaming world's ModelName complete, which tests `+0x20`).
pub fn read_projectile_physics(we: &WorldEntity) -> Result<BTreeMap<u32, ProjectilePhysics>, String> {
    read_class(we, "ProjectilePhysics", |f| {
        Ok(ProjectilePhysics {
            mass: f.f32("Mass")?,
            damage: f.f32("DAMAGE")?,
            damage_dropoff: f.f32("DamageDropoff")?,
            damage_dropoff_start: f.f32("DamageDropoffStart")?,
            damage_dropoff_stop: f.f32("DamageDropoffStop")?,
            damage_minimum: f.f32("DamageMinimum")?,
            gravity_scale: f.f32("GravityScale")?,
            hero_multiplier: f.f32("HeroMultiplier")?,
            fired_from_weapon: f.word("FiredFromWeapon")?,
        })
    })
}

/// Every placed entity's own `Equipment` record in a decompressed placement block or a layer container
/// (`mercs2_formats::ucfx::placement_containers`), by entity key, decoded as [`read_equipment`] decodes a
/// template's. A malformed block, a group without a readable `schm` or whose data does not divide into
/// records, or a key with two records is an error.
pub fn read_placed_equipment(block: &[u8]) -> Result<BTreeMap<u32, EquipmentRecord>, String> {
    read_placed(block, "Equipment", equipment_record)
}

/// Every placed entity's own record of `class` in `block`, by entity key, each decoded by `build`.
fn read_placed<T>(
    block: &[u8],
    class: &'static str,
    build: impl Fn(&Fields) -> Result<T, String>,
) -> Result<BTreeMap<u32, T>, String> {
    let (containers, issues) = mercs2_formats::ucfx::placement_containers(block, class);
    if !issues.is_empty() {
        return Err(format!("{class}: the UCFX walk reported {issues:?}"));
    }
    let mut out = BTreeMap::new();
    for c in &containers {
        for g in mercs2_formats::schema::parse_comp_groups(c) {
            if g.name.as_deref() != Some(class) {
                continue;
            }
            let schema = g.schema().ok_or_else(|| format!("{class}: a COMP group has no readable schm"))?;
            let Some(data) = g.data.as_deref() else { continue };
            let recs = schema
                .deserialize_records(data)
                .ok_or_else(|| format!("{class}: {} data bytes do not divide into {}-byte records", data.len(), schema.record_stride()))?;
            for r in recs {
                let keys = [r.entity_key];
                let v = build(&Fields { class, keys: &keys, values: r.fields, schema: &schema })?;
                if out.insert(r.entity_key, v).is_some() {
                    return Err(format!("{class}: placed entity 0x{:08X} has two records", r.entity_key));
                }
            }
        }
    }
    Ok(out)
}

/// One `Equipment` record by field name.
fn equipment_record(f: &Fields) -> Result<EquipmentRecord, String> {
    Ok(EquipmentRecord {
        equipment_type: f.word("TYPE")?,
        equipment_class: f.word("EquipmentClass")?,
        equipment_name: f.word("EquipmentName")?,
        equip_local_hardpoint: f.word("EquipLocalHardpoint")?,
        equip_remote_hardpoint: f.word("EquipRemoteHardpoint")?,
        offhand_equip_local_hardpoint: f.word("OffhandEquipLocalHardpoint")?,
        offhand_equip_remote_hardpoint: f.word("OffhandEquipRemoteHardpoint")?,
        dual_wield: f.bit("bDualWield")?,
    })
}

/// The per-round interval `FUN_00666220` stores at RuntimeWeaponProjectile+0x3C from RateOfFire:
/// `movss xmm1,[esi+0x10]; mulss xmm1,[0x00BCD278]` (f32 `0x3C888889`), `movss xmm0,[0x00B9B664]` (1.0),
/// `divss xmm0,xmm1` (`0x00666796`–`0x006667ED`), all single precision.
pub fn round_interval(rate_of_fire: f32) -> f32 {
    1.0 / (rate_of_fire * f32::from_bits(0x3C88_8889))
}

/// `WeaponProjectileTypeEnum::FireType` — how the trigger drives the barrel (ecs-01 WeaponProjectileBase
/// field 1). The default authored value is `Automatic`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FireType {
    /// Fires continuously while the trigger is held (default).
    #[default]
    Automatic,
    /// One shot per trigger pull.
    SemiAutomatic,
    /// A fixed burst per pull.
    Burst,
}

/// Core gun statistics for one weapon, mirroring the authored `WeaponProjectileBase` / `WeaponScatter`
/// / `ProjectilePhysics` / `HomingWeapon` / `Explosive` reflection classes (ecs-01 §schemas). Values
/// default to the **exe schema defaults** (the real recovered defaults — `iClipSize 30`, `RateOfFire
/// 120`, …); per-weapon overrides come from the `wpn_*` blob once the offset→field binding is pinned
/// (confirm-live, `DEFERRED.md`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeaponStats {
    // --- WeaponProjectileBase (0xeb505c8b, stride 0x28) — core gun stats ---
    /// FireType (field 1). Default `Automatic`.
    pub fire_type: FireType,
    /// `iClipSize` (field 6). Rounds per magazine. Default **30**.
    pub clip_size: i32,
    /// `MaxAmmoReserve` (field 7). Carried reserve rounds. Default **60**.
    pub max_ammo_reserve: i32,
    /// `iBulletsPerShot` (field 9). >1 = shotgun-style pellets. Default **1**.
    pub bullets_per_shot: i32,
    /// `iRoundsPerReload` (field 10). `-1` = reload the whole clip at once. Default **-1**.
    pub rounds_per_reload: i32,
    /// `RateOfFire` (field 11), **rounds per minute**. Default **120.0**. Fire interval = `60/rof` s.
    pub rate_of_fire: f32,
    /// `MaxAimAngleAi` (field 17), degrees. Default **15.0**.
    pub max_aim_angle_ai: f32,

    // --- WeaponScatter (0xe7234615, stride 0x1c) — spread ---
    /// `ScatterMin` (field 5), degrees of cone half-angle at best accuracy. Default 1.5.
    pub scatter_min: f32,
    /// `ScatterMax` (field 6), degrees at worst accuracy. Default 1.5.
    pub scatter_max: f32,

    // --- ProjectilePhysics (0x11e6c283, stride 0x28) — ballistics ---
    /// Muzzle velocity (m/s). `0` ⇒ hitscan (instant raycast); `>0` ⇒ a spawned projectile. The
    /// ProjectilePhysics `Velocity`-class default is 10.0; guns default to hitscan (0) unless the blob
    /// authors a projectile.
    pub muzzle_velocity: f32,

    // --- damage payload (fed to the damage applier) ---
    /// Base damage a single hit deals at point-blank (before falloff). Default 10.0 (the
    /// ProjectilePhysics velocity-class-adjacent default; per-weapon in the blob).
    pub damage: f32,
    /// The damage taxonomy key this weapon deals (drives the destruction reaction, code map §5.1).
    pub damage_key: crate::damage::DamageKey,

    // --- HomingWeapon (0x1a4db6ed, stride 0x18) — if this is a lock-on launcher ---
    /// If `Some`, this weapon is a homing/lock-on launcher (Stinger-class).
    pub homing: Option<HomingStats>,

    /// `IsDesignator` (Lua `Weapon.IsDesignator`, code map §7) — a laser designator that paints targets
    /// for airstrikes rather than dealing direct damage. Default `false`.
    pub designator: bool,
}

/// `Explosive` (container `0x017BCAE8`, stride 0x24): a template that goes off ([`crate::explosion`]). Its `Effect` (`+0x04`)
/// is read by no code met and is not kept.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Explosive {
    /// `+0x00`, metres.
    pub radius: f32,
    /// `+0x08`, seconds.
    pub max_age: f32,
    /// `+0x0C`: 0 pushes nothing (`0x00405B7F`).
    pub max_force: f32,
    /// `+0x10`: the least share of the force inside the radius.
    pub min_force_falloff: f32,
    /// `+0x14` (schema field `DAMAGE`): the damage at the centre.
    pub damage: f32,
    /// `+0x18`: the least damage to anyone met.
    pub min_damage: f32,
    /// `+0x1C`, degrees: above 0 the blast is a cone.
    pub arc: f32,
    /// `+0x20`: 0 two rays a victim, 1 one, 2 none.
    pub detail: u32,
}

/// One `SpawnOnDeath` row (container `0x00DF7888`, stride 16) of a template: what the kill handler `0x005234F0` spawns when
/// an object of it dies. Its `NAME` (`+0x00`) is not read there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnOnDeath {
    /// `+0x04` `SpawnGuid`: the template; 0 for none.
    pub template: u32,
    /// `+0x08` `HardPoint`: the node of the dead object it is spawned at; 0 for the object's own place.
    pub hardpoint: u32,
    /// `+0x0C` `ALIGN`: 1 keeps the spawned object upright at a node or in a ring of several.
    pub align: u32,
}

/// Every template's `SpawnOnDeath` rows, in record order.
pub fn read_spawn_on_death(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<SpawnOnDeath>>, String> {
    read_class_rows(we, "SpawnOnDeath", |f| Ok(SpawnOnDeath { template: f.word("SpawnGuid")?, hardpoint: f.word("HardPoint")?, align: f.word("ALIGN")? }))
}

/// One `GenericLOD` row: from `near` up to `far` metres from the camera an object of `template` stands there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GenericLod {
    pub near: f32,
    pub far: f32,
    pub template: u32,
}

/// Every row of `class` by the keys that hold it, a key's rows in file order.
fn read_class_rows<T: Copy>(we: &WorldEntity, class: &'static str, row: impl Fn(&Fields) -> Result<T, String>) -> Result<BTreeMap<u32, Vec<T>>, String> {
    let mut out: BTreeMap<u32, Vec<T>> = BTreeMap::new();
    for c in we.groups_of(class) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{class}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let f = Fields { class, keys: &r.keys, values: c.schema.read_payload(b), schema: &c.schema };
            let row = row(&f)?;
            for &k in &r.keys {
                out.entry(k).or_default().push(row);
            }
        }
    }
    Ok(out)
}

/// `HomingWeapon` reflection fields (ecs-01 HomingWeapon schema `FUN_0065d930`, stride 0x18) — the
/// authored inputs to the lock FSM (`FUN_0052dce0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HomingStats {
    /// `LockOnMinWeight` (field 2). Minimum target weight to hold a lock. Default 0.0.
    pub lock_on_min_weight: f32,
    /// `LockOnMaxAngle` (field 3), degrees off the aim axis a target can be and still lock. Default 10.
    pub lock_on_max_angle: f32,
    /// `LockOnMaxDistance` (field 4), m. Default 100.
    pub lock_on_max_distance: f32,
    /// `LockOnTime` (field 5), s the reticle must hold the target to acquire. Default 1.0.
    pub lock_on_time: f32,
    // --- HomingProjectile (0xe81b2874, stride 0x0c) — guided flight. The exe's loader `FUN_0065DA40` (container
    // `0x017BE668`, count `0x017BE6B0`) lays out `TurnSpeed` (`+0x00`, default 5.0, `0x00B9B700`), `MaxAngle`
    // (`+0x04`, default 10.0, `0x00B9C174`) and `DetonationDistance` (`+0x08`, default 5.0) ---
    /// `TurnSpeed`. Default 5.0.
    pub turn_speed: f32,
    /// `DetonationDistance`. Default 5.0.
    pub detonation_distance: f32,
}

/// `HomingProjectile` (container `0x017BE668`): what an ammo gives the guided round a weapon fires. The exe's loader
/// is `FUN_0065DA40`; [`crate::homing::add_lock_row`] reads the record.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HomingProjectileRecord {
    /// `+0x00` `TurnSpeed`, degrees a second.
    pub turn_speed: f32,
    /// `+0x04` `MaxAngle`, degrees.
    pub max_angle: f32,
    /// `+0x08` `DetonationDistance`, metres.
    pub detonation_distance: f32,
}

/// `HomingTarget` (container `0x017BE6B8`): what a thing offers a lock-on. The exe's loader is `FUN_0065DB10`,
/// which reads each field by name with a default.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HomingTarget {
    /// `+0x00` `Heat`, default 0.25 (`0x00BBC7EC`).
    pub heat: f32,
    /// `+0x04` `Radar`, default 0.2 (`0x00B9854C`).
    pub radar: f32,
    /// `+0x08` `Grapple`, default 0.
    pub grapple: f32,
    /// `+0x0C` bit 0, `NeedsDriver` (`FUN_00656890`), default false.
    pub needs_driver: bool,
}

impl HomingTarget {
    /// The record `FUN_0065DB10` builds from the fields a template's schema holds; `None` is a field it lacks.
    pub fn from_fields(heat: Option<f32>, radar: Option<f32>, grapple: Option<f32>, needs_driver: Option<bool>) -> HomingTarget {
        HomingTarget {
            heat: heat.unwrap_or(0.25),
            radar: radar.unwrap_or(f32::from_bits(0x3E4C_CCCD)),
            grapple: grapple.unwrap_or(0.0),
            needs_driver: needs_driver.unwrap_or(false),
        }
    }
}

/// Every `HomingTarget` record of `we` by template key ([`HomingTarget::from_fields`]). After each insert the
/// exe's loader `FUN_0065DB10` also adds 1 to the container's count `[0x017BE700]` and, when `[0x00CFB58A]` is
/// set, reports the attach to `FUN_00665590` with the container's id `[0x017BE6BC]` (89 in the mid-mission
/// dump); this logs both as unported.
pub fn read_homing_targets(we: &WorldEntity) -> Result<BTreeMap<u32, HomingTarget>, String> {
    let records = read_class(we, "HomingTarget", |f| {
        let held = |name: &str| f.values.iter().any(|(k, _)| *k == pandemic_hash_m2(name));
        let float = |name: &str| held(name).then(|| f.f32(name)).transpose();
        let needs_driver = held("NeedsDriver").then(|| f.bit("NeedsDriver")).transpose()?;
        Ok(HomingTarget::from_fields(float("Heat")?, float("Radar")?, float("Grapple")?, needs_driver))
    })?;
    if !records.is_empty() {
        println!("[unported] 0x017BE700 the HomingTarget count is not kept ({} template keys)", records.len());
        println!("[unported] 0x00665590 the HomingTarget attach reports (id 89) are not made");
    }
    Ok(records)
}

impl Default for HomingStats {
    fn default() -> Self {
        Self {
            lock_on_min_weight: 0.0,
            lock_on_max_angle: 10.0,
            lock_on_max_distance: 100.0,
            lock_on_time: 1.0,
            turn_speed: 5.0,
            detonation_distance: 5.0,
        }
    }
}

impl Default for WeaponStats {
    /// The **exe schema defaults** (ecs-01 §WeaponProjectileBase / WeaponScatter / ProjectilePhysics).
    /// These are recovered defaults, not invented placeholders — a weapon that does not override a
    /// field in its `wpn_*` blob genuinely uses these.
    fn default() -> Self {
        Self {
            fire_type: FireType::Automatic,
            clip_size: 30,
            max_ammo_reserve: 60,
            bullets_per_shot: 1,
            rounds_per_reload: -1,
            rate_of_fire: 120.0,
            max_aim_angle_ai: 15.0,
            scatter_min: 1.5,
            scatter_max: 1.5,
            muzzle_velocity: 0.0, // hitscan by default
            damage: 10.0,
            damage_key: crate::damage::DamageKey::BulletLarge,
            homing: None,
            designator: false,
        }
    }
}

impl WeaponStats {
    /// Seconds between shots from `rate_of_fire` (rounds/minute). Guards a zero/negative RoF to one
    /// shot/second so a mis-authored block can't divide-by-zero the fire loop.
    pub fn fire_interval(&self) -> f32 {
        if self.rate_of_fire > 0.0 {
            60.0 / self.rate_of_fire
        } else {
            1.0
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fire_interval_from_rof() {
        let s = WeaponStats::default();
        assert!((s.fire_interval() - 0.5).abs() < 1e-6); // 120 rpm → 0.5 s
        let mut z = WeaponStats::default();
        z.rate_of_fire = 0.0;
        assert_eq!(z.fire_interval(), 1.0); // guard, no div-by-zero
    }

    /// SetAllWeapons' bucket test (`cmp [eax],0`, `0x005BF324`): TYPE 0 is Primary, every other value
    /// (1, and a modded 2 or `u32::MAX`) Secondary.
    #[test]
    fn the_slot_class_is_the_exe_zero_test() {
        use crate::components::EquipmentType;
        let row = |equipment_type| EquipmentRecord {
            equipment_type,
            equipment_class: 0,
            equipment_name: 0,
            equip_local_hardpoint: 0,
            equip_remote_hardpoint: 0,
            offhand_equip_local_hardpoint: 0,
            offhand_equip_remote_hardpoint: 0,
            dual_wield: false,
        };
        let classes: Vec<EquipmentType> = [0, 1, 2, u32::MAX].into_iter().map(|t| row(t).slot_class()).collect();
        assert_eq!(classes, [EquipmentType::Primary, EquipmentType::Secondary, EquipmentType::Secondary, EquipmentType::Secondary]);
    }

    #[test]
    fn defaults_are_the_exe_schema_defaults() {
        let s = WeaponStats::default();
        assert_eq!(s.clip_size, 30);
        assert_eq!(s.max_ammo_reserve, 60);
        assert_eq!(s.bullets_per_shot, 1);
        assert_eq!(s.rate_of_fire, 120.0);
        assert_eq!(s.max_aim_angle_ai, 15.0);
    }

    /// Gate G0: [`round_interval`] against `gate_data/weapons/rate_of_fire_interval.tsv`, the interval
    /// bits the exe's single-precision formula gives every RateOfFire the retail templates author
    /// (generator `weapons_damage/gates/gen_rate_of_fire_interval.py` in the notes repo; the live
    /// RuntimeWeaponProjectile values `0x3E088888` 450, `0x3ECCCCCC` 150, `0x3E999999` 200 and
    /// `0x3DA3D709` 750 of the mid-mission capture are among its rows).
    #[test]
    fn round_interval_matches_the_exe_formula_for_every_retail_rate_of_fire() {
        let table = include_str!("../gate_data/weapons/rate_of_fire_interval.tsv");
        let mut rows = 0;
        for line in table.lines().skip(1) {
            let cols: Vec<&str> = line.split('\t').collect();
            let rof: f32 = cols[0].parse().unwrap_or_else(|e| panic!("{line}: {e}"));
            let want = u32::from_str_radix(cols[1].trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{line}: {e}"));
            assert_eq!(round_interval(rof).to_bits(), want, "RateOfFire {rof}");
            rows += 1;
        }
        assert_eq!(rows, 23, "the table's row count");
    }
}

/// Game-gated: built by the `retail` feature, reads the `vz.wad` named by the repo-root
/// `.mercs2-local.toml`, and fails if it is absent.
#[cfg(all(test, feature = "retail"))]
mod retail {
    use super::*;
    use mercs2_formats::ffcs::load_ffcs_archive;
    use mercs2_formats::sges::decompress_block;
    use mercs2_formats::ucfx::parse_block_entry_table;
    use mercs2_formats::worldentity::{RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};

    fn retail_worldentity() -> WorldEntity {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let wad = mercs2_formats::game_paths::local_config_vz_wad(root).unwrap_or_else(|e| panic!("{e}"));
        let mut f = std::fs::File::open(&wad).unwrap_or_else(|e| panic!("{}: {e}", wad.display()));
        let size = f.metadata().expect("stat vz.wad").len();
        let archive = load_ffcs_archive(&mut f, size).expect("read FFCS");
        let rows: Vec<_> = archive.aset.iter().filter(|a| a.asset_hash == RETAIL_WORLDENTITY_NAME_HASH).collect();
        assert_eq!(rows.len(), 1, "one ASET row names the worldentity");
        let dec = decompress_block(&mut f, &archive.indx, rows[0].block_index()).expect("decompress");
        let (_n, entries) = parse_block_entry_table(&dec);
        let mut pos = 4 + 16 * entries.len();
        for e in &entries {
            let end = pos + e.chunk_size as usize;
            if e.type_hash == WORLDENTITY_TYPE_HASH && e.name_hash == RETAIL_WORLDENTITY_NAME_HASH {
                return WorldEntity::parse(&dec[pos..end]).unwrap_or_else(|e| panic!("worldentity: {e}"));
            }
            pos = end;
        }
        panic!("the block has no worldentity chunk")
    }

    /// Every retail `HomingTarget` record reads by the loader's field names, and the heats are not all the default.
    #[test]
    fn the_homing_target_records_read() {
        let t = read_homing_targets(&retail_worldentity()).unwrap_or_else(|e| panic!("{e}"));
        assert!(!t.is_empty(), "no HomingTarget record");
        assert!(t.values().any(|h| h.heat != 0.25), "every heat is the default");
        println!("retail HomingTarget: {} template keys", t.len());
    }

    /// The Carbine (`0x80007212`, the vzacon001 starting primary) and its "Carbine Bullet"
    /// (`0x8000AF92`) read the values `mercs2_probe weapon-configs` exports
    /// (`docs/data/weapon_fields.tsv` rows of those keys), and every gun's AmmoTemplate has a
    /// `ProjectilePhysics` record or is 0.
    #[test]
    fn the_carbine_and_its_bullet_read_their_authored_records() {
        let t = WeaponTemplates::read(&retail_worldentity()).unwrap_or_else(|e| panic!("{e}"));
        let w = t.projectile_base[&0x8000_7212];
        assert_eq!((w.fire_type, w.ammo_template, w.rate_of_fire, w.clip_size, w.max_ammo_reserve), (0, 0x8000_AF92, 562.0, 30, 9));
        assert_eq!((w.tracer_round, w.bullets_per_shot, w.rounds_per_reload, w.max_ammo_reserve_modifier), (1, 1, 0, 3));
        assert_eq!((w.max_aim_angle, w.max_aim_angle_ai, w.first_magazine, w.fire_from_reticle), (0.0, 15.0, 255, 1));
        let s = t.scatter[&0x8000_7212];
        assert_eq!((s.low_skill_scatter, s.center_bias, s.aim_mode_min, s.aim_mode_max, s.min, s.max), (1.0, 0.0, 1.0, 1.5, 1.0, 2.0));
        assert_eq!(s.per_shot.to_bits(), 0.2f32.to_bits());
        assert_eq!(t.barrel[&0x8000_7212].hard_point, pandemic_hash_m2("hp_barreltip_a"));
        let e = t.equipment[&0x8000_7212];
        assert_eq!((e.equipment_class, e.equip_remote_hardpoint, e.offhand_equip_remote_hardpoint), (pandemic_hash_m2("rifle"), pandemic_hash_m2("bone_attach_rhand"), pandemic_hash_m2("bone_attach_lhand")));
        let p = t.projectile_physics[&0x8000_AF92];
        assert_eq!((p.damage, p.damage_dropoff_start, p.damage_dropoff_stop, p.damage_minimum, p.gravity_scale, p.hero_multiplier), (6.0, 15.0, 50.0, 3.0, 0.0, 3.0));
        assert_eq!(p.damage_dropoff.to_bits(), 0.1f32.to_bits());
        let v = t.controller_velocity[&0x8000_AF92];
        assert_eq!((v.velocity, v.max_velocity, v.human_boost), (42.5, 300.0, 8.0));
        assert_eq!(t.damage_key[&0x8000_AF92], pandemic_hash_m2("Bullet"));
        assert_eq!(pandemic_hash_m2("Car"), 0xCE27_C791, "the Car surface key the exe's 0x00631FB0 returns (ws-weapons55)");
        assert_eq!(t.modifier_key[&0x8000_6385], pandemic_hash_m2("Car"), "Offroad Motorcycle (AL) (Driver): a car");
        assert_eq!(t.modifier_key[&0x8000_6E3C], pandemic_hash_m2("Human"), "Allied Soldier: a human (the negative control)");
        assert_eq!(t.modifier_key[&0x8000_74C2], pandemic_hash_m2("WeakPointTank"), "M1A2 (Full): record 0 (its record 1 is Tank)");
        assert!(!t.modifier_key.contains_key(&0x4000_0001), "a runtime key has no template row");
        assert_eq!(t.projectile_base.len(), 277, "template keys with a WeaponProjectileBase record");
    }

    /// The ParticleKey rows (`0x00DF8710`, HANDOVER_IMPACT_19T section 1.2): a soldier's default is Flesh, a helmeted VZ heavy
    /// adds `Bone_Head` -> HeadshotHelmet, a car's is Vehicle; the lookup of a bone the template has no record of gives its default.
    #[test]
    fn the_particle_key_rows_read_flesh_helmet_and_vehicle() {
        let t = WeaponTemplates::read(&retail_worldentity()).unwrap_or_else(|e| panic!("{e}"));
        let (flesh, helmet, vehicle) = (pandemic_hash_m2("Flesh"), pandemic_hash_m2("HeadshotHelmet"), pandemic_hash_m2("Vehicle"));
        assert_eq!((flesh, helmet, vehicle), (0x1A25_FA25, 0xF7F3_B4D4, 0x2B8D_1FDF));
        let head = pandemic_hash_m2("Bone_Head");
        let soldier = &t.particle_key[&0x8000_6E3C];
        assert_eq!(soldier, &[(0, flesh)], "Allied Soldier");
        assert_eq!(particle_key_of(soldier, head), Some(flesh), "no Bone_Head record: the default");
        let heavy = &t.particle_key[&0x8000_687C];
        assert!(heavy.contains(&(0, flesh)) && heavy.contains(&(head, helmet)), "VZ Heavy (RPG): {heavy:08X?}");
        assert_eq!(particle_key_of(heavy, head), Some(helmet));
        assert_eq!(particle_key_of(heavy, 0), Some(flesh));
        assert!(t.particle_key.values().any(|rows| particle_key_of(rows, 0) == Some(vehicle)), "some template's default is Vehicle");
        assert!(!t.particle_key.contains_key(&0x4000_0001), "a runtime key has no template row");
        // SoundKey rows: the Carbine Bullet's own record, and a soldier's.
        println!("SoundKey rows: Carbine Bullet {:08X?}, Allied Soldier {:08X?}", t.sound_key.get(&0x8000_AF92), t.sound_key.get(&0x8000_6E3C));
        assert!(!t.sound_key.is_empty(), "the SoundKey class has records");
    }

    /// The dock rows the holster attach's dock pick walked on the new-game capture (notes
    /// `weapons_damage/gates/run_holster_attach.py`, `no_model`): the Carbine template's four
    /// `{LocalHardpoint, RemoteHardpoint}` in that order; the Grenade (`0x80002331`) and C4 (`0x80005FD3`)
    /// templates have none (the dock pick answers none, so their holster records hang at hardpoint 0, as the
    /// capture's do).
    #[test]
    fn the_carbine_docks_are_the_rows_the_dock_pick_walked() {
        let docks = read_equipment_docks(&retail_worldentity()).unwrap_or_else(|e| panic!("{e}"));
        let pairs: Vec<(u32, u32)> = docks[&0x8000_7212].iter().map(|d| (d.local_hardpoint, d.remote_hardpoint)).collect();
        assert_eq!(
            pairs,
            [
                (pandemic_hash_m2("hp_dock_left"), 0x84FD_D93A),
                (pandemic_hash_m2("hp_dock_left"), pandemic_hash_m2("bone_attach_backleft")),
                (pandemic_hash_m2("hp_dock_right"), pandemic_hash_m2("bone_attach_backright")),
                (pandemic_hash_m2("hp_dock_right"), 0x1627_E091),
            ]
        );
        assert!(!docks.contains_key(&0x8000_2331) && !docks.contains_key(&0x8000_5FD3), "Grenade / C4 have no dock rows");
    }

    /// `RuntimeWeaponProjectile::build` (`FUN_00666220`) on the Carbine equals the hero carbine's live
    /// record in the new-game capture (`RuntimeWeaponProjectile` key `0x40005256` at `0x20BA0458`, read with
    /// `mercs2_probe dump-pool`), whose `+0x4C` names its linked magazine `0x40005257`. Flag bits
    /// `0x0800`–`0x8000` are outside what the builder writes and are not compared.
    #[test]
    fn the_carbine_builds_the_captured_firing_state() {
        use crate::components::RuntimeWeaponProjectile;
        let t = WeaponTemplates::read(&retail_worldentity()).unwrap_or_else(|e| panic!("{e}"));
        let r = RuntimeWeaponProjectile::build(&t, 0x4000_5256, 0x8000_7212, 0x4000_5257).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((r.ammo_template, r.hard_point, r.magazine), (0x8000_AF92, 0xB148_6EF3, 0x4000_5257));
        assert_eq!(
            [r.interval.to_bits(), r.cone_player.to_bits(), r.cone_ai.to_bits(), r.scatter_cur.to_bits()],
            [0x3DDA_A5CF, 0x3F7A_E148, 0x3F77_4B40, 0x3F80_0000]
        );
        assert_eq!(r.flags & 0x07FF, 0x4BF8 & 0x07FF);
        assert_eq!(
            [r.rounds_this_hold, r.tracer_round, r.bullets_per_shot, r.barrel_cycle, r.barrel_count, r.first_magazine],
            [0x00, 0x01, 0x01, 0xFF, 0x00, 0x00]
        );
        assert_eq!([r.aim_cap_player.to_bits(), r.aim_cap_ai.to_bits()], [0, 0]);
    }

    /// The EXT's roof gun template `0x8000ACD0` has no Equipment record: `build_mounted` (`FUN_00666220`
    /// `0x00666316`) leaves flag `0x08` clear, takes RateOfFire 450 (7.5 rounds a second), the shooter and the
    /// MaxAimAngle caps in radians.
    #[test]
    fn the_roof_gun_builds_the_mounted_firing_state() {
        use crate::components::{RuntimeWeaponProjectile, RWP_HUMAN_HELD};
        let t = WeaponTemplates::read(&retail_worldentity()).unwrap_or_else(|e| panic!("{e}"));
        assert!(!t.equipment.contains_key(&0x8000_ACD0));
        assert!(RuntimeWeaponProjectile::build(&t, 0x4000_0001, 0x8000_ACD0, 0).is_err());
        assert_eq!(RuntimeWeaponProjectile::unported_branch(&t, 0x8000_ACD0), None);
        let r = RuntimeWeaponProjectile::build_mounted(&t, 0x4000_0001, 0x8000_ACD0, 0, true, 0x4000_1234, None).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.flags & RWP_HUMAN_HELD, 0);
        assert_eq!(r.shooter, 0x4000_1234);
        assert_eq!(r.interval.to_bits(), crate::stats::round_interval(450.0).to_bits());
        let w = t.projectile_base[&0x8000_ACD0];
        assert_eq!(r.aim_cap_player.to_bits(), (w.max_aim_angle * f32::from_bits(0x3C8E_FA35)).to_bits());
    }

    /// The RPG Rocket `0x80004373` wanders 20 degrees an axis without damping, half that when fired crouched, and draws two
    /// `global_ribbon_RPG` (`0x80009201`): a point lives 0.3 s, the picture runs over 6 m, 25 cm across.
    #[test]
    fn the_rpg_rocket_wanders_and_draws_ribbons() {
        let t = WeaponTemplates::read(&retail_worldentity()).unwrap_or_else(|e| panic!("{e}"));
        let n = t.flight_noise[&0x8000_4373];
        assert_eq!((n.angles, n.damping, n.crouch_modifier, n.self_correcting), ([20.0; 3], 0.0, 0.5, 1));
        let r = t.ribbon[&0x8000_9201];
        assert_eq!((r.model, r.material), (0x64B3_6887, pandemic_hash_m2("fx_missile_trail")));
        assert_eq!((r.old_colour, r.new_colour), (0xFFFF_FFFF, 0xFFFF_FFFF));
        assert_eq!((r.life, r.picture_length, r.width, r.least_speed, r.stopped), (0.3, 6.0, 0.25, 0.0, false));
        assert!(t.ribbon[&0x8000_90EF].stopped, "global_ribbon_grenade waits for the throw");
    }

    /// The Carbine's muzzle flash template `0x8000AED5` plays `global_muzzleflash_blue` for 0.02 s and deletes itself
    /// (`weapon_fields.tsv` rows 32670-32676); every muzzle flash template of every weapon has such a row.
    #[test]
    fn the_carbine_flash_template_plays_the_blue_flash() {
        let t = WeaponTemplates::read(&retail_worldentity()).unwrap_or_else(|e| panic!("{e}"));
        let e = t.effects[&0x8000_7212];
        assert_eq!((e.muzzle_flash_hardpoint, e.muzzle_flash_template), (0xB148_6EF3, 0x8000_AED5));
        let r = t.red_effect[&0x8000_AED5];
        assert_eq!(r.effect, pandemic_hash_m2("global_muzzleflash_blue"));
        assert_eq!((r.effect, r.duration.to_bits(), r.particles_per_meter, r.auto_delete), (0x6ADE_ED35, 0.02f32.to_bits(), 0.0, 1));
        for (weapon, fx) in &t.effects {
            if fx.muzzle_flash_template != 0 {
                assert!(t.red_effect.contains_key(&fx.muzzle_flash_template), "weapon 0x{weapon:08X}: flash template 0x{:08X} has no RedEffectComponent", fx.muzzle_flash_template);
            }
        }
    }

    /// The WeaponScatter records the gate tables were generated from (the `#` lines of
    /// `g1_scatter_decay.tsv`, read from the captures) equal the shipped templates' records: the
    /// mid-mission hero's Assault Rifle (`0x8000436F`) and the new-game Carbine (`0x80007212`).
    #[test]
    fn the_gated_scatter_records_are_the_templates_records() {
        let t = WeaponTemplates::read(&retail_worldentity()).unwrap_or_else(|e| panic!("{e}"));
        let bits = |s: &WeaponScatter| [s.low_skill_scatter, s.center_bias, s.aim_mode_min, s.aim_mode_max, s.min, s.max, s.per_shot].map(f32::to_bits);
        assert_eq!(bits(&t.scatter[&0x8000_436F]), [0x3FC0_0000, 0, 0x3FC0_0000, 0x3FC0_0000, 0x3FC0_0000, 0x4040_0000, 0x3E4C_CCCD]);
        assert_eq!(bits(&t.scatter[&0x8000_7212]), [0x3F80_0000, 0, 0x3F80_0000, 0x3FC0_0000, 0x3F80_0000, 0x4000_0000, 0x3E4C_CCCD]);
    }
}
