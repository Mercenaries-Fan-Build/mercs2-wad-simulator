//! The mode 1 frame-rate controller's exe functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine code
//! run in the emulator on the spec's cases), feeds the same inputs to the port's own item that does the function's work, and
//! compares every captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --dump <memory dump> --out tests/fn_vectors/<va>.vec`.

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

    /// The rows that returned, with `rows` the number the test expects. Without a slot every row returns.
    pub fn all_returned(v: &Vectors, rows: usize) -> Vec<&Case> {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (rows, 0), "every row of the vectors file returned");
        ok
    }

    /// The rows that returned for a function that runs through the SecuROM VM entry `0x4F5DD0`: the harness resolves the VM's
    /// own slot `0x02A4001C` at its first read, inside the run, and the first row of every run ends `fault` at `0x024F02DA`
    /// (`# via: 0 | slot 0x02A4001C -> … bytes of body differ from the file` in the file's header; later rows run the body as
    /// the first resolved it). Row 0 is that row and is not compared; every other row must have returned.
    pub fn returned_after_the_first(v: &Vectors, rows: usize) -> Vec<&Case> {
        let first = &v.cases[0];
        assert_eq!((first.index, first.end), (0, End::Fault), "row 0 is the run's first through the slot");
        assert!(first.detail.contains("0x024F02DA"), "row 0 ends at the VM entry's bytecode: {}", first.detail);
        let ok: Vec<&Case> = v.cases.iter().skip(1).filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - 1 - ok.len()), (rows, 0), "every row after the first returned");
        ok
    }

    /// The little-endian word at byte offset `o` of `b`.
    pub fn word(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    }

    pub fn put(b: &mut [u8], o: usize, w: u32) {
        b[o..o + 4].copy_from_slice(&w.to_le_bytes());
    }

    pub fn f(b: &[u8], o: usize) -> f32 {
        f32::from_bits(word(b, o))
    }

    /// An invalid operation gives `0xFFC00000` on any x86 processor and `0x7FC00000` on the arm64 machine the tests run on
    /// (BRIEF_LANE.md, "The NaN an invalid operation gives"); where the exe's word is exactly the first and the port's
    /// exactly the second they are the same result. Nothing else is loosened.
    pub fn same_f32(want: u32, got: u32) -> bool {
        want == got || (want == 0xFFC0_0000 && got == 0x7FC0_0000)
    }
}

use mercs2_core::timestep::{weighted_sum, FrameController, FrameRing, HISTORY_SLOTS, RING_SLOTS, RING_WEIGHT_BITS};
use support::{f, put, word};

/// A ring from `b` at the offsets of the ring object: `+0` dirty, `+4` sum, `+8` head, `+0xC` tail, `+0x10` count, `+0x14`
/// full, `+0x18` data, `+0x58` weights.
fn ring_of(b: &[u8]) -> FrameRing {
    FrameRing {
        dirty: b[0] != 0,
        sum: f(b, 4),
        head: word(b, 8) as i32,
        tail: word(b, 0xC) as i32,
        count: word(b, 0x10) as i32,
        full: b[0x14] != 0,
        data: std::array::from_fn(|i| f(b, 0x18 + 4 * i)),
        weights: std::array::from_fn(|i| f(b, 0x58 + 4 * i)),
    }
}

/// Write the ring's words over `b` (the ring object's offsets).
fn put_ring(b: &mut [u8], r: &FrameRing) {
    b[0] = u8::from(r.dirty);
    put(b, 4, r.sum.to_bits());
    put(b, 8, r.head as u32);
    put(b, 0xC, r.tail as u32);
    put(b, 0x10, r.count as u32);
    b[0x14] = u8::from(r.full);
    for i in 0..RING_SLOTS {
        put(b, 0x18 + 4 * i, r.data[i].to_bits());
        put(b, 0x58 + 4 * i, r.weights[i].to_bits());
    }
}

/// `0x4F5BF0`, `FrameRing::new`: the register argument `esi` is the ring buffer; the exe writes `+0` .. `+0x15` and the 16
/// weights at `+0x58` and leaves the three padding bytes and the 16 data slots as the case gave them.
#[test]
fn fn_004f5bf0_ring_init() {
    let v = support::load(include_str!("fn_vectors/004f5bf0.vec"), "0x004f5bf0");
    for c in support::all_returned(&v, 21) {
        let (before, after) = (&c.inputs[0], &c.outputs[0]);
        let mut want = before.clone();
        let ring = FrameRing::new();
        want[0] = u8::from(ring.dirty);
        put(&mut want, 4, ring.sum.to_bits());
        put(&mut want, 8, ring.head as u32);
        put(&mut want, 0xC, ring.tail as u32);
        put(&mut want, 0x10, ring.count as u32);
        want[0x14] = u8::from(ring.full);
        for (i, w) in ring.weights.iter().enumerate() {
            put(&mut want, 0x58 + 4 * i, w.to_bits());
        }
        assert_eq!(after, &want, "case {} the ring after the init", c.index);
        assert_eq!(RING_WEIGHT_BITS, ring.weights.map(f32::to_bits), "the table is the weights");
    }
}

