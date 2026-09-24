// Runs test/suite.js inside the INSTALLED VS Code, with a throwaway profile so the user's
// own settings, extensions and window state are never touched.
const path = require("path");
const os = require("os");
const fs = require("fs");
const { runTests } = require("@vscode/test-electron");

// A portable build of the same version as the installed one, downloaded once into
// .vscode-test/: independent of the installed copy, whose updater can hold a mutex that
// blocks every launch (measured 2026-09-24: "Code is currently being updated").
// HEXDBG_SMOKE_CODE points at a specific Code.exe instead.
const CODE = process.env.HEXDBG_SMOKE_CODE;
const VERSION = process.env.HEXDBG_SMOKE_VERSION || "1.138.0";

async function main() {
  const root = path.resolve(__dirname, "..");
  const workspace = path.resolve(root, "..", "difftest", "corpus", "Linq");
  const profile = fs.mkdtempSync(path.join(os.tmpdir(), "hexdbg-smoke-"));
  try {
    await runTests({
      ...(CODE ? { vscodeExecutablePath: CODE } : { version: VERSION }),
      extensionDevelopmentPath: root,
      extensionTestsPath: path.join(__dirname, "suite.js"),
      launchArgs: [workspace, "--user-data-dir", profile, "--disable-extensions", "--disable-workspace-trust", "--skip-welcome", "--skip-release-notes"],
    });
  } catch (e) {
    console.error("smoke test failed:", e && e.message ? e.message : e);
    process.exitCode = 1;
  }
}

main();
