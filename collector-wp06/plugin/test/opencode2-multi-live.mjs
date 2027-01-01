// Live proof that one OpenCode server can load the Busyholm plugin once per project
// location while its event bus speaks to every copy. Everything is invented: the home,
// the projects, the model server and the Busyholm receiver. No account or real data is read.
//
// Usage:
//   node collector-wp06/plugin/test/opencode2-multi-live.mjs \
//     --plugin collector-wp06/plugin/busyholm.js --opencode /path/to/opencode [--out dir]

import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { mkdtempSync, mkdirSync, writeFileSync, copyFileSync, readFileSync, rmSync } from "node:fs";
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
  console.error("usage: opencode2-multi-live.mjs --plugin <busyholm.js> --opencode <binary> [--out dir]");
  process.exit(2);
}

const root = mkdtempSync(join(tmpdir(), "busyholm-oc2-multi-"));
const projectA = join(root, "project-a");
const projectB = join(root, "project-b");
const config = join(root, "config");
const home = root;
const password = ["oc2", "multi", "proof", "password"].join("-");
const apiKey = ["fake", "opencode", "key"].join("-");
const runtimeFile = join(root, "busyholm-runtime.json");
mkdirSync(projectA, { recursive: true });
mkdirSync(projectB, { recursive: true });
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
const sleep = (ms) => new Promise((resolveSleep) => setTimeout(resolveSleep, ms));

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
  return { id: "chatcmpl-busyholm-multi-proof", object: "chat.completion.chunk", created: 1780000000, model: "test-model", ...extra };
}
function completion(text, usage) {
  return sse([
    chunk({ choices: [{ index: 0, delta: { role: "assistant" }, finish_reason: null }], usage: null }),
    chunk({ choices: [{ index: 0, delta: { content: text }, finish_reason: null }], usage: null }),
    chunk({ choices: [{ index: 0, delta: {}, finish_reason: "stop" }], usage: null }),
    chunk({ choices: [], usage }),
  ]);
}
function completionJson(text, usage) {
  return {
    id: "chatcmpl-busyholm-multi-proof",
    object: "chat.completion",
    created: 1780000000,
    model: "test-model",
    choices: [{ index: 0, message: { role: "assistant", content: text }, finish_reason: "stop" }],
    usage,
  };
}

const MARKERS = ["BH_TOKEN_PROOF_ONE", "BH_TOKEN_PROOF_TWO"];
const GENERATE_MARKER = "BH_GENERATE_PROOF";
const PROOF_USAGE = { prompt_tokens: 10, completion_tokens: 3, total_tokens: 13 };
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
    const latestUserText = (userTexts.at(-1) ?? "").trim();
    const marker = MARKERS.includes(latestUserText) ? latestUserText : null;
    const title = latestUserText.startsWith("Here is the first message of the conversation:");
    const kind = marker ? "prompt" : latestUserText === GENERATE_MARKER ? "generate" : title ? "title" : "other";
    const usage = PROOF_USAGE;
    llmRequests.push({
      model: body.model,
      stream: body.stream === true,
      marker,
      kind,
      usageTotal: usage.total_tokens,
    });
    const text = marker ? "proof answer" : kind === "other" ? "## Objective\n- proof" : "proof";
    if (body.stream === true) {
      res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
      res.end(completion(text, usage));
    } else {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify(completionJson(text, usage)));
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
  posts.push({ body, bytes: raw.length });
  res.writeHead(204).end();
});
const receiverPort = await listen(receiver);

writeFileSync(runtimeFile, JSON.stringify({
  v: 1,
  port: receiverPort,
  secret: ["runtime", "secret", "proof"].join("_"),
  token: ["runtime", "token", "proof"].join("_"),
}), { mode: 0o600 });

