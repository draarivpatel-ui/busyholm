//! The alert of an agent that is gone goes too: Codex killed while it waits, and an agent that ended while Busyholm
//! was not running. Synthetic files and a fake process source only.
use std::{path::PathBuf, sync::{Arc, Mutex}};
use collector::{Adapter, AdapterContext, AdapterError, Collector, FakeClock, IdentityHasher, contracts::snapshot::AgentState};
use collector_claude::ClaudeConfig;
use collector_codex::CodexAdapter;
use collector_wp06::{sha256_hex, OpenCodeAdapter, ProcInfo, ProcessSource};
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
    fn opencode_wire(&mut self, ty: &str, session: &str, more: serde_json::Value) {
        let mut body = json!({"v": 1, "agent": "opencode", "type": ty, "sid": sha256_hex(session), "et": NOW});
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

fn opencode(procs: Vec<ProcInfo>) -> World<sidecar::OpenCodeWithProcesses> {
    let mut w = World::new(procs, |source| sidecar::opencode_adapter(OpenCodeAdapter::new("/data/opencode".into()), Some(Box::new(source))));
    w.opencode_wire("session.created", "parent", json!({}));
    w.opencode_wire("session.busy", "parent", json!({}));
    w.opencode_wire("permission.asked", "parent", json!({"rid": sha256_hex("permission")}));
    w.opencode_wire("session.created", "worker", json!({"psid": sha256_hex("parent")}));
    w.opencode_wire("session.busy", "worker", json!({"psid": sha256_hex("parent")}));
    w
}

#[test]
fn a_killed_opencode_takes_its_waiting_and_working_sessions_with_it() {
    let mut w = opencode(vec![process("opencode", 7), process("zsh", 1)]);
    assert_eq!(w.core.pending_alerts().alerts.len(), 1);
    assert_eq!(w.core.snapshot().agents.len(), 2);
    assert_eq!(w.wait(10), 1, "it still runs");
    *w.procs.0.lock().unwrap() = Err(AdapterError::Io);
    assert_eq!(w.wait(10), 1, "a scan that failed proves nothing");
    *w.procs.0.lock().unwrap() = Ok(vec![process("zsh", 1)]);
    assert_eq!(w.wait(15), 0);
    assert!(w.core.snapshot().agents.is_empty());
}

#[test]
fn an_opencode_under_an_unknown_name_keeps_its_sessions() {
    let mut w = opencode(vec![process("node", 7)]);
    assert_eq!(w.wait(30), 1, "no OpenCode process was ever seen, so its absence says nothing");
    assert_eq!(w.core.snapshot().agents.len(), 2);
}

#[test]
fn one_opencode_left_keeps_every_session() {
    let mut w = opencode(vec![process("opencode", 7), process("opencode-cli", 8)]);
    assert_eq!(w.wait(10), 1);
    *w.procs.0.lock().unwrap() = Ok(vec![process("opencode-cli", 8)]);
    assert_eq!(w.wait(20), 1, "one recognized copy remains, so nothing ends");
    assert_eq!(w.core.snapshot().agents.len(), 2);
}

/// Two OpenCodes, each with an open permission.
fn two_opencodes() -> World<sidecar::OpenCodeWithProcesses> {
    let mut w = World::new(vec![process("opencode", 7), process("opencode", 8)], |source| sidecar::opencode_adapter(OpenCodeAdapter::new("/data/opencode".into()), Some(Box::new(source))));
    for (session, pid) in [("seven", 7), ("eight", 8)] {
        w.opencode_wire("session.busy", session, json!({"pid": pid}));
        w.opencode_wire("permission.asked", session, json!({"pid": pid, "rid": sha256_hex(session)}));
    }
    w
}

#[test]
fn a_stopped_opencode_takes_only_its_own_alert_with_it() {
    let mut w = two_opencodes();
    assert_eq!(w.wait(10), 2);
    *w.procs.0.lock().unwrap() = Err(AdapterError::Io);
    assert_eq!(w.wait(10), 2, "a scan that failed proves nothing");
    *w.procs.0.lock().unwrap() = Ok(vec![process("opencode", 8)]);
    assert_eq!(w.wait(11), 1, "the one that is gone asks nothing any more");
    assert_eq!(w.wait(30), 1, "the other still waits");
}

#[test]
fn a_session_open_in_two_opencodes_stays_while_one_of_them_runs() {
    let mut w = two_opencodes();
    w.opencode_wire("tokens", "seven", json!({"pid": 8, "tok": 1}));
    assert_eq!(w.wait(10), 2);
    *w.procs.0.lock().unwrap() = Ok(vec![process("opencode", 8)]);
    assert_eq!(w.wait(30), 2);
    *w.procs.0.lock().unwrap() = Ok(vec![process("opencode", 9)]);
    assert_eq!(w.wait(11), 0);
}

#[test]
fn an_opencode_never_seen_under_its_number_keeps_its_alert() {
    let mut w = two_opencodes();
    *w.procs.0.lock().unwrap() = Ok(vec![process("node", 7), process("opencode", 8)]);
    assert_eq!(w.wait(30), 2);
}

#[test]
fn an_opencode_that_stops_a_moment_after_its_question_was_seen_in_time() {
    let mut w = two_opencodes();
    assert_eq!(w.wait(2), 2);
    w.procs.0.lock().unwrap().as_mut().unwrap().push(process("opencode", 9));
    w.opencode_wire("permission.asked", "nine", json!({"pid": 9, "rid": sha256_hex("nine")}));
    assert_eq!(w.wait(1), 3);
    w.procs.0.lock().unwrap().as_mut().unwrap().pop();
    assert_eq!(w.wait(11), 2);
}

#[test]
fn an_opencode_seen_long_ago_does_not_end_a_later_session_under_an_unknown_name() {
    let mut w = World::new(vec![process("opencode", 7)], |source| sidecar::opencode_adapter(OpenCodeAdapter::new("/data/opencode".into()), Some(Box::new(source))));
    w.opencode_wire("session.created", "first", json!({}));
    w.opencode_wire("session.busy", "first", json!({}));
    assert_eq!(w.wait(6), 0, "the first process was seen while its session was live");
    w.opencode_wire("session.deleted", "first", json!({}));
    assert!(w.core.snapshot().agents.is_empty());
    for _ in 0..2 { w.clock.advance(3_600_000); w.wait(1); }
    *w.procs.0.lock().unwrap() = Ok(vec![process("node", 9)]);
    w.opencode_wire("session.created", "second", json!({}));
    w.opencode_wire("session.busy", "second", json!({}));
    w.opencode_wire("permission.asked", "second", json!({"rid": sha256_hex("permission-2")}));
    assert_eq!(w.wait(30), 1, "an OpenCode seen long ago says nothing about the one that waits now");
}

#[test]
fn opencode_processes_are_not_scanned_while_there_is_no_session() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Counting { inner: Fake, calls: Arc<AtomicUsize> }
    impl ProcessSource for Counting {
        fn snapshot(&mut self) -> Result<Vec<ProcInfo>, AdapterError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.inner.snapshot()
        }
    }
    let clock = Arc::new(FakeClock::new(NOW));
    let ctx = AdapterContext { clock: clock.clone(), identities: IdentityHasher::new([5; 32]) };
    let calls = Arc::new(AtomicUsize::new(0));
    let fake = Fake(Arc::new(Mutex::new(Ok(vec![process("opencode", 7)]))));
    let source = Counting { inner: fake, calls: calls.clone() };
    let mut adapter = sidecar::opencode_adapter(OpenCodeAdapter::new("/data/opencode".into()), Some(Box::new(source)));
    for _ in 0..10 {
        clock.advance(1_000);
        assert!(adapter.poll(&ctx).unwrap().is_empty());
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let body = json!({"v": 1, "agent": "opencode", "type": "session.created", "sid": sha256_hex("session"), "et": NOW});
    assert!(!adapter.map_hook(body.to_string().as_bytes(), &ctx).unwrap().is_empty());
    for _ in 0..6 {
        clock.advance(1_000);
        let _ = adapter.poll(&ctx).unwrap();
    }
    assert!(calls.load(Ordering::SeqCst) > 0, "a live session is what makes scanning useful");
}

