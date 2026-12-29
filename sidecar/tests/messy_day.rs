//! A long, ordinary, messy day of Claude Code and Codex, replayed in seconds. The real adapters read real files (invented
//! registry entries, transcripts and rollouts) and invented hook calls; the test moves the clock. At each step the state
//! on the island is compared with what a person at the desk would call right. All steps of a day are looked at before it
//! fails, so one wrong state does not hide the next.
use std::{collections::BTreeMap, fs, io::Write, path::{Path, PathBuf}, sync::{Arc, Mutex, atomic::{AtomicU32, Ordering}}, time::{Duration, UNIX_EPOCH}};
use collector::{Adapter, AdapterContext, AdapterError, Clock, Collector, CollectorOutput, FakeClock, IdentityHasher,
    contracts::{Validate, common::Tool, snapshot::AgentState}, ledger::{Calendar, FixedCalendar}};
use collector_claude::ClaudeConfig;
use collector_codex::CodexAdapter;
use collector_wp06::{ProcInfo, ProcessSource};
use serde_json::{json, Value};

/// 2026-10-12 12:00 UTC.
const NOON: u64 = 1_791_806_400_000;
const SECOND: u64 = 1_000;
const MINUTE: u64 = 60 * SECOND;
const HOUR: u64 = 60 * MINUTE;
const START: &str = "startup";

#[derive(Clone, Default)]
struct Processes(Arc<Mutex<Vec<ProcInfo>>>);
impl ProcessSource for Processes {
    fn snapshot(&mut self) -> Result<Vec<ProcInfo>, AdapterError> { Ok(self.0.lock().unwrap().clone()) }
}

/// The desk: the files of both agents, their processes, and Busyholm looking at them.
struct Day {
    dir: PathBuf,
    clock: Arc<FakeClock>,
    calendar: Arc<dyn Calendar>,
    ctx: AdapterContext,
    procs: Processes,
    claude: sidecar::ClaudeWithProcesses,
    codex: sidecar::CodexWithProcesses,
    core: Collector,
    moments: Vec<(String, String)>,
    wrong: Vec<String>,
}

impl Day {
    fn new(name: &str) -> Day { Day::with(name, Arc::new(FixedCalendar(0))) }
    fn with(name: &str, calendar: Arc<dyn Calendar>) -> Day {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().canonicalize().unwrap()
            .join(format!("bh-day-{name}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&dir);
        for sub in ["claude/sessions", "claude/projects/-invented", "codex/sessions/2026/10/12"] { fs::create_dir_all(dir.join(sub)).unwrap(); }
        let clock = Arc::new(FakeClock::new(NOON));
        let ctx = AdapterContext { clock: clock.clone(), identities: IdentityHasher::new([5; 32]) };
        let procs = Processes::default();
        let (claude, codex) = Day::adapters(&dir, &procs);
        let core = Collector::with_calendar(clock.clone(), 1, calendar.clone());
        let mut day = Day { dir, clock, calendar, ctx, procs, claude, codex, core, moments: Vec::new(), wrong: Vec::new() };
        day.rebuild();
        day
    }
    fn adapters(dir: &Path, procs: &Processes) -> (sidecar::ClaudeWithProcesses, sidecar::CodexWithProcesses) {
        (sidecar::claude_adapter(ClaudeConfig { root: dir.join("claude") }, Some(Box::new(procs.clone()))),
         sidecar::codex_adapter(CodexAdapter::watch(dir.join("codex/sessions")).unwrap(), Some(Box::new(procs.clone()))))
    }
    fn rebuild(&mut self) {
        let mut events = self.claude.rebuild(&self.ctx).unwrap();
        events.extend(self.codex.rebuild(&self.ctx).unwrap());
        let out = self.core.rebuild(events).unwrap();
        self.note(out);
    }
    /// Busyholm ends and starts again after a while, with what it keeps on disk.
    fn quit_for(&mut self, ms: u64) {
        let out = self.core.tick();
        self.note(out);
        let (ledger, alerts) = (self.core.ledger().clone(), self.core.pending_alerts());
        let (coverage, resumed) = (self.core.coverage_record(), self.core.resumed_sessions().clone());
        for v in [ledger.validate(), alerts.validate()] { v.unwrap(); }
        self.clock.advance(ms);
        self.core = Collector::with_calendar(self.clock.clone(), 1, self.calendar.clone());
        self.core.load_ledger(ledger).unwrap();
        self.core.restore_pending(alerts).unwrap();
        self.core.restore_resumed_sessions(resumed).unwrap();
        self.core.restore_coverage(coverage).unwrap();
        (self.claude, self.codex) = Day::adapters(&self.dir, &self.procs);
        self.rebuild();
    }
    fn note(&mut self, out: Vec<CollectorOutput>) {
        for o in out {
            if let CollectorOutput::Moment(m) = o {
                m.validate().unwrap();
                let kind = serde_json::to_value(m.kind).unwrap().as_str().unwrap().to_owned();
                self.moments.push((kind, m.agent.unwrap_or_default()));
            }
        }
    }
    fn ingest(&mut self, events: Vec<collector::contracts::AgentEvent>) {
        for e in events { if let Ok(out) = self.core.ingest(e) { self.note(out); } }
    }
    /// As the service does it: both adapters once a second.
    fn wait(&mut self, ms: u64) {
        let mut left = ms;
        while left > 0 {
            let step = left.min(SECOND);
            self.clock.advance(step);
            left -= step;
            self.poll();
        }
    }
    fn poll(&mut self) {
        let mut events = self.claude.poll(&self.ctx).unwrap();
        events.extend(self.codex.poll(&self.ctx).unwrap());
        self.ingest(events);
        let out = self.core.tick();
        self.note(out);
        self.core.snapshot().validate().unwrap();
        self.core.ledger().validate().unwrap();
    }
    fn hook(&mut self, tool: Tool, body: Value) {
        self.clock.advance(20);
        let body = body.to_string();
        let events = if tool == Tool::Claude { self.claude.map_hook(body.as_bytes(), &self.ctx) } else { self.codex.map_hook(body.as_bytes(), &self.ctx) }.unwrap();
        self.ingest(events);
    }
    fn iso(&self) -> String { iso(self.clock.now_ms()) }
    /// Adds lines to a file that then carries the time of the test clock.
    fn append(&mut self, file: &str, lines: &[Value]) {
        let path = self.dir.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut f = fs::OpenOptions::new().create(true).append(true).open(&path).unwrap();
        for line in lines { writeln!(f, "{line}").unwrap(); }
        f.set_modified(UNIX_EPOCH + Duration::from_millis(self.clock.now_ms())).unwrap();
        // The file notice of the system comes a moment later.
        if file.starts_with("codex/") { std::thread::sleep(Duration::from_millis(40)); }
    }
    fn state(&self, tool: Tool, raw: &str) -> String {
        let id = self.ctx.instance(tool, raw);
        self.core.snapshot().agents.iter().find(|a| a.id == id).map_or("none".into(), |a| name(a.state))
    }
    fn see(&mut self, when: &str, tool: Tool, raw: &str, right: &str) {
        let is = self.state(tool, raw);
        if is != right { self.wrong.push(format!("{when}: {raw} shows {is}, right is {right}")); }
    }
    fn count_shown(&mut self, when: &str, right: usize) {
        let shown: Vec<_> = self.core.snapshot().agents.iter().map(|a| name(a.state)).collect();
        if shown.len() != right { self.wrong.push(format!("{when}: {} residents {shown:?}, right is {right}", shown.len())); }
    }
    fn rings(&mut self, when: &str, kind: &str, right: usize) {
        let n = self.moments.iter().filter(|(k, _)| k == kind).count();
        if n != right { self.wrong.push(format!("{when}: {n} times {kind}, right is {right}")); }
    }
    fn counts(&self, tool: Tool) -> BTreeMap<String, u64> {
        let mut sum = BTreeMap::new();
        for day in self.core.ledger().days.values() {
            if let Some(c) = day.get(&tool) {
                for (k, v) in serde_json::to_value(c).unwrap().as_object().unwrap() { *sum.entry(k.clone()).or_default() += v.as_u64().unwrap_or(0); }
            }
        }
        sum
    }
    fn counted(&mut self, when: &str, tool: Tool, what: &str, right: u64) {
        let n = self.counts(tool).get(what).copied().unwrap_or(0);
        if n != right { self.wrong.push(format!("{when}: {what} is {n}, right is {right}")); }
    }
    fn end(self) {
        let _ = fs::remove_dir_all(&self.dir);
        assert!(self.wrong.is_empty(), "\n  {}\n", self.wrong.join("\n  "));
    }
}
fn name(s: AgentState) -> String { serde_json::to_value(s).unwrap().as_str().unwrap().to_owned() }
fn iso(ms: u64) -> String { jiff::Timestamp::from_millisecond(ms as i64).unwrap().to_string() }

/// One Claude Code in a terminal: writes its transcript, its registry file and its hooks in the order the real one does.
struct Claude { id: String, pid: u32, started: u64, turn: u32, calls: u32 }
impl Claude {
    fn open(day: &mut Day, id: &str, pid: u32, source: &str) -> Claude {
        let started = day.clock.now_ms();
        day.procs.0.lock().unwrap().push(ProcInfo { pid, start_ms: started, name: "2.1.296".into(), path: Some("/Users/someone/.local/share/claude/versions/2.1.296".into()) });
        let c = Claude { id: id.into(), pid, started, turn: 0, calls: 0 };
        c.register(day, "idle");
        c.hook(day, "SessionStart", json!({"source": source}));
        c
    }
    fn file(&self) -> String { format!("claude/projects/-invented/{}.jsonl", self.id) }
    fn prompt_id(&self) -> String { format!("{}-p{}", self.id, self.turn) }
    fn register(&self, day: &mut Day, status: &str) {
        let now = day.clock.now_ms();
        let mut entry = json!({"pid": self.pid, "sessionId": self.id, "startedAt": self.started, "procStart": sidecar::lstart(self.started),
            "version": "2.1.296", "kind": "interactive", "entrypoint": "cli", "status": status, "statusUpdatedAt": now, "updatedAt": now});
        if status == "waiting" { entry["waitingFor"] = json!("permission"); }
        let path = day.dir.join(format!("claude/sessions/{}.json", self.pid));
        fs::write(&path, entry.to_string()).unwrap();
        fs::File::options().write(true).open(&path).unwrap().set_modified(UNIX_EPOCH + Duration::from_millis(now)).unwrap();
    }
    fn hook(&self, day: &mut Day, event: &str, more: Value) {
        let mut body = json!({"hook_event_name": event, "session_id": self.id, "prompt_id": self.prompt_id(), "permission_mode": "default"});
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        day.hook(Tool::Claude, body);
    }
    fn line(&self, day: &mut Day, more: Value) {
        let line = self.record(day, more);
        day.append(&self.file(), &[line]);
    }
    fn record(&self, day: &Day, more: Value) -> Value {
        let mut line = json!({"sessionId": self.id, "version": "2.1.296", "entrypoint": "cli", "timestamp": day.iso()});
        line.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        line
    }
    fn prompt(&mut self, day: &mut Day) {
        self.turn += 1;
        self.hook(day, "UserPromptSubmit", json!({}));
        self.register(day, "busy");
        self.line(day, json!({"type": "user", "promptId": self.prompt_id(), "origin": {"kind": "human"}, "message": {"role": "user", "content": "x"}}));
    }
    fn says(&mut self, content: Value, stop: &str) -> Value {
        self.calls += 1;
        json!({"type": "assistant", "message": {"id": format!("m{}-{}", self.id, self.calls), "role": "assistant", "content": [content], "stop_reason": stop,
            "usage": {"input_tokens": 100, "output_tokens": 10}}})
    }
    fn tool(&mut self, day: &mut Day, name: &str) -> String {
        let said = self.says(json!({"type": "tool_use", "id": format!("{}-t{}", self.id, self.calls + 1), "name": name, "input": {}}), "tool_use");
        self.line(day, said);
        let id = format!("{}-t{}", self.id, self.calls);
        self.hook(day, "PreToolUse", json!({"tool_name": name, "tool_use_id": id}));
        id
    }
    fn result(&self, day: &mut Day, name: &str, id: &str) {
        self.hook(day, "PostToolUse", json!({"tool_name": name, "tool_use_id": id}));
        self.log_result(day, id);
    }
    fn log_result(&self, day: &mut Day, id: &str) {
        self.line(day, json!({"type": "user", "promptId": self.prompt_id(), "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": "x"}]}}));
    }
    fn asks(&self, day: &mut Day, name: &str) {
        self.hook(day, "PermissionRequest", json!({"tool_name": name}));
        self.register(day, "waiting");
    }
    /// Somebody answers in the terminal: only the registry tells at once.
    fn allowed(&self, day: &mut Day) { day.clock.advance(50); self.register(day, "busy"); }
    fn finish(&mut self, day: &mut Day) {
        let said = self.says(json!({"type": "text", "text": "x"}), "end_turn");
        self.line(day, said);
        self.hook(day, "Stop", json!({"stop_hook_active": false}));
        self.register(day, "idle");
    }
    fn gone(&self, day: &mut Day) { let pid = self.pid; day.procs.0.lock().unwrap().retain(|p| p.pid != pid); }
    fn exit(&self, day: &mut Day) {
        self.hook(day, "SessionEnd", json!({"reason": "prompt_input_exit"}));
        fs::remove_file(day.dir.join(format!("claude/sessions/{}.json", self.pid))).unwrap();
        self.gone(day);
    }
    fn helper(&self, day: &mut Day, agent: &str) { self.hook(day, "SubagentStart", json!({"agent_id": agent, "agent_type": "general-purpose"})); }
    fn helper_line(&self, day: &mut Day, agent: &str, line: Value) {
        let line = self.record(day, line);
        day.append(&format!("claude/projects/-invented/{}/subagents/agent-{agent}.jsonl", self.id), &[line]);
    }
}

