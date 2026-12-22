//! The lane p2_physics_1's exe functions against the exe's own bytes. Each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine
//! code run in the emulator on the spec's cases), feeds the same inputs to the port's own item that does the function's
//! work, and compares every captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --dump <chris-jacobs-mid-mission.dmp> --out tests/fn_vectors/<va>.vec`.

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

    /// The cases that returned, and how many did not: the exe's `fault`, `limit`, `left` and `badstack` rows.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian dword at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// Four lanes of floats at `off`.
    pub fn lanes(b: &[u8], off: usize) -> [f32; 4] {
        core::array::from_fn(|k| f32::from_bits(word(b, off + 4 * k)))
    }

    /// Writes the dword `v` at `off`.
    pub fn put_u32(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// Writes four lanes of floats at `off`.
    pub fn put_lanes(b: &mut [u8], off: usize, v: [f32; 4]) {
        for (k, lane) in v.iter().enumerate() {
            put_u32(b, off + 4 * k, lane.to_bits());
        }
    }

    fn is_nan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0
    }

    /// A row is a signalling-NaN row when a float input is a signalling NaN (exponent all ones, mantissa not zero,
    /// quiet bit clear): the harness keeps those bits and the processor quiets them (lane brief, NaN section one).
    pub fn signalling_nan_row(c: &Case) -> bool {
        c.inputs.iter().any(|b| (0..b.len()).step_by(4).any(|off| is_nan(word(b, off)) && word(b, off) & 0x0040_0000 == 0))
    }

    /// The exe's and the port's dword agree: bit for bit, or on a signalling-NaN row both NaNs with the quiet bit set
    /// (lane brief, NaN section one), or the exe's invalid-operation NaN `0xFFC00000` against the arm64 `0x7FC00000`
    /// (lane brief, NaN section two: this machine is not an x86).
    fn same_float(exe: u32, port: u32, snan_row: bool) -> bool {
        if exe == port {
            return true;
        }
        let quiet = |x: u32| if snan_row && is_nan(x) { x | 0x0040_0000 } else { x };
        if quiet(exe) == quiet(port) {
            return true;
        }
        exe == 0xFFC0_0000 && port == 0x7FC0_0000
    }

    /// Every dword of the captured buffer `exe` agrees with `port`, as [`same_float`] says.
    pub fn assert_agree(exe: &[u8], port: &[u8], snan_row: bool) {
        assert_eq!(exe.len(), port.len());
        for off in (0..exe.len()).step_by(4) {
            let (e, p) = (word(exe, off), word(port, off));
            assert!(same_float(e, p, snan_row), "dword at {off:#x}: exe {e:#010x}, port {p:#010x}");
        }
    }
}

use mercs2_formats::phy2_wrapper::Node;
use mercs2_physics::hkp::body::{matrix_to_transform, node_local_matrix, Cinfo};
use mercs2_physics::hkp::motion::Motion;
use mercs2_physics::hkp::ufloat8::encode;
use support::{assert_agree, lanes, load, put_lanes, put_u32, returned, signalling_nan_row, word};

