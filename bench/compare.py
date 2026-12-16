#!/usr/bin/env python3
"""Apply grammars through vislcg3 and cg3-rs and compare what each costs.

    bench/compare.py --vislcg3 ../cg3-upstream/build/src/vislcg3 \\
        --input corpus.txt --cohorts 3000 --strip-trace GRAMMAR.cg3 ...

Each grammar is compiled once, by the cg-comp beside --vislcg3, and both
binaries apply that same .cg3b, so the comparison is of applying alone. A
.cg3b argument is used as it is. Each pair of runs is interleaved, and with
--runs N the best of N is kept.

On macOS the runs are measured through /usr/bin/time -l, which reports
instructions retired. That count barely moves with machine load, where wall
time does, so it is the column to compare. Elsewhere only wall time, CPU time
and peak memory are reported.

The exit status is 1 when any grammar's outputs differ: a speed-up that
changes the output is a bug, not a result.
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent

# vislcg3 --trace appends RULE:line or RULE:line:name to each reading it
# touches; ADDCOHORT-ADD and the like are hyphenated.
TRACE_TAG = re.compile(r"^[A-Z]+(?:-[A-Z]+)*:\d+(?::\S+)?$")
DEP_TAG = re.compile(r"^#\d+->\d+$")


@dataclass
class Run:
    wall: float
    user: float
    max_rss: int
    instructions: int | None
    output: bytes

    def better(self, other: Run | None) -> Run:
        if other is None:
            return self
        if self.instructions is not None and other.instructions is not None:
            return self if self.instructions < other.instructions else other
        return self if self.user < other.user else other


def prepare_input(src: Path, cohorts: int | None, strip: bool, mapping_prefixes: str) -> bytes:
    """The first `cohorts` cohorts of `src`, with a previous run's traces undone
    when `strip`: removed readings restored, and trace, dependency and mapping
    tags dropped. A traced corpus is otherwise an input the grammar has already
    disambiguated, which leaves the rules little to do."""
    out: list[str] = []
    seen = 0
    with src.open(encoding="utf-8") as f:
        for line in f:
            line = line.rstrip("\n")
            if line.startswith('"<'):
                seen += 1
                if cohorts is not None and seen > cohorts:
                    break
                out.append(line)
                continue
            if not strip:
                out.append(line)
                continue
            if line.startswith(";\t"):
                line = line[1:]
            if line.startswith("\t"):
                depth = len(line) - len(line.lstrip("\t"))
                tags = [
                    t
                    for t in line.strip().split(" ")
                    if t
                    and not TRACE_TAG.match(t)
                    and not DEP_TAG.match(t)
                    and t[0] not in mapping_prefixes
                ]
                out.append("\t" * depth + " ".join(tags))
            else:
                out.append(line)
    return ("\n".join(out) + "\n").encode("utf-8")


def compile_grammar(cg_comp: Path, grammar: Path, dest: Path) -> Path:
    if grammar.suffix == ".cg3b":
        return grammar
    out = dest / (grammar.stem + ".cg3b")
    # From the grammar's own directory, so its INCLUDEs resolve.
    proc = subprocess.run(
        [str(cg_comp), grammar.name, str(out)], cwd=grammar.parent, capture_output=True
    )
    if proc.returncode != 0:
        raise SystemExit(f"{cg_comp} failed on {grammar}:\n{proc.stderr.decode(errors='replace')}")
    return out


def measure(binary: Path, cg3b: Path, input_path: Path) -> Run:
    argv = [str(binary), "-g", str(cg3b), "-I", str(input_path)]
    if sys.platform == "darwin":
        proc = subprocess.run(["/usr/bin/time", "-l", *argv], capture_output=True)
        if proc.returncode != 0:
            raise SystemExit(f"{binary} failed on {cg3b}:\n{proc.stderr.decode(errors='replace')}")
        report = proc.stderr.decode(errors="replace")

        def field(pattern: str) -> float:
            m = re.search(pattern, report, re.MULTILINE)
            if not m:
                raise SystemExit(f"/usr/bin/time -l printed no {pattern!r}:\n{report}")
            return float(m.group(1))

        return Run(
            wall=field(r"^\s*([\d.]+) real"),
            user=field(r"([\d.]+) user"),
            max_rss=int(field(r"^\s*(\d+)\s+maximum resident set size")),
            instructions=int(field(r"^\s*(\d+)\s+instructions retired")),
            output=proc.stdout,
        )

    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        start = time.perf_counter()
        child = subprocess.Popen(argv, stdout=out, stderr=err)
        _, status, usage = os.wait4(child.pid, 0)
        wall = time.perf_counter() - start
        child.returncode = os.waitstatus_to_exitcode(status)
        if child.returncode != 0:
            err.seek(0)
            raise SystemExit(f"{binary} failed on {cg3b}:\n{err.read().decode(errors='replace')}")
        out.seek(0)
        return Run(
            wall=wall,
            user=usage.ru_utime,
            # Linux reports ru_maxrss in KiB.
            max_rss=usage.ru_maxrss * 1024,
            instructions=None,
            output=out.read(),
        )


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("grammars", nargs="+", type=Path, help=".cg3 sources or .cg3b binaries")
    p.add_argument("--vislcg3", type=Path, required=True, help="the C++ vislcg3")
    p.add_argument("--cg-comp", type=Path, help="the C++ cg-comp (default: beside --vislcg3)")
    p.add_argument(
        "--port",
        type=Path,
        default=REPO / "target" / "release" / "vislcg3",
        help="cg3-rs's vislcg3 (default: target/release/vislcg3)",
    )
    p.add_argument("--input", type=Path, required=True, help="a CG stream to apply")
    p.add_argument("--cohorts", type=int, help="apply only the first N cohorts")
    p.add_argument("--strip-trace", action="store_true", help="undo a --trace run's output first")
    p.add_argument(
        "--mapping-prefixes",
        default="@§",
        help="with --strip-trace, drop tags starting with these (default: @§)",
    )
    p.add_argument("--runs", type=int, default=1, help="keep the best of N runs of each")
    args = p.parse_args()

    vislcg3 = args.vislcg3.resolve()
    cg_comp = (args.cg_comp or vislcg3.with_name("cg-comp")).resolve()
    port_bin = args.port.resolve()
    for tool in (vislcg3, cg_comp, port_bin):
        if not os.access(tool, os.X_OK):
            raise SystemExit(f"not an executable: {tool}")

    differs = False
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        input_path = work / "input.txt"
        input_path.write_bytes(
            prepare_input(args.input, args.cohorts, args.strip_trace, args.mapping_prefixes)
        )
        count = sum(1 for line in input_path.read_bytes().splitlines() if line.startswith(b'"<'))
        print(f"input: {count} cohorts from {args.input}")
        print(f"{'grammar':<24} {'':>5} {'insns':>9} {'wall':>8} {'user':>8} {'rss':>8}  output")
        for grammar in args.grammars:
            cg3b = compile_grammar(cg_comp, grammar.resolve(), work)
            cpp = port = None
            for _ in range(args.runs):
                cpp = measure(vislcg3, cg3b, input_path).better(cpp)
                port = measure(port_bin, cg3b, input_path).better(port)
            assert cpp is not None and port is not None
            same = cpp.output == port.output
            differs |= not same
            for label, run in (("C++", cpp), ("port", port)):
                insns = f"{run.instructions / 1e9:8.2f}G" if run.instructions else f"{'-':>9}"
                print(
                    f"{grammar.stem:<24} {label:>5} {insns} {run.wall:7.2f}s {run.user:7.2f}s "
                    f"{run.max_rss / 1048576:6.1f}MB  "
                    + ("" if label == "C++" else ("identical" if same else "DIFFERS"))
                )
            if cpp.instructions and port.instructions:
                print(f"{'':<24} {'ratio':>5} {port.instructions / cpp.instructions:8.2f}x")
    return 1 if differs else 0


if __name__ == "__main__":
    sys.exit(main())
