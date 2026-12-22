//! `FUN_00533EC0(eax = mask, position, height, rider, ignored, probe)`: whether a man may stand at `position`. The exit's
//! leave `0x53C2C0` asks it at the rider's transform after `ExitVehicleComplete` (`0x53C501`, mask 0, height
//! [`STANDING_HEIGHT`], rider, `0x53C1F0(vehicle)`, probe 0); a failure runs the placement `0x53AEA0` (a SecuROM VM
//! stub, `0x24BA180`: not read).
//!
//! In the exe's order:
//! 1. the ground query `0x4423A0(x, z)` ([`crate::havok::HavokGame::ground`]); `y + height` below its height `h` is no spot
//!    (`0x533F0D`, `ja 0x5341CE`: false);
//! 2. the capsule query `0x4047E0` (the shared core `0x403EC0`, [`mercs2_physics::hkp::penetrations::capsule_query`]) at
//!    `position`: radius `[0xD1BDE0]` 0.4, vertex A (0, `[0xD1BDDC]` - 0.4, 0), vertex B (0, 0.4 + height, 0), with the mask
//!    (`[0xD1BDE4]` for a mask of 0). Any owner that is not 0, the rider or the ignored object blocks (`0x533FCB`..`0x533FEF`);
//! 3. with the probe byte set: a down ray `0x4159B0` from (x, -900, z) at layer mask `0x46E`, and when it strikes an object
//!    whose kind is 6, eight horizontal casts `0x432C70` round it; all eight striking is no spot. Not ported (no caller the
//!    port has sets the byte): [`spot`] answers an error naming it.

use mercs2_core::GuidMap;
use mercs2_physics::hkp::penetrations::CapsuleQuery;
use mercs2_physics::hkp::HavokWorld;

use crate::havok::HavokGame;

/// `[0xD1BDD8]`: the height the exit's callers pass.
pub const STANDING_HEIGHT: f32 = f32::from_bits(0x3F19_999A);
/// `[0xD1BDDC]`: the capsule's top above the position.
pub const CAPSULE_TOP: f32 = f32::from_bits(0x3FE6_6666);
/// `[0xD1BDE0]`: the capsule's radius.
pub const CAPSULE_RADIUS: f32 = f32::from_bits(0x3ECC_CCCD);
/// `[0xD1BDE4]`: the layer mask a call with mask 0 takes (`0x533F67`).
pub const DEFAULT_MASK: u32 = 0x2001_BF6E;
/// `[0xDFDDD8]`: the up component below which `0x53C1F0` stops ignoring a tilted vehicle.
const TILTED_UP: f32 = f32::from_bits(0x3F33_3333);
/// The kind (the owner's vtable `+0xE0`) whose vehicle `0x53C1F0` tests for tilt.
const TILT_TESTED_KIND: i32 = 10;

/// What `0x533EC0` is asked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpotQuery {
    pub position: [f32; 3],
    pub height: f32,
    /// The mask (EAX); 0 takes [`DEFAULT_MASK`].
    pub mask: u32,
    /// The rider's guid (`param_3`) and the ignored object's (`param_4`).
    pub rider: u32,
    pub ignored: u32,
    /// `param_5`.
    pub probe: bool,
}

/// `0x533EC0`'s answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spot {
    Free,
    /// `y + height` below the ground (step 1).
    UnderGround,
    /// The first owner in the query's list that is neither 0, the rider nor the ignored object (step 2).
    Blocked { owner: u32 },
}

/// Steps 1 and 2's decision on their answers: the ground height `ground`, and the capsule's owners in the query's order.
pub fn decide(q: &SpotQuery, ground: f32, owners: &[u32]) -> Spot {
    if q.position[1] + q.height < ground {
        return Spot::UnderGround;
    }
    match owners.iter().copied().find(|&g| g != 0 && g != q.rider && g != q.ignored) {
        Some(owner) => Spot::Blocked { owner },
        None => Spot::Free,
    }
}

/// The capsule step 2 asks for.
pub fn capsule(q: &SpotQuery) -> CapsuleQuery {
    CapsuleQuery {
        vertex_a: [0.0, CAPSULE_TOP - CAPSULE_RADIUS, 0.0],
        vertex_b: [0.0, CAPSULE_RADIUS + q.height, 0.0],
        radius: CAPSULE_RADIUS,
        position: q.position,
        layer_mask: if q.mask == 0 { DEFAULT_MASK } else { q.mask },
    }
}

/// `0x533EC0` over the runtime's Havok world. An error when the probe byte is set (step 3 is not ported), when the ground or
/// the capsule query cannot answer (an unported agent or body), or when an owner's guid is unknown.
pub fn spot(game: &HavokGame, world: &mut HavokWorld, q: &SpotQuery) -> Result<Spot, String> {
    if q.probe {
        return Err("0x533EC0 with its probe byte set: the down ray 0x4159B0 at layer mask 0x46E and the eight casts 0x432C70 round a kind-6 object are not ported".to_string());
    }
    let ground = game.ground(world, q.position[0], q.position[2])?;
    if let Spot::UnderGround = decide(q, ground.h, &[]) {
        return Ok(Spot::UnderGround);
    }
    let owner_of = |h| game.links.get_handle(h).map(|l| l.owner.guid);
    let found = world.capsule_query(&capsule(q), &owner_of)?;
    Ok(decide(q, ground.h, &found.owners))
}

