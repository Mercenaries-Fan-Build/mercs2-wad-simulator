//! The `hkpGroupFilter` constructor's sites, found in the game image without per-build addresses, for
//! the fix that gives v1.0-code builds the native constructor v1.1 has
//! ([`docs/fixpack/bug_register.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/fixpack/bug_register.md)).
//!
//! Each ray cast builds a collision filter on the stack (`FUN_00415670` and the cast at `0x004152FA`,
//! v1.0) and calls the constructor through a one-instruction thunk, `jmp [slot]`, with `ESI` = the
//! object. In v1.1 (`0x02500880`) the body is native: the `hkpCollisionFilter` constructor, five vtable
//! stores, `+0x20 = 2`, `-1` into every dword `+0x34..=+0xB0`, `+0x30 = 0`, `EAX = ESI`. In v1.0
//! (`0x03490000`) the same body calls the base constructor and stores the first vtable natively, then
//! hands the rest to the SecuROM interpreter (`jmp 0x01AAFF10`), which a capture of a DLC mission puts at
//! about 260 µs a call. Vtable names are RTTI claims (`.?AVhkpGroupFilter@@`).
//!
//! Three sites, from the decompilation of retail v1.0 (`pc-v10`; v1.1 in brackets):
//!
//! | site | VA v1.0 \[v1.1\] | what it is |
//! |---|---|---|
//! | [`Site::LoadedInit`] | `0x00A0D080` \[`0x00A0D0E0`\] | native code that finishes a loaded `hkpGroupFilter`: the base constructor (`call rel32`), the same five vtable stores at `+0x00/+0x08/+0x0C/+0x10/+0x14` and `+0x20 = 2`. It names the base constructor and the vtables the other two are checked against |
//! | [`Site::InterpretedBody`] | `0x03490000` \[absent\] | the v1.0 body: `mov ecx,esi`, the base constructor reached by `push <resume>; push <base>; ret`, the first vtable store, then `push 0x403056; push <after>; jmp <interpreter>`; `<after>` is `mov eax,esi; ret` |
//! | [`Site::NativeBody`] | absent \[`0x02500880`\] | the v1.1 body, every store in clear |
//!
//! A build holds exactly one of the two bodies. The three callers call a `.text` thunk (`0x006AEF70`
//! \[`0x006AF000`\], `ff 25 <slot>`) whose slot holds the body. An interpreted body is resolved with that
//! thunk, the one in `.text` whose slot holds it: the hook target. A native body needs no fix and is
//! resolved without it, because the official v1.1 exe on disk holds its slot empty until SecuROM's loader
//! fills it (`v11-patched-securom`; the slot holds the body in the process dump).

use crate::exe_image::Image;
use crate::lua_sites::Pattern;

/// The resolved sites, in table order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Site {
    LoadedInit,
    InterpretedBody,
    NativeBody,
}

/// In the [`Site::LoadedInit`] pattern: the base constructor's `call rel32` and the five vtable operands.
const INIT_CALL_AT: usize = 11;
const INIT_VTABLES_AT: [usize; 5] = [18, 25, 32, 39, 46];
/// In the [`Site::InterpretedBody`] pattern: the resume address after the base constructor (which is the
/// body's `+RESUME`), the base constructor, the first vtable, and the address the interpreter returns to
/// (the body's `+AFTER`).
const BODY_RESUME_PUSH_AT: usize = 3;
const BODY_BASE_PUSH_AT: usize = 8;
const BODY_RESUME: u32 = 21;
const BODY_VTABLE_AT: usize = 26;
const BODY_AFTER_PUSH_AT: usize = 36;
const BODY_AFTER: u32 = 49;
/// In the [`Site::NativeBody`] pattern the first three operands sit where the interpreted body's do; the
/// vtables follow the `or eax,-1`.
const NATIVE_VTABLES_AT: [usize; 5] = [26, 33, 40, 47, 54];

/// The store the constructor makes at `+0x20`.
pub const FIELD_20: u32 = 2;
/// The dwords `+0x34..=+0xB0` the constructor fills with `-1`.
pub const FILL_FROM: u32 = 0x34;
pub const FILL_TO: u32 = 0xb0;
/// The offsets of the five vtables, in store order.
pub const VTABLE_OFFSETS: [u32; 5] = [0x00, 0x08, 0x0c, 0x10, 0x14];
/// The bytes the constructor writes at most: the dword at [`FILL_TO`] is the last.
pub const CONSTRUCTED_BYTES: u32 = FILL_TO + 4;

