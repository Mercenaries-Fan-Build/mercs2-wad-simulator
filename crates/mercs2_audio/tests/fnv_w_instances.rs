//! Job `w_instances`: how many sounds can play, and what happens when all are in use. The exe's victim choice
//! (`0x82F990`), its wave steal (`0x837C50`) and its wave creation with no wave free (`0x837830`) are run on its own
//! bytes and compared with `VoicePool`; the two capacities are shown through the pool's and the engine's public calls.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        assert!(!v.cases.is_empty(), "rows");
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    pub fn same(c: &Case, output: usize, input: usize) {
        assert_eq!(c.outputs[output], c.inputs[input], "case {}: output {output} is input {input} untouched", c.index);
    }
}

use mercs2_audio::voice::{InstanceState, VoiceId, VoicePool, VoiceRequest};
use mercs2_audio::{AudioEngine, CueEntry, CueError, MixerConfig, SoundDb, ToneSource, SOUNDDB_TAG};
use mercs2_formats::fn_vectors::Case;
use support::{float, load, same, word};

fn req() -> VoiceRequest {
    VoiceRequest::default()
}

/// Two ticks take a new voice with no start delay through `Starting` and `CreatingWave`.
fn start_waves(pool: &mut VoicePool) {
    pool.tick(0.01);
    pool.tick(0.01);
}

fn state(pool: &VoicePool, id: VoiceId) -> InstanceState {
    pool.get(id).map(|v| v.state).unwrap_or(InstanceState::Free)
}

/// A pool whose waves are taken, in order, by voices with these priorities.
fn holders(waves: usize, priorities: &[f32]) -> (VoicePool, Vec<VoiceId>) {
    let mut pool = VoicePool::with_waves(8, waves);
    let ids: Vec<VoiceId> = priorities
        .iter()
        .map(|&p| {
            let id = pool.acquire(&req()).expect("an instance");
            pool.set_wave_priority(id, p, 1.0);
            start_waves(&mut pool);
            assert!(pool.holds_wave(id), "a free wave");
            id
        })
        .collect();
    (pool, ids)
}

#[test]
fn fn_0082f990_lowest_priority_among_the_wave_holders() {
    let v = load(include_str!("fn_vectors/0082f990.vec"), "0x0082f990");
    // inputs: m, n0..n3, i0..i3, c0..c3, ih; outputs: eax, ih, c0..c3, n0..n3
    let mut chosen = [0u32; 4];
    for c in &v.cases {
        let priorities: Vec<f32> = (0..4).map(|k| float(&c.inputs[9 + k], 0x10)).collect();
        let (pool, ids) = holders(4, &priorities);
        let exe = c.output_u32(0);
        let k = (0..4).find(|&k| word(&c.outputs[1], 4 * k) == exe).expect("eax is one of the four instances");
        assert_eq!(pool.get_lowest_priority(), Some(ids[k]), "case {}: {priorities:?}", c.index);
        chosen[k] += 1;
        same(c, 1, 13);
        for k in 0..4 {
            same(c, 2 + k, 9 + k);
            same(c, 6 + k, 1 + k);
        }
    }
    assert!(chosen.iter().all(|&n| n > 0), "every place chosen: {chosen:?}");
    // The empty list: nothing is chosen.
    let empty = load(include_str!("fn_vectors/0082f990_empty.vec"), "0x0082f990");
    for c in &empty.cases {
        assert_eq!(c.output_u32(0), 0, "case {}", c.index);
        assert_eq!(VoicePool::new(4).get_lowest_priority(), None);
    }
}

/// The port's state for an exe state byte of an instance that holds a wave.
fn port_state(exe: u32, looping: bool) -> InstanceState {
    match exe {
        0 => InstanceState::CreatingWave,
        1 if looping => InstanceState::Looping,
        1 => InstanceState::Playing,
        2 => InstanceState::FadingOut,
        3 => InstanceState::StealPending,
        _ => InstanceState::Stopping,
    }
}

