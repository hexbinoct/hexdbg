# The linux-x64 row of the ROADMAP §6.4 matrix, as an image we build once.
#
# Built by `python tools/ci_local.py --docker`. The repo is NOT copied in: the container
# clones it from a read-only mount at run time, so the fetch steps (`get_netcoredbg.py`,
# `get_sharpdbg.py`) run against a checkout that has never been built in. That is the one
# thing a developer box structurally cannot verify, and the only part of the hosted matrix
# genuinely worth replacing.
#
# The build context is `tools/` and nothing from it is used; it is passed only because
# docker requires one.

FROM mcr.microsoft.com/dotnet/sdk:10.0

# python3 for the harness, git for the clone, and the .NET 9 *runtime* for the net9.0 arm.
# Without that runtime the arm reports unavailable rather than failing -- a thinner run
# that still looks green, which CLAUDE.md calls out as the trap here.
RUN apt-get update \
 && apt-get install -y --no-install-recommends python3 python-is-python3 git ca-certificates curl \
        build-essential unzip \
 && rm -rf /var/lib/apt/lists/*

# The third arm. hexdbg is Rust, and needs a C linker (build-essential above) and dbgshim,
# which stopped shipping inside the runtime after .NET 6 and comes from the NuGet package
# for the container's own architecture -- linux-arm64 on the M4, linux-x64 on the office
# box (`icordebug::shim::locate` reads HEXDBG_DBGSHIM first). Without these the hexdbg arm
# is unavailable and the runner marks every scenario that carries it unavailable, which
# left this row covering 14 of 32 scenarios on its first run (2026-09-02).
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --no-modify-path
ENV PATH="/root/.cargo/bin:${PATH}"
ARG DBGSHIM_VERSION=9.0.661903
RUN set -e; \
    case "$(uname -m)" in aarch64|arm64) RID=linux-arm64 ;; *) RID=linux-x64 ;; esac; \
    curl -sSL -o /tmp/dbgshim.nupkg "https://www.nuget.org/api/v2/package/Microsoft.Diagnostics.DbgShim.$RID/$DBGSHIM_VERSION"; \
    mkdir -p /opt/dbgshim; \
    unzip -o -j /tmp/dbgshim.nupkg "runtimes/$RID/native/libdbgshim.so" -d /opt/dbgshim; \
    rm /tmp/dbgshim.nupkg
ENV HEXDBG_DBGSHIM=/opt/dbgshim/libdbgshim.so

# The .NET 9 runtime runs the corpus's net9.0 arm. The .NET 11 SDK is for sharpdbg alone
# (upstream targets .NET 11 since 2026-11-06; its own global.json asks for it), and the
# repo's global.json keeps every other build on the image's .NET 10 SDK. Added 2026-12-10
# with the re-pin; this image has not been rebuilt since.
RUN curl -sSL https://dot.net/v1/dotnet-install.sh -o /tmp/dotnet-install.sh \
 && bash /tmp/dotnet-install.sh --channel 9.0 --runtime dotnet --install-dir /usr/share/dotnet \
 && bash /tmp/dotnet-install.sh --channel 11.0 --install-dir /usr/share/dotnet \
 && rm /tmp/dotnet-install.sh

# The suite launches debuggees and drives them over DAP; keep the SDK quiet and offline-ish
# so a first run does not spend a minute on telemetry and welcome text.
ENV DOTNET_CLI_TELEMETRY_OPTOUT=1 \
    DOTNET_NOLOGO=1 \
    DOTNET_SKIP_FIRST_TIME_EXPERIENCE=1

WORKDIR /work
