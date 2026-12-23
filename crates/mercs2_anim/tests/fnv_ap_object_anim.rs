//! The removals `Object.StopAnimation` and `Object.StopAllAnimation` make, against the exe's bytes where the PC
//! has them. Vectors in `fn_vectors/`.

use std::sync::Arc;

use mercs2_anim::graph::{AnimAsset, BonePose, SamplerClip};
use mercs2_anim::hka_control as hka;
use mercs2_formats::fn_vectors::{End, Vectors};

const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

fn word(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

/// An animation no removal samples.
struct Still;

impl hka::HkaSkeletalAnimation for Still {
    fn duration(&self) -> f32 {
        1.0
    }
    fn num_transform_tracks(&self) -> usize {
        1
    }
    fn num_float_tracks(&self) -> usize {
        0
    }
    fn sample_tracks(&self, _: f32, _: &mut [BonePose], _: &mut [f32]) {}
    fn sample_partial_tracks(&self, _: f32, _: usize, _: &mut [BonePose], _: usize, _: &mut [f32]) {}
}

/// A controller that holds one control per hash of `hashes`, in order, each listened to by the skeleton.
fn controller(hashes: &[u32]) -> hka::GameAnimationController {
    let controls = hashes
        .iter()
        .enumerate()
        .map(|(i, &hash)| {
            let asset = Arc::new(AnimAsset { kind: 2, clip: SamplerClip { hash, duration: 1.0, root_speed: 0.0, events: Vec::new(), track_bones: vec![1] } });
            let binding = hka::HkaAnimationBinding { animation: Arc::new(Still), transform_track_to_bone: Some(vec![0]), float_track_to_slot: None, blend_hint: 0 };
            let mut c = hka::GameAnimationControl::new(asset, binding, 0);
            c.base.base.listeners = vec![0];
            (i as u32, c)
        })
        .collect();
    let skeleton = hka::HkaAnimatedSkeleton {
        reference_count: 1,
        listener_id: 0,
        controls,
        skeleton: Arc::new(hka::HkaSkeletonRef::default()),
        reference_pose_weight_threshold: 0.0,
    };
    hka::GameAnimationController { skeleton: Some(skeleton), next_id: hashes.len() as u32 }
}

#[test]
fn fn_0067bb30_remove_clips_named() {
    let v = Vectors::parse(include_str!("fn_vectors/0067bb30.vec")).expect("vectors file parses");
    assert_eq!(v.header("function"), Some("0x0067bb30"));
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
    let args = v.header("args").expect("an args header");
    let names: Vec<&str> = args.split(',').map(|a| a.split(':').next().unwrap_or(a)).collect();
    let at = |n: &str| names.iter().position(|a| *a == n).unwrap_or_else(|| panic!("no argument {n}"));
    assert!(!v.cases.is_empty());
    const AT: [u32; 3] = [0x0198_E300, 0x0198_E3B0, 0x0198_E460];
    for c in &v.cases {
        let what = format!("case {}", c.index);
        assert_eq!(c.end, End::Returned, "{what}");
        let count = word(&c.inputs[at("skel")], 0x14) as usize;
        assert!(count <= 3, "{what}: {count} controls");
        let hashes: Vec<u32> = ["a0", "a1", "a2"].iter().take(count).map(|n| word(&c.inputs[at(n)], 4)).collect();
        let mut ported = controller(&hashes);
        ported.remove_clips_named(c.input_u32(1));
        let s = ported.skeleton.expect("kept");
        // outputs: skel, arr, c0, c1, c2.
        assert_eq!(word(&c.outputs[0], 0x14) as usize, s.controls.len(), "{what}: controls left");
        for (slot, (id, _)) in s.controls.iter().enumerate() {
            assert_eq!(word(&c.outputs[1], 4 * slot), AT[*id as usize], "{what}: slot {slot}");
        }
        for (i, name) in ["c0", "c1", "c2"].iter().enumerate() {
            let (input, exe) = (&c.inputs[at(name)], &c.outputs[2 + i]);
            let listeners = match s.controls.iter().find(|(id, _)| *id as usize == i) {
                Some((_, g)) => g.base.base.listeners.len(),
                None if i < count => 0,
                None => 1,
            };
            assert_eq!(word(exe, 0x30) as usize, listeners, "{what} control {i}: listeners");
            for off in (0..input.len()).step_by(4).filter(|&off| off != 0x30) {
                assert_eq!(word(input, off), word(exe, off), "{what} control {i}: +{off:#x} changed");
            }
        }
    }
}

/// The PS3 counterpart `0x1FD1A8` of `0x67BD90` (no PC bytes to run): every control goes.
#[test]
fn remove_all_clips_leaves_none() {
    let mut c = controller(&[1, 2, 1]);
    c.remove_all_clips();
    assert!(c.skeleton.expect("kept").controls.is_empty());
    let mut none = hka::GameAnimationController::default();
    none.remove_all_clips();
    assert!(none.skeleton.is_none());
}