impl Site {
    pub const ALL: [Site; 3] = [Site::LoadedInit, Site::InterpretedBody, Site::NativeBody];

    pub fn name(self) -> &'static str {
        match self {
            Site::LoadedInit => "GroupFilterLoadedInit",
            Site::InterpretedBody => "GroupFilterInterpretedBody",
            Site::NativeBody => "GroupFilterNativeBody",
        }
    }

    /// The byte signature, as space-separated hex with `??` wildcards.
    fn pattern(self) -> String {
        match self {
            // push esi; mov esi,[esp+8]; test esi,esi; jz +0x30; mov ecx,esi; call <base>;
            // mov [esi],<vt0>; mov [esi+8],<vt1>; mov [esi+0xc],<vt2>; mov [esi+0x10],<vt3>; mov [esi+0x14],<vt4>;
            // mov [esi+0x20],2; pop esi; ret
            Site::LoadedInit => "56 8b 74 24 08 85 f6 74 30 8b ce e8 ?? ?? ?? ?? c7 06 ?? ?? ?? ?? c7 46 08 ?? ?? ?? ?? \
                                 c7 46 0c ?? ?? ?? ?? c7 46 10 ?? ?? ?? ?? c7 46 14 ?? ?? ?? ?? c7 46 20 02 00 00 00 5e c3"
                .into(),
            // mov ecx,esi; push <resume>; push <base>; ret; <8 bytes never run>; or eax,-1; mov [esi],<vt0>;
            // push <interpreter argument>; push <after>; jmp <interpreter>; <4 bytes never run>; mov eax,esi; ret
            Site::InterpretedBody => "8b ce 68 ?? ?? ?? ?? 68 ?? ?? ?? ?? c3 ?? ?? ?? ?? ?? ?? ?? ?? 83 c8 ff c7 06 ?? ?? ?? ?? \
                                      68 ?? ?? ?? ?? 68 ?? ?? ?? ?? e9 ?? ?? ?? ?? ?? ?? ?? ?? 8b c6 c3"
                .into(),
            // mov ecx,esi; push <resume>; push <base>; ret; <8 bytes never run>; or eax,-1; the five vtable
            // stores; mov [esi+0x20],2; mov [esi+d],eax for d = 0x34..=0xb0; mov [esi+0x30],0; mov eax,esi; ret
            Site::NativeBody => {
                let mut p = String::from(
                    "8b ce 68 ?? ?? ?? ?? 68 ?? ?? ?? ?? c3 ?? ?? ?? ?? ?? ?? ?? ?? 83 c8 ff c7 06 ?? ?? ?? ?? \
                     c7 46 08 ?? ?? ?? ?? c7 46 0c ?? ?? ?? ?? c7 46 10 ?? ?? ?? ?? c7 46 14 ?? ?? ?? ?? c7 46 20 02 00 00 00",
                );
                for d in (FILL_FROM..=FILL_TO).step_by(4) {
                    if d < 0x80 {
                        p.push_str(&format!(" 89 46 {d:02x}"));
                    } else {
                        p.push_str(&format!(" 89 86 {:02x} {:02x} 00 00", d & 0xff, d >> 8));
                    }
                }
                p.push_str(" c7 46 30 00 00 00 00 8b c6 c3");
                p
            }
        }
    }
}

/// Where the constructor's body is, and what that means for a fix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Body {
    /// A v1.0-code build: the body hands its stores after the first vtable to the SecuROM interpreter.
    Interpreted {
        body: u32,
        /// The `.text` thunk the callers call: `ff 25 <slot>`, entered with `ESI` = the object,
        /// returning `EAX` = the object. The hook target.
        ctor: u32,
        /// The thunk's slot, which holds `body`.
        slot: u32,
    },
    /// A v1.1-code build: the body at this address is native; there is nothing to fix.
    Native(u32),
}

