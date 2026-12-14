//! Port of `src/Tag.hpp` — the `Tag` type and its tag-flag constants, comparison
//! functors, and tag-container typedefs. Wave 2 TYPE-SKELETON pass: only the
//! type definitions are ported here; the method/function bodies
//! (`parseTagRaw`, `rehash`, the string conversion, `parseNumeric`, the copy
//! constructor, and the functor `operator()`s) land in a later pass.
//!
//! Pointer→arena mapping: C++ `Tag*` → [`TagId`], `Set*` → [`SetId`].

use crate::arena::{SetId, TagId};
use crate::error::{NumberRole, ReservedNumber};
use crate::flat_unordered_map::FlatUnorderedMap;
use crate::grammar::{GrammarCore, Phase, TagSpace};
use crate::inlines::{
    NUMERIC_MAX, NUMERIC_MIN, hash_value, hash_value_bytes, hash_value_str, is_textual,
};
use crate::math_parser::{MathError, MathErrorKind, MathParser};
use crate::sorted_vector::SortedVector;
use crate::types::TagHash;
use crate::uextras::eq_ignore_case;

// C++ `using SetVector = std::vector<Set*>;` (forward-declared in Tag.hpp).
// NOTE(lead): Set.hpp re-declares the identical `SetVector` typedef as
// `set.cg3.set-vector`; in this two-module split the same alias lives in both
// `tag` and `set`. They are byte-identical (`Vec<SetId>`); a later pass may
// canonicalise to a single `crate::set::SetVector`.
/// C++ `using SetVector = std::vector<Set*>;`
pub type SetVector = Vec<SetId>;

// [spec:cg3:def:tag.cg3.c-ops]
/// C++ `enum C_OPS : uint8_t` — the numeric-comparison operators.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum COps {
    OpNop,
    OpEquals,
    OpLessthan,
    OpGreaterthan,
    OpLessequals,
    OpGreaterequals,
    OpNotequals,
    NumOps,
}

impl Default for COps {
    /// Mirrors the C++ member initialiser `C_OPS comparison_op = OP_NOP;`.
    fn default() -> Self {
        COps::OpNop
    }
}

// C++ anonymous `enum : uint32_t` of `Tag::type` bit flags. No spec:def id; the
// bits are reproduced verbatim as `u32` constants.
bitflags::bitflags! {
    /// C++ `T_*` tag-type bits over `uint32_t` (wave 4: a typed `bitflags`
    /// set instead of a bare `u32`).
    #[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
    pub struct TagType: u32 {
        const ANY = 1 << 0;
        const NUMERICAL = 1 << 1;
        const MAPPING = 1 << 2;
        const VARIABLE = 1 << 3;
        const META = 1 << 4;
        const WORDFORM = 1 << 5;
        const BASEFORM = 1 << 6;
        const TEXTUAL = 1 << 7;
        const DEPENDENCY = 1 << 8;
        const SAME_BASIC = 1 << 9;
        const FAILFAST = 1 << 10;
        const CASE_INSENSITIVE = 1 << 11;
        const REGEXP = 1 << 12;
        const PAR_LEFT = 1 << 13;
        const PAR_RIGHT = 1 << 14;
        const REGEXP_ANY = 1 << 15;
        const VARSTRING = 1 << 16;
        const TARGET = 1 << 17;
        const MARK = 1 << 18;
        const ATTACHTO = 1 << 19;
        const SPECIAL = 1 << 20;
        const USED = 1 << 21;
        const LOCAL_VARIABLE = 1 << 22;
        const SET = 1 << 23;
        const VSTR = 1 << 24;
        const ENCL = 1 << 25;
        const RELATION = 1 << 26;
        const CONTEXT = 1 << 27;
        const NUMERIC_MATH = 1 << 28;
        const PRESERVE_ESC = 1 << 29;
        const REGEXP_LINE = 1 << 31;
    }
}

// The C++ constant names, kept so call sites read like the source.
pub const T_ANY: TagType = TagType::ANY;
pub const T_NUMERICAL: TagType = TagType::NUMERICAL;
pub const T_MAPPING: TagType = TagType::MAPPING;
pub const T_VARIABLE: TagType = TagType::VARIABLE;
pub const T_META: TagType = TagType::META;
pub const T_WORDFORM: TagType = TagType::WORDFORM;
pub const T_BASEFORM: TagType = TagType::BASEFORM;
pub const T_TEXTUAL: TagType = TagType::TEXTUAL;
pub const T_DEPENDENCY: TagType = TagType::DEPENDENCY;
pub const T_SAME_BASIC: TagType = TagType::SAME_BASIC;
pub const T_FAILFAST: TagType = TagType::FAILFAST;
pub const T_CASE_INSENSITIVE: TagType = TagType::CASE_INSENSITIVE;
pub const T_REGEXP: TagType = TagType::REGEXP;
pub const T_PAR_LEFT: TagType = TagType::PAR_LEFT;
pub const T_PAR_RIGHT: TagType = TagType::PAR_RIGHT;
pub const T_REGEXP_ANY: TagType = TagType::REGEXP_ANY;
pub const T_VARSTRING: TagType = TagType::VARSTRING;
pub const T_TARGET: TagType = TagType::TARGET;
pub const T_MARK: TagType = TagType::MARK;
pub const T_ATTACHTO: TagType = TagType::ATTACHTO;
pub const T_SPECIAL: TagType = TagType::SPECIAL;
pub const T_USED: TagType = TagType::USED;
pub const T_LOCAL_VARIABLE: TagType = TagType::LOCAL_VARIABLE;
pub const T_SET: TagType = TagType::SET;
pub const T_VSTR: TagType = TagType::VSTR;
pub const T_ENCL: TagType = TagType::ENCL;
pub const T_RELATION: TagType = TagType::RELATION;
pub const T_CONTEXT: TagType = TagType::CONTEXT;
pub const T_NUMERIC_MATH: TagType = TagType::NUMERIC_MATH;
pub const T_PRESERVE_ESC: TagType = TagType::PRESERVE_ESC;
pub const T_REGEXP_LINE: TagType = TagType::REGEXP_LINE;

