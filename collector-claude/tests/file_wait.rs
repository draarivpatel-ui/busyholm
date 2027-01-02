//! A current session file can show an existing dialog. Only a hook can ring.
mod common;
#[allow(dead_code)]
#[path = "../../app/src-tauri/src/notify.rs"]
mod notify;

use std::{fs, sync::Arc};
use busyholm_contracts::{AgentEvent, Validate, common::{Confidence, NeedsYouReason as Reason, Tool}, snapshot::{AgentState, HooksStatus}};
use collector::{Adapter, AdapterContext, Clock, Collector, CollectorOutput, FakeClock, IdentityHasher};
use collector_claude::{ClaudeAdapter, ClaudeConfig, fsx::Fsx, process::ProcInfo};
use common::{NOW, Scratch};
use notify::{Notifier, Prefs};
use serde_json::{Value, json};

const ON: Prefs = Prefs { needs_you: true, renotify: false, long_turn: false, errors: false };
const START: &str = "Mon Oct 12 12:00:00 2026";

fn process(pid: u32) -> ProcInfo {
    ProcInfo { pid, start: START.into(), exe: "/home/test/.local/bin/claude".into() }
}

struct Desk {
    root: Scratch,
    ctx: AdapterContext,
    clock: Arc<FakeClock>,
    adapter: ClaudeAdapter,
    collector: Collector,
    notifier: Notifier,
    rings: usize,
    notices: usize,
}

impl Desk {
    fn new() -> Self {
        let root = Scratch::new("file-wait");
        let clock = Arc::new(FakeClock::new(NOW));
        let ctx = AdapterContext { clock: clock.clone(), identities: IdentityHasher::new([5; 32]) };
        let adapter = ClaudeAdapter::new(ClaudeConfig { root: root.path().into() }, Fsx::real());
        let collector = Collector::new(clock.clone(), 1);
        Self { root, ctx, clock, adapter, collector, notifier: Notifier::ordered(), rings: 0, notices: 0 }
    }
    fn write(&self, pid: u32, word: &str) {
        let status = match word { "busy" | "idle" | "starting" => word, _ => "waiting" };
        let record = json!({"pid":pid, "sessionId":format!("session-{pid}"), "startedAt":NOW-100_000,
            "procStart":START,"kind":"interactive","entrypoint":"cli","status":status,
            "waitingFor":word,"statusUpdatedAt":self.clock.now_ms()});
        fs::write(self.root.join(&format!("sessions/{pid}.json")), record.to_string()).unwrap();
    }
    fn feed(&mut self, outputs: Vec<CollectorOutput>) {
        let now = self.clock.monotonic_ms();
        for out in outputs {
            let hit = match out {
                CollectorOutput::Moment(m) => self.notifier.on_moment_feed(&m, now, &ON),
                CollectorOutput::Snapshot(s) => {
                    s.validate().unwrap();
                    self.notifier.on_snapshot_feed(&s, now, &ON)
                }
                _ => continue,
            };
            self.rings += hit.rings.len();
            self.notices += hit.notices.len();
        }
    }
    fn start(&mut self, procs: Option<Vec<ProcInfo>>, connected: bool) {
        let pending = self.collector.pending_alerts();
        let open = self.collector.pending_open();
        let coverage = self.collector.coverage_record();
        self.collector = Collector::new(self.clock.clone(), 1);
        self.collector.restore_pending(pending).unwrap();
        self.collector.restore_open(open).unwrap();
        self.collector.restore_coverage(coverage).unwrap();
        // The app loads its list of announced requests before the first snapshot.
        let announced = self.notifier.announced_requests();
        self.notifier = Notifier::ordered();
        self.notifier.restore_announced(announced);
        if connected { self.collector.set_hooks(Tool::Claude, HooksStatus::Installed); }
        self.adapter = ClaudeAdapter::new(ClaudeConfig { root: self.root.path().into() }, Fsx::real());
        if let Some(p) = procs { self.adapter.core_mut().set_processes(p); }
        let events = self.adapter.rebuild(&self.ctx).unwrap();
        if self.root.path().join("projects/repo-worktree/session-10.jsonl").is_file() {
            use busyholm_contracts::agent_event::{EventKind, EventSource};
            assert!(events.iter().any(|e| e.source == EventSource::Log && e.kind == EventKind::ToolEnd),
                "the parallel result must actually reach the collector");
        }
        let out = self.collector.rebuild(events).unwrap();
        self.feed(out);
    }
    fn deliver(&mut self, events: Vec<AgentEvent>) {
        for e in events {
            let out = self.collector.ingest(e).unwrap();
            self.feed(out);
        }
        let out = self.collector.tick();
        self.feed(out);
    }
    fn poll(&mut self) {
        let events = self.adapter.poll(&self.ctx).unwrap();
        self.deliver(events);
    }
    fn hook(&mut self, name: &str, mut body: Value) {
        body["session_id"] = "session-10".into();
        body["hook_event_name"] = name.into();
        let events = self.adapter.map_hook(body.to_string().as_bytes(), &self.ctx).unwrap();
        self.deliver(events);
    }
    fn reminder(&mut self) {
        self.hook("Notification", json!({"notification_type":"permission_prompt"}));
    }
    fn check(&self, expected: u8) {
        let s = self.collector.snapshot();
        s.validate().unwrap();
        assert_eq!(s.attention.needs_you, expected, "{:?}", s.agents);
    }
    fn open(word: &str) -> Self {
        let mut d = Self::new();
        d.write(10, word);
        d.clock.advance(500);
        d.start(Some(vec![process(10)]), true);
        d.check(1);
        d
    }
}

