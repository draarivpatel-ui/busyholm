// Busyholm plugin for OpenCode (WP-06). One file, no dependencies, nothing else in
// ~/.config/opencode is edited. It tells the local Busyholm app WHEN things happen in
// OpenCode, never WHAT: only the allowlisted fields below ever leave this process.
//
//   type      one of a fixed set of names (session.created, session.busy, session.idle, ...)
//   sid/psid  SHA-256 hex of the session id / parent session id (the raw id stays here);
//             psid is present on every event of a subagent session whose parent was seen
//   rid       SHA-256 hex of a permission or question request id
//
// While a permission or question is open, these one-way fingerprints and the OpenCode server
// process id may be kept in OpenCode's own plugin storage so a server restart can be told
// from a plugin reload. Raw session ids, request ids, paths and prompts are never stored.
//   activity  class derived from the tool NAME only: shell | edit | read | web | delegate | other
//   error     class derived from the error NAME only: aborted | auth | server_error | ...
//   tok       a token count (integer)
//   et        this machine's clock in ms
//
// Prompts, replies, tool arguments and output, file paths, titles, commands, error
// messages and the project directory are never read into the posted object.
//
// Failure is silent by design: no receiver, no runtime file, a hung or failing POST all
// end quietly. The hooks do not wait for network or storage; recovery scans and ordered
// storage writes run in the background so OpenCode is never slowed or interrupted.
//
// OpenCode 1 reads server() from this default export. OpenCode 2 reads setup(ctx) from the
// same object; extra keys beside id and setup are accepted by its module schema, so this one
// file serves both versions without a second file or a loader trick.

import { createHash } from "node:crypto";
import { constants as fsConstants } from "node:fs";
import { open } from "node:fs/promises";
import { homedir, platform } from "node:os";
import { join } from "node:path";

// The installer may replace this line with the absolute runtime file path.
const RUNTIME_FILE_OVERRIDE = null; // BUSYHOLM-INSTALL: runtime file path

const MAX_IN_FLIGHT = 16;
const MAX_URGENT_IN_FLIGHT = 32;
const REQUEST_TIMEOUT_MS = 1000;
// Runtime file handling (review r1 M7, M8): a bounded asynchronous read, refreshed in the background.
const MAX_RUNTIME_BYTES = 4096;
const RUNTIME_READ_TIMEOUT_MS = 1000;
const RUNTIME_TTL_MS = 60000;
const MIN_RETRY_MS = 250;
const MAX_RETRY_MS = 5000;
const PENDING_CAP = 16;
const PENDING_MAX_AGE_MS = 30000;
const SCAN_INTERVAL_MS = 5000;
const SCAN_SLOW_INTERVAL_MS = 30000;
const SCAN_FAST_FIRST_MS = 60000;
const SCAN_ROUND_TIMEOUT_MS = 10000;
const STORAGE_READ_TIMEOUT_MS = 1000;
const SCAN_SESSION_LIMIT = 100;
const SCAN_PAGE_LIMIT = 6;
const SCAN_PARALLELISM = 8;
// Volume events are not worth a retry; everything else (alerts above all) is retried once.
const NO_RETRY = new Set(["tool.after", "tokens"]);
const SEEN_CAP = 256;

const ACTIVITY = new Map([
  ["bash", "shell"], ["shell", "shell"],
  ["edit", "edit"], ["write", "edit"], ["patch", "edit"], ["apply_patch", "edit"], ["multiedit", "edit"],
  ["read", "read"], ["grep", "read"], ["glob", "read"], ["list", "read"], ["ls", "read"],
  ["webfetch", "web"], ["websearch", "web"], ["codesearch", "web"],
  ["task", "delegate"],
]);

const ERROR_CLASS = new Map([
  ["MessageAbortedError", "aborted"],
  ["ProviderAuthError", "auth"],
  ["MessageOutputLengthError", "max_output_tokens"],
  ["APIError", "server_error"],
]);

const URGENT = new Set(["permission.asked", "question.asked", "session.idle", "session.error"]);

const digest = (value) => createHash("sha256").update(String(value)).digest("hex");
const isObj = (v) => v !== null && typeof v === "object";
const str = (v) => (typeof v === "string" && v.length > 0 && v.length <= 512 ? v : null);
const count = (v) => (typeof v === "number" && Number.isFinite(v) && v > 0 ? Math.min(Math.floor(v), 1e9) : 0);

function defaultRuntimeFile() {
  if (typeof RUNTIME_FILE_OVERRIDE === "string") return RUNTIME_FILE_OVERRIDE;
  if (process.env.BUSYHOLM_RUNTIME_FILE) return process.env.BUSYHOLM_RUNTIME_FILE;
  const home = homedir();
  switch (platform()) {
    case "darwin": return join(home, "Library", "Application Support", "Busyholm", "runtime.json");
    case "win32": return join(process.env.APPDATA || join(home, "AppData", "Roaming"), "Busyholm", "runtime.json");
    default: return join(process.env.XDG_RUNTIME_DIR || join(home, ".local", "share"), "busyholm", "runtime.json");
  }
}

