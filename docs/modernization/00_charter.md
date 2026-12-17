# Mercenaries 2 — Modernization Program Charter

**Status:** Founding charter (living document)
**Date:** 2026-06-30

## Vision

Rebuild Mercenaries 2 as a **native 64-bit, maintainable, faithful, faster** open engine that
consumes the **original game's data** (WAD/script/model assets), reimplementing systems one at a
time. The original 32-bit retail exe + our full decomp + the x32dbg live bridge become the
**reference oracle and specification** — not the shipping artifact.

This is a multi-year program. Each phase ships standalone value and is gated on provable parity
with the original.

## Governing principle

> **Implementation is free; behavior is gated.** Nothing is off the table — a modern renderer,
> different data structures, 64-bit everything — *as long as it passes its oracle gate*.
> The constraint is **provable equivalence of behavior**, not fidelity of implementation.

## Locked decisions

| # | Decision | Rationale |
|---|----------|-----------|
| D1 | **Reimplement-from-spec**, not auto-lift the binary | Static binary translators (McSema/remill, RetDec) produce a faster *opaque blob* — fails the maintainability goal, chokes on C++ vtables/exceptions/SSE and SecuROM-packed regions. |
| D2 | **Rust** engine, built on the existing `wad_simulator` workspace | Aligns with the standing "Rust not Python" tooling mandate; `wad_simulator` is already the asset layer. |
| D3 | Renderer = **`wgpu`** (DX12 / Vulkan / Metal) | Exceeds the "DX11" ask, portable, modern. |
| D4 | **No DXVK bridge.** Original exe kept purely as oracle | User chose engine-only; do not spend effort wrapping the 32-bit renderer. |
| D5 | **Lua 5.1.5**, the game's own VM flavour (float `lua_Number`, 32-bit `size_t`), vendored by `mercs2_luac` and hosted by `mercs2_script` | The shipped corpus runs as authored. 5.4 cannot run it: `resident/mrxtaskjob{destroy,verify}set.lua` use the implicit vararg `arg` table. `mlua` cannot host this VM: `mlua-sys` fixes `lua_Number` at `c_double` (`crates/mercs2_script/Cargo.toml`). One Lua in the workspace, because two builds export the same `lua_*` symbols. |
| D6 | Original exe + Ghidra decomp + x32dbg = **oracle/spec** | We have spent months writing this spec already (see Assets). |

## Money

The original currency is **signed int32** on the profile singleton `[0x01176054]`: cash @ `+0x2C`
(`SetCash` store `0x005DF4FE`, `AddCash` store `0x005DF585`), fuel @ `+0x30` (`SetFuel` `0x005DF651`,
`AddFuel` `0x005DF6C7`); the getters convert with `cvtsi2ss`. The 1-billion cap is a *Lua soft-clamp*
(`knBillion` in `MrxPmc.AddCashQty`, `mrxpmc.lua:46-57`), not a type limit. The engine keeps `i32`
(`mercs2_player::PlayerProfile::cash`). Lua numbers are 32-bit floats, so cash beyond 2²⁴ is not
integer-exact in a script, on retail and here.

## Head start — spec assets already on disk

- Full named Ghidra decomp + **engine load-path map** ([`docs/engine_load_path_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/engine_load_path_map.md), 64 named fns)
- **ECS component registry** — 220 native classes w/ schemas, defaults, hashes ([`docs/mercs2-ecs/`](../../crates/mercs2_workshop/data/mercs2-ecs/))
- **Entire base-game Lua**, decompiled + readable ([`docs/mercs2-luacd/`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/tree/main/docs/mercs2-luacd)); DLC Lua ([`docs/mercs2-dlc-luacd/`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/tree/main/docs/mercs2-dlc-luacd))
- **`wad_simulator`** — Rust WAD/asset parser (the new engine's asset crate)
- **`loadprobe`** + **x32dbg MCP bridge** — behavioral oracle, already in use
- **`pmc_bb.dll`** — already hooks the Lua log stream (extend it to a binding-call tracer; see harness)

## Regression harness (the foundation — built before/with the engine)

Everything reduces to **same inputs at a boundary → same outputs at that boundary.** Two oracle surfaces:

- **Surface A — asset → struct.** Pure/deterministic. Dump original's parsed structs via x32dbg at
  known load points; assert Rust reimpl is byte-identical. (Already practiced: converter-vs-retail.)
- **Surface B — script → engine bindings.** Capture the **ordered sequence of C-binding calls + args**
  the original scripts emit (extend `pmc_bb.dll` to a binding tracer → golden trace). Replay the same
  scenario on the engine's script host; assert trace-equivalence: the same scripts must emit the same
  engine calls.

Layered gates:
- **Render golden tests** — render-target/frame hashes + perceptual diff w/ tolerance (extends the
  `base_xbox→converter` golden method).
- **Behavioral milestone gates** — `loadprobe`-style scoring of world-load phases / entity spawns.
- **Record/replay determinism** — captured input timeline + identical RNG seed → assert same state
  trajectory (gold standard; requires identical RNG seeding from day one).

**Rule:** nothing ships in the new engine until it passes its oracle gate.

## Lua 5.1 constructs the corpus uses (`crates/mercs2_script/corpus`, base + DLC)

| Construct | Files |
|-----------|-------|
| `setfenv` / `loadstring` / `table.setn` / `math.mod` / `string.gfind` | 0 |
| `unpack(` | 40 |
| `table.getn` | 54 |
| `arg` (vararg table) | 4 |
| `getfenv` | 19 |

All are native to the 5.1.5 VM, so `mercs2_script` installs no compatibility prelude (the table on
`PRELUDE` in its `lib.rs`).

## Phased roadmap (each phase ships value; each gated on parity)

0. **Harness + skeleton** — stand up the oracle harness (binding tracer, struct-dump capture,
   render-golden scaffold) and the Rust engine shell (window + `wgpu` device + `wad_simulator` asset crate).
1. **First triangle from real data** — load one level's geometry+textures from original WADs, render
   in 64-bit. No gameplay. Validated by render-golden.
2. **Deterministic core, oracle-diffed** — reimplement the streaming/load path (we have the map +
   `loadprobe`), function-by-function vs x32dbg (Surface A).
3. **ECS + scripting** — Rust ECS matching the 220 component schemas; the game's Lua 5.1.5 VM; run the
   shipped scripts validated by binding-trace equivalence (Surface B).
4. **Gameplay → AI → physics → audio → net** — fold in systems; online stack already restored.

Throughout: original exe = oracle, decomp = spec, x32dbg = judge of "faithful."

## Open questions / TODO

- Physics: reimplement Havok-equivalent vs adopt a modern physics lib (parity-gate either way).
- Save format: new engine's save vs original `SaveSingleton` layout — migration/compat policy.
- Bink video (`binkw32`): replace with a modern codec path.
- Audio: DirectSound → modern mixer (we already ported wavebank/XMA tooling to Rust).
