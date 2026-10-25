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

/** The session called `name`, once VS Code has made it the active one. */
async function sessionNamed(name) {
  return until(`the session '${name}' to be active`, () => vscode.debug.activeDebugSession && vscode.debug.activeDebugSession.name === name && vscode.debug.activeDebugSession, 30000);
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
    const session = await sessionNamed("F5");
    const trace = await session.customRequest("stackTrace", { threadId: stop.m.body.threadId, levels: 1 });
    check("the stop is on the marked line", trace.stackFrames[0].line - 1 <= line && trace.stackFrames[0].source.path === source, trace.stackFrames[0]);
    const console_ = traffic.filter((t) => t.m.event === "output" && t.m.body.category === "console").map((t) => t.m.body.output).join("");
    check("no setting the extension sends is ignored", !/this version reads/.test(console_), console_);
    await vscode.debug.stopDebugging(session);
    await until("the session to end", () => !vscode.debug.activeDebugSession, 30000);
    await taskSession(api, check, traffic, folder);
    await pipeSession(api, check, traffic, folder, line);
    await serverSession(api, check, traffic, folder);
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

/**
 * The `hexdbg: build` task: provided with no tasks.json, named by the launch.json "create"
 * writes, and run before the program by `preLaunchTask` -- the build's end comes before the stop.
 */
async function taskSession(api, check, traffic, folder) {
  const tasks = await vscode.tasks.fetchTasks({ type: "hexdbg" });
  check("a hexdbg: build task is provided with no tasks.json", tasks.length === 1 && tasks[0].name === "build" && tasks[0].source === "hexdbg" && tasks[0].definition.project === "Linq.csproj", tasks.map((t) => ({ name: t.name, source: t.source, definition: t.definition })));
  const initial = api.initialConfigurations(folder);
  check("create launch.json writes the project's program, built first", initial[0].preLaunchTask === "hexdbg: build" && initial[0].program === "${workspaceFolder}/bin/Debug/net10.0/Linq.dll" && initial[0].cwd === "${workspaceFolder}" && initial[1].request === "attach", initial);
  const ended = [];
  const listener = vscode.tasks.onDidEndTaskProcess((e) => ended.push({ name: e.execution.task.name, source: e.execution.task.source, code: e.exitCode, at: traffic.length }));
  const from = traffic.length;
  const config = { ...initial[0], program: initial[0].program.replace("${workspaceFolder}", folder.uri.fsPath), cwd: folder.uri.fsPath, name: "preLaunchTask" };
  const started = await vscode.debug.startDebugging(folder, config);
  check("a launch with preLaunchTask hexdbg: build starts", started);
  const stop = await until("the breakpoint after the build", () => traffic.slice(from).find((t) => t.dir === "<-" && t.m.type === "event" && t.m.event === "stopped"), 180000);
  const built = ended.find((e) => e.name === "build" && e.source === "hexdbg");
  check("the build ran, and succeeded, before the program stopped", built && built.code === 0 && built.at <= traffic.indexOf(stop), { ended, stopAt: traffic.indexOf(stop) });
  listener.dispose();
  await vscode.debug.stopDebugging(await sessionNamed("preLaunchTask"));
  await until("the task session to end", () => !vscode.debug.activeDebugSession, 30000);
}

/**
 * `debugServer`: a hexdbg already serving DAP (`--server=0`, the port it prints), which VS Code
 * connects to itself before any adapter factory is asked -- the remote half of `ssh -L`. The
 * session stops at the same breakpoint over the socket.
 */
async function serverSession(api, check, traffic, folder) {
  const cp = require("child_process");
  const adapter = vscode.workspace.getConfiguration("hexdbg").get("adapterPath") || api.findAdapter(vscode.extensions.getExtension("hexdbg.hexdbg").extensionPath, "").path;
  const server = cp.spawn(adapter, ["--server=0"], { stdio: ["ignore", "ignore", "pipe"] });
  try {
    let said = "";
    server.stderr.on("data", (d) => (said += d));
    const port = await until("the server's port", () => (said.match(/:(\d+)/) || [])[1], 15000);
    const from = traffic.length;
    const program = path.join(folder.uri.fsPath, "bin", "Debug", "net10.0", "Linq.dll");
    const started = await vscode.debug.startDebugging(folder, { type: "hexdbg", request: "launch", name: "server", program, cwd: folder.uri.fsPath, debugServer: Number(port) });
    check("a debugServer session starts", started, { port, said });
    const stop = await until("the breakpoint over the socket", () => traffic.slice(from).find((t) => t.dir === "<-" && t.m.type === "event" && t.m.event === "stopped"), 120000);
    check("it stops at the breakpoint through hexdbg --server", stop.m.body.reason === "breakpoint", stop.m.body);
    await vscode.debug.stopDebugging(await sessionNamed("server"));
    await until("the server session to end", () => !vscode.debug.activeDebugSession, 30000);
  } finally {
    server.kill();
  }
}

/**
 * pipeTransport through test/fake-ssh.sh, which runs its command line the way ssh's far side
 * does (one string, a shell), with the debugger at a path that has a space in it: the session
 * starts only if the extension quoted it. Same breakpoint, explicit program.
 */
async function pipeSession(api, check, traffic, folder, line) {
  const os = require("os");
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "hexdbg pipe "));
  const adapter = vscode.workspace.getConfiguration("hexdbg").get("adapterPath") || api.findAdapter(vscode.extensions.getExtension("hexdbg.hexdbg").extensionPath, "").path;
  const far = path.join(dir, "far side", "hexdbg");
  fs.mkdirSync(path.dirname(far), { recursive: true });
  fs.symlinkSync(adapter, far);
  const log = path.join(dir, "pipe.log");
  const pipe = { pipeProgram: path.join(__dirname, "fake-ssh.sh"), pipeArgs: ["far-host"], debuggerPath: far, pipeEnv: { HEXDBG_PIPE_LOG: log } };
  const remote = api.listRemoteProcesses(pipe);
  check("pickRemoteProcess's list comes through the pipe", remote.length > 0 && fs.readFileSync(log, "utf8").includes("cmd=ps -A"), { count: remote.length });
  const from = traffic.length;
  const program = path.join(folder.uri.fsPath, "bin", "Debug", "net10.0", "Linq.dll");
  const started = await vscode.debug.startDebugging(folder, { type: "hexdbg", request: "launch", name: "pipe", program, cwd: folder.uri.fsPath, pipeTransport: pipe });
  check("a pipeTransport session starts", started);
  const stop = await until("the breakpoint over the pipe", () => traffic.slice(from).find((t) => t.dir === "<-" && t.m.type === "event" && t.m.event === "stopped"), 120000);
  check("it stops at the breakpoint over the pipe", stop.m.body.reason === "breakpoint", stop.m.body);
  const calls = fs.readFileSync(log, "utf8");
  check("the adapter ran through the pipe program, its path quoted", calls.includes(`host=far-host cmd="${far}" --interpreter=vscode`), calls);
  const console_ = traffic.slice(from).filter((t) => t.m.event === "output" && t.m.body.category === "console").map((t) => t.m.body.output).join("");
  check("pipeTransport is not named as a setting the adapter ignores", !/pipeTransport/.test(console_), console_);
  await vscode.debug.stopDebugging(await sessionNamed("pipe"));
  await until("the pipe session to end", () => !vscode.debug.activeDebugSession, 30000);
  fs.rmSync(dir, { recursive: true, force: true });
}

module.exports = { run };
