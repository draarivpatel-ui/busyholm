//! A request asked before Busyholm started: its hook went nowhere, and only the session registry still tells of it.
//! Words and order as the real Claude Code 2.1.358 writes them.
mod common;
use common::*;

use std::sync::Arc;

use busyholm_contracts::{common::{Confidence, NeedsYouReason, Tool}, snapshot::{AgentState, HooksStatus, SnapshotAgent}};
use collector::{Adapter, AdapterContext, AdapterRouter, Clock, Collector, CollectorOutput, EventBus, FakeClock, IdentityHasher, ServiceConfig, run_service};
use collector_claude::{ClaudeAdapter, ClaudeConfig};
use collector_claude::fsx::Fsx;
use collector_claude::process::ProcInfo;
use serde_json::{json, Value};

struct Run {
    scratch: Scratch,
    clock: Arc<FakeClock>,
    ctx: AdapterContext,
    adapter: ClaudeAdapter,
    collector: Collector,
    /// The alerts told live, as moments. One found at the start is told by an exact snapshot.
    told: usize,
}

impl Run {
    /// Busyholm runs with working hooks while a turn goes on.
    fn new() -> Run {
        let scratch = Scratch::new("asked-before-start");
        std::fs::create_dir_all(scratch.path().join("sessions")).unwrap();
        let clock = Arc::new(FakeClock::new(NOW));
        let ctx = AdapterContext { clock: clock.clone(), identities: IdentityHasher::new(collector::private_io::random().unwrap()) };
        let adapter = ClaudeAdapter::new(ClaudeConfig { root: scratch.path().into() }, Fsx::real());
        let collector = Collector::new(clock.clone(), 17);
        let mut run = Run { scratch, clock, ctx, adapter, collector, told: 0 };
        run.registry(json!({"status":"busy"}));
        // The turn before this one is over, and the transcript tells of both.
        let human = |id: &str, t: &str| json!({"type":"user","sessionId":"synthetic-session","origin":{"kind":"human"},"promptId":id,"timestamp":t});
        let answer = json!({"type":"assistant","sessionId":"synthetic-session","timestamp":"2026-10-12T12:01:20Z","message":{"stop_reason":"end_turn"}});
        let lines = [human("turn-0", "2026-10-12T12:01:10Z"), answer, human("turn-a", "2026-10-12T12:01:40Z")];
        let log = run.scratch.path().join("projects/synthetic");
        std::fs::create_dir_all(&log).unwrap();
        std::fs::write(log.join("synthetic-session.jsonl"), lines.map(|l| l.to_string() + "\n").concat()).unwrap();
        run.hook("UserPromptSubmit", json!({"prompt_id":"turn-a"}));
        run.clock.advance(3_000);
        run
    }
    fn registry(&self, status: Value) {
        let mut entry = json!({"pid":41001,"sessionId":"synthetic-session","startedAt":NOW,"procStart":"a","kind":"interactive","entrypoint":"cli","statusUpdatedAt":self.clock.now_ms()});
        entry.as_object_mut().unwrap().extend(status.as_object().unwrap().clone());
        std::fs::write(self.scratch.path().join("sessions/41001.json"), entry.to_string()).unwrap();
    }
    fn hook(&mut self, name: &str, mut body: Value) {
        body["hook_event_name"] = name.into();
        body["session_id"] = "synthetic-session".into();
        let events = self.adapter.map_hook(body.to_string().as_bytes(), &self.ctx).unwrap();
        self.take(events);
        self.clock.advance(100);
    }
    fn poll(&mut self) {
        let events = self.adapter.poll(&self.ctx).unwrap();
        self.take(events);
        self.collector.tick();
        self.clock.advance(1_000);
    }
    fn take(&mut self, events: Vec<busyholm_contracts::AgentEvent>) {
        for event in events {
            for out in self.collector.ingest(event).unwrap() {
                if let CollectorOutput::Moment(m) = out {
                    self.told += usize::from(serde_json::to_value(m.kind).unwrap() == "needs_you");
                }
            }
        }
    }
    /// Busyholm starts again `after_ms` later, with what it keeps on disk and the processes it sees.
    fn restart(&mut self, after_ms: u64, procs: Option<Vec<ProcInfo>>) {
        let (alerts, coverage) = (self.collector.pending_alerts(), self.collector.coverage_record());
        self.clock.advance(after_ms);
        self.adapter = ClaudeAdapter::new(ClaudeConfig { root: self.scratch.path().into() }, Fsx::real());
        self.collector = Collector::new(self.clock.clone(), 17);
        self.collector.restore_pending(alerts).unwrap();
        self.collector.restore_coverage(coverage).unwrap();
        if let Some(procs) = procs { self.adapter.core_mut().set_processes(procs); }
        self.collector.rebuild(self.adapter.rebuild(&self.ctx).unwrap()).unwrap();
        self.clock.advance(100);
        self.told = 0;
    }
    fn agent(&self) -> SnapshotAgent {
        self.collector.snapshot().agents[0].clone()
    }
}

