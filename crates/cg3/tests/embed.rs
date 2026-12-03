//! A program loads a `.cg3b` from bytes and runs it as vislcg3 does: the
//! corpus grammars, compiled in memory, give each test's expected output
//! through `CompiledGrammar::run`, with the typed options its `args.txt` names.
//! A textual grammar loaded through `CompiledGrammar::from_text` runs as the
//! `.cg3b` compiled from it does.

use std::path::{Path, PathBuf};

use cg3::embed::{CompiledGrammar, FileResolver, Format, LoadOptions, RunContext, RunOptions};

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../test")
        .join(name)
}

/// The `.cg3b` cg-comp writes for a corpus grammar.
fn cg3b(name: &str) -> Vec<u8> {
    let path = corpus(name).join("grammar.cg3");
    let text = std::fs::read(&path).unwrap();
    CompiledGrammar::from_text(
        &text,
        path.to_str().unwrap(),
        FileResolver,
        &LoadOptions::default(),
    )
    .expect("corpus grammar loads")
    .to_cg3b()
    .expect("corpus grammar writes")
}

fn input(name: &str) -> Vec<u8> {
    std::fs::read(corpus(name).join("input.txt")).unwrap()
}

/// The harness compares as `diff -b` does, ignoring blank lines.
fn same_output(expected: &str, got: &str) -> bool {
    let lines = |s: &str| -> Vec<String> {
        s.lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect()
    };
    lines(expected) == lines(got)
}

fn assert_runs_as_expected(name: &str, options: &RunOptions) {
    let grammar =
        CompiledGrammar::from_cg3b(&cg3b(name), &LoadOptions::default()).expect("the .cg3b loads");
    let got = grammar
        .run(&input(name), options)
        .expect("the grammar runs");
    let expected = std::fs::read_to_string(corpus(name).join("expected.txt")).unwrap();
    assert!(
        same_output(&expected, &String::from_utf8(got).unwrap()),
        "{name}: output differs from expected.txt"
    );
}

// [spec:cg3:req:embed.load/test]
// [spec:cg3:req:embed.run/test]
#[test]
fn corpus_grammars_run_from_their_cg3b_bytes() {
    for name in [
        "T_Active",
        "T_Barrier",
        "T_ContextTest",
        "T_Iff",
        "T_MultipleSections",
        "T_SetOps",
        "T_Templates",
        "T_Variables",
    ] {
        assert_runs_as_expected(name, &RunOptions::default());
    }
}

// [spec:cg3:req:embed.run-options/test]
#[test]
fn typed_options_act_as_their_command_line_flags() {
    let cases: [(&str, RunOptions); 11] = [
        (
            "T_Select",
            RunOptions {
                show_end_tags: true,
                ..Default::default()
            },
        ),
        (
            "T_Sections",
            RunOptions {
                sections: Some("4".into()),
                ..Default::default()
            },
        ),
        (
            "T_SectionRanges",
            RunOptions {
                sections: Some("1,4-6,3".into()),
                ..Default::default()
            },
        ),
        (
            "T_SoftDelimiters",
            RunOptions {
                soft_limit: Some(4),
                hard_limit: Some(6),
                ..Default::default()
            },
        ),
        (
            "T_Trace",
            RunOptions {
                trace: Some(String::new()),
                ..Default::default()
            },
        ),
        (
            "T_Unification",
            RunOptions {
                trace_name_only: true,
                ..Default::default()
            },
        ),
        (
            "T_Parentheses",
            RunOptions {
                trace_encl: true,
                ..Default::default()
            },
        ),
        (
            "T_OriginPassing",
            RunOptions {
                no_pass_origin: true,
                ..Default::default()
            },
        ),
        (
            "T_Dependency_Loops",
            RunOptions {
                dep_no_crossing: true,
                ..Default::default()
            },
        ),
        (
            "T_AnyMinusSome",
            RunOptions {
                unique_tags: true,
                ..Default::default()
            },
        ),
        (
            "T_MapAdd_Different",
            RunOptions {
                trace: Some(String::new()),
                split_mappings: true,
                ..Default::default()
            },
        ),
    ];
    for (name, options) in &cases {
        assert_runs_as_expected(name, options);
    }
}

// [spec:cg3:req:embed.grammar-options/test]
#[test]
fn a_grammars_cmdargs_reach_its_run() {
    // T_CmdArgs's grammar sets `CMDARGS += --num-windows 4`, and its expected
    // output depends on it.
    assert_runs_as_expected("T_CmdArgs", &RunOptions::default());

    let grammar = CompiledGrammar::from_cg3b(&cg3b("T_CmdArgs"), &LoadOptions::default()).unwrap();
    let unmerged = RunOptions::default().to_table();
    let mut without = Vec::new();
    grammar
        .prepare(&unmerged, RunContext::default())
        .unwrap()
        .run(&input("T_CmdArgs"), &mut without)
        .unwrap();
    let with = grammar
        .run(&input("T_CmdArgs"), &RunOptions::default())
        .unwrap();
    assert_ne!(with, without, "the CMDARGS window count changes the output");

    // CMDARGS give a value only to an option the caller left unset.
    let explicit = RunOptions {
        num_windows: Some(2),
        ..Default::default()
    };
    let mut table = explicit.to_table();
    cg3::options_parser::merge_grammar_options(&mut table, &grammar.core().cmdargs, "", None);
    assert_eq!(table[cg3::options::Opt::NumWindows as usize].value, "2");
}

