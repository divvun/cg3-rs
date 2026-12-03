//! Loading a compiled grammar and running it, for a program rather than a
//! command line.
//!
//! [`CompiledGrammar::from_cg3b`] loads a `.cg3b` from bytes into a core that
//! every run of it shares, and [`CompiledGrammar::from_text`] parses a textual
//! grammar into one, each under the [`LoadOptions`] vislcg3 applies while it
//! loads a grammar; [`CompiledGrammar::run`] runs it on one input, from
//! bytes to bytes, as vislcg3 runs it on one standard input. The typed
//! [`RunOptions`] are turned into vislcg3's option table and merged with the
//! options the grammar carries in `CMDARGS` and `CMDARGS-OVERRIDE`, so a run
//! sees the options vislcg3 would. [`CompiledGrammar::prepare`] and
//! [`PreparedRun::run`] are what `run` is made of, and what vislcg3 calls with
//! the table it merged itself. [`CompiledGrammar::to_cg3b`],
//! [`CompiledGrammar::companion`] and [`CompiledGrammar::to_text`] write the
//! grammar out as cg-comp and vislcg3 do, and leave it as it was.
//!
//! A grammar's `EXTERNAL` rules run commands through the shell, so a grammar
//! with one loads only when [`LoadOptions::allow_external`] says it may, and
//! runs start those commands only for a grammar that was allowed to.
//!
//! ```
//! use cg3::embed::{CompiledGrammar, LoadOptions, RunOptions};
//! # use cg3::embed::FileResolver;
//! # let text = b"DELIMITERS = \"<.>\" ; SELECT (n) ;";
//! # let cg3b = CompiledGrammar::from_text(text, "n.cg3", FileResolver, &LoadOptions::default())?.to_cg3b()?;
//! let grammar = CompiledGrammar::from_cg3b(&cg3b, &LoadOptions::default())?;
//! let input = b"\"<word>\"\n\t\"word\" n\n\t\"word\" v\n";
//! let output = grammar.run(input, &RunOptions::default())?;
//! assert_eq!(String::from_utf8(output)?, "\"<word>\"\n\t\"word\" n\n");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::io::{Read, Seek, Write};
use std::sync::Arc;

use crate::binary_grammar::BinaryGrammar;
use crate::error::{Cg3Error, GrammarError};
use crate::format_converter::FormatConverter;
use crate::grammar::{Grammar, GrammarCore, GrammarDraft, GrammarNumbered, Phase, TagSpace};
use crate::grammar_applicator::{GrammarApplicator, STDIN_SOURCE_NAME, StreamFormatKind};
use crate::grammar_writer::GrammarWriter;
use crate::igrammar_parser::IGrammarParser;
use crate::options::{Opt, OptionsTable};
use crate::options_parser::IgnoredFileOption;
use crate::profiler::Profiler;
use crate::strings::Keywords::{KExternal, KExternalAlways, KExternalOnce};
use crate::tag_regex::{TagRegex, compile_tag_regex};
use crate::textual_parser::TextualParser;

pub use crate::error::UnreadableInclude;
pub use crate::textual_parser::includes::{
    FileResolver, IncludeResolver, Included, MemoryResolver,
};

// [spec:cg3:req:embed.load]
/// A finished grammar, shared by every run of it.
#[derive(Clone)]
pub struct CompiledGrammar {
    core: Arc<GrammarCore>,
    // [spec:cg3:req:embed.external-run]
    /// Whether its runs may start the programs its `EXTERNAL` rules name.
    allow_external: bool,
}

// [spec:cg3:req:embed.info]
/// What vislcg3's verbose summary reports about a loaded grammar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrammarInfo {
    pub sections: usize,
    pub templates: usize,
    pub rules: usize,
    pub sets: usize,
    pub tags: usize,
    /// Rules no tag index can skip.
    pub rules_any: usize,
    pub has_dependency_rules: bool,
    pub has_relation_rules: bool,
}

// [spec:cg3:req:embed.load-options]
/// The options vislcg3 applies to a grammar while it loads it, one field per
/// option, named after its long form, and whether the grammar may run
/// programs, which vislcg3 has no option for. A flag left `false`, or a value
/// left `None`, is that option left off vislcg3's command line.
#[derive(Clone, Debug, Default)]
pub struct LoadOptions {
    /// `--nrules`: keep only the rules whose names this pattern matches.
    pub nrules: Option<String>,
    /// `--nrules-v`: leave out the rules whose names this pattern matches.
    pub nrules_v: Option<String>,
    /// `--vislcg-compat`: read a textual grammar as VISLCG2 did.
    pub vislcg_compat: bool,
    /// `--prefix`: the mapping prefix. A `.cg3b` must have been compiled with
    /// the one it names.
    pub prefix: Option<char>,
    // [spec:cg3:req:embed.external-refused]
    /// Whether the grammar's `EXTERNAL` rules may run the commands they name,
    /// through the shell and with the rights of the process, as vislcg3 runs
    /// them. Left `false`, a grammar with an `EXTERNAL` rule fails to load: a
    /// grammar the caller did not write could run anything.
    pub allow_external: bool,
}

