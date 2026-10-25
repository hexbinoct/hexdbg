// `npm run package`: bundle this host's adapter and dbgshim (bundle.js), then make the .vsix
// for this host's VS Code target (`vsce package --target`), since a package that carries a
// native binary is one platform's: Open VSX and the Marketplace serve each editor the package
// for its own target. A release builds one on each platform.
const { spawnSync } = require("child_process");
const path = require("path");

const target = { "linux-x64": "linux-x64", "linux-arm64": "linux-arm64", "osx-arm64": "darwin-arm64", "osx-x64": "darwin-x64", "win-x64": "win32-x64", "win-arm64": "win32-arm64" }[require("./platform").platformDir()];
if (!target) {
  console.error(`no VS Code target for ${require("./platform").platformDir()}`);
  process.exit(1);
}
const run = (cmd, args) => {
  const r = spawnSync(cmd, args, { stdio: "inherit", cwd: path.join(__dirname, ".."), shell: process.platform === "win32" });
  if (r.status !== 0) process.exit(r.status || 1);
};
run(process.execPath, [path.join(__dirname, "bundle.js")]);
run("npx", ["--yes", "@vscode/vsce@3.2.1", "package", "--no-dependencies", "--skip-license", "--target", target, "--out", `hexdbg-${target}.vsix`]);
