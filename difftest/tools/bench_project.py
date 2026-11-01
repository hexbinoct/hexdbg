"""bench_adapters.py's questions, asked of a real application instead of the corpus: Jellyfin.

    python difftest/tools/bench_project.py --jellyfin DIR --out-dir DIR [--runs 2] [--arms hexdbg,netcoredbg,sharpdbg]

`--jellyfin` is a Debug build of https://github.com/jellyfin/jellyfin (net10.0; `dotnet build
Jellyfin.Server -c Debug`), launched as `jellyfin.dll --nowebclient` with its data, cache,
config and log directories under `--out-dir/jf-data` (shared by every session, primed once
without a debugger so no arm pays for first-run database creation). It serves HTTP on 8096,
so nothing else may be listening there. Each arm is started and spoken to as difftest's
adapters do it (`adapters.py`, `dapclient.py`), with the arm's defaults (justMyCode on, hexdbg
funcEval onRequest). Run from the repo root after `cargo build --release`; on macOS put the
full dotnet first (`DOTNET_ROOT=$HOME/.dotnet PATH=$HOME/.dotnet:$PATH`).

One session per arm per run, the arm order reversed on every other run; read the last run.
Measured per session, in this order:

- launch to the first stop at `Program.StartApp`'s first statement, and the `module` events
  received by then;
- ten step-overs from there through StartApp (an async method, two awaits on the way), each
  timed with the top frame VS Code asks for, and where each landed;
- continue to the server answering `/Branding/Configuration` (core startup complete: until then
  every route but `/System/Ping` answers 503), i.e. startup under the debugger;
- `setBreakpoints` into five cold files in five Jellyfin assemblies: round trip, verified;
- `curl /System/Info/Public` to the stop in `SystemController.GetPublicSystemInfo` (set at
  launch, so it binds when Jellyfin.Api loads); at that stop: `threads`, full-depth
  `stackTrace` (frames counted) and 20-level `stackTrace`, `scopes` + Locals, `variables` on
  `this` and two of its injected fields, and `evaluate` (watch and repl) of a few expressions
  -- each the median of `--reps` round trips, with the answers kept;
- `disconnect` with terminateDebuggee, and how long the debuggee took to go.

The adapter's peak RSS is sampled (`ps`, every 100 ms) through the whole session. Every DAP
message is written to `--out-dir/daplog/<arm>_run<N>.jsonl` (or `$DIFFTEST_DAP_LOG`), one JSON
line per message as `capture.py` writes them -- the evidence for any failure in the table.
Results: `--out-dir/bench-jellyfin.json` and `bench-jellyfin.md`.
"""
import argparse, json, os, signal, statistics, subprocess, sys, threading, time
REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.join(REPO, "difftest"))
from difftest import adapters
from difftest.dapclient import DapClient, DapError

PORT = 8096
BASE = f"http://127.0.0.1:{PORT}"
# Ready means core startup has completed: until then ServerStartupMessageMiddleware answers 503
# to everything except /System/Ping, which is therefore NOT a readiness probe. A public route
# in another controller, so the probe never reaches the controller breakpoint.
READY = "/Branding/Configuration"

