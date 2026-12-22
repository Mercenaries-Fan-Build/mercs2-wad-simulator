//! `PlayerProfile` — the persistent profile / economy singleton `[0x01176054]`
//! (`player_code_map.md` §4).
//!
//! **One global, not per-player.** Cash and fuel are shared across the co-op pair. This is the object
//! `save_serialize_code_map.md` owns as the save source (`+0x470`); the offsets below were recovered from
//! the six profile/economy cfunc bodies.
//!
//! **The native ceiling is `i32`, and the 1-billion cap is not here.** The getters do
//! `cvtsi2ss xmm0, <field>` (signed int → float) and `AddFuel` uses `jns` → reset-to-0, i.e. a signed
//! clamp; the setters store a raw dword. The `1e9` limit is a **Lua** soft-clamp in
//! `MrxPmc.AddCashQty`, and `mrxpmc.lua:474`/`:538` bypass it by calling `Player.AddCash`/`SetCash`
//! directly. A native clamp at `1e9` is therefore an *invention* — it is removed here, not preserved.
//!
//! Lua numbers are 32-bit floats, so cash beyond 2²⁴ is not integer-exact. That is inherited from the
//! host, not a bug to fix.
//!
//! ## Three faithful quirks this module reproduces
//!
//! 1. **Five setters never dirty the profile, and the dirty flag gates `autoSave`.** Proven, not
//!    conjectured — see [`PlayerProfile::autosave_due`].
//! 2. **`SetCash` and `SetFuel` take an undocumented optional second boolean that suppresses the write
//!    entirely.** No shipped script passes it, so it can only surprise a *new* caller.
//! 3. **`Add*` dirty on the delta, not on old-vs-new**, so `AddCash(0)` does not dirty while
//!    `AddCash(n)` dirties even when the clamp makes it a no-op.

/// The profile / economy singleton `[0x01176054]`. Offsets in each field's doc comment; the VA is the
/// instruction the offset was read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerProfile {
    /// `+0x2C` — cash, **signed i32** (`SetCash` `0x005DF4FE`, `AddCash` `0x005DF585`).
    pub cash: i32,
    /// `+0x30` — fuel, signed i32 (`SetFuel` `0x005DF651`, `AddFuel` `0x005DF6C7`).
    pub fuel: i32,
    /// `+0x30C` — fuel capacity (`GetFuelCapacity` `0x005DF6E0`,
    /// `SetFuelCapacity` `0x005DF778 mov [ecx+0x30c], eax`).
    ///
    /// The `[300, 9999]` range is enforced in **Lua** (`MrxPmc.SetFuelCapacity`), not here.
    pub fuel_capacity: i32,
    /// `+0x61` — profile character, a byte (`SetProfileCharacter` `0x005DF828`).
    pub character: u8,
    /// `+0x62` — profile upgrade (`SetProfileUpgrade` `0x005DF8D3`).
    pub upgrade: u8,
    /// `+0x63` — profile costume (`SetProfileCostume` `0x005DF978`).
    pub costume: u8,
    /// `+0x25E` — available costumes, a **byte count** (`GetAvailableCostumes`
    /// `0x005DFB0B movzx edi, byte [eax+0x25e]`, `SetAvailableCostumes` `0x005DFB98`).
    ///
    /// ⚠ A *count*, not a list: `wifpmcinterior.lua:1408-1430` does `== 0`, `<= 1`, `+ 1`, `>= i` on
    /// the result, so returning a table makes the arithmetic throw.
    pub available_costumes: u8,
    /// `+0x11` — the **dirty flag**, OR-ed by the setters that bother to. Gates `autoSave`; see
    /// [`autosave_due`](Self::autosave_due).
    pub dirty: bool,
    /// `+0x25F` — a **second** gate on the autosave: it must be non-zero for the save to run
    /// (`FUN_00614540` `0x00614897 cmp byte [eax+0x25f], 0 / je`). Role inferred from position only,
    /// confidence **L**.
    pub autosave_enabled: bool,
    /// `+0x10`, what the pause sends as `LTIServerOnline` (`0x5C3B23`); every profile reset writes 0
    /// (`0x6345DF`, `0x6152FC`, `0x615CBE`, `0x616057`, `0x6161A1`).
    pub server_online: u8,
    /// The profile record's (`+0x10`) server and join-filter items, which the shell's item setter
    /// `0x634A30` writes and a new profile's `0x634710` (slot body `0x3150000`) sets: `+0xB5` accept 2,
    /// `+0xB7` EA agreement 0, `+0xC7` brightness 50, `+0x198` save slot 1, `+0x19C` friendly fire 3,
    /// `+0x19E` map and `+0x1DE` mission filters empty (64 bytes each).
    pub server_accept: u8,
    pub ea_agreement: u8,
    pub brightness: u8,
    pub join_savegame: u32,
    pub join_friendly_fire: u8,
    pub join_filter_map: [u8; 64],
    pub join_filter_mission: [u8; 64],
    /// `+0x12`, `+0x13`, `+0x14`, `+0x15`, `+0x16` — the five bytes `0x006345B0` sets to 0, 1, 0, 0, 0.
    pub flags_12_16: [u8; 5],
    /// `+0xA867` — a byte `0x006345B0` and `0x00635720` clear; `0x00635720` clears it only when no record of the table
    /// holds a flag (`dlc_cheats_gate.md` ties `+0xA867`/`+0xA869` to the cheat gate).
    pub flag_a867: u8,
    /// `+0x3820 + 0x90 * i` — byte `+0x38` of record `i` of the 200-record table at `+0x37E8` (`0x006346B0` reads it,
    /// `0x00634645` clears it). The record's other bytes are not held, and nothing in the port fills the flags.
    pub record_flags: [u8; RECORD_COUNT],
}

