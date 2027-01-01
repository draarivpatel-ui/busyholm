// Busyholm plugin for OpenCode (WP-06). One file, no dependencies, nothing else in
// ~/.config/opencode is edited. It tells the local Busyholm app WHEN things happen in
// OpenCode, never WHAT: only the allowlisted fields below ever leave this process.
//
//   type      one of a fixed set of names (session.created, session.busy, session.idle, ...)
//   sid/psid  SHA-256 hex of the session id / parent session id (the raw id stays here);
//             psid is present on every event of a subagent session whose parent was seen
//   rid       SHA-256 hex of a permission or question request id
//
// Nothing is written anywhere: the plugin keeps what it knows only in the memory of the
// running OpenCode process, and that memory is gone when the process ends.
//   activity  class derived from the tool NAME only: shell | edit | read | web | delegate | other
//   error     class derived from the error NAME only: aborted | auth | server_error | ...
//   tok       a token count (integer)
//   et        this machine's clock in ms
//
// Prompts, replies, tool arguments and output, file paths, titles, commands, error
// messages and the project directory are never read into the posted object.
//
// Failure is silent by design: no receiver, no runtime file, a hung or failing POST all
// end quietly. The hooks never wait for network or scanning; the rare catch-up scan (once
// when the plugin starts, once each time Busyholm comes back) runs in the background, so
// OpenCode is never slowed or interrupted.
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
// Volume is the least urgent traffic: at most four of its POSTs at once, so answers,
// requests and endings always have room. Quiet turns are named in batches of the same size.
const MAX_QUIET_IN_FLIGHT = 4;
const ALIVE_BATCH = 4;
const ALIVE_ROUND_GAP_MS = 100;
const REQUEST_TIMEOUT_MS = 1000;
// Runtime file handling (review r1 M7, M8): a bounded asynchronous read, refreshed in the background.
const MAX_RUNTIME_BYTES = 4096;
const RUNTIME_READ_TIMEOUT_MS = 1000;
const RUNTIME_TTL_MS = 60000;
const MIN_RETRY_MS = 250;
const MAX_RETRY_MS = 5000;
const PENDING_CAP = 16;
const PENDING_MAX_AGE_MS = 30000;
const SCAN_SESSION_LIMIT = 1000;
const SCAN_PARALLELISM = 8;
const SCAN_ROUND_TIMEOUT_MS = 10000;
// While Busyholm is away and something still needs it, one unref'd timer only re-reads the
// runtime file: 5 s at first, doubling up to 60 s. No OpenCode call is ever made by it.
const LIGHT_MIN_MS = 5000;
const LIGHT_MAX_MS = 60000;
// Busyholm takes 90 s without a word for a finished turn. OpenCode says nothing while a tool or the model is quiet,
// so a running turn is named again every 40 s. After two hours without an event of its own it is not: its end may
// have been missed.
const ALIVE_MS = 40000;
const ALIVE_MAX_MS = 2 * 60 * 60 * 1000;
// Closes that never reached Busyholm, kept in memory only.
const CLOSE_CAP = 256;
// Important POSTs that cannot start at once, kept in memory only. The cap is a backstop;
// the per-request and per-session memories below already bound ordinary use.
const CRITICAL_CAP = 256;
// Volume events are not worth a retry; everything else (alerts above all) is retried once.
// Of those, quiet-turn token heartbeats are also the least urgent and use only a few sending places.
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

const URGENT = new Set([
  "permission.asked", "question.asked", "permission.replied", "question.replied",
  "session.idle", "session.error", "session.deleted",
]);
const CLOSING = new Set(["permission.replied", "question.replied", "session.idle", "session.error", "session.deleted"]);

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
  // Only fingerprints are kept: the raw session and request ids never stay in memory.
  return { type, rid: digest(id), ...ids(state, session) };
}

// True when the ask is new or changed. The race counter moves only then: a repeat of the same
// ask is no new fact for a scan.
function rememberRow(state, row) {
  const prior = state.waits.get(row.rid);
  if (prior && prior.type === row.type && prior.sid === row.sid && prior.psid === row.psid) return false;
  state.requestEvents = (state.requestEvents ?? 0) + 1;
  state.closedRequests.delete(row.rid);
  state.waits.delete(row.rid);
  state.waits.set(row.rid, row);
  if (state.waits.size > SEEN_CAP) state.waits.delete(state.waits.keys().next().value);
  return true;
}

function rememberRequest(state, type, session, id) {
  if (!session || !id) return false;
  return rememberRow(state, requestRow(state, type, session, id));
}

function rememberDeletedSession(state, id, psid) {
  const key = digest(id);
  const prior = state.deletedSessions.get(key);
  state.deletedSessions.delete(key);
  state.deletedSessions.set(key, { psid: psid ?? prior?.psid ?? null, done: false });
  if (state.deletedSessions.size > SEEN_CAP) state.deletedSessions.delete(state.deletedSessions.keys().next().value);
}

function sessionWasDeleted(state, id) {
  return Boolean(id) && state.deletedSessions.has(digest(id));
}

function closeRow(state, key, row) {
  state.waits.delete(key);
  state.closedRequests.delete(key);
  state.closedRequests.set(key, { row, done: false });
  if (state.closedRequests.size > CLOSE_CAP) state.closedRequests.delete(state.closedRequests.keys().next().value);
}

// The receiver accepted a close: it is never posted again. Anything else is not a close.
function markCloseDone(state, body) {
  if (!isObj(body)) return;
  if (body.type === "session.deleted" && typeof body.sid === "string") {
    const gone = state.deletedSessions.get(body.sid);
    if (gone) {
      gone.done = true;
      state.deletedSessions.delete(body.sid);
      state.deletedSessions.set(body.sid, gone);
    }
    return;
  }
  if ((body.type !== "permission.replied" && body.type !== "question.replied") || typeof body.rid !== "string") return;
  const entry = state.closedRequests.get(body.rid);
  if (!entry) return;
  entry.done = true;
  state.closedRequests.delete(body.rid);
  state.closedRequests.set(body.rid, entry);
}