# (relative file, marker text, occurrence after an anchor) -> resolved to a line at start-up.
# The startup stop and the step chain: StartApp's first statement.
STARTUP = ("Jellyfin.Server/Program.cs", "_restoreFromBackup = options.RestoreArchive;")
# The controller stop: GetPublicSystemInfo's expression body (a sync action under ASP.NET's
# async invoker chain).
CONTROLLER = ("Jellyfin.Api/Controllers/SystemController.cs", "=> _systemManager.GetPublicSystemInfo(Request);")
# Cold code in five assemblies, never run by the requests made here: only the bind is asked.
COLD = [
    ("Jellyfin.Api/Controllers/SystemController.cs", "_systemManager.Restart();"),                       # Jellyfin.Api
    ("Emby.Server.Implementations/SystemManager.cs", "var virtualFolderInfos = _libraryManager"),          # Emby.Server.Implementations
    ("Jellyfin.Server.Implementations/Users/UserManager.cs", "User dbUser = null!;"),                     # Jellyfin.Server.Implementations
    ("MediaBrowser.Common/Crc32.cs", "var crc = 0xffffffff;"),                                           # MediaBrowser.Common
    ("src/Jellyfin.LiveTv/TunerHosts/HdHomerun/HdHomerunManager.cs", "var crc = Crc32.Compute(buffer.Slice(0, offset));"),  # Jellyfin.LiveTv
]
EXPRESSIONS = [
    "_appHost.HttpPort",                                    # field, then an interface property getter
    "_appHost.ApplicationVersionString",
    "_appHost.ApplicationVersion.Major",                    # a chain of getters
    "_appPaths.ProgramDataPath",
    "Request.Path.Value",                                   # inherited ControllerBase getter, then a struct's
    "HttpContext.Request.Headers.Count",                    # .Count through IHeaderDictionary
    "Request.Headers.Any()",                                # LINQ, no lambda
    'Request.Headers.Where(h => h.Key == "Host").Count()',  # LINQ with a lambda
    # The same objects reached through a field rather than ControllerBase's inherited
    # properties (which hexdbg refused on 2026-11-01), so the answering path is timed too.
    "_controllerContext.HttpContext.Request.Path.Value",
    "_controllerContext.HttpContext.Request.Headers.Count",
    "_appHost.FriendlyName",                                # a getter that calls into native code (gethostname)
    "_appHost._allConcreteTypes.Length",                    # a field of the runtime type, not the static (interface) type
]
STEPS = 10


def line_of(path, marker):
    for i, l in enumerate(open(path, encoding="utf-8"), 1):
        if marker in l:
            return i
    raise KeyError(f"{marker!r} not in {path}")


def med(xs):
    return round(statistics.median(xs) * 1000, 2) if xs else None


def timed(f):
    t = time.perf_counter(); r = f(); return r, time.perf_counter() - t


def curl(path, timeout=5):
    """HTTP status of GET path (0 when nothing answered)."""
    p = subprocess.run(["curl", "-s", "-o", "/dev/null", "-w", "%{http_code}", "-m", str(timeout), BASE + path],
                       capture_output=True, text=True)
    try:
        return int(p.stdout.strip() or 0)
    except ValueError:
        return 0


class RssSampler(threading.Thread):
    """Peak RSS of one pid, sampled with ps (macOS has no /proc VmHWM)."""
    def __init__(self, pid):
        super().__init__(daemon=True); self.pid = pid; self.peak_kb = 0; self.last_kb = 0; self._stop = threading.Event()
    def run(self):
        while not self._stop.is_set():
            out = subprocess.run(["ps", "-o", "rss=", "-p", str(self.pid)], capture_output=True, text=True).stdout.strip()
            if not out:
                return
            self.last_kb = int(out); self.peak_kb = max(self.peak_kb, self.last_kb)
            self._stop.wait(0.1)
    def stop(self):
        self._stop.set()
    def mb(self, kb):
        return round(kb / 1024)


def debuggee_pids(data):
    """Jellyfin processes on this run's data directory (the launch may name the dll relatively)."""
    out = subprocess.run(["pgrep", "-f", f"--datadir {data}/data"], capture_output=True, text=True).stdout.split()
    return [int(p) for p in out]


def kill_debuggees(data):
    for pid in debuggee_pids(data):
        try: os.kill(pid, signal.SIGKILL)
        except OSError: pass


def write_log(path, log):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as fh:
        for kind, entry in log:
            fh.write(json.dumps({"kind": kind, "message": entry}, default=str) + "\n")


def jf_args(data):
    return ["--datadir", f"{data}/data", "--cachedir", f"{data}/cache", "--configdir", f"{data}/config",
            "--logdir", f"{data}/log", "--nowebclient"]


