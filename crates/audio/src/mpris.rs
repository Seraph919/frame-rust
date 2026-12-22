//! Read-only Linux media session monitoring using the MPRIS D-Bus interface.

pub use crate::media_types::{
    MediaMetadataSnapshot, MediaPlaybackState, MediaSourceFilter, MediaTransportCommand,
};
use std::{
    collections::HashMap,
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use zbus::zvariant::{ObjectPath, OwnedValue};

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const POLL_INTERVAL: Duration = Duration::from_millis(500);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(1);

type Properties = HashMap<String, OwnedValue>;

#[derive(Debug)]
struct Sample {
    snapshot: MediaMetadataSnapshot,
    owner: String,
    track: String,
    rate: f64,
    sampled_at: Instant,
}

impl Default for Sample {
    fn default() -> Self {
        Self {
            snapshot: MediaMetadataSnapshot::default(),
            owner: String::new(),
            track: String::new(),
            rate: 0.0,
            sampled_at: Instant::now(),
        }
    }
}

impl Sample {
    fn position_at(&self, now: Instant) -> f64 {
        let elapsed = now.saturating_duration_since(self.sampled_at).as_secs_f64();
        let position = self.snapshot.position_sec
            + if self.snapshot.state == MediaPlaybackState::Playing {
                elapsed * self.rate
            } else {
                0.0
            };
        if position.is_finite() {
            clamp_position(position, self.snapshot.duration_sec)
        } else {
            self.snapshot.position_sec
        }
    }

    fn latest(&self) -> MediaMetadataSnapshot {
        let mut snapshot = self.snapshot.clone();
        snapshot.position_sec = self.position_at(Instant::now());
        snapshot
    }

    fn same_session(&self, other: &Self) -> bool {
        self.owner == other.owner && self.snapshot.source_app_id == other.snapshot.source_app_id
    }
}

fn clamp_position(position: f64, duration: f64) -> f64 {
    let position = position.max(0.0);
    if duration > 0.0 {
        position.min(duration)
    } else {
        position
    }
}

#[derive(Default)]
struct Shared {
    sample: Sample,
    metadata_rev: u64,
    timeline_rev: u64,
    initialized: bool,
}

impl Shared {
    fn publish(&mut self, sample: Sample) {
        let old = &self.sample;
        let metadata_changed = !self.initialized
            || !sample.same_session(old)
            || sample.track != old.track
            || sample.snapshot.metadata_or_state_differs(&old.snapshot);
        if metadata_changed {
            self.metadata_rev = self.metadata_rev.wrapping_add(1);
        }
        if metadata_changed
            || sample.snapshot.position_sec != old.snapshot.position_sec
            || sample.snapshot.duration_sec != old.snapshot.duration_sec
            || sample.rate != old.rate
            // A playing sample also refreshes the extrapolation clock.
            || sample.snapshot.state == MediaPlaybackState::Playing && sample.rate != 0.0
        {
            self.timeline_rev = self.timeline_rev.wrapping_add(1);
        }
        self.sample = sample;
        self.initialized = true;
    }
}

/// Linux implementation of the existing media monitor API. D-Bus work is isolated on a worker.
pub struct SmtcMediaMonitor {
    shared: Arc<Mutex<Shared>>,
    stop: mpsc::Sender<()>,
    stopped: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl SmtcMediaMonitor {
    #[must_use]
    pub fn start() -> Self {
        Self::start_with_options(MediaSourceFilter::All, false, false)
    }

    /// Artwork requests are intentionally ignored; this backend only reads MPRIS metadata.
    #[must_use]
    pub fn start_with_options(
        source_filter: MediaSourceFilter,
        _fetch_artwork: bool,
        exclude_browsers: bool,
    ) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (stop, receiver) = mpsc::channel();
        let worker_shared = Arc::clone(&shared);
        let stopped = Arc::new(AtomicBool::new(false));
        let worker_stopped = Arc::clone(&stopped);
        let worker = thread::Builder::new()
            .name("frame-mpris".into())
            .spawn(move || {
                run_worker(
                    &worker_shared,
                    &receiver,
                    &worker_stopped,
                    source_filter,
                    exclude_browsers,
                )
            })
            .map_err(|error| tracing::warn!(%error, "could not start MPRIS monitor"))
            .ok();
        Self {
            shared,
            stop,
            stopped,
            worker,
        }
    }

    /// Linux transport controls are not implemented.
    pub fn send_transport(&self, _cmd: MediaTransportCommand) {}

    #[must_use]
    pub fn snapshot_if_changed(&self, last_rev: &mut u64) -> Option<MediaMetadataSnapshot> {
        let shared = self.shared.lock().ok()?;
        if shared.metadata_rev == *last_rev {
            return None;
        }
        *last_rev = shared.metadata_rev;
        Some(shared.sample.latest())
    }

    #[must_use]
    pub fn timeline_if_changed(&self, last_rev: &mut u64) -> Option<(f64, f64)> {
        let shared = self.shared.lock().ok()?;
        if shared.timeline_rev == *last_rev {
            return None;
        }
        *last_rev = shared.timeline_rev;
        Some((
            shared.sample.position_at(Instant::now()),
            shared.sample.snapshot.duration_sec,
        ))
    }

    #[must_use]
    pub fn latest(&self) -> MediaMetadataSnapshot {
        self.shared
            .lock()
            .map(|shared| shared.sample.latest())
            .unwrap_or_default()
    }

    pub fn stop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.stopped.store(true, Ordering::Release);
            let _ = self.stop.send(());
            let _ = worker.join();
            if let Ok(mut shared) = self.shared.lock() {
                shared.sample.snapshot.position_sec = shared.sample.position_at(Instant::now());
                shared.sample.rate = 0.0;
            }
        }
    }
}

