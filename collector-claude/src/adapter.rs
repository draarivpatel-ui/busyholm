//! The `collector::Adapter` implementation and the testable core under it.
//!
//! `ClaudeCore` owns every watcher (registry, transcript tails, process snapshot), the
//! dedup rules and the grace timer. It takes the clock and the identity hash as arguments,
//! so tests drive it with fixed values; `ClaudeAdapter` passes the collector's own.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use collector::contracts::common::{Host, InstanceId, Tool};
use collector::contracts::AgentEvent;
use collector::{Adapter, AdapterContext, AdapterError, Call, Waits};
use busyholm_contracts::agent_event::{EventKind, EventSource, StopReason};
use busyholm_contracts::common::Confidence;
use serde_json::Value;

use crate::dedup::Dedup;
use crate::fsx::{self, DirItem, FileId, Fsx};
use crate::hooks::{map_hook, request_of, text, MAX_BODY};
use crate::pending::Draft;
use crate::process::{may_be_claude, same_process_start, ProcInfo, ProcessTracker};
use crate::registry::{parse_registry_entry, registry_file_pid, RegistryEntry, RegistryTracker};
use crate::statusline::map_statusline;
use crate::tailer::{last_line_start, tail_step, Start, TailState, BACKFILL_BYTES};
use crate::transcript::{FileRole, TranscriptReader};
use crate::{Env, MapError, PendingEvent};

/// After the registry leaves `busy`, wait this long for a `Stop` hook or an `end_turn` log
/// record before calling the turn interrupted (Claude's `Stop` does not run on interrupt).
pub const GRACE_MS: u64 = 3_000;
/// How often to look for new transcript files.
pub const DISCOVERY_MS: u64 = 5_000;
/// Only transcripts modified this recently are followed.
pub const ACTIVE_MS: u64 = 30 * 60 * 1000;
/// Inactive tails retain offsets and parser state in this bounded FIFO. Older entries
/// reattach through the usual 64 KiB backfill rather than retaining every past session.
pub const MAX_RESUME_TAILS: usize = 128;
/// Of the transcripts that have not changed for `ACTIVE_MS`, one discovery pass looks at this many and the next pass goes
/// on from there: somebody who has used Claude Code for months has thousands, and asking for the time of each every
/// `DISCOVERY_MS` was most of what an idle Busyholm cost. New files, files followed before and files of a registered
/// session are looked at in every pass. With a very long history one pass takes more, so that a round never lasts longer
/// than `LIST_MS`.
pub const OLD_PER_PASS: usize = 256;
/// What an old transcript gained while it waited for its turn is read from there on, up to this much.
const MAX_BACKFILL_BYTES: u64 = 16 << 20;
/// The folders are listed again when one of them has changed, and this often in any case.
pub const LIST_MS: u64 = 60_000;
const SETTLED_MS: u64 = 10_000;
const REGISTRY_MAX_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct ClaudeConfig {
    /// One connector per Claude data root; extra roots are separate, explicit adapters.
    pub root: PathBuf,
}

impl ClaudeConfig {
    /// An absolute `CLAUDE_CONFIG_DIR` wins, exactly as written; otherwise `<home>/.claude`. The installer
    /// (`Layout::from_env_with`) ignores a relative or empty value too, so both use the same folder.
    pub fn resolve(home: &Path, config_dir_env: Option<&str>) -> ClaudeConfig {
        let root = config_dir_env.map(PathBuf::from).filter(|p| p.is_absolute());
        ClaudeConfig { root: root.unwrap_or_else(|| home.join(".claude")) }
    }
    /// The default root for this user, from the environment. `None` when no home folder is known.
    pub fn from_environment() -> Option<ClaudeConfig> {
        let home = fsx::home_dir()?;
        Some(ClaudeConfig::resolve(&home, fsx::config_dir_env().as_deref()))
    }
}

/// Counters for format drift and skipped input. Counts only.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CoreStats {
    pub unknown_hook_events: u64,
    pub oversize_lines: u64,
    pub bad_lines: u64,
    pub tail_resets: u64,
    pub registry_unreadable: u64,
}

#[derive(Clone, Default)]
struct Directory {
    host: HashMap<InstanceId, Host>,
    account: HashMap<InstanceId, String>,
}

struct TailEntry {
    state: TailState,
    /// Where the first read begins.
    start: Start,
    role: FileRole,
    reader: TranscriptReader,
}