/// `0x53C1F0(vehicle)`: the vehicle the exit's query ignores. A vehicle whose owner's kind is 10 and whose transform's up
/// component (`R[1][1]` of the SceneObject row's quaternion `0x665AF0`) is below [`TILTED_UP`] is not ignored (0); any other
/// vehicle, and one with no physics owner, is.
pub fn ignored_vehicle(game: &HavokGame, guids: &GuidMap, vehicle: u32) -> u32 {
    let kind = game.links.owner_links(vehicle).first().and_then(|&h| game.links.get_handle(h)).map(|l| l.owner.type_id);
    if kind != Some(TILT_TESTED_KIND) {
        return vehicle;
    }
    let Some(row) = guids.scene(vehicle) else { return vehicle };
    let [x, y, z, w] = row.quat;
    let s = 2.0 / (x * x + y * y + z * z + w * w);
    if (y * s * y + w * s * w) - 1.0 < TILTED_UP {
        0
    } else {
        vehicle
    }
}

/// The exe functions this file ports, against the exe's own bytes: each test reads the vectors file
/// `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`) and feeds the same
/// inputs to the private item that does the function's work (private, so the test lives here).
#[cfg(test)]
mod fn_vectors {
    use super::ignored_vehicle;
    use crate::havok::HavokGame;
    use mercs2_core::GuidMap;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// `0x53C1F0`, `ignored_vehicle` (this file): the vehicle back, or 0 when the exit query ignores it. The file's 65 rows
    /// are generated vehicle values in the harness's dump, and in every one the exe finds no physics owner (`0x432740`
    /// returns nothing), so each returns the vehicle as it came in. The port is run on an empty `HavokGame` and `GuidMap`,
    /// which likewise finds no owner: this test covers that early return and nothing else. The branch that returns 0 (a
    /// kind-10 owner with its tilt past `TILTED_UP`) is not reached by these rows and is not compared here.
    #[test]
    fn fn_0053c1f0_ignored_vehicle() {
        let v = load(include_str!("../tests/fn_vectors/0053c1f0.vec"), "0x0053c1f0");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (65, 0));
        let game = HavokGame::default();
        let guids = GuidMap::new();
        for c in ok {
            let vehicle = word(&c.inputs[0], 0);
            let got = ignored_vehicle(&game, &guids, vehicle);
            assert_eq!(got, word(&c.outputs[0], 0), "case {} vehicle {vehicle:#010x}", c.index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query() -> SpotQuery {
        SpotQuery { position: [10.0, 1.0, 20.0], height: STANDING_HEIGHT, mask: 0, rider: 0x4000_0003, ignored: 0x4000_000A, probe: false }
    }

    /// The constants are the exe's words (`[0xD1BDD8]`..`[0xD1BDE4]`, read from the unpacked exe's `.rdata`).
    #[test]
    fn the_constants_are_the_exes() {
        assert_eq!((STANDING_HEIGHT, CAPSULE_TOP, CAPSULE_RADIUS, DEFAULT_MASK), (0.6, 1.8, 0.4, 0x2001_BF6E));
        let c = capsule(&query());
        assert_eq!((c.vertex_a, c.vertex_b, c.radius, c.layer_mask), ([0.0, 1.4, 0.0], [0.0, 1.0, 0.0], 0.4, DEFAULT_MASK));
        assert_eq!(capsule(&SpotQuery { mask: 0x22376F6E, ..query() }).layer_mask, 0x22376F6E);
    }

    /// Step 1: `y + height` below the ground is no spot; level with it is.
    #[test]
    fn the_ground_is_asked_first() {
        let q = query();
        assert_eq!(decide(&q, 1.7, &[]), Spot::UnderGround);
        assert_eq!(decide(&q, 1.6, &[]), Spot::Free);
        assert_eq!(decide(&q, 1.7, &[0x4000_0001]), Spot::UnderGround, "the ground answers before the owners");
    }

    /// Step 2: the rider and the ignored object do not block, owner 0 does not, any other does (the first in the list).
    #[test]
    fn owners_block_but_the_rider_the_vehicle_and_zero() {
        let q = query();
        assert_eq!(decide(&q, 0.0, &[0x4000_0003, 0x4000_000A, 0]), Spot::Free);
        assert_eq!(decide(&q, 0.0, &[0x4000_0003, 0x4000_0777, 0x4000_0888]), Spot::Blocked { owner: 0x4000_0777 });
        assert_eq!(decide(&SpotQuery { ignored: 0, ..q }, 0.0, &[0x4000_000A]), Spot::Blocked { owner: 0x4000_000A }, "a tilted vehicle (ignored 0) blocks");
    }
}
