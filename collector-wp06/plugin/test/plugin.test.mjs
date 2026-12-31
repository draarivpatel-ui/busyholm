// WP-06 acceptance test 1: in a simulated OpenCode run the plugin posts only allowlisted
// fields. Run with: npm run test:wp06
import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, writeFileSync, readFileSync, readdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repo = join(here, "..", "..", "..");
const mod = await import("../busyholm.js");

const ALLOWED_KEYS = new Set(["v", "agent", "type", "sid", "psid", "rid", "activity", "error", "tok", "et"]);
const TYPES = new Set([
  "session.created", "session.deleted", "session.busy", "session.idle", "session.error",
  "permission.asked", "permission.replied", "question.asked", "question.replied", "tool.after", "tokens",
]);
const ACTIVITIES = new Set(["shell", "edit", "read", "web", "delegate", "other"]);
const ERRORS = new Set(["aborted", "auth", "server_error", "max_output_tokens", "network", "unknown"]);
const HEX64 = /^[0-9a-f]{64}$/;
const sha = (s) => createHash("sha256").update(s).digest("hex");

const SID = "bca1a700-0000-4000-8000-00000000007f";
const PSID = "bca1a700-0000-4000-8000-00000000007f";

function fixture(rel) {
  return JSON.parse(readFileSync(join(repo, "fixtures", rel), "utf8"));
}
function allFixtures(dir) {
  return readdirSync(join(repo, "fixtures", dir)).filter((f) => f.endsWith(".json")).sort()
    .map((f) => [f, fixture(`${dir}/${f}`)]);
}

function recorder({ withRuntime = true, hang = false, fail = false } = {}) {
  const dir = mkdtempSync(join(tmpdir(), "bh-plugin-"));
  const runtimeFile = join(dir, "runtime.json");
  if (withRuntime) {
    writeFileSync(runtimeFile, JSON.stringify({ v: 1, port: 48123, secret: "s3cretpath_0123456789", token: "t0ken_value_0123456789" }), { mode: 0o600 });
  }
  const posts = [];
  const transport = (url, init) => {
    posts.push({ url, headers: init.headers, body: JSON.parse(init.body), raw: init.body });
    if (hang) return new Promise(() => {});
    if (fail) return Promise.reject(new Error("connect ECONNREFUSED BHCANARY_should_not_print"));
    return Promise.resolve({ ok: true, status: 204 });
  };
  return { posts, options: { runtimeFile, transport } };
}
const tick = () => new Promise((r) => setTimeout(r, 30));
async function waitForPosts(posts, count) {
  const deadline = Date.now() + 1500;
  while (posts.length < count && Date.now() < deadline) await new Promise((r) => setTimeout(r, 5));
  assert.ok(posts.length >= count, `expected at least ${count} posts, got ${posts.length}`);
  await new Promise((r) => setTimeout(r, 10));
}
async function start(options) {
  return mod.default.server({ directory: "/Users/someone/code/BHCANARY_plugin_dir", worktree: "/x", project: { id: "bca1a700-0000-4000-8000-000000000081" } }, options);
}

test("the module has exactly one export, a default object with id, server() and setup() (both loader rules)", () => {
  assert.deepEqual(Object.keys(mod), ["default"]);
  assert.equal(typeof mod.default, "object");
  assert.equal(typeof mod.default.id, "string");
  assert.equal(typeof mod.default.server, "function");
  assert.equal(typeof mod.default.setup, "function");
});

