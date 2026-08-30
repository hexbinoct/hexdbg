"""Fetch the official netcoredbg win64 release (control experiment for spike-s0)."""
import json, os, ssl, sys, urllib.request, zipfile

DEST = r"F:\ru\myprojects\Aug\hexdbgProject\tools\netcoredbg"
UA = {"User-Agent": "Mozilla/5.0", "Accept": "application/vnd.github+json"}

def get(url, binary=False):
    r = urllib.request.urlopen(urllib.request.Request(url, headers=UA), timeout=120)
    return r.read() if binary else json.loads(r.read())

rel = get("https://api.github.com/repos/Samsung/netcoredbg/releases/latest")
print("release:", rel["tag_name"], "-", rel["name"])
assets = [(a["name"], a["browser_download_url"], a["size"]) for a in rel["assets"]]
for n, _, s in assets:
    print(f"  {n}  ({s/1e6:.1f} MB)")

win = [a for a in assets if "win64" in a[0].lower() and a[0].endswith(".zip")]
if not win:
    sys.exit("no win64 zip asset found")
name, url, size = win[0]
print(f"\ndownloading {name} ({size/1e6:.1f} MB)")
data = get(url, binary=True)

os.makedirs(DEST, exist_ok=True)
zpath = os.path.join(DEST, name)
open(zpath, "wb").write(data)
with zipfile.ZipFile(zpath) as z:
    z.extractall(DEST)
print("extracted to", DEST)
for root, _, files in os.walk(DEST):
    for f in files:
        if f.lower().startswith("netcoredbg") and f.lower().endswith(".exe"):
            print("EXE:", os.path.join(root, f))
