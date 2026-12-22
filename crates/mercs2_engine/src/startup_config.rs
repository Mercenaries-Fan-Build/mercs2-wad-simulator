//! The startup config: `FUN_004C2C20` and the line grammar under it (`FUN_00826580` line reader,
//! `FUN_008266A0` parser, `FUN_00826820` lookup, `FUN_008268A0` token, `FUN_00826930` string,
//! `FUN_00826990` integer), run over the exe's three sources in the exe's order (`FUN_004C2190`:
//! `0x4C22FA`, `0x4C23BA`, `0x4C245B`): the baked blob `0xBAF190`, `multiplayer.ini` beside the exe
//! (`0xBB004C`), then the file named on the command line.
//!
//! The record is the exe's own: every value is kept under the address retail stores it at
//! (`Store`), after the same cast, clamp and compare the reader applies. Keys whose consumers the
//! port has are exposed through typed accessors; every other key is held in the record with its
//! store address, the one home a later consumer reads from.
//! Notes: <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/options_config/README.md>

use std::collections::BTreeMap;
use std::path::Path;

use mercs2_formats::hash::pandemic_hash_m2_bytes;
use mercs2_formats::lua_sites::Pattern;

/// The baked blob's length (`0xD36` bytes), and the line it opens with.
pub const BAKED_LEN: usize = 0xD36;
const BAKED_HEAD: &[u8] = b"mcb#DefaultLanguage english \n";

/// The baked blob out of the exe's own image, as retail reads it: `FUN_004C2190` takes it from the image
/// at the address its one site stores (`mov [esp+0x34], imm32` at `0x4C22BD`; `0xBAF190` in the v1.0 layout,
/// `0xBAF180` in v1.1's). The port finds the same bytes by their first line ([`BAKED_HEAD`]) in any
/// section of the exe, and refuses an exe that does not hold exactly one. See [`baked_va`].
pub fn baked_from_exe(exe: &Path) -> Result<Vec<u8>, String> {
    baked_in_exe(exe).map(|(_, blob)| blob)
}

/// The blob's virtual address in the exe, by the same search as [`baked_from_exe`].
pub fn baked_va(exe: &Path) -> Result<u32, String> {
    baked_in_exe(exe).map(|(va, _)| va)
}

fn baked_in_exe(exe: &Path) -> Result<(u32, Vec<u8>), String> {
    let bytes = std::fs::read(exe).map_err(|e| format!("the game's exe {}: {e}", exe.display()))?;
    let image = mercs2_formats::exe_image::Image::from_file(&bytes).map_err(|e| format!("{}: {e}", exe.display()))?;
    let signature = BAKED_HEAD.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ");
    let head = Pattern::parse(&signature).map_err(|e| format!("the baked blob's signature {signature:?}: {e:?}"))?;
    let hits: Vec<u32> = image.sections.iter().flat_map(|s| head.find_all(s.bytes).into_iter().map(move |at| s.va + at as u32)).collect();
    let va = match hits.as_slice() {
        [va] => *va,
        [] => {
            return Err(format!(
                "{}: the startup config's baked blob is not in this exe (its first line {:?} is in no section). Use the Mercenaries2.exe of the retail install (v1.0 or v1.1); if it was modified, restore the original.",
                exe.display(),
                String::from_utf8_lossy(BAKED_HEAD)
            ))
        }
        many => {
            let places: Vec<String> = many.iter().map(|va| format!("{va:#X}")).collect();
            return Err(format!("{}: the baked blob's first line is at {} places ({}), so the blob cannot be told apart. Use the Mercenaries2.exe of the retail install; if it was modified, restore the original.", exe.display(), many.len(), places.join(", ")));
        }
    };
    let blob = image
        .bytes_at(va)
        .and_then(|b| b.get(..BAKED_LEN))
        .ok_or_else(|| format!("{}: the {BAKED_LEN:#X} bytes at {va:#X} are not all in the blob's section. Use the Mercenaries2.exe of the retail install; if it was modified, restore the original.", exe.display()))?
        .to_vec();
    Ok((va, blob))
}

/// Where retail stores a value: the static's address and, for a field of an object a static points
/// at, the field's offset (`[[0x1176018]+0xCD]`, `[[0xDFC2F8]+0x2BD4]`); 0 for a plain static.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Store {
    pub va: u32,
    pub field: u32,
}

const fn at(va: u32) -> Store {
    Store { va, field: 0 }
}

/// A stored value, at the width the exe's `mov` writes.
#[derive(Clone, Debug, PartialEq)]
pub enum Stored {
    Byte(u8),
    Word(u16),
    Dword(u32),
    Float(f32),
    /// A C string (without its NUL).
    Text(Vec<u8>),
}

/// The five cheat bytes at `0x1175F59..0x1175F5D` (keys `demo`, `godmode`, `unkillable`, `infammo`,
/// `showgodmode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheatFlags {
    pub demo: bool,
    pub godmode: bool,
    pub unkillable: bool,
    pub infammo: bool,
    pub show_godmode: bool,
}

/// Values static in the exe that a reader compares or combines before any key sets them. Read from
/// the unpacked exe's `.data` (a running process, so INFERRED to be the static initial value).
const DEFAULT_CAMERA_SHAKE: u8 = 1; // [0xCFE8E7]
const DEFAULT_INTRO_FLAG_AA: u8 = 1; // [0xCFE3AA]
const DEFAULT_PLAY_INTRO_MOVIES: u8 = 1; // [0xCFE3A9]
const DEFAULT_AI_LOD_GATE: f32 = 1.0; // [0x1175E10]
const DEFAULT_AI_RANGE_BASE: f32 = 500.0; // [0xD2D820]

/// `0xB97EEC`, `0xB9B664`, `0xBEACE0`, `0xB977D0`, `0xBBC7EC`.
const HUNDREDTH: f32 = 0.01;
const ONE: f32 = 1.0;
const FIELD_SPAN: f32 = 3500.0;
const AI_BUDGET_MAX: f32 = 30.0;
const AI_LOD_FLOOR: f32 = 0.25;

/// The language names `FUN_00826A10` matches `DefaultLanguage` against (the pointer table at
/// `0xCF281C`).
pub(crate) const LANGUAGES: [&str; 9] = ["english", "spanish", "italian", "french", "german", "japanese", "english_uk", "allcaps", "russian"];

/// The exe's startup config record: everything `FUN_004C2C20` stores, over every source read.
#[derive(Clone, Debug, Default)]
pub struct StartupConfig {
    stores: BTreeMap<Store, Stored>,
    /// The `0xFA0B8DBC` section's `0x76101666` name/float pairs, by name hash (`FUN_008242B0`
    /// index, `FUN_004F2660` append at fewer than `0x7F` entries).
    cooldowns: Vec<(u32, f32)>,
    /// `0x175186C..0x175189A`, the `[framerate]` settings: `0x4F4AA0`'s defaults (the static initializer jumps
    /// there, `0xA78AE0`), then each source's section through `FUN_004F4DB0`.
    frame_rate: mercs2_core::FrameRate,
    /// Each source the exe would skip (`FUN_004C2190`, `0x4C221D`..`0x4C2240`, `0x4C2262`..`0x4C226B`) and
    /// the port skipped, as the line it logged.
    skipped: Vec<String>,
}

impl StartupConfig {
    /// The exe's order over its sources: the baked blob out of `install_dir`'s `Mercenaries2.exe`,
    /// `multiplayer.ini` in `install_dir` if it is there, then `command_line_file` if it names an
    /// existing file. The one error is the exe's refusal (see [`baked_va`]); a source that cannot be read
    /// or parsed is skipped with a logged line ([`Self::skipped`]), as the exe skips it.
    pub fn load(install_dir: &Path, command_line_file: Option<&Path>) -> Result<Self, String> {
        let baked = baked_from_exe(&install_dir.join("Mercenaries2.exe"))?;
        let mut cfg = Self::default();
        cfg.read_source("the baked blob", &baked);
        for path in [Some(install_dir.join("multiplayer.ini")), command_line_file.map(Path::to_path_buf)].into_iter().flatten() {
            match std::fs::read(&path) {
                Ok(bytes) => cfg.read_source(&path.display().to_string(), &bytes),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => cfg.skip(&path.display().to_string(), &format!("it cannot be read: {e}")),
            }
        }
        Ok(cfg)
    }