// [spec:cg3:req:main.cmdargs-no-paths/test]
// A tool warning of an option it left out names the line of the statement that
// gave it and its source; the last statement of each kind is the one whose
// options apply, and an included source has its own lines.
#[test]
fn a_textual_grammar_records_where_its_cmdargs_are() {
    use cg3::embed::MemoryResolver;
    use cg3::grammar::SourceLine;

    let files: MemoryResolver = [("sub.cg3", "\nCMDARGS-OVERRIDE += --trace ;\n")]
        .into_iter()
        .collect();
    let source = "DELIMITERS = \"<.>\" ;\nCMDARGS += --num-windows 3 ;\n\n\
                  CMDARGS += --num-windows 4 ;\nINCLUDE sub.cg3 ;\nSELECT (*) ;\n";
    let grammar = CompiledGrammar::from_text(
        source.as_bytes(),
        "main.cg3",
        files,
        &LoadOptions::default(),
    )
    .unwrap();
    let core = grammar.core();
    assert_eq!(core.cmdargs, "--num-windows 4 ");
    assert_eq!(core.cmdargs_at, Some(SourceLine { source: 0, line: 4 }));
    let at = core.cmdargs_override_at.expect("the included statement");
    assert_eq!(at.line, 2);
    assert!(core.source_names[at.source as usize].ends_with("sub.cg3"));

    let binary =
        CompiledGrammar::from_cg3b(&grammar.to_cg3b().unwrap(), &LoadOptions::default()).unwrap();
    assert_eq!(binary.core().cmdargs, core.cmdargs);
    assert_eq!(binary.core().cmdargs_at, None, "a .cg3b records no line");
}

// [spec:cg3:req:embed.runs-independent/test]
#[test]
fn runs_share_nothing_but_the_grammar() {
    let grammar =
        CompiledGrammar::from_cg3b(&cg3b("T_Variables"), &LoadOptions::default()).unwrap();
    let options = RunOptions::default();
    let first = grammar.run(&input("T_Variables"), &options).unwrap();
    let other = grammar.run(&input("T_Barrier"), &options).unwrap();
    assert_eq!(grammar.run(&input("T_Variables"), &options).unwrap(), first);

    let threads: Vec<_> = (0..4)
        .map(|i| {
            let grammar = grammar.clone();
            let options = options.clone();
            std::thread::spawn(move || {
                let name = if i % 2 == 0 {
                    "T_Variables"
                } else {
                    "T_Barrier"
                };
                (i, grammar.run(&input(name), &options).unwrap())
            })
        })
        .collect();
    for t in threads {
        let (i, out) = t.join().unwrap();
        assert_eq!(&out, if i % 2 == 0 { &first } else { &other });
    }
}

// [spec:cg3:req:embed.load/test]
#[test]
fn partial_or_foreign_bytes_fail_to_load() {
    let blob = cg3b("T_Barrier");
    let truncated = CompiledGrammar::from_cg3b(&blob[..blob.len() / 2], &LoadOptions::default());
    let message = truncated
        .err()
        .expect("half a .cg3b is refused")
        .to_string();
    assert!(message.contains("ends early"), "{message}");
    assert!(CompiledGrammar::from_cg3b(b"CG3B", &LoadOptions::default()).is_err());
    assert!(CompiledGrammar::from_cg3b(b"not a grammar", &LoadOptions::default()).is_err());
}

// [spec:cg3:req:embed.run-options/test]
#[test]
fn formats_name_their_stream_options() {
    use cg3::options::Opt;
    let table = RunOptions {
        input: Some(Format::Apertium),
        output: Some(Format::Jsonl),
        ..Default::default()
    }
    .to_table();
    assert!(table[Opt::InApertium as usize].does_occur);
    assert!(table[Opt::OutJsonl as usize].does_occur);
    // vislcg3 writes CG when no `--out-*` is given; there is no `--out-cg`.
    let cg = RunOptions {
        output: Some(Format::Cg),
        ..Default::default()
    }
    .to_table();
    assert_eq!(
        cg.iter().filter(|o| o.does_occur).count(),
        0,
        "asking for CG output sets nothing"
    );
}

/// Every corpus grammar's path and source, but those whose `EXTERNAL` rules
/// would start a process.
fn textual_corpus() -> Vec<(String, PathBuf, Vec<u8>)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test");
    let mut grammars: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|dir| {
            dir.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("T_"))
                && dir.join("grammar.cg3").is_file()
                && dir.join("input.txt").is_file()
        })
        .map(|dir| {
            let name = dir.file_name().unwrap().to_string_lossy().into_owned();
            let path = dir.join("grammar.cg3");
            let source = std::fs::read(&path).unwrap();
            (name, path, source)
        })
        .filter(|(_, _, source)| {
            !String::from_utf8_lossy(source)
                .lines()
                .any(|l| l.trim_start().starts_with("EXTERNAL"))
        })
        .collect();
    grammars.sort();
    grammars
}

// [spec:cg3:req:embed.load-text/test]
#[test]
fn a_textual_grammar_runs_as_its_cg3b_does() {
    let corpus = textual_corpus();
    assert!(corpus.len() > 50, "only {} corpus grammars", corpus.len());
    let options = RunOptions::default();
    for (name, path, source) in &corpus {
        let text = CompiledGrammar::from_text(
            source,
            path.to_str().unwrap(),
            FileResolver,
            &LoadOptions::default(),
        )
        .unwrap_or_else(|e| panic!("{name}: the textual grammar loads: {e}"));
        let binary = CompiledGrammar::from_cg3b(&cg3b(name), &LoadOptions::default())
            .expect("the .cg3b loads");
        let input = input(name);
        match (text.run(&input, &options), binary.run(&input, &options)) {
            (Ok(a), Ok(b)) => assert!(a == b, "{name}: the outputs differ"),
            (Err(a), Err(b)) => assert_eq!(a.to_string(), b.to_string(), "{name}"),
            (a, b) => panic!("{name}: text gives {:?}, .cg3b {:?}", a.err(), b.err()),
        }
    }
}

