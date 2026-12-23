//! Keystone A — the reflection / component-descriptor registry.
//!
//! The original engine registers every component *class* through one shared template: a per-class
//! descriptor carrying a `CopyFromStream` deserialize vtable, the class-name string, a serialized
//! record **stride**, a preallocation **pool budget** (`0x100` default, overridden per class by
//! `cdbsizes.ini`), and the `0x9e3779b9` golden-ratio seed used to key the class by its name-hash.
//! ~16 byte-identical registrars call the shared registrar `FUN_0064a770`; the field schema is a
//! separate per-class template. Evidence: `docs/mercs2-ecs/` (232 classes = 220 gameplay + 12
//! render/pipeline) and `docs/modernization/pangea_engine_alignment.md` §1 "Keystone A".
//!
//! This is the modern analog: the kernel's component/serialization spine. It stores each class's
//! descriptor keyed by its **type-hash** (the engine's `pandemic_hash_m2(name)`). The hashing itself
//! is NOT done here — this crate is asset-agnostic, and the name-hash lives at the asset/byte-decode
//! boundary (`mercs2_formats::hash`) so there is a single implementation and no drift. Callers pass
//! the precomputed `type_hash`.
//!
//! What consumes it: the world/streaming loader presizes component pools from `pool_budget` and,
//! once field-schema deserialization lands, instantiates a component from a stream by looking up its
//! `type_hash`. (Deserialization is the next brick — it needs the field-builder templates + a stream
//! reader, which live at the `mercs2_formats` boundary; this slice stands up the descriptor table
//! and the `cdbsizes.ini` budgets.)

use std::collections::HashMap;

/// The engine's default component preallocation budget (`0x100` = 256) — used when a class is not
/// listed in `cdbsizes.ini`. Matches the descriptor's pool field across every registrar body.
pub const DEFAULT_POOL_BUDGET: u32 = 0x100;

/// The kind of a reflected component field — the kernel-side mirror of the exe's `schm` field type
/// codes. The byte-level decode lives at the asset boundary (`mercs2_formats::schema::SchemaFieldType`
/// + its `CopyFromStream` analog); this crate stays asset-agnostic and re-declares only the small tag
/// it needs to describe a class's record layout. Codes match the on-disk `schm` type codes exactly
/// (1–11), so a loader can translate one to the other by value. The widths are the ones the engine's
/// field readers consume (`FUN_00656210`, `FUN_00656320`, `FUN_00656610`, `FUN_0065644a`); see
/// `SchemaFieldType` for the evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    /// Code 1 — one byte.
    Byte,
    /// Code 2 — one byte.
    U8,
    /// Code 3 — two bytes.
    Short,
    /// Code 4 — two bytes.
    U16,
    /// Code 5 — 4-byte integer.
    Int,
    /// Code 6 — 32-bit hash/id.
    Hash,
    /// Code 7 — `f32`.
    F32,
    /// Code 8 — inline string (`Name`).
    StringRef,
    /// Code 9 — 32-bit enum-value hash.
    Enum,
    /// Code 10 — `[f32; 3]`.
    Vec3,
    /// Code 11 — 32-byte composite (8×`f32`, e.g. a Transform pos+quat blob).
    Blob32,
}

impl FieldKind {
    /// Map an on-disk `schm` type code to a [`FieldKind`] (the same code set the exe uses).
    pub fn from_type_code(code: u32) -> Option<Self> {
        Some(match code {
            1 => Self::Byte,
            2 => Self::U8,
            3 => Self::Short,
            4 => Self::U16,
            5 => Self::Int,
            6 => Self::Hash,
            7 => Self::F32,
            8 => Self::StringRef,
            9 => Self::Enum,
            10 => Self::Vec3,
            11 => Self::Blob32,
            _ => return None,
        })
    }

    /// Width in bytes of the storage unit the field occupies.
    pub fn byte_width(self) -> usize {
        match self {
            Self::Byte | Self::U8 => 1,
            Self::Short | Self::U16 => 2,
            Self::Int | Self::Hash | Self::F32 | Self::StringRef | Self::Enum => 4,
            Self::Vec3 => 12,
            Self::Blob32 => 32,
        }
    }
}

