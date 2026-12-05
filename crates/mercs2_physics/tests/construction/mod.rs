//! The retail inputs of body construction shared by the game-gated tests: the `vz.wad` models and the
//! owners' arguments as the captures hold them.
//!
//! A body's model is the `PHY2` header's name hash of the body base its link names (body `+0x74` property
//! `0x2001` → link; link `+0x44` → the model object; its `+0x00` → the relocated `PHY2` body; `+0x04`). The
//! owners' inputs are the captures': the node-enable bitset (`[[owner+0xB0]+0x30]` `+0x14`), the system
//! groups (`owner+0x16`), the merge byte `owner+0x15` (0 on every owner used), the globals `0x117502A` (0 in
//! both captures) and `0x2460574` (30 in both). The layer records are the spec's per-class reconstruction
//! ([`havok_contact/body_construction.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/body_construction.md) §2.2); a slot it does not establish is [`UNSET`], which
//! [`args`] passes as an unset slot, so a read of one is a construction error.

use std::path::Path;

use mercs2_formats::ffcs::{load_ffcs_archive, FfcsArchive};
use mercs2_formats::sges::decompress_block;
use mercs2_formats::ucfx::{extract_chunk_body, walk_decompressed_block};
use mercs2_physics::hkp::body::{build_bodies, create_physics, BuildArgs, BuiltBody, EnableBits, ModelPhysics, SystemGroups, GROUP_SLOTS, IDENTITY_MATRIX, OWNER_LAYER_RECORDS};

/// A layer-record slot the spec's per-class table does not establish.
pub const UNSET: i32 = 0x7F;
/// `[0x2460574]` in both captures.
const LAYER_GLOBAL: i32 = 30;

pub fn open_wad() -> (std::fs::File, FfcsArchive) {
    let wad = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
    let mut f = std::fs::File::open(&wad).unwrap_or_else(|e| panic!("open {}: {e}", wad.display()));
    let size = f.metadata().expect("stat vz.wad").len();
    let arch = load_ffcs_archive(&mut f, size).expect("read FFCS tables");
    (f, arch)
}

/// A model's `PHY2` chunk body.
pub fn model(f: &mut std::fs::File, arch: &FfcsArchive, hash: u32) -> ModelPhysics {
    let container = mercs2_formats::texture::extract_model(f, arch, hash).unwrap_or_else(|e| panic!("{e}"));
    let body = extract_chunk_body(&container, b"PHY2").unwrap_or_else(|| panic!("model 0x{hash:08X} carries no PHY2"));
    ModelPhysics::from_phy2(&body).unwrap_or_else(|e| panic!("model 0x{hash:08X}: {e}"))
}

/// The terrain cell's `PHY2`: container `0x80EA11C2` of block `c30829_P000_Q3`.
fn terrain(f: &mut std::fs::File, arch: &FfcsArchive) -> ModelPhysics {
    const BLOCK: &str = r"blocks\VZ\c30829_P000_Q3.block";
    let block = arch.paths.iter().position(|p| p == BLOCK).unwrap_or_else(|| panic!("vz.wad has no block {BLOCK}"));
    let dec = decompress_block(f, &arch.indx, block as u16).expect("decompress the cell block");
    let (parsed, _) = walk_decompressed_block(&dec, BLOCK);
    let k = parsed.entries.iter().position(|e| e.name_hash == 0x80EA_11C2).expect("the cell block holds container 0x80EA11C2");
    let body = extract_chunk_body(&parsed.containers[k], b"PHY2").expect("the cell container carries a PHY2");
    ModelPhysics::from_phy2(&body).unwrap_or_else(|e| panic!("terrain: {e}"))
}

/// A bitset of 32 words, the leading ones given, the rest all ones.
pub fn bits(lead: &[u32]) -> EnableBits {
    let mut words = vec![u32::MAX; 32];
    words[..lead.len()].copy_from_slice(lead);
    EnableBits { words }
}

