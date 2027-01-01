// Runs the plugin over every OpenCode fixture and prints each posted body, one per line.
// Used by the Rust end-to-end test (collector-wp06/tests/wire_e2e.rs).
import { mkdtempSync, writeFileSync, readFileSync, readdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const fixtures = join(here, "..", "..", "..", "fixtures");
const mod = await import("../busyholm.js");
const dir = mkdtempSync(join(tmpdir(), "bh-emit-"));
const runtimeFile = join(dir, "runtime.json");
writeFileSync(runtimeFile, JSON.stringify({ v: 1, port: 48123, secret: "s3cretpath_0123456789", token: "t0ken_value_0123456789" }), { mode: 0o600 });
const out = [];
const transport = async (_u, init) => { out.push(init.body); return { ok: true }; };
let warmups = 0;
async function startHooks() {
  const hooks = await mod.default.server({}, { runtimeFile, transport });
  const before = out.length;
  warmups += 1;
  await hooks.event?.({ event: { type: "session.idle", properties: { sessionID: `warmup${warmups}` } } });
  for (let i = 0; i < 200 && out.length === before; i += 1) await new Promise((r) => setTimeout(r, 5));
  if (out.length === before) throw new Error("the plugin runtime did not load");
  out.splice(before, 1);
  return hooks;
}
let hooks = await startHooks();
for (const d of ["agent-inputs/opencode/plugin", "wp06/opencode/plugin-v2"]) {
  for (const f of readdirSync(join(fixtures, d)).filter((x) => x.endsWith(".json")).sort()) {
    const ev = JSON.parse(readFileSync(join(fixtures, d, f), "utf8"));
    if (ev.input && ev.type?.startsWith("tool.execute")) await hooks[ev.type]?.(ev.input, ev.output);
    else await hooks.event?.({ event: ev });
    // These are independent fixtures that reuse the sample ids. A deletion really ends that
    // id now, so the next independent example starts from the empty memory of a fresh id.
    if (ev.type === "session.deleted") hooks = await startHooks();
  }
}
await new Promise((r) => setImmediate(r));
process.stdout.write(out.join("\n") + "\n");
