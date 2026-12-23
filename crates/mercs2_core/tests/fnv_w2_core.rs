//! The queue `0x12761B0`'s unsubscribe and compaction, the component pool descriptors and their registrar, and
//! `d3dx9_36.dll`'s three axis rotations, against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same
//! inputs to the port's item and compares the outputs bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --dump <memory dump> --out tests/fn_vectors/<va>.vec`.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: u32) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(format!("0x{function:08x}").as_str()), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// Every row, all of which returned, `rows` of them.
    pub fn all_returned(v: &Vectors, rows: usize) -> &[Case] {
        let returned = v.cases.iter().filter(|c| c.end == End::Returned).count();
        assert_eq!((returned, v.cases.len()), (rows, rows), "every row of the vectors file returned");
        &v.cases
    }

    /// The little-endian word at byte offset `o` of `b`.
    pub fn word(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    }

    pub fn half(b: &[u8], o: usize) -> u16 {
        u16::from_le_bytes([b[o], b[o + 1]])
    }

    pub fn put(b: &mut [u8], o: usize, w: u32) {
        b[o..o + 4].copy_from_slice(&w.to_le_bytes());
    }

    pub fn put_half(b: &mut [u8], o: usize, w: u16) {
        b[o..o + 2].copy_from_slice(&w.to_le_bytes());
    }
}

use mercs2_core::broadcast::{BroadcastQueue, Channel};
use mercs2_core::d3dx;
use mercs2_core::registry::{ClassRegistrar, PoolDescriptor, EXE_CLASSES};
use support::{all_returned, half, load, put, put_half, word};

/// The queue `0x12761B0` holds 8 records of 16 bytes (`0x12761D8..0x1276258`).
const SLOTS: usize = 8;

/// The queue of the globals: the count word `[0x12761B0]` (at most 8 records; a count of 0 or less holds none), the
/// subscribed byte, the 8 pending words, the mask bytes and, where the spec gives them, the records.
fn queue_of(count: &[u8], subscribed: u8, pending: &[u8], masks: &[u8], records: Option<&[u8]>) -> BroadcastQueue<[u8; 16], u8> {
    let count = word(count, 0) as i32;
    assert!(count <= SLOTS as i32, "a count of {count} in a queue of {SLOTS}");
    let held = (0..count.max(0) as usize)
        .map(|i| (records.map_or([0; 16], |r| r[16 * i..16 * i + 16].try_into().expect("16 bytes")), masks[i]))
        .collect();
    let pending = (0..8).map(|k| word(pending, 4 * k) as i32).collect();
    BroadcastQueue::from_state_with_capacity(held, subscribed, pending, SLOTS).expect("the case's state fits the queue")
}

/// The count, mask bytes and records the port holds against the exe's, the slots below the count.
fn check_slots(q: &BroadcastQueue<[u8; 16], u8>, count: &[u8], masks: &[u8], records: Option<&[u8]>, case: u32) {
    assert_eq!(q.len() as u32, word(count, 0), "case {case}: the count [0x12761B0]");
    for (i, (record, mask)) in q.records().iter().enumerate() {
        assert_eq!(*mask, masks[i], "case {case}: mask {i}");
        if let Some(r) = records {
            assert_eq!(record[..], r[16 * i..16 * i + 16], "case {case}: record {i}");
        }
    }
}

fn pending_words(q: &BroadcastQueue<[u8; 16], u8>) -> Vec<u8> {
    q.pending().iter().flat_map(|p| p.to_le_bytes()).collect()
}

