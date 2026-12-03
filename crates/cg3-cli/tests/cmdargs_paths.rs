//! A grammar's `CMDARGS` and `CMDARGS-OVERRIDE` cannot name a file for
//! vislcg3 or cg-proc to read or write. Each option that would is left out with
//! a warning naming it and where the statement giving it is written, and every
//! other option a grammar gives still applies.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const VISLCG3: &str = env!("CARGO_BIN_EXE_vislcg3");
const CG_PROC: &str = env!("CARGO_BIN_EXE_cg-proc");
const CG_COMP: &str = env!("CARGO_BIN_EXE_cg-comp");

const INPUT: &str = "\"<w>\"\n\t\"w\" n\n\t\"w\" v\n";
const SELECTED: &str = "\"<w>\"\n\t\"w\" n\n";

/// An empty directory of the test's own.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cg3-cmdargs-paths-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Writes `grammar.cg3` into `dir`. The warnings the tests expect name its
/// lines, so `CMDARGS` stays on line 2 and `CMDARGS-OVERRIDE` on line 3.
fn write_grammar(dir: &Path, cmdargs: &str, cmdargs_override: &str, rules: &str) {
    let text = format!(
        "DELIMITERS = \"<.>\" ;\nCMDARGS += {cmdargs} ;\nCMDARGS-OVERRIDE += {cmdargs_override} ;\n{rules}"
    );
    std::fs::write(dir.join("grammar.cg3"), text).unwrap();
}

/// `name` in `dir`, quoted so that a path with a space in it stays one option
/// value.
fn quoted(dir: &Path, name: &str) -> String {
    format!("\"{}\"", dir.join(name).display())
}

fn run(exe: &str, dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut child = Command::new(exe)
        .current_dir(dir)
        .args(args)
        .env_remove("CG3_DEFAULT")
        .env_remove("CG3_OVERRIDE")
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("spawn {exe}: {e}"));
    child
        .stdin
        .take()
        .unwrap()
        .write_all(INPUT.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{exe} {args:?} exited with {}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

/// Asserts that `out` warned that `option`, given by `statement`, was ignored,
/// naming where the statement is.
fn assert_warned(out: &Output, option: &str, statement: &str, place: &str) {
    let warning = format!(
        "Warning: Ignoring --{option} from {statement} {place}: only the command line can name a file to read or write."
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains(&warning), "no `{warning}` in:\n{stderr}");
}

fn assert_absent(dir: &Path, names: &[&str]) {
    for name in names {
        assert!(!dir.join(name).exists(), "{name} was written");
    }
}

// [spec:cg3:req:main.cmdargs-no-paths/test]
#[test]
fn file_options_from_cmdargs_write_nothing_and_warn() {
    let dir = scratch("ignored");
    write_grammar(
        &dir,
        &format!(
            "--grammar-out {} --grammar-bin {}",
            quoted(&dir, "cmdargs.cg3"),
            quoted(&dir, "cmdargs.cg3b")
        ),
        &format!(
            "--grammar-out {} -O {}",
            quoted(&dir, "override.cg3"),
            quoted(&dir, "override.txt")
        ),
        "SELECT (n) ;\n",
    );

    let out = run(VISLCG3, &dir, &["-g", "grammar.cg3"], &[]);
    assert_eq!(stdout(&out), SELECTED);
    assert_absent(
        &dir,
        &[
            "cmdargs.cg3",
            "cmdargs.cg3b",
            "override.cg3",
            "override.txt",
        ],
    );
    let line_2 = "on line 2 of grammar.cg3";
    let line_3 = "on line 3 of grammar.cg3";
    assert_warned(&out, "grammar-out", "CMDARGS", line_2);
    assert_warned(&out, "grammar-bin", "CMDARGS", line_2);
    assert_warned(&out, "grammar-out", "CMDARGS-OVERRIDE", line_3);
    assert_warned(&out, "stdout", "CMDARGS-OVERRIDE", line_3);
}

// [spec:cg3:req:main.cmdargs-no-paths/test]
#[test]
fn command_line_and_environment_still_name_files() {
    let dir = scratch("command-line");
    write_grammar(
        &dir,
        &format!("--grammar-bin {}", quoted(&dir, "cmdargs.cg3b")),
        &format!(
            "--grammar-out {} -O {}",
            quoted(&dir, "override.cg3"),
            quoted(&dir, "override.txt")
        ),
        "SELECT (n) ;\n",
    );

    let args = [
        "-g",
        "grammar.cg3",
        "--grammar-out",
        "cli.cg3",
        "--grammar-bin",
        "cli.cg3b",
        "-O",
        "cli.txt",
    ];
    run(VISLCG3, &dir, &args, &[]);
    assert_absent(&dir, &["cmdargs.cg3b", "override.cg3", "override.txt"]);
    let text = std::fs::read_to_string(dir.join("cli.cg3")).expect("--grammar-out wrote");
    assert!(text.contains("SELECT"), "{text}");
    let binary = std::fs::read(dir.join("cli.cg3b")).expect("--grammar-bin wrote");
    assert!(binary.starts_with(b"CG3B"));
    assert_eq!(
        std::fs::read_to_string(dir.join("cli.txt")).unwrap(),
        SELECTED
    );

    run(
        VISLCG3,
        &dir,
        &["-g", "grammar.cg3"],
        &[
            ("CG3_DEFAULT", "--grammar-out default.cg3"),
            ("CG3_OVERRIDE", "-O forced.txt"),
        ],
    );
    assert!(
        dir.join("default.cg3").is_file(),
        "CG3_DEFAULT names a file"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("forced.txt")).unwrap(),
        SELECTED,
        "CG3_OVERRIDE names a file"
    );
    assert_absent(&dir, &["cmdargs.cg3b", "override.cg3", "override.txt"]);
}

