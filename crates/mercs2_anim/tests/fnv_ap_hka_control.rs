//! The animated skeleton, its controls and its blend helpers against the exe's bytes. Vectors in `fn_vectors/`.

mod support {
    use mercs2_anim::graph::BonePose;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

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

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn half(b: &[u8], off: usize) -> i16 {
        i16::from_le_bytes([b[off], b[off + 1]])
    }

    pub fn f32_at(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    pub fn floats(b: &[u8]) -> Vec<f32> {
        b.as_chunks::<4>().0.iter().map(|c| f32_at(c, 0)).collect()
    }

    /// `hkQsTransform`s in the exe's memory.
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

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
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

    /// The words of an object the function may write are at `written`; every other word is as it went in.
    pub fn unchanged_except(what: &str, input: &[u8], output: &[u8], written: &[usize]) {
        assert_eq!(input.len(), output.len(), "{what}: length");
        for at in (0..input.len()).step_by(4).filter(|at| !written.contains(at)) {
            assert_eq!(word(input, at), word(output, at), "{what}: +{at:#x} changed");
        }
    }

    pub fn same_floats(what: &str, exe: &[u8], rust: &[f32], snan: bool) {
        assert_eq!(exe.len(), 4 * rust.len(), "{what}: length");
        for (i, r) in rust.iter().enumerate() {
            same_word(&format!("{what} word {i}"), word(exe, 4 * i), r.to_bits(), snan);
        }
    }

    /// One call a recording stub took: its index in the spec's `stubs:` and, per declared argument, the word and the
    /// bytes recorded behind it.
    pub struct Call {
        pub stub: u32,
        pub args: Vec<(u32, Vec<u8>)>,
    }

    /// A `calls` output: a count, then per call the stub's index, the return address and each argument. `layout` gives,
    /// per stub, the number of bytes recorded behind each argument (0 for a plain word).
    pub fn calls(b: &[u8], layout: &[&[usize]]) -> Vec<Call> {
        let count = word(b, 0) as usize;
        assert!(count <= 64, "{count} recorded calls");
        let mut at = 4;
        let out = (0..count)
            .map(|_| {
                let stub = word(b, at);
                at += 8;
                let args = layout[stub as usize]
                    .iter()
                    .map(|&n| {
                        let w = word(b, at);
                        let bytes = b[at + 4..at + 4 + n].to_vec();
                        at += 4 + n;
                        (w, bytes)
                    })
                    .collect();
                Call { stub, args }
            })
            .collect();
        assert_eq!(at, b.len(), "the calls output is longer than its calls");
        out
    }

    pub fn same_poses(what: &str, exe: &[u8], rust: &[BonePose], snan: bool) {
        assert_eq!(exe.len(), 0x30 * rust.len(), "{what}: length");
        for (bone, p) in rust.iter().enumerate() {
            let lanes: Vec<f32> = p.translation.iter().chain(&p.rotation).chain(&p.scale).copied().collect();
            same_floats(&format!("{what} bone {bone}"), &exe[0x30 * bone..0x30 * (bone + 1)], &lanes, snan);
        }
    }
}

use std::sync::Arc;

use mercs2_anim::hka_control as hka;
use support::*;

/// One sample call: the time's bits, and the two counts of the partial form.
type SampleCall = (u32, Option<(usize, usize)>);

/// An animation that answers what the exe's stubs answer: the track counts, a duration, and the sample buffers'
/// bytes as the exe handed them over (the stubs write nothing). It records the calls made on it.
#[derive(Default)]
struct Anim {
    duration: f32,
    transforms: usize,
    floats: usize,
    sampled_transforms: Vec<mercs2_anim::graph::BonePose>,
    sampled_floats: Vec<f32>,
    calls: std::sync::Mutex<Vec<SampleCall>>,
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
    fn sample_tracks(&self, time: f32, transforms: &mut [mercs2_anim::graph::BonePose], floats: &mut [f32]) {
        self.calls.lock().expect("one thread").push((time.to_bits(), None));
        transforms.copy_from_slice(&self.sampled_transforms);
        floats.copy_from_slice(&self.sampled_floats);
    }
    fn sample_partial_tracks(&self, time: f32, num_transforms: usize, transforms: &mut [mercs2_anim::graph::BonePose], num_floats: usize, floats: &mut [f32]) {
        self.calls.lock().expect("one thread").push((time.to_bits(), Some((num_transforms, num_floats))));
        transforms.copy_from_slice(&self.sampled_transforms);
        floats.copy_from_slice(&self.sampled_floats);
    }
}

fn binding(anim: Arc<Anim>) -> hka::HkaAnimationBinding {
    hka::HkaAnimationBinding { animation: anim, transform_track_to_bone: None, float_track_to_slot: None, blend_hint: 0 }
}

/// An `hkArray<hkUint8>` of an object, its bytes in the bump heap at `0x0C000000`.
fn heap_bytes<'a>(object: &[u8], at: usize, heap: &'a [u8], case: u32) -> &'a [u8] {
    let count = word(object, at + 4) as usize;
    if count == 0 {
        return &[];
    }
    let from = word(object, at).wrapping_sub(0x0C00_0000) as usize;
    assert!(count <= 8 && from <= heap.len() - count, "case {case}: {count} bytes at heap + {from:#x}");
    &heap[from..from + count]
}

