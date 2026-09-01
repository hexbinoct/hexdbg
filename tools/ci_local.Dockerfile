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
 && rm -rf /var/lib/apt/lists/*

RUN curl -sSL https://dot.net/v1/dotnet-install.sh -o /tmp/dotnet-install.sh \
 && bash /tmp/dotnet-install.sh --channel 9.0 --runtime dotnet --install-dir /usr/share/dotnet \
 && rm /tmp/dotnet-install.sh

# The suite launches debuggees and drives them over DAP; keep the SDK quiet and offline-ish
# so a first run does not spend a minute on telemetry and welcome text.
ENV DOTNET_CLI_TELEMETRY_OPTOUT=1 \
    DOTNET_NOLOGO=1 \
    DOTNET_SKIP_FIRST_TIME_EXPERIENCE=1

WORKDIR /work
