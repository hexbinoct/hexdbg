"""The same operations, through the same client, on each debugger difftest knows: what each
advertises in `initialize`, and how long the common operations take. COMPARISON.md's numbers.

    python difftest/tools/bench_adapters.py [--json OUT]

Run from the repo root after `cd hexdbg && cargo build --release` and the oracles' fetch
(CLAUDE.md). Each arm is started and spoken to as difftest's adapters do it (`adapters.py`,
`dapclient.py`). Measured per arm: launch to the first breakpoint stop (corpus Basics, `probe`);
the median of 20 `stackTrace`, `scopes`+Locals `variables` and `evaluate` (watch) round trips at
that stop; the median step-over (plus the top frame VS Code asks for) inside corpus HotLoop's
loop; a conditional breakpoint `i == 9999` hit 10,000 times; the adapter process's peak RSS. The
first launch on a cold machine is slower for everyone; run twice and read the second.
"""
import argparse, json, os, statistics, subprocess, sys, time
REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.join(REPO, "difftest"))
from difftest import adapters
from difftest.dapclient import DapClient

BASICS = f"{REPO}/difftest/corpus/Basics"
HOT = f"{REPO}/difftest/corpus/HotLoop"

def line_of(path, marker):
    for i, l in enumerate(open(path), 1):
        if marker in l: return i
    raise KeyError(marker)

def rss_peak(pid):
    try:
        for l in open(f"/proc/{pid}/status"):
            if l.startswith("VmHWM:"): return int(l.split()[1]) // 1024
    except OSError: return None

def session(ad, program, cwd, bps_by_source, scenario):
    c = DapClient(ad.argv())
    t0 = time.perf_counter()
    init = c.body(c.request("initialize", ad.initialize_args()))
    q = c.request_async("launch", ad.launch_args(program, cwd, scenario))
    c.wait_event("initialized", timeout=60)
    for src, bps in bps_by_source.items():
        c.request("setBreakpoints", {"source": {"path": src}, "breakpoints": bps})
    c.request("setExceptionBreakpoints", {"filters": []}, required=False)
    c.request("configurationDone")
    c.await_response(q, "launch", 60)
    return c, init, t0

def med(xs): return round(statistics.median(xs) * 1000, 2)

def timed(f, n):
    out = []
    for _ in range(n):
        t = time.perf_counter(); f(); out.append(time.perf_counter() - t)
    return med(out)