#[test]
fn fn_00837c50_steal_wave() {
    let v = load(include_str!("fn_vectors/00837c50.vec"), "0x00837c50");
    // inputs: inst, wv, vtab, cu; outputs: calls, inst
    let mut states = [0u32; 4];
    for c in &v.cases {
        let before = word(&c.inputs[0], 0x88);
        let cue = &c.inputs[3];
        // own record (+0x0C) or the default one, whose loop byte is 0
        let looping = cue[0x0C] != 0 && cue[0x2C] == 0xFF;
        let (mut pool, ids) = holders(1, &[1.0]);
        let voice = pool.get_mut(ids[0]).expect("in use");
        voice.looping = looping;
        voice.state = port_state(before, looping);
        pool.steal_wave(ids[0]);
        let exe = word(&c.outputs[1], 0x88);
        let port = pool.get(ids[0]).expect("slot").state.engine_state_byte();
        assert_eq!(u32::from(port), exe, "case {}: state {before}, looping {looping}", c.index);
        assert!(!pool.holds_wave(ids[0]) && word(&c.outputs[1], 0x30) == 0, "case {}: wave given back", c.index);
        let calls = v.calls(c.index as usize, 0).expect("calls");
        let names: Vec<&str> = calls.iter().map(|x| x.stub.as_str()).collect();
        assert_eq!(names, ["stop", "release"], "case {}: the wave is stopped and released", c.index);
        let mut expected = c.inputs[0].clone();
        expected[0x30..0x34].fill(0);
        expected[0x88..0x8C].copy_from_slice(&exe.to_le_bytes());
        assert_eq!(c.outputs[1], expected, "case {}: nothing else written", c.index);
        states[exe as usize] += 1;
    }
    assert!(states[0] > 0 && states[2] > 0 && states[3] > 0, "{states:?}");
}

#[test]
fn fn_00837c50_no_wave() {
    let v = load(include_str!("fn_vectors/00837c50_nowave.vec"), "0x00837c50");
    for c in &v.cases {
        let before = word(&c.inputs[0], 0x88);
        same(c, 0, 0);
        let mut pool = VoicePool::with_waves(1, 0);
        let id = pool.acquire(&req()).expect("an instance");
        pool.get_mut(id).expect("in use").state = port_state(before, false);
        pool.steal_wave(id);
        assert_eq!(state(&pool, id), port_state(before, false), "case {}", c.index);
    }
}

/// What the exe's inputs give the port: the newcomer's priority, volume and loop flag.
struct Newcomer {
    volume: f32,
    priority: f32,
    looping: bool,
}

impl Newcomer {
    /// Inputs 0 (the instance), 2 (its source), 3 (its cue) and 4 (the wave data). The distance volume is the
    /// instance's only for a source whose `+0x98` is 2, else 1.0 (`0x008378CC`, `0x00837B02`); a cue without its own
    /// record (`+0x0C` 0) reads the default one, which does not loop.
    fn read(c: &Case) -> Newcomer {
        let (inst, src, cue) = (&c.inputs[0], &c.inputs[2], &c.inputs[3]);
        assert_ne!(c.inputs[4][5], 0, "case {}: the sound has a wave to create", c.index);
        Newcomer {
            volume: if word(src, 0x98) == 2 { float(inst, 0x84) } else { 1.0 },
            priority: float(cue, 0x10),
            looping: cue[0x0C] != 0 && cue[0x2C] == 0xFF,
        }
    }

    /// Start it in `pool` and run the pool until its wave creation has happened.
    fn start(&self, pool: &mut VoicePool) -> VoiceId {
        let id = pool.acquire(&VoiceRequest { looping: self.looping, ..req() }).expect("an instance");
        pool.set_wave_priority(id, self.priority, self.volume);
        start_waves(pool);
        id
    }

    /// Without a steal: the exe's state byte 0 is waiting for a wave, 2 is over.
    fn refused_as_the_exe(&self, pool: &VoicePool, id: VoiceId, exe: u32, case: u32) {
        assert!(!pool.holds_wave(id), "case {case}: no wave");
        let want = if exe == 0 { InstanceState::CreatingWave } else { InstanceState::Finished };
        assert_eq!(state(pool, id), want, "case {case}: exe state {exe}");
    }
}

