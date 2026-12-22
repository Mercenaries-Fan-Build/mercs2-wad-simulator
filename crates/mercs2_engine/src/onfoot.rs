//! The on-foot mapper `FUN_0069C100` (vtable `0xBCE550`, built by the on-foot state's enter
//! `FUN_006AA5B0`): this frame's input record ([`InputRecord`]) into the records the hero's physics
//! actor and the human camera take ([`docs/reverse_engineer/controls/onfoot_velocity_and_camera.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/controls/onfoot_velocity_and_camera.md) and
//! [`README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/controls/README.md) §3 of the notes repo; pc-v10 addresses).
//!
//! * **Move** (`0x69C733`–`0x69C746`): `X = ax(9, 10)` (MoveLeft − MoveRight), `Y = ax(11, 12)`
//!   (Forward − Backward); Walk held scales `Y` by 0.4 (`[0xBA8724]`); the move is
//!   `X·(fz, 0, −fx) + Y·f` with `f` the camera's flattened look; zero during the 0.25 s after a crouch
//!   starts; a move shorter than 0.25 is lengthened to 0.25 (`0x0625` its square).
//! * **Look** (`0x69C532`–`0x69C564`, `0x69C44B`–`0x69C4D5`): the right stick `ax(14, 13)` yaw and
//!   `ax(15, 16)` pitch, and the mouse × its sensitivity, which is read without the mask and so still
//!   turns the camera under `Player.SetInputEnabled(false)`.
//! * **Sprint** (`0x69D350`): Sprint pressed or held with none of PrimaryAttack, SecondaryAttack and
//!   Crouch pressed or held posts the sprint request and the neutral stance.
//! * **Jump** (`0x69D458`–`0x69D596`): Jump pressed within the physics actor's jump grace
//!   ([`PlayerController::may_jump`]) gives `JumpMoving` or `JumpStationary` and the jump.
//! * **The weapon section** (`0x69D6B4`–`0x69DA8D`, [`MapperWeapons`]): the RuntimeInventory `+0x00` weapon read at
//!   `0x69C2CC`, run only with byte `+0x1E` of the HSM human's current state record (`[esp+0x1F]`, `0x69C245`). A gun
//!   in stance 2 takes the aim point `player+0x124` (`0x51FE70`, `0x69D968`). PrimaryAttack held: with the press gate
//!   (`[esp+0x17]`, `0x69C262`–`0x69C2B0`) the gun's aim time is stamped every held frame (`0x69D8B9`), then CanFire:
//!   the stance-2 post after it (`0x69D93E`) and TriggerPress (`0x69D95B`) except on the press frame (`0x69D94B`); else
//!   CanReload → Reload, else the dry-fire test → its stance-2 post (`0x69DA20`). Released: TriggerRelease
//!   (`0x69DA88`). Every frame in stance 2 whose state record is absent or has `+0x1D` 0 posts stance 0 (`0x69CBDC`),
//!   and a weapon in use that is not the secondary is released when the press gate is shut (`0x69C2E6`–`0x69C2FE`).
//!   The aim stance falls back to neutral once the stamp is older than `ControllerPlayer.TimeForAimState`
//!   (`0x69C95C`–`0x69C9AE`).
//! * **Crouch** (`0x69DF4F`, `0x69E092`, `0x69E1C1`–`0x69E2DD`): hold to crouch. Upright and not
//!   firing, Crouch pressed or held crouches, locks the move for 0.25 s and, with `Player.SetAimMode`
//!   on (`player+0x464`), posts the aim stance, as it does each frame Crouch stays held while moving;
//!   crouched with Crouch let go, the hero stands. The camera hears Crouch held or not every frame.
//!
//! Not modelled, for the reads they rest on are not done: the state graph's action gate on sprint
//! (Action `Idle`), the second jump gate (`FUN_004244E0`, ≥ 1 s between jumps while `proxy+0xC4` >
//! 0.3), the scripted move-to and the in-vehicle posture's branches, the underwater facing, the
//! reticle's offset in the aim ray (`Player+0x118`: the aim is the
//! camera's look here), and the jump's lag behind the press (the take-off waits for the jump
//! animation's "Jump" event, `FUN_0068A2C0`, whose source is not read: here it is the same frame).

use mercs2_core::glam::Vec3;

use crate::combat::components::{RuntimeWeapon, RuntimeWeaponProjectile};
use crate::combat::firing::{self, FireHost, FireRecords, InventoryWords};
use crate::combat::reload;
use crate::human_camera::message;
use crate::player::{Gait, JumpCommand, LocomotionInput, PlayerController, Stance};
use crate::vehicle::controls::{look, pad, CameraRecord, InputRecord};

/// The mask the on-foot state's mapper reads under (`FUN_006AA740`, the state's `vt+0x3C`): bits 1–22
/// and 25 (Walk).
pub const ON_FOOT_MASK: u64 = 0x027F_FFFE;

/// The mask bits `FUN_006AA740` clears while `player+0x463` (`Player.SetInPmc`) is set (`AND 0xFF89FE3F`, `0x6AA761`):
/// bits 6 Jump, 7 Reload, 8 MeleeAttack, 17 Crouch, 18 SecondaryAttack, 20 PrimaryAttack, 21 PrimarySwitch, 22 Binoculars.
pub const IN_PMC_CLEARED: u32 = 0x0076_01C0;

/// The record the on-foot mapper is called with (`0x6AA761`..`0x6AA78B`): with `in_pmc` the record's mask word
/// (`+0x48`) is ANDed with `0xFF89FE3F` and its high word (`+0x4C`) is 0 for the call; the exe writes the original
/// back after the call (`0x6AA78D`, `0x6AA791`), which here is the caller keeping `rec`.
pub fn in_pmc_record(rec: &InputRecord, in_pmc: bool) -> InputRecord {
    if !in_pmc {
        return *rec;
    }
    InputRecord { mask: u64::from(rec.mask as u32 & !IN_PMC_CLEARED), ..*rec }
}

/// The record the game gives the on-foot mapper: [`in_pmc_record`] with the local player's `player+0x463`
/// (`Player.SetInPmc`); no local player, no mask (`0x6AA750` reads the player the state belongs to).
pub fn mapper_record(rec: &InputRecord, local: Option<&mercs2_player::PlayerObject>) -> InputRecord {
    in_pmc_record(rec, local.is_some_and(|p| p.in_pmc))
}

/// The pad bytes the on-foot mapper reads besides the vehicle mappers' ([`pad`]).
pub mod onfoot_pad {
    /// `Sprint`.
    pub const SPRINT: u8 = 19;
    /// `PrimaryAttack`.
    pub const PRIMARY_ATTACK: u8 = 20;
    /// `Walk`.
    pub const WALK: u8 = 25;
    /// `MeleeAttack` (`0x69D599`).
    pub const MELEE_ATTACK: u8 = 8;
    /// `PrimarySwitch` (`0x69DB11`).
    pub const PRIMARY_SWITCH: u8 = 21;
    /// `SelectUp` / `SelectDown` / `SelectRight` (the d-pad, `0x69DB21`..`0x69DB78`).
    pub const SELECT_UP: u8 = 1;
    pub const SELECT_DOWN: u8 = 2;
    pub const SELECT_RIGHT: u8 = 4;
}