pub const MASK_TAG_SPECIAL: TagType = T_ANY
    .union(T_TARGET)
    .union(T_MARK)
    .union(T_ATTACHTO)
    .union(T_PAR_LEFT)
    .union(T_PAR_RIGHT)
    .union(T_NUMERICAL)
    .union(T_VARIABLE)
    .union(T_LOCAL_VARIABLE)
    .union(T_META)
    .union(T_FAILFAST)
    .union(T_CASE_INSENSITIVE)
    .union(T_REGEXP)
    .union(T_REGEXP_ANY)
    .union(T_VARSTRING)
    .union(T_SET)
    .union(T_ENCL)
    .union(T_SAME_BASIC)
    .union(T_CONTEXT);

// [spec:cg3:def:tag.cg3.tag]
/// C++ `class Tag`. A single grammar tag: its type-flag mask, cached hashes,
/// text, numeric-comparison payload, varstring pieces, and optional compiled
/// regex.
///
/// NOTE(lead): the C++ `static std::ostream* dump_hashes_out;` (a shared debug
/// sink used by `rehash`) is a class static, not a per-instance field, and is
/// not reproduced here; it is a method-pass / global-I/O concern.
#[derive(Default, Debug)]
pub struct Tag {
    /// `C_OPS comparison_op = OP_NOP;`
    pub comparison_op: COps,
    /// `double comparison_val = 0;`
    pub comparison_val: f64,
    /// `uint32_t type = 0;` (`type` is a Rust keyword → raw identifier).
    pub r#type: TagType,
    /// `uint32_t comparison_hash = 0;`
    pub comparison_hash: u32,
    /// `uint32_t dep_self = 0;`
    pub dep_self: u32,
    /// C++ anonymous `union { uint32_t dep_parent = 0; uint32_t variable_hash;
    /// uint32_t context_ref_pos; uint32_t comparison_offset; };` — wave 4: a
    /// tagged enum carrying the role the tag actually plays (the C++ union was
    /// a naming alias over one `uint32_t`). Role accessors
    /// ([`dep_parent`](Tag::dep_parent) & co.) treat `Unset` as the C++ zero
    /// initialiser and PANIC on a cross-role read (which would have been a
    /// silent bit-reinterpretation in C++; the test corpus confirms no
    /// cross-role read occurs).
    pub extra: TagUnion,
    /// `uint32_t hash = 0;`
    pub hash: TagHash,
    /// `uint32_t plain_hash = 0;`
    pub plain_hash: TagHash,
    /// `uint32_t number = 0;`
    pub number: u32,
    /// `uint32_t seed = 0;`
    pub seed: u32,
    /// The tag text.
    pub tag: Box<str>,
    /// The tag text as written, when it differs from `tag`.
    pub tag_raw: Box<str>,
    /// `std::unique_ptr<SetVector> vs_sets;` — nullable, lazily allocated.
    ///
    /// Boxed, which is both the faithful shape (the C++ is a `unique_ptr`, one
    /// pointer) and the cheap one: this is `None` on every tag that is not a
    /// varstring, and inline it cost all of them 24 bytes for the few that are.
    pub vs_sets: Option<Box<SetVector>>,
    /// `std::unique_ptr` to a string vector — nullable, lazily allocated.
    /// Boxed for the same reason as [`vs_sets`](Self::vs_sets).
    pub vs_names: Option<Box<Vec<String>>>,
    /// C++ `mutable regexp = nullptr`, a nullable owning handle to the
    /// compiled pattern; here an owned [`TagRegex`](crate::tag_regex::TagRegex).
    /// The engine is `fancy_regex`, not the `regex` crate; see
    /// `crate::tag_regex` for why.
    /// The pattern is compiled by the grammar/binary parser layer (C++
    /// `parseTag` / `BinaryGrammar_read`), NOT by `parseTagRaw`; here the field
    /// is only *consumed* (the `grammar.regex_tags` scan in `parse_tag_raw`
    /// matches each compiled regex against the tag text via unanchored
    /// `is_match`, reproducing the C++ unanchored find). The copy ctor
    /// (`impl Clone`) shares the compiled regex rather than copying it; see
    /// [`TagRegex`](crate::tag_regex::TagRegex) for why that matches the C++.
    pub regexp: Option<crate::tag_regex::TagRegex>,
}

/// A `Tag` is the arena element the hot paths walk, so its size is a property
/// worth defending rather than rediscovering.
///
/// It was 248 bytes: 104 of them a compiled regex that nearly no tag has, and
/// another 48 the two varstring vectors that are `None` on everything but a
/// varstring. At that size one tag spanned roughly four cache lines, and the
/// flag scans that walk `0..capacity` paid all four per tag to read the
/// four-byte `type`. Boxing all three brought it to 120.
///
/// The next 16 came from `tag` and `tag_raw`: tag text is interned once and
/// never edited afterwards, so the capacity word a `String` carries was dead
/// weight on every tag in the arena. Both are `Box<str>` now, which is 104.
/// This fails the build rather than a test, because the way it regresses is
/// someone adding an innocuous field and never looking at the number.
///
/// Raise it only deliberately. What is left is mostly load-bearing: two
/// `Box<str>`s at 16 each, and ~40 bytes of scalars that every tag genuinely
/// uses.
const _: () = assert!(
    size_of::<Tag>() <= 104,
    "Tag has grown; see the note above before raising this"
);

// [spec:cg3:def:tag.cg3.compare-tag]
/// C++ `struct compare_Tag` — strict-weak ordering functor over `Tag*` by
/// `hash`. The `operator()` body is a later (method) pass.
#[derive(Default, Clone, Copy, Debug)]
pub struct CompareTag;

// [spec:cg3:def:tag.cg3.equal-tag]
/// C++ `struct equal_Tag` — equality functor over `Tag*` by `hash`. The
/// `operator()` body is a later (method) pass.
#[derive(Default, Clone, Copy, Debug)]
pub struct EqualTag;

