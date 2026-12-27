//! Regression tests for rare CG-3 rule application edge cases where cg3-rs
//! follows the CG-3 manual (or C++ CG-3 where C++ is right).

/// The traced output of `grammar` applied to the CG text `input`.
fn traced(grammar: &str, input: &str) -> String {
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::textual_parser::TextualParser;

    let mut parser = TextualParser::new(cg3::grammar::GrammarCore::default(), false);
    parser
        .parse_grammar_named(grammar.as_bytes(), "edge-cases.cg3")
        .expect("grammar parses");
    let core = parser.grammar.finish().expect("reindex");
    let mut app = GrammarApplicator::from_core(std::sync::Arc::new(core)).expect("applicator");
    app.cfg.trace = true;
    let mut out: Vec<u8> = Vec::new();
    app.run_grammar_on_text(
        &mut std::io::Cursor::new(input.as_bytes().to_vec()),
        &mut out,
    )
    .expect("the run completes");
    String::from_utf8(out).expect("output is UTF-8")
}

/// The traced output of `grammar` after compiling to `.cg3b` and reading it
/// back, ensuring derived indexing flags survive binary grammar loading.
fn traced_binary(grammar: &str, input: &str) -> String {
    let mut parser =
        cg3::textual_parser::TextualParser::new(cg3::grammar::GrammarCore::default(), false);
    parser
        .parse_grammar_named(grammar.as_bytes(), "edge-cases-bin.cg3")
        .expect("grammar parses");
    let core = parser.grammar.finish().expect("finish");
    let mut bin = Vec::new();
    cg3::binary_grammar::write_binary_grammar(&core, &mut bin).expect("write cg3b");
    let mut reader =
        cg3::binary_grammar::BinaryGrammar::new(cg3::grammar::GrammarNumbered::default());
    reader.parse_grammar_buffer(&bin).expect("read cg3b");
    let loaded = reader.grammar.finish().expect("index cg3b");
    let mut app =
        cg3::grammar_applicator::GrammarApplicator::from_core(std::sync::Arc::new(loaded))
            .expect("applicator");
    app.cfg.trace = true;
    let mut out = Vec::new();
    app.run_grammar_on_text(
        &mut std::io::Cursor::new(input.as_bytes().to_vec()),
        &mut out,
    )
    .expect("run");
    String::from_utf8(out).expect("utf8")
}

/// Attaching SELECT, safe REMOVE and IFF run even when the target cohort has a
/// single reading or every reading matches, including via `(0A (...))` into a
/// subset of the target cohort itself and through a `.cg3b` binary grammar.
// [spec:cg3:req:robustness.attached-all-readings/test]
#[test]
fn attaching_rules_run_when_every_target_reading_matches() -> Result<(), String> {
    fn applied() -> [String; 10] {
        let one = "\"<a>\"\n\t\"a\" n\n\"<b>\"\n\t\"b\" x\n\t\"b\" y\n";
        let two = "\"<a>\"\n\t\"a\" t1\n\t\"a\" t2\n\"<b>\"\n\t\"b\" t1\n\t\"b\" y\n\"<c>\"\n\t\"c\" t2\n\t\"c\" z\n";
        let own = "\"<a>\"\n\t\"a\" n\n\t\"a\" n x\n";
        [
            traced("SELECT (n) (1A (x)) ;", one),
            traced("REMOVE (n) (1A (x)) ;", one),
            traced("IFF (n) (1A (x)) ;", one),
            traced("IFF (n) (1A (missing)) ;", one),
            traced("LIST X = t1 t2 ; SELECT $$X (1*A $$X) ;", two),
            traced("LIST X = t1 t2 ; REMOVE $$X (1*A $$X) ;", two),
            traced("LIST X = t1 t2 ; IFF $$X (1*A $$X) ;", two),
            traced("SELECT (n) (0A (x)) ;", own),
            traced("REMOVE (n) (0A (x)) ;", own),
            traced_binary("SELECT (n) (1A (x)) ;", one),
        ]
    }
    fn acted_on_targets(outputs: [String; 10]) -> Result<(), String> {
        let expected = [
            "\"<a>\"\n\t\"a\" n\n\"<b>\"\n\t\"b\" x SELECT:1\n;\t\"b\" y SELECT:1\n",
            "\"<a>\"\n\t\"a\" n\n\"<b>\"\n\t\"b\" y\n;\t\"b\" x REMOVE:1\n",
            "\"<a>\"\n\t\"a\" n\n\"<b>\"\n\t\"b\" x IFF:1\n;\t\"b\" y IFF:1\n",
            "\"<a>\"\n\t\"a\" n\n\"<b>\"\n\t\"b\" x\n\t\"b\" y\n",
            "\"<a>\"\n\t\"a\" t1\n\t\"a\" t2\n\"<b>\"\n\t\"b\" t1 SELECT:1\n;\t\"b\" y SELECT:1\n\"<c>\"\n\t\"c\" t2 SELECT:1\n;\t\"c\" z SELECT:1\n",
            "\"<a>\"\n\t\"a\" t1\n\t\"a\" t2\n\"<b>\"\n\t\"b\" y\n;\t\"b\" t1 REMOVE:1\n\"<c>\"\n\t\"c\" z\n;\t\"c\" t2 REMOVE:1\n",
            "\"<a>\"\n\t\"a\" t1\n\t\"a\" t2\n\"<b>\"\n\t\"b\" t1 IFF:1\n;\t\"b\" y IFF:1\n\"<c>\"\n\t\"c\" t2 IFF:1\n;\t\"c\" z IFF:1\n",
            "\"<a>\"\n\t\"a\" n x SELECT:1\n;\t\"a\" n SELECT:1\n",
            "\"<a>\"\n\t\"a\" n\n;\t\"a\" n x REMOVE:1 REMOVE:1\n",
            "\"<a>\"\n\t\"a\" n\n\"<b>\"\n\t\"b\" x SELECT:1\n;\t\"b\" y SELECT:1\n",
        ];
        for (idx, (got, want)) in outputs.iter().zip(expected).enumerate() {
            if got != want {
                return Err(format!("case {idx} produced:\n{got}\nexpected:\n{want}"));
            }
        }
        Ok(())
    }
    acted_on_targets(applied())
}