impl LoadOptions {
    fn rule_filters(&self) -> Result<[Option<TagRegex>; 2], GrammarError> {
        let compile = |pattern: &Option<String>, flag| {
            pattern.as_deref().map(|p| rule_filter(p, flag)).transpose()
        };
        Ok([
            compile(&self.nrules, "--nrules")?,
            compile(&self.nrules_v, "--nrules-v")?,
        ])
    }

    /// The vislcg3 option table `--prefix` is in, where the grammar's own
    /// options are merged before it applies.
    fn prefix_table(&self) -> OptionsTable {
        let mut table = crate::options::options();
        if let Some(prefix) = self.prefix {
            let option = &mut table[Opt::MappingPrefix as usize];
            option.does_occur = true;
            option.value = prefix.to_string();
        }
        table
    }
}

// [spec:cg3:req:embed.load-options]
// [spec:cg3:req:tag-regex.single-seam+1]
/// A `--nrules` or `--nrules-v` pattern, named by `flag`, compiled as vislcg3
/// compiles it.
///
/// Through the tag-regex seam, not `regex::Regex::new`. The C++ compiled these
/// with the same ICU regex engine as every tag pattern, so a filter and a
/// grammar tag spelled identically meant identically. Compiling the filter with
/// a different engine reintroduces exactly the divergences the seam exists to
/// close, on a pattern the same person authored: no `\Q...\E`, ICU's `\Z`/`$`
/// misread as end-of-haystack, `[:script=Greek:]` silently read as a literal
/// character set, and possessive quantifiers taken as ordinary ones so the
/// filter selects MORE rules than asked for.
pub fn rule_filter(pattern: &str, flag: &'static str) -> Result<TagRegex, GrammarError> {
    // Case-sensitive: the C++ compiles it with no flags.
    compile_tag_regex(pattern, false).map_err(|source| GrammarError::RuleFilter {
        flag,
        pattern: pattern.to_string(),
        source,
    })
}

// [spec:cg3:req:embed.load-options]
/// What vislcg3 does with a grammar between loading and finishing it, in
/// either phase a loader returns: merges the options the grammar carries into
/// `options`, as it merges them with its command line, and applies the
/// `--prefix` either gives. A `.cg3b` keeps the prefix it was compiled with.
/// Returns the options the grammar gave that the merge left out, because they
/// name a file.
pub fn merge_load_options<P: Phase>(
    grammar: &mut GrammarCore<P>,
    options: &mut OptionsTable,
    already_forced: Option<&OptionsTable>,
) -> Result<Vec<IgnoredFileOption>, GrammarError> {
    let ignored = crate::options_parser::merge_grammar_options(
        options,
        &grammar.cmdargs,
        &grammar.cmdargs_override,
        already_forced,
    );
    let prefix = &options[Opt::MappingPrefix as usize];
    if prefix.does_occur {
        let prefix = prefix.value.chars().next().unwrap_or('@');
        if grammar.is_binary && grammar.mapping_prefix != prefix {
            return Err(GrammarError::PrefixMismatch);
        }
        grammar.mapping_prefix = prefix;
    }
    Ok(ignored)
}

/// A stream format, as vislcg3's `--in-*` and `--out-*` options name them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Cg,
    Niceline,
    Apertium,
    Fst,
    Plain,
    Jsonl,
    Binary,
}

// [spec:cg3:req:embed.run-options]
/// The options a run reads, one field per vislcg3 option, named after its long
/// form. A flag left `false`, or a value left `None`, is that option left off
/// the command line. An option that takes an optional value is given without
/// one as `Some(String::new())`.
#[derive(Clone, Debug, Default)]
pub struct RunOptions {
    /// `--in-*`; `None` reads CG, as vislcg3 does.
    pub input: Option<Format>,
    /// `--out-*`; `None` writes CG, as vislcg3 does.
    pub output: Option<Format>,
    pub ordered: bool,
    /// `--unsafe`.
    pub unsafe_mode: bool,
    pub sections: Option<String>,
    pub rules: Option<String>,
    pub rule: Option<String>,
    pub debug_rules: Option<String>,
    pub verbose: Option<String>,
    pub no_mappings: bool,
    pub no_corrections: bool,
    pub no_before_sections: bool,
    pub no_sections: bool,
    pub no_after_sections: bool,
    pub trace: Option<String>,
    pub trace_name_only: bool,
    pub trace_no_removed: bool,
    pub trace_encl: bool,
    pub deleted: bool,
    pub single_run: bool,
    pub max_runs: Option<u32>,
    pub unicode_tags: bool,
    pub unique_tags: bool,
    pub print_ids: bool,
    pub print_dep: bool,
    pub num_windows: Option<u32>,
    pub always_span: bool,
    pub soft_limit: Option<u32>,
    pub hard_limit: Option<u32>,
    pub text_delimit: Option<String>,
    pub dep_delimit: Option<String>,
    pub dep_absolute: bool,
    pub dep_original: bool,
    pub dep_allow_loops: bool,
    pub dep_no_crossing: bool,
    pub no_magic_readings: bool,
    pub no_pass_origin: bool,
    pub split_mappings: bool,
    pub show_end_tags: bool,
    pub no_break: bool,
}

