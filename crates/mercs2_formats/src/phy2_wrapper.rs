//! The `PHY2` chunk's records past its Havok packfile, as pc-v10's body construction reads them: the node
//! tree, each node's mass record and shape record, and the packfile objects the shape records name.
//!
//! A `PHY2` body is `[48-byte header][Havok 5.5 packfile][records][trailer]`. The records are four arrays
//! back to back, their counts in the header:
//!
//! ```text
//! header +0x08  node count     nodes, 68 B each,   framed 0xAAAAAAAA … 0xBBBBBBBB (+0x40)
//! header +0x0C  mass count     masses, 108 B each, framed 0xCCCCCCCC … 0xDDDDDDDD (+0x68)
//! header +0x10  shape count    shapes, 108 B each, framed 0xEEEEEEEE … 0xFFFFFFFF (+0x68)
//! header +0x14  joint count    joints, 280 B each, framed 0xAAAABBBB … 0xAAAACCCC (+0x114)
//! header +0x20  packfile size  the records start at 48 + this
//! ```
//!
//! The trailer after the joint array holds the arrays some shape records point at (their `+0x04`,
//! `+0x0C`, `+0x4C` words; the `WpMeshShape16` vertex pool, [`crate::havok::MeshShape`]); body
//! construction reads none of it.
//!
//! The loader relocates the records in place: a pointer word is a body-absolute byte offset that becomes
//! body base + offset, `0xFFFFFFFF` becomes null, and a shape record's `+0x64` (here a `WpArray` index)
//! becomes the shape object's address. That is the comparison of the file with the relocated copy of model
//! `0xB1EB099F` in the capture `20261103_new-game-first-mission-start` (body base `0x29665510`: of 1,281
//! words every one matches the file under those rules except 23, the 22 shape pointers and one `+0x4C`;
//! [`havok_contact/body_construction.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/body_construction.md) §1.1 and [`b1/survey_notes.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/b1/survey_notes.md) §10 in the notes repo). The per-model
//! physics object holds the first node (`+0x28` = body base + records start, `0x2966A9D0`) and the nodes
//! that carry a mass record in node order (`+0x2C`, count `+0x30` = 6, the same capture). The code that
//! relocates the records is in the SecuROM-moved code and is not read; the layout above is what the
//! records of every shipped model decode to (`tests/phy2_wrapper_retail.rs`).
//!
//! Field offsets are the readers' in the exe (`FUN_00418000`, `FUN_00418320`, `FUN_0041A670`,
//! `FUN_0041ACD0`, `FUN_0041AF50`, the layer selector at `0x247ECD0`; `body_construction.md` §1.1).

use crate::havok::{decode_mesh_shape16, parse_packfile_raw, MeshShape, RawPackfile, HAVOK_MAGIC};
use crate::mopp::MoppInfo;

/// The header in front of the packfile.
pub const HEADER_LEN: usize = 48;
/// A node record's size.
pub const NODE_LEN: usize = 68;
/// A mass record's size.
pub const MASS_LEN: usize = 108;
/// A shape record's size.
pub const SHAPE_LEN: usize = 108;
/// A joint record's size.
pub const JOINT_LEN: usize = 280;

const NODE_START: u32 = 0xAAAA_AAAA;
const NODE_END: u32 = 0xBBBB_BBBB;
const MASS_START: u32 = 0xCCCC_CCCC;
const MASS_END: u32 = 0xDDDD_DDDD;
const SHAPE_START: u32 = 0xEEEE_EEEE;
const SHAPE_END: u32 = 0xFFFF_FFFF;
const JOINT_START: u32 = 0xAAAA_BBBB;
const JOINT_END: u32 = 0xAAAA_CCCC;
/// A pointer word that stands for null.
const NULL: u32 = 0xFFFF_FFFF;

/// The 48-byte header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Phy2Header {
    /// `+0x00`: 0x39 in the file; the relocated header of model `0xB1EB099F` holds the body size here.
    pub word00: u32,
    /// `+0x04`: the model's name hash.
    pub name_hash: u32,
    /// `+0x08`.
    pub node_count: u32,
    /// `+0x0C`.
    pub mass_count: u32,
    /// `+0x10`.
    pub shape_count: u32,
    /// `+0x14`.
    pub joint_count: u32,
    /// `+0x18`, `+0x1C`: not read by body construction.
    pub words18: [u32; 2],
    /// `+0x20`: the packfile's byte size.
    pub packfile_size: u32,
    /// `+0x24`..`+0x2F`.
    pub words24: [u32; 3],
}

