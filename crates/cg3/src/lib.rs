//! VISL CG-3 (Constraint Grammar) engine — Rust port.
//!
//! Wave 2 of the nplan port: a literal, bug-for-bug 1:1 translation of the C++
//! sources under `../../../src`. UTF-8 throughout (see [`types`]); idiomatic
//! cleanups are deferred to Wave 4. Every ported item carries its
//! `[spec:cg3:...]` annotation tying it back to the spec rule it implements.
//!
//! Type names are idiomatic Rust CamelCase; each renamed type's doc comment
//! carries the original C++ name so the 1:1 mapping stays greppable.

// [spec:cg3:req:robustness.panic-sites-justified]
// [spec:cg3:req:robustness.no-input-panics+1]
// A panic site that remains is allowed where it stands, with the invariant
// that keeps input from reaching it.
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented
    )
)]

// [spec:cg3:req:crate-split.library]
// [spec:cg3:req:crate-split.no-cli-deps]
// Everything a grammar's load, compile, write and run need, the option
// language a grammar's CMDARGS share with vislcg3 included, and nothing only a
// process has: argv, the environment, standard streams and exit codes are
// cg3-cli's.
/// The library's version. cg3-cli carries the same one and its banners report it.
///
/// The command-line tools are not part of the library's API:
///
/// ```compile_fail
/// use cg3::tools;
/// ```
// [spec:cg3:req:crate-split.library/test]
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

// --- Wave 2 foundation layer (pointer-agnostic: containers + utilities) ---
pub mod arena;
pub mod bloomish;
pub mod diagnostics;
pub mod error;
pub mod flat_map;
pub mod flat_unordered_map;
pub mod flat_unordered_set;
pub mod inlines;
pub mod interval_vector;
pub mod math_parser;
pub mod nesting;
pub mod pool;
pub mod scoped_stack;
pub mod sorted_vector;
pub mod strings;
pub mod types;

// --- Wave 2 core data model (type skeleton; method bodies land next) ---
pub mod cohort;
pub mod cohort_iterator;
pub mod contextual_test;
pub mod grammar;
pub mod reading;
pub mod rule;
pub mod set;
pub mod single_window;
pub mod store;
pub mod tag;
pub mod tag_trie;
pub mod window;

// --- Wave 2 support utilities (io / platform / parser-support / options) ---
pub mod arg_parser;
pub mod ast;
pub mod filesystem;
pub mod igrammar_parser;
pub mod options;
pub mod options_parser;
pub mod process;
pub mod streambuf;
pub mod uextras;

// --- Wave 2 parser + serialization layer ---
pub mod binary_grammar;
pub mod grammar_sources;
pub mod grammar_writer;
pub mod parser_helpers;
pub mod tag_regex;
pub mod textual_parser;

// --- Wave 2 application engine ---
pub mod grammar_applicator;

// --- Loading and running a grammar from a program ---
pub mod embed;
pub use embed::{ConvertOptions, convert, mwesplit};

// --- Wave 2 output/format applicators + profiler + relabeller ---
pub mod apertium_applicator;
pub mod binary_applicator;
pub mod format_converter;
pub mod fst_applicator;
pub mod jsonl_applicator;
pub mod matxin_applicator;
pub mod mwesplit_applicator;
pub mod niceline_applicator;
pub mod plaintext_applicator;
pub mod profiler;
pub mod relabeller;
