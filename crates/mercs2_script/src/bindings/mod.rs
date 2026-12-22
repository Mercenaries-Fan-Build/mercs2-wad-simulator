//! Per-namespace engine binding harness + coverage gate.
//!
//! # The nil-handle contract — hold this in every binding you write
//!
//! **A GUID/handle argument is [`crate::Guid`], never a bare `i64`, and a miss is a silent neutral
//! answer.**
//!
//! `Guid` is the Lua-boundary handle type: it goes out as **lightuserdata** (retail's type tag 2) and
//! comes back through a `FromLua` that absorbs `nil`, an absent argument and anything unrecognised
//! into [`crate::Guid::NONE`] — exactly what retail's reader does, and exactly as tolerant as the
//! `Option<i64>` this section used to prescribe. A handle **return** is a `Guid` too, so `0` pushes
//! `nil` rather than a truthy `0`. See [`crate::guid`] for the evidence and the pointer-width caveat.
//!
//! Retail's argument readers return `0` for anything they do not recognise rather than raising:
//! `FUN_0059FF50` accepts only the userdata type tags and yields 0 otherwise, and the miss path
//! `FUN_004B2A50` is literally `push nil; return 1`. Shipped scripts are written against exactly that.
//! They chain `Vehicle.GetRiders(Pg.GetGuidByName(sName))` and let a failed lookup fall through, or
//! branch on `if Player.X(u) then`. A binding typed `i64` turns that into a **Lua error**, which aborts
//! the caller's whole callback chain — and since those chains are how the game advances its state
//! machines, a single raised argument can stall the boot.
//!
//! This was not theoretical. ~160 bindings took a bare `i64` handle; converting them took the corpus
//! import sweep (`mercs2_engine/tests/corpus_replay.rs`) from 369/370 modules to **370/370**.
//! `lifestyle_oillif001_table.lua` is the canonical case: a world lookup misses, and everything
//! downstream of it has to tolerate the nil.
//!
//! One distinction the sweep had to respect: an argument that is a **constant**, not a handle, stays
//! `i64`. `Event.Create(kind, …)`'s event-kind is not a handle, so a nil there is a genuine script bug
//! and should raise. The same applies to ids, counts, indices and colour channels — and to two ids
//! that look like handles but are not: the **widget id** (`bindings::hud`) and the **event handle**
//! (`bindings::event`), each argued in place from the corpus.
//!
//! The engine's Lua binding surface is **1094 cfuncs across 39 engine namespaces** (seeded from the live
//! Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`; the human index is
//! [`docs/reverse_engineer/scripting_host_binding_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/scripting_host_binding_code_map.md) §3). Program rule: **no stubbed Lua
//! streams** — every one of those bindings the game's Lua calls eventually needs a real body. This
//! module makes that surface *modular* (one file per namespace, so each later system fills exactly one)
//! and *measurable* (a machine-readable coverage report so "N stubs remaining" is CI-checkable and
//! trends to zero).
//!
//! ## The convention every later system follows
//! Each `bindings/<ns>.rs` is self-contained and declares:
//! - `NAMESPACE: &str` — stable coverage key (unique per luaL_Reg table).
//! - `GLOBAL: &str` — the Lua global table it installs as (two tables may share a global, e.g. `Pg`).
//! - `TABLE_VA: u32` — the luaL_Reg table VA in the unpacked image (traceability to the oracle).
//! - `REQUIRED: &[Required]` — the full cfunc surface (name + corpus call count). **Seeded from the
//!   corpus; never trimmed.** A name leaves the "stubs remaining" tally only by gaining a real body.
//! - `fn install(&Lua, &SharedHost) -> LuaResult<Installed>` — wires this build's bindings.
//!
//! To fill a namespace: open its file, add `b.real("Name", lua.create_function(..)?)?` for each
//! binding you back with a real [`crate::EngineHost`] call (or `b.stub("Name", ..)` for a deliberate
//! faithful no-op — e.g. the retail `0x006D5640` return-0 dev bindings), then `b.install_global(GLOBAL)`.
//! Nothing else in the crate changes; the coverage harness picks up the delta automatically.
//!
//! ## Reading the coverage report
//! [`coverage_json`] serializes [`NsCoverage`] to `binding_coverage.json` (written + asserted by the
//! `coverage_report` test). Per namespace it reports `required / real / stub / missing` and, most
//! importantly, `called_missing` — required cfuncs the game Lua actually calls (`corpus_calls > 0`)
//! that still lack a real body. Those are the faithful blockers; the headline metric is
//! `totals.remaining` (required − real) trending to zero.

use mercs2_luac::rt::{Function, IntoLua, Lua, Result as LuaResult, Table};

use crate::SharedHost;

// One module per engine namespace (per luaL_Reg table). Alphabetical-ish by VA; see `install_all`.
pub(crate) mod ai;
mod airstrike;
mod atmosphere;
mod bloom;
mod camera;
mod camera_fx;
mod contrast;
pub(crate) mod context_action;
mod debug;
mod disguise;
mod faction_zone;
pub mod event;
mod animation;
mod fade;
mod fire;
mod graphics;
mod gui;
pub(crate) mod hud;
mod human;
mod inventory;
mod lti;
mod math_ns;
mod monochrome;
mod movie;
pub mod net;
mod object;
pub mod object_filter;
mod object_state;
mod pg;
mod pg_world;
pub(crate) mod player;
mod report;
mod socket;
pub(crate) mod sound;
mod string_ext;
mod table_ext;
mod sys;
mod sys_module;
mod timer;
mod vehicle;
pub(crate) mod vo;
mod weapon;

/// The original's shared body `33 C0 C3` (`xor eax,eax; ret`): a cfunc bound to it does nothing there.
pub(crate) const NO_OP_BODY: u32 = 0x006D_5640;

/// A recorded verb's `[unported] <cfunc> <verb>` line, said the first time no engine system acts on
/// the call; never for a cfunc whose original body is [`NO_OP_BODY`].
pub(crate) struct UnportedVerb {
    line: Option<String>,
    said: std::cell::Cell<bool>,
}

