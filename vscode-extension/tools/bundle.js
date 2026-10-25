// Puts this host's hexdbg build and dbgshim into bin/<platform>-<arch>/, where the extension
// looks first (extension.js findAdapter), so a packaged .vsix runs with nothing else
// installed but .NET itself. dbgshim (dotnet/diagnostics, MIT) is taken from
// $HEXDBG_DBGSHIM, else the NuGet cache's Microsoft.Diagnostics.DbgShim.<rid> package --
// the places the adapter itself looks (crates/icordebug/src/shim.rs) -- and its licence
// notice goes beside it. Build `cargo build --release` first; this copies what is there.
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

function findShim() {
  if (process.env.HEXDBG_DBGSHIM && fs.existsSync(process.env.HEXDBG_DBGSHIM)) return process.env.HEXDBG_DBGSHIM;
  const root = path.join(os.homedir(), ".nuget", "packages", `microsoft.diagnostics.dbgshim.${rid}`);
  if (!fs.existsSync(root)) return null;
  // The newest version of the package.
  const versions = fs.readdirSync(root).sort((a, b) => a.localeCompare(b, undefined, { numeric: true })).reverse();
  for (const v of versions) {
    const candidate = path.join(root, v, "runtimes", rid, "native", shim);
    if (fs.existsSync(candidate)) return candidate;
  }
  return null;
}

const shimPath = findShim();
if (!shimPath) {
  console.error(`dbgshim (${shim}) not found: set HEXDBG_DBGSHIM, or restore Microsoft.Diagnostics.DbgShim.${rid} into the NuGet cache`);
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
fs.writeFileSync(
  path.join(out, "THIRD-PARTY-NOTICES.txt"),
  `${shim} is from Microsoft.Diagnostics.DbgShim (${shimPath}),\nbuilt from https://github.com/dotnet/diagnostics, licensed under the MIT License:\nCopyright (c) .NET Foundation and Contributors. Permission is hereby granted, free of charge,\nto any person obtaining a copy of this software ... (the full text: https://github.com/dotnet/diagnostics/blob/main/LICENSE.TXT).\n`
);
console.log(`bundled ${adapter} and ${shimPath} into ${out}`);
