# mercs2_script

The engine's Lua script host: the VM, the `import`/`inherit` module system, and the engine binding
tables (`Sys.*`, `Pg.*`, `Object.*`, …) that the game's Mercenaries Lua runs on top of.

## What it is

A library crate with three parts:

* **The VM.** `ScriptHost` runs the game's own **Lua 5.1.5** (`mercs2_luac`, vendored with Pandemic's
  float-`lua_Number` patches and built from source by the same `cc` toolchain wgpu uses, so no system
  Lua is required). Because it *is* 5.1.5, there is no compat prelude: `unpack`, `loadstring`,
  `table.getn`, `getfenv`/`setfenv` and friends are native. The host still installs the engine's own
  math extension `math.randi(n)` / `math.randi(a,b)` and aliases the engine's capitalized `Math`
  namespace onto it.
* **The module system** is the engine's script loader. A script resource (its INFO name, its DEPS
  — one name hash per literal `import`/`inherit` call — and its chunk) runs only when it is queued:
  `ScriptHost::queue_script` (the engine's boot scripts), a queued parent's DEPS, `Sys.RequiredAsset`
  of a `"script"`, or `dynamic_import`'s dispatcher. `ScriptHost::pump_scripts` is the script update:
  it steps the queue with `mercs2_formats::script_loader::ScriptQueue` (state 2 builds the env:
  `_MODULES[name]`, `_THIS`, `[1]`, `_MODULESMETATABLE`; 3 runs the body; 4 calls `Init(env)`), then
  the `dynamic_import` dispatcher. `import` only binds a module's env (nil before it is built) into the
  importer's own env (`rawset`), the dispatcher likewise into the requesting module's env, and
  `inherit` appends one to the env's inherit list `[2]`; neither runs anything. A module env's misses
  go to its inherit list, then to a raw read of the globals. `dynamic_remove` at no edge left clears
  the importer's keys that name the module. Resources come from the
  game's WADs (stored INFO and DEPS) or from `.lua` files under the configured roots (by **lowercased
  file stem**; DEPS derived from the compiled chunk). `ScriptHost::load_module` is the tools' way to
  have one module and its DEPS run; it returns the module's env and binds nothing (host code reaches a
  module as `_MODULES.<lowercase name>`).
* **References.** Given the archive block of every script (`ScriptHost::set_script_blocks`), the
  loader parses a block's scripts together: each DEPS entry holds one reference of the script it
  names. `dynamic_import` adds one (the importer's edge, from the env's `[1]`), the engine's requests
  one (`ScriptHost::add_script_ref`), and `dynamic_remove` releases one. At no reference left the
  module's `Deinit` runs and it returns to state 3 (a later reference queues it again and only its
  `Init` runs); when no script of its block holds a reference, the block's scripts are destroyed (env
  out of `_MODULES`, DEPS children released) and a later load runs the body in a fresh env.
* **The binding surface.** 39 engine namespaces — one `src/bindings/<ns>.rs` per `luaL_Reg` table —
  covering **1094 required cfuncs**. Each file declares `NAMESPACE`, `GLOBAL`, `TABLE_VA`, the full
  `REQUIRED` cfunc list (with per-name corpus call counts), and an `install()` that wires this build's
  bodies. `install_all` returns per-namespace `NsCoverage`, from which `coverage_json` writes the
  machine-readable `binding_coverage.json`. Current baseline (asserted by the `coverage_report` test):
  **1094 required / 1064 real / 30 stub / 0 missing**, i.e. 30 "stubs remaining".
* **The engine's own Lua.** Each row of retail's namespace registry can carry a Lua chunk the engine
  runs after registering the row's table; `BOOTSTRAP_GLUE` (`src/lib.rs`) holds them as the image
  does. They define the names the shipped scripts use bare: `StringToGuid`, `GetGuidByName`, the
  `Controller` button ids, the `Marker` table (aliases of `Gui._Marker*`), the `VO.PRIORITY_*` values.
* **No stand-ins unless asked for.** A global nothing defines reads nil, as in retail.
  `ScriptHost::enable_autostub` is the opt-in tracer that answers every unknown capitalised global with
  a logging stub table; the corpus tests and `mercs2_autoplay` use it, the game and the front end do not.
  It sits on the globals' metatable, which a module's read does not reach (raw read): only code running
  in the globals' env sees a stub.
  `mercs2_probe lua-globals` lists the capitalised globals the shipped level scripts read that nothing
  defines.

The crate is **asset-agnostic** — it knows nothing about Mercenaries. The bindings never call the
engine directly: the engine implements the `EngineHost` trait and hands it in via
`ScriptHost::register_engine`, so the dependency points *into* this crate — the same shape as the
original `Sys.*` C-binding table calling into the native engine. The game's `Mrx*` / mission / contract
modules are *game* Lua and arrive through the loader, not from here: from the game's WADs as shipped
bytecode (`ScriptHost::with_module_source`, which `mercs2_game` and the front end use) or from the
decompiled corpus as source (`ScriptHost::new`, which `mercs2_autoplay` and the corpus tests use).