/// `0x8405C0`, `weighted_sum`: `eax` = the pair count, the two arrays on the stack, the sum in `xmm0`.
#[test]
fn fn_008405c0_weighted_sum() {
    let v = support::load(include_str!("fn_vectors/008405c0.vec"), "0x008405c0");
    for c in support::all_returned(&v, 309) {
        let n = c.input_u32(0) as i32;
        let (a, b) = (&c.inputs[1], &c.inputs[2]);
        let n = usize::try_from(n).unwrap_or(0);
        assert!(n <= RING_SLOTS, "case {} n {n}: the buffers hold {RING_SLOTS} pairs", c.index);
        let a: Vec<f32> = (0..n).map(|i| f(a, 4 * i)).collect();
        let b: Vec<f32> = (0..n).map(|i| f(b, 4 * i)).collect();
        let got = weighted_sum(&a, &b);
        assert!(support::same_f32(word(&c.outputs[0], 0), got.to_bits()), "case {} n {n}: exe {:#010X}, port {:#010X}", c.index, word(&c.outputs[0], 0), got.to_bits());
    }
}

/// `0x4F5DD0`, `FrameRing::segments`: `ecx` = the ring `+8`, the two runs written through `esi`, `edi` and the two stack
/// arguments. The pointers are turned into slot numbers with the ring's own address (the buffer holds it at `+0x80`).
#[test]
fn fn_004f5dd0_ring_segments() {
    let v = support::load(include_str!("fn_vectors/004f5dd0.vec"), "0x004f5dd0");
    // Every head, tail and full byte a ring can hold: 16 x 16 x 2.
    let mut states = std::collections::HashSet::new();
    for c in support::returned_after_the_first(&v, 817) {
        let mut ring_bytes = vec![0u8; 0x98];
        let rg = &c.inputs[0];
        ring_bytes[8..0x18].copy_from_slice(&rg[8..0x18]);
        let ring = ring_of(&ring_bytes);
        let base = word(&c.outputs[4], 0x80);
        let slot = |p: u32| ((p - base - 0x18) / 4) as usize;
        let [first, second] = ring.segments();
        for (run, (p, n)) in [(first, (0, 1)), (second, (2, 3))] {
            let (ptr, len) = (word(&c.outputs[p], 0), word(&c.outputs[n], 0));
            match run {
                None => assert_eq!((ptr, len), (0, 0), "case {} no run", c.index),
                Some((at, count)) => assert_eq!((slot(ptr), len as usize), (at, count), "case {} run", c.index),
            }
        }
        for (i, out) in c.outputs[..4].iter().enumerate() {
            assert_eq!(&out[4..], &[0xE1 + i as u8; 12], "case {} the rest of output buffer {i} is as filled", c.index);
        }
        assert_eq!(&c.outputs[4][..0x88], &rg[..0x88], "case {} the ring words are untouched", c.index);
        if (0..16).contains(&ring.head) && (0..16).contains(&ring.tail) {
            states.insert((ring.head, ring.tail, ring.full));
        }
    }
    assert_eq!(states.len(), 16 * 16 * 2, "every state of head, tail and the full byte");
}

/// `0x4F5D40`, `FrameRing::average`: the stack argument is the ring; the sum comes back in `xmm0` and the ring's `+0` and `+4`
/// are written.
#[test]
fn fn_004f5d40_ring_average() {
    let v = support::load(include_str!("fn_vectors/004f5d40.vec"), "0x004f5d40");
    let (mut dirty, mut clean) = (0, 0);
    for c in support::returned_after_the_first(&v, 313) {
        let before = &c.inputs[0];
        let mut ring = ring_of(before);
        if ring.dirty {
            dirty += 1;
        } else {
            clean += 1;
        }
        let got = ring.average();
        let mut want = before.clone();
        put_ring(&mut want, &ring);
        assert_eq!(&c.outputs[0], &want, "case {} the ring after the average", c.index);
        assert!(support::same_f32(word(&c.outputs[1], 0), got.to_bits()), "case {} xmm0", c.index);
    }
    assert!(dirty > 0 && clean > 0, "both branches are reached");
}