const providerConfig = {
  update: "disable",
  model: "test/test-model",
  compaction: { auto: false, background: false },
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

const envAssignments = [
  `PATH=${process.env.PATH}`,
  `HOME=${home}`,
  `USERPROFILE=${home}`,
  `TMPDIR=${tmpdir()}`,
  "OPENCODE_TEST_HOME=" + root,
  "OPENCODE_CONFIG_DIR=" + config,
  "OPENCODE_DB=" + join(root, "opencode.db"),
  "OPENCODE_DISABLE_AUTOUPDATE=true",
  "OPENCODE_DISABLE_FILEWATCHER=true",
  "OPENCODE_DISABLE_MODELS_FETCH=true",
  "OPENCODE_MODELS_PATH=" + join(root, "models.json"),
  "OPENCODE_FLAGS=-full_codemode",
  "OPENCODE_PASSWORD=" + password,
  "BUSYHOLM_RUNTIME_FILE=" + runtimeFile,
  "XDG_CACHE_HOME=" + join(root, "cache"),
  "XDG_CONFIG_HOME=" + join(root, "xdg-config"),
  "XDG_DATA_HOME=" + join(root, "data"),
  "XDG_STATE_HOME=" + join(root, "state"),
  "NO_COLOR=1",
];
const child = spawn("/usr/bin/env", ["-i", ...envAssignments, opencodeBin, "serve", "--hostname", "127.0.0.1", "--port", "0"], {
  cwd: projectA,
  stdio: ["ignore", "pipe", "pipe"],
});
let stdout = "";
let stderr = "";
child.stdout.setEncoding("utf8");
child.stderr.setEncoding("utf8");
child.stderr.on("data", (chunk) => { stderr += chunk; });
const serverUrl = await new Promise((resolveUrl, rejectUrl) => {
  const timer = setTimeout(() => rejectUrl(new Error(`OpenCode did not listen within 30 seconds\n${stderr}\n${stdout}`)), 30000);
  child.stdout.on("data", (chunk) => {
    stdout += chunk;
    const match = /(http:\/\/127\.0\.0\.1:[0-9]+)/.exec(stdout);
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

function unwrapSession(value) {
  if (value && typeof value === "object") {
    if (typeof value.id === "string") return value;
    if (value.session && typeof value.session.id === "string") return value.session;
  }
  throw new Error(`session response had no id: ${JSON.stringify(value).slice(0, 300)}`);
}

function tokenTotal(t) {
  if (!t || typeof t !== "object") return 0;
  const cache = t.cache && typeof t.cache === "object" ? t.cache : {};
  return [t.input, t.output, t.reasoning, cache.read, cache.write]
    .map((n) => typeof n === "number" && Number.isFinite(n) ? n : 0)
    .reduce((a, b) => a + b, 0);
}

async function pluginRows(directory) {
  const q = `?location%5Bdirectory%5D=${encodeURIComponent(directory)}`;
  const rows = await api("GET", `/api/plugin${q}`);
  return Array.isArray(rows) ? rows : [];
}

async function waitForPlugin(directory, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  let rows = [];
  while (Date.now() < deadline) {
    rows = await pluginRows(directory).catch(() => []);
    const row = rows.find((item) => item.id === "busyholm" || item.source?.path?.endsWith("busyholm.js"));
    if (row?.state?.status === "active") return { row, rows };
    if (row?.state?.status === "failed") throw new Error(`busyholm failed in ${directory}: ${row.state.error}`);
    await sleep(150);
  }
  throw new Error(`busyholm was not active in ${directory}: ${JSON.stringify(rows).slice(0, 1000)}`);
}

async function waitForModelQuiet(timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  let seen = llmRequests.length;
  let changedAt = Date.now();
  while (Date.now() < deadline) {
    if (llmRequests.length !== seen) {
      seen = llmRequests.length;
      changedAt = Date.now();
    } else if (Date.now() - changedAt >= 1000) {
      return;
    }
    await sleep(100);
  }
  throw new Error(`model calls did not become quiet; saw ${llmRequests.length}`);
}

function writeOut(name, value) {
  const text = JSON.stringify(value, null, 2);
  if (outDir) {
    mkdirSync(outDir, { recursive: true });
    writeFileSync(join(outDir, name), text + "\n");
  }
  return text;
}

function cleanup() {
  try { if (!child.killed) child.kill("SIGTERM"); } catch { /* already gone */ }
  try { llm.close(); llm.closeAllConnections(); } catch { /* closed */ }
  try { receiver.close(); receiver.closeAllConnections(); } catch { /* closed */ }
}

let failure = null;
let states = null;
try {
  const [stateA, stateB] = await Promise.all([waitForPlugin(projectA), waitForPlugin(projectB)]);
  states = {
    a: { row: stateA.row, rowCount: stateA.rows.length },
    b: { row: stateB.row, rowCount: stateB.rows.length },
  };

  // No title is supplied. OpenCode must make one itself, and that model call spends tokens too.
  const session = unwrapSession(await api("POST", "/api/session", {
    model: { providerID: "test", id: "test-model" },
    location: { directory: projectA },
  }));
  for (const marker of MARKERS) {
    await api("POST", `/api/session/${encodeURIComponent(session.id)}/prompt`, { text: marker });
    await api("POST", `/api/experimental/session/${encodeURIComponent(session.id)}/wait`, undefined, 30000);
  }
  const generated = await api("POST", `/api/session/${encodeURIComponent(session.id)}/generate`, {
    prompt: GENERATE_MARKER,
    files: [],
    skills: [],
  }, 30000);
  await api("POST", `/api/session/${encodeURIComponent(session.id)}/compact`, {});
  await api("POST", `/api/experimental/session/${encodeURIComponent(session.id)}/wait`, undefined, 30000);
  await waitForModelQuiet();
  await sleep(1500);

  const promptCalls = llmRequests.filter((row) => row.marker);
  const generateCalls = llmRequests.filter((row) => row.kind === "generate");
  const titleCalls = llmRequests.filter((row) => row.kind === "title");
  const judgeTotal = llmRequests.reduce((sum, row) => sum + row.usageTotal, 0);
  const tokenPosts = posts.filter((post) => post.body?.type === "tokens" && post.body.tok > 0).map((post) => post.body.tok);
  const postedTotal = tokenPosts.reduce((sum, n) => sum + n, 0);
  const usageSteps = events.filter((event) => event.type === "session.step.ended" && tokenTotal(event.data?.tokens) > 0);
  const stepIdentities = new Set(usageSteps.map((event) => `${event.data?.sessionID}/${event.data?.assistantMessageID}`));
  const usageUpdates = events.filter((event) => event.type === "session.usage.updated" && tokenTotal(event.data?.tokens) > 0);
  const compactionEnded = events.filter((event) => event.type === "session.compaction.ended");
  const compactionFailed = events.filter((event) => event.type === "session.compaction.failed");
  const evidence = {
    opencodeExpected: "2.6.7",
    pluginLocationsActive: {
      a: states.a.row?.state?.status === "active",
      b: states.b.row?.state?.status === "active",
    },
    modelCalls: llmRequests.length,
    promptModelCalls: promptCalls.length,
    titleModelCalls: titleCalls.length,
    generateModelCalls: generateCalls.length,
    judgeTotal,
    generatedResponseTokens: tokenTotal(generated?.tokens),
    compactionEnded: compactionEnded.length,
    compactionFailed: compactionFailed.length,
    compactionFailureMessages: compactionFailed.map((event) => event.data?.error?.message).filter(Boolean),
    tokenPosts,
    postedTotal,
    usageStepCount: usageSteps.length,
    distinctUsageStepIdentities: stepIdentities.size,
    usageUpdateTotals: usageUpdates.map((event) => tokenTotal(event.data.tokens)),
    llmRequests,
    postTypes: posts.map((post) => post.body?.type),
    eventTypes: events.map((event) => event.type),
  };
  const summary = writeOut("summary.json", evidence);
  console.log("OpenCode multi-location token proof summary:");
  console.log(summary);
  if (promptCalls.length !== MARKERS.length) throw new Error(`expected ${MARKERS.length} marked prompt calls, saw ${promptCalls.length}`);
  if (titleCalls.length < 1) throw new Error("the untitled session produced no title model call");
  if (generateCalls.length !== 1) throw new Error(`expected one generate call, saw ${generateCalls.length}`);
  if (compactionEnded.length < 1) throw new Error(`the API compaction did not end; failures: ${compactionFailed.length}`);
  if (llmRequests.some((row) => row.usageTotal <= 0)) throw new Error("a fake model call had no positive usage, so the judge is invalid");
  if (postedTotal !== judgeTotal) {
    throw new Error(`token count reached Busyholm ${postedTotal} times worth of tokens; the model judge sent ${judgeTotal}`);
  }
} catch (error) {
  failure = error;
} finally {
  eventsStopped = true;
  eventController.abort();
  child.kill("SIGTERM");
  await Promise.race([eventRecorder.catch(() => undefined), sleep(1000)]);
  const exited = await Promise.race([
    new Promise((resolveExit) => child.once("exit", () => resolveExit(true))),
    sleep(3000).then(() => false),
  ]);
  if (!exited) child.kill("SIGKILL");
  cleanup();
  if (!outDir) rmSync(root, { recursive: true, force: true });
}
if (failure) {
  console.error(failure.stack ?? failure);
  process.exit(1);
}
