"""Check scanner fixtures and rules against pinned Hermes, using Python 3.11+.

Pass tools/skills_guard.py from Hermes commit
dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734. Only the hash-verified stdlib-only
scanner module is loaded; no Hermes runtime, network or package install runs.
"""
import argparse
import hashlib
import itertools
import json
from pathlib import Path
import runpy
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference_source", type=Path)
    args = parser.parse_args()
    source = args.reference_source.read_bytes().rstrip(b"\n")
    expected = "cf99bf25fcd79ad6bcc7f2af56a8774caaed40f09fe702afe28145edc93c70ab"
    if hashlib.sha256(source).hexdigest() != expected:
        raise ValueError("reference source differs from the pinned snapshot")
    reference = runpy.run_path(str(args.reference_source))
    root = Path(__file__).resolve().parents[1] / "crates/kirin-skill-guard"
    rules = json.loads((root / "src/patterns.json").read_text())
    if rules != [list(rule) for rule in reference["THREAT_PATTERNS"]]:
        raise AssertionError("embedded rules differ from the pinned reference")
    cases = json.loads((root / "tests/fixtures/hermes_guard.json").read_text())
    hit = set()
    for case in cases:
        with tempfile.TemporaryDirectory() as directory:
            for relative, content in case["files"].items():
                path = Path(directory) / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(content, encoding="utf-8")
            result = reference["scan_skill"](Path(directory), case["trust"])
        findings = sorted(
            [[f.pattern_id, f.severity, f.file, f.line] for f in result.findings],
            key=lambda x: json.dumps(x, separators=(",", ":")),
        )
        if result.verdict != case["verdict"] or findings != case["findings"]:
            raise AssertionError(f"scanner fixture {case['name']} differs: {findings!r}")
        hit.update(f[0] for f in findings)
    rule_ids = {r[1] for r in rules}
    if not rule_ids <= hit:
        raise AssertionError(f"rules without positive fixtures: {sorted(rule_ids - hit)}")
    policies = json.loads((root / "tests/fixtures/hermes_policy.json").read_text())
    expected_matrix = set(itertools.product(
        ["builtin", "trusted", "community", "agent-created"],
        ["safe", "caution", "dangerous"], [False, True],
    ))
    if {(c["trust"], c["verdict"], c["force"]) for c in policies} != expected_matrix:
        raise AssertionError("policy matrix is incomplete")
    for case in policies:
        result = reference["ScanResult"]("x", "x", case["trust"], case["verdict"])
        allowed, _ = reference["should_allow_install"](result, case["force"])
        if {True: "allow", False: "block", None: "ask"}[allowed] != case["decision"]:
            raise AssertionError(f"policy fixture differs: {case!r}")
    print(f"Pinned Hermes guard: {len(rules)} rules, {len(cases)} scans, "
          f"{len(policies)} policies passed")


if __name__ == "__main__":
    main()
