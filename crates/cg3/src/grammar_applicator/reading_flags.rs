//! A set of live readings, as a vector indexed by arena slot.

use crate::arena::{GenArena, ReadingId};

/// A set of [`ReadingId`]s: the C++ one-bit `Reading::matched_target` and
/// `Reading::matched_tests` flags. They are bookkeeping for the rule being
/// run, not part of the document, so the rule scratch holds them.
///
/// Each slot of the reading arena owns one entry here, holding the id of the
/// reading that was in the set when it last went in. Membership is that entry
/// equalling the id asked about, generation included, so a reading allocated
/// into a recycled slot does not inherit the flag of the reading freed from
/// it, and no pass is needed to forget freed readings. A hash set gives the
/// same answers for live ids, but hashes every id on the rule loop's hottest
/// path and holds on to freed ids until something prunes them.
#[derive(Debug, Clone, Default)]
pub struct ReadingFlags {
    by_slot: Vec<Option<ReadingId>>,
}

impl ReadingFlags {
    pub fn insert(&mut self, id: ReadingId) {
        let slot = GenArena::<()>::index_of(id.0) as usize;
        if slot >= self.by_slot.len() {
            self.by_slot.resize(slot + 1, None);
        }
        self.by_slot[slot] = Some(id);
    }

    pub fn remove(&mut self, id: &ReadingId) {
        if let Some(entry) = self
            .by_slot
            .get_mut(GenArena::<()>::index_of(id.0) as usize)
            && *entry == Some(*id)
        {
            *entry = None;
        }
    }

    pub fn contains(&self, id: &ReadingId) -> bool {
        self.by_slot.get(GenArena::<()>::index_of(id.0) as usize) == Some(&Some(*id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recycled_slot_starts_outside_the_set() {
        let mut arena: GenArena<u8> = GenArena::new();
        let first = ReadingId(arena.alloc(1));
        let mut flags = ReadingFlags::default();
        flags.insert(first);
        assert!(flags.contains(&first));

        arena.free_slot(first.0);
        let second = ReadingId(arena.alloc(2));
        assert_eq!(
            GenArena::<u8>::index_of(first.0),
            GenArena::<u8>::index_of(second.0)
        );
        assert!(!flags.contains(&second));

        flags.insert(second);
        assert!(flags.contains(&second));
        assert!(!flags.contains(&first));
    }

    #[test]
    fn removing_freed_id_keeps_slots_new_reading() {
        let mut arena: GenArena<u8> = GenArena::new();
        let first = ReadingId(arena.alloc(1));
        arena.free_slot(first.0);
        let second = ReadingId(arena.alloc(2));
        let mut flags = ReadingFlags::default();
        flags.insert(second);
        flags.remove(&first);
        assert!(flags.contains(&second));
        flags.remove(&second);
        assert!(!flags.contains(&second));
    }

    #[test]
    fn ids_beyond_every_insert_are_outside_the_set() {
        let mut flags = ReadingFlags::default();
        flags.insert(ReadingId(3));
        assert!(!flags.contains(&ReadingId(40)));
        flags.remove(&ReadingId(40));
        assert!(flags.contains(&ReadingId(3)));
    }
}
