//! The software mixer — the engine's source mix path, read from the disassembly of the unpacked PC
//! exe (the SecuROM splices in it resolved by emulating the runtime memory dump; see the audio code
//! map §10).
//!
//! **The mix pass** (`MixSources`, `FUN_00836610`, on the 45 ms mixer thread `FUN_00831ee0`):
//! `PrepareMix` (`FUN_0083c9c0`) zeroes the int32 accumulator; every **source** mixes its waves in
//! (`MixWavesToOutput`, `FUN_00838850`) — first the per-emitter (3D) sources in creation order, then
//! the shared 2D source for waves of up to two channels (engine `+0x1AC`, `FUN_0082f110`), then the
//! one for wider waves (`+0x1A8`, `FUN_0082f140`); `FUN_0083cbf0` saturates the accumulator to
//! int16 (`packssdw`) for the stream buffer. That buffer is always **6-channel** 16-bit PCM,
//! `WAVE_FORMAT_EXTENSIBLE` with channel mask `0x3F` — front left, front right, centre, LFE, back
//! left, back right (`FUN_0083f760`); DirectSound folds it to the speakers.
//!
//! **A source** (its mix object, vtable `0x00BE23CC`): `FUN_0083ade0` zeroes the source scratch
//! `DAT_00FC34B0` (six int32 per frame) and sets the source's six channel gains (1.0 for a 2D
//! source); for each of its waves, in the order they were added (`FUN_00838710`), `FUN_0083b120`
//! runs the wave mix (`FUN_00839ae0`) into the scratch; then `FUN_0083afc0` commits the scratch:
//! `acc = trunc((f32) scratch × gain + (f32) acc)` per sample and channel.
//!
//! **A wave** (`FUN_00839ae0`): its mix volumes (`FUN_0083e1d0`) are `master = clamp(d, 0, 2)` and
//! `gain[c] = clamp(ch[c] × d, 0, 2)` for the six outputs, `d` the volume the instance set (clamped
//! to `[0, 1]` there, `0x008373AA`) and `ch` the instance's output-channel multipliers (wave vtable
//! `+0x10C`); the kernels take `trunc(g × 32768)`. A wave whose master is `≤ 19 / 32768` only
//! advances (`FUN_0083a440`: position += step × frames, then any loop wraps). Otherwise the kernel for
//! its channel count (`FUN_00839fd0` mono, `FUN_0083a200` stereo) steps a 32.32 fixed-point read
//! position by `step = (freq << 32) / rate` (integer division) and, for each output frame, reads the
//! sample at the integer position — no interpolation — and adds `(sample × g) >> 15` to each of the
//! six scratch channels (`FUN_0083e970`; stereo `FUN_0083eb00` feeds left to outputs 0, 2, 4 and
//! right to 1, 3, 5, with its own shortcuts). At the end of the data `FUN_00839e90` wraps or stops
//! the wave ([`PcmSource::with_loops`]). After the kernel, a wave that carries a filter
//! ([`crate::filter::Biquad`]) runs it in place over the source scratch — `frames × 6` samples, every
//! wave of the source mixed so far this pass.
//!
//! **Output channels.** The engine's output is those six channels; the device format is Windows'
//! business (DirectSound folds 5.1 to the speakers). This mixer hands the six channels to a device
//! with six or more, and **front left / front right** to a stereo device (front left to a mono one) —
//! a substitute for DirectSound's fold-down, which is not engine code. Three to five output channels
//! are refused.
//!
//! **Emitter (3D) sources.** `MixWavesToOutput` computes the emitter's distance to listener 0
//! ([`spatial::listener_distance`]); `FUN_0083ade0` gives the source its speaker gains
//! ([`spatial::speaker_gains`]: front left, front right, back left, back right and centre on
//! channels 0, 1, 4, 5 and 2; LFE keeps the constructor's 0.0) and its Doppler factor
//! ([`spatial::source_doppler`]). Each positional wave then takes its distance volume
//! ([`spatial::distance_volume`], wave `+0xAC`, a factor of the master volume) and its Doppler factor
//! ([`spatial::wave_doppler`], wave `+0xA8`), which multiplies the frequency the kernel steps at
//! (`FUN_0083e170`: `trunc((f32) freq × doppler)`). A 2D source's waves take Doppler 1.0 and no
//! distance volume.

use std::collections::HashMap;

use mercs2_core::glam::Vec3;

use crate::filter::Biquad;
use crate::spatial::{self, Listener, ListenerSet};
use crate::stream::StreamedPcm;
use crate::voice::{InstanceState, VoiceId, VoicePool};

/// Mixer thread cadence in milliseconds (`Sleep(0x2d)` = 45, audio_code_map.md §2).
pub const MIXER_TICK_MS: u32 = 45;

/// Channels of the engine's mix (`FUN_0083f760`: 5.1).
pub const ENGINE_CHANNELS: usize = 6;

/// A source of int16 PCM samples at the mixer rate for one voice (a test tone, synthesized audio).
///
/// `fill` writes up to `out.len()` interleaved samples and returns the number of **frames** written;
/// a short write (fewer frames than `out.len()/channels`) signals the source is exhausted.
pub trait SampleSource: Send {
    /// Fill `out` (interleaved, `channels`-wide) and return frames produced.
    fn fill(&mut self, out: &mut [i16], channels: usize) -> usize;
    /// True once the source has no more samples.
    fn is_finished(&self) -> bool;
    /// Rewind to the start.
    fn reset(&mut self);
}

/// `cvttss2si`: truncation toward zero, `i32::MIN` when out of range or NaN.
fn trunc_i32(v: f32) -> i32 {
    if v.is_nan() || !(-2_147_483_648.0..2_147_483_648.0).contains(&v) {
        i32::MIN
    } else {
        v as i32
    }
}

/// A wave's samples: all in memory, or read from a `.pws` as the wave plays.
#[derive(Debug)]
enum PcmData {
    Resident(Vec<i16>),
    Streamed(StreamedPcm),
}

impl PcmData {
    /// Frames of `channels` samples.
    fn frames(&self, channels: usize) -> i64 {
        match self {
            PcmData::Resident(d) => (d.len() / channels) as i64,
            PcmData::Streamed(s) => s.frames() as i64,
        }
    }

    /// The sample of `frame`'s `channel`; 0 past the data, and where a stream's block is not read yet.
    fn sample(&mut self, frame: usize, channel: usize, channels: usize) -> i16 {
        match self {
            PcmData::Resident(d) => d.get(frame * channels + channel).copied().unwrap_or(0),
            PcmData::Streamed(s) => s.mix_sample(frame as u64, channel),
        }
    }
}

/// A PCM16 wave, 1 or 2 channels, resident or streamed, played as the engine's wave object plays it.
#[derive(Debug)]
pub struct PcmSource {
    data: PcmData,
    channels: usize,
    /// 32.32 fixed-point read position (`+0x120` fraction, `+0x124` integer frame).
    pos: i64,
    /// The playback frequency in Hz; `None` plays at the mixer rate (one frame per output frame).
    freq: Option<u32>,
    /// The mixer rate the frequency was given against (`None` for a source built at the mixer rate).
    dst_rate: Option<u32>,
    /// The wave object's words. The mix reads the loops left (`+0xBC`) and the Doppler factor (`+0xA8`).
    base: Box<WaveBase>,
    /// The wave stopped at its end.
    finished: bool,
}

