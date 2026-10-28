"""Compare shared owner/version acquisition cases against hash-pinned Hermes.

Pass tools/skills_hub_clawhub.py and tools/skills_hub_models.py from
dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734. The actual adapter definitions run;
HTTP, ZIP download and raw-file boundaries are controlled. This checks routing
and metadata fallback, not live availability or upstream HTTP/ZIP transport.
"""
import argparse
import hashlib
import json
import logging
import re
import sys
import types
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


if __name__ == "__main__":
    main()
