//! Read-only Codex adapter. Raw payloads never enter its public output types.

mod decode;
mod process;
mod tail;
mod watch;

pub use decode::{history, Diagnostics, HistoryLine, RolloutStream};
pub use process::{match_process, process_event, ProcessMatch};
pub use tail::{rollout_name, RolloutTailer, TailCheckpoint};

use std::{collections::{BTreeMap, BTreeSet}, ffi::OsString, path::{Path, PathBuf}, time::{Duration, Instant}};
use collector::{Adapter, AdapterContext, AdapterError, Waits};
use collector::contracts::{AgentEvent, agent_event::{EventKind, EventSource}, common::Tool};
use watch::RolloutWatch;

/// At most one existence check per interval while a provisional root waits for its folder.
const ATTACH_EVERY: Duration = Duration::from_secs(1);
/// A folder that exists but cannot be watched is retried this many times, then given up on.
const ATTACH_TRIES: u8 = 5;

/// Codex has no hook for a refused call. Calls of one step start within this time of each other, so a call that
/// starts later and ends shows that nothing waits any more.
const WENT_ON_MS: u64 = 2_000;

/// A configured root whose folder did not exist yet. The root path itself lives in `CodexAdapter::root`.
struct Pending { last_check: Option<Instant>, failures: u8 }

/// One connector for one explicitly configured Codex sessions root.
pub struct CodexAdapter {
    diagnostics: Diagnostics,
    watch: Option<RolloutWatch>,
    root: Option<PathBuf>,
    pending: Option<Pending>,
    sessions: BTreeMap<String, decode::Session>,
    hook_relationships: BTreeSet<String>,
    waits: Waits,
    /// The threads waiting for permission or an answer.
    asked: BTreeMap<String, decode::Session>,
    /// The threads that ran into a limit, and whether a new turn has begun since. Nothing but the answer to that turn or
    /// their end takes them off the island.
    limited: BTreeMap<String, (decode::Session, bool)>,
    /// The service's waker, shared with the rollout watch's notice callback (review r1 M5).
    waker: std::sync::Arc<std::sync::Mutex<Option<collector::Waker>>>,
}

impl Default for CodexAdapter {
    fn default() -> Self {
        Self { diagnostics: Diagnostics::default(), watch: None, root: None, pending: None, sessions: BTreeMap::new(), hook_relationships: BTreeSet::new(), asked: BTreeMap::new(), limited: BTreeMap::new(),
            waits: Waits::new(Some(WENT_ON_MS)), waker: Default::default() }
    }
}

impl CodexAdapter {
    pub fn new() -> Self { Self::default() }

    /// Watch a sessions root. Does not inspect config, credentials, or notify.
    pub fn watch(root: impl AsRef<Path>) -> Result<Self, AdapterError> {
        let mut adapter = Self::for_root(root)?;
        adapter.watch = Some(RolloutWatch::new(adapter.root.as_ref().unwrap(), adapter.waker.clone())?);
        Ok(adapter)
    }

