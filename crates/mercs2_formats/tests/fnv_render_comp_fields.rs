//! The template component loaders of `mercs2_formats::template_fields` against the exe's own bytes: each test reads the
//! vectors file `mercs2_probe fn-vectors` wrote for the loader's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), builds
//! the same field table and stream from the case's inputs, runs the port's loader through a reader that does what the exe's
//! readers `0x656210` / `0x656320` / `0x656720` do over them, and compares every seek the exe made and the call that inserts
//! the record (container, entity, key, every record word the loader writes).

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_formats::hash::pandemic_hash_m2;
    use mercs2_formats::template_fields::{Cell, FieldReader, Loader};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// One recorded call: the stub's name and each argument's word and bytes.
    pub struct Call {
        pub stub: String,
        pub args: Vec<(String, u32, Vec<u8>)>,
    }

    impl Call {
        pub fn word(&self, name: &str) -> u32 {
            self.args.iter().find(|a| a.0 == name).unwrap_or_else(|| panic!("call of {} has no argument {name}", self.stub)).1
        }

        pub fn bytes(&self, name: &str) -> &[u8] {
            &self.args.iter().find(|a| a.0 == name).unwrap_or_else(|| panic!("call of {} has no argument {name}", self.stub)).2
        }
    }

    fn le(b: &[u8]) -> u32 {
        u32::from_le_bytes(b[..4].try_into().expect("four bytes"))
    }

    /// The `# stub:` lines of the vectors text, then the calls of `outputs[0]` (`u32 count`, per call `u32 stub index`,
    /// `u32 return address`, per argument `u32 word` and its bytes when the stub declared any).
    pub fn calls(text: &str, case: &Case) -> Vec<Call> {
        let mut stubs: Vec<(u32, String, Vec<(String, usize)>)> = Vec::new();
        for line in text.lines() {
            let Some(rest) = line.strip_prefix("# stub: ") else { continue };
            let f: Vec<&str> = rest.split(' ').collect();
            let args = f[3].strip_prefix("args=").expect("args=").split(',').map(|a| {
                let (n, w) = a.split_once(':').expect("name:word|bytes");
                (n.to_string(), if w == "word" { 0 } else { w.parse().expect("byte count") })
            });
            stubs.push((f[0].parse().expect("index"), f[1].to_string(), args.collect()));
        }
        let b = &case.outputs[0];
        let mut at = 4usize;
        let mut out = Vec::new();
        for _ in 0..le(b) {
            let idx = le(&b[at..]);
            at += 8;
            let stub = stubs.iter().find(|s| s.0 == idx).expect("a declared stub");
            let mut args = Vec::new();
            for (name, n) in &stub.2 {
                let w = le(&b[at..]);
                at += 4;
                let bytes = b[at..at + n].to_vec();
                at += n;
                args.push((name.clone(), w, bytes));
            }
            out.push(Call { stub: stub.1.clone(), args });
        }
        assert_eq!(at, b.len(), "bytes after the last recorded call");
        out
    }

    /// What `FUN_00656210`, `FUN_00656320` and `FUN_00656720` do over a field table and a stream whose seek does nothing:
    /// find the entry whose hash is the name's, record the seek to `u16 offset + base` (low word, its sign, 1), read the
    /// bytes at the stream position by the entry's type code and move on by the width. An absent field answers its default.
    pub struct SeqReader<'a> {
        entries: Vec<(u32, u32, u16)>,
        buf: &'a [u8],
        pos: usize,
        base: u32,
        off: u32,
        pub seeks: Vec<(u32, u32, u32)>,
    }

    impl<'a> SeqReader<'a> {
        /// `table`: the 16-byte entries `{type, hash, -, u16 offset at +0xC}`, the first `count` of them live.
        pub fn new(table: &[u8], count: u32, buf: &'a [u8], base: u32, off: u32) -> Self {
            let entries = (0..count as usize)
                .map(|i| {
                    let e = &table[16 * i..16 * i + 16];
                    (le(e), le(&e[4..]), u16::from_le_bytes([e[12], e[13]]))
                })
                .collect();
            SeqReader { entries, buf, pos: 0, base, off, seeks: Vec::new() }
        }

        fn seek_to(&mut self, sum: u32) {
            self.seeks.push((sum, ((sum as i32) >> 31) as u32, 1));
        }

        /// The entry for `name` after the seek to it, or `None`.
        fn find(&mut self, name: &str) -> Option<u32> {
            let h = pandemic_hash_m2(name);
            let (ty, _, off) = *self.entries.iter().find(|e| e.1 == h)?;
            self.seek_to(u32::from(off).wrapping_add(self.base));
            Some(ty)
        }

        fn take(&mut self, n: usize) -> &'a [u8] {
            let s = &self.buf[self.pos..self.pos + n];
            self.pos += n;
            s
        }

        /// A byte, a word, a dword or an `f32` by type code 1..7 (the codes 8..11 and 9's name lookup are not run).
        fn raw(&mut self, ty: u32) -> Raw {
            match ty {
                1 | 2 => Raw::I(i32::from(self.take(1)[0] as i8)),
                3 | 4 => Raw::I(i32::from(i16::from_le_bytes(self.take(2).try_into().expect("two bytes")))),
                5 | 6 => Raw::U(le(self.take(4))),
                7 => Raw::F(f32::from_bits(le(self.take(4)))),
                other => panic!("type code {other} is not run"),
            }
        }
    }

    enum Raw {
        I(i32),
        U(u32),
        F(f32),
    }

    /// `cvttss2si`: the integer indefinite for a NaN or a value outside the `i32` range.
    fn cvttss2si(f: f32) -> i32 {
        if f.is_nan() || f >= 2147483648.0 || f < -2147483648.0 { i32::MIN } else { f as i32 }
    }

    impl FieldReader for SeqReader<'_> {
        fn int(&mut self, name: &str, default: i32) -> i32 {
            let Some(ty) = self.find(name) else { return default };
            match self.raw(ty) {
                Raw::I(i) => i,
                Raw::U(u) => u as i32,
                Raw::F(f) => cvttss2si(f),
            }
        }

        fn float(&mut self, name: &str, default: f32) -> f32 {
            let Some(ty) = self.find(name) else { return default };
            match self.raw(ty) {
                Raw::I(i) => i as f32,
                Raw::U(u) => (u as i32) as f32,
                Raw::F(f) => f,
            }
        }

        fn enumeration(&mut self, name: &str, _table: &str, _default: Option<&str>) -> u32 {
            let ty = self.find(name).unwrap_or_else(|| panic!("enum field {name} absent: its default goes through the enum registry, which the spec does not run"));
            match self.raw(ty) {
                Raw::I(i) => i as u32,
                Raw::U(u) => u,
                Raw::F(_) => panic!("type 7 of the enum reader goes through the registry"),
            }
        }

        fn bit(&mut self, name: &str, _default: i32) -> i32 {
            panic!("the bit reader {name} is a stub of the spec")
        }

        fn seek_record(&mut self) {
            self.seek_to(self.off.wrapping_add(self.base));
        }
    }

    /// Run `loader` over every returned case of `text` and compare it with what the exe did. `table_at` / `buf_at` /
    /// `count_at` / `base_at` / `off_at` are the indexes of the case's inputs (the spec's argument order).
    pub fn check(loader: &Loader, text: &str, function: &str, rows: usize, keyed: bool) {
        let v = load(text, function);
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (rows, 0), "rows returned / not");
        for c in ok {
            let entity = c.input_u32(0);
            let count = c.input_u32(3);
            let mut r = SeqReader::new(&c.inputs[9], count, &c.inputs[8], c.input_u32(4), c.input_u32(5));
            let got = loader.load(entity, &mut r);
            let calls = calls(text, c);
            let seeks: Vec<(u32, u32, u32)> =
                calls.iter().filter(|k| k.stub == "seek").map(|k| (k.word("lo"), k.word("hi"), k.word("whence"))).collect();
            assert_eq!(r.seeks, seeks, "case {}: the seeks (low word, high word, whence)", c.index);
            let ins: Vec<&Call> = calls.iter().filter(|k| k.stub == "insert").collect();
            assert_eq!(ins.len(), 1, "case {}: one insert", c.index);
            assert_eq!(calls.last().map(|k| k.stub.as_str()), Some("insert"), "case {}: the insert is the last call", c.index);
            let ins = ins[0];
            assert_eq!(got.container, ins.word("pool"), "case {}: container", c.index);
            assert_eq!(got.entity, ins.word("entity"), "case {}: entity", c.index);
            if keyed {
                assert_eq!(got.key, Some(ins.word("key")), "case {}: key", c.index);
                assert_eq!(ins.word("p3"), 0);
            } else {
                assert_eq!(got.key, None);
            }
            let rec = ins.bytes("rec");
            assert_eq!(rec.len(), 4 * got.record.len(), "case {}: record size", c.index);
            for (i, cell) in got.record.iter().enumerate() {
                let w = le(&rec[4 * i..]);
                match *cell {
                    Cell::Set(want) => assert_eq!(w, want, "case {}: record word {i}: exe {w:#010x} port {want:#010x}", c.index),
                    Cell::Unwritten => {}
                    Cell::ClearBit0 => assert_eq!(w & 1, 0, "case {}: record word {i} bit 0", c.index),
                    Cell::Bit0(b) => assert_eq!(w & 1 != 0, b, "case {}: record word {i} bit 0", c.index),
                }
            }
        }
    }
}