impl RunOptions {
    /// The vislcg3 option table these options are: what is set occurs, with its
    /// value; everything else is as `crate::options::options()` leaves it.
    pub fn to_table(&self) -> OptionsTable {
        let mut table = crate::options::options();
        let mut flag = |o: Opt, on: bool| {
            if on {
                table[o as usize].does_occur = true;
            }
        };
        flag(Opt::Ordered, self.ordered);
        flag(Opt::Unsafe, self.unsafe_mode);
        flag(Opt::Nomappings, self.no_mappings);
        flag(Opt::Nocorrections, self.no_corrections);
        flag(Opt::Nobeforesections, self.no_before_sections);
        flag(Opt::Nosections, self.no_sections);
        flag(Opt::Noaftersections, self.no_after_sections);
        flag(Opt::TraceNameOnly, self.trace_name_only);
        flag(Opt::TraceNoRemoved, self.trace_no_removed);
        flag(Opt::TraceEncl, self.trace_encl);
        flag(Opt::PipeDeleted, self.deleted);
        flag(Opt::Singlerun, self.single_run);
        flag(Opt::UnicodeTags, self.unicode_tags);
        flag(Opt::UniqueTags, self.unique_tags);
        flag(Opt::PrintIds, self.print_ids);
        flag(Opt::PrintDep, self.print_dep);
        flag(Opt::AlwaysSpan, self.always_span);
        flag(Opt::DepAbsolute, self.dep_absolute);
        flag(Opt::DepOriginal, self.dep_original);
        flag(Opt::DepAllowLoops, self.dep_allow_loops);
        flag(Opt::DepBlockCrossing, self.dep_no_crossing);
        flag(Opt::MagicReadings, self.no_magic_readings);
        flag(Opt::NoPassOrigin, self.no_pass_origin);
        flag(Opt::SplitMappings, self.split_mappings);
        flag(Opt::ShowEndTags, self.show_end_tags);
        flag(Opt::NoBreak, self.no_break);
        if let Some(f) = self.input {
            flag(input_option(f), true);
        }
        if let Some(o) = self.output.and_then(output_option) {
            flag(o, true);
        }
        let mut value = |o: Opt, v: Option<String>| {
            if let Some(v) = v {
                table[o as usize].does_occur = true;
                table[o as usize].value = v;
            }
        };
        value(Opt::Sections, self.sections.clone());
        value(Opt::Rules, self.rules.clone());
        value(Opt::Rule, self.rule.clone());
        value(Opt::DebugRules, self.debug_rules.clone());
        value(Opt::Verbose, self.verbose.clone());
        value(Opt::Trace, self.trace.clone());
        value(Opt::TextDelimit, self.text_delimit.clone());
        value(Opt::DepDelimit, self.dep_delimit.clone());
        value(Opt::Maxruns, self.max_runs.map(|n| n.to_string()));
        value(Opt::NumWindows, self.num_windows.map(|n| n.to_string()));
        value(Opt::SoftLimit, self.soft_limit.map(|n| n.to_string()));
        value(Opt::HardLimit, self.hard_limit.map(|n| n.to_string()));
        table
    }
}

fn input_option(f: Format) -> Opt {
    match f {
        Format::Cg => Opt::InCg,
        Format::Niceline => Opt::InNiceline,
        Format::Apertium => Opt::InApertium,
        Format::Fst => Opt::InFst,
        Format::Plain => Opt::InPlain,
        Format::Jsonl => Opt::InJsonl,
        Format::Binary => Opt::InBinary,
    }
}

/// vislcg3 has no `--out-cg`: CG is what it writes when no other is named.
fn output_option(f: Format) -> Option<Opt> {
    match f {
        Format::Cg => None,
        Format::Niceline => Some(Opt::OutNiceline),
        Format::Apertium => Some(Opt::OutApertium),
        Format::Fst => Some(Opt::OutFst),
        Format::Plain => Some(Opt::OutPlain),
        Format::Jsonl => Some(Opt::OutJsonl),
        Format::Binary => Some(Opt::OutBinary),
    }
}

fn stream_kind(f: Format) -> StreamFormatKind {
    match f {
        Format::Cg => StreamFormatKind::Cg,
        Format::Niceline => StreamFormatKind::Niceline,
        Format::Apertium => StreamFormatKind::Apertium,
        Format::Fst => StreamFormatKind::Fst,
        Format::Plain => StreamFormatKind::Plain,
        Format::Jsonl => StreamFormatKind::Jsonl,
        Format::Binary => StreamFormatKind::Binary,
    }
}