// [spec:cg3:req:embed.load-text/test]
// [spec:cg3:req:embed.include-resolver/test]
#[test]
fn a_relative_include_resolves_against_the_named_file() {
    let path = corpus("T_Include").join("grammar.cg3");
    let source = std::fs::read(&path).unwrap();
    let grammar = CompiledGrammar::from_text(
        &source,
        path.to_str().unwrap(),
        FileResolver,
        &LoadOptions::default(),
    )
    .expect("T_Include's includes are found beside it");
    let got = grammar
        .run(&input("T_Include"), &RunOptions::default())
        .unwrap();
    let expected = std::fs::read_to_string(corpus("T_Include").join("expected.txt")).unwrap();
    assert!(same_output(&expected, &String::from_utf8(got).unwrap()));

    let elsewhere = corpus("T_Active").join("grammar.cg3");
    let refused = CompiledGrammar::from_text(
        &source,
        elsewhere.to_str().unwrap(),
        FileResolver,
        &LoadOptions::default(),
    )
    .err()
    .expect("T_Active's directory has no sets.cg3");
    let cg3::error::Cg3Error::Grammar(cg3::error::GrammarError::Parse { errors, .. }) = refused
    else {
        panic!("a parse failure, not {refused}");
    };
    assert!(errors[0].to_string().contains("sets.cg3"), "{errors:?}");
}

// [spec:cg3:req:embed.load-text/test]
#[test]
fn a_failed_parse_carries_its_errors_and_source() {
    use cg3::error::{Cg3Error, GrammarError};
    let source = b"DELIMITERS = \"<.>\" ;\nSELECT NoSuchSet ;\nREMOVE AlsoMissing ;\n";
    let error =
        CompiledGrammar::from_text(source, "broken.cg3", FileResolver, &LoadOptions::default())
            .err()
            .expect("undefined sets are refused");
    let Cg3Error::Grammar(GrammarError::Parse { errors, sources }) = error else {
        panic!("a parse failure, not {error}");
    };
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].name, "broken.cg3");
    assert_eq!(sources[0].text.as_bytes(), source);
}

/// The writers read a grammar and leave it as it was: every corpus grammar,
/// loaded from text or from its `.cg3b`, writes the same bytes twice, and runs
/// after the writes as it ran before them.
// [spec:cg3:req:embed.write-binary/test]
// [spec:cg3:req:embed.write-text/test]
#[test]
fn writing_a_grammar_leaves_it_unchanged() {
    let options = RunOptions::default();
    for (name, path, source) in &textual_corpus() {
        let text = CompiledGrammar::from_text(
            source,
            path.to_str().unwrap(),
            FileResolver,
            &LoadOptions::default(),
        )
        .unwrap();
        let cg3b = text.to_cg3b().unwrap();
        let binary = CompiledGrammar::from_cg3b(&cg3b, &LoadOptions::default()).unwrap();
        assert_eq!(
            binary.companion().unwrap(),
            None,
            "{name}: a .cg3b has no sources"
        );
        let input = input(name);
        for grammar in [&text, &binary] {
            let before = grammar.run(&input, &options).map_err(|e| e.to_string());
            let written = (
                grammar.to_cg3b().unwrap(),
                grammar.companion().unwrap(),
                grammar.to_text(),
            );
            let again = (
                grammar.to_cg3b().unwrap(),
                grammar.companion().unwrap(),
                grammar.to_text(),
            );
            assert!(written == again, "{name}: a second write differs");
            let after = grammar.run(&input, &options).map_err(|e| e.to_string());
            assert_eq!(before, after, "{name}: a run after the writes differs");
        }
        assert!(
            text.companion().unwrap().is_some(),
            "{name}: the sources were kept"
        );
    }
}

/// `cg3::convert` converts T_Jsonl's stream to JSONL and back as its upstream
/// expectations say cg-conv does, detects the format when none is named, and
/// reads plain text for `add_tags`.
// [spec:cg3:req:embed.convert/test]
#[test]
fn convert_gives_cg_convs_expected_streams() {
    use cg3::{ConvertOptions, convert};
    let dir = corpus("T_Jsonl");
    let read = |name: &str| std::fs::read(dir.join(name)).unwrap();
    let options = |input, output| ConvertOptions {
        input,
        output: Some(output),
        parse_dep: true,
        deleted: true,
        ..Default::default()
    };
    let jsonl = convert(
        &read("input.txt"),
        &options(Some(Format::Cg), Format::Jsonl),
    )
    .unwrap();
    assert!(jsonl == read("expected.cg-to-jsonl.txt"), "CG to JSONL");
    for named in [Some(Format::Jsonl), None] {
        let cg = convert(&jsonl, &options(named, Format::Cg)).unwrap();
        assert!(
            cg == read("expected.jsonl-to-cg.txt"),
            "JSONL to CG, {named:?}"
        );
    }

    let tagged = ConvertOptions {
        add_tags: true,
        ..Default::default()
    };
    let words = String::from_utf8(convert(b"Two words\n", &tagged).unwrap()).unwrap();
    assert!(words.contains("\"<Two>\""), "{words}");
    assert!(words.contains("\t\"two\""), "{words}");
}

/// T_Include's files, held in memory under the names its grammar gives them.
fn include_files() -> cg3::embed::MemoryResolver {
    ["grammar.cg3", "sets.cg3", "rules.cg3"]
        .into_iter()
        .map(|name| (name, std::fs::read(corpus("T_Include").join(name)).unwrap()))
        .collect()
}

