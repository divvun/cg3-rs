//! `GrammarApplicator` — the reading/cohort callbacks (the C++ RuleCallback bodies) and the per-rule-type actions.
//!
//! Split out of the wave-2 monolithic `run_rules.rs` (wave 4, w4-file-split-fmt).

use crate::arena::{CohortId, CtxId, ReadingId, RuleId, SetId, TagId};
use crate::cohort::CohortSet;
use crate::contextual_test::TestRef;
use crate::inlines::insert_if_exists;
use crate::reading::ReadingList;
use crate::rule::{
    RF_AFTER, RF_ALLOWCROSS, RF_ALLOWLOOP, RF_DELAYED, RF_IGNORED, RF_NEAREST, RF_OUTPUT,
    RF_REPEAT, RF_REVERSE, RF_SAFE, RF_UNMAPLAST, RF_UNSAFE,
};
use crate::strings::Keywords::{self};
use crate::tag::{T_BASEFORM, T_MAPPING, T_SPECIAL, T_VARSTRING, T_WORDFORM, TagList};
use crate::types::TagHash;

// C++ anonymous `enum { RV_NOTHING = 1, RV_SOMETHING = 2, RV_DELIMITED = 4,
// RV_TRACERULE = 8 };` — the return-value bit flags of runRulesOnSingleWindow.

use super::*;

/// Snapshot of the active context frame's unification stores (`unif_tags`,
/// `unif_sets`) taken before a dependency/relation candidate test.
struct UnifSnapshot {
    tags: Option<(usize, crate::grammar_applicator::UnifTags)>,
    sets: Option<(usize, crate::grammar_applicator::UnifSets)>,
}

