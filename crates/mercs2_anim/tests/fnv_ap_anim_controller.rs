//! The game's animation controller and its clip controls against the exe's bytes. Vectors in `fn_vectors/`.

mod support {
    use mercs2_anim::graph::BonePose;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// Where the harness's bump allocator starts.
    pub const HEAP: u32 = 0x0C00_0000;

    /// Parse a vectors file, check it is for `function` and the image above, and that every row returned.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty(), "no cases");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
        }
        v
    }

    /// A row whose inputs can be read by the spec's argument names.
    pub struct Named<'a> {
        case: &'a Case,
        names: Vec<&'a str>,
    }

    impl std::ops::Deref for Named<'_> {
        type Target = Case;

        fn deref(&self) -> &Case {
            self.case
        }
    }

    impl<'a> Named<'a> {
        pub fn get(&self, name: &str) -> &'a [u8] {
            let i = self.names.iter().position(|n| *n == name).unwrap_or_else(|| panic!("no argument {name}"));
            &self.case.inputs[i]
        }
    }

    pub fn rows(v: &Vectors) -> impl Iterator<Item = Named<'_>> {
        let args = v.header("args").expect("an args header");
        let names: Vec<&str> = args.split(',').map(|a| a.split(':').next().unwrap_or(a)).collect();
        v.cases.iter().map(move |case| Named { case, names: names.clone() })
    }

    /// One call a recording stub took: its index in the spec's `stubs:` and, per declared argument, the word and the
    /// bytes recorded behind it.
    pub struct Call {
        pub args: Vec<(u32, Vec<u8>)>,
    }

    /// A `calls` output: a count, then per call the stub's index, the return address and each argument. `layout` gives,
    /// for the one stub of the spec, the number of bytes recorded behind each argument (0 for a plain word).
    pub fn calls(b: &[u8], layout: &[usize]) -> Vec<Call> {
        let count = word(b, 0) as usize;
        assert!(count <= 64, "{count} recorded calls");
        let mut at = 4;
        let out = (0..count)
            .map(|_| {
                assert_eq!(word(b, at), 0, "one stub");
                at += 8;
                let args = layout
                    .iter()
                    .map(|&n| {
                        let w = word(b, at);
                        let bytes = b[at + 4..at + 4 + n].to_vec();
                        at += 4 + n;
                        (w, bytes)
                    })
                    .collect();
                Call { args }
            })
            .collect();
        assert_eq!(at, b.len(), "the calls output is longer than its calls");
        out
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    pub fn f32_at(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// The `0x30`-byte `hkQsTransform`s in the exe's memory.
    pub fn poses(b: &[u8]) -> Vec<BonePose> {
        b.as_chunks::<0x30>()
            .0
            .iter()
            .map(|p| {
                let lane = |at: usize| std::array::from_fn(|i| f32_at(p, at + 4 * i));
                BonePose { translation: lane(0), rotation: lane(0x10), scale: lane(0x20) }
            })
            .collect()
    }

    fn is_snan(bits: u32) -> bool {
        (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0 && (bits & 0x0040_0000) == 0
    }

    /// Signalling-NaN rows (main, 2026-12-21): the harness's emulator keeps a signalling NaN's bits through `fld`, and a
    /// real x87 quiets it at the load (INFERRED from Intel's manual). The port follows the processor. A row is one where
    /// an input holds a signalling NaN.
    pub fn snan_row(c: &Case) -> bool {
        c.inputs.iter().any(|i| i.as_chunks::<4>().0.iter().any(|w| is_snan(u32::from_le_bytes(*w))))
    }

    /// One float output, bit for bit. Two exceptions, both from the briefs: on a signalling-NaN row both NaN sides are
    /// quieted first; and the invalid-operation NaN is `0xFFC00000` on x86 and `0x7FC00000` on the arm64 test machine
    /// (main, 2026-12-22), that exact pair only.
    pub fn same_word(what: &str, exe: u32, rust: u32, snan: bool) {
        let quiet = |b: u32| if f32::from_bits(b).is_nan() { b | 0x0040_0000 } else { b };
        if exe == 0xFFC0_0000 && rust == 0x7FC0_0000 {
            return;
        }
        if snan {
            assert_eq!(quiet(exe), quiet(rust), "{what} (a signalling-NaN row)");
        } else {
            assert_eq!(exe, rust, "{what}: exe {} rust {}", f32::from_bits(exe), f32::from_bits(rust));
        }
    }

    pub fn same_float(what: &str, exe: &[u8], at: usize, rust: f32, snan: bool) {
        same_word(&format!("{what} +{at:#x}"), word(exe, at), rust.to_bits(), snan);
    }

    /// The words of an object the function may write are at `written`; every other word is as it went in.
    pub fn unchanged_except(what: &str, input: &[u8], output: &[u8], written: &[usize]) {
        assert_eq!(input.len(), output.len(), "{what}: length");
        for at in (0..input.len()).step_by(4).filter(|at| !written.contains(at)) {
            assert_eq!(word(input, at), word(output, at), "{what}: +{at:#x} changed");
        }
    }
}

use std::sync::{Arc, Mutex};

use mercs2_anim::graph::{AnimAsset, BonePose, BoneTable, ClipEvent, ClipEventQueue, SamplerClip};
use mercs2_anim::hka_control as hka;
use mercs2_anim::HkaPose;
use support::*;

/// The samples of the exe's calls, each with its time's bits.
type Samples = Arc<Mutex<Vec<(u32, Vec<BonePose>)>>>;

/// An animation: its counts, its duration, and the samples the exe's run had for each call, in order.
#[derive(Default)]
struct Anim {
    duration: f32,
    transforms: usize,
    floats: usize,
    samples: Samples,
}

impl hka::HkaSkeletalAnimation for Anim {
    fn duration(&self) -> f32 {
        self.duration
    }
    fn num_transform_tracks(&self) -> usize {
        self.transforms
    }
    fn num_float_tracks(&self) -> usize {
        self.floats
    }
    fn sample_tracks(&self, time: f32, transforms: &mut [BonePose], _floats: &mut [f32]) {
        let mut samples = self.samples.lock().expect("one thread");
        let (at, pose) = samples.remove(0);
        assert_eq!(at, time.to_bits(), "the sample's time");
        transforms.copy_from_slice(&pose);
    }
    fn sample_partial_tracks(&self, _: f32, _: usize, _: &mut [BonePose], _: usize, _: &mut [f32]) {
        panic!("the controller samples every track");
    }
}

fn binding(animation: Anim, map: Option<Vec<i16>>) -> hka::HkaAnimationBinding {
    hka::HkaAnimationBinding { animation: Arc::new(animation), transform_track_to_bone: map, float_track_to_slot: None, blend_hint: 0 }
}

fn asset(kind: u16, duration: f32, events: Vec<ClipEvent>, track_bones: Vec<u32>) -> Arc<AnimAsset> {
    Arc::new(AnimAsset { kind, clip: SamplerClip { hash: 0, duration, root_speed: 0.0, events, track_bones } })
}

/// The event list of a `0x30`-byte clip asset (`+0x24` the count) over the bytes of its events.
fn events(entry: &[u8], list: &[u8]) -> Vec<ClipEvent> {
    let count = word(entry, 0x24) as usize;
    assert!(count <= list.len() / 12, "{count} events");
    (0..count).map(|i| ClipEvent { time: f32_at(list, 12 * i), a: word(list, 12 * i + 4), b: word(list, 12 * i + 8) }).collect()
}

/// The port's control with the fields of the exe's `0xB0`-byte object, on a binding of `duration`.
fn control_of(c: &[u8], duration: f32, events: Vec<ClipEvent>) -> hka::GameAnimationControl {
    let animation = Anim { duration, ..Anim::default() };
    let mut g = hka::GameAnimationControl::new(asset(2, duration, events, Vec::new()), binding(animation, None), word(c, 0x98));
    let d = &mut g.base;
    d.base.local_time = f32_at(c, 0x08);
    d.base.weight = f32_at(c, 0x0C);
    d.master_weight = f32_at(c, 0x3C);
    d.playback_speed = f32_at(c, 0x40);
    d.overflow_count = word(c, 0x44);
    d.underflow_count = word(c, 0x48);
    d.max_cycles = word(c, 0x4C) as i32;
    d.ease_in_curve = std::array::from_fn(|i| f32_at(c, 0x50 + 4 * i));
    d.ease_out_curve = std::array::from_fn(|i| f32_at(c, 0x60 + 4 * i));
    d.ease_inv_duration = f32_at(c, 0x70);
    d.ease_t = f32_at(c, 0x74);
    d.ease_status = word(c, 0x78);
    d.crop_start = f32_at(c, 0x7C);
    d.crop_end = f32_at(c, 0x80);
    g.hold = c[0x9C] != 0;
    g.finished = c[0x9D] != 0;
    g.remove_when_faded = c[0x9E] != 0;
    g.token = word(c, 0xA0);
    g
}

/// The words `0x67B1E0` writes, against the port's control; every other word as it went in.
fn same_updated(what: &str, input: &[u8], exe: &[u8], g: &hka::GameAnimationControl, snan: bool) {
    let d = &g.base;
    same_float(what, exe, 0x08, d.base.local_time, snan);
    same_float(what, exe, 0x0C, d.base.weight, snan);
    same_float(what, exe, 0x40, d.playback_speed, snan);
    assert_eq!(word(exe, 0x44), d.overflow_count, "{what}: overflows");
    assert_eq!(word(exe, 0x48), d.underflow_count, "{what}: underflows");
    same_float(what, exe, 0x74, d.ease_t, snan);
    assert_eq!(word(exe, 0x78), d.ease_status, "{what}: ease status");
    assert_eq!(exe[0x9D] != 0, g.finished, "{what}: finished");
    assert_eq!([exe[0x9C], exe[0x9E], exe[0x9F]], [input[0x9C], input[0x9E], input[0x9F]], "{what}: flags");
    unchanged_except(what, input, exe, &[0x08, 0x0C, 0x40, 0x44, 0x48, 0x74, 0x78, 0x9C]);
}

/// The queue's records as the exe lays them out: the object, then the event's two words.
fn same_queue(what: &str, count: &[u8], records: &[u8], queue: &ClipEventQueue) {
    let entries = queue.entries();
    assert_eq!(word(count, 0) as usize, entries.len(), "{what}: queued events");
    assert!(entries.len() <= records.len() / 12, "{what}: {} events are more than were captured", entries.len());
    for (i, e) in entries.iter().enumerate() {
        assert_eq!([word(records, 12 * i), word(records, 12 * i + 4), word(records, 12 * i + 8)], [e.guid, e.a, e.b], "{what}: event {i}");
    }
    assert!(records[12 * entries.len()..].iter().all(|&b| b == 0), "{what}: a record past the count was written");
}

#[test]
fn fn_0067b1e0_game_control_update() {
    let v = load(include_str!("fn_vectors/0067b1e0.vec"), "0x0067b1e0");
    for c in rows(&v) {
        let what = format!("case {}", c.index);
        let input = c.get("self");
        let duration = f32_at(c.get("anim"), 0x0C);
        let mut g = control_of(input, duration, events(c.get("entry"), c.get("events")));
        let mut queue = ClipEventQueue::new();
        queue.mask = c.get("mask")[0];
        let mut told = 0;
        g.update(c.input_f32(1), &mut queue, &mut |_, _| told += 1).expect("updates");
        assert_eq!(told, 0, "{what}: no listeners of its own");
        same_updated(&what, input, &c.outputs[0], &g, snan_row(&c));
        same_queue(&what, &c.outputs[1], &c.outputs[2], &queue);
    }
}

fn skeleton_of(controls: Vec<(u32, hka::GameAnimationControl)>, skeleton: hka::HkaSkeletonRef) -> hka::GameAnimationController {
    let next_id = controls.len() as u32;
    hka::GameAnimationController {
        skeleton: Some(hka::HkaAnimatedSkeleton {
            reference_count: 1,
            listener_id: 0,
            controls,
            skeleton: Arc::new(skeleton),
            reference_pose_weight_threshold: 0.0,
        }),
        next_id,
    }
}

#[test]
fn fn_0067b5a0_controller_step() {
    let v = load(include_str!("fn_vectors/0067b5a0.vec"), "0x0067b5a0");
    for c in rows(&v) {
        let what = format!("case {}", c.index);
        let inputs = [c.get("c0"), c.get("c1")];
        let present = word(c.get("self"), 0x14) != 0;
        let count = word(c.get("skel"), 0x14) as usize;
        assert!(count <= 2, "{count} controls");
        let duration = f32_at(c.get("anim"), 0x0C);
        let list = events(c.get("entry"), c.get("events"));
        let controls = (0..count).map(|i| (i as u32, control_of(inputs[i], duration, list.clone()))).collect();
        let mut controller = if present { skeleton_of(controls, hka::HkaSkeletonRef::default()) } else { hka::GameAnimationController::default() };
        let mut queue = ClipEventQueue::new();
        queue.mask = c.get("mask")[0];
        controller.step(c.input_f32(1), &mut queue, &mut |_, _| {}).expect("steps");
        let stepped: Vec<_> = controller.skeleton.iter().flat_map(|s| s.controls.iter()).collect();
        for (i, input) in inputs.iter().enumerate() {
            match stepped.get(i) {
                Some((_, g)) => same_updated(&format!("{what} control {i}"), input, &c.outputs[i], g, snan_row(&c)),
                None => assert_eq!(input[..], c.outputs[i][..], "{what} control {i}: not stepped"),
            }
        }
        same_queue(&what, &c.outputs[2], &c.outputs[3], &queue);
    }
}

#[test]
fn fn_0067bc10_end_clips_with_token() {
    let v = load(include_str!("fn_vectors/0067bc10.vec"), "0x0067bc10");
    const AT: [u32; 3] = [0x0198_E300, 0x0198_E3B0, 0x0198_E460];
    for c in rows(&v) {
        let what = format!("case {}", c.index);
        let inputs = [c.get("c0"), c.get("c1"), c.get("c2")];
        let count = word(c.get("skel"), 0x14) as usize;
        assert!(count <= 3, "{count} controls");
        let controls = (0..count)
            .map(|i| {
                let mut g = control_of(inputs[i], 1.0, Vec::new());
                g.base.base.listeners = vec![0];
                (i as u32, g)
            })
            .collect();
        let mut controller = skeleton_of(controls, hka::HkaSkeletonRef::default());
        controller.end_clips_with_token(c.input_u32(1), c.input_f32(2));
        let s = controller.skeleton.expect("kept");
        // outputs: skel, arr, c0, c1, c2.
        assert_eq!(word(&c.outputs[0], 0x14) as usize, s.controls.len(), "{what}: controls left");
        for (slot, (id, _)) in s.controls.iter().enumerate() {
            assert_eq!(word(&c.outputs[1], 4 * slot), AT[*id as usize], "{what}: slot {slot}");
        }
        for (i, input) in inputs.iter().enumerate() {
            let what = format!("{what} control {i}");
            let exe = &c.outputs[2 + i];
            match s.controls.iter().find(|(id, _)| *id as usize == i) {
                Some((_, g)) => {
                    let snan = snan_row(&c);
                    same_float(&what, exe, 0x70, g.base.ease_inv_duration, snan);
                    same_float(&what, exe, 0x74, g.base.ease_t, snan);
                    assert_eq!(word(exe, 0x78), g.base.ease_status, "{what}: status");
                    assert_eq!(exe[0x9E] != 0, g.remove_when_faded, "{what}: fading");
                    assert_eq!(word(exe, 0xA0), g.token, "{what}: token");
                    assert_eq!(word(exe, 0x30) as usize, g.base.base.listeners.len(), "{what}: listeners");
                    unchanged_except(&what, input, exe, &[0x70, 0x74, 0x78, 0x9C, 0xA0]);
                }
                None if i < count => {
                    assert_eq!(word(exe, 0x30), 0, "{what}: removed, so no listener");
                    unchanged_except(&what, input, exe, &[0x30]);
                }
                None => assert_eq!(input[..], exe[..], "{what}: not in the list"),
            }
        }
    }
}

/// An `hkArray<hkUint8>` of an object, its bytes in the bump heap.
fn heap_bytes<'a>(object: &[u8], at: usize, heap: &'a [u8]) -> &'a [u8] {
    let count = word(object, at + 4) as usize;
    if count == 0 {
        return &[];
    }
    let from = word(object, at).wrapping_sub(HEAP) as usize;
    assert!(count <= 8 && from <= heap.len() - count, "{count} bytes at heap + {from:#x}");
    &heap[from..from + count]
}

