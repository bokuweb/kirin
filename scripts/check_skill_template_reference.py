"""Run the shared fixtures against the pinned Hermes substitution function.

Pass agent/skill_preprocessing.py from Hermes commit
dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734. This check does not import or
initialize Hermes; only its verified, pure substitution function is executed.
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
            and node.name == "substitute_template_vars"
        )
        or (
            isinstance(node, ast.Assign)
            and any(
                isinstance(target, ast.Name) and target.id == "_SKILL_TEMPLATE_RE"
                for target in node.targets
            )
        )
    ]
    if len(selected) != 2:
        raise ValueError("reference substitution definitions are missing")
    namespace = {"re": re, "Path": Path}
    code = compile(
        ast.Module(body=selected, type_ignores=[]),
        str(args.reference_source),
        "exec",
        flags=__future__.annotations.compiler_flag,
    )
    exec(code, namespace)
    fixtures = (
        Path(__file__).resolve().parents[1]
        / "crates/kirin-core/tests/fixtures/hermes_skill_templates.json"
    )
    cases = json.loads(fixtures.read_text())
    for index, case in enumerate(cases):
        directory = Path(case["directory"]) if case["directory"] is not None else None
        actual = namespace["substitute_template_vars"](
            case["content"], directory, case["session"]
        )
        if actual != case["expected"]:
            raise AssertionError(f"fixture {index}: {actual!r} != {case['expected']!r}")
    print(f"Pinned Hermes substitution: {len(cases)} shared fixtures passed")


if __name__ == "__main__":
    main()