/// A node (68 bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// `+0x04` the local translation.
    pub translation: [f32; 3],
    /// `+0x10` the local rotation, a quaternion (x, y, z, w).
    pub rotation: [f32; 4],
    /// `+0x20` the node's name hash.
    pub hash: u32,
    /// `+0x24` the HIER node index: the bit of the owner's node-enable bitset that gates this node.
    pub hier_index: i32,
    /// `+0x28` the node's mass record.
    pub mass: Option<usize>,
    /// `+0x2C` the node's shape record.
    pub shape: Option<usize>,
    /// `+0x30` the joint that holds the node's body to the body [`JointRecord::other`] names.
    pub joint: Option<usize>,
    /// `+0x34`.
    pub parent: Option<usize>,
    /// `+0x38`.
    pub first_child: Option<usize>,
    /// `+0x3C`.
    pub next_sibling: Option<usize>,
}

/// A mass record (108 bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct MassRecord {
    /// `+0x04`..`+0x24` the inertia tensor, nine floats row by row; `+0x04` = `FLT_MAX` (`0x7F7FFFFF`)
    /// asks the cinfo builder `FUN_00418320` to compute it from the shape (`0x41855A`).
    pub inertia: [f32; 9],
    /// `+0x28` the centre of mass.
    pub center_of_mass: [f32; 3],
    /// `+0x34` the mass.
    pub mass: f32,
    /// `+0x38`: not read by body construction.
    pub word38: f32,
    /// `+0x3C` the friction.
    pub friction: f32,
    /// `+0x40`: not read by body construction.
    pub word40: f32,
    /// `+0x44` the angular damping before the cinfo builder's clamp.
    pub angular_damping: f32,
    /// `+0x48` the initial linear velocity.
    pub linear_velocity: [f32; 3],
    /// `+0x54` the initial angular velocity.
    pub angular_velocity: [f32; 3],
    /// `+0x60` the flags word; bits 5–8 are the system-group slot (`FUN_0041AF50`, `0x41AA6E`).
    pub flags: u32,
    /// `+0x64`: not read by body construction.
    pub word64: u32,
}

/// A shape record (108 bytes). Its words other than the named ones are kept as read.
#[derive(Clone, Debug, PartialEq)]
pub struct ShapeRecord {
    /// `+0x04`..`+0x64`, 25 words as read.
    pub words: [u32; 25],
    /// The array at `+0x04`, its count at `+0x08`: the surface material hashes a hit's second key picks from
    /// (`FUN_0041D410`).
    pub materials: Vec<u32>,
}

impl ShapeRecord {
    /// The word at record offset `off` (`0x04`..=`0x64`).
    pub fn word(&self, off: usize) -> u32 {
        self.words[(off - 4) / 4]
    }
    /// `+0x10`: bit 0 is the pass the shape belongs to (`FUN_00418000` `0x418182`).
    pub fn pass_flags(&self) -> u32 {
        self.word(0x10)
    }
    /// `+0x14` the layer-selector flags (the selector at `0x247ECF1`).
    pub fn layer_flags(&self) -> u32 {
        self.word(0x14)
    }
    /// `+0x30` the kind the layer selector tests against 4 (`0x247ED47`).
    pub fn kind(&self) -> u32 {
        self.word(0x30)
    }
    /// `+0x64` the shape: an index into the packfile's `WpArray` (the loader replaces it with the shape's
    /// address).
    pub fn shape_index(&self) -> u32 {
        self.word(0x64)
    }
}

