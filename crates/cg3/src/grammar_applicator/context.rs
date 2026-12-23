//! `src/GrammarApplicator_context.cpp` — the rule-application context
//! accessors. `context_stack` is a stack (`Vec`) of
//! [`RuleContext`](super::RuleContext) frames; the "current" context is its
//! `back()` (Rust `last()`). Each frame records, for the rule currently firing,
//! its matched `target`, its explicit `attach_to`, its `mark` cohort, and the
//! per-frame unification state. These six methods read/write the top frame.
//! The four the predicate/test tree consumes (`get_attach_to`, `get_mark`,
//! `set_mark`, `check_unif_tags`) live on the [`Matcher`] sub-view; the two
//! only the action layer uses (`set_attach_to`, `get_apply_to`) stay on
//! [`Engine`], and `Engine` forwarders in mod.rs re-expose `get_attach_to` /
//! `set_mark` for its callers.
//!
//! ARENA MODEL: `Cohort*` → [`CohortId`], `Reading*` → [`ReadingId`], and the
//! returned C++ `ReadingSpec` (a `{cohort, reading, subreading}` triple) is
//! [`ReadingSpec`](super::ReadingSpec) (all three `Option<…Id>`). `set_attach_to`
//! derives the cohort from `reading->parent`, so it reads `self.doc.store`.
//! `check_unif_tags` indexes the frame's `unif_tags` map (an entry of
//! `unif_tags_store`), matching the C++ `*(context_stack.back().unif_tags)`; the
//! C++ value was a `const void*` (a `trie_t` entry address) compared only by
//! identity, ported to the address-free [`UnifKey`](super::UnifKey) — value
//! equality of `(special, path)`, an exact bijection with the entry address.

use super::{Engine, Matcher, ReadingSpec, UnifKey, UnifTags};
use crate::arena::{CohortId, ReadingId};

impl Engine<'_> {
    // [spec:cg3:def:grammar-applicator-context.cg3.grammar-applicator.set-attach-to-fn]
    // [spec:cg3:sem:grammar-applicator-context.cg3.grammar-applicator.set-attach-to-fn]
    // [spec:cg3:def:grammar-applicator.cg3.grammar-applicator.set-attach-to-fn]
    // [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.set-attach-to-fn]
    /// C++ `void GrammarApplicator::set_attach_to(Reading* reading, Reading*
    /// subreading)`. Records an attach target on the current context (silent
    /// no-op when the stack is empty). The cohort is derived from
    /// `reading->parent` — not passed separately; `reading` is unconditionally
    /// dereferenced in C++ so it is a bare [`ReadingId`], while `subreading`
    /// (stored as-is, may be null) is `Option<ReadingId>`.
    pub fn set_attach_to(&mut self, reading: ReadingId, subreading: Option<ReadingId>) {
        if let Some(frame) = self.scratch.context_stack.last_mut() {
            // spec.cohort = reading->parent
            let spec = &mut frame.attach_to;
            spec.cohort = self.doc.store.readings.get(reading.0).parent;
            spec.reading = Some(reading);
            spec.subreading = subreading;
        }
    }

    // [spec:cg3:def:grammar-applicator-context.cg3.grammar-applicator.get-apply-to-fn]
    // [spec:cg3:sem:grammar-applicator-context.cg3.grammar-applicator.get-apply-to-fn]
    // [spec:cg3:def:grammar-applicator.cg3.grammar-applicator.get-apply-to-fn]
    // [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.get-apply-to-fn]
    /// C++ `ReadingSpec GrammarApplicator::get_apply_to()`. The reading the rule
    /// action acts on: prefers an explicit `attach_to` (when its `cohort` is
    /// non-null) over the matched `target`; an empty stack yields the default
    /// (all-null) `ReadingSpec`.
    pub fn get_apply_to(&self) -> ReadingSpec {
        match self.scratch.context_stack.last() {
            None => ReadingSpec::default(),
            Some(frame) if frame.attach_to.cohort.is_some() => frame.attach_to.clone(),
            Some(frame) => frame.target.clone(),
        }
    }
}

