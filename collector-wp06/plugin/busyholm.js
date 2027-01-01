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
//   pid       the number of this OpenCode process, so its questions go when it is gone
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
// Separate bounds: a burst of short-lived work cannot evict a wait or its answer.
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
  body.pid = process.pid;
  return body;
}

// sid plus, for a subagent session whose parent we have seen, psid.
function ids(state, id) {
  const sid = digest(id);
  return { sid, psid: state.parents.get(sid) };
}

function remember(map, key, value, cap = SEEN_CAP) {
  map.delete(key);
  map.set(key, value);
  if (map.size > cap) map.delete(map.keys().next().value);
}

// Every project location of one OpenCode server receives the same terminal step event. The
// message identity is process-wide, so only the first copy to see that message counts its tokens.
function countedTokenMessages() {
  return globalThis.__busyholmCountedTokenMessagesV1 ??= new Map();
}

function learnParent(state, id, parent) {
  if (id && parent) remember(state.parents, digest(id), digest(parent), SEEN_CAP * 2);
}

function requestRow(state, type, session, id) {
  // Only fingerprints are kept: the raw session and request ids never stay in memory.
  return { type, rid: id ? digest(id) : undefined, at: mono(), sent: false, ...ids(state, session) };
}

// An unkeyed permission or form has a local slot, never a made-up wire id.
const requestKey = ({ rid, type, sid }) => rid ?? `${type.split(".")[0]}:${sid}`;

function rememberRow(state, row) {
  const key = requestKey(row);
  if (state.waits.has(key) || state.closing.has(key) || state.waits.size >= SEEN_CAP ||
      state.waits.size + state.closing.size >= SEEN_CAP * 2) return false;
  state.requestEvents += 1;
  state.closedRequests.delete(key);
  state.waits.set(key, row);
  return true;
}

function askRequest(state, type, session, id) {
  const row = requestRow(state, type, session, id);
  return rememberRow(state, row) ? wire(`${type}.asked`, row) : null;
}

const sessionWasDeleted = (state, id) => Boolean(id) && state.deletedSessions.has(digest(id));

function endWaits(state, sid) {
  state.requestEvents += 1; // Discard a scan that still saw the stopped turn's questions.
  for (const [key, row] of state.waits) if (row.sid === sid) state.waits.delete(key);
}

function closeRow(state, row) {
  const key = requestKey(row);
  state.waits.delete(key);
  state.closing.set(key, row);
  return wire(`${row.type}.replied`, row);
}

function retireClose(state, row) {
  const key = requestKey(row);
  state.closing.delete(key);
  remember(state.closedRequests, key, true);
}