/// One Codex: its rollout and its hooks. `Stop` and `SubagentStop` run before `task_complete` is written.
struct Codex { id: String, main: String, file: String, turn: u32, calls: u32, turn_started: u64 }
impl Codex {
    fn open(day: &mut Day, id: &str) -> Codex {
        let c = Codex { id: id.into(), main: id.into(), file: format!("codex/sessions/2026/10/12/rollout-{id}.jsonl"), turn: 0, calls: 0, turn_started: 0 };
        let mut procs = day.procs.0.lock().unwrap();
        if !procs.iter().any(|p| p.name == "codex") { procs.push(ProcInfo { pid: 77, start_ms: NOON, name: "codex".into(), path: Some("/opt/homebrew/bin/codex".into()) }); }
        drop(procs);
        c.hook(day, "SessionStart", json!({"source": START}));
        let now = day.iso();
        c.line(day, "session_meta", json!({"id": id, "session_id": id, "timestamp": now, "source": "cli", "cli_version": "0.162.1"}));
        c
    }
    fn child(&self, id: &str) -> Codex { Codex { id: id.into(), main: self.id.clone(), file: format!("codex/sessions/2026/10/12/rollout-{id}.jsonl"), turn: 0, calls: 0, turn_started: 0 } }
    fn meta(&self, day: &Day) -> Value {
        json!({"timestamp": day.iso(), "type": "session_meta", "payload": {"id": self.id, "session_id": self.main, "parent_thread_id": self.main, "timestamp": day.iso(),
            "source": {"subagent": {"thread_spawn": {"parent_thread_id": self.main, "depth": 1}}}, "cli_version": "0.162.1"}})
    }
    fn turn_id(&self) -> String { format!("{}-u{}", self.id, self.turn) }
    fn hook(&self, day: &mut Day, event: &str, more: Value) {
        let mut body = json!({"hook_event_name": event, "session_id": self.main, "turn_id": self.turn_id(), "model": "gpt-6.1"});
        if self.main != self.id { body["agent_id"] = json!(self.id); body["agent_type"] = json!("worker"); }
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        day.hook(Tool::Codex, body);
    }
    fn line(&self, day: &mut Day, kind: &str, payload: Value) {
        let line = json!({"timestamp": day.iso(), "type": kind, "payload": payload});
        day.append(&self.file, &[line]);
    }
    fn started(&mut self, day: &mut Day) {
        self.turn += 1;
        self.turn_started = day.clock.now_ms();
        self.line(day, "event_msg", json!({"type": "task_started", "turn_id": self.turn_id(), "started_at": self.turn_started / 1000}));
    }
    fn prompt(&mut self, day: &mut Day) {
        self.started(day);
        self.hook(day, "UserPromptSubmit", json!({}));
    }
    fn call(&mut self) -> String { self.calls += 1; format!("{}-c{}", self.id, self.calls) }
    fn tool(&mut self, day: &mut Day) -> String {
        let id = self.call();
        self.line(day, "response_item", json!({"type": "function_call", "name": "shell", "arguments": "{}", "call_id": id}));
        self.hook(day, "PreToolUse", json!({"tool_name": "Bash", "tool_use_id": id}));
        id
    }
    fn result(&self, day: &mut Day, id: &str) {
        self.hook(day, "PostToolUse", json!({"tool_name": "Bash", "tool_use_id": id}));
        self.line(day, "event_msg", json!({"type": "item_completed", "turn_id": self.turn_id(), "item": {"type": "CommandExecution", "id": id, "status": "completed"}}));
        self.line(day, "response_item", json!({"type": "function_call_output", "call_id": id, "output": "x"}));
    }
    fn complete(&self, day: &mut Day, error: Value) {
        let now = day.clock.now_ms();
        let mut done = json!({"type": "task_complete", "turn_id": self.turn_id(), "started_at": self.turn_started / 1000, "completed_at": now / 1000, "duration_ms": now.saturating_sub(self.turn_started)});
        if !error.is_null() { done["error"] = error; }
        self.line(day, "event_msg", done);
    }
    fn finish(&self, day: &mut Day) {
        self.hook(day, if self.main == self.id { "Stop" } else { "SubagentStop" }, json!({}));
        self.complete(day, Value::Null);
    }
}

// ---------------------------------------------------------------------------------------------------------------------

#[test]
fn an_ordinary_turn_of_both() {
    let mut day = Day::new("ordinary");
    let mut c = Claude::open(&mut day, "claude", 10, START);
    let mut x = Codex::open(&mut day, "codex");
    day.wait(3 * SECOND);
    c.prompt(&mut day); x.prompt(&mut day);
    day.wait(2 * SECOND);
    day.see("prompt", Tool::Claude, "claude", "working"); day.see("prompt", Tool::Codex, "codex", "working");
    let t = c.tool(&mut day, "Bash"); let u = x.tool(&mut day);
    day.wait(4 * MINUTE);
    day.see("a long command", Tool::Claude, "claude", "working"); day.see("a long command", Tool::Codex, "codex", "working");
    c.result(&mut day, "Bash", &t); x.result(&mut day, &u);
    day.wait(6 * SECOND);
    c.finish(&mut day); x.finish(&mut day);
    day.see("the end", Tool::Claude, "claude", "your_turn"); day.see("the end", Tool::Codex, "codex", "your_turn");
    day.wait(30 * SECOND);
    day.rings("one end each", "turn_end", 2);
    c.exit(&mut day); x.hook(&mut day, "SessionEnd", json!({"reason": "other"}));
    day.wait(10 * SECOND);
    day.count_shown("both closed", 0);
    for tool in [Tool::Claude, Tool::Codex] { day.counted("the day", tool, "turns", 1); day.counted("the day", tool, "sessions", 1); }
    day.end();
}