/// The controller's bytes the constructor `0x4F4B30` writes, over `before`.
fn ctor_bytes(before: &[u8], c: &FrameController) -> Vec<u8> {
    let mut b = before.to_vec();
    put(&mut b, 0, c.rate as u32);
    put(&mut b, 4, c.fewest as u32);
    put(&mut b, 8, c.most as u32);
    put(&mut b, 0xC, c.margin_a.to_bits());
    put(&mut b, 0x10, c.margin_b.to_bits());
    put(&mut b, 0x14, c.wait_fewer.to_bits());
    put(&mut b, 0x18, c.wait_more.to_bits());
    b[0x1C] = c.strict;
    let mut ring = ring_of(&b[0x20..0xB8]);
    ring.dirty = c.ring.dirty;
    ring.sum = c.ring.sum;
    (ring.head, ring.tail, ring.count, ring.full) = (c.ring.head, c.ring.tail, c.ring.count, c.ring.full);
    ring.weights = c.ring.weights;
    let mut r = b[0x20..0xB8].to_vec();
    put_ring(&mut r, &ring);
    b[0x20..0xB8].copy_from_slice(&r);
    for (o, w) in [(0xB8, c.steps), (0xBC, c.base_steps), (0xC0, c.fewer_frames), (0xC4, c.more_frames), (0xC8, c.history_head), (0xCC, c.history_tail), (0xD0, c.history_count)] {
        put(&mut b, o, w as u32);
    }
    b[0xD4] = u8::from(c.history_full);
    b
}

/// `0x4F4B30`, `FrameController::new`: the object is `edi`, the eight arguments are on the stack. The exe stores the low byte
/// of the last argument, and so does the port (`strict` is a `u8`).
#[test]
fn fn_004f4b30_controller_new() {
    let v = support::load(include_str!("fn_vectors/004f4b30.vec"), "0x004f4b30");
    for c in support::all_returned(&v, 45) {
        let before = &c.inputs[0];
        let ctrl = FrameController::new(c.input_u32(1) as i32, c.input_u32(2) as i32, c.input_u32(3) as i32, [c.input_f32(4), c.input_f32(5)], [c.input_f32(6), c.input_f32(7)], (c.input_u32(8) & 0xFF) as u8);
        let want = ctor_bytes(before, &ctrl);
        assert_eq!(&c.outputs[0], &want, "case {} the object after the constructor", c.index);
    }
}

/// A controller from the first `0x218` bytes of an object: the history holds its first 40 pairs.
fn controller_of(b: &[u8]) -> FrameController {
    let mut c = FrameController::new(word(b, 0) as i32, word(b, 4) as i32, word(b, 8) as i32, [f(b, 0xC), f(b, 0x10)], [f(b, 0x14), f(b, 0x18)], b[0x1C]);
    c.ring = ring_of(&b[0x20..0xB8]);
    c.steps = word(b, 0xB8) as i32;
    c.base_steps = word(b, 0xBC) as i32;
    c.fewer_frames = word(b, 0xC0) as i32;
    c.more_frames = word(b, 0xC4) as i32;
    c.history_head = word(b, 0xC8) as i32;
    c.history_tail = word(b, 0xCC) as i32;
    c.history_count = word(b, 0xD0) as i32;
    c.history_full = b[0xD4] != 0;
    for i in 0..40 {
        c.history[i] = (f(b, 0xD8 + 8 * i), f(b, 0xDC + 8 * i));
    }
    c
}

/// The first `0x218` bytes of the port's controller.
fn bytes_of(c: &FrameController, before: &[u8]) -> Vec<u8> {
    let mut b = ctor_bytes(before, c);
    let mut r = b[0x20..0xB8].to_vec();
    put_ring(&mut r, &c.ring);
    b[0x20..0xB8].copy_from_slice(&r);
    for i in 0..40 {
        put(&mut b, 0xD8 + 8 * i, c.history[i].0.to_bits());
        put(&mut b, 0xDC + 8 * i, c.history[i].1.to_bits());
    }
    b
}

/// `0x4F4BC0`, `FrameController::update`: `esi` is the controller, the frame time and the steps are on the stack.
#[test]
fn fn_004f4bc0_controller_update() {
    let v = support::load(include_str!("fn_vectors/004f4bc0.vec"), "0x004f4bc0");
    let (mut moved, mut waited, mut skipped) = (0, 0, 0);
    for c in support::returned_after_the_first(&v, 207) {
        let before = &c.inputs[0];
        let mut ctrl = controller_of(before);
        let (dt, steps) = (c.input_f32(1), c.input_u32(2) as i32);
        // The update loops `steps` times: the spec gives -2..10.
        assert!(steps <= 10, "case {} steps {steps}", c.index);
        ctrl.update(dt, steps);
        let want = bytes_of(&ctrl, before);
        let got = &c.outputs[0];
        assert_eq!(got.len(), want.len());
        for o in (0..got.len()).step_by(4) {
            assert!(support::same_f32(word(got, o), word(&want, o)), "case {} +{o:#X}: exe {:#010X}, port {:#010X}", c.index, word(got, o), word(&want, o));
        }
        if word(got, 0xB8) != word(before, 0xB8) {
            moved += 1;
        } else if word(got, 0xC0) != word(before, 0xC0) || word(got, 0xC4) != word(before, 0xC4) {
            waited += 1;
        }
        if steps <= 0 {
            skipped += 1;
        }
    }
    assert!(moved > 0 && waited > 0 && skipped > 0, "the cases change the steps, count frames, and skip the loop: {moved} {waited} {skipped}");
    assert_eq!(HISTORY_SLOTS, 256);
}