#[test]
fn a_question_an_older_plugin_also_sent_does_not_end_with_one_opencode() {
    let mut w = World::new(vec![process("opencode", 7), process("opencode", 8)], |source| sidecar::opencode_adapter(OpenCodeAdapter::new("/data/opencode".into()), Some(Box::new(source))));
    w.opencode_wire("session.busy", "same", json!({"pid": 7}));
    w.opencode_wire("session.idle", "same", json!({"pid": 7}));
    w.opencode_wire("session.busy", "same", json!({}));
    w.opencode_wire("question.asked", "same", json!({"rid": sha256_hex("question")}));
    assert_eq!(w.wait(6), 1);
    *w.procs.0.lock().unwrap() = Ok(vec![process("opencode", 8)]);
    assert_eq!(w.wait(15), 1, "a sender that never named its process leaves the end unknown");
}


#[test]
fn a_waiting_child_kept_by_another_opencode_outlives_its_parents_server() {
    let parent = sha256_hex("parent");
    let mut w = World::new(vec![process("opencode", 7), process("opencode", 8)], |source| sidecar::opencode_adapter(OpenCodeAdapter::new("/data/opencode".into()), Some(Box::new(source))));
    w.opencode_wire("session.busy", "parent", json!({"pid": 7}));
    w.opencode_wire("session.created", "worker", json!({"pid": 7, "psid": parent}));
    w.opencode_wire("session.idle", "worker", json!({"pid": 7, "psid": parent}));
    w.opencode_wire("session.idle", "parent", json!({"pid": 7}));
    w.opencode_wire("session.busy", "worker", json!({"pid": 8, "psid": parent}));
    w.opencode_wire("question.asked", "worker", json!({"pid": 8, "psid": parent, "rid": sha256_hex("question")}));
    assert_eq!(w.wait(6), 1);
    *w.procs.0.lock().unwrap() = Ok(vec![process("opencode", 8)]);
    assert_eq!(w.wait(15), 1, "the living server still speaks for the waiting child");
}


