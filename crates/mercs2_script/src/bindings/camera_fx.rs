//! `Camera` engine binding namespace — luaL_Reg table VA 0x00b9a7d8, 14 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("Camera")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.
//!
//! # What every cfunc of this table reads and answers
//!
//! Argument 1 is the camera, read by `0x59FF50` (a userdata). Without one the answer is one nil and nothing is done;
//! the same holds when a required argument does not read. Every argument is read before the camera is looked up.
//!
//! The lookup is `0x70F560` (inside `0x5AECC0` for the setters that post through it): the camera owner whose handle
//! this is, and its active camera. `SetPosition`, `SetLookAt`, `Hold`, `Follow`, `Blend` and `SetShot` also ask that
//! camera's class (vtable `+0x2C`) to be `0xD`. A setter then posts to the camera and answers true, or answers false;
//! a getter pushes what it reads from the camera, or one nil.
//!
//! The port has neither the lookup nor the camera object. A NULL handle fails the lookup as in the exe. Any other handle
//! is taken as a camera: a setter hands what the host has a method for to that method, and a setter and a getter push
//! nothing, each with an `[unported]` line.

use std::cell::Cell;

use mercs2_luac::rt::{FromLua, Lua, MultiValue, Result as LuaResult, Value};

use crate::{EngineHost, Guid, SharedHost};
use super::{Installed, NsBuilder, Required};

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "CameraFx";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "Camera";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b9a7d8;

pub const REQUIRED: &[Required] = &[
    Required { name: "GetYaw", corpus_calls: 5 },
    Required { name: "SetYaw", corpus_calls: 7 },
    Required { name: "GetPitch", corpus_calls: 0 },
    Required { name: "SetPitch", corpus_calls: 1 },
    Required { name: "StopBlending", corpus_calls: 2 },
    Required { name: "Shake", corpus_calls: 6 },
    Required { name: "SetFOV", corpus_calls: 0 },
    Required { name: "GetFOV", corpus_calls: 0 },
    Required { name: "SetPosition", corpus_calls: 5 },
    Required { name: "SetLookAt", corpus_calls: 6 },
    Required { name: "Hold", corpus_calls: 3 },
    Required { name: "Follow", corpus_calls: 0 },
    Required { name: "Blend", corpus_calls: 3 },
    Required { name: "SetShot", corpus_calls: 2 },
];

/// `[0xDF5B54]`, degrees to radians: `SetYaw` (`0x5AEF78`) and `SetPitch` (`0x5AF1F8`) multiply by it before they post.
const RAD_PER_DEG: f32 = f32::from_bits(0x3C8E_FA35);

/// The message ids of the cfuncs that build their own message (`0x5AF750`, `0x5AF977`, `0x5AFB01`, `0x5AFCD5`,
/// `0x5AFE5C`).
const SET_POSITION: u32 = 0x7953_668E;
const SET_LOOK_AT: u32 = 0x54E7_BFED;
const HOLD: u32 = 0x2125_D0D6;
const FOLLOW: u32 = 0x4580_EAAE;
const BLEND: u32 = 0x6B5A_3CF6;

/// The 36 bytes a cfunc posts to the camera's vtable `+0x18`.
struct Message {
    /// `+0x00`: the object the message is about, 0 for none.
    h0: u64,
    /// `+0x04`: a hardpoint name hash, 0 for none.
    h1: u32,
    /// `+0x08`
    id: u32,
    /// `+0x0C`
    value: f32,
    /// `+0x10`
    f2: f32,
    /// `+0x14`; the key word after it (`+0x20`) is 0 in all five.
    pos: [f32; 3],
}

impl Message {
    fn new(id: u32) -> Message {
        Message { h0: 0, h1: 0, id, value: 0.0, f2: 0.0, pos: [0.0; 3] }
    }
}

/// What a cfunc read: the camera handle and what it would do with it, or `None` for the one-nil answer.
type Read<T> = LuaResult<Option<(u64, T)>>;

/// The arguments of one call, read the way the exe's readers read them.
struct Args(Vec<Value>);

impl Args {
    fn new(args: MultiValue) -> Args {
        Args(args.into_iter().collect())
    }

    /// `0x59FF50`: a light userdata's word. The port mints no full userdata.
    fn handle(&self, i: usize) -> Option<u64> {
        match self.0.get(i) {
            Some(v @ Value::LightUserData(_)) => Some(Guid::from_value(v).raw()),
            _ => None,
        }
    }