// The runtime file is written by the Busyholm app with mode 0600: { v: 1, port, secret, token }
// (the collector's RuntimeInfo).
// Everything is validated, and a file that does not look right is treated as absent.
function parseRuntime(text) {
  try {
    const r = JSON.parse(text);
    if (!isObj(r)) return null;
    const ok = (s) => typeof s === "string" && /^[A-Za-z0-9_-]{8,256}$/.test(s);
    if (r.v !== 1) return null;
    if (!Number.isInteger(r.port) || r.port < 1024 || r.port > 65535) return null;
    if (!ok(r.secret) || !ok(r.token)) return null;
    return { port: r.port, secret: r.secret, token: r.token };
  } catch {
    return null;
  }
}

function activityOf(tool) {
  return typeof tool === "string" ? ACTIVITY.get(tool.toLowerCase()) ?? "other" : "other";
}

// Build a fresh object from validated primitives. Nothing is copied from the source event.
function wire(type, fields) {
  const body = { v: 1, agent: "opencode", type };
  if (fields.sid) body.sid = fields.sid;
  if (fields.psid) body.psid = fields.psid;
  if (fields.rid) body.rid = fields.rid;
  if (fields.activity) body.activity = fields.activity;
  if (fields.error) body.error = fields.error;
  if (fields.tok) body.tok = fields.tok;
  body.et = Date.now();
  return body;
}

function sessionIdOf(props) {
  return str(props.sessionID) ?? (isObj(props.info) ? str(props.info.sessionID) ?? str(props.info.id) : null);
}

// sid plus, for a subagent session whose parent we have seen, psid.
function ids(state, id) {
  const psid = state.parents.get(id);
  return psid ? { sid: digest(id), psid } : { sid: digest(id) };
}

function learnParent(state, id, parent) {
  if (!id || !parent) return;
  state.parents.delete(id);
  state.parents.set(id, digest(parent));
  if (state.parents.size > SEEN_CAP * 2) state.parents.delete(state.parents.keys().next().value);
}

function requestRow(state, type, session, id) {
  const rid = digest(id);
  return { type, session, id, rid, ...ids(state, session) };
}

function rememberRequest(state, type, session, id) {
  if (!session || !id) return;
  const row = requestRow(state, type, session, id);
  const prior = state.waits.get(row.rid);
  if (!prior || prior.type !== row.type || prior.sid !== row.sid || prior.psid !== row.psid) {
    state.requestEvents = (state.requestEvents ?? 0) + 1;
  }
  state.closedRequests.delete(row.rid);
  state.waits.delete(row.rid);
  state.waits.set(row.rid, row);
  if (state.waits.size > SEEN_CAP) state.waits.delete(state.waits.keys().next().value);
}

function closeRow(state, key, row) {
  state.waits.delete(key);
  state.closedRequests.delete(key);
  state.closedRequests.set(key, { row, done: false, at: Date.now() });
  if (state.closedRequests.size > SEEN_CAP) state.closedRequests.delete(state.closedRequests.keys().next().value);
}

function markCloseDone(state, key) {
  const entry = state.closedRequests.get(key);
  if (!entry) return;
  entry.done = true;
  state.closedRequests.delete(key);
  state.closedRequests.set(key, entry);
}

function postEvent(runtime, body) {
  const key = isObj(body) && (body.type === "permission.replied" || body.type === "question.replied") && typeof body.rid === "string" ? body.rid : null;
  runtime.post(body, key ? () => markCloseDone(runtime.state, key) : undefined);
}

function closeRequest(state, type, session, id) {
  state.requestEvents = (state.requestEvents ?? 0) + 1;
  if (!session || !id) return undefined;
  const key = digest(id);
  if (state.closedRequests.has(key)) return null;
  const row = state.waits.get(key) ?? requestRow(state, type, session, id);
  closeRow(state, key, row);
  return row;
}

// Reduce an OpenCode error object to the closed receiver classes. Only its type/name and
// numeric status are read, never its message or response body.
function errorClassOf(error) {
  if (!isObj(error)) return "unknown";
  const name = str(error.name) ?? str(error.type) ?? "";
  const direct = ERROR_CLASS.get(name);
  if (direct) return direct;
  const status = typeof error.status === "number" && Number.isInteger(error.status) ? error.status : 0;
  if (name === "aborted") return "aborted";
  if (name === "output-limit") return "max_output_tokens";
  if (name === "provider.auth" || status === 401 || status === 403) return "auth";
  if (name === "provider.transport" || name === "provider.timeout" || status === 408) return "network";
  if (name === "provider.rate-limit" || name === "provider.internal" || status === 429 || status >= 500) return "server_error";
  return "unknown";
}

