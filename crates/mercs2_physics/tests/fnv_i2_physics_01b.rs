//! Job `i2_physics_01b`: the exe's own bytes (`mercs2_probe fn-vectors`, specs in `tests/fn_vectors/`, vectors beside them)
//! against the port's items in `hkp/shape.rs`, `joint.rs`, `chain.rs` and `buoyancy.rs`, bit for bit. One `#[test]` per
//! exe function, named `fn_<va>_<what>`.

use mercs2_formats::fn_vectors::Case;
use mercs2_physics::hkp::chain::BallSocketChain;
use mercs2_physics::hkp::joint::{Axes, JointData, LimitedHinge, RagdollLimits};
use mercs2_physics::hkp::shape::{BoxShape, SphereShape};

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file, check it is for `function` and for the image above, and that every case returned.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty(), "the vectors file has no case");
        let other = v.cases.iter().filter(|c| c.end != End::Returned).count();
        assert_eq!(other, 0, "every case returns");
        v
    }

    /// The little-endian word at `off` of a captured or input buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// A float word is a signalling NaN: exponent all ones, a nonzero mantissa with its top bit clear.
    pub fn is_signalling(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// The emulator keeps a signalling NaN's bits through `fld m32`; a real x87 quiets it at the load (Intel's manual,
    /// INFERRED here: no hardware run). On a row with a signalling-NaN float input only, the top mantissa bit of every NaN
    /// float output is set on both sides before the comparison; every other row compares bit for bit.
    pub fn quiet_if(row_has_signalling: bool, bits: u32) -> u32 {
        if row_has_signalling && bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// Whether any float word at `offsets` of `buf` is a signalling NaN.
    pub fn has_signalling(buf: &[u8], offsets: &[usize]) -> bool {
        offsets.iter().any(|&o| is_signalling(word(buf, o)))
    }

    /// Case `c`'s `i`th captured output.
    pub fn out(c: &Case, i: usize) -> &[u8] {
        &c.outputs[i]
    }
}

/// The four floats at `base`, `base + 4`, ... of an input buffer.
fn row3(b: &[u8], off: usize) -> [f32; 3] {
    [support::float(b, off), support::float(b, off + 4), support::float(b, off + 8)]
}

/// Three rows of four words at `off`, `off + 0x10`, `off + 0x20`: the axes a data object holds, the fourth word of each row
/// not modelled by the port.
fn axes_at(b: &[u8], off: usize) -> Axes {
    [row3(b, off), row3(b, off + 0x10), row3(b, off + 0x20)]
}

/// The result byte an isValid writes: 0 or 1 at `out[0]`, the other bytes of its buffer as the spec filled them (0xCD).
fn check_valid_byte(c: &Case, port: bool) {
    let out = support::out(c, 0);
    assert_eq!(out[0], u8::from(port), "case {}: result byte", c.index);
    assert!(out[1..].iter().all(|&b| b == 0xCD), "case {}: the other bytes of out are untouched", c.index);
}

/// 0x8E8D60 (`hkpBallSocketChainData` add link): the array grows when full, the link's two pivots are copied to
/// `data[size]` and the size goes up by one.
#[test]
fn fn_008e8d60_chain_add_link() {
    let v = support::load(include_str!("fn_vectors/008e8d60.vec"), "0x008e8d60");
    let (mut grown, mut kept) = (0, 0);
    for c in &v.cases {
        let (this, buf, a, b) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3]);
        let size = support::word(this, 0x1c) as usize;
        let mut chain = BallSocketChain::new();
        for e in 0..size {
            chain.add_link(row3(buf, 0x20 * e), row3(buf, 0x20 * e + 0x10));
        }
        chain.add_link(row3(a, 0), row3(b, 0));
        let (out_self, out_buf, out_mem) = (support::out(c, 0), support::out(c, 1), support::out(c, 2));
        assert_eq!(support::word(out_self, 0x1c) as usize, chain.links.len(), "case {} size", c.index);
        assert!(support::word(out_self, 0x20) & 0x3fff_ffff > size as u32, "case {}: the capacity holds the new link", c.index);
        // Where the array is afterwards: the old block (`buf`) or the grow's new block (the harness allocator's first block).
        let data = support::word(out_self, 0x18);
        let moved = data != support::word(this, 0x18);
        let elements: &[u8] = if moved {
            grown += 1;
            &out_mem[(data - 0x0C00_0000) as usize..]
        } else {
            kept += 1;
            out_buf
        };
        for e in 0..=size {
            let at = 0x20 * e;
            let link = chain.links[e];
            for k in 0..3 {
                assert_eq!(support::word(elements, at + 4 * k), link.pivot_a[k].to_bits(), "case {} link {e} pivot A lane {k}", c.index);
                assert_eq!(support::word(elements, at + 0x10 + 4 * k), link.pivot_b[k].to_bits(), "case {} link {e} pivot B lane {k}", c.index);
            }
            // The w words are not in the port's links: the exe copies them as they were.
            let (wa, wb) = if e < size { (support::word(buf, at + 0xc), support::word(buf, at + 0x1c)) } else { (support::word(a, 0xc), support::word(b, 0xc)) };
            assert_eq!(support::word(elements, at + 0xc), wa, "case {} link {e} pivot A w", c.index);
            assert_eq!(support::word(elements, at + 0x1c), wb, "case {} link {e} pivot B w", c.index);
        }
    }
    assert!(grown > 0 && kept > 0, "both paths are in the vectors: {grown} grown, {kept} in place");
}

