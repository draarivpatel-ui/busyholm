//! OpenCode plugin wire format to AgentEvent v1 (the receiver side of `plugin/busyholm.js`).
//!
//! The body is parsed into a closed struct: any key that is not on the allowlist, any value
//! of the wrong shape and any id that is not a SHA-256 digest is `InvalidPayload`. Session
//! digests are turned into the salted instance id by the collector's hasher, so the raw
//! OpenCode id is never held by this side at all.
use collector::{Adapter, AdapterContext, AdapterError};
use busyholm_contracts::{
    agent_event::{EndReason, ErrorClass, EventDetail, EventKind, EventSource, StopReason},
    common::{Activity, Confidence, Host, Tool},
    AgentEvent,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

use crate::build::{detail, Builder};
use crate::ident::Identity;

const MAX_BODY: usize = 4096;
const ALLOWED_KEYS: &[&str] = &["v", "agent", "type", "sid", "psid", "rid", "activity", "error", "tok", "et", "pid"];
const ET_MIN: u64 = 946_684_800_000;
const ET_MAX: u64 = 4_102_444_800_000;
const TOK_MAX: u64 = 1_000_000_000;

fn is_digest(v: &Value) -> Option<&str> {
    let s = v.as_str()?;
    (s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then_some(s)
}

/// The process that speaks for the session. It never leaves this adapter.
fn pid_of(body: &Value) -> Option<u32> {
    body.get("pid")?.as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0)
}

fn activity(s: &str) -> Option<Activity> {
    Some(match s {
        "shell" => Activity::Shell,
        "edit" => Activity::Edit,
        "read" => Activity::Read,
        "web" => Activity::Web,
        "delegate" => Activity::Delegate,
        "other" => Activity::Other,
        _ => return None,
    })
}

/// `Ok(None)` is an interrupt; `Ok(Some(class))` an error class.
fn error_class(s: &str) -> Option<Option<ErrorClass>> {
    Some(match s {
        "aborted" => None,
        "auth" => Some(ErrorClass::Auth),
        "server_error" => Some(ErrorClass::ServerError),
        "max_output_tokens" => Some(ErrorClass::MaxOutputTokens),
        "network" => Some(ErrorClass::Network),
        "unknown" => Some(ErrorClass::Unknown),
        _ => return None,
    })
}

/// Map one POSTed plugin body. Strict: unknown keys, wrong types and oversize bodies are
/// `InvalidPayload`. Nothing from the body except the mapped enums and hashed ids survives.
pub fn map_wire(body: &[u8], ids: &dyn Identity, now_ms: u64, root: &str) -> Result<Vec<AgentEvent>, AdapterError> {
    const BAD: AdapterError = AdapterError::InvalidPayload;
    if body.is_empty() || body.len() > MAX_BODY {
        return Err(BAD);
    }
    let v: Value = serde_json::from_slice(body).map_err(|_| BAD)?;
    let obj = v.as_object().ok_or(BAD)?;
    if obj.keys().any(|k| !ALLOWED_KEYS.contains(&k.as_str())) {
        return Err(BAD);
    }
    if obj.get("v").and_then(Value::as_u64) != Some(1) || obj.get("agent").and_then(Value::as_str) != Some("opencode") {
        return Err(BAD);
    }
    let ty = obj.get("type").and_then(Value::as_str).ok_or(BAD)?;
    let sid = obj.get("sid").and_then(is_digest).ok_or(BAD)?;
    let psid = match obj.get("psid") {
        None => None,
        Some(p) => Some(is_digest(p).ok_or(BAD)?),
    };
    let rid = match obj.get("rid") {
        None => None,
        Some(r) => Some(is_digest(r).ok_or(BAD)?),
    };
    let act = match obj.get("activity") {
        None => None,
        Some(a) => Some(activity(a.as_str().ok_or(BAD)?).ok_or(BAD)?),
    };
    let err = match obj.get("error") {
        None => None,
        Some(e) => Some(error_class(e.as_str().ok_or(BAD)?).ok_or(BAD)?),
    };
    let tok = match obj.get("tok") {
        None => None,
        Some(t) => {
            let n = t.as_u64().ok_or(BAD)?;
            if n > TOK_MAX {
                return Err(BAD);
            }
            Some(n as u32)
        }
    };
    let et = match obj.get("et") {
        None => None,
        Some(e) => {
            let n = e.as_u64().ok_or(BAD)?;
            if !(ET_MIN..=ET_MAX).contains(&n) {
                return Err(BAD);
            }
            Some(n)
        }
    };

    if obj.contains_key("pid") && pid_of(&v).is_none() {
        return Err(BAD);
    }

    // Which optional keys each type may carry; anything else is refused.
    let allows = |key: &str| -> bool {
        match key {
            "activity" => ty == "tool.after",
            "error" => ty == "session.error",
            "tok" => ty == "tokens",
            "rid" => ty.starts_with("permission.") || ty.starts_with("question."),
            _ => true,
        }
    };
    if ["psid", "activity", "error", "tok", "rid"].iter().any(|k| obj.contains_key(*k) && !allows(k)) {
        return Err(BAD);
    }

    let (kind, detail, tokens_delta) = match ty {
        "session.created" => (EventKind::SessionStart, None, None),
        "session.deleted" => (EventKind::SessionEnd, Some(EventDetail { end_reason: Some(EndReason::Other), ..detail() }), None),
        "session.busy" => (EventKind::TurnStart, None, None),
        "session.limited" => (EventKind::LimitHit, None, None),
        "session.idle" => (EventKind::TurnEnd, Some(EventDetail { stop_reason: Some(StopReason::EndTurn), ..detail() }), None),
        "session.error" => match err.ok_or(BAD)? {
            None => (EventKind::TurnInterrupted, Some(EventDetail { stop_reason: Some(StopReason::Interrupted), ..detail() }), None),
            Some(class) => (EventKind::Error, Some(EventDetail { error_class: Some(class), ..detail() }), None),
        },
        "permission.asked" => (EventKind::NeedsPermission, None, None),
        "question.asked" => (EventKind::NeedsAnswer, None, None),
        "permission.replied" | "question.replied" => (EventKind::Answered, None, None),
        "tool.after" => (EventKind::ToolEnd, Some(EventDetail { activity: Some(act.unwrap_or(Activity::Other)), ..detail() }), None),
        "tokens" => (EventKind::Heartbeat, None, Some(tok.ok_or(BAD)?)),
        _ => return Err(BAD),
    };

    let b = Builder { ids, tool: Tool::Opencode, root_raw: root, host: Host::Cli, now_ms };
    let mut ev = b.event(kind, EventSource::Plugin, Confidence::Exact, sid, psid, true);
    ev.et = et;
    ev.detail = detail;
    ev.tokens_delta = tokens_delta;
    if matches!(kind, EventKind::NeedsPermission | EventKind::NeedsAnswer | EventKind::Answered) {
        ev.request_id = rid.map(|r| b.request_id(r));
    }
    Ok(vec![ev])
}

/// The session identity already present in normalized events. No raw OpenCode id is kept here.
#[derive(Clone)]
struct LiveSession {
    instance: String,
    parent: Option<String>,
    root_id: String,
    session_id: Option<String>,
    host: Host,
    /// The OpenCode processes that spoke for this session: two can have the same one open.
    pids: BTreeSet<u32>,
    unnumbered_sender: bool,
}

/// OpenCode as a collector adapter: plugin bodies through `map_hook`, SQLite poll through
/// `poll` and `rebuild` (when the `opencode-poll` feature is on and a database is configured).
///
/// OpenCode sessions are long-lived objects: closing the terminal or server does not emit
/// `session.deleted`. The adapter therefore remembers the normalized identities of sessions
/// its plugin events showed as live. The sidecar uses that list only as scan gating and as
/// the list to close when positive process evidence says every recognized OpenCode is gone.
pub struct OpenCodeAdapter {
    root: String,
    sessions: BTreeMap<String, LiveSession>,
    #[cfg(feature = "opencode-poll")]
    poller: Option<crate::opencode_poll::OpenCodePoller>,
}

impl OpenCodeAdapter {
    /// Plugin events only. `root` is the OpenCode data folder (the connector key).
    pub fn new(root: String) -> Self {
        Self {
            root,
            sessions: BTreeMap::new(),
            #[cfg(feature = "opencode-poll")]
            poller: None,
        }
    }
    /// Plugin events plus the read-only database poll.
    #[cfg(feature = "opencode-poll")]
    pub fn with_poller(poller: crate::opencode_poll::OpenCodePoller) -> Self {
        Self { root: poller.root().to_string(), sessions: BTreeMap::new(), poller: Some(poller) }
    }

    /// True while any session the plugin showed is still live. This includes working and
    /// waiting sessions and idle residents; OpenCode does not delete a session when its turn ends.
    pub fn active(&self) -> bool {
        !self.sessions.is_empty()
    }

    /// Every process that speaks for a live session.
    pub fn pids(&self) -> BTreeSet<u32> {
        self.sessions.values().flat_map(|s| s.pids.iter().copied()).collect()
    }

    fn observe(&mut self, events: &[AgentEvent], pid: Option<u32>, plugin_sender: bool) {
        for e in events {
            if e.kind == EventKind::SessionEnd {
                self.sessions.remove(&e.instance);
                continue;
            }
            if e.session_id.is_none() {
                continue;
            }
            if !self.sessions.contains_key(&e.instance) && self.sessions.len() >= 256 {
                // Bounded memory under a long-running receiver. Losing one identity at this
                // extreme is safe: absence of a process is never evidence for a session the
                // adapter did not remember.
                let first = self.sessions.keys().next().cloned();
                if let Some(first) = first { self.sessions.remove(&first); }
            }
            let old = self.sessions.remove(&e.instance);
            let mut pids = old.as_ref().map(|s| s.pids.clone()).unwrap_or_default();
            let unnumbered_sender = old.as_ref().is_some_and(|s| s.unnumbered_sender) || plugin_sender && pid.is_none();
            if pids.len() < 16 { pids.extend(pid); }
            self.sessions.insert(e.instance.clone(), LiveSession {
                instance: e.instance.clone(),
                parent: e.parent.clone(),
                root_id: e.root_id.clone(),
                session_id: e.session_id.clone(),
                host: e.host,
                pids,
                unnumbered_sender,
            });
        }
    }

    /// End every live session because process evidence says no recognized OpenCode remains.
    /// Helper rows go first, so a closing parent cannot make its closing helpers main rows for a moment.
    pub fn all_gone(&mut self, ctx: &AdapterContext) -> Vec<AgentEvent> {
        let sessions = std::mem::take(&mut self.sessions).into_values().collect();
        Self::end(sessions, ctx)
    }

    /// End the sessions whose every process is among `gone`. A session that never named its process stays.
    pub fn processes_gone(&mut self, gone: &BTreeSet<u32>, ctx: &AdapterContext) -> Vec<AgentEvent> {
        let mut over = Vec::new();
        self.sessions.retain(|_, s| {
            let named = !s.pids.is_empty();
            s.pids.retain(|pid| !gone.contains(pid));
            let stays = s.unnumbered_sender || !named || !s.pids.is_empty();
            if !stays { over.push(s.clone()); }
            stays
        });
        Self::end(over, ctx)
    }

    fn end(mut sessions: Vec<LiveSession>, ctx: &AdapterContext) -> Vec<AgentEvent> {
        sessions.sort_by_key(|s| (s.parent.is_none(), s.instance.clone()));
        let now = ctx.now_ms();
        sessions.into_iter().map(|s| AgentEvent {
            v: Default::default(),
            agent: Tool::Opencode,
            instance: s.instance,
            parent: s.parent,
            root_id: s.root_id,
            account_id: None,
            session_id: s.session_id,
            turn_id: None,
            request_id: None,
            host: s.host,
            kind: EventKind::SessionEnd,
            source: EventSource::Process,
            confidence: Confidence::Exact,
            t: now,
            et: None,
            detail: Some(EventDetail { end_reason: Some(EndReason::ProcessGone), ..detail() }),
            usage: None,
            limit: None,
            tokens_delta: None,
        }).collect()
    }
}

impl Adapter for OpenCodeAdapter {
    fn tool(&self) -> Tool {
        Tool::Opencode
    }
    fn map_hook(&mut self, body: &[u8], ctx: &AdapterContext) -> Result<Vec<AgentEvent>, AdapterError> {
        let events = map_wire(body, ctx, ctx.now_ms(), &self.root)?;
        self.observe(&events, serde_json::from_slice(body).ok().as_ref().and_then(pid_of), true);
        Ok(events)
    }
    #[cfg(feature = "opencode-poll")]
    fn rebuild(&mut self, ctx: &AdapterContext) -> Result<Vec<AgentEvent>, AdapterError> {
        let events = match self.poller.as_mut() {
            Some(p) => p.rebuild_at(ctx, ctx.now_ms())?,
            None => Vec::new(),
        };
        self.observe(&events, None, false);
        Ok(events)
    }
    #[cfg(feature = "opencode-poll")]
    fn poll(&mut self, ctx: &AdapterContext) -> Result<Vec<AgentEvent>, AdapterError> {
        let events = match self.poller.as_mut() {
            Some(p) => p.poll_at(ctx, ctx.now_ms())?,
            None => Vec::new(),
        };
        self.observe(&events, None, false);
        Ok(events)
    }
}
