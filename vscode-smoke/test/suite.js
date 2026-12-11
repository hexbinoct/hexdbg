// The smoke test proper, run inside VS Code's extension host. It drives the REAL debug
// client (breakpoints set through the editor API, a launch through startDebugging) and then
// asks what the UI asks. Every check is recorded rather than thrown at once, so one run
// reports everything that is wrong; the run fails at the end if anything did.
//
// Two sessions:
//   linq  -- difftest's Linq corpus: stop, stack, locals, evaluate in every context
//            (watch, hover, repl), lambdas over objects, a refusal, step over and what the
//            line's calls returned, run to end.
//   smoke -- vscode-smoke/debuggee: a conditional breakpoint, a logpoint, a hit-count
//            breakpoint, breakpointLocations, breakpoints changed while running, step in /
//            step out, a first-chance exception with exceptionInfo, pause in a spinning
//            loop, setVariable to end it, and the exit code.
//   more  -- the same debuggee with `more`: a function breakpoint, setExpression, two
//            threads stopping at one breakpoint, a step over an await and the [Async]
//            frame of its awaiting caller, and a restart (DAP `restart`, the same session).
//   attach -- the same debuggee with `attach`, started by the test and attached by pid.
//   funceval -- difftest's FuncEval corpus with `funcEval: "onRequest"`: a static whose type
//            initializer has not run is a lazy node, expanding it runs it, `repl` asks too;
//            calls, escalation and rendering offered and made; (step 5) a string set and
//            a property's setter run through setExpression and setVariable; and conditional
//            breakpoints whose conditions make a call (one holds and stops, one does not).
//   embedded -- difftest's Embedded corpus, whose sources exist only in its PDB: frames
//            carry a sourceReference and VS Code opens the stop through `source`; modules,
//            loadedSources and their events.
//   goto  -- difftest's Goto corpus: "Jump to Cursor" (gotoTargets/goto) over a statement,
//            the goto stop and fresh values; a for header's targets; a refusal named.
//   memory -- difftest's Memory corpus: memoryReference on variables and evaluations, and
//            VS Code's own debug-memory file system reading and writing through them
//            (readMemory/writeMemory): an array's elements, a string's characters, a
//            refusal named, and the program printing what was written.
//   sourcemap -- the Goto corpus with its source copied elsewhere and `sourceFileMap`: a
//            breakpoint in the copy binds, the frame and the editor name the copy.
//   terminal -- difftest's Terminal corpus with `console: "integratedTerminal"`: runInTerminal,
//            the program reads what the test types in VS Code's terminal.
//   inline -- the Goto corpus: a breakpoint at a lambda body's column binds and stops in it.
//   sourcelink -- difftest's SourceLinked corpus, whose sources are only at the URLs its
//            PDB's SourceLink map names (a server this test runs on loopback): VS Code opens
//            the stop through `source`, fetched then and not before; a 404 refused.
//   disasm -- difftest's Disasm corpus: VS Code's disassembly view (disassemble around the
//            frame's instructionPointerReference), a step by instruction from it, and an
//            instruction breakpoint mid-line.
//   children -- difftest's Children corpus with `autoAttachChildProcesses`: the adapter's
//            `startDebugging`, VS Code's child session for the program the parent starts,
//            and that child stopped on the first statement of its own Main.
const vscode = require("vscode");
const path = require("path");
const fs = require("fs");
const childProcess = require("child_process");
const ext = require("../extension.js");

const REPO = path.resolve(__dirname, "..", "..");
const LINQ_DIR = path.join(REPO, "difftest", "corpus", "Linq");
const SMOKE_DIR = path.join(REPO, "vscode-smoke", "debuggee");
const FUNCEVAL_DIR = path.join(REPO, "difftest", "corpus", "FuncEval");
const GOTO_DIR = path.join(REPO, "difftest", "corpus", "Goto");
const MEMORY_DIR = path.join(REPO, "difftest", "corpus", "Memory");
const DISASM_DIR = path.join(REPO, "difftest", "corpus", "Disasm");

const http = require("http");
const os = require("os");

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function until(what, predicate, timeoutMs) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    const hit = predicate();
    if (hit) return hit;
    await sleep(100);
  }
  throw new Error(`timed out after ${timeoutMs} ms waiting for ${what}`);
}

/** The first DAP event of a kind the adapter sent at or after traffic index `from`. */
/**
 * Whether two paths name one file. VS Code spells a Windows drive letter in lower case
 * (`Uri.fsPath`), `os.tmpdir()` in upper case, and Windows compares paths without case.
 */
function samePath(a, b) {
  if (typeof a !== "string" || typeof b !== "string") return false;
  return process.platform === "win32" ? a.toLowerCase() === b.toLowerCase() : a === b;
}

function eventAfter(kind, from) {
  for (let i = from; i < ext.traffic.length; i++) {
    const t = ext.traffic[i];
    if (t.dir === "<-" && t.m.type === "event" && t.m.event === kind) return { index: i, body: t.m.body || {} };
  }
  return null;
}

/** The first response to `command` at or after traffic index `from`, as `{ index, m }`. */
function responseAfter(command, from) {
  for (let i = from; i < ext.traffic.length; i++) {
    const t = ext.traffic[i];
    if (t.dir === "<-" && t.m.type === "response" && t.m.command === command) return { index: i, m: t.m };
  }
  return null;
}

/** Every stdout the debuggee wrote at or after `from`, joined. */
function outputAfter(from) {
  return ext.traffic
    .slice(from)
    .filter((t) => t.dir === "<-" && t.m.type === "event" && t.m.event === "output")
    .map((t) => t.m.body.output)
    .join("");
}

/** 0-based line of the first line containing `marker`. */
function lineOf(file, marker) {
  const at = fs.readFileSync(file, "utf8").split(/\r?\n/).findIndex((l) => l.includes(marker));
  if (at < 0) throw new Error(`no '${marker}' in ${file}`);
  return at;
}

function breakpointAt(file, line0, condition, hitCondition, logMessage) {
  const uri = vscode.Uri.file(file);
  return new vscode.SourceBreakpoint(new vscode.Location(uri, new vscode.Position(line0, 0)), true, condition, hitCondition, logMessage);
}

/** Every `output` event of a category the adapter sent at or after `from`. */
function outputsAfter(kind, from) {
  return ext.traffic
    .slice(from)
    .filter((t) => t.dir === "<-" && t.m.type === "event" && t.m.event === "output" && (t.m.body || {}).category === kind)
    .map((t) => t.m.body);
}

/** Every `stopped` event the adapter sent at or after `from`. */
function stopsAfter(from) {
  return ext.traffic.slice(from).filter((t) => t.dir === "<-" && t.m.type === "event" && t.m.event === "stopped").map((t) => t.m.body);
}

function clearBreakpoints() {
  vscode.debug.removeBreakpoints(vscode.debug.breakpoints);
}

async function launch(name, program, args) {
  return vscode.debug.startDebugging(vscode.workspace.workspaceFolders[0], {
    type: "hexdbg",
    request: "launch",
    name,
    program,
    args: args || [],
    cwd: path.dirname(program),
    justMyCode: true,
  });
}

/** Resume or step, then wait for the next stop; answers the stopped event's body. */
async function andStop(session, command, args, what, timeoutMs = 30000) {
  const from = ext.traffic.length;
  await session.customRequest(command, args);
  return (await until(what, () => eventAfter("stopped", from), timeoutMs)).body;
}

async function topFrame(session, threadId) {
  const trace = await session.customRequest("stackTrace", { threadId, startFrame: 0, levels: 20 });
  return trace.stackFrames;
}

async function evaluate(session, frameId, expression, context) {
  try {
    const r = await session.customRequest("evaluate", { expression, frameId, context });
    return { ok: true, result: r.result, type: r.type };
  } catch (e) {
    return { ok: false, error: e && e.message ? e.message : String(e) };
  }
}

async function waitForEnd(from) {
  await until("the session to end", () => eventAfter("terminated", from), 30000);
  await until("no active session", () => !vscode.debug.activeDebugSession, 10000);
}

// ---- session 1: the Linq corpus --------------------------------------------------------

async function linqSession(check) {
  const source = path.join(LINQ_DIR, "Program.cs");
  const program = path.join(LINQ_DIR, "bin", "Debug", "net10.0", "Linq.dll");
  const lines = fs.readFileSync(source, "utf8").split(/\r?\n/);
  const markerLine = lineOf(source, "// BREAK: linq");
  let firstStatementLine = markerLine;
  while (firstStatementLine > 0 && !lines[firstStatementLine].trimStart().startsWith("Console.WriteLine")) firstStatementLine--;

  check("program is built", fs.existsSync(program), program);
  await vscode.window.showTextDocument(await vscode.workspace.openTextDocument(source));
  clearBreakpoints();
  vscode.debug.addBreakpoints([breakpointAt(source, markerLine)]);

  const from = ext.traffic.length;
  check("startDebugging accepted", await launch("hexdbg smoke: linq", program));
  const stop = (await until("the breakpoint stop", () => eventAfter("stopped", from), 90000)).body;
  check("stopped reason is breakpoint", stop.reason === "breakpoint", stop);
  const threadId = stop.threadId;
  // Give the UI time to make its own requests: those are what this test exists to record.
  await sleep(3000);

  const session = vscode.debug.activeDebugSession;
  check("an active session", !!session);
  const top = (await topFrame(session, threadId))[0];
  check("top frame is Main", /Main/.test(top.name), top.name);
  check("top frame line is the statement's first line", top.line === firstStatementLine + 1, { got: top.line, want: firstStatementLine + 1 });
  check("top frame has the source path", top.source && path.resolve(top.source.path || "") === path.resolve(source), top.source);

  const scopes = await session.customRequest("scopes", { frameId: top.id });
  check("a Locals scope", scopes.scopes.length > 0, scopes.scopes.map((s) => s.name));
  const locals = await session.customRequest("variables", { variablesReference: scopes.scopes[0].variablesReference });
  const names = locals.variables.map((v) => v.name);
  for (const want of ["nums", "words", "people", "indexOver40", "youngest"]) check(`local ${want} is listed`, names.includes(want), names);
  const people = locals.variables.find((v) => v.name === "people");
  if (people && people.variablesReference) {
    const kids = await session.customRequest("variables", { variablesReference: people.variablesReference });
    check("people expands to its three elements", kids.variables.filter((v) => /^\[\d+\]$/.test(v.name)).length === 3, kids.variables.map((v) => `${v.name}=${v.value}`));
  }

  const expectations = [
    ["indexOver40", "watch", "2"],
    ["nums.Count", "hover", "5"],
    ["nums.Last(n => n > 4)", "watch", "7"],
    ["people.FindIndex(p => p.Age > 40)", "watch", "2"],
    ["people.Exists(p => p.Name.Length == 2)", "repl", "true"],
    ["people[1].Name", "hover", "\"Bo\""],
    ["1 + 2 * 3", "repl", "7"],
  ];
  for (const [expr, ctx, want] of expectations) {
    const got = await evaluate(session, top.id, expr, ctx);
    check(`evaluate ${expr} (${ctx}) = ${want}`, got.ok && got.result === want, got);
  }
  // Until func-eval's step 5 this was the refusal: `"B"` is a string the interpretation built,
  // and no call could be handed one. Now the string is made in the program for the call
  // that takes it, so a Debug Console evaluation answers (sharpdbg's answer).
  const made = await evaluate(session, top.id, "people.Exists(p => p.Name.StartsWith(\"B\"))", "repl");
  check("a call taking a string literal is made with a string made in the program (repl)", made.ok && made.result === "true", made);
  // Completions (2026-10-24): what the Debug Console offers at the cursor, read without
  // running anything; VS Code sends 1-based columns, and `start` comes back in them.
  const completed = await session.customRequest("completions", { frameId: top.id, text: "people.Co", column: 10 });
  const labels = (completed.targets || []).map((t) => t.label);
  check("completions after people.Co offer Count and Contains", labels.includes("Count") && labels.includes("Contains"), labels);
  const count = (completed.targets || []).find((t) => t.label === "Count");
  check("a completion replaces the typed prefix (1-based start 8, length 2)", !!count && count.start === 8 && count.length === 2, count);
  const value = await evaluate(session, top.id, "nums.Count, h", "watch");
  check("a watch format specifier: nums.Count, h = 0x00000005", value.ok && value.result === "0x00000005", value);
  const refused = await evaluate(session, top.id, "p => p.Age", "watch");
  check("an expression with no value fails with a message, not a crash", !refused.ok && /not evaluated/.test(refused.error || ""), refused);

  const stepped = await andStop(session, "next", { threadId }, "the step stop");
  check("next stops with reason step", stepped.reason === "step", stepped);
  const after = (await topFrame(session, threadId))[0];
  check("next moved past the statement", after.line > markerLine + 1, after.line);
  // Return values on a step over (2026-10-24, ROADMAP §4C): what the statement's calls
  // returned, listed first in Locals as VS lists them in Autos -- `$returnValue` the last
  // (the interpolated string, built by `ToStringAndClear`), then a row per call.
  const afterScopes = await session.customRequest("scopes", { frameId: after.id });
  const afterLocals = (await session.customRequest("variables", { variablesReference: afterScopes.scopes[0].variablesReference })).variables;
  const shown = afterLocals.map((v) => `${v.name}=${v.value}`);
  const rv = afterLocals[0];
  check("after next, $returnValue is the first row and is the line's string", !!rv && rv.name === "$returnValue" && rv.type === "string" && rv.value.startsWith("\"[linq] "), shown);
  const built = afterLocals.find((v) => v.name === "DefaultInterpolatedStringHandler.ToStringAndClear returned");
  check("after next, each call's value is a '<Type>.<Method> returned' row", !!built && !!rv && built.value === rv.value && afterLocals.some((v) => v.name === "Person.get_Name returned"), shown);

  const beforeContinue = ext.traffic.length;
  await session.customRequest("continue", { threadId });
  await waitForEnd(beforeContinue);
  check("the program ran to its end", !!eventAfter("exited", beforeContinue), eventAfter("exited", beforeContinue));
}