/// Build a single window from `cohorts` (each cohort is its readings' tag
/// slices), run `grammar`'s rules directly via `run_rules_on_single_window`,
/// and return the traced text of every window left in the stream.
fn traced_windows(grammar: &str, cohorts: &[&[&[&str]]]) -> Vec<String> {
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::tag::TagType;
    use cg3::textual_parser::TextualParser;

    let mut parser = TextualParser::new(cg3::grammar::GrammarCore::default(), false);
    parser
        .parse_grammar_named(grammar.as_bytes(), "edge-cases.cg3")
        .expect("grammar parses");
    let core = parser.grammar.finish().expect("reindex");
    let mut app = GrammarApplicator::from_core(std::sync::Arc::new(core)).expect("applicator");
    app.cfg.trace = true;
    app.index();

    let sw = app
        .doc
        .stream
        .alloc_append_single_window(&mut app.doc.store);
    app.engine().init_empty_single_window(sw).expect("a window");
    for (ci, readings) in cohorts.iter().enumerate() {
        let letter = char::from(b'a' + ci as u8);
        let wf = app
            .add_tag(&format!("\"<{letter}>\""), TagType::empty())
            .expect("wf");
        let bf = app
            .add_tag(&format!("\"{letter}\""), TagType::empty())
            .expect("bf");
        let cohort = cg3::cohort::alloc_cohort(&mut app.doc.store, Some(sw));
        cg3::inlines::insert_if_exists(
            &mut app.doc.store.cohorts.get_mut(cohort.0).possible_sets,
            app.grammar.sets_any.as_ref(),
        );
        app.doc.store.cohorts.get_mut(cohort.0).wordform = Some(wf);
        app.doc.store.cohorts.get_mut(cohort.0).global_number =
            cg3::types::GlobalNumber(1 + ci as u32);
        for tags in *readings {
            let reading = cg3::reading::alloc_reading(&mut app.doc.store, Some(cohort));
            app.engine().add_tag_to_reading(reading, bf).expect("bf");
            for tag in *tags {
                let tid = app.add_tag(tag, TagType::empty()).expect("tag");
                app.engine().add_tag_to_reading(reading, tid).expect("tag");
            }
            cg3::cohort::append_reading(&mut app.doc.store, cohort, reading);
        }
        cg3::single_window::append_cohort(
            &mut app.doc.store,
            &mut app.doc.cohorts,
            &mut app.doc.deps,
            sw,
            cohort,
        );
    }
    app.doc.stream.current = Some(sw);
    app.doc.stream.next.clear();
    app.doc
        .stream
        .rebuild_single_window_links(&mut app.doc.store);
    app.doc.stream.rebuild_cohort_links(&mut app.doc.store);
    let mut engine = app.engine();
    engine.index_single_window(sw);
    let rules = engine.grammar.rule_by_number.capacity();
    let mut all = cg3::interval_vector::Uint32IntervalVector::new();
    for r in 0..rules {
        if engine.grammar.rule_by_number.try_get(r).is_some() {
            all.insert(r);
        }
    }
    engine.run_rules_on_single_window(sw, &all).expect("run");
    let mut wins: Vec<_> = engine.doc.stream.previous.clone();
    if let Some(cur) = engine.doc.stream.current {
        wins.push(cur);
    }
    wins.extend(engine.doc.stream.next.iter().copied());
    wins.into_iter()
        .map(|w| {
            let mut out = Vec::new();
            engine.print_single_window(w, &mut out, false, true);
            String::from_utf8(out).expect("utf8")
        })
        .collect()
}

