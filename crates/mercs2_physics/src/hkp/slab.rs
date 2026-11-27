//! The store of the world's heap objects (entities, contact managers, islands, actions): each lives
//! in a slot whose index is the object's handle, as its address is in the executable. A freed slot is
//! given to the next object made; a handle whose object was freed is a hard error to index.

use std::ops::{Index, IndexMut};

/// Slots of `T` by handle.
#[derive(Clone, Debug, PartialEq)]
pub struct Slab<T> {
    slots: Vec<Option<T>>,
    free: Vec<usize>,
}

impl<T> Default for Slab<T> {
    fn default() -> Slab<T> {
        Slab { slots: Vec::new(), free: Vec::new() }
    }
}

impl<T> Slab<T> {
    /// Puts `item` in a slot; its handle. The slot freed last is taken first.
    pub fn insert(&mut self, item: T) -> usize {
        match self.free.pop() {
            Some(h) => {
                self.slots[h] = Some(item);
                h
            }
            None => {
                self.slots.push(Some(item));
                self.slots.len() - 1
            }
        }
    }

    /// Takes the object of `handle` out and frees its slot.
    pub fn remove(&mut self, handle: usize) -> T {
        let item = self.slots.get_mut(handle).and_then(Option::take).unwrap_or_else(|| panic!("handle {handle} names no object"));
        self.free.push(handle);
        item
    }

    /// The object of `handle`, when it is live.
    pub fn get(&self, handle: usize) -> Option<&T> {
        self.slots.get(handle).and_then(Option::as_ref)
    }

    /// The number of live objects.
    pub fn len(&self) -> usize {
        self.slots.len() - self.free.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every live object with its handle, by handle.
    pub fn iter(&self) -> impl Iterator<Item = (usize, &T)> {
        self.slots.iter().enumerate().filter_map(|(h, s)| s.as_ref().map(|t| (h, t)))
    }
}

impl<T> Index<usize> for Slab<T> {
    type Output = T;
    fn index(&self, handle: usize) -> &T {
        self.slots.get(handle).and_then(Option::as_ref).unwrap_or_else(|| panic!("handle {handle} names no object"))
    }
}

impl<T> IndexMut<usize> for Slab<T> {
    fn index_mut(&mut self, handle: usize) -> &mut T {
        self.slots.get_mut(handle).and_then(Option::as_mut).unwrap_or_else(|| panic!("handle {handle} names no object"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A freed slot is reused, and a freed handle is refused.
    #[test]
    fn a_freed_slot_is_given_to_the_next_object() {
        let mut s = Slab::default();
        let (a, b) = (s.insert('a'), s.insert('b'));
        assert_eq!((a, b, s.len()), (0, 1, 2));
        assert_eq!(s.remove(a), 'a');
        assert_eq!((s.get(a), s.len()), (None, 1));
        assert_eq!(s.insert('c'), a);
        assert_eq!(s.iter().collect::<Vec<_>>(), [(0, &'c'), (1, &'b')]);
    }

    #[test]
    #[should_panic(expected = "handle 0 names no object")]
    fn a_freed_handle_is_refused() {
        let mut s = Slab::default();
        let a = s.insert(1);
        s.remove(a);
        let _ = s[a];
    }
}
