use collector::{AdapterContext, AdapterError, Call, Waits, history::{number, Kind, Record}};
use collector::contracts::{AgentEvent, Validate, agent_event::{EventDetail, EventKind, EventLimit,
    EventSource, EventUsage, EndReason, ErrorClass, StopReason}, common::{Activity, Confidence, Host,
    LimitWindow, Tool, Version, Window}};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub(crate) const MIN_MS: u64 = 946_684_800_000;
pub(crate) const MAX_MS: u64 = 4_102_444_800_000;
const MAX_RAW_ID: usize = 4096;

/// Only integer counters leave the drift/error path.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Diagnostics {
    pub unknown_envelopes: u64,
    pub unknown_events: u64,
    pub unknown_hooks: u64,
    pub unknown_windows: u64,
    pub malformed_records: u64,
    pub oversized_lines: u64,
    pub io_errors: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Session {
    pub instance: String,
    pub parent: Option<String>,
    pub host: Host,
    pub root_id: String,
    pub account_id: Option<String>,
    pub session_id: String,
}

/// Per-file state contains hashes, closed enums and counts only.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct RolloutStream {
    pub(crate) session: Option<Session>,
    /// When the thread was made, in seconds, as Codex gives the start of a turn.
    #[serde(default)]
    began: Option<u64>,
    /// The last turn whose start was read, and whether it is a copy of a turn of another thread. Not persisted.
    #[serde(skip)]
    turn: Option<(String, bool)>,
    total_tokens: Option<u64>,
    five_hour: Option<EventUsage>,
    weekly: Option<EventUsage>,
    five_hour_at: Option<u64>,
    weekly_at: Option<u64>,
    /// Call ids of every function_call record this stream has seen, newest last. Bounded; not persisted.
    #[serde(skip)]
    seen_calls: Vec<String>,
    /// Call ids whose function_call record named request_user_input, newest last. Bounded; not persisted.
    #[serde(skip)]
    question_calls: Vec<String>,
}

impl RolloutStream {
    pub(crate) fn valid(&self) -> bool {
        fn hash(id: &str) -> bool { id.len() == 32 && id.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) }
        self.session.as_ref().map_or(true, |s| hash(&s.instance) && hash(&s.root_id) && hash(&s.session_id)
            && s.account_id.as_ref().map_or(true, |p| hash(p))
            && s.parent.as_ref().map_or(true, |p| hash(p) && p != &s.instance))
            && [&self.five_hour, &self.weekly].into_iter().flatten().all(|u|
                u.provider == collector::contracts::common::Provider::Codex && u.used_pct.is_finite()
                && (0.0..=100.0).contains(&u.used_pct) && (MIN_MS..=MAX_MS).contains(&u.resets_at)
                && (MIN_MS..=MAX_MS).contains(&u.observed_at))
    }
    pub fn latest_usage(&self, window: Window) -> Option<&EventUsage> {
        match window { Window::FiveHour => self.five_hour.as_ref(), Window::Weekly => self.weekly.as_ref() }
    }

    /// The limit a failed turn ran into. Codex writes the state of the windows just before it (`update_rate_limits` in
    /// codex-rs/core/src/session/turn.rs): when exactly one of them is used up, it is that one.
    fn limit(&self, now: u64) -> EventLimit {
        let full: Vec<_> = [&self.five_hour, &self.weekly].into_iter().flatten().filter(|u| u.used_pct >= 100.0 && u.resets_at > now).collect();
        let (window, resets_at) = match full[..] {
            [one] => (if one.window == Window::Weekly { LimitWindow::Weekly } else { LimitWindow::FiveHour }, Some(one.resets_at)),
            _ => (LimitWindow::Unknown, None),
        };
        EventLimit { provider: collector::contracts::common::Provider::Codex, window, resets_at }
    }

    fn retain_newest(&mut self, value: EventUsage, source_at: u64, now: u64) -> bool {
        let (slot, at) = match value.window {
            Window::FiveHour => (&mut self.five_hour, &mut self.five_hour_at),
            Window::Weekly => (&mut self.weekly, &mut self.weekly_at),
        };
        // One from the future (more than a minute) was taken before the clock was set back: it is not the newer one.
        if at.is_some_and(|previous| previous > source_at && previous <= now + 60_000) { return false; }
        *slot = Some(value); *at = Some(source_at); true
    }
}

