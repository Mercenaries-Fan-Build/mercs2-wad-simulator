//! Static tables: the world-load milestone ladder, high-signal Lua prefixes, and the
//! known-crash-EIP map. Single source of truth — extend here as new markers appear.

/// One milestone phase. `matches` are substrings; a phase is "reached" if ANY of its
/// substrings appears in a line's message.
pub struct Phase {
    pub idx: usize,
    pub name: &'static str,
    pub matches: &'static [&'static str],
}

/// Version of the `LADDER` **table**, bumped ONLY when `LADDER` changes.
///
/// # Why this is not the crate version
///
/// `phase_idx` is an ordinal into `LADDER`, so it is meaningless without knowing which
/// ladder produced it: inserting a phase mid-table shifts every ordinal after it, and
/// `pct` (`furthest_idx / (LADDER.len() - 1)`) silently rescales every previously
/// reported percentage. A consumer aggregating across ladders needs to know which one it
/// is looking at.
///
/// The crate version cannot answer that. A patch release that never touches this table
/// still bumps it, so it cannot distinguish "same ladder, new release" from "table edited
/// inside a patch release" — and the second is exactly the case that must not be pooled.
///
/// # The bump rule
///
/// Bump this by 1 when, and only when, `LADDER` changes: a phase added, removed,
/// reordered, renamed, or its `matches` substrings edited. Do **not** bump it for
/// anything else in this crate. `ladder_version_pins_the_table` below fails until the
/// bump is made, so the rule is enforced rather than remembered.
///
/// # Why `usize`
///
/// So `mercs2-sdk`'s `gen_ladder.py` can read it with the `CONST_RE` it already has
/// (`pub const NAME: usize = N;`) if it grows an `M2_LADDER_VERSION` emit — no regex
/// change, no second parse shape. It is an opaque monotonic integer, not a count.
pub const LADDER_VERSION: usize = 2;

/// The ordered load → world → gameplay ladder. Order matches the observed chronology
/// of a deep load (`storage/pmc_blackbox-vanilla-boot-into-game.log`): the GlobalEnter
/// entity-construction burst (player/WAITFORGAME/act-staging) fires before mission-flow
/// + the WAITFORSTREAMING layer cycles, which precede the portal enables and GlobalExit.
pub static LADDER: &[Phase] = &[
    // Version-independent on purpose. The banner is `PMC Blackbox v<version> (ASI Loader)`, and
    // since pmc_blackbox stamps the real git tag (b4ec854, 2026-07-01) that version is whatever
    // shipped — 0.4.x and 3.x both appear in the committed captures, and 4.x will arrive. Pinning
    // `v3` made this rung a version-family filter: it matched one of the three families that have
    // actually produced logs, and would have gone quiet at 4.0 with no failure to notice.
    //
    // It is also the only rung reachable without `PMC_VERBOSE_LOG=1` — every other marker comes
    // through the verbose-gated Lua hook, while the banner is always logged. So the string was
    // blinding progression reporting for precisely the default configuration.
    Phase { idx: 0,  name: "Process init",            matches: &["PMC Blackbox v"] },
    Phase { idx: 1,  name: "Pool/hooks armed",        matches: &["render-instance pool initialized"] },
    Phase { idx: 2,  name: "Shell sound init",        matches: &["SoundShellBootstrap.Init"] },
    Phase { idx: 3,  name: "Shell init",              matches: &["Top of ShellBootstrap::Init()"] },
    Phase { idx: 4,  name: "Intro movies",            matches: &["Attempting to play movie", "Playing EA", "Playing Pandemic"] },
    Phase { idx: 5,  name: "Movies complete",         matches: &["All movies complete"] },
    Phase { idx: 6,  name: "Precache",                matches: &["StartPrecache()"] },
    Phase { idx: 7,  name: "Soundbanks ready",        matches: &["Shell music started"] },
    Phase { idx: 8,  name: "Shell exit",              matches: &["Shell exited"] },
    Phase { idx: 9,  name: "Game bootstrap",          matches: &["GameBootstrap - bailing because finished shell"] },
    Phase { idx: 10, name: "WORLD LOAD START",        matches: &["Loading vz level with vz masterscript"] },
    Phase { idx: 11, name: "Player spawn",            matches: &["CreatePlayerCharacter"] },
    Phase { idx: 12, name: "WAITFORGAME",             matches: &["STATE_WAITFORGAME (refcount="] },
    Phase { idx: 13, name: "GlobalEnter begin",       matches: &["GlobalEnter - Begin"] },
    Phase { idx: 14, name: "Act staging",             matches: &["Staging Act"] },
    Phase { idx: 15, name: "Mission flow data",       matches: &["Setting flow data ("] },
    Phase { idx: 16, name: "Streaming (WAITFORSTREAMING)", matches: &["STATE_WAITFORSTREAMING (refcount="] },
    Phase { idx: 17, name: "GlobalEnter complete",    matches: &["GlobalEnter - Complete"] },
    Phase { idx: 18, name: "World entities online",   matches: &["Enabling "] }, // + "portal", checked in report
    Phase { idx: 19, name: "Module/job imports",      matches: &["Dynamically imported module"] },
    Phase { idx: 20, name: "World fully loaded (GlobalExit)", matches: &["GlobalExit - Complete"] },
];

