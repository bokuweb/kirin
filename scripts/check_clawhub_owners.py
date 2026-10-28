"""Compare owner lookup histories with actual hash-pinned Hermes retry methods.

Arguments: tools/skills_hub_clawhub.py, tools/skills_hub_models.py and
agent/retry_utils.py from dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734.
Only HTTP and clock boundaries are substituted; payload parsing/retries are upstream.
"""
import argparse
import json
import logging
import re
import sys
import types
from abc import ABC, abstractmethod
from dataclasses import dataclass, field
from datetime import datetime, timezone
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
    module = types.ModuleType("pinned_clawhub_owners")
    sys.modules[module.__name__] = module
    ns = vars(module)
    ns.update(dict(ABC=ABC, abstractmethod=abstractmethod, dataclass=dataclass,
                   field=field, json=json, re=re, datetime=datetime, UTC=timezone.utc,
                   parsedate_to_datetime=parsedate_to_datetime,
                   _get_json=lambda *a, **kw: None,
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
                       "crates/kirin-skill-http/tests/fixtures/hermes_clawhub_owners.json").read_text())
    for case in cases:
        rows = iter(case["rows"])
        requests, delays = [], []

        def get(url, **kwargs):
            requests.append((url, kwargs))
            row = next(rows)
            if row["status"] == 0:
                raise TransportError("interrupted")

            def payload():
                if row.get("malformed"):
                    raise ValueError("malformed JSON")
                return row.get("data")

            headers = {"retry-after": row["retry_after"]} if "retry_after" in row else {}
            return types.SimpleNamespace(status_code=row["status"], headers=headers, json=payload)

        ns["hub"] = lambda: types.SimpleNamespace(_skills_hub_http_get=get)
        ns["time"] = types.SimpleNamespace(sleep=delays.append)
        result = ns["ClawHubSource"]()._fetch_owner_handle("research")
        assert result == case["owner"], (case["id"], result)
        assert delays == case["delays"], (case["id"], delays)
        assert len(requests) == len(case["rows"]), (case["id"], requests)
        assert all(url.endswith("/skills/research") and kwargs == {"timeout": 20}
                   for url, kwargs in requests), (case["id"], requests)
        assert next(rows, None) is None, case["id"]
    print(f"Pinned Hermes ClawHub: {len(cases)} owner retry histories passed")
    batches = json.loads((Path(__file__).resolve().parents[1] /
                         "crates/kirin-skill-http/tests/fixtures/hermes_clawhub_owner_batches.json").read_text())

    # Execute the actual batch method with a deterministic single-worker
    # executor boundary. This proves sequential completion/cutoff semantics;
    # the Rust HTTP tests separately verify real overlapping requests.
    class Future:
        def __init__(self, fn, arg):
            self.fn, self.arg = fn, arg

        def result(self):
            return self.fn(self.arg)

        def cancel(self):
            return True

    class Pool:
        def __init__(self, max_workers):
            assert max_workers == 1

        def __enter__(self):
            return self

        def __exit__(self, *args):
            pass

        def submit(self, fn, arg):
            return Future(fn, arg)

    from unittest.mock import patch
    executor = types.ModuleType("concurrent.futures")
    executor.ThreadPoolExecutor = Pool
    executor.as_completed = iter
    for case in batches:
        requests = []
        metas = [ns["SkillMeta"](name=f"skill-{i}", description="", source="clawhub",
                                identifier=f"skill-{i}", trust_level="community",
                                extra={"owner": "known"} if i in case["known"] else {})
                 for i in range(case["count"])]

        def get(url, **kwargs):
            requests.append(url)
            i = int(url.rsplit("-", 1)[1])
            success = i in case["success"]
            return types.SimpleNamespace(status_code=200 if success else 404, headers={},
                                         json=lambda: {"owner": "alice"} if success else {})

        ns["hub"] = lambda: types.SimpleNamespace(_skills_hub_http_get=get)
        ns["time"] = types.SimpleNamespace(monotonic=lambda: 0, sleep=lambda seconds: None)
        with patch.dict(sys.modules, {"concurrent.futures": executor}):
            enriched = ns["ClawHubSource"]().enrich_owners(metas, max_workers=1)
        assert enriched == case["enriched"], (case["id"], enriched)
        assert len(requests) == case["processed"], (case["id"], requests)
        for i, meta in enumerate(metas):
            expected = "known" if i in case["known"] else "alice" if i in case["success"] else None
            assert meta.extra.get("owner") == expected, (case["id"], i, meta.extra)
    print(f"Pinned Hermes ClawHub: {len(batches)} single-worker owner batch histories passed")


if __name__ == "__main__":
    main()