#[test]
fn fn_00423ca0_unsubscribe() {
    let v = load(include_str!("fn_vectors/00423ca0.vec"), 0x0042_3CA0);
    let (mut null, mut idle, mut compacted, mut kept) = (0, 0, 0, 0);
    for c in all_returned(&v, 189) {
        let [handle, subscribed, count, pending, masks, records] = [0, 1, 2, 3, 4, 5].map(|i| c.inputs[i].as_slice());
        // The function does not read the closed byte 0x1276260: a closed queue gives the same result.
        for closed in [false, true] {
            let mut q = queue_of(count, subscribed[0], pending, masks, Some(records));
            if closed {
                q.close();
            }
            let mut h = word(handle, 0);
            q.unsubscribe_handle(&mut h).unwrap_or_else(|e| panic!("case {}: {e}", c.index));
            assert_eq!(h, c.output_u32(0), "case {}: the handle's word", c.index);
            assert_eq!(q.subscribed(), c.outputs[1][0], "case {}: the subscribed byte", c.index);
            assert_eq!(pending_words(&q), c.outputs[3], "case {}: the pending counts", c.index);
            check_slots(&q, &c.outputs[2], &c.outputs[4], Some(&c.outputs[5]), c.index);
            assert_eq!(q.is_closed(), closed);
        }
        let h = word(handle, 0);
        if h == 0 {
            null += 1;
        } else if word(pending, 4 * (!h) as usize) == 0 {
            idle += 1;
        } else if word(&c.outputs[2], 0) < word(count, 0) {
            compacted += 1;
        } else {
            kept += 1;
        }
    }
    assert!(null > 0 && idle > 0 && compacted > 0 && kept > 0, "every branch: {null} {idle} {compacted} {kept}");
}

#[test]
fn fn_0041fe00_close() {
    let v = load(include_str!("fn_vectors/0041fe00.vec"), 0x0041_FE00);
    let mut moved = 0;
    for c in all_returned(&v, 134) {
        let [obj, subscribed, count, pending, masks, records] = [0, 1, 2, 3, 4, 5].map(|i| c.inputs[i].as_slice());
        let mut q = queue_of(count, subscribed[0], pending, masks, Some(records));
        let mut handle = word(obj, 0x10);
        q.unsubscribe_handle(&mut handle).unwrap_or_else(|e| panic!("case {}: {e}", c.index));
        let mut after = obj.to_vec();
        put(&mut after, 0x10, handle);
        assert_eq!(after, c.outputs[0], "case {}: the object", c.index);
        assert_eq!(q.subscribed(), c.outputs[1][0], "case {}: the subscribed byte", c.index);
        assert_eq!(pending_words(&q), c.outputs[3], "case {}: the pending counts", c.index);
        check_slots(&q, &c.outputs[2], &c.outputs[4], Some(&c.outputs[5]), c.index);
        if c.outputs[5] != records {
            moved += 1;
        }
    }
    assert!(moved > 0, "a case whose compaction moves a record");
}

#[test]
fn fn_00423e00_compact() {
    let v = load(include_str!("fn_vectors/00423e00.vec"), 0x0042_3E00);
    for c in all_returned(&v, 183) {
        let [count, records, masks] = [0, 1, 2].map(|i| c.inputs[i].as_slice());
        let mut q = queue_of(count, 0, &[0; 32], masks, Some(records));
        q.compact();
        check_slots(&q, &c.outputs[0], &c.outputs[2], Some(&c.outputs[1]), c.index);
    }
}

/// A handle no subscribe answers is refused and leaves the word and the queue as they were (the exe would read past
/// its 8 pending counts).
#[test]
fn unsubscribe_refuses_a_channel_past_the_mask() {
    let mut q = BroadcastQueue::<[u8; 16], u8>::with_capacity(SLOTS);
    let ch = q.subscribe().expect("a free bit");
    let mut handle = !8u32;
    assert!(q.unsubscribe_handle(&mut handle).is_err());
    assert!(q.unsubscribe(Channel(8)).is_err());
    assert_eq!((handle, q.subscribed()), (!8u32, 1));
    assert_eq!(q.unsubscribe(ch), Ok(()));
    assert_eq!(q.subscribed(), 0);
}