// ---- session 2: the smoke target --------------------------------------------------------

async function smokeSession(check) {
  const source = path.join(SMOKE_DIR, "Program.cs");
  const program = path.join(SMOKE_DIR, "bin", "Debug", "net10.0", "Smoke.dll");
  check("smoke target is built", fs.existsSync(program), program);
  await vscode.window.showTextDocument(await vscode.workspace.openTextDocument(source));

  // Three breakpoints set before the launch, so VS Code sends them in one setBreakpoints:
  // a conditional breakpoint in the first loop, which must stop once, on the iteration
  // the condition names, and not on the three before it; a logpoint on the first line of
  // the second loop, which must write six times and never stop; and a hit-count
  // breakpoint on its second line, which must stop on every second iteration.
  const logLine = lineOf(source, "SMOKE: logpoint");
  const hitLine = lineOf(source, "SMOKE: hit-count");
  clearBreakpoints();
  vscode.debug.addBreakpoints([
    breakpointAt(source, lineOf(source, "SMOKE: conditional"), "i == 3"),
    breakpointAt(source, logLine, undefined, undefined, "product={product} j={j} {missing} {{literal}}"),
    breakpointAt(source, hitLine, undefined, "% 2"),
  ]);
  const from = ext.traffic.length;
  check("startDebugging accepted", await launch("hexdbg smoke: target", program));
  const stop = (await until("the conditional stop", () => eventAfter("stopped", from), 90000)).body;
  const session = vscode.debug.activeDebugSession;
  let threadId = stop.threadId;
  check("conditional breakpoint stops with reason breakpoint", stop.reason === "breakpoint", stop);
  let frame = (await topFrame(session, threadId))[0];
  for (const [expr, want] of [["i", "3"], ["total", "5"]]) {
    const got = await evaluate(session, frame.id, expr, "watch");
    check(`at the conditional stop, ${expr} = ${want}`, got.ok && got.result === want, got);
  }

  // breakpointLocations, as VS Code asks it for inline candidates (1-based lines): the
  // logpoint's line binds to itself, with a column; a range from the `for` header to the
  // hit-count line answers the header, the `{` (a point of its own) and the two body
  // lines, once each; a line past the end of the file has none.
  try {
    const one = await session.customRequest("breakpointLocations", { source: { path: source }, line: logLine + 1 });
    check("breakpointLocations answers the logpoint line", one.breakpoints.length === 1 && one.breakpoints[0].line === logLine + 1 && one.breakpoints[0].column > 1, one);
    const range = await session.customRequest("breakpointLocations", { source: { path: source }, line: logLine - 1, endLine: hitLine + 1 });
    // Every line with code, in order; the `for` header with its three statements (its inline
    // positions, 2026-10-24), every other line once.
    check("breakpointLocations over the loop answers each line, the for header's three parts", range.breakpoints.map((b) => b.line).join(",") === [logLine - 1, logLine - 1, logLine - 1, logLine, logLine + 1, hitLine + 1].join(","), range);
    const none = await session.customRequest("breakpointLocations", { source: { path: source }, line: 100000 });
    check("breakpointLocations past the end answers nothing", none.breakpoints.length === 0, none);
  } catch (e) {
    check("breakpointLocations is answered", false, String(e && e.message));
  }

  // The hit-count breakpoint: iterations 2, 4 and 6, each with the logpoint having
  // written once more per iteration and never having stopped.
  const beforeLoop = ext.traffic.length;
  let s;
  for (const j of [2, 4, 6]) {
    s = await andStop(session, "continue", { threadId }, `the hit-count stop at j=${j}`);
    threadId = s.threadId;
    frame = (await topFrame(session, threadId))[0];
    const got = await evaluate(session, frame.id, "j", "watch");
    check(`hit-count % 2 stops at j=${j}`, s.reason === "breakpoint" && frame.line === hitLine + 1 && got.ok && got.result === String(j), { stop: s, line: frame.line, got });
  }
  const logs = outputsAfter("console", beforeLoop);
  check("the logpoint wrote once per iteration and stopped for none", logs.length === 6 && stopsAfter(beforeLoop).length === 3, logs.map((l) => l.output));
  // product is the value before the multiply: 1, 1, 2, 6, 24, 120.
  const wantLogs = [1, 1, 2, 6, 24, 120].map((p, i) => `product=${p} j=${i + 1} {`);
  check("the logpoint renders each expression at its hit", logs.every((l, i) => (l.output || "").startsWith(wantLogs[i])), logs.map((l) => l.output));
  check("a refused expression renders its refusal in braces, and {{ }} are braces", logs.every((l) => /\{[^}]*'missing'[^}]*\} \{literal\}\n$/.test(l.output || "")), logs.map((l) => l.output));
  check("the logpoint's output names its source and line", logs.every((l) => l.source && path.resolve(l.source.path) === path.resolve(source) && l.line === logLine + 1), logs.map((l) => [l.source && l.source.path, l.line]));

  // Breakpoints changed while stopped: VS Code re-sends setBreakpoints for the file.
  clearBreakpoints();
  vscode.debug.addBreakpoints([breakpointAt(source, lineOf(source, "SMOKE: step-in"))]);
  await sleep(500);
  s = await andStop(session, "continue", { threadId }, "the step-in line");
  check("the breakpoint set while stopped is hit", s.reason === "breakpoint" && (await topFrame(session, s.threadId))[0].line === lineOf(source, "SMOKE: step-in") + 1, s);
  threadId = s.threadId;

  s = await andStop(session, "stepIn", { threadId }, "step in");
  frame = (await topFrame(session, threadId))[0];
  check("stepIn lands in Twice", s.reason === "step" && /Twice/.test(frame.name), { reason: s.reason, frame: frame.name, line: frame.line });
  s = await andStop(session, "stepOut", { threadId }, "step out");
  frame = (await topFrame(session, threadId))[0];
  check("stepOut returns to Main", s.reason === "step" && /Main/.test(frame.name), { reason: s.reason, frame: frame.name, line: frame.line });

  // A first-chance exception: only the "all" filter stops for one the program catches.
  clearBreakpoints();
  await session.customRequest("setExceptionBreakpoints", { filters: ["all"] });
  s = await andStop(session, "continue", { threadId }, "the exception stop");
  check("an 'all' exception filter stops with reason exception", s.reason === "exception", s);
  try {
    const info = await session.customRequest("exceptionInfo", { threadId });
    check("exceptionInfo names the exception", /InvalidOperationException/.test(info.exceptionId || ""), info);
  } catch (e) {
    check("exceptionInfo names the exception", false, String(e && e.message));
  }
  await session.customRequest("setExceptionBreakpoints", { filters: [] });

  // Pause a thread that is spinning, find the loop's frame, end the loop by writing its
  // local, and let the program finish.
  const running = ext.traffic.length;
  await session.customRequest("continue", { threadId });
  await sleep(1500);
  check("the program is running before pause", !eventAfter("stopped", running));
  s = await andStop(session, "pause", { threadId }, "the pause stop");
  check("pause stops with reason pause", s.reason === "pause", s);
  threadId = s.threadId || threadId;
  const frames = await topFrame(session, threadId);
  const spin = frames.find((f) => /Spin/.test(f.name));
  check("the paused stack shows Spin", !!spin, frames.map((f) => f.name));
  if (spin) {
    const scopes = await session.customRequest("scopes", { frameId: spin.id });
    const ref = scopes.scopes[0].variablesReference;
    const vars = await session.customRequest("variables", { variablesReference: ref });
    const keep = vars.variables.find((v) => v.name === "keepGoing");
    check("keepGoing is true while spinning", keep && keep.value === "true", vars.variables.map((v) => `${v.name}=${v.value}`));
    try {
      const set = await session.customRequest("setVariable", { variablesReference: ref, name: "keepGoing", value: "false" });
      check("setVariable keepGoing = false", set.value === "false", set);
    } catch (e) {
      check("setVariable keepGoing = false", false, String(e && e.message));
    }
  }
  const end = ext.traffic.length;
  await session.customRequest("continue", { threadId });
  await waitForEnd(end);
  const exited = eventAfter("exited", end);
  check("the program exits with code 0", exited && exited.body.exitCode === 0, exited);
  check("the program saw its loop run", /\[smoke\] spun True/.test(outputAfter(from)), outputAfter(from));
}

// ---- session 3: the smoke target's second road --------------------------------------------