// Map one OpenCode bus event to zero or one wire bodies. OpenCode 1 envelopes carry
// properties; OpenCode 2 envelopes carry data. Both are read here so the legacy server()
// hook keeps working while setup(ctx) subscribes to the OpenCode 2 names.
function fromEvent(event, state) {
  if (!isObj(event) || typeof event.type !== "string") return null;
  const props = isObj(event.data) ? event.data : isObj(event.properties) ? event.properties : {};
  switch (event.type) {
    case "session.created": {
      const info = isObj(props.info) ? props.info : null;
      const id = info ? str(info.id) : str(props.sessionID);
      if (!id) return null;
      learnParent(state, id, info ? str(info.parentID) : str(props.parentID));
      return wire("session.created", ids(state, id));
    }
    case "session.updated": {
      // OpenCode 1 only; never posted, only used to learn which sessions are children.
      if (isObj(props.info)) learnParent(state, str(props.info.id), str(props.info.parentID));
      return null;
    }
    case "session.deleted": {
      const id = str(props.sessionID) ?? (isObj(props.info) ? str(props.info.id) : null);
      return id ? wire("session.deleted", ids(state, id)) : null;
    }
    case "session.execution.started":
    case "session.status": {
      const id = str(props.sessionID);
      if (!id) return null;
      if (event.type === "session.execution.started") return wire("session.busy", ids(state, id));
      const kind = isObj(props.status) ? props.status.type : null;
      return kind === "busy" ? wire("session.busy", ids(state, id)) : null;
    }
    case "session.execution.succeeded":
    case "session.idle": {
      const id = str(props.sessionID);
      return id ? wire("session.idle", ids(state, id)) : null;
    }
    case "session.execution.failed": {
      const id = str(props.sessionID);
      if (!id) return null;
      return wire("session.error", { ...ids(state, id), error: errorClassOf(props.error) });
    }
    case "session.execution.interrupted": {
      const id = str(props.sessionID);
      return id ? wire("session.error", { ...ids(state, id), error: "aborted" }) : null;
    }
    case "session.error": {
      // OpenCode 1 only; OpenCode 2 publishes session.execution.failed/interrupted instead.
      const id = str(props.sessionID);
      if (!id) return null;
      return wire("session.error", { ...ids(state, id), error: errorClassOf(props.error) });
    }
    case "permission.asked":
    case "permission.updated":
    case "permission.v2.asked":
    case "question.asked":
    case "question.v2.asked": {
      const id = str(props.sessionID);
      const req = str(props.id);
      if (!id) return null;
      const rid = req ? digest(req) : null;
      if (rid) {
        if (state.seenRequests.has(rid)) return null;
        state.seenRequests.add(rid);
        if (state.seenRequests.size > SEEN_CAP) state.seenRequests.delete(state.seenRequests.values().next().value);
      }
      const type = event.type.startsWith("question") ? "question.asked" : "permission.asked";
      rememberRequest(state, type === "permission.asked" ? "permission" : "question", id, req);
      return wire(type, { ...ids(state, id), rid });
    }
    case "form.created":
    case "form.replied":
    case "form.cancelled": {
      // OpenCode 2 asks the user through forms: created carries { form: { id, sessionID, ... } },
      // replied and cancelled carry { id, sessionID } flat. A cancelled form closes the question
      // without an answer, so it answers the wait.
      const form = isObj(props.form) ? props.form : props;
      const id = str(form.sessionID);
      const req = str(form.id);
      if (!id) return null;
      const rid = req ? digest(req) : null;
      if (event.type === "form.created") {
        if (rid) {
          if (state.seenRequests.has(rid)) return null;
          state.seenRequests.add(rid);
          if (state.seenRequests.size > SEEN_CAP) state.seenRequests.delete(state.seenRequests.values().next().value);
        }
        rememberRequest(state, "question", id, req);
        return wire("question.asked", { ...ids(state, id), rid });
      }
      closeRequest(state, "question", id, req);
      return wire("question.replied", { ...ids(state, id), rid });
    }
    case "permission.replied":
    case "permission.v2.replied":
    case "question.replied":
    case "question.v2.replied":
    case "question.rejected":
    case "question.v2.rejected": {
      const id = str(props.sessionID);
      const req = str(props.requestID) ?? str(props.permissionID);
      if (!id) return null;
      const type = event.type.startsWith("question") ? "question.replied" : "permission.replied";
      const closedRow = closeRequest(state, type === "permission.replied" ? "permission" : "question", id, req);
      if (closedRow === null) return null;
      return wire(type, { ...ids(state, id), rid: req ? digest(req) : null });
    }
    case "session.usage.updated": {
      // OpenCode 2 publishes cumulative session totals. Post only growth since the last sighting.
      const sid = str(props.sessionID);
      const t = isObj(props.tokens) ? props.tokens : null;
      if (!sid || !t) return null;
      const cache = isObj(t.cache) ? t.cache : {};
      const total = count(t.input) + count(t.output) + count(t.reasoning) + count(cache.read) + count(cache.write);
      const last = state.tokensBySession.get(sid) ?? 0;
      state.tokensBySession.delete(sid);
      state.tokensBySession.set(sid, Math.max(total, last));
      if (state.tokensBySession.size > SEEN_CAP) state.tokensBySession.delete(state.tokensBySession.keys().next().value);
      const delta = total - last;
      return delta > 0 ? wire("tokens", { ...ids(state, sid), tok: Math.min(delta, 1e9) }) : null;
    }
    case "message.updated": {
      // OpenCode 1 token accounting, kept for the legacy server() hook.
      const info = isObj(props.info) ? props.info : null;
      if (!info || info.role !== "assistant" || !isObj(info.tokens)) return null;
      const mid = str(info.id);
      const sid = str(info.sessionID);
      if (!mid || !sid) return null;
      const t = info.tokens;
      const cache = isObj(t.cache) ? t.cache : {};
      const total = count(t.input) + count(t.output) + count(t.reasoning) + count(cache.read) + count(cache.write);
      const last = state.tokensByMessage.get(mid) ?? 0;
      state.tokensByMessage.delete(mid);
      state.tokensByMessage.set(mid, Math.max(total, last));
      if (state.tokensByMessage.size > SEEN_CAP) state.tokensByMessage.delete(state.tokensByMessage.keys().next().value);
      const delta = total - last;
      return delta > 0 ? wire("tokens", { ...ids(state, sid), tok: Math.min(delta, 1e9) }) : null;
    }
    default:
      return null;
  }
}

