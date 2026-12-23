//! `Pg.LoadAsset` / `Pg.UnloadAsset` (`0x5D54C0` / `0x5D5500`, one body `0x5D50C0` with op 0 / 1).
//!
//! `Pg.LoadAsset(sName, sType [, fCallback [, tArgs]])` holds the asset at priority 3 (`0x873F20`);
//! `Pg.UnloadAsset` drops that hold (`0x873F80`). With a function as the third argument the request
//! also enters the callback table (`0x5A2550`), which the script update polls (`0x5A28F0`): a
//! completed request's slot is freed and then its callback runs with the elements of `tArgs`, then
//! `sName`, `sType` and a success boolean. No callback runs inside the request that registers it. A
//! request whose name and type match a waiting request of the other op cancels it: the old callback
//! runs inside this request with `false`.
//!
//! [`install`] puts the two verbs over the bindings `Pg` already has (which still hand the call to the
//! sound, music and face tables), and [`pump`] is the poll.

use std::cell::RefCell;
use std::rc::Rc;

use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_script::mercs2_luac::rt::{Function, IntoLua, Lua, MultiValue, Result as LuaResult, Table, Value, Variadic};

use crate::registry::ASSET_PRIORITIES;

/// The priority a script's request holds its asset at (`0x246CD00`..`0x246CD71` and `0x5A2802`).
pub const SCRIPT_ASSET_PRIORITY: usize = 3;

/// The op byte of a table record (`+0x20`) the two verbs write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetOp {
    Load = 0,
    Unload = 1,
}

/// What the poll reads off an asset's record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AssetState {
    /// `+0x14`: 2 and 4 loaded, 3 failed.
    pub state: u16,
    /// `+0x0C`..`+0x12`: the holds by priority.
    pub holds: [u16; ASSET_PRIORITIES],
    /// `+0x16 & 7`.
    pub busy: bool,
}

/// Whether a waiting request has completed, and with which success (`0x5A28F0`). `None`: it waits.
/// `asset` is `None` when no record of the asset is left, which only an unload can see.
///
/// A load (`0x5A2A9B`) completes at state 2, 3 or 4 and succeeds unless the state is 3. An unload
/// (`0x5A2ACA`) succeeds when no hold is left; it waits only while no hold is left and the record is
/// busy.
pub fn completion(op: AssetOp, asset: Option<AssetState>) -> Option<bool> {
    match op {
        AssetOp::Load => asset.filter(|a| matches!(a.state, 2..=4)).map(|a| a.state != 3),
        AssetOp::Unload => match asset {
            None => Some(true),
            Some(a) => {
                let released = a.holds.iter().all(|&n| n == 0);
                (!(released && a.busy)).then_some(released)
            }
        },
    }
}

/// One record of the callback table (`0x28` bytes in retail).
#[derive(Clone, Debug)]
pub struct AssetRecord<C> {
    /// `+0x04`.
    pub name_hash: u32,
    /// `+0x08`.
    pub type_hash: u32,
    /// `+0x20`.
    pub op: AssetOp,
    /// `+0x0C`..`+0x1C`: the references to the name, the type, the function and its argument table.
    pub callback: C,
}

/// Where a registering request is in its walk over the table ([`AssetRequests::cancel_next`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct Scan {
    next: usize,
    chosen: Option<usize>,
}

/// The callback table (`+0xC28` count, `+0xC2C` records of the script manager `[0x1175F30]`).
#[derive(Debug)]
pub struct AssetRequests<C> {
    slots: Vec<Option<AssetRecord<C>>>,
}

impl<C> Default for AssetRequests<C> {
    fn default() -> Self {
        AssetRequests { slots: Vec::new() }
    }
}

impl<C> AssetRequests<C> {
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// The record of slot `index`, `None` for a free slot.
    pub fn record(&self, index: usize) -> Option<&AssetRecord<C>> {
        self.slots.get(index)?.as_ref()
    }

    /// The walk of a registering request (`0x5A25BC`..`0x5A2703`), up to the next waiting request of the
    /// same name and type and the other op: that record is taken out and handed back, for its callback to
    /// run with `false` before the walk goes on. `None` when the walk is over. The walk keeps the first
    /// free slot, and a cancelled record's slot over it.
    pub fn cancel_next(&mut self, scan: &mut Scan, name_hash: u32, type_hash: u32, op: AssetOp) -> Option<AssetRecord<C>> {
        while scan.next < self.slots.len() {
            let i = scan.next;
            scan.next += 1;
            match &self.slots[i] {
                None => {
                    scan.chosen.get_or_insert(i);
                }
                Some(r) if r.name_hash == name_hash && r.type_hash == type_hash && r.op != op => {
                    scan.chosen = Some(i);
                    return self.slots[i].take();
                }
                Some(_) => {}
            }
        }
        None
    }

