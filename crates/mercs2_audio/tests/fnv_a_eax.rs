//! Exe functions of the audio crate's infill list `a_eax` (the EAX reverb layer, `mercs2_audio::reverb`) against the exe's own
//! bytes: each test reads the vectors file `mercs2_probe fn-vectors` wrote for the function's spec
//! (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same inputs to the port's item and compares every captured output.

mod support {
    use mercs2_audio::reverb::{EaxObject, ListenerEnv, PresetRow, PresetTable, PRESET_COUNT, V2_WORDS, V3_WORDS};
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned, and how many did not.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn words<const N: usize>(b: &[u8], off: usize) -> [u32; N] {
        let mut w = [0u32; N];
        for (k, x) in w.iter_mut().enumerate() {
            *x = word(b, off + 4 * k);
        }
        w
    }

    pub fn put_words(b: &mut [u8], off: usize, w: &[u32]) {
        for (k, x) in w.iter().enumerate() {
            b[off + 4 * k..off + 4 * k + 4].copy_from_slice(&x.to_le_bytes());
        }
    }

    pub fn guid(b: &[u8], off: usize) -> [u8; 16] {
        let mut g = [0u8; 16];
        g.copy_from_slice(&b[off..off + 16]);
        g
    }

    /// The exe's audio system object (`this`) as the port's [`EaxObject`]: every field the port models, from its offset.
    pub fn read_obj(b: &[u8]) -> EaxObject {
        let mut o = EaxObject::default();
        for (n, l) in o.listeners.iter_mut().enumerate() {
            let base = 0x60 * n;
            *l = ListenerEnv {
                level: f32::from_bits(word(b, base + 0x70)),
                preset: word(b, base + 0x74) as i32,
                fade_up: b[base + 0x78],
                flag: b[base + 0x79],
            };
        }
        o.b200 = b[0x200];
        o.b201 = b[0x201];
        o.b202 = b[0x202];
        o.version = word(b, 0x204) as i32;
        o.b208 = b[0x208];
        o.b209 = b[0x209];
        o.b20a = b[0x20A];
        o.b20c = b[0x20C];
        o.i210 = word(b, 0x210) as i32;
        o.b215 = b[0x215];
        o.current = words::<V3_WORDS>(b, 0x220);
        o.from = words::<V3_WORDS>(b, 0x290);
        o.to = words::<V3_WORDS>(b, 0x300);
        o.direct_sound = word(b, 0x370);
        o.primary_buffer = word(b, 0x37C);
        o.buffer_380 = word(b, 0x380);
        o.buffer_384 = word(b, 0x384);
        o.property_set = word(b, 0x388);
        o.guid_38c = guid(b, 0x38C);
        o.guid_39c = guid(b, 0x39C);
        o.guid_3ac = guid(b, 0x3AC);
        for (k, g) in o.effect_guids.iter_mut().enumerate() {
            *g = guid(b, 0x3BC + 0x10 * k);
        }
        o
    }

    /// The bytes the exe's object holds after the port ran: `base` (the input bytes) with every modelled field written back.
    pub fn write_obj(o: &EaxObject, base: &[u8]) -> Vec<u8> {
        let mut b = base.to_vec();
        for (n, l) in o.listeners.iter().enumerate() {
            let at = 0x60 * n;
            b[at + 0x70..at + 0x74].copy_from_slice(&l.level.to_bits().to_le_bytes());
            b[at + 0x74..at + 0x78].copy_from_slice(&(l.preset as u32).to_le_bytes());
            b[at + 0x78] = l.fade_up;
            b[at + 0x79] = l.flag;
        }
        b[0x200] = o.b200;
        b[0x201] = o.b201;
        b[0x202] = o.b202;
        b[0x204..0x208].copy_from_slice(&(o.version as u32).to_le_bytes());
        b[0x208] = o.b208;
        b[0x209] = o.b209;
        b[0x20A] = o.b20a;
        b[0x20C] = o.b20c;
        b[0x210..0x214].copy_from_slice(&(o.i210 as u32).to_le_bytes());
        b[0x215] = o.b215;
        put_words(&mut b, 0x220, &o.current);
        put_words(&mut b, 0x290, &o.from);
        put_words(&mut b, 0x300, &o.to);
        b[0x370..0x374].copy_from_slice(&o.direct_sound.to_le_bytes());
        b[0x37C..0x380].copy_from_slice(&o.primary_buffer.to_le_bytes());
        b[0x380..0x384].copy_from_slice(&o.buffer_380.to_le_bytes());
        b[0x384..0x388].copy_from_slice(&o.buffer_384.to_le_bytes());
        b[0x388..0x38C].copy_from_slice(&o.property_set.to_le_bytes());
        b[0x38C..0x39C].copy_from_slice(&o.guid_38c);
        b[0x39C..0x3AC].copy_from_slice(&o.guid_39c);
        b[0x3AC..0x3BC].copy_from_slice(&o.guid_3ac);
        for (k, g) in o.effect_guids.iter().enumerate() {
            b[0x3BC + 0x10 * k..0x3BC + 0x10 * k + 16].copy_from_slice(g);
        }
        b
    }

    /// The exe's table (`0xCF1330`, `0xB0` bytes a row) as the port's [`PresetTable`].
    pub fn read_table(b: &[u8]) -> PresetTable {
        let mut t = PresetTable::exe_image();
        for (n, row) in t.rows.iter_mut().enumerate() {
            let at = 0xB0 * n;
            *row = PresetRow { id: word(b, at + 4), v2: words::<V2_WORDS>(b, at + 8), v3: words::<V3_WORDS>(b, at + 0x40) };
        }
        assert_eq!(t.rows.len(), PRESET_COUNT);
        t
    }