/// A joint record (280 bytes), as `0x41A1D0` and its builders `0x418760` (kind 4) and `0x4194F0` (kind 5) read it. Its
/// points and axes are in the space of the body of the node that names it (body A); body B is [`Self::other`]'s.
#[derive(Clone, Debug, PartialEq)]
pub struct JointRecord {
    /// `+0x04` the node of body B.
    pub other: Option<usize>,
    /// `+0x08` the kind `0x41A1D0` switches on: 4 a hinge, 5 a ragdoll joint; 3, 7, 8 and 9 have other builders.
    pub kind: u32,
    /// `+0x0C` the pivot.
    pub pivot: [f32; 3],
    /// `+0x28`, `+0x2C` the twist's limits, `+0x30`, `+0x34` the cone's two sides, `+0x38`, `+0x3C` the plane's limits
    /// (degrees, kind 5).
    pub twist: [f32; 2],
    pub cone: [f32; 2],
    pub plane: [f32; 2],
    /// `+0x40` the twist axis and `+0x4C` the plane axis (kind 5).
    pub twist_axis: [f32; 3],
    pub plane_axis: [f32; 3],
    /// `+0x58` the friction torque.
    pub friction: f32,
    /// `+0x5C` nonzero: the hinge has limits (kind 4).
    pub limited: bool,
    /// `+0x60`, `+0x64` the hinge's range (degrees), `+0x68` its axis (kind 4; the builder negates it).
    pub hinge: [f32; 2],
    pub hinge_axis: [f32; 3],
    /// `+0x98`, `+0x9C` the slider's two limits (kind 7): the builder `0x419DA0` gives the data the range
    /// `-rec[0x9C]` to `-rec[0x98]`; `0x4100F0` gives a gate the open target `-rec[0x9C]` and the closed target
    /// `+rec[0x98]`, not negated (`0x410143`).
    pub slider_limits: [f32; 2],
    /// `+0xA0` the slider's axis (kind 7), read by `0x419DA0` and the position reader `0x401080`.
    pub slider_axis: [f32; 3],
    /// `+0xB8` and `+0xC4`, two more vectors `0x419DA0` reads (kind 7).
    pub slider_vectors: [[f32; 3]; 2],
    /// `+0x10C` the next joint record of the same node: a node holds a chain of them (the joint loop `0x68F940`,
    /// `0x68FA8E`).
    pub next: Option<usize>,
}

/// The records of one `PHY2` body.
#[derive(Clone, Debug, PartialEq)]
pub struct Phy2Records {
    pub header: Phy2Header,
    pub nodes: Vec<Node>,
    pub masses: Vec<MassRecord>,
    pub shapes: Vec<ShapeRecord>,
    pub joints: Vec<JointRecord>,
    /// The body offset where the records start (48 + packfile size).
    pub records_start: usize,
    /// The trailer's length.
    pub trailer_len: usize,
}

impl Phy2Records {
    /// The nodes that carry a mass record, in node order: the per-model physics object's root list
    /// (`+0x2C`; the order is the capture's for model `0xB1EB099F`).
    pub fn roots(&self) -> Vec<usize> {
        (0..self.nodes.len()).filter(|&n| self.nodes[n].mass.is_some()).collect()
    }
}

fn u32_at(b: &[u8], o: usize, what: &str) -> Result<u32, String> {
    b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or_else(|| format!("{what}: read at {o} past the {}-byte body", b.len()))
}

fn f32_at(b: &[u8], o: usize, what: &str) -> Result<f32, String> {
    u32_at(b, o, what).map(f32::from_bits)
}

