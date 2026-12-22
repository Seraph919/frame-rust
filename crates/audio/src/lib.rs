//! WASAPI loopback audio capture and FFT spectrum extraction matching
//! Wallpaper Engine's 128-band stereo audio array format.

pub mod fft;
#[cfg(target_os = "linux")]
mod linux;
#[cfg_attr(target_os = "linux", path = "mpris.rs")]
#[cfg_attr(
    all(not(windows), not(target_os = "linux")),
    path = "media_unsupported.rs"
)]
pub mod media;
mod media_types;
pub mod sound;
#[cfg_attr(not(windows), path = "wasapi_unsupported.rs")]
pub mod wasapi;

pub use fft::{AudioSpectrumSnapshot, BANDS_PER_CHANNEL, FFT_SIZE, SpectrumAnalyzer};
#[cfg(target_os = "linux")]
pub use linux::{OtherAudioMonitor, WasapiLoopbackCapture};
pub use media::SmtcMediaMonitor;
pub use media::{
    MediaMetadataSnapshot, MediaPlaybackState, MediaSourceFilter, MediaTransportCommand,
};
pub use sound::{SceneSoundPlayer, SoundLayerSpec, SoundPlaybackMode};
#[cfg(not(target_os = "linux"))]
pub use wasapi::{OtherAudioMonitor, WasapiLoopbackCapture};

/// Returns the crate identifier for smoke testing the workspace layout.
#[must_use]
pub const fn crate_name() -> &'static str {
    "frame-audio"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_smoke_test() {
        assert_eq!(crate_name(), "frame-audio");
    }
}