test("OpenCode 2 setup subscribes only to real v2 events, registers execute.after and cleans up silently", async () => {
  const { posts, options } = recorder();
  const values = [];
  const waiters = [];
  const stream = {
    push(value) {
      if (waiters.length) waiters.shift()({ value, done: false });
      else values.push(value);
    },
    iterable: {
      [Symbol.asyncIterator]() {
        return {
          next() {
            if (values.length) return Promise.resolve({ value: values.shift(), done: false });
            return new Promise((resolve) => waiters.push(resolve));
          },
          return() {
            for (const resolve of waiters.splice(0)) resolve({ done: true, value: undefined });
            return Promise.resolve({ done: true, value: undefined });
          },
        };
      },
    },
  };
  let subscribed = null;
  const toolHooks = [];
  let disposed = 0;
  const ctx = {
    options,
    event: {
      subscribe(input) {
        subscribed = input;
        return stream.iterable;
      },
    },
    tool: {
      async hook(name, callback) {
        toolHooks.push({ name, callback });
        return { dispose() { disposed += 1; } };
      },
    },
  };
  const cleanup = await mod.default.setup(ctx);
  assert.deepEqual(subscribed.types, [
    "session.created", "session.deleted", "session.execution.started", "session.execution.succeeded",
    "session.execution.failed", "session.execution.interrupted", "session.usage.updated",
    "permission.asked", "permission.replied", "form.created", "form.replied", "form.cancelled",
  ]);
  assert.equal(typeof subscribed.signal?.aborted, "boolean");
  assert.deepEqual(toolHooks.map((hook) => hook.name), ["execute.after"]);
  stream.push({ type: "session.execution.started", data: { sessionID: SID } });
  await waitForPosts(posts, 1);
  assert.equal(posts[0].body.type, "session.busy");
  await toolHooks[0].callback({ tool: "shell", sessionID: SID, status: "completed", result: {} });
  await waitForPosts(posts, 2);
  assert.deepEqual(posts.map((p) => p.body.type), ["session.busy", "tool.after"]);
  stream.push({ type: "session.created", data: { info: { id: SID } } });
  await waitForPosts(posts, 3);
  const done = cleanup();
  assert.equal(typeof done?.then, "function", "OpenCode 2 awaits an asynchronous cleanup");
  await assert.doesNotReject(done);
  assert.equal(disposed, 1);
  assert.equal(subscribed.signal.aborted, true);
  await tick();
  assert.equal(posts.length, 3, "plugin reload is not session end: unload must not close live OpenCode sessions");
});


test("OpenCode 2 setup rediscovers permission and form waits that are already open", async () => {
  const { posts, options } = recorder();
  const permissionID = "per_busyholm_scan_proof";
  const formID = "frm_busyholm_scan_proof";
  const seen = { sessionList: null, permissionList: null, formList: null };
  const ctx = {
    options,
    location: { directory: "/invented/project" },
    session: {
      async list(input) {
        seen.sessionList = input;
        return { data: [{ id: SID }], cursor: {} };
      },
      form: {
        async list(input) {
          seen.formList = input;
          return [{ id: formID, sessionID: SID, fields: [] }];
        },
      },
    },
    permission: {
      async list(input) {
        seen.permissionList = input;
        return [{ id: permissionID, sessionID: SID, action: "proof", resources: ["proof"] }];
      },
    },
  };
  const cleanup = await mod.default.setup(ctx);
  await waitForPosts(posts, 2);
  assert.deepEqual(posts.map((p) => p.body.type), ["permission.asked", "question.asked"]);
  assert.equal(posts[0].body.sid, sha(SID));
  assert.equal(posts[0].body.rid, sha(permissionID));
  assert.equal(posts[1].body.sid, sha(SID));
  assert.equal(posts[1].body.rid, sha(formID));
  assert.equal(seen.sessionList?.directory, undefined);
  assert.deepEqual(seen.permissionList, { sessionID: SID });
  assert.deepEqual(seen.formList, { sessionID: SID });
  await cleanup?.();
});


test("OpenCode 2 scan closes a wait that disappeared while its reply had no request id", async () => {
  const { posts, options } = recorder();
  const permissionID = "per_busyholm_scan_close";
  let open = true;
  const values = [];
  const waiters = [];
  const stream = {
    push(value) {
      if (waiters.length) waiters.shift()({ value, done: false });
      else values.push(value);
    },
    iterable: {
      [Symbol.asyncIterator]() {
        return {
          next() {
            if (values.length) return Promise.resolve({ value: values.shift(), done: false });
            return new Promise((resolve) => waiters.push(resolve));
          },
          return() {
            for (const resolve of waiters.splice(0)) resolve({ done: true, value: undefined });
            return Promise.resolve({ done: true, value: undefined });
          },
        };
      },
    },
  };
  const ctx = {
    options,
    location: { directory: "/invented/project" },
    event: { subscribe: () => stream.iterable },
    session: {
      async list() {
        return { data: [{ id: SID }], cursor: {} };
      },
      form: {
        async list() {
          return [];
        },
      },
    },
    permission: {
      async list() {
        return open ? [{ id: permissionID, sessionID: SID, action: "proof", resources: ["proof"] }] : [];
      },
    },
  };
  const cleanup = await mod.default.setup(ctx);
  await waitForPosts(posts, 1);
  assert.equal(posts[0].body.type, "permission.asked");
  open = false;
  stream.push({ type: "permission.replied", data: { sessionID: SID } });
  await waitForPosts(posts, 3);
  assert.deepEqual(posts.map((p) => p.body.type), ["permission.asked", "permission.replied", "permission.replied"]);
  assert.equal(posts[1].body.rid, undefined, "the malformed reply itself has no id");
  assert.equal(posts[2].body.rid, sha(permissionID), "the scan supplies the missing id");
  await cleanup?.();
});


