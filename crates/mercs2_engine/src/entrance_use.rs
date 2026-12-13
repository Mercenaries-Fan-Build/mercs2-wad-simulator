//! The player's entrance list and its use choice, read from the exe's bytes (vehicle_bodies README §2.10.13,
//! steps 1 to 3).
//!
//! 1. The entrance list `0x6A8200(player)`, run each player tick (`0x6A0C27`): `player+0x4AC` is cleared (`0x6A8216`);
//!    a hero with a control source (`player+0x24`, the ridden vehicle) or with no transform (`0x665AF0`) gets none.
//!    Otherwise every entrance of the RuntimeEntranceUsable container `0xDF9D90` (rows in dense order, the radius `r`
//!    = the row's `+0`) is kept when
//!    - its vehicle (RuntimeEntranceLink `0xDF9260`'s owner, `0x6A82DC`..`0x6A82FB`) has no RuntimeHealth row or one
//!      whose `+4` is not at or below 0 (`0x6A8305`..`0x6A8310`: `comiss 0, [row+4]; jae` skips);
//!    - an EntranceParameters `+0x18` bit 0 (`bHijackOnly`) entrance has a row in `0x17C0418` (`0x6A831E`..`0x6A8332`);
//!    - the facing test passes: the dot product of the reticle direction (`player+0x13C..0x144`) with (the entrance
//!      − the point `0x42EE10` reads, `[player+8]+0x44..0x4C`) is above `[0xB9B690]` = 0.0 (`0x6A84DF`..`0x6A8540`);
//!    - its distance² to the hero is below (r + e)² (`0x6A8542`..`0x6A8590`), e = 1.0 (`[0xB9B664]`), the other values
//!      of e being the bit-3 / bit-2 branches `0x6A8392`..`0x6A84BD`.
//!
//!    At most 16 are kept (`0x6A8598`: `cmp eax, 0x10; jge` ends the walk).
//! 2. The choice `0x5333C0`: the least distance²; a tie goes to the lower EntranceParameters `+0`; the vehicle
//!    `player+0x11C` (the object under the reticle) is preferred (`0x533590`..`0x5335CF`).

/// One row of the RuntimeEntranceUsable container `0xDF9D90`, with what the list reads of its entrance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UsableEntrance {
    /// The entrance object.
    pub entrance: u32,
    /// Its vehicle: the RuntimeEntranceLink owner.
    pub vehicle: u32,
    /// The row's `+0`: EntranceParameters `+0` (`UseDistance`), the radius `r`.
    pub radius: f32,
    /// EntranceParameters `+0x18`.
    pub flags: u32,
    /// The entrance's position (`0x665AF0`).
    pub position: [f32; 3],
}

/// `bHijackOnly`: EntranceParameters `+0x18` bit 0.
pub const FLAG_HIJACK_ONLY: u32 = 1;
/// `bLadder`: bit 2.
pub const FLAG_LADDER: u32 = 4;
/// `bLongSearchDistance`: bit 3.
pub const FLAG_LONG_SEARCH: u32 = 8;
/// `player+0x4B0[]`'s size (`0x6A8598`).
pub const LIST_CAP: usize = 16;
/// `[0xB9B664]`: the reach beyond the row's radius.
const REACH: f32 = 1.0;
/// `[0xB9B690]`: the facing test's floor and the row's smallest radius (`0x66A830`).
pub const FLOOR: f32 = 0.0;

/// What the list reads of the hero (`player+0x20`'s character, `player+0x24`, `player+8`, `player+0x13C`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListHero {
    /// The character's position (`0x665AF0`).
    pub position: [f32; 3],
    /// `[player+8]+0x44..0x4C` (`0x42EE10`).
    pub camera: [f32; 3],
    /// `player+0x13C..0x144`.
    pub direction: [f32; 3],
}

/// What the list did not decide for want of a read part: each is named once by the caller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListReached {
    /// An entrance with `bHijackOnly` was dropped: the container `0x17C0418` is not held.
    pub hijack_container: bool,
    /// An entrance with bit 3 or bit 2 was measured with e = 1.0: the branches `0x6A8392`..`0x6A84BD` (`0x4271A0`,
    /// `0x432740`, the water query `0x480440`) are not read.
    pub reach_branches: bool,
}

