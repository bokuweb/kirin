"""Run central-index search, lookup and acquisition fixtures on pinned Hermes.

Pass tools/skills_hub_official.py from dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734.
No network, package imports or installation is performed. Acquisition delegates
to a controlled GitHub boundary; this does not test upstream GitHub transport.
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
    acquisition = json.loads(fixture.with_name("hermes_index_acquisition.json").read_text())
    for case in acquisition["lookup"]:
        source = ns["HermesIndexSource"](None)
        source._index, source._loaded = {"skills": case["rows"]}, True
        result = source.inspect(case["identifier"])
        assert (result.name if result else None) == case["expected"], case["id"]
    for case in acquisition["fetch"]:
        source = ns["HermesIndexSource"](None)
        source._index, source._loaded = {"skills": [case["row"]]}, True
        calls = []

        def fetch(identifier):
            calls.append("fetch:" + identifier)
            return SimpleNamespace(name="research") if case["found"].get(identifier) else None

        def locate(repo, slug):
            calls.append(f"locate:{repo}/{slug}")
            return f"{repo}/{case['located']}" if case["located"] else None

        source._github = SimpleNamespace(
            fetch=fetch, _find_skill_in_repo_tree=locate,
            _find_repo_root_skill=lambda repo: f"{repo}/" if case["located"] == "" else None)
        result = source.fetch(case["identifier"])
        assert (result is not None) == case["ok"], case["id"]
        assert calls == [c for c in case["calls"] if not c.startswith("resolve:")], (case["id"], calls)
        if result:
            assert result.identifier == case["identifier"], case["id"]
    print(f"Pinned Hermes central index: {len(cases)} search, "
          f"{len(acquisition['lookup'])} lookup and {len(acquisition['fetch'])} acquisition cases passed")


if __name__ == "__main__":
    main()