use mercs2_formats::template_fields as tf;

/// `0x0065ECB0`, `ControllerPlayer` (`CONTROLLER_PLAYER`): two floats and an int; the 12-byte record inserted by `0x64A600`.
/// All 79 rows returned and compared: every seek, the container (`edi`), the entity and each record word. Not reached: the
/// counter and `0x665590` notification after a changed container count (the insert is a stub).
#[test]
fn fn_0065ecb0_controller_player() {
    support::check(&tf::CONTROLLER_PLAYER, include_str!("fn_vectors/0065ecb0.vec"), "0x0065ecb0", 79, false);
}

/// `0x0065ED70`, `ControllerVehicle` (`CONTROLLER_VEHICLE`): one int, `0x64A600`. 46 rows.
#[test]
fn fn_0065ed70_controller_vehicle() {
    support::check(&tf::CONTROLLER_VEHICLE, include_str!("fn_vectors/0065ed70.vec"), "0x0065ed70", 46, false);
}

/// `0x0065EE00`, `ControllerCar` (`CONTROLLER_CAR`): one int, `0x64A600`. 46 rows.
#[test]
fn fn_0065ee00_controller_car() {
    support::check(&tf::CONTROLLER_CAR, include_str!("fn_vectors/0065ee00.vec"), "0x0065ee00", 46, false);
}