/// The motion's fields at the exe's offsets (the layout of `hkp::motion::Motion`: `+0x08` type, `+0x09`..`+0x0E`
/// deactivation, `+0x10`..`+0xA0` the motion state and the sweep, `+0xB0`..`+0xBE` radius, damping, limits and class,
/// `+0xC0`..`+0xE0` inertia and velocities, `+0xF0`..`+0x118` deactivation references). The bytes the struct does not
/// model (its vtable at `+0x00`, the padding) stay as the buffer had them.
fn write_motion(m: &Motion, b: &mut [u8]) {
    b[0x08] = m.motion_type;
    b[0x09] = m.deactivation_integrate_counter;
    b[0x0A..0x0C].copy_from_slice(&m.deactivation_num_inactive_frames[0].to_le_bytes());
    b[0x0C..0x0E].copy_from_slice(&m.deactivation_num_inactive_frames[1].to_le_bytes());
    for (k, col) in m.rotation.iter().enumerate() {
        put_lanes(b, 0x10 + 0x10 * k, *col);
    }
    put_lanes(b, 0x40, m.translation);
    put_lanes(b, 0x50, m.com0);
    put_lanes(b, 0x60, m.com1);
    put_lanes(b, 0x70, m.rot0);
    put_lanes(b, 0x80, m.rot1);
    put_lanes(b, 0x90, m.com_local);
    put_lanes(b, 0xA0, m.delta_angle);
    put_u32(b, 0xB0, m.object_radius.to_bits());
    put_u32(b, 0xB4, m.linear_damping.to_bits());
    put_u32(b, 0xB8, m.angular_damping.to_bits());
    b[0xBC] = m.max_linear_velocity;
    b[0xBD] = m.max_angular_velocity;
    b[0xBE] = m.deactivation_class;
    put_lanes(b, 0xC0, m.inertia_and_mass_inv);
    put_lanes(b, 0xD0, m.linear_velocity);
    put_lanes(b, 0xE0, m.angular_velocity);
    put_lanes(b, 0xF0, m.deactivation_ref_position[0]);
    put_lanes(b, 0x100, m.deactivation_ref_position[1]);
    put_u32(b, 0x110, m.deactivation_ref_orientation[0]);
    put_u32(b, 0x114, m.deactivation_ref_orientation[1]);
}

/// `0x0043D080`, thiscall: ECX = the destination byte's buffer, [esp+4] = a pointer to the float x. The exe reads x's bits
/// (`mov edi,[ecx]`), leaves `eax` = the ECX it was given (`mov eax,ecx`), and jumps through slot `0x0245511C` into the
/// table search. The captures: `eax` (the passed-through pointer), `edx` (the index, unwrapped), and the destination
/// buffer, whose first byte is the stored index. The port's `encode` (`hkp/ufloat8.rs:55`) is the search; the test
/// compares the stored byte and `edx`'s low byte on all 16 bytes of the buffer. `eax` is the harness's buffer address,
/// so the test checks only that it is the same for every row (it is the passed-through ECX, not the search's result).
#[test]
fn fn_0043d080_encodes_the_float_to_its_table_index() {
    let v = load(include_str!("fn_vectors/0043d080.vec"), "0x0043d080");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (68, 0));
    let eax0 = word(&ok[0].outputs[0], 0);
    let mut past_last_entry = 0usize;
    for c in &ok {
        assert_eq!(word(&c.outputs[0], 0), eax0, "eax is the passed-through destination pointer, the same for every row");
        let x = f32::from_bits(word(&c.inputs[1], 0));
        let mut port = c.inputs[0].clone();
        port[0] = encode(x);
        let edx = word(&c.outputs[1], 0);
        past_last_entry += usize::from(edx == 256);
        assert_eq!(c.outputs[2], port, "x bits {:#010x}: exe and port differ", word(&c.inputs[1], 0));
        assert_eq!(edx & 0xff, u32::from(port[0]), "x bits {:#010x}: edx differs", word(&c.inputs[1], 0));
    }
    assert!(past_last_entry > 0, "some case is past the last table entry (index 256 wraps to 0 in the byte)");
}

/// `0x008F6030(motion, position, rotation)`, thiscall, `ret 8`: the box motion constructor. It calls the base motion
/// constructor `0x8DF590` (run as the exe has it), then writes the box vtable at `+0x00`, `1.0` at `+0xC0`..`+0xCC` and the
/// type byte 4 at `+0x08`. The port's [`Motion::new`] is that constructor: it leaves `+0xBC`..`+0xBE` to the caller, so the
/// test passes the buffer's own bytes there. The port's Motion has no vtable word: the test checks that the exe writes the
/// box's `0xB5921C` at `+0x00` and keeps the exe's word. `eax` ends as the motion pointer: compared as the same in every row.
#[test]
fn fn_008f6030_builds_the_box_motion_at_the_position_turned_by_the_rotation() {
    let v = load(include_str!("fn_vectors/008f6030.vec"), "0x008f6030");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (65, 0));
    let eax0 = word(&ok[0].outputs[0], 0);
    for c in ok {
        assert_eq!(word(&c.outputs[0], 0), eax0, "eax ends as the motion pointer, the same in every row");
        let exe = &c.outputs[1];
        // Not modelled by the port's Motion (no field): the vtable word at +0x00, the two bytes at +0x04 the exe leaves as the
        // caller had them, and the word 1 at +0x06 that the base constructor 0x8DF599 writes. Their exe values are asserted
        // here; every other byte is compared with the port.
        let caller = &c.inputs[0];
        assert_eq!(word(exe, 0), 0xB5_921C, "the exe writes the box's vtable at +0x00");
        assert_eq!(&exe[4..6], &caller[4..6], "the exe leaves +0x04..+0x05 as the caller had them");
        assert_eq!(&exe[6..8], &[1, 0], "the exe writes the word 1 at +0x06 (base constructor 0x8DF599)");
        let m = Motion::new(lanes(&c.inputs[1], 0), lanes(&c.inputs[2], 0), caller[0xBC], caller[0xBD], caller[0xBE]);
        let mut port = caller.clone();
        write_motion(&m, &mut port);
        port[0..8].copy_from_slice(&exe[0..8]);
        assert_agree(exe, &port, signalling_nan_row(c));
    }
}