// [spec:cg3:req:embed.convert]
/// cg-conv's options, one field per option that changes what it writes, named
/// after its long form. A flag left `false`, or a value left `None`, is that
/// option left off cg-conv's command line.
#[derive(Clone, Debug, Default)]
pub struct ConvertOptions {
    /// `--in-*`; `None` detects the format from the input, as cg-conv does
    /// when none is named.
    pub input: Option<Format>,
    /// `--in-auto`: detect the format even where `input` or `add_tags` names
    /// one.
    pub in_auto: bool,
    /// `--add-tags`: give each word of plain text a minimal reading. Like
    /// cg-conv, it reads plain text unless `input` names CG, Niceline,
    /// Apertium or FST.
    pub add_tags: bool,
    /// `--out-*`; `None` writes CG.
    pub output: Option<Format>,
    /// `--prefix`: the mapping prefix, `@` when unset.
    pub prefix: Option<char>,
    /// `--wfactor`: what FST weights are multiplied by, 1.0 when unset.
    pub wfactor: Option<f64>,
    /// `--wtag`: the tag FST weights are written as, `W` when unset.
    pub wtag: Option<String>,
    /// `--sub-delim`: the characters that separate FST sub-readings.
    pub sub_delim: Option<String>,
    /// `--ltr`: sub-readings run left to right.
    pub ltr: bool,
    pub ordered: bool,
    pub parse_dep: bool,
    /// `--dep-delimit`; cg-conv takes it without a value as 10.
    pub dep_delimit: Option<u32>,
    pub unicode_tags: bool,
    pub deleted: bool,
    pub no_break: bool,
}

// [spec:cg3:req:embed.convert]
/// What cg-conv writes for `input` under `options`.
pub fn convert(input: &[u8], options: &ConvertOptions) -> Result<Vec<u8>, Cg3Error> {
    let mut output = Vec::new();
    convert_into(input, options, &mut output)?;
    Ok(output)
}

// [spec:cg3:req:embed.convert]
/// [`convert`], writing the output as it goes: what cg-conv calls, so a
/// conversion that fails part-way has written what it had.
pub fn convert_into<W: Write>(
    input: &[u8],
    options: &ConvertOptions,
    output: &mut W,
) -> Result<(), Cg3Error> {
    let base = GrammarApplicator::new(Grammar::default());
    let mut applicator = FormatConverter::with_conv_grammar(base, |grammar| {
        grammar.ordered |= options.ordered;
        grammar.sub_readings_ltr |= options.ltr;
        if let Some(prefix) = options.prefix {
            grammar.mapping_prefix = prefix;
        }
    })?;
    let mut instream = std::io::Cursor::new(input);
    crate::uextras::strip_bom(&mut instream);

    if options.add_tags {
        applicator.set_plaintext_add_tags(true);
    }
    // cg-conv's chain of `--in-*` checks reaches `--in-plain`, which
    // `--add-tags` implies, before `--in-jsonl` and `--in-binary`.
    let named = match options.input {
        None | Some(Format::Plain | Format::Jsonl | Format::Binary) if options.add_tags => {
            Some(Format::Plain)
        }
        named => named,
    };
    match named {
        Some(format) if !options.in_auto => {
            applicator.base_mut().cfg.fmt_input = stream_kind(format);
        }
        // The C++ replays the sniffed prefix through a wrapping reader; the
        // input is all in memory here, so a seek back replays it.
        _ => {
            let at = instream.position();
            drop(applicator.detect_format(&mut instream));
            instream.set_position(at);
        }
    }

    if let Some(sub_delim) = &options.sub_delim {
        applicator.set_fst_sub_delims(format!("{sub_delim}+"));
    }
    if let Some(wtag) = &options.wtag {
        applicator.set_fst_wtag(wtag.clone());
    }
    if let Some(wfactor) = options.wfactor {
        applicator.set_fst_wfactor(wfactor);
    }

    let cfg = &mut applicator.base_mut().cfg;
    cfg.fmt_output = options.output.map_or(StreamFormatKind::Cg, stream_kind);
    cfg.unicode_tags |= options.unicode_tags || cfg.fmt_output == StreamFormatKind::Apertium;
    cfg.pipe_deleted |= options.deleted;
    if options.no_break {
        cfg.add_spacing = false;
    }
    cfg.parse_dep |= options.parse_dep || options.dep_delimit.is_some();
    if let Some(dep_delimit) = options.dep_delimit {
        cfg.dep_delimit = dep_delimit;
    }
    cfg.is_conv = true;
    cfg.trace = true;
    cfg.verbosity_level = 0;
    if options.parse_dep {
        applicator.base_mut().doc.deps.has_dep = true;
    }

    applicator.run_grammar_on_text(&mut instream, output)
}

// [spec:cg3:req:embed.mwesplit]
/// What cg-mwesplit writes for `input`: each cohort whose wordform tags give
/// its words split into one cohort per word.
pub fn mwesplit(input: &[u8]) -> Result<Vec<u8>, Cg3Error> {
    let mut output = Vec::new();
    mwesplit_into(input, &mut output)?;
    Ok(output)
}

