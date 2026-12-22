//! The crate's small exe functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's
//! machine code run in the emulator on the spec's cases), feeds the same inputs to the port's own item that does the
//! function's work, and compares every captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

mod fn_vectors_support;

use fn_vectors_support::{load, returned, word};
use mercs2_core::timestep::Time;
use mercs2_formats::fn_vectors::End;

/// The NaN an invalid operation makes differs by host: x86 SSE gives the indefinite NaN `0xFFC00000` (the exe's, on the
/// rows here: inf × 0, inf − inf, an overflow times zero), arm64 the default NaN `0x7FC00000` (this host's Rust). IEEE 754
/// leaves the sign to the host, so that pair may differ and nothing else: a finite value, or a NaN of another payload,
/// is compared exactly.
fn host_default_nan(rust_bits: u32, exe_bits: u32) -> bool {
    exe_bits == 0xFFC0_0000 && rust_bits == 0x7FC0_0000
}

/// `0x4F5BC0`, the timer's vtable `+0x14`: the sim time restarts at +0.0 and the timer runs. The exe reads only `ecx`
/// (the timer), writes `[ecx+0x18]` and sets `[0x1175D2A]` to 1.
#[test]
fn fn_004f5bc0_timer_start() {
    let v = load(include_str!("fn_vectors/004f5bc0.vec"), "0x004f5bc0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (55, 0));
    for c in ok {
        let (inp, out) = (&c.inputs[0], &c.outputs[0]);
        let mut t = Time { elapsed: f32::from_bits(word(inp, 0x18)), ..Time::default() };
        t.start();
        assert_eq!(t.elapsed.to_bits(), word(out, 0x18), "case {} elapsed", c.index);
        assert_eq!(u8::from(t.running), c.outputs[1][0], "case {} [0x1175D2A]", c.index);
        // the exe writes nothing else of the timer object
        assert_eq!(out[..0x18], inp[..0x18], "case {} bytes before +0x18", c.index);
        assert_eq!(out[0x1C..], inp[0x1C..], "case {} bytes after +0x1C", c.index);
    }
}

/// `0x9EE780` (`_ftol2_sse`, the SSE2 path with `[0x19F9000]` = 1): the double on the x87 stack truncated to an
/// integer, `cvttsd2si`, the integer indefinite `0x80000000` for NaN, infinity and anything outside the `i32` range.
#[test]
fn fn_009ee780_ftol2_sse() {
    let v = load(include_str!("fn_vectors/009ee780.vec"), "0x009ee780");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (124, 0));
    for c in ok {
        let x = c.input_f64(0);
        assert_eq!(mercs2_core::x86::cvttsd2si(x) as u32, c.output_u32(0), "case {} x {x}", c.index);
    }
}

/// `0x407040`, the entity command queue's subscribe: the lowest clear bit of the subscribed byte `[0x1241264]` is
/// taken and the byte gets it; the exe returns the bit's index complemented (`~index`), or 0 when all eight are taken.
/// The port's [`BroadcastQueue::subscribe`] returns the index as a [`Channel`]; the complement is the exe's handle
/// encoding (`broadcast.rs`, the `Channel` doc), applied here to the port's answer.
#[test]
fn fn_00407040_subscribe() {
    use mercs2_core::broadcast::{BroadcastQueue, Channel};
    let v = load(include_str!("fn_vectors/00407040.vec"), "0x00407040");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (256, 0));
    let masks: std::collections::BTreeSet<u8> = ok.iter().map(|c| c.inputs[0][0]).collect();
    assert_eq!(masks.len(), 256, "the cases cover every mask byte");
    for c in ok {
        let mask = c.inputs[0][0];
        let mut q = BroadcastQueue::<u32, u8>::from_state(Vec::new(), mask, vec![0; 8]).expect("eight channels");
        let want = q.subscribe().map_or(0, |Channel(i)| !i);
        assert_eq!(c.output_u32(0), want, "case {} mask {mask:#x}", c.index);
        assert_eq!(c.outputs[1][0], q.subscribed(), "case {} [0x1241264]", c.index);
    }
}

