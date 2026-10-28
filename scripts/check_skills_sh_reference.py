"""Run shared API-search and standard-path cases against hash-pinned Hermes.

Pass tools/skills_hub_skillssh.py, skills_hub_models.py and skills_hub_github.py
from dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734. HTTP/cache/GitHub boundaries
are controlled. This does not test live service availability, upstream
transport, sitemap enumeration or HTML/token-based discovery.
"""
import argparse
import hashlib
import json
import re
import sys
import types
from abc import ABC, abstractmethod
from dataclasses import dataclass, field
from pathlib import Path

from check_well_known_reference import definitions


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for argument in ("source", "models", "github"):
        parser.add_argument(argument, type=Path)
    args = parser.parse_args()
    module = types.ModuleType("pinned_skills_sh")
    sys.modules[module.__name__] = module
    ns = vars(module)
    ns.update(dict(ABC=ABC, abstractmethod=abstractmethod, dataclass=dataclass,
                   field=field, hashlib=hashlib, re=re))
    exec(definitions(args.models, "59a5ed52cc2f596a6089051eb3721353d09053a227331cbc090542393085f835",
                     {"SkillMeta", "SkillBundle", "SkillSource"}), ns)
    exec(definitions(args.github, "104a08e499fcfe660fbf670aa27a47a714ce8b8ea372f8b0c728eb91d3cab097",
                     {"_split_repo_id"}), ns)
    exec(definitions(args.source, "97bc899712c9a3cefabd856f9194a08fe0a6f83b31a9d8b106c81d5f8cceea81",
                     {"SkillsShSource", "_strip_html"}), ns)

    class GitHub:
        def __init__(self, **kwargs):
            self.calls = []
            self.hit = None

        def trust_level_for(self, identifier):
            return "community"

        def fetch(self, identifier):
            self.calls.append(identifier)
            if identifier != self.hit:
                return None
            return ns["SkillBundle"](name="research", source="github", identifier=identifier,
                                      trust_level="community", files={"SKILL.md": "checked separately"})

    ns["GitHubSource"] = GitHub
    ns["_cached_metas"] = lambda key: None
    ns["_cache_metas"] = lambda key, results: None
    source = ns["SkillsShSource"](auth=None)
    source._fetch_detail_page = lambda canonical: None
    source._discover_identifier = lambda canonical, detail=None: None
    fixture = Path(__file__).resolve().parents[1] / "crates/kirin-skill-http/tests/fixtures/hermes_skills_sh.json"
    cases = json.loads(fixture.read_text())
    for case in cases["search"]:
        calls = []

        def get(url, **kwargs):
            calls.append((url, kwargs))
            return case["response"]

        ns["_get_json"] = get
        results = source.search(case["query"], case["limit"])
        observed = [dict(identifier=m.identifier, name=m.name, description=m.description,
                         installs=m.extra.get("installs")) for m in results]
        assert observed == case["expected"], (case["id"], observed)
        assert calls == [("https://skills.sh/api/search", {"params": {"q": case["query"], "limit": case["limit"]}})]
    for case in cases["fetch"]:
        source.github.calls.clear()
        source.github.hit = case["hit"]
        canonical = source._normalize_identifier(case["identifier"])
        assert "skills-sh/" + canonical == case["canonical"]
        bundle = source.fetch(case["identifier"])
        assert source.github.calls == case["expected_calls"], case["id"]
        assert bool(bundle) == (case["hit"] is not None), case["id"]
    print(f"Pinned Hermes skills.sh: {len(cases['search'])} API-search and {len(cases['fetch'])} standard-path cases passed")


if __name__ == "__main__":
    main()
