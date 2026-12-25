//! A rollout too old for the startup scan that gets new lines later (a resumed or long idle session) is followed
//! from now on: its history is not replayed as new work.
use std::{fs, io::Write, path::{Path, PathBuf}, sync::{Arc, atomic::{AtomicU64, Ordering}},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
use collector::{Adapter, AdapterContext, FakeClock, IdentityHasher};
use collector::contracts::{AgentEvent, agent_event::EventKind};
use collector_codex::{CodexAdapter, RolloutTailer};
use serde_json::{json, Value};

fn now_ms() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64 }
fn ctx() -> AdapterContext {
    AdapterContext { clock: Arc::new(FakeClock::new(now_ms())), identities: IdentityHasher::new([41; 32]) }
}
fn envelope(kind: &str, payload: Value, at: u64) -> Vec<u8> {
    serde_json::to_vec(&json!({"timestamp": at, "type": kind, "payload": payload})).unwrap()
}
fn turn(at: u64) -> [Vec<u8>; 2] {
    [envelope("event_msg", json!({"type":"task_started"}), at), envelope("event_msg", json!({"type":"task_complete"}), at)]
}
fn append(path: &Path, records: &[Vec<u8>]) {
    let mut file = fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
    for record in records { file.write_all(record).unwrap(); file.write_all(b"\n").unwrap(); }
    file.sync_all().unwrap();
}

// Inside the repository's target folder, as in fix_a_m4.rs: macOS temp dirs sit under /var, a symlink.
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("target/resumed-rollout-tests")
            .join(format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(&path).unwrap(); Self(path)
    }
}
impl Drop for Scratch { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

#[test]
fn an_old_rollout_that_wakes_up_reports_only_its_new_turn() {
    let scratch = Scratch::new(); let root = scratch.0.join("sessions");
    let date = root.join("2026/10/12"); fs::create_dir_all(&date).unwrap();
    let file = date.join("rollout-resumed.jsonl");
    let old = now_ms() - 2 * 3_600_000;
    let mut history = vec![envelope("session_meta", json!({"id":"SYNTHETIC-RESUMED-SESSION", "source":"cli"}), old)];
    for k in 0..3 { history.extend(turn(old + k * 60_000)); }
    append(&file, &history);
    fs::File::options().write(true).open(&file).unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3_600)).unwrap();

    let mut adapter = CodexAdapter::watch(&root).unwrap();
    assert!(adapter.rebuild(&ctx()).unwrap().is_empty(), "too old for the startup scan");
    append(&file, &turn(now_ms()));
    let start = Instant::now(); let mut seen: Vec<AgentEvent> = Vec::new();
    while start.elapsed() < Duration::from_secs(5) && !seen.iter().any(|e| e.kind == EventKind::TurnEnd) {
        seen.extend(adapter.poll(&ctx()).unwrap());
        std::thread::sleep(Duration::from_millis(20));
    }
    // let any late notice or backstop rescan run too
    std::thread::sleep(Duration::from_millis(2_200));
    seen.extend(adapter.poll(&ctx()).unwrap());
    let count = |kind: EventKind| seen.iter().filter(|e| e.kind == kind).count();
    assert_eq!((count(EventKind::TurnStart), count(EventKind::TurnEnd)), (1, 1), "only the new turn");
}

#[test]
fn a_new_rollout_already_past_the_backfill_window_is_read_from_its_start() {
    let scratch = Scratch::new(); let root = scratch.0.join("sessions");
    let date = root.join("2026/10/12"); fs::create_dir_all(&date).unwrap();
    let mut adapter = CodexAdapter::watch(&root).unwrap();
    assert!(adapter.rebuild(&ctx()).unwrap().is_empty(), "no sessions yet");
    // A session started after Busyholm, already over 64 KiB when first seen: its early turn and the open turn count.
    let now = now_ms();
    let mut records = vec![envelope("session_meta", json!({"id":"SYNTHETIC-NEW-SESSION", "source":"cli"}), now)];
    records.extend(turn(now));
    for _ in 0..80 { records.push(envelope("turn_context", json!({"pad": "x".repeat(1_000)}), now)); }
    records.push(envelope("event_msg", json!({"type":"task_started"}), now));
    // Written outside the watched folder and moved in, so the whole file is there before the first poll.
    let staging = scratch.0.join("rollout-new.jsonl"); append(&staging, &records);
    assert!(fs::metadata(&staging).unwrap().len() > 65_536);
    fs::rename(&staging, date.join("rollout-new.jsonl")).unwrap();
    let start = Instant::now(); let mut seen: Vec<AgentEvent> = Vec::new();
    while start.elapsed() < Duration::from_secs(5) && seen.iter().filter(|e| e.kind == EventKind::TurnStart).count() < 2 {
        seen.extend(adapter.poll(&ctx()).unwrap());
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(2_200));
    seen.extend(adapter.poll(&ctx()).unwrap());
    let count = |kind: EventKind| seen.iter().filter(|e| e.kind == kind).count();
    assert_eq!((count(EventKind::SessionStart), count(EventKind::TurnStart), count(EventKind::TurnEnd)), (1, 2, 1),
        "the whole new session, from its first line");
}

