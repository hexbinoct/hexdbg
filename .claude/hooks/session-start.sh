#!/bin/bash
# Claude Code cloud sessions only: puts back what CLAUDE.md lists under "Fetched, not
# committed", so difftest and vscode-smoke run in a fresh container. Idempotent: each step
# is skipped when its result is already there, so a resumed session pays for nothing.
#
# The container is linux-x64 (Ubuntu 24.04). Its .NET is pinned here, not taken from the
# channel, because the runtime patch decides what CoreLib the debuggee executes and an
# unpinned install would move every capture the first time Microsoft ships a patch. This
# box reads its own runtime source (10.0.13) with --version, the way CLAUDE.md says the
# other three boxes do; it does not touch tools/runtime_pin.py.
set -euo pipefail

if [ "${CLAUDE_CODE_REMOTE:-}" != "true" ]; then
  exit 0
fi

ROOT="${CLAUDE_PROJECT_DIR:-$(cd "$(dirname "$0")/../.." && pwd)}"
cd "$ROOT"

DOTNET_SDK=10.0.402        # carries runtime 10.0.13
DOTNET9_RUNTIME=9.0.21     # the corpus's net9.0 arm
DOTNET11_SDK=11.0.101      # sharpdbg only: upstream targets .NET 11 since 2026-11-06
BOX_RUNTIME=10.0.13
DOTNET_DIR=/root/.dotnet

export DOTNET_ROOT="$DOTNET_DIR" DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1
export PATH="$PATH:$DOTNET_DIR:$DOTNET_DIR/tools"
{
  echo "export DOTNET_ROOT=$DOTNET_DIR"
  echo "export DOTNET_CLI_TELEMETRY_OPTOUT=1"
  echo "export DOTNET_NOLOGO=1"
  echo "export PATH=\"\$PATH:$DOTNET_DIR:$DOTNET_DIR/tools\""
} >> "${CLAUDE_ENV_FILE:-/dev/null}"

step() { echo "== $*" >&2; }

# .NET 10 SDK and the .NET 9 runtime.
if [ ! -d "$DOTNET_DIR/sdk/$DOTNET_SDK" ] || [ ! -d "$DOTNET_DIR/shared/Microsoft.NETCore.App/$DOTNET9_RUNTIME" ]; then
  step "installing .NET SDK $DOTNET_SDK and runtime $DOTNET9_RUNTIME"
  installer=$(mktemp)
  curl -sSL https://dot.net/v1/dotnet-install.sh -o "$installer"
  bash "$installer" --version "$DOTNET_SDK" --install-dir "$DOTNET_DIR" >&2
  bash "$installer" --runtime dotnet --version "$DOTNET9_RUNTIME" --install-dir "$DOTNET_DIR" >&2
  rm -f "$installer"
fi
# The .NET 11 SDK, beside the .NET 10 one, for building and running sharpdbg and nothing
# else: the repo's global.json keeps every other build on the .NET 10 SDK, and a net10.0
# debuggee does not roll forward to the 11 runtime.
if [ ! -d "$DOTNET_DIR/sdk/$DOTNET11_SDK" ]; then
  step "installing .NET SDK $DOTNET11_SDK (for sharpdbg)"
  installer=$(mktemp)
  curl -sSL https://dot.net/v1/dotnet-install.sh -o "$installer"
  bash "$installer" --version "$DOTNET11_SDK" --install-dir "$DOTNET_DIR" >&2
  rm -f "$installer"
fi
ln -sf "$DOTNET_DIR/dotnet" /usr/local/bin/dotnet

# netcoredbg, the first oracle. tools/get_netcoredbg.py lists releases through the GitHub
# API, which this container's proxy refuses; the release download itself is allowed, so
# fetch the same pinned asset by its URL.
if [ ! -x tools/netcoredbg/netcoredbg/netcoredbg ]; then
  baseline=$(sed -n 's/^BASELINE = "\([^"]*\)".*/\1/p' tools/get_netcoredbg.py)
  case "$(uname -m)" in aarch64|arm64) asset=linux-arm64 ;; *) asset=linux-amd64 ;; esac
  step "fetching netcoredbg $baseline ($asset)"
  mkdir -p tools/netcoredbg
  curl -sSL -o tools/netcoredbg/nc.tar.gz \
    "https://github.com/Samsung/netcoredbg/releases/download/$baseline/netcoredbg-$asset.tar.gz"
  python3 -c "import sys, tarfile; tarfile.open(sys.argv[1]).extractall(sys.argv[2], filter='data')" \
    tools/netcoredbg/nc.tar.gz tools/netcoredbg
  rm -f tools/netcoredbg/nc.tar.gz
fi

# sharpdbg, the second oracle; the tool is idempotent and checks out its own pin.
step "sharpdbg at its pin"
python3 tools/get_sharpdbg.py >&2

# netcoredbg's source, for the porter.
if [ ! -d refs/netcoredbg/.git ]; then
  step "cloning netcoredbg source"
  git clone --quiet --depth 1 https://github.com/Samsung/netcoredbg.git refs/netcoredbg
fi

# ICorDebug headers (the shared pin) and this box's own runtime source.
step "IDL headers and runtime source $BOX_RUNTIME"
python3 tools/fetch_idl.py >&2      # its pin-mismatch WARN is expected on this box
python3 tools/get_runtime_src.py --version "$BOX_RUNTIME" >&2

# The engine, release: the difftest arm prefers target/release over target/debug.
step "cargo build --release"
(cd hexdbg && cargo build --release --quiet) >&2

# vscode-smoke's node modules; the portable VS Code downloads on its first `npm test`.
if [ ! -d vscode-smoke/node_modules ]; then
  step "vscode-smoke npm install"
  (cd vscode-smoke && npm install --no-audit --no-fund --silent) >&2
fi

step "ready: difftest and vscode-smoke (run it under xvfb-run -a) can run"