#[test]
fn a_short_headless_run_leaves_nobody() {
    for pause in [300, 1_500, 4_000, 7_000] {
        let mut day = Day::new("headless");
        let mut c = Claude::open(&mut day, "claude", 10, START);
        c.prompt(&mut day);
        day.wait(pause);
        let t = c.tool(&mut day, "Read"); day.clock.advance(80); c.result(&mut day, "Read", &t);
        day.wait(pause);
        c.finish(&mut day); c.exit(&mut day);
        for s in [1, 2, 6, 20] { day.wait(s * SECOND); day.count_shown(&format!("steps of {pause} ms, {s} s after the end"), 0); }
        day.rings("one end", "turn_end", 1);
        day.counted("the day", Tool::Claude, "turns", 1); day.counted("the day", Tool::Claude, "sessions", 1);
        day.end();
    }
}

#[test]
fn a_claude_helper_that_is_done_is_gone() {
    let mut day = Day::new("claude-helper");
    let mut c = Claude::open(&mut day, "claude", 10, START);
    c.prompt(&mut day);
    day.wait(2 * SECOND);
    let task = c.tool(&mut day, "Agent");
    c.helper(&mut day, "h1");
    c.helper_line(&mut day, "h1", json!({"type": "user", "isSidechain": true, "message": {"role": "user", "content": "x"}}));
    day.wait(8 * SECOND);
    day.see("the helper works", Tool::Claude, "claude", "working"); day.count_shown("the helper works", 2);
    c.hook(&mut day, "PreToolUse", json!({"agent_id": "h1", "tool_name": "Read", "tool_use_id": "h1-a"}));
    c.hook(&mut day, "PostToolUse", json!({"agent_id": "h1", "tool_name": "Read", "tool_use_id": "h1-a"}));
    c.helper_line(&mut day, "h1", json!({"type": "assistant", "isSidechain": true, "message": {"id": "mh", "role": "assistant", "content": [{"type": "text", "text": "x"}], "stop_reason": "end_turn", "usage": {"input_tokens": 5, "output_tokens": 5}}}));
    c.hook(&mut day, "SubagentStop", json!({"agent_id": "h1"}));
    c.result(&mut day, "Agent", &task);
    for s in [1, 5, 30] { day.wait(s * SECOND); day.count_shown(&format!("{s} s after the helper"), 1); }
    day.see("the main one goes on", Tool::Claude, "claude", "working");
    c.finish(&mut day);
    day.wait(5 * SECOND);
    day.see("the end", Tool::Claude, "claude", "your_turn"); day.rings("the end", "turn_end", 1);
    day.end();
}

#[test]
fn a_codex_helper_that_is_done_is_gone() {
    let mut day = Day::new("codex-helper");
    let mut x = Codex::open(&mut day, "codex");
    x.prompt(&mut day);
    day.wait(2 * SECOND);
    let mut h = x.child("helper");
    let meta = h.meta(&day); let file = h.file.clone();
    day.append(&file, &[meta]);
    h.started(&mut day); h.hook(&mut day, "SubagentStart", json!({}));
    day.wait(8 * SECOND);
    day.count_shown("the helper works", 2);
    let t = h.tool(&mut day); day.wait(2 * SECOND); h.result(&mut day, &t);
    day.wait(2 * SECOND);
    h.finish(&mut day);
    for s in [1, 5, 30] { day.wait(s * SECOND); day.count_shown(&format!("{s} s after the helper"), 1); }
    day.see("the main one goes on", Tool::Codex, "codex", "working");
    x.finish(&mut day);
    day.wait(5 * SECOND);
    day.see("the end", Tool::Codex, "codex", "your_turn");
    day.end();
}

#[test]
fn a_codex_helper_with_the_context_of_its_parent_does_not_finish_the_parents_turns_again() {
    let mut day = Day::new("codex-fork");
    let mut x = Codex::open(&mut day, "codex");
    for _ in 0..5 { x.prompt(&mut day); day.wait(8 * SECOND); x.finish(&mut day); day.wait(20 * SECOND); }
    x.prompt(&mut day);
    day.wait(10 * SECOND);
    day.rings("five turns", "turn_end", 5); day.counted("five turns", Tool::Codex, "turns", 5);
    // spawn_agent gives the history along (fork_turns is "all" unless told otherwise). Codex writes it into the rollout
    // of the helper, every record with the time of now.
    let mut h = x.child("helper");
    let mut copy = vec![h.meta(&day)];
    for line in fs::read_to_string(day.dir.join(&x.file)).unwrap().lines() {
        let mut v: Value = serde_json::from_str(line).unwrap();
        v["timestamp"] = json!(day.iso());
        let kind = v["payload"]["type"].as_str().unwrap_or("").to_owned();
        if v["type"] != "response_item" || kind == "message" { copy.push(v); }
    }
    let file = h.file.clone();
    day.append(&file, &copy);
    day.poll();
    h.started(&mut day); h.hook(&mut day, "SubagentStart", json!({}));
    day.wait(10 * SECOND);
    day.see("the helper works", Tool::Codex, "helper", "working");
    day.rings("a helper began", "turn_end", 5);
    day.counted("a helper began", Tool::Codex, "subagent_turns", 0); day.counted("a helper began", Tool::Codex, "turns", 5);
    // A fork of a session whose history is in the older format ("legacy") begins with the same copies.
    let mut f = Codex { id: "fork".into(), main: "fork".into(), file: "codex/sessions/2026/10/12/rollout-fork.jsonl".into(), turn: 0, calls: 0, turn_started: 0 };
    let now = day.iso();
    copy[0] = json!({"timestamp": now, "type": "session_meta", "payload": {"id": "fork", "session_id": "fork", "forked_from_id": "codex", "timestamp": now, "source": "cli", "cli_version": "0.162.1"}});
    for line in &mut copy { line["timestamp"] = json!(now); }
    f.hook(&mut day, "SessionStart", json!({"source": "fork"}));
    day.wait(8 * SECOND);
    let file = f.file.clone();
    day.append(&file, &copy);
    day.wait(5 * SECOND);
    day.rings("a fork", "turn_end", 5); day.counted("a fork", Tool::Codex, "turns", 5); day.counted("a fork", Tool::Codex, "sessions", 2);
    f.prompt(&mut day); day.wait(8 * SECOND); f.finish(&mut day); day.wait(5 * SECOND);
    day.see("the fork's own turn", Tool::Codex, "fork", "your_turn"); day.counted("the fork's own turn", Tool::Codex, "turns", 6);
    day.end();
}

#[test]
fn a_restart_in_the_middle_of_a_long_command() {
    for minutes_before in [1, 12] {
        let mut day = Day::new("restart-working");
        let mut c = Claude::open(&mut day, "claude", 10, START);
        let mut x = Codex::open(&mut day, "codex");
        day.wait(3 * SECOND);
        c.prompt(&mut day); x.prompt(&mut day);
        for _ in 0..minutes_before { day.wait(50 * SECOND); let t = c.tool(&mut day, "Read"); let u = x.tool(&mut day); day.wait(10 * SECOND); c.result(&mut day, "Read", &t); x.result(&mut day, &u); }
        let t = c.tool(&mut day, "Bash"); let u = x.tool(&mut day);
        day.wait(5 * SECOND);
        day.quit_for(4 * SECOND);
        for s in [5, 60, 120, 240] {
            day.wait(s * SECOND);
            for (tool, id) in [(Tool::Claude, "claude"), (Tool::Codex, "codex")] { day.see(&format!("turn of {minutes_before} min, {s} s more after the restart"), tool, id, "working"); }
        }
        c.result(&mut day, "Bash", &t); x.result(&mut day, &u);
        day.wait(5 * SECOND);
        c.finish(&mut day); x.finish(&mut day);
        day.wait(5 * SECOND);
        for (tool, id) in [(Tool::Claude, "claude"), (Tool::Codex, "codex")] { day.see("the end", tool, id, "your_turn"); day.counted("the end", tool, "turns", 1); }
        day.rings("the end", "turn_end", 2);
        day.end();
    }
}

#[test]
fn a_restart_during_a_command_of_a_quarter_of_an_hour() {
    let mut day = Day::new("restart-silent");
    let mut c = Claude::open(&mut day, "claude", 10, START); let mut x = Codex::open(&mut day, "codex");
    c.prompt(&mut day); x.prompt(&mut day);
    day.wait(6 * SECOND);
    let t = c.tool(&mut day, "Bash"); let u = x.tool(&mut day);
    day.wait(12 * MINUTE);
    day.quit_for(4 * SECOND);
    day.wait(3 * MINUTE);
    c.result(&mut day, "Bash", &t); x.result(&mut day, &u);
    day.wait(2 * SECOND);
    day.see("the command is done", Tool::Claude, "claude", "working"); day.see("the command is done", Tool::Codex, "codex", "working");
    day.wait(5 * SECOND);
    c.finish(&mut day); x.finish(&mut day);
    day.wait(5 * SECOND);
    day.see("the end", Tool::Claude, "claude", "your_turn"); day.see("the end", Tool::Codex, "codex", "your_turn"); day.rings("the end", "turn_end", 2);
    day.end();
}

/// Longer than any tool usually takes, but a download, a training run or a big test suite does.
#[test]
fn a_command_of_forty_minutes_still_ends() {
    let mut day = Day::new("forty");
    let mut c = Claude::open(&mut day, "claude", 10, START); let mut x = Codex::open(&mut day, "codex");
    c.prompt(&mut day); x.prompt(&mut day);
    day.wait(6 * SECOND);
    let t = c.tool(&mut day, "Bash"); let u = x.tool(&mut day);
    day.wait(40 * MINUTE);
    c.result(&mut day, "Bash", &t); x.result(&mut day, &u);
    day.wait(2 * SECOND);
    day.see("the command is done", Tool::Claude, "claude", "working"); day.see("the command is done", Tool::Codex, "codex", "working");
    c.finish(&mut day); x.finish(&mut day);
    day.wait(5 * SECOND);
    day.see("the end", Tool::Claude, "claude", "your_turn"); day.see("the end", Tool::Codex, "codex", "your_turn"); day.rings("the end", "turn_end", 2);
    day.end();
}

