//! The Lua host's code sites in the running game, resolved once per process from the mapped image
//! (`mercs2_formats::lua_sites`). SecuROM decrypts `.text` after the image is mapped, so a resolution that
//! finds nothing yet is retried until [`WAIT`] runs out.

use crate::rt_log;
use mercs2_formats::exe_image::{Image, parse_headers};
use mercs2_formats::lua_sites::{LuaSites, resolve};
use mercs2_formats::shader_sites::{self, ShaderSites};
use mercs2_formats::display_mode_sites::{self, DisplayModeSites};
use mercs2_formats::group_filter_sites::{self, Body, GroupFilterSites};
use mercs2_formats::tree_sites::{self, TreeSites};
use mercs2_formats::tree_step_sites::{self, TreeStepSites};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleA;

/// How long a caller that may wait does wait for the sites to resolve.
pub(crate) const WAIT: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_millis(50);
/// The headers fit in the first page of the image.
const HEADER_BYTES: usize = 0x1000;

static SITES: OnceLock<LuaSites> = OnceLock::new();
static DEBUG: OnceLock<Result<mercs2_formats::lua_sites::DebugSites, String>> = OnceLock::new();
static REFS: OnceLock<Result<mercs2_formats::lua_sites::RefSites, String>> = OnceLock::new();
static SHADERS: OnceLock<ShaderSites> = OnceLock::new();
static TREES: OnceLock<TreeSites> = OnceLock::new();
static TREE_STEP: OnceLock<TreeStepSites> = OnceLock::new();
static MODES: OnceLock<DisplayModeSites> = OnceLock::new();
static FILTERS: OnceLock<GroupFilterSites> = OnceLock::new();

pub(crate) fn mapped() -> Result<Image<'static>, String> {
    let base = unsafe { GetModuleHandleA(core::ptr::null()) } as *const u8;
    if base.is_null() {
        return Err("GetModuleHandleA(NULL) returned no module".into());
    }
    let header = unsafe { core::slice::from_raw_parts(base, HEADER_BYTES) };
    let (image_base, headers) = parse_headers(header).map_err(|e| format!("the game's headers: {e}"))?;
    Ok(unsafe { Image::from_mapped(base, image_base, headers) })
}

fn resolve_mapped() -> Result<LuaSites, String> {
    resolve(&mapped()?).map_err(|e| e.to_string())
}

/// The shader registry's sites, resolving them now when that has not been done; never waits (the add
/// functions run in a mod's `DllMain`).
pub(crate) fn shaders_now() -> Result<&'static ShaderSites, String> {
    if let Some(s) = SHADERS.get() {
        return Ok(s);
    }
    let s = shader_sites::resolve(&mapped()?).map_err(|e| e.to_string())?;
    let s = SHADERS.get_or_init(|| s);
    rt_log::line(&format!(
        "shader sites: RegisterAll {:#x}, Register {:#x}, base ctors {:#x} / {:#x}, pool {:#x}, ShaderLevel {:#x}, 45 family vtables",
        s.register_all, s.register, s.ps_base_ctor, s.vs_base_ctor, s.ps_count, s.shader_level
    ));
    Ok(s)
}

fn publish(s: LuaSites) -> &'static LuaSites {
    let s = SITES.get_or_init(|| s);
    for site in mercs2_formats::lua_sites::Site::ALL {
        rt_log::line(&format!("site {} -> {:#x}", site.name(), s.va(site)));
    }
    rt_log::line(&format!("script host at {:#x}", s.host()));
    s
}

/// The debugger's sites, resolved once (after the Lua sites, so `.text` is decrypted).
pub(crate) fn debug() -> Result<mercs2_formats::lua_sites::DebugSites, String> {
    DEBUG
        .get_or_init(|| {
            let d = mapped().and_then(|img| mercs2_formats::lua_sites::resolve_debug(&img))?;
            rt_log::line(&format!("debug sites: luaU_undump {:#x}, luaD_poscall {:#x}", d.undump, d.poscall));
            Ok(d)
        })
        .clone()
}