/// The fields of the wave object the port holds, at the values the base constructor `0x0083D8C0` writes (called per
/// pooled object from `0x00833E80`, which then sets the wave vtable `0x00BE2240`).
///
/// Three vtables serve it: `0x00BE2658` (the abstract base, whose destructor is `0x0083D890`), `0x00BE24D0` (the wave,
/// which this constructor sets) and `0x00BE2240` (the DirectSound wave, `PalSoundWaveDX8`, which overrides the open
/// slot `+0x10` and adds the streaming slots). A slot offset named below is an offset into the last two.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaveBase {
    /// `+0x14`: the third word of [`WaveBase::init`].
    pub word_14: u32,
    /// `+0x18`: the wave data object (its word `+0x04` counts the holders in bits 2 to 15); 0 when there is none.
    pub data: u32,
    /// `+0x1C`: the word slot `+0x134` (`0x00839270`) writes.
    pub word_1c: u32,
    /// `+0x20` / `+0x24` / `+0x28`: the three stream buffer records ([`StreamRecord`]); 0 when empty.
    pub buffers: [u32; 3],
    /// `+0x2C`.
    pub word_2c: u32,
    /// `+0x30`: an object the release deletes through its vtable `+0x00`; 0 when there is none.
    pub filter: u32,
    /// `+0x48`: the word slot `+0x13C` (`0x00974E00`) writes.
    pub word_48: u32,
    /// `+0x58`: the sample offset [`WaveBase::seek_seconds`] writes.
    pub word_58: u32,
    /// `+0x60` to `+0x70`: five floats, 1.0 but for `+0x64`, the float at `0x00BEA9B0` (10000.0).
    pub floats_60: [f32; 5],
    /// `+0x74` to `+0x83`: the wave's format block; `+0x78` (the second word) is its sample rate.
    pub format: [u32; 4],
    /// `+0x9C`: the playback frequency, a copy of `+0x78` until slot `+0xFC` (`0x008391A0`) writes it.
    pub rate: u32,
    /// `+0xA0`: a factor of the master volume (`0x0083E1D0`).
    pub volume_a0: f32,
    /// `+0xA4`: a factor of the master volume (`0x0083E1D0`).
    pub volume_a4: f32,
    /// `+0xAC`: a factor of the master volume (`0x0083E1D0`), the distance volume.
    pub volume_ac: f32,
    /// `+0xB8`.
    pub word_b8: u32,
    /// `+0xC0` / `+0xC4`: -1.
    pub words_c0: [u32; 2],
    /// `+0xC8`.
    pub word_c8: u32,
    /// `+0xCC`: the buffer's play cursor in samples (slot `+0x84` reads it).
    pub cursor: u32,
    /// `+0xD0`, a 16-bit word.
    pub word_d0: u16,
    /// `+0xD4`: the volume `0x0083E1D0` multiplies into every output.
    pub volume_d4: f32,
    /// `+0xD8` to `+0xEC`: the six output-channel multipliers.
    pub channels: [f32; 6],
    /// `+0xF0`: the wave's state, written through slot `+0xB4` (`0x0083E7B0`): 0 to 5.
    pub state: u32,
    /// Bytes `+0xF4` to `+0xF7`.
    pub flags: [u8; 4],
    /// Byte `+0xF8`: a volume changed since `0x0083E1D0` last computed the mix volumes.
    pub dirty: bool,
    /// `+0xFC`: the float at `0x00BEA9AC` (`f32::MAX`).
    pub value_fc: f32,
    /// `+0x100` to `+0x118`: seven floats at 1.0.
    pub floats_100: [f32; 7],
    /// `+0x38` / `+0x3C`: 0, 0.
    pub words_38: [u32; 2],
    /// `+0x40` / `+0x44`: 0, 0.
    pub words_40: [u32; 2],
    /// `+0x50` / `+0x54`: 0, 0.
    pub words_50: [u32; 2],
    /// `+0xA8`, the Doppler factor: the float at `0x00B9B664` (1.0).
    pub doppler: f32,
    /// `+0xB0`: the float at `0x00B9B664` (1.0).
    pub value_b0: f32,
    /// `+0xB4`: the float at `0x00B9B664` (1.0).
    pub value_b4: f32,
    /// `+0xBC`, the loops left: 0.
    pub loops: u32,
}

impl WaveBase {
    /// `0x0083D8C0`: the values the constructor writes into the fields the port holds.
    pub fn construct() -> WaveBase {
        /// The float at `0x00B9B664`.
        const ONE: f32 = 1.0;
        /// The float at `0x00BEA9B0`.
        const TEN_THOUSAND: f32 = 10000.0;
        WaveBase {
            words_38: [0, 0],
            words_40: [0, 0],
            words_50: [0, 0],
            doppler: ONE,
            value_b0: ONE,
            value_b4: ONE,
            loops: 0,
            word_14: 0,
            data: 0,
            word_1c: 0,
            buffers: [0; 3],
            word_2c: 0,
            filter: 0,
            word_48: 0,
            word_58: 0,
            floats_60: [ONE, TEN_THOUSAND, ONE, ONE, ONE],
            format: [0; 4],
            rate: 0,
            volume_a0: ONE,
            volume_a4: ONE,
            volume_ac: ONE,
            word_b8: 0,
            words_c0: [u32::MAX; 2],
            word_c8: 0,
            cursor: 0,
            word_d0: 0,
            volume_d4: ONE,
            channels: [ONE; 6],
            state: 0,
            flags: [0; 4],
            dirty: false,
            value_fc: f32::MAX,
            floats_100: [ONE; 7],
        }
    }

    /// Slot `+0x04`, `0x0083DAE0`: start the object over for a wave of `format` played `loops` extra times. `word_14`
    /// goes to `+0x14` and `flag_f6` to byte `+0xF6`. `+0x34`, `+0x5C`, the play cursor `+0xCC` and `+0x100` to
    /// `+0x118` keep what they held.
    pub fn init(&mut self, format: [u32; 4], loops: u32, word_14: u32, flag_f6: u8) {
        let built = WaveBase::construct();
        *self = WaveBase {
            word_14,
            loops,
            format,
            rate: format[1],
            flags: [0, 0, flag_f6, 1],
            dirty: true,
            cursor: self.cursor,
            floats_100: self.floats_100,
            ..built
        };
    }

    /// The test every float setter makes before it stores: the dirty byte stays set once set, and is set when the old
    /// and new values differ by more than the float at `0x00B92958` (bits `0x3B03126F`, 0.002). A NaN difference does
    /// not set it (`COMISS` / `JA`).
    fn mark_change(&mut self, old: f32, new: f32) {
        const EPSILON: f32 = f32::from_bits(0x3B03_126F);
        self.dirty = self.dirty || (old - new).abs() > EPSILON;
    }

    /// Slot `+0xCC`, `0x00838FF0`: write the volume factor at `+0xA0`, marking a change.
    pub fn set_volume_a0(&mut self, v: f32) {
        self.mark_change(self.volume_a0, v);
        self.volume_a0 = v;
    }

    /// Slot `+0xD4`, `0x00839060`: write the volume factor at `+0xA4`, marking a change.
    pub fn set_volume_a4(&mut self, v: f32) {
        self.mark_change(self.volume_a4, v);
        self.volume_a4 = v;
    }

    /// Slot `+0xEC`, `0x00839120`: write the volume factor at `+0xAC`, marking a change.
    pub fn set_volume_ac(&mut self, v: f32) {
        self.mark_change(self.volume_ac, v);
        self.volume_ac = v;
    }

    /// Slot `+0x104`, `0x0083DE50`: write the volume at `+0xD4`, marking a change.
    pub fn set_volume_d4(&mut self, v: f32) {
        self.mark_change(self.volume_d4, v);
        self.volume_d4 = v;
    }

    /// Slot `+0x10C`, `0x008391D0`: write output channel `index`'s multiplier at `+0xD8 + 4 * index`, marking a
    /// change. The exe does not check the index (6 would be the state word `+0xF0`); its caller, the instance update
    /// `0x00836C70`, passes 0 to 5. `false`, with nothing written, for an index past 5.
    pub fn set_channel(&mut self, index: usize, v: f32) -> bool {
        let Some(&old) = self.channels.get(index) else {
            return false;
        };
        self.mark_change(old, v);
        self.channels[index] = v;
        true
    }

    /// Slot `+0xE4`, `0x008390F0`: write the Doppler factor at `+0xA8`. It marks no change.
    pub fn set_doppler(&mut self, factor: f32) {
        self.doppler = factor;
    }

    /// Slot `+0x128`, `0x00974D50`: the word at `+0x18`. Other classes' vtables hold the same body.
    pub fn data(&self) -> u32 {
        self.data
    }

    /// Slot `+0x12C`, `0x00974D40`: write the word at `+0x18`. Other classes' vtables hold the same body.
    pub fn set_data(&mut self, data: u32) {
        self.data = data;
    }

    /// Slot `+0x13C`, `0x00974E00`: write the word at `+0x48`. Other classes' vtables hold the same body.
    pub fn set_word_48(&mut self, v: u32) {
        self.word_48 = v;
    }

    /// Slot `+0xB4`, `0x0083E7B0`: write the state word at `+0xF0`.
    pub fn set_state(&mut self, state: u32) {
        self.state = state;
    }

    /// Slot `+0x0C`, `0x0083DC40` (which goes on at `0x0083DC72` after a SecuROM splice): give up everything the wave
    /// holds and return it to state 0. The data object loses one holder and is deleted with the last; the three
    /// stream buffers are released (reasons `0x12` to `0x14`); the filter is deleted; the volumes `+0x100` to
    /// `+0x118` return to 1.0 and `+0xFC` to `f32::MAX`. (The exe also calls slot `+0x08`, which is empty in both
    /// vtables.)
    pub fn release(&mut self, host: &mut impl WaveHost) {
        /// The word at `0x0245D99C` (SecuROM data, read from the memory dump): the holder-count bits of the data
        /// object's word `+0x04`, tested by the instruction of the splice hop `0x00581C6D`.
        const HOLDERS: u16 = 0xFFFC;
        if self.data != 0 {
            let refs = host.data_refs(self.data);
            *refs = ((*refs >> 2).wrapping_sub(1) << 2) | (*refs & 3);
            if *refs & HOLDERS == 0 {
                host.delete_data(self.data);
            }
            self.data = 0;
        }
        for (slot, reason) in [(0, 0x12), (1, 0x13), (2, 0x14)] {
            if self.buffers[slot] != 0 {
                host.release_record(self.buffers[slot], reason);
                self.buffers[slot] = 0;
            }
        }
        if self.filter != 0 {
            host.delete_filter(self.filter);
        }
        self.filter = 0;
        self.set_state(0);
        self.flags[0] = 0;
        self.flags[3] = 1;
        self.dirty = true;
        self.floats_100 = [1.0; 7];
        self.value_fc = f32::MAX;
    }