    /// Like `watch`, but a sessions root (or some of its ancestors) that does not exist yet is accepted.
    /// The adapter then maps hooks at once and attaches its watcher from a later `poll`, at most one
    /// existence check per second. The root identity is the path `canonicalize` will return once the
    /// folder exists (nearest existing ancestor canonicalized, missing names appended), so the
    /// connector id does not change when the folder appears. Symlinks on the existing part and `..`
    /// anywhere are rejected, as everywhere else.
    pub fn watch_or_wait(root: impl AsRef<Path>) -> Result<Self, AdapterError> {
        let root = root.as_ref();
        let absolute = tail::absolute(root)?;
        match std::fs::symlink_metadata(&absolute) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::provisional(&absolute),
            _ => Self::watch(root).or_else(|_| Self::for_root(root)),
        }
    }

    fn provisional(absolute: &Path) -> Result<Self, AdapterError> {
        tail::reject_symlinks(absolute)?;
        let mut missing: Vec<OsString> = Vec::new();
        let mut base = absolute;
        loop {
            match std::fs::symlink_metadata(base) {
                Ok(metadata) if metadata.is_dir() => break,
                Ok(_) => return Err(AdapterError::InvalidPayload),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    // Only plain names can be missing: `..` was rejected by `absolute`, a root has no name.
                    missing.push(base.file_name().ok_or(AdapterError::InvalidPayload)?.to_owned());
                    base = base.parent().ok_or(AdapterError::InvalidPayload)?;
                },
                Err(_) => return Err(AdapterError::Io),
            }
        }
        let mut canonical = std::fs::canonicalize(base).map_err(|_| AdapterError::Io)?;
        canonical.extend(missing.iter().rev());
        Ok(Self { root: Some(canonical), pending: Some(Pending { last_check: None, failures: 0 }), ..Self::default() })
    }

    /// Attach the watcher once the provisional folder exists. Never blocks beyond one `symlink_metadata`.
    fn attach_if_due(&mut self, force: bool) {
        let Some(pending) = self.pending.as_mut() else { return; };
        if self.watch.is_some() { self.pending = None; return; }
        if !force && pending.last_check.is_some_and(|at| at.elapsed() < ATTACH_EVERY) { return; }
        pending.last_check = Some(Instant::now());
        let Some(root) = self.root.clone() else { self.pending = None; return; };
        match std::fs::symlink_metadata(&root) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => { self.attach_failed(true); return; },
            Ok(_) => {},
        }
        // The identity must not change: attach only if the real path is exactly the stored one.
        let same = tail::reject_symlinks(&root).is_ok() && std::fs::canonicalize(&root).is_ok_and(|real| real == root);
        if !same { self.attach_failed(true); return; }
        match RolloutWatch::new(&root, self.waker.clone()) {
            Ok(watch) => { self.watch = Some(watch); self.pending = None; },
            Err(_) => self.attach_failed(false),
        }
    }

    fn attach_failed(&mut self, final_failure: bool) {
        self.diagnostics.io_errors = self.diagnostics.io_errors.saturating_add(1);
        if let Some(pending) = self.pending.as_mut() {
            pending.failures = pending.failures.saturating_add(1);
            if final_failure || pending.failures >= ATTACH_TRIES { self.pending = None; }
        }
    }

    /// Hook-only connectors still need an explicitly configured data root.
    pub fn for_root(root: impl AsRef<Path>) -> Result<Self, AdapterError> {
        let root = tail::absolute(root.as_ref())?;
        tail::reject_symlinks(&root)?;
        let canonical = std::fs::canonicalize(&root).map_err(|_| AdapterError::Io)?;
        tail::reject_symlinks(&root)?;
        Ok(Self { root: Some(canonical), ..Self::default() })
    }

    pub fn root_id(&self, ctx: &AdapterContext) -> String {
        let root = self.root.as_ref().map(|p| p.to_string_lossy()).unwrap_or_else(|| "unconfigured-synthetic-root".into());
        ctx.instance(Tool::Codex, &root)
    }

    /// Some thread waits for an answer.
    pub fn waiting(&self) -> bool { self.waits.waiting().next().is_some() }

    /// No Codex process is left: ends the threads that wait for an answer, with their main threads.
    pub fn all_gone(&mut self, ctx: &AdapterContext) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        for id in self.waits.waiting().cloned().collect::<Vec<_>>() {
            let Some(session) = self.asked.remove(&id) else { continue; };
            if session.session_id != session.instance {
                let main = decode::Session { instance: session.session_id.clone(), parent: None, ..session.clone() };
                events.push(decode::gone(&main, ctx));
            }
            events.push(decode::gone(&session, ctx));
        }
        for event in &mut events { self.waits.observe(event, None, ctx.clock.monotonic_ms()); }
        events
    }

    /// Some thread stands at a limit, as far as this adapter knows.
    pub fn at_limit(&self) -> bool { !self.limited.is_empty() }

    /// No Codex process is left: ends the threads that ran into a limit.
    pub fn limited_gone(&mut self, ctx: &AdapterContext) -> Vec<AgentEvent> {
        std::mem::take(&mut self.limited).values().map(|(session, _)| decode::gone(session, ctx)).collect()
    }

    /// The limit of a thread ends as in the collector: with the first sign that the model answered a new turn. An
    /// interrupted turn alone does not end it.
    fn observe_limit(&mut self, event: &AgentEvent, session: Option<&decode::Session>) {
        match event.kind {
            EventKind::LimitHit => if let Some(session) = session {
                // More than the list of residents can hold says nothing about anybody shown.
                if self.limited.len() < 256 { self.limited.insert(event.instance.clone(), (session.clone(), false)); }
            },
            EventKind::TurnStart => if let Some((_, again)) = self.limited.get_mut(&event.instance) { *again = true; },
            EventKind::Error | EventKind::SessionEnd => { self.limited.remove(&event.instance); },
            EventKind::TurnEnd | EventKind::ToolEnd | EventKind::Heartbeat | EventKind::Answered | EventKind::NeedsPermission | EventKind::NeedsAnswer
                if self.limited.get(&event.instance).is_some_and(|(_, again)| *again) => { self.limited.remove(&event.instance); },
            _ => {},
        }
    }

    pub fn diagnostics(&self) -> Diagnostics { self.diagnostics }

    fn observe_rollout(&mut self, session: Option<&decode::Session>, events: &mut Vec<AgentEvent>, ctx: &AdapterContext) {
        if let Some(session) = session {
            if !self.hook_relationships.contains(&session.instance) {
                self.sessions.insert(session.instance.clone(), session.clone());
            }
        }
        // A restart or fork can hold another run's output. It ends a permission only when this run itself
        // saw a request of the same thread open; otherwise the line is silence, as in 0.1.15.
        events.retain(|event| {
            let copied_output = event.source == EventSource::Log && event.kind == EventKind::ToolEnd && event.detail.is_none();
            !copied_output || self.waits.waiting().any(|id| id == &event.instance)
        });
        for event in events {
            if self.hook_relationships.contains(&event.instance) {
                let known = &self.sessions[&event.instance];
                event.parent = known.parent.clone();
                event.session_id = Some(known.session_id.clone());
            }
            self.waits.observe(event, None, ctx.clock.monotonic_ms());
            self.observe_limit(event, session);
        }
    }

    /// One newline-free record. Content-bearing fields are skipped by serde.
    /// Bad records and unknown vocabulary produce counters, never parser text.
    pub fn decode_record(&mut self, stream: &mut RolloutStream, line: &[u8], ctx: &AdapterContext)
        -> Result<Vec<AgentEvent>, AdapterError>
    {
        let root = self.root_id(ctx);
        let mut events = decode::record(stream, line, ctx, &root, &mut self.diagnostics)?;
        self.observe_rollout(stream.session.as_ref(), &mut events, ctx);
        Ok(events)
    }
}