/// Phase index that marks the load fully completing into gameplay (GlobalExit complete).
pub const REACHED_WORLD_IDX: usize = 20;
/// Softer bar: reached world-entity construction (player created), even if it didn't finish.
pub const ENTERED_WORLD_IDX: usize = 11;

// The high-signal Lua prefixes ("###!,###,!!!,##@,@@@,***,=-=") and the routine
// sources ("lua,pool") are the CLI defaults (see main.rs `--signals` / `--routine`).

/// Debug instrumentation we added to pmc_bb.dll — the high-value diagnostic sources.
pub static INSTRUMENTATION: &[&str] = &["crash", "mtrl", "stall", "cc", "prmg-bw", "prmg-key", "prmg-key2", "seg"];

/// Init-noise sources (collapsed to a count + their ARMED/summary line).
pub static INIT_NOISE: &[&str] = &["blackbox", "compat", "lualog"];

/// Every source tag we know about. A source NOT in this set is surfaced as
/// "UNKNOWN SOURCE" — likely new instrumentation we haven't taught loadprobe about.
pub static KNOWN_SOURCES: &[&str] = &[
    "lua", "world", "pool", "blackbox", "compat", "lualog",
    "crash", "mtrl", "cc", "stall", "seg", "prmg", "prmg-bw", "prmg-key", "prmg-key2", "heap",
    "raw", "vmem",
    "mod-crash", "trace-base", "trace-fault",
    // pmc_bb's stop for a Quartermaster failure with no retail dialog (`FATAL-NODIALOG`).
    "qm",
];

pub fn is_known_source(s: &str) -> bool {
    KNOWN_SOURCES.contains(&s)
}

/// Known crash EIP → suspected-subsystem label (ties to the memory notes).
/// `teardown` marks an EIP that is a process hard-close / teardown ARTIFACT, not a
/// spontaneous bug — the user force-killed the game and a worker faulted on the way out.
pub struct KnownEip {
    pub eip: u32,
    pub label: &'static str,
    pub teardown: bool,
}