/// Convenience wrapper for single-window tests over [`traced_windows`].
fn traced_window(grammar: &str, cohorts: &[&[&[&str]]]) -> String {
    traced_windows(grammar, cohorts).join("")
}

/// PROTECT blocks removal and modification both directly and through attaching
/// rules: a SELECT matching nothing leaves unprotected readings alone, a safe
/// REMOVE removes an unprotected reading beside a protected one, IFF keeps
/// earlier protected readings when selecting, and attaching rules leave
/// protected readings untouched until UNPROTECT lifts the protection.
// [spec:cg3:req:robustness.protect/test]
#[test]
fn protect_is_honored_directly_and_through_attachments() -> Result<(), String> {
    fn applied() -> [String; 8] {
        let one: &[&[&[&str]]] = &[&[&["p"], &["x"], &["y"]]];
        let pair: &[&[&[&str]]] = &[&[&["p"], &["x"]]];
        let two: &[&[&[&str]]] = &[&[&["n"]], &[&["p"], &["x"], &["y"]]];
        [
            traced_window("PROTECT (p) ; SELECT (missing) ;", one),
            traced_window("PROTECT (p) ; REMOVE (x) ;", pair),
            traced_window("PROTECT (p) ; IFF (x) (0 (x)) ;", one),
            traced_window("PROTECT (p) ; IFF (missing) (0 (x)) ;", one),
            traced_window("PROTECT (p) ; REMOVE (n) (1A (p)) ;", two),
            traced_window("PROTECT (p) ; REMOVE UNSAFE (n) (1A (p)) ;", two),
            traced_window(
                "PROTECT (p) ; SELECT (n) (1A (x)) ; ADD (hit) (n) (1A (p)) ;",
                two,
            ),
            traced_window(
                "PROTECT (p) ; UNPROTECT (n) (1A (p)) ; REMOVE (n) (1A (p)) ;",
                two,
            ),
        ]
    }
    fn protected_kept(outputs: [String; 8]) -> Result<(), String> {
        let expected = [
            "\"<a>\"\n\t\"a\" p PROTECT:1\n\t\"a\" x\n\t\"a\" y\n",
            "\"<a>\"\n\t\"a\" p PROTECT:1\n;\t\"a\" x REMOVE:1\n",
            "\"<a>\"\n\t\"a\" p PROTECT:1 IFF:1\n\t\"a\" x IFF:1\n;\t\"a\" y IFF:1\n",
            "\"<a>\"\n\t\"a\" p PROTECT:1\n\t\"a\" x\n\t\"a\" y\n",
            "\"<a>\"\n\t\"a\" n\n\"<b>\"\n\t\"b\" p PROTECT:1\n\t\"b\" x\n\t\"b\" y\n",
            "\"<a>\"\n\t\"a\" n\n\"<b>\"\n\t\"b\" p PROTECT:1\n\t\"b\" x\n\t\"b\" y\n",
            "\"<a>\"\n\t\"a\" n\n\"<b>\"\n\t\"b\" p PROTECT:1 SELECT:1\n\t\"b\" x SELECT:1\n;\t\"b\" y SELECT:1\n",
            "\"<a>\"\n\t\"a\" n\n\"<b>\"\n\t\"b\" x\n\t\"b\" y\n;\t\"b\" p PROTECT:1 UNPROTECT:1 REMOVE:1\n",
        ];
        for (idx, (got, want)) in outputs.iter().zip(expected).enumerate() {
            if got != want {
                return Err(format!("case {idx} produced:\n{got}\nexpected:\n{want}"));
            }
        }
        Ok(())
    }
    protected_kept(applied())
}