#[test]
fn a_restart_in_every_other_state() {
    let mut day = Day::new("restart-states");
    let ids = ["asks", "done", "error", "limit", "helper"];
    let mut all: Vec<Claude> = ids.iter().enumerate().map(|(n, id)| Claude::open(&mut day, id, 10 + n as u32, START)).collect();
    day.wait(3 * SECOND);
    for c in &mut all { c.prompt(&mut day); }
    day.wait(6 * SECOND);
    all[0].tool(&mut day, "Bash"); all[0].asks(&mut day, "Bash");
    all[1].finish(&mut day);
    let failed = |c: &Claude, day: &mut Day, error: &str, status: u32| {
        c.line(day, json!({"type": "assistant", "isApiErrorMessage": true, "apiErrorStatus": status, "error": error, "message": {"id": "e", "role": "assistant", "content": [{"type": "text", "text": "x"}], "stop_reason": "stop_sequence"}}));
        c.hook(day, "StopFailure", json!({"error": error})); c.register(day, "idle");
    };
    failed(&all[2], &mut day, "server_error", 500); failed(&all[3], &mut day, "rate_limit", 429);
    all[4].tool(&mut day, "Agent"); all[4].helper(&mut day, "h");
    all[4].hook(&mut day, "PreToolUse", json!({"agent_id": "h", "tool_name": "Bash", "tool_use_id": "h-a"}));
    all[4].hook(&mut day, "PermissionRequest", json!({"agent_id": "h", "tool_name": "Bash"}));
    all[4].register(&mut day, "waiting");
    day.wait(5 * SECOND);
    let right = [("asks", "needs_you"), ("done", "your_turn"), ("error", "error"), ("limit", "limited"), ("h", "needs_you")];
    for (id, state) in right { day.see("before", Tool::Claude, id, state); }
    let rung = day.moments.len();
    for time in 0..3 {
        day.quit_for(3 * SECOND);
        for (id, state) in right { day.see(&format!("right after restart {time}"), Tool::Claude, id, state); }
        day.wait(90 * SECOND);
        for (id, state) in right { day.see(&format!("90 s after restart {time}"), Tool::Claude, id, state); }
    }
    if day.moments.len() != rung { let more = day.moments[rung..].to_vec(); day.wrong.push(format!("rang again: {more:?}")); }
    all[0].allowed(&mut day);
    day.wait(3 * SECOND);
    day.see("answered in the terminal", Tool::Claude, "asks", "working");
    day.wait(4 * MINUTE);
    day.see("the allowed command runs", Tool::Claude, "asks", "working");
    day.end();
}

#[test]
fn a_limit_that_is_over() {
    let mut day = Day::new("limit");
    let mut c = Claude::open(&mut day, "claude", 10, START);
    c.prompt(&mut day);
    let resets = day.clock.now_ms() + 2 * HOUR;
    let status = |day: &mut Day, used: u32, resets: u64| day.hook(Tool::Claude, json!({"session_id": "claude", "rate_limits": {"five_hour": {"used_percentage": used, "resets_at": resets / 1000}}}));
    status(&mut day, 99, resets);
    day.wait(8 * SECOND);
    status(&mut day, 100, resets);
    c.hook(&mut day, "StopFailure", json!({"error": "rate_limit"}));
    c.line(&mut day, json!({"type": "assistant", "isApiErrorMessage": true, "apiErrorStatus": 429, "error": "rate_limit", "quotaLimits": {"status": "rejected", "rateLimitType": "five_hour", "resetsAt": resets / 1000}, "message": {"id": "e", "role": "assistant", "content": [{"type": "text", "text": "x"}], "stop_reason": "stop_sequence"}}));
    c.register(&mut day, "idle");
    day.wait(5 * SECOND);
    day.see("the limit", Tool::Claude, "claude", "limited"); day.rings("the limit", "limit_hit", 1);
    if day.core.snapshot().agents[0].limited_until != Some(resets / 1000 * 1000) { day.wrong.push("the time of the reset is not known".into()); }
    day.wait(2 * HOUR + MINUTE);
    // Another terminal of the same account is used: its status line says that the new window has begun.
    status(&mut day, 1, resets + 5 * HOUR);
    day.wait(5 * SECOND);
    day.see("a new window has begun", Tool::Claude, "claude", "idle"); day.rings("a new window", "limit_reset", 1);
    day.end();
}

#[test]
fn a_codex_at_its_limit_whose_window_is_closed_does_not_stay_for_days() {
    let mut day = Day::new("codex-limit");
    let mut x = Codex::open(&mut day, "codex");
    x.prompt(&mut day);
    day.wait(8 * SECOND);
    x.complete(&mut day, json!({"message": "x", "codex_error_info": "usage_limit_exceeded"}));
    day.wait(3 * SECOND);
    day.see("the limit", Tool::Codex, "codex", "limited");
    day.procs.0.lock().unwrap().clear();
    day.wait(MINUTE);
    for _ in 0..72 { day.clock.advance(HOUR); day.poll(); }
    day.count_shown("three days without any agent", 0);
    let mut y = Codex::open(&mut day, "new");
    y.prompt(&mut day);
    day.wait(5 * SECOND);
    day.see("then one", Tool::Codex, "new", "working"); day.count_shown("then one", 1);
    day.end();
}

#[test]
fn yesterdays_limit_is_not_todays() {
    for restarted in [false, true] {
        let mut day = Day::new("old-limit");
        let mut c = Claude::open(&mut day, "claude", 10, START);
        c.prompt(&mut day);
        day.wait(8 * SECOND);
        c.hook(&mut day, "StopFailure", json!({"error": "rate_limit"}));
        c.line(&mut day, json!({"type": "assistant", "isApiErrorMessage": true, "apiErrorStatus": 429, "error": "rate_limit", "message": {"id": "e", "role": "assistant", "content": [{"type": "text", "text": "x"}], "stop_reason": "stop_sequence"}}));
        c.register(&mut day, "idle");
        day.wait(MINUTE);
        c.exit(&mut day);
        day.wait(HOUR);
        if restarted { day.quit_for(9 * HOUR); } else { day.clock.advance(9 * HOUR); day.poll(); }
        let mut again = Claude::open(&mut day, "claude", 20, "resume");
        again.turn = 1;
        day.wait(20 * SECOND);
        day.see("opened again", Tool::Claude, "claude", "starting");
        again.prompt(&mut day);
        // The first answer of a long session takes a while.
        for s in [2, 5, 8, 20] { day.wait(s * SECOND); day.see(&format!("restarted={restarted}, {s} s more after the prompt"), Tool::Claude, "claude", "working"); }
        day.rings(&format!("restarted={restarted}"), "limit_hit", 1); day.counted("both days", Tool::Claude, "limit_hits", 1);
        day.end();
    }
}

#[test]
fn eight_hours_of_sleep_in_the_middle_of_a_turn() {
    // The monotonic clock of macOS and Linux stands still while the computer sleeps, the one of Windows goes on.
    for windows in [false, true] {
        let mut day = Day::new("sleep");
        day.clock.advance(9 * HOUR); // 21:00
        let mut c = Claude::open(&mut day, "works", 10, START); let mut a = Claude::open(&mut day, "asks", 11, START); let mut x = Codex::open(&mut day, "codex");
        day.wait(3 * SECOND);
        c.prompt(&mut day); a.prompt(&mut day); x.prompt(&mut day);
        day.wait(6 * SECOND);
        let t = c.tool(&mut day, "Bash"); a.tool(&mut day, "Bash"); a.asks(&mut day, "Bash"); let u = x.tool(&mut day);
        day.wait(10 * SECOND);
        if windows { day.clock.advance(8 * HOUR); } else { let now = day.clock.now_ms(); day.clock.set_wall(now + 8 * HOUR); }
        day.poll();
        day.wait(5 * SECOND);
        let label = format!("awake, windows={windows}");
        day.see(&label, Tool::Claude, "asks", "needs_you");
        if !windows { day.see(&label, Tool::Claude, "works", "working"); day.see(&label, Tool::Codex, "codex", "working"); }
        day.rings(&label, "needs_you", 1); day.rings(&label, "turn_end", 0);
        c.result(&mut day, "Bash", &t); x.result(&mut day, &u);
        day.wait(2 * SECOND);
        day.see("the work goes on", Tool::Claude, "works", "working"); day.see("the work goes on", Tool::Codex, "codex", "working");
        c.finish(&mut day); x.finish(&mut day);
        day.wait(5 * SECOND);
        day.counted(&label, Tool::Claude, "turns", 1); day.counted(&label, Tool::Codex, "turns", 1);
        let worked = day.counts(Tool::Claude)["working_seconds"];
        // On Windows up to half an hour of the sleep still counts: its monotonic clock goes on.
        if !windows && worked > 60 { day.wrong.push(format!("{label}: {worked} s of work counted while the computer slept")); }
        day.end();
    }
}

