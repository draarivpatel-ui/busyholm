// Live OpenCode 2 proof harness. It runs only on a disposable Linux worker: the OpenCode
// package, its config, database, fake model server and fake Busyholm receiver all live in
// one fresh temporary tree. Nothing here reads an installed OpenCode or a real model key.
//
// Modes:
//   proof    the plugin must be present in the plugin list as failed or absent, never active
//   capture  the plugin must be active; drive the real event cases and record both streams
//
// Example:
//   node collector-wp06/plugin/test/opencode2-live.mjs --mode proof \
//     --plugin collector-wp06/plugin/busyholm.js --opencode /tmp/oc/node_modules/.bin/opencode

import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { mkdtempSync, mkdirSync, writeFileSync, copyFileSync, readFileSync, readdirSync, readlinkSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import process from "node:process";

function arg(name, fallback) {
  const at = process.argv.indexOf(`--${name}`);
  return at >= 0 && process.argv[at + 1] ? process.argv[at + 1] : fallback;
}

const mode = arg("mode", "capture");
const pluginPath = resolve(arg("plugin", "collector-wp06/plugin/busyholm.js"));
const opencodeBin = resolve(arg("opencode", ""));
const outDir = arg("out", "");
if (!opencodeBin || !readFileSync(pluginPath, "utf8").includes("Busyholm plugin for OpenCode")) {
  console.error("usage: opencode2-live.mjs --mode proof|capture --plugin <busyholm.js> --opencode <binary> [--out dir]");
  process.exit(2);
}

const root = mkdtempSync(join(tmpdir(), "busyholm-oc2-"));
const project = join(root, "project");
const config = join(root, "config");
const home = root;
const password = ["oc2", "proof", "password"].join("-");
const apiKey = ["fake", "opencode", "key"].join("-");
const runtimeFile = join(root, "busyholm-runtime.json");
mkdirSync(project, { recursive: true });
mkdirSync(join(config, "plugins"), { recursive: true });
mkdirSync(join(home, ".local", "share", "busyholm"), { recursive: true });
copyFileSync(pluginPath, join(config, "plugins", "busyholm.js"));
writeFileSync(join(root, "models.json"), "{}");

const listen = (server) => new Promise((resolveListen) => {
  server.listen(0, "127.0.0.1", () => resolveListen(server.address().port));
});
const readBody = (req) => new Promise((resolveBody, rejectBody) => {
  const chunks = [];
  req.on("data", (chunk) => chunks.push(chunk));
  req.on("end", () => resolveBody(Buffer.concat(chunks).toString("utf8")));
  req.on("error", rejectBody);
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
  return { id: "chatcmpl-busyholm-proof", object: "chat.completion.chunk", created: 1780000000, model: "test-model", ...extra };
}
function completion(text) {
  return sse([
    chunk({ choices: [{ index: 0, delta: { role: "assistant" }, finish_reason: null }], usage: null }),
    chunk({ choices: [{ index: 0, delta: { content: text }, finish_reason: null }], usage: null }),
    chunk({ choices: [{ index: 0, delta: {}, finish_reason: "stop" }], usage: null }),
    chunk({ choices: [], usage: { prompt_tokens: 10, completion_tokens: 3, total_tokens: 13 } }),
  ]);
}
function toolCall(id, name, input) {
  return sse([
    chunk({
      choices: [
        {
          index: 0,
          delta: { role: "assistant", tool_calls: [{ index: 0, id, type: "function", function: { name, arguments: "" } }] },
          finish_reason: null,
        },
      ],
      usage: null,
    }),
    chunk({ choices: [{ index: 0, delta: { tool_calls: [{ index: 0, function: { arguments: JSON.stringify(input) } }] }, finish_reason: null }], usage: null }),
    chunk({ choices: [{ index: 0, delta: {}, finish_reason: "tool_calls" }], usage: null }),
    chunk({ choices: [], usage: { prompt_tokens: 12, completion_tokens: 2, total_tokens: 14 } }),
  ]);
}

const llmRequests = [];
const llm = createServer(async (req, res) => {
  try {
    const url = new URL(req.url, "http://127.0.0.1");
    if (req.method !== "POST" || url.pathname !== "/v1/chat/completions") {
      res.writeHead(404).end("not found");
      return;
    }
    const body = JSON.parse(await readBody(req) || "{}");
    const messages = Array.isArray(body.messages) ? body.messages : [];
    const userTexts = messages.filter((m) => m && m.role === "user").map((m) => textOf(m.content));
    const latestUserText = userTexts.at(-1) ?? "";
    const hasToolAnswer = messages.some((m) => m && (m.role === "tool" || textOf(m.content).includes("<tool_use_result>")));
    const tools = Array.isArray(body.tools) ? body.tools.map((t) => t?.function?.name ?? t?.name).filter(Boolean) : [];
    llmRequests.push({
      model: body.model,
      stream: body.stream === true,
      tools,
      marker: latestUserText.includes("BH_USE_SHELL") ? "shell" : latestUserText.includes("BH_FAIL_SERVER") ? "fail-server" : latestUserText.includes("BH_FAIL_AUTH") ? "fail-auth" : latestUserText.includes("BH_SLOW_TURN") ? "slow" : "plain",
      toolAnswer: hasToolAnswer,
    });
    if (latestUserText.includes("BH_FAIL_SERVER")) {
      res.writeHead(400, { "content-type": "application/json", "x-should-retry": "false" });
      res.end(JSON.stringify({ error: { message: "invented server failure for the Busyholm proof", type: "server_error" } }));
      return;
    }
    if (latestUserText.includes("BH_FAIL_AUTH")) {
      res.writeHead(401, { "content-type": "application/json", "x-should-retry": "false" });
      res.end(JSON.stringify({ error: { message: "invented auth failure for the Busyholm proof", type: "authentication_error" } }));
      return;
    }
    res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
    if (latestUserText.includes("BH_USE_SHELL") && !hasToolAnswer && tools.includes("shell")) {
      res.end(toolCall("call_busyholm_proof", "shell", { command: "printf busyholm-proof", workdir: project }));
    } else if (latestUserText.includes("BH_SLOW_TURN")) {
      // The harness interrupts this turn; keep the stream open without sending content.
      const timer = setInterval(() => res.write(": waiting\n\n"), 250);
      const bound = setTimeout(() => {
        clearInterval(timer);
        res.end(completion("Busyholm proof answer"));
      }, 10000);
      req.on("close", () => {
        clearInterval(timer);
        clearTimeout(bound);
        res.end();
      });
    } else {
      res.end(completion("Busyholm proof answer"));
    }
  } catch (error) {
    res.writeHead(500).end(String(error));
  }
});
const llmPort = await listen(llm);

const posts = [];
const receiver = createServer(async (req, res) => {
  const url = new URL(req.url, "http://127.0.0.1");
  if (req.method !== "POST" || !url.pathname.startsWith("/e/")) {
    res.writeHead(404).end();
    return;
  }
  const raw = await readBody(req);
  let body;
  try { body = JSON.parse(raw); } catch { body = null; }
  posts.push({
    path: url.pathname.replace(/^\/e\/[^/]+$/, "/e/<secret>"),
    headers: {
      agent: req.headers["x-busyholm-agent"],
      hasToken: typeof req.headers["x-busyholm-token"] === "string",
      contentType: req.headers["content-type"],
    },
    body,
    bytes: raw.length,
  });
  res.writeHead(204).end();
});
const receiverPort = await listen(receiver);

const runtime = {
  v: 1,
  port: receiverPort,
  secret: ["runtime", "secret", "proof"].join("_"),
  token: ["runtime", "token", "proof"].join("_"),
};
writeFileSync(runtimeFile, JSON.stringify(runtime), { mode: 0o600 });

const providerConfig = {
  update: "disable",
  model: "test/test-model",
  permissions: [
    { action: "shell", resource: "*", effect: "allow" },
    { action: "busyholm-proof-action", resource: "*", effect: "ask" },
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

const env = {
  PATH: process.env.PATH,
  HOME: home,
  USERPROFILE: home,
  TMPDIR: tmpdir(),
  OPENCODE_TEST_HOME: root,
  OPENCODE_CONFIG_DIR: config,
  OPENCODE_DB: join(root, "opencode.db"),
  OPENCODE_DISABLE_AUTOUPDATE: "true",
  OPENCODE_DISABLE_FILEWATCHER: "true",
  OPENCODE_DISABLE_MODELS_FETCH: "true",
  OPENCODE_MODELS_PATH: join(root, "models.json"),
  OPENCODE_FLAGS: "-full_codemode",
  OPENCODE_PASSWORD: password,
  BUSYHOLM_RUNTIME_FILE: runtimeFile,
  XDG_CACHE_HOME: join(root, "cache"),
  XDG_CONFIG_HOME: join(root, "xdg-config"),
  XDG_DATA_HOME: join(root, "data"),
  XDG_STATE_HOME: join(root, "state"),
};

const child = spawn(opencodeBin, ["serve", "--hostname", "127.0.0.1", "--port", "0"], {
  cwd: project,
  env,
  stdio: ["ignore", "pipe", "pipe"],
});
let stdout = "";
let stderr = "";
child.stdout.setEncoding("utf8");
child.stderr.setEncoding("utf8");
child.stderr.on("data", (chunk) => { stderr += chunk; });
const serverUrl = await new Promise((resolveUrl, rejectUrl) => {
  const timer = setTimeout(() => rejectUrl(new Error(`OpenCode did not listen within 30 seconds\n${stderr}`)), 30000);
  child.stdout.on("data", (chunk) => {
    stdout += chunk;
    const match = /server listening on (http:\/\/[^\s]+)/.exec(stdout);
    if (match) {
      clearTimeout(timer);
      resolveUrl(match[1]);
    }
  });
  child.once("exit", (code) => {
    clearTimeout(timer);
    rejectUrl(new Error(`OpenCode exited before listening (${code})\n${stderr}\n${stdout}`));
  });
}).catch((error) => {
  cleanup();
  throw error;
});

const auth = `Basic ${Buffer.from(`opencode:${password}`).toString("base64")}`;
async function api(method, path, body, timeoutMs = 15000) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const response = await fetch(`${serverUrl}${path}`, {
      method,
      headers: { authorization: auth, ...(body === undefined ? {} : { "content-type": "application/json" }) },
      body: body === undefined ? undefined : JSON.stringify(body),
      signal: controller.signal,
    });
    const text = await response.text();
    let json = null;
    try { json = text ? JSON.parse(text) : null; } catch { json = { unparsed: text }; }
    if (!response.ok) throw new Error(`${method} ${path}: HTTP ${response.status}: ${text.slice(0, 500)}`);
    return json && typeof json === "object" && "data" in json ? json.data : json;
  } finally {
    clearTimeout(timer);
  }
}

const events = [];
let eventsStopped = false;
const eventController = new AbortController();
async function recordEvents() {
  const response = await fetch(`${serverUrl}/api/event`, { headers: { authorization: auth }, signal: eventController.signal });
  if (!response.ok || !response.body) throw new Error(`event stream failed: HTTP ${response.status}`);
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let pending = "";
  while (!eventsStopped) {
    const { done, value } = await reader.read().catch(() => ({ done: true, value: undefined }));
    if (done) break;
    pending += decoder.decode(value, { stream: true });
    const frames = pending.split("\n\n");
    pending = frames.pop() ?? "";
    for (const frame of frames) {
      const data = frame.split("\n").filter((line) => line.startsWith("data:")).map((line) => line.slice(5).trimStart()).join("\n");
      if (!data) continue;
      try { events.push(JSON.parse(data)); } catch { /* keep only JSON events */ }
    }
  }
  try { await reader.cancel(); } catch { /* already closed */ }
}
const eventRecorder = recordEvents().catch((error) => {
  events.push({ type: "harness.event-stream-error", data: { message: String(error).slice(0, 160) } });
});

const sleep = (ms) => new Promise((resolveSleep) => setTimeout(resolveSleep, ms));
async function waitForPosts(types, timeoutMs = 8000) {
  const want = new Set(types);
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const have = new Set(posts.map((p) => p.body?.type));
    if ([...want].every((type) => have.has(type))) return;
    await sleep(100);
  }
  throw new Error(`missing plugin post types ${types.join(", ")}; saw ${[...new Set(posts.map((p) => p.body?.type))].join(", ")}`);
}
async function settle(ms = 900) {
  await sleep(ms);
}

function unwrapSession(value) {
  if (value && typeof value === "object") {
    if (typeof value.id === "string") return value;
    if (value.session && typeof value.session.id === "string") return value.session;
  }
  throw new Error(`session response had no id: ${JSON.stringify(value).slice(0, 300)}`);
}

const captureIds = {};

async function driveCapture() {
  const parent = unwrapSession(await api("POST", "/api/session", {
    title: "Busyholm OpenCode proof",
    model: { providerID: "test", id: "test-model" },
    location: { directory: project },
  }));
  const childSession = unwrapSession(await api("POST", "/api/session", {
    parentID: parent.id,
    title: "Busyholm helper proof",
    model: { providerID: "test", id: "test-model" },
  }));
  captureIds.parent = parent.id;
  captureIds.child = childSession.id;

  const permission = await api("POST", `/api/session/${encodeURIComponent(parent.id)}/permission`, {
    action: "busyholm-proof-action",
    resources: ["proof-resource"],
    metadata: { reason: "Busyholm proof permission" },
  });
  if (permission?.effect !== "ask") throw new Error(`permission was not asked: ${JSON.stringify(permission).slice(0, 300)}`);
  const permissionID = permission?.id;
  if (!permissionID) throw new Error(`permission response had no id: ${JSON.stringify(permission).slice(0, 300)}`);
  captureIds.permission = permissionID;
  await api("POST", `/api/session/${encodeURIComponent(parent.id)}/permission/${encodeURIComponent(permissionID)}/reply`, { decision: "once" });

  const formOne = await api("POST", `/api/session/${encodeURIComponent(parent.id)}/form`, {
    title: "Busyholm proof question",
    fields: [{ key: "answer", type: "string", title: "Proof answer" }],
  });
  const formOneID = formOne?.id;
  if (!formOneID) throw new Error(`form response had no id: ${JSON.stringify(formOne).slice(0, 300)}`);
  captureIds.formOne = formOneID;
  await api("POST", `/api/session/${encodeURIComponent(parent.id)}/form/${encodeURIComponent(formOneID)}/reply`, {
    answer: { answer: "proof" },
  });
  const formTwo = await api("POST", `/api/session/${encodeURIComponent(parent.id)}/form`, {
    title: "Busyholm proof cancellation",
    fields: [{ key: "answer", type: "string", title: "Proof answer" }],
  });
  captureIds.formTwo = formTwo.id;
  await api("DELETE", `/api/session/${encodeURIComponent(parent.id)}/form/${encodeURIComponent(formTwo.id)}`);

  await api("POST", `/api/session/${encodeURIComponent(parent.id)}/prompt`, { text: "Please answer with the proof word." });
  await api("POST", `/api/experimental/session/${encodeURIComponent(parent.id)}/wait`, undefined, 30000).catch(() => undefined);

  await api("POST", `/api/session/${encodeURIComponent(parent.id)}/prompt`, { text: "BH_USE_SHELL please run the proof command." });
  await api("POST", `/api/experimental/session/${encodeURIComponent(parent.id)}/wait`, undefined, 30000).catch(() => undefined);

  await api("POST", `/api/session/${encodeURIComponent(parent.id)}/prompt`, { text: "BH_FAIL_SERVER please fail now." });
  await api("POST", `/api/experimental/session/${encodeURIComponent(parent.id)}/wait`, undefined, 30000).catch(() => undefined);

  await api("POST", `/api/session/${encodeURIComponent(parent.id)}/prompt`, { text: "BH_FAIL_AUTH please fail now." });
  await api("POST", `/api/experimental/session/${encodeURIComponent(parent.id)}/wait`, undefined, 30000).catch(() => undefined);

  await api("POST", `/api/session/${encodeURIComponent(parent.id)}/prompt`, { text: "BH_SLOW_TURN keep going until interrupted." });
  await sleep(1200);
  await api("POST", `/api/session/${encodeURIComponent(parent.id)}/interrupt`, undefined, 10000).catch(() => undefined);
  await api("POST", `/api/experimental/session/${encodeURIComponent(parent.id)}/wait`, undefined, 30000).catch(() => undefined);

  await api("DELETE", `/api/session/${encodeURIComponent(childSession.id)}`);
  await api("DELETE", `/api/session/${encodeURIComponent(parent.id)}`);
  await waitForPosts([
    "session.created", "session.deleted", "session.busy", "session.idle", "session.error",
    "permission.asked", "permission.replied", "question.asked", "question.replied", "tool.after", "tokens",
  ]);
  await settle();
}

async function pluginState() {
  const listed = await api("GET", "/api/plugin");
  const rows = Array.isArray(listed) ? listed : [];
  return {
    rows: rows.map((row) => ({
      id: row.id ?? null,
      source: row.source,
      features: row.features,
      state: row.state,
    })),
    rowCount: rows.length,
    busyholm: rows.find((row) => row.id === "busyholm" || row.source?.path?.endsWith("busyholm.js")),
  };
}

async function pluginStateAfterActivation(timeoutMs = 10000) {
  const deadline = Date.now() + timeoutMs;
  let state = await pluginState();
  while (Date.now() < deadline && state.rows.length === 0) {
    await sleep(150);
    state = await pluginState();
  }
  return state;
}

function linuxProcessEvidence() {
  if (process.platform !== "linux") return [];
  const rows = [];
  for (const pid of readdirSync("/proc").filter((name) => /^[0-9]+$/.test(name)).slice(0, 4096)) {
    try {
      const stat = readFileSync(`/proc/${pid}/stat`, "utf8");
      const open = stat.indexOf("(");
      const close = stat.lastIndexOf(")");
      const comm = open >= 0 && close > open ? stat.slice(open + 1, close) : "";
      let exe = "";
      try { exe = readlinkSync(`/proc/${pid}/exe`); } catch { exe = ""; }
      const base = exe.split("/").pop() ?? "";
      if (Number(pid) === child.pid || /opencode|node|bun/i.test(comm) || /opencode|node|bun/i.test(base)) {
        rows.push({ pid: Number(pid), comm, exeBase: base, exeHasOpencode: /opencode/i.test(exe) });
      }
    } catch {
      // processes exit while the table is read
    }
  }
  rows.sort((a, b) => a.pid - b.pid);
  return rows.slice(0, 64);
}

function writeOut(name, value) {
  const text = JSON.stringify(value, null, 2);
  if (outDir) {
    mkdirSync(outDir, { recursive: true });
    writeFileSync(join(outDir, name), text + "\n");
  }
  return text;
}

const CLEAN_IDS = {
  parent: "bca1a700-0000-4000-8000-00000000007f",
  child: "bca1a700-0000-4000-8000-000000000080",
  permission: "bca1a700-0000-4000-8000-0000000000a1",
  formOne: "bca1a700-0000-4000-8000-0000000000c1",
  formTwo: "bca1a700-0000-4000-8000-0000000000c2",
};
function cleanId(value) {
  for (const [key, clean] of Object.entries(CLEAN_IDS)) if (value === captureIds[key]) return clean;
  return typeof value === "string" && value ? "bca1a700-0000-4000-8000-0000000000ff" : undefined;
}
function cleanEvent(event) {
  const d = event.data && typeof event.data === "object" ? event.data : {};
  const sid = cleanId(d.sessionID);
  switch (event.type) {
    case "session.created": {
      const data = { sessionID: sid };
      if (d.parentID) data.parentID = cleanId(d.parentID);
      return { type: event.type, data };
    }
    case "session.deleted":
    case "session.execution.started":
    case "session.execution.succeeded":
      return { type: event.type, data: { sessionID: sid } };
    case "session.execution.interrupted":
      return { type: event.type, data: { sessionID: sid, reason: typeof d.reason === "string" ? d.reason : "user" } };
    case "session.execution.failed": {
      const error = d.error && typeof d.error === "object" ? d.error : {};
      const cleaned = { type: typeof error.type === "string" ? error.type : "unknown" };
      if (typeof error.status === "number") cleaned.status = error.status;
      return { type: event.type, data: { sessionID: sid, error: cleaned } };
    }
    case "session.usage.updated": {
      const t = d.tokens && typeof d.tokens === "object" ? d.tokens : {};
      const cache = t.cache && typeof t.cache === "object" ? t.cache : {};
      return {
        type: event.type,
        data: {
          sessionID: sid,
          tokens: {
            input: t.input ?? 0,
            output: t.output ?? 0,
            reasoning: t.reasoning ?? 0,
            cache: { read: cache.read ?? 0, write: cache.write ?? 0 },
          },
        },
      };
    }
    case "permission.asked":
      return { type: event.type, data: { id: cleanId(d.id), sessionID: sid, action: "busyholm-proof-action", resources: ["proof-resource"] } };
    case "permission.replied":
      return { type: event.type, data: { sessionID: sid, requestID: cleanId(d.requestID), reply: typeof d.reply === "string" ? d.reply : "once" } };
    case "form.created": {
      const form = d.form && typeof d.form === "object" ? d.form : {};
      return {
        type: event.type,
        data: {
          form: {
            id: cleanId(form.id),
            sessionID: cleanId(form.sessionID),
            title: "proof question",
            fields: [{ key: "answer", type: "string", title: "proof answer" }],
          },
        },
      };
    }
    case "form.replied":
      return { type: event.type, data: { id: cleanId(d.id), sessionID: sid, answer: { answer: "proof" } } };
    case "form.cancelled":
      return { type: event.type, data: { id: cleanId(d.id), sessionID: sid } };
    default:
      return null;
  }
}
function fixtureCandidates() {
  const wanted = [
    "session.created", "session.deleted", "session.execution.started", "session.execution.succeeded",
    "session.execution.failed", "session.execution.interrupted", "session.usage.updated",
    "permission.asked", "permission.replied", "form.created", "form.replied", "form.cancelled",
  ];
  const out = {};
  for (const type of wanted) {
    const matches = events.filter((event) => event.type === type).map(cleanEvent).filter(Boolean);
    matches.forEach((event, index) => {
      const name = `${type.replaceAll(".", "-")}${index ? `-${index + 1}` : ""}`;
      out[name] = event;
    });
  }
  return out;
}

function summarizeEvents() {
  return events.map((event) => ({ type: event.type, data: event.data }));
}
function summarizePosts() {
  return posts.map((post) => ({ type: post.body?.type, body: post.body, bytes: post.bytes, headers: post.headers, path: post.path }));
}

let failure = null;
let state = null;
try {
  state = await pluginStateAfterActivation();
  if (mode === "proof") {
    const active = state.rows.some((row) => row.id === "busyholm" && row.state?.status === "active");
    if (active) throw new Error("busyholm unexpectedly loaded as an active OpenCode 2 plugin");
    const failed = state.rows.some((row) => row.source?.path?.endsWith("busyholm.js") && row.state?.status === "failed");
    if (!failed) throw new Error(`no failed busyholm row was reported: ${JSON.stringify(state.rows)}`);
    console.log("OpenCode 2.6.7 busyholm plugin row (proof that it is not active):");
    console.log(JSON.stringify(state.rows.filter((row) => row.source?.path?.endsWith("busyholm.js")), null, 2));
  } else if (mode === "capture") {
    if (state.busyholm?.state?.status !== "active") {
      throw new Error(`busyholm is not active: ${JSON.stringify(state.busyholm ?? state.rows)}`);
    }
    await driveCapture();
    const eventText = writeOut("opencode-events.json", summarizeEvents());
    const postText = writeOut("busyholm-posts.json", summarizePosts());
    const fixtureText = writeOut("derived-fixtures.json", fixtureCandidates());
    console.log("Busyholm plugin posts captured in the real OpenCode run:");
    console.log(postText);
    console.log("OpenCode bus events captured in the same run:");
    console.log(eventText);
    console.log("Sanitized fixture candidates derived from those events:");
    console.log(fixtureText);
  } else {
    throw new Error(`unknown mode ${mode}`);
  }
} catch (error) {
  failure = error;
} finally {
  eventsStopped = true;
  eventController.abort();
  const processEvidence = linuxProcessEvidence();
  child.kill("SIGTERM");
  await Promise.race([eventRecorder.catch(() => undefined), sleep(1000)]);
  const exited = await Promise.race([
    new Promise((resolveExit) => child.once("exit", () => resolveExit(true))),
    sleep(3000).then(() => false),
  ]);
  if (!exited) child.kill("SIGKILL");
  llm.close();
  llm.closeAllConnections();
  receiver.close();
  receiver.closeAllConnections();
  const evidence = {
    mode,
    opencode: "2.6.7",
    pluginState: { rowCount: state.rowCount, busyholm: state.busyholm },
    llmRequests,
    postTypes: posts.map((p) => p.body?.type),
    eventTypes: events.map((e) => e.type),
    processEvidence,
    failure: failure ? String(failure.message ?? failure) : null,
  };
  const summary = writeOut("summary.json", evidence);
  console.log("Harness summary:");
  console.log(summary);
  if (!outDir) rmSync(root, { recursive: true, force: true });
}
if (failure) {
  console.error(failure.stack ?? failure);
  process.exit(1);
}

function cleanup() {
  try { child.kill("SIGKILL"); } catch { /* not started */ }
  try { llm.close(); } catch { /* not listening */ }
  try { receiver.close(); } catch { /* not listening */ }
  rmSync(root, { recursive: true, force: true });
}