/// A grammar whose includes are held in memory compiles and runs as it does
/// from its files, with each include named as vislcg3 names it beside the
/// grammar; an include the files do not hold fails the parse naming it as the
/// grammar writes it and where it was looked for.
// [spec:cg3:req:embed.include-resolver/test]
// [spec:cg3:req:embed.include-refusal/test]
#[test]
fn includes_resolve_from_files_held_in_memory() {
    let path = corpus("T_Include").join("grammar.cg3");
    let source = std::fs::read(&path).unwrap();
    let from_memory = CompiledGrammar::from_text(
        &source,
        "grammar.cg3",
        include_files(),
        &LoadOptions::default(),
    )
    .unwrap();
    let from_disk = CompiledGrammar::from_text(
        &source,
        path.to_str().unwrap(),
        FileResolver,
        &LoadOptions::default(),
    )
    .unwrap();
    assert!(from_memory.to_cg3b().unwrap() == from_disk.to_cg3b().unwrap());
    let options = RunOptions::default();
    let input = input("T_Include");
    assert_eq!(
        from_memory.run(&input, &options).unwrap(),
        from_disk.run(&input, &options).unwrap()
    );
    let names: Vec<String> = from_memory
        .core()
        .sources
        .iter()
        .map(|s| s.name.clone())
        .collect();
    assert_eq!(names, ["grammar.cg3", "./sets.cg3", "./rules.cg3"]);

    let only_sets: cg3::embed::MemoryResolver = [(
        "sets.cg3",
        std::fs::read(corpus("T_Include").join("sets.cg3")).unwrap(),
    )]
    .into_iter()
    .collect();
    let refused =
        CompiledGrammar::from_text(&source, "grammar.cg3", only_sets, &LoadOptions::default())
            .err()
            .expect("rules.cg3 is not among the files");
    let cg3::error::Cg3Error::Grammar(cg3::error::GrammarError::Parse { errors, .. }) = refused
    else {
        panic!("a parse failure, not {refused}");
    };
    assert!(
        matches!(&errors[0].kind, cg3::error::ParseErrorKind::IncludeUnreadable { name, unreadable }
            if name == "rules.cg3" && unreadable.path == "./rules.cg3"),
        "{errors:?}"
    );
    assert!(
        errors[0]
            .to_string()
            .contains("`rules.cg3`, looked for at `./rules.cg3`"),
        "{}",
        errors[0]
    );
}

/// A grammar loaded from text quotes its rule when a run fails in it, out of
/// the text it parsed: here there is no file to read, since its include came
/// from memory.
// [spec:cg3:req:embed.include-resolver/test]
#[test]
fn a_runtime_failure_quotes_the_kept_sources() {
    let lists = "LIST N = (n) ;\n\nSECTION\nADD (@ok) N ;\nADD (VSTR:$1) (\"<\\(.*\\)>\"r) ;\n";
    let files: cg3::embed::MemoryResolver = [("lists.cg3", lists)].into_iter().collect();
    let grammar = CompiledGrammar::from_text(
        b"DELIMITERS = \"<$.>\" ;\nINCLUDE lists.cg3 ;\n",
        "nowhere/nb.cg3",
        files,
        &LoadOptions::default(),
    )
    .unwrap();
    let error = grammar
        .run(b"\"<(x>\"\n\t\"x\" n\n", &RunOptions::default())
        .expect_err("the tag cannot be built");
    let cg3::error::Cg3Error::Run(cg3::error::RunError::TagConstruction {
        source, sources, ..
    }) = error
    else {
        panic!("a tag construction failure, not {error}");
    };
    assert_eq!(source.file, "lists.cg3", "{source:?}");
    assert!(
        sources
            .iter()
            .any(|s| s.name == "lists.cg3" && s.text == lists)
    );
}

/// The names a [`Bundle`] was asked for, each with the source that asked.
type Asked = std::rc::Rc<std::cell::RefCell<Vec<(String, String)>>>;

/// A host's resolver over the files of a language bundle: a name is found
/// beside the source that includes it, and an absolute name, a `~` and a `..`
/// that climbs out of the bundle are refused.
struct Bundle {
    files: Vec<(String, String)>,
    asked: Asked,
}

impl Bundle {
    fn new(files: &[(&str, &str)]) -> Bundle {
        Bundle {
            files: files
                .iter()
                .map(|&(name, text)| (name.to_owned(), text.to_owned()))
                .collect(),
            asked: Asked::default(),
        }
    }
}

impl cg3::embed::IncludeResolver for Bundle {
    fn read(
        &self,
        name: &str,
        includer: &str,
    ) -> Result<cg3::embed::Included, cg3::embed::UnreadableInclude> {
        self.asked
            .borrow_mut()
            .push((name.to_owned(), includer.to_owned()));
        let refused = || cg3::embed::UnreadableInclude {
            path: name.to_owned(),
            source: std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "the name reaches outside the bundle",
            ),
        };
        if name.starts_with('/') || name.starts_with('~') {
            return Err(refused());
        }
        let mut parts: Vec<&str> = includer.split('/').collect();
        parts.pop();
        for part in name.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop().ok_or_else(refused)?;
                }
                part => parts.push(part),
            }
        }
        let path = parts.join("/");
        match self.files.iter().find(|(file, _)| *file == path) {
            Some((_, text)) => Ok(cg3::embed::Included {
                name: path,
                bytes: text.clone().into_bytes(),
            }),
            None => Err(cg3::embed::UnreadableInclude {
                path,
                source: std::io::ErrorKind::NotFound.into(),
            }),
        }
    }

    fn identity(&self, name: &str) -> Option<PathBuf> {
        Some(PathBuf::from(name))
    }
}

const NOUN_AND_VERB: &[u8] = b"\"<word>\"\n\t\"word\" n\n\t\"word\" v\n";
const NOUN: &str = "\"<word>\"\n\t\"word\" n\n";