#[test]
fn late_connection_and_three_restarts_do_not_create_a_second_owner() {
    let mut d = Desk::new();
    d.write(10, "input needed");
    d.start(Some(vec![process(10)]), false);
    d.check(0);
    d.collector.set_hooks(Tool::Claude, HooksStatus::Installed);
    d.check(1);
    d.collector.set_hooks(Tool::Claude, HooksStatus::Missing);
    d.check(0);
    for _ in 0..3 {
        d.clock.advance(500);
        d.start(Some(vec![process(10)]), true);
        d.check(1);
        let a = &d.collector.snapshot().agents[0];
        assert_eq!((a.reason, a.confidence), (Some(Reason::Question), Confidence::Inferred));
        assert!(d.collector.pending_alerts().alerts.is_empty());
        let open = d.collector.pending_open();
        assert!(open.visible.is_empty() && open.entries.is_empty());
    }
    assert_eq!((d.rings, d.notices), (0, 0));
    d.reminder();
    d.check(1);
    assert_eq!(d.collector.coverage_record().entries.len(), 1);
    assert_eq!(d.collector.snapshot().agents[0].reason, Some(Reason::Question));
    for _ in 0..3 {
        d.clock.advance(300);
        d.start(Some(vec![process(10)]), true);
        d.reminder();
        d.check(1);
    }
    assert_eq!((d.rings, d.notices), (1, 1));
}

#[test]
fn a_second_permission_between_scans_has_its_own_bell() {
    for gap in [50, 500, 1_500, 8_000] {
        let mut d = Desk::open("permission prompt");
        d.clock.advance(6_000);
        d.reminder();
        d.write(10, "busy");
        d.hook("PostToolUse", json!({"tool_name":"Bash","tool_use_id":"a"}));
        d.clock.advance(gap);
        if gap >= 1_000 { d.poll(); }
        d.hook("PreToolUse", json!({"tool_name":"Bash","tool_use_id":"b"}));
        d.write(10, "permission prompt");
        d.hook("PermissionRequest", json!({"tool_name":"Bash"}));
        d.clock.advance(6_000);
        d.poll();
        d.reminder();
        d.check(1);
        assert_eq!((d.rings,d.notices), (2,2), "gap {gap}");
        d.write(10, "dialog open");
        d.hook("PostToolUse", json!({"tool_name":"Bash","tool_use_id":"b"}));
        d.poll();
        d.check(0);
    }
}