impl UnportedVerb {
    pub(crate) fn new(verb: &str, cfunc: u32) -> Self {
        let line = (cfunc != NO_OP_BODY).then(|| format!("[unported] 0x{cfunc:08X} {verb}: recorded, no engine system acts on it"));
        UnportedVerb { line, said: std::cell::Cell::new(false) }
    }

    pub(crate) fn note(&self, acted: bool) {
        if let (false, Some(line)) = (acted, &self.line) {
            if !self.said.replace(true) {
                println!("{line}");
            }
        }
    }
}

/// Back a list of cfuncs `(name, original cfunc)` as **recorded commands** on the host's generic
/// command log (`EngineHost::script_cmd`): each records `"Ns.Verb"` + its stringified args and returns
/// nothing. A verb the host does not act on says its [`UnportedVerb`] line.
pub(crate) fn record_all(
    b: &mut NsBuilder,
    lua: &Lua,
    host: &SharedHost,
    ns: &'static str,
    names: &[(&'static str, u32)],
) -> LuaResult<()> {
    for &(name, cfunc) in names {
        let h = host.clone();
        let verb: std::rc::Rc<str> = std::rc::Rc::from(format!("{ns}.{name}").as_str());
        let unported = UnportedVerb::new(&verb, cfunc);
        b.real(
            name,
            lua.create_function(move |_, args: mercs2_luac::rt::MultiValue| {
                let sa: Vec<String> = args.iter().map(stringify_arg).collect();
                let acted = h.borrow_mut().script_cmd(&verb, sa);
                unported.note(acted);
                Ok(())
            })?,
        )?;
    }
    Ok(())
}

/// Stringify a Lua argument for a recorded command log (string/number/bool/nil → text; other → "").
/// Unpack a callback's **context table** into positional arguments.
///
/// The corpus's engine-callback convention is `fCallback` plus a `tData` *table*, which the engine
/// invokes as `fCallback(unpack(tData))` — e.g.
/// `InterpolateWidget(…, _HandleAnimationComplete, {self}, …)` must arrive as
/// `_HandleAnimationComplete(self)`, and `oMovie:SetEndCallback(HideSlow, {oWidget})` as
/// `HideSlow(oWidget)`. Passing the table itself instead lands one level of indirection off and the
/// handler indexes a field that is not there (`MrxGuiBase:678: attempt to index a nil value (field
/// 'AnimationData')`).
///
/// A non-table context is passed through as a single argument, and `None`/`Nil` yields no arguments.
pub(crate) fn unpack_ctx(v: Option<mercs2_luac::rt::Value>) -> Vec<mercs2_luac::rt::Value> {
    match v {
        Some(mercs2_luac::rt::Value::Table(t)) => {
            t.sequence_values::<mercs2_luac::rt::Value>().collect::<mercs2_luac::rt::Result<Vec<_>>>().unwrap_or_default()
        }
        Some(mercs2_luac::rt::Value::Nil) | None => Vec::new(),
        Some(other) => vec![other],
    }
}

/// The exe's number reader for the presentation setters (`FUN_0059F780`, and `FUN_0059F820` for an
/// integer, which truncates): `N` consecutive numbers from the first argument, a number or a numeric
/// string, each read by `lua_isnumber`/`lua_tonumber`. `None` when one is missing or is no number.
pub(crate) fn number_args<const N: usize>(lua: &Lua, args: &mercs2_luac::rt::MultiValue) -> Option<[f32; N]> {
    use mercs2_luac::rt::FromLua;
    let mut out = [0.0f32; N];
    let mut it = args.iter();
    for slot in out.iter_mut() {
        *slot = f32::from_lua(it.next()?.clone(), lua).ok()?;
    }
    Some(out)
}

/// What those setters return: nothing after a good read, one `nil` (and no effect) after a bad one
/// (`0x005B2368..0x005B237A`, the same tail in every setter).
pub(crate) fn nil_unless(good: bool) -> mercs2_luac::rt::MultiValue {
    if good {
        mercs2_luac::rt::MultiValue::new()
    } else {
        mercs2_luac::rt::MultiValue::from_vec(vec![mercs2_luac::rt::Value::Nil])
    }
}

pub(crate) fn stringify_arg(v: &mercs2_luac::rt::Value) -> String {
    match v {
        mercs2_luac::rt::Value::String(s) => s.to_string_lossy().to_string(),
        mercs2_luac::rt::Value::Number(n) => n.to_string(),
        mercs2_luac::rt::Value::Boolean(b) => b.to_string(),
        // A GUID now arrives as lightuserdata (see [`crate::guid`]), not `Value::Integer`. Render
        // the handle it carries, so the recorded-command log keeps printing `Ns.Verb(268435456,…)`
        // instead of silently dropping every handle it used to show.
        mercs2_luac::rt::Value::LightUserData(ud) => crate::guid::stringify_light_userdata(*ud),
        _ => String::new(),
    }
}

/// One required cfunc in a namespace's surface. `corpus_calls` = references seen in the decompiled
/// game Lua; `> 0` means the game actively uses it (a faithful blocker until it has a real body).
///
/// **Counting convention** — stated explicitly because two independent audits have flagged these
/// numbers as "stale" when they were merely counted differently:
/// - Corpora: `docs/mercs2-luacd/**` **plus** `docs/mercs2-dlc-luacd/src/**`. **Skip
///   `mercs2-dlc-luacd/raw/`** — it is the same DLC scripts in a rawer decompile, so including it
///   double-counts every DLC row.
/// - `*.lua` only. Prose hits in the corpora's own `.md` write-ups do not count.
/// - Count **references, not just invocations**: a `if Ns.Fn then` capability guard counts, because
///   it still requires the name to be present on the table.
///
/// The number is a priority signal, not an assertion about execution — being off by one changes
/// nothing downstream, since every consumer only tests `> 0`.
#[derive(Clone, Copy)]
pub struct Required {
    pub name: &'static str,
    pub corpus_calls: u32,
}

/// What a namespace's [`install`](ai::install) actually wired this build: the names given a real
/// engine-backed body vs. a deliberate no-op/placeholder ("stub"). Names outside `REQUIRED` (boot
/// conveniences like `Debug.Print`) may be installed too but are not tracked here.
pub struct Installed {
    pub real: Vec<&'static str>,
    pub stub: Vec<&'static str>,
}

impl Installed {
    /// Nothing wired yet — the default for an unimplemented namespace.
    pub fn none() -> Self {
        Installed {
            real: Vec::new(),
            stub: Vec::new(),
        }
    }
}

/// The VM's view of the frame step's two tick counters (`0x4C1762..0x4C17A0`): `[0xDCBAD4]`, 3000 a second of
/// sim time, and `[0xDCBAE8]`, of frame time, each frame's fraction of a tick dropped. The engine drives them from
/// its frame clock ([`ScriptClock::drive`]); a VM nobody drives counts them itself on `Event.__pump(dt)`. Every
/// `Sys` time binding reads them. Shared per VM through app data; see [`script_clock`].
#[derive(Clone, Default)]
pub struct ScriptClock(std::rc::Rc<ClockTicks>);

#[derive(Default)]
pub struct ClockTicks {
    main: std::cell::Cell<u32>,
    real: std::cell::Cell<u32>,
    driven: std::cell::Cell<bool>,
}

/// `[0xF800AC]` (from `0xBEA9C4`): seconds a tick.
pub const SECONDS_PER_TICK: f32 = f32::from_bits(0x39AE_C33E);

impl ScriptClock {
    /// `[0xDCBAD4]`.
    pub fn main_ticks(&self) -> u32 {
        self.0.main.get()
    }

    /// `[0xDCBAE8]`.
    pub fn real_ticks(&self) -> u32 {
        self.0.real.get()
    }

    /// `Sys.MainTime` (`0x5E5700`): `[0xDCBAD4]` less its base `[0xDCBAE0]` (0 from the static initializer,
    /// `0xA781D5`), in seconds.
    pub fn now(&self) -> f64 {
        f64::from(self.main_ticks() as i32 as f32 * SECONDS_PER_TICK)
    }

    /// The engine's frame clock sets both counters; from now on the pump leaves them.
    pub fn drive(&self, main: u32, real: u32) {
        self.0.main.set(main);
        self.0.real.set(real);
        self.0.driven.set(true);
    }

    /// The pump's `dt` as the frame step adds it (`trunc(f32(trunc(dt · 3000)))`), to both counters, unless the
    /// engine drives them.
    pub(crate) fn advance(&self, dt: f32) {
        if self.0.driven.get() {
            return;
        }
        let ticks = (dt * 3000.0) as i32 as f32 as i32 as u32;
        self.0.main.set(self.0.main.get().wrapping_add(ticks));
        self.0.real.set(self.0.real.get().wrapping_add(ticks));
    }
}

/// A stamp (`Sys.MainTimeStamp` `0x5E5780`, `Sys.RealTimeStamp` `0x5E57B0`): retail's 8-byte userdata of a
/// counter's value and the counter it reads, held as the table `{ticks, counter}` (counter 0 main, 1 real) that
/// `Sys.TimeStampMark` sets in place. The VM layer models no full userdata; no shipped script asks a stamp's type.
#[derive(Clone, Copy, Debug)]
pub struct TimeStamp {
    pub ticks: u32,
    pub real: bool,
}

impl TimeStamp {
    pub fn into_table(self, lua: &Lua) -> LuaResult<Table> {
        let t = lua.create_table()?;
        t.raw_set(1, f64::from(self.ticks))?;
        t.raw_set(2, if self.real { 1.0 } else { 0.0 })?;
        Ok(t)
    }

    /// The stamp a value holds; anything else is none (`0x5E5830` answers nothing for it).
    pub fn of(value: &mercs2_luac::rt::Value) -> Option<(Table, TimeStamp)> {
        let mercs2_luac::rt::Value::Table(t) = value else { return None };
        let ticks: Option<f64> = t.raw_get(1).ok();
        let counter: Option<f64> = t.raw_get(2).ok();
        match (ticks, counter) {
            (Some(ticks), Some(counter)) if counter == 0.0 || counter == 1.0 => Some((t.clone(), TimeStamp { ticks: ticks as u32, real: counter == 1.0 })),
            _ => None,
        }
    }
}

/// This VM's [`ScriptClock`], created at zero on first use.
pub fn script_clock(lua: &Lua) -> ScriptClock {
    if let Some(c) = lua.app_data_ref::<ScriptClock>() {
        return (*c).clone();
    }
    let c = ScriptClock::default();
    lua.set_app_data(c.clone());
    c
}

/// The VM's one random-number state, behind `Math.randi`/`Math.randf` and the standard library's
/// `math.random`/`math.randomseed` alike, so no script draws from the process-wide C `rand()`.
/// Shared per VM through app data; see [`script_rng`].
#[derive(Clone)]
pub struct ScriptRng(pub(crate) std::rc::Rc<std::cell::RefCell<u64>>);

/// The state every VM starts from.
pub const DEFAULT_RNG_SEED: u64 = 0x2545F4914F6CDD1D;

impl ScriptRng {
    /// Restart the sequence from `seed`.
    pub fn reseed(&self, seed: u64) {
        *self.0.borrow_mut() = seed;
    }
}

/// This VM's [`ScriptRng`], created at [`DEFAULT_RNG_SEED`] on first use.
pub fn script_rng(lua: &Lua) -> ScriptRng {
    if let Some(r) = lua.app_data_ref::<ScriptRng>() {
        return (*r).clone();
    }
    let r = ScriptRng(std::rc::Rc::new(std::cell::RefCell::new(DEFAULT_RNG_SEED)));
    lua.set_app_data(r.clone());
    r
}

/// Accumulates real/stub bindings while building a namespace's Lua table, then installs it as a
/// global. This is the only surface a namespace file touches — it keeps the real/stub bookkeeping
/// honest (you cannot record a binding without also installing it).
pub struct NsBuilder<'a> {
    lua: &'a Lua,
    table: Table,
    real: Vec<&'static str>,
    stub: Vec<&'static str>,
}

impl<'a> NsBuilder<'a> {
    /// Start a fresh namespace table.
    pub fn new(lua: &'a Lua) -> LuaResult<Self> {
        Ok(NsBuilder {
            lua,
            table: lua.create_table()?,
            real: Vec::new(),
            stub: Vec::new(),
        })
    }

    /// Install `name` with a **real** (engine-backed) body and count it toward real coverage.
    pub fn real(&mut self, name: &'static str, f: Function) -> LuaResult<()> {
        self.table.set(name, f)?;
        self.real.push(name);
        Ok(())
    }

    /// Install `name` with a **stub** body (a deliberate no-op/placeholder — e.g. the retail
    /// `0x006D5640` return-0 dev bindings, or a boot placeholder). Counted as a remaining stub.
    pub fn stub(&mut self, name: &'static str, f: Function) -> LuaResult<()> {
        self.table.set(name, f)?;
        self.stub.push(name);
        Ok(())
    }

    /// Set a non-function member (e.g. `Event.ObjectHibernation` constants). Not coverage-tracked.
    pub fn value<V: IntoLua>(&mut self, name: &str, v: V) -> LuaResult<()> {
        self.table.set(name, v)
    }

    /// Install an extra convenience binding that is **not** part of `REQUIRED` (e.g. `Debug.Print`
    /// aliasing `Printf`). Installed but not coverage-tracked.
    pub fn extra(&mut self, name: &str, f: Function) -> LuaResult<()> {
        self.table.set(name, f)
    }

    /// Finish: install the table as the Lua global `global` and return the coverage delta.
    pub fn install_global(self, global: &str) -> LuaResult<Installed> {
        self.lua.globals().set(global, self.table)?;
        Ok(Installed {
            real: self.real,
            stub: self.stub,
        })
    }

    /// Install as a **child table** of an existing global — e.g. `Graphics.FuelTrail`.
    ///
    /// Retail builds these with marker rows inside the parent's `luaL_Reg` array
    /// (`{name, 0xFFFFFFFF}` opens, `{name, 0xFFFFFFFE}` closes), so Lua sees a nested table rather
    /// than a second global. `Human.Inventory` and the ten `Graphics.*` children are the real cases.
    /// The parent must already be installed; `install_all`'s order guarantees that for the pairs we
    /// wire.
    pub fn install_child(self, parent: &str, name: &str) -> LuaResult<Installed> {
        let globals = self.lua.globals();
        let parent_tbl: mercs2_luac::rt::Table = match globals.get(parent) {
            Ok(t) => t,
            Err(_) => {
                let t = self.lua.create_table()?;
                globals.set(parent, t.clone())?;
                t
            }
        };
        parent_tbl.set(name, self.table)?;
        Ok(Installed {
            real: self.real,
            stub: self.stub,
        })
    }
}

/// Per-namespace coverage record: the static `REQUIRED` surface joined with what [`install_all`]
/// wired this build.
pub struct NsCoverage {
    pub namespace: &'static str,
    pub global: &'static str,
    pub table_va: u32,
    pub required: &'static [Required],
    pub real: Vec<&'static str>,
    pub stub: Vec<&'static str>,
}

/// Static metadata for one engine namespace — [`NsCoverage`] without the run-time `real`/`stub`
/// tallies. Enumerable via [`NAMESPACES`] without a Lua VM or an [`crate::EngineHost`], so tooling
/// (EmmyLua stub generation, docs-site rendering) can walk the surface offline.
#[derive(Clone, Copy)]
pub struct NamespaceMeta {
    pub namespace: &'static str,
    pub global: &'static str,
    pub table_va: u32,
    pub required: &'static [Required],
}

/// Every engine namespace's static declaration, in the same order [`install_all`] wires them.
///
/// **Drift note:** this is a second listing of the 39 modules that [`install_all`]'s inner macro
/// walks. When a new namespace is added under [`bindings/`](self), it must be added to BOTH — the
/// `binding_coverage_matches_static_metadata` unit test below enforces that.
pub const NAMESPACES: &[NamespaceMeta] = &[
    NamespaceMeta {
        namespace: object_filter::NAMESPACE,
        global: object_filter::GLOBAL,
        table_va: object_filter::TABLE_VA,
        required: object_filter::REQUIRED,
    },
    NamespaceMeta {
        namespace: event::NAMESPACE,
        global: event::GLOBAL,
        table_va: event::TABLE_VA,
        required: event::REQUIRED,
    },
    NamespaceMeta {
        namespace: debug::NAMESPACE,
        global: debug::GLOBAL,
        table_va: debug::TABLE_VA,
        required: debug::REQUIRED,
    },
    NamespaceMeta {
        namespace: weapon::NAMESPACE,
        global: weapon::GLOBAL,
        table_va: weapon::TABLE_VA,
        required: weapon::REQUIRED,
    },
    NamespaceMeta {
        namespace: vo::NAMESPACE,
        global: vo::GLOBAL,
        table_va: vo::TABLE_VA,
        required: vo::REQUIRED,
    },
    NamespaceMeta {
        namespace: vehicle::NAMESPACE,
        global: vehicle::GLOBAL,
        table_va: vehicle::TABLE_VA,
        required: vehicle::REQUIRED,
    },
    NamespaceMeta {
        namespace: sys::NAMESPACE,
        global: sys::GLOBAL,
        table_va: sys::TABLE_VA,
        required: sys::REQUIRED,
    },
    NamespaceMeta {
        namespace: sound::NAMESPACE,
        global: sound::GLOBAL,
        table_va: sound::TABLE_VA,
        required: sound::REQUIRED,
    },
    NamespaceMeta {
        namespace: report::NAMESPACE,
        global: report::GLOBAL,
        table_va: report::TABLE_VA,
        required: report::REQUIRED,
    },
    NamespaceMeta {
        namespace: disguise::NAMESPACE,
        global: disguise::GLOBAL,
        table_va: disguise::TABLE_VA,
        required: disguise::REQUIRED,
    },
    NamespaceMeta {
        namespace: faction_zone::NAMESPACE,
        global: faction_zone::GLOBAL,
        table_va: faction_zone::TABLE_VA,
        required: faction_zone::REQUIRED,
    },
    NamespaceMeta {
        namespace: player::NAMESPACE,
        global: player::GLOBAL,
        table_va: player::TABLE_VA,
        required: player::REQUIRED,
    },
    NamespaceMeta {
        namespace: pg::NAMESPACE,
        global: pg::GLOBAL,
        table_va: pg::TABLE_VA,
        required: pg::REQUIRED,
    },
    NamespaceMeta {
        namespace: object_state::NAMESPACE,
        global: object_state::GLOBAL,
        table_va: object_state::TABLE_VA,
        required: object_state::REQUIRED,
    },
    NamespaceMeta {
        namespace: object::NAMESPACE,
        global: object::GLOBAL,
        table_va: object::TABLE_VA,
        required: object::REQUIRED,
    },
    NamespaceMeta {
        namespace: movie::NAMESPACE,
        global: movie::GLOBAL,
        table_va: movie::TABLE_VA,
        required: movie::REQUIRED,
    },
    NamespaceMeta {
        namespace: net::NAMESPACE,
        global: net::GLOBAL,
        table_va: net::TABLE_VA,
        required: net::REQUIRED,
    },
    NamespaceMeta {
        namespace: timer::NAMESPACE,
        global: timer::GLOBAL,
        table_va: timer::TABLE_VA,
        required: timer::REQUIRED,
    },
    NamespaceMeta {
        namespace: math_ns::NAMESPACE,
        global: math_ns::GLOBAL,
        table_va: math_ns::TABLE_VA,
        required: math_ns::REQUIRED,
    },
    NamespaceMeta {
        namespace: lti::NAMESPACE,
        global: lti::GLOBAL,
        table_va: lti::TABLE_VA,
        required: lti::REQUIRED,
    },
    NamespaceMeta {
        namespace: pg_world::NAMESPACE,
        global: pg_world::GLOBAL,
        table_va: pg_world::TABLE_VA,
        required: pg_world::REQUIRED,
    },
    NamespaceMeta {
        namespace: human::NAMESPACE,
        global: human::GLOBAL,
        table_va: human::TABLE_VA,
        required: human::REQUIRED,
    },
    NamespaceMeta {
        namespace: inventory::NAMESPACE,
        global: inventory::GLOBAL,
        table_va: inventory::TABLE_VA,
        required: inventory::REQUIRED,
    },
    NamespaceMeta {
        namespace: hud::NAMESPACE,
        global: hud::GLOBAL,
        table_va: hud::TABLE_VA,
        required: hud::REQUIRED,
    },
    NamespaceMeta {
        namespace: gui::NAMESPACE,
        global: gui::GLOBAL,
        table_va: gui::TABLE_VA,
        required: gui::REQUIRED,
    },
    NamespaceMeta {
        namespace: graphics::NAMESPACE,
        global: graphics::GLOBAL,
        table_va: graphics::TABLE_VA,
        required: graphics::REQUIRED,
    },
    NamespaceMeta {
        namespace: camera::NAMESPACE,
        global: camera::GLOBAL,
        table_va: camera::TABLE_VA,
        required: camera::REQUIRED,
    },
    NamespaceMeta {
        namespace: atmosphere::NAMESPACE,
        global: atmosphere::GLOBAL,
        table_va: atmosphere::TABLE_VA,
        required: atmosphere::REQUIRED,
    },
    NamespaceMeta {
        namespace: bloom::NAMESPACE,
        global: bloom::GLOBAL,
        table_va: bloom::TABLE_VA,
        required: bloom::REQUIRED,
    },
    NamespaceMeta {
        namespace: contrast::NAMESPACE,
        global: contrast::GLOBAL,
        table_va: contrast::TABLE_VA,
        required: contrast::REQUIRED,
    },
    NamespaceMeta {
        namespace: monochrome::NAMESPACE,
        global: monochrome::GLOBAL,
        table_va: monochrome::TABLE_VA,
        required: monochrome::REQUIRED,
    },
    NamespaceMeta {
        namespace: fade::NAMESPACE,
        global: fade::GLOBAL,
        table_va: fade::TABLE_VA,
        required: fade::REQUIRED,
    },
    NamespaceMeta {
        namespace: fire::NAMESPACE,
        global: fire::GLOBAL,
        table_va: fire::TABLE_VA,
        required: fire::REQUIRED,
    },
    NamespaceMeta {
        namespace: camera_fx::NAMESPACE,
        global: camera_fx::GLOBAL,
        table_va: camera_fx::TABLE_VA,
        required: camera_fx::REQUIRED,
    },
    NamespaceMeta {
        namespace: sys_module::NAMESPACE,
        global: sys_module::GLOBAL,
        table_va: sys_module::TABLE_VA,
        required: sys_module::REQUIRED,
    },
    NamespaceMeta {
        namespace: animation::NAMESPACE,
        global: animation::GLOBAL,
        table_va: animation::TABLE_VA,
        required: animation::REQUIRED,
    },
    NamespaceMeta {
        namespace: airstrike::NAMESPACE,
        global: airstrike::GLOBAL,
        table_va: airstrike::TABLE_VA,
        required: airstrike::REQUIRED,
    },
    NamespaceMeta {
        namespace: ai::NAMESPACE,
        global: ai::GLOBAL,
        table_va: ai::TABLE_VA,
        required: ai::REQUIRED,
    },
    NamespaceMeta {
        namespace: socket::NAMESPACE,
        global: socket::GLOBAL,
        table_va: socket::TABLE_VA,
        required: socket::REQUIRED,
    },
    NamespaceMeta {
        namespace: string_ext::NAMESPACE,
        global: string_ext::GLOBAL,
        table_va: string_ext::TABLE_VA,
        required: string_ext::REQUIRED,
    },
    NamespaceMeta {
        namespace: table_ext::NAMESPACE,
        global: table_ext::GLOBAL,
        table_va: table_ext::TABLE_VA,
        required: table_ext::REQUIRED,
    },
];

impl NsCoverage {
    pub fn required_count(&self) -> usize {
        self.required.len()
    }
    /// Required cfuncs given a real body.
    pub fn real_count(&self) -> usize {
        self.required
            .iter()
            .filter(|r| self.real.contains(&r.name))
            .count()
    }
    /// Required cfuncs given a stub (and not a real) body.
    pub fn stub_count(&self) -> usize {
        self.required
            .iter()
            .filter(|r| !self.real.contains(&r.name) && self.stub.contains(&r.name))
            .count()
    }
    /// Required cfuncs with no body at all yet.
    pub fn missing(&self) -> Vec<&'static str> {
        self.required
            .iter()
            .filter(|r| !self.real.contains(&r.name) && !self.stub.contains(&r.name))
            .map(|r| r.name)
            .collect()
    }
    /// Required cfuncs that still lack a **real** body (stub + missing) — the "stubs remaining" for
    /// this namespace.
    pub fn remaining(&self) -> usize {
        self.required_count() - self.real_count()
    }
    /// Required cfuncs the game Lua actually calls (`corpus_calls > 0`) that still lack a real body.
    /// These are the faithful blockers a system should knock out first.
    pub fn called_missing(&self) -> Vec<&'static str> {
        self.required
            .iter()
            .filter(|r| r.corpus_calls > 0 && !self.real.contains(&r.name))
            .map(|r| r.name)
            .collect()
    }
}

