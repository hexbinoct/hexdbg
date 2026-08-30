#!/usr/bin/env python3
"""bench_ready.py — is this machine in a state where benchmark numbers can be trusted?

Windows LastBootUpTime does NOT change across hibernate/resume, so uptime alone
cannot tell you whether the box has been through sleep cycles. This checks the
event log instead.

Verdict is CLEAN only if the last startup was a true cold boot AND there have been
no resume-from-sleep events since. Required before any S0 measurement run
(ROADMAP.md 10.6.1).

Usage:  python tools/bench_ready.py [--verbose]
Exit:   0 = CLEAN, 1 = DIRTY (reboot first), 2 = could not determine
"""
import json
import subprocess
import sys
from datetime import datetime, timedelta

VERBOSE = "--verbose" in sys.argv

# Kernel-Boot event 27 reports how the last startup happened.
BOOT_TYPE = {
    0: ("cold boot", True),
    1: ("hybrid boot / Fast Startup (kernel session was hibernated)", False),
    2: ("resume from hibernation", False),
}


def ps(script):
    """Run a PowerShell snippet, return parsed JSON (or None)."""
    try:
        out = subprocess.run(
            ["powershell", "-NoProfile", "-NonInteractive", "-Command", script],
            capture_output=True, text=True, timeout=90,
        )
    except Exception as exc:
        if VERBOSE:
            print("  ! powershell failed: %s" % exc, file=sys.stderr)
        return None
    if out.returncode != 0:
        if VERBOSE:
            print("  ! %s" % out.stderr.strip()[:300], file=sys.stderr)
        return None
    text = out.stdout.strip()
    if not text:
        return None
    try:
        data = json.loads(text)
    except json.JSONDecodeError:
        if VERBOSE:
            print("  ! unparseable: %s" % text[:300], file=sys.stderr)
        return None
    return data if isinstance(data, list) else [data]


def wmi_time(s):
    """Parse a WMI datetime string: 20260829090445.500000+### -> datetime."""
    return datetime.strptime(s[:14], "%Y%m%d%H%M%S")


def power_state():
    """AC vs battery, the active power plan, and what the CPU is actually clocking at.

    Battery is an *accidental* confound and fails the check: on this laptop the package
    power limit drops on battery hard enough to double a run. It is easy to miss because
    nothing about a cold boot rules it out -- the machine can be freshly restarted, pass
    every other test here, and still be throttled.

    Turbo is different. It is a *deliberate* BIOS setting that stays constant across a
    comparison, so it is reported rather than judged -- but it has to be recorded, because
    absolute timings are not comparable across machines that boost differently.
    """
    state = {"on_battery": None, "charge": None, "plan": None,
             "clock_mhz": None, "rated_mhz": None, "perf_pct": None}

    rows = ps("$b = Get-CimInstance Win32_Battery | Select-Object -First 1; "
              "if ($b) { [pscustomobject]@{s=[int]$b.BatteryStatus;"
              "c=[int]$b.EstimatedChargeRemaining} | ConvertTo-Json -Compress } "
              "else { '{\"s\":2,\"c\":-1}' }")
    if rows:
        # 1 = discharging. Everything else means external power is attached.
        state["on_battery"] = rows[0]["s"] == 1
        state["charge"] = rows[0]["c"]

    rows = ps(r"Get-CimInstance -Namespace root\cimv2\power -ClassName Win32_PowerPlan "
              r"-Filter 'IsActive=true' | Select-Object -Property @{n='p';e={$_.ElementName}} "
              r"| ConvertTo-Json -Compress")
    if rows:
        state["plan"] = rows[0]["p"]

    rows = ps("Get-CimInstance Win32_Processor | Select-Object -First 1 "
              "-Property @{n='cur';e={[int]$_.CurrentClockSpeed}},"
              "@{n='max';e={[int]$_.MaxClockSpeed}} | ConvertTo-Json -Compress")
    if rows:
        state["clock_mhz"] = rows[0]["cur"]
        state["rated_mhz"] = rows[0]["max"]

    # % of nominal clock; >100 means turbo is engaging. Counter names are localised, so
    # treat failure as "unknown" rather than as a problem.
    rows = ps(r"[pscustomobject]@{v=[math]::Round((Get-Counter "
              r"'\Processor Information(_Total)\% Processor Performance' "
              r"-ErrorAction Stop).CounterSamples[0].CookedValue,1)} | ConvertTo-Json -Compress")
    if rows:
        state["perf_pct"] = rows[0]["v"]

    return state


