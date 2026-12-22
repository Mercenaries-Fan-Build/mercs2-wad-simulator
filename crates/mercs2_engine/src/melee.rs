//! The melee object `0xD6CBD4` (vtable `0xBB1288`; the x360 profile build's "Melee"): the melee button's request, the
//! attack it chooses, and the hit the attack's clip event makes. Map and evidence: `handoff/parity/ws-melee1/MAP.md`.
//!
//! Its tick runs from the master tick (`0x4C98E4`..`0x4C98F3`): the clip-event reader `0x4CCE30` (slot `[0x245E38C]`,
//! body `0x3270000`), the transition reader `0x4CCE90` (body `0x677320`), `0x4CCF20`, then the AI-ring reader `0x4CD2E0`.
//! - The request (`0x4CD2E0`): the on-foot mapper (`0x69D599`) and the AI's melee (`0x56A938`) post `{guid, 0xBC11E4B7, 0}`.
//!   Unless the requester is already in `MeleeBash` / `MeleeBashLow`, the target search `0x4CD9C0`, the two box queries
//!   `0x4CDB00` (high, low), the post of `MeleeBash` or `MeleeBashLow`, the target into RTHuman `+0x44`, the turn to the
//!   target's heading (`0x6658B0`, `0x4F9290`) and the Suspect record's `+0x18` = 1.0.
//! - The hit (`0x3270000`): a `MeleeBash` / `MeleeBashLow` clip event runs the moved hit `0x2487793` (x360 `0x82315358`):
//!   the box query `0x4CDB00` at the attacker's own rotation, `0x4CDE90` on each object in it, then RTHuman `+0x44` = 0.

use mercs2_core::physics_query::{BoxOwner, WorldBox};
use mercs2_formats::human_physics::MeleeCombatant;

/// The request the melee button posts (`0x69D5B1`) and the reader takes (`0x4CD310`).
pub const EVENT_MELEE: u32 = 0xBC11_E4B7;
/// `pandemic_hash_m2("MeleeBash")`.
pub const MELEE_BASH: u32 = 0x29EF_E0B5;
/// `pandemic_hash_m2("MeleeBashLow")` (`0x29EFE0B5 + 0x1DCC9364`, `0x4CD557`).
pub const MELEE_BASH_LOW: u32 = 0x47BC_7419;
/// `pandemic_hash_m2("KnockDown")`, the event the knock posts to its victim (`0x4CE624`).
pub const KNOCK_DOWN: u32 = 0x9C9F_3F13;
/// The camera message the hit posts for a player attacker (`0x4CE552`).
pub const CAMERA_MELEE: u32 = 0xEC12_EB61;
/// The damage class of the hit's message (`push 3`, `0x4CE398`).
pub const DAMAGE_CLASS_MELEE: u8 = 3;
/// The label (`0xDF8108`) whose holder the target search scores as a candidate though it is no human (`0x4CD841`).
pub const TARGET_LABEL: u32 = 0x33ED_14DE;
/// The owner kinds the target search takes outright (`0x4CD819`, `0x4CD829`).
const KIND_C: i32 = 0xC;
const KIND_HUMAN: i32 = 1;

/// The box tables `0x4CDB00` reads (`0xDCBC38` the high box, `0xDCBC58` the low one): the full extents, the offset from the
/// attacker rotated by the heading (`+0x0C`), the height of the hit's position (`+0x18`) and the layer mask (`+0x1C`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BashBox {
    pub size: [f32; 3],
    pub offset: [f32; 3],
    pub hit_height: f32,
    pub layer_mask: u32,
}

/// `0xDCBC38` (mode 0) and `0xDCBC58` (mode 1), read from the image.
pub const BASH_BOXES: [BashBox; 2] = [
    BashBox { size: [0.8, 0.5, 1.2], offset: [0.0, 1.5, 0.7], hit_height: 1.0, layer_mask: 0x3235_BFFC },
    BashBox { size: [0.8, 1.25, 1.2], offset: [0.0, 0.625, 0.7], hit_height: 0.5, layer_mask: 0x3235_BB00 },
];
/// `[[0x1176018]+0xCD]` set drops bit 20 from the box masks (`0x4CDD4B`) and the target search's (`0x4CDA1E`); the shipped game
/// leaves it 0 (see `mercs2_combat::projectile::FlightWorld::mask_flag_cd`).
const MASK_CD_BIT: u32 = 0x0010_0000;
/// The target search's sphere: radius `[0xB92874]` = 2.0, masks `0x231B000` / `0x221B000` (`0x4CDA14`..`0x4CDA47`).
const TARGET_RADIUS: f32 = 2.0;
const TARGET_MASK: u32 = 0x0231_B000;
/// The target search's score terms: `[0xBEA9B0]` kind 0xC, `[0xDFDDC8]` the label, `[0xB92870]` a friend, `[0xB984AC]` neither.
const SCORE_KIND_C: f32 = 10000.0;
const SCORE_LABEL: f32 = 1000.0;
const SCORE_FRIEND: f32 = 100.0;
const SCORE_NEUTRAL: f32 = 50.0;
/// `[0xBEAA2C]` = -0.0, the sign flip.
const NEG0: f32 = -0.0;
/// `[0xD2FA5C]` = 2π (`0x40C90FDB`) and `[0xBEA9A8]` = 8192.0, the sine table's turn.
const TWO_PI: f32 = f32::from_bits(0x40C9_0FDB);
const TABLE: f32 = 8192.0;

