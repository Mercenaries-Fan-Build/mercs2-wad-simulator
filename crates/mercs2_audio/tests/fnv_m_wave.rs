//! The wave object ([`WaveBase`], vtables `0x00BE24D0` and `0x00BE2240`) against the exe's own bytes: each test reads the
//! vectors file `mercs2_probe fn-vectors` wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`),
//! builds the port's wave from the row's object, runs the port's item, and compares the whole 0x120-byte object the exe
//! left, bit for bit: the fields the port holds as the port has them, every other byte as the exe's input had it. Where
//! the exe calls out, its recording stubs' calls are compared with the calls the port makes on its [`WaveHost`].
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

mod support {
    use mercs2_audio::mixer::{ChunkHeader, StreamRecord, WaveBase};
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file, check it is for `function` and for the image above, and that every row returned.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    fn put(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    fn words<const N: usize>(b: &[u8], off: usize) -> [u32; N] {
        std::array::from_fn(|i| word(b, off + 4 * i))
    }

    fn floats<const N: usize>(b: &[u8], off: usize) -> [f32; N] {
        std::array::from_fn(|i| float(b, off + 4 * i))
    }

    /// The port's wave holding what the exe's object holds.
    pub fn read_wave(b: &[u8]) -> WaveBase {
        WaveBase {
            word_14: word(b, 0x14),
            data: word(b, 0x18),
            word_1c: word(b, 0x1C),
            buffers: words(b, 0x20),
            word_2c: word(b, 0x2C),
            filter: word(b, 0x30),
            words_38: words(b, 0x38),
            words_40: words(b, 0x40),
            word_48: word(b, 0x48),
            words_50: words(b, 0x50),
            word_58: word(b, 0x58),
            floats_60: floats(b, 0x60),
            format: words(b, 0x74),
            rate: word(b, 0x9C),
            volume_a0: float(b, 0xA0),
            volume_a4: float(b, 0xA4),
            doppler: float(b, 0xA8),
            volume_ac: float(b, 0xAC),
            value_b0: float(b, 0xB0),
            value_b4: float(b, 0xB4),
            word_b8: word(b, 0xB8),
            loops: word(b, 0xBC),
            words_c0: words(b, 0xC0),
            word_c8: word(b, 0xC8),
            cursor: word(b, 0xCC),
            word_d0: half(b, 0xD0),
            volume_d4: float(b, 0xD4),
            channels: floats(b, 0xD8),
            state: word(b, 0xF0),
            flags: [b[0xF4], b[0xF5], b[0xF6], b[0xF7]],
            dirty: b[0xF8] != 0,
            value_fc: float(b, 0xFC),
            floats_100: floats(b, 0x100),
        }
    }

    /// `input` with the port's fields written over it. The dirty byte `+0xF8` keeps the input's value while the port's
    /// flag agrees with it; `stores_dirty` says the function writes the byte itself, as 0 or 1.
    pub fn stored(w: &WaveBase, input: &[u8], stores_dirty: bool) -> Vec<u8> {
        let mut b = input.to_vec();
        let singles = [
            (0x14, w.word_14),
            (0x18, w.data),
            (0x1C, w.word_1c),
            (0x2C, w.word_2c),
            (0x30, w.filter),
            (0x48, w.word_48),
            (0x58, w.word_58),
            (0x9C, w.rate),
            (0xA0, w.volume_a0.to_bits()),
            (0xA4, w.volume_a4.to_bits()),
            (0xA8, w.doppler.to_bits()),
            (0xAC, w.volume_ac.to_bits()),
            (0xB0, w.value_b0.to_bits()),
            (0xB4, w.value_b4.to_bits()),
            (0xB8, w.word_b8),
            (0xBC, w.loops),
            (0xC8, w.word_c8),
            (0xCC, w.cursor),
            (0xD4, w.volume_d4.to_bits()),
            (0xF0, w.state),
            (0xFC, w.value_fc.to_bits()),
        ];
        for (off, v) in singles {
            put(&mut b, off, v);
        }
        let runs: [(usize, &[u32]); 6] = [
            (0x20, &w.buffers),
            (0x38, &w.words_38),
            (0x40, &w.words_40),
            (0x50, &w.words_50),
            (0x74, &w.format),
            (0xC0, &w.words_c0),
        ];
        for (off, run) in runs {
            for (i, &v) in run.iter().enumerate() {
                put(&mut b, off + 4 * i, v);
            }
        }
        let float_runs: [(usize, &[f32]); 3] = [(0x60, &w.floats_60), (0xD8, &w.channels), (0x100, &w.floats_100)];
        for (off, run) in float_runs {
            for (i, v) in run.iter().enumerate() {
                put(&mut b, off + 4 * i, v.to_bits());
            }
        }
        b[0xD0..0xD2].copy_from_slice(&w.word_d0.to_le_bytes());
        b[0xF4..0xF8].copy_from_slice(&w.flags);
        if stores_dirty || w.dirty != (input[0xF8] != 0) {
            b[0xF8] = u8::from(w.dirty);
        }
        b
    }

    pub fn read_record(b: &[u8]) -> StreamRecord {
        StreamRecord {
            header: ChunkHeader { bytes: word(b, 0x38), frames: word(b, 0x44), extra: word(b, 0x48), flag_a: b[0x4C], flag_b: b[0x4D] },
            offset_hi: word(b, 0x3C),
            log_len: word(b, 0x50),
            log: words(b, 0x54),
            refs: half(b, 0x98),
        }
    }

    pub fn stored_record(r: &StreamRecord, input: &[u8]) -> Vec<u8> {
        let mut b = input.to_vec();
        put(&mut b, 0x38, r.header.bytes);
        put(&mut b, 0x3C, r.offset_hi);
        put(&mut b, 0x44, r.header.frames);
        put(&mut b, 0x48, r.header.extra);
        b[0x4C] = r.header.flag_a;
        b[0x4D] = r.header.flag_b;
        put(&mut b, 0x50, r.log_len);
        for (i, &v) in r.log.iter().enumerate() {
            put(&mut b, 0x54 + 4 * i, v);
        }
        b[0x98..0x9A].copy_from_slice(&r.refs.to_le_bytes());
        b
    }

    /// The calls the exe's recording stubs received, as `(stub, argument words)`.
    pub fn exe_calls(v: &Vectors, c: &Case, output: usize) -> Vec<(String, Vec<u32>)> {
        v.calls(c.index as usize, output)
            .expect("calls decode")
            .into_iter()
            .map(|call| {
                // `release_buffers` gets the wave's address in the emulator, which the port has no word for.
                let args = if call.stub == "release_buffers" { Vec::new() } else { call.args.iter().map(|a| a.word).collect() };
                (call.stub, args)
            })
            .collect()
    }

    /// The f64 an 80-bit `st0` capture holds, which the exe rounded to 53 bits.
    pub fn st0(b: &[u8]) -> f64 {
        assert_eq!(b.len(), 10);
        let m = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        let se = u16::from_le_bytes([b[8], b[9]]);
        let sign = u64::from(se >> 15) << 63;
        let exp = i64::from(se & 0x7FFF);
        if exp == 0 && m == 0 {
            return f64::from_bits(sign);
        }
        assert_eq!(m & 0x7FF, 0, "a 53-bit result");
        let frac = (m << 1) >> 12;
        let e = if exp == 0x7FFF { 0x7FF } else { exp - 16383 + 1023 };
        assert!((1..=0x7FF).contains(&e), "a normal double");
        f64::from_bits(sign | ((e as u64) << 52) | frac)
    }

    /// An invalid operation gives the default NaN `0xFFF8000000000000` on x86 and `0x7FF8000000000000` on arm64, which
    /// runs these tests: the two compare equal. Nothing else does.
    pub fn same_f64(exe: f64, port: f64) -> bool {
        exe.to_bits() == port.to_bits() || (exe.to_bits() == 0xFFF8_0000_0000_0000 && port.to_bits() == 0x7FF8_0000_0000_0000)
    }
}

use mercs2_audio::mixer::{StreamRecord, WaveBase, WaveHost};
use mercs2_formats::fn_vectors::Vectors;
use support::{exe_calls, load, read_record, read_wave, same_f64, st0, stored, stored_record, word};

/// A host that records what the wave calls, in the order and with the words the exe's stubs record.
struct Host {
    calls: Vec<(String, Vec<u32>)>,
    holders: u16,
    records: [StreamRecord; 4],
    reads: std::vec::IntoIter<u32>,
    may: bool,
}

impl Host {
    fn call(&mut self, stub: &str, args: &[u32]) {
        self.calls.push((stub.to_string(), args.to_vec()));
    }
}

impl Default for Host {
    fn default() -> Host {
        Host { calls: Vec::new(), holders: 0, records: Default::default(), reads: Vec::new().into_iter(), may: false }
    }
}

/// The records' addresses in the specs: `0x01990000`, `+0x100`, `+0x200`, `+0x300`.
fn slot(record: u32) -> usize {
    assert!((0x0199_0000..=0x0199_0300).contains(&record) && record & 0xFF == 0, "a record of the spec: {record:#x}");
    ((record - 0x0199_0000) >> 8) as usize
}

impl WaveHost for Host {
    fn data_refs(&mut self, _data: u32) -> &mut u16 {
        &mut self.holders
    }
    fn delete_data(&mut self, data: u32) {
        self.call("delete_data", &[data, 1]);
    }
    fn delete_filter(&mut self, filter: u32) {
        self.call("delete_filter", &[filter, 1]);
    }
    fn record(&mut self, record: u32) -> &mut StreamRecord {
        &mut self.records[slot(record)]
    }
    fn release_record(&mut self, record: u32, reason: u32) {
        self.call("release_record", &[reason, record]);
    }
    fn read(&mut self, offset: u64) -> u32 {
        self.call("read", &[offset as u32, (offset >> 32) as u32]);
        self.reads.next().expect("the spec's stub has an answer for every read")
    }
    fn may_read_ahead(&mut self) -> bool {
        self.call("reader", &[]);
        self.call(if self.may { "may_yes" } else { "may_no" }, &[0x0199_0400]);
        self.may
    }
    fn release_buffers(&mut self, _wave: &mut WaveBase) {
        self.call("release_buffers", &[]);
    }
}

/// A function that writes the object and calls nothing: `run` does the port's work for one row.
fn check_object(v: &Vectors, stores_dirty: bool, run: impl Fn(&mut WaveBase, &[Vec<u8>])) {
    for c in &v.cases {
        let mut w = read_wave(&c.inputs[0]);
        run(&mut w, &c.inputs);
        assert_eq!(c.outputs[0], stored(&w, &c.inputs[0], stores_dirty), "case {}", c.index);
    }
}

/// `0x83D8C0`: every field [`WaveBase`] holds starts at the word the constructor writes, on objects of random bytes.
#[test]
fn fn_0083d8c0_wave_constructor_all_fields() {
    let v = load(include_str!("fn_vectors/0083d8c0.vec"), "0x0083d8c0");
    assert_eq!(v.cases.len(), 13);
    for c in &v.cases {
        assert_eq!(read_wave(&c.outputs[0]), WaveBase::construct(), "case {}", c.index);
    }
}

#[test]
fn fn_00838ff0_set_volume_a0() {
    let v = load(include_str!("fn_vectors/00838ff0.vec"), "0x00838ff0");
    assert_eq!(v.cases.len(), 119);
    check_object(&v, true, |w, i| w.set_volume_a0(f32::from_bits(word(&i[1], 0))));
}

#[test]
fn fn_00839060_set_volume_a4() {
    let v = load(include_str!("fn_vectors/00839060.vec"), "0x00839060");
    assert_eq!(v.cases.len(), 119);
    check_object(&v, true, |w, i| w.set_volume_a4(f32::from_bits(word(&i[1], 0))));
}

#[test]
fn fn_00839120_set_volume_ac() {
    let v = load(include_str!("fn_vectors/00839120.vec"), "0x00839120");
    assert_eq!(v.cases.len(), 119);
    check_object(&v, true, |w, i| w.set_volume_ac(f32::from_bits(word(&i[1], 0))));
}

#[test]
fn fn_0083de50_set_volume_d4() {
    let v = load(include_str!("fn_vectors/0083de50.vec"), "0x0083de50");
    assert_eq!(v.cases.len(), 119);
    check_object(&v, true, |w, i| w.set_volume_d4(f32::from_bits(word(&i[1], 0))));
}

/// The indices the exe's caller passes, 0 to 5; past them the port writes nothing and says so.
#[test]
fn fn_008391d0_set_channel_of_six() {
    let v = load(include_str!("fn_vectors/008391d0.vec"), "0x008391d0");
    assert_eq!(v.cases.len(), 206);
    check_object(&v, true, |w, i| {
        assert!(w.set_channel(word(&i[1], 0) as usize, f32::from_bits(word(&i[2], 0))));
    });
    let mut w = WaveBase::construct();
    assert!(!w.set_channel(6, 0.5));
    assert_eq!(w, WaveBase::construct());
}

#[test]
fn fn_008390f0_set_doppler() {
    let v = load(include_str!("fn_vectors/008390f0.vec"), "0x008390f0");
    assert_eq!(v.cases.len(), 51);
    check_object(&v, false, |w, i| w.set_doppler(f32::from_bits(word(&i[1], 0))));
}

#[test]
fn fn_00974d50_get_data() {
    let v = load(include_str!("fn_vectors/00974d50.vec"), "0x00974d50");
    assert_eq!(v.cases.len(), 32);
    for c in &v.cases {
        let w = read_wave(&c.inputs[0]);
        assert_eq!(c.output_u32(0), w.data(), "case {}", c.index);
        assert_eq!(c.outputs[1], c.inputs[0], "case {} writes nothing", c.index);
    }
}

#[test]
fn fn_00974d40_set_data() {
    let v = load(include_str!("fn_vectors/00974d40.vec"), "0x00974d40");
    assert_eq!(v.cases.len(), 41);
    check_object(&v, false, |w, i| w.set_data(word(&i[1], 0)));
}

#[test]
fn fn_00974e00_set_word_48() {
    let v = load(include_str!("fn_vectors/00974e00.vec"), "0x00974e00");
    assert_eq!(v.cases.len(), 41);
    check_object(&v, false, |w, i| w.set_word_48(word(&i[1], 0)));
}

#[test]
fn fn_0083e7b0_set_state() {
    let v = load(include_str!("fn_vectors/0083e7b0.vec"), "0x0083e7b0");
    assert_eq!(v.cases.len(), 35);
    check_object(&v, false, |w, i| w.set_state(word(&i[1], 0)));
}

#[test]
fn fn_0083dae0_init() {
    let v = load(include_str!("fn_vectors/0083dae0.vec"), "0x0083dae0");
    assert_eq!(v.cases.len(), 43);
    check_object(&v, true, |w, i| {
        let format = [word(&i[1], 0), word(&i[1], 4), word(&i[1], 8), word(&i[1], 12)];
        w.init(format, word(&i[2], 0), word(&i[3], 0), i[4][0]);
    });
}

/// `0x83DC40` and the second half `0x83DC72` behind the splice: the object, the data object's holder word and the calls.
#[test]
fn fn_0083dc40_0083dc72_release() {
    let v = load(include_str!("fn_vectors/0083dc40.vec"), "0x0083dc40");
    assert_eq!(v.cases.len(), 90);
    let (mut deleted, mut kept) = (false, false);
    for c in &v.cases {
        let mut w = read_wave(&c.inputs[0]);
        let data_obj = &c.inputs[1];
        let mut host = Host { holders: u16::from_le_bytes([data_obj[4], data_obj[5]]), ..Host::default() };
        w.release(&mut host);
        assert_eq!(c.outputs[0], stored(&w, &c.inputs[0], true), "case {}", c.index);
        let mut obj = data_obj.clone();
        obj[4..6].copy_from_slice(&host.holders.to_le_bytes());
        assert_eq!(c.outputs[1], obj, "case {} data object", c.index);
        let calls: Vec<(String, Vec<u32>)> = exe_calls(&v, c, 2)
            .into_iter()
            .map(|(stub, args)| (if stub == "release_buffer" { "release_record".to_string() } else { stub }, args))
            .collect();
        assert_eq!(calls, host.calls, "case {} calls", c.index);
        if word(&c.inputs[0], 0x18) != 0 {
            let gone = host.calls.iter().any(|(stub, _)| stub == "delete_data");
            deleted |= gone;
            kept |= !gone;
        }
    }
    assert!(deleted && kept, "both ends of the holder count are reached");
}

#[test]
fn fn_0083dd60_open() {
    let v = load(include_str!("fn_vectors/0083dd60.vec"), "0x0083dd60");
    assert_eq!(v.cases.len(), 76);
    check_object(&v, false, |w, i| {
        let a = |n: usize| word(&i[n], 0);
        w.open(a(1), [a(2), a(3)], a(4), [a(5), a(6)]);
    });
}

#[test]
fn fn_0083de00_open_without_data() {
    let v = load(include_str!("fn_vectors/0083de00.vec"), "0x0083de00");
    assert_eq!(v.cases.len(), 43);
    check_object(&v, false, |w, i| w.open_without_data(word(&i[1], 0), word(&i[2], 0)));
}

/// The rows of a streaming function: `inputs[first..first + 4]` are the four records, `inputs[first + 5]` the reader
/// object's vtable, `outputs[object..]` the wave, the records and the calls. `run` does the port's work.
fn check_stream(v: &Vectors, first: usize, object: usize, reads: [u32; 3], run: impl Fn(&mut WaveBase, &mut Host, &[Vec<u8>]) -> Option<u32>) {
    for c in &v.cases {
        let input = &c.inputs[0];
        let mut w = read_wave(input);
        let mut host = Host {
            records: std::array::from_fn(|i| read_record(&c.inputs[first + i])),
            reads: Vec::from(reads).into_iter(),
            may: word(&c.inputs[first + 5], 0x20) == 0x0D20_0050,
            ..Host::default()
        };
        if let Some(al) = run(&mut w, &mut host, &c.inputs) {
            assert_eq!(c.output_u32(0) & 0xFF, al, "case {} al", c.index);
        }
        assert_eq!(c.outputs[object], stored(&w, input, false), "case {} wave", c.index);
        for (i, r) in host.records.iter().enumerate() {
            assert_eq!(c.outputs[object + 1 + i], stored_record(r, &c.inputs[first + i]), "case {} record {i}", c.index);
        }
        assert_eq!(exe_calls(v, c, object + 5), host.calls, "case {} calls", c.index);
    }
}

fn step(w: &mut WaveBase, host: &mut Host, _inputs: &[Vec<u8>]) -> Option<u32> {
    w.update_stream(host);
    None
}

/// `0x839870` with the callees the port does not hold (`0x83E060`, `0x833380`, `0x83E000`, `0x830610` and its object's
/// slot `+0x20`) answered by the host.
#[test]
fn fn_00839870_update_stream() {
    let v = load(include_str!("fn_vectors/00839870.vec"), "0x00839870");
    assert_eq!(v.cases.len(), 41);
    check_stream(&v, 1, 0, [0x0199_0300, 0x0199_0200, 0x0199_0100], step);
    // The main file reaches every release reason but 0x24 (the other two files) and every outside call.
    let seen: std::collections::BTreeSet<(String, u32)> = v
        .cases
        .iter()
        .flat_map(|c| exe_calls(&v, c, 5))
        .map(|(stub, args)| {
            let reason = if stub == "release_record" { args[0] } else { 0 };
            (stub, reason)
        })
        .collect();
    let want = [("release_record", 0x25), ("release_record", 0x28), ("read", 0), ("release_buffers", 0), ("may_no", 0), ("may_yes", 0)];
    for (stub, reason) in want {
        assert!(seen.contains(&(stub.to_string(), reason)), "{stub} {reason:#x} is reached");
    }
    let v = load(include_str!("fn_vectors/00839870_none.vec"), "0x00839870");
    assert_eq!(v.cases.len(), 7);
    check_stream(&v, 1, 0, [0, 0, 0], step);
    let v = load(include_str!("fn_vectors/00839870_half.vec"), "0x00839870");
    assert_eq!(v.cases.len(), 2);
    check_stream(&v, 1, 0, [0x0199_0200, 0, 0], step);
}

#[test]
fn fn_0083e140_service() {
    let v = load(include_str!("fn_vectors/0083e140.vec"), "0x0083e140");
    assert_eq!(v.cases.len(), 7);
    check_stream(&v, 1, 1, [0x0199_0300, 0x0199_0200, 0x0199_0100], |w, host, _| Some(u32::from(w.service(host))));
}

#[test]
fn fn_00839620_open_streaming() {
    let v = load(include_str!("fn_vectors/00839620.vec"), "0x00839620");
    assert_eq!(v.cases.len(), 7);
    check_stream(&v, 7, 0, [0x0199_0300, 0x0199_0200, 0x0199_0100], |w, host, i| {
        let a = |n: usize| word(&i[n], 0);
        w.open_streaming(a(1), [a(2), a(3)], a(4), [a(5), a(6)], host);
        None
    });
}

/// `0x83AC00`: the seconds left in `st0`.
#[test]
fn fn_0083ac00_position_seconds() {
    let v = load(include_str!("fn_vectors/0083ac00.vec"), "0x0083ac00");
    assert_eq!(v.cases.len(), 105);
    for c in &v.cases {
        let w = read_wave(&c.inputs[0]);
        let (exe, port) = (st0(&c.outputs[0]), w.position_seconds());
        assert!(same_f64(exe, port), "case {}: exe {exe:e} port {port:e}", c.index);
        assert_eq!(c.outputs[1], c.inputs[0], "case {} writes nothing", c.index);
    }
}

/// `0x83AC40`: the offset written at `+0x58`; the exe returns 1 in `al` on every path.
#[test]
fn fn_0083ac40_seek_seconds() {
    let v = load(include_str!("fn_vectors/0083ac40.vec"), "0x0083ac40");
    assert_eq!(v.cases.len(), 169);
    for c in &v.cases {
        let mut w = read_wave(&c.inputs[0]);
        w.seek_seconds(f32::from_bits(word(&c.inputs[1], 0)));
        assert_eq!(c.output_u32(0) & 0xFF, 1, "case {} al", c.index);
        assert_eq!(c.outputs[1], stored(&w, &c.inputs[0], false), "case {}", c.index);
    }
}