#[test]
fn a_working_child_kept_by_another_opencode_outlives_its_parents_server() {
    let parent = sha256_hex("parent");
    let mut w = World::new(vec![process("opencode", 7), process("opencode", 8)], |source| sidecar::opencode_adapter(OpenCodeAdapter::new("/data/opencode".into()), Some(Box::new(source))));
    w.opencode_wire("session.busy", "parent", json!({"pid": 7}));
    w.opencode_wire("session.created", "worker", json!({"pid": 7, "psid": parent}));
    w.opencode_wire("session.busy", "worker", json!({"pid": 8, "psid": parent}));
    assert_eq!(w.wait(6), 0);
    *w.procs.0.lock().unwrap() = Ok(vec![process("opencode", 8)]);
    assert_eq!(w.wait(15), 0);
    let agents = w.core.snapshot().agents;
    assert_eq!(agents.len(), 1, "the working child stays listed");
    assert_eq!(agents[0].state, AgentState::Working);
    w.opencode_wire("session.busy", "worker", json!({"pid": 8, "psid": parent}));
    let agents = w.core.snapshot().agents;
    assert_eq!(agents.len(), 1, "the next sign of life keeps it listed");
    assert_eq!(agents[0].parent, None, "it does not hook back to the ended parent");
}

#[test]
fn the_living_childs_own_process_end_removes_it_later() {
    let parent = sha256_hex("parent");
    let mut w = World::new(vec![process("opencode", 7), process("opencode", 8)], |source| sidecar::opencode_adapter(OpenCodeAdapter::new("/data/opencode".into()), Some(Box::new(source))));
    w.opencode_wire("session.busy", "parent", json!({"pid": 7}));
    w.opencode_wire("session.created", "worker", json!({"pid": 7, "psid": parent}));
    w.opencode_wire("session.busy", "worker", json!({"pid": 8, "psid": parent}));
    assert_eq!(w.wait(6), 0);
    *w.procs.0.lock().unwrap() = Ok(vec![process("opencode", 8)]);
    assert_eq!(w.wait(15), 0);
    assert_eq!(w.core.snapshot().agents.len(), 1);
    *w.procs.0.lock().unwrap() = Ok(vec![process("opencode", 9)]);
    assert_eq!(w.wait(15), 0);
    assert!(w.core.snapshot().agents.is_empty(), "the end of the child's own process closes it");
}