/// What the melee object reads of the world and asks of it.
pub trait MeleeWorld {
    /// The action of `guid`'s HumanStateMachine record (`[0xDF9990 record]+8`); `None` without a record.
    fn action(&self, guid: u32) -> Option<u32>;
    /// `0x665AF0`: the position and rotation quaternion (x, y, z, w) of `guid`'s transform.
    fn transform(&self, guid: u32) -> Option<([f32; 3], [f32; 4])>;
    /// `0x6CD880`: `guid` is a player's character.
    fn is_player(&self, guid: u32) -> bool;
    /// `0x649440(guid, label)` on `0xDF8108`.
    fn labelled(&self, guid: u32, label: u32) -> bool;
    /// The relation tier of `target` for `attacker`: `0x6C0A40` for a player attacker, `0x588700` against ±33 for any other
    /// (`0x4CD90E`..`0x4CD94D`): 0 hostile, 1 neither, 2 friendly.
    fn tier(&self, attacker: u32, target: u32) -> i32;
    /// `0x404630`: the owners in the box.
    fn box_query(&mut self, q: &WorldBox) -> Result<Vec<BoxOwner>, String>;
    /// `0x4046E0`: the owners in the sphere of `radius` at `position` (identity rotation).
    fn sphere_query(&mut self, position: [f32; 3], radius: f32, layer_mask: u32) -> Result<Vec<BoxOwner>, String>;
    /// `0x5857E0` on `0x17BE168`: `guid`'s MeleeCombatant record.
    fn melee_combatant(&self, guid: u32) -> Option<MeleeCombatant>;
    /// A rider's seat: `Some(flag 0x200 of its SeatParameters word)` when `guid` has a RiderLink row (`0xDF8458`) and its seat a
    /// SeatParameters record (`0x17BD808`); `None` otherwise.
    fn seat_flag_200(&self, guid: u32) -> Option<bool>;
    /// `0x53AD30(guid, 0)`: the immediate exit; whether it took him out.
    fn immediate_exit(&mut self, guid: u32) -> Result<bool, String>;
    /// `0x631FB0` then `0x632360(row, MeleeBash)`: the ModifierKey cell of the victim's row for `MeleeBash`; 0.0 when the matrix
    /// is empty (`0x4CE2E2`..`0x4CE30C`).
    fn melee_damage(&self, victim: u32) -> Result<f32, String>;
    /// `0x6654B0(guid)`: its SceneObject's template.
    fn template_of(&self, guid: u32) -> u32;
    /// `0x6CDB70(guid)` not null: a player record names `guid`.
    fn player_record(&self, guid: u32) -> bool;
    /// The game LCG's draw in `[0, 1)` `0x68CE80` takes.
    fn unit_draw(&mut self) -> f32;
    /// `0x5857E0` on RTHuman `0x17BF9C8`: `guid` has a record.
    fn has_rt_human(&self, guid: u32) -> bool;
    /// `[[0x1176018]+0xCD]`.
    fn mask_flag_cd(&self) -> bool;
    /// `[[0x1176158]+0x2A9]`: the players' rounds hurt players (0 in the mid-mission and new-game captures,
    /// `ws-melee1/flag_2a9.txt`).
    fn friendly_fire(&self) -> bool;
    /// The owner `guid`'s byte `+0x40` (its `+0x30`, `0x42C090`); false for no owner.
    fn owner_flag_40(&self, guid: u32) -> bool;
}

/// What the melee object hands on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeleeOut {
    /// Posts `{guid, event, 0}` into the AI ring (`0x423D10`).
    pub ai_posts: Vec<[u32; 3]>,
    /// RTHuman `+0x44` writes `(guid, target)`.
    pub targets: Vec<(u32, u32)>,
    /// RTHuman `+0x38` writes `(victim, lying time)` (`0x4CE655`).
    pub knock_times: Vec<(u32, f32)>,
    /// The knock records (`0x42BD90`).
    pub knocks: Vec<crate::subscriber_queue::KnockRecord>,
    /// `0x6658B0(guid, {position, rotation})`: the turn to the target.
    pub turns: Vec<(u32, [f32; 3], [f32; 4])>,
    /// The damage messages (`0x407B20` → `0x406170`).
    pub damage: Vec<mercs2_combat::damage::DamageMessage>,
    /// The camera posts (`0x4BDC60`), nine words.
    pub camera: Vec<[u32; 9]>,
    /// `(address, line)`: hand-offs to code no stream has ported yet.
    pub unported: Vec<(u32, String)>,
}

/// `0x4CD2E0` on one AI-ring message.
pub fn request(w: &mut dyn MeleeWorld, m: [u32; 3], out: &mut MeleeOut) -> Result<(), String> {
    let guid = m[0];
    if m[1] != EVENT_MELEE {
        return Ok(());
    }
    if matches!(w.action(guid), Some(MELEE_BASH | MELEE_BASH_LOW)) {
        return Ok(());
    }
    let (heading, target) = target_search(w, guid)?;
    let high = bash_query(w, guid, Some(heading), false)?.len();
    let low = bash_query(w, guid, Some(heading), true)?.len();
    let event = if low > 0 && high == 0 { MELEE_BASH_LOW } else { MELEE_BASH };
    out.ai_posts.push([guid, event, 0]);
    out.targets.push((guid, target));
    if target != 0 {
        if let Some((pos, _)) = w.transform(guid) {
            out.turns.push((guid, pos, heading_quat(heading)));
            out.unported.push((0x004F_9290, format!("0x004F9290 after the turn of 0x{guid:08X} (not read; melee stream)")));
        }
    }
    out.unported.push((0x0058_9560, format!("the Suspect record 0x017C05B0 +0x18 = 1.0 of 0x{guid:08X} (0x4CD746; faction stream)")));
    Ok(())
}

/// The quaternion of a turn by `heading` about +Y through the sine table (`0x4CD5FB`..`0x4CD69B`, `0x4CDBD0`..).
pub fn heading_quat(heading: f32) -> [f32; 4] {
    let i = ((TABLE / TWO_PI * heading + 1.0) * 0.5) as i32 as u32;
    let s = mercs2_core::sine::sine(i);
    let w = NEG0 - mercs2_core::sine::sine(i.wrapping_sub(0x800));
    [0.0 * s, 1.0 * s, 0.0 * s, w]
}

