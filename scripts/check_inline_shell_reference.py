"""Run the shared fixtures against the pinned Hermes inline shell parser.

Pass agent/skill_preprocessing.py from Hermes commit
dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734. This check does not import or
initialize Hermes; only its verified, pure inline shell parser is executed.
"""

import argparse
import ast
import __future__
import hashlib
import json
from pathlib import Path
import re


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference_source", type=Path)
    args = parser.parse_args()
    source = args.reference_source.read_bytes().rstrip(b"\n")
    expected = "871fbfa7f0d7fb65011d24ca4ee932db118ae9559c86cabb397249cb0ce7ad3c"
    if hashlib.sha256(source).hexdigest() != expected:
        raise ValueError("reference source differs from the pinned snapshot")
    module = ast.parse(source)
    selected = [
        node
        for node in module.body
        if (
            isinstance(node, ast.FunctionDef)
            and node.name == "expand_inline_shell"
        )
        or (
            isinstance(node, ast.Assign)
            and any(
                isinstance(target, ast.Name) and target.id == "_INLINE_SHELL_RE"
                for target in node.targets
            )
        )
    ]
    if len(selected) != 2:
        raise ValueError("reference inline shell definitions are missing")
    def helper(command, directory, timeout):
        return "!`again`" if command == "emit" else f"<{command}>"
    namespace = {"re": re, "Path": Path, "run_inline_shell": helper}
    code = compile(
        ast.Module(body=selected, type_ignores=[]),
        str(args.reference_source),
        "exec",
        flags=__future__.annotations.compiler_flag,
    )
    exec(code, namespace)
    fixtures = (
        Path(__file__).resolve().parents[1]
        / "crates/kirin-skill-shell/tests/fixtures/hermes_inline_shell.json"
    )
    cases = json.loads(fixtures.read_text())
    for index, case in enumerate(cases):
        actual = namespace["expand_inline_shell"](case["content"], None, 10)
        if actual != case["expected"]:
            raise AssertionError(f"fixture {index}: {actual!r} != {case['expected']!r}")
    print(f"Pinned Hermes inline shell parser: {len(cases)} shared fixtures passed")


if __name__ == "__main__":
    main()