/// Install every engine namespace for `host` and return the per-namespace coverage. This is the one
/// entry point `ScriptHost::register_engine` calls; the boot slice's real bodies live in the
/// individual namespace files (`debug`, `sys`, `pg`, `object`, `ai`, `vehicle`, `event`).
pub fn install_all(lua: &Lua, host: &SharedHost) -> LuaResult<Vec<NsCoverage>> {
    let mut cov = Vec::new();
    macro_rules! ns {
        ($m:ident) => {{
            let inst = $m::install(lua, host)?;
            cov.push(NsCoverage {
                namespace: $m::NAMESPACE,
                global: $m::GLOBAL,
                table_va: $m::TABLE_VA,
                required: $m::REQUIRED,
                real: inst.real,
                stub: inst.stub,
            });
        }};
    }
    ns!(object_filter);
    ns!(event);
    ns!(debug);
    ns!(weapon);
    ns!(vo);
    ns!(vehicle);
    ns!(sys);
    ns!(sound);
    ns!(report);
    ns!(disguise);
    ns!(faction_zone);
    ns!(player);
    ns!(pg);
    ns!(object_state);
    ns!(object);
    ns!(movie);
    ns!(net);
    ns!(timer);
    ns!(math_ns);
    ns!(lti);
    ns!(pg_world);
    ns!(human);
    ns!(inventory);
    ns!(hud);
    ns!(gui);
    ns!(graphics);
    ns!(camera);
    ns!(atmosphere);
    ns!(bloom);
    ns!(contrast);
    ns!(monochrome);
    ns!(fade);
    ns!(fire);
    ns!(camera_fx);
    ns!(sys_module);
    ns!(animation);
    ns!(airstrike);
    ns!(ai);
    ns!(socket);
    ns!(string_ext);
    ns!(table_ext);
    mark_unported(lua)?;
    Ok(cov)
}