/// The transcripts below a Claude data root, of sessions and of their subagents.
pub fn transcripts(fsx: &Fsx, root: &Path) -> Vec<(PathBuf, FileRole)> {
    Listing::new(fsx, root, 0, 0).found
}

/// The transcripts, and every folder that was looked through with the time of its last change (`None`: not there).
#[derive(Default)]
struct Listing {
    found: Vec<(PathBuf, FileRole)>,
    folders: Vec<(PathBuf, Option<u64>)>,
    /// Monotonic time until which unchanged folders mean an unchanged list.
    until: u64,
}

impl Listing {
    fn new(fsx: &Fsx, root: &Path, now_ms: u64, mono_ms: u64) -> Listing {
        let mut l = Listing { until: mono_ms + LIST_MS, ..Listing::default() };
        let projects = root.join("projects");
        for pd in l.open(fsx, &projects, now_ms).into_iter().filter(|i| i.is_dir) {
            let pdir = projects.join(&pd.name);
            for it in l.open(fsx, &pdir, now_ms) {
                if it.is_file && it.name.ends_with(".jsonl") {
                    l.found.push((pdir.join(&it.name), FileRole::Main));
                } else if it.is_dir {
                    let sub = pdir.join(&it.name).join("subagents");
                    l.agent_files(fsx, &sub, now_ms);
                    for run in l.open(fsx, &sub.join("workflows"), now_ms).into_iter().filter(|r| r.is_dir) {
                        l.agent_files(fsx, &sub.join("workflows").join(&run.name), now_ms);
                    }
                }
            }
        }
        l
    }

    fn agent_files(&mut self, fsx: &Fsx, dir: &Path, now_ms: u64) {
        for it in self.open(fsx, dir, now_ms).into_iter().filter(|i| i.is_file) {
            if let Some(stem) = it.name.strip_suffix(".jsonl").and_then(|s| s.strip_prefix("agent-")) {
                self.found.push((dir.join(&it.name), FileRole::Subagent { agent_id: stem.to_string() }));
            }
        }
    }

    fn open(&mut self, fsx: &Fsx, dir: &Path, now_ms: u64) -> Vec<DirItem> {
        let changed = fsx.metadata(dir).ok().map(|m| m.mtime_ms);
        let items = fsx.read_dir(dir);
        // Some disks count in whole seconds, so a folder that has just changed may change again unseen. The time of a
        // linked folder is not the time of its files. And a folder that could not be read is tried again in the next pass.
        if changed.map_or(items.is_ok(), |t| items.is_err() || now_ms < t.saturating_add(SETTLED_MS)) {
            self.until = 0;
        }
        self.folders.push((dir.to_path_buf(), changed));
        items.unwrap_or_default()
    }

    fn holds(&self, fsx: &Fsx, mono_ms: u64) -> bool {
        mono_ms < self.until && self.folders.iter().all(|(dir, t)| fsx.metadata(dir).ok().map(|m| m.mtime_ms) == *t)
    }
}

/// Everything except the identity hash source, so tests can drive it with a fake clock.
pub struct ClaudeCore {
    pub stats: CoreStats,
    cfg: ClaudeConfig,
    canonical_root: PathBuf,
    fsx: Fsx,
    dedup: Dedup,
    waits: Waits,
    registry: RegistryTracker,
    process: ProcessTracker,
    dir: Directory,
    tails: HashMap<PathBuf, TailEntry>,
    resume: VecDeque<(PathBuf, TailEntry)>,
    // Wall time for the event and monotonic time for the grace period.
    left_busy: HashMap<InstanceId, (u64, u64)>,
    last_discovery_mono: Option<u64>,
    /// Transcripts found unchanged for `ACTIVE_MS`, which file it was and its length then, and where among them the
    /// next pass goes on.
    old: HashMap<PathBuf, (FileId, u64)>,
    old_from: usize,
    listing: Listing,
    procs: Option<Vec<ProcInfo>>,
}

impl ClaudeCore {
    pub fn new(cfg: ClaudeConfig, fsx: Fsx) -> ClaudeCore {
        ClaudeCore {
            stats: CoreStats::default(),
            canonical_root: fsx::canonical_root(&cfg.root),
            cfg,
            fsx,
            dedup: Dedup::new(),
            waits: Waits::default(),
            registry: RegistryTracker::new(),
            process: ProcessTracker::new(),
            dir: Directory::default(),
            tails: HashMap::new(),
            resume: VecDeque::new(),
            left_busy: HashMap::new(),
            last_discovery_mono: None,
            old: HashMap::new(),
            old_from: 0,
            listing: Listing::default(),
            procs: None,
        }
    }

