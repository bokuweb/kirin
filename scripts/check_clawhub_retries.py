"""Replay catalog/ZIP retry histories through actual hash-pinned Hermes methods.

Arguments are tools/skills_hub_clawhub.py, tools/skills_hub_models.py and
agent/retry_utils.py from dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734.
HTTP and sleep boundaries are controlled; parsing and retry loops are upstream.
"""
import argparse
import io
import json
import logging
import re
import sys
import types
import zipfile
from abc import ABC, abstractmethod
from contextlib import contextmanager
from dataclasses import dataclass, field
from datetime import datetime, timezone

UTC = timezone.utc
from email.utils import parsedate_to_datetime
from pathlib import Path

from check_well_known_reference import definitions


class TransportError(Exception):
    pass


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("models", type=Path)
    parser.add_argument("retry_utils", type=Path)
    args = parser.parse_args()
    module = types.ModuleType("pinned_clawhub_retries")
    sys.modules[module.__name__] = module
    ns = vars(module)
    ns.update(dict(ABC=ABC, abstractmethod=abstractmethod, dataclass=dataclass,
                   field=field, json=json, re=re, datetime=datetime, UTC=UTC,
                   parsedate_to_datetime=parsedate_to_datetime,
                   _get_json=lambda *a, **kw: None,
                   _cached_metas=lambda key: None, _cache_metas=lambda *a: None,
                   _validate_bundle_rel_path=lambda path: path,
                   httpx=types.SimpleNamespace(HTTPError=TransportError),
                   logger=logging.Logger("reference", level=logging.CRITICAL)))
    exec(definitions(args.models, "59a5ed52cc2f596a6089051eb3721353d09053a227331cbc090542393085f835",
                     {"SkillMeta", "SkillBundle", "SkillSource", "GuardedFetchMixin"}), ns)
    exec(definitions(args.source, "507ab87e04016eea26495e37b64ce755f2c48194c10895a0e883e8e9da70ee57",
                     {"ClawHubSource", "_first_str", "_query_terms", "_search_score", "_dedupe_results"}), ns)
    exec(definitions(args.retry_utils, "06bedffb67a2439a1b40d0a17e8638c36810a80b508dcda8c636d032cc913397",
                     {"parse_retry_after_seconds"}), ns)
    cases = json.loads((Path(__file__).resolve().parents[1] /
                       "crates/kirin-skill-http/tests/fixtures/hermes_clawhub_retries.json").read_text())
    archive = io.BytesIO()
    with zipfile.ZipFile(archive, "w") as writer:
        writer.writestr("SKILL.md", "instructions")
    for kind, histories in cases.items():
        for case in histories:
            source = ns["ClawHubSource"]()
            rows = iter(case["rows"])
            requests, delays, cached = [], [], []
            elapsed = 0

            def sleep(seconds):
                nonlocal elapsed
                delays.append(seconds)
                elapsed += seconds

            ns["time"] = types.SimpleNamespace(monotonic=lambda: elapsed, sleep=sleep)
            ns["_cache_metas"] = lambda key, entries: cached.append(list(entries))

            def get(url, params=None, **kwargs):
                requests.append((url, params))
                row = next(rows)
                return row.get("data") if row["status"] == 200 else None

            @contextmanager
            def stream(url, params=None, **kwargs):
                requests.append((url, params))
                row = next(rows)
                if row["status"] == 0:
                    raise TransportError("interrupted")
                headers = {"retry-after": row["retry_after"]} if "retry_after" in row else {}
                yield types.SimpleNamespace(status_code=row["status"], headers=headers,
                                            iter_bytes=lambda **kw: [archive.getvalue()])

            if kind == "catalog":
                source._get_json = get
                result = source._load_catalog_index(case["max_items"])
                assert [m.identifier for m in result] == case["slugs"], case["id"]
                assert bool(cached) == (case["stop"] == "exhausted"), case["id"]
            else:
                ns["_guarded_http_stream"] = stream
                result = source._download_zip("research", "v1")
                assert bool(result) == case["success"], case["id"]
            assert len(requests) == len(case["rows"]), (case["id"], requests)
            assert delays == case["delays"], (case["id"], delays)
            assert next(rows, None) is None, case["id"]
        print(f"Pinned Hermes ClawHub: {len(histories)} {kind} retry histories passed")


if __name__ == "__main__":
    main()