/// `0x4CD9C0`: the heading and the target of the attack. Without a transform both are 0; the heading is the attacker's yaw
/// (`0x823BC0`), and for a player the candidate of the 2 m sphere with the lowest score (`0x4CD7F0`) gives both.
pub fn target_search(w: &mut dyn MeleeWorld, guid: u32) -> Result<(f32, u32), String> {
    let Some((pos, quat)) = w.transform(guid) else { return Ok((0.0, 0)) };
    let mut heading = quat_yaw(quat);
    let mut target = 0;
    if !w.is_player(guid) {
        return Ok((heading, target));
    }
    let mut best = f32::MAX;
    let mask = if w.mask_flag_cd() { TARGET_MASK & !MASK_CD_BIT } else { TARGET_MASK };
    for o in w.sphere_query(pos, TARGET_RADIUS, mask)? {
        if o.guid == guid {
            continue;
        }
        let (score, h) = score(w, guid, pos, o);
        if best > score {
            best = score;
            heading = h;
            target = o.guid;
        }
    }
    Ok((heading, target))
}

/// `0x4CD7F0`: a candidate's score and the heading from the attacker to it. `f32::MAX` for a candidate that is not one.
fn score(w: &dyn MeleeWorld, attacker: u32, at: [f32; 3], o: BoxOwner) -> (f32, f32) {
    let kind_c = o.kind == KIND_C;
    let human = o.kind == KIND_HUMAN;
    let mut labelled = false;
    if !kind_c && !human {
        if !w.labelled(o.guid, TARGET_LABEL) {
            return (f32::MAX, 0.0);
        }
        labelled = true;
    }
    let Some((p, _)) = w.transform(o.guid) else { return (f32::MAX, 0.0) };
    if w.is_player(o.guid) {
        return (f32::MAX, 0.0);
    }
    let dx = p[0] - at[0];
    let dz = p[2] - at[2];
    let d2 = dx * dx + dz * dz;
    let y = NEG0 - dx;
    let a = if dz == 0.0 && y == 0.0 { 0.0 } else { (f64::from(y).atan2(f64::from(dz))) as f32 };
    let heading = NEG0 - a;
    let tier = if kind_c || human { w.tier(attacker, o.guid) } else { 1 };
    let mut s = d2;
    if kind_c {
        s += SCORE_KIND_C;
    }
    if labelled {
        s += SCORE_LABEL;
    }
    match tier {
        0 => {}
        2 => s += SCORE_FRIEND,
        _ => s += SCORE_NEUTRAL,
    }
    (s, heading)
}

/// `0x823BC0`: the yaw of a quaternion (`mercs2_ai::avoidance`'s port of the same function).
fn quat_yaw(q: [f32; 4]) -> f32 {
    let [x, y, z, w] = q;
    let s = ((x * x + y * y) + z * z) + w * w;
    let k = 2.0 / s;
    let (zk, wk) = (z * k, w * k);
    let a = x * zk + y * wk;
    let b = (z * zk + w * wk) - 1.0;
    if a == 0.0 && b == 0.0 {
        return 0.0;
    }
    (f64::from(a).atan2(f64::from(b))) as f32
}

/// `0x4CDB00`: the owners in the bash box of `guid` at `heading` (`None`: its own rotation) other than `guid`.
pub fn bash_query(w: &mut dyn MeleeWorld, guid: u32, heading: Option<f32>, low: bool) -> Result<Vec<BoxOwner>, String> {
    let Some((pos, own)) = w.transform(guid) else { return Ok(Vec::new()) };
    let b = BASH_BOXES[usize::from(low)];
    let q = heading.map_or(own, heading_quat);
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    let q = mercs2_core::glam::Quat::from_xyzw(q[0] / n, q[1] / n, q[2] / n, q[3] / n);
    let off = q * mercs2_core::glam::Vec3::from(b.offset);
    let m = mercs2_core::glam::Mat3::from_quat(q);
    let at = mercs2_core::glam::Vec3::from(pos) + off;
    let matrix = [
        [m.x_axis.x, m.x_axis.y, m.x_axis.z, 0.0],
        [m.y_axis.x, m.y_axis.y, m.y_axis.z, 0.0],
        [m.z_axis.x, m.z_axis.y, m.z_axis.z, 0.0],
        [at.x, at.y, at.z, 1.0],
    ];
    let layer_mask = if w.mask_flag_cd() { b.layer_mask & !MASK_CD_BIT } else { b.layer_mask };
    let owners = w.box_query(&WorldBox { size: b.size.into(), matrix, layer_mask })?;
    // `0x4CDD4E`..`0x4CDDA8`: a player's box, with the players' rounds not hurting players (`[[0x1176158]+0x2A9]`), also
    // drops the owners whose `+0x30` (`0x42C090`, the owner's byte `+0x40`) answers true
    let spare = !w.friendly_fire() && w.is_player(guid);
    Ok(owners.into_iter().filter(|o| o.guid != guid && !(spare && w.owner_flag_40(o.guid))).collect())
}

/// `0x3270000` on one clip event: `MeleeBash` hits high, `MeleeBashLow` low (`0x327002B`..`0x3270052`).
pub fn clip_event(w: &mut dyn MeleeWorld, guid: u32, name: u32, out: &mut MeleeOut) -> Result<(), String> {
    let low = match name {
        MELEE_BASH => false,
        MELEE_BASH_LOW => true,
        _ => return Ok(()),
    };
    hit(w, guid, low, out)
}

/// The moved hit `0x2487793` (x360 `0x82315358`): every object of the bash box at the attacker's rotation is hit, then the
/// attacker's target is cleared.
pub fn hit(w: &mut dyn MeleeWorld, attacker: u32, low: bool, out: &mut MeleeOut) -> Result<(), String> {
    let owners = bash_query(w, attacker, None, low)?;
    let Some(xf) = w.transform(attacker) else { return Ok(()) };
    for o in owners {
        hit_object(w, attacker, low, xf, o, out)?;
    }
    out.targets.push((attacker, 0));
    Ok(())
}

