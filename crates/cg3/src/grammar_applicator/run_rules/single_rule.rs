//! `GrammarApplicator` — runSingleRule — the per-rule cohort loop, its cohortset descriptors, and cohort removal.
//!
//! Split out of the wave-2 monolithic `run_rules.rs` (wave 4, w4-file-split-fmt).

use crate::arena::{CohortId, CtxId, RuleId, SetId, SwId, TagId};
use crate::cohort::{CT_ENCLOSED, CT_IGNORED, CT_REMOVED};
use crate::contextual_test::{POS_NO_PASS_ORIGIN, POS_PASS_ORIGIN, TestRef};
use crate::inlines::ui32;
use crate::rule::{
    RF_DELAYED, RF_ENCL_INNER, RF_ENCL_OUTER, RF_IGNORED, RF_NOMAPPED, RF_NOPARENT, RF_REMEMBERX,
    RF_RESETX, RF_SAFE, RF_UNSAFE, RuleFlags,
};
use crate::set::{ST_CHILD_UNIFY, ST_MAPPING, ST_SPECIAL};
use crate::strings::Keywords;
use crate::tag::T_VARSTRING;
use crate::types::{GlobalNumber, TagHash};

// C++ anonymous `enum { RV_NOTHING = 1, RV_SOMETHING = 2, RV_DELIMITED = 4,
// RV_TRACERULE = 8 };` — the return-value bit flags of runRulesOnSingleWindow.

use super::*;

/// What the target's readings attached to, by plain signature, for the readings
/// that take their result from `readings_plain`. One that attached to nothing is
/// not in here.
type Attachments = crate::flat_map::FlatMap<u32, crate::grammar_applicator::ReadingSpec>;

