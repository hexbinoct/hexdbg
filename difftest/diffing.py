"""Structural diff plus adjudication.

ROADMAP 6.1: "Divergence is a triage item, not automatically a bug — record an
adjudication per divergence." So the harness never decides on its own that a difference is
a defect. It reports divergences, and each one is either matched to a recorded human
judgement or surfaced as untriaged. A run is green when nothing is untriaged, not when
nothing differs.
"""

from __future__ import annotations

import hashlib
import json
from pathlib import Path
from typing import Any

MISSING = object()


def _fmt(value: Any) -> str:
    if value is MISSING:
        return "<absent>"
    if isinstance(value, (dict, list)):
        return json.dumps(value, sort_keys=True)[:200]
    return repr(value)


def diff(left: Any, right: Any, path: str = "") -> list[dict]:
    """Every place two normalised captures disagree, as a flat list."""
    if isinstance(left, dict) and isinstance(right, dict):
        out = []
        for key in sorted(set(left) | set(right)):
            out += diff(left.get(key, MISSING), right.get(key, MISSING), f"{path}.{key}")
        return out

    if isinstance(left, list) and isinstance(right, list):
        out = []
        if len(left) != len(right):
            out.append(
                {
                    "path": path,
                    "kind": "length",
                    "left": f"{len(left)} items",
                    "right": f"{len(right)} items",
                }
            )
        for i in range(min(len(left), len(right))):
            out += diff(left[i], right[i], f"{path}[{i}]")
        return out

    if left is MISSING or right is MISSING or left != right:
        return [{"path": path or ".", "kind": "value", "left": _fmt(left), "right": _fmt(right)}]
    return []


def fingerprint(divergence: dict, pair: str) -> str:
    """Stable id for a divergence, so an adjudication survives re-runs.

    Keyed on the pair, the path and both values: if the values change, the old judgement
    should not silently keep applying to a different disagreement.
    """
    raw = "|".join(
        [pair, divergence["path"], divergence["kind"], divergence["left"], divergence["right"]]
    )
    return hashlib.sha256(raw.encode("utf-8")).hexdigest()[:16]


class Adjudications:
    """Recorded judgements, one per divergence fingerprint."""

    def __init__(self, path: Path):
        self.path = path
        self.entries: dict[str, dict] = {}
        if path.is_file():
            self.entries = json.loads(path.read_text(encoding="utf-8"))

    def verdict(self, key: str) -> dict | None:
        return self.entries.get(key)

    def record(self, key: str, divergence: dict, pair: str, verdict: str, note: str) -> None:
        self.entries[key] = {
            "pair": pair,
            "path": divergence["path"],
            "left": divergence["left"],
            "right": divergence["right"],
            "verdict": verdict,
            "note": note,
        }

    def save(self) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text(
            json.dumps(self.entries, indent=2, sort_keys=True) + "\n", encoding="utf-8"
        )


def triage(divergences: list[dict], pair: str, adjudications: Adjudications) -> dict:
    """Split divergences into already-judged and needing-triage."""
    judged, untriaged = [], []
    for divergence in divergences:
        key = fingerprint(divergence, pair)
        verdict = adjudications.verdict(key)
        entry = dict(divergence, key=key)
        if verdict is None:
            untriaged.append(entry)
        else:
            judged.append(dict(entry, verdict=verdict["verdict"], note=verdict.get("note", "")))
    return {"judged": judged, "untriaged": untriaged}