impl Adapter for CodexAdapter {
    fn tool(&self) -> Tool { Tool::Codex }

    fn set_waker(&mut self, waker: collector::Waker) {
        if let Ok(mut slot) = self.waker.lock() { *slot = Some(waker); }
    }

    fn map_hook(&mut self, body: &[u8], ctx: &AdapterContext) -> Result<Vec<AgentEvent>, AdapterError> {
        let root = self.root_id(ctx);
        let mut events = decode::hook(body, ctx, &root, &self.sessions, &mut self.waits, &mut self.diagnostics)?;
        for e in &mut events {
            self.observe_limit(e, None);
            let waits_for_user = matches!(e.kind, EventKind::NeedsPermission | EventKind::NeedsAnswer);
            // The root in an ordinary helper hook does not identify its direct parent.
            // Only change the cache if this adapter saw the explicit standalone resume.
            let mut explicit_relationship = e.detail.as_ref().is_some_and(|d| d.resumed);
            if self.hook_relationships.contains(&e.instance) {
                if let Some(root) = e.detail.as_ref().and_then(|d| d.codex_parent_hook.as_ref()) {
                    e.parent = Some(root.clone());
                    e.session_id = e.parent.clone();
                    explicit_relationship = true;
                }
            }
            if !waits_for_user && !explicit_relationship { continue; }
            let session = decode::Session {
                instance: e.instance.clone(), parent: e.parent.clone(), host: e.host,
                root_id: e.root_id.clone(), account_id: e.account_id.clone(),
                session_id: e.session_id.clone().unwrap_or_else(|| e.instance.clone()),
            };
            if explicit_relationship {
                self.hook_relationships.insert(e.instance.clone());
                self.sessions.insert(e.instance.clone(), session.clone());
                if let Some(asked) = self.asked.get_mut(&e.instance) { *asked = session.clone(); }
            }
            if waits_for_user {
                let waits = &self.waits;
                self.asked.retain(|id, _| waits.waiting().any(|w| w == id));
                self.asked.insert(e.instance.clone(), session);
            }
        }
        Ok(events)
    }

    fn rebuild(&mut self, ctx: &AdapterContext) -> Result<Vec<AgentEvent>, AdapterError> {
        self.attach_if_due(true);
        let Some(mut watch) = self.watch.take() else { return Ok(Vec::new()); };
        let result = watch.rebuild(self, ctx);
        self.watch = Some(watch);
        result
    }

    fn poll(&mut self, ctx: &AdapterContext) -> Result<Vec<AgentEvent>, AdapterError> {
        self.attach_if_due(false);
        let Some(mut watch) = self.watch.take() else { return Ok(Vec::new()); };
        let result = watch.poll(self, ctx);
        self.watch = Some(watch);
        result
    }
}
