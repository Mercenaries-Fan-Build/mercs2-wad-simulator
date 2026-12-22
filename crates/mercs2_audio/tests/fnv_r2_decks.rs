//! Exe functions of the audio crate's infill list `r2_decks` against the exe's own bytes: each test reads the vectors file
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same inputs
//! to the port's item that does the function's work, and compares every captured output bit for bit.

mod support {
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

    /// Whether `bits` is a signalling NaN of an `f32`.
    pub fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// The signalling-NaN allowance: the harness's emulator keeps a signalling NaN's bits through `fld m32`, a processor
    /// quiets it (the load of `0x6E72F0` and the x87 copies run through it). On a row where a float input is a signalling NaN
    /// only, the top mantissa bit of every NaN float output is set on both sides before they are compared; every other row
    /// compares bit for bit.
    pub fn quiet(bits: u32) -> u32 {
        if bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// One call a recording stub received, decoded from a `calls` capture with the header's `# stub:` lines.
    pub struct Call {
        pub stub: String,
        pub args: Vec<u32>,
    }

    /// The `# stub: <index> <name> at=0x<address> args=<name>:word|<bytes>,...` lines of a vectors file.
    pub fn stub_decls(text: &str) -> Vec<(u32, String, Vec<u32>)> {
        let mut out = Vec::new();
        for line in text.lines().filter_map(|l| l.strip_prefix("# stub: ")) {
            let f: Vec<&str> = line.split(' ').collect();
            let args = f[3].strip_prefix("args=").expect("args=").split(',').filter(|a| !a.is_empty());
            let bytes = args.map(|a| match a.split_once(':').expect("name:width").1 {
                "word" => 0,
                n => n.parse().expect("bytes"),
            });
            out.push((f[0].parse().expect("stub index"), f[1].to_string(), bytes.collect()));
        }
        out
    }

    /// Decode a `calls` capture: `u32 count`, then per call `u32 stub index`, `u32 return address`, and per argument of the
    /// stub a `u32 word` and, where the stub declared bytes, that many bytes.
    pub fn decode_calls(decls: &[(u32, String, Vec<u32>)], b: &[u8]) -> Vec<Call> {
        let mut at = 4;
        let mut calls = Vec::new();
        for _ in 0..word(b, 0) {
            let index = word(b, at);
            at += 8;
            let (_, name, args) = decls.iter().find(|d| d.0 == index).expect("a declared stub");
            let mut words = Vec::new();
            for bytes in args {
                words.push(word(b, at));
                at += 4 + *bytes as usize;
            }
            calls.push(Call { stub: name.clone(), args: words });
        }
        assert_eq!(at, b.len(), "the calls capture has bytes after its last call");
        calls
    }
}

use mercs2_audio::decks::{Deck, Decks, MusicCues, MusicMarkers};
use mercs2_audio::select::PalRng;
use mercs2_audio::CueHandle;
use support::{load, returned, word};

/// The exe's `-1` for "no handle" and "no cue".
const NONE: u32 = 0xFFFF_FFFF;

/// `0x82E230`: the pointer to a cue's multi-track body: the static record `0x0198DAEC` when the cue's `+0x05` byte is 0, else the
/// cue plus `0x10`, plus `0x40` when its `+0x04` byte is non-zero. The address the cue buffer had in the exe's run is the word in
/// the captured `holder` buffer, so the returned pointer becomes an offset into the cue that [`body_start`] answers.
#[test]
fn fn_0082e230_body_start() {
    use mercs2_audio::multitrack::body_start;
    let v = load(include_str!("fn_vectors/0082e230.vec"), "0x0082e230");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut none, mut plain, mut extended) = (0, 0, 0);
    for c in ok {
        let cue = &c.inputs[0];
        let (eax, base) = (c.output_u32(0), word(&c.outputs[1], 0));
        match body_start(cue[4], cue[5]) {
            None => {
                assert_eq!(eax, 0x0198_DAEC, "case {} static record", c.index);
                none += 1;
            }
            Some(at) => {
                assert_eq!(eax, base.wrapping_add(at as u32), "case {} offset {at:#X}", c.index);
                if cue[4] == 0 {
                    plain += 1;
                } else {
                    extended += 1;
                }
            }
        }
    }
    assert!(none > 0 && plain > 0 && extended > 0, "{none} none, {plain} plain, {extended} extended");
}

