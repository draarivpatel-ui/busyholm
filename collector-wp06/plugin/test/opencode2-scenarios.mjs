// Live OpenCode 2 scenario probe. Everything it touches is invented and temporary:
// a fresh home, config, database, local model server, loopback receiver and project.
// It records what the real server does; it does not judge the desired end state here.

import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { createServer } from "node:http";
import { mkdtempSync, mkdirSync, writeFileSync, copyFileSync, readFileSync, appendFileSync, rmSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import process from "node:process";

function arg(name, fallback) {
  const at = process.argv.indexOf(`--${name}`);
  return at >= 0 && process.argv[at + 1] ? process.argv[at + 1] : fallback;
}
const pluginPath = resolve(arg("plugin", "collector-wp06/plugin/busyholm.js"));
const opencodeBin = resolve(arg("opencode", ""));
const outDir = arg("out", "");
if (!opencodeBin || !readFileSync(pluginPath, "utf8").includes("Busyholm plugin for OpenCode")) {
  console.error("usage: opencode2-scenarios.mjs --plugin <busyholm.js> --opencode <binary> [--out dir]");
  process.exit(2);
}

const root = mkdtempSync(join(tmpdir(), "busyholm-oc2-scenes-"));
const project = join(root, "project");
const config = join(root, "config");
const home = root;
const apiKey = ["fake", "opencode", "key"].join("-");
const runtimeFile = join(root, "busyholm-runtime.json");
mkdirSync(project, { recursive: true });
mkdirSync(join(config, "plugins"), { recursive: true });
mkdirSync(join(home, ".local", "share", "busyholm"), { recursive: true });
writeFileSync(join(root, "models.json"), "{}");

const sha = (value) => createHash("sha256").update(String(value)).digest("hex");
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const listen = (server) => new Promise((done) => {
  server.listen(0, "127.0.0.1", () => done(server.address().port));
});
const readBody = (req) => new Promise((done, fail) => {
  const chunks = [];
  req.on("data", (chunk) => chunks.push(chunk));
  req.on("end", () => done(Buffer.concat(chunks).toString("utf8")));
  req.on("error", fail);
});
function textOf(value) {
  if (typeof value === "string") return value;
  if (Array.isArray(value)) return value.map(textOf).join("\n");
  if (value && typeof value === "object") {
    if (typeof value.text === "string") return value.text;
    if (typeof value.content === "string") return value.content;
    if (Array.isArray(value.content)) return textOf(value.content);
  }
  return "";
}
function sse(chunks) {
  return `${chunks.map((chunk) => `data: ${JSON.stringify(chunk)}\n\n`).join("")}data: [DONE]\n\n`;
}
function chunk(extra) {
  return { id: "chatcmpl-busyholm-scenes", object: "chat.completion.chunk", created: 1780000000, model: "test-model", ...extra };
}
function completion(text) {
  return sse([
    chunk({ choices: [{ index: 0, delta: { role: "assistant" }, finish_reason: null }], usage: null }),
    chunk({ choices: [{ index: 0, delta: { content: text }, finish_reason: null }], usage: null }),
    chunk({ choices: [{ index: 0, delta: {}, finish_reason: "stop" }], usage: null }),
    chunk({ choices: [], usage: { prompt_tokens: 8, completion_tokens: 2, total_tokens: 10 } }),
  ]);
}

const llm = createServer(async (req, res) => {
  try {
    const url = new URL(req.url, "http://127.0.0.1");
    if (req.method !== "POST" || url.pathname !== "/v1/chat/completions") {
      res.writeHead(404).end("not found");
      return;
    }
    const body = JSON.parse(await readBody(req) || "{}");
    const messages = Array.isArray(body.messages) ? body.messages : [];
    const latestUserText = messages.filter((m) => m && m.role === "user").map((m) => textOf(m.content)).at(-1) ?? "";
    res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
    if (latestUserText.includes("BH_SLOW_TURN")) {
      const timer = setInterval(() => res.write(": waiting\n\n"), 250);
      const bound = setTimeout(() => {
        clearInterval(timer);
        res.end(completion("Busyholm scenario answer"));
      }, 8000);
      req.on("close", () => {
        clearInterval(timer);
        clearTimeout(bound);
        res.end();
      });
    } else {
      res.end(completion("Busyholm scenario answer"));
    }
  } catch (error) {
    res.writeHead(500).end(String(error));
  }
});
const llmPort = await listen(llm);

const digestLabels = new Map();
const labelCounts = new Map();
function labelDigest(kind, digest) {
  if (!digest) return null;
  if (!digestLabels.has(digest)) {
    const n = (labelCounts.get(kind) ?? 0) + 1;
    labelCounts.set(kind, n);
    digestLabels.set(digest, `${kind}${n}`);
  }
  return digestLabels.get(digest);
}
function noteId(kind, id, wanted) {
  if (typeof id === "string" && id) digestLabels.set(sha(id), wanted);
}

const posts = [];
const meterPosts = [];
let currentScenario = "setup";
function recordPost(url, req, raw) {
  let body = null;
  try { body = JSON.parse(raw); } catch { body = null; }
  const row = {
    at: Date.now(),
    scenario: currentScenario,
    path: url.pathname.replace(/^\/e\/[^/]+$/, "/e/<secret>"),
    type: body?.type ?? null,
    sid: labelDigest("session", body?.sid),
    psid: labelDigest("session", body?.psid),
    rid: labelDigest("request", body?.rid),
    hasToken: typeof req.headers["x-busyholm-token"] === "string",
    body,
  };
  if (typeof row.type === "string" && row.type.startsWith("scan.")) meterPosts.push(row);
  else posts.push(row);
}

let receiver = null;
let receiverPort = null;
let receiverOnline = false;
async function startReceiver() {
  if (receiverOnline) return receiverPort;
  receiver = createServer(async (req, res) => {
    const url = new URL(req.url, "http://127.0.0.1");
    if (req.method !== "POST" || !url.pathname.startsWith("/e/")) {
      res.writeHead(404).end();
      return;
    }
    recordPost(url, req, await readBody(req));
    res.writeHead(204).end();
  });
  receiverPort = await listen(receiver);
  baseEnv.BUSYHOLM_SCAN_METER_URL = `http://127.0.0.1:${receiverPort}/e/scan_meter_secret`;
  const runtime = {
    v: 1,
    port: receiverPort,
    secret: ["runtime", "secret", "proof"].join("_"),
    token: ["runtime", "token", "proof"].join("_"),
  };
  writeFileSync(runtimeFile, JSON.stringify(runtime), { mode: 0o600 });
  receiverOnline = true;
  return receiverPort;
}
async function stopReceiver() {
  if (!receiverOnline) return;
  try { rmSync(runtimeFile); } catch { /* already absent */ }
  receiverOnline = false;
  const closing = receiver;
  receiver = null;
  receiverPort = null;
  if (closing) {
    closing.closeAllConnections?.();
    await new Promise((done) => closing.close(() => done()));
  }
}

const providerConfig = {
  update: "disable",
  model: "test/test-model",
  permissions: [
    { action: "shell", resource: "*", effect: "allow" },
    { action: "busyholm-proof-action", resource: "*", effect: "ask" },
    { action: "busyholm-proof-action-two", resource: "*", effect: "ask" },
  ],
  providers: {
    test: {
      name: "Test",
      package: "aisdk:@ai-sdk/openai-compatible",
      settings: { apiKey, baseURL: `http://127.0.0.1:${llmPort}/v1` },
      models: {
        "test-model": {
          name: "Test Model",
          capabilities: { tools: true, input: ["text"], output: ["text"] },
          cost: { input: 0, output: 0 },
          limit: { context: 100000, output: 10000 },
        },
      },
    },
  },
};
writeFileSync(join(config, "opencode.json"), JSON.stringify(providerConfig, null, 2));

const baseEnv = {
  PATH: process.env.PATH,
  HOME: home,
  USERPROFILE: home,
  TMPDIR: tmpdir(),
  OPENCODE_TEST_HOME: root,
  OPENCODE_CONFIG_DIR: config,
  OPENCODE_DB: join(root, "opencode.db"),
  OPENCODE_DISABLE_AUTOUPDATE: "true",
  OPENCODE_DISABLE_MODELS_FETCH: "true",
  OPENCODE_MODELS_PATH: join(root, "models.json"),
  OPENCODE_FLAGS: "-full_codemode",
  BUSYHOLM_RUNTIME_FILE: runtimeFile,
  BUSYHOLM_SCAN_METER_FILE: join(root, "scan-meter.log"),
  XDG_CACHE_HOME: join(root, "cache"),
  XDG_CONFIG_HOME: join(root, "xdg-config"),
  XDG_DATA_HOME: join(root, "data"),
  XDG_STATE_HOME: join(root, "state"),
};

const events = [];
const apiFacts = [];
const harnessErrors = [];
let child = null;
let serverUrl = null;
let serverPassword = null;
let generation = 0;
let childExit = null;

function authFor(password) {
  return `Basic ${Buffer.from(`opencode:${password}`).toString("base64")}`;
}
async function recordEvents(gen, password) {
  const controller = new AbortController();
  const auth = authFor(password);
  const stop = () => controller.abort();
  if (gen === generation) eventStoppers.set(gen, stop);
  try {
    const response = await fetch(`${serverUrl}/api/event`, { headers: { authorization: auth }, signal: controller.signal });
    if (!response.ok || !response.body) throw new Error(`event stream failed: HTTP ${response.status}`);
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let pending = "";
    for (;;) {
      const { done, value } = await reader.read().catch(() => ({ done: true, value: undefined }));
      if (done) break;
      pending += decoder.decode(value, { stream: true });
      const frames = pending.split("\n\n");
      pending = frames.pop() ?? "";
      for (const frame of frames) {
        const data = frame.split("\n").filter((line) => line.startsWith("data:")).map((line) => line.slice(5).trimStart()).join("\n");
        if (!data) continue;
        try {
          const event = JSON.parse(data);
          events.push({ at: Date.now(), scenario: currentScenario, generation: gen, ...slimEvent(event), rawKeys: Object.keys(event.data ?? {}).sort() });
        } catch { /* only JSON events matter */ }
      }
    }
  } catch (error) {
    if (!controller.signal.aborted) events.push({ at: Date.now(), scenario: currentScenario, generation: gen, type: "harness.event-stream-error", message: String(error).slice(0, 160) });
  } finally {
    eventStoppers.delete(gen);
  }
}
const eventStoppers = new Map();

function slimEvent(event) {
  const d = event.data && typeof event.data === "object" ? event.data : {};
  const out = { type: event.type ?? null };
  if (typeof d.sessionID === "string") out.session = labelDigest("session", sha(d.sessionID));
  if (typeof d.parentID === "string") out.parent = labelDigest("session", sha(d.parentID));
  if (typeof d.requestID === "string") out.request = labelDigest("request", sha(d.requestID));
  if (typeof d.id === "string") {
    if (d.id.startsWith("per_") || d.id.startsWith("frm_")) out.request = labelDigest("request", sha(d.id));
    else if (d.id.startsWith("ses_")) out.session = labelDigest("session", sha(d.id));
  }
  if (d.form && typeof d.form === "object") {
    out.request = labelDigest("request", sha(d.form.id));
    out.session = labelDigest("session", sha(d.form.sessionID));
    out.formKeys = Object.keys(d.form).sort();
  }
  if (typeof d.reply === "string") out.reply = d.reply;
  if (typeof d.action === "string") out.action = d.action;
  if (Array.isArray(d.resources)) out.resourceCount = d.resources.length;
  if (d.error && typeof d.error === "object") out.errorKeys = Object.keys(d.error).sort();
  return out;
}

async function startOpenCode(password) {
  generation += 1;
  serverPassword = password;
  const env = { ...baseEnv, OPENCODE_PASSWORD: password };
  child = spawn(opencodeBin, ["serve", "--hostname", "127.0.0.1", "--port", "0"], {
    cwd: project,
    env,
    stdio: ["ignore", "pipe", "pipe"],
  });
  childExit = new Promise((done) => child.once("exit", (code, signal) => done({ code, signal })));
  let stdout = "";
  let stderr = "";
  child.stdout.setEncoding("utf8");
  child.stderr.setEncoding("utf8");
  child.stderr.on("data", (part) => { stderr += part; });
  serverUrl = await new Promise((done, fail) => {
    const timer = setTimeout(() => fail(new Error(`OpenCode did not listen within 30 seconds\n${stderr}`)), 30000);
    child.stdout.on("data", (part) => {
      stdout += part;
      const match = /server listening on (http:\/\/[^\s]+)/.exec(stdout);
      if (match) {
        clearTimeout(timer);
        done(match[1]);
      }
    });
    child.once("exit", (code) => {
      clearTimeout(timer);
      fail(new Error(`OpenCode exited before listening (${code})\n${stderr}\n${stdout}`));
    });
  });
  recordEvents(generation, password).catch((error) => harnessErrors.push(String(error)));
  return { generation, url: serverUrl };
}
async function stopOpenCode() {
  const gen = generation;
  if (child && child.exitCode === null) child.kill("SIGTERM");
  const outcome = await Promise.race([
    childExit ?? sleep(1).then(() => null),
    sleep(5000).then(() => "timeout"),
  ]);
  if (outcome === "timeout" && child && child.exitCode === null) {
    child.kill("SIGKILL");
    await childExit;
  }
  eventStoppers.get(gen)?.();
  const stopped = child;
  child = null;
  serverUrl = null;
  await sleep(1200);
  return { generation: gen, outcome, pid: stopped?.pid ?? null };
}

async function killOpenCodeHard() {
  const gen = generation;
  const pid = child?.pid ?? null;
  if (child && child.exitCode === null) child.kill("SIGKILL");
  const outcome = await Promise.race([
    childExit ?? sleep(1).then(() => null),
    sleep(5000).then(() => "timeout"),
  ]);
  eventStoppers.get(gen)?.();
  child = null;
  serverUrl = null;
  await sleep(1200);
  return { generation: gen, outcome, pid };
}

async function startSecondOpenCode(password) {
  const env = { ...baseEnv, OPENCODE_PASSWORD: password };
  const proc = spawn(opencodeBin, ["serve", "--hostname", "127.0.0.1", "--port", "0"], {
    cwd: project,
    env,
    stdio: ["ignore", "pipe", "pipe"],
  });
  const exited = new Promise((done) => proc.once("exit", (code, signal) => done({ code, signal })));
  let stdout = "";
  let stderr = "";
  proc.stdout.setEncoding("utf8");
  proc.stderr.setEncoding("utf8");
  proc.stdout.on("data", (part) => { stdout += part; });
  proc.stderr.on("data", (part) => { stderr += part; });
  const url = await new Promise((done, fail) => {
    const timer = setTimeout(() => fail(new Error(`second OpenCode did not listen within 30 seconds\n${stderr}`)), 30000);
    proc.stdout.on("data", () => {
      const match = /server listening on (http:\/\/[^\s]+)/.exec(stdout);
      if (match) {
        clearTimeout(timer);
        done(match[1]);
      }
    });
    proc.once("exit", (code) => {
      clearTimeout(timer);
      fail(new Error(`second OpenCode exited before listening (${code})\n${stderr}\n${stdout}`));
    });
  });
  return {
    proc,
    url,
    password,
    pid: proc.pid,
    async stop() {
      if (proc.exitCode === null) proc.kill("SIGTERM");
      const outcome = await Promise.race([exited, sleep(5000).then(() => "timeout")]);
      if (outcome === "timeout" && proc.exitCode === null) {
        proc.kill("SIGKILL");
        await exited;
      }
      return outcome;
    },
  };
}

async function apiAt(instance, method, path, body, timeoutMs = 12000) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const response = await fetch(`${instance.url}${path}`, {
      method,
      headers: { authorization: authFor(instance.password), ...(body === undefined ? {} : { "content-type": "application/json" }) },
      body: body === undefined ? undefined : JSON.stringify(body),
      signal: controller.signal,
    });
    const text = await response.text();
    let json = null;
    try { json = text ? JSON.parse(text) : null; } catch { json = { unparsed: text.slice(0, 200) }; }
    return { status: response.status, json, text };
  } catch (error) {
    return { status: -1, json: null, text: String(error).slice(0, 240) };
  } finally {
    clearTimeout(timer);
  }
}

