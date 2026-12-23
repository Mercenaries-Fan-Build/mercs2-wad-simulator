//! The character's ground collector: the 0x1E0-byte object (vtable `0xBA8FA0`, destructor `0x424E70`)
//! the human physics actor keeps twice, at actor `+0x430` (owner = the actor, `0x42596E`) and `+0x610`
//! (owner 0, `0x42597B`), both built by `FUN_004255C0`, and that `FUN_00428380` builds on its stack (owner 0,
//! `0x4283E6`) for one call of `0x9500F0`. It gathers the contacts under the character's feet: the points
//! a cast gives it (`+0x10`, eight inline 0x30-byte points), and of them the one whose normal is most
//! upright, with the surface that body stands for (`+0x1A8`) and the body's game object (`+0x1B4`).
//!
//! Layout (read from the constructor `0x424E00`, the reset `0x424ED0`, the ground record `0x425410`
//! and the add `0x425510`): `+0x00` vtable `0xBA8FA0` (slot 0 `0x424E70`, slot `+4` `0x424F50`, slot `+8`
//! `0x425510`), `+0x04` the early-out distance (float `[0xBEAB40]` = `0x7F7FFFEE`), `+0x10` the points'
//! data pointer (`this + 0x20`), `+0x14` their count, `+0x18` the capacity word (`0x80000008`: eight
//! inline, not owned), `+0x20..+0x1A0` the inline points, `+0x1A0` the owner, `+0x1A4` a count the slot
//! `+4` function `0x424F50` adds one to, `+0x1A8` / `+0x1AA` the two surface words (`0xFFFF` / `0xFFFF`
//! after a reset, `0xFFFF` / `0xEEEE` when the best contact's component refuses), `+0x1AC` / `+0x1AD`
//! the two bytes of the property's second word, `+0x1B0` the component's id word, `+0x1B4` the game
//! object, `+0x1B8` the largest `normal . up` seen (float, `[0xBEAA50]` = `0xFF7FFFFF` after a
//! reset), `+0x1BC` and `+0x1C8` two more array headers (`0x80000000` capacity words), `+0x1D4`,
//! `+0x1D8`, `+0x1DC` three floats the slot `+4` function adds into.

use super::shape::Vec4;
use super::sse::{add, mul, sub};
use super::x87;

/// `0x4077D0(collidable)` (cdecl): the rigid body of a root collidable, `collidable + (i8)offset` when the
/// byte `+0x18` (the broadphase handle's type) is 1, an entity; else 0. `offset` is the byte `+0x10`.
pub fn rigid_body_of(collidable: u32, broadphase_type: u8, offset: u8) -> u32 {
    if broadphase_type == 1 {
        collidable.wrapping_add(offset as i8 as u32)
    } else {
        0
    }
}

/// The property `0x406130` asks a body for and `0x427610` reads: how much the body holds back against the
/// character's push (`0x427670` divides the closing impulse by it plus 1).
pub const PROPERTY_PUSH_DIVISOR: u32 = 0x2009;

/// `float [0xD2D8B4]` as the image and the mid-mission dump hold it: a value `0x427610` answers with instead
/// of the body's own when it is not negative.
pub const PUSH_DIVISOR_OVERRIDE: f32 = -1.0;

/// `float [0xB97744]`, what `0x427610` answers for a body without the property.
pub const DEFAULT_PUSH_DIVISOR: f32 = 4.0;

/// `0x427610` (`esi` = the body; the result in `xmm0`): `[0xD2D8B4]` (`forced`) when `comiss` finds it
/// `>= 0` (`jnc`, so a NaN is not), else the body's property `0x2009` taken as a float's bits, else 4.0.
pub fn push_divisor_of(forced: f32, property: Option<u32>) -> f32 {
    if forced >= 0.0 {
        return forced;
    }
    property.map_or(DEFAULT_PUSH_DIVISOR, f32::from_bits)
}

/// `0x41BA70` (`esi` = a collidable, the result in `al`): whether the surface is on collision layer 19. The
/// root collidable's filter info (`[root + 0x1C] & 0x1F`) says so itself; else, for a collidable with a
/// parent whose shape is there, the world's material table (`[[[0x117504C] + 0x23C] + 0x74] + index*4 +
/// 0x110`, the index `[shape + 0xC]`) must have bit 10 set (`material`, `None` without a parent or shape),
/// and then the filter info the parent's container gives the shape key (`key_filter`, slot `+0x10` of the
/// object at `shape + 0x10`) decides.
pub fn surface_on_layer_19(root_filter: u32, material: Option<u32>, key_filter: impl FnOnce() -> u32) -> bool {
    const LAYER_19: u32 = 0x13;
    if root_filter & 0x1F == LAYER_19 {
        return true;
    }
    match material {
        Some(m) if (m >> 10) & 1 != 0 => key_filter() & 0x1F == LAYER_19,
        _ => false,
    }
}

/// The physics actor `[body + 0xC]` as `0x42C3B0` reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StruckActor {
    /// `+0x10`.
    pub object: u32,
    /// The `+0x50` parts, part `i` being `[+0x4C][i]` (`[+0x4C]` itself for every `i` when `+0x54` is 0): each
    /// part's body (`+0x38`) and its `+0x60`.
    pub parts: Vec<(u32, u32)>,
}

/// The 0x28-byte record `0x42C3B0` hands to `0x42BD90`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImpulseMessage {
    /// `+0x00`: the actor's `+0x10`.
    pub object: u32,
    /// `+0x04`: the impulse's length.
    pub magnitude: f32,
    /// `+0x08`: the impulse over its length.
    pub direction: [f32; 3],
    /// `+0x14`.
    pub position: [f32; 3],
    /// `+0x20`: the index of the body among the actor's parts.
    pub part: u32,
    /// `+0x24`: 0.
    pub zero: u32,
}