    /// Latest process snapshot, supplied by the collector's scanner (WP-06). Without one the
    /// core cannot tell a dead session from a live one, so it assumes alive.
    pub fn set_processes(&mut self, procs: Vec<ProcInfo>) {
        self.procs = Some(procs);
    }

    pub fn dedup_stats(&self) -> crate::dedup::DedupStats {
        self.dedup.stats
    }

    fn root_id(&self, id: &dyn Fn(&str) -> InstanceId) -> String {
        // Contract: salted hash of agent + ':' + the canonical root path (the collector's
        // hasher already prefixes the agent).
        id(&self.canonical_root.to_string_lossy())
    }

    fn admit_all(&mut self, events: Vec<PendingEvent>, out: &mut Vec<AgentEvent>, mono_ms: u64) {
        for ev in events {
            self.admit(ev, None, None, out, mono_ms);
        }
    }

    /// `call` is the tool call that a hook is about.
    fn admit(&mut self, mut ev: PendingEvent, call: Option<Call>, stop_hook_active: Option<bool>, out: &mut Vec<AgentEvent>, mono_ms: u64) {
        // The hook of one of several terminals with this session: the registry tells when the last one is gone.
        if ev.kind == EventKind::SessionEnd && ev.source == EventSource::Hook && self.registry.open_in(&ev.instance) > 1 {
            return;
        }
        // A notification is a request of its own only when it is not a late copy.
        let copy = matches!(ev.kind, EventKind::NeedsPermission | EventKind::NeedsAnswer) && call.is_none();
        if !copy {
            self.waits.observe(&mut ev, call, mono_ms);
        }
        if self.dedup.admit_at_with(&ev, mono_ms, stop_hook_active) {
            if copy {
                self.waits.observe(&mut ev, None, mono_ms);
            }
            if ev.kind == EventKind::TurnStart || (ev.source == EventSource::Hook
                && matches!(ev.kind, EventKind::NeedsPermission | EventKind::NeedsAnswer)) {
                self.left_busy.remove(&ev.instance);
            }
            out.push(ev);
        }
    }

    /// Hook body or status line body (routed by `hook_event_name` vs `rate_limits`).
    pub fn map_payload(
        &mut self,
        body: &[u8],
        now_ms: u64,
        id: &dyn Fn(&str) -> InstanceId,
    ) -> Result<Vec<AgentEvent>, MapError> {
        self.map_payload_at(body, now_ms, now_ms, id)
    }

    fn map_payload_at(
        &mut self,
        body: &[u8],
        now_ms: u64,
        mono_ms: u64,
        id: &dyn Fn(&str) -> InstanceId,
    ) -> Result<Vec<AgentEvent>, MapError> {
        if body.len() > MAX_BODY {
            return Err(MapError::TooLarge);
        }
        let doc: Value = serde_json::from_slice(body).map_err(|_| MapError::NotJson)?;
        let obj = doc.as_object().ok_or(MapError::NotObject)?;
        let is_hook = obj.get("hook_event_name").is_some_and(Value::is_string);
        // A status line body with no rate_limits (not a subscriber, or before the first API
        // response) is valid and simply yields no samples.
        let is_status = !is_hook && obj.contains_key("session_id");
        let (tool, call) = (text(obj, "tool_name").map(str::to_string), request_of(obj).map(str::to_string));
        drop(doc);

        let root = self.root_id(id);
        let dir = self.dir.clone();
        let host_of = |i: &InstanceId| dir.host.get(i).copied();
        let account_of = |i: &InstanceId| dir.account.get(i).cloned();
        let env = Env { now_ms, id, host_of: &host_of, account_of: &account_of, root_id: &root };

        let mut hook_stop_active = None;
        let events = if is_hook {
            let mapped = map_hook(body, &env)?;
            if mapped.unknown_event {
                self.stats.unknown_hook_events += 1;
            }
            hook_stop_active = mapped.stop_hook_active;
            mapped.events
        } else if is_status {
            map_statusline(body, &env)?
        } else {
            return Err(MapError::MissingField);
        };
        let call_id = call.map(|id| env.scoped("req", &id));
        let mut out = Vec::new();
        for ev in events {
            let call = tool.as_deref().map(|name| Call { name: Some(name), id: call_id.clone() });
            // The second word about a question names no call, like a notification.
            let call = call.filter(|c| ev.kind != EventKind::NeedsAnswer || c.id.is_some());
            let active = (ev.kind == EventKind::TurnEnd).then_some(hook_stop_active).flatten();
            self.admit(ev, call, active, &mut out, mono_ms);
        }
        Ok(out)
    }

