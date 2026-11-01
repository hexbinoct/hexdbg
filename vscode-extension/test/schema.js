// package.json's launch and attach attributes against the settings the adapter reads
// (hexdbg/crates/hexdbg/src/settings.rs): a setting offered in the editor that the adapter
// ignores is a promise the extension does not keep, and one the adapter reads that the schema
// leaves out is a red squiggle under a correct launch.json. No VS Code needed.
const fs = require("fs");
const path = require("path");

const rs = fs.readFileSync(path.join(__dirname, "..", "..", "hexdbg", "crates", "hexdbg", "src", "settings.rs"), "utf8");
function list(name) {
  const m = rs.match(new RegExp(`(?:pub )?const ${name}: &\\[&str\\] = &\\[([^\\]]*)\\]`, "s"));
  if (!m) throw new Error(`settings.rs has no ${name}`);
  return [...m[1].matchAll(/"([^"]+)"/g)].map((x) => x[1]);
}
const pkg = JSON.parse(fs.readFileSync(path.join(__dirname, "..", "package.json"), "utf8"));
const attrs = pkg.contributes.debuggers[0].configurationAttributes;
let failed = 0;
for (const [request, own] of [["launch", "LAUNCH"], ["attach", "ATTACH"]]) {
  // CLIENT: the client's own keys the adapter leaves alone; the schema offers the one a user
  // writes for hexdbg (debugServer), which VS Code itself acts on.
  const want = new Set([...list(own), ...list("SHARED"), ...list("EDITOR")]);
  const client = new Set(list("CLIENT"));
  const have = new Set(Object.keys(attrs[request].properties));
  for (const k of want) if (!have.has(k)) { console.log(`schema: ${request} lacks '${k}', which the adapter reads`); failed++; }
  for (const k of have) if (!want.has(k) && !client.has(k)) { console.log(`schema: ${request} offers '${k}', which the adapter does not read`); failed++; }
  for (const [k, v] of Object.entries(attrs[request].properties)) if (!v.description) { console.log(`schema: ${request}.${k} has no description`); failed++; }
  // `logging`'s own keys, the same both ways (settings.rs LOGGING): a typo under it is
  // named on the console by the adapter, so the schema must offer exactly what it reads.
  const logging = attrs[request].properties.logging;
  const reads = new Set(list("LOGGING"));
  const offers = new Set(Object.keys((logging && logging.properties) || {}));
  for (const k of reads) if (!offers.has(k)) { console.log(`schema: ${request}.logging lacks '${k}', which the adapter reads`); failed++; }
  for (const k of offers) if (!reads.has(k)) { console.log(`schema: ${request}.logging offers '${k}', which the adapter does not read`); failed++; }
  for (const [k, v] of Object.entries((logging && logging.properties) || {})) if (!v.description) { console.log(`schema: ${request}.logging.${k} has no description`); failed++; }
}
for (const c of pkg.contributes.debuggers[0].initialConfigurations) {
  for (const k of Object.keys(c)) if (!["name", "type", "request"].includes(k) && !(k in attrs[c.request].properties)) { console.log(`schema: initial configuration '${c.name}' uses '${k}'`); failed++; }
}
console.log(failed ? `[hexdbg extension] schema: ${failed} problems` : "[hexdbg extension] schema matches settings.rs");
process.exitCode = failed ? 1 : 0;