/// REMCOHORT, DELIMIT and WITH act once on every distinct cohort their matched
/// readings attach to (not only the last for REMCOHORT/DELIMIT or the first for
/// WITH), and an attaching DELIMIT runs even from the window's final cohort.
// [spec:cg3:req:robustness.attached-cohort-rules/test]
#[test]
fn remcohort_delimit_with_act_on_all_attached() -> Result<(), String> {
    fn applied() -> [Vec<String>; 7] {
        let four: &[&[&[&str]]] = &[&[&["t1"], &["t2"]], &[&["t1"]], &[&["t2"]], &[&["z"]]];
        let rev: &[&[&[&str]]] = &[&[&["t2"], &["t1"]], &[&["t1"]], &[&["t2"]], &[&["z"]]];
        let dup: &[&[&[&str]]] = &[&[&["n"], &["n", "s"]], &[&["x"]]];
        let last_delimit: &[&[&[&str]]] = &[&[&["x"]], &[&["n"]]];
        [
            traced_windows("LIST X = t1 t2 ; REMCOHORT $$X (1*A $$X) ;", four),
            traced_windows("LIST X = t1 t2 ; DELIMIT $$X (1*A $$X) ;", four),
            traced_windows("LIST X = t1 t2 ; DELIMIT $$X (1*A $$X) ;", rev),
            traced_windows("DELIMIT (n) (-1A (x)) ;", last_delimit),
            traced_windows(
                "LIST X = t1 t2 ; WITH $$X (1*A $$X) { ADD (hit) (*) ; } ;",
                four,
            ),
            traced_windows("WITH (n) (1A (x)) { COPY (dup) (*) ; } ;", dup),
            traced_windows(
                "LIST X = t1 t2 ; WITH $$X (1*A $$X) { REMCOHORT (*) ; } ;",
                four,
            ),
        ]
    }
    fn acted_on_every_cohort(outputs: [Vec<String>; 7]) -> Result<(), String> {
        let [
            rem,
            delim_fwd,
            delim_rev,
            delim_last,
            with_add,
            with_dup,
            with_rem,
        ] = outputs;
        let rem_want = vec![
            "\"<a>\"\n\t\"a\" t1\n\t\"a\" t2\n; \"<b>\"\n;\t\"b\" t1 REMCOHORT:1\n; \"<c>\"\n;\t\"c\" t2 REMCOHORT:1\n\"<d>\"\n\t\"d\" z\n"
                .to_string(),
        ];
        if rem != rem_want {
            return Err(format!(
                "REMCOHORT produced:\n{rem:?}\nexpected:\n{rem_want:?}"
            ));
        }
        let delim_fwd_want = vec![
            "\"<a>\"\n\t\"a\" t1\n\t\"a\" t2\n\"<b>\"\n\t\"b\" t1 DELIMIT:1\n".to_string(),
            "\"<c>\"\n\t\"c\" t2 DELIMIT:1\n".to_string(),
            "\"<d>\"\n\t\"d\" z\n".to_string(),
        ];
        if delim_fwd != delim_fwd_want {
            return Err(format!(
                "DELIMIT (forward) produced:\n{delim_fwd:?}\nexpected:\n{delim_fwd_want:?}"
            ));
        }
        let delim_rev_want = vec![
            "\"<a>\"\n\t\"a\" t2\n\t\"a\" t1\n\"<b>\"\n\t\"b\" t1 DELIMIT:1\n".to_string(),
            "\"<c>\"\n\t\"c\" t2 DELIMIT:1\n".to_string(),
            "\"<d>\"\n\t\"d\" z\n".to_string(),
        ];
        if delim_rev != delim_rev_want {
            return Err(format!(
                "DELIMIT (reverse) produced:\n{delim_rev:?}\nexpected:\n{delim_rev_want:?}"
            ));
        }
        let delim_last_want = vec![
            "\"<a>\"\n\t\"a\" x DELIMIT:1\n".to_string(),
            "\"<b>\"\n\t\"b\" n\n".to_string(),
        ];
        if delim_last != delim_last_want {
            return Err(format!(
                "DELIMIT (from last cohort) produced:\n{delim_last:?}\nexpected:\n{delim_last_want:?}"
            ));
        }
        let with_add_want = vec![
            "\"<a>\"\n\t\"a\" t1\n\t\"a\" t2\n\"<b>\"\n\t\"b\" t1 hit WITH:1 ADD:1\n\"<c>\"\n\t\"c\" t2 hit WITH:1 ADD:1\n\"<d>\"\n\t\"d\" z\n"
                .to_string(),
        ];
        if with_add != with_add_want {
            return Err(format!(
                "WITH ADD produced:\n{with_add:?}\nexpected:\n{with_add_want:?}"
            ));
        }
        let with_dup_want = vec![
            "\"<a>\"\n\t\"a\" n\n\t\"a\" n s\n\"<b>\"\n\t\"b\" x WITH:1\n\t\"b\" x dup WITH:1 COPY:1 COPY:1\n"
                .to_string(),
        ];
        if with_dup != with_dup_want {
            return Err(format!(
                "WITH dedup produced:\n{with_dup:?}\nexpected:\n{with_dup_want:?}"
            ));
        }
        let with_rem_want = vec![
            "\"<a>\"\n\t\"a\" t1\n\t\"a\" t2\n; \"<b>\"\n;\t\"b\" t1 WITH:1 REMCOHORT:1\n; \"<c>\"\n;\t\"c\" t2 WITH:1 REMCOHORT:1\n\"<d>\"\n\t\"d\" z\n"
                .to_string(),
        ];
        if with_rem != with_rem_want {
            return Err(format!(
                "WITH REMCOHORT produced:\n{with_rem:?}\nexpected:\n{with_rem_want:?}"
            ));
        }
        Ok(())
    }
    acted_on_every_cohort(applied())
}