impl crate::grammar_applicator::Engine<'_> {
    /// A rule's context tests in the order THIS run tries them: the reordered
    /// copy in [`RuleScratch::test_order`] if the self-reorder has ever fired for
    /// this rule, else the grammar's own `rule.tests`.
    fn rule_test_order(&self, rule: RuleId) -> Vec<CtxId> {
        match self.scratch.test_order.get(&rule.0) {
            Some(order) => order.iter().copied().collect(),
            None => self
                .grammar
                .rule_by_number
                .get(rule.0)
                .tests
                .iter()
                .copied()
                .collect(),
        }
    }

    /// Move the context test at `ti` to the front of this run's order for `rule`
    /// — C++ `rule->tests.splice(rule->tests.begin(), rule->tests, it)`.
    ///
    /// C++ writes that straight back into the loaded `rule->tests`; the port
    /// keeps the run's order in [`RuleScratch::test_order`], cloning the rule's
    /// list on its first reorder, so input data never rewrites the grammar.
    fn hoist_failing_test(&mut self, rule: RuleId, ti: usize, test: CtxId) {
        let order = self.scratch.test_order.entry(rule.0).or_insert_with(|| {
            // Cheap because most rules never reorder and so never get an entry.
            self.grammar.rule_by_number.get(rule.0).tests.clone()
        });
        order.remove(ti);
        order.push_front(test);
    }

    // [spec:cg3:def:grammar-applicator-run-rules.cg3.grammar-applicator.run-single-rule-fn+2]
    // [spec:cg3:sem:grammar-applicator-run-rules.cg3.grammar-applicator.run-single-rule-fn+4]
    // [spec:cg3:def:grammar-applicator.cg3.grammar-applicator.run-single-rule-fn+1]
    // [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.run-single-rule-fn+3]
    /// C++ `bool runSingleRule(SingleWindow& current, const Rule& rule,
    /// RuleCallback reading_cb, RuleCallback cohort_cb)`.
    ///
    /// The core per-rule application: iterate the rule's candidate cohorts (its
    /// `rule_to_cohorts[rule.number]` `CohortSet`), find valid target readings
    /// (target set + contextual tests), then hand each matched reading to
    /// `reading_cb` and finally the cohort to `cohort_cb`. `rule` is a `RuleId`
    /// (the C++ `const Rule&`, which it nonetheless mutates via `mutable`).
    ///
    /// FLAGGED QUIRK (reproduced): on a FAILING context test that is not the first
    /// test, the failing test is moved to the front of the rule's test order
    /// (unless `RF_KEEPORDER`). DIVERGENCE (same behaviour, different mechanism):
    /// C++ writes that order back into `rule->tests`; the port keeps it in
    /// [`RuleScratch::test_order`](crate::grammar_applicator::RuleScratch::test_order),
    /// which the test loop reads in preference to `rule.tests`.
    ///
    /// RECONCILIATION: `current.rule_to_cohorts` / `current.nested_rule_to_cohorts`
    /// must be `Vec<CohortSet>` / `Option<Box<CohortSet>>` (NOTED mod.rs/
    /// single_window.rs field-type changes; currently `Vec<Vec<CohortId>>` /
    /// `Option<Box<Vec<CohortId>>>`). Sibling engine methods
    /// (`does_set_match_reading`, `run_contextual_test`, `get_sub_reading`,
    /// reflow/context) are called by their C++-matching, arena-adapted signatures.
    pub(crate) fn run_single_rule(
        &mut self,
        current: SwId,
        rule: RuleId,
        st: &mut RRState,
    ) -> Result<bool, crate::error::RunError> {
        self.scratch.finish_cohort_loop = true;
        let rnumber = self.grammar.rule_by_number.get(rule.0).number;

        // cohortset = &current.rule_to_cohorts[rule.number]; override_cohortset()
        // may re-seat it to the nested set (in_nested). `nested` records which one.
        let nested = self.rr_override_cohortset(current, rnumber);
        let cohortset = self.rr_cohortset_ref(current, rnumber, nested);
        self.scratch.cohortsets.push(cohortset);
        // The frame's iteration cursor, OWNED in `rocits` (the C++ parks
        // `&rocit`, a stack local; wave 4 makes the parked slot the cursor).
        self.scratch.rocits.push(0);

        // Run the body; the scope_guard `popper` (pop cohortsets/rocits) runs on
        // EVERY exit path, so it is applied here after the body returns.
        let anything_changed = self.run_single_rule_body(current, rule, rnumber, cohortset, st)?;

        // popper dtor: cohortsets.pop_back(); rocits.pop_back();
        self.scratch.cohortsets.pop();
        self.scratch.rocits.pop();
        Ok(anything_changed)
    }

    // [spec:cg3:req:robustness.accepted-grammars-run]
    /// C++ `override_cohortset` lambda. When `in_nested`, (re)build
    /// `current.nested_rule_to_cohorts` to hold the apply-to cohort plus every
    /// `T_CONTEXT` context cohort referenced by the rule's target set, and route
    /// the active cohortset to it. Returns `true` iff the nested set is now in use.
    ///
    /// The context-tag scan uses the target set's `trie_special` keys with
    /// `T_CONTEXT` + `context_ref_pos`.
    fn rr_override_cohortset(&mut self, current: SwId, rule_number: u32) -> bool {
        if !self.scratch.in_nested {
            return false;
        }
        let rtarget = self.grammar.rule_by_number.get(rule_number).target;
        // Gather T_CONTEXT context cohorts from the target set's trie_special.
        let ctx_len = self
            .scratch
            .context_stack
            .last()
            .map(|f| f.context.len())
            .unwrap_or(0);
        let mut ctx_cohorts: Vec<CohortId> = Vec::new();
        let trie_special = self.grammar.set_by_number(rtarget).trie_special.clone();
        for &tid in trie_special.keys() {
            // Only a T_CONTEXT tag holds a context position in its union; any
            // other special tag (`VAR:foo=bar`) holds another role there.
            if !self.grammar.tag_type(tid).intersects(crate::tag::T_CONTEXT) {
                continue;
            }
            let crp = self.grammar.single_tags_list.get(tid.0).context_ref_pos() as usize;
            if crp <= ctx_len
                && let Some(Some(c)) = self
                    .scratch
                    .context_stack
                    .last()
                    .map(|f| f.context.get(crp.wrapping_sub(1)).copied().flatten())
            {
                ctx_cohorts.push(c);
            }
        }
        let apply = self.get_apply_to().cohort;
        self.doc
            .store
            .single_windows
            .get_mut(current.0)
            .nested_rule_to_cohorts
            .clear();
        if let Some(a) = apply {
            // insert apply-to + context cohorts with the store-aware comparator.
            let np = crate::grammar_applicator::CsRef::Nested { sw: current };
            self.cohortset_insert_at(np, a);
            for c in ctx_cohorts {
                self.cohortset_insert_at(np, c);
            }
        }
        true
    }

    /// Resolve the active cohortset pointer for `run_single_rule`: the nested set
    /// when `nested`, else `current.rule_to_cohorts[rule_number]`.
    ///
    /// RECONCILIATION: both must be `CohortSet` (NOTED single_window.rs change).
    fn rr_cohortset_ref(
        &self,
        current: SwId,
        rule_number: u32,
        nested: bool,
    ) -> crate::grammar_applicator::CsRef {
        if nested {
            crate::grammar_applicator::CsRef::Nested { sw: current }
        } else {
            crate::grammar_applicator::CsRef::Window {
                sw: current,
                rule: rule_number,
            }
        }
    }

    /// C++'s RF_ENCL_INNER / RF_ENCL_OUTER gating: whether `cohort` is on the
    /// wrong side of the active parenthesis enclosure for a rule with `rflags`.
    fn rr_outside_enclosure_scope(&self, rflags: RuleFlags, cohort: CohortId) -> bool {
        let (left, right) = (self.scratch.par_left_pos, self.scratch.par_right_pos);
        let ln = self.doc.store.cohorts.get(cohort.0).local_number;
        if rflags.intersects(RF_ENCL_INNER) {
            left == 0 || ln < left || ln > right
        } else if rflags.intersects(RF_ENCL_OUTER) {
            left != 0 && ln >= left && ln <= right
        } else {
            false
        }
    }

    /// C++ `index_ruleCohort_no`: whether rule `rnumber` was tried on `cohort`
    /// since the window last changed, recording the pair as tried if not.
    /// Keyed exactly, so no collision can suppress an evaluation. Not used
    /// while WITH runs its sub-rules, whose changes the scheduling loop never
    /// sees.
    fn rr_tried_since_change(&mut self, rnumber: u32, cohort: CohortId) -> bool {
        if self.scratch.in_nested {
            return false;
        }
        let global = self.doc.store.cohorts.get(cohort.0).global_number.0;
        let Some(key) = crate::inlines::memo_key(rnumber, global) else {
            return false;
        };
        let tried = self.scratch.index_rule_cohort_no.contains(key);
        if !tried {
            self.scratch.index_rule_cohort_no.insert(key);
        }
        tried
    }

    /// Bridge to the sibling `print_debug_rule`, whose signature threads
    /// `store: &mut RuntimeStore` separately from `&mut self`. Swap the store out
    /// so both borrows can be satisfied, then restore it. Diagnostic-only (gated
    /// on `debug_rules`).
    fn rr_print_debug_rule(&mut self, rule: RuleId, target: bool, cntx: bool) {
        self.print_debug_rule(rule, target, cntx);
    }

    /// `reset_cohorts` lambda body of `runSingleRule`: re-seat the active
    /// cohortset (and the outer `rocit` cursor) after a window-restructuring
    /// action. Returns the (possibly re-seated) cohortset pointer.
    /// Writes the (possibly re-seated) cursor into the CURRENT frame's
    /// `rocits` slot — the C++ wrote `rocit` (the frame's parked object).
    /// `target` is the cohort the rule loop is on.
    fn rr_reset_cohorts(
        &mut self,
        current: SwId,
        rule_number: u32,
        target: CohortId,
    ) -> crate::grammar_applicator::CsRef {
        let nested = self.rr_override_cohortset(current, rule_number);
        let cs = self.rr_cohortset_ref(current, rule_number, nested);
        #[expect(
            clippy::unwrap_used,
            reason = "run_single_rule pushes this rule's cohortsets entry before running its body, the only caller, and pops it after"
        )]
        let top = self.scratch.cohortsets.last_mut().unwrap();
        *top = cs;
        let idx = self.scratch.rocits.len() - 1;
        if let Some(gac) = self.get_apply_to().cohort {
            let anchor = self.rr_reset_anchor(current, gac, target);
            self.scratch.rocits[idx] = self.rr_cursor_after(current, cs, anchor);
        }
        cs
    }

    // [spec:cg3:req:robustness.cross-window-actions]
    // [spec:cg3:req:robustness.terminates]
    /// The cohort `reset_cohorts` resumes after: the apply-to cohort when it
    /// belongs to the window the rule runs on and does not sit before the
    /// rule's own target, else the target.
    ///
    /// DIVERGENCE: the C++ always resumes after the apply-to cohort, looked up
    /// in the current window. An action on another window's cohort sends the
    /// loop to an unrelated cohort, and an attaching context that picks a
    /// cohort BEFORE the target sends it back over targets it has done — with
    /// COPYCOHORT or ADDCOHORT adding a cohort the rule matches each time, the
    /// rule applies again without end.
    fn rr_reset_anchor(&self, current: SwId, gac: CohortId, target: CohortId) -> CohortId {
        let cohorts = &self.doc.store.cohorts;
        let (g, t) = (cohorts.get(gac.0), cohorts.get(target.0));
        if g.parent != Some(current) {
            return target;
        }
        if t.parent == Some(current) && t.local_number > g.local_number {
            target
        } else {
            gac
        }
    }

    /// The cohort-loop cursor just past `anchor` in `cs`: the `reset_cohorts`
    /// lower-bound probe, stepping over `anchor` unless it has left the window.
    ///
    /// DIVERGENCE: for a removed anchor the C++ ends the loop. The port gives
    /// it the same probe as an ignored one, so the rule goes on to the cohort
    /// that took its place and is tried on every cohort in the window before
    /// the next rule runs.
    fn rr_cursor_after(
        &self,
        current: SwId,
        cs: crate::grammar_applicator::CsRef,
        anchor: CohortId,
    ) -> usize {
        let local = self.doc.store.cohorts.get(anchor.0).local_number as usize;
        // An anchor that has left the window keeps its local number, and the
        // window's cohorts close up over it: the slot there holds the cohort
        // after it, or the first cohort of a split. When the anchor was the
        // window's last cohort there is no such slot; the anchor itself,
        // numbered past every cohort left, probes to the end of `cs`.
        let front_at_local = self
            .doc
            .store
            .single_windows
            .get(current.0)
            .cohorts
            .get(local)
            .copied()
            .unwrap_or(anchor);
        let lb = self.cohortset_lower_bound_at(cs, front_at_local);
        let size = self.cs_ref(cs).size();
        let at = if lb == size {
            size
        } else {
            let at = self.cs_ref(cs).as_slice()[lb];
            self.cohortset_find_n_at(cs, at)
        };
        let anchor_type = self.doc.store.cohorts.get(anchor.0).r#type;
        if !anchor_type.intersects(CT_REMOVED | CT_IGNORED) && at < size {
            at + 1
        } else {
            at
        }
    }

    /// Keep what the reading just tested attached to, if anything.
    fn keep_attachment(&mut self, attachments: &mut Attachments, signature: u32) {
        let attached = self.get_attach_to();
        if attached.cohort.is_some() {
            attachments.insert(signature, attached);
        }
    }

    /// Whether a non-attaching rule can skip a cohort before the reading loop
    /// based on its reading count alone.
    fn rr_skip_by_reading_count(
        &self,
        cohort: CohortId,
        rtype: Keywords,
        rflags: RuleFlags,
        rhas_attach_to: bool,
    ) -> bool {
        let nreadings = self.doc.store.cohorts.get(cohort.0).readings.len();
        if nreadings == 1 && !rhas_attach_to {
            if rtype == KSelect {
                return true;
            }
            if rtype == KRemove || rtype == KIff {
                let front = self.doc.store.cohorts.get(cohort.0).readings[0];
                if self.doc.store.readings.get(front.0).noprint {
                    return true;
                }
                if (!self.cfg.r#unsafe || rflags.intersects(RF_SAFE))
                    && !rflags.intersects(RF_UNSAFE)
                {
                    return true;
                }
            }
            return false;
        }
        nreadings != 1 && rtype == KUnmap && rflags.intersects(RF_SAFE)
    }

    /// Whether a SELECT or safe REMOVE / failed IFF has nothing to do after the
    /// reading loop because every matched reading acts on the target cohort
    /// itself and cannot narrow or empty it.
    fn rr_skip_all_matched(
        &self,
        cohort: CohortId,
        rtype: Keywords,
        rflags: RuleFlags,
        num_active: usize,
        reading_contexts: &[crate::grammar_applicator::RuleContext],
    ) -> bool {
        if reading_contexts
            .iter()
            .any(|ctx| ctx.attach_to.cohort.is_some())
        {
            return false;
        }
        let target_len = self.doc.store.cohorts.get(cohort.0).readings.len();
        if num_active == target_len && rtype == KSelect {
            return true;
        }
        let safe_remove = rtype == KRemove
            && (!self.cfg.r#unsafe || rflags.intersects(RF_SAFE))
            && !rflags.intersects(RF_UNSAFE);
        safe_remove && (num_active == target_len || target_len == 1)
    }

    // [spec:cg3:req:robustness.attached-cohort-rules]
    /// Whether `WITH` should run for this matched reading's apply-to cohort:
    /// runs once per distinct live cohort in match order, skipping duplicates
    /// and any cohort removed or ignored by an earlier `WITH` iteration.
    fn rr_with_should_run(
        &self,
        ctx: &crate::grammar_applicator::RuleContext,
        with_seen: &mut Vec<CohortId>,
    ) -> bool {
        let Some(ac) = ctx.attach_to.cohort.or(ctx.target.cohort) else {
            return false;
        };
        if with_seen.contains(&ac) {
            return false;
        }
        let live = self.doc.store.cohorts.try_get(ac.0).is_some_and(|cc| {
            !cc.r#type.intersects(CT_REMOVED | CT_IGNORED) && cc.parent.is_some()
        });
        if live {
            with_seen.push(ac);
        }
        live
    }

    /// Dispatch each matched reading in `reading_contexts` through
    /// `reading_cb_dispatch`, deduplicating `WITH` by live apply-to cohort and
    /// deferring outer cohort-loop resets across `WITH`'s cohorts. Returns
    /// `(cohortset, deferred_reset, finish_cohort_loop)`.
    #[expect(
        clippy::unwrap_used,
        reason = "the reading loop saves a frame to reading_contexts only after setting its target.subreading, and run_single_rule_body pushes this cohort's frame onto context_stack"
    )]
    fn rr_dispatch_matched_readings(
        &mut self,
        current: SwId,
        cohort: CohortId,
        mut cohortset: crate::grammar_applicator::CsRef,
        reading_contexts: Vec<crate::grammar_applicator::RuleContext>,
        st: &mut RRState,
    ) -> Result<(crate::grammar_applicator::CsRef, bool, bool), crate::error::RunError> {
        let (rnumber, rtype0) = {
            let r = self.grammar.rule_by_number.get(st.rule.0);
            (r.number, r.r#type)
        };
        let mut with_seen: Vec<CohortId> = Vec::new();
        let mut deferred_reset = false;
        for ctx in reading_contexts.into_iter() {
            let sr = ctx.target.subreading.unwrap();
            let mt = self.scratch.matched_target.contains(&sr);
            let mtst = self.scratch.matched_tests.contains(&sr);
            if !mt || (!mtst && rtype0 != KIff) {
                continue;
            }
            if rtype0 == KWith && !self.rr_with_should_run(&ctx, &mut with_seen) {
                continue;
            }
            *self.scratch.context_stack.last_mut().unwrap() = ctx;
            self.scratch.reset_cohorts_for_loop = false;
            self.reading_cb_dispatch(st)?;
            if !self.scratch.finish_cohort_loop {
                return Ok((cohortset, deferred_reset, false));
            }
            if self.scratch.reset_cohorts_for_loop {
                if rtype0 == KWith {
                    deferred_reset = true;
                    self.scratch.reset_cohorts_for_loop = false;
                    continue;
                }
                cohortset = self.rr_reset_cohorts(current, rnumber, cohort);
                break;
            }
            if !self.scratch.finish_reading_loop {
                break;
            }
        }
        Ok((cohortset, deferred_reset, true))
    }

    // [spec:cg3:req:robustness.attachments]
    // [spec:cg3:req:robustness.attached-all-readings]
    // [spec:cg3:req:robustness.attached-cohort-rules]
    // [spec:cg3:req:robustness.attach-test-order]
    /// The body of [`Self::run_single_rule`] (everything inside the `popper`
    /// scope guard). Split out so the guard's `cohortsets`/`rocits` pop runs on
    /// every early-return path. See [`Self::run_single_rule`] for the markers.
    #[expect(
        clippy::unwrap_used,
        reason = "context_stack's top is the frame this fn pushes for each cohort and pops when done with it (nested rules pop what they push), and its reading loop sets the frame's regexgrps before reading it"
    )]
    fn run_single_rule_body(
        &mut self,
        current: SwId,
        rule: RuleId,
        rnumber: u32,
        mut cohortset: crate::grammar_applicator::CsRef,
        st: &mut RRState,
    ) -> Result<bool, crate::error::RunError> {
        let mut anything_changed = false;
        let (rtype0, rflags, rsub_reading, rtarget, rline, rhas_attach_to, keep_order) = {
            let r = self.grammar.rule_by_number.get(rule.0);
            (
                r.r#type,
                r.flags,
                r.sub_reading,
                r.target,
                r.line,
                r.has_attach_to,
                r.keeps_test_order(),
            )
        };
        let set_type = self.grammar.set_by_number(rtarget).r#type;

        // The frame's cursor lives in `rocits[depth]` — ONE object, exactly the
        // C++ parked `rocit`; inner frames and update_rule_to_cohorts may adjust
        // it, so it is re-read from the slot at every use.
        let depth = self.scratch.rocits.len() - 1;
        loop {
            let rocit = self.scratch.rocits[depth];
            if rocit >= self.cs_ref(cohortset).size() {
                break;
            }
            let cohort = self.cs_ref(cohortset).as_slice()[rocit];
            self.scratch.rocits[depth] = rocit + 1;

            self.scratch.finish_reading_loop = true;

            // Skip the initial >>> cohort.
            if self.doc.store.cohorts.get(cohort.0).local_number == 0 {
                continue;
            }
            // Skip removed/ignored cohorts.
            if self
                .doc
                .store
                .cohorts
                .get(cohort.0)
                .r#type
                .intersects(CT_REMOVED | CT_IGNORED)
            {
                continue;
            }
            let c = self.doc.store.cohorts.get(cohort.0).local_number;
            // Skip parentheses-enclosed or foreign-parented cohorts.
            if self
                .doc
                .store
                .cohorts
                .get(cohort.0)
                .r#type
                .intersects(CT_ENCLOSED)
                || self.doc.store.cohorts.get(cohort.0).parent != Some(current)
            {
                continue;
            }
            // Skip cohorts with no readings.
            if self.doc.store.cohorts.get(cohort.0).readings.is_empty() {
                continue;
            }
            // RESTORE with nothing to restore.
            if rtype0 == KRestore {
                let cc = self.doc.store.cohorts.get(cohort.0);
                if ((rflags.intersects(RF_DELAYED)) && cc.delayed.is_empty())
                    || ((rflags.intersects(RF_IGNORED)) && cc.ignored.is_empty())
                    || (!rflags.intersects(RF_DELAYED | RF_IGNORED) && cc.deleted.is_empty())
                {
                    continue;
                }
            }
            // Target-set possibility pre-check.
            if rsub_reading == 0 {
                let ps = &self.doc.store.cohorts.get(cohort.0).possible_sets;
                if rtarget.get() as usize >= ps.len() || !ps[rtarget.get() as usize] {
                    continue;
                }
            }

            let mut r#type = rtype0;
            if self.rr_skip_by_reading_count(cohort, r#type, rflags, rhas_attach_to) {
                continue;
            }
            // Delimit at final cohort (only when the rule cannot attach earlier).
            if r#type == KDelimit
                && !rhas_attach_to
                && c == (self.doc.store.single_windows.get(current.0).cohorts.len() as u32) - 1
            {
                continue;
            }

            if self.rr_outside_enclosure_scope(rflags, cohort) {
                continue;
            }

            // SETPARENT SAFE / NOPARENT with existing parent.
            let dep_parent = self.doc.store.cohorts.get(cohort.0).dep_parent;
            if r#type == KSetparent && (rflags.intersects(RF_SAFE)) && dep_parent.is_some() {
                continue;
            }
            if (rflags.intersects(RF_NOPARENT)) && dep_parent.is_some() {
                continue;
            }
            // REMPARENT / SWITCHPARENT with no parent.
            if (r#type == KRemparent || r#type == KSwitchparent) && dep_parent.is_none() {
                continue;
            }

            if self.rr_tried_since_change(rnumber, cohort) {
                continue;
            }

            let mut num_active: usize = 0;
            let mut num_iff: usize = 0;
            let mut num_immutable: usize = 0;
            let mut reading_contexts: Vec<crate::grammar_applicator::RuleContext> = Vec::new();
            let mut attachments = Attachments::default();

            // Assume Iff is Remove until a context matches.
            if rtype0 == KIff {
                r#type = KRemove;
            }

            let mut did_test;
            let mut test_good = false;
            let mut matched_target = false;

            self.scratch.readings_plain.clear();
            self.subs_any_clear();

            // Per-cohort regex/unif capture state.
            self.scratch.regexgrps_cz.clear();
            self.scratch.unif_tags_rs.clear();
            self.scratch.unif_sets_rs.clear();

            self.scratch.used_regex = 0;
            let nread = self.doc.store.cohorts.get(cohort.0).readings.len();
            if self.scratch.regexgrps_store.len() < nread {
                self.scratch.regexgrps_store.resize_with(nread, Vec::new);
            }
            let mut used_unif: usize = 0;
            if self.scratch.unif_tags_store.len() < nread + 1 {
                self.scratch
                    .unif_tags_store
                    .resize_with(nread + 1, Default::default);
            }
            if self.scratch.unif_sets_store.len() < nread + 1 {
                self.scratch
                    .unif_sets_store
                    .resize_with(nread + 1, Default::default);
            }

            // Push the per-cohort context frame.
            {
                let mut ctx = crate::grammar_applicator::RuleContext::default();
                ctx.target.cohort = Some(cohort);
                ctx.is_with = rtype0 == KWith;
                self.scratch.context_stack.push(ctx);
            }

            // State snapshot for change detection.
            let state_num_readings = self.doc.store.cohorts.get(cohort.0).readings.len();
            let state_num_removed = self.doc.store.cohorts.get(cohort.0).deleted.len();
            let state_num_delayed = self.doc.store.cohorts.get(cohort.0).delayed.len();
            let state_num_ignored = self.doc.store.cohorts.get(cohort.0).ignored.len();

            let mut i = 0usize;
            while i < self.doc.store.cohorts.get(cohort.0).readings.len() {
                let reading_i = self.doc.store.cohorts.get(cohort.0).readings[i];
                let reading = match self.get_sub_reading(reading_i, rsub_reading) {
                    Some(r) => r,
                    None => {
                        self.scratch.clear_matched(reading_i);
                        i += 1;
                        continue;
                    }
                };
                {
                    let f = self.scratch.context_stack.last_mut().unwrap();
                    f.target.reading = Some(reading_i);
                    f.target.subreading = Some(reading);
                    // DIVERGENCE: the C++ keeps what an earlier reading
                    // attached to.
                    f.attach_to = Default::default();
                }
                self.scratch.clear_matched(reading);

                let (r_mapped, r_noprint, r_immutable, r_hash_plain, r_hash, r_number) = {
                    let r = self.doc.store.readings.get(reading.0);
                    (
                        r.mapped,
                        r.noprint,
                        r.immutable,
                        r.hash_plain,
                        r.hash,
                        r.number,
                    )
                };
                if r_mapped && (rtype0 == KMap || rtype0 == KAdd || rtype0 == KReplace) {
                    i += 1;
                    continue;
                }
                if r_mapped && (rflags.intersects(RF_NOMAPPED)) {
                    i += 1;
                    continue;
                }
                if r_noprint && !self.cfg.allow_magic_readings {
                    i += 1;
                    continue;
                }
                if r_immutable && rtype0 != KUnprotect {
                    num_immutable += 1;
                    i += 1;
                    continue;
                }

                // Plain-signature cache.
                did_test = false;
                if !set_type.intersects(ST_SPECIAL | ST_MAPPING | ST_CHILD_UNIFY)
                    && !self.scratch.readings_plain.is_empty()
                    && let Some(&cached) = self.scratch.readings_plain.get(&r_hash_plain)
                {
                    // Copy the cached reading's matched flags — a full bool
                    // copy, absence included (the cached reading may have
                    // matched neither target nor tests).
                    let mt = self.scratch.matched_target.contains(&cached);
                    let mtst = self.scratch.matched_tests.contains(&cached);
                    self.scratch.set_matched_target(reading, mt);
                    self.scratch.set_matched_tests(reading, mtst);
                    if mtst {
                        num_active += 1;
                    }
                    let cnum = self.doc.store.readings.get(cached.0).number;
                    if let Some(&(rgc, z)) = self.scratch.regexgrps_cz.get(&cnum) {
                        self.scratch.regexgrps_cz.insert(r_number, (rgc, z));
                        let f = self.scratch.context_stack.last_mut().unwrap();
                        f.regexgrp_ct = z;
                        f.regexgrps = Some(rgc);
                    }
                    let ut = self.scratch.unif_tags_rs.get(&r_hash_plain).copied();
                    let us = self.scratch.unif_sets_rs.get(&r_hash_plain).copied();
                    {
                        let f = self.scratch.context_stack.last_mut().unwrap();
                        f.unif_tags = ut;
                        f.unif_sets = us;
                        f.attach_to = attachments.get(&r_hash_plain).cloned().unwrap_or_default();
                    }
                    test_good = mtst;
                    reading_contexts.push(self.scratch.context_stack.last().unwrap().clone());
                    i += 1;
                    continue;
                }

                // Fresh per-reading regex/unif state (store INDICES, wave 4).
                {
                    let rgs = self.scratch.used_regex;
                    let uts = used_unif;
                    let uss = used_unif;
                    {
                        let f = self.scratch.context_stack.last_mut().unwrap();
                        f.regexgrp_ct = 0;
                        f.regexgrps = Some(rgs);
                        f.unif_tags = Some(uts);
                        f.unif_sets = Some(uss);
                    }
                    self.scratch.unif_tags_rs.insert(r_hash_plain, uts);
                    self.scratch.unif_sets_rs.insert(r_hash_plain, uss);
                    self.scratch.unif_tags_rs.insert(r_hash, uts);
                    self.scratch.unif_sets_rs.insert(r_hash, uss);
                    used_unif += 1;
                    self.scratch.unif_tags_store[uts].clear();
                    self.scratch.unif_sets_store[uss].clear();
                }

                self.scratch.unif_last_wordform = TagHash(0);
                self.scratch.unif_last_baseform = TagHash(0);
                self.scratch.unif_last_textual = TagHash(0);
                self.scratch.same_basic = r_hash_plain;
                self.scratch.rule_target = None;
                if self.scratch.context_stack.len() > 1 {
                    let m = self.scratch.context_stack[self.scratch.context_stack.len() - 2].mark;
                    if m.is_some() {
                        self.set_mark(m);
                    } else {
                        self.set_mark(Some(cohort));
                    }
                } else {
                    self.set_mark(Some(cohort));
                }
                let orz = self.scratch.context_stack.last().unwrap().regexgrp_ct;
                {
                    let mut rc = Some(reading_i);
                    while let Some(r) = rc {
                        self.doc.store.readings.get_mut(r.0).active = true;
                        rc = self.doc.store.readings.get(r.0).next;
                    }
                }
                self.scratch.rule_target = Some(cohort);

                // First check: does the rule target match?
                let target_matches = rtarget.get() != 0 && {
                    let bypass = set_type.intersects(ST_CHILD_UNIFY | ST_SPECIAL);
                    self.does_set_match_reading(reading, rtarget.get(), bypass, false)?
                };
                if target_matches {
                    let mut regex_prop = true;
                    if orz != self.scratch.context_stack.last().unwrap().regexgrp_ct {
                        did_test = false;
                        regex_prop = false;
                    }
                    self.scratch.rule_target = Some(cohort);
                    self.scratch.matched_target.insert(reading);
                    matched_target = true;
                    let mut good = true;
                    if !did_test {
                        self.scratch
                            .context_stack
                            .last_mut()
                            .unwrap()
                            .context
                            .clear();
                        let tests: Vec<CtxId> = self.rule_test_order(rule);
                        let mut ti = 0usize;
                        while ti < tests.len() {
                            let test = tests[ti];
                            if rflags.intersects(RF_RESETX) || !rflags.intersects(RF_REMEMBERX) {
                                self.set_mark(Some(cohort));
                            }
                            self.scratch.seen_barrier = false;
                            self.scratch.dep_deep_seen.clear();
                            for d in self.scratch.ci_depths.iter_mut() {
                                *d = 0;
                            }
                            self.scratch.tmpl_cntx =
                                crate::grammar_applicator::TmplContext::default();
                            let tpos = self.grammar.contexts_arena[test.0].pos;
                            let mut result: Option<CohortId> = None;
                            let with_deep = rtype0 == KWith;
                            if with_deep {
                                self.scratch.merge_with = None;
                            }
                            let mut deep_ref: Option<&mut Option<CohortId>> =
                                if with_deep { Some(&mut result) } else { None };
                            let next_test = if !tpos.intersects(POS_PASS_ORIGIN)
                                && (self.cfg.no_pass_origin
                                    || (tpos.intersects(POS_NO_PASS_ORIGIN)))
                            {
                                self.run_contextual_test(
                                    current,
                                    c,
                                    TestRef::new(test),
                                    deep_ref.take(),
                                    Some(cohort),
                                )?
                            } else {
                                self.run_contextual_test(
                                    current,
                                    c,
                                    TestRef::new(test),
                                    deep_ref.take(),
                                    None,
                                )?
                            };
                            let ctx_push = if self.scratch.merge_with.is_some() {
                                self.scratch.merge_with
                            } else {
                                result
                            };
                            self.scratch
                                .context_stack
                                .last_mut()
                                .unwrap()
                                .context
                                .push(ctx_push);
                            test_good = next_test.is_some();
                            self.profile_rule_context(test_good, rule, test);
                            if !test_good {
                                good = false;
                                // Self-reorder quirk: move failing test to front.
                                if ti != 0 && !keep_order {
                                    self.hoist_failing_test(rule, ti, test);
                                }
                                break;
                            }
                            // C++ recomputes `did_test` here (`did_test =
                            // ((set.type & (ST_CHILD_UNIFY | ST_SPECIAL)) == 0 &&
                            // unif_tags->empty() && unif_sets->empty())`), but
                            // the value is dead upstream too: the `did_test =
                            // false` reset above runs before every read.
                            ti += 1;
                        }
                    } else {
                        good = test_good;
                    }
                    if good {
                        // Iff → Select once a context matches.
                        if rtype0 == KIff && r#type != KSelect {
                            r#type = KSelect;
                        }
                        self.scratch.matched_tests.insert(reading);
                        num_active += 1;
                        if let Some(p) = self.diag.profiler.as_mut() {
                            // Profiler::Key k{ET_RULE, rule.number + 1}; ++entries[k].num_match
                            let rnum = self.grammar.rule_by_number.get(rule.0).number;
                            let k = crate::profiler::Key {
                                r#type: crate::profiler::ET_RULE,
                                id: rnum + 1,
                            };
                            let e = p.entries.entry(k).or_default();
                            e.num_match += 1;
                            if e.example_window == 0 {
                                self.add_profiling_example(k);
                            }
                        }
                        if !self.cfg.debug_rules.empty() && self.cfg.debug_rules.contains(rline) {
                            self.rr_print_debug_rule(rule, true, true);
                        }
                        // Propagate regex captures from a prior reading.
                        if regex_prop && i != 0 && !self.scratch.regexgrps_cz.is_empty() {
                            let mut z = i;
                            while z > 0 {
                                let prev = self.doc.store.cohorts.get(cohort.0).readings[z - 1];
                                let prev_num = self.doc.store.readings.get(prev.0).number;
                                if let Some(&captured) = self.scratch.regexgrps_cz.get(&prev_num) {
                                    self.scratch.regexgrps_cz.insert(r_number, captured);
                                    break;
                                }
                                z -= 1;
                            }
                        }
                    } else {
                        let f = self.scratch.context_stack.last_mut().unwrap();
                        f.regexgrp_ct = orz;
                        f.attach_to = Default::default();
                        if !self.cfg.debug_rules.empty() && self.cfg.debug_rules.contains(rline) {
                            self.rr_print_debug_rule(rule, true, false);
                        }
                    }
                    num_iff += 1;
                } else {
                    self.scratch.context_stack.last_mut().unwrap().regexgrp_ct = orz;
                    if self.diag.profiler.is_some() {
                        // Profiler::Key k{ET_RULE, rule.number + 1}; ++entries[k].num_fail
                        let rnum = self.grammar.rule_by_number.get(rule.0).number;
                        let k = crate::profiler::Key {
                            r#type: crate::profiler::ET_RULE,
                            id: rnum + 1,
                        };
                        if let Some(p) = self.diag.profiler.as_mut() {
                            p.entries.entry(k).or_default().num_fail += 1;
                        }
                    }
                    if !self.cfg.debug_rules.empty() && self.cfg.debug_rules.contains(rline) {
                        self.rr_print_debug_rule(rule, false, false);
                    }
                }

                self.scratch.readings_plain.insert(r_hash_plain, reading);
                self.keep_attachment(&mut attachments, r_hash_plain);
                {
                    let mut rc = Some(reading_i);
                    while let Some(r) = rc {
                        self.doc.store.readings.get_mut(r.0).active = false;
                        rc = self.doc.store.readings.get(r.0).next;
                    }
                }
                if reading != reading_i {
                    // Copy the sub-reading's matched flags back onto the top
                    // reading — a full bool copy, absence included.
                    let mt = self.scratch.matched_target.contains(&reading);
                    let mtst = self.scratch.matched_tests.contains(&reading);
                    self.scratch.set_matched_target(reading_i, mt);
                    self.scratch.set_matched_tests(reading_i, mtst);
                }
                let rgc_ct = self.scratch.context_stack.last().unwrap().regexgrp_ct;
                if rgc_ct != 0 {
                    let rgs = self
                        .scratch
                        .context_stack
                        .last()
                        .unwrap()
                        .regexgrps
                        .unwrap();
                    self.scratch.regexgrps_cz.insert(r_number, (rgs, rgc_ct));
                    self.scratch.used_regex += 1;
                }
                reading_contexts.push(self.scratch.context_stack.last().unwrap().clone());
                i += 1;
            }

            let (now_readings, now_removed, now_delayed, now_ignored) = {
                let cc = self.doc.store.cohorts.get(cohort.0);
                (
                    cc.readings.len(),
                    cc.deleted.len(),
                    cc.delayed.len(),
                    cc.ignored.len(),
                )
            };
            if state_num_readings != now_readings
                || state_num_removed != now_removed
                || state_num_delayed != now_delayed
                || state_num_ignored != now_ignored
            {
                anything_changed = true;
            }

            // No valid targets → drop this cohort from the rule set.
            if num_active == 0 && (num_iff == 0 || rtype0 != KIff) {
                if num_immutable == 0 && !matched_target {
                    let ro = self.scratch.rocits[depth] - 1;
                    self.cs_mut(cohortset).erase_n(ro);
                    self.scratch.rocits[depth] = ro;
                }
                self.scratch.context_stack.pop();
                continue;
            }
            if self.rr_skip_all_matched(cohort, r#type, rflags, num_active, &reading_contexts) {
                self.scratch.context_stack.pop();
                continue;
            }

            let (next_cs, deferred_reset, keep_going) = self.rr_dispatch_matched_readings(
                current,
                cohort,
                cohortset,
                reading_contexts,
                st,
            )?;
            cohortset = next_cs;
            if !keep_going {
                self.scratch.context_stack.pop();
                return Ok(anything_changed);
            }

            self.scratch.reset_cohorts_for_loop = deferred_reset;
            self.cohort_cb_dispatch(st)?;
            if !self.scratch.finish_cohort_loop {
                self.scratch.context_stack.pop();
                return Ok(anything_changed);
            }
            if self.scratch.reset_cohorts_for_loop {
                cohortset = self.rr_reset_cohorts(current, rnumber, cohort);
            }
            self.scratch.context_stack.pop();
        }
        Ok(anything_changed)
    }

    /// `ignore_cohort(cohort)` lambda of `runSingleRule`: mark a cohort
    /// `CT_IGNORED`, hit_by its readings, erase it from every rule's cohortset,
    /// detach it, and remove it from the window's `cohorts` (kept in `all_cohorts`).
    pub(crate) fn rr_ignore_cohort(&mut self, rule_number: u32, cohort: CohortId) {
        #[expect(
            clippy::unwrap_used,
            reason = "a cohort in a window has a parent: alloc_cohort(Some(sw)) and append_cohort set it, and only cohort_clear, on free, resets it"
        )]
        let current = self.doc.store.cohorts.get(cohort.0).parent.unwrap();
        let rs = self.doc.store.cohorts.get(cohort.0).readings.clone();
        for r in rs {
            self.doc
                .store
                .readings
                .get_mut(r.0)
                .hit_by
                .push(rule_number);
        }
        // Erase from every rule's cohortset.
        self.rr_erase_from_all_cohortsets(current, cohort);
        {
            let c = self.doc.store.cohorts.get_mut(cohort.0);
            c.r#type |= CT_IGNORED;
        }
        crate::cohort::detach(&mut self.doc.store, cohort);
        let gn = self.doc.store.cohorts.get(cohort.0).global_number;
        self.doc.cohorts.cohort_map.remove(&gn);
        let ln = self.doc.store.cohorts.get(cohort.0).local_number as usize;
        self.doc
            .store
            .single_windows
            .get_mut(current.0)
            .cohorts
            .remove(ln);
    }

    /// Erase `cohort` from every `current.rule_to_cohorts[i]` (the C++
    /// `for (auto& cs : current.rule_to_cohorts) cs.erase(cohort);`).
    /// RECONCILIATION: `rule_to_cohorts` must be `Vec<CohortSet>` (NOTED).
    fn rr_erase_from_all_cohortsets(&mut self, current: SwId, cohort: CohortId) {
        let n = self
            .doc
            .store
            .single_windows
            .get(current.0)
            .rule_to_cohorts
            .len();
        for i in 0..n {
            self.cohortset_erase_at(
                crate::grammar_applicator::CsRef::Window {
                    sw: current,
                    rule: i as u32,
                },
                cohort,
            );
        }
    }

    /// `rem_cohort(cohort)` lambda of `runSingleRule`: fully remove a cohort —
    /// hit_by + mark deleted its readings, erase it from all rule cohortsets,
    /// forward its dependency children to its parent, mark `CT_REMOVED`, detach,
    /// prune it from every `dep_children`, drop it from `cohort_map` and the
    /// window's `cohorts`, renumber, and (when that empties a non-current window)
    /// splice the window out. Finally `rebuildCohortLinks()`.
    ///
    /// `cohort` must sit in its window at its local number and not be the
    /// window's `>>>`; callers check that with [`Self::rr_acting_window`].
    pub(crate) fn rr_rem_cohort(&mut self, st: &mut RRState, rule_number: u32, cohort: CohortId) {
        #[expect(
            clippy::unwrap_used,
            reason = "callers check with rr_acting_window that cohort sits in its window, and a cohort in a window has a parent: alloc_cohort(Some(sw)) and append_cohort set it, and only cohort_clear, on free, resets it"
        )]
        let current = self.doc.store.cohorts.get(cohort.0).parent.unwrap();
        let rs = self.doc.store.cohorts.get(cohort.0).readings.clone();
        for r in rs {
            let rr = self.doc.store.readings.get_mut(r.0);
            rr.hit_by.push(rule_number);
            rr.deleted = true;
            if self.cfg.trace {
                rr.noprint = false;
            }
        }
        self.rr_erase_from_all_cohortsets(current, cohort);
        // Forward children to the parent.
        loop {
            let ch = {
                let dc = &self.doc.store.cohorts.get(cohort.0).dep_children;
                if dc.empty() {
                    break;
                }
                dc.back()
            };
            let dp = self.doc.store.cohorts.get(cohort.0).dep_parent;
            let parent_key = dp.unwrap_or(GlobalNumber(0));
            let (pc, cc) = (
                self.doc.cohorts.cohort_map.get(&parent_key).copied(),
                self.doc.cohorts.cohort_map.get(&GlobalNumber(ch)).copied(),
            );
            if let (Some(pc), Some(cc)) = (pc, cc) {
                self.attach_parent_child(pc, cc, true, true);
            }
            self.doc
                .store
                .cohorts
                .get_mut(cohort.0)
                .dep_children
                .erase(ch);
        }
        self.doc.store.cohorts.get_mut(cohort.0).r#type |= CT_REMOVED;
        crate::cohort::detach(&mut self.doc.store, cohort);
        let dep_self = self
            .doc
            .store
            .cohorts
            .get(cohort.0)
            .dep_self
            .map_or(0, |g| g.get());
        for &cid in self.doc.cohorts.cohort_map.values() {
            self.doc
                .store
                .cohorts
                .get_mut(cid.0)
                .dep_children
                .erase(dep_self);
        }
        let gn = self.doc.store.cohorts.get(cohort.0).global_number;
        self.doc.cohorts.cohort_map.remove(&gn);
        let ln = self.doc.store.cohorts.get(cohort.0).local_number as usize;
        self.doc
            .store
            .single_windows
            .get_mut(current.0)
            .cohorts
            .remove(ln);
        self.rr_renumber(current);

        // Window emptied (only >>> left) and not the active window → drop it.
        if self.doc.store.single_windows.get(current.0).cohorts.len() == 1
            && Some(current) != self.doc.stream.current
        {
            self.rr_retire_window(st, current);
        }
        self.doc.stream.rebuild_cohort_links(&mut self.doc.store);
    }

    // [spec:cg3:req:robustness.cross-window-actions]
    /// Take a window a removal emptied out of the stream: its `>>>` leaves every
    /// index, its text and removed cohorts pass to a neighbour, and the window
    /// is dropped from `previous`/`next`.
    ///
    /// DIVERGENCE: the C++ frees the window and its `>>>` right here, while the
    /// running rule's context frames may still name either. The port parks both
    /// in `st.retired` and frees them once the rule finishes
    /// ([`Self::rr_free_retired`]), and unlinks the window from its old
    /// neighbours so nothing reached through it walks back into the stream.
    fn rr_retire_window(&mut self, st: &mut RRState, current: SwId) {
        let empty_cohort = self.doc.store.single_windows.get(current.0).cohorts[0];
        self.rr_erase_from_all_cohortsets(current, empty_cohort);
        crate::cohort::detach(&mut self.doc.store, empty_cohort);
        let ds = self
            .doc
            .store
            .cohorts
            .get(empty_cohort.0)
            .dep_self
            .map_or(0, |g| g.get());
        for &cid in self.doc.cohorts.cohort_map.values() {
            self.doc.store.cohorts.get_mut(cid.0).dep_children.erase(ds);
        }
        let egn = self.doc.store.cohorts.get(empty_cohort.0).global_number;
        self.doc.cohorts.cohort_map.remove(&egn);
        self.doc.deps.dep_window.remove(&egn);
        self.rr_hand_over_window(current);
        self.doc
            .store
            .single_windows
            .get_mut(current.0)
            .all_cohorts
            .clear();
        // Remove `current` from gWindow.previous / next.
        self.doc.stream.previous.retain(|&s| s != current);
        self.doc.stream.next.retain(|&s| s != current);
        self.doc
            .stream
            .rebuild_single_window_links(&mut self.doc.store);
        {
            let sw = self.doc.store.single_windows.get_mut(current.0);
            sw.previous = None;
            sw.next = None;
        }
        st.retired.push((current, empty_cohort));
    }

    /// Hand an emptied window's text and its remaining (removed) cohorts to the
    /// window before it, or failing that the one after.
    ///
    /// C++: `if (current.previous) { previous->text += current.text + text_post;
    /// previous->all_cohorts += current.all_cohorts[1..]; } else if
    /// (current.next) { next->text = text_post + next->text;
    /// next->all_cohorts.insert(begin+1, current.all_cohorts[1..]); }`
    fn rr_hand_over_window(&mut self, current: SwId) {
        let (prev, next, rest) = {
            let sw = self.doc.store.single_windows.get(current.0);
            let rest: Vec<CohortId> = sw.all_cohorts.iter().skip(1).copied().collect();
            (sw.previous, sw.next, rest)
        };
        let heir = if let Some(prev) = prev {
            let (text, text_post) = {
                let sw = self.doc.store.single_windows.get(current.0);
                (sw.text.clone(), sw.text_post.clone())
            };
            let psw = self.doc.store.single_windows.get_mut(prev.0);
            psw.text.push_str(&text);
            psw.text.push_str(&text_post);
            psw.all_cohorts.extend(rest.iter().copied());
            prev
        } else if let Some(next) = next {
            let text_post = self
                .doc
                .store
                .single_windows
                .get(current.0)
                .text_post
                .clone();
            let nsw = self.doc.store.single_windows.get_mut(next.0);
            let mut t = text_post;
            t.push_str(&nsw.text);
            nsw.text = t;
            let at = 1.min(nsw.all_cohorts.len());
            nsw.all_cohorts.splice(at..at, rest.iter().copied());
            next
        } else {
            return;
        };
        // C++ leaves these cohorts' `parent` dangling at the pooled (cleared:
        // parent=nullptr) window, making their eventual teardown map-erase a
        // no-op; re-seat the id so the arena deref stays valid — same
        // observable behavior (their cohort_map entries were already erased by
        // rem_cohort).
        for c in rest {
            self.doc.store.cohorts.get_mut(c.0).parent = Some(heir);
        }
    }

    // [spec:cg3:req:robustness.cross-window-actions]
    /// Free the windows [`Self::rr_retire_window`] parked during the rule that
    /// just finished, with their `>>>` cohorts. No context frame outlives the
    /// rule; `merge_with`, which does, is let go of a cohort freed here.
    pub(crate) fn rr_free_retired(&mut self, st: &mut RRState) {
        for (win, begin) in std::mem::take(&mut st.retired) {
            if self.scratch.merge_with == Some(begin) {
                self.scratch.merge_with = None;
            }
            crate::cohort::free_cohort(
                &mut self.doc.store,
                Some((&mut self.doc.cohorts, &mut self.doc.deps)),
                Some(begin),
            );
            crate::single_window::free_swindow(
                &mut self.doc.store,
                &mut self.doc.cohorts,
                &mut self.doc.deps,
                Some(win),
            );
        }
    }

    /// Renumber `current.cohorts[i].local_number = i` (the C++ `foreach` after a
    /// `cohorts.erase(...)`).
    pub(crate) fn rr_renumber(&mut self, current: SwId) {
        let n = self.doc.store.single_windows.get(current.0).cohorts.len();
        for k in 0..n {
            let cid = self.doc.store.single_windows.get(current.0).cohorts[k];
            self.doc.store.cohorts.get_mut(cid.0).local_number = ui32(k);
        }
    }

    /// Snapshot the global `variables` map's live `(key, value)` entries in slot
    /// order (the C++ `for (auto& kv : variables)` iteration). Lets the REMVARIABLE
    /// branch scan while mutating `self`.
    pub(crate) fn variables_entries(&self) -> Vec<(u32, u32)> {
        self.doc.variables.iter().copied().collect()
    }

    /// C++ `getTagList(*set).front()`-style first-tag helper with varstring
    /// resolution — returns the first tag of a set's expanded tag list, varstring-
    /// generated. Used by JUMP / SETVARIABLE.
    pub(crate) fn rr_first_taglist_tag(
        &mut self,
        set: SetId,
    ) -> Result<Option<TagId>, crate::error::RunError> {
        let list = self.get_tag_list_of_set(set, false);
        let Some(first) = list.first().copied() else {
            return Ok(None);
        };
        let ttype = self.grammar.tag_type(first);
        if ttype.intersects(T_VARSTRING) {
            Ok(Some(self.generate_varstring_tag_id(first)?))
        } else {
            Ok(Some(first))
        }
    }
}