/// The constructor's body, and what the native body is built from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupFilterSites {
    pub body: Body,
    /// `hkpCollisionFilter`'s constructor: `thiscall` (`ECX` = the object), returns `EAX`, writes the
    /// object only.
    pub base_ctor: u32,
    /// The vtables stored at [`VTABLE_OFFSETS`].
    pub vtables: [u32; 5],
    /// The native code ([`Site::LoadedInit`]) the base constructor and the vtables were read from.
    pub loaded_init: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupFilterSitesError {
    NoSection(&'static str),
    /// Each site's match count, when [`Site::LoadedInit`] is not matched exactly once or the two bodies
    /// are not matched once between them.
    Matches(Vec<(Site, usize)>),
    /// The body does not name the base constructor or the vtables the loaded-init code names, or its
    /// thunk is not unique.
    Inconsistent { site: u32, why: String },
}

impl std::fmt::Display for GroupFilterSitesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GroupFilterSitesError::NoSection(s) => write!(f, "the image has no {s} section"),
            GroupFilterSitesError::Matches(m) => write!(
                f,
                "group-filter sites did not resolve to one loaded-init and one body: {}",
                m.iter().map(|(s, n)| format!("{}={n} match(es)", s.name())).collect::<Vec<_>>().join(", ")
            ),
            GroupFilterSitesError::Inconsistent { site, why } => write!(f, "the group-filter sites at {site:#x} are inconsistent: {why}"),
        }
    }
}

impl std::error::Error for GroupFilterSitesError {}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Every match of `site` in the image's code sections, as VAs.
fn find_in_code(img: &Image, site: Site) -> Vec<u32> {
    let p = Pattern::parse(&site.pattern()).expect("built-in pattern parses");
    img.sections
        .iter()
        .filter(|s| s.header.is_code())
        .flat_map(|s| p.find_all(s.bytes).into_iter().map(move |o| s.va + o as u32))
        .collect()
}

/// Resolve the constructor in `img`.
pub fn resolve(img: &Image) -> Result<GroupFilterSites, GroupFilterSitesError> {
    let text = img.section(".text").ok_or(GroupFilterSitesError::NoSection(".text"))?;
    let init_hits = Pattern::parse(&Site::LoadedInit.pattern())
        .expect("built-in pattern parses")
        .find_all(text.bytes)
        .into_iter()
        .map(|o| text.va + o as u32)
        .collect::<Vec<_>>();
    let interpreted = find_in_code(img, Site::InterpretedBody);
    let native = find_in_code(img, Site::NativeBody);
    if init_hits.len() != 1 || interpreted.len() + native.len() != 1 {
        return Err(GroupFilterSitesError::Matches(vec![
            (Site::LoadedInit, init_hits.len()),
            (Site::InterpretedBody, interpreted.len()),
            (Site::NativeBody, native.len()),
        ]));
    }
    let loaded_init = init_hits[0];
    let init = img.bytes_at(loaded_init).expect("a matched pattern lies in the image");
    let base_ctor = loaded_init.wrapping_add(INIT_CALL_AT as u32 + 5).wrapping_add(u32_at(init, INIT_CALL_AT + 1));
    let vtables = INIT_VTABLES_AT.map(|at| u32_at(init, at));

    let (at, is_native) = match (interpreted.first(), native.first()) {
        (Some(&b), None) => (b, false),
        (None, Some(&b)) => (b, true),
        _ => unreachable!("exactly one body matched"),
    };
    let bad = |why: String| GroupFilterSitesError::Inconsistent { site: at, why };
    let b = img.bytes_at(at).expect("a matched pattern lies in the image");
    if u32_at(b, BODY_RESUME_PUSH_AT) != at + BODY_RESUME {
        return Err(bad(format!("the body resumes after the base constructor at {:#x}, not at its +{BODY_RESUME:#x}", u32_at(b, BODY_RESUME_PUSH_AT))));
    }
    if u32_at(b, BODY_BASE_PUSH_AT) != base_ctor {
        return Err(bad(format!(
            "the body's base constructor is {:#x}, the loaded-init code's at {loaded_init:#x} is {base_ctor:#x}",
            u32_at(b, BODY_BASE_PUSH_AT)
        )));
    }
    let body_vtables: Vec<u32> = if is_native {
        NATIVE_VTABLES_AT.iter().map(|&o| u32_at(b, o)).collect()
    } else {
        vec![u32_at(b, BODY_VTABLE_AT)]
    };
    if body_vtables[..] != vtables[..body_vtables.len()] {
        return Err(bad(format!("the body stores the vtables {body_vtables:#x?}, the loaded-init code {vtables:#x?}")));
    }
    if text.bytes.get((base_ctor.wrapping_sub(text.va)) as usize..).and_then(|c| c.get(..2)) != Some(&[0x8b, 0xc1][..]) {
        return Err(bad(format!("the base constructor {base_ctor:#x} does not start mov eax,ecx in .text")));
    }
    if is_native {
        return Ok(GroupFilterSites { body: Body::Native(at), base_ctor, vtables, loaded_init });
    }
    if u32_at(b, BODY_AFTER_PUSH_AT) != at + BODY_AFTER {
        return Err(bad(format!("the interpreter returns to {:#x}, not to the body's +{BODY_AFTER:#x}", u32_at(b, BODY_AFTER_PUSH_AT))));
    }

    // The one `.text` thunk whose slot holds the body.
    let jmp = Pattern::parse("ff 25 ?? ?? ?? ??").expect("built-in pattern parses");
    let thunks: Vec<(u32, u32)> = jmp
        .find_all(text.bytes)
        .into_iter()
        .filter_map(|o| {
            let slot = u32_at(text.bytes, o + 2);
            (img.u32_at(slot) == Some(at)).then_some((text.va + o as u32, slot))
        })
        .collect();
    let &[(ctor, slot)] = &thunks[..] else {
        return Err(bad(format!("{} .text thunks jump through a slot holding the body: {thunks:#x?}", thunks.len())));
    };
    Ok(GroupFilterSites { body: Body::Interpreted { body: at, ctor, slot }, base_ctor, vtables, loaded_init })
}

