"""Run shared retry cases against hash-pinned Hermes GET and header parsing.

Pass tools/skills_hub_github.py and agent/retry_utils.py from
dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734. Only three verified functions execute;
HTTP, credentials, sleep and wall time are controlled fixtures.
"""
import __future__
import argparse
import ast
import hashlib
import json
import logging
import types
from datetime import datetime, timezone
from email.utils import parsedate_to_datetime
from pathlib import Path


def extract(path, digest, names):
    source = path.read_bytes().rstrip(b"\n")
    if hashlib.sha256(source).hexdigest() != digest:
        raise ValueError("reference source differs from pinned snapshot")
    selected = [n for n in ast.walk(ast.parse(source)) if isinstance(n, ast.FunctionDef) and n.name in names]
    if len(selected) != len(names):
        raise ValueError("reference definitions missing")
    return compile(ast.Module(body=selected, type_ignores=[]), str(path), "exec", flags=__future__.annotations.compiler_flag)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("github_source", type=Path)
    parser.add_argument("retry_source", type=Path)
    args = parser.parse_args()
    class FixedDate(datetime):
        @classmethod
        def now(cls, tz=None):
            return datetime.fromtimestamp(1_700_000_000, tz=tz)
    class TransportError(Exception):
        pass
    logger = logging.Logger("reference", level=logging.CRITICAL)
    ns = {"logger": logger, "datetime": FixedDate, "UTC": timezone.utc,
          "parsedate_to_datetime": parsedate_to_datetime, "httpx": types.SimpleNamespace(HTTPError=TransportError)}
    exec(extract(args.retry_source, "06bedffb67a2439a1b40d0a17e8638c36810a80b508dcda8c636d032cc913397", {"parse_retry_after_seconds"}), ns)
    exec(extract(args.github_source, "104a08e499fcfe660fbf670aa27a47a714ce8b8ea372f8b0c728eb91d3cab097", {"_github_get", "_is_rate_limit_response"}), ns)
    path = Path(__file__).resolve().parents[1] / "crates/kirin-skill-github/tests/fixtures/hermes_github_retry.json"
    cases = json.loads(path.read_text())
    for case in cases:
        calls, waits = [], []
        def get(url, **kwargs):
            calls.append((url, kwargs))
            row = case["responses"][len(calls) - 1]
            if row["status"] == 0:
                raise TransportError("fixture")
            return types.SimpleNamespace(status_code=row["status"], headers=row["headers"])
        ns["hub"] = lambda: types.SimpleNamespace(_skills_hub_http_get=get)
        ns["time"] = types.SimpleNamespace(time=lambda: 1_700_000_000, sleep=waits.append)
        source = types.SimpleNamespace(auth=types.SimpleNamespace(get_headers=lambda: {}))
        response = ns["_github_get"](source, "https://api.github.com/repos/owner/repo/git/trees/" + "a" * 40, params={"recursive": "1"})
        observed = {"waits": waits, "status": response.status_code if response else 0, "attempts": len(calls)}
        assert observed == case["hermes"], (case["id"], observed, case["hermes"])
        assert all(call == calls[0] for call in calls), case["id"]
    print(f"Pinned Hermes GitHub retries: {len(cases)} shared cases passed")


if __name__ == "__main__":
    main()
