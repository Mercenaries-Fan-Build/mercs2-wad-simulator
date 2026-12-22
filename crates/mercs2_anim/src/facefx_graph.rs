//! The FaceFX SDK's anim objects as the exe builds them: the animation record of a face anim group (vtable
//! `0xBD24FC`, `0x58` bytes, constructor `0x72AD90`, copy constructor `0x72AE50`) and the group that holds them
//! (vtable `0xBD250C`, `0x14` bytes, constructor `0x72AC90`).
//!
//! The parsed form of both is [`mercs2_formats::facefx::Anim`] and [`AnimGroup`]; what the exe's object holds beyond it
//! (the start and end times, the link flag) sits in [`FxAnimObject`]. The interned-name handle at `+4` of every
//! SDK object is a [`String`] here (the null name `[0x17CF0E0]` is the empty string); a handle's reference count has
//! no counterpart.

use mercs2_formats::facefx::{Anim, AnimGroup};

/// `[0xBEAFA4]`: the default of the anim's float at `+0x20` (`0.16`).
pub const DEFAULT_F20: f32 = f32::from_bits(0x3E23_D70A);
/// `[0xBEB588]`: the default of the anim's float at `+0x24` (`0.22`).
pub const DEFAULT_F24: f32 = f32::from_bits(0x3E61_47AE);
/// `[0xB9B664]`: the default end time at `+0x1C` (`1.0`).
const DEFAULT_END: f32 = 1.0;

/// The exe's anim object (`0x58` bytes, vtable `0xBD24FC`, base class vtable `0xBD2674`).
///
/// Offsets: `+0x04` name handle ([`Anim::name`]), `+0x08` word (0 from the constructor), `+0x0C` curve array
/// (data, capacity, count; [`Anim::curves`]), `+0x18` start time, `+0x1C` end time, `+0x20` / `+0x24`
/// ([`Anim::f20`] / [`Anim::f24`]), `+0x28` bone-weight array (data, capacity, count; [`Anim::bone_weights`]), `+0x34` the
/// link flag (a byte), `+0x38` and `+0x44` two FxStrings (data, capacity, length; [`Anim::s38`] / [`Anim::s44`]),
/// `+0x50` [`Anim::u50`] (`0xFFFFFFFF` is `None`), `+0x54` a word (0 from the constructor).
#[derive(Debug, Clone, PartialEq)]
pub struct FxAnimObject {
    /// The parsed fields the object holds.
    pub anim: Anim,
    /// `+0x18`.
    pub start: f32,
    /// `+0x1C`.
    pub end: f32,
    /// `+0x34`: set once the anim's curves are bound to the face graph's nodes.
    pub linked: bool,
    /// `+0x08`.
    pub word8: u32,
    /// `+0x54`.
    pub word54: u32,
}

impl FxAnimObject {
    /// The anim constructor `0x72AD90`: no curves, no weights, empty names, start 0, end `1.0`, the floats at `+0x20` /
    /// `+0x24` at their defaults, not linked, `+0x50` unset.
    pub fn new() -> FxAnimObject {
        FxAnimObject {
            anim: Anim {
                name: String::new(),
                curves: Vec::new(),
                f20: DEFAULT_F20,
                f24: DEFAULT_F24,
                bone_weights: Vec::new(),
                s38: String::new(),
                s44: String::new(),
                u50: None,
            },
            start: 0.0,
            end: DEFAULT_END,
            linked: false,
            word8: 0,
            word54: 0,
        }
    }
}

impl FxAnimObject {
    /// The anim copy constructor `0x72AE50`: the name (`0x728160`), the word at `+8`, the curve array (`0x72BB10`), the
    /// floats at `+0x18`, `+0x1C`, `+0x20`, `+0x24`, the bone-weight array (`0x72BB80`), the link flag, the two FxStrings
    /// at `+0x38` / `+0x44` (`0x728DC0`), `+0x50` and `+0x54` of `self`. The exe moves the four floats through the x87
    /// stack, which quiets a signalling NaN; the copy here keeps the bits.
    pub fn duplicate(&self) -> FxAnimObject {
        FxAnimObject {
            anim: Anim {
                name: self.anim.name.clone(),
                curves: self.anim.curves.clone(),
                f20: self.anim.f20,
                f24: self.anim.f24,
                bone_weights: self.anim.bone_weights.clone(),
                s38: self.anim.s38.clone(),
                s44: self.anim.s44.clone(),
                u50: self.anim.u50,
            },
            start: self.start,
            end: self.end,
            linked: self.linked,
            word8: self.word8,
            word54: self.word54,
        }
    }
}

impl Default for FxAnimObject {
    fn default() -> FxAnimObject {
        FxAnimObject::new()
    }
}

/// The anim group the exe allocates (`0x72AC90`: `new` of `0x14` bytes through `0x72DF00`, then the constructor): the
/// null name at `+4` and an empty anim array at `+8` (data, capacity, count). The exe's result is null when the
/// allocation fails; an allocation here cannot.
pub fn new_anim_group() -> AnimGroup {
    AnimGroup { name: String::new(), anims: Vec::new() }
}