test("OpenCode 2 restart memory stores only digests and closes requests missing after reload", async () => {
  const { posts, options } = recorder();
  const permissionID = "per_busyholm_restart_memory";
  let open = true;
  const stored = new Map();
  const storage = {
    async get(key) { return stored.get(key); },
    async set(key, value) { stored.set(key, value); },
    async remove(key) { stored.delete(key); },
  };
  const ctx = () => ({
    options,
    storage,
    location: { directory: "/invented/project" },
    session: {
      async list() {
        return { data: [{ id: SID }], cursor: {} };
      },
      form: {
        async list() {
          return [];
        },
      },
    },
    permission: {
      async list() {
        return open ? [{ id: permissionID, sessionID: SID, action: "proof", resources: ["proof"] }] : [];
      },
    },
  });
  const first = await mod.default.setup(ctx());
  await waitForPosts(posts, 1);
  assert.equal(posts[0].body.type, "permission.asked");
  for (let n = 0; n < 100 && !stored.has(`open-requests:${sha("/invented/project")}`); n += 1) await new Promise((r) => setTimeout(r, 5));
  const saved = stored.get(`open-requests:${sha("/invented/project")}`);
  assert.ok(Array.isArray(saved), "the open request is stored before the reload");
  assert.deepEqual(saved, [{ t: "p", s: sha(SID), r: sha(permissionID) }]);
  assert.equal(JSON.stringify(saved).includes(SID), false);
  assert.equal(JSON.stringify(saved).includes(permissionID), false);
  await first?.();

  open = false;
  const second = await mod.default.setup(ctx());
  await waitForPosts(posts, 2);
  assert.equal(posts[1].body.type, "permission.replied");
  assert.equal(posts[1].body.rid, sha(permissionID));
  assert.equal(posts[1].body.sid, sha(SID));
  await second?.();
});

test("every posted body has only allowlisted keys with closed, well-typed values", async () => {
  const { posts, options } = recorder();
  const hooks = await start(options);
  for (const dir of ["agent-inputs/opencode/plugin", "wp06/opencode/plugin-v2"]) {
    for (const [name, ev] of allFixtures(dir)) {
      if (ev.input && ev.type?.startsWith("tool.execute")) {
        await hooks[ev.type]?.(ev.input, ev.output);
      } else {
        await hooks.event?.({ event: ev });
      }
    }
  }
  await waitForPosts(posts, 8);
  assert.ok(posts.length >= 8, `expected several posts, got ${posts.length}`);
  for (const p of posts) {
    for (const [k, v] of Object.entries(p.body)) {
      assert.ok(ALLOWED_KEYS.has(k), `key ${k} is not allowlisted`);
      if (["sid", "psid", "rid"].includes(k)) assert.match(v, HEX64);
    }
    assert.equal(p.body.v, 1);
    assert.equal(p.body.agent, "opencode");
    assert.ok(TYPES.has(p.body.type), p.body.type);
    if ("activity" in p.body) assert.ok(ACTIVITIES.has(p.body.activity));
    if ("error" in p.body) assert.ok(ERRORS.has(p.body.error));
    if ("tok" in p.body) assert.ok(Number.isInteger(p.body.tok) && p.body.tok >= 0 && p.body.tok <= 1e9);
    if ("et" in p.body) assert.ok(Number.isInteger(p.body.et) && p.body.et > 946684800000);
    assert.ok(p.raw.length < 600, "bodies stay tiny");
  }
});

test("no canary: text markers never reach the wire, and raw session ids never reach the wire either (digests only)", async () => {
  const { posts, options } = recorder();
  const hooks = await start(options);
  for (const dir of ["agent-inputs/opencode/plugin", "wp06/opencode/plugin-v2"]) {
    for (const [, ev] of allFixtures(dir)) {
      if (ev.input && ev.type?.startsWith("tool.execute")) await hooks[ev.type]?.(ev.input, ev.output);
      else await hooks.event?.({ event: ev });
    }
  }
  await waitForPosts(posts, 8);
  const wire = JSON.stringify(posts.map((p) => ({ url: p.url.replace(/s3cretpath_0123456789/, "SECRET"), h: Object.keys(p.headers), b: p.raw })));
  assert.doesNotMatch(wire, /BHCANARY/i);
  assert.doesNotMatch(wire, /bca1a700/i);
  assert.doesNotMatch(wire, /bca1a700000040008000/i);
});

