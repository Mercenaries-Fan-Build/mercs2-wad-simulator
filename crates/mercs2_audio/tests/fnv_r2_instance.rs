//! Exe functions of the audio crate's infill list `r2_instance` against the exe's own bytes: each test reads the vectors
//! file `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the
//! same inputs to the port's item that does the function's work, and compares every captured output bit for bit.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned, and how many did not.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// One call a recording stub received: the words of its arguments, in order.
    pub fn calls(blob: &[u8], args: usize) -> Vec<Vec<u32>> {
        let n = word(blob, 0) as usize;
        let stride = 8 + 4 * args;
        assert_eq!(blob.len(), 4 + n * stride, "the calls blob is count then {stride} bytes a call");
        (0..n).map(|i| (0..args).map(|a| word(blob, 4 + i * stride + 8 + 4 * a)).collect()).collect()
    }
}

use support::{load, returned, word};

/// `0x603E30`: the object cue held-byte toggle. The exe's record is the spec's `rec` (count at `+0x10`), its list `n0..n3`,
/// its links `l0..l2` (`+0` hash, `+7` held, `+8` handle) and the player's instance ring `r0..r2` with the instances `i0`,
/// `i1` (`+0x14C` handle). The port's [`toggle_object_held`](mercs2_audio::engine::toggle_object_held) runs on the three links
/// (none when the count is zero or the first node holds no link); its `pause` closure finds the instance by handle in the ring
/// order and records the call the exe's stub recorded: the instance's address and the argument word. Each link's 16 bytes
/// come back whole (only the held byte `+7` can change).
#[test]
fn fn_00603e30_toggle_object_held() {
    use mercs2_audio::engine::{toggle_object_held, CueHandle, ObjectCue};
    let v = load(include_str!("fn_vectors/00603e30.vec"), "0x00603e30");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut toggled, mut found, mut missed, mut empty, mut negative) = (0, 0, 0, 0, 0);
    for c in ok {
        let (rec, hash) = (&c.inputs[0], word(&c.inputs[1], 0));
        let links_in = [&c.inputs[6], &c.inputs[7], &c.inputs[8]];
        // A null first link (the case's `l0: null`) leaves the first node holding no link; its buffer is empty.
        let first_link_null = c.inputs[6].is_empty();
        let no_links = word(rec, 0x10) == 0 || first_link_null;
        let mut links: Vec<ObjectCue> = if no_links {
            empty += 1;
            Vec::new()
        } else {
            links_in
                .iter()
                .map(|b| ObjectCue { cue: word(b, 0), handle: CueHandle(word(b, 8)), held: b[7] != 0 })
                .collect()
        };
        let instances = [(word(&c.inputs[11], 8), word(&c.inputs[14], 0x14C)), (word(&c.inputs[12], 8), word(&c.inputs[15], 0x14C))];
        let mut calls: Vec<Vec<u32>> = Vec::new();
        toggle_object_held(&mut links, hash, |handle, arg| {
            match instances.iter().find(|(_, h)| *h == handle.0) {
                Some((inst, _)) => {
                    calls.push(vec![*inst, arg]);
                    true
                }
                None => false,
            }
        });
        let expected = support::calls(&c.outputs[3], 2);
        assert_eq!(calls, expected, "case {} calls to 0x835680", c.index);
        for (k, link_in) in links_in.iter().enumerate() {
            if link_in.is_empty() {
                assert!(c.outputs[k].is_empty(), "case {} link {k} is null in both", c.index);
                continue;
            }
            let mut want = (*link_in).clone();
            if let Some(l) = links.get(k) {
                want[7] = u8::from(l.held);
            }
            assert_eq!(c.outputs[k], want, "case {} link {k}", c.index);
            if want[7] != link_in[7] {
                toggled += 1;
            }
            if !no_links && word(link_in, 0) == hash {
                if (word(link_in, 8) as i32) < 0 {
                    negative += 1;
                } else if want[7] == link_in[7] {
                    missed += 1;
                } else {
                    found += 1;
                }
            }
        }
    }
    assert!(toggled > 0 && found > 0 && missed > 0 && empty > 0 && negative > 0, "branches: {toggled} {found} {missed} {empty} {negative}");
}

