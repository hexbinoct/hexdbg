"""Control experiment for spike-s0: can netcoredbg drive this debuggee on this machine?
If netcoredbg fails the same way our harness does, the cause is environmental, not our code."""
import subprocess, sys, time, threading, queue

DBG = r"F:\ru\myprojects\Aug\hexdbgProject\tools\netcoredbg\netcoredbg\netcoredbg.exe"
EXE = r"F:\ru\myprojects\Aug\hexdbgProject\spike-s0\src\Debuggee\bin\Debug\net10.0\Debuggee.exe"

def drain(pipe, q):
    for line in iter(pipe.readline, ""):
        q.put(line.rstrip("\n"))
    pipe.close()

def run_cli(argv, script, seconds):
    """Feed CLI commands with pauses; collect output until deadline."""
    p = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                         stderr=subprocess.STDOUT, text=True, bufsize=1)
    q = queue.Queue()
    threading.Thread(target=drain, args=(p.stdout, q), daemon=True).start()

    def feed():
        for cmd, pause in script:
            time.sleep(pause)
            try:
                p.stdin.write(cmd + "\n"); p.stdin.flush()
            except Exception:
                return
    threading.Thread(target=feed, daemon=True).start()

    out, deadline = [], time.time() + seconds
    while time.time() < deadline:
        try: out.append(q.get(timeout=0.3))
        except queue.Empty:
            if p.poll() is not None: break
    try: p.kill()
    except Exception: pass
    return out

print("=" * 72)
print("TEST A - netcoredbg LAUNCHES the debuggee")
print("=" * 72)
a = run_cli([DBG, "--interpreter=cli", "--", EXE, "5", "3", "200"],
            [("break Debuggee.Program.Probe", 1.5), ("run", 1.0),
             ("bt", 4.0), ("quit", 3.0)], 25)
for l in a: print("  " + l)

print()
print("=" * 72)
print("TEST B - netcoredbg ATTACHES to a running debuggee (our failing case)")
print("=" * 72)
child = subprocess.Popen([EXE, "9", "200", "12000"],
                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
time.sleep(2.5)
print(f"  debuggee pid = {child.pid}, alive = {child.poll() is None}")
b = run_cli([DBG, "--interpreter=cli", "--attach", str(child.pid)],
            [("break Debuggee.Program.Probe", 2.0), ("continue", 1.0),
             ("bt", 12.0), ("quit", 4.0)], 35)
for l in b: print("  " + l)

alive = child.poll() is None
print()
print(f"  debuggee still alive after netcoredbg detached: {alive}")
try: child.kill()
except Exception: pass

print()
print("=" * 72)
print("VERDICT")
print("=" * 72)
hit_a = any("reakpoint" in l and ("hit" in l or "Probe" in l) for l in a)
hit_b = any("reakpoint" in l and ("hit" in l or "Probe" in l) for l in b)
print(f"  A (launch): breakpoint evidence = {hit_a}")
print(f"  B (attach): breakpoint evidence = {hit_b}, debuggee survived = {alive}")
if not hit_a and not hit_b:
    print("  => netcoredbg cannot drive this debuggee either. Cause is ENVIRONMENTAL.")
else:
    print("  => netcoredbg works here. The bug is in OUR harness, not the environment.")
