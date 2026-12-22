//! Real MPRIS protocol coverage on an explicitly isolated D-Bus session.

#![cfg(target_os = "linux")]

use frame_audio::{MediaMetadataSnapshot, MediaPlaybackState, MediaSourceFilter, SmtcMediaMonitor};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use zbus::blocking::{Connection, connection::Builder};
use zbus::zvariant::{ObjectPath, OwnedValue, Value};

const SPOTIFY: &str = "org.mpris.MediaPlayer2.spotify";
const VIVALDI: &str = "org.mpris.MediaPlayer2.vivaldi";
const PATH: &str = "/org/mpris/MediaPlayer2";

struct PlayerState {
    title: String,
    track_id: u32,
    status: MediaPlaybackState,
    position_us: i64,
    sampled_at: Instant,
    rate: f64,
}

impl PlayerState {
    fn new(title: &str, status: MediaPlaybackState) -> Self {
        Self {
            title: title.into(),
            track_id: 1,
            status,
            position_us: 12_000_000,
            sampled_at: Instant::now(),
            rate: 1.5,
        }
    }

    fn position(&self) -> i64 {
        if self.status == MediaPlaybackState::Playing {
            self.position_us + (self.sampled_at.elapsed().as_secs_f64() * self.rate * 1e6) as i64
        } else {
            self.position_us
        }
    }

    fn set_status(&mut self, status: MediaPlaybackState) {
        self.position_us = self.position();
        self.sampled_at = Instant::now();
        self.status = status;
    }

    fn seek(&mut self, position_us: i64) {
        self.position_us = position_us;
        self.sampled_at = Instant::now();
    }
}

struct Player(Arc<Mutex<PlayerState>>);

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    #[zbus(property)]
    fn playback_status(&self) -> &'static str {
        match self.0.lock().unwrap().status {
            MediaPlaybackState::Playing => "Playing",
            MediaPlaybackState::Paused => "Paused",
            MediaPlaybackState::Stopped => "Stopped",
        }
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        let state = self.0.lock().unwrap();
        let track_id = format!("/test/track/{}", state.track_id);
        [
            (
                "mpris:trackid",
                Value::from(ObjectPath::try_from(track_id).unwrap()),
            ),
            ("mpris:length", Value::from(180_000_000_i64)),
            ("xesam:title", Value::from(state.title.clone())),
            (
                "xesam:artist",
                Value::from(vec!["First Artist", "Second Artist"]),
            ),
            ("xesam:album", Value::from("Test Album")),
            ("xesam:albumArtist", Value::from(vec!["Album Artist"])),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), OwnedValue::try_from(value).unwrap()))
        .collect()
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        self.0.lock().unwrap().position()
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        self.0.lock().unwrap().rate
    }
}

fn player(
    name: &str,
    title: &str,
    status: MediaPlaybackState,
) -> (Connection, Arc<Mutex<PlayerState>>) {
    let state = Arc::new(Mutex::new(PlayerState::new(title, status)));
    let connection = Builder::session()
        .unwrap()
        .serve_at(PATH, Player(Arc::clone(&state)))
        .unwrap()
        .name(name)
        .unwrap()
        .build()
        .unwrap();
    (connection, state)
}

fn wait_for<T>(description: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {description}"
        );
        thread::sleep(Duration::from_millis(25));
    }
}

fn wait_for_snapshot(
    monitor: &SmtcMediaMonitor,
    description: &str,
    predicate: impl Fn(&MediaMetadataSnapshot) -> bool,
) -> MediaMetadataSnapshot {
    wait_for(description, || {
        let snapshot = monitor.latest();
        predicate(&snapshot).then_some(snapshot)
    })
}