/// `0x4CDE90(attacker, low, &attacker transform, object)`.
pub fn hit_object(w: &mut dyn MeleeWorld, attacker: u32, low: bool, xf: ([f32; 3], [f32; 4]), o: BoxOwner, out: &mut MeleeOut) -> Result<(), String> {
    let victim = o.guid;
    let b = BASH_BOXES[usize::from(low)];
    let hit_pos = [xf.0[0], xf.0[1] + b.hit_height, xf.0[2]];
    let forward = mercs2_core::RtHuman::facing_of(mercs2_core::glam::Quat::from_array(xf.1)).to_array();
    let victim_at = w.transform(victim);
    if w.action(victim).is_some() {
        if w.is_player(victim) {
            // `0x4CE1AF`: `0x4B2600 {victim, 0, 0.15, 1.0}`, which the pump's kind-0 arm acts on only for vehicles
            // (`mercs2_combat::fall`): nothing for a human.
        } else {
            if let Some(flag) = w.seat_flag_200(victim) {
                if !flag || !w.immediate_exit(victim)? {
                    return Ok(());
                }
            }
            let v = victim_at.map_or([0.0; 3], |(p, _)| p);
            let d = [v[0] - xf.0[0], 0.0, v[2] - xf.0[2]];
            let r = (f64::from(d[0] * d[0] + d[2] * d[2])).sqrt() as f32;
            let dir = if r == 0.0 { [0.0; 3] } else { [d[0] * (1.0 / r), 0.0, (1.0 / r) * d[2]] };
            knock(w, attacker, victim, low, dir, hit_pos, out);
        }
    } else {
        out.unported.push((0x004C_E670, format!("0x004CE670, the melee push of 0x{victim:08X} (no HumanStateMachine record; kind {}): not ported (melee stream)", o.kind)));
    }
    let amount = w.melee_damage(victim)?;
    out.damage.push(mercs2_combat::damage::DamageMessage {
        guid: victim,
        word_04: 0,
        amount,
        link_index: 0,
        record_24: 0,
        // `+0x14`'s high byte is an uninitialised stack byte (`sub esp, 8` at `0x4CE3CE` writes five of the struct's six
        // bytes); 0 here (retail-defect catalog #115).
        record_28: 0,
        words_18: [attacker, w.template_of(attacker), 0],
        vector_24: forward,
        vector_30: hit_pos,
        bits: 1 | DAMAGE_CLASS_MELEE << 3,
    });
    out.unported.push((0x0042_3AC0, format!("the melee sound 0x00423AC0 (0x632150(weapon, MeleeBash) of the attacker's weapon's 0x17BDFD8 row) for 0x{attacker:08X}: not ported (melee stream)")));
    if w.is_player(attacker) {
        // `0x4CE51D`: `0x4B2600 {attacker, 0, 0.12, 1.0}`, nothing for a human (as above); then the camera.
        let p = victim_at.map_or([0.0; 3], |(p, _)| p);
        out.camera.push([attacker, 0, CAMERA_MELEE, 2.0f32.to_bits(), 0.2f32.to_bits(), p[0].to_bits(), p[1].to_bits(), p[2].to_bits(), 0]);
    }
    Ok(())
}

/// `0x4CE590(&dir, victim, low, &at)`: the knock. Needs the attacker's MeleeCombatant record and the victim's RTHuman;
/// posts the knock record `{victim, force, dir, at, 0, 0}` (`0x4CE5DB`..`0x4CE617`, the queue `0x42BD90`), `KnockDown`
/// and the victim's lying time.
fn knock(w: &mut dyn MeleeWorld, attacker: u32, victim: u32, low: bool, dir: [f32; 3], at: [f32; 3], out: &mut MeleeOut) {
    let Some(mc) = w.melee_combatant(attacker) else { return };
    if !w.has_rt_human(victim) {
        return;
    }
    let force = if low { mc.bash_human_force_height_low } else { mc.bash_human_force_height_high };
    out.knocks.push(crate::subscriber_queue::KnockRecord { guid: victim, force, dir, point: at, link: 0, word_24: 0 });
    out.ai_posts.push([victim, KNOCK_DOWN, 0]);
    let unit = w.unit_draw();
    let time = crate::game_world::ragdoll_lying_time(w.player_record(victim), mc.bash_knockdown_seconds, unit);
    out.knock_times.push((victim, time));
}

/// `[0xDFCB9C]`: the vector the push turns its direction about, (0, 1, 0).
const UP: [f32; 3] = [0.0, 1.0, 0.0];

/// `0x4CE670` (attacker's guid in `EAX`, the direction in `ECX`, then the victim, its mass and the point on the stack, `ret 0xC`;
/// one caller, `0x4CDE90`): the push a bash gives a victim that has no HumanStateMachine record. Needs the attacker's
/// MeleeCombatant record (`0x5857E0` on `0x17BE168`). With t = 0 when the mass is not above `bash_non_human_mass_min` (or the
/// two masses are not ordered), 1 from `bash_non_human_mass_max` up, and (mass − min) / (max − min) between (`0x4CE69F`..`0x4CE6CC`),
/// it posts two knock records (`0x42BD90`) at `at`: the linear one, force ((lin_max − lin_min) · t + lin_min) · mass along `dir`,
/// then the angular one (`word_24` 1), force ((ang_max − ang_min) · t + ang_min) · mass about the axis `0x401630` normalises from
/// up × `dir` (a zero vector for a zero cross product).
pub fn push(w: &dyn MeleeWorld, attacker: u32, victim: u32, dir: [f32; 3], at: [f32; 3], mass: f32, out: &mut MeleeOut) {
    let Some(mc) = w.melee_combatant(attacker) else { return };
    let (min, max) = (mc.bash_non_human_mass_min, mc.bash_non_human_mass_max);
    let mut t = 0.0f32;
    // `comiss max, min; jbe`, `comiss min, mass; jnc`, `comiss mass, max; jc`: a NaN leaves the first test false, passes the second and the third
    let at_least = |a: f32, b: f32| matches!(a.partial_cmp(&b), Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal));
    if max > min && !at_least(min, mass) {
        t = if !at_least(mass, max) { (mass - min) / (max - min) } else { 1.0 };
    }
    let ang = (mc.bash_non_human_mass_max_force_mult_ang - mc.bash_non_human_mass_min_force_mult_ang) * t + mc.bash_non_human_mass_min_force_mult_ang;
    let lin = ((mc.bash_non_human_mass_max_force_mult_lin - mc.bash_non_human_mass_min_force_mult_lin) * t + mc.bash_non_human_mass_min_force_mult_lin) * mass;
    out.knocks.push(crate::subscriber_queue::KnockRecord { guid: victim, force: lin, dir, point: at, link: 0, word_24: 0 });
    let cross = [dir[2] * UP[1] - dir[1] * UP[2], dir[0] * UP[2] - dir[2] * UP[0], dir[1] * UP[0] - dir[0] * UP[1]];
    // `0x401630`: x·x + y·y, then + z·z, rooted; a zero length gives the zero vector, else each word times 1 / length
    let length = ((cross[0] * cross[0] + cross[1] * cross[1]) + cross[2] * cross[2]).sqrt();
    let axis = if length != 0.0 {
        let k = 1.0 / length;
        [cross[0] * k, cross[1] * k, k * cross[2]]
    } else {
        [0.0; 3]
    };
    out.knocks.push(crate::subscriber_queue::KnockRecord { guid: victim, force: ang * mass, dir: axis, point: at, link: 0, word_24: 1 });
}