/// The number of records in the table at `profile+0x37E8`: `0x00634645` runs its constructor body `0xC8` times at stride `0x90`.
pub const RECORD_COUNT: usize = 200;

/// The text of a NUL-terminated record field.
pub fn c_text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end].iter().map(|&b| b as char).collect()
}

impl Default for PlayerProfile {
    fn default() -> Self {
        PlayerProfile {
            cash: 0,
            fuel: 0,
            // `MrxPmc.Init` calls `SetFuelCapacity(300, …)`, so 300 is the shipped starting capacity —
            // but it arrives through Lua, so the native default here is 0 and Init is what sets it.
            fuel_capacity: 0,
            character: 0,
            upgrade: 0,
            costume: 0,
            available_costumes: 0,
            dirty: false,
            // `+0x25F` must be non-zero for autosave to run at all; the shipped game autosaves, so the
            // resting state is enabled. Confidence L, per the field's own doc.
            autosave_enabled: true,
            server_online: 0,
            server_accept: 2,
            ea_agreement: 0,
            brightness: 50,
            join_savegame: 1,
            join_friendly_fire: 3,
            join_filter_map: [0; 64],
            join_filter_mission: [0; 64],
            flags_12_16: [0; 5],
            flag_a867: 0,
            record_flags: [0; RECORD_COUNT],
        }
    }
}

impl PlayerProfile {
    /// Whether `FUN_00614540` would run the autosave: **both** gates must pass.
    ///
    /// ```text
    /// 0x0061488C  mov  eax, [0x01176054]
    /// 0x00614891  cmp  byte [eax + 0x11], 0     ; dirty?
    /// 0x00614895  je   0x006148CE               ;   not dirty -> skip the save
    /// 0x00614897  cmp  byte [eax + 0x25f], 0    ; autosave enabled?
    /// 0x006148C2  call 0x00634460               ; ★ THE SAVE
    /// ```
    ///
    /// It is the **only** absolute-addressed reader of `+0x11`: sweeping every reference to
    /// `0x01176054`, exactly one is followed by a `[+0x11]` test.
    pub fn autosave_due(&self) -> bool {
        self.dirty && self.autosave_enabled
    }

    /// `FUN_006345B0`, the profile's reset of its flag bytes: clears `+0xA867`, runs `0x00634990` on `profile+0x18`, then sets
    /// the dirty byte `+0x11` to 1, `+0x13` to 1, and clears `+0x10` ([`server_online`](Self::server_online)), `+0x12`, `+0x14`,
    /// `+0x15` and `+0x16`. `0x00634990` is not ported. The byte argument only drives a read-only loop and writes nothing.
    pub fn reset_flags(&mut self) {
        self.flag_a867 = 0;
        println!("[unported] 0x00634990 profile+0x18 clear, run by the profile flag reset 0x006345B0");
        self.dirty = true;
        self.flags_12_16 = [0, 1, 0, 0, 0];
        self.server_online = 0;
    }