    /// One call the exe's recording stubs saw (or the port's platform was asked for), as the fields the call carries. The
    /// words that are the exe's own pointers (a buffer's address, the object's address in a check) are left out.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Ev {
        Set { this: u32, guid: [u8; 16], prop: u32, data: Vec<u8> },
        Get { this: u32, guid: [u8; 16], prop: u32, len: u32 },
        HrOk { hr: i32 },
        QuerySupport { guid: [u8; 16], prop: u32 },
        CreateBuffer { this: u32, desc: Vec<u8> },
        QueryInterface { this: u32, iid: [u8; 16] },
        Teardown,
    }

    /// The layout of each stub's recorded arguments, from the header's `# stub:` lines: `None` for a word, `Some(n)` for a word
    /// and the `n` bytes behind it.
    fn stub_layout(v: &Vectors) -> Vec<(String, Vec<Option<usize>>)> {
        let mut out = Vec::new();
        for (k, line) in &v.header {
            if k != "stub" {
                continue;
            }
            let mut it = line.split_whitespace();
            let _index = it.next();
            let name = it.next().expect("stub name").to_string();
            let args = it.find_map(|t| t.strip_prefix("args=")).expect("stub args");
            let layout = args
                .split(',')
                .map(|a| {
                    let kind = a.rsplit(':').next().expect("arg kind");
                    if kind == "word" {
                        None
                    } else {
                        Some(kind.parse::<usize>().expect("arg byte count"))
                    }
                })
                .collect();
            out.push((name, layout));
        }
        out
    }

    /// The recorded calls of the `calls` capture as events.
    pub fn decode_calls(v: &Vectors, blob: &[u8]) -> Vec<Ev> {
        let layout = stub_layout(v);
        let n = word(blob, 0) as usize;
        assert!(n <= 4096, "call count {n} of the calls blob");
        let mut at = 4;
        let mut evs = Vec::new();
        for _ in 0..n {
            let (name, args) = &layout[word(blob, at) as usize];
            at += 8;
            let mut a: Vec<(u32, Vec<u8>)> = Vec::new();
            for kind in args {
                let w = word(blob, at);
                at += 4;
                let bytes = match kind {
                    Some(n) => {
                        let b = blob[at..at + n].to_vec();
                        at += n;
                        b
                    }
                    None => Vec::new(),
                };
                a.push((w, bytes));
            }
            evs.push(match name.as_str() {
                "ps_set" => {
                    assert_eq!((a[3].0, a[4].0), (0, 0), "Set has no instance data");
                    Ev::Set { this: a[0].0, guid: guid(&a[1].1, 0), prop: a[2].0, data: a[5].1[..a[6].0 as usize].to_vec() }
                }
                "ps_get" => {
                    assert_eq!((a[3].0, a[4].0), (0, 0), "Get has no instance data");
                    Ev::Get { this: a[0].0, guid: guid(&a[1].1, 0), prop: a[2].0, len: a[6].0 }
                }
                "hr_ok" => Ev::HrOk { hr: a[0].0 as i32 },
                "query_support" => Ev::QuerySupport { guid: guid(&a[1].1, 0), prop: a[2].0 },
                "create_buffer" => {
                    // The format pointer at `+0x10` is the exe's stack address: zeroed on both sides.
                    let mut desc = a[1].1.clone();
                    desc[0x10..0x14].fill(0);
                    Ev::CreateBuffer { this: a[0].0, desc }
                }
                "query_interface" => Ev::QueryInterface { this: a[0].0, iid: guid(&a[1].1, 0) },
                "teardown" => Ev::Teardown,
                other => panic!("no event for stub {other}"),
            });
        }
        assert_eq!(at, blob.len(), "the calls blob is read to its end");
        evs
    }

    /// How a stub answers a call that returns a truth value: the same answer, or one a call from a list.
    pub enum Script {
        Always(bool),
        List(Vec<bool>),
    }

    /// What the `_out` specs of `0x832030` store through the out parameter of a call that then fails.
    pub const SCRIBBLE: u32 = 0x1122_3344;

    /// Which call stores [`SCRIBBLE`]: CreateSoundBuffer, or the QueryInterface for one interface id.
    #[derive(Clone, Copy)]
    pub enum Scribble {
        Create,
        Query([u8; 16]),
    }

    /// The card the port's items are run against: it records every call as an [`Ev`] and answers as the case's stubs did.
    pub struct Recorder {
        pub evs: Vec<Ev>,
        pub hr_script: Script,
        pub hr_calls: usize,
        /// The Get model the poked routine at `0x19FAC00` follows: the `retlen` global, the `pattern` global and the call counter.
        pub get_retlen: u32,
        pub get_pattern: u32,
        pub get_calls: u32,
        /// How many dwords the Get writes on every call but `full_call`: `None` for the whole buffer (the `_stale` specs poke a
        /// Get that writes dword 0 only, `Some(1)`).
        pub get_partial: Option<usize>,
        /// The one call, counted from 1, on which the `_stale` Get writes the whole buffer.
        pub full_call: u32,
        /// The `script` global of the `00832fc0` specs, when the Get answers from it: a counter, then 20 bytes a call (a byte
        /// count and the bytes).
        pub script: Option<Vec<u8>>,
        pub script_calls: usize,
        /// The failing call whose out parameter the `_out` specs' poked code writes [`SCRIBBLE`] to.
        pub scribble: Option<Scribble>,
        /// How `0x831FE0` answers: one answer a call.
        pub q_script: Script,
        pub q_calls: usize,
        /// The one GUID the `_links` spec's QuerySupport refuses; every other query answers as `q_script` says.
        pub q_fail: Option<[u8; 16]>,
        /// Whether Set and Get answer numbered successes (the n-th Set `n`, the n-th Get `0x100 + n`), as the `returns` lists of
        /// the all-true specs do; otherwise they answer 0.
        pub numbered: bool,
        pub set_calls: i32,
        pub get_answers: i32,
        /// The `HRESULT`s CreateSoundBuffer and the three QueryInterface answer, and the handles they return (the object's
        /// `+0x37C`, `+0x380`, `+0x384`, `+0x388` words, which the exe's stubs leave in place).
        pub create_hr: i32,
        pub qi_hr: Vec<i32>,
        pub qi_calls: usize,
        pub handles: [u32; 4],
        /// The format the port built, as bytes.
        pub wfx: Vec<u8>,
    }

    impl Recorder {
        pub fn new(hr_script: Script) -> Self {
            Recorder {
                evs: Vec::new(),
                hr_script,
                hr_calls: 0,
                get_retlen: 0x70,
                get_pattern: 0,
                get_calls: 0,
                get_partial: None,
                full_call: 1,
                script: None,
                script_calls: 0,
                scribble: None,
                q_script: Script::Always(true),
                q_calls: 0,
                q_fail: None,
                numbered: false,
                set_calls: 0,
                get_answers: 0,
                create_hr: 0,
                qi_hr: Vec::new(),
                qi_calls: 0,
                handles: [0; 4],
                wfx: Vec::new(),
            }
        }

        /// Whether the version queries ran.
        pub fn q_calls_made(&self) -> bool {
            self.q_calls > 0
        }

        /// Read the `g` global of the spec (`+0` retlen, `+4` pattern, `+8` call count).
        pub fn with_get_global(mut self, g: &[u8]) -> Self {
            self.get_retlen = word(g, 0);
            self.get_pattern = word(g, 4);
            self.get_calls = word(g, 8);
            self
        }
    }

    impl mercs2_audio::reverb::EaxPlatform for Recorder {
        fn property_set_set(&mut self, this: u32, guid: &[u8; 16], prop: u32, data: &[u8]) -> i32 {
            self.evs.push(Ev::Set { this, guid: *guid, prop, data: data.to_vec() });
            self.set_calls += 1;
            if self.numbered {
                self.set_calls
            } else {
                0
            }
        }

        /// The routine poked at `0x19FAC00`: dword `k` of the buffer is `((calls << 16) + pattern) + k * 0x01010101`, `*retlen` is
        /// the global, and the answer is the stub's ([`numbered`](Self::numbered)). The pattern and a reported length that is not
        /// the number of bytes written are probes of what the exe's code does with the buffer, not a claim about a card. With
        /// [`get_partial`](Self::get_partial) set, only that many dwords are written except on [`full_call`](Self::full_call).
        /// With a [`script`](Self::script), the routine of the `00832fc0` specs instead: the call's entry says which bytes are
        /// written.
        fn property_get(&mut self, this: u32, guid: &[u8; 16], prop: u32, out: &mut [u8]) -> (i32, u32) {
            self.get_calls = self.get_calls.wrapping_add(1);
            if let Some(script) = &self.script {
                let at = 4 + 20 * self.script_calls;
                let n = word(script, at) as usize;
                assert!(n <= out.len(), "script entry {} writes {n} bytes", self.script_calls);
                out[..n].copy_from_slice(&script[at + 4..at + 4 + n]);
                self.script_calls += 1;
            } else {
                let mut x = (self.get_calls << 16).wrapping_add(self.get_pattern);
                let written = match self.get_partial {
                    Some(n) if self.get_calls != self.full_call => n,
                    _ => out.len() / 4,
                };
                let (chunks, _) = out.as_chunks_mut::<4>();
                for chunk in chunks.iter_mut().take(written) {
                    *chunk = x.to_le_bytes();
                    x = x.wrapping_add(0x0101_0101);
                }
            }
            self.evs.push(Ev::Get { this, guid: *guid, prop, len: out.len() as u32 });
            self.get_answers += 1;
            (if self.numbered { 0x100 + self.get_answers } else { 0 }, self.get_retlen)
        }

        fn hresult_ok(&mut self, _obj: &EaxObject, hr: i32) -> bool {
            self.evs.push(Ev::HrOk { hr });
            let answer = match &self.hr_script {
                Script::Always(b) => *b,
                Script::List(l) => l[self.hr_calls],
            };
            self.hr_calls += 1;
            answer
        }

        fn query_support(&mut self, _obj: &EaxObject, guid: &[u8; 16], prop: u32) -> bool {
            self.evs.push(Ev::QuerySupport { guid: *guid, prop });
            let answer = match &self.q_script {
                Script::Always(b) => *b,
                Script::List(l) => l[self.q_calls],
            };
            self.q_calls += 1;
            answer && self.q_fail != Some(*guid)
        }

        fn teardown(&mut self, _obj: &mut EaxObject) {
            self.evs.push(Ev::Teardown);
        }

        /// The exe's stubs store nothing through the out parameter of a call that succeeds (the spec presets the exe's words);
        /// the port's card stores the preset handle there. A failing call stores only what the `_out` specs' code does.
        fn create_sound_buffer(&mut self, direct_sound: u32, desc: &mercs2_audio::reverb::BufferDesc, out: &mut u32) -> i32 {
            self.evs.push(Ev::CreateBuffer { this: direct_sound, desc: desc.to_bytes(0).to_vec() });
            self.wfx = desc.format.to_bytes().to_vec();
            if matches!(self.scribble, Some(Scribble::Create)) {
                *out = SCRIBBLE;
            } else if self.create_hr >= 0 {
                *out = self.handles[0];
            }
            self.create_hr
        }

        fn query_interface(&mut self, this: u32, iid: &[u8; 16], out: &mut u32) -> i32 {
            self.evs.push(Ev::QueryInterface { this, iid: *iid });
            let n = self.qi_calls;
            self.qi_calls += 1;
            if matches!(self.scribble, Some(Scribble::Query(g)) if g == *iid) {
                *out = SCRIBBLE;
            } else if self.qi_hr[n] >= 0 {
                *out = self.handles[1 + n];
            }
            self.qi_hr[n]
        }
    }
}

