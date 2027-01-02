//! WP-11 glue: hook connect and disconnect commands, onboarding state, OS notifications decided
//! by `notify` (the popover is not always open), and the tray's needs-you count. The decisions live
//! in pure modules (`connect`, `notify`, `onboarding`); this file only wires them into the shell.
use super::{core, log};
use crate::connect::{self, Connector, Part};
use crate::notify::{Notice, Notifier, Prefs};
use crate::sound::{self, Bell, RingOutcome};
use busyholm_contracts::common::Privacy;
use busyholm_contracts::{Moment, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use tauri_plugin_notification::NotificationExt;

pub struct Wp11 {
    data_dir: PathBuf,
    connector: Mutex<Connector>,
    notifier: Mutex<Notifier>,
    announced_saved: Mutex<Vec<(String, String)>>,
    sound: Mutex<Bell>,
    started: Instant,
}

impl Wp11 {
    fn now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
}

fn state(app: &AppHandle) -> Option<tauri::State<'_, Wp11>> {
    app.try_state::<Wp11>()
}

/// Called once from setup.
pub fn setup(app: &AppHandle, data_dir: PathBuf, first_run_window: bool, hooks: crate::hooks_link::HooksLink) {
    let mut connector = connect::from_env(data_dir.clone(), hooks);
    if let Ok(true) = connector.refresh_shim() {
        log("shim_refreshed", json!({}));
    }
    // INT-2: tell the collector what the install manifest says, before and without waiting for it to start.
    connector.report_hooks();
    let mut notifier = Notifier::ordered();
    let (restored_announced, announced_missing) = read_announced_requests(&data_dir);
    notifier.restore_announced_with_missing(restored_announced.clone(), announced_missing);
    app.manage(Wp11 {
        data_dir: data_dir.clone(),
        connector: Mutex::new(connector),
        notifier: Mutex::new(notifier),
        announced_saved: Mutex::new(restored_announced),
        sound: Mutex::new(sound::system_bell(&data_dir)),
        started: Instant::now(),
    });
    // Reminders (re-notify after 5 minutes) need a clock; snapshots only arrive on change.
    let h = app.clone();
    std::thread::Builder::new()
        .name("bh-notify-tick".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_secs(5));
            let Some(st) = state(&h) else { continue };
            let prefs = Prefs::from(&core(&h).settings());
            let out = st.notifier.lock().unwrap().tick(st.now(), &prefs);
            deliver(&h, out);
        })
        .ok();
    if first_run_window && !crate::onboarding::is_done(&data_dir) {
        log("onboarding", json!({ "open": true }));
        core(app).open_surface("settings");
    }
}

// ------------------------------------------------------------------------------------------------
// Outlet hooks
// ------------------------------------------------------------------------------------------------

pub fn on_snapshot(app: &AppHandle, s: &Snapshot) {
    let Some(st) = state(app) else { return };
    let settings = core(app).settings();
    let prefs = Prefs::from(&settings);
    let out = st.notifier.lock().unwrap().on_snapshot_feed(s, st.now(), &prefs);
    persist_announced(&st);
    ring(st, &settings, out.rings.len());
    deliver(app, out.notices);
}

pub fn on_moment(app: &AppHandle, m: &Moment) {
    let Some(st) = state(app) else { return };
    let settings = core(app).settings();
    let prefs = Prefs::from(&settings);
    let out = st.notifier.lock().unwrap().on_moment_feed(m, st.now(), &prefs);
    persist_announced(&st);
    ring(st, &settings, out.rings.len());
    deliver(app, out.notices);
}

