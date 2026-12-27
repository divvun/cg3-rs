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