#[test]
fn old_completion_does_not_clear_a_live_permission_request() {
    let scratch = Scratch::new();
    let root = scratch.0.join("sessions");
    fs::create_dir_all(&root).unwrap();
    let ctx = ctx();
    let mut adapter = CodexAdapter::watch(&root).unwrap();
    assert!(adapter.rebuild(&ctx).unwrap().is_empty());

    // The hook arrives before the watcher catches up with the resumed file.
    adapter.map_hook(br#"{"hook_event_name":"PermissionRequest","session_id":"resumed","tool_name":"Bash"}"#, &ctx).unwrap();
    assert!(adapter.waiting());
    let old = ctx.now_ms() - 3_600_000;
    let file = root.join("rollout-resumed.jsonl");
    append(&file, &[
        envelope("session_meta", json!({"id":"resumed"}), old),
        envelope("event_msg", json!({"type":"task_complete"}), old),
        envelope("event_msg", json!({"type":"task_started"}), ctx.now_ms()),
    ]);
    let start = Instant::now();
    loop {
        let events = adapter.poll(&ctx).unwrap();
        assert!(!events.iter().any(|e| e.kind == EventKind::TurnEnd));
        if events.iter().any(|e| e.kind == EventKind::TurnStart) { break; }
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(adapter.waiting(), "the old turn cannot answer the current request");
    assert_eq!(adapter.all_gone(&ctx).len(), 1, "a process exit must still close the alert");
}

/// Old and new are told apart by the turn, because the clock can be set back while an agent works.
#[test]
fn only_the_end_of_its_own_turn_answers_a_permission_request() {
    // The request comes before the log says who the session is, here also a thread with a parent.
    end_of_own_turn(json!({"id":"resumed"}), "task_complete");
    end_of_own_turn(json!({"id":"resumed","parent_thread_id":"parent"}), "turn_aborted");
}

fn end_of_own_turn(meta: Value, kind: &str) {
    let scratch = Scratch::new();
    let root = scratch.0.join("sessions");
    fs::create_dir_all(&root).unwrap();
    let ctx = ctx();
    let mut adapter = CodexAdapter::for_root(&root).unwrap();
    let file = root.join("rollout-resumed.jsonl");
    let mut tailer = RolloutTailer::new(&file).unwrap();
    // The same time for all: five minutes before the request.
    let event = |kind: &str, turn: &str| envelope("event_msg", json!({"type":kind,"turn_id":turn}), ctx.now_ms() - 300_000);
    let mut ends = |adapter: &mut CodexAdapter, records: &[Vec<u8>]| {
        append(&file, records);
        let events = tailer.poll(adapter, &ctx).unwrap();
        events.iter().filter(|e| matches!(e.kind, EventKind::TurnEnd | EventKind::TurnInterrupted)).count()
    };
    adapter.map_hook(br#"{"hook_event_name":"PermissionRequest","session_id":"resumed","turn_id":"new","tool_name":"Bash"}"#, &ctx).unwrap();
    assert!(adapter.waiting());
    let history = [envelope("session_meta", meta, ctx.now_ms()), event("task_started", "old"), event(kind, "old"), event("task_started", "new")];
    assert_eq!(ends(&mut adapter, &history), 1, "every ending is passed on");
    assert!(adapter.waiting(), "the old turn answered the request");
    assert_eq!(ends(&mut adapter, &[event(kind, "new")]), 1);
    assert!(!adapter.waiting(), "the request is over with its turn");
    // An older Codex names no turn. Then any ending counts.
    adapter.map_hook(br#"{"hook_event_name":"PermissionRequest","session_id":"resumed","tool_name":"Bash"}"#, &ctx).unwrap();
    assert_eq!(ends(&mut adapter, &[event("task_complete", "another")]), 1);
    assert!(!adapter.waiting());
}

#[test]
fn a_replacement_of_a_startup_rollout_does_not_replay_history() {
    let scratch = Scratch::new();
    let root = scratch.0.join("sessions");
    fs::create_dir_all(&root).unwrap();
    let ctx = ctx();
    let path = root.join("rollout-replaced.jsonl");
    let old = ctx.now_ms() - 3_600_000;
    let header = envelope("session_meta", json!({"id":"resumed"}), old);
    append(&path, &[header.clone()]);
    append(&path, &turn(old));
    let mut adapter = CodexAdapter::watch(&root).unwrap();
    let rebuilt = adapter.rebuild(&ctx).unwrap();
    assert_eq!(rebuilt.iter().filter(|e| e.kind == EventKind::TurnEnd).count(), 1);

    let replacement = scratch.0.join("replacement");
    append(&replacement, &[header]);
    append(&replacement, &turn(old));
    append(&replacement, &turn(ctx.now_ms()));
    fs::rename(replacement, path).unwrap();
    let start = Instant::now();
    let mut seen = Vec::new();
    while start.elapsed() < Duration::from_secs(5) && !seen.iter().any(|e: &AgentEvent| e.kind == EventKind::TurnEnd) {
        seen.extend(adapter.poll(&ctx).unwrap());
        std::thread::sleep(Duration::from_millis(20));
    }
    let ends: Vec<_> = seen.iter().filter(|e| e.kind == EventKind::TurnEnd).map(|e| e.et).collect();
    assert_eq!(ends, [Some(ctx.now_ms())]);
}