/// 0x8E8DD0 (`hkpBallSocketChainData` constructor): the whole object. The port holds the links array, tau, damping, cfm and
/// maxErrorDistance; the words it has no field for are the exe's header (vtable `0xB5995C`, the u16 ones at `+6` and
/// `+0xC`, the zero at `+8`), `+0x10` (`0x8FACB0`'s slot body stores the code address `0x8FAC90`) and `+0x14` (the object's
/// own address, stored by `0x8FACB0`); every other byte is what the case gave.
#[test]
fn fn_008e8dd0_chain_ctor() {
    let v = support::load(include_str!("fn_vectors/008e8dd0.vec"), "0x008e8dd0");
    let chain = BallSocketChain::new();
    let this_address = support::word(support::out(&v.cases[0], 0), 0x14);
    for c in &v.cases {
        let (input, out) = (&c.inputs[0], support::out(c, 0));
        let w = |b: &[u8], off: usize| support::word(b, off);
        assert_eq!(w(out, 0), 0x00B5_995C, "case {} vtable", c.index);
        assert_eq!(w(out, 4) >> 16, 1, "case {} u16 at +6", c.index);
        assert_eq!(w(out, 4) & 0xffff, w(input, 4) & 0xffff, "case {} u16 at +4 untouched", c.index);
        assert_eq!(w(out, 8), 0, "case {} +8", c.index);
        assert_eq!(w(out, 0xc) & 0xffff, 1, "case {} u16 at +0xC", c.index);
        assert_eq!(w(out, 0xc) >> 16, w(input, 0xc) >> 16, "case {} u16 at +0xE untouched", c.index);
        assert_eq!(w(out, 0x10), 0x008F_AC90, "case {} +0x10", c.index);
        assert_eq!(w(out, 0x14), this_address, "case {} +0x14 is the object's own address", c.index);
        assert_eq!(w(out, 0x18), 0, "case {} links data: no allocation", c.index);
        assert_eq!(chain.links.capacity(), 0);
        assert_eq!(w(out, 0x1c) as usize, chain.links.len(), "case {} links size", c.index);
        assert_eq!(w(out, 0x20), 0x8000_0000 | chain.links.capacity() as u32, "case {} links capacity and flags", c.index);
        assert_eq!(w(out, 0x24), chain.tau.to_bits(), "case {} tau", c.index);
        assert_eq!(w(out, 0x28), chain.damping.to_bits(), "case {} damping", c.index);
        assert_eq!(w(out, 0x2c), chain.cfm.to_bits(), "case {} cfm", c.index);
        assert_eq!(w(out, 0x30), chain.max_error_distance.to_bits(), "case {} maxErrorDistance", c.index);
        assert_eq!(out[0x34..], input[0x34..], "case {} the rest is untouched", c.index);
    }
}

/// 0x8A81B0 (`hkpBoxShape` vtable slot 11): out = the four words of halfExtents.
#[test]
fn fn_008a81b0_box_positive_extent() {
    let v = support::load(include_str!("fn_vectors/008a81b0.vec"), "0x008a81b0");
    for c in &v.cases {
        let this = &c.inputs[0];
        let he = [0x20, 0x24, 0x28, 0x2c].map(|o| support::float(this, o));
        let snan = support::has_signalling(this, &[0x20, 0x24, 0x28, 0x2c]);
        let shape = BoxShape { radius: 0.0, half_extents: he };
        let got = shape.positive_extent();
        for (k, lane) in got.iter().enumerate() {
            let exe = support::quiet_if(snan, support::word(support::out(c, 0), 4 * k));
            assert_eq!(support::quiet_if(snan, lane.to_bits()), exe, "case {} lane {k}", c.index);
        }
    }
}

