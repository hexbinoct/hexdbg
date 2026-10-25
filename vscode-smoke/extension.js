// Registers the `hexdbg` debug type against the repo's release build, and records every
// DAP message VS Code exchanges with it. The recording is the point: it shows the request
// sequence the real client sends, which the difftest harness's own client never does.
const vscode = require("vscode");
const path = require("path");
const fs = require("fs");

const REPO = path.resolve(__dirname, "..");
// HEXDBG_SMOKE_ADAPTER runs another build (one in its own target directory, while a difftest
// run holds the release binary).
const ADAPTER = process.env.HEXDBG_SMOKE_ADAPTER || path.join(REPO, "hexdbg", "target", "release", process.platform === "win32" ? "hexdbg.exe" : "hexdbg");
const OUT = path.join(__dirname, "out");

/** Every message, in order, with a direction and a timestamp. Read by the test. */
const traffic = [];

function activate(context) {
  fs.mkdirSync(OUT, { recursive: true });
  context.subscriptions.push(
    vscode.debug.registerDebugAdapterDescriptorFactory("hexdbg", {
      createDebugAdapterDescriptor() {
        return new vscode.DebugAdapterExecutable(ADAPTER, [
          "--interpreter=vscode",
          "--log",
          path.join(OUT, "hexdbg.log"),
        ]);
      },
    }),
    vscode.debug.registerDebugAdapterTrackerFactory("hexdbg", {
      createDebugAdapterTracker(session) {
        const t0 = Date.now();
        // `sid`: which session, now that one adapter can ask VS Code for another (a child
        // process's session, `startDebugging`).
        const log = (dir, m) => traffic.push({ ms: Date.now() - t0, dir, m, sid: session.id });
        return {
          onWillReceiveMessage: (m) => log("->", m),
          onDidSendMessage: (m) => log("<-", m),
          onError: (e) => log("!!", { error: String(e) }),
          onExit: (code, signal) => log("xx", { exit: code, signal }),
        };
      },
    })
  );
}

module.exports = { activate, deactivate() {}, traffic, ADAPTER, OUT };
