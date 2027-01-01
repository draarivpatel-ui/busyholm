//! The audible bell: quiet hours, grouping, the generated sound file, and the player boundary.
//! The player is fake in every test, so nothing ever plays a sound here.
use std::path::Path;
use std::sync::{Arc, Mutex};

use busyholm_app::sound::{
    ensure_bell_file, in_quiet_hours, minute_of_hhmm, Bell, RingOutcome, BELL_WAV,
};
use busyholm_contracts::settings::{QuietHours, SoundSettings};

fn quiet(start: &str, end: &str) -> QuietHours {
    QuietHours {
        start: start.into(),
        end: end.into(),
    }
}

fn minute(s: &str) -> u16 {
    minute_of_hhmm(s).unwrap()
}

fn settings(bell: bool, volume: f64, quiet_hours: Option<QuietHours>) -> SoundSettings {
    SoundSettings {
        bell,
        volume,
        quiet_hours,
    }
}

fn fake_bell() -> (Bell, Arc<Mutex<Vec<f64>>>) {
    let played = Arc::new(Mutex::new(Vec::new()));
    let in_player = played.clone();
    let bell = Bell::new(Box::new(move |volume| {
        in_player.lock().unwrap().push(volume);
        Ok(())
    }));
    (bell, played)
}

fn volumes(played: &Arc<Mutex<Vec<f64>>>) -> Vec<f64> {
    played.lock().unwrap().clone()
}