test("session lifecycle maps to the closed event names with hashed ids", async () => {
  const { posts, options } = recorder();
  const hooks = await start(options);
  const send = (name) => hooks.event({ event: fixture(name) });
  await send("agent-inputs/opencode/plugin/session-created.json");
  await send("agent-inputs/opencode/plugin/session-created-subagent.json");
  await send("agent-inputs/opencode/plugin/session-status-busy.json");
  await send("agent-inputs/opencode/plugin/session-idle.json");
  await send("wp06/opencode/plugin-v2/session-deleted.json");
  await waitForPosts(posts, 5);
  assert.deepEqual(posts.map((p) => p.body.type), ["session.created", "session.created", "session.busy", "session.idle", "session.deleted"]);
  assert.equal(posts[0].body.sid, sha(SID));
  assert.equal(posts[0].body.psid, undefined);
  assert.equal(posts[1].body.sid, sha("bca1a700-0000-4000-8000-000000000080"));
  assert.equal(posts[1].body.psid, sha(PSID));
  assert.ok(posts.every((p) => Number.isInteger(p.body.et)));
});

test("captured OpenCode 2 lifecycle events map to the closed wire names and keep the parent link", async () => {
  const { posts, options } = recorder();
  const hooks = await start(options);
  const send = (name) => hooks.event({ event: fixture(`wp06/opencode/plugin-v2/${name}`) });
  await send("session-created-v2.json");
  await send("session-created-child-v2.json");
  await send("session-execution-started.json");
  await send("session-execution-succeeded.json");
  await send("session-deleted-v2.json");
  await send("session-deleted-parent-v2.json");
  await waitForPosts(posts, 6);
  assert.deepEqual(posts.map((p) => p.body.type), [
    "session.created", "session.created", "session.busy", "session.idle", "session.deleted", "session.deleted",
  ]);
  assert.equal(posts[0].body.sid, sha(SID));
  assert.equal(posts[0].body.psid, undefined);
  assert.equal(posts[1].body.sid, sha("bca1a700-0000-4000-8000-000000000080"));
  assert.equal(posts[1].body.psid, sha(SID));
  assert.equal(posts[4].body.psid, sha(SID));
  assert.equal(posts[5].body.psid, undefined);
});

test("noise is dropped: retry status, part updates, file edits, session.updated, tool.execute.before", async () => {
  const { posts, options } = recorder();
  const hooks = await start(options);
  await hooks.event({ event: { type: "server.connected", data: {} } });
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/session-status-retry.json") });
  await hooks.event({ event: fixture("agent-inputs/opencode/plugin/message-part-updated.json") });
  await hooks.event({ event: fixture("agent-inputs/opencode/plugin/file-edited.json") });
  await hooks.event({ event: fixture("agent-inputs/opencode/plugin/session-updated.json") });
  const before = fixture("agent-inputs/opencode/plugin/tool-execute-before.json");
  await hooks["tool.execute.before"]?.(before.input, before.output);
  await tick();
  assert.equal(posts.length, 0);
});

test("permission and question events, both payload shapes, are deduplicated by request id", async () => {
  const { posts, options } = recorder();
  const hooks = await start(options);
  await hooks.event({ event: fixture("agent-inputs/opencode/plugin/permission-asked.json") });   // v1 shape
  await hooks.event({ event: fixture("agent-inputs/opencode/plugin/permission-asked.json") });   // duplicate delivery
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/permission-asked-v2.json") });     // v2 shape, other id
  await hooks.event({ event: fixture("agent-inputs/opencode/plugin/permission-replied.json") }); // v1 reply
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/permission-replied-v2.json") });   // v2 reply
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/question-asked.json") });
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/question-replied.json") });
  await waitForPosts(posts, 6);
  assert.deepEqual(posts.map((p) => p.body.type), [
    "permission.asked", "permission.asked", "permission.replied", "permission.replied", "question.asked", "question.replied",
  ]);
  assert.equal(posts[0].body.rid, sha("bca1a700-0000-4000-8000-000000000086"));
  assert.equal(posts[1].body.rid, sha("bca1a700-0000-4000-8000-0000000000a1"));
  assert.equal(posts[0].body.sid, sha(SID));
});