/// `0x42C3B0` (`eax` = the impulse, `edx` = the body; `[esp+4]` = the position, `[esp+8]` = the byte
/// `report`): the messages an impulse on `body` posts. The last part of the actor whose body is `body` names
/// the message for `0x42BD90`; with `report` set a second one, `{1, object, part's +0x60, 0}`, goes to
/// `0x42BEF0`. Nothing without the body, its actor or such a part. The length is `0x401740` (the x87 root,
/// stored as one float) of the SSE sum of squares.
pub fn body_impulse_messages(
    body: u32,
    actor: Option<&StruckActor>,
    impulse: [f32; 3],
    position: [f32; 3],
    report: bool,
) -> Option<(ImpulseMessage, Option<[u32; 4]>)> {
    if body == 0 {
        return None;
    }
    let actor = actor?;
    let part = actor.parts.iter().rposition(|p| p.0 == body)?;
    let [x, y, z] = impulse;
    let magnitude = x87::st(x87::fsqrt(add(add(mul(x, x), mul(y, y)), mul(z, z))));
    let inverse = super::sse::div(1.0, magnitude);
    let message = ImpulseMessage {
        object: actor.object,
        magnitude,
        direction: [mul(x, inverse), mul(y, inverse), mul(z, inverse)],
        position,
        part: part as u32,
        zero: 0,
    };
    Some((message, report.then(|| [1, actor.object, actor.parts[part].1, 0])))
}

/// `0x42CA10` (`eax` = the pair of hit collectors of one cast; `[esp+4]` = the first collector, `[esp+8]` = the
/// second, which may be null; `ret 8`): every point of the pair's `+0x1B0` array (`cast_hits`) goes to the
/// first collector, then, with a second one, every point of its `+0x10` array (`start_points`) to it
/// ([`GroundCollector::feed`], `0x42C9E0`). `0x42CFC0` passes the actor's collector at `+0x430` first and the
/// one at `+0x610` second.
pub fn feed_cast_and_start(
    cast_hits: &[CollectorPoint],
    start_points: &[CollectorPoint],
    cast: &mut GroundCollector,
    start: Option<&mut GroundCollector>,
    mut add: impl FnMut(&mut GroundCollector, &CollectorPoint),
) {
    cast.feed(cast_hits, &mut add);
    if let Some(start) = start {
        start.feed(start_points, add);
    }
}

/// What `0x429190` leaves at the actor: `+0x18C..+0x194` and, when it read the collectors, `+0x3F8..+0x400`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroundRead {
    /// `+0x18C`, `+0x190`, `+0x194`: the two collectors' sums (`+0x1D4`, `+0x1DC`, the middle word 0), or
    /// `[0x11766F0]` when the collectors are not read.
    pub sums: [f32; 3],
    /// `+0x3F8`, `+0x3FC`, `+0x400`: the surface under the actor, the id of the object there and its `+0x60`;
    /// `None` when the job leaves them as they were.
    pub ground: Option<[u32; 3]>,
}

/// The reader `0x429190` (`[esp+4]` = the actor), up to the animation's height ratio. With `reads` false (the
/// actor seated, byte `+0x224`; its phantom out of the world, `[+0x2B4] + 8`; or byte `+0x7FC` 0) only the
/// sums are written, from `[0x11766F0]` (`rest`). Else, after the move's POST (`0x42DEC0`, which the caller
/// runs), the sums are those of `cast` (`+0x430`) and `start` (`+0x610`), and the ground is that of the
/// second: nothing without an object (`+0x1B4`), else `surface_of` (`0x41D410` of the object and the surface
/// words), `component_id` (`[[object + 0x40] + 0x10]`) and `link_of` (`[object + 0x60]`).
pub fn read_ground(
    reads: bool,
    rest: [f32; 3],
    cast: &GroundCollector,
    start: &GroundCollector,
    surface_of: impl FnOnce(u32, [u16; 2]) -> u32,
    component_id: impl FnOnce(u32) -> u32,
    link_of: impl FnOnce(u32) -> u32,
) -> GroundRead {
    if !reads {
        return GroundRead { sums: rest, ground: None };
    }
    let sums = [add(cast.accum[0], start.accum[0]), 0.0, add(cast.accum[2], start.accum[2])];
    let object = start.object;
    let ground = if object == 0 {
        [0; 3]
    } else {
        let surface = surface_of(object, start.surface);
        [surface, component_id(object), link_of(object)]
    };
    GroundRead { sums, ground: Some(ground) }
}

/// What the filtering add `0x424F50` reads about the object under a contact's second collidable.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilterSubject {
    /// The world object of the root collidable, `root + (i8)[root + 0x10]`; 0 for none.
    pub owner: u32,
    /// The value of the owner's property `0x2001` (`0x407BC0`), 0 without one.
    pub ground_property: u32,
    /// The game object `[owner + 0xC]`.
    pub object: Option<FilterObject>,
    /// `0x4077D0(root)`: the rigid body, when the root's broadphase handle is an entity's.
    pub body: Option<FilterBody>,
}

/// The fields of the game object `[owner + 0xC]` that `0x424F50` reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilterObject {
    /// Byte `+0x131`.
    pub byte_131: u8,
    /// Byte `+0x15`.
    pub byte_15: u8,
    /// `+0x10`.
    pub word_10: u32,
    /// Byte `+0x224`.
    pub byte_224: u8,
    /// Byte `+0x225`.
    pub byte_225: u8,
    /// Whether the owner's property `0x2005` has a value that is not 0.
    pub has_2005_value: bool,
}

/// What `0x424F50` reads of the rigid body under a contact.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilterBody {
    /// `[body + 0x2C] & 0x1F`: the body's collision layer.
    pub layer: u32,
    /// `0x406130`: the body has property `0x2009`.
    pub has_push_divisor: bool,
    /// The motion's type, `[body + 0xD8]` (`0x4027F0` answers for 6, keyframed, and 7, fixed).
    pub motion_type: u8,
    /// [`push_divisor_of`] the body.
    pub push_divisor: f32,
    /// `0x407660(0x200A)`: the body has property `0x200A`.
    pub has_200a: bool,
}