    /// Slot `+0x10` of the wave vtable, `0x0083DD60`: take `data` as the wave to play, unless the wave already has
    /// one. `bounds` goes to `+0x50`, `word_48` to `+0x48`, `start` to both `+0x40` and `+0x38`, and the state is 0.
    pub fn open(&mut self, data: u32, bounds: [u32; 2], word_48: u32, start: [u32; 2]) {
        if self.data() != 0 {
            return;
        }
        self.set_data(data);
        self.words_50 = bounds;
        self.words_40 = start;
        self.words_38 = start;
        self.set_word_48(word_48);
        self.set_state(0);
    }

    /// Slot `+0x14`, `0x0083DE00`: drop the data word, write `+0x1C` and `+0x48`, and set state 3.
    pub fn open_without_data(&mut self, word_1c: u32, word_48: u32) {
        self.set_data(0);
        self.word_1c = word_1c;
        self.set_word_48(word_48);
        self.set_state(3);
    }

    /// The DirectSound wave's slot `+0x10`, `0x00839620`: [`WaveBase::open`], then, if the wave has data, one step of
    /// [`WaveBase::update_stream`].
    pub fn open_streaming(&mut self, data: u32, bounds: [u32; 2], word_48: u32, start: [u32; 2], host: &mut impl WaveHost) {
        self.open(data, bounds, word_48, start);
        if self.data() != 0 {
            self.update_stream(host);
        }
    }

    /// Slot `+0x54`, `0x0083E140`: step the stream ([`WaveBase::update_stream`], slot `+0x98`) unless the wave has
    /// failed (state 5, slot `+0x28`, `0x00838E60`). Returns whether it stepped.
    pub fn service(&mut self, host: &mut impl WaveHost) -> bool {
        if self.state == 5 {
            return false;
        }
        self.update_stream(host);
        true
    }

    /// The DirectSound wave's slot `+0x84`, `0x0083AC00`: the play position in seconds of the wave's own sample rate
    /// (`+0x78`): the cursor `+0xCC` less the low word of `+0x50`, plus the offset `+0x58`, both unsigned. The exe
    /// computes it on the x87 stack at the thread's precision, 53 bits here.
    pub fn position_seconds(&self) -> f64 {
        let played = f64::from(self.cursor.wrapping_sub(self.words_50[0]));
        (played + f64::from(self.word_58)) / f64::from(self.format[1] as i32)
    }

    /// The DirectSound wave's slot `+0x88`, `0x0083AC40`: set the offset `+0x58` to `seconds` of the wave's sample
    /// rate, moved on to the next multiple of 128 samples (an exact multiple moves on by 128). 0.0 and -0.0 give 0.
    pub fn seek_seconds(&mut self, seconds: f32) {
        if seconds == 0.0 {
            self.word_58 = 0;
            return;
        }
        let samples = f64::from(self.format[1] as i32) * f64::from(seconds);
        let pad = 0x80 - (fistp_qword(samples) as u32 & 0x7F);
        self.word_58 = fistp_qword(samples + f64::from(pad as i32)) as u32;
    }