#[test]
fn approval_escape_or_a_menu_ends_the_wait_even_during_restart() {
    for next in ["idle", "busy", "dialog open", "starting", "worker request"] {
        for restart in [false, true] {
            let mut d = Desk::open("input needed");
            d.clock.advance(50);
            d.write(10, next);
            if restart { d.start(Some(vec![process(10)]), true); } else { d.poll(); }
            d.check(0);
            d.clock.advance(31 * 60_000);
            d.poll();
            d.check(0);
            assert!(d.collector.pending_alerts().alerts.is_empty());
        }
    }
}

#[test]
fn parallel_result_before_or_after_start_cannot_answer_a_file() {
    for word in ["permission prompt", "input needed"] {
        for second in [2, 4, 5] {
            let mut d = Desk::new();
            d.clock.advance(3_100);
            d.write(10, word);
            let result = json!({"type":"user","sessionId":"session-10","timestamp":format!("2026-10-12T12:01:4{second}Z"),
                "message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"other","content":"ok"}]}});
            fs::write(d.root.join("projects/repo-worktree/session-10.jsonl"), format!("{result}\n")).unwrap();
            d.clock.advance(6_000);
            d.start(Some(vec![process(10)]), true);
            d.check(1);
            d.hook("PostToolUse", json!({"tool_name":"Read","tool_use_id":"another"}));
            d.check(1);
            d.clock.advance(65_000);
            d.poll();
            d.check(1);
            assert_eq!(d.rings, 0);
        }
    }
}

#[test]
fn a_helpers_hook_takes_over_the_single_session_flag() {
    let mut d = Desk::open("input needed");
    d.hook("PreToolUse", json!({"tool_name":"AskUserQuestion","tool_use_id":"q","agent_id":"helper"}));
    d.check(1);
    let s = d.collector.snapshot();
    assert!(s.agents.iter().any(|a| a.parent.is_some() && a.state == AgentState::NeedsYou));
    d.clock.advance(6000);
    d.reminder();
    d.check(1);
    assert_eq!(d.rings, 1);
    d.write(10, "busy");
    d.hook("PostToolUse", json!({"tool_name":"AskUserQuestion","tool_use_id":"q","agent_id":"helper"}));
    d.poll();
    d.check(0);
}

#[test]
fn a_process_must_match_and_keep_running() {
    let mut d = Desk::new();
    d.write(10, "permission prompt");
    for procs in [None, Some(vec![]), Some(vec![ProcInfo { start:"Tue Oct 13 12:00:01 2026".into(), ..process(10) }]),
        Some(vec![ProcInfo { exe:"/bin/sleep".into(), ..process(10) }])] {
        d.start(procs, true);
        d.check(0);
    }
    d.start(Some(vec![process(10)]), true);
    d.check(1);
    d.clock.advance(4 * 3_600_000);
    d.poll();
    d.check(1);
    d.adapter.core_mut().set_processes(vec![]);
    d.poll();
    d.check(0);
}

#[test]
fn seeded_file_changes_match_the_current_windows_after_each_scan() {
    let mut d = Desk::new();
    let mut seed = 0x81a9_3401u32;
    let mut model = [None; 4];
    let procs = || (10..14).map(process).collect();
    d.start(Some(procs()), true);
    for step in 0..300 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let i = (seed >> 21) as usize % model.len();
        let (word,reason) = match (seed >> 8) % 5 {
            0 => ("permission prompt", Some(Reason::Permission)),
            1 => ("input needed", Some(Reason::Question)),
            2 => ("busy", None),
            3 => ("idle", None),
            _ => ("dialog open", None),
        };
        model[i] = reason;
        d.clock.advance(1 + u64::from(seed % 2000));
        d.write(10+i as u32, word);
        if seed % 11 == 0 { d.start(Some(procs()), true); } else { d.poll(); }
        let s = d.collector.snapshot();
        d.check(model.iter().flatten().count() as u8);
        for (j, expected) in model.iter().enumerate() {
            let id = d.ctx.instance(Tool::Claude, &format!("session-{}",10+j));
            assert_eq!(s.agents.iter().find(|a| a.id == id).and_then(|a| a.reason), *expected, "step {step}");
        }
        assert!(d.collector.pending_alerts().alerts.is_empty());
        assert_eq!(d.rings, 0);
    }
}

// Interrupt the very first output while saving fails. The Linux pressure run uses
// a dedicated 4 MiB tmpfs. Elsewhere block the destination with a directory.
#[test]
fn failed_save_cannot_repeat_a_startup_ring() {
    use collector::{AdapterError, AdapterRouter, EventBus, ServiceConfig, run_service};
    use std::path::PathBuf;
    struct Block(ClaudeAdapter, PathBuf, bool);
    impl Adapter for Block {
        fn tool(&self) -> Tool { Tool::Claude }
        fn rebuild(&mut self, ctx: &AdapterContext) -> Result<Vec<AgentEvent>, AdapterError> {
            let events = self.0.rebuild(ctx)?;
            if self.2 {
                if self.1.starts_with("/mnt/wait-test") {
                    let error = fs::write(self.1.join("pad"), vec![0; 5*1024*1024]).unwrap_err();
                    assert_eq!(error.raw_os_error(), Some(28));
                } else {
                    fs::create_dir(self.1.join("pending-alerts.json")).unwrap();
                }
            }
            Ok(events)
        }
    }
    let mut d = Desk::new();
    d.hook("UserPromptSubmit", json!({"prompt_id":"turn"}));
    d.write(10, "permission prompt");
    let scratch = if cfg!(target_os = "linux") && std::env::var("PRESSURE").as_deref() == Ok("/mnt/wait-test") {
        let path = PathBuf::from("/mnt/wait-test").join(format!("test-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Scratch(path)
    } else { Scratch::new("failed-save") };
    let data = scratch.path();
    collector::private_io::private_dir(data).unwrap();
    collector::private_io::atomic_json(&data.join("coverage.json"), &d.collector.coverage_record()).unwrap();
    let mut trace = Vec::new();
    for fail in [true, false, false] {
        let mut router = AdapterRouter::new(d.ctx.clone());
        let mut adapter = ClaudeAdapter::new(ClaudeConfig { root:d.root.path().into() }, Fsx::real());
        adapter.core_mut().set_processes(vec![process(10)]);
        router.register(Box::new(Block(adapter, data.into(), fail))).unwrap();
        let router = Arc::new(router);
        let mut config = ServiceConfig::new(data.into());
        config.router = Some(router.clone());
        let mut notify = Notifier::ordered();
        let result = run_service(config, EventBus::bounded(32), d.clock.clone(), router, |out| {
            if let CollectorOutput::Snapshot(s) = out {
                trace.push((s.attention.needs_you, notify.on_snapshot_feed(&s,0,&ON).rings.len()));
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            Ok(())
        });
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::BrokenPipe);
        if fail {
            if data.join("pad").exists() { fs::remove_file(data.join("pad")).unwrap(); }
            else { fs::remove_dir(data.join("pending-alerts.json")).unwrap(); }
        }
    }
    assert_eq!(trace, [(1,0); 3]);
}

#[test]
fn a_saved_reminder_cannot_keep_a_cancelled_prompt_open() {
    for restart in [false, true] {
        for next in ["idle", "busy"] {
            let mut d = Desk::open("permission prompt");
            d.clock.advance(6_000);
            d.reminder();
            assert_eq!(d.rings, 1);
            d.clock.advance(100);
            d.write(10, next);
            if restart { d.start(Some(vec![process(10)]), true); } else { d.poll(); }
            d.check(0);
            assert!(d.collector.pending_alerts().alerts.is_empty());
        }
    }
}

#[test]
fn losing_one_window_leaves_its_neighbor_alone() {
    let mut d = Desk::new();
    d.write(10, "permission prompt");
    d.write(11, "input needed");
    d.start(Some(vec![process(10), process(11)]), true);
    d.check(2);
    fs::remove_file(d.root.join("sessions/10.json")).unwrap();
    d.poll();
    d.check(1);
    d.adapter.core_mut().set_processes(vec![process(10), ProcInfo { start:"different".into(), ..process(11) }]);
    d.poll();
    d.check(0);
}

#[test]
fn a_matching_answer_does_not_uncover_an_old_file_again() {
    for restart in [false, true] {
        let mut d = Desk::open("input needed");
        let call = json!({"tool_name":"AskUserQuestion","tool_use_id":"q"});
        d.hook("PreToolUse", call.clone());
        if restart { d.start(Some(vec![process(10)]), true); }
        d.hook("PostToolUse", json!({"tool_name":"Read","tool_use_id":"other"}));
        d.check(1);
        d.hook("PostToolUse", call);
        d.check(0);
        d.poll();
        d.check(0);
        d.clock.advance(500);
        d.write(10, "input needed");
        d.poll();
        d.check(1);
        assert_eq!(d.rings, 1);
    }
}

#[test]
fn a_parallel_call_after_the_reminder_leaves_the_flag_visible() {
    let mut d = Desk::open("permission prompt");
    d.clock.advance(6_000);
    d.reminder();
    d.hook("PostToolUse", json!({"tool_name":"Read","tool_use_id":"other"}));
    d.clock.advance(65_000);
    d.poll();
    d.check(1);
    assert_eq!(d.rings, 1);
    d.write(10, "busy");
    d.poll();
    d.check(0);
}

#[test]
fn two_questions_either_side_of_escape_have_separate_rings() {
    let mut d = Desk::open("input needed");
    d.clock.advance(6_000);
    d.reminder();
    d.clock.advance(50);
    d.write(10, "idle");
    d.poll();
    d.check(0);
    d.clock.advance(50);
    d.hook("PreToolUse", json!({"tool_name":"AskUserQuestion","tool_use_id":"second"}));
    d.check(1);
    assert_eq!((d.rings,d.notices), (2,2));
}

#[test]
fn an_approval_right_after_a_dismissal_is_a_new_request() {
    let mut d = Desk::open("permission prompt");
    d.clock.advance(6000);
    d.reminder();
    d.clock.advance(50);
    d.write(10, "idle");
    d.poll();
    d.check(0);
    d.clock.advance(50);
    d.hook("PermissionRequest", json!({"tool_name":"Bash"}));
    d.clock.advance(4000);
    d.poll();
    d.check(1);
    assert_eq!(d.rings, 2);
}

#[test]
fn a_sandbox_request_is_not_evidence_that_a_saved_hook_was_answered() {
    let mut d = Desk::new();
    d.hook("PermissionRequest", json!({"tool_name":"Bash"}));
    d.clock.advance(500);
    d.write(10, "sandbox request");
    d.start(Some(vec![process(10)]), true);
    d.check(1);
    assert_eq!(d.collector.pending_alerts().alerts.len(), 1);
}

#[test]
fn the_registry_and_scanner_can_use_different_time_zones() {
    let mut d = Desk::new();
    d.write(10, "input needed");
    let path = d.root.join("sessions/10.json");
    let record = fs::read_to_string(&path).unwrap().replace(START, "Sat Jan  2 13:08:32 2027");
    fs::write(path, record).unwrap();
    for (local, expected) in [
        ("Sat Jan  2 07:08:32 2027", 1),
        ("Sat Jan  2 18:38:32 2027", 1),
        ("Sat Jan  2 09:38:32 2027", 1),
        ("Sat Jan  2 07:08:33 2027", 0),
    ] {
        d.start(Some(vec![ProcInfo { start:local.into(), ..process(10) }]), true);
        d.check(expected);
    }
}

#[test]
fn a_menu_hides_only_the_file_indication() {
    for restart in [false, true] {
        let mut d = Desk::open("permission prompt");
        d.reminder();
        d.clock.advance(500);
        d.write(10, "dialog open");
        if restart { d.start(Some(vec![process(10)]), true); } else { d.poll(); }
        d.check(1);
        assert_eq!(d.collector.pending_alerts().alerts.len(), 1);
        d.clock.advance(500);
        d.write(10, "permission prompt");
        d.poll();
        d.reminder();
        assert_eq!(d.rings, 1);
    }
}

#[test]
fn a_session_file_cannot_answer_its_helpers() {
    for restart in [false, true] {
        for status in ["idle", "busy", "dialog open"] {
            let mut d = Desk::open("input needed");
            for id in ["a", "b"] {
                d.hook("PreToolUse", json!({"agent_id":id,"tool_name":"AskUserQuestion","tool_use_id":id}));
            }
            d.check(2);
            d.clock.advance(500);
            d.write(10, status);
            if restart { d.start(Some(vec![process(10)]), true); } else { d.poll(); }
            d.check(2);
            for (id, left) in [("a", 1), ("b", 0)] {
                d.hook("PostToolUse", json!({"agent_id":id,"tool_name":"AskUserQuestion","tool_use_id":id}));
                d.check(left);
            }
        }
    }
}

#[test]
fn answering_a_helper_does_not_answer_a_main_session_permission() {
    let mut d = Desk::open("permission prompt");
    let helper = json!({"agent_id":"helper","tool_name":"AskUserQuestion","tool_use_id":"q"});
    d.hook("PreToolUse", helper.clone());
    d.hook("PostToolUse", helper);
    // The main permission must survive the hold even if the scan finds no change.
    d.check(0);
    d.poll();
    d.clock.advance(1_999);
    d.check(0);
    d.clock.advance(1);
    d.check(1);
    d.poll();
    d.check(1);
    d.write(10, "busy");
    d.poll();
    d.check(0);
}

#[test]
fn a_file_change_before_a_hook_cannot_consume_that_hooks_request_id() {
    for status in ["idle", "busy"] {
        let mut d = Desk::open("permission prompt");
        d.write(10, status);
        d.clock.advance(100);
        let call = json!({"tool_name":"AskUserQuestion","tool_use_id":"new"});
        d.hook("PreToolUse", call.clone());
        d.poll();
        d.check(1);
        // A reminder crosses the late-notification window. Dedup must still
        // know the question is open, even before the collector sees the copy.
        d.clock.advance(6_000);
        let reminder = br#"{"session_id":"session-10","hook_event_name":"Notification","notification_type":"permission_prompt"}"#;
        assert!(d.adapter.map_hook(reminder, &d.ctx).unwrap().is_empty(), "{status}");
        d.hook("PostToolUse", call);
        d.check(0);
    }
}

// The strip reads snapshots, including ones emitted between an answer and the next poll.
fn quiet_until_scan(d: &mut Desk) {
    assert!(d.collector.pending_alerts().alerts.is_empty());
    for _ in 0..10 {
        d.check(0);
        d.clock.advance(100);
        let out = d.collector.tick();
        for item in &out {
            if let CollectorOutput::Snapshot(s) = item { assert_eq!(s.attention.needs_you, 0); }
        }
        d.feed(out);
    }
    d.check(0);
    assert_eq!((d.rings, d.notices), (1, 1));
}

#[test]
fn a_keyed_reply_hides_the_hint_until_the_deadline_even_without_a_poll() {
    for log in [false, true] {
        let mut d = Desk::open("input needed");
        let call = json!({"session_id":"session-10","tool_name":"AskUserQuestion","tool_use_id":"q"});
        d.hook("PreToolUse", call.clone());
        d.clock.advance(500);
        if log {
            let mut reply = call;
            reply["hook_event_name"] = "PostToolUse".into();
            let mut events = d.adapter.map_hook(reply.to_string().as_bytes(), &d.ctx).unwrap();
            let e = events.iter_mut().find(|e| e.request_id.is_some()).unwrap();
            e.source = busyholm_contracts::agent_event::EventSource::Log;
            e.kind = busyholm_contracts::agent_event::EventKind::Answered;
            d.deliver(vec![e.clone()]);
        } else {
            d.hook("PostToolUse", call);
        }
        quiet_until_scan(&mut d);
        // An unchanged record may describe a second request. No adapter event arrives.
        d.clock.advance(999);
        d.check(0);
        assert_eq!(d.collector.next_wake_ms(), 1);
        d.clock.advance(1);
        let out = d.collector.tick();
        assert!(out.iter().any(|item| matches!(item, CollectorOutput::Snapshot(s) if s.attention.needs_you == 1)));
        d.feed(out);
        d.check(1);
        assert!(d.collector.pending_alerts().alerts.is_empty());
        assert_eq!((d.rings, d.notices), (1, 1));
    }
}

#[test]
fn a_permission_without_an_id_does_not_flash_after_approval() {
    let mut d = Desk::open("permission prompt");
    d.reminder();
    assert!(d.collector.pending_alerts().alerts[0].request_id.is_none());
    d.clock.advance(500);
    d.hook("PostToolUse", json!({"tool_name":"Bash"}));
    quiet_until_scan(&mut d);
    d.write(10, "busy");
    d.poll();
    d.clock.advance(3000);
    d.check(0);
}

#[test]
fn a_helpers_reply_does_not_flash_on_the_parent() {
    let mut d = Desk::open("input needed");
    let helper = json!({"agent_id":"helper","tool_name":"AskUserQuestion","tool_use_id":"q"});
    d.hook("PreToolUse", helper.clone());
    d.clock.advance(500);
    d.hook("PostToolUse", helper);
    quiet_until_scan(&mut d);
    d.write(10, "idle");
    d.poll();
    d.clock.advance(3000);
    d.check(0);
}

#[test]
fn escape_hides_a_delayed_copy_of_the_old_wait() {
    let mut d = Desk::open("permission prompt");
    let path = d.root.join("sessions/10.json");
    let old = fs::read(&path).unwrap();
    d.reminder();
    d.clock.advance(500);
    d.write(10, "idle");
    d.poll();
    d.check(0);
    fs::write(path, old).unwrap();
    d.poll();
    quiet_until_scan(&mut d);
    d.write(10, "idle");
    d.poll();
    d.clock.advance(3000);
    d.check(0);
}

#[test]
fn a_hold_is_local_to_the_session_and_ends_at_restart_or_reconnect() {
    let mut d = Desk::new();
    d.write(10, "input needed");
    d.write(11, "permission prompt");
    d.start(Some(vec![process(10), process(11)]), true);
    d.check(2);
    for restart in [true, false] {
        let call = json!({"tool_name":"AskUserQuestion","tool_use_id":format!("q-{restart}")});
        d.hook("PreToolUse", call.clone());
        d.hook("PostToolUse", call);
        d.check(1);
        if restart {
            d.start(Some(vec![process(10), process(11)]), true);
        } else {
            d.collector.set_hooks(Tool::Claude, HooksStatus::Missing);
            d.check(0);
            d.collector.set_hooks(Tool::Claude, HooksStatus::Installed);
        }
        d.check(2);
    }
    assert_eq!((d.rings, d.notices), (2, 2));
}