// Monotonic milliseconds: immune to wall-clock jumps.
const mono = () => Number(process.hrtime.bigint() / 1000000n);

// A hung OpenCode API or storage promise must not pin recovery forever. The loser of the race
// is left to finish harmlessly in the background; nothing from the timed-out round is applied.
async function withTimeout(promise, ms) {
  let timer;
  try {
    return await Promise.race([
      promise,
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error("timed out")), ms);
        if (typeof timer?.unref === "function") timer.unref();
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

function pidIsGone(pid) {
  if (!Number.isInteger(pid) || pid <= 0 || pid === process.pid) return false;
  try {
    process.kill(pid, 0);
    return false;
  } catch (error) {
    return error?.code === "ESRCH";
  }
}

// Read the runtime file without ever blocking the event loop or trusting its size: open without
// waiting for a writer (a FIFO or other special file is refused), require a regular file of at most
// MAX_RUNTIME_BYTES, and give up after RUNTIME_READ_TIMEOUT_MS.
async function readRuntimeFile(file) {
  const work = (async () => {
    let fh;
    try {
      fh = await open(file, fsConstants.O_RDONLY | (fsConstants.O_NONBLOCK ?? 0));
      const st = await fh.stat();
      if (!st.isFile() || st.size > MAX_RUNTIME_BYTES) return null;
      const buf = Buffer.alloc(MAX_RUNTIME_BYTES + 1);
      const { bytesRead } = await fh.read(buf, 0, MAX_RUNTIME_BYTES + 1, 0);
      if (bytesRead > MAX_RUNTIME_BYTES) return null;
      return parseRuntime(buf.toString("utf8", 0, bytesRead));
    } catch {
      return null;
    } finally {
      if (fh) fh.close().catch(() => {});
    }
  })();
  let timer;
  const timeout = new Promise((resolve) => {
    timer = setTimeout(() => resolve(null), RUNTIME_READ_TIMEOUT_MS);
    if (typeof timer?.unref === "function") timer.unref();
  });
  try {
    return await Promise.race([work, timeout]);
  } finally {
    clearTimeout(timer);
  }
}

function startRuntime(options, onRecovery) {
  const opts = isObj(options) ? options : {};
  const runtimeFile = typeof opts.runtimeFile === "string" ? opts.runtimeFile : defaultRuntimeFile();
  const transport = typeof opts.transport === "function" ? opts.transport : (url, init) => fetch(url, init);

  const state = {
    seenRequests: new Set(),
    tokensByMessage: new Map(),
    tokensBySession: new Map(),
    parents: new Map(),
    busyBySession: new Map(),
    waits: new Map(),
    closedRequests: new Map(),
    requestEvents: 0,
  };
  const turnMarks = new WeakMap();
  const tasks = new Set();
  // Cached primitives only: the hooks never touch the file system.
  let runtime = null;
  let runtimeAt = 0;
  let generation = 0; // bumps when the cached runtime is replaced or dropped
  let failures = 0; // consecutive failed generations; reset by a 2xx
  let nextAttemptAt = 0; // monotonic ms before which no new file read starts
  let refreshing = null;
  let retryTimer = null;
  let inFlight = 0;
  const pending = []; // { body, at, retried } held only while there is no usable runtime

  const backoff = () => Math.min(MAX_RETRY_MS, MIN_RETRY_MS * 2 ** Math.max(0, Math.min(failures, 10) - 1));

  function refresh() {
    if (refreshing) return refreshing;
    refreshing = readRuntimeFile(runtimeFile)
      .then((rt) => {
        const had = runtime !== null;
        generation += 1;
        runtime = rt;
        runtimeAt = mono();
        if (!rt) {
          failures += 1;
          nextAttemptAt = mono() + backoff();
        } else if (!had && typeof onRecovery === "function") {
          try { onRecovery(); } catch { /* recovery is best effort */ }
        }
      })
      .catch(() => { runtime = null; })
      .finally(() => {
        refreshing = null;
        flush();
        scheduleRetry();
      });
    return refreshing;
  }

  // The current runtime failed (network error or a rejecting status): drop it and allow a re-read
  // after a short, growing pause. Several failures from one generation count once.
  function invalidate(gen) {
    if (gen !== generation) return;
    generation += 1;
    runtime = null;
    failures += 1;
    nextAttemptAt = mono() + backoff();
  }

  function scheduleRetry(delay) {
    if (retryTimer || pending.length === 0) return;
    const wait = delay ?? Math.max(0, nextAttemptAt - mono());
    retryTimer = setTimeout(() => {
      retryTimer = null;
      if (runtime) flush();
      else if (!refreshing) void refresh();
    }, wait);
    if (typeof retryTimer?.unref === "function") retryTimer.unref();
  }

  function enqueue(body, retried, onSuccess) {
    pending.push({ body, at: mono(), retried, onSuccess });
    while (pending.length > PENDING_CAP) pending.shift();
  }

  // A finished-turn body is marked with the busy count of its session when it was first posted.
  // If a newer busy of the same session has since been seen, resending that old finish would close
  // the new turn. Only retried copies are dropped; first delivery attempts keep their ordering.
  function staleRetriedFinish(body) {
    if (!isObj(body) || body.type !== "session.idle" || typeof body.sid !== "string") return false;
    const mark = turnMarks.get(body);
    return typeof mark === "number" && (state.busyBySession.get(body.sid) ?? 0) > mark;
  }

  function flush() {
    if (!runtime) return;
    const now = mono();
    const batch = pending.splice(0, pending.length);
    for (const item of batch) {
      if (now - item.at > PENDING_MAX_AGE_MS) continue;
      if (item.retried && staleRetriedFinish(item.body)) continue;
      send(item.body, item.retried, item.onSuccess);
    }
  }

  function requeue(body, retried, delay, onSuccess) {
    if (retried || NO_RETRY.has(body.type) || staleRetriedFinish(body)) return;
    enqueue(body, true, onSuccess);
    scheduleRetry(delay);
  }

  function send(body, retried, onSuccess) {
    const rt = runtime;
    if (!rt) return;
    const gen = generation;
    const limit = URGENT.has(body.type) ? MAX_URGENT_IN_FLIGHT : MAX_IN_FLIGHT;
    if (inFlight >= limit) return;
    inFlight += 1;
    let freed = false;
    const free = () => { if (!freed) { freed = true; inFlight -= 1; clearTimeout(timer); } };
    // A transport that ignores the abort signal must not pin the slot forever.
    const timer = setTimeout(free, REQUEST_TIMEOUT_MS * 2);
    if (typeof timer?.unref === "function") timer.unref();
    const init = {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-busyholm-token": rt.token,
        "x-busyholm-agent": "opencode",
      },
      body: JSON.stringify(body),
      // Event data must never follow a redirect off loopback (a stale port can be taken by anything).
      redirect: "error",
      signal: typeof AbortSignal?.timeout === "function" ? AbortSignal.timeout(REQUEST_TIMEOUT_MS) : undefined,
    };
    const failed = () => { invalidate(gen); requeue(body, retried, Math.max(0, nextAttemptAt - mono()), onSuccess); };
    const handle = (res) => {
      free();
      const status = isObj(res) && typeof res.status === "number" ? res.status : 204;
      try { const c = res?.body?.cancel?.(); if (c && typeof c.catch === "function") c.catch(() => {}); } catch { /* ignore */ }
      if (status >= 200 && status < 300) { failures = 0; if (typeof onSuccess === "function") onSuccess(); return; }
      // Not our receiver any more (wrong or stale secret or token): look for fresh runtime details.
      if (status === 401 || status === 403 || status === 404 || status === 410) { failed(); return; }
      // Transient: keep the runtime and retry the event once shortly.
      if (status === 408 || status === 429 || status >= 500) { requeue(body, retried, MIN_RETRY_MS, onSuccess); return; }
      // Any other status means this event was refused; nothing to repair.
    };
    let pendingResponse;
    try {
      pendingResponse = transport(`http://127.0.0.1:${rt.port}/e/${rt.secret}`, init);
    } catch {
      free();
      failed();
      return;
    }
    const task = Promise.resolve(pendingResponse).then(handle, () => { free(); failed(); }).catch(() => {});
    tasks.add(task);
    void task.finally(() => tasks.delete(task));
  }

  function poke() {
    if (!runtime && !refreshing && mono() >= nextAttemptAt) void refresh();
  }

  function available() {
    return runtime !== null;
  }

  // Fire and forget. Never throws, never awaits, never logs, never reads a file.
  function post(body, onSuccess) {
    try {
      if (!body) return;
      if (typeof body.sid === "string") {
        if (body.type === "session.busy") {
          const next = (state.busyBySession.get(body.sid) ?? 0) + 1;
          state.busyBySession.delete(body.sid);
          state.busyBySession.set(body.sid, next);
          if (state.busyBySession.size > SEEN_CAP) state.busyBySession.delete(state.busyBySession.keys().next().value);
        }
        turnMarks.set(body, state.busyBySession.get(body.sid) ?? 0);
      }
      if (runtime && mono() - runtimeAt > RUNTIME_TTL_MS && !refreshing) void refresh();
      if (runtime) {
        send(body, false, onSuccess);
        return;
      }
      enqueue(body, false, onSuccess);
      if (!refreshing && mono() >= nextAttemptAt) void refresh();
      else scheduleRetry();
    } catch {
      // swallow
    }
  }

  // Wait only for POSTs already attempted, never for retry backlog, and never past the small
  // bound. OpenCode awaits plugin cleanup; a loopback receiver answers in milliseconds when it
  // is there, while an absent or hung one is not helped by waiting longer.
  async function settle(timeoutMs = 100) {
    const deadline = mono() + timeoutMs;
    while (tasks.size > 0) {
      const left = deadline - mono();
      if (left <= 0) return false;
      await Promise.race([
        Promise.allSettled([...tasks]),
        new Promise((resolve) => setTimeout(resolve, Math.min(10, left))),
      ]);
    }
    return true;
  }

  // Start one bounded read in the background. Events that arrive before it finishes are held
  // in the small pending queue, so plugin activation and every hook return without waiting.
  void refresh();

  return { post, state, settle, poke, available };
}


function dataRows(value) {
  return Array.isArray(value) ? value : Array.isArray(value?.data) ? value.data : [];
}

async function sessionRows(ctx) {
  const rows = [];
  let cursor = null;
  let truncated = false;
  for (let pageNumber = 0; pageNumber < SCAN_PAGE_LIMIT; pageNumber += 1) {
    const input = cursor ? { cursor, limit: SCAN_SESSION_LIMIT } : { limit: SCAN_SESSION_LIMIT };
    const page = await ctx.session.list(input);
    const pageRows = dataRows(page);
    rows.push(...pageRows);
    cursor = isObj(page?.cursor) ? page.cursor.next : null;
    if (!cursor || pageRows.length < SCAN_SESSION_LIMIT) return { rows, truncated };
    truncated = pageNumber === SCAN_PAGE_LIMIT - 1;
  }
  return { rows, truncated };
}

async function scanOneKind(kind, session, call, open, complete) {
  try {
    for (const row of dataRows(await call())) {
      const id = str(row?.id);
      if (id) open.set(digest(id), { type: kind, session, id });
    }
  } catch {
    complete[kind] = false;
  }
}

async function listOpenRequests(ctx, onlySessions = null) {
  const targeted = Array.isArray(onlySessions);
  let rows;
  let truncated = false;
  if (targeted) {
    rows = onlySessions.map((id) => ({ id }));
  } else {
    if (!isObj(ctx?.session) || typeof ctx.session.list !== "function") throw new Error("session list unavailable");
    const listed = await sessionRows(ctx);
    rows = listed.rows;
    truncated = listed.truncated;
  }
  const open = new Map();
  const complete = { permission: !truncated, question: !truncated };
  const scanSession = async (session) => {
    if (isObj(ctx.permission) && typeof ctx.permission.list === "function") {
      await scanOneKind("permission", session, () => ctx.permission.list({ sessionID: session }), open, complete);
    } else complete.permission = false;
    if (isObj(ctx.session.form) && typeof ctx.session.form.list === "function") {
      await scanOneKind("question", session, () => ctx.session.form.list({ sessionID: session }), open, complete);
    } else complete.question = false;
  };
  const sessionsToScan = rows.map((row) => str(row?.id)).filter(Boolean);
  for (let at = 0; at < sessionsToScan.length; at += SCAN_PARALLELISM) {
    await Promise.all(sessionsToScan.slice(at, at + SCAN_PARALLELISM).map((session) => scanSession(session)));
  }
  return { open, complete, sessions: rows, sessionKeys: new Set(sessionsToScan.map(digest)), full: !targeted };
}

function scanTargetSessions(state) {
  const seen = new Set();
  const sessions = [];
  for (const row of state.waits.values()) {
    const session = str(row?.session);
    if (session && !seen.has(session)) {
      seen.add(session);
      sessions.push(session);
    }
  }
  return sessions;
}

// OpenCode 2.6.7 event names this plugin uses. This list is deliberately exact: names that
// only OpenCode 1 emitted remain in the legacy server() mapping but are never subscribed here.
const OPENCODE2_EVENTS = [
  "session.created",
  "session.deleted",
  "session.execution.started",
  "session.execution.succeeded",
  "session.execution.failed",
  "session.execution.interrupted",
  "session.usage.updated",
  "permission.asked",
  "permission.replied",
  "form.created",
  "form.replied",
  "form.cancelled",
];

function toolPost(runtime, input) {
  try {
    if (!isObj(input)) return;
    const id = str(input.sessionID);
    if (!id) return;
    runtime.post(wire("tool.after", { ...ids(runtime.state, id), activity: activityOf(input.tool) }));
  } catch {
    // swallow
  }
}

// OpenCode 1 entry point. It is kept because one default-export object can carry both API shapes.
async function server(_input, options) {
  const runtime = startRuntime(options);
  return {
    event: async (input) => {
      try {
        postEvent(runtime, fromEvent(isObj(input) ? input.event : null, runtime.state));
      } catch {
        // swallow
      }
    },
    "tool.execute.after": async (input) => toolPost(runtime, input),
  };
}

// OpenCode 2 entry point. The event loop is fire-and-forget and the tool callback never throws:
// a Busyholm problem must not fail plugin activation, a model turn or a tool call.
async function setup(ctx) {
  let closed = false, runtime = null, scanTimer = null, scanInFlight = false, scanForce = true, scanFailures = 0, scanActiveSince = 0;
  let storedRequests = null, requestWrites = Promise.resolve();
  const registrations = [];
  const controller = typeof AbortController === "function" ? new AbortController() : null;
  const hex64 = (value) => typeof value === "string" && /^[0-9a-f]{64}$/.test(value);
  const storagePrefix = `open-requests:${digest(str(ctx?.location?.directory) ?? "")}:`;
  const storageKey = `${storagePrefix}${process.pid}`;

  const rowsForStorage = () => [...runtime.state.waits.values()].map((row) => ({
    t: row.type === "permission" ? "p" : "q", s: row.sid, ...(row.psid ? { p: row.psid } : {}), r: row.rid,
  }));
  async function loadRequests() {
    if (!isObj(ctx?.storage) || typeof ctx.storage.scan !== "function") return;
    const adoptRows = (saved) => {
      if (!Array.isArray(saved)) return;
      for (const item of saved.slice(-SEEN_CAP)) {
        const type = item?.t === "p" ? "permission" : item?.t === "q" ? "question" : null;
        if (!type || !hex64(item?.s) || !hex64(item?.r) || (item?.p !== undefined && !hex64(item?.p))) continue;
        runtime.state.waits.set(item.r, { type, sid: item.s, psid: item.p, rid: item.r });
      }
    };
    try {
      const adoptedKeys = [];
      let after;
      for (let pageNumber = 0; pageNumber < SCAN_PAGE_LIMIT; pageNumber += 1) {
        const input = { prefix: storagePrefix, limit: 1000 };
        if (after) input.after = after;
        const page = await withTimeout(Promise.resolve().then(() => ctx.storage.scan(input)), STORAGE_READ_TIMEOUT_MS);
        for (const entry of Array.isArray(page?.entries) ? page.entries : []) {
          const key = str(entry?.key);
          if (!key || !key.startsWith(storagePrefix)) continue;
          const ownerText = key.slice(storagePrefix.length);
          if (!/^\d+$/.test(ownerText)) continue;
          const owner = Number(ownerText);
          if (owner !== process.pid && !pidIsGone(owner)) continue;
          if (owner !== process.pid) adoptedKeys.push(key);
          adoptRows(entry.value);
        }
        after = typeof page?.next === "string" && page.next ? page.next : null;
        if (!after) break;
      }
      // Adopted rows belong to a dead server. Remove their old keys through the same ordered
      // background chain as request writes; live servers keep their own keys untouched.
      for (const key of adoptedKeys) {
        if (typeof ctx.storage.remove === "function") {
          requestWrites = requestWrites.then(() => ctx.storage.remove(key)).catch(() => {});
        }
      }
    } catch {
      // Without durable memory the live scan still applies.
    }
  }

  function persistRequests() {
    if (!runtime.available() || !isObj(ctx?.storage) || typeof ctx.storage.set !== "function") return requestWrites;
    const rows = rowsForStorage();
    const text = JSON.stringify(rows);
    if (text !== storedRequests) {
      storedRequests = text;
      requestWrites = requestWrites.then(async () => {
        if (rows.length) await ctx.storage.set(storageKey, rows);
        else if (typeof ctx.storage.remove === "function") await ctx.storage.remove(storageKey);
      }).catch(() => {
        if (storedRequests === text) storedRequests = null;
      });
    }
    return requestWrites;
  }

  function scheduleScan(delay) {
    if (closed || scanTimer) return;
    scanTimer = setTimeout(() => {
      scanTimer = null;
      void scanOpenRequests();
    }, delay);
    if (typeof scanTimer?.unref === "function") scanTimer.unref();
  }
  function requestScan(force = false) {
    scanForce = scanForce || force;
    if (force) scanActiveSince = mono();
    if (scanTimer) clearTimeout(scanTimer);
    scanTimer = null;
    scheduleScan(0);
  }
  function scanBackoff() {
    return Math.min(60000, SCAN_INTERVAL_MS * 2 ** Math.min(scanFailures, 4));
  }
  function scanWaitDelay() {
    if (runtime.state.waits.size === 0) return SCAN_INTERVAL_MS;
    if (!scanActiveSince) scanActiveSince = mono();
    return mono() - scanActiveSince < SCAN_FAST_FIRST_MS ? SCAN_INTERVAL_MS : SCAN_SLOW_INTERVAL_MS;
  }
  const askWire = (row) => wire(row.type === "permission" ? "permission.asked" : "question.asked", { sid: row.sid, psid: row.psid, rid: row.rid });
  const replyWire = (row) => wire(row.type === "permission" ? "permission.replied" : "question.replied", { sid: row.sid, psid: row.psid, rid: row.rid });

  async function scanOpenRequests() {
    if (closed || scanInFlight || !runtime) return;
    scanInFlight = true;
    const force = scanForce;
    scanForce = false;
    // Only rows present before the first list call may be closed by this round. Object identity
    // also protects a row re-asked or answered while the round was in flight.
    const scanWaits = new Map(runtime.state.waits);
    const scanRequestEvents = runtime.state.requestEvents;
    try {
      runtime.poke();
      const targets = force ? null : scanTargetSessions(runtime.state);
      const listed = await withTimeout(listOpenRequests(ctx, targets), SCAN_ROUND_TIMEOUT_MS);
      scanFailures = 0;
      for (const session of listed.sessions) learnParent(runtime.state, str(session?.id), str(session?.parentID));
      for (const [key, raw] of listed.open) {
        const prior = runtime.state.waits.get(key);
        const row = requestRow(runtime.state, raw.type, raw.session, raw.id);
        runtime.state.closedRequests.delete(key);
        runtime.state.waits.delete(key);
        runtime.state.waits.set(key, row);
        if ((force || !prior) && runtime.available()) runtime.post(askWire(row));
      }
      for (const [key, row] of scanWaits) {
        if (runtime.state.requestEvents !== scanRequestEvents) break;
        if (runtime.state.waits.get(key) !== row) continue;
        if (!row.sid || !listed.sessionKeys.has(row.sid)) continue;
        if (!listed.open.has(key) && listed.complete[row.type] === true) {
          closeRow(runtime.state, key, row);
          runtime.post(replyWire(row), () => markCloseDone(runtime.state, key));
        }
      }
      // Storage is useful crash memory, never a reason to delay an alert or a close.
      void persistRequests();
      for (const [key, entry] of [...runtime.state.closedRequests]) {
        if (!runtime.available()) break;
        if (entry.done || Date.now() - entry.at < 250) continue;
        runtime.post(replyWire(entry.row), () => markCloseDone(runtime.state, key));
      }
    } catch {
      scanFailures += 1;
      if (force) scanForce = true;
    } finally {
      scanInFlight = false;
      if (!closed) {
        if (scanForce) scheduleScan(scanFailures ? scanBackoff() : 0);
        else if (runtime.state.waits.size > 0 || [...runtime.state.closedRequests.values()].some((entry) => !entry.done) || scanFailures > 0) {
          scheduleScan(scanFailures ? scanBackoff() : scanWaitDelay());
        }
        if (runtime.state.waits.size === 0) scanActiveSince = 0;
      }
    }
  }

  runtime = startRuntime(isObj(ctx) ? ctx.options : null, () => requestScan(true));
  await loadRequests();

  if (isObj(ctx) && isObj(ctx.tool) && typeof ctx.tool.hook === "function") {
    try {
      const registration = await ctx.tool.hook("execute.after", (input) => toolPost(runtime, input));
      if (registration && typeof registration.dispose === "function") registrations.push(registration);
    } catch {
      // A missing or failed hook registration must never disable the rest of OpenCode.
    }
  }
  if (isObj(ctx) && isObj(ctx.event) && typeof ctx.event.subscribe === "function") {
    try {
      const options = { types: OPENCODE2_EVENTS };
      if (controller) options.signal = controller.signal;
      const stream = ctx.event.subscribe(options);
      if (stream && typeof stream[Symbol.asyncIterator] === "function") {
        void (async () => {
          try {
            for await (const event of stream) {
              if (closed) break;
              const body = fromEvent(event, runtime.state);
              if (typeof event?.type === "string" && /^(permission|form)\./.test(event.type)) {
                postEvent(runtime, body);
                void persistRequests();
                requestScan(false);
              } else {
                postEvent(runtime, body);
              }
            }
          } catch {
            // The plugin stays silent when the host event stream ends or fails.
          }
        })();
      }
    } catch {
      // swallow
    }
  }

  // The OpenCode 2 API lists the requests that are already open. Events alone cannot
  // recover them: OpenCode does not replay an old ask to a subscriber that starts later.
  requestScan(true);

  return async () => {
    closed = true;
    if (scanTimer) clearTimeout(scanTimer);
    scanTimer = null;
    try { controller?.abort(); } catch { /* already stopped */ }
    for (const registration of registrations) {
      try {
        const done = registration.dispose();
        if (done && typeof done.catch === "function") done.catch(() => {});
      } catch {
        // swallow
      }
    }
    try {
      // A plugin unload is not the end of the OpenCode sessions. A real process end is
      // conservative sidecar evidence, so no synthetic session.deleted is posted here.
      await runtime.settle(100);
    } catch {
      // swallow
    }
  };
}

export default { id: "busyholm", server, setup };