fn same_new_control(exe: &[u8], heap: &[u8], rust: &hka::HkaAnimationControl, case: u32) {
    assert_eq!(half(exe, 6), rust.reference_count, "case {case} references");
    same_word("local time", word(exe, 0x08), rust.local_time.to_bits(), false);
    same_word("weight", word(exe, 0x0C), rust.weight.to_bits(), false);
    assert_eq!(heap_bytes(exe, 0x10, heap, case), rust.transform_track_weights, "case {case} transform weights");
    assert_eq!(heap_bytes(exe, 0x1C, heap, case), rust.float_track_weights, "case {case} float weights");
    assert_eq!(word(exe, 0x30) as usize, rust.listeners.len(), "case {case} listeners");
    same_word("motion weight", word(exe, 0x38), rust.motion_track_weight.to_bits(), false);
}

/// The binding of a constructor spec: none when the pointer argument is null, else the counts of `anim`.
fn ctor_binding(pointer: &[u8], anim: &[u8]) -> Option<hka::HkaAnimationBinding> {
    let (transforms, floats) = (word(anim, 0x10) as usize, word(anim, 0x14) as usize);
    assert!(transforms <= 8 && floats <= 8, "{transforms} and {floats} tracks");
    (word(pointer, 0) != 0).then(|| binding(Arc::new(Anim { transforms, floats, ..Anim::default() })))
}

#[test]
fn fn_00884190_animated_skeleton_new() {
    let v = load(include_str!("fn_vectors/00884190.vec"), "0x00884190");
    for c in &v.cases {
        let s = hka::HkaAnimatedSkeleton::new(Arc::default(), 0);
        let exe = &c.outputs[0];
        assert_eq!(half(exe, 6), s.reference_count, "case {}", c.index);
        assert_eq!(word(exe, 0x14) as usize, s.controls.len(), "case {}", c.index);
        same_word("threshold", word(exe, 0x20), s.reference_pose_weight_threshold.to_bits(), false);
        // What the port's type stands for: the two vtables, the empty unallocated list, and the skeleton handed in.
        assert_eq!([word(exe, 0x00), word(exe, 0x08), word(exe, 0x10), word(exe, 0x18)], [0x00B1_1FB0, 0x00B1_1FA4, 0, 0x8000_0000], "case {}", c.index);
        assert_eq!(word(exe, 0x1C), c.input_u32(1), "case {}: the skeleton", c.index);
        unchanged_except(&format!("case {}", c.index), &c.inputs[0], exe, &[0x00, 0x04, 0x08, 0x10, 0x14, 0x18, 0x1C, 0x20]);
        assert_eq!(half(exe, 4), half(&c.inputs[0], 4), "case {}: +4", c.index);
    }
}

#[test]
fn fn_00885dd0_animation_control_new() {
    let v = load(include_str!("fn_vectors/00885dd0.vec"), "0x00885dd0");
    for c in &v.cases {
        // args: self, binding, bind, anim. outputs: self, the bump heap.
        let control = hka::HkaAnimationControl::new(ctor_binding(&c.inputs[1], &c.inputs[3]));
        same_new_control(&c.outputs[0], &c.outputs[1], &control, c.index);
        assert_eq!(word(&c.outputs[0], 0x28) != 0, control.binding.is_some(), "case {}", c.index);
    }
}

#[test]
fn fn_00883460_default_animation_control_new() {
    let v = load(include_str!("fn_vectors/00883460.vec"), "0x00883460");
    for c in &v.cases {
        // args: self, binding, eased (a byte), cycles, bind, anim. outputs: self, the bump heap.
        let control = hka::HkaDefaultAnimationControl::new(ctor_binding(&c.inputs[1], &c.inputs[5]), c.input_u32(2) as u8 != 0, c.input_u32(3) as i32);
        let exe = &c.outputs[0];
        same_new_control(exe, &c.outputs[1], &control.base, c.index);
        let floats_at = |at: usize, rust: &[f32]| same_floats(&format!("case {} +{at:#x}", c.index), &exe[at..at + 4 * rust.len()], rust, false);
        floats_at(0x3C, &[control.master_weight, control.playback_speed]);
        assert_eq!(word(exe, 0x44), control.overflow_count);
        assert_eq!(word(exe, 0x48), control.underflow_count);
        assert_eq!(word(exe, 0x4C) as i32, control.max_cycles, "case {}", c.index);
        floats_at(0x50, &control.ease_in_curve);
        floats_at(0x60, &control.ease_out_curve);
        floats_at(0x70, &[control.ease_inv_duration, control.ease_t]);
        assert_eq!(word(exe, 0x78), control.ease_status, "case {}", c.index);
        floats_at(0x7C, &[control.crop_start, control.crop_end]);
        assert_eq!(word(exe, 0x88) as usize, control.default_listeners.len());
    }
}

/// The default control a `0x90`-byte object holds, with a binding of `duration` when its `+0x28` is not null.
fn control_of(c: &[u8], duration: Option<f32>, listeners: Vec<u32>) -> hka::HkaDefaultAnimationControl {
    let bound = (word(c, 0x28) != 0).then(|| binding(Arc::new(Anim { duration: duration.expect("a bound control has an animation"), ..Anim::default() })));
    let mut control = hka::HkaDefaultAnimationControl::new(bound, false, word(c, 0x4C) as i32);
    control.base.local_time = f32_at(c, 0x08);
    control.base.weight = f32_at(c, 0x0C);
    control.master_weight = f32_at(c, 0x3C);
    control.playback_speed = f32_at(c, 0x40);
    control.overflow_count = word(c, 0x44);
    control.underflow_count = word(c, 0x48);
    control.ease_in_curve = std::array::from_fn(|i| f32_at(c, 0x50 + 4 * i));
    control.ease_out_curve = std::array::from_fn(|i| f32_at(c, 0x60 + 4 * i));
    control.ease_inv_duration = f32_at(c, 0x70);
    control.ease_t = f32_at(c, 0x74);
    control.ease_status = word(c, 0x78);
    control.crop_start = f32_at(c, 0x7C);
    control.crop_end = f32_at(c, 0x80);
    control.default_listeners = listeners;
    control
}