fn claude(start: &str) -> Option<Vec<ProcInfo>> {
    Some(vec![ProcInfo { pid: 41001, start: start.into(), exe: "/usr/local/bin/claude".into() }])
}
fn waiting(words: &str) -> Value {
    json!({"status":"waiting","waitingFor":words})
}

#[test]
fn a_request_asked_before_the_start_is_shown_at_once_and_told_once() {
    for (words, reason) in [("permission prompt", NeedsYouReason::Permission), ("input needed", NeedsYouReason::Question)] {
        for after_ms in [500, 8_000, 3 * 3_600_000] {
            let mut run = Run::new();
            run.registry(waiting(words));
            run.restart(after_ms, claude("a"));
            let agent = run.agent();
            assert_eq!((agent.state, agent.reason), (AgentState::NeedsYou, Some(reason)), "{words}, {after_ms} ms before the start");
            assert_eq!(agent.confidence, Confidence::Exact, "an exact snapshot is what rings");
            // Claude Code's own reminder, which names every request a permission.
            run.hook("Notification", json!({"notification_type":"permission_prompt"}));
            run.poll();
            assert_eq!((run.agent().reason, run.told), (Some(reason), 0), "the reminder is no second request");
            run.registry(json!({"status":"busy"}));
            run.poll();
            assert_eq!(run.agent().state, AgentState::Working, "answered");
            run.hook("Stop", json!({"prompt_id":"turn-a"}));
            assert_eq!(run.agent().state, AgentState::YourTurn);
        }
    }
}

#[test]
fn escape_closes_it_too() {
    let mut run = Run::new();
    run.registry(waiting("permission prompt"));
    run.restart(8_000, claude("a"));
    run.registry(json!({"status":"idle"}));
    for _ in 0..6 { run.poll(); }
    assert_eq!(run.agent().state, AgentState::YourTurn);
}

#[test]
fn nothing_waits_for_a_long_tool_or_in_a_menu() {
    for status in [json!({"status":"busy"}), waiting("dialog open"), json!({"status":"waiting"})] {
        let mut run = Run::new();
        run.hook("PreToolUse", json!({"tool_name":"Bash","tool_use_id":"tool-a"}));
        run.registry(status.clone());
        run.restart(8_000, claude("a"));
        for _ in 0..30 {
            assert_ne!(run.agent().state, AgentState::NeedsYou, "{status}");
            run.poll();
        }
    }
}

#[test]
fn what_a_killed_claude_left_behind_is_no_request() {
    // Gone, its number given to another program, its number given to another Claude, and no process list at all.
    let other = Some(vec![ProcInfo { pid: 41001, start: "a".into(), exe: "/bin/zsh".into() }]);
    for (case, procs) in [("gone", Some(Vec::new())), ("other program", other), ("other start", claude("b")), ("unknown", None)] {
        let mut run = Run::new();
        run.registry(waiting("permission prompt"));
        run.restart(8_000, procs);
        assert!(run.collector.snapshot().agents.iter().all(|a| a.state != AgentState::NeedsYou), "{case}");
    }
}

#[test]
fn an_alert_told_before_the_restart_is_not_told_again() {
    let mut run = Run::new();
    run.hook("PreToolUse", json!({"tool_name":"AskUserQuestion","tool_use_id":"tool-a"}));
    run.registry(waiting("input needed"));
    let before = run.agent();
    assert_eq!(before.state, AgentState::NeedsYou);
    run.restart(8_000, claude("a"));
    let after = run.agent();
    assert_eq!((after.state, after.reason, after.request_id), (AgentState::NeedsYou, before.reason, before.request_id));
    assert_eq!(after.confidence, Confidence::Inferred, "a restored alert is shown without a sound");
    // Claude Code's own reminder of a question asked moments before the restart.
    run.hook("Notification", json!({"notification_type":"permission_prompt"}));
    let reminded = run.agent();
    assert_eq!((reminded.reason, reminded.confidence, run.told), (before.reason, Confidence::Inferred, 0));
}

#[test]
fn disconnected_hooks_raise_no_alert_at_the_start() {
    let mut run = Run::new();
    run.collector.set_hooks(busyholm_contracts::common::Tool::Claude, busyholm_contracts::snapshot::HooksStatus::Missing);
    run.registry(waiting("permission prompt"));
    run.restart(8_000, claude("a"));
    assert_ne!(run.agent().state, AgentState::NeedsYou);
}