/// Resolve the function-reference sites, once, after the Lua sites resolved (so `.text` is decrypted):
/// `m2_lua_install` calls it on the mod's thread, so the scan never runs on the game thread. A failure is
/// kept, and every ref call returns it.
pub(crate) fn resolve_refs() -> Result<mercs2_formats::lua_sites::RefSites, String> {
    if SITES.get().is_none() {
        return Err("the game's Lua sites are not resolved yet".into());
    }
    REFS.get_or_init(|| {
        let r = mapped().and_then(|img| mercs2_formats::lua_sites::resolve_refs(&img))?;
        rt_log::line(&format!(
            "ref sites: luaL_ref {:#x}, luaL_unref {:#x}, lua_rawgeti {:#x}, lua_pcall {:#x}",
            r.lual_ref, r.lual_unref, r.lua_rawgeti, r.lua_pcall
        ));
        Ok(r)
    })
    .clone()
}

/// The function-reference sites [`resolve_refs`] resolved; never scans.
pub(crate) fn refs() -> Result<mercs2_formats::lua_sites::RefSites, String> {
    match REFS.get() {
        Some(r) => r.clone(),
        None => Err("the function-reference sites are resolved by m2_lua_install, which has not completed".into()),
    }
}

/// The sites, resolving them now when that has not been done; `Err` names what did not resolve.
pub(crate) fn now() -> Result<&'static LuaSites, String> {
    if let Some(s) = SITES.get() {
        return Ok(s);
    }
    resolve_mapped().map(publish)
}

/// The billboard-tree render sites (`mercs2_formats::tree_sites`), retrying until they resolve or [`WAIT`]
/// runs out. Never call it under the loader lock.
pub(crate) fn trees_wait() -> Result<&'static TreeSites, String> {
    if let Some(t) = TREES.get() {
        return Ok(t);
    }
    let deadline = Instant::now() + WAIT;
    loop {
        match mapped().and_then(|img| tree_sites::resolve(&img).map_err(|e| e.to_string())) {
            Ok(t) => {
                let t = TREES.get_or_init(|| t);
                rt_log::line(&format!(
                    "tree sites: Z-prepass loop {:#x}, shadow loop {:#x}, identity {:#x}, copy {:#x}, matrix index {:#x}, draw record {:#x}, batches {:#x}, counter {:#x}, parity {:#x}, table {:#x} x {:#x}",
                    t.zpass_loop, t.shadow_loop, t.identity, t.matrix_copy, t.matrix_index, t.draw_record, t.batches, t.matrices, t.parity, t.matrix_table, t.matrix_cap
                ));
                return Ok(t);
            }
            Err(e) if Instant::now() >= deadline => {
                return Err(format!("the game's tree sites did not resolve within {}s: {e}", WAIT.as_secs()));
            }
            Err(_) => std::thread::sleep(RETRY),
        }
    }
}

/// The per-frame tree step's sites (`mercs2_formats::tree_step_sites`), retrying until they resolve or
/// [`WAIT`] runs out. Never call it under the loader lock.
pub(crate) fn tree_step_wait() -> Result<&'static TreeStepSites, String> {
    if let Some(t) = TREE_STEP.get() {
        return Ok(t);
    }
    let deadline = Instant::now() + WAIT;
    loop {
        match mapped().and_then(|img| tree_step_sites::resolve(&img).map_err(|e| e.to_string())) {
            Ok(t) => {
                let t = TREE_STEP.get_or_init(|| t);
                rt_log::line(&format!("tree step sites: step {:#x}, cursor {:#x}, batches {:#x}", t.step, t.cursor, t.batches));
                return Ok(t);
            }
            Err(e) if Instant::now() >= deadline => {
                return Err(format!("the game's tree step sites did not resolve within {}s: {e}", WAIT.as_secs()));
            }
            Err(_) => std::thread::sleep(RETRY),
        }
    }
}