function closeRequest(state, type, session, id) {
  state.requestEvents += 1;
  const sid = digest(session);
  let row;
  if (id) {
    const rid = digest(id);
    row = state.waits.get(rid);
    if (!row) remember(state.closedRequests, rid, true);
  } else {
    for (const wait of state.waits.values()) {
      if (wait.sid !== sid || wait.type !== type) continue;
      if (row) return null; // Do not guess which parallel request was answered.
      row = wait;
    }
  }
  return row?.sid === sid && row.type === type ? closeRow(state, row) : null;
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

// OpenCode 1 waits for a usage limit as it waits after a broken stream or a busy provider: as a retry.
// Only its own word for a spent plan, or a message that says "usage limit", is one. The message goes nowhere.
function isUsageLimit(status) {
  if (status.type !== "retry") return false;
  const reason = isObj(status.action) ? status.action.reason : null;
  return reason === "free_tier_limit" || reason === "account_rate_limit" || /\busage[ _]limits?(?![a-z])/i.test(str(status.message) ?? "");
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
      state.parents.delete(digest(id));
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
      const key = digest(id);
      endWaits(state, key);
      const gone = ids(state, id);
      state.parents.delete(key);
      remember(state.deletedSessions, key, true);
      return wire("session.deleted", gone);
    }
    case "session.execution.started":
    case "session.status": {
      const id = str(props.sessionID);
      if (!id || sessionWasDeleted(state, id)) return null;
      if (event.type === "session.execution.started") return wire("session.busy", ids(state, id));
      const status = isObj(props.status) ? props.status : {};
      if (isUsageLimit(status)) return wire("session.limited", ids(state, id));
      return status.type === "busy" ? wire("session.busy", ids(state, id)) : null;
    }
    case "session.execution.succeeded":
    case "session.idle":
    case "session.execution.failed":
    case "session.execution.interrupted":
    case "session.error": {
      const id = str(props.sessionID);
      if (!id || sessionWasDeleted(state, id)) return null;
      const session = ids(state, id);
      // OpenCode 1 can report a bad command during another tool's wait. Only idle ends it.
      if (event.type !== "session.error") endWaits(state, session.sid);
      if (event.type === "session.idle" || event.type === "session.execution.succeeded") return wire("session.idle", session);
      const error = event.type === "session.execution.interrupted" ? "aborted" : errorClassOf(props.error);
      return wire("session.error", { ...session, error });
    }
    case "permission.asked":
    case "permission.updated":
    case "permission.v2.asked":
    case "question.asked":
    case "question.v2.asked": {
      const id = str(props.sessionID);
      const req = str(props.id);
      if (!id || sessionWasDeleted(state, id)) return null;
      return askRequest(state, event.type.startsWith("question") ? "question" : "permission", id, req);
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
      if (event.type === "form.created") return askRequest(state, "question", id, req);
      return closeRequest(state, "question", id, req);
    }
    case "permission.replied":
    case "permission.v2.replied":
    case "question.replied":
    case "question.v2.replied":
    case "question.rejected":
    case "question.v2.rejected": {
      const id = str(props.sessionID);
      const req = str(props.requestID) ?? str(props.permissionID) ?? str(props.id);
      if (!id || sessionWasDeleted(state, id)) return null;
      return closeRequest(state, event.type.startsWith("question") ? "question" : "permission", id, req);
    }
    case "session.step.ended":
    case "session.step.failed": {
      // OpenCode 2 names the assistant message whose model call ended here. Count that message
      // once in this process, no matter how many project plugin copies receive its event.
      const sid = str(props.sessionID);
      const mid = str(props.assistantMessageID);
      const t = isObj(props.tokens) ? props.tokens : null;
      if (!sid || !mid || !t || sessionWasDeleted(state, sid)) return null;
      const cache = isObj(t.cache) ? t.cache : {};
      const total = count(t.input) + count(t.output) + count(t.reasoning) + count(cache.read) + count(cache.write);
      if (total <= 0) return null;
      const key = digest(`${sid}\0${mid}`);
      const counted = countedTokenMessages();
      if (counted.has(key)) return null;
      remember(counted, key, true, SEEN_CAP * 2);
      return wire("tokens", { ...ids(state, sid), tok: total });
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

function startRuntime(options, onRecovery, previous) {
  const opts = isObj(options) ? options : {};
  const runtimeFile = typeof opts.runtimeFile === "string" ? opts.runtimeFile : defaultRuntimeFile();
  const transport = typeof opts.transport === "function" ? opts.transport : (url, init) => fetch(url, init);
  // Only fingerprinted state crosses a reload. Timers, transports and ownership of
  // in-flight requests belong to this instance, not to the lane.
  const state = previous?.state ?? {
    parents: new Map(), sessions: new Map(), deletedSessions: new Map(),
    waits: new Map(), closing: new Map(), closedRequests: new Map(), requestEvents: 0,
    lanes: new Map(), running: new Map(), temporary: 0, deletions: 0,
  };
  state.tokensByMessage = new Map();
  const tasks = new Set();
  const { lanes, running } = state;
  if (previous?.running) for (const [sid, turn] of previous.running) running.set(sid, { ...turn });
  const active = new Set();
  const aliveMs = Number.isFinite(options?.aliveMs) ? options.aliveMs : ALIVE_MS;
  const aliveRoundGapMs = Number.isFinite(options?.aliveRoundGapMs) ? options.aliveRoundGapMs : ALIVE_ROUND_GAP_MS;
  let aliveTimer = null, aliveNext = null, stopping = false;
  // Cached primitives only: the hooks never touch the file system.
  let runtime = null, runtimeAt = 0, refreshing = null, retryTimer = null, inFlight = 0, quietInFlight = 0;
  let lostRuntime = false; // a missing file or failed runtime; the first accepted POST after it is the recovery
  let generation = 0; // bumps when the cached runtime is replaced or dropped
  let failures = 0; // consecutive failed generations; reset by a 2xx
  let nextAttemptAt = 0; // monotonic ms before which no new file read starts
  const volumePending = []; // token and tool bodies, held at most thirty seconds while there is no runtime
  const laneTimerState = { timer: null, at: 0 };
  const backoff = () => Math.min(MAX_RETRY_MS, MIN_RETRY_MS * 2 ** Math.max(0, Math.min(failures, 10) - 1));
  const lowPriority = (body) => body?.type === "tokens" && body.tok === 0;
  const isAsk = (body) => body?.type === "permission.asked" || body?.type === "question.asked";
  const isReply = (body) => body?.type === "permission.replied" || body?.type === "question.replied";
  const isDeletion = (body) => body?.type === "session.deleted";
  const isEnding = (body) => body?.type === "session.idle" || body?.type === "session.error";
  const isEphemeral = (body) => ["session.created", "session.busy", "session.limited"].includes(body?.type) || isEnding(body);
  const isLaneBody = (body) => isAsk(body) || isReply(body) || isDeletion(body) || isEphemeral(body);
  function scheduleLanePump(delay = 0) {
    if (stopping) return;
    if (delay <= 0) { pumpLanes(); return; }
    const at = mono() + delay;
    if (laneTimerState.timer && laneTimerState.at <= at) return;
    if (laneTimerState.timer) clearTimeout(laneTimerState.timer);
    laneTimerState.at = at;
    laneTimerState.timer = setTimeout(() => { laneTimerState.timer = null; pumpLanes(); }, delay);
    if (typeof laneTimerState.timer?.unref === "function") laneTimerState.timer.unref();
  }
  const deletionDeadline = ({ body, session, at }) =>
    isDeletion(body) && !session.sent ? at + PENDING_MAX_AGE_MS : Infinity;
  function obsolete(item, now) {
    const { body, row, session, at, attempts, turn } = item;
    if (isAsk(body)) return state.waits.get(requestKey(row)) !== row;
    if (isReply(body)) return !row.sent;
    if (isDeletion(body)) return now >= deletionDeadline(item);
    return now - at >= PENDING_MAX_AGE_MS || (attempts && isEnding(body) && session.turn > turn);
  }
  function removeHead(lane) {
    const { body, row } = lane.shift();
    if (!lane.length) lanes.delete(body.sid);
    if (isReply(body)) retireClose(state, row);
    else if (isDeletion(body)) state.deletions -= 1;
    else if (row) row.queued = false;
    else state.temporary -= 1;
  }
  function enqueueLane(body, session) {
    const lane = lanes.get(body.sid) ?? [];
    const row = isAsk(body) ? state.waits.get(requestKey(body)) : isReply(body) ? state.closing.get(requestKey(body)) : null;
    // A blocked head must not accumulate obsolete asks behind it.
    if (isReply(body) || isDeletion(body) || isEnding(body)) {
      for (let i = lane.length - 1; i >= (active.has(lane) ? 1 : 0); i--) {
        const queued = lane[i];
        if (isAsk(queued.body) && state.waits.get(requestKey(queued.row)) !== queued.row) lane.splice(i, 1);
      }
      if (!lane.length) lanes.delete(body.sid);
      if (isReply(body) && !row.sent) return retireClose(state, row);
    }
    if (isDeletion(body)) {
      if (state.deletions >= SEEN_CAP) return;
      state.deletions += 1;
    } else if (isAsk(body)) {
      if (row.queued) return;
      row.queued = true;
    } else if (!row) {
      if (state.temporary >= SEEN_CAP) pumpLanes();
      if (state.temporary >= SEEN_CAP) return;
      state.temporary += 1;
    }
    lane.push({ body, row, session, turn: session.turn, at: mono(), notBefore: 0, attempts: 0 });
    lanes.set(body.sid, lane);
    pumpLanes();
  }
  function startLaneItem(lane) {
    const item = lane[0];
    const { body, row, session } = item;
    const ask = isAsk(body);
    const wasSent = row?.sent;
    if (ask) row.sent = true;
    active.add(lane);
    item.attempts += 1;
    transmit(body, false, (outcome) => {
      active.delete(lane);
      // A refusal cancels only this attempt. Losing a response proves nothing
      // about this attempt, and neither can undo an earlier delivery.
      if (ask && outcome !== "accepted" && outcome !== "unknown") row.sent = wasSent;
      if (outcome === "accepted" || outcome === "permanent") removeHead(lane);
      else item.notBefore = mono() + Math.min(MAX_RETRY_MS, MIN_RETRY_MS * 2 ** Math.min(item.attempts - 1, 5));
    }, isDeletion(body) ? null : session); // A deletion cannot announce its own session.
  }
  function pumpLanes() {
    if (stopping) return;
    const now = mono();
    let nextAt = Infinity;
    for (const lane of lanes.values()) {
      if (state.temporary >= SEEN_CAP) for (let i = lane.length - 1; i > 0; i--) {
        if (isEphemeral(lane[i].body) && obsolete(lane[i], now)) { lane.splice(i, 1); state.temporary -= 1; }
      }
      if (active.has(lane)) continue;
      while (lane.length && obsolete(lane[0], now)) removeHead(lane);
      if (!lane.length || !runtime) continue;
      const item = lane[0];
      if (item.notBefore > now) nextAt = Math.min(nextAt, item.notBefore, deletionDeadline(item));
      else if (inFlight < MAX_URGENT_IN_FLIGHT) startLaneItem(lane);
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
    generation += 1; runtime = null; failures += 1; lostRuntime = true;
    nextAttemptAt = mono() + backoff();
  }
  function scheduleRetry() {
    if (stopping || runtime || retryTimer || (volumePending.length === 0 && lanes.size === 0)) return;
    let due = nextAttemptAt;
    for (const lane of lanes.values()) if (!active.has(lane)) due = Math.min(due, deletionDeadline(lane[0]));
    retryTimer = setTimeout(() => {
      retryTimer = null;
      if (stopping) return;
      if (runtime || due < nextAttemptAt) {
        flushVolume();
        pumpLanes();
        scheduleRetry(); // Expiry can precede the next allowed runtime read.
      } else if (!refreshing) void refresh();
    }, Math.max(0, due - mono()));
    if (typeof retryTimer?.unref === "function") retryTimer.unref();
  }
  function transmit(body, low, finish, session, force = false) {
    if (!runtime || (stopping && !force)) return false;
    const rt = runtime;
    const gen = generation;
    inFlight += 1;
    // Count possible receipts, since a concurrent token POST can also name
    // this session. A refusal only subtracts its own attempt.
    if (session) session.sent += 1;
    if (low) quietInFlight += 1;
    let completed = false;
    let timer, task;
    const complete = (outcome) => {
      if (completed) return;
      completed = true;
      inFlight -= 1;
      if (low) quietInFlight -= 1;
      if (timer) clearTimeout(timer);
      tasks.delete(task);
      if (stopping) return;
      if (session && outcome !== "accepted" && outcome !== "unknown") session.sent -= 1;
      try { finish(outcome); } catch { /* transport repair is best effort */ }
      pumpLanes();
      scheduleRetry();
    };
    // A transport that ignores the abort signal must not pin the lane forever.
    timer = setTimeout(() => {
      invalidate(gen);
      complete("unknown");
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
      if (completed) return;
      invalidate(gen);
      complete("unknown");
    };
    const handle = (res) => {
      const status = isObj(res) && typeof res.status === "number" ? res.status : 204;
      try { const c = res?.body?.cancel?.(); if (c && typeof c.catch === "function") c.catch(() => {}); } catch { /* ignore */ }
      if (completed) return;
      if (status >= 200 && status < 300) {
        failures = 0;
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
        invalidate(gen);
        complete("transient");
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
    task = Promise.resolve(pendingResponse).then(handle, networkFailed).catch(networkFailed);
    tasks.add(task);
    return true;
  }
  function sendVolume(body) {
    if (!runtime || stopping) return false;
    const low = lowPriority(body);
    if ((low && quietInFlight >= MAX_QUIET_IN_FLIGHT) || inFlight >= MAX_IN_FLIGHT) return false;
    return transmit(body, low, () => {}, state.sessions.get(body.sid));
  }
  function enqueueVolume(body) {
    volumePending.push({ body, at: mono() });
    while (volumePending.length > PENDING_CAP) volumePending.shift();
    scheduleRetry();
  }
  function flushVolume() {
    if (!runtime || stopping) return;
    const now = mono(), batch = volumePending.splice(0, volumePending.length);
    for (const item of batch) if (now - item.at <= PENDING_MAX_AGE_MS) sendVolume(item.body);
  }
  const poke = () => { if (!stopping && !runtime && !refreshing && mono() >= nextAttemptAt) void refresh(); };
  const available = () => runtime !== null;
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
        // A turn that waits for a usage limit does not work. Saying so again also tells a Busyholm that came back.
        // This repeat goes through post, so noteTurn renews the turn and the two-hour border does not end a real limit wait.
        if (turn.limited) { post(wire("session.limited", { sid, psid: turn.psid })); continue; }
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
    clearTimeout(aliveTimer);
    aliveTimer = null;
    watchTurns(more ? Math.min(aliveRoundGapMs, Math.max(1, aliveMs / 4)) : runtime ? aliveMs : Math.max(20, aliveMs / 8));
  }
  // One unref'd timer, and only while a turn runs.
  function watchTurns(delay = aliveMs) {
    if (stopping || running.size === 0) { clearTimeout(aliveTimer); aliveTimer = null; return; }
    if (aliveTimer) return;
    aliveTimer = setTimeout(stayAlive, delay);
    if (typeof aliveTimer?.unref === "function") aliveTimer.unref();
  }
  function noteTurn(body) {
    if (body.type === "session.limited" || body.type === "session.busy" || running.has(body.sid)) {
      const prior = running.get(body.sid);
      const limited = body.type === "session.limited" || ((isAsk(body) || isReply(body)) && prior?.limited === true);
      running.set(body.sid, { psid: body.psid, at: mono(), aliveAt: prior?.aliveAt ?? 0, limited });
    }
    if (isEnding(body) || body.type === "session.deleted") running.delete(body.sid);
    if (running.size > SEEN_CAP) running.delete(running.keys().next().value);
    watchTurns();
  }
  // The terminal word of an ending OpenCode process. It is a best-effort direct POST, not a
  // queued retry: after cleanup there must be no timer that can start it later.
  const postFinal = (body) => body && runtime ? transmit(body, false, () => {}, null, true) : false;
  function stop() {
    stopping = true;
    state.tokensByMessage.clear();
    if (retryTimer) clearTimeout(retryTimer);
    if (laneTimerState.timer) clearTimeout(laneTimerState.timer);
    retryTimer = null; laneTimerState.timer = null;
    watchTurns();
  }
  // Fire and forget. Never throws, never awaits, never logs, never reads a file.
  function post(body) {
    try {
      if (!body || stopping) return;
      noteTurn(body);
      const session = state.sessions.get(body.sid) ?? { sent: 0, turn: 0 };
      session.psid = body.psid;
      if (body.type === "session.busy") session.turn += 1;
      if (isDeletion(body)) {
        state.sessions.delete(body.sid);
        for (let i = volumePending.length - 1; i >= 0; i--) {
          if (volumePending[i].body.sid === body.sid) volumePending.splice(i, 1);
        }
      } else {
        state.sessions.delete(body.sid);
        state.sessions.set(body.sid, session);
        if (state.sessions.size > SEEN_CAP) {
          const waiting = new Set([...state.waits.values()].map(row => row.sid));
          for (const sid of state.sessions.keys()) {
            if (!waiting.has(sid) && !lanes.has(sid) && sid !== body.sid) { state.sessions.delete(sid); break; }
          }
        }
      }
      if (runtime && mono() - runtimeAt > RUNTIME_TTL_MS && !refreshing) void refresh();
      if (isLaneBody(body)) {
        enqueueLane(body, session);
        if (!runtime && !refreshing && mono() >= nextAttemptAt) void refresh();
        else if (!runtime) scheduleRetry();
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
      await Promise.race([Promise.allSettled([...tasks]), new Promise((resolve) => setTimeout(resolve, Math.min(10, left)))]);
    }
    return true;
  }
  // Start one bounded read in the background. Events that arrive before it finishes are held
  // in their lane or the small volume queue, so plugin activation and every hook return without waiting.
  void refresh();
  watchTurns();
  return { post, state, settle, poke, available, stop, postFinal };
}
function dataRows(value) {
  // A list answer that is not the list shape (HTML, null, an object without data) is no evidence at all.
  if (Array.isArray(value)) return value;
  return Array.isArray(value?.data) ? value.data : null;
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
          if (!id) complete[kind] = false;
          else open.set(digest(id), { type: kind, session, id });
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
  "session.step.ended",
  "session.step.failed",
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
        runtime.post(fromEvent(isObj(input) ? input.event : null, runtime.state));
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
  const directoryKey = str(ctx?.location?.directory) ?? "";
  const workspaceKey = str(ctx?.location?.workspaceID);
  const locationKey = digest(workspaceKey ? `${directoryKey}\0${workspaceKey}` : directoryKey);
  // One light timer, unref'd, rebuilt when its inputs change, 5 s growing to 60 s. While Busyholm
  // is away it only re-reads the runtime file, never OpenCode. With nothing due there is no timer.
  function updateLight() {
    const need = !closed && (scanDue || (!runtime.available() && runtime.state.waits.size > 0));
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
        for (const session of [...listed.sessions].reverse()) {
          if (!sessionWasDeleted(runtime.state, str(session?.id))) learnParent(runtime.state, str(session?.id), str(session?.parentID));
        }
        for (const [key, raw] of listed.open) {
          const state = runtime.state;
          if (state.closedRequests.has(key) || state.closing.has(key) || sessionWasDeleted(state, raw.session)) continue;
          let row = state.waits.get(key);
          if (!row) {
            row = requestRow(state, raw.type, raw.session, raw.id);
            if (!rememberRow(state, row)) continue;
          }
          if (scanTold.get(key) !== scanEpisode) {
            scanTold.set(key, scanEpisode);
            if (scanTold.size > SEEN_CAP) scanTold.delete(scanTold.keys().next().value);
            runtime.post(wire(`${row.type}.asked`, row));
          }
        }
        // A wait whose session was scanned and whose kind is complete evidence, but that the
        // server no longer lists, is over. Everything else stays open: missing rows prove nothing.
        for (const [key, row] of waitsBefore) {
          if (!row.rid) continue;
          if (!row.sid || !listed.sessionKeys.has(row.sid)) continue;
          if (!listed.open.has(key) && listed.complete[row.type] === true) {
            // A question seen only a moment before the scan may be newer than the server's list
            // evidence. Losing it is worse than closing a truly answered one a little later.
            if (!inherited.has(row) && mono() - row.at < 250) continue;
            runtime.post(closeRow(runtime.state, row));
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
  // Busyholm is back. The scan's asks join the tails of existing lanes.
  function recovered() {
    if (closed) return;
    lightFailures = 0;
    scanEpisode += 1;
    scanKinds = { permission: true, question: true };
    void scanOpenRequests();
    updateLight();
  }
  // A live copy still owns its queues. Only a stopped copy can pass them on intact.
  const handoffs = globalThis.__busyholmLanesV1 ??= new Map();
  runtime = startRuntime(ctx?.options, recovered, handoffs.get(locationKey));
  const live = { running: runtime.state.running };
  remember(handoffs, locationKey, live);
  const inherited = new WeakSet(runtime.state.waits.values());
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
              runtime.post(fromEvent(event, runtime.state));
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
    if (handoffs.get(locationKey) === live) {
      if (ending) handoffs.delete(locationKey);
      else remember(handoffs, locationKey, { state: runtime.state });
    }
    try {
      // A plugin unload is not the end of the OpenCode sessions, so a reload says nothing. When
      // OpenCode itself ends, its sessions and their questions are over. The app cannot see that
      // while another OpenCode runs, and OpenCode does not cancel every question: say it here.
      if (ending) for (const [sid, session] of runtime.state.sessions) {
        if (session.sent) runtime.postFinal(wire("session.deleted", { sid, psid: session.psid }));
      }
      await runtime.settle(100);
    } catch {
      // swallow
    }
  };
}

export default { id: "busyholm", server, setup };