    /// `0x59F780`: a number, or a string Lua reads as one.
    fn number(&self, lua: &Lua, i: usize) -> Option<f32> {
        f32::from_lua(self.0.get(i)?.clone(), lua).ok()
    }

    /// `0x59F6D0`: a boolean, or a present nil as false.
    fn flag(&self, i: usize) -> Option<bool> {
        match self.0.get(i)? {
            Value::Boolean(b) => Some(*b),
            Value::Nil => Some(false),
            _ => None,
        }
    }

    /// `0x59FB00`: the name hash of a string (or of a number's text); a hash of 0 does not read.
    fn name(&self, lua: &Lua, i: usize) -> LuaResult<Option<(u32, String)>> {
        let Some(v) = self.0.get(i) else { return Ok(None) };
        Ok(lua.coerce_string(v.clone())?.and_then(|s| {
            let hash = mercs2_formats::hash::pandemic_hash_m2_bytes(&s.as_bytes());
            (hash != 0).then(|| (hash, s.to_string_lossy().to_string()))
        }))
    }

    /// `0x59FC30`: three numbers in a row.
    fn vector(&self, lua: &Lua, i: usize) -> Option<[f32; 3]> {
        Some([self.number(lua, i)?, self.number(lua, i + 1)?, self.number(lua, i + 2)?])
    }

    /// What `SetPosition` (`0x5AF632..0x5AF6E9`) and `SetLookAt` (`0x5AF822..0x5AF8D9`) read after the camera: a vector
    /// (`[0x11766F0]`, zero, without one), then an object, then a hardpoint name, each passed over when it does not
    /// read. Fills the message and returns the index of the argument after them.
    fn aim(&self, lua: &Lua, m: &mut Message) -> LuaResult<usize> {
        let mut next = 1;
        if let Some(v) = self.vector(lua, next) {
            m.pos = v;
            next += 3;
        }
        if let Some(object) = self.handle(next) {
            m.h0 = object;
            next += 1;
        }
        if let Some((hash, _)) = self.name(lua, next)? {
            m.h1 = hash;
            next += 1;
        }
        Ok(next)
    }
}

/// `0x5AF5E0`: the object, the hardpoint hash and the vector; a flag after them is read and not used.
fn read_set_position(lua: &Lua, a: &Args) -> Read<Message> {
    let Some(camera) = a.handle(0) else { return Ok(None) };
    let mut m = Message::new(SET_POSITION);
    a.aim(lua, &mut m)?;
    Ok(Some((camera, m)))
}

/// `0x5AF7D0`: as `SetPosition` with one more flag: the vector is a direction (the message's value 1.0) and not a point.
/// A last flag is read and not used.
fn read_set_look_at(lua: &Lua, a: &Args) -> Read<Message> {
    let Some(camera) = a.handle(0) else { return Ok(None) };
    let mut m = Message::new(SET_LOOK_AT);
    let next = a.aim(lua, &mut m)?;
    m.value = f32::from(u8::from(a.flag(next).unwrap_or(false)));
    Ok(Some((camera, m)))
}

/// `0x5AFA00`: two flags; the first is true when it does not read and the second is then the first. The first is the
/// message's value, the second its `f2`. A third is read and not used.
fn read_hold(_: &Lua, a: &Args) -> Read<Message> {
    let Some(camera) = a.handle(0) else { return Ok(None) };
    let first = a.flag(1);
    let next = 1 + usize::from(first.is_some());
    let first = first.unwrap_or(true);
    let second = a.flag(next).unwrap_or(first);
    let mut m = Message::new(HOLD);
    m.value = f32::from(u8::from(first));
    m.f2 = f32::from(u8::from(second));
    Ok(Some((camera, m)))
}

/// `0x5AFB90`: the object to follow (required) and a hardpoint name.
fn read_follow(lua: &Lua, a: &Args) -> Read<Message> {
    let (Some(camera), Some(object)) = (a.handle(0), a.handle(1)) else { return Ok(None) };
    let mut m = Message::new(FOLLOW);
    m.h0 = object;
    m.h1 = a.name(lua, 2)?.map_or(0, |(hash, _)| hash);
    Ok(Some((camera, m)))
}