/// A caller's resolver is asked for every include, nested ones too, with the
/// name the grammar writes and the name of the source that includes it, and
/// the grammar is what it gives.
// [spec:cg3:req:embed.include-resolver/test]
#[test]
fn a_callers_resolver_reads_every_include() {
    let bundle = Bundle::new(&[
        ("lists/nouns.cg3", "LIST N = n ;\nINCLUDE verbs.cg3 ;\n"),
        ("lists/verbs.cg3", "LIST V = v ;\nINCLUDE ../rules.cg3 ;\n"),
        ("rules.cg3", "SECTION\nREMOVE V IF (0 N) ;\n"),
    ]);
    let asked = Asked::clone(&bundle.asked);
    let grammar = CompiledGrammar::from_text(
        b"DELIMITERS = \"<$.>\" ;\nINCLUDE lists/nouns.cg3 ;\n",
        "grammar.cg3",
        bundle,
        &LoadOptions::default(),
    )
    .unwrap();
    let pair = |name: &str, includer: &str| (name.to_owned(), includer.to_owned());
    assert_eq!(
        *asked.borrow(),
        [
            pair("lists/nouns.cg3", "grammar.cg3"),
            pair("verbs.cg3", "lists/nouns.cg3"),
            pair("../rules.cg3", "lists/verbs.cg3"),
        ]
    );
    let names: Vec<&str> = grammar
        .core()
        .sources
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "grammar.cg3",
            "lists/nouns.cg3",
            "lists/verbs.cg3",
            "rules.cg3"
        ]
    );
    let output = grammar.run(NOUN_AND_VERB, &RunOptions::default()).unwrap();
    assert_eq!(String::from_utf8(output).unwrap(), NOUN);
}

/// A name the resolver refuses fails the parse with one error, naming the
/// include as the grammar writes it, the source that includes it and the line
/// of the `INCLUDE`, in the top-level source and in one it includes. Nothing
/// after it is read: the next `INCLUDE` is never asked for, and the undefined
/// set after it is never reported.
// [spec:cg3:req:embed.include-refusal/test]
#[test]
fn a_refused_include_fails_naming_it() {
    use cg3::error::{Cg3Error, GrammarError, ParseErrorKind};

    for refused in ["/etc/passwd", "~/.profile", "../../outside.cg3"] {
        let nested = format!("LIST N = n ;\n\nINCLUDE {refused} ;\nINCLUDE nouns.cg3 ;\n");
        let bundle = Bundle::new(&[
            ("lists/nouns.cg3", "LIST N = n ;\n"),
            ("lists/refusing.cg3", &nested),
        ]);
        let top_level = format!(
            "DELIMITERS = \"<$.>\" ;\nLIST N = n ;\nINCLUDE {refused} ;\n\
             INCLUDE lists/nouns.cg3 ;\nSELECT Undefined ;\n"
        );
        let through_another = "DELIMITERS = \"<$.>\" ;\nINCLUDE lists/refusing.cg3 ;\n\
                               INCLUDE lists/nouns.cg3 ;\nSELECT Undefined ;\n";
        for (top, includer, line) in [
            (top_level.as_str(), "grammar.cg3", 3),
            (through_another, "lists/refusing.cg3", 3),
        ] {
            let bundle = Bundle {
                files: bundle.files.clone(),
                asked: Asked::default(),
            };
            let asked = Asked::clone(&bundle.asked);
            let error = CompiledGrammar::from_text(
                top.as_bytes(),
                "grammar.cg3",
                bundle,
                &LoadOptions::default(),
            )
            .err()
            .unwrap_or_else(|| panic!("{refused} is refused"));
            let Cg3Error::Grammar(GrammarError::Parse { errors, sources }) = error else {
                panic!("a parse failure, not {error}");
            };
            assert_eq!(errors.len(), 1, "{refused}: {errors:#?}");
            let error = &errors[0];
            assert!(
                matches!(&error.kind, ParseErrorKind::IncludeUnreadable { name, unreadable }
                    if name == refused
                        && unreadable.source.kind() == std::io::ErrorKind::PermissionDenied),
                "{error:?}"
            );
            assert_eq!(error.line, line, "{error:?}");
            let span = error.span.as_ref().expect("placed on the include");
            assert_eq!(sources[span.source].name, includer);
            let shown = error.to_string();
            assert!(
                shown.contains(&format!("`{refused}`"))
                    && shown.contains(&format!("on line {line}")),
                "{shown}"
            );
            assert_eq!(
                asked.borrow().last(),
                Some(&(refused.to_owned(), includer.to_owned()))
            );
        }
    }
}

/// The default resolver finds each include beside the file that includes it,
/// at every depth, rather than beside the top-level grammar.
// [spec:cg3:req:embed.include-resolver/test]
#[test]
fn the_default_resolver_reads_beside_each_including_file() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("include-beside-includer");
    std::fs::create_dir_all(dir.join("lists")).unwrap();
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    write(
        "grammar.cg3",
        "DELIMITERS = \"<$.>\" ;\nINCLUDE lists/sets.cg3 ;\nSECTION\nREMOVE V ;\n",
    );
    write("lists/sets.cg3", "INCLUDE verbs.cg3 ;\n");
    write("lists/verbs.cg3", "LIST V = v ;\n");
    // Found only by resolving `verbs.cg3` against the top-level grammar.
    write("verbs.cg3", "LIST V = n ;\n");

    let top = dir.join("grammar.cg3");
    let grammar = CompiledGrammar::from_text(
        &std::fs::read(&top).unwrap(),
        top.to_str().unwrap(),
        FileResolver,
        &LoadOptions::default(),
    )
    .unwrap();
    let names: Vec<&str> = grammar
        .core()
        .sources
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(
        names[1..],
        [
            dir.join("lists/sets.cg3").to_str().unwrap(),
            dir.join("lists/verbs.cg3").to_str().unwrap(),
        ]
    );
    let output = grammar.run(NOUN_AND_VERB, &RunOptions::default()).unwrap();
    assert_eq!(String::from_utf8(output).unwrap(), NOUN);
}

