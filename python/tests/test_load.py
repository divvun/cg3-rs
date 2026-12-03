"""Loading a grammar: from `.cg3b` bytes, from a textual source, or from a file."""

from __future__ import annotations

from collections.abc import Callable
from pathlib import Path

import pytest

import cg3
from conftest import Tools, corpus, read, same_lines


def runs_as_expected(grammar: cg3.Grammar, name: str) -> bool:
    output = grammar.apply(read(corpus(name) / "input.txt")).output
    return same_lines(read(corpus(name) / "expected.txt"), output)


# [spec:cg3:req:python.grammar-load/test]
def test_read_grammar_loads_cg3b_bytes(tools: Tools, tmp_path: Path) -> None:
    data = tools.compile(corpus("T_Barrier") / "grammar.cg3", tmp_path / "g.cg3b")
    assert runs_as_expected(cg3.read_grammar(data), "T_Barrier")
    assert runs_as_expected(cg3.read_grammar(bytearray(data)), "T_Barrier")


# [spec:cg3:req:python.grammar-load/test]
def test_read_grammar_takes_bytes_not_text() -> None:
    with pytest.raises(TypeError):
        cg3.read_grammar("CG3B")  # type: ignore[arg-type]


# [spec:cg3:req:python.grammar-load/test]
def test_parse_grammar_names_the_source() -> None:
    grammar = cg3.parse_grammar('DELIMITERS = "<.>" ; SELECT (n) ;')
    result = grammar.apply('"<word>"\n\t"word" n\n\t"word" v\n')
    assert result.output == '"<word>"\n\t"word" n\n'
    with pytest.raises(cg3.GrammarError, match="mine.cg3"):
        cg3.parse_grammar("SELECT NoSuchSet ;", "mine.cg3")


# [spec:cg3:req:python.grammar-load/test]
# [spec:cg3:req:python.includes/test]
def test_parse_grammar_includes_beside_its_name() -> None:
    path = corpus("T_Include") / "grammar.cg3"
    assert runs_as_expected(cg3.parse_grammar(read(path), str(path)), "T_Include")
    with pytest.raises(cg3.GrammarError, match="sets.cg3"):
        cg3.parse_grammar(read(path), str(corpus("T_Active") / "grammar.cg3"))


# [spec:cg3:req:python.grammar-load/test]
def test_load_grammar_sniffs_the_cg3b_magic(tools: Tools, tmp_path: Path) -> None:
    textual = corpus("T_Include") / "grammar.cg3"
    assert runs_as_expected(cg3.load_grammar(textual), "T_Include")
    assert runs_as_expected(cg3.load_grammar(str(textual)), "T_Include")
    compiled = tmp_path / "compiled.grammar"
    tools.compile(textual, compiled)
    assert runs_as_expected(cg3.load_grammar(compiled), "T_Include")


# [spec:cg3:req:python.grammar-load/test]
def test_info_reports_the_grammars_summary() -> None:
    info = cg3.load_grammar(corpus("T_Include") / "grammar.cg3").info()
    assert isinstance(info, cg3.GrammarInfo)
    assert (info.sections, info.rules, info.templates) == (1, 3, 0)
    assert info.rules_any == 0
    assert info.has_dependency_rules is False
    assert info.has_relation_rules is False
    assert info == cg3.load_grammar(corpus("T_Include") / "grammar.cg3").info()
    assert repr(info).startswith("GrammarInfo(sections=1, templates=0, rules=3,")
    dep = cg3.load_grammar(corpus("T_Dependency_Loops") / "grammar.cg3").info()
    assert dep.has_dependency_rules is True


# [spec:cg3:req:python.grammar-load/test]
def test_a_grammar_comes_only_from_a_loader() -> None:
    with pytest.raises(TypeError):
        cg3.Grammar()


# [spec:cg3:req:python.load-options/test]
def test_load_options_reach_every_loader(tools: Tools, tmp_path: Path) -> None:
    textual = corpus("T_NRules") / "grammar.cg3"
    compiled = tmp_path / "nrules.cg3b"
    data = tools.compile(textual, compiled)
    options = cg3.LoadOptions(nrules="pick", nrules_v="X")
    for grammar in (
        cg3.read_grammar(data, options=options),
        cg3.parse_grammar(read(textual), str(textual), options=options),
        cg3.load_grammar(textual, options=options),
        cg3.load_grammar(compiled, options=options),
    ):
        assert runs_as_expected(grammar, "T_NRules")
    assert not runs_as_expected(cg3.load_grammar(textual), "T_NRules")