    /// The DirectSound wave's slot `+0x98`, `0x00839870`: one step of a streamed wave. The state (`+0xF0`) decides:
    ///
    /// * 0 asks for the first buffer at the start offset `+0x40` (and, for a looping wave that does not start at 0,
    ///   the loop buffer at 0), then goes to 1; a wave that starts at 0 and loops keeps its first buffer as its loop
    ///   buffer too.
    /// * 1 waits for the first buffer to be filled, then goes to 2.
    /// * 2 and 3 swap on the first buffer's filled byte.
    /// * 4 takes the loop buffer as the first and goes to 3.
    ///
    /// Then, with no next buffer and reading allowed, it asks for the one after the first; and in state 3, when the
    /// play offset `+0x38` has left the first buffer, the next one takes its place. A wave with no first buffer, or a
    /// bad one, fails (state 5).
    pub fn update_stream(&mut self, host: &mut impl WaveHost) {
        if self.data == 0 || self.state == 5 {
            return;
        }
        let next_state = match self.state {
            4 => {
                if self.buffers[2] == 0 {
                    self.set_state(5);
                    return;
                }
                host.release_record(self.buffers[0], 0x28);
                self.buffers[0] = self.buffers[2];
                host.record(self.buffers[0]).hold(0x26);
                Some(3)
            }
            0 => {
                let start = wide(self.words_40);
                if start != 0 {
                    if self.loops != 0 {
                        self.buffers[2] = host.read(0);
                    }
                    self.buffers[0] = host.read(start);
                } else {
                    self.buffers[0] = host.read(0);
                    if self.buffers[0] != 0 && self.loops != 0 {
                        self.buffers[2] = self.buffers[0];
                        host.record(self.buffers[0]).hold(0x27);
                    }
                }
                if self.buffers[0] != 0 && host.record(self.buffers[0]).header.flag_b == 0 {
                    Some(1)
                } else {
                    if self.buffers[2] != 0 {
                        host.release_record(self.buffers[2], 0x24);
                        self.buffers[2] = 0;
                    }
                    self.set_state(5);
                    return;
                }
            }
            1 => {
                let bad = self.buffers[0] == 0 || host.record(self.buffers[0]).header.flag_b != 0;
                if bad {
                    self.set_state(5);
                    return;
                }
                if host.record(self.buffers[0]).header.flag_a == 0 {
                    return;
                }
                Some(2)
            }
            state @ (2 | 3) => {
                if self.buffers[0] == 0 {
                    host.release_buffers(self);
                    return;
                }
                let filled = host.record(self.buffers[0]).header.flag_a != 0;
                match (state, filled) {
                    (2, true) => Some(3),
                    (3, false) => Some(2),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(state) = next_state {
            self.set_state(state);
        }
        // States above 5 reach here with whatever `+0x20` holds; the exe faults on an empty one.
        if self.buffers[0] == 0 {
            return;
        }
        if self.buffers[1] == 0 && host.may_read_ahead() {
            let first = host.record(self.buffers[0]);
            let end = first.offset().wrapping_add(u64::from(first.header.frames));
            self.buffers[1] = host.read(end.wrapping_sub(wide(self.words_50)));
        }
        let first = host.record(self.buffers[0]);
        let from = first.offset().wrapping_sub(wide(self.words_50));
        let size = u64::from(first.header.frames);
        if self.state != 3 {
            return;
        }
        let play = wide(self.words_38);
        if play < from || from.wrapping_add(size) <= play {
            host.release_record(self.buffers[0], 0x25);
            self.buffers[0] = self.buffers[1];
            self.buffers[1] = 0;
        }
    }
}

/// A 64-bit word the exe holds as low and high halves.
fn wide(w: [u32; 2]) -> u64 {
    u64::from(w[0]) | (u64::from(w[1]) << 32)
}

/// x87 `FISTP qword` with the rounding control set to chop: `i64::MIN` for a NaN and out of range.
fn fistp_qword(v: f64) -> i64 {
    if (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&v) {
        v as i64
    } else {
        i64::MIN
    }
}

/// A stream buffer record, what `+0x20` / `+0x24` / `+0x28` of a wave point at.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StreamRecord {
    /// The words `0x008393D0` reads too: `+0x38` (here the low word of the buffer's file offset), `+0x44` (here its
    /// size in bytes), `+0x48`, the filled byte `+0x4C` and the failed byte `+0x4D`.
    pub header: ChunkHeader,
    /// `+0x3C`: the high word of the file offset.
    pub offset_hi: u32,
    /// `+0x50`: entries of the log at `+0x54`.
    pub log_len: u32,
    /// `+0x54`: who took hold of the buffer.
    pub log: [u32; 8],
    /// `+0x98`, a 16-bit holder count.
    pub refs: u16,
}

impl StreamRecord {
    fn offset(&self) -> u64 {
        wide([self.header.bytes, self.offset_hi])
    }

    /// Note `who` in the log if it has room, and count one holder more.
    fn hold(&mut self, who: u32) {
        if let Some(entry) = self.log.get_mut(self.log_len as usize) {
            *entry = who;
            self.log_len += 1;
        }
        self.refs = self.refs.wrapping_add(1);
    }
}

/// What a wave calls outside itself: the objects its words point at and the streaming code, which
/// [`crate::stream`] implements over its region reads.
pub trait WaveHost {
    /// The word `+0x04` of the data object `data`.
    fn data_refs(&mut self, data: u32) -> &mut u16;
    /// The data object's vtable `+0x04` with argument 1: delete it.
    fn delete_data(&mut self, data: u32);
    /// The filter's vtable `+0x00` with argument 1: delete it.
    fn delete_filter(&mut self, filter: u32);
    /// The stream buffer record at `record`.
    fn record(&mut self, record: u32) -> &mut StreamRecord;
    /// `0x00833380` (`ecx` = the reason, `edi` = the record): let a buffer go.
    fn release_record(&mut self, record: u32, reason: u32);
    /// `0x0083E060`: ask for the buffer at `offset` of the wave's data; the record, or 0.
    fn read(&mut self, offset: u64) -> u32;
    /// The object `0x00830610` returns, asked through its vtable `+0x20` whether another read may be queued.
    fn may_read_ahead(&mut self) -> bool;
    /// The wave's slot `+0x20`, `0x0083E000`: release all three buffers, then set state 5 (`0x0083E04C`..
    /// `0x0083E055`, slot `+0x24`).
    fn release_buffers(&mut self, wave: &mut WaveBase);
}

impl PcmSource {
    /// Samples **already at the mixer rate**.
    pub fn new(data: Vec<i16>, channels: usize) -> PcmSource {
        PcmSource {
            data: PcmData::Resident(data),
            channels: channels.max(1),
            pos: 0,
            freq: None,
            dst_rate: None,
            base: Box::new(WaveBase::construct()),
            finished: false,
        }
    }

    /// A clip that plays at `src_rate` Hz into a `dst_rate` mixer.
    pub fn with_rate(data: Vec<i16>, channels: usize, src_rate: u32, dst_rate: u32) -> PcmSource {
        PcmSource {
            freq: Some(src_rate),
            dst_rate: Some(dst_rate),
            ..PcmSource::new(data, channels)
        }
    }

    /// Wave vtable `+0x144`, `0x00839290`: write the words at `+0x38` and `+0x3C`.
    pub fn set_words_38(&mut self, a: u32, b: u32) {
        self.base.words_38 = [a, b];
    }

    /// The words at `+0x38` / `+0x3C`.
    pub fn words_38(&self) -> [u32; 2] {
        self.base.words_38
    }

    /// `0x008393B0`: write the words at `+0x40` and `+0x44`.
    pub fn set_words_40(&mut self, a: u32, b: u32) {
        self.base.words_40 = [a, b];
    }

    /// The words at `+0x40` / `+0x44`.
    pub fn words_40(&self) -> [u32; 2] {
        self.base.words_40
    }

    /// `0x008392C0`: write the words at `+0x50` and `+0x54`.
    pub fn set_words_50(&mut self, a: u32, b: u32) {
        self.base.words_50 = [a, b];
    }

    /// The words at `+0x50` / `+0x54`.
    pub fn words_50(&self) -> [u32; 2] {
        self.base.words_50
    }

    /// `0x008392F0`: write the float at `+0xB0`.
    pub fn set_value_b0(&mut self, v: f32) {
        self.base.value_b0 = v;
    }

    /// The float at `+0xB0`.
    pub fn value_b0(&self) -> f32 {
        self.base.value_b0
    }

    /// `0x00839320`: write the float at `+0xB4`.
    pub fn set_value_b4(&mut self, v: f32) {
        self.base.value_b4 = v;
    }

    /// The float at `+0xB4`.
    pub fn value_b4(&self) -> f32 {
        self.base.value_b4
    }

    /// A streamed clip that plays at `src_rate` Hz into a `dst_rate` mixer.
    pub fn streamed(stream: StreamedPcm, channels: usize, src_rate: u32, dst_rate: u32) -> PcmSource {
        PcmSource { data: PcmData::Streamed(stream), ..PcmSource::with_rate(Vec::new(), channels, src_rate, dst_rate) }
    }

    /// Play the wave `1 + loops` times back to back, as the engine plays a wave whose loop count is
    /// `loops` (a multi-wave group's `+0x2C`, carried to the wave's `+0xBC` by `FUN_00837830`). At the
    /// end of the data `FUN_00839e90` reads the count (wave vtable `+0x110`, `0x0099C6C0`): 0 stops
    /// the wave; otherwise the read position drops by the data length — so playback resumes at the
    /// start, keeping the overshoot — and, the count being positive, it is set to count − 1 (vtable
    /// `+0x114`, `0x00839230`). `0xFF` is 255 like any other count: 256 plays.
    pub fn with_loops(mut self, loops: u32) -> PcmSource {
        self.base.loops = loops;
        if let PcmData::Streamed(s) = &mut self.data {
            s.set_loops(loops);
        }
        self
    }

    /// Whether the samples are streamed: such a source holds region nodes until it is dropped.
    fn is_streamed(&self) -> bool {
        matches!(self.data, PcmData::Streamed(_))
    }

    /// Play on at `src_rate` Hz (a pitch change). Only a source built with
    /// [`with_rate`](Self::with_rate) knows its mixer rate.
    pub fn set_source_rate(&mut self, src_rate: u32) -> Result<(), MixerError> {
        match self.dst_rate {
            Some(dst) if dst > 0 => {
                self.freq = Some(src_rate);
                Ok(())
            }
            _ => Err(MixerError::NoMixerRate),
        }
    }

    /// The playback frequency, if it was given.
    pub fn source_rate(&self) -> Option<u32> {
        self.freq
    }

    /// Start at `seconds` into the wave (wave vtable `+0x88`), counted at its own rate. A stream that has
    /// not opened yet reads from there.
    pub fn seek(&mut self, seconds: f32) {
        let rate = self.freq.or(self.dst_rate).unwrap_or(0);
        self.pos = ((f64::from(seconds) * f64::from(rate)) as i64) << 32;
        if let PcmData::Streamed(s) = &mut self.data {
            s.set_start(u64::try_from(self.pos >> 32).unwrap_or(0));
        }
    }

    /// The read position in seconds (wave vtable `+0x84`), counted at the playback frequency.
    pub fn position(&self) -> Option<f32> {
        let rate = self.freq.or(self.dst_rate).filter(|r| *r > 0)?;
        Some((self.pos_int() as f64 / f64::from(rate)) as f32)
    }

    /// Set the Doppler factor (wave `+0xA8`, vtable `+0xE4`). Only a source built with
    /// [`with_rate`](Self::with_rate) has a frequency to scale.
    pub fn set_doppler(&mut self, factor: f32) -> Result<(), MixerError> {
        if self.freq.is_none() {
            return Err(MixerError::NoMixerRate);
        }
        self.base.set_doppler(factor);
        Ok(())
    }

    /// The frequency the kernel steps at (`FUN_0083e170`): the set frequency as a single times the
    /// Doppler factor, on the x87 stack (the product of two singles is exact in double), truncated
    /// (`fistp` with the rounding control set to chop) and kept to its low 32 bits.
    fn mixing_freq(&self, f: u32) -> u32 {
        (f64::from(f as f32) * f64::from(self.base.doppler)).trunc() as i64 as u32
    }

    fn frames(&self) -> i64 {
        self.data.frames(self.channels)
    }

    fn pos_int(&self) -> i64 {
        self.pos >> 32
    }

    /// `(freq << 32) / rate` (`FUN_00839fd0`: `__allshl` then `__alldiv`).
    fn step(&self, rate: u32) -> i64 {
        match self.freq {
            None => 1 << 32,
            Some(f) => (i64::from(self.mixing_freq(f)) << 32) / i64::from(rate.max(1)),
        }
    }

    /// `FUN_00839e90`: at the end of the data, wrap (true) or stop (false).
    fn end_of_data(&mut self) -> bool {
        let len = self.frames();
        if self.base.loops == 0 {
            self.pos = len << 32;
            self.finished = true;
            return false;
        }
        self.pos -= len << 32;
        self.base.loops -= 1;
        if let PcmData::Streamed(s) = &mut self.data {
            s.wrapped();
        }
        true
    }

    /// Whether the wave runs in this mix: a stream only in states 3 and 4 (`0x00839AE0`), and not at all
    /// once it has failed, which finishes it.
    fn begin_mix(&mut self) -> bool {
        match &mut self.data {
            PcmData::Resident(_) => true,
            PcmData::Streamed(s) => {
                if s.state() == 5 {
                    self.finished = true;
                    return false;
                }
                s.begin_mix()
            }
        }
    }

    /// Give a stream its play position.
    fn end_mix(&mut self) {
        let at = u64::try_from(self.pos >> 32).unwrap_or(0);
        if let PcmData::Streamed(s) = &mut self.data {
            s.end_mix(at);
        }
    }

    /// `FUN_0083a440`: advance `frames` output frames without mixing.
    fn advance_silent(&mut self, frames: usize, rate: u32) {
        if !self.begin_mix() {
            return;
        }
        self.pos = self.pos.wrapping_add(self.step(rate).wrapping_mul(frames as i64));
        while self.pos_int() >= self.frames() {
            if !self.end_of_data() {
                break;
            }
        }
        self.end_mix();
    }

    /// `FUN_00839fd0` / `FUN_0083a200`: mix `frames` output frames into the 6-channel `scratch` with
    /// integer gains `g`.
    fn mix(&mut self, scratch: &mut [i32], frames: usize, rate: u32, g: [i32; 6]) {
        if self.begin_mix() {
            self.kernel(scratch, frames, rate, g);
            self.end_mix();
        }
    }

    /// The kernel loop of [`PcmSource::mix`].
    fn kernel(&mut self, scratch: &mut [i32], frames: usize, rate: u32, g: [i32; 6]) {
        let step = self.step(rate);
        let len = self.frames();
        let mut left = frames as i64;
        let mut off = 0usize;
        loop {
            if self.pos_int() >= len && !self.end_of_data() {
                return;
            }
            // The one chunk of an embedded wave spans the whole data (FUN_00839480 / FUN_00839820).
            let mut n = ((len << 32) - self.pos) / step.max(1);
            if n == 0 {
                n = 1;
            }
            if left <= n {
                n = left;
            }
            for f in 0..n as usize {
                let i = self.pos_int() as usize;
                let o = &mut scratch[(off + f) * 6..(off + f) * 6 + 6];
                if self.channels == 1 {
                    let s = i32::from(self.data.sample(i, 0, 1));
                    for c in 0..6 {
                        o[c] = o[c].wrapping_add(s.wrapping_mul(g[c]) >> 15);
                    }
                } else {
                    let l = i32::from(self.data.sample(i, 0, 2));
                    let r = i32::from(self.data.sample(i, 1, 2));
                    stereo_frame(o, l, r, g);
                }
                self.pos = self.pos.wrapping_add(step);
            }
            left -= n;
            off += n as usize;
            if left == 0 {
                return;
            }
        }
    }
}

/// One stereo frame into six outputs (`FUN_0083eb00`, `param_5 == 6`), shortcuts included: gains at
/// or above `0xFFEC` on exactly one output pair add the samples doubled there only; gains at or above
/// `0x14` on exactly one pair mix that pair only; otherwise left feeds 0, 2, 4 and right 1, 3, 5.
fn stereo_frame(o: &mut [i32], l: i32, r: i32, g: [i32; 6]) {
    let bits = |min: i32| g.iter().enumerate().fold(0u8, |b, (i, &v)| b | (u8::from(v >= min) << i));
    let near_two = bits(0xFFEC);
    let audible = bits(0x14);
    let pair = |o: &mut [i32], k: usize, a: i32, b: i32| {
        o[k] = o[k].wrapping_add(a);
        o[k + 1] = o[k + 1].wrapping_add(b);
    };
    match (near_two, audible) {
        (3, _) => pair(o, 0, l * 2, r * 2),
        (0xC, _) => pair(o, 2, l * 2, r * 2),
        (0x30, _) => pair(o, 4, l * 2, r * 2),
        (_, 3) => pair(o, 0, l.wrapping_mul(g[0]) >> 15, r.wrapping_mul(g[1]) >> 15),
        (_, 0xC) => pair(o, 2, l.wrapping_mul(g[2]) >> 15, r.wrapping_mul(g[3]) >> 15),
        (_, 0x30) => pair(o, 4, l.wrapping_mul(g[4]) >> 15, r.wrapping_mul(g[5]) >> 15),
        _ => {
            for k in (0..6).step_by(2) {
                pair(o, k, g[k].wrapping_mul(l) >> 15, g[k + 1].wrapping_mul(r) >> 15);
            }
        }
    }
}

impl SampleSource for PcmSource {
    /// The samples the wave's kernel reads (the integer read position, no interpolation), with its
    /// loop handling; mono data is repeated on every channel.
    fn fill(&mut self, out: &mut [i16], channels: usize) -> usize {
        let want = out.len() / channels.max(1);
        let rate = self.dst_rate.unwrap_or(1);
        let step = self.step(rate);
        let mut written = 0;
        while written < want {
            if self.pos_int() >= self.frames() && !self.end_of_data() {
                break;
            }
            let i = self.pos_int() as usize;
            for ch in 0..channels {
                let c = ch.min(self.channels - 1);
                out[written * channels + ch] = self.data.sample(i, c, self.channels);
            }
            self.pos = self.pos.wrapping_add(step);
            written += 1;
        }
        written
    }
    fn is_finished(&self) -> bool {
        self.finished || (self.pos_int() >= self.frames() && self.base.loops == 0)
    }
    fn reset(&mut self) {
        self.pos = 0;
        self.finished = false;
    }
}

/// A sine test tone — a deterministic source for tests (its RMS is measurable, so gain/attenuation is
/// observable end-to-end through the mixer).
#[derive(Clone, Debug)]
pub struct ToneSource {
    freq: f32,
    sample_rate: f32,
    amplitude: i16,
    phase: f32,
    remaining: usize, // frames left
}

impl ToneSource {
    /// A `freq`-Hz tone at `amplitude` for `frames` frames.
    pub fn new(freq: f32, sample_rate: u32, amplitude: i16, frames: usize) -> ToneSource {
        ToneSource {
            freq,
            sample_rate: sample_rate as f32,
            amplitude,
            phase: 0.0,
            remaining: frames,
        }
    }
}

impl SampleSource for ToneSource {
    fn fill(&mut self, out: &mut [i16], channels: usize) -> usize {
        let want = (out.len() / channels).min(self.remaining);
        let step = std::f32::consts::TAU * self.freq / self.sample_rate;
        for f in 0..want {
            let s = (self.phase.sin() * self.amplitude as f32) as i16;
            for ch in 0..channels {
                out[f * channels + ch] = s;
            }
            self.phase = (self.phase + step) % std::f32::consts::TAU;
        }
        self.remaining -= want;
        want
    }
    fn is_finished(&self) -> bool {
        self.remaining == 0
    }
    fn reset(&mut self) {
        self.phase = 0.0;
    }
}

/// Why a mixer voice could not be adjusted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MixerError {
    /// No source is attached to the voice.
    NotAttached(VoiceId),
    /// The voice's source is not a [`PcmSource`], so it has no playback rate to change.
    NotPcm(VoiceId),
    /// The PCM source was built without a mixer rate ([`PcmSource::new`]).
    NoMixerRate,
}

impl std::fmt::Display for MixerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MixerError::NotAttached(id) => write!(f, "mixer: voice {} has no source", id.0),
            MixerError::NotPcm(id) => write!(f, "mixer: voice {}'s source is not PCM", id.0),
            MixerError::NoMixerRate => write!(f, "mixer: the PCM source was built without a mixer rate"),
        }
    }
}