#[test]
fn the_clock_jumps_by_hours() {
    for (jump, back) in [(3 * HOUR, false), (3 * HOUR, true), (30 * HOUR, true)] {
        let mut day = Day::new("jump");
        let label = format!("{} h {}", jump / HOUR, if back { "back" } else { "forward" });
        let mut c = Claude::open(&mut day, "works", 10, START); let mut a = Claude::open(&mut day, "asks", 11, START); let mut x = Codex::open(&mut day, "codex");
        day.wait(3 * SECOND);
        c.prompt(&mut day); a.prompt(&mut day); x.prompt(&mut day);
        day.wait(6 * SECOND);
        let t = c.tool(&mut day, "Bash"); let asked = a.tool(&mut day, "Bash"); a.asks(&mut day, "Bash"); let u = x.tool(&mut day);
        day.wait(4 * SECOND);
        let now = day.clock.now_ms();
        day.clock.set_wall(if back { now - jump } else { now + jump });
        day.poll();
        day.wait(5 * SECOND);
        for (id, state) in [("works", "working"), ("asks", "needs_you")] { day.see(&label, Tool::Claude, id, state); }
        day.see(&label, Tool::Codex, "codex", "working");
        a.allowed(&mut day);
        day.wait(3 * SECOND);
        day.see(&format!("{label}, answered in the terminal"), Tool::Claude, "asks", "working");
        a.result(&mut day, "Bash", &asked); c.result(&mut day, "Bash", &t); x.result(&mut day, &u);
        day.wait(8 * SECOND);
        for k in [&mut c, &mut a] { k.finish(&mut day); } x.finish(&mut day);
        day.wait(5 * SECOND);
        for (tool, id) in [(Tool::Claude, "works"), (Tool::Claude, "asks"), (Tool::Codex, "codex")] { day.see(&format!("{label}, the end"), tool, id, "your_turn"); }
        // The next turn after the jump, and one more session.
        c.prompt(&mut day); x.prompt(&mut day);
        let mut n = Claude::open(&mut day, "new", 12, START); n.prompt(&mut day);
        day.wait(10 * SECOND);
        for (tool, id) in [(Tool::Claude, "works"), (Tool::Codex, "codex"), (Tool::Claude, "new")] { day.see(&format!("{label}, the next turn"), tool, id, "working"); }
        c.finish(&mut day); x.finish(&mut day); n.finish(&mut day);
        day.wait(5 * SECOND);
        day.counted(&label, Tool::Claude, "turns", 4); day.counted(&label, Tool::Codex, "turns", 2); day.rings(&label, "needs_you", 1); day.rings(&label, "turn_end", 6);
        day.end();
    }
}

#[test]
fn the_usage_after_the_clock_was_set_back() {
    let mut day = Day::new("usage-back");
    let mut x = Codex::open(&mut day, "codex");
    x.prompt(&mut day);
    let usage = |x: &Codex, day: &mut Day, used: u32| {
        let resets = (day.clock.now_ms() + 3 * HOUR) / 1000;
        x.line(day, "event_msg", json!({"type": "token_count", "info": {"total_token_usage": {"total_tokens": 1000 + used}}, "rate_limits": {"limit_id": "codex", "primary": {"used_percent": used, "window_minutes": 300, "resets_at": resets}, "secondary": null, "rate_limit_reached_type": null}}));
        day.hook(Tool::Claude, json!({"session_id": "claude", "rate_limits": {"five_hour": {"used_percentage": used, "resets_at": resets}}}));
        day.wait(3 * SECOND);
    };
    usage(&x, &mut day, 40);
    let now = day.clock.now_ms();
    day.clock.set_wall(now - 3 * HOUR);
    day.wait(5 * SECOND);
    usage(&x, &mut day, 60);
    day.wait(10 * MINUTE);
    usage(&x, &mut day, 70);
    for l in day.core.snapshot().limits { if l.used_pct != 70.0 { day.wrong.push(format!("{:?} shows {} %, right is 70 %", l.provider, l.used_pct)); } }
    day.end();
}

#[test]
fn midnight_and_a_change_of_time_zone() {
    /// The offset from UTC in seconds, which a journey or summer time changes.
    struct Journey(Mutex<i32>);
    impl Calendar for Journey { fn day(&self, ms: u64) -> String { FixedCalendar(*self.0.lock().unwrap()).day(ms) } }
    let zone = Arc::new(Journey(Mutex::new(0)));
    let mut day = Day::with("midnight", zone.clone());
    day.clock.advance(12 * HOUR - 2 * MINUTE); // 23:58
    let mut c = Claude::open(&mut day, "claude", 10, START);
    c.prompt(&mut day);
    let t = c.tool(&mut day, "Bash");
    day.wait(4 * MINUTE);
    c.result(&mut day, "Bash", &t);
    day.wait(6 * SECOND);
    c.finish(&mut day);
    day.wait(5 * SECOND);
    let days: Vec<_> = day.core.ledger().days.iter().map(|(d, t)| { let k = &t[&Tool::Claude]; (d.clone(), k.sessions, k.turns, k.working_seconds) }).collect();
    let sum: u32 = days.iter().map(|d| d.3).sum();
    if days.len() != 2 || days[0].1 != 1 || days[1].2 != 1 || !(118..=122).contains(&days[0].3) || !(240..=252).contains(&sum) { day.wrong.push(format!("midnight: {days:?}")); }
    // Eight hours to the west: it is yesterday again. Then summer time ends.
    for offset in [-8 * 3600, -7 * 3600] {
        *zone.0.lock().unwrap() = offset;
        c.prompt(&mut day);
        day.wait(MINUTE);
        c.finish(&mut day);
        day.wait(5 * SECOND);
        day.see("after the journey", Tool::Claude, "claude", "your_turn");
    }
    day.counted("the journey", Tool::Claude, "turns", 3); day.counted("the journey", Tool::Claude, "sessions", 1);
    day.end();
}

#[test]
fn killed_while_it_works_and_while_it_waits() {
    let mut day = Day::new("killed");
    let mut c = Claude::open(&mut day, "works", 10, START); let mut a = Claude::open(&mut day, "asks", 11, START); let mut x = Codex::open(&mut day, "codex");
    day.wait(3 * SECOND);
    c.prompt(&mut day); a.prompt(&mut day); x.prompt(&mut day);
    c.tool(&mut day, "Bash"); a.tool(&mut day, "Bash"); a.asks(&mut day, "Bash"); x.tool(&mut day); x.hook(&mut day, "PermissionRequest", json!({"tool_name": "Bash"}));
    day.wait(20 * SECOND);
    day.see("before", Tool::Codex, "codex", "needs_you");
    day.procs.0.lock().unwrap().clear();
    day.wait(20 * SECOND);
    day.count_shown("the windows were closed", 0);
    if day.core.pending_alerts().alerts.len() != 0 { day.wrong.push("an alert of nobody stays".into()); }
    // The same sessions are opened again.
    let mut again = Claude::open(&mut day, "asks", 21, "resume"); again.turn = 1;
    day.wait(5 * SECOND);
    again.prompt(&mut day);
    day.wait(8 * SECOND);
    day.see("opened again", Tool::Claude, "asks", "working"); day.count_shown("opened again", 1); day.rings("no second alert", "needs_you", 2);
    day.end();
}

#[test]
fn questions_answers_and_refusals() {
    let mut day = Day::new("questions");
    let mut c = Claude::open(&mut day, "claude", 10, START);
    day.wait(3 * SECOND);
    c.prompt(&mut day);
    day.wait(6 * SECOND);
    // Allowed in the terminal, then the command runs for four minutes.
    let t = c.tool(&mut day, "Bash"); c.asks(&mut day, "Bash");
    day.see("a request", Tool::Claude, "claude", "needs_you");
    day.wait(6 * SECOND);
    c.hook(&mut day, "Notification", json!({"notification_type": "permission_prompt"}));
    day.wait(30 * SECOND);
    day.rings("the notification is a copy", "needs_you", 1);
    c.allowed(&mut day);
    day.wait(2 * SECOND);
    day.see("allowed", Tool::Claude, "claude", "working");
    day.wait(4 * MINUTE);
    day.see("the allowed command runs", Tool::Claude, "claude", "working");
    c.result(&mut day, "Bash", &t);
    // Two questions behind each other, without a pause.
    for n in 1..=2 {
        let q = c.tool(&mut day, "AskUserQuestion");
        c.register(&mut day, "waiting");
        day.see(&format!("question {n}"), Tool::Claude, "claude", "needs_you");
        day.wait(12 * SECOND);
        day.see(&format!("question {n} waits"), Tool::Claude, "claude", "needs_you");
        c.result(&mut day, "AskUserQuestion", &q); c.register(&mut day, "busy");
        day.see(&format!("answer {n}"), Tool::Claude, "claude", "working");
    }
    day.rings("two questions", "needs_you", 3);
    // Two commands at once, both ask, one after the other.
    let (a, b) = (c.tool(&mut day, "Bash"), c.tool(&mut day, "Edit"));
    c.asks(&mut day, "Bash"); day.wait(9 * SECOND); c.allowed(&mut day); c.result(&mut day, "Bash", &a);
    day.wait(2 * SECOND);
    c.asks(&mut day, "Edit");
    day.see("the second request", Tool::Claude, "claude", "needs_you");
    day.wait(9 * SECOND);
    c.allowed(&mut day); c.result(&mut day, "Edit", &b);
    day.wait(2 * SECOND);
    day.see("both allowed", Tool::Claude, "claude", "working"); day.rings("both allowed", "needs_you", 5);
    // A plan: refused once ("keep planning"), then accepted.
    let p = c.tool(&mut day, "ExitPlanMode"); c.asks(&mut day, "ExitPlanMode");
    day.see("a plan", Tool::Claude, "claude", "needs_you");
    day.wait(40 * SECOND);
    c.allowed(&mut day); c.log_result(&mut day, &p);
    day.wait(3 * SECOND);
    day.see("the plan is refused", Tool::Claude, "claude", "working");
    let p = c.tool(&mut day, "ExitPlanMode"); c.asks(&mut day, "ExitPlanMode");
    day.see("a second plan", Tool::Claude, "claude", "needs_you");
    day.wait(40 * SECOND);
    c.allowed(&mut day); c.result(&mut day, "ExitPlanMode", &p);
    day.wait(2 * SECOND);
    day.see("the plan is accepted", Tool::Claude, "claude", "working"); day.rings("the plans", "needs_you", 7);
    // Escape while it asks: the turn is over, without any hook.
    c.tool(&mut day, "Bash"); c.asks(&mut day, "Bash");
    day.wait(10 * SECOND);
    c.register(&mut day, "idle");
    day.wait(5 * SECOND);
    day.see("escape", Tool::Claude, "claude", "your_turn");
    c.prompt(&mut day);
    day.wait(9 * SECOND);
    day.see("the next prompt", Tool::Claude, "claude", "working");
    c.register(&mut day, "idle");
    day.wait(5 * SECOND);
    day.see("escape while it works", Tool::Claude, "claude", "your_turn");
    day.counted("the day", Tool::Claude, "interrupted_turns", 2); day.counted("the day", Tool::Claude, "turns", 0);
    day.end();
}