/// The fields the constructors give a control, against the port's.
fn same_constructed(what: &str, exe: &[u8], heap: &[u8], g: &hka::GameAnimationControl) {
    let d = &g.base;
    assert_eq!(half(exe, 6) as i16, d.base.reference_count, "{what}: references");
    same_float(what, exe, 0x08, d.base.local_time, false);
    same_float(what, exe, 0x0C, d.base.weight, false);
    assert_eq!(heap_bytes(exe, 0x10, heap), d.base.transform_track_weights, "{what}: transform weights");
    assert_eq!(heap_bytes(exe, 0x1C, heap), d.base.float_track_weights, "{what}: float weights");
    assert_eq!(word(exe, 0x30) as usize, d.base.listeners.len(), "{what}: listeners");
    same_float(what, exe, 0x38, d.base.motion_track_weight, false);
    same_float(what, exe, 0x3C, d.master_weight, false);
    same_float(what, exe, 0x40, d.playback_speed, false);
    assert_eq!([word(exe, 0x44), word(exe, 0x48)], [d.overflow_count, d.underflow_count], "{what}: counts");
    assert_eq!(word(exe, 0x4C) as i32, d.max_cycles, "{what}: cycles");
    for i in 0..4 {
        same_float(what, exe, 0x50 + 4 * i, d.ease_in_curve[i], false);
        same_float(what, exe, 0x60 + 4 * i, d.ease_out_curve[i], false);
    }
    same_float(what, exe, 0x70, d.ease_inv_duration, false);
    same_float(what, exe, 0x74, d.ease_t, false);
    assert_eq!(word(exe, 0x78), d.ease_status, "{what}: status");
    same_float(what, exe, 0x7C, d.crop_start, false);
    same_float(what, exe, 0x80, d.crop_end, false);
    assert_eq!(word(exe, 0x88) as usize, d.default_listeners.len(), "{what}: own listeners");
    assert_eq!(word(exe, 0x98), g.object, "{what}: object");
    assert_eq!([exe[0x9C] != 0, exe[0x9D] != 0, exe[0x9E] != 0], [g.hold, g.finished, g.remove_when_faded], "{what}: flags");
    assert_eq!(word(exe, 0x00), 0x00BC_D3A0, "{what}: vtable");
}