/// The entrance list `0x6A8200`. `hero` is `None` for a hero without a transform; `controlled` is `player+0x24` not 0.
/// `health` answers the vehicle's RuntimeHealth row `+4`.
pub fn entrance_list(controlled: bool, hero: Option<ListHero>, rows: &[UsableEntrance], health: &dyn Fn(u32) -> Option<f32>) -> (Vec<u32>, ListReached) {
    let mut kept = Vec::new();
    let mut reached = ListReached::default();
    let Some(hero) = hero.filter(|_| !controlled) else { return (kept, reached) };
    for r in rows {
        if health(r.vehicle).is_some_and(|h| 0.0 >= h) {
            continue;
        }
        if r.flags & FLAG_HIJACK_ONLY != 0 {
            reached.hijack_container = true;
            continue;
        }
        if r.flags & (FLAG_LONG_SEARCH | FLAG_LADDER) != 0 {
            reached.reach_branches = true;
        }
        let toward = [r.position[0] - hero.camera[0], r.position[1] - hero.camera[1], r.position[2] - hero.camera[2]];
        let facing = hero.direction[2] * toward[2] + hero.direction[1] * toward[1] + hero.direction[0] * toward[0];
        if !(facing > FLOOR) {
            continue;
        }
        let reach = REACH + r.radius;
        if !(reach * reach > distance_squared(r.position, hero.position)) {
            continue;
        }
        if kept.len() >= LIST_CAP {
            break;
        }
        kept.push(r.entrance);
    }
    (kept, reached)
}

/// `(dx² + dy²) + dz²` as the exe adds them (`0x6A8569`..`0x6A8585`: z², then y², then x²).
pub fn distance_squared(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (dz, dy, dx) = (a[2] - b[2], a[1] - b[1], a[0] - b[0]);
    dz * dz + dy * dy + dx * dx
}

/// What the choice `0x5333C0` reads of one listed entrance, after its own filters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Candidate {
    pub entrance: u32,
    pub vehicle: u32,
    pub distance_squared: f32,
    /// EntranceParameters `+0`.
    pub use_distance: f32,
}

/// The choice among candidates (the entrances of the list that passed the filters), in list order: the least
/// distance²; a tie goes to the lower `use_distance`. A vehicle `preferred` (`player+0x11C`) with a candidate is chosen
/// among its own candidates first (`0x533590`..`0x5335CF`).
pub fn choose(candidates: &[Candidate], preferred: u32) -> Option<u32> {
    let best = |pool: &mut dyn Iterator<Item = &Candidate>| {
        let mut best: Option<&Candidate> = None;
        for c in pool {
            best = match best {
                None => Some(c),
                Some(b) if c.distance_squared < b.distance_squared || (c.distance_squared == b.distance_squared && c.use_distance < b.use_distance) => Some(c),
                keep => keep,
            };
        }
        best.map(|c| c.entrance)
    };
    if preferred != 0 {
        if let Some(e) = best(&mut candidates.iter().filter(|c| c.vehicle == preferred)) {
            return Some(e);
        }
    }
    best(&mut candidates.iter())
}