async function apiRaw(method, path, body, timeoutMs = 12000) {
  if (!serverUrl) return { status: 0, json: null, text: "server not running" };
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const response = await fetch(`${serverUrl}${path}`, {
      method,
      headers: { authorization: authFor(serverPassword), ...(body === undefined ? {} : { "content-type": "application/json" }) },
      body: body === undefined ? undefined : JSON.stringify(body),
      signal: controller.signal,
    });
    const text = await response.text();
    let json = null;
    try { json = text ? JSON.parse(text) : null; } catch { json = { unparsed: text.slice(0, 200) }; }
    return { status: response.status, json, text };
  } catch (error) {
    return { status: -1, json: null, text: String(error).slice(0, 240) };
  } finally {
    clearTimeout(timer);
  }
}
async function api(method, path, body, timeoutMs) {
  const result = await apiRaw(method, path, body, timeoutMs);
  if (result.status < 200 || result.status >= 300) throw new Error(`${method} ${path}: HTTP ${result.status}: ${String(result.text).slice(0, 300)}`);
  const json = result.json;
  return json && typeof json === "object" && "data" in json ? json.data : json;
}
function idsIn(value) {
  const rows = Array.isArray(value) ? value : Array.isArray(value?.requests) ? value.requests : Array.isArray(value?.forms) ? value.forms : Array.isArray(value?.data) ? value.data : [];
  return {
    container: Array.isArray(value) ? "array" : value && typeof value === "object" ? Object.keys(value).sort() : typeof value,
    count: rows.length,
    rows: rows.slice(0, 12).map((row) => ({
      keys: row && typeof row === "object" ? Object.keys(row).sort() : [],
      request: labelDigest("request", sha(row?.id ?? row?.requestID ?? "")),
      session: labelDigest("session", sha(row?.sessionID ?? "")),
    })),
  };
}
async function pendingFact(label, sessionIDs = []) {
  const allPermissions = await apiRaw("GET", "/api/permission/request");
  const allForms = await apiRaw("GET", "/api/form");
  const perSession = [];
  for (const sessionID of sessionIDs) {
    perSession.push({
      session: labelDigest("session", sha(sessionID)),
      permission: await apiRaw("GET", `/api/session/${encodeURIComponent(sessionID)}/permission`),
      form: await apiRaw("GET", `/api/session/${encodeURIComponent(sessionID)}/form`),
    });
  }
  const fact = {
    label,
    at: Date.now(),
    scenario: currentScenario,
    generation,
    permissionRequests: { status: allPermissions.status, ...idsIn(allPermissions.json) },
    forms: { status: allForms.status, ...idsIn(allForms.json) },
    perSession: perSession.map((row) => ({
      session: row.session,
      permission: { status: row.permission.status, ...idsIn(row.permission.json) },
      form: { status: row.form.status, ...idsIn(row.form.json) },
    })),
  };
  apiFacts.push(fact);
  return fact;
}