    /// [`Self::load`] for the install whose `data` folder holds `vz_wad` (where `Mercs2.ini` sits).
    pub fn for_wad(vz_wad: &str, command_line_file: Option<&Path>) -> Result<Self, String> {
        let ini = crate::ini::path(vz_wad)?;
        let install = ini.parent().ok_or_else(|| format!("{} has no folder", ini.display()))?;
        Self::load(install, command_line_file)
    }

    /// `FUN_004C2C20` once per source, in order, on the one record. A source that does not parse is
    /// skipped whole, as [`Self::load`] skips one.
    pub fn from_sources(sources: &[&[u8]]) -> Self {
        let mut cfg = Self::default();
        for (i, source) in sources.iter().enumerate() {
            cfg.read_source(&format!("source {i}"), source);
        }
        cfg
    }

    /// The lines logged for the sources skipped while the record was read.
    pub fn skipped(&self) -> &[String] {
        &self.skipped
    }

    fn read_source(&mut self, what: &str, source: &[u8]) {
        match Parsed::parse(source) {
            Ok(mut parsed) => self.read(&mut parsed),
            Err(why) => self.skip(what, &why),
        }
    }

    /// One logged line for a skipped source: its name, the cause, and what the user can do about it.
    fn skip(&mut self, what: &str, why: &str) {
        let line = format!("[startup config] {what} skipped: {why}. The exe skips a source it cannot read or parse (FUN_004C2190, 0x4C221D..0x4C2240, 0x4C2262..0x4C226B); its keys are not set. Fix or remove the file.");
        eprintln!("{line}");
        self.skipped.push(line);
    }

    pub fn get(&self, va: u32) -> Option<&Stored> {
        self.stores.get(&at(va))
    }

    pub fn field(&self, va: u32, field: u32) -> Option<&Stored> {
        self.stores.get(&Store { va, field })
    }

    pub fn byte(&self, va: u32) -> Option<u8> {
        match self.get(va) {
            Some(Stored::Byte(b)) => Some(*b),
            _ => None,
        }
    }

    pub fn dword(&self, va: u32) -> Option<u32> {
        match self.get(va) {
            Some(Stored::Dword(d)) => Some(*d),
            _ => None,
        }
    }

    pub fn float(&self, va: u32) -> Option<f32> {
        match self.get(va) {
            Some(Stored::Float(f)) => Some(*f),
            _ => None,
        }
    }

    pub fn text(&self, va: u32) -> Option<&[u8]> {
        match self.get(va) {
            Some(Stored::Text(t)) => Some(t),
            _ => None,
        }
    }

    pub fn cooldowns(&self) -> &[(u32, f32)] {
        &self.cooldowns
    }

    /// The `[framerate]` settings the frame clock steps with.
    pub fn frame_rate(&self) -> mercs2_core::FrameRate {
        self.frame_rate
    }

    /// `LevelName` (`0x3D39511C`, buffer `0x1175AB8`): the level the config names. `null` stores an
    /// empty string (`0x4C2F3C`).
    pub fn level_name(&self) -> String {
        String::from_utf8_lossy(self.text(0x1175AB8).unwrap_or_default()).into_owned()
    }

    /// `PlayIntroMovies` (`0xAB638220`, byte `0xCFE3A9`); the exe's static value when no source names
    /// the key.
    pub fn play_intro_movies(&self) -> bool {
        self.byte(0xCFE3A9).unwrap_or(DEFAULT_PLAY_INTRO_MOVIES) != 0
    }

    /// `EnableCameraShake` (`0x3489AC75`, byte `0xCFE8E7`); the exe's static value when no source
    /// names the key.
    pub fn camera_shake_enabled(&self) -> bool {
        self.byte(0xCFE8E7).unwrap_or(DEFAULT_CAMERA_SHAKE) != 0
    }

    /// The cheat bytes (`0x1175F59..0x1175F5D`); a byte no source sets is 0.
    pub fn cheat_flags(&self) -> CheatFlags {
        let flag = |va: u32| self.byte(va).unwrap_or(0) != 0;
        CheatFlags { demo: flag(0x1175F59), godmode: flag(0x1175F5A), unkillable: flag(0x1175F5B), infammo: flag(0x1175F5C), show_godmode: flag(0x1175F5D) }
    }

    fn put(&mut self, va: u32, value: Stored) {
        self.stores.insert(at(va), value);
    }

    /// `FUN_004C2C20`'s body over one parsed source.
    fn read(&mut self, p: &mut Parsed) {
        // The unnamed-section keys, in the exe's order. Stores are written exactly as each `mov` does.
        self.read_global(p);
        if p.enter(0x67D8_2080) {
            self.read_pcwin(p);
        }
        if p.enter(0xFA0B_8DBC) {
            self.read_cooldowns(p);
        }
        // `FUN_00630B70(this)` runs here in the exe; its keys belong to that function.
        if let Some(mut t) = p.lookup(0xC094_E545, 0) {
            self.store_flag(&mut t, 0xCFB962);
        }
        if p.enter(0xD8E2_2F36) {
            self.read_debug(p);
        }
        if p.enter(0x6052_94C4) {
            if let Some(mut t) = p.lookup(0x5A1C_EAF5, 0) {
                self.store_int_as_float(&mut t, 0xD28A80);
            }
            if let Some(mut t) = p.lookup(0x64E5_0D97, 0) {
                self.store_int_as_float(&mut t, 0xD28A84);
            }
        }
        // Sections whose bodies are other subsystems' readers (`FUN_005A16B0` script, `0x280344A1`,
        // `FUN_00693680` animation, `FUN_006CEB50` Network, `FUN_006B4100`, `FUN_006C7E50` massive,
        // `FUN_0050C620`, `FUN_004F4DB0` framerate): the exe moves the current section there.
        p.enter(0x4249_8680);
        p.enter(0x2803_44A1);
        if p.enter(0xFB31_F1EF) {
            // `0x4C448B`: `comiss 0.25, [0x1175E10]; jb`.
            let gate = self.float(0x1175E10).unwrap_or(DEFAULT_AI_LOD_GATE);
            if !(AI_LOD_FLOOR < gate || gate.is_nan()) {
                self.put(0x1175E14, Stored::Float(ONE));
                self.put(0x1175E18, Stored::Float(ONE));
            }
            self.put(0x1175E10, Stored::Float(ONE));
        }
        for section in [0x1816_6555, 0x2B9C_6A3D, 0xCAC0_5101, 0x4948_83A5, 0xAFA2_4EB6] {
            p.enter(section);
        }
        // `[framerate]` (`0x4C4670..0x4C46A2`).
        if p.enter(0xE9ED_324A) {
            self.read_framerate(p);
        }
        if p.enter(0xFB31_F1EF) {
            if let Some(mut t) = p.lookup(0xC2A4_28B5, 0) {
                // `0x4C4703`: clamp to 0..30, the stored value is the float itself in between.
                let v = t.float();
                let stored = if 0.0 > v {
                    0.0
                } else if v > AI_BUDGET_MAX {
                    AI_BUDGET_MAX
                } else {
                    v
                };
                self.put(0xD17A88, Stored::Float(stored));
            }
        }
        if p.enter(0x8BB3_DF94) {
            if let Some(mut t) = p.lookup(0xD050_CC47, 0) {
                self.store_dword(&mut t, 0xD1B28C);
            }
            if let Some(mut t) = p.lookup(0xFA4A_91D0, 0) {
                self.store_dword(&mut t, 0xD1BE1C);
            }
        }
    }

