//! Sound/wave bank load state machine.
//!
//! **Oracle (audio_code_map.md §4.3):**
//! * `UpdateLoads` **`FUN_00601dd0`** — a **65-slot (`0x41 × 0x1c`) bank-load state machine** on the
//!   bank manager `DAT_01175f9c`.
//! * `FUN_00602880` bank-slot release/unload (on `soundbank` `0x9F8BCA10` it re-requests the sounddb block).
//! * `FUN_00603110` soundbank/wavebank **async load completion** (Chunk_GetEntryReader → Chunk_Alloc → fixups).
//! * Lua: `Sound.LoadSoundBank` (`FUN_005e2630`), `Sound.LoadWaveBank` (`FUN_005e26b0`),
//!   `Sound.LoadBankWithCallback`/`UnloadBankWithCallback` — both to `FUN_006026c0`, and the Lua
//!   loader (`MrxSoundBanks`) throttles to **64 in-flight** requests.
//!
//! Bank *file* I/O goes through the WAD streaming manager on PC (`FUN_00872f80` etc.); the host reads
//! the requested tables from its mounted WAD stack ([`crate::AudioEngine::serve_bank_requests`]) and
//! completes them with [`BankManager::complete_load`]/[`complete_unload`]. A request no archive answers
//! stays loading until [`LOAD_TIMEOUT`] seconds pass, then is released with its callback
//! (`FUN_00601FB0` → `FUN_00602430`).

use std::collections::HashMap;

/// Bank-load slot count (`FUN_00601dd0`: `0x41` slots).
pub const BANK_SLOTS: usize = 0x41; // 65

/// Max in-flight bank requests (`MrxSoundBanks.MAX_SUBMITTED`, luacd §2).
pub const MAX_SUBMITTED: usize = 64;

/// Seconds a slot may stay loading (`f32 [0xB9B980]` = 20.0): `FUN_00601FB0` adds the update's `dt` to
/// every loading slot's timer (`+0x1C`) and, once 20.0 ≤ it, `FUN_00602430` releases the slot.
pub const LOAD_TIMEOUT: f32 = 20.0;

/// Bank kind — distinct m2 asset types (audio_code_map.md §7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BankKind {
    /// `soundbank` 0x9F8BCA10 — cue/metadata bank.
    Sound,
    /// `wavebank` 0xF753F6D0 — the PCM waves.
    Wave,
    /// A temp bank (`Sound.LoadTempBank`).
    Temp,
    /// An ambience bank (`Sound.RequestAmbienceBank`, `FUN_005E2FB0`): a wavebank, requested into the
    /// bank manager's ambience slot (X360 `0x82342D88`).
    Ambience,
}

impl BankKind {
    /// The m2 asset-type hash of the table this kind's request is answered with (the soundbank's
    /// sounddb of the same name comes with it, §11.2).
    pub fn type_hash(&self) -> u32 {
        match self {
            BankKind::Sound => 0x9F8B_CA10,
            BankKind::Wave => 0xF753_F6D0,
            BankKind::Temp => 0x9F8B_CA10,
            BankKind::Ambience => 0xF753_F6D0,
        }
    }
}

/// Per-slot load state (`FUN_00601dd0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadState {
    /// Request queued, not yet submitted to streaming.
    Requested,
    /// Submitted; awaiting async completion (`FUN_00603110`).
    Loading,
    /// Resident.
    Loaded,
    /// Unload requested; awaiting release (`FUN_00602880`).
    Unloading,
}

/// A callback id the caller registers; fired when a batch completes (`LoadBankWithCallback`).
pub type CallbackId = u32;

/// One bank slot.
#[derive(Clone, Debug)]
pub struct BankSlot {
    pub name: String,
    pub kind: BankKind,
    pub state: LoadState,
    pub callback: Option<CallbackId>,
    /// Seconds loading (`+0x1C`, [`LOAD_TIMEOUT`]).
    pub timer: f32,
}