/// What the filtering add `0x424F50` asks and tells other objects, one method per call, in the exe's order.
/// `actor` is the collector's owner.
pub trait CollectorCalls {
    /// `0x427670`: the push of the character on the body; `(impulse, position)` when there is one.
    fn push_body(&mut self, record: &ContactRecord) -> Option<([f32; 3], [f32; 3])>;
    /// `0x42C3B0(impulse, body, position, 1)`.
    fn post_impulse(&mut self, impulse: [f32; 3], position: [f32; 3]);
    /// `0x4271C0(normal, position)` with the body and the actor: the harm the character does the body.
    fn strike_body(&mut self, normal: [f32; 3], position: [f32; 3]);
    /// `0x41BA70` of the contact's second collidable.
    fn on_layer_19(&mut self, collidable: u32) -> bool;
    /// `0x412710`: the body's velocity at the world point.
    fn point_velocity(&mut self, point: Vec4) -> Vec4;
    /// `0x40E1E0` of the contact's second collidable: the six bytes of its surface's material.
    fn surface_material(&mut self, collidable: u32) -> [u8; 6];
    /// The actor's virtual `+0x30`: its byte `+0x40` (`0x42C090`).
    fn actor_flag_40(&mut self) -> bool;
    /// The actor's virtual `+0xF4`.
    fn actor_value_f4(&mut self) -> u32;
    /// The actor's virtual `+0xB4`: `(dt, value_f4, {0xFFFF, 0xEEEE, 0}, ground_property, material)`.
    fn actor_stepped_on(&mut self, dt: f32, value_f4: u32, ground_property: u32, material: [u8; 6]);
    /// The object's virtual `+0xB4`: `(dt, ground_property, {0xFFFF, 0xEEEE, 0}, value_f4, {0xFFFF, 0xEEEE, 0})`.
    fn object_stepped_on(&mut self, dt: f32, ground_property: u32, value_f4: u32);
    /// `[ground_property + 0x60]`.
    fn ground_value_60(&mut self) -> u32;
    /// `0x42BEF0`: the 16-byte message.
    fn post_message(&mut self, message: [u32; 4]);
    /// The object's virtual `+0xE0`.
    fn object_kind(&mut self) -> u32;
}

/// The vtable the constructor `0x424E00` stores at `+0x00` (`0x424E00` / `0x424E25`).
pub const VTABLE: u32 = 0x00BA_8FA0;

/// `float [0xBEAB40]`, the early-out distance the constructor stores at `+0x04`.
pub const EARLY_OUT_DISTANCE: f32 = f32::from_bits(0x7F7F_FFEE);

/// `float [0xBEAA50]`, the least `normal . up` a reset leaves at `+0x1B8`.
pub const LEAST_DOT: f32 = f32::from_bits(0xFF7F_FFFF);

/// The capacity word of the points array: eight points inline, the storage not the array's own.
pub const POINTS_CAPACITY_WORD: u32 = 0x8000_0008;

/// The capacity word of the two other arrays at `+0x1BC` and `+0x1C8` (empty, not owned).
pub const EMPTY_CAPACITY_WORD: u32 = 0x8000_0000;

/// The two surface words a reset leaves at `+0x1A8` and `+0x1AA` (`0x424EE2`, `0x424EE7`).
pub const NO_SURFACE: [u16; 2] = [0xFFFF, 0xFFFF];

/// The surface words `0x425410` stores when the component refuses (`0x4254C8`, `0x4254CF`).
pub const REFUSED_SURFACE: [u16; 2] = [0xFFFF, 0xEEEE];

/// One 0x30-byte point of the points array (an `hkpRootCdPoint`): the contact point's position and
/// normal (the normal's w lane the distance or fraction), and the two bodies' collidable and shape key.
/// `0x8CDBE0` makes it from a [`ContactRecord`]: the collidables are the roots of the records' two bodies.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CollectorPoint {
    /// `+0x00`: the position.
    pub position: Vec4,
    /// `+0x10`: the separating normal, its w lane the distance.
    pub normal: Vec4,
    /// `+0x20`: the root collidable of the first body.
    pub root_a: u32,
    /// `+0x24`: its shape key.
    pub key_a: u32,
    /// `+0x28`: the root collidable of the second body.
    pub root_b: u32,
    /// `+0x2C`: its shape key.
    pub key_b: u32,
}

/// The 0x28-byte record `0x425510` builds and hands to slot `+4` (an `hkpCdPoint`): the contact's eight
/// floats, then `+0x20` the first body and `+0x24` the second, as the event names them (`[event + 0x20]`
/// and `[event + 0x28]`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContactRecord {
    /// `+0x00`: the position.
    pub position: Vec4,
    /// `+0x10`: the separating normal.
    pub normal: Vec4,
    /// `+0x20`: the event's `+0x20` word.
    pub body_a: u32,
    /// `+0x24`: the event's `+0x28` word.
    pub body_b: u32,
}

/// What `0x425410` reads of the game object under the best contact: the value of the body's property
/// `0x2001` (`0x407BC0`: entry `+8`, the word `EDI` holds, and entry `+0xC`, the second word the function's
/// two bytes at `+0x1AC` come from) and the component at `[object + 0x40]`. The port has no such object, so
/// the caller names what the exe finds in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroundHit {
    /// The property's value word (`EDI`), not 0.
    pub object: u32,
    /// The property's second word (`out[1]` of `0x407BC0`).
    pub extra: u32,
    /// `[object + 0x40]`; `None` for a null pointer.
    pub component: Option<GroundComponent>,
}

/// The component at `[object + 0x40]`: its word at `+0x10` and what its virtual `+0xB8` answers (`al`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroundComponent {
    /// `[component + 0x10]`.
    pub id: u32,
    /// `al` of `call [[component] + 0xB8]`.
    pub accepts: bool,
}

/// An `hkArray` header the port holds as the exe's three words: `+0` data pointer, `+4` count, `+8`
/// capacity word. The two at `+0x1BC` and `+0x1C8` have no reader here, so their elements are not modelled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArrayHeader {
    pub data: u32,
    pub count: u32,
    pub capacity_word: u32,
}