/// [`MeleeWorld`] over the running game: the ECS world and the GuidMap, the Havok world and its game side, the streaming
/// world (borrowed one read at a time: the relation tier reads it through the host), the script host, the players, the
/// ModifierKey matrix and the weapon templates.
pub struct EngineMelee<'a> {
    pub ecs: &'a mercs2_core::World,
    pub guids: &'a mercs2_core::GuidMap,
    pub havok: &'a mut mercs2_physics::hkp::HavokWorld,
    pub game: &'a crate::havok::HavokGame,
    pub stream: Option<&'a std::cell::RefCell<crate::game_world::StreamingWorld>>,
    pub host: &'a crate::script_host::GameScriptHost,
    pub players: &'a mercs2_player::PlayerWorld,
    pub matrix: &'a mercs2_combat::damage::ModifierMatrix,
    pub templates: Option<&'a crate::combat::WeaponTemplates>,
}

impl MeleeWorld for EngineMelee<'_> {
    fn action(&self, guid: u32) -> Option<u32> {
        let e = self.guids.entity_of(guid)?;
        self.ecs.get::<&mercs2_core::HumanState>(e).ok().map(|s| s.action)
    }
    fn transform(&self, guid: u32) -> Option<([f32; 3], [f32; 4])> {
        self.guids.scene(guid).map(|r| (r.pos, r.quat))
    }
    fn is_player(&self, guid: u32) -> bool {
        self.players.roster.by_character(u64::from(guid)).is_some()
    }
    fn labelled(&self, guid: u32, label: u32) -> bool {
        self.stream.is_some_and(|s| s.borrow().has_label(guid, label))
    }
    fn tier(&self, attacker: u32, target: u32) -> i32 {
        // `0x6C0A40` (player) and `0x588700` (INFERRED: the same relation bucket for any other attacker) against ±33.
        let r = mercs2_script::EngineHost::ai_get_relation(self.host, u64::from(target), u64::from(attacker));
        if r < -33 {
            0
        } else if r > 33 {
            2
        } else {
            1
        }
    }
    fn box_query(&mut self, q: &WorldBox) -> Result<Vec<BoxOwner>, String> {
        use mercs2_core::physics_query::WorldBoxQuery;
        Ok(crate::havok::WorldBoxes { world: self.havok, game: self.game }.box_penetrations(q).map_err(|e| format!("0x00404630 (melee box): {e}"))?.owners)
    }
    fn sphere_query(&mut self, position: [f32; 3], radius: f32, layer_mask: u32) -> Result<Vec<BoxOwner>, String> {
        let game = self.game;
        let owner_of = |h| game.links.get_handle(h).map(|l| BoxOwner { guid: l.owner.guid, kind: l.owner.type_id });
        Ok(self.havok.sphere_query(position, radius, layer_mask, &owner_of).map_err(|e| format!("0x004046E0 (melee target sphere): {e}"))?.owners)
    }
    fn melee_combatant(&self, guid: u32) -> Option<MeleeCombatant> {
        self.stream?.borrow().melee_combatant(guid)
    }
    fn seat_flag_200(&self, guid: u32) -> Option<bool> {
        let s = self.stream?.borrow();
        // a seat with no SeatParameters record goes on to the knock (`0x4CE1ED`)
        let seat = s.seat_of_rider(guid)?;
        Some(s.seat_flags(seat)?.word & 0x200 != 0)
    }
    fn immediate_exit(&mut self, guid: u32) -> Result<bool, String> {
        match self.stream {
            Some(s) => s.borrow_mut().immediate_exit(guid),
            None => Ok(false),
        }
    }
    fn melee_damage(&self, victim: u32) -> Result<f32, String> {
        let Some(t) = self.templates else { return Err(format!("0x004CE2C6: victim 0x{victim:08X}: the weapon templates are not loaded")) };
        let row = t.modifier_key.get(&victim).or_else(|| self.guids.scene(victim).and_then(|r| t.modifier_key.get(&r.template))).copied().unwrap_or(0);
        Ok(self.matrix.cell(row, MELEE_BASH).unwrap_or(0.0))
    }
    fn template_of(&self, guid: u32) -> u32 {
        self.guids.scene(guid).map_or(0, |r| r.template)
    }
    fn player_record(&self, guid: u32) -> bool {
        self.is_player(guid)
    }
    fn unit_draw(&mut self) -> f32 {
        self.host.game_rng().borrow_mut().next_unit()
    }
    fn has_rt_human(&self, guid: u32) -> bool {
        self.guids.entity_of(guid).is_some_and(|e| self.ecs.get::<&mercs2_core::RtHuman>(e).is_ok())
    }
    fn mask_flag_cd(&self) -> bool {
        false
    }
    /// The single-player game's: the co-op option (`Network` `FriendlyFire`) is not held, as the rounds' hit host does not.
    fn friendly_fire(&self) -> bool {
        false
    }
    fn owner_flag_40(&self, guid: u32) -> bool {
        self.game.links.owner_flag_40(guid).unwrap_or(false)
    }
}