/// Walk held scales the forward axis by this (`[0xBA8724]`).
const WALK_SCALE: f32 = 0.4;
/// A move shorter than this is lengthened to it (its square `0.0625`).
const MIN_MOVE: f32 = 0.25;
/// The move lock after a crouch starts, seconds.
const CROUCH_MOVE_LOCK: f32 = 0.25;

/// What the mapper reads of the world besides the input record.
#[derive(Clone, Copy)]
pub struct OnFootContext<'a> {
    /// The hero's physics actor.
    pub player: &'a PlayerController,
    /// The hero's stance, its RTHuman `+0x3C` bits 0–1 ([`PlayerController::stance`]); `None` without the record.
    pub stance: Option<Stance>,
    /// The rendered camera's look direction: the move's basis, and the aim.
    pub look: Vec3,
    /// `player+0x464`, `Player.SetAimMode`.
    pub aim_mode: bool,
    /// The hero template's `ControllerPlayer.TimeForAimState`.
    pub time_for_aim_state: f32,
    /// The character's key (`ebx`, the posts' first word).
    pub character: u32,
    /// The character's RuntimeInventory `+0x00`, `+0x04` and `+0x20` (`0x69C2CC`..`0x69C2D8`; 0 without a row).
    pub inventory: Option<[u32; 3]>,
    /// Bytes `+0x1D` and `+0x1E` of the HSM human's current state record (`[+0x64]+0x1C`); `None` without one.
    pub state_record: Option<(u8, u8)>,
    /// The PhysicsActor object's `+0x2F4`, the grapple byte (`Human.IsGrappling`).
    pub grappling: bool,
    /// `player+0x1A4` and `player+0x1A8` not 0 (`0x69C27A`, `0x69C283`).
    pub player_1a4_1a8: bool,
    /// `0x41FB40(player)`: a joined local player (`+0x30` not -1, `+0x58` 0).
    pub local: bool,
    /// `0x4BDFF0(player)`: a joined remote player (`+0x30` not -1, `+0x58` not 0).
    pub remote: bool,
    /// `[[0x1175C7C]+4]` is `0x57B5E35A`, `pandemic_hash_m2("ingame")`: the current game state.
    pub in_game: bool,
    /// `player+0x124`: the aim point PlayerReticleUpdate left.
    pub aim_point: [f32; 3],
    /// `player+0x13C`: the reticle ray's direction, the vector `0x69B9A0` throws along (the camera's look tilted up by the
    /// reticle's screen height, `0x6A2A01`).
    pub reticle_direction: Vec3,
    /// `0x51DB20(character)`: the Run / Idle choice of the reload body, from the Xbox twin `FUN_82282CC8` (INFERRED, Xbox
    /// twin; the PC virtual `+0xE0` is a VM slot, unread): crouched, any movement; standing, faster than a walk.
    pub moving: bool,
    /// `0x4E0BD0(character)` non-null (INFERRED: the character is an active player entry).
    pub player_entry: bool,
    /// The posture hash of the HumanStateMachine record (`humrec+4`: Upright `0x12C07B18`, Crouched `0xC8886020`, ...); 0
    /// without a record.
    pub posture: u32,
}

/// The event the mapper posts to crouch (`0xE861BC73`, `pandemic_hash_m2("Crouch")`).
pub const EVENT_CROUCH: u32 = 0xE861_BC73;
/// The event the mapper posts to stand (`0xAB3B572B`, `pandemic_hash_m2("Stand")`).
pub const EVENT_STAND: u32 = 0xAB3B_572B;
/// The melee request the mapper posts on MeleeAttack pressed (`0x69D5B1`), which the melee object's reader `0x4CD2E0` takes.
pub const EVENT_MELEE: u32 = 0xBC11_E4B7;

/// What the mapper's weapon section reads and writes outside the mapper: the records of the fire path
/// ([`crate::combat::firing`]), copied out and written back, its host, and the reports of the hand-offs it reaches.
pub trait MapperWeapons {
    /// `FUN_005857E0` on RuntimeWeapon `0x017BEC08` (and the RuntimeWeaponProjectile `0x017BEC58` row) of `weapon`; `None`
    /// without a RuntimeWeapon row.
    fn rows(&self, weapon: u32) -> Result<Option<(RuntimeWeapon, Option<RuntimeWeaponProjectile>)>, String>;
    /// The RuntimeInventory (`0x017BF3D8`) of `owner` as words; `None` without a row.
    fn inventory(&self, owner: u32) -> Result<Option<InventoryWords>, String>;
    /// Write back `weapon`'s rows and its owner's weapon in use.
    fn store(&mut self, weapon: u32, rw: &RuntimeWeapon, rwp: Option<&RuntimeWeaponProjectile>, inventory: Option<&InventoryWords>) -> Result<(), String>;
    /// The fire path's host.
    fn host(&mut self) -> &mut dyn FireHost;
    /// One line for a hand-off to code no stream has ported (user rule 2026-12-05).
    fn report(&mut self, address: u32, what: &str);
}

/// The post `0x423D10` makes for a reloading gun's held trigger (`0x69D8F9`): `{character, 0xFA39962E, 0}`.
pub const EVENT_RELOAD_HELD: u32 = 0xFA39_962E;

/// [`MapperWeapons`] over the ECS world: the rows are the weapon entity's [`RuntimeWeapon`] and
/// [`RuntimeWeaponProjectile`] and the owner entity's RuntimeInventory, found by key through the GuidMap; the reports are
/// printed once per address.
pub struct EcsMapperWeapons<'a> {
    pub world: &'a mercs2_core::World,
    pub guids: &'a std::cell::RefCell<mercs2_core::GuidMap>,
    pub host: &'a mut dyn FireHost,
    pub reported: &'a mut std::collections::BTreeSet<u32>,
}

impl EcsMapperWeapons<'_> {
    fn entity(&self, key: u32) -> Result<Option<mercs2_core::Entity>, String> {
        Ok(self.guids.try_borrow().map_err(|_| "the on-foot mapper: the GuidMap is borrowed mutably".to_string())?.entity_of(key))
    }
}