use mercs2_audio::reverb::{self, EaxObject, EaxPlatform, PresetTable, PRESET_COUNT, PRESET_DEFAULTS};
use support::{decode_calls, load, read_obj, read_table, returned, word, write_obj, Ev, Recorder, Scribble, Script, SCRIBBLE};

/// `0x830840`: select an environment for a listener. The exe's object is the spec's `self`, the table `tbl` and the preset count
/// `count` (`[0x1176408]`); the port's [`select_environment`](mercs2_audio::reverb::EaxObject::select_environment) runs on the
/// object rebuilt from the input bytes and the table rebuilt from `tbl`. The object comes back whole (the bytes the port does
/// not model must be the input's: the exe writes only the modelled fields), and AL is compared.
#[test]
fn fn_00830840_select_environment() {
    let v = load(include_str!("fn_vectors/00830840.vec"), "0x00830840");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut refused, mut same, mut changed, mut zero_flag, mut no_propset, mut v3, mut v2, mut old) = (0, 0, 0, 0, 0, 0, 0, 0);
    for c in ok {
        let (this, env, flag, listener) = (&c.inputs[0], word(&c.inputs[1], 0) as i32, word(&c.inputs[2], 0), word(&c.inputs[3], 0) as usize);
        let count = word(&c.inputs[4], 0) as i32;
        let table = read_table(&c.inputs[5]);
        let mut obj = read_obj(this);
        let before_preset = obj.listeners[listener].preset;
        let ret = obj.select_environment(&table, count, env, flag as u8, listener);
        assert_eq!(ret.map(u8::from), Some(c.outputs[0][0]), "case {} AL", c.index);
        assert!(write_obj(&obj, this) == c.outputs[1], "case {} object", c.index);
        if env < 0 || env >= count {
            refused += 1;
            continue;
        }
        if before_preset == env {
            same += 1;
        } else {
            changed += 1;
            if flag as u8 == 0 {
                zero_flag += 1;
            }
        }
        let version = word(this, 0x204) as i32;
        if word(this, 0x388) == 0 {
            no_propset += 1;
        } else if version >= 3 {
            v3 += 1;
        } else if version == 2 {
            v2 += 1;
        } else {
            old += 1;
        }
    }
    assert!(refused > 0 && same > 0 && changed > 0 && zero_flag > 0 && no_propset > 0 && v3 > 0 && v2 > 0 && old > 0, "branches: {refused} {same} {changed} {zero_flag} {no_propset} {v3} {v2} {old}");
}

