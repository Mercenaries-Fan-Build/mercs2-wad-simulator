//! Job r3_widget: the exe's own machine code for the widget and text helpers this job names, run on the vectors
//! `mercs2_probe fn-vectors` wrote from each spec in `tests/fn_vectors/`, against the port's own items.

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

    /// The 16-bit little-endian units of a captured buffer.
    pub fn units(b: &[u8]) -> Vec<u16> {
        b.as_chunks::<2>().0.iter().map(|p| u16::from_le_bytes(*p)).collect()
    }

    /// 16-bit units as the little-endian bytes the exe holds them in.
    pub fn bytes_of(u: &[u16]) -> Vec<u8> {
        u.iter().flat_map(|w| w.to_le_bytes()).collect()
    }
}

use mercs2_ui::widget::{narrow_to_wide, wide_copy_padded, wide_eq, wide_len, wide_to_narrow, WidgetKind, WidgetTree};
use support::{bytes_of, units};

/// The largest unit count the spec of `0x00626D20` passes (its `count: 300` case).
const COPY_COUNT_MAX: i32 = 300;

/// A buffer argument as the port's function takes it: NULL is an empty input.
fn some_units(b: &[u8]) -> Option<Vec<u16>> {
    if b.is_empty() {
        None
    } else {
        Some(units(b))
    }
}

/// `0x00626D00`, the length of a 16-bit string (`wide_len`): EAX is the port's count on every row.
#[test]
fn fn_00626d00_wide_len() {
    let text = include_str!("fn_vectors/00626d00.vec");
    let v = support::load(text, "0x00626d00");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every row of the vectors returns");
    assert!(ok.len() >= 90, "the generated and the long-string rows");
    let (mut empty, mut long) = (0, 0);
    for c in ok {
        let n = wide_len(&units(&c.inputs[0]));
        assert_eq!(c.output_u32(0) as usize, n, "case {} length", c.index);
        empty += usize::from(n == 0);
        long += usize::from(n >= 510);
    }
    assert!(empty > 0 && long >= 5, "the empty string and the long ones are reached: {empty}, {long}");
}

/// `0x00626C50`, a 16-bit string to a byte buffer by the low bytes, cut to 511 (`wide_to_narrow`): EAX is the
/// count, the destination holds the bytes and a zero after them and every other byte as it was.
#[test]
fn fn_00626c50_wide_to_narrow() {
    let text = include_str!("fn_vectors/00626c50.vec");
    let v = support::load(text, "0x00626c50");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every row of the vectors returns");
    assert!(ok.len() >= 90, "the generated and the long-string rows");
    let (mut null, mut cut, mut empty, mut plain) = (0, 0, 0, 0);
    for c in ok {
        let src = some_units(&c.inputs[0]);
        let mut dest = vec![0xCDu8; c.outputs[1].len()];
        let count = match wide_to_narrow(src.as_deref()) {
            Some(bytes) => {
                dest[..bytes.len()].copy_from_slice(&bytes);
                dest[bytes.len()] = 0;
                bytes.len()
            }
            None => 0,
        };
        assert_eq!(c.output_u32(0) as usize, count, "case {} count", c.index);
        assert_eq!(dest, c.outputs[1], "case {} destination", c.index);
        match &src {
            None => null += 1,
            Some(s) if wide_len(s) >= 0x200 => {
                assert_eq!(count, 0x1FF, "case {}: a length of 512 or more is cut", c.index);
                cut += 1;
            }
            Some(_) if count == 0 => empty += 1,
            Some(_) => plain += 1,
        }
    }
    assert!(null > 0 && cut >= 3 && empty > 0 && plain > 0, "every branch is reached: {null} {cut} {empty} {plain}");
}

/// `0x00626CA0`, a byte string to 16-bit units under a limit (`narrow_to_wide`): EAX is the count and the
/// destination is the port's, unit for unit, every other unit as it was. The limits are 1 and up and -1.
#[test]
fn fn_00626ca0_narrow_to_wide() {
    let text = include_str!("fn_vectors/00626ca0.vec");
    let v = support::load(text, "0x00626ca0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every row of the vectors returns");
    assert!(ok.len() >= 100, "the generated and the explicit rows");
    let (mut null, mut unlimited, mut cut, mut empty) = (0, 0, 0, 0);
    for c in ok {
        let limit = c.input_u32(0) as i32;
        assert!(limit >= 1 || limit == -1, "case {}: the spec keeps the limit where the exe stays inside the buffer", c.index);
        let src = if c.inputs[1].is_empty() { None } else { Some(c.inputs[1].clone()) };
        let mut dest = vec![0xCDCDu16; c.outputs[1].len() / 2];
        let count = narrow_to_wide(limit, src.as_deref(), &mut dest);
        assert_eq!(c.output_u32(0) as i32, count, "case {} count", c.index);
        assert_eq!(bytes_of(&dest), c.outputs[1], "case {} destination", c.index);
        match &src {
            None => null += 1,
            Some(s) => {
                let len = s.iter().position(|&b| b == 0).unwrap_or(s.len()) as i32;
                unlimited += usize::from(limit == -1);
                cut += usize::from(limit != -1 && limit <= len);
                empty += usize::from(count == 0);
            }
        }
    }
    assert!(null > 0 && unlimited > 0 && cut > 0 && empty > 0, "every branch is reached: {null} {unlimited} {cut} {empty}");
}

