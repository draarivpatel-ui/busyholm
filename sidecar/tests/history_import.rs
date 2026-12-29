//! The opt-in history import, on invented logs only: what it counts, what it never opens or keeps, and that it counts once.
use collector::contracts::{common::Tool, ledger::LedgerDays, Ledger, Validate};
use collector::ledger::{Calendar, FixedCalendar};
use collector::{Clock, CollectorOutput, EventBus, FakeClock};
use collector_claude::fsx::{is_never_open, Fsx, Spy};
use sidecar::{history::read, Roots};
use std::{fs, io::Write, path::{Path, PathBuf}, sync::{atomic::{AtomicBool, AtomicU32, Ordering}, Arc}, time::Duration};

const CANARY: &str = "BHCANARY_history_import";
const UNTIL: &str = "2026-10-12";

struct Home(PathBuf);
impl Drop for Home {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}
impl Home {
    fn new(name: &str) -> Home {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("bh-history-{}-{}-{name}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        fs::create_dir_all(&dir).unwrap();
        Home(dir.canonicalize().unwrap())
    }
    fn roots(&self) -> Roots {
        Roots { claude: Some(self.0.join("claude")), codex_sessions: Some(self.0.join("codex/sessions")), opencode: None }
    }
    fn write(&self, path: &str, lines: &[String]) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    }
    fn read(&self) -> LedgerDays { self.read_with(&Fsx::real(), 0) }
    fn read_with(&self, fsx: &Fsx, offset: i32) -> LedgerDays {
        read(fsx, &self.roots(), Arc::new(FixedCalendar(offset)), UNTIL, &AtomicBool::new(false), Duration::ZERO, &mut |_, _| {}).unwrap().0
    }
}

