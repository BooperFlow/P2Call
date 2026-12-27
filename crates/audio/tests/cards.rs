//! Каналы звуковых карт в Linux. Карты поддельные, их даёт .github/sound-cards.sh, а без него
//! проверкам делать нечего.
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread;
use std::time::{Duration, Instant};

use p2c_audio::{AudioCallbacks, AudioEngine};
use p2c_shared::{AudioSettings, NoiseSuppression, VoiceProcessing};
use parking_lot::Mutex;

const RATE: usize = 48_000;
const LOUD: f32 = 0.2;
/// Свой тон у каждого входа карты.
const TONES: [f32; 4] = [400.0, 700.0, 1100.0, 1700.0];

static ONE_BY_ONE: Mutex<()> = Mutex::new(());

fn cards() -> Option<PathBuf> {
    std::env::var_os("P2CALL_CARDS").map(PathBuf::from)
}

/// Громкость тона в звуке: `LOUD` — дошёл целиком.
fn volume(samples: &[f32], hz: f32) -> f32 {
    let (mut re, mut im) = (0.0, 0.0);
    for (i, sample) in samples.iter().enumerate() {
        let turn = (i as f32 * hz / RATE as f32).fract() * std::f32::consts::TAU;
        re += sample * turn.cos();
        im += sample * turn.sin();
    }
    2.0 * re.hypot(im) / samples.len() as f32
}

/// Звучит на входах карты, пока не бросят.
struct Sound(Arc<AtomicBool>, Vec<thread::JoinHandle<()>>);