## Where it comes from

* The **cfunc surface** (`REQUIRED`, per-namespace) is seeded from the live Surface-B binding trace
  `mods/lua_trace_asi/reference/binding_map.json`; the human index is
  [`docs/reverse_engineer/scripting_host_binding_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/scripting_host_binding_code_map.md) §3. Each namespace records the `luaL_Reg`
  table's VA in the unpacked image (e.g. `Pg` = `0x00b99328` — the trace corrected the doc's label).
  `corpus_calls` per name = call sites counted in the decompiled game Lua ([`corpus/mercs2-luacd/src`](corpus/mercs2-luacd/src)).
  The list is **never trimmed**: a name only leaves the "stubs remaining" tally by gaining a real body.
* There is no compat prelude: every 5.1 construct the corpus uses (`table.getn`, `unpack`,
  `getfenv`/`setfenv`, …) is native to the VM (the table on `PRELUDE` in `lib.rs`).
* `stub` bodies model the retail engine's deliberate no-ops (on retail every `Debug.*` routes to the
  `0x006D5640` return-0 stub) *and* mark bindings whose engine system isn't built yet; the burn-down is
  tracked in `docs/modernization/binding_burndown.md`.
* Realizes the charter's embedded-Lua goal (run migrated scripts validated by Surface B;
  `docs/modernization/00_charter.md`) and the engine/game split in
  `docs/modernization/pangea_engine_alignment.md`.

## Usage

```rust
use std::cell::RefCell;
use std::rc::Rc;
use mercs2_script::{EngineHost, ScriptHost};

/// Minimal host: only these ten `EngineHost` methods have no default body. The layer bindings
/// (`Pg.LoadLayer` & co.) and the runtime key counter run on the `GuidMap` that `guids` returns.
#[derive(Default)]
struct MyHost { guids: Rc<RefCell<mercs2_core::GuidMap>> }
impl EngineHost for MyHost {
    fn log(&mut self, _source: &str, msg: &str) { println!("[lua] {msg}"); }
    fn get_level_name(&self) -> String { "vz".into() }
    fn guid_by_name(&mut self, _name: &str) -> u64 { 0 }        // 0 → Lua nil
    fn guids(&self) -> Rc<RefCell<mercs2_core::GuidMap>> { self.guids.clone() }
    fn object_activation_state(&self, guid: u64) -> Option<u8> {
        self.guids.borrow().state(u32::try_from(guid).ok()?)
    }
    fn pg_spawn(&mut self, _t: &str, _p: [f32; 3], _yaw: f32, _hi: bool) -> u64 { 1 }
    fn object_set_name(&mut self, _guid: u64, _name: &str) {}
    fn object_set_position(&mut self, _guid: u64, _pos: [f32; 3]) {}
    fn object_set_yaw(&mut self, _guid: u64, _yaw: f32) {}
    fn teleport_hero(&mut self, _pos: [f32; 3]) {}
}

// Roots are the corpus dirs `import`/`inherit` resolve against (e.g. docs/mercs2-luacd/src).
// `ScriptHost::bare()` = no roots, bindings only.
let sh = ScriptHost::new(vec!["docs/mercs2-luacd/src".into()])?;
sh.register_engine(Rc::new(RefCell::new(MyHost::default())))?;

// The real MrxUtil.SpawnActor recipe against the real Pg.* / Object.* bindings.
let guid: i64 = sh.eval(r#"
    local uGuid = Pg.GetGuidByName("HqInterior")
    if not uGuid then uGuid = Pg.Spawn("PmcHqInterior", 0, 0, 0, 0, false, true) end
    Object.SetName(uGuid, "HqInterior")
    Object.SetPosition(uGuid, 3750, 450, -3840)
    return uGuid
"#)?;

// Advance the world-load state machine's Lua side.
sh.fire_state_change("WaitForStreaming", "enter")?;
# Ok::<(), mercs2_script::mercs2_luac::rt::Error>(())
```

Other public entry points: `ScriptHost::import_module(name)` (load + cache a corpus module),
`ScriptHost::exec(src, name)`, `ScriptHost::lua()` (the raw `mercs2_luac::rt::Lua`),
`ScriptHost::set_rng_seed(seed)` / `ScriptHost::game_time()` (the VM's RNG state and game clock — see
the determinism note below),
`ScriptHost::register_engine_reported(host)` (same as `register_engine` but returns
`Vec<NsCoverage>`), and `ScriptHost::enable_autostub(sink)` — a bring-up layer that installs a `_G`
metatable so a read of an as-yet-unwired **Capitalized** global resolves to a logged, indexable+callable
no-op stub instead of erroring; every stubbed name lands in `sink` (a reimpl-side Surface-B trace of what
the real scripts touch). Call it *after* `register_engine` so real bindings win.

Regenerate the reports:

```
cargo test -p mercs2_script coverage_report      # rewrites binding_coverage.json
cargo test -p mercs2_script --test game_hooks    # rewrites hook_coverage.json
```

`tests/binding_smoke.rs` asserts every one of the 1094 `Required` cfuncs resolves to a callable Lua
function after `register_engine`; `tests/game_hooks.rs` runs real corpus hook patterns against the
bindings backed by a `HarnessHost` (which uses `mercs2_ai` so the `Ai.*` hooks hit the real action ring).

## Modules

* `bindings` — the binding harness (`Required`, `Installed`, `NsBuilder`, `NsCoverage`, `install_all`,
  `totals`, `coverage_json`) plus one private module per engine namespace: `ai`, `airstrike`,
  `atmosphere`, `bloom`, `camera`, `camera_fx`, `debug`, `event`, `face`, `fade`, `fire`, `graphics`,
  `gui`, `hud`, `human`, `inventory`, `lti`, `math_ns` (`Math`), `movie`, `net`, `object`,
  `object_filter`, `object_state`, `pg`, `pg_world`, `player`, `report`, `socket`, `sound`,
  `string_ext` (`String`), `table_ext` (`Table`), `sys`, `sys_module` (`_SYS`), `timer`, `vehicle`,
  `vo`, `weapon`.

The crate root exports `ScriptHost`, `EngineHost`, `SharedHost`, and re-exports `install_all`,
`coverage_json`, `totals`, `NsCoverage`, `Totals`.

## Notes / gotchas

* **Single-threaded by design.** `SharedHost = Rc<RefCell<dyn EngineHost>>` — the VM and the engine live
  on the same thread (the render loop is `pollster::block_on` on main), so nothing here is `Send`.
* The VM is created with `mercs2_luac::rt::Lua::new()` (`luaL_openlibs`: the full 5.1 standard library,
  `debug`/`io`/`os` included, the set retail opened). This host runs **trusted** decompiled game Lua.
* **`Pg` and `Camera` each span two `luaL_Reg` tables** (`pg` `0x00b99328` + `pg_world` `0x00b99e28`;
  `camera` `0x00b9a530` + `camera_fx` `0x00b9a7d8`). They are separate coverage keys but install into the
  same Lua global — a later fill must **merge** into the existing table, not overwrite it. A `pg_world`
  install clobbering `Pg.GetGuidByName`/`Spawn` actually shipped once; `tests/binding_smoke.rs` exists to
  name that failure immediately.
* **`stub` is not "done"** — it means the engine system behind the binding isn't built yet (or the retail
  cfunc is genuinely stripped). The `coverage_report` test asserts exact `EXPECTED_REAL` /
  `EXPECTED_STUB` baselines, so landing bodies requires bumping them (they must move in opposite
  directions; `remaining` only ever goes down).
* A few installed Lua **global names** are best-effort labels pending a confirm-live read of the
  `luaL_register` registrar (`ObjectFilter`, `Report`, `Timer`, `Lti`, `Fade`, `Bloom`, `CameraFx`) — see
  `DEFERRED.md`. The `NAMESPACE` keys and `TABLE_VA`s are exact regardless.
* The ~18 Scaleform/GFx 2.0.48 ActionScript-2 method tables in the live trace are **out of scope** here:
  that is a separate VM the game Lua does not call directly. The harness scopes to the 35 engine
  namespaces the game Lua binds against.
* `Debug.Printf` is a deliberate bring-up divergence: retail routes it to the return-0 stub, but the
  `[lua]` log stream is load-bearing, so it gets a real body. The other five `Debug.*` are faithful
  no-ops.
* Bindings map a `0` GUID to Lua `nil`, so the game's `if not uGuid` control flow stays authentic.
* **Deterministic by construction: no binding reads the wall clock or the process RNG.** Every `Sys`
  time binding (`MainTime`, `RealTime`, `*TimeStamp*`, `TimeStampGetElapsed`, `Clock`, `Time`, `Date`)
  reads the VM's game clock (`bindings::ScriptClock`), which only `Event.__pump(dt)` advances — the same
  tick that counts `TimerRelative` down. `Math.randi`/`Math.randf` and the stdlib `math.random`/
  `math.randomseed` share one per-VM LCG state (`bindings::ScriptRng`, `set_rng_seed`), so two VMs in one
  process never share a sequence. The same ticks, calls and seed give the same script behaviour; the
  `mercs2_autoplay` determinism test holds the whole boot to byte-identical call traces.