    fn read_global(&mut self, p: &mut Parsed) {
        if let Some(mut t) = p.lookup(0x6145_A5CF, 0) {
            self.store_dword(&mut t, 0x1175C4C);
        }
        for (hash, va) in [(0x40B3_9AC0, 0x1175F5A), (0x4299_D698, 0x1175F5B), (0xF2E4_4D84, 0x1175F5C), (0xE79B_0021, 0x1175F5D), (0x6EB8_B167, 0x1175A7F), (0x64CB_1EBE, 0x1175C58), (0x949A_9B14, 0x1175F59)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_flag(&mut t, va);
            }
        }
        if let Some(mut t) = p.lookup(0x1A7E_2E03, 0) {
            self.store_dword(&mut t, 0x1175C60);
        }
        if let Some(mut t) = p.lookup(0x263A_72E8, 0) {
            self.store_dword(&mut t, 0x1175C64);
        }
        if let Some(mut t) = p.lookup(0xEA7D_FC85, 0) {
            let h = t.string_hash();
            self.put(0x1175C68, Stored::Dword(h));
        }
        if let Some(mut t) = p.lookup(0x9D1B_9109, 0) {
            self.store_flag(&mut t, 0x1175D28);
        }
        if let Some(mut t) = p.lookup(0xAD83_1DC7, 0) {
            let v = t.int() != 0;
            self.stores.insert(Store { va: 0x1176018, field: 0xCD }, Stored::Byte(v as u8));
        }
        if let Some(mut t) = p.lookup(0x5A7D_738E, 0) {
            self.store_flag(&mut t, 0xED1D0D);
        }
        if let Some(mut t) = p.lookup(0x7C89_24A4, 0) {
            self.store_dword(&mut t, 0xED2254);
        }
        if let Some(mut t) = p.lookup(0xC13F_3DE2, 0) {
            // `FUN_00826A10`: `_stricmp` over the nine names; a match stores the index at `0xCF255C`
            // and the name's hash at `0x1176348`.
            let name = t.string_or_empty();
            if let Some(i) = LANGUAGES.iter().position(|l| l.as_bytes().eq_ignore_ascii_case(&name)) {
                self.put(0xCF255C, Stored::Dword(i as u32));
                self.put(0x1176348, Stored::Dword(pandemic_hash_m2_bytes(LANGUAGES[i].as_bytes())));
            }
        }
        if let Some(mut t) = p.lookup(0xB23E_A0A2, 0) {
            // `0x4C2EB2`: no value token -> no store; else store when `> 0.0`.
            if let Some(v) = t.float_token() {
                if v > 0.0 {
                    self.put(0xD17B04, Stored::Float(v));
                }
            }
        }
        if let Some(mut t) = p.lookup(0x733E_562A, 0) {
            self.store_flag(&mut t, 0x1175F5E);
        }
        if let Some(mut t) = p.lookup(0x3D39_511C, 0) {
            let mut name = t.string(0x40);
            if name.eq_ignore_ascii_case(b"null") {
                name.clear();
            }
            self.put(0x1175AB8, Stored::Text(name.clone()));
            self.put(0x1175AF8, Stored::Text(name.clone()));
            if self.byte(0x1175AB6).unwrap_or(0) == 0 {
                self.put(0x1175B78, Stored::Text(name.clone()));
                self.put(0x1175BB8, Stored::Text(name));
            }
        }
        if let Some(mut t) = p.lookup(0x9D5D_2D40, 0) {
            self.store_dword(&mut t, 0x1175BF8);
        }
        if let Some(mut t) = p.lookup(0xEDB8_0550, 0) {
            self.store_flag(&mut t, 0x1175BFC);
        }
        if let Some(mut t) = p.lookup(0x4A1F_3A29, 0) {
            self.store_flag(&mut t, 0x1175BFD);
        }
        if let Some(mut t) = p.lookup(0xB346_D6E9, 0) {
            let s = t.string(0x40);
            self.put(0x1175B38, Stored::Text(s));
            self.put(0x1175B77, Stored::Byte(0));
        }
        if let Some(mut t) = p.lookup(0x5510_1C49, 0) {
            self.store_flag(&mut t, 0x1175C02);
        }
        if let Some(mut t) = p.lookup(0xE6DD_124E, 0) {
            self.store_flag(&mut t, 0x1175C03);
        }
        if let Some(mut t) = p.lookup(0xF0F5_9C9B, 0) {
            let s = t.string(0x80);
            self.put(0xD28A00, Stored::Text(s));
        }
        if let Some(mut t) = p.lookup(0xCE13_A8B0, 0) {
            let s = t.string(0x20);
            self.put(0x1175C08, Stored::Text(s));
        }
        if let Some(mut t) = p.lookup(0x7C6E_881D, 0) {
            let v = t.float() * HUNDREDTH;
            self.put(0xD289FC, Stored::Float(v));
        }
        if let Some(mut t) = p.lookup(0xAB63_8220, 0) {
            self.store_flag(&mut t, 0xCFE3A9);
        }
        if let Some(mut t) = p.lookup(0x653F_888E, 0) {
            self.store_flag(&mut t, 0xCFE3AA);
        }
        let aa = self.byte(0xCFE3AA).unwrap_or(DEFAULT_INTRO_FLAG_AA);
        self.put(0x1175A7C, Stored::Byte((aa == 0) as u8));
        if let Some(mut t) = p.lookup(0x51C1_A544, 0) {
            self.store_float(&mut t, 0xD1BE20);
        }
    }

    fn read_pcwin(&mut self, p: &mut Parsed) {
        if let Some(mut t) = p.lookup(0xFF45_33E5, 0) {
            self.store_flag(&mut t, 0x1175C37);
        }
        for (hash, va) in [(0x3777_AA44, 0xD289F0), (0x8D48_B9BD, 0xD289F4), (0x6B64_E3A7, 0x1175AA0)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_dword(&mut t, va);
            }
        }
        if let Some(mut t) = p.lookup(0x0A58_8BF7, 0) {
            let v = t.float();
            self.stores.insert(Store { va: 0xDFC2F8, field: 0x2BD4 }, Stored::Float(v));
        }
        if let Some(mut t) = p.lookup(0x62C1_92D1, 0) {
            self.store_flag(&mut t, 0x1175A8F);
        }
        // `FullScreen` (name at `0xBB0074`): `>= 1`, signed.
        if let Some(mut t) = p.lookup(pandemic_hash_m2_bytes(b"FullScreen"), 0) {
            let v = t.int() >= 1;
            self.put(0x1175C2A, Stored::Byte(v as u8));
        }
        if self.byte(0x1175A8F).unwrap_or(0) != 0 {
            if let Some(mut t) = p.lookup(0x04A2_4C72, 0) {
                let h = t.string_hash();
                self.put(0xD289EC, Stored::Dword(h));
            }
        }
        for (hash, va) in [(0x074C_2CFD, 0x1175AA4), (0x60CE_2FAD, 0x1175AA8), (0xC11A_0F5C, 0x1175AAC)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_dword(&mut t, va);
            }
        }
        for (hash, va) in [(0x91AA_DD84, 0x1175AB5), (0xB353_AA9C, 0x1175C57), (0x5784_CD45, 0xDF67F4), (0x7C70_0080, 0xDF67F5)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_flag(&mut t, va);
            }
        }
        if let Some(mut t) = p.lookup(0x21C3_DCBE, 0) {
            self.store_float(&mut t, 0xDF6804);
        }
        for (hash, va) in [(0x285C_20B3, 0xCFE887), (0x3489_AC75, 0xCFE8E7)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_flag(&mut t, va);
            }
        }
        if let Some(mut t) = p.lookup(0xF25D_0404, 0) {
            self.store_int_as_float(&mut t, 0x1175C44);
        }
        if let Some(mut t) = p.lookup(0x46E7_C43A, 0) {
            let v = t.int().clamp(0, 2);
            self.put(0xDF67FC, Stored::Dword(v as u32));
        }
        if let Some(mut t) = p.lookup(0x32BF_B0AA, 0) {
            let v = t.int();
            self.put(0xDF6800, Stored::Word(v as u16));
        }
        if let Some(mut t) = p.lookup(0x1E7F_1624, 0) {
            // `0x4C358D`: below 0 -> 0, above 1.0 -> 1.0, else the float (NaN passes).
            let v = t.float();
            let stored = if 0.0 > v {
                0.0
            } else if v > ONE {
                ONE
            } else {
                v
            };
            self.put(0xDF67F8, Stored::Float(stored));
        }
        if let Some(mut t) = p.lookup(0x4AC4_03BF, 0) {
            // `BasePath`: the token copied to `0xED2010` and `0xED1F10` (`FUN_008274A0` fills
            // `0x1176358`).
            let s = t.string_or_empty();
            self.put(0xED2010, Stored::Text(s.clone()));
            self.put(0xED1F10, Stored::Text(s));
        }
        for (hash, va) in [(0x9CBC_B536, 0xD05F34), (0xA7D3_FA58, 0xD071FC)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_float(&mut t, va);
            }
        }
        for (hash, va) in [(0x5C17_DBB7, 0x117605F), (0x74DF_DC0A, 0x1175A8E)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_flag(&mut t, va);
            }
        }
        for (hash, va) in [(0x73FA_C7CA, 0x1175C3C), (0x48D5_2998, 0x1175C40)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_dword(&mut t, va);
            }
        }
        if let Some(mut t) = p.lookup(0x6D0C_FD21, 0) {
            let v = t.int();
            self.put(0x1175C36, Stored::Byte(v as u8));
        }
        if let Some(mut t) = p.lookup(0xF860_7E7A, 0) {
            // `0x4C376F`: unsigned `>= 0x1E` stores `0x1E`.
            let v = t.int() as u32;
            self.put(0xD28CAC, Stored::Dword(if v >= 0x1E { 0x1E } else { v }));
        }
        if let Some(mut t) = p.lookup(0xBEF0_07D6, 0) {
            self.store_flag(&mut t, 0x1175C56);
        }
    }

    fn read_cooldowns(&mut self, p: &mut Parsed) {
        let mut nth = 0;
        while let Some(mut t) = p.lookup(0x7610_1666, nth) {
            // The name token is cut to 255 bytes; its hash keys the table, the next token is the float.
            let mut name = t.string_or_empty();
            name.truncate(0xFF);
            let hash = pandemic_hash_m2_bytes(&name);
            let v = t.float();
            if let Some(slot) = self.cooldowns.iter_mut().find(|(h, _)| *h == hash) {
                slot.1 = v;
            } else if self.cooldowns.len() < 0x7F {
                self.cooldowns.push((hash, v));
            }
            nth += 1;
        }
    }

    fn read_debug(&mut self, p: &mut Parsed) {
        for (hash, va) in [
            (0x9075_F719, 0xCFE0F2),
            (0xA48B_82A7, 0x1175C01),
        ] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_flag(&mut t, va);
            }
        }
        if let Some(mut t) = p.lookup(0xBB54_15DD, 0) {
            let h = t.string_hash();
            self.put(0xD26414, Stored::Dword(h));
        }
        for (hash, va) in [(0x86BE_3198, 0xCFE3AB), (0x1561_CD1E, 0x1175AB7), (0xF064_914B, 0x1175C04), (0x56B6_AAA9, 0x1175C05), (0xE95C_1575, 0x1175C35)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_flag(&mut t, va);
            }
        }
        for (hash, va) in [(0x9905_0F3C, 0x1175AB0), (0xEB53_DEAF, 0xD289F8)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_dword(&mut t, va);
            }
        }
        if let Some(mut t) = p.lookup(0xAC64_D154, 0) {
            self.store_flag(&mut t, 0x1175AB4);
        }
        if let Some(mut t) = p.lookup(0xD07F_8898, 0) {
            let v = t.int() == 0;
            self.put(0xCFB963, Stored::Byte(v as u8));
        }
        if let Some(mut t) = p.lookup(0x92D6_C07F, 0) {
            // Read, the value discarded (`0x4C3B5D`).
            t.int();
        }
        for (hash, va) in [(0xC4E6_BC94, 0xCFE0F3), (0x62DB_6E89, 0x1175C2B), (0x74EB_1432, 0xCF281A)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_flag(&mut t, va);
            }
        }
        for (hash, va) in [(0x0C0E_132D, 0xD28A88), (0x2D55_64A4, 0xD28B90)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_int_as_float(&mut t, va);
            }
        }
        // The next two hand the integer to `FUN_004E79D0` with `edi` = `0x144F218` / `0x1450010`.
        for (hash, va) in [(0x244B_E2C5, 0x144F218), (0xD3FC_FEE9, 0x1450010)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_dword(&mut t, va);
            }
        }
        if let Some(mut t) = p.lookup(0x1AF6_4C98, 0) {
            let v = t.int().wrapping_rem(3);
            self.put(0xD1E400, Stored::Dword(v as u32));
        }
        for (hash, va) in [(0x206D_2135, 0xCFD442), (0x6928_9E35, 0xCFDD19), (0xBBBF_3970, 0x1175D13), (0x69E6_DC24, 0x1175D12), (0xC5A1_647A, 0x1175C59)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_flag(&mut t, va);
            }
        }
        for (hash, va) in [(0xF5BF_2167, 0xDD1814), (0x4D74_EB9C, 0xD1E408), (0xA739_C2A5, 0xD1E418), (0xA2BA_992F, 0xD1E404)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                let v = t.float();
                self.put(va, Stored::Float(v * v));
            }
        }
        if let Some(mut t) = p.lookup(0x26A5_92BC, 0) {
            let v = t.int().clamp(-1, 3);
            self.put(0xD1E41C, Stored::Dword(v as u32));
        }
        for (hash, va) in [(0x297D_0D16, 0xD1E3F4), (0x5683_6ED9, 0xD1E3F8)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_dword(&mut t, va);
            }
        }
        if let Some(mut t) = p.lookup(0xD234_CF9E, 0) {
            let v = t.int() != 0;
            self.put(0xD1E420, Stored::Dword(v as u32));
        }
        if let Some(mut t) = p.lookup(0x1629_EBFF, 0) {
            let v = t.int().clamp(0, 100);
            self.put(0xD1E424, Stored::Dword(v as u32));
        }
        if let Some(mut t) = p.lookup(0x93F4_E0AD, 0) {
            // `0x4C3F56`: the float clamped to 0..1, x 3500.0 + `[0xD2D820]`.
            let v = t.float();
            let unit = if 0.0 > v { 0.0 } else if ONE < v { ONE } else { v };
            let base = self.float(0xD2D820).unwrap_or(DEFAULT_AI_RANGE_BASE);
            self.put(0xD1E428, Stored::Float(unit * FIELD_SPAN + base));
        }
        // `0xFA1B0E16`: a name hash picks 2, 1 or 3 (and clears three bytes); anything else, or no key, is 0.
        let mode = match p.lookup(0xFA1B_0E16, 0) {
            Some(mut t) => {
                let h = t.string_hash();
                match h {
                    0x4D1B_F212 => 2,
                    0x7CA8_B0B2 => 1,
                    0xC69F_9AED => 3,
                    _ => 0,
                }
            }
            None => 0,
        };
        self.put(0x1175C6C, Stored::Dword(mode));
        if mode != 0 {
            self.put(0x1175AB5, Stored::Byte(0));
            self.put(0xDF67F5, Stored::Byte(0));
            self.put(0xD02173, Stored::Byte(0));
        }
        for (hash, va) in [
            (0x9EF5_389D, 0x1175A8C),
            (0x58E7_8C14, 0x1175C06),
            (0x5FF8_1A2D, 0x1175C28),
            (0x7E7C_ACD7, 0x1175C29),
            (0x4D2B_DE43, 0x1175C07),
            (0x041D_1BBA, 0x1175C34),
        ] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_flag(&mut t, va);
            }
        }
        if let Some(mut t) = p.lookup(0x3CE9_D2DA, 0) {
            self.store_dword(&mut t, 0x1175C38);
        }
        if let Some(mut t) = p.lookup(0xE926_6013, 0) {
            self.store_flag(&mut t, 0x1175C5C);
        }
        if let Some(mut t) = p.lookup(0x8C36_3AD4, 0) {
            self.store_flag(&mut t, 0x1175C5A);
        }
        if let Some(mut t) = p.lookup(0xC574_0A3F, 0) {
            self.store_flag(&mut t, 0x1175C5B);
        }
        if self.byte(0x1175C5B).unwrap_or(0) != 0 {
            self.put(0x1175C5A, Stored::Byte(0));
        } else if self.byte(0x1175C5A).unwrap_or(0) != 0 {
            // `0x4C4196`: `[0x1175A6C] = 0`, then `FUN_0096DAD0` and `[[0xED565C]+0x3FE05] = 0`.
            self.put(0x1175A6C, Stored::Dword(0));
        }
        if let Some(mut t) = p.lookup(0xCC9E_DB62, 0) {
            let s = t.string(0x100);
            self.put(0xD28A90, Stored::Text(s));
            self.put(0x1175C5D, Stored::Byte(1));
        }
        for (hash, va) in [(0x7877_3C81, 0xD02172), (0xC89D_BE2E, 0x1175029), (0xBEDE_9117, 0xD00692), (0xC346_9044, 0xD025E1)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_flag(&mut t, va);
            }
        }
        if let Some(mut t) = p.lookup(0xD581_A7EB, 0) {
            let v = t.int() == 0;
            self.put(0xD00E87, Stored::Byte(v as u8));
        }
        if let Some(mut t) = p.lookup(0xFFD9_5D23, 0) {
            if t.int() != 0 {
                self.put(0xD2E804, Stored::Dword(0));
            }
        }
        for (hash, va) in [(0xC782_E118, 0x1176052), (0x8032_AF4F, 0xCFB589), (0x80EA_6BDE, 0x1175D40)] {
            if let Some(mut t) = p.lookup(hash, 0) {
                self.store_flag(&mut t, va);
            }
        }
    }

    /// `FUN_004F4DB0`, the `[framerate]` reader, into `0x175186C..0x175189A`. A `Preset` it knows (`_stricmp`,
    /// `[0xB052D8]`) resets the settings to its own (`0x4F53B0`) and ends the reader.
    fn read_framerate(&mut self, p: &mut Parsed) {
        const ADAPTIVE: &[u8] = b"Adaptive Framerate"; // 0xBB1500
        const VARIABLE: &[u8] = b"Variable Framerate"; // 0xBB1514
        const HYBRID: &[u8] = b"Hybrid Framerate"; // 0xBB1528
        if let Some(mut t) = p.lookup(0xFC70_DCDC, 0) {
            let name = t.string(0x100);
            if let Some(i) = mercs2_core::FrameRate::PRESETS.iter().position(|n| n.as_bytes().eq_ignore_ascii_case(&name)) {
                self.frame_rate = mercs2_core::FrameRate::preset(i as i32 + 1);
                return;
            }
        }
        let f = &mut self.frame_rate;
        if let Some(mut t) = p.lookup(0x5F7D_3D47, 0) {
            let name = t.string(0x100);
            if name.eq_ignore_ascii_case(ADAPTIVE) {
                f.mode = 1;
            } else if name.eq_ignore_ascii_case(VARIABLE) {
                f.mode = 0;
            } else if name.eq_ignore_ascii_case(HYBRID) {
                f.mode = 2;
            }
        }
        if let Some(mut t) = p.lookup(0xC5B9_1DDA, 0) {
            let name = t.string(0x100);
            if name.eq_ignore_ascii_case(ADAPTIVE) {
                f.net_mode = 1;
            }
            if name.eq_ignore_ascii_case(HYBRID) {
                f.net_mode = 2;
            }
        }
        let steps = |t: &mut Tokens| t.int().clamp(1, 6);
        if let Some(mut t) = p.lookup(0xBDCA_C78A, 0) {
            f.rate = t.float();
        }
        if let Some(mut t) = p.lookup(0xF752_EA8F, 0) {
            f.net_max_steps = steps(&mut t);
        }
        if let Some(mut t) = p.lookup(0x0123_92F9, 0) {
            f.net_min_steps = steps(&mut t);
        }
        if let Some(mut t) = p.lookup(0x4866_A2A1, 0) {
            f.net_max_steps = steps(&mut t);
        }
        if let Some(mut t) = p.lookup(0x4AF3_DD27, 0) {
            f.net_min_steps = steps(&mut t);
        }
        if let Some(mut t) = p.lookup(0x0867_7CC6, 0) {
            f.max_steps = steps(&mut t);
        }
        if let Some(mut t) = p.lookup(0x3634_9378, 0) {
            f.min_steps = steps(&mut t);
        }
        if let Some(mut t) = p.lookup(0x4DC1_DA13, 0) {
            f.b898 = t.int() != 0;
        }
        if let Some(mut t) = p.lookup(0x008D_8B68, 0) {
            f.no_wait = t.int() != 0;
        }
        if let Some(mut t) = p.lookup(0xCAFC_E4F8, 0) {
            f.wait_down = t.float();
        }
        if let Some(mut t) = p.lookup(0x1E68_D02F, 0) {
            f.wait_up = t.float();
        }
        if let Some(mut t) = p.lookup(0x6E8D_7A03, 0) {
            f.margin_down = t.float();
        }
        if let Some(mut t) = p.lookup(0x11C4_080B, 0) {
            f.margin_up = t.float();
        }
        if let Some(mut t) = p.lookup(0x452C_02FA, 0) {
            f.strict = t.int() != 0;
        }
        f.clamp();
    }

    /// `FUN_00826990`, then `setne`.
    fn store_flag(&mut self, t: &mut Tokens, va: u32) {
        let v = t.int() != 0;
        self.put(va, Stored::Byte(v as u8));
    }

    /// `FUN_00826990`, stored as the dword.
    fn store_dword(&mut self, t: &mut Tokens, va: u32) {
        let v = t.int();
        self.put(va, Stored::Dword(v as u32));
    }

    /// `FUN_00826990`, `cvtsi2ss`.
    fn store_int_as_float(&mut self, t: &mut Tokens, va: u32) {
        let v = t.int();
        self.put(va, Stored::Float(v as f32));
    }

    /// `FUN_008268A0` then `atof`; no token is 0.0.
    fn store_float(&mut self, t: &mut Tokens, va: u32) {
        let v = t.float();
        self.put(va, Stored::Float(v));
    }
}

