//! `fn-vectors` of the exe's own bytes for the job `r5_suspect`: the `Suspect` rows.

use mercs2_ai::stimulus::{accuse, run_down_suspects, Deed, Record, SuspectRows};

mod support {
    use mercs2_formats::fn_vectors::{Case, Vectors};

    pub const EMPTY: u32 = u32::MAX;

    pub fn load(name: &str, function: u32) -> Vectors {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fn_vectors").join(name);
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let v = Vectors::parse(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(v.header("function"), Some(format!("0x{function:08x}").as_str()), "{name}: function");
        assert_eq!(v.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"), "{name}: image");
        for c in &v.cases {
            assert_eq!(c.end, mercs2_formats::fn_vectors::End::Returned, "{name} case {}: {}", c.index, c.detail);
        }
        v
    }

    pub fn words(b: &[u8]) -> Vec<u32> {
        b.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect()
    }

    /// The index of the argument `name` in the header's `args:` line.
    pub fn arg(v: &Vectors, name: &str) -> usize {
        let line = v.header("args").expect("an args line");
        line.split(',').position(|a| a.split(':').next() == Some(name)).unwrap_or_else(|| panic!("no argument {name}"))
    }

    /// The index of the capture `name` in the header's `captures:` line.
    pub fn capture(v: &Vectors, name: &str) -> usize {
        let line = v.header("captures").expect("a captures line");
        // `mem:<address>:<size>` holds no comma, so the list splits on them
        line.split(',').position(|a| a == name).unwrap_or_else(|| panic!("no capture {name}"))
    }

    pub fn input_words(v: &Vectors, c: &Case, name: &str) -> Vec<u32> {
        words(&c.inputs[arg(v, name)])
    }

    pub fn output_words(v: &Vectors, c: &Case, name: &str) -> Vec<u32> {
        words(&c.outputs[capture(v, name)])
    }

    pub fn row_of(w: &[u32]) -> [f32; 8] {
        std::array::from_fn(|i| f32::from_bits(w[i]))
    }
}

use support::*;

/// The specs' table of 8 slots, standing for the engine's component map: a key's home is `key mod 8` (the multiplier
/// 0x9E3779B9 ends in binary 001), and a removal places the run after it again.
#[derive(Clone)]
struct Table {
    keys: Vec<u32>,
    rows: Vec<[f32; 8]>,
}

impl Table {
    fn home(&self, key: u32) -> usize {
        (key.wrapping_mul(0x9E37_79B9) % self.keys.len() as u32) as usize
    }

    fn stop(&self, key: u32) -> Option<usize> {
        let n = self.keys.len();
        if n == 0 {
            return None;
        }
        let h = self.home(key);
        (h..n).chain(0..h).find(|&s| self.keys[s] == key || self.keys[s] == EMPTY)
    }
}

impl SuspectRows for Table {
    fn slots(&self) -> usize {
        self.keys.len()
    }

    fn slot(&self, i: usize) -> Option<(u32, [f32; 8])> {
        (self.keys[i] != EMPTY).then(|| (self.keys[i], self.rows[i]))
    }

    fn find(&self, guid: u32) -> Option<[f32; 8]> {
        self.stop(guid).filter(|&s| self.keys[s] != EMPTY).map(|s| self.rows[s])
    }

    fn put(&mut self, guid: u32, row: [f32; 8]) {
        let s = self.stop(guid).expect("a slot");
        self.keys[s] = guid;
        self.rows[s] = row;
    }

    fn remove(&mut self, guid: u32) {
        let s = self.stop(guid).filter(|&s| self.keys[s] == guid).expect("a held guid");
        let n = self.keys.len();
        self.keys[s] = EMPTY;
        let mut j = (s + 1) % n;
        while self.keys[j] != EMPTY {
            let (k, r) = (self.keys[j], self.rows[j]);
            self.keys[j] = EMPTY;
            self.put(k, r);
            j = (j + 1) % n;
        }
    }
}

#[test]
fn fn_00588c20_set_life() {
    let v = load("00588c20.vec", 0x0058_8C20);
    for c in &v.cases {
        let before = words(&c.inputs[arg(&v, "rec")]);
        let range = c.input_f32(arg(&v, "range"));
        let mut r = Record { kind: before[0x50 / 4], life: f32::from_bits(before[0x64 / 4]), ..Record::default() };
        r.set_life(range);
        let mut want = before;
        want[0x50 / 4] = r.kind;
        want[0x64 / 4] = r.life.to_bits();
        assert_eq!(output_words(&v, c, "this"), want, "case {}: range {range}", c.index);
    }
}

#[test]
fn fn_00589470_run_down() {
    let v = load("00589470.vec", 0x0058_9470);
    for c in &v.cases {
        let dt= c.input_f32(arg(&v, "dt"));
        let slots = input_words(&v, c, "cont")[2] as usize;
        assert!(slots == 0 || slots == 8, "case {}: {slots} slots", c.index);
        let mut keys = input_words(&v, c, "keys");
        keys.truncate(8);
        let rows: Vec<[f32; 8]> = (0..8).map(|i| row_of(&input_words(&v, c, &format!("r{i}")))).collect();
        let mut table = Table { keys: keys.clone(), rows };
        if slots == 0 {
            // the exe's table of no slots has nothing to walk; its memory stays
            table.keys.truncate(0);
        }
        run_down_suspects(&mut table, dt);
        let want_keys = output_words(&v, c, "out:keys");
        let got_keys = if slots == 0 { keys } else { table.keys.clone() };
        assert_eq!(got_keys, want_keys[..8], "case {}: keys", c.index);
        for i in 0..8 {
            let got = table.rows[i].map(f32::to_bits);
            assert_eq!(got[..], output_words(&v, c, &format!("out:r{i}"))[..], "case {}: row {i}", c.index);
        }
        // `[+4]`, the count of held keys, goes down by one for each removal
        let held = |k: &[u32]| k.iter().filter(|&&k| k != EMPTY).count() as u32;
        let count = input_words(&v, c, "cont")[1];
        let gone = held(&input_words(&v, c, "keys")[..8]) - held(&want_keys[..8]);
        assert_eq!(output_words(&v, c, "mem:0x017C05C4:4")[0], count.wrapping_sub(gone), "case {}: count", c.index);
    }
}

#[test]
fn fn_00589560_accuse() {
    const DEEDS: [Deed; 8] = [
        Deed::FiredGun,
        Deed::FiredLargeCalibre,
        Deed::FiredRocket,
        Deed::Threw,
        Deed::Triggered,
        Deed::CalledAirstrike,
        Deed::Melee,
        Deed::DroveFast,
    ];
    let v = load("00589560.vec", 0x0058_9560);
    for c in &v.cases {
        let kind= c.input_u32(arg(&v, "kind")) as i32;
        let guid = c.input_u32(arg(&v, "guid"));
        let deed = usize::try_from(kind).ok().map(|k| DEEDS[k]);
        let slots = input_words(&v, c, "cont")[2] as usize;
        assert!(slots == 0 || slots == 8, "case {}: {slots} slots", c.index);
        let mut keys = input_words(&v, c, "keys");
        keys.truncate(slots);
        let all = input_words(&v, c, "rows");
        let rows: Vec<[f32; 8]> = (0..slots).map(|i| row_of(&all[8 * i..])).collect();
        let mut table = Recorder { table: Table { keys, rows }, added: Vec::new() };
        accuse(&mut table, guid, deed);
        // a held row is written where it is; a new one is the call of 0x64A600
        let mut want = all.clone();
        for i in 0..slots {
            want[8 * i..8 * i + 8].copy_from_slice(&table.table.rows[i].map(f32::to_bits));
        }
        assert_eq!(output_words(&v, c, "out:rows"), want, "case {}: rows", c.index);
        let calls = v.calls(c.index as usize, capture(&v, "calls")).unwrap();
        assert_eq!(calls.len(), table.added.len(), "case {}: inserts", c.index);
        for (call, (g, row)) in calls.iter().zip(&table.added) {
            assert_eq!(call.args[0].word, *g, "case {}: guid", c.index);
            assert_eq!(words(&call.args[1].bytes), row.map(f32::to_bits), "case {}: row", c.index);
        }
    }
}

/// A table that keeps the adds apart, as the stub of 0x64A600 does, and leaves its slots as they are.
struct Recorder {
    table: Table,
    added: Vec<(u32, [f32; 8])>,
}

impl SuspectRows for Recorder {
    fn slots(&self) -> usize {
        self.table.slots()
    }

    fn slot(&self, i: usize) -> Option<(u32, [f32; 8])> {
        self.table.slot(i)
    }

    fn find(&self, guid: u32) -> Option<[f32; 8]> {
        self.table.find(guid)
    }

    fn put(&mut self, guid: u32, row: [f32; 8]) {
        if self.table.find(guid).is_some() {
            self.table.put(guid, row);
        } else {
            self.added.push((guid, row));
        }
    }

    fn remove(&mut self, guid: u32) {
        self.table.remove(guid);
    }
}