async function moreSession(check) {
  const source = path.join(SMOKE_DIR, "Program.cs");
  const program = path.join(SMOKE_DIR, "bin", "Debug", "net10.0", "Smoke.dll");
  await vscode.window.showTextDocument(await vscode.workspace.openTextDocument(source));

  // A function breakpoint (VS Code sends setFunctionBreakpoints), the worker line both
  // threads reach together, and the await line.
  const workerLine = lineOf(source, "SMOKE: worker");
  const awaitLine = lineOf(source, "SMOKE: await");
  clearBreakpoints();
  vscode.debug.addBreakpoints([
    new vscode.FunctionBreakpoint("Describe"),
    breakpointAt(source, workerLine),
    breakpointAt(source, awaitLine),
  ]);
  const from = ext.traffic.length;
  check("startDebugging accepted", await launch("hexdbg smoke: more", program, ["more"]));
  let s = (await until("the function breakpoint stop", () => eventAfter("stopped", from), 90000)).body;
  const session = vscode.debug.activeDebugSession;
  let threadId = s.threadId;
  let frame = (await topFrame(session, threadId))[0];
  // A function breakpoint binds to the method's first sequence point, which in a Debug
  // build is its opening brace: between the declaration and the first statement.
  const declared = lineOf(source, "static string Describe") + 1;
  check("the function breakpoint stops in Describe", s.reason === "breakpoint" && /Describe/.test(frame.name) && frame.line > declared && frame.line <= lineOf(source, "SMOKE: describe") + 1, { stop: s, frame: frame.name, line: frame.line });
  const sent = ext.traffic.slice(from).find((t) => t.dir === "->" && t.m.command === "setFunctionBreakpoints" && t.m.arguments.breakpoints.length);
  check("VS Code sent the function breakpoint", sent && sent.m.arguments.breakpoints.some((b) => b.name === "Describe"), sent && sent.m.arguments);

  // setExpression, as the Watch view's "Set Value" sends it.
  let got = await evaluate(session, frame.id, "n", "watch");
  check("n = 7 before the set", got.ok && got.result === "7", got);
  try {
    const set = await session.customRequest("setExpression", { expression: "n", value: "8", frameId: frame.id });
    check("setExpression n = 8 answers the new value", set.value === "8", set);
  } catch (e) {
    check("setExpression n = 8 answers the new value", false, String(e && e.message));
  }
  got = await evaluate(session, frame.id, "n", "watch");
  check("n reads back 8", got.ok && got.result === "8", got);

  // Two threads released by one barrier onto one breakpoint: two stops, one per thread,
  // each with its own k, and the thread list naming both workers at the first.
  const ks = [];
  const tids = [];
  for (const which of ["first", "second"]) {
    s = await andStop(session, "continue", { threadId }, `the ${which} worker stop`);
    threadId = s.threadId;
    frame = (await topFrame(session, threadId))[0];
    const k = await evaluate(session, frame.id, "k", "watch");
    ks.push(k.ok ? k.result : `(${k.error})`);
    tids.push(threadId);
    check(`the ${which} worker stops on the worker line`, s.reason === "breakpoint" && /Worker/.test(frame.name) && frame.line === workerLine + 1, { stop: s, frame: frame.name, line: frame.line });
    if (which === "first") {
      const threads = await session.customRequest("threads");
      const names = threads.threads.map((t) => t.name);
      check("the thread list names both workers", names.includes("worker-0") && names.includes("worker-1"), names);
    }
  }
  check("the two worker stops are two threads, k 0 and 1", tids[0] !== tids[1] && [...ks].sort().join(",") === "0,1", { tids, ks });

  // A step over an await lands on the next line of More, on whichever thread resumes it.
  s = await andStop(session, "continue", { threadId }, "the await line");
  threadId = s.threadId;
  frame = (await topFrame(session, threadId))[0];
  check("stopped on the await line", s.reason === "breakpoint" && frame.line === awaitLine + 1, { stop: s, line: frame.line });
  const beforeStep = ext.traffic.length;
  s = await andStop(session, "next", { threadId }, "the step over the await");
  threadId = s.threadId;
  frame = (await topFrame(session, threadId))[0];
  check("next over the await lands on the line after it, in More", s.reason === "step" && /More/.test(frame.name) && frame.line === lineOf(source, "SMOKE: after-await") + 1, { stop: s, frame: frame.name, line: frame.line });

  // The awaiting caller (ROADMAP 4E): More resumed on a pool thread, and Awaiting, which
  // awaits it, is on no stack. It is the last frame, an [Async] frame at its await, and its
  // hoisted local reads through scopes and evaluate. VS Code's own fetch of the rest of the
  // stack (startFrame past the top) gets it too.
  const whole = await session.customRequest("stackTrace", { threadId, startFrame: 0, levels: 0 });
  const awaiting = whole.stackFrames[whole.stackFrames.length - 1] || {};
  check("the awaiting caller is the last frame: [Async] Awaiting, on its await", awaiting.name === "[Async] Smoke.Program.Awaiting()" && awaiting.line === lineOf(source, "SMOKE: awaits-more") + 1 && /Program\.cs$/.test((awaiting.source || {}).path || "") && whole.totalFrames === whole.stackFrames.length, { name: awaiting.name, line: awaiting.line, source: awaiting.source, total: whole.totalFrames });
  try {
    const scopes = await session.customRequest("scopes", { frameId: awaiting.id });
    const vars = await session.customRequest("variables", { variablesReference: scopes.scopes[0].variablesReference });
    const caller = vars.variables.find((v) => v.name === "caller");
    check("the [Async] frame's locals are its state machine's: caller = \"awaiting\"", caller && caller.value === "\"awaiting\"", vars.variables.map((v) => `${v.name}=${v.value}`));
  } catch (e) {
    check("the [Async] frame's locals are its state machine's: caller = \"awaiting\"", false, String(e));
  }
  got = await evaluate(session, awaiting.id, "caller.Length", "watch");
  check("evaluate in the [Async] frame reads its hoisted local", got.ok && got.result === "8", got);
  // VS Code asks for the top frame, then for the rest from startFrame 1 (this file's own
  // requests all start at 0).
  const vsFetched = await until("VS Code's fetch of the frames below the top", () => {
    const asked = ext.traffic.slice(beforeStep).filter((t) => t.dir === "->" && t.m.command === "stackTrace" && t.m.arguments.startFrame > 0).map((t) => t.m.seq);
    return ext.traffic.slice(beforeStep).find((t) => t.dir === "<-" && t.m.type === "response" && asked.includes(t.m.request_seq) && (t.m.body.stackFrames || []).some((f) => f.name === awaiting.name));
  }, 10000).catch(() => null);
  check("VS Code's own fetch of the stack listed the [Async] frame", !!vsFetched, ext.traffic.slice(beforeStep).filter((t) => t.m.command === "stackTrace").map((t) => ({ dir: t.dir, args: t.m.arguments, total: t.m.body && t.m.body.totalFrames })));
  check("the setExpression took: the program printed n=8", /\[smoke\] n=8/.test(outputAfter(from)), outputAfter(from));

  // Restart. Since 2026-10-24 hexdbg advertises supportsRestartRequest, so VS Code sends
  // `restart` with the configuration instead of emulating it (terminate, a new adapter, a
  // new launch): the same session goes on, no `terminated` in between, and the program
  // stops at the function breakpoint again, which the adapter kept.
  const beforeRestart = ext.traffic.length;
  await vscode.commands.executeCommand("workbench.action.debug.restart");
  s = (await until("the stop after restart", () => eventAfter("stopped", beforeRestart), 90000)).body;
  const restarted = vscode.debug.activeDebugSession;
  const asked = ext.traffic.slice(beforeRestart).filter((t) => t.dir === "->" && ["initialize", "launch", "restart"].includes(t.m.command)).map((t) => t.m.command);
  check("VS Code sent restart, not a new initialize and launch", asked.join(",") === "restart", asked);
  check("the session was not ended by the restart", !eventAfter("terminated", beforeRestart), eventAfter("terminated", beforeRestart));
  frame = (await topFrame(restarted, s.threadId))[0];
  check("the restarted program stops in Describe again", s.reason === "breakpoint" && /Describe/.test(frame.name), { stop: s, frame: frame.name });

  clearBreakpoints();
  await sleep(500);
  const end = ext.traffic.length;
  await restarted.customRequest("continue", { threadId: s.threadId });
  await waitForEnd(end);
  const exited = eventAfter("exited", end);
  check("the restarted program runs to exit code 0", exited && exited.body.exitCode === 0, exited);
  check("and was untouched by the first run's set: n=7", /\[smoke\] n=7/.test(outputAfter(end)), outputAfter(end));
}

// ---- session 4: attach -----------------------------------------------------------------