/// The vehicle test `0x537670` (taken per vehicle by the choice): the tilt of the vehicle's up axis. From the
/// rotation quaternion `(x, y, z, w)` of its transform, `2 (y² + w²) / (x² + y² + z² + w²) − 1` (the matrix's `m11`) must
/// not be below `[0xBBB99C]` = 0.5 (`0x5376C5`..`0x5376FB`: `comiss 0.5, r; jbe` passes); a vehicle with no transform
/// passes (`0x53767F`).
pub fn vehicle_upright(rotation: Option<[f32; 4]>) -> bool {
    let Some([x, y, z, w]) = rotation else { return true };
    let norm = x * x + y * y + z * z + w * w;
    let k = 2.0 / norm;
    let m11 = (y * k) * y + (w * k) * w - 1.0;
    0.5 <= m11
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(entrance: u32, vehicle: u32, radius: f32, position: [f32; 3]) -> UsableEntrance {
        UsableEntrance { entrance, vehicle, radius, flags: 0, position }
    }

    const HERO: ListHero = ListHero { position: [0.0, 0.0, 0.0], camera: [0.0, 0.5, 0.0], direction: [0.0, 0.0, 1.0] };
    const NO_HEALTH: &dyn Fn(u32) -> Option<f32> = &|_| None;

    /// The captured radii: the car's entrance `0x40049FBE` 1.0, the boat's `0x400052A4` 0.1 (`ws-vehicles35`
    /// `containers_MM.txt`, `0xDF9D90` rows): reach is r + 1.0.
    #[test]
    fn the_reach_is_the_rows_radius_plus_one() {
        let rows = [at(0x4004_9FBE, 1, 1.0, [1.9, 0.0, 0.5]), at(0x4000_52A4, 2, 0.1, [1.2, 0.0, 0.5])];
        assert_eq!(entrance_list(false, Some(HERO), &rows, NO_HEALTH).0, vec![0x4004_9FBE]);
        let far = [at(0x4004_9FBE, 1, 1.0, [2.1, 0.0, 0.5]), at(0x4000_52A4, 2, 0.1, [0.9, 0.0, 0.5])];
        assert_eq!(entrance_list(false, Some(HERO), &far, NO_HEALTH).0, vec![0x4000_52A4]);
    }

    #[test]
    fn an_entrance_behind_the_reticle_is_not_listed() {
        let rows = [at(1, 1, 1.0, [0.0, 0.0, -0.5]), at(2, 1, 1.0, [0.0, 0.0, 0.5])];
        assert_eq!(entrance_list(false, Some(HERO), &rows, NO_HEALTH).0, vec![2]);
    }

    #[test]
    fn a_controlled_or_transformless_hero_gets_none() {
        let rows = [at(1, 1, 1.0, [0.0, 0.0, 0.5])];
        assert!(entrance_list(true, Some(HERO), &rows, NO_HEALTH).0.is_empty());
        assert!(entrance_list(false, None, &rows, NO_HEALTH).0.is_empty());
    }

    #[test]
    fn a_dead_vehicles_entrances_are_not_listed() {
        let rows = [at(1, 10, 1.0, [0.0, 0.0, 0.5]), at(2, 11, 1.0, [0.0, 0.0, 0.5]), at(3, 12, 1.0, [0.0, 0.0, 0.5])];
        let health = |v: u32| match v {
            10 => Some(0.0),
            11 => Some(5.0),
            _ => None,
        };
        assert_eq!(entrance_list(false, Some(HERO), &rows, &health).0, vec![2, 3]);
    }

    #[test]
    fn a_hijack_only_entrance_needs_its_container() {
        let mut row = at(1, 1, 1.0, [0.0, 0.0, 0.5]);
        row.flags = FLAG_HIJACK_ONLY;
        let (kept, reached) = entrance_list(false, Some(HERO), &[row], NO_HEALTH);
        assert!(kept.is_empty() && reached.hijack_container);
    }

    #[test]
    fn at_most_sixteen_are_listed() {
        let rows: Vec<_> = (0..20).map(|i| at(i, 1, 1.0, [0.0, 0.0, 0.5])).collect();
        let kept = entrance_list(false, Some(HERO), &rows, NO_HEALTH).0;
        assert_eq!(kept, (0..16).collect::<Vec<_>>());
    }

    #[test]
    fn the_least_distance_wins_a_tie_goes_to_the_lower_use_distance_and_the_reticles_vehicle_first() {
        let c = |entrance, vehicle, d, u| Candidate { entrance, vehicle, distance_squared: d, use_distance: u };
        let all = [c(1, 10, 0.5, 1.0), c(2, 11, 0.2, 1.0), c(3, 12, 0.2, 0.1)];
        assert_eq!(choose(&all, 0), Some(3));
        assert_eq!(choose(&all, 10), Some(1));
        assert_eq!(choose(&all, 99), Some(3));
        assert_eq!(choose(&[], 0), None);
    }

    #[test]
    fn a_vehicle_tipped_past_sixty_degrees_fails_the_upright_test() {
        let half = std::f32::consts::FRAC_1_SQRT_2;
        assert!(vehicle_upright(Some([0.0, 0.0, 0.0, 1.0])));
        assert!(vehicle_upright(Some([0.0, 0.0, 0.0, 2.0])), "a quaternion is taken as the exe takes it, normalised by 2 / |q|²");
        assert!(!vehicle_upright(Some([half, 0.0, 0.0, half])), "on its side");
        assert!(vehicle_upright(None));
    }
}