    /// Write the request the walk was for into the slot it kept, else into a new one (`0x5A271B`,
    /// `0x5A288B`). `None` is an unload of an asset with no record: the kept slot stays free.
    pub fn store(&mut self, scan: Scan, record: Option<AssetRecord<C>>) {
        match scan.chosen {
            Some(i) => self.slots[i] = record,
            None => self.slots.push(record),
        }
    }

    /// The first completed request at or after slot `from`: its slot, the record taken out of it, and the
    /// success. `asset` reads the record of a waiting request's asset. The caller runs the callback and
    /// asks again from the next slot, so a request the callback makes into a later slot completes in the
    /// same poll (`0x5A2A71`..`0x5A2A8B` reads the count and the array again each time).
    pub fn take_ready(&mut self, from: usize, mut asset: impl FnMut(&AssetRecord<C>) -> Option<AssetState>) -> Option<(usize, AssetRecord<C>, bool)> {
        for i in from..self.slots.len() {
            let Some(r) = &self.slots[i] else { continue };
            if let Some(success) = completion(r.op, asset(r)) {
                return self.slots[i].take().map(|r| (i, r, success));
            }
        }
        None
    }
}

/// The asset holds the two verbs work on.
pub trait AssetHolds {
    /// One more hold; `Ok(false)` when no open archive carries the asset.
    fn request(&mut self, type_hash: u32, name_hash: u32, priority: usize) -> Result<bool, String>;
    fn release(&mut self, type_hash: u32, name_hash: u32, priority: usize) -> Result<(), String>;
    fn held(&self, type_hash: u32, name_hash: u32) -> [u32; ASSET_PRIORITIES];
    /// Whether the asset is resident, held or not.
    fn resident(&self, type_hash: u32, name_hash: u32) -> bool;
}

impl AssetHolds for crate::asset::AssetSource {
    fn request(&mut self, type_hash: u32, name_hash: u32, priority: usize) -> Result<bool, String> {
        self.request_asset(type_hash, name_hash, priority)
    }
    fn release(&mut self, type_hash: u32, name_hash: u32, priority: usize) -> Result<(), String> {
        self.release_asset(type_hash, name_hash, priority)
    }
    fn held(&self, type_hash: u32, name_hash: u32) -> [u32; ASSET_PRIORITIES] {
        self.held_asset(type_hash, name_hash)
    }
    fn resident(&self, type_hash: u32, name_hash: u32) -> bool {
        self.asset_resident(type_hash, name_hash)
    }
}

struct LuaCallback {
    function: Function,
    args: Option<Table>,
    name: Value,
    type_name: Value,
    /// The state the request left the asset in: a load's record is at 2, or at 3 when no archive has it.
    state: u16,
}

fn call(lua: &Lua, cb: LuaCallback, success: bool) -> LuaResult<()> {
    let mut args: Vec<Value> = Vec::new();
    if let Some(t) = cb.args {
        // `0x246EB60` unpacks the table with `lua_next`.
        for pair in t.pairs::<Value, Value>() {
            args.push(pair?.1);
        }
    }
    args.push(cb.name);
    args.push(cb.type_name);
    args.push(success.into_lua(lua)?);
    mercs2_script::attribution::call_handler(&cb.function, Variadic::from_iter(args), "Pg.LoadAsset callback");
    Ok(())
}

type Store = Rc<RefCell<AssetRequests<LuaCallback>>>;