impl std::error::Error for MixerError {}

/// Which source a voice's wave mixes through.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SourceKey {
    /// The shared 2D source for waves of up to two channels (engine `+0x1AC`).
    Flat,
    /// The shared 2D source for wider waves (engine `+0x1A8`).
    FlatWide,
    /// A per-emitter (3D) source.
    Emitter(u32),
}

/// A positional wave's 3D parameters (wave `+0x5C`..`+0x70`), copied from its group's `+0x14`..`+0x28`
/// when its instance plays through an emitter (`FUN_00837830` at `0x00837C08`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wave3d {
    /// Group `+0x18`: the distance up to which the wave is at full volume.
    pub min_distance: f32,
    /// Group `+0x1C`: the distance from which it is silent.
    pub max_distance: f32,
    /// Group `+0x24`: the exponent of the fall-off between them.
    pub exponent: f32,
    /// Group `+0x28`: how much of the source's Doppler factor the wave takes.
    pub doppler_scale: f32,
}

/// An emitter's place and motion (the source holder's `+0x2C` position and `+0x5C` velocity).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Emitter {
    key: u32,
    position: Vec3,
    velocity: Vec3,
}

/// A voice's source: a decoded clip, or any other source at the mixer rate.
enum VoiceSource {
    Pcm(PcmSource),
    Other(Box<dyn SampleSource>),
}

/// Per-voice mixing state beyond the FSM state in [`VoicePool`].
struct MixVoice {
    source: VoiceSource,
    /// The wave's 3D parameters, when it plays through an emitter.
    wave3d: Option<Wave3d>,
    /// The wave's distance volume (wave `+0xAC`), set every pass for a positional wave.
    distance_volume: f32,
    /// The instance's six output-channel multipliers (wave `+0xD8`..`+0xEC`).
    channels: [f32; 6],
    /// Which source it mixes through.
    key: SourceKey,
    /// The kind-9 filter, when the voice's cue has one.
    filter: Option<Biquad>,
    /// Attach order (the order `FUN_00838710` adds waves to a source).
    order: u64,
}

/// Mixer configuration.
#[derive(Clone, Copy, Debug)]
pub struct MixerConfig {
    /// Output sample rate. 44100 with EAX/enabled, else 22050 (`GetOutputSampleRate` `FUN_008305d0`).
    pub sample_rate: u32,
    /// Device output channels: 1, 2, or 6 and more (see the module docs).
    pub channels: usize,
}

impl Default for MixerConfig {
    fn default() -> Self {
        MixerConfig {
            sample_rate: 44100,
            channels: 2,
        }
    }
}