const ANNOUNCED_FILE_NAME: &str = "announced-requests.json";
const MAX_ANNOUNCED_FILE_ENTRIES: usize = 1024;
const MAX_ANNOUNCED_FILE_BYTES: usize = 256 * 1024;
static ANNOUNCED_WRITE: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AnnouncedRequest {
    agent: String,
    request_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AnnouncedRequestsFile {
    schema_version: u32,
    privacy: Privacy,
    saved_at: u64,
    announced: Vec<AnnouncedRequest>,
}

fn announced_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn announced_file_valid(file: &AnnouncedRequestsFile) -> bool {
    if file.schema_version != 1
        || file.privacy != Privacy::default()
        || !(946684800000..=4102444800000).contains(&file.saved_at)
        || file.announced.len() > MAX_ANNOUNCED_FILE_ENTRIES
    {
        return false;
    }
    let mut seen = BTreeSet::new();
    file.announced.iter().all(|r| announced_id(&r.agent) && announced_id(&r.request_id) && seen.insert((&r.agent, &r.request_id)))
}

fn read_announced_requests(data_dir: &Path) -> (Vec<(String, String)>, bool) {
    let path = data_dir.join(ANNOUNCED_FILE_NAME);
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Vec::new(), true),
        Err(_) => return (Vec::new(), false),
    };
    if !meta.file_type().is_file() || meta.len() > MAX_ANNOUNCED_FILE_BYTES as u64 {
        return (Vec::new(), false);
    }
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(_) => return (Vec::new(), false),
    };
    let file: AnnouncedRequestsFile = match serde_json::from_slice(&bytes) {
        Ok(file) => file,
        Err(_) => return (Vec::new(), false),
    };
    if !announced_file_valid(&file) {
        return (Vec::new(), false);
    }
    (file.announced.into_iter().map(|r| (r.agent, r.request_id)).collect(), false)
}

