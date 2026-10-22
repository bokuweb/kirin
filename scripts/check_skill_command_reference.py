"""Check shared fixtures against pinned Hermes command resolution and stacking.

Pass agent/skill_commands.py from commit
dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734. Only the verified pure functions
are executed; the fixture catalog supplies the user-visible resolver boundary.
"""

import argparse
import ast
import __future__
import hashlib
import json
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference_source", type=Path)
    args = parser.parse_args()
    source = args.reference_source.read_bytes().rstrip(b"\n")
    expected = "d4fa1adbe2f6cf63a7569dcce0bf01b0300d25ac93b155e83002114b15063b1a"
    if hashlib.sha256(source).hexdigest() != expected:
        raise ValueError("reference source differs from the pinned snapshot")
    selected = [
        node
        for node in ast.parse(source).body
        if (
            isinstance(node, ast.FunctionDef)
            and node.name in {"resolve_slash_key", "split_stacked_skill_commands"}
        )
        or (
            isinstance(node, ast.Assign)
            and any(
                isinstance(target, ast.Name) and target.id == "_MAX_STACKED_SKILLS"
                for target in node.targets
            )
        )
    ]
    if len(selected) != 3:
        raise ValueError("reference command definitions are missing")
    namespace = {}
    exec(
        compile(
            ast.Module(body=selected, type_ignores=[]),
            str(args.reference_source),
            "exec",
            flags=__future__.annotations.compiler_flag,
        ),
        namespace,
    )
    table = dict.fromkeys(
        "/" + name
        for name in ["research", "review", "write-notes", "four", "five", "six"]
    )
    resolve = namespace["resolve_slash_key"]
    namespace["resolve_skill_command_key"] = lambda command, **_: resolve(command, table)
    fixtures = (
        Path(__file__).resolve().parents[1]
        / "crates/kirin-core/tests/fixtures/hermes_skill_commands.json"
    )
    cases = json.loads(fixtures.read_text())
    for index, case in enumerate(cases):
        first, rest = (case["text"].split(None, 1) + [""])[:2]
        key = resolve(first[1:], table)
        if key is None:
            raise AssertionError(f"fixture {index}: unknown first command")
        extras, instruction = namespace["split_stacked_skill_commands"](rest)
        names = list(dict.fromkeys(item[1:] for item in [key, *extras]))
        if names != case["names"] or instruction != case["instruction"]:
            raise AssertionError(f"fixture {index}: {(names, instruction)!r}")
    print(f"Pinned Hermes command functions: {len(cases)} shared fixtures passed")


if __name__ == "__main__":
    main()
