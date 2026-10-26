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
# A path ending in a source or build artefact, ANYWHERE in a string rather than only as
# the whole of one. Slashes only: backslashes are folded to '/' before this runs, so one
# pattern covers both platforms' spellings. Only a path that is absolute (`/`, `C:/`) or
# spelled from here (`./`, `../`) is folded: those are the machine-specific ones. A bare
# relative path -- `folder/Program.cs`, which is how the capture names a frame's file
# relative to the project -- is the program's own spelling and is kept whole, because
# a second file with the same name in another folder is exactly what it tells apart.
# Native libraries (`.so`, `.dylib`) are folded too: a DllNotFoundException's message lists
# every absolute path the loader probed, the checkout's among them (members' Getters.Loaded,
# 2026-10-26), and without the fold its judgement re-opened in every other checkout.
SOURCE_PATH = re.compile(
    r"(?<![^\s\"'(),;])(?:[A-Za-z]:/|/|\.{1,2}/)[^\s\"'(),;]*/([^\s\"'(),;/]+\.(?:cs|dll|exe|pdb|so|dylib))")
# The Linux loader's probe lines in a DllNotFoundException name a path with no extension
# too (`/x/.../bin/Debug/netX.0/hexdbg-no-such-library: cannot open shared object file`),
# under the runtime's directory and the checkout's; keep the name, as the fold above does.
NATIVE_PROBE = re.compile(
    r"(?<![^\s\"'(),;])(?:[A-Za-z]:/|/)[^\s\"'(),;:]*/([^\s\"'(),;:/]+)(?=: cannot open shared object file)")
# Some engines render an object as {Type} and others as Type; that is a presentation
# difference worth *seeing*, so it is deliberately NOT normalised away here.


def _presentation_hint(hint: Any) -> Any:
    """A `presentationHint` with its empty members dropped, and none at all if nothing is left.

    An empty list says nothing: sharpdbg sends `customUIVisualizers: []` (a vsdbg extension
    field, not DAP's) inside the hint of every answer, and an arm that sends no hint at all
    has said exactly as much. A member with content -- `attributes`, `lazy`, a visualizer
    actually offered -- is kept and compared. Recorded 2026-10-26, when the hint entered the
    capture.
    """
    if not isinstance(hint, dict):
        return hint
    kept = {k: v for k, v in hint.items() if v not in (None, [], {})}
    return kept or None


def normalize(value: Any, target: str | None = None) -> Any:
    """Recursively normalise a capture for comparison."""
    if isinstance(value, dict):
        if "presentationHint" in value:
            value = dict(value, presentationHint=_presentation_hint(value["presentationHint"]))
        # A `path` field is the scenario's own spelling of a document
        # (`./Dir/folder/../Program.cs`), recorded so the answer says what it was asked
        # under; it carries no machine and must survive the path folds below whole.
        return {
            k: (v if k == "path" else normalize(v, target))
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
    # The line-ending fold below has to run on the ESCAPED spelling first: netcoredbg
    # renders a string value with C# escapes, so its Windows `StackTrace` carries the four
    # characters `\r\n`, and the separator fold would turn that into `/r/n` before the
    # CRLF fold could see it. Found by the first real crossdiff (2026-09-05): every
    # exception string netcoredbg rendered diverged Windows-against-macOS on the escape
    # alone, while sharpdbg's, rendered with real line breaks, did not.
    text = text.replace("\\r\\n", "\\n")
    text = text.replace("\\", "/")
    # Line endings inside a rendered value are Environment.NewLine in the debuggee's
    # runtime, not a debugger's choice: the same sharpdbg renders an exception's ToString()
    # with CRLF on Windows and LF on macOS. Same class as folding the path separator above.
    text = text.replace("\r\n", "\n")
    # Absolute paths differ per machine, per checkout and per target; keep the file name,
    # which is the part a divergence could actually be about.
    #
    # This has to apply to a path *embedded* in a longer string, not only to a string that
    # is entirely a path. An exception's rendered value carries a whole stack trace --
    # "... in /Users/ab/.../Program.cs:line 55" -- and while those stayed absolute, every
    # judgement about an exception value was machine-specific: adjudicated on Windows,
    # untriaged on macOS, for a difference that is not about a debugger at all.
    text = SOURCE_PATH.sub(r"\1", text)
    text = NATIVE_PROBE.sub(r"\1", text)
    return text


def capture_key(capture: dict) -> dict:
    """The comparable part of a capture: everything except who produced it."""
    out = dict(capture)
    for field in ("adapter", "target", "log_tail"):
        out.pop(field, None)
    return out