#[test]
fn a_network_error_and_a_retry() {
    let mut day = Day::new("network");
    let mut c = Claude::open(&mut day, "claude", 10, START); let mut x = Codex::open(&mut day, "codex");
    c.prompt(&mut day); x.prompt(&mut day);
    for n in 1..=4 {
        c.line(&mut day, json!({"type": "system", "subtype": "api_error", "level": "error", "retryAttempt": n, "maxRetries": 10, "retryInMs": 9000, "error": {"status": 529, "type": "overloaded_error"}}));
        x.line(&mut day, "event_msg", json!({"type": "stream_error", "message": "x"}));
        day.wait(9 * SECOND);
        day.see(&format!("try {n}"), Tool::Claude, "claude", "working"); day.see(&format!("try {n}"), Tool::Codex, "codex", "working");
    }
    c.line(&mut day, json!({"type": "assistant", "isApiErrorMessage": true, "apiErrorStatus": 500, "error": "server_error", "message": {"id": "e", "role": "assistant", "content": [{"type": "text", "text": "x"}], "stop_reason": "stop_sequence"}}));
    c.hook(&mut day, "StopFailure", json!({"error": "server_error"})); c.register(&mut day, "idle");
    x.complete(&mut day, json!({"message": "x", "codex_error_info": {"response_stream_disconnected": {"http_status_code": null}}}));
    day.wait(2 * SECOND);
    day.see("given up", Tool::Claude, "claude", "error"); day.see("given up", Tool::Codex, "codex", "error"); day.rings("given up", "error", 2);
    c.prompt(&mut day); x.prompt(&mut day);
    day.wait(8 * SECOND);
    day.see("again", Tool::Claude, "claude", "working"); day.see("again", Tool::Codex, "codex", "working"); day.rings("again", "error", 2); day.rings("again", "recovered", 2);
    c.finish(&mut day); x.finish(&mut day);
    day.wait(5 * SECOND);
    day.counted("the day", Tool::Claude, "errors", 1); day.counted("the day", Tool::Codex, "errors", 1); day.counted("the day", Tool::Claude, "turns", 1); day.counted("the day", Tool::Codex, "turns", 1);
    day.end();
}

#[test]
fn clear_and_compaction_in_the_middle_of_a_turn() {
    let mut day = Day::new("clear");
    let mut c = Claude::open(&mut day, "one", 10, START); let mut x = Codex::open(&mut day, "codex");
    c.prompt(&mut day); x.prompt(&mut day);
    day.wait(10 * SECOND);
    c.hook(&mut day, "PreCompact", json!({"trigger": "auto"})); x.hook(&mut day, "PreCompact", json!({"trigger": "auto"}));
    day.wait(2 * MINUTE);
    day.see("compaction", Tool::Claude, "one", "working"); day.see("compaction", Tool::Codex, "codex", "working");
    c.hook(&mut day, "SessionStart", json!({"source": "compact"})); c.hook(&mut day, "PostCompact", json!({"trigger": "auto"}));
    x.hook(&mut day, "SessionStart", json!({"source": "compact"})); x.hook(&mut day, "PostCompact", json!({"trigger": "auto"}));
    day.wait(5 * SECOND);
    day.see("compacted", Tool::Claude, "one", "working"); day.see("compacted", Tool::Codex, "codex", "working");
    day.counted("compacted", Tool::Claude, "sessions", 1); day.counted("compacted", Tool::Codex, "sessions", 1);
    // /clear: the same process, a new session.
    c.hook(&mut day, "SessionEnd", json!({"reason": "clear"}));
    let mut two = Claude { id: "two".into(), pid: 10, started: c.started, turn: 0, calls: 0 };
    two.register(&mut day, "idle"); two.hook(&mut day, "SessionStart", json!({"source": "clear"}));
    day.wait(20 * SECOND);
    day.see("cleared", Tool::Claude, "one", "none"); day.count_shown("cleared", 2);
    two.prompt(&mut day);
    day.wait(8 * SECOND);
    day.see("goes on", Tool::Claude, "two", "working"); day.see("goes on", Tool::Claude, "one", "none");
    day.end();
}

#[test]
fn ten_sessions_with_helpers_of_helpers() {
    let mut day = Day::new("ten");
    let mut all: Vec<Claude> = (0..10).map(|n| { let c = Claude::open(&mut day, &format!("s{n}"), 100 + n, START); day.wait(300); c }).collect();
    for c in &mut all { c.prompt(&mut day); day.wait(200); }
    day.wait(5 * SECOND);
    day.count_shown("ten", 10);
    // A helper starts a helper of its own, and stays in the background when the turn of its parent is over.
    let c = &mut all[0];
    c.tool(&mut day, "Agent"); c.helper(&mut day, "h1");
    c.hook(&mut day, "PreToolUse", json!({"agent_id": "h1", "tool_name": "Agent", "tool_use_id": "h1-a"}));
    c.helper(&mut day, "h2");
    c.hook(&mut day, "PreToolUse", json!({"agent_id": "h2", "tool_name": "Bash", "tool_use_id": "h2-a"}));
    c.finish(&mut day);
    day.wait(5 * SECOND);
    day.see("the turn is over", Tool::Claude, "s0", "your_turn"); day.see("the helpers go on", Tool::Claude, "h2", "working");
    all[0].hook(&mut day, "PermissionRequest", json!({"agent_id": "h2", "tool_name": "Bash"}));
    day.see("a helper in the background asks", Tool::Claude, "h2", "needs_you");
    day.wait(40 * MINUTE);
    day.see("nobody was at the desk", Tool::Claude, "h2", "needs_you");
    all[0].hook(&mut day, "PostToolUse", json!({"agent_id": "h2", "tool_name": "Bash", "tool_use_id": "h2-a"}));
    day.see("allowed", Tool::Claude, "h2", "working");
    for h in ["h2", "h1"] { all[0].hook(&mut day, "SubagentStop", json!({"agent_id": h})); }
    day.wait(5 * SECOND);
    day.count_shown("the helpers are done", 10);
    // Two terminals with one session: the second one is closed, the first one stays.
    let other = Claude { id: "s1".into(), pid: 300, started: day.clock.now_ms(), turn: 1, calls: 50 };
    day.procs.0.lock().unwrap().push(ProcInfo { pid: 300, start_ms: other.started, name: "2.1.296".into(), path: Some("/Users/someone/.local/share/claude/versions/2.1.296".into()) });
    other.register(&mut day, "idle"); other.hook(&mut day, "SessionStart", json!({"source": "resume"}));
    day.wait(6 * SECOND);
    other.exit(&mut day);
    day.wait(6 * SECOND);
    day.count_shown("one of two terminals was closed", 10);
    for c in &mut all { c.finish(&mut day); c.exit(&mut day); }
    day.wait(10 * SECOND);
    day.count_shown("all closed", 0);
    day.counted("the day", Tool::Claude, "sessions", 10); day.counted("the day", Tool::Claude, "turns", 10);
    day.end();
}

#[test]
fn a_transcript_of_200_mb() {
    let mut day = Day::new("huge");
    let mut c = Claude::open(&mut day, "claude", 10, START); let mut x = Codex::open(&mut day, "codex");
    let big = "y".repeat(400_000);
    let line = c.record(&day, json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "old", "content": big}]}})).to_string() + "\n";
    let item = json!({"timestamp": day.iso(), "type": "response_item", "payload": {"type": "function_call_output", "call_id": "old", "output": big}}).to_string() + "\n";
    for (file, line) in [(c.file(), line), (x.file.clone(), item)] {
        let mut f = std::io::BufWriter::new(fs::OpenOptions::new().create(true).append(true).open(day.dir.join(&file)).unwrap());
        for _ in 0..500 { f.write_all(line.as_bytes()).unwrap(); }
        f.into_inner().unwrap().set_modified(UNIX_EPOCH + Duration::from_millis(day.clock.now_ms())).unwrap();
    }
    day.quit_for(SECOND);
    let began = std::time::Instant::now();
    c.prompt(&mut day); x.prompt(&mut day);
    day.wait(7 * SECOND);
    day.see("a turn in a huge file", Tool::Claude, "claude", "working"); day.see("a turn in a huge file", Tool::Codex, "codex", "working");
    c.finish(&mut day); x.finish(&mut day);
    day.wait(3 * SECOND);
    day.see("the end", Tool::Claude, "claude", "your_turn"); day.see("the end", Tool::Codex, "codex", "your_turn"); day.rings("the end", "turn_end", 2);
    if began.elapsed() > Duration::from_secs(5) { day.wrong.push(format!("ten seconds of the day took {:?}", began.elapsed())); }
    day.end();
}

