"""Strip everything from a capture that two correct debuggers may legitimately disagree
about, so that what remains is only what a divergence would mean something about.

This is the most opinionated file in the harness, and the easiest place to hide a bug: a
rule that is too aggressive silently erases real divergences. Every rule here should be
justifiable as "no correct debugger is obliged to match this", and nothing more.
"""

from __future__ import annotations

import re
from typing import Any

# Handles and ids are allocation-order artefacts, not answers.
VOLATILE_KEYS = {"variablesReference", "id", "frameId", "threadId", "seq", "request_seq"}

# 0x-prefixed addresses and CLR object handles inside rendered values.
ADDRESS = re.compile(r"0x[0-9A-Fa-f]{4,16}")
# Some engines render an object as {Type} and others as Type; that is a presentation
# difference worth *seeing*, so it is deliberately NOT normalised away here.


def normalize(value: Any, target: str | None = None) -> Any:
    """Recursively normalise a capture for comparison."""
    if isinstance(value, dict):
        return {
            k: normalize(v, target)
            for k, v in value.items()
            if k not in VOLATILE_KEYS and v is not None
        }
    if isinstance(value, list):
        return [normalize(v, target) for v in value]
    if isinstance(value, str):
        return _normalize_string(value, target)
    return value


def _normalize_string(text: str, target: str | None) -> str:
    text = ADDRESS.sub("0xADDR", text)
    # The target framework appears in output paths (bin/Debug/net10.0/...). Diffing the
    # same scenario across runtimes is a supported axis, so the moniker must not make
    # every path differ on its own.
    text = re.sub(r"net\d+\.\d+", "netX.0", text)
    text = text.replace("\\", "/")
    # Absolute paths differ per machine and per target; keep the file name, which is the
    # part a divergence could actually be about.
    if "/" in text and re.search(r"\.(cs|dll|exe|pdb)$", text):
        text = text.rsplit("/", 1)[-1]
    return text


def capture_key(capture: dict) -> dict:
    """The comparable part of a capture: everything except who produced it."""
    out = dict(capture)
    for field in ("adapter", "target", "log_tail"):
        out.pop(field, None)
    return out