/// What the native constructor leaves in an object's first [`CONSTRUCTED_BYTES`] bytes, after the
/// base constructor ran on it: the five vtables, `+0x20`, the `-1` fill and `+0x30`, in v1.1's order.
pub fn native_stores(sites: &GroupFilterSites, object: &mut [u8]) {
    let put = |b: &mut [u8], at: u32, v: u32| b[at as usize..at as usize + 4].copy_from_slice(&v.to_le_bytes());
    for (off, vt) in VTABLE_OFFSETS.iter().zip(sites.vtables) {
        put(object, *off, vt);
    }
    put(object, 0x20, FIELD_20);
    for d in (FILL_FROM..=FILL_TO).step_by(4) {
        put(object, d, u32::MAX);
    }
    put(object, 0x30, 0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exe_image::synth;

    const TEXT: u32 = 0x401000;
    const INIT_AT: usize = 0x100;
    const BASE_AT: usize = 0x200;
    const THUNK_AT: usize = 0x300;
    /// A second code section holding the body, and a data section holding the thunk's slot.
    const SEC: u32 = 0x410000;
    const BODY_AT: u32 = SEC + 0x40;
    const SLOT: u32 = 0x420010;
    const VT: [u32; 5] = [0xb6cb7c, 0xb6cb70, 0xb6cb5c, 0xb6cb50, 0xb6cb44];

    fn concrete(s: Site, fill: u8) -> Vec<u8> {
        s.pattern().split_ascii_whitespace().map(|t| if t == "??" { fill } else { u8::from_str_radix(t, 16).unwrap() }).collect()
    }

    fn put(b: &mut [u8], at: usize, v: u32) {
        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    #[derive(Clone)]
    struct Build {
        native: bool,
        body_base: u32,
        body_vt0: u32,
        body_resume: u32,
        body_after: u32,
        slot_holds: u32,
        second_thunk: bool,
    }

    fn v10() -> Build {
        Build { native: false, body_base: TEXT + BASE_AT as u32, body_vt0: VT[0], body_resume: BODY_AT + BODY_RESUME, body_after: BODY_AT + BODY_AFTER, slot_holds: BODY_AT, second_thunk: false }
    }

    fn image(b: &Build) -> Vec<u8> {
        let mut text = vec![0xcc; 0x400];
        let mut init = concrete(Site::LoadedInit, 0);
        let call_rel = (BASE_AT as i64 - (INIT_AT + INIT_CALL_AT + 5) as i64) as i32 as u32;
        put(&mut init, INIT_CALL_AT + 1, call_rel);
        for (at, v) in INIT_VTABLES_AT.iter().zip(VT) {
            put(&mut init, *at, v);
        }
        text[INIT_AT..INIT_AT + init.len()].copy_from_slice(&init);
        text[BASE_AT..BASE_AT + 2].copy_from_slice(&[0x8b, 0xc1]);
        text[THUNK_AT..THUNK_AT + 2].copy_from_slice(&[0xff, 0x25]);
        put(&mut text, THUNK_AT + 2, SLOT);
        if b.second_thunk {
            text[THUNK_AT + 8..THUNK_AT + 10].copy_from_slice(&[0xff, 0x25]);
            put(&mut text, THUNK_AT + 10, SLOT);
        }
        let mut body = concrete(if b.native { Site::NativeBody } else { Site::InterpretedBody }, 0x55);
        put(&mut body, BODY_RESUME_PUSH_AT, b.body_resume);
        put(&mut body, BODY_BASE_PUSH_AT, b.body_base);
        if b.native {
            for (at, v) in NATIVE_VTABLES_AT.iter().zip(VT) {
                put(&mut body, *at, v);
            }
            put(&mut body, BODY_VTABLE_AT, b.body_vt0);
        } else {
            put(&mut body, BODY_VTABLE_AT, b.body_vt0);
            put(&mut body, BODY_AFTER_PUSH_AT, b.body_after);
        }
        let mut sec = vec![0xcc; 0x200];
        sec[0x40..0x40 + body.len()].copy_from_slice(&body);
        let mut data = vec![0; 0x40];
        put(&mut data, 0x10, b.slot_holds);
        let mut file = synth::pe(0x400000, &[(".text", 0x1000, text), ("Stext", 0x10000, sec), (".data", 0x20000, data)]);
        // Mark .text and Stext as code (section headers at 0x178, Characteristics at +36).
        for (i, ch) in [(0usize, 0x6000_0020u32), (1, 0xe000_0020), (2, 0xc000_0040)] {
            let at = 0x178 + i * 40 + 36;
            file[at..at + 4].copy_from_slice(&ch.to_le_bytes());
        }
        file
    }

    fn resolve_build(b: &Build) -> Result<GroupFilterSites, GroupFilterSitesError> {
        resolve(&Image::from_file(&image(b)).unwrap())
    }

    #[test]
    fn every_built_in_pattern_parses_and_the_bodies_have_their_retail_lengths() {
        for s in Site::ALL {
            Pattern::parse(&s.pattern()).unwrap_or_else(|e| panic!("{}: {e:?}", s.name()));
        }
        // pc-v10 0x03490000..0x03490034 and pc-v11 0x02500880..0x02500952.
        assert_eq!(Pattern::parse(&Site::InterpretedBody.pattern()).unwrap().len(), 52);
        assert_eq!(Pattern::parse(&Site::NativeBody.pattern()).unwrap().len(), 0xd2);
        assert_eq!(Pattern::parse(&Site::LoadedInit.pattern()).unwrap().len(), 59);
    }

    #[test]
    fn the_retail_bodies_match_their_patterns() {
        // Read with Ghidra (pc-v10 0x03490000, pc-v11 0x02500880).
        let v10 = hex("8bce68150049036880de8c00c37c3e4fda00d37ae383c8ffc7067ccbb60068563040006831004903e9e3fe61fe788cae3a8bc6c3");
        let v11 = hex(
            "8bce689508500268f0e08c00c36a7467a5ac49ddad83c8ffc7067ccbb600c7460870cbb600c7460c5ccbb600c7461050cbb600c7461444cbb600\
             c746200200000089463489463889463c89464089464489464889464c89465089465489465889465c89466089466489466889466c89467089467489\
             467889467c89868000000089868400000089868800000089868c00000089869000000089869400000089869800000089869c0000008986a0000000\
             8986a40000008986a80000008986ac0000008986b0000000c74630000000008bc6c3",
        );
        assert_eq!(Pattern::parse(&Site::InterpretedBody.pattern()).unwrap().find_all(&v10), [0]);
        assert_eq!(Pattern::parse(&Site::NativeBody.pattern()).unwrap().find_all(&v11), [0]);
        assert!(Pattern::parse(&Site::NativeBody.pattern()).unwrap().find_all(&v10).is_empty());
        assert!(Pattern::parse(&Site::InterpretedBody.pattern()).unwrap().find_all(&v11).is_empty());
        // The native body's operands sit where the resolver reads them.
        assert_eq!(u32_at(&v11, BODY_BASE_PUSH_AT), 0x8ce0f0);
        assert_eq!(NATIVE_VTABLES_AT.map(|o| u32_at(&v11, o)), VT);
        assert_eq!(u32_at(&v10, BODY_BASE_PUSH_AT), 0x8cde80);
        assert_eq!(u32_at(&v10, BODY_VTABLE_AT), VT[0]);
        assert_eq!(u32_at(&v10, BODY_RESUME_PUSH_AT), 0x03490000 + BODY_RESUME);
        assert_eq!(u32_at(&v10, BODY_AFTER_PUSH_AT), 0x03490000 + BODY_AFTER);
    }

    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn an_interpreted_body_resolves_with_its_thunk_base_and_vtables() {
        let s = resolve_build(&v10()).unwrap();
        assert_eq!(
            s,
            GroupFilterSites {
                body: Body::Interpreted { body: BODY_AT, ctor: TEXT + THUNK_AT as u32, slot: SLOT },
                base_ctor: TEXT + BASE_AT as u32,
                vtables: VT,
                loaded_init: TEXT + INIT_AT as u32,
            }
        );
    }

    #[test]
    fn a_native_body_resolves_as_native_whether_or_not_its_slot_is_filled() {
        let s = resolve_build(&Build { native: true, ..v10() }).unwrap();
        assert_eq!(s.body, Body::Native(BODY_AT));
        let s = resolve_build(&Build { native: true, slot_holds: 0, ..v10() }).unwrap();
        assert_eq!(s.body, Body::Native(BODY_AT));
    }

    #[test]
    fn the_body_must_name_what_the_loaded_init_code_names() {
        let check = |b: Build| resolve_build(&b).unwrap_err().to_string();
        let e = check(Build { body_base: TEXT + 0x210, ..v10() });
        assert!(e.contains("base constructor is 0x401210"), "{e}");
        let e = check(Build { body_vt0: 0xb6cb80, ..v10() });
        assert!(e.contains("stores the vtables"), "{e}");
        let e = check(Build { body_resume: BODY_AT + 0x20, ..v10() });
        assert!(e.contains("resumes after the base constructor"), "{e}");
        let e = check(Build { body_after: BODY_AT + 0x40, ..v10() });
        assert!(e.contains("interpreter returns to"), "{e}");
        let e = check(Build { slot_holds: BODY_AT + 4, ..v10() });
        assert!(e.contains("0 .text thunks"), "{e}");
        let e = check(Build { second_thunk: true, ..v10() });
        assert!(e.contains("2 .text thunks"), "{e}");
    }

    #[test]
    fn a_missing_site_reports_every_count() {
        let empty = synth::pe(0x400000, &[(".text", 0x1000, vec![0xcc; 64])]);
        let e = resolve(&Image::from_file(&empty).unwrap()).unwrap_err();
        assert_eq!(e, GroupFilterSitesError::Matches(vec![(Site::LoadedInit, 0), (Site::InterpretedBody, 0), (Site::NativeBody, 0)]));
    }

    #[test]
    fn the_native_stores_are_v1_1s() {
        let s = resolve_build(&v10()).unwrap();
        let mut o = vec![0xaau8; 0x100];
        native_stores(&s, &mut o);
        for (off, vt) in VTABLE_OFFSETS.iter().zip(VT) {
            assert_eq!(u32_at(&o, *off as usize), vt);
        }
        assert_eq!(u32_at(&o, 0x20), 2);
        assert_eq!(u32_at(&o, 0x30), 0);
        for d in (0x34..=0xb0).step_by(4) {
            assert_eq!(u32_at(&o, d), u32::MAX, "+{d:#x}");
        }
        // Nothing else: +0x04, +0x18..0x20, +0x24..0x30 and from +0xB4 on keep their bytes.
        for at in (0x04..0x08).chain(0x18..0x20).chain(0x24..0x30).chain(0xb4..0x100) {
            assert_eq!(o[at], 0xaa, "+{at:#x}");
        }
    }
}
