//! The template component loaders of `mercs2_formats::template_fields` against the exe's own bytes: each test reads the
//! vectors file `mercs2_probe fn-vectors` wrote for the loader's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), builds
//! the same field table and stream from the case's inputs, runs the port's loader through a reader that does what the exe's
//! readers `0x656210` / `0x656320` / `0x656720` do over them, and compares every seek the exe made and the call that inserts
//! the record (container, entity, key, every record word the loader writes).

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_formats::hash::pandemic_hash_m2;
    use mercs2_formats::template_fields::{Cell, FieldReader, Loader, Store, LOADED};
    use mercs2_formats::template_records::{Call as After, State};

    /// The bytes of the case's input named `name` in the vectors file's `args` header.
    fn input<'c>(v: &Vectors, c: &'c Case, name: &str) -> &'c [u8] {
        let args = v.header("args").expect("an args header");
        let i = args.split(',').position(|a| a.split(':').next() == Some(name)).unwrap_or_else(|| panic!("no argument {name}"));
        &c.inputs[i]
    }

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
        type StubDecl = (u32, String, Vec<(String, usize)>);
        let mut stubs: Vec<StubDecl> = Vec::new();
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
        let count = le(b) as usize;
        assert!(count <= (b.len() - 4) / 8, "the recorded call count {count} does not fit {} bytes", b.len());
        for _ in 0..count {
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
        /// What the spec's stub of the bit reader `0x656890` answers, where the spec has one.
        bit_answer: Option<i32>,
        /// The name and default of every bit read.
        pub bits: Vec<(String, i32)>,
    }

    impl<'a> SeqReader<'a> {
        /// `table`: the 16-byte entries `{type, hash, -, u16 offset at +0xC}`, the first `count` of them live.
        pub fn new(table: &[u8], count: u32, buf: &'a [u8], base: u32, off: u32) -> Self {
            assert!(count as usize <= table.len() / 16, "field count {count} beyond the {}-byte table", table.len());
            let entries = (0..count as usize)
                .map(|i| {
                    let e = &table[16 * i..16 * i + 16];
                    (le(e), le(&e[4..]), u16::from_le_bytes([e[12], e[13]]))
                })
                .collect();
            SeqReader { entries, buf, pos: 0, base, off, seeks: Vec::new(), bit_answer: None, bits: Vec::new() }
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

        fn bit(&mut self, name: &str, default: i32) -> i32 {
            self.bits.push((name.to_string(), default));
            self.bit_answer.unwrap_or_else(|| panic!("the bit reader {name} has no stub in this spec"))
        }

        fn vec3(&mut self, name: &str, default: [f32; 3]) -> [f32; 3] {
            let h = pandemic_hash_m2(name);
            match self.entries.iter().find(|e| e.1 == h) {
                Some(&(10, _, off)) => {
                    self.seek_to(u32::from(off).wrapping_add(self.base));
                    std::array::from_fn(|_| f32::from_bits(le(self.take(4))))
                }
                _ => default,
            }
        }

        fn seek_record(&mut self) {
            self.seek_to(self.off.wrapping_add(self.base));
        }
    }

    /// A reader with no field present: ints and floats answer their defaults, an enum records what the loader asked
    /// for and answers 7, as the spec's stub of `0x656720` does.
    #[derive(Default)]
    struct AskReader {
        enums: Vec<(String, String, Option<String>)>,
        record_seeks: usize,
    }

    impl FieldReader for AskReader {
        fn int(&mut self, _name: &str, default: i32) -> i32 {
            default
        }

        fn float(&mut self, _name: &str, default: f32) -> f32 {
            default
        }

        fn enumeration(&mut self, name: &str, table: &str, default: Option<&str>) -> u32 {
            self.enums.push((name.to_string(), table.to_string(), default.map(str::to_string)));
            7
        }

        fn bit(&mut self, name: &str, _default: i32) -> i32 {
            panic!("the bit reader {name} is not run")
        }

        fn vec3(&mut self, _name: &str, default: [f32; 3]) -> [f32; 3] {
            default
        }

        fn seek_record(&mut self) {
            self.record_seeks += 1;
        }
    }

    /// The loader with the REAL `0x64A600` and `0x64A090` over a container held in the case's globals, so the code after
    /// the insert runs on a new key and on a replaced one. No field is present (`0x656720` is stubbed and answers 7). The
    /// record, the insert's key, the container's count word, its counter at `+0x30`, the notification and `eax` are
    /// compared. A new key copies the record twice (into a stack temporary, then into the page); the first copy's source
    /// is the loader's record.
    pub fn check_tail(loader: &Loader, text: &str, function: &str) {
        let v = load(text, function);
        let (ok, other) = returned(&v);
        assert_eq!(other, 0, "{} rows did not return", other);
        let (mut replaced, mut quiet, mut notified) = (0, 0, 0);
        for c in ok {
            let entity = c.input_u32(0);
            let Store::Entity { container } = loader.store else { panic!("not a 0x64A600 loader") };
            let flag = input(&v, c, "g_flag")[0];
            let type_word = u16::from_le_bytes(input(&v, c, "g_type")[..2].try_into().expect("two bytes"));
            let pool_in = input(&v, c, "g_pool");
            let pool_out = &c.outputs[1];
            let at = |b: &[u8], o: usize| le(&b[o..]);
            let state = State { grew: at(pool_in, 4) != at(pool_out, 4), notify: flag != 0 };

            let mut r = AskReader::default();
            let got = loader.load(entity, &mut r);
            let calls = calls(text, c);
            assert_eq!(got.container, container);
            let copies: Vec<&Call> = calls.iter().filter(|k| k.stub == "copy").collect();
            assert_eq!(copies.len(), if state.grew { 2 } else { 1 }, "case {}: copies", c.index);
            let rec = copies[0].bytes("src");
            assert_eq!(rec.len(), 4 * got.record.len(), "case {}: record size", c.index);
            assert_eq!(copies[0].word("size") as usize, rec.len(), "case {}: stride", c.index);
            for (i, cell) in got.record.iter().enumerate() {
                check_cell(*cell, le(&rec[4 * i..]), c.index, i);
            }

            let mut counter = at(pool_in, 0x30);
            let mut notices = Vec::new();
            for call in loader.after_insert(entity, state) {
                match call {
                    After::Count { at } => {
                        assert_eq!(at, container + 0x30, "case {}: counter address", c.index);
                        counter = counter.wrapping_add(1);
                    }
                    // The word at `id_at` is the case's `g_type` global, which the spec puts at container - 0x14.
                    After::Notify { key, id_at } => {
                        assert_eq!(id_at, container - 0x14, "case {}: class id address", c.index);
                        notices.push((key, i32::from(type_word as i16) as u32));
                    }
                    ref other => panic!("case {}: {other:?} after the insert", c.index),
                }
            }
            assert_eq!(counter, at(pool_out, 0x30), "case {}: the counter", c.index);
            let exe: Vec<(u32, u32)> =
                calls.iter().filter(|k| k.stub == "notify").map(|k| (k.word("entity"), k.word("type"))).collect();
            assert_eq!(notices, exe, "case {}: notifications", c.index);
            if !notices.is_empty() {
                assert_eq!(calls.last().map(|k| k.stub.as_str()), Some("notify"), "case {}: the notify is last", c.index);
                notified += 1;
            } else if state.grew {
                quiet += 1;
            } else {
                replaced += 1;
            }
            assert_eq!(c.output_u32(2), LOADED, "case {}: eax", c.index);
        }
        assert!(replaced > 0 && quiet > 0 && notified > 0, "replaced {replaced}, new quiet {quiet}, new notified {notified}");
    }

    fn check_cell(cell: Cell, w: u32, case: u32, i: usize) {
        match cell {
            Cell::Set(want) => assert_eq!(w, want, "case {case}: record word {i}: exe {w:#010x} port {want:#010x}"),
            Cell::Unwritten => {}
            Cell::ClearBit0 => assert_eq!(w & 1, 0, "case {case}: record word {i} bit 0"),
            Cell::Bit0(b) => assert_eq!(w & 1 != 0, b, "case {case}: record word {i} bit 0"),
        }
    }

    fn cstr(b: &[u8]) -> String {
        let end = b.iter().position(|&c| c == 0).expect("a terminated string");
        String::from_utf8(b[..end].to_vec()).expect("an ASCII string")
    }

    /// The loader's enum reads and its defaults, against a spec that stubs `0x656720`: the field name, table and default
    /// name of every enum read in order, the one seek, and the insert with every field at its default.
    pub fn check_enum(loader: &Loader, text: &str, function: &str, keyed: bool) {
        let v = load(text, function);
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (17, 0), "rows returned / not");
        for c in ok {
            let mut r = AskReader::default();
            let got = loader.load(c.input_u32(0), &mut r);
            let calls = calls(text, c);
            let asked: Vec<(String, String, Option<String>)> = calls
                .iter()
                .filter(|k| k.stub == "enum")
                .map(|k| {
                    let def = (k.word("def") != 0).then(|| cstr(k.bytes("def")));
                    (cstr(k.bytes("name")), cstr(k.bytes("table")), def)
                })
                .collect();
            assert!(!asked.is_empty(), "case {}: no enum read recorded", c.index);
            assert_eq!(r.enums, asked, "case {}: enum reads (field, table, default)", c.index);
            let seeks: Vec<u32> = calls.iter().filter(|k| k.stub == "seek").map(|k| k.word("lo")).collect();
            assert_eq!(seeks, [c.input_u32(3).wrapping_add(c.input_u32(4))], "case {}: the record seek", c.index);
            assert_eq!(r.record_seeks, 1);
            let ins = calls.last().expect("an insert");
            assert_eq!(ins.stub, "insert", "case {}: the insert is the last call", c.index);
            assert_eq!(got.container, ins.word("pool"), "case {}: container", c.index);
            assert_eq!(got.entity, ins.word("entity"), "case {}: entity", c.index);
            assert_eq!(got.key, keyed.then(|| ins.word("key")), "case {}: key", c.index);
            let rec = ins.bytes("rec");
            assert_eq!(rec.len(), 4 * got.record.len(), "case {}: record size", c.index);
            for (i, cell) in got.record.iter().enumerate() {
                assert_eq!(*cell, Cell::Set(le(&rec[4 * i..])), "case {}: record word {i}", c.index);
            }
        }
    }

    /// Run `loader` over every returned case of `text` and compare it with what the exe did. `table_at` / `buf_at` /
    /// `count_at` / `base_at` / `off_at` are the indexes of the case's inputs (the spec's argument order).
    pub fn check(loader: &Loader, text: &str, function: &str, rows: usize, keyed: bool) {
        check_with(loader, text, function, rows, keyed, None);
    }

    /// [`check`] for a spec that stubs the bit reader `0x656890` to answer `bit`: the field name and default the loader
    /// hands it are compared, and `eax`.
    pub fn check_bit(loader: &Loader, text: &str, function: &str, rows: usize, bit: i32) {
        check_with(loader, text, function, rows, true, Some(bit));
        for c in returned(&load(text, function)).0 {
            let mut r = SeqReader::new(&c.inputs[9], c.input_u32(3), &c.inputs[8], c.input_u32(4), c.input_u32(5));
            r.bit_answer = Some(bit);
            loader.load(c.input_u32(0), &mut r);
            let asked: Vec<(String, i32)> = calls(text, c)
                .iter()
                .filter(|k| k.stub == "bit")
                .map(|k| (cstr(k.bytes("name")), k.word("def") as i32))
                .collect();
            assert_eq!(r.bits, asked, "case {}: bit reads (field, default)", c.index);
            assert_eq!(c.output_u32(1), LOADED, "case {}: eax", c.index);
        }
    }

    /// The loader with every field present, over a field table the spec pokes at `0x00F00000` (the `address` / `bytes`
    /// lines of the spec, one 16-byte entry each): every field is found, and every seek, the insert's arguments, every
    /// record word and `eax` are compared.
    pub fn check_table(loader: &Loader, text: &str, function: &str, spec: &str, rows: usize) {
        let table: Vec<u8> = spec
            .lines()
            .filter_map(|l| l.trim().strip_prefix("- {address: 0x00F0"))
            .flat_map(|l| {
                let hex = l.split('"').nth(1).expect("bytes");
                mercs2_formats::fn_vectors::decode_hex(hex).expect("hex")
            })
            .collect();
        assert_eq!(table.len(), 16 * loader.fields.len(), "one table entry per field");
        let v = load(text, function);
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (rows, 0), "rows returned / not");
        for c in ok {
            let buf = input(&v, c, "buf");
            let word = |name: &str| le(input(&v, c, name));
            let mut r = SeqReader::new(&table, loader.fields.len() as u32, buf, word("g_base"), word("g_off"));
            let got = loader.load(c.input_u32(0), &mut r);
            let calls = calls(text, c);
            let seeks: Vec<(u32, u32, u32)> =
                calls.iter().filter(|k| k.stub == "seek").map(|k| (k.word("lo"), k.word("hi"), k.word("whence"))).collect();
            assert_eq!(seeks.len(), loader.fields.len() + 1, "case {}: every field sought, then the record", c.index);
            assert_eq!(r.seeks, seeks, "case {}: the seeks", c.index);
            let ins = calls.last().expect("an insert");
            assert_eq!(ins.stub, "insert", "case {}: the insert is the last call", c.index);
            assert_eq!((got.container, got.entity), (ins.word("pool"), ins.word("entity")), "case {}", c.index);
            assert_eq!(got.key, Some(ins.word("key")), "case {}: key", c.index);
            assert_eq!(ins.word("p3"), 0);
            let rec = ins.bytes("rec");
            assert_eq!(rec.len(), 4 * got.record.len(), "case {}: record size", c.index);
            for (i, cell) in got.record.iter().enumerate() {
                check_cell(*cell, le(&rec[4 * i..]), c.index, i);
            }
            assert_eq!(c.output_u32(1), LOADED, "case {}: eax", c.index);
        }
    }

    fn check_with(loader: &Loader, text: &str, function: &str, rows: usize, keyed: bool, bit: Option<i32>) {
        let v = load(text, function);
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (rows, 0), "rows returned / not");
        for c in ok {
            let entity = c.input_u32(0);
            let count = c.input_u32(3);
            let mut r = SeqReader::new(&c.inputs[9], count, &c.inputs[8], c.input_u32(4), c.input_u32(5));
            r.bit_answer = bit;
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

/// `0x00661EF0`, `TreeFoliage` (`TREE_FOLIAGE`): eight fields, `0x649180` keyed by `Name`, 32-byte record. 107 rows.
#[test]
fn fn_00661ef0_tree_foliage() {
    support::check(&tf::TREE_FOLIAGE, include_str!("fn_vectors/00661ef0.vec"), "0x00661ef0", 107, true);
}

/// `0x00662120`, `ScrubObject` (`SCRUB_OBJECT`): int `Scrub Asset`, `0x64A600`. 46 rows.
#[test]
fn fn_00662120_scrub_object() {
    support::check(&tf::SCRUB_OBJECT, include_str!("fn_vectors/00662120.vec"), "0x00662120", 46, false);
}

/// `0x006621B0`, `LowResTerrainObject` (`LOW_RES_TERRAIN_OBJECT`): two ints, `0x64A600`. 59 rows.
#[test]
fn fn_006621b0_low_res_terrain_object() {
    support::check(&tf::LOW_RES_TERRAIN_OBJECT, include_str!("fn_vectors/006621b0.vec"), "0x006621b0", 59, false);
}

/// `0x00662250`, `TinyGeometryObject` (`TINY_GEOMETRY_OBJECT`): float `Unused` (default 1.0), `0x64A600`. 45 rows.
#[test]
fn fn_00662250_tiny_geometry_object() {
    support::check(&tf::TINY_GEOMETRY_OBJECT, include_str!("fn_vectors/00662250.vec"), "0x00662250", 45, false);
}

/// `0x00662A60`, `ObjectHint` (`OBJECT_HINT`): three enums, `0x64A600`. 59 rows.
#[test]
fn fn_00662a60_object_hint() {
    support::check(&tf::OBJECT_HINT, include_str!("fn_vectors/00662a60.vec"), "0x00662a60", 59, false);
}

/// `0x00662B20`, `RedEffectComponent` (`RED_EFFECT_COMPONENT`): fourteen fields, `0x64A600`, the record out of read order. 134 rows.
#[test]
fn fn_00662b20_red_effect_component() {
    support::check(&tf::RED_EFFECT_COMPONENT, include_str!("fn_vectors/00662b20.vec"), "0x00662b20", 134, false);
}

/// `0x00662CC0`, `RedEffectTweak` (`RED_EFFECT_TWEAK`): int and float (default 1.0), `0x649180`. 58 rows.
#[test]
fn fn_00662cc0_red_effect_tweak() {
    support::check(&tf::RED_EFFECT_TWEAK, include_str!("fn_vectors/00662cc0.vec"), "0x00662cc0", 58, true);
}

/// `0x00662D40`, `EffectTemplate` (`EFFECT_TEMPLATE`): no field, one unwritten record word, `0x64A600`. 41 rows.
#[test]
fn fn_00662d40_effect_template() {
    support::check(&tf::EFFECT_TEMPLATE, include_str!("fn_vectors/00662d40.vec"), "0x00662d40", 41, false);
}

/// `0x00662DC0`, `EffectModel` (`EFFECT_MODEL`): two ints and an enum, `0x649180`. 70 rows.
#[test]
fn fn_00662dc0_effect_model() {
    support::check(&tf::EFFECT_MODEL, include_str!("fn_vectors/00662dc0.vec"), "0x00662dc0", 70, true);
}

/// `0x00662E50`, `EffectAiOccluder` (`EFFECT_AI_OCCLUDER`): int `Unused`, `0x64A600`. 46 rows.
#[test]
fn fn_00662e50_effect_ai_occluder() {
    support::check(&tf::EFFECT_AI_OCCLUDER, include_str!("fn_vectors/00662e50.vec"), "0x00662e50", 46, false);
}

/// `0x00662EE0`, `LightAnimation` (`LIGHT_ANIMATION`): ten floats and an int, `0x64A600`. 107 rows.
#[test]
fn fn_00662ee0_light_animation() {
    support::check(&tf::LIGHT_ANIMATION, include_str!("fn_vectors/00662ee0.vec"), "0x00662ee0", 107, false);
}

/// `0x006631F0`, `ColorAnimation` (`COLOR_ANIMATION`): three floats, `0x64A600`. 68 rows.
#[test]
fn fn_006631f0_color_animation() {
    support::check(&tf::COLOR_ANIMATION, include_str!("fn_vectors/006631f0.vec"), "0x006631f0", 68, false);
}

/// `0x006632B0`, `ScaleAnimation` (`SCALE_ANIMATION`): three floats and an enum, `0x64A600`. 69 rows.
#[test]
fn fn_006632b0_scale_animation() {
    support::check(&tf::SCALE_ANIMATION, include_str!("fn_vectors/006632b0.vec"), "0x006632b0", 69, false);
}

/// `0x00663390`, `Sticky` (`STICKY`): int `UnusedData`, `0x64A600`. 46 rows.
#[test]
fn fn_00663390_sticky() {
    support::check(&tf::STICKY, include_str!("fn_vectors/00663390.vec"), "0x00663390", 46, false);
}

/// `0x00663420`, `OSMParameter` (`OSM_PARAMETER`): two ints, `0x649180`. 59 rows.
#[test]
fn fn_00663420_osm_parameter() {
    support::check(&tf::OSM_PARAMETER, include_str!("fn_vectors/00663420.vec"), "0x00663420", 59, true);
}

/// `0x006634A0`, `OSMStateParameter` (`OSM_STATE_PARAMETER`): two ints, `0x649180`. 59 rows.
#[test]
fn fn_006634a0_osm_state_parameter() {
    support::check(&tf::OSM_STATE_PARAMETER, include_str!("fn_vectors/006634a0.vec"), "0x006634a0", 59, true);
}

/// `0x00663520`, `DamageChunks` (`DAMAGE_CHUNKS`): ten fields, `0x649180`, 40-byte record. 113 rows.
#[test]
fn fn_00663520_damage_chunks() {
    support::check(&tf::DAMAGE_CHUNKS, include_str!("fn_vectors/00663520.vec"), "0x00663520", 113, true);
}

/// `0x00663630`, `BuildingCollapseAnim` (`BUILDING_COLLAPSE_ANIM`): int, enum and four floats, `0x649180`, the last two floats swapped in the record. 82 rows.
#[test]
fn fn_00663630_building_collapse_anim() {
    support::check(&tf::BUILDING_COLLAPSE_ANIM, include_str!("fn_vectors/00663630.vec"), "0x00663630", 82, true);
}

/// `0x00663700`, `ModelMixerProfile` (`MODEL_MIXER_PROFILE`): int `ProfileHash`, `0x64A600`. 46 rows.
#[test]
fn fn_00663700_model_mixer_profile() {
    support::check(&tf::MODEL_MIXER_PROFILE, include_str!("fn_vectors/00663700.vec"), "0x00663700", 46, false);
}

/// `0x00663790`, `MaterialEmitter` (`MATERIAL_EMITTER`): two ints, `0x649180`. 59 rows.
#[test]
fn fn_00663790_material_emitter() {
    support::check(&tf::MATERIAL_EMITTER, include_str!("fn_vectors/00663790.vec"), "0x00663790", 59, true);
}

/// `0x00663810`, `Carryable` (`CARRYABLE`): no field, `0x64A600`. 41 rows.
#[test]
fn fn_00663810_carryable() {
    support::check(&tf::CARRYABLE, include_str!("fn_vectors/00663810.vec"), "0x00663810", 41, false);
}

/// `0x00664A00`, `DisableDecals` (`DISABLE_DECALS`): no field, `0x64A600`. 41 rows.
#[test]
fn fn_00664a00_disable_decals() {
    support::check(&tf::DISABLE_DECALS, include_str!("fn_vectors/00664a00.vec"), "0x00664a00", 41, false);
}

/// `0x00664A80`, `Disable3DDecals` (`DISABLE_3D_DECALS`): no field, `0x64A600`. 41 rows.
#[test]
fn fn_00664a80_disable_3d_decals() {
    support::check(&tf::DISABLE_3D_DECALS, include_str!("fn_vectors/00664a80.vec"), "0x00664a80", 41, false);
}

/// `0x00664B00`, `DisableMaterialEffect` (`DISABLE_MATERIAL_EFFECT`): int and four `BoolEnum` enums, `0x649180`. 74 rows.
#[test]
fn fn_00664b00_disable_material_effect() {
    support::check(&tf::DISABLE_MATERIAL_EFFECT, include_str!("fn_vectors/00664b00.vec"), "0x00664b00", 74, true);
}

/// `0x00664BD0`, `DisableDamageEffect` (`DISABLE_DAMAGE_EFFECT`): the same fields, `0x649180`. 74 rows.
#[test]
fn fn_00664bd0_disable_damage_effect() {
    support::check(&tf::DISABLE_DAMAGE_EFFECT, include_str!("fn_vectors/00664bd0.vec"), "0x00664bd0", 74, true);
}

/// `0x00664CA0`, `GrappleParameters` (`GRAPPLE_PARAMETERS`): an enum and six floats with defaults, `0x64A600`. 82 rows.
#[test]
fn fn_00664ca0_grapple_parameters() {
    support::check(&tf::GRAPPLE_PARAMETERS, include_str!("fn_vectors/00664ca0.vec"), "0x00664ca0", 82, false);
}

/// `0x00664DD0`, `Ribbon` (`RIBBON`): four ints, six floats and an enum, `0x64A600`. 110 rows.
#[test]
fn fn_00664dd0_ribbon() {
    support::check(&tf::RIBBON, include_str!("fn_vectors/00664dd0.vec"), "0x00664dd0", 110, false);
}

/// What each enum loader hands `0x656720` (stubbed): field name, table and default name, plus the record with no field
/// present.
macro_rules! enum_reads {
    ($($test:ident: $loader:ident, $va:literal, $keyed:literal;)*) => {$(
        #[test]
        fn $test() {
            support::check_enum(
                &tf::$loader,
                include_str!(concat!("fn_vectors/", $va, "_enum.vec")),
                concat!("0x", $va),
                $keyed,
            );
        }
    )*};
}

/// `0x00664FF0`, `EffectVelocityControl`: three ints, two floats and the bit; `0x649180` keyed by `Name`. The bit
/// reader answers 3.
#[test]
fn fn_00664ff0_effect_velocity_control() {
    support::check_bit(&tf::EFFECT_VELOCITY_CONTROL, include_str!("fn_vectors/00664ff0.vec"), "0x00664ff0", 63, 3);
}

/// `0x00664FF0` with every field absent and the bit reader answering 2.
#[test]
fn fn_00664ff0_clear_bit() {
    support::check_bit(&tf::EFFECT_VELOCITY_CONTROL, include_str!("fn_vectors/00664ff0_clear.vec"), "0x00664ff0", 19, 2);
}

/// `0x00661FE0`, `BlobShadow`: the two vectors read from a type-10 entry or defaulted.
#[test]
fn fn_00661fe0_blob_shadow() {
    support::check(&tf::BLOB_SHADOW, include_str!("fn_vectors/00661fe0.vec"), "0x00661fe0", 83, false);
}

/// `0x00663050`, `FlareObject`: four vectors, three floats and an int.
#[test]
fn fn_00663050_flare_object() {
    support::check(&tf::FLARE_OBJECT, include_str!("fn_vectors/00663050.vec"), "0x00663050", 105, false);
}

/// `0x00663890`, `AtmosphereBase`: all 185 fields present.
#[test]
fn fn_00663890_atmosphere_base_present() {
    support::check_table(
        &tf::ATMOSPHERE_BASE,
        include_str!("fn_vectors/00663890.vec"),
        "0x00663890",
        include_str!("fn_vectors/00663890.yaml"),
        17,
    );
}

/// `0x00663890`, `AtmosphereBase`: every field absent, the enum reader stubbed.
#[test]
fn fn_00663890_enum_reads() {
    support::check_enum(&tf::ATMOSPHERE_BASE, include_str!("fn_vectors/00663890_enum.vec"), "0x00663890", true);
}

/// Each `0x64A600` loader with the real insert: the counter and notification after a new key, neither after a replaced
/// one.
macro_rules! tails {
    ($($test:ident: $loader:ident, $va:literal;)*) => {$(
        #[test]
        fn $test() {
            support::check_tail(&tf::$loader, include_str!(concat!("fn_vectors/", $va, "_tail.vec")), concat!("0x", $va));
        }
    )*};
}

tails! {
    fn_00662250_tail: TINY_GEOMETRY_OBJECT, "00662250";
    fn_00661fe0_tail: BLOB_SHADOW, "00661fe0";
    fn_00663050_tail: FLARE_OBJECT, "00663050";
    fn_0065ecb0_tail: CONTROLLER_PLAYER, "0065ecb0";
    fn_0065ed70_tail: CONTROLLER_VEHICLE, "0065ed70";
    fn_0065ee00_tail: CONTROLLER_CAR, "0065ee00";
    fn_0065ee90_tail: CONTROLLER_BOAT, "0065ee90";
    fn_0065ef20_tail: CONTROLLER_TANK, "0065ef20";
    fn_0065f1d0_tail: CONTROLLER_HELICOPTER, "0065f1d0";
    fn_0065f260_tail: CONTROLLER_LW, "0065f260";
    fn_0065f2f0_tail: CONTROLLER_LADDER, "0065f2f0";
    fn_00661190_tail: PARTICLE_EMITTER, "00661190";
    fn_00661260_tail: HUMAN_INVENTORY, "00661260";
    fn_00661320_tail: OBJECT_MATERIAL, "00661320";
    fn_006615b0_tail: SOUND_RUIN_KEY, "006615b0";
    fn_00664f30_tail: SPEED_LIMIT, "00664f30";
    fn_006650d0_tail: MASSIVE_COMPONENT, "006650d0";
    fn_00662120_tail: SCRUB_OBJECT, "00662120";
    fn_006621b0_tail: LOW_RES_TERRAIN_OBJECT, "006621b0";
    fn_00662a60_tail: OBJECT_HINT, "00662a60";
    fn_00662b20_tail: RED_EFFECT_COMPONENT, "00662b20";
    fn_00662d40_tail: EFFECT_TEMPLATE, "00662d40";
    fn_00662e50_tail: EFFECT_AI_OCCLUDER, "00662e50";
    fn_00662ee0_tail: LIGHT_ANIMATION, "00662ee0";
    fn_006631f0_tail: COLOR_ANIMATION, "006631f0";
    fn_006632b0_tail: SCALE_ANIMATION, "006632b0";
    fn_00663390_tail: STICKY, "00663390";
    fn_00663700_tail: MODEL_MIXER_PROFILE, "00663700";
    fn_00663810_tail: CARRYABLE, "00663810";
    fn_00664a00_tail: DISABLE_DECALS, "00664a00";
    fn_00664a80_tail: DISABLE_3D_DECALS, "00664a80";
    fn_00664ca0_tail: GRAPPLE_PARAMETERS, "00664ca0";
    fn_00664dd0_tail: RIBBON, "00664dd0";
}

enum_reads! {
    fn_0065efb0_enum_reads: CONTROLLER_TURRET, "0065efb0", true;
    fn_0065f030_enum_reads: WEAPON_COUPLING, "0065f030", true;
    fn_0065f0c0_enum_reads: TURRET_COUPLING, "0065f0c0", true;
    fn_00661320_enum_reads: OBJECT_MATERIAL, "00661320", false;
    fn_006613b0_enum_reads: MATERIAL_MAPPING, "006613b0", true;
    fn_00661430_enum_reads: MODIFIER_KEY, "00661430", true;
    fn_006614b0_enum_reads: PARTICLE_KEY, "006614b0", true;
    fn_00661530_enum_reads: SOUND_KEY, "00661530", true;
    fn_006615b0_enum_reads: SOUND_RUIN_KEY, "006615b0", false;
    fn_00662a60_enum_reads: OBJECT_HINT, "00662a60", false;
    fn_00662b20_enum_reads: RED_EFFECT_COMPONENT, "00662b20", false;
    fn_00662dc0_enum_reads: EFFECT_MODEL, "00662dc0", true;
    fn_006632b0_enum_reads: SCALE_ANIMATION, "006632b0", false;
    fn_00663630_enum_reads: BUILDING_COLLAPSE_ANIM, "00663630", true;
    fn_00664b00_enum_reads: DISABLE_MATERIAL_EFFECT, "00664b00", true;
    fn_00664bd0_enum_reads: DISABLE_DAMAGE_EFFECT, "00664bd0", true;
    fn_00664ca0_enum_reads: GRAPPLE_PARAMETERS, "00664ca0", false;
    fn_00664dd0_enum_reads: RIBBON, "00664dd0", false;
    fn_006650d0_enum_reads: MASSIVE_COMPONENT, "006650d0", false;
}