/// The ground collector, vtable `0xBA8FA0`.
#[derive(Clone, Debug, PartialEq)]
pub struct GroundCollector {
    /// `+0x04`.
    pub early_out_distance: f32,
    /// `+0x10` (data), `+0x14` (count), `+0x18` (capacity word `0x80000008`): the points.
    pub points: Vec<CollectorPoint>,
    /// `+0x1A0`: the owner (the actor; 0 for the second and the stack collector).
    pub owner: u32,
    /// `+0x1A4`: the counter slot `+4` adds one to; a reset writes 0.
    pub added: u32,
    /// `+0x1A8`, `+0x1AA`: the surface words.
    pub surface: [u16; 2],
    /// `+0x1AC`: a reset writes 0, `0x425410` the low byte 0.
    pub flag: u8,
    /// `+0x1AD`: `0x425410` writes byte 1 of the property's second word. A reset writes the word at `+0x1AC`
    /// from `dx`, whose high byte is the stack byte `[esp + 7]` of `0x424ED0` (`0x424F01`, `0x424F05`,
    /// `0x424F1C`): not a value, so the port's reset leaves this byte as it was.
    pub flag_high: u8,
    /// `+0x1B0`: `[component + 0x10]`; a reset writes 0.
    pub component_id: u32,
    /// `+0x1B4`: the game object (the property's value word); a reset writes 0.
    pub object: u32,
    /// `+0x1B8`: the largest `normal . up` the points had.
    pub top_dot: f32,
    /// `+0x1BC`, `+0x1C0`, `+0x1C4`.
    pub array_b: ArrayHeader,
    /// `+0x1C8`, `+0x1CC`, `+0x1D0`.
    pub array_c: ArrayHeader,
    /// `+0x1D4`, `+0x1D8`, `+0x1DC`.
    pub accum: [f32; 3],
}

impl GroundCollector {
    /// The constructor `0x424E00` (`eax` = the collector, `edx` = the owner; no stack argument, plain `ret`):
    /// the vtable, the early-out distance, an empty points array over its inline storage, the owner, the two
    /// empty arrays at `+0x1BC` and `+0x1C8`, then the reset `0x424ED0` (a `jmp`).
    pub fn new(owner: u32) -> GroundCollector {
        let mut c = GroundCollector {
            early_out_distance: EARLY_OUT_DISTANCE,
            points: Vec::new(),
            owner,
            added: 0,
            surface: [0, 0],
            flag: 0,
            flag_high: 0,
            component_id: 0,
            object: 0,
            top_dot: LEAST_DOT,
            array_b: ArrayHeader { data: 0, count: 0, capacity_word: EMPTY_CAPACITY_WORD },
            array_c: ArrayHeader { data: 0, count: 0, capacity_word: EMPTY_CAPACITY_WORD },
            accum: [0.0; 3],
        };
        c.reset();
        c
    }

    /// The reset `0x424ED0` (`eax` = the collector, plain `ret`): the surface words to [`NO_SURFACE`], the least
    /// dot, the `+0x1A4` counter, both extra counts, the flag byte, the component id and the object to 0, and
    /// the three accumulated floats to 0.0. The points array and its count are not touched.
    pub fn reset(&mut self) {
        self.surface = NO_SURFACE;
        self.top_dot = LEAST_DOT;
        self.added = 0;
        self.array_b.count = 0;
        self.array_c.count = 0;
        self.flag = 0;
        self.component_id = 0;
        self.object = 0;
        self.accum = [0.0; 3];
    }

    /// What `0x42CFC0` does to each of the actor's two collectors before its cast (`0x42CFED`..`0x42CFFD`):
    /// the points count to 0 and the early-out distance to `[0xBEAB40]`. The ground record and the sums are not
    /// touched here.
    pub fn clear_points(&mut self) {
        self.points.clear();
        self.early_out_distance = EARLY_OUT_DISTANCE;
    }

    /// `0x42C9E0` (`edi` = the collector, `[esp+4]` = a hit collector, cdecl): slot `+8` once for each 0x30-byte
    /// point of its array (`+0x10`, `+0x14`), first to last. `add` is that slot: [`GroundCollector::add_point`]
    /// for vtable `0xBA8FA0`.
    pub fn feed(&mut self, points: &[CollectorPoint], mut add: impl FnMut(&mut GroundCollector, &CollectorPoint)) {
        for p in points {
            add(self, p);
        }
    }

    /// The ground record `0x425410` (`eax` = the point, `edx` = its second collidable, `esi` = the
    /// collector, `[esp+4]` = the point's `+0x2C` word, `ret 4`). `dot` is the normal's `(nz*0 + nx*0) + ny`
    /// in SSE (`0x42541C`..`0x425437`; the exe's `up` is `(0, 1, 0)` and the products with its zeros keep a
    /// NaN or an infinity), and it goes on only when the stored `top_dot` is not `>=` it (`comiss`, `jnc`:
    /// less, or unordered). `hit` is what the exe reads from the body under the second collidable: `None` for
    /// a null owner (`0x42545A`) or a property `0x2001` that is missing or has value 0 (`0x425473`); a hit
    /// whose component is `None` stops at `0x42547E`. A component that accepts gives the surface words `0`
    /// and `key >> 24`; one that refuses [`REFUSED_SURFACE`]. Either way `+0x1AC` / `+0x1AD` take `0` and
    /// byte 1 of the property's second word, `top_dot` the dot, `component_id` and `object` their words.
    pub fn record_ground(&mut self, normal: [f32; 3], key: u32, hit: Option<GroundHit>) {
        let dot = add(add(mul(normal[2], 0.0), mul(normal[0], 0.0)), normal[1]);
        // comiss held, dot ; jnc: not taken only when held < dot or the pair is unordered
        let held_is_less = self.top_dot < dot;
        let unordered = self.top_dot.is_nan() || dot.is_nan();
        if !(held_is_less || unordered) {
            return;
        }
        let Some(hit) = hit else { return };
        let Some(component) = hit.component else { return };
        self.surface = if component.accepts { [0, (key >> 24) as u16] } else { REFUSED_SURFACE };
        self.flag = 0;
        self.flag_high = (hit.extra >> 8) as u8;
        self.top_dot = dot;
        self.component_id = component.id;
        self.object = hit.object;
    }

    /// The base add `0x8CDBE0` (`ecx` = the collector, `[esp+4]` = the record, `ret 4`; it is what the collector's slot `+4`
    /// `0x424F50` calls to keep a point): the points array grows by one 0x30-byte point (the grow `0x88CF20` is a `Vec`
    /// push), the record's eight floats are copied through the x87 (`fld dword` / `fstp dword`, `0x8CDC0C`..`0x8CDC3C`: a
    /// signalling NaN comes out quiet), `+0x20` / `+0x28` are the roots of the record's two collidables (the `+0xC` parent
    /// chain walked to its end, `parent_of` answers 0 at the end) and `+0x24` / `+0x2C` their own `[collidable + 4]`
    /// (`shape_key_of`), the leaf's key and not the root's (`0x8CDC5C`, `0x8CDC7C` reload the record's words).
    pub fn add_contact(&mut self, record: &ContactRecord, parent_of: impl Fn(u32) -> u32, shape_key_of: impl Fn(u32) -> u32) {
        let root_of = |leaf: u32| {
            let mut root = leaf;
            loop {
                let up = parent_of(root);
                if up == 0 {
                    return root;
                }
                root = up;
            }
        };
        let copy = |v: Vec4| v.map(|x| x87::st(x87::ld(x)));
        self.points.push(CollectorPoint {
            position: copy(record.position),
            normal: copy(record.normal),
            root_a: root_of(record.body_a),
            key_a: shape_key_of(record.body_a),
            root_b: root_of(record.body_b),
            key_b: shape_key_of(record.body_b),
        });
    }

