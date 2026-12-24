//! The alert of an agent that is gone goes too: Codex killed while it waits, and an agent that ended while Busyholm
//! was not running. Synthetic files and a fake process source only.
use std::{path::PathBuf, sync::{Arc, Mutex}};
use collector::{Adapter, AdapterContext, AdapterError, Collector, FakeClock, IdentityHasher};
use collector_claude::ClaudeConfig;
use collector_codex::CodexAdapter;
use collector_wp06::{ProcInfo, ProcessSource};
use serde_json::json;

const NOW: u64 = 1_791_806_060_000;

#[derive(Clone)]
struct Fake(Arc<Mutex<Result<Vec<ProcInfo>, AdapterError>>>);
impl ProcessSource for Fake {
    fn snapshot(&mut self) -> Result<Vec<ProcInfo>, AdapterError> { self.0.lock().unwrap().clone() }
}
fn process(name: &str, pid: u32) -> ProcInfo {
    ProcInfo { pid, start_ms: NOW - 60_000, name: name.into(), path: Some(format!("/opt/homebrew/bin/{name}")) }
}
struct World<A> { adapter: A, ctx: AdapterContext, clock: Arc<FakeClock>, core: Collector, procs: Fake }
impl<A: Adapter> World<A> {
    fn new(procs: Vec<ProcInfo>, make: impl FnOnce(Fake) -> A) -> Self {
        let clock = Arc::new(FakeClock::new(NOW));
        let ctx = AdapterContext { clock: clock.clone(), identities: IdentityHasher::new([5; 32]) };
        let procs = Fake(Arc::new(Mutex::new(Ok(procs))));
        World { adapter: make(procs.clone()), ctx, core: Collector::new(clock.clone(), 1), clock, procs }
    }
    fn hook(&mut self, name: &str, more: serde_json::Value) {
        let mut body = json!({"hook_event_name": name, "session_id": "session", "tool_name": "Bash"});
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        for e in self.adapter.map_hook(body.to_string().as_bytes(), &self.ctx).unwrap() { self.core.ingest(e).unwrap(); }
    }
    /// Polls for `seconds`; how many alerts are left.
    fn wait(&mut self, seconds: u64) -> usize {
        for _ in 0..seconds {
            self.clock.advance(1_000);
            for e in self.adapter.poll(&self.ctx).unwrap() { self.core.ingest(e).unwrap(); }
            self.core.tick();
        }
        self.core.pending_alerts().alerts.len()
    }
}
fn codex(procs: Vec<ProcInfo>) -> World<sidecar::CodexWithProcesses> {
    let mut w = World::new(procs, |source| sidecar::codex_adapter(CodexAdapter::new(), Some(Box::new(source))));
    w.hook("UserPromptSubmit", json!({}));
    w.hook("PreToolUse", json!({"tool_use_id": "a"}));
    w.hook("PermissionRequest", json!({}));
    w.hook("PreToolUse", json!({"tool_use_id": "b", "agent_id": "child"}));
    w.hook("PermissionRequest", json!({"agent_id": "child"}));
    w
}

#[test]
fn a_killed_codex_takes_its_alerts_with_it() {
    let mut w = codex(vec![process("codex", 7), process("zsh", 1)]);
    assert_eq!(w.wait(30), 2, "it still runs");
    *w.procs.0.lock().unwrap() = Err(AdapterError::Io);
    assert_eq!(w.wait(30), 2, "a scan that failed proves nothing");
    *w.procs.0.lock().unwrap() = Ok(vec![process("zsh", 1)]);
    assert_eq!(w.wait(15), 0);
    assert!(w.core.snapshot().agents.is_empty());
}

#[test]
fn a_codex_under_an_unknown_name_keeps_its_alerts() {
    let mut w = codex(vec![process("my-codex-build", 7)]);
    assert_eq!(w.wait(60), 2, "no codex process was ever seen, so its absence says nothing");
}

#[test]
fn an_alert_of_a_claude_that_ended_while_the_app_was_closed_goes_at_the_start() {
    let root: PathBuf = std::env::temp_dir().join(format!("bh-gone-{}", std::process::id()));
    std::fs::create_dir_all(root.join("sessions")).unwrap();
    let make = |source: Fake| sidecar::claude_adapter(ClaudeConfig { root: root.clone() }, Some(Box::new(source)));
    let mut before = World::new(vec![], make);
    before.hook("PermissionRequest", json!({}));
    before.hook("PermissionRequest", json!({"agent_id": "child"}));
    let saved = before.core.pending_alerts();
    assert_eq!(saved.alerts.len(), 2);
    std::fs::write(root.join("sessions/4242.json"), json!({"pid": 4242, "sessionId": "session", "startedAt": NOW, "procStart": "x",
        "kind": "interactive", "entrypoint": "cli", "status": "waiting"}).to_string()).unwrap();
    for (procs, left) in [(vec![process("claude", 4242)], 2), (vec![], 0)] {
        let mut after = World::new(procs, make);
        after.clock.advance(3_600_000);
        after.core.restore_pending(saved.clone()).unwrap();
        let events = after.adapter.rebuild(&after.ctx).unwrap();
        after.core.rebuild(events).unwrap();
        assert_eq!(after.core.pending_alerts().alerts.len(), left);
    }
    // A leftover without an alert leaves no trace: the next session is still the first one.
    let mut fresh = World::new(vec![], make);
    let events = fresh.adapter.rebuild(&fresh.ctx).unwrap();
    fresh.core.rebuild(events).unwrap();
    fresh.hook("SessionStart", json!({"session_id": "next"}));
    assert_eq!(fresh.core.snapshot().agents[0].ordinal, 1);
    let _ = std::fs::remove_dir_all(root);
}
