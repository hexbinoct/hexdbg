"""Evaluations that make calls in the program, timed at an ASP.NET controller stop: a stand-in
for bench_project.py's Jellyfin when Jellyfin is not at hand.

    python difftest/tools/bench_web.py [--arms hexdbg,netcoredbg,sharpdbg] [--reps 7] [--ctx repl]
                                       [--hexdbg LABEL=PATH ...] [--expr EXPR ...]

`--steps` times eight step-overs through an async action (three awaits) instead.

Builds `tools/bench_web/` (net10.0, ASP.NET; needs the ASP.NET Core 10 runtime), launches it
under each arm with a breakpoint in `SystemController.GetInfo`, requests `/System/Info` on
port 8097 (nothing else may listen there) and, at the stop, times each expression `--reps`
times (median and min, ms) with its answer. `--hexdbg` twice or more compares hexdbg builds.
Set `HEXDBG_TRACE=FILE` to get hexdbg's timestamped trace of each replay round and call made.

Why it exists (2026-11-02, linux-x64): Jellyfin measured a call made in the program at ~3x the
oracles, and the corpus did not show it -- the same `Environment.MachineName` cost 4 ms at a
corpus stop and 23 ms here, because what the evaluator did per call grew with the number of
loaded modules and the size of the types it met. Under callgrind (`valgrind --tool=callgrind
--instr-atstart=no`, then `callgrind_control -i on` at the stop) this app found the scans
EVALUATOR.md's "Speed on a real application" entry records.
"""
import argparse, os, statistics, subprocess, sys, threading, time, urllib.request
REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.join(REPO, "difftest"))
from difftest import adapters
from difftest.dapclient import DapClient

APP = os.path.join(REPO, "difftest", "tools", "bench_web")
URL = "http://127.0.0.1:8097/System/Info"
STEPS_URL = "http://127.0.0.1:8097/System/Steps"
EXPRESSIONS = [
    "_appHost.HttpPort",                      # an interface getter through IConfiguration
    "_appHost.FriendlyName",                  # a getter calling native code (gethostname)
    "_appHost.ApplicationVersion.Major",
    "Request.Path.Value",                     # an inherited ControllerBase getter, then a struct's
    "HttpContext.Request.Headers.Count",
    "Request.Headers.Any()",                  # LINQ, no lambda
    "Request.Headers.First().Key",
    "Environment.MachineName",                # one call into native code, nothing else
]

def line_of(path, marker):
    for i, l in enumerate(open(path), 1):
        if marker in l:
            return i
    raise KeyError(marker)

def stopped_in(ad, marker, url):
    """A session stopped at `// BREAK: <marker>`, reached by requesting `url`."""
    src = os.path.join(APP, "Program.cs"); dll = os.path.join(APP, "bin", "Debug", "net10.0", "WebApp.dll")
    c = DapClient(ad.argv())
    c.body(c.request("initialize", ad.initialize_args()))
    q = c.request_async("launch", ad.launch_args(dll, APP, {"name": "bench_web"}))
    c.wait_event("initialized", timeout=60)
    c.request("setBreakpoints", {"source": {"path": src}, "breakpoints": [{"line": line_of(src, f"BREAK: {marker}")}]})
    c.request("configurationDone"); c.await_response(q, "launch", 60)
    def hit():
        for _ in range(300):
            try:
                urllib.request.urlopen(url, timeout=120).read(); return
            except Exception:
                time.sleep(0.2)
    threading.Thread(target=hit, daemon=True).start()
    return c, c.wait_event("stopped", timeout=120)["body"]["threadId"]

def steps(ad, count=8):
    """Step-overs through the async `GetSteps` (three awaits), each timed with the top frame
    VS Code asks for; ms and the line each landed on."""
    c, tid = stopped_in(ad, "steps", STEPS_URL)
    c.request("setBreakpoints", {"source": {"path": os.path.join(APP, "Program.cs")}, "breakpoints": []})
    out = []
    for _ in range(count):
        t = time.perf_counter()
        c.request("next", {"threadId": tid})
        ev = c.wait_event("stopped", timeout=60)["body"]
        tid = ev.get("threadId", tid)
        top = c.body(c.request("stackTrace", {"threadId": tid, "startFrame": 0, "levels": 1}))["stackFrames"][0]
        out.append((round((time.perf_counter() - t) * 1000, 2), top.get("line")))
    c.request("disconnect", {"terminateDebuggee": True}, required=False); c.close()
    time.sleep(1)
    return out

def session(ad, exprs, reps, ctx):
    c, tid = stopped_in(ad, "controller", URL)
    frames = c.body(c.request("stackTrace", {"threadId": tid, "startFrame": 0}))["stackFrames"]
    out = {"frames": len(frames)}
    for e in exprs:
        xs, resp = [], None
        for _ in range(reps):
            t = time.perf_counter()
            resp = c.request("evaluate", {"expression": e, "frameId": frames[0]["id"], "context": ctx}, required=False)
            xs.append(time.perf_counter() - t)
        body = resp.get("body") or {}
        out[e] = {"ms": round(statistics.median(xs) * 1000, 2), "min": round(min(xs) * 1000, 2), "ok": bool(resp.get("success")),
                  "answer": (body.get("result") or resp.get("message") or "")[:60]}
    c.request("disconnect", {"terminateDebuggee": True}, required=False); c.close()
    time.sleep(1)  # the port
    return out

def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--arms", default="hexdbg,netcoredbg")
    ap.add_argument("--reps", type=int, default=7)
    ap.add_argument("--ctx", default="repl", help="evaluate context (repl makes calls under hexdbg's default onRequest)")
    ap.add_argument("--hexdbg", action="append", metavar="[LABEL=]PATH")
    ap.add_argument("--expr", action="append", help="time these instead of the built-in list")
    ap.add_argument("--steps", action="store_true", help="time step-overs through an async action instead")
    args = ap.parse_args()
    subprocess.run(["dotnet", "build", APP, "-v", "q", "--nologo"], check=True, capture_output=True)
    arms = []
    for name in args.arms.split(","):
        if name == "hexdbg":
            for spec in args.hexdbg or [""]:
                label, _, path = spec.rpartition("=")
                arms.append((label or "hexdbg", adapters.HexDbg(path or None)))
        else:
            ad = {"netcoredbg": adapters.NetCoreDbg, "sharpdbg": adapters.SharpDbg}[name]()
            arms.append((name, ad))
    if args.steps:
        for label, ad in arms:
            why = ad.available()
            if why:
                print(f"{label}: {why}"); continue
            taken = steps(ad)
            print(f"{label:12s} median {statistics.median(ms for ms, _ in taken)} ms; " + ", ".join(f"{ms}->{line}" for ms, line in taken))
        return
    exprs = args.expr or EXPRESSIONS
    results = {}
    for label, ad in arms:
        why = ad.available()
        results[label] = {"unavailable": why} if why else session(ad, exprs, args.reps, args.ctx)
    labels = list(results)
    print(f"{args.reps} round trips each, `{args.ctx}` context; ms: median (min)")
    print("| | " + " | ".join(labels) + " |\n|---|" + "---:|" * len(labels))
    for e in exprs:
        cells = []
        for l in labels:
            r = results[l].get(e)
            cells.append(results[l].get("unavailable", "?") if r is None else f"{r['ms']} ({r['min']})" + ("" if r["ok"] else " refused"))
        print(f"| `{e}` | " + " | ".join(cells) + " |")
    for l in labels:
        for e in exprs:
            r = results[l].get(e)
            if r:
                print(f"  {l:12s} {e}: {r['answer']}")

if __name__ == "__main__":
    main()