    /// Startup: registry, the last 64 KiB of recently modified transcripts, processes.
    pub fn rebuild(&mut self, now_ms: u64, id: &dyn Fn(&str) -> InstanceId) -> Vec<AgentEvent> {
        self.rebuild_at(now_ms, now_ms, id)
    }

    fn rebuild_at(&mut self, now_ms: u64, mono_ms: u64, id: &dyn Fn(&str) -> InstanceId) -> Vec<AgentEvent> {
        self.canonical_root = fsx::canonical_root(&self.cfg.root);
        self.cycle(now_ms, mono_ms, id, true)
    }

    /// One bounded pass: registry, process snapshot, transcript tails, grace timers.
    pub fn poll(&mut self, now_ms: u64, id: &dyn Fn(&str) -> InstanceId) -> Vec<AgentEvent> {
        self.cycle(now_ms, now_ms, id, false)
    }

    fn scan_registry(&mut self) -> Vec<RegistryEntry> {
        let dir = self.cfg.root.join("sessions");
        let Ok(items) = self.fsx.read_dir(&dir) else { return Vec::new() };
        let mut entries = Vec::new();
        for item in items.into_iter().filter(|i| i.is_file) {
            let Some(pid) = registry_file_pid(&item.name) else { continue };
            match self.fsx.read_small(&dir.join(&item.name), REGISTRY_MAX_BYTES).ok().and_then(|b| parse_registry_entry(&b).ok()) {
                Some(e) if pid == e.pid => entries.push(e),
                _ => self.stats.registry_unreadable += 1,
            }
        }
        entries.sort_by_key(|e| e.pid);
        entries
    }

    fn discover(&mut self, now_ms: u64, mono_ms: u64, registered: &[RegistryEntry]) {
        let mut listing = std::mem::take(&mut self.listing);
        if !listing.holds(&self.fsx, mono_ms) {
            listing = Listing::new(&self.fsx, &self.cfg.root, now_ms, mono_ms);
            let present: HashSet<&PathBuf> = listing.found.iter().map(|(path, _)| path).collect();
            self.old.retain(|path, _| present.contains(path));
            self.tails.retain(|path, _| present.contains(path));
            self.resume.retain(|(path, _)| present.contains(path));
        }
        let resumable: HashSet<&PathBuf> = self.resume.iter().map(|(path, _)| path).collect();
        let per_pass = OLD_PER_PASS.max(self.old.len().div_ceil((LIST_MS / DISCOVERY_MS) as usize));
        let turn = self.old_from..self.old_from + per_pass;
        let mut old = 0;
        let look: Vec<&(PathBuf, FileRole)> = listing.found.iter().filter(|(path, _)| {
            let at_once = !self.old.contains_key(path) || resumable.contains(path)
                || registered.iter().any(|e| path.file_stem().is_some_and(|stem| stem == e.session_id.as_str()));
            old += usize::from(!at_once);
            at_once || turn.contains(&(old - 1))
        }).collect();
        self.old_from = if turn.end < old { turn.end } else { 0 };
        for (path, role) in look {
            let Ok(meta) = self.fsx.metadata(path) else {
                self.tails.remove(path);
                self.resume.retain(|(p, _)| p != path);
                continue;
            };
            if now_ms.saturating_sub(meta.mtime_ms) > ACTIVE_MS {
                self.old.insert(path.clone(), (meta.id, meta.len));
                if let Some(entry) = self.tails.remove(path) {
                    self.resume.push_back((path.clone(), entry));
                    if self.resume.len() > MAX_RESUME_TAILS {
                        self.resume.pop_front();
                    }
                }
                continue;
            }
            let before = self.old.remove(path);
            if !self.tails.contains_key(path) {
                let saved = self.resume.iter().position(|(p, _)| p == path)
                    .and_then(|i| self.resume.remove(i)).map(|(_, entry)| entry);
                let entry = saved.unwrap_or_else(|| TailEntry {
                    state: TailState::default(), role: role.clone(), reader: TranscriptReader::new(),
                    start: match before {
                        // From the line that was the last one then, so that nothing it gained is lost or read twice,
                        // or the usual piece at the end when that is more.
                        Some((id, len)) if id == meta.id && len <= meta.len => {
                            let gained = last_line_start(&self.fsx, path, len).unwrap_or(len.saturating_sub(BACKFILL_BYTES));
                            Start::At(gained.min(meta.len.saturating_sub(BACKFILL_BYTES)).max(meta.len.saturating_sub(MAX_BACKFILL_BYTES)))
                        }
                        Some(_) => Start::Tail(MAX_BACKFILL_BYTES), // another file, or cut: all of it is new
                        None => Start::Tail(BACKFILL_BYTES),
                    },
                });
                self.tails.insert(path.clone(), entry);
            }
        }
        self.listing = listing;
    }

