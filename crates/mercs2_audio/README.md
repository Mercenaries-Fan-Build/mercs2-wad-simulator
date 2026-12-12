# mercs2_audio

The Mercenaries 2 audio stack, reimplemented: device backend, software mixer, dual-deck music state
machine, bank loader, voice-over arbitration and 3D positional audio.

## What it is

`mercs2_audio` owns
everything between a script-level `Sound.CueSound(...)` and int16 PCM leaving the process:

* **`sounddb` parsing** — the `'\x1d'`-tagged cue catalog that routes a cue GUID to
  `(soundbank hash, soundbank cue index)`.
* **`soundbank` parsing** — a bank's sound groups (which wave(s) a sound plays, with its category,
  3D parameters — distances, fall-off exponent, Doppler scale — and base volume and pitch) and its
  cues (which group a cue plays).
* **`wavebank` decode** — turns a `LoadWaveBank` body into resident PCM clips (PCM16 + IMA-ADPCM
  decoders live here).
* **Bank encoding** — builds a bank's wavebank, soundbank and sounddb from named PCM16 cues, and
  rewrites one cue of an existing soundbank to play a new wave; every one of the three codecs
  re-encodes all retail tables in `vz.wad` byte-identically.
* **WAV input** — a strict reader for the PCM16 WAVs an authored wave comes in as.
* **Cue playback** — a started cue advanced frame by frame as the engine advances it: sounds fire at
  their start times, pick their groups and waves, draw their base volume / pitch / start delay, and
  follow the cue's and track's volume / pitch ramps, LFOs, parameter curves and output-channel
  multipliers; tracks and cues loop, and child cues start when they finish or are stopped.
* **Voice pool** — allocation, priority-steal when the pool is full, and a 16-state per-instance FSM.
* **Software mixer** — the engine's per-source path: each source (the 2D sources, one per positional
  emitter) mixes its waves into a 6-channel int32 scratch buffer with the wave kernel's integer gains
  and 32.32 fixed-point step, runs each wave's filter over that buffer, and commits it into the
  6-channel accumulator; the accumulator saturates to int16 for the device.
* **3D** — the engine's emitter sources: five speaker gains against listener 0, the group's distance
  volume, and Doppler (source factor × the group's Doppler scale, on the wave's frequency); up to 4
  listeners with closest-listener selection; the distance-derived start delay.
* **Categories** — per-category volume/pitch with timed fades, plus a ref-counted master duck.
* **Music** — per-region states that pick a cue, and the decks that crossfade it.
* **Banks** — the 65-slot sound/wave bank load state machine with completion callbacks.
* **VO** — priority-arbitrated dialogue (`Cinematic` > `Briefing` > `Contract` > `Bounties` >
  `Freeplay`).

The whole crate runs **headless** — the mixer renders with no audio device at all — and
[`AudioEngine`] is the facade that exposes real bodies for the `Sound.*` (88 cfuncs) and `VO.*` (11
cfuncs) Lua surface.

## Where it comes from