fn user(at: &str) -> String {
    format!(r#"{{"type":"user","timestamp":"{at}","sessionId":"{CANARY}","cwd":"/{CANARY}","gitBranch":"{CANARY}","message":{{"role":"user","content":"{CANARY} \ud83c"}}}}"#)
}
fn answer(at: &str, id: &str, stop: &str) -> String {
    format!(r#"{{"type":"assistant","timestamp":"{at}","sessionId":"{CANARY}","message":{{"id":"{id}","stop_reason":{stop},"content":[{{"type":"text","text":"{CANARY}"}}]}}}}"#)
}
fn tool(at: &str) -> String {
    format!(r#"{{"type":"user","timestamp":"{at}","message":{{"content":[{{"type":"tool_result","content":"{CANARY}"}}]}},"toolUseResult":{{"stdout":"{CANARY}"}}}}"#)
}
fn codex(at: &str, ty: &str, turn: &str) -> String {
    format!(r#"{{"timestamp":"{at}","type":"event_msg","payload":{{"type":"{ty}","turn_id":"{turn}","last_agent_message":"{CANARY}"}}}}"#)
}
fn header(at: &str, parent: &str) -> String {
    format!(r#"{{"timestamp":"{at}","type":"session_meta","payload":{{"id":"{CANARY}","cwd":"/{CANARY}","instructions":"{CANARY}"{parent}}}}}"#)
}
const END: &str = r#""end_turn""#;

/// A session of ten minutes on the 10th: two turns, one in three lines.
fn session() -> Vec<String> {
    vec![
        user("2026-10-10T10:00:00.000Z"),
        answer("2026-10-10T10:01:00.000Z", "m1", r#""tool_use""#),
        tool("2026-10-10T10:04:00.000Z"),
        answer("2026-10-10T10:05:00.000Z", "m2", END),
        answer("2026-10-10T10:05:00.100Z", "m2", END),
        user("2026-10-10T11:00:00.000Z"),
        answer("2026-10-10T11:05:00.000Z", "m3", r#""max_tokens""#),
    ]
}
fn numbers(days: &LedgerDays, day: &str, tool: Tool) -> [u32; 5] {
    let c = &days[day][&tool];
    [c.turns, c.interrupted_turns, c.sessions, c.working_seconds, c.subagent_turns]
}

#[test]
fn both_agents_are_counted_as_the_island_counts_live() {
    let h = Home::new("both");
    h.write("claude/projects/-invented/one.jsonl", &session());
    h.write("claude/projects/-invented/one/subagents/agent-a.jsonl", &[user("2026-10-10T10:01:00.000Z"), answer("2026-10-10T10:03:00.000Z", "s1", END)]);
    // Beside the first: the wall time of a tool is counted once.
    h.write("claude/projects/-other/two.jsonl", &[user("2026-10-10T10:03:00.000Z"), answer("2026-10-10T10:07:00.000Z", "o1", END)]);
    h.write("codex/sessions/2026/10/11/rollout-1.jsonl", &[
        header("2026-10-11T09:00:00.000Z", ""),
        codex("2026-10-11T09:00:00.000Z", "task_started", "t1"),
        codex("2026-10-11T09:02:00.000Z", "token_count", ""),
        codex("2026-10-11T09:10:00.000Z", "task_complete", "t1"),
        codex("2026-10-11T09:20:00.000Z", "task_started", "t2"),
        codex("2026-10-11T09:21:00.000Z", "turn_aborted", "t2"),
    ]);
    h.write("codex/sessions/2026/10/11/rollout-2.jsonl", &[
        header("2026-10-11T09:01:00.000Z", r#","parent_thread_id":"p""#),
        codex("2026-10-11T09:01:00.000Z", "task_started", "s1"),
        codex("2026-10-11T09:05:00.000Z", "task_complete", "s1"),
    ]);
    let days = h.read();
    assert_eq!(numbers(&days, "2026-10-10", Tool::Claude), [3, 0, 2, 12 * 60, 1]);
    assert_eq!(numbers(&days, "2026-10-11", Tool::Codex), [1, 1, 1, 11 * 60, 1]);
    assert_eq!(days.len(), 2);
}

#[test]
fn copies_of_a_session_silence_and_other_days_are_not_counted() {
    let h = Home::new("copies");
    let mut resumed = session();
    resumed.push(user("2026-10-10T12:00:00.000Z"));
    // Half an hour without a sign of life, then the end: a sleeping Mac did not work.
    resumed.push(answer("2026-10-10T12:30:00.000Z", "m4", END));
    h.write("claude/projects/-invented/one.jsonl", &session());
    h.write("claude/projects/-invented/resumed.jsonl", &resumed);
    // A fork writes the old turns again, with their ids and a new time.
    let old = [header("2026-10-09T09:00:00.000Z", ""), codex("2026-10-09T09:00:00.000Z", "task_started", "t1"), codex("2026-10-09T09:01:00.000Z", "task_complete", "t1")];
    let fork = [header("2026-10-11T09:00:00.000Z", ""), old[0].clone(), codex("2026-10-11T09:00:00.001Z", "task_started", "t1"), codex("2026-10-11T09:00:00.002Z", "task_complete", "t1")];
    h.write("codex/sessions/2026/10/09/rollout-old.jsonl", &old);
    h.write("codex/sessions/2026/10/11/rollout-fork.jsonl", &fork);
    // The day before the 30 days, and the first day the island counts itself.
    h.write("claude/projects/-invented/edge.jsonl", &[
        user("2026-09-11T23:50:00.000Z"), answer("2026-09-11T23:59:00.000Z", "e1", END),
        user("2026-09-12T00:00:00.000Z"), answer("2026-09-12T00:01:00.000Z", "e2", END),
        user("2026-10-11T23:55:00.000Z"), answer("2026-10-12T00:05:00.000Z", "e3", END),
    ]);
    let days = h.read();
    assert_eq!(numbers(&days, "2026-10-10", Tool::Claude), [3, 0, 1, 600, 0]);
    assert_eq!(days.keys().collect::<Vec<_>>(), ["2026-09-12", "2026-10-09", "2026-10-10", "2026-10-11"]);
    assert_eq!(numbers(&days, "2026-09-12", Tool::Claude), [1, 0, 0, 60, 0]);
    assert_eq!(numbers(&days, "2026-10-11", Tool::Claude), [0, 0, 0, 300, 0]);
    assert!(!days["2026-10-11"].contains_key(&Tool::Codex));
    // The user's own days, not those of UTC.
    assert!(!h.read_with(&Fsx::real(), -6 * 3600).contains_key("2026-09-12"));
}

#[test]
fn broken_huge_foreign_and_empty_files_and_missing_folders_do_no_harm() {
    let h = Home::new("broken");
    assert!(h.read().is_empty(), "no agent was ever here");
    let mut mixed = vec!["{".into(), "null".into(), "[]".into(), "\u{0}\u{1}".into(), r#"{"type":"user","timestamp":5}"#.into(), answer("yesterday", "x", END), answer("9999-99-99T00:00:00.000Z", "x", END)];
    mixed.extend(session());
    // A line without an end, over the limit for one line, and then the rest of the session.
    mixed.insert(9, format!(r#"{{"type":"assistant","timestamp":"2026-10-10T10:02:00.000Z","message":{{"content":"{}"}}}}"#, "x".repeat(3 << 20)));
    h.write("claude/projects/-invented/mixed.jsonl", &mixed);
    h.write("claude/projects/-invented/empty.jsonl", &[]);
    fs::write(h.0.join("claude/projects/-invented/half.jsonl"), answer("2026-10-10T10:00:00.000Z", "never", END)).unwrap();
    fs::write(h.0.join("claude/projects/-invented/foreign.jsonl"), [0xff, 0xfe, 0x00, b'\n'].repeat(1000)).unwrap();
    fs::create_dir_all(h.0.join("claude/projects/-invented/folder.jsonl")).unwrap();
    h.write("codex/sessions/2026/10/10/rollout-no-header.jsonl", &[codex("2026-10-10T09:10:00.000Z", "task_complete", "t")]);
    h.write("codex/sessions/2026/10/10/notes.jsonl", &[header("2026-10-10T09:00:00.000Z", ""), codex("2026-10-10T09:10:00.000Z", "task_complete", "t")]);
    h.write("codex/sessions/not-a-year/rollout-x.jsonl", &[header("2026-10-10T09:00:00.000Z", ""), codex("2026-10-10T09:10:00.000Z", "task_complete", "t")]);
    let days = h.read();
    assert_eq!(numbers(&days, "2026-10-10", Tool::Claude), [2, 0, 1, 600, 0]);
    assert_eq!(days["2026-10-10"].len(), 1);
}

fn tree(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>, std::time::SystemTime)>) {
    for e in fs::read_dir(dir).unwrap().flatten() {
        let m = e.metadata().unwrap();
        if m.is_dir() { tree(&e.path(), out); continue; }
        let holds = if m.is_symlink() { Vec::new() } else { fs::read(e.path()).unwrap() };
        out.push((e.path(), holds, m.modified().unwrap()));
    }
    out.sort();
}

#[test]
fn it_opens_only_transcripts_and_rollouts_and_changes_nothing() {
    let h = Home::new("closed");
    h.write("claude/projects/-invented/one.jsonl", &session());
    h.write("codex/sessions/2026/10/11/rollout-1.jsonl", &[header("2026-10-11T09:00:00.000Z", ""), codex("2026-10-11T09:10:00.000Z", "task_complete", "t")]);
    let closed = ["claude/.credentials.json", "claude/history.jsonl", "claude/settings.json", "claude/projects/-invented/history.jsonl", "claude/projects/-invented/one/tool-results/x.jsonl",
        "claude/projects/-invented/memory/note.md", "codex/auth.json", "codex/history.jsonl", "codex/logs_2.sqlite", "codex/queue_1.sqlite", "codex/config.toml", "codex/sessions/2026/10/11/auth.json"];
    for f in closed { h.write(f, &session()); }
    #[cfg(unix)]
    {
        h.write("elsewhere/secret.jsonl", &session());
        std::os::unix::fs::symlink(h.0.join("elsewhere/secret.jsonl"), h.0.join("claude/projects/-invented/link.jsonl")).unwrap();
        std::os::unix::fs::symlink(h.0.join("elsewhere"), h.0.join("claude/projects/linked")).unwrap();
    }
    let (mut before, mut after) = (Vec::new(), Vec::new());
    tree(&h.0, &mut before);
    let (fsx, spy): (Fsx, Spy) = Fsx::with_spy();
    let days = h.read_with(&fsx, 0);
    tree(&h.0, &mut after);
    assert!(before == after, "the folders of the agents are only read");
    assert_eq!(numbers(&days, "2026-10-10", Tool::Claude)[0], 2, "the links and the closed files were not counted");
    for path in spy.paths() {
        assert!(!is_never_open(&path), "tried {path:?}");
        let file = path.extension().is_some();
        assert!(!file || path.ends_with("one.jsonl") || path.ends_with("rollout-1.jsonl"), "touched {path:?}");
    }
}

#[test]
fn a_subagents_copies_do_not_take_the_turns_of_the_session() {
    let h = Home::new("aside");
    let main: Vec<String> = (0..3).flat_map(|i| [user(&format!("2026-10-10T1{i}:00:00.000Z")), answer(&format!("2026-10-10T1{i}:05:00.000Z"), &format!("m{i}"), END)]).collect();
    let mut copy = main.clone();
    copy.extend([user("2026-10-10T13:00:00.000Z"), answer("2026-10-10T13:01:00.000Z", "own", END)]);
    h.write("claude/projects/-invented/s1.jsonl", &main);
    // Its folder comes before `s1.jsonl` in every listing.
    h.write("claude/projects/-invented/s1/subagents/agent-aside.jsonl", &copy);
    assert_eq!(numbers(&h.read(), "2026-10-10", Tool::Claude), [3, 0, 1, 900, 1]);
}

#[test]
fn a_codex_fork_does_not_take_the_turns_of_its_origin_in_either_file_order() {
    for fork_first in [false, true] {
        let h = Home::new(if fork_first { "fork-first" } else { "fork-second" });
        let turn = |n: u32, id: &str| [codex(&format!("2026-10-11T09:{n:02}:00.000Z"), "task_started", id), codex(&format!("2026-10-11T09:{:02}:00.000Z", n + 1), "task_complete", id)];
        let origin: Vec<String> = [header("2026-10-11T09:00:00.000Z", "")].into_iter().chain(turn(1, "t1")).chain(turn(3, "t2")).collect();
        let mut fork = vec![header("2026-10-11T09:10:00.000Z", r#","parent_thread_id":"p""#)];
        fork.extend(origin.iter().cloned().chain(turn(11, "own")));
        // A clock that went backwards, a restored copy or a noncanonical name can put the fork first.
        let (fork_name, origin_name) = if fork_first { ("rollout-a-fork.jsonl", "rollout-z-origin.jsonl") } else { ("rollout-z-fork.jsonl", "rollout-a-origin.jsonl") };
        h.write(&format!("codex/sessions/2026/10/11/{fork_name}"), &fork);
        h.write(&format!("codex/sessions/2026/10/11/{origin_name}"), &origin);
        let [turns, _, _, _, sub] = numbers(&h.read(), "2026-10-11", Tool::Codex);
        assert_eq!((turns, sub), (2, 1), "fork_first={fork_first}");
    }
}

fn shuffled<T: Clone>(items: &[T], seed: u32) -> Vec<T> {
    let mut out = items.to_vec();
    let mut state = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    for i in (1..out.len()).rev() {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let j = (state as usize) % (i + 1);
        out.swap(i, j);
    }
    out
}

#[test]
fn seeded_codex_logs_count_once_in_any_file_order() {
    let turn = |hour: u32, minute: u32, id: &str| [
        codex(&format!("2026-10-11T{hour:02}:{minute:02}:00.000Z"), "task_started", id),
        codex(&format!("2026-10-11T{hour:02}:{:02}:00.000Z", minute + 1), "token_count", ""),
        codex(&format!("2026-10-11T{hour:02}:{:02}:00.000Z", minute + 3), "task_complete", id),
    ];
    let origin: Vec<String> = [header("2026-10-11T09:00:00.000Z", "")].into_iter().chain(turn(9, 1, "cx1")).chain(turn(9, 6, "cx2")).collect();
    let independent: Vec<String> = [header("2026-10-11T10:00:00.000Z", "")].into_iter().chain(turn(10, 1, "cx4")).collect();
    let mut fork = vec![header("2026-10-11T09:10:00.000Z", r#","parent_thread_id":"p""#)];
    fork.extend(origin.iter().cloned().chain(turn(9, 20, "cx3")));
    let main: Vec<String> = (0..2).flat_map(|i| [user(&format!("2026-10-10T1{i}:00:00.000Z")), answer(&format!("2026-10-10T1{i}:05:00.000Z"), &format!("cm{i}"), END)]).collect();
    let mut aside = main.clone();
    aside.extend([user("2026-10-10T13:00:00.000Z"), answer("2026-10-10T13:01:00.000Z", "cown", END)]);

    let pieces = [("origin", origin), ("fork", fork), ("independent", independent)];
    let write_home = |name: String, order: &[(&str, Vec<String>)]| {
        let h = Home::new(&name);
        h.write("claude/projects/-invented/s1.jsonl", &main);
        h.write("claude/projects/-invented/s1/subagents/agent-copy.jsonl", &aside);
        for (place, (label, lines)) in order.iter().enumerate() {
            h.write(&format!("codex/sessions/2026/10/11/rollout-{place:02}-{label}.jsonl"), lines);
        }
        h
    };
    let once = write_home("seed-once".into(), &pieces).read();
    let [turns, _, sessions, _, sub] = numbers(&once, "2026-10-11", Tool::Codex);
    assert_eq!((turns, sessions, sub), (3, 2, 1), "the corpus itself is not empty");

    for seed in 0..24 {
        let order = shuffled(&pieces, seed);
        let days = write_home(format!("seed-order-{seed}"), &order).read();
        assert_eq!(days, once, "order seed {seed}");
    }
    for seed in 24..48 {
        let twice: Vec<_> = pieces.iter().chain(pieces.iter()).cloned().collect();
        let order = shuffled(&twice, seed);
        let days = write_home(format!("seed-twice-{seed}"), &order).read();
        assert_eq!(days, once, "twice seed {seed}");
    }
}

#[test]
fn a_file_that_cannot_be_read_is_counted_and_the_rest_stays() {
    let h = Home::new("unread");
    for n in ["a", "b", "c"] { h.write(&format!("claude/projects/-invented/{n}.jsonl"), &[user("2026-10-10T10:00:00.000Z"), answer("2026-10-10T10:05:00.000Z", n, END)]); }
    let gone = h.0.join("claude/projects/-invented/b.jsonl");
    let (days, unread) = read(&Fsx::real(), &h.roots(), Arc::new(FixedCalendar(0)), UNTIL, &AtomicBool::new(false), Duration::ZERO, &mut |done, _| {
        if done == 1 { fs::remove_file(&gone).unwrap(); }
    }).unwrap();
    assert_eq!((numbers(&days, "2026-10-10", Tool::Claude)[0], unread), (2, 1));
}

#[test]
fn it_stops_when_asked() {
    let h = Home::new("stop");
    for i in 0..20 { h.write(&format!("claude/projects/-invented/{i}.jsonl"), &session()); }
    let (stop, mut seen) = (AtomicBool::new(false), 0);
    let days = read(&Fsx::real(), &h.roots(), Arc::new(FixedCalendar(0)), UNTIL, &stop, Duration::ZERO, &mut |done, total| {
        assert_eq!(total, 20);
        seen = done;
        if done == 3 { stop.store(true, Ordering::Relaxed); }
    });
    assert!(days.is_none());
    assert_eq!(seen, 3);
}

/// Runs the real service in `data`; `while_it_runs` gets its input side. Gives every value it sent out as text.
fn service(data: &Path, clock: Arc<FakeClock>, while_it_runs: impl FnOnce(&collector::EventSender)) -> String {
    let bus = EventBus::bounded(64);
    let sender = bus.sender();
    let mut said = String::new();
    std::thread::scope(|s| {
        let run = s.spawn(|| {
            let mut out = String::new();
            sidecar::run(data.to_path_buf(), 7, &Roots::default(), clock, bus, |o: CollectorOutput| { out += &serde_json::to_string(&o).unwrap(); Ok(()) }).unwrap();
            out
        });
        while_it_runs(&sender);
        sender.shutdown().unwrap();
        said = run.join().unwrap();
    });
    said
}
fn ledger(data: &Path) -> Ledger { serde_json::from_slice(&fs::read(data.join("ledger.json")).unwrap()).unwrap() }

#[test]
fn the_counts_are_saved_once_and_nothing_else_of_the_logs_is_kept() {
    let h = Home::new("once");
    h.write("claude/projects/-invented/one.jsonl", &session());
    let days = h.read();
    let data = h.0.join("data");
    let noon = 1_791_806_400_000; // 2026-10-12
    let clock = Arc::new(FakeClock::new(noon));
    let today = collector::ledger::LocalCalendar.day(clock.now_ms());
    let mut at_once = false;
    let said = service(&data, clock.clone(), |s| {
        s.history(days.clone()).unwrap();
        // On disk at once, not when the app quits or the next flush is due.
        let saved = || fs::read_to_string(data.join("ledger.json")).is_ok_and(|l| l.contains("imported_at"));
        for _ in 0..500 { if saved() { break; } std::thread::sleep(Duration::from_millis(10)); }
        at_once = saved();
    });
    assert!(at_once, "still not saved after five seconds");
    let first = ledger(&data);
    first.validate().unwrap();
    let import = first.backfill.clone().unwrap();
    assert_eq!(import.days, days);
    assert_eq!(FixedCalendar(0).day(import.imported_at), today, "the local day, whatever the time zone");

    // A second import, a restart in between, more history than before: the first one stays.
    let mut more = days.clone();
    more.insert("2026-10-01".into(), days["2026-10-10"].clone());
    service(&data, clock, |s| { s.history(more.clone()).unwrap(); s.history(more).unwrap(); });
    assert_eq!(ledger(&data).backfill.unwrap(), import);

    let mut files = Vec::new();
    tree(&data, &mut files);
    for (path, bytes, _) in files {
        assert!(!path.to_string_lossy().contains(CANARY) && !String::from_utf8_lossy(&bytes).contains(CANARY), "{path:?}");
        assert!(!String::from_utf8_lossy(&bytes).contains("invented"), "{path:?}");
    }
    assert!(!said.contains(CANARY) && !said.contains("invented"));
}

#[test]
fn a_day_counted_live_and_today_are_never_imported() {
    let noon = 1_791_806_400_000;
    let clock = Arc::new(FakeClock::new(noon));
    let mut core = collector::Collector::with_calendar(clock, 7, Arc::new(FixedCalendar(0)));
    let day = |turns: u32| serde_json::json!({ "claude": { "turns": turns, "interrupted_turns": 0, "sessions": 1, "working_seconds": 60, "needs_you": 0, "errors": 0, "recovered": 0, "limit_hits": 0, "subagent_turns": 0 } });
    let days = |of: &[&str]| -> LedgerDays { serde_json::from_value(of.iter().map(|d| (d.to_string(), day(5))).collect::<serde_json::Map<_, _>>().into()).unwrap() };
    let mut old = core.ledger().clone();
    old.days = days(&["2026-10-08", "2026-10-10"]);
    core.load_ledger(old.clone()).unwrap();
    assert!(!core.import_history(days(&["2026-10-08", "2026-10-09", "2026-10-12", "2026-10-13"])), "a gap after the first live day is not history either");
    assert_eq!(*core.ledger(), old);
    assert!(core.import_history(days(&["2026-10-06", "2026-10-07", "2026-10-08", "2026-10-12"])));
    assert_eq!(core.ledger().backfill.as_ref().unwrap().days, days(&["2026-10-06", "2026-10-07"]));
    assert_eq!(core.ledger().days, old.days);
}

#[test]
fn a_clock_behind_the_counted_days_cannot_write_the_import_into_their_past() {
    let noon = 1_791_806_400_000; // 2026-10-12
    let clock = Arc::new(FakeClock::new(noon));
    clock.set_wall(noon - 3 * 86_400_000); // 2026-10-09, behind the counted 10th
    let mut core = collector::Collector::with_calendar(clock, 7, Arc::new(FixedCalendar(0)));
    let day = serde_json::json!({ "claude": { "turns": 5, "interrupted_turns": 0, "sessions": 1, "working_seconds": 60, "needs_you": 0, "errors": 0, "recovered": 0, "limit_hits": 0, "subagent_turns": 0 } });
    let mut old = core.ledger().clone();
    old.founded_day = "2026-10-01".into();
    old.days = serde_json::from_value(serde_json::json!({ "2026-10-10": day.clone() })).unwrap();
    core.load_ledger(old).unwrap();
    let history: LedgerDays = serde_json::from_value(serde_json::json!({ "2026-10-05": day })).unwrap();
    assert!(core.import_history(history));
    let imported = core.ledger().backfill.as_ref().unwrap().imported_at;
    assert_eq!(FixedCalendar(0).day(imported), "2026-10-11", "after the counted 10th, never inside it");
}

#[test]
fn a_clock_behind_the_counted_days_at_year_end_stamps_the_next_year() {
    let noon = |day: &str| {
        day.parse::<jiff::civil::Date>().unwrap().at(12, 0, 0, 0)
            .to_zoned_datetime(jiff::tz::TimeZone::UTC).unwrap()
            .timestamp().as_millisecond() as u64
    };
    let clock = Arc::new(FakeClock::new(noon("2026-12-30")));
    let mut core = collector::Collector::with_calendar(clock, 7, Arc::new(FixedCalendar(0)));
    let day = serde_json::json!({ "claude": { "turns": 5, "interrupted_turns": 0, "sessions": 1, "working_seconds": 60, "needs_you": 0, "errors": 0, "recovered": 0, "limit_hits": 0, "subagent_turns": 0 } });
    let mut old = core.ledger().clone();
    old.founded_day = "2026-12-01".into();
    old.days = serde_json::from_value(serde_json::json!({ "2026-12-31": day.clone() })).unwrap();
    core.load_ledger(old).unwrap();
    let history: LedgerDays = serde_json::from_value(serde_json::json!({ "2026-12-15": day })).unwrap();
    assert!(core.import_history(history));
    let imported = core.ledger().backfill.as_ref().unwrap().imported_at;
    assert_eq!(FixedCalendar(0).day(imported), "2027-01-01", "the day after the counted 31st is in the next year");
}

#[test]
fn identical_logs_without_ids_are_counted_once() {
    let h = Home::new("without-ids");
    let claude_answer = |at: &str| format!(r#"{{"type":"assistant","timestamp":"{at}","sessionId":"{CANARY}","message":{{"stop_reason":{END},"content":[{{"type":"text","text":"{CANARY}"}}]}}}}"#);
    let claude = vec![user("2026-10-10T10:00:00.000Z"), claude_answer("2026-10-10T10:05:00.000Z")];
    h.write("claude/projects/-invented/no-ids-a.jsonl", &claude);
    h.write("claude/projects/-invented/no-ids-b.jsonl", &claude);

    let codex_header = |parent: &str| format!(r#"{{"timestamp":"2026-10-10T09:00:00.000Z","type":"session_meta","payload":{{"cwd":"/{CANARY}","instructions":"{CANARY}"{parent}}}}}"#);
    let codex_event = |at: &str, ty: &str| format!(r#"{{"timestamp":"{at}","type":"event_msg","payload":{{"type":"{ty}","last_agent_message":"{CANARY}"}}}}"#);
    let codex = vec![
        codex_header(""),
        codex_event("2026-10-10T09:00:00.000Z", "task_started"),
        codex_event("2026-10-10T09:05:00.000Z", "task_complete"),
    ];
    h.write("codex/sessions/2026/10/10/rollout-no-ids-a.jsonl", &codex);
    h.write("codex/sessions/2026/10/10/rollout-no-ids-b.jsonl", &codex);

    let days = h.read();
    assert_eq!(days.len(), 1);
    assert_eq!(numbers(&days, "2026-10-10", Tool::Claude), [1, 0, 1, 300, 0]);
    assert_eq!(numbers(&days, "2026-10-10", Tool::Codex), [1, 0, 1, 300, 0]);
}

/// Memory does not grow with the files: a line is dropped before the next one is read.
#[test]
fn a_large_file_is_read_in_blocks() {
    let h = Home::new("large");
    let path = h.0.join("claude/projects/-invented/large.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut f = std::io::BufWriter::new(fs::File::create(&path).unwrap());
    let filler = format!(r#"{{"type":"assistant","timestamp":"2026-10-10T10:00:30.000Z","message":{{"id":"w","content":"{}"}}}}"#, "y".repeat(100_000));
    for l in session() { writeln!(f, "{l}").unwrap(); }
    for _ in 0..400 { writeln!(f, "{filler}").unwrap(); }
    for (i, at) in ["2026-10-10T13:00:00.000Z", "2026-10-10T13:01:00.000Z"].iter().enumerate() { writeln!(f, "{}", if i == 0 { user(at) } else { answer(at, "last", END) }).unwrap(); }
    drop(f);
    assert_eq!(numbers(&h.read(), "2026-10-10", Tool::Claude), [3, 0, 1, 660, 0]);
}
