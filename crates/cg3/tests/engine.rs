//! Engine-phase facet tests for the `GrammarApplicator` core — the port of
//! `src/GrammarApplicator.{hpp,cpp}` + its five `_*.cpp` partials.
//!
//! Fixture-driven: each test runs the `vislcg3` binary over the `test/T_*`
//! golden fixtures that genuinely execute that sub-area's functions (same
//! protocol as `tests/golden.rs` / `test/runall.pl`: cwd = fixture dir, extra
//! flags from `args.txt`, output diffed blank-line-insensitively against
//! `expected.txt`). Functions not reachable from any fixture/flag are called
//! in-process on a directly-constructed `GrammarApplicator`.

// ===========================================================================
// 5. In-process unit calls for functions no fixture/flag reaches:
// - error-fn: the RT-diagnostic label selection ("RT RULE" with a live
//   current_rule, else "RT INPUT" + numLines); emission is deferred I/O in the
//   port, so the returned (label, line) pair is asserted directly.
// - get-grammar-fn: trivial accessor, never called by the engine paths (the
//   parser-helpers trait uses its own `grammar()`); called directly.
// - check-options-fn: C++ `_check_options` is dead code even in the C++ TU
//   (documented as such in the port); exercised directly over its three
//   branches.
// - tag-set-subset-of-t-set-fn: template helper with no live Rust caller;
//   exercised directly against an interned Grammar tag and a hash vector.
// ===========================================================================
// [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.error-fn/test]
// [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.get-grammar-fn/test]
// [spec:cg3:sem:grammar-applicator-match-set.cg3.check-options-fn/test]
// [spec:cg3:sem:grammar-applicator-match-set.cg3.tag-set-subset-of-t-set-fn/test]
#[test]
fn engine_inprocess_error_getters_and_dead_helpers() {
    use cg3::arena::ReadingId;
    use cg3::contextual_test::{POS_CAREFUL, PosFlags};
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::grammar_applicator::match_set::{check_options, tag_set_subset_of_t_set};
    use cg3::sorted_vector::Uint32SortedVector;
    use cg3::tag::TagSortedVector;

    // See also `current_rule_does_not_outlive_the_run` below: the label these
    // return depends on current_rule being unset when no rule is in flight.

    // error(): no current rule -> ("RT INPUT", numLines).
    let mut grammar = cg3::grammar::GrammarCore::default();
    let aa = grammar.allocate_tag("enginetag-aa").unwrap();
    let bb = grammar.allocate_tag("enginetag-bb").unwrap();
    let aa_hash = grammar.single_tags_list[aa.0].hash.get();
    let bb_hash = grammar.single_tags_list[bb.0].hash.get();

    let app = GrammarApplicator::new(grammar.into());
    assert_eq!(app.error("%s: some diagnostic\n", None), ("RT INPUT", 0));
    assert_eq!(app.error_s("%s: %s\n", "detail", None), ("RT INPUT", 0));
    assert_eq!(app.error_ss("%s: %s %s\n", "a", "b", None), ("RT INPUT", 0));

    // get_grammar(): returns the owned grammar (our two tags are interned).
    let g = app.get_grammar();
    assert_eq!(&*g.single_tags_list[aa.0].tag, "enginetag-aa");

    // _check_options: CAREFUL demands all readings matched; DEPREL bypasses;
    // otherwise any match suffices.
    let rv = [ReadingId(0), ReadingId(1)];
    assert!(
        check_options(&rv, PosFlags::empty(), 3),
        "plain: non-empty rv matches"
    );
    assert!(
        !check_options(&[], PosFlags::empty(), 3),
        "plain: empty rv fails"
    );
    assert!(!check_options(&rv, POS_CAREFUL, 3), "careful: 2 of 3 fails");
    assert!(check_options(&rv, POS_CAREFUL, 2), "careful: all match");

    // TagSet_SubsetOf_TSet: {aa} subset-of {aa_hash, bb_hash}; {aa, bb} not
    // subset-of {bb_hash} alone.
    let mut a = TagSortedVector::new();
    a.insert(aa);
    let mut b = Uint32SortedVector::new();
    b.insert(aa_hash);
    b.insert(bb_hash);
    assert!(tag_set_subset_of_t_set(app.get_grammar(), &a, &b));
    a.insert(bb);
    let mut b2 = Uint32SortedVector::new();
    b2.insert(bb_hash);
    assert!(!tag_set_subset_of_t_set(app.get_grammar(), &a, &b2));
}

/// `current_rule` names the rule in flight, and nothing is in flight once a
/// window's rules have run.
///
/// It used to be set on entry to each rule and never cleared, so after the
/// first window it only meant "some rule ran at some point". Stream reading is
/// interleaved with rule running — the reader tests DELIMITERS against each
/// cohort as it reads — so a failure raised while reading a later window was
/// attributed to whichever rule happened to finish last.
///
/// Asserted on the state rather than through a diagnostic because the
/// mislabelling needs a failure that only fires mid-read, which is a far more
/// elaborate fixture than the property is worth. The label itself is pinned by
/// `tools_cli::runtime_input_failure_names_the_input`.
#[test]
fn current_rule_does_not_outlive_the_run() {
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::textual_parser::TextualParser;

    let src = b"DELIMITERS = \"<$.>\" ;\nLIST N = n ;\nSECTION\nSELECT N ;\n";
    let mut parser = TextualParser::new(cg3::grammar::GrammarCore::default(), false);
    parser
        .parse_grammar_named(src, "current-rule.cg3")
        .expect("grammar parses");
    let grammar = parser.grammar.finish().expect("reindex");

    let mut app = GrammarApplicator::new(grammar.into());
    app.set_grammar().expect("applicator setup");
    let mut cursor = std::io::Cursor::new(b"\"<a>\"\n\t\"a\" n\n\n\"<b>\"\n\t\"b\" n\n\n".to_vec());
    let mut out: Vec<u8> = Vec::new();
    app.run_grammar_on_text(&mut cursor, &mut out)
        .expect("the run completes");

    assert!(
        app.scratch.current_rule.is_none(),
        "a rule that has finished must not still be the current rule"
    );
}

