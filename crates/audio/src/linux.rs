//! Linux placeholders for loopback capture and other-app audio detection until PipeWire support.

use crate::fft::AudioSpectrumSnapshot;

/// Linux placeholder for the WASAPI loopback capture; always reports a silent spectrum.
pub struct WasapiLoopbackCapture;

impl WasapiLoopbackCapture {
    /// Returns a placeholder capture that never produces audio (PipeWire capture is a later slice).
    #[must_use]
    pub fn start() -> Self {
        tracing::debug!("audio loopback capture is not supported on Linux yet; reporting silence");
        Self
    }

    /// Accepts a pause request and ignores it (there is no capture stream to pause).
    pub fn set_paused(&self, _paused: bool) {}

    /// Returns an all-zero silent spectrum snapshot.
    #[must_use]
    pub fn snapshot(&self) -> AudioSpectrumSnapshot {
        AudioSpectrumSnapshot::default()
    }

    /// Does nothing (there is no background thread to stop).
    pub fn stop(&mut self) {}
}

/// Linux placeholder for the other-application audio detector; never reports playback.
pub struct OtherAudioMonitor;

impl OtherAudioMonitor {
    /// Returns a placeholder monitor (per-application session detection is a later slice).
    #[must_use]
    pub fn start() -> Self {
        tracing::debug!("other-app audio detection is not supported on Linux yet");
        Self
    }

    /// Same placeholder as [`Self::start`]; there is nothing to ignore yet.
    #[must_use]
    pub fn start_ignoring(_ignored: Vec<String>) -> Self {
        Self::start()
    }

    /// Always returns `false`.
    #[must_use]
    pub fn is_other_app_playing(&self) -> bool {
        false
    }

    /// Does nothing (there is no background thread to stop).
    pub fn stop(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_capture_is_always_silent() {
        let mut cap = WasapiLoopbackCapture::start();
        cap.set_paused(false);
        let snap = cap.snapshot();
        assert!(snap.is_silent());
        assert_eq!(snap.peak, 0.0);
        cap.stop();
    }

    #[test]
    fn other_audio_monitor_never_reports_playback() {
        assert!(!OtherAudioMonitor::start().is_other_app_playing());
    }
}