/// `0x4F4190`, the weapon event queue's subscribe (`broadcast.rs:10`): the walk of `0x407040` on the u16 subscribed mask at
/// `0x127194C`, sixteen channels, the answer `~index` (0 when all sixteen are taken).
#[test]
fn fn_004f4190_subscribe_u16() {
    use mercs2_core::broadcast::{BroadcastQueue, Channel};
    let v = load(include_str!("fn_vectors/004f4190.vec"), "0x004f4190");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (341, 0));
    for c in ok {
        let mask = u16::from_le_bytes([c.inputs[0][0], c.inputs[0][1]]);
        let mut q = BroadcastQueue::<u32, u16>::from_state(Vec::new(), mask, vec![0; 16]).expect("sixteen channels");
        let want = q.subscribe().map_or(0, |Channel(i)| !i);
        assert_eq!(c.output_u32(0), want, "case {} mask {mask:#x}", c.index);
        assert_eq!(u16::from_le_bytes([c.outputs[1][0], c.outputs[1][1]]), q.subscribed(), "case {} [0x127194C]", c.index);
    }
}

/// `0x42C1E0`, the identity transform: the position is zero, the rotation (x, y, z, w) is (0, 0, 0, 1), and the object's
/// counter at +0xC goes up by one (the `add`). `LinkRecord::attached_at` (`physical_link.rs`) builds the record `Object.Attach`
/// makes from it, its position and rotation as the exe writes them. Its serial is the copy `0x824790` stamps on the
/// counter: `max_u(R, I + 1) + 1`, with R the record's serial and I the counter as it was. Both are uninitialised on the
/// retail path; `attached_at` takes them as 0. The second test checks that stand-in against the exe: the serial matches
/// the exe exactly when I = 0, and the exe's own stamp row (0x824790's first case: R = 0, I + 1 = 1) gives 2.
#[test]
fn fn_0042c1e0_identity_record() {
    use mercs2_core::physical_link::LinkRecord;
    let v = load(include_str!("fn_vectors/0042c1e0.vec"), "0x0042c1e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (68, 0));
    let rec = LinkRecord::attached_at(0, 0);
    for c in ok {
        let (inp, out) = (&c.inputs[0], &c.outputs[0]);
        assert_eq!(word(out, 0xC), word(inp, 0xC).wrapping_add(1), "case {} the counter goes up by one", c.index);
        for (i, p) in rec.position.iter().enumerate() {
            assert_eq!(word(out, 4 * i), p.to_bits(), "case {} position {i}", c.index);
        }
        for (i, q) in rec.rotation.iter().enumerate() {
            assert_eq!(word(out, 0x10 + 4 * i), q.to_bits(), "case {} rotation {i}", c.index);
        }
        // the stamp over R = 0 and the counter the exe left: max_u(0, I + 1) + 1
        let stamp = word(out, 0xC).wrapping_add(1);
        assert_eq!(rec.serial == stamp, word(inp, 0xC) == 0, "case {} the serial matches the exe's stamp only when I = 0", c.index);
    }
    let s = load(include_str!("fn_vectors/00824790.vec"), "0x00824790");
    let (sok, sother) = returned(&s);
    assert_eq!((sok.len(), sother), (65, 0));
    let first = &s.cases[0];
    assert_eq!((word(&first.inputs[0], 0xC), word(&first.inputs[1], 0xC)), (0, 1), "the explicit case is R = 0, I + 1 = 1");
    assert_eq!(rec.serial, word(&first.outputs[0], 0xC), "the serial attached_at gives is the exe's stamp of that case");
}

/// `0x834A80`, the sound engine's unit draw (`mercs2_audio`): the generator steps its state `[0xDFCD1C]` twice and the float
/// in [0, 1) is built from both states. [`Lcg::next_unit`] is that step on the state it is given (`random.rs`).
#[test]
fn fn_00834a80_unit_draw() {
    use mercs2_core::random::Lcg;
    let v = load(include_str!("fn_vectors/00834a80.vec"), "0x00834a80");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (202, 0));
    for c in ok {
        let mut g = Lcg::new(word(&c.inputs[0], 0));
        let drawn = g.next_unit();
        assert_eq!(c.output_u32(0), drawn.to_bits(), "case {} draw", c.index);
        assert_eq!(word(&c.outputs[1], 0), g.state, "case {} [0xDFCD1C]", c.index);
    }
}