/// `0x0065EE90`, `ControllerBoat` (`CONTROLLER_BOAT`): one int, `0x64A600`. 46 rows.
#[test]
fn fn_0065ee90_controller_boat() {
    support::check(&tf::CONTROLLER_BOAT, include_str!("fn_vectors/0065ee90.vec"), "0x0065ee90", 46, false);
}

/// `0x0065EF20`, `ControllerTank` (`CONTROLLER_TANK`): one int, `0x64A600`. 46 rows.
#[test]
fn fn_0065ef20_controller_tank() {
    support::check(&tf::CONTROLLER_TANK, include_str!("fn_vectors/0065ef20.vec"), "0x0065ef20", 46, false);
}

/// `0x0065EFB0`, `ControllerTurret` (`CONTROLLER_TURRET`): int `TurretName`, enum `ControlType`; the record
/// `{TurretName, ControlType}` inserted by `0x649180` keyed by `TurretName`. 58 rows; the enum entry is always present
/// (its absent default goes through the exe's enum registry, which the spec does not run).
#[test]
fn fn_0065efb0_controller_turret() {
    support::check(&tf::CONTROLLER_TURRET, include_str!("fn_vectors/0065efb0.vec"), "0x0065efb0", 58, true);
}

/// `0x0065F030`, `WeaponCoupling` (`WEAPON_COUPLING`): two ints and an enum, `0x649180` keyed by the first. 70 rows.
#[test]
fn fn_0065f030_weapon_coupling() {
    support::check(&tf::WEAPON_COUPLING, include_str!("fn_vectors/0065f030.vec"), "0x0065f030", 70, true);
}

/// `0x0065F0C0`, `TurretCoupling` (`TURRET_COUPLING`): two ints and an enum, `0x649180` keyed by the first. 70 rows.
#[test]
fn fn_0065f0c0_turret_coupling() {
    support::check(&tf::TURRET_COUPLING, include_str!("fn_vectors/0065f0c0.vec"), "0x0065f0c0", 70, true);
}

/// `0x0065F150`, `ControllerWeapon` (`CONTROLLER_WEAPON`): two ints, `0x649180` keyed by the first. 59 rows.
#[test]
fn fn_0065f150_controller_weapon() {
    support::check(&tf::CONTROLLER_WEAPON, include_str!("fn_vectors/0065f150.vec"), "0x0065f150", 59, true);
}

/// `0x0065F1D0`, `ControllerHelicopter` (`CONTROLLER_HELICOPTER`): one int, `0x64A600`. 46 rows.
#[test]
fn fn_0065f1d0_controller_helicopter() {
    support::check(&tf::CONTROLLER_HELICOPTER, include_str!("fn_vectors/0065f1d0.vec"), "0x0065f1d0", 46, false);
}