Derived from [`docs/reverse_engineer/audio_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/audio_code_map.md) (+ [`docs/data/audio_code_map.json`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/data/audio_code_map.json)) and the
decompiled Lua corpus (`08_audio_presentation`). The original stack is two cooperating layers: **Pal**
(Pandemic Audio Library, the low-level engine) and **Pangea** (`Pg*`, the high-level message bus /
sound DB / music machine / banks). Anchors the source itself cites:

| Piece | Oracle |
| --- | --- |
| Device create | `FUN_00831b10` — DirectSound8 + EAX2–5 |
| Mixer thread | `FUN_00831ee0` (45 ms cadence) → `FUN_00836610` MixSources |
| Mix commit | `FUN_0083cbf0` — `packssdw`-saturate int32 accumulator → int16 |
| `sounddb` parser | `FUN_00835b80`; `FindCue` direct-index threshold `FUN_00835a70` |
| Voice steal | `FUN_00837830` GetLowestPrioritySound / `FUN_00837c50` StealWave |
| Instance FSM | `FUN_00836c70` (state byte at `+0x88`), Pg-level `FUN_006036c0` |
| Listeners / 3D | `FUN_00836280` GetClosestListener; `FUN_0083ade0` source prepare (Doppler), `FUN_0083d090` speaker gains, `FUN_0083d3a0` distance volume |
| Music | `FUN_00600f80` region update; `FUN_0082d7a0` transition, `FUN_0082db30` deck update |
| Banks | `FUN_00601dd0` UpdateLoads (`0x41` slots) |
| Categories | `FUN_00607960` (double-buffered pending list, ≤10 applies/frame) |

The PC build has **no hardware voice pool** — the whole Xbox `PalSoundXenonVoiceManager` family has no
PC counterpart — so voice contention is pure software priority-steal, which is what this crate models.

The three bank tables were **measured on every audio table in retail `vz.wad`** (95 wavebanks, 76
soundbanks, 77 sounddbs), and `tests/retail_banks.rs` re-encodes each one byte-identically from its
parsed records. The full byte layouts are in the module docs of `wave`, `soundbank` and `sounddb`; the
facts that matter most:

* A cue resolves through the chain the engine follows: `sounddb` entry `{guid, soundbank hash, cue
  index}` → that soundbank's cue → its one group (single-track) or, for every sound of every track, one
  of the sound's weighted groups (multi-track) → one of the group's weighted `{wavebank, wave index}`
  waves. The sounddb's third field is the **soundbank cue index**, not a wave index.
* Every table starts with the `u32` version `0x1D` (at the wavebank's `+0` too — it is not a record
  count), then the bank hash `m2(bank name)`.
* A wavebank record's data offset (`+0x20`) is **relative to the record's own start**. Blobs follow
  the record table in record order, each on a 16-byte boundary, and the body ends on one — the zero
  fill after the last blob is why 54 wavebanks run past their last blob. Embedded clips are PCM16
  (`+0x0C` = frames × channels × 2 on every one).
* Soundbank groups come in two forms (single-wave, 64 bytes; multi-wave, `0x68 + 12 × waves`), cues in
  two (single-track, 24 bytes; multi-track: tracks of timed sounds plus volume / pitch automation —
  `multitrack`).
* A multi-wave group picks its wave, and a multi-track sound its entry, by a selection mode — 0
  sequential, 1 weighted random, 2 weighted random without an immediate repeat — drawing from the
  engine's generator. `select` reproduces both from the disassembly, generator included.
* A cue's `+0x0C` length is what `Sound.GetMaxDuration` returns and what the VO line start reads (a
  length ≤ 0 becomes 5 s there); the engine never computes it. Retail carries −1 when anything the cue
  plays loops, otherwise the latest end among its sounds (start + longest wave) and ramps / LFOs. That
  rule (`duration`) reproduces 14,818 of the 14,834 cues in `vz.wad` and `English.wad` bit for bit; the
  16 it does not are named in `tests/retail_banks.rs`. The encoder computes the length with it.
* Multi-track automation (`automation`, the track update `FUN_0083b4a0`): kinds 0/1 are volume / pitch
  ramps, 2/3 volume / pitch LFOs read from the engine's 8,192-entry sine table, 5/6 volume / pitch
  curves over a parameter. A ramp with a non-zero mode overrides the instance's base volume or pitch
  instead of scaling it. Pitch is semitones; a voice plays at `2^(p/4096) × clip rate` with
  `p = trunc(pitch / 24 × 8192)` clamped to ±`0x2000`. Kind 4 sets six output-channel multipliers
  (optionally jittered by the generator) for the step it activates in; an instance multiplies its own
  multipliers by every update's, so they stay; channels 0 and 1 scale the left and right outputs.
  Kind 7 names the child cue a track (or cue) starts when it finishes, or when it is stopped. Kind 9
  evaluates the cue's curves into the cutoff and resonance of a biquad low-pass filter (`filter`) each
  of the cue's waves carries (`FUN_00839db0` scans the first *curve-count* events for it); the mixer
  runs that filter in place over the wave's *source* scratch buffer — every wave of that source
  mixed so far in the pass — as the engine's `FUN_0083b120` does.
* **Looping waves.** A multi-wave group's `+0x2C` loop count plays its wave `1 + count` times back
  to back (`FUN_00839e90`: at the end of the data a non-zero count wraps the read position back by
  the data length, keeping the overshoot, and counts down). `0xFF` is no special case: 256 plays. An
  instance of a `0xFF` group whose voice was refused keeps trying for one, as the engine keeps it
  alive to create its wave again.
* **Positional or 2D is the group's call.** The sounddb record has no flags; an instance plays
  positionally when its group's `+0x14` byte is set and the cue was started at a position
  (`FUN_00837830` at `0x008378A9`), and from the shared 2D mix otherwise. No distance start delay is
  added: the engine adds one only for a group whose `+0x44` byte is set, and no retail group sets it.
* **An instance's final volume is clamped to [0, 1]** before it is mixed (`0x008373AA`).
* **The mix path** (`MixSources` `FUN_00836610`): per source, `FUN_0083ade0` zeroes the scratch
  (`frames × 6` int32); each wave (`FUN_00839ae0`) turns its volume into integer gains
  `trunc(clamp(g, 0, 2) × 32768)`, advances silently when the master gain is 19 or less, and otherwise
  mixes nearest samples at step `(freq << 32) / rate` — a mono wave into all six channels, a stereo wave
  left into 0/2/4 and right into 1/3/5 (`FUN_0083e970` / `FUN_0083eb00`); the wave's filter then runs
  over the scratch; `FUN_0083afc0` adds `trunc(scratch × gain + acc)` into the accumulator; `FUN_0083cbf0`
  saturates it. The engine's stream is always six channels; a two-channel device takes channels 0 and 1
  and a one-channel device channel 0 (standing in for DirectSound's fold-down), a device of 3–5
  channels is refused.
* **Emitter (3D) sources** mix against **listener 0 only** (`0x019C61C0`), not the closest listener.
  `FUN_0083d090` gives the source five speaker gains: the horizontal direction to the source against
  the listener's basis-transformed speaker directions (±0.7, 0, ±0.7 and centre), each
  `clamp01(clamp01(dot) + proximity)` with proximity `1 − dist / 1.0` inside one metre; they feed
  channels 0, 1, 4, 5 and 2, and LFE is 0. A wave whose group's `+0x14` is set takes the group's 3D
  parameters: a distance volume from `+0x18` / `+0x1C` / `+0x24` (`FUN_0083d3a0`,
  `1 − t^exponent`) that scales its gains, and a Doppler factor scaled by `+0x28` that scales its
  frequency.
* **Emitters move with their objects.** `Sound.CueSound(emitter, cue)` is `cue_sound_on_object`: the
  cue plays through the object's emitter record (one per object, its holder made at the object's
  position, at rest, `FUN_00603B30`). Once a frame, before `tick`, the host calls
  `update_object_emitters`, which is `FUN_006034B0` → `FUN_006036C0`: each record drops its finished
  cues, its holder moves to the object's position plus a ±0.0002 jitter along a direction drawn from
  **the game's global random state** (`DAT_00DFCBAC`, `mercs2_core::random`; four draws per record per
  frame), its velocity becomes the finite difference `(new − old) / dt` (zero when `dt` is 0), and a
  record with no cues left is freed. The engine never reads a physics velocity; this difference is
  what the Doppler factor sees. A cue started with `cue_sound(cue, Some(position))` has its own
  emitter, which `update_emitter` moves the same way. An object with no position (one gone from the
  sound object table) leaves its emitter where it is, and its record's cues that loop for ever — a
  cue, track or group loop count of `0xFF` (`FUN_00835910`) — are stopped as `Sound.StopSound` stops
  a cue (`FUN_00603D20(0, 0, 1)` → `FUN_00835720`); its finite cues play to their end, and the record
  is freed once they have.
* A bank's soundbank, sounddb and wavebank ship as three entries of one block under one name hash, each
  wrapped exactly as `mercs2_formats::ucfx::build_wrapped_block` wraps a payload
  (`mercs2_formats::ucfx::build_wrapped_entries` lays several out as one block; one retail soundbank,
  `0xDCCF8AFA`, plays other blocks' waves and has no wavebank of its own).
* **FindCue answers with the first loaded table.** The sounddb loader appends each table at the tail of
  the list FindCue walks from the head (`FUN_00835b80`, `FUN_00835a70`), so when two loaded tables
  route one guid, the one loaded first wins. A new cue under a name the game already routes never
  plays; changing a game cue means rewriting it in the game's own bank (`encode::retarget_cue`).

Resolving every per-bank sounddb entry in `vz.wad` (1,198 cues) with every `vz.wad` bank resident:
**1,012** resolve through every path to decoded PCM (628 of them multi-track). The rest are named, never
guessed: **177** reach a wave streamed from `music.pws` / `ambience.pws`, and **9** reach two wavebanks
that live in `English.wad` — with its wavebanks resident too, 7 of those resolve and 2 reach
`vo_stream.pws`, for **1,019** resolved. The game's resident set (12 banks, 807 catalog cues) resolves
**605**. The earlier reading — third field as a wave index, `+0x20` body-relative — named a wave after a
cue that does not play it for 1,084 of the 1,198 cues.

Retail verification (game-gated: built only by the `retail` feature, reading the `vz.wad` named by the
repo-root `.mercs2-local.toml`, and failing when it is missing — run with `cargo xtask retail-test`):
`tests/retail_banks.rs` here, `tests/retail_fields.rs` (the census of the group and cue fields an author
declares — sound id, priority, `+0x20`, start limit, single-track `+0x16`, the single-wave weight, the
clip hash — over `vz.wad`, `English.wad` and `shell.wad`, and how `English.wad` keys its tables as
`<bank>.english`), and `mercs2_probe/tests/audio_wad_probe.rs` for the resident banks mixed through
the engine.

## Usage

Library crate — no binaries. Cue a positional sound through the real playback → voice → mixer path:

```rust
use mercs2_audio::{AudioEngine, Listener, MixerConfig, SoundDb};
use mercs2_core::glam::Vec3;
use mercs2_formats::hash::pandemic_hash_m2 as m2;

let mut eng = AudioEngine::new(MixerConfig { sample_rate: 44100, channels: 2 });

// Route the mixer to the default output device. Returns false and stays headless
// (NullSink) if there is no device — never a hard failure.
eng.attach_output_device();

// Listener 0 at the origin (Listener::default() is inactive); the mix reads slot 0.
eng.set_listener(0, Listener { active: true, ..Listener::default() });

// Load a bank's cue catalog, soundbank and wavebank bodies pulled from the WAD. A body outside
// the measured layout is an error, never a partial load.
eng.set_sounddb(SoundDb::parse(&sounddb_body).expect("sounddb"));
eng.load_soundbank(&soundbank_body).expect("soundbank");
let audible = eng.load_wavebank(&wavebank_body).expect("wavebank"); // clips carrying samples

// Cue by name: hashed to a GUID, resolved sounddb → soundbank cue → group → wave. A cue this engine
// cannot play faithfully (it loops, or carries automation with no volume / pitch counterpart) is an
// error (`CueError`), never a silent partial play.
let cue = eng.cue_sound_by_name("sfx_explosion", Some(Vec3::new(3.0, 0.0, 0.0)))?;

// A curve over a global parameter reads the value set here; one past the curve's last point is refused.
eng.set_global_param(m2("some_param"), 0.5)?;

// Per frame: fire the cue's sounds, apply its automation, advance the FSMs/fades, then keep the
// device ring fed at wall-clock rate.
eng.tick(dt);
eng.pump(dt);

// Or render explicitly (headless — tests, servers): interleaved int16 frames.
let pcm: Vec<i16> = eng.render(2048);

eng.stop_sound(cue);
```

Encode a bank of new sounds — each cue a named PCM16 clip plus explicit group and cue parameters
(fields whose meaning is not established are parameters, never invented):

```rust
use mercs2_audio::encode::{encode_bank, BankSpec, CueSpec, Pcm16, UI_PDA_OPEN_CUE, UI_PDA_OPEN_GROUP};
use mercs2_formats::hash::pandemic_hash_m2 as m2;

// One wave, one single-wave group and one single-track cue per cue. For multi-wave groups and
// multi-track cues, author waves, groups and cues separately with `encode::encode_general`. Each
// cue's +0x0C length is computed from the waves it plays, never passed in.
let bank = encode_bank(&BankSpec {
    name: "mod_ui_sounds".into(),
    hash: m2("mod_ui_sounds"), // a new bank's hash is its name's
    cues: vec![CueSpec {
        name: "mod_click".into(),
        guid: m2("mod_click"), // a new cue's guid is its name's
        category: "ui".into(), // must be one of the retail Mercs2Globals categories
        sound_id: m2("mod_click"),
        clip_hash: m2("mod_click"),
        pcm: Pcm16 { channels: 1, sample_rate: 44100, samples },
        group: UI_PDA_OPEN_GROUP, // retail ui_PDA_Open_01_st's group values
        cue: UI_PDA_OPEN_CUE,
    }],
})?;
// bank.wavebank / bank.soundbank / bank.sounddb: the three `data` bodies, all under bank.bank_hash.
```

Read an authored WAV, and rewrite one cue of a game bank to play it from a wavebank of your own:

```rust
use mercs2_audio::encode::{retarget_cue, CueSpec};
use mercs2_audio::soundbank::Soundbank;
use mercs2_audio::wav::read_pcm16_wav;
use mercs2_audio::wave::WavebankFile;

let pcm = read_pcm16_wav(&std::fs::read("pda_open.wav")?)?; // PCM16, mono or stereo, any rate > 0
let mut ui_hud = Soundbank::parse(&game_soundbank_body)?;
let spec = CueSpec {
    name: "ui_PDA_Open_01_st".into(),
    guid: m2("ui_PDA_Open_01_st"), // the cue to rewrite: its guid in the game's bank
    category: "ui".into(),
    sound_id,
    clip_hash,
    pcm,
    group, // GroupParams: every group field, declared
    cue,   // CueParams: every cue field, declared
};
let mine = m2("my_waves");
let r = retarget_cue(&mut ui_hud, &spec, mine, 0)?; // the cue keeps its index; one group is appended
let wavebank = WavebankFile { bank_hash: mine, stream_name: None, records: vec![r.record] }.to_bytes()?;
let soundbank = ui_hud.to_bytes()?; // every other cue and group byte-identical
```

Music and categories go through the same facade:

```rust
// Flag 4: the state's cue plays at once.
eng.add_music_state("misc_1", MusicStateParams { p2: -1, p5: 4, ..Default::default() })?;
eng.bind_music_cue("mu_nomission_water_threat_01", "misc_1")?;
eng.transition_music("misc_1"); // asks; the next update_music takes it
// Every frame, before `tick`; `rng` is the game's global random state.
eng.update_music(dt, &mut rng);

eng.fade_category_down("music", 0.2, 1.0);
eng.duck_master_volume(0.0); // ref-counted; unduck_master_volume releases
```

## Modules

* **`sounddb`** — the `'\x1d'`-tagged cue catalog: exact parse/serialize (cue entries, the global
  category tree and parameters), `find_cue` (direct-index below `0x401`, hashed GUID at/above),
  `find_cue_by_name`.
* **`soundbank`** — `Soundbank`: exact parse/serialize of groups and cues.
* **`multitrack`** — `MultiTrackCue`: tracks, timed sounds and their weighted entries, automation.
* **`automation`** — `AutomationState::step` / `rewind`: ramps, LFOs, curves, channel multipliers
  (`channel_multipliers`) and child cues evaluated as the engine does; `sine_table`, `pitched_rate`.
* **`playback`** — a started cue's per-frame state: `InstanceParams::start` (base volume, pitch and
  start delay draws), `Block`, `Instance`, `SoundList` (firing, and the loop rewind), `TrackPlayback`.
* **`duration`** — `cue_length_s`: a cue's `+0x0C` length as retail carries it.
* **`select`** — `PalRng` and `pick`: the engine's wave / entry selection, exactly.
* **`route`** — `route`: which cues play which waves, from the tables alone (for tools).
* **`wave`** — `WavebankFile` (exact parse/serialize) + PCM16/IMA-ADPCM decoders → `DecodedClip` /
  `Wavebank`.
* **`encode`** — `encode_bank` (named PCM16 cues) and `encode_general` (waves, single- and multi-wave
  groups, single- and multi-track cues) → the three table bodies; `retarget_cue` (one cue of a parsed
  soundbank rewritten to play a new single-wave group) and `wave_record`; the `UI_PDA_OPEN_*` presets,
  the retail category table and `RETAIL_CATEGORY_NAMES` (14 of its 19 categories named).
* **`wav`** — `read_pcm16_wav`: uncompressed 16-bit PCM, mono or stereo, any rate above zero, and a
  refusal with the reason for anything else.
* **`voice`** — `VoicePool`: acquire, priority-steal, the 16-state `InstanceState` FSM.
* **`mixer`** — `Mixer`: the per-source mix path (scratch, wave kernel, filter, commit, saturate);
  `SampleSource` trait, `PcmSource` (the wave kernel's 32.32 step and loop wrap), `ToneSource`.
* **`filter`** — `Biquad`: the kind-9 low-pass filter's parameters, coefficients and processing.
* **`spatial`** — `Listener`/`ListenerSet` (max 4); `speaker_gains`, `source_doppler`,
  `wave_doppler`, `listener_distance`, `distance_volume` as the mix computes them; `start_delay_secs`.
* **`categories`** — per-category volume/pitch fades + ref-counted master duck.
* **`music`** — `MusicStateMachine`: the regions' states and cues, and which should play now.
* **`decks`** — `Decks`: the machine that plays and crossfades it; `MusicMarkers`, where a cue may be
  entered and left.
* **`banks`** — `BankManager`: the 65-slot bank load state machine with completion callbacks, and the
  20-entry table of wanted banks an engine system fills (`wanted_bank_add`,
  `wanted_banks_clear_owner`). Each tick unloads the banks nobody wants any more, then loads the
  missing ones; a bank a script loaded is left alone.
* **`vo`** — `VoManager` + `VoPriority` arbitration.
* **`backend`** — device sinks: `NullSink` (headless) and `CpalSink` (feature `device`).
* **`components`** — audio ECS components: `AudioListener`, `SoundEmitter`.
* **`engine`** — `AudioEngine`, the facade the `Sound.*`/`VO.*` bindings drive.

## Notes / gotchas

* **`device` is on by default** and the engine/game never opt out — no audio behaviour is gated
  behind a build flag. It is optional at *link* time only because `cpal` pulls `alsa-sys`, which
  needs a full i386 multiarch sysroot to cross-compile; the headless WAD CLIs (`wad_simulator`'s
  `vo_extract` / `cue_probe` / `wavebank_layout_probe`) use only the decode side (`sounddb`, `wave`)
  and build with `default-features = false`. The codecs and the encoder need no device either.
* **`CpalSink` is a faithful substitute, not a reimplementation.** The mixer reproduces the exe's
  *software* mix exactly; cpal only stands in for the DirectSound secondary buffer that the finished
  int16 frames are streamed into. **EAX 2–5 hardware reverb has no portable analog** — `Sound.SetReverb*`
  is accepted and stored but not rendered.
* **`AudioSink` is not `Send`.** The exe runs audio on one thread (the VM and mixer share the engine
  CS) and `cpal::Stream` is `!Send` everywhere; the engine is driven from one thread to match.
* **`cue_sound` returns a `CueHandle`, not a voice.** The playback fires one voice per sound instance
  on `tick`, and `cue_voices` / `cue_instances` / `cue_children` / `cue_is_playing` report on it;
  `pause_sound` acts on the whole cue. A multi-track cue draws once at start and plays only if its
  `+0x18` probability is not below the draw (`FUN_008354e0`), so a started cue can fire nothing.
* **`stop_sound` releases, as the engine's cue stop (`FUN_00835720`) does:** the voices fade, the
  tracks stop looping, nothing more fires, every track and the cue start their kind-7 child cue (a
  "tail"), and the cue is done once its instances and children have finished.
  `stop_and_flush_all_sounds` drops every cue with no release.
* **Loops.** A track or cue with a non-zero loop count wraps its time from its loop end to its loop
  start (`0xFF` for ever), re-fires its sounds from the loop start and rewinds its automation. The
  engine's sound rewind (`FUN_00840230`) skips sound 0 when sound 1 also starts at or after the loop
  start; that is reproduced.
* **Cue-level automation lags one frame**, as in the engine: the cue update (`FUN_00835060`) reads
  the previous frame's cue volume and pitch before it evaluates the cue's own event table.
* **Refused at start, never played partially:** a cue whose chain does not resolve
  (`CueError::Resolve` says why: a bank not resident, a streamed wave, an empty choice list, an unknown
  selection mode, a bad index); a curve whose parameter lies past its last point (the
  engine reads out of bounds there), or a kind-9 curve index past the curve table; a cue with more
  curves than events (`CueError::FilterScan`: the filter scan would read past the event table); a
  kind-7 child that is refused itself. Over the 1,198 retail `vz.wad` cues, 1,012 resolve and
  **all 1,012 play** (66 loop a track or the cue, 278 reach a looping wave, 2 — `0xD8CE1427`,
  `0xF23B9836` — mix audibly through the kind-9 filter, 4 start a child cue); with `English.wad`'s
  wavebanks resident, all 1,019 play (`tests/retail_banks.rs`).
* **Global parameters** the catalog declares start at 0.0 (`FUN_00835b80` / `0x008335A0`); one it does
  not declare reads −1.0. A cue's own parameters start at 0.0 too (`FUN_00838D00`).
  `SoundDb::merge` merges categories and parameters as well as cues.
* **The random generator is the engine's** (`select::PalRng`); the engine seeds it at startup with
  the low 32 bits of `QueryPerformanceCounter`, so `set_rng_seed` is how a host makes playback
  repeatable.
* **The game must load soundbanks too.** The chain's first hop is the soundbank; a host that loads
  only wavebanks and sounddbs resolves nothing.
* **`pump()` mixes with or without a device**; with none the frames go to `NullSink`. A wave ends only
  as the mix consumes it, so a host that never pumps or renders never sees a cue finish. A stall is
  capped at 250 ms of catch-up so a hitch cannot burst-render a huge block.
* **The 9 retail `return 0` stubs** (`SetSourceEnterMusic`, `AddFadeCategory`, …) stay faithful
  no-ops here.
* **Music needs its two tables.** The decks run only while the MusicMarkers and MusicTransitions assets
  are loaded (`request_music_table`, then `serve_bank_requests`).
* The device fold-down stand-in is tracked in `DEFERRED.md`.
* The `Sound`/`VO` Lua tables in `mercs2_script` install real bodies for every cfunc; they reach this
  crate through `mercs2_engine`'s `GameScriptHost` (see the "Binding-wiring seam" docs in `engine.rs`).