/// `cg3::mwesplit` splits T_MweSplit's multi-word cohorts as its expected
/// output says cg-mwesplit does.
// [spec:cg3:req:embed.mwesplit/test]
#[test]
fn mwesplit_splits_the_corpus_multiwords() {
    let got = cg3::mwesplit(&input("T_MweSplit")).unwrap();
    let expected = std::fs::read_to_string(corpus("T_MweSplit").join("expected.txt")).unwrap();
    assert!(same_output(&expected, &String::from_utf8(got).unwrap()));
}

/// Every Apertium corpus grammar run through `CompiledGrammar::proc` gives the
/// output its expectations say cg-proc gives, T_Generate in generation mode.
// [spec:cg3:req:embed.proc/test]
#[test]
fn proc_runs_the_apertium_corpus_as_cg_proc() {
    use cg3::embed::ProcOptions;
    let root = corpus("Apertium");
    let mut ran = 0;
    for dir in std::fs::read_dir(&root).unwrap() {
        let dir = dir.unwrap().path();
        let Ok(source) = std::fs::read(dir.join("grammar.cg3")) else {
            continue;
        };
        let generate = dir.ends_with("T_Generate");
        let options = ProcOptions {
            generation: generate,
            first: generate,
            no_word_forms: generate,
            ..Default::default()
        };
        let path = dir.join("grammar.cg3");
        let grammar = CompiledGrammar::from_text(
            &source,
            path.to_str().unwrap(),
            FileResolver,
            &LoadOptions::default(),
        )
        .unwrap();
        let got = grammar
            .proc(&std::fs::read(dir.join("input.txt")).unwrap(), &options)
            .unwrap();
        let expected = std::fs::read_to_string(dir.join("expected.txt")).unwrap();
        assert!(
            same_output(&expected, &String::from_utf8(got).unwrap()),
            "{}",
            dir.display()
        );
        ran += 1;
    }
    assert!(ran > 30, "only {ran} Apertium grammars");
}

/// A grammar relabelled through `CompiledGrammar::relabel` runs as the
/// relabel fixtures expect, from text or from its `.cg3b`, and relabelling
/// leaves both grammars as they were.
// [spec:cg3:req:embed.relabel/test]
#[test]
fn relabel_makes_a_new_grammar_from_two() {
    for name in ["T_RelabelList", "T_RelabelSet"] {
        let read = |file: &str| std::fs::read(corpus(name).join(file)).unwrap();
        let text = CompiledGrammar::from_text(
            &read("grammar.cg3"),
            "grammar.cg3",
            FileResolver,
            &LoadOptions::default(),
        )
        .unwrap();
        let binary =
            CompiledGrammar::from_cg3b(&text.to_cg3b().unwrap(), &LoadOptions::default()).unwrap();
        let relabels = CompiledGrammar::from_text(
            &read("relabel.cg3r"),
            "relabel.cg3r",
            FileResolver,
            &LoadOptions::default(),
        )
        .unwrap();
        let expected = String::from_utf8(read("expected.txt")).unwrap();
        let unchanged = |g: &CompiledGrammar| (g.to_cg3b().unwrap(), g.to_text());
        for grammar in [&text, &binary] {
            let before = (unchanged(grammar), unchanged(&relabels));
            let relabelled = grammar.relabel(&relabels).unwrap();
            assert!(
                (unchanged(grammar), unchanged(&relabels)) == before,
                "{name}"
            );
            let got = relabelled
                .run(&read("input.txt"), &RunOptions::default())
                .unwrap();
            assert!(
                same_output(&expected, &String::from_utf8(got).unwrap()),
                "{name}"
            );
            let again = grammar.relabel(&relabels).unwrap();
            assert!(
                again.to_cg3b().unwrap() == relabelled.to_cg3b().unwrap(),
                "{name}"
            );
        }
    }
    let rules = CompiledGrammar::from_text(
        b"DELIMITERS = \"<.>\" ;\nREMOVE (x) ;\n",
        "rules.cg3",
        FileResolver,
        &LoadOptions::default(),
    )
    .unwrap();
    let refused = rules
        .relabel(&rules)
        .err()
        .expect("a REMOVE rule relabels nothing");
    assert!(
        matches!(
            refused,
            cg3::error::Cg3Error::Grammar(cg3::error::GrammarError::RelabelRule(_))
        ),
        "{refused}"
    );
}

