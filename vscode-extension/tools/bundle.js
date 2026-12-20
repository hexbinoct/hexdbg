// Puts this host's hexdbg build and dbgshim into bin/<platform>-<arch>/, where the extension
// looks first (extension.js findAdapter), so a packaged .vsix runs with nothing else
// installed but .NET itself. dbgshim (dotnet/diagnostics, MIT) is taken from
// $HEXDBG_DBGSHIM, else the NuGet cache's Microsoft.Diagnostics.DbgShim.<rid> package at the
// pinned version, fetched by tools/get_dbgshim.py when it is missing -- the places the adapter
// itself looks (crates/icordebug/src/shim.rs) -- and its licence notice goes beside it. Build `cargo build --release` first; this copies what is there.
const fs = require("fs");
const path = require("path");
const os = require("os");
const { platformDir } = require("./platform");

const REPO = path.resolve(__dirname, "..", "..");
const exe = process.platform === "win32" ? "hexdbg.exe" : "hexdbg";
const shim = { win32: "dbgshim.dll", darwin: "libdbgshim.dylib" }[process.platform] || "libdbgshim.so";
const rid = platformDir();
const out = path.join(__dirname, "..", "bin", rid);

const adapter = path.join(REPO, "hexdbg", "target", "release", exe);
if (!fs.existsSync(adapter)) {
  console.error(`no ${adapter}: run cargo build --release in hexdbg/ first`);
  process.exit(1);
}

// The version tools/get_dbgshim.py pins: the one every test has run with. A newer one in the
// NuGet cache (10.0.750501 arrives with sharpdbg's build) is not taken over it.
const SHIM_VERSION = "9.0.661903";

function findShim() {
  if (process.env.HEXDBG_DBGSHIM && fs.existsSync(process.env.HEXDBG_DBGSHIM)) return process.env.HEXDBG_DBGSHIM;
  const root = path.join(os.homedir(), ".nuget", "packages", `microsoft.diagnostics.dbgshim.${rid}`);
  const pinned = path.join(root, SHIM_VERSION, "runtimes", rid, "native", shim);
  return fs.existsSync(pinned) ? pinned : null;
}

// Not there: fetch it (tools/get_dbgshim.py, into the NuGet cache), with whichever Python this
// machine calls itself.
function fetchShim() {
  const script = path.join(REPO, "tools", "get_dbgshim.py");
  const { spawnSync } = require("child_process");
  const pythons = process.platform === "win32" ? [["py", "-3"], ["python"], ["python3"]] : [["python3"], ["python"]];
  for (const [cmd, ...pre] of pythons) {
    const r = spawnSync(cmd, [...pre, script], { stdio: "inherit" });
    if (!r.error) return r.status === 0;
  }
  console.error("no Python found to run tools/get_dbgshim.py");
  return false;
}

let shimPath = findShim();
if (!shimPath && fetchShim()) shimPath = findShim();
if (!shimPath) {
  console.error(`dbgshim (${shim}) ${SHIM_VERSION} not found: run python tools/get_dbgshim.py, or set HEXDBG_DBGSHIM`);
  process.exit(1);
}
fs.rmSync(out, { recursive: true, force: true });
fs.mkdirSync(out, { recursive: true });
fs.copyFileSync(adapter, path.join(out, exe));
fs.chmodSync(path.join(out, exe), 0o755);
// The release profile keeps debug info for the engine's own backtraces; a user's copy does not
// need it (100 MB down to about 10).
if (process.platform !== "win32") {
  const r = require("child_process").spawnSync("strip", ["--strip-debug", path.join(out, exe)].filter((a) => process.platform !== "darwin" || a !== "--strip-debug"));
  if (r.status !== 0) console.warn(`strip did not run (${r.error ? r.error.message : r.status}); the adapter is bundled with its debug info`);
}
fs.copyFileSync(shimPath, path.join(out, shim));
// The package and version, not the path it was copied from (a build machine's home folder).
const shimFrom = shimPath === process.env.HEXDBG_DBGSHIM ? "Microsoft.Diagnostics.DbgShim (from HEXDBG_DBGSHIM)" : `Microsoft.Diagnostics.DbgShim.${rid} ${SHIM_VERSION}`;
fs.writeFileSync(
  path.join(out, "THIRD-PARTY-NOTICES.txt"),
  `${shim} is from the NuGet package ${shimFrom},\nbuilt from https://github.com/dotnet/diagnostics, licensed under the MIT License:\nCopyright (c) .NET Foundation and Contributors. Permission is hereby granted, free of charge,\nto any person obtaining a copy of this software ... (the full text: https://github.com/dotnet/diagnostics/blob/main/LICENSE.TXT).\n`
);
console.log(`bundled ${adapter} and ${shimPath} into ${out}`);