pub static KNOWN_EIPS: &[KnownEip] = &[
    KnownEip { eip: 0x0061981F, label: "MTRL multi-material array overrun (FIXED 2026-06-16)", teardown: false },
    // 0x874E7D: the texture-streaming worker faulting on PROCESS TEARDOWN (hard-close).
    // EDI points at the english.wad path string mid-read; AV target=F011157A is the
    // texture sentinel. Confirmed by the user to be a manual hard-close, NOT a load bug.
    KnownEip { eip: 0x00874E7D, label: "texture-streaming worker fault on process teardown (HARD-CLOSE artifact, not a spontaneous bug)", teardown: true },
    KnownEip { eip: 0x0047AA5C, label: "PRMG null render-handle (record+4=0)", teardown: false },
    KnownEip { eip: 0x0047A7D8, label: "PRMG twin pass / binding-array", teardown: false },
    KnownEip { eip: 0x0084DD5B, label: "MTRL texture-handle overrun", teardown: false },
    KnownEip { eip: 0x004CC064, label: "render/texture-component pool NULL-fallback", teardown: false },
    KnownEip { eip: 0x007E045E, label: "ECS texture-component type-confusion", teardown: false },
    // The D3D pool's three trackers, one per resource kind. Each starts by dereferencing the object a
    // create wrapper hands it, and no wrapper tests the create's HRESULT, so a failed create faults here
    // with AV READ target=0 and, when it is the create's own failure, EAX=8007000E (E_OUTOFMEMORY).
    // BUG-013 in https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/fixpack/bug_register.md; layouts in https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/d3d_resource_pool.md.
    // Both E_OUTOFMEMORY crashes on record came in mid-game, after 18 and 29 minutes. 0x0085C8D0 was also
    // seen earlier on the wardrobe preview (menu-open), reached via model-instantiation frames
    // 0x4A483B/0x479775/0x4796A9/0x471A83 → 0x84DDCB. NOT teardown artifacts.
    KnownEip { eip: 0x0085C779, label: "D3D pool: a failed CreateTexture reached the tracker unchecked, v1.0 code (BUG-013; EAX=8007000E = out of memory)", teardown: false },
    KnownEip { eip: 0x0085C830, label: "D3D pool: a failed CreateIndexBuffer reached the tracker unchecked, v1.0 code (BUG-013; EAX=8007000E = out of memory)", teardown: false },
    KnownEip { eip: 0x0085C8D0, label: "D3D pool: a failed CreateVertexBuffer reached the tracker unchecked, v1.0 code (BUG-013; EAX=8007000E = out of memory)", teardown: false },
    KnownEip { eip: 0x0085C999, label: "D3D pool: a failed CreateTexture reached the tracker unchecked, v1.1 code (BUG-013; EAX=8007000E = out of memory)", teardown: false },
    KnownEip { eip: 0x0085CA50, label: "D3D pool: a failed CreateIndexBuffer reached the tracker unchecked, v1.1 code (BUG-013; EAX=8007000E = out of memory)", teardown: false },
    KnownEip { eip: 0x0085CAF0, label: "D3D pool: a failed CreateVertexBuffer reached the tracker unchecked, v1.1 code (BUG-013; EAX=8007000E = out of memory)", teardown: false },
    // 0x004A2911: the tree step's batch query (the body `FUN_004A28F0` jumps to, v1.0): `mov ecx, [esi+0x28]`
    // with ESI = the pointer at +4 of the batch record the step's round-robin cursor selects. AV READ
    // target=00000028 = that pointer is NULL: the cursor is past the level's tree batches, left there by a
    // level with more of them loaded earlier in the process (Venezuela 30, then a level with 10).
    // BUG-017 in https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/fixpack/bug_register.md.
    KnownEip { eip: 0x004A2911, label: "tree step: the round-robin cursor is past this level's tree batches, v1.0 code (BUG-017; a level with more batches was loaded earlier in the process)", teardown: false },
    // 0x00478E43: mesh-geometry handler (cluster of 0x00478F2A/0x004719C0). AV READ with ECX/ESI =
    // "CSUM" (0x4D555343) — the per-piece geometry read of a DESTRUCTIBLE model runs off the end of
    // the replaced geometry into the container's CSUM trailer. Seen when a custom mesh is injected
    // into a destructible donor (SEGM/SWIT/STAT/CHDR/CEXE preserved) whose piece partitions no longer
    // match; fires at model instantiation (e.g. streaming a PMC building). Fix: use a non-destructible
    // donor or strip the destruction chunks. NOT a teardown artifact.
    KnownEip { eip: 0x00478E43, label: "mesh-geometry handler: destructible piece-geometry read off end (injected mesh in destructible donor; SEGM mismatch)", teardown: false },
    // 0x00858DB8: inside Mtrl_Parse (FUN_00858790 +0x628). The parser reads each material as a FIXED
    // record (104-byte preamble then a 128-byte record: u16 flags, u16 tex_count, tex_count u32 hashes,
    // props, trailing shader ref) and ends with a SHADER-POOL lookup `[*shader_pool[slot] + 8]`. AV
    // READ [null+8] = the pool entry is null. Root cause seen: a from-scratch MTRL record that is NOT
    // exactly 128 bytes → the parser over-reads into the next chunk → garbage shader hash → pool miss →
    // null. Fix: emit the full 128-byte material record (104-byte preamble + 128). Same site the DLC
    // mattias_v5 skin crashed on (MTRL layout). NOT teardown.
    KnownEip { eip: 0x00858DB8, label: "Mtrl_Parse (FUN_00858790+0x628) shader-pool lookup: MTRL record wrong size (must be 128B) -> parser over-reads -> garbage shader hash -> null pool entry", teardown: false },
    // 0x750BD9: texture BODY null-reader deref (the "null DXT1" crash). The streaming
    // upload loop at 0x750BA2 reads a texture's BODY chunk and dereferences the result at
    // 0x750BD9 (EDX="DXT1"=0x31545844) without a NULL check -> AV read target=0 when the
    // body is null/empty. Causes: a texture whose resident BODY is empty (pixels are in the
    // streaming tiers), or a base texture whose block was overridden by a patch WAD that
    // ships an empty-bodied replacement (e.g. booting `vz` with the DLC level-replacement
    // patch mounted). patch_anim_table.py guard #3 (@0x750B90) is the runtime NULL-guard.
    KnownEip { eip: 0x00750BD9, label: "texture BODY null-reader deref (null-DXT1): streaming upload derefs a null/empty texture body (patch override or streamed-empty body)", teardown: false },
    // 0x00855691: inside the draw-item loop of FUN_00855420 (the scene render driver, reached from
    // its only caller FUN_0085a960 -> return addr 0x0085A97C on the stack). Per draw item (0x58
    // bytes) it resolves the material's SHADER object out of the registry at DAT_00ff46f4:
    //   shader = *(void**)(DAT_00ff46f4 + *(u16*)(item+0x3c) * 4);
    //   perm   = *(i16*)(shader + 0x182) + light_class;   // <- AV READ [null+0x182]
    // A clean NULL (not a wild pointer) => the index is IN RANGE but that registry slot was never
    // filled. Cause: the model has MORE MTRL records than the donor originally shipped. The engine
    // sizes its per-model shader-registry entries from the donor's count, so an APPENDED material
    // (the 9th of an 8-material donor) never gets a slot. Fix: never grow the record count --
    // convert an unused/untextured record IN PLACE (inject_parts --replace-mtrl <dst>:<src>:<tex>).
    // A unique name hash on the appended record does NOT help (tried; same crash, same EIP).
    // Fires only when the model is actually DRAWN (load succeeds; the camera turning to it crashes).
    // Draw-time cousin of the parse-time 0x00858DB8. NOT teardown.
    KnownEip { eip: 0x00855691, label: "render draw-loop (FUN_00855420) shader-registry lookup: NULL shader slot -> model has MORE MTRL records than the donor (appended material gets no registry slot); convert a record in place instead of appending", teardown: false },
    // 0x0248C0E9 / 0x0248C15A: the dynamic Havok PHY2 trailing-wrapper RELOCATOR (`real_ptr = &body[0] +
    // stored_offset`). An authored wrapper whose pointer field holds a non-offset (pool bytes read as an
    // offset, a 0xFFFFFFFF sentinel relocated as base-1, or an internal node's second-child field the
    // walker mis-reads) makes the relocator compute base + garbage → AV here (e.g. ECX=4E15BFB0 from the
    // N-linked-chains wrapper, target A48E1608 from the pool-first wrapper). NOT teardown — it is an
    // authored-collision format fault; the fix is the merged 2N−1 BV-tree wrapper (phy2_build.rs) whose
    // full-tree walk gate (validate_multi_wrapper_chain) proves every relocated pointer lands in-bounds.
    KnownEip { eip: 0x0248C0E9, label: "Havok PHY2 wrapper relocator — authored-wrapper pointer fault (base + garbage offset); merged BV-tree wrapper is the fix", teardown: false },
    KnownEip { eip: 0x0248C15A, label: "Havok PHY2 wrapper relocator — authored-wrapper pointer fault (base + garbage offset); merged BV-tree wrapper is the fix", teardown: false },
    // 0x00868AEA / 0x00868611: retail Lua VM read sites reached when an external ASI hooks lua_pcall
    // (retail entry 0x0085DF50, LTCG-specialised: EAX=L, ECX=errfunc, EDI=nresults, [ebp+8]=nargs)
    // without preserving that exact register+stack contract; retail then dereferences a corrupted
    // `L`/`TValue` and AVs.
    KnownEip { eip: 0x00868AEA, label: "luaD_pcall (fn 0x00868AD0) reads L->0x60 — external lua_pcall hook clobbered EAX=L before the trampoline", teardown: false },
    KnownEip { eip: 0x00868611, label: "Lua VM state-walker (fn 0x00868610) checks TValue.tt at [eax+4] — external lua_pcall hook shifted the stack so retail read return-addr as nargs", teardown: false },
    // 0x005AE362: `_SYS._IMPORT` (fn 0x005AE2D0, Lua `import`) looks the module up by
    // {name hash, script type 0x42498680} (the pair is on the stack at the fault) and derefs the
    // result at +0x40 without a NULL check, so importing a module no mounted WAD has crashes here.
    // Seen 2026-10-18: lua_bridge OnLoad `import("ess")` (hash 0xE508E18C) with vz-patch.wad absent.
    KnownEip { eip: 0x005AE362, label: "_SYS._IMPORT (fn 0x005AE2D0) — import() of a module no mounted WAD has (NULL lookup result); name hash is on the stack before 0x42498680", teardown: false },
    // 0x005AE362 (v1.1) / 0x005AE372 (v1.0): `_SYS._IMPORT` reads `[resource+0x40]` with no NULL
    // check, so `import("x")` of a script no loaded WAD holds faults with AV READ 0x00000040.
    // Seen live 2026-10-19 when lua-bridge's `preimport = ess` ran against an overlay without `ess`.
    KnownEip { eip: 0x005AE372, label: "_SYS._IMPORT (v1.0) of a script no loaded WAD holds — import() of a missing module (NULL resource +0x40)", teardown: false },
    // 0x00859028: Mtrl_Parse (FUN_00858790) called by the foliage species reader FUN_004A0C40 on a
    // material whose u16 flags/texture-count pair was transposed by a u32 sweep of a console `foliage`
    // `tree` body. Seen 2026-11-02 booting dlc01 before `be_to_le::foliage` existed.
    KnownEip { eip: 0x00859028, label: "Mtrl_Parse (FUN_00858790) from the foliage species reader FUN_004A0C40 — a foliage material's u16 pair transposed (console tree body swapped as u32)", teardown: false },
    // 0x004AADBA: TerrainMeshRenderable::Render's draw loop (FUN_004AAAB0) reads a draw's vertex-shader
    // entry at +8 for draws [terrain_end, first_draw + draw_count) without a check; a draw-group INFO whose
    // pass-group u16s were transposed sends it past the group's records to a null entry.
    // Seen 2026-11-02 on dlc01's first rendered frame (docs/terrain_cell_format.md §4.4).
    KnownEip { eip: 0x004AADBA, label: "terrain draw loop (FUN_004AAAB0) — a draw-group INFO's pass-group u16s transposed, so it draws past the group's PRMT records (null shader entry +8)", teardown: false },
];

