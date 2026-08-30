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

    print("-" * 68)
    if boot_ok is None and not resumes:
        print("VERDICT: UNKNOWN -- could not read the event log.")
        print("         Reboot before measuring rather than guessing.")
        return 2
    if boot_ok and not resumes:
        print("VERDICT: CLEAN -- cold boot, no sleep cycles since. Measure away.")
        return 0
    print("VERDICT: DIRTY -- do NOT trust benchmark numbers from this session.")
    if boot_ok is False:
        print("         Last startup was not a cold boot.")
    if resumes:
        print("         %d resume(s) since startup, most recent %s."
              % (len(resumes), resumes[0]))
    print("         Full restart (not shutdown, not sleep), then re-run this.")
    return 1


if __name__ == "__main__":
    sys.exit(main())