impl Drop for SmtcMediaMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

fn stopped(stop: &AtomicBool) -> bool {
    stop.load(Ordering::Acquire)
}

// Bound the entire operation, including connection authentication and socket writes,
// rather than only the wait for a D-Bus method reply.
fn bounded<T>(future: impl Future<Output = zbus::Result<T>>) -> zbus::Result<T> {
    async_io::block_on(futures_lite::future::race(future, async {
        async_io::Timer::after(REQUEST_TIMEOUT).await;
        Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "MPRIS request timed out").into())
    }))
}

fn run_worker(
    shared: &Mutex<Shared>,
    wake: &mpsc::Receiver<()>,
    stop: &AtomicBool,
    filter: MediaSourceFilter,
    exclude_browsers: bool,
) {
    let mut connection = None;
    let mut previous = None;
    loop {
        if stopped(stop) {
            return;
        }
        if connection.is_none() {
            connection = bounded(async { zbus::connection::Builder::session()?.build().await })
                .map_err(|error| tracing::debug!(%error, "MPRIS session bus unavailable"))
                .ok();
        }
        if stopped(stop) {
            return;
        }
        let sample = match connection.as_ref() {
            Some(conn) => match discover(conn, stop, filter, exclude_browsers, previous.as_ref()) {
                Ok(Some(sample)) => sample,
                Ok(None) => Sample::default(),
                Err(error) => {
                    tracing::debug!(%error, "MPRIS session bus polling failed");
                    connection = None;
                    Sample::default()
                }
            },
            None => Sample::default(),
        };
        if stopped(stop) {
            return;
        }
        previous = (!sample.owner.is_empty())
            .then(|| (sample.snapshot.source_app_id.clone(), sample.owner.clone()));
        if let Ok(mut shared) = shared.lock() {
            shared.publish(sample);
        }
        if !matches!(
            wake.recv_timeout(POLL_INTERVAL),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            return;
        }
    }
}

fn discover(
    conn: &zbus::Connection,
    stop: &AtomicBool,
    filter: MediaSourceFilter,
    exclude_browsers: bool,
    previous: Option<&(String, String)>,
) -> zbus::Result<Option<Sample>> {
    let names: Vec<String> = bounded(async {
        conn.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "ListNames",
            &(),
        )
        .await?
        .body()
        .deserialize()
    })?;
    let mut best = None;
    for name in names {
        let Some(source) = name.strip_prefix(PREFIX) else {
            continue;
        };
        if !filter.matches_with_options(source, exclude_browsers)
            || (exclude_browsers
                && source
                    .split('.')
                    .any(|part| part.eq_ignore_ascii_case("zen")))
        {
            continue;
        }
        if stopped(stop) {
            return Err(
                std::io::Error::new(std::io::ErrorKind::Interrupted, "MPRIS stopped").into(),
            );
        }
        let owner: String = match bounded(async {
            conn.call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetNameOwner",
                &name,
            )
            .await?
            .body()
            .deserialize()
        }) {
            Ok(owner) => owner,
            Err(_) => continue,
        };
        if stopped(stop) {
            return Err(
                std::io::Error::new(std::io::ErrorKind::Interrupted, "MPRIS stopped").into(),
            );
        }
        // Query the unique owner, not the well-known name, to prevent mixing
        // metadata from different instances during service replacement.
        let properties = bounded(async {
            conn.call_method(
                Some(owner.as_str()),
                PATH,
                Some("org.freedesktop.DBus.Properties"),
                "GetAll",
                &PLAYER,
            )
            .await?
            .body()
            .deserialize::<Properties>()
        });
        if let Ok(properties) = properties
            && let Some(sample) = parse_sample(source, owner, properties)
            && best
                .as_ref()
                .is_none_or(|current| preferred(&sample, current, previous))
        {
            best = Some(sample);
        }
    }
    Ok(best)
}