/// Commands the port accepts and does nothing with (what a call does is recorded and never read).
/// Each is written once, at its first call, as `[unported] <path>: …`. A command that gains a body
/// leaves this list in the commit that gives it one.
const UNPORTED_SILENT: &[(&str, u32)] = &[
    ("Object.SetTransformToObject", 0x5C_D1F0), ("Object.SetHibernationDistance", 0x5C_F4F0), ("Object.SetModelName", 0x5C_CD00),
    ("Object.CloseGate", 0x5D_19E0), ("Object.OpenGate", 0x5D_18E0), ("Object.PlayMaterialAnimation", 0x5D_1660),
    ("Object.StopMaterialAnimation", 0x5D_17F0), ("Object.ApplyImpulse", 0x5C_FEE0), ("Object.ApplyPointImpulse", 0x5D_0060),
    ("Object.AddToDisposer", 0x5D_2900), ("Object.PlayAnimation", 0x5D_0BD0), ("Object.AddQualityRef", 0x5D_1B00),
    ("Object.RemoveQualityRef", 0x5D_1C70), ("Object.StopAllAnimation", 0x5D_0FD0), ("Object.StopAnimationChannel", 0x5D_0EE0),
    ("Vehicle.EnableTurret", 0x5E_87A0), ("Vehicle.SetCanPlayerUse", 0x5E_7650), ("Vehicle.ClearControls", 0x5E_9C40),
    ("Debug.GetCallstack", 0x6D_5640), ("Graphics.Atmosphere.SetSky", 0x6D_5640), ("Graphics.Atmosphere.SetAmbientCube", 0x5B_1A80),
    ("Player.SetOutfit", 0x5D_F980), ("Sound.FadeCategoryDown", 0x5E_3910), ("Sound.FadeCategoryUp", 0x5E_3A20),
    ("Sound.StopAmbience", 0x5E_3170), ("Sound.SetVehicleEngineBoost", 0x5E_3770), ("Sound.SetSurvivalMode", 0x5E_36E0),
    ("Sound.SetTimerUpdateMusic", 0x5E_17A0), ("Sound.AddCueToMusicSourcePlaylist", 0x5E_23C0), ("Sound.AddMusicSourcePlaylist", 0x5E_2230),
    ("Sound.ClearMusicSourcePlaylist", 0x5E_22D0), ("Sound.ClearSourceMusicTransitions", 0x6D_5640), ("Sound.PitchCategoryActivate", 0x5E_3B80),
    ("Sound.PitchCategoryDeactivate", 0x5E_3C90), ("Sound.RegisterReadyCallback", 0x5E_3EE0), ("Sound.SetReverbPreset", 0x5E_34C0),
    ("Sound.SetSourceMusicTransition", 0x6D_5640), ("Sys.RequestAutosave", 0x5E_61F0),
    ("Sys.SetINIBriefing", 0x5E_55D0), ("Sys.ForceNextAutosave", 0x5E_6670), ("Disguise.Init", 0x5E_0B50),
    ("FactionZone.Init", 0x5E_0C80), ("Human.SetState", 0x5B_D760), ("Human.DoAction", 0x5B_D260),
    ("Human.PersistTransform", 0x5B_DA70), ("Human.Scrub", 0x5B_E730), ("Pg.Rumble", 0x5D_8240),
    ("Pg.AchievementAddCount", 0x5D_8410), ("Pg.EnableIntersection", 0x5D_7BD0),
    ("Pg.ClearCustomPursuit", 0x5D_9C10), ("Pg.ClearPursuitLock", 0x5D_8620),
    ("Pg.LockPursuit", 0x5D_84F0), ("Pg.SetCustomPursuit", 0x5D_9A30), ("Pg.SetPursuit", 0x5D_8690),
    ("Pg.SetPursuitLevelTimes", 0x5D_94A0), ("Pg.SetPursuitSeconds", 0x5D_87D0), ("Pg.ContractActivated", 0x5D_7DB0),
    ("Pg.ContractCancelled", 0x5D_7E40), ("Pg.ContractCompleted", 0x5D_7E40), ("Pg.SetBoundaryRadius", 0x5D_78B0),
    ("Pg.StartHeliWaveSpawner", 0x5D_A4D0), ("Pg.StopHeliWaveSpawner", 0x5D_A790),
    ("LTILibName.LTIPrecacheDone", 0x5C_37C0), ("LTILibName.LTIPrecacheSmokeDone", 0x5C_37D0), ("LTILibName.LTIProfileEnter", 0x5C_3780),
    ("LTILibName.LTIProfileExit", 0x5C_37A0), ("LTILibName.LTICamera", 0x5C_58B0), ("LTILibName.LTIChoseOnline", 0x5C_5800),
    ("LTILibName.LTIGetDateFormat", 0x5C_5840), ("LTILibName.LTIupdateSupportQuickSlot", 0x6D_5640), ("Gui.EnablePlayerMarkers", 0x5B_4B20),
    ("Gui.ShowLoadingHints", 0x5B_4C30), ("Gui.SetPickupMarkerSize", 0x5B_4A30),
    ("Gui.SetPickupMarkerVisibleDistance", 0x5B_4A90), ("Ai.SetLaneActive", 0x6D_5640), ("Ai.RemoveExclusionZone", 0x6D_5640),
    ("Ai.AddSubject", 0x5A_A750), ("Ai.LivingWorld", 0x5A_8380), ("Ai.RemoveSubject", 0x5A_A810),
    ("Ai.SetFeeling", 0x5A_ABE0), ("Animation.SetUseBriefingLOD", 0x5A_E0D0), ("Junk.InstallToHDD", 0x6D_5640),
    ("Junk.UseExistingInstall", 0x6D_5640), ("Junk.DrawPath", 0x6D_5640), ("VO.AddSequence", 0x5E_A3C0),
    ("VO.RemoveSequence", 0x5E_A470),
];

