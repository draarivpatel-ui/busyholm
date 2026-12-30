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
    assert_eq!(volumes(&played), vec![0.7]);
    assert_eq!(
        bell.ring(1, &on, minute("12:00"), 11_999).unwrap(),
        RingOutcome::Grouped
    );
    assert_eq!(volumes(&played).len(), 1, "still only the first sound");
    assert_eq!(
        bell.ring(1, &on, minute("12:00"), 12_000).unwrap(),
        RingOutcome::Played
    );
    assert_eq!(volumes(&played), vec![0.7, 0.7]);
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
        bell.ring(1, &settings(true, 0.7, None), minute("12:00"), 1_000)
            .unwrap(),
        RingOutcome::Played
    );
    assert_eq!(volumes(&played).len(), 1);

    let (mut bell, played) = fake_bell();
    assert_eq!(
        bell.ring(1, &settings(true, 0.0, None), minute("12:00"), 0)
            .unwrap(),
        RingOutcome::VolumeZero
    );
    assert_eq!(
        bell.ring(1, &settings(true, 0.7, None), minute("12:00"), 1_000)
            .unwrap(),
        RingOutcome::Played
    );
    assert_eq!(volumes(&played).len(), 1);

    let night = Some(quiet("22:00", "07:00"));
    let (mut bell, played) = fake_bell();
    assert_eq!(
        bell.ring(1, &settings(true, 0.7, night.clone()), minute("23:00"), 0)
            .unwrap(),
        RingOutcome::QuietHours
    );
    assert_eq!(
        bell.ring(1, &settings(true, 0.7, night), minute("07:00"), 1_000)
            .unwrap(),
        RingOutcome::Played
    );
    assert_eq!(volumes(&played).len(), 1);
}

#[test]
fn grouping_uses_monotonic_time_while_quiet_hours_use_the_fresh_wall_clock() {
    let (mut bell, played) = fake_bell();
    let night = Some(quiet("22:00", "07:00"));
    let on = settings(true, 0.7, night);
    assert_eq!(
        bell.ring(1, &on, minute("12:00"), 1_000).unwrap(),
        RingOutcome::Played
    );
    // The wall clock being moved does not reopen the two-second window.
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
        bell.ring(1, &on, minute("08:00"), 5_000).unwrap(),
        RingOutcome::Played
    );
    assert_eq!(volumes(&played).len(), 2);
}

#[test]
fn a_failing_player_returns_the_error_and_a_later_ring_can_try_again() {
    let attempts = Arc::new(Mutex::new(0usize));
    let in_player = attempts.clone();
    let mut bell = Bell::new(Box::new(move |volume| {
        assert_eq!(volume, 0.7);
        let mut n = in_player.lock().unwrap();
        *n += 1;
        if *n == 1 {
            Err("no output device".into())
        } else {
            Ok(())
        }
    }));
    let on = settings(true, 0.7, None);
    assert!(bell.ring(1, &on, minute("12:00"), 0).is_err());
    assert_eq!(
        bell.ring(1, &on, minute("12:00"), 1_000).unwrap(),
        RingOutcome::Played
    );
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