def prime(dll, data, timeout=300):
    """One run without a debugger, so the database and config exist before any arm runs."""
    proc = subprocess.Popen(["dotnet", dll, *jf_args(data)], cwd=os.path.dirname(dll),
                            stdout=open(f"{data}-prime.log", "w"), stderr=subprocess.STDOUT)
    t0 = time.time()
    try:
        while time.time() - t0 < timeout:
            if curl(READY) == 200:
                return round(time.time() - t0, 1)
            if proc.poll() is not None:
                raise RuntimeError(f"jellyfin exited {proc.returncode} while priming; see {data}-prime.log")
            time.sleep(1)
        raise RuntimeError(f"jellyfin did not answer {READY} while priming")
    finally:
        proc.terminate()
        try: proc.wait(30)
        except subprocess.TimeoutExpired: proc.kill(); proc.wait()


def frame_label(f):
    return f"{f.get('name')} @ {os.path.basename((f.get('source') or {}).get('path') or '?')}:{f.get('line')}"


def children_summary(vs, n=40):
    return [{"name": v.get("name"), "value": (v.get("value") or "")[:80], "type": v.get("type"),
             "ref": bool(v.get("variablesReference"))} for v in vs[:n]]


def session(ad, jf, data, reps, log_path):
    r = {"adapter": ad.name, "problems": []}
    dll = f"{jf}/Jellyfin.Server/bin/Debug/net10.0/jellyfin.dll"
    startup_src = f"{jf}/{STARTUP[0]}"; startup_line = line_of(startup_src, STARTUP[1])
    ctrl_src = f"{jf}/{CONTROLLER[0]}"; ctrl_line = line_of(ctrl_src, CONTROLLER[1])
    log = []
    c = DapClient(ad.argv(), log=log)
    rss = RssSampler(c._proc.pid); rss.start()
    problem = lambda what: r["problems"].append(what)

    def req(cmd, args, timeout=60, required=False):
        return c.request(cmd, args, timeout=timeout, required=required)

    def mark(label):  # a marker in the transcript, so a problem can be found in it
        log.append(("bench", label))

    try:
        # --- launch to the first stop -------------------------------------------------------
        mark("launch")
        t0 = time.perf_counter()
        init = c.body(c.request("initialize", ad.initialize_args()))
        r["capabilities"] = len([k for k, v in init.items() if v is True])
        q = c.request_async("launch", ad.launch_args(dll, os.path.dirname(dll), {"name": "bench-jellyfin", "args": jf_args(data)}))
        c.wait_event("initialized", timeout=120)
        launch_bps = {}
        for src, line in ((startup_src, startup_line), (ctrl_src, ctrl_line)):
            resp = req("setBreakpoints", {"source": {"path": src}, "breakpoints": [{"line": line}]})
            bp = (c.body(resp).get("breakpoints") or [{}])[0]
            launch_bps[os.path.basename(src)] = {"line": line, "verified": bp.get("verified"), "id": bp.get("id"),
                                                 "message": bp.get("message")}
        r["launch_breakpoints"] = launch_bps
        req("setExceptionBreakpoints", {"filters": []})
        c.request("configurationDone")
        c.await_response(q, "launch", 120)
        stop = c.wait_event("stopped", timeout=300)["body"]
        r["launch_to_first_stop_ms"] = round((time.perf_counter() - t0) * 1000)
        r["modules_at_first_stop"] = sum(1 for k, m in log if k == "recv" and m.get("type") == "event" and m.get("event") == "module")
        r["adapter_rss_mb_first_stop"] = rss.mb(rss.last_kb)
        tid = stop["threadId"]
        top = c.body(req("stackTrace", {"threadId": tid, "startFrame": 0, "levels": 1}))["stackFrames"][0]
        r["first_stop"] = {"reason": stop.get("reason"), "top": frame_label(top)}
        if top.get("line") != startup_line:
            problem(f"first stop not at Program.cs:{startup_line}: {frame_label(top)} ({stop.get('reason')})")

        # --- ten step-overs through StartApp --------------------------------------------------
        mark("steps")
        steps, landed = [], []
        for i in range(STEPS):
            t = time.perf_counter()
            req("next", {"threadId": tid}, required=True)
            ev = c.wait_event(("stopped", "terminated", "exited"), timeout=120)
            if ev.get("event") != "stopped":
                problem(f"step {i + 1}: {ev.get('event')} instead of stopped"); break
            f = c.body(req("stackTrace", {"threadId": ev["body"].get("threadId", tid), "startFrame": 0, "levels": 1}))["stackFrames"][0]
            steps.append(time.perf_counter() - t)
            tid = ev["body"].get("threadId", tid)
            landed.append(f"{f.get('line')}")
        r["step_over_plus_top_frame_ms"] = med(steps)
        r["step_over_ms_each"] = [round(s * 1000, 1) for s in steps]
        r["step_landings"] = landed

        # --- continue to the server answering ------------------------------------------------
        mark("continue-to-ready")
        req("setBreakpoints", {"source": {"path": startup_src}, "breakpoints": []})
        t = time.perf_counter()
        req("continue", {"threadId": tid}, required=True)
        ready = None
        while time.perf_counter() - t < 300:
            if curl(READY, 2) == 200:
                ready = time.perf_counter() - t; break
            with c._seen_lock:
                ev = next((m for m in c._seen if m.get("event") in ("stopped", "terminated", "exited")), None)
            if ev is not None:
                problem(f"while starting up: {ev.get('event')} {json.dumps(ev.get('body'))[:200]}"); break
            time.sleep(0.5)
        r["continue_to_server_ready_s"] = round(ready, 1) if ready else None
        if ready is None:
            raise RuntimeError(f"server never answered {READY} under the debugger")
        r["modules_when_ready"] = sum(1 for k, m in log if k == "recv" and m.get("type") == "event" and m.get("event") == "module")
        ctrl_bp_events = [m["body"]["breakpoint"] for k, m in log if k == "recv" and m.get("type") == "event"
                          and m.get("event") == "breakpoint" and (m["body"].get("breakpoint") or {}).get("id") == launch_bps["SystemController.cs"]["id"]]
        r["controller_bp_verified_when_ready"] = ctrl_bp_events[-1].get("verified") if ctrl_bp_events else launch_bps["SystemController.cs"]["verified"]

        # --- setBreakpoints into five cold files ----------------------------------------------
        mark("cold-breakpoints")
        cold = []
        for rel, marker in COLD:
            src = f"{jf}/{rel}"; line = line_of(src, marker)
            args = {"source": {"path": src}, "breakpoints": [{"line": line}]}
            if rel == CONTROLLER[0]:
                args["breakpoints"].insert(0, {"line": ctrl_line})  # the file's other breakpoint stays
            resp, dt = timed(lambda: req("setBreakpoints", args))
            bps = c.body(resp).get("breakpoints") or []
            bp = bps[-1] if bps else {}
            cold.append({"file": rel, "line": line, "ms": round(dt * 1000, 2), "verified": bp.get("verified"),
                         "bound_line": bp.get("line"), "message": bp.get("message"), "success": resp.get("success")})
            if not bp.get("verified"):
                problem(f"cold breakpoint {rel}:{line} not verified: {bp.get('message')!r}")
        r["cold_breakpoints"] = cold
        r["cold_setBreakpoints_ms_median"] = round(statistics.median(x["ms"] for x in cold), 2)
        r["cold_verified"] = f"{sum(1 for x in cold if x['verified'])}/{len(cold)}"

        # --- the request to the controller stop -----------------------------------------------
        mark("request")
        t = time.perf_counter()
        http = subprocess.Popen(["curl", "-s", "-o", "/dev/null", "-w", "%{http_code}", "-m", "600", BASE + "/System/Info/Public"],
                                stdout=subprocess.PIPE, text=True)
        ev = c.wait_event(("stopped", "terminated", "exited"), timeout=120)
        r["request_to_stop_ms"] = round((time.perf_counter() - t) * 1000)
        if ev.get("event") != "stopped":
            raise RuntimeError(f"request: {ev.get('event')} instead of stopped")
        tid = ev["body"]["threadId"]

        mark("threads")
        resp = req("threads", {})
        r["threads_count"] = len(c.body(resp).get("threads") or [])
        r["threads_ms"] = med([timed(lambda: req("threads", {}))[1] for _ in range(reps)])

        mark("stackTrace")
        full = req("stackTrace", {"threadId": tid, "startFrame": 0})
        frames = c.body(full).get("stackFrames") or []
        r["stack_depth"] = len(frames); r["stack_totalFrames"] = c.body(full).get("totalFrames")
        r["stack_frames"] = [frame_label(f) for f in frames]
        r["stack_user_frames"] = sum(1 for f in frames if (f.get("source") or {}).get("path"))
        r["stackTrace_full_ms"] = med([timed(lambda: req("stackTrace", {"threadId": tid, "startFrame": 0}))[1] for _ in range(reps)])
        r["stackTrace_20_ms"] = med([timed(lambda: req("stackTrace", {"threadId": tid, "startFrame": 0, "levels": 20}))[1] for _ in range(reps)])
        if not frames:
            raise RuntimeError(f"no frames at the controller stop: {full.get('message')!r}")
        if frames[0].get("line") != ctrl_line:
            problem(f"controller stop not at SystemController.cs:{ctrl_line}: {frame_label(frames[0])}")
        frame = frames[0]["id"]

        mark("scopes+locals")
        def locals_():
            sc = c.body(req("scopes", {"frameId": frame}))["scopes"]
            return c.body(req("variables", {"variablesReference": sc[0]["variablesReference"]})).get("variables") or []
        loc = locals_()
        r["locals"] = children_summary(loc)
        r["scopes_and_locals_ms"] = med([timed(locals_)[1] for _ in range(reps)])

        mark("variables")
        def expand(name, ref):
            resp = req("variables", {"variablesReference": ref}, timeout=120)
            vs = c.body(resp).get("variables") or []
            ms = med([timed(lambda: req("variables", {"variablesReference": ref}, timeout=120))[1] for _ in range(reps)])
            r.setdefault("expand", {})[name] = {"children": len(vs), "ms": ms, "ok": resp.get("success"),
                                                 "message": resp.get("message"), "items": children_summary(vs, 80)}
            return vs
        this = next((v for v in loc if v.get("name") == "this"), None)
        if not this or not this.get("variablesReference"):
            problem(f"no expandable `this` in Locals: {[v.get('name') for v in loc]}")
        else:
            kids = expand("this", this["variablesReference"])
            for field in ("_systemManager", "_appHost"):
                v = next((k for k in kids if k.get("name") == field), None)
                if not v or not v.get("variablesReference"):
                    problem(f"`this.{field}` missing or not expandable: {v}")
                    continue
                expand(f"this.{field}", v["variablesReference"])
        vm = [e["ms"] for e in r.get("expand", {}).values() if e["ms"] is not None]
        r["variables_expand_ms_median"] = round(statistics.median(vm), 2) if vm else None

        mark("evaluate")
        ev_out = {}
        for e in EXPRESSIONS:
            for ctx in ("watch", "repl"):
                args = {"expression": e, "frameId": frame, "context": ctx}
                try:
                    resp, first = timed(lambda: req("evaluate", args, timeout=60))
                    xs = [timed(lambda: req("evaluate", args, timeout=60))[1] for _ in range(reps)]
                    body = c.body(resp)
                    ev_out[f"{ctx} {e}"] = {"ok": resp.get("success"), "result": (body.get("result") if resp.get("success") else resp.get("message") or "")[:120],
                                            "type": body.get("type"), "first_ms": round(first * 1000, 2), "ms": med(xs)}
                except DapError as exc:
                    ev_out[f"{ctx} {e}"] = {"ok": False, "result": f"<{exc}>", "ms": None}
        r["evaluate"] = ev_out

        # --- let the request finish, then disconnect -----------------------------------------
        mark("finish-request")
        req("setBreakpoints", {"source": {"path": ctrl_src}, "breakpoints": []})
        req("continue", {"threadId": tid})
        try:
            r["http_status_after_continue"] = int((http.communicate(timeout=60)[0] or "0").strip())
        except Exception as exc:
            http.kill(); r["http_status_after_continue"] = f"<{exc}>"
        if r["http_status_after_continue"] != 200:
            problem(f"/System/Info/Public answered {r['http_status_after_continue']} after continue")
        r["adapter_rss_mb_peak"] = rss.mb(rss.peak_kb)

        mark("disconnect")
        before = debuggee_pids(data)
        t = time.perf_counter()
        resp = req("disconnect", {"terminateDebuggee": True}, timeout=60)
        r["disconnect_ms"] = round((time.perf_counter() - t) * 1000)
        if not resp.get("success"):
            problem(f"disconnect failed: {resp.get('message')!r}")
        while debuggee_pids(data) and time.perf_counter() - t < 30:
            time.sleep(0.05)
        r["debuggee_gone_ms"] = round((time.perf_counter() - t) * 1000) if not debuggee_pids(data) else "still running after 30 s"
        r["debuggee_pids_before_disconnect"] = before
    except Exception as exc:
        r["error"] = f"{type(exc).__name__}: {exc}"
        problem(r["error"])
    finally:
        rss.stop()
        r.setdefault("adapter_rss_mb_peak", rss.mb(rss.peak_kb))
        try: c.close()
        except Exception: pass
        kill_debuggees(data)
        write_log(log_path, log)
        r["dap_log"] = log_path
        r["adapter_stderr_tail"] = [e for k, e in log if k in ("stderr", "reader-error")][-10:]
    return r