/// Commands that answer a constant (or an empty table) where the exe reads something. Written once at
/// the first call as `[unported] <path>: answers a constant`.
const UNPORTED_CONSTANT: &[(&str, u32)] = &[
    ("Vehicle.GetSeatByType", 0x5E_72D0), ("Vehicle.IsFlying", 0x5E_9090), ("Vehicle.GetSeatParams", 0x5E_7470),
    ("Vehicle.GetSeatToSeat", 0x5E_7840), ("Vehicle.IsHijackRemote", 0x5E_9250), ("Vehicle.IsSeatALadder", 0x5E_7ED0),
    ("Vehicle.IsSeatBlocked", 0x5E_7BA0), ("Object.GetPhysicsType", 0x5D_0760), ("Object.GetMass", 0x5C_F030),
    ("Object.GetCashValue", 0x5C_C360), ("Object.IsDisguised", 0x5C_EF20), ("Object.IsTemplate", 0x5C_BD20),
    ("Object.InsideBoundary", 0x5C_F790), ("Object.GetNodeHealth", 0x5C_C120),
    ("Object.OutsideBoundary", 0x5C_F880), ("Sys.StartWithResources", 0x5E_5FB0), ("Sys.IsConfirmOnCircle", 0x5E_6350),
    ("Sys.GetINIBriefing", 0x5E_55A0), ("Sys.AutoLoad", 0x5E_5490), ("Sys.IsDemoMode", 0x5E_5670),
    ("Sys.IsGermanSKU", 0x5E_63D0), ("Sys.SubtitlesEnabled", 0x5E_5FE0), ("Sys.GetLanguage", 0x5E_6420),
    ("Sys.GetPlatform", 0x5E_6390), ("Sys.GetForceNewGame", 0x5E_67E0),
    ("Sys.HaveActiveProfile", 0x5E_6590), ("Sys.RumbleEnabled", 0x5E_6010), ("Sys.YAxisInverted", 0x5E_60F0),
    ("Sys.NoHud", 0x5C_0340), ("Sys.PlayIntroMovies", 0x5E_5F80), ("Sys.GetVersion", 0x5E_6680),
    ("Sys.GetShellCode", 0x5E_6720), ("Sys.IsFinalConfig", 0x5E_65C0),
    ("Sys.GetCharacterTemplate", 0x5E_5190), ("Sys.LTIGetPrecacheBypass", 0x5E_4F70), ("Player.GetCamera", 0x5D_AFF0),
    ("Player.GetCameraXZHeading", 0x5D_AB50), ("_GuiInternal.GetWidgetHighlightId", 0x5B_6FB0), ("_GuiInternal.GetWidgetDownId", 0x5B_7010),
    ("_GuiInternal.GetImageClockElapsed", 0x5B_7AA0), ("_GuiInternal.GetWidgetViewport", 0x5B_6610), ("ObjectState.GetLinkGuid", 0x5D_2DE0),
    ("Pg.FastCollectHumans", 0x5D_4180), ("Pg.FastCollectBuildings", 0x5D_45A0),
    ("Pg.FastCollectGroundVehicles", 0x5D_4030), ("Pg.FastCollectFlying", 0x5D_3CA0), ("Pg.FastCollectHelicopters", 0x5D_3A60),
    ("Pg.FastCollectTanks", 0x5D_3DF0), ("Pg.GetAwakeObjects", 0x5D_46C0), ("Pg.GetPursuitState", 0x5D_8D40),
    ("Pg.AssetExists", 0x5D_53E0), ("Pg.AchievementIsGranted", 0x5D_8330),
    ("Pg.LoadingStaticLayers", 0x6D_5640), ("Pg.GetLoadingStaticLayers", 0x6D_5640),
    ("Pg.GetTetherDiameterStart", 0x5D_7A30), ("Pg.GetDistantSpawnPointOnPath", 0x5D_7EA0),
    ("Gui.GetReticlePosition", 0x5B_2E70), ("Gui.ControllerInUse", 0x5B_2FA0), ("Gui.IsXboxController", 0x5B_2F50),
    ("Gui.IsPdaOnSelect", 0x5B_2F10), ("Gui.FindGuiLocation", 0x5B_3010), ("Gui.GetLanguageName", 0x5B_4BC0),
    ("Ai.GetState", 0x5A_87C0), ("Ai.GetFeeling", 0x5A_AAF0),
    ("Ai.GetFactionGuid", 0x5A_B010), ("Net.AutoClient", 0x5C_6850), ("Net.AutoLobby", 0x5C_6850),
    ("Net.AutoServer", 0x5C_6890), ("Junk.IsInstallable", 0x5C_0340), ("Graphics.Atmosphere.IsInterpolating", 0x5B_1690),
];