test("OpenCode v2 form events ask and answer questions (form.created/replied/cancelled)", async () => {
  const { posts, options } = recorder();
  const hooks = await start(options);
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/form-created.json") });
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/form-created.json") }); // duplicate delivery
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/form-replied.json") });
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/form-cancelled.json") });
  await waitForPosts(posts, 3);
  assert.deepEqual(posts.map((p) => p.body.type), ["question.asked", "question.replied", "question.replied"]);
  assert.equal(posts[0].body.rid, sha("bca1a700-0000-4000-8000-0000000000c1"));
  assert.equal(posts[0].body.sid, sha(SID));
});

test("errors are reduced to a closed class; the message text is never read", async () => {
  const { posts, options } = recorder();
  const hooks = await start(options);
  await hooks.event({ event: fixture("agent-inputs/opencode/plugin/session-error.json") });
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/session-error-aborted.json") });
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/session-error-auth.json") });
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/session-execution-failed-invalid-request.json") });
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/session-execution-failed-auth.json") });
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/session-execution-interrupted.json") });
  for (const [type, status] of [["provider.transport", 0], ["provider.internal", 500], ["provider.rate-limit", 429], ["output-limit", 0]]) {
    const error = { type, message: "BHCANARY_error_message_must_not_leave" };
    if (status) error.status = status;
    await hooks.event({ event: { type: "session.execution.failed", data: { sessionID: SID, error } } });
  }
  await waitForPosts(posts, 10);
  assert.deepEqual(posts.map((p) => [p.body.type, p.body.error]), [
    ["session.error", "unknown"], ["session.error", "aborted"], ["session.error", "auth"],
    ["session.error", "unknown"], ["session.error", "auth"], ["session.error", "aborted"],
    ["session.error", "network"], ["session.error", "server_error"], ["session.error", "server_error"], ["session.error", "max_output_tokens"],
  ]);
  assert.doesNotMatch(JSON.stringify(posts.map((p) => p.body)), /BHCANARY_error_message/);
});

test("tool.execute.after posts the activity class from the tool NAME, never the name, args or output", async () => {
  const { posts, options } = recorder();
  const hooks = await start(options);
  const after = fixture("agent-inputs/opencode/plugin/tool-execute-after.json");
  await hooks["tool.execute.after"](after.input, after.output);
  const names = { bash: "shell", edit: "edit", write: "edit", patch: "edit", read: "read", grep: "read", glob: "read", list: "read", webfetch: "web", websearch: "web", task: "delegate", "BHCANARY_mcp_tool_name": "other" };
  for (const [tool, want] of Object.entries(names)) {
    await hooks["tool.execute.after"]({ ...after.input, tool }, after.output);
  }
  await waitForPosts(posts, 12);
  assert.equal(posts[0].body.type, "tool.after");
  assert.equal(posts[0].body.activity, "shell");
  assert.deepEqual(posts.slice(1).map((p) => p.body.activity), Object.values(names));
  assert.doesNotMatch(JSON.stringify(posts.map((p) => p.body)), /BHCANARY/i);
});

test("token deltas: first sight counts the message total, repeats add nothing, growth posts the difference", async () => {
  const { posts, options } = recorder();
  const hooks = await start(options);
  const ev = fixture("wp06/opencode/plugin-v2/message-updated-assistant.json");
  await hooks.event({ event: ev });
  await hooks.event({ event: ev });
  const bigger = structuredClone(ev);
  bigger.properties.info.tokens.output = 700; // +500
  await hooks.event({ event: bigger });
  const user = structuredClone(ev); user.properties.info.role = "user";
  await hooks.event({ event: user });
  await waitForPosts(posts, 2);
  assert.deepEqual(posts.map((p) => [p.body.type, p.body.tok]), [["tokens", 1590], ["tokens", 500]]);
});

test("captured OpenCode 2 usage totals post only their growth", async () => {
  const { posts, options } = recorder();
  const hooks = await start(options);
  for (const name of ["session-usage-updated.json", "session-usage-updated.json", "session-usage-updated-2.json", "session-usage-updated-3.json"]) {
    await hooks.event({ event: fixture(`wp06/opencode/plugin-v2/${name}`) });
  }
  await waitForPosts(posts, 3);
  assert.deepEqual(posts.map((p) => [p.body.type, p.body.tok]), [["tokens", 13], ["tokens", 14], ["tokens", 13]]);
});

