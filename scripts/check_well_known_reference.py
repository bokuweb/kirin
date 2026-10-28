"""Run shared cases against the actual hash-pinned Hermes well-known adapter.

Pass tools/skills_hub_sources.py and tools/skills_hub_models.py from
dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734. Only verified adapter/model
definitions execute. Network and cache boundaries are controlled fixtures;
this is not a live registry or upstream SSRF-transport test.
"""
import __future__
import argparse
import ast
import hashlib
import json
import logging
import sys
import types
from abc import ABC, abstractmethod
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath
from urllib.parse import urlparse, urlunparse


def definitions(path, expected, names):
    source = path.read_bytes().rstrip(b"\n")
    if hashlib.sha256(source).hexdigest() != expected:
        raise ValueError("reference differs from pinned snapshot")
    selected = [node for node in ast.parse(source).body
                if isinstance(node, (ast.FunctionDef, ast.ClassDef)) and node.name in names]
    if len(selected) != len(names):
        raise ValueError("reference definitions missing")
    return compile(ast.Module(body=selected, type_ignores=[]), str(path), "exec",
                   flags=__future__.annotations.compiler_flag)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sources", type=Path)
    parser.add_argument("models", type=Path)
    args = parser.parse_args()
    module = types.ModuleType("pinned_well_known")
    sys.modules[module.__name__] = module
    ns = vars(module)
    ns.update(dict(ABC=ABC, abstractmethod=abstractmethod, dataclass=dataclass, field=field,
                   PurePosixPath=PurePosixPath, json=json, hashlib=hashlib,
                   urlparse=urlparse, urlunparse=urlunparse,
                   logger=logging.Logger("reference", level=logging.CRITICAL)))
    exec(definitions(args.models, "59a5ed52cc2f596a6089051eb3721353d09053a227331cbc090542393085f835",
                     {"SkillMeta", "SkillBundle", "SkillSource", "GuardedFetchMixin", "_memo_json",
                      "_normalize_bundle_path", "_validate_skill_name", "_validate_bundle_rel_path"}), ns)
    exec(definitions(args.sources, "5233ca762a8ceebe462ec1ad956c6ae5cad3782eea7d0366b1201aa6753c864f",
                     {"WellKnownSkillSource"}), ns)
    fixture = Path(__file__).resolve().parents[1] / "crates/kirin-skill-http/tests/fixtures/hermes_well_known.json"
    cases = json.loads(fixture.read_text())
    source = ns["WellKnownSkillSource"]()
    for case in cases["normalization"]:
        assert source._query_to_index_url(case["input"]) == case["index"], case
    base = "https://skills.example.org/.well-known/skills"
    for case in cases["fetch"]:
        calls, cache = [], {}

        def get(url, **kwargs):
            assert url.startswith(base + "/"), url
            path = url[len(base):]
            calls.append(path)
            if path == "/index.json":
                body = json.dumps({"skills": case["skills"]})
                status = 200
            else:
                body = case["files"].get(path.lstrip("/"))
                status = 200 if body is not None else 404
            return types.SimpleNamespace(status_code=status, text=body,
                                         json=lambda: json.loads(body))

        ns["hub"] = lambda: types.SimpleNamespace(
            _guarded_http_get=get, _read_index_cache=cache.get,
            _write_index_cache=lambda key, value: cache.update({key: value}))
        bundle = source.fetch("well-known:" + base + "/research")
        observed = {"ok": bundle is not None, "paths": calls}
        assert observed == case["hermes"], (case["id"], observed, case["hermes"])
        if bundle:
            assert bundle.source == "well-known" and bundle.trust_level == "community"
            assert bundle.name == "research"
            assert all(value == case["files"]["research/" + path]
                       for path, value in bundle.files.items()), case["id"]
    print(f"Pinned Hermes well-known skills: {len(cases['normalization']) + len(cases['fetch'])} shared cases passed")


if __name__ == "__main__":
    main()