/// The stream's tag type flags are the RUN's, not the grammar's.
///
/// A mapped tag read off the stream gets `T_MAPPING` stamped on it, and a
/// runtime regex/icase tag stamps `T_TEXTUAL` across the whole arena. The C++
/// writes both into the loaded `Tag`, which is why a grammar cannot be shared:
/// two pipelines applying different streams would overwrite each other's flags,
/// and a `.cg3b` written after a run would carry them. Here the writes land in
/// `Grammar::tag_flags` and `Tag::r#type` keeps the value the loader gave it.
///
/// `@dyn` deliberately appears nowhere in the grammar, so the tag is interned
/// by the stream reader and its load-time flags genuinely lack `T_MAPPING` —
/// a tag the grammar already listed would be indistinguishable either way.
#[test]
fn runtime_tag_flags_do_not_reach_the_grammar() {
    use cg3::grammar::Grammar;
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::textual_parser::TextualParser;

    let src = b"DELIMITERS = \"<$.>\" ;\nLIST N = n ;\nSECTION\nSELECT N ;\n";
    let mut parser = TextualParser::new(cg3::grammar::GrammarCore::default(), false);
    parser
        .parse_grammar_named(src, "tag-flags.cg3")
        .expect("grammar parses");
    let grammar = parser.grammar.finish().expect("reindex");
    let grammar = Grammar::from(grammar);

    // Materialised flags are exactly the load-time ones, for every live tag.
    for i in 0..grammar.single_tags_list.capacity() {
        if let Some(t) = grammar.single_tags_list.try_get(i) {
            assert_eq!(
                grammar.tag_type(cg3::arena::TagId(i)),
                t.r#type,
                "tag {i} materialised with flags the loader never set"
            );
        }
    }
    let before: Vec<Option<cg3::tag::TagType>> = (0..grammar.single_tags_list.capacity())
        .map(|i| grammar.single_tags_list.try_get(i).map(|t| t.r#type))
        .collect();

    let mut app = GrammarApplicator::new(grammar);
    app.set_grammar().expect("applicator setup");
    app.cfg.apply_mappings = true;
    let mut cursor = std::io::Cursor::new(b"\"<a>\"\n\t\"a\" n @dyn\n\n".to_vec());
    let mut out: Vec<u8> = Vec::new();
    app.run_grammar_on_text(&mut cursor, &mut out)
        .expect("the run completes");

    let grammar = &app.grammar;
    for (i, was) in before.iter().enumerate() {
        if let Some(was) = was {
            assert_eq!(
                grammar.single_tags_list[i as u32].r#type, *was,
                "the run rewrote tag {i}'s load-time flags"
            );
        }
    }

    let dyn_id = grammar
        .single_tags()
        .find(cg3::inlines::hash_value_str("@dyn", 0))
        .get()
        .1;
    assert_eq!(
        &*grammar.single_tags_list[dyn_id.0].tag, "@dyn",
        "the stream's mapped tag was interned"
    );
    assert!(
        grammar.tag_type(dyn_id).intersects(cg3::tag::T_MAPPING),
        "the run must see the stream tag as mapped"
    );
    assert!(
        !grammar.single_tags_list[dyn_id.0]
            .r#type
            .intersects(cg3::tag::T_MAPPING),
        "T_MAPPING belongs to the run, not to the interned Tag"
    );
}

/// Interning at runtime still dedups against the tags the grammar was compiled
/// with, including the ones the parser had to park at a seeded hash.
///
/// `single_tags` is two maps now — the core's load-time entries and the run's
/// own — and `addTag` dedups by walking `hash + seed` upwards until a key
/// nothing answers for. A probe that consulted only the run's half would find
/// `hash + 0` free on the first step and mint a SECOND id for text the core
/// already has, and two ids for one text silently changes what matches what.
///
/// `"aac0c"` and `"aaepa"` hash to the same `hash_value_str`, so the
/// grammar parks the second at `hash + 1`: re-interning THAT one only comes
/// back with the core's id if step 0 saw the core's `"aac0c"` sitting in the
/// way and kept walking.
#[test]
fn runtime_interning_dedups_against_the_shared_core() {
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::tag::TagType;
    use cg3::textual_parser::TextualParser;

    let src = b"DELIMITERS = \"<$.>\" ;\nLIST N = n aac0c aaepa ;\nSECTION\nSELECT N ;\n";
    let mut parser = TextualParser::new(cg3::grammar::GrammarCore::default(), false);
    parser
        .parse_grammar_named(src, "collide.cg3")
        .expect("grammar parses");
    let grammar = parser.grammar.finish().expect("reindex");

    let collide_hash = cg3::inlines::hash_value_str("aac0c", 0);
    assert_eq!(
        collide_hash,
        cg3::inlines::hash_value_str("aaepa", 0),
        "the fixture's two texts must genuinely collide"
    );
    let seed0 = grammar.single_tags().find(collide_hash).get().1;
    let seed1 = grammar
        .single_tags()
        .find(collide_hash.wrapping_add(1))
        .get()
        .1;
    assert_eq!(&*grammar.single_tags_list[seed0.0].tag, "aac0c");
    assert_eq!(
        &*grammar.single_tags_list[seed1.0].tag, "aaepa",
        "the colliding tag must be parked one seed along"
    );

    let core_len = grammar.single_tags_list.capacity();
    let num_tags = grammar.num_tags;

    let mut app = GrammarApplicator::new(grammar.into());
    app.set_grammar().expect("applicator setup");
    // setGrammar's own begin/end/subst/mprefix tags are already the run's.
    let after_setup = app.grammar.single_tags_list.capacity();

    // Both come back as the CORE's tags — the un-seeded one at step 0, the
    // seeded one only because step 0 saw the core's entry and walked on.
    assert_eq!(
        app.add_tag("aac0c", TagType::empty()).expect("interned"),
        seed0
    );
    assert_eq!(
        app.add_tag("aaepa", TagType::empty()).expect("interned"),
        seed1
    );

    // A text the grammar does not have is the run's, and lands above the core.
    let fresh = app
        .add_tag("aaqqz", TagType::empty())
        .expect("a fresh tag interns");
    assert!(
        fresh.0 >= core_len,
        "a tag the grammar never had belongs to the run, not to the core"
    );
    assert_eq!(
        app.add_tag("aaqqz", TagType::empty()).expect("interned"),
        fresh,
        "the run dedups against its own tags too"
    );
    assert_eq!(
        app.grammar
            .single_tags()
            .find(cg3::inlines::hash_value_str("aaqqz", 0))
            .get()
            .1,
        fresh,
        "the hash index spans the run's half"
    );

    // And the grammar itself did not grow: a `.cg3b` written after this run
    // serialises `num_tags` core tags, the same ones it would have before.
    assert_eq!(app.grammar.core().single_tags_list.capacity(), core_len);
    assert_eq!(app.grammar.num_tags, num_tags);
    assert_eq!(app.grammar.single_tags_list.capacity(), after_setup + 1);
}

/// The payoff, end to end: one loaded grammar's core read from several threads
/// at once, which is what a process running N pipelines off one grammar does.
#[test]
fn a_loaded_core_is_shareable() {
    use cg3::textual_parser::TextualParser;

    let src = b"DELIMITERS = \"<$.>\" ;\nLIST N = n ;\nSECTION\nSELECT N ;\n";
    let mut parser = TextualParser::new(cg3::grammar::GrammarCore::default(), false);
    parser
        .parse_grammar_named(src, "shared.cg3")
        .expect("grammar parses");
    let grammar = parser.grammar.finish().expect("reindex");

    let core = std::sync::Arc::new(grammar);
    let tags = core.single_tags_list.capacity();
    let readers: Vec<_> = (0..4)
        .map(|_| {
            let core = std::sync::Arc::clone(&core);
            std::thread::spawn(move || core.single_tags_list.capacity())
        })
        .collect();
    for r in readers {
        assert_eq!(r.join().expect("reader thread"), tags);
    }
}

/// Two pipelines over ONE grammar — the thing the whole split was for.
///
/// Both applicators are built from the same `Arc<GrammarCore>`: no second
/// parse, no second copy of the sets, rules, contexts or load-time tags. Each
/// then applies a stream that interns a tag the other never sees, and has to
/// emit exactly what it would have emitted owning the grammar outright.
///
/// The two run tags land at the SAME id — each overlay numbers its own tags
/// from the core's capacity up — which is the sharpest form the isolation takes:
/// one shared arena would have had to give them different ids, and one shared
/// overlay would have shown each run the other's tag at that id.
#[test]
fn two_pipelines_share_one_grammar_core() {
    use cg3::arena::TagId;
    use cg3::grammar::GrammarCore;
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::inlines::hash_value_str;
    use cg3::tag::T_MAPPING;
    use cg3::textual_parser::TextualParser;
    use std::sync::Arc;

    const SRC: &[u8] =
        b"DELIMITERS = \"<$.>\" ;\nLIST N = n ;\nLIST V = v ;\nSECTION\nSELECT N ;\n";
    const STREAM_A: &[u8] = b"\"<wa>\"\n\t\"wa\" n @a-only\n\t\"wa\" v\n\n";
    const STREAM_B: &[u8] = b"\"<wb>\"\n\t\"wb\" n @b-only\n\t\"wb\" v\n\n";

    fn load() -> GrammarCore {
        let mut parser = TextualParser::new(GrammarCore::default(), false);
        parser
            .parse_grammar_named(SRC, "shared-core.cg3")
            .expect("grammar parses");
        parser.grammar.finish().expect("reindex")
    }

    fn owned() -> GrammarApplicator {
        let mut app = GrammarApplicator::new(load().into());
        app.set_grammar().expect("applicator setup");
        app
    }

    fn apply(app: &mut GrammarApplicator, stream: &[u8]) -> String {
        app.cfg.apply_mappings = true;
        let mut out: Vec<u8> = Vec::new();
        app.run_grammar_on_text(&mut std::io::Cursor::new(stream.to_vec()), &mut out)
            .expect("the run completes");
        String::from_utf8(out).expect("utf-8 output")
    }

    // What each stream produces down the load-then-run path — the behaviour the
    // golden corpus already pins, and the definition of "correct" here.
    let want_a = apply(&mut owned(), STREAM_A);
    let want_b = apply(&mut owned(), STREAM_B);
    assert_ne!(want_a, want_b, "the two streams must be distinguishable");

    // One grammar, loaded once, held the way a host holds it.
    let core = Arc::new(load());
    let core_tags = core.single_tags_list.capacity();
    let core_hashes = core.tags_by_hash.size();

    let mut a = GrammarApplicator::from_core(Arc::clone(&core)).expect("pipeline a");
    let mut b = GrammarApplicator::from_core(Arc::clone(&core)).expect("pipeline b");
    assert_eq!(
        Arc::strong_count(&core),
        5,
        "this handle plus two per pipeline (its grammar's, and the one its \
         engine lends the matcher) — all on ONE core"
    );
    assert!(
        std::ptr::eq(a.grammar.core(), &*core) && std::ptr::eq(b.grammar.core(), &*core),
        "both pipelines must read the same grammar, not a copy of it"
    );

    assert_eq!(apply(&mut a, STREAM_A), want_a, "shared core, same output");
    assert_eq!(apply(&mut b, STREAM_B), want_b, "shared core, same output");

    // Neither run can see the other's tags.
    let (ha, hb) = (hash_value_str("@a-only", 0), hash_value_str("@b-only", 0));
    let ia = a.grammar.single_tags().find(ha);
    let ib = b.grammar.single_tags().find(hb);
    assert_ne!(ia, a.grammar.single_tags().end(), "a interned its own tag");
    assert_ne!(ib, b.grammar.single_tags().end(), "b interned its own tag");
    assert_eq!(
        a.grammar.single_tags().find(hb),
        a.grammar.single_tags().end(),
        "a must not see b's tag"
    );
    assert_eq!(
        b.grammar.single_tags().find(ha),
        b.grammar.single_tags().end(),
        "b must not see a's tag"
    );

    let (ia, ib) = (ia.get().1, ib.get().1);
    assert_eq!(ia, ib, "each overlay numbers its own tags from the core up");
    assert_eq!(&*a.grammar.single_tags_list[ia.0].tag, "@a-only");
    assert_eq!(&*b.grammar.single_tags_list[ib.0].tag, "@b-only");
    assert!(a.grammar.tag_type(ia).intersects(T_MAPPING));
    assert!(b.grammar.tag_type(ib).intersects(T_MAPPING));

    // And nothing either run did reached the grammar they share: same tags,
    // same hash entries, and every core tag's flags still the loader's in both.
    assert_eq!(core.single_tags_list.capacity(), core_tags);
    assert_eq!(core.tags_by_hash.size(), core_hashes);
    for i in 0..core_tags {
        if let Some(t) = core.single_tags_list.try_get(i) {
            assert_eq!(a.grammar.tag_type(TagId(i)), t.r#type, "a rewrote tag {i}");
            assert_eq!(b.grammar.tag_type(TagId(i)), t.r#type, "b rewrote tag {i}");
        }
    }
    assert_eq!(
        Arc::strong_count(&core),
        5,
        "still one core after both runs, with the same handles on it"
    );
}

/// A rule tried on a cohort and found not to apply is recorded in the
/// applicator's rule/cohort index, so later passes over the unchanged window
/// skip it: one rule, one candidate cohort, one pair.
// [spec:cg3:def:grammar-applicator.cg3.grammar-applicator+5/test]
#[test]
fn the_index_records_a_tried_pair() -> Result<(), String> {
    use cg3::grammar::GrammarCore;
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::textual_parser::TextualParser;
    use std::sync::Arc;

    fn pairs_after_run(grammar: &str, stream: &str) -> usize {
        let mut parser = TextualParser::new(GrammarCore::default(), false);
        parser
            .parse_grammar_named(grammar.as_bytes(), "index.cg3")
            .expect("grammar parses");
        let core = parser.grammar.finish().expect("reindex");
        let mut app = GrammarApplicator::from_core(Arc::new(core)).expect("applicator");
        let mut out: Vec<u8> = Vec::new();
        app.run_grammar_on_text(
            &mut std::io::Cursor::new(stream.as_bytes().to_vec()),
            &mut out,
        )
        .expect("the run completes");
        app.scratch.index_rule_cohort_no.size()
    }
    fn one_pair(pairs: usize) -> Result<(), String> {
        if pairs != 1 {
            return Err(format!("the index holds {pairs} pairs, not 1"));
        }
        Ok(())
    }
    one_pair(pairs_after_run(
        "DELIMITERS = \"<.>\" ;\nLIST N = n ;\nLIST X = x ;\nSECTION\nREMOVE N (0 X) ;\n",
        "\"<w>\"\n\t\"w\" n\n\t\"w\" v\n",
    ))
}

/// A failed `(0 SgNom)` on a cohort's main readings does not stop a later
/// `(0/1 SgNom)` from finding SgNom on a sub-reading. vislcg3 marks the set
/// impossible for the whole cohort after the first test and skips the second
/// rule; the port keeps the bit and applies it, as the test reads
/// (divvun/cg3-rs#3, from lang-sme's disambiguator).
// [spec:cg3:sem:grammar-applicator-match-set.cg3.grammar-applicator.does-set-match-cohort-normal-fn+1/test]
// [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.does-set-match-cohort-normal-fn+1/test]
#[test]
fn a_failed_main_test_leaves_subreadings_testable() -> Result<(), String> {
    use cg3::grammar::GrammarCore;
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::textual_parser::TextualParser;
    use std::sync::Arc;

    const GRAMMAR: &str = "DELIMITERS = \"<.>\" ;\n\
        LIST SgGen = Cmp/SgGen ;\nLIST SgNom = Cmp/SgNom ;\nSECTION\n\
        REMOVE SgGen (0 SgNom) ;\nREMOVE SUB:1 SgGen (0/1 SgNom) ;\n";
    const STREAM: &str = "\"<ealáhusovddideami->\"\n\
        \t\"ovddideapmi\" N Cmp/SgGen\n\t\t\"ealáhus\" N Cmp/SgGen\n\
        \t\"ovddideapmi\" N Cmp/SgGen\n\t\t\"ealáhus\" N Cmp/SgNom\n\
        \t\"ealáhusovddideapmi\" N Cmp/SgGen\n";

    fn applied(grammar: &str, stream: &str) -> String {
        let mut parser = TextualParser::new(GrammarCore::default(), false);
        parser
            .parse_grammar_named(grammar.as_bytes(), "subreading.cg3")
            .expect("grammar parses");
        let core = parser.grammar.finish().expect("reindex");
        let mut app = GrammarApplicator::from_core(Arc::new(core)).expect("applicator");
        let mut out: Vec<u8> = Vec::new();
        app.run_grammar_on_text(
            &mut std::io::Cursor::new(stream.as_bytes().to_vec()),
            &mut out,
        )
        .expect("the run completes");
        String::from_utf8(out).expect("utf-8 output")
    }
    fn sub_rule_applied(output: String) -> Result<(), String> {
        let port = "\"<ealáhusovddideami->\"\n\
            \t\"ovddideapmi\" N Cmp/SgGen\n\t\t\"ealáhus\" N Cmp/SgNom\n\
            \t\"ealáhusovddideapmi\" N Cmp/SgGen\n";
        if output == STREAM {
            return Err("the SUB:1 rule was skipped, as vislcg3 skips it".into());
        }
        if output != port {
            return Err(format!("unexpected output:\n{output}"));
        }
        Ok(())
    }
    sub_rule_applied(applied(GRAMMAR, STREAM))
}

/// An applicator whose grammar is replaced whole runs the new one.
///
/// The applicator keeps its own handle on the grammar's core so its engine can
/// lend the matcher tags without borrowing the grammar, and some tools assign
/// `grammar` directly. The composite sets give each grammar a nested trie level,
/// which the matcher reads through that handle; a handle left on the old core
/// fails `TagStore::view`'s check in a test build, and would read the old
/// grammar's tags in a release one.
#[test]
fn the_matcher_reads_a_replaced_grammar() {
    use cg3::grammar::{Grammar, GrammarCore};
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::textual_parser::TextualParser;
    use std::sync::Arc;

    const NOUNS: &[u8] = b"DELIMITERS = \"<$.>\" ;\nLIST N = (n sg) ;\nSECTION\nSELECT N ;\n";
    const VERBS: &[u8] = b"DELIMITERS = \"<$.>\" ;\nLIST V = (v pres) ;\nSECTION\nSELECT V ;\n";
    const STREAM: &[u8] = b"\"<w>\"\n\t\"w\" n sg\n\t\"w\" v pres\n\n";

    fn load(src: &[u8]) -> GrammarCore {
        let mut parser = TextualParser::new(GrammarCore::default(), false);
        parser
            .parse_grammar_named(src, "swap.cg3")
            .expect("grammar parses");
        parser.grammar.finish().expect("reindex")
    }
    fn apply(app: &mut GrammarApplicator) -> String {
        let mut out: Vec<u8> = Vec::new();
        app.run_grammar_on_text(&mut std::io::Cursor::new(STREAM.to_vec()), &mut out)
            .expect("the run completes");
        String::from_utf8(out).expect("utf-8 output")
    }

    let mut fresh = GrammarApplicator::from_core(Arc::new(load(VERBS))).expect("verbs");
    let want = apply(&mut fresh);

    let mut app = GrammarApplicator::from_core(Arc::new(load(NOUNS))).expect("nouns");
    let nouns = apply(&mut app);
    assert_ne!(nouns, want, "the two grammars must select differently");

    app.grammar = Grammar::from_core(Arc::new(load(VERBS)));
    app.set_grammar().expect("applicator setup");
    assert_eq!(apply(&mut app), want);
}

/// A grammar someone is applying can be written out while they hold it.
///
/// Neither writer changes what it serialises, so both read a shared
/// `GrammarCore`: a pipeline keeps its handle across the writes, and writing
/// again gives the same bytes.
// [spec:cg3:req:embed.write-binary/test]
// [spec:cg3:req:embed.write-text/test]
#[test]
fn shared_core_writes_while_a_pipeline_holds_it() {
    use cg3::binary_grammar::write_binary_grammar;
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::grammar_writer::GrammarWriter;
    use cg3::textual_parser::TextualParser;
    use std::sync::Arc;

    let src = b"DELIMITERS = \"<$.>\" ;\nLIST N = n ;\nSECTION\nSELECT N ;\n";
    let mut parser = TextualParser::new(cg3::grammar::GrammarCore::default(), false);
    parser
        .parse_grammar_named(src, "writers.cg3")
        .expect("grammar parses");
    let core = Arc::new(parser.grammar.finish().expect("reindex"));
    let pipeline = GrammarApplicator::from_core(Arc::clone(&core)).expect("pipeline");

    let write = || {
        let mut blob = Vec::new();
        write_binary_grammar(&core, &mut blob).expect("a shared grammar writes");
        let mut text = Vec::new();
        GrammarWriter::new(&core).write_grammar(&core, &mut text);
        (blob, text)
    };
    let first = write();
    assert!(!first.0.is_empty() && !first.1.is_empty());
    assert_eq!(write(), first, "a second write gives the same bytes");
    assert_eq!(
        Arc::strong_count(&core),
        3,
        "the pipeline still holds it, through its grammar and its engine's lending handle"
    );
    drop(pipeline);
}

// [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.add-tag-to-reading-fn/test]
// [spec:cg3:sem:grammar-applicator-reflow.cg3.grammar-applicator.add-tag-to-reading-fn/test]
#[test]
fn add_tag_reflow_ignores_non_dependency_union_roles() {
    use cg3::grammar::Grammar;
    use cg3::grammar::TagSpace;
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::reading::alloc_reading;
    use cg3::tag::{T_NUMERIC_MATH, Tag};

    let mut app = GrammarApplicator::new(Grammar::default());
    let mut engine = app.engine();
    let reading = alloc_reading(&mut engine.doc.store, None);

    let mut numeric = Tag {
        tag: "<number=1+2>".into(),
        ..Tag::default()
    };
    numeric.parse_numeric(true).expect("a valid expression");
    assert!(numeric.r#type.intersects(T_NUMERIC_MATH));
    assert_ne!(numeric.comparison_offset(), 0);
    let tag = engine.grammar.add_tag(numeric);
    let hash = engine.grammar.single_tags_list[tag.0].hash.get();

    engine
        .add_tag_to_reading_rehash(reading, tag, false)
        .expect("the reading takes the tag");

    assert!(
        engine
            .doc
            .store
            .readings
            .get(reading.0)
            .tags_list
            .contains(&hash)
    );
}

// [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.add-tag-to-reading-fn/test]
// [spec:cg3:sem:grammar-applicator-reflow.cg3.grammar-applicator.add-tag-to-reading-fn/test]
#[test]
fn add_tag_reflow_preserves_dependency_parent() {
    use cg3::cohort::alloc_cohort;
    use cg3::grammar::Grammar;
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::reading::alloc_reading;
    use cg3::single_window::alloc_swindow;
    use cg3::tag::{T_DEPENDENCY, TagType};
    use cg3::types::GlobalNumber;

    let mut app = GrammarApplicator::new(Grammar::default());
    app.cfg.parse_dep = true;
    let mut engine = app.engine();
    let window = alloc_swindow(&mut engine.doc.store, None);
    let cohort = alloc_cohort(&mut engine.doc.store, Some(window));
    let reading = alloc_reading(&mut engine.doc.store, Some(cohort));
    let tag = engine
        .add_tag("#7->3", TagType::empty())
        .expect("tag interns");
    assert!(
        engine.grammar.single_tags_list[tag.0]
            .r#type
            .intersects(T_DEPENDENCY)
    );

    engine
        .add_tag_to_reading_rehash(reading, tag, false)
        .expect("the reading takes the tag");

    let cohort = engine.doc.store.cohorts.get(cohort.0);
    assert_eq!(cohort.dep_self, Some(GlobalNumber(7)));
    assert_eq!(cohort.dep_parent, Some(GlobalNumber(3)));
}

// [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.add-tag-to-reading-fn/test]
// [spec:cg3:sem:grammar-applicator-reflow.cg3.grammar-applicator.add-tag-to-reading-fn/test]
#[test]
fn add_tag_reflow_preserves_relation_target() {
    use cg3::cohort::alloc_cohort;
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::reading::alloc_reading;
    use cg3::single_window::alloc_swindow;
    use cg3::tag::{T_RELATION, TagType};

    let mut grammar = cg3::grammar::GrammarCore::default();
    grammar.has_relations = true;
    let mut app = GrammarApplicator::new(grammar.into());
    let mut engine = app.engine();
    let window = alloc_swindow(&mut engine.doc.store, None);
    let cohort = alloc_cohort(&mut engine.doc.store, Some(window));
    let reading = alloc_reading(&mut engine.doc.store, Some(cohort));
    let tag = engine
        .add_tag("R:linked:3", TagType::empty())
        .expect("tag interns");
    let relation = &engine.grammar.single_tags_list[tag.0];
    assert!(relation.r#type.intersects(T_RELATION));
    assert_eq!(relation.dep_parent(), 3);
    let relation_hash = relation.comparison_hash;

    engine
        .add_tag_to_reading_rehash(reading, tag, false)
        .expect("the reading takes the tag");

    let targets = engine
        .doc
        .store
        .cohorts
        .get(cohort.0)
        .relations_input
        .get(&relation_hash);
    assert!(targets.is_some_and(|targets| targets.contains(3)));
}

// ===========================================================================
// 11b. Hash-table keys from the stream. Stream variables and dependency and
// relation numbers land in the flat hash containers, whose probe must end
// however many tombstones a long stream leaves, and whose two sentinel keys
// must never arrive from input.
// ===========================================================================

/// Parse `grammar` and run the CG text stream `input` through it in-process.
fn run_text(grammar: &[u8], input: &str) -> Result<String, cg3::error::Cg3Error> {
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::textual_parser::TextualParser;

    let mut parser = TextualParser::new(cg3::grammar::GrammarCore::default(), false);
    parser
        .parse_grammar_named(grammar, "keys.cg3")
        .expect("grammar parses");
    let grammar = parser.grammar.finish().expect("reindex");
    let mut app = GrammarApplicator::new(grammar.into());
    app.set_grammar().expect("applicator setup");
    let mut cursor = std::io::Cursor::new(input.as_bytes().to_vec());
    let mut out: Vec<u8> = Vec::new();
    app.run_grammar_on_text(&mut cursor, &mut out)?;
    Ok(String::from_utf8(out).expect("UTF-8 output"))
}

/// One variable held throughout, then `cycles` rounds of `round(i)` stream
/// commands, then a cohort.
fn variable_churn(held: &str, cycles: usize, round: impl Fn(usize) -> String) -> String {
    let mut s = format!("<STREAMCMD:{held}>\n");
    for i in 0..cycles {
        s.push_str(&round(i));
    }
    s.push_str("\"<w>\"\n\t\"w\" n\n");
    s
}

/// A stream that sets and removes variables for as long as it runs fills the
/// variable tables with tombstones until no empty slot is left; removing a
/// variable neither table holds then used to probe forever. The first stream
/// saturates the set-variable map, the second the removed-variable set.
// [spec:cg3:req:robustness.hash-probe-bounded/test]
// [spec:cg3:sem:flat-unordered-map.cg3.flat-unordered-map.erase-fn+1/test]
// [spec:cg3:sem:flat-unordered-set.cg3.flat-unordered-set.erase-fn+1/test]
#[test]
fn variable_churn_does_not_hang_the_stream() {
    let grammar = b"DELIMITERS = \"<$.>\" ;\nLIST N = n ;\nSECTION\nSELECT N ;\n";
    let map_churn = variable_churn("SETVAR:keep=x", 2000, |i| {
        format!("<STREAMCMD:SETVAR:v{i}=a>\n<STREAMCMD:REMVAR:v{i}>\n<STREAMCMD:REMVAR:z{i}>\n")
    });
    let set_churn = variable_churn("REMVAR:keep", 2000, |i| {
        format!("<STREAMCMD:REMVAR:v{i}>\n<STREAMCMD:SETVAR:v{i}=a>\n<STREAMCMD:SETVAR:w{i}=a>\n")
    });
    for input in [map_churn, set_churn] {
        let out = run_text(grammar, &input).expect("the churned stream runs");
        assert!(
            out.contains("\"<w>\""),
            "the cohort after the churn is lost"
        );
    }
}

/// A dependency grammar: the window's dependency map is built and probed.
const DEP_GRAMMAR: &[u8] = b"DELIMITERS = \"<$.>\" ;\nADD (@child) (*) (p (*)) ;\n";

/// A dependency or relation number equal to a hash-table sentinel is refused
/// where the stream tag is parsed, naming the tag and what it was read as; it
/// used to reach the dependency or relation map and trip its sentinel assert.
// [spec:cg3:req:robustness.reserved-keys/test]
#[test]
fn reserved_numbers_in_stream_tags_are_refused() {
    use cg3::error::{Cg3Error, NumberRole, RunError};

    let cases = [
        ("#-1->2", NumberRole::DependencySelf, u32::MAX),
        ("#1->-2", NumberRole::DependencyParent, u32::MAX - 1),
        ("#1->4294967294", NumberRole::DependencyParent, u32::MAX - 1),
        ("ID:4294967294", NumberRole::RelationId, u32::MAX - 1),
        ("ID:4294967295", NumberRole::RelationId, u32::MAX),
        ("R:x:-2", NumberRole::RelationTarget, u32::MAX - 1),
    ];
    for (tag, role, value) in cases {
        let input = format!("\"<a>\"\n\t\"a\" n #1->2\n\"<b>\"\n\t\"b\" n {tag}\n");
        match run_text(DEP_GRAMMAR, &input) {
            Err(Cg3Error::Run(RunError::ReservedNumber { source, .. })) => {
                assert_eq!(
                    (&*source.text, source.role, source.value),
                    (tag, role, value)
                );
            }
            other => panic!("{tag}: expected a reserved-number refusal, got {other:?}"),
        }
    }
}

/// `#x->-1` is the C++'s `DEP_NO_PARENT`: the cohort has no parent, and the
/// stream runs. It used to be kept as parent 4294967295 and looked up.
// [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.add-tag-to-reading-fn/test]
// [spec:cg3:sem:grammar-applicator-reflow.cg3.grammar-applicator.add-tag-to-reading-fn/test]
#[test]
fn dependency_parent_minus_one_is_no_parent() {
    let input = "\"<a>\"\n\t\"a\" n #1->-1\n\"<b>\"\n\t\"b\" n #2->1\n";
    let out = run_text(DEP_GRAMMAR, input).expect("the stream runs");
    let reading = |base: &str| {
        out.lines()
            .find(|l| l.contains(base))
            .unwrap_or_else(|| panic!("{base} lost:\n{out}"))
            .to_string()
    };
    let a = reading("\"a\"");
    assert!(a.contains("#1->1") && !a.contains("@child"), "{out}");
    assert!(reading("\"b\"").contains("@child"), "{out}");
}

// ===========================================================================
// 13. Every grammar that loads runs on every input
// (`[spec:cg3:req:robustness.accepted-grammars-run]`). Each grammar and input
// below panicked; each now runs, or stops with a run error naming the rule.
// ===========================================================================

/// Parse `grammar`, apply it to the CG text `input` with `configure` applied
/// to the engine options, and return the output or the run's error.
fn apply_grammar(
    grammar: &str,
    input: &str,
    configure: fn(&mut cg3::grammar_applicator::EngineConfig),
) -> Result<String, cg3::error::Cg3Error> {
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::textual_parser::TextualParser;

    let mut parser = TextualParser::new(cg3::grammar::GrammarCore::default(), false);
    parser
        .parse_grammar_named(grammar.as_bytes(), "robustness.cg3")
        .expect("grammar parses");
    let core = parser.grammar.finish().expect("reindex");
    let mut app = GrammarApplicator::new(core.into());
    app.set_grammar().expect("applicator setup");
    configure(&mut app.cfg);
    let mut cursor = std::io::Cursor::new(input.as_bytes().to_vec());
    let mut out: Vec<u8> = Vec::new();
    app.run_grammar_on_text(&mut cursor, &mut out)?;
    Ok(String::from_utf8(out).expect("output is UTF-8"))
}

/// [`apply_grammar`] with the default engine options.
fn apply(grammar: &str, input: &str) -> Result<String, cg3::error::Cg3Error> {
    apply_grammar(grammar, input, |_| {})
}

/// Why a run stopped at a rule it could not apply, and the rule's line.
fn inapplicable(result: Result<String, cg3::error::Cg3Error>) -> (String, u32) {
    use cg3::error::{Cg3Error, ParseErrorKind, RunError};
    match result {
        Err(Cg3Error::Run(RunError::RuleInapplicable { source, .. })) => match &source.kind {
            ParseErrorKind::RuleInapplicable(why) => (format!("{why:?}"), source.line),
            other => panic!("a rule failure carries its reason, not {other:?}"),
        },
        other => panic!("expected the run to stop at the rule, got {other:?}"),
    }
}

/// `a(N) b(V,N) c(N) .` — one window.
const ABC: &str =
    "\"<a>\"\n\t\"a\" N\n\"<b>\"\n\t\"b\" V\n\t\"b\" N\n\"<c>\"\n\t\"c\" N\n\"<.>\"\n\t\".\" CLB\n";

/// A careful context that attaches gives SELECT, REMOVE and COPY the reading
/// head it matched, as a normal one does. The careful matcher recorded only
/// the sub-reading, so all three dereferenced a missing reading.
// [spec:cg3:req:robustness.accepted-grammars-run/test]
// [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.does-set-match-cohort-careful-fn+1/test]
// [spec:cg3:sem:grammar-applicator-match-set.cg3.grammar-applicator.does-set-match-cohort-careful-fn+1/test]
#[test]
fn careful_attaching_context_acts_on_its_reading() {
    let head = "DELIMITERS = \"<.>\" ;\n";
    let cv = "\"<a>\"\n\t\"a\" N\n\"<b>\"\n\t\"b\" V\n\t\"b\" N\n\"<c>\"\n\t\"c\" N\n\t\"c\" V\n";
    let out = apply(&format!("{head}SELECT (V) (-1CA (*)) ;"), cv).expect("SELECT runs");
    assert!(
        out.contains("\"<b>\"\n\t\"b\" N\n\"<c>\""),
        "SELECT keeps the attached cohort's matched reading:\n{out}"
    );
    apply(&format!("{head}REMOVE (V) (1CA (*)) ;"), ABC).expect("REMOVE runs");
    let out = apply(&format!("{head}COPY (Y) (V) (1CA (*)) ;"), ABC).expect("COPY runs");
    assert!(
        out.contains("\t\"c\" N Y\n"),
        "COPY copies the attached reading:\n{out}"
    );
}

/// An attaching context that matched the wordform-line tags has no reading
/// for SELECT, REMOVE or COPY to act on.
// [spec:cg3:req:robustness.accepted-grammars-run/test]
#[test]
fn attaching_to_wordform_tags_is_a_run_error() {
    let input = "\"<a>\"\n\t\"a\" N\n\"<b>\"\n\t\"b\" V\n\t\"b\" N\n\"<c>\" WTAG\n\t\"c\" N\n";
    for rule in ["SELECT (V)", "REMOVE (V)", "COPY (Y) (V)"] {
        let (why, line) = inapplicable(apply(&format!("\n{rule} (1A (WTAG)) ;"), input));
        assert!(why.starts_with("AttachedToWordformTags"), "{rule}: {why}");
        assert_eq!(line, 2, "{rule}: the error names the rule's line");
    }
}

/// A tag list a cohort cannot be built from is refused when the rule fires:
/// no wordform first, or a tag before any baseform. The first used to leave a
/// cohort with no wordform, which panicked when it was given a reading.
// [spec:cg3:req:robustness.accepted-grammars-run/test]
// [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.run-rules-on-single-window-fn+3/test]
// [spec:cg3:sem:grammar-applicator-run-rules.cg3.grammar-applicator.run-rules-on-single-window-fn+4/test]
#[test]
fn cohort_tag_list_without_wordform_is_refused() {
    let cases = [
        (
            "ADDCOHORT (\"x\" X) AFTER (V) ;",
            "WordformFirst { rule: \"ADDCOHORT\" }",
        ),
        (
            "MERGECOHORTS (\"m\" M) (N) WITH (1 (V)) ;",
            "WordformFirst { rule: \"MERGECOHORTS\" }",
        ),
        (
            "SPLITCOHORT (\"x\" X \"<y>\" \"y\" Y) (V) ;",
            "WordformFirst { rule: \"SPLITCOHORT\" }",
        ),
        (
            "SPLITCOHORT (X) (V) ;",
            "WordformFirst { rule: \"SPLITCOHORT\" }",
        ),
        (
            "ADDCOHORT (\"<x>\" X) AFTER (V) ;",
            "BaseformAfterWordform { rule: \"ADDCOHORT\" }",
        ),
        (
            "SPLITCOHORT (\"<x>\" \"x\" X \"<y>\" Y) (V) ;",
            "BaseformAfterWordform { rule: \"SPLITCOHORT\" }",
        ),
        (
            "APPEND (X \"x\") (V) ;",
            "BaseformFirst { rule: \"APPEND\" }",
        ),
    ];
    for (rule, want) in cases {
        let (why, line) = inapplicable(apply(&format!("DELIMITERS = \"<.>\" ;\n{rule}"), ABC));
        assert_eq!(why, want, "{rule}");
        assert_eq!(line, 2, "{rule}: the error names the rule's line");
    }
    let out = apply("ADDCOHORT (\"<x>\" \"x\" X) AFTER (V) ;", ABC).expect("a full tag list runs");
    assert!(out.contains("\"<x>\"\n\t\"x\" X\n"), "{out}");
}

/// A `SET:` tag resolves through the names `STATIC-SETS` keep for run time;
/// any other name is a run error rather than a lookup in a cleared table.
// [spec:cg3:req:robustness.accepted-grammars-run/test]
// [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.does-tag-match-reading-fn+2/test]
// [spec:cg3:sem:grammar-applicator-match-set.cg3.grammar-applicator.does-tag-match-reading-fn+2/test]
#[test]
fn set_tag_resolves_only_static_sets() {
    let out = apply(
        "STATIC-SETS = NN ;\nLIST NN = N ;\nADD (@x) (SET:NN) ;",
        ABC,
    )
    .expect("a static set resolves");
    assert!(out.contains("\t\"a\" N @x\n"), "{out}");
    for grammar in ["\nADD (@x) (SET:N) ;", "LIST NN = N ;\nADD (@x) (SET:NN) ;"] {
        let (why, line) = inapplicable(apply(grammar, ABC));
        assert!(why.starts_with("SetNotStatic"), "{grammar}: {why}");
        assert_eq!(line, 2, "{grammar}: the error names the rule's line");
    }
}

/// A `&&` set reached through a `SET:` tag in DELIMITERS is tested while the
/// stream is read, when no rule has pushed a unification frame.
// [spec:cg3:req:robustness.accepted-grammars-run/test]
// [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.does-set-match-reading-fn+1/test]
// [spec:cg3:sem:grammar-applicator-match-set.cg3.grammar-applicator.does-set-match-reading-fn+1/test]
#[test]
fn unified_set_matches_outside_a_rule() {
    let grammar = "STATIC-SETS = U ;\nLIST A = N ;\nLIST B = V ;\nSET X = A OR B ;\n\
                   SET U = &&X - (ZZ) ;\nDELIMITERS = SET:U ;\nADD (@x) (*) ;";
    let out = apply(grammar, ABC).expect("the delimiter test runs");
    assert!(out.contains("\t\"c\" N @x\n"), "{out}");
}

/// Variable tags carrying a value share the tag's union with other roles, and
/// each reader now checks the role it reads.
// [spec:cg3:req:robustness.accepted-grammars-run/test]
#[test]
fn variable_tags_with_values_run() {
    // Numerical as well as variable: compared numerically, as in the C++.
    let numeric = "\"<a>\"\n\t\"a\" N <x=5>\n\"<b>\"\n\t\"b\" V <x=7>\n";
    let out = apply("ADD (@x) (VAR:<x=5>) ;", numeric).expect("VAR:<x=5> runs");
    assert!(
        out.contains("\t\"a\" N <x=5> @x\n") && !out.contains("<x=7> @x"),
        "{out}"
    );

    // A failed math offset overwrote the value: a bare test, as in the C++.
    let setvar = "<STREAMCMD:SETVAR:<x=y>>\n\"<a>\"\n\t\"a\" N\n";
    let out = apply("ADD (@v) (VAR:<x=5+>) ;", setvar).expect("VAR:<x=5+> runs");
    assert!(out.contains("\t\"a\" N @v\n"), "{out}");

    // A WITH body's target set holding a valued variable tag.
    let grammar = "LIST N = N ;\nLIST V = V ;\nWITH N (1 V) { ADD (@y) (VAR:foo=bar) ; } ;";
    apply(grammar, ABC).expect("WITH over VAR:foo=bar runs");
}

/// A numeric-math variable tag keeps its math offset through a `.cg3b`: the
/// writer stores the union member, and the reader labels it by the tag's type.
// [spec:cg3:req:robustness.accepted-grammars-run/test]
#[test]
fn numeric_math_variable_tag_survives_cg3b() {
    use cg3::binary_grammar::BinaryGrammar;
    use cg3::grammar::GrammarCore;
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::textual_parser::TextualParser;

    let mut parser = TextualParser::new(GrammarCore::default(), false);
    parser
        .parse_grammar_named(b"ADD (@m) (VAR:<x=5+1>) ;\n", "math.cg3")
        .expect("grammar parses");
    let core = parser.grammar.finish().expect("reindex");
    let mut blob: Vec<u8> = Vec::new();
    cg3::binary_grammar::write_binary_grammar(&core, &mut blob).expect("the grammar writes");
    let mut reader = BinaryGrammar::new(GrammarCore::default());
    reader.parse_grammar_buffer(&blob).expect("the .cg3b reads");
    let core = reader.grammar.finish().expect("reindex");

    let mut app = GrammarApplicator::new(core.into());
    app.set_grammar().expect("applicator setup");
    let mut cursor = std::io::Cursor::new(b"\"<a>\"\n\t\"a\" N <x=6>\n".to_vec());
    let mut out: Vec<u8> = Vec::new();
    app.run_grammar_on_text(&mut cursor, &mut out)
        .expect("the loaded grammar runs");
    let out = String::from_utf8(out).expect("output is UTF-8");
    assert!(out.contains("\t\"a\" N <x=6> @m\n"), "{out}");
}

/// SWITCHPARENT checks that its TARGET has a parent, but an attaching context
/// makes it act on another cohort, which may have none: that cohort is left
/// alone.
// [spec:cg3:req:robustness.accepted-grammars-run/test]
#[test]
fn switchparent_leaves_a_parentless_cohort_alone() {
    let setparent = "DELIMITERS = \"<.>\" ;\nSETPARENT (\"a\") TO (1 (\"b\")) ;\n";
    let before = apply(setparent, ABC).expect("SETPARENT runs");
    let grammar = format!("{setparent}SWITCHPARENT (\"a\") (1A (\"b\")) ;");
    let after = apply(&grammar, ABC).expect("SWITCHPARENT runs");
    assert_eq!(after, before, "nothing to switch with, nothing switched");
}

/// A jump moves the position into the jump target's window; the SELF probe
/// looked it up in the window the test left, past that window's end.
// [spec:cg3:req:robustness.accepted-grammars-run/test]
// [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.run-contextual-test-fn+2/test]
// [spec:cg3:sem:grammar-applicator-run-contextual-test.cg3.grammar-applicator.run-contextual-test-fn+2/test]
#[test]
fn jump_self_probe_reads_the_jump_window() {
    let input = "\"<a>\"\n\t\"a\" A\n\"<.>\"\n\t\".\" CLB\n\"<c>\"\n\t\"c\" F\n\"<d>\"\n\t\"d\" F\n\
                 \"<e>\"\n\t\"e\" F\n\"<f>\"\n\t\"f\" E\n\"<.>\"\n\t\".\" CLB\n";
    let head = "DELIMITERS = \"<.>\" ;\n";
    let hit = apply(&format!("{head}ADD (@x) (A) (1*>X (E)) (jMS (E)) ;"), input)
        .expect("the jump test runs");
    assert!(
        hit.contains("\t\"a\" A @x\n"),
        "SELF is the jump target:\n{hit}"
    );
    let miss = apply(&format!("{head}ADD (@x) (A) (1*>X (E)) (jMS (A)) ;"), input)
        .expect("the jump test runs");
    assert!(
        !miss.contains("@x"),
        "SELF is not the origin's window:\n{miss}"
    );
}

/// A `%u`/`%l` case marker at the end of the text has no character to recase
/// and vanishes, as in the C++ — including one carried in by captured text.
// [spec:cg3:req:robustness.accepted-grammars-run/test]
#[test]
fn case_marker_at_end_of_text_vanishes() {
    let out = apply("ADD (VSTR:x$1%u) TARGET (\"<(.*)>\"r) ;", ABC).expect("%u at the end runs");
    assert!(out.contains("\t\"a\" N xa\n"), "{out}");
    let input = "\"<a\u{1}u>\"\n\t\"a\" N\n";
    let out = apply("ADD (VSTR:x$1) (\"<(.*)>\"r) ;", input).expect("a captured marker runs");
    assert!(out.contains("\t\"a\" N xa\n"), "{out}");
}

/// A dependency cut can leave the current window holding only its `>>>`
/// cohort when relations are resolved.
// [spec:cg3:req:robustness.accepted-grammars-run/test]
// [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.reflow-relation-window-fn+1/test]
// [spec:cg3:sem:grammar-applicator-reflow.cg3.grammar-applicator.reflow-relation-window-fn+1/test]
#[test]
fn relations_resolve_beside_a_bare_window() {
    let mut input = String::new();
    for i in 1..=500 {
        input.push_str(&format!("\"<w{i}>\"\n\t\"w\" N #{i}->{}\n", i - 1));
    }
    input.push_str("\"<z>\"\n\t\"z\" N #1->0\n");
    let out = apply_grammar("ADDRELATION (r) (N) TO (1 (*)) ;", &input, |cfg| {
        cfg.dep_delimit = 10;
        cfg.parse_dep = true;
    })
    .expect("the run completes");
    assert!(out.contains("\"<z>\""), "{out}");
}

/// A `B` test reads the window's bag of tags, which belongs to no cohort: a
/// tag that asks about the cohort of the reading it tests is a run error
/// naming the rule, and a numerical comparison that needs no cohort runs.
// [spec:cg3:req:robustness.accepted-grammars-run/test]
// [spec:cg3:sem:grammar-applicator-match-set.cg3.test-tag-numerical-fn/test]
// [spec:cg3:sem:grammar-applicator.cg3.grammar-applicator.does-tag-match-reading-fn+2/test]
// [spec:cg3:sem:grammar-applicator-match-set.cg3.grammar-applicator.does-tag-match-reading-fn+2/test]
#[test]
fn bag_of_tags_belongs_to_no_cohort() {
    let input = "\"<a>\"\n\t\"a\" N <x=5>\n\"<b>\"\n\t\"b\" V <x=7>\n";
    let out = apply("ADD (@x) (N) (B (<x>6>)) ;", input).expect("a plain comparison runs");
    assert!(out.contains("\t\"a\" N <x=5> @x\n"), "{out}");
    for tag in ["\"<.*>\"r", "<x=MAX>", "VAR:foo", "LVAR:foo", "_ENCL_"] {
        let (why, line) = inapplicable(apply(&format!("\nADD (@x) (N) (B ({tag})) ;"), input));
        assert!(why.starts_with("BagOfTagsCohort"), "{tag}: {why}");
        assert_eq!(line, 2, "{tag}: the error names the rule's line");
    }
    let enclosed =
        "\"<a>\"\n\t\"a\" N\n\"<(>\"\n\t\"(\" L\n\"<b>\"\n\t\"b\" N\n\"<)>\"\n\t\")\" R\n";
    for tag in ["_LEFT_", "_RIGHT_"] {
        let grammar = format!("PARENTHESES = (\"<(>\" \"<)>\") ;\nADD (@x) (N) (B ({tag})) ;");
        let (why, line) = inapplicable(apply(&grammar, enclosed));
        assert!(why.starts_with("BagOfTagsCohort"), "{tag}: {why}");
        assert_eq!(line, 2, "{tag}: the error names the rule's line");
    }
}

/// The traced output of `grammar` applied to the CG text `input`.
fn traced(grammar: &str, input: &str) -> String {
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::textual_parser::TextualParser;

    let mut parser = TextualParser::new(cg3::grammar::GrammarCore::default(), false);
    parser
        .parse_grammar_named(grammar.as_bytes(), "shared-readings.cg3")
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

/// A cohort whose readings a rule may not remove keeps them, and the next
/// cohort the rule acts on loses only its own: for IFF, for a REMOVE that
/// attaches, and for a plain REMOVE after IFF in a `WITH` block. vislcg3
/// deletes the first cohort's readings with the next one's, or, under `WITH`
/// here, counts them too and leaves the next cohort alone as well. The IFF is
/// the case of lang-smj's "Riddu Riddu festiválan".
// [spec:cg3:req:robustness.refused-readings/test]
#[test]
fn a_refused_cohort_keeps_its_readings() -> Result<(), String> {
    fn applied() -> [String; 3] {
        let two_n = "\"<a>\"\n\t\"a\" n\n\t\"a\" n s\n";
        [
            traced(
                "SECTION\nIFF (n) (0 (x)) ;",
                &format!("{two_n}\"<b>\"\n\t\"b\" n\n\t\"b\" v\n\t\"b\" q\n\t\"b\" z\n"),
            ),
            traced(
                "REMOVE (n) (1A (x)) ;",
                "\"<a>\"\n\t\"a\" n\n\t\"a\" v\n\"<b>\"\n\t\"b\" x\n\
                 \"<c>\"\n\t\"c\" n\n\t\"c\" v\n\"<d>\"\n\t\"d\" x\n\t\"d\" v\n\t\"d\" q\n",
            ),
            traced(
                "WITH (n) (1 (z)) {\nIFF (n) (0 (x)) ;\nREMOVE (_C1_ z) ;\n} ;",
                &format!("{two_n}\"<b>\"\n\t\"b\" z\n\t\"b\" v\n\t\"b\" q\n"),
            ),
        ]
    }
    fn only_the_next_loses_its_own([iff, attached, with]: [String; 3]) -> Result<(), String> {
        let kept = "\"<a>\"\n\t\"a\" n IFF:2 IFF:2\n\t\"a\" n s IFF:2 IFF:2\n\
            \"<b>\"\n\t\"b\" v\n\t\"b\" q\n\t\"b\" z\n;\t\"b\" n IFF:2\n";
        if iff != kept {
            return Err(format!("unexpected IFF output:\n{iff}"));
        }
        let kept = "\"<a>\"\n\t\"a\" n\n\t\"a\" v\n\"<b>\"\n\t\"b\" x REMOVE:1\n\
            \"<c>\"\n\t\"c\" n\n\t\"c\" v\n\"<d>\"\n\t\"d\" v\n\t\"d\" q\n;\t\"d\" x REMOVE:1\n";
        if attached != kept {
            return Err(format!("unexpected attaching REMOVE output:\n{attached}"));
        }
        let kept = "\"<a>\"\n\t\"a\" n WITH:1 IFF:2\n\t\"a\" n s IFF:2\n\
            \"<b>\"\n\t\"b\" v\n\t\"b\" q\n;\t\"b\" z REMOVE:3\n";
        if with != kept {
            return Err(format!("unexpected WITH output:\n{with}"));
        }
        Ok(())
    }
    only_the_next_loses_its_own(applied())
}

/// `<a>`'s two readings attach to `<b>` and `<c>`. The rule acts on each of
/// those with what is matched in it: REMOVE leaves `<b>`'s only reading, and
/// SELECT, or IFF whose tests hold, selects in both. vislcg3 acts on `<c>` with
/// the readings of both.
// [spec:cg3:req:robustness.affected-cohorts/test]
#[test]
fn a_rule_acts_on_each_cohort_attached_to() -> Result<(), String> {
    const A: &str = "\"<a>\"\n\t\"a\" t1\n\t\"a\" t2\n\t\"a\" v\n";

    fn applied() -> [String; 3] {
        [
            ("REMOVE", "\"<b>\"\n\t\"b\" t1\n"),
            ("SELECT", "\"<b>\"\n\t\"b\" t1\n\t\"b\" z\n"),
            ("IFF", "\"<b>\"\n\t\"b\" t1\n\t\"b\" z\n"),
        ]
        .map(|(rule, b)| {
            traced(
                &format!("LIST X = t1 t2 ; {rule} $$X (1*A $$X) ;"),
                &format!("{A}{b}\"<c>\"\n\t\"c\" t2\n\t\"c\" z\n"),
            )
        })
    }
    fn each_by_itself([remove, select, iff]: [String; 3]) -> Result<(), String> {
        let expected =
            format!("{A}\"<b>\"\n\t\"b\" t1 REMOVE:1\n\"<c>\"\n\t\"c\" z\n;\t\"c\" t2 REMOVE:1\n");
        if remove != expected {
            return Err(format!("unexpected REMOVE output:\n{remove}"));
        }
        for (rule, output) in [("SELECT", select), ("IFF", iff)] {
            let expected = format!(
                "{A}\"<b>\"\n\t\"b\" t1 {rule}:1\n;\t\"b\" z {rule}:1\n\
                 \"<c>\"\n\t\"c\" t2 {rule}:1\n;\t\"c\" z {rule}:1\n"
            );
            if output != expected {
                return Err(format!("unexpected {rule} output:\n{output}"));
            }
        }
        Ok(())
    }
    each_by_itself(applied())
}

/// Both of `<a>`'s N readings attach to `<b>`'s one X reading, which counts
/// once: REMOVE leaves `<b>`'s other reading, and SELECT removes it. vislcg3
/// counts X twice and leaves `<b>` alone. A deleted reading that a context
/// attaches to is not one of `<b>`'s to remove again.
// [spec:cg3:req:robustness.affected-cohorts/test]
// [spec:cg3:req:robustness.shared-readings+2/test]
#[test]
fn a_reading_attached_to_twice_counts_once() -> Result<(), String> {
    const A: &str = "\"<a>\"\n\t\"a\" n\n\t\"a\" n s\n\t\"a\" v\n";

    fn applied() -> [String; 3] {
        [
            "REMOVE (n) (1A (x)) ;",
            "SELECT (n) (1A (x)) ;",
            "REMOVE (x) ; REMOVE (n) (1DA (x)) ;",
        ]
        .map(|rules| traced(rules, &format!("{A}\"<b>\"\n\t\"b\" x\n\t\"b\" v\n")))
    }
    fn counted_once([remove, select, again]: [String; 3]) -> Result<(), String> {
        let b = "\"<b>\"\n\t\"b\" v\n;\t\"b\" x REMOVE:1 REMOVE:1\n";
        if remove != format!("{A}{b}") {
            return Err(format!("unexpected REMOVE output:\n{remove}"));
        }
        let b = "\"<b>\"\n\t\"b\" x SELECT:1\n;\t\"b\" v SELECT:1\n";
        if select != format!("{A}{b}") {
            return Err(format!("unexpected SELECT output:\n{select}"));
        }
        let b = "\"<b>\"\n\t\"b\" v\n;\t\"b\" x REMOVE:1 REMOVE:1 REMOVE:1\n";
        if again != format!("{A}{b}") {
            return Err(format!("unexpected second REMOVE output:\n{again}"));
        }
        Ok(())
    }
    counted_once(applied())
}

/// SELECT keeps the PROTECTed readings of the target's cohort when it selects
/// there. When the readings it matches attach elsewhere, it leaves that cohort
/// alone. vislcg3 puts the PROTECTed reading into `<b>`.
// [spec:cg3:req:robustness.affected-cohorts/test]
#[test]
fn a_protected_reading_stays_in_its_cohort() -> Result<(), String> {
    fn applied() -> [String; 2] {
        ["SELECT (n) ;", "SELECT (n) (1A (x)) ;"].map(|rule| {
            traced(
                &format!("PROTECT (p) ; {rule}"),
                "\"<a>\"\n\t\"a\" p\n\t\"a\" n\n\t\"a\" v\n\
                 \"<b>\"\n\t\"b\" x\n\t\"b\" y\n\t\"b\" z\n",
            )
        })
    }
    fn p_stays([here, there]: [String; 2]) -> Result<(), String> {
        let expected = "\"<a>\"\n\t\"a\" p PROTECT:1 SELECT:1\n\t\"a\" n SELECT:1\n;\t\"a\" v SELECT:1\n\
            \"<b>\"\n\t\"b\" x\n\t\"b\" y\n\t\"b\" z\n";
        if here != expected {
            return Err(format!("unexpected output:\n{here}"));
        }
        let expected = "\"<a>\"\n\t\"a\" p PROTECT:1\n\t\"a\" n\n\t\"a\" v\n\
            \"<b>\"\n\t\"b\" x SELECT:1\n;\t\"b\" y SELECT:1\n;\t\"b\" z SELECT:1\n";
        if there != expected {
            return Err(format!("unexpected attaching output:\n{there}"));
        }
        Ok(())
    }
    p_stays(applied())
}

/// `<b>` and `<c>`, which one REMOVE acts on, are in different windows: DELIMIT
/// puts them there afterwards, or the context spans the two. Each lists its own
/// reading alone, so neither outlives the other's. vislcg3 lists `<b>`'s
/// reading in `<c>` as well and crashes on both.
// [spec:cg3:req:robustness.shared-readings+2/test]
#[test]
fn cohorts_in_two_windows_share_no_reading() -> Result<(), String> {
    fn split_and_spanned() -> [String; 2] {
        let a = "\"<a>\"\n\t\"a\" t1\n\t\"a\" t2\n\t\"a\" v\n";
        let c = "\"<c>\"\n\t\"c\" t2\n\t\"c\" z\n\t\"c\" w\n";
        [
            traced(
                "LIST X = t1 t2 ;\nREMOVE $$X (1*A $$X) ;\nDELIMIT (d) ;",
                &format!("{a}\"<b>\"\n\t\"b\" t1\n\t\"b\" z d\n{c}"),
            ),
            traced(
                "DELIMITERS = \"<.>\" ;\nLIST X = t1 t2 ;\nREMOVE $$X (-1*WA $$X) ;",
                &format!("\"<b>\"\n\t\"b\" t1\n\t\"b\" z\n\"<.>\"\n\t\".\" q\n{c}{a}"),
            ),
        ]
    }
    fn each_lists_its_own([split, spanned]: [String; 2]) -> Result<(), String> {
        let lost = [
            (
                &split,
                "\"<c>\"\n\t\"c\" z\n\t\"c\" w\n;\t\"c\" t2 REMOVE:2\n",
            ),
            (
                &spanned,
                "\"<c>\"\n\t\"c\" z\n\t\"c\" w\n;\t\"c\" t2 REMOVE:3\n",
            ),
        ];
        for (output, c) in lost {
            if !output.contains(c) || output.matches(";\t\"b\" t1").count() != 1 {
                return Err(format!("unexpected output:\n{output}"));
            }
        }
        Ok(())
    }
    each_lists_its_own(split_and_spanned())
}

/// The cohort a rule acts on is settled for each target reading by that
/// reading's own tests. N attaches to `<b>`, and U, whose test does not attach,
/// is acted on itself; the second N reading, which takes the first one's result
/// because it has the same tags beside its mapping, attaches to `<b>` too. An
/// IFF whose tests hold for one reading selects where it attached to, and
/// removes the other, whose tests fail, from the target's cohort. vislcg3 acts
/// on the cohort attached to last. A reading of the target's own cohort can be
/// attached to by several others.
// [spec:cg3:req:robustness.attachments/test]
#[test]
fn each_reading_attaches_on_its_own() -> Result<(), String> {
    fn applied() -> [String; 4] {
        [
            (
                "TEMPLATE t = (0T (u)) OR (1A (x)) ; ADD (hit) (n) OR (u) (T:t) ;",
                "\"<a>\"\n\t\"a\" n\n\t\"a\" u\n\"<b>\"\n\t\"b\" x\n",
            ),
            (
                "TEMPLATE t = (0T (u)) OR (1A (x)) ; SUBSTITUTE (q) (hit) (n) OR (u) (T:t) ;",
                "\"<a>\"\n\t\"a\" n q @X\n\t\"a\" u q\n\t\"a\" n q @Y\n\"<b>\"\n\t\"b\" x q\n",
            ),
            (
                "LIST X = t1 t2 ; IFF $$X (1*A $$X) ;",
                "\"<a>\"\n\t\"a\" t1\n\t\"a\" t2\n\t\"a\" v\n\"<b>\"\n\t\"b\" t1\n\t\"b\" z\n",
            ),
            (
                "REMOVE (n) (0A (x)) ;",
                "\"<a>\"\n\t\"a\" n\n\t\"a\" n s\n\t\"a\" x\n",
            ),
        ]
        .map(|(rule, input)| traced(rule, input))
    }
    fn acted_on_its_own(outputs: [String; 4]) -> Result<(), String> {
        let expected = [
            "\"<a>\"\n\t\"a\" n\n\t\"a\" u hit ADD:1\n\"<b>\"\n\t\"b\" x hit ADD:1\n",
            "\"<a>\"\n\t\"a\" n q @X @Y\n\t\"a\" u hit SUBSTITUTE:1\n\
             \"<b>\"\n\t\"b\" x hit SUBSTITUTE:1\n",
            "\"<a>\"\n\t\"a\" t1\n\t\"a\" v\n;\t\"a\" t2 IFF:1\n\
             \"<b>\"\n\t\"b\" t1 IFF:1\n;\t\"b\" z IFF:1\n",
            "\"<a>\"\n\t\"a\" n\n\t\"a\" n s\n;\t\"a\" x REMOVE:1 REMOVE:1\n",
        ];
        for (output, expected) in outputs.iter().zip(expected) {
            if output != expected {
                return Err(format!("unexpected output:\n{output}"));
            }
        }
        Ok(())
    }
    acted_on_its_own(applied())
}

/// Matching an attaching test records the reading it attached to, and leaves
/// the marks that say which target readings the rule matched as they were, even
/// for readings of the cohort it attached to.
// [spec:cg3:req:robustness.attachments/test]
// [spec:cg3:sem:grammar-applicator-match-set.cg3.grammar-applicator.does-set-match-cohort-helper-fn+1/test]
// [spec:cg3:sem:grammar-applicator-run-contextual-test.cg3.grammar-applicator.run-single-test-fn+1/test]
#[test]
fn an_attaching_test_leaves_the_marks_alone() -> Result<(), String> {
    /// What one attaching test did to a cohort with a marked and an unmarked
    /// reading.
    struct Attached {
        to_the_unmarked: bool,
        marked: [bool; 2],
    }
    fn attach() -> Attached {
        use cg3::contextual_test::TestRef;
        use cg3::grammar_applicator::{GrammarApplicator, ReadingSpec, RuleContext};
        use cg3::textual_parser::TextualParser;

        let mut parser = TextualParser::new(cg3::grammar::GrammarCore::default(), false);
        parser
            .parse_grammar_named(b"ADD (h) (n) (0A (x)) ;", "marks.cg3")
            .expect("grammar parses");
        let core = parser.grammar.finish().expect("reindex");
        let test = core.rule_by_number[0].tests[0];
        let mut app = GrammarApplicator::from_core(std::sync::Arc::new(core)).expect("applicator");

        let cohort = cg3::cohort::alloc_cohort(&mut app.doc.store, None);
        let [target, attached] = ["n", "x"].map(|tag| {
            let tag = app.add_tag(tag, cg3::tag::TagType::empty()).expect("a tag");
            let mut engine = app.engine();
            let reading = cg3::reading::alloc_reading(&mut engine.doc.store, Some(cohort));
            engine
                .add_tag_to_reading(reading, tag)
                .expect("the reading takes the tag");
            cg3::cohort::append_reading(&mut engine.doc.store, cohort, reading);
            reading
        });
        app.scratch.matched_target.insert(target);
        app.scratch.context_stack.push(RuleContext {
            target: ReadingSpec {
                cohort: Some(cohort),
                reading: Some(target),
                subreading: Some(target),
            },
            ..RuleContext::default()
        });
        app.engine()
            .matcher()
            .run_single_test(cohort, TestRef::new(test), &mut 0, None, None)
            .expect("the test runs");
        let frame = app.scratch.context_stack.pop().expect("the frame");
        Attached {
            to_the_unmarked: frame.attach_to.reading == Some(attached),
            marked: [target, attached].map(|r| app.scratch.matched_target.contains(&r)),
        }
    }
    fn only_attached(
        Attached {
            to_the_unmarked,
            marked,
        }: Attached,
    ) -> Result<(), String> {
        if !to_the_unmarked {
            return Err("the test attached to another reading, or to none".into());
        }
        if marked != [true, false] {
            return Err(format!("the marks are {marked:?}"));
        }
        Ok(())
    }
    only_attached(attach())
}

/// Tests that fail attach to nothing. IFF then removes the target's reading,
/// in whichever order its tests stand; with the attaching test first, vislcg3
/// selects in the cohort attached to instead. And a careful test that fails on
/// `<b>`'s second reading does not leave the rule attached to the first, when
/// a template's other alternative holds or the test is negated.
// [spec:cg3:req:robustness.attachments/test]
#[test]
fn failed_tests_attach_to_nothing() -> Result<(), String> {
    fn applied() -> [String; 4] {
        [
            "IFF KEEPORDER (n) (1A (x)) (2 (y)) ;",
            "IFF KEEPORDER (n) (2 (y)) (1A (x)) ;",
            "TEMPLATE t = (1CA (x)) OR (0 (n)) ; ADD (hit) (n) (T:t) ;",
            "ADD (hit) (n) (NEGATE 1CA (x)) ;",
        ]
        .map(|grammar| {
            traced(
                grammar,
                "\"<a>\"\n\t\"a\" n\n\t\"a\" v\n\"<b>\"\n\t\"b\" x\n\t\"b\" z\n\"<c>\"\n\t\"c\" w\n",
            )
        })
    }
    fn acted_on_the_target(outputs: [String; 4]) -> Result<(), String> {
        let rest = "\"<b>\"\n\t\"b\" x\n\t\"b\" z\n\"<c>\"\n\t\"c\" w\n";
        let removed = format!("\"<a>\"\n\t\"a\" v\n;\t\"a\" n IFF:1\n{rest}");
        let hit = format!("\"<a>\"\n\t\"a\" n hit ADD:1\n\t\"a\" v\n{rest}");
        for (output, expected) in outputs.iter().zip([&removed, &removed, &hit, &hit]) {
            if output != expected {
                return Err(format!("unexpected output:\n{output}"));
            }
        }
        Ok(())
    }
    acted_on_the_target(applied())
}

/// Run `grammar`'s rules on the last of `windows`. A window is its cohorts, a
/// cohort its readings and a reading one tag. Returns, for each cohort, the
/// index of the window it is in, its readings and those it lists as deleted:
/// `0: a b - c`.
fn left_after(grammar: &str, windows: &[&[&[&str]]]) -> Vec<String> {
    use cg3::grammar_applicator::GrammarApplicator;
    use cg3::tag::TagType;
    use cg3::textual_parser::TextualParser;

    let mut parser = TextualParser::new(cg3::grammar::GrammarCore::default(), false);
    parser
        .parse_grammar_named(grammar.as_bytes(), "lists.cg3")
        .expect("grammar parses");
    let core = parser.grammar.finish().expect("reindex");
    let mut app = GrammarApplicator::from_core(std::sync::Arc::new(core)).expect("applicator");
    app.index();
    let wordform = app.add_tag("\"<w>\"", TagType::empty()).expect("a tag");

    let mut built = Vec::new();
    let mut cohorts = Vec::new();
    for window in windows {
        let sw = app
            .doc
            .stream
            .alloc_append_single_window(&mut app.doc.store);
        app.engine().init_empty_single_window(sw).expect("a window");
        for readings in *window {
            let cohort = cg3::cohort::alloc_cohort(&mut app.doc.store, Some(sw));
            cg3::inlines::insert_if_exists(
                &mut app.doc.store.cohorts.get_mut(cohort.0).possible_sets,
                app.grammar.sets_any.as_ref(),
            );
            app.doc.store.cohorts.get_mut(cohort.0).wordform = Some(wordform);
            app.doc.store.cohorts.get_mut(cohort.0).global_number =
                cg3::types::GlobalNumber(100 + cohorts.len() as u32);
            for tag in *readings {
                let tag = app.add_tag(tag, TagType::empty()).expect("a tag");
                let reading = cg3::reading::alloc_reading(&mut app.doc.store, Some(cohort));
                app.engine()
                    .add_tag_to_reading(reading, tag)
                    .expect("the reading takes the tag");
                cg3::cohort::append_reading(&mut app.doc.store, cohort, reading);
            }
            cg3::single_window::append_cohort(
                &mut app.doc.store,
                &mut app.doc.cohorts,
                &mut app.doc.deps,
                sw,
                cohort,
            );
            cohorts.push(cohort);
        }
        built.push(sw);
    }
    let last = *built.last().expect("a window");
    app.doc.stream.next.clear();
    app.doc.stream.previous = built[..built.len() - 1].to_vec();
    app.doc.stream.current = Some(last);
    app.doc
        .stream
        .rebuild_single_window_links(&mut app.doc.store);
    app.doc.stream.rebuild_cohort_links(&mut app.doc.store);
    let mut engine = app.engine();
    for &sw in &built {
        engine.index_single_window(sw);
    }
    engine
        .run_grammar_on_single_window(last)
        .expect("the rules run");

    let store = &app.doc.store;
    let tags = |list: &[cg3::arena::ReadingId]| -> String {
        list.iter()
            .map(|r| {
                let tag = store.readings.get(r.0).tags_list[0];
                let id = app.grammar.single_tags().find(tag).get().1;
                format!(" {}", app.grammar.single_tags_list[id.0].tag)
            })
            .collect()
    };
    cohorts
        .iter()
        .map(|c| {
            let c = store.cohorts.get(c.0);
            let window = built.iter().position(|sw| Some(*sw) == c.parent);
            let window = window.expect("a cohort is in one of the windows");
            format!("{window}:{} -{}", tags(&c.readings), tags(&c.deleted))
        })
        .collect()
}

/// A reading is in one list of one cohort, whether readings that attach to it
/// match it once or twice, or match it among the deleted ones.
// [spec:cg3:req:robustness.shared-readings+2/test]
// [spec:cg3:req:robustness.affected-cohorts/test]
#[test]
fn a_reading_is_in_one_list() -> Result<(), String> {
    fn left() -> [Vec<String>; 5] {
        let three: &[&[&[&str]]] = &[&[&["t1", "t2", "v"], &["t1", "y"], &["t2", "z"]]];
        let two: &[&[&[&str]]] = &[&[&["n", "m", "v"], &["x", "y"]]];
        [
            left_after("LIST X = t1 t2 ; REMOVE $$X (1*A $$X) ;", three),
            left_after("LIST X = t1 t2 ; SELECT $$X (1*A $$X) ;", three),
            left_after("REMOVE (n) OR (m) (1A (x)) ;", two),
            left_after("REMOVE UNMAPLAST (n) OR (m) (1A (x)) ;", two),
            left_after("REMOVE (x) ; REMOVE UNSAFE (n) (1DA (x)) ;", two),
        ]
    }
    fn once_each(left: [Vec<String>; 5]) -> Result<(), String> {
        let expected = [
            ["0: t1 t2 v -", "0: y - t1", "0: z - t2"].as_slice(),
            &["0: t1 t2 v -", "0: t1 - y", "0: t2 - z"],
            &["0: n m v -", "0: y - x"],
            &["0: n m v -", "0: y - x"],
            &["0: n m v -", "0: y - x"],
        ];
        for (run, expected) in left.iter().zip(expected) {
            if run != expected {
                return Err(format!("{run:?} is left, not {expected:?}"));
            }
        }
        Ok(())
    }
    once_each(left())
}

/// The cohorts of a window that REMCOHORT empties from the next one go to that
/// one, each with its own readings.
// [spec:cg3:req:robustness.shared-readings+2/test]
#[test]
fn an_emptied_window_hands_its_cohorts_over() -> Result<(), String> {
    fn left() -> Vec<String> {
        left_after(
            "REMCOHORT (z) (-1*WA (v)) ;",
            &[&[&["v", "w"]], &[&["z"], &["z"]]],
        )
    }
    fn all_in_the_second(left: Vec<String>) -> Result<(), String> {
        if left != ["1: v w -", "1: z -", "1: z -"] {
            return Err(format!("{left:?} is left"));
        }
        Ok(())
    }
    all_in_the_second(left())
}