/// `0x00407730(matrix in eax, transform in edi)`, cdecl: the `hkTransform` of a matrix, its rotation from the quaternion
/// `0x8231D0` gives (the exe runs that callee and `0x88D070` as they are), its translation the matrix's row 3 with w = 0.
/// The captures `eax`, `edx` and `xmm0` are the exe's scratch registers at the return (a quaternion pointer, a register, the
/// zeroed w): not results, not compared. The transform (`edi`, 0x40 bytes) is compared whole with the port's
/// [`mercs2_physics::hkp::body::matrix_to_transform`].
#[test]
fn fn_00407730_turns_a_matrix_into_the_transform_of_its_rotation_and_translation() {
    let v = load(include_str!("fn_vectors/00407730.vec"), "0x00407730");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (62, 0));
    for c in ok {
        let mut m = [0.0f32; 16];
        for (i, lane) in m.iter_mut().enumerate() {
            *lane = f32::from_bits(word(&c.inputs[0], 4 * i));
        }
        let t = matrix_to_transform(&m);
        // The transform is an `out` argument, so the caller's buffer starts as zeros here; the port writes all sixteen
        // floats (rotation +0x00..+0x2F, translation and w +0x30..+0x3F), which is every byte the exe's writes cover.
        let mut port = vec![0u8; 0x40];
        for (i, lane) in t.iter().enumerate() {
            put_u32(&mut port, 4 * i, lane.to_bits());
        }
        assert_agree(&c.outputs[3], &port, signalling_nan_row(c));
    }
}

