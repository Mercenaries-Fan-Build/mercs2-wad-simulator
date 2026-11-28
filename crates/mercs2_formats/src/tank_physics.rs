//! The `_TankPhysics` component: a tank template's handling record, as the executable loads it.
//!
//! `FUN_00654940` reads a group whose `info` version is the class's registered 0x51 (`0x65015C`,
//! `ebp` = 0x51 from `0x64EF76`) through the native reader `FUN_00639040`: the 0x78 payload bytes
//! as they are, inserted by `FUN_0064A600` into the `_TankPhysics` container (`0x17BC2E0`) under the
//! template key. Another version goes through the by-name converter `FUN_00659A80`, which is not
//! ported: such a group is refused. The retail records are the captured container's byte for byte.

use std::collections::BTreeMap;

use crate::car_physics::{native_records, words};
use crate::worldentity::WorldEntity;

/// The `_TankPhysics` component class.
pub const CLASS: &str = "_TankPhysics";
/// The `_TankPhysics` version the executable registers.
pub const VERSION: u32 = 0x51;
/// The bytes `FUN_00639040` reads per record.
pub const RECORD_BYTES: usize = 0x78;

/// One `_TankPhysics` record as the native reader `FUN_00639040` stores it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TankPhysics {
    pub words: [u32; RECORD_BYTES / 4],
}

impl TankPhysics {
    /// The `f32` at record offset `at`.
    pub fn f32(&self, at: usize) -> f32 {
        f32::from_bits(self.words[at / 4])
    }

    /// The three `f32` at record offset `at`.
    pub fn vec3(&self, at: usize) -> [f32; 3] {
        [self.f32(at), self.f32(at + 4), self.f32(at + 8)]
    }
}

/// Every template's `_TankPhysics` record, by template key. A key with two records is an error:
/// `FUN_0064A600`'s insert of a key it already holds is not ported.
pub fn template_tank_physics(we: &WorldEntity) -> Result<BTreeMap<u32, TankPhysics>, String> {
    let mut out = BTreeMap::new();
    for c in we.groups_of(CLASS) {
        for (keys, b) in native_records(c, VERSION, RECORD_BYTES, "FUN_00659A80")? {
            let tank = TankPhysics { words: words(b) };
            for &k in keys {
                if out.insert(k, tank).is_some() {
                    return Err(format!("{CLASS}: template 0x{k:08X} has two records"));
                }
            }
        }
    }
    Ok(out)
}