/// One reflected field within a component's serialized record: which named field
/// (`pandemic_hash_m2(field_name)`) lives at which byte offset, and its [`FieldKind`]. This is the
/// kernel-side view of a `schm` entry; a world/streaming loader fills it from
/// `mercs2_formats::schema::ComponentSchema` (offsets already resolved to the record-local LOW-16
/// byte offset).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldLayout {
    /// `pandemic_hash_m2(field_name)` — the key sim code looks a field up by.
    pub name_hash: u32,
    /// Byte offset of the field inside the serialized payload record.
    pub byte_offset: u16,
    /// The lowest bit of a bit field inside the storage unit at `byte_offset`.
    pub bit_start: u8,
    /// The width of a bit field in bits; 0 for a field that is its whole storage unit.
    pub bit_width: u8,
    pub kind: FieldKind,
}

/// One registered component class — the Rust analog of the exe's ~0x50-byte descriptor. We carry the
/// fields the kernel needs: the class name, its type-hash key, the preallocation budget, and the
/// serialized record size when the field schema is known (the descriptor's stride).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentDescriptor {
    pub name: String,
    /// `pandemic_hash_m2(name)` — the registry key (the exe hashes the class name to a type id).
    pub type_hash: u32,
    /// Preallocation budget = the `cdbsizes.ini` count for this class, or [`DEFAULT_POOL_BUDGET`].
    pub pool_budget: u32,
    /// Serialized record stride in bytes, when the field schema is known (the descriptor's stride).
    pub record_size: Option<u32>,
    /// The class's reflected field layout (from its `schm`), when known. Empty for classes
    /// registered without a schema (e.g. opaque `Runtime*`/Controller/Physics blocks, or a
    /// pool-only presize). Ordered as they appear in the schema (= stream order).
    pub fields: Vec<FieldLayout>,
}

impl ComponentDescriptor {
    /// Look up a reflected field by its name-hash (`pandemic_hash_m2(field_name)`).
    pub fn field(&self, name_hash: u32) -> Option<&FieldLayout> {
        self.fields.iter().find(|f| f.name_hash == name_hash)
    }
}

/// A component class's pool descriptor as the exe's static initialiser of the class leaves it (at a fixed address,
/// 0x50 bytes from its neighbour), each field at its offset. The words `+0x30`, `+0x44` and `+0x4C` are not written by
/// an initialiser and have no field. Distinct from [`ComponentDescriptor`], which is built from a world block's `schm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolDescriptor {
    /// `+0x00`: the class's vtable.
    pub vtable: u32,
    /// `+0x04`: `0xFFFF`.
    pub word_04: u16,
    /// `+0x06`: the registration number [`ClassRegistrar::register`] gives (`0xFFFF` before it).
    pub registration: u16,
    /// `+0x08`: flags; bit 3 picks the registrar's second list.
    pub flags: u32,
    /// `+0x0C`: `0x100`.
    pub word_0c: u32,
    /// `+0x10`: 0.
    pub word_10: u32,
    /// `+0x14`: 3.
    pub word_14: u32,
    /// `+0x18`: the vtable `0xBC5FF8`.
    pub vtable_18: u32,
    /// `+0x1C`: 0.
    pub word_1c: u32,
    /// `+0x20`: the record count [`pool_bytes`](Self::pool_bytes) sizes by; 0 from the initialiser.
    pub count: i32,
    /// `+0x24`: the record's size in bytes.
    pub record_size: i16,
    /// `+0x26`: 8 from the initialiser, the exponent of [`chunk_size`](Self::chunk_size).
    pub chunk_shift: u16,
    /// `+0x28`: `0x100`.
    pub chunk_size: u32,
    /// `+0x2C`: `0x9E3779B9`.
    pub hash_seed: u32,
    /// `+0x34`: 0.
    pub word_34: u32,
    /// `+0x38`: 0.
    pub word_38: u32,
    /// `+0x3C`: the address of the class's name.
    pub name_address: u32,
    /// `+0x40`: `0x100`.
    pub word_40: u32,
    /// `+0x48`: 0.
    pub word_48: u32,
}

