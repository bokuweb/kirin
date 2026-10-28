"""Check shared discovery routing/merge cases against pinned Hermes functions.

Pass tools/skills_hub_search.py and tools/skills_hub_models.py from
dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734. This executes actual selection,
fallback and deduplication functions; transport/thread scheduling is not covered.
"""
import argparse
import json
import sys
import types
from dataclasses import dataclass, field
from pathlib import Path

from check_well_known_reference import definitions


def reference(search, models):
    module = types.ModuleType("pinned_skill_hub")
    sys.modules[module.__name__] = module
    ns = vars(module)
    ns.update(dataclass=dataclass, field=field, TRUST_RANK={"builtin": 2, "trusted": 1, "community": 0})
    exec(definitions(models, "59a5ed52cc2f596a6089051eb3721353d09053a227331cbc090542393085f835",
                     {"SkillMeta", "_dedupe_by_trust"}), ns)
    exec(definitions(search, "3d527ec24f9a25a43b282390102c88a5fc6f94384a9f8e4b7ba2cf852f8ae8b9", {"_select_active_sources", "_index_miss_fallback_sources"}), ns)
    ns.update(_provider_filter_of=lambda value: value if value in {"openai", "nvidia"} else "",
              _API_SOURCE_IDS=frozenset({"github", "skills-sh", "clawhub", "lobehub", "well-known"}),
              _INDEX_MISS_FALLBACK_IDS=frozenset({"skills-sh", "clawhub", "lobehub", "well-known"}))
    return ns


def observe(case, ns):
    if case["kind"] == "routing":
        class Source:
            def __init__(self, id, available):
                self.id, self.is_available = id, available
            def source_id(self):
                return self.id
        sources = [Source(s["id"], s.get("available", False)) for s in case["sources"]]
        active = ns["_select_active_sources"](sources, case["filter"])
        fallback = ns["_index_miss_fallback_sources"](
            sources, active, case["query"], case["counts"], ns["_provider_filter_of"](case["filter"]))
        return dict(active=[s.id for s in active], fallback=[s.id for s in fallback])
    entries = [ns["SkillMeta"](**e) for e in case["entries"]]
    result = ns["_dedupe_by_trust"](entries)
    result.sort(key=lambda e: -ns["TRUST_RANK"][e.trust_level])
    return [e.description for e in result[:case["limit"]]]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("search", type=Path)
    parser.add_argument("models", type=Path)
    args = parser.parse_args()
    ns = reference(args.search, args.models)
    fixture = Path(__file__).resolve().parents[1] / "crates/kirin-skill-hub/tests/fixtures/hermes_discovery.json"
    cases = json.loads(fixture.read_text())
    for case in cases:
        assert observe(case, ns) == case["expected"], case["id"]
    print(f"Pinned Hermes skill hub: {len(cases)} routing/fallback/merge cases passed")


if __name__ == "__main__":
    main()