    /// `FUN_00634645`, the constructor body of the 200-record table at `+0x37E8` (`0xC8` records, stride `0x90`): it zeroes the
    /// bytes of each record, among them the flag byte `+0x38` that [`flagged_record_count`](Self::flagged_record_count) reads.
    pub fn clear_records(&mut self) {
        self.record_flags = [0; RECORD_COUNT];
    }

    /// `FUN_006346B0` (`ecx` = the profile): the number of records whose byte at `+0x3820 + 0x90 * i` is non-zero.
    pub fn flagged_record_count(&self) -> i32 {
        self.record_flags.iter().filter(|&&f| f != 0).count() as i32
    }

    /// `FUN_00635720` (`eax` = the profile), the profile reset: zeroes the dwords `+0x28`, `+0x2C` (cash), `+0x30` (fuel), `+0x38`,
    /// `+0x3C`, the bytes `+0x60`, `+0x62`..`+0x67` (the upgrade and costume among them; `+0x61` is left) and the dwords `+0x68`,
    /// `+0x6C`, and the 0x20 bytes `+0x40`..`+0x5F`; runs `0x006357A0` on the profile; zeroes `+0x25E` and `+0x25F`; sets `+0x30C`
    /// to 300; runs `0x006366C0`; then clears `+0xA867` when [`flagged_record_count`](Self::flagged_record_count) is above 0.
    /// The bytes among those not named by a field here are not held; `0x006357A0` and `0x006366C0` are not ported.
    pub fn reset(&mut self) {
        self.cash = 0;
        self.fuel = 0;
        self.upgrade = 0;
        self.costume = 0;
        println!("[unported] 0x006357A0 profile reset helper, run by the profile reset 0x00635720");
        self.available_costumes = 0;
        self.autosave_enabled = false;
        self.fuel_capacity = 300;
        println!("[unported] 0x006366C0 profile reset helper, run by the profile reset 0x00635720");
        if self.flagged_record_count() > 0 {
            self.flag_a867 = 0;
        }
    }

    /// `Player.SetCash(n [, suppress])` — `FUN_005DF480`.
    ///
    /// ⚠ **Two faithful quirks.** `suppress` is an undocumented optional Lua boolean that skips the
    /// store entirely (`0x005DF4EE: cmp byte [esp+0x10], 0 / 75 0C jne` jumps *past* the write); and
    /// `SetCash` is one of the **five setters that never OR the dirty flag** (`0x005DF4FE` is a bare
    /// `mov`), so changing cash alone leaves the profile un-autosaved.
    pub fn set_cash(&mut self, cash: i32, suppress: bool) {
        if suppress {
            return;
        }
        self.cash = cash;
        // Deliberately no `self.dirty = true` — see the doc comment. [faithful-blocker: no]
    }

    /// `Player.AddCash(n)` — `FUN_005DF510`.
    ///
    /// Dirties on the **delta** (`0x005DF567: test ecx,ecx / setne dl / or [eax+0x11],dl`), then clamps
    /// at zero (`0x005DF577`–`0x005DF585`). So `AddCash(0)` does not dirty, while `AddCash(n)` dirties
    /// even when the clamp makes the result a no-op.
    pub fn add_cash(&mut self, delta: i32) {
        if delta != 0 {
            self.dirty = true;
        }
        self.cash = self.cash.saturating_add(delta).max(0);
    }

    /// `Player.GetFuel` / `Player.SetFuel(n [, suppress])` — `FUN_005DF5D0`.
    ///
    /// `SetFuel` **does** dirty, and only on an actual change
    /// (`0x005DF64E: cmp [eax+0x30],ecx / setne dl / or [eax+0x11],dl`). `suppress` skips the store
    /// **and** the dirty OR (`0x005DF63E / 75 15 jne`).
    ///
    /// No clamp to capacity here — that is `mrxpmc.lua:114-115`'s job, and clamping natively is an
    /// invention.
    pub fn set_fuel(&mut self, fuel: i32, suppress: bool) {
        if suppress {
            return;
        }
        if self.fuel != fuel {
            self.dirty = true;
        }
        self.fuel = fuel;
    }

