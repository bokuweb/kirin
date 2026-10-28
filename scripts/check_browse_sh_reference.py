"""Execute shared cases against hash-pinned Hermes browse.sh source and URL helpers.

Pass tools/skills_hub_sources.py, tools/skills_hub_models.py and utils.py from
dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734. Network/cache boundaries are controlled;
this does not execute upstream HTTP transport or prove live service availability.
"""
import argparse
import json
import sys
import types
from abc import ABC, abstractmethod
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath
from urllib.parse import urlparse

from check_well_known_reference import definitions


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("sources", "models", "utils"):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    module = types.ModuleType("pinned_browse_sh")
    sys.modules[module.__name__] = module
    ns = vars(module)
    ns.update(dict(ABC=ABC, abstractmethod=abstractmethod, dataclass=dataclass,
                   field=field, PurePosixPath=PurePosixPath))
    exec(definitions(args.models, "59a5ed52cc2f596a6089051eb3721353d09053a227331cbc090542393085f835",
                     {"SkillMeta", "SkillBundle", "SkillSource", "_matches_query", "_first_matching"}), ns)
    exec(definitions(args.sources, "5233ca762a8ceebe462ec1ad956c6ae5cad3782eea7d0366b1201aa6753c864f",
                     {"BrowseShSource"}), ns)
    utils = types.ModuleType("utils")
    sys.modules["utils"] = utils
    vars(utils)["urlparse"] = urlparse
    exec(definitions(args.utils, "58d24b200a8fa9813848da4f7a5eb2a45e17cf2be5b10db2a384bf7969a3ee48",
                     {"_parse_base_url", "_hostname_of", "base_url_hostname", "base_url_host_matches"}), vars(utils))
    fixture = Path(__file__).resolve().parents[1] / "crates/kirin-skill-http/tests/fixtures/hermes_browse_sh.json"
    cases = json.loads(fixture.read_text())
    source = ns["BrowseShSource"]()
    ns["_memo_json"] = lambda key, compute: compute()
    catalog_url = "https://browse.sh/api/skills"
    for case in cases["search"]:
        calls = []

        def get(url, **kwargs):
            calls.append(url)
            assert url == catalog_url
            return {"skills": case["catalog"]}

        ns["_get_json"] = get
        entries = source.search(case["query"], case["limit"])
        observed = [dict(slug=entry.extra["slug"], name=entry.name,
                         description=entry.description, tags=entry.tags,
                         **{k: v for k, v in entry.extra.items() if k != "slug"}) for entry in entries]
        assert observed == case["expected"], (case["id"], observed)
        assert calls == [catalog_url], case["id"]
        for entry in entries:
            assert entry.source == "browse-sh" and entry.trust_level == "community"
            assert source.inspect(entry.identifier) == entry, case["id"]
    for case in cases["fetch"]:
        calls = []
        slug = case["identifier"].removeprefix("browse-sh/")
        detail_url = catalog_url + "/" + slug

        def get(url, **kwargs):
            calls.append(url)
            if url == catalog_url:
                return {"skills": case["catalog"]}
            assert url == detail_url and kwargs == {"follow_redirects": True}, url
            return case["detail"]

        def text(url, **kwargs):
            calls.append(url)
            assert url == case["text_url"] and kwargs == {"follow_redirects": True}, url
            return case["body"]

        ns.update(_get_json=get, _get_text=text)
        bundle = source.fetch(case["identifier"])
        if case["body"] is None:
            assert bundle is None and calls == [catalog_url], case["id"]
        else:
            assert bundle.files == {"SKILL.md": case["body"]}, case["id"]
            assert bundle.name == "research" and bundle.source == "browse-sh"
            assert bundle.trust_level == "community" and bundle.metadata["skill_md_url"] == case["text_url"]
            assert calls == [catalog_url, detail_url, case["text_url"]], case["id"]
    print(f"Pinned Hermes browse.sh: {len(cases['search'])} search/inspect and {len(cases['fetch'])} fetch cases passed")


if __name__ == "__main__":
    main()