/// Decode the records of a `PHY2` chunk body. Every count, frame and pointer is checked: a pointer must be
/// null or land on the first byte of a record of the array it names.
pub fn parse_phy2_records(body: &[u8]) -> Result<Phy2Records, String> {
    if body.get(HEADER_LEN..HEADER_LEN + HAVOK_MAGIC.len()) != Some(&HAVOK_MAGIC[..]) {
        return Err(format!("PHY2 body of {} bytes: no Havok packfile at +{HEADER_LEN}", body.len()));
    }
    let h = |i: usize| u32_at(body, 4 * i, "PHY2 header");
    let header = Phy2Header {
        word00: h(0)?,
        name_hash: h(1)?,
        node_count: h(2)?,
        mass_count: h(3)?,
        shape_count: h(4)?,
        joint_count: h(5)?,
        words18: [h(6)?, h(7)?],
        packfile_size: h(8)?,
        words24: [h(9)?, h(10)?, h(11)?],
    };
    let raw = parse_packfile_raw(&body[HEADER_LEN..])?;
    if raw.size != header.packfile_size as usize {
        return Err(format!("PHY2 0x{:08X}: header packfile size {} but the packfile's sections end at {}", header.name_hash, header.packfile_size, raw.size));
    }
    let records_start = HEADER_LEN + raw.size;
    let mass_start = records_start + NODE_LEN * header.node_count as usize;
    let shape_start = mass_start + MASS_LEN * header.mass_count as usize;
    let joint_start = shape_start + SHAPE_LEN * header.shape_count as usize;
    let records_end = joint_start + JOINT_LEN * header.joint_count as usize;
    if records_end > body.len() {
        return Err(format!("PHY2 0x{:08X}: {} nodes, {} masses, {} shapes, {} joints end at {records_end}, past the {}-byte body", header.name_hash, header.node_count, header.mass_count, header.shape_count, header.joint_count, body.len()));
    }
    let tag = format!("PHY2 0x{:08X}", header.name_hash);
    let index_of = |p: u32, start: usize, len: usize, count: u32, what: &str| -> Result<Option<usize>, String> {
        if p == NULL {
            return Ok(None);
        }
        let p = p as usize;
        if p < start || !(p - start).is_multiple_of(len) || (p - start) / len >= count as usize {
            return Err(format!("{tag}: {what} pointer {p} is not a record of the array at {start} ({count} × {len})"));
        }
        Ok(Some((p - start) / len))
    };
    let frame = |o: usize, start: u32, end_off: usize, end: u32, what: &str| -> Result<(), String> {
        let (a, b) = (u32_at(body, o, &tag)?, u32_at(body, o + end_off, &tag)?);
        if a != start || b != end {
            return Err(format!("{tag}: {what} at {o} framed 0x{a:08X} … 0x{b:08X}"));
        }
        Ok(())
    };
    let mut nodes = Vec::with_capacity(header.node_count as usize);
    for i in 0..header.node_count as usize {
        let o = records_start + NODE_LEN * i;
        frame(o, NODE_START, 0x40, NODE_END, &format!("node {i}"))?;
        let w = |off: usize| u32_at(body, o + off, &tag);
        let f = |off: usize| f32_at(body, o + off, &tag);
        let node_ptr = |off: usize, what: &str| -> Result<Option<usize>, String> { index_of(w(off)?, records_start, NODE_LEN, header.node_count, &format!("node {i} {what}")) };
        nodes.push(Node {
            translation: [f(0x04)?, f(0x08)?, f(0x0C)?],
            rotation: [f(0x10)?, f(0x14)?, f(0x18)?, f(0x1C)?],
            hash: w(0x20)?,
            hier_index: w(0x24)? as i32,
            mass: index_of(w(0x28)?, mass_start, MASS_LEN, header.mass_count, &format!("node {i} mass"))?,
            shape: index_of(w(0x2C)?, shape_start, SHAPE_LEN, header.shape_count, &format!("node {i} shape"))?,
            joint: index_of(w(0x30)?, joint_start, JOINT_LEN, header.joint_count, &format!("node {i} joint"))?,
            parent: node_ptr(0x34, "parent")?,
            first_child: node_ptr(0x38, "first child")?,
            next_sibling: node_ptr(0x3C, "next sibling")?,
        });
    }
    let mut masses = Vec::with_capacity(header.mass_count as usize);
    for i in 0..header.mass_count as usize {
        let o = mass_start + MASS_LEN * i;
        frame(o, MASS_START, 0x68, MASS_END, &format!("mass {i}"))?;
        let f = |off: usize| f32_at(body, o + off, &tag);
        let mut inertia = [0.0f32; 9];
        for (k, v) in inertia.iter_mut().enumerate() {
            *v = f(0x04 + 4 * k)?;
        }
        masses.push(MassRecord {
            inertia,
            center_of_mass: [f(0x28)?, f(0x2C)?, f(0x30)?],
            mass: f(0x34)?,
            word38: f(0x38)?,
            friction: f(0x3C)?,
            word40: f(0x40)?,
            angular_damping: f(0x44)?,
            linear_velocity: [f(0x48)?, f(0x4C)?, f(0x50)?],
            angular_velocity: [f(0x54)?, f(0x58)?, f(0x5C)?],
            flags: u32_at(body, o + 0x60, &tag)?,
            word64: u32_at(body, o + 0x64, &tag)?,
        });
    }
    let mut shapes = Vec::with_capacity(header.shape_count as usize);
    for i in 0..header.shape_count as usize {
        let o = shape_start + SHAPE_LEN * i;
        frame(o, SHAPE_START, 0x68, SHAPE_END, &format!("shape {i}"))?;
        let mut words = [0u32; 25];
        for (k, v) in words.iter_mut().enumerate() {
            *v = u32_at(body, o + 4 + 4 * k, &tag)?;
        }
        let materials = match words[0] {
            NULL => Vec::new(),
            at => (0..words[1] as usize).map(|k| u32_at(body, at as usize + 4 * k, &format!("{tag}: shape {i} material {k}"))).collect::<Result<_, String>>()?,
        };
        shapes.push(ShapeRecord { words, materials });
    }
    let mut joints = Vec::with_capacity(header.joint_count as usize);
    for i in 0..header.joint_count as usize {
        let o = joint_start + JOINT_LEN * i;
        frame(o, JOINT_START, 0x114, JOINT_END, &format!("joint {i}"))?;
        let w = |off: usize| u32_at(body, o + off, &tag);
        let f = |off: usize| f32_at(body, o + off, &tag);
        let f3 = |off: usize| -> Result<[f32; 3], String> { Ok([f(off)?, f(off + 4)?, f(off + 8)?]) };
        joints.push(JointRecord {
            other: index_of(w(0x04)?, records_start, NODE_LEN, header.node_count, &format!("joint {i} other body"))?,
            kind: w(0x08)?,
            pivot: f3(0x0C)?,
            twist: [f(0x28)?, f(0x2C)?],
            cone: [f(0x30)?, f(0x34)?],
            plane: [f(0x38)?, f(0x3C)?],
            twist_axis: f3(0x40)?,
            plane_axis: f3(0x4C)?,
            friction: f(0x58)?,
            limited: w(0x5C)? != 0,
            hinge: [f(0x60)?, f(0x64)?],
            hinge_axis: f3(0x68)?,
            slider_limits: [f(0x98)?, f(0x9C)?],
            slider_axis: f3(0xA0)?,
            slider_vectors: [f3(0xB8)?, f3(0xC4)?],
            next: index_of(w(0x10C)?, joint_start, JOINT_LEN, header.joint_count, &format!("joint {i} next"))?,
        });
    }
    Ok(Phy2Records { header, nodes, masses, shapes, joints, records_start, trailer_len: body.len() - records_end })
}