/// The bank manager: the 65-slot load state machine + an outstanding-request counter. A slot is a
/// bank's name and kind: `MrxSoundBanks` asks for `ui_shell`'s soundbank and its wavebank separately,
/// each with its own completion.
#[derive(Clone, Debug, Default)]
pub struct BankManager {
    slots: HashMap<(String, BankKind), BankSlot>,
    submitted: usize,
    /// Completed callbacks, drained by the caller (VM fires the Lua `funcBatchComplete`).
    fired: Vec<CallbackId>,
}

impl BankManager {
    /// Empty manager.
    pub fn new() -> BankManager {
        BankManager::default()
    }

    /// `Sound.LoadSoundBank` / `LoadWaveBank` / `LoadBankWithCallback`: request a bank load. Honours
    /// the 64-in-flight throttle and the 65-slot capacity; a rejected request returns `false`.
    pub fn load(&mut self, name: &str, kind: BankKind, callback: Option<CallbackId>) -> bool {
        let key = (name.to_string(), kind);
        if self.slots.len() >= BANK_SLOTS && !self.slots.contains_key(&key) {
            return false; // slot table full
        }
        if self.submitted >= MAX_SUBMITTED {
            return false; // throttled — the Lua loader will retry next frame
        }
        // Loading a bank that is loaded only registers the callback, which fires on the next update
        // with no second request (code map §11.2, emulating `0x006026C0`).
        match self.slots.get(&key).map(|s| s.state) {
            Some(LoadState::Loaded) => {
                if let Some(cb) = callback {
                    self.fired.push(cb);
                }
                return true;
            }
            Some(LoadState::Loading) => return true,
            _ => {}
        }
        self.submitted += 1;
        self.slots.insert(
            key,
            BankSlot {
                name: name.to_string(),
                kind,
                state: LoadState::Requested,
                callback,
                timer: 0.0,
            },
        );
        true
    }

    /// The `UpdateLoads` pass (`FUN_00601DD0`) over `dt` seconds: submitted requests start loading,
    /// and every loading slot's timer runs (`FUN_00601FB0`); a slot whose timer reaches
    /// [`LOAD_TIMEOUT`] is released and its callback fires with no failure flag (`FUN_00602430`).
    /// Returns the released requests, for the host to report.
    pub fn tick(&mut self, dt: f32) -> Vec<(String, BankKind)> {
        let mut released = Vec::new();
        for (key, s) in self.slots.iter_mut() {
            match s.state {
                LoadState::Requested => s.state = LoadState::Loading,
                LoadState::Loading => {
                    s.timer += dt;
                    if LOAD_TIMEOUT <= s.timer {
                        released.push(key.clone());
                    }
                }
                LoadState::Loaded | LoadState::Unloading => {}
            }
        }
        released.sort();
        for key in &released {
            if let Some(s) = self.slots.remove(key) {
                self.submitted = self.submitted.saturating_sub(1);
                if let Some(cb) = s.callback {
                    self.fired.push(cb);
                }
            }
        }
        released
    }

    /// The banks whose unload was asked for, by name and kind, in name order.
    pub fn unloading(&self) -> Vec<(String, BankKind)> {
        let mut out: Vec<(String, BankKind)> =
            self.slots.iter().filter(|(_, s)| s.state == LoadState::Unloading).map(|(key, _)| key.clone()).collect();
        out.sort();
        out
    }

    /// The banks asked for whose data has not come in, by name and kind, in name order.
    pub fn pending(&self) -> Vec<(String, BankKind)> {
        let mut out: Vec<(String, BankKind)> = self
            .slots
            .iter()
            .filter(|(_, s)| matches!(s.state, LoadState::Requested | LoadState::Loading))
            .map(|(key, _)| key.clone())
            .collect();
        out.sort();
        out
    }