/// `0x5AFD60`: a blend time (required), the message's value; a flag after it is read and not used.
fn read_blend(lua: &Lua, a: &Args) -> Read<Message> {
    let (Some(camera), Some(time)) = (a.handle(0), a.number(lua, 1)) else { return Ok(None) };
    let mut m = Message::new(BLEND);
    m.value = time;
    Ok(Some((camera, m)))
}

/// What `SetShot` hands to `0x720BB0`.
struct Shot {
    name: String,
    hash: u32,
    base: u64,
    target: u64,
}

/// `0x5AFEE0`: the shot's name and its base and target actors (all required); a flag after them is read and not used.
fn read_set_shot(lua: &Lua, a: &Args) -> Read<Shot> {
    let Some(camera) = a.handle(0) else { return Ok(None) };
    let (Some((hash, name)), Some(base), Some(target)) = (a.name(lua, 1)?, a.handle(2), a.handle(3)) else { return Ok(None) };
    Ok(Some((camera, Shot { name, hash, base, target })))
}

/// One nil: no camera argument, or a required argument that does not read (`0x4B2A50`).
fn nil() -> MultiValue {
    MultiValue::from_vec(vec![Value::Nil])
}

/// False: the lookup found no camera.
fn no_camera() -> MultiValue {
    MultiValue::from_vec(vec![Value::Boolean(false)])
}

/// An `[unported]` line a binding prints the first time it leaves something out.
struct Once {
    line: &'static str,
    said: Cell<bool>,
}

impl Once {
    fn new(line: &'static str) -> Once {
        Once { line, said: Cell::new(false) }
    }

    fn say(&self) {
        if !self.said.replace(true) {
            println!("{}", self.line);
        }
    }

    /// The line, with what the first such call left out.
    fn say_about(&self, what: std::fmt::Arguments<'_>) {
        if !self.said.replace(true) {
            println!("{} ({what})", self.line);
        }
    }
}

/// A setter: `read` the arguments, answer nil without them and false for a NULL camera, else `hand` the host what it
/// takes and push nothing, since the answer is the camera lookup's (`unanswered` says so).
fn setter<T: 'static>(
    lua: &Lua,
    host: &SharedHost,
    unanswered: &'static str,
    read: fn(&Lua, &Args) -> Read<T>,
    hand: impl Fn(&mut dyn EngineHost, T) + 'static,
) -> LuaResult<mercs2_luac::rt::Function> {
    let host = host.clone();
    let unanswered = Once::new(unanswered);
    lua.create_function(move |lua, args: MultiValue| {
        let Some((camera, what)) = read(lua, &Args::new(args))? else { return Ok(nil()) };
        if camera == 0 {
            return Ok(no_camera());
        }
        hand(&mut *host.borrow_mut(), what);
        unanswered.say();
        Ok(MultiValue::new())
    })
}