const postEvent = (runtime, body) => runtime.post(body);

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
      // A host that uses the id again after deletion starts speaking again. The lane still keeps
      // the old deletion before this creation when both were reported.
      state.deletedSessions.delete(digest(id));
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
      if (!id) return null;
      if (sessionWasDeleted(state, id)) return null;
      state.requestEvents = (state.requestEvents ?? 0) + 1;
      // A deleted session can never answer again. Its waits end here in memory only: the
      // deletion itself is what Busyholm needs, and nothing about the session goes out after it.
      const key = digest(id);
      for (const [rid, row] of state.waits) {
        if (row.sid === key) state.waits.delete(rid);
      }
      for (const [rid, entry] of state.closedRequests) {
        if (entry.row.sid === key) state.closedRequests.delete(rid);
      }
      const gone = ids(state, id);
      rememberDeletedSession(state, id, gone.psid);
      return wire("session.deleted", gone);
    }
    case "session.execution.started":
    case "session.status": {
      const id = str(props.sessionID);
      if (!id || sessionWasDeleted(state, id)) return null;
      if (event.type === "session.execution.started") return wire("session.busy", ids(state, id));
      const kind = isObj(props.status) ? props.status.type : null;
      return kind === "busy" ? wire("session.busy", ids(state, id)) : null;
    }
    case "session.execution.succeeded":
    case "session.idle": {
      const id = str(props.sessionID);
      return id && !sessionWasDeleted(state, id) ? wire("session.idle", ids(state, id)) : null;
    }
    case "session.execution.failed": {
      const id = str(props.sessionID);
      if (!id || sessionWasDeleted(state, id)) return null;
      return wire("session.error", { ...ids(state, id), error: errorClassOf(props.error) });
    }
    case "session.execution.interrupted": {
      const id = str(props.sessionID);
      return id && !sessionWasDeleted(state, id) ? wire("session.error", { ...ids(state, id), error: "aborted" }) : null;
    }
    case "session.error": {
      // OpenCode 1 only; OpenCode 2 publishes session.execution.failed/interrupted instead.
      const id = str(props.sessionID);
      if (!id || sessionWasDeleted(state, id)) return null;
      return wire("session.error", { ...ids(state, id), error: errorClassOf(props.error) });
    }
    case "permission.asked":
    case "permission.updated":
    case "permission.v2.asked":
    case "question.asked":
    case "question.v2.asked": {
      const id = str(props.sessionID);
      const req = str(props.id);
      if (!id || sessionWasDeleted(state, id)) return null;
      const rid = req ? digest(req) : null;
      const type = event.type.startsWith("question") ? "question.asked" : "permission.asked";
      // A repeat of the same ask carries no new fact: it is remembered once and posted once.
      if (rid && !rememberRequest(state, type === "permission.asked" ? "permission" : "question", id, req)) return null;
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
      if (!id || sessionWasDeleted(state, id)) return null;
      const rid = req ? digest(req) : null;
      if (event.type === "form.created") {
        if (rid && !rememberRequest(state, "question", id, req)) return null;
        return wire("question.asked", { ...ids(state, id), rid });
      }
      const closedForm = closeRequest(state, "question", id, req);
      if (closedForm === null) return null;
      return wire("question.replied", { ...ids(state, id), rid });
    }
    case "permission.replied":
    case "permission.v2.replied":
    case "question.replied":
    case "question.v2.replied":
    case "question.rejected":
    case "question.v2.rejected": {
      const id = str(props.sessionID);
      // A wait with exactly this fingerprint proves the field names the request and nothing else.
      let req = str(props.requestID) ?? str(props.permissionID);
      if (!req && str(props.id) && state.waits.has(digest(str(props.id)))) req = str(props.id);
      if (!id || sessionWasDeleted(state, id)) return null;
      const type = event.type.startsWith("question") ? "question.replied" : "permission.replied";
      const closedRow = closeRequest(state, type === "permission.replied" ? "permission" : "question", id, req);
      if (closedRow === null) return null;
      return wire(type, { ...ids(state, id), rid: req ? digest(req) : null });
    }
    case "session.usage.updated": {
      // OpenCode 2 publishes cumulative session totals. Post only growth since the last sighting.
      const sid = str(props.sessionID);
      const t = isObj(props.tokens) ? props.tokens : null;
      if (!sid || !t || sessionWasDeleted(state, sid)) return null;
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
      if (!mid || !sid || sessionWasDeleted(state, sid)) return null;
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

// A hung OpenCode API promise must not pin a scan forever. The loser of the race is left to
// finish harmlessly in the background; nothing from the timed-out round is applied.
async function withTimeout(promise, ms) {
  let timer;
  try {
    return await Promise.race([promise, new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error("timed out")), ms);
      if (typeof timer?.unref === "function") timer.unref();
    })]);
  } finally {
    clearTimeout(timer);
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
    tokensByMessage: new Map(),
    tokensBySession: new Map(),
    parents: new Map(),
    busyBySession: new Map(),
    sessions: new Map(), // fingerprint of each session told to Busyholm -> that of its parent
    waits: new Map(),
    closedRequests: new Map(),
    deletedSessions: new Map(),
    acceptedSessions: new Map(), // sessions Busyholm has accepted at least one message for
    acceptedRequests: new Map(), // keyed asks Busyholm accepted
    requestEvents: 0,
  };
  const turnMarks = new WeakMap();
  const tasks = new Set();
  const running = new Map(); // fingerprint of each session in a turn -> { psid, at, aliveAt }
  const aliveMs = Number.isFinite(options?.aliveMs) ? options.aliveMs : ALIVE_MS;
  let aliveTimer = null;
  let aliveNext = null;
  let stopping = false;
  // Cached primitives only: the hooks never touch the file system.
  let runtime = null;
  let runtimeAt = 0;
  let lostRuntime = false; // a missing file or failed runtime; the first accepted POST after it is the recovery
  let generation = 0; // bumps when the cached runtime is replaced or dropped
  let failures = 0; // consecutive failed generations; reset by a 2xx
  let nextAttemptAt = 0; // monotonic ms before which no new file read starts
  let refreshing = null;
  let retryTimer = null;
  let inFlight = 0;
  let quietInFlight = 0;
  const volumePending = []; // token and tool bodies, held at most thirty seconds while there is no runtime
  const lanes = new Map(); // session fingerprint -> ordered lane of lifecycle and request bodies
  const laneTimerState = { timer: null, at: 0 };
  let laneItems = 0;

  const backoff = () => Math.min(MAX_RETRY_MS, MIN_RETRY_MS * 2 ** Math.max(0, Math.min(failures, 10) - 1));
  const lowPriority = (body) => body?.type === "tokens" && body.tok === 0;
  const laneKey = (body) => (typeof body?.sid === "string" ? body.sid : "");
  const isAsk = (body) => body?.type === "permission.asked" || body?.type === "question.asked";
  const isReply = (body) => body?.type === "permission.replied" || body?.type === "question.replied";
  const isDeletion = (body) => body?.type === "session.deleted";
  const isEnding = (body) => body?.type === "session.idle" || body?.type === "session.error";
  const isEphemeral = (body) => body?.type === "session.created" || body?.type === "session.busy" || isEnding(body);
  const isLaneBody = (body) => isAsk(body) || isReply(body) || isDeletion(body) || isEphemeral(body);
  const sameKeyed = (a, b) => isObj(a) && isObj(b) && a.type === b.type && a.sid === b.sid && (a.rid ?? "") === (b.rid ?? "");

  function boundedSet(map, key, value, cap) {
    map.delete(key);
    map.set(key, value);
    if (map.size > cap) map.delete(map.keys().next().value);
  }

  function laneOf(sid, make = false) {
    let lane = lanes.get(sid);
    if (!lane && make) {
      lane = { items: [], active: null };
      lanes.set(sid, lane);
    }
    return lane;
  }

  function trimLane(lane, sid) {
    if (lane && lane.items.length === 0 && !lane.active) lanes.delete(sid);
  }

  function removeAt(lane, sid, index) {
    if (!lane || index < 0 || index >= lane.items.length) return null;
    const [item] = lane.items.splice(index, 1);
    laneItems -= 1;
    trimLane(lane, sid);
    return item;
  }

  function findLaneItem(match) {
    for (const [sid, lane] of lanes) {
      for (let index = 0; index < lane.items.length; index += 1) {
        if (match(lane.items[index])) return { sid, lane, index, item: lane.items[index] };
      }
    }
    return null;
  }

  function findAsk(rid) {
    return typeof rid === "string" ? findLaneItem((item) => isAsk(item.body) && item.body.rid === rid) : null;
  }

  function hasKeyedBody(body) {
    if (!body?.rid && !isDeletion(body)) return false;
    return Boolean(findLaneItem((item) => sameKeyed(item.body, body)));
  }

  function laneRank(item) {
    if (isAsk(item.body) && item.body.rid && state.waits.has(item.body.rid)) return 3;
    if (isReply(item.body) || isDeletion(item.body)) return 2;
    return 1;
  }

  function makeLaneRoom() {
    while (laneItems >= CRITICAL_CAP) {
      let choice = null;
      for (const [sid, lane] of lanes) {
        for (let index = lane.active ? 1 : 0; index < lane.items.length; index += 1) {
          const item = lane.items[index];
          const rank = laneRank(item);
          if (!choice || rank < choice.rank || (rank === choice.rank && item.at < choice.item.at)) {
            choice = { sid, lane, index, item, rank };
          }
        }
      }
      if (!choice) return false;
      removeAt(choice.lane, choice.sid, choice.index);
    }
    return true;
  }

  function rememberAccepted(body) {
    if (!isObj(body)) return;
    if (typeof body.sid === "string") boundedSet(state.acceptedSessions, body.sid, true, SEEN_CAP);
    if (isAsk(body) && typeof body.rid === "string") boundedSet(state.acceptedRequests, body.rid, true, SEEN_CAP);
    markCloseDone(state, body);
  }

  function scheduleLanePump(delay = 0) {
    if (stopping) return;
    if (delay <= 0) {
      pumpLanes();
      return;
    }
    const at = mono() + delay;
    if (laneTimerState.timer && laneTimerState.at <= at) return;
    if (laneTimerState.timer) clearTimeout(laneTimerState.timer);
    laneTimerState.at = at;
    laneTimerState.timer = setTimeout(() => {
      laneTimerState.timer = null;
      pumpLanes();
    }, delay);
    if (typeof laneTimerState.timer?.unref === "function") laneTimerState.timer.unref();
  }

  function staleRetriedFinish(body) {
    if (!isEnding(body) || typeof body.sid !== "string") return false;
    const mark = turnMarks.get(body);
    return typeof mark === "number" && (state.busyBySession.get(body.sid) ?? 0) > mark;
  }

  function laneItemUseless(item) {
    const body = item.body;
    if (!isObj(body)) return true;
    if (isEphemeral(body) && mono() - item.at > PENDING_MAX_AGE_MS) return true;
    if (item.retried && staleRetriedFinish(body)) return true;
    if (isAsk(body)) {
      if (typeof body.rid === "string" && state.acceptedRequests.has(body.rid)) return true;
      if (typeof body.rid === "string" && !state.waits.has(body.rid)) return true;
    }
    if (isReply(body)) {
      const entry = typeof body.rid === "string" ? state.closedRequests.get(body.rid) : null;
      if (typeof body.rid === "string" && (!entry || entry.done)) return true;
      if (typeof body.rid === "string" && !state.acceptedRequests.has(body.rid)) {
        const ask = findAsk(body.rid);
        if (!ask || !ask.item.active) return true;
      }
      if (typeof body.rid !== "string" && typeof body.sid === "string" && !state.acceptedSessions.has(body.sid)) return true;
    }
    if (isDeletion(body) && typeof body.sid === "string" && !state.acceptedSessions.has(body.sid)) return true;
    return false;
  }

  function retryDelay(item) {
    return Math.min(MAX_RETRY_MS, MIN_RETRY_MS * 2 ** Math.min(Math.max(0, item.attempts - 1), 5));
  }

  function enqueueLane(body) {
    if (stopping || !makeLaneRoom()) return false;
    const sid = laneKey(body);
    const lane = laneOf(sid, true);
    lane.items.push({ body, at: mono(), notBefore: 0, attempts: 0, retried: false, active: false });
    laneItems += 1;
    pumpLanes();
    return true;
  }

  function finishLaneItem(lane, sid, outcome) {
    const item = lane.items[0];
    if (!item) return;
    item.active = false;
    lane.active = null;
    const drop = () => removeAt(lane, sid, 0);
    if (outcome === "permanent") {
      // A permanent refusal cannot become an acceptance. Do not let close memory repeat it forever.
      if (isReply(item.body) || isDeletion(item.body)) markCloseDone(state, item.body);
      drop();
    } else if (outcome === "accepted" || laneItemUseless(item)) {
      drop();
    } else {
      item.retried = true;
      item.attempts += 1;
      const wait = retryDelay(item);
      item.notBefore = mono() + wait;
      scheduleLanePump(wait);
    }
    pumpLanes();
  }

  function startLaneItem(lane, sid, item) {
    item.active = true;
    lane.active = item;
    const started = transmit(item.body, false, (outcome) => finishLaneItem(lane, sid, outcome));
    if (!started) {
      item.active = false;
      lane.active = null;
    }
  }

  function pumpLanes() {
    if (stopping || !runtime) return;
    const now = mono();
    let nextAt = Infinity;
    let roomSweep = true;
    while (roomSweep) {
      roomSweep = false;
      for (const [sid, lane] of lanes) {
        if (lane.active) continue;
        while (lane.items.length > 0 && laneItemUseless(lane.items[0])) {
          removeAt(lane, sid, 0);
          roomSweep = true;
        }
        const item = lane.items[0];
        if (!item) continue;
        if (item.notBefore > now) {
          nextAt = Math.min(nextAt, item.notBefore);
          continue;
        }
        if (inFlight >= MAX_URGENT_IN_FLIGHT) return;
        startLaneItem(lane, sid, item);
      }
    }
    if (Number.isFinite(nextAt)) scheduleLanePump(Math.max(1, nextAt - mono()));
  }

  function refresh() {
    if (refreshing) return refreshing;
    refreshing = readRuntimeFile(runtimeFile)
      .then((rt) => {
        generation += 1;
        runtime = rt;
        runtimeAt = mono();
        if (!rt) {
          failures += 1;
          lostRuntime = true;
          nextAttemptAt = mono() + backoff();
        }
      })
      .catch(() => { runtime = null; })
      .finally(() => {
        refreshing = null;
        flushVolume();
        pumpLanes();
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
    lostRuntime = true;
    nextAttemptAt = mono() + backoff();
    scheduleRetry();
  }

  function scheduleRetry(delay) {
    if (stopping || retryTimer || (volumePending.length === 0 && laneItems === 0)) return;
    const wait = delay ?? Math.max(0, nextAttemptAt - mono());
    retryTimer = setTimeout(() => {
      retryTimer = null;
      if (stopping) return;
      if (runtime) {
        flushVolume();
        pumpLanes();
      } else if (!refreshing) void refresh();
    }, wait);
    if (typeof retryTimer?.unref === "function") retryTimer.unref();
  }

  function transmit(body, low, finish, force = false) {
    if (!runtime || (stopping && !force)) return false;
    const rt = runtime;
    const gen = generation;
    inFlight += 1;
    if (low) quietInFlight += 1;
    let completed = false;
    let timer;
    const complete = (outcome) => {
      if (completed) return;
      completed = true;
      inFlight -= 1;
      if (low) quietInFlight -= 1;
      if (timer) clearTimeout(timer);
      try { finish(outcome); } catch { /* transport repair is best effort */ }
      pumpLanes();
    };
    // A transport that ignores the abort signal must not pin the lane forever.
    timer = setTimeout(() => {
      invalidate(gen);
      complete("transient");
    }, REQUEST_TIMEOUT_MS * 2);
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
    const networkFailed = () => {
      invalidate(gen);
      complete("transient");
    };
    const handle = (res) => {
      const status = isObj(res) && typeof res.status === "number" ? res.status : 204;
      try { const c = res?.body?.cancel?.(); if (c && typeof c.catch === "function") c.catch(() => {}); } catch { /* ignore */ }
      if (status >= 200 && status < 300) {
        failures = 0;
        rememberAccepted(body);
        if (lostRuntime) {
          // A dead or missing runtime is not recovery evidence. The first message the replacement
          // actually accepts is, and it causes exactly one recovery scan.
          lostRuntime = false;
          if (typeof onRecovery === "function") {
            try { onRecovery(); } catch { /* recovery is best effort */ }
          }
        }
        complete("accepted");
      } else if (status === 401 || status === 403 || status === 404 || status === 410) {
        networkFailed();
      } else if (status === 408 || status === 429 || status >= 500) {
        complete("transient");
      } else {
        complete("permanent");
      }
    };
    let pendingResponse;
    try {
      pendingResponse = transport(`http://127.0.0.1:${rt.port}/e/${rt.secret}`, init);
    } catch {
      networkFailed();
      return true;
    }
    const task = Promise.resolve(pendingResponse).then(handle, networkFailed).catch(() => {});
    tasks.add(task);
    void task.finally(() => tasks.delete(task));
    return true;
  }

  function sendVolume(body) {
    if (!runtime || stopping) return false;
    const low = lowPriority(body);
    if (low && quietInFlight >= MAX_QUIET_IN_FLIGHT) return false;
    if (inFlight >= MAX_IN_FLIGHT) return false;
    return transmit(body, low, () => {});
  }

  function enqueueVolume(body) {
    volumePending.push({ body, at: mono() });
    while (volumePending.length > PENDING_CAP) volumePending.shift();
    scheduleRetry();
  }

  function flushVolume() {
    if (!runtime || stopping) return;
    const now = mono();
    const batch = volumePending.splice(0, volumePending.length);
    for (const item of batch) {
      if (now - item.at <= PENDING_MAX_AGE_MS) sendVolume(item.body);
    }
  }

  function poke() {
    if (!stopping && !runtime && !refreshing && mono() >= nextAttemptAt) void refresh();
  }

  function available() {
    return runtime !== null;
  }

  function hasWork() {
    return laneItems > 0 || volumePending.length > 0;
  }

  function stayAlive() {
    aliveTimer = null;
    const now = mono();
    const waiting = new Set([...state.waits.values()].map((row) => row.sid));
    const entries = [];
    for (const [sid, turn] of [...running]) {
      if (now - turn.at > ALIVE_MAX_MS) running.delete(sid);
      else entries.push([sid, turn]);
    }
    poke();
    let more = false;
    if (entries.length > 0) {
      const found = aliveNext === null ? -1 : entries.findIndex(([sid]) => sid === aliveNext);
      const start = found >= 0 ? found : 0;
      const ordered = entries.slice(start).concat(entries.slice(0, start));
      let sent = 0;
      aliveNext = null;
      for (const [sid, turn] of ordered) {
        if (sent >= ALIVE_BATCH) {
          aliveNext = sid;
          more = true;
          break;
        }
        const heard = Math.max(turn.at, turn.aliveAt ?? 0);
        // A question is no work, and a turn heard of a moment ago needs no second word.
        if (!runtime || waiting.has(sid) || now - heard < aliveMs / 2) continue;
        const body = { ...wire("tokens", { sid, psid: turn.psid }), tok: 0 };
        if (!sendVolume(body)) {
          aliveNext = sid;
          more = true;
          break;
        }
        turn.aliveAt = now;
        sent += 1;
      }
    }
    watchTurns(more ? Math.min(ALIVE_ROUND_GAP_MS, Math.max(1, aliveMs / 4)) : runtime ? aliveMs : Math.max(20, aliveMs / 8));
  }

  // One unref'd timer, and only while a turn runs.
  function watchTurns(delay = aliveMs) {
    if (stopping || running.size === 0) { clearTimeout(aliveTimer); aliveTimer = null; return; }
    if (aliveTimer) return;
    aliveTimer = setTimeout(stayAlive, delay);
    if (typeof aliveTimer?.unref === "function") aliveTimer.unref();
  }

  function noteTurn(body) {
    if (body.type === "session.busy" || running.has(body.sid)) {
      const prior = running.get(body.sid);
      running.set(body.sid, { psid: body.psid, at: mono(), aliveAt: prior?.aliveAt ?? 0 });
    }
    if (isEnding(body) || body.type === "session.deleted") running.delete(body.sid);
    if (running.size > SEEN_CAP) running.delete(running.keys().next().value);
    watchTurns();
  }

  function retryCloses() {
    if (stopping) return;
    for (const row of state.waits.values()) {
      post(wire(row.type === "permission" ? "permission.asked" : "question.asked", {
        sid: row.sid,
        psid: row.psid,
        rid: row.rid,
      }));
    }
    for (const entry of state.closedRequests.values()) {
      if (entry.done) continue;
      post(wire(entry.row.type === "permission" ? "permission.replied" : "question.replied", {
        sid: entry.row.sid,
        psid: entry.row.psid,
        rid: entry.row.rid,
      }));
    }
    for (const [sid, gone] of state.deletedSessions) {
      if (!gone.done) post(wire("session.deleted", gone.psid ? { sid, psid: gone.psid } : { sid }));
    }
  }

  // The terminal word of an ending OpenCode process. It is a best-effort direct POST, not a
  // queued retry: after cleanup there must be no timer that can start it later.
  function postFinal(body) {
    if (!body || !runtime) return false;
    return transmit(body, false, () => {}, true);
  }

  function stop() {
    stopping = true;
    running.clear();
    volumePending.length = 0;
    lanes.clear();
    laneItems = 0;
    if (retryTimer) clearTimeout(retryTimer);
    retryTimer = null;
    if (laneTimerState.timer) clearTimeout(laneTimerState.timer);
    laneTimerState.timer = null;
    watchTurns();
  }

  function suppressIfAnsweredBeforeAsk(body) {
    if (!isReply(body) || typeof body.rid !== "string" || state.acceptedRequests.has(body.rid)) return false;
    const ask = findAsk(body.rid);
    if (ask?.item.active) return false;
    if (ask && !ask.item.active) removeAt(ask.lane, ask.sid, ask.index);
    const entry = state.closedRequests.get(body.rid);
    if (entry) entry.done = true;
    return true;
  }

  // Fire and forget. Never throws, never awaits, never logs, never reads a file.
  function post(body) {
    try {
      if (!body || stopping) return;
      if (typeof body.sid === "string") {
        noteTurn(body);
        state.sessions.delete(body.sid);
        if (body.type !== "session.deleted") state.sessions.set(body.sid, body.psid);
        if (state.sessions.size > SEEN_CAP) state.sessions.delete(state.sessions.keys().next().value);
        if (body.type === "session.busy") {
          const next = (state.busyBySession.get(body.sid) ?? 0) + 1;
          state.busyBySession.delete(body.sid);
          state.busyBySession.set(body.sid, next);
          if (state.busyBySession.size > SEEN_CAP) state.busyBySession.delete(state.busyBySession.keys().next().value);
        }
        turnMarks.set(body, state.busyBySession.get(body.sid) ?? 0);
      }
      if (runtime && mono() - runtimeAt > RUNTIME_TTL_MS && !refreshing) void refresh();
      if (isLaneBody(body)) {
        if (isAsk(body) && typeof body.rid === "string") {
          if (state.acceptedRequests.has(body.rid) || !state.waits.has(body.rid) || findAsk(body.rid)) return;
        }
        if ((isReply(body) || isDeletion(body)) && hasKeyedBody(body)) return;
        if (suppressIfAnsweredBeforeAsk(body)) return;
        enqueueLane(body);
        return;
      }
      if (runtime) {
        sendVolume(body);
        return;
      }
      enqueueVolume(body);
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

  function lanesSnapshot() {
    return [...lanes].map(([sid, lane]) => ({
      sid,
      items: lane.items.map((item) => ({
        body: item.body,
        at: item.at,
        notBefore: item.notBefore,
        attempts: item.attempts,
        retried: item.retried === true,
      })),
    }));
  }

  function adoptLanes(saved) {
    if (!Array.isArray(saved)) return;
    for (const savedLane of saved) {
      const sid = typeof savedLane?.sid === "string" ? savedLane.sid : "";
      for (const savedItem of Array.isArray(savedLane?.items) ? savedLane.items : []) {
        const body = savedItem?.body;
        if (!isLaneBody(body) || laneItems >= CRITICAL_CAP) continue;
        const lane = laneOf(sid, true);
        lane.items.push({
          body,
          at: typeof savedItem.at === "number" ? savedItem.at : mono(),
          notBefore: typeof savedItem.notBefore === "number" ? savedItem.notBefore : 0,
          attempts: Number.isFinite(savedItem.attempts) ? savedItem.attempts : 0,
          retried: savedItem.retried === true,
          active: false,
        });
        laneItems += 1;
      }
    }
    pumpLanes();
  }

  function runningSnapshot() {
    return [...running].map(([sid, turn]) => ({ sid, psid: turn.psid, at: turn.at, aliveAt: turn.aliveAt ?? 0 }));
  }

  function adoptRunning(saved) {
    if (!Array.isArray(saved)) return;
    for (const row of saved) {
      if (typeof row?.sid !== "string") continue;
      running.set(row.sid, {
        psid: typeof row.psid === "string" ? row.psid : undefined,
        at: typeof row.at === "number" ? row.at : mono(),
        aliveAt: typeof row.aliveAt === "number" ? row.aliveAt : 0,
      });
      if (running.size > SEEN_CAP) running.delete(running.keys().next().value);
    }
    watchTurns();
  }

  // Start one bounded read in the background. Events that arrive before it finishes are held
  // in their lane or the small volume queue, so plugin activation and every hook return without waiting.
  void refresh();

  return { post, state, settle, poke, available, stop, retryCloses, postFinal, hasWork, lanesSnapshot, adoptLanes, runningSnapshot, adoptRunning };
}
function dataRows(value) {
  // A list answer that is not the list shape (HTML, null, an object without data) is no evidence at all.
  if (Array.isArray(value)) return value;
  if (Array.isArray(value?.data)) return value.data;
  return null;
}

// The scan asks the server for its sessions once, then each of them for its open requests:
// OpenCode 2.6.7 answers the bare HTTP endpoints without a session id, but its plugin SDK
// methods do not, which the live proof of the one-call shape showed. A kind whose calls fail
// is incomplete evidence: it can rediscover asks but it closes nothing.
async function listOpenRequests(ctx, kinds = { permission: true, question: true }) {
  if (!isObj(ctx?.session) || typeof ctx.session.list !== "function") throw new Error("session list unavailable");
  const page = await ctx.session.list({ limit: SCAN_SESSION_LIMIT });
  const rows = dataRows(page);
  if (!rows) throw new Error("session list answer malformed");
  const truncated = rows.length >= SCAN_SESSION_LIMIT && Boolean(page?.cursor?.next);
  const open = new Map();
  const complete = { permission: kinds.permission === true && !truncated, question: kinds.question === true && !truncated };
  const scanSession = async (session) => {
    for (const [kind, call] of [
      ["permission", isObj(ctx.permission) && typeof ctx.permission.list === "function" ? () => ctx.permission.list({ sessionID: session }) : null],
      ["question", isObj(ctx.session.form) && typeof ctx.session.form.list === "function" ? () => ctx.session.form.list({ sessionID: session }) : null],
    ]) {
      if (!kinds[kind]) continue;
      if (!call) { complete[kind] = false; continue; }
      try {
        const rows = dataRows(await call());
        if (!rows) { complete[kind] = false; continue; }
        for (const row of rows) {
          const id = str(row?.id);
          if (!id) {
            complete[kind] = false;
            continue;
          }
          open.set(digest(id), { type: kind, session, id });
        }
      } catch {
        complete[kind] = false;
      }
    }
  };
  const sessionsToScan = rows.map((row) => str(row?.id)).filter(Boolean);
  for (let at = 0; at < sessionsToScan.length; at += SCAN_PARALLELISM) {
    await Promise.all(sessionsToScan.slice(at, at + SCAN_PARALLELISM).map((session) => scanSession(session)));
  }
  return { open, complete, sessions: rows, sessionKeys: new Set(sessionsToScan.map(digest)) };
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
    if (!id || sessionWasDeleted(runtime.state, id)) return;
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
        runtime.retryCloses();
      } catch {
        // swallow
      }
    },
    "tool.execute.after": async (input) => toolPost(runtime, input),
  };
}