#[test]
fn fn_00837830_create_wave_with_every_wave_taken() {
    let v = load(include_str!("fn_vectors/00837830.vec"), "0x00837830");
    // inputs: inst, stackarg, src, cu, wd, allocp, alloc, rdata, catp, m, n0, n1, i0, i1, c0, c1, ih
    // outputs: calls, eax, inst, cu, n0, n1, c0, c1, ih
    let (mut stolen, mut waiting, mut over) = (0, 0, 0);
    for c in &v.cases {
        let new = Newcomer::read(c);
        let priorities = [float(&c.inputs[14], 0x10), float(&c.inputs[15], 0x10)];
        let (mut pool, ids) = holders(2, &priorities);
        let id = new.start(&mut pool);
        let calls = v.calls(c.index as usize, 0).expect("calls");
        let steals: Vec<u32> = calls.iter().filter(|x| x.stub == "steal").map(|x| x.args[0].word).collect();
        let lost: Vec<VoiceId> = ids.iter().copied().filter(|&v| !pool.holds_wave(v)).collect();
        for (output, input) in [(3, 3), (4, 10), (5, 11), (6, 14), (7, 15), (8, 16)] {
            same(c, output, input);
        }
        let exe = word(&c.outputs[2], 0x88);
        let mut expected = c.inputs[0].clone();
        expected[0x88..0x8C].copy_from_slice(&exe.to_le_bytes());
        assert_eq!(c.outputs[2], expected, "case {}: only the state is written", c.index);
        assert_eq!(c.output_u32(1) & 0xFF, 0, "case {}: the empty ring gives no wave", c.index);
        match steals.as_slice() {
            [] => {
                assert!(lost.is_empty(), "case {}: port stole, exe did not", c.index);
                new.refused_as_the_exe(&pool, id, exe, c.index);
                if exe == 0 {
                    waiting += 1;
                } else {
                    over += 1;
                }
            }
            // The stub does not give the wave back, so only the choice of victim is the exe's here; the real steal
            // is 00837c50's.
            [victim] => {
                let k = (0..2).find(|&k| word(&c.outputs[8], 4 * k) == *victim).expect("the victim is a holder");
                assert_eq!(lost, [ids[k]], "case {}: victim", c.index);
                assert!(pool.holds_wave(id), "case {}: the newcomer takes the wave", c.index);
                stolen += 1;
            }
            more => panic!("case {}: {} steals", c.index, more.len()),
        }
    }
    assert!(stolen > 0 && waiting > 0 && over > 0, "{stolen} stolen, {waiting} waiting, {over} over");
}

#[test]
fn fn_00837830_create_wave_with_no_wave_at_all() {
    let v = load(include_str!("fn_vectors/00837830_empty.vec"), "0x00837830");
    // inputs: inst, stackarg, src, cu, ..; outputs: calls, eax, inst, cu
    for c in &v.cases {
        let new = Newcomer::read(c);
        let mut pool = VoicePool::with_waves(2, 0);
        let id = new.start(&mut pool);
        assert!(v.calls(c.index as usize, 0).expect("calls").iter().all(|x| x.stub != "steal"), "case {}", c.index);
        assert_eq!(c.output_u32(1) & 0xFF, 0, "case {}", c.index);
        same(c, 3, 3);
        new.refused_as_the_exe(&pool, id, word(&c.outputs[2], 0x88), c.index);
    }
}

fn audible(pool: &VoicePool) -> usize {
    pool.iter_active().filter(|v| v.state.is_audible()).count()
}

/// The capacities are the descriptor's (`0x006067B0`): 384 instances and 64 waves. Of 385 sounds started through the
/// engine, 384 get an instance and 64 are heard; the last is refused and nothing is stopped for it.
#[test]
fn engine_starts_more_sounds_than_fit() {
    let mut eng = AudioEngine::new(MixerConfig::default());
    let cue = CueEntry {
        guid: 1,
        bank_hash: 0,
        cue_index: 0,
        priority: 128,
        category: 0,
        default_gain: 1.0,
        min_dist: 0.0,
        max_dist: 0.0,
    };
    eng.set_sounddb(SoundDb::from_cues(SOUNDDB_TAG, vec![cue]));
    let rate = eng.mixer.config().sample_rate;
    let results: Vec<_> = (0..385)
        .map(|_| eng.cue_sound_with_source(1, None, Box::new(ToneSource::new(440.0, rate, 1000, rate as usize))))
        .collect();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 384);
    assert!(matches!(results[384], Err(CueError::Outranked)));
    for _ in 0..2 {
        eng.tick(0.01);
    }
    assert_eq!(audible(&eng.pool), 64);
    assert_eq!(eng.pool.waves_in_use(), 64);
}

/// A full instance pool takes nothing and changes nothing, whatever the newcomer's priority.
#[test]
fn full_instance_pool_touches_no_voice() {
    let mut pool = VoicePool::new(2);
    let low = VoiceRequest { priority: 1, ..req() };
    let a = pool.acquire(&low).expect("an instance");
    let b = pool.acquire(&low).expect("an instance");
    start_waves(&mut pool);
    assert_eq!(pool.acquire(&VoiceRequest { priority: 255, ..req() }), None);
    assert_eq!((state(&pool, a), state(&pool, b)), (InstanceState::Playing, InstanceState::Playing));
}