fn wait_for_volumes(played: &Arc<Mutex<Vec<f64>>>, len: usize) -> Vec<f64> {
    for _ in 0..100 {
        let got = volumes(played);
        if got.len() >= len {
            return got;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    volumes(played)
}

fn ring_when_free(
    bell: &mut Bell,
    settings: &SoundSettings,
    minute: u16,
    now: u64,
) -> RingOutcome {
    let mut outcome = bell.ring(1, settings, minute, now).unwrap();
    for _ in 0..100 {
        if outcome != RingOutcome::Busy {
            return outcome;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        outcome = bell.ring(1, settings, minute, now).unwrap();
    }
    outcome
}

#[test]
fn quiet_hours_include_start_exclude_end_and_cross_midnight() {
    let night = quiet("22:00", "07:00");
    for (time, expected) in [
        ("21:59", false),
        ("22:00", true),
        ("23:59", true),
        ("00:00", true),
        ("06:59", true),
        ("07:00", false),
        ("12:00", false),
    ] {
        assert_eq!(in_quiet_hours(&night, minute(time)), expected, "{time}");
    }
    let lunch = quiet("12:00", "13:30");
    assert!(!in_quiet_hours(&lunch, minute("11:59")));
    assert!(in_quiet_hours(&lunch, minute("12:00")));
    assert!(in_quiet_hours(&lunch, minute("13:29")));
    assert!(!in_quiet_hours(&lunch, minute("13:30")));
}

#[test]
fn one_batch_one_sound_and_a_second_batch_inside_two_seconds_is_grouped() {
    let (mut bell, played) = fake_bell();
    let on = settings(true, 0.7, None);
    assert_eq!(
        bell.ring(3, &on, minute("12:00"), 10_000).unwrap(),
        RingOutcome::Played
    );
    assert_eq!(wait_for_volumes(&played, 1), vec![0.7]);
    assert_eq!(
        bell.ring(1, &on, minute("12:00"), 11_999).unwrap(),
        RingOutcome::Grouped
    );
    assert_eq!(volumes(&played).len(), 1, "still only the first sound");
    assert_eq!(
        ring_when_free(&mut bell, &on, minute("12:00"), 12_000),
        RingOutcome::Played
    );
    assert_eq!(wait_for_volumes(&played, 2), vec![0.7, 0.7]);
}

#[test]
fn off_zero_volume_and_quiet_hours_are_silent_and_do_not_open_a_grouping_window() {
    let (mut bell, played) = fake_bell();
    assert_eq!(
        bell.ring(1, &settings(false, 0.7, None), minute("12:00"), 0)
            .unwrap(),
        RingOutcome::Off
    );
    assert_eq!(
        ring_when_free(&mut bell, &settings(true, 0.7, None), minute("12:00"), 1_000),
        RingOutcome::Played
    );
    assert_eq!(wait_for_volumes(&played, 1).len(), 1);

    let (mut bell, played) = fake_bell();
    assert_eq!(
        bell.ring(1, &settings(true, 0.0, None), minute("12:00"), 0)
            .unwrap(),
        RingOutcome::VolumeZero
    );
    assert_eq!(
        ring_when_free(&mut bell, &settings(true, 0.7, None), minute("12:00"), 1_000),
        RingOutcome::Played
    );
    assert_eq!(wait_for_volumes(&played, 1).len(), 1);

    let night = Some(quiet("22:00", "07:00"));
    let (mut bell, played) = fake_bell();
    assert_eq!(
        bell.ring(1, &settings(true, 0.7, night.clone()), minute("23:00"), 0)
            .unwrap(),
        RingOutcome::QuietHours
    );
    assert_eq!(
        ring_when_free(&mut bell, &settings(true, 0.7, night), minute("07:00"), 1_000),
        RingOutcome::Played
    );
    assert_eq!(wait_for_volumes(&played, 1).len(), 1);
}

#[test]
fn grouping_reads_both_clocks_while_quiet_hours_use_the_fresh_wall_clock() {
    let (mut bell, played) = fake_bell();
    let night = Some(quiet("22:00", "07:00"));
    let on = settings(true, 0.7, night);
    assert_eq!(
        bell.ring(1, &on, minute("12:00"), 1_000).unwrap(),
        RingOutcome::Played
    );
    assert_eq!(wait_for_volumes(&played, 1).len(), 1);
    // A wall clock set back does not reopen the two-second window: the monotonic leg still groups.
    assert_eq!(
        bell.ring(1, &on, minute("18:00"), 1_500).unwrap(),
        RingOutcome::Grouped
    );
    // The next ring reads the new wall clock as it is now, so a moved clock can make it quiet.
    assert_eq!(
        bell.ring(1, &on, minute("23:00"), 3_100).unwrap(),
        RingOutcome::QuietHours
    );
    assert_eq!(
        ring_when_free(&mut bell, &on, minute("08:00"), 5_000),
        RingOutcome::Played
    );
    assert_eq!(wait_for_volumes(&played, 2).len(), 2);
}


#[test]
fn a_wait_right_after_wake_is_not_grouped_with_a_ring_from_before_sleep() {
    let (mut bell, played) = fake_bell();
    let on = settings(true, 0.7, None);
    assert_eq!(
        bell.ring(1, &on, minute("12:00"), 10_000).unwrap(),
        RingOutcome::Played
    );
    assert_eq!(wait_for_volumes(&played, 1), vec![0.7]);
    // While the Mac sleeps its monotonic clock stands nearly still, but wall time goes on.
    std::thread::sleep(std::time::Duration::from_millis(2_100));
    assert_eq!(
        ring_when_free(&mut bell, &on, minute("12:00"), 10_100),
        RingOutcome::Played,
        "the first wait after wake was silent"
    );
    assert_eq!(wait_for_volumes(&played, 2), vec![0.7, 0.7]);
}

#[test]
fn a_blocking_player_does_not_block_ring() {
    let mut bell = Bell::new(Box::new(|_| {
        std::thread::sleep(std::time::Duration::from_millis(500));
        Ok(())
    }));
    let on = settings(true, 0.7, None);
    let started = std::time::Instant::now();
    assert_eq!(
        bell.ring(1, &on, minute("12:00"), 0).unwrap(),
        RingOutcome::Played
    );
    assert!(
        started.elapsed() < std::time::Duration::from_millis(250),
        "ring waited for the player: {:?}",
        started.elapsed()
    );
    assert_eq!(
        bell.ring(1, &on, minute("12:00"), 2_500).unwrap(),
        RingOutcome::Busy,
        "a still-busy player drops the next ring instead of piling up threads"
    );
}

#[test]
fn a_failing_player_does_not_block_or_disable_a_later_ring() {
    let attempts = Arc::new(Mutex::new(0usize));
    let in_player = attempts.clone();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let mut bell = Bell::new(Box::new(move |volume| {
        assert_eq!(volume, 0.7);
        let mut n = in_player.lock().unwrap();
        *n += 1;
        let result = if *n == 1 {
            Err("no output device".into())
        } else {
            Ok(())
        };
        drop(n);
        let _ = done_tx.send(());
        result
    }));
    let on = settings(true, 0.7, None);
    assert_eq!(
        bell.ring(1, &on, minute("12:00"), 0).unwrap(),
        RingOutcome::Played,
        "an asynchronous player error is logged in its worker, not returned into the feed"
    );
    done_rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap();

    let mut retry = None;
    for _ in 0..20 {
        let outcome = bell.ring(1, &on, minute("12:00"), 2_100).unwrap();
        if outcome != RingOutcome::Busy {
            retry = Some(outcome);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(retry, Some(RingOutcome::Played));
    done_rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap();
    assert_eq!(*attempts.lock().unwrap(), 2);
}

#[test]
fn the_sound_file_is_written_once_and_rewritten_if_damaged() {
    let dir = std::env::temp_dir().join(format!(
        "busyholm-bell-file-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bell.wav");
    ensure_bell_file(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), BELL_WAV);
    std::fs::write(&path, b"damaged").unwrap();
    ensure_bell_file(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), BELL_WAV);
    let mut same_len_damage = BELL_WAV.to_vec();
    let last = same_len_damage.len() - 1;
    same_len_damage[last] ^= 1;
    std::fs::write(&path, same_len_damage).unwrap();
    ensure_bell_file(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), BELL_WAV, "same-length damage is rewritten too");
    let _ = std::fs::remove_dir_all(&dir);
}


#[cfg(unix)]
#[test]
fn a_bell_file_symlink_is_replaced_not_followed() {
    let dir = std::env::temp_dir().join(format!(
        "busyholm-bell-link-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("elsewhere.wav");
    let mut same_len_damage = BELL_WAV.to_vec();
    let last = same_len_damage.len() - 1;
    same_len_damage[last] ^= 1;
    std::fs::write(&target, &same_len_damage).unwrap();
    let path = dir.join("bell.wav");
    std::os::unix::fs::symlink(&target, &path).unwrap();

    ensure_bell_file(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), BELL_WAV);
    assert_eq!(std::fs::read(&target).unwrap(), same_len_damage, "the symlink target was not written");
    assert!(std::fs::symlink_metadata(&path).unwrap().file_type().is_file(), "the symlink itself was replaced by a real file");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_generator_script_reproduces_the_committed_sound() {
    let dir = std::env::temp_dir().join(format!(
        "busyholm-bell-gen-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("bell.wav");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/make_bell.py");
    let run = std::process::Command::new("python3")
        .arg(script)
        .arg(&out)
        .status();
    let Ok(status) = run else {
        eprintln!("python3 is not available, generator comparison not run");
        let _ = std::fs::remove_dir_all(&dir);
        return;
    };
    assert!(status.success());
    assert_eq!(
        std::fs::read(&out).unwrap(),
        BELL_WAV,
        "the script and bell.wav belong together"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_bell_file_is_a_short_small_pcm_wave() {
    assert!(BELL_WAV.len() < 60_000, "{} bytes", BELL_WAV.len());
    assert_eq!(&BELL_WAV[0..4], b"RIFF");
    assert_eq!(&BELL_WAV[8..12], b"WAVE");
    let rate = u32::from_le_bytes(BELL_WAV[24..28].try_into().unwrap());
    let bits = u16::from_le_bytes(BELL_WAV[34..36].try_into().unwrap());
    let data_len = u32::from_le_bytes(BELL_WAV[40..44].try_into().unwrap());
    assert_eq!(rate, 24_000);
    assert_eq!(bits, 16);
    let seconds = data_len as f64 / 2.0 / rate as f64;
    assert!(seconds < 1.0, "{seconds} seconds");
    assert!(seconds > 0.5, "long enough to sound like two notes");
}
