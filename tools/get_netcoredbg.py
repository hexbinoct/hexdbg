"""Fetch the official netcoredbg release for the host platform.

netcoredbg is both the spike-s0 control experiment and Phase 0's first differential
oracle (ROADMAP 6.1), so *which build* is running has to be reproducible:

    python tools/get_netcoredbg.py           # the ROADMAP baseline, for this host
    python tools/get_netcoredbg.py --latest  # whatever upstream published most recently
    python tools/get_netcoredbg.py --list    # what exists for this release, and stop

Pinned to BASELINE rather than tracking `releases/latest`, because ROADMAP 3 records
findings against a named version and a moving oracle silently invalidates them. Upstream
publishes a build for every ROADMAP 0 target platform except linux-arm64-on-macOS, so the
only platform work here is choosing the right asset and making it executable.
"""
import argparse
import json
import os
import platform
import shutil
import ssl
import subprocess
import sys
import tarfile
import urllib.request
import zipfile

BASELINE = "3.2.0-1092"  # the version ROADMAP 3's baseline facts were read from
REPO = "https://api.github.com/repos/Samsung/netcoredbg"
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DEST = os.path.join(ROOT, "tools", "netcoredbg")
UA = {"User-Agent": "hexdbg-get-netcoredbg", "Accept": "application/vnd.github+json"}


def ssl_context():
    """A verifying context, on a Python whose default trust store may be empty.

    The python.org macOS framework builds ship no CA bundle wired into OpenSSL -- the
    default context loads zero roots and every HTTPS fetch dies with
    CERTIFICATE_VERIFY_FAILED until someone runs "Install Certificates.command". They do
    bundle certifi, so use it. Never fall back to an unverified context: this downloads a
    binary that is then run against a debuggee.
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
    system = "/etc/ssl/cert.pem"
    if os.path.isfile(system):
        context.load_verify_locations(system)
        return context
    sys.exit("no CA roots available to verify the download; `pip install certifi`")


def get(url, binary=False):
    request = urllib.request.Request(url, headers=UA)
    with urllib.request.urlopen(request, timeout=180, context=ssl_context()) as response:
        payload = response.read()
    return payload if binary else json.loads(payload)


def host_asset_key():
    """The substring identifying this host's asset, in upstream's naming."""
    machine = platform.machine().lower()
    arm = machine in ("arm64", "aarch64")
    if sys.platform == "win32":
        return "win64"          # upstream publishes no win-arm64 build
    if sys.platform == "darwin":
        # There is no osx-amd64 asset. Say so rather than silently fetching arm64 and
        # failing later with something that looks like a debugger bug.
        if not arm:
            sys.exit("netcoredbg publishes no macOS x86-64 build; only osx-arm64 exists")
        return "osx-arm64"
    if sys.platform.startswith("linux"):
        return "linux-arm64" if arm else "linux-amd64"
    sys.exit(f"unsupported host platform: {sys.platform}/{machine}")


def extract(archive, dest):
    if archive.endswith(".zip"):
        with zipfile.ZipFile(archive) as z:
            z.extractall(dest)
    else:
        # filter="data" refuses absolute paths and traversal; it is the default from
        # Python 3.14 and a warning before that, so pass it rather than inherit either.
        with tarfile.open(archive) as t:
            t.extractall(dest, filter="data")


def find_binary(dest):
    for root, _, files in os.walk(dest):
        for name in files:
            stem, ext = os.path.splitext(name)
            if stem.lower() == "netcoredbg" and ext.lower() in ("", ".exe"):
                return os.path.join(root, name)
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--latest", action="store_true",
                        help=f"track the newest release instead of the {BASELINE} baseline")
    parser.add_argument("--list", action="store_true",
                        help="print the release's assets and exit without downloading")
    args = parser.parse_args()

    url = f"{REPO}/releases/latest" if args.latest else f"{REPO}/releases/tags/{BASELINE}"
    release = get(url)
    print("release:", release["tag_name"], "-", release.get("name", ""))

    assets = [(a["name"], a["browser_download_url"], a["size"]) for a in release["assets"]]
    for name, _, size in assets:
        print(f"  {name}  ({size / 1e6:.1f} MB)")
    if args.list:
        return

    key = host_asset_key()
    matches = [a for a in assets if key in a[0].lower()]
    if not matches:
        sys.exit(f"no asset matching '{key}' in release {release['tag_name']}")
    name, download, size = matches[0]

    print(f"\nhost       : {sys.platform}/{platform.machine()} -> {key}")
    print(f"downloading: {name} ({size / 1e6:.1f} MB)")
    os.makedirs(DEST, exist_ok=True)
    archive = os.path.join(DEST, name)
    with open(archive, "wb") as f:
        f.write(get(download, binary=True))
    extract(archive, DEST)
    os.remove(archive)
    print("extracted to", DEST)

    binary = find_binary(DEST)
    if not binary:
        sys.exit(f"extracted, but no netcoredbg binary found under {DEST}")

    if sys.platform != "win32":
        # Release archives do not always carry the executable bit, and on macOS a file
        # downloaded over HTTP is quarantined -- Gatekeeper then kills an unsigned binary
        # with SIGKILL, which surfaces as an adapter that starts and vanishes.
        os.chmod(binary, 0o755)
        if sys.platform == "darwin" and shutil.which("xattr"):
            subprocess.run(["xattr", "-dr", "com.apple.quarantine", DEST],
                           check=False, capture_output=True)
    print("binary:", binary)


if __name__ == "__main__":
    main()