// [spec:cg3:def:tag.cg3.compare-tag-vector]
/// C++ `struct compare_TagVector` — lexicographic strict-weak ordering over
/// `TagVector`s by element `hash`. The `operator()` body is a later (method)
/// pass.
#[derive(Default, Clone, Copy, Debug)]
pub struct CompareTagVector;

/// C++ `using TagVector = std::vector<Tag*>;`
pub type TagVector = Vec<TagId>;

/// C++ `using TagList = TagVector;`
pub type TagList = TagVector;

// C++ `using Taguint32HashMap = flat_unordered_map<uint32_t, Tag*>;`.
/// C++ `flat_unordered_map<uint32_t, Tag*>` keyed by tag hash.
pub type Taguint32HashMap = FlatUnorderedMap<u32, TagId>;

// C++ `using TagSortedVector = sorted_vector<Tag*, compare_Tag>;`.
// NOTE(lead): `compare_Tag` orders by `Tag::hash`, which a bare `TagId` cannot
// resolve without the tag arena. The `Comparator<TagId> for compare_Tag` impl
// (the `operator()`) is deferred; when it lands it will need arena access, so
// either this container carries the hash alongside the id or sorting is done
// with an arena-aware comparator externally.
/// C++ `sorted_vector<Tag*, compare_Tag>`.
pub type TagSortedVector = SortedVector<TagId, CompareTag>;

// C++ `using TagVectorSet = std::set<TagVector, compare_TagVector>;`.
// NOTE(lead): literal `std::set` → `BTreeSet`. `BTreeSet` orders by `Ord`,
// whereas C++ orders by `compare_TagVector` (element `hash`es, arena-aware).
// The comparator wiring must be reconciled in a later pass (e.g. an
// arena-aware ordered wrapper), as `Vec<TagId>`'s derived `Ord` differs from
// hash order.
/// C++ `std::set<TagVector, compare_TagVector>`.
pub type TagVectorSet = std::collections::BTreeSet<TagVector>;

// ===========================================================================
// Method bodies (Wave 2 method pass). Ported literally from `src/Tag.cpp` /
// `src/Tag.hpp`; each fn carries its `[spec:cg3:def]` + `[spec:cg3:sem]` ids.
// ===========================================================================

/// The role-tagged replacement for the C++ anonymous union in [`Tag`]
/// (`dep_parent` / `variable_hash` / `context_ref_pos` / `comparison_offset`).
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub enum TagUnion {
    /// Zero-initialised: no role has written the field yet (C++ `= 0`).
    #[default]
    Unset,
    /// `dep_parent` — the parent of a `#self→parent` dependency tag, or the
    /// target of an `R:name:target` relation tag (`u32::MAX` while parsing).
    DepParent(u32),
    /// `variable_hash` — the value-tag hash of a `VAR=value` variable tag
    /// (`0` = bare variable test).
    VariableHash(u32),
    /// `context_ref_pos` — the position `n` of a `_C{n}_` context reference.
    ContextRefPos(u32),
    /// `comparison_offset` — offset of the math expression inside a
    /// `T_NUMERIC_MATH` tag's text (`0` = none/eval failed).
    ComparisonOffset(u32),
}

impl TagUnion {
    /// The raw `uint32_t` the C++ union would expose, regardless of role —
    /// ONLY for serialization (`BinaryGrammar` writes the raw field).
    pub fn raw(self) -> u32 {
        match self {
            TagUnion::Unset => 0,
            TagUnion::DepParent(v)
            | TagUnion::VariableHash(v)
            | TagUnion::ContextRefPos(v)
            | TagUnion::ComparisonOffset(v) => v,
        }
    }
}

impl Tag {
    /// Role accessor: `dep_parent` (0 when unset; panics on a cross-role read).
    pub fn dep_parent(&self) -> u32 {
        match self.extra {
            TagUnion::Unset => 0,
            TagUnion::DepParent(v) => v,
            #[expect(
                clippy::panic,
                reason = "dep_parent is read only of a T_DEPENDENCY or T_RELATION tag; parse_tag_raw gives those types with this role or none, and the .cg3b reader refuses such a tag storing another (role_problem)"
            )]
            other => panic!("Tag union read as dep_parent but holds {other:?}"),
        }
    }
    pub fn set_dep_parent(&mut self, v: u32) {
        self.extra = TagUnion::DepParent(v);
    }
    /// Role setter: `variable_hash` (0 = bare variable test). A variable's
    /// value is read by matching `extra`, since a numeric-math variable tag
    /// holds its math offset in the same slot.
    pub fn set_variable_hash(&mut self, v: u32) {
        self.extra = TagUnion::VariableHash(v);
    }
    /// Role accessor: `context_ref_pos` (0 when unset).
    pub fn context_ref_pos(&self) -> u32 {
        match self.extra {
            TagUnion::Unset => 0,
            TagUnion::ContextRefPos(v) => v,
            #[expect(
                clippy::panic,
                reason = "context_ref_pos is read only of a T_CONTEXT tag; parse_tag sets it last on the `_C1_`..`_C9_` tags it gives that type, and the .cg3b reader refuses a T_CONTEXT tag without one (role_problem)"
            )]
            other => panic!("Tag union read as context_ref_pos but holds {other:?}"),
        }
    }
    pub fn set_context_ref_pos(&mut self, v: u32) {
        self.extra = TagUnion::ContextRefPos(v);
    }
    /// Role accessor: `comparison_offset` (0 when unset/eval failed).
    pub fn comparison_offset(&self) -> u32 {
        match self.extra {
            TagUnion::Unset => 0,
            TagUnion::ComparisonOffset(v) => v,
            #[expect(
                clippy::panic,
                reason = "comparison_offset is read only of a T_NUMERIC_MATH tag or right after parse_numeric sets it; parse_numeric gives that type with this role, and the .cg3b reader stores a numeric-math tag's variable field in this role (set_variable_member) and refuses one storing a context position (role_problem)"
            )]
            other => panic!("Tag union read as comparison_offset but holds {other:?}"),
        }
    }
    pub fn set_comparison_offset(&mut self, v: u32) {
        self.extra = TagUnion::ComparisonOffset(v);
    }

    // [spec:cg3:req:robustness.accepted-grammars-run]
    /// Store the member a `.cg3b` writes as `variable_hash` in the role it
    /// actually holds: parsing a numeric-math variable tag (`VAR:<x=5+1>`)
    /// overwrote its value hash with the math offset, and the writer stores
    /// the member as it found it.
    pub fn set_variable_member(&mut self, v: u32) {
        if self.r#type.intersects(T_NUMERIC_MATH) {
            self.set_comparison_offset(v);
        } else {
            self.set_variable_hash(v);
        }
    }
}

