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

use mercs2_formats::hash::pandemic_hash_m2_bytes;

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
    /// `+0x28` — the save header's play time in seconds (file offset `0x14`).
    pub play_time: u32,
    /// `+0x38` — the save header's 64-bit time (`0x006358D0` formats it; file offset `0x24`).
    pub timestamp: u64,
    /// `+0x40`..`+0x5F` — the save header's active contract (file offset `0x2C`).
    pub contract: [u8; 32],
    /// `+0x60`, the first byte of the save header's flags dword (file offset `0x4C`).
    pub byte_60: u8,
    /// `+0x64`..`+0x67`.
    pub bytes_64: [u8; 4],
    /// The dwords `+0x68` and `+0x6C`.
    pub words_68: [u32; 2],
    /// `+0xC4`, `+0xC2` and `+0x19D`: the items `0x00634A30` sets for the keys `0x632BA428`, `0x8FEF2A84` and `0x3A5BE9C4`
    /// (offsets `+0xB4`, `+0xB2` and `+0x18D` from the profile record at `+0x10`).
    pub item_c4: u8,
    pub item_c2: u8,
    pub item_19d: u8,
    /// `+0x21E` — the save name, wide (file offset `0x20A`).
    pub save_name: [u16; 32],
    /// `+0xA866` — when non-zero, [`read_save_games`](Self::read_save_games) copies the newest save into the profile.
    pub load_newest: u8,
    /// `+0xA869`, set by `0x00634A30`'s `0x859543EA` item.
    pub flag_a869: u8,
    /// `+0xA87C` — the save slot picked for the next operation, `-1` none.
    pub pending_save: i32,
    /// `+0xA880` — the save slot the profile holds, `-1` none.
    pub current_save: i32,
}

/// The number of records in the save-game list at `profile+0x37D8`: `0xC8` records of stride `0x90`.
pub const RECORD_COUNT: usize = 200;

/// The save-game list at `profile+0x37D8`: one record per save file, filled by
/// [`PlayerProfile::read_save_games`] (`0x006363B0`). It is part of the profile singleton, held apart from
/// [`PlayerProfile`] for its size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveList {
    pub records: Box<[SaveRecord; RECORD_COUNT]>,
}

impl Default for SaveList {
    fn default() -> Self {
        SaveList { records: Box::new([SaveRecord::default(); RECORD_COUNT]) }
    }
}

impl SaveList {
    /// `FUN_00634645` (`eax` = `profile+0x37E0`, from `0x00634640`, which adds `[0x0245D860]` = `0x37E0` to the profile):
    /// the record constructor's body over all 200 entries.
    pub fn clear_records(&mut self) {
        for r in self.records.iter_mut() {
            r.clear();
        }
    }

    /// `FUN_006346B0` (`ecx` = the profile): the number of save-game entries whose byte `+0x48` is non-zero.
    pub fn flagged_record_count(&self) -> i32 {
        self.records.iter().filter(|r| r.present != 0).count() as i32
    }
}

/// The broken-down local time `_localtime64` answers, the fields `0x00636B60` formats: seconds, minutes, hours, the
/// day of the month, the month from 0 and the years since 1900.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LocalTime {
    pub second: i32,
    pub minute: i32,
    pub hour: i32,
    pub day: i32,
    pub month: i32,
    pub year: i32,
}

/// `FUN_00636B60` (the 64-bit save time, the text out; the body at `0x00636B7C`), a save's date as text: the two-digit
/// fields of `strftime`'s `%y %m %d %H %M %S` in the order of the language `[[0x01176018]]`. 1 is `d/m/y` and 4 `d.m.y`,
/// both without the leading zero of the day and the month; 2 and 8 are `d.m.y`, 3 is `d/m/y`, any other `m/d/y`. The
/// text is written with its NUL and the byte `+0x7F` is cleared; the bytes between are left.
///
/// `time` is what `_localtime64` answers for the save time; the conversion is the caller's.
pub fn save_date_text(time: &LocalTime, language: u32, out: &mut [u8; 0x80]) {
    let two = |v: i32| format!("{v:02}");
    let (mut day, mut month) = (two(time.day), two(time.month + 1));
    if matches!(language, 1 | 4) {
        for field in [&mut day, &mut month] {
            if field.starts_with('0') {
                field.remove(0);
            }
        }
    }
    let year = two(time.year % 100);
    let clock = format!("{}:{}:{}", two(time.hour), two(time.minute), two(time.second));
    // `0x00636D08`, the switch's table: `0x00BBD170` puts dots between the date's fields, `0x00BBD184` strokes.
    let date = match language {
        1 | 3 => format!("{day}/{month}/{year}"),
        2 | 4 | 8 => format!("{day}.{month}.{year}"),
        _ => format!("{month}/{day}/{year}"),
    };
    let text = format!("{date} {clock}");
    for (slot, byte) in out[..0x7F].iter_mut().zip(text.bytes().chain([0])) {
        *slot = byte;
    }
    out[0x7F] = 0;
}