pub fn eip_label(eip: u32) -> Option<&'static str> {
    KNOWN_EIPS.iter().find(|k| k.eip == eip).map(|k| k.label)
}

/// True if this EIP is a known process-teardown / hard-close artifact (not a real crash).
pub fn is_teardown_eip(eip: u32) -> bool {
    KNOWN_EIPS.iter().any(|k| k.eip == eip && k.teardown)
}

/// Faction prefixes used by job/contract module names (for the progression section).
pub static FACTION_PREFIXES: &[&str] = &["Chi", "Oil", "Gur", "All", "Pir", "Pmc"];

/// Is `module` a faction job/contract module name, e.g. `OilJob004`, `PmcCon033`?
pub fn is_job_module(module: &str) -> bool {
    let tail_digits = |s: &str| -> bool {
        let d: String = s.chars().rev().take_while(|c| c.is_ascii_digit()).collect();
        !d.is_empty()
    };
    for f in FACTION_PREFIXES {
        if let Some(rest) = module.strip_prefix(f) {
            if (rest.starts_with("Job") || rest.starts_with("Con")) && tail_digits(rest) {
                return true;
            }
        }
    }
    module.starts_with("MrxTaskObjective")
}

#[cfg(test)]
mod tests {
    use super::{ENTERED_WORLD_IDX, LADDER, LADDER_VERSION, REACHED_WORLD_IDX};

