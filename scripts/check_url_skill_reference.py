"""Execute hash-pinned Hermes URL acquisition against shared fixtures.

Arguments: tools/skills_hub_sources.py, tools/skills_hub_models.py and
hermes_yaml.py from dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734.
Optionally pass --cli hermes_cli/skills_hub.py from the same commit for naming.
Requires ruamel.yaml (tested with 0.18.16). Only verified definitions execute;
the HTTP boundary is a fixture, not a test of upstream SSRF transport.
"""
import __future__
import argparse
import ast
import hashlib
import json
import logging
import re
import sys
import types
from abc import ABC, abstractmethod
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath
from urllib.parse import quote, unquote, urljoin, urlparse, urlsplit

from check_well_known_reference import definitions


def verified(path, digest):
    raw = path.read_bytes().rstrip(b"\n")
    if hashlib.sha256(raw).hexdigest() != digest:
        raise ValueError("reference differs from pinned snapshot")
    return raw


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sources", type=Path)
    parser.add_argument("models", type=Path)
    parser.add_argument("yaml", type=Path)
    parser.add_argument("--cli", type=Path, help="Also check the pinned offline URL naming flow")
    args = parser.parse_args()
    yaml = types.ModuleType("pinned_hermes_yaml")
    exec(compile(verified(args.yaml, "6a753bb34110fcd18f9a551286b0b206c0fb450780f6004dabaa8e12a842403f"),
                 str(args.yaml), "exec"), vars(yaml))
    models_hash = "59a5ed52cc2f596a6089051eb3721353d09053a227331cbc090542393085f835"
    model = types.ModuleType("pinned_url_skill")
    sys.modules[model.__name__] = model
    ns = vars(model)
    ns.update(dict(ABC=ABC, abstractmethod=abstractmethod, dataclass=dataclass, field=field,
                   PurePosixPath=PurePosixPath, re=re, yaml=yaml,
                   quote=quote, unquote=unquote, urljoin=urljoin, urlparse=urlparse,
                   urlsplit=urlsplit, logger=logging.Logger("reference", level=logging.CRITICAL)))
    constants = {"_ALLOWED_SUPPORT_DIRS", "_LOCAL_LINK_RE", "_SUSPICIOUS_LOCAL_REF_RE",
                 "_VALUELESS_QUERY_FLAG_RE", "_SAMEDIR_LINK_RE", "_SAMEDIR_NAME_RE"}
    selected = [node for node in ast.parse(verified(args.models, models_hash)).body
                if isinstance(node, ast.Assign) and any(
                    isinstance(target, ast.Name) and target.id in constants for target in node.targets)]
    if len(selected) != len(constants):
        raise ValueError("reference parser constants missing")
    exec(compile(ast.Module(body=selected, type_ignores=[]), str(args.models), "exec"), ns)
    exec(definitions(args.models, models_hash,
                     {"SkillMeta", "SkillBundle", "SkillSource", "GuardedFetchMixin",
                      "_parse_frontmatter", "_hermes_tags", "_normalize_bundle_path",
                      "_validate_skill_name", "_validate_bundle_rel_path", "_query_is_concrete",
                      "_referenced_support_paths"}), ns)
    exec(definitions(args.sources, "5233ca762a8ceebe462ec1ad956c6ae5cad3782eea7d0366b1201aa6753c864f",
                     {"UrlSource"}), ns)
    fixture = Path(__file__).resolve().parents[1] / "crates/kirin-skill-http/tests/fixtures/hermes_url.json"
    cases = json.loads(fixture.read_text())
    for case in cases["extraction"]:
        actual = ns["_referenced_support_paths"](case["text"])
        observed = sorted(actual) if actual is not None else None
        assert observed == case["hermes"], (case["id"], observed, case["hermes"])
    source = ns["UrlSource"]()
    base = "https://skills.example.org/research/"
    for case in cases["fetch"]:
        calls = []

        def get(url, **kwargs):
            assert url.startswith(base), url
            path = url[len(base):]
            calls.append("/research/" + path)
            if path == "SKILL.md":
                status, body = 200, case["body"].encode()
            else:
                row = case["files"].get(path, {"status": 404})
                status = row["status"]
                body = bytes(row["bytes"]) if "bytes" in row else row.get("text", "").encode()
            return types.SimpleNamespace(status_code=status, text=body.decode(errors="replace"), content=body)

        ns["hub"] = lambda: types.SimpleNamespace(_guarded_http_get=get)
        # Inspection only reads the root; acquisition must read it again.
        metadata = source.inspect(base + "SKILL.md")
        assert metadata is not None and calls == ["/research/SKILL.md"], case["id"]
        calls.clear()
        bundle = source.fetch(base + "SKILL.md")
        observed = {"ok": bundle is not None, "paths": calls}
        if bundle is not None:
            observed["files"] = sorted(bundle.files)
            assert bundle.name == "research" and bundle.source == "url"
            assert bundle.identifier == base + "SKILL.md" and bundle.trust_level == "community"
            assert bundle.files["SKILL.md"] == case["body"]
            for path, body in bundle.files.items():
                if path == "SKILL.md":
                    continue
                row = case["files"][path]
                expected = bytes(row["bytes"]) if "bytes" in row else row["text"].encode()
                assert body == expected, (case["id"], path)
        assert observed == case["hermes"], (case["id"], observed, case["hermes"])
    if args.cli:
        cli_hash = "5992701cd216e7a6176edc7dc3e3af5baf7288c8122a44accfbeaa33e37db5c8"
        constants = [node for node in ast.parse(verified(args.cli, cli_hash)).body
                     if isinstance(node, ast.Assign) and any(
                         isinstance(target, ast.Name) and target.id == "_VALID_NAME_RE" for target in node.targets)]
        if len(constants) != 1:
            raise ValueError("reference naming pattern missing")
        exec(compile(ast.Module(body=constants, type_ignores=[]), str(args.cli), "exec"), ns)
        exec(definitions(args.cli, cli_hash,
                         {"_is_valid_installed_skill_name", "_resolve_url_bundle_name"}), ns)
        console = types.SimpleNamespace(print=lambda *args, **kwargs: None)
        for case in cases["naming"]:
            calls = []
            address = case["url"]
            raw = case["body"].encode()

            def get(url, **kwargs):
                calls.append(url)
                body = raw if url == address else bytes([0, 255, 42])
                return types.SimpleNamespace(status_code=200, text=body.decode(errors="replace"), content=body)

            ns["hub"] = lambda: types.SimpleNamespace(_guarded_http_get=get)
            metadata = source.inspect(address)
            assert metadata.name == (case["hermes_suggestion"] or ""), case["id"]
            calls.clear()
            bundle = source.fetch(address)
            assert bundle is not None, case["id"]
            assert bundle.metadata["awaiting_name"] == (case["hermes_suggestion"] is None), case["id"]
            downloaded = dict(bundle.files)
            before = list(calls)
            ok = ns["_resolve_url_bundle_name"](console, bundle, metadata, address,
                                                 case.get("name") or "", True)
            assert ok == case["hermes_ok"], case["id"]
            assert calls == before and bundle.files == downloaded, case["id"]
            assert bundle.files["SKILL.md"] == case["body"], case["id"]
            if ok:
                assert bundle.name == case["hermes_name"], case["id"]
                assert metadata.name == metadata.path == bundle.name, case["id"]
                assert not bundle.metadata["awaiting_name"], case["id"]
        print(f"Pinned Hermes URL naming: {len(cases['naming'])} offline naming cases passed")
    print(f"Pinned Hermes URL skills: {len(cases['extraction'])} extraction and {len(cases['fetch'])} acquisition cases passed")


if __name__ == "__main__":
    main()