#[derive(Deserialize)]
enum EnvelopeKind {
    #[serde(rename = "session_meta")] SessionMeta,
    #[serde(rename = "event_msg")] Event,
    #[serde(rename = "turn_context")] TurnContext,
    #[serde(rename = "response_item")] ResponseItem,
    #[serde(rename = "token_usage_record")] TokenUsageRecord,
    #[serde(rename = "compacted")] Compacted,
    #[serde(rename = "world_state")] WorldState,
    #[serde(rename = "inter_agent_communication_metadata")] Communication,
    #[serde(other)] Unknown,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawTime<'a> { Millis(u64), Text(#[serde(borrow)] &'a str) }

fn source_time(raw: Option<RawTime<'_>>) -> Option<u64> {
    let ms = match raw? {
        RawTime::Millis(n) => n,
        RawTime::Text(s) => u64::try_from(OffsetDateTime::parse(s, &Rfc3339).ok()?.unix_timestamp_nanos() / 1_000_000).ok()?,
    };
    (MIN_MS..=MAX_MS).contains(&ms).then_some(ms)
}

#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(rename = "type")] kind: EnvelopeKind,
    #[serde(default, borrow)] timestamp: Option<&'a RawValue>,
    #[serde(default, borrow)] payload: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Meta<'a> {
    #[serde(default, borrow)] id: Option<&'a str>,
    #[serde(default, borrow)] session_id: Option<&'a str>,
    #[serde(default, borrow)] source: Option<&'a RawValue>,
    #[serde(default, borrow)] parent_thread_id: Option<&'a str>,
    #[serde(default, borrow)] creator_account_id: Option<&'a str>,
    #[serde(default, borrow)] timestamp: Option<&'a RawValue>,
}

#[derive(Deserialize)]
enum NamedHost {
    #[serde(rename = "cli")] Cli,
    #[serde(rename = "desktop")] Desktop,
    #[serde(rename = "vscode")] Vscode,
    #[serde(rename = "sdk")] Sdk,
    #[serde(rename = "ide")] Ide,
    #[serde(other)] Other,
}
impl From<NamedHost> for Host {
    fn from(value: NamedHost) -> Self {
        match value { NamedHost::Cli => Host::Cli, NamedHost::Desktop => Host::Desktop,
            NamedHost::Vscode => Host::Vscode, NamedHost::Sdk => Host::Sdk,
            NamedHost::Ide => Host::Ide, NamedHost::Other => Host::Other }
    }
}

#[derive(Deserialize)]
struct SpawnSource<'a> { #[serde(default, borrow)] subagent: Option<SubagentSource<'a>> }
#[derive(Deserialize)]
struct SubagentSource<'a> { #[serde(default, borrow)] thread_spawn: Option<ThreadSpawn<'a>> }
#[derive(Deserialize)]
struct ThreadSpawn<'a> { #[serde(default, borrow)] parent_thread_id: Option<&'a str> }

fn usable_id(id: Option<&str>) -> Option<&str> { id.filter(|id| !id.is_empty() && id.len() <= MAX_RAW_ID) }

fn parent_id<'a>(meta: &Meta<'a>) -> Option<&'a str> {
    let nested = || meta.source.and_then(|s| serde_json::from_str::<SpawnSource<'_>>(s.get()).ok())
        .and_then(|s| s.subagent).and_then(|s| s.thread_spawn).and_then(|s| s.parent_thread_id);
    usable_id(meta.parent_thread_id.or_else(nested))
}

fn session(meta: Meta<'_>, ctx: &AdapterContext, root: &str) -> Option<Session> {
    // Codex's canonical rollout identity is payload.id. session_id is a legacy fallback.
    let raw = usable_id(meta.id).or_else(|| usable_id(meta.session_id))?;
    let host = meta.source.and_then(|s| serde_json::from_str::<NamedHost>(s.get()).ok())
        .map(Host::from).unwrap_or(Host::Other);
    let instance = ctx.instance(Tool::Codex, raw);
    let parent = parent_id(&meta).map(|id| ctx.instance(Tool::Codex, id))
        .filter(|parent| parent != &instance);
    let session_id = parent.clone().unwrap_or_else(|| instance.clone());
    let account_id = usable_id(meta.creator_account_id).map(|id| ctx.instance(Tool::Codex, &format!("account:{id}")));
    Some(Session { instance, parent, host, root_id: root.into(), account_id, session_id })
}

#[derive(Deserialize)]
enum MessageKind {
    #[serde(rename = "task_started")] Started,
    #[serde(rename = "task_complete")] Complete,
    #[serde(rename = "turn_aborted")] Aborted,
    #[serde(rename = "token_count")] Tokens,
    #[serde(rename = "item_completed")] Item,
    #[serde(rename = "thread_settings_applied")] Settings,
    #[serde(rename = "error")] Error,
    #[serde(rename = "stream_error")] StreamError,
    #[serde(rename = "warning")] Warning,
    #[serde(other)] Unknown,
}