    /// The filtering add `0x424F50` (slot `+4`; `ecx` = the collector, `[esp+4]` = the record, `ret 4`).
    ///
    /// Nothing happens for a collidable without a world object, an object without property `0x2001`, no game
    /// object, or one with byte `+0x131` set. Then, for a rigid body:
    /// * a body whose property `0x2009` is 0.0 and that is neither keyframed nor fixed is pushed
    ///   (`push_body`, `post_impulse`, `strike_body`), at most while the counter `+0x1A4` is not above 0x20,
    ///   and no point is kept;
    /// * a surface on layer 19 adds `normal * -w` to the three floats at `+0x1D4`, keeps a point with `w =
    ///   -w - 3.0` when `-w > 3.0`, strikes the body, and never keeps the record itself;
    /// * a body on layer 10 whose velocity at the point along the normal is above 0.25 is told to the actor
    ///   (`actor_stepped_on`), and no point is kept;
    /// * for an actor with byte `+0x40` set, on an object with byte `+0x15` clear, a body with property `0x200A`
    ///   is told to the object and a message is posted.
    ///
    /// What reaches the end is kept (`add_contact`) unless the object is of kind 1 with `+0x224` set and
    /// `+0x225` not 1, or is of another kind and has a value in property `0x2005`. `dt` is `[0x1175A90]`.
    /// `parent_of` and `shape_key_of` are those of [`GroundCollector::add_contact`].
    pub fn add_filtered(
        &mut self,
        record: &ContactRecord,
        subject: &FilterSubject,
        dt: f32,
        calls: &mut impl CollectorCalls,
        parent_of: impl Fn(u32) -> u32,
        shape_key_of: impl Fn(u32) -> u32,
    ) {
        if subject.owner == 0 || subject.ground_property == 0 {
            return;
        }
        let Some(object) = subject.object else { return };
        if object.byte_131 != 0 {
            return;
        }
        let normal = [record.normal[0], record.normal[1], record.normal[2]];
        let position = [record.position[0], record.position[1], record.position[2]];
        if let Some(body) = subject.body {
            // 0x42500B..0x42501B: ucomiss against 0.0 with lahf/test 0x44/jp, taken only when ordered and equal
            if body.has_push_divisor && !matches!(body.motion_type, 6 | 7) && body.push_divisor == 0.0 {
                if self.owner == 0 || self.added as i32 > 0x20 {
                    return;
                }
                if let Some((impulse, at)) = calls.push_body(record) {
                    calls.post_impulse(impulse, at);
                    calls.strike_body(normal, at);
                }
                self.added = self.added.wrapping_add(1);
                return;
            }
            if calls.on_layer_19(record.body_b) {
                // 0x4250D5: [0xBEAA2C] is -0.0, so this is -w; a NaN keeps its own bits (subss keeps the second
                // operand's NaN when the first is a number)
                let depth = sub(-0.0, record.normal[3]);
                self.accum[0] = add(mul(normal[0], depth), self.accum[0]);
                self.accum[1] = add(self.accum[1], mul(normal[1], depth));
                self.accum[2] = add(self.accum[2], mul(normal[2], depth));
                if depth > 3.0 {
                    let mut deep = *record;
                    deep.normal[3] = sub(depth, 3.0);
                    self.add_contact(&deep, parent_of, shape_key_of);
                }
                if self.owner != 0 {
                    calls.strike_body(normal, position);
                }
                return;
            }
            if body.layer == 10 {
                let v = calls.point_velocity(record.position);
                let along = add(add(mul(v[1], normal[1]), mul(v[0], normal[0])), mul(v[2], normal[2]));
                if along > 0.25 {
                    if self.owner != 0 {
                        let material = calls.surface_material(record.body_b);
                        let value = calls.actor_value_f4();
                        calls.actor_stepped_on(dt, value, subject.ground_property, material);
                    }
                    return;
                }
            }
            if self.owner != 0 && calls.actor_flag_40() && object.byte_15 == 0 && body.has_200a {
                let value = calls.actor_value_f4();
                calls.object_stepped_on(dt, subject.ground_property, value);
                let word_60 = calls.ground_value_60();
                calls.post_message([0, object.word_10, word_60, 0x200A]);
            }
        }
        let keep = if calls.object_kind() == 1 { object.byte_224 == 0 || object.byte_225 == 1 } else { !object.has_2005_value };
        if keep {
            self.add_contact(record, parent_of, shape_key_of);
        }
    }

    /// The add `0x425510` (slot `+8`; `edi` = the 0x30-byte event, `ecx` = the collector, `ret 4`): the event's
    /// eight contact floats and its `+0x20` / `+0x28` words become a [`ContactRecord`] that slot `+4` takes
    /// (`contact_added`: the game's `0x424F50`, [`GroundCollector::add_filtered`], which keeps a point through
    /// the base add `0x8CDBE0`), and when the points' count is higher after that call
    /// the ground record runs on the event: its normal, its `+0x28` collidable (`ground` gives the body's
    /// [`GroundHit`]) and its `+0x2C` word.
    pub fn add_point(&mut self, event: &CollectorPoint, contact_added: impl FnOnce(&mut GroundCollector, &ContactRecord), ground: impl FnOnce(u32) -> Option<GroundHit>) {
        let record = ContactRecord { position: event.position, normal: event.normal, body_a: event.root_a, body_b: event.root_b };
        let before = self.points.len();
        contact_added(self, &record);
        if self.points.len() > before {
            let hit = ground(event.root_b);
            self.record_ground([event.normal[0], event.normal[1], event.normal[2]], event.key_b, hit);
        }
    }
}