/// One source after `FUN_008266A0`: `(name hash, line start)` per entry, a section marker where the
/// start is `None`; and the current section's first entry (`[this+0]`).
struct Parsed<'a> {
    data: &'a [u8],
    entries: Vec<(u32, Option<usize>)>,
    current: usize,
}

/// `FUN_00826580` on `data` at `*pos`: leading bytes `<= 0x20` (signed) skipped, then up to LF or CR.
/// `None` when no byte was kept. A line of `0x400` bytes or more overruns the reader's buffer onto
/// the stream pointer at `+0x418`, which retail does not survive.
fn read_line(data: &[u8], pos: &mut usize) -> Result<Option<Vec<u8>>, String> {
    let mut line = Vec::new();
    if *pos < data.len() {
        let mut byte = data[*pos];
        *pos += 1;
        while (byte as i8) <= 0x20 && *pos < data.len() {
            byte = data[*pos];
            *pos += 1;
        }
        // At the end of the data with a byte still `<= 0x20` the exe keeps that byte (unless LF/CR).
        while byte != b'\n' && byte != b'\r' {
            line.push(byte);
            if line.len() >= 0x400 {
                return Err("FUN_00826580 (0x826580): a config line of 0x400 bytes or more overruns the line buffer onto the stream pointer".to_string());
            }
            if *pos >= data.len() {
                break;
            }
            byte = data[*pos];
            *pos += 1;
            if byte == b'\n' {
                break;
            }
        }
    }
    Ok(if line.is_empty() { None } else { Some(line) })
}