#[test]
fn the_first_startup_snapshot_is_saved_before_it_is_announced() {
    let r=Run::new();
    r.registry(waiting("input needed"));
    let data=r.scratch.path().join("service");
    collector::private_io::private_dir(&data).unwrap();
    collector::private_io::atomic_json(&data.join("coverage.json"),&r.collector.coverage_record()).unwrap();
    collector::private_io::atomic_json(&data.join("pending-alerts.json"),&r.collector.pending_alerts()).unwrap();
    let mut announced=vec![];
    for _ in 0..2 {
        r.clock.advance(500);
        let ctx=AdapterContext {clock:r.clock.clone(),identities:r.ctx.identities.clone()};
        let mut router=AdapterRouter::new(ctx);
        let mut adapter=ClaudeAdapter::new(ClaudeConfig{root:r.scratch.path().into()},Fsx::real());
        adapter.core_mut().set_processes(claude("a").unwrap());
        router.register(Box::new(adapter)).unwrap();
        let router=Arc::new(router);
        let mut cfg=ServiceConfig::new(data.clone());
        cfg.router=Some(router.clone());
        let result=run_service(cfg,EventBus::bounded(32),r.clock.clone(),router,|out| {
            if let CollectorOutput::Snapshot(s)=out {
                let disk:Value=serde_json::from_slice(&std::fs::read(data.join("pending-alerts.json"))?).unwrap();
                announced.push((s.attention.needs_you,disk["alerts"].as_array().unwrap().len()));
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            Ok(())
        });
        assert_eq!(result.unwrap_err().kind(),std::io::ErrorKind::BrokenPipe);
    }
    assert!(announced.iter().all(|&(waiting,saved)| waiting as usize==saved),"{announced:?}");
}

#[test]
fn a_registry_wait_from_before_the_boot_does_not_count() {
    let mut results=vec![];
    for (index,now) in ["Tue Oct 13 12:01:41 2026","Tue Oct 13 12:01:40 2026"].into_iter().enumerate() {
        let r=Run::new();
        r.registry(json!({"status":"waiting","waitingFor":"permission prompt","procStart":"Mon Oct 12 12:01:40 2026"}));
        r.clock.advance(86_410_000);
        let data=r.scratch.path().join(format!("service-boot-{index}"));
        collector::private_io::private_dir(&data).unwrap();
        collector::private_io::atomic_json(&data.join("coverage.json"),&r.collector.coverage_record()).unwrap();
        let ctx=AdapterContext {clock:r.clock.clone(),identities:r.ctx.identities.clone()};
        let mut router=AdapterRouter::new(ctx);
        let mut adapter=ClaudeAdapter::new(ClaudeConfig{root:r.scratch.path().into()},Fsx::real());
        adapter.core_mut().set_processes(vec![ProcInfo{pid:41001,start:now.into(),exe:"/usr/local/bin/node".into()}]);
        router.register(Box::new(adapter)).unwrap();
        let router=Arc::new(router);
        let mut cfg=ServiceConfig::new(data);
        cfg.router=Some(router.clone());
        cfg.booted_at=Some(NOW+86_000_000);
        let bus=EventBus::bounded(32);
        bus.sender().shutdown().unwrap();
        let mut waiting=0;
        run_service(cfg,bus,r.clock.clone(),router,|out| {
            if let CollectorOutput::Snapshot(s)=out {waiting=waiting.max(s.attention.needs_you);}
            Ok(())
        }).unwrap();
        results.push(waiting);
    }
    assert_eq!(results,vec![0,0]);
}

fn first_delivery(what: &str, installed_before: bool) {
    let mut r = Run::new();
    r.collector = Collector::new(r.clock.clone(), 17);
    r.registry(waiting(what));
    r.clock.advance(1_000);
    r.adapter=ClaudeAdapter::new(ClaudeConfig {root:r.scratch.path().into()},Fsx::real());
    r.adapter.core_mut().set_processes(claude("a").unwrap());
    if installed_before { r.collector.set_hooks(Tool::Claude, HooksStatus::Installed); }
    r.collector.rebuild(r.adapter.rebuild(&r.ctx).unwrap()).unwrap();
    if !installed_before { r.collector.set_hooks(Tool::Claude, HooksStatus::Installed); }
    r.clock.advance(5_000);
    let before = r.agent().state;
    r.hook("Notification", json!({"notification_type":"permission_prompt"}));
    for _ in 0..10 { r.poll(); }
    assert_eq!((before,r.agent().state,r.collector.pending_alerts().alerts.len()),(AgentState::Starting,AgentState::NeedsYou,1),"{what} installed_before={installed_before}");
    assert_eq!(r.collector.coverage_record().entries.len(),1);
}

#[test]
fn the_first_live_reminder_of_a_startup_permission_is_not_lost() {
    first_delivery("permission prompt",true);
}
#[test]
fn the_first_live_reminder_of_a_startup_question_is_not_lost() {
    first_delivery("input needed",true);
}
#[test]
fn the_first_live_reminder_after_connecting_is_not_lost() {
    first_delivery("permission prompt",false);
}

#[test]
fn an_unrelated_tool_end_does_not_close_a_startup_file_wait() {
    let mut r=Run::new();
    r.hook("PreToolUse",json!({"tool_name":"Read","tool_use_id":"read"}));
    r.registry(waiting("permission prompt"));
    r.restart(1_000,claude("a"));
    r.hook("PostToolUse",json!({"tool_name":"Read","tool_use_id":"read"}));
    assert_eq!(r.agent().state,AgentState::NeedsYou);
    r.clock.advance(5_000);
    r.hook("Notification",json!({"notification_type":"permission_prompt"}));
    r.poll();
    assert_eq!(r.agent().state,AgentState::NeedsYou);
}

#[test]
fn a_tool_end_after_the_reminder_does_not_close_a_startup_file_wait() {
    let mut r=Run::new();
    r.hook("PreToolUse",json!({"tool_name":"WebFetch","tool_use_id":"fetch"}));
    r.registry(waiting("permission prompt"));
    r.restart(1_000,claude("a"));
    r.clock.advance(5_000);
    r.hook("Notification",json!({"notification_type":"permission_prompt"}));
    r.hook("PostToolUse",json!({"tool_name":"WebFetch","tool_use_id":"fetch"}));
    for _ in 0..60 { r.poll(); }
    assert_eq!(r.agent().state,AgentState::NeedsYou);
    assert_eq!(r.collector.pending_alerts().alerts.len(),1);
}

#[test]
fn a_keyed_question_still_needs_its_own_answer_after_a_restart() {
    let mut r=Run::new();
    r.hook("PreToolUse",json!({"tool_name":"AskUserQuestion","tool_use_id":"question"}));
    r.registry(waiting("input needed"));
    r.restart(500,claude("a"));
    r.hook("PostToolUse",json!({"tool_name":"Read","tool_use_id":"other"}));
    assert_eq!(r.agent().state,AgentState::NeedsYou);
    r.hook("PostToolUse",json!({"tool_name":"AskUserQuestion","tool_use_id":"question"}));
    assert_eq!(r.agent().state,AgentState::Working);
}

/// Control of the fault hunt: three ordinary starts. The first delivery is exact, what a restart
/// restores is inferred and silent, and the one reminder of the still open wait adds no moment.
#[test]
fn the_first_start_is_exact_and_later_starts_inferred() {
    let mut r = Run::new();
    r.registry(waiting("input needed"));
    r.restart(500, claude("a"));
    let mut seen = vec![(r.agent().state, r.agent().confidence)];
    for _ in 0..2 {
        r.restart(500, claude("a"));
        seen.push((r.agent().state, r.agent().confidence));
    }
    r.hook("Notification", json!({"notification_type":"permission_prompt"}));
    let extra = r.told;
    r.registry(json!({"status":"busy"}));
    r.poll();
    assert_eq!(seen, vec![
        (AgentState::NeedsYou, Confidence::Exact),
        (AgentState::NeedsYou, Confidence::Inferred),
        (AgentState::NeedsYou, Confidence::Inferred),
    ]);
    assert_eq!((extra, r.agent().state), (0, AgentState::Working));
}

/// Control of the fault hunt: two sessions wait in two files, one is answered and the other's
/// process goes away; the count of alerts falls one at a time.
#[test]
fn two_waiting_sessions_end_one_by_one() {
    let mut r = Run::new();
    r.registry(waiting("permission prompt"));
    let other = json!({"pid":41002,"sessionId":"worktree-session","startedAt":NOW,"procStart":"b","kind":"interactive","entrypoint":"cli","cwd":"/tmp/project/worktree","statusUpdatedAt":r.clock.now_ms(),"status":"waiting","waitingFor":"input needed"});
    std::fs::write(r.scratch.path().join("sessions/41002.json"), other.to_string()).unwrap();
    let mut procs = claude("a").unwrap();
    procs.push(ProcInfo { pid: 41002, start: "b".into(), exe: "/usr/local/bin/claude".into() });
    r.restart(500, Some(procs));
    let count = |r: &Run| r.collector.pending_alerts().alerts.len();
    let both = count(&r);
    r.registry(json!({"status":"busy"}));
    r.poll();
    let one = count(&r);
    r.adapter.core_mut().set_processes(claude("a").unwrap());
    for _ in 0..8 { r.poll(); }
    assert_eq!((both, one, count(&r)), (2, 1, 0));
}

/// Control of the fault hunt: a question, a plan and a plain permission are three different
/// requests, each told once, each with its own reason.
#[test]
fn a_question_a_plan_and_a_permission_are_told_once_each() {
    let mut r = Run::new();
    let mut causes = vec![];
    for (tool, id) in [("AskUserQuestion", "ask"), ("ExitPlanMode", "plan"), ("Bash", "run")] {
        r.hook("PreToolUse", json!({"tool_name":tool,"tool_use_id":id}));
        r.hook("PermissionRequest", json!({"tool_name":tool}));
        r.clock.advance(6_000);
        r.hook("Notification", json!({"notification_type":"permission_prompt"}));
        causes.push(r.agent().reason);
        r.hook("PostToolUse", json!({"tool_name":tool,"tool_use_id":id}));
    }
    assert_eq!(causes, vec![Some(NeedsYouReason::Question), Some(NeedsYouReason::Permission), Some(NeedsYouReason::Permission)]);
    assert_eq!((r.told, r.agent().state), (3, AgentState::Working));
}

/// What a parallel tool leaves in the transcript: a tool_result stamped after the wait began.
fn append_lines(r: &Run, lines: &[Value]) {
    let log = r.scratch.path().join("projects/synthetic/synthetic-session.jsonl");
    let mut text = std::fs::read_to_string(&log).unwrap();
    for line in lines { text.push_str(&(line.to_string() + "\n")); }
    std::fs::write(&log, text).unwrap();
}
fn tool_result(at: &str) -> Value {
    json!({"type":"user","sessionId":"synthetic-session","timestamp":at,"message":{"content":[{"type":"tool_result","tool_use_id":"parallel"}]}})
}
fn assistant_tool_call(at: &str) -> Value {
    json!({"type":"assistant","sessionId":"synthetic-session","timestamp":at,"message":{"content":[{"type":"tool_use","name":"Read"}]}})
}

/// A tool that finished after the wait began but before Busyholm started must not hide the wait:
/// the transcript line is older than the start, but it is not an answer to this request.
#[test]
fn a_tool_end_from_before_the_start_does_not_hide_the_file_wait() {
    for lines in [
        vec![tool_result("2026-10-12T12:01:44Z")],
        vec![assistant_tool_call("2026-10-12T12:01:44Z")],
    ] {
        let mut r = Run::new();
        r.registry(waiting("permission prompt"));
        append_lines(&r, &lines);
        r.restart(2_000, claude("a"));
        assert_eq!(r.agent().state, AgentState::NeedsYou, "{lines:?}");
        r.registry(json!({"status":"busy"}));
        r.poll();
        assert_eq!(r.agent().state, AgentState::Working, "answered in the terminal");
    }
}

/// The other direction: when the file no longer says waiting, the same transcript lines raise nothing.
#[test]
fn a_tool_end_from_before_the_start_without_a_wait_shows_nothing() {
    for lines in [
        vec![tool_result("2026-10-12T12:01:44Z")],
        vec![assistant_tool_call("2026-10-12T12:01:44Z")],
    ] {
        let mut r = Run::new();
        r.registry(json!({"status":"busy"}));
        append_lines(&r, &lines);
        r.restart(2_000, claude("a"));
        assert_ne!(r.agent().state, AgentState::NeedsYou, "{lines:?}");
    }
}

/// Escape and a quick new prompt: the file going busy for the new turn closes the wait of the old one,
/// even though the prompt hook itself was not an answer to it.
#[test]
fn escape_and_a_new_prompt_close_the_file_wait() {
    let mut r = Run::new();
    r.registry(waiting("permission prompt"));
    r.restart(500, claude("a"));
    assert_eq!(r.agent().state, AgentState::NeedsYou);
    r.registry(json!({"status":"idle"}));
    r.poll();
    assert_eq!(r.agent().state, AgentState::NeedsYou, "a second into the escape grace it still waits");
    r.hook("UserPromptSubmit", json!({"prompt_id":"turn-b"}));
    r.registry(json!({"status":"busy"}));
    for _ in 0..2 { r.poll(); }
    assert_ne!(r.agent().state, AgentState::NeedsYou, "the new turn is the answer to the wait of before");
}