// [spec:cg3:req:embed.mwesplit]
/// [`mwesplit`], writing the output as it goes: what cg-mwesplit calls, so a
/// split that fails part-way has written what it had.
pub fn mwesplit_into<W: Write>(input: &[u8], output: &mut W) -> Result<(), Cg3Error> {
    let base = GrammarApplicator::new(Grammar::default());
    let mut applicator = crate::mwesplit_applicator::MweSplitApplicator::new(base)?;
    applicator.base.cfg.verbosity_level = 0;
    applicator.run_grammar_on_text(&mut std::io::Cursor::new(input), output)
}

/// A stream format cg-proc reads and writes, as its `--stream-format` numbers
/// them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProcFormat {
    Cg = 0,
    /// Also what cg-proc takes any number it does not know as.
    #[default]
    Apertium = 1,
    Matxin = 2,
    Binary = 3,
}

// [spec:cg3:req:embed.proc]
/// cg-proc's options, one field per option that changes what it writes, named
/// after its long form. A flag left `false`, or a value left `None`, is that
/// option left off cg-proc's command line.
#[derive(Clone, Debug, Default)]
pub struct ProcOptions {
    pub stream_format: ProcFormat,
    /// `--sections`: run only the first this many sections.
    pub sections: Option<u32>,
    /// `--rule`: run only the rules of this name.
    pub rule: Option<String>,
    pub trace: bool,
    /// `--wordform-case`: give each baseform the case of its wordform.
    pub wordform_case: bool,
    /// `--no-word-forms`: print no cohort's wordform.
    pub no_word_forms: bool,
    /// `--generation`: no `^`/`$` around lexical units, and readings as
    /// surface forms.
    pub generation: bool,
    /// `--first`: print only the first of the readings left.
    pub first: bool,
}

/// The applicator cg-proc runs for a stream format.
enum ProcApplicator {
    Base(GrammarApplicator),
    Apertium(crate::apertium_applicator::ApertiumApplicator),
    Matxin(crate::matxin_applicator::MatxinApplicator),
    /// The binary applicator borrows its base for the run, so the base waits
    /// here and the applicator is built when the run starts.
    Binary(GrammarApplicator),
}

impl ProcApplicator {
    fn new(grammar: Grammar, options: &ProcOptions) -> ProcApplicator {
        let base = GrammarApplicator::new(grammar);
        match options.stream_format {
            ProcFormat::Cg => ProcApplicator::Base(base),
            ProcFormat::Binary => ProcApplicator::Binary(base),
            ProcFormat::Matxin => {
                let mut m = crate::matxin_applicator::MatxinApplicator::new(base);
                m.set_null_flush(true);
                m.wordform_case = options.wordform_case;
                m.print_word_forms = !options.no_word_forms;
                m.print_only_first = options.first;
                ProcApplicator::Matxin(m)
            }
            ProcFormat::Apertium => {
                let mut a = crate::apertium_applicator::ApertiumApplicator::new(base);
                a.wordform_case = options.wordform_case;
                a.print_word_forms = !options.no_word_forms;
                a.print_only_first = options.first;
                a.delimit_lexical_units = !options.generation;
                a.surface_readings = options.generation;
                ProcApplicator::Apertium(a)
            }
        }
    }

    fn base(&mut self) -> &mut GrammarApplicator {
        match self {
            ProcApplicator::Base(b) | ProcApplicator::Binary(b) => b,
            ProcApplicator::Apertium(a) => &mut a.base,
            ProcApplicator::Matxin(m) => &mut m.base,
        }
    }
}

// [spec:cg3:req:embed.proc]
/// A cg-proc run set up over a grammar and its options, waiting for its input.
pub struct PreparedProc {
    applicator: ProcApplicator,
}

impl PreparedProc {
    // [spec:cg3:req:embed.proc]
    /// Runs on one input, reading it and writing the output as it goes, so a
    /// client that flushes on `\0` gets each answer while its stream is open.
    pub fn run<R: Read + Seek, W: Write>(
        self,
        input: &mut R,
        output: &mut W,
    ) -> Result<(), Cg3Error> {
        match self.applicator {
            ProcApplicator::Apertium(mut a) => a.run_grammar_on_text(input, output),
            ProcApplicator::Matxin(mut m) => m.run_grammar_on_text(input, output),
            ProcApplicator::Base(mut b) => b.run_grammar_on_text(input, output),
            ProcApplicator::Binary(mut b) => {
                let mut fmt = crate::binary_applicator::BinaryFormat::default();
                crate::binary_applicator::BinaryApplicator::new(&mut b)
                    .run_grammar_on_text(&mut fmt, input, output)
            }
        }
    }
}

/// What a run is given beside its options.
#[derive(Default)]
pub struct RunContext {
    /// What runtime errors call the input; `None` is a stream with no file
    /// behind it, as vislcg3's standard input is.
    pub input_name: Option<String>,
    /// A profiler the run records into; [`RunReport::profiler`] hands it back.
    pub profiler: Option<Profiler>,
}

/// What a finished run gives back beside its output.
pub struct RunReport {
    /// Whether the input stream carried relations, which `--grammar-bin`
    /// folds into the grammar it writes.
    pub stream_relations: bool,
    pub profiler: Option<Profiler>,
}