/// Every word of a default control that `0x883140` may write.
fn same_updated(what: &str, exe: &[u8], rust: &hka::HkaDefaultAnimationControl, snan: bool) {
    same_word(&format!("{what} time"), word(exe, 0x08), rust.base.local_time.to_bits(), snan);
    same_word(&format!("{what} weight"), word(exe, 0x0C), rust.base.weight.to_bits(), snan);
    same_word(&format!("{what} speed"), word(exe, 0x40), rust.playback_speed.to_bits(), snan);
    assert_eq!(word(exe, 0x44), rust.overflow_count, "{what} overflow count");
    assert_eq!(word(exe, 0x48), rust.underflow_count, "{what} underflow count");
    same_word(&format!("{what} ease"), word(exe, 0x74), rust.ease_t.to_bits(), snan);
    assert_eq!(word(exe, 0x78), rust.ease_status, "{what} ease status");
}

#[test]
fn fn_00883000_future_time_and_loops() {
    let v = load(include_str!("fn_vectors/00883000.vec"), "0x00883000");
    for c in &v.cases {
        // args: self, dt, out, loops, bind, anim. outputs: time, loops.
        let control = control_of(&c.inputs[0], Some(f32_at(&c.inputs[5], 0x0C)), Vec::new());
        let (time, loops) = control.future_time_and_loops(c.input_f32(1)).expect("bound");
        same_word(&format!("case {} time", c.index), c.output_u32(0), time.to_bits(), snan_row(c));
        assert_eq!(c.output_u32(1) as i32, loops, "case {} loops", c.index);
    }
}

#[test]
fn fn_00883140_default_control_update() {
    let v = load(include_str!("fn_vectors/00883140.vec"), "0x00883140");
    for c in &v.cases {
        // args: self, dt, bind, anim, list, la, lb, vt. outputs: self, calls.
        let this = &c.inputs[0];
        // The listeners are the addresses in the list.
        let listeners = list(&c.inputs[4], word(this, 0x88), c.index);
        let duration = (!c.inputs[3].is_empty()).then(|| f32_at(&c.inputs[3], 0x0C));
        let mut control = control_of(this, duration, listeners);
        let mut got: Vec<(u32, u32, u32, Option<i32>)> = Vec::new();
        control.update(c.input_f32(1), &mut |listener, event| {
            got.push(match event {
                hka::HkaControlEvent::LoopOverflow { dt, loops } => (0, listener, dt.to_bits(), Some(loops)),
                hka::HkaControlEvent::LoopUnderflow { dt, loops } => (1, listener, dt.to_bits(), Some(loops)),
                hka::HkaControlEvent::EasedIn { dt } => (2, listener, dt.to_bits(), None),
                hka::HkaControlEvent::EasedOut { dt } => (3, listener, dt.to_bits(), None),
            });
        });
        let snan = snan_row(c);
        same_updated(&format!("case {}", c.index), &c.outputs[0], &control, snan);
        let exe = calls(&c.outputs[1], &[&[0, 0, 0, 0], &[0, 0, 0, 0], &[0, 0, 0], &[0, 0, 0]]);
        assert_eq!(exe.len(), got.len(), "case {}: listener calls", c.index);
        for (call, (stub, listener, dt, loops)) in exe.iter().zip(got) {
            assert_eq!((call.stub, call.args[0].0), (stub, listener), "case {}", c.index);
            same_word("dt", call.args[2].0, dt, snan);
            assert_eq!(call.args.get(3).map(|a| a.0 as i32), loops, "case {} loops", c.index);
        }
    }
}

#[test]
fn fn_008836f0_step_delta_time() {
    let v = load(include_str!("fn_vectors/008836f0.vec"), "0x008836f0");
    for c in &v.cases {
        // args: self, dt, arr, c0, c1, bind, anim, vt, stream. outputs: c0, c1.
        let count = word(&c.inputs[0], 0x14) as usize;
        assert!(count <= 2, "case {}: {count} controls", c.index);
        let duration = f32_at(&c.inputs[6], 0x0C);
        let mut s = hka::HkaAnimatedSkeleton::new(Arc::default(), 0);
        for n in 0..count {
            s.controls.push((n as u32, control_of(&c.inputs[3 + n], Some(duration), Vec::new())));
        }
        s.step_delta_time(c.input_f32(1), &mut |listener, event| panic!("case {}: listener {listener} told {event:?}", c.index));
        for n in 0..2 {
            // A control past the count is as it was.
            let got = s.controls.get(n).map_or_else(|| control_of(&c.inputs[3 + n], Some(duration), Vec::new()), |(_, c)| c.clone());
            same_updated(&format!("case {} control {n}", c.index), &c.outputs[n], &got, snan_row(c));
            unchanged_except(&format!("case {} control {n}", c.index), &c.inputs[3 + n], &c.outputs[n], &[0x08, 0x0C, 0x40, 0x44, 0x48, 0x74, 0x78]);
        }
    }
}