/// The arguments with the identity matrix, no extra shape, subsystem bits 0, no merge, the stabilized
/// flag CreatePhysics passes (0, `0x430FE1`) and the two-pass flag clear (the static slot's `push 0` at
/// `0x435EF6`, the prop slot's at `0x43CDD7`, the terrain slot's at `0x441FB3`; the boat and car tests
/// set it, [`vehicle_args`]).
pub fn args(layer_record: [i32; 8], quality: i32, enable: EnableBits) -> BuildArgs {
    let layer_record = layer_record.map(|v| (v != UNSET).then_some(v));
    BuildArgs { matrix: IDENTITY_MATRIX, layer_record, quality, extra_shape: None, subsystem_bits: 0, owner_merges: false, enable, quality_promotion: false, layer_global: LAYER_GLOBAL, stabilized: false, two_pass: false }
}

/// [`args`] with the layer record `FUN_00417A10` writes for `index` (`OWNER_LAYER_RECORDS`), the
/// record the owner's build slot passes.
pub fn record_args(index: usize, quality: i32, enable: EnableBits) -> BuildArgs {
    BuildArgs { layer_record: OWNER_LAYER_RECORDS[index], ..args([UNSET; 8], quality, enable) }
}

/// [`record_args`] with the two-pass flag a vehicle's build slot passes CreatePhysics (`[ebp+0x20]` = 1:
/// the boat's `push ebx` = 1 at `0x4355E9`, the car's `push 0x1` at `0x436F60`).
pub fn vehicle_args(index: usize, quality: i32, enable: EnableBits) -> BuildArgs {
    BuildArgs { two_pass: true, ..record_args(index, quality, enable) }
}

/// The owner's two system groups as its 17 slots.
pub fn groups(a: u16, b: u16) -> [u16; GROUP_SLOTS] {
    let mut s = [0u16; GROUP_SLOTS];
    s[0] = a;
    s[1] = b;
    s
}

/// The Speed Boat (`VzaCon001_StartingBoat`, model `0xB1EB099F`) of capture
/// `20261103_new-game-first-mission-start` as CreatePhysics builds it: owner `0x1F0AD280` (vtable `0xBA9200`)
/// with bitset `0x211571C8`→`+0x30` (words 0xFFFFFC1F, 0xFFFFFF87, then all ones: K3 enabled, K5–K9 not),
/// groups from a counter that held 182 (`[[0x117504C]+0x39C]` is 184 at capture, the two the boat took; the
/// owner's `+0x16` and the model object `0x1EBA32C0`'s `+0x04` hold 183, 184), the boat's layer record
/// (its build slot `0x435530`'s, index 4), quality 3, mass 8000 (body `+0x19C` = 1/8000). Returns the
/// model, the bodies, the slots and the counter after.
pub fn first_mission_boat(f: &mut std::fs::File, arch: &FfcsArchive) -> (ModelPhysics, Vec<BuiltBody>, [u16; GROUP_SLOTS], u16) {
    let m = model(f, arch, 0xB1EB_099F);
    let mut counter = 182u16;
    let a = vehicle_args(4, 3, bits(&[0xFFFF_FC1F, 0xFFFF_FF87]));
    let (bodies, slots) = create_physics(&m, &a, SystemGroups::Allocate { counter: &mut counter }, 8000.0).unwrap_or_else(|e| panic!("{e}"));
    (m, bodies, slots, counter)
}

/// The terrain cell under the boat (`0x1EC16A00`, owner `0x1F070280`, vtable `0xBAA0A0`, which has no
/// `+0xB0` and so is not built through CreatePhysics; its caller is not read): one root (K 0) enabled, groups 5
/// and 6 (the owner's `+0x16`), layer 1 at `+0x08`, the cell origin (−1800, 0, 2200) as the matrix.
pub fn first_mission_terrain(f: &mut std::fs::File, arch: &FfcsArchive) -> Vec<BuiltBody> {
    let m = terrain(f, arch);
    let mut a = args([UNSET, UNSET, 1, UNSET, UNSET, UNSET, UNSET, UNSET], 1, EnableBits { words: vec![1] });
    a.matrix[12] = -1800.0;
    a.matrix[14] = 2200.0;
    build_bodies(&m, &a, SystemGroups::Owner(groups(5, 6))).unwrap_or_else(|e| panic!("{e}")).0
}