impl<'a> Parsed<'a> {
    /// `FUN_008266A0`.
    fn parse(data: &'a [u8]) -> Result<Self, String> {
        let mut entries = Vec::new();
        let mut pos = 0usize;
        loop {
            let start = pos;
            let Some(line) = read_line(data, &mut pos)? else { break };
            let first = line[0];
            if first == b'[' {
                let name: Vec<u8> = line[1..].iter().copied().take_while(|b| (*b as i8) > 0x20 && *b != b']').collect();
                entries.push((pandemic_hash_m2_bytes(&name), None));
            } else if first.is_ascii_alphabetic() || first == b'_' {
                let token: Vec<u8> = line.iter().copied().take_while(|b| (*b as i8) > 0x20).collect();
                entries.push((pandemic_hash_m2_bytes(&token), Some(start)));
            }
        }
        entries.push((0, None));
        Ok(Self { data, entries, current: 0 })
    }

    /// `0x4C31B1` and its twins: the first section marker named `hash`, anywhere; the current
    /// section becomes the entry after it. Absent: the current section is left as it is.
    fn enter(&mut self, hash: u32) -> bool {
        match self.entries.iter().position(|(h, pos)| pos.is_none() && *h == hash) {
            Some(i) => {
                self.current = i + 1;
                true
            }
            None => false,
        }
    }