/// The one place that ends the silence: each listed command keeps its body and writes one
/// `[unported] <Ns.Name>` line at its first call. A path whose table or function is not installed is
/// skipped (the list is the audit's, the install is this build's).
fn mark_unported(lua: &Lua) -> LuaResult<()> {
    use mercs2_luac::rt::{MultiValue, Value};
    for (list, what) in [
        (UNPORTED_SILENT, "accepted, nothing reads what it records"),
        (UNPORTED_CONSTANT, "answers a constant where the exe reads a value"),
    ] {
        for &(path, address) in list {
            let (ns_path, name) = match path.rsplit_once('.') {
                Some(p) => p,
                None => continue,
            };
            let mut table: Option<Table> = None;
            for part in ns_path.split('.') {
                let next: Value = match &table {
                    None => lua.globals().get(part)?,
                    Some(t) => t.get(part)?,
                };
                match next {
                    Value::Table(t) => table = Some(t),
                    _ => {
                        table = None;
                        break;
                    }
                }
            }
            let Some(table) = table else { continue };
            let Value::Function(orig) = table.get::<Value>(name)? else { continue };
            let said = std::cell::Cell::new(false);
            let wrapped = lua.create_function(move |_, args: MultiValue| {
                if !said.replace(true) {
                    println!("[unported] 0x{address:08X} {path}: {what}");
                }
                orig.call::<MultiValue>(args)
            })?;
            table.set(name, wrapped)?;
        }
    }
    Ok(())
}

