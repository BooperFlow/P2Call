//! Звуковое ядро: захват с любого устройства, обработка голоса, сведение собеседников.
//!
//! Внутри всё работает на 48 кГц кадрами по 10 мс — столько же ждут WebRTC и RNNoise.

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "linux")]
mod app_sound;
#[cfg(any(windows, all(test, not(target_os = "android"))))]
mod asio;
#[cfg(not(target_os = "android"))]
mod channels;
mod cues;
mod deep_filter;
#[cfg(not(target_os = "android"))]
mod devices;
mod dsp;
mod engine;
#[cfg(target_os = "macos")]
mod mac_sound;
mod mixer;
#[cfg(windows)]
mod process_loopback;
#[cfg(target_os = "linux")]
mod pulse;
mod resample;
#[cfg(target_os = "ios")]
mod session;
mod speech;

#[cfg(target_os = "android")]
pub use android::{list_devices, routes, sounds};
pub use cues::Cue;
#[cfg(not(target_os = "android"))]
pub use devices::{list_devices, sounds};
pub use dsp::VoiceChain;
pub use engine::{AudioCallbacks, AudioEngine};
pub use mixer::Mixer;
pub use resample::Resampler;

pub const SAMPLE_RATE: u32 = 48_000;
/// Сэмплов на канал в кадре 10 мс.
pub const FRAME: usize = 480;

pub(crate) fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

pub(crate) fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0, |m, s| m.max(s.abs()))
}

pub(crate) fn to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16
}