#[test]
fn fn_0067b0f0_game_control_new() {
    let v = load(include_str!("fn_vectors/0067b0f0.vec"), "0x0067b0f0");
    for c in rows(&v) {
        // args: self, binding, asset, object, bind, anim. outputs: self, the bump heap.
        let what = format!("case {}", c.index);
        let anim = c.get("anim");
        let (transforms, floats) = (word(anim, 0x10) as usize, word(anim, 0x14) as usize);
        assert!(transforms <= 8 && floats <= 8, "{transforms} and {floats} tracks");
        let animation = Anim { transforms, floats, ..Anim::default() };
        let g = hka::GameAnimationControl::new(asset(2, 0.0, Vec::new(), Vec::new()), binding(animation, None), c.input_u32(3));
        let exe = &c.outputs[0];
        same_constructed(&what, exe, &c.outputs[1], &g);
        assert_eq!(word(exe, 0x94), c.input_u32(2), "{what}: the asset");
        assert_eq!(word(exe, 0x90), word(exe, 0x28), "{what}: one binding");
        assert_eq!(word(exe, 0xA0), word(c.get("self"), 0xA0), "{what}: the token is left to the builder");
    }
}

/// `0x67B320`'s row against [`hka::GameAnimationController::play`] on a controller with no skeleton yet.
#[test]
fn fn_0067b320_play() {
    let v = load(include_str!("fn_vectors/0067b320.vec"), "0x0067b320");
    for c in rows(&v) {
        let what = format!("case {}", c.index);
        let snan = snan_row(&c);
        let (anim, entry, table, tracks_at) = (c.get("anim"), c.get("entry"), c.get("skel"), c.get("tracks"));
        let (transforms, floats) = (word(anim, 0x10) as usize, word(anim, 0x14) as usize);
        assert!(transforms <= 4 && floats <= 2, "{transforms} and {floats} tracks");
        let slots = word(table, 0x14) as usize;
        assert!(slots <= 8, "{slots} slots");
        let words = |b: &[u8]| (0..slots).map(|i| word(b, 4 * i)).collect::<Vec<_>>();
        let bones = BoneTable::new(words(c.get("hashes")), words(c.get("values")), word(table, 0x24)).expect("one length");
        let skeleton = Arc::new(hka::HkaSkeletonRef { num_bones: word(c.get("hk"), 0x10) as usize, ..Default::default() });
        let track_bones = (0..4).map(|i| word(tracks_at, 4 * i)).collect();
        let kind = half(entry, 0x14);
        let duration = f32_at(anim, 0x0C);
        let animation: Arc<Anim> = Arc::new(Anim { duration, transforms, floats, ..Anim::default() });
        let start = hka::ClipStart {
            object: c.input_u32(1),
            hold: c.input_u32(3) != 0,
            token: c.input_u32(4),
            blend: c.input_f32(5),
            start_time: (c.input_u32(6) != 0).then(|| f32_at(c.get("start_time"), 0)),
        };
        let mut controller = hka::GameAnimationController::default();
        let started = controller.play(start, Some((&skeleton, &bones)), Some((asset(kind, duration, Vec::new(), track_bones), animation))).expect("plays");
        // outputs: eax, the controller, the pool node, the bump heap.
        assert_eq!(c.outputs[0][0] != 0, started, "{what}: AL");
        let heap = &c.outputs[3];
        let at = |p: u32| {
            let from = p.wrapping_sub(HEAP) as usize;
            assert!(from < heap.len(), "{what}: pointer {p:#x} outside the capture");
            &heap[from..]
        };
        let s = controller.skeleton.expect("the skeleton is made");
        let exe_skeleton = at(word(&c.outputs[1], 0x14));
        assert_eq!(half(exe_skeleton, 6) as i16, s.reference_count, "{what}: skeleton references");
        same_float(&what, exe_skeleton, 0x20, s.reference_pose_weight_threshold, false);
        assert_eq!(word(exe_skeleton, 0x14) as usize, s.controls.len(), "{what}: controls");
        unchanged_except(&what, c.get("ctl"), &c.outputs[1], &[0x14]);
        let Some((_, g)) = s.controls.first() else {
            assert!(!started, "{what}");
            assert_eq!(c.get("node"), &c.outputs[2][..], "{what}: no binding");
            continue;
        };
        let exe = at(word(at(word(exe_skeleton, 0x10)), 0));
        assert_eq!(half(exe, 4), g.base.base.mem_size, "{what}: size");
        assert_eq!(word(exe, 0xA0), g.token, "{what}: token");
        // same_constructed's constants are the fresh control's; the builder's changes are fields it compares.
        same_float(&what, exe, 0x08, g.base.base.local_time, snan);
        same_constructed_but_time(&what, exe, heap, g);
        // The binding is the pool node: the map, its count, no float map, hint 0.
        let node = &c.outputs[2];
        assert_eq!(word(exe, 0x90), word(exe, 0x28), "{what}: one binding");
        let b = g.base.base.binding.as_ref().expect("bound");
        let map = b.transform_track_to_bone.as_ref().expect("a map");
        assert_eq!(word(node, 0x08) as usize, map.len(), "{what}: map length");
        for (i, &bone) in map.iter().enumerate() {
            assert_eq!(half(at(word(node, 0x04)), 2 * i) as i16, bone, "{what}: track {i}");
        }
        assert_eq!([word(node, 0x0C), word(node, 0x10)], [0, 0], "{what}: no float map");
        assert_eq!(node[0x14] as i8, b.blend_hint, "{what}: hint");
        assert!(b.float_track_to_slot.is_none());
    }
}