/// `0x008D4AD0`, thiscall, `ret 0`: the cinfo constructor. It writes the identity inertia at `+0x50`, `+0x60`, `+0x70`
/// (the diagonal ones), zero com at `+0x80`, mass 1.0 at `+0x90`, the damping, friction, restitution and velocity limits
/// from the image's constants, the motion type byte 1 at `+0xB0` and the quality byte 0 at `+0xB3`. The port's [`Cinfo::new`]
/// holds every one of those. The exe also writes bytes the port's `Cinfo` has no field for: `+0x04` (zero), `+0x08` (byte 1),
/// `+0x0A` (word 0xFFFF), `+0x30..+0x4C` (zero), `+0xAC` (the constant `0xB12A50`, -1.0), `+0xB1`, `+0xB2` (bytes 2) and
/// `+0xB4..+0xB6` (zero). The test asserts those exe values and copies them into the port's buffer; `+0x0C..+0x0F` the exe
/// leaves as the caller had them. `eax` ends as the buffer pointer: compared as the same in every row.
#[test]
fn fn_008d4ad0_fills_the_cinfo_with_the_identity_inertia_and_the_defaults() {
    let v = load(include_str!("fn_vectors/008d4ad0.vec"), "0x008d4ad0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (62, 0));
    let eax0 = word(&ok[0].outputs[0], 0);
    for c in ok {
        assert_eq!(word(&c.outputs[0], 0), eax0, "eax ends as the buffer pointer, the same in every row");
        let exe = &c.outputs[1];
        let caller = &c.inputs[0];
        assert_eq!(word(exe, 0x04), 0, "the exe writes zero at +0x04");
        assert_eq!(exe[0x08], 1, "the exe writes the byte 1 at +0x08");
        assert_eq!(&exe[0x0A..0x0C], &[0xFF, 0xFF], "the exe writes the word 0xFFFF at +0x0A");
        assert_eq!(&exe[0x0C..0x10], &caller[0x0C..0x10], "the exe leaves +0x0C..+0x0F as the caller had them");
        for off in (0x30..0x50).step_by(4) {
            assert_eq!(word(exe, off), 0, "the exe writes zero at {off:#x}");
        }
        assert_eq!(word(exe, 0xAC), 0xBF80_0000, "the exe writes [0xB12A50] (-1.0) at +0xAC");
        assert_eq!(&exe[0xB1..0xB3], &[2, 2], "the exe writes the bytes 2 at +0xB1 and +0xB2");
        assert_eq!(&exe[0xB4..0xB7], &[0, 0, 0], "the exe writes zero bytes at +0xB4..+0xB6");

        let cinfo = Cinfo::new();
        let mut port = caller.clone();
        for r in [0x04..0x08, 0x08..0x09, 0x0A..0x0C, 0x30..0x50, 0xAC..0xB0, 0xB1..0xB3, 0xB4..0xB7] {
            port[r.clone()].copy_from_slice(&exe[r]);
        }
        put_u32(&mut port, 0x00, cinfo.filter_info);
        put_lanes(&mut port, 0x10, cinfo.position);
        put_lanes(&mut port, 0x20, cinfo.rotation);
        for (r, row) in cinfo.inertia.iter().enumerate() {
            put_lanes(&mut port, 0x50 + 0x10 * r, *row);
        }
        put_lanes(&mut port, 0x80, cinfo.com);
        put_u32(&mut port, 0x90, cinfo.mass.to_bits());
        put_u32(&mut port, 0x94, cinfo.linear_damping.to_bits());
        put_u32(&mut port, 0x98, cinfo.angular_damping.to_bits());
        put_u32(&mut port, 0x9C, cinfo.friction.to_bits());
        put_u32(&mut port, 0xA0, cinfo.restitution.to_bits());
        put_u32(&mut port, 0xA4, cinfo.max_linear_velocity.to_bits());
        put_u32(&mut port, 0xA8, cinfo.max_angular_velocity.to_bits());
        port[0xB0] = cinfo.motion_type;
        port[0xB3] = cinfo.quality as u8;
        assert_agree(exe, &port, signalling_nan_row(c));
    }
}

/// `0x0041BE30(quaternion in eax, translation in edi, matrix out esi)`, cdecl: a node's local matrix. It normalises the
/// quaternion and turns it into the rotation through the two D3DX imports (run by the emulator from the library), then
/// writes the translation's three floats at `+0x30`..`+0x38` and 1.0 at `+0x3C`. The port's [`node_local_matrix`] takes the
/// node's rotation (`+0x10`) and translation (`+0x04`); the test builds that node from the vectors' inputs and compares the
/// whole 0x40-byte matrix. `eax` ends as the matrix pointer (a harness address), not compared.
#[test]
fn fn_0041be30_builds_the_node_matrix_from_its_quaternion_and_translation() {
    let v = load(include_str!("fn_vectors/0041be30.vec"), "0x0041be30");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (61, 0));
    for c in ok {
        let node = Node {
            translation: [
                f32::from_bits(word(&c.inputs[1], 0)),
                f32::from_bits(word(&c.inputs[1], 4)),
                f32::from_bits(word(&c.inputs[1], 8)),
            ],
            rotation: lanes(&c.inputs[0], 0),
            hash: 0,
            hier_index: 0,
            mass: None,
            shape: None,
            joint: None,
            parent: None,
            first_child: None,
            next_sibling: None,
        };
        let m = node_local_matrix(&node);
        let mut port = vec![0u8; 0x40];
        for (i, lane) in m.iter().enumerate() {
            put_u32(&mut port, 4 * i, lane.to_bits());
        }
        assert_agree(&c.outputs[0], &port, signalling_nan_row(c));
    }
}