    /// `Player.AddFuel(n)` — `FUN_005DF670`. Same delta-dirty + clamp-at-zero shape as
    /// [`add_cash`](Self::add_cash) (`0x005DF6C7`–`0x005DF6D3`).
    pub fn add_fuel(&mut self, delta: i32) {
        if delta != 0 {
            self.dirty = true;
        }
        self.fuel = self.fuel.saturating_add(delta).max(0);
    }

    /// `Player.SetFuelCapacity(n)` — `FUN_005DF720`. One of the **five non-dirtying setters**
    /// (`0x005DF778` is a bare `mov`).
    pub fn set_fuel_capacity(&mut self, cap: i32) {
        self.fuel_capacity = cap;
        // No dirty OR. [faithful-blocker: no]
    }

    /// `Player.SetProfileCharacter(n)` — `FUN_005DF7D0`. **Non-dirtying** (`0x005DF828`).
    pub fn set_character(&mut self, character: u8) {
        self.character = character;
    }

    /// `Player.SetProfileUpgrade(n)` — `FUN_005DF870`. **Does** dirty, and only on a change
    /// (`0x005DF8C3`–`0x005DF8D0`).
    pub fn set_upgrade(&mut self, upgrade: u8) {
        if self.upgrade != upgrade {
            self.dirty = true;
        }
        self.upgrade = upgrade;
    }

    /// `Player.SetProfileCostume(n)` — cfunc entry `FUN_005DF920` (§3 row 95). **Non-dirtying**
    /// (`0x005DF978` is a bare `mov`).
    pub fn set_costume(&mut self, costume: u8) {
        self.costume = costume;
    }

    /// `Player.SetAvailableCostumes(n)` — `FUN_005DFB40`. **Non-dirtying** (`0x005DFB98`).
    ///
    /// ⚠ Retail **truncates** into the byte (`mov byte [ecx+0x25e], al`), it does not clamp. So a
    /// negative or oversized argument wraps: `-1` becomes `0xFF` = 255. An earlier revision clamped to
    /// `[0, 255]`, which turns `-1` into 0 — the opposite end of the range.
    ///
    /// (That revision also claimed `SetAvailableCostumes(-1)` was a shipped call shape. It is not: the
    /// only site in the corpus is `xQ!L.lua:489`, passing `WifPmcInterior.GetAvailableCostumes()` =
    /// `_nAvailableCostumes or 1`. The truncation is still the faithful behaviour for any caller.)
    pub fn set_available_costumes(&mut self, n: i64) {
        self.available_costumes = n as u8;
    }
}

/// The five setters that never OR the dirty flag `+0x11`, named exhaustively.
///
/// **An incomplete enumeration produces an incomplete fix**, which is why this is a list and not prose:
/// changing cash, fuel capacity, profile character, profile costume or the costume roster *alone* leaves
/// the profile un-autosaved. Previous revisions of the code map listed three of the five.
///
/// Reproduce: disassemble each setter body and grep for `or byte ptr [e?? + 0x11]`.
pub const NON_DIRTYING_SETTERS: [&str; 5] = [
    "SetCash",              // 0x005DF4FE — bare mov
    "SetFuelCapacity",      // 0x005DF778
    "SetProfileCharacter",  // 0x005DF828
    "SetProfileCostume",    // 0x005DF978
    "SetAvailableCostumes", // 0x005DFB98
];

#[cfg(test)]
mod tests {
    use super::*;

    /// **The shipped autosave bug, as an executable claim.** Each of the five setters changes a value
    /// and leaves the profile un-autosaved; the two that dirty do trigger it.
    #[test]
    fn five_setters_change_state_without_arming_the_autosave() {
        // SetCash
        let mut p = PlayerProfile::default();
        p.set_cash(50_000, false);
        assert_eq!(p.cash, 50_000, "the value changed");
        assert!(!p.autosave_due(), "SetCash never ORs +0x11 — the shipped bug");

        // SetFuelCapacity
        let mut p = PlayerProfile::default();
        p.set_fuel_capacity(9999);
        assert_eq!(p.fuel_capacity, 9999);
        assert!(!p.autosave_due());

        // SetProfileCharacter
        let mut p = PlayerProfile::default();
        p.set_character(2);
        assert_eq!(p.character, 2);
        assert!(!p.autosave_due());

        // SetProfileCostume
        let mut p = PlayerProfile::default();
        p.set_costume(3);
        assert_eq!(p.costume, 3);
        assert!(!p.autosave_due());

        // SetAvailableCostumes
        let mut p = PlayerProfile::default();
        p.set_available_costumes(4);
        assert_eq!(p.available_costumes, 4);
        assert!(!p.autosave_due());

        // ...and it TRUNCATES into the byte rather than clamping: `-1` is `0xFF`, not `0`.
        let mut p = PlayerProfile::default();
        p.set_available_costumes(-1);
        assert_eq!(p.available_costumes, 255, "mov byte [ecx+0x25e], al — truncation, not a clamp");

        assert_eq!(NON_DIRTYING_SETTERS.len(), 5, "all five are named, not three");
    }