/// A [`PoolDescriptor`] from the descriptor's bytes.
fn descriptor_of(b: &[u8]) -> PoolDescriptor {
    PoolDescriptor {
        vtable: word(b, 0x00),
        word_04: half(b, 0x04),
        registration: half(b, 0x06),
        flags: word(b, 0x08),
        word_0c: word(b, 0x0C),
        word_10: word(b, 0x10),
        word_14: word(b, 0x14),
        vtable_18: word(b, 0x18),
        word_1c: word(b, 0x1C),
        count: word(b, 0x20) as i32,
        record_size: half(b, 0x24) as i16,
        chunk_shift: half(b, 0x26),
        chunk_size: word(b, 0x28),
        hash_seed: word(b, 0x2C),
        word_34: word(b, 0x34),
        word_38: word(b, 0x38),
        name_address: word(b, 0x3C),
        word_40: word(b, 0x40),
        word_48: word(b, 0x48),
    }
}

/// `base` with the descriptor's fields written at their offsets; the bytes with no field keep `base`'s.
fn bytes_of(d: &PoolDescriptor, base: &[u8]) -> Vec<u8> {
    let mut b = base.to_vec();
    for (o, w) in [
        (0x00, d.vtable),
        (0x08, d.flags),
        (0x0C, d.word_0c),
        (0x10, d.word_10),
        (0x14, d.word_14),
        (0x18, d.vtable_18),
        (0x1C, d.word_1c),
        (0x20, d.count as u32),
        (0x28, d.chunk_size),
        (0x2C, d.hash_seed),
        (0x34, d.word_34),
        (0x38, d.word_38),
        (0x3C, d.name_address),
        (0x40, d.word_40),
        (0x48, d.word_48),
    ] {
        put(&mut b, o, w);
    }
    put_half(&mut b, 0x04, d.word_04);
    put_half(&mut b, 0x06, d.registration);
    put_half(&mut b, 0x24, d.record_size as u16);
    put_half(&mut b, 0x26, d.chunk_shift);
    b
}

/// The registrar's state from the counter words and the two tables' slots, `slots` of them captured.
fn registrar_of(counters: &[u8], table: &[u8], flagged: &[u8], slots: usize) -> ClassRegistrar {
    let list = |count: u16, t: &[u8]| {
        assert!(usize::from(count) < slots, "a counter of {count} with {slots} slots captured");
        (0..usize::from(count)).map(|i| word(t, 4 * i)).collect::<Vec<u32>>()
    };
    ClassRegistrar { plain: list(half(counters, 0), table), flagged: list(half(counters, 4), flagged) }
}

/// The counters and the tables the port's registrar leaves, over the bytes before the call, against the exe's.
fn check_registrar(r: &ClassRegistrar, before: [&[u8]; 3], after: [&[u8]; 3], case: u32) {
    let mut counters = before[0].to_vec();
    put_half(&mut counters, 0, r.plain.len() as u16);
    put_half(&mut counters, 4, r.flagged.len() as u16);
    assert_eq!(counters, after[0], "case {case}: the counters");
    for (list, k, name) in [(&r.plain, 1, "0xEDBEC8"), (&r.flagged, 2, "0xEDBAC8")] {
        let mut t = before[k].to_vec();
        for (i, a) in list.iter().enumerate() {
            put(&mut t, 4 * i, *a);
        }
        assert_eq!(t, after[k], "case {case}: the table {name}");
    }
}

#[test]
fn fn_0064a770_register() {
    let v = load(include_str!("fn_vectors/0064a770.vec"), 0x0064_A770);
    let cases = all_returned(&v, 10);
    // The descriptor's address is the harness's buffer: row 0 (both counters 0, flag clear) stores it in slot 0.
    let address = word(&cases[0].outputs[2], 0);
    assert_ne!(address, 0);
    let (mut plain, mut flagged) = (0, 0);
    for c in cases {
        let [desc, counters, table, second] = [0, 1, 2, 3].map(|i| c.inputs[i].as_slice());
        let mut bytes = desc.to_vec();
        bytes.resize(0x4C, 0);
        let mut d = descriptor_of(&bytes);
        let mut r = registrar_of(counters, table, second, 16);
        r.register(&mut d, address);
        assert_eq!(bytes_of(&d, &bytes)[..desc.len()], c.outputs[0][..], "case {}: the descriptor", c.index);
        check_registrar(&r, [counters, table, second], [&c.outputs[1], &c.outputs[2], &c.outputs[3]], c.index);
        if d.flags & 8 != 0 {
            flagged += 1;
        } else {
            plain += 1;
        }
    }
    assert!(plain > 0 && flagged > 0, "both lists");
}