/// The packfile of a `PHY2` body: the slice from its magic to the body's end (the `WpMeshShape16` decode
/// reads the vertex pool from the trailer) and its section and fixup walk.
pub fn phy2_packfile(body: &[u8]) -> Result<(&[u8], RawPackfile), String> {
    let pk = body.get(HEADER_LEN..).ok_or_else(|| format!("PHY2 body of {} bytes has no packfile", body.len()))?;
    if pk.get(..HAVOK_MAGIC.len()) != Some(&HAVOK_MAGIC[..]) {
        return Err(format!("PHY2 body of {} bytes: no Havok packfile at +{HEADER_LEN}", body.len()));
    }
    let raw = parse_packfile_raw(pk)?;
    Ok((pk, raw))
}

/// One element of the packfile's `WpArray`: the shape object (its virtual-fixup `src`) and its class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackShape {
    pub src: usize,
    pub class: String,
}

/// The packfile's `WpArray` (its one instance): the shapes a shape record's `+0x64` indexes, in index
/// order. The array's storage is `+8` (local fixup) with the count at `+12`; each element is a pointer
/// with a global fixup into `__data__` onto an object with a virtual fixup.
pub fn wp_array(pk: &[u8], raw: &RawPackfile) -> Result<Vec<PackShape>, String> {
    let mut arrays = raw.vfixups.iter().filter(|(_, c)| c == "WpArray");
    let (src, _) = arrays.next().ok_or("the packfile has no WpArray")?;
    if arrays.next().is_some() {
        return Err("the packfile has more than one WpArray".into());
    }
    let n = u32_at(pk, raw.data_pk + src + 12, "WpArray")? as usize;
    if n == 0 {
        return Ok(Vec::new());
    }
    let elems = *raw.lf.get(&(src + 8)).ok_or_else(|| format!("WpArray of {n} elements: +8 has no local fixup"))?;
    let class_of = |s: usize| raw.vfixups.iter().find(|(v, _)| *v == s).map(|(_, c)| c.clone());
    (0..n)
        .map(|i| {
            let (sec, dst) = *raw.gf.get(&(elems + 4 * i)).ok_or_else(|| format!("WpArray element {i} has no global fixup"))?;
            if sec != 2 {
                return Err(format!("WpArray element {i} points into section {sec}, not __data__"));
            }
            let class = class_of(dst).ok_or_else(|| format!("WpArray element {i} points at {dst}, which has no virtual fixup"))?;
            Ok(PackShape { src: dst, class })
        })
        .collect()
}