impl PoolDescriptor {
    /// `0x640560` (thiscall, one argument; a vtable slot of the component descriptors): `+0x28` becomes `n`, and
    /// `+0x26` the exponent field of `n` converted to `f32` (`cvtsi2ss`, rounding to nearest) less 127, as a word.
    /// For a positive `n` that is the base-2 logarithm of the rounded float, rounded down; for 0 it is −127.
    pub fn set_chunk_size(&mut self, n: i32) {
        self.chunk_size = n as u32;
        self.chunk_shift = ((((n as f32).to_bits() >> 23) & 0xFF) as i32 - 0x7F) as u16;
    }

    /// `0x645AD0` (a vtable slot of the component descriptors): `record_size · count + 4 · (count + (count >> shift))`
    /// in 32-bit arithmetic, the record size sign-extended, the shift the low byte of `+0x26` (of which `sar` takes
    /// five bits), arithmetic.
    pub fn pool_bytes(&self) -> u32 {
        let count = self.count;
        let records = i32::from(self.record_size).wrapping_mul(count);
        let links = (count >> (u32::from(self.chunk_shift as u8) & 31)).wrapping_add(count);
        (records as u32).wrapping_add((links as u32).wrapping_mul(4))
    }
}

/// The registrar `0x64A770`'s two lists of descriptors, in registration order: the table `0xEDBEC8` with the counter
/// word `[0x1176058]`, and, for a descriptor with bit 3 of `+0x08` set, the table `0xEDBAC8` with the counter word
/// `[0x117605C]` (that arm goes through the SecuROM slot `[0x244F738]`, `0x4CC62C` → `0x64A782`). A list's length
/// is its counter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassRegistrar {
    /// `0xEDBEC8`.
    pub plain: Vec<u32>,
    /// `0xEDBAC8`.
    pub flagged: Vec<u32>,
}

impl ClassRegistrar {
    /// `0x64A770` (`eax` = the descriptor): append the descriptor (by its address) to the list its flags pick, and
    /// store at `+0x06` the low word of both lists' total length after the append.
    pub fn register(&mut self, descriptor: &mut PoolDescriptor, address: u32) {
        let list = if descriptor.flags & 8 != 0 { &mut self.flagged } else { &mut self.plain };
        list.push(address);
        descriptor.registration = (self.plain.len() + self.flagged.len()) as u16;
    }
}

/// One component class as its static initialiser names it: the words of its [`PoolDescriptor`] that differ from
/// class to class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExeClass {
    /// The initialiser's address.
    pub initialiser: u32,
    /// The descriptor's address.
    pub descriptor: u32,
    pub name: &'static str,
    pub name_address: u32,
    pub vtable: u32,
    pub flags: u32,
    pub record_size: i16,
}

const fn class(initialiser: u32, descriptor: u32, name: &'static str, name_address: u32, vtable: u32, flags: u32, record_size: i16) -> ExeClass {
    ExeClass { initialiser, descriptor, name, name_address, vtable, flags, record_size }
}