#[derive(Deserialize)]
struct Message<'a> {
    #[serde(rename = "type")] kind: MessageKind,
    #[serde(default, borrow)] item: Option<&'a RawValue>,
    #[serde(default, borrow)] error: Option<&'a RawValue>,
    #[serde(default, borrow)] rate_limits: Option<&'a RawValue>,
    #[serde(default)] info: Option<TokenInfo>,
    #[serde(default, borrow)] turn_id: Option<&'a str>,
    #[serde(default, borrow)] started_at: Option<&'a RawValue>,
}
// Only task_complete.error is terminal. Skip the message and any details inside
// structured error codes, including transport errors with an HTTP status.
#[derive(Deserialize)]
struct TerminalError<'a> {
    #[serde(default, borrow)] codex_error_info: Option<&'a RawValue>,
}
enum Failure { Limit, Error(ErrorClass) }
impl Message<'_> {
    fn failure(&self) -> Option<Failure> {
        let error: TerminalError<'_> = serde_json::from_str(self.error?.get()).ok()?;
        let code = error.codex_error_info.and_then(|v| serde_json::from_str::<&str>(v.get()).ok());
        // The same set as CodexErrorInfo::is_usage_limit. A transient HTTP 429
        // alone does not establish that the account has exhausted its allowance.
        if matches!(code, Some("usage_limit_exceeded" | "api_key_spend_limit_exceeded" | "project_spend_limit_exceeded"
            | "organization_spend_limit_exceeded" | "gateway_spend_limit_exceeded")) {
            return Some(Failure::Limit);
        }
        Some(Failure::Error(match code {
            Some("unauthorized") => ErrorClass::Auth,
            Some("server_overloaded") => ErrorClass::Overloaded,
            Some("internal_server_error") => ErrorClass::ServerError,
            Some("model_not_found") => ErrorClass::ModelNotFound,
            Some("bad_request" | "invalid_prompt" | "context_window_exceeded") => ErrorClass::InvalidRequest,
            _ => ErrorClass::Unknown,
        }))
    }
}