/// What the fill tests count over their vectors, to show each branch of the exe function is reached.
#[derive(Default)]
struct Reached {
    cases: usize,
    gets: usize,
    rows_from_card: usize,
    rows_default: usize,
    ret_true: usize,
    ret_false: usize,
    /// Cases whose rows 1 and 25 differ in EAX 2 dword 0 and share a non-zero rest: bytes carried over in the Get buffer.
    carried_v2: usize,
    /// The same for the EAX 3 values, with row 0 left at its defaults (its Get was rejected, its bytes reach the later rows).
    carried_v3: usize,
    /// Cases that left the null GUID at `+0x38C`, `+0x39C` and `+0x3AC`.
    null_guid: [usize; 3],
}

type FillFn = fn(&mut EaxObject, &mut PresetTable, &mut dyn EaxPlatform) -> Option<bool>;

/// Run the port's fill function on one vectors file and compare, case by case, the return, the whole object, the whole table
/// and the calls the card was sent in order. The exe's inputs are the spec's `self` (argument 0) and the Get model global
/// `g` (argument `g_arg`); the card answers `hr` checks from `script`.
fn check_fill(text: &str, function: &str, g_arg: usize, script: impl Fn() -> Script, fill: FillFn) -> Reached {
    check_fill_with(text, function, g_arg, (None, false), script, fill)
}

/// [`check_fill`] for an all-true spec, whose Set and Get answer numbered successes.
fn check_fill_numbered(text: &str, function: &str, g_arg: usize, script: impl Fn() -> Script, fill: FillFn) -> Reached {
    check_fill_with(text, function, g_arg, (None, true), script, fill)
}

/// [`check_fill`] with the `_stale` Get, which writes the whole buffer on call `full_call` and dword 0 on every other call.
fn check_fill_get(text: &str, function: &str, g_arg: usize, full_call: u32, script: impl Fn() -> Script, fill: FillFn) -> Reached {
    check_fill_with(text, function, g_arg, (Some(full_call), false), script, fill)
}

/// Every row of every case is compared: no row is left out for any state of the Get buffer.
fn check_fill_with(text: &str, function: &str, g_arg: usize, card: (Option<u32>, bool), script: impl Fn() -> Script, fill: FillFn) -> Reached {
    // The `_stale` Get's one full call, and whether Set and Get answer numbered successes.
    let (full_call, numbered) = card;
    let v = load(text, function);
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let mut reached = Reached::default();
    for c in ok {
        let this = &c.inputs[0];
        let mut obj = read_obj(this);
        let mut table = PresetTable::exe_image();
        let mut rec = Recorder::new(script()).with_get_global(&c.inputs[g_arg]);
        if let Some(n) = full_call {
            rec.get_partial = Some(1);
            rec.full_call = n;
        }
        // No byte a row copies is left unwritten only when the Get's count starts at call 1.
        assert!(full_call.is_none() || rec.get_calls == 0, "case {}: the Get model starts at its first call", c.index);
        rec.numbered = numbered;
        let ret = fill(&mut obj, &mut table, &mut rec);
        assert_eq!(ret.map(u8::from), Some(c.outputs[0][0]), "case {} AL", c.index);
        assert!(write_obj(&obj, this) == c.outputs[1], "case {} object", c.index);
        assert!(read_table(&c.outputs[2]) == table, "case {} table", c.index);
        let want = decode_calls(&v, &c.outputs[3]);
        assert!(rec.evs == want, "case {} calls: port {} exe {}", c.index, rec.evs.len(), want.len());
        reached.cases += 1;
        let (first, last) = (&table.rows[1], &table.rows[PRESET_COUNT - 1]);
        if first.v2[0] != last.v2[0] && first.v2[1..] == last.v2[1..] && first.v2[1] != 0 {
            reached.carried_v2 += 1;
        }
        if table.rows[0].v3 == PRESET_DEFAULTS[0] && first.v3[0] != last.v3[0] && first.v3[1..] == last.v3[1..] && first.v3 != PRESET_DEFAULTS[1] {
            reached.carried_v3 += 1;
        }
        // The rows' Gets (property 1), not the lookups'.
        reached.gets += rec.evs.iter().filter(|e| matches!(e, Ev::Get { prop: 1, .. })).count();
        for (n, g) in [obj.guid_38c, obj.guid_39c, obj.guid_3ac].iter().enumerate() {
            reached.null_guid[n] += usize::from(*g == reverb::GUID_NULL);
        }
        for (row, defaults) in table.rows.iter().zip(PRESET_DEFAULTS.iter()) {
            if row.v3 == *defaults {
                reached.rows_default += 1;
            } else {
                reached.rows_from_card += 1;
            }
        }
        if ret == Some(true) {
            reached.ret_true += 1;
        } else {
            reached.ret_false += 1;
        }
    }
    reached
}

/// `0x832470`: fill the EAX 2 preset table. The exe's stubs and poked Get are those of `0x8325A0`; the Get's `0x38`-byte answer
/// is copied into each row's `+8` values whatever the checks say, from one buffer that lives across the rows. Three vectors
/// files: every check true and every check false (the table is filled the same; the return, the last check's result, differs),
/// and `_stale`, where the Get writes all 14 dwords on its first call and dword 0 only afterwards, so rows 1..25 keep the first
/// call's dwords 1..13. No vector leaves a byte of the buffer unwritten: the exe copies uninitialised stack then. The port's
/// [`fill_presets_v2`](mercs2_audio::reverb::EaxObject::fill_presets_v2) is compared on the return, the whole object, the whole
/// table and every call in order.
#[test]
fn fn_00832470_fill_presets_v2() {
    let all = check_fill_numbered(include_str!("fn_vectors/00832470.vec"), "0x00832470", 3, || Script::Always(true), |o, t, p| o.fill_presets_v2(t, p));
    let fail = check_fill(include_str!("fn_vectors/00832470_fail.vec"), "0x00832470", 3, || Script::Always(false), |o, t, p| o.fill_presets_v2(t, p));
    let stale = check_fill_get(include_str!("fn_vectors/00832470_stale.vec"), "0x00832470", 3, 1, || Script::Always(true), |o, t, p| o.fill_presets_v2(t, p));
    assert!(all.gets == all.cases * PRESET_COUNT && all.ret_true == all.cases, "all-true");
    assert!(fail.gets == fail.cases * PRESET_COUNT && fail.ret_false == fail.cases, "all-false");
    assert!(stale.cases > 0 && stale.carried_v2 == stale.cases, "stale: {} of {}", stale.carried_v2, stale.cases);
}

