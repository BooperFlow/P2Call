//! Показывает устройства и две секунды слушает микрофон: `cargo run -p p2c-audio --example devices`.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::Duration;

use p2c_audio::{AudioCallbacks, AudioEngine, list_devices};
use p2c_shared::AudioSettings;

static FRAMES: AtomicU32 = AtomicU32::new(0);
static SYSTEM: AtomicU32 = AtomicU32::new(0);
static LEVELS: AtomicU32 = AtomicU32::new(0);

fn main() {
    tracing_subscriber::fmt().with_max_level(tracing::Level::INFO).init();
    let devices = list_devices();
    println!("{devices:#?}");
    let engine = AudioEngine::new(
        &AudioSettings::default(),
        AudioCallbacks {
            voice: Box::new(|_| {
                FRAMES.fetch_add(1, Relaxed);
            }),
            system: Box::new(|_| {
                SYSTEM.fetch_add(1, Relaxed);
            }),
            level: Box::new(|_| {
                LEVELS.fetch_add(1, Relaxed);
            }),
            devices_changed: Box::new(|| println!("устройства изменились")),
            error: Box::new(|e| println!("ошибка: {e}")),
        },
    );
    engine.set_in_call(true);
    engine.set_system_capture(p2c_audio::sounds().first().map(|d| d.id.clone()));
    std::thread::sleep(Duration::from_secs(2));
    println!(
        "за 2 с при открытом микрофоне: голос {FRAMES:?}, система {SYSTEM:?}, уровни {LEVELS:?}"
    );
    engine.set_muted(true);
    std::thread::sleep(Duration::from_millis(100));
    let before = FRAMES.load(Relaxed);
    std::thread::sleep(Duration::from_secs(1));
    println!("кадров голоса при заглушении: {}", FRAMES.load(Relaxed) - before);
}