/// The tests of the collector the infill job `proxy1` added: each runs the port against the vectors the exe's own bytes gave.
#[cfg(test)]
mod fn_vectors_proxy1 {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn put(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn load(text: &'static str, function: &str) -> Vec<Case> {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
        }
        v.cases
    }

    /// The collector as the exe's 0x1E0 bytes hold it (`data` is the value of the pointer at `+0x10`).
    fn read(b: &[u8]) -> GroundCollector {
        let f = |o: usize| f32::from_bits(word(b, o));
        let points = (0..word(b, 0x14) as usize)
            .map(|i| {
                let o = 0x20 + 0x30 * i;
                CollectorPoint {
                    position: [f(o), f(o + 4), f(o + 8), f(o + 12)],
                    normal: [f(o + 16), f(o + 20), f(o + 24), f(o + 28)],
                    root_a: word(b, o + 32),
                    key_a: word(b, o + 36),
                    root_b: word(b, o + 40),
                    key_b: word(b, o + 44),
                }
            })
            .collect();
        GroundCollector {
            early_out_distance: f(4),
            points,
            owner: word(b, 0x1A0),
            added: word(b, 0x1A4),
            surface: [u16::from_le_bytes([b[0x1A8], b[0x1A9]]), u16::from_le_bytes([b[0x1AA], b[0x1AB]])],
            flag: b[0x1AC],
            flag_high: b[0x1AD],
            component_id: word(b, 0x1B0),
            object: word(b, 0x1B4),
            top_dot: f(0x1B8),
            array_b: ArrayHeader { data: word(b, 0x1BC), count: word(b, 0x1C0), capacity_word: word(b, 0x1C4) },
            array_c: ArrayHeader { data: word(b, 0x1C8), count: word(b, 0x1CC), capacity_word: word(b, 0x1D0) },
            accum: [f(0x1D4), f(0x1D8), f(0x1DC)],
        }
    }

    /// Writes every field the exe's functions write onto `b` at the exe's offsets; `vtable` and `data` are the two words the port
    /// has no object for: the vtable constant, and the exe's pointer to the inline points.
    fn write(c: &GroundCollector, b: &mut [u8], data: u32) {
        put(b, 0, VTABLE);
        put(b, 4, c.early_out_distance.to_bits());
        put(b, 0x10, data);
        put(b, 0x14, c.points.len() as u32);
        put(b, 0x18, POINTS_CAPACITY_WORD);
        for (i, p) in c.points.iter().enumerate() {
            let o = 0x20 + 0x30 * i;
            for (k, v) in p.position.iter().chain(p.normal.iter()).enumerate() {
                put(b, o + 4 * k, v.to_bits());
            }
            put(b, o + 32, p.root_a);
            put(b, o + 36, p.key_a);
            put(b, o + 40, p.root_b);
            put(b, o + 44, p.key_b);
        }
        put(b, 0x1A0, c.owner);
        put(b, 0x1A4, c.added);
        b[0x1A8..0x1AA].copy_from_slice(&c.surface[0].to_le_bytes());
        b[0x1AA..0x1AC].copy_from_slice(&c.surface[1].to_le_bytes());
        b[0x1AC] = c.flag;
        b[0x1AD] = c.flag_high;
        put(b, 0x1B0, c.component_id);
        put(b, 0x1B4, c.object);
        put(b, 0x1B8, c.top_dot.to_bits());
        put(b, 0x1BC, c.array_b.data);
        put(b, 0x1C0, c.array_b.count);
        put(b, 0x1C4, c.array_b.capacity_word);
        put(b, 0x1C8, c.array_c.data);
        put(b, 0x1CC, c.array_c.count);
        put(b, 0x1D0, c.array_c.capacity_word);
        for (k, v) in c.accum.iter().enumerate() {
            put(b, 0x1D4 + 4 * k, v.to_bits());
        }
    }

    /// Every word equals, but byte `+0x1AD`: the reset writes the word at `+0x1AC` from `dx`, whose high byte is an uninitialised
    /// stack byte of `0x424ED0` (`0x424F01`, `0x424F05`, `0x424F1C`), not a value.
    fn same(got: &[u8], want: &[u8], case: u32) {
        assert_eq!(got.len(), 0x1E0);
        let (mut g, mut w) = (got.to_vec(), want.to_vec());
        g[0x1AD] = 0;
        w[0x1AD] = 0;
        for o in (0..0x1E0).step_by(4) {
            assert_eq!(word(&g, o), word(&w, o), "case {case} word at {o:#x}");
        }
    }

    /// `0x424E00` (`FUN_00424e00`), `GroundCollector::new`: every word of the 0x1E0 bytes the exe leaves equals the port's; the
    /// words it does not write equal their input (the fill). The pointer at `+0x10` is the exe's own `this + 0x20`, which only
    /// the exe's buffer address gives: it is checked to be 0x20 past a 0x10-aligned block.
    #[test]
    fn fn_00424e00_new() {
        let mut owners = std::collections::BTreeSet::new();
        for c in load(include_str!("../../tests/fn_vectors/00424e00.vec"), "0x00424e00") {
            let owner = word(&c.inputs[1], 0);
            let got = &c.outputs[0];
            let data = word(got, 0x10);
            assert_eq!(data.wrapping_sub(0x20) % 16, 0, "case {} points pointer {data:#x}", c.index);
            let mut want = c.inputs[0].clone();
            write(&GroundCollector::new(owner), &mut want, data);
            same(got, &want_masked(&want, &c.inputs[0]), c.index);
            owners.insert(owner);
        }
        assert!(owners.len() > 3);
    }

    /// The words the port has no field for stay as the exe's input: `+0x08`, `+0x0C`, `+0x1C` and the two bytes after `+0x1AD`.
    fn want_masked(want: &[u8], input: &[u8]) -> Vec<u8> {
        let mut w = want.to_vec();
        for o in [0x08usize, 0x0C, 0x1C, 0x1AC] {
            if o == 0x1AC {
                w[0x1AE..0x1B0].copy_from_slice(&input[0x1AE..0x1B0]);
            } else {
                put(&mut w, o, word(input, o));
            }
        }
        w
    }