/// The bytes of one save buffer: eight state bytes, then the `0x3458`-byte profile block (`0x006363B0`, `0x00634280`).
pub const SAVE_BUFFER_LEN: usize = 0x3460;

/// One save file as the profile manager holds it, the layout of the profile from `+0x10` on.
pub type SaveBuffer = [u8; SAVE_BUFFER_LEN];

/// One entry of the save-game list (`0x90` bytes; the bytes past `+0x8A` are not held).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveRecord {
    /// `+0x00`..`+0x47` — the save's header, the profile bytes `+0x28`..`+0x6F`: play time, cash, fuel, the 64-bit time at
    /// `+0x10`, the contract and the flags.
    pub header: [u8; 0x48],
    /// `+0x48` — the entry holds a save.
    pub present: u8,
    /// `+0x49` — the file is there but its data is bad.
    pub damaged: u8,
    /// `+0x4A` — the file's name, wide.
    pub name: [u16; 32],
}

impl Default for SaveRecord {
    fn default() -> Self {
        SaveRecord { header: [0; 0x48], present: 0, damaged: 0, name: [0; 32] }
    }
}

impl SaveRecord {
    /// The zeroed header: every byte of `+0x00`..`+0x47` but the dword `+0x0C`, as `0x00633EC0` and `0x006363B0` write it.
    fn clear_header(&mut self) {
        self.header[..0x0C].fill(0);
        self.header[0x10..].fill(0);
    }

    /// `FUN_00633EC0` (`eax` = the record), the record's constructor: zeroes the header but `+0x0C`, the two flags and
    /// the first character of the name.
    pub fn clear(&mut self) {
        self.clear_header();
        self.present = 0;
        self.damaged = 0;
        self.name[0] = 0;
    }

    /// `FUN_00636370`, the list's `qsort` order: entries with a save first, the newer (dword `+0x10`, wrapping
    /// subtraction) before the older.
    pub fn order(a: &SaveRecord, b: &SaveRecord) -> i32 {
        let time = |r: &SaveRecord| le32(&r.header, 0x10) as i32;
        match (a.present != 0, b.present != 0) {
            (true, true) => time(b).wrapping_sub(time(a)),
            (true, false) => -1,
            (false, true) => 1,
            (false, false) => 0,
        }
    }
}