ROWS = [
    ("launch to first stop (Program.StartApp), ms", "launch_to_first_stop_ms"),
    ("`module` events by the first stop", "modules_at_first_stop"),
    ("step over + top frame in StartApp, ms (median of 10)", "step_over_plus_top_frame_ms"),
    ("step landings (lines)", "step_landings"),
    ("continue to server ready, s", "continue_to_server_ready_s"),
    ("`module` events when ready", "modules_when_ready"),
    ("controller breakpoint (set at launch) verified", "controller_bp_verified_when_ready"),
    ("setBreakpoints, 5 cold files in 5 assemblies, ms (median)", "cold_setBreakpoints_ms_median"),
    ("  of which verified", "cold_verified"),
    ("curl to stop in GetPublicSystemInfo, ms", "request_to_stop_ms"),
    ("`threads`: count", "threads_count"),
    ("`threads`, ms (median)", "threads_ms"),
    ("`stackTrace` full depth: frames", "stack_depth"),
    ("  totalFrames", "stack_totalFrames"),
    ("  frames with source", "stack_user_frames"),
    ("`stackTrace` full depth, ms (median)", "stackTrace_full_ms"),
    ("`stackTrace` 20 levels, ms (median)", "stackTrace_20_ms"),
    ("`scopes` + Locals, ms (median)", "scopes_and_locals_ms"),
    ("`variables` on this / fields, ms (median of the three)", "variables_expand_ms_median"),
    ("adapter RSS at first stop, MB", "adapter_rss_mb_first_stop"),
    ("adapter peak RSS, MB", "adapter_peak_rss_mb"),
    ("`disconnect` (terminateDebuggee), ms", "disconnect_ms"),
    ("disconnect to debuggee gone, ms", "debuggee_gone_ms"),
    ("problems", "problems"),
]