/// [`same_constructed`] for a control whose time the caller has already compared.
fn same_constructed_but_time(what: &str, exe: &[u8], heap: &[u8], g: &hka::GameAnimationControl) {
    let mut copy = exe.to_vec();
    copy[0x08..0x0C].copy_from_slice(&g.base.base.local_time.to_bits().to_le_bytes());
    same_constructed(what, &copy, heap, g);
}

/// The same on a controller that already plays a clip started with a token.
#[test]
fn fn_0067b320_play_on_an_existing_skeleton() {
    let v = load(include_str!("fn_vectors/0067b320_again.vec"), "0x0067b320");
    for c in rows(&v) {
        let what = format!("case {}", c.index);
        let before = c.get("old");
        let mut old = control_of(before, 2.0, Vec::new());
        old.base.base.listeners = vec![0];
        let mut controller = skeleton_of(vec![(0, old)], hka::HkaSkeletonRef::default());
        let skeleton = Arc::new(hka::HkaSkeletonRef { num_bones: 3, ..Default::default() });
        let table = c.get("skel");
        let slots = word(table, 0x14) as usize;
        assert!(slots <= 8, "{slots} slots");
        let words = |b: &[u8]| (0..slots).map(|i| word(b, 4 * i)).collect::<Vec<_>>();
        let bones = BoneTable::new(words(c.get("hashes")), words(c.get("values")), word(table, 0x24)).expect("one length");
        let animation: Arc<Anim> = Arc::new(Anim { duration: 2.0, transforms: 1, ..Anim::default() });
        let start = hka::ClipStart { object: c.input_u32(1), token: c.input_u32(4), blend: c.input_f32(5), ..Default::default() };
        let clip = asset(2, 2.0, Vec::new(), vec![word(c.get("tracks"), 0)]);
        let started = controller.play(start, Some((&skeleton, &bones)), Some((clip, animation))).expect("plays");
        // outputs: eax, the controller, the old skeleton, its list, the old control, the bump heap.
        assert_eq!(c.outputs[0][0] != 0, started, "{what}: AL");
        unchanged_except(&what, c.get("ctl"), &c.outputs[1], &[]);
        let s = controller.skeleton.expect("kept");
        assert_eq!(word(&c.outputs[2], 0x14) as usize, s.controls.len(), "{what}: controls");
        let heap = &c.outputs[5];
        for (slot, (id, g)) in s.controls.iter().enumerate() {
            let pointer = word(&c.outputs[3], 4 * slot);
            if *id == 0 {
                assert_eq!(pointer, 0x0198_E300, "{what}: slot {slot} is the old clip");
                let exe = &c.outputs[4];
                same_float(&what, exe, 0x70, g.base.ease_inv_duration, false);
                same_float(&what, exe, 0x74, g.base.ease_t, false);
                assert_eq!(word(exe, 0x78), g.base.ease_status, "{what}: status");
                assert_eq!(exe[0x9E] != 0, g.remove_when_faded, "{what}: fading");
                assert_eq!(word(exe, 0xA0), g.token, "{what}: token");
                unchanged_except(&what, before, exe, &[0x70, 0x74, 0x78, 0x9C, 0xA0]);
            } else {
                let from = pointer.wrapping_sub(HEAP) as usize;
                assert!(from + 0xB0 <= heap.len(), "{what}: pointer {pointer:#x} outside the capture");
                let exe = &heap[from..from + 0xB0];
                same_float(&what, exe, 0x08, g.base.base.local_time, false);
                same_constructed_but_time(&what, exe, heap, g);
                assert_eq!(word(exe, 0xA0), g.token, "{what}: token");
            }
        }
        if s.controls.iter().all(|(id, _)| *id != 0) {
            assert_eq!(word(&c.outputs[4], 0x30), 0, "{what}: the removed clip is no longer listened to");
        }
    }
}