/// A row is a signalling-NaN row when its float input is one (exponent all ones, mantissa non-zero, top mantissa bit clear).
/// The harness's emulator keeps such a NaN's bits through `fld m32` / `fstp m32`; a real x87 quiets it at the load (Intel's
/// manual, INFERRED: nobody ran it on hardware), and the port follows the processor. On such a row only, the top mantissa bit
/// of the float that went through the x87 is set on both sides before comparing.
fn quiet_if_signalling_row(input_bits: u32, bits: u32) -> u32 {
    let signalling = input_bits & 0x7F80_0000 == 0x7F80_0000 && input_bits & 0x007F_FFFF != 0 && input_bits & 0x0040_0000 == 0;
    if signalling && bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 {
        bits | 0x0040_0000
    } else {
        bits
    }
}

/// `0x83C500`: the multi-track cue's start seconds setter. The exe's track is the spec's `track` (count `+0xB4`, list `+0xA8`
/// -> instance `+8`, start `+0xBC`), its instance `inst` (`+0x7C`, wave `+0x30`) and the wave's slot `+0x88` a recording stub.
/// The port's [`set_track_start`](mercs2_audio::engine::set_track_start) runs on the track's `+0xBC` and, when the count is
/// non-zero, on the instance's `+0x7C` and the wave call. Both buffers come back whole, the return is AL = 1, and the stub's
/// call (one argument, the seconds) is compared; signalling-NaN rows use [`quiet_if_signalling_row`] on that argument only.
#[test]
fn fn_0083c500_set_track_start() {
    use mercs2_audio::engine::{set_track_start, TrackInstance};
    let v = load(include_str!("fn_vectors/0083c500.vec"), "0x0083c500");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut none, mut no_wave, mut with_wave, mut signalling) = (0, 0, 0, 0);
    for c in ok {
        let seconds_bits = word(&c.inputs[1], 0);
        let seconds = f32::from_bits(seconds_bits);
        let mut track = c.inputs[0].clone();
        let mut inst = c.inputs[3].clone();
        let mut start = f32::from_bits(word(&track, 0xBC));
        let mut inst_start = f32::from_bits(word(&inst, 0x7C));
        let has_inst = word(&track, 0xB4) != 0;
        let has_wave = word(&inst, 0x30) != 0;
        let mut seen: Vec<u32> = Vec::new();
        let mut record = |s: f32| seen.push(s.to_bits());
        let ret = if has_inst {
            let wave_set: Option<&mut dyn FnMut(f32)> = if has_wave { Some(&mut record) } else { None };
            set_track_start(&mut start, Some(TrackInstance { start: &mut inst_start, wave_set }), seconds)
        } else {
            set_track_start(&mut start, None, seconds)
        };
        track[0xBC..0xC0].copy_from_slice(&start.to_bits().to_le_bytes());
        if has_inst {
            inst[0x7C..0x80].copy_from_slice(&inst_start.to_bits().to_le_bytes());
        }
        assert_eq!(u8::from(ret), (c.outputs[0][0]), "case {} AL", c.index);
        assert_eq!(c.outputs[1], track, "case {} track", c.index);
        assert_eq!(c.outputs[2], inst, "case {} instance", c.index);
        let calls = support::calls(&c.outputs[3], 2);
        assert_eq!(calls.len(), seen.len(), "case {} number of wave calls", c.index);
        for (call, got) in calls.iter().zip(&seen) {
            assert_eq!(quiet_if_signalling_row(seconds_bits, call[1]), quiet_if_signalling_row(seconds_bits, *got), "case {} wave call", c.index);
        }
        match (has_inst, has_wave) {
            (false, _) => none += 1,
            (true, false) => no_wave += 1,
            (true, true) => with_wave += 1,
        }
        if seconds.is_nan() && seconds_bits & 0x0040_0000 == 0 {
            signalling += 1;
        }
    }
    assert!(none > 0 && no_wave > 0 && with_wave > 0, "branches: {none} {no_wave} {with_wave}");
    assert!(signalling > 0, "a signalling-NaN row is in the vectors");
}