/// The verb's work after the binding it replaces has run: the hold, and the callback record.
fn request<H: AssetHolds>(lua: &Lua, store: &Store, holds: &RefCell<H>, op: AssetOp, args: &[Value]) -> LuaResult<Value> {
    let text = |v: Option<&Value>| match v {
        Some(Value::String(s)) => Some(s.to_string_lossy()),
        _ => None,
    };
    let (Some(name), Some(type_name)) = (text(args.first()), text(args.get(1))) else {
        println!("[unported] 0x005D50C0 Pg asset request without a name and a type string");
        return Ok(Value::Nil);
    };
    let (name_hash, type_hash) = (pandemic_hash_m2(&name), pandemic_hash_m2(&type_name));
    let busy = |e| mercs2_script::mercs2_luac::rt::Error::RuntimeError(format!("Pg asset request of {name}.{type_name} while the archives are in use: {e}"));
    let function = match args.get(2) {
        Some(Value::Function(f)) => Some(f.clone()),
        _ => None,
    };
    let mut scan = Scan::default();
    if function.is_some() {
        loop {
            let cancelled = store.borrow_mut().cancel_next(&mut scan, name_hash, type_hash, op);
            let Some(old) = cancelled else { break };
            call(lua, old.callback, false)?;
        }
    }
    let mut holds = holds.try_borrow_mut().map_err(busy)?;
    let priority = SCRIPT_ASSET_PRIORITY;
    let (exists, state) = match op {
        AssetOp::Load => {
            let found = holds.request(type_hash, name_hash, priority).unwrap_or_else(|e| {
                println!("[asset] {name}.{type_name}: {e}");
                false
            });
            (true, if found { 2 } else { 3 })
        }
        AssetOp::Unload => {
            let held = holds.held(type_hash, name_hash);
            let exists = held.iter().any(|&n| n > 0) || holds.resident(type_hash, name_hash);
            if held[priority] > 0 {
                if let Err(e) = holds.release(type_hash, name_hash, priority) {
                    println!("[asset] {name}.{type_name}: {e}");
                }
            }
            (exists, 0)
        }
    };
    drop(holds);
    let Some(function) = function else {
        // `Pg.UnloadAsset` without a callback answers whether the asset had a record.
        return Ok(Value::Boolean(op == AssetOp::Load || exists));
    };
    let callback = LuaCallback {
        function,
        args: match args.get(3) {
            Some(Value::Table(t)) => Some(t.clone()),
            // Anything but a table is dropped (`0x246CE44`..`0x246CEEC`).
            _ => None,
        },
        name: args[0].clone(),
        type_name: args[1].clone(),
        state,
    };
    store.borrow_mut().store(scan, exists.then_some(AssetRecord { name_hash, type_hash, op, callback }));
    Ok(Value::Boolean(true))
}

/// Run every completed request's callback, in table order.
fn flush<H: AssetHolds>(lua: &Lua, store: &Store, holds: &RefCell<H>) -> LuaResult<()> {
    let mut from = 0;
    loop {
        let ready = {
            let h = holds.borrow();
            store.borrow_mut().take_ready(from, |r| {
                let held = h.held(r.type_hash, r.name_hash);
                Some(AssetState {
                    state: r.callback.state,
                    holds: held.map(|n| u16::try_from(n).unwrap_or(u16::MAX)),
                    busy: false,
                })
            })
        };
        let Some((i, record, success)) = ready else { return Ok(()) };
        call(lua, record.callback, success)?;
        from = i + 1;
    }
}

/// The `Pg` field [`pump`] calls.
const FLUSH: &str = "__flush_asset_requests";

/// Put the asset requests over `lua`'s `Pg.LoadAsset` and `Pg.UnloadAsset`, on `holds`. The bindings that
/// were there run first. Installing again replaces the table and the holds, over the same bindings.
pub fn install<H: AssetHolds + 'static>(lua: &Lua, holds: Rc<RefCell<H>>) -> LuaResult<()> {
    let pg: Table = lua.globals().get("Pg")?;
    let store: Store = Store::default();
    for (verb, op) in [("LoadAsset", AssetOp::Load), ("UnloadAsset", AssetOp::Unload)] {
        let kept = format!("__{verb}_binding");
        let under: Function = match pg.get::<Option<Function>>(kept.as_str())? {
            Some(under) => under,
            None => {
                let under: Function = pg.get(verb)?;
                pg.set(kept.as_str(), under.clone())?;
                under
            }
        };
        let (store, holds) = (store.clone(), holds.clone());
        let f = lua.create_function(move |lua, args: MultiValue| {
            under.call::<()>(args.clone())?;
            let args: Vec<Value> = args.into_iter().collect();
            request(lua, &store, &holds, op, &args)
        })?;
        pg.set(verb, f)?;
    }
    pg.set(FLUSH, lua.create_function(move |lua, ()| flush(lua, &store, &holds))?)?;
    Ok(())
}

/// The poll of the script update (`0x5A28F0`): run it where the layer requests are polled, before the event
/// pump. Does nothing on a host [`install`] was not called on.
pub fn pump(lua: &Lua) -> LuaResult<()> {
    let pg: Table = lua.globals().get("Pg")?;
    match pg.get::<Option<Function>>(FLUSH)? {
        Some(flush) => flush.call(()),
        None => Ok(()),
    }
}
