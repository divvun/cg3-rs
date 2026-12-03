//! `TextualParser` — rule parsing and the directive dispatch loop.
//!
//! Split out of the wave-2 monolithic `textual_parser.rs` (wave 4, w4-file-split-fmt).

use crate::arena::RuleId;
use crate::ast::{ASTHelper, ASTType};
use crate::contextual_test::{GsrSpecials, POS_JUMP, PosJumpPos};
use crate::inlines::{backtonl_chars, isnl, isspace, skiptows_chars, skipws_chars};
use crate::rule::{
    FLAGS_EXCLS, RF_AFTER, RF_BEFORE, RF_ITERATE, RF_KEEPORDER, RF_NOCHILD, RF_NOITERATE,
    RF_REMEMBERX, RF_REVERSE, RF_SAFE, RF_UNSAFE, RF_WITHCHILD, Rule,
};
use crate::set::Set;
use crate::sorted_vector::Uint32SortedVector;
use crate::strings::Keywords;
use crate::tag::T_REGEXP;
use crate::types::SetNumber;

use super::*;

/// A rule [`TextualParser::parse_rule`] has parsed up to its `WITH` block,
/// with the AST node it opened and where its text began.
pub(super) struct OpenRule {
    rule: Rule,
    ast_rule: ASTHelper,
    ast_rule_b: usize,
}

impl TextualParser {
    // [spec:cg3:def:textual-parser.cg3.textual-parser.add-rule-to-grammar-fn]
    // [spec:cg3:sem:textual-parser.cg3.textual-parser.add-rule-to-grammar-fn]
    fn add_rule_to_grammar(&mut self, mut rule: Rule) -> RuleId {
        if self.in_nested_rule {
            rule.section = -3;
            let rid = self.grammar.add_rule(rule);
            self.nested_subrules.push(rid);
            rid
        } else if self.in_section {
            rule.section = self.grammar.sections.len() as i32 - 1;
            self.grammar.add_rule(rule)
        } else if self.in_after_sections {
            rule.section = -2;
            self.grammar.add_rule(rule)
        } else if self.in_null_section {
            rule.section = -3;
            self.grammar.add_rule(rule)
        } else {
            rule.section = -1;
            self.grammar.add_rule(rule)
        }
    }

    // [spec:cg3:def:textual-parser.cg3.textual-parser.parse-rule-fn+1]
    // [spec:cg3:sem:textual-parser.cg3.textual-parser.parse-rule-fn+1]
    pub(super) fn parse_rule(
        &mut self,
        buf: &[char],
        pos: &mut usize,
        key: Keywords,
    ) -> ParseResult<Option<OpenRule>> {
        // C++ `AST_OPEN(Rule)` — also the profiler's rule span start.
        let ast_rule_b = *pos;
        let ast_rule = ASTHelper::new(
            &mut self.ast,
            ASTType::AstRule,
            self.grammar.lines as usize,
            *pos,
            self.cur_grammar_buf.clone(),
        );
        let mut rule = self.grammar.allocate_rule();
        rule.line = self.grammar.lines;
        rule.r#type = key;

        // Leading wordform.
        let mut lp = *pos;
        backtonl_chars(buf, &mut lp);
        self.grammar.lines += skipws_chars(buf, &mut lp, '\0', '\0', false);
        if lp != *pos && lp < *pos {
            let mut n = lp;
            self.maybe_quoted(buf, &mut n, lp)?;
            self.grammar.lines += skiptows_chars(buf, &mut n, '\0', true, false);
            let token: String = buf[lp..n].iter().collect();
            let wform = self.parse_tag(&token, Near::At(lp))?;
            rule.wordform = Some(wform);
        }

        *pos += slen(KEYWORDS_STR[key as usize]);
        self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);

