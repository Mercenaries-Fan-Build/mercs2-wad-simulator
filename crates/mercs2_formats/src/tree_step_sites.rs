//! The per-frame tree step's sites, found in the game image without per-build addresses, for the BUG-017 fix
//! ([`docs/fixpack/bug_register.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/fixpack/bug_register.md)): the step visits the tree batches round-robin
//! through a cursor it reads before wrapping it by the batch count, and nothing resets the cursor when a
//! level ends. A level with fewer batches than the last one loaded in the process can start with the cursor
//! past its batches, and the step's query (`FUN_004A28B0` in v1.1) reads through the pointer at `+4` of the
//! record there, which is NULL, without testing it. Byte signatures over
//! `.text` in the form of [`crate::lua_sites::Pattern`], cross-checked against each other and against the
//! batch count the tree render loops read ([`crate::tree_sites::TreeSites::batches`]).
//! Roles, from the disassembly of retail v1.1 (v1.0 addresses in brackets):
//!
//! | site | VA v1.1 \[v1.0\] | what it is |
//! |---|---|---|
//! | [`Site::TreeStep`] | `0x004A40C0` \[`0x004A4060`\] | `void __stdcall (float dt)` (`ret 4`), reads no register it did not set: walks its entry list (count `0x01174A34`), then queries up to 6 batches a call, each with the viewer positions `FUN_00517250` returned |
//! | [`Site::TreeStepCursor`] | `0x004A41C4` \[`0x004A4164`\] | the step's round-robin, [`CURSOR_FROM_STEP`] bytes into it: `edi = [cursor]`; per batch `record = edi · 0x710 + [batch table]`, the query, then `[cursor] = edi = ([cursor] + 1) % [batches]` |
//!
//! The first record of a call is read with the cursor as the previous call left it: the wrap comes after the
//! query. The cursor (`0x0198C884` in v1.1) is named by these three instructions and no other in the image.

use crate::exe_image::Image;
use crate::lua_sites::Pattern;
use crate::tree_sites::{self, TreeSitesError};

/// The resolved sites, in table order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Site {
    TreeStep,
    TreeStepCursor,
}

/// The [`Site::TreeStepCursor`] pattern starts this many bytes into the [`Site::TreeStep`] function.
pub const CURSOR_FROM_STEP: u32 = 0x104;
/// Offset in the [`Site::TreeStep`] function of its `mov eax, [batches]` (`a1 moffs`), the test that skips
/// the round-robin when there are no batches.
const STEP_BATCHES_AT: usize = 0xd4;
/// Offsets in the [`Site::TreeStepCursor`] pattern of the cursor (read `mov edi, [moffs]`, reloaded `mov
/// eax, [moffs]`, written back `mov [moffs], edi`) and of the batch count (`div dword [moffs]`).
const CURSOR_READ_AT: usize = 2;
const CURSOR_RELOAD_AT: usize = 60;
const CURSOR_BATCHES_AT: usize = 71;
const CURSOR_STORE_AT: usize = 84;

impl Site {
    pub const ALL: [Site; 2] = [Site::TreeStep, Site::TreeStepCursor];

    pub fn name(self) -> &'static str {
        match self {
            Site::TreeStep => "TreeStep",
            Site::TreeStepCursor => "TreeStepCursor",
        }
    }

    /// The byte signature, as space-separated hex with `??` wildcards.
    fn pattern(self) -> &'static str {
        match self {
            // push ebp; mov ebp,esp; and esp,-16; mov eax,[settings]; sub esp,0x54; cmp byte [eax+0x63],0;
            // push ebx; push esi; push edi; je <return>; lea eax,[esp+0x20]; call <viewer positions>;
            // mov ebx,eax; push <critical section>; mov [esp+0x20],ebx; call [EnterCriticalSection]
            Site::TreeStep => {
                "55 8b ec 83 e4 f0 a1 ?? ?? ?? ?? 83 ec 54 80 78 63 00 53 56 57 0f 84 ?? ?? ?? ?? 8d 44 24 20 \
                 e8 ?? ?? ?? ?? 8b d8 68 ?? ?? ?? ?? 89 5c 24 20 ff 15 ?? ?? ?? ??"
            }
            // mov edi,[cursor]; jmp +8; lea esp,[esp]; mov eax,[esp+0x18]; cmp eax,0x1e; jae <done>;
            // imul edi,edi,0x710; add edi,[batch table]; lea ecx,[esp+0x18]; mov edx,0x1e; sub edx,eax;
            // push ecx; lea eax,[esp+0x24]; push eax; mov eax,[esp+0x24]; call <batch query>; mov eax,[cursor];
            // add eax,1; xor edx,edx; div dword [batches]; add esi,1; cmp esi,ebx; mov edi,edx; mov [cursor],edi
            Site::TreeStepCursor => {
                "8b 3d ?? ?? ?? ?? eb 08 8d 64 24 00 8b 44 24 18 83 f8 1e 73 ?? 69 ff 10 07 00 00 03 3d ?? ?? ?? ?? \
                 8d 4c 24 18 ba 1e 00 00 00 2b d0 51 8d 44 24 24 50 8b 44 24 24 e8 ?? ?? ?? ?? a1 ?? ?? ?? ?? \
                 83 c0 01 33 d2 f7 35 ?? ?? ?? ?? 83 c6 01 3b f3 8b fa 89 3d ?? ?? ?? ??"
            }
        }
    }
}