/// The row of [`EXE_CLASSES`] for the initialiser at `va` against its vectors: every byte of the descriptor, the
/// registrar's counters and tables, and the class's name (the capture at `0xBC4C00`).
fn initialiser(va: u32, text: &str) {
    let class = EXE_CLASSES.iter().find(|c| c.initialiser == va).unwrap_or_else(|| panic!("no row for 0x{va:06X}"));
    let v = load(text, va);
    for c in all_returned(&v, 3) {
        let at = format!("0x{va:06X} case {}", c.index);
        let [desc, counters, table, second] = [0, 1, 2, 3].map(|i| c.inputs[i].as_slice());
        let mut r = registrar_of(counters, table, second, 4);
        let d = class.initialise(&mut r);
        assert_eq!(bytes_of(&d, desc), c.outputs[0], "{at}: the descriptor");
        check_registrar(&r, [counters, table, second], [&c.outputs[1], &c.outputs[2], &c.outputs[3]], c.index);
        let start = (word(&c.outputs[0], 0x3C) - 0x00BC_4C00) as usize;
        let mut name = class.name.as_bytes().to_vec();
        name.push(0);
        assert_eq!(c.outputs[4][start..start + name.len()], name[..], "{at}: the name");
    }
}

macro_rules! initialisers {
    ($($test:ident $va:literal $file:literal,)*) => {
        $(
            #[test]
            fn $test() {
                initialiser($va, include_str!($file));
            }
        )*

        #[test]
        fn every_class_row_has_an_initialiser_test() {
            assert_eq!([$($va),*], EXE_CLASSES.map(|c| c.initialiser));
        }
    };
}

initialisers! {
    fn_0063fee0_human_animation_system 0x0063_FEE0 "fn_vectors/0063fee0.vec",
    fn_006404c0_controller_vehicle 0x0064_04C0 "fn_vectors/006404c0.vec",
    fn_006405a0_controller_car 0x0064_05A0 "fn_vectors/006405a0.vec",
    fn_00640650_controller_boat 0x0064_0650 "fn_vectors/00640650.vec",
    fn_00640700_controller_tank 0x0064_0700 "fn_vectors/00640700.vec",
    fn_00641620_landing_zone 0x0064_1620 "fn_vectors/00641620.vec",
    fn_006416d0_cash_value 0x0064_16D0 "fn_vectors/006416d0.vec",
    fn_006418f0_seat_parameters 0x0064_18F0 "fn_vectors/006418f0.vec",
    fn_006419b0_entrance_parameters 0x0064_19B0 "fn_vectors/006419b0.vec",
    fn_006436b0_color_animation 0x0064_36B0 "fn_vectors/006436b0.vec",
    fn_00643760_scale_animation 0x0064_3760 "fn_vectors/00643760.vec",
    fn_00643800_sticky 0x0064_3800 "fn_vectors/00643800.vec",
    fn_00643af0_carryable 0x0064_3AF0 "fn_vectors/00643af0.vec",
    fn_006457e0_runtime_animation_params 0x0064_57E0 "fn_vectors/006457e0.vec",
    fn_006458a0_runtime_layer_id 0x0064_58A0 "fn_vectors/006458a0.vec",
    fn_00645960_runtime_rider_dive_enter 0x0064_5960 "fn_vectors/00645960.vec",
    fn_00645a20_runtime_rider_crawl_exit 0x0064_5A20 "fn_vectors/00645a20.vec",
    fn_00645b00_runtime_vehicle_crawl_exits 0x0064_5B00 "fn_vectors/00645b00.vec",
}