impl Tag {
    // [spec:cg3:def:tag.cg3.tag.rehash-fn]
    // [spec:cg3:sem:tag.cg3.tag.rehash-fn]
    /// Recomputes and caches `hash`/`plain_hash` from `type`, `tag`, `seed`.
    ///
    /// HASHING PARITY: the C++ passes the markers (`"^"`, `"META:"`, `"i"`,
    /// ...) as narrow literals, which pick its `const char*` `hash_value`, so
    /// they fold in byte-wise through `hash_value_bytes`. The tag text is a
    /// `UString`, hashed over UTF-16 code units by `hash_value_str`. A `.cg3b`
    /// stores both hashes and the loader checks them against these, so a
    /// marker hashed the other way refuses every flagged tag vislcg3 wrote.
    /// The static `dump_hashes_out` debug stream is not reproduced.
    pub fn rehash(&mut self) -> TagHash {
        let mut hash: u32 = 0;

        if self.r#type.intersects(T_FAILFAST) {
            hash = hash_value_bytes(b"^", hash);
        }

        if self.r#type.intersects(T_META) {
            hash = hash_value_bytes(b"META:", hash);
        }
        if self.r#type.intersects(T_VARIABLE) {
            hash = hash_value_bytes(b"VAR:", hash);
        }
        if self.r#type.intersects(T_LOCAL_VARIABLE) {
            hash = hash_value_bytes(b"LVAR:", hash);
        }
        if self.r#type.intersects(T_SET) {
            hash = hash_value_bytes(b"SET:", hash);
        }

        let plain_hash = hash_value_str(&self.tag, 0);
        if hash != 0 {
            hash = hash_value(plain_hash, hash);
        } else {
            hash = plain_hash;
        }

        if self.r#type.intersects(T_CASE_INSENSITIVE) {
            hash = hash_value_bytes(b"i", hash);
        }
        if self.r#type.intersects(T_REGEXP) {
            hash = hash_value_bytes(b"r", hash);
        }
        if self.r#type.intersects(T_VARSTRING) {
            hash = hash_value_bytes(b"v", hash);
        }

        hash = hash.wrapping_add(self.seed);

        self.plain_hash = TagHash(plain_hash);
        self.hash = TagHash(hash);

        self.r#type &= !T_SPECIAL;
        if self.r#type.intersects(MASK_TAG_SPECIAL) {
            self.r#type |= T_SPECIAL;
        }

        // `dump_hashes_out` (class-static debug stream) is not ported.

        self.hash
    }

    // [spec:cg3:def:tag.cg3.tag.mark-used-fn]
    // [spec:cg3:sem:tag.cg3.tag.mark-used-fn]
    pub fn mark_used(&mut self) {
        self.r#type |= T_USED;
    }

    // [spec:cg3:def:tag.cg3.tag.allocate-vs-sets-fn]
    // [spec:cg3:sem:tag.cg3.tag.allocate-vs-sets-fn]
    pub fn allocate_vs_sets(&mut self) {
        if self.vs_sets.is_none() {
            self.vs_sets = Some(Box::new(SetVector::new()));
        }
    }

    // [spec:cg3:def:tag.cg3.tag.allocate-vs-names-fn]
    // [spec:cg3:sem:tag.cg3.tag.allocate-vs-names-fn]
    pub fn allocate_vs_names(&mut self) {
        if self.vs_names.is_none() {
            self.vs_names = Some(Box::new(Vec::new()));
        }
    }

    // [spec:cg3:def:tag.cg3.tag.parse-numeric-fn+1]
    // [spec:cg3:sem:tag.cg3.tag.parse-numeric-fn+1]
    /// Ported over `char`s (the analog of the C++ UTF-16 buffers): `tag.size()`
    /// == the tag's `char` count and the 256-slot stack buffers become bounds
    /// checks. The C++ scanf pattern `%*[<]%[^<>=:!]%[<>=:!]`, its leading-span
    /// count, the `MAX`/`MIN` keywords, `%lf`, and the `find_first_of` sets are
    /// reproduced inline.
    ///
    /// DIVERGENCE: an expression the C++ would evaluate with undefined
    /// behaviour — one naming a variable outside `A`-`Z` — is returned as the
    /// error rather than making the tag non-numeric, so the grammar that wrote
    /// it can be refused. Every other expression that will not evaluate still
    /// leaves the tag non-numeric, as in the C++. Only `trusted` tags evaluate
    /// an expression at all, so an untrusted parse never fails.
    pub fn parse_numeric(&mut self, trusted: bool) -> Result<(), MathError> {
        let chars: Vec<char> = self.tag.chars().collect();
        let size = chars.len();
        if size >= 256 {
            return Ok(());
        }

        // C++ scanf(tag, "%*[<]%[^<>=:!]%[<>=:!]", &tkey, &top) == 2 && top[0]
        let opset = ['<', '>', '=', ':', '!'];
        let mut i = 0usize;
        // %*[<] : discard a run of '<' (scanset needs >= 1 char, else count 0).
        let mut n_lt = 0usize;
        while i < size && chars[i] == '<' {
            i += 1;
            n_lt += 1;
        }
        if n_lt == 0 {
            return Ok(());
        }
        // %[^<>=:!] : tkey (>= 1 char, else the '== 2' check fails).
        let key_start = i;
        while i < size && !opset.contains(&chars[i]) {
            i += 1;
        }
        let tkey: Vec<char> = chars[key_start..i].to_vec();
        if tkey.is_empty() {
            return Ok(());
        }
        // %[<>=:!] : top (>= 1 char, else count 1 -> '!= 2' -> return).
        let op_start = i;
        while i < size && opset.contains(&chars[i]) {
            i += 1;
        }
        let top: Vec<char> = chars[op_start..i].to_vec();
        if top.is_empty() {
            // count == 1 (top not matched) OR top[0] == 0.
            return Ok(());
        }

        let tkz = tkey.len();
        let toz = top.len();
        if tkz + toz + 1 >= size {
            return Ok(());
        }

        // txval = copy(tag[tkz+toz+1 .. size-1]); the C++ NUL-terminates just
        // past it, so an index at/after txval.len() reads as '\0' here.
        let txval: Vec<char> = chars[(tkz + toz + 1)..(size - 1)].to_vec();
        let tget = |k: usize| -> char { if k < txval.len() { txval[k] } else { '\0' } };
        if txval.is_empty() {
            return Ok(());
        }

        let mut tval: f64 = 0.0;
        // r = length of txval's leading run of "-.0123456789"
        let numset = ['-', '.', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9'];
        let mut r = 0usize;
        while r < txval.len() && numset.contains(&txval[r]) {
            r += 1;
        }

        let txval_str: String = txval.iter().collect();
        // find_first_of sets: math delimiters present, "structural" chars absent.
        let math_set = "-+*/^%()=";
        let neg_set = "\"\\<>[]{}!?&$\u{A4}#\u{A3}@~`\u{B4}';:,|_";
        if trusted
            && tget(r) != '\0'
            && txval_str.chars().any(|c| math_set.contains(c))
            && !txval_str.chars().any(|c| neg_set.contains(c))
        {
            self.set_comparison_offset((tkey.len() + top.len() + 1) as u32);
            let comparison_offset = self.comparison_offset() as usize;
            // exp = view(tag).remove_prefix(comparison_offset).remove_suffix(1)
            let exp_str: String = chars[comparison_offset..(size - 1)].iter().collect();
            let mut mp = MathParser::new(NUMERIC_MIN, NUMERIC_MAX);
            if let Err(e) = authoring_error(mp.eval(&exp_str))? {
                // Not fatal — the tag simply is not a numeric-math tag. Worth
                // saying which expression and where, now that the error knows.
                tracing::debug!("Not a numeric comparison: {e}");
                self.set_comparison_offset(0);
                return Ok(());
            }
            self.r#type |= T_NUMERIC_MATH;
        } else if tget(0) == 'M' && tget(1) == 'A' && tget(2) == 'X' && tget(3) == '\0' {
            tval = NUMERIC_MAX;
        } else if tget(0) == 'M' && tget(1) == 'I' && tget(2) == 'N' && tget(3) == '\0' {
            tval = NUMERIC_MIN;
        } else if tget(r) != '\0' || !scan_double(&txval, &mut tval) {
            return Ok(());
        }

        tval = tval.clamp(NUMERIC_MIN, NUMERIC_MAX);

        let top0 = top[0];
        let top1 = top.get(1).copied().unwrap_or('\0');
        if top0 == '<' {
            self.comparison_op = COps::OpLessthan;
        } else if top0 == '>' {
            self.comparison_op = COps::OpGreaterthan;
        } else if top0 == '=' || top0 == ':' {
            self.comparison_op = COps::OpEquals;
        } else if top0 == '!' {
            self.comparison_op = COps::OpNotequals;
        }
        if top1 != '\0' {
            if top1 == '=' || top1 == ':' {
                if self.comparison_op == COps::OpGreaterthan {
                    self.comparison_op = COps::OpGreaterequals;
                } else if self.comparison_op == COps::OpLessthan {
                    self.comparison_op = COps::OpLessequals;
                } else if self.comparison_op == COps::OpNotequals {
                    self.comparison_op = COps::OpNotequals;
                }
            } else if top1 == '>' {
                if self.comparison_op == COps::OpEquals {
                    self.comparison_op = COps::OpGreaterequals;
                } else if self.comparison_op == COps::OpLessthan {
                    self.comparison_op = COps::OpNotequals;
                }
            } else if top1 == '<' {
                if self.comparison_op == COps::OpEquals {
                    self.comparison_op = COps::OpLessequals;
                } else if self.comparison_op == COps::OpGreaterthan {
                    self.comparison_op = COps::OpNotequals;
                }
            }
        }
        self.comparison_val = tval;
        let tkey_str: String = tkey.iter().collect();
        self.comparison_hash = hash_value_str(&tkey_str, 0);
        self.r#type |= T_NUMERICAL;
        Ok(())
    }

    // [spec:cg3:def:tag.cg3.tag.to-u-string-fn]
    // [spec:cg3:sem:tag.cg3.tag.to-u-string-fn]
    pub fn to_text(&self, escape: bool) -> String {
        if !self.tag_raw.is_empty() {
            return self.tag_raw.to_string();
        }

        let mut str = String::new();
        str.reserve(self.tag.len());

        if self.r#type.intersects(T_FAILFAST) {
            str.push('^');
        }
        if self.r#type.intersects(T_META) {
            str.push_str("META:");
        }
        if self.r#type.intersects(T_VARIABLE) {
            str.push_str("VAR:");
        }
        if self.r#type.intersects(T_LOCAL_VARIABLE) {
            str.push_str("LVAR:");
        }
        if self.r#type.intersects(T_SET) {
            str.push_str("SET:");
        }
        if self.r#type.intersects(T_VSTR) {
            str.push_str("VSTR:");
        }

        if self.r#type.intersects(T_CASE_INSENSITIVE | T_REGEXP) && !is_textual(&*self.tag) {
            str.push('/');
        }

        // C++ `tag[0]` on an empty string yields the '\0' terminator.
        let first = self.tag.chars().next().unwrap_or('\0');
        if escape && first != '"' {
            for c in self.tag.chars() {
                if c == '\\' || c == '(' || c == ')' || c == ';' || c == '#' || c == ' ' {
                    str.push('\\');
                }
                str.push(c);
            }
        } else {
            str.push_str(&self.tag);
        }

        if self.r#type.intersects(T_CASE_INSENSITIVE | T_REGEXP) && !is_textual(&*self.tag) {
            str.push('/');
        }
        if self.r#type.intersects(T_REGEXP_LINE) {
            str.push('l');
        } else if self.r#type.intersects(T_REGEXP | T_REGEXP_ANY) {
            str.push('r');
        }
        if self.r#type.intersects(T_CASE_INSENSITIVE) {
            str.push('i');
        }
        if (self.r#type.intersects(T_VARSTRING)) && (!self.r#type.intersects(T_VSTR)) {
            str.push('v');
        }
        str
    }
}