/// Rules with multiple attaching tests, or an attaching test combined with a
/// `jA` / `_ATTACHTO_` reader, keep their authored test order so prior cohorts'
/// failures never hoist a later test ahead of an earlier one and flip which
/// attachment wins (including under `VARYORDER`, templates, and `.cg3b`).
// [spec:cg3:req:robustness.attach-test-order/test]
#[test]
fn multiple_attach_tests_keep_authored_order() -> Result<(), String> {
    fn applied() -> [String; 6] {
        // First `n` passes `(1A (x))` and fails `(2A (y))`; second `n` passes
        // both. Hoisting `(2A (y))` on the first failure would make `(1A (x))`
        // run last on the second `n` and target `<e>` rather than `<f>`.
        let two_a: &[&[&[&str]]] = &[
            &[&["n"]],
            &[&["x"]],
            &[&["z"]],
            &[&["n"]],
            &[&["x"]],
            &[&["y"]],
        ];
        let two_a_text = "\"<a>\"\n\t\"a\" n\n\"<b>\"\n\t\"b\" x\n\"<c>\"\n\t\"c\" z\n\
                          \"<d>\"\n\t\"d\" n\n\"<e>\"\n\t\"e\" x\n\"<f>\"\n\t\"f\" y\n";
        // First `n` passes `(1A (x))` and fails `(0jA (y))`; second `n` has
        // `x y` at `1`, so `(0jA (y))` succeeds only if `(1A (x))` still runs first.
        let jump_a: &[&[&[&str]]] = &[&[&["n"]], &[&["x"]], &[&["n"]], &[&["x", "y"]]];
        [
            traced_window("ADD (hit) (n) (1A (x)) (2A (y)) ;", two_a),
            traced_window("ADD VARYORDER (hit) (n) (1A (x)) (2A (y)) ;", two_a),
            traced_window(
                "TEMPLATE a1 = (1A (x)) ; TEMPLATE a2 = (2A (y)) ; ADD (hit) (n) (T:a1) (T:a2) ;",
                two_a,
            ),
            traced_binary("ADD (hit) (n) (1A (x)) (2A (y)) ;", two_a_text),
            traced_window("ADD (hit) (n) (1A (x)) (0jA (y)) ;", jump_a),
            traced_window("ADD (hit) (n) (1A (x)) (1 _ATTACHTO_ + (y)) ;", jump_a),
        ]
    }
    fn last_authored_attach_wins(outputs: [String; 6]) -> Result<(), String> {
        let two_a_want = "\"<a>\"\n\t\"a\" n\n\"<b>\"\n\t\"b\" x\n\"<c>\"\n\t\"c\" z\n\
                          \"<d>\"\n\t\"d\" n\n\"<e>\"\n\t\"e\" x\n\"<f>\"\n\t\"f\" y hit ADD:1\n";
        let jump_a_want = "\"<a>\"\n\t\"a\" n\n\"<b>\"\n\t\"b\" x\n\
                           \"<c>\"\n\t\"c\" n\n\"<d>\"\n\t\"d\" x y hit ADD:1\n";
        let expected = [
            two_a_want,
            two_a_want,
            two_a_want,
            two_a_want,
            jump_a_want,
            jump_a_want,
        ];
        for (idx, (got, want)) in outputs.iter().zip(expected).enumerate() {
            if got != want {
                return Err(format!("case {idx} produced:\n{got}\nexpected:\n{want}"));
            }
        }
        Ok(())
    }
    last_authored_attach_wins(applied())
}

