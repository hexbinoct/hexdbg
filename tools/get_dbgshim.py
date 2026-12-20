#!/usr/bin/env python3
"""Fetch dbgshim, the runtime's debugger shim, which hexdbg needs and does not ship in source.

dbgshim stopped shipping with the shared runtime after .NET 6. It is the NuGet package
`Microsoft.Diagnostics.DbgShim.<rid>` (dotnet/diagnostics, MIT). This downloads the pinned
version for this machine (or --rid), checks it against the pinned SHA-512, and unpacks it into
the NuGet package cache exactly where `dotnet restore` would put it
(~/.nuget/packages/microsoft.diagnostics.dbgshim.<rid>/<version>/). That is where hexdbg looks
(hexdbg/crates/icordebug/src/shim.rs) and where `npm run package` in vscode-extension/ takes
it from, so nothing needs setting afterwards.

    python tools/get_dbgshim.py              # this machine's
    python tools/get_dbgshim.py --rid win-x64
    python tools/get_dbgshim.py --dest DIR   # also copy the library into DIR (beside hexdbg)

Standard library only; needs nothing but Python 3.8+ and the network.

The pin is the version every hexdbg test has run with on all three systems: 9.0.661903 drives
.NET 9 and .NET 10 programs. 10.0.750501 also exists; it has not been through the harness.
"""

import argparse
import base64
import hashlib
import platform
import os
import shutil
import ssl
import sys
import tempfile
import urllib.request
import zipfile
from pathlib import Path

VERSION = "9.0.661903"

# Base64 SHA-512 of each .nupkg, as NuGet records it in `<id>.<version>.nupkg.sha512`.
SHA512 = {
    "win-x64": "nUTMGJSXPQo+nHHoTfulKV52wixeWC6xBTch2HJq1w2Vpv41OjW/8RkH+54H9q6xWqJvjmdTaCID5Pu+cpaVvg==",
    "win-arm64": "LuAnKwd7YW/VsujN9Z/CwhpLarfjcjI62FyqzbrtNoK9Wt67MLJei7uqxz0R//8MoZZybjwqDwpp3ByUqCq59w==",
    "osx-x64": "lXku+8HkivNJRcF2HonZUcXuL5eMje8DSnGBi9BqdyLl6hgupcW29/jNS1FPNRFVOd9HmMi2KwGJK4CVwezxAg==",
    "osx-arm64": "rAsHeYYwNdaW4ZXggx0zzhY9W8xTgcOY7n1vKxEbLcBvKdq+lZHXY8UFYn6tpvn7ayoITmjN80KvZAWrHhH91w==",
    "linux-x64": "azQCw0NrAol31BETNmZrZRZluqjGwuRCL8fZh7XxHie44ZEIzo6ojwDdLt3jKxD6YQyUYa6ez62C6Rs/YxuLmQ==",
    "linux-arm64": "d/zgJ7K5f7JmxuUwAf6JRGkBUjNtlDbvAaiD0GwuKgtwfjsq5LNG52VWu/UHpAav6Ub1L8Wu8OdK4Bf+XRMSfw==",
}

LIBRARY = {"win": "dbgshim.dll", "osx": "libdbgshim.dylib", "linux": "libdbgshim.so"}


def ssl_context():
    """A verifying context, on a Python whose default trust store may be empty.

    The python.org macOS builds load no CA roots until "Install Certificates.command" is run,
    so every HTTPS fetch fails with CERTIFICATE_VERIFY_FAILED (get_netcoredbg.py, same fix).
    Use certifi if it is there, else the system bundle. Never an unverified context.
    """
    context = ssl.create_default_context()
    if context.get_ca_certs():
        return context
    try:
        import certifi

        context.load_verify_locations(certifi.where())
        return context
    except ImportError:
        pass
    if os.path.isfile("/etc/ssl/cert.pem"):
        context.load_verify_locations("/etc/ssl/cert.pem")
        return context
    sys.exit("no CA roots available to verify the download; `pip install certifi`")


def host_rid():
    system = {"Windows": "win", "Darwin": "osx", "Linux": "linux"}.get(platform.system())
    machine = platform.machine().lower()
    arch = {"x86_64": "x64", "amd64": "x64", "arm64": "arm64", "aarch64": "arm64"}.get(machine)
    if not system or not arch:
        sys.exit(f"no dbgshim for {platform.system()} {platform.machine()}; pass --rid")
    return f"{system}-{arch}"


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--rid", choices=sorted(SHA512), help="default: this machine's")
    ap.add_argument("--dest", type=Path, help="also copy the library into this directory")
    args = ap.parse_args()

    rid = args.rid or host_rid()
    package = f"microsoft.diagnostics.dbgshim.{rid}"
    library = LIBRARY[rid.split("-")[0]]
    home = Path.home() / ".nuget" / "packages" / package / VERSION
    target = home / "runtimes" / rid / "native" / library

    if target.is_file():
        print(f"dbgshim {VERSION} for {rid} is already in the NuGet cache: {target}")
    else:
        url = f"https://api.nuget.org/v3-flatcontainer/{package}/{VERSION}/{package}.{VERSION}.nupkg"
        print(f"downloading {url}")
        with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "hexdbg-get-dbgshim"}), timeout=120, context=ssl_context()) as r:
            data = r.read()
        digest = base64.b64encode(hashlib.sha512(data).digest()).decode()
        if digest != SHA512[rid]:
            sys.exit(f"SHA-512 mismatch for {package} {VERSION}: got {digest}, pinned {SHA512[rid]}; nothing written")

        # Unpack beside the cache and move into place, so an interrupted run leaves nothing
        # half-written for hexdbg to find.
        home.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=home.parent) as tmp:
            stage = Path(tmp) / VERSION
            stage.mkdir()
            nupkg = stage / f"{package}.{VERSION}.nupkg"
            nupkg.write_bytes(data)
            with zipfile.ZipFile(nupkg) as z:
                for name in z.namelist():
                    # What NuGet itself leaves out when it extracts a package.
                    if name.startswith(("_rels/", "package/")) or name == "[Content_Types].xml" or name.endswith("/"):
                        continue
                    out = (stage / name).resolve()
                    if stage.resolve() not in out.parents:
                        sys.exit(f"refusing a path outside the package: {name}")
                    out.parent.mkdir(parents=True, exist_ok=True)
                    out.write_bytes(z.read(name))
            # NuGet names the nuspec by the lower-case id; and the .sha512 file is what marks a
            # package as installed. NuGet's own .nupkg.metadata carries a content hash computed
            # without the signature, which this does not try to reproduce, so it is not written.
            for nuspec in stage.glob("*.nuspec"):
                nuspec.rename(stage / f"{package}.nuspec")
            (stage / f"{package}.{VERSION}.nupkg.sha512").write_text(digest)
            if not (stage / "runtimes" / rid / "native" / library).is_file():
                sys.exit(f"the package has no runtimes/{rid}/native/{library}; nothing written")
            if home.exists():
                shutil.rmtree(home)
            stage.rename(home)
        print(f"dbgshim {VERSION} for {rid}: {target}")

    if args.dest:
        args.dest.mkdir(parents=True, exist_ok=True)
        shutil.copy2(target, args.dest / library)
        print(f"copied to {args.dest / library}")


if __name__ == "__main__":
    main()