#[derive(Deserialize)]
struct TokenInfo { #[serde(default)] total_token_usage: Option<TokenTotals> }
#[derive(Deserialize)]
struct TokenTotals { #[serde(default)] total_tokens: Option<u64> }

#[derive(Deserialize)]
struct RateLimits<'a> {
    #[serde(default)] primary: Option<RateWindow>,
    #[serde(default)] secondary: Option<RateWindow>,
    #[serde(default, borrow)] rate_limit_reached_type: Option<&'a RawValue>,
}
#[derive(Deserialize)]
struct RateWindow {
    #[serde(default)] used_percent: Option<f64>,
    #[serde(default)] window_minutes: Option<u64>,
    #[serde(default)] resets_at: Option<u64>,
}

fn usage(raw: &RateWindow, observed_at: u64, diag: &mut Diagnostics) -> Option<EventUsage> {
    let window = match raw.window_minutes? {
        300 => Window::FiveHour, 10_080 => Window::Weekly,
        _ => { diag.unknown_windows = diag.unknown_windows.saturating_add(1); return None; }
    };
    let used_pct = raw.used_percent?;
    if !used_pct.is_finite() || !(0.0..=100.0).contains(&used_pct) { return None; }
    let resets_at = raw.resets_at?.checked_mul(1000)?;
    if !(MIN_MS..=MAX_MS).contains(&resets_at) { return None; }
    Some(EventUsage { provider: collector::contracts::common::Provider::Codex, window,
        used_pct, resets_at, observed_at })
}

pub(crate) fn base(session: &Session, kind: EventKind, source: EventSource, ctx: &AdapterContext, et: Option<u64>) -> AgentEvent {
    AgentEvent { v: Version, agent: Tool::Codex, instance: session.instance.clone(), parent: session.parent.clone(),
        root_id: session.root_id.clone(), account_id: session.account_id.clone(), session_id: Some(session.session_id.clone()),
        turn_id: None, request_id: None,
        host: session.host, kind, source, confidence: Confidence::Exact, t: ctx.now_ms(), et,
        detail: None, usage: None, limit: None, tokens_delta: None }
}
fn request_id(session: &Session, id: &str, ctx: &AdapterContext) -> String {
    ctx.instance(Tool::Codex, &format!("request:{}:{id}",session.instance))
}
fn add_legacy_answer_id(event: &mut AgentEvent, session: &Session, id: &str, ctx: &AdapterContext) {
    if event.kind == EventKind::Answered && event.request_id.is_some() && session.session_id != session.instance {
        event.detail.get_or_insert_with(detail).legacy_codex_request =
            Some(ctx.instance(Tool::Codex, &format!("request:{}:{id}", session.session_id)));
    }
}
fn detail() -> EventDetail { EventDetail { activity: None, error_class: None, notification: None, stop_reason: None, end_reason: None, resumed: false, codex_parent_hook: None, legacy_codex_request: None } }
/// The process of a thread is gone.
pub(crate) fn gone(session: &Session, ctx: &AdapterContext) -> AgentEvent {
    let mut event = base(session, EventKind::SessionEnd, EventSource::Process, ctx, None);
    event.detail = Some(EventDetail { end_reason: Some(EndReason::ProcessGone), ..detail() }); event
}
fn stopped(event: &mut AgentEvent, reason: StopReason) {
    event.detail = Some(EventDetail { stop_reason: Some(reason), ..detail() });
}
fn active(event: &mut AgentEvent, activity: Activity) {
    event.detail = Some(EventDetail { activity: Some(activity), ..detail() });
}
fn validated(events: Vec<AgentEvent>) -> Result<Vec<AgentEvent>, AdapterError> {
    if events.iter().all(|event| event.validate().is_ok()) { Ok(events) } else { Err(AdapterError::InvalidPayload) }
}

pub(crate) fn record(stream: &mut RolloutStream, bytes: &[u8], ctx: &AdapterContext, root: &str, diag: &mut Diagnostics)
    -> Result<Vec<AgentEvent>, AdapterError>
{
    if bytes.len() > crate::tail::MAX_LINE {
        diag.oversized_lines = diag.oversized_lines.saturating_add(1); return Ok(Vec::new());
    }
    let mapped = map_record(stream, bytes, ctx, root, diag);
    match mapped {
        Some(events) => match validated(events) {
            Ok(events) => Ok(events),
            Err(_) => { diag.malformed_records = diag.malformed_records.saturating_add(1); Ok(Vec::new()) }
        },
        None => { diag.malformed_records = diag.malformed_records.saturating_add(1); Ok(Vec::new()) }
    }
}

fn map_record(stream: &mut RolloutStream, bytes: &[u8], ctx: &AdapterContext, root: &str, diag: &mut Diagnostics) -> Option<Vec<AgentEvent>> {
    let envelope: Envelope<'_> = serde_json::from_slice(bytes).ok()?;
    let et = source_time(envelope.timestamp.and_then(|raw| serde_json::from_str(raw.get()).ok()));
    match envelope.kind {
        EnvelopeKind::Unknown => {
            diag.unknown_envelopes = diag.unknown_envelopes.saturating_add(1); Some(Vec::new())
        },
        EnvelopeKind::SessionMeta => {
            let meta: Meta<'_> = serde_json::from_str(envelope.payload?.get()).ok()?;
            // Not the time of the line: Codex can write the header after the first turn has begun.
            let began = source_time(meta.timestamp.and_then(|raw| serde_json::from_str(raw.get()).ok()));
            let session = session(meta, ctx, root)?;
            // The first header names the file, as in Codex itself: a later one is a copy, in a fork that of the
            // session it was forked from.
            if stream.session.is_some() { return Some(Vec::new()); }
            let event = base(&session, EventKind::SessionStart, EventSource::Log, ctx, et);
            stream.session = Some(session);
            stream.began = began.map(|ms| ms / 1000);
            Some(vec![event])
        },
        EnvelopeKind::Event => {
            let message: Message<'_> = serde_json::from_str(envelope.payload?.get()).ok()?;
            if matches!(message.kind, MessageKind::Unknown) {
                diag.unknown_events = diag.unknown_events.saturating_add(1); return Some(Vec::new());
            }
            let Some(session) = stream.session.clone() else { return Some(Vec::new()); };
            // A helper gets the history of its parent (`spawn_agent`, `fork_turns` is "all" unless told otherwise), and so
            // does a fork. Codex writes those turns again with the time of now, but with the start they had
            // (codex-rs/core/src/agent/history.rs, rollout/src/recorder.rs): before this thread was made. When the
            // clock was set back, the line itself is from before that too.
            let started = message.started_at.and_then(|raw| serde_json::from_str::<u64>(raw.get()).ok());
            let before = started.zip(stream.began).is_some_and(|(at, began)| at < began && et.is_none_or(|et| et / 1000 >= began));
            let turn_id = usable_id(message.turn_id).map(|id| ctx.instance(Tool::Codex, &format!("turn:{}:{id}",session.instance)));
            // The start decides for the whole turn: the clock can be set before its end, and the end has no start time in
            // Codex 0.144 and older. A turn that began after its own line was written is a copy too: the clock was set
            // back between the two.
            let copy = match message.kind {
                MessageKind::Started => {
                    let copy = before || started.zip(et).is_some_and(|(at, et)| at > et / 1000 + 1);
                    stream.turn = turn_id.clone().map(|id| (id, copy));
                    copy
                },
                MessageKind::Complete | MessageKind::Aborted => match &stream.turn {
                    Some((id, copy)) if Some(id) == turn_id.as_ref() => *copy,
                    _ => before,
                },
                _ => false,
            };
            if copy { return Some(Vec::new()); }
            let mut event = match message.kind {
                MessageKind::Started => base(&session, EventKind::TurnStart, EventSource::Log, ctx, et),
                MessageKind::Complete => match message.failure() {
                    Some(Failure::Limit) => {
                        let mut event = base(&session, EventKind::LimitHit, EventSource::Log, ctx, et);
                        event.limit = Some(stream.limit(et.unwrap_or(ctx.now_ms()))); event
                    },
                    Some(Failure::Error(class)) => {
                        let mut event = base(&session, EventKind::Error, EventSource::Log, ctx, et);
                        event.detail = Some(EventDetail { error_class: Some(class), ..detail() }); event
                    },
                    None => {
                        let mut event = base(&session, EventKind::TurnEnd, EventSource::Log, ctx, et);
                        stopped(&mut event, StopReason::EndTurn); event
                    },
                },
                MessageKind::Aborted => {
                    let mut event = base(&session, EventKind::TurnInterrupted, EventSource::Log, ctx, et);
                    stopped(&mut event, StopReason::Interrupted); event
                },
                MessageKind::Tokens => return token_events(stream, &session, message, et, ctx, diag),
                MessageKind::Item => {
                    let item: Item<'_> = serde_json::from_str(message.item?.get()).ok()?;
                    let declined = matches!(&item.kind, ItemKind::Command) && item.status == Some("declined") && turn_id.is_some();
                    let activity = match item.kind {
                        ItemKind::Command => Activity::Shell, ItemKind::File => Activity::Edit,
                        ItemKind::Image => Activity::Read, ItemKind::Subagent => Activity::Delegate,
                        ItemKind::Mcp => tool_activity(item.tool.unwrap_or("")),
                        ItemKind::Unknown => { diag.unknown_events = diag.unknown_events.saturating_add(1); return Some(Vec::new()); },
                        _ => return Some(Vec::new()),
                    };
                    let kind = if declined { EventKind::Answered } else { EventKind::ToolEnd };
                    let mut event = base(&session, kind, EventSource::Log, ctx, et);
                    if !declined { active(&mut event, activity); }
                    event.request_id = usable_id(item.id).map(|id| request_id(&session, id, ctx)); event
                },
                // These do not prove retries exhausted or a failed turn.
                MessageKind::Error | MessageKind::StreamError | MessageKind::Warning | MessageKind::Settings => return Some(Vec::new()),
                MessageKind::Unknown => unreachable!(),
            };
            event.turn_id = turn_id;
            Some(vec![event])
        },
        EnvelopeKind::ResponseItem => {
            // A failed request_user_input call records a function_call_output but no PostToolUse hook
            // (codex-rs/core/src/tools/registry.rs returns no post payload for an unsuccessful result).
            // The durable output for the exact call id closes the pending question. Only the type, the
            // call id and the function name are read; the output body is never parsed.
            let Some(session) = stream.session.clone() else { return Some(Vec::new()); };
            let item: ResponseItem<'_> = serde_json::from_str(envelope.payload?.get()).ok()?;
            let Some(call_id) = usable_id(item.call_id) else { return Some(Vec::new()); };
            if item.kind == Some("function_call") {
                // Remember every call id this stream sees, so an output whose call record lies before
                // the tail window can be told apart from an ordinary tool's output.
                if !stream.seen_calls.iter().any(|id| id == call_id) {
                    stream.seen_calls.push(call_id.to_string());
                    while stream.seen_calls.len() > 64 { stream.seen_calls.remove(0); }
                }
                // Remember call ids of request_user_input calls so their outputs alone emit Answered.
                if item.name == Some("request_user_input") {
                    if !stream.question_calls.iter().any(|id| id == call_id) {
                        stream.question_calls.push(call_id.to_string());
                        while stream.question_calls.len() > 64 { stream.question_calls.remove(0); }
                    }
                }
                return Some(Vec::new());
            }
            if item.kind != Some("function_call_output") { return Some(Vec::new()); }
            // Only a call the rollout named request_user_input emits Answered. The output of an ordinary
            // call still proves that call ended; within the hook priority window the collector can reject it.
            if !stream.question_calls.iter().any(|id| id == call_id) {
                if stream.seen_calls.iter().any(|id| id == call_id) {
                    let mut event = base(&session, EventKind::ToolEnd, EventSource::Log, ctx, et);
                    event.request_id = Some(request_id(&session, call_id, ctx));
                    return Some(vec![event]);
                }
                // The stream began after this call's function_call record (a tail window can start mid file).
                // Pass on the bare call id once, never the output text; only an open or later opening
                // question with exactly this id may use it. Marking the call seen keeps a re-read silent.
                stream.seen_calls.push(call_id.to_string());
                while stream.seen_calls.len() > 64 { stream.seen_calls.remove(0); }
            }
            let mut event = base(&session, EventKind::Answered, EventSource::Log, ctx, et);
            event.request_id = Some(request_id(&session, call_id, ctx));
            add_legacy_answer_id(&mut event, &session, call_id, ctx);
            Some(vec![event])
        },
        _ => Some(Vec::new()),
    }
}

/// One rollout line for the opt-in history import. Bad and unknown lines are `None`.
pub enum HistoryLine {
    /// The first one names the file.
    Header { main: bool },
    Record(Record),
}

/// Reads the kind, the time and the turn id; the rest of the payload is skipped while parsing.
pub fn history(line: &[u8]) -> Option<HistoryLine> {
    let envelope: Envelope<'_> = serde_json::from_slice(line).ok()?;
    let at = source_time(envelope.timestamp.and_then(|raw| serde_json::from_str(raw.get()).ok()));
    let kind = match envelope.kind {
        EnvelopeKind::SessionMeta => {
            let meta: Meta<'_> = serde_json::from_str(envelope.payload?.get()).ok()?;
            return Some(HistoryLine::Header { main: parent_id(&meta).is_none() });
        },
        EnvelopeKind::ResponseItem => Kind::Work,
        EnvelopeKind::Event => {
            let message: Message<'_> = serde_json::from_str(envelope.payload?.get()).ok()?;
            // A fork copies the turns of its origin with their ids; without an id the time has to do.
            let id = || usable_id(message.turn_id).map(number).or(at).unwrap_or(0);
            match message.kind {
                MessageKind::Started => Kind::Prompt,
                MessageKind::Complete if message.failure().is_some() => Kind::Failed,
                MessageKind::Complete => Kind::End(id()),
                MessageKind::Aborted => Kind::Interrupted(id()),
                MessageKind::Tokens | MessageKind::Item => Kind::Work,
                _ => return None,
            }
        },
        _ => return None,
    };
    Some(HistoryLine::Record(Record { at: at?, kind }))
}

fn token_events(stream: &mut RolloutStream, session: &Session, message: Message<'_>, et: Option<u64>, ctx: &AdapterContext,
    diag: &mut Diagnostics) -> Option<Vec<AgentEvent>>
{
    let previous = stream.total_tokens;
    let total = message.info.and_then(|info| info.total_token_usage).and_then(|usage| usage.total_tokens);
    let delta = total.zip(previous).and_then(|(current, previous)| current.checked_sub(previous))
        .filter(|delta| *delta > 0 && *delta <= 1_000_000_000).map(|delta| delta as u32);
    // The baseline only advances when an event carries the growth, so tokens counted by a record
    // that emits nothing reach the next emitted delta. A first sighting or a drop re-bases it.
    let rebase = |stream: &mut RolloutStream| {
        if let Some(total) = total { if previous.map_or(true, |old| total < old) { stream.total_tokens = Some(total); } }
    };
    let Some(raw) = message.rate_limits else { rebase(stream); return Some(Vec::new()); };
    let limits: RateLimits<'_> = serde_json::from_str(raw.get()).ok()?;
    let mut events = Vec::new();
    let sample_at = et.unwrap_or(ctx.now_ms());
    // A null primary is a known bad record, including its secondary value.
    if let Some(primary) = &limits.primary {
        let mut windows = Vec::new();
        for raw in std::iter::once(primary).chain(limits.secondary.as_ref()) {
            let Some(value) = usage(raw, sample_at.min(ctx.now_ms()), diag) else { continue; };
            if windows.contains(&value.window) || !stream.retain_newest(value.clone(), sample_at, ctx.now_ms()) { continue; }
            windows.push(value.window);
            let mut event = base(session, EventKind::UsageSample, EventSource::Log, ctx, et);
            event.usage = Some(value); events.push(event);
        }
    }
    if limits.rate_limit_reached_type.is_some() {
        // Non-null values have not been verified. Preserve the hit without guessing its window.
        let mut event = base(session, EventKind::LimitHit, EventSource::Log, ctx, et);
        event.limit = Some(EventLimit { provider: collector::contracts::common::Provider::Codex,
            window: LimitWindow::Unknown, resets_at: None }); events.push(event);
    }
    // Exactly one event carries the delta even when a record yields both windows.
    if let Some(first) = events.first_mut() {
        first.tokens_delta = delta;
        if total.is_some() { stream.total_tokens = total; }
    } else { rebase(stream); }
    Some(events)
}

#[derive(Deserialize)]
enum ItemKind {
    #[serde(rename = "CommandExecution")] Command,
    #[serde(rename = "McpToolCall")] Mcp,
    #[serde(rename = "FileChange")] File,
    #[serde(rename = "ImageView")] Image,
    #[serde(rename = "SubAgentActivity")] Subagent,
    #[serde(rename = "UserMessage")] User,
    #[serde(rename = "AgentMessage")] Agent,
    #[serde(rename = "Reasoning")] Reasoning,
    #[serde(rename = "ContextCompaction")] Compaction,
    #[serde(rename = "Extension")] Extension,
    #[serde(other)] Unknown,
}
#[derive(Deserialize)]
struct Item<'a> {
    #[serde(rename = "type")] kind: ItemKind,
    /// The id of the call, the same as `tool_use_id` in its hooks.
    #[serde(default, borrow)] id: Option<&'a str>,
    #[serde(default, borrow)] tool: Option<&'a str>,
    #[serde(default, borrow)] status: Option<&'a str>,
}