# [spec:cg3:req:python.external/test]
def test_an_external_rule_loads_only_when_allowed(tools: Tools, tmp_path: Path) -> None:
    source = 'DELIMITERS = "<.>" ;\nSECTION\nEXTERNAL ONCE ./runs-anything (*) ;\n'
    textual = tmp_path / "external.cg3"
    textual.write_text(source, encoding="utf-8")
    compiled = tmp_path / "external.cg3b"
    data = tools.compile(textual, compiled)
    loads: list[Callable[[], cg3.Grammar]] = [
        lambda: cg3.parse_grammar(source, "external.cg3"),
        lambda: cg3.load_grammar(textual),
        lambda: cg3.read_grammar(data),
        lambda: cg3.load_grammar(compiled),
    ]
    for load in loads:
        with pytest.raises(cg3.GrammarError, match="^EXTERNAL rule on line 3 .*`./runs-anything`"):
            load()
    allow = cg3.LoadOptions(allow_external=True)
    assert repr(allow) == "LoadOptions(allow_external=True)"
    assert cg3.parse_grammar(source, "external.cg3", options=allow).info().rules == 1
    assert cg3.read_grammar(data, options=allow).info().rules == 1
    with pytest.raises(TypeError, match="allow_external"):
        cg3.LoadOptions(allow_external="yes")  # type: ignore[arg-type]


# [spec:cg3:req:python.load-options/test]
def test_load_options_are_checked_when_made(tools: Tools, tmp_path: Path) -> None:
    with pytest.raises(TypeError, match="LoadOptions"):
        cg3.LoadOptions(nrules=1)  # type: ignore[arg-type]
    with pytest.raises(TypeError, match="vislcg_compat"):
        cg3.LoadOptions(vislcg_compat="yes")  # type: ignore[arg-type]
    with pytest.raises(ValueError, match="one character"):
        cg3.LoadOptions(prefix="ab")
    with pytest.raises(ValueError, match="--nrules-v"):
        cg3.LoadOptions(nrules_v="(")
    with pytest.raises(TypeError, match="must be LoadOptions"):
        cg3.parse_grammar("SELECT (x) ;", options=cg3.RunOptions())  # type: ignore[arg-type]
    assert repr(cg3.LoadOptions(prefix="%")) == "LoadOptions(prefix='%')"
    data = tools.compile(corpus("T_Barrier") / "grammar.cg3", tmp_path / "g.cg3b")
    with pytest.raises(cg3.GrammarError, match="Mapping prefix must match"):
        cg3.read_grammar(data, options=cg3.LoadOptions(prefix="%"))


def include_files() -> dict[str, str | bytes]:
    """T_Include's included files, one as text and one as bytes."""
    test = corpus("T_Include")
    return {"sets.cg3": read(test / "sets.cg3"), "rules.cg3": (test / "rules.cg3").read_bytes()}


# [spec:cg3:req:python.includes/test]
def test_files_serve_the_includes_from_memory(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    source = read(corpus("T_Include") / "grammar.cg3")
    monkeypatch.chdir(tmp_path)
    assert runs_as_expected(cg3.parse_grammar(source, files=include_files()), "T_Include")
    named = cg3.parse_grammar(source, "lists/grammar.cg3", files=include_files())
    assert runs_as_expected(named, "T_Include")
    beside = {f"lists/{name}": text for name, text in include_files().items()}
    assert runs_as_expected(cg3.parse_grammar(source, "lists/grammar.cg3", files=beside), "T_Include")


# [spec:cg3:req:python.includes/test]
def test_includes_read_only_the_given_files() -> None:
    path = corpus("T_Include") / "grammar.cg3"
    with pytest.raises(cg3.GrammarError, match="sets.cg3"):
        cg3.parse_grammar(read(path), str(path), files={})
    only_sets = {"sets.cg3": read(corpus("T_Include") / "sets.cg3")}
    with pytest.raises(cg3.GrammarError, match="rules.cg3"):
        cg3.parse_grammar(read(path), str(path), files=only_sets)


# [spec:cg3:req:python.includes/test]
def test_files_map_names_to_text_or_bytes() -> None:
    source = read(corpus("T_Include") / "grammar.cg3")
    with pytest.raises(TypeError, match="'files' must be a mapping, not list"):
        cg3.parse_grammar(source, files=[("sets.cg3", "")])  # type: ignore[arg-type]
    with pytest.raises(TypeError, match="'files' must be a mapping to str or bytes, not int"):
        cg3.parse_grammar(source, files={"sets.cg3": 1})  # type: ignore[dict-item]
    with pytest.raises(TypeError, match="'files' must be a mapping whose names are str, not bytes"):
        cg3.parse_grammar(source, files={b"sets.cg3": ""})  # type: ignore[dict-item]
    with pytest.raises(TypeError):
        cg3.parse_grammar(source, None, None, include_files())  # type: ignore[call-arg]