/// The classes of eighteen of the exe's descriptor initialisers (the player and animation clusters'; the exe has
/// more), in address order.
pub const EXE_CLASSES: [ExeClass; 18] = [
    class(0x63_FEE0, 0x17B_CCC8, "HumanAnimationSystem", 0xBC_4DFC, 0xBB_EA58, 0, 0x34),
    class(0x64_04C0, 0x17B_CF48, "ControllerVehicle", 0xBC_4F04, 0xBB_F020, 0, 4),
    class(0x64_05A0, 0x17B_CF98, "ControllerCar", 0xBC_4F18, 0xBB_F070, 0, 4),
    class(0x64_0650, 0x17B_CFE8, "ControllerBoat", 0xBC_4F28, 0xBB_F0C0, 0, 4),
    class(0x64_0700, 0x17B_D038, "ControllerTank", 0xBC_4F38, 0xBB_F110, 0, 4),
    class(0x64_1620, 0x17B_D6C8, "LandingZone", 0xBC_50D0, 0xBB_FBD0, 0, 8),
    class(0x64_16D0, 0x17B_D718, "CashValue", 0xBC_50DC, 0xBB_FC20, 0, 4),
    class(0x64_18F0, 0x17B_D808, "SeatParameters", 0xBC_5114, 0xBB_FD88, 0, 0x14),
    class(0x64_19B0, 0x17B_D858, "EntranceParameters", 0xBC_5134, 0xBB_FE50, 0, 0x1C),
    class(0x64_36B0, 0x17B_E528, "ColorAnimation", 0xBC_5490, 0xBC_1310, 0, 0x0C),
    class(0x64_3760, 0x17B_E578, "ScaleAnimation", 0xBC_54A0, 0xBC_1360, 0, 0x10),
    class(0x64_3800, 0x17B_E5C8, "Sticky", 0xBC_54B0, 0xBC_13B0, 0, 4),
    class(0x64_3AF0, 0x17B_E758, "Carryable", 0xBC_555C, 0xBC_1798, 0, 4),
    class(0x64_57E0, 0x17B_F428, "RuntimeAnimationParams", 0xBC_5988, 0xBC_2BD8, 0x18, 0x28),
    class(0x64_58A0, 0x17B_F478, "RuntimeLayerId", 0xBC_59A0, 0xBC_2C28, 8, 4),
    class(0x64_5960, 0x17B_F4C8, "RuntimeRiderDiveEnter", 0xBC_59B0, 0xBC_2C78, 8, 0x44),
    class(0x64_5A20, 0x17B_F518, "RuntimeRiderCrawlExit", 0xBC_59C8, 0xBC_2CC8, 8, 0x34),
    class(0x64_5B00, 0x17B_F568, "RuntimeVehicleCrawlExits", 0xBC_59E0, 0xBC_2D18, 0x18, 0x6C),
];

impl ExeClass {
    /// The class's static initialiser ([`initialiser`](Self::initialiser)): the descriptor's words, then
    /// [`ClassRegistrar::register`], then the name's address at `+0x3C` (stored after the call).
    pub fn initialise(&self, registrar: &mut ClassRegistrar) -> PoolDescriptor {
        let mut d = PoolDescriptor {
            vtable: self.vtable,
            word_04: 0xFFFF,
            registration: 0xFFFF,
            flags: self.flags,
            word_0c: DEFAULT_POOL_BUDGET,
            word_10: 0,
            word_14: 3,
            vtable_18: 0x00BC_5FF8,
            word_1c: 0,
            count: 0,
            record_size: self.record_size,
            chunk_shift: 8,
            chunk_size: DEFAULT_POOL_BUDGET,
            hash_seed: 0x9E37_79B9,
            word_34: 0,
            word_38: 0,
            name_address: 0,
            word_40: DEFAULT_POOL_BUDGET,
            word_48: 0,
        };
        registrar.register(&mut d, self.descriptor);
        d.name_address = self.name_address;
        d
    }
}

/// The component-class registry: `type_hash → descriptor`. Registration order is irrelevant (unlike
/// the [`crate::Schedule`], which is Keystone C's ordered tick); lookup is by the class name-hash the
/// stream carries.
#[derive(Default)]
pub struct ComponentRegistry {
    by_hash: HashMap<u32, ComponentDescriptor>,
    /// Preallocation counts keyed by class name, loaded from `cdbsizes.ini`; consulted at register.
    budgets: HashMap<String, u32>,
}

