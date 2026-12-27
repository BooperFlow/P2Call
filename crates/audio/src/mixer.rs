//! Сведение собеседников в одно стерео с отдельной громкостью на каждого.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use crate::{FRAME, SAMPLE_RATE, peak};

/// Сколько накопить перед стартом, чтобы пережить неровный приход пакетов.
const PREBUFFER: usize = 4 * FRAME * 2;
/// Больше этого не копим: задержка в разговоре хуже короткого щелчка.
const MAX_BUFFER: usize = 20 * FRAME * 2;

const SPEAKING_PEAK: f32 = 0.012;
const SPEAKING_HOLD: Duration = Duration::from_millis(300);

struct Source {
    /// Стерео, чередующиеся каналы, 48 кГц.
    samples: VecDeque<f32>,
    playing: bool,
    volume: f32,
    /// Громкость, до которой доехали, — чтобы регулятор не щёлкал.
    current: f32,
    last_voice: Option<Instant>,
    /// На сколько ещё придержать звук, в отсчётах: стриму, чья картинка идёт с задержкой.
    held: usize,
}

impl Source {
    fn new(volume: f32) -> Self {
        Self {
            samples: VecDeque::with_capacity(MAX_BUFFER + FRAME * 2),
            playing: false,
            volume,
            current: volume,
            last_voice: None,
            held: 0,
        }
    }
}

/// Источник — SSRC участника в звонке.
#[derive(Default)]
pub struct Mixer {
    sources: HashMap<u32, Source>,
    volumes: HashMap<u32, f32>,
    delays: HashMap<u32, usize>,
}

impl Mixer {
    /// Принимает стереокадр i16 (чередующиеся каналы, 48 кГц).
    pub fn push(&mut self, ssrc: u32, stereo: &[i16]) {
        let volume = self.volumes.get(&ssrc).copied().unwrap_or(1.0);
        let source = self.sources.entry(ssrc).or_insert_with(|| Source::new(volume));
        source.held = self.delays.get(&ssrc).copied().unwrap_or(0);
        let start = source.samples.len();
        source.samples.extend(stereo.iter().map(|s| *s as f32 / 32768.0));
        let loudest = source.samples.iter().skip(start).fold(0.0f32, |m, s| m.max(s.abs()));
        if loudest > SPEAKING_PEAK {
            source.last_voice = Some(Instant::now());
        }
        if source.samples.len() > MAX_BUFFER + source.held {
            let extra = source.samples.len() - PREBUFFER - source.held;
            source.samples.drain(..extra);
        }
    }

    pub fn set_volume(&mut self, ssrc: u32, volume: f32) {
        self.volumes.insert(ssrc, volume);
        if let Some(source) = self.sources.get_mut(&ssrc) {
            source.volume = volume;
        }
    }

    /// Придерживает звук на `millis`, чтобы он не обгонял картинку.
    pub fn set_delay(&mut self, ssrc: u32, millis: u32) {
        let frames = (millis / 10).min(100) as usize;
        self.delays.insert(ssrc, frames * FRAME * 2);
    }

    pub fn remove(&mut self, ssrc: u32) {
        self.delays.remove(&ssrc);
        self.sources.remove(&ssrc);
        self.volumes.remove(&ssrc);
    }

    pub fn clear(&mut self) {
        self.sources.clear();
        self.volumes.clear();
        self.delays.clear();
    }

    pub fn speaking(&self) -> Vec<u32> {
        self.sources
            .iter()
            .filter(|(_, s)| s.last_voice.is_some_and(|t| t.elapsed() < SPEAKING_HOLD))
            .map(|(ssrc, _)| *ssrc)
            .collect()
    }

