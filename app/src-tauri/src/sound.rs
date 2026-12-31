//! The audible bell. The pure decisions are small and injectable: the shell supplies a monotonic
//! millisecond clock and the local minute of day, and tests use a fake player. The real player is
//! `/usr/bin/afplay`, a macOS system tool, so no playback dependency is added. A player call runs
//! on one small worker thread: writing the file, starting `afplay` and watching it never wait in
//! the collector or window feed, and a busy bell drops the next call instead of piling up threads.
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
#[cfg(target_os = "macos")]
use std::time::Instant;

use busyholm_contracts::settings::{QuietHours, SoundSettings};

use crate::settings::write_atomic;

pub const GROUP_MS: u64 = 2_000;
pub const PLAYER_TIMEOUT: Duration = Duration::from_millis(2_500);
pub const BELL_WAV: &[u8] = include_bytes!("../assets/bell.wav");

type SharedPlayer = Arc<dyn Fn(f64) -> Result<(), String> + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingOutcome {
    NoRings,
    Off,
    VolumeZero,
    QuietHours,
    Grouped,
    Busy,
    Played,
}

struct BusyGuard(Arc<AtomicBool>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub struct Bell {
    last_played: Option<u64>,
    last_played_wall: Option<u64>,
    player: SharedPlayer,
    busy: Arc<AtomicBool>,
}

impl Bell {
    pub fn new(player: Box<dyn FnMut(f64) -> Result<(), String> + Send>) -> Self {
        let player = Arc::new(Mutex::new(player));
        let shared: SharedPlayer = Arc::new(move |volume| -> Result<(), String> {
            let mut player = player
                .lock()
                .map_err(|_| "bell player lock poisoned".to_owned())?;
            (*player)(volume)
        });
        Bell {
            last_played: None,
            last_played_wall: None,
            player: shared,
            busy: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Decide once for a batch of new waits. `now` is monotonic, while `minute` is the local wall
    /// clock minute at this moment. Two rings are grouped only when both clocks say less than two seconds: the
    /// monotonic one stands still while the Mac sleeps, and the wall clock can be set back.
    pub fn ring(
        &mut self,
        rings: usize,
        settings: &SoundSettings,
        minute: u16,
        now: u64,
    ) -> Result<RingOutcome, String> {
        if rings == 0 {
            return Ok(RingOutcome::NoRings);
        }
        if !settings.bell {
            return Ok(RingOutcome::Off);
        }
        if settings.volume <= 0.0 {
            return Ok(RingOutcome::VolumeZero);
        }
        if settings
            .quiet_hours
            .as_ref()
            .is_some_and(|q| in_quiet_hours(q, minute))
        {
            return Ok(RingOutcome::QuietHours);
        }
        let wall = wall_ms();
        if self.last_played.is_some_and(|at| now.saturating_sub(at) < GROUP_MS)
            && self
                .last_played_wall
                .is_some_and(|at| wall.saturating_sub(at) < GROUP_MS)
        {
            return Ok(RingOutcome::Grouped);
        }
        if self
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(RingOutcome::Busy);
        }

        let volume = settings.volume.min(1.0);
        let player = Arc::clone(&self.player);
        let busy = Arc::clone(&self.busy);
        let spawned = std::thread::Builder::new()
            .name("bh-bell-player".into())
            .spawn(move || {
                let _busy = BusyGuard(busy);
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| player(volume))) {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => log_player_error(&e),
                    Err(_) => log_player_error("bell player panicked"),
                }
            });
        match spawned {
            Ok(_) => {
                self.last_played = Some(now);
                self.last_played_wall = Some(wall);
                Ok(RingOutcome::Played)
            }
            Err(e) => {
                self.busy.store(false, Ordering::Release);
                Err(format!("start bell player: {e}"))
            }
        }
    }
}

fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|at| at.as_millis() as u64)
        .unwrap_or(0)
}

fn log_player_error(error: &str) {
    crate::testlog::log(
        "bell_sound_error",
        serde_json::json!({ "error": error_without_home(error) }),
    );
}

fn error_without_home(error: &str) -> String {
    let mut clean = error.to_owned();
    for key in ["HOME", "USERPROFILE"] {
        let Some(home) = std::env::var_os(key).filter(|v| !v.is_empty()) else {
            continue;
        };
        let home = home.to_string_lossy();
        clean = clean.replace(home.as_ref(), "~");
    }
    clean
}

pub fn minute_of_hhmm(s: &str) -> Option<u16> {
    let (h, m) = s.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let h = h.parse::<u16>().ok()?;
    let m = m.parse::<u16>().ok()?;
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Start is inclusive and end exclusive. A range whose end is earlier than its start crosses
/// midnight. Equal ends are treated as a full quiet day: that file is outside the contract, and
/// silence is the safe side.
pub fn in_quiet_hours(q: &QuietHours, minute: u16) -> bool {
    let Some(start) = minute_of_hhmm(&q.start) else {
        return true;
    };
    let Some(end) = minute_of_hhmm(&q.end) else {
        return true;
    };
    if start == end {
        return true;
    }
    if start < end {
        minute >= start && minute < end
    } else {
        minute >= start || minute < end
    }
}

/// The current local minute of day, read fresh on every ring. This is macOS-only because the bell
/// is macOS-only; the fallback is never audible because the player below is a no-op there.
#[cfg(target_os = "macos")]
pub fn local_minute() -> u16 {
    let now = jiff::ZonedDateTime::now();
    now.hour() as u16 * 60 + now.minute() as u16
}

#[cfg(not(target_os = "macos"))]
pub fn local_minute() -> u16 {
    0
}

pub fn system_bell(data_dir: &Path) -> Bell {
    #[cfg(target_os = "macos")]
    {
        let path = data_dir.join("bell.wav");
        Bell::new(Box::new(move |volume| play_with_afplay(&path, volume)))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = data_dir;
        Bell::new(Box::new(|_| Ok(())))
    }
}

pub fn ensure_bell_file(path: &Path) -> Result<(), String> {
    let correct = std::fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.file_type().is_file())
        .and_then(|_| std::fs::read(path).ok())
        .is_some_and(|bytes| bytes.as_slice() == BELL_WAV);
    if correct {
        return Ok(());
    }
    write_atomic(path, BELL_WAV).map_err(|e| error_without_path(&e, path))
}

fn error_without_path(error: &str, path: &Path) -> String {
    let mut clean = error.to_owned();
    if let Some(dir) = path.parent() {
        let dir = dir.as_os_str().to_string_lossy();
        if !dir.is_empty() {
            clean = clean.replace(dir.as_ref(), "<app-data>");
        }
    }
    let file = path.as_os_str().to_string_lossy();
    if !file.is_empty() {
        clean = clean.replace(file.as_ref(), "<bell-file>");
    }
    clean
}

#[cfg(target_os = "macos")]
fn play_with_afplay(path: &Path, volume: f64) -> Result<(), String> {
    use std::process::{Command, Stdio};

    ensure_bell_file(path)?;
    let child = Command::new("/usr/bin/afplay")
        .arg("-v")
        .arg(format!("{volume:.2}"))
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("start afplay: {e}"))?;
    reap_afplay(child)
}

#[cfg(target_os = "macos")]
fn reap_afplay(mut child: std::process::Child) -> Result<(), String> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("afplay exited with {status}")),
            Err(e) => return Err(format!("watch afplay: {e}")),
            Ok(None) if started.elapsed() >= PLAYER_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("afplay did not finish in time".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
        }
    }
}