/// `0x832A80`: fill the EAX 5 preset table, the exe's own lookup `0x832FC0` running for the keys `0xB6A790` and `0xB6A760`.
/// Six vectors files: every check true, every check false, the scripted mix, `_stale`, and `_null1` / `_null2`, where the
/// checks refuse every slot of the first or the second lookup. A null first GUID skips the table, a null second GUID skips its
/// two Sets; the return is true on every path. The port's
/// [`fill_presets_v5`](mercs2_audio::reverb::EaxObject::fill_presets_v5) is compared on the return, the whole object, the whole
/// table and every call in order (the lookups' own calls, the `0x28`-byte block in the last Set).
#[test]
fn fn_00832a80_fill_presets_v5() {
    let f: FillFn = |o, t, p| o.fill_presets_v5(t, p);
    let all = check_fill_numbered(include_str!("fn_vectors/00832a80.vec"), "0x00832a80", 3, || Script::Always(true), f);
    let fail = check_fill(include_str!("fn_vectors/00832a80_fail.vec"), "0x00832a80", 3, || Script::Always(false), f);
    let mixed = check_fill(include_str!("fn_vectors/00832a80_mix.vec"), "0x00832a80", 3, mix, f);
    // Call 3 is row 0's Get (the first lookup makes two) and answer 4 its check.
    let stale = check_fill_get(include_str!("fn_vectors/00832a80_stale.vec"), "0x00832a80", 3, 3, || reject_one(4), f);
    let null1 = check_fill(include_str!("fn_vectors/00832a80_null1.vec"), "0x00832a80", 3, || answers(&[(4, false), (4, true)]), f);
    let null2 = check_fill(include_str!("fn_vectors/00832a80_null2.vec"), "0x00832a80", 3, || answers(&[(56, true), (3, false)]), f);
    assert!(stale.cases > 0 && stale.carried_v3 == stale.cases, "stale: {} of {}", stale.carried_v3, stale.cases);
    assert!(all.ret_true == all.cases && all.gets > 0 && all.rows_from_card > 0 && all.rows_default > 0 && all.null_guid[0] == 0 && all.null_guid[2] == 0, "all-true");
    // No table is filled: no row takes its defaults.
    assert!(fail.ret_true == fail.cases && fail.gets == 0 && fail.rows_default == 0 && fail.null_guid[0] == fail.cases && fail.null_guid[2] == fail.cases, "all-false");
    assert!(null1.cases > 0 && null1.null_guid[0] == null1.cases && null1.null_guid[2] == 0 && null1.gets == 0, "first lookup null");
    assert!(null2.cases > 0 && null2.null_guid[0] == 0 && null2.null_guid[2] == null2.cases && null2.gets > 0, "second lookup null");
    assert!(mixed.cases > 0, "mixed");
}

/// Answers for `0x831F60`, as runs of one answer.
fn answers(runs: &[(usize, bool)]) -> Script {
    Script::List(runs.iter().flat_map(|&(n, b)| std::iter::repeat_n(b, n)).collect())
}

/// One vectors file of `0x832030` and how the card answers in it.
struct SetupRun {
    text: &'static str,
    /// The `g` global's argument index (the Get model), when the spec has one.
    g_arg: Option<usize>,
    hr: Script,
    support: Script,
    create_hr: i32,
    qi_hr: [i32; 3],
    /// The spec captures the preset table (`mem:0xCF1330`) before the format bytes.
    with_table: bool,
    /// Set and Get answer numbered successes (`00832030.yaml`).
    numbered: bool,
    /// The argument index of the `_links` spec's `fail` global: the address of the GUID QuerySupport refuses.
    fail_arg: Option<usize>,
    /// The failing call whose out parameter the exe's side writes (the `_out` specs).
    scribble: Option<Scribble>,
}

/// The GUIDs `0x832030` asks about, by their address in the exe, in the order it asks.
const ASKED: [(u32, [u8; 16]); 16] = [
    (0xB6A840, reverb::GUID_B6A840),
    (0xB6A830, reverb::GUID_B6A830),
    (0xB6A820, reverb::GUID_B6A820),
    (0xB6A810, reverb::GUID_B6A810),
    (0xB6A7F0, reverb::GUID_B6A7F0),
    (0xB6A7E0, reverb::GUID_B6A7E0),
    (0xB6A7D0, reverb::GUID_B6A7D0),
    (0xB6A7C0, reverb::GUID_B6A7C0),
    (0xB6A7B0, reverb::GUID_B6A7B0),
    (0xB6A7A0, reverb::GUID_B6A7A0),
    (0xB6A750, reverb::GUID_B6A750),
    (0xB6A740, reverb::GUID_B6A740),
    (0xB6A730, reverb::GUID_B6A730),
    (0xB6A720, reverb::GUID_B6A720),
    (0xB6A710, reverb::GUID_B6A710),
    (0xB6A700, reverb::GUID_B6A700),
];

/// What a run of `check_setup` saw: the versions the cases ended with (-1 when a case never reached the queries) and the
/// returns.
#[derive(Default)]
struct SetupReached {
    versions: Vec<i32>,
    ret_true: usize,
    ret_false: usize,
    teardowns: usize,
    fills: usize,
}