#[test]
fn fn_0067b320_play_without_a_model() {
    let v = load(include_str!("fn_vectors/0067b320_nomodel.vec"), "0x0067b320");
    for c in rows(&v) {
        let mut controller = hka::GameAnimationController::default();
        let start = hka::ClipStart { object: c.input_u32(1), blend: c.input_f32(5), ..Default::default() };
        let started = controller.play(start, None, None).expect("plays");
        assert_eq!(c.outputs[0][0] != 0, started, "case {}", c.index);
        assert_eq!(controller.skeleton.is_some(), word(&c.outputs[1], 0x14) != 0, "case {}: no skeleton", c.index);
        assert_eq!(c.get("ctl"), &c.outputs[1][..], "case {}", c.index);
    }
}

#[test]
fn fn_0067b320_play_without_a_clip() {
    let v = load(include_str!("fn_vectors/0067b320_noclip.vec"), "0x0067b320");
    for c in rows(&v) {
        let skeleton = Arc::new(hka::HkaSkeletonRef::default());
        let bones = BoneTable::new(Vec::new(), Vec::new(), 0).expect("empty");
        let mut controller = hka::GameAnimationController::default();
        let start = hka::ClipStart { object: c.input_u32(1), blend: c.input_f32(5), ..Default::default() };
        let started = controller.play(start, Some((&skeleton, &bones)), None).expect("plays");
        assert_eq!(c.outputs[0][0] != 0, started, "case {}", c.index);
        let s = controller.skeleton.expect("made");
        assert_eq!(word(&c.outputs[1], 0x14), HEAP, "case {}: the skeleton", c.index);
        same_float("skeleton", &c.outputs[2], 0x20, s.reference_pose_weight_threshold, false);
        assert_eq!(word(&c.outputs[2], 0x14) as usize, s.controls.len(), "case {}", c.index);
    }
}