    /// The banks resident, by name and kind, in name order.
    pub fn loaded(&self) -> Vec<(String, BankKind)> {
        let mut out: Vec<(String, BankKind)> =
            self.slots.iter().filter(|(_, s)| s.state == LoadState::Loaded).map(|(key, _)| key.clone()).collect();
        out.sort();
        out
    }

    /// Async completion (`FUN_00603110`): a `Loading` bank becomes `Loaded`; fires its callback.
    pub fn complete_load(&mut self, name: &str, kind: BankKind) {
        if let Some(s) = self.slots.get_mut(&(name.to_string(), kind)) {
            if s.state == LoadState::Loading || s.state == LoadState::Requested {
                s.state = LoadState::Loaded;
                self.submitted = self.submitted.saturating_sub(1);
                if let Some(cb) = s.callback.take() {
                    self.fired.push(cb);
                }
            }
        }
    }

    /// `Sound.UnloadSoundBank`/`UnloadBankWithCallback`: request an unload (`FUN_00602880`).
    pub fn unload(&mut self, name: &str, callback: Option<CallbackId>) -> bool {
        let mut found = false;
        for ((slot_name, _), s) in self.slots.iter_mut() {
            if slot_name == name {
                s.state = LoadState::Unloading;
                s.callback = callback;
                found = true;
            }
        }
        found
    }

    /// Release completion for an `Unloading` bank — removes its slots, fires the callback once.
    pub fn complete_unload(&mut self, name: &str) {
        let keys: Vec<(String, BankKind)> = self.slots.keys().filter(|(n, _)| n == name).cloned().collect();
        let mut callback = None;
        for key in keys {
            if let Some(s) = self.slots.remove(&key) {
                callback = callback.or(s.callback);
            }
        }
        if let Some(cb) = callback {
            self.fired.push(cb);
        }
    }

    /// Is a bank resident, of any kind?
    pub fn is_loaded(&self, name: &str) -> bool {
        self.slots.iter().any(|((n, _), s)| n == name && s.state == LoadState::Loaded)
    }

    /// Outstanding (submitted, not yet complete) request count.
    pub fn outstanding(&self) -> usize {
        self.submitted
    }

    /// Number of occupied slots.
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Drain the callbacks that fired since the last drain (the VM invokes their Lua closures).
    pub fn drain_callbacks(&mut self) -> Vec<CallbackId> {
        std::mem::take(&mut self.fired)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A request nothing answers stays loading until its timer reaches 20.0 s, then the slot is
    /// released and the callback fires (`FUN_00601FB0`, `FUN_00602430`).
    #[test]
    fn an_unanswered_request_is_released_after_twenty_seconds() {
        let mut m = BankManager::new();
        assert!(m.load("no_such_bank", BankKind::Sound, Some(7)));
        assert!(m.tick(0.0).is_empty(), "submitted: now loading");
        for _ in 0..159 {
            assert!(m.tick(0.125).is_empty());
        }
        assert!(m.drain_callbacks().is_empty());
        let released = m.tick(0.125);
        assert_eq!(released, vec![("no_such_bank".to_string(), BankKind::Sound)]);
        assert_eq!(m.drain_callbacks(), vec![7]);
        assert_eq!(m.slot_count(), 0);
        assert_eq!(m.outstanding(), 0);
    }

    /// Loading a bank that is loaded asks for nothing and fires the new callback on the next drain.
    #[test]
    fn loading_a_loaded_bank_fires_its_callback_without_a_request() {
        let mut m = BankManager::new();
        m.load("ui_hud", BankKind::Wave, Some(1));
        m.complete_load("ui_hud", BankKind::Wave);
        assert_eq!(m.drain_callbacks(), vec![1]);
        assert!(m.load("ui_hud", BankKind::Wave, Some(2)));
        assert!(m.pending().is_empty());
        assert_eq!(m.drain_callbacks(), vec![2]);
    }
}
