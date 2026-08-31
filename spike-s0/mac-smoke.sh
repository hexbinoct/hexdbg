#!/usr/bin/env bash
# S0 Rust arm — macOS / Apple silicon smoke test.
#
# WHY THIS RUN EXISTS
# Every ICorDebug vtable, thunk and managed-callback in src/harness-rust/ has so far only
# executed on x86-64. On AArch64 `extern "system"` is AAPCS64, and the four
# ICorDebugManagedCallback vtables that mscordbi calls *into* are exactly where an ABI
# mismatch would land. This run is the only way to find out. It also walks straight into
# ROADMAP 6.5 (macOS signing / entitlements), which gates that whole platform.
#
# A permission failure here is a RESULT, not a broken script. Report it either way.
#
# USAGE
#   chmod +x mac-smoke.sh && ./mac-smoke.sh
#
# Run it from inside the spike-s0 folder. No git remote is needed — a plain copy of the
# folder works. Everything it downloads goes under src/harness-rust/target/.

set -u

DBGSHIM_VERSION="9.0.661903"
DEPTH=9
ITERATIONS=25
DELAY_MS=3000
RESULT="mac-smoke-result.txt"

say()  { printf '%s\n' "$*" | tee -a "$RESULT"; }
step() { printf '\n=== %s ===\n' "$*" | tee -a "$RESULT"; }

: > "$RESULT"
say "S0 Rust arm — macOS smoke test — $(date '+%Y-%m-%d %H:%M:%S')"

# ---------------------------------------------------------------- environment
step "environment"
say "uname      : $(uname -a)"
say "arch       : $(uname -m)"
if [ "$(uname -m)" != "arm64" ]; then
    say "NOTE: not arm64. The point of this run is the AArch64 ABI, so an x86-64 or"
    say "      Rosetta result does not answer the question it was written for."
fi
say "on battery : $(pmset -g batt 2>/dev/null | head -1)"

missing=0
if command -v dotnet >/dev/null 2>&1; then
    say "dotnet     : $(dotnet --version 2>/dev/null)"
    say "runtimes   :"
    dotnet --list-runtimes 2>/dev/null | grep NETCore | sed 's/^/             /' | tee -a "$RESULT"
else
    say "dotnet     : MISSING — install the .NET 10 SDK (arm64) from https://dot.net"
    missing=1
fi

if command -v cargo >/dev/null 2>&1; then
    say "cargo      : $(cargo --version)"
else
    say "cargo      : MISSING — install with:"
    say "             curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"
    missing=1
fi

if [ "$missing" -ne 0 ]; then
    say ""
    say "Stopping: install the missing tools above and re-run."
    exit 2
fi

# ---------------------------------------------------------------- dbgshim
# Not in the shared runtime since .NET 6; newest published is 9.0.x and it drives a .NET 10
# target fine (verified on Windows and Linux).
step "dbgshim (osx-arm64, $DBGSHIM_VERSION)"
SHIM_DIR="src/harness-rust/target/release"
mkdir -p "$SHIM_DIR"
if [ -f "$SHIM_DIR/libdbgshim.dylib" ]; then
    say "already present: $SHIM_DIR/libdbgshim.dylib"
else
    URL="https://www.nuget.org/api/v2/package/Microsoft.Diagnostics.DbgShim.osx-arm64/$DBGSHIM_VERSION"
    if curl -sSL -o /tmp/dbgshim.nupkg "$URL" &&
       unzip -o -j /tmp/dbgshim.nupkg 'runtimes/osx-arm64/native/libdbgshim.dylib' -d "$SHIM_DIR" >/dev/null; then
        say "fetched: $SHIM_DIR/libdbgshim.dylib"
        rm -f /tmp/dbgshim.nupkg
    else
        say "FAILED to fetch dbgshim. Report this and stop."
        exit 3
    fi
fi

# ---------------------------------------------------------------- build
step "build"
if ! dotnet build src/Debuggee -f net10.0 -c Debug -v q --nologo 2>&1 | tail -5 | tee -a "$RESULT"; then
    say "debuggee build FAILED — report the output above."
    exit 3
fi

# This is the interesting compile: the hand-rolled COM layer targeting AArch64 for the
# first time. Warnings here are worth reporting even if it succeeds.
if ! cargo build --release --manifest-path src/harness-rust/Cargo.toml 2>&1 | tail -20 | tee -a "$RESULT"; then
    say "RESULT: the Rust arm does NOT COMPILE on macOS/arm64. That is a real finding —"
    say "        report the full output above."
    exit 3
fi
say "compiled clean for $(uname -m)"

# ---------------------------------------------------------------- run
step "run"
DEBUGGEE="$PWD/src/Debuggee/bin/Debug/net10.0/Debuggee"
[ -x "$DEBUGGEE" ] || DEBUGGEE="$PWD/src/Debuggee/bin/Debug/net10.0/Debuggee.dll"
say "debuggee   : $DEBUGGEE"
say ""

./src/harness-rust/target/release/harness-rust "$DEBUGGEE" "$DEPTH" "$ITERATIONS" "$DELAY_MS" 2>&1 | tee -a "$RESULT"
STATUS=${PIPESTATUS[0]}

step "verdict"
say "exit code  : $STATUS"
say ""
say "What matters, in order:"
say "  1. checksum — MUST be 0x75D522212143DBAA, the same value Windows and Linux"
say "     produce. Identical checksum means the hand-built COM vtables are correct under"
say "     AAPCS64 and the whole arm64 question is answered yes."
say "  2. counts   — values=7669 objects=512 fields=4091 elements=3577 strings=2045,"
say "     failures=0."
say "  3. timings  — a fresh baseline for this machine ONLY. Do not compare them against"
say "     the Windows numbers: different OS, ISA and memory system, and the ratio is"
say "     already known not to be condition-invariant."
say ""
if [ "$STATUS" -ne 0 ]; then
    say "It did not complete. That is still a useful result — likely ROADMAP 6.5 territory."
    say "Things worth capturing before giving up:"
    say "  * the exact error and which call failed (the harness names the call)"
    say "  * whether it failed at attach (DebugActiveProcess) or earlier"
    say "  * as a DIAGNOSTIC ONLY, to separate a permission problem from a logic problem:"
    say "        sudo ./src/harness-rust/target/release/harness-rust \"$DEBUGGEE\" $DEPTH $ITERATIONS $DELAY_MS"
    say "    If sudo works and non-sudo does not, it is entitlements, not the port, and"
    say "    that is exactly what ROADMAP 6.5 says to find out early. Do not keep running"
    say "    it under sudo, and do not disable SIP."
fi
say ""
say "Everything above is saved in $RESULT. Send it back with:"
say "  python ~/.claude/bin/noted.py push \"S0 mac arm64 smoke\" -f $RESULT"
exit "$STATUS"
