//! What a register or a stack slot holds, as far as the code itself shows it.

use std::sync::Arc;

/// Something a function is handed when it starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Param {
    /// A general register, by its number (0 `EAX`, 1 `ECX`, 2 `EDX`, 3 `EBX`, 5 `EBP`, 6 `ESI`, 7 `EDI`).
    Reg(u8),
    /// The dword at `[ESP + n]` on entry; 4 is the first one.
    Stack(u32),
    /// `XMM0` to `XMM7`.
    Xmm(u8),
    /// The x87 stack, 0 being its top.
    Float(u8),
}

pub const REGISTER_NAMES: [&str; 8] = ["EAX", "ECX", "EDX", "EBX", "ESP", "EBP", "ESI", "EDI"];

impl std::fmt::Display for Param {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Param::Reg(n) => f.write_str(REGISTER_NAMES[*n as usize]),
            Param::Stack(n) => write!(f, "stack+{n}"),
            Param::Xmm(n) => write!(f, "XMM{n}"),
            Param::Float(n) => write!(f, "ST{n}"),
        }
    }
}

/// Where a value comes from.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Base {
    Param(Param),
    /// Read from memory at this place.
    Load(Arc<Place>),
    /// What the call at this site gave back in `EAX`.
    Returned(u32),
    /// What `XMM0` holds after the call at this site.
    ReturnedFloat(u32),
    /// `ESP` on entry; the return address is at offset 0.
    Frame,
    /// `ESP` after the function aligned it.
    Aligned,
    /// No base: the offset is the address itself.
    Global,
}

/// A base and a distance from it: an address when it is read through, a value otherwise.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub base: Base,
    pub off: i32,
    /// The distance is `off` plus something that changes (an index, or a pointer that walks through a list).
    pub varies: bool,
}

/// Reads through reads deeper than this are not followed.
const DEPTH: usize = 8;

impl Place {
    pub fn new(base: Base, off: i32) -> Place {
        Place { base, off, varies: false }
    }

    fn depth(&self) -> usize {
        match &self.base {
            Base::Load(p) => 1 + p.depth(),
            _ => 0,
        }
    }

    /// The value read at this place.
    pub fn loaded(&self) -> Val {
        if self.depth() >= DEPTH {
            return Val::Unknown;
        }
        Val::At(Place::new(Base::Load(Arc::new(self.clone())), 0))
    }

    /// A place that covers both, when they start from the same one: an entry of a list and the entry after it.
    fn join(&self, other: &Place) -> Option<Place> {
        let base = match (&self.base, &other.base) {
            (a, b) if a == b => a.clone(),
            (Base::Load(a), Base::Load(b)) => Base::Load(Arc::new(a.join(b)?)),
            _ => return None,
        };
        let varies = self.varies || other.varies || self.off != other.off;
        (!self.is_stack() || !varies).then_some(Place { base, off: self.off, varies })
    }

    pub fn is_stack(&self) -> bool {
        matches!(self.base, Base::Frame | Base::Aligned)
    }
}

/// `EAX`, `[EAX+0x260]`, `[[ESI]+0x4]`: the base, with every read on the way to it in brackets.
impl std::fmt::Display for Base {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Base::Param(p) => write!(f, "{p}"),
            Base::Load(p) => write!(f, "[{p}]"),
            Base::Returned(site) | Base::ReturnedFloat(site) => write!(f, "result@0x{site:08x}"),
            Base::Frame | Base::Aligned => f.write_str("local"),
            Base::Global => f.write_str("global"),
        }
    }
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let each = if self.varies { "+n" } else { "" };
        match (&self.base, self.off) {
            (Base::Global, at) => write!(f, "0x{:08x}{each}", at as u32),
            (b, 0) => write!(f, "{b}{each}"),
            (b, n) if n < 0 => write!(f, "{b}-0x{:x}{each}", n.unsigned_abs()),
            (b, n) => write!(f, "{b}+0x{n:x}{each}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Val {
    Unknown,
    Const(u32),
    At(Place),
}

impl Val {
    pub fn param(p: Param) -> Val {
        Val::At(Place::new(Base::Param(p), 0))
    }

    /// The value moved by a known distance.
    pub fn plus(&self, n: i32) -> Val {
        match self {
            Val::Unknown => Val::Unknown,
            Val::Const(c) => Val::Const(c.wrapping_add(n as u32)),
            Val::At(p) => Val::At(Place { off: p.off.wrapping_add(n), ..p.clone() }),
        }
    }

    /// The value moved by an unknown distance: only a pointer keeps its base.
    pub fn plus_something(&self) -> Val {
        match self {
            Val::At(p) if !p.is_stack() => Val::At(Place { varies: true, ..p.clone() }),
            _ => Val::Unknown,
        }
    }

    pub fn place(&self) -> Option<Place> {
        match self {
            Val::Unknown => None,
            Val::Const(c) => Some(Place::new(Base::Global, *c as i32)),
            Val::At(p) => Some(p.clone()),
        }
    }

    /// The parameter this value is, unchanged.
    pub fn as_param(&self) -> Option<Param> {
        match self {
            Val::At(Place { base: Base::Param(p), off: 0, varies: false }) => Some(*p),
            _ => None,
        }
    }

    /// What holds where two ways through the function meet.
    pub fn join(&self, other: &Val) -> Val {
        match (self, other) {
            (a, b) if a == b => a.clone(),
            (Val::At(a), Val::At(b)) => a.join(b).map_or(Val::Unknown, Val::At),
            _ => Val::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_through_a_read_is_written_in_brackets() {
        let car = Val::param(Param::Reg(0));
        let body = car.plus(0x260).place().unwrap().loaded();
        assert_eq!(body.plus(0x1a0).place().unwrap().to_string(), "[EAX+0x260]+0x1a0");
        assert_eq!(Val::Const(0xb9b688).place().unwrap().to_string(), "0x00b9b688");
    }

    #[test]
    fn two_ways_with_one_pointer_at_two_distances_keep_the_pointer() {
        let p = Val::param(Param::Stack(4));
        let walked = p.join(&p.plus(4));
        assert_eq!(walked.place().unwrap().to_string(), "stack+4+n");
        assert_eq!(walked.join(&p.plus(8)), walked, "a third distance changes nothing");
        assert_eq!(p.join(&Val::param(Param::Stack(8))), Val::Unknown);
    }

    #[test]
    fn the_first_entry_of_a_list_and_a_later_one_are_an_entry_of_that_list() {
        let list = Val::param(Param::Reg(6));
        let first = list.place().unwrap().loaded();
        let later = list.plus_something().place().unwrap().loaded();
        assert_eq!(first.join(&later).plus(0xc).place().unwrap().to_string(), "[ESI+n]+0xc");
        let other = Val::param(Param::Reg(7)).place().unwrap().loaded();
        assert_eq!(first.join(&other), Val::Unknown);
    }

    #[test]
    fn only_the_unchanged_value_is_the_parameter() {
        let p = Val::param(Param::Reg(7));
        assert_eq!(p.as_param(), Some(Param::Reg(7)));
        assert_eq!(p.plus(4).as_param(), None);
    }
}