/// Run the port's [`setup`](mercs2_audio::reverb::EaxObject::setup) on one vectors file and compare, case by case, the return,
/// the whole object, the table, the format bytes the exe built and every call in order.
fn check_setup(r: SetupRun) -> SetupReached {
    let v = load(r.text, "0x00832030");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let mut seen = SetupReached::default();
    for c in ok {
        let this = &c.inputs[0];
        let mut obj = read_obj(this);
        let mut table = PresetTable::exe_image();
        let script = |s: &Script| match s {
            Script::Always(b) => Script::Always(*b),
            Script::List(l) => Script::List(l.clone()),
        };
        let mut rec = Recorder::new(script(&r.hr));
        if let Some(g) = r.g_arg {
            rec = rec.with_get_global(&c.inputs[g]);
        }
        rec.scribble = r.scribble;
        rec.q_script = script(&r.support);
        rec.create_hr = r.create_hr;
        rec.qi_hr = r.qi_hr.to_vec();
        rec.handles = [word(this, 0x37C), word(this, 0x380), word(this, 0x384), word(this, 0x388)];
        rec.numbered = r.numbered;
        rec.q_fail = r.fail_arg.map(|a| {
            let at = word(&c.inputs[a], 0);
            ASKED.iter().find(|(va, _)| *va == at).expect("a GUID 0x832030 asks about").1
        });
        // The exe's words hold the handles from the start because its stubs write no out parameter. The port's object starts
        // without the ones whose call succeeds, so that only the port's own store can put them there.
        if obj.direct_sound != 0 && obj.b201 != 0 && r.create_hr >= 0 {
            obj.primary_buffer = 0;
            if r.qi_hr[0] >= 0 {
                obj.buffer_380 = 0;
                if r.qi_hr[1] >= 0 {
                    obj.buffer_384 = 0;
                    if r.qi_hr[2] >= 0 {
                        obj.property_set = 0;
                    }
                }
            }
        }
        let ret = obj.setup(&mut table, &mut rec);
        let (wfx_out, calls_out) = if r.with_table { (3, 4) } else { (2, 3) };
        assert_eq!(ret.map(u8::from), Some(c.outputs[0][0]), "case {} AL", c.index);
        assert!(write_obj(&obj, this) == c.outputs[1], "case {} object", c.index);
        if r.scribble.is_some() {
            let held = [obj.primary_buffer, obj.buffer_380, obj.buffer_384, obj.property_set];
            assert_eq!(held.iter().filter(|&&h| h == SCRIBBLE).count(), 1, "case {}: what the failed call wrote stays", c.index);
        }
        if r.with_table {
            assert!(read_table(&c.outputs[2]) == table, "case {} table", c.index);
        }
        let want_wfx = if rec.wfx.is_empty() { vec![0u8; 18] } else { rec.wfx.clone() };
        assert!(c.outputs[wfx_out] == want_wfx, "case {} format bytes", c.index);
        let want = decode_calls(&v, &c.outputs[calls_out]);
        assert!(rec.evs == want, "case {} calls: port {} exe {}", c.index, rec.evs.len(), want.len());
        seen.versions.push(if rec.q_calls_made() { obj.version } else { -99 });
        if ret == Some(true) {
            seen.ret_true += 1;
        } else {
            seen.ret_false += 1;
        }
        seen.teardowns += rec.evs.iter().filter(|e| matches!(e, Ev::Teardown)).count();
        seen.fills += rec.evs.iter().filter(|e| matches!(e, Ev::Get { .. })).count();
    }
    seen
}

/// `0x832030`: make the sound buffer and find the card's EAX version. The exe's object is the spec's `self` with the exe pointers
/// of its COM objects preset in `+0x370`, `+0x37C`, `+0x380`, `+0x384` and `+0x388` (the stubs do not write the out parameters, so
/// the port's platform stores those words back); CreateSoundBuffer, QueryInterface, `0x831FE0`, `0x831F60` and the teardown
/// `0x832E10` are recording stubs, the fill functions and their lookup `0x832FC0` the exe's own code. Fourteen vectors files:
/// EAX 5 (all cases of the sample-rate chain, `ds` null, `+0x201` zero, the teardown path), the version found as 4, 3, 2 and
/// none, EAX 5 refused by the property 8 check, CreateSoundBuffer and each QueryInterface failing, and the same four failures
/// with the out parameter written first (`_out`). The port's
/// [`setup`](mercs2_audio::reverb::EaxObject::setup) is compared on the return, the whole object, the table, the format bytes the
/// exe built (copied out by the poked CreateSoundBuffer routine) and every call in order (CreateSoundBuffer with its description,
/// QueryInterface with its interface id, each support query with its GUID and property, the Set of property 8, the fill's calls).
#[test]
fn fn_00832030_setup() {
    let t = Script::Always(true);
    let list = |l: &[u8]| Script::List(l.iter().map(|&b| b != 0).collect());
    let full = |text: &'static str, support: Script, hr: Script| SetupRun {
        text,
        g_arg: Some(9),
        hr,
        support,
        create_hr: 0,
        qi_hr: [0, 0, 0],
        with_table: true,
        numbered: false,
        fail_arg: None,
        scribble: None,
    };
    let v5 = check_setup(SetupRun { numbered: true, ..full(include_str!("fn_vectors/00832030.vec"), t, Script::Always(true)) });
    let v5fail = check_setup(full(include_str!("fn_vectors/00832030_v5fail.vec"), Script::Always(true), Script::Always(false)));
    let v4 = check_setup(full(include_str!("fn_vectors/00832030_v4.vec"), list(&[1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0]), Script::Always(true)));
    let v3 = check_setup(full(include_str!("fn_vectors/00832030_v3.vec"), list(&[1, 1, 1, 1, 0, 0]), Script::Always(true)));
    let v2 = check_setup(full(include_str!("fn_vectors/00832030_v2.vec"), list(&[1, 1, 0, 0, 0]), Script::Always(true)));
    let none = check_setup(full(include_str!("fn_vectors/00832030_none.vec"), list(&[1, 0, 0, 0, 0]), Script::Always(true)));
    let short = |text: &'static str, create_hr: i32, qi_hr: [i32; 3]| SetupRun {
        text,
        g_arg: None,
        hr: Script::Always(true),
        support: Script::Always(true),
        create_hr,
        qi_hr,
        with_table: false,
        numbered: false,
        fail_arg: None,
        scribble: None,
    };
    let cfail = check_setup(short(include_str!("fn_vectors/00832030_cfail.vec"), -1, [0, 0, 0]));
    let qi1 = check_setup(short(include_str!("fn_vectors/00832030_qi1.vec"), 0, [-1, 0, 0]));
    let qi2 = check_setup(short(include_str!("fn_vectors/00832030_qi2.vec"), 0, [0, -1, 0]));
    let qi3 = check_setup(short(include_str!("fn_vectors/00832030_qi3.vec"), 0, [0, 0, -1]));
    let out = |text: &'static str, create_hr: i32, qi_hr: [i32; 3], s: Scribble| check_setup(SetupRun { scribble: Some(s), ..short(text, create_hr, qi_hr) });
    let cfail_out = out(include_str!("fn_vectors/00832030_cfail_out.vec"), -1, [0, 0, 0], Scribble::Create);
    let qi1_out = out(include_str!("fn_vectors/00832030_qi1_out.vec"), 0, [-1, 0, 0], Scribble::Query(reverb::IID_B70308));
    let qi2_out = out(include_str!("fn_vectors/00832030_qi2_out.vec"), 0, [0, -1, 0], Scribble::Query(reverb::IID_B702F8));
    let qi3_out = out(include_str!("fn_vectors/00832030_qi3_out.vec"), 0, [0, 0, -1], Scribble::Query(reverb::IID_B702E8));
    assert!(v5.versions.iter().filter(|&&x| x == 5).count() > 0 && v5.versions.contains(&-99) && v5.teardowns > 0 && v5.fills > 0, "version 5 run");
    assert!(v5fail.versions.iter().all(|&x| x == 4) && v5fail.ret_false > 0 && v5fail.teardowns > 0, "version 5 refused: 4, false");
    assert!(v4.versions.iter().all(|&x| x == 4) && v4.ret_true > 0, "version 4");
    assert!(v3.versions.iter().all(|&x| x == 3) && v3.fills > 0, "version 3");
    assert!(v2.versions.iter().all(|&x| x == 2) && v2.fills > 0, "version 2");
    assert!(none.versions.iter().all(|&x| x == -1) && none.teardowns == none.versions.len() && none.ret_false == none.versions.len(), "no version");
    for s in [&cfail, &qi1, &qi2, &qi3, &cfail_out, &qi1_out, &qi2_out, &qi3_out] {
        assert!(s.ret_false == s.versions.len() && s.versions.iter().all(|&x| x == -99), "a failed call returns false before the queries");
    }
}