/// 0x8A82E0 (`hkpBoxShape` vtable slot 15, getCentre): out = (+0, +0, +0, +0).
#[test]
fn fn_008a82e0_box_centre() {
    let v = support::load(include_str!("fn_vectors/008a82e0.vec"), "0x008a82e0");
    let shape = BoxShape::new([1.0, 2.0, 3.0, 0.0], 0.0);
    for c in &v.cases {
        let got = shape.centre();
        for (k, lane) in got.iter().enumerate() {
            assert_eq!(lane.to_bits(), support::word(support::out(c, 0), 4 * k), "case {} lane {k}", c.index);
        }
    }
}

/// 0x8A91E0 (`hkpSphereShape` vtable slot 15, getCentre): out = (+0, +0, +0, +0).
#[test]
fn fn_008a91e0_sphere_centre() {
    let v = support::load(include_str!("fn_vectors/008a91e0.vec"), "0x008a91e0");
    let shape = SphereShape { radius: 1.0 };
    for c in &v.cases {
        let got = shape.centre();
        for (k, lane) in got.iter().enumerate() {
            assert_eq!(lane.to_bits(), support::word(support::out(c, 0), 4 * k), "case {} lane {k}", c.index);
        }
    }
}

/// 0x8A9200 (`hkpSphereShape` vtable slot 11): out = (+0, +0, +0, +0).
#[test]
fn fn_008a9200_sphere_positive_extent() {
    let v = support::load(include_str!("fn_vectors/008a9200.vec"), "0x008a9200");
    let shape = SphereShape { radius: 1.0 };
    for c in &v.cases {
        let got = shape.positive_extent();
        for (k, lane) in got.iter().enumerate() {
            assert_eq!(lane.to_bits(), support::word(support::out(c, 0), 4 * k), "case {} lane {k}", c.index);
        }
    }
}

/// 0x8DFBB0 (`hkpLimitedHingeConstraintData` isValid): both frames' axes orthonormal (0x88D1D0 inside), the motor off or the
/// limit on.
#[test]
fn fn_008dfbb0_hinge_is_valid() {
    let v = support::load(include_str!("fn_vectors/008dfbb0.vec"), "0x008dfbb0");
    let (mut passed, mut failed) = (0, 0);
    for c in &v.cases {
        let this = &c.inputs[0];
        let mut hinge = LimitedHinge::new();
        hinge.frames.axes_a = axes_at(this, 0x20);
        hinge.frames.axes_b = axes_at(this, 0x60);
        hinge.motor_enabled = this[0xa2] != 0;
        hinge.limit.enabled = this[0xc2] != 0;
        let valid = hinge.is_valid();
        check_valid_byte(c, valid);
        if valid {
            passed += 1;
        } else {
            failed += 1;
        }
    }
    assert!(passed > 0 && failed > 0, "both answers occur: {passed} valid, {failed} not");
}

/// 0x8E9770 (`hkpRagdollLimitsData` isValid): both frames' axes orthonormal, the cone's and the twist's and the plane's angle
/// bounds in order.
#[test]
fn fn_008e9770_ragdoll_limits_is_valid() {
    let v = support::load(include_str!("fn_vectors/008e9770.vec"), "0x008e9770");
    let (mut passed, mut failed) = (0, 0);
    for c in &v.cases {
        let this = &c.inputs[0];
        let mut limits = RagdollLimits::new();
        limits.frames.axes_a = axes_at(this, 0x20);
        limits.frames.axes_b = axes_at(this, 0x50);
        limits.twist.min_angle = support::float(this, 0x88);
        limits.twist.max_angle = support::float(this, 0x8c);
        limits.cone.min_angle = support::float(this, 0x9c);
        limits.cone.max_angle = support::float(this, 0xa0);
        limits.plane.min_angle = support::float(this, 0xb0);
        limits.plane.max_angle = support::float(this, 0xb4);
        let valid = limits.is_valid();
        check_valid_byte(c, valid);
        if valid {
            passed += 1;
        } else {
            failed += 1;
        }
    }
    assert!(passed > 0 && failed > 0, "both answers occur: {passed} valid, {failed} not");
}