/// Equal priority does not steal, a higher one takes the wave of the voice that has held its wave longest among the
/// lowest, and a sound still in its start delay holds no wave and takes its own when the delay is over.
#[test]
fn waves_go_by_priority_after_the_start_delay() {
    let (mut pool, ids) = holders(2, &[5.0, 5.0]);
    let equal = pool.acquire(&VoiceRequest { priority: 5, ..req() }).expect("an instance");
    let late = pool.acquire(&VoiceRequest { priority: 9, start_delay: 0.05, ..req() }).expect("an instance");
    start_waves(&mut pool);
    assert_eq!(state(&pool, equal), InstanceState::Finished);
    assert!(ids.iter().all(|&v| pool.holds_wave(v)), "the delayed sound has taken nothing yet");
    for _ in 0..8 {
        pool.tick(0.01);
    }
    assert!(pool.holds_wave(late));
    assert!(!pool.holds_wave(ids[0]) && pool.holds_wave(ids[1]), "the older of the two equals");
}

/// A looping voice that loses its wave, or finds none, waits and takes one when one is free.
#[test]
fn looping_voice_comes_back_when_a_wave_is_free() {
    let mut pool = VoicePool::with_waves(8, 1);
    let ambient = pool.acquire(&VoiceRequest { priority: 1, looping: true, ..req() }).expect("an instance");
    start_waves(&mut pool);
    let shot = pool.acquire(&VoiceRequest { priority: 9, ..req() }).expect("an instance");
    start_waves(&mut pool);
    assert!(pool.holds_wave(shot) && !pool.holds_wave(ambient));
    pool.tick(0.01);
    assert_eq!(state(&pool, ambient), InstanceState::CreatingWave);
    pool.mark_finished(shot);
    pool.tick(0.01);
    assert!(pool.holds_wave(ambient));
    assert_eq!(state(&pool, ambient), InstanceState::Looping);
}

/// A paused voice whose wave is stolen keeps its slot until it is resumed: then a looping one takes a wave again and
/// any other is over.
#[test]
fn paused_voice_keeps_its_slot_when_its_wave_is_stolen() {
    for looping in [false, true] {
        let mut pool = VoicePool::with_waves(8, 1);
        let held = pool.acquire(&VoiceRequest { priority: 1, looping, ..req() }).expect("an instance");
        start_waves(&mut pool);
        pool.get_mut(held).expect("in use").state = InstanceState::Paused;
        let high = pool.acquire(&VoiceRequest { priority: 9, ..req() }).expect("an instance");
        start_waves(&mut pool);
        for _ in 0..4 {
            pool.tick(0.01);
        }
        assert!(pool.holds_wave(high) && !pool.holds_wave(held));
        assert_eq!(state(&pool, held), InstanceState::Paused, "looping {looping}");
        pool.mark_finished(high);
        pool.get_mut(held).expect("still in use").state = InstanceState::Playing;
        pool.tick(0.01);
        assert_eq!(pool.holds_wave(held), looping);
        let want = if looping { InstanceState::Looping } else { InstanceState::Finished };
        assert_eq!(state(&pool, held), want);
    }
}

/// A wave steal leaves the instance ring alone: the victim's slot goes on it once, when the victim is reaped, behind
/// the slots already there.
#[test]
fn wave_steal_puts_the_victim_on_the_instance_ring_once() {
    let mut pool = VoicePool::with_waves(3, 1);
    let low = pool.acquire(&VoiceRequest { priority: 1, ..req() }).expect("an instance");
    start_waves(&mut pool);
    let high = pool.acquire(&VoiceRequest { priority: 9, ..req() }).expect("an instance");
    start_waves(&mut pool);
    assert_eq!((low, high), (VoiceId(0), VoiceId(1)));
    assert!(pool.holds_wave(high) && !pool.holds_wave(low));
    for _ in 0..4 {
        pool.tick(0.01);
    }
    assert_eq!(state(&pool, low), InstanceState::Free);
    assert_eq!(pool.acquire(&req()), Some(VoiceId(2)), "the slot free longest");
    assert_eq!(pool.acquire(&req()), Some(low), "then the victim's");
    assert_eq!(pool.acquire(&req()), None, "and only once");
}

/// Stopping a sound that has no wave ends it without a fade: it is never heard.
#[test]
fn stop_before_the_wave_is_silent() {
    let mut pool = VoicePool::new(2);
    let id = pool.acquire(&VoiceRequest { start_delay: 1.0, ..req() }).expect("an instance");
    pool.stop(id, true);
    assert_eq!(state(&pool, id), InstanceState::Stopping);
}