fn write_announced_requests(data_dir: &Path, entries: &[(String, String)]) -> Result<(), String> {
    let _guard = ANNOUNCED_WRITE.lock().unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let file = AnnouncedRequestsFile {
        schema_version: 1,
        privacy: Privacy::default(),
        saved_at: now,
        announced: entries.iter().map(|(agent, request_id)| AnnouncedRequest { agent: agent.clone(), request_id: request_id.clone() }).collect(),
    };
    let bytes = serde_json::to_vec(&file).map_err(|e| e.to_string())?;
    let path = data_dir.join(ANNOUNCED_FILE_NAME);
    let tmp = data_dir.join(format!(".announced-requests.json.tmp-{}", std::process::id()));
    let result = (|| -> Result<(), String> {
        let _ = std::fs::remove_file(&tmp);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut out = options.open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        out.write_all(&bytes).and_then(|_| out.sync_all()).map_err(|e| format!("{}: {e}", tmp.display()))?;
        drop(out);
        std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn persist_announced(st: &tauri::State<'_, Wp11>) {
    // The saved lock comes first, so of two callers the later write always has the newer list.
    let mut saved = st.announced_saved.lock().unwrap();
    let entries = st.notifier.lock().unwrap().announced_requests();
    if *saved == entries {
        return;
    }
    match write_announced_requests(&st.data_dir, &entries) {
        Ok(()) => *saved = entries,
        Err(e) => log("announced_requests_error", json!({ "error": e })),
    }
}

/// The sound decision uses the fresh settings and the local wall clock at this moment. Writing
/// the bell file, starting afplay and watching it happen on one small worker thread, never in the
/// collector or window path; while that thread is busy a later ring is dropped.
fn ring(st: tauri::State<'_, Wp11>, settings: &busyholm_contracts::Settings, rings: usize) {
    if rings == 0 {
        return;
    }
    let minute = sound::local_minute();
    let now = st.now();
    let r = st.sound.lock().unwrap().ring(rings, &settings.sound, minute, now);
    match r {
        Ok(RingOutcome::Played) => log("bell_sound", json!({ "played": true, "rings": rings })),
        Ok(why) => log("bell_sound", json!({ "played": false, "rings": rings, "why": format!("{:?}", why) })),
        Err(e) => log("bell_sound_error", json!({ "error": e })),
    }
}

/// Show notices as OS notifications. Skipped (but still counted as sent) while a Busyholm window
/// that lists the agents is focused, since the user is already looking at it.
fn deliver(app: &AppHandle, notices: Vec<Notice>) {
    if notices.is_empty() {
        return;
    }
    let looking = ["popover", "details"].iter().any(|l| app.get_webview_window(l).and_then(|w| w.is_focused().ok()).unwrap_or(false));
    for n in notices {
        log("notification", json!({ "kind": format!("{:?}", n.kind), "shown": !looking }));
        if looking {
            continue;
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
        core(app).apps.noticed(&n.title, &n.agent, now);
        #[cfg(windows)]
        crate::platform::name_notices_if_unknown(&app.config().identifier);
        if let Err(e) = app.notification().builder().title(&n.title).body(&n.body).show() {
            log("notification_error", json!({ "error": e.to_string() }));
            continue;
        }
        #[cfg(target_os = "macos")]
        listen_for_clicks(app);
    }
}

/// A click on a notice goes to the agent it is about. The notification library is ready for this shortly after it
/// has shown its first notice, on a thread of its own.
#[cfg(target_os = "macos")]
fn listen_for_clicks(app: &AppHandle) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static LISTENING: AtomicBool = AtomicBool::new(false);
    static TRYING: AtomicBool = AtomicBool::new(false);
    if LISTENING.load(Ordering::SeqCst) || TRYING.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        for wait in [200u64, 800, 3000] {
            std::thread::sleep(Duration::from_millis(wait));
            if LISTENING.load(Ordering::SeqCst) {
                break;
            }
            let h = app.clone();
            let _ = app.run_on_main_thread(move || {
                let target = h.clone();
                let on = crate::platform::on_notice_click(std::sync::Arc::new(move |title, delivered| {
                    let c = core(&target);
                    let found = c.apps.agent_of_notice(&title, delivered).is_some_and(|agent| c.go_to_agent(&agent));
                    if !found {
                        c.open_surface("details");
                    }
                }));
                LISTENING.store(on, Ordering::SeqCst);
            });
        }
        log("notice_clicks", json!({ "on": LISTENING.load(Ordering::SeqCst) }));
        TRYING.store(false, Ordering::SeqCst);
    });
}

/// SPEC 4.3: the tray turns to a flag with a count while an agent needs you.
/// The count in the menu bar is only drawn again when it changes; a snapshot comes with every step of an agent.
pub(super) fn tray_attention(app: &AppHandle, n: u8) {
    static SHOWN: Mutex<Option<u8>> = Mutex::new(None);
    let Some(tray) = app.tray_by_id("main") else { return };
    if SHOWN.lock().unwrap().replace(n) == Some(n) {
        return;
    }
    let tip = match n {
        0 => "Busyholm".to_string(),
        1 => "Busyholm: 1 agent needs you".to_string(),
        _ => format!("Busyholm: {n} agents need you"),
    };
    let _ = tray.set_tooltip(Some(&tip));
    #[cfg(target_os = "macos")]
    {
        let _ = tray.set_title(if n > 0 { Some(n.to_string()) } else { None });
    }
    let bytes: &[u8] = if n > 0 { include_bytes!("../../icons/tray-flag@2x.png") } else { include_bytes!("../../icons/tray@2x.png") };
    if let Ok(img) = tauri::image::Image::from_bytes(bytes) {
        if tray.set_icon(Some(img)).is_err() {
            // Not shown, so the next snapshot tries it again.
            *SHOWN.lock().unwrap() = None;
        }
        let _ = tray.set_icon_as_template(true);
    }
}

// ------------------------------------------------------------------------------------------------
// Commands (page to core)
// ------------------------------------------------------------------------------------------------

fn allow(window: &WebviewWindow, labels: &[&str]) -> Result<(), String> {
    if labels.contains(&window.label()) {
        Ok(())
    } else {
        Err("not allowed from this window".into())
    }
}

#[tauri::command]
pub fn bh_connect_status(window: WebviewWindow) -> Result<connect::Status, String> {
    allow(&window, &["settings", "popover", "details"])?;
    let st = state(window.app_handle()).ok_or("not ready")?;
    let r = st.connector.lock().unwrap().status();
    log("connect_status", json!({ "window": window.label(), "ok": r.is_ok() }));
    r
}

#[tauri::command]
pub fn bh_set_statusline_usage(window: WebviewWindow, enabled: bool) -> Result<bool, String> {
    allow(&window, &["settings"])?;
    let app = window.app_handle().clone();
    let st = state(&app).ok_or("not ready")?;
    crate::statusline::set_enabled(&st.data_dir, enabled)?;
    log("statusline_usage", json!({ "enabled": enabled }));
    if let Ok(s) = st.connector.lock().unwrap().status() {
        let _ = app.emit("bh:connect-status", &s);
    }
    Ok(enabled)
}

#[tauri::command]
pub fn bh_connect_preview(window: WebviewWindow, parts: Vec<Part>) -> Result<connect::Preview, String> {
    allow(&window, &["settings"])?;
    let st = state(window.app_handle()).ok_or("not ready")?;
    let r = st.connector.lock().unwrap().preview_connect(&parts);
    log("connect_preview", json!({ "parts": parts.len(), "ok": r.is_ok() }));
    r
}

#[tauri::command]
pub fn bh_disconnect_preview(window: WebviewWindow, parts: Vec<Part>) -> Result<connect::Preview, String> {
    allow(&window, &["settings"])?;
    let st = state(window.app_handle()).ok_or("not ready")?;
    let r = st.connector.lock().unwrap().preview_disconnect(&parts);
    log("disconnect_preview", json!({ "parts": parts.len(), "ok": r.is_ok() }));
    r
}

#[tauri::command]
pub fn bh_connect_apply(window: WebviewWindow, token: u64) -> Result<connect::Status, String> {
    allow(&window, &["settings"])?;
    let app = window.app_handle().clone();
    let st = state(&app).ok_or("not ready")?;
    let r = st.connector.lock().unwrap().apply(token);
    log("connect_apply", json!({ "ok": r.is_ok() }));
    if let Ok(s) = &r {
        let _ = app.emit("bh:connect-status", s);
    }
    r
}

pub(crate) fn run_delete_everything<FStop, FEmit, FExit>(
    connector: &Mutex<Connector>,
    notifier: &Mutex<Notifier>,
    token: u64,
    stop_collector_and_autostart: FStop,
    emit_status: FEmit,
    exit_app: FExit,
) -> Result<connect::Status, String>
where
    FStop: FnOnce(),
    FEmit: FnOnce(&connect::Status),
    FExit: FnOnce(),
{
    if let Err(e) = connector.lock().unwrap().check_data_dir() {
        log("delete_everything", json!({ "ok": false, "step": "check_data_dir", "error": &e }));
        return Err(e);
    }
    if let Err(e) = connector.lock().unwrap().disconnect_for_delete(token) {
        log("delete_everything", json!({ "ok": false, "step": "disconnect", "error": &e }));
        return Err(e);
    }
    let disconnected_status = connector.lock().unwrap().status().ok();
    stop_collector_and_autostart();
    *notifier.lock().unwrap() = Notifier::ordered();
    let r = connector.lock().unwrap().delete_data_files();
    match &r {
        Ok(s) => {
            log("delete_everything", json!({ "ok": true }));
            emit_status(s);
        }
        Err(e) => {
            log("delete_everything", json!({ "ok": false, "step": "delete_data_files", "error": e }));
            if let Some(s) = connector.lock().unwrap().status().ok().or(disconnected_status) {
                emit_status(&s);
            }
        }
    }
    exit_app();
    r
}

#[tauri::command]
pub fn bh_delete_everything(window: WebviewWindow, token: u64) -> Result<connect::Status, String> {
    allow(&window, &["settings"])?;
    let app = window.app_handle().clone();
    let st = state(&app).ok_or("not ready")?;
    let c = core(&app);
    run_delete_everything(
        &st.connector,
        &st.notifier,
        token,
        || {
            c.stop_collector_without_flush();
            c.disable_autostart_for_delete();
            #[cfg(windows)]
            crate::platform::forget_notices(&app.config().identifier);
        },
        |s| {
            let _ = app.emit("bh:connect-status", s);
        },
        || {
            let app_exit = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                app_exit.exit(0);
            });
        },
    )
}

