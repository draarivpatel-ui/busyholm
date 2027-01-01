// WP-06 acceptance test 1: in a simulated OpenCode run the plugin posts only allowlisted
// fields. Run with: npm run test:wp06
import test from "node:test";
import assert from "node:assert/strict";
import { AsyncLocalStorage } from "node:async_hooks";
import { createHash } from "node:crypto";
import { mkdtempSync, writeFileSync, readFileSync, readdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repo = join(here, "..", "..", "..");
const mod = await import("../busyholm.js");

const ALLOWED_KEYS = new Set(["v", "agent", "type", "sid", "psid", "rid", "activity", "error", "tok", "et", "pid"]);
const TYPES = new Set([
  "session.created", "session.deleted", "session.busy", "session.limited", "session.idle", "session.error",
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
  return { posts, options: { runtimeFile, transport }, runtimeFile };
}
const tick = () => new Promise((r) => setTimeout(r, 30));
async function waitForPosts(posts, count) {
  const deadline = Date.now() + 4000;
  while (posts.length < count && Date.now() < deadline) await new Promise((r) => setTimeout(r, 5));
  assert.ok(posts.length >= count, `expected at least ${count} posts, got ${posts.length}`);
  await new Promise((r) => setTimeout(r, 10));
}
async function waitForBody(posts, label, match) {
  const deadline = Date.now() + 4000;
  while (!posts.some((p) => match(p.body)) && Date.now() < deadline) await new Promise((r) => setTimeout(r, 5));
  assert.ok(posts.some((p) => match(p.body)), `expected ${label}`);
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

let scanCtxCount = 0;
function emptyScanCtx(options, extra = {}) {
  scanCtxCount += 1;
  return {
    options,
    location: { directory: `/invented/project/${scanCtxCount}` },
    session: {
      async list() { return { data: [], cursor: {} }; },
      form: { async list() { return []; } },
    },
    permission: { async list() { return []; } },
    ...extra,
  };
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
    "session.execution.failed", "session.execution.interrupted", "session.step.ended", "session.step.failed",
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
  const seen = { permissionList: [], formList: [] };
  const ctx = {
    options,
    location: { directory: "/invented/project" },
    session: {
      async list() {
        return { data: [{ id: SID }], cursor: {} };
      },
      form: {
        async list(input) {
          seen.formList.push(input ?? null);
          return [{ id: formID, sessionID: SID, fields: [] }];
        },
      },
    },
    permission: {
      async list(input) {
        seen.permissionList.push(input ?? null);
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
  assert.deepEqual(seen.permissionList, [{ sessionID: SID }], "the scan asks each session the server lists");
  assert.deepEqual(seen.formList, [{ sessionID: SID }], "the scan asks each session the server lists");
  await cleanup?.();
});


test("OpenCode 2 an answer without a request id names the sole matching wait without a scan", async () => {
  const { posts, options } = recorder();
  const permissionID = "per_busyholm_scan_close";
  let open = true;
  let listCalls = 0;
  const stream = eventStream();
  const ctx = emptyScanCtx(options, {
    event: { subscribe: () => stream.iterable },
    session: {
      async list() { return { data: [{ id: SID }], cursor: {} }; },
      form: { async list() { return []; } },
    },
    permission: {
      async list() {
        listCalls += 1;
        return open ? [{ id: permissionID, sessionID: SID, action: "proof", resources: ["proof"] }] : [];
      },
    },
  });
  const cleanup = await mod.default.setup(ctx);
  await waitForPosts(posts, 1);
  assert.equal(posts[0].body.type, "permission.asked");
  open = false;
  stream.push({ type: "permission.replied", data: { sessionID: SID } });
  await waitForPosts(posts, 2);
  assert.deepEqual(posts.map((p) => p.body.type), ["permission.asked", "permission.replied"]);
  assert.equal(posts[1].body.rid, sha(permissionID));
  await new Promise((r) => setTimeout(r, 200));
  assert.equal(listCalls, 1, "an answer is not a reason to scan: only the start and a recovery are");
  await cleanup?.();
});

test("OpenCode 2 a reload adopts the open waits of the instance before and closes what was answered during it", async () => {
  const { posts, options } = recorder();
  const permissionID = "per_busyholm_restart_memory";
  let open = true;
  const directory = "/invented/handoff-project";
  const ctx = () => emptyScanCtx(options, {
    location: { directory },
    session: {
      async list() {
        return { data: [{ id: SID }], cursor: {} };
      },
      form: { async list() { return []; } },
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
  await first?.();

  // The request is answered while no plugin instance is alive. The next instance adopts the
  // memory of the first, its start scan finds the request gone and posts the close once.
  open = false;
  const second = await mod.default.setup(ctx());
  await waitForPosts(posts, 2);
  assert.equal(posts[1].body.type, "permission.replied");
  assert.equal(posts[1].body.rid, sha(permissionID));
  assert.equal(posts[1].body.sid, sha(SID));
  await new Promise((r) => setTimeout(r, 200));
  assert.equal(posts.filter((p) => p.body.type === "permission.replied").length, 1, "the close is posted once");
  await second?.();
});

test("OpenCode 2 tells Busyholm that its sessions are over when it ends, also after a reload, and not on a reload", async () => {
  const { posts, options } = recorder();
  const stream = eventStream();
  const host = () => {}; // OpenCode listens for its own end; without that the plugin does not either
  process.on("SIGTERM", host);
  try {
    const ctx = () => emptyScanCtx(options, { location: { directory: "/invented/end" }, event: { subscribe: () => stream.iterable } });
    const first = await mod.default.setup(ctx());
    await tick();
    stream.push({ type: "permission.asked", data: { sessionID: SID, id: "per_end_one", action: "proof", resources: ["proof"] } });
    stream.push({ type: "permission.asked", data: { sessionID: SID, id: "per_end_two", action: "proof", resources: ["proof"] } });
    stream.push({ type: "session.execution.started", data: { sessionID: "ses_invented_working" } });
    await waitForPosts(posts, 3);
    await first();
    assert.equal(posts.length, 3, "a reload ends no session");
    const second = await mod.default.setup(ctx());
    await tick();
    process.emit("SIGTERM", "SIGTERM");
    await second();
    assert.deepEqual(
      [...posts.slice(3).map((p) => [p.body.type, p.body.sid])].sort(),
      [["session.deleted", sha(SID)], ["session.deleted", sha("ses_invented_working")]].sort(),
    );
    assert.deepEqual(process.listeners("SIGTERM"), [host], "no listener is left behind");
  } finally {
    process.off("SIGTERM", host);
  }
});

test("OpenCode 2 a window's own server ends without a signal when the window is gone, and its sessions are over too", async () => {
  const { posts, options } = recorder();
  const stream = eventStream();
  const stdin = Object.getOwnPropertyDescriptor(process, "stdin");
  const pipe = { readableEnded: false, destroyed: false };
  Object.defineProperty(process, "stdin", { value: pipe, configurable: true, enumerable: true });
  try {
    const ctx = () => emptyScanCtx(options, { location: { directory: "/invented/window" }, event: { subscribe: () => stream.iterable } });
    const first = await mod.default.setup(ctx());
    await tick();
    stream.push({ type: "permission.asked", data: { sessionID: SID, id: "per_window_one", action: "proof", resources: ["proof"] } });
    stream.push({ type: "permission.asked", data: { sessionID: SID, id: "per_window_two", action: "proof", resources: ["proof"] } });
    await waitForPosts(posts, 2);
    process.argv.push("--stdio");
    await first();
    assert.equal(posts.length, 2, "a reload while the window is there ends no session");
    const second = await mod.default.setup(ctx());
    await tick();
    pipe.readableEnded = true;
    process.argv.pop();
    await second();
    assert.equal(posts.length, 2, "the input of any other server says nothing about its end");
    process.argv.push("--stdio");
    const third = await mod.default.setup(ctx());
    await tick();
    await third();
    assert.deepEqual(posts.slice(2).map((p) => [p.body.type, p.body.sid]), [["session.deleted", sha(SID)]]);
  } finally {
    if (process.argv.at(-1) === "--stdio") process.argv.pop();
    Object.defineProperty(process, "stdin", stdin);
  }
});

test("OpenCode 1 waiting for a usage limit is limited, a short retry is work", async () => {
  const { posts, options } = recorder();
  options.aliveMs = 40;
  const hooks = await start(options);
  const status = (value) => hooks.event({ event: { type: "session.status", properties: { sessionID: SID, status: value } } });
  const retry = (message, reason) => status({ type: "retry", attempt: 1, message, next: 1, ...(reason ? { action: { reason } } : {}) });
  const count = (type) => posts.filter((p) => p.body.type === type).length;
  const pause = (ms) => new Promise((r) => setTimeout(r, ms));
  await tick();
  await status({ type: "busy" });
  await retry("Provider is overloaded");
  await retry("Rate limit reached, slow down");
  await retry("terminated");
  await retry("Rate limit reached, try again in 1.2s");
  await pause(20);
  assert.equal(count("session.limited"), 0, "a short retry or an ordinary rate limit of seconds is no usage limit");
  for (const [message, reason] of [["The usage limit has been reached"], ["You have reached your specified API usage limits"], ["usage_limit_reached"], ["Free usage exceeded, subscribe to Go", "free_tier_limit"], ["Limit BHCANARY_x", "account_rate_limit"]]) {
    await status({ type: "busy" });
    const before = count("session.limited");
    await retry(message, reason);
    await pause(20);
    assert.ok(count("session.limited") > before, message);
  }
  const limited = count("session.limited"), alive = count("tokens");
  await pause(150);
  assert.equal(count("tokens"), alive, "the wait is no work");
  assert.ok(count("session.limited") > limited, "a Busyholm that came back hears of the wait");
  await status({ type: "busy" });
  await pause(150);
  assert.ok(count("tokens") > alive, "the next attempt is work again");
  await hooks.event({ event: { type: "session.idle", properties: { sessionID: SID } } });
  await pause(20);
  const ended = count("session.limited");
  await pause(150);
  assert.equal(count("session.limited"), ended, "nothing after the end");
  assert.ok(!posts.some((p) => /usage|CANARY|slow/i.test(p.raw)), "the message goes nowhere");
});

test("an OpenCode 1 usage-limit wait is named again after its permission is answered", async () => {
  const { posts, options } = recorder();
  options.aliveMs = 40;
  const hooks = await start(options);
  const count = (type) => posts.filter((p) => p.body.type === type).length;
  const pause = (ms) => new Promise((r) => setTimeout(r, ms));
  await tick();
  const status = (value) => hooks.event({ event: { type: "session.status", properties: { sessionID: SID, status: value } } });
  await status({ type: "busy" });
  await status({ type: "retry", attempt: 1, message: "The usage limit has been reached", next: 1 });
  await pause(90);
  assert.ok(count("session.limited") >= 2, "the live wait is repeated before the question");
  await hooks.event({ event: { type: "permission.asked", properties: { sessionID: SID, id: "per_limit_wait", action: "proof", resources: ["proof"] } } });
  await pause(20);
  const whileOpen = count("session.limited");
  await pause(100);
  assert.equal(count("session.limited"), whileOpen, "an open permission is no work and needs no repeat");
  await hooks.event({ event: { type: "permission.replied", properties: { sessionID: SID, requestID: "per_limit_wait", reply: "once" } } });
  await pause(20);
  const answered = count("session.limited");
  await pause(120);
  assert.ok(count("session.limited") > answered, "the same limit wait is repeated again after the answer");
  await hooks.event({ event: { type: "session.idle", properties: { sessionID: SID } } });
});

test("a repeated limit does not slow the quiet signs of nine working turns", async () => {
  const { options } = recorder();
  options.aliveMs = 400;
  options.aliveRoundGapMs = 1;
  const now = () => Number(process.hrtime.bigint() / 1000000n);
  const signs = new Map();
  const transport = options.transport;
  options.transport = (url, init) => {
    const body = JSON.parse(init.body);
    if (body.type === "session.busy" || (body.type === "tokens" && body.tok === 0)) {
      const rows = signs.get(body.sid) ?? [];
      rows.push(now());
      signs.set(body.sid, rows);
    }
    return transport(url, init);
  };
  const hooks = await start(options);
  const pause = (ms) => new Promise((r) => setTimeout(r, ms));
  const say = (sessionID, status) => hooks.event({ event: { type: "session.status", properties: { sessionID, status } } });
  await tick();
  const limitedSession = "ses_limit_timer";
  await say(limitedSession, { type: "busy" });
  await say(limitedSession, { type: "retry", attempt: 1, message: "The usage limit has been reached", next: 1 });
  await pause(210);
  const workers = Array.from({ length: 9 }, (_, i) => `ses_limit_timer_work_${i}`);
  for (const sessionID of workers) await say(sessionID, { type: "busy" });
  await pause(1600);
  for (const sessionID of workers) {
    const rows = signs.get(sha(sessionID)) ?? [];
    assert.ok(rows.length >= 2, `${sessionID} was never named again`);
    assert.ok(rows[1] - rows[0] <= 900, `${sessionID} waited ${rows[1] - rows[0]} ms for its first quiet sign`);
  }
  await say(limitedSession, { type: "idle" });
  for (const sessionID of workers) await say(sessionID, { type: "idle" });
});

for (const version of [1, 2]) {
  test(`OpenCode ${version} names a turn that runs quietly again, not while it asks, and not after its end`, async () => {
    const { posts, options } = recorder();
    options.aliveMs = 40;
    const stream = eventStream();
    const hooks = version === 1 ? await start(options) : null;
    const cleanup = version === 2 ? await mod.default.setup(emptyScanCtx(options, { event: { subscribe: () => stream.iterable } })) : null;
    const say = async (type, properties) => {
      if (version === 1) await hooks.event({ event: { type, properties } });
      else stream.push({ type, data: properties });
    };
    const alive = () => posts.filter((p) => p.body.type === "tokens" && p.body.tok === 0);
    const pause = (ms) => new Promise((r) => setTimeout(r, ms));
    await tick();
    if (version === 1) await say("session.status", { sessionID: SID, status: { type: "busy" } });
    else await say("session.execution.started", { sessionID: SID });
    await pause(200);
    assert.ok(alive().length >= 2, "a quiet turn is named again");
    assert.equal(alive()[0].body.sid, sha(SID));
    await say("permission.asked", { sessionID: SID, id: "per_quiet", action: "proof", resources: ["proof"] });
    await pause(20);
    const asked = alive().length;
    await pause(150);
    assert.equal(alive().length, asked, "a question is no work");
    await say("permission.replied", { sessionID: SID, requestID: "per_quiet", reply: "once" });
    await pause(150);
    assert.ok(alive().length > asked, "it goes on after the answer");
    if (version === 1) await say("session.idle", { sessionID: SID });
    else await say("session.execution.succeeded", { sessionID: SID });
    await pause(20);
    const ended = alive().length;
    await pause(150);
    assert.equal(alive().length, ended, "nothing after the end");
    if (version === 2) {
      await say("session.execution.started", { sessionID: SID });
      await pause(20);
      await cleanup();
      const unloaded = posts.length;
      await pause(150);
      assert.equal(posts.length, unloaded, "nothing after the plugin was unloaded");
    }
  });
}

test("OpenCode 2 an end during a scan in flight: nothing is asked or posted after the end", async () => {
  const { posts, options } = recorder();
  options.scanTiming = { roundMs: 60000, retryMinMs: 5, retryMaxMs: 40, orphanMs: 600000 };
  const stream = eventStream();
  const host = () => {};
  process.on("SIGTERM", host);
  let releaseScan;
  const scanGate = new Promise((resolve) => { releaseScan = resolve; });
  try {
    const ctx = emptyScanCtx(options, {
      location: { directory: "/invented/endscan" },
      event: { subscribe: () => stream.iterable },
      session: {
        async list() { return { data: [{ id: SID }], cursor: {} }; },
        form: { async list() { return []; } },
      },
      permission: {
        async list() {
          await scanGate;
          return [{ id: "per_endscan", sessionID: SID, action: "proof", resources: ["proof"] }];
        },
      },
    });
    const cleanup = await mod.default.setup(ctx);
    stream.push({ type: "session.execution.started", data: { sessionID: SID } });
    await waitForPosts(posts, 1);
    // OpenCode ends while the scan round is still open.
    process.emit("SIGTERM", "SIGTERM");
    await cleanup();
    const atEnd = posts.length;
    assert.ok(posts.some((post) => post.body.type === "session.deleted"), "the end is said");
    // The round settles late: nothing may be posted after the end, no ask, no close, nothing.
    releaseScan();
    await new Promise((r) => setTimeout(r, 250));
    assert.equal(posts.length, atEnd, "not one post after the end");
    assert.equal(posts.filter((post) => post.body.rid === sha("per_endscan")).length, 0, "the late round never asks");
  } finally {
    process.off("SIGTERM", host);
  }
});

test("OpenCode 2 a scan that comes back after a reload does not bring a closed request back", async () => {
  const { posts, options } = recorder();
  options.scanTiming = { roundMs: 60000, retryMinMs: 5, retryMaxMs: 40, orphanMs: 600000 };
  const stream = eventStream();
  let releaseScan;
  const scanGate = new Promise((resolve) => { releaseScan = resolve; });
  const directory = "/invented/reloadscan";
  const liveScan = {
    session: {
      async list() { return { data: [{ id: SID }], cursor: {} }; },
      form: { async list() { return []; } },
    },
    permission: {
      async list() {
        await scanGate;
        return [{ id: "per_reloadscan", sessionID: SID, action: "proof", resources: ["proof"] }];
      },
    },
  };
  const first = await mod.default.setup(emptyScanCtx(options, {
    location: { directory },
    event: { subscribe: () => stream.iterable },
    ...liveScan,
  }));
  // The request is asked and answered while the first scan round is still open; the close is out.
  stream.push({ type: "permission.asked", data: { sessionID: SID, id: "per_reloadscan", action: "proof", resources: ["proof"] } });
  await waitForPosts(posts, 1);
  stream.push({ type: "permission.replied", data: { sessionID: SID, id: "per_reloadscan" } });
  await waitForPosts(posts, 2);
  const asksBefore = posts.filter((post) => post.body.rid === sha("per_reloadscan") && post.body.type === "permission.asked").length;
  // The reload happens while the first round is still open. No signal: a reload, memory handed over.
  await first();
  // The second instance's scan still lists the answered request: closed memory must win over the list.
  const second = await mod.default.setup(emptyScanCtx(options, {
    location: { directory },
    permission: { async list() { return [{ id: "per_reloadscan", sessionID: SID, action: "proof", resources: ["proof"] }]; } },
    session: {
      async list() { return { data: [{ id: SID }], cursor: {} }; },
      form: { async list() { return []; } },
    },
  }));
  await new Promise((r) => setTimeout(r, 250));
  // The orphaned round of the dead instance settles late, listing the request as open.
  releaseScan();
  await new Promise((r) => setTimeout(r, 250));
  const asksAfter = posts.filter((post) => post.body.rid === sha("per_reloadscan") && post.body.type === "permission.asked").length;
  assert.equal(asksAfter, asksBefore, "neither the late round nor the new scan asks a closed request again");
  assert.equal(posts.filter((post) => post.body.type === "permission.replied" && post.body.rid === sha("per_reloadscan")).length, 1, "the close is posted once");
  await second?.();
});

test("OpenCode 2 a reload without a handoff starts empty, as a server restart does", async () => {
  const { posts, options } = recorder();
  const ctx = emptyScanCtx(options);
  const cleanup = await mod.default.setup(ctx);
  await new Promise((r) => setTimeout(r, 150));
  assert.equal(posts.length, 0, "nothing is open, nothing is posted");
  await cleanup?.();
});

test("OpenCode 2 session.deleted closes the waits of that session for good", async () => {
  const { posts, options } = recorder();
  const stream = eventStream();
  const ctx = emptyScanCtx(options, {
    event: { subscribe: () => stream.iterable },
  });
  const cleanup = await mod.default.setup(ctx);
  await tick();
  stream.push({ type: "permission.asked", data: { sessionID: SID, id: "per_deleted_session", action: "proof", resources: ["proof"] } });
  stream.push({ type: "form.created", data: { form: { id: "frm_deleted_session", sessionID: SID, fields: [] } } });
  await waitForPosts(posts, 2);
  stream.push({ type: "session.deleted", data: { sessionID: SID } });
  await waitForPosts(posts, 3);
  const types = posts.map((p) => p.body.type);
  assert.deepEqual(types, ["permission.asked", "question.asked", "session.deleted"]);
  stream.push({ type: "permission.replied", data: { sessionID: SID, requestID: "per_deleted_session", reply: "once" } });
  stream.push({ type: "form.replied", data: { sessionID: SID, id: "frm_deleted_session" } });
  await new Promise((r) => setTimeout(r, 60));
  assert.equal(posts.length, 3, "nothing about a deleted session goes out after its deletion");
  await cleanup?.();
  // A deleted session can never come back: after unload nothing may be posted any more.
  assert.equal(posts.length, 3);
});


test("OpenCode 2 quiet-turn updates cannot take the place of an answer", async () => {
  const { posts, options } = recorder();
  options.aliveMs = 40;
  const record = options.transport;
  const held = [];
  options.transport = (url, init) => {
    record(url, init);
    const body = JSON.parse(init.body);
    if (body.type === "tokens") return new Promise((resolve) => held.push(resolve));
    return Promise.resolve({ ok: true, status: 204 });
  };
  const stream = eventStream();
  const cleanup = await mod.default.setup(emptyScanCtx(options, { event: { subscribe: () => stream.iterable } }));
  for (let i = 0; i < 16; i++) stream.push({ type: "session.execution.started", data: { sessionID: `ses_quiet_slot_${i}` } });
  await waitForBody(posts, "four quiet-turn updates", (body) => posts.filter((p) => p.body.type === "tokens" && p.body.tok === 0).length >= 4);
  stream.push({ type: "permission.asked", data: { sessionID: "ses_quiet_answer", id: "per_quiet_slot" } });
  await waitForBody(posts, "the permission request", (body) => body.type === "permission.asked" && body.rid === sha("per_quiet_slot"));
  stream.push({ type: "permission.replied", data: { sessionID: "ses_quiet_answer", requestID: "per_quiet_slot", reply: "once" } });
  await waitForBody(posts, "the permission answer", (body) => body.type === "permission.replied" && body.rid === sha("per_quiet_slot"));
  for (const release of held.splice(0)) release({ ok: true, status: 204 });
  await cleanup?.();
});

test("OpenCode 2 quiet turns go round: all 64 are named again", async () => {
  const { posts, options } = recorder();
  options.aliveMs = 40;
  const stream = eventStream();
  const cleanup = await mod.default.setup(emptyScanCtx(options, { event: { subscribe: () => stream.iterable } }));
  const sessions = Array.from({ length: 64 }, (_, i) => `ses_quiet_round_${i}`);
  for (const sessionID of sessions) stream.push({ type: "session.execution.started", data: { sessionID } });
  await new Promise((r) => setTimeout(r, 500));
  const missing = sessions.filter((sessionID) => !posts.some((p) => p.body.type === "tokens" && p.body.tok === 0 && p.body.sid === sha(sessionID)));
  assert.deepEqual(missing, [], "every quiet turn was named again");
  await cleanup?.();
});

test("OpenCode 2 a newer request waits behind a close of its session", async () => {
  const { posts, options } = recorder();
  const record = options.transport;
  let releaseClose;
  options.transport = (url, init) => {
    record(url, init);
    const body = JSON.parse(init.body);
    if (body.type === "permission.replied" && body.rid === sha("per_order_old")) {
      return new Promise((resolve) => { releaseClose = () => resolve({ ok: true, status: 204 }); });
    }
    return Promise.resolve({ ok: true, status: 204 });
  };
  const stream = eventStream();
  const cleanup = await mod.default.setup(emptyScanCtx(options, { event: { subscribe: () => stream.iterable } }));
  stream.push({ type: "permission.asked", data: { sessionID: SID, id: "per_order_old" } });
  await waitForPosts(posts, 1);
  stream.push({ type: "permission.replied", data: { sessionID: SID, requestID: "per_order_old", reply: "once" } });
  await waitForPosts(posts, 2);
  stream.push({ type: "permission.asked", data: { sessionID: SID, id: "per_order_new" } });
  await new Promise((r) => setTimeout(r, 50));
  assert.equal(posts.some((p) => p.body.type === "permission.asked" && p.body.rid === sha("per_order_new")), false, "the newer request must not pass the close");
  releaseClose();
  await waitForPosts(posts, 3);
  assert.equal(posts[2].body.type, "permission.asked");
  assert.equal(posts[2].body.rid, sha("per_order_new"));
  await cleanup?.();
});

test("OpenCode 2 a close that failed twice is delivered after a healthy reload", async () => {
  const { posts, options } = recorder();
  const record = options.transport;
  let failCloses = true;
  const acceptedCloses = [];
  options.transport = (url, init) => {
    record(url, init);
    const body = JSON.parse(init.body);
    if (failCloses && body.type === "question.replied") return Promise.resolve({ ok: false, status: 503 });
    if (body.type === "question.replied") acceptedCloses.push(body);
    return Promise.resolve({ ok: true, status: 204 });
  };
  const directory = "/invented/reload-close-project";
  const openForms = new Set();
  const ctx = (event) => emptyScanCtx(options, {
    location: { directory },
    event: { subscribe: () => event.iterable },
    session: {
      async list() { return { data: [{ id: SID }], cursor: {} }; },
      form: { async list() { return [...openForms].map((id) => ({ id, sessionID: SID })); } },
    },
  });
  const stream = eventStream();
  const first = await mod.default.setup(ctx(stream));
  openForms.add("frm_reload_close");
  stream.push({ type: "form.created", data: { form: { id: "frm_reload_close", sessionID: SID } } });
  await waitForPosts(posts, 1);
  openForms.delete("frm_reload_close");
  stream.push({ type: "form.replied", data: { sessionID: SID, id: "frm_reload_close" } });
  await new Promise((r) => setTimeout(r, 450));
  await first?.();
  const secondStream = eventStream();
  const second = await mod.default.setup(ctx(secondStream));
  await tick();
  failCloses = false;
  const deadline = Date.now() + 3000;
  while (!acceptedCloses.some((body) => body.rid === sha("frm_reload_close")) && Date.now() < deadline) {
    await new Promise((r) => setTimeout(r, 10));
  }
  assert.ok(acceptedCloses.some((body) => body.rid === sha("frm_reload_close")), "the close was accepted after the healthy reload");
  await second?.();
});

test("OpenCode 2 a deletion that failed twice is delivered after a healthy reload", async () => {
  const { posts, options } = recorder();
  const record = options.transport;
  let failDeletions = true;
  const acceptedDeletions = [];
  options.transport = (url, init) => {
    record(url, init);
    const body = JSON.parse(init.body);
    if (failDeletions && body.type === "session.deleted") return Promise.resolve({ ok: false, status: 503 });
    if (body.type === "session.deleted") acceptedDeletions.push(body);
    return Promise.resolve({ ok: true, status: 204 });
  };
  const directory = "/invented/reload-delete-project";
  const ctx = (event) => emptyScanCtx(options, {
    location: { directory },
    event: { subscribe: () => event.iterable },
  });
  const stream = eventStream();
  const first = await mod.default.setup(ctx(stream));
  stream.push({ type: "session.created", data: { info: { id: SID } } });
  await waitForPosts(posts, 1);
  stream.push({ type: "session.deleted", data: { sessionID: SID } });
  await new Promise((r) => setTimeout(r, 450));
  await first?.();
  const secondStream = eventStream();
  const second = await mod.default.setup(ctx(secondStream));
  await tick();
  failDeletions = false;
  const deadline = Date.now() + 3000;
  while (!acceptedDeletions.some((body) => body.sid === sha(SID)) && Date.now() < deadline) {
    await new Promise((r) => setTimeout(r, 10));
  }
  assert.ok(acceptedDeletions.some((body) => body.sid === sha(SID)), "the deletion was accepted after the healthy reload");
  await second?.();
});

test("OpenCode 2 one failed scan kind is retried and the complete kind is not repeated", async () => {
  const { posts, options } = recorder();
  options.scanTiming = { roundMs: 50, retryMinMs: 5, retryMaxMs: 20, orphanMs: 100 };
  let formCalls = 0;
  let permissionCalls = 0;
  const ctx = emptyScanCtx(options, {
    session: {
      async list() { return { data: [{ id: SID }], cursor: {} }; },
      form: {
        async list() {
          formCalls += 1;
          if (formCalls === 1) throw new Error("invented transient form list failure");
          return [{ id: "frm_partial_scan" }];
        },
      },
    },
    permission: { async list() { permissionCalls += 1; return [{ id: "per_partial_scan", sessionID: SID }]; } },
  });
  const cleanup = await mod.default.setup(ctx);
  await waitForPosts(posts, 2);
  await new Promise((r) => setTimeout(r, 60));
  assert.equal(formCalls, 2, "only the failed form list was scanned again");
  assert.equal(permissionCalls, 1, "the complete permission list was not scanned again");
  assert.equal(posts.filter((p) => p.body.type === "permission.asked" && p.body.rid === sha("per_partial_scan")).length, 1, "the complete permission list was told once");
  assert.equal(posts.filter((p) => p.body.type === "question.asked" && p.body.rid === sha("frm_partial_scan")).length, 1, "the recovered form was told once");
  await cleanup?.();
});

test("OpenCode 2 nothing scans on a timer: after the start scan the OpenCode API is left alone", async () => {
  const { posts, options } = recorder();
  const OTHER_A = "ses_invented_other_a";
  const OTHER_B = "ses_invented_other_b";
  let sessionListCalls = 0;
  let permissionCalls = 0;
  let formCalls = 0;
  const stream = eventStream();
  const ctx = emptyScanCtx(options, {
    event: { subscribe: () => stream.iterable },
    session: {
      async list() {
        sessionListCalls += 1;
        return { data: [{ id: SID }, { id: OTHER_A }, { id: OTHER_B }], cursor: {} };
      },
      form: {
        async list() {
          formCalls += 1;
          return [];
        },
      },
    },
    permission: {
      async list() {
        permissionCalls += 1;
        return [{ id: "per_scan_target_proof", sessionID: SID, action: "proof", resources: ["proof"] }];
      },
    },
  });
  const cleanup = await mod.default.setup(ctx);
  await waitForPosts(posts, 1);
  assert.equal(posts[0].body.type, "permission.asked");
  const counts = [sessionListCalls, permissionCalls, formCalls];
  // A wait is open and stays open. In the old design a scan ran every 5 or 30 seconds; now
  // events carry everything and the OpenCode API must see no further call at all.
  await new Promise((r) => setTimeout(r, 5600));
  assert.deepEqual([sessionListCalls, permissionCalls, formCalls], counts, "no periodic scan, targeted or not");
  stream.push({ type: "permission.asked", data: { sessionID: OTHER_A, id: "per_no_scan_for_new_asks", action: "proof", resources: ["proof"] } });
  await waitForPosts(posts, 2);
  assert.equal(posts[1].body.rid, sha("per_no_scan_for_new_asks"), "the event itself carries the ask");
  await new Promise((r) => setTimeout(r, 200));
  assert.deepEqual([sessionListCalls, permissionCalls, formCalls], counts, "not even a new ask triggers a scan");
  await cleanup?.();
});

test("OpenCode 2 a scan never closes a request asked while that scan was listing", async () => {
  const { posts, options } = recorder();
  const stream = eventStream();
  const firstID = "per_scan_first";
  const midscanID = "per_scan_midscan";
  let listCalls = 0;
  let hangingListCall = 0;
  let releaseHangingList;
  const stream2 = stream;
  const ctx = emptyScanCtx(options, {
    event: { subscribe: () => stream.iterable },
    session: {
      async list() { return { data: [{ id: SID }], cursor: {} }; },
      form: { async list() { return []; } },
    },
    permission: {
      async list() {
        listCalls += 1;
        if (listCalls === 1) {
          hangingListCall = listCalls;
          await new Promise((resolve) => { releaseHangingList = resolve; });
          // The server state when the list call answers knows both requests.
          return [
            { id: firstID, sessionID: SID, action: "proof", resources: ["proof"] },
            { id: midscanID, sessionID: SID, action: "proof", resources: ["proof"] },
          ];
        }
        return [
          { id: firstID, sessionID: SID, action: "proof", resources: ["proof"] },
          { id: midscanID, sessionID: SID, action: "proof", resources: ["proof"] },
        ];
      },
    },
  });
  const cleanup = await mod.default.setup(ctx);
  const deadline = Date.now() + 4000;
  while (hangingListCall === 0 && Date.now() < deadline) await new Promise((r) => setTimeout(r, 5));
  assert.notEqual(hangingListCall, 0, "the start scan reached the permission list");
  // The ask lands while the scan is still listing: the round must be thrown away whole.
  stream.push({ type: "permission.asked", data: { sessionID: SID, id: midscanID, action: "proof", resources: ["proof"] } });
  await new Promise((r) => setTimeout(r, 30));
  releaseHangingList();
  await waitForPosts(posts, 2);
  assert.equal(posts.some((p) => p.body.type === "permission.replied"), false, "nothing was closed by a raced round");
  const asks = posts.filter((p) => p.body.type === "permission.asked").map((p) => p.body.rid);
  assert.ok(asks.includes(sha(firstID)) && asks.includes(sha(midscanID)), "the event and the retried scan cover both open requests");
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
  assert.ok(recovered.length >= 1, "the close is delivered once the receiver is back");
  assert.ok(recovered[0].at - started >= 800, "the accepted close is the recovery post, not the first direct attempt");
  await cleanup?.();
});

test("OpenCode 2 a hanging scan round times out instead of stopping later scans", async () => {
  const { options } = recorder();
  const stream = eventStream();
  let listCalls = 0;
  let hang = true;
  let releaseHang = null;
  const ctx = emptyScanCtx(options, {
    event: { subscribe: () => stream.iterable },
    session: {
      async list() { return { data: [{ id: SID }], cursor: {} }; },
      form: { async list() { return []; } },
    },
    permission: {
      async list() {
        listCalls += 1;
        if (hang) return new Promise((resolve) => { releaseHang = resolve; });
        return [];
      },
    },
  });
  const cleanup = await mod.default.setup(ctx);
  const firstDeadline = Date.now() + 1500;
  while (listCalls < 1 && Date.now() < firstDeadline) await new Promise((r) => setTimeout(r, 5));
  assert.equal(listCalls, 1);
  // The round hangs for the full 10 s limit. While it is still unsettled no second round may
  // start; after the limit the scan is due again. When the promise settles at last (a real hang
  // ends when the server or the network drops the call), the light timer retries the scan.
  await new Promise((r) => setTimeout(r, 10300));
  assert.equal(listCalls, 1, "the hanging round is still the only one: calls never pile up");
  hang = false;
  releaseHang?.([]);
  const secondDeadline = Date.now() + 8000;
  while (listCalls < 2 && Date.now() < secondDeadline) await new Promise((r) => setTimeout(r, 10));
  assert.ok(listCalls >= 2, "a later scan ran after the timed-out round");
  await cleanup?.();
});

test("OpenCode memory-only privacy boundary is documented", () => {
  const pluginText = readFileSync(join(repo, "collector-wp06/plugin/busyholm.js"), "utf8");
  const collectorText = readFileSync(join(repo, "collector-wp06/README.md"), "utf8");
  const rootText = readFileSync(join(repo, "README.md"), "utf8");
  for (const text of [pluginText, collectorText, rootText]) {
    assert.match(text, /[Nn]othing is (written|stored)/, "each text says plainly that nothing is written anywhere");
  }
  assert.doesNotMatch(pluginText, /plugin storage/, "no OpenCode plugin storage is used or named");
  assert.doesNotMatch(pluginText, /hooks return at once/);
});

test("every posted body has only allowlisted keys with closed, well-typed values", async () => {
  const { posts, options } = recorder();
  let hooks = await start(options);
  for (const dir of ["agent-inputs/opencode/plugin", "wp06/opencode/plugin-v2"]) {
    for (const [name, ev] of allFixtures(dir)) {
      if (ev.input && ev.type?.startsWith("tool.execute")) {
        await hooks[ev.type]?.(ev.input, ev.output);
      } else {
        await hooks.event?.({ event: ev });
      }
      // The fixture folder holds independent examples that reuse the same sample session id.
      // A deletion really ends that id, so the next independent example starts a fresh plugin.
      if (ev.type === "session.deleted") hooks = await start(options);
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
    assert.equal(p.body.pid, process.pid, "every body names the OpenCode process that speaks");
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
  let hooks = await start(options);
  for (const dir of ["agent-inputs/opencode/plugin", "wp06/opencode/plugin-v2"]) {
    for (const [, ev] of allFixtures(dir)) {
      if (ev.input && ev.type?.startsWith("tool.execute")) await hooks[ev.type]?.(ev.input, ev.output);
      else await hooks.event?.({ event: ev });
      if (ev.type === "session.deleted") hooks = await start(options);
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
  assert.deepEqual([...posts.map((p) => p.body.type)].sort(), [
    "session.busy", "session.created", "session.created", "session.deleted", "session.deleted", "session.idle",
  ].sort());
  const parentRows = posts.filter((p) => p.body.sid === sha(SID)).map((p) => p.body.type);
  const childRows = posts.filter((p) => p.body.sid === sha("bca1a700-0000-4000-8000-000000000080")).map((p) => p.body.type);
  assert.deepEqual(parentRows, ["session.created", "session.busy", "session.idle", "session.deleted"], "the parent lane kept its order");
  assert.deepEqual(childRows, ["session.created", "session.deleted"], "the child lane kept its order");
  assert.equal(posts.find((p) => p.body.sid === sha(SID)).body.psid, undefined);
  assert.equal(posts.find((p) => p.body.sid === sha("bca1a700-0000-4000-8000-000000000080")).body.psid, sha(SID));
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
  await waitForPosts(posts, 2);
  const v1reply = fixture("agent-inputs/opencode/plugin/permission-replied.json");
  v1reply.properties.permissionID = "bca1a700-0000-4000-8000-000000000086";
  await hooks.event({ event: v1reply }); // v1 reply
  await hooks.event({ event: v1reply }); // duplicate reply delivery
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/permission-replied-v2.json") });   // v2 reply
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/question-asked.json") });
  await waitForPosts(posts, 5);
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
  await waitForPosts(posts, 1);
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/form-replied.json") });
  await hooks.event({ event: fixture("wp06/opencode/plugin-v2/form-cancelled.json") });
  await waitForPosts(posts, 2);
  assert.deepEqual(posts.map((p) => p.body.type), ["question.asked", "question.replied"]);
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

test("OpenCode 2 terminal message tokens count once across project plugin copies", async (t) => {
  const { posts, options } = recorder();
  const streamA = eventStream();
  const streamB = eventStream();
  const cleanupA = await mod.default.setup(emptyScanCtx(options, { event: { subscribe: () => streamA.iterable } }));
  const cleanupB = await mod.default.setup(emptyScanCtx(options, { event: { subscribe: () => streamB.iterable } }));
  t.after(async () => { await cleanupA?.(); await cleanupB?.(); });
  const step = (mid) => ({
    type: "session.step.ended",
    data: {
      sessionID: SID,
      assistantMessageID: mid,
      tokens: { input: 10, output: 3, reasoning: 0, cache: { read: 0, write: 0 } },
    },
  });
  const broadcast = (event) => {
    streamA.push(event);
    streamB.push(event);
  };
  broadcast(step("proof-message-one"));
  await waitForPosts(posts, 1);
  await tick();
  assert.deepEqual(posts.filter((p) => p.body.type === "tokens").map((p) => p.body.tok), [13]);
  // Equal usage is not evidence of a duplicate: the second real message has its own identity.
  broadcast(step("proof-message-two"));
  await waitForPosts(posts, 2);
  await tick();
  assert.deepEqual(posts.filter((p) => p.body.type === "tokens").map((p) => p.body.tok), [13, 13]);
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
  assert.deepEqual([...posts.map((p) => p.body.type)].sort(), ["session.created", "session.busy", "session.idle", "session.idle", "session.idle", "tool.after"].sort());
  const childLifecycle = posts.filter((p) => p.body.sid === sha(CHILD) && p.body.type !== "tool.after").map((p) => p.body.type);
  assert.deepEqual(childLifecycle, ["session.created", "session.busy", "session.idle"], "the child lane kept its order");
  for (const p of posts.filter((p) => p.body.sid === sha(CHILD))) assert.equal(p.body.psid, sha(PSID));
  assert.equal(posts.find((p) => p.body.sid === sha(LATE)).body.psid, sha(SID));
  assert.equal(posts.find((p) => p.body.sid === sha(SID)).body.psid, undefined);
});

test("OpenCode 2 a malformed list answer is failed evidence, never proof that nothing is open", async () => {
  // Instance one: an ask event opens a wait, then the plugin unloads and hands the memory over.
  const first = recorder();
  const stream = eventStream();
  const directory = "/invented/malformed-project";
  const ctxOne = emptyScanCtx(first.options, {
    location: { directory },
    event: { subscribe: () => stream.iterable },
    session: {
      async list() { return { data: [], cursor: {} }; },
      form: { async list() { return []; } },
    },
    permission: { async list() { return []; } },
  });
  const cleanupOne = await mod.default.setup(ctxOne);
  stream.push({ type: "permission.asked", data: { sessionID: SID, id: "per_malformed_proof", action: "proof", resources: ["proof"] } });
  await waitForPosts(first.posts, 1);
  assert.equal(first.posts[0].body.type, "permission.asked");
  await cleanupOne?.();

  // Instance two: the list answers are garbage a server error page could produce. The wait is
  // still open in memory, so a scan that read them as empty complete lists would post a close.
  const second = recorder();
  second.options.scanTiming = { roundMs: 15, retryMinMs: 5, retryMaxMs: 40, orphanMs: 300 };
  let permissionCalls = 0;
  const ctxTwo = emptyScanCtx(second.options, {
    location: { directory },
    session: {
      async list() { return { data: [{ id: SID }], cursor: {} }; },
      form: { async list() { return null; } },
    },
    permission: {
      async list() { permissionCalls += 1; return "<html>401</html>"; },
    },
  });
  const cleanupTwo = await mod.default.setup(ctxTwo);
  await new Promise((r) => setTimeout(r, 350));
  const closes = second.posts.filter((post) => post.body.type === "permission.replied");
  assert.deepEqual(closes, [], "malformed list answers must never read as 'no open requests'");
  assert.ok(permissionCalls >= 2, `a malformed answer counts as a failed scan and is retried, saw ${permissionCalls}`);
  await cleanupTwo?.();

  // The session list itself being garbage fails the round whole and closes nothing either.
  const third = recorder();
  third.options.scanTiming = { roundMs: 15, retryMinMs: 5, retryMaxMs: 40, orphanMs: 300 };
  let sessionCalls = 0;
  const ctxThree = emptyScanCtx(third.options, {
    location: { directory },
    session: {
      async list() { sessionCalls += 1; return { data: null }; },
      form: { async list() { return []; } },
    },
    permission: { async list() { return []; } },
  });
  const cleanupThree = await mod.default.setup(ctxThree);
  await new Promise((r) => setTimeout(r, 250));
  assert.deepEqual(third.posts.filter((post) => post.body.type === "permission.replied"), [], "a malformed session list changes nothing");
  assert.ok(sessionCalls >= 2, "a malformed session list counts as a failed scan and is retried");
  await cleanupThree?.();
});

test("OpenCode 2 scan retries back off while Busyholm can be reached: 500 sessions, ten minutes of failures", async () => {
  const { posts, options } = recorder();
  // One object compresses the scan timing a thousandfold, so ten minutes of failures run in
  // well under a second of wall time with the retry arithmetic unchanged.
  options.scanTiming = { roundMs: 20, retryMinMs: 5, retryMaxMs: 300, orphanMs: 600 };
  const sessions = Array.from({ length: 500 }, (_, index) => ({ id: `ses_backoff_${index}` }));
  const count = { sessionList: 0, permission: 0, form: 0 };
  const sessionListAt = [];
  const ctx = emptyScanCtx(options, {
    session: {
      async list() {
        count.sessionList += 1;
        sessionListAt.push(Number(process.hrtime.bigint() / 1000000n));
        return { data: sessions, cursor: {} };
      },
      form: { async list() { count.form += 1; throw new Error("401"); } },
    },
    permission: { async list() { count.permission += 1; throw new Error("401"); } },
  });
  const cleanup = await mod.default.setup(ctx);
  await new Promise((r) => setTimeout(r, 700));
  const attempts = count.sessionList;
  const totalCalls = count.sessionList + count.permission + count.form;
  // Without a backoff the retry fired every 5 s: ten minutes is about 120 attempts, each of
  // them 1 + 2 x 500 calls, about 120,000 calls in all. With the backoff the retry count in
  // the same time is the handful the doubling allows, and every attempt is the same cost.
  assert.ok(attempts >= 2, `the scan keeps being retried while it fails, saw ${attempts}`);
  assert.ok(attempts <= 12, `the retries back off instead of firing every 5 s, saw ${attempts} attempts`);
  const gaps = sessionListAt.slice(1).map((at, index) => at - sessionListAt[index]);
  assert.ok(Math.max(...gaps) >= 80, `the pauses grow deep into the doubling curve: ${gaps.join(",")} ms`);
  console.log(`scan backoff count: ${attempts} attempts, ${totalCalls} OpenCode calls in the compressed ten minutes with 500 sessions`);
  assert.ok(posts.length >= 0);
  await cleanup?.();
});

test("OpenCode 2 a scan round that never settles is given up after ten minutes, never two at once", async () => {
  const { posts, options } = recorder();
  options.scanTiming = { roundMs: 10, retryMinMs: 5, retryMaxMs: 40, orphanMs: 200 };
  const count = { sessionList: 0, permission: 0 };
  let firstListRelease;
  const firstListGate = new Promise((resolve) => { firstListRelease = resolve; });
  const ctx = emptyScanCtx(options, {
    session: {
      async list() {
        count.sessionList += 1;
        return { data: [{ id: SID }], cursor: {} };
      },
      form: { async list() { return []; } },
    },
    permission: {
      async list() {
        count.permission += 1;
        if (count.permission === 1) {
          await firstListGate;
          return [{ id: "per_orphan_late", sessionID: SID, action: "proof", resources: ["proof"] }];
        }
        return [];
      },
    },
  });
  const cleanup = await mod.default.setup(ctx);
  // The first round hangs past its 10 ms limit. Inside the orphan window no second scan runs.
  await new Promise((r) => setTimeout(r, 150));
  assert.equal(count.sessionList, 1, "while the first round is within its ten minutes no new scan starts");
  // After the compressed ten minutes the round is given up and exactly one new scan may run.
  await new Promise((r) => setTimeout(r, 250));
  assert.ok(count.sessionList >= 2, `after the orphan window one new scan runs, saw ${count.sessionList}`);
  assert.equal(count.permission >= 2, true, "the new scan reaches the per-session calls");
  // The late answer of the orphaned round is ignored: no ask for its request is ever posted.
  firstListRelease();
  await new Promise((r) => setTimeout(r, 150));
  const lateAsks = posts.filter((post) => post.body.rid === sha("per_orphan_late"));
  assert.deepEqual(lateAsks, [], "the late result of a round given up as lost is ignored");
  await cleanup?.();
});


// A new location per test, but the same one across a reload. Record receipt before
// resolving the response so a lost acknowledgement is not a lost request.
async function laneHost(t, respond, extra = {}) {
  const { options, posts } = recorder();
  const record = options.transport;
  options.transport = (url, init) => {
    record(url, init);
    return respond?.(posts.at(-1).body, posts.length) ?? { status: 204 };
  };
  const location = emptyScanCtx(options).location;
  let stream, stop;
  async function reload() {
    await stop?.();
    stream = eventStream();
    stop = await mod.default.setup(emptyScanCtx({ ...options, ...extra }, {
      location, event: { subscribe: () => stream.iterable },
    }));
  }
  await reload();
  t.after(() => stop());
  return { posts, reload, send: (...args) => pushHostEvent(stream, ...args), types: () => posts.map(p => p.body.type) };
}

for (const outcome of ["reload", "disconnect", "delete", 503, 400]) {
  test(`lane close while the first question is in flight: ${outcome}`, async (t) => {
    let release;
    const gate = new Promise((resolve) => { release = resolve; });
    const h = await laneHost(t, (_, n) => n === 1 ? gate : undefined);
    h.send("form.created", SID, "pending");
    await waitForPosts(h.posts, 1);
    h.send(outcome === "delete" ? "session.deleted" : "form.replied", SID, "pending");
    await tick();
    assert.deepEqual(h.types(), ["question.asked"]);
    if (outcome === "reload") {
      const next = h.reload();
      release({ status: 204 });
      await next;
    } else if (typeof outcome === "number") {
      release({ status: outcome });
      await tick();
      assert.deepEqual(h.types(), ["question.asked"], "explicit refusal needs no close");
      return;
    } else {
      release(Promise.reject(new Error("response lost")));
    }
    await waitForPosts(h.posts, 2);
    assert.deepEqual(h.types(), ["question.asked", outcome === "delete" ? "session.deleted" : "question.replied"]);
  });
}

test("lane keeps the first wait while 256 newer requests rotate through another session", async (t) => {
  const h = await laneHost(t);
  h.send("form.created", SID, "first");
  await waitForPosts(h.posts, 1);
  for (let i = 1; i <= 256; i++) {
    h.send("form.created", "other", `new-${i}`);
    await new Promise(resolve => setImmediate(resolve));
    if (i < 256) h.send("form.replied", "other", `new-${i}`);
  }
  await waitForPosts(h.posts, 512);
  h.send("form.replied", SID, "first");
  await tick();
  assert.deepEqual(h.posts.filter(p => p.body.sid === sha(SID)).map(p => p.body.type),
    ["question.asked", "question.replied"]);
});

test("lane reload keeps a refused failure ahead of later work, with its original timestamp", async (t) => {
  const h = await laneHost(t, (_, n) => n === 2 ? { status: 503 } : undefined);
  h.send("session.execution.started", SID);
  h.send("session.execution.failed", SID);
  await waitForPosts(h.posts, 2);
  h.send("form.created", SID, "later");
  await tick();
  await h.reload();
  await waitForPosts(h.posts, 4);
  assert.deepEqual(h.types(), ["session.busy", "session.error", "session.error", "question.asked"]);
  assert.deepEqual(h.posts[2].body, h.posts[1].body);
});

test("lane reload repeats an in-flight head and ignores the old instance's late response", async (t) => {
  const release = [];
  const h = await laneHost(t, (_, n) => n <= 2 ? new Promise(resolve => release.push(resolve)) : undefined);
  h.send("session.execution.started", SID);
  h.send("form.created", SID, "still-open");
  await waitForPosts(h.posts, 1);
  await h.reload();
  await waitForPosts(h.posts, 2);
  assert.deepEqual(h.posts[1].body, h.posts[0].body);
  release[0]({ status: 204 });
  await tick();
  assert.equal(h.posts.length, 2);
  release[1]({ status: 204 });
  await waitForPosts(h.posts, 3);
  assert.deepEqual(h.types(), ["session.busy", "session.busy", "question.asked"]);
});

test("lane reload does not give a refused ending another 30 seconds", async (t) => {
  const clock = process.hrtime.bigint;
  let offset = 0n;
  t.mock.method(process.hrtime, "bigint", () => clock() + offset);
  const h = await laneHost(t, (_, n) => n === 1 ? { status: 503 } : undefined);
  h.send("session.execution.succeeded", SID);
  await waitForPosts(h.posts, 1);
  offset = 31000000000n;
  await h.reload();
  h.send("form.created", SID, "fresh");
  await waitForPosts(h.posts, 2);
  assert.deepEqual(h.types(), ["session.idle", "question.asked"]);
});

test("lane refusal on retry cannot revoke a possible earlier receipt", async (t) => {
  const h = await laneHost(t, (_, n) => {
    if (n === 1) throw new Error("lost confirmation");
    if (n === 2) return { status: 503 };
  });
  h.send("form.created", SID, "uncertain");
  await waitForPosts(h.posts, 2);
  h.send("form.replied", SID, "uncertain");
  await waitForPosts(h.posts, 3);
  assert.deepEqual(h.types(), ["question.asked", "question.asked", "question.replied"]);
});

test("lane deletion belongs to one lifetime even when its id is reused before retry", async (t) => {
  const h = await laneHost(t, (_, n) => n === 2 ? { status: 503 } : undefined);
  h.send("session.created", SID);
  h.send("session.deleted", SID);
  await waitForPosts(h.posts, 2);
  h.send("session.created", SID);
  h.send("session.execution.started", SID);
  h.send("session.deleted", SID);
  h.send("session.deleted", SID);
  await waitForPosts(h.posts, 5);
  assert.deepEqual(h.types(), ["session.created", "session.deleted", "session.deleted",
    "session.created", "session.busy", "session.deleted"]);
});

test("lane creation as a root forgets a deleted child's parent", async (t) => {
  const h = await laneHost(t);
  h.send("session.created", SID, "parent");
  h.send("session.deleted", SID);
  h.send("session.created", SID);
  h.send("session.execution.started", SID);
  await waitForPosts(h.posts, 4);
  assert.deepEqual(h.posts.map(p => p.body.psid), [sha("parent"), sha("parent"), undefined, undefined]);
});

test("lane idless answers resume quiet work only for a unique match", async (t) => {
  const h = await laneHost(t, null, { aliveMs: 80 });
  for (const id of ["one", "two"]) {
    h.send("session.execution.started", id);
    h.send("permission.asked", id, `allow-${id}`);
  }
  h.send("permission.asked", "two", "another");
  await waitForPosts(h.posts, 5);
  h.send("permission.replied", "two");
  h.send("permission.replied", "one");
  await new Promise(resolve => setTimeout(resolve, 300));
  assert.deepEqual(h.posts.filter(p => p.body.type === "permission.replied").map(p => p.body.rid), [sha("allow-one")]);
  assert.deepEqual([...new Set(h.posts.filter(p => p.body.type === "tokens").map(p => p.body.sid))], [sha("one")]);
});

test("lane answers a sole unkeyed permission without inventing an id", async (t) => {
  const h = await laneHost(t);
  h.send("permission.asked", SID);
  await waitForPosts(h.posts, 1);
  h.send("permission.replied", SID);
  await tick();
  assert.deepEqual(h.types(), ["permission.asked", "permission.replied"]);
  assert.equal(h.posts[1].body.rid, undefined);
});

for (const [version, end] of [[1, "session.idle"], [2, "session.execution.interrupted"],
  [2, "session.execution.failed"], [2, "session.execution.succeeded"]]) {
  test(`OpenCode ${version} ${end} retires an unanswered request while offline`, async (t) => {
    const clock = process.hrtime.bigint;
    let offset = 0n;
    t.mock.method(process.hrtime, "bigint", () => clock() + offset);
    const { posts, options, runtimeFile } = recorder({ withRuntime: false });
    const stream = eventStream();
    const hooks = version === 1 ? await start(options) : null;
    if (!hooks) t.after(await mod.default.setup(emptyScanCtx(options, { event: { subscribe: () => stream.iterable } })));
    const send = (type, id) => hooks
      ? hooks.event({ event: { type, properties: { sessionID: SID, id } } })
      : pushHostEvent(stream, type, SID, id);
    await send("permission.asked", "stopped");
    await send(end);
    await tick();
    offset = 10800000000000n;
    writeFileSync(runtimeFile, JSON.stringify({ v: 1, port: 48123, secret: "s3cretpath_0123456789", token: "t0ken_value_0123456789" }), { mode: 0o600 });
    await send("permission.asked", "current");
    await waitForBody(posts, "current permission", body => body.rid === sha("current"));
    assert.deepEqual(posts.map(p => p.body.rid), [sha("current")]);
  });
}

test("OpenCode 1 a command error alone does not end another tool's permission", async () => {
  const { posts, options } = recorder();
  const hooks = await start(options);
  const send = (type, fields) => hooks.event({ event: { type, properties: { sessionID: SID, ...fields } } });
  await send("permission.asked", { id: "live" });
  await waitForPosts(posts, 1);
  await send("session.error", { error: { name: "UnknownError" } });
  await send("permission.replied", { requestID: "live" });
  await waitForPosts(posts, 3);
  assert.equal(posts[2].body.type, "permission.replied");
});

test("OpenCode 2 a stopped permission cannot silence the next quiet turn", async (t) => {
  const h = await laneHost(t, null, { aliveMs: 50 });
  h.send("session.execution.started", SID);
  h.send("permission.asked", SID, "stopped");
  await waitForPosts(h.posts, 2);
  h.send("session.execution.interrupted", SID);
  h.send("session.execution.started", SID);
  await waitForPosts(h.posts, 4);
  await waitForBody(h.posts, "quiet update", b => b.type === "tokens" && b.tok === 0 && b.sid === sha(SID));
});

for (const version of [1, 2]) {
  test(`OpenCode ${version} deletes a session announced by a previous process`, async (t) => {
    // A crashed OpenCode can leave an alert. Silence here used to strand it.
    const { posts, options } = recorder();
    if (version === 1) {
      const hooks = await start(options);
      await hooks.event({ event: { type: "session.deleted", properties: { info: { id: SID } } } });
    } else {
      const stream = eventStream();
      t.after(await mod.default.setup(emptyScanCtx(options, { event: { subscribe: () => stream.iterable } })));
      pushHostEvent(stream, "session.deleted", SID);
    }
    await waitForPosts(posts, 1);
    assert.deepEqual(posts.map(p => [p.body.type, p.body.sid]), [["session.deleted", sha(SID)]]);
  });
}

for (const outcome of ["lost", "refused"]) {
  test(`an unannounced deletion leaves no timer at 30 seconds after a ${outcome} response`, async (t) => {
    // Other legacy hosts in this process can still be retrying their own requests.
    const owner = new AsyncLocalStorage();
    const clock = process.hrtime.bigint;
    let offset = 0n;
    t.mock.method(process.hrtime, "bigint", () => clock() + offset);
    const h = await owner.run(true, () => laneHost(t, () => {
      offset = 29850000000n; // Less than one backoff interval remains.
      if (outcome === "lost") throw new Error("offline");
      return { status: 503 };
    }));
    await tick();
    const timers = new Map();
    const schedule = globalThis.setTimeout, cancel = globalThis.clearTimeout;
    t.mock.method(globalThis, "setTimeout", (fn, ms, ...args) => {
      const handle = schedule(() => { timers.delete(handle); fn(...args); }, ms);
      if (owner.getStore()) timers.set(handle, ms);
      return handle;
    });
    t.mock.method(globalThis, "clearTimeout", handle => { timers.delete(handle); cancel(handle); });
    h.send("session.deleted", SID);
    await waitForPosts(h.posts, 1);
    assert.equal(timers.size, 1, "waiting for a retry or expiry");
    assert.ok([...timers.values()][0] <= 150, "backoff must not extend the deletion's lifetime");
    offset = 31000000000n;
    await new Promise(resolve => schedule(resolve, 300));
    assert.deepEqual(h.types(), ["session.deleted"]);
    assert.equal(timers.size, 0);
  });
}

test("two overlapping reloads keep current quiet work and never revive a finished turn", async (t) => {
  const location = emptyScanCtx().location;
  const copies = [];
  async function load() {
    const { options, posts } = recorder();
    const stream = eventStream();
    const stop = await mod.default.setup(emptyScanCtx({ ...options, aliveMs: 50 }, {
      location, event: { subscribe: () => stream.iterable },
    }));
    copies.push(stop);
    return { posts, send: (...args) => pushHostEvent(stream, ...args) };
  }
  t.after(async () => { for (const stop of copies) await stop(); });
  const first = await load();
  first.send("session.execution.started", "old");
  await waitForPosts(first.posts, 1);
  const second = await load();
  await copies.shift()();
  second.send("session.execution.succeeded", "old");
  second.send("session.execution.started", "now");
  await waitForPosts(second.posts, 2);
  const third = await load();
  await copies.shift()();
  await waitForBody(third.posts, "quiet update", b => b.type === "tokens");
  assert.deepEqual([...new Set(third.posts.map(p => p.body.sid))], [sha("now")]);
});

test("a full lane discards expired starts behind a blocked answer before refusing new work", async (t) => {
  const clock = process.hrtime.bigint;
  let offset = 0n;
  t.mock.method(process.hrtime, "bigint", () => clock() + offset);
  const h = await laneHost(t, body => body.type === "question.replied" ? new Promise(() => {}) : undefined);
  h.send("form.created", SID, "blocked");
  await waitForPosts(h.posts, 1);
  h.send("form.replied", SID, "blocked");
  for (let i = 0; i < 256; i++) h.send("session.execution.started", SID);
  await tick();
  offset = 31000000000n;
  h.send("session.created", "new");
  await tick();
  assert.ok(h.posts.some(p => p.body.sid === sha("new")));
});

test("a long session list keeps the parent of the newest helper", async (t) => {
  const { posts, options } = recorder();
  const rows = Array.from({ length: 513 }, (_, i) => ({ id: `child${i}`, parentID: `parent${i}` }));
  t.after(await mod.default.setup(emptyScanCtx(options, {
    session: { list: async () => rows, form: { list: async () => [] } },
    permission: { list: async ({ sessionID }) => sessionID === "child0" ? [{ id: "ask" }] : [] },
  })));
  await waitForPosts(posts, 1);
  assert.equal(posts[0].body.psid, sha("parent0"));
});

function fixedScanCtx(options, stream, extra = {}) {
  return emptyScanCtx(options, {
    location: { directory: "/invented/project/round2-fixed" },
    event: { subscribe: () => stream.iterable },
    ...extra,
  });
}

function pushHostEvent(stream, type, sessionID = "round2-session", id = undefined) {
  stream.push({
    type,
    data: type === "form.created"
      ? { form: { id, sessionID } }
      : type === "session.created"
        ? { info: { id: sessionID, parentID: id } }
        : type === "session.execution.failed"
          ? { sessionID, error: { name: "APIError" } }
          : { sessionID, id },
  });
}

test("round2 offline endings and resolved questions stay gone after hours", async () => {
  const realHrtime = process.hrtime.bigint;
  const realNow = Date.now;
  let shiftMs = 0;
  process.hrtime.bigint = () => realHrtime() + BigInt(shiftMs) * 1000000n;
  Date.now = () => realNow() + shiftMs;
  const { posts, options, runtimeFile } = recorder({ withRuntime: false });
  const stream = eventStream();
  const cleanup = await mod.default.setup(fixedScanCtx(options, stream));
  try {
    pushHostEvent(stream, "session.execution.started", "s-one");
    pushHostEvent(stream, "form.created", "s-one", "answered-hours-ago");
    pushHostEvent(stream, "form.replied", "s-one", "answered-hours-ago");
    pushHostEvent(stream, "session.execution.succeeded", "s-one");
    pushHostEvent(stream, "session.execution.started", "s-failed");
    pushHostEvent(stream, "session.execution.failed", "s-failed");
    pushHostEvent(stream, "form.created", "s-gone", "deleted-hours-ago");
    pushHostEvent(stream, "session.deleted", "s-gone");
    pushHostEvent(stream, "form.created", "s-open", "still-open-hours-later");
    await tick();
    shiftMs += 3 * 60 * 60 * 1000;
    writeFileSync(runtimeFile, JSON.stringify({ v: 1, port: 48123, secret: "s3cretpath_0123456789", token: "t0ken_value_0123456789" }), { mode: 0o600 });
    await new Promise((resolve) => setTimeout(resolve, 900));
    assert.deepEqual(posts.map((post) => post.body.type), ["question.asked"], "only the still-open question may live for hours");
    assert.equal(posts[0].body.rid, sha("still-open-hours-later"));
  } finally {
    process.hrtime.bigint = realHrtime;
    Date.now = realNow;
    await cleanup?.();
  }
});

test("round2 an ending behind a slow answer is delivered before the newer start", async () => {
  const { posts, options } = recorder();
  const stream = eventStream();
  const slow = { ...options, transport: async (url, init) => {
    const body = JSON.parse(init.body);
    if (body.type === "question.replied") await new Promise((resolve) => setTimeout(resolve, 200));
    posts.push({ url, headers: init.headers, body, raw: init.body });
    return { status: 204 };
  } };
  const cleanup = await mod.default.setup(fixedScanCtx(slow, stream));
  pushHostEvent(stream, "session.execution.started", "quick");
  await new Promise((resolve) => setTimeout(resolve, 20));
  pushHostEvent(stream, "form.created", "quick", "quick-form");
  await new Promise((resolve) => setTimeout(resolve, 15));
  pushHostEvent(stream, "form.replied", "quick", "quick-form");
  pushHostEvent(stream, "session.execution.succeeded", "quick");
  await new Promise((resolve) => setTimeout(resolve, 25));
  pushHostEvent(stream, "session.execution.started", "quick");
  await new Promise((resolve) => setTimeout(resolve, 500));
  const types = posts.map((post) => post.body.type);
  assert.equal(types.filter((type) => type === "session.idle").length, 1, `ending was lost: ${types.join(",")}`);
  assert.ok(types.indexOf("session.idle") < types.lastIndexOf("session.busy"), `ending overtaken by newer start: ${types.join(",")}`);
  await cleanup?.();
});

test("round2 an open question is retried after two brief refusals", async () => {
  const { options } = recorder();
  const accepted = [];
  let asks = 0;
  const retrying = { ...options, transport: async (_url, init) => {
    const body = JSON.parse(init.body);
    if (body.type === "question.asked") {
      asks += 1;
      if (asks <= 2) return { status: 503 };
    }
    accepted.push(body);
    return { status: 204 };
  } };
  const stream = eventStream();
  const cleanup = await mod.default.setup(fixedScanCtx(retrying, stream));
  pushHostEvent(stream, "form.created", "still-open", "open-form");
  await new Promise((resolve) => setTimeout(resolve, 1200));
  assert.ok(accepted.some((body) => body.type === "question.asked"), "an open question stopped after two refusals");
  await cleanup?.();
});

test("round2 one failed quiet heartbeat does not end later heartbeats", async () => {
  const { options } = recorder();
  let tokenAttempts = 0;
  const acceptedTokens = [];
  const flaky = { ...options, aliveMs: 180, transport: async (_url, init) => {
    const body = JSON.parse(init.body);
    if (body.type === "tokens") {
      tokenAttempts += 1;
      if (tokenAttempts === 1) throw new Error("simulated connection reset");
      acceptedTokens.push(body);
    }
    return { status: 204 };
  } };
  const stream = eventStream();
  const cleanup = await mod.default.setup(fixedScanCtx(flaky, stream));
  pushHostEvent(stream, "session.execution.started", "quiet-again");
  await new Promise((resolve) => setTimeout(resolve, 1100));
  assert.ok(tokenAttempts >= 2, `only ${tokenAttempts} heartbeat attempt after one connection failure`);
  assert.ok(acceptedTokens.length >= 1, "no later heartbeat reached the receiver");
  await cleanup?.();
});

test("round2 a reload hands over which quiet turn is running", async () => {
  const { posts, options } = recorder();
  const firstStream = eventStream();
  const first = await mod.default.setup(fixedScanCtx({ ...options, aliveMs: 180 }, firstStream));
  pushHostEvent(firstStream, "session.execution.started", "running-over-reload");
  await new Promise((resolve) => setTimeout(resolve, 55));
  await first?.();
  const secondStream = eventStream();
  const second = await mod.default.setup(fixedScanCtx({ ...options, aliveMs: 180 }, secondStream));
  await new Promise((resolve) => setTimeout(resolve, 550));
  assert.ok(posts.some((post) => post.body.type === "tokens"), "the reloaded plugin forgot the running quiet turn");
  await second?.();
});

test("a running turn survives a reconnect from the key of 0.1.12", async () => {
  const { posts, options } = recorder();
  const directory = "/invented/reconnect-from-0112";
  const handoffs = globalThis.__busyholmLanesV1 ??= new Map();
  const key = sha(directory);
  const sid = sha("running-from-0112");
  const now = Number(process.hrtime.bigint() / 1000000n);
  handoffs.set(key, {
    state: {
      parents: new Map(), sessions: new Map(), deletedSessions: new Map(),
      waits: new Map(), closing: new Map(), closedRequests: new Map(), requestEvents: 0,
      lanes: new Map(), running: new Map([[sid, { psid: undefined, at: now, aliveAt: 0 }]]),
      temporary: 0, deletions: 0,
    },
  });
  const stream = eventStream();
  const cleanup = await mod.default.setup(emptyScanCtx({ ...options, aliveMs: 60 }, {
    location: { directory },
    event: { subscribe: () => stream.iterable },
  }));
  try {
    await waitForBody(posts, "the quiet turn of the old plugin", (body) => body.type === "tokens" && body.sid === sid);
  } finally {
    await cleanup?.();
    handoffs.delete(key);
  }
});

test("a second workspace with the same folder does not take over the running turns of the first", async () => {
  const { posts, options } = recorder();
  const place = (workspaceID, stream) => fixedScanCtx({ ...options, aliveMs: 60 }, stream, { location: { directory: "/invented/twice", workspaceID } });
  const firstStream = eventStream(), secondStream = eventStream();
  const first = await mod.default.setup(place("one", firstStream));
  pushHostEvent(firstStream, "session.execution.started", "works-in-one");
  await waitForBody(posts, "the running turn", (body) => body.type === "session.busy");
  const second = await mod.default.setup(place("two", secondStream));
  pushHostEvent(firstStream, "session.execution.succeeded", "works-in-one");
  await waitForBody(posts, "its end", (body) => body.type === "session.idle");
  const ended = posts.length;
  await new Promise((resolve) => setTimeout(resolve, 250));
  assert.equal(posts.length, ended, "the second workspace went on with a turn that is over");
  await first?.();
  await second?.();
});

test("round2 malformed scan rows close no question", async () => {
  const { posts, options } = recorder();
  const firstStream = eventStream();
  const first = await mod.default.setup(fixedScanCtx(options, firstStream));
  pushHostEvent(firstStream, "form.created", "malformed-scan", "real-open-form");
  await waitForBody(posts, "the first open form", (body) => body.type === "question.asked");
  await first?.();
  const secondStream = eventStream();
  const malformedCtx = fixedScanCtx(options, secondStream, {
    session: {
      async list() { return { data: [{ id: "malformed-scan" }], cursor: {} }; },
      form: { async list() { return [{}]; } },
    },
  });
  const second = await mod.default.setup(malformedCtx);
  await new Promise((resolve) => setTimeout(resolve, 500));
  assert.equal(posts.filter((post) => post.body.type === "question.replied").length, 0, "a row without an id invented an answer");
  await second?.();
});

test("round2 a delayed start cannot follow its own ending", async () => {
  const { options } = recorder();
  const accepted = [];
  let starts = 0;
  const flaky = { ...options, transport: async (_url, init) => {
    const body = JSON.parse(init.body);
    if (body.type === "session.busy") {
      starts += 1;
      if (starts === 1) return { status: 503 };
    }
    accepted.push(body);
    return { status: 204 };
  } };
  const stream = eventStream();
  const cleanup = await mod.default.setup(fixedScanCtx(flaky, stream));
  pushHostEvent(stream, "session.execution.started", "delayed-start");
  await new Promise((resolve) => setTimeout(resolve, 45));
  pushHostEvent(stream, "session.execution.succeeded", "delayed-start");
  await new Promise((resolve) => setTimeout(resolve, 600));
  const types = accepted.map((body) => body.type);
  if (types.includes("session.busy") && types.includes("session.idle")) {
    assert.ok(types.indexOf("session.busy") < types.indexOf("session.idle"), `stale start followed its ending: ${types.join(",")}`);
  }
  assert.ok(types.length > 0, "nothing reached the receiver");
  await cleanup?.();
});

test("round2 a session created again after deletion speaks again", async () => {
  const { posts, options } = recorder();
  const stream = eventStream();
  const cleanup = await mod.default.setup(fixedScanCtx(options, stream));
  pushHostEvent(stream, "session.deleted", "reused-id");
  await new Promise((resolve) => setTimeout(resolve, 40));
  pushHostEvent(stream, "session.created", "reused-id");
  pushHostEvent(stream, "session.execution.started", "reused-id");
  pushHostEvent(stream, "form.created", "reused-id", "new-question");
  await new Promise((resolve) => setTimeout(resolve, 200));
  const types = posts.map((post) => post.body.type);
  assert.ok(types.includes("session.created"), `recreated session stayed silent: ${types.join(",")}`);
  assert.ok(types.includes("session.busy"), `recreated turn stayed silent: ${types.join(",")}`);
  assert.ok(types.includes("question.asked"), `recreated question stayed silent: ${types.join(",")}`);
  await cleanup?.();
});


test("round2 a dead runtime file does not scan OpenCode again until a post is accepted", async () => {
  const { options } = recorder();
  const sessions = Array.from({ length: 51 }, (_, index) => ({ id: `scan-session-${index}` }));
  let offline = true;
  let sessionLists = 0;
  let requestLists = 0;
  const acceptedTypes = [];
  const openForms = new Set();
  const counting = { ...options, transport: async (_url, init) => {
    if (offline) throw new Error("dead receiver port");
    acceptedTypes.push(JSON.parse(init.body).type);
    return { status: 204 };
  } };
  const stream = eventStream();
  const ctx = fixedScanCtx(counting, stream, {
    session: {
      async list() {
        sessionLists += 1;
        return { data: sessions, cursor: {} };
      },
      form: { async list({ sessionID } = {}) { requestLists += 1; return [...openForms].filter((row) => row.sessionID === sessionID); } },
    },
    permission: { async list() { requestLists += 1; return []; } },
  });
  const cleanup = await mod.default.setup(ctx);
  await new Promise((resolve) => setTimeout(resolve, 150));
  const baseline = [sessionLists, requestLists];
  openForms.add({ id: "dead-runtime-form", sessionID: "scan-session-0" });
  stream.push({ type: "form.created", data: { form: { id: "dead-runtime-form", sessionID: "scan-session-0" } } });
  await new Promise((resolve) => setTimeout(resolve, 900));
  assert.deepEqual([sessionLists, requestLists], baseline, "the same dead runtime address was treated as a new recovery");
  offline = false;
  const recoveryDeadline = Date.now() + 3000;
  while (sessionLists < baseline[0] + 1 && Date.now() < recoveryDeadline) await new Promise((resolve) => setTimeout(resolve, 10));
  await new Promise((resolve) => setTimeout(resolve, 150));
  assert.equal(sessionLists, baseline[0] + 1, `the first accepted post ran exactly one recovery scan (accepted ${acceptedTypes.join(",")}, baseline ${baseline.join("/")}, now ${sessionLists}/${requestLists})`);
  const callsPerMinute = (requestLists - baseline[1]) * (60000 / 1000);
  assert.ok(callsPerMinute <= 7000, `51 sessions cost too many OpenCode calls after recovery: ${callsPerMinute}/min`);
  await cleanup?.();
});

test("round2 a slow first heartbeat does not starve later quiet turns", async () => {
  const { options } = recorder();
  let tokenAttempts = 0;
  const acceptedTokens = [];
  const slow = { ...options, aliveMs: 160, transport: async (_url, init) => {
    const body = JSON.parse(init.body);
    if (body.type !== "tokens") return { status: 204 };
    tokenAttempts += 1;
    if (tokenAttempts === 1) {
      await new Promise((resolve, reject) => {
        const timer = setTimeout(() => resolve({ status: 204 }), 1500);
        init.signal?.addEventListener?.("abort", () => { clearTimeout(timer); reject(new Error("slow heartbeat aborted")); }, { once: true });
      });
      return { status: 204 };
    }
    acceptedTokens.push(body);
    return { status: 204 };
  } };
  const stream = eventStream();
  const cleanup = await mod.default.setup(fixedScanCtx(slow, stream));
  for (let index = 0; index < 17; index += 1) pushHostEvent(stream, "session.execution.started", `slow-quiet-${index}`);
  await new Promise((resolve) => setTimeout(resolve, 2400));
  assert.ok(tokenAttempts >= 5, `slow first heartbeat stopped the round at ${tokenAttempts}`);
  assert.ok(acceptedTokens.length >= 1, "no quiet turn was named after the slow first heartbeat");
  await cleanup?.();
});

test("round2 a close refused with 400 is not retried forever", async () => {
  const { options } = recorder();
  let closeAttempts = 0;
  const refusing = { ...options, transport: async (_url, init) => {
    const body = JSON.parse(init.body);
    if (body.type === "question.replied") {
      closeAttempts += 1;
      return { status: 400 };
    }
    return { status: 204 };
  } };
  const stream = eventStream();
  const cleanup = await mod.default.setup(fixedScanCtx(refusing, stream));
  pushHostEvent(stream, "form.created", "refused-close", "refused-form");
  await new Promise((resolve) => setTimeout(resolve, 100));
  pushHostEvent(stream, "form.replied", "refused-close", "refused-form");
  await new Promise((resolve) => setTimeout(resolve, 900));
  assert.equal(closeAttempts, 1, `a permanent refusal was retried ${closeAttempts - 1} extra times`);
  await cleanup?.();
});


test("round2 a recovery scan reannounces an open question Busyholm may have forgotten", async () => {
  const { options } = recorder();
  const accepted = [];
  let replyAttempts = 0;
  const recovering = { ...options, transport: async (_url, init) => {
    const body = JSON.parse(init.body);
    if (body.type === "question.replied" && body.rid === sha("second-open")) {
      replyAttempts += 1;
      if (replyAttempts === 1) return { status: 403 };
    }
    accepted.push({ body });
    return { status: 204 };
  } };
  const openForms = new Set(["first-open"]);
  const stream = eventStream();
  const ctx = fixedScanCtx(recovering, stream, {
    session: {
      async list() { return { data: [{ id: "restart-scan-session" }], cursor: {} }; },
      form: { async list() { return [...openForms].map((id) => ({ id, sessionID: "restart-scan-session" })); } },
    },
  });
  const cleanup = await mod.default.setup(ctx);
  await waitForBody(accepted, "the first scan copy of the older question", (body) => body.type === "question.asked" && body.rid === sha("first-open"));
  openForms.add("second-open");
  pushHostEvent(stream, "form.created", "restart-scan-session", "second-open");
  await waitForBody(accepted, "the newer question", (body) => body.type === "question.asked" && body.rid === sha("second-open"));
  openForms.delete("second-open");
  pushHostEvent(stream, "form.replied", "restart-scan-session", "second-open");
  await waitForBody(accepted, "the retried answer", (body) => body.type === "question.replied" && body.rid === sha("second-open"));
  const recoveryDeadline = Date.now() + 3000;
  while (accepted.filter((post) => post.body.type === "question.asked" && post.body.rid === sha("first-open")).length < 2 && Date.now() < recoveryDeadline) {
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  const types = accepted.map((post) => post.body.type);
  const firstCopies = accepted.filter((post) => post.body.type === "question.asked" && post.body.rid === sha("first-open"));
  assert.ok(firstCopies.length >= 2, `the recovery scan did not reannounce the older open question: ${types.join(",")}`);
  assert.ok(types.lastIndexOf("question.asked") > types.indexOf("question.replied"), `the reannounced question overtook its session answer: ${types.join(",")}`);
  await cleanup?.();
});


test("round2 a fresh question reaches a returning receiver and survives its first scan", async () => {
  const realHrtime = process.hrtime.bigint;
  let shiftMs = 0;
  process.hrtime.bigint = () => realHrtime() + BigInt(shiftMs) * 1000000n;
  const { posts, options, runtimeFile } = recorder({ withRuntime: false });
  const stream = eventStream();
  const cleanup = await mod.default.setup(fixedScanCtx(options, stream, {
    session: {
      async list() { return { data: [{ id: "capacity-session" }, { id: "live-session" }], cursor: {} }; },
      form: { async list() { return []; } },
    },
  }));
  try {
    pushHostEvent(stream, "session.execution.started", "capacity-session");
    pushHostEvent(stream, "session.execution.succeeded", "capacity-session");
    await tick();
    shiftMs += 3 * 60 * 60 * 1000;
    writeFileSync(runtimeFile, JSON.stringify({ v: 1, port: 48123, secret: "s3cretpath_0123456789", token: "t0ken_value_0123456789" }), { mode: 0o600 });
    await new Promise((resolve) => setTimeout(resolve, 350));
    pushHostEvent(stream, "form.created", "live-session", "live-after-capacity");
    await new Promise((resolve) => setTimeout(resolve, 700));
    const types = posts.map((post) => post.body.type);
    assert.ok(types.includes("question.asked"), `the live question never reached the receiver: ${types.join(",")}`);
    assert.equal(types.includes("question.replied"), false, `the first recovery scan invented an answer: ${types.join(",")}`);
  } finally {
    process.hrtime.bigint = realHrtime;
    await cleanup?.();
  }
});
