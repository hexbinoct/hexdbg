// The hexdbg extension: the `hexdbg` debug type, its adapter found and started, a process
// picker for attach, and F5 without a launch.json (build the workspace's project, then debug
// it). The adapter is the whole debugger; this file only finds it and hands VS Code the
// configuration. Settings are documented in hexdbg/CONFIGURATION.md.
const vscode = require("vscode");
const path = require("path");
const fs = require("fs");
const cp = require("child_process");

const EXE = process.platform === "win32" ? "hexdbg.exe" : "hexdbg";

const { platformDir } = require("./tools/platform");

/**
 * The adapter to run: the `hexdbg.adapterPath` setting, else the build bundled in this
 * extension, else `hexdbg` on PATH. The answer says where it came from, for the error.
 */
function findAdapter(extensionPath, setting) {
  const tried = [];
  if (setting) {
    if (fs.existsSync(setting)) return { path: setting, tried };
    tried.push(`hexdbg.adapterPath: ${setting} (not found)`);
  }
  const bundled = path.join(extensionPath, "bin", platformDir(), EXE);
  if (fs.existsSync(bundled)) return { path: bundled, tried };
  tried.push(`bundled: ${bundled} (not found)`);
  for (const dir of (process.env.PATH || "").split(path.delimiter)) {
    if (!dir) continue;
    const candidate = path.join(dir, EXE);
    if (fs.existsSync(candidate)) return { path: candidate, tried };
  }
  tried.push(`${EXE} on PATH (not found)`);
  return { path: null, tried };
}

/**
 * `pipeTransport`: the adapter's command line on the far side, run through `pipeProgram`.
 * With `quoteArgs` (the default) an argument with a space or a quote is double-quoted, for a
 * pipe program that hands the far side one command string to its shell (ssh does);
 * `docker exec` and `kubectl exec` pass an argv through and want `quoteArgs: false`.
 */