/// `0x82DA60`: make a deck's cue without playing it. The exe calls the cue start `0x82E960` once with the cue (its second word),
/// stores the handle it answers and the cue in the deck, and asks the singleton at `0x19C6170` for a group id exactly when the
/// deck has none. The port's [`Deck::start_cue`] makes the same single start with the cue and stores the handle and the cue;
/// the group id and the init guard come from code the port lacks (`[unported] 0x019C6170`) and are not compared.
#[test]
fn fn_0082da60_start_cue() {
    struct Recorder {
        starts: Vec<u32>,
        answer: u32,
    }
    impl MusicCues for Recorder {
        fn start_held(&mut self, cue: u32) -> Option<CueHandle> {
            self.starts.push(cue);
            Some(CueHandle(self.answer))
        }
        fn release(&mut self, _: CueHandle) {}
        fn is_playing(&self, _: CueHandle) -> bool {
            false
        }
        fn position(&self, _: CueHandle) -> f32 {
            0.0
        }
        fn seek(&mut self, _: CueHandle, _: f32) {}
        fn set_level(&mut self, _: CueHandle, _: f32) {}
        fn set_paused(&mut self, _: CueHandle, _: bool) {}
        fn stop(&mut self, _: CueHandle) {}
    }

    let text = include_str!("fn_vectors/0082da60.vec");
    let v = load(text, "0x0082da60");
    let decls = support::stub_decls(text);
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut with_group, mut without, mut init) = (0, 0, 0);
    for c in ok {
        let deck_in = &c.inputs[0];
        let cue = c.input_u32(1);
        let flag = word(&c.inputs[3], 0);
        let calls = support::decode_calls(&decls, &c.outputs[1]);
        let starts: Vec<&support::Call> = calls.iter().filter(|k| k.stub == "start").collect();
        assert_eq!(starts.len(), 1, "case {}: one cue start", c.index);
        // The handle the exe's start answered is the word the deck holds afterwards.
        let handle = word(&c.outputs[0], 0);

        let mut deck: Deck = Decks::default().decks()[0];
        deck.handle = (word(deck_in, 0) != NONE).then(|| CueHandle(word(deck_in, 0)));
        deck.cue = (word(deck_in, 4) != NONE).then(|| word(deck_in, 4));
        deck.group = word(deck_in, 8);
        let mut rec = Recorder { starts: Vec::new(), answer: handle };
        deck.start_cue(cue, &mut rec);

        assert_eq!(rec.starts, [starts[0].args[1]], "case {}: the cue the start gets", c.index);
        assert_eq!(deck.handle.map_or(NONE, |h| h.0), handle, "case {}: handle", c.index);
        assert_eq!(deck.cue.unwrap_or(NONE), word(&c.outputs[0], 4), "case {}: cue", c.index);
        assert_eq!(&c.outputs[0][12..], &deck_in[12..], "case {}: the state word is not written", c.index);
        let asked = calls.iter().filter(|k| k.stub == "group").count();
        assert_eq!(asked, usize::from(word(deck_in, 8) == 0), "case {}: the group id is asked for exactly when the deck has none", c.index);
        if word(deck_in, 8) == 0 {
            without += 1;
            assert_eq!(word(&c.outputs[0], 8), 0x77, "case {}: the group id the singleton answered", c.index);
            let ran_init = calls.iter().any(|k| k.stub == "init_a");
            assert_eq!(ran_init, flag & 1 == 0, "case {}: the init runs when the guard is clear", c.index);
            init += usize::from(ran_init);
        } else {
            with_group += 1;
            assert_eq!(word(&c.outputs[0], 8), word(deck_in, 8), "case {}: a deck with a group id keeps it", c.index);
            assert_eq!(deck.group, word(deck_in, 8));
        }
    }
    assert!(with_group > 0 && without > 0 && init > 0, "{with_group} with a group, {without} without, {init} with the init");
}

