"""Run central-index search fixtures on the actual hash-pinned Hermes class.

Pass tools/skills_hub_official.py from dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734.
No network, package imports, fetch or installation is performed.
"""
import argparse
import json
from pathlib import Path
from types import SimpleNamespace

from check_well_known_reference import definitions


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("official", type=Path)
    args = parser.parse_args()
    ns = dict(SkillSource=object, SkillMeta=lambda **kw: SimpleNamespace(**kw),
              _INDEX_ID_PREFIXES=("skills-sh/", "skills.sh/", "official/", "github/", "clawhub/"))
    exec(definitions(args.official,
                     "809215c52ffaa48cf7543426cb33eb7f0908cd7a5409aeb1c8a8788f698a627f",
                     {"_entry_provider", "_strip_prefix", "HermesIndexSource"}), ns)
    fixture = Path(__file__).resolve().parents[1] / "crates/kirin-skill-index/tests/fixtures/hermes_index.json"
    cases = json.loads(fixture.read_text())
    for case in cases:
        source = ns["HermesIndexSource"](None)
        source._index, source._loaded = {"skills": case["rows"]}, True
        result = source.search(case["query"], case["limit"], provider_filter=case["provider"])
        assert [m.identifier for m in result] == case["expected"], case["id"]
    print(f"Pinned Hermes central index: {len(cases)} search cases passed")


if __name__ == "__main__":
    main()