/// What the BUG-017 fix needs: the function to detour and the two globals it compares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreeStepSites {
    /// The per-frame tree step, `void __stdcall (float dt)`: the hook target.
    pub step: u32,
    /// The round-robin cursor (`u32`): the index of the batch the step's next query reads.
    pub cursor: u32,
    /// The tree batch count (`u32`) the step wraps the cursor by.
    pub batches: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeStepSitesError {
    NoSection(&'static str),
    /// Each site's match count, when any is not exactly one.
    Matches(Vec<(Site, usize)>),
    /// The tree render loops, whose batch count the step's is checked against, did not resolve.
    Trees(TreeSitesError),
    /// The step's instructions do not name one cursor, or the batch count the render loops name.
    Inconsistent { site: u32, why: String },
}

impl std::fmt::Display for TreeStepSitesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TreeStepSitesError::NoSection(s) => write!(f, "the image has no {s} section"),
            TreeStepSitesError::Matches(m) => write!(
                f,
                "tree step sites did not resolve to exactly one match each: {}",
                m.iter().map(|(s, n)| format!("{}={n} match(es)", s.name())).collect::<Vec<_>>().join(", ")
            ),
            TreeStepSitesError::Trees(e) => write!(f, "the tree render loops the tree step is checked against: {e}"),
            TreeStepSitesError::Inconsistent { site, why } => write!(f, "the tree step sites at {site:#x} are inconsistent: {why}"),
        }
    }
}

impl std::error::Error for TreeStepSitesError {}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Resolve the step in `img` and check its batch count against the tree render loops'
/// ([`tree_sites::resolve`]).
pub fn resolve(img: &Image) -> Result<TreeStepSites, TreeStepSitesError> {
    let t = tree_sites::resolve(img).map_err(TreeStepSitesError::Trees)?;
    resolve_against(img, t.batches)
}