/// `LoadOptions` act as vislcg3's load-time flags: T_NRules's rule filters and
/// T_CG2Compat's compatibility mode give their expected output, a `.cg3b`
/// keeps the prefix it was compiled with, and a `--prefix` in a grammar's
/// `CMDARGS` sets the prefix its mappings are read with.
// [spec:cg3:req:embed.load-options/test]
#[test]
fn load_options_act_as_vislcg3s_load_flags() {
    let text = |name: &str, options: &LoadOptions| {
        let path = corpus(name).join("grammar.cg3");
        CompiledGrammar::from_text(
            &std::fs::read(&path).unwrap(),
            path.to_str().unwrap(),
            FileResolver,
            options,
        )
    };
    let expected = |name: &str| std::fs::read_to_string(corpus(name).join("expected.txt")).unwrap();
    let runs = |grammar: &CompiledGrammar, name: &str, options: &RunOptions| {
        let got = grammar.run(&input(name), options).unwrap();
        same_output(&expected(name), &String::from_utf8(got).unwrap())
    };

    let nrules = LoadOptions {
        nrules: Some("pick".into()),
        nrules_v: Some("X".into()),
        ..Default::default()
    };
    let run = RunOptions::default();
    let filtered = CompiledGrammar::from_cg3b(&cg3b("T_NRules"), &nrules).unwrap();
    assert!(runs(&text("T_NRules", &nrules).unwrap(), "T_NRules", &run));
    assert!(runs(&filtered, "T_NRules", &run));
    assert!(!runs(
        &text("T_NRules", &LoadOptions::default()).unwrap(),
        "T_NRules",
        &run
    ));

    let compat = LoadOptions {
        vislcg_compat: true,
        ..Default::default()
    };
    let ordered = RunOptions {
        ordered: true,
        ..Default::default()
    };
    assert!(runs(
        &text("T_CG2Compat", &compat).unwrap(),
        "T_CG2Compat",
        &ordered
    ));

    let prefix = |c| LoadOptions {
        prefix: Some(c),
        ..Default::default()
    };
    assert!(CompiledGrammar::from_cg3b(&cg3b("T_Select"), &prefix('@')).is_ok());
    let refused = CompiledGrammar::from_cg3b(&cg3b("T_Select"), &prefix('%'))
        .err()
        .expect("another prefix");
    assert!(matches!(
        refused,
        cg3::error::Cg3Error::Grammar(cg3::error::GrammarError::PrefixMismatch)
    ));
    let bad = LoadOptions {
        nrules_v: Some("(".into()),
        ..Default::default()
    };
    let refused = text("T_NRules", &bad)
        .err()
        .expect("a pattern that does not compile");
    assert!(refused.to_string().contains("in --nrules-v ("), "{refused}");

    // An input reading tagged %x is mapped only under the prefix %, and a
    // MAP rule passes a mapped reading by.
    let map = |cmdargs: &str| {
        let source = format!("DELIMITERS = \"<.>\" ;\n{cmdargs}MAP (%b) (w) ;\n");
        let grammar = CompiledGrammar::from_text(
            source.as_bytes(),
            "map.cg3",
            FileResolver,
            &LoadOptions::default(),
        )
        .unwrap();
        String::from_utf8(grammar.run(b"\"<a>\"\n\t\"a\" w %x\n", &run).unwrap()).unwrap()
    };
    assert_eq!(map("CMDARGS += --prefix % ;\n"), "\"<a>\"\n\t\"a\" w %x\n");
    assert_eq!(map(""), "\"<a>\"\n\t\"a\" w %x %b\n");
}

/// A grammar whose one `EXTERNAL` rule, on line 3, runs `command`.
fn external_grammar(command: &str) -> String {
    format!("DELIMITERS = \"<$.>\" ;\nSECTION\nEXTERNAL ONCE {command} (*) ;\n")
}

/// The grammar error a load refusing an `EXTERNAL` rule fails with.
fn refusal(loaded: Result<CompiledGrammar, cg3::error::Cg3Error>) -> cg3::error::GrammarError {
    match loaded {
        Err(cg3::error::Cg3Error::Grammar(
            refused @ cg3::error::GrammarError::ExternalRefused { .. },
        )) => refused,
        Err(other) => panic!("refused for another reason: {other}"),
        Ok(_) => panic!("a grammar with an EXTERNAL rule loaded"),
    }
}

/// A grammar with an `EXTERNAL` rule fails to load unless its loader allows
/// external programs, from text and from the `.cg3b` compiled from it, with an
/// error naming the rule, its line, its source and the command it would run.
/// A rule the `--nrules` filters drop is not there to refuse.
// [spec:cg3:req:embed.external-refused/test]
#[test]
fn an_external_rule_fails_the_load_unless_allowed() {
    let source = external_grammar("./anything");
    let text = |options: &LoadOptions| {
        CompiledGrammar::from_text(source.as_bytes(), "ext.cg3", FileResolver, options)
    };
    let refused = refusal(text(&LoadOptions::default()));
    assert!(
        matches!(
            &refused,
            cg3::error::GrammarError::ExternalRefused { name: None, line: Some(3), file: Some(file), command }
                if file == "ext.cg3" && command == "./anything"
        ),
        "{refused:?}"
    );
    assert_eq!(
        refused.to_string(),
        "EXTERNAL rule on line 3 of ext.cg3 would run `./anything`, \
         and the grammar was not loaded with external programs allowed"
    );

    let allow = LoadOptions {
        allow_external: true,
        ..Default::default()
    };
    let cg3b = text(&allow).expect("allowed, it loads").to_cg3b().unwrap();
    let refused = refusal(CompiledGrammar::from_cg3b(&cg3b, &LoadOptions::default()));
    assert_eq!(
        refused.to_string(),
        "EXTERNAL rule on line 3 would run `./anything`, \
         and the grammar was not loaded with external programs allowed",
        "a .cg3b keeps the line but not the source's name"
    );
    assert!(CompiledGrammar::from_cg3b(&cg3b, &allow).is_ok());

    let named =
        "DELIMITERS = \"<.>\" ;\nSELECT (n) ;\nEXTERNAL:pipe ALWAYS \"prog --flag\" (*) ;\n";
    let refused = refusal(CompiledGrammar::from_text(
        named.as_bytes(),
        "named.cg3",
        FileResolver,
        &LoadOptions::default(),
    ));
    assert!(
        refused
            .to_string()
            .starts_with("EXTERNAL rule `pipe` on line 3 of named.cg3 would run `prog --flag`,"),
        "{refused}"
    );

    let files: cg3::embed::MemoryResolver = [
        (
            "grammar.cg3",
            "DELIMITERS = \"<.>\" ;\nINCLUDE rules.cg3 ;\n".as_bytes(),
        ),
        (
            "rules.cg3",
            "SECTION\nEXTERNAL ALWAYS ./tool (*) ;\n".as_bytes(),
        ),
    ]
    .into_iter()
    .collect();
    let refused = refusal(CompiledGrammar::from_text(
        b"DELIMITERS = \"<.>\" ;\nINCLUDE rules.cg3 ;\n",
        "grammar.cg3",
        files,
        &LoadOptions::default(),
    ));
    assert!(
        refused
            .to_string()
            .starts_with("EXTERNAL rule on line 2 of ./rules.cg3 would run `./tool`,"),
        "an included rule is named in the file that writes it: {refused}"
    );

    let dropped = LoadOptions {
        nrules_v: Some("^pipe$".into()),
        ..Default::default()
    };
    assert!(
        CompiledGrammar::from_text(named.as_bytes(), "named.cg3", FileResolver, &dropped).is_ok()
    );
}