def main():
    print("=" * 68)
    print("  benchmark-readiness check")
    print("=" * 68)

    boot_dt = None
    rows = ps("Get-CimInstance Win32_OperatingSystem | "
              "Select-Object -Property @{n='b';e={$_.LastBootUpTime.ToString('yyyyMMddHHmmss')}} | "
              "ConvertTo-Json -Compress")
    if rows:
        boot_dt = wmi_time(rows[0]["b"])
        up = datetime.now() - boot_dt
        print("last startup   : %s" % boot_dt.strftime("%Y-%m-%d %H:%M:%S"))
        print("uptime         : %.1f h (%d days) -- NOT affected by hibernate"
              % (up.total_seconds() / 3600, up.days))
    else:
        print("last startup   : unknown")

    # How did that startup happen?
    boot_ok = None
    rows = ps("Get-WinEvent -FilterHashtable @{LogName='System';"
              "ProviderName='Microsoft-Windows-Kernel-Boot';Id=27} -MaxEvents 1 "
              "-ErrorAction SilentlyContinue | "
              "Select-Object -Property @{n='p';e={$_.Properties[0].Value}},"
              "@{n='t';e={$_.TimeCreated.ToString('yyyyMMddHHmmss')}} | ConvertTo-Json -Compress")
    if rows:
        code = int(rows[0]["p"])
        label, boot_ok = BOOT_TYPE.get(code, ("unrecognised type 0x%x" % code, False))
        print("startup type   : %s (0x%x)" % (label, code))
    else:
        print("startup type   : unknown (Kernel-Boot/27 not readable)")

    # Resumes from sleep or hibernate since that startup.
    resumes = []
    since = (boot_dt or datetime.now() - timedelta(days=30)).strftime("%Y-%m-%dT%H:%M:%S")
    rows = ps("Get-WinEvent -FilterHashtable @{LogName='System';"
              "ProviderName='Microsoft-Windows-Power-Troubleshooter';Id=1;"
              "StartTime=[datetime]'%s'} -ErrorAction SilentlyContinue | "
              "Select-Object -Property @{n='t';e={$_.TimeCreated.ToString('yyyy-MM-dd HH:mm:ss')}} | "
              "ConvertTo-Json -Compress" % since)
    if rows is not None:
        resumes = [r["t"] for r in rows]
        print("resumes since  : %d" % len(resumes))
        if VERBOSE:
            for t in resumes[:12]:
                print("                 %s" % t)
    else:
        print("resumes since  : unknown")

    power = power_state()
    if power["on_battery"] is None:
        print("power source   : unknown")
    elif power["on_battery"]:
        print("power source   : ON BATTERY (%s%%) -- CPU is power-limited"
              % power["charge"])
    else:
        print("power source   : AC")
    if power["plan"]:
        print("power plan     : %s" % power["plan"])
    if power["rated_mhz"]:
        # Win32_Processor.CurrentClockSpeed usually just echoes the rated value and is
        # useless for this. The performance counter is what actually reflects throttling.
        if power["perf_pct"] is not None:
            effective = power["rated_mhz"] * power["perf_pct"] / 100.0
            if power["perf_pct"] > 105:
                verdict = "turbo engaging"
            elif power["perf_pct"] >= 90:
                verdict = "at nominal, no turbo headroom"
            else:
                verdict = "THROTTLED well below nominal"
            print("cpu clock      : ~%d MHz effective / %d MHz rated base  (%.1f%% -- %s)"
                  % (effective, power["rated_mhz"], power["perf_pct"], verdict))
        else:
            print("cpu clock      : %d MHz rated base (effective clock unknown)"
                  % power["rated_mhz"])
        print("                 Turbo is a deliberate setting: reported, not judged. Record")
        print("                 it with any absolute timing -- and note that a ratio between")
        print("                 two arms is not necessarily clock-invariant either.")

    print("-" * 68)
    if boot_ok is None and not resumes and power["on_battery"] is None:
        print("VERDICT: UNKNOWN -- could not read the event log.")
        print("         Reboot before measuring rather than guessing.")
        return 2
    if boot_ok and not resumes and power["on_battery"] is False:
        print("VERDICT: CLEAN -- cold boot, no sleep cycles, on AC. Measure away.")
        return 0

    print("VERDICT: DIRTY -- do NOT trust benchmark numbers from this session.")
    if boot_ok is False:
        print("         Last startup was not a cold boot.")
    if resumes:
        print("         %d resume(s) since startup, most recent %s."
              % (len(resumes), resumes[0]))
    if power["on_battery"]:
        print("         Running on battery: the package power limit drops and the same")
        print("         binary can take twice as long. Plug in before measuring.")
    if power["on_battery"] is None:
        print("         Power source could not be read; confirm you are on AC.")
    if boot_ok is False or resumes:
        print("         Full restart (not shutdown, not sleep), then re-run this.")
    return 1


if __name__ == "__main__":
    sys.exit(main())