        if buf[*pos] == ':' {
            *pos += 1;
            let mut n = *pos;
            self.grammar.lines += skiptows_chars(buf, &mut n, '(', false, false);
            let name: String = buf[*pos..n].iter().collect();
            if name.is_empty() {
                tracing::warn!("{}: Warning: Rule had : but no name.", self.filebase);
            } else {
                rule.set_name(Some(&name));
            }
            *pos = n;
        }
        self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);

        if key == Keywords::KExternal {
            if simplecasecmp(buf, *pos, STR_ONCE) {
                *pos += slen(STR_ONCE);
                rule.r#type = Keywords::KExternalOnce;
            } else if simplecasecmp(buf, *pos, STR_ALWAYS) {
                *pos += slen(STR_ALWAYS);
                rule.r#type = Keywords::KExternalAlways;
            } else {
                return Err(self.error_near(*pos));
            }
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);

            let mut n = *pos;
            if buf[n] == '"' {
                n += 1;
                crate::inlines::skipto_nospan_chars(buf, &mut n, '"');
                if buf[n] != '"' {
                    return Err(self.error_near(*pos));
                }
            }
            self.grammar.lines += skiptows_chars(buf, &mut n, '\0', true, false);
            let cmd: String = if buf[*pos] == '"' {
                // strip surrounding quotes
                buf[*pos + 1..n - 1].iter().collect()
            } else {
                buf[*pos..n].iter().collect()
            };
            let ext = self.grammar.allocate_tag(&cmd)?;
            rule.varname = self.grammar.single_tags_list[ext.0].hash.get();
            *pos = n;
        }

        let flags = self.parse_rule_flags(buf, pos)?;
        rule.flags = flags.flags;
        rule.sub_reading = flags.sub_reading;

        if !self.section_flags.flags.is_empty() {
            // `i` is both the flag BIT index (`1 << i`) and the index of the
            // flag's exclusion group in the parallel `FLAGS_EXCLS` table.
            for (i, &excls) in FLAGS_EXCLS.iter().enumerate() {
                let f = crate::rule::RuleFlags::from_bits_retain(1u64 << i);
                if self.section_flags.flags.intersects(f) && !rule.flags.intersects(excls) {
                    rule.flags |= f;
                }
            }
        }
        if self.section_flags.sub_reading != 0 && rule.sub_reading == 0 {
            rule.sub_reading = self.section_flags.sub_reading;
        }

        if !rule.flags.intersects(RF_ITERATE | RF_NOITERATE)
            && key != Keywords::KSelect
            && key != Keywords::KRemove
            && key != Keywords::KIff
            && key != Keywords::KDelimit
            && key != Keywords::KRemcohort
            && key != Keywords::KMove
            && key != Keywords::KSwitch
        {
            rule.flags |= RF_NOITERATE;
        }
        if key == Keywords::KUnmap && !rule.flags.intersects(RF_SAFE | RF_UNSAFE) {
            rule.flags |= RF_SAFE;
        }
        if key == Keywords::KSetparent && !rule.flags.intersects(RF_SAFE | RF_UNSAFE) {
            rule.flags |= if self.safe_setparent {
                RF_SAFE
            } else {
                RF_UNSAFE
            };
        }

        if rule.flags.intersects(RF_WITHCHILD) {
            self.grammar.has_dep = true;
            let s = self.parse_set_inline_wrapper(buf, pos)?;
            rule.childset1 = SetNumber(self.grammar.sets_list[s.0].hash);
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
        } else if rule.flags.intersects(RF_NOCHILD) {
            rule.childset1 = SetNumber(0);
        }

        lp = *pos;
        if key == Keywords::KSubstitute || key == Keywords::KExecute {
            let saved = self.no_isets;
            self.no_isets = false;
            let s = self.parse_set_inline_wrapper(buf, pos)?;
            self.no_isets = saved;
            Set::reindex(&mut self.grammar, s);
            rule.sublist = Some(s);
            if self.grammar.sets_list[s.0].empty() {
                return Err(self.error_near(lp));
            }
            if !is_mapping_list(&self.grammar, s) {
                return Err(self.error_near(lp));
            }
        }

        if rule.sub_reading == GsrSpecials::GsrAny as i32
            && (key == Keywords::KMap
                || key == Keywords::KAdd
                || key == Keywords::KReplace
                || key == Keywords::KSubstitute
                || key == Keywords::KCopy
                || key == Keywords::KCopycohort)
        {
            return Err(self.error_bare());
        }

        self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
        lp = *pos;
        if matches!(
            key,
            Keywords::KMap
                | Keywords::KAdd
                | Keywords::KReplace
                | Keywords::KAppend
                | Keywords::KSubstitute
                | Keywords::KCopy
                | Keywords::KCopycohort
                | Keywords::KAddrelations
                | Keywords::KAddrelation
                | Keywords::KSetrelations
                | Keywords::KSetrelation
                | Keywords::KRemrelations
                | Keywords::KRemrelation
                | Keywords::KSetvariable
                | Keywords::KRemvariable
                | Keywords::KAddcohort
                | Keywords::KJump
                | Keywords::KSplitcohort
                | Keywords::KMergecohorts
                | Keywords::KRestore
        ) {
            let saved = self.no_isets;
            self.no_isets = false;
            let s = self.parse_set_inline_wrapper(buf, pos)?;
            self.no_isets = saved;
            Set::reindex(&mut self.grammar, s);
            rule.maplist = Some(s);
            if self.grammar.sets_list[s.0].empty() {
                return Err(self.error_near(lp));
            }
            if !is_mapping_list(&self.grammar, s) {
                return Err(self.error_near(lp));
            }
        }

        let mut copy_except = false;
        if (key == Keywords::KCopy || key == Keywords::KCopycohort || key == Keywords::KReplace)
            && simplecasecmp(buf, *pos, STR_EXCEPT)
        {
            *pos += slen(STR_EXCEPT);
            copy_except = true;
        }

        self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
        lp = *pos;
        if key == Keywords::KAddrelations
            || key == Keywords::KSetrelations
            || key == Keywords::KRemrelations
            || key == Keywords::KSetvariable
            || copy_except
        {
            let saved = self.no_isets;
            self.no_isets = false;
            let s = self.parse_set_inline_wrapper(buf, pos)?;
            self.no_isets = saved;
            Set::reindex(&mut self.grammar, s);
            rule.sublist = Some(s);
            if self.grammar.sets_list[s.0].empty() {
                return Err(self.error_near(lp));
            }
            if !is_mapping_list(&self.grammar, s) {
                return Err(self.error_near(lp));
            }
        }

        if key == Keywords::KAddcohort {
            if simplecasecmp(buf, *pos, STR_AFTER) {
                *pos += slen(STR_AFTER);
                rule.r#type = Keywords::KAddcohortAfter;
            } else if simplecasecmp(buf, *pos, STR_BEFORE) {
                *pos += slen(STR_BEFORE);
                rule.r#type = Keywords::KAddcohortBefore;
            } else {
                return Err(self.error_near(*pos));
            }
        }

        if key == Keywords::KAdd
            || key == Keywords::KMap
            || key == Keywords::KSubstitute
            || key == Keywords::KCopy
            || key == Keywords::KCopycohort
        {
            if simplecasecmp(buf, *pos, STR_AFTER) {
                *pos += slen(STR_AFTER);
                rule.flags |= RF_AFTER;
            } else if simplecasecmp(buf, *pos, STR_BEFORE) {
                *pos += slen(STR_BEFORE);
                rule.flags |= RF_BEFORE;
            }
            if key != Keywords::KCopycohort && (rule.flags.intersects(RF_BEFORE | RF_AFTER)) {
                let s = self.parse_set_inline_wrapper(buf, pos)?;
                rule.childset1 = SetNumber(self.grammar.sets_list[s.0].hash);
            }
        }

        self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
        if simplecasecmp(buf, *pos, STR_TARGET) {
            *pos += slen(STR_TARGET);
        }
        self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);

        if simplecasecmp(buf, *pos, G_FLAGS[FL_WITHCHILD]) {
            *pos += slen(G_FLAGS[FL_WITHCHILD]);
            let s = self.parse_set_inline_wrapper(buf, pos)?;
            self.grammar.has_dep = true;
            rule.flags |= RF_WITHCHILD;
            rule.flags &= !RF_NOCHILD;
            rule.childset1 = SetNumber(self.grammar.sets_list[s.0].hash);
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
        } else if simplecasecmp(buf, *pos, G_FLAGS[FL_NOCHILD]) {
            *pos += slen(G_FLAGS[FL_NOCHILD]);
            rule.flags |= RF_NOCHILD;
            rule.flags &= !RF_WITHCHILD;
            rule.childset1 = SetNumber(0);
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
        }

        let s = self.parse_set_inline_wrapper(buf, pos)?;
        rule.target = SetNumber(self.grammar.sets_list[s.0].hash);

        self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
        if simplecasecmp(buf, *pos, STR_IF) {
            *pos += slen(STR_IF);
        }
        self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);

        while buf[*pos] != '\0' && buf[*pos] == '(' {
            *pos += 1;
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            self.parse_contextual_tests(buf, pos, &mut rule)?;
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            if buf[*pos] != ')' {
                return Err(self.error_near(*pos));
            }
            *pos += 1;
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
        }

        if matches!(
            key,
            Keywords::KSetparent
                | Keywords::KSetchild
                | Keywords::KAddrelations
                | Keywords::KAddrelation
                | Keywords::KSetrelations
                | Keywords::KSetrelation
                | Keywords::KRemrelations
                | Keywords::KRemrelation
                | Keywords::KMove
                | Keywords::KSwitch
                | Keywords::KMergecohorts
                | Keywords::KCopycohort
        ) {
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            if key == Keywords::KMove {
                if simplecasecmp(buf, *pos, STR_AFTER) {
                    *pos += slen(STR_AFTER);
                    rule.r#type = Keywords::KMoveAfter;
                } else if simplecasecmp(buf, *pos, STR_BEFORE) {
                    *pos += slen(STR_BEFORE);
                    rule.r#type = Keywords::KMoveBefore;
                } else {
                    return Err(self.error_near(*pos));
                }
            } else if key == Keywords::KSwitch || key == Keywords::KMergecohorts {
                if simplecasecmp(buf, *pos, STR_WITH) {
                    *pos += slen(STR_WITH);
                } else {
                    return Err(self.error_near(*pos));
                }
            } else if simplecasecmp(buf, *pos, STR_TO) {
                *pos += slen(STR_TO);
            } else if simplecasecmp(buf, *pos, STR_FROM) {
                *pos += slen(STR_FROM);
                rule.flags |= RF_REVERSE;
            } else {
                return Err(self.error_near(*pos));
            }
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);

            if key == Keywords::KCopycohort && (!rule.flags.intersects(RF_REVERSE)) {
                if simplecasecmp(buf, *pos, STR_AFTER) {
                    *pos += slen(STR_AFTER);
                    rule.flags |= RF_AFTER;
                } else if simplecasecmp(buf, *pos, STR_BEFORE) {
                    *pos += slen(STR_BEFORE);
                    rule.flags |= RF_BEFORE;
                }
                self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            }

            if key == Keywords::KMove || key == Keywords::KCopycohort {
                if simplecasecmp(buf, *pos, G_FLAGS[FL_WITHCHILD]) {
                    *pos += slen(G_FLAGS[FL_WITHCHILD]);
                    self.grammar.has_dep = true;
                    let s = self.parse_set_inline_wrapper(buf, pos)?;
                    rule.childset2 = SetNumber(self.grammar.sets_list[s.0].hash);
                    self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
                } else if simplecasecmp(buf, *pos, G_FLAGS[FL_NOCHILD]) {
                    *pos += slen(G_FLAGS[FL_NOCHILD]);
                    rule.childset2 = SetNumber(0);
                    self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
                }
            }

            lp = *pos;
            while buf[*pos] != '\0' && buf[*pos] == '(' {
                *pos += 1;
                self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
                self.parse_contextual_dependency_tests(buf, pos, &mut rule)?;
                self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
                if buf[*pos] != ')' {
                    return Err(self.error_near(*pos));
                }
                *pos += 1;
                self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            }
            if rule.dep_tests.is_empty() {
                return Err(self.error_near(lp));
            }
            if key != Keywords::KMergecohorts {
                rule.dep_target = rule.dep_tests.back().copied();
                rule.dep_tests.pop_back();
            }
        }
        if key == Keywords::KSetparent
            || key == Keywords::KSetchild
            || key == Keywords::KSplitcohort
            || key == Keywords::KMergecohorts
        {
            self.grammar.has_dep = true;
        }
        if key == Keywords::KSetrelation
            || key == Keywords::KSetrelations
            || key == Keywords::KAddrelation
            || key == Keywords::KAddrelations
            || key == Keywords::KRemrelation
            || key == Keywords::KRemrelations
            || key == Keywords::KMergecohorts
        {
            self.grammar.has_relations = true;
        }
        if key == Keywords::KCopycohort && (!rule.flags.intersects(RF_BEFORE | RF_AFTER)) {
            rule.flags |= RF_AFTER;
        }

        if !rule.flags.intersects(RF_REMEMBERX) {
            let mut found = false;
            if let Some(dt) = rule.dep_target {
                let c = &self.grammar.contexts_arena[dt.0];
                if c.pos.intersects(POS_JUMP) && c.jump_pos == PosJumpPos::JumpMark as i8 {
                    found = true;
                }
            }
            if !found {
                for &it in rule.tests.iter() {
                    let c = &self.grammar.contexts_arena[it.0];
                    if c.pos.intersects(POS_JUMP) && c.jump_pos == PosJumpPos::JumpMark as i8 {
                        found = true;
                        break;
                    }
                }
                for &it in rule.dep_tests.iter() {
                    let c = &self.grammar.contexts_arena[it.0];
                    if c.pos.intersects(POS_JUMP) && c.jump_pos == PosJumpPos::JumpMark as i8 {
                        found = true;
                        break;
                    }
                }
            }
            if found {
                rule.flags |= RF_REMEMBERX | RF_KEEPORDER;
            }
        }

        if key == Keywords::KWith {
            rule.flags |= RF_KEEPORDER;
            self.grammar.lines += skipws_chars(buf, pos, '{', ';', false);
            if buf[*pos] == '{' {
                return Ok(Some(OpenRule {
                    rule,
                    ast_rule,
                    ast_rule_b,
                }));
            }
        }
        self.finish_rule(
            buf,
            pos,
            OpenRule {
                rule,
                ast_rule,
                ast_rule_b,
            },
        );
        Ok(None)
    }

    // [spec:cg3:def:textual-parser.cg3.textual-parser.parse-rule-fn+1]
    // [spec:cg3:sem:textual-parser.cg3.textual-parser.parse-rule-fn+1]
    /// The end of `parseRule`, after the rule's `WITH` block if it has one:
    /// the rule is added to the grammar, unless a filter drops it, and its
    /// AST node closed.
    pub(super) fn finish_rule(&mut self, buf: &[char], pos: &mut usize, open: OpenRule) {
        let OpenRule {
            mut rule,
            mut ast_rule,
            ast_rule_b,
        } = open;
        rule.reverse_contextual_tests();

        let mut destroy = self.only_sets;
        if let Some(re) = &self.nrules {
            // UNANCHORED search over the rule name.
            if !re.is_match(&rule.name) {
                destroy = true;
            }
        }
        if let Some(re) = &self.nrules_inv
            && re.is_match(&rule.name)
        {
            destroy = true;
        }

        self.grammar.lines += skipws_chars(buf, pos, ';', '\0', false);
        if buf[*pos] != ';' {
            tracing::warn!(
                "{}: Warning: Expected closing ; after previous rule!",
                self.filebase
            );
        }

        if destroy {
            // `destroyRule` on a heap Rule*; the port's local value is just dropped.
            // C++ `AST_CLOSE(p)`.
            ast_rule.close(&mut self.ast, *pos);
        } else {
            // [spec:cg3:req:diagnostics.rule-provenance]
            // The same span the profiler records below, kept whether or not
            // anyone is profiling: it is what lets a runtime failure in this
            // rule quote the rule. Offsets shed `BUF_TEXT_START` so they index
            // the author's text, like every other span the parser hands out.
            rule.provenance = Some(crate::rule::RuleProvenance {
                source: ui32(self.cur_source),
                begin: ui32(ast_rule_b - BUF_TEXT_START),
                end: ui32(*pos - BUF_TEXT_START),
            });
            let rid = self.add_rule_to_grammar(rule);
            if let Some(prof) = self.profiler.as_mut() {
                // profiler->addRule(rule->number + 1, cur_grammar_n,
                //                   cur_ast->b - cur_grammar, p - cur_grammar)
                // Offsets are relative to the grammar text (buffer index - 4).
                let rnum = self.grammar.rule_by_number.get(rid.0).number;
                prof.add_rule(rnum + 1, self.cur_grammar_n, ast_rule_b - 4, *pos - 4);
            }
            // C++ `AST_CLOSE_ID(p, rule->number + 1)`.
            let rnum = self.grammar.rule_by_number.get(rid.0).number;
            ast_rule.close_id(&mut self.ast, *pos, rnum + 1);
        }
    }
}