// [spec:cg3:req:embed.runs-independent]
/// A run set up over a grammar and its options, waiting for its input. It
/// runs once: a fresh applicator over the shared core, so nothing one run
/// learns reaches the next.
pub struct PreparedRun {
    applicator: FormatConverter,
}

impl CompiledGrammar {
    // [spec:cg3:req:embed.load-options]
    // [spec:cg3:req:embed.external-refused]
    /// Loads a `.cg3b` under `options` and finishes it.
    pub fn from_cg3b(bytes: &[u8], options: &LoadOptions) -> Result<CompiledGrammar, Cg3Error> {
        let [nrules, nrules_inv] = options.rule_filters()?;
        let mut parser = BinaryGrammar::new(GrammarNumbered::default());
        parser.set_compatible(options.vislcg_compat);
        parser.nrules = nrules;
        parser.nrules_inv = nrules_inv;
        parser.parse_grammar_buffer(bytes)?;
        merge_load_options(&mut parser.grammar, &mut options.prefix_table(), None)?;
        CompiledGrammar::admitted(parser.grammar.finish()?, options)
    }

    // [spec:cg3:req:embed.load-text]
    // [spec:cg3:req:embed.include-resolver]
    /// Parses a textual grammar and finishes it, as cg-comp does before it
    /// writes the `.cg3b`. `name` is what diagnostics call the source, and
    /// every `INCLUDE` reads its file through `includes`: [`FileResolver`]
    /// finds it as vislcg3 does, beside the file `name` names. A failed parse
    /// is a [`GrammarError::Parse`](crate::error::GrammarError::Parse) carrying
    /// every error and the sources they point into.
    ///
    /// The grammar keeps the text of every source it parsed, so an error that
    /// quotes it at run time reads no file.
    // [spec:cg3:req:embed.load-options]
    // [spec:cg3:req:embed.external-refused]
    pub fn from_text(
        source: &[u8],
        name: &str,
        includes: impl IncludeResolver + 'static,
        options: &LoadOptions,
    ) -> Result<CompiledGrammar, Cg3Error> {
        let [nrules, nrules_inv] = options.rule_filters()?;
        let mut parser = TextualParser::new(GrammarDraft::default(), false);
        parser.set_compatible(options.vislcg_compat);
        parser.nrules = nrules;
        parser.nrules_inv = nrules_inv;
        parser.include_resolver = Box::new(includes);
        parser.parse_grammar_named(source, name)?;
        parser.grammar.sources = parser.sources();
        merge_load_options(&mut parser.grammar, &mut options.prefix_table(), None)?;
        CompiledGrammar::admitted(parser.grammar.finish()?, options)
    }

    // [spec:cg3:req:embed.external-refused]
    /// The grammar a load under `options` gives: refused when it keeps an
    /// `EXTERNAL` rule that `options` does not allow.
    fn admitted(core: GrammarCore, options: &LoadOptions) -> Result<CompiledGrammar, Cg3Error> {
        if !options.allow_external {
            refuse_external(&core)?;
        }
        Ok(CompiledGrammar {
            core: Arc::new(core),
            allow_external: options.allow_external,
        })
    }

    // [spec:cg3:req:embed.external-run]
    /// This grammar, with its runs allowed to start the programs its
    /// `EXTERNAL` rules name. For a tool that loads and finishes a grammar
    /// itself, as vislcg3 does, and runs it as vislcg3 would.
    pub fn allowing_external(self) -> CompiledGrammar {
        CompiledGrammar {
            allow_external: true,
            ..self
        }
    }

    // [spec:cg3:req:embed.write-binary]
    /// The `.cg3b` holding this grammar, as cg-comp writes it for a grammar
    /// loaded from text and vislcg3 `--grammar-bin` for one loaded from a
    /// `.cg3b`. The grammar is left as it was.
    pub fn to_cg3b(&self) -> Result<Vec<u8>, Cg3Error> {
        let mut cg3b = Vec::new();
        crate::binary_grammar::write_binary_grammar(&self.core, &mut cg3b)?;
        Ok(cg3b)
    }

    // [spec:cg3:req:embed.write-binary]
    /// The companion file cg-comp writes beside the `.cg3b` [`to_cg3b`]
    /// returns: the grammar's sources and where each rule was written in them.
    /// `None` for a grammar with no sources kept, such as one loaded from a
    /// `.cg3b`.
    ///
    /// [`to_cg3b`]: CompiledGrammar::to_cg3b
    pub fn companion(&self) -> Result<Option<Vec<u8>>, Cg3Error> {
        if self.core.sources.is_empty() {
            return Ok(None);
        }
        Ok(Some(crate::grammar_sources::companion_bytes(
            &self.to_cg3b()?,
            &self.core.sources,
            &crate::grammar_sources::provenance_of(&self.core),
        )))
    }