/// `0x0065F260`, `ControllerLW` (`CONTROLLER_LW`): one int `ScriptName`, `0x64A600`. 46 rows.
#[test]
fn fn_0065f260_controller_lw() {
    support::check(&tf::CONTROLLER_LW, include_str!("fn_vectors/0065f260.vec"), "0x0065f260", 46, false);
}

/// `0x0065F2F0`, `ControllerLadder` (`CONTROLLER_LADDER`): one int, `0x64A600`. 46 rows.
#[test]
fn fn_0065f2f0_controller_ladder() {
    support::check(&tf::CONTROLLER_LADDER, include_str!("fn_vectors/0065f2f0.vec"), "0x0065f2f0", 46, false);
}

/// `0x00661190`, `ParticleEmitter` (`PARTICLE_EMITTER`): three ints and a float, `0x64A600`, 16-byte record. 82 rows.
#[test]
fn fn_00661190_particle_emitter() {
    support::check(&tf::PARTICLE_EMITTER, include_str!("fn_vectors/00661190.vec"), "0x00661190", 82, false);
}

/// `0x00661260`, `HumanInventory` (`HUMAN_INVENTORY`): three ints, `0x64A600`, 28-byte record: words 0, 3 and 4 are the
/// fields, word 6 has bit 0 cleared (compared), words 1, 2 and 5 are never written. 71 rows.
#[test]
fn fn_00661260_human_inventory() {
    support::check(&tf::HUMAN_INVENTORY, include_str!("fn_vectors/00661260.vec"), "0x00661260", 71, false);
}

/// `0x00661320`, `ObjectMaterial` (`OBJECT_MATERIAL`): one enum, `0x64A600`. 44 rows.
#[test]
fn fn_00661320_object_material() {
    support::check(&tf::OBJECT_MATERIAL, include_str!("fn_vectors/00661320.vec"), "0x00661320", 44, false);
}

/// `0x006613B0`, `MaterialMapping` (`MATERIAL_MAPPING`): enum `Material` and int `MaterialMapping`, `0x649180` keyed by `Material`. 58 rows.
#[test]
fn fn_006613b0_material_mapping() {
    support::check(&tf::MATERIAL_MAPPING, include_str!("fn_vectors/006613b0.vec"), "0x006613b0", 58, true);
}

/// `0x00661430`, `ModifierKey` (`MODIFIER_KEY`): int `Name` and an enum, `0x649180` keyed by `Name`. 58 rows.
#[test]
fn fn_00661430_modifier_key() {
    support::check(&tf::MODIFIER_KEY, include_str!("fn_vectors/00661430.vec"), "0x00661430", 58, true);
}

/// `0x006614B0`, `ParticleKey` (`PARTICLE_KEY`): int `Name` and an enum, `0x649180` keyed by `Name`. 58 rows.
#[test]
fn fn_006614b0_particle_key() {
    support::check(&tf::PARTICLE_KEY, include_str!("fn_vectors/006614b0.vec"), "0x006614b0", 58, true);
}

/// `0x00661530`, `SoundKey` (`SOUND_KEY`): int `Name` and an enum, `0x649180` keyed by `Name`. 58 rows.
#[test]
fn fn_00661530_sound_key() {
    support::check(&tf::SOUND_KEY, include_str!("fn_vectors/00661530.vec"), "0x00661530", 58, true);
}

/// `0x006615B0`, `SoundRuinKey` (`SOUND_RUIN_KEY`): one enum, `0x64A600`. 44 rows.
#[test]
fn fn_006615b0_sound_ruin_key() {
    support::check(&tf::SOUND_RUIN_KEY, include_str!("fn_vectors/006615b0.vec"), "0x006615b0", 44, false);
}

/// `0x00664F30`, `SpeedLimit` (`SPEED_LIMIT`): three floats, `0x64A600`. 78 rows.
#[test]
fn fn_00664f30_speed_limit() {
    support::check(&tf::SPEED_LIMIT, include_str!("fn_vectors/00664f30.vec"), "0x00664f30", 78, false);
}

/// `0x006650D0`, `MassiveComponent` (`MASSIVE_COMPONENT`): one enum (`BoolEnum`), `0x64A600`. 44 rows.
#[test]
fn fn_006650d0_massive_component() {
    support::check(&tf::MASSIVE_COMPONENT, include_str!("fn_vectors/006650d0.vec"), "0x006650d0", 44, false);
}