def bench(ad):
    r = {"adapter": ad.name}
    src = f"{BASICS}/Program.cs"; dll = f"{BASICS}/bin/Debug/net10.0/Basics.dll"
    c, init, t0 = session(ad, dll, os.path.dirname(dll), {src: [{"line": line_of(src, "BREAK: probe")}]}, {"name": "bench"})
    r["capabilities"] = sorted(k for k, v in init.items() if v is True)
    stop = c.wait_event("stopped", timeout=120)["body"]
    r["launch_to_first_stop_ms"] = round((time.perf_counter() - t0) * 1000)
    tid = stop["threadId"]
    frame = c.body(c.request("stackTrace", {"threadId": tid, "startFrame": 0, "levels": 20}))["stackFrames"][0]["id"]
    r["stackTrace_ms"] = timed(lambda: c.request("stackTrace", {"threadId": tid, "startFrame": 0, "levels": 20}), 20)
    def locals_():
        sc = c.body(c.request("scopes", {"frameId": frame}))["scopes"]
        c.request("variables", {"variablesReference": sc[0]["variablesReference"]})
    r["scopes_and_locals_ms"] = timed(locals_, 20)
    for e in ["numbers[2]", "chain.Next.Name", "text.Length", "numbers.Length * 2 + 1"]:
        resp = c.request("evaluate", {"expression": e, "frameId": frame, "context": "watch"}, required=False)
        r[f"evaluate {e}"] = {"ok": resp.get("success"), "result": (resp.get("body") or {}).get("result", resp.get("message", ""))[:60],
                               "ms": timed(lambda: c.request("evaluate", {"expression": e, "frameId": frame, "context": "watch"}, required=False), 20)}
    r["adapter_peak_rss_mb_basics"] = rss_peak(c._proc.pid)
    c.request("disconnect", {"terminateDebuggee": True}, required=False); c.close()

    # Stepping: 20 step-overs inside the hot loop.
    hsrc = f"{HOT}/Program.cs"; hdll = f"{HOT}/bin/Debug/net10.0/HotLoop.dll"
    c, _, _ = session(ad, hdll, HOT, {hsrc: [{"line": line_of(hsrc, "BREAK: hot")}]}, {"name": "bench"})
    tid = c.wait_event("stopped", timeout=120)["body"]["threadId"]
    c.request("setBreakpoints", {"source": {"path": hsrc}, "breakpoints": []})
    steps = []
    for _ in range(20):
        t = time.perf_counter(); c.request("next", {"threadId": tid}); c.wait_event("stopped", timeout=60)
        c.request("stackTrace", {"threadId": tid, "startFrame": 0, "levels": 1})
        steps.append(time.perf_counter() - t)
    r["step_over_plus_top_frame_ms"] = med(steps)
    c.request("disconnect", {"terminateDebuggee": True}, required=False); c.close()

    # A conditional breakpoint hit 10,000 times, stopping on the last.
    c, _, t0 = session(ad, hdll, HOT, {hsrc: [{"line": line_of(hsrc, "BREAK: hot"), "condition": "i == 9999"}]}, {"name": "bench"})
    try:
        ev = c.wait_event(("stopped", "terminated", "exited"), timeout=300)
        r["conditional_bp_10000_hits_s"] = round(time.perf_counter() - t0, 2)
        r["conditional_bp_outcome"] = ev.get("event") + (":" + ev["body"].get("reason", "") if ev.get("event") == "stopped" else "")
    except Exception as e:
        r["conditional_bp_10000_hits_s"] = f"timeout/error: {e}"
    r["adapter_peak_rss_mb_condloop"] = rss_peak(c._proc.pid)
    c.request("disconnect", {"terminateDebuggee": True}, required=False); c.close()
    return r


def table(out):
    rows = [("launch to first stop, ms", "launch_to_first_stop_ms"), ("stackTrace, ms (median)", "stackTrace_ms"),
            ("scopes + Locals, ms (median)", "scopes_and_locals_ms"), ("step over + top frame, ms (median)", "step_over_plus_top_frame_ms"),
            ("conditional breakpoint, 10,000 hits, s", "conditional_bp_10000_hits_s"), ("adapter peak RSS at Basics, MB", "adapter_peak_rss_mb_basics"),
            ("adapter peak RSS after the 10,000 hits, MB", "adapter_peak_rss_mb_condloop")]
    names = [r["adapter"] for r in out]
    lines = ["| | " + " | ".join(names) + " |", "|---|" + "---:|" * len(names)]
    for label, key in rows:
        lines.append(f"| {label} | " + " | ".join(str(r.get(key, r.get("unavailable") or r.get("error", "?"))) for r in out) + " |")
    for e in [k for k in out[0] if k.startswith("evaluate ")]:
        lines.append(f"| `{e[9:]}`, ms (median) | " + " | ".join((f"{r[e]['ms']}" if r[e]["ok"] else f"refused ({r[e]['ms']})") if e in r else "?" for r in out) + " |")
    return "\n".join(lines)

def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--json", help="also write the raw results here")
    args = ap.parse_args()
    for project in ("Basics", "HotLoop"):
        subprocess.run(["dotnet", "build", f"{REPO}/difftest/corpus/{project}", "-f", "net10.0", "-v", "q", "--nologo"], check=True, capture_output=True)
    out = []
    for cls in [adapters.HexDbg, adapters.NetCoreDbg, adapters.SharpDbg]:
        ad = cls()
        why = ad.available()
        if why:
            out.append({"adapter": ad.name, "unavailable": why})
            continue
        try:
            out.append(bench(ad))
        except Exception as e:
            out.append({"adapter": ad.name, "error": repr(e)})
    if args.json:
        json.dump(out, open(args.json, "w"), indent=1)
    print(table(out))
    for r in out:
        print(f"\n{r['adapter']} advertises: " + ", ".join(r.get("capabilities", [])))

if __name__ == "__main__":
    main()