/// A rollout response item. Only the type, the call id and the function name are read; the output body is never parsed.
#[derive(Deserialize)]
struct ResponseItem<'a> {
    #[serde(rename = "type", default, borrow)] kind: Option<&'a str>,
    #[serde(default, borrow)] call_id: Option<&'a str>,
    #[serde(default, borrow)] name: Option<&'a str>,
}

#[derive(Deserialize)]
enum HookKind {
    SessionStart, SessionEnd, UserPromptSubmit, PreToolUse, PermissionRequest, PostToolUse,
    PreCompact, PostCompact, SubagentStart, SubagentStop, Stop, Interrupt,
    #[serde(other)] Unknown,
}
#[derive(Deserialize)]
struct Hook<'a> {
    hook_event_name: HookKind,
    #[serde(default, borrow)] session_id: Option<&'a str>,
    #[serde(default, borrow)] agent_id: Option<&'a str>,
    #[serde(default, borrow)] source: Option<&'a str>,
    #[serde(default, borrow)] tool_name: Option<&'a str>,
    #[serde(default, borrow)] timestamp: Option<RawTime<'a>>,
    #[serde(default)] host: Option<NamedHost>,
    #[serde(default)] reason: Option<RawEndReason>,
    #[serde(default, borrow)] turn_id: Option<&'a str>,
    #[serde(default, borrow)] request_id: Option<&'a str>,
    #[serde(default, borrow)] tool_use_id: Option<&'a str>,
    #[serde(default, borrow)] call_id: Option<&'a str>,
    #[serde(default, borrow)] account_id: Option<&'a str>,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawEndReason { Clear, Resume, Logout, Exit, #[serde(other)] Other }