// The server of one window (`--standalone`) reads its input only to learn that the window is gone. When
// the window crashed or was killed, it ends for that reason and no signal comes.
function windowGone() {
  try {
    return process.argv.includes("--stdio") && (process.stdin.readableEnded === true || process.stdin.destroyed === true);
  } catch {
    return false;
  }
}

// OpenCode cleans up its plugins for a reload and for its own end. Its end comes with a signal, or its
// window is gone; a reload has neither.
// One listener serves all projects of the process, each of which loads its own copy of this file. We
// listen only where OpenCode does, and once, so what a signal does stays the same.
function watchEnd() {
  const watch = isObj(globalThis.__busyholmEnd) ? globalThis.__busyholmEnd : (globalThis.__busyholmEnd = { users: 0 });
  if (watch.users === 0) {
    watch.ending = false;
    watch.onEnd = () => { watch.ending = true; };
    watch.signals = ["SIGTERM", "SIGINT", "SIGHUP"].filter((name) => process.listenerCount(name) > 0);
    for (const name of watch.signals) process.once(name, watch.onEnd);
  }
  watch.users += 1;
  return () => {
    watch.users -= 1;
    if (watch.users === 0) for (const name of watch.signals) process.off(name, watch.onEnd);
    return watch.ending || windowGone();
  };
}