// [spec:cg3:req:main.cmdargs-no-paths/test]
// `--trace` from CMDARGS and `--no-mappings` from CMDARGS-OVERRIDE apply in
// the same statements as the file options left out of them.
#[test]
fn run_options_from_cmdargs_still_apply() {
    let dir = scratch("run-options");
    std::fs::write(dir.join("other.txt"), "\"<other>\"\n\t\"other\" n\n").unwrap();
    write_grammar(
        &dir,
        &format!("--grammar-bin {} --trace", quoted(&dir, "cmdargs.cg3b")),
        &format!("--stdin {} --no-mappings", quoted(&dir, "other.txt")),
        "SELECT (n) ;\nMAP (@x) (n) ;\n",
    );

    let out = run(VISLCG3, &dir, &["-g", "grammar.cg3"], &[]);
    let text = stdout(&out);
    assert!(
        text.contains("\"w\" n SELECT:4"),
        "--trace applies:\n{text}"
    );
    assert!(!text.contains("@x"), "--no-mappings applies:\n{text}");
    assert!(!text.contains("other"), "--stdin is ignored:\n{text}");
    assert_absent(&dir, &["cmdargs.cg3b"]);
    assert_warned(&out, "grammar-bin", "CMDARGS", "on line 2 of grammar.cg3");
    assert_warned(
        &out,
        "stdin",
        "CMDARGS-OVERRIDE",
        "on line 3 of grammar.cg3",
    );
}

