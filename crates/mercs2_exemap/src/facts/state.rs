//! The registers and the stack at one point of a function.

use std::collections::BTreeMap;

use super::value::{Base, Param, Place, Val};

/// A stack slot: whether it is counted from the aligned stack pointer, and its offset.
type Slot = (bool, i32);

/// How far above an address handed to a call its callee may have written. A local array can be longer; a value kept
/// behind one is then wrongly believed unchanged.
const WRITTEN_THROUGH: i32 = 0x40;

pub const ESP: usize = 4;
pub const EBP: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub regs: [Val; 8],
    pub xmm: [Val; 8],
    /// Slots written since entry. A slot that is absent holds what it held on entry.
    slots: BTreeMap<Slot, Val>,
    /// x87 values pushed since entry, less those popped; `None` when two ways disagree.
    pub fpu: Option<i32>,
    /// Bytes pushed for a call that has not been made yet.
    pub pending: i32,
    /// Only the function's own frame has been set up so far: a push puts something away, it hands nothing over.
    pub prologue: bool,
}

impl State {
    pub fn entry() -> State {
        let mut regs: [Val; 8] = std::array::from_fn(|n| Val::param(Param::Reg(n as u8)));
        regs[ESP] = Val::At(Place::new(Base::Frame, 0));
        State { regs, xmm: std::array::from_fn(|n| Val::param(Param::Xmm(n as u8))), slots: BTreeMap::new(), fpu: Some(0), pending: 0, prologue: true }
    }

    fn slot(p: &Place) -> Option<Slot> {
        (p.is_stack() && !p.varies).then_some((p.base == Base::Aligned, p.off))
    }

    /// The dword at a stack place.
    pub fn read(&self, p: &Place) -> Val {
        let Some(slot) = State::slot(p) else { return Val::Unknown };
        match self.slots.get(&slot) {
            Some(v) => v.clone(),
            None if self.overlapped(slot) || slot.0 || slot.1 < 4 => Val::Unknown,
            None => Val::param(Param::Stack(slot.1 as u32)),
        }
    }

    /// The stack parameter whose bytes hold this place, if nothing has been written over it.
    pub fn param_at(&self, p: &Place) -> Option<Param> {
        let (aligned, off) = State::slot(p)?;
        let start = off & !3;
        (!aligned && start >= 4 && !self.slots.contains_key(&(false, start)) && !self.overlapped((false, start))).then_some(Param::Stack(start as u32))
    }

    fn overlapped(&self, (aligned, off): Slot) -> bool {
        self.slots.range((aligned, off - 3)..(aligned, off + 4)).any(|(s, _)| s.1 != off)
    }

    /// `bytes` bytes written at a stack place; the value is kept when it is a dword.
    pub fn write(&mut self, p: &Place, bytes: usize, v: Val) {
        let Some((aligned, off)) = State::slot(p) else { return };
        let end = off + bytes.max(1) as i32;
        let gone: Vec<Slot> = self.slots.range((aligned, off - 3)..(aligned, end)).map(|(s, _)| *s).collect();
        for s in gone {
            self.slots.insert(s, Val::Unknown);
        }
        if bytes == 4 {
            self.slots.insert((aligned, off), v);
            return;
        }
        let mut at = off & !3;
        while at < end {
            self.slots.insert((aligned, at), Val::Unknown);
            at += 4;
        }
    }

    /// A call was handed this stack address: what lies there is no longer known.
    pub fn may_be_written(&mut self, p: &Place) {
        let Some((aligned, off)) = State::slot(p) else { return };
        for (_, v) in self.slots.range_mut((aligned, off)..(aligned, off + WRITTEN_THROUGH)) {
            *v = Val::Unknown;
        }
    }

    pub fn push(&mut self, v: Val) {
        self.regs[ESP] = self.regs[ESP].plus(-4);
        if let Some(p) = self.regs[ESP].place() {
            self.write(&p, 4, v);
        }
    }

    pub fn pop(&mut self) -> Val {
        let v = self.top(0);
        self.regs[ESP] = self.regs[ESP].plus(4);
        v
    }

    /// The dword `n` bytes above the stack pointer.
    pub fn top(&self, n: i32) -> Val {
        self.regs[ESP].plus(n).place().map_or(Val::Unknown, |p| self.read(&p))
    }

    /// Take in what another way brings to this point; whether anything changed.
    pub fn join(&mut self, other: &State) -> bool {
        let before = self.clone();
        for n in 0..8 {
            self.regs[n] = self.regs[n].join(&other.regs[n]);
            self.xmm[n] = self.xmm[n].join(&other.xmm[n]);
        }
        let all: Vec<Slot> = self.slots.keys().chain(other.slots.keys()).copied().collect();
        for s in all {
            let v = match (self.slots.get(&s), other.slots.get(&s)) {
                (Some(a), Some(b)) => a.join(b),
                _ => Val::Unknown,
            };
            self.slots.insert(s, v);
        }
        if self.fpu != other.fpu {
            self.fpu = None;
        }
        if self.pending != other.pending {
            self.pending = 0;
        }
        self.prologue &= other.prologue;
        *self != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(off: i32) -> Place {
        Place::new(Base::Frame, off)
    }

    #[test]
    fn a_saved_register_comes_back_as_itself() {
        let mut s = State::entry();
        s.push(s.regs[6].clone());
        s.regs[6] = Val::Const(1);
        s.regs[6] = s.pop();
        assert_eq!(s.regs[6].as_param(), Some(Param::Reg(6)));
        assert_eq!(s, { let mut e = State::entry(); e.write(&at(-4), 4, Val::param(Param::Reg(6))); e });
    }

    #[test]
    fn an_argument_slot_is_the_argument_until_it_is_written() {
        let mut s = State::entry();
        assert_eq!(s.read(&at(8)).as_param(), Some(Param::Stack(8)));
        assert_eq!(s.param_at(&at(9)), Some(Param::Stack(8)), "a byte of it");
        s.write(&at(8), 1, Val::Unknown);
        assert_eq!(s.read(&at(8)), Val::Unknown);
        assert_eq!(s.param_at(&at(8)), None);
        assert_eq!(s.read(&at(0)), Val::Unknown, "the return address is no argument");
    }

    #[test]
    fn a_slot_written_on_one_way_only_is_unknown_where_they_meet() {
        let (mut a, b) = (State::entry(), State::entry());
        a.write(&at(4), 4, Val::Const(7));
        assert!(a.join(&b));
        assert_eq!(a.read(&at(4)), Val::Unknown);
        assert!(!a.join(&b), "joining the same again changes nothing");
    }

    #[test]
    fn an_address_handed_to_a_call_makes_what_lies_there_unknown() {
        let mut s = State::entry();
        s.write(&at(-8), 4, Val::Const(1));
        s.write(&at(-16), 4, Val::Const(2));
        s.may_be_written(&at(-8));
        assert_eq!((s.read(&at(-8)), s.read(&at(-16))), (Val::Unknown, Val::Const(2)));
    }
}