    /// `0x424ED0` (`FUN_00424ed0`), `GroundCollector::reset`: every word of the block, the points array and its count included,
    /// equals the port's after the reset of the same block read back from the input.
    #[test]
    fn fn_00424ed0_reset() {
        for c in load(include_str!("../../tests/fn_vectors/00424ed0.vec"), "0x00424ed0") {
            let input = &c.inputs[0];
            let mut port = read(input);
            port.reset();
            let mut want = input.clone();
            write(&port, &mut want, word(input, 0x10));
            // the reset writes neither the vtable nor the points array's capacity word: they stay as the input has them
            put(&mut want, 0, word(input, 0));
            put(&mut want, 0x18, word(input, 0x18));
            put(&mut want, 4, word(input, 4));
            put(&mut want, 0x1BC, word(input, 0x1BC));
            put(&mut want, 0x1C4, word(input, 0x1C4));
            put(&mut want, 0x1C8, word(input, 0x1C8));
            put(&mut want, 0x1D0, word(input, 0x1D0));
            same(&c.outputs[0], &want, c.index);
        }
    }

    /// What `0x407BC0` and the objects under the point's second collidable give, read from the vector's buffers: the property
    /// array has three entries (the value of 0 and 2 is the object with the component, of 1 the all-zero object).
    fn hit_of(coll: &[u8], props: &[u8], comp: &[u8]) -> Option<GroundHit> {
        let count = word(coll, 0x98) as usize;
        let k = (0..count.min(3)).find(|&k| word(props, 16 * k) == 0x2001)?;
        let component = (k != 1).then(|| GroundComponent { id: word(comp, 0x10), accepts: word(comp, 0x3F8) & 0xFF != 0 });
        Some(GroundHit { object: word(props, 16 * k + 8), extra: word(props, 16 * k + 12), component })
    }

    /// `0x425410` (`FUN_00425410`), `GroundCollector::record_ground`: every word of the 0x1E0-byte collector equals the port's
    /// (the dot goes through the port's SSE helpers, so a NaN dot has the exe's bits).
    #[test]
    fn fn_00425410_record_ground() {
        let (mut taken, mut skipped, mut accepted, mut refused, mut no_component, mut not_found, mut nan) = (0, 0, 0, 0, 0, 0, 0);
        for c in load(include_str!("../../tests/fn_vectors/00425410.vec"), "0x00425410") {
            let (rec, coll, col, key) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], word(&c.inputs[3], 0));
            let mut port = read(col);
            let before = port.clone();
            let normal = [f32::from_bits(word(rec, 0x10)), f32::from_bits(word(rec, 0x14)), f32::from_bits(word(rec, 0x18))];
            let hit = hit_of(coll, &c.inputs[4], &c.inputs[7]);
            port.record_ground(normal, key, hit);
            let mut want = col.clone();
            write(&port, &mut want, word(col, 0x10));
            for o in [0usize, 0x18] {
                put(&mut want, o, word(col, o));
            }
            assert_eq!(c.outputs[0].len(), 0x1E0);
            for o in (0..0x1E0).step_by(4) {
                assert_eq!(word(&c.outputs[0], o), word(&want, o), "case {} word at {o:#x}", c.index);
            }
            if port == before {
                skipped += 1;
                not_found += usize::from(hit.is_none());
            } else {
                taken += 1;
                match hit.and_then(|h| h.component) {
                    Some(k) if k.accepts => accepted += 1,
                    Some(_) => refused += 1,
                    None => no_component += 1,
                }
            }
            nan += usize::from(normal.iter().any(|v| v.is_nan()));
        }
        assert!(taken > 10 && skipped > 10 && accepted > 5 && refused > 0 && not_found > 0 && nan > 0, "taken {taken} skipped {skipped} accepted {accepted} refused {refused} no component {no_component} not found {not_found} nan {nan}");
    }
}

/// The tests of the collector the infill job `proxy2` added.
#[cfg(test)]
mod fn_vectors_proxy2 {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn put(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn load(text: &'static str, function: &str) -> (Vec<Case>, Vec<usize>) {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
        }
        (v.cases, Vec::new())
    }