fn preferred(candidate: &Sample, current: &Sample, previous: Option<&(String, String)>) -> bool {
    fn rank(state: MediaPlaybackState) -> u8 {
        match state {
            MediaPlaybackState::Playing => 2,
            MediaPlaybackState::Paused => 1,
            MediaPlaybackState::Stopped => 0,
        }
    }
    let key = |sample: &Sample| {
        (
            rank(sample.snapshot.state),
            previous.is_some_and(|(source, owner)| {
                *source == sample.snapshot.source_app_id && *owner == sample.owner
            }),
        )
    };
    key(candidate) > key(current)
        || (key(candidate) == key(current)
            && candidate.snapshot.source_app_id < current.snapshot.source_app_id)
}

fn parse_sample(source: &str, owner: String, mut properties: Properties) -> Option<Sample> {
    let state = match properties
        .get("PlaybackStatus")
        .and_then(|v| <&str>::try_from(v).ok())?
    {
        "Playing" => MediaPlaybackState::Playing,
        "Paused" => MediaPlaybackState::Paused,
        "Stopped" => MediaPlaybackState::Stopped,
        _ => return None,
    };
    let mut metadata = properties
        .remove("Metadata")
        .and_then(|v| Properties::try_from(v).ok())
        .unwrap_or_default();
    let duration_sec = micros(metadata.get("mpris:length")).unwrap_or_default();
    let position = micros(properties.get("Position"));
    let rate = if position.is_some() {
        properties.get("Rate").map_or(1.0, |value| {
            f64::try_from(value)
                .ok()
                .filter(|rate| rate.is_finite())
                .unwrap_or(0.0)
        })
    } else {
        0.0
    };
    let track = metadata
        .get("mpris:trackid")
        .and_then(|v| <&ObjectPath<'_>>::try_from(v).ok())
        .map_or_else(String::new, ToString::to_string);
    Some(Sample {
        snapshot: MediaMetadataSnapshot {
            title: take_string(&mut metadata, "xesam:title"),
            artist: take_artists(&mut metadata, "xesam:artist"),
            album_title: take_string(&mut metadata, "xesam:album"),
            album_artist: take_artists(&mut metadata, "xesam:albumArtist"),
            source_app_id: source.into(),
            state,
            position_sec: clamp_position(position.unwrap_or_default(), duration_sec),
            duration_sec,
            ..Default::default()
        },
        owner,
        track,
        rate,
        sampled_at: Instant::now(),
    })
}

fn micros(value: Option<&OwnedValue>) -> Option<f64> {
    let value = i64::try_from(value?).ok()?;
    (value >= 0).then(|| value as f64 / 1_000_000.0)
}

fn take_string(metadata: &mut Properties, key: &str) -> String {
    metadata
        .remove(key)
        .and_then(|v| String::try_from(v).ok())
        .unwrap_or_default()
}

fn take_artists(metadata: &mut Properties, key: &str) -> String {
    metadata
        .remove(key)
        .and_then(|v| Vec::<String>::try_from(v).ok())
        .unwrap_or_default()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::{Str, Value};

    fn string(value: &str) -> OwnedValue {
        Str::from(value).into()
    }

    fn sample(source: &str, status: &str, position: i64) -> Sample {
        parse_sample(
            source,
            ":1.1".into(),
            HashMap::from([
                ("PlaybackStatus".into(), string(status)),
                ("Position".into(), position.into()),
                ("Rate".into(), 1.0.into()),
            ]),
        )
        .unwrap()
    }

    #[test]
    fn parses_metadata_and_microseconds_without_artwork() {
        let metadata = Properties::from([
            ("xesam:title".into(), string("Track")),
            (
                "xesam:artist".into(),
                OwnedValue::try_from(Value::from(vec!["One", "Two"])).unwrap(),
            ),
            ("xesam:album".into(), string("Album")),
            (
                "xesam:albumArtist".into(),
                OwnedValue::try_from(Value::from(vec!["Band"])).unwrap(),
            ),
            ("mpris:length".into(), 15_000_000_i64.into()),
            (
                "mpris:trackid".into(),
                OwnedValue::from(ObjectPath::try_from("/track/one").unwrap()),
            ),
            ("mpris:artUrl".into(), string("https://invalid.example/art")),
        ]);
        let sample = parse_sample(
            "spotify",
            ":1.2".into(),
            HashMap::from([
                ("PlaybackStatus".into(), string("Paused")),
                ("Position".into(), 4_500_000_i64.into()),
                ("Metadata".into(), metadata.into()),
            ]),
        )
        .unwrap();
        assert_eq!(sample.snapshot.title, "Track");
        assert_eq!(sample.snapshot.artist, "One, Two");
        assert_eq!(sample.snapshot.album_title, "Album");
        assert_eq!(sample.snapshot.album_artist, "Band");
        assert_eq!(sample.snapshot.source_app_id, "spotify");
        assert_eq!(sample.snapshot.state, MediaPlaybackState::Paused);
        assert_eq!(sample.snapshot.position_sec, 4.5);
        assert_eq!(sample.snapshot.duration_sec, 15.0);
        assert_eq!(sample.track, "/track/one");
        assert!(sample.snapshot.thumbnail_bytes.is_none());
    }

    #[test]
    fn malformed_properties_are_safe() {
        assert!(parse_sample("bad", ":1.1".into(), HashMap::new()).is_none());
        let sample = parse_sample(
            "bad",
            ":1.1".into(),
            HashMap::from([
                ("PlaybackStatus".into(), string("Playing")),
                ("Position".into(), (-1_i64).into()),
                ("Metadata".into(), string("invalid map")),
                ("Rate".into(), f64::NAN.into()),
            ]),
        )
        .unwrap();
        assert!(sample.snapshot.title.is_empty());
        assert_eq!(
            sample.position_at(sample.sampled_at + Duration::from_secs(10)),
            0.0
        );
        assert_eq!(sample.snapshot.duration_sec, 0.0);
        assert_eq!(micros(Some(&string("12"))), None);
    }

    #[test]
    fn playback_rate_and_clamping() {
        let mut sample = sample("player", "Playing", 2_000_000);
        sample.snapshot.duration_sec = 6.0;
        sample.rate = 2.0;
        let now = sample.sampled_at + Duration::from_secs(3);
        assert_eq!(sample.position_at(now), 6.0);
        sample.rate = -1.0;
        assert_eq!(sample.position_at(now), 0.0);
        sample.snapshot.state = MediaPlaybackState::Paused;
        assert_eq!(sample.position_at(now), 2.0);
        sample.snapshot.state = MediaPlaybackState::Stopped;
        assert_eq!(sample.position_at(now), 2.0);
        sample.snapshot.state = MediaPlaybackState::Playing;
        sample.rate = 1.0;
        sample.snapshot.duration_sec = 0.0;
        assert_eq!(sample.position_at(now), 5.0);
        sample.rate = f64::MAX;
        assert_eq!(sample.position_at(now), 2.0);
    }

    #[test]
    fn selection_is_stable_and_prefers_playing() {
        let alpha = sample("alpha", "Playing", 0);
        let beta = sample("beta", "Playing", 0);
        let paused = sample("beta", "Paused", 0);
        let previous = ("beta".into(), ":1.1".into());
        assert!(preferred(&alpha, &beta, None));
        assert!(!preferred(&alpha, &beta, Some(&previous)));
        assert!(preferred(&alpha, &paused, Some(&previous)));
        assert!(!preferred(&paused, &alpha, Some(&previous)));
    }

    #[test]
    fn revisions_are_independent_and_clear_once() {
        let mut shared = Shared::default();
        assert_eq!((shared.metadata_rev, shared.timeline_rev), (0, 0));
        shared.publish(Sample::default());
        shared.publish(Sample::default());
        assert_eq!((shared.metadata_rev, shared.timeline_rev), (1, 1));
        shared.publish(sample("player", "Paused", 1_000_000));
        assert_eq!((shared.metadata_rev, shared.timeline_rev), (2, 2));
        shared.publish(sample("player", "Paused", 2_000_000));
        assert_eq!((shared.metadata_rev, shared.timeline_rev), (2, 3));
        shared.publish(sample("player", "Paused", 2_000_000));
        assert_eq!((shared.metadata_rev, shared.timeline_rev), (2, 3));
        let mut next = sample("player", "Paused", 2_000_000);
        next.track = "/track/new".into();
        shared.publish(next);
        assert_eq!((shared.metadata_rev, shared.timeline_rev), (3, 4));
        let mut replacement = sample("player", "Paused", 2_000_000);
        replacement.track = "/track/new".into();
        replacement.owner = ":1.2".into();
        shared.publish(replacement);
        assert_eq!((shared.metadata_rev, shared.timeline_rev), (4, 5));
        shared.publish(Sample::default());
        shared.publish(Sample::default());
        assert_eq!((shared.metadata_rev, shared.timeline_rev), (5, 6));
    }

    #[test]
    fn request_timeout_is_bounded() {
        let start = Instant::now();
        let result = bounded(std::future::pending::<zbus::Result<()>>());
        assert!(result.is_err());
        assert!(start.elapsed() < REQUEST_TIMEOUT + Duration::from_secs(2));
    }
}