/// The inputs of the sample-and-combine specs, by argument name.
struct Combine<'a> {
    case: &'a mercs2_formats::fn_vectors::Case,
    names: Vec<&'a str>,
}

impl<'a> Combine<'a> {
    fn get(&self, name: &str) -> &'a [u8] {
        let i = self.names.iter().position(|n| *n == name).unwrap_or_else(|| panic!("no argument {name}"));
        &self.case.inputs[i]
    }

    fn control(&self, n: usize, anim: &Arc<Anim>) -> hka::HkaDefaultAnimationControl {
        let c = self.get(["c0", "c1"][n]);
        let mut control = hka::HkaDefaultAnimationControl::new(None, false, 0);
        control.base.local_time = f32_at(c, 0x08);
        control.base.weight = f32_at(c, 0x0C);
        control.base.motion_track_weight = f32_at(c, 0x38);
        control.base.transform_track_weights = self.get(["tw0", "tw1"][n]).to_vec();
        control.base.float_track_weights = self.get(["fw0", "fw1"][n]).to_vec();
        let b = self.get(["b0", "b1"][n]);
        // A null binding, and a null map within one, are empty inputs.
        let map = |name: &str| (!self.get(name).is_empty()).then(|| halves(self.get(name)));
        control.base.binding = (!b.is_empty()).then(|| hka::HkaAnimationBinding {
            animation: anim.clone(),
            transform_track_to_bone: map(["map0", "map1"][n]),
            float_track_to_slot: map(["fmap0", "fmap1"][n]),
            blend_hint: b[0x14] as i8,
        });
        control
    }
}