#[test]
fn parent_and_child_on_one_process_end_together_without_a_leftover_row() {
    let parent = sha256_hex("parent");
    let mut w = World::new(vec![process("opencode", 7), process("opencode", 8)], |source| sidecar::opencode_adapter(OpenCodeAdapter::new("/data/opencode".into()), Some(Box::new(source))));
    w.opencode_wire("session.busy", "parent", json!({"pid": 7}));
    w.opencode_wire("session.created", "worker", json!({"pid": 7, "psid": parent}));
    w.opencode_wire("session.busy", "worker", json!({"pid": 7, "psid": parent}));
    assert_eq!(w.wait(6), 0);
    *w.procs.0.lock().unwrap() = Ok(vec![process("opencode", 8)]);
    assert_eq!(w.wait(15), 0);
    assert!(w.core.snapshot().agents.is_empty(), "both sessions of the closed process are gone");
}

#[test]
fn a_child_that_never_named_its_process_stays_until_every_opencode_is_gone() {
    let parent = sha256_hex("parent");
    let mut w = World::new(vec![process("opencode", 7), process("opencode", 8)], |source| sidecar::opencode_adapter(OpenCodeAdapter::new("/data/opencode".into()), Some(Box::new(source))));
    w.opencode_wire("session.busy", "parent", json!({"pid": 7}));
    w.opencode_wire("session.created", "worker", json!({"psid": parent}));
    w.opencode_wire("session.busy", "worker", json!({"psid": parent}));
    assert_eq!(w.wait(6), 0);
    *w.procs.0.lock().unwrap() = Ok(vec![process("opencode", 8)]);
    assert_eq!(w.wait(15), 0);
    assert_eq!(w.core.snapshot().agents.len(), 1, "another OpenCode can still speak for it");
    *w.procs.0.lock().unwrap() = Ok(vec![]);
    assert_eq!(w.wait(15), 0);
    assert!(w.core.snapshot().agents.is_empty(), "once every OpenCode is gone it does not stay for ever");
}

#[test]
fn a_stale_codex_stop_does_not_make_the_real_answer_stale() {
    let mut w = World::new(vec![process("codex", 7), process("codex", 8)], |source| sidecar::codex_adapter(CodexAdapter::new(), Some(Box::new(source))));
    w.hook("UserPromptSubmit", json!({"turn_id": "old"}));
    w.clock.advance(1_000);
    w.hook("UserPromptSubmit", json!({"turn_id": "new"}));
    w.hook("PreToolUse", json!({"turn_id": "new", "tool_use_id": "live", "tool_name": "request_user_input"}));
    assert_eq!(w.wait(0), 1);
    w.clock.advance(100);
    w.hook("Stop", json!({"turn_id": "old"}));
    assert_eq!(w.wait(2), 1);
    w.hook("PostToolUse", json!({"turn_id": "new", "tool_use_id": "live", "tool_name": "request_user_input"}));
    assert_eq!(w.wait(7), 0, "the answer to the current request counts");
}

fn record_rollout(w:&mut World<CodexAdapter>, stream:&mut collector_codex::RolloutStream, item:serde_json::Value)->usize {
    let events=w.adapter.decode_record(stream,item.to_string().as_bytes(),&w.ctx).unwrap();
    let count=events.len();
    for event in events {w.core.ingest(event).unwrap();}
    count
}

#[test]
fn an_ended_codex_chat_still_finishes_when_its_stop_came_first() {
    let mut w=World::new(vec![],|_|CodexAdapter::new());
    w.hook("UserPromptSubmit",json!({"turn_id":"old"}));
    w.clock.advance(10_000);
    w.hook("Stop",json!({"turn_id":"old"}));
    w.hook("SessionEnd",json!({"reason":"exit"}));
    w.wait(7);
    assert!(w.core.snapshot().agents.is_empty(),"the ended chat is gone");
    // The resumed chat sends its stop before everything else, five milliseconds ahead of the rest.
    w.hook("Stop",json!({"turn_id":"next"}));
    w.hook("SessionStart",json!({"source":"resume"}));
    w.hook("UserPromptSubmit",json!({"turn_id":"next"}));
    w.wait(1);
    assert_eq!(w.core.snapshot().agents[0].state,AgentState::YourTurn,"the stop of the resumed turn counts, its late prompt does not reopen it");
    w.wait(119);
    assert_eq!(w.core.snapshot().agents[0].state,AgentState::YourTurn);
}