// [spec:cg3:def:tag.cg3.tag.tag-fn]
// [spec:cg3:sem:tag.cg3.tag.tag-fn]
/// Copy constructor `Tag(const Tag& o)`. In the port every C++ `Tag` copy goes
/// through this ctor, so it is the faithful mapping of `Clone`. QUIRKS
/// reproduced verbatim: `tag_raw` is NOT copied (left default-empty) and
/// `regexp` is cloned (the C++ ignores the clone's error status) rather than
/// left null in the init list.
impl Clone for Tag {
    fn clone(&self) -> Self {
        let o = self;
        let mut t = Tag {
            comparison_op: o.comparison_op,
            comparison_val: o.comparison_val,
            r#type: o.r#type,
            comparison_hash: o.comparison_hash,
            dep_self: o.dep_self,
            extra: o.extra,
            hash: o.hash,
            plain_hash: o.plain_hash,
            number: o.number,
            seed: o.seed,
            tag: o.tag.clone(),
            // QUIRK: `tag_raw` is NOT copied by the C++ ctor.
            tag_raw: Box::default(),
            // allocateVSNames / allocateVSSets, then a copy of the source's.
            vs_sets: o.vs_sets.clone(),
            vs_names: o.vs_names.clone(),
            regexp: None,
        };

        if let Some(re) = &o.regexp {
            t.regexp = Some(re.clone());
        }
        t
    }
}