def cell(r, key):
    if key == "adapter_peak_rss_mb":
        key = "adapter_rss_mb_peak"
    v = r.get(key, r.get("unavailable") or ("-" if "error" in r else "?"))
    if isinstance(v, list):
        return " ".join(map(str, v)) if key != "problems" else str(len(v))
    return str(v)


def table(results):
    names = [r["adapter"] for r in results]
    lines = ["| | " + " | ".join(names) + " |", "|---|" + "---:|" * len(names)]
    for label, key in ROWS:
        lines.append(f"| {label} | " + " | ".join(cell(r, key) for r in results) + " |")
    for name in ("this", "this._systemManager", "this._appHost"):
        lines.append(f"| `variables` {name}: children / ms | " + " | ".join(
            (f"{r['expand'][name]['children']} / {r['expand'][name]['ms']}" if name in r.get("expand", {}) else "-") for r in results) + " |")
    keys = []
    for r in results:
        keys += [k for k in r.get("evaluate", {}) if k not in keys]
    for k in keys:
        def ec(r):
            e = r.get("evaluate", {}).get(k)
            if not e: return "-"
            txt = str(e["result"]).replace("|", "\\|").replace("\n", " ")[:50]
            return f"{e['ms']} `{txt}`" if e["ok"] else f"refused ({e['ms']}): {txt}"
        lines.append(f"| eval {k.split(' ', 1)[0]} `{k.split(' ', 1)[1]}`, ms | " + " | ".join(ec(r) for r in results) + " |")
    return "\n".join(lines)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--jellyfin", required=True, help="the Jellyfin checkout, built Debug")
    ap.add_argument("--out-dir", required=True, help="results, DAP logs and Jellyfin's data go here")
    ap.add_argument("--runs", type=int, default=2)
    ap.add_argument("--reps", type=int, default=10, help="round trips per measured request (default 10)")
    ap.add_argument("--arms", default="hexdbg,netcoredbg,sharpdbg")
    ap.add_argument("--no-prime", action="store_true", help="the data directory is already initialised")
    args = ap.parse_args()
    jf = os.path.abspath(args.jellyfin); out = os.path.abspath(args.out_dir)
    dll = f"{jf}/Jellyfin.Server/bin/Debug/net10.0/jellyfin.dll"
    if not os.path.isfile(dll):
        sys.exit(f"{dll} not built: dotnet build {jf}/Jellyfin.Server -c Debug")
    if curl("/System/Ping", 2):
        sys.exit(f"something already answers on {PORT}")
    data = f"{out}/jf-data"; os.makedirs(data, exist_ok=True)
    logdir = os.environ.get("DIFFTEST_DAP_LOG") or f"{out}/daplog"
    meta = {"hexdbg_head": subprocess.run(["git", "rev-parse", "HEAD"], cwd=REPO, capture_output=True, text=True).stdout.strip(),
            "hexdbg_dirty_crates": subprocess.run(["git", "status", "--short", "hexdbg/crates"], cwd=REPO, capture_output=True, text=True).stdout.splitlines(),
            "jellyfin_head": subprocess.run(["git", "rev-parse", "HEAD"], cwd=jf, capture_output=True, text=True).stdout.strip(),
            "dotnet": subprocess.run(["dotnet", "--version"], capture_output=True, text=True).stdout.strip(),
            "started": time.strftime("%Y-%m-%d %H:%M:%S")}
    if not args.no_prime:
        meta["prime_s"] = prime(dll, data)
        print(f"primed in {meta['prime_s']} s", file=sys.stderr)
    arms = []
    for name in args.arms.split(","):
        ad = adapters.REGISTRY[name]()
        arms.append(ad)
        meta[f"{name}_path"] = ad.path; meta[f"{name}_version"] = ad.version()
    runs = []
    for run in range(1, args.runs + 1):
        order = arms if run % 2 else arms[::-1]
        rs = {}
        for ad in order:
            why = ad.available()
            if why:
                rs[ad.name] = {"adapter": ad.name, "unavailable": why}; continue
            print(f"run {run}: {ad.name} ...", file=sys.stderr, flush=True)
            rs[ad.name] = session(ad, jf, data, args.reps, f"{logdir}/{ad.name}_run{run}.jsonl")
            print(f"run {run}: {ad.name}: launch {rs[ad.name].get('launch_to_first_stop_ms')} ms, "
                  f"problems {rs[ad.name]['problems']}", file=sys.stderr, flush=True)
            time.sleep(3)
        runs.append([rs[a.name] for a in arms])
        json.dump({"meta": meta, "runs": runs}, open(f"{out}/bench-jellyfin.json", "w"), indent=1)
    md = [f"# Jellyfin under three debuggers ({meta['started']})", "",
          f"hexdbg `{meta['hexdbg_head']}` (dirty crates: {len(meta['hexdbg_dirty_crates'])} files), "
          f"jellyfin `{meta['jellyfin_head'][:10]}`, dotnet SDK {meta['dotnet']}.", ""]
    for i, rs in enumerate(runs, 1):
        md += [f"## Run {i}" + (" (reported)" if i == len(runs) else ""), "", table(rs), ""]
    open(f"{out}/bench-jellyfin.md", "w").write("\n".join(md))
    print(table(runs[-1]))


if __name__ == "__main__":
    main()