/// Sample-and-combine rows: build the skeleton and controls, run `call` on the first `bones` poses and `slots` floats,
/// and compare the whole buffers and the calls on the animations.
fn combine(
    text: &str,
    function: &str,
    partial: impl Fn(&Combine<'_>) -> bool,
    counts: impl Fn(&Combine<'_>) -> (usize, usize),
    call: impl Fn(&hka::HkaAnimatedSkeleton, &mut [mercs2_anim::graph::BonePose], &mut [f32], usize, usize, bool),
) {
    let v = load(text, function);
    let args = v.header("args").expect("an args header");
    let names: Vec<&str> = args.split(',').map(|a| a.split(':').next().unwrap_or(a)).collect();
    // The sample buffers are what the exe handed the stubs: the same bytes on every call of a row.
    let layouts: [&[usize]; 2] = [&[0, 0, 144, 8, 0], &[0, 0, 0, 144, 0, 8, 0]];
    let outputs = v.header("captures").expect("a captures header").split(',').count();
    assert_eq!(outputs, 3, "pose, floats, calls");
    for c in &v.cases {
        let case = Combine { case: c, names: names.clone() };
        let exe = calls(&c.outputs[2], &layouts);
        let mut anim = Anim { transforms: 3, floats: 2, ..Anim::default() };
        if let Some(first) = exe.first() {
            let (t, f) = if first.stub == 0 { (2, 3) } else { (3, 5) };
            anim.sampled_transforms = poses(&first.args[t].1);
            anim.sampled_floats = floats(&first.args[f].1);
        }
        let anim = Arc::new(anim);
        let (skel, this) = (case.get("skel"), case.get("self"));
        let skeleton = hka::HkaSkeletonRef { num_bones: word(skel, 0x10) as usize, reference_pose: poses(case.get("ref")), num_float_slots: word(skel, 0x20) as usize };
        let count = word(this, 0x14) as usize;
        assert!(count <= 2 && skeleton.num_bones <= 5 && skeleton.num_float_slots <= 2, "case {}: counts", c.index);
        let mut s = hka::HkaAnimatedSkeleton::new(Arc::new(skeleton), 0);
        s.reference_pose_weight_threshold = f32_at(this, 0x20);
        for n in 0..count {
            s.controls.push((n as u32, case.control(n, &anim)));
        }
        let mut pose = poses(case.get("pose"));
        let mut values = floats(case.get("floats"));
        let (bones, slots) = counts(&case);
        assert!(bones <= 5 && slots <= 2, "case {}: {bones} bones, {slots} slots", c.index);
        call(&s, &mut pose, &mut values, bones, slots, partial(&case));
        // The pose and float buffers are cleared before anything reads them: they make no signalling-NaN row.
        let mut read = c.clone();
        for name in ["pose", "floats"] {
            let i = case.names.iter().position(|n| *n == name).expect("an output buffer");
            read.inputs[i].clear();
        }
        let snan = snan_row(&read);
        same_poses(&format!("case {} pose", c.index), &c.outputs[0], &pose, snan);
        same_floats(&format!("case {} floats", c.index), &c.outputs[1], &values, snan);
        let made = anim.calls.lock().expect("one thread");
        assert_eq!(made.len(), exe.len(), "case {}: sample calls", c.index);
        for (exe, (time, counts)) in exe.iter().zip(made.iter()) {
            same_word("sample time", exe.args[1].0, *time, snan);
            let exe_counts = (exe.stub == 1).then(|| (exe.args[2].0 as usize, exe.args[4].0 as usize));
            assert_eq!(exe_counts, *counts, "case {}: partial counts", c.index);
        }
    }
}

#[test]
fn fn_008853d0_sample_and_combine() {
    combine(
        include_str!("fn_vectors/008853d0.vec"),
        "0x008853d0",
        |case| word(case.get("partial"), 0) != 0,
        |case| (word(case.get("bones"), 0) as usize, word(case.get("slots"), 0) as usize),
        |s, pose, values, bones, slots, partial| {
            let (pose, values) = (&mut pose[..bones], &mut values[..slots]);
            if partial {
                s.sample_and_combine_partial_animations(pose, values).expect("combines");
            } else {
                // The exe's full form at the caller's counts is slot 4's with a skeleton of those counts.
                let skeleton = hka::HkaSkeletonRef { num_bones: bones, num_float_slots: slots, reference_pose: s.skeleton.reference_pose.clone() };
                let mut full = s.clone();
                full.skeleton = Arc::new(skeleton);
                full.sample_and_combine_animations(pose, values).expect("combines");
            }
        },
    );
}

#[test]
fn fn_00885c20_sample_and_combine_animations() {
    combine(
        include_str!("fn_vectors/00885c20.vec"),
        "0x00885c20",
        |_| false,
        // The buffers are whole: the skeleton's own counts bound what is written.
        |_| (5, 2),
        |s, pose, values, _, _, _| s.sample_and_combine_animations(pose, values).expect("combines"),
    );
}

#[test]
fn fn_00885c50_sample_and_combine_partial_animations() {
    combine(
        include_str!("fn_vectors/00885c50.vec"),
        "0x00885c50",
        |_| true,
        |case| (word(case.get("bones"), 0) as usize, word(case.get("slots"), 0) as usize),
        |s, pose, values, bones, slots, _| s.sample_and_combine_partial_animations(&mut pose[..bones], &mut values[..slots]).expect("combines"),
    );
}

/// The one call a forwarder's row makes on `0x884270`, as its words and bytes: `this`, bone count, bone indices,
/// bone outputs, float count, float indices, float outputs, cache. `indices` is the argument whose bytes are recorded.
fn combine_call(c: &mercs2_formats::fn_vectors::Case, indices: usize, bytes: usize) -> Vec<(u32, Vec<u8>)> {
    let mut layout = [0usize; 8];
    layout[indices] = bytes;
    let mut made = calls(&c.outputs[0], &[&layout]);
    assert_eq!(made.len(), 1, "case {}: one call", c.index);
    made.remove(0).args
}

#[test]
fn fn_00885c80_sample_individual_bone() {
    let v = load(include_str!("fn_vectors/00885c80.vec"), "0x00885c80");
    for c in &v.cases {
        // args: self, out, bone, cache.
        let exe = combine_call(c, 2, 4);
        let mut out = mercs2_anim::graph::BonePose { translation: [0.0; 4], rotation: [0.0; 4], scale: [0.0; 4] };
        let given = std::ptr::from_ref(&out);
        let s = hka::HkaAnimatedSkeleton::new(Arc::default(), 0);
        let mut calls_made = 0;
        s.sample_individual_bone(&mut out, c.input_u32(2), |bones, bone_out, slots, slot_out| {
            calls_made += 1;
            assert_eq!((exe[1].0 as usize, &exe[2].1), (bones.len(), &bones[0].to_le_bytes().to_vec()), "case {}", c.index);
            assert!(std::ptr::eq(bone_out.as_ptr(), given) && exe[3].0 == c.input_u32(1), "case {}: the output", c.index);
            assert_eq!((exe[4].0 as usize, exe[6].0), (slots.len(), slot_out.len() as u32), "case {}", c.index);
        });
        assert_eq!(calls_made, 1, "case {}: calls of the combine", c.index);
    }
}

#[test]
fn fn_00885ca0_sample_individual_float_slot() {
    let v = load(include_str!("fn_vectors/00885ca0.vec"), "0x00885ca0");
    for c in &v.cases {
        // args: self, out, slot, cache.
        let exe = combine_call(c, 5, 4);
        let mut out = 0.0f32;
        let given = std::ptr::from_ref(&out);
        let s = hka::HkaAnimatedSkeleton::new(Arc::default(), 0);
        let mut calls_made = 0;
        s.sample_individual_float_slot(&mut out, c.input_u32(2), |bones, bone_out, slots, slot_out| {
            calls_made += 1;
            assert_eq!((exe[1].0 as usize, exe[3].0), (bones.len(), bone_out.len() as u32), "case {}", c.index);
            assert_eq!((exe[4].0 as usize, &exe[5].1), (slots.len(), &slots[0].to_le_bytes().to_vec()), "case {}", c.index);
            assert!(std::ptr::eq(slot_out.as_ptr(), given) && exe[6].0 == c.input_u32(1), "case {}: the output", c.index);
        });
        assert_eq!(calls_made, 1, "case {}: calls of the combine", c.index);
    }
}

/// The first `count` of the `u16` indices a list-form row holds.
fn indices(list: &[u8], count: u32) -> Vec<u16> {
    assert!(count as usize <= list.len() / 2, "{count} indices in {} bytes", list.len());
    list.as_chunks::<2>().0.iter().take(count as usize).map(|b| u16::from_le_bytes(*b)).collect()
}

#[test]
fn fn_00885cc0_sample_individual_bones() {
    let v = load(include_str!("fn_vectors/00885cc0.vec"), "0x00885cc0");
    for c in &v.cases {
        // args: self, out, bones, count, cache, list.
        let exe = combine_call(c, 2, 8);
        let count = c.input_u32(3);
        let bones = indices(&c.inputs[5], count);
        let mut out = vec![mercs2_anim::graph::BonePose { translation: [0.0; 4], rotation: [0.0; 4], scale: [0.0; 4] }; bones.len()];
        let given = out.as_ptr();
        let s = hka::HkaAnimatedSkeleton::new(Arc::default(), 0);
        let mut calls_made = 0;
        s.sample_individual_bones(&mut out, &bones, |got, bone_out, slots, slot_out| {
            calls_made += 1;
            assert_eq!((exe[1].0, got), (count, bones.as_slice()), "case {}", c.index);
            assert_eq!(&exe[2].1, &c.inputs[5], "case {}: the list itself", c.index);
            assert!(std::ptr::eq(bone_out.as_ptr(), given) && exe[3].0 == c.input_u32(1), "case {}: the output", c.index);
            assert_eq!((exe[4].0 as usize, exe[6].0), (slots.len(), slot_out.len() as u32), "case {}", c.index);
        });
        assert_eq!(calls_made, 1, "case {}: calls of the combine", c.index);
    }
}

#[test]
fn fn_00885cf0_sample_individual_float_slots() {
    let v = load(include_str!("fn_vectors/00885cf0.vec"), "0x00885cf0");
    for c in &v.cases {
        // args: self, out, slots, count, cache, list.
        let exe = combine_call(c, 5, 8);
        let count = c.input_u32(3);
        let slots = indices(&c.inputs[5], count);
        let mut out = vec![0.0f32; slots.len()];
        let given = out.as_ptr();
        let s = hka::HkaAnimatedSkeleton::new(Arc::default(), 0);
        let mut calls_made = 0;
        s.sample_individual_float_slots(&mut out, &slots, |bones, bone_out, got, slot_out| {
            calls_made += 1;
            assert_eq!((exe[1].0 as usize, exe[3].0), (bones.len(), bone_out.len() as u32), "case {}", c.index);
            assert_eq!((exe[4].0, got), (count, slots.as_slice()), "case {}", c.index);
            assert!(std::ptr::eq(slot_out.as_ptr(), given) && exe[6].0 == c.input_u32(1), "case {}: the output", c.index);
        });
        assert_eq!(calls_made, 1, "case {}: calls of the combine", c.index);
    }
}

/// The list of words a control or a skeleton holds: `count` of them from `data`.
fn list(data: &[u8], count: u32, case: u32) -> Vec<u32> {
    assert!(count as usize <= data.len() / 4, "case {case}: a list of {count} in {} bytes", data.len());
    (0..count as usize).map(|i| word(data, 4 * i)).collect()
}

/// A control as its `0x40` bytes and listener array give it: `+4`, `+6`, `+0x2C` / `+0x30`.
fn listed_control(c: &[u8], listeners: &[u8], case: u32) -> hka::HkaDefaultAnimationControl {
    let mut control = hka::HkaDefaultAnimationControl::new(None, false, 0);
    control.base.mem_size = half(c, 4) as u16;
    control.base.reference_count = half(c, 6);
    control.base.listeners = list(listeners, word(c, 0x30), case);
    control
}

fn same_control(what: &str, exe: &[u8], exe_listeners: &[u8], rust: &hka::HkaAnimationControl, case: u32) {
    assert_eq!(half(exe, 6), rust.reference_count, "{what} references");
    assert_eq!(list(exe_listeners, word(exe, 0x30), case), rust.listeners, "{what} listeners");
}

#[test]
fn fn_00885da0_add_listener() {
    let v = load(include_str!("fn_vectors/00885da0.vec"), "0x00885da0");
    for c in &v.cases {
        // args: self, listener, arr. outputs: self, arr, the bump heap (the grown array).
        let (this, arr) = (&c.inputs[0], &c.inputs[2]);
        let mut control = hka::HkaAnimationControl::new(None);
        control.listeners = list(arr, word(this, 0x30), c.index);
        control.add_listener(c.input_u32(1));
        let after = &c.outputs[0];
        let data = if word(after, 0x2C) == word(this, 0x2C) { &c.outputs[1] } else { &c.outputs[2] };
        assert_eq!(list(data, word(after, 0x30), c.index), control.listeners, "case {}", c.index);
    }
}

#[test]
fn fn_00885d60_remove_listener() {
    let v = load(include_str!("fn_vectors/00885d60.vec"), "0x00885d60");
    for c in &v.cases {
        // args: self, listener, arr (the list starts at arr+4; arr+0 is the word in front of it).
        let count = word(&c.inputs[0], 0x30);
        let mut control = hka::HkaAnimationControl::new(None);
        control.listeners = list(&c.inputs[2][4..], count, c.index);
        control.remove_listener(c.input_u32(1));
        let exe_count = word(&c.outputs[0], 0x30) as i32;
        // An empty list ends at -1 in the exe; the port's stays empty.
        let kept = exe_count.max(0) as u32;
        assert_eq!(list(&c.outputs[1][4..], kept, c.index), control.listeners, "case {}", c.index);
        unchanged_except(&format!("case {}", c.index), &c.inputs[0], &c.outputs[0], &[0x30]);
        // The word in front of the array: written (with the last entry) only when the listener was not found.
        let found = list(&c.inputs[2][4..], count, c.index).contains(&c.input_u32(1));
        if found {
            assert_eq!(word(&c.outputs[1], 0), word(&c.inputs[2], 0), "case {}: in front of the list", c.index);
        }
    }
}

/// The skeleton at `0x0198E200` as the list specs hold it: controls at `0x0198E300 + 0x40 n`, the listener `this+8`.
fn listed_skeleton(skel: &[u8], arr: &[u8], controls: &[(u32, hka::HkaDefaultAnimationControl)], case: u32) -> hka::HkaAnimatedSkeleton {
    let mut s = hka::HkaAnimatedSkeleton::new(Arc::default(), 0x0198_E208);
    for id in list(arr, word(skel, 0x14), case) {
        let control = controls.iter().find(|(c, _)| *c == id).map_or_else(|| hka::HkaDefaultAnimationControl::new(None, false, 0), |(_, c)| c.clone());
        s.controls.push((id, control));
    }
    s
}

fn ids(s: &hka::HkaAnimatedSkeleton) -> Vec<u32> {
    s.controls.iter().map(|(id, _)| *id).collect()
}

#[test]
fn fn_00884130_add_animation_control() {
    let v = load(include_str!("fn_vectors/00884130.vec"), "0x00884130");
    for c in &v.cases {
        // args: skel, this, control, arr, c0, la. outputs: skel, arr, c0, la, heap.
        let mut s = listed_skeleton(&c.inputs[0], &c.inputs[3], &[], c.index);
        s.add_animation_control(c.input_u32(2), listed_control(&c.inputs[4], &c.inputs[5], c.index));
        let skel = &c.outputs[0];
        assert_eq!(list(&c.outputs[1], word(skel, 0x14), c.index), ids(&s), "case {} controls", c.index);
        let added = &s.controls.last().expect("the control was appended").1;
        same_control(&format!("case {}", c.index), &c.outputs[2], &c.outputs[3], &added.base, c.index);
    }
}

/// The three controls of the remove specs: `(address, input of the control, input of its listeners)`.
const CONTROLS: [u32; 3] = [0x0198_E300, 0x0198_E340, 0x0198_E380];

fn remove_controls(inputs: &[Vec<u8>], first: usize, case: u32) -> Vec<(u32, hka::HkaDefaultAnimationControl)> {
    (0..3).map(|n| (CONTROLS[n], listed_control(&inputs[first + n], &inputs[first + 3 + n], case))).collect()
}

/// The control `n` after a detach: the one handed back, the one still in the skeleton, or the one never in it.
fn after<'a>(
    n: usize,
    s: &'a hka::HkaAnimatedSkeleton,
    taken: &'a [(u32, hka::HkaDefaultAnimationControl)],
    all: &'a [(u32, hka::HkaDefaultAnimationControl)],
) -> &'a hka::HkaDefaultAnimationControl {
    taken.iter().chain(&s.controls).chain(all).find(|(id, _)| *id == CONTROLS[n]).map(|(_, c)| c).expect("one of the three")
}