// [spec:cg3:def:tag.cg3.tag.parse-tag-raw-fn+1]
// [spec:cg3:sem:tag.cg3.tag.parse-tag-raw-fn+1]
/// Free fn (interning/allocation touches `Grammar`): C++ `Tag::parseTagRaw`.
/// `this` is a standalone tag (not yet in the grammar arena) — its C++ call
/// sites are `new Tag()` in `allocateTag` and a fresh tag in
/// `GrammarApplicator`, so there is no aliasing with the grammar arena.
///
/// The `grammar->regex_tags` scan (an unanchored find per regex) becomes an
/// unanchored `Regex::is_match` against the tag text using each regex-tag's
/// compiled `regexp` (anchoring is baked into the pattern at compile time in the
/// parser layer). `grammar->icase_tags` uses `eq_ignore_case` (the C++ full
/// Unicode case-folding compare, approximated with lowercase folding).
///
/// DIVERGENCE: a dependency or relation number that the hash tables reserve
/// is refused with [`ReservedNumber`] instead of being stored.
pub fn parse_tag_raw<G: TagSpace>(
    this: &mut Tag,
    to: &str,
    grammar: &mut G,
) -> Result<(), ReservedNumber> {
    this.r#type = TagType::empty();
    let to_chars: Vec<char> = to.chars().collect();
    let length = to_chars.len();
    debug_assert!(
        length != 0,
        "parseTagRaw() will not work with empty strings."
    );

    // NUL-terminator-aware indexed access: index >= length reads as '\0'
    // (matching C++ `std::string::operator[]` at `size()` and the short-circuits
    // that guard reads past it).
    let cat = |k: usize| -> char { if k < length { to_chars[k] } else { '\0' } };

    if length != 0
        && (to_chars[0] == '"' || to_chars[0] == '<')
        && ((to_chars[0] == '"' && cat(length - 1) == '"')
            || (to_chars[0] == '<' && cat(length - 1) == '>'))
    {
        this.r#type |= T_TEXTUAL;
        if to_chars[0] == '"' && cat(length - 1) == '"' {
            if cat(1) == '<' && cat(length - 2) == '>' && length > 4 {
                this.r#type |= T_WORDFORM;
            } else {
                this.r#type |= T_BASEFORM;
            }
        }
    }

    // tag.assign(to, length)
    this.tag = to.into();

    // grammar->regex_tags scan: the C++ unanchored find is an unanchored
    // is_match against the tag text. Collect ids first to end the borrows.
    let regex_ids: Vec<TagId> = grammar.regex_tags().iter().copied().collect();
    for tid in regex_ids {
        if let Some(re) = &grammar.tag(tid).regexp
            && re.is_match(&this.tag)
        {
            this.r#type |= T_TEXTUAL;
        }
    }
    // grammar->icase_tags scan.
    let icase_ids: Vec<TagId> = grammar.icase_tags().iter().copied().collect();
    for tid in icase_ids {
        if eq_ignore_case(&this.tag, &grammar.tag(tid).tag) {
            this.r#type |= T_TEXTUAL;
        }
    }

    if cat(0) == '<' && cat(length - 1) == '>' {
        // Untrusted: no expression is evaluated, so there is nothing to refuse.
        let _ = this.parse_numeric(false);
    }
    if cat(0) == '#' {
        parse_dependency(this, &to_chars)?;
    }
    if cat(0) == 'I' && cat(1) == 'D' && cat(2) == ':' && cat(3).is_numeric() {
        parse_relation_id(this, &to_chars)?;
    }
    if cat(0) == 'R' && cat(1) == ':' {
        parse_relation_target(this, &to_chars, grammar)?;
    }

    this.r#type &= !T_SPECIAL;
    if this.r#type.intersects(T_NUMERICAL) {
        this.r#type |= T_SPECIAL;
    }
    Ok(())
}