    /// The signalling-NaN rule (BRIEF_LANE.md, main 2026-12-21): the harness's emulator keeps a signalling NaN's bits through
    /// `fld dword`, a real x87 quiets it at the load. On a row with such an input, every NaN float output is compared with its
    /// top fraction bit set, on both sides.
    fn quiet(bits: u32, row_snan: bool) -> u32 {
        if row_snan && (bits >> 23) & 0xFF == 0xFF && bits & 0x007F_FFFF != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    fn is_snan(bits: u32) -> bool {
        (bits >> 23) & 0xFF == 0xFF && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// The collector the exe's 0x1E0 bytes hold.
    fn read(b: &[u8]) -> GroundCollector {
        let f = |o: usize| f32::from_bits(word(b, o));
        let points = (0..word(b, 0x14) as usize)
            .map(|i| {
                let o = 0x20 + 0x30 * i;
                CollectorPoint {
                    position: [f(o), f(o + 4), f(o + 8), f(o + 12)],
                    normal: [f(o + 16), f(o + 20), f(o + 24), f(o + 28)],
                    root_a: word(b, o + 32),
                    key_a: word(b, o + 36),
                    root_b: word(b, o + 40),
                    key_b: word(b, o + 44),
                }
            })
            .collect();
        GroundCollector {
            early_out_distance: f(4),
            points,
            owner: word(b, 0x1A0),
            added: word(b, 0x1A4),
            surface: [u16::from_le_bytes([b[0x1A8], b[0x1A9]]), u16::from_le_bytes([b[0x1AA], b[0x1AB]])],
            flag: b[0x1AC],
            flag_high: b[0x1AD],
            component_id: word(b, 0x1B0),
            object: word(b, 0x1B4),
            top_dot: f(0x1B8),
            array_b: ArrayHeader { data: word(b, 0x1BC), count: word(b, 0x1C0), capacity_word: word(b, 0x1C4) },
            array_c: ArrayHeader { data: word(b, 0x1C8), count: word(b, 0x1CC), capacity_word: word(b, 0x1D0) },
            accum: [f(0x1D4), f(0x1D8), f(0x1DC)],
        }
    }

    /// Writes the fields the functions under test change onto the block `b` (the exe's offsets): the points, the surface words,
    /// the ground record's fields; every other word stays as `b` has it.
    fn write(c: &GroundCollector, b: &mut [u8]) {
        put(b, 0x14, c.points.len() as u32);
        for (i, p) in c.points.iter().enumerate() {
            let o = 0x20 + 0x30 * i;
            for (k, v) in p.position.iter().chain(p.normal.iter()).enumerate() {
                put(b, o + 4 * k, v.to_bits());
            }
            put(b, o + 32, p.root_a);
            put(b, o + 36, p.key_a);
            put(b, o + 40, p.root_b);
            put(b, o + 44, p.key_b);
        }
        b[0x1A8..0x1AA].copy_from_slice(&c.surface[0].to_le_bytes());
        b[0x1AA..0x1AC].copy_from_slice(&c.surface[1].to_le_bytes());
        b[0x1AC] = c.flag;
        b[0x1AD] = c.flag_high;
        put(b, 0x1B0, c.component_id);
        put(b, 0x1B4, c.object);
        put(b, 0x1B8, c.top_dot.to_bits());
    }

    /// The event the exe's buffer holds, as the port's point.
    fn event_of(b: &[u8]) -> CollectorPoint {
        let f = |o: usize| f32::from_bits(word(b, o));
        CollectorPoint {
            position: [f(0), f(4), f(8), f(12)],
            normal: [f(16), f(20), f(24), f(28)],
            root_a: word(b, 0x20),
            key_a: word(b, 0x24),
            root_b: word(b, 0x28),
            key_b: word(b, 0x2C),
        }
    }

    /// What `0x407BC0` and the objects under the point's second collidable give: the property array has three entries (entries
    /// 0 and 2 point at the object with the component, entry 1 at the all-zero object).
    fn hit_of(coll: &[u8], props: &[u8], comp: &[u8]) -> Option<GroundHit> {
        let count = word(coll, 0x98) as usize;
        let k = (0..count.min(3)).find(|&k| word(props, 16 * k) == 0x2001)?;
        let component = (k != 1).then(|| GroundComponent { id: word(comp, 0x10), accepts: word(comp, 0x3F8) & 0xFF != 0 });
        Some(GroundHit { object: word(props, 16 * k + 8), extra: word(props, 16 * k + 12), component })
    }

    /// `0x425510` (`FUN_00425510`), `GroundCollector::add_point`, with the collector's slot `+4` pointed at the exe's
    /// `0x8CDBE0` (the base add, which the port's [`GroundCollector::add_contact`] does) or at `0x848E30` (`ret 4`, which keeps
    /// no point, so the count does not rise): every word of the 0x1E0-byte collector, the points array with its `+0x20` /
    /// `+0x24` / `+0x28` / `+0x2C` words and the ground record's fields, equals the port's. The slot `0x424F50` the game
    /// stores there is not run here, so this is the add, the base add and the ground record together, not the game's filter.
    /// The grow branch of `0x8CDBE0` (count equal to the capacity) is not in the vectors (no allocator model for `0x88CF20`).
    #[test]
    fn fn_00425510_add_point() {
        let (cases, _) = load(include_str!("../../tests/fn_vectors/00425510.vec"), "0x00425510");
        let (mut grew, mut kept, mut null_parent, mut parent, mut snan_rows, mut grounded) = (0, 0, 0, 0, 0, 0);
        for c in &cases {
            // inputs: col, ev, cvt, a, pa, coll, pb, props, obj, obj0, comp, vt
            let (col, ev, cvt, a, coll, props, comp) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3], &c.inputs[5], &c.inputs[7], &c.inputs[10]);
            let event = event_of(ev);
            let (a_ptr, b_ptr) = (event.root_a, event.root_b);
            let (pa_ptr, pb_ptr) = (word(a, 0xC), word(coll, 0xC));
            // the chains: a collidable's parent word; the parents' own parent words are 0 in every row
            let parent_of = |p: u32| match p {
                p if p == a_ptr => pa_ptr,
                p if p == b_ptr => pb_ptr,
                _ => 0,
            };
            let key_of = |p: u32| if p == a_ptr { word(a, 4) } else { word(coll, 4) };
            let mut port = read(col);
            let before = port.points.len();
            let base = word(cvt, 4) == 0x008C_DBE0;
            assert!(base || word(cvt, 4) == 0x0084_8E30, "case {} slot {:#x}", c.index, word(cvt, 4));
            port.add_point(
                &event,
                |this, rec| {
                    if base {
                        this.add_contact(rec, parent_of, key_of);
                    }
                },
                |edx| {
                    assert_eq!(edx, b_ptr);
                    hit_of(coll, props, comp)
                },
            );
            grew += usize::from(port.points.len() > before);
            kept += usize::from(port.points.len() == before);
            null_parent += usize::from(base && (pa_ptr == 0 || pb_ptr == 0));
            parent += usize::from(base && pa_ptr != 0 && pb_ptr != 0);
            grounded += usize::from(port.object != 0);
            let row_snan = (0..8).any(|k| is_snan(word(ev, 4 * k))) || is_snan(word(col, 0x1B8));
            snan_rows += usize::from(row_snan);
            let mut want = col.clone();
            write(&port, &mut want);
            let got = &c.outputs[0];
            assert_eq!(got.len(), 0x1E0);
            let mut float_words: Vec<usize> = vec![4, 0x1B8, 0x1D4, 0x1D8, 0x1DC];
            for i in 0..port.points.len() {
                float_words.extend((0..8).map(|k| 0x20 + 0x30 * i + 4 * k));
            }
            for o in (0..0x1E0).step_by(4) {
                if o == 0 || o == 0x10 || o == 0x18 || (0x1AC..0x1B0).contains(&o) {
                    // the vtable pointer, the points pointer and the capacity word are the exe's own; +0x1AC is compared below
                    if o == 0x1AC {
                        assert_eq!(&got[0x1AC..0x1AE], &want[0x1AC..0x1AE], "case {} +0x1AC", c.index);
                    } else {
                        assert_eq!(word(got, o), word(col, o), "case {} word at {o:#x} stays", c.index);
                    }
                    continue;
                }
                let float = float_words.contains(&o);
                let (g, w) = (word(got, o), word(&want, o));
                let (g, w) = if float { (quiet(g, row_snan), quiet(w, row_snan)) } else { (g, w) };
                assert_eq!(g, w, "case {} word at {o:#x}", c.index);
            }
        }
        assert!(grew > 30 && kept > 1 && null_parent > 1 && parent > 20 && snan_rows > 0 && grounded > 5, "grew {grew} kept {kept} null {null_parent} parent {parent} snan {snan_rows} grounded {grounded}");
    }
}