    /// `FUN_00826820`: the `skip`-th (0 = first) key `hash` in the current section, ahead of the next
    /// marker; its line re-read, the key token consumed.
    fn lookup(&mut self, hash: u32, skip: u32) -> Option<Tokens> {
        let mut remaining = skip;
        for &(h, pos) in &self.entries[self.current..] {
            let Some(start) = pos else { return None };
            if h != hash {
                continue;
            }
            if remaining == 0 {
                let mut at = start;
                // The same bytes `parse` read; it already refused an overlong line.
                let line = read_line(self.data, &mut at).ok().flatten()?;
                let mut tokens = Tokens::new(line);
                tokens.next();
                return Some(tokens);
            }
            remaining -= 1;
        }
        None
    }
}

/// A line with its cursor, `FUN_008268A0`'s object: the buffer (NUL-terminated) and the position.
struct Tokens {
    buf: Vec<u8>,
    pos: usize,
}

impl Tokens {
    fn new(mut line: Vec<u8>) -> Self {
        line.push(0);
        Self { buf: line, pos: 0 }
    }

    /// `FUN_008268A0`: the next token's start, `None` at the end of the line. Quoted tokens run to the
    /// closing quote; others to the next byte `<= 0x20`. The byte ending the token becomes a NUL.
    fn next(&mut self) -> Option<usize> {
        // The line's length (`FUN_008268A0` bounds by its `+8` word): `new`'s NUL is not part of the line.
        let n = self.buf.len() - 1;
        while self.pos < n && (self.buf[self.pos] as i8) <= 0x20 {
            self.pos += 1;
        }
        if self.pos >= n {
            return None;
        }
        let first = self.pos;
        self.pos += 1;
        let start;
        if self.buf[first] == b'"' {
            start = first + 1;
            while self.pos < n && self.buf[self.pos] != b'"' {
                self.pos += 1;
            }
        } else {
            start = first;
            while self.pos < n && (self.buf[self.pos] as i8) > 0x20 {
                self.pos += 1;
            }
        }
        if self.pos < n {
            self.buf[self.pos] = 0;
            self.pos += 1;
        }
        Some(start)
    }

    fn c_string(&self, start: usize) -> &[u8] {
        let end = self.buf[start..].iter().position(|b| *b == 0).map_or(self.buf.len(), |i| start + i);
        &self.buf[start..end]
    }

    /// `FUN_00826990`: the next token as `strtol(token, &end, 0)`, `K`/`k` x 1024 and `M`/`m` x
    /// 1048576 by the byte at `end`; no token is 0.
    fn int(&mut self) -> i32 {
        let Some(start) = self.next() else { return 0 };
        let (value, end) = strtol0(&self.buf, start);
        match self.buf.get(end).copied().unwrap_or(0) {
            b'K' | b'k' => value.wrapping_shl(10),
            b'M' | b'm' => value.wrapping_shl(20),
            _ => value,
        }
    }

    /// `FUN_008268A0` then `atof`; no token is 0.0.
    fn float(&mut self) -> f32 {
        self.float_token().unwrap_or(0.0)
    }

    fn float_token(&mut self) -> Option<f32> {
        let start = self.next()?;
        Some(atof(self.c_string(start)) as f32)
    }

    /// `FUN_00826930`: the next token copied into a buffer of `size` bytes (so at most `size - 1`
    /// characters); no token is the empty string.
    fn string(&mut self, size: usize) -> Vec<u8> {
        let mut s = self.string_or_empty();
        s.truncate(size - 1);
        s
    }

    /// `FUN_008268A0`; no token is the empty string at `0xBA8B09`.
    fn string_or_empty(&mut self) -> Vec<u8> {
        match self.next() {
            Some(start) => self.c_string(start).to_vec(),
            None => Vec::new(),
        }
    }

    /// `FUN_008268A0` then `FUN_00824270` on the token (the empty string hashes to 0).
    fn string_hash(&mut self) -> u32 {
        pandemic_hash_m2_bytes(&self.string_or_empty())
    }
}

/// C `strtol(s, &end, 0)` on the NUL-terminated bytes at `buf[start..]`: the value (saturated to the
/// 32-bit `long`) and the index of `end`.
fn strtol0(buf: &[u8], start: usize) -> (i32, usize) {
    let byte = |i: usize| buf.get(i).copied().unwrap_or(0);
    let mut i = start;
    while matches!(byte(i), b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r') {
        i += 1;
    }
    let negative = byte(i) == b'-';
    if matches!(byte(i), b'-' | b'+') {
        i += 1;
    }
    let (radix, digits_from) = if byte(i) == b'0' && matches!(byte(i + 1), b'x' | b'X') && byte(i + 2).is_ascii_hexdigit() {
        (16u64, i + 2)
    } else if byte(i) == b'0' {
        (8, i)
    } else {
        (10, i)
    };
    let mut j = digits_from;
    let mut magnitude: u64 = 0;
    while let Some(d) = (byte(j) as char).to_digit(radix as u32) {
        magnitude = magnitude.saturating_mul(radix).saturating_add(u64::from(d));
        j += 1;
    }
    if j == digits_from && !(radix == 8 && byte(i) == b'0') {
        return (0, start);
    }
    let value = if negative {
        i32::try_from(-i128::from(magnitude)).unwrap_or(i32::MIN)
    } else {
        i32::try_from(magnitude).unwrap_or(i32::MAX)
    };
    (value, j)
}