    /// FNV-1a over the whole table: every idx, name and match substring.
    fn ladder_fingerprint() -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut eat = |bytes: &[u8]| {
            for b in bytes {
                h ^= *b as u64;
                h = h.wrapping_mul(0x1000_0000_01b3);
            }
        };
        for p in LADDER {
            // `as u64`, not `usize`: a usize-width hash would differ on a 32-bit target and
            // fail this test for a reason that has nothing to do with the ladder.
            eat(&(p.idx as u64).to_le_bytes());
            eat(p.name.as_bytes());
            for m in p.matches {
                eat(m.as_bytes());
            }
        }
        h
    }

    /// ★ The bump rule, enforced.
    ///
    /// `LADDER_VERSION` exists to tell a consumer which table produced a `phase_idx`, and a
    /// convention nobody can see is one the next edit forgets. This pins the table's shape to
    /// the version that describes it: any edit to `LADDER` changes the fingerprint and fails
    /// here until `LADDER_VERSION` and the expected values below are updated together.
    #[test]
    fn ladder_version_pins_the_table() {
        assert_eq!(
            (LADDER_VERSION, LADDER.len(), ladder_fingerprint()),
            (2, 21, 0xfe67_e58f_80ba_e2b5),
            "LADDER changed — bump LADDER_VERSION and update this pin together. \
             The version is what lets a consumer refuse to pool phase_idx/pct across ladders."
        );
    }

    /// The two exported ordinals must name real rungs, or a consumer resolving them gets nothing.
    #[test]
    fn the_named_ordinals_are_in_the_table() {
        assert!(LADDER.iter().any(|p| p.idx == REACHED_WORLD_IDX));
        assert!(LADDER.iter().any(|p| p.idx == ENTERED_WORLD_IDX));
        for (i, p) in LADDER.iter().enumerate() {
            assert_eq!(p.idx, i, "ladder indices must be contiguous from 0");
        }
    }
}