// [spec:cg3:req:main.cmdargs-no-paths/test]
// A `--profile` the grammar gives would make `--grammar-only` refuse to run, as
// profiling needs input; ignored, it changes nothing.
#[test]
fn profile_from_cmdargs_is_ignored() {
    let dir = scratch("profile");
    write_grammar(
        &dir,
        &format!("--profile {}", quoted(&dir, "cmdargs.db")),
        &format!("--profile {}", quoted(&dir, "override.db")),
        "SELECT (n) ;\n",
    );

    let out = run(VISLCG3, &dir, &["-g", "grammar.cg3", "--grammar-only"], &[]);
    assert_absent(&dir, &["cmdargs.db", "override.db"]);
    assert_warned(&out, "profile", "CMDARGS", "on line 2 of grammar.cg3");
    assert_warned(
        &out,
        "profile",
        "CMDARGS-OVERRIDE",
        "on line 3 of grammar.cg3",
    );

    let out = run(VISLCG3, &dir, &["-g", "grammar.cg3"], &[]);
    assert_eq!(stdout(&out), SELECTED);
    assert_absent(&dir, &["cmdargs.db", "override.db"]);
}

// [spec:cg3:req:main.cmdargs-no-paths/test]
// CMDARGS-OVERRIDE would move the database the command line asked for.
#[cfg(feature = "profiler")]
#[test]
fn cmdargs_override_cannot_move_the_profile() {
    let dir = scratch("profile-moved");
    write_grammar(
        &dir,
        "--trace",
        &format!("--profile {}", quoted(&dir, "moved.db")),
        "SELECT (n) ;\n",
    );

    run(
        VISLCG3,
        &dir,
        &["-g", "grammar.cg3", "--profile", "asked.db"],
        &[],
    );
    let db = std::fs::read(dir.join("asked.db")).expect("--profile wrote its database");
    assert!(db.starts_with(b"SQLite format 3\0"));
    assert_absent(&dir, &["moved.db"]);
}

// [spec:cg3:req:main.cmdargs-no-paths/test]
// A `.cg3b` keeps the grammar's CMDARGS but no line, so the warning names the
// file instead, and an included source is named as the include reached it.
#[test]
fn warnings_name_the_cg3b_or_the_included_source() {
    let dir = scratch("cg3b");
    write_grammar(
        &dir,
        &format!("--grammar-out {}", quoted(&dir, "cmdargs.cg3")),
        &format!("--stderr {}", quoted(&dir, "errors.txt")),
        "SELECT (n) ;\n",
    );
    let status = Command::new(CG_COMP)
        .current_dir(&dir)
        .args(["grammar.cg3", "grammar.cg3b"])
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());

    let out = run(VISLCG3, &dir, &["-g", "grammar.cg3b"], &[]);
    assert_eq!(stdout(&out), SELECTED);
    let place = "in grammar.cg3b, which records no line";
    assert_warned(&out, "grammar-out", "CMDARGS", place);
    assert_warned(&out, "stderr", "CMDARGS-OVERRIDE", place);
    assert_absent(&dir, &["cmdargs.cg3", "errors.txt"]);

    std::fs::write(dir.join("main.cg3"), "INCLUDE grammar.cg3 ;\n").unwrap();
    let out = run(VISLCG3, &dir, &["-g", "main.cg3"], &[]);
    assert_eq!(stdout(&out), SELECTED);
    assert_warned(&out, "grammar-out", "CMDARGS", "on line 2 of ./grammar.cg3");
}

// [spec:cg3:req:main.cmdargs-no-paths/test]
#[test]
fn cg_proc_warns_of_file_options_from_cmdargs() {
    let dir = scratch("cg-proc");
    write_grammar(
        &dir,
        &format!("--grammar-out {}", quoted(&dir, "cmdargs.cg3")),
        &format!("-g {}", quoted(&dir, "other.cg3")),
        "SELECT (n) ;\n",
    );

    let out = run(CG_PROC, &dir, &["-f", "0", "grammar.cg3"], &[]);
    assert_eq!(stdout(&out), SELECTED);
    assert_absent(&dir, &["cmdargs.cg3"]);
    assert_warned(&out, "grammar-out", "CMDARGS", "on line 2 of grammar.cg3");
    assert_warned(
        &out,
        "grammar",
        "CMDARGS-OVERRIDE",
        "on line 3 of grammar.cg3",
    );
}