// [spec:cg3:req:robustness.reserved-keys]
/// `parseTagRaw`'s `#x->y` branch: C++ `scanf("#%i->%i", &dep_self,
/// &dep_parent) == 2 && dep_self != 0`, then the same for the `→` arrow. A
/// dependency tag's numbers key the window's dependency map, so a reserved
/// one is refused; a parent of `-1` is `DEP_NO_PARENT` and stays.
fn parse_dependency(this: &mut Tag, to_chars: &[char]) -> Result<(), ReservedNumber> {
    for arrow in [&['-', '>'][..], &['\u{2192}'][..]] {
        let (n, v1, v2) = scan_hash_i_arrow_i(to_chars, arrow);
        if let Some(v) = v1 {
            this.dep_self = v;
        }
        if let Some(v) = v2 {
            this.set_dep_parent(v);
        }
        if n == 2 && this.dep_self != 0 {
            this.r#type |= T_DEPENDENCY;
        }
    }
    if this.r#type.intersects(T_DEPENDENCY) {
        ReservedNumber::check(&this.tag, NumberRole::DependencySelf, this.dep_self)?;
        ReservedNumber::check(&this.tag, NumberRole::DependencyParent, this.dep_parent())?;
    }
    Ok(())
}

// [spec:cg3:req:robustness.reserved-keys]
/// `parseTagRaw`'s `ID:n` branch: C++ `scanf("ID:%i", &dep_self) == 1 &&
/// dep_self != 0`. The id keys the window's relation map, so a reserved one
/// is refused.
fn parse_relation_id(this: &mut Tag, to_chars: &[char]) -> Result<(), ReservedNumber> {
    if let Some(v) = scan_id(to_chars) {
        this.dep_self = v;
        if this.dep_self != 0 {
            ReservedNumber::check(&this.tag, NumberRole::RelationId, v)?;
            this.r#type |= T_RELATION;
        }
    }
    Ok(())
}

// [spec:cg3:req:robustness.reserved-keys]
/// `parseTagRaw`'s `R:name:n` branch: `dep_parent = UINT32_MAX; scanf(
/// "R:%[^:]:%i", &relname, &dep_parent)`, a relation when both convert and
/// `n` is not `UINT32_MAX`. `n` is looked up in the window's relation map, so
/// a reserved one is refused before the name is interned.
fn parse_relation_target<G: TagSpace>(
    this: &mut Tag,
    to_chars: &[char],
    grammar: &mut G,
) -> Result<(), ReservedNumber> {
    this.set_dep_parent(u32::MAX);
    let (n, relname, dp) = scan_relation(to_chars);
    if let Some(v) = dp {
        this.set_dep_parent(v);
    }
    if n == 2 && this.dep_parent() != u32::MAX {
        ReservedNumber::check(&this.tag, NumberRole::RelationTarget, this.dep_parent())?;
        this.r#type |= T_RELATION;
        // C++ `grammar->allocateTag(relname)`. `%[^:]` matched at least
        // one char, so only its leading-`(` quit could fire.
        // DIVERGENCE: that quit is not reproduced; `(` names intern.
        let relname: String = relname.iter().collect();
        let reltag = grammar.intern_text(&relname)?;
        this.comparison_hash = grammar.tag(reltag).hash.get();
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Comparators. COMPARATOR-SIGNATURE CONVENTION: `compare_Tag`/`equal_Tag`/
// `compare_TagVector` order by `Tag::hash`, but the containers hold `TagId`s
// which cannot resolve a hash without the tag arena. Per the task's arena
// model, they are ported as FREE FNS taking `grammar: &Grammar` + the ids (the
// C++ dereferenced the `Tag*`; here the arena provides the same value). The
// marker structs above are kept for the `TagSortedVector`/`TagVectorSet` type
// aliases; a later pass wires an arena-aware ordered container.
// ---------------------------------------------------------------------------

// [spec:cg3:def:tag.cg3.compare-tag.operator-fn]
// [spec:cg3:sem:tag.cg3.compare-tag.operator-fn]
pub fn compare_tag<P: Phase>(grammar: &GrammarCore<P>, a: TagId, b: TagId) -> bool {
    grammar.single_tags_list[a.0].hash < grammar.single_tags_list[b.0].hash
}

// [spec:cg3:def:tag.cg3.equal-tag.operator-fn]
// [spec:cg3:sem:tag.cg3.equal-tag.operator-fn]
pub fn equal_tag<P: Phase>(grammar: &GrammarCore<P>, a: TagId, b: TagId) -> bool {
    grammar.single_tags_list[a.0].hash == grammar.single_tags_list[b.0].hash
}

// [spec:cg3:def:tag.cg3.compare-tag-vector.operator-fn]
// [spec:cg3:sem:tag.cg3.compare-tag-vector.operator-fn]
pub fn compare_tag_vector<P: Phase>(
    grammar: &GrammarCore<P>,
    a: &TagVector,
    b: &TagVector,
) -> bool {
    let mut i = 0usize;
    while i < a.len() && i < b.len() {
        let ha = grammar.single_tags_list[a[i].0].hash;
        let hb = grammar.single_tags_list[b[i].0].hash;
        if ha != hb {
            return ha < hb;
        }
        i += 1;
    }
    a.len() < b.len()
}

// [spec:cg3:def:tag.cg3.fill-tagvector-fn]
// [spec:cg3:sem:tag.cg3.fill-tagvector-fn]
/// Template helper `fill_tagvector(const T& in, ...)`; the generic input becomes
/// a `&[TagId]` and `tag->type` is resolved via the tag arena. `did`/`special`
/// are only ever set to `true` (accumulating; the caller pre-initializes them).
pub fn fill_tagvector<P: Phase>(
    grammar: &GrammarCore<P>,
    in_: &[TagId],
    tags: &mut TagVector,
    did: &mut bool,
    special: &mut bool,
) {
    for &tag in in_ {
        let ty = grammar.single_tags_list[tag.0].r#type;
        if ty.intersects(T_NUMERICAL) {
            *did = true;
        } else {
            if ty.intersects(T_SPECIAL) {
                *special = true;
            }
            tags.push(tag);
        }
    }
}

// ---------------------------------------------------------------------------
/// Split the failures of a numeric tag's expression into the one that is an
/// authoring mistake (`Err`, the grammar is refused) and the ones that only
/// mean the tag is not numeric (`Ok(Err(..))`, as the C++ `catch (...)` did).
fn authoring_error(evaluated: Result<f64, MathError>) -> Result<Result<f64, MathError>, MathError> {
    match evaluated {
        Err(e) if e.kind == MathErrorKind::VariableOutOfRange => Err(e),
        other => Ok(other),
    }
}

// Local stand-ins for the C++ scanf conversions used above: a scanf engine
// has no std analogue, so each format string gets a hand-written parser rather
// than a shared one. Deliberately un-annotated — they port a library call, not
// `Tag.cpp`.
// ---------------------------------------------------------------------------

/// scanf `"%lf"`: parses a leading `strtod`-style double and writes it to
/// `out`, returning whether a number was read (== the C `1` count).
fn scan_double(chars: &[char], out: &mut f64) -> bool {
    let mut i = 0usize;
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    let start = i;
    if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
        i += 1;
    }
    let mut has_digits = false;
    while i < chars.len() && chars[i].is_ascii_digit() {
        i += 1;
        has_digits = true;
    }
    if i < chars.len() && chars[i] == '.' {
        i += 1;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
            has_digits = true;
        }
    }
    if !has_digits {
        return false;
    }
    if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
        let mut j = i + 1;
        if j < chars.len() && (chars[j] == '+' || chars[j] == '-') {
            j += 1;
        }
        if j < chars.len() && chars[j].is_ascii_digit() {
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            i = j;
        }
    }
    let s: String = chars[start..i].iter().collect();
    match s.parse::<f64>() {
        Ok(v) => {
            *out = v;
            true
        }
        Err(_) => false,
    }
}