/// `0x832030` with one support query refused a case, the exe's own `0x831FE0` asking a poked QuerySupport: every link of the
/// four version chains is refused once, so the queries each chain still makes (compared call by call) show where it stops. A
/// refusal in the EAX 2, 3 or 4 chain leaves version 5; one in the EAX 5 chain leaves 4. `+0x215` is 0 (teardown, no fill).
#[test]
fn fn_00832030_links_setup() {
    let seen = check_setup(SetupRun {
        text: include_str!("fn_vectors/00832030_links.vec"),
        g_arg: None,
        hr: Script::Always(true),
        support: Script::Always(true),
        create_hr: 0,
        qi_hr: [0, 0, 0],
        with_table: true,
        numbered: false,
        fail_arg: Some(9),
        scribble: None,
    });
    let mut want = vec![5; 10];
    want.extend([4; 6]);
    assert_eq!(seen.versions, want);
    assert!(seen.ret_true == 16 && seen.teardowns == 16 && seen.fills == 0, "teardown on every case");
}

/// The 64 answers `008325a0_mix.yaml` scripts for `0x831F60`, one a call.
const MIX: [u8; 64] = [
    1, 1, 1, 0, 1, 1, 0, 0, 1, 1, 1, 1, 0, 1, 1, 0, 1, 0, 1, 1, 1, 1, 1, 0, 0, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 1, 0, 0, 1, 1, 1, 0, 1, 1, 1, 1, 0, 1, 1, 0, 1, 1, 1, 1, 0, 1,
    1, 1, 0, 1, 1, 1, 1, 0,
];

fn mix() -> Script {
    Script::List(MIX.iter().map(|&b| b != 0).collect())
}

/// `0x8325A0`: fill the EAX 3 preset table. The exe's object is the spec's `self` (property set `+0x388`, preset `+0x74`), the
/// table the image's at `0xCF1330`, the Get the code poked at `0x19FAC00` that answers a `0x70`-byte pattern with the `g`
/// global's retlen, Set and the `0x831F60` check recording stubs. Four vectors files: every check true (`008325a0`), every
/// check false (`_fail`: no Get, the rows keep their defaults), a scripted mix (`_mix`) and `_stale` (the Get writes all 28
/// dwords once and dword 0 afterwards, and row 0's Get is rejected: rows 1..25 keep the rejected call's dwords 1..27, since the
/// buffer lives across the rows). The port's
/// [`fill_presets_v3`](mercs2_audio::reverb::EaxObject::fill_presets_v3) runs on the object rebuilt from the input bytes; the
/// return, the whole object, the whole table and every call (Set with its data, Get with its length, the check with its
/// `HRESULT`), in order, are compared.
#[test]
fn fn_008325a0_fill_presets_v3() {
    let all = check_fill_numbered(include_str!("fn_vectors/008325a0.vec"), "0x008325a0", 3, || Script::Always(true), |o, t, p| o.fill_presets_v3(t, p));
    let fail = check_fill(include_str!("fn_vectors/008325a0_fail.vec"), "0x008325a0", 3, || Script::Always(false), |o, t, p| o.fill_presets_v3(t, p));
    let mixed = check_fill(include_str!("fn_vectors/008325a0_mix.vec"), "0x008325a0", 3, mix, |o, t, p| o.fill_presets_v3(t, p));
    let stale = check_fill_get(include_str!("fn_vectors/008325a0_stale.vec"), "0x008325a0", 3, 1, || reject_one(1), |o, t, p| o.fill_presets_v3(t, p));
    assert!(stale.cases > 0 && stale.carried_v3 == stale.cases, "stale: {} of {}", stale.carried_v3, stale.cases);
    assert!(all.gets > 0 && all.rows_from_card > 0 && all.rows_default > 0, "all-true: {} {} {}", all.gets, all.rows_from_card, all.rows_default);
    assert!(fail.gets == 0 && fail.rows_from_card == 0 && fail.ret_false == fail.cases, "all-false");
    assert!(mixed.gets > 0 && mixed.rows_from_card > 0 && mixed.rows_default > 0 && mixed.ret_true > 0, "mixed");
}

/// The answers of the `_stale` specs of the EAX 3 to 5 fills: 64 of them, all true but answer `at` (row 0's Get check).
fn reject_one(at: usize) -> Script {
    Script::List((0..64).map(|k| k != at).collect())
}