    /// The two setters that *do* dirty only do so on an actual change — compare-then-`setne`.
    #[test]
    fn the_dirtying_setters_only_dirty_on_a_real_change() {
        let mut p = PlayerProfile::default();
        p.set_fuel(0, false);
        assert!(!p.autosave_due(), "setting fuel to what it already was does not dirty");
        p.set_fuel(120, false);
        assert!(p.autosave_due(), "an actual change dirties");

        let mut p = PlayerProfile::default();
        p.set_upgrade(0);
        assert!(!p.autosave_due());
        p.set_upgrade(1);
        assert!(p.autosave_due());
    }

    /// `Add*` dirty on the **delta**, so a zero add is inert while a clamped-to-nothing add still
    /// dirties. Both halves are observable and both are faithful.
    #[test]
    fn add_dirties_on_the_delta_not_the_result() {
        let mut p = PlayerProfile::default();
        p.add_cash(0);
        assert!(!p.autosave_due(), "AddCash(0) does not dirty");

        let mut p = PlayerProfile::default();
        p.add_cash(-999); // already 0, so the clamp makes this a no-op...
        assert_eq!(p.cash, 0, "clamped at zero");
        assert!(p.autosave_due(), "...but a non-zero delta dirties regardless");
    }

    /// The undocumented suppress-bool is a **complete** no-op: it skips the store *and* the dirty OR.
    #[test]
    fn the_suppress_bool_skips_store_and_dirty() {
        let mut p = PlayerProfile::default();
        p.set_cash(12_345, true);
        assert_eq!(p.cash, 0, "the store is skipped");
        assert!(!p.dirty);

        let mut p = PlayerProfile::default();
        p.set_fuel(777, true);
        assert_eq!(p.fuel, 0, "the store is skipped");
        assert!(!p.dirty, "and so is the dirty OR");
    }

    /// The native domain is signed i32 with **no** 1-billion cap — that limit is Lua-side and shipped
    /// scripts bypass it. A reimpl that clamps natively diverges.
    #[test]
    fn the_native_cash_domain_is_i32_with_no_billion_cap() {
        let mut p = PlayerProfile::default();
        p.set_cash(2_000_000_000, false);
        assert_eq!(p.cash, 2_000_000_000, "no native 1e9 clamp — that is MrxPmc's job");
        p.set_cash(i32::MAX, false);
        assert_eq!(p.cash, i32::MAX, "the native ceiling is int32 max");
    }

    /// Fuel is **not** natively clamped to capacity, and both gates are needed for an autosave.
    #[test]
    fn fuel_is_not_clamped_to_capacity_and_autosave_needs_both_gates() {
        let mut p = PlayerProfile::default();
        p.set_fuel_capacity(300);
        p.set_fuel(5_000, false);
        assert_eq!(p.fuel, 5_000, "clamping fuel to capacity is mrxpmc.lua's job, not the engine's");

        assert!(p.autosave_due(), "dirty + enabled");
        p.autosave_enabled = false;
        assert!(!p.autosave_due(), "+0x25F is a second, independent gate");
    }

    /// A new profile's server and join items, as `0x3150000` writes them.
    #[test]
    fn a_new_profile_holds_the_new_profile_server_and_join_items() {
        let p = PlayerProfile::default();
        assert_eq!((p.server_online, p.server_accept, p.ea_agreement, p.brightness), (0, 2, 0, 50));
        assert_eq!((p.join_savegame, p.join_friendly_fire), (1, 3));
        assert_eq!(c_text(&p.join_filter_map), "");
        let mut m = [0u8; 64];
        m[..9].copy_from_slice(b"VzaCon001");
        assert_eq!(c_text(&m), "VzaCon001");
    }
}