/// The software mixer: owns per-voice sources and renders them into int16 buffers.
pub struct Mixer {
    cfg: MixerConfig,
    voices: HashMap<VoiceId, MixVoice>,
    /// Emitter sources in creation order.
    emitters: Vec<Emitter>,
    /// Listener slot 0, which the mix reads ([`crate::spatial`]).
    listener: Listener,
    next_order: u64,
    /// The int32 accumulator (six per frame).
    accum: Vec<i32>,
    /// The source scratch `DAT_00FC34B0` (six per frame); what lies past the mixed frames persists,
    /// as in the engine's static buffer.
    scratch: Vec<i32>,
    /// A mono fill buffer for non-PCM sources.
    fill: Vec<i16>,
}

impl Mixer {
    /// A mixer with the given config. Panics on 3–5 output channels, which have no mapping from the
    /// engine's 5.1 mix here.
    pub fn new(cfg: MixerConfig) -> Mixer {
        assert!(
            matches!(cfg.channels, 1 | 2) || cfg.channels >= ENGINE_CHANNELS,
            "mixer: {} output channels; the engine mixes 5.1 and this mixer maps it to 1, 2 or 6+",
            cfg.channels
        );
        Mixer {
            cfg,
            voices: HashMap::new(),
            emitters: Vec::new(),
            listener: ListenerSet::default().mix_listener().to_owned(),
            next_order: 0,
            accum: Vec::new(),
            scratch: Vec::new(),
            fill: Vec::new(),
        }
    }

    /// Output config.
    pub fn config(&self) -> MixerConfig {
        self.cfg
    }

    /// Frames rendered per 45 ms mixer tick at the current sample rate.
    pub fn frames_per_tick(&self) -> usize {
        (self.cfg.sample_rate as u64 * MIXER_TICK_MS as u64 / 1000) as usize
    }

    fn insert(&mut self, id: VoiceId, source: VoiceSource) {
        let order = self.next_order;
        self.next_order += 1;
        self.voices.insert(
            id,
            MixVoice {
                source,
                wave3d: None,
                distance_volume: 1.0,
                channels: [1.0; 6],
                key: SourceKey::Flat,
                filter: None,
                order,
            },
        );
    }

    /// Attach a sample source to a voice (it mixes through the 2D source until told otherwise).
    pub fn attach(&mut self, id: VoiceId, source: Box<dyn SampleSource>) {
        self.insert(id, VoiceSource::Other(source));
    }

    /// Attach a decoded clip ([`set_source_rate`](Self::set_source_rate) changes its frequency).
    pub fn attach_pcm(&mut self, id: VoiceId, source: PcmSource) {
        let key = if source.channels > 2 { SourceKey::FlatWide } else { SourceKey::Flat };
        self.insert(id, VoiceSource::Pcm(source));
        if let Some(v) = self.voices.get_mut(&id) {
            v.key = key;
        }
    }

    /// A PCM voice's playback frequency.
    pub fn source_rate(&self, id: VoiceId) -> Result<Option<u32>, MixerError> {
        match self.voices.get(&id) {
            None => Err(MixerError::NotAttached(id)),
            Some(MixVoice { source: VoiceSource::Pcm(p), .. }) => Ok(p.source_rate()),
            Some(_) => Err(MixerError::NotPcm(id)),
        }
    }

    /// A PCM voice's read position in seconds.
    pub fn position(&self, id: VoiceId) -> Option<f32> {
        match self.voices.get(&id) {
            Some(MixVoice { source: VoiceSource::Pcm(p), .. }) => p.position(),
            _ => None,
        }
    }

    /// Whether a voice has a source attached.
    pub fn is_attached(&self, id: VoiceId) -> bool {
        self.voices.contains_key(&id)
    }

    /// Change a PCM voice's playback frequency to `src_rate` Hz.
    pub fn set_source_rate(&mut self, id: VoiceId, src_rate: u32) -> Result<(), MixerError> {
        match self.voices.get_mut(&id) {
            None => Err(MixerError::NotAttached(id)),
            Some(MixVoice { source: VoiceSource::Pcm(p), .. }) => p.set_source_rate(src_rate),
            Some(_) => Err(MixerError::NotPcm(id)),
        }
    }

    /// Detach a voice's source (on stop/steal/finish).
    pub fn detach(&mut self, id: VoiceId) {
        self.voices.remove(&id);
    }

    /// Place an emitter (created on first use, in creation order).
    pub fn set_emitter(&mut self, key: u32, position: Vec3, velocity: Vec3) {
        match self.emitters.iter_mut().find(|e| e.key == key) {
            Some(e) => {
                e.position = position;
                e.velocity = velocity;
            }
            None => self.emitters.push(Emitter { key, position, velocity }),
        }
    }

    /// Whether an emitter has been placed (its source exists, and has its place in the mix order).
    pub fn has_emitter(&self, key: u32) -> bool {
        self.emitters.iter().any(|e| e.key == key)
    }

    /// Drop the emitters `held` answers `false` for, except those a voice's source still mixes through. The rest
    /// keep their places in the mix order.
    pub fn retain_emitters(&mut self, held: impl Fn(u32) -> bool) {
        let voices = &self.voices;
        self.emitters.retain(|e| held(e.key) || voices.values().any(|v| v.key == SourceKey::Emitter(e.key)));
    }

    /// Number of emitters placed.
    pub fn emitter_count(&self) -> usize {
        self.emitters.len()
    }

    /// Set the listener the mix reads (slot 0).
    pub fn set_listener(&mut self, listener: Listener) {
        self.listener = listener;
    }

    /// Give a voice its 3D parameters (it must mix through an emitter).
    pub fn set_wave_3d(&mut self, id: VoiceId, params: Wave3d) {
        if let Some(v) = self.voices.get_mut(&id) {
            v.wave3d = Some(params);
        }
    }

    /// A voice's distance volume (wave `+0xAC`) after the last pass.
    pub fn distance_volume(&self, id: VoiceId) -> Option<f32> {
        self.voices.get(&id).map(|v| v.distance_volume)
    }

    /// A PCM voice's frequency after its Doppler factor (what the kernel steps at).
    pub fn mixing_rate(&self, id: VoiceId) -> Result<Option<u32>, MixerError> {
        match self.voices.get(&id) {
            None => Err(MixerError::NotAttached(id)),
            Some(MixVoice { source: VoiceSource::Pcm(p), .. }) => Ok(p.freq.map(|f| p.mixing_freq(f))),
            Some(_) => Err(MixerError::NotPcm(id)),
        }
    }

    /// Set a voice's six output-channel multipliers (wave vtable `+0x10C`).
    pub fn set_output_channels(&mut self, id: VoiceId, channels: [f32; 6]) {
        if let Some(v) = self.voices.get_mut(&id) {
            v.channels = channels;
        }
    }

    /// Route a voice through a source. An emitter must be placed first
    /// ([`set_emitter`](Self::set_emitter)); routing to an unplaced one panics.
    pub fn set_source(&mut self, id: VoiceId, key: SourceKey) {
        if let SourceKey::Emitter(e) = key {
            assert!(
                self.emitters.iter().any(|x| x.key == e),
                "mixer: voice {} routed to emitter {e}, which has no position",
                id.0
            );
        }
        if let Some(v) = self.voices.get_mut(&id) {
            v.key = key;
        }
    }

    /// Give a voice the kind-9 filter (`FUN_00839db0`).
    pub fn add_filter(&mut self, id: VoiceId) {
        if let Some(v) = self.voices.get_mut(&id) {
            v.filter = Some(Biquad::new());
        }
    }

    /// Hand a voice's filter its two parameters (`FUN_0083e5c0` → `SetParam` 0 and 1).
    pub fn set_filter_params(&mut self, id: VoiceId, a: f32, b: f32) {
        if let Some(f) = self.voices.get_mut(&id).and_then(|v| v.filter.as_mut()) {
            f.set_param(0, a);
            f.set_param(1, b);
        }
    }

    /// A voice's filter, if it has one.
    pub fn filter(&self, id: VoiceId) -> Option<&Biquad> {
        self.voices.get(&id).and_then(|v| v.filter.as_ref())
    }

    /// Number of voices with a live source.
    pub fn active_sources(&self) -> usize {
        self.voices.len()
    }

