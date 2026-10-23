"""Execute shared update decisions against hash-pinned Hermes installer functions.

Pass tools/skills_hub_install.py from dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734.
Only four verified functions are executed; adapters and lock storage are fixtures.
"""
import __future__
import argparse
import ast
import hashlib
import json
import logging
import sys
import tempfile
import types
from pathlib import Path
from unittest.mock import patch


def files(version):
    version = 0 if version == 2 else version
    return {
        "SKILL.md": f"---\nname: research\ndescription: Research\n---\nRemote {version}\r\n".encode(),
        "assets/raw.bin": bytes([0, 255, version]),
        "references/guide.txt": b"Exact reference\r\n",
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference_source", type=Path)
    args = parser.parse_args()
    source = args.reference_source.read_bytes().rstrip(b"\n")
    if hashlib.sha256(source).hexdigest() != "9891c6dc88fdc0f19e0789ba38a613a1d25e9da36ee2488cfce7c865264209fc":
        raise ValueError("reference source differs from the pinned snapshot")
    names = {"bundle_content_hash", "_source_matches", "_current_revision_or_empty", "check_for_skill_updates"}
    selected = [n for n in ast.parse(source).body if isinstance(n, ast.FunctionDef) and n.name in names]
    if len(selected) != 4:
        raise ValueError("reference update definitions are missing")
    namespace = {"hashlib": hashlib, "logger": logging.getLogger(__name__), "_SOURCE_ID_ALIASES": {"skills.sh": "skills-sh"}}
    exec(compile(ast.Module(body=selected, type_ignores=[]), str(args.reference_source), "exec", flags=__future__.annotations.compiler_flag), namespace)
    fixtures = Path(__file__).resolve().parents[1] / "crates/kirin-skill-github/tests/fixtures/hermes_skill_updates.json"
    cases = json.loads(fixtures.read_text())
    hub = types.ModuleType("tools.skills_hub")
    hub.HubLockFile = object
    search = types.ModuleType("tools.skills_hub_search")
    search.create_source_router = lambda **_: []
    with tempfile.TemporaryDirectory() as directory, patch.dict(sys.modules, {"tools.skills_hub": hub, "tools.skills_hub_search": search}):
        namespace["_resolve_lock_install_path"] = lambda *_: Path(directory)
        for case in cases:
            calls = {"probes": 0, "fetches": 0}
            class Source:
                def source_id(self):
                    return "github"
                def current_revision(self, identifier):
                    assert identifier == "owner/repo/skills/research"
                    calls["probes"] += 1
                    return f'{case["latest"]:040x}'
                def fetch(self, identifier):
                    assert identifier == "owner/repo/skills/research"
                    calls["fetches"] += 1
                    if case["fetch_failure"]:
                        raise RuntimeError("fixture acquisition failure")
                    return types.SimpleNamespace(files=files(case["latest"]))
            entry = {"name": "research", "identifier": "owner/repo/skills/research", "source": case["provider"], "install_path": directory,
                     "metadata": {"source_revision": f'{case["current"]:040x}' if case["recorded_revision"] else ""},
                     "content_hash": namespace["bundle_content_hash"](types.SimpleNamespace(files=files(case["current"])))}
            lock = types.SimpleNamespace(list_installed=lambda: [entry])
            rows = namespace["check_for_skill_updates"](lock=lock, sources=[Source()])
            assert len(rows) == 1, case["id"]
            assert rows[0]["status"] == case["status"], (case["id"], rows)
            assert calls == {"probes": case["probes"], "fetches": case["fetches"]}, (case["id"], calls)
    print(f"Pinned Hermes update functions: {len(cases)} shared cases passed")


if __name__ == "__main__":
    main()