#[test]
#[ignore = "requires an isolated bus: dbus-run-session -- env FRAME_TEST_PRIVATE_MPRIS=1 cargo test --locked -p frame-audio --test mpris -- --ignored"]
fn mpris_private_bus_lifecycle() {
    assert_eq!(
        std::env::var("FRAME_TEST_PRIVATE_MPRIS").as_deref(),
        Ok("1"),
        "run this test only in a fresh dbus-run-session"
    );
    // Defend against accidental execution against a normal desktop with active MPRIS players.
    let inspection = Connection::session().unwrap();
    let bus = zbus::blocking::fdo::DBusProxy::new(&inspection).unwrap();
    assert!(
        bus.list_names()
            .unwrap()
            .iter()
            .all(|name| !name.as_str().starts_with("org.mpris.MediaPlayer2.")),
        "test session must not contain existing MPRIS players"
    );

    let mut all = SmtcMediaMonitor::start();
    let mut filtered = SmtcMediaMonitor::start_with_options(MediaSourceFilter::All, false, true);
    let mut spotify_only =
        SmtcMediaMonitor::start_with_options(MediaSourceFilter::Spotify, false, false);
    let mut apple_only =
        SmtcMediaMonitor::start_with_options(MediaSourceFilter::AppleMusic, false, false);
    let mut media_rev = 0;
    let mut timeline_rev = 0;
    assert_eq!(all.latest(), MediaMetadataSnapshot::default());

    // Players can be created after the monitor starts. Paused is a valid session.
    let (spotify, spotify_state) = player(SPOTIFY, "Spotify Track", MediaPlaybackState::Paused);
    let snapshot = wait_for_snapshot(&all, "Spotify discovery", |s| {
        s.title == "Spotify Track" && s.state == MediaPlaybackState::Paused
    });
    assert!(snapshot.source_app_id.to_lowercase().contains("spotify"));
    assert!(snapshot.artist.contains("First Artist"));
    assert!(snapshot.artist.contains("Second Artist"));
    assert_eq!(snapshot.album_title, "Test Album");
    assert_eq!(snapshot.album_artist, "Album Artist");
    assert_eq!(snapshot.position_sec, 12.0);
    assert_eq!(snapshot.duration_sec, 180.0);
    assert!(snapshot.thumbnail_bytes.is_none());
    assert!(all.snapshot_if_changed(&mut media_rev).is_some());
    assert!(all.snapshot_if_changed(&mut media_rev).is_none());
    assert!(all.timeline_if_changed(&mut timeline_rev).is_some());

    let (vivaldi, vivaldi_state) = player(VIVALDI, "Browser Track", MediaPlaybackState::Playing);
    wait_for_snapshot(&all, "playing browser preferred over paused player", |s| {
        s.title == "Browser Track"
    });
    wait_for_snapshot(&spotify_only, "Spotify filter", |s| {
        s.title == "Spotify Track"
    });
    wait_for_snapshot(&filtered, "browser exclusion", |s| {
        s.title == "Spotify Track"
    });
    assert_eq!(apple_only.latest(), MediaMetadataSnapshot::default());

    // Bringing another player up to the same priority must not replace the selected one.
    spotify_state
        .lock()
        .unwrap()
        .set_status(MediaPlaybackState::Playing);
    wait_for_snapshot(&spotify_only, "Spotify becomes playing", |s| {
        s.state == MediaPlaybackState::Playing
    });
    // Vivaldi sorts after Spotify, so this verifies retention rather than the tie-breaker.
    let _ = all.timeline_if_changed(&mut timeline_rev);
    wait_for("poll after Spotify started playing", || {
        all.timeline_if_changed(&mut timeline_rev)
    });
    assert_eq!(all.latest().title, "Browser Track");
    assert_eq!(filtered.latest().title, "Spotify Track");
    assert_eq!(spotify_only.latest().title, "Spotify Track");
    assert_eq!(apple_only.latest(), MediaMetadataSnapshot::default());

    vivaldi_state
        .lock()
        .unwrap()
        .set_status(MediaPlaybackState::Paused);
    wait_for_snapshot(&all, "playing Spotify selected", |s| {
        s.title == "Spotify Track" && s.state == MediaPlaybackState::Playing
    });
    let _ = all.snapshot_if_changed(&mut media_rev);
    let _ = all.timeline_if_changed(&mut timeline_rev);
    let start = all.latest().position_sec;
    wait_for_snapshot(&all, "playing timeline advances", |s| {
        s.position_sec >= start + 0.3
    });
    wait_for("playing timeline revision", || {
        all.timeline_if_changed(&mut timeline_rev)
    });
    assert!(all.snapshot_if_changed(&mut media_rev).is_none());

    // Pausing freezes position. A position-only seek updates timeline, not metadata.
    let paused_position = {
        let mut state = spotify_state.lock().unwrap();
        state.set_status(MediaPlaybackState::Paused);
        state.position_us as f64 / 1e6
    };
    wait_for_snapshot(&all, "pause", |s| {
        s.state == MediaPlaybackState::Paused && s.position_sec == paused_position
    });
    assert!(all.snapshot_if_changed(&mut media_rev).is_some());
    let _ = all.timeline_if_changed(&mut timeline_rev);
    thread::sleep(Duration::from_millis(600));
    assert_eq!(all.latest().position_sec, paused_position);
    spotify_state.lock().unwrap().seek(45_000_000);
    wait_for_snapshot(&all, "seek polling", |s| s.position_sec == 45.0);
    assert_eq!(
        all.timeline_if_changed(&mut timeline_rev),
        Some((45.0, 180.0))
    );
    assert!(all.snapshot_if_changed(&mut media_rev).is_none());

    // New track identity must invalidate the previous track's revision even with identical tags.
    {
        let mut state = spotify_state.lock().unwrap();
        state.track_id += 1;
        state.seek(0);
    }
    wait_for("new track", || all.snapshot_if_changed(&mut media_rev));
    wait_for_snapshot(&all, "new track position", |s| s.position_sec == 0.0);

    // Removing one player falls back to the remaining player, and reusing its bus name works.
    assert!(spotify.release_name(SPOTIFY).unwrap());
    wait_for_snapshot(&all, "fallback after Spotify removal", |s| {
        s.title == "Browser Track"
    });
    wait_for_snapshot(&spotify_only, "filtered player disappeared", |s| {
        s.source_app_id.is_empty()
    });
    let (replacement, _) = player(SPOTIFY, "Replacement Track", MediaPlaybackState::Playing);
    wait_for_snapshot(&spotify_only, "replacement Spotify owner", |s| {
        s.title == "Replacement Track"
    });
    wait_for_snapshot(&all, "replacement becomes active", |s| {
        s.title == "Replacement Track"
    });
    assert!(replacement.release_name(SPOTIFY).unwrap());
    assert!(vivaldi.release_name(VIVALDI).unwrap());
    wait_for_snapshot(&all, "all players disappeared", |s| {
        *s == MediaMetadataSnapshot::default()
    });
    assert!(all.snapshot_if_changed(&mut media_rev).is_some());
    assert_eq!(all.timeline_if_changed(&mut timeline_rev), Some((0.0, 0.0)));

    let stopped_at = Instant::now();
    all.stop();
    filtered.stop();
    spotify_only.stop();
    apple_only.stop();
    assert!(stopped_at.elapsed() < Duration::from_secs(4));
}