impl TextualParser {
    // [spec:cg3:def:textual-parser.cg3.textual-parser.parse-rule-fn+1]
    // [spec:cg3:sem:textual-parser.cg3.textual-parser.parse-rule-fn+1]
    // [spec:cg3:req:robustness.depth-bounded]
    /// The `{ ... }` block of a `WITH` rule, from its `{` to past its `}`: the
    /// rules in it become the rule's sub-rules, and the rule is then finished.
    /// [`Self::parse_rule`] hands the rule back open rather than parsing its
    /// block itself, so the recursion through the block does not hold
    /// `parse_rule`'s large frame once per level.
    ///
    /// DIVERGENCE: the block is a level of nesting, and one that would take the
    /// grammar past [`crate::nesting::MAX_NESTING`] is refused at its `{`; the
    /// C++ nests `WITH` blocks until its stack runs out.
    pub(super) fn parse_with_block(
        &mut self,
        buf: &[char],
        pos: &mut usize,
        mut open: OpenRule,
    ) -> ParseResult {
        let saved = self.nesting;
        let parsed = self
            .enter_nesting(*pos, crate::error::Nesting::With)
            .and_then(|()| self.parse_with_rules(buf, pos, &mut open.rule));
        self.nesting = saved;
        parsed?;
        self.finish_rule(buf, pos, open);
        Ok(())
    }