    /// **MixSources** (`FUN_00836610`): render `frames` frames of every audible voice into `out`
    /// (interleaved, device-channel-wide) through the engine's source path (module docs).
    /// `category_gain(category_id)` supplies the category volume the instance multiplies in before
    /// its `[0, 1]` clamp.
    pub fn mix(&mut self, pool: &mut VoicePool, out: &mut [i16], category_gain: impl Fn(u32) -> f32) {
        let dev = self.cfg.channels;
        let frames = out.len() / dev;
        let rate = self.cfg.sample_rate;
        let n = frames * ENGINE_CHANNELS;
        self.accum.clear();
        self.accum.resize(n, 0);
        if self.scratch.len() < n {
            self.scratch.resize(n, 0);
        }
        let mut finished: Vec<VoiceId> = Vec::new();

        // A stream's wave gives its region nodes back when its instance is gone (`0x008395B0`, from the
        // instance's release): a stopped voice's source goes here.
        self.voices.retain(|&id, v| {
            !matches!(&v.source, VoiceSource::Pcm(p) if p.is_streamed())
                || pool.get(id).is_some_and(|x| x.state != InstanceState::Free && !x.state.is_terminal())
        });

        let mut keys: Vec<SourceKey> = self.emitters.iter().map(|e| SourceKey::Emitter(e.key)).collect();
        keys.push(SourceKey::Flat);
        keys.push(SourceKey::FlatWide);
        for key in keys {
            let mut ids: Vec<(u64, VoiceId)> =
                self.voices.iter().filter(|(_, v)| v.key == key).map(|(id, v)| (v.order, *id)).collect();
            if ids.is_empty() {
                continue;
            }
            ids.sort_unstable_by_key(|(order, _)| *order);
            // FUN_0083ade0: zero the scratch; a 2D source's gains are 1.0 and its Doppler factor is
            // not computed (FUN_0083b120 hands its waves 1.0).
            for s in &mut self.scratch[..n] {
                *s = 0;
            }
            let mut gains = [1.0f32; 6];
            let (mut source_doppler, mut distance) = (None, 0.0f32);
            if let SourceKey::Emitter(e) = key {
                let em = *self.emitters.iter().find(|x| x.key == e).expect("listed");
                let s = spatial::speaker_gains(em.position, &self.listener, spatial::PROXIMITY_RADIUS);
                // FUN_0083afc0 applies +0x1C, +0x20, +0x2C, +0x30, +0x24, +0x28 to channels 0..5; +0x30
                // (LFE) stays at the constructor's 0.0.
                gains = [s[0], s[1], s[4], 0.0, s[2], s[3]];
                source_doppler = Some(spatial::source_doppler(em.position, em.velocity, &self.listener));
                distance = spatial::listener_distance(em.position, &self.listener);
            }
            for (_, id) in ids {
                let Some(voice) = pool.get(id).filter(|v| v.state.is_audible()) else { continue };
                // FUN_00836c70 clamps the instance volume (0x008373AA); FUN_0083e1d0 clamps to [0, 2].
                let d = (voice.gain * voice.fade * category_gain(u32::from(voice.category))).clamp(0.0, 1.0);
                let mv = self.voices.get_mut(&id).expect("listed");
                // FUN_00839ae0: a positional wave's distance volume (FUN_0083d3a0), then its Doppler
                // factor (FUN_0083b120 scales the source's by the wave's +0x70; clamped to [0.1, 2]).
                if let Some(w) = mv.wave3d {
                    mv.distance_volume = spatial::distance_volume(distance, w.min_distance, w.max_distance, w.exponent);
                }
                let doppler = match source_doppler {
                    Some(sd) => spatial::wave_doppler(sd, mv.wave3d.map_or(0.0, |w| w.doppler_scale)),
                    None => spatial::wave_doppler(1.0, 0.0),
                };
                match &mut mv.source {
                    VoiceSource::Pcm(p) => {
                        if p.freq.is_some() {
                            p.set_doppler(doppler).expect("a PCM source with a frequency");
                        } else {
                            assert_eq!(doppler, 1.0, "mixer: voice {} has no frequency to Doppler-shift", id.0);
                        }
                    }
                    VoiceSource::Other(_) => {
                        assert_eq!(doppler, 1.0, "mixer: voice {} is not PCM and cannot be Doppler-shifted", id.0)
                    }
                }
                // FUN_0083e1d0: master = d × ((ac × a4) × a0), gain[c] = ch[c] × that; a4 and a0 are
                // 1.0, so the product is d × ac exactly.
                let f = d * mv.distance_volume;
                let master = trunc_i32(f.clamp(0.0, 2.0) * 32768.0);
                let mut g = [0i32; 6];
                for (c, gc) in g.iter_mut().enumerate() {
                    *gc = trunc_i32((mv.channels[c] * f).clamp(0.0, 2.0) * 32768.0);
                }
                match &mut mv.source {
                    VoiceSource::Pcm(p) => {
                        if master > 0x13 {
                            p.mix(&mut self.scratch, frames, rate, g);
                        } else {
                            p.advance_silent(frames, rate);
                        }
                        if p.is_finished() {
                            finished.push(id);
                        }
                    }
                    VoiceSource::Other(src) => {
                        self.fill.clear();
                        self.fill.resize(frames, 0);
                        let got = src.fill(&mut self.fill, 1);
                        if master > 0x13 {
                            for (frame, &s) in self.scratch.chunks_exact_mut(6).zip(&self.fill[..got]) {
                                let s = i32::from(s);
                                for (o, gc) in frame.iter_mut().zip(g) {
                                    *o = o.wrapping_add(s.wrapping_mul(gc) >> 15);
                                }
                            }
                        }
                        if got < frames && src.is_finished() {
                            finished.push(id);
                        }
                    }
                }
                if let Some(filter) = mv.filter.as_mut() {
                    let wave_channels = match &mv.source {
                        VoiceSource::Pcm(p) => p.channels,
                        VoiceSource::Other(_) => 1,
                    };
                    filter.process(&mut self.scratch, n, wave_channels, rate);
                }
            }
            // FUN_0083afc0.
            for (acc, src) in self.accum.chunks_exact_mut(6).zip(self.scratch[..n].chunks_exact(6)) {
                for ((a, &s), gc) in acc.iter_mut().zip(src).zip(gains) {
                    *a = trunc_i32(s as f32 * gc + *a as f32);
                }
            }
        }

        // FUN_0083cbf0 (packssdw), then the device's channels.
        for f in 0..frames {
            for d in 0..dev {
                let s = if d < ENGINE_CHANNELS { self.accum[f * 6 + d] } else { 0 };
                out[f * dev + d] = s.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            }
        }

        for id in finished {
            pool.mark_finished(id);
            self.voices.remove(&id);
        }
    }
}

/// `0x0083EF80` (`esi` = the channel count): the size in bytes of one channel's block in a streamed chunk, memoised by the
/// exe in the table at `0x00DFE518` (slots 1 to 6 start at -1, which the vectors run with). With `n` = `4 * channels`
/// truncated to 16 bits the value is `n + 8 * ((((63 * n + 7) >> 3) + 7) >> 3)`; 0 above 6 channels. `None` for a count
/// of 0 or below: the exe reads the table slot at `0x00DFE518 + 4 * channels`, whose word the port does not hold (slot 0
/// holds `0x0198DAD8` in the image, and the slots before it are other data). Its callers: `0x008393D0` (twice) and `0x00839760`.
pub fn chunk_block_size(channels: i32) -> Option<u32> {
    match channels {
        i32::MIN..=0 => None,
        1..=6 => {
            // The exe's `& 0xFFFF` and its rounding bias for negative values (`CDQ; AND EDX,7`) do nothing for 4 to 24.
            let n = channels as u32 * 4;
            let a = (n * 63 + 7) >> 3;
            let b = (a + 7) >> 3;
            Some(n + b * 8)
        }
        _ => Some(0),
    }
}

/// What `0x008393D0` writes to the record `edi` points at (`0x18` bytes), as the port holds it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChunkGeometry {
    /// `+0x0`: the chunk's byte count less the amount trimmed.
    pub size: u32,
    /// `+0x4`: the chunk header's word `+0x44`.
    pub frames: u32,
    /// `+0x8`: `size` per unit.
    pub size_units: u32,
    /// `+0xC`: `frames` per unit.
    pub frame_units: u32,
    /// `+0x10`: the chunk header's word `+0x48`.
    pub extra: u32,
    /// `+0x14`: the header's byte `+0x4C` is set and its byte `+0x4D` is clear.
    pub flag: bool,
}

/// The words `0x008393D0` reads from the chunk header (`+0x38`, `+0x44`, `+0x48`, bytes `+0x4C` and `+0x4D`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChunkHeader {
    /// `+0x38`: the byte count.
    pub bytes: u32,
    /// `+0x44`.
    pub frames: u32,
    /// `+0x48`.
    pub extra: u32,
    /// `+0x4C`.
    pub flag_a: u8,
    /// `+0x4D`.
    pub flag_b: u8,
}