#[test]
fn fn_00883d00_remove_animation_control() {
    let v = load(include_str!("fn_vectors/00883d00.vec"), "0x00883d00");
    for c in &v.cases {
        // args: skel, this, control, arr, c0..c2, la0..la2, vt. outputs: skel, arr, c0..c2, la0..la2, calls.
        let all = remove_controls(&c.inputs, 4, c.index);
        let mut s = listed_skeleton(&c.inputs[0], &c.inputs[3], &all, c.index);
        let id = c.input_u32(2);
        let taken: Vec<_> = s.remove_animation_control(id).into_iter().collect();
        let released: Vec<u32> = taken.iter().filter(|(_, last)| *last).map(|_| id).collect();
        let taken: Vec<_> = taken.into_iter().map(|(control, _)| (id, control)).collect();
        assert_eq!(list(&c.outputs[1], word(&c.outputs[0], 0x14), c.index), ids(&s), "case {} controls", c.index);
        for n in 0..3 {
            same_control(&format!("case {} control {n}", c.index), &c.outputs[2 + n], &c.outputs[5 + n], &after(n, &s, &taken, &all).base, c.index);
        }
        let deleted: Vec<u32> = calls(&c.outputs[8], &[&[0, 0]]).iter().map(|call| call.args[0].0).collect();
        assert_eq!(deleted, released, "case {} deletions", c.index);
    }
}