/// When SETPARENT/SETCHILD rejects a candidate (loop or failed dep_tests) and
/// scans onward, unification bindings from the rejected candidate are restored
/// so they do not constrain later candidates (the Greenlandic SETPARENT:M0561
/// "maani" bug).
// [spec:cg3:req:robustness.dep-onward-unif/test]
#[test]
fn dep_onward_scan_restores_unification_state() -> Result<(), String> {
    fn applied() -> [String; 2] {
        // Mirrors Greenlandic SETPARENT:M0561:
        // <a> is @i-ADVL>; <b> (Abl Sg) -> <d> (Lok Sg) -> <a> forms a loop,
        // so onward scan after rejecting <b> must unbind $$K so <c> (Ins Pl)
        // matches rather than being skipped for not having Abl.
        let loop_case: &[&[&[&str]]] = &[
            &[&["adv"]],
            &[&["head", "abl", "sg"]],
            &[&["head", "ins", "pl"]],
            &[&["head", "lok", "sg"]],
            &[&["end", "nom"]],
        ];
        let loop_grammar = "\
            LIST K = abl ins lok ;\n\
            LIST N = sg pl ;\n\
            SETPARENT (lok) TO (-3 (adv)) ;\n\
            SETPARENT (abl) TO (2 (lok)) ;\n\
            SETPARENT (adv) TO (*1CA (head) + $$K + $$N LINK 1 (*) - $$K - $$N) ;\n";

        // Second case: rejected candidate binds $$K=abl, then next candidate
        // <c> (lok sg) matches the *1CA target set and fails its LINK because
        // <d> shares `sg`, stopping the *1 scan rather than skipping past <c>
        // to <e> (abl sg) — the exact shape of the 3 Greenlandic "maani" sentences.
        let maani_shape: &[&[&[&str]]] = &[
            &[&["adv"]],
            &[&["head", "abl", "sg"]],
            &[&["head", "lok", "sg"]],
            &[&["other", "abs", "sg"]],
            &[&["head", "abl", "sg"]],
            &[&["end", "nom"]],
        ];
        let maani_grammar = "\
            LIST K = abl lok abs ;\n\
            LIST N = sg pl ;\n\
            SETPARENT (abl) TO (-1 (adv)) ;\n\
            SETPARENT (adv) IF (NOT p (*)) TO (*1CA (head) + $$K + $$N LINK 1 (*) - $$K - $$N) ;\n";
        [
            traced_window(loop_grammar, loop_case),
            traced_window(maani_grammar, maani_shape),
        ]
    }
    fn matches_cpp_unification_restore([loop_out, maani_out]: [String; 2]) -> Result<(), String> {
        if !loop_out.contains("\"a\" adv #1->3 SETPARENT:5") {
            return Err(format!(
                "expected <a> to attach to <c> (#1->3):\n{loop_out}"
            ));
        }
        if maani_out.contains("SETPARENT:4") {
            return Err(format!(
                "expected *1CA scan to stop at <c> (lok sg) rather than reaching <e> (abl sg):\n{maani_out}"
            ));
        }
        Ok(())
    }
    matches_cpp_unification_restore(applied())
}