/// The melee object's tick (`0x4C98E4`..`0x4C98F3`) on the game's queues: the clip events of its bit, then the AI-ring
/// requests of its bit, each through [`clip_event`] / [`request`]. The other clip-event readers take theirs and log
/// ([`crate::subscriber_queue::ClipEventQueueGame::drain_unported`]).
pub fn take_inputs(game: &mut crate::havok::HavokGame) -> Result<(Vec<mercs2_anim::graph::QueuedClipEvent>, Vec<[u32; 3]>), String> {
    use crate::subscriber_queue::{AI_RING_MELEE, CLIP_MELEE};
    let clips = game.clip_events.take(CLIP_MELEE);
    game.clip_events.drain_unported();
    let mut requests = Vec::new();
    loop {
        let m = game.ai_ring.pop(AI_RING_MELEE, 1)?;
        let Some(&m) = m.first() else { break };
        game.ai_ring.taken[AI_RING_MELEE] += 1;
        requests.push(m);
    }
    Ok((clips, requests))
}

/// Run the tick over `w` for the inputs [`take_inputs`] took.
pub fn run(w: &mut dyn MeleeWorld, clips: &[mercs2_anim::graph::QueuedClipEvent], requests: &[[u32; 3]]) -> Result<MeleeOut, String> {
    let mut out = MeleeOut::default();
    for e in clips {
        clip_event(w, e.guid, e.b, &mut out)?;
    }
    for &m in requests {
        request(w, m, &mut out)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct World {
        actions: std::collections::HashMap<u32, u32>,
        xf: std::collections::HashMap<u32, ([f32; 3], [f32; 4])>,
        players: Vec<u32>,
        boxes: Vec<(WorldBox, Vec<BoxOwner>)>,
        answer_high: Vec<BoxOwner>,
        answer_low: Vec<BoxOwner>,
        sphere: Vec<BoxOwner>,
        flag_40: Vec<u32>,
    }

    impl MeleeWorld for World {
        fn action(&self, guid: u32) -> Option<u32> {
            self.actions.get(&guid).copied()
        }
        fn transform(&self, guid: u32) -> Option<([f32; 3], [f32; 4])> {
            self.xf.get(&guid).copied()
        }
        fn is_player(&self, guid: u32) -> bool {
            self.players.contains(&guid)
        }
        fn labelled(&self, _: u32, _: u32) -> bool {
            false
        }
        fn tier(&self, _: u32, _: u32) -> i32 {
            0
        }
        fn box_query(&mut self, q: &WorldBox) -> Result<Vec<BoxOwner>, String> {
            let a = if q.size[1] == 0.5 { self.answer_high.clone() } else { self.answer_low.clone() };
            self.boxes.push((*q, a.clone()));
            Ok(a)
        }
        fn sphere_query(&mut self, _: [f32; 3], _: f32, _: u32) -> Result<Vec<BoxOwner>, String> {
            Ok(self.sphere.clone())
        }
        fn melee_combatant(&self, _: u32) -> Option<MeleeCombatant> {
            Some(MeleeCombatant {
                bash_range: 1.5,
                bash_knockdown_seconds: 2.5,
                bash_human_force_height_high: 30.0,
                bash_human_force_height_low: 200.0,
                bash_non_human_mass_min: 0.0,
                bash_non_human_mass_min_force_mult_lin: 1.0,
                bash_non_human_mass_min_force_mult_ang: 1.5,
                bash_non_human_mass_max: 1000.0,
                bash_non_human_mass_max_force_mult_lin: 1.0,
                bash_non_human_mass_max_force_mult_ang: 1.5,
            })
        }
        fn seat_flag_200(&self, _: u32) -> Option<bool> {
            None
        }
        fn immediate_exit(&mut self, _: u32) -> Result<bool, String> {
            Ok(false)
        }
        fn melee_damage(&self, _: u32) -> Result<f32, String> {
            Ok(150.0)
        }
        fn template_of(&self, _: u32) -> u32 {
            0x8000_0003
        }
        fn player_record(&self, _: u32) -> bool {
            false
        }
        fn unit_draw(&mut self) -> f32 {
            0.5
        }
        fn has_rt_human(&self, guid: u32) -> bool {
            self.actions.contains_key(&guid)
        }
        fn mask_flag_cd(&self) -> bool {
            false
        }
        fn friendly_fire(&self) -> bool {
            false
        }
        fn owner_flag_40(&self, guid: u32) -> bool {
            self.flag_40.contains(&guid)
        }
    }

    const HERO: u32 = 0x4000_0012;
    const SOLDIER: u32 = 0x4000_002A;

    fn world() -> World {
        let mut w = World {
            actions: Default::default(),
            xf: Default::default(),
            players: vec![HERO],
            boxes: Vec::new(),
            answer_high: Vec::new(),
            answer_low: Vec::new(),
            sphere: Vec::new(),
            flag_40: Vec::new(),
        };
        w.actions.insert(HERO, 0xB4DA_003B);
        w.actions.insert(SOLDIER, 0xB4DA_003B);
        w.xf.insert(HERO, ([200.0, 0.06, 200.0], [0.0, 0.0, 0.0, 1.0]));
        w.xf.insert(SOLDIER, ([200.0, 0.06, 201.3], [0.0, 1.0, 0.0, 0.0]));
        w
    }

    /// A man in both boxes: the request posts MeleeBash and asks both boxes (`0x4CDB00` mode 0 and 1, as the original's
    /// `hits_calls.tsv` of `melee/hero_bash_front` shows); with nothing in the target sphere there is no target.
    #[test]
    fn a_request_with_a_man_in_the_high_box_posts_melee_bash() {
        let mut w = world();
        w.answer_high = vec![BoxOwner { guid: SOLDIER, kind: 1 }];
        w.answer_low = vec![BoxOwner { guid: SOLDIER, kind: 1 }];
        let mut out = MeleeOut::default();
        request(&mut w, [HERO, EVENT_MELEE, 0], &mut out).unwrap();
        assert_eq!(out.ai_posts, vec![[HERO, MELEE_BASH, 0]]);
        assert_eq!(out.targets, vec![(HERO, 0)]);
        assert!(out.turns.is_empty());
        assert_eq!(w.boxes.len(), 2);
        // the high box sits 1.5 m up and 0.7 m ahead of a hero facing +z
        assert_eq!(w.boxes[0].0.matrix[3], [200.0, 1.56, 200.7, 1.0]);
    }

    /// A man only in the low box (on the ground) gets MeleeBashLow; a request during a bash is dropped.
    #[test]
    fn low_only_posts_melee_bash_low_and_a_bash_ignores_requests() {
        let mut w = world();
        w.answer_low = vec![BoxOwner { guid: SOLDIER, kind: 1 }];
        let mut out = MeleeOut::default();
        request(&mut w, [HERO, EVENT_MELEE, 0], &mut out).unwrap();
        assert_eq!(out.ai_posts, vec![[HERO, MELEE_BASH_LOW, 0]]);
        w.actions.insert(HERO, MELEE_BASH);
        let mut out = MeleeOut::default();
        request(&mut w, [HERO, EVENT_MELEE, 0], &mut out).unwrap();
        assert_eq!(out, MeleeOut::default());
    }

    /// The clip event's hit on a soldier: KnockDown posted to him, his lying time, a melee damage message along the hero's
    /// facing at 1 m above the hero, the camera post for the player, the target cleared.
    #[test]
    fn the_clip_event_hits_the_man_in_the_box() {
        let mut w = world();
        w.answer_high = vec![BoxOwner { guid: SOLDIER, kind: 1 }];
        let mut out = MeleeOut::default();
        clip_event(&mut w, HERO, MELEE_BASH, &mut out).unwrap();
        assert_eq!(out.ai_posts, vec![[SOLDIER, KNOCK_DOWN, 0]]);
        assert_eq!(out.knock_times.len(), 1);
        // the knock record: BashHumanForceHeightHigh along the flat way to him, at the hit's point (1 m up the hero)
        let k = out.knocks[0];
        assert_eq!((k.guid, k.force, k.point, k.link, k.word_24), (SOLDIER, 30.0, [200.0, 1.06, 200.0], 0, 0));
        assert!(k.dir[0] == 0.0 && k.dir[1] == 0.0 && (k.dir[2] - 1.0).abs() < 1e-6, "{:?}", k.dir);
        let d = out.damage[0];
        assert_eq!((d.guid, d.amount, d.class(), d.words_18[0]), (SOLDIER, 150.0, 3, HERO));
        assert_eq!(d.vector_24, [0.0, 0.0, 1.0]);
        assert_eq!(d.vector_30, [200.0, 1.06, 200.0]);
        assert_eq!(out.camera[0][2], CAMERA_MELEE);
        assert_eq!(out.targets, vec![(HERO, 0)]);
        let mut none = MeleeOut::default();
        clip_event(&mut w, HERO, 0x1234, &mut none).unwrap();
        assert_eq!(none, MeleeOut::default());
    }

    /// A player candidate is never the target; a hostile human in the sphere is, and the attacker turns to him.
    #[test]
    fn the_target_search_takes_the_cheapest_candidate() {
        let mut w = world();
        w.sphere = vec![BoxOwner { guid: HERO, kind: 1 }, BoxOwner { guid: SOLDIER, kind: 1 }];
        let (heading, target) = target_search(&mut w, HERO).unwrap();
        assert_eq!(target, SOLDIER);
        assert_eq!(heading, 0.0);
        w.players.push(SOLDIER);
        assert_eq!(target_search(&mut w, HERO).unwrap().1, 0);
    }

    /// `0x4CDD4E`: a player's box drops the owners whose `+0x40` is set (the players' rounds not hurting players); a
    /// soldier's keeps them.
    #[test]
    fn a_players_box_spares_the_owners_whose_byte_40_is_set() {
        let mut w = world();
        let car = 0x4000_0050;
        w.answer_high = vec![BoxOwner { guid: SOLDIER, kind: 1 }, BoxOwner { guid: car, kind: 2 }];
        w.flag_40 = vec![car];
        let hero: Vec<u32> = bash_query(&mut w, HERO, None, false).unwrap().iter().map(|o| o.guid).collect();
        assert_eq!(hero, vec![SOLDIER]);
        let soldier: Vec<u32> = bash_query(&mut w, SOLDIER, None, false).unwrap().iter().map(|o| o.guid).collect();
        assert_eq!(soldier, vec![car], "his own owner is dropped, the car kept");
    }

    /// The heading quaternion is a turn about +Y by the heading, through the sine table.
    #[test]
    fn the_heading_quaternion_turns_about_up() {
        let q = heading_quat(std::f32::consts::FRAC_PI_2);
        assert!((q[1] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3 && (q[3] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3, "{q:?}");
        assert_eq!(heading_quat(0.0), [0.0, 0.0, 0.0, 1.0]);
    }
}

/// The exe's own bytes against [`push`] (`0x4CE670`): the vectors `mercs2_probe fn-vectors` wrote for
/// `tests/fn_vectors/004ce670.yaml`, the exe's code run in an emulator with recording stubs for the record lookup `0x5857E0` and the
/// knock queue `0x42BD90` (`0x401630` runs as the exe's own code).
#[cfg(test)]
mod fn_vectors_i2_engine_05 {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn u32_at(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// One captured float against the port's, bit for bit, with the brief's two named exceptions: a signalling-NaN row (`snan`)
    /// quiets both values first (the harness keeps a signalling NaN's bits through `fld m32`, a real x87 quiets them at the
    /// load); an invalid operation gives `0xFFC00000` on x86 and `0x7FC00000` on this arm64 host, and exactly that pair is equal.
    fn same_float(port: u32, exe: u32, snan: bool) -> bool {
        let (p, e) = if snan {
            let q = |b: u32| if b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 { b | 0x0040_0000 } else { b };
            (q(port), q(exe))
        } else {
            (port, exe)
        };
        p == e || (e == 0xFFC0_0000 && p == 0x7FC0_0000)
    }

    /// The world of a row: only the attacker's MeleeCombatant record is read.
    struct Row(MeleeCombatant);

    impl MeleeWorld for Row {
        fn action(&self, _: u32) -> Option<u32> {
            None
        }
        fn transform(&self, _: u32) -> Option<([f32; 3], [f32; 4])> {
            None
        }
        fn is_player(&self, _: u32) -> bool {
            false
        }
        fn labelled(&self, _: u32, _: u32) -> bool {
            false
        }
        fn tier(&self, _: u32, _: u32) -> i32 {
            1
        }
        fn box_query(&mut self, _: &WorldBox) -> Result<Vec<BoxOwner>, String> {
            Ok(Vec::new())
        }
        fn sphere_query(&mut self, _: [f32; 3], _: f32, _: u32) -> Result<Vec<BoxOwner>, String> {
            Ok(Vec::new())
        }
        fn melee_combatant(&self, _: u32) -> Option<MeleeCombatant> {
            Some(self.0)
        }
        fn seat_flag_200(&self, _: u32) -> Option<bool> {
            None
        }
        fn immediate_exit(&mut self, _: u32) -> Result<bool, String> {
            Ok(false)
        }
        fn melee_damage(&self, _: u32) -> Result<f32, String> {
            Ok(0.0)
        }
        fn template_of(&self, _: u32) -> u32 {
            0
        }
        fn player_record(&self, _: u32) -> bool {
            false
        }
        fn unit_draw(&mut self) -> f32 {
            0.0
        }
        fn has_rt_human(&self, _: u32) -> bool {
            false
        }
        fn mask_flag_cd(&self) -> bool {
            false
        }
        fn friendly_fire(&self) -> bool {
            false
        }
        fn owner_flag_40(&self, _: u32) -> bool {
            false
        }
    }

    /// The recorded calls of a row, `(stub index, words)`: the lookup (two words: pool, key) and the post (the record's pointer
    /// word, then its 40 bytes). Layout: `u32` count, then per call `u32` stub index, `u32` return address, the stub's arguments.
    fn calls(out: &[u8]) -> Vec<(u32, Vec<u8>)> {
        let n = u32_at(out, 0) as usize;
        let mut at = 4;
        let mut v = Vec::new();
        for _ in 0..n {
            let stub = u32_at(out, at);
            let len = if stub == 0 { 8 } else { 44 };
            v.push((stub, out[at + 8..at + 8 + len].to_vec()));
            at += 8 + len;
        }
        assert_eq!(at, out.len(), "the call record is whole");
        v
    }

    /// `0x4CE670` on every row: the lookup is made once with the attacker's key on the combatant pool `0x17BE168`, then the queue gets
    /// the linear record and the angular record (guid, force, direction, point, link, `word_24`), every word bit for bit.
    #[test]
    fn fn_004ce670_push() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/004ce670.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x004ce670"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        assert_eq!(v.cases.len(), 277);
        for c in &v.cases {
            let f = |buf: &[u8], off: usize| f32::from_bits(u32_at(buf, off));
            let (attacker, dir, victim, mass, at, comb) = (c.input_u32(0), &c.inputs[1], c.input_u32(2), c.input_f32(3), &c.inputs[4], &c.inputs[5]);
            let mc = MeleeCombatant {
                bash_range: 0.0,
                bash_knockdown_seconds: 0.0,
                bash_human_force_height_high: 0.0,
                bash_human_force_height_low: 0.0,
                bash_non_human_mass_min: f(comb, 0x10),
                bash_non_human_mass_min_force_mult_lin: f(comb, 0x14),
                bash_non_human_mass_min_force_mult_ang: f(comb, 0x18),
                bash_non_human_mass_max: f(comb, 0x1C),
                bash_non_human_mass_max_force_mult_lin: f(comb, 0x20),
                bash_non_human_mass_max_force_mult_ang: f(comb, 0x24),
            };
            let snan = [dir, at, comb].iter().any(|b| (0..b.len() / 4).any(|i| is_snan(u32_at(b, 4 * i)))) || is_snan(mass.to_bits());
            let mut out = MeleeOut::default();
            push(&Row(mc), attacker, victim, [f(dir, 0), f(dir, 4), f(dir, 8)], [f(at, 0), f(at, 4), f(at, 8)], mass, &mut out);
            let calls = calls(&c.outputs[0]);
            assert_eq!(calls.len(), 3, "case {}: the lookup and two posts", c.index);
            assert_eq!((calls[0].0, u32_at(&calls[0].1, 0), u32_at(&calls[0].1, 4)), (0, 0x017B_E168, attacker), "case {} lookup", c.index);
            assert_eq!(out.knocks.len(), 2, "case {}", c.index);
            for (k, r) in out.knocks.iter().enumerate() {
                let (stub, words) = &calls[1 + k];
                assert_eq!(*stub, 1, "case {} post {k}", c.index);
                let rec = &words[4..];
                assert_eq!(u32_at(rec, 0), r.guid, "case {} record {k} guid", c.index);
                let port = [r.force, r.dir[0], r.dir[1], r.dir[2], r.point[0], r.point[1], r.point[2]];
                for (i, p) in port.into_iter().enumerate() {
                    let e = u32_at(rec, 4 + 4 * i);
                    assert!(same_float(p.to_bits(), e, snan), "case {} record {k} word {}: port {:08x} exe {e:08x}", c.index, 1 + i, p.to_bits());
                }
                assert_eq!((u32_at(rec, 0x20), u32_at(rec, 0x24)), (r.link as u32, r.word_24), "case {} record {k} link and word_24", c.index);
            }
        }
    }
}