#[test]
fn fn_00883d80_control_deleted() {
    let v = load(include_str!("fn_vectors/00883d80.vec"), "0x00883d80");
    for c in &v.cases {
        // args: skel, this, control, arr, c0..c2, la0..la2.
        let all = remove_controls(&c.inputs, 4, c.index);
        let mut s = listed_skeleton(&c.inputs[0], &c.inputs[3], &all, c.index);
        let id = c.input_u32(2);
        let taken: Vec<_> = s.control_deleted(id).into_iter().map(|control| (id, control)).collect();
        assert_eq!(list(&c.outputs[1], word(&c.outputs[0], 0x14), c.index), ids(&s), "case {} controls", c.index);
        for n in 0..3 {
            same_control(&format!("case {} control {n}", c.index), &c.outputs[2 + n], &c.outputs[5 + n], &after(n, &s, &taken, &all).base, c.index);
        }
    }
}

#[test]
fn fn_008841d0_release_controls() {
    let v = load(include_str!("fn_vectors/008841d0.vec"), "0x008841d0");
    for c in &v.cases {
        // args: skel, this, arr, c0..c2, la0..la2, vt. outputs: skel, c0..c2, la0..la2, calls.
        let all = remove_controls(&c.inputs, 3, c.index);
        let mut s = listed_skeleton(&c.inputs[0], &c.inputs[2], &all, c.index);
        let released = s.release_controls();
        let last: Vec<u32> = released.iter().filter(|(_, _, last)| *last).map(|(id, _, _)| *id).collect();
        let taken: Vec<_> = released.into_iter().map(|(id, control, _)| (id, control)).collect();
        for n in 0..3 {
            same_control(&format!("case {} control {n}", c.index), &c.outputs[1 + n], &c.outputs[4 + n], &after(n, &s, &taken, &all).base, c.index);
        }
        let deleted: Vec<u32> = calls(&c.outputs[7], &[&[0, 0]]).iter().map(|call| call.args[0].0).collect();
        assert_eq!(deleted, last, "case {} deletions", c.index);
    }
}