#[test]
fn unavailable_session_bus_is_safe() {
    // Use a subprocess so changing the bus address cannot race another test or
    // affect the desktop session. /dev/null cannot be a Unix socket.
    const NO_BUS_ADDRESS: &str = "unix:path=/dev/null";
    if std::env::var("DBUS_SESSION_BUS_ADDRESS").as_deref() != Ok(NO_BUS_ADDRESS) {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "unavailable_session_bus_is_safe", "--nocapture"])
            .env("DBUS_SESSION_BUS_ADDRESS", NO_BUS_ADDRESS)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "missing-bus subprocess failed: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let mut monitor = SmtcMediaMonitor::start();
    let mut rev = 0;
    let mut timeline_rev = 0;
    let snapshot = wait_for("initial stopped snapshot without a bus", || {
        monitor.snapshot_if_changed(&mut rev)
    });
    assert_eq!(snapshot, MediaMetadataSnapshot::default());
    assert_eq!(
        monitor.timeline_if_changed(&mut timeline_rev),
        Some((0.0, 0.0))
    );
    // Retrying a failed bus must not emit repeated empty revisions.
    thread::sleep(Duration::from_millis(700));
    assert!(monitor.snapshot_if_changed(&mut rev).is_none());
    assert!(monitor.timeline_if_changed(&mut timeline_rev).is_none());
    let start = Instant::now();
    monitor.stop();
    monitor.stop();
    assert!(start.elapsed() < Duration::from_secs(3));
    assert_eq!(monitor.latest(), MediaMetadataSnapshot::default());
}
