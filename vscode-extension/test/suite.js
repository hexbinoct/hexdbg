// The extension in a real VS Code: it activates, its process picker is a command, and F5 in a
// folder with a project and no launch.json builds the project and debugs it to a breakpoint.
// The result is one line and out/report.json; the exit code is the verdict.
const vscode = require("vscode");
const path = require("path");
const fs = require("fs");

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(what, predicate, timeoutMs) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    const hit = await predicate();
    if (hit) return hit;
    await sleep(100);
  }
  throw new Error(`timed out after ${timeoutMs} ms waiting for ${what}`);
}

async function run() {
  const checks = [];
  const check = (name, ok, detail) => checks.push({ name, ok: !!ok, detail });
  const traffic = [];
  try {
    const ext = vscode.extensions.getExtension("hexdbg.hexdbg");
    check("the extension is installed", ext, vscode.extensions.all.map((e) => e.id).filter((id) => !id.startsWith("vscode.")));
    const api = await ext.activate();
    check("it activates", ext.isActive);
    const commands = await vscode.commands.getCommands(true);
    check("the process picker is a command", commands.includes("hexdbg.pickProcess"));
    check("the process list includes this VS Code", api.listProcesses().some((p) => p.pid === process.ppid || p.pid === process.pid || /code/i.test(p.name)), api.listProcesses().length);
    const setting = vscode.workspace.getConfiguration("hexdbg").get("adapterPath");
    const used = api.findAdapter(ext.extensionPath, setting).path;
    const want = setting || path.join(ext.extensionPath, "bin", api.platformDir(), process.platform === "win32" ? "hexdbg.exe" : "hexdbg");
    check(setting ? "the adapter is the one hexdbg.adapterPath names" : "the adapter is the bundled one (no hexdbg.adapterPath)", used === want, { used, want });
    const missing = api.findAdapter(path.join(__dirname, "no-such-extension"), "/no/such/hexdbg");
    check("a missing adapter says where it looked", missing.path === null && missing.tried.length === 3, missing);

    vscode.debug.registerDebugAdapterTrackerFactory("hexdbg", {
      createDebugAdapterTracker: () => ({ onWillReceiveMessage: (m) => traffic.push({ dir: "->", m }), onDidSendMessage: (m) => traffic.push({ dir: "<-", m }) }),
    });
    const folder = vscode.workspace.workspaceFolders[0];
    const source = path.join(folder.uri.fsPath, "Program.cs");
    const line = fs.readFileSync(source, "utf8").split(/\r?\n/).findIndex((l) => l.includes("// BREAK: linq"));
    vscode.debug.addBreakpoints([new vscode.SourceBreakpoint(new vscode.Location(vscode.Uri.file(source), new vscode.Position(line, 0)))]);
    // A configuration with nothing but the type, as F5 in a folder with no launch.json sends.
    const started = await vscode.debug.startDebugging(folder, { type: "hexdbg", request: "launch", name: "F5" });
    check("F5 with no launch.json starts a session", started);
    const stop = await until("the breakpoint", () => traffic.find((t) => t.dir === "<-" && t.m.type === "event" && t.m.event === "stopped"), 180000);
    check("it stops at the breakpoint", stop.m.body.reason === "breakpoint", stop.m.body);
    const launch = traffic.find((t) => t.dir === "->" && t.m.command === "launch");
    check("the program is the project's build, from MSBuild", launch && launch.m.arguments.program === path.join(folder.uri.fsPath, "bin", "Debug", "net10.0", "Linq.dll"), launch && launch.m.arguments);
    const session = vscode.debug.activeDebugSession;
    const trace = await session.customRequest("stackTrace", { threadId: stop.m.body.threadId, levels: 1 });
    check("the stop is on the marked line", trace.stackFrames[0].line - 1 <= line && trace.stackFrames[0].source.path === source, trace.stackFrames[0]);
    const console_ = traffic.filter((t) => t.m.event === "output" && t.m.body.category === "console").map((t) => t.m.body.output).join("");
    check("no setting the extension sends is ignored", !/this version reads/.test(console_), console_);
    await vscode.debug.stopDebugging(session);
    await until("the session to end", () => !vscode.debug.activeDebugSession, 30000);
  } catch (e) {
    check("the run completed", false, e && e.stack ? e.stack : String(e));
  }
  const out = path.join(__dirname, "..", "out");
  fs.mkdirSync(out, { recursive: true });
  fs.writeFileSync(path.join(out, "report.json"), JSON.stringify({ checks, traffic }, null, 1));
  const failed = checks.filter((c) => !c.ok);
  console.log(`[hexdbg extension] ${checks.length - failed.length}/${checks.length} checks passed`);
  for (const c of failed) console.log(`[hexdbg extension] FAIL ${c.name}: ${JSON.stringify(c.detail).slice(0, 400)}`);
  if (failed.length) throw new Error(`${failed.length} checks failed`);
}

module.exports = { run };