    // [spec:cg3:req:embed.relabel]
    /// The grammar cg-relabel makes from this one and the relabel rules
    /// `relabels` holds, as a new grammar; both are left as they were.
    /// cg-relabel relabels a `.cg3b`, so a grammar loaded from text is
    /// relabelled as the `.cg3b` [`to_cg3b`](Self::to_cg3b) returns for it.
    pub fn relabel(&self, relabels: &CompiledGrammar) -> Result<CompiledGrammar, Cg3Error> {
        // A grammar read from a `.cg3b` is copied rather than written and read
        // back: a `.cg3b` does not always come back from that byte for byte,
        // and cg-relabel relabels the grammar it read.
        let grammar = if self.core.is_binary {
            GrammarCore::clone(&self.core)
        } else {
            let mut parser = BinaryGrammar::new(GrammarNumbered::default());
            parser.parse_grammar_buffer(&self.to_cg3b()?)?;
            parser.grammar.finish()?
        };
        let relabeller = crate::relabeller::Relabeller::new(grammar, &relabels.core, ())
            .map_err(crate::error::GrammarError::from)?;
        Ok(CompiledGrammar {
            core: Arc::new(relabeller.relabel()?),
            allow_external: self.allow_external,
        })
    }

    // [spec:cg3:req:embed.write-text]
    /// The grammar as text, as vislcg3 `--grammar-out` writes it. The grammar
    /// is left as it was.
    pub fn to_text(&self) -> String {
        let mut text = Vec::new();
        GrammarWriter::new(&self.core).write_grammar(&self.core, &mut text);
        String::from_utf8_lossy(&text).into_owned()
    }

    /// The finished grammar every run shares.
    pub fn core(&self) -> &Arc<GrammarCore> {
        &self.core
    }

    pub fn info(&self) -> GrammarInfo {
        let g = &self.core;
        GrammarInfo {
            sections: g.sections.len(),
            templates: g.templates.len(),
            rules: g.rule_by_number.capacity() as usize,
            sets: g.sets_list.capacity() as usize,
            tags: g.single_tags().size(),
            rules_any: g.rules_any.as_ref().map_or(0, |r| r.size()),
            has_dependency_rules: g.has_dep,
            has_relation_rules: g.has_relations,
        }
    }

    // [spec:cg3:req:embed.run]
    // [spec:cg3:req:embed.grammar-options]
    /// Runs the grammar on one whole input and returns the whole output.
    pub fn run(&self, input: &[u8], options: &RunOptions) -> Result<Vec<u8>, Cg3Error> {
        let mut table = options.to_table();
        crate::options_parser::merge_grammar_options(
            &mut table,
            &self.core.cmdargs,
            &self.core.cmdargs_override,
            None,
        );
        let mut output = Vec::new();
        self.prepare(&table, RunContext::default())?
            .run(input, &mut output)?;
        Ok(output)
    }

    // [spec:cg3:req:embed.proc]
    /// What cg-proc writes for `input` under `options`, with the options the
    /// grammar carries merged as cg-proc merges them.
    pub fn proc(&self, input: &[u8], options: &ProcOptions) -> Result<Vec<u8>, Cg3Error> {
        let mut table = crate::options::options();
        crate::options_parser::merge_grammar_options(
            &mut table,
            &self.core.cmdargs,
            &self.core.cmdargs_override,
            None,
        );
        let mut output = Vec::new();
        self.prepare_proc(options, &table, None)?
            .run(&mut std::io::Cursor::new(input), &mut output)?;
        Ok(output)
    }

    // [spec:cg3:req:embed.proc]
    /// Sets a cg-proc run up as cg-proc does, from `options` and an option
    /// table that has already been merged: [`proc`](Self::proc) is made of
    /// this and [`PreparedProc::run`], and cg-proc calls them with the table it
    /// merged with its environment. `input_name` is what runtime errors call
    /// the input; `None` is a stream with no file behind it.
    pub fn prepare_proc(
        &self,
        options: &ProcOptions,
        table: &OptionsTable,
        input_name: Option<String>,
    ) -> Result<PreparedProc, Cg3Error> {
        let mut applicator =
            ProcApplicator::new(Grammar::from_core(Arc::clone(&self.core)), options);
        let base = applicator.base();
        base.set_grammar()?;
        base.set_options(table)?;
        // [spec:cg3:req:embed.external-run]
        base.cfg.allow_external = self.allow_external;
        // [spec:cg3:req:robustness.allocation-bounded]
        // DIVERGENCE: sections past the grammar's own select nothing, so
        // `--sections` expands only as far as the grammar goes; the C++ pushes
        // every number.
        let last = u32::try_from(base.grammar.sections.len()).unwrap_or(u32::MAX);
        for i in 1..=options.sections.unwrap_or(0).min(last.max(1)) {
            base.cfg.sections.push(i);
        }
        base.cfg.trace = options.trace;
        base.cfg.unicode_tags = true;
        base.cfg.unique_tags = false;
        // [spec:cg3:req:diagnostics.runtime-input-named]
        base.cfg.input_name = input_name.unwrap_or_else(|| STDIN_SOURCE_NAME.to_string());
        if let Some(rule) = options.rule.as_deref().filter(|r| !r.is_empty()) {
            for i in 0..base.grammar.rule_by_number.capacity() {
                if let Some(r) = base.grammar.rule_by_number.try_get(i)
                    && *r.name == *rule
                {
                    let number = r.number;
                    base.cfg.valid_rules.insert_sorted(number);
                }
            }
        }
        Ok(PreparedProc { applicator })
    }