/// `0x648CB0`, `KeyIndex::place`: the first empty bucket from the key's home, `(mult · key) mod buckets` probing forward
/// with wrap-around, takes the dense row. The one fault row is buckets 0 (the exe's divide fault), outside the port's
/// domain: a relation's table is never empty. The index is not written; the table beyond the buckets is not written.
#[test]
fn fn_00648cb0_place() {
    use mercs2_core::physical_link::KeyIndex;
    let v = load(include_str!("fn_vectors/00648cb0.vec"), "0x00648cb0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (18, 1));
    let faulted: Vec<u32> = v.cases.iter().filter(|c| c.end == End::Fault).map(|c| word(&c.inputs[0], 8)).collect();
    assert_eq!(faulted, [0]);
    for c in ok {
        let buckets = word(&c.inputs[0], 8) as usize;
        let (key, dense) = (word(&c.inputs[2], 0), word(&c.inputs[3], 0) as i32);
        let table_in = &c.inputs[1];
        let slots: Vec<i32> = (0..buckets).map(|i| word(table_in, 4 * i) as i32).collect();
        let mut index = KeyIndex::from_state(Vec::new(), slots);
        index.place(key, dense as usize);
        for (i, want) in index.slots().iter().enumerate() {
            assert_eq!(*want as u32, word(&c.outputs[1], 4 * i), "case {} bucket {i}", c.index);
        }
        assert_eq!(c.outputs[1][4 * buckets..], table_in[4 * buckets..], "case {} the table past the buckets", c.index);
        assert_eq!(c.outputs[0], c.inputs[0], "case {} the index is unchanged", c.index);
    }
}

/// `0x648D80`, `KeyIndex::probe` (`FUN_00648D80`): from the start bucket (the key's home when `eax` is -1) probe forward
/// with wrap-around; the bucket whose row has the key, or -1 at the first empty bucket. An index with count 0 answers -1
/// before it reads a bucket. The one fault row is buckets 0 (the divide by the bucket count at `0x648D9D`), outside the
/// port's domain: a relation's table is never empty (`rehash` sizes it from a capacity of at least one row).
#[test]
fn fn_00648d80_probe() {
    use mercs2_core::physical_link::KeyIndex;
    let v = load(include_str!("fn_vectors/00648d80.vec"), "0x00648d80");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (15, 1));
    let faulted: Vec<u32> = v.cases.iter().filter(|c| c.end == End::Fault).map(|c| word(&c.inputs[0], 8)).collect();
    assert_eq!(faulted, [0]);
    for c in ok {
        let index = &c.inputs[0];
        let (count, buckets, mult) = (word(index, 0) as usize, word(index, 8) as usize, word(index, 12));
        assert_eq!(mult, 0x9E37_79B9, "case {} the multiplier the port uses", c.index);
        let keys: Vec<u32> = (0..count).map(|i| word(&c.inputs[1], 4 * i)).collect();
        let slots: Vec<i32> = (0..buckets).map(|i| word(&c.inputs[2], 4 * i) as i32).collect();
        let start = match word(&c.inputs[3], 0) as i32 {
            -1 => None,
            s => Some(s as usize),
        };
        let key = word(&c.inputs[4], 0);
        let q = KeyIndex::from_state(keys, slots);
        let want = q.probe(key, start).map_or(u32::MAX, |b| b as u32);
        assert_eq!(c.output_u32(0), want, "case {} key {key:#x}", c.index);
    }
}