impl MapperWeapons for EcsMapperWeapons<'_> {
    fn rows(&self, weapon: u32) -> Result<Option<(RuntimeWeapon, Option<RuntimeWeaponProjectile>)>, String> {
        let Some(e) = self.entity(weapon)? else { return Ok(None) };
        let Ok(rw) = self.world.get::<&RuntimeWeapon>(e).map(|r| *r) else { return Ok(None) };
        Ok(Some((rw, self.world.get::<&RuntimeWeaponProjectile>(e).ok().map(|r| *r))))
    }
    fn inventory(&self, owner: u32) -> Result<Option<InventoryWords>, String> {
        let Some(e) = self.entity(owner)? else { return Ok(None) };
        let Ok(inv) = self.world.get::<&crate::combat::components::RuntimeInventory>(e).map(|i| (*i).clone()) else { return Ok(None) };
        let guids = self.guids.try_borrow().map_err(|_| "the on-foot mapper: the GuidMap is borrowed mutably".to_string())?;
        firing::inventory_words(&inv, &|e| guids.key_of(e)).map(Some)
    }
    fn store(&mut self, weapon: u32, rw: &RuntimeWeapon, rwp: Option<&RuntimeWeaponProjectile>, inventory: Option<&InventoryWords>) -> Result<(), String> {
        let e = self.entity(weapon)?.ok_or_else(|| format!("weapon 0x{weapon:08X}: its entity went in the mapper"))?;
        *self.world.get::<&mut RuntimeWeapon>(e).map_err(|_| format!("weapon 0x{weapon:08X}: its RuntimeWeapon went in the mapper"))? = *rw;
        if let Some(p) = rwp {
            *self.world.get::<&mut RuntimeWeaponProjectile>(e).map_err(|_| format!("weapon 0x{weapon:08X}: its RWP went in the mapper"))? = *p;
        }
        if let Some(words) = inventory {
            let owner = self.entity(rw.owner)?.ok_or_else(|| format!("weapon 0x{weapon:08X}: its owner 0x{:08X} has no entity", rw.owner))?;
            let mut inv = self.world.get::<&mut crate::combat::components::RuntimeInventory>(owner).map_err(|_| format!("0x{:08X}: its RuntimeInventory went in the mapper", rw.owner))?;
            let guids = self.guids.try_borrow().map_err(|_| "the on-foot mapper: the GuidMap is borrowed mutably".to_string())?;
            firing::store_in_use(&mut inv, words, &|k| guids.entity_of(k))?;
        }
        Ok(())
    }
    fn host(&mut self) -> &mut dyn FireHost {
        &mut *self.host
    }
    fn report(&mut self, address: u32, what: &str) {
        if self.reported.insert(address) {
            println!("[unported] 0x{address:08X} on-foot mapper: {what}");
        }
    }
}

/// One frame of the mapper's output.
#[derive(Clone, Debug)]
pub struct OnFootFrame {
    /// For the hero's physics actor.
    pub locomotion: LocomotionInput,
    /// The jump command given to the state graph, when the hero jumps.
    pub jump: Option<JumpCommand>,
    /// For the human camera, in order.
    pub camera: Vec<CameraRecord>,
    /// What the reload started this frame hands on: the owner posts (`0x423D10`), the magazine events, the hand-offs
    /// with no port ([`reload::ReloadPorts`]).
    pub reload: reload::ReloadPorts,
    /// PrimarySwitch pressed (pad 21), or SelectRight pressed with SelectUp and SelectDown neither held nor pressed
    /// (`0x69DB11`..`0x69DB86`), with a joined local player (`0x41FB40`) and the section byte: `FUN_00527950(character, 0)`.
    pub primary_switch: bool,
    /// The thrown secondary's press and release this frame (`0x69DC3B`..`0x69DDB2`).
    pub throws: Vec<ThrowEvent>,
}

/// What the secondary section hands on for a thrown weapon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ThrowEvent {
    /// `TriggerPress(secondary)` (`0x69DCA9`, `0x51DE30`): the grab.
    Press { weapon: u32 },
    /// `TriggerRelease(secondary, speed)` (`0x69DDAA`, `0x51DFA0`) with the aim vector `0x51FE20` stored: the speed and the
    /// unit direction of `0x69B9A0`.
    Release { weapon: u32, speed: f32, dir: Vec3 },
}

/// The mapper's own state.
#[derive(Clone, Debug, Default)]
pub struct OnFootMapper {
    clock: f64,
    /// `mapper+0x10`: when PrimaryAttack last stamped the aim stance.
    aim_stamp: Option<f64>,
    /// `mapper+0x26` / `+0x28`: the move lock's time left.
    move_lock: f32,
    /// The state graph's posture as the last frame read it ([`OnFootContext::posture`]): crouched after the graph took
    /// `Crouch` (`0xE861BC73`), upright after it took `Stand` (`0xAB3B572B`).
    pub crouched: bool,
    /// `mapper+0x25`: set when CanFire answers true (`0x69D8E1`), cleared by the dry fire (`0x69D9E8`).
    dry_fire_latch: bool,
    /// The thrown secondary was pressed and not yet released. STAND-IN for the weapon's throw state (`rw+0x2C`, `0x5192F0`),
    /// whose press and release (`0x69416F`, `0x51E040`) are not ported.
    grenade_held: bool,
}