/// `0x832710`: fill the EAX 4 preset table. The exe's object is the spec's `self`; the GUID lookup `0x832FC0` and the compare
/// `0x830510` are the exe's own. Five vectors files: every check true, every check false (the final Set's check fails: the
/// function returns before the lookup), the scripted mix, `_stale` (as for `0x8325A0`) and `_null`, where the checks refuse
/// both free slots of the lookup. The port's
/// [`fill_presets_v4`](mercs2_audio::reverb::EaxObject::fill_presets_v4) is compared on the return, the whole object (the effect
/// GUIDs at `+0x3BC..`, `+0x38C` and `+0x39C` included), the whole table and every call in order (the first Set to `0xB6A7F0`,
/// the rows, the lookup's calls, the two Sets to the looked-up GUID, `0x14` bytes in the second).
#[test]
fn fn_00832710_fill_presets_v4() {
    let f: FillFn = |o, t, p| o.fill_presets_v4(t, p);
    let all = check_fill_numbered(include_str!("fn_vectors/00832710.vec"), "0x00832710", 3, || Script::Always(true), f);
    let fail = check_fill(include_str!("fn_vectors/00832710_fail.vec"), "0x00832710", 3, || Script::Always(false), f);
    let mixed = check_fill(include_str!("fn_vectors/00832710_mix.vec"), "0x00832710", 3, mix, f);
    let stale = check_fill_get(include_str!("fn_vectors/00832710_stale.vec"), "0x00832710", 3, 1, || reject_one(2), f);
    let null = check_fill(include_str!("fn_vectors/00832710_null.vec"), "0x00832710", 3, || answers(&[(54, true), (2, false)]), f);
    assert!(stale.cases > 0 && stale.carried_v3 == stale.cases, "stale: {} of {}", stale.carried_v3, stale.cases);
    assert!(all.ret_true == all.cases && all.gets > 0 && all.rows_from_card > 0 && all.null_guid[1] == 0, "all-true");
    assert!(fail.ret_false == fail.cases && fail.gets == 0, "all-false");
    assert!(null.cases > 0 && null.ret_true == null.cases && null.null_guid[1] == null.cases, "lookup null");
    assert!(mixed.cases > 0, "mixed");
}

/// `0x832FC0`: the effect GUID lookup. The exe's object is the spec's `self` (the slots at `+0x3BC..`, the property set), the
/// key the case's `key`, the Get the poked routine that answers from the `script` global, Set and `0x831F60` recording stubs.
/// Three vectors files: every check true, every check false, and `_mix`, where each of the three checks fails on one slot. The
/// port's [`effect_guid`](mercs2_audio::reverb::EaxObject::effect_guid) is compared on the whole object, the GUID it returns
/// and every call in order.
#[test]
fn fn_00832fc0_effect_guid() {
    let run = |text: &str, hr: fn() -> Script| {
        let v = load(text, "0x00832fc0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (v.cases.len(), 0));
        // Cases that: returned a GUID, returned the null GUID, made a Set.
        let mut seen = [0usize; 3];
        for c in ok {
            let this = &c.inputs[0];
            let mut obj = read_obj(this);
            let key = support::guid(&c.inputs[2], 0);
            let mut rec = Recorder::new(hr());
            rec.numbered = true;
            rec.script = Some(c.inputs[5].clone());
            let got = obj.effect_guid(&key, &mut rec);
            assert_eq!(got[..], c.outputs[1][..], "case {} GUID", c.index);
            assert!(write_obj(&obj, this) == c.outputs[0], "case {} object", c.index);
            let want = decode_calls(&v, &c.outputs[2]);
            assert!(rec.evs == want, "case {} calls: port {} exe {}", c.index, rec.evs.len(), want.len());
            seen[usize::from(got == reverb::GUID_NULL)] += 1;
            seen[2] += usize::from(rec.evs.iter().any(|e| matches!(e, Ev::Set { .. })));
        }
        seen
    };
    let all = run(include_str!("fn_vectors/00832fc0.vec"), || Script::Always(true));
    let fail = run(include_str!("fn_vectors/00832fc0_fail.vec"), || Script::Always(false));
    let mixed = run(include_str!("fn_vectors/00832fc0_mix.vec"), || answers(&[(1, false), (1, true), (1, false), (2, true), (1, false), (3, true)]));
    assert!(all.iter().all(|&n| n > 0), "all-true: {all:?}");
    assert!(fail[0] == 0 && fail[1] > 0 && fail[2] == 0, "all-false: {fail:?}");
    assert!(mixed[0] > 0 && mixed[2] > 0, "mixed: {mixed:?}");
}

/// Where the port leaves a step out it says so: a preset outside the table and a listener past the object's four. The exe
/// writes and reads past both, so no vector stands behind these.
#[test]
fn left_out_steps_answer_none() {
    let mut obj = EaxObject { property_set: 1, version: 3, ..EaxObject::default() };
    let mut table = PresetTable::exe_image();
    let before = obj.clone();
    assert_eq!(obj.select_environment(&table, 30, 1, 0, 4), None);
    assert_eq!(obj, before, "a listener past the four: nothing done");
    assert_eq!(obj.select_environment(&table, 30, 30, 0, 4), Some(false), "the range check comes first");
    obj.current = [7; 28];
    obj.to = [9; 28];
    assert_eq!(obj.select_environment(&table, 30, 27, 0, 0), None);
    assert_eq!((obj.from, obj.to), ([7; 28], [9; 28]));

    let fills: [FillFn; 3] = [|o, t, p| o.fill_presets_v2(t, p), |o, t, p| o.fill_presets_v3(t, p), |o, t, p| o.fill_presets_v4(t, p)];
    for fill in fills {
        let mut rec = Recorder::new(Script::Always(true));
        let mut o = obj.clone();
        assert_eq!(fill(&mut o, &mut table, &mut rec), None);
        assert_eq!((o.current, o.from, o.to), (obj.current, obj.from, obj.to), "the blocks are left as they are");
        // No block goes to the card, and no lookup follows in EAX 4.
        let block_sets = rec.evs.iter().filter(|e| matches!(e, Ev::Set { prop: 1, .. })).count();
        let lookups = rec.evs.iter().filter(|e| matches!(e, Ev::Get { prop: 0x1_0004, .. })).count();
        assert_eq!((block_sets, lookups), (0, 0));
    }
    let mut rec = Recorder::new(Script::Always(true));
    let mut o = obj.clone();
    assert_eq!(o.fill_presets_v5(&mut table, &mut rec), None);
    assert_eq!((o.current, o.from, o.to), (obj.current, obj.from, obj.to));
    assert!(o.guid_3ac != reverb::GUID_NULL, "the second lookup still runs");
}