impl Matcher<'_> {
    // [spec:cg3:def:grammar-applicator-context.cg3.grammar-applicator.get-attach-to-fn]
    // [spec:cg3:sem:grammar-applicator-context.cg3.grammar-applicator.get-attach-to-fn]
    // [spec:cg3:def:grammar-applicator.cg3.grammar-applicator.get-attach-to-fn]
    // [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.get-attach-to-fn]
    /// C++ `ReadingSpec GrammarApplicator::get_attach_to()`. Returns the current
    /// context's explicit attach target (does NOT fall back to `target`); an
    /// empty stack yields a default-constructed (all-null) `ReadingSpec`.
    pub fn get_attach_to(&self) -> ReadingSpec {
        self.scratch
            .context_stack
            .last()
            .map(|frame| frame.attach_to.clone())
            .unwrap_or_default()
    }

    // [spec:cg3:req:robustness.attachments]
    /// Put back what was attached to before a test that turned out to fail:
    /// part of it can have attached, such as the first readings of a careful
    /// test, or a template's test whose landing place the caller rejects.
    pub(super) fn put_back_attach_to(&mut self, before: ReadingSpec) {
        if let Some(frame) = self.scratch.context_stack.last_mut() {
            frame.attach_to = before;
        }
    }

    // [spec:cg3:def:grammar-applicator-context.cg3.grammar-applicator.get-mark-fn]
    // [spec:cg3:sem:grammar-applicator-context.cg3.grammar-applicator.get-mark-fn]
    // [spec:cg3:def:grammar-applicator.cg3.grammar-applicator.get-mark-fn]
    // [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.get-mark-fn]
    /// C++ `Cohort* GrammarApplicator::get_mark()`. Returns the current context's
    /// mark cohort (`X`/MARK reference), `None` on an empty stack (the stored
    /// `mark` may itself be `None`).
    pub fn get_mark(&self) -> Option<CohortId> {
        self.scratch
            .context_stack
            .last()
            .and_then(|frame| frame.mark)
    }

    // [spec:cg3:def:grammar-applicator-context.cg3.grammar-applicator.set-mark-fn]
    // [spec:cg3:sem:grammar-applicator-context.cg3.grammar-applicator.set-mark-fn]
    // [spec:cg3:def:grammar-applicator.cg3.grammar-applicator.set-mark-fn]
    // [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.set-mark-fn]
    /// C++ `void GrammarApplicator::set_mark(Cohort* cohort)`. Sets the current
    /// context's mark cohort (silent no-op when the stack is empty). `cohort` is
    /// only stored, never dereferenced, so it is nullable → `Option<CohortId>`.
    pub fn set_mark(&mut self, cohort: Option<CohortId>) {
        if let Some(frame) = self.scratch.context_stack.last_mut() {
            frame.mark = cohort;
        }
    }

    // [spec:cg3:def:grammar-applicator-context.cg3.grammar-applicator.check-unif-tags-fn]
    // [spec:cg3:sem:grammar-applicator-context.cg3.grammar-applicator.check-unif-tags-fn]
    // [spec:cg3:def:grammar-applicator.cg3.grammar-applicator.check-unif-tags-fn]
    // [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.check-unif-tags-fn]
    /// C++ `bool GrammarApplicator::check_unif_tags(uint32_t set, const void*
    /// val)`. Unification helper keyed on the current context's `unif_tags` map:
    /// empty stack → false; first sight of `set` records `val` and returns true;
    /// every later attempt for `set` succeeds only if it presents the identical
    /// key (enforcing "same tag across all uses"). The C++ `const void*` (a
    /// `trie_t` entry address) is the address-free [`UnifKey`]; identity is now
    /// value equality of that key.
    pub fn check_unif_tags(&mut self, set: u32, val: UnifKey) -> bool {
        let Some(frame) = self.scratch.context_stack.last() else {
            return false;
        };
        // auto& unif_tags = *(context_stack.back().unif_tags);
        // The C++ dereferences the pointer unconditionally; a null here would be
        // UB there, so a `None` index faithfully panics ("crash").
        #[expect(
            clippy::expect_used,
            reason = "check_unif_tags runs only while matching, and run_single_rule_body gives the frame it pushes its unif_tags index (fresh, or from the plain-signature cache) before it matches any reading"
        )]
        let idx = frame
            .unif_tags
            .expect("check_unif_tags: active context frame has a null unif_tags index");
        let unif_tags: &mut UnifTags = &mut self.scratch.unif_tags_store[idx];
        if let Some(existing) = unif_tags.get(&set) {
            return *existing == val;
        }
        unif_tags.insert(set, val);
        true
    }
}

impl Matcher<'_> {
    // [spec:cg3:req:robustness.accepted-grammars-run]
    // [spec:cg3:req:diagnostics.runtime-placed]
    /// The run error for a rule the input put where it cannot be applied.
    ///
    /// ADDED — no C++ analog: the C++ printed and quit, or crashed. Headed like
    /// every runtime failure (`RT RULE` and the rule's line, or the input's name
    /// when no rule is in flight), then placed at the rule in its grammar source
    /// when that source can be resolved.
    pub fn rule_inapplicable(
        &mut self,
        why: crate::error::RuleInapplicable,
    ) -> crate::error::RunError {
        use crate::parser_helpers::ParseTagState;
        let mut error = self.error_at(crate::parser_helpers::Near::Text(&[]));
        error.kind = crate::error::ParseErrorKind::RuleInapplicable(why);
        let (source, sources) = crate::grammar_sources::place_in_grammar(
            self.grammar,
            self.scratch.current_rule,
            error,
        );
        crate::error::RunError::RuleInapplicable {
            source: Box::new(source),
            sources,
        }
    }
}