impl crate::grammar_applicator::Engine<'_> {
    /// The varstring-expanded first tag of an optional taglist set — the
    /// `maplist` / `sublist` shape JUMP and SETVARIABLE both read off a rule.
    fn rr_first_tag_of(
        &mut self,
        set: Option<SetId>,
    ) -> Result<Option<TagId>, crate::error::RunError> {
        match set {
            Some(s) => self.rr_first_taglist_tag(s),
            None => Ok(None),
        }
    }

    /// REMVARIABLE's lookup: the key of the first variable `tag` names. A regex
    /// or case-insensitive tag scans the variable table; anything else is an
    /// exact hash hit.
    fn rr_find_variable(&mut self, tag: TagId) -> Option<u32> {
        let ttype = self.grammar.tag_type(tag);
        let thash = self.grammar.single_tags_list.get(tag.0).hash;
        let scan = |e: &mut Self, icase: bool| {
            let tagv = e.grammar.single_tags_list.view(e.core, tag.0);
            let vars: Vec<(u32, u32)> = e.variables_entries();
            vars.into_iter().map(|(k, _)| k).find(|&k| {
                if icase {
                    e.does_tag_match_icase(k, &tagv, false) != 0
                } else {
                    e.does_tag_match_regexp(k, &tagv, false) != 0
                }
            })
        };
        if ttype.intersects(crate::tag::T_REGEXP) {
            scan(self, false)
        } else if ttype.intersects(crate::tag::T_CASE_INSENSITIVE) {
            scan(self, true)
        } else if self.doc.variables.find(thash.get()) != self.doc.variables.end() {
            Some(thash.get())
        } else {
            None
        }
    }

    // [spec:cg3:def:grammar-applicator-run-rules.cg3.grammar-applicator.run-single-rule-fn+2]
    // [spec:cg3:sem:grammar-applicator-run-rules.cg3.grammar-applicator.run-single-rule-fn+4]
    // [spec:cg3:def:grammar-applicator.cg3.grammar-applicator.run-single-rule-fn+1]
    // [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.run-single-rule-fn+3]
    // [spec:cg3:req:robustness.refused-readings]
    // [spec:cg3:req:robustness.affected-cohorts]
    // [spec:cg3:req:robustness.shared-readings+2]
    /// C++ `cohort_cb` lambda of `runRulesOnSingleWindow` — the per-cohort action
    /// invoked once after all matched readings have been through `reading_cb`.
    /// Dispatches SELECT/REMOVE finalisation, IFF, JUMP, REM/SETVARIABLE, DELIMIT,
    /// EXTERNAL, and REMCOHORT. `&mut RRState` carries the mutable rule-loop state.
    pub(crate) fn cohort_cb_dispatch(
        &mut self,
        st: &mut RRState,
    ) -> Result<(), crate::error::RunError> {
        // C++ clears index_ruleCohort_no in each mutating action; every
        // action a rule runs clears it here.
        self.scratch.forget_tried_pairs();
        let rule = st.rule;
        let rtype = self.grammar.rule_by_number.get(rule.0).r#type;
        let rflags = self.grammar.rule_by_number.get(rule.0).flags;
        let rnumber = self.grammar.rule_by_number.get(rule.0).number;

        if matches!(rtype, KSelect | KRemove | KIff) {
            let queues = std::mem::take(&mut st.queues);
            for queue in queues {
                self.rr_act_on_queue(st, queue)?;
            }
        } else if rtype == KJump {
            let maplist = self.grammar.rule_by_number.get(rule.0).maplist;
            if let Some(to) = self.rr_first_tag_of(maplist)? {
                let to_hash = self.grammar.single_tags_list.get(to.0).hash;
                let anchor = self.grammar.anchors.find(to_hash.get());
                if anchor == self.grammar.anchors.end() {
                    // Warning: JUMP could not find anchor (I/O omitted).
                } else {
                    let dest = anchor.get().1;
                    let lb = st.intersects.lower_bound(dest);
                    st.iter_val = if lb == st.intersects.end() {
                        st.iter_val
                    } else {
                        lb.value()
                    };
                    self.scratch.finish_cohort_loop = false;
                    st.should_repeat = true;
                }
            }
        } else if rtype == KRemvariable {
            let maplist = self.grammar.rule_by_number.get(rule.0).maplist;
            if let Some(ml) = maplist {
                let names = self.get_tag_list_of_set(ml, false);
                let current = st.current;
                for tag0 in names {
                    let mut tag = tag0;
                    let ttype = self.grammar.tag_type(tag);
                    if ttype.intersects(T_VARSTRING) {
                        tag = self.generate_varstring_tag_id(tag)?;
                    }
                    if let Some(key) = self.rr_find_variable(tag) {
                        if rflags.intersects(RF_OUTPUT) {
                            self.doc
                                .store
                                .single_windows
                                .get_mut(current.0)
                                .variables_output
                                .insert(key);
                        }
                        self.doc.variables.erase(key);
                    }
                }
            }
        } else if rtype == KSetvariable {
            let maplist = self.grammar.rule_by_number.get(rule.0).maplist;
            let sublist = self.grammar.rule_by_number.get(rule.0).sublist;
            let name = self.rr_first_tag_of(maplist)?;
            let value = self.rr_first_tag_of(sublist)?;
            if let (Some(name), Some(value)) = (name, value) {
                let nh = self.grammar.single_tags_list.get(name.0).hash;
                let vh = self.grammar.single_tags_list.get(value.0).hash;
                // C++ `variables[nh] = vh` overwrites; flat `insert()` does not.
                *self.doc.variables.index_or_insert(nh.get()) = vh.get();
                if rflags.intersects(RF_OUTPUT) {
                    self.doc
                        .store
                        .single_windows
                        .get_mut(st.current.0)
                        .variables_output
                        .insert(nh.get());
                }
            }
        } else if rtype == KDelimit {
            self.rr_delimit(st)?;
        } else if rtype == KExternalOnce || rtype == KExternalAlways {
            let current = st.current;
            let rline = self.grammar.rule_by_number.get(rule.0).line;
            if rtype == KExternalOnce {
                // .insert(...).second — true iff newly inserted.
                if !self
                    .doc
                    .store
                    .single_windows
                    .get_mut(current.0)
                    .hit_external
                    .insert(rline)
                    .1
                {
                    return Ok(());
                }
            }
            // auto ei = externals.find(rule->varname); if miss, spawn the child
            // and handshake the protocol revision. C++ holds `Process&` into the
            // map; the port lifts the Process out of self.doc.externals (and the
            // store out of self) for the duration of the round-trip to satisfy
            // the borrow checker, then restores both.
            let varname = self.grammar.rule_by_number.get(rule.0).varname;
            let mut es = match self.doc.externals.remove(&varname) {
                Some(es) => es,
                None => self.start_external(varname, rline)?,
            };
            // pipeOutSingleWindow(current, ei->second);
            // pipeInSingleWindow(current, ei->second);
            self.pipe_out_single_window(current, &mut es);
            self.pipe_in_single_window(current, &mut es)?;
            self.doc.externals.insert(varname, es);

            self.index_single_window(current);
            st.readings_changed = true;
            st.intersects = self
                .doc
                .store
                .single_windows
                .get(current.0)
                .valid_rules
                .intersect(&st.rules);
            let lb = st.intersects.find(rnumber);
            st.iter_val = if lb == st.intersects.end() {
                st.iter_val
            } else {
                lb.value()
            };
            self.scratch.reset_cohorts_for_loop = true;
        } else if rtype == KRemcohort {
            self.rr_remcohort(st, rule, rflags, rnumber)?;
        }
        Ok(())
    }

    // [spec:cg3:req:embed.external-run]
    /// Starts the program the `EXTERNAL` rule on `line` names by the tag
    /// `varname`, and handshakes the protocol revision, when this run may
    /// start programs at all.
    fn start_external(
        &self,
        varname: u32,
        line: u32,
    ) -> Result<crate::process::Process, crate::error::RunError> {
        // C++ `src/version.hpp`: constexpr uint32_t CG3_EXTERNAL_PROTOCOL = 7226;
        const CG3_EXTERNAL_PROTOCOL: u32 = 7226;

        // Tag* ext = grammar->single_tags.find(rule->varname)->second;
        // The C++ converts the tag text to UTF-8 into a fixed buffer,
        // truncating at CG3_BUFFER_SIZE-1; the tag text is used directly
        // here, untruncated.
        let ext_tid = {
            let it = self.grammar.single_tags().find(varname);
            it.get().1
        };
        let cmd = self.grammar.single_tags_list.get(ext_tid.0).tag.clone();
        if !self.cfg.allow_external {
            return Err(crate::error::RunError::ExternalRefused {
                line,
                command: cmd.to_string(),
            });
        }

        // Process& es = externals[rule->varname]; es.start(...);
        // writeRaw(es, CG3_EXTERNAL_PROTOCOL); — a throw is caught as
        // "Error: External on line %u resulted in error: %s" + CG3Quit(1).
        let mut es = crate::process::Process::new();
        es.start(&cmd)
            .map_err(|source| crate::error::RunError::ExternalStart { line, source })?;
        // writeRaw(es, CG3_EXTERNAL_PROTOCOL) — raw host-order u32.
        es.write(&CG3_EXTERNAL_PROTOCOL.to_ne_bytes(), 4)
            .map_err(|source| crate::error::RunError::ExternalWrite { line, source })?;
        Ok(es)
    }

    // [spec:cg3:req:robustness.cross-window-actions]
    // [spec:cg3:req:robustness.attached-cohort-rules]
    /// K_DELIMIT: split each matched apply-to cohort's own window after that
    /// cohort, in first-match order.
    ///
    /// DIVERGENCE: the C++ splits the current window at the last matched
    /// reading's cohort position whichever window the cohort is in, and splits
    /// after a `>>>` — leaving an empty window and moving every cohort to a
    /// new one, where the same rule fires again without end. The port splits
    /// each affected cohort's own window, and does nothing for a `>>>` or a
    /// cohort that is not where its position says (removed, enclosed).
    fn rr_delimit(&mut self, st: &mut RRState) -> Result<(), crate::error::RunError> {
        let targets = std::mem::take(&mut st.cohort_targets);
        for cohort in targets {
            let Some(win) = self.rr_removable_window(cohort) else {
                continue;
            };
            let ln = self.doc.store.cohorts.get(cohort.0).local_number;
            if (self.doc.store.single_windows.get(win.0).cohorts.len() as u32) > ln + 1 {
                self.delimit_at(win, cohort)?;
                st.delimited = true;
                st.readings_changed = true;
            }
        }
        Ok(())
    }

    // [spec:cg3:req:robustness.cross-window-actions]
    // [spec:cg3:req:robustness.enclosures]
    // [spec:cg3:req:robustness.attached-cohort-rules]
    /// K_REMCOHORT: remove (or, `IGNORED`, ignore) each matched apply-to
    /// cohort's subtree in that cohort's own window, re-add `<<<` to the
    /// window's new last cohort, and request a cohort-loop reset.
    ///
    /// DIVERGENCE: the C++ acts only on the last matched reading's cohort,
    /// collects/removes/renumbers in the current window whichever window the
    /// cohort is in, and removes a `>>>` or an enclosed cohort at a stale
    /// position. The port acts on each distinct affected cohort in its own
    /// window and skips any cohort it cannot take out of it
    /// ([`Self::rr_removable_window`]).
    fn rr_remcohort(
        &mut self,
        st: &mut RRState,
        rule: RuleId,
        rflags: crate::rule::RuleFlags,
        rnumber: u32,
    ) -> Result<(), crate::error::RunError> {
        let targets = std::mem::take(&mut st.cohort_targets);
        let mut changed = false;
        for apply in targets {
            let Some(win) = self.rr_removable_window(apply) else {
                continue;
            };
            if rflags.intersects(RF_IGNORED) {
                let childset1 = self.grammar.rule_by_number.get(rule.0).childset1.get();
                let mut cohorts = CohortSet::new();
                self.rr_collect_subtree(win, &mut cohorts, apply, childset1)?;
                for c in cohorts.iter_rev().copied().collect::<Vec<_>>() {
                    if self.rr_removable_window(c).is_some() {
                        self.rr_ignore_cohort(rnumber, c);
                    }
                }
                self.rr_reindex(win);
                self.reflow_dependency_window(0);
            } else {
                self.rr_rem_cohort(st, rnumber, apply);
            }
            // If we removed the last cohort, add <<< to the new last cohort.
            let apply_front = self.doc.store.cohorts.get(apply.0).readings[0];
            let has_endtag = {
                let r = self.doc.store.readings.get(apply_front.0);
                r.tags.find(self.cfg.endtag.get()) != r.tags.end()
            };
            if has_endtag && self.rr_in_stream(win) {
                #[expect(
                    clippy::unwrap_used,
                    reason = "a window in the stream keeps its >>> cohort (robustness.enclosures), so its cohort list is never empty"
                )]
                let back = *self
                    .doc
                    .store
                    .single_windows
                    .get(win.0)
                    .cohorts
                    .last()
                    .unwrap();
                self.rr_move_endtag(st, rnumber, None, back)?;
            }
            changed = true;
        }
        if changed {
            st.readings_changed = true;
            self.scratch.reset_cohorts_for_loop = true;
        }
        Ok(())
    }

    // [spec:cg3:req:robustness.protect]
    /// Whether `reading` (or its target sub-reading under `rsub_reading`) is
    /// protected (`immutable`).
    fn rr_is_protected(&mut self, reading: ReadingId, rsub_reading: i32) -> bool {
        if self.doc.store.readings.get(reading.0).immutable {
            return true;
        }
        rsub_reading != 0
            && self
                .get_sub_reading(reading, rsub_reading)
                .is_some_and(|sr| self.doc.store.readings.get(sr.0).immutable)
    }

    // [spec:cg3:req:robustness.protect]
    /// Whether an attaching rule's apply-to reading is protected and the rule
    /// is one that targets a reading for removal or modification.
    fn rr_apply_to_blocked_by_protect(&self, rtype: Keywords) -> bool {
        if !matches!(
            rtype,
            KSelect
                | KRemove
                | KIff
                | KProtect
                | KUnmap
                | KAdd
                | KMap
                | KReplace
                | KSubstitute
                | KCopy
        ) {
            return false;
        }
        let on = self.get_apply_to();
        on.reading
            .is_some_and(|r| self.doc.store.readings.get(r.0).immutable)
            || on
                .subreading
                .is_some_and(|sr| self.doc.store.readings.get(sr.0).immutable)
    }

    // [spec:cg3:def:grammar-applicator-run-rules.cg3.grammar-applicator.run-single-rule-fn+2]
    // [spec:cg3:sem:grammar-applicator-run-rules.cg3.grammar-applicator.run-single-rule-fn+4]
    // [spec:cg3:def:grammar-applicator.cg3.grammar-applicator.run-single-rule-fn+1]
    // [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.run-single-rule-fn+3]
    // [spec:cg3:req:robustness.attachments]
    // [spec:cg3:req:robustness.protect]
    // [spec:cg3:req:robustness.accepted-grammars-run]
    /// C++ `reading_cb` lambda of `runRulesOnSingleWindow` — the per-matched-reading
    /// action. Dispatches every reading-level rule type. `&mut RRState` carries the
    /// mutable rule-loop state (`removed`/`selected`/`intersects`/`iter_val`/…).
    ///
    /// The heavier window-restructuring types (ADDCOHORT, SPLITCOHORT, MERGECOHORTS,
    /// COPYCOHORT, MOVE/SWITCH, the dependency/relation family) are delegated to
    /// `rr_*` helper methods so this dispatcher stays a readable jump table.
    #[expect(
        clippy::unwrap_used,
        reason = "a reading action runs under the frame run_single_rule_body pushes, whose target sub-reading it sets; match_set sets attach_to's sub-reading with its cohort, and rr_dep_relation's bare attach_to cohort ends the reading loop"
    )]
    pub(crate) fn reading_cb_dispatch(
        &mut self,
        st: &mut RRState,
    ) -> Result<(), crate::error::RunError> {
        // C++ clears index_ruleCohort_no in each mutating action; every
        // action a rule runs clears it here.
        self.scratch.forget_tried_pairs();
        let rule = st.rule;
        let (rtype, rflags, rnumber, rsub_reading) = {
            let r = self.grammar.rule_by_number.get(rule.0);
            (r.r#type, r.flags, r.number, r.sub_reading)
        };
        if self.rr_apply_to_blocked_by_protect(rtype) {
            return Ok(());
        }

        // DIVERGENCE: the C++ asks the apply-to reading whether IFF's tests
        // held, which an attaching test marks by that one test.
        let target = self.scratch.context_stack.last().unwrap().target.subreading;
        let tests_held = self.scratch.matched_tests.contains(&target.unwrap());
        if rtype == KSelect || (rtype == KIff && tests_held) {
            let r = self.rr_apply_to_reading(rule)?;
            let on = self.get_apply_to();
            queue_once(&mut st.queue_for(on.cohort.unwrap()).selected, r);
        } else if rtype == KRemove || rtype == KIff {
            self.rr_remove_reading(st, rtype, rflags, rnumber, rsub_reading)?;
        } else if rtype == KProtect {
            self.trace(rnumber, rsub_reading);
            self.doc
                .store
                .readings
                .get_mut(self.get_apply_to().subreading.unwrap().0)
                .immutable = true;
        } else if rtype == KUnprotect {
            self.trace(rnumber, rsub_reading);
            self.doc
                .store
                .readings
                .get_mut(self.get_apply_to().subreading.unwrap().0)
                .immutable = false;
        } else if rtype == KUnmap {
            let sr = self.get_apply_to().subreading.unwrap();
            if self.unmap_reading(sr, rnumber) {
                st.readings_changed = true;
            }
        } else {
            self.reading_cb_rest(st, rule, rtype, rflags, rnumber, rsub_reading)?;
        }
        Ok(())
    }

    // [spec:cg3:req:robustness.accepted-grammars-run]
    /// REMOVE (and IFF acting as REMOVE) on one matched reading: queue it for
    /// removal, or unmap it instead when UNMAPLAST meets the last reading left.
    fn rr_remove_reading(
        &mut self,
        st: &mut RRState,
        rtype: Keywords,
        rflags: crate::rule::RuleFlags,
        rnumber: u32,
        rsub_reading: i32,
    ) -> Result<(), crate::error::RunError> {
        let on = self.get_apply_to();
        #[expect(
            clippy::unwrap_used,
            reason = "an action runs under the frame run_single_rule_body pushes, whose target cohort it sets, and get_apply_to prefers attach_to only when attach_to's cohort is set"
        )]
        let cohort = on.cohort.unwrap();
        let cohort_readings = self.doc.store.cohorts.get(cohort.0).readings.len();
        let queued = &mut st.queue_for(cohort).removed;
        if rtype == KRemove
            && rflags.intersects(RF_UNMAPLAST)
            && queued.len() + 1 == cohort_readings
            && !on.reading.is_some_and(|r| queued.contains(&r))
        {
            #[expect(
                clippy::unwrap_used,
                reason = "a reading action runs under the frame run_single_rule_body pushes, whose target sub-reading it sets; match_set sets attach_to's sub-reading with its cohort, and rr_dep_relation's bare attach_to cohort ends the reading loop"
            )]
            let sr = on.subreading.unwrap();
            if self.unmap_reading(sr, rnumber) {
                st.readings_changed = true;
            }
        } else {
            self.trace(rnumber, rsub_reading);
            let r = self.rr_apply_to_reading(st.rule)?;
            queue_once(&mut st.queue_for(cohort).removed, r);
        }
        Ok(())
    }

    // [spec:cg3:req:robustness.affected-cohorts]
    // [spec:cg3:req:robustness.shared-readings+2]
    /// SELECT, REMOVE or IFF on one of the cohorts its matched readings are in.
    ///
    /// DIVERGENCE: the C++ acts once, on the cohort of the reading matched last,
    /// with what is queued for all of them, and leaves what it does not remove
    /// queued for the next cohort the rule acts on.
    fn rr_act_on_queue(
        &mut self,
        st: &mut RRState,
        mut queue: CohortQueue,
    ) -> Result<(), crate::error::RunError> {
        let (rtype, rflags, rnumber, rsub_reading) = {
            let r = self.grammar.rule_by_number.get(st.rule.0);
            (r.r#type, r.flags, r.number, r.sub_reading)
        };
        let cohort = queue.cohort;
        let mut readings = self.doc.store.cohorts.get(cohort.0).readings.clone();
        let select = !queue.selected.is_empty();
        // A `D`, `d` or `I` context can attach to a reading in another list.
        queue.selected.retain(|r| readings.contains(r));
        queue.removed.retain(|r| readings.contains(r));

        let discarded = if select {
            if queue.selected.is_empty() {
                return Ok(());
            }
            let mut stay = ReadingList::new();
            let mut discarded = ReadingList::new();
            for &r in &readings {
                if queue.selected.contains(&r) || self.rr_is_protected(r, rsub_reading) {
                    stay.push(r);
                } else {
                    discarded.push(r);
                }
            }
            if discarded.is_empty() {
                return Ok(());
            }
            // reading_cb only ran for the readings matched, so trace them all.
            for r in readings {
                if let Some(sr) = self.get_sub_reading(r, rsub_reading) {
                    self.doc.store.readings.get_mut(sr.0).hit_by.push(rnumber);
                }
            }
            readings = stay;
            discarded
        } else {
            let mut allowed_removed = ReadingList::new();
            for r in queue.removed {
                if !self.rr_is_protected(r, rsub_reading) {
                    allowed_removed.push(r);
                }
            }
            let may_empty =
                (self.cfg.r#unsafe && !rflags.intersects(RF_SAFE)) || rflags.intersects(RF_UNSAFE);
            if rtype == KSelect
                || allowed_removed.is_empty()
                || (allowed_removed.len() == readings.len() && !may_empty)
            {
                return Ok(());
            }
            for r in allowed_removed.iter().rev() {
                if let Some(at) = readings.iter().position(|left| left == r) {
                    readings.swap_remove(at);
                }
            }
            allowed_removed
        };

        for r in &discarded {
            self.doc.store.readings.get_mut(r.0).deleted = true;
        }
        let emptied = readings.is_empty();
        let c = self.doc.store.cohorts.get_mut(cohort.0);
        c.readings = readings;
        if rflags.intersects(RF_DELAYED) {
            c.delayed.extend(discarded);
        } else if rflags.intersects(RF_IGNORED) {
            c.ignored.extend(discarded);
        } else {
            c.deleted.extend(discarded);
        }
        st.readings_changed = true;
        if emptied {
            self.init_empty_cohort(cohort)?;
        }
        Ok(())
    }

    /// The tail of [`Self::reading_cb_dispatch`] — the non-SELECT/REMOVE reading
    /// actions (ADD/MAP/RESTORE/REPLACE/SUBSTITUTE/APPEND/COPY/… and the cohort/
    /// dependency/relation families). Split out only to keep the top-level jump
    /// table small.
    fn reading_cb_rest(
        &mut self,
        st: &mut RRState,
        rule: RuleId,
        rtype: Keywords,
        rflags: crate::rule::RuleFlags,
        rnumber: u32,
        rsub_reading: i32,
    ) -> Result<(), crate::error::RunError> {
        match rtype {
            KSelect | KIff => {
                // IFF-as-select with matched tests handled in the top dispatcher;
                // reaching here means IFF with unmatched tests → no-op.
            }
            KAddcohortAfter | KAddcohortBefore => {
                self.rr_addcohort(st, rule)?;
            }
            KSplitcohort => {
                self.rr_splitcohort(st, rule)?;
            }
            KAdd | KMap => {
                self.rr_add_map(st, rule, rtype, rflags, rnumber, rsub_reading)?;
            }
            KRestore => {
                self.rr_restore(rule, rflags, rnumber, rsub_reading)?;
                self.scratch.finish_reading_loop = false;
            }
            KReplace => {
                self.rr_replace(st, rule, rnumber, rsub_reading)?;
            }
            KSubstitute => {
                self.rr_substitute(st, rule, rnumber, rsub_reading)?;
            }
            KAppend => {
                self.trace(rnumber, rsub_reading);
                self.rr_append(st, rule, rnumber)?;
                st.readings_changed = true;
                self.scratch.finish_reading_loop = false;
            }
            KCopy => {
                self.rr_copy(st, rule, rnumber, rsub_reading)?;
            }
            KMergecohorts => {
                self.rr_mergecohorts(st, rule)?;
            }
            KCopycohort => {
                self.rr_copycohort(st, rule, rnumber)?;
            }
            KSetparent | KSetchild | KAddrelation | KSetrelation | KRemrelation | KAddrelations
            | KSetrelations | KRemrelations => {
                self.rr_dep_relation(st, rule, rtype, rnumber, rsub_reading)?;
                self.scratch.finish_reading_loop = false;
            }
            KRemparent => {
                self.scratch.finish_reading_loop = false;
                self.trace(rnumber, rsub_reading);
                #[expect(
                    clippy::unwrap_used,
                    reason = "an action runs under the frame run_single_rule_body pushes, whose target cohort it sets, and get_apply_to prefers attach_to only when attach_to's cohort is set"
                )]
                let apply = self.get_apply_to().cohort.unwrap();
                self.doc.store.cohorts.get_mut(apply.0).dep_parent = None;
            }
            KSwitchparent => {
                self.scratch.finish_reading_loop = false;
                self.trace(rnumber, rsub_reading);
                self.rr_switchparent(rule)?;
            }
            KMoveAfter | KMoveBefore | KSwitch => {
                self.scratch.finish_reading_loop = false;
                self.rr_move_switch(st, rule, rtype, rnumber)?;
            }
            KWith => {
                self.trace(rnumber, rsub_reading);
                self.rr_with(st, rule, rflags)?;
            }
            KDelimit => {
                self.trace(rnumber, rsub_reading);
                #[expect(
                    clippy::unwrap_used,
                    reason = "an action runs under the frame run_single_rule_body pushes, whose target cohort it sets, and get_apply_to prefers attach_to only when attach_to's cohort is set"
                )]
                let apply = self.get_apply_to().cohort.unwrap();
                queue_cohort_once(&mut st.cohort_targets, apply);
            }
            KRemcohort => {
                #[expect(
                    clippy::unwrap_used,
                    reason = "an action runs under the frame run_single_rule_body pushes, whose target cohort it sets, and get_apply_to prefers attach_to only when attach_to's cohort is set"
                )]
                let apply = self.get_apply_to().cohort.unwrap();
                queue_cohort_once(&mut st.cohort_targets, apply);
            }
            _ => {
                self.trace(rnumber, rsub_reading);
            }
        }
        Ok(())
    }

    /// `getTagList(*rule->maplist, theTags)` with `T_VSTR` pre-varstringify, then
    /// full varstringify per tag — the C++ prologue shared by ADDCOHORT/APPEND/
    /// SPLITCOHORT/COPYCOHORT. Returns the expanded, varstring-resolved tag list.
    pub(crate) fn rr_maplist_tags(
        &mut self,
        rule: RuleId,
    ) -> Result<TagList, crate::error::RunError> {
        let maplist = self.grammar.rule_by_number.get(rule.0).maplist;
        let mut out = TagList::new();
        if let Some(ml) = maplist {
            let raw = self.get_tag_list_of_set(ml, false);
            for &t0 in &raw {
                let t = self.expand_varstring(t0)?;
                out.push(t);
            }
        }
        Ok(out)
    }

    // [spec:cg3:req:robustness.accepted-grammars-run]
    /// [`rr_maplist_tags`](Self::rr_maplist_tags) for the rules that build
    /// cohorts from it — ADDCOHORT, MERGECOHORTS, SPLITCOHORT — refused as a run
    /// error unless the list opens with a wordform and every other tag follows a
    /// baseform. SPLITCOHORT starts its readings afresh at each wordform; the
    /// others carry on. The C++ reported these and quit, except for a list with
    /// no wordform at all, which it turned into a cohort it then crashed on.
    pub(crate) fn rr_cohort_maplist(
        &mut self,
        rule: RuleId,
    ) -> Result<TagList, crate::error::RunError> {
        use crate::error::RuleInapplicable::{BaseformAfterWordform, WordformFirst};
        let tags = self.rr_maplist_tags(rule)?;
        let rtype = self.grammar.rule_by_number.get(rule.0).r#type;
        let name = match rtype {
            KSplitcohort => "SPLITCOHORT",
            KMergecohorts => "MERGECOHORTS",
            _ => "ADDCOHORT",
        };
        let per_wordform = rtype == KSplitcohort;
        let (mut wordform, mut baseform) = (false, false);
        for &t in &tags {
            let ttype = self.grammar.tag_type(t);
            if ttype.intersects(T_WORDFORM) {
                wordform = true;
                baseform &= !per_wordform;
                continue;
            }
            baseform |= ttype.intersects(T_BASEFORM);
            if !wordform || !baseform {
                let why = if wordform {
                    BaseformAfterWordform { rule: name }
                } else {
                    WordformFirst { rule: name }
                };
                return Err(self.matcher().rule_inapplicable(why));
            }
        }
        if !wordform {
            return Err(self
                .matcher()
                .rule_inapplicable(WordformFirst { rule: name }));
        }
        Ok(tags)
    }

    /// K_WITH: mark TRACE, then run each sub-rule (repeating while `RF_REPEAT`),
    /// aggregating `readings_changed`. `in_nested` is toggled around the block.
    fn rr_with(
        &mut self,
        st: &mut RRState,
        rule: RuleId,
        _rflags: crate::rule::RuleFlags,
    ) -> Result<(), crate::error::RunError> {
        let prev_changed = st.readings_changed;
        let mut any_readings_changed = false;
        st.readings_changed = false;
        self.scratch.in_nested = true;
        let sub_rules: Vec<RuleId> = self.grammar.rule_by_number.get(rule.0).sub_rules.clone();
        let current = st.current;
        let cur_was = self.scratch.current_rule;
        // C++ `rule = sr` — the reading/cohort callbacks dispatch on the current
        // rule, so the nested sub-rule must be seated in the shared state too.
        let rule_was = st.rule;
        for sr in sub_rules {
            self.scratch.current_rule = Some(sr);
            st.rule = sr;
            let sr_flags = self.grammar.rule_by_number.get(sr.0).flags;
            loop {
                st.readings_changed = false;
                let result = self.run_nested_rule(current, sr, st)?;
                any_readings_changed = any_readings_changed || result || st.readings_changed;
                if !((result || st.readings_changed) && (sr_flags.intersects(RF_REPEAT))) {
                    break;
                }
            }
        }
        self.scratch.current_rule = cur_was;
        st.rule = rule_was;
        self.scratch.in_nested = false;
        st.readings_changed = prev_changed || any_readings_changed;
        Ok(())
    }

    // [spec:cg3:req:robustness.accepted-grammars-run]
    /// K_SWITCHPARENT: reparent the target cohort above its current parent (and
    /// siblings) — the per-cohort dependency rotation.
    ///
    /// DIVERGENCE: the rule only checked that the TARGET has a parent, but an
    /// attaching context makes it act on another cohort, which may have none.
    /// That cohort is left alone; the C++ dereferenced a null parent.
    fn rr_switchparent(&mut self, rule: RuleId) -> Result<(), crate::error::RunError> {
        #[expect(
            clippy::unwrap_used,
            reason = "an action runs under the frame run_single_rule_body pushes, whose target cohort it sets, and get_apply_to prefers attach_to only when attach_to's cohort is set"
        )]
        let child = self.get_apply_to().cohort.unwrap();
        let parent = self.doc.store.cohorts.get(child.0).dep_parent;
        match parent.and_then(|dp| self.doc.cohorts.cohort_map.get(&dp).copied()) {
            Some(parent) => self.rr_switch_with_parent(rule, child, parent),
            None => Ok(()),
        }
    }

    // [spec:cg3:req:robustness.accepted-grammars-run]
    /// SWITCHPARENT once `child`'s parent is known to exist: `child` takes the
    /// parent's place under the grandparent, and the parent and the siblings
    /// matching `childset1` become its children.
    fn rr_switch_with_parent(
        &mut self,
        rule: RuleId,
        child: CohortId,
        parent: CohortId,
    ) -> Result<(), crate::error::RunError> {
        let childset1 = self.grammar.rule_by_number.get(rule.0).childset1.get();
        #[expect(
            clippy::unwrap_used,
            reason = "a cohort in a window has a parent: alloc_cohort(Some(sw)) and append_cohort set it, and only cohort_clear, on free, resets it"
        )]
        let current = self.doc.store.cohorts.get(child.0).parent.unwrap();
        let parent_gn = self.doc.store.cohorts.get(parent.0).global_number;
        let grandparent_number = self.doc.store.cohorts.get(parent.0).dep_parent;
        let mut siblings: Vec<CohortId> = Vec::new();
        let cohorts = self.doc.store.single_windows.get(current.0).cohorts.clone();
        for c in cohorts {
            if self.doc.store.cohorts.get(c.0).dep_parent == Some(parent_gn)
                && self.does_set_match_cohort_normal(c, childset1, None)?
            {
                siblings.push(c);
            }
        }
        self.doc.store.cohorts.get_mut(child.0).dep_parent = None;
        self.doc.store.cohorts.get_mut(parent.0).dep_parent = None;
        for &s in &siblings {
            self.doc.store.cohorts.get_mut(s.0).dep_parent = None;
        }
        if let Some(&gp) = grandparent_number.and_then(|g| self.doc.cohorts.cohort_map.get(&g)) {
            self.attach_parent_child(gp, child, false, false);
        }
        self.attach_parent_child(child, parent, false, false);
        for s in siblings {
            self.attach_parent_child(child, s, false, false);
        }
        Ok(())
    }

    /// K_RESTORE: move readings back from `deleted`/`delayed`/`ignored` whose
    /// analysis matches `rule.maplist`.
    fn rr_restore(
        &mut self,
        rule: RuleId,
        rflags: crate::rule::RuleFlags,
        rnumber: u32,
        rsub_reading: i32,
    ) -> Result<(), crate::error::RunError> {
        #[expect(
            clippy::unwrap_used,
            reason = "an action runs under the frame run_single_rule_body pushes, whose target cohort it sets, and get_apply_to prefers attach_to only when attach_to's cohort is set"
        )]
        let cohort = self.get_apply_to().cohort.unwrap();
        let maplist_num = self
            .grammar
            .rule_by_number
            .get(rule.0)
            .maplist
            .map(|s| self.grammar.sets_list[s.0].number.get())
            .unwrap_or(0);
        let which = if rflags.intersects(RF_DELAYED) {
            0
        } else if rflags.intersects(RF_IGNORED) {
            1
        } else {
            2
        };
        let mut did_restore = false;
        let list = match which {
            0 => self.doc.store.cohorts.get(cohort.0).delayed.clone(),
            1 => self.doc.store.cohorts.get(cohort.0).ignored.clone(),
            _ => self.doc.store.cohorts.get(cohort.0).deleted.clone(),
        };
        let mut keep: ReadingList = Vec::new();
        for rid in list {
            if self.does_set_match_reading(rid, maplist_num, false, false)? {
                {
                    let r = self.doc.store.readings.get_mut(rid.0);
                    r.deleted = false;
                    r.hit_by.push(rnumber);
                }
                self.doc.store.cohorts.get_mut(cohort.0).readings.push(rid);
                did_restore = true;
            } else {
                keep.push(rid);
            }
        }
        match which {
            0 => self.doc.store.cohorts.get_mut(cohort.0).delayed = keep,
            1 => self.doc.store.cohorts.get_mut(cohort.0).ignored = keep,
            _ => self.doc.store.cohorts.get_mut(cohort.0).deleted = keep,
        }
        if did_restore {
            self.trace(rnumber, rsub_reading);
        }
        Ok(())
    }

    /// C++ `APPEND_TAGLIST_TO_READING(taglist, reading)` macro: varstringify each
    /// tag, route mapping tags to `mappings`, else `addTagToReading`, then
    /// `updateValidRules`. Re-seats `iter_val` when the rule set grew.
    fn rr_append_taglist_to_reading(
        &mut self,
        st: &mut RRState,
        rnumber: u32,
        taglist: &TagList,
        reading: ReadingId,
        mappings: &mut TagList,
    ) -> Result<(), crate::error::RunError> {
        let mapping_prefix = self.grammar.mapping_prefix;
        for &t0 in taglist {
            let tter = self.expand_varstring(t0)?;
            let ttype = self.grammar.tag_type(tter);
            let thash = self.grammar.single_tags_list.get(tter.0).hash;
            let first = self.grammar.single_tags_list.get(tter.0).tag.chars().next();
            let mut hash = thash;
            if ttype.intersects(T_MAPPING) || first == Some(mapping_prefix) {
                mappings.push(tter);
            } else {
                hash = self.add_tag_to_reading(reading, tter)?;
            }
            if self.update_valid_rules(&st.rules.clone(), &mut st.intersects, hash.get(), reading) {
                st.iter_val = rnumber;
            }
        }
        Ok(())
    }

    /// C++ `FILL_TAG_LIST(taglist)` macro: keep only the pattern tags that appear
    /// in the apply-to reading, replacing `T_SPECIAL` ones with the concrete
    /// matched tag. Operates on the apply-to subreading.
    fn rr_fill_tag_list(&mut self, taglist: &mut TagList) -> Result<(), crate::error::RunError> {
        #[expect(
            clippy::unwrap_used,
            reason = "a reading action runs under the frame run_single_rule_body pushes, whose target sub-reading it sets; match_set sets attach_to's sub-reading with its cohort, and rr_dep_relation's bare attach_to cohort ends the reading loop"
        )]
        let reading = self.get_apply_to().subreading.unwrap();
        let mut out: TagList = Vec::new();
        for &tt in taglist.iter() {
            let thash = self.grammar.single_tags_list.get(tt.0).hash;
            let ttype = self.grammar.tag_type(tt);
            let present = {
                let r = self.doc.store.readings.get(reading.0);
                r.tags.find(thash.get()) != r.tags.end()
            };
            if present {
                out.push(tt);
            } else if ttype.intersects(T_SPECIAL) {
                let tagv = self.grammar.single_tags_list.view(self.core, tt.0);
                let stag = self.does_tag_match_reading(reading, tt, &tagv, false, true)?;
                if stag != 0 {
                    out.push(self.tag_by_hash(TagHash(stag)));
                }
            }
        }
        *taglist = out;
        Ok(())
    }

    /// K_ADD / K_MAP.
    fn rr_add_map(
        &mut self,
        st: &mut RRState,
        rule: RuleId,
        rtype: Keywords,
        rflags: crate::rule::RuleFlags,
        rnumber: u32,
        rsub_reading: i32,
    ) -> Result<(), crate::error::RunError> {
        self.trace(rnumber, rsub_reading);
        #[expect(
            clippy::unwrap_used,
            reason = "a reading action runs under the frame run_single_rule_body pushes, whose target sub-reading it sets; match_set sets attach_to's sub-reading with its cohort, and rr_dep_relation's bare attach_to cohort ends the reading loop"
        )]
        let reading = self.get_apply_to().subreading.unwrap();
        let state_hash = self.doc.store.readings.get(reading.0).hash;
        self.doc.store.readings.get_mut(reading.0).noprint = false;
        let mut mappings = TagList::new();
        let maplist = self.grammar.rule_by_number.get(rule.0).maplist;
        let mut the_tags = TagList::new();
        if let Some(ml) = maplist {
            the_tags = self.get_tag_list_of_set(ml, false);
        }

        let childset1 = self.grammar.rule_by_number.get(rule.0).childset1.get();
        let mut did_insert = false;
        if childset1 != 0 {
            let mut spot_tags = self.get_tag_list_of_set_number(childset1, false);
            self.rr_fill_tag_list(&mut spot_tags)?;
            // Find the spot in reading.tags_list matching all of spot_tags.
            let tags_list = self.doc.store.readings.get(reading.0).tags_list.clone();
            let spot_hashes: Vec<u32> = spot_tags
                .iter()
                .map(|t| self.grammar.single_tags_list.get(t.0).hash.get())
                .collect();
            let mut found_at: Option<usize> = None;
            'outer_spot: for start in 0..tags_list.len() {
                for (k, &sh) in spot_hashes.iter().enumerate() {
                    if start + k >= tags_list.len() || tags_list[start + k] != sh {
                        continue 'outer_spot;
                    }
                }
                found_at = Some(start);
                break;
            }
            if let Some(mut at) = found_at {
                if rflags.intersects(RF_AFTER) {
                    at += spot_tags.len();
                }
                if at < self.doc.store.readings.get(reading.0).tags_list.len() {
                    self.rr_insert_taglist_to_reading(st, at, &the_tags, reading, &mut mappings)?;
                    did_insert = true;
                }
            }
        }
        if !did_insert {
            self.rr_append_taglist_to_reading(st, rnumber, &the_tags, reading, &mut mappings)?;
        }
        if !mappings.is_empty() {
            #[expect(
                clippy::unwrap_used,
                reason = "an action runs under the frame run_single_rule_body pushes, whose target cohort it sets, and get_apply_to prefers attach_to only when attach_to's cohort is set"
            )]
            let cohort = self.get_apply_to().cohort.unwrap();
            self.split_mappings(&mut mappings, cohort, reading, rtype == KMap)?;
        }
        if rtype == KMap {
            self.doc.store.readings.get_mut(reading.0).mapped = true;
        }
        if self.doc.store.readings.get(reading.0).hash != state_hash {
            st.readings_changed = true;
        }
        Ok(())
    }

    /// K_REPLACE: replace the reading's whole tag list (wordform + maplist tags,
    /// preserving `SUBSTITUTE`-excepted tags and re-adding the baseform).
    fn rr_replace(
        &mut self,
        st: &mut RRState,
        rule: RuleId,
        rnumber: u32,
        rsub_reading: i32,
    ) -> Result<(), crate::error::RunError> {
        #[expect(
            clippy::unwrap_used,
            reason = "a reading action runs under the frame run_single_rule_body pushes, whose target sub-reading it sets; match_set sets attach_to's sub-reading with its cohort, and rr_dep_relation's bare attach_to cohort ends the reading loop"
        )]
        let reading = self.get_apply_to().subreading.unwrap();
        #[expect(
            clippy::unwrap_used,
            reason = "an action runs under the frame run_single_rule_body pushes, whose target cohort it sets, and get_apply_to prefers attach_to only when attach_to's cohort is set"
        )]
        let cohort = self.get_apply_to().cohort.unwrap();
        let state_hash = self.doc.store.readings.get(reading.0).hash;
        self.trace(rnumber, rsub_reading);
        self.doc.store.readings.get_mut(reading.0).noprint = false;

        let mut excepts = TagList::new();
        let sublist = self.grammar.rule_by_number.get(rule.0).sublist;
        if let Some(sl) = sublist {
            let tags = self.get_tag_list_of_set(sl, false);
            self.get_tags_matching(reading, &tags, &mut excepts);
        }

        let wf_hash = {
            #[expect(
                clippy::unwrap_used,
                reason = "every cohort gets a wordform where it is made (each stream reader, the >>> cohort in run_grammar, ADDCOHORT and the splitting rules in restructure); only cohort_clear resets it"
            )]
            let wf = self.doc.store.cohorts.get(cohort.0).wordform.unwrap();
            self.grammar.single_tags_list.get(wf.0).hash
        };
        {
            let r = self.doc.store.readings.get_mut(reading.0);
            r.tags_list.clear();
            r.tags_list.push(wf_hash.get());
        }
        let bform = self
            .doc
            .store
            .readings
            .get(reading.0)
            .baseform
            .unwrap_or(TagHash(0));
        self.doc.store.readings.get_mut(reading.0).baseform = None;
        self.reflow_reading(reading)?;

        let mut mappings = TagList::new();
        let the_tags = {
            let maplist = self.grammar.rule_by_number.get(rule.0).maplist;
            match maplist {
                Some(ml) => self.get_tag_list_of_set(ml, false),
                None => TagList::new(),
            }
        };
        self.rr_append_taglist_to_reading(st, rnumber, &the_tags, reading, &mut mappings)?;
        for tter in excepts {
            self.add_tag_to_reading(reading, tter)?;
        }
        if self.doc.store.readings.get(reading.0).baseform.is_none() {
            let bf_tag = self.tag_by_hash(bform);
            self.add_tag_to_reading(reading, bf_tag)?;
        }
        if !mappings.is_empty() {
            self.split_mappings(&mut mappings, cohort, reading, true)?;
        }
        if self.doc.store.readings.get(reading.0).hash != state_hash {
            st.readings_changed = true;
        }
        Ok(())
    }

    // [spec:cg3:req:robustness.accepted-grammars-run]
    /// K_APPEND: append fresh readings (each starting at a baseform) to the cohort.
    fn rr_append(
        &mut self,
        st: &mut RRState,
        rule: RuleId,
        rnumber: u32,
    ) -> Result<(), crate::error::RunError> {
        #[expect(
            clippy::unwrap_used,
            reason = "an action runs under the frame run_single_rule_body pushes, whose target cohort it sets, and get_apply_to prefers attach_to only when attach_to's cohort is set"
        )]
        let cohort = self.get_apply_to().cohort.unwrap();
        let the_tags = self.rr_maplist_tags(rule)?;
        // Group tags into readings, each starting at a T_BASEFORM.
        let mut readings: Vec<TagList> = Vec::new();
        for tter in the_tags {
            let ttype = self.grammar.tag_type(tter);
            if ttype.intersects(T_BASEFORM) {
                readings.push(TagList::new());
            }
            let Some(reading) = readings.last_mut() else {
                let why = crate::error::RuleInapplicable::BaseformFirst { rule: "APPEND" };
                return Err(self.matcher().rule_inapplicable(why));
            };
            reading.push(tter);
        }
        #[expect(
            clippy::unwrap_used,
            reason = "every cohort gets a wordform where it is made (each stream reader, the >>> cohort in run_grammar, ADDCOHORT and the splitting rules in restructure); only cohort_clear resets it"
        )]
        let wordform = self.doc.store.cohorts.get(cohort.0).wordform.unwrap();
        for rit in readings {
            let creading = crate::reading::alloc_reading(&mut self.doc.store, Some(cohort));
            self.doc.num_readings = self.doc.num_readings.wrapping_add(1);
            let sets_any = self.grammar.sets_any.clone();
            insert_if_exists(
                &mut self.doc.store.cohorts.get_mut(cohort.0).possible_sets,
                sets_any.as_ref(),
            );
            self.add_tag_to_reading(creading, wordform)?;
            {
                let r = self.doc.store.readings.get_mut(creading.0);
                r.hit_by.push(rnumber);
                r.noprint = false;
            }
            let mut mappings = TagList::new();
            let mapping_prefix = self.grammar.mapping_prefix;
            for t0 in rit {
                let mut tter = t0;
                let mut hash = self.grammar.single_tags_list.get(tter.0).hash;
                tter = self.expand_varstring(tter)?;
                let ttype = self.grammar.tag_type(tter);
                let first = self.grammar.single_tags_list.get(tter.0).tag.chars().next();
                if ttype.intersects(T_MAPPING) || first == Some(mapping_prefix) {
                    mappings.push(tter);
                } else {
                    hash = self.add_tag_to_reading(creading, tter)?;
                }
                if self.update_valid_rules(
                    &st.rules.clone(),
                    &mut st.intersects,
                    hash.get(),
                    creading,
                ) {
                    st.iter_val = rnumber;
                }
            }
            if !mappings.is_empty() {
                self.split_mappings(&mut mappings, cohort, creading, false)?;
            }
            crate::cohort::append_reading(&mut self.doc.store, cohort, creading);
        }
        // Drop noprint readings when more than one remains.
        if self.doc.store.cohorts.get(cohort.0).readings.len() > 1 {
            let rs = self.doc.store.cohorts.get(cohort.0).readings.clone();
            let mut keep: ReadingList = Vec::new();
            for r in rs {
                if self.doc.store.readings.get(r.0).noprint {
                    let opt = Some(r);
                    crate::reading::free_reading(&mut self.doc.store, opt);
                } else {
                    keep.push(r);
                }
            }
            self.doc.store.cohorts.get_mut(cohort.0).readings = keep;
        }
        Ok(())
    }

    // [spec:cg3:req:robustness.accepted-grammars-run]
    /// K_COPY: clone the apply-to reading, then optionally strip `sublist` tags and
    /// splice in maplist tags (at a `childset1` spot or appended).
    fn rr_copy(
        &mut self,
        st: &mut RRState,
        rule: RuleId,
        rnumber: u32,
        _rsub_reading: i32,
    ) -> Result<(), crate::error::RunError> {
        #[expect(
            clippy::unwrap_used,
            reason = "an action runs under the frame run_single_rule_body pushes, whose target cohort it sets, and get_apply_to prefers attach_to only when attach_to's cohort is set"
        )]
        let cohort = self.get_apply_to().cohort.unwrap();
        let creading = self.rr_copy_reading(rule, rnumber)?;

        let mut mappings = TagList::new();
        let maplist = self.grammar.rule_by_number.get(rule.0).maplist;
        let the_tags = match maplist {
            Some(ml) => self.get_tag_list_of_set(ml, false),
            None => TagList::new(),
        };

        let childset1 = self.grammar.rule_by_number.get(rule.0).childset1.get();
        let rflags = self.grammar.rule_by_number.get(rule.0).flags;
        let mut did_insert = false;
        if childset1 != 0 {
            let mut spot_tags = self.get_tag_list_of_set_number(childset1, false);
            self.rr_fill_tag_list(&mut spot_tags)?;
            let tags_list = self.doc.store.readings.get(creading.0).tags_list.clone();
            let spot_hashes: Vec<u32> = spot_tags
                .iter()
                .map(|t| self.grammar.single_tags_list.get(t.0).hash.get())
                .collect();
            let mut at: usize = tags_list.len();
            'outer: for start in 0..tags_list.len() {
                for (k, &sh) in spot_hashes.iter().enumerate() {
                    if start + k >= tags_list.len() || tags_list[start + k] != sh {
                        continue 'outer;
                    }
                }
                at = start;
                break;
            }
            if rflags.intersects(RF_AFTER) {
                let mut cnt = 0;
                while at < self.doc.store.readings.get(creading.0).tags_list.len()
                    && cnt != spot_tags.len()
                {
                    at += 1;
                    cnt += 1;
                }
            }
            if at < self.doc.store.readings.get(creading.0).tags_list.len() {
                self.rr_insert_taglist_to_reading(st, at, &the_tags, creading, &mut mappings)?;
                did_insert = true;
            }
        }
        if !did_insert {
            self.rr_append_taglist_to_reading(st, rnumber, &the_tags, creading, &mut mappings)?;
        }
        if !mappings.is_empty() {
            self.split_mappings(&mut mappings, cohort, creading, true)?;
        }
        st.readings_changed = true;
        self.reflow_reading(creading)?;
        Ok(())
    }

    // [spec:cg3:req:robustness.accepted-grammars-run]
    /// COPY's first half: clone the apply-to reading into a fresh reading of its
    /// cohort, traced and hit by the rule, with the `sublist` tags (and the tags
    /// matching them) stripped from the whole sub-reading chain.
    fn rr_copy_reading(
        &mut self,
        rule: RuleId,
        rnumber: u32,
    ) -> Result<ReadingId, crate::error::RunError> {
        #[expect(
            clippy::unwrap_used,
            reason = "an action runs under the frame run_single_rule_body pushes, whose target cohort it sets, and get_apply_to prefers attach_to only when attach_to's cohort is set"
        )]
        let cohort = self.get_apply_to().cohort.unwrap();
        let src = self.rr_apply_to_reading(rule)?;
        // C++ `allocateAppendReading(*get_apply_to().reading)` — exactly ONE
        // copy-construction (number + 100, one deep clone of the next chain).
        let src_snapshot = self.clone_reading_value(src);
        let creading =
            crate::cohort::allocate_append_reading_copy(&mut self.doc.store, cohort, &src_snapshot);
        self.doc.num_readings = self.doc.num_readings.wrapping_add(1);
        self.trace_reading(creading, rnumber);
        {
            let r = self.doc.store.readings.get_mut(creading.0);
            r.hit_by.push(rnumber);
            r.noprint = false;
        }

        let sublist = self.grammar.rule_by_number.get(rule.0).sublist;
        if let Some(sl) = sublist {
            let tags = self.get_tag_list_of_set(sl, false);
            let mut excepts = TagList::new();
            self.get_tags_matching(creading, &tags, &mut excepts);
            excepts.extend(tags.iter().copied());
            let mut rc = Some(creading);
            while let Some(r) = rc {
                for &tter in &excepts {
                    self.del_tag_from_reading(r, tter);
                }
                rc = self.doc.store.readings.get(r.0).next;
            }
        }
        Ok(creading)
    }

    // [spec:cg3:req:robustness.accepted-grammars-run]
    /// The reading head SELECT, REMOVE and COPY act on. There is none when an
    /// attaching context matched the cohort's wordform-line tags, which belong
    /// to no reading: that is a run error naming the rule.
    ///
    /// DIVERGENCE: the C++ went on with a null reading and crashed.
    fn rr_apply_to_reading(&mut self, rule: RuleId) -> Result<ReadingId, crate::error::RunError> {
        if let Some(r) = self.get_apply_to().reading {
            return Ok(r);
        }
        let rtype = self.grammar.rule_by_number.get(rule.0).r#type;
        let why = crate::error::RuleInapplicable::AttachedToWordformTags {
            rule: crate::strings::KEYWORDS_STR[rtype as usize],
        };
        Err(self.matcher().rule_inapplicable(why))
    }

    /// `TRACE` variant that pushes `rnumber` onto a specific reading's `hit_by`
    /// (the C++ COPY branch traces `cReading`, not the apply-to). Handles the
    /// GSR_ANY whole-reading push too.
    fn trace_reading(&mut self, reading: ReadingId, rnumber: u32) {
        self.doc
            .store
            .readings
            .get_mut(reading.0)
            .hit_by
            .push(rnumber);
    }

    /// K_SUBSTITUTE: remove the `sublist` tags from the subreading (marking the
    /// spot with `substtag`) then splice in the `maplist` tags at that spot.
    /// Faithful port of the substitute action (append-any special-cased).
    fn rr_substitute(
        &mut self,
        st: &mut RRState,
        rule: RuleId,
        rnumber: u32,
        rsub_reading: i32,
    ) -> Result<(), crate::error::RunError> {
        #[expect(
            clippy::unwrap_used,
            reason = "an action runs under the frame run_single_rule_body pushes, whose target cohort it sets, and get_apply_to prefers attach_to only when attach_to's cohort is set"
        )]
        let cohort = self.get_apply_to().cohort.unwrap();
        #[expect(
            clippy::unwrap_used,
            reason = "a reading action runs under the frame run_single_rule_body pushes, whose target sub-reading it sets; match_set sets attach_to's sub-reading with its cohort, and rr_dep_relation's bare attach_to cohort ends the reading loop"
        )]
        let sr = self.get_apply_to().subreading.unwrap();
        let state_hash = self.doc.store.readings.get(sr.0).hash;
        let sublist = self.grammar.rule_by_number.get(rule.0).sublist;
        let mut the_tags = match sublist {
            Some(sl) => self.get_tag_list_of_set(sl, false),
            None => TagList::new(),
        };
        let appending = the_tags.len() == 1
            && self
                .grammar
                .single_tags_list
                .get(the_tags[0].0)
                .comparison_hash
                == self.grammar.tag_any;

        // FILL_TAG_LIST equivalent on the subreading.
        self.rr_fill_tag_list_of(sr, &mut the_tags)?;
        let the_hashes: Vec<u32> = the_tags
            .iter()
            .map(|t| self.grammar.single_tags_list.get(t.0).hash.get())
            .collect();
        let substtag = self.cfg.substtag.get();

        let mut tpos: usize = usize::MAX;
        let mut plain = true;
        let mut i = 0usize;
        while i < self.doc.store.readings.get(sr.0).tags_list.len() {
            let remter = self.doc.store.readings.get(sr.0).tags_list[i];
            if plain && !the_hashes.is_empty() && remter == the_hashes[0] {
                if self.doc.store.readings.get(sr.0).baseform == Some(TagHash(remter)) {
                    self.doc.store.readings.get_mut(sr.0).baseform = None;
                }
                self.doc.store.readings.get_mut(sr.0).tags_list[i] = substtag;
                tpos = i;
                let mut j = 1usize;
                while j < the_hashes.len() && i < self.doc.store.readings.get(sr.0).tags_list.len()
                {
                    let cur = self.doc.store.readings.get(sr.0).tags_list[i];
                    let tter = the_hashes[j];
                    if cur != tter {
                        plain = false;
                        break;
                    }
                    self.doc.store.readings.get_mut(sr.0).tags_list.remove(i);
                    self.doc.store.readings.get_mut(sr.0).tags.erase(tter);
                    if self.doc.store.readings.get(sr.0).baseform == Some(TagHash(tter)) {
                        self.doc.store.readings.get_mut(sr.0).baseform = None;
                    }
                    j += 1;
                }
                continue;
            }
            for &th in &the_hashes {
                if remter != th {
                    continue;
                }
                tpos = i;
                self.doc.store.readings.get_mut(sr.0).tags_list[i] = substtag;
                self.doc.store.readings.get_mut(sr.0).tags.erase(th);
                if self.doc.store.readings.get(sr.0).baseform == Some(TagHash(th)) {
                    self.doc.store.readings.get_mut(sr.0).baseform = None;
                }
            }
            i += 1;
        }

        if appending {
            self.doc
                .store
                .readings
                .get_mut(sr.0)
                .tags_list
                .push(substtag);
            tpos = self.doc.store.readings.get(sr.0).tags_list.len();
            self.reflow_reading(sr)?;
        }

        if tpos != usize::MAX {
            if !plain {
                let mut k = 0usize;
                while k < self.doc.store.readings.get(sr.0).tags_list.len() && k < tpos {
                    if self.doc.store.readings.get(sr.0).tags_list[k] == substtag {
                        self.doc.store.readings.get_mut(sr.0).tags_list.remove(k);
                        tpos -= 1;
                    } else {
                        k += 1;
                    }
                }
            }
            self.trace(rnumber, rsub_reading);
            self.doc.store.readings.get_mut(sr.0).noprint = false;
            // C++ clamps then increments tpos here (`if (tpos >= size()) tpos =
            // size() - 1; ++tpos;`) but both stores are dead: every read below
            // happens after the `tpos = idx` reassignment in the splice loop.
            let mut mappings = TagList::new();
            let maplist = self.grammar.rule_by_number.get(rule.0).maplist;
            let map_tags = match maplist {
                Some(ml) => self.get_tag_list_of_set(ml, false),
                None => TagList::new(),
            };
            let mut wf: Option<TagId> = None;
            let mapping_prefix = self.grammar.mapping_prefix;
            let mut idx = 0usize;
            while idx < self.doc.store.readings.get(sr.0).tags_list.len() {
                if self.doc.store.readings.get(sr.0).tags_list[idx] == substtag {
                    self.doc.store.readings.get_mut(sr.0).tags_list.remove(idx);
                    tpos = idx;
                    for t0 in &map_tags {
                        let mut tag = *t0;
                        if self.grammar.tag_type(tag).intersects(T_VARSTRING) {
                            tag = self.generate_varstring_tag_id(tag)?;
                        }
                        let thash = self.grammar.single_tags_list.get(tag.0).hash;
                        let ttype = self.grammar.tag_type(tag);
                        let first = self.grammar.single_tags_list.get(tag.0).tag.chars().next();
                        if thash.get() == self.grammar.tag_any {
                            break;
                        }
                        if ttype.intersects(T_MAPPING) || first == Some(mapping_prefix) {
                            mappings.push(tag);
                        } else {
                            if ttype.intersects(T_WORDFORM) {
                                wf = Some(tag);
                            }
                            self.doc
                                .store
                                .readings
                                .get_mut(sr.0)
                                .tags_list
                                .insert(tpos, thash.get());
                            tpos += 1;
                        }
                        if self.update_valid_rules(
                            &st.rules.clone(),
                            &mut st.intersects,
                            thash.get(),
                            sr,
                        ) {
                            st.iter_val = rnumber;
                        }
                    }
                } else {
                    idx += 1;
                }
            }
            self.reflow_reading(sr)?;
            if !mappings.is_empty() {
                self.split_mappings(&mut mappings, cohort, sr, true)?;
            }
            // Wordform swap across the parent's readings (rare path).
            #[expect(
                clippy::unwrap_used,
                reason = "a reading or sub-reading belongs to a cohort: readers and rules allocate one with alloc_reading(Some(cohort)) or copy one that was"
            )]
            let parent = self.doc.store.readings.get(sr.0).parent.unwrap();
            let parent_wf = self.doc.store.cohorts.get(parent.0).wordform;
            if let Some(wf) = wf
                && Some(wf) != parent_wf
            {
                #[expect(
                    clippy::unwrap_used,
                    reason = "every cohort gets a wordform where it is made (each stream reader, the >>> cohort in run_grammar, ADDCOHORT and the splitting rules in restructure); only cohort_clear resets it"
                )]
                let pwf = parent_wf.unwrap();
                for list_kind in 0..3 {
                    let rs = match list_kind {
                        0 => self.doc.store.cohorts.get(parent.0).readings.clone(),
                        1 => self.doc.store.cohorts.get(parent.0).deleted.clone(),
                        _ => self.doc.store.cohorts.get(parent.0).delayed.clone(),
                    };
                    for r in rs {
                        self.del_tag_from_reading(r, pwf);
                        self.add_tag_to_reading(r, wf)?;
                    }
                }
                self.doc.store.cohorts.get_mut(parent.0).wordform = Some(wf);
                let wf_rules = self.grammar.wf_rules.clone();
                let current = st.current;
                for r in wf_rules {
                    let rw = self.grammar.rule_by_number.get(r.0).wordform;
                    let rn = self.grammar.rule_by_number.get(r.0).number;
                    let cs = crate::grammar_applicator::CsRef::Window {
                        sw: current,
                        rule: rn,
                    };
                    if self.does_wordforms_match(Some(wf), rw) {
                        self.cohortset_insert_at(cs, cohort);
                        st.intersects.insert(rn);
                    } else {
                        self.cohortset_erase_at(cs, cohort);
                    }
                }
                let wf_hash = self.grammar.single_tags_list.get(wf.0).hash;
                self.update_valid_rules(&st.rules.clone(), &mut st.intersects, wf_hash.get(), sr);
                st.iter_val = rnumber;
            }
        }
        if self.doc.store.readings.get(sr.0).hash != state_hash {
            st.readings_changed = true;
        }
        Ok(())
    }

    /// FILL_TAG_LIST on an explicit reading (not the apply-to) — used by
    /// SUBSTITUTE which operates on `get_apply_to().subreading`.
    fn rr_fill_tag_list_of(
        &mut self,
        reading: ReadingId,
        taglist: &mut TagList,
    ) -> Result<(), crate::error::RunError> {
        let mut out: TagList = Vec::new();
        for &tt in taglist.iter() {
            let thash = self.grammar.single_tags_list.get(tt.0).hash;
            let ttype = self.grammar.tag_type(tt);
            let present = {
                let r = self.doc.store.readings.get(reading.0);
                r.tags.find(thash.get()) != r.tags.end()
            };
            if present {
                out.push(tt);
            } else if ttype.intersects(T_SPECIAL) {
                let tagv = self.grammar.single_tags_list.view(self.core, tt.0);
                let stag = self.does_tag_match_reading(reading, tt, &tagv, false, true)?;
                if stag != 0 {
                    out.push(self.tag_by_hash(TagHash(stag)));
                }
            }
        }
        *taglist = out;
        Ok(())
    }

    // [spec:cg3:req:robustness.dep-onward-unif]
    /// Snapshot the active context frame's unification maps (`unif_tags`,
    /// `unif_sets`) before trying a dependency/relation `dep_target` candidate.
    fn rr_snapshot_unif(&self) -> UnifSnapshot {
        let Some(f) = self.scratch.context_stack.last() else {
            return UnifSnapshot {
                tags: None,
                sets: None,
            };
        };
        let tags = f
            .unif_tags
            .map(|i| (i, self.scratch.unif_tags_store[i].clone()));
        let sets = f
            .unif_sets
            .map(|i| (i, self.scratch.unif_sets_store[i].clone()));
        UnifSnapshot { tags, sets }
    }

    // [spec:cg3:req:robustness.dep-onward-unif]
    /// Restore the unification maps snapshotted before a rejected dependency
    /// candidate so its bindings do not leak into the onward scan.
    fn rr_restore_unif(&mut self, snap: UnifSnapshot) {
        if let Some((i, tags)) = snap.tags {
            self.scratch.unif_tags_store[i] = tags;
        }
        if let Some((i, sets)) = snap.sets {
            self.scratch.unif_sets_store[i] = sets;
        }
    }

    // [spec:cg3:req:robustness.dep-onward-unif]
    /// K_SETPARENT/K_SETCHILD and the ADD/SET/REM RELATION(S) family: locate the
    /// attach target via `rule.dep_target` (+ `dep_tests`), then apply the
    /// dependency attach or relation edit, iterating onward on loop/cross failures.
    ///
    /// The `swapper<Cohort*>` (RF_REVERSE) target/attach swap and the RTAG textual
    /// bookkeeping are reproduced. The onward-scan loop mirrors the C++ `while
    /// (true)` with the `dep_target->offset` temporary +/-1 override.
    ///
    /// DIVERGENCE (same behaviour, different mechanism): C++ clamps by WRITING
    /// `dep_target->offset` and restoring it after the scan. `dep_target` hangs
    /// off the rule and is shared by every application of it, so the port carries
    /// the clamped offset in the [`TestRef`] handed to `run_contextual_test`
    /// instead — which also removes the need for the restore.
    #[expect(
        clippy::unwrap_used,
        reason = "this runs under the frame run_single_rule_body pushes, whose target cohort it sets, and its loop only puts orgtarget or an attach_to whose cohort it set back in target"
    )]
    fn rr_dep_relation(
        &mut self,
        st: &mut RRState,
        rule: RuleId,
        rtype: Keywords,
        rnumber: u32,
        rsub_reading: i32,
    ) -> Result<(), crate::error::RunError> {
        let dep_target = match self.grammar.rule_by_number.get(rule.0).dep_target {
            Some(dt) => dt,
            None => return Ok(()),
        };
        let rflags = self.grammar.rule_by_number.get(rule.0).flags;
        let mut seen_targets: Vec<u32> = Vec::new();
        let orgtarget = self.scratch.context_stack.last().unwrap().target.clone();

        // The onward scan re-runs dep_target with its offset clamped to +/-1.
        let mut dep_ref = TestRef::new(dep_target);

        loop {
            let unif = self.rr_snapshot_unif();
            let target = self
                .scratch
                .context_stack
                .last()
                .unwrap()
                .target
                .cohort
                .unwrap();
            let target_gn = self.doc.store.cohorts.get(target.0).global_number.get();
            seen_targets.push(target_gn);
            self.scratch.dep_deep_seen.clear();
            self.scratch.tmpl_cntx = crate::grammar_applicator::TmplContext::default();
            {
                let f = self.scratch.context_stack.last_mut().unwrap();
                f.attach_to = crate::grammar_applicator::ReadingSpec::default();
            }
            self.scratch.seen_barrier = false;
            let mut attach_out: Option<CohortId> = None;
            let res =
                self.run_contextual_test_from(target, dep_ref, Some(&mut attach_out), None)?;
            if res.is_some()
                && let Some(mut attach) = attach_out
            {
                self.profile_rule_context(true, rule, dep_target);
                let break_after = self.scratch.seen_barrier || (rflags.intersects(RF_NEAREST));
                if let Some(at) = self.get_attach_to().cohort {
                    attach = at;
                }
                let mut good = true;
                let dep_tests: Vec<CtxId> = self
                    .grammar
                    .rule_by_number
                    .get(rule.0)
                    .dep_tests
                    .iter()
                    .copied()
                    .collect();
                for it in dep_tests {
                    self.set_mark_frame(attach);
                    self.scratch.dep_deep_seen.clear();
                    self.scratch.tmpl_cntx = crate::grammar_applicator::TmplContext::default();
                    // `add_contextual_test` deduplicates structurally identical
                    // tests, so a dep test can BE `dep_target`. C++ clamps the
                    // shared object, so such a test sees the clamp too.
                    let itref = if it == dep_target {
                        dep_ref
                    } else {
                        TestRef::new(it)
                    };
                    let tg = self
                        .run_contextual_test_from(attach, itref, None, None)?
                        .is_some();
                    self.profile_rule_context(tg, rule, it);
                    if !tg {
                        good = false;
                        break;
                    }
                }
                if self.get_attach_to().cohort.is_none() {
                    self.scratch
                        .context_stack
                        .last_mut()
                        .unwrap()
                        .attach_to
                        .cohort = Some(attach);
                }
                if good {
                    let temp = self.scratch.context_stack.last().unwrap().target.clone();
                    self.scratch.context_stack.last_mut().unwrap().target = orgtarget.clone();
                    let attached = self.rr_dep_target_cb(st, rule, rtype, rnumber, rsub_reading)?;
                    if attached {
                        break;
                    } else {
                        self.scratch.context_stack.last_mut().unwrap().target = temp;
                    }
                }
                if break_after {
                    break;
                }
                let attach_gn = self.doc.store.cohorts.get(attach.0).global_number.get();
                if seen_targets.contains(&attach_gn) {
                    break;
                }
                seen_targets.push(attach_gn);
                let at = self.scratch.context_stack.last().unwrap().attach_to.clone();
                self.scratch.context_stack.last_mut().unwrap().target = at;
                self.rr_restore_unif(unif);
                let off = dep_ref.offset(&self.grammar.contexts_arena);
                if off != 0 {
                    dep_ref = dep_ref
                        .with_offset(&self.grammar.contexts_arena, if off < 0 { -1 } else { 1 });
                }
            } else {
                break;
            }
        }
        Ok(())
    }

    /// `set_mark` targeting the current frame with a concrete cohort (the dep loop
    /// uses `context_stack.back().mark = attach`).
    pub(crate) fn set_mark_frame(&mut self, cohort: CohortId) {
        if let Some(f) = self.scratch.context_stack.last_mut() {
            f.mark = Some(cohort);
        }
    }

    /// `dep_target_cb` lambda of the dependency/relation branch: perform the
    /// actual attach/relation edit on the resolved (target, attach) pair.
    #[expect(
        clippy::unwrap_used,
        reason = "only rr_dep_relation calls this, under the rule's frame, with target set back to orgtarget (cohort and sub-reading set) and attach_to's cohort set"
    )]
    fn rr_dep_target_cb(
        &mut self,
        st: &mut RRState,
        rule: RuleId,
        rtype: Keywords,
        rnumber: u32,
        rsub_reading: i32,
    ) -> Result<bool, crate::error::RunError> {
        let _ = st;
        let rflags = self.grammar.rule_by_number.get(rule.0).flags;
        let mut target = self
            .scratch
            .context_stack
            .last()
            .unwrap()
            .target
            .cohort
            .unwrap();
        let mut attach = self
            .scratch
            .context_stack
            .last()
            .unwrap()
            .attach_to
            .cohort
            .unwrap();
        if rflags.intersects(RF_REVERSE) {
            std::mem::swap(&mut target, &mut attach);
        }

        if rtype == KSetparent || rtype == KSetchild {
            self.doc.deps.has_dep = true;
            let attached = if rtype == KSetparent {
                self.attach_parent_child(
                    attach,
                    target,
                    rflags.intersects(RF_ALLOWLOOP),
                    rflags.intersects(RF_ALLOWCROSS),
                )
            } else {
                self.attach_parent_child(
                    target,
                    attach,
                    rflags.intersects(RF_ALLOWLOOP),
                    rflags.intersects(RF_ALLOWCROSS),
                )
            };
            if attached {
                let at_was = self.scratch.context_stack.last().unwrap().attach_to.cohort;
                self.scratch
                    .context_stack
                    .last_mut()
                    .unwrap()
                    .attach_to
                    .cohort = None;
                self.trace(rnumber, rsub_reading);
                self.scratch
                    .context_stack
                    .last_mut()
                    .unwrap()
                    .attach_to
                    .cohort = at_was;
                let sr = self
                    .scratch
                    .context_stack
                    .last()
                    .unwrap()
                    .target
                    .subreading
                    .unwrap();
                self.doc.store.readings.get_mut(sr.0).noprint = false;
                self.doc.deps.has_dep = true;
                st.readings_changed = true;
            }
            return Ok(attached);
        }

        // Relation family.
        self.doc.deps.has_relations = true;
        let is_plural = matches!(rtype, KAddrelations | KSetrelations | KRemrelations);
        let mut rel_did_anything = false;
        let maplist = self.grammar.rule_by_number.get(rule.0).maplist;
        let map_tags = match maplist {
            Some(ml) => self.get_tag_list_of_set(ml, false),
            None => TagList::new(),
        };
        for t0 in map_tags {
            let tter = self.expand_varstring(t0)?;
            let thash = self.grammar.single_tags_list.get(tter.0).hash;
            let attach_gn = self.doc.store.cohorts.get(attach.0).global_number.get();
            match rtype {
                KAddrelation | KAddrelations => {
                    if !is_plural {
                        crate::cohort::set_related(&mut self.doc.store, attach);
                    }
                    crate::cohort::set_related(&mut self.doc.store, target);
                    rel_did_anything |= self
                        .doc
                        .store
                        .cohorts
                        .get_mut(target.0)
                        .add_relation(thash.get(), attach_gn);
                    self.rr_add_relation_rtag(target, tter, attach_gn)?;
                }
                KSetrelation | KSetrelations => {
                    if !is_plural {
                        crate::cohort::set_related(&mut self.doc.store, attach);
                    }
                    crate::cohort::set_related(&mut self.doc.store, target);
                    rel_did_anything |= self
                        .doc
                        .store
                        .cohorts
                        .get_mut(target.0)
                        .set_relation(thash.get(), attach_gn);
                    self.rr_set_relation_rtag(target, tter, attach_gn)?;
                }
                _ => {
                    rel_did_anything |= self
                        .doc
                        .store
                        .cohorts
                        .get_mut(target.0)
                        .rem_relation(thash.get(), attach_gn);
                    self.rr_rem_relation_rtag(target, tter, attach_gn)?;
                }
            }
        }
        // Plural variants also relate `attach` back to `target` via `sublist`.
        if is_plural {
            let sublist = self.grammar.rule_by_number.get(rule.0).sublist;
            let sub_tags = match sublist {
                Some(sl) => self.get_tag_list_of_set(sl, false),
                None => TagList::new(),
            };
            let target_gn = self.doc.store.cohorts.get(target.0).global_number.get();
            for t0 in sub_tags {
                let tter = self.expand_varstring(t0)?;
                let thash = self.grammar.single_tags_list.get(tter.0).hash;
                match rtype {
                    KAddrelations => {
                        crate::cohort::set_related(&mut self.doc.store, attach);
                        rel_did_anything |= self
                            .doc
                            .store
                            .cohorts
                            .get_mut(attach.0)
                            .add_relation(thash.get(), target_gn);
                        self.rr_add_relation_rtag(attach, tter, target_gn)?;
                    }
                    KSetrelations => {
                        crate::cohort::set_related(&mut self.doc.store, attach);
                        rel_did_anything |= self
                            .doc
                            .store
                            .cohorts
                            .get_mut(attach.0)
                            .set_relation(thash.get(), target_gn);
                        self.rr_set_relation_rtag(attach, tter, target_gn)?;
                    }
                    _ => {
                        rel_did_anything |= self
                            .doc
                            .store
                            .cohorts
                            .get_mut(attach.0)
                            .rem_relation(thash.get(), target_gn);
                        self.rr_rem_relation_rtag(attach, tter, target_gn)?;
                    }
                }
            }
        }
        if rel_did_anything {
            let at_was = self.scratch.context_stack.last().unwrap().attach_to.cohort;
            self.scratch
                .context_stack
                .last_mut()
                .unwrap()
                .attach_to
                .cohort = None;
            self.trace(rnumber, rsub_reading);
            self.scratch
                .context_stack
                .last_mut()
                .unwrap()
                .attach_to
                .cohort = at_was;
            let sr = self
                .scratch
                .context_stack
                .last()
                .unwrap()
                .target
                .subreading
                .unwrap();
            self.doc.store.readings.get_mut(sr.0).noprint = false;
            st.readings_changed = true;
        }
        // Relation rules never scan onward.
        Ok(true)
    }
}
