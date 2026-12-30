//! The audible bell. The pure decisions are small and injectable: the shell supplies a monotonic
//! millisecond clock and the local minute of day, and tests use a fake player. The real player is
//! `/usr/bin/afplay`, a macOS system tool, so no playback dependency is added. Spawning it never
//! waits for the sound; a small reaper thread stops it if it ever outlives its timeout.
use std::path::Path;
use std::time::Duration;
#[cfg(target_os = "macos")]
use std::time::Instant;

use busyholm_contracts::settings::{QuietHours, SoundSettings};

use crate::settings::write_atomic;

pub const GROUP_MS: u64 = 2_000;
pub const PLAYER_TIMEOUT: Duration = Duration::from_millis(2_500);
pub const BELL_WAV: &[u8] = include_bytes!("../assets/bell.wav");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingOutcome {
    NoRings,
    Off,
    VolumeZero,
    QuietHours,
    Grouped,
    Played,
}

pub struct Bell {
    last_played: Option<u64>,
    player: Box<dyn FnMut(f64) -> Result<(), String> + Send>,
}

impl Bell {
    pub fn new(player: Box<dyn FnMut(f64) -> Result<(), String> + Send>) -> Self {
        Bell {
            last_played: None,
            player,
        }
    }

    /// Decide once for a batch of new waits. `now` is monotonic, while `minute` is the local wall
    /// clock minute at this moment, so quiet hours follow clock changes without letting them move
    /// the two-second grouping window.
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
        if self
            .last_played
            .is_some_and(|at| now.saturating_sub(at) < GROUP_MS)
        {
            return Ok(RingOutcome::Grouped);
        }
        (self.player)(settings.volume.min(1.0))?;
        self.last_played = Some(now);
        Ok(RingOutcome::Played)
    }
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
    let current = std::fs::metadata(path)
        .ok()
        .filter(|m| m.is_file() && m.len() == BELL_WAV.len() as u64);
    if current.is_some() {
        return Ok(());
    }
    write_atomic(path, BELL_WAV)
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
    std::thread::Builder::new()
        .name("bh-bell-reaper".into())
        .spawn(move || reap_afplay(child))
        .map_err(|e| format!("watch afplay: {e}"))?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn reap_afplay(mut child: std::process::Child) {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) if started.elapsed() >= PLAYER_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
        }
    }
}