pub(crate) fn hook(bytes: &[u8], ctx: &AdapterContext, root: &str,
    known: &std::collections::BTreeMap<String, Session>, waits: &mut Waits, diag: &mut Diagnostics) -> Result<Vec<AgentEvent>, AdapterError> {
    if bytes.len() > 262_144 { return Err(AdapterError::InvalidPayload); }
    let hook: Hook<'_> = serde_json::from_slice(bytes).map_err(|_| AdapterError::InvalidPayload)?;
    if matches!(hook.hook_event_name, HookKind::Unknown) {
        diag.unknown_hooks = diag.unknown_hooks.saturating_add(1); return Ok(Vec::new());
    }
    let raw = usable_id(hook.session_id).ok_or(AdapterError::InvalidPayload)?;
    let main = ctx.instance(Tool::Codex, raw);
    // Every hook inside a subagent has the main thread's session_id and the subagent's own agent_id
    // (codex-rs/core/src/hook_runtime.rs, `subagent_hook_context`).
    let agent = usable_id(hook.agent_id).map(|id| ctx.instance(Tool::Codex, id)).filter(|id| id != &main);
    let child = matches!(hook.hook_event_name, HookKind::SubagentStart | HookKind::SubagentStop);
    if child && agent.is_none() { return Ok(Vec::new()); }
    let parent = agent.as_ref().map(|_| main.clone());
    let codex_parent_hook = parent.is_some() && matches!(hook.hook_event_name,
        HookKind::SubagentStart | HookKind::UserPromptSubmit | HookKind::PreToolUse | HookKind::PermissionRequest);
    let instance = agent.unwrap_or_else(|| main.clone());
    let cached = known.get(&instance);
    // Codex dispatches SessionStart with a source only for a top-level session.
    let resumed = matches!(hook.hook_event_name, HookKind::SessionStart)
        && hook.source == Some("resume") && hook.agent_id.is_none();
    let described = cached.or_else(|| known.get(&main));
    let host = hook.host.map(Host::from).or_else(|| described.map(|s| s.host)).unwrap_or(Host::Cli);
    let account_id = usable_id(hook.account_id).map(|id| ctx.instance(Tool::Codex, &format!("account:{id}")))
        .or_else(|| described.and_then(|s| s.account_id.clone()));
    // A thread the rollout already described keeps its parent and session id, so hook and log events agree. A turn
    // id is scoped by the thread itself: a hook can come before the rollout has told about a parent.
    let session = Session {
        parent: if resumed { None } else { cached.map_or(parent, |s| s.parent.clone()) },
        session_id: if resumed { main.clone() } else { cached.map_or_else(|| main.clone(), |s| s.session_id.clone()) },
        instance, host, root_id: root.into(), account_id,
    };
    // Codex keeps the bare hook name for this synchronous function. The async
    // variant returns immediately, so it must stay ordinary tool activity.
    let question = hook.tool_name == Some("request_user_input");
    let kind = match hook.hook_event_name {
        HookKind::SessionStart | HookKind::SubagentStart => EventKind::SessionStart,
        HookKind::SessionEnd | HookKind::SubagentStop => EventKind::SessionEnd,
        HookKind::UserPromptSubmit => EventKind::TurnStart,
        HookKind::PermissionRequest => EventKind::NeedsPermission,
        HookKind::PreToolUse if question => EventKind::NeedsAnswer,
        HookKind::PostToolUse if question => EventKind::Answered,
        HookKind::PreToolUse | HookKind::PreCompact | HookKind::PostCompact => EventKind::Heartbeat,
        HookKind::PostToolUse => EventKind::ToolEnd,
        HookKind::Stop => EventKind::TurnEnd,
        HookKind::Interrupt => EventKind::TurnInterrupted,
        HookKind::Unknown => unreachable!(),
    };
    let mut event = base(&session, kind, EventSource::Hook, ctx, source_time(hook.timestamp));
    event.turn_id = usable_id(hook.turn_id).map(|id| ctx.instance(Tool::Codex, &format!("turn:{}:{id}",session.instance)));
    let raw_call_id = usable_id(hook.request_id.or(hook.tool_use_id).or(hook.call_id));
    let call_id = raw_call_id.map(|id| request_id(&session, id, ctx));
    if matches!(kind, EventKind::NeedsPermission | EventKind::NeedsAnswer | EventKind::Answered | EventKind::ToolEnd) {
        event.request_id = call_id.clone();
    }
    match hook.hook_event_name {
        HookKind::SessionStart if resumed => event.detail = Some(EventDetail { resumed: true, ..detail() }),
        HookKind::Stop => stopped(&mut event, StopReason::EndTurn),
        HookKind::Interrupt => stopped(&mut event, StopReason::Interrupted),
        HookKind::PreToolUse | HookKind::PostToolUse if !question => active(&mut event, tool_activity(hook.tool_name.unwrap_or(""))),
        HookKind::SessionEnd | HookKind::SubagentStop => {
            let reason = match hook.reason { Some(RawEndReason::Clear) => EndReason::Clear,
                Some(RawEndReason::Resume) => EndReason::Resume, Some(RawEndReason::Logout) => EndReason::Logout,
                Some(RawEndReason::Exit) => EndReason::Exit, _ => EndReason::Other };
            event.detail = Some(EventDetail { end_reason: Some(reason), ..detail() });
        },
        _ => {},
    }
    if codex_parent_hook { event.detail.get_or_insert_with(detail).codex_parent_hook = Some(main); }
    waits.observe(&mut event, hook.tool_name.map(|name| Call { name: Some(name), id: call_id }), ctx.clock.monotonic_ms());
    if let Some(id) = raw_call_id { add_legacy_answer_id(&mut event, &session, id, ctx); }
    validated(vec![event])
}

fn tool_activity(name: &str) -> Activity {
    match name {
        "Bash" | "shell" | "shell_command" | "exec_command" | "write_stdin" => Activity::Shell,
        "Edit" | "Write" | "apply_patch" => Activity::Edit,
        "Read" | "Grep" | "Glob" | "search" | "read_file" | "view_image" => Activity::Read,
        "web.run" | "web" | "WebFetch" | "WebSearch" => Activity::Web,
        "Task" | "spawn_agent" | "delegate_task" => Activity::Delegate,
        _ => Activity::Other,
    }
}