#[test]
fn fn_00640560_set_chunk_size() {
    let v = load(include_str!("fn_vectors/00640560.vec"), 0x0064_0560);
    for c in all_returned(&v, 77) {
        let obj = c.inputs[0].as_slice();
        let mut d = descriptor_of(obj);
        d.set_chunk_size(c.input_u32(1) as i32);
        assert_eq!(bytes_of(&d, obj), c.outputs[0], "case {} n {:#x}", c.index, c.input_u32(1));
    }
}

#[test]
fn fn_00645ad0_pool_bytes() {
    let v = load(include_str!("fn_vectors/00645ad0.vec"), 0x0064_5AD0);
    for c in all_returned(&v, 108) {
        let obj = c.inputs[0].as_slice();
        assert_eq!(descriptor_of(obj).pool_bytes(), c.output_u32(0), "case {}", c.index);
        assert_eq!(obj, c.outputs[1], "case {}: the descriptor is not written", c.index);
    }
}

type Layout = fn(f32, f32) -> [f32; 16];
type Rotation = fn(f32) -> [f32; 16];

/// One rotation against its rows. `elements` are the matrix places of the sine, the cosine, the negated sine and the
/// second cosine. The emulator's `fsincos` is the host's, so a row's sine and cosine words are no evidence of the exe's: on every row the port's layout is given those
/// two words and compared whole (the places and the sign the library's code stores them with), and the angle's function
/// is compared on the elements that hold neither, and whole at +0 and −0, where `fsincos` is exact.
fn rotation(text: &str, function: u32, layout: Layout, public: Rotation, elements: [usize; 4]) {
    let [sine, cosine, ..] = elements;
    let v = load(text, function);
    let mut zeros = 0;
    for c in all_returned(&v, 29) {
        let angle = c.input_f32(1);
        let exe: Vec<u32> = (0..16).map(|i| word(&c.outputs[0], 4 * i)).collect();
        let bits = |m: [f32; 16]| m.map(f32::to_bits).to_vec();
        assert_eq!(bits(layout(f32::from_bits(exe[sine]), f32::from_bits(exe[cosine]))), exe, "case {}: the layout", c.index);
        let got = bits(public(angle));
        for i in (0..16).filter(|i| !elements.contains(i)) {
            assert_eq!(got[i], exe[i], "case {}: element {i}", c.index);
        }
        if angle == 0.0 {
            zeros += 1;
            assert_eq!(got, exe, "case {}: angle {:#010x}", c.index, angle.to_bits());
        }
    }
    assert_eq!(zeros, 2, "+0 and -0");
}

#[test]
fn fn_0096bc88_rotation_x_layout_and_zero() {
    let text = include_str!("fn_vectors/0096bc88.vec");
    rotation(text, 0x0096_BC88, d3dx::rotation_x_from_sine_cosine, d3dx::matrix_rotation_x, [6, 5, 9, 10]);
}

#[test]
fn fn_0096bc8e_rotation_y_layout_and_zero() {
    let text = include_str!("fn_vectors/0096bc8e.vec");
    rotation(text, 0x0096_BC8E, d3dx::rotation_y_from_sine_cosine, d3dx::matrix_rotation_y, [8, 0, 2, 10]);
}

#[test]
fn fn_0096bc9a_rotation_z_layout_and_zero() {
    let text = include_str!("fn_vectors/0096bc9a.vec");
    rotation(text, 0x0096_BC9A, d3dx::rotation_z_from_sine_cosine, d3dx::matrix_rotation_z, [1, 0, 4, 5]);
}

/// The angle's sine goes where the layout takes the sine and its cosine where it takes the cosine: at a quarter turn
/// the sine elements are ±1 and the cosine elements near 0.
#[test]
fn the_rotations_hand_sine_and_cosine_over_in_order() {
    let quarter = std::f32::consts::FRAC_PI_2;
    for (m, sine, cosine) in [(d3dx::matrix_rotation_x(quarter), 6, 5), (d3dx::matrix_rotation_y(quarter), 8, 0), (d3dx::matrix_rotation_z(quarter), 1, 0)] {
        assert_eq!(m[sine], 1.0);
        assert!(m[cosine].abs() < 1e-6, "{m:?}");
    }
}