/// C `atof` on a NUL-free byte string: the longest decimal prefix (`[ws][sign]digits[.digits][e[sign]digits]`).
fn atof(s: &[u8]) -> f64 {
    let byte = |i: usize| s.get(i).copied().unwrap_or(0);
    let mut i = 0;
    while matches!(byte(i), b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r') {
        i += 1;
    }
    let from = i;
    if matches!(byte(i), b'-' | b'+') {
        i += 1;
    }
    let mut digits = 0;
    while byte(i).is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if byte(i) == b'.' {
        i += 1;
        while byte(i).is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return 0.0;
    }
    if matches!(byte(i), b'e' | b'E') {
        let mut k = i + 1;
        if matches!(byte(k), b'-' | b'+') {
            k += 1;
        }
        if byte(k).is_ascii_digit() {
            while byte(k).is_ascii_digit() {
                k += 1;
            }
            i = k;
        }
    }
    std::str::from_utf8(&s[from..i]).ok().and_then(|t| t.parse::<f64>().ok()).unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(text: &str) -> StartupConfig {
        StartupConfig::from_sources(&[text.as_bytes()])
    }

    /// The first source's shape: its first line's key is the whole `mcb#DefaultLanguage`.
    const FIRST: &[u8] = b"mcb#DefaultLanguage english \nLevelName first_level \nPlayIntroMovies 1 \n";

    #[test]
    fn an_exe_that_is_not_there_is_an_error_naming_its_path() {
        let path = std::env::temp_dir().join("mercs2_startup_config_no_such_exe.exe");
        let e = baked_from_exe(&path).unwrap_err();
        assert!(e.contains("mercs2_startup_config_no_such_exe.exe"), "{e}");
    }

    #[test]
    fn an_exe_without_the_baked_head_is_refused_by_name() {
        let path = std::env::temp_dir().join("mercs2_startup_config_unknown_build.exe");
        std::fs::write(&path, b"MZ not a known build").unwrap();
        let e = baked_from_exe(&path).unwrap_err();
        assert!(e.contains("mercs2_startup_config_unknown_build.exe"), "{e}");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn key_names_hash_to_the_constants_the_exe_pushes() {
        let h = |s: &str| pandemic_hash_m2_bytes(s.as_bytes());
        assert_eq!(h("LevelName"), 0x3D39_511C);
        assert_eq!(h("PlayIntroMovies"), 0xAB63_8220);
        assert_eq!(h("EnableCameraShake"), 0x3489_AC75);
        assert_eq!(h("godmode"), 0x40B3_9AC0);
        assert_eq!(h("unkillable"), 0x4299_D698);
        assert_eq!(h("infammo"), 0xF2E4_4D84);
        assert_eq!(h("showgodmode"), 0xE79B_0021);
        assert_eq!(h("demo"), 0x949A_9B14);
        assert_eq!(h("DefaultLanguage"), 0xC13F_3DE2);
        assert_eq!(h("pcwin"), 0x67D8_2080);
        assert_eq!(h("Debug"), 0xD8E2_2F36);
        assert_eq!(h("PDAMap"), 0x6052_94C4);
        assert_eq!(h("AI"), 0xFB31_F1EF);
        assert_eq!(h("Cooldown"), 0x7610_1666);
    }

    #[test]
    fn the_first_source_sets_the_level_and_the_intro_movies() {
        let c = StartupConfig::from_sources(&[FIRST]);
        assert_eq!(c.level_name(), "first_level");
        assert!(c.play_intro_movies());
        assert_eq!(c.byte(0xCFE3A9), Some(1));
    }

    #[test]
    fn the_mcb_prefixed_default_language_key_never_matches() {
        // The first line is `mcb#DefaultLanguage english`: the key is the whole `mcb#DefaultLanguage`.
        let c = StartupConfig::from_sources(&[FIRST]);
        assert_eq!(c.get(0xCF255C), None);
        assert_eq!(c.get(0x1176348), None);
        let fixed = cfg("DefaultLanguage german\n");
        assert_eq!(fixed.dword(0xCF255C), Some(4));
    }

    #[test]
    fn later_sources_override_earlier_ones() {
        let c = StartupConfig::from_sources(&[FIRST, b"LevelName dlc01\n", b"PlayIntroMovies 0\n"]);
        assert_eq!(c.level_name(), "dlc01");
        assert!(!c.play_intro_movies());
    }

    #[test]
    fn level_name_null_is_empty_and_is_cut_to_63_characters() {
        assert_eq!(cfg("LevelName NULL\n").level_name(), "");
        let long = "x".repeat(100);
        assert_eq!(cfg(&format!("LevelName {long}\n")).level_name().len(), 63);
    }

    #[test]
    fn a_key_scans_only_its_own_section() {
        let c = cfg("LevelName a\n[pcwin]\nLevelName b\nEnableCameraShake 0\n");
        assert_eq!(c.level_name(), "a");
        assert!(!c.camera_shake_enabled());
        // In the global section the key is not seen.
        assert!(cfg("EnableCameraShake 0\n").camera_shake_enabled());
    }

    #[test]
    fn camera_shake_is_on_when_no_source_names_it() {
        assert!(StartupConfig::from_sources(&[FIRST]).camera_shake_enabled());
    }

    #[test]
    fn cheat_flags_follow_the_five_keys() {
        let c = cfg("godmode 1\nunkillable 5\ninfammo 0\nshowgodmode 1\ndemo 2\n");
        assert_eq!(c.cheat_flags(), CheatFlags { demo: true, godmode: true, unkillable: true, infammo: false, show_godmode: true });
        assert_eq!(cfg("").cheat_flags(), CheatFlags { demo: false, godmode: false, unkillable: false, infammo: false, show_godmode: false });
    }

    #[test]
    fn integers_are_strtol_base_0_with_k_and_m_suffixes() {
        let v = |s: &str| cfg(&format!("x_res_probe 1\n[pcwin]\nx_res {s}\n")).dword(0xD289F0).unwrap() as i32;
        assert_eq!(v("0x10"), 16);
        assert_eq!(v("010"), 8);
        assert_eq!(v("2K"), 2048);
        assert_eq!(v("3m"), 3 << 20);
        assert_eq!(v("-4"), -4);
        assert_eq!(v("99999999999"), i32::MAX);
        assert_eq!(v("\"7\""), 7);
        assert_eq!(v("abc"), 0);
    }

    #[test]
    fn a_key_with_no_value_stores_zero() {
        let c = cfg("[pcwin]\nx_res\n");
        assert_eq!(c.dword(0xD289F0), Some(0));
    }

    #[test]
    fn comments_and_blank_lines_are_not_keys() {
        let c = cfg("# LevelName no\n;LevelName no\n\n   \nLevelName yes\n");
        assert_eq!(c.level_name(), "yes");
    }

    #[test]
    fn a_line_of_0x400_bytes_skips_its_source_and_logs_the_overrun() {
        let long = format!("LevelName {}\n", "a".repeat(0x400));
        let c = StartupConfig::from_sources(&[FIRST, long.as_bytes()]);
        // The overrunning source is skipped whole, so the first source's level stands.
        assert_eq!(c.level_name(), "first_level");
        assert_eq!(c.skipped().len(), 1);
        assert!(c.skipped()[0].contains("FUN_00826580"), "{:?}", c.skipped());
    }

    /// A source whose keys carry the exe's hashes directly (most keys have no known name): one line
    /// `key <value>` per entry, under `section` if given.
    fn hashed(section: Option<u32>, keys: &[(u32, &str)]) -> StartupConfig {
        let mut data = String::new();
        let mut entries = Vec::new();
        if let Some(s) = section {
            entries.push((s, None));
        }
        for (hash, value) in keys {
            entries.push((*hash, Some(data.len())));
            data.push_str(&format!("key {value}\n"));
        }
        entries.push((0, None));
        let mut parsed = Parsed { data: data.as_bytes(), entries, current: 0 };
        let mut c = StartupConfig::default();
        c.read(&mut parsed);
        c
    }

    const PCWIN: Option<u32> = Some(0x67D8_2080);
    const DEBUG: Option<u32> = Some(0xD8E2_2F36);

    #[test]
    fn clamps_and_casts_follow_the_exes_compares() {
        let pc = |key: u32, v: &str| hashed(PCWIN, &[(key, v)]);
        // 0x4C3511 / 0x4C3522: signed clamp 0..2.
        assert_eq!(pc(0x46E7_C43A, "9").dword(0xDF67FC), Some(2));
        assert_eq!(pc(0x46E7_C43A, "-3").dword(0xDF67FC), Some(0));
        // 0x4C376F: unsigned `>= 0x1E` -> 0x1E.
        assert_eq!(pc(0xF860_7E7A, "99").dword(0xD28CAC), Some(0x1E));
        assert_eq!(pc(0xF860_7E7A, "-1").dword(0xD28CAC), Some(0x1E));
        assert_eq!(pc(0xF860_7E7A, "5").dword(0xD28CAC), Some(5));
        // 0x4C358D: float clamp 0..1.
        assert_eq!(pc(0x1E7F_1624, "2.5").float(0xDF67F8), Some(1.0));
        assert_eq!(pc(0x1E7F_1624, "-2.5").float(0xDF67F8), Some(0.0));
        assert_eq!(pc(0x1E7F_1624, "0.25").float(0xDF67F8), Some(0.25));
        // 0x4C3545: the low word.
        assert_eq!(pc(0x32BF_B0AA, "65537").get(0xDF6800), Some(&Stored::Word(1)));
        // 0x4C3751: the low byte.
        assert_eq!(pc(0x6D0C_FD21, "257").get(0x1175C36), Some(&Stored::Byte(1)));
        // 0x4C34E3: cvtsi2ss.
        assert_eq!(pc(0xF25D_0404, "7").float(0x1175C44), Some(7.0));
        // 0x4C3351 path: FullScreen is `>= 1`, signed.
        let fs = |v: &str| hashed(PCWIN, &[(pandemic_hash_m2_bytes(b"FullScreen"), v)]).byte(0x1175C2A);
        assert_eq!([fs("1"), fs("0"), fs("-1")], [Some(1), Some(0), Some(0)]);
    }

    #[test]
    fn the_debug_section_clamps_and_squares() {
        let db = |key: u32, v: &str| hashed(DEBUG, &[(key, v)]);
        // 0x4C3E7A: signed clamp -1..3.
        assert_eq!(db(0x26A5_92BC, "9").dword(0xD1E41C), Some(3));
        assert_eq!(db(0x26A5_92BC, "-9").dword(0xD1E41C), Some(-1i32 as u32));
        // 0x4C3F04: clamp 0..100.
        assert_eq!(db(0x1629_EBFF, "250").dword(0xD1E424), Some(100));
        assert_eq!(db(0x1629_EBFF, "-5").dword(0xD1E424), Some(0));
        assert_eq!(db(0x1629_EBFF, "40").dword(0xD1E424), Some(40));
        // 0x4C3C70: signed remainder by 3.
        assert_eq!(db(0x1AF6_4C98, "-7").dword(0xD1E400), Some(-1i32 as u32));
        assert_eq!(db(0x1AF6_4C98, "8").dword(0xD1E400), Some(2));
        // 0x4C3D76: the float squared.
        assert_eq!(db(0xF5BF_2167, "3").float(0xDD1814), Some(9.0));
        // 0x4C3EE1: neg; sbb; neg.
        assert_eq!(db(0xD234_CF9E, "12").dword(0xD1E420), Some(1));
        // 0x4C3F5B: unit clamp x 3500 + 500.
        assert_eq!(db(0x93F4_E0AD, "2").float(0xD1E428), Some(4000.0));
        assert_eq!(db(0x93F4_E0AD, "-2").float(0xD1E428), Some(500.0));
        // 0x4C3B3B / 0x4C428D: stored when the value is 0.
        assert_eq!(db(0xD07F_8898, "0").byte(0xCFB963), Some(1));
        assert_eq!(db(0xD581_A7EB, "3").byte(0xD00E87), Some(0));
    }

    #[test]
    fn the_mode_key_stores_2_1_3_or_0_and_clears_three_bytes() {
        // Absent: 0 and no clearing.
        let none = hashed(DEBUG, &[]);
        assert_eq!(none.dword(0x1175C6C), Some(0));
        assert_eq!(none.byte(0x1175AB5), None);
        // A value whose hash is not one of the three: 0.
        assert_eq!(hashed(DEBUG, &[(0xFA1B_0E16, "nothing")]).dword(0x1175C6C), Some(0));
    }

    #[test]
    fn cooldown_pairs_key_by_name_hash_and_overwrite() {
        let c = hashed(Some(0xFA0B_8DBC), &[(0x7610_1666, "Throw 3.5"), (0x7610_1666, "Fire 1"), (0x7610_1666, "Throw 9")]);
        assert_eq!(c.cooldowns(), &[(pandemic_hash_m2_bytes(b"Throw"), 9.0), (pandemic_hash_m2_bytes(b"Fire"), 1.0)]);
    }

    /// The baked blob's `[framerate] Preset "Variable"` gives mode 0; without the section the settings are
    /// `0x4F4AA0`'s, mode 2.
    #[test]
    fn the_shipped_preset_selects_the_variable_mode() {
        let c = cfg("mcb#DefaultLanguage english \n[framerate] \nPreset \"Variable\"\t\t# \"Variable\", \"Basic VSYNC\" \n");
        assert_eq!(c.frame_rate(), mercs2_core::FrameRate::preset(1));
        assert_eq!(c.frame_rate().mode, 0);
        assert_eq!(cfg("LevelName vz \n").frame_rate().mode, 2);
    }

    /// A known preset ends the reader (`0x4F4E03`); an unknown one falls through to the mode key and the
    /// numbers, then the clamps (`0x4F52C3..0x4F53A2`).
    #[test]
    fn a_preset_ends_the_reader_and_the_keys_clamp() {
        let fr = |keys: &[(u32, &str)]| hashed(Some(0xE9ED_324A), keys).frame_rate();
        assert_eq!(fr(&[(0xFC70_DCDC, "\"fixed 30\""), (0xBDCA_C78A, "25")]), mercs2_core::FrameRate::preset(4));
        let f = fr(&[(0xFC70_DCDC, "Other"), (0x5F7D_3D47, "\"Hybrid Framerate\""), (0xBDCA_C78A, "5"), (0x0867_7CC6, "9"), (0x3634_9378, "0"), (0x6E8D_7A03, "150"), (0xCAFC_E4F8, "-2")]);
        assert_eq!((f.mode, f.rate, f.max_steps, f.min_steps, f.margin_down, f.wait_down), (2, 10.0, 6, 1, 100.0, 0.0));
        let f = fr(&[(0x3634_9378, "5"), (0x0867_7CC6, "2"), (0xC5B9_1DDA, "\"adaptive framerate\"")]);
        assert_eq!((f.min_steps, f.max_steps, f.net_mode), (5, 5, 1));
    }

    #[test]
    fn the_ai_budget_clamps_to_0_30() {
        let ai = |v: &str| hashed(Some(0xFB31_F1EF), &[(0xC2A4_28B5, v)]).float(0xD17A88);
        assert_eq!([ai("4.0"), ai("-1"), ai("99")], [Some(4.0), Some(0.0), Some(30.0)]);
    }
}

/// The exe's bytes of `FUN_008268A0` (`Tokens::next`) against `Tokens::next`, from `tests/fn_vectors/008268a0.yaml`.
#[cfg(test)]
mod fn_vectors {
    use super::Tokens;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// The harness puts the spec's first buffer (`this`, 64 bytes) at the pool's `POOL_BASE + 0x100`.
    const THIS_AT: u32 = 0x0E00_0100;
    /// The object's header: the cursor at `+4`, the line's length at `+8`, the line at `+0x18`.
    const DATA_AT: usize = 0x18;

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    #[test]
    fn fn_008268a0_tokens_next() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/008268a0.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x008268a0"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        assert_eq!(v.cases.len(), 220);
        for c in &v.cases {
            let this = &c.inputs[0];
            let pos = word(this, 4) as usize;
            let len = word(this, 8) as usize;
            let line = this[DATA_AT..DATA_AT + len].to_vec();
            // The port's line carries Tokens::new's NUL after its last byte; the exe's line is exactly `len` bytes.
            let mut t = Tokens { buf: [line.as_slice(), &[0]].concat(), pos };
            let ret = t.next();
            let eax = word(&c.outputs[0], 0);
            let want_ret = if eax == 0 { None } else { Some((eax - THIS_AT) as usize - DATA_AT) };
            assert_eq!(ret, want_ret, "case {} return", c.index);
            let mut want = this.clone();
            want[4..8].copy_from_slice(&(t.pos as u32).to_le_bytes());
            want[DATA_AT..DATA_AT + len].copy_from_slice(&t.buf[..len]);
            assert_eq!(c.outputs[1], want, "case {} buffer", c.index);
        }
    }
}