/// `0x5FAB20`: the sound reset. The exe's four objects are the spec's `bank` (`[0x01175F9C]`), `system` (`[0x01175FA8]`) and
/// `player` (`[0x01175FAC]`) and the sound object `sound`; its five callees are recording stubs. The port's
/// [`reset_sound`](mercs2_audio::engine::reset_sound) runs on the three buffers, each compared whole, and its calls are
/// compared with the stubs' recorded ones in order, argument word by argument word (the player's and the system's addresses are
/// the pool addresses the inputs hold in `playerptr` and `systemptr`).
#[test]
fn fn_005fab20_reset_sound() {
    use mercs2_audio::engine::{reset_sound, SoundResetStep, SoundResetWords};
    let v = load(include_str!("fn_vectors/005fab20.vec"), "0x005fab20");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut off, mut on, mut aligned, mut unload, mut kept) = (0, 0, 0, 0, 0);
    for c in ok {
        let (sound, gate, pal) = (&c.inputs[0], c.inputs[1][0], &c.inputs[2]);
        let (player_addr, system_addr) = (word(&c.inputs[9], 0), word(&c.inputs[7], 0));
        let mut bank = c.inputs[4].clone();
        let mut system = c.inputs[6].clone();
        let mut player = c.inputs[8].clone();
        let words = SoundResetWords { sound_5c: word(sound, 0x5C), pal_4: word(pal, 4), sound_48: word(sound, 0x48) };
        let mut got: Vec<(u32, Vec<u32>)> = Vec::new();
        reset_sound(gate != 0, words, &mut bank, &mut system, &mut player, |s| {
            got.push(match s {
                SoundResetStep::ObjectCues { sound_5c } => (0, vec![sound_5c, 0, 1]),
                SoundResetStep::PalSources { pal_4 } => (1, vec![pal_4, 1]),
                SoundResetStep::MusicDecks { sound_48 } => (2, vec![sound_48]),
                SoundResetStep::Player => (3, vec![player_addr]),
                SoundResetStep::System => (4, vec![system_addr]),
            });
        });
        assert_eq!(c.outputs[0], bank, "case {} bank manager", c.index);
        assert_eq!(c.outputs[1], system, "case {} system object", c.index);
        assert_eq!(c.outputs[2], player, "case {} player", c.index);
        let blob = &c.outputs[3];
        let arity = [3usize, 2, 1, 1, 1];
        let n = word(blob, 0) as usize;
        let mut at = 4;
        let mut want: Vec<(u32, Vec<u32>)> = Vec::new();
        for _ in 0..n {
            let idx = word(blob, at);
            let args = (0..arity[idx as usize]).map(|a| word(blob, at + 8 + 4 * a)).collect();
            want.push((idx, args));
            at += 8 + 4 * arity[idx as usize];
        }
        assert_eq!(at, blob.len(), "case {} calls blob", c.index);
        assert_eq!(got, want, "case {} calls", c.index);
        if gate == 0 {
            off += 1;
        } else {
            on += 1;
            if c.inputs[6][0xA1] != 0 && word(&c.inputs[6], 0xA4) == 1 {
                aligned += 1;
            } else {
                kept += 1;
            }
            if want.iter().any(|(i, _)| *i == 4) {
                unload += 1;
            }
        }
    }
    assert!(off > 0 && on > 0 && aligned > 0 && kept > 0 && unload > 0, "branches: {off} {on} {aligned} {kept} {unload}");
}