test("transport: loopback URL with the path secret, token and agent headers, no Origin", async () => {
  const { posts, options } = recorder();
  const hooks = await start(options);
  await hooks.event({ event: fixture("agent-inputs/opencode/plugin/session-idle.json") });
  await waitForPosts(posts, 1);
  const p = posts[0];
  assert.equal(p.url, "http://127.0.0.1:48123/e/s3cretpath_0123456789");
  const h = Object.fromEntries(Object.entries(p.headers).map(([k, v]) => [k.toLowerCase(), v]));
  assert.equal(h["x-busyholm-token"], "t0ken_value_0123456789");
  assert.equal(h["x-busyholm-agent"], "opencode");
  assert.equal(h["content-type"], "application/json");
  assert.equal(h["origin"], undefined);
});

test("receiver absent, hung, failing, or runtime file missing or corrupt: silent, fast, never throws", async () => {
  const captured = [];
  const orig = { log: console.log, error: console.error, warn: console.warn, info: console.info, debug: console.debug };
  for (const k of Object.keys(orig)) console[k] = (...a) => captured.push(a.join(" "));
  const unhandled = [];
  const onUnhandled = (e) => unhandled.push(e);
  process.on("unhandledRejection", onUnhandled);
  try {
    const cases = [recorder({ withRuntime: false }), recorder({ hang: true }), recorder({ fail: true })];
    const corrupt = recorder(); writeFileSync(corrupt.options.runtimeFile, "{not json BHCANARY_corrupt"); cases.push(corrupt);
    const badPort = recorder(); writeFileSync(badPort.options.runtimeFile, JSON.stringify({ port: 22, secret: "../../etc/passwd", token: "x" })); cases.push(badPort);
    for (const c of cases) {
      const hooks = await start(c.options);
      const t0 = Date.now();
      await hooks.event({ event: fixture("agent-inputs/opencode/plugin/permission-asked.json") });
      await hooks["tool.execute.after"]({ tool: "bash", sessionID: SID, callID: "c" }, {});
      assert.ok(Date.now() - t0 < 200, "hooks return immediately");
    }
    await tick();
    assert.equal(cases[1].posts.length > 0, true, "the hung receiver was still attempted");
    assert.equal(cases[0].posts.length, 0);
    assert.equal(cases[3].posts.length, 0);
    assert.equal(cases[4].posts.length, 0, "an unsafe runtime file is refused");
  } finally {
    Object.assign(console, orig);
    process.off("unhandledRejection", onUnhandled);
  }
  assert.deepEqual(captured, []);
  assert.deepEqual(unhandled, []);
});

test("a malformed event never throws", async () => {
  const { posts, options } = recorder();
  const hooks = await start(options);
  for (const bad of [undefined, null, 5, "x", {}, { event: null }, { event: { type: "session.idle" } }, { event: { type: "session.idle", properties: { sessionID: 42 } } }, { event: { type: "session.created", properties: { info: [] } } }]) {
    await hooks.event(bad);
  }
  await hooks["tool.execute.after"](undefined, undefined);
  await hooks["tool.execute.after"]({ tool: 5, sessionID: null }, null);
  await tick();
  assert.equal(posts.length, 0);
});

test("a subagent session keeps its parent link on every later event; session.updated is learned from, never posted", async () => {
  const { posts, options } = recorder();
  const hooks = await start(options);
  await hooks.event({ event: fixture("agent-inputs/opencode/plugin/session-created-subagent.json") });
  const CHILD = "bca1a700-0000-4000-8000-000000000080";
  await hooks.event({ event: { type: "session.status", properties: { sessionID: CHILD, status: { type: "busy" } } } });
  await hooks["tool.execute.after"]({ tool: "task", sessionID: CHILD, callID: "c" }, {});
  await hooks.event({ event: { type: "session.idle", properties: { sessionID: CHILD } } });
  // a child first seen through session.updated
  const LATE = "bca1a700-0000-4000-8000-0000000000d1";
  await hooks.event({ event: { type: "session.updated", properties: { info: { id: LATE, parentID: SID } } } });
  await hooks.event({ event: { type: "session.idle", properties: { sessionID: LATE } } });
  await hooks.event({ event: { type: "session.idle", properties: { sessionID: SID } } });
  await waitForPosts(posts, 6);
  assert.deepEqual(posts.map((p) => p.body.type), ["session.created", "session.busy", "tool.after", "session.idle", "session.idle", "session.idle"]);
  for (const p of posts.slice(0, 4)) assert.equal(p.body.psid, sha(PSID));
  assert.equal(posts[4].body.psid, sha(SID));
  assert.equal(posts[5].body.psid, undefined);
});