/// `0x008393D0` (`ecx` = the channel count, `eax` = the format, `edi` = the record, stack: the header, the amount trimmed,
/// an unused word): the chunk geometry of format 4 (units of `chunk_block_size` of the channels, `<< 6`), 2 (twice the
/// channels) or 1 (the channels); another format leaves `+0x8` and `+0xC` as they were. `false` where the exe's `DIV`
/// divides by zero (format 4 with no channels or more than 6; format 2 or 1 with a channel count whose divisor is 0): the
/// exe faults there, having written `+0x0`, `+0x4` and `+0x10` only, which `out` holds too (no vector row reaches it). The
/// flag byte `+0x14` is written only when it returns. Its callers: `0x00839760` (three).
pub fn chunk_geometry(format: u32, channels: u32, header: &ChunkHeader, trim: u32, out: &mut ChunkGeometry) -> bool {
    out.extra = header.extra;
    out.size = header.bytes.wrapping_sub(trim);
    out.frames = header.frames;
    let ok = match format {
        4 => {
            let unit = if (channels as i32) < 1 { Some(0) } else { chunk_block_size(channels as i32) };
            match unit.filter(|&u| u != 0) {
                Some(u) => {
                    out.size_units = (out.size << 6) / u;
                    out.frame_units = (out.frames << 6) / u;
                    true
                }
                None => false,
            }
        }
        2 | 1 => {
            let d = if format == 2 { channels.wrapping_add(channels) } else { channels };
            match (out.size.checked_div(d), header.frames.checked_div(d)) {
                (Some(size_units), Some(frame_units)) => {
                    out.size_units = size_units;
                    out.frame_units = frame_units;
                    true
                }
                _ => false,
            }
        }
        _ => true,
    };
    if ok {
        out.flag = header.flag_a != 0 && header.flag_b == 0;
    }
    ok
}

/// RMS of an interleaved int16 buffer — a small helper for tests/telemetry (measures how loud a mix
/// came out, so attenuation is observable end-to-end).
pub fn rms_i16(buf: &[i16]) -> f32 {
    if buf.is_empty() {
        return 0.0;
    }
    let sum: f64 = buf.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum / buf.len() as f64).sqrt() as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::VoiceRequest;

    fn drain(src: &mut PcmSource, frames: usize) -> Vec<i16> {
        let mut out = vec![0i16; frames];
        let n = src.fill(&mut out, 1);
        out.truncate(n);
        out
    }

    /// A loop count of 1 plays the wave twice; the wrap drops the position by the data length, so
    /// an overshoot carries into the repeat (`FUN_00839e90`).
    #[test]
    fn a_loop_count_plays_the_wave_count_plus_one_times() {
        let mut once = PcmSource::new(vec![10, 20, 30], 1);
        assert_eq!(drain(&mut once, 8), vec![10, 20, 30]);
        assert!(once.is_finished());
        let mut twice = PcmSource::new(vec![10, 20, 30], 1).with_loops(1);
        assert_eq!(drain(&mut twice, 8), vec![10, 20, 30, 10, 20, 30]);
        assert!(twice.is_finished());
        // Step 2 over 3 frames: positions 0, 2, then 4 wraps to 1, then 3 ends it.
        let mut stepped = PcmSource::with_rate(vec![10, 20, 30], 1, 2, 1).with_loops(1);
        assert_eq!(drain(&mut stepped, 8), vec![10, 30, 20]);
    }

    fn one_voice(gain: f32, channels: usize, data: Vec<i16>) -> (VoicePool, Mixer, VoiceId) {
        let mut pool = VoicePool::new(4);
        let mut mixer = Mixer::new(MixerConfig { sample_rate: 44100, channels });
        let id = pool.acquire(&VoiceRequest::default()).unwrap();
        pool.get_mut(id).unwrap().gain = gain;
        mixer.attach_pcm(id, PcmSource::new(data, 1));
        pool.tick(0.0); // Starting → CreatingWave
        pool.tick(0.0); // → Playing
        (pool, mixer, id)
    }

    /// A mono 2D wave feeds all six engine channels with `(s × trunc(g × 32768)) >> 15`; the final
    /// volume is clamped to [0, 1] first (`0x008373AA`).
    #[test]
    fn a_mono_wave_feeds_six_channels_and_the_volume_is_clamped() {
        let render = |gain: f32| {
            let (mut pool, mut mixer, _) = one_voice(gain, 6, vec![1000; 16]);
            let mut out = vec![0i16; 6 * 8];
            mixer.mix(&mut pool, &mut out, |_| 1.0);
            out[..6].to_vec()
        };
        assert_eq!(render(1.0), vec![1000; 6]);
        assert_eq!(render(2.5), vec![1000; 6], "clamped to 1");
        assert_eq!(render(0.3), vec![((1000 * trunc_i32(0.3 * 32768.0)) >> 15) as i16; 6]);
        let (mut pool, mut mixer, _) = one_voice(1.0, 2, vec![1000; 16]);
        let mut out = vec![0i16; 2 * 8];
        mixer.mix(&mut pool, &mut out, |_| 1.0);
        assert_eq!(&out[..2], &[1000, 1000], "a stereo device takes front left and right");
    }

    /// Two voices in one 2D source, the second with the filter: the filter runs over the whole
    /// source buffer after the second wave is mixed — so the first voice, mixed before it, is
    /// filtered too, and a third source-less mix would not be (FUN_0083b120 → FUN_00839ae0).
    #[test]
    fn the_filter_runs_over_the_shared_source_buffer() {
        let mut pool = VoicePool::new(4);
        let mut mixer = Mixer::new(MixerConfig { sample_rate: 44100, channels: 6 });
        let a = pool.acquire(&VoiceRequest::default()).unwrap();
        let b = pool.acquire(&VoiceRequest::default()).unwrap();
        let wave_a: Vec<i16> = (0..32).map(|i| if i % 2 == 0 { 8000 } else { -8000 }).collect();
        mixer.attach_pcm(a, PcmSource::new(wave_a.clone(), 1));
        mixer.attach_pcm(b, PcmSource::new(vec![0; 32], 1));
        mixer.add_filter(b);
        mixer.set_filter_params(b, 0.2, 1.0);
        pool.tick(0.0);
        pool.tick(0.0);
        let frames = 8;
        let mut out = vec![0i16; 6 * frames];
        mixer.mix(&mut pool, &mut out, |_| 1.0);

        // Reference: voice a into the scratch, voice b (silent) adds nothing, then b's filter over
        // frames × 6 samples of the scratch as one run.
        let mut scratch: Vec<i32> = (0..frames)
            .flat_map(|f| std::iter::repeat_n(i32::from(wave_a[f]), 6))
            .collect();
        let mut f = Biquad::new();
        f.set_param(0, 0.2);
        f.set_param(1, 1.0);
        f.process(&mut scratch, frames * 6, 1, 44100);
        let want: Vec<i16> = scratch.iter().map(|&s| s.clamp(-32768, 32767) as i16).collect();
        assert_eq!(out, want);
        assert_ne!(out[0..6], [8000i16; 6], "voice a was filtered by voice b's filter");
    }

    /// A positional wave in an emitter source: the source's speaker gains (FUN_0083d090, committed by
    /// FUN_0083afc0 in the order +0x1C, +0x20, +0x2C, +0x30, +0x24, +0x28), the wave's distance volume
    /// in its gains (FUN_0083d3a0, FUN_0083e1d0) and its Doppler factor in its frequency
    /// (FUN_0083ade0, FUN_0083b120, FUN_00839ae0, FUN_0083e170).
    #[test]
    fn an_emitter_source_applies_speaker_gains_distance_volume_and_doppler() {
        let mut pool = VoicePool::new(4);
        let mut mixer = Mixer::new(MixerConfig { sample_rate: 44100, channels: 6 });
        let id = pool.acquire(&VoiceRequest::default()).unwrap();
        mixer.attach_pcm(id, PcmSource::with_rate(vec![1000; 4096], 1, 22050, 44100));
        // Listener 0 at the origin, identity basis, at rest; the emitter 10 m along +X, closing at 20 m/s.
        mixer.set_emitter(7, Vec3::new(10.0, 0.0, 0.0), Vec3::new(-20.0, 0.0, 0.0));
        mixer.set_source(id, SourceKey::Emitter(7));
        mixer.set_wave_3d(id, Wave3d { min_distance: 5.0, max_distance: 50.0, exponent: 2.0, doppler_scale: 0.5 });
        pool.tick(0.0);
        pool.tick(0.0);
        let mut out = vec![0i16; 6 * 8];
        mixer.mix(&mut pool, &mut out, |_| 1.0);

        let t = (10.0f32 - 5.0) / (50.0 - 5.0);
        let dv = 1.0 - f64::from(t).powf(2.0) as f32;
        assert_eq!(mixer.distance_volume(id), Some(dv));
        let d = 1.0 - (-20.0f32 * 1.0) * f32::from_bits(0x3B3F_A030);
        let wd = ((f64::from(d) - 1.0) * 0.5 + 1.0) as f32;
        assert!(wd > 1.0, "a closing source plays higher");
        assert_eq!(mixer.mixing_rate(id), Ok(Some((22050.0f64 * f64::from(wd)).trunc() as u32)));
        // Along +X the speaker gains are clamp01(v.x): 0.7 on front left and back left, 0 elsewhere.
        let s = (1000 * trunc_i32(dv * 32768.0)) >> 15;
        let fl = trunc_i32(s as f32 * 0.7);
        assert_eq!(&out[..6], &[fl as i16, 0, 0, 0, fl as i16, 0]);
    }
}