#[test]
fn fn_00887680_max_blended_track() {
    let v = load(include_str!("fn_vectors/00887680.vec"), "0x00887680");
    for c in &v.cases {
        // args: map (8 bytes), weights (4), slots, tracks; a null buffer is an empty input.
        let map = halves(&c.inputs[0]);
        let map = (!map.is_empty()).then_some(map.as_slice());
        let weights = (!c.inputs[1].is_empty()).then_some(c.inputs[1].as_slice());
        let (slots, tracks) = (c.input_u32(2) as i32, c.input_u32(3) as i32);
        if let Some(map) = map {
            assert!(tracks <= map.len() as i32, "case {}: {tracks} tracks for the map", c.index);
        }
        let got = hka::max_blended_track(map, weights, slots, tracks);
        assert_eq!(got as u32, c.output_u32(0), "case {}", c.index);
    }
}

/// The params block's fields the blend helpers read: `+4`, `+8`, `+0xC`, and whether `+0x10` / `+0x14` are null.
fn blend<'a>(params: &[u8], bytes: &'a [u8], map: &'a [i16], case: u32, limit: i32) -> hka::HkaTrackBlend<'a> {
    let max_track = word(params, 4) as i32;
    assert!(max_track < limit, "case {case}: last track {max_track}");
    hka::HkaTrackBlend {
        max_track,
        num_slots: word(params, 8) as i32,
        weight: f32_at(params, 0xC),
        track_weights: (word(params, 0x10) != 0).then_some(bytes),
        track_to_slot: (word(params, 0x14) != 0).then_some(map),
    }
}

fn halves(b: &[u8]) -> Vec<i16> {
    b.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect()
}

#[test]
fn fn_00886f40_blend_float_tracks() {
    let v = load(include_str!("fn_vectors/00886f40.vec"), "0x00886f40");
    for c in &v.cases {
        // args: params, floats, accum, src, bytes, map.
        let snan = snan_row(c);
        let map = halves(&c.inputs[5]);
        let params = blend(&c.inputs[0], &c.inputs[4], &map, c.index, 8);
        let source = floats(&c.inputs[3]);
        let mut out = floats(&c.inputs[1]);
        let mut accum = floats(&c.inputs[2]);
        let null_accum = accum.is_empty();
        hka::blend_float_tracks(&params, &source, &mut out, (!null_accum).then_some(accum.as_mut_slice()));
        same_floats(&format!("case {} floats", c.index), &c.outputs[0], &out, snan);
        same_floats(&format!("case {} accumulated", c.index), &c.outputs[1], &accum, snan);
    }
}

#[test]
fn fn_008873b0_blend_transform_tracks() {
    let v = load(include_str!("fn_vectors/008873b0.vec"), "0x008873b0");
    for c in &v.cases {
        // args: params, pose, accum, src, bytes, map.
        let snan = snan_row(c);
        let map = halves(&c.inputs[5]);
        let params = blend(&c.inputs[0], &c.inputs[4], &map, c.index, 3);
        let source = poses(&c.inputs[3]);
        let mut pose = poses(&c.inputs[1]);
        let mut accum = floats(&c.inputs[2]);
        let null_accum = accum.is_empty();
        hka::blend_transform_tracks(&params, &source, &mut pose, (!null_accum).then_some(accum.as_mut_slice()));
        same_poses(&format!("case {} pose", c.index), &c.outputs[0], &pose, snan);
        same_floats(&format!("case {} accumulated", c.index), &c.outputs[1], &accum, snan);
    }
}

#[test]
fn fn_008876e0_add_transform_tracks() {
    let v = load(include_str!("fn_vectors/008876e0.vec"), "0x008876e0");
    for c in &v.cases {
        // args: params, pose, src, bytes, map.
        let snan = snan_row(c);
        let map = halves(&c.inputs[4]);
        let params = blend(&c.inputs[0], &c.inputs[3], &map, c.index, 2);
        let source = poses(&c.inputs[2]);
        let mut pose = poses(&c.inputs[1]);
        hka::add_transform_tracks(&params, &map, &source, &mut pose);
        same_poses(&format!("case {} pose", c.index), &c.outputs[0], &pose, snan);
    }
}

#[test]
fn fn_008948e0_normalize_blended_pose() {
    let v = load(include_str!("fn_vectors/008948e0.vec"), "0x008948e0");
    for c in &v.cases {
        // args: pose (6 bones), weights (6), n.
        let n = c.input_u32(2) as usize;
        assert!(n <= 6, "case {}: {n} bones", c.index);
        let mut pose = poses(&c.inputs[0]);
        let weights = floats(&c.inputs[1]);
        hka::normalize_blended_pose(&mut pose[..n], &weights);
        same_poses(&format!("case {}", c.index), &c.outputs[0], &pose, snan_row(c));
    }
}