/// The display-mode sites (`mercs2_formats::display_mode_sites`), retrying until they resolve or [`WAIT`]
/// runs out. Never call it under the loader lock.
pub(crate) fn modes_wait() -> Result<&'static DisplayModeSites, String> {
    if let Some(m) = MODES.get() {
        return Ok(m);
    }
    let deadline = Instant::now() + WAIT;
    loop {
        match mapped().and_then(|img| display_mode_sites::resolve(&img).map_err(|e| e.to_string())) {
            Ok(m) => {
                let m = MODES.get_or_init(|| m);
                rt_log::line(&format!(
                    "display-mode sites: refresh test {:#x}, skip {:#x}, keep {:#x}, index {:?}, search {:#x}, first search {:#x}, fallback {:#x}, SetMode {:#x}, pending state {:#x}, settings {:#x}/{:#x}/{:#x}/{:#x}, list +{:#x}, count +{:#x}, adapter +{:#x}",
                    m.refresh_cmp, m.skip, m.keep, m.index, m.find_mode, m.first_search_call, m.fallback_call, m.set_mode, m.pending_state,
                    m.settings.width, m.settings.height, m.settings.bpp_index, m.settings.refresh, m.list_offset, m.count_offset, m.adapter_offset
                ));
                return Ok(m);
            }
            Err(e) if Instant::now() >= deadline => {
                return Err(format!("the game's display-mode sites did not resolve within {}s: {e}", WAIT.as_secs()));
            }
            Err(_) => std::thread::sleep(RETRY),
        }
    }
}

/// The display-mode sites if they have resolved; never waits.
pub(crate) fn modes_resolved() -> Option<&'static DisplayModeSites> {
    MODES.get()
}

/// The `hkpGroupFilter` constructor's sites (`mercs2_formats::group_filter_sites`), retrying until they
/// resolve or [`WAIT`] runs out. Never call it under the loader lock.
pub(crate) fn group_filter_wait() -> Result<&'static GroupFilterSites, String> {
    if let Some(s) = FILTERS.get() {
        return Ok(s);
    }
    let deadline = Instant::now() + WAIT;
    loop {
        match mapped().and_then(|img| group_filter_sites::resolve(&img).map_err(|e| e.to_string())) {
            Ok(s) => {
                let s = FILTERS.get_or_init(|| s);
                let body = match s.body {
                    Body::Interpreted { body, ctor, slot } => format!("interpreted body {body:#x}, thunk {ctor:#x}, slot {slot:#x}"),
                    Body::Native(body) => format!("native body {body:#x}"),
                };
                rt_log::line(&format!(
                    "group-filter sites: {body}, base constructor {:#x}, vtables {:#x?}, loaded-init {:#x}",
                    s.base_ctor, s.vtables, s.loaded_init
                ));
                return Ok(s);
            }
            Err(e) if Instant::now() >= deadline => {
                return Err(format!("the game's group-filter sites did not resolve within {}s: {e}", WAIT.as_secs()));
            }
            Err(_) => std::thread::sleep(RETRY),
        }
    }
}

/// The group-filter sites if they have resolved; never waits.
pub(crate) fn group_filter_resolved() -> Option<&'static GroupFilterSites> {
    FILTERS.get()
}

/// The sites, retrying until they resolve or [`WAIT`] runs out. Never call it under the loader lock.
pub(crate) fn wait() -> Result<&'static LuaSites, String> {
    let deadline = Instant::now() + WAIT;
    loop {
        match now() {
            Ok(s) => return Ok(s),
            Err(e) if Instant::now() >= deadline => {
                return Err(format!("the game's Lua sites did not resolve within {}s: {e}", WAIT.as_secs()));
            }
            Err(_) => std::thread::sleep(RETRY),
        }
    }
}