/// A program for an `EXTERNAL` rule that records that it ran, in a file
/// beside it, and answers the one-cohort window `"<a>"` / `"a" x` unchanged.
/// The program's path and the file it leaves.
#[cfg(unix)]
fn external_program(name: &str) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;

    let dir =
        std::env::temp_dir().join(format!("cg3-embed-external-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut reply = Vec::new();
    for n in [1u32, 1, 1, 0, 1, 0] {
        reply.extend_from_slice(&n.to_ne_bytes());
    }
    reply.extend_from_slice(&5u16.to_ne_bytes());
    reply.extend_from_slice(b"\"<a>\"");
    for n in [1u32, 4, 0] {
        reply.extend_from_slice(&n.to_ne_bytes());
    }
    std::fs::write(dir.join("reply.bin"), reply).unwrap();
    let ran = dir.join("ran");
    let _ = std::fs::remove_file(&ran);
    let program = dir.join("program.sh");
    let script = format!(
        "#!/bin/sh\ntouch '{}'\ndd bs=1 count=4 of=/dev/null 2>/dev/null\ncat '{}'\n",
        ran.display(),
        dir.join("reply.bin").display()
    );
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    (program, ran)
}

const EXTERNAL_INPUT: &[u8] = b"\"<a>\"\n\t\"a\" x\n";

/// Allowed, a grammar with an `EXTERNAL` rule loads, from text and from its
/// `.cg3b`, and a run starts the program the rule names.
// [spec:cg3:req:embed.external-refused/test]
// [spec:cg3:req:embed.external-run/test]
#[cfg(unix)]
#[test]
fn an_allowed_external_rule_runs_its_program() {
    let (program, ran) = external_program("allowed");
    let source = external_grammar(&format!("\"'{}'\"", program.display()));
    let allow = LoadOptions {
        allow_external: true,
        ..Default::default()
    };
    let grammar =
        CompiledGrammar::from_text(source.as_bytes(), "ext.cg3", FileResolver, &allow).unwrap();
    let output = grammar.run(EXTERNAL_INPUT, &RunOptions::default()).unwrap();
    assert_eq!(output, EXTERNAL_INPUT);
    assert!(ran.is_file(), "the program ran");

    std::fs::remove_file(&ran).unwrap();
    let cg3b = CompiledGrammar::from_cg3b(&grammar.to_cg3b().unwrap(), &allow).unwrap();
    let output = cg3b.run(EXTERNAL_INPUT, &RunOptions::default()).unwrap();
    assert_eq!(output, EXTERNAL_INPUT);
    assert!(ran.is_file(), "the program ran for the .cg3b");
    let _ = std::fs::remove_dir_all(program.parent().unwrap());
}

/// A grammar made a `CompiledGrammar` from its core, as a tool that loads it
/// itself does, starts no program, through `run` or `proc`, until
/// `allowing_external` says it may; nor does an engine its caller drives.
// [spec:cg3:req:embed.external-run/test]
#[cfg(unix)]
#[test]
fn a_run_starts_no_program_unless_allowed() {
    let (program, ran) = external_program("refused");
    let source = external_grammar(&format!("\"'{}'\"", program.display()));
    let allow = LoadOptions {
        allow_external: true,
        ..Default::default()
    };
    let loaded =
        CompiledGrammar::from_text(source.as_bytes(), "ext.cg3", FileResolver, &allow).unwrap();
    let core = std::sync::Arc::clone(loaded.core());

    let made = CompiledGrammar::from(std::sync::Arc::clone(&core));
    let refused = made
        .run(EXTERNAL_INPUT, &RunOptions::default())
        .expect_err("not allowed to start a program");
    assert!(
        matches!(
            &refused,
            cg3::error::Cg3Error::Run(cg3::error::RunError::ExternalRefused { line: 3, command })
                if command.contains("program.sh")
        ),
        "{refused:?}"
    );
    let proc = cg3::embed::ProcOptions {
        stream_format: cg3::embed::ProcFormat::Cg,
        ..Default::default()
    };
    assert!(matches!(
        made.proc(EXTERNAL_INPUT, &proc),
        Err(cg3::error::Cg3Error::Run(
            cg3::error::RunError::ExternalRefused { .. }
        ))
    ));

    let mut engine = cg3::grammar_applicator::GrammarApplicator::new(
        cg3::grammar::Grammar::from_core(std::sync::Arc::clone(&core)),
    );
    engine.set_grammar().unwrap();
    let driven = engine.run_grammar_on_text(
        &mut std::io::Cursor::new(EXTERNAL_INPUT.to_vec()),
        &mut Vec::new(),
    );
    assert!(matches!(
        driven,
        Err(cg3::error::Cg3Error::Run(
            cg3::error::RunError::ExternalRefused { .. }
        ))
    ));
    assert!(!ran.exists(), "no program ran");

    let output = made
        .allowing_external()
        .run(EXTERNAL_INPUT, &RunOptions::default())
        .unwrap();
    assert_eq!(output, EXTERNAL_INPUT);
    assert!(ran.is_file(), "allowed, the program ran");
    let _ = std::fs::remove_dir_all(program.parent().unwrap());
}