// OpenCode 2 entry point. The event loop is fire-and-forget and the tool callback never throws:
// a Busyholm problem must not fail plugin activation, a model turn or a tool call.
async function setup(ctx) {
  let closed = false, runtime = null, scanInFlight = false, scanDue = false;
  let lightTimer = null, lightFailures = 0;
  let scanFailures = 0, scanRetryAt = 0, scanGeneration = 0, scanOrphanedAt = 0;
  let scanEpisode = 0;
  let scanKinds = { permission: true, question: true };
  const scanTold = new Map();
  // A scan that keeps failing or being raced waits longer each time: 5 s doubling to 5 minutes, reset by one good scan.
  const scanTiming = { roundMs: SCAN_ROUND_TIMEOUT_MS, retryMinMs: 5000, retryMaxMs: 300000, orphanMs: 600000, ...(isObj(ctx?.options?.scanTiming) ? ctx.options.scanTiming : {}) };
  function scanFailed() {
    scanFailures += 1;
    scanRetryAt = mono() + Math.min(scanTiming.retryMaxMs, scanTiming.retryMinMs * 2 ** (scanFailures - 1));
    scanDue = true;
    updateLight();
  }
  const registrations = [];
  const unwatchEnd = watchEnd();
  const controller = typeof AbortController === "function" ? new AbortController() : null;
  const hex64 = (value) => typeof value === "string" && /^[0-9a-f]{64}$/.test(value);
  const locationKey = digest(str(ctx?.location?.directory) ?? "");

  const askWire = (row) => wire(row.type === "permission" ? "permission.asked" : "question.asked", { sid: row.sid, psid: row.psid, rid: row.rid });
  const replyWire = (row) => wire(row.type === "permission" ? "permission.replied" : "question.replied", { sid: row.sid, psid: row.psid, rid: row.rid });
  // Nothing is posted after unload. Every scan/recovery post goes through this guard.
  const post = (body) => { if (!closed) postEvent(runtime, body); };
  const closePost = (row) => post(replyWire(row));

  // One light timer, unref'd, rebuilt when its inputs change, 5 s growing to 60 s. While Busyholm
  // is away it only re-reads the runtime file, never OpenCode. With nothing due there is no timer.
  function updateLight() {
    let need = !closed && scanDue;
    if (!closed) {
      for (const entry of runtime.state.closedRequests.values()) need = need || !entry.done;
      for (const gone of runtime.state.deletedSessions.values()) need = need || !gone.done;
      need = need || runtime.hasWork();
      if (!runtime.available()) need = need || runtime.state.waits.size > 0;
    }
    if (!need) {
      if (lightTimer) { clearTimeout(lightTimer); lightTimer = null; }
      return;
    }
    if (lightTimer) clearTimeout(lightTimer);
    const pokeDelay = Math.min(LIGHT_MAX_MS, LIGHT_MIN_MS * 2 ** Math.min(lightFailures, 4));
    let delay = pokeDelay;
    if (scanDue) {
      delay = Math.max(0, scanRetryAt - mono(), scanInFlight && scanOrphanedAt ? scanOrphanedAt + scanTiming.orphanMs - mono() : 0);
      if (!runtime.available()) delay = Math.min(delay, pokeDelay);
    }
    lightTimer = setTimeout(() => {
      lightTimer = null;
      if (closed) return;
      if (!runtime.available()) {
        lightFailures += 1;
        runtime.poke();
      }
      runtime.retryCloses();
      if (scanDue && mono() >= scanRetryAt) void scanOpenRequests();
      updateLight();
    }, delay);
    if (typeof lightTimer?.unref === "function") lightTimer.unref();
  }

  // The scan is rare: once when the plugin starts and once each time Busyholm comes back.
  async function scanOpenRequests() {
    if (closed || !runtime) return;
    // A round that never settles is given up as lost after 10 minutes; one new scan may start then, never two at once.
    if (scanInFlight && (!scanOrphanedAt || mono() - scanOrphanedAt < scanTiming.orphanMs)) return;
    scanInFlight = true;
    scanOrphanedAt = 0;
    const generation = (scanGeneration += 1);
    scanDue = false;
    let holdForRound = false;
    // One recovery episode may be tried again when a kind fails. Its discoveries are told once
    // across those tries; a fresh start or recovery may tell them again because the first copy
    // may never have reached Busyholm. The collector deduplicates a repeated keyed ask.
    try {
      for (let attempt = 0; attempt < 3 && !closed; attempt += 1) {
        // Every ask, answer, form end and session deletion raises the counter. If it moved while
        // the round was in flight, the result is thrown away whole and tried again.
        const eventsBefore = runtime.state.requestEvents;
        const waitsBefore = new Map(runtime.state.waits);
        const round = listOpenRequests(ctx, scanKinds);
        let settled = false;
        void Promise.resolve(round).then(() => { settled = true; }, () => { settled = true; });
        let listed = null;
        try {
          listed = await withTimeout(round, scanTiming.roundMs);
        } catch {
          // A round that hangs past its limit applies nothing. While its promise is young no new
          // scan starts, so calls never pile up; past the orphan window one new scan may start.
          if (!settled) {
            scanOrphanedAt = mono();
            void Promise.resolve(round).catch(() => {}).finally(() => {
              if (generation !== scanGeneration) return;
              scanInFlight = false;
              scanOrphanedAt = 0;
              updateLight();
            });
            holdForRound = true;
          }
          break;
        }
        if (closed) return;
        if (runtime.state.requestEvents !== eventsBefore) continue;
        for (const session of listed.sessions) {
          if (!sessionWasDeleted(runtime.state, str(session?.id))) learnParent(runtime.state, str(session?.id), str(session?.parentID));
        }
        for (const [key, raw] of listed.open) {
          if (runtime.state.closedRequests.has(key) || sessionWasDeleted(runtime.state, raw.session)) continue;
          const row = requestRow(runtime.state, raw.type, raw.session, raw.id);
          runtime.state.waits.set(key, row);
          if (runtime.state.waits.size > SEEN_CAP) runtime.state.waits.delete(runtime.state.waits.keys().next().value);
          if (scanTold.get(key) !== scanEpisode) {
            scanTold.set(key, scanEpisode);
            if (scanTold.size > SEEN_CAP) scanTold.delete(scanTold.keys().next().value);
            post(askWire(row));
          }
        }
        // A wait whose session was scanned and whose kind is complete evidence, but that the
        // server no longer lists, is over. Everything else stays open: missing rows prove nothing.
        for (const [key, row] of waitsBefore) {
          if (!row.sid || !listed.sessionKeys.has(row.sid)) continue;
          if (!listed.open.has(key) && listed.complete[row.type] === true) {
            closeRow(runtime.state, key, row);
            closePost(row);
          }
        }
        const missing = {
          permission: scanKinds.permission === true && listed.complete.permission !== true,
          question: scanKinds.question === true && listed.complete.question !== true,
        };
        if (missing.permission || missing.question) {
          scanKinds = missing;
          scanFailed();
          return;
        }
        scanKinds = { permission: true, question: true };
        lightFailures = 0;
        scanFailures = 0;
        updateLight();
        return;
      }
      if (!closed) scanFailed();
    } finally {
      if (!holdForRound) scanInFlight = false;
    }
  }
  // Busyholm is back: undelivered closes go first, then the scan's asks.
  function recovered() {
    if (closed) return;
    lightFailures = 0;
    runtime.retryCloses();
    scanEpisode += 1;
    scanKinds = { permission: true, question: true };
    void scanOpenRequests();
    updateLight();
  }

  runtime = startRuntime(isObj(ctx) ? ctx.options : null, recovered);

  // A reload of the plugin file is not a restart of the server: OpenCode keeps its requests,
  // and the same process still runs, so the memory of the instance before can be handed over.
  // A server restart is a new process and starts empty, as its empty request list expects.
  const handoffRoot = isObj(globalThis.__busyholmHandoff) ? globalThis.__busyholmHandoff : null;
  const handoff = handoffRoot ? handoffRoot[locationKey] : null;
  if (handoffRoot) delete handoffRoot[locationKey];
  for (const [sid, psid] of Array.isArray(handoff?.sessions) ? handoff.sessions : []) {
    if (hex64(sid)) runtime.state.sessions.set(sid, hex64(psid) ? psid : undefined);
  }
  const rowOk = (row) => isObj(row) && (row.type === "permission" || row.type === "question") && hex64(row.rid) && hex64(row.sid) && (row.psid === undefined || hex64(row.psid));
  if (isObj(handoff)) {
    for (const row of Array.isArray(handoff.waits) ? handoff.waits : []) {
      if (rowOk(row)) runtime.state.waits.set(row.rid, { type: row.type, sid: row.sid, psid: row.psid, rid: row.rid });
    }
    for (const entry of Array.isArray(handoff.closes) ? handoff.closes : []) {
      if (rowOk(entry?.row)) runtime.state.closedRequests.set(entry.row.rid, { row: entry.row, done: entry.done === true });
    }
    for (const item of Array.isArray(handoff.deleted) ? handoff.deleted : []) {
      const sid = typeof item === "string" ? item : str(item?.sid);
      const psid = isObj(item) ? str(item.psid) : null;
      if (hex64(sid)) {
        runtime.state.deletedSessions.set(sid, {
          psid: hex64(psid) ? psid : null,
          done: isObj(item) && item.done === true,
        });
      }
    }
    for (const sid of Array.isArray(handoff.acceptedSessions) ? handoff.acceptedSessions : []) {
      if (hex64(sid)) runtime.state.acceptedSessions.set(sid, true);
    }
    for (const rid of Array.isArray(handoff.acceptedRequests) ? handoff.acceptedRequests : []) {
      if (hex64(rid)) runtime.state.acceptedRequests.set(rid, true);
    }
    while (runtime.state.deletedSessions.size > SEEN_CAP) runtime.state.deletedSessions.delete(runtime.state.deletedSessions.keys().next().value);
    while (runtime.state.acceptedSessions.size > SEEN_CAP) runtime.state.acceptedSessions.delete(runtime.state.acceptedSessions.keys().next().value);
    while (runtime.state.acceptedRequests.size > SEEN_CAP) runtime.state.acceptedRequests.delete(runtime.state.acceptedRequests.keys().next().value);
    runtime.adoptLanes(handoff.lanes);
    runtime.adoptRunning(handoff.running);
  }
  runtime.retryCloses();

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
              post(fromEvent(event, runtime.state));
              runtime.retryCloses();
              updateLight();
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
  void scanOpenRequests();

  return async () => {
    closed = true;
    const handedLanes = runtime.lanesSnapshot();
    const handedRunning = runtime.runningSnapshot();
    runtime.stop();
    if (lightTimer) clearTimeout(lightTimer);
    lightTimer = null;
    try { controller?.abort(); } catch { /* already stopped */ }
    for (const registration of registrations) {
      try {
        const done = registration.dispose();
        if (done && typeof done.catch === "function") done.catch(() => {});
      } catch {
        // swallow
      }
    }
    // Hand the memory to the next instance of this plugin in this process. Only fingerprints
    // ever live in it, and a process end takes it away with everything else.
    const ending = unwatchEnd();
    if (!ending && (runtime.state.sessions.size > 0 || runtime.state.waits.size > 0 || runtime.state.closedRequests.size > 0 || runtime.state.deletedSessions.size > 0 || handedLanes.length > 0 || handedRunning.length > 0)) {
      const root = isObj(globalThis.__busyholmHandoff) ? globalThis.__busyholmHandoff : (globalThis.__busyholmHandoff = {});
      root[locationKey] = {
        waits: [...runtime.state.waits.values()],
        closes: [...runtime.state.closedRequests.values()],
        sessions: [...runtime.state.sessions],
        deleted: [...runtime.state.deletedSessions].map(([sid, gone]) => ({ sid, psid: gone.psid, done: gone.done === true })),
        acceptedSessions: [...runtime.state.acceptedSessions.keys()],
        acceptedRequests: [...runtime.state.acceptedRequests.keys()],
        lanes: handedLanes,
        running: handedRunning,
      };
    }
    try {
      // A plugin unload is not the end of the OpenCode sessions, so a reload says nothing. When
      // OpenCode itself ends, its sessions and their questions are over. The app cannot see that
      // while another OpenCode runs, and OpenCode does not cancel every question: say it here.
      if (ending) for (const [sid, psid] of [...runtime.state.sessions]) runtime.postFinal(wire("session.deleted", { sid, psid }));
      await runtime.settle(100);
    } catch {
      // swallow
    }
  };
}

export default { id: "busyholm", server, setup };