/// Run `f` on `weapon`'s records, copied out of `w` and written back after; `None` without a RuntimeWeapon row.
pub fn on_records<T>(w: &mut dyn MapperWeapons, weapon: u32, f: impl FnOnce(FireRecords<'_>, &mut dyn FireHost) -> Result<T, String>) -> Result<Option<T>, String> {
    let Some((mut rw, mut rwp)) = w.rows(weapon)? else { return Ok(None) };
    let mut inventory = w.inventory(rw.owner)?;
    let out = f(FireRecords { weapon: &mut rw, rwp: rwp.as_mut(), inventory: inventory.as_mut(), rt_human: None }, w.host())?;
    w.store(weapon, &rw, rwp.as_ref(), inventory.as_ref())?;
    Ok(Some(out))
}

/// A seated rider's PrimaryAttack on the gun at his RuntimeInventory `+0x08` (`gun`, not 0): the gun path of the
/// weapon section ([`OnFootMapper::weapon_section`]) without the aim stance, the aim stamp or the reload event, which are
/// the on-foot human's. The held trigger presses while CanFire answers true, the release releases.
pub fn seated_gun_trigger(rec: &InputRecord, gun: u32, aim_point: [f32; 3], w: &mut dyn MapperWeapons) -> Result<(), String> {
    use onfoot_pad::PRIMARY_ATTACK;
    let Some((rw, _)) = w.rows(gun)? else { return Ok(()) };
    if rec.held(PRIMARY_ATTACK) {
        // The gun's aim target is the player's reticle point, as the on-foot gun's (INFERRED: the seated writer is not read).
        on_records(w, gun, |r, _| Ok(firing::set_aim_target(gun, Some(r.weapon), aim_point)))?;
        let inventory = w.inventory(rw.owner)?;
        if firing::can_fire(gun, Some(&rw), inventory.as_ref(), w.host())? {
            on_records(w, gun, |r, h| firing::trigger_press(r, gun, false, h))?;
        }
    } else if rec.released(PRIMARY_ATTACK) {
        on_records(w, gun, |r, h| firing::trigger_release(r, gun, firing::RELEASE_AIM, false, h))?;
    }
    Ok(())
}

impl OnFootMapper {
    /// Map a frame of `dt` seconds; the weapon section calls the fire path through `weapons`.
    pub fn map(&mut self, rec: &InputRecord, ctx: OnFootContext, dt: f32, weapons: &mut dyn MapperWeapons) -> Result<OnFootFrame, String> {
        use onfoot_pad::{PRIMARY_ATTACK, SPRINT, WALK};
        self.clock += dt as f64;
        let mut camera = vec![
            CameraRecord { h0: 0, h1: 0, id: look::YAW, value: rec.axis(pad::LOOK_RIGHT, pad::LOOK_LEFT) },
            CameraRecord { h0: 0, h1: 0, id: look::PITCH, value: rec.axis(pad::LOOK_UP, pad::LOOK_DOWN) },
            CameraRecord { h0: 0, h1: 0, id: look::MOUSE_X, value: rec.mouse[0] * rec.mouse_scale },
            CameraRecord { h0: 0, h1: 0, id: look::MOUSE_Y, value: rec.mouse[1] * rec.mouse_scale },
        ];
        let either = |i: u8| rec.pressed(i) || rec.held(i);

        // The press gate `[esp+0x17]` (`0x69C262`..`0x69C2B0`).
        let section = ctx.state_record.map_or(0, |r| r.1) != 0;
        let gate = section && !ctx.grappling && !ctx.player_1a4_1a8 && (!ctx.local || ctx.in_game);
        // A weapon in use that is not the secondary is released while the gate is shut (`0x69C2E6`..`0x69C2FE`).
        if let Some([_, secondary, in_use]) = ctx.inventory {
            if in_use != 0 && in_use != secondary && !gate {
                on_records(weapons, in_use, |r, h| firing::trigger_release(r, in_use, firing::RELEASE_AIM, false, h))?;
            }
        }

        // The aim stance's end.
        let mut stance = None;
        if ctx.stance == Some(Stance::Aim) && self.aim_stamp.is_none_or(|at| self.clock - at > ctx.time_for_aim_state as f64) {
            stance = Some(Stance::Neutral);
        }
        // `0x69CB8D`..`0x69CBDC`: in stance 2 with no state record, or one whose `+0x1D` is 0, the stance-0 post.
        if ctx.stance == Some(Stance::Aim) && ctx.state_record.is_none_or(|r| r.0 == 0) {
            stance = Some(Stance::Neutral);
        }

        // The move.
        let x = rec.axis(pad::MOVE_LEFT, pad::MOVE_RIGHT);
        let mut y = rec.axis(pad::FORWARD, pad::BACKWARD);
        if rec.held(WALK) {
            y *= WALK_SCALE;
        }
        let f = Vec3::new(ctx.look.x, 0.0, ctx.look.z).normalize_or_zero();
        let mut mv = Vec3::new(f.z, 0.0, -f.x) * x + f * y;
        if self.move_lock > 0.0 {
            mv = Vec3::ZERO;
            self.move_lock -= dt;
        }
        let m2 = mv.length_squared();
        if !(m2 > 0.0) {
            mv = Vec3::ZERO;
        } else if MIN_MOVE * MIN_MOVE > m2 {
            mv = mv.normalize() * MIN_MOVE;
        }

        // Sprint.
        let sprint = either(SPRINT) && !either(PRIMARY_ATTACK) && !either(pad::SECONDARY_ATTACK) && !either(pad::CROUCH);
        if sprint {
            stance = Some(Stance::Neutral);
        }

        // Jump.
        let jump = (rec.pressed(pad::JUMP) && ctx.player.may_jump()).then(|| JumpCommand::of_move(mv));

        // The weapon section `0x69D6B4`..`0x69DA8D`.
        let weapon = ctx.inventory.map_or(0, |i| i[0]);
        let mut ports = reload::ReloadPorts { owner_running: ctx.moving, owner_is_player_entry: ctx.player_entry, ..Default::default() };
        // `0x69D599`..`0x69D5C1`: MeleeAttack pressed posts the melee request to the AI ring, for the melee object's reader.
        if rec.pressed(onfoot_pad::MELEE_ATTACK) {
            ports.posts.push([ctx.character, EVENT_MELEE, 0]);
        }
        // `0x69D5CD`..`0x69D5EF`: Reload pressed, then CanReload on the primary, then Reload(weapon, 0).
        if rec.pressed(pad::RELOAD) {
            self.start_reload(weapon, weapons, &mut ports)?;
        }
        if weapon != 0 && section {
            if let Some(s) = self.weapon_section(rec, &ctx, weapon, gate, weapons, &mut ports)? {
                stance = Some(s);
            }
        }

        // `0x69DC1E`..`0x69DDD9`: the secondary section for a thrown weapon. CanFire (`0x51E190`, its thrown branch `0x51E216`
        // not ported) is taken as "a grenade is left" (`RuntimeWeapon +0x24`, the count the HUD shows).
        let mut throws = Vec::new();
        let secondary = ctx.inventory.map_or(0, |i| i[1]);
        if secondary != 0 && gate {
            if let Some((rw, _)) = weapons.rows(secondary)?.filter(|(r, _)| r.flags & 3 == 1) {
                if rec.pressed(pad::SECONDARY_ATTACK) {
                    if rw.reserve > 0 {
                        self.grenade_held = true;
                        throws.push(ThrowEvent::Press { weapon: secondary });
                    }
                } else if rec.released(pad::SECONDARY_ATTACK) && self.grenade_held {
                    self.grenade_held = false;
                    let (speed, dir) = crate::combat::thrown::throw_launch(&crate::combat::thrown::ThrownTable::GRENADE, ctx.reticle_direction, ctx.player_entry);
                    throws.push(ThrowEvent::Release { weapon: secondary, speed, dir });
                }
            }
        }

        // `0x69DAF6`..`0x69DB86`: the weapon change.
        let primary_switch = ctx.local
            && section
            && (rec.pressed(onfoot_pad::PRIMARY_SWITCH)
                || (!(rec.held(onfoot_pad::SELECT_DOWN) || rec.pressed(onfoot_pad::SELECT_DOWN) || rec.held(onfoot_pad::SELECT_UP) || rec.pressed(onfoot_pad::SELECT_UP))
                    && rec.pressed(onfoot_pad::SELECT_RIGHT)));

        // Crouch: the posture is the state graph's (`humrec+4`); the mapper posts `Crouch` or `Stand` and the graph moves.
        self.crouched = ctx.posture == crate::combat::reload::STANCE_CROUCHED;
        if ctx.posture == crate::spawn::DEFAULT_STANCE {
            if either(pad::CROUCH) && !rec.held(PRIMARY_ATTACK) {
                ports.posts.push([ctx.character, EVENT_CROUCH, 0]);
                self.move_lock = CROUCH_MOVE_LOCK;
                if ctx.aim_mode {
                    stance = Some(Stance::Aim);
                }
            }
        } else if self.crouched {
            if !either(pad::CROUCH) {
                ports.posts.push([ctx.character, EVENT_STAND, 0]);
            } else if ctx.aim_mode && ctx.player.gait != Gait::Still {
                stance = Some(Stance::Aim);
            }
        }
        let crouch = if rec.held(pad::CROUCH) { message::CROUCH_HELD } else { message::CROUCH_RELEASED };
        camera.push(CameraRecord { h0: 0, h1: 0, id: crouch, value: 0.0 });

        Ok(OnFootFrame {
            locomotion: LocomotionInput { move_dir: mv, sprint, jump: jump.is_some(), crouch: self.crouched, stance, aim: ctx.look },
            jump,
            camera,
            reload: ports,
            primary_switch,
            throws,
        })
    }

    /// `CanReload(weapon)` then `Reload(weapon, 0)` (`0x69D5E3`..`0x69D5EF`, `0x69D9A6`..`0x69D9B4`).
    fn start_reload(&mut self, weapon: u32, w: &mut dyn MapperWeapons, ports: &mut reload::ReloadPorts) -> Result<(), String> {
        let Some((rw, _)) = w.rows(weapon)? else { return Ok(()) };
        let inventory = w.inventory(rw.owner)?;
        if firing::can_reload(weapon, Some(&rw), inventory.as_ref(), w.host())? {
            on_records(w, weapon, |r, h| reload::reload(weapon, false, r, h, ports))?;
        }
        Ok(())
    }

    /// `0x69D6C7`..`0x69DA8D` for `weapon` (the RuntimeInventory `+0x00` key, not 0) with the section's byte set: the
    /// stance it posts, if any. `gate` is `[esp+0x17]`.
    fn weapon_section(&mut self, rec: &InputRecord, ctx: &OnFootContext, weapon: u32, gate: bool, w: &mut dyn MapperWeapons, ports: &mut reload::ReloadPorts) -> Result<Option<Stance>, String> {
        use onfoot_pad::PRIMARY_ATTACK;
        let rows = w.rows(weapon)?;
        let gun = rows.as_ref().is_some_and(|(r, _)| r.flags & 3 == 0);
        if !gun {
            // `0x69D97E`: `0x69B9A0` then `0x51FE20`, which with no RuntimeWeapon row answers false and writes nothing
            // (`0x51FE33`); `0x69B9A0` stores nothing outside its outputs (ws-weapons47 `d_69b9a0_marks.txt`).
            if rows.is_some() {
                return Err(format!("weapon 0x{weapon:08X}: the on-foot mapper 0x0069D97E: the thrown / trigger weapon's aim (0x0069B9A0, 0x0051FE20) is not ported"));
            }
        } else if ctx.stance == Some(Stance::Aim) {
            if ctx.grappling {
                return Err(format!("weapon 0x{weapon:08X}: the on-foot mapper 0x0069D713..0x0069D852: the grappling hero's aim (0x00532DE0) is not ported"));
            }
            on_records(w, weapon, |r, _| Ok(firing::set_aim_target(weapon, Some(r.weapon), ctx.aim_point)))?;
        }
        // `0x69D859`: no RuntimeWeapon row goes to the release, whose TriggerRelease finds no row (`0x0051DFC1`).
        if rows.is_none() {
            return Ok(None);
        }
        let mut stance = None;
        if rec.held(PRIMARY_ATTACK) {
            if ctx.remote {
                return Err(format!("weapon 0x{weapon:08X}: the on-foot mapper 0x0069D88A: a remote player's container 0x017BE348 is not held"));
            }
            if !gate {
                return Ok(None);
            }
            if gun {
                // `0x69D8B9`: mapper `+0x14` = the clock `0xDCBAD4`, `+0x10` its value, every held frame.
                self.aim_stamp = Some(self.clock);
            }
            let (rw, _) = w.rows(weapon)?.ok_or_else(|| format!("weapon 0x{weapon:08X}: its RuntimeWeapon row went in the mapper"))?;
            let inventory = w.inventory(rw.owner)?;
            if firing::can_fire(weapon, Some(&rw), inventory.as_ref(), w.host())? {
                self.dry_fire_latch = true;
                if gun {
                    if rw.state & 1 != 0 {
                        w.host().post_owner([ctx.character, EVENT_RELOAD_HELD, 0])?;
                    }
                    stance = Some(Stance::Aim);
                    if rec.pressed(PRIMARY_ATTACK) {
                        return Ok(stance);
                    }
                }
                on_records(w, weapon, |r, h| firing::trigger_press(r, weapon, false, h))?;
            } else if firing::can_reload(weapon, Some(&rw), inventory.as_ref(), w.host())? {
                on_records(w, weapon, |r, h| reload::reload(weapon, false, r, h, ports))?;
            } else if firing::dry_fire_test(weapon, Some(&rw), w.host())? {
                if rec.pressed(PRIMARY_ATTACK) || self.dry_fire_latch {
                    self.dry_fire_latch = false;
                    firing::dry_fire(weapon, w.host())?;
                }
                stance = Some(Stance::Aim);
                w.report(0x0069_DA44, "the dry-fire event 0x4997B44A (0x004B7AB0, 0x004F10D0; no stream assigned)");
            }
        } else if rec.released(PRIMARY_ATTACK) {
            // `0x69DA72`: the release's aim distance `0x0069B9A0` is read by TriggerRelease's thrown branch only
            // (`0x0051E040`); a gun's release does not read it, and it is not run here (DEPARTURE, listed).
            on_records(w, weapon, |r, h| firing::trigger_release(r, weapon, firing::RELEASE_AIM, false, h))?;
        }
        Ok(stance)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vehicle::controls::{action, PAD_LEN};

    fn record(keys: &[usize], previous_held: u32) -> InputRecord {
        let mut held = [false; 25];
        for &k in keys {
            held[k] = true;
        }
        InputRecord::new([0; PAD_LEN], held, [0.0, 0.0], 0.18, ON_FOOT_MASK, previous_held)
    }

    fn hero() -> PlayerController {
        let mut p = PlayerController::new(Vec3::ZERO);
        p.activate(mercs2_formats::human_physics::HumanPhysics {
            mass: 100.0,
            proxy_capsule_radius: 0.4,
            proxy_capsule_height: 1.8,
            proxy_capsule_crouch_height: 1.1,
            static_friction: 0.0,
            dynamic_friction: 1.0,
            character_strength: 500.0,
            jump_height: 1.0,
            upright_walk_speed: 1.5,
            upright_jog_speed: 4.5,
            upright_run_speed: 5.5,
            upright_sprint_speed: 10.0,
            swim_walk_speed: 1.0,
            swim_jog_speed: 2.0,
            swim_run_speed: 3.0,
            swim_sprint_speed: 5.0,
            carry_walk_speed: 1.5,
            carry_jog_speed: 2.9,
            crouch_walk_speed: 1.5,
            max_air_speed: 10.0,
            max_fall_speed: 3.0,
            max_rotation_speed: 700.0,
            gravity: 16.5,
            impassable_slope_angle: 45.0,
            fall_distance_light: 5.0,
            fall_distance_heavy: 15.0,
            fall_distance_death: 30.0,
            fall_damage_light: 10.0,
            fall_damage_heavy: 50.0,
            stagger_cooldown: 0.0,
            stagger_reset_seconds: 1.0,
            jump_grace_seconds: 0.3,
            toss_getup_seconds: 3.0,
        });
        p
    }

    fn ctx(player: &PlayerController) -> OnFootContext<'_> {
        OnFootContext {
            player,
            stance: Some(Stance::Neutral),
            look: Vec3::Z,
            aim_mode: true,
            time_for_aim_state: 2.0,
            character: HERO,
            inventory: None,
            state_record: Some((1, 1)),
            grappling: false,
            player_1a4_1a8: false,
            local: true,
            remote: false,
            in_game: true,
            aim_point: [1.0, 2.0, 3.0], reticle_direction: Vec3::Z, moving: false, player_entry: false,
            posture: crate::spawn::DEFAULT_STANCE,
        }
    }

    const DT: f32 = 1.0 / 60.0;
    const HERO: u32 = 0x4000_4E98;
    const GUN: u32 = 0x4000_5256;

    /// No weapon: the tests of the move ask the weapon section nothing.
    struct Unarmed;

    impl MapperWeapons for Unarmed {
        fn rows(&self, weapon: u32) -> Result<Option<(RuntimeWeapon, Option<RuntimeWeaponProjectile>)>, String> {
            Err(format!("0x{weapon:08X}: unarmed"))
        }
        fn inventory(&self, owner: u32) -> Result<Option<InventoryWords>, String> {
            Err(format!("0x{owner:08X}: unarmed"))
        }
        fn store(&mut self, weapon: u32, _: &RuntimeWeapon, _: Option<&RuntimeWeaponProjectile>, _: Option<&InventoryWords>) -> Result<(), String> {
            Err(format!("0x{weapon:08X}: unarmed"))
        }
        fn host(&mut self) -> &mut dyn FireHost {
            panic!("unarmed")
        }
        fn report(&mut self, address: u32, _what: &str) {
            panic!("0x{address:08X}: unarmed")
        }
    }

    /// One gun's records and the posts the fire path makes, for the weapon section's tests.
    #[derive(Default)]
    struct Armed {
        rw: RuntimeWeapon,
        inv: InventoryWords,
        posts: Vec<[u32; 4]>,
        owner_posts: Vec<[u32; 3]>,
        reports: Vec<u32>,
    }

    impl MapperWeapons for Armed {
        fn rows(&self, weapon: u32) -> Result<Option<(RuntimeWeapon, Option<RuntimeWeaponProjectile>)>, String> {
            Ok((weapon == GUN).then_some((self.rw, Some(RuntimeWeaponProjectile { flags: 0x4BF8, ..RuntimeWeaponProjectile::default() }))))
        }
        fn inventory(&self, owner: u32) -> Result<Option<InventoryWords>, String> {
            Ok((owner == HERO).then_some(self.inv))
        }
        fn store(&mut self, weapon: u32, rw: &RuntimeWeapon, _: Option<&RuntimeWeaponProjectile>, inv: Option<&InventoryWords>) -> Result<(), String> {
            assert_eq!(weapon, GUN);
            self.rw = *rw;
            if let Some(i) = inv {
                self.inv = *i;
            }
            Ok(())
        }
        fn host(&mut self) -> &mut dyn FireHost {
            self
        }
        fn report(&mut self, address: u32, _what: &str) {
            self.reports.push(address);
        }
    }

    impl FireHost for Armed {
        fn weapon_record(&self, w: u32) -> Result<Option<firing::WeaponRecord>, String> {
            Err(format!("0x{w:08X}: the mapper does not ask"))
        }
        fn weapon_node(&mut self, w: u32, _h: u32) -> Result<Option<[f32; 16]>, String> {
            Err(format!("0x{w:08X}: the mapper does not ask"))
        }
        fn owner_actor(&mut self, o: u32) -> Result<bool, String> {
            Err(format!("0x{o:08X}: the mapper does not ask"))
        }
        fn owner_seated(&mut self, o: u32) -> Result<bool, String> {
            Err(format!("0x{o:08X}: the mapper does not ask"))
        }
        fn owner_node(&mut self, o: u32, _h: u32) -> Result<Option<[f32; 16]>, String> {
            Err(format!("0x{o:08X}: the mapper does not ask"))
        }
        fn ordnance_guard(&self) -> u32 {
            panic!("the mapper does not ask")
        }
        fn current_players(&self) -> Result<u32, String> {
            Err("the mapper does not ask".to_string())
        }
        fn damage_key(&self, t: u32) -> Result<Option<u32>, String> {
            Err(format!("0x{t:08X}: the mapper does not ask"))
        }
        fn post_weapon_event(&mut self, r: [u32; 4]) -> Result<(), String> {
            self.posts.push(r);
            Ok(())
        }
        fn post_owner(&mut self, r: [u32; 3]) -> Result<(), String> {
            self.owner_posts.push(r);
            Ok(())
        }
        fn post_fire_stance(&mut self, _r: [u32; 4], _b: u8) -> Result<(), String> {
            Err("the mapper does not post the fire stance".to_string())
        }
        fn post_aim_wait(&mut self, _r: [u32; 7]) -> Result<(), String> {
            Err("the mapper does not post the aim wait".to_string())
        }
        fn post_camera(&mut self, _r: [u32; 9]) -> Result<(), String> {
            Err("the mapper does not post to the camera".to_string())
        }
        fn fire_animation(&mut self, _c: u32, _o: u32) -> Result<(), String> {
            Err("the mapper does not select a fire animation".to_string())
        }
        fn homing_launched(&mut self, _o: u32, _w: u32, _r: u32) -> Result<(), String> {
            Err("the mapper does not launch".to_string())
        }
        fn alternating_fire(&self, _w: u32) -> Result<Option<[u32; 2]>, String> {
            Ok(None)
        }
        fn infinite_ammo(&self, _o: u32) -> Result<bool, String> {
            Ok(false)
        }
        fn projectile_base(&self, _w: u32) -> Result<Option<(u16, u16)>, String> {
            Ok(Some((30, 5)))
        }
        fn weapon_effects(&self, _w: u32) -> Result<Option<mercs2_combat::stats::WeaponEffects>, String> {
            Ok(None)
        }
        fn muzzle_flash(&mut self, _flash: mercs2_combat::firing::MuzzleFlash) -> Result<(), String> {
            Ok(())
        }
        fn shell_eject(&mut self, _weapon: u32, _template: u32, _frame: [f32; 16]) -> Result<(), String> {
            Ok(())
        }
        fn unported(&mut self, _u: mercs2_combat::firing::FireUnported, _weapon: u32) {}
    }

    fn armed() -> Armed {
        Armed { rw: RuntimeWeapon { owner: HERO, player: 0x4000_0014, clip: 30, reserve: 5, ..RuntimeWeapon::default() }, inv: InventoryWords { primary: GUN, ..InventoryWords::default() }, ..Armed::default() }
    }

    fn holding<'a>(player: &'a PlayerController, stance: Stance, inv: &InventoryWords) -> OnFootContext<'a> {
        OnFootContext { stance: Some(stance), inventory: Some([inv.primary, 0, inv.in_use]), ..ctx(player) }
    }

    const FIRE: usize = 4;

    /// The weapon section as the bytes order it: the press frame stamps the aim time and posts stance 2 after CanFire
    /// but presses no trigger (`0x69D94B`); the next held frame presses it (`0x69D95B`: `+0x26 |= 0x10`, the inventory's
    /// weapon in use, the event `0x3A0AB2EF`); the release lets it go (`0x69DA88`, `0x603E7B14`).
    #[test]
    fn the_trigger_goes_down_on_the_second_held_frame() {
        let p = hero();
        let mut m = OnFootMapper::default();
        let mut w = armed();
        let press = record(&[FIRE], 0);
        let out = m.map(&press, holding(&p, Stance::Neutral, &w.inv), DT, &mut w).unwrap();
        assert_eq!(out.locomotion.stance, Some(Stance::Aim), "stance 2 after CanFire (0x69D93E)");
        assert_eq!((w.rw.flags & 0x10, w.inv.in_use, w.posts.len()), (0, 0, 0), "no trigger on the press frame");
        assert!(m.aim_stamp.is_some() && m.dry_fire_latch);
        let held = record(&[FIRE], press.held);
        let out = m.map(&held, holding(&p, Stance::Neutral, &w.inv), DT, &mut w).unwrap();
        assert_eq!(out.locomotion.stance, Some(Stance::Aim));
        assert_eq!((w.rw.flags & 0x10, w.inv.in_use), (0x10, GUN), "TriggerPress on the second held frame");
        assert_eq!(w.posts, [[GUN, firing::EVENT_TRIGGER_PRESSED, 0, HERO]]);
        let up = record(&[], held.held);
        m.map(&up, holding(&p, Stance::Neutral, &w.inv), DT, &mut w).unwrap();
        // no fire tick ran between (it clears pressed-this-frame +0x32 & 4), so the release latches fire-single (& 8) and
        // keeps the weapon in use, as TriggerRelease does for a trigger pressed this frame
        assert_eq!((w.rw.flags & 0x10, w.rw.state & 0x0C, w.inv.in_use), (0, 0x0C, GUN), "TriggerRelease on the release");
        assert_eq!(w.posts.last(), Some(&[GUN, firing::EVENT_TRIGGER_RELEASED, 0, HERO]));
    }

    /// In stance 2 the gun takes the aim point `player+0x124` (`0x51FE70`, `+0x26 |= 0x20`); a reloading gun's held trigger
    /// posts `{character, 0xFA39962E, 0}` (`0x69D8F9`).
    #[test]
    fn stance_two_takes_the_aim_point() {
        let p = hero();
        let mut m = OnFootMapper::default();
        let mut w = armed();
        w.rw.state = 1;
        m.map(&record(&[FIRE], 0), holding(&p, Stance::Aim, &w.inv), DT, &mut w).unwrap();
        assert_eq!((w.rw.aim_target, w.rw.flags & 0x20), ([1.0, 2.0, 3.0], 0x20));
        assert_eq!(w.owner_posts, [[HERO, EVENT_RELOAD_HELD, 0]]);
    }

    /// No state record (or one whose `+0x1E` is 0): no weapon section, and a weapon in use that is not the secondary is
    /// released (`0x69C2E6`); stance 2 with no record, or one whose `+0x1D` is 0, posts stance 0 (`0x69CBDC`).
    #[test]
    fn a_shut_gate_releases_and_stance_two_falls_to_zero() {
        let p = hero();
        let mut m = OnFootMapper::default();
        let mut w = armed();
        w.rw.flags = 0x10;
        w.inv.in_use = GUN;
        let c = OnFootContext { state_record: Some((1, 0)), ..holding(&p, Stance::Neutral, &w.inv) };
        let out = m.map(&record(&[FIRE], 1 << FIRE), c, DT, &mut w).unwrap();
        assert_eq!((w.rw.flags & 0x10, w.inv.in_use), (0, 0), "released");
        assert_eq!(out.locomotion.stance, None, "no section: no stance-2 post");
        m.aim_stamp = Some(0.0);
        let c = OnFootContext { state_record: Some((0, 1)), ..holding(&p, Stance::Aim, &w.inv) };
        assert_eq!(m.map(&record(&[], 0), c, DT, &mut w).unwrap().locomotion.stance, Some(Stance::Neutral));
        let c = OnFootContext { state_record: Some((1, 1)), ..holding(&p, Stance::Aim, &w.inv) };
        assert_eq!(m.map(&record(&[], 0), c, DT, &mut w).unwrap().locomotion.stance, None, "+0x1D 1: no post");
    }

    /// An empty gun with no reserve dry-fires: the stance-2 post (`0x69DA20`) and the dry fire on the press
    /// (`firing::dry_fire`, `{weapon, 0x12EBCA98, 0, 0}`), then the event 0x4997B44A (reported); a gun that can reload
    /// asks Reload (the body, `reload::reload`). The latch (set by a CanFire frame, `0x69D8E1`) dry-fires on a held frame
    /// without a press, once.
    #[test]
    fn an_empty_gun_dry_fires_and_a_short_clip_reloads() {
        let p = hero();
        let mut m = OnFootMapper::default();
        let mut w = armed();
        w.rw.clip = 0;
        w.rw.reserve = 0;
        let out = m.map(&record(&[FIRE], 0), holding(&p, Stance::Neutral, &w.inv), DT, &mut w).unwrap();
        assert_eq!(out.locomotion.stance, Some(Stance::Aim));
        assert_eq!(w.posts, [[GUN, firing::EVENT_DRY_FIRE, 0, 0]], "the dry fire on the press");
        assert_eq!(w.reports, [0x0069_DA44]);
        let mut w = armed();
        w.rw.clip = 0;
        w.rw.reserve = 0;
        m.dry_fire_latch = true;
        let held = record(&[FIRE], record(&[FIRE], 0).held);
        m.map(&held, holding(&p, Stance::Neutral, &w.inv), DT, &mut w).unwrap();
        assert_eq!(w.posts, [[GUN, firing::EVENT_DRY_FIRE, 0, 0]], "the latch dry-fires on a held frame");
        assert!(!m.dry_fire_latch);
        m.map(&held, holding(&p, Stance::Neutral, &w.inv), DT, &mut w).unwrap();
        assert_eq!(w.posts.len(), 1, "a held frame with the latch clear posts nothing");
        let mut w = armed();
        w.rw.clip = 0;
        let out = m.map(&record(&[FIRE], 0), holding(&p, Stance::Neutral, &w.inv), DT, &mut w).unwrap();
        assert_eq!(out.reload.posts.iter().map(|r| r[1]).collect::<Vec<_>>(), [reload::ACTION_RELOAD_IDLE], "the held empty trigger starts the reload body");
        assert_eq!(w.rw.state & reload::RW_RELOADING, reload::RW_RELOADING);
        assert_eq!(w.rw.clip, 0, "no round moves until the clip's reloadweapon event");
    }

    /// W runs along the camera's look; the Walk key makes it 0.4; A goes to the camera's left (+X when
    /// looking along +Z, the render mirroring X) at full length, Walk or not.
    #[test]
    fn the_move_is_camera_relative_with_walk_on_forward_only() {
        let p = hero();
        let mut m = OnFootMapper::default();
        assert_eq!(m.map(&record(&[action::FORWARD], 0), ctx(&p), DT, &mut Unarmed).unwrap().locomotion.move_dir, Vec3::Z);
        let walk = 22;
        assert!((m.map(&record(&[action::FORWARD, walk], 0), ctx(&p), DT, &mut Unarmed).unwrap().locomotion.move_dir - Vec3::Z * 0.4).length() < 1e-6);
        assert_eq!(m.map(&record(&[action::MOVE_LEFT, walk], 0), ctx(&p), DT, &mut Unarmed).unwrap().locomotion.move_dir, Vec3::X);
    }

    /// A stick move under 0.25 is lengthened to 0.25.
    #[test]
    fn a_short_move_is_lengthened() {
        let p = hero();
        let mut m = OnFootMapper::default();
        let mut device = [0u8; PAD_LEN];
        device[pad::FORWARD as usize] = 20;
        let rec = InputRecord::new(device, [false; 25], [0.0, 0.0], 0.18, ON_FOOT_MASK, 0);
        assert!((m.map(&rec, ctx(&p), DT, &mut Unarmed).unwrap().locomotion.move_dir.length() - 0.25).abs() < 1e-6);
    }

    /// Jump on its press only; the command splits at |move|² = 0.5625.
    #[test]
    fn jump_on_the_press() {
        let p = hero();
        let mut m = OnFootMapper::default();
        let first = record(&[action::JUMP, action::FORWARD], 0);
        assert_eq!(m.map(&first, ctx(&p), DT, &mut Unarmed).unwrap().jump, Some(JumpCommand::Moving));
        let held = record(&[action::JUMP, action::FORWARD], first.held);
        assert_eq!(m.map(&held, ctx(&p), DT, &mut Unarmed).unwrap().jump, None);
        assert_eq!(m.map(&record(&[action::JUMP], 0), ctx(&p), DT, &mut Unarmed).unwrap().jump, Some(JumpCommand::Stationary));
    }

    /// Crouch held crouches, locks the move for a quarter second, posts the aim stance and tells the
    /// camera; let go, the hero stands.
    #[test]
    fn hold_to_crouch() {
        let p = hero();
        let mut m = OnFootMapper::default();
        let crouched = || OnFootContext { posture: crate::combat::reload::STANCE_CROUCHED, ..ctx(&p) };
        let out = m.map(&record(&[action::CROUCH, action::FORWARD], 0), ctx(&p), DT, &mut Unarmed).unwrap();
        assert_eq!(out.reload.posts, vec![[HERO, EVENT_CROUCH, 0]], "Upright posts Crouch");
        assert!(!out.locomotion.crouch, "the posture is the graph's: still upright until it takes the event");
        assert_eq!(out.locomotion.stance, Some(Stance::Aim));
        assert_eq!(out.camera.last().map(|r| r.id), Some(message::CROUCH_HELD));
        let out = m.map(&record(&[action::CROUCH, action::FORWARD], 1 << pad::CROUCH), crouched(), DT, &mut Unarmed).unwrap();
        assert!(out.locomotion.crouch && out.reload.posts.is_empty(), "crouched with Crouch held posts nothing");
        assert_eq!(out.locomotion.move_dir, Vec3::ZERO, "the move lock");
        let mut out = out;
        for _ in 0..16 {
            out = m.map(&record(&[action::CROUCH, action::FORWARD], 1 << pad::CROUCH), crouched(), DT, &mut Unarmed).unwrap();
        }
        assert_eq!(out.locomotion.move_dir, Vec3::Z, "the lock is over");
        let out = m.map(&record(&[action::FORWARD], 1 << pad::CROUCH), crouched(), DT, &mut Unarmed).unwrap();
        assert_eq!(out.reload.posts, vec![[HERO, EVENT_STAND, 0]], "Crouch let go posts Stand");
        assert_eq!(out.camera.last().map(|r| r.id), Some(message::CROUCH_RELEASED));
        let out = m.map(&record(&[action::FORWARD], 0), OnFootContext { posture: 0, ..ctx(&p) }, DT, &mut Unarmed).unwrap();
        assert!(out.reload.posts.is_empty(), "no HumanStateMachine record, no posture event");
    }

    /// MeleeAttack (ini action 9, pad 8) posts the melee request on the press frame only, and not under a mask without
    /// bit 8 (`0x69D599`).
    #[test]
    fn melee_press_posts_the_request() {
        let p = hero();
        let mut m = OnFootMapper::default();
        let melee = 9;
        let out = m.map(&record(&[melee], 0), ctx(&p), DT, &mut Unarmed).unwrap();
        assert_eq!(out.reload.posts, vec![[HERO, EVENT_MELEE, 0]]);
        let out = m.map(&record(&[melee], 1 << onfoot_pad::MELEE_ATTACK), ctx(&p), DT, &mut Unarmed).unwrap();
        assert!(out.reload.posts.is_empty(), "held is not pressed");
        let mut keys = [false; 25];
        keys[melee] = true;
        let masked = InputRecord::new([0; PAD_LEN], keys, [0.0, 0.0], 0.18, ON_FOOT_MASK & !(1 << 8), 0);
        assert!(m.map(&masked, ctx(&p), DT, &mut Unarmed).unwrap().reload.posts.is_empty(), "the in-PMC mask clears bit 8");
    }

    /// `FUN_006AA740` (`0x6AA761`): with `player+0x463` set the mask loses bits 6-8, 17, 18 and 20-22 for the
    /// mapper only; melee, jump and fire go dead, move and sprint do not.
    #[test]
    fn in_pmc_mask_drops_the_eight_bits() {
        let p = hero();
        let mut m = OnFootMapper::default();
        let melee = 9;
        let rec = record(&[melee], 0);
        assert_eq!(in_pmc_record(&rec, false), rec);
        let masked = in_pmc_record(&rec, true);
        assert_eq!(masked.mask, 0x027F_FFFE & 0xFF89_FE3F, "AND 0xFF89FE3F, high word 0");
        assert_eq!(masked.held, rec.held, "the pad's held bits are not the mask");
        assert_eq!(IN_PMC_CLEARED, !0xFF89_FE3Fu32);
        assert!(m.map(&masked, ctx(&p), DT, &mut Unarmed).unwrap().reload.posts.is_empty(), "melee is masked in the PMC");
        assert_eq!(m.map(&rec, ctx(&p), DT, &mut Unarmed).unwrap().reload.posts, vec![[HERO, EVENT_MELEE, 0]], "and not outside it");
        let walk = record(&[action::FORWARD], 0);
        assert_eq!(in_pmc_record(&walk, true).axis(pad::FORWARD, pad::BACKWARD), walk.axis(pad::FORWARD, pad::BACKWARD));
    }

    /// What the game calls: the local player with `SetInPmc` set (as the binding sets it, `p.in_pmc = true`) gives the
    /// mapper the record with exactly `0x007601C0` cleared from the mask, and the caller's record, which everything else
    /// reads, is unchanged. A player without the flag, or no player, gives the record as it is.
    #[test]
    fn the_mapper_record_follows_the_local_players_in_pmc() {
        let all: Vec<usize> = (0..25).collect();
        let rec = record(&all, 0);
        let rec = InputRecord { mask: 0x0000_0001_FFFF_FFFF, ..rec };
        let mut p = mercs2_player::PlayerObject::joined_local(0, 0x2);
        assert_eq!(mapper_record(&rec, Some(&p)), rec, "flag clear");
        assert_eq!(mapper_record(&rec, None), rec, "no local player");
        p.in_pmc = true;
        let out = mapper_record(&rec, Some(&p));
        assert_eq!(out.mask, 0xFFFF_FFFF & !0x007601C0u64, "exactly the eight bits go, the high word is 0");
        assert_eq!(out.held, rec.held);
        assert_eq!(out.pad, rec.pad);
        assert_eq!(rec.mask, 0x0000_0001_FFFF_FFFF, "the caller's record is untouched");
    }

    /// Sprint is requested with Sprint held and nothing blocking it.
    #[test]
    fn sprint_requests() {
        let p = hero();
        let mut m = OnFootMapper::default();
        let sprint = 23;
        let out = m.map(&record(&[sprint, action::FORWARD], 0), ctx(&p), DT, &mut Unarmed).unwrap();
        assert!(out.locomotion.sprint && out.locomotion.stance == Some(Stance::Neutral));
        let primary = 4;
        assert!(!m.map(&record(&[sprint, primary, action::FORWARD], 0), ctx(&p), DT, &mut Unarmed).unwrap().locomotion.sprint);
    }

    /// Masked (`Player.SetInputEnabled(false)`), nothing moves but the mouse still looks.
    #[test]
    fn disabled_input_keeps_the_mouse() {
        let p = hero();
        let mut m = OnFootMapper::default();
        let mut keys = [false; 25];
        keys[action::FORWARD] = true;
        let rec = InputRecord::new([0; PAD_LEN], keys, [12.0, 0.0], 0.18, 0, 0);
        let out = m.map(&rec, ctx(&p), DT, &mut Unarmed).unwrap();
        assert_eq!(out.locomotion.move_dir, Vec3::ZERO);
        assert!((out.camera[2].value - 12.0 * 0.18).abs() < 1e-6);
    }
}