    /// Сводит следующие 10 мс.
    pub fn render(&mut self, out: &mut [f32; FRAME * 2], master: f32) {
        out.fill(0.0);
        for source in self.sources.values_mut() {
            if !source.playing {
                if source.samples.len() < PREBUFFER + source.held {
                    continue;
                }
                source.playing = true;
            }
            let step = (source.volume - source.current) / FRAME as f32;
            for pair in out.as_chunks_mut::<2>().0 {
                let (Some(left), Some(right)) =
                    (source.samples.pop_front(), source.samples.pop_front())
                else {
                    // Буфер опустел — копим заново, а не заикаемся на каждом пакете.
                    source.playing = false;
                    break;
                };
                source.current += step;
                pair[0] += left * source.current;
                pair[1] += right * source.current;
            }
            source.current = source.volume;
        }
        out.iter_mut().for_each(|s| *s *= master);
        // Несколько громких людей сразу могут превысить 0 дБ: опускаем кадр целиком.
        let loudest = peak(out);
        if loudest > 1.0 {
            out.iter_mut().for_each(|s| *s /= loudest);
        }
    }
}

const _: () = assert!(SAMPLE_RATE as usize / 100 == FRAME);

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(value: i16) -> [i16; FRAME * 2] {
        [value; FRAME * 2]
    }

    #[test]
    fn mixes_with_individual_volumes() {
        let mut mixer = Mixer::default();
        mixer.set_volume(1, 0.5);
        for _ in 0..4 {
            mixer.push(1, &frame(16384));
            mixer.push(2, &frame(8192));
        }
        let mut out = [0.0; FRAME * 2];
        mixer.render(&mut out, 1.0);
        assert!((out[100] - 0.5).abs() < 1e-3, "0.5*0.5 + 0.25*1.0, вышло {}", out[100]);
        mixer.render(&mut out, 0.5);
        assert!((out[100] - 0.25).abs() < 1e-3);
    }

    #[test]
    fn waits_for_prebuffer_and_recovers_after_underrun() {
        let mut mixer = Mixer::default();
        let mut out = [0.0; FRAME * 2];
        mixer.push(1, &frame(10_000));
        mixer.render(&mut out, 1.0);
        assert_eq!(peak(&out), 0.0);
        for _ in 0..3 {
            mixer.push(1, &frame(10_000));
        }
        for _ in 0..4 {
            mixer.render(&mut out, 1.0);
            assert!(peak(&out) > 0.0);
        }
        mixer.render(&mut out, 1.0);
        assert_eq!(peak(&out), 0.0);
    }

    #[test]
    fn sound_waits_for_a_late_picture() {
        let mut mixer = Mixer::default();
        mixer.set_delay(1, 100);
        let mut out = [0.0; FRAME * 2];
        for _ in 0..13 {
            mixer.push(1, &frame(10_000));
            mixer.render(&mut out, 1.0);
            assert_eq!(peak(&out), 0.0, "40 мс обычного запаса и ещё 100");
        }
        for _ in 0..500 {
            mixer.push(1, &frame(10_000));
            mixer.render(&mut out, 1.0);
            assert!(peak(&out) > 0.0);
        }
        assert_eq!(mixer.sources[&1].samples.len(), 13 * FRAME * 2, "задержка не растёт");
        mixer.remove(1);
        assert!(mixer.delays.is_empty());
    }

    #[test]
    fn delay_is_bounded_and_loud_mix_does_not_clip() {
        let mut mixer = Mixer::default();
        for _ in 0..500 {
            mixer.push(1, &frame(i16::MAX));
            mixer.push(2, &frame(i16::MAX));
        }
        assert!(mixer.sources[&1].samples.len() <= MAX_BUFFER);
        let mut out = [0.0; FRAME * 2];
        mixer.render(&mut out, 2.0);
        assert!(peak(&out) <= 1.0);
    }

    #[test]
    fn reports_only_loud_sources_as_speaking() {
        let mut mixer = Mixer::default();
        mixer.push(1, &frame(5_000));
        mixer.push(2, &frame(10));
        assert_eq!(mixer.speaking(), [1]);
    }
}
