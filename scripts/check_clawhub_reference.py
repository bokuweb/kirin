"""Compare shared acquisition and discovery cases against hash-pinned Hermes.

Pass tools/skills_hub_clawhub.py and tools/skills_hub_models.py from
dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734. The actual adapter definitions run;
HTTP, ZIP download and raw-file boundaries are controlled. This checks routing
and metadata fallback/ranking, not live availability or upstream HTTP/ZIP transport.
"""
import argparse
import hashlib
import json
import logging
import re
import sys
import types
import time
from urllib.parse import urlencode
from abc import ABC, abstractmethod
from dataclasses import dataclass, field
from pathlib import Path

from check_well_known_reference import definitions


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("models", type=Path)
    args = parser.parse_args()
    module = types.ModuleType("pinned_clawhub")
    sys.modules[module.__name__] = module
    ns = vars(module)
    ns.update(dict(ABC=ABC, abstractmethod=abstractmethod, dataclass=dataclass,
                   field=field, hashlib=hashlib, re=re,
                   _get_json=lambda *args, **kwargs: None,
                   time=time, _cached_metas=lambda key: None,
                   _cache_metas=lambda key, rows: None,
                   logger=logging.Logger("reference", level=logging.CRITICAL)))
    exec(definitions(args.models, "59a5ed52cc2f596a6089051eb3721353d09053a227331cbc090542393085f835",
                     {"SkillMeta", "SkillBundle", "SkillSource", "GuardedFetchMixin"}), ns)
    exec(definitions(args.source, "507ab87e04016eea26495e37b64ce755f2c48194c10895a0e883e8e9da70ee57",
                     {"ClawHubSource", "_first_str", "_query_terms", "_search_score", "_dedupe_results"}), ns)
    cases = json.loads((Path(__file__).resolve().parents[1] /
                        "crates/kirin-skill-http/tests/fixtures/hermes_clawhub.json").read_text())
    source = ns["ClawHubSource"]()
    for case in cases["identifiers"]:
        parsed = source._parse_identifier(case["input"])
        assert (list(parsed) if parsed else None) == case["expected"], case
    for case in cases["fetch"]:
        calls = []

        def get(url, params=None):
            key = url.removeprefix(source.BASE_URL + "/")
            calls.append(dict(path=key, params=params or {}))
            return case["responses"].get(key)

        def download(slug, version, owner=None):
            calls.append(dict(path="download", params=dict(slug=slug, version=version,
                         **({"owner": owner} if owner else {}))))
            return case.get("zip_files", {})

        source._get_json = get
        source._download_zip = download
        source._fetch_text = lambda url: case.get("raw_files", {}).get(url)
        result = source.fetch(case["identifier"])
        observed = None if result is None else dict(identifier=result.identifier, files=result.files)
        assert observed == case["expected"], (case["id"], observed)
        assert calls == case["calls"], (case["id"], calls)
    print(f"Pinned Hermes ClawHub: {len(cases['identifiers'])} identifier and {len(cases['fetch'])} acquisition cases passed")
    search_cases = json.loads((Path(__file__).resolve().parents[1] /
        "crates/kirin-skill-http/tests/fixtures/hermes_clawhub_search.json").read_text())
    for case in search_cases:
        calls = []

        def get(url, params=None, **kwargs):
            key = url.removeprefix(source.BASE_URL + "/")
            if params:
                key += "?" + urlencode(params)
            calls.append(key)
            return case["responses"].get(key)

        source._get_json = get
        result = source.search(case["query"], case["limit"])
        observed = [dict(slug=m.identifier.removeprefix("@" + m.extra.get("owner", "") + "/"),
                         owner=m.extra.get("owner"), name=m.name) for m in result]
        assert observed == case["expected"], (case["id"], observed)
        assert calls == case["calls"], (case["id"], calls)
    print(f"Pinned Hermes ClawHub: {len(search_cases)} discovery cases passed")

    # Cache histories share fixtures with the Rust HTTP adapter. Keep the
    # pinned implementation's cache naming here; public Rust keys also scope
    # to the endpoint and use a versioned SHA-256 digest.
    from copy import deepcopy
    cache_cases = json.loads((Path(__file__).resolve().parents[1] /
        "crates/kirin-skill-http/tests/fixtures/hermes_clawhub_search_cache.json").read_text())
    for case in cache_cases:
        source = ns["ClawHubSource"]()
        saved = {}
        ns["_cached_metas"] = lambda key: deepcopy(saved.get(key))
        ns["_cache_metas"] = lambda key, rows: saved.update({key: deepcopy(rows)})
        for row in case["cache"]:
            query, limit = row["query"], row["limit"]
            key = ("clawhub_search_catalog_v1_" + hashlib.md5(f"{query}|{limit}".encode()).hexdigest()
                   if row["kind"] == "catalog" else
                   f"clawhub_search_listing_v1_{hashlib.md5(query.encode()).hexdigest()}_{limit}")
            saved[key] = [source._item_to_meta(item) for item in row["items"]]
        for step in case["steps"]:
            calls = []

            def get(url, params=None, **kwargs):
                key = url.removeprefix(source.BASE_URL + "/")
                if params:
                    key += "?" + urlencode(params)
                calls.append(key)
                return deepcopy(step["responses"].get(key))

            source._get_json = get
            result = source.search(step["query"], step["limit"])
            observed = [dict(slug=m.identifier.removeprefix("@" + m.extra.get("owner", "") + "/"),
                             owner=m.extra.get("owner"), name=m.name) for m in result]
            assert observed == step["expected"], (case["id"], observed)
            assert calls == step["calls"], (case["id"], calls)
    print(f"Pinned Hermes ClawHub: {len(cache_cases)} query-cache histories passed")


if __name__ == "__main__":
    main()
