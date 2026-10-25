// Runs test/suite.js in a portable VS Code (as vscode-smoke does: never the installed one,
// a throwaway profile) with this folder as the extension under development, and the Linq
// corpus as the workspace -- a folder with a project and no launch.json, which is what F5
// meets in a fresh checkout. hexdbg.adapterPath points at the repo's release build
// (HEXDBG_ADAPTER overrides it; an empty one tests the bundled build, tools/bundle.js).
const path = require("path");
const os = require("os");
const fs = require("fs");
const { runTests } = require("@vscode/test-electron");

const VERSION = process.env.HEXDBG_SMOKE_VERSION || "1.138.0";
const REPO = path.resolve(__dirname, "..", "..");

async function main() {
  const workspace = path.join(REPO, "difftest", "corpus", "Linq");
  const profile = fs.mkdtempSync(path.join(os.tmpdir(), "hexdbg-ext-"));
  const adapter = process.env.HEXDBG_ADAPTER ?? path.join(REPO, "hexdbg", "target", "release", process.platform === "win32" ? "hexdbg.exe" : "hexdbg");
  fs.mkdirSync(path.join(profile, "User"), { recursive: true });
  fs.writeFileSync(path.join(profile, "User", "settings.json"), JSON.stringify({ "hexdbg.adapterPath": adapter, "workbench.startupEditor": "none" }));
  try {
    await runTests({
      ...(process.env.HEXDBG_SMOKE_CODE ? { vscodeExecutablePath: process.env.HEXDBG_SMOKE_CODE } : { version: VERSION }),
      extensionDevelopmentPath: path.resolve(__dirname, ".."),
      extensionTestsPath: path.join(__dirname, "suite.js"),
      launchArgs: [workspace, "--user-data-dir", profile, "--disable-extensions", "--disable-workspace-trust", "--skip-welcome", "--skip-release-notes"],
    });
  } catch (e) {
    console.error("extension test failed:", e && e.message ? e.message : e);
    process.exitCode = 1;
  }
}

main();