    // [spec:cg3:def:textual-parser.cg3.textual-parser.parse-rule-fn+1]
    // [spec:cg3:sem:textual-parser.cg3.textual-parser.parse-rule-fn+1]
    /// The rules of a `WITH` block, once [`Self::parse_with_block`] has gone a
    /// level deeper for it.
    fn parse_with_rules(&mut self, buf: &[char], pos: &mut usize, rule: &mut Rule) -> ParseResult {
        *pos += 1;
        let prev_in_nested = self.in_nested_rule;
        let prev_sub = std::mem::take(&mut self.nested_subrules);
        self.in_nested_rule = true;
        self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
        loop {
            if !self.maybe_parse_rule(buf, pos)? {
                return Err(self.error_near(*pos));
            }
            self.grammar.lines += skipws_chars(buf, pos, '}', ';', false);
            if buf[*pos] == ';' {
                *pos += 1;
                self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            }
            if buf[*pos] == '}' {
                break;
            }
        }
        *pos += 1;
        rule.sub_rules = std::mem::take(&mut self.nested_subrules);
        self.nested_subrules = prev_sub;
        self.in_nested_rule = prev_in_nested;
        Ok(())
    }

    /// One iteration of the `parse_source` main loop (the C++ `try { ... }`
    /// body): progress print, leading `SKIPWS`, and the keyword dispatch chain.
    pub(crate) fn parse_directive(
        &mut self,
        buf: &[char],
        pos: &mut usize,
        fname: &str,
    ) -> ParseResult {
        let p0 = *pos;
        if self.verbosity_level > 0 && self.grammar.lines.is_multiple_of(500) {
            tracing::info!("Parsing line {}", self.grammar.lines);
        }
        self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
        let _ = p0;

        if is_icase_kw(buf, *pos, "DELIMITERS", "delimiters") != 0 {
            if self.grammar.delimiters.is_some() {
                return Err(self.error_near(*pos));
            }
            let d = self.grammar.allocate_set();
            self.grammar.sets_list[d.0].line = self.grammar.lines;
            self.grammar.sets_list[d.0].name = STR_DELIMITSET.to_string();
            self.grammar.delimiters = Some(d);
            *pos += 10;
            self.grammar.lines += skipws_chars(buf, pos, '=', '\0', false);
            if buf[*pos] != '=' {
                return Err(self.error_near(*pos));
            }
            *pos += 1;
            self.parse_tag_list(buf, pos, d, false)?;
            let d = self.grammar.add_set(d)?;
            self.grammar.delimiters = Some(d);
            if self.grammar.sets_list[d.0].empty() {
                return Err(self.error_near(*pos));
            }
            self.grammar.lines += skipws_chars(buf, pos, ';', '\0', false);
            if buf[*pos] != ';' {
                return Err(self.error_near(*pos));
            }
        } else if is_icase_kw(buf, *pos, "SOFT-DELIMITERS", "soft-delimiters") != 0 {
            if self.grammar.soft_delimiters.is_some() {
                return Err(self.error_near(*pos));
            }
            let d = self.grammar.allocate_set();
            self.grammar.sets_list[d.0].line = self.grammar.lines;
            self.grammar.sets_list[d.0].name = STR_SOFTDELIMITSET.to_string();
            self.grammar.soft_delimiters = Some(d);
            *pos += 15;
            self.grammar.lines += skipws_chars(buf, pos, '=', '\0', false);
            if buf[*pos] != '=' {
                return Err(self.error_near(*pos));
            }
            *pos += 1;
            self.parse_tag_list(buf, pos, d, false)?;
            let d = self.grammar.add_set(d)?;
            self.grammar.soft_delimiters = Some(d);
            if self.grammar.sets_list[d.0].empty() {
                return Err(self.error_near(*pos));
            }
            self.grammar.lines += skipws_chars(buf, pos, ';', '\0', false);
            if buf[*pos] != ';' {
                return Err(self.error_near(*pos));
            }
        } else if is_icase_kw(buf, *pos, "TEXT-DELIMITERS", "text-delimiters") != 0 {
            if self.grammar.text_delimiters.is_some() {
                return Err(self.error_near(*pos));
            }
            let d = self.grammar.allocate_set();
            self.grammar.sets_list[d.0].line = self.grammar.lines;
            self.grammar.sets_list[d.0].name = STR_TEXTDELIMITSET.to_string();
            self.grammar.text_delimiters = Some(d);
            *pos += 15;
            self.grammar.lines += skipws_chars(buf, pos, '=', '\0', false);
            if buf[*pos] != '=' {
                return Err(self.error_near(*pos));
            }
            *pos += 1;
            self.parse_tag_list(buf, pos, d, false)?;
            let d = self.grammar.add_set(d)?;
            self.grammar.text_delimiters = Some(d);
            if self.grammar.sets_list[d.0].empty() {
                return Err(self.error_near(*pos));
            }
            let mut the_tags = crate::tag::TagList::new();
            let trie = self.grammar.sets_list[d.0].trie.clone();
            let trie_sp = self.grammar.sets_list[d.0].trie_special.clone();
            crate::tag_trie::trie_get_tag_list_append(&trie, &mut the_tags, &self.grammar);
            crate::tag_trie::trie_get_tag_list_append(&trie_sp, &mut the_tags, &self.grammar);
            for tag in the_tags {
                if !self.grammar.single_tags_list[tag.0]
                    .r#type
                    .intersects(T_REGEXP)
                {
                    return Err(self.error_bare());
                }
            }
            self.grammar.lines += skipws_chars(buf, pos, ';', '\0', false);
            if buf[*pos] != ';' {
                return Err(self.error_near(*pos));
            }
        } else if is_icase_kw(buf, *pos, "MAPPING-PREFIX", "mapping-prefix") != 0 {
            if self.seen_mapping_prefix != 0 {
                return Err(self.error_bare());
            }
            self.seen_mapping_prefix = self.grammar.lines;
            *pos += 14;
            self.grammar.lines += skipws_chars(buf, pos, '=', '\0', false);
            if buf[*pos] != '=' {
                return Err(self.error_near(*pos));
            }
            *pos += 1;
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            let mut n = *pos;
            self.grammar.lines += skiptows_chars(buf, &mut n, ';', false, false);
            let token: String = buf[*pos..n].iter().collect();
            *pos = n;
            self.grammar.mapping_prefix = token.chars().next().unwrap_or('\0');
            if self.grammar.mapping_prefix == '\0' {
                return Err(self.error_near(*pos));
            }
            self.grammar.lines += skipws_chars(buf, pos, ';', '\0', false);
            if buf[*pos] != ';' {
                return Err(self.error_near(*pos));
            }
        } else if is_icase_kw(buf, *pos, "PREFERRED-TARGETS", "preferred-targets") != 0 {
            *pos += 17;
            self.grammar.lines += skipws_chars(buf, pos, '=', '\0', false);
            if buf[*pos] != '=' {
                return Err(self.error_near(*pos));
            }
            *pos += 1;
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            while buf[*pos] != '\0' && buf[*pos] != ';' {
                let mut n = *pos;
                self.maybe_quoted(buf, &mut n, *pos)?;
                self.grammar.lines += skiptows_chars(buf, &mut n, ';', true, false);
                let token: String = buf[*pos..n].iter().collect();
                let t = self.parse_tag(&token, Near::At(*pos))?;
                let h = self.grammar.single_tags_list[t.0].hash;
                self.grammar.preferred_targets.push(h.get());
                *pos = n;
                self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            }
            if self.grammar.preferred_targets.is_empty() {
                return Err(self.error_near(*pos));
            }
            self.grammar.lines += skipws_chars(buf, pos, ';', '\0', false);
            if buf[*pos] != ';' {
                return Err(self.error_near(*pos));
            }
        } else if is_icase_kw(buf, *pos, "REOPEN-MAPPINGS", "reopen-mappings") != 0 {
            *pos += 15;
            self.grammar.lines += skipws_chars(buf, pos, '=', '\0', false);
            if buf[*pos] != '=' {
                return Err(self.error_near(*pos));
            }
            *pos += 1;
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            while buf[*pos] != '\0' && buf[*pos] != ';' {
                let mut n = *pos;
                self.maybe_quoted(buf, &mut n, *pos)?;
                self.grammar.lines += skiptows_chars(buf, &mut n, ';', true, false);
                let token: String = buf[*pos..n].iter().collect();
                let t = self.parse_tag(&token, Near::At(*pos))?;
                let h = self.grammar.single_tags_list[t.0].hash;
                self.grammar.reopen_mappings.insert(h.get());
                *pos = n;
                self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            }
            if self.grammar.reopen_mappings.empty() {
                return Err(self.error_near(*pos));
            }
            self.grammar.lines += skipws_chars(buf, pos, ';', '\0', false);
            if buf[*pos] != ';' {
                return Err(self.error_near(*pos));
            }
        } else if is_icase_kw(buf, *pos, "STATIC-SETS", "static-sets") != 0 {
            *pos += 11;
            self.grammar.lines += skipws_chars(buf, pos, '=', '\0', false);
            if buf[*pos] != '=' {
                return Err(self.error_near(*pos));
            }
            *pos += 1;
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            while buf[*pos] != '\0' && buf[*pos] != ';' {
                let mut n = *pos;
                self.grammar.lines += skiptows_chars(buf, &mut n, ';', true, false);
                let name: String = buf[*pos..n].iter().collect();
                self.grammar.static_sets.push(name);
                *pos = n;
                self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            }
            if self.grammar.static_sets.is_empty() {
                return Err(self.error_near(*pos));
            }
            self.grammar.lines += skipws_chars(buf, pos, ';', '\0', false);
            if buf[*pos] != ';' {
                return Err(self.error_near(*pos));
            }
        } else if let Some(icn) = self.match_cmdargs(buf, *pos) {
            // [spec:cg3:req:main.cmdargs-no-paths]
            let at = crate::grammar::SourceLine {
                source: ui32(self.cur_source),
                line: self.grammar.lines,
            };
            *pos += icn;
            self.grammar.lines += skipws_chars(buf, pos, '+', '\0', false);
            if buf[*pos] != '+' || buf[*pos + 1] != '=' {
                return Err(self.error_near(*pos));
            }
            *pos += 2;
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            let s = *pos;
            while buf[*pos] != '\0' && buf[*pos] != ';' {
                let mut n = *pos;
                self.maybe_quoted(buf, &mut n, *pos)?;
                self.grammar.lines += skiptows_chars(buf, &mut n, ';', true, false);
                *pos = n;
                self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            }
            let args: String = buf[s..*pos].iter().collect();
            if icn == 16 {
                self.grammar.cmdargs_override = args;
                self.grammar.cmdargs_override_at = Some(at);
            } else {
                self.grammar.cmdargs = args;
                self.grammar.cmdargs_at = Some(at);
            }
            self.grammar.lines += skipws_chars(buf, pos, ';', '\0', false);
            if buf[*pos] != ';' {
                return Err(self.error_near(*pos));
            }
        } else if is_icase_kw(buf, *pos, "UNDEF-SETS", "undef-sets") != 0 {
            *pos += 10;
            self.grammar.lines += skipws_chars(buf, pos, '=', '\0', false);
            if buf[*pos] != '=' {
                return Err(self.error_near(*pos));
            }
            *pos += 1;
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            let mut did = false;
            while buf[*pos] != '\0' && buf[*pos] != ';' {
                let mut n = *pos;
                self.grammar.lines += skiptows_chars(buf, &mut n, ';', true, false);
                let name: String = buf[*pos..n].iter().collect();
                if self.grammar.undef_set(&name).is_none() {
                    tracing::warn!("{}: Warning: Set {} wasn't defined.", self.filebase, name);
                }
                *pos = n;
                self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
                did = true;
            }
            if !did {
                return Err(self.error_near(*pos));
            }
            self.grammar.lines += skipws_chars(buf, pos, ';', '\0', false);
            if buf[*pos] != ';' {
                return Err(self.error_near(*pos));
            }
        } else if is_icase_kw(buf, *pos, "SETS", "sets") != 0 {
            *pos += 4;
        } else if is_icase_kw(buf, *pos, "LIST-TAGS", "list-tags") != 0 {
            *pos += 9;
            self.grammar.lines += skipws_chars(buf, pos, '+', '\0', false);
            if buf[*pos] != '+' || buf[*pos + 1] != '=' {
                return Err(self.error_near(*pos));
            }
            *pos += 2;
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            let mut tmp = Uint32SortedVector::new();
            self.list_tags.swap(&mut tmp);
            while buf[*pos] != '\0' && buf[*pos] != ';' {
                let mut n = *pos;
                self.maybe_quoted(buf, &mut n, *pos)?;
                self.grammar.lines += skiptows_chars(buf, &mut n, ';', true, false);
                let token: String = buf[*pos..n].iter().collect();
                let t = self.parse_tag(&token, Near::At(*pos))?;
                tmp.insert(self.grammar.single_tags_list[t.0].hash.get());
                *pos = n;
                self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            }
            if tmp.empty() {
                return Err(self.error_near(*pos));
            }
            self.grammar.lines += skipws_chars(buf, pos, ';', '\0', false);
            if buf[*pos] != ';' {
                return Err(self.error_near(*pos));
            }
            self.list_tags.swap(&mut tmp);
        } else if is_icase_kw(buf, *pos, "LIST", "list") != 0
            || is_icase_kw(buf, *pos, "OLIST", "olist") != 0
        {
            self.parse_list(buf, pos)?;
        } else if is_icase_kw(buf, *pos, "SET", "set") != 0 {
            self.parse_set_def(buf, pos)?;
        } else if is_icase_kw(buf, *pos, "MAPPINGS", "mappings") != 0 {
            *pos += 8;
            self.section_before(buf, pos)?;
        } else if is_icase_kw(buf, *pos, "CORRECTIONS", "corrections") != 0 {
            *pos += 11;
            self.section_before(buf, pos)?;
        } else if is_icase_kw(buf, *pos, "BEFORE-SECTIONS", "before-sections") != 0 {
            *pos += 15;
            self.section_before(buf, pos)?;
        } else if is_icase_kw(buf, *pos, "SECTION", "section") != 0 {
            *pos += 7;
            self.section_numbered(buf, pos)?;
        } else if is_icase_kw(buf, *pos, "CONSTRAINTS", "constraints") != 0 {
            *pos += 11;
            self.section_numbered(buf, pos)?;
        } else if is_icase_kw(buf, *pos, "AFTER-SECTIONS", "after-sections") != 0 {
            *pos += 14;
            if !self.only_sets {
                self.in_before_sections = false;
                self.in_section = false;
                self.in_after_sections = true;
                self.in_null_section = false;
            }
            self.maybe_anchorish(buf, pos)?;
        } else if is_icase_kw(buf, *pos, "NULL-SECTION", "null-section") != 0 {
            *pos += 12;
            if !self.only_sets {
                self.in_before_sections = false;
                self.in_section = false;
                self.in_after_sections = false;
                self.in_null_section = true;
            }
            self.maybe_anchorish(buf, pos)?;
        } else if is_icase_kw(buf, *pos, "SUBREADINGS", "subreadings") != 0 {
            *pos += 11;
            self.grammar.lines += skipws_chars(buf, pos, '=', '\0', false);
            if buf[*pos] != '=' {
                return Err(self.error_near(*pos));
            }
            *pos += 1;
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            if buf[*pos] == 'L' || buf[*pos] == 'l' {
                self.grammar.sub_readings_ltr = true;
            } else if buf[*pos] == 'R' || buf[*pos] == 'r' {
                self.grammar.sub_readings_ltr = false;
            } else {
                return Err(self.error_near(*pos));
            }
            let mut n = *pos;
            self.grammar.lines += skiptows_chars(buf, &mut n, '\0', true, false);
            *pos = n;
            self.grammar.lines += skipws_chars(buf, pos, ';', '\0', false);
            if buf[*pos] != ';' {
                return Err(self.error_near(*pos));
            }
        } else if is_icase_kw(buf, *pos, "OPTIONS", "options") != 0 {
            self.parse_options(buf, pos)?;
        } else if is_icase_kw(buf, *pos, "STRICT-TAGS", "strict-tags") != 0 {
            *pos += 11;
            self.grammar.lines += skipws_chars(buf, pos, '+', '\0', false);
            if buf[*pos] != '+' || buf[*pos + 1] != '=' {
                return Err(self.error_near(*pos));
            }
            *pos += 2;
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            let mut tmp = Uint32SortedVector::new();
            self.strict_tags.swap(&mut tmp);
            while buf[*pos] != '\0' && buf[*pos] != ';' {
                let mut n = *pos;
                self.maybe_quoted(buf, &mut n, *pos)?;
                self.grammar.lines += skiptows_chars(buf, &mut n, ';', true, false);
                let token: String = buf[*pos..n].iter().collect();
                let t = self.parse_tag(&token, Near::At(*pos))?;
                tmp.insert(self.grammar.single_tags_list[t.0].hash.get());
                *pos = n;
                self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            }
            if tmp.empty() {
                return Err(self.error_near(*pos));
            }
            self.grammar.lines += skipws_chars(buf, pos, ';', '\0', false);
            if buf[*pos] != ';' {
                return Err(self.error_near(*pos));
            }
            self.strict_tags.swap(&mut tmp);
        } else if is_icase_kw(buf, *pos, "ANCHOR", "anchor") != 0 {
            *pos += 6;
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            self.parse_anchorish(buf, pos, false)?;
        } else if is_icase_kw(buf, *pos, "INCLUDE", "include") != 0 {
            self.parse_include(buf, pos, fname)?;
        } else if is_icase_kw(buf, *pos, "TEMPLATE", "template") != 0 {
            let line = self.grammar.lines;
            *pos += 8;
            self.grammar.lines += skipws_chars(buf, pos, '\0', '\0', false);
            let mut n = *pos;
            self.grammar.lines += skiptows_chars(buf, &mut n, '\0', true, false);
            let name: String = buf[*pos..n].iter().collect();
            *pos = n;
            self.grammar.lines += skipws_chars(buf, pos, '=', '\0', false);
            if buf[*pos] != '=' {
                return Err(self.error_near(*pos));
            }
            *pos += 1;
            let saved = self.no_itmpls;
            self.no_itmpls = false;
            let t = self.parse_nested_list(buf, pos, None, true, None)?;
            self.no_itmpls = saved;
            self.grammar.contexts_arena[t.0].line = line;
            self.add_template_def(t, &name)?;
            self.grammar.lines += skipws_chars(buf, pos, ';', '\0', false);
            if buf[*pos] != ';' {
                return Err(self.error_near(*pos));
            }
        } else if is_icase_kw(buf, *pos, "PARENTHESES", "parentheses") != 0 {
            self.parse_parentheses(buf, pos)?;
        } else if is_icase_kw(buf, *pos, "END", "end") != 0 {
            if (isnl(buf[*pos - 1]) || isspace(buf[*pos - 1]))
                && (buf[*pos + 3] == '\0' || isnl(buf[*pos + 3]) || isspace(buf[*pos + 3]))
            {
                // break the whole loop: signalled by leaving pos at the NUL.
                self.parse_end_break = true;
                return Ok(());
            }
            *pos += 1;
        } else if self.maybe_parse_rule(buf, pos)? {
            // Has to happen last (so MAPPINGS is not parsed as MAP PINGS).
        } else {
            let n = *pos;
            if buf[*pos] == ';' || buf[*pos] == '"' {
                if buf[*pos] == '"' {
                    *pos += 1;
                    crate::inlines::skipto_nospan_chars(buf, pos, '"');
                    if buf[*pos] != '"' {
                        return Err(self.error_near(n));
                    }
                }
                self.grammar.lines += skiptows_chars(buf, pos, '\0', false, false);
            }
            if buf[*pos] != '\0'
                && buf[*pos] != ';'
                && buf[*pos] != '"'
                && !isnl(buf[*pos])
                && !isspace(buf[*pos])
            {
                return Err(self.error_near(*pos));
            }
            if isnl(buf[*pos]) {
                self.grammar.lines += 1;
            }
            *pos += 1;
        }
        Ok(())
    }
}