    fn cycle(&mut self, now_ms: u64, mono_ms: u64, id: &dyn Fn(&str) -> InstanceId, rebuild: bool) -> Vec<AgentEvent> {
        let mut out: Vec<AgentEvent> = Vec::new();
        let root = self.root_id(id);

        // 1. Registry.
        let entries = self.scan_registry();
        let procs = self.procs.clone();
        // A registry file whose pid now runs another program is a leftover, not a terminal (review: a reused pid kept
        // a session listed). Only a program that cannot be a Claude is left out.
        self.registry.set_other_programs(procs.iter().flatten().filter(|p| !may_be_claude(&p.exe)).map(|p| p.pid).collect());

        // A pid is dead when it is ABSENT from the snapshot, runs a program that cannot be a Claude, or has
        // a different process start. A time-zone shift is not a different start; same_process_start knows that shape.
        // A missing start says nothing: older registry entries did not always carry one.
        let alive = |pid: u32, start: &str| match &procs {
            Some(list) => list.iter().any(|p| p.pid == pid && may_be_claude(&p.exe)
                && (start.is_empty() || p.start.is_empty() || same_process_start(start, &p.start))),
            None => true,
        };
        let reg = {
            let dir = self.dir.clone();
            let host_of = |i: &InstanceId| dir.host.get(i).copied();
            let account_of = |i: &InstanceId| dir.account.get(i).cloned();
            let env = Env { now_ms, id, host_of: &host_of, account_of: &account_of, root_id: &root };
            self.registry.observe(&entries, &alive, &env)
        };
        for (inst, host, account) in &reg.learned {
            self.dir.host.insert(inst.clone(), *host);
            if let Some(a) = account {
                self.dir.account.insert(inst.clone(), a.clone());
            }
        }
        for inst in reg.left_busy {
            self.left_busy.entry(inst).or_insert((now_ms, mono_ms));
        }
        self.admit_all(reg.events, &mut out, mono_ms);

        let dir = self.dir.clone();
        let host_of = |i: &InstanceId| dir.host.get(i).copied();
        let account_of = |i: &InstanceId| dir.account.get(i).cloned();
        let env = Env { now_ms, id, host_of: &host_of, account_of: &account_of, root_id: &root };

        // Read the same bounded scan once. A session dialog is neither a tool call nor
        // its answer, so it must never enter Waits or consume a hook in Dedup.
        let dialogs = self.registry.dialogs(&entries, procs.as_deref().unwrap_or_default(), &env, rebuild);

        // 2. Processes. A registered pid is known by the start string the registry holds, so a scanner that prints
        // the same start differently does not look like a new process (a ghost resident plus a process_down).
        if let Some(list) = &procs {
            let registry = &self.registry;
            let list: Vec<ProcInfo> = list.iter().map(|p| match registry.proc_start_of(p.pid) {
                Some(start) => ProcInfo { start: start.to_string(), ..p.clone() },
                None => p.clone(),
            }).collect();
            let events = self.process.observe(&list, &|pid, start| registry.instance_for(pid, start), &env);
            self.admit_all(events, &mut out, mono_ms);
        }

        // 3. Transcripts.
        if rebuild || self.last_discovery_mono.is_none_or(|t| mono_ms.saturating_sub(t) >= DISCOVERY_MS) {
            if rebuild {
                self.listing = Listing::default();
            }
            self.discover(now_ms, mono_ms, &entries);
            self.last_discovery_mono = Some(mono_ms);
        }
        let mut events: Vec<PendingEvent> = Vec::new();
        let mut dead: Vec<PathBuf> = Vec::new();
        let mut paths: Vec<PathBuf> = self.tails.keys().cloned().collect();
        paths.sort();
        for path in paths {
            let Some(entry) = self.tails.get_mut(&path) else { continue };
            // The reader belongs to this tail so evicting its resume entry releases all
            // cached turn, message and child state as well as the byte offset.
            let reader = &mut entry.reader;
            let bad_before = reader.stats.bad_lines;
            let role = entry.role.clone();
            // A transcript met while Busyholm runs is an old session that goes on (or a new one). What it told long ago,
            // yesterday's limit say, is not news. But a limit that still holds, when nothing came after it, does count.
            let old_news = !rebuild && entry.state.id.is_none();
            let mut lines: Vec<PendingEvent> = Vec::new();
            match tail_step(&self.fsx, &path, &mut entry.state, entry.start, &mut |line| {
                lines.extend(reader.on_line(line, &role, &env));
            }) {
                Ok(o) => {
                    self.stats.oversize_lines += u64::from(o.skipped_oversize);
                    self.stats.tail_resets += u64::from(o.reset);
                }
                Err(_) => dead.push(path),
            }
            if old_news {
                lines = TranscriptReader::reduce_history(lines, now_ms);
                let goes_on: HashSet<InstanceId> = lines.iter().filter(|e| !TranscriptReader::is_history(e, now_ms) && TranscriptReader::bears_state(e))
                    .map(|e| e.instance.clone()).collect();
                lines.retain(|e| !TranscriptReader::is_history(e, now_ms)
                    || !goes_on.contains(&e.instance) && e.limit.as_ref().and_then(|l| l.resets_at).is_some_and(|at| at > now_ms));
            }
            events.extend(lines);
            self.stats.bad_lines += reader.stats.bad_lines - bad_before;
        }
        for p in dead {
            self.tails.remove(&p);
        }
        let events = TranscriptReader::reduce_history(events, now_ms);
        self.admit_all(events, &mut out, mono_ms);

        // 4. Registry left busy and nothing explained it: the user interrupted.
        if !rebuild {
            let mut due: Vec<(InstanceId, u64)> = self
                .left_busy
                .iter()
                .filter_map(|(i, &(since, start))| {
                    (mono_ms.saturating_sub(start) >= GRACE_MS).then(|| (i.clone(), since))
                })
                .collect();
            due.sort();
            for (inst, since) in due {
                self.left_busy.remove(&inst);
                if self.dedup.has_open_turn(&inst) {
                    let ev = Draft::new(&env, EventKind::TurnInterrupted, EventSource::Registry, Confidence::Inferred, inst.clone(), env.host(&inst))
                        .account((env.account_of)(&inst))
                        .et(Some(since))
                        .detail(|d| d.stop_reason = Some(StopReason::Interrupted))
                        .done();
                    self.admit_all(vec![ev], &mut out, mono_ms);
                }
            }
        }
        for dialog in dialogs {
            if dialog.kind != EventKind::Answered {
                self.left_busy.remove(&dialog.instance);
            } else if dialog.et.is_some() && !rebuild {
                // A positive close (including Escape) also ends the reminder in Dedup.
                // The next PermissionRequest can arrive before the idle grace timer.
                self.dedup.admit_at(&dialog, mono_ms);
            }
            out.push(dialog);
        }
        out
    }
}