/// `0x00626D20`, a 16-bit string copied for `count` units and zero-padded (`wide_copy_padded`): the destination
/// is the port's, unit for unit, every unit past the count as it was.
#[test]
fn fn_00626d20_wide_copy_padded() {
    let text = include_str!("fn_vectors/00626d20.vec");
    let v = support::load(text, "0x00626d20");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every row of the vectors returns");
    assert!(ok.len() >= 90, "the generated and the explicit rows");
    let (mut none, mut padded, mut cut) = (0, 0, 0);
    for c in ok {
        let src = units(&c.inputs[0]);
        let count = c.input_u32(2) as i32;
        assert!(count <= COPY_COUNT_MAX, "case {}: count {count} is past the spec's largest", c.index);
        let mut dest = vec![0xCDCDu16; c.outputs[0].len() / 2];
        wide_copy_padded(&mut dest, &src, count);
        assert_eq!(bytes_of(&dest), c.outputs[0], "case {} destination", c.index);
        let len = wide_len(&src) as i32;
        none += usize::from(count <= 0);
        padded += usize::from(count > len + 1);
        cut += usize::from(count > 0 && count <= len);
    }
    assert!(none > 0 && padded > 0 && cut > 0, "every branch is reached: {none} {padded} {cut}");
}

/// `0x00626D60`, the equality of two 16-bit strings (`wide_eq`): AL is the port's answer on every row.
#[test]
fn fn_00626d60_wide_eq() {
    let text = include_str!("fn_vectors/00626d60.vec");
    let v = support::load(text, "0x00626d60");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every row of the vectors returns");
    assert!(ok.len() >= 100, "the generated and the explicit rows");
    let (mut equal, mut unequal, mut null) = (0, 0, 0);
    for c in ok {
        let (a, b) = (some_units(&c.inputs[0]), some_units(&c.inputs[1]));
        let eq = wide_eq(a.as_deref(), b.as_deref());
        assert_eq!(c.output_u32(0) & 0xFF, u32::from(eq), "case {} answer", c.index);
        if a.is_none() || b.is_none() {
            null += 1;
        } else if eq {
            equal += 1;
        } else {
            unequal += 1;
        }
    }
    assert!(equal > 0 && unequal > 0 && null > 0, "every outcome is reached: {equal} {unequal} {null}");
}

/// `0x0061AF90`, the corrected rect stored (`Widget::set_corrected_location`): the exe's bytes `+0x40..+0x50` are the
/// port's four words bit for bit, the exe writes nothing else, and the port's other fields do not move.
#[test]
fn fn_0061af90_set_corrected_location() {
    let text = include_str!("fn_vectors/0061af90.vec");
    let v = support::load(text, "0x0061af90");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every row of the vectors returns");
    assert!(ok.len() >= 60, "the generated and the NaN rows");
    for c in ok {
        let (w, rect) = (&c.inputs[0], &c.inputs[1]);
        assert_eq!(&c.outputs[0][..0x40], &w[..0x40], "case {}: the exe writes only +0x40..+0x50", c.index);
        let words: [f32; 4] = std::array::from_fn(|i| f32::from_bits(u32::from_le_bytes(rect[i * 4..i * 4 + 4].try_into().expect("a word"))));
        let mut tree = WidgetTree::new();
        let h = tree.create(WidgetKind::Container);
        let before = tree.get(h).expect("widget").clone();
        tree.get_mut(h).expect("widget").set_corrected_location(words);
        let after = tree.get(h).expect("widget");
        let bits: Vec<u8> = after.corrected_location.iter().flat_map(|f| f.to_bits().to_le_bytes()).collect();
        assert_eq!(bits, c.outputs[0][0x40..0x50], "case {} rect", c.index);
        assert_eq!(after.location, before.location, "case {}: the authored rect stays", c.index);
        assert_eq!(after.color, before.color, "case {}: the colour stays", c.index);
    }
}
