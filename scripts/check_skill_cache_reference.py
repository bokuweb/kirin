"""Execute hash-pinned Hermes disk-cache helpers against shared TTL fixtures.

Argument: tools/skills_hub.py at dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734.
Only the clock and cache directory are adapters; actual helper ASTs and filesystem
reads/writes execute unchanged. This does not execute the complete application.
"""
import __future__
import argparse
import ast
import json
import logging
import os
import tempfile
import types
from pathlib import Path

from check_skill_catalog_reference import verified


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("facade_source", type=Path)
    args = parser.parse_args()
    tree = verified(args.facade_source, "152c6629d5ab6a353f3aace6f9188f3775ec5bfc6bc80853f67d09c921b4fce9")
    names = {"_read_json_if_fresh", "_read_index_cache", "_write_index_cache"}
    selected = [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in names]
    assert len(selected) == 3
    ttl = next(ast.literal_eval(n.value) for n in tree.body if isinstance(n, ast.Assign)
               and any(isinstance(t, ast.Name) and t.id == "INDEX_CACHE_TTL" for t in n.targets))
    assert ttl == 3600
    cases = json.loads((Path(__file__).resolve().parents[1] / "crates/kirin-skill-cache/fixtures/ttl.json").read_text())
    with tempfile.TemporaryDirectory() as root:
        directory = Path(root)
        namespace = {"json": json, "time": types.SimpleNamespace(time=lambda: 10000),
                     "logger": logging.getLogger(__name__), "INDEX_CACHE_TTL": ttl,
                     "_hub_dir": lambda: directory, "_index_cache_dir": lambda: directory / "index"}
        exec(compile(ast.Module(body=selected, type_ignores=[]), "pinned_hermes_cache", "exec",
                     flags=__future__.annotations.compiler_flag), namespace)
        for case in cases:
            namespace["_write_index_cache"]("fixture", [{"name": "research"}])
            path = directory / "index/fixture.json"
            if case["encoding"] == "missing":
                path.unlink()
            else:
                if case["encoding"] == "malformed":
                    path.write_text("broken")
                elif case["encoding"] == "bom":
                    path.write_bytes(b"\xef\xbb\xbf" + path.read_bytes())
                os.utime(path, (10000 - case["age"],) * 2)
            actual = namespace["_read_index_cache"]("fixture")
            assert (actual is not None) == case["hermes_hit"], case["name"]
            if actual is not None:
                assert actual == [{"name": "research"}]
        assert (directory / ".ignore").exists()
    print(f"Pinned Hermes persistent cache: {len(cases)} shared TTL/encoding cases passed")


if __name__ == "__main__":
    main()
