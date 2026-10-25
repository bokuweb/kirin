"""Run shared catalog fixtures through hash-pinned Hermes listing/inspection/search.

Arguments: tools/skills_hub_github.py and tools/skills_hub_models.py from
dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734. HTTP, cache and sidecar bytes are fixtures;
selected upstream method/function ASTs execute unchanged. Requires PyYAML.
"""
import __future__
import argparse
import ast
import dataclasses
import hashlib
import json
import logging
import re
import types
from pathlib import Path

import yaml


def verified(path, expected):
    source = path.read_bytes().rstrip(b"\n")
    if hashlib.sha256(source).hexdigest() != expected:
        raise ValueError("reference source differs from the pinned snapshot")
    return ast.parse(source)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("github_source", type=Path)
    parser.add_argument("models_source", type=Path)
    args = parser.parse_args()
    github = verified(args.github_source, "104a08e499fcfe660fbf670aa27a47a714ce8b8ea372f8b0c728eb91d3cab097")
    models = verified(args.models_source, "59a5ed52cc2f596a6089051eb3721353d09053a227331cbc090542393085f835")
    functions = {"_matches_query", "_dedupe_by_trust", "_parse_frontmatter", "_hermes_tags"}
    selected = [node for node in models.body if isinstance(node, ast.FunctionDef) and node.name in functions]
    selected += [node for node in models.body if isinstance(node, ast.ClassDef) and node.name == "SkillMeta"]
    github_functions = {"_split_repo_id", "_skill_file_path", "_tap_cache_key", "github_provider_for"}
    selected += [node for node in github.body if isinstance(node, ast.FunctionDef) and node.name in github_functions]
    source_class = next(node for node in github.body if isinstance(node, ast.ClassDef) and node.name == "GitHubSource")
    source_class.bases = []
    methods = {"__init__", "search", "inspect", "_list_skills_in_repo", "_parse_skillsh_groupings"}
    source_class.body = [
        node for node in source_class.body
        if (isinstance(node, ast.FunctionDef) and node.name in methods)
        or (isinstance(node, ast.Assign) and any(
            isinstance(target, ast.Name) and target.id == "DEFAULT_TAPS"
            for target in node.targets
        ))
    ]
    if len(selected) != 9 or len(source_class.body) != 6:
        raise ValueError("pinned catalog definitions are missing")
    selected.append(source_class)
    providers = ast.literal_eval(next(
        node.value for node in github.body if isinstance(node, ast.Assign)
        and any(isinstance(target, ast.Name) and target.id == "GITHUB_TAP_PROVIDERS" for target in node.targets)
    ))
    namespace = {
        "__name__": __name__, "dataclass": dataclasses.dataclass, "field": dataclasses.field,
        "logger": logging.getLogger(__name__), "re": re, "yaml": yaml, "json": json,
        "TRUST_RANK": {"builtin": 2, "trusted": 1, "community": 0},
        "GITHUB_TAP_PROVIDERS": providers, "_API": "fixture://github",
        "_cached_metas": lambda _: None, "_cache_metas": lambda *_: None,
    }
    exec(compile(ast.Module(body=selected, type_ignores=[]), "pinned_hermes_catalog", "exec", flags=__future__.annotations.compiler_flag), namespace)
    fixture = Path(__file__).resolve().parents[1] / "crates/kirin-skill-github/fixtures/catalog_cases.json"
    cases = json.loads(fixture.read_text())
    scope = cases["scope"]
    files = {row["path"] + "/SKILL.md": row["source"] for row in cases["skills"]}
    children = [row["path"][len(scope) + 1:] for row in cases["skills"] if row["path"].startswith(scope + "/") and "/" not in row["path"][len(scope) + 1:]]
    # A directory without SKILL.md and a plain file exercise actual inspection/filtering.
    entries = [{"type": "dir", "name": child} for child in children] + [{"type": "dir", "name": "deep"}, {"type": "file", "name": "README.md"}]
    source = namespace["GitHubSource"](None)
    default_taps = json.loads(fixture.with_name("default_taps.json").read_text())
    assert len(default_taps) == 24 and source.taps == default_taps
    extra = [{"repo": "extra/repo", "path": "skills/", "bucket": "custom"}]
    with_extra = namespace["GitHubSource"](None, extra_taps=extra)
    assert with_extra.taps == default_taps + extra
    assert source.taps == default_taps  # Additional taps do not mutate the defaults.
    print("Pinned Hermes defaults: 24 ordered taps and default-plus-extra construction passed")
    source.taps = [{"repo": "owner/repo", "path": scope}]
    source._github_get = lambda url: types.SimpleNamespace(status_code=200, json=lambda: entries)
    source._get_skillsh_groupings = lambda _: {}
    source._fetch_file_content = lambda repo, path: files.get(path)
    source.trust_level_for = lambda _: "community"
    listed = source._list_skills_in_repo("owner/repo", scope)
    assert [meta.path for meta in listed] == cases["listed"]
    for case in cases["queries"]:
        results = source.search(case["text"], case["limit"])
        assert [meta.path for meta in results] == case["expected"], (case, results)
    tap_cases = json.loads(fixture.with_name("tap_cases.json").read_text())
    source.taps = tap_cases["taps"]
    contacted = []
    def github_get(url):
        contacted.append(url)
        if "/unavailable/repo/" in url:
            raise OSError("fixture unavailable tap")
        return types.SimpleNamespace(status_code=200, json=lambda: entries)
    source._github_get = github_get
    source._get_skillsh_groupings = lambda _: source._parse_skillsh_groupings(json.dumps(tap_cases["sidecar"]))
    for case in tap_cases["queries"]:
        contacted.clear()
        results = source.search(case["text"], case["limit"], provider_filter=case["provider"])
        projection = [[meta.repo, meta.path, meta.extra.get("provider"), meta.extra.get("category")] for meta in results]
        assert projection == case["expected"], (case, projection)
        if case["provider"].strip().lower() == "unknown":
            assert not contacted
        elif case["provider"]:
            wanted = {"nvidia": "nvidia/skills", "openai": "openai/skills"}[case["provider"].strip().lower()]
            assert all(f"/{wanted}/" in url for url in contacted)
    print(f"Pinned Hermes multi-tap search: {len(tap_cases['queries'])} shared cases passed")
    print(f"Pinned Hermes catalog methods: listing and {len(cases['queries'])} shared queries passed")


if __name__ == "__main__":
    main()