function unwrapSession(value) {
  if (value && typeof value === "object") {
    if (typeof value.id === "string") return value;
    if (value.session && typeof value.session.id === "string") return value.session;
  }
  throw new Error(`session response had no id: ${JSON.stringify(value).slice(0, 300)}`);
}
async function createSession(label, parentID) {
  const session = unwrapSession(await api("POST", "/api/session", {
    title: `Busyholm scenario ${label}`,
    parentID,
    model: { providerID: "test", id: "test-model" },
    location: { directory: project },
  }));
  noteId("session", session.id, label);
  return session.id;
}
async function createPermission(sessionID, label, action = "busyholm-proof-action") {
  const value = await api("POST", `/api/session/${encodeURIComponent(sessionID)}/permission`, {
    action,
    resources: [`${label}-resource`],
    metadata: { reason: `Busyholm scenario ${label}` },
  });
  const id = value?.id ?? value?.request?.id;
  noteId("request", id, label);
  return id;
}
async function createForm(sessionID, label) {
  const value = await api("POST", `/api/session/${encodeURIComponent(sessionID)}/form`, {
    title: `Busyholm scenario ${label}`,
    metadata: { reason: "invented scenario" },
    fields: [{ key: "answer", title: "Proof answer", type: "string" }],
  });
  const id = value?.id ?? value?.form?.id;
  noteId("request", id, label);
  return id;
}
async function replyPermission(sessionID, requestID, decision = "once") {
  return apiRaw("POST", `/api/session/${encodeURIComponent(sessionID)}/permission/${encodeURIComponent(requestID)}/reply`, { decision });
}
async function replyForm(sessionID, requestID) {
  return apiRaw("POST", `/api/session/${encodeURIComponent(sessionID)}/form/${encodeURIComponent(requestID)}/reply`, { answer: { answer: "proof" } });
}
async function prompt(sessionID, text) {
  return apiRaw("POST", `/api/session/${encodeURIComponent(sessionID)}/prompt`, { text });
}