/// `0x648CF0`, `KeyIndex::empty_bucket` (`FUN_00648CF0`): empty bucket `b` (`eax`), then take out and re-place each following
/// bucket of its cluster, in cluster order, up to the first empty one. The keys and the index are not written. The one row
/// with buckets 0 is outside the port's domain (a relation's table is never empty): the exe leaves the index, keys and table
/// as they were, and the row is checked for that rather than compared with the port.
#[test]
fn fn_00648cf0_empty_bucket() {
    use mercs2_core::physical_link::KeyIndex;
    let v = load(include_str!("fn_vectors/00648cf0.vec"), "0x00648cf0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (12, 0));
    let (zero, ports): (Vec<_>, Vec<_>) = ok.into_iter().partition(|c| word(&c.inputs[0], 8) == 0);
    assert_eq!(zero.len(), 1, "one case with buckets 0");
    for c in zero {
        for i in 0..3 {
            assert_eq!(c.outputs[i], c.inputs[i], "case {} buckets 0: output {i} is unchanged", c.index);
        }
    }
    for c in ports {
        let index = &c.inputs[0];
        let (count, buckets) = (word(index, 0) as usize, word(index, 8) as usize);
        let keys: Vec<u32> = (0..count).map(|i| word(&c.inputs[1], 4 * i)).collect();
        let slots: Vec<i32> = (0..buckets).map(|i| word(&c.inputs[2], 4 * i) as i32).collect();
        let b = word(&c.inputs[3], 0) as usize;
        let mut q = KeyIndex::from_state(keys, slots);
        q.empty_bucket(b);
        for (i, want) in q.slots().iter().enumerate() {
            assert_eq!(*want as u32, word(&c.outputs[2], 4 * i), "case {} bucket {i}", c.index);
        }
        assert_eq!(c.outputs[2][4 * buckets..], c.inputs[2][4 * buckets..], "case {} the table past the buckets", c.index);
        assert_eq!(c.outputs[1], c.inputs[1], "case {} the keys are unchanged", c.index);
        assert_eq!(c.outputs[0], c.inputs[0], "case {} the index is unchanged", c.index);
    }
}

/// `0x5F8790`, `ObjectFilter::coop_player_guid` (`FUN_005F8790`), the array walk only. The exe tests flag bit value 2
/// (`TEST [ecx+0x22],2`). This test covers the bit-clear path: the exe walks the guid array `[ecx]` for `count` (`+0x1E`,
/// `& 0x1F`) entries and returns the first player sentinel (`0xF0000000` or `0xF0000001`), else 0. The test builds the
/// port's set from the exe's flag and count, so it checks the walk of one list against the exe's answer; it does not check
/// the port's layout beyond that. NOT covered: (1) the inline mode, flag bit 2 set, where `[ecx]` itself is the guid: the
/// rows here only hold the array pointer there, and a sentinel at `[ecx]` cannot be expressed (the harness's first field is
/// a pointer); (2) the order across the port's include and exclude lists, against the exe's single array, which the port
/// does not model. The function stays open until both are covered.
#[test]
fn fn_005f8790_array_walk_only() {
    use mercs2_core::object_filter::ObjectFilter;
    let v = load(include_str!("fn_vectors/005f8790.vec"), "0x005f8790");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (23, 0));
    for c in ok {
        let obj = &c.inputs[0];
        let mut f = ObjectFilter::new();
        if obj[0x22] & 2 != 0 {
            f.add(u64::from(word(obj, 0)), false);
        } else {
            let count = (obj[0x1E] & 0x1F) as usize;
            for i in 0..count {
                f.add(u64::from(word(&c.inputs[1], 4 * i)), false);
            }
        }
        let want = f.coop_player_guid().map_or(0, |g| g as u32);
        assert_eq!(c.output_u32(0), want, "case {} flag {:#x}", c.index, obj[0x22]);
    }
}