/// The `Camera` table, installed on the `Camera` global, shared with `camera.rs`; `camera_fx` installs *after* it in
/// `install_all`, so we first wire our own bindings, then re-attach the sibling `camera.rs` entries (SetNearFar/…) that
/// would otherwise be clobbered by the global replace.
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    // `0x5AED70`, `0x5AEFB0`, `0x5AF510`: the yaw, pitch (degrees, from the camera's rotation) and field of view (from
    // the camera's vtable `+0x28`) of the camera in use.
    for (name, unread) in [
        ("GetYaw", "[unported] 0x0070F560 Camera.GetYaw: the camera is not read, no value is pushed"),
        ("GetPitch", "[unported] 0x0070F560 Camera.GetPitch: the camera is not read, no value is pushed"),
        ("GetFOV", "[unported] 0x0070F560 Camera.GetFOV: the camera is not read, no value is pushed"),
    ] {
        let unread = Once::new(unread);
        b.real(name, lua.create_function(move |_, args: MultiValue| {
            Ok(match Args::new(args).handle(0) {
                None | Some(0) => nil(),
                Some(_) => {
                    unread.say();
                    MultiValue::new()
                }
            })
        })?)?;
    }

    // `0x5AEF10` (yaw), `0x5AF190` (pitch), `0x5AF470` (field of view): one number, posted through `0x5AECC0` as the
    // messages `0xC5F069BC`, `0xDD8FBBCF`, `0x7CF3F748` with the number times `[0xDF5B54]`. The host holds yaw and pitch
    // in radians and the field of view in degrees.
    let number: fn(&Lua, &Args) -> Read<f32> = |lua, a| Ok(a.handle(0).zip(a.number(lua, 1)));
    b.real("SetYaw", setter(lua, host, "[unported] 0x0070F560 Camera.SetYaw: the camera lookup is not run, no answer is pushed", number, |h, v| {
        h.camera_set_yaw(v * RAD_PER_DEG)
    })?)?;
    b.real("SetPitch", setter(lua, host, "[unported] 0x0070F560 Camera.SetPitch: the camera lookup is not run, no answer is pushed", number, |h, v| {
        h.camera_set_pitch(v * RAD_PER_DEG)
    })?)?;
    b.real("SetFOV", setter(lua, host, "[unported] 0x0070F560 Camera.SetFOV: the camera lookup is not run, no answer is pushed", number, |h, v| {
        h.camera_set_fov(v)
    })?)?;

    // `0x5AF230`: message `0x85642DCE` through `0x5AECC0`.
    let camera_only: fn(&Lua, &Args) -> Read<()> = |_, a| Ok(a.handle(0).map(|camera| (camera, ())));
    b.real("StopBlending", setter(lua, host, "[unported] 0x0070F560 Camera.StopBlending: the camera lookup is not run, no answer is pushed", camera_only, |h, ()| {
        h.camera_set_blending(false)
    })?)?;

    let on_object = Once::new("[unported] 0x005AF5E0 Camera.SetPosition: a position on an object's hardpoint has no host method");
    b.real("SetPosition", setter(lua, host, "[unported] 0x0070F560 Camera.SetPosition: the camera lookup is not run, no answer is pushed", read_set_position, move |h, m: Message| {
        if m.h0 == 0 {
            h.camera_set_position(m.pos);
        } else {
            on_object.say_about(format_args!("message {:#010X}, object {:#x}, hardpoint {:#010x}", m.id, m.h0, m.h1));
        }
    })?)?;

    let not_a_point = Once::new("[unported] 0x005AF7D0 Camera.SetLookAt: a target on an object's hardpoint or a look direction has no host method");
    b.real("SetLookAt", setter(lua, host, "[unported] 0x0070F560 Camera.SetLookAt: the camera lookup is not run, no answer is pushed", read_set_look_at, move |h, m: Message| {
        if m.h0 == 0 && m.value == 0.0 {
            h.camera_set_lookat(m.pos);
        } else {
            not_a_point.say_about(format_args!("message {:#010X}, object {:#x}, hardpoint {:#010x}, direction {}", m.id, m.h0, m.h1, m.value));
        }
    })?)?;

    let two_holds = Once::new("[unported] 0x005AFA00 Camera.Hold: two different hold flags have no host method");
    b.real("Hold", setter(lua, host, "[unported] 0x0070F560 Camera.Hold: the camera lookup is not run, no answer is pushed", read_hold, move |h, m: Message| {
        if m.value == m.f2 {
            h.camera_hold(m.value != 0.0);
        } else {
            two_holds.say_about(format_args!("message {:#010X}, {} and {}", m.id, m.value, m.f2));
        }
    })?)?;

    let on_hardpoint = Once::new("[unported] 0x005AFB90 Camera.Follow: the hardpoint to follow has no host method");
    b.real("Follow", setter(lua, host, "[unported] 0x0070F560 Camera.Follow: the camera lookup is not run, no answer is pushed", read_follow, move |h, m: Message| {
        h.camera_follow(m.h0);
        if m.h1 != 0 {
            on_hardpoint.say_about(format_args!("message {:#010X}, hardpoint {:#010x}", m.id, m.h1));
        }
    })?)?;

    let time = Once::new("[unported] 0x005AFD60 Camera.Blend: the blend time has no host method");
    b.real("Blend", setter(lua, host, "[unported] 0x0070F560 Camera.Blend: the camera lookup is not run, no answer is pushed", read_blend, move |h, m: Message| {
        h.camera_set_blending(true);
        time.say_about(format_args!("message {:#010X}, {} s", m.id, m.value));
    })?)?;

    // `0x720BB0` stores the name hash and the two actors on the camera.
    let actors = Once::new("[unported] 0x00720BB0 Camera.SetShot: the shot's base and target actors have no host method");
    b.real("SetShot", setter(lua, host, "[unported] 0x0070F560 Camera.SetShot: the camera lookup is not run, no answer is pushed", read_set_shot, move |h, s: Shot| {
        h.camera_set_shot(&s.name);
        actors.say_about(format_args!("shot {:#010x}, base {:#x}, target {:#x}", s.hash, s.base, s.target));
    })?)?;

    let h = host.clone();
    // ⚠ `Camera.Shake(uCamera, sShake, uTarget, nAmplitude, nTime)` — five arguments, the first and
    // third of them **handles**: `pmccon004.lua:117` is
    // `Camera.Shake(playerCamera, "ShakeCameraMedium", playerCharacter, 6, 5)` and `oilrig.lua:38`
    // is `Camera.Shake(StringToGuid("0x1"), "ShakeCameraConstantlyRandom", uiGuid, 0.5, 2000)`.
    // The earlier single-`Option<f32>` signature read the camera handle as the intensity; with
    // handles now arriving as lightuserdata that is not a mis-read but a raised conversion error, so
    // the whole shape has to be spelled out. Only the amplitude reaches the fixed-function camera
    // controller: the host posts the camera message (`0x5AF2D0`) the camera's shake block answers. An
    // absent amplitude or time is 0.0 (the number reader's default at `0x5AF3B2`: INFERRED for which
    // argument it serves; `StopShakeCameraConstantly` is called without them).
    // The exe answers nil and posts nothing without a camera (`0x5AF2FB`). Here the camera is not asked for:
    // `Player.GetCamera` answers nil.
    b.real("Shake", lua.create_function(move |_, (_camera, shake, target, amplitude, time): (Guid, String, Guid, Option<f32>, Option<f32>)| {
        Ok(h.borrow_mut().camera_shake(&shake, target.raw(), amplitude.unwrap_or(0.0), time.unwrap_or(0.0)))
    })?)?;

    // Preserve the sibling `Camera` surface installed earlier by `camera.rs`; `install_global` below
    // replaces the global table, so copy those functions into ours first (no name overlap).
    if let Ok(existing) = lua.globals().get::<mercs2_luac::rt::Table>(GLOBAL) {
        for pair in existing.pairs::<String, mercs2_luac::rt::Function>() {
            let (k, f) = pair?;
            b.extra(&k, f)?;
        }
    }

    b.install_global(GLOBAL)
}