#[test]
fn codex_asks_is_interrupted_and_is_opened_again_the_next_day() {
    let mut day = Day::new("codex-asks");
    let mut x = Codex::open(&mut day, "codex");
    day.wait(3 * SECOND);
    x.prompt(&mut day);
    day.wait(6 * SECOND);
    let t = x.tool(&mut day); x.hook(&mut day, "PermissionRequest", json!({"tool_name": "Bash"}));
    day.see("a request", Tool::Codex, "codex", "needs_you");
    day.wait(5 * MINUTE);
    day.see("nobody at the desk", Tool::Codex, "codex", "needs_you");
    x.result(&mut day, &t);
    day.see("allowed", Tool::Codex, "codex", "working");
    // Two questions behind each other.
    for n in 1..=2 {
        let id = x.call();
        x.line(&mut day, "response_item", json!({"type": "function_call", "name": "request_user_input", "arguments": "{}", "call_id": id}));
        x.hook(&mut day, "PreToolUse", json!({"tool_name": "request_user_input", "tool_use_id": id}));
        day.see(&format!("question {n}"), Tool::Codex, "codex", "needs_you");
        day.wait(20 * SECOND);
        x.hook(&mut day, "PostToolUse", json!({"tool_name": "request_user_input", "tool_use_id": id}));
        x.line(&mut day, "response_item", json!({"type": "function_call_output", "call_id": id, "output": "x"}));
        day.see(&format!("answer {n}"), Tool::Codex, "codex", "working");
    }
    day.rings("one request, two questions", "needs_you", 3);
    // Escape while it asks.
    x.tool(&mut day); x.hook(&mut day, "PermissionRequest", json!({"tool_name": "Bash"}));
    day.wait(9 * SECOND);
    x.hook(&mut day, "Interrupt", json!({}));
    x.line(&mut day, "event_msg", json!({"type": "turn_aborted", "turn_id": x.turn_id(), "reason": "interrupted", "started_at": x.turn_started / 1000}));
    day.wait(3 * SECOND);
    day.see("escape", Tool::Codex, "codex", "your_turn"); day.counted("escape", Tool::Codex, "interrupted_turns", 1);
    x.prompt(&mut day); day.wait(8 * SECOND); x.finish(&mut day); day.wait(2 * SECOND);
    x.hook(&mut day, "SessionEnd", json!({"reason": "other"}));
    day.wait(20 * SECOND);
    day.count_shown("closed", 0);
    day.clock.advance(20 * HOUR); day.poll();
    x.hook(&mut day, "SessionStart", json!({"source": "resume"}));
    day.wait(5 * SECOND);
    x.prompt(&mut day);
    day.wait(5 * SECOND);
    day.see("the next day", Tool::Codex, "codex", "working");
    x.finish(&mut day);
    day.wait(5 * SECOND);
    day.see("the next day, the end", Tool::Codex, "codex", "your_turn"); day.counted("both days", Tool::Codex, "turns", 2); day.rings("both days", "turn_end", 2);
    day.end();
}

#[test]
fn a_codex_limit_that_is_over() {
    let mut day = Day::new("codex-limit-over");
    let mut x = Codex::open(&mut day, "codex"); let mut y = Codex::open(&mut day, "other");
    x.prompt(&mut day);
    day.wait(8 * SECOND);
    let resets = (day.clock.now_ms() + 2 * HOUR) / 1000;
    let usage = |x: &Codex, day: &mut Day, used: u32, resets: u64| x.line(day, "event_msg", json!({"type": "token_count", "info": null, "rate_limits": {"limit_id": "codex",
        "primary": {"used_percent": used, "window_minutes": 300, "resets_at": resets}, "secondary": {"used_percent": 30, "window_minutes": 10080, "resets_at": resets + 400_000}, "rate_limit_reached_type": null}}));
    // Codex writes the state of the windows, then the end of the turn (UsageLimitReached in core/src/session/turn.rs).
    usage(&x, &mut day, 100, resets);
    x.complete(&mut day, json!({"message": "x", "codex_error_info": "usage_limit_exceeded"}));
    day.wait(3 * SECOND);
    day.see("the limit", Tool::Codex, "codex", "limited"); day.rings("the limit", "limit_hit", 1);
    let id = day.ctx.instance(Tool::Codex, "codex");
    if day.core.snapshot().agents.iter().find(|a| a.id == id).unwrap().limited_until != Some(resets * 1000) { day.wrong.push("the time of the reset is not known".into()); }
    day.wait(2 * HOUR + MINUTE);
    y.prompt(&mut day);
    usage(&y, &mut day, 1, resets + 5 * 3600);
    day.wait(5 * SECOND);
    day.see("a new window has begun", Tool::Codex, "codex", "idle"); day.rings("a new window", "limit_reset", 1);
    day.end();
}

#[test]
fn a_failure_that_is_read_after_the_end_still_shows_and_rings_once() {
    // `codex exec` runs into the limit, or is not signed in, and is gone: its SessionEnd hook can be faster than the look
    // at the rollout. No hook tells of the failure.
    for (info, state, ring, count) in [("usage_limit_exceeded", "limited", "limit_hit", "limit_hits"), ("unauthorized", "error", "error", "errors")] {
        let mut day = Day::new("exec");
        let mut x = Codex::open(&mut day, "codex");
        x.prompt(&mut day);
        day.wait(8 * SECOND);
        x.complete(&mut day, json!({"message": "x", "codex_error_info": info}));
        x.hook(&mut day, "SessionEnd", json!({"reason": "other"}));
        day.procs.0.lock().unwrap().clear();
        day.wait(5 * SECOND);
        day.see(info, Tool::Codex, "codex", state);
        day.wait(5 * MINUTE);
        day.rings(info, ring, 1); day.counted(info, Tool::Codex, count, 1); day.counted(info, Tool::Codex, "sessions", 1);
        // Nobody can go on in it, so it does not wait for the end of the limit.
        day.wait(30 * MINUTE);
        day.count_shown(&format!("{info}, half an hour later"), 0); day.rings(info, ring, 1);
        day.end();
    }
    // The same for a helper.
    let mut day = Day::new("helper-fails");
    let mut x = Codex::open(&mut day, "codex");
    x.prompt(&mut day);
    day.wait(2 * SECOND);
    let mut h = x.child("helper");
    let meta = h.meta(&day); let file = h.file.clone();
    day.append(&file, &[meta]);
    h.started(&mut day); h.hook(&mut day, "SubagentStart", json!({}));
    day.wait(8 * SECOND);
    h.hook(&mut day, "SubagentStop", json!({}));
    h.complete(&mut day, json!({"message": "x", "codex_error_info": "unauthorized"}));
    day.wait(5 * SECOND);
    day.see("a helper failed", Tool::Codex, "helper", "error"); day.see("a helper failed", Tool::Codex, "codex", "working"); day.rings("a helper failed", "error", 1);
    day.end();
    // Claude Code without hooks: its registry file is read before its transcript.
    let mut day = Day::new("no-hooks");
    let mut c = Claude { id: "claude".into(), pid: 10, started: day.clock.now_ms(), turn: 1, calls: 0 };
    day.procs.0.lock().unwrap().push(ProcInfo { pid: 10, start_ms: c.started, name: "2.1.296".into(), path: Some("/Users/someone/.local/share/claude/versions/2.1.296".into()) });
    c.register(&mut day, "idle");
    c.line(&mut day, json!({"type": "user", "promptId": c.prompt_id(), "origin": {"kind": "human"}, "message": {"role": "user", "content": "x"}}));
    c.register(&mut day, "busy");
    day.wait(8 * SECOND);
    c.tool(&mut day, "Read");
    day.wait(8 * SECOND);
    let limit = refused(&day, None);
    c.line(&mut day, limit);
    fs::remove_file(day.dir.join("claude/sessions/10.json")).unwrap(); c.gone(&mut day);
    day.wait(5 * SECOND);
    day.see("no hooks", Tool::Claude, "claude", "limited"); day.rings("no hooks", "limit_hit", 1);
    day.wait(31 * MINUTE);
    day.count_shown("no hooks, half an hour later", 0); day.rings("no hooks", "limit_hit", 1);
    day.end();
    // With hooks the failure was shown before the end: its copy in the transcript is no second one.
    let mut day = Day::new("shown-before");
    let mut c = Claude::open(&mut day, "claude", 10, START);
    c.prompt(&mut day);
    day.wait(8 * SECOND);
    let limit = refused(&day, Some(2 * HOUR));
    c.hook(&mut day, "StopFailure", json!({"error": "rate_limit"})); c.line(&mut day, limit); c.exit(&mut day);
    day.wait(8 * SECOND);
    day.count_shown("shown before the end", 0); day.rings("shown before the end", "limit_hit", 1);
    day.end();
}

/// The line of a Claude Code whose request was refused at a limit, with the end of the weekly one when it is known.
fn refused(day: &Day, left: Option<u64>) -> Value {
    let mut line = json!({"type": "assistant", "isApiErrorMessage": true, "apiErrorStatus": 429, "error": "rate_limit", "message": {"id": "e", "role": "assistant", "content": [{"type": "text", "text": "x"}], "stop_reason": "stop_sequence"}});
    if let Some(left) = left { line["quotaLimits"] = json!({"status": "rejected", "rateLimitType": "seven_day", "resetsAt": (day.clock.now_ms() + left) / 1000}); }
    line
}

