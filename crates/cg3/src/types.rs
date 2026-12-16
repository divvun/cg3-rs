//! Core type aliases for the cg3 port.
//!
//! **UTF-8 throughout.** The C++ text types are UTF-16; this port is
//! `String` / `&str` / `char` (Unicode scalars) end to end. There is no UTF-16
//! representation, so byte- vs codepoint-level scanning is decided per call
//! site. Regex goes through `regex` / `fancy-regex` with parity checks.

// [spec:cg3:def:stdafx.cg3.uint32-vector]
/// C++ `uint32Vector` (`std::vector<uint32_t>`).
pub type Uint32Vector = Vec<u32>;

// [spec:cg3:def:stdafx.cg3.flags-t]
/// C++ `flags_t` (`boost::dynamic_bitset<>`): a growable vector of bits, packed
/// 64 to a word as boost packs them.
///
/// It holds the per-set masks: `Grammar::sets_by_tag` keeps one per indexed
/// tag, each as long as the grammar has sets, and every cohort's
/// `possible_sets` is the union of its tags' masks. A large grammar indexes
/// thousands of tags against thousands of sets, so one byte per bit would cost
/// eight times the memory and eight times the work to union.
///
/// Bits at or beyond `len` are always clear, so whole words can be ORed and
/// scanned without masking.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DynBitset {
    words: Vec<u64>,
    len: usize,
}

impl DynBitset {
    /// `len` bits, all clear.
    pub fn with_len(len: usize) -> Self {
        DynBitset {
            words: vec![0; len.div_ceil(64)],
            len,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.words.clear();
        self.len = 0;
    }

    /// Grows or shrinks to `len` bits. Bits it adds are clear.
    pub fn resize(&mut self, len: usize) {
        self.words.resize(len.div_ceil(64), 0);
        if !len.is_multiple_of(64)
            && let Some(last) = self.words.last_mut()
        {
            *last &= (1u64 << (len % 64)) - 1;
        }
        self.len = len;
    }

    /// Bit `i`; clear for any `i` at or beyond `len`.
    pub fn get(&self, i: usize) -> bool {
        i < self.len && (self.words[i / 64] >> (i % 64)) & 1 == 1
    }

    /// Sets bit `i`, growing to `i + 1` bits first if it is beyond `len`.
    pub fn set(&mut self, i: usize) {
        if i >= self.len {
            self.resize(i + 1);
        }
        self.words[i / 64] |= 1u64 << (i % 64);
    }

    /// ORs `other` in, first growing to its length if it is longer: what
    /// boost's `|=` does once the operands are resized to match.
    pub fn union_with(&mut self, other: &DynBitset) {
        if other.len > self.len {
            self.resize(other.len);
        }
        for (word, &bits) in self.words.iter_mut().zip(&other.words) {
            *word |= bits;
        }
    }

    /// The indices of the set bits, ascending.
    pub fn ones(&self) -> impl Iterator<Item = usize> + '_ {
        self.words.iter().enumerate().flat_map(|(at, &word)| {
            let mut rest = word;
            std::iter::from_fn(move || {
                if rest == 0 {
                    return None;
                }
                let bit = rest.trailing_zeros() as usize;
                rest &= rest - 1;
                Some(at * 64 + bit)
            })
        })
    }
}

/// `bits[i]` reads bit `i`, as [`DynBitset::get`] does.
impl std::ops::Index<usize> for DynBitset {
    type Output = bool;
    fn index(&self, i: usize) -> &bool {
        if self.get(i) { &true } else { &false }
    }
}

// ---------------------------------------------------------------------------
// Wave 4 (w4-sentinels-newtypes): domain newtypes over the raw `uint32_t`
// identity values that the C++ passed around untyped. `#[repr(transparent)]`
// keeps them layout-identical to `u32`, and `.get()` / `.0` extract the raw
// value at the wire read/write boundary so the `.cg3b` / pipe / JSONL byte
// streams are unchanged. They make "a tag hash", "a set number", and "a global
// cohort number" distinct types so they can't be crossed by accident.
// ---------------------------------------------------------------------------
macro_rules! value_newtype {
    ($(#[$m:meta])* $name:ident) => {
        $(#[$m])*
        #[derive(Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
        #[repr(transparent)]
        pub struct $name(pub u32);

        impl $name {
            /// The underlying `u32` (for wire I/O and raw-keyed containers).
            #[inline]
            pub const fn get(self) -> u32 {
                self.0
            }

            /// Wrapping `+ n`, staying in the domain (C++ `++global_number`).
            #[inline]
            pub const fn wrapping_add(self, n: u32) -> Self {
                Self(self.0.wrapping_add(n))
            }
        }

        impl std::fmt::Display for $name {
            #[inline]
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

value_newtype!(
    /// A tag's `SuperFastHash` value (C++ `Tag::hash`, `Reading::baseform`, …).
    /// `0` is never a real hash, so `Option<TagHash>` models "no tag".
    TagHash
);
value_newtype!(
    /// A set's dense list number (C++ `Set::number`), as serialized in `.cg3b`.
    SetNumber
);
value_newtype!(
    /// A cohort's monotonically-increasing global number (C++
    /// `Cohort::global_number` / `dep_self` / `dep_parent`).
    GlobalNumber
);

#[cfg(test)]
mod tests {
    use super::DynBitset;

    #[test]
    fn bits_pack_across_word_boundaries() {
        let mut b = DynBitset::with_len(130);
        for i in [0, 63, 64, 129] {
            b.set(i);
        }
        assert_eq!(b.ones().collect::<Vec<_>>(), [0, 63, 64, 129]);
        assert!(b[64] && !b[65] && !b[500]);
        assert_eq!(b.len(), 130);
    }

    #[test]
    fn shrinking_clears_the_bits_it_drops() {
        let mut b = DynBitset::with_len(70);
        b.set(5);
        b.set(68);
        b.resize(66);
        b.resize(70);
        assert_eq!(b.ones().collect::<Vec<_>>(), [5]);
    }

    #[test]
    fn union_grows_to_the_longer_operand() {
        let mut short = DynBitset::with_len(3);
        short.set(1);
        let mut long = DynBitset::with_len(100);
        long.set(99);
        short.union_with(&long);
        assert_eq!(short.len(), 100);
        assert_eq!(short.ones().collect::<Vec<_>>(), [1, 99]);
    }

    #[test]
    fn setting_past_the_end_grows() {
        let mut b = DynBitset::default();
        b.set(200);
        assert_eq!(b.len(), 201);
        assert_eq!(b.ones().collect::<Vec<_>>(), [200]);
    }
}