/// The step in `img`, checked against the batch count at `batches`.
fn resolve_against(img: &Image, batches: u32) -> Result<TreeStepSites, TreeStepSitesError> {
    let text = img.section(".text").ok_or(TreeStepSitesError::NoSection(".text"))?;
    let found: Vec<(Site, Vec<u32>)> = Site::ALL
        .iter()
        .map(|&s| {
            let hits = Pattern::parse(s.pattern()).expect("built-in pattern parses").find_all(text.bytes);
            (s, hits.iter().map(|&o| text.va + o as u32).collect())
        })
        .collect();
    if !found.iter().all(|(_, v)| v.len() == 1) {
        return Err(TreeStepSitesError::Matches(found.iter().map(|(s, v)| (*s, v.len())).collect()));
    }
    let (step, round_robin) = (found[0].1[0], found[1].1[0]);
    let bytes = |v: u32, n: usize| text.bytes.get((v.wrapping_sub(text.va)) as usize..).and_then(|b| b.get(..n));
    let bad = |why: String| TreeStepSitesError::Inconsistent { site: step, why };

    if round_robin != step.wrapping_add(CURSOR_FROM_STEP) {
        return Err(bad(format!("the round-robin at {round_robin:#x} is not {CURSOR_FROM_STEP:#x} bytes into the step")));
    }
    let r = bytes(round_robin, CURSOR_STORE_AT + 4).expect("a matched pattern lies in .text");
    let cursor = u32_at(r, CURSOR_READ_AT);
    for (what, at) in [("reloads", CURSOR_RELOAD_AT), ("writes", CURSOR_STORE_AT)] {
        if u32_at(r, at) != cursor {
            return Err(bad(format!("the round-robin reads the cursor at {cursor:#x} but {what} {:#x}", u32_at(r, at))));
        }
    }
    if u32_at(r, CURSOR_BATCHES_AT) != batches {
        return Err(bad(format!(
            "the round-robin wraps by the count at {:#x}, the tree render loops count batches at {batches:#x}",
            u32_at(r, CURSOR_BATCHES_AT)
        )));
    }
    let s = bytes(step, STEP_BATCHES_AT + 4).expect("the round-robin lies past it in .text");
    if s[STEP_BATCHES_AT - 1] != 0xa1 || u32_at(s, STEP_BATCHES_AT) != batches {
        return Err(bad(format!(
            "the step's +{:#x} is {:02x?}, not mov eax, [{batches:#x}]",
            STEP_BATCHES_AT - 1,
            &s[STEP_BATCHES_AT - 1..STEP_BATCHES_AT + 4]
        )));
    }
    if cursor == batches {
        return Err(bad(format!("the cursor and the batch count are both {cursor:#x}")));
    }
    for (what, va) in [("the cursor", cursor), ("the batch count", batches)] {
        // A global the game writes: a dword inside a section's mapped span (its `VirtualSize`, which the file
        // may hold less of), and not in `.text`.
        let mapped = img.sections.iter().any(|sec| {
            sec.header.name != ".text" && va >= sec.va && u64::from(va - sec.va) + 4 <= u64::from(sec.header.virtual_size)
        });
        if !mapped {
            return Err(bad(format!("{what} {va:#x} is not in a data section of the image")));
        }
    }
    Ok(TreeStepSites { step, cursor, batches })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exe_image::synth;

    /// Where the step sits in the synthetic `.text` (at 0x401000).
    const STEP_AT: usize = 0x100;

    /// What the step's instructions name.
    #[derive(Clone)]
    struct Step {
        read: u32,
        reload: u32,
        store: u32,
        wrap_batches: u32,
        test_batches: u32,
        /// Bytes between the function's start and its round-robin.
        gap: usize,
    }

    const CURSOR: u32 = 0x403010;
    const BATCHES: u32 = 0x403020;

    fn step() -> Step {
        Step { read: CURSOR, reload: CURSOR, store: CURSOR, wrap_batches: BATCHES, test_batches: BATCHES, gap: CURSOR_FROM_STEP as usize }
    }

    fn concrete(s: Site, fill: u8) -> Vec<u8> {
        s.pattern().split_ascii_whitespace().map(|t| if t == "??" { fill } else { u8::from_str_radix(t, 16).unwrap() }).collect()
    }

    fn put(b: &mut [u8], at: usize, v: u32) {
        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn image(s: &Step) -> Vec<u8> {
        let mut text = vec![0xcc; 0x400];
        let entry = concrete(Site::TreeStep, 0x11);
        text[STEP_AT..STEP_AT + entry.len()].copy_from_slice(&entry);
        text[STEP_AT + STEP_BATCHES_AT - 1] = 0xa1;
        put(&mut text, STEP_AT + STEP_BATCHES_AT, s.test_batches);
        let mut rr = concrete(Site::TreeStepCursor, 0x22);
        for (at, v) in [(CURSOR_READ_AT, s.read), (CURSOR_RELOAD_AT, s.reload), (CURSOR_BATCHES_AT, s.wrap_batches), (CURSOR_STORE_AT, s.store)] {
            put(&mut rr, at, v);
        }
        text[STEP_AT + s.gap..STEP_AT + s.gap + rr.len()].copy_from_slice(&rr);
        synth::pe(0x400000, &[(".text", 0x1000, text), (".data", 0x3000, vec![0; 0x100])])
    }

    fn resolve_step(s: &Step) -> Result<TreeStepSites, TreeStepSitesError> {
        resolve_against(&Image::from_file(&image(s)).unwrap(), BATCHES)
    }

    #[test]
    fn every_built_in_pattern_parses_and_its_offsets_name_their_operands() {
        for s in Site::ALL {
            Pattern::parse(s.pattern()).unwrap_or_else(|e| panic!("{}: {e:?}", s.name()));
        }
        let rr: Vec<&str> = Site::TreeStepCursor.pattern().split_whitespace().collect();
        assert_eq!(rr.len(), CURSOR_STORE_AT + 4);
        for (at, op) in [
            (CURSOR_READ_AT, &["8b", "3d"][..]),
            (CURSOR_RELOAD_AT, &["a1"]),
            (CURSOR_BATCHES_AT, &["f7", "35"]),
            (CURSOR_STORE_AT, &["89", "3d"]),
        ] {
            assert_eq!(rr[at - op.len()..at], *op, "the opcode before the operand at {at}");
            assert_eq!(rr[at..at + 4], ["??"; 4], "the operand at {at} is read, not matched");
        }
        let entry = Site::TreeStep.pattern().split_whitespace().count();
        assert!(entry < STEP_BATCHES_AT && STEP_BATCHES_AT + 4 <= CURSOR_FROM_STEP as usize, "the batch test lies between the two patterns");
    }

    #[test]
    fn the_step_resolves_and_names_its_cursor_and_batch_count() {
        assert_eq!(resolve_step(&step()).unwrap(), TreeStepSites { step: 0x401100, cursor: CURSOR, batches: BATCHES });
    }

    #[test]
    fn the_step_must_name_one_cursor_and_the_render_loops_batch_count() {
        let check = |s: Step| resolve_step(&s).unwrap_err().to_string();
        let e = check(Step { reload: 0x403014, ..step() });
        assert!(e.contains("reads the cursor at 0x403010 but reloads 0x403014"), "{e}");
        let e = check(Step { store: 0x403018, ..step() });
        assert!(e.contains("reads the cursor at 0x403010 but writes 0x403018"), "{e}");
        let e = check(Step { wrap_batches: 0x403024, ..step() });
        assert!(e.contains("wraps by the count at 0x403024, the tree render loops count batches at 0x403020"), "{e}");
        let e = check(Step { test_batches: 0x403024, ..step() });
        assert!(e.contains("not mov eax, [0x403020]"), "{e}");
        let e = check(Step { gap: CURSOR_FROM_STEP as usize + 4, ..step() });
        assert!(e.contains("is not 0x104 bytes into the step"), "{e}");
        let e = check(Step { read: BATCHES, reload: BATCHES, store: BATCHES, ..step() });
        assert!(e.contains("the cursor and the batch count are both 0x403020"), "{e}");
        let e = check(Step { read: 0x500000, reload: 0x500000, store: 0x500000, ..step() });
        assert!(e.contains("the cursor 0x500000 is not in a data section of the image"), "{e}");
        let e = check(Step { read: 0x401000, reload: 0x401000, store: 0x401000, ..step() });
        assert!(e.contains("the cursor 0x401000 is not in a data section of the image"), "{e}");
    }

    #[test]
    fn the_cursor_must_fit_inside_its_data_section() {
        // 0x4030fc is the last dword of .data's 0x100 bytes.
        let s = Step { read: 0x4030fc, reload: 0x4030fc, store: 0x4030fc, ..step() };
        assert_eq!(resolve_step(&s).unwrap().cursor, 0x4030fc);
        let e = resolve_step(&Step { read: 0x4030fd, reload: 0x4030fd, store: 0x4030fd, ..step() }).unwrap_err().to_string();
        assert!(e.contains("the cursor 0x4030fd is not in a data section of the image"), "{e}");
    }

    #[test]
    fn a_missing_or_doubled_site_reports_its_count() {
        let empty = synth::pe(0x400000, &[(".text", 0x1000, vec![0xcc; 64])]);
        let e = resolve_against(&Image::from_file(&empty).unwrap(), BATCHES).unwrap_err();
        assert_eq!(e, TreeStepSitesError::Matches(vec![(Site::TreeStep, 0), (Site::TreeStepCursor, 0)]));
        assert!(e.to_string().contains("TreeStep=0 match(es)"), "{e}");
        let mut text = concrete(Site::TreeStep, 0);
        text.extend(concrete(Site::TreeStepCursor, 0));
        text.extend(concrete(Site::TreeStepCursor, 0xff));
        let doubled = synth::pe(0x400000, &[(".text", 0x1000, text)]);
        let e = resolve_against(&Image::from_file(&doubled).unwrap(), BATCHES).unwrap_err();
        assert_eq!(e, TreeStepSitesError::Matches(vec![(Site::TreeStep, 1), (Site::TreeStepCursor, 2)]));
    }
}