function pluginRow(json) {
  const rows = Array.isArray(json) ? json : Array.isArray(json?.data) ? json.data : [];
  return rows.find((row) => row.id === "busyholm" || row.source?.path?.endsWith("busyholm.js")) ?? null;
}
async function waitPluginActive(timeoutMs = 12000) {
  const deadline = Date.now() + timeoutMs;
  let row = null;
  while (Date.now() < deadline) {
    const listed = await apiRaw("GET", "/api/plugin");
    row = pluginRow(listed.json);
    if (row?.state?.status === "active") return { active: true, row, status: listed.status };
    await sleep(200);
  }
  return { active: false, row, status: 0 };
}

async function waitForEventType(type, timeoutMs = 8000, since = 0) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (events.slice(since).some((event) => event.type === type)) return true;
    await sleep(50);
  }
  return false;
}

function matchingPosts(start, type, requestID) {
  const digest = requestID ? sha(requestID) : null;
  return posts.slice(start).filter((post) => post.type === type && (!digest || post.body?.rid === digest));
}
async function waitForPost(type, requestID, timeoutMs = 8000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (matchingPosts(0, type, requestID).length) return true;
    await sleep(100);
  }
  return false;
}
async function settle(ms = 800) {
  await sleep(ms);
}

function meteredPluginText() {
  const source = readFileSync(pluginPath, "utf8");
  const needle = "async function setup(ctx) {\n";
  const replacement = `async function setup(ctx) {
  const bhMeterUrl = process.env.BUSYHOLM_SCAN_METER_URL;
  if (bhMeterUrl) {
    const bhMeterLocation = digest(str(ctx?.location?.directory) ?? "");
    const bhMeterPost = (kind, tok = 0, session = null) => {
      const body = { v: 1, agent: "opencode", type: "scan." + kind, tok, et: Date.now(), meterPid: process.pid, meterLocation: bhMeterLocation };
      if (session) body.meterSession = digest(session);
      void fetch(bhMeterUrl, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(body),
      }).catch(() => {});
    };
    const bhMeterWrap = (owner, key, kind, receiver) => {
      const original = owner?.[key];
      if (typeof original !== "function") return;
      owner[key] = (...args) => {
        const session = typeof args[0]?.sessionID === "string" ? args[0].sessionID : null;
        bhMeterPost(kind + ".call", 0, session);
        const result = original.apply(receiver ?? owner, args);
        if (result && typeof result.then === "function") {
          result.then((value) => {
            const rows = Array.isArray(value) ? value : Array.isArray(value?.data) ? value.data : [];
            bhMeterPost(kind + ".result", rows.length, session);
          }, () => bhMeterPost(kind + ".error", 0, session));
        }
        return result;
      };
    };
    const bhSession = isObj(ctx?.session) ? Object.create(ctx.session) : ctx?.session;
    if (isObj(ctx?.session?.form)) bhSession.form = Object.create(ctx.session.form);
    const bhPermission = isObj(ctx?.permission) ? Object.create(ctx.permission) : ctx?.permission;
    bhMeterWrap(bhSession, "list", "session.list", ctx.session);
    bhMeterWrap(bhPermission, "list", "permission.list", ctx.permission);
    bhMeterWrap(bhSession?.form, "list", "form.list", ctx?.session?.form);
    const bhInner = ctx;
    ctx = new Proxy(bhInner, {
      get(target, property, receiver) {
        if (property === "session") return bhSession;
        if (property === "permission") return bhPermission;
        return Reflect.get(target, property, receiver);
      },
    });
  }
`;
  if (!source.includes(needle)) throw new Error("meter patch point not found");
  return source.replace(needle, replacement);
}
// A copy of the real plugin whose setup waits before it subscribes. This stretches the
// reload window so the harness can answer inside it on purpose. Everything else is identical.
function delayedSetupPluginText(ms = 2500) {
  const source = readFileSync(pluginPath, "utf8");
  const needle = "async function setup(ctx) {\n";
  if (!source.includes(needle)) throw new Error("delay patch point not found");
  return source.replace(needle, `async function setup(ctx) {\n  await new Promise((resolve) => setTimeout(resolve, ${ms}));\n`);
}

// A copy of the real plugin whose scan pauses inside the round, so answers and deletions can
// be timed into the scan window on purpose. The scan logic itself is unchanged.
function slowScanPluginText(ms = 3000) {
  const source = readFileSync(pluginPath, "utf8");
  const needle = "if (runtime.state.requestEvents !== eventsBefore) continue;";
  if (!source.includes(needle)) throw new Error("slow scan patch point not found");
  return source.replace(needle, `await new Promise((resolve) => setTimeout(resolve, ${ms}));\n        ${needle}`);
}

function readMeterCounts() {
  const counts = { total: 0 };
  for (const post of meterPosts) {
    const match = /^scan\.(session\.list|permission\.list|form\.list)\.call$/.exec(post.type ?? "");
    if (!match) continue;
    counts[match[1]] = (counts[match[1]] ?? 0) + 1;
    counts.total += 1;
  }
  return counts;
}
function meterResultsFor(kind, sessionID) {
  const wanted = sha(sessionID);
  return meterPosts
    .filter((post) => post.type === `scan.${kind}.result` && post.body?.meterSession === wanted)
    .map((post) => ({ at: post.at, rows: post.body?.tok ?? 0, pid: post.body?.meterPid ?? null, location: post.body?.meterLocation ?? null }));
}
function meterLocations() {
  return [...new Map(meterPosts.map((post) => [`${post.body?.meterPid}:${post.body?.meterLocation}`, { pid: post.body?.meterPid ?? null, location: post.body?.meterLocation ?? null }])).values()];
}
async function waitMeterQuiet(quietMs = 1200, timeoutMs = 20000) {
  const deadline = Date.now() + timeoutMs;
  let last = -1;
  let changedAt = Date.now();
  while (Date.now() < deadline) {
    const counts = readMeterCounts();
    if (counts.total !== last) {
      last = counts.total;
      changedAt = Date.now();
    }
    if (last > 0 && Date.now() - changedAt >= quietMs) return counts;
    await sleep(100);
  }
  throw new Error("scan meter did not become quiet");
}

const evidence = {
  opencode: null,
  rootShape: "invented temporary home, config, database, project, model server and receiver",
  scenarios: {},
  apiFacts,
  posts,
  events,
  harnessErrors,
};
function begin(name) {
  currentScenario = name;
  evidence.scenarios[name] ??= { notes: [] };
  evidence.scenarios[name].postStart = posts.length;
  evidence.scenarios[name].eventStart = events.length;
}
function end(name, extra = {}) {
  const row = evidence.scenarios[name] ?? {};
  row.postEnd = posts.length;
  row.eventEnd = events.length;
  row.posts = posts.slice(row.postStart ?? 0).map((post) => ({ type: post.type, sid: post.sid, psid: post.psid, rid: post.rid }));
  row.events = events.slice(row.eventStart ?? 0).map((event) => ({ type: event.type, session: event.session, parent: event.parent, request: event.request, reply: event.reply }));
  Object.assign(row, extra);
  evidence.scenarios[name] = row;
}