impl ComponentRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Load preallocation budgets from a `cdbsizes.ini`-format string. Only the `[presize]` section
    /// is read; each line is `<ClassName> <count> [extra]` (whitespace/tab separated — the optional
    /// trailing number is a secondary/growth field we don't need for the budget). Returns how many
    /// budgets were parsed. Call before `register` so descriptors pick up their real pool size.
    pub fn load_budgets(&mut self, cdbsizes_ini: &str) -> usize {
        let mut in_presize = false;
        let mut n = 0;
        for raw in cdbsizes_ini.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') {
                in_presize = line.eq_ignore_ascii_case("[presize]");
                continue;
            }
            if !in_presize {
                continue;
            }
            let mut it = line.split_whitespace();
            if let (Some(name), Some(count)) = (it.next(), it.next()) {
                if let Ok(c) = count.parse::<u32>() {
                    self.budgets.insert(name.to_string(), c);
                    n += 1;
                }
            }
        }
        n
    }

    /// Register a component class by `name` + its precomputed `type_hash` (hash the name with the
    /// engine name-hash at the call site — see module docs on why it isn't done here). The pool
    /// budget is taken from any loaded `cdbsizes.ini` entry for `name`, else [`DEFAULT_POOL_BUDGET`].
    /// Idempotent per `type_hash`: re-registering the same class returns the existing descriptor.
    pub fn register(
        &mut self,
        name: impl Into<String>,
        type_hash: u32,
        record_size: Option<u32>,
    ) -> &ComponentDescriptor {
        self.register_with_fields(name, type_hash, record_size, Vec::new())
    }

    /// Register a component class together with its reflected [`FieldLayout`] (the class's `schm`,
    /// already decoded at the asset boundary). This is the faithful wire from the on-disk field
    /// schema to the kernel registry: `record_size` is the schema's payload stride and `fields`
    /// carry each field's name-hash → byte offset / kind, so sim code can resolve a component's
    /// fields by name without re-touching bytes. Idempotent per `type_hash`.
    pub fn register_with_fields(
        &mut self,
        name: impl Into<String>,
        type_hash: u32,
        record_size: Option<u32>,
        fields: Vec<FieldLayout>,
    ) -> &ComponentDescriptor {
        let name = name.into();
        let pool_budget = self.budgets.get(&name).copied().unwrap_or(DEFAULT_POOL_BUDGET);
        self.by_hash.entry(type_hash).or_insert(ComponentDescriptor {
            name,
            type_hash,
            pool_budget,
            record_size,
            fields,
        })
    }

    /// Look up a class descriptor by its type-hash (the key the stream carries).
    pub fn get(&self, type_hash: u32) -> Option<&ComponentDescriptor> {
        self.by_hash.get(&type_hash)
    }

    /// Look up a class descriptor by name (linear — for tooling/debug, not the hot path).
    pub fn get_by_name(&self, name: &str) -> Option<&ComponentDescriptor> {
        self.by_hash.values().find(|d| d.name == name)
    }

    /// The `cdbsizes.ini` budget for a class name, if one was loaded (before/without registration).
    pub fn budget_for(&self, name: &str) -> Option<u32> {
        self.budgets.get(name).copied()
    }

    /// Number of registered classes.
    pub fn len(&self) -> usize {
        self.by_hash.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_hash.is_empty()
    }

    /// Total preallocation across all registered classes — the component pool footprint the world
    /// will need (the sum the exe reserves up front from `cdbsizes.ini`).
    pub fn total_budget(&self) -> u64 {
        self.by_hash.values().map(|d| d.pool_budget as u64).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A trimmed cdbsizes.ini slice (real format: `[presize]` then `<Class> <count> [extra]`).
    const CDB: &str = "\
[presize]
SceneObject 161280
HibernationControl 14080
ModelName 4608
AiBehavior 512
_CarPhysicsV2 768
";

    #[test]
    fn loads_presize_budgets_and_ignores_other_sections() {
        let mut reg = ComponentRegistry::new();
        let n = reg.load_budgets(CDB);
        assert_eq!(n, 5);
        assert_eq!(reg.budget_for("SceneObject"), Some(161_280));
        assert_eq!(reg.budget_for("HibernationControl"), Some(14_080));
        assert_eq!(reg.budget_for("_CarPhysicsV2"), Some(768));
        assert_eq!(reg.budget_for("NotAThing"), None);
    }

    #[test]
    fn register_picks_up_budget_else_defaults() {
        let mut reg = ComponentRegistry::new();
        reg.load_budgets(CDB);
        // Known class → cdbsizes budget; hash is caller-supplied (stand-in constants here).
        let d = reg.register("ModelName", 0xE18A_0001, Some(8)).clone();
        assert_eq!(d.pool_budget, 4608);
        assert_eq!(d.record_size, Some(8));
        // Unlisted class → default 0x100 budget.
        let d2 = reg.register("SomeRuntimeThing", 0xDEAD_BEEF, None).clone();
        assert_eq!(d2.pool_budget, DEFAULT_POOL_BUDGET);
        // Lookup by hash and by name resolve to the same descriptor.
        assert_eq!(reg.get(0xE18A_0001), Some(&d));
        assert_eq!(reg.get_by_name("ModelName"), Some(&d));
        assert_eq!(reg.len(), 2);
    }

    #[test]
    fn register_is_idempotent_per_type_hash() {
        let mut reg = ComponentRegistry::new();
        reg.register("Health", 0x1111_2222, Some(8));
        reg.register("Health", 0x1111_2222, Some(8));
        assert_eq!(reg.len(), 1);
        assert_eq!(reg.total_budget(), DEFAULT_POOL_BUDGET as u64);
    }

    #[test]
    fn field_kind_matches_schm_type_codes() {
        assert_eq!(FieldKind::from_type_code(1), Some(FieldKind::Byte));
        assert_eq!(FieldKind::from_type_code(3), Some(FieldKind::Short));
        assert_eq!(FieldKind::from_type_code(4), Some(FieldKind::U16));
        assert_eq!(FieldKind::from_type_code(7), Some(FieldKind::F32));
        assert_eq!(FieldKind::from_type_code(11), Some(FieldKind::Blob32));
        assert_eq!(FieldKind::from_type_code(0), None);
        assert_eq!(FieldKind::from_type_code(12), None);
        assert_eq!(FieldKind::Byte.byte_width(), 1);
        assert_eq!(FieldKind::U16.byte_width(), 2);
        assert_eq!(FieldKind::Vec3.byte_width(), 12);
        assert_eq!(FieldKind::Blob32.byte_width(), 32);
    }

    /// Register HibernationControl with its **real** retail field layout (name-hashes + offsets
    /// captured from vz.wad) and resolve fields by name-hash. This is the kernel end of the
    /// schm→registry seam that `mercs2_formats::schema` feeds.
    #[test]
    fn register_with_real_hibernation_field_layout() {
        // Ground-truth from retail vz.wad HibernationControl schm (payload stride 6):
        //   0xcbe8ed58 u16@0 · 0x74e63261 u8@2 · 0xdea888ce u8@3 · 0x2332033f u8@4
        //   0x3ce51772 code-1 bit 0 of byte 5 · 0x3f1da641 code-1 bit 1 of byte 5
        let fields = vec![
            FieldLayout { name_hash: 0xcbe8_ed58, byte_offset: 0, bit_start: 0, bit_width: 0, kind: FieldKind::U16 },
            FieldLayout { name_hash: 0x74e6_3261, byte_offset: 2, bit_start: 0, bit_width: 0, kind: FieldKind::U8 },
            FieldLayout { name_hash: 0xdea8_88ce, byte_offset: 3, bit_start: 0, bit_width: 0, kind: FieldKind::U8 },
            FieldLayout { name_hash: 0x2332_033f, byte_offset: 4, bit_start: 0, bit_width: 0, kind: FieldKind::U8 },
            FieldLayout { name_hash: 0x3ce5_1772, byte_offset: 5, bit_start: 0, bit_width: 1, kind: FieldKind::Byte },
            FieldLayout { name_hash: 0x3f1d_a641, byte_offset: 5, bit_start: 1, bit_width: 1, kind: FieldKind::Byte },
        ];
        let mut reg = ComponentRegistry::new();
        reg.load_budgets("[presize]\nHibernationControl 14080\n");
        let d = reg
            .register_with_fields("HibernationControl", 0x1234_5678, Some(6), fields)
            .clone();
        assert_eq!(d.pool_budget, 14080);
        assert_eq!(d.record_size, Some(6));
        assert_eq!(d.fields.len(), 6);
        // Resolve a field by name-hash (the sim-code access pattern).
        let dist0 = d.field(0xcbe8_ed58).expect("dist0 field");
        assert_eq!(dist0.byte_offset, 0);
        assert_eq!(dist0.kind, FieldKind::U16);
        // The two bit fields share byte 5 but differ by bit start.
        assert_eq!(d.field(0x3ce5_1772).unwrap().bit_start, 0);
        assert_eq!(d.field(0x3f1d_a641).unwrap().bit_start, 1);
        assert!(d.field(0xDEAD_BEEF).is_none());
        // Lookup by hash returns the same descriptor (fields included in equality).
        assert_eq!(reg.get(0x1234_5678), Some(&d));
    }
}
