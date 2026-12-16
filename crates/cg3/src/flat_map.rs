//! A map kept as one vector of pairs sorted by key: the shape of boost's
//! `flat_map`, which the C++ uses for the small maps a rule rebuilds for every
//! cohort it visits.
//!
//! `BTreeMap` answers the same lookups, but allocates a node as it grows and
//! frees it on `clear`, so a map emptied and refilled per cohort pays for the
//! allocator every time. Here `clear` keeps the vector's capacity, and a map
//! of a cohort's handful of readings is searched within a cache line or two.

/// Pairs sorted by key, at most one per key.
#[derive(Debug, Clone)]
pub struct FlatMap<K, V> {
    entries: Vec<(K, V)>,
}

impl<K, V> Default for FlatMap<K, V> {
    fn default() -> Self {
        FlatMap {
            entries: Vec::new(),
        }
    }
}

impl<K: Ord, V> FlatMap<K, V> {
    fn position(&self, key: &K) -> Result<usize, usize> {
        self.entries.binary_search_by(|(k, _)| k.cmp(key))
    }

    pub fn get(&self, key: &K) -> Option<&V> {
        self.position(key).ok().map(|i| &self.entries[i].1)
    }

    /// Sets `key` to `value`, returning the value it replaced, as
    /// `BTreeMap::insert` does.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        match self.position(&key) {
            Ok(i) => Some(std::mem::replace(&mut self.entries[i].1, value)),
            Err(i) => {
                self.entries.insert(i, (key, value));
                None
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Empties the map and keeps its capacity for the next fill.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// The pairs in ascending key order.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.entries.iter().map(|(k, v)| (k, v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_overwrites_and_reports_the_old_value() {
        let mut m = FlatMap::default();
        assert_eq!(m.insert(7u32, 'a'), None);
        assert_eq!(m.insert(7, 'b'), Some('a'));
        assert_eq!(m.get(&7), Some(&'b'));
        assert_eq!(m.iter().count(), 1);
    }

    #[test]
    fn keys_stay_sorted_whatever_the_insertion_order() {
        let mut m = FlatMap::default();
        for k in [5u32, 1, 9, 3, 7] {
            m.insert(k, k * 10);
        }
        let keys: Vec<u32> = m.iter().map(|(k, _)| *k).collect();
        assert_eq!(keys, [1, 3, 5, 7, 9]);
        assert_eq!(m.get(&3), Some(&30));
        assert_eq!(m.get(&4), None);
    }

    #[test]
    fn clear_empties_but_keeps_capacity() {
        let mut m = FlatMap::default();
        for k in 0..64u32 {
            m.insert(k, ());
        }
        let capacity = m.entries.capacity();
        m.clear();
        assert!(m.is_empty());
        assert_eq!(m.get(&0), None);
        assert_eq!(m.entries.capacity(), capacity);
    }
}