impl Sound {
    fn on(inputs: &[(&str, &'static [f32])]) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let play = |(card, tones): &(&str, &'static [f32])| {
            let (stop, tones) = (stop.clone(), *tones);
            let mut pipe =
                OpenOptions::new().write(true).open(cards().unwrap().join(card)).unwrap();
            thread::spawn(move || {
                let started = Instant::now();
                let mut at = 0;
                while !stop.load(Relaxed) {
                    let mut part = Vec::new();
                    for i in at..at + RATE / 100 {
                        for hz in tones {
                            let turn = (i as f32 * hz / RATE as f32).fract();
                            let sample = (turn * std::f32::consts::TAU).sin() * LOUD;
                            part.extend(sample.to_le_bytes());
                        }
                    }
                    pipe.write_all(&part).unwrap();
                    at += RATE / 100;
                    let due = Duration::from_millis(at as u64 * 1000 / RATE as u64);
                    thread::sleep(due.saturating_sub(started.elapsed()));
                }
            })
        };
        let threads = inputs.iter().map(play).collect();
        Self(stop, threads)
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
        self.1.drain(..).for_each(|thread| thread.join().unwrap());
    }
}

struct Talk {
    engine: AudioEngine,
    said: Arc<Mutex<Vec<f32>>>,
    troubles: Arc<Mutex<Vec<String>>>,
}

fn settings(input: &str, output: &str, mix: Option<&[f32]>) -> AudioSettings {
    let id = |name: &str| format!("pulseaudio:{name}");
    AudioSettings {
        input: Some(id(input)),
        output: Some(id(output)),
        channels: mix.map(|mix| (id(input), mix.to_vec())).into_iter().collect::<BTreeMap<_, _>>(),
        processing: VoiceProcessing {
            noise: NoiseSuppression::Off,
            echo_cancellation: false,
            even_volume: false,
            gate: false,
            compressor: false,
            high_pass_hz: 0.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

impl Talk {
    fn start(settings: &AudioSettings) -> Self {
        let (said, troubles) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let (voice, error) = (said.clone(), troubles.clone());
        let callbacks = AudioCallbacks {
            voice: Box::new(move |samples| {
                voice.lock().extend(samples.iter().map(|sample| f32::from(*sample) / 32768.0));
            }),
            system: Box::new(|_| {}),
            level: Box::new(|_| {}),
            devices_changed: Box::new(|| {}),
            error: Box::new(move |text| error.lock().push(text)),
        };
        let engine = AudioEngine::new(settings, callbacks);
        engine.set_in_call(true);
        Self { engine, said, troubles }
    }

    /// Какой громкости собеседник слышит каждый из тонов.
    fn heard(&self) -> [f32; 4] {
        thread::sleep(Duration::from_millis(1200));
        self.said.lock().clear();
        thread::sleep(Duration::from_millis(700));
        let said = std::mem::take(&mut *self.said.lock());
        assert!(
            said.len() > RATE / 4,
            "звука {} из {}",
            said.len(),
            self.troubles.lock().join(", ")
        );
        TONES.map(|hz| volume(&said[said.len() - RATE / 4..], hz))
    }
}

#[track_caller]
fn same(heard: [f32; 4], wanted: [f32; 4]) {
    let close = heard.iter().zip(wanted).all(|(one, two)| (one - two * LOUD).abs() < 0.02);
    assert!(close, "слышно {heard:.2?}, а должно {:.2?}", wanted.map(|part| part * LOUD));
}

#[test]
fn channels_of_an_ordinary_card() {
    let (Some(_), _alone) = (cards(), ONE_BY_ONE.lock()) else { return };
    let _sound = Sound::on(&[("stereo", &TONES[..2])]);
    let talk = Talk::start(&settings("stereo", "stereo-out", None));
    same(talk.heard(), [0.5, 0.5, 0.0, 0.0]);
    talk.engine.apply(&settings("stereo", "stereo-out", Some(&[0.0, 1.5])));
    same(talk.heard(), [0.0, 1.5, 0.0, 0.0]);
}

#[test]
fn channels_without_names() {
    let (Some(_), _alone) = (cards(), ONE_BY_ONE.lock()) else { return };
    let _sound = Sound::on(&[("studio", &TONES)]);
    let talk = Talk::start(&settings("studio", "stereo-out", Some(&[1.0, 0.0, 0.0, 0.0])));
    same(talk.heard(), [1.0, 0.0, 0.0, 0.0]);
    talk.engine.apply(&settings("studio", "stereo-out", Some(&[0.0, 0.5, 0.0, 1.0])));
    same(talk.heard(), [0.0, 0.5, 0.0, 1.0]);
}

#[test]
fn inputs_that_the_system_shows_apart() {
    let (Some(_), _alone) = (cards(), ONE_BY_ONE.lock()) else { return };
    let _sound = Sound::on(&[("split.Mic1", &TONES[..1]), ("split.Mic2", &TONES[1..2])]);
    let talk = Talk::start(&settings("split.Mic1", "stereo-out", None));
    // Пока соседа не выбрали, его не слышно.
    same(talk.heard(), [1.0, 0.0, 0.0, 0.0]);
    let channels = talk.engine.microphone_channels().unwrap();
    assert!(channels.open && channels.own == 1);
    assert_eq!(channels.names, ["Input 1", "Input 2"]);
    assert!(channels.peaks.iter().all(|peak| (peak - LOUD).abs() < 0.02), "{:?}", channels.peaks);

    talk.engine.apply(&settings("split.Mic1", "stereo-out", Some(&[1.0, 1.5])));
    same(talk.heard(), [1.0, 1.5, 0.0, 0.0]);
    // Другой микрофон той же карты: порядок каналов у него свой.
    talk.engine.apply(&settings("split.Mic2", "stereo-out", Some(&[1.0, 0.0])));
    same(talk.heard(), [0.0, 1.0, 0.0, 0.0]);
    talk.engine.set_in_call(false);
    thread::sleep(Duration::from_millis(300));
    let channels = talk.engine.microphone_channels().unwrap();
    assert!(!channels.open);
    assert_eq!(channels.names, ["Input 2", "Input 1"]);
}

/// Своя смесь не должна дрожать: соседний вход приходит отдельным потоком.
#[test]
fn neighbours_do_not_crackle() {
    let (Some(_), _alone) = (cards(), ONE_BY_ONE.lock()) else { return };
    let _sound = Sound::on(&[("split.Mic1", &TONES[..1]), ("split.Mic2", &TONES[1..2])]);
    let talk = Talk::start(&settings("split.Mic1", "stereo-out", Some(&[0.0, 1.0])));
    thread::sleep(Duration::from_millis(1500));
    talk.said.lock().clear();
    thread::sleep(Duration::from_secs(4));
    let said = std::mem::take(&mut *talk.said.lock());
    let parts: Vec<f32> =
        said.as_chunks::<{ RATE / 20 }>().0.iter().map(|part| volume(part, TONES[1])).collect();
    let torn = parts.iter().filter(|part| (*part - LOUD).abs() > 0.02).count();
    assert!(torn == 0, "порвано {torn} кусков из {}: {parts:.2?}", parts.len());
}

/// Что играет в колонках карты: по списку отсчётов на канал.
fn played(card: &str, channels: usize) -> Vec<Vec<f32>> {
    // Сервер открыл его на запись сам, а мы только читаем и не ждём.
    let mut pipe = OpenOptions::new()
        .read(true)
        .custom_flags(0o4000)
        .open(cards().unwrap().join(card))
        .unwrap();
    let (mut bytes, mut part) = (Vec::new(), vec![0; 65536]);
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(1500) {
        match pipe.read(&mut part) {
            Ok(got) => bytes.extend(&part[..got]),
            Err(_) => thread::sleep(Duration::from_millis(5)),
        }
        // Первое — это звук, накопленный раньше.
        if started.elapsed() < Duration::from_millis(500) {
            bytes.clear();
        }
    }
    let samples: Vec<f32> =
        bytes.as_chunks().0.iter().map(|one| f32::from_le_bytes(*one)).collect();
    (0..channels).map(|i| samples.iter().skip(i).step_by(channels).copied().collect()).collect()
}

#[test]
fn voice_is_heard_on_every_kind_of_output() {
    let (Some(_), _alone) = (cards(), ONE_BY_ONE.lock()) else { return };
    let _sound = Sound::on(&[("stereo", &TONES[..2])]);
    let mix = Some(&[1.0, 0.0][..]);
    let talk = Talk::start(&settings("stereo", "stereo-out", mix));
    talk.engine.set_mic_test(true);
    for (card, channels) in [("stereo-out", 2), ("studio-out", 4), ("mono-out", 1)] {
        talk.engine.apply(&settings("stereo", card, mix));
        thread::sleep(Duration::from_millis(1000));
        let sound = played(card, channels);
        let heard: Vec<f32> = sound
            .iter()
            .map(|side| volume(&side[side.len().saturating_sub(RATE / 4)..], TONES[0]))
            .collect();
        for (side, volume) in heard.iter().enumerate() {
            let wanted = if side < 2 { LOUD } else { 0.0 };
            assert!((volume - wanted).abs() < 0.03, "{card}: {heard:.2?}");
        }
    }
}