#[test]
fn a_resumed_codex_chat_still_finishes_when_its_stop_came_first() {
    let mut w=World::new(vec![],|_|CodexAdapter::new());
    let mut stream=collector_codex::RolloutStream::default();
    let meta=json!({"type":"session_meta","timestamp":NOW,"payload":{"id":"session","timestamp":NOW,"source":"cli"}});
    assert_eq!(record_rollout(&mut w,&mut stream,meta),1);
    for ty in ["task_started","task_complete"] {
        let line=json!({"type":"event_msg","timestamp":NOW,"payload":{"type":ty,"turn_id":"old"}});
        assert_eq!(record_rollout(&mut w,&mut stream,line),1);
    }
    w.wait(6);
    assert_eq!(w.core.snapshot().agents[0].state,AgentState::YourTurn);
    w.hook("SessionStart",json!({"source":"resume"}));
    w.hook("Stop",json!({"turn_id":"next"}));
    w.hook("UserPromptSubmit",json!({"turn_id":"next"}));
    w.wait(1);
    assert_eq!(w.core.snapshot().agents[0].state,AgentState::YourTurn,"the late prompt does not reopen the stopped turn");
    for ty in ["task_started","task_complete"] {
        let line=json!({"type":"event_msg","timestamp":NOW+6000,"payload":{"type":ty,"turn_id":"next"}});
        assert_eq!(record_rollout(&mut w,&mut stream,line),1);
    }
    w.wait(119);
    assert_eq!(w.core.snapshot().agents[0].state,AgentState::YourTurn);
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
    std::fs::write(root.join("sessions/4242.json"), json!({"pid": 4242, "sessionId": "session", "startedAt": NOW,
        "procStart": sidecar::lstart(NOW - 60_000), "kind": "interactive", "entrypoint": "cli", "status": "waiting"}).to_string()).unwrap();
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

/// A Codex seen long ago says nothing about a later one that runs under a name the scanner does not know:
/// `seen` must not be kept for ever (review finding 4: the alert was gone 15 s later).
#[test]
fn a_codex_seen_long_ago_does_not_end_a_later_alert_under_an_unknown_name() {
    let mut w = World::new(vec![process("codex", 7)], |source| sidecar::codex_adapter(CodexAdapter::new(), Some(Box::new(source))));
    w.hook("UserPromptSubmit", json!({}));
    w.hook("PreToolUse", json!({"tool_use_id": "a"}));
    w.hook("PermissionRequest", json!({}));
    assert_eq!(w.wait(30), 1, "the first alert, with a codex process seen");
    // Answered; nothing waits while hours pass.
    w.hook("PostToolUse", json!({"tool_use_id": "a"}));
    assert_eq!(w.wait(30), 0);
    for _ in 0..2 { w.clock.advance(3_600_000); w.wait(1); }
    // Hours later only a Codex the scanner does not know by name asks for permission.
    *w.procs.0.lock().unwrap() = Ok(vec![process("codex-aarch64-apple-darwin", 9)]);
    w.hook("PreToolUse", json!({"tool_use_id": "b"}));
    w.hook("PermissionRequest", json!({}));
    assert_eq!(w.wait(60), 1, "a codex seen long ago says nothing about the one that waits now");
}

#[test]
fn a_new_wait_between_polls_does_not_inherit_the_last_process_sighting() {
    let mut w = World::new(vec![process("codex", 7)], |source| sidecar::codex_adapter(CodexAdapter::new(), Some(Box::new(source))));
    w.hook("UserPromptSubmit", json!({}));
    w.hook("PreToolUse", json!({"tool_use_id": "a"}));
    w.hook("PermissionRequest", json!({}));
    assert_eq!(w.wait(5), 1);
    w.hook("PostToolUse", json!({"tool_use_id": "a"}));
    assert_eq!(w.wait(0), 0);
    // Another session asks before the next poll. Its process has never been recognized.
    *w.procs.0.lock().unwrap() = Ok(vec![process("my-codex-build", 9)]);
    w.hook("UserPromptSubmit", json!({"session_id": "next"}));
    w.hook("PreToolUse", json!({"session_id": "next", "tool_use_id": "b"}));
    w.hook("PermissionRequest", json!({"session_id": "next"}));
    assert_eq!(w.wait(0), 1);
    assert_eq!(w.wait(30), 1, "the second session is still waiting");
}

#[test]
fn a_codex_killed_soon_after_a_second_wait_began_loses_its_alert() {
    let mut w = World::new(vec![process("codex", 7)], |source| sidecar::codex_adapter(CodexAdapter::new(), Some(Box::new(source))));
    w.hook("UserPromptSubmit", json!({}));
    w.hook("PreToolUse", json!({"tool_use_id": "a"}));
    w.hook("PermissionRequest", json!({}));
    assert_eq!(w.wait(1), 1);
    w.hook("PostToolUse", json!({"tool_use_id": "a"}));
    w.hook("PreToolUse", json!({"tool_use_id": "b"}));
    w.hook("PermissionRequest", json!({}));
    assert_eq!(w.wait(1), 1);
    *w.procs.0.lock().unwrap() = Ok(vec![]);
    assert_eq!(w.wait(30), 0, "it was seen in this wait, and is gone");
}

/// Control of the fault hunt: one stop is one end, however often it arrives; a stop of a finished
/// turn never ends the turn that runs now.
#[test]
fn a_duplicate_codex_stop_counts_once_and_never_ends_the_next_turn() {
    let mut w = World::new(vec![process("codex", 7), process("codex", 8)], |source| sidecar::codex_adapter(CodexAdapter::new(), Some(Box::new(source))));
    w.hook("Stop", json!({"turn_id": "first"}));
    w.hook("Stop", json!({"turn_id": "first"}));
    w.hook("UserPromptSubmit", json!({"turn_id": "first"}));
    w.wait(6);
    let ended = w.core.snapshot().agents[0].state;
    w.hook("UserPromptSubmit", json!({"turn_id": "next"}));
    w.hook("Stop", json!({"turn_id": "first"}));
    let running = w.core.snapshot().agents[0].state;
    w.hook("Stop", json!({"turn_id": "next"}));
    let last = w.core.snapshot().agents[0].state;
    assert_eq!((ended, running, last), (AgentState::YourTurn, AgentState::Working, AgentState::YourTurn));
}

/// Control of the fault hunt: the copied history of a fork starts nothing, and a stop of
/// yesterday's turn arriving a day late does not end today's work.
#[test]
fn copied_codex_history_and_a_day_old_stop_do_not_end_new_work() {
    let mut w = World::new(vec![], |_| CodexAdapter::new());
    let mut stream = collector_codex::RolloutStream::default();
    let meta = json!({"type":"session_meta","timestamp":NOW,"payload":{"id":"session","timestamp":NOW,"source":"cli"}});
    assert_eq!(record_rollout(&mut w, &mut stream, meta), 1);
    let copied = |ty: &str| json!({"type":"event_msg","timestamp":NOW,"payload":{"type":ty,"turn_id":"copied","started_at":NOW/1000-60}});
    assert_eq!(record_rollout(&mut w, &mut stream, copied("task_started")), 0);
    w.hook("UserPromptSubmit", json!({"turn_id": "current"}));
    assert_eq!(record_rollout(&mut w, &mut stream, copied("task_complete")), 0);
    w.wait(4);
    let first = w.core.snapshot().agents[0].state;
    w.hook("Stop", json!({"turn_id": "current"}));
    w.clock.advance(86_401_000);
    w.core.tick();
    w.hook("UserPromptSubmit", json!({"turn_id": "tomorrow"}));
    w.hook("Stop", json!({"turn_id": "current"}));
    let after = w.core.snapshot().agents[0].state;
    assert_eq!((first, after), (AgentState::Working, AgentState::Working));
}