/// `0x40B470`, `sine::axis_angle` (`FUN_0040B470`): the quaternion of a turn of `angle` about the axis at `ecx`, the angle
/// on the stack (`ret 4`). The out is `[axis·s, w]` with s = table[i] and w = (-0.0) − table[i − 0x800], i the truncation of
/// (8192/2π · angle + 1) · 0.5 (`cvttss2si`). Every row is compared, edges and seeded values alike.
#[test]
fn fn_0040b470_axis_angle() {
    use mercs2_core::sine::axis_angle;
    let v = load(include_str!("fn_vectors/0040b470.vec"), "0x0040b470");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (278, 0));
    for c in ok {
        let axis = [0usize, 4, 8].map(|o| f32::from_bits(word(&c.inputs[0], o)));
        let angle = f32::from_bits(word(&c.inputs[2], 0));
        let q = axis_angle(axis, angle);
        for (i, x) in q.iter().enumerate() {
            let exe = word(&c.outputs[0], 4 * i);
            assert!(x.to_bits() == exe || host_default_nan(x.to_bits(), exe), "case {} component {i} (axis {axis:?}, angle {angle:?})", c.index);
        }
    }
}

/// `0x517150`, `hibernation::any_viewer_within` (`FUN_00517150`): whether an active viewer of the table at `0x179C800` is
/// closer than r to the point (`eax`, `xmm3`). The exe's answer is `al`; the port takes the viewers as slots (`Some` where the
/// slot's active byte is nonzero), the mapping `set_viewers` makes from the table. `Viewer::local` is not read by this
/// function and is set to false. The rows must include both answers.
#[test]
fn fn_00517150_any_viewer_within() {
    use mercs2_core::hibernation::{any_viewer_within, Viewer, MAX_VIEWERS};
    let v = load(include_str!("fn_vectors/00517150.vec"), "0x00517150");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (176, 0));
    let (mut yes, mut no) = (0, 0);
    for c in ok {
        let table = &c.inputs[1];
        let viewers: [Option<Viewer>; MAX_VIEWERS] = std::array::from_fn(|i| {
            (table[48 + i] != 0).then(|| Viewer { position: [0usize, 4, 8].map(|o| f32::from_bits(word(table, 12 * i + o))), local: false })
        });
        let p = [0usize, 4, 8].map(|o| f32::from_bits(word(&c.inputs[0], o)));
        let r = f32::from_bits(word(&c.inputs[2], 0));
        let want = any_viewer_within(&viewers, p, r);
        let al = (c.output_u32(0) & 0xFF) as u8;
        assert_eq!(al, want as u8, "case {} p {p:?} r {r:?}", c.index);
        if want {
            yes += 1;
        } else {
            no += 1;
        }
    }
    assert!(yes > 0 && no > 0, "the rows give both answers: {yes} yes, {no} no");
}

/// `0x4F4AA0`, `timestep::FrameRate::default` (`FUN_004F4AA0`): the `[framerate]` settings the exe writes at
/// `0x175186C..0x175189A`. The test lays the port's defaults out at the addresses the struct documents and compares the 47
/// bytes the exe leaves. The pre-state is random per row, so every byte is shown to be written.
#[test]
fn fn_004f4aa0_frame_rate_defaults() {
    use mercs2_core::timestep::FrameRate;
    let v = load(include_str!("fn_vectors/004f4aa0.vec"), "0x004f4aa0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (22, 0));
    let f = FrameRate::default();
    let mut want = [0u8; 47];
    let put = |want: &mut [u8; 47], addr: u32, bytes: &[u8]| {
        let o = (addr - 0x0175_186C) as usize;
        want[o..o + bytes.len()].copy_from_slice(bytes);
    };
    put(&mut want, 0x0175_186C, &f.mode.to_le_bytes());
    put(&mut want, 0x0175_1870, &f.net_mode.to_le_bytes());
    put(&mut want, 0x0175_1874, &f.rate.to_le_bytes());
    put(&mut want, 0x0175_1878, &f.min_steps.to_le_bytes());
    put(&mut want, 0x0175_187C, &f.max_steps.to_le_bytes());
    put(&mut want, 0x0175_1880, &f.net_min_steps.to_le_bytes());
    put(&mut want, 0x0175_1884, &f.net_max_steps.to_le_bytes());
    put(&mut want, 0x0175_1888, &f.margin_up.to_le_bytes());
    put(&mut want, 0x0175_188C, &f.margin_down.to_le_bytes());
    put(&mut want, 0x0175_1890, &f.wait_down.to_le_bytes());
    put(&mut want, 0x0175_1894, &f.wait_up.to_le_bytes());
    put(&mut want, 0x0175_1898, &[u8::from(f.b898)]);
    put(&mut want, 0x0175_1899, &[u8::from(f.no_wait)]);
    put(&mut want, 0x0175_189A, &[u8::from(f.strict)]);
    for c in ok {
        assert_eq!(c.outputs[0], want, "case {} the framerate bytes", c.index);
    }
}

/// `0x714D90`, `retention::smooth` (`FUN_00714D90`): the value of x moving toward `target`, `k` kept per whole 1/60 s of `dt`.
/// The exe's answer in xmm0 is compared bit for bit on every row, edges and seeded values alike.
#[test]
fn fn_00714d90_smooth() {
    use mercs2_core::retention::smooth;
    let v = load(include_str!("fn_vectors/00714d90.vec"), "0x00714d90");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (283, 0));
    for c in ok {
        let f = |i: usize| f32::from_bits(word(&c.inputs[i], 0));
        let got = smooth(f(0), f(1), f(2), f(3)).to_bits();
        let exe = c.output_u32(0);
        assert!(got == exe || host_default_nan(got, exe), "case {} x {} target {} k {} dt {}", c.index, f(0), f(1), f(2), f(3));
    }
}