/// The options globals three of `0x00634A30`'s items write (`0x00DFC340`, `0x00DFC34D`, `0x00DFC365`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OptionGlobals {
    pub dfc340: u32,
    pub dfc34d: u8,
    pub dfc365: u8,
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// The MSVCR80 `qsort` (`0x00B0531C`), which `0x006363B0` sorts the save-game list with. It is not stable, so entries
/// that compare equal keep the CRT's order only when its own steps are run: `shortsort` up to 8 entries, else a
/// median-of-three quicksort.
fn crt_qsort<T>(v: &mut [T], cmp: fn(&T, &T) -> i32) {
    if v.len() < 2 {
        return;
    }
    let mut pending: Vec<(usize, usize)> = vec![(0, v.len() - 1)];
    while let Some((lo, hi)) = pending.pop() {
        let size = hi - lo + 1;
        if size <= 8 {
            let mut top = hi;
            while top > lo {
                let mut max = lo;
                for p in lo + 1..=top {
                    if cmp(&v[p], &v[max]) > 0 {
                        max = p;
                    }
                }
                v.swap(max, top);
                top -= 1;
            }
            continue;
        }
        // Signed indices: the CRT's pointers step one entry outside the part being sorted.
        let (first, last) = (lo as isize, hi as isize);
        let mut mid = first + (size / 2) as isize;
        for (a, b) in [(first, mid), (first, last), (mid, last)] {
            if cmp(&v[a as usize], &v[b as usize]) > 0 {
                v.swap(a as usize, b as usize);
            }
        }
        let (mut up, mut down) = (first, last);
        loop {
            if mid > up {
                loop {
                    up += 1;
                    if !(up < mid && cmp(&v[up as usize], &v[mid as usize]) <= 0) {
                        break;
                    }
                }
            }
            if mid <= up {
                loop {
                    up += 1;
                    if !(up <= last && cmp(&v[up as usize], &v[mid as usize]) <= 0) {
                        break;
                    }
                }
            }
            loop {
                down -= 1;
                if !(down > mid && cmp(&v[down as usize], &v[mid as usize]) > 0) {
                    break;
                }
            }
            if down < up {
                break;
            }
            v.swap(up as usize, down as usize);
            if mid == down {
                mid = up;
            }
        }
        down += 1;
        if mid < down {
            loop {
                down -= 1;
                if !(down > mid && cmp(&v[down as usize], &v[mid as usize]) == 0) {
                    break;
                }
            }
        }
        if mid >= down {
            loop {
                down -= 1;
                if !(down > first && cmp(&v[down as usize], &v[mid as usize]) == 0) {
                    break;
                }
            }
        }
        // The smaller part is sorted first: it goes on the stack last.
        let left = (first < down).then_some((lo, down as usize));
        let right = (up < last).then_some((up as usize, hi));
        if down - first >= last - up {
            pending.extend(left);
            pending.extend(right);
        } else {
            pending.extend(right);
            pending.extend(left);
        }
    }
}

/// `FUN_00634990` with `0x00634710` (slot body `0x03150000`), the profile block's defaults written into the `0x3458`
/// bytes of `block` (the profile's `+0x18`): the header `4`, `0x3458`, the Lua save version (`[0x0117604C]`), zeros but
/// for the dword `+0x0C` and the dword `+0x1C`, then the new profile's items.
fn write_default_block(block: &mut [u8], save_version: u32) {
    block[0..4].copy_from_slice(&4u32.to_le_bytes());
    block[4..8].copy_from_slice(&0x3458u32.to_le_bytes());
    block[8..12].copy_from_slice(&save_version.to_le_bytes());
    block[0x10..0x1C].fill(0);
    block[0x20..0x3458].fill(0);
    // Offsets are the profile's; the block starts at `+0x18`.
    for (at, byte) in [(0x70, 4), (0xB5, 2), (0xB6, 1), (0xB8, 1), (0xC2, 2), (0xC3, 1), (0xC7, 50), (0x198, 1), (0x19C, 3), (0x3D0, 1)] {
        block[at - 0x18] = byte;
    }
    block[0x30C - 0x18..0x30C - 0x14].copy_from_slice(&300u32.to_le_bytes());
}

/// The wide characters of a NUL-terminated field.
fn wide_text(w: &[u16]) -> impl Iterator<Item = u16> + '_ {
    w.iter().copied().take_while(|&c| c != 0)
}