function checkEvidence() {
  const rows = evidence.scenarios;
  const has = (name, type, rid) => (rows[name]?.posts ?? []).some((post) => post.type === type && (!rid || post.rid === rid));
  if (rows["plugin-start-after-open"]?.foundPermission !== true) harnessErrors.push("scan did not rediscover the pre-open permission");
  if (rows["plugin-start-after-open"]?.foundForm !== true) harnessErrors.push("scan did not rediscover the pre-open form");
  const restartRows = rows["server-restart-new-password-and-port"];
  const reasked = (restartRows?.afterRestartPosts ?? []).some((post) => post.type === "permission.asked" || post.type === "question.asked");
  if (restartRows?.survivedPermissionCount !== 0 || restartRows?.survivedFormCount !== 0) {
    harnessErrors.push("the restarted server still listed requests of the generation before");
  }
  if (reasked) harnessErrors.push("a dead request was asked again after the server restart");
  // No keyed close is expected here at all: the wait died with the server process, and the app
  // retires the agent itself when that process ends. Nothing may pretend otherwise.
  const hot = rows["plugin-file-hot-reload"]?.hotPosts ?? [];
  if (hot.some((post) => post.type === "session.deleted")) harnessErrors.push("plugin hot reload posted a synthetic session end");
  if (!hot.some((post) => post.type === "permission.asked" && post.rid === "hot-permission")) {
    harnessErrors.push("plugin hot reload did not repost the surviving permission");
  }
  if (!hot.some((post) => post.type === "question.asked" && post.rid === "hot-form")) {
    harnessErrors.push("plugin hot reload did not repost the surviving form");
  }
  const hotAnswers = rows["plugin-file-hot-reload"]?.answerPosts ?? [];
  if (!hotAnswers.some((post) => post.type === "permission.replied" && post.rid === "hot-permission")) {
    harnessErrors.push("answering after the hot reload did not post the keyed permission close");
  }
  const hardRows = rows["server-hard-kill-and-restart"];
  if (hardRows?.closedPermission === true) {
    harnessErrors.push("a close was posted for a request that died with the killed server: impossible memory");
  }
  if ((hardRows?.hardPosts ?? []).some((post) => post.type === "permission.asked")) {
    harnessErrors.push("a dead request was asked again after the hard kill and restart");
  }
  if (hardRows?.hardPluginActive !== true) harnessErrors.push("the plugin did not activate after the hard kill and restart");
  if (rows["two-servers-one-folder"]?.foreignClose !== false) {
    harnessErrors.push("a second live OpenCode server closed or failed to protect the first server's wait");
  }
  const meter = rows["scan-cost-200-sessions"]?.measuredMeter;
  if (rows["scan-cost-200-sessions"]?.sessionsCreated !== 200 || !meter) {
    harnessErrors.push("the 200-session scan-cost proof did not run");
  } else {
    if ((meter.total ?? 0) !== 0) harnessErrors.push(`the OpenCode API was called while nothing scanned: ${meter.total} calls in three minutes`);
    if ((rows["scan-cost-200-sessions"]?.scanCostClosePosts ?? []).length !== 0) harnessErrors.push("the one open scan-cost wait was closed during the measurement");
    if (rows["scan-cost-200-sessions"]?.awayProof?.awayCloseAfterReturn !== true) harnessErrors.push("the close made during the three minutes away was not delivered after return");
  }
  if (rows["plugin-reload-answer-in-window"]?.winCloseSeen !== true) {
    harnessErrors.push("the answer made inside the plugin reload window was never closed");
  }
  if ((rows["plugin-reload-answer-in-window"]?.winCloseCount ?? 0) !== 1) {
    harnessErrors.push("the reload-window close was not posted exactly once");
  }
  if (rows["answer-during-scan"]?.raceCloseSeen !== true) {
    harnessErrors.push("the answer made during a scan was never closed");
  }
  if (rows["answer-during-scan"]?.raceLastAskAfterClose === true) {
    harnessErrors.push("a request was asked again after its close: a raced scan round was applied");
  }
  const delStatus = rows["session-deleted-during-scan"]?.deleteResult?.status;
  if (delStatus && delStatus < 300 && rows["session-deleted-during-scan"]?.delCloseSeen !== true) {
    harnessErrors.push("the open wait of a session deleted during a scan was never closed");
  }
}