/// C `%i` integer conversion (auto-base: `0x`->hex, leading `0`->octal, else
/// decimal) at `pos`. Returns `(value_as_u32, next_pos)`, or `None` when no
/// digit was read. The value is truncated/wrapped into `u32` like the C++
/// `uint32_t*` target.
fn scan_i(chars: &[char], mut pos: usize) -> Option<(u32, usize)> {
    while pos < chars.len() && chars[pos].is_whitespace() {
        pos += 1;
    }
    let mut neg = false;
    if pos < chars.len() && (chars[pos] == '+' || chars[pos] == '-') {
        neg = chars[pos] == '-';
        pos += 1;
    }
    let mut base = 10u32;
    if pos < chars.len() && chars[pos] == '0' {
        if pos + 1 < chars.len() && (chars[pos + 1] == 'x' || chars[pos + 1] == 'X') {
            base = 16;
            pos += 2;
        } else {
            base = 8; // '0' is retained as an octal digit below.
        }
    }
    let mut val: u64 = 0;
    let mut any = false;
    while pos < chars.len() {
        match chars[pos].to_digit(base) {
            Some(d) => {
                val = val.wrapping_mul(base as u64).wrapping_add(d as u64);
                pos += 1;
                any = true;
            }
            None => break,
        }
    }
    if !any {
        return None;
    }
    let mut out = val as u32;
    if neg {
        out = out.wrapping_neg();
    }
    Some((out, pos))
}

/// scanf `"#%i<arrow>%i"`: returns `(count, a?, b?)` where `count` is the
/// number of assigned `%i` conversions (0..=2).
fn scan_hash_i_arrow_i(chars: &[char], arrow: &[char]) -> (u32, Option<u32>, Option<u32>) {
    if chars.first() != Some(&'#') {
        return (0, None, None);
    }
    let (v1, mut pos) = match scan_i(chars, 1) {
        Some(x) => x,
        None => return (0, None, None),
    };
    for &ac in arrow {
        if pos >= chars.len() || chars[pos] != ac {
            return (1, Some(v1), None);
        }
        pos += 1;
    }
    match scan_i(chars, pos) {
        Some((v2, _)) => (2, Some(v1), Some(v2)),
        None => (1, Some(v1), None),
    }
}

/// scanf `"ID:%i"`: `Some(dep_self)` iff exactly one conversion.
fn scan_id(chars: &[char]) -> Option<u32> {
    if chars.len() >= 3 && chars[0] == 'I' && chars[1] == 'D' && chars[2] == ':' {
        scan_i(chars, 3).map(|(v, _)| v)
    } else {
        None
    }
}

/// scanf `"R:%[^:]:%i"`: returns
/// `(count, relname, dep_parent?)`; `count` is the number of assigned
/// conversions (`%[^:]` then `%i`).
fn scan_relation(chars: &[char]) -> (u32, Vec<char>, Option<u32>) {
    if !(chars.len() >= 2 && chars[0] == 'R' && chars[1] == ':') {
        return (0, Vec::new(), None);
    }
    let start = 2usize;
    let mut pos = start;
    while pos < chars.len() && chars[pos] != ':' {
        pos += 1;
    }
    let relname: Vec<char> = chars[start..pos].to_vec();
    if relname.is_empty() {
        return (0, Vec::new(), None);
    }
    // literal ':'
    if pos >= chars.len() || chars[pos] != ':' {
        return (1, relname, None);
    }
    pos += 1;
    match scan_i(chars, pos) {
        Some((v, _)) => (2, relname, Some(v)),
        None => (1, relname, None),
    }
}