    // [spec:cg3:req:embed.cli-runs-through+1]
    /// Sets a run up from an option table that has already been merged, in the
    /// order vislcg3 does, so a bad option fails here, before any input is read.
    pub fn prepare(
        &self,
        options: &OptionsTable,
        context: RunContext,
    ) -> Result<PreparedRun, Cg3Error> {
        let occ = |o: Opt| options[o as usize].does_occur;
        let mut applicator = FormatConverter::new(GrammarApplicator::new(Grammar::default()))?;
        let base = applicator.base_mut();
        base.cfg.fmt_input = [
            (Opt::InCg, StreamFormatKind::Cg),
            (Opt::InNiceline, StreamFormatKind::Niceline),
            (Opt::InApertium, StreamFormatKind::Apertium),
            (Opt::InFst, StreamFormatKind::Fst),
            (Opt::InPlain, StreamFormatKind::Plain),
            (Opt::InJsonl, StreamFormatKind::Jsonl),
            (Opt::InBinary, StreamFormatKind::Binary),
        ]
        .into_iter()
        .find(|&(o, _)| occ(o))
        .map_or(StreamFormatKind::Cg, |(_, f)| f);
        base.grammar = Grammar::from_core(Arc::clone(&self.core));
        base.set_grammar()?;
        base.set_options(options)?;
        // [spec:cg3:req:embed.external-run]
        base.cfg.allow_external = self.allow_external;
        base.cfg.input_name = context
            .input_name
            .unwrap_or_else(|| STDIN_SOURCE_NAME.to_string());
        base.cfg.fmt_output = [
            (Opt::OutApertium, StreamFormatKind::Apertium),
            (Opt::OutFst, StreamFormatKind::Fst),
            (Opt::OutNiceline, StreamFormatKind::Niceline),
            (Opt::OutPlain, StreamFormatKind::Plain),
            (Opt::OutJsonl, StreamFormatKind::Jsonl),
            (Opt::OutBinary, StreamFormatKind::Binary),
        ]
        .into_iter()
        .find(|&(o, _)| occ(o))
        .map_or(StreamFormatKind::Cg, |(_, f)| f);
        // As vislcg3 does once the options are read.
        if base.cfg.fmt_output == StreamFormatKind::Apertium {
            base.cfg.unicode_tags = true;
        }
        base.diag.profiler = context.profiler;
        Ok(PreparedRun { applicator })
    }
}

impl PreparedRun {
    // [spec:cg3:req:embed.cli-runs-through+1]
    /// Runs on one whole input, writing the output as it goes.
    pub fn run<W: Write>(mut self, input: &[u8], output: &mut W) -> Result<RunReport, Cg3Error> {
        let mut cursor = std::io::Cursor::new(input);
        self.applicator.run_grammar_on_text(&mut cursor, output)?;
        Ok(RunReport {
            stream_relations: self.applicator.base().cfg.stream_relations,
            profiler: self.applicator.base_mut().diag.profiler.take(),
        })
    }
}

// [spec:cg3:req:embed.external-refused]
/// Fails a grammar that keeps an `EXTERNAL` rule, naming the first in rule
/// order. A rule the `--nrules` filters dropped is not there to refuse: the
/// textual parser leaves it out and the binary reader makes it `IGNORE`.
fn refuse_external(grammar: &GrammarCore) -> Result<(), GrammarError> {
    let rules = &grammar.rule_by_number;
    let external = (0..rules.capacity())
        .filter_map(|i| rules.try_get(i))
        .find(|r| matches!(r.r#type, KExternal | KExternalOnce | KExternalAlways));
    let Some(rule) = external else {
        return Ok(());
    };
    let command = grammar
        .tag_at_hash(rule.varname)
        .map(|tag| grammar.tag(tag).tag.to_string())
        .unwrap_or_default();
    let file = rule
        .provenance
        .and_then(|at| grammar.sources.get(at.source as usize))
        .map(|source| source.name.clone());
    Err(GrammarError::ExternalRefused {
        name: Some(rule.name.clone()).filter(|name| !name.is_empty()),
        line: Some(rule.line).filter(|&line| line != 0),
        file,
        command,
    })
}

// [spec:cg3:req:embed.external-run]
/// A grammar made some other way than a load, whose runs start no program
/// until [`CompiledGrammar::allowing_external`] says they may.
impl From<GrammarCore> for CompiledGrammar {
    fn from(core: GrammarCore) -> CompiledGrammar {
        CompiledGrammar::from(Arc::new(core))
    }
}

// [spec:cg3:req:embed.external-run]
/// As `From<GrammarCore>`, over a core shared already.
impl From<Arc<GrammarCore>> for CompiledGrammar {
    fn from(core: Arc<GrammarCore>) -> CompiledGrammar {
        CompiledGrammar {
            core,
            allow_external: false,
        }
    }
}