/// An `hkpMoppBvTreeShape` of the packfile with its code and its `WpMeshShape16` child.
#[derive(Clone, Debug, PartialEq)]
pub struct MoppObject {
    /// The `hkpMoppCode` `m_data` bytes (`+32` local fixup, count `+36`).
    pub code: Vec<u8>,
    /// The `hkpMoppCode` `m_info` (`+16`..`+28`).
    pub info: MoppInfo,
    /// The child collection.
    pub mesh: MeshShape,
}

/// The `hkpMoppBvTreeShape` at `src`: its code (`+16`, global fixup onto the `hkpMoppCode`) and its child
/// (`+52`, global fixup onto the `WpMeshShape16`). `pk` must run to the end of the `PHY2` body, where the
/// mesh's vertex pool is ([`crate::havok::MeshShape`]).
pub fn mopp_object(pk: &[u8], raw: &RawPackfile, src: usize) -> Result<MoppObject, String> {
    let target = |field: usize, class: &str| -> Result<usize, String> {
        let (sec, dst) = *raw.gf.get(&(src + field)).ok_or_else(|| format!("hkpMoppBvTreeShape at {src}: +{field} has no global fixup"))?;
        let found = raw.vfixups.iter().find(|(v, _)| *v == dst).map(|(_, c)| c.as_str());
        if sec != 2 || found != Some(class) {
            return Err(format!("hkpMoppBvTreeShape at {src}: +{field} points at {found:?} in section {sec}, not {class}"));
        }
        Ok(dst)
    };
    let code_src = target(16, "hkpMoppCode")?;
    let mesh_src = target(52, "WpMeshShape16")?;
    let obj = raw.data_pk + code_src;
    let ptr = raw.resolve_ptr(code_src, 32).ok_or_else(|| format!("hkpMoppCode at {code_src}: m_data has no local fixup"))?;
    let count = u32_at(pk, obj + 36, "hkpMoppCode")? as usize;
    let code = pk.get(ptr..ptr + count).ok_or_else(|| format!("hkpMoppCode at {code_src}: {count} bytes at {ptr} past the packfile"))?.to_vec();
    let info = MoppInfo { offset: [f32_at(pk, obj + 16, "hkpMoppCode")?, f32_at(pk, obj + 20, "hkpMoppCode")?, f32_at(pk, obj + 24, "hkpMoppCode")?], ints_per_unit: f32_at(pk, obj + 28, "hkpMoppCode")? };
    let mesh = decode_mesh_shape16(pk, raw, mesh_src).ok_or_else(|| format!("WpMeshShape16 at {mesh_src}: no vertex pool decodes"))?;
    Ok(MoppObject { code, info, mesh })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body with no packfile is refused before any record is read.
    #[test]
    fn a_body_without_a_packfile_is_refused() {
        let body = vec![0u8; 200];
        let e = parse_phy2_records(&body).unwrap_err();
        assert!(e.contains("no Havok packfile"), "{e}");
    }

    /// The resident2 up-crate fixture is the header and the packfile alone: its header's 12 nodes, 6 masses
    /// and 6 shapes and packfile size 0x1180 are read, and the records it lacks are refused.
    #[test]
    fn a_body_cut_after_its_packfile_is_refused() {
        let body = include_bytes!("../tests/fixtures/phy2_crate_le.bin");
        let e = parse_phy2_records(body).unwrap_err();
        assert_eq!(e, "PHY2 0x81C71C96: 12 nodes, 6 masses, 6 shapes, 0 joints end at 6640, past the 4528-byte body");
    }
}