/// Aggregate totals over a coverage set.
pub struct Totals {
    pub namespaces: usize,
    pub required: usize,
    pub real: usize,
    pub stub: usize,
    pub missing: usize,
    pub remaining: usize,
    pub called_missing: usize,
}

/// Compute headline totals.
pub fn totals(cov: &[NsCoverage]) -> Totals {
    let mut t = Totals {
        namespaces: cov.len(),
        required: 0,
        real: 0,
        stub: 0,
        missing: 0,
        remaining: 0,
        called_missing: 0,
    };
    for c in cov {
        t.required += c.required_count();
        t.real += c.real_count();
        t.stub += c.stub_count();
        t.missing += c.missing().len();
        t.remaining += c.remaining();
        t.called_missing += c.called_missing().len();
    }
    t
}

/// Serialize the coverage set to the machine-readable `binding_coverage.json` (hand-rolled — every
/// value is a JSON identifier/number so no escaping is needed; keeps the crate dependency-light).
pub fn coverage_json(cov: &[NsCoverage]) -> String {
    fn arr(names: &[&str]) -> String {
        let inner: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
        format!("[{}]", inner.join(", "))
    }
    let t = totals(cov);
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str("  \"schema\": \"mercs2_script.binding_coverage/1\",\n");
    out.push_str(
        "  \"note\": \"Lua binding harness. required=Surface-B cfunc surface; real=engine-backed body; stub=deliberate no-op; missing=no body. remaining=required-real (the stubs-remaining gate, trend to zero). Regenerate: cargo test -p mercs2_script coverage_report.\",\n",
    );
    out.push_str(&format!(
        "  \"totals\": {{ \"namespaces\": {}, \"required\": {}, \"real\": {}, \"stub\": {}, \"missing\": {}, \"remaining\": {}, \"called_missing\": {} }},\n",
        t.namespaces, t.required, t.real, t.stub, t.missing, t.remaining, t.called_missing
    ));
    out.push_str("  \"namespaces\": [\n");
    // Sort by table VA for stable, oracle-ordered output.
    let mut idx: Vec<usize> = (0..cov.len()).collect();
    idx.sort_by_key(|&i| cov[i].table_va);
    for (row, &i) in idx.iter().enumerate() {
        let c = &cov[i];
        let comma = if row + 1 < idx.len() { "," } else { "" };
        out.push_str(&format!(
            "    {{ \"namespace\": \"{}\", \"global\": \"{}\", \"table_va\": \"{:#010x}\", \"required\": {}, \"real\": {}, \"stub\": {}, \"missing\": {}, \"remaining\": {}, \"real_fns\": {}, \"stub_fns\": {}, \"called_missing\": {} }}{}\n",
            c.namespace,
            c.global,
            c.table_va,
            c.required_count(),
            c.real_count(),
            c.stub_count(),
            c.missing().len(),
            c.remaining(),
            arr(&c
                .required
                .iter()
                .filter(|r| c.real.contains(&r.name))
                .map(|r| r.name)
                .collect::<Vec<_>>()),
            arr(&c
                .required
                .iter()
                .filter(|r| !c.real.contains(&r.name) && c.stub.contains(&r.name))
                .map(|r| r.name)
                .collect::<Vec<_>>()),
            arr(&c.called_missing()),
            comma
        ));
    }
    out.push_str("  ]\n}\n");
    out
}

#[cfg(test)]
mod tests {
    use super::{UnportedVerb, NO_OP_BODY};

    #[test]
    fn a_recorded_verb_says_its_cfunc_once_unless_the_original_does_nothing() {
        let fanfare = UnportedVerb::new("Net.SendEvent_Fanfare", 0x005C8180);
        assert_eq!(
            fanfare.line.as_deref(),
            Some("[unported] 0x005C8180 Net.SendEvent_Fanfare: recorded, no engine system acts on it")
        );
        fanfare.note(true);
        assert!(!fanfare.said.get(), "a call the engine acted on says nothing");
        fanfare.note(false);
        assert!(fanfare.said.get());
        assert!(UnportedVerb::new("Ai.SetRoadSpawning", NO_OP_BODY).line.is_none());
    }
}