#[test]
fn fn_0067b5c0_apply_pose() {
    let v = load(include_str!("fn_vectors/0067b5c0.vec"), "0x0067b5c0");
    const AT: [u32; 2] = [0x0198_E300, 0x0198_E3B0];
    for c in rows(&v) {
        let what = format!("case {}", c.index);
        let snan = snan_row(&c);
        let count = word(c.get("skel"), 0x14) as usize;
        assert!(count <= 2, "{count} controls");
        // The samples the exe's calls of the animation had, in order.
        let made = calls(&c.outputs[5], &[0, 0, 144, 0, 0]);
        let samples = Arc::new(Mutex::new(made.iter().map(|call| (call.args[1].0, poses(&call.args[2].1))).collect::<Vec<_>>()));
        let controls = (0..count)
            .map(|i| {
                let exe = c.get(["c0", "c1"][i]);
                let tw = c.get(["tw0", "tw1"][i]);
                let map = c.get(["map0", "map1"][i]);
                let animation = Anim { duration: 1.0, transforms: 3, samples: samples.clone(), ..Anim::default() };
                let map = (0..3).map(|t| half(map, 2 * t) as i16).collect();
                let mut g = hka::GameAnimationControl::new(asset(2, 1.0, Vec::new(), Vec::new()), binding(animation, Some(map)), 0);
                g.base.base.local_time = f32_at(exe, 0x08);
                g.base.base.weight = f32_at(exe, 0x0C);
                g.base.base.motion_track_weight = f32_at(exe, 0x38);
                g.base.base.transform_track_weights = tw[..3].to_vec();
                g.base.base.listeners = vec![0];
                g.remove_when_faded = exe[0x9E] != 0;
                (i as u32, g)
            })
            .collect();
        let hk = c.get("hk");
        let (bones, slots) = (word(hk, 0x10) as usize, word(hk, 0x20) as usize);
        assert!(bones <= 3 && slots <= 8, "{bones} bones, {slots} float slots");
        let skeleton = hka::HkaSkeletonRef { num_bones: bones, num_float_slots: slots, reference_pose: Vec::new() };
        let mut controller = skeleton_of(controls, skeleton);
        let parents = c.get("parents");
        let ypose = c.get("ypose");
        let mut pose = HkaPose {
            parents: (0..3).map(|i| half(parents, 2 * i) as i16).collect(),
            local: poses(c.get("ylocal")),
            model: poses(c.get("ymodel")),
            flags: (0..3).map(|i| word(c.get("yflags"), 4 * i)).collect(),
            model_in_sync: ypose[0x28] != 0,
            local_in_sync: ypose[0x29] != 0,
        };
        controller.apply_pose(&mut pose).expect("applies");
        assert!(samples.lock().expect("one thread").is_empty(), "{what}: the port samples as often as the exe");

        // outputs: local, flags, the pose object, the skeleton, its list, calls, model, c0, c1.
        for (array, exe, port) in [("local", &c.outputs[0], &pose.local), ("model", &c.outputs[6], &pose.model)] {
            for (bone, p) in port.iter().enumerate() {
                let lanes: Vec<f32> = p.translation.iter().chain(&p.rotation).chain(&p.scale).copied().collect();
                for (lane, x) in lanes.iter().enumerate() {
                    same_word(&format!("{what} {array} bone {bone} lane {lane}"), word(exe, 0x30 * bone + 4 * lane), x.to_bits(), snan);
                }
            }
        }
        for (bone, &flags) in pose.flags.iter().enumerate() {
            assert_eq!(word(&c.outputs[1], 4 * bone), flags, "{what}: flags of bone {bone}");
        }
        assert_eq!([c.outputs[2][0x28] != 0, c.outputs[2][0x29] != 0], [pose.model_in_sync, pose.local_in_sync], "{what}: sync");
        let s = controller.skeleton.expect("kept");
        assert_eq!(word(&c.outputs[3], 0x14) as usize, s.controls.len(), "{what}: controls left");
        for (slot, (id, _)) in s.controls.iter().enumerate() {
            assert_eq!(word(&c.outputs[4], 4 * slot), AT[*id as usize], "{what}: slot {slot}");
        }
        // A control it removes loses the skeleton as its listener; no other word of a control is written.
        for (i, name) in ["c0", "c1"].into_iter().enumerate() {
            let (input, exe) = (c.get(name), &c.outputs[7 + i]);
            if i < count && s.controls.iter().all(|(id, _)| *id as usize != i) {
                assert_eq!(word(exe, 0x30), 0, "{what}: control {i} removed");
                unchanged_except(&format!("{what} control {i}"), input, exe, &[0x30]);
            } else {
                assert_eq!(input, &exe[..], "{what}: control {i} is not written");
            }
        }
    }
}

