//! `m2_physics.h`: the game's Havok sites a fix detours, resolved in the running image
//! (`mercs2_formats::group_filter_sites`) so the fix arms on every build the signatures match.

use crate::{rt_log, sites};
use core::cell::RefCell;
use core::ffi::{c_char, c_int, c_void};
use mercs2_formats::group_filter_sites::{native_stores, Body, CONSTRUCTED_BYTES};
use mercs2_formats::mod_runtime::LastError;
use std::ffi::CString;

/// `m2_group_filter_sites`: every address is the running image's.
#[repr(C)]
pub struct M2GroupFilterSites {
    /// Set by the caller to `sizeof(m2_group_filter_sites)`, at least [`FIRST_SIZE`]; the DLL fills the
    /// [`FIRST_SIZE`] bytes it knows.
    size: u32,
    /// 1 when the constructor's body runs in the SecuROM interpreter (a v1.0-code build); 0 when it is
    /// native (v1.1), and `ctor` and `slot` are 0.
    interpreted: u32,
    ctor: usize,
    slot: usize,
    body: usize,
    base_ctor: usize,
    vtables: [usize; 5],
}

/// The struct's size when it was introduced: the least a caller may ask for.
const FIRST_SIZE: usize = core::mem::size_of::<M2GroupFilterSites>();

thread_local! {
    static LAST_ERROR_SLOT: RefCell<Option<CString>> = const { RefCell::new(None) };
}
/// [`m2_physics_last_error`]'s message, one per thread.
static LAST_ERROR: LastError = LastError::new(&LAST_ERROR_SLOT);

fn fail(msg: String) {
    rt_log::line(&format!("ERROR {msg}"));
    LAST_ERROR.set(&msg);
}

fn group_filter_sites(out: *mut M2GroupFilterSites) -> Result<(), String> {
    if out.is_null() {
        return Err("out is NULL".into());
    }
    let size = unsafe { core::ptr::addr_of!((*out).size).read_unaligned() } as usize;
    if size < FIRST_SIZE {
        return Err(format!("out->size is {size}, less than the {FIRST_SIZE} bytes of m2_group_filter_sites"));
    }
    let s = sites::group_filter_wait()?;
    let (interpreted, ctor, slot, body) = match s.body {
        Body::Interpreted { body, ctor, slot } => (1, ctor, slot, body),
        Body::Native(body) => (0, 0, 0, body),
    };
    let filled = M2GroupFilterSites {
        size: size as u32,
        interpreted,
        ctor: ctor as usize,
        slot: slot as usize,
        body: body as usize,
        base_ctor: s.base_ctor as usize,
        vtables: s.vtables.map(|v| v as usize),
    };
    unsafe { core::ptr::copy_nonoverlapping((&filled as *const M2GroupFilterSites).cast::<u8>(), out.cast::<u8>(), FIRST_SIZE) };
    Ok(())
}

/// Fill `out` with the `hkpGroupFilter` constructor's sites, resolving them first (waiting up to 30 s for
/// SecuROM to decrypt the game's code). 1 on success; 0 with [`m2_physics_last_error`] set and `out`
/// untouched. Not from `DllMain`.
#[unsafe(no_mangle)]
pub extern "C" fn m2_physics_group_filter_sites(out: *mut M2GroupFilterSites) -> c_int {
    match group_filter_sites(out) {
        Ok(()) => 1,
        Err(e) => {
            fail(format!("m2_physics_group_filter_sites: {e}"));
            0
        }
    }
}

/// The constructor v1.1 has, for any build: `hkpCollisionFilter`'s constructor on `object`, then the
/// stores [`native_stores`] makes. Returns `object`; NULL with [`m2_physics_last_error`] set when `object`
/// is NULL or the sites have not resolved (call [`m2_physics_group_filter_sites`] first).
#[unsafe(no_mangle)]
pub extern "C" fn m2_physics_group_filter_construct(object: *mut c_void) -> *mut c_void {
    if object.is_null() {
        fail("m2_physics_group_filter_construct: object is NULL".into());
        return core::ptr::null_mut();
    }
    let Some(s) = sites::group_filter_resolved() else {
        fail("m2_physics_group_filter_construct: the sites have not resolved; call m2_physics_group_filter_sites first".into());
        return core::ptr::null_mut();
    };
    // hkpCollisionFilter's constructor: thiscall, writes the object only (`mov eax,ecx; mov word
    // [eax+6],1; ...`, the same bytes in every build the sites resolve in).
    let base: extern "thiscall" fn(*mut c_void) -> *mut c_void = unsafe { core::mem::transmute(s.base_ctor as usize) };
    base(object);
    let bytes = unsafe { core::slice::from_raw_parts_mut(object.cast::<u8>(), CONSTRUCTED_BYTES as usize) };
    native_stores(s, bytes);
    object
}

/// The message of the last failure a physics call recorded on the calling thread, or NULL. Valid until that
/// thread's next failure; another thread's failure never touches it.
#[unsafe(no_mangle)]
pub extern "C" fn m2_physics_last_error() -> *const c_char {
    LAST_ERROR.get()
}