/// `_atoi` of the C runtime on a NUL-terminated string.
fn c_atoi(s: &[u8]) -> i32 {
    let mut i = 0;
    while i < s.len() && matches!(s[i], 9..=13 | 32) {
        i += 1;
    }
    let negative = i < s.len() && s[i] == b'-';
    if i < s.len() && matches!(s[i], b'-' | b'+') {
        i += 1;
    }
    // MSVCR80's `atoi` is `strtol`: a number past 32 bits stays at `LONG_MAX` or `LONG_MIN`.
    let mut total = 0i32;
    while i < s.len() && s[i].is_ascii_digit() {
        let digit = i32::from(s[i] - b'0');
        total = total.saturating_mul(10);
        total = if negative { total.saturating_sub(digit) } else { total.saturating_add(digit) };
        i += 1;
    }
    total
}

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
            play_time: 0,
            timestamp: 0,
            contract: [0; 32],
            byte_60: 0,
            bytes_64: [0; 4],
            words_68: [0; 2],
            item_c4: 0,
            item_c2: 2,
            item_19d: 0,
            save_name: [0; 32],
            load_newest: 1,
            flag_a869: 0,
            pending_save: -1,
            current_save: -1,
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

    /// `FUN_006345B0`, the profile's reset of its flag bytes: clears `+0xA867`, runs [`clear_block`](Self::clear_block)
    /// (`0x00634990` on `profile+0x18`), then sets the dirty byte `+0x11` to 1, `+0x13` to 1, and clears `+0x10`
    /// ([`server_online`](Self::server_online)), `+0x12`, `+0x14`, `+0x15` and `+0x16`. The byte argument only drives a
    /// read-only loop and writes nothing.
    pub fn reset_flags(&mut self) {
        self.flag_a867 = 0;
        self.clear_block();
        self.dirty = true;
        self.flags_12_16 = [0, 1, 0, 0, 0];
        self.server_online = 0;
    }

    /// `FUN_00634990` (`eax` = `profile+0x18`) with `0x00634710` (slot body `0x03150000`): the profile block back to a
    /// new profile's values. The bytes of the block no field here holds are not kept.
    pub fn clear_block(&mut self) {
        let mut buffer = [0u8; SAVE_BUFFER_LEN];
        write_default_block(&mut buffer[8..], 0);
        self.load_block_fields(&buffer);
    }

    /// The fields of the profile block (`+0x18` on) from a save buffer, which is laid out as the profile from `+0x10`.
    fn load_block_fields(&mut self, b: &SaveBuffer) {
        let at = |off: usize| off - 0x10;
        let byte = |off: usize| b[at(off)];
        let word = |off: usize| le32(b, at(off));
        self.play_time = word(0x28);
        self.cash = word(0x2C) as i32;
        self.fuel = word(0x30) as i32;
        self.timestamp = u64::from(word(0x38)) | u64::from(word(0x3C)) << 32;
        self.contract.copy_from_slice(&b[at(0x40)..at(0x60)]);
        self.byte_60 = byte(0x60);
        self.character = byte(0x61);
        self.upgrade = byte(0x62);
        self.costume = byte(0x63);
        self.bytes_64.copy_from_slice(&b[at(0x64)..at(0x68)]);
        self.words_68 = [word(0x68), word(0x6C)];
        self.item_c4 = byte(0xC4);
        self.server_accept = byte(0xB5);
        self.ea_agreement = byte(0xB7);
        self.item_c2 = byte(0xC2);
        self.brightness = byte(0xC7);
        self.join_savegame = word(0x198);
        self.join_friendly_fire = byte(0x19C);
        self.item_19d = byte(0x19D);
        self.join_filter_map.copy_from_slice(&b[at(0x19E)..at(0x1DE)]);
        self.join_filter_mission.copy_from_slice(&b[at(0x1DE)..at(0x21E)]);
        for (i, c) in self.save_name.iter_mut().enumerate() {
            *c = u16::from_le_bytes([byte(0x21E + 2 * i), byte(0x21F + 2 * i)]);
        }
        self.available_costumes = byte(0x25E);
        self.autosave_enabled = byte(0x25F) != 0;
        self.fuel_capacity = word(0x30C) as i32;
    }

    /// The `memcpy` of a `0x3460`-byte save buffer to `profile+0x10` and the clear of the dirty byte that follows it
    /// (`0x0063651B`..`0x0063652F`, `0x006342D3`..`0x006342E5`).
    fn load_buffer(&mut self, b: &SaveBuffer) {
        self.server_online = b[0];
        self.flags_12_16 = [b[2], b[3], b[4], b[5], b[6]];
        self.load_block_fields(b);
        self.dirty = false;
    }

    /// `FUN_00633F20`, the constructor of the profile singleton (`0x01578A88`): the block's defaults, the save-game list
    /// cleared (`0x00633EC0` over 200 records), the flag bytes of [`reset_flags`](Self::reset_flags), `+0xA866` set,
    /// no save held or picked, `+0xA867`/`+0xA869` and the save name zero. The manager's state words (`+0xA858` on)
    /// are not held.
    pub fn constructed() -> (Self, SaveList) {
        let mut p = PlayerProfile::default();
        p.reset_flags();
        let mut saves = SaveList::default();
        saves.clear_records();
        (p, saves)
    }

    /// `FUN_006357A0` (the profile): the save name `auto_` + `_time64` as eight hex digits (`0x00BBD0CC`, `0x00BBD0D4`),
    /// widened to `+0x21E`, and the last character `+0x25C` cleared. The characters after the NUL are left.
    pub fn set_default_save_name(&mut self, time: u32) {
        let text = format!("auto_{time:08X}");
        for (i, c) in text.bytes().chain([0]).enumerate().take(32) {
            self.save_name[i] = u16::from(c);
        }
        self.save_name[31] = 0;
    }

    /// `FUN_00635720` (`eax` = the profile), the profile reset: zeroes the save header (`+0x28`..`+0x6F` but `+0x34` and
    /// the character `+0x61`), names the save ([`set_default_save_name`](Self::set_default_save_name)), zeroes `+0x25E`
    /// and `+0x25F`, sets `+0x30C` to 300, runs `0x006366C0` (not ported), then clears `+0xA867` when
    /// [`flagged_record_count`](SaveList::flagged_record_count) is above 0. `time` is `_time64`'s low word.
    pub fn reset(&mut self, saves: &SaveList, time: u32) {
        self.play_time = 0;
        self.cash = 0;
        self.fuel = 0;
        self.timestamp = 0;
        self.byte_60 = 0;
        self.upgrade = 0;
        self.costume = 0;
        self.bytes_64 = [0; 4];
        self.words_68 = [0; 2];
        self.contract = [0; 32];
        self.set_default_save_name(time);
        self.available_costumes = 0;
        self.autosave_enabled = false;
        self.fuel_capacity = 300;
        println!("[unported] 0x006366C0 profile reset helper, run by the profile reset 0x00635720");
        if saves.flagged_record_count() > 0 {
            self.flag_a867 = 0;
        }
    }

    /// `FUN_006363B0` (the profile manager), the end of the save-file read: builds the save-game list from the 200 file
    /// buffers (`[manager+8]`), which writes each entry of [`saves`](SaveList). With no buffer table (`buffers` none,
    /// `0x006363CC`) it returns at once.
    ///
    /// Per slot: no buffer leaves the entry without a save. A buffer whose header is not `4`, `0x3458` is rewritten as a
    /// new profile's; one of another Lua save version (`save_version`, `[0x0117604C]`) is bad. A bad slot with a file name
    /// is a damaged entry with a zeroed header; a good one copies its header into the entry, and when
    /// [`load_newest`](Self::load_newest) is set the newest so far (the 64-bit time) is copied into the profile. The
    /// list is then sorted ([`SaveRecord::order`]), [`current_save`](Self::current_save) is 0 when it holds a save and
    /// -1 when not, a profile with no save name gets one, and `0x006366C0` runs (not ported). Answers whether a damaged
    /// entry was found, for which the exe queues message 3 once (`0x00EDB118`).
    pub fn read_save_games(
        &mut self,
        saves: &mut SaveList,
        buffers: Option<&mut [Option<&mut SaveBuffer>]>,
        save_version: u32,
        time: u32,
    ) -> bool {
        let Some(buffers) = buffers else { return false };
        let mut damaged = false;
        let mut newest: (i32, u32) = (0, 0);
        for i in 0..RECORD_COUNT {
            saves.records[i].present = 0;
            let Some(Some(buf)) = buffers.get_mut(i) else { continue };
            if le32(&buf[..], 8) != 4 || le32(&buf[..], 0xC) != 0x3458 {
                write_default_block(&mut buf[8..], save_version);
                buf[1] = 1;
                buf[2] = 0;
                buf[3] = 1;
                buf[4] = 0;
                buf[6] = 0;
                buf[0] = 0;
                buf[5] = 0;
            } else if le32(&buf[..], 0x10) != save_version {
                buf[5] = 0;
            }
            let r = &mut saves.records[i];
            if buf[5] == 0 {
                if r.name[0] != 0 {
                    r.present = 1;
                    r.damaged = 1;
                    r.clear_header();
                    damaged = true;
                } else {
                    r.present = 0;
                    r.damaged = 0;
                }
                continue;
            }
            r.header.copy_from_slice(&buf[0x18..0x60]);
            r.present = 1;
            r.damaged = 0;
            let at = (le32(&buf[..], 0x2C) as i32, le32(&buf[..], 0x28));
            if at > newest {
                newest = at;
                if self.load_newest != 0 {
                    self.load_buffer(buf);
                }
            }
        }
        crt_qsort(&mut saves.records[..], SaveRecord::order);
        self.current_save = if saves.records[0].present != 0 { 0 } else { -1 };
        if self.save_name[0] == 0 {
            self.set_default_save_name(time);
        }
        println!("[unported] 0x006366C0 options apply, run by the save-file read 0x006363B0");
        damaged
    }

    /// `FUN_00634280` (`eax` = the profile manager, `edi` = `slot`): picks a save-game entry. `may_load` is the byte
    /// `[[0x01175CDC]+0x61]`.
    ///
    /// Slot -1 refreshes the shown profile name (`0x00634170`, not ported) when `may_load`. A slot under 200 with a save
    /// is loaded from its buffer at once when it is the one held and `may_load`; otherwise it becomes
    /// [`pending_save`](Self::pending_save) and the manager goes to state 3 (`0x00634FA0`, not ported). Either way
    /// `0x006366C0` runs (not ported).
    pub fn select_save(&mut self, saves: &SaveList, slot: i32, buffers: &[Option<&SaveBuffer>], may_load: bool) -> SaveSelect {
        if slot == -1 {
            if may_load {
                println!("[unported] 0x00634170 profile name to the movie, run by the save pick 0x00634280");
                return SaveSelect::ShowName;
            }
            return SaveSelect::Nothing;
        }
        let Some(record) = usize::try_from(slot).ok().and_then(|i| saves.records.get(i)) else {
            return SaveSelect::Nothing;
        };
        if record.present == 0 {
            return SaveSelect::Nothing;
        }
        let held = buffers.get(slot as usize).copied().flatten();
        match held {
            Some(buf) if slot == self.current_save && may_load => {
                self.load_buffer(buf);
                self.current_save = slot;
                println!("[unported] 0x00634170 profile name to the movie, run by the save pick 0x00634280");
                println!("[unported] 0x006366C0 options apply, run by the save pick 0x00634280");
                SaveSelect::Loaded
            }
            _ => {
                self.pending_save = slot;
                println!("[unported] 0x00634FA0 profile manager state 3, run by the save pick 0x00634280");
                println!("[unported] 0x006366C0 options apply, run by the save pick 0x00634280");
                SaveSelect::Pending
            }
        }
    }

    /// The name half of `FUN_006358D0` (the profile manager, the `0x40`-byte name out, the description out): the file
    /// name of the [`pending_save`](Self::pending_save) entry. An entry with no name yet gets `profile_name` (the
    /// string of `0x00634810`) cut to 22 characters plus `_` and `_time64` as eight hex digits. Characters outside
    /// printable ASCII and `* | / : < > " ?` become `_`. The description the exe then writes (localised text and the
    /// save's date) is not ported. Answers false, writing nothing, when no entry is picked.
    pub fn save_file_name(&self, saves: &SaveList, out: &mut [u16; 32], profile_name: &[u16], time: u32) -> bool {
        let Some(record) = usize::try_from(self.pending_save).ok().and_then(|i| saves.records.get(i)) else {
            return false;
        };
        // `0x0082BFF0`: up to 32 characters, a NUL, and the last word cleared.
        let copy = |out: &mut [u16; 32], src: &[u16]| {
            let mut n = 0;
            for c in wide_text(src).take(32) {
                out[n] = c;
                n += 1;
            }
            if n < 32 {
                out[n] = 0;
            }
            out[31] = 0;
        };
        if record.name[0] == 0 {
            *out = [0; 32];
            copy(out, profile_name);
            out[22] = 0;
            // `0x0082BF50`: append at the first NUL.
            let mut n = out.iter().position(|&c| c == 0).unwrap_or(31);
            for c in format!("_{time:08X}").bytes().take(32 - n) {
                out[n] = u16::from(c);
                n += 1;
            }
            if n < 32 {
                out[n] = 0;
            }
            out[31] = 0;
        } else {
            copy(out, &record.name);
        }
        for c in out.iter_mut() {
            if *c == 0 {
                break;
            }
            if !(0x20..=0x7E).contains(c) || b"*|/:<>\"?".iter().any(|&bad| u16::from(bad) == *c) {
                *c = 0x5F;
            }
        }
        out[31] = 0;
        println!("[unported] 0x006358D0 save description (0x00464230 strings, the date 0x00636B60 writes)");
        true
    }

    /// `FUN_00634A30` (`eax` = the value, `ecx` = `profile+0x10`, the item's key on the stack): sets one profile item from
    /// the movie's text. A value whose number is 0 and whose text hashes to `0x03C3FC4B` is ignored except for the profile
    /// name key. A changed item sets the dirty byte. Three keys write the options globals instead. The accept item posts
    /// an event (`0x004BDE40`) and every accepted call ends in `0x006366C0`; neither is ported. `profile_name` is the
    /// string of `0x00634810`.
    pub fn set_item(&mut self, key: u32, value: &[u8], profile_name: &[u16], globals: &mut OptionGlobals) {
        let text = &value[..value.iter().position(|&c| c == 0).unwrap_or(value.len())];
        let t = u8::from(text.first() == Some(&b't'));
        let n = c_atoi(text) as u8;
        if n == 0 && key != 0xB142_6825 && pandemic_hash_m2_bytes(text) == 0x03C3_FC4B {
            return;
        }
        let dirty = &mut self.dirty;
        let mut set = |field: &mut u8, v: u8| {
            *dirty |= *field != v;
            *field = v;
        };
        match key {
            0x632B_A428 => set(&mut self.item_c4, n),
            0x331F_E044 => set(&mut self.costume, n),
            0x08ED_01E6 => set(&mut self.ea_agreement, t),
            0x0B73_92A9 => set(&mut self.character, n),
            0x1D92_3EF8 => {
                set(&mut self.server_accept, n);
                println!("[unported] 0x004BDE40 event 0x3B with {n}, posted by the profile item 0x00634A30");
            }
            0x3A5B_E9C4 => set(&mut self.item_19d, t),
            0x409E_CB45 => globals.dfc340 = u32::from(n),
            0x5B17_0C27 => globals.dfc34d = t,
            0xB0F3_5842 => set(&mut self.join_friendly_fire, n),
            0x8595_43EA => {
                *dirty |= self.join_savegame != u32::from(n);
                self.join_savegame = u32::from(n);
                self.flag_a869 = u8::from(n != 3);
            }
            0x64A0_93AB => set_filter(dirty, &mut self.join_filter_map, &mut self.join_filter_mission, text),
            0x804F_B7A2 => set(&mut self.upgrade, n),
            0x8FEF_2A84 => set(&mut self.item_c2, n),
            0xAEE3_2C3B => self.flags_12_16[1] = t,
            0xE6D0_D9CB => {
                *dirty |= !c_eq_ignore_case(&self.join_filter_mission, text);
                copy_63(&mut self.join_filter_mission, text);
                self.join_filter_mission[63] = 0;
            }
            0xB142_6825 => {
                // The value widened (bytes sign-extended), at most 31 characters.
                let wide = text.iter().map(|&c| c as i8 as u16).take(31);
                *dirty |= !wide.eq(wide_text(profile_name));
            }
            0xBBBE_452B => set(&mut self.brightness, n),
            0xF388_52D1 => {
                *dirty |= globals.dfc365 != t;
                globals.dfc365 = t;
            }
            _ => {}
        }
        println!("[unported] 0x006366C0 options apply, run by the profile item 0x00634A30");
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

/// `_stricmp` of a NUL-terminated field with a string, as far as equality.
fn c_eq_ignore_case(field: &[u8], value: &[u8]) -> bool {
    let a = field.iter().copied().take_while(|&c| c != 0);
    let b = value.iter().copied().take_while(|&c| c != 0);
    a.map(|c| c.to_ascii_lowercase()).eq(b.map(|c| c.to_ascii_lowercase()))
}

/// `strncpy(field, value, 0x3F)`: the first 63 bytes, zero-filled; the last byte of the field is not touched.
fn copy_63(field: &mut [u8; 64], value: &[u8]) {
    let mut src = value.iter().copied().take_while(|&c| c != 0);
    for b in &mut field[..63] {
        *b = src.next().unwrap_or(0);
    }
}

/// The map filter item of `0x00634A30`. Its terminator goes to `+0x20D`, the last byte of the mission filter, not of the
/// map filter (`0x00634C75`).
fn set_filter(dirty: &mut bool, map: &mut [u8; 64], mission: &mut [u8; 64], value: &[u8]) {
    *dirty |= !c_eq_ignore_case(map, value);
    copy_63(map, value);
    mission[63] = 0;
}

/// What [`PlayerProfile::select_save`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveSelect {
    /// Nothing: no such save, or slot -1 while loading is not allowed.
    Nothing,
    /// Slot -1: the shown profile name is refreshed.
    ShowName,
    /// The held slot's buffer was copied into the profile.
    Loaded,
    /// The slot is pending and the profile manager goes to state 3.
    Pending,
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