function pipeCommand(pipe, tail) {
  const quote = (a) => (pipe.quoteArgs === false || !/[\s"']/.test(a) ? a : `"${a.replace(/(["\\$`])/g, "\\$1")}"`);
  return { command: pipe.pipeProgram, args: [...(pipe.pipeArgs || []), ...tail.map(quote)], options: { cwd: pipe.pipeCwd || undefined, env: pipe.pipeEnv ? { ...process.env, ...pipe.pipeEnv } : undefined } };
}

/** `ps` through the pipe: the far side's processes, `{ pid, name, command }`. */
function listRemoteProcesses(pipe) {
  const { command, args, options } = pipeCommand({ ...pipe, quoteArgs: false }, ["ps", "-A", "-ww", "-o", "pid=", "-o", "args="]);
  return parsePs(cp.execFileSync(command, args, { ...options, encoding: "utf8", maxBuffer: 64 << 20, timeout: 30000 }));
}

function parsePs(out) {
  return out
    .split("\n")
    .map((line) => line.match(/^\s*(\d+)\s+(.*)$/))
    .filter(Boolean)
    .map(([, pid, command]) => ({ pid: Number(pid), name: path.basename(command.split(" ")[0] || ""), command }));
}

/** Every process this user can see: `{ pid, name, command }`. */
function listProcesses() {
  if (process.platform === "win32") {
    const out = cp.execFileSync("powershell.exe", ["-NoProfile", "-Command", "Get-CimInstance Win32_Process | Select-Object ProcessId,Name,CommandLine | ConvertTo-Json -Compress"], { encoding: "utf8", maxBuffer: 64 << 20 });
    const rows = JSON.parse(out || "[]");
    return (Array.isArray(rows) ? rows : [rows]).map((r) => ({ pid: r.ProcessId, name: r.Name || "", command: r.CommandLine || "" }));
  }
  // `comm=` is cut at 15 characters on Linux; the name is taken from the command line's first
  // word instead, which is the whole path.
  const out = cp.execFileSync("ps", ["-A", "-ww", "-o", "pid=", "-o", "args="], { encoding: "utf8", maxBuffer: 64 << 20 });
  return parsePs(out).filter((p) => p.pid !== process.pid);
}

/** Whether a process looks like .NET: `dotnet` itself, or a command naming a .dll. */
function looksDotnet(p) {
  return /^dotnet(\.exe)?$/i.test(p.name) || /\.dll(\s|"|$)/i.test(p.command);
}

/** `${command:pickProcess}`: a quick pick, .NET-looking processes first; the pid as a string. */
async function pickProcess() {
  return pickFrom(listProcesses);
}

/**
 * `${command:pickRemoteProcess}`: the same, of the processes on the far side of the
 * configuration's `pipeTransport` (VS Code passes a command in a configuration the
 * configuration).
 */
async function pickRemoteProcess(config) {
  const pipe = config && config.pipeTransport;
  if (!pipe || !pipe.pipeProgram) {
    vscode.window.showErrorMessage("hexdbg: ${command:pickRemoteProcess} needs a pipeTransport in the configuration; ${command:pickProcess} picks a local one.");
    return undefined;
  }
  return pickFrom(() => listRemoteProcesses(pipe));
}

async function pickFrom(list) {
  let processes;
  try {
    processes = list();
  } catch (e) {
    vscode.window.showErrorMessage(`hexdbg: could not list processes: ${e.message}`);
    return undefined;
  }
  processes.sort((a, b) => Number(looksDotnet(b)) - Number(looksDotnet(a)) || a.name.localeCompare(b.name) || a.pid - b.pid);
  const picked = await vscode.window.showQuickPick(
    processes.map((p) => ({ label: p.name || String(p.pid), description: String(p.pid), detail: p.command, pid: p.pid })),
    { placeHolder: "Pick the process to attach to", matchOnDescription: true, matchOnDetail: true }
  );
  return picked ? String(picked.pid) : undefined;
}

/**
 * The project F5 debugs when there is no launch.json: the one project file at the top of the
 * workspace folder (else the only one a level below). Its target framework (the first of
 * several) and the built program's path are MSBuild's answer (`-getProperty`), so
 * Directory.Build.props, AssemblyName and OutputPath count as they do in the build.
 */
function findProject(folder) {
  const projectFiles = (dir) => {
    try {
      return fs.readdirSync(dir).filter((f) => /\.(cs|fs|vb)proj$/i.test(f)).map((f) => path.join(dir, f));
    } catch {
      return [];
    }
  };
  let found = projectFiles(folder);
  if (found.length === 0) {
    let dirs = [];
    try {
      dirs = fs.readdirSync(folder, { withFileTypes: true }).filter((d) => d.isDirectory() && !d.name.startsWith(".") && !["bin", "obj", "node_modules"].includes(d.name));
    } catch {}
    found = dirs.flatMap((d) => projectFiles(path.join(folder, d.name)));
  }
  if (found.length !== 1) return { error: found.length === 0 ? "no project file in the workspace folder" : `${found.length} project files (${found.slice(0, 3).map((f) => path.relative(folder, f)).join(", ")}${found.length > 3 ? ", ..." : ""}); a launch.json says which to debug` };
  const file = found[0];
  const ask = (props, extra) => JSON.parse(cp.execFileSync("dotnet", ["msbuild", file, "-nologo", ...extra, ...props.map((p) => `-getProperty:${p}`)], { encoding: "utf8", cwd: path.dirname(file) })).Properties;
  let framework;
  let program;
  try {
    const tf = ask(["TargetFramework", "TargetFrameworks"], []);
    framework = tf.TargetFramework || (tf.TargetFrameworks || "").split(";").map((f) => f.trim()).filter(Boolean)[0];
    if (!framework) return { error: `${path.basename(file)} names no target framework` };
    // One property asked for answers as bare text, not JSON.
    program = cp.execFileSync("dotnet", ["msbuild", file, "-nologo", `-p:TargetFramework=${framework}`, "-p:Configuration=Debug", "-getProperty:TargetPath"], { encoding: "utf8", cwd: path.dirname(file) }).trim();
  } catch (e) {
    return { error: `could not read ${path.basename(file)} with dotnet msbuild: ${e.message.split("\n")[0]}` };
  }
  return { file, dir: path.dirname(file), program, framework };
}

/**
 * The `hexdbg: build` task for a project: `dotnet build` of its first target framework, in
 * Debug, the program `findProject` names. Also what F5 with no launch.json runs.
 */
function buildTask(project, folder) {
  const definition = { type: "hexdbg", task: "build", project: path.relative(folder.uri.fsPath, project.file) };
  const task = new vscode.Task(definition, folder, "build", "hexdbg", new vscode.ProcessExecution("dotnet", ["build", project.file, "-f", project.framework, "-c", "Debug"]), "$msCompile");
  task.group = vscode.TaskGroup.Build;
  return task;
}

/** Run `project`'s build task and wait for it; true on success. */
async function build(project, folder) {
  const execution = await vscode.tasks.executeTask(buildTask(project, folder));
  return new Promise((resolve) => {
    const done = vscode.tasks.onDidEndTaskProcess((e) => {
      if (e.execution === execution) {
        done.dispose();
        resolve(e.exitCode === 0);
      }
    });
  });
}

/**
 * Tasks of type `hexdbg`: a `build` per workspace folder whose project `findProject` finds, so
 * a configuration's `"preLaunchTask": "hexdbg: build"` resolves with no tasks.json; and a
 * tasks.json entry `{ "type": "hexdbg", "task": "build", "project": "src/App.csproj" }` names
 * another project.
 */
const taskProvider = {
  provideTasks() {
    return (vscode.workspace.workspaceFolders || []).flatMap((folder) => {
      const project = findProject(folder.uri.fsPath);
      return project.error ? [] : [buildTask(project, folder)];
    });
  },
  resolveTask(task) {
    const folder = task.scope && task.scope.uri ? task.scope : (vscode.workspace.workspaceFolders || [])[0];
    if (!folder || task.definition.type !== "hexdbg") return undefined;
    const dir = task.definition.project ? path.dirname(path.resolve(folder.uri.fsPath, task.definition.project)) : folder.uri.fsPath;
    const project = findProject(dir);
    if (project.error) return undefined;
    const resolved = buildTask(project, folder);
    resolved.definition = task.definition;
    return resolved;
  },
};

/** What "create a launch.json file" writes: the folder's project, built first by `hexdbg: build`. */
function initialConfigurations(folder) {
  const project = folder && findProject(folder.uri.fsPath);
  if (!project || project.error) return [];
  const rel = (p) => ("${workspaceFolder}/" + path.relative(folder.uri.fsPath, p).split(path.sep).join("/")).replace(/\/$/, "");
  return [
    { name: `hexdbg: ${path.basename(project.program, ".dll")}`, type: "hexdbg", request: "launch", preLaunchTask: "hexdbg: build", program: rel(project.program), args: [], cwd: rel(project.dir), stopAtEntry: false },
    { name: "hexdbg: attach", type: "hexdbg", request: "attach", processId: "${command:pickProcess}" },
  ];
}

function activate(context) {
  context.subscriptions.push(
    vscode.commands.registerCommand("hexdbg.pickProcess", pickProcess),
    vscode.tasks.registerTaskProvider("hexdbg", taskProvider),
    vscode.commands.registerCommand("hexdbg.pickRemoteProcess", pickRemoteProcess),
    vscode.debug.registerDebugAdapterDescriptorFactory("hexdbg", {
      createDebugAdapterDescriptor(session) {
        const pipe = session.configuration.pipeTransport;
        if (pipe) {
          if (!pipe.pipeProgram) throw new Error("hexdbg: pipeTransport needs a pipeProgram (ssh, docker, ...).");
          const { command, args, options } = pipeCommand(pipe, [pipe.debuggerPath || "hexdbg", "--interpreter=vscode"]);
          return new vscode.DebugAdapterExecutable(command, args, options);
        }
        const setting = vscode.workspace.getConfiguration("hexdbg").get("adapterPath");
        const found = findAdapter(context.extensionPath, setting);
        if (!found.path) {
          throw new Error(`hexdbg: the debugger was not found. Looked for: ${found.tried.join("; ")}. Set hexdbg.adapterPath to a hexdbg build.`);
        }
        return new vscode.DebugAdapterExecutable(found.path, ["--interpreter=vscode"]);
      },
    }),
    // The "Run and Debug" list: the workspace's project, offered without a launch.json.
    vscode.debug.registerDebugConfigurationProvider("hexdbg", {
      provideDebugConfigurations(folder) {
        const project = folder && findProject(folder.uri.fsPath);
        if (!project || project.error) return [];
        return [{ name: `hexdbg: ${path.basename(project.program, ".dll")}`, type: "hexdbg", request: "launch", program: project.program, args: [], cwd: project.dir, stopAtEntry: false }];
      }
    }, vscode.DebugConfigurationProviderTriggerKind.Dynamic),
    // "create a launch.json file": the folder's project, built first by the provided task.
    vscode.debug.registerDebugConfigurationProvider("hexdbg", {
      provideDebugConfigurations: initialConfigurations,
    }, vscode.DebugConfigurationProviderTriggerKind.Initial),
    // Every start: an empty configuration (F5 with no launch.json) becomes the project's.
    // launch.json itself starts from package.json's initialConfigurations.
    vscode.debug.registerDebugConfigurationProvider("hexdbg", {
      async resolveDebugConfiguration(folder, config) {
        // F5 with no launch.json sends an empty configuration (or one with only a type, or
        // `noDebug`); a launch with no program is completed the same way, its own settings kept.
        if (config.request === "attach" || config.program) return config;
        const ws = folder || (vscode.workspace.workspaceFolders || [])[0];
        if (!ws) {
          vscode.window.showErrorMessage("hexdbg: open a folder with a .NET project, or add a launch.json.");
          return undefined;
        }
        const project = findProject(ws.uri.fsPath);
        if (project.error) {
          vscode.window.showErrorMessage(`hexdbg: ${project.error}.`);
          return null; // null: VS Code opens launch.json
        }
        if (!(await build(project, ws))) {
          vscode.window.showErrorMessage(`hexdbg: the build of ${path.basename(project.file)} failed; see the terminal.`);
          return undefined;
        }
        return { name: `hexdbg: ${path.basename(project.program, ".dll")}`, args: [], cwd: project.dir, ...config, type: "hexdbg", request: "launch", program: project.program };
      }
    })
  );
  // The extension's API (`ext.activate()`'s answer), for its test.
  return { findAdapter, findProject, listProcesses, listRemoteProcesses, pipeCommand, looksDotnet, platformDir, taskProvider, initialConfigurations };
}

module.exports = { activate, deactivate() {}, findAdapter, findProject, listProcesses, listRemoteProcesses, pipeCommand, looksDotnet, platformDir };