/// The messages and the shot the readers build, against the bytes the exe's cfuncs hand to the camera.
#[cfg(test)]
mod fn_vectors_script_camera {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_luac::rt::LightUserData;

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(b[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    /// The arguments of a case: `n` slots of the captured stack (value word at `0x40 + 8i`, tag after it). A string is
    /// the name block of the object-form specs ("bone_chest"), or any text where the exe refuses the slot.
    fn args(lua: &Lua, c: &Case, n: usize) -> Args {
        let stk = &c.inputs[2];
        Args((0..n)
            .map(|i| {
                let (v, tag) = (word(stk, 0x40 + 8 * i), word(stk, 0x44 + 8 * i));
                match tag {
                    0 => Value::Nil,
                    1 => Value::Boolean(v != 0),
                    2 => Value::LightUserData(LightUserData(v as usize as *mut _)),
                    3 => Value::Number(f32::from_bits(v)),
                    4 => Value::String(lua.create_string("bone_chest").expect("string")),
                    5 => Value::Table(lua.create_table().expect("table")),
                    t => panic!("case {}: unexpected tag {t}", c.index),
                }
            })
            .collect())
    }

    /// The captured calls, each a stub index and its argument bytes (`sizes[stub]` of them).
    fn calls(block: &[u8], sizes: &[usize]) -> Vec<(u32, Vec<u8>)> {
        let n = word(block, 0);
        assert!(n <= 4, "{n} calls");
        let mut off = 4;
        (0..n)
            .map(|_| {
                let stub = word(block, off);
                let len = sizes[stub as usize];
                let body = block[off + 8..off + 8 + len].to_vec();
                off += 8 + len;
                (stub, body)
            })
            .collect()
    }

    fn cases(text: &str, function: &str) -> Vec<Case> {
        let v = Vectors::parse(text).expect("vectors parse");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty());
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every case returns");
        v.cases
    }

    /// Run `read` on every row and compare the 36 message bytes where the exe posted: the stubs are `send` (this word,
    /// message word, 36 bytes) and `kind` (this word). `posted` is how many rows must post.
    fn messages(text: &str, function: &str, n: usize, read: fn(&Lua, &Args) -> Read<Message>, posted: usize) {
        let lua = Lua::new().expect("lua");
        let mut seen = 0;
        for c in cases(text, function) {
            let got = read(&lua, &args(&lua, &c, n)).expect("read");
            let sent: Vec<Vec<u8>> = calls(c.outputs.last().expect("calls"), &[44, 4]).into_iter().filter(|(s, _)| *s == 0).map(|(_, b)| b).collect();
            if sent.is_empty() {
                assert!(got.is_none(), "case {}: the exe posts nothing and answers nil", c.index);
                continue;
            }
            let (camera, m) = got.unwrap_or_else(|| panic!("case {}: the exe posts", c.index));
            assert_ne!(camera, 0, "case {}", c.index);
            let exe = &sent[0][8..];
            let port = [
                u32::try_from(m.h0).expect("a guid is 32 bits"),
                m.h1,
                m.id,
                m.value.to_bits(),
                m.f2.to_bits(),
                m.pos[0].to_bits(),
                m.pos[1].to_bits(),
                m.pos[2].to_bits(),
                0,
            ];
            let exe_words: Vec<u32> = (0..9).map(|i| word(exe, 4 * i)).collect();
            assert_eq!(exe_words, port, "case {}: the message", c.index);
            seen += 1;
        }
        assert_eq!(seen, posted);
    }

    #[test]
    fn fn_005af5e0_set_position_message() {
        messages(include_str!("../../tests/fn_vectors/005af5e0.vec"), "0x005af5e0", 5, read_set_position, 3);
        messages(include_str!("../../tests/fn_vectors/005af5e0_obj.vec"), "0x005af5e0", 4, read_set_position, 4);
    }

    #[test]
    fn fn_005af7d0_set_look_at_message() {
        messages(include_str!("../../tests/fn_vectors/005af7d0.vec"), "0x005af7d0", 6, read_set_look_at, 5);
        messages(include_str!("../../tests/fn_vectors/005af7d0_obj.vec"), "0x005af7d0", 4, read_set_look_at, 4);
    }

    #[test]
    fn fn_005afa00_hold_message() {
        messages(include_str!("../../tests/fn_vectors/005afa00.vec"), "0x005afa00", 4, read_hold, 7);
        messages(include_str!("../../tests/fn_vectors/005afa00_n1.vec"), "0x005afa00", 1, read_hold, 1);
        messages(include_str!("../../tests/fn_vectors/005afa00_n2.vec"), "0x005afa00", 2, read_hold, 3);
    }

    #[test]
    fn fn_005afb90_follow_message() {
        messages(include_str!("../../tests/fn_vectors/005afb90.vec"), "0x005afb90", 3, read_follow, 3);
    }

    #[test]
    fn fn_005afd60_blend_message() {
        messages(include_str!("../../tests/fn_vectors/005afd60.vec"), "0x005afd60", 3, read_blend, 2);
    }

    /// The stubs are `kind` (this word) and `shot` (name hash, base, target, camera).
    #[test]
    fn fn_005afee0_set_shot_arguments() {
        let lua = Lua::new().expect("lua");
        let mut seen = 0;
        for c in cases(include_str!("../../tests/fn_vectors/005afee0.vec"), "0x005afee0") {
            let got = read_set_shot(&lua, &args(&lua, &c, 5)).expect("read");
            let stored: Vec<Vec<u8>> = calls(c.outputs.last().expect("calls"), &[4, 16]).into_iter().filter(|(s, _)| *s == 1).map(|(_, b)| b).collect();
            if stored.is_empty() {
                assert!(got.is_none(), "case {}: the exe stores nothing and answers nil", c.index);
                continue;
            }
            let (_, s) = got.unwrap_or_else(|| panic!("case {}: the exe stores a shot", c.index));
            let exe: Vec<u32> = (0..3).map(|i| word(&stored[0], 4 * i)).collect();
            assert_eq!(exe, [s.hash, s.base as u32, s.target as u32], "case {}", c.index);
            assert_eq!(s.name, "bone_chest", "case {}", c.index);
            seen += 1;
        }
        assert_eq!(seen, 2);
    }
}