/// `0x516B10`, `hibernation::quantize` (`FUN_00516B10`): the cell, the sub-cell bytes `bx`/`bz`, and the y split into a low
/// byte (`ylo`) and the two high bits (`yhi`) that the exe packs into the entry's word `+2` with r14. The exe's grid globals
/// (origin -4096, DIM 32) are the values its static initialiser `0x5165C0` gives `FUN_005168B0` (see the spec), so the rows
/// check the arithmetic under the grid the exe builds. The word's low 14 bits must be r14's, the
/// high two bits the `yhi` the port gives. Seven rows start with the entry's old top two bits set, in each y range: the exe
/// replaces them on every path (the spec gives the instructions), so the port's word needs no old value.
#[test]
fn fn_00516b10_quantize() {
    use mercs2_core::hibernation::quantize;
    let v = load(include_str!("fn_vectors/00516b10.vec"), "0x00516b10");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (27, 0));
    for c in ok {
        let pos = [0usize, 4, 8].map(|o| f32::from_bits(word(&c.inputs[0], o)));
        let q = quantize(pos);
        let entry = &c.outputs[0];
        let exe_word = u16::from_le_bytes([entry[2], entry[3]]);
        assert_eq!(entry[0], q.bx, "case {} bx", c.index);
        assert_eq!(entry[1], q.bz, "case {} bz", c.index);
        assert_eq!(c.outputs[1][0], q.ylo, "case {} ylo", c.index);
        assert_eq!(c.output_u32(2) as i32, q.cell, "case {} cell", c.index);
        assert_eq!(u32::from(exe_word & 0x3FFF), word(&c.inputs[4], 0) & 0x3FFF, "case {} r14 in the low 14 bits", c.index);
        assert_eq!(exe_word >> 14, u16::from(q.yhi), "case {} yhi", c.index);
    }
}