pub struct ClaudeAdapter {
    core: ClaudeCore,
}

impl ClaudeAdapter {
    pub fn new(cfg: ClaudeConfig, fsx: Fsx) -> ClaudeAdapter {
        ClaudeAdapter { core: ClaudeCore::new(cfg, fsx) }
    }
    /// For the collector's scanner to hand over process snapshots and to read counters.
    pub fn core_mut(&mut self) -> &mut ClaudeCore {
        &mut self.core
    }
}

fn to_adapter_error(_: MapError) -> AdapterError {
    AdapterError::InvalidPayload
}

impl Adapter for ClaudeAdapter {
    fn tool(&self) -> Tool {
        Tool::Claude
    }
    fn map_hook(&mut self, body: &[u8], ctx: &AdapterContext) -> Result<Vec<AgentEvent>, AdapterError> {
        self.core
            .map_payload_at(body, ctx.now_ms(), ctx.clock.monotonic_ms(), &|raw| ctx.instance(Tool::Claude, raw))
            .map_err(to_adapter_error)
    }
    fn rebuild(&mut self, ctx: &AdapterContext) -> Result<Vec<AgentEvent>, AdapterError> {
        Ok(self.core.rebuild_at(ctx.now_ms(), ctx.clock.monotonic_ms(), &|raw| ctx.instance(Tool::Claude, raw)))
    }
    fn poll(&mut self, ctx: &AdapterContext) -> Result<Vec<AgentEvent>, AdapterError> {
        Ok(self.core.cycle(ctx.now_ms(), ctx.clock.monotonic_ms(), &|raw| ctx.instance(Tool::Claude, raw), false))
    }
}