async function attachSession(check) {
  const source = path.join(SMOKE_DIR, "Program.cs");
  const program = path.join(SMOKE_DIR, "bin", "Debug", "net10.0", "Smoke.dll");
  await vscode.window.showTextDocument(await vscode.workspace.openTextDocument(source));
  const attachedLine = lineOf(source, "SMOKE: attached");
  clearBreakpoints();
  vscode.debug.addBreakpoints([breakpointAt(source, attachedLine)]);

  // The program is started by the test, outside any debugger, and waits for one. The same
  // dotnet the adapter's launches use: DOTNET_ROOT's, where the environment names one.
  const dotnet = process.env.DOTNET_ROOT ? path.join(process.env.DOTNET_ROOT, process.platform === "win32" ? "dotnet.exe" : "dotnet") : "dotnet";
  const child = childProcess.spawn(dotnet, [program, "attach"], { cwd: path.dirname(program), stdio: ["ignore", "pipe", "pipe"] });
  let stdout = "";
  child.stdout.on("data", (d) => (stdout += d));
  let exitCode = null;
  child.on("exit", (code) => (exitCode = code));
  try {
    await until("the program to start", () => /\[smoke\] pid/.test(stdout), 30000);
    const from = ext.traffic.length;
    const ok = await vscode.debug.startDebugging(vscode.workspace.workspaceFolders[0], {
      type: "hexdbg",
      request: "attach",
      name: "hexdbg smoke: attach",
      processId: child.pid,
      justMyCode: true,
    });
    check("attach accepted", ok);
    const s = (await until("the stop after attach", () => eventAfter("stopped", from), 60000)).body;
    const session = vscode.debug.activeDebugSession;
    const frame = (await topFrame(session, s.threadId))[0];
    check("the attached program stops on its breakpoint", s.reason === "breakpoint" && /Attached/.test(frame.name) && frame.line === attachedLine + 1, { stop: s, frame: frame.name, line: frame.line });
    const waited = await evaluate(session, frame.id, "waited < 600", "watch");
    check("it did not time out waiting for the debugger", waited.ok && waited.result === "true", { pid: child.pid, waited });
    const end = ext.traffic.length;
    await session.customRequest("continue", { threadId: s.threadId });
    await until("the attached program to exit", () => exitCode !== null, 30000);
    await until("no active session", () => !vscode.debug.activeDebugSession, 15000);
    check("the attached program saw the debugger and exited 0", exitCode === 0 && /\[smoke\] attached True/.test(stdout), { exitCode, stdout });
    check("the session ended when the program did", !!eventAfter("terminated", end) || !!eventAfter("exited", end));
  } finally {
    if (exitCode === null) child.kill();
  }

  // The same, by `processName` (2026-10-24): `dotnet Smoke.dll attach` answers to "Smoke".
  // Built for Linux and macOS only (`engine/src/procs.rs`): on Windows the adapter refuses the
  // attach and says to give a processId, so there the refusal is the check. (Until 2026-12-11
  // this ran on Windows too: the attach was refused, the wait for a stop timed out, and the
  // cleanup's rmSync of the still-held copy threw from `finally`, hiding that timeout.)
  if (process.platform === "win32") {
    const from = ext.traffic.length;
    // A failed attach is shown to the user in a dialog, which the test host refuses to show:
    // startDebugging rejects with that refusal. The adapter's own response is what is checked.
    await vscode.debug
      .startDebugging(vscode.workspace.workspaceFolders[0], { type: "hexdbg", request: "attach", name: "hexdbg smoke: attach by name", processName: `Smoke${process.pid}`, justMyCode: true })
      .catch(() => false);
    const refusal = (await until("the attach-by-name response", () => responseAfter("attach", from), 15000)).m;
    check("attach by processName is refused on Windows, naming processId instead", refusal.success === false && /processId/.test(refusal.message || ""), refusal);
    await until("no active session", () => !vscode.debug.activeDebugSession, 15000);
    return;
  }
  // Run as a copy named for this run, so another run's Smoke on the same machine (another
  // checkout's smoke test) is not a second match: the copy answers to its own name only.
  const unique = `Smoke${process.pid}`;
  const copyDir = fs.mkdtempSync(path.join(require("os").tmpdir(), "hexdbg-byname-"));
  for (const [from, to] of [["Smoke.dll", `${unique}.dll`], ["Smoke.pdb", `${unique}.pdb`], ["Smoke.runtimeconfig.json", `${unique}.runtimeconfig.json`]]) {
    fs.copyFileSync(path.join(path.dirname(program), from), path.join(copyDir, to));
  }
  const byName = childProcess.spawn(dotnet, [path.join(copyDir, `${unique}.dll`), "attach"], { cwd: copyDir, stdio: ["ignore", "pipe", "pipe"] });
  let out2 = "";
  byName.stdout.on("data", (d) => (out2 += d));
  let exit2 = null;
  byName.on("exit", (code) => (exit2 = code));
  try {
    await until("the second program to start", () => /\[smoke\] pid/.test(out2), 30000);
    const from = ext.traffic.length;
    const ok = await vscode.debug.startDebugging(vscode.workspace.workspaceFolders[0], { type: "hexdbg", request: "attach", name: "hexdbg smoke: attach by name", processName: unique, justMyCode: true });
    check("attach by processName accepted", ok);
    const s = (await until("the stop after attach by name", () => eventAfter("stopped", from), 60000)).body;
    const session = vscode.debug.activeDebugSession;
    const frame = (await topFrame(session, s.threadId))[0];
    check("attached by name, it stops on its breakpoint", s.reason === "breakpoint" && /Attached/.test(frame.name), { stop: s, frame: frame.name });
    await session.customRequest("continue", { threadId: s.threadId });
    await until("the program attached by name to exit", () => exit2 !== null, 30000);
    await until("no active session", () => !vscode.debug.activeDebugSession, 15000);
    check("the program attached by name exited 0", exit2 === 0 && /\[smoke\] attached True/.test(out2), { exit2, out2 });
  } finally {
    if (exit2 === null) byName.kill();
    // Windows lets go of an exited program's files a moment after its exit; retried, a file
    // that is still held after two seconds is a failure worth seeing.
    fs.rmSync(copyDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  }

  // A program started paused for a diagnostics client (2026-10-24 Linux, 2026-10-25 macOS):
  // its runtime waits before initialising its debugger, and the attach resumes it, catching
  // it before its first line -- the breakpoint on `Main`'s first statement is hit.
  if (process.platform === "linux" || process.platform === "darwin") {
    clearBreakpoints();
    const firstLine = lineOf(source, 'if (args.Length > 0 && args[0] == "more")');
    vscode.debug.addBreakpoints([breakpointAt(source, firstLine)]);
    const paused = childProcess.spawn(dotnet, [program, "attach"], { cwd: path.dirname(program), stdio: ["ignore", "pipe", "pipe"], env: { ...process.env, DOTNET_DefaultDiagnosticPortSuspend: "1" } });
    let out3 = "";
    paused.stdout.on("data", (d) => (out3 += d));
    let exit3 = null;
    paused.on("exit", (code) => (exit3 = code));
    try {
      // Its socket is named for its pid and start time (field 22 of /proc/<pid>/stat on Linux;
      // on macOS the start in seconds, in $TMPDIR): a dead process's socket under the same pid
      // does not count on Linux. On macOS any socket for the pid is taken, as the start time
      // is not readable from here without a native call.
      const socketOf = () => {
        try {
          if (process.platform === "darwin") {
            return fs.readdirSync(os.tmpdir()).some((n) => n.startsWith(`dotnet-diagnostic-${paused.pid}-`) && n.endsWith("-socket"));
          }
          const start = fs.readFileSync(`/proc/${paused.pid}/stat`, "utf8").split(") ")[1].split(" ")[19];
          return fs.existsSync(`/tmp/dotnet-diagnostic-${paused.pid}-${start}-socket`);
        } catch {
          return false;
        }
      };
      await until("the paused program's diagnostics socket", socketOf, 30000);
      const from = ext.traffic.length;
      const ok = await vscode.debug.startDebugging(vscode.workspace.workspaceFolders[0], { type: "hexdbg", request: "attach", name: "hexdbg smoke: attach paused", processId: paused.pid, justMyCode: true });
      check("attach to a process paused at startup accepted", ok);
      const s = (await until("the stop on Main's first line", () => eventAfter("stopped", from), 60000)).body;
      const session = vscode.debug.activeDebugSession;
      const frame = (await topFrame(session, s.threadId))[0];
      check("caught before its first line: Main's first statement stops", s.reason === "breakpoint" && /Main/.test(frame.name) && frame.line === firstLine + 1 && !/\[smoke\] pid/.test(out3), { stop: s, frame: frame.name, line: frame.line, out3 });
      clearBreakpoints();
      await session.customRequest("continue", { threadId: s.threadId });
      await until("the paused-then-attached program to exit", () => exit3 !== null, 30000);
      await until("no active session", () => !vscode.debug.activeDebugSession, 15000);
      check("it ran to its end once resumed", exit3 === 0 && /\[smoke\] attached True/.test(out3), { exit3, out3 });
    } finally {
      if (exit3 === null) paused.kill();
    }
  }
}

// ---- session 5: func-eval on request ------------------------------------------------------

// difftest's FuncEval corpus under the func-eval setting's default, `onRequest`, given in
// the launch configuration as a user would write it in launch.json (EVALUATOR.md section 8
// question 3, 2026-10-19). A static whose type initializer has not run is offered as a lazy
// node (`presentationHint.lazy`): a watch runs nothing, the client's `variables` request on
// the node is the request and runs it, and a Debug Console (`repl`) evaluation asks too.
// Every initializer in the corpus prints, so "ran nothing" is read from the program's output.
async function funcEvalSession(check) {
  const source = path.join(FUNCEVAL_DIR, "Program.cs");
  const program = path.join(FUNCEVAL_DIR, "bin", "Debug", "net10.0", "FuncEval.dll");
  check("program is built", fs.existsSync(program), program);
  await vscode.window.showTextDocument(await vscode.workspace.openTextDocument(source));
  clearBreakpoints();
  vscode.debug.addBreakpoints([breakpointAt(source, lineOf(source, "// BREAK: funceval"))]);

  const from = ext.traffic.length;
  const started = await vscode.debug.startDebugging(vscode.workspace.workspaceFolders[0], {
    type: "hexdbg",
    request: "launch",
    name: "hexdbg smoke: funceval",
    program,
    args: [],
    cwd: path.dirname(program),
    justMyCode: true,
    funcEval: "onRequest",
  });
  check("startDebugging accepted", started);
  const stop = (await until("the breakpoint stop", () => eventAfter("stopped", from), 90000)).body;
  await sleep(2000);
  const session = vscode.debug.activeDebugSession;
  const top = (await topFrame(session, stop.threadId))[0];

  const watched = await session.customRequest("evaluate", { expression: "Probe.Answer", frameId: top.id, context: "watch" });
  check(
    "a watch on an uninitialised static is a lazy node",
    watched.presentationHint && watched.presentationHint.lazy === true && watched.variablesReference > 0 && /expand to run it/.test(watched.result),
    watched
  );
  await sleep(500);
  check("the watch ran nothing", !/Probe initializer ran/.test(outputAfter(from)), outputAfter(from));
  const expanded = await session.customRequest("variables", { variablesReference: watched.variablesReference });
  check(
    "expanding the lazy node answers the value",
    expanded.variables.length === 1 && expanded.variables[0].value === "42" && !(expanded.variables[0].presentationHint || {}).lazy,
    expanded.variables
  );
  await until("the initializer's line", () => /Probe initializer ran/.test(outputAfter(from)), 10000).catch(() => null);
  check("expanding it ran the initializer", /Probe initializer ran/.test(outputAfter(from)), outputAfter(from));

  const repl = await session.customRequest("evaluate", { expression: "Later.Value", frameId: top.id, context: "repl" });
  check("a Debug Console evaluation is a request and answers", repl.result === "7" && !(repl.presentationHint || {}).lazy, repl);

  // The second slice (section 8 question 10): a value that needs a call made in the program
  // -- here a P/Invoke, which has no IL to interpret -- is offered the same way, naming the
  // call, and the expansion makes it and replays the evaluation with its answer.
  const call = await session.customRequest("evaluate", { expression: "Calls.Abs(-7)", frameId: top.id, context: "watch" });
  check(
    "a watch that needs a call is a lazy node naming it",
    call.presentationHint && call.presentationHint.lazy === true && call.variablesReference > 0 && /needs a call to 'FuncEval\.Calls\.Abs/.test(call.result),
    call
  );
  const made = await session.customRequest("variables", { variablesReference: call.variablesReference });
  check("expanding it makes the call and answers", made.variables.length === 1 && made.variables[0].value === "7" && !(made.variables[0].presentationHint || {}).lazy, made.variables);

  // Step 3, escalation: the interpreter cannot take a lock alone, so the outermost enclosing
  // call whose arguments are all the program's is offered by name -- `Outer`, the call the
  // watch named, since 2026-12-10 (outermost escalation); until then the nearest, `Locked`,
  // with the rest interpreted -- and the expansion makes it whole (4 * 10).
  const escalated = await session.customRequest("evaluate", { expression: "Escalation.Outer(holder)", frameId: top.id, context: "watch" });
  check(
    "a watch stopped at a lock offers the outermost enclosing call",
    escalated.presentationHint && escalated.presentationHint.lazy === true && /needs a call to 'FuncEval\.Escalation\.Outer'/.test(escalated.result),
    escalated
  );
  const answered = await session.customRequest("variables", { variablesReference: escalated.variablesReference });
  check("expanding it makes that call and answers", answered.variables.length === 1 && answered.variables[0].value === "40", answered.variables);

  // Section 8 question 4 (built 2026-10-25): an expression that throws is answered, not
  // refused -- success, the expression and the exception named, the `failedEvaluation`
  // hint, and the program's exception behind the reference. The Debug Console is a
  // request, so the call is made; the client must take the response as a value.
  const threw = await session.customRequest("evaluate", { expression: "Calls.Throws()", frameId: top.id, context: "repl" });
  check(
    "a Debug Console evaluation that throws answers the throw, marked failed",
    threw.result === "'Calls.Throws()' threw an exception of type 'System.DllNotFoundException'" &&
      ((threw.presentationHint || {}).attributes || []).includes("failedEvaluation") &&
      threw.variablesReference > 0,
    threw
  );
  // The user's decisions (b) and (f) of 2026-10-31: typed as Visual Studio types a throw,
  // the declared type then the exception's, and the reference counts its rows.
  const opened = await session.customRequest("variables", { variablesReference: threw.variablesReference });
  check(
    "a throw is typed 'declared {exception}' and its reference counts the exception's rows",
    threw.type === "int {System.DllNotFoundException}" && threw.namedVariables === opened.variables.length,
    { type: threw.type, namedVariables: threw.namedVariables, rows: opened.variables.length }
  );

  const scopes = await session.customRequest("scopes", { frameId: top.id });
  const locals = await session.customRequest("variables", { variablesReference: scopes.scopes[0].variablesReference });
  const holder = locals.variables.find((v) => v.name === "holder");
  const members = holder ? (await session.customRequest("variables", { variablesReference: holder.variablesReference })).variables : [];
  const statics = members.find((v) => v.name === "Static members");
  const rows = statics ? (await session.customRequest("variables", { variablesReference: statics.variablesReference })).variables : [];
  const label = rows.find((v) => v.name === "Label");
  check("a static row that needs its initializer is lazy in the tree", label && label.presentationHint && label.presentationHint.lazy === true, rows);
  if (label && label.variablesReference) {
    const value = (await session.customRequest("variables", { variablesReference: label.variablesReference })).variables;
    check("expanding the row answers it", value.length === 1 && value[0].value === "\"holder\"", value);
  }

  // Step 4, rendering: a listing is never a request, so a value whose presentation needs a
  // call -- a `ToString` override behind a lock -- is a lazy row naming it, while one the
  // interpreter answers alone is shown; a `[DebuggerTypeProxy]` is offered as a `Proxy View`
  // row beside the raw members, and expanding it makes the proxy. (A Debug Console
  // evaluation runs `Rendering`'s initializer first; the watch, another spelling, is not a
  // request.)
  await session.customRequest("evaluate", { expression: "Rendering.Sample", frameId: top.id, context: "repl" });
  const sample = await session.customRequest("evaluate", { expression: "Rendering.Sample ", frameId: top.id, context: "watch" });
  const shown = sample.variablesReference ? (await session.customRequest("variables", { variablesReference: sample.variablesReference })).variables : [];
  const plain = shown.find((v) => v.name === "Plain");
  const locked = shown.find((v) => v.name === "Locked");
  check("a ToString the interpreter answers is shown in braces", plain && plain.value === "{plain one}", shown);
  check(
    "a ToString that needs a call is a lazy row naming it",
    locked && locked.presentationHint && locked.presentationHint.lazy === true && /needs a call to 'FuncEval\.Locked\.ToString'/.test(locked.value),
    shown
  );
  if (locked && locked.variablesReference) {
    const value = (await session.customRequest("variables", { variablesReference: locked.variablesReference })).variables;
    check("expanding it makes the call and shows the text", value.length === 1 && value[0].value === "{locked 3}", value);
  }
  const proxied = shown.find((v) => v.name === "Proxied");
  const raw = proxied ? (await session.customRequest("variables", { variablesReference: proxied.variablesReference })).variables : [];
  const offer = raw.find((v) => v.name === "Proxy View");
  check("a type proxy is offered beside the raw members", raw.some((v) => v.name === "Real" && v.value === "5") && offer && offer.presentationHint && offer.presentationHint.lazy === true, raw);
  if (offer && offer.variablesReference) {
    const proxy = (await session.customRequest("variables", { variablesReference: offer.variablesReference })).variables;
    const view = proxy.length === 1 && proxy[0].variablesReference ? (await session.customRequest("variables", { variablesReference: proxy[0].variablesReference })).variables : [];
    check("expanding it makes the proxy, whose members are the view", view.length === 1 && view[0].name === "Doubled" && view[0].value === "10", { proxy, view });
  }

  // Step 5, writes: a set is the user's own request, so under `onRequest` what it needs run
  // in the program runs -- a new string for a string literal (setExpression, as the Watch
  // view's "Set Value" sends it), a property's setter (setVariable, as the Variables view's
  // edit sends it; the setter prefixes "set "). The response is the read-back.
  try {
    const text = await session.customRequest("setExpression", { expression: "Writes.Sample.Text", value: "\"from vscode\"", frameId: top.id });
    check("setExpression of a string makes it in the program", text.value === "\"from vscode\"", text);
  } catch (e) {
    check("setExpression of a string makes it in the program", false, String(e && e.message));
  }
  const written = await session.customRequest("evaluate", { expression: "Writes.Sample", frameId: top.id, context: "repl" });
  try {
    const set = await session.customRequest("setVariable", { variablesReference: written.variablesReference, name: "Name", value: "\"vs\"" });
    check("setVariable on a property runs its setter", set.value === "\"set vs\"", set);
  } catch (e) {
    check("setVariable on a property runs its setter", false, String(e && e.message));
  }
  const readBack = await session.customRequest("evaluate", { expression: "Writes.Sample.Name", frameId: top.id, context: "watch" });
  check("the setter's write is the program's", readBack.result === "\"set vs\"", readBack);

  // A breakpoint condition is the user's own request (decided 2026-10-20): under `onRequest`
  // a condition that needs a call -- a P/Invoke -- makes it. One that holds stops, with
  // nothing said on the breakpoint; one that does not lets the program run on.
  vscode.debug.addBreakpoints([
    breakpointAt(source, lineOf(source, "[funceval] later="), "Calls.Abs(-7) == 7"),
    breakpointAt(source, lineOf(source, "ReadAfterTheStop();"), "Calls.Abs(-7) == 8"),
  ]);
  await sleep(1000);
  const beforeConditional = ext.traffic.length;
  const conditional = await andStop(session, "continue", { threadId: stop.threadId }, "the conditional stop", 30000);
  const at = (await topFrame(session, conditional.threadId))[0];
  check("a condition that makes a call stops where it holds", conditional.reason === "breakpoint" && at.line === lineOf(source, "[funceval] later=") + 1, { conditional, at });
  const said = ext.traffic
    .slice(beforeConditional)
    .filter((t) => t.dir === "<-" && t.m.type === "event" && t.m.event === "breakpoint" && ((t.m.body || {}).breakpoint || {}).message);
  check("the condition was read, not refused", said.length === 0, said.map((t) => t.m.body));

  const beforeContinue = ext.traffic.length;
  await session.customRequest("continue", { threadId: conditional.threadId });
  await waitForEnd(beforeContinue);
  check("a condition that makes a call and does not hold does not stop", stopsAfter(beforeContinue).length === 0, stopsAfter(beforeContinue));
  const printed = outputAfter(from);
  check("the program ran to its end with the debugger's initializers in place", /after probe=42/.test(printed) && /later=7/.test(printed) && /\[funceval\] done/.test(printed), printed);
  check("each initializer ran once", (printed.match(/Probe initializer ran/g) || []).length === 1, printed);
  check("the object made to run it was never finalized", !/Probe finalizer ran/.test(printed), printed);
}

// ---- session 6: modules, loaded sources, and a source served from the PDB ---------------

// difftest's Embedded corpus: built with every source embedded in its PDB and its directory
// mapped to /_/Embedded, a path that exists on no machine (a CI-built package's shape). The
// only way VS Code can show the code it stops in is the `source` request, by the
// `sourceReference` the frame carries; VS Code makes that request itself when it opens the
// stop. VS Code has no Modules view (it drops `module` events), so `modules` is asked the
// way a client extension would; the Loaded Scripts view is what `loadedSources` drives.
async function embeddedSession(check) {
  const dir = path.join(REPO, "difftest", "corpus", "Embedded");
  const program = path.join(dir, "bin", "Debug", "net10.0", "Embedded.dll");
  check("program is built", fs.existsSync(program), program);
  clearBreakpoints();
  vscode.debug.addBreakpoints([new vscode.FunctionBreakpoint("Embedded.Helper.Sum")]);

  const from = ext.traffic.length;
  check("startDebugging accepted", await launch("hexdbg smoke: embedded", program));
  const init = ext.traffic.slice(from).find((t) => t.dir === "<-" && t.m.type === "response" && t.m.command === "initialize");
  const caps = (init && init.m.body) || {};
  check("modules and loadedSources are advertised", caps.supportsModulesRequest === true && caps.supportsLoadedSourcesRequest === true, caps);
  const stop = (await until("the function breakpoint stop", () => eventAfter("stopped", from), 90000)).body;
  await sleep(3000);
  const session = vscode.debug.activeDebugSession;
  const frames = await topFrame(session, stop.threadId);
  const [helper, main] = [frames[0].source || {}, (frames[1] || {}).source || {}];
  check(
    "a frame in an embedded document carries a sourceReference",
    helper.path === "/_/Embedded/Helper.cs" && helper.sourceReference > 0 && main.path === "/_/Embedded/Program.cs" && main.sourceReference > 0 && main.sourceReference !== helper.sourceReference,
    frames.map((f) => f.source)
  );

  // VS Code opened the stop itself: a `source` request by the frame's reference, answered
  // with the text, shown in a `debug:` editor.
  const asked = ext.traffic.slice(from).filter((t) => t.dir === "->" && t.m.command === "source");
  const answered = ext.traffic.slice(from).filter((t) => t.dir === "<-" && t.m.type === "response" && t.m.command === "source");
  check(
    "VS Code asked for the stopped document by its reference, and was answered",
    asked.some((t) => (t.m.arguments.sourceReference || (t.m.arguments.source || {}).sourceReference) === helper.sourceReference) && answered.length > 0 && answered.every((t) => t.m.success),
    { asked: asked.map((t) => t.m.arguments), answered: answered.map((t) => ({ success: t.m.success, message: t.m.message })) }
  );
  const onDisk = (file) => fs.readFileSync(path.join(dir, file), "utf8").replace(/^﻿/, "");
  const editor = await until("the stopped document in an editor", () => vscode.window.visibleTextEditors.find((e) => e.document.uri.scheme === "debug" && /Helper\.cs$/.test(e.document.uri.path)), 15000).catch(() => null);
  check("the editor shows the embedded Helper.cs, as compiled", editor && editor.document.getText() === onDisk("Helper.cs"), editor ? editor.document.uri.toString() : vscode.window.visibleTextEditors.map((e) => e.document.uri.toString()));
  const program_cs = await session.customRequest("source", { source: main, sourceReference: main.sourceReference });
  check("source by the other frame's reference is Program.cs", program_cs.content === onDisk("Program.cs"), (program_cs.content || "").slice(0, 80));

  const loaded = await session.customRequest("loadedSources", {});
  const byPath = new Map(loaded.sources.map((s) => [s.path, s]));
  check(
    "loadedSources lists both documents with the frames' references, once each",
    (byPath.get("/_/Embedded/Helper.cs") || {}).sourceReference === helper.sourceReference && (byPath.get("/_/Embedded/Program.cs") || {}).sourceReference === main.sourceReference && byPath.size === loaded.sources.length,
    loaded.sources
  );
  const announced = ext.traffic.slice(from).filter((t) => t.dir === "<-" && t.m.type === "event" && t.m.event === "loadedSource").map((t) => t.m.body.source.path);
  check("each was announced in a loadedSource event", loaded.sources.every((s) => announced.includes(s.path)), announced);

  const mods = await session.customRequest("modules", {});
  const own = mods.modules.find((m) => m.name === "Embedded.dll") || {};
  const corelib = mods.modules.find((m) => m.name === "System.Private.CoreLib.dll") || {};
  check(
    "modules: the program has its symbols and is not optimized, CoreLib has none and is",
    own.symbolStatus === "Symbols loaded." && /Embedded\.pdb$/.test(own.symbolFilePath || "") && own.isOptimized === false && own.isUserCode === true &&
      corelib.symbolStatus === "Symbols not found." && corelib.isOptimized === true && !corelib.symbolFilePath,
    { own, corelib }
  );
  const page = await session.customRequest("modules", { startModule: 1, moduleCount: 1 });
  check("modules pages", mods.totalModules === mods.modules.length && page.totalModules === mods.totalModules && page.modules.length === 1 && page.modules[0].id === mods.modules[1].id, { total: mods.totalModules, page });
  const moduleEvents = ext.traffic.slice(from).filter((t) => t.dir === "<-" && t.m.type === "event" && t.m.event === "module").map((t) => t.m.body.module.id);
  check("the module events name the same ids", mods.modules.every((m) => moduleEvents.includes(m.id)), { moduleEvents, ids: mods.modules.map((m) => m.id) });

  clearBreakpoints();
  await sleep(500);
  const end = ext.traffic.length;
  await session.customRequest("continue", { threadId: stop.threadId });
  await waitForEnd(end);
  const exited = eventAfter("exited", end);
  check("the program runs to exit code 0", exited && exited.body.exitCode === 0 && /total=6/.test(outputAfter(from)), { exited, out: outputAfter(from) });
}

// ---- session 7: set next statement ------------------------------------------------------

/**
 * difftest's Goto corpus: VS Code's own "Jump to Cursor" (`debug.jumpToCursor`, which sends
 * `gotoTargets` with the cursor's line and column and then `goto` for the focused frame's
 * thread) moves the next statement over `value = 100`; the stop comes back with reason
 * `goto` and the frame and values are re-read, not stale. Then `gotoTargets` and `goto`
 * directly: a `for` header's six statements, and the runtime's refusal into a catch named.
 */
async function gotoSession(check) {
  const source = path.join(GOTO_DIR, "Program.cs");
  const program = path.join(GOTO_DIR, "bin", "Debug", "net10.0", "Goto.dll");
  check("program is built", fs.existsSync(program), program);
  await vscode.window.showTextDocument(await vscode.workspace.openTextDocument(source));
  clearBreakpoints();
  vscode.debug.addBreakpoints([breakpointAt(source, lineOf(source, "BREAK: skip_over")), breakpointAt(source, lineOf(source, "BREAK: in_try"))]);

  const from = ext.traffic.length;
  check("startDebugging accepted", await launch("hexdbg smoke: goto", program));
  const stop = (await until("the breakpoint stop", () => eventAfter("stopped", from), 90000)).body;
  const session = vscode.debug.activeDebugSession;
  const threadId = stop.threadId;
  check("stopped at the breakpoint before the jump", stop.reason === "breakpoint", stop);
  const init = ext.traffic.find((t, i) => i >= from && t.dir === "<-" && t.m.type === "response" && t.m.command === "initialize");
  check("initialize advertises supportsGotoTargetsRequest", init && init.m.body && init.m.body.supportsGotoTargetsRequest === true, init && init.m.body);
  // Let the UI focus the top frame, which is the thread "Jump to Cursor" moves.
  await sleep(2000);

  // The cursor inside `value += 1;`, then the editor's own command.
  const land0 = lineOf(source, "BREAK: skip_land");
  const editor = await vscode.window.showTextDocument(await vscode.workspace.openTextDocument(source));
  const column0 = fs.readFileSync(source, "utf8").split(/\r?\n/)[land0].indexOf("value += 1") + 2;
  editor.selection = new vscode.Selection(land0, column0, land0, column0);
  const beforeJump = ext.traffic.length;
  await vscode.commands.executeCommand("debug.jumpToCursor");
  const jumped = (await until("the goto stop", () => eventAfter("stopped", beforeJump), 30000)).body;
  check("Jump to Cursor stops with reason goto on the same thread", jumped.reason === "goto" && jumped.threadId === threadId, jumped);
  const asked = ext.traffic.slice(beforeJump).find((t) => t.dir === "->" && t.m.command === "gotoTargets");
  check("VS Code sent gotoTargets with the cursor's line and column", asked && asked.m.arguments.line === land0 + 1 && asked.m.arguments.column === column0 + 1, asked && asked.m.arguments);
  const answered = ext.traffic.slice(beforeJump).find((t) => t.dir === "<-" && t.m.type === "response" && t.m.command === "goto");
  const stoppedAt = ext.traffic.findIndex((t, i) => i >= beforeJump && t.dir === "<-" && t.m.type === "event" && t.m.event === "stopped");
  check("goto answered before its stopped event", answered && answered.m.success && ext.traffic.indexOf(answered) < stoppedAt, answered && answered.m);
  await sleep(1000);
  const frame = (await topFrame(session, threadId))[0];
  check("the top frame is on the line jumped to", frame.line === land0 + 1, { got: frame.line, want: land0 + 1 });
  const value = await evaluate(session, frame.id, "value", "watch");
  check("the statement jumped over did not run (value = 1)", value.ok && value.result === "1", value);

  // A `for` header and its braced body on one line: six statements, the cursor's column not given.
  const loop0 = lineOf(source, "BREAK: repeat_loop");
  const loop = await session.customRequest("gotoTargets", { source: { path: source }, line: loop0 + 1 });
  check("gotoTargets lists a for header's statements", loop.targets.map((t) => t.label).join(" | ") === "var i = 0 | i < 2 | i++ | { | count += 100; | }", loop.targets);

  // Into a catch from its try: the runtime's refusal, named.
  const tryStop = await andStop(session, "continue", { threadId }, "the in_try stop");
  check("stopped in the try", tryStop.reason === "breakpoint", tryStop);
  const intoCatch = await session.customRequest("gotoTargets", { source: { path: source }, line: lineOf(source, "BREAK: in_catch") + 1 });
  let refusal = "";
  try {
    await session.customRequest("goto", { threadId: tryStop.threadId, targetId: intoCatch.targets[0].id });
  } catch (e) {
    refusal = String(e && e.message);
  }
  check("a goto into a catch is refused with the runtime's code named", /CORDBG_E_CANT_SET_IP_INTO_CATCH/.test(refusal), refusal);

  const beforeContinue = ext.traffic.length;
  await session.customRequest("continue", { threadId: tryStop.threadId });
  await waitForEnd(beforeContinue);
  check("the program ran to its end having skipped the statement", /skipped=2 repeated=211 guarded=12/.test(outputAfter(from)), outputAfter(from));
}

// ---- session 8: the Memory corpus -------------------------------------------------------

/**
 * A value's bytes through the editor's own client. VS Code serves memory references as files
 * of its `vscode-debug-memory` scheme (what its "View Binary Data" opens in a hex editor), and
 * reading or writing one makes VS Code send `readMemory` / `writeMemory` itself and read the
 * answer as it does for that view -- the base64, `unreadableBytes`, `bytesWritten`. A range
 * from 0 only: 1.138's provider appears (read from its bundle, not measured) to add a
 * sub-range's start twice.
 */
async function memorySession(check) {
  const source = path.join(MEMORY_DIR, "Program.cs");
  const program = path.join(MEMORY_DIR, "bin", "Debug", "net10.0", "Memory.dll");
  check("program is built", fs.existsSync(program), program);
  clearBreakpoints();
  vscode.debug.addBreakpoints([breakpointAt(source, lineOf(source, "BREAK: look"))]);

  const from = ext.traffic.length;
  check("startDebugging accepted", await launch("hexdbg smoke: memory", program));
  const stop = (await until("the breakpoint stop", () => eventAfter("stopped", from), 90000)).body;
  const session = vscode.debug.activeDebugSession;
  const threadId = stop.threadId;
  check("stopped at the breakpoint", stop.reason === "breakpoint", stop);
  const asked = ext.traffic.find((t, i) => i >= from && t.dir === "->" && t.m.command === "initialize");
  check("VS Code says it supports memory references", asked && asked.m.arguments.supportsMemoryReferences === true, asked && asked.m.arguments);
  const init = ext.traffic.find((t, i) => i >= from && t.dir === "<-" && t.m.type === "response" && t.m.command === "initialize");
  const caps = (init && init.m.body) || {};
  check("initialize advertises readMemory and writeMemory", caps.supportsReadMemoryRequest === true && caps.supportsWriteMemoryRequest === true, caps);

  const frame = (await topFrame(session, threadId))[0];
  const scopes = await session.customRequest("scopes", { frameId: frame.id });
  const locals = (await session.customRequest("variables", { variablesReference: scopes.scopes[0].variablesReference })).variables;
  const byName = (name) => locals.find((v) => v.name === name) || {};
  const numbers = byName("numbers");
  check("an array local carries a memoryReference", /^0x[0-9a-f]+$/.test(numbers.memoryReference || ""), numbers);
  check("null carries none", byName("nothing").name === "nothing" && byName("nothing").memoryReference === undefined, byName("nothing"));
  const watched = await session.customRequest("evaluate", { expression: "numbers", frameId: frame.id, context: "watch" });
  check("an evaluation answers the same memoryReference", watched.memoryReference === numbers.memoryReference, watched);

  const memoryUri = (reference, to) => vscode.Uri.from({ scheme: "vscode-debug-memory", authority: session.id, path: `/${encodeURIComponent(reference)}/memory.bin`, query: `range=0:${to}` });
  const hex = (bytes) => Buffer.from(bytes).toString("hex");
  const beforeRead = ext.traffic.length;
  const elements = await vscode.workspace.fs.readFile(memoryUri(numbers.memoryReference, 12));
  check("VS Code reads an int[]'s elements: 1, 2, 3", hex(elements) === "010000000200000003000000", hex(elements));
  check("through a readMemory of its own", ext.traffic.slice(beforeRead).some((t) => t.dir === "->" && t.m.command === "readMemory" && t.m.arguments.memoryReference === numbers.memoryReference), null);
  const text = byName("text");
  const chars = await vscode.workspace.fs.readFile(memoryUri(text.memoryReference, 4));
  check("a string's characters read as UTF-16", hex(chars) === "68006900", hex(chars));
  const header = await session.customRequest("readMemory", { memoryReference: numbers.memoryReference, offset: -8, count: 8 });
  check("the 8 bytes before the elements are the array's length", Buffer.from(header.data || "", "base64").toString("hex") === "0300000000000000", header);

  // A write the way the hex editor makes one, into `numbers[1]` by its own reference.
  const items = (await session.customRequest("variables", { variablesReference: numbers.variablesReference })).variables;
  const second = items.find((v) => v.name === "[1]") || {};
  const beforeWrite = ext.traffic.length;
  let wrote = null;
  try {
    await vscode.workspace.fs.writeFile(memoryUri(second.memoryReference, 4), new Uint8Array([9, 0, 0, 0]));
    wrote = true;
  } catch (e) {
    wrote = String(e && e.message);
  }
  check("VS Code writes an element through writeMemory", wrote === true, wrote);
  const written = ext.traffic.slice(beforeWrite).find((t) => t.dir === "<-" && t.m.type === "response" && t.m.command === "writeMemory");
  check("the write is answered with bytesWritten", written && written.m.success && written.m.body.bytesWritten === 4, written && written.m);
  check("and the variables are invalidated", !!eventAfter("invalidated", beforeWrite), null);
  const readBack = await evaluate(session, frame.id, "numbers[1]", "watch");
  check("the element reads back as 9", readBack.ok && readBack.result === "9", readBack);
  let refusal = "";
  try {
    await vscode.workspace.fs.writeFile(memoryUri(text.memoryReference, 2), new Uint8Array([0x79, 0]));
  } catch (e) {
    refusal = String(e && e.message);
  }
  const refused = ext.traffic.slice(beforeWrite).filter((t) => t.dir === "<-" && t.m.type === "response" && t.m.command === "writeMemory" && !t.m.success);
  check("a write into a string's characters is refused, and why is said", refused.length === 1 && /immutable/.test(refused[0].m.message) && refusal !== "", { refusal, refused: refused.map((t) => t.m.message) });

  const beforeContinue = ext.traffic.length;
  await session.customRequest("continue", { threadId });
  await waitForEnd(beforeContinue);
  check("the program holds what was written", /\[memory\] numbers=1,9,3 .*text=hi /.test(outputAfter(from)), outputAfter(from));
}

/**
 * A preference set away from its default, through VS Code: `enableWriteMemory: false` in the
 * launch configuration (CONFIGURATION.md). `initialize` offers `writeMemory` before any
 * configuration exists, so the launch withdraws it with DAP's `capabilities` event; a
 * `writeMemory` sent anyway is refused, and reading memory is unchanged. Added 2026-11-02:
 * the smoke covered the nine settings' defaults only.
 */
async function settingsSession(check) {
  const source = path.join(MEMORY_DIR, "Program.cs");
  const program = path.join(MEMORY_DIR, "bin", "Debug", "net10.0", "Memory.dll");
  clearBreakpoints();
  vscode.debug.addBreakpoints([breakpointAt(source, lineOf(source, "BREAK: look"))]);
  const from = ext.traffic.length;
  check(
    "startDebugging accepted",
    await vscode.debug.startDebugging(vscode.workspace.workspaceFolders[0], {
      type: "hexdbg",
      request: "launch",
      name: "hexdbg smoke: settings",
      program,
      cwd: path.dirname(program),
      justMyCode: true,
      enableWriteMemory: false,
    })
  );
  const stop = (await until("the breakpoint stop", () => eventAfter("stopped", from), 90000)).body;
  const session = vscode.debug.activeDebugSession;
  const threadId = stop.threadId;
  const capabilities = ext.traffic.find((t, i) => i >= from && t.dir === "<-" && t.m.type === "event" && t.m.event === "capabilities");
  check(
    "the launch withdraws writeMemory with a capabilities event",
    capabilities && capabilities.m.body && capabilities.m.body.capabilities && capabilities.m.body.capabilities.supportsWriteMemoryRequest === false,
    capabilities && capabilities.m.body
  );
  const frame = (await topFrame(session, threadId))[0];
  const scopes = await session.customRequest("scopes", { frameId: frame.id });
  const locals = (await session.customRequest("variables", { variablesReference: scopes.scopes[0].variablesReference })).variables;
  const numbers = locals.find((v) => v.name === "numbers") || {};
  const read = await session.customRequest("readMemory", { memoryReference: numbers.memoryReference, count: 12 });
  check("reading memory is unchanged", Buffer.from(read.data || "", "base64").toString("hex") === "010000000200000003000000", read);
  let refusal = null;
  try {
    await session.customRequest("writeMemory", { memoryReference: numbers.memoryReference, offset: 4, data: Buffer.from([9, 0, 0, 0]).toString("base64") });
  } catch (e) {
    refusal = String(e && e.message);
  }
  check("a writeMemory sent anyway is refused, and says why", refusal !== null && /enableWriteMemory/.test(refusal), refusal);
  const beforeContinue = ext.traffic.length;
  await session.customRequest("continue", { threadId });
  await waitForEnd(beforeContinue);
  check("the program's memory is as it was", /\[memory\] numbers=1,2,3 /.test(outputAfter(from)), outputAfter(from));
}

// ---- session 9: sources somewhere else (sourceFileMap) ----------------------------------

/**
 * The Goto corpus again, its source copied to a directory the PDB has never heard of and
 * mapped with `sourceFileMap`: the breakpoint VS Code sets in the copy binds, the stop's
 * frame names the copy, and VS Code opens the copy, not the path the PDB recorded.
 */
async function sourceMapSession(check) {
  const corpus = path.dirname(GOTO_DIR);
  const local = fs.mkdtempSync(path.join(require("os").tmpdir(), "hexdbg-srcmap-"));
  const source = path.join(local, "Goto", "Program.cs");
  fs.mkdirSync(path.dirname(source));
  fs.copyFileSync(path.join(GOTO_DIR, "Program.cs"), source);
  const program = path.join(GOTO_DIR, "bin", "Debug", "net10.0", "Goto.dll");
  clearBreakpoints();
  const line0 = lineOf(source, "BREAK: skip_over");
  vscode.debug.addBreakpoints([breakpointAt(source, line0)]);

  const from = ext.traffic.length;
  const started = await vscode.debug.startDebugging(vscode.workspace.workspaceFolders[0], {
    type: "hexdbg",
    request: "launch",
    name: "hexdbg smoke: sourceFileMap",
    program,
    cwd: path.dirname(program),
    justMyCode: true,
    sourceFileMap: { [corpus]: local },
  });
  check("startDebugging accepted", started);
  const stop = (await until("the breakpoint stop", () => eventAfter("stopped", from), 90000)).body;
  const session = vscode.debug.activeDebugSession;
  check("the breakpoint set in the mapped copy is hit", stop.reason === "breakpoint", stop);
  const frame = (await topFrame(session, stop.threadId))[0];
  check("the frame names the mapped copy", frame.source && samePath(frame.source.path, source) && frame.line === line0 + 1, frame.source);
  await until("VS Code to open the mapped copy", () => vscode.window.activeTextEditor && samePath(vscode.window.activeTextEditor.document.uri.fsPath, source), 15000).catch(() => {});
  const shown = vscode.window.activeTextEditor && vscode.window.activeTextEditor.document.uri.fsPath;
  check("VS Code shows the stop in the mapped copy", samePath(shown, source), shown);
  const beforeContinue = ext.traffic.length;
  await session.customRequest("continue", { threadId: stop.threadId });
  await waitForEnd(beforeContinue);
  clearBreakpoints();
  // VS Code still has the mapped copy open in an editor: on Windows its delete is pending for a
  // moment, so the folder is not yet empty (ENOTEMPTY, 2026-12-11). Retried, as attach's is.
  fs.rmSync(local, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}

// ---- session 10: a program in VS Code's terminal (console: integratedTerminal) -------------

/**
 * difftest's Terminal corpus, which reads a line from its console: launched with
 * `console: "integratedTerminal"` the adapter asks VS Code to run it (`runInTerminal`, the
 * launcher that holds until the engine is registered), the program's console is a terminal
 * the test types into, and the breakpoint after the read shows what was typed.
 */
async function terminalSession(check) {
  const dir = path.join(REPO, "difftest", "corpus", "Terminal");
  const source = path.join(dir, "Program.cs");
  const program = path.join(dir, "bin", "Debug", "net10.0", "Terminal.dll");
  check("program is built", fs.existsSync(program), program);
  clearBreakpoints();
  vscode.debug.addBreakpoints([breakpointAt(source, lineOf(source, "BREAK: read"))]);
  const terminalsBefore = new Set(vscode.window.terminals);

  const from = ext.traffic.length;
  const started = await vscode.debug.startDebugging(vscode.workspace.workspaceFolders[0], {
    type: "hexdbg",
    request: "launch",
    name: "hexdbg smoke: terminal",
    program,
    cwd: dir,
    justMyCode: true,
    console: "integratedTerminal",
  });
  check("startDebugging accepted", started);
  const asked = await until("runInTerminal", () => ext.traffic.slice(from).find((t) => t.dir === "<-" && t.m.type === "request" && t.m.command === "runInTerminal"), 30000);
  check("the adapter asks VS Code to run the program in its integrated terminal", asked.m.arguments.kind === "integrated" && asked.m.arguments.args.includes("--launch-held"), asked.m.arguments);
  const launched = await until("the launch response", () => ext.traffic.slice(from).find((t) => t.dir === "<-" && t.m.type === "response" && t.m.command === "launch"), 60000);
  check("the launch succeeds", launched.m.success, launched.m);
  const terminal = await until("the program's terminal", () => vscode.window.terminals.find((t) => !terminalsBefore.has(t)), 15000);
  // The program waits on its read; what is typed in the terminal is its console input.
  await sleep(2000);
  terminal.sendText("smoke", true);
  const stop = (await until("the breakpoint after the read", () => eventAfter("stopped", from), 60000)).body;
  const session = vscode.debug.activeDebugSession;
  check("stopped at the breakpoint after the read", stop.reason === "breakpoint", stop);
  const frame = (await topFrame(session, stop.threadId))[0];
  const name = await evaluate(session, frame.id, "name", "watch");
  check("the program read what was typed in the terminal", name.ok && name.result === "\"smoke\"", name);
  const beforeContinue = ext.traffic.length;
  await session.customRequest("continue", { threadId: stop.threadId });
  await waitForEnd(beforeContinue);
  check("its output went to the terminal, not the debug console", !/hello smoke/.test(outputAfter(from)), outputAfter(from));
  clearBreakpoints();
  terminal.dispose();
}

// ---- session 11: an inline breakpoint (a column) -----------------------------------------

/**
 * The Goto corpus's `repeat_lambda` line, `new[] { count }.Select(n => n * 2).Sum()`: a
 * breakpoint VS Code sets at the lambda body's column (what Shift+F9 sets) goes out with that
 * `column`, binds there, and stops inside the lambda with `n` in scope; `breakpointLocations`
 * offers both places on the line.
 */
async function inlineSession(check) {
  const source = path.join(GOTO_DIR, "Program.cs");
  const program = path.join(GOTO_DIR, "bin", "Debug", "net10.0", "Goto.dll");
  const line0 = lineOf(source, "BREAK: repeat_lambda");
  const text = fs.readFileSync(source, "utf8").split(/\r?\n/)[line0];
  const body0 = text.indexOf("n * 2");
  clearBreakpoints();
  const uri = vscode.Uri.file(source);
  vscode.debug.addBreakpoints([new vscode.SourceBreakpoint(new vscode.Location(uri, new vscode.Position(line0, body0)))]);

  const from = ext.traffic.length;
  check("startDebugging accepted", await launch("hexdbg smoke: inline", program));
  const stop = (await until("the inline breakpoint stop", () => eventAfter("stopped", from), 90000)).body;
  const session = vscode.debug.activeDebugSession;
  const sent = ext.traffic.slice(from).find((t) => t.dir === "->" && t.m.command === "setBreakpoints" && t.m.arguments.source.path === source);
  check("VS Code sent the breakpoint's column", sent && sent.m.arguments.breakpoints.length === 1 && sent.m.arguments.breakpoints[0].column === body0 + 1, sent && sent.m.arguments);
  const answered = ext.traffic.slice(from).find((t) => t.dir === "<-" && t.m.type === "response" && t.m.command === "setBreakpoints" && t.m.request_seq === (sent && sent.m.seq));
  check("it binds at that column", answered && answered.m.body.breakpoints[0].verified && answered.m.body.breakpoints[0].column === body0 + 1, answered && answered.m.body);
  const frame = (await topFrame(session, stop.threadId))[0];
  check("the stop is inside the lambda, on that line", stop.reason === "breakpoint" && frame.line === line0 + 1 && !/Repeat\(\)$/.test(frame.name), frame);
  const n = await evaluate(session, frame.id, "n", "watch");
  check("the lambda's parameter is in scope", n.ok && /^\d+$/.test(n.result), n);
  const locations = await session.customRequest("breakpointLocations", { source: { path: source }, line: line0 + 1 });
  check("breakpointLocations offers the statement and the lambda body", locations.breakpoints.length === 2 && locations.breakpoints[1].column === body0 + 1, locations);

  // restartFrame: the top frame only says it can restart; restarting it stops again with
  // reason `restart` on its first statement; a deeper frame is refused, said why.
  const trace = await session.customRequest("stackTrace", { threadId: stop.threadId, startFrame: 0, levels: 3 });
  check("only the top frame says canRestart", trace.stackFrames[0].canRestart === true && trace.stackFrames.slice(1).every((f) => !f.canRestart), trace.stackFrames.map((f) => [f.name, f.canRestart]));
  const init = ext.traffic.find((t, i) => i >= from && t.dir === "<-" && t.m.type === "response" && t.m.command === "initialize");
  check("initialize advertises supportsRestartFrame", init && init.m.body.supportsRestartFrame === true, init && init.m.body);
  let refused = "";
  try {
    await session.customRequest("restartFrame", { frameId: trace.stackFrames[1].id });
  } catch (e) {
    refused = String(e && e.message);
  }
  check("a deeper frame's restart is refused, and why is said", /Only the top frame/.test(refused), refused);
  const restarted = await andStop(session, "restartFrame", { frameId: trace.stackFrames[0].id }, "the restart stop");
  check("the top frame's restart stops with reason restart on the same line", restarted.reason === "restart" && (await topFrame(session, restarted.threadId))[0].line === line0 + 1, restarted);
  const beforeContinue = ext.traffic.length;
  await session.customRequest("continue", { threadId: stop.threadId });
  await waitForEnd(beforeContinue);
  clearBreakpoints();
}

// ---- session 12: a source fetched through SourceLink ------------------------------------

/**
 * difftest's SourceLinked corpus: built with its directory mapped to /_/SourceLinked, which
 * exists nowhere, its sources not embedded, and a SourceLink map that sends
 * /_/SourceLinked/* to http://127.0.0.1:28461/hexdbg/SourceLinked/* -- this test is that
 * server, so nothing leaves the machine. The launch allows that URL in `sourceLinkOptions`
 * (hexdbg fetches nothing without a rule) and caches in a fresh directory. VS Code opens
 * the stop with a `source` request by the frame's reference; only then is Helper.cs asked
 * of the server; a document the server does not have is refused with its 404.
 */
async function sourceLinkSession(check) {
  const dir = path.join(REPO, "difftest", "corpus", "SourceLinked");
  const program = path.join(dir, "bin", "Debug", "net10.0", "SourceLinked.dll");
  check("program is built", fs.existsSync(program), program);
  const asked = [];
  const server = http.createServer((req, res) => {
    asked.push({ url: req.url, at: ext.traffic.length });
    const file = { "/hexdbg/SourceLinked/Program.cs": "Program.cs", "/hexdbg/SourceLinked/Helper.cs": "Helper.cs" }[req.url];
    if (!file) {
      res.writeHead(404);
      return res.end();
    }
    res.writeHead(200, { "Content-Type": "text/plain" });
    res.end(fs.readFileSync(path.join(dir, file)));
  });
  await new Promise((resolve, reject) => server.once("error", reject).listen(28461, "127.0.0.1", resolve));
  const cache = fs.mkdtempSync(path.join(os.tmpdir(), "hexdbg-smoke-sourcelink-"));
  try {
    clearBreakpoints();
    vscode.debug.addBreakpoints([new vscode.FunctionBreakpoint("SourceLinked.Helper.Sum")]);
    const from = ext.traffic.length;
    const started = await vscode.debug.startDebugging(vscode.workspace.workspaceFolders[0], {
      type: "hexdbg",
      request: "launch",
      name: "hexdbg smoke: sourcelink",
      program,
      args: [],
      cwd: path.dirname(program),
      justMyCode: true,
      sourceLinkOptions: { "http://127.0.0.1:28461/*": { enabled: true }, "*": { enabled: false } },
      symbolOptions: { cachePath: cache },
    });
    check("startDebugging accepted", started);
    const stopped = await until("the function breakpoint stop", () => eventAfter("stopped", from), 90000);
    await sleep(3000);
    const session = vscode.debug.activeDebugSession;
    const frames = await topFrame(session, stopped.body.threadId);
    const [helper, main] = [frames[0].source || {}, (frames[1] || {}).source || {}];
    check(
      "a frame in a linked document carries a sourceReference",
      helper.path === "/_/SourceLinked/Helper.cs" && helper.sourceReference > 0 && main.path === "/_/SourceLinked/Program.cs" && main.sourceReference > 0,
      frames.map((f) => f.source)
    );
    check("nothing was fetched before the stop", asked.every((a) => a.at > stopped.index), asked);

    const requested = ext.traffic.slice(from).filter((t) => t.dir === "->" && t.m.command === "source");
    const answered = ext.traffic.slice(from).filter((t) => t.dir === "<-" && t.m.type === "response" && t.m.command === "source");
    check(
      "VS Code asked for the stopped document by its reference, and was answered",
      requested.some((t) => (t.m.arguments.sourceReference || (t.m.arguments.source || {}).sourceReference) === helper.sourceReference) && answered.length > 0 && answered.every((t) => t.m.success),
      { requested: requested.map((t) => t.m.arguments), answered: answered.map((t) => ({ success: t.m.success, message: t.m.message })) }
    );
    const onDisk = (file) => fs.readFileSync(path.join(dir, file), "utf8").replace(/^\uFEFF/, "");
    const editor = await until("the stopped document in an editor", () => vscode.window.visibleTextEditors.find((e) => e.document.uri.scheme === "debug" && /Helper\.cs$/.test(e.document.uri.path)), 15000).catch(() => null);
    check("the editor shows Helper.cs as the server had it", editor && editor.document.getText() === onDisk("Helper.cs"), editor ? editor.document.uri.toString() : vscode.window.visibleTextEditors.map((e) => e.document.uri.toString()));
    check("the server was asked for Helper.cs, once", asked.filter((a) => a.url === "/hexdbg/SourceLinked/Helper.cs").length === 1, asked);
    check("and it is in the cache", fs.existsSync(path.join(cache, "sources", "http", "127.0.0.1_28461", "hexdbg", "SourceLinked", "Helper.cs")), cache);

    const loaded = await session.customRequest("loadedSources", {});
    const unpublished = loaded.sources.find((s) => s.path === "/_/SourceLinked/Unpublished.cs") || {};
    let refusal = null;
    try {
      await session.customRequest("source", { source: unpublished, sourceReference: unpublished.sourceReference });
    } catch (e) {
      refusal = e && e.message ? e.message : String(e);
    }
    check("a document the host does not have is refused with what the host said", unpublished.sourceReference > 0 && refusal && /HTTP 404/.test(refusal) && /SourceLink/.test(refusal), { unpublished, refusal });

    clearBreakpoints();
    await sleep(500);
    const end = ext.traffic.length;
    await session.customRequest("continue", { threadId: stopped.body.threadId });
    await waitForEnd(end);
    const exited = eventAfter("exited", end);
    check("the program runs to exit code 0", exited && exited.body.exitCode === 0 && /total=10/.test(outputAfter(from)), { exited, out: outputAfter(from) });
  } finally {
    server.close();
    fs.rmSync(cache, { recursive: true, force: true });
  }
}

// ---- session 13: the Disasm corpus ------------------------------------------------------

/**
 * The JIT's code through the editor's own disassembly view: "Open Disassembly View" on the
 * stop makes VS Code send `disassemble` around the frame's `instructionPointerReference`
 * itself (several hundred rows, most before the IP); "Step Over" with that view focused sends
 * `granularity: "instruction"`; an instruction breakpoint (set here through the session, as
 * the view's gutter would) stops with reason `instruction breakpoint`.
 */
async function disasmSession(check) {
  const source = path.join(DISASM_DIR, "Program.cs");
  const program = path.join(DISASM_DIR, "bin", "Debug", "net10.0", "Disasm.dll");
  check("program is built", fs.existsSync(program), program);
  clearBreakpoints();
  const callLine = lineOf(source, "BREAK: call");
  vscode.debug.addBreakpoints([breakpointAt(source, callLine)]);

  const from = ext.traffic.length;
  check("startDebugging accepted", await launch("hexdbg smoke: disasm", program));
  const stop = (await until("the breakpoint stop", () => eventAfter("stopped", from), 90000)).body;
  const session = vscode.debug.activeDebugSession;
  const threadId = stop.threadId;
  check("stopped at the breakpoint", stop.reason === "breakpoint", stop);
  const init = ext.traffic.find((t, i) => i >= from && t.dir === "<-" && t.m.type === "response" && t.m.command === "initialize");
  const caps = (init && init.m.body) || {};
  check("initialize advertises disassemble, stepping granularity and instruction breakpoints", caps.supportsDisassembleRequest === true && caps.supportsSteppingGranularity === true && caps.supportsInstructionBreakpoints === true, caps);
  const frame = (await topFrame(session, threadId))[0];
  check("the frame carries an instructionPointerReference", /^0x[0-9a-f]+$/.test(frame.instructionPointerReference || ""), frame);
  const ip = BigInt(frame.instructionPointerReference);

  // VS Code's own view asks.
  const beforeView = ext.traffic.length;
  await vscode.commands.executeCommand("debug.action.openDisassemblyView");
  const answered = await until("VS Code's disassemble", () => ext.traffic.slice(beforeView).find((t) => t.dir === "<-" && t.m.type === "response" && t.m.command === "disassemble" && t.m.success && (t.m.body.instructions || []).some((r) => BigInt(r.address) === ip)), 30000);
  const asked = ext.traffic.slice(beforeView).find((t) => t.dir === "->" && t.m.command === "disassemble" && t.m.seq === answered.m.request_seq);
  const rows = answered.m.body.instructions;
  check("the view's disassemble is answered with exactly the rows it asked for", asked && rows.length === asked.m.arguments.instructionCount, asked && asked.m.arguments);
  const at = rows.findIndex((r) => BigInt(r.address) === ip);
  check("the row at the IP is the breakpoint's line, in Program.cs", rows[at].line === callLine + 1 && /Program\.cs$/.test((rows[at].location || {}).path || ""), rows[at]);
  const call = rows.findIndex((r, i) => i > at && / ; Disasm\.Program\.Add\(int a, int b\)$/.test(r.instruction));
  check("the call to Add is named", call > at, rows.slice(at, at + 10));
  check("rows before the method are invalid, one per byte", rows[0].presentationHint === "invalid" && rows[0].instruction === "??" && BigInt(rows[1].address) - BigInt(rows[0].address) === 1n, rows.slice(0, 2));
  check("failures none from disassemble", !ext.traffic.slice(beforeView).some((t) => t.dir === "<-" && t.m.type === "response" && t.m.command === "disassemble" && !t.m.success), null);

  // Step over, from the view: one instruction.
  const beforeStep = ext.traffic.length;
  await vscode.commands.executeCommand("workbench.action.debug.stepOver");
  const stepped = (await until("the step stop", () => eventAfter("stopped", beforeStep), 30000)).body;
  const next = ext.traffic.slice(beforeStep).find((t) => t.dir === "->" && t.m.command === "next");
  check("VS Code steps by instruction from the disassembly view", next && next.m.arguments.granularity === "instruction", next && next.m.arguments);
  const afterStep = (await topFrame(session, threadId))[0];
  check("the step moved the IP one instruction", stepped.reason === "step" && BigInt(afterStep.instructionPointerReference) === BigInt(rows[at + 1].address), { stepped, ip: afterStep.instructionPointerReference, expected: rows[at + 1].address });

  // An instruction breakpoint at the call, mid-line.
  const set = await session.customRequest("setInstructionBreakpoints", { breakpoints: [{ instructionReference: frame.instructionPointerReference, offset: Number(BigInt(rows[call].address) - ip) }] });
  check("the instruction breakpoint is verified", set.breakpoints.length === 1 && set.breakpoints[0].verified, set);
  const hit = await andStop(session, "continue", { threadId }, "the instruction breakpoint");
  const atCall = (await topFrame(session, threadId))[0];
  check("it stops as an instruction breakpoint, at the call", hit.reason === "instruction breakpoint" && BigInt(atCall.instructionPointerReference) === BigInt(rows[call].address), { hit, ip: atCall.instructionPointerReference });

  await session.customRequest("setInstructionBreakpoints", { breakpoints: [] });
  clearBreakpoints();
  await sleep(500);
  const beforeContinue = ext.traffic.length;
  await session.customRequest("continue", { threadId });
  await waitForEnd(beforeContinue);
  check("the program ran to its end", /\[disasm\] total=9/.test(outputAfter(from)), outputAfter(from));
  await vscode.commands.executeCommand("workbench.action.closeAllEditors");
}

// ---- session 14: a child process -------------------------------------------------------------

/**
 * difftest's Children/Parent corpus with `autoAttachChildProcesses`: the program starts
 * `dotnet Child.dll` and waits. The adapter asks VS Code for a session for the child
 * (`startDebugging`, an attach to its pid), VS Code opens one -- a second adapter process --
 * as a child of the first, and the child, held at its runtime's startup until that session
 * attached, stops at a breakpoint on the first statement of its own Main, having printed
 * nothing. Continued, it exits, and the parent prints its exit code and ends with it.
 */
async function childrenSession(check) {
  const dir = path.join(REPO, "difftest", "corpus", "Children");
  const childSource = path.join(dir, "Child", "Program.cs");
  const program = path.join(dir, "Parent", "bin", "Debug", "net10.0", "Parent.dll");
  check("program is built", fs.existsSync(program), program);
  clearBreakpoints();
  const first = lineOf(childSource, "BREAK: child_first");
  vscode.debug.addBreakpoints([breakpointAt(childSource, first)]);
  const sessions = [];
  const listening = vscode.debug.onDidStartDebugSession((s) => sessions.push(s));
  try {
    const from = ext.traffic.length;
    const started = await vscode.debug.startDebugging(vscode.workspace.workspaceFolders[0], {
      type: "hexdbg",
      request: "launch",
      name: "hexdbg smoke: parent",
      program,
      cwd: path.dirname(program),
      justMyCode: true,
      autoAttachChildProcesses: true,
    });
    check("startDebugging accepted", started);
    const parent = sessions.find((s) => s.name === "hexdbg smoke: parent");
    check("the parent's session started", !!parent, sessions.map((s) => s.name));
    const init = ext.traffic.slice(from).find((t) => t.dir === "->" && t.m.type === "request" && t.m.command === "initialize");
    check("VS Code says it opens sessions an adapter asks for", init && init.m.arguments.supportsStartDebuggingRequest === true, init && init.m.arguments);
    const asked = await until("startDebugging from the adapter", () => ext.traffic.slice(from).find((t) => t.dir === "<-" && t.m.type === "request" && t.m.command === "startDebugging"), 60000);
    const config = asked.m.arguments.configuration || {};
    check("the adapter asks for an attach to the child, named for it, with the parent's settings", asked.m.arguments.request === "attach" && Number.isInteger(config.processId) && /^Child \(\d+\)$/.test(config.name) && config.justMyCode === true && config.autoAttachChildProcesses === true, asked.m.arguments);
    check("the child was caught at its runtime's startup (a hold to release)", !!(config.__hexdbgChild && config.__hexdbgChild.token), config.__hexdbgChild);
    const answered = await until("VS Code's answer to startDebugging", () => ext.traffic.slice(from).find((t) => t.dir === "->" && t.m.type === "response" && t.m.command === "startDebugging"), 60000);
    check("VS Code opened the session", answered.m.success, answered.m);
    const child = await until("the child's session", () => sessions.find((s) => s.name === config.name), 30000);
    check("the child's session is the parent's child, with its own adapter", child.parentSession && parent && child.parentSession.id === parent.id && child.id !== parent.id, { parent: child.parentSession && child.parentSession.name });
    const attach = ext.traffic.find((t) => t.sid === child.id && t.dir === "->" && t.m.command === "attach");
    check("VS Code attaches it by the pid the adapter named", attach && attach.m.arguments.processId === config.processId, attach && attach.m.arguments);

    const stopped = await until("the child's breakpoint stop", () => ext.traffic.find((t, i) => i >= from && t.sid === child.id && t.dir === "<-" && t.m.type === "event" && t.m.event === "stopped"), 60000);
    check("the child stops at the breakpoint", stopped.m.body.reason === "breakpoint", stopped.m.body);
    const frame = (await topFrame(child, stopped.m.body.threadId))[0];
    check("on the first statement of its own Main", frame.line === first + 1 && frame.source && frame.source.path === childSource, { line: frame.line, source: frame.source });
    const args = await evaluate(child, frame.id, "args.Length", "watch");
    check("its arguments read in its session", args.ok && args.result === "1", args);
    const childOutput = () => ext.traffic.slice(from).filter((t) => t.sid === parent.id && t.dir === "<-" && t.m.type === "event" && t.m.event === "output").map((t) => t.m.body.output).join("");
    check("nothing of the child has run: it has printed nothing", !/\[child\]/.test(childOutput()), childOutput());

    const beforeContinue = ext.traffic.length;
    await child.customRequest("continue", { threadId: stopped.m.body.threadId });
    const childEnd = await until("the child's exit", () => ext.traffic.find((t, i) => i >= beforeContinue && t.sid === child.id && t.dir === "<-" && t.m.type === "event" && t.m.event === "exited"), 30000);
    // Its code is the parent's to reap: an attached session reports 0, as every attach does
    // on Linux (ROADMAP §4E, exit codes); the parent's session reports the real one below.
    check("the child's session sees it exit", !!childEnd, childEnd.m.body);
    const parentEnd = await until("the parent's exit", () => ext.traffic.find((t, i) => i >= beforeContinue && t.sid === parent.id && t.dir === "<-" && t.m.type === "event" && t.m.event === "exited"), 30000);
    check("the parent waited for it and returns its code", parentEnd.m.body.exitCode === 7 && /\[parent\] child exited with 7/.test(childOutput()) && /\[child\] started by parent/.test(childOutput()), { exit: parentEnd.m.body, output: childOutput() });
    await until("no active session", () => !vscode.debug.activeDebugSession, 15000);
  } finally {
    listening.dispose();
    clearBreakpoints();
  }
}

// ---- session 15: Run Without Debugging (noDebug) -----------------------------------------

/**
 * Ctrl+F5: VS Code starts the same configuration with `noDebug: true`, and the program runs
 * past a breakpoint it would stop at, its output in the debug console and its exit code
 * reported (crates/hexdbg/src/nodebug.rs). A setting the adapter does not read is named on
 * the console (src/settings.rs).
 */
async function noDebugSession(check) {
  const dir = path.join(REPO, "difftest", "corpus", "Terminal");
  const source = path.join(dir, "Program.cs");
  const program = path.join(dir, "bin", "Debug", "net10.0", "Terminal.dll");
  check("program is built", fs.existsSync(program), program);
  clearBreakpoints();
  vscode.debug.addBreakpoints([breakpointAt(source, lineOf(source, "BREAK: read"))]);
  const from = ext.traffic.length;
  const started = await vscode.debug.startDebugging(
    vscode.workspace.workspaceFolders[0],
    { type: "hexdbg", request: "launch", name: "hexdbg smoke: noDebug", program, cwd: dir, stopAtEntyr: true },
    { noDebug: true }
  );
  check("startDebugging accepted", started);
  const launch = await until("the launch request", () => ext.traffic.slice(from).find((t) => t.dir === "->" && t.m.type === "request" && t.m.command === "launch"), 30000);
  check("VS Code sends noDebug: true", launch.m.arguments.noDebug === true, launch.m.arguments);
  await waitForEnd(from);
  check("the program ran past its breakpoint", stopsAfter(from).length === 0, stopsAfter(from));
  check("its output is in the debug console", /\[terminal\] hello \(end of input\)/.test(outputsAfter("stdout", from).map((o) => o.output).join("")), outputAfter(from));
  const exited = eventAfter("exited", from);
  check("its exit code is reported", exited && exited.body.exitCode === 14, exited);
  const console_ = outputsAfter("console", from).map((o) => o.output).join("");
  check("a setting the adapter does not read is named", console_.includes("'stopAtEntyr' is not a launch setting"), console_);
  check("VS Code's own keys are not", !/__sessionId|__configurationTarget|'name'|'type'/.test(console_), console_);
  clearBreakpoints();
}

// ---- session 16: a delegate links to its lambda (valueLocationReference) -------------------

/**
 * In the Stepping corpus at `call_lambda`, the local `twice` holds `v => v * 2`: its variable
 * carries `valueLocationReference`, which VS Code renders as a link, and the `locations`
 * request VS Code sends on a click answers the lambda's line at its body's column
 * (crates/engine/src/locations.rs). An `int` local carries none.
 */
async function locationsSession(check) {
  const dir = path.join(REPO, "difftest", "corpus", "Stepping");
  const source = path.join(dir, "Program.cs");
  const program = path.join(dir, "bin", "Debug", "net10.0", "Stepping.dll");
  check("program is built", fs.existsSync(program), program);
  clearBreakpoints();
  vscode.debug.addBreakpoints([breakpointAt(source, lineOf(source, "BREAK: call_lambda"))]);
  const from = ext.traffic.length;
  check("startDebugging accepted", await launch("hexdbg smoke: locations", program));
  const stop = (await until("the call_lambda stop", () => eventAfter("stopped", from), 60000)).body;
  const session = vscode.debug.activeDebugSession;
  const frame = (await topFrame(session, stop.threadId))[0];
  const scopes = await session.customRequest("scopes", { frameId: frame.id });
  const locals = (await session.customRequest("variables", { variablesReference: scopes.scopes[0].variablesReference })).variables;
  const twice = locals.find((v) => v.name === "twice");
  check("the delegate carries a valueLocationReference", twice && twice.valueLocationReference > 0, twice);
  const total = locals.find((v) => v.name === "total");
  check("an int carries none", total && total.valueLocationReference === undefined, total);
  const at = await session.customRequest("locations", { locationReference: twice.valueLocationReference });
  const lambdaLine0 = lineOf(source, "BREAK: lambda_body");
  const column = fs.readFileSync(source, "utf8").split(/\r?\n/)[lambdaLine0].indexOf("v * 2") + 1;
  check("locations answers the lambda's body", at.line === lambdaLine0 + 1 && at.column === column && at.source.path === source, at);
  await session.customRequest("continue", { threadId: stop.threadId });
  await waitForEnd(from);
  clearBreakpoints();
}

/**
 * Sessions whose feature the adapter builds for Linux and macOS only: a launch in a terminal
 * (`terminal.rs`: the launcher needs `exec`) and child processes (`engine/src/session.rs`:
 * "debugging child processes is built for Linux and macOS"). On Windows they would only time
 * out, so they are not run there, and say so.
 */
const UNIX_ONLY = new Set(["terminal", "children"]);

async function run() {
  const checks = [];
  let prefix = "";
  const check = (name, ok, detail) => checks.push({ name: prefix + name, ok: !!ok, detail });
  check("adapter exists", fs.existsSync(ext.ADAPTER), ext.ADAPTER);
  for (const [name, session] of [["linq", linqSession], ["smoke", smokeSession], ["more", moreSession], ["attach", attachSession], ["funceval", funcEvalSession], ["embedded", embeddedSession], ["goto", gotoSession], ["memory", memorySession], ["settings", settingsSession], ["sourcemap", sourceMapSession], ["terminal", terminalSession], ["inline", inlineSession], ["sourcelink", sourceLinkSession], ["disasm", disasmSession], ["children", childrenSession], ["nodebug", noDebugSession], ["locations", locationsSession]].filter(([name]) => !process.env.HEXDBG_SMOKE_ONLY || process.env.HEXDBG_SMOKE_ONLY.split(",").includes(name))) {
    if (process.platform === "win32" && UNIX_ONLY.has(name)) {
      console.log(`[hexdbg smoke] ${name}: not run on Windows (the feature is built for Linux and macOS)`);
      continue;
    }
    prefix = `${name}: `;
    try {
      await session(check);
    } catch (e) {
      check("the session ran to completion", false, e && e.stack ? e.stack : String(e));
      if (vscode.debug.activeDebugSession) await vscode.debug.stopDebugging();
      await sleep(1000);
    }
  }
  report(checks);
  const failed = checks.filter((c) => !c.ok);
  if (failed.length) throw new Error(`${failed.length} of ${checks.length} checks failed; see vscode-smoke/out/report.json`);
}

/** The whole exchange, plus what a reader wants from it first: failures and slow replies. */
function report(checks) {
  const requests = new Map();
  const failures = [];
  const slow = [];
  for (const t of ext.traffic) {
    if (t.dir === "->" && t.m.type === "request") requests.set(t.m.seq, t);
    if (t.dir === "<-" && t.m.type === "response") {
      const req = requests.get(t.m.request_seq);
      requests.delete(t.m.request_seq);
      if (!t.m.success) failures.push({ command: t.m.command, message: t.m.message, body: t.m.body, arguments: req && req.m.arguments });
      if (req && t.ms - req.ms > 1000) slow.push({ command: t.m.command, ms: t.ms - req.ms });
    }
  }
  const unanswered = [...requests.values()].map((t) => ({ command: t.m.command, arguments: t.m.arguments }));
  const sequence = ext.traffic
    .filter((t) => t.m.type === "request" || t.m.type === "event")
    .map((t) => `${t.ms}ms ${t.dir} ${t.m.type === "request" ? t.m.command : "event " + t.m.event}`);
  fs.mkdirSync(ext.OUT, { recursive: true });
  fs.writeFileSync(path.join(ext.OUT, "traffic.json"), JSON.stringify(ext.traffic, null, 1));
  fs.writeFileSync(
    path.join(ext.OUT, "report.json"),
    JSON.stringify({ checks, failedResponses: failures, unanswered, slow, sequence }, null, 1)
  );
  const failed = checks.filter((c) => !c.ok);
  console.log(`[hexdbg smoke] ${checks.length - failed.length}/${checks.length} checks passed`);
  for (const c of failed) console.log(`[hexdbg smoke] FAIL ${c.name}: ${JSON.stringify(c.detail).slice(0, 400)}`);
}

module.exports = { run };