/// `0x516020`, the tail of `HibernationGrid::step` (`FUN_00516020`): this frame's viewers become last frame's. The exe copies
/// the four viewer positions (twelve bytes each, `0x179C800`) and their four active bytes (`0x179C830`) raw to `0x179C834`
/// and `0x179C864`. The port keeps last frame's viewers as `Option` positions, `Some` where the active byte is nonzero, so the
/// check is: the exe copied every byte, and the port's previous position is the exe's copy bit for bit for each active viewer.
/// The port has `None` for an inactive viewer; the exe's raw position of an inactive viewer is not kept (see the doc on `step`).
#[test]
fn fn_00516020_remember_viewers() {
    use mercs2_core::hibernation::{HibernationGrid, HibernationScale, Viewer, MAX_VIEWERS};
    let v = load(include_str!("fn_vectors/00516020.vec"), "0x00516020");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (102, 0));
    for c in ok {
        let table = &c.inputs[0][..52];
        let copy = &c.outputs[0];
        assert_eq!(copy[..48], table[..48], "case {} the four positions are copied raw", c.index);
        assert_eq!(copy[48..], table[48..], "case {} the four active bytes are copied raw", c.index);
        let viewers: [Option<Viewer>; MAX_VIEWERS] = std::array::from_fn(|i| {
            (table[48 + i] != 0).then(|| Viewer { position: [0usize, 4, 8].map(|o| f32::from_bits(word(table, 12 * i + o))), local: false })
        });
        let mut g = HibernationGrid::new(HibernationScale::new(1.0, 0.0));
        g.set_viewers(viewers);
        g.step();
        for (i, prev) in g.previous().iter().enumerate() {
            match prev {
                Some(p) => {
                    assert_ne!(table[48 + i], 0, "case {} viewer {i}: the port keeps an active viewer only", c.index);
                    for (k, x) in p.iter().enumerate() {
                        assert_eq!(x.to_bits(), word(copy, 12 * i + 4 * k), "case {} viewer {i} position {k}", c.index);
                    }
                }
                None => assert_eq!(table[48 + i], 0, "case {} viewer {i}: the port has None only where the exe's active byte is zero", c.index),
            }
        }
    }
}

/// `0x70EE10`, `retention::smooth_vec3` (`FUN_0070EE10`): the scalar smoother of `fn_00714d90_smooth` run on each of the
/// three components of x toward the target. The edge rows include an infinite component (x = +inf, target 0): the blend's
/// `inf − inf` is an invalid operation, so the NaN's sign follows the host, as in `host_default_nan`; nothing else may differ.
#[test]
fn fn_0070ee10_smooth_vec3() {
    use glam::Vec3;
    use mercs2_core::retention::smooth_vec3;
    let v = load(include_str!("fn_vectors/0070ee10.vec"), "0x0070ee10");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (328, 0));
    let vec3 = |b: &[u8]| Vec3::new(f32::from_bits(word(b, 0)), f32::from_bits(word(b, 4)), f32::from_bits(word(b, 8)));
    for c in ok {
        let x = vec3(&c.inputs[0]);
        let target = vec3(&c.inputs[2]);
        let k = f32::from_bits(word(&c.inputs[3], 0));
        let dt = f32::from_bits(word(&c.inputs[4], 0));
        let got = smooth_vec3(x, target, k, dt);
        for (i, g) in got.to_array().iter().enumerate() {
            let exe = word(&c.outputs[0], 4 * i);
            assert!(g.to_bits() == exe || host_default_nan(g.to_bits(), exe), "case {} component {i} (k {k} dt {dt})", c.index);
        }
    }
}

/// `0x96BC7C`, `D3DXQuaternionNormalize` (the exe's `jmp` thunk into `d3dx9_36.dll`, whose body the harness maps from the memory
/// dump and runs): every row is compared bit for bit with [`mercs2_core::d3dx::quaternion_normalize`], except the rows the
/// harness marks (`# nan:` lines: two NaN operands in one SSE instruction, where the emulator is known to differ from the
/// processor), which are not evidence. The exe's invalid-operation NaN `0xFFC00000` and this host's `0x7FC00000` are the
/// one pair `host_default_nan` allows (zero and infinite quaternions).
#[test]
fn fn_0096bc7c_quaternion_normalize() {
    use mercs2_core::d3dx::quaternion_normalize;
    let v = load(include_str!("fn_vectors/0096bc7c.vec"), "0x0096bc7c");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (307, 0));
    let mut compared = 0;
    for c in ok {
        if !v.is_evidence(c.index) {
            continue;
        }
        let q = [0usize, 4, 8, 12].map(|o| f32::from_bits(word(&c.inputs[1], o)));
        let got = quaternion_normalize(q);
        for (i, g) in got.iter().enumerate() {
            let exe = word(&c.outputs[1], 4 * i);
            assert!(g.to_bits() == exe || host_default_nan(g.to_bits(), exe), "case {} component {i} q {q:?}: port {:#010x} exe {exe:#010x}", c.index, g.to_bits());
        }
        compared += 1;
    }
    assert!(compared >= 300, "{compared} rows are evidence");
}