#[test]
fn a_limit_that_still_holds_shows_when_the_session_goes_on_and_does_not_ring_again() {
    // The weekly limit ends in three days. Busyholm starts again and the session is opened the next evening. When a turn
    // went well after the limit (paid by use, say), it holds no more.
    for (goes_well, right) in [(false, "limited"), (true, "starting")] {
        let mut day = Day::new("weekly");
        let mut c = Claude::open(&mut day, "claude", 10, START); let mut x = Codex::open(&mut day, "codex");
        c.prompt(&mut day); x.prompt(&mut day);
        day.wait(8 * SECOND);
        let limit = refused(&day, Some(72 * HOUR)); let resets = (day.clock.now_ms() + 72 * HOUR) / 1000;
        c.hook(&mut day, "StopFailure", json!({"error": "rate_limit"})); c.line(&mut day, limit); c.register(&mut day, "idle");
        x.line(&mut day, "event_msg", json!({"type": "token_count", "info": null, "rate_limits": {"limit_id": "codex", "primary": {"used_percent": 20, "window_minutes": 300, "resets_at": resets - 250_000},
            "secondary": {"used_percent": 100, "window_minutes": 10080, "resets_at": resets}, "rate_limit_reached_type": null}}));
        x.complete(&mut day, json!({"message": "x", "codex_error_info": "usage_limit_exceeded"}));
        day.wait(MINUTE);
        day.rings("the limits", "limit_hit", 2);
        if goes_well {
            c.prompt(&mut day); x.prompt(&mut day); day.wait(8 * SECOND);
            // More than one look at a file takes in.
            for _ in 0..50 { let t = x.tool(&mut day); x.result(&mut day, &t); }
            c.finish(&mut day); x.finish(&mut day); day.wait(8 * SECOND);
        }
        c.exit(&mut day); x.hook(&mut day, "SessionEnd", json!({"reason": "other"}));
        day.wait(HOUR);
        day.quit_for(30 * HOUR);
        let mut again = Claude::open(&mut day, "claude", 20, "resume"); again.turn = 2;
        again.line(&mut day, json!({"type": "mode", "mode": "normal"}));
        x.hook(&mut day, "SessionStart", json!({"source": "resume"}));
        x.line(&mut day, "world_state", json!({}));
        day.wait(12 * SECOND);
        for (tool, id) in [(Tool::Claude, "claude"), (Tool::Codex, "codex")] {
            day.see(&format!("opened again, goes_well={goes_well}"), tool, id, right);
            let id = day.ctx.instance(tool, id);
            let until = day.core.snapshot().agents.iter().find(|a| a.id == id).and_then(|a| a.limited_until);
            if until != (!goes_well).then_some(resets * 1000) { day.wrong.push(format!("goes_well={goes_well}, {tool:?}: the end of the limit is {until:?}")); }
        }
        day.rings("opened again", "limit_hit", 2);
        for tool in [Tool::Claude, Tool::Codex] { day.counted("opened again", tool, "limit_hits", 1); }
        // And it does not hold up a session that works again.
        again.prompt(&mut day); x.prompt(&mut day); day.wait(8 * SECOND);
        again.tool(&mut day, "Read"); x.tool(&mut day); day.wait(SECOND);
        for (tool, id) in [(Tool::Claude, "claude"), (Tool::Codex, "codex")] { day.see("the model answers", tool, id, "working"); }
        day.end();
    }
}

#[test]
fn copied_turns_are_known_without_the_start_in_their_end_and_after_the_clock_was_set() {
    // Codex 0.144 and older gives the start of a turn only where it begins.
    // The clock was three hours fast during the turns of the parent, and is right again when the helper begins.
    for (label, old, fast) in [("an older Codex", true, false), ("a clock that was fast", false, true)] {
        let mut day = Day::new("copies");
        let now = day.clock.now_ms();
        if fast { day.clock.set_wall(now + 3 * HOUR); day.poll(); }
        let mut x = Codex::open(&mut day, "codex");
        for _ in 0..3 { x.prompt(&mut day); day.wait(8 * SECOND); x.finish(&mut day); day.wait(8 * SECOND); }
        if fast { let now = day.clock.now_ms(); day.clock.set_wall(now - 3 * HOUR); day.poll(); }
        x.prompt(&mut day);
        day.wait(5 * SECOND);
        let mut h = x.child("helper");
        let mut copy = vec![h.meta(&day)];
        for line in fs::read_to_string(day.dir.join(&x.file)).unwrap().lines() {
            let mut v: Value = serde_json::from_str(line).unwrap();
            v["timestamp"] = json!(day.iso());
            if old && v["payload"]["type"] == "task_complete" { v["payload"].as_object_mut().unwrap().remove("started_at"); }
            if v["type"] != "response_item" { copy.push(v); }
        }
        let file = h.file.clone();
        day.append(&file, &copy);
        day.poll();
        h.started(&mut day); h.hook(&mut day, "SubagentStart", json!({}));
        day.wait(8 * SECOND);
        day.see(label, Tool::Codex, "helper", "working");
        day.rings(label, "turn_end", 3); day.counted(label, Tool::Codex, "subagent_turns", 0); day.counted(label, Tool::Codex, "turns", 3);
        day.end();
    }
}

#[test]
fn a_codex_turn_ends_although_the_clock_was_set_back_and_forth() {
    // Without hooks: the clock goes back ten minutes, a turn begins, the clock is right again, the turn ends.
    let mut day = Day::new("back-and-forth");
    let mut x = Codex { id: "codex".into(), main: "codex".into(), file: "codex/sessions/2026/10/12/rollout-codex.jsonl".into(), turn: 0, calls: 0, turn_started: 0 };
    let now = day.iso();
    x.line(&mut day, "session_meta", json!({"id": "codex", "session_id": "codex", "timestamp": now, "source": "cli", "cli_version": "0.162.1"}));
    day.wait(5 * SECOND);
    let now = day.clock.now_ms(); day.clock.set_wall(now - 10 * MINUTE); day.poll();
    x.started(&mut day);
    day.wait(5 * SECOND);
    let now = day.clock.now_ms(); day.clock.set_wall(now + 10 * MINUTE); day.poll();
    day.wait(5 * SECOND);
    day.see("the turn", Tool::Codex, "codex", "working");
    x.complete(&mut day, Value::Null);
    day.wait(5 * SECOND);
    day.see("the end", Tool::Codex, "codex", "your_turn"); day.rings("the end", "turn_end", 1); day.counted("the end", Tool::Codex, "turns", 1);
    day.end();
}

#[test]
fn the_turn_that_speaks_after_a_long_silence_is_the_current_one() {
    let mut day = Day::new("silence");
    let mut x = Codex::open(&mut day, "codex");
    x.prompt(&mut day);
    day.wait(5 * SECOND);
    day.wait(40 * MINUTE);
    day.count_shown("nothing for 40 minutes", 0);
    // The start of the next turn was not read.
    x.turn += 1; x.turn_started = day.clock.now_ms();
    x.complete(&mut day, Value::Null);
    day.wait(3 * SECOND);
    day.see("the end of the next turn", Tool::Codex, "codex", "your_turn"); day.rings("the end of the next turn", "turn_end", 1); day.counted("the end of the next turn", Tool::Codex, "turns", 1);
    day.end();
}

#[test]
fn a_codex_that_went_on_after_its_limit_is_not_taken_for_a_limited_one() {
    for (label, state) in [("its next turn failed", "error"), ("its next turn was interrupted", "your_turn"), ("its next turn was interrupted before an answer", "none")] {
        let mut day = Day::new("went-on");
        let mut x = Codex::open(&mut day, "codex");
        x.prompt(&mut day);
        day.wait(8 * SECOND);
        x.complete(&mut day, json!({"message": "x", "codex_error_info": "usage_limit_exceeded"}));
        day.wait(2 * MINUTE);
        day.see("the limit", Tool::Codex, "codex", "limited");
        x.prompt(&mut day);
        day.wait(8 * SECOND);
        if state != "none" { let t = x.tool(&mut day); day.wait(8 * SECOND); x.result(&mut day, &t); day.wait(8 * SECOND); }
        if state == "error" { x.complete(&mut day, json!({"message": "x", "codex_error_info": "unauthorized"})); }
        else { x.line(&mut day, "event_msg", json!({"type": "turn_aborted", "turn_id": x.turn_id(), "reason": "interrupted", "started_at": x.turn_started / 1000})); }
        day.wait(2 * MINUTE);
        // The window is closed. What it ended with stays to be read, only a limit nobody waits at any more goes.
        day.procs.0.lock().unwrap().clear();
        day.wait(4 * MINUTE);
        day.see(label, Tool::Codex, "codex", state);
        day.end();
    }
}

#[test]
fn a_codex_that_ended_comes_back_after_the_clock_was_set_back() {
    let mut day = Day::new("back-again");
    let mut x = Codex::open(&mut day, "codex");
    x.prompt(&mut day); day.wait(8 * SECOND); x.finish(&mut day);
    x.hook(&mut day, "SessionEnd", json!({"reason": "other"}));
    day.wait(5 * MINUTE);
    day.count_shown("closed", 0);
    let now = day.clock.now_ms(); day.clock.set_wall(now - 3 * HOUR);
    day.wait(5 * MINUTE);
    // Without a hook only the rollout tells that it goes on.
    x.started(&mut day);
    day.wait(5 * SECOND);
    day.see("opened again", Tool::Codex, "codex", "working");
    x.complete(&mut day, Value::Null);
    day.wait(5 * SECOND);
    day.see("the end", Tool::Codex, "codex", "your_turn"); day.counted("both turns", Tool::Codex, "turns", 2);
    day.end();
}

#[test]
fn an_old_limit_does_not_come_back_when_the_session_already_worked_again() {
    // Without hooks. The new prompt and its answer are both written before Busyholm looks for transcripts again.
    let mut day = Day::new("worked-again");
    let mut c = Claude::open(&mut day, "claude", 10, START);
    c.prompt(&mut day); day.wait(8 * SECOND);
    let limit = refused(&day, Some(72 * HOUR));
    c.line(&mut day, limit); c.register(&mut day, "idle");
    day.wait(MINUTE); c.exit(&mut day); day.wait(HOUR);
    day.quit_for(2 * HOUR);
    let started = day.clock.now_ms();
    day.procs.0.lock().unwrap().push(ProcInfo { pid: 20, start_ms: started, name: "2.1.296".into(), path: Some("/Users/someone/.local/share/claude/versions/2.1.296".into()) });
    let mut again = Claude { id: "claude".into(), pid: 20, started, turn: 2, calls: 10 };
    again.register(&mut day, "busy");
    again.line(&mut day, json!({"type": "user", "promptId": again.prompt_id(), "origin": {"kind": "human"}, "message": {"role": "user", "content": "x"}}));
    let said = again.says(json!({"type": "text", "text": "x"}), "end_turn");
    again.line(&mut day, said); again.register(&mut day, "idle");
    day.wait(12 * SECOND);
    let id = day.ctx.instance(Tool::Claude, "claude");
    let shown = day.core.snapshot().agents.iter().find(|a| a.id == id).map(|a| (name(a.state), a.limited_until));
    if shown.as_ref().is_none_or(|(state, until)| state == "limited" || until.is_some()) { day.wrong.push(format!("it worked again and shows {shown:?}")); }
    day.end();
}
