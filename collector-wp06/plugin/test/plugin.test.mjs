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
  const deadline = Date.now() + 4000;
  while (posts.length < count && Date.now() < deadline) await new Promise((r) => setTimeout(r, 5));
  assert.ok(posts.length >= count, `expected at least ${count} posts, got ${posts.length}`);
  await new Promise((r) => setTimeout(r, 10));
}
async function start(options) {
  return mod.default.server({ directory: "/Users/someone/code/BHCANARY_plugin_dir", worktree: "/x", project: { id: "bca1a700-0000-4000-8000-000000000081" } }, options);
}

function eventStream() {
  const values = [];
  const waiters = [];
  return {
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
}

function emptyScanCtx(options, extra = {}) {
  return {
    options,
    location: { directory: "/invented/project" },
    session: {
      async list() { return { data: [], cursor: {} }; },
      form: { async list() { return []; } },
    },
    permission: { async list() { return []; } },
    ...extra,
  };
}

function memoryStorage(initial = []) {
  const stored = new Map(initial);
  const storage = {
    async get(key) { return stored.get(key); },
    async set(key, value) { stored.set(key, value); },
    async remove(key) { stored.delete(key); },
    async scan({ prefix, after, limit = 1000 }) {
      const entries = [...stored.keys()].sort().filter((key) => key.startsWith(prefix)).map((key) => ({ key, value: stored.get(key) }));
      const start = after ? entries.findIndex((entry) => entry.key === after) + 1 : 0;
      const page = entries.slice(Math.max(0, start), Math.max(0, start) + limit);
      return { entries: page, next: entries[Math.max(0, start) + limit]?.key };
    },
  };
  return { stored, storage };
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
  const { stored, storage } = memoryStorage();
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
  for (let n = 0; n < 100 && !stored.has(`open-requests:${sha("/invented/project")}:${process.pid}`); n += 1) await new Promise((r) => setTimeout(r, 5));
  const saved = stored.get(`open-requests:${sha("/invented/project")}:${process.pid}`);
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

test("OpenCode 2 posts a permission before waiting for a hanging storage write", async () => {
  const { posts, options } = recorder();
  const stream = eventStream();
  const storage = {
    async get() { return []; },
    set() { return new Promise(() => {}); },
    async remove() {},
  };
  const ctx = emptyScanCtx(options, {
    storage,
    event: { subscribe: () => stream.iterable },
  });
  const cleanup = await mod.default.setup(ctx);
  await tick();
  assert.equal(posts.length, 0);
  stream.push({ type: "permission.asked", data: { sessionID: SID, id: "per_storage_never_blocks", action: "proof", resources: ["proof"] } });
  await waitForPosts(posts, 1);
  assert.equal(posts[0].body.type, "permission.asked");
  assert.equal(posts[0].body.rid, sha("per_storage_never_blocks"));
  await cleanup?.();
});

test("OpenCode 2 periodic scans query only sessions with an open wait", async () => {
  const { posts, options } = recorder();
  const OTHER_A = "ses_invented_other_a";
  const OTHER_B = "ses_invented_other_b";
  let sessionListCalls = 0;
  const permissionCalls = new Map();
  const formCalls = new Map();
  const count = (map, session) => map.set(session, (map.get(session) ?? 0) + 1);
  const ctx = emptyScanCtx(options, {
    session: {
      async list() {
        sessionListCalls += 1;
        return { data: [{ id: SID }, { id: OTHER_A }, { id: OTHER_B }], cursor: {} };
      },
      form: {
        async list(input) {
          count(formCalls, input.sessionID);
          return [];
        },
      },
    },
    permission: {
      async list(input) {
        count(permissionCalls, input.sessionID);
        return input.sessionID === SID ? [{ id: "per_scan_target_proof", sessionID: SID, action: "proof", resources: ["proof"] }] : [];
      },
    },
  });
  const cleanup = await mod.default.setup(ctx);
  await waitForPosts(posts, 1);
  assert.equal(posts[0].body.type, "permission.asked");
  await new Promise((r) => setTimeout(r, 150));
  const before = {
    sessions: sessionListCalls,
    otherA: permissionCalls.get(OTHER_A) ?? 0,
    otherB: permissionCalls.get(OTHER_B) ?? 0,
    formsOtherA: formCalls.get(OTHER_A) ?? 0,
  };
  await new Promise((r) => setTimeout(r, 5600));
  assert.equal(sessionListCalls, before.sessions, "a targeted round must not enumerate every session again");
  assert.equal(permissionCalls.get(OTHER_A) ?? 0, before.otherA, "a session without a wait is not queried");
  assert.equal(permissionCalls.get(OTHER_B) ?? 0, before.otherB, "a session without a wait is not queried");
  assert.equal(formCalls.get(OTHER_A) ?? 0, before.formsOtherA, "form scans are targeted too");
  await cleanup?.();
});

test("OpenCode 2 a scan never closes a request asked while that scan was listing", async () => {
  const { posts, options } = recorder();
  const stream = eventStream();
  const firstID = "per_scan_first";
  const midscanID = "per_scan_midscan";
  let listCalls = 0;
  let hangNextList = false;
  let hangingListCall = 0;
  let releaseHangingList;
  const rows = () => {
    const out = [{ id: firstID, sessionID: SID, action: "proof", resources: ["proof"] }];
    if (hangingListCall > 0) out.push({ id: midscanID, sessionID: SID, action: "proof", resources: ["proof"] });
    return out;
  };
  const ctx = emptyScanCtx(options, {
    event: { subscribe: () => stream.iterable },
    session: {
      async list() { return { data: [{ id: SID }], cursor: {} }; },
      form: { async list() { return []; } },
    },
    permission: {
      async list() {
        listCalls += 1;
        if (hangNextList) {
          hangNextList = false;
          hangingListCall = listCalls;
          await new Promise((resolve) => { releaseHangingList = resolve; });
          return [{ id: firstID, sessionID: SID, action: "proof", resources: ["proof"] }];
        }
        return rows();
      },
    },
  });
  const cleanup = await mod.default.setup(ctx);
  await waitForPosts(posts, 1);
  assert.equal(posts[0].body.type, "permission.asked");
  hangNextList = true;
  stream.push({ type: "permission.replied", data: { sessionID: SID } });
  const deadline = Date.now() + 4000;
  while (hangingListCall === 0 && Date.now() < deadline) await new Promise((r) => setTimeout(r, 5));
  assert.notEqual(hangingListCall, 0, "the idless reply triggered a scan that reached the permission list");
  stream.push({ type: "permission.asked", data: { sessionID: SID, id: midscanID, action: "proof", resources: ["proof"] } });
  await new Promise((r) => setTimeout(r, 30));
  releaseHangingList();
  await new Promise((r) => setTimeout(r, 200));
  assert.equal(posts.some((p) => p.body.type === "permission.replied" && p.body.rid === sha(midscanID)), false, "a mid-scan ask must not be closed");
  await cleanup?.();
});

test("OpenCode 2 an undelivered close is posted again after recovery", async () => {
  const dir = mkdtempSync(join(tmpdir(), "bh-plugin-"));
  const runtimeFile = join(dir, "runtime.json");
  writeFileSync(runtimeFile, JSON.stringify({ v: 1, port: 48123, secret: "s3cretpath_0123456789", token: "t0ken_value_0123456789" }), { mode: 0o600 });
  const attempts = [];
  let failCloses = true;
  const transport = (url, init) => {
    const body = JSON.parse(init.body);
    const failing = failCloses && body.type === "permission.replied";
    attempts.push({ body, ok: !failing, at: Date.now() });
    return failing ? Promise.reject(new Error("invented offline receiver")) : Promise.resolve({ ok: true, status: 204 });
  };
  const options = { runtimeFile, transport };
  const stream = eventStream();
  const permissionID = "per_close_recovery";
  let open = true;
  const ctx = emptyScanCtx(options, {
    event: { subscribe: () => stream.iterable },
    session: {
      async list() { return { data: [{ id: SID }], cursor: {} }; },
      form: { async list() { return []; } },
    },
    permission: {
      async list() { return open ? [{ id: permissionID, sessionID: SID, action: "proof", resources: ["proof"] }] : []; },
    },
  });
  const cleanup = await mod.default.setup(ctx);
  const started = Date.now();
  await waitForPosts(attempts, 1);
  open = false;
  stream.push({ type: "permission.replied", data: { sessionID: SID, requestID: permissionID } });
  await new Promise((r) => setTimeout(r, 900));
  failCloses = false;
  const deadline = Date.now() + 7000;
  while (!attempts.some((row) => row.ok && row.body.type === "permission.replied") && Date.now() < deadline) {
    await new Promise((r) => setTimeout(r, 10));
  }
  const recovered = attempts.filter((row) => row.ok && row.body.type === "permission.replied" && row.body.rid === sha(permissionID));
  assert.equal(recovered.length, 1, "exactly one recovered close is accepted");
  assert.ok(recovered[0].at - started >= 800, "the accepted close is the recovery post, not the first direct attempt");
  await cleanup?.();
});

test("OpenCode 2 an old shared storage row is not adopted while any server may be live", async () => {
  const { posts, options } = recorder();
  const key = `open-requests:${sha("/invented/project")}`;
  const { storage } = memoryStorage([[key, [{ t: "p", s: sha(SID), r: sha("per_old_shared_storage") }]]]);
  const ctx = emptyScanCtx(options, { storage });
  const cleanup = await mod.default.setup(ctx);
  await new Promise((r) => setTimeout(r, 1200));
  assert.equal(posts.some((p) => p.body.type === "permission.replied" && p.body.rid === sha("per_old_shared_storage")), false);
  await cleanup?.();
});

test("OpenCode 2 storage rows of another live server process are not adopted", async () => {
  const { posts, options } = recorder();
  const key = `open-requests:${sha("/invented/project")}:1`;
  const { storage } = memoryStorage([[key, [{ t: "p", s: sha(SID), r: sha("per_foreign_live_server") }]]]);
  const ctx = emptyScanCtx(options, { storage });
  const cleanup = await mod.default.setup(ctx);
  await new Promise((r) => setTimeout(r, 1200));
  assert.equal(posts.some((p) => p.body.type === "permission.replied" && p.body.rid === sha("per_foreign_live_server")), false);
  await cleanup?.();
});

test("OpenCode 2 storage rows of a dead server process are adopted once", async () => {
  const { posts, options } = recorder();
  const key = `open-requests:${sha("/invented/project")}:99999999`;
  const { stored, storage } = memoryStorage([[key, [{ t: "p", s: sha(SID), r: sha("per_dead_server_process") }]]]);
  const ctx = emptyScanCtx(options, {
    storage,
    session: {
      async list() { return { data: [{ id: SID }], cursor: {} }; },
      form: { async list() { return []; } },
    },
  });
  const cleanup = await mod.default.setup(ctx);
  await waitForPosts(posts, 1);
  assert.equal(posts[0].body.type, "permission.replied");
  assert.equal(posts[0].body.rid, sha("per_dead_server_process"));
  for (let n = 0; n < 100 && stored.has(key); n += 1) await new Promise((r) => setTimeout(r, 5));
  assert.equal(stored.has(key), false, "the adopted dead-process key is removed");
  await cleanup?.();
});

test("OpenCode 2 a hanging scan round times out instead of stopping later scans", async () => {
  const { options } = recorder();
  const stream = eventStream();
  let listCalls = 0;
  let hang = true;
  const ctx = emptyScanCtx(options, {
    event: { subscribe: () => stream.iterable },
    session: {
      async list() {
        listCalls += 1;
        if (hang) return new Promise(() => {});
        return { data: [], cursor: {} };
      },
      form: { async list() { return []; } },
    },
  });
  const cleanup = await mod.default.setup(ctx);
  const firstDeadline = Date.now() + 1500;
  while (listCalls < 1 && Date.now() < firstDeadline) await new Promise((r) => setTimeout(r, 5));
  assert.equal(listCalls, 1);
  await new Promise((r) => setTimeout(r, 10300));
  stream.push({ type: "permission.replied", data: { sessionID: SID } });
  const secondDeadline = Date.now() + 1500;
  while (listCalls < 2 && Date.now() < secondDeadline) await new Promise((r) => setTimeout(r, 10));
  hang = false;
  assert.ok(listCalls >= 2, "a later scan ran after the timed-out round");
  await cleanup?.();
});

test("OpenCode restart memory and its privacy boundary are documented", () => {
  const pluginText = readFileSync(join(repo, "collector-wp06/plugin/busyholm.js"), "utf8");
  const collectorText = readFileSync(join(repo, "collector-wp06/README.md"), "utf8");
  const rootText = readFileSync(join(repo, "README.md"), "utf8");
  for (const text of [pluginText, collectorText, rootText]) {
    assert.match(text, /one-way fingerprints/);
    assert.match(text, /OpenCode's own (plugin )?storage/);
  }
  assert.match(pluginText, /process id/);
  assert.doesNotMatch(pluginText, /hooks return at once/);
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
  await hooks.event({ event: fixture("agent-inputs/opencode/plugin/permission-replied.json") }); // duplicate reply delivery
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