async function main() {
  const versionProbe = spawnSync(opencodeBin, ["--version"], { encoding: "utf8", timeout: 5000 });
  evidence.opencode = String(versionProbe.stdout || versionProbe.stderr || "").trim().split(/\s+/).at(-1) ?? null;
  await startReceiver();
  await startOpenCode(["oc2", "scene", "one"].join("-"));

  begin("plugin-start-after-open");
  // Agent definitions arrive shortly after the server socket. A permission made before them is
  // denied rather than left pending, so wait for the invented server's first load first.
  const sessionBootEvents = events.length;
  const preSession = await createSession("pre-plugin-session");
  // The first permission request lazily loads agent definitions and is denied before they arrive.
  // Use it only as a warmup, then make the real pre-plugin request after the load event.
  const warmupPermission = await createPermission(preSession, "warmup-permission", "busyholm-proof-warmup");
  await waitForEventType("agent.updated", 10000, sessionBootEvents);
  if (warmupPermission) await replyPermission(preSession, warmupPermission);
  await settle(300);
  const prePermission = await createPermission(preSession, "pre-plugin-permission");
  const preForm = await createForm(preSession, "pre-plugin-form");
  await pendingFact("before-plugin-add", [preSession]);
  copyFileSync(pluginPath, join(config, "plugins", "busyholm.js"));
  const activation = await waitPluginActive();
  const foundPermission = await waitForPost("permission.asked", prePermission, 8000);
  const foundForm = await waitForPost("question.asked", preForm, 8000);
  const startIndex = evidence.scenarios["plugin-start-after-open"].postStart ?? 0;
  const discoveredAtStart = posts.slice(startIndex).map((post) => ({ type: post.type, rid: post.rid }));
  end("plugin-start-after-open", {
    activation: activation.active,
    foundPermission,
    foundForm,
    discoveredAtStart,
    note: "the permission and form were open before the plugin file was added",
  });
  await replyPermission(preSession, prePermission);
  await replyForm(preSession, preForm);
  await settle(1200);

  begin("busyholm-offline-and-first-start");
  const closedSession = await createSession("closed-session");
  const closedPermission = await createPermission(closedSession, "closed-permission");
  const closedForm = await createForm(closedSession, "closed-form");
  const askedClosedPermission = await waitForPost("permission.asked", closedPermission, 8000);
  const askedClosedForm = await waitForPost("question.asked", closedForm, 8000);
  await stopReceiver();
  const offlineStart = posts.length;
  await replyPermission(closedSession, closedPermission);
  await replyForm(closedSession, closedForm);
  const firstSession = await createSession("first-session");
  const firstPermission = await createPermission(firstSession, "first-permission", "busyholm-proof-action-two");
  const firstForm = await createForm(firstSession, "first-form");
  await sleep(31000);
  await startReceiver();
  const restartIndex = posts.length;
  const receiverBackAt = Date.now();
  // The light timer only re-reads the runtime file, backing off from 5 s to 60 s, so recovery
  // can take up to about a minute after the receiver is back. Poll for it honestly.
  const closeRecoveredAt = await (async () => {
    const deadline = Date.now() + 95000;
    while (Date.now() < deadline) {
      if (posts.slice(restartIndex).some((post) => post.type === "permission.replied" && post.body?.rid === sha(closedPermission))) return Date.now();
      await sleep(500);
    }
    return null;
  })();
  const scanRediscoveredAt = await (async () => {
    const deadline = Date.now() + 30000;
    while (Date.now() < deadline) {
      if (posts.slice(restartIndex).some((post) => post.type === "permission.asked" && post.body?.rid === sha(firstPermission))) return Date.now();
      await sleep(500);
    }
    return null;
  })();
  const recoveredBeforeActivity = posts.slice(restartIndex).map((post) => ({ type: post.type, rid: post.rid }));
  await prompt(firstSession, "BH_FIRST_START_ACTIVITY");
  await sleep(6000);
  const afterActivity = posts.slice(restartIndex).map((post) => ({ type: post.type, rid: post.rid }));
  end("busyholm-offline-and-first-start", {
    askedBeforeClose: { permission: askedClosedPermission, form: askedClosedForm },
    offlineQueuedPosts: posts.slice(offlineStart, restartIndex).length,
    recoveredBeforeActivity,
    afterActivity,
    closeRecoveryMs: closeRecoveredAt ? closeRecoveredAt - receiverBackAt : null,
    scanRediscoveryMs: scanRediscoveredAt ? scanRediscoveredAt - receiverBackAt : null,
    note: "receiver was absent for 31 seconds, longer than the plugin pending-post age limit",
  });

  begin("two-open-requests");
  const multiSession = await createSession("multi-session");
  const multiP1 = await createPermission(multiSession, "multi-permission-one");
  const multiP2 = await createPermission(multiSession, "multi-permission-two", "busyholm-proof-action-two").catch((error) => {
    evidence.scenarios["two-open-requests"].notes.push(`second permission failed: ${String(error).slice(0, 160)}`);
    return null;
  });
  const multiF1 = await createForm(multiSession, "multi-form-one");
  const multiF2 = await createForm(multiSession, "multi-form-two");
  await settle(2500);
  const beforeAnswers = posts.slice(evidence.scenarios["two-open-requests"].postStart).map((post) => ({ type: post.type, rid: post.rid }));
  if (multiP2) await replyPermission(multiSession, multiP2);
  await replyForm(multiSession, multiF2);
  await settle(1500);
  const newerAnswers = posts.slice(evidence.scenarios["two-open-requests"].postStart).map((post) => ({ type: post.type, rid: post.rid }));
  if (multiP1) await replyPermission(multiSession, multiP1);
  await replyForm(multiSession, multiF1);
  await settle(1500);
  end("two-open-requests", { beforeAnswers, newerAnswers });

  begin("child-request-and-other-client-answer");
  const parentSession = await createSession("parent-session");
  const childSession = await createSession("child-session", parentSession);
  const childPermission = await createPermission(childSession, "child-permission");
  await settle(1800);
  const childAsk = posts.slice(evidence.scenarios["child-request-and-other-client-answer"].postStart).find((post) => post.type === "permission.asked" && post.body?.rid === sha(childPermission));
  await prompt(parentSession, "BH_PARENT_CONTINUES");
  await sleep(4500);
  const parentWhileChildOpen = posts.slice(evidence.scenarios["child-request-and-other-client-answer"].postStart).map((post) => ({ type: post.type, sid: post.sid, psid: post.psid, rid: post.rid }));
  await replyPermission(childSession, childPermission);
  await settle(1500);
  end("child-request-and-other-client-answer", {
    childAsk: childAsk ? { sid: childAsk.sid, psid: childAsk.psid, rid: childAsk.rid } : null,
    parentWhileChildOpen,
    answerClient: "the answer was made through the server API while the plugin event stream was a separate subscriber",
  });

  begin("server-restart-new-password-and-port");
  const restartSession = await createSession("restart-session");
  const restartPermission = await createPermission(restartSession, "restart-permission");
  const restartForm = await createForm(restartSession, "restart-form");
  await settle(2200);
  await pendingFact("before-stop", [restartSession]);
  const stopped = await stopOpenCode();
  const stopIndex = posts.length;
  await startOpenCode(["oc2", "scene", "two"].join("-"));
  await settle(5000);
  await pendingFact("after-restart", [restartSession]);
  await sleep(5000);
  const afterRestartPosts = posts.slice(stopIndex).map((post) => ({ type: post.type, sid: post.sid, rid: post.rid }));
  const survived = apiFacts.at(-1);
  end("server-restart-new-password-and-port", {
    stopped,
    afterRestartPosts,
    survivedPermissionCount: survived?.permissionRequests?.count ?? null,
    survivedFormCount: survived?.forms?.count ?? null,
  });
  if ((survived?.permissionRequests?.count ?? 0) > 0) await replyPermission(restartSession, restartPermission);
  if ((survived?.forms?.count ?? 0) > 0) await replyForm(restartSession, restartForm);
  await settle(1200);

  begin("plugin-file-hot-reload");
  const hotSession = await createSession("hot-session");
  const hotPermission = await createPermission(hotSession, "hot-permission");
  const hotForm = await createForm(hotSession, "hot-form");
  await settle(2000);
  const pluginBefore = await apiRaw("GET", "/api/plugin");
  const hotIndex = posts.length;
  appendFileSync(join(config, "plugins", "busyholm.js"), "\n// busyholm hot reload probe\n");
  let pluginAfter = null;
  const deadline = Date.now() + 12000;
  while (Date.now() < deadline) {
    await sleep(500);
    pluginAfter = await apiRaw("GET", "/api/plugin");
    if (posts.slice(hotIndex).some((post) => post.type === "session.deleted" || post.type === "session.created")) break;
  }
  await sleep(1500);
  const hotPosts = posts.slice(hotIndex).map((post) => ({ type: post.type, sid: post.sid, rid: post.rid }));
  await pendingFact("after-hot-reload", [hotSession]);
  const hotFact = apiFacts.at(-1);
  end("plugin-file-hot-reload", {
    pluginBeforeStatus: pluginBefore.status,
    pluginAfterStatus: pluginAfter?.status ?? null,
    pluginBefore: pluginRow(pluginBefore.json)?.state ?? null,
    pluginAfter: pluginRow(pluginAfter?.json)?.state ?? null,
    hotPosts,
    survivedPermissionCount: hotFact?.permissionRequests?.count ?? null,
    survivedFormCount: hotFact?.forms?.count ?? null,
    note: "the only file change was an added comment in the invented config copy",
  });
  const hotAnswerIndex = posts.length;
  await replyPermission(hotSession, hotPermission);
  await replyForm(hotSession, hotForm);
  await settle(1500);
  evidence.scenarios["plugin-file-hot-reload"].answerPosts = posts.slice(hotAnswerIndex).map((post) => ({ type: post.type, sid: post.sid, rid: post.rid }));

  begin("plugin-reload-answer-in-window");
  // The plugin copy is the real file with a delayed setup, so the reload window is wide
  // enough to answer inside it on purpose. Nothing else about the plugin changes.
  const winSession = await createSession("reload-window-session");
  const winPermission = await createPermission(winSession, "reload-window-permission");
  const winAskSeen = await waitForPost("permission.asked", winPermission, 8000);
  await settle(1500);
  const winIndex = posts.length;
  writeFileSync(join(config, "plugins", "busyholm.js"), delayedSetupPluginText(2500));
  await sleep(600);
  const winAnsweredAt = Date.now();
  await replyPermission(winSession, winPermission);
  const winCloseSeen = await waitForPost("permission.replied", winPermission, 15000);
  const winReasked = posts.slice(winIndex).some((post) => post.type === "permission.asked" && post.body?.rid === sha(winPermission) && post.at > winAnsweredAt);
  const winCloseCount = posts.slice(winIndex).filter((post) => post.type === "permission.replied" && post.body?.rid === sha(winPermission)).length;
  await pendingFact("after-reload-window", [winSession]);
  end("plugin-reload-answer-in-window", {
    winAskSeen,
    winCloseSeen,
    winReasked,
    winCloseCount,
    windowPosts: posts.slice(winIndex).map((post) => ({ type: post.type, sid: post.sid, rid: post.rid })),
    note: "the answer was made about half a second after the plugin file was replaced, inside the delayed setup of the next instance; the close must come from the memory the instance before handed over",
  });
  // Back to the unmodified plugin for the scenarios after this one.
  copyFileSync(pluginPath, join(config, "plugins", "busyholm.js"));
  await sleep(2500);

  begin("two-servers-one-folder");
  const sharedSession = await createSession("shared-folder-session");
  const sharedPermission = await createPermission(sharedSession, "shared-folder-permission");
  const sharedAskSeen = await waitForPost("permission.asked", sharedPermission, 8000);
  await settle(2000);
  const secondIndex = posts.length;
  let second = null;
  let secondError = null;
  let secondPluginActive = false;
  try {
    second = await startSecondOpenCode(["oc2", "scene", "second"].join("-"));
    const deadline = Date.now() + 10000;
    while (Date.now() < deadline && !secondPluginActive) {
      const listed = await apiAt(second, "GET", "/api/plugin");
      secondPluginActive = pluginRow(listed.json)?.state?.status === "active";
      if (!secondPluginActive) await sleep(250);
    }
    await sleep(8000);
  } catch (error) {
    secondError = String(error).slice(0, 300);
  }
  const foreignClosePosts = posts.slice(secondIndex).filter((post) => post.type === "permission.replied" && post.body?.rid === sha(sharedPermission)).map((post) => ({ type: post.type, rid: post.rid }));
  const foreignClose = foreignClosePosts.length > 0;
  if (second) await second.stop();
  end("two-servers-one-folder", {
    sharedAskSeen,
    secondStarted: second !== null,
    secondPluginActive,
    secondError,
    foreignClose,
    foreignClosePosts,
    note: "both invented servers used the same project, config, database and plugin storage; the first server stayed alive while the second started",
  });

  begin("server-hard-kill-and-restart");
  const hardSession = await createSession("hard-kill-session");
  const hardPermission = await createPermission(hardSession, "hard-kill-permission");
  const hardAskSeen = await waitForPost("permission.asked", hardPermission, 8000);
  await settle(2000);
  await pendingFact("before-hard-kill", [hardSession]);
  const killed = await killOpenCodeHard();
  const hardIndex = posts.length;
  const hardEventIndex = events.length;
  await startOpenCode(["oc2", "scene", "after-kill"].join("-"));
  // Polling the plugin API is intentional: OpenCode 2.6.7 project activation did not advance during a passive event wait in this harness,
  // so the proof polls instead of sleeping until a fixed timeout.
  const hardPlugin = await waitPluginActive(90000);
  const hardProjectSeen = await waitForEventType("project.updated", 1000, hardEventIndex);
  const hardClosedPermission = hardPlugin.active ? await waitForPost("permission.replied", hardPermission, 12000) : false;
  await pendingFact("after-hard-kill-restart", [hardSession]);
  const hardPosts = posts.slice(hardIndex).map((post) => ({ type: post.type, sid: post.sid, rid: post.rid }));
  end("server-hard-kill-and-restart", {
    hardAskSeen,
    killed,
    hardProjectSeen,
    hardPluginActive: hardPlugin.active,
    hardPluginStatus: hardPlugin.status,
    closedPermission: hardClosedPermission,
    hardPosts,
    note: "the first server was killed with SIGKILL, not shut down gracefully; OpenCode activates its project lazily after a hard kill, so the harness polls the plugin API before timing the plugin",
  });

  begin("answer-during-scan");
  // The plugin copy is the real file with a pause inside the scan round, so the answer can be
  // timed into the scan window on purpose. The scan logic itself is unchanged.
  const raceSession = await createSession("scan-race-session");
  const racePermission = await createPermission(raceSession, "scan-race-permission");
  const raceAskSeen = await waitForPost("permission.asked", racePermission, 8000);
  await settle(1500);
  const raceIndex = posts.length;
  writeFileSync(join(config, "plugins", "busyholm.js"), slowScanPluginText(3000));
  await sleep(1000);
  await replyPermission(raceSession, racePermission);
  const raceCloseSeen = await waitForPost("permission.replied", racePermission, 15000);
  await sleep(4500);
  const racePosts = posts.slice(raceIndex).map((post) => ({ type: post.type, sid: post.sid, rid: post.rid }));
  const raceCloseCount = posts.slice(raceIndex).filter((post) => post.type === "permission.replied" && post.body?.rid === sha(racePermission)).length;
  const raceLastAskAfterClose = (() => {
    const closes = posts.slice(raceIndex).filter((post) => post.type === "permission.replied" && post.body?.rid === sha(racePermission));
    if (!closes.length) return null;
    const firstCloseAt = closes[0].at;
    return posts.slice(raceIndex).some((post) => post.type === "permission.asked" && post.body?.rid === sha(racePermission) && post.at > firstCloseAt);
  })();
  end("answer-during-scan", {
    raceAskSeen,
    raceCloseSeen,
    raceCloseCount,
    raceLastAskAfterClose,
    racePosts,
    note: "the answer was sent about one second after the plugin file was replaced, inside the slowed scan round of the next instance",
  });

  begin("session-deleted-during-scan");
  const delSession = await createSession("scan-delete-session");
  const delPermission = await createPermission(delSession, "scan-delete-permission");
  const delAskSeen = await waitForPost("permission.asked", delPermission, 8000);
  await settle(1500);
  const delIndex = posts.length;
  writeFileSync(join(config, "plugins", "busyholm.js"), slowScanPluginText(3000));
  await sleep(1000);
  let deleteResult = null;
  try {
    const res = await apiRaw("DELETE", `/api/session/${delSession}`);
    deleteResult = { status: res.status };
  } catch (error) {
    deleteResult = { error: String(error).slice(0, 160) };
  }
  const delCloseSeen = await waitForPost("permission.replied", delPermission, 15000);
  const delSessionEndSeen = await waitForEventType("session.deleted", 8000, delIndex);
  await sleep(4500);
  const delPosts = posts.slice(delIndex).map((post) => ({ type: post.type, sid: post.sid, rid: post.rid }));
  const delReasked = posts.slice(delIndex).some((post) => post.type === "permission.asked" && post.body?.rid === sha(delPermission));
  end("session-deleted-during-scan", {
    delAskSeen,
    deleteResult,
    delCloseSeen,
    delSessionEndSeen,
    delReasked,
    delPosts,
    note: "the session was deleted about one second after the plugin file was replaced, inside the slowed scan round of the next instance",
  });
  // Back to the unmodified plugin for the measurement.
  copyFileSync(pluginPath, join(config, "plugins", "busyholm.js"));
  await sleep(2500);

  begin("scan-cost-200-sessions");
  const scanSessions = [];
  for (let batch = 0; batch < 20; batch += 1) {
    const made = await Promise.all(Array.from({ length: 10 }, (_, n) => createSession(`scan-session-${batch * 10 + n}`)));
    scanSessions.push(...made);
  }
  const meterPermission = await createPermission(scanSessions[0], "scan-cost-permission");
  const meterAskSeen = await waitForPost("permission.asked", meterPermission, 8000);
  await pendingFact("before-scan-cost-reload", [scanSessions[0]]);
  const scanCostPostIndex = posts.length;
  const scanCostMeterIndex = meterPosts.length;
  writeFileSync(join(config, "plugins", "busyholm.js"), meteredPluginText());
  let initialMeter = null;
  let baselineMeter = null;
  let meterError = null;
  const awayProof = { receiverDownAt: null, receiverBackAt: null, awayPermission: null, awayCloseAfterReturn: null, awayAskAfterReturn: null, closeRecoveryMs: null, scanRediscoveryMs: null };
  try {
    initialMeter = await waitMeterQuiet(1500, 90000);
    baselineMeter = readMeterCounts();
    // The ask is delivered before Busyholm goes away; the answer happens while it is away.
    // The three measurement minutes are the three minutes away: the meter proves the OpenCode
    // API is not called at all meanwhile, even though waits stay open the whole time.
    const awaySession = scanSessions[1];
    const awayPermission = await createPermission(awaySession, "scan-cost-away-permission");
    awayProof.awayPermission = awayPermission;
    awayProof.askDeliveredBeforeAway = awayPermission ? await waitForPost("permission.asked", awayPermission, 8000) : false;
    await stopReceiver();
    awayProof.receiverDownAt = Date.now();
    await sleep(90000);
    if (awayPermission) await replyPermission(awaySession, awayPermission);
    await sleep(90000);
  } catch (error) {
    meterError = String(error).slice(0, 300);
  }
  const rawMeter = readMeterCounts();
  await startReceiver();
  awayProof.receiverBackAt = Date.now();
  // Recovery: the undelivered close comes first, then the scan's asks, inside the light
  // timer's backoff. Poll for both, up to about a minute and a half.
  {
    const deadline = Date.now() + 95000;
    while (Date.now() < deadline && !awayProof.awayCloseAfterReturn) {
      const sinceReturn = posts.slice(scanCostPostIndex);
      if (awayProof.awayPermission && sinceReturn.some((post) => post.type === "permission.replied" && post.body?.rid === sha(awayProof.awayPermission) && post.at >= awayProof.receiverBackAt)) {
        awayProof.awayCloseAfterReturn = true;
        awayProof.closeRecoveryMs = Date.now() - awayProof.receiverBackAt;
      }
      await sleep(500);
    }
  }
  await pendingFact("after-scan-cost-measurement", [scanSessions[0]]);
  const measuredMeter = { total: 0 };
  for (const kind of new Set([...Object.keys(rawMeter), ...Object.keys(baselineMeter ?? { total: 0 })])) {
    if (kind === "total") continue;
    const count = (rawMeter[kind] ?? 0) - (baselineMeter?.[kind] ?? 0);
    if (count > 0) {
      measuredMeter[kind] = count;
      measuredMeter.total += count;
    }
  }
  const scanCostClosePosts = posts.slice(scanCostPostIndex).filter((post) => post.type === "permission.replied" && post.body?.rid === sha(meterPermission)).map((post) => ({ type: post.type, rid: post.rid, at: post.at }));
  end("scan-cost-200-sessions", {
    sessionsCreated: scanSessions.length,
    meterAskSeen,
    scanCostClosePosts,
    initialMeter,
    baselineMeter,
    rawMeter,
    measuredMeter,
    scanPermissionResults: meterResultsFor("permission.list", scanSessions[0]),
    scanFormResults: meterResultsFor("form.list", scanSessions[0]),
    meterLocations: meterLocations(),
    meterError,
    awayProof,
    note: "the meter is an additive wrapper in the invented plugin copy; it posts additive scan.* meter events for ctx.session.list, ctx.permission.list and ctx.session.form.list calls. The receiver was down for the whole three minutes of measurement.",
  });

  begin("normal-quit-with-open-request");
  const quitSession = await createSession("normal-quit-session");
  const quitPermission = await createPermission(quitSession, "normal-quit-permission");
  const quitAskSeen = await waitForPost("permission.asked", quitPermission, 8000);
  await settle(1500);
  const quitIndex = posts.length;
  const quitEventIndex = events.length;
  const quitAt = Date.now();
  const quitStopped = await stopOpenCode();
  await sleep(6000);
  const quitPosts = posts.slice(quitIndex).map((post) => ({ type: post.type, sid: post.sid, rid: post.rid }));
  const quitEvents = events.slice(quitEventIndex).map((event) => ({ type: event.type }));
  end("normal-quit-with-open-request", {
    quitAskSeen,
    stopped: quitStopped,
    quitPosts,
    quitEvents,
    note: "a graceful quit is recorded exactly as it is: whatever the app shows afterwards is decided by the collector, which sees the process end. No synthetic close is posted by the plugin.",
    quitMs: Date.now() - quitAt,
  });

  checkEvidence();
  await stopOpenCode().catch(() => null);
  await stopReceiver().catch(() => null);
}

try {
  await main();
} catch (error) {
  harnessErrors.push(String(error?.stack ?? error));
} finally {
  if (child && child.exitCode === null) child.kill("SIGKILL");
  if (receiver) receiver.close();
  llm.close();
  if (outDir) {
    mkdirSync(outDir, { recursive: true });
    writeFileSync(join(outDir, "scenario-summary.json"), JSON.stringify(evidence, null, 2));
    writeFileSync(join(outDir, "README.txt"), "Invented OpenCode scenario evidence. No real account, chat, key, or user data was read.\n");
  }
  console.log(JSON.stringify({
    opencode: evidence.opencode,
    scenarios: Object.fromEntries(Object.entries(evidence.scenarios).map(([name, row]) => [name, {
      posts: row.posts?.map((post) => post.type) ?? [],
      notes: row.notes ?? [],
      keys: Object.keys(row).sort(),
    }])),
    apiFacts,
    harnessErrors,
  }, null, 2));
  rmSync(root, { recursive: true, force: true });
  process.exit(harnessErrors.length ? 1 : 0);
}