#[tauri::command]
pub fn bh_onboarding(window: WebviewWindow, action: String) -> Result<serde_json::Value, String> {
    allow(&window, &["settings", "popover", "details"])?;
    let st = state(window.app_handle()).ok_or("not ready")?;
    match action.as_str() {
        "get" => {
            let done = crate::onboarding::is_done(&st.data_dir);
            log("onboarding", json!({ "window": window.label(), "get": done }));
            Ok(json!({ "done": done }))
        }
        "done" => {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
            crate::onboarding::mark_done(&st.data_dir, now)?;
            log("onboarding", json!({ "done": true }));
            Ok(json!({ "done": true }))
        }
        _ => Err("unknown action".into()),
    }
}

#[tauri::command]
pub fn bh_third_party_notices(window: WebviewWindow) -> Result<String, String> {
    allow(&window, &["settings", "details"])?;
    let mut candidates = Vec::new();
    if let Ok(dir) = window.app_handle().path().resource_dir() {
        candidates.push(dir.join("THIRD-PARTY-NOTICES.txt"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("../Resources/THIRD-PARTY-NOTICES.txt"));
            candidates.push(dir.join("THIRD-PARTY-NOTICES.txt"));
        }
    }
    #[cfg(debug_assertions)]
    candidates.push(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/out/notices/THIRD-PARTY-NOTICES.txt"));
    for p in candidates {
        if let Ok(text) = std::fs::read_to_string(&p) {
            if !text.trim().is_empty() {
                return Ok(text);
            }
        }
    }
    Err("third-party notices file not found".into())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use busyholm_installer::{Layout, Sources};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn p2_2_part2_delete_everything_checks_data_dir_before_stopping_and_still_exits_if_file_delete_fails() {
        let base = std::env::temp_dir().join(format!("bh-wp11-glue-p2-2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let home = base.join("home");
        let data_dir = base.join("data");
        let layout = Layout {
            data_dir: data_dir.clone(),
            claude_dir: home.join(".claude"),
            codex_dir: home.join(".codex"),
            opencode_dir: home.join(".config/opencode"),
        };
        for d in [&layout.claude_dir, &layout.codex_dir, &layout.opencode_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        let shim = base.join("busyholm-hook");
        std::fs::write(&shim, b"#!/bin/sh\nexit 0\n").unwrap();
        let sources = Sources { shim_binary: shim, opencode_plugin: "const RUNTIME_FILE_OVERRIDE = null;\n".into() };

        // 1. If data_dir is a symlink, check_data_dir refuses BEFORE stopping the collector.
        let outside = base.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, &data_dir).unwrap();
        let connector = Mutex::new(Connector::new(layout.clone(), Some(sources.clone()), home.clone()));
        let notifier = Mutex::new(Notifier::ordered());
        let (mut stopped, mut emitted, mut exited) = (false, false, false);
        let res = run_delete_everything(
            &connector,
            &notifier,
            1,
            || stopped = true,
            |_| emitted = true,
            || exited = true,
        );
        assert!(res.is_err(), "symlinked data_dir must be refused");
        assert!(!stopped && !emitted && !exited, "collector must not be stopped when check_data_dir fails");
        std::fs::remove_file(&data_dir).unwrap();

        // 2. Once the collector has been stopped, even if deleting files inside data_dir fails,
        //    status is emitted and the app still exits.
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::write(layout.claude_settings(), b"{}\n").unwrap();
        {
            let mut c = connector.lock().unwrap();
            let pv = c.preview_connect(&[Part::ClaudeHooks]).unwrap();
            c.apply(pv.token).unwrap();
        }
        std::fs::write(data_dir.join("ledger.json"), b"{}\n").unwrap();

        let (mut stopped, mut emitted_any_connected, mut exited) = (false, None, false);
        let token = connector.lock().unwrap().preview_disconnect(&[]).unwrap().token;
        let data_for_stop = data_dir.clone();
        let res = run_delete_everything(
            &connector,
            &notifier,
            token,
            || {
                stopped = true;
                // Make data_dir read-only after disconnect so unlinking ledger.json inside delete_data_files fails.
                std::fs::set_permissions(&data_for_stop, std::fs::Permissions::from_mode(0o500)).unwrap();
            },
            |s| emitted_any_connected = Some(s.any_connected),
            || exited = true,
        );
        std::fs::set_permissions(&data_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _ = std::fs::remove_dir_all(&base);

        assert!(res.is_err(), "delete_data_files failed because data_dir was made read-only");
        assert!(stopped, "collector stop ran");
        assert_eq!(emitted_any_connected, Some(false), "disconnected status must still be emitted");
        assert!(exited, "app must still exit once collector has been stopped");
    }

    #[test]
    fn delete_everything_uses_the_shown_preview_and_stops_nothing_after_a_change() {
        let base = std::env::temp_dir().join(format!("bh-wp11-glue-preview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let home = base.join("home");
        let data_dir = base.join("data");
        let layout = Layout {
            data_dir: data_dir.clone(),
            claude_dir: home.join(".claude"),
            codex_dir: home.join(".codex"),
            opencode_dir: home.join(".config/opencode"),
        };
        for d in [&layout.claude_dir, &layout.codex_dir, &layout.opencode_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        let shim = base.join("busyholm-hook");
        std::fs::write(&shim, b"#!/bin/sh\nexit 0\n").unwrap();
        let sources = Sources { shim_binary: shim, opencode_plugin: "const RUNTIME_FILE_OVERRIDE = null;\n".into() };
        let connector = Mutex::new(Connector::new(layout.clone(), Some(sources), home.clone()));
        std::fs::write(layout.claude_settings(), b"{}\n").unwrap();
        let token = {
            let mut c = connector.lock().unwrap();
            let pv = c.preview_connect(&[Part::ClaudeHooks]).unwrap();
            c.apply(pv.token).unwrap();
            c.preview_disconnect(&[]).unwrap().token
        };
        // A real edit after the shown preview makes exactly that preview stale.
        let mut edited: serde_json::Value = serde_json::from_slice(&std::fs::read(layout.claude_settings()).unwrap()).unwrap();
        edited["hooks"]["Stop"][0]["hooks"][0]["timeout"] = 9.into();
        std::fs::write(layout.claude_settings(), serde_json::to_vec_pretty(&edited).unwrap()).unwrap();

        let notifier = Mutex::new(Notifier::ordered());
        let (mut stopped, mut emitted, mut exited) = (false, false, false);
        let res = run_delete_everything(
            &connector,
            &notifier,
            token,
            || stopped = true,
            |_| emitted = true,
            || exited = true,
        );
        assert!(res.is_err(), "the changed file must refuse the stale preview");
        assert!(!stopped && !emitted && !exited, "nothing may be stopped, emitted or exited before a fresh preview");
        assert!(layout.claude_settings().exists(), "the agent file was left alone");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn announced_requests_round_trip_is_private_and_a_bad_file_is_empty() {
        let base = std::env::temp_dir().join(format!("bh-announced-requests-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let entries = vec![
            ("00000000000000000000000000000001".to_string(), "00000000000000000000000000000a01".to_string()),
            ("00000000000000000000000000000002".to_string(), "00000000000000000000000000000a02".to_string()),
        ];
        write_announced_requests(&base, &entries).unwrap();
        assert_eq!(read_announced_requests(&base), (entries.clone(), false));
        let mode = std::fs::metadata(base.join(ANNOUNCED_FILE_NAME)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(!base.join(format!(".announced-requests.json.tmp-{}", std::process::id())).exists());

        std::fs::write(base.join(ANNOUNCED_FILE_NAME), b"not json").unwrap();
        let broken = read_announced_requests(&base);
        assert!(broken.0.is_empty());
        assert!(!broken.1, "a broken file is not missing");
        std::fs::remove_file(base.join(ANNOUNCED_FILE_NAME)).unwrap();
        let missing = read_announced_requests(&base);
        assert!(missing.0.is_empty());
        assert!(missing.1, "an absent file is missing");
        let _ = std::fs::remove_dir_all(&base);
    }

}

