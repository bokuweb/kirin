"""Run shared registry fixtures against the actual hash-pinned Hermes adapter.

Pass tools/skills_hub_sources.py and tools/skills_hub_models.py from
dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734. HTTP and cache are controlled;
this does not execute a live registry or upstream transport.
"""
import argparse
import json
import sys
import types
from abc import ABC, abstractmethod
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath

from check_well_known_reference import definitions


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sources", type=Path)
    parser.add_argument("models", type=Path)
    args = parser.parse_args()
    module = types.ModuleType("pinned_lobehub")
    sys.modules[module.__name__] = module
    ns = vars(module)
    ns.update(dict(ABC=ABC, abstractmethod=abstractmethod, dataclass=dataclass,
                   field=field, PurePosixPath=PurePosixPath))
    exec(definitions(args.models, "59a5ed52cc2f596a6089051eb3721353d09053a227331cbc090542393085f835",
                     {"SkillMeta", "SkillBundle", "SkillSource", "_matches_query", "_first_matching"}), ns)
    exec(definitions(args.sources, "5233ca762a8ceebe462ec1ad956c6ae5cad3782eea7d0366b1201aa6753c864f",
                     {"LobeHubSource"}), ns)
    fixture = Path(__file__).resolve().parents[1] / "crates/kirin-skill-http/tests/fixtures/hermes_lobehub.json"
    cases = json.loads(fixture.read_text())
    source = ns["LobeHubSource"]()
    for case in cases["search"]:
        calls = []

        def get(url, **kwargs):
            calls.append(url)
            return case["index"]

        ns["_get_json"] = get
        ns["_memo_json"] = lambda key, compute: compute()
        result = source.search(case["query"], case["limit"])
        observed = [{"name": entry.name, "description": entry.description, "tags": entry.tags} for entry in result]
        assert observed == case["expected"], (case["id"], observed)
        assert calls == ["https://chat-agents.lobehub.com/index.json"], case["id"]
        for entry in result:
            assert entry.identifier == "lobehub/" + entry.name and entry.source == "lobehub"
            assert entry.trust_level == "community"
    for case in cases["fetch"]:
        calls = []

        def get(url, **kwargs):
            calls.append(url)
            return case["agent"]

        ns["_get_json"] = get
        bundle = source.fetch(case["identifier"])
        assert bundle.name == case["name"] and bundle.source == "lobehub", case["id"]
        assert bundle.identifier == "lobehub/" + case["name"] and bundle.trust_level == "community"
        assert calls == ["https://chat-agents.lobehub.com/" + case["name"] + ".json"], case["id"]
        assert sorted(bundle.files) == ["SKILL.md"]
        assert bundle.files["SKILL.md"].endswith("---\n\n" + case["body"]), case["id"]
    print(f"Pinned Hermes LobeHub: {len(cases['search'])} search and {len(cases['fetch'])} conversion cases passed")


if __name__ == "__main__":
    main()