/// `0x82D970`: the plan of a transition. The exe's marker-table readers `0x82DF90` and `0x82E140` and the instance walk
/// `0x82EAC0` run as they are, on the table and the instance the spec builds; the port's [`Decks::transition_plan`] gets the same
/// table through [`MusicMarkers::parse`], the same position through [`MusicCues::position`] and the same generator state, and
/// every captured word is compared: the exit, the entry and the generator state after. The two fade values (`0x82DE20`, stubbed to
/// answer no record) are not in the port; they are only checked to be equal to each other.
#[test]
fn fn_0082d970_transition_plan() {
    struct Position {
        handle: u32,
        position: f32,
    }
    impl MusicCues for Position {
        fn start_held(&mut self, _: u32) -> Option<CueHandle> {
            None
        }
        fn release(&mut self, _: CueHandle) {}
        fn is_playing(&self, _: CueHandle) -> bool {
            false
        }
        fn position(&self, h: CueHandle) -> f32 {
            if h.0 == self.handle {
                self.position
            } else {
                0.0
            }
        }
        fn seek(&mut self, _: CueHandle, _: f32) {}
        fn set_level(&mut self, _: CueHandle, _: f32) {}
        fn set_paused(&mut self, _: CueHandle, _: bool) {}
        fn stop(&mut self, _: CueHandle) {}
    }
    // The float slots of the table the spec builds (`tests/fn_vectors/0082d970.yaml`): the entry and exit times of its three records.
    const TIMES: [usize; 36] = {
        let mut t = [0usize; 36];
        let mut i = 0;
        while i < 3 {
            let b = 0x40 + 0x80 * i;
            let offs = [0x1C, 0x28, 0x38, 0x44, 0x50, 0x5C];
            let mut k = 0;
            while k < 6 {
                t[i * 6 + k] = b + offs[k];
                k += 1;
            }
            i += 1;
        }
        t
    };

    let text = include_str!("fn_vectors/0082d970.vec");
    let v = load(text, "0x0082d970");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut at_once, mut spanned, mut unspanned, mut drawn, mut no_entry, mut found, mut missing, mut snan_rows) = (0, 0, 0, 0, 0, 0, 0, 0);
    for c in ok {
        let deck_in = &c.inputs[0];
        let cue = c.input_u32(2);
        let flag = c.input_u32(3) & 0xFF != 0;
        let (tbl, pb) = (&c.inputs[8], &c.inputs[14]);
        let instance = word(&c.inputs[12], 0x14C);
        let position = f32::from_bits(word(pb, 8));

        let markers = MusicMarkers::parse(tbl).expect("the spec's table parses");
        let deck_handle = word(deck_in, 0);
        let mut deck: Deck = Decks::default().decks()[0];
        deck.handle = (deck_handle != NONE).then_some(CueHandle(deck_handle));
        deck.cue = Some(word(deck_in, 4));
        let mut rng = PalRng::new(word(&c.inputs[17], 0));
        let plan = Decks::transition_plan(&markers, &deck, cue, flag, &Position { handle: instance, position }, &mut rng);

        let snan = support::is_snan(word(pb, 8)) || TIMES.iter().any(|t| support::is_snan(word(tbl, *t)));
        let fix = |bits: u32| if snan { support::quiet(bits) } else { bits };
        snan_rows += usize::from(snan);
        assert_eq!(fix(plan.exit.to_bits()), fix(c.output_u32(2)), "case {} exit", c.index);
        assert_eq!(fix(plan.entry.to_bits()), fix(c.output_u32(3)), "case {} entry", c.index);
        assert_eq!(rng.state, c.output_u32(4), "case {} generator state", c.index);
        assert_eq!(c.output_u32(0), c.output_u32(1), "case {}: both fade values are the one constant", c.index);

        let seen = deck_handle == instance;
        if seen {
            found += 1;
        } else {
            missing += 1;
            assert_eq!(plan.position.to_bits(), 0.0f32.to_bits(), "case {}: no instance, position 0", c.index);
        }
        if flag {
            at_once += 1;
        } else if c.output_u32(2) != plan.position.to_bits() {
            spanned += 1;
        } else {
            unspanned += 1;
        }
        if word(tbl, 4) > 0 {
            if c.output_u32(4) != word(&c.inputs[17], 0) {
                drawn += 1;
            } else {
                no_entry += 1;
            }
        }
    }
    assert!(at_once > 0 && spanned > 0 && unspanned > 0 && drawn > 0 && no_entry > 0 && found > 0 && missing > 0, "{at_once} at once, {spanned} spans, {unspanned} no span, {drawn} drawn, {no_entry} no entry, {found} found, {missing} missing");
    assert!(snan_rows < v.cases.len(), "every row was a signalling-NaN row");
}