#[test]
fn fn_0067be70_clip_event_push() {
    let v = load(include_str!("fn_vectors/0067be70.vec"), "0x0067be70");
    for c in rows(&v) {
        let what = format!("case {}", c.index);
        let count = word(c.get("count"), 0) as usize;
        assert!(count <= 300, "{count} queued");
        let mut queue = ClipEventQueue::new();
        for i in 0..count {
            queue.push(i as u32, 0, 0);
        }
        let held = queue.entries().len();
        queue.mask = c.get("mask")[0];
        queue.blocked = c.get("blocked")[0] != 0;
        let rec = c.get("rec");
        queue.push(word(rec, 4), word(rec, 8), word(rec, 0));
        let pushed = queue.entries().len() > held;
        // A queue past its capacity is not one the port can hold: the exe's count stays as given.
        let grown = word(&c.outputs[0], 0) as usize - count;
        assert_eq!(grown, usize::from(pushed), "{what}: pushed");
        let (before, after) = (c.get("counters"), &c.outputs[1]);
        for (bit, n) in queue.counters().iter().enumerate() {
            assert_eq!(word(after, 4 * bit).wrapping_sub(word(before, 4 * bit)), *n, "{what}: counter {bit}");
        }
        // The captured records: slots 0..4 and 254..256, and their mask bytes. Only the pushed one is written.
        for (first, records, masks, mask_first) in [(0, &c.outputs[2], &c.outputs[4], 0), (254, &c.outputs[3], &c.outputs[5], 252)] {
            for (i, r) in records.as_chunks::<12>().0.iter().enumerate() {
                let slot = first + i;
                let written = pushed && slot == count;
                let want = if written { [word(rec, 0), word(rec, 4), word(rec, 8)] } else { [0; 3] };
                assert_eq!([word(r, 0), word(r, 4), word(r, 8)], want, "{what}: slot {slot}");
                if written {
                    let e = queue.entries()[slot];
                    assert_eq!([word(r, 0), word(r, 4), word(r, 8)], [e.guid, e.a, e.b], "{what}: the port's entry");
                    assert_eq!(masks[slot - mask_first], e.mask, "{what}: mask byte");
                }
            }
        }
    }
}

#[test]
fn fn_00885ed0_control_destroy() {
    let v = load(include_str!("fn_vectors/00885ed0.vec"), "0x00885ed0");
    for c in rows(&v) {
        let what = format!("case {}", c.index);
        let count = word(c.get("self"), 0x30) as usize;
        assert!(count <= 3, "{count} listeners");
        let list = c.get("list");
        let mut control = hka::HkaAnimationControl::new(None);
        control.listeners = (0..count).map(|i| word(list, 4 * i)).collect();
        let mut told = Vec::new();
        control.destroy(&mut |_, listener| told.push(listener));
        // The spec captures the calls first; each is (listener, control).
        let made = calls(&c.outputs[0], &[0, 0]);
        assert_eq!(made.iter().map(|call| call.args[0].0).collect::<Vec<_>>(), told, "{what}: listeners told, in order");
        // The vtable is the only word of the control it writes: these arrays are not its to free.
        unchanged_except(&what, c.get("self"), &c.outputs[1], &[0]);
    }
}