/// 0x8E9870 (`hkpRagdollLimitsData` cone offset byte): `this + 0x9A` := 0x10 for a nonzero low byte of the flag, else 0.
#[test]
fn fn_008e9870_cone_offset_memory() {
    let v = support::load(include_str!("fn_vectors/008e9870.vec"), "0x008e9870");
    for c in &v.cases {
        let flag = support::word(&c.inputs[1], 0) & 0xff != 0;
        let mut limits = RagdollLimits::new();
        limits.set_cone_offset_memory(flag);
        let out = support::out(c, 0);
        for (i, &b) in out.iter().enumerate() {
            let want = if i == 0x9a { limits.cone.offset_memory } else { c.inputs[0][i] };
            assert_eq!(b, want, "case {} byte {i:#x}", c.index);
        }
    }
}

/// The object `0x8E9940` builds, as the port's [`RagdollLimits`] holds it: the 0xB8 bytes, every word. The words the port
/// has no field for are the exe's own header: the vtable `0xB599F4` (`+0`), the reference count word (`+4`, u16 at `+6` is 1),
/// and the atoms' type words (`+0x10` 4, `+0x80` 0xF, `+0x94` and `+0xA8` 0x10).
fn ragdoll_limits_object(l: &RagdollLimits) -> Vec<u8> {
    let mut o = vec![0u8; 0xc0];
    let put32 = |o: &mut Vec<u8>, at: usize, x: u32| o[at..at + 4].copy_from_slice(&x.to_le_bytes());
    let put16 = |o: &mut Vec<u8>, at: usize, x: u16| o[at..at + 2].copy_from_slice(&x.to_le_bytes());
    put32(&mut o, 0, 0x00B5_99F4);
    put16(&mut o, 6, 1);
    put16(&mut o, 0x10, 4);
    for (base, axes) in [(0x20, l.frames.axes_a), (0x50, l.frames.axes_b)] {
        for (r, row) in axes.iter().enumerate() {
            for (k, x) in row.iter().enumerate() {
                put32(&mut o, base + 0x10 * r + 4 * k, x.to_bits());
            }
        }
    }
    put16(&mut o, 0x80, 0xf);
    o[0x82] = u8::from(l.twist.enabled);
    o[0x83] = l.twist.twist_axis;
    o[0x84] = l.twist.reference_axis;
    put32(&mut o, 0x88, l.twist.min_angle.to_bits());
    put32(&mut o, 0x8c, l.twist.max_angle.to_bits());
    put32(&mut o, 0x90, l.twist.tau.to_bits());
    for (base, cone) in [(0x94, l.cone), (0xa8, l.plane)] {
        put16(&mut o, base, 0x10);
        o[base + 2] = u8::from(cone.enabled);
        o[base + 3] = cone.axis_a;
        o[base + 4] = cone.axis_b;
        o[base + 5] = cone.mode;
        o[base + 6] = cone.offset_memory;
        put32(&mut o, base + 8, cone.min_angle.to_bits());
        put32(&mut o, base + 12, cone.max_angle.to_bits());
        put32(&mut o, base + 16, cone.tau.to_bits());
    }
    o
}

/// 0x8E9940 (`hkpRagdollLimitsData` constructor): the whole object, word for word.
#[test]
fn fn_008e9940_ragdoll_limits_ctor() {
    let v = support::load(include_str!("fn_vectors/008e9940.vec"), "0x008e9940");
    let want = ragdoll_limits_object(&RagdollLimits::new());
    for c in &v.cases {
        let got = support::out(c, 0);
        assert_eq!(got.len(), want.len());
        for off in (0..want.len()).step_by(4) {
            assert_eq!(support::word(got, off), support::word(&want, off), "case {} word at {off:#x}", c.index);
        }
    }
}

/// 0x8E9730 (`hkpRagdollLimitsData` getConstraintInfo): `0x8F5310` over the atom stream, written to the info record.
#[test]
fn fn_008e9730_ragdoll_limits_constraint_info() {
    let v = support::load(include_str!("fn_vectors/008e9730.vec"), "0x008e9730");
    let info = JointData::RagdollLimits(RagdollLimits::new()).info();
    for c in &v.cases {
        let out = support::out(c, 0);
        // 0x8F5310's own words, which the port's ConstraintInfo has no field for: +0 is zeroed, +0x14 is the stream size it was
        // given (0xAC), +0x10 the stream's address (the emulator's, not compared).
        assert_eq!(support::word(out, 0), 0, "case {} info + 0", c.index);
        assert_eq!(support::word(out, 0x14), 0xac, "case {} stream size", c.index);
        assert_eq!(support::word(out, 4) as usize, info.schema_bytes, "case {} sizeOfSchemas", c.index);
        assert_eq!(support::word(out, 8) as usize, info.solver_results, "case {} numSolverResults", c.index);
        assert_eq!(support::word(out, 0xc) as usize, info.elem_temps, "case {} numSolverElemTemps", c.index);
    }
}
