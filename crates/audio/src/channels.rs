//! Каналы звуковой карты: сколько громкости взять у каждого, чтобы вместе они стали микрофоном.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};

use p2c_shared::{MAX_CHANNELS, MicChannels};
use parking_lot::Mutex;

/// Что известно о микрофоне и о смесях всех, что настраивали.
#[derive(Default)]
struct Known {
    device: String,
    names: Vec<String>,
    mixes: BTreeMap<String, Vec<f32>>,
}

/// Читает его поток драйвера, которому нельзя ни ждать, ни выделять память.
pub(crate) struct Channels {
    open: AtomicBool,
    /// Каналов у самого микрофона; дальше идут соседние входы той же карты.
    own: AtomicUsize,
    chosen: AtomicBool,
    gains: [AtomicU32; MAX_CHANNELS],
    peaks: [AtomicU32; MAX_CHANNELS],
    known: Mutex<Known>,
}

impl Channels {
    pub fn new(mixes: BTreeMap<String, Vec<f32>>) -> Self {
        Self {
            open: AtomicBool::new(false),
            own: AtomicUsize::new(0),
            chosen: AtomicBool::new(false),
            gains: [const { AtomicU32::new(0) }; MAX_CHANNELS],
            peaks: [const { AtomicU32::new(0) }; MAX_CHANNELS],
            known: Mutex::new(Known { mixes, ..Default::default() }),
        }
    }

    /// Микрофон открыли: `names` — подписи всех каналов, `own` — сколько из них его собственные.
    pub fn opened(&self, device: Option<&str>, own: usize, mut names: Vec<String>) {
        names.truncate(MAX_CHANNELS);
        let mut known = self.known.lock();
        known.device = device.unwrap_or_default().to_owned();
        known.names = names;
        drop(known);
        self.own.store(own, Relaxed);
        self.peaks.iter().for_each(|peak| peak.store(0, Relaxed));
        self.choose();
        self.open.store(true, Relaxed);
    }

    pub fn closed(&self) {
        self.open.store(false, Relaxed);
    }

    pub fn configure(&self, mixes: &BTreeMap<String, Vec<f32>>) {
        self.known.lock().mixes.clone_from(mixes);
        self.choose();
    }

    fn choose(&self) {
        let known = self.known.lock();
        let mix = known.mixes.get(&known.device);
        for (index, gain) in self.gains.iter().enumerate() {
            let wanted = mix.and_then(|mix| mix.get(index)).copied().unwrap_or(0.0);
            let wanted = if wanted.is_finite() { wanted.clamp(0.0, 2.0) } else { 0.0 };
            gain.store(wanted.to_bits(), Relaxed);
        }
        self.chosen.store(mix.is_some_and(|mix| !mix.is_empty()), Relaxed);
    }

    /// `None` — микрофон закрыт.
    pub fn view(&self) -> Option<MicChannels> {
        let known = self.known.lock();
        let peak = |peak: &AtomicU32| f32::from_bits(peak.swap(0, Relaxed)).min(1.0);
        self.open.load(Relaxed).then(|| MicChannels {
            device: known.device.clone(),
            mix: known.mixes.get(&known.device).cloned().unwrap_or_default(),
            peaks: self.peaks[..known.names.len()].iter().map(peak).collect(),
            names: known.names.clone(),
            own: self.own.load(Relaxed),
            open: true,
        })
    }

    /// То же о микрофоне, который ещё не открывали.
    #[cfg(target_os = "linux")]
    pub fn unopened(&self, device: String, own: usize, names: Vec<String>) -> MicChannels {
        let mix = self.known.lock().mixes.get(&device).cloned().unwrap_or_default();
        MicChannels { device, mix, peaks: vec![0.0; names.len()], names, own, open: false }
    }

    /// Сводит один отсчёт всех каналов в один. Своей смеси нет — собственные каналы поровну.
    pub fn mix(&self, samples: impl Iterator<Item = f32>) -> f32 {
        let (own, chosen) = (self.own.load(Relaxed), self.chosen.load(Relaxed));
        let mut sum = 0.0;
        for (index, sample) in samples.enumerate() {
            let gain = self.peaks.get(index).map(|peak| {
                // Положительные дробные числа сравниваются так же, как их биты.
                peak.fetch_max(sample.abs().to_bits(), Relaxed);
                f32::from_bits(self.gains[index].load(Relaxed))
            });
            sum += match chosen {
                true => sample * gain.unwrap_or(0.0),
                false if index < own => sample,
                false => 0.0,
            };
        }
        if chosen { sum } else { sum / own.max(1) as f32 }
    }
}

/// Подписи каналов: сначала свои, потом соседей. Пусто — хватит и номера.
pub(crate) fn labels(inputs: &[(String, usize)]) -> Vec<String> {
    if let [(_, own)] = inputs {
        return vec![String::new(); *own];
    }
    let numbered = |(name, count): &(String, usize)| {
        let (name, count) = (name.clone(), *count);
        (1..=count).map(move |number| match count {
            1 => name.clone(),
            _ => format!("{name} · {number}"),
        })
    };
    inputs.iter().flat_map(numbered).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_neighbours_need_names() {
        assert_eq!(labels(&[("Микрофон".into(), 2)]), ["", ""]);
        let two = [("Входы 1-2".into(), 2), ("Петля".into(), 1)];
        assert_eq!(labels(&two), ["Входы 1-2 · 1", "Входы 1-2 · 2", "Петля"]);
    }

    #[test]
    fn chosen_channels_become_one_microphone() {
        let mixes = BTreeMap::from([("card".to_owned(), vec![1.0, 0.5, 0.0, 9.0])]);
        let channels = Channels::new(mixes);
        let names = || vec![String::new(); 4];
        assert!(channels.view().is_none());
        channels.opened(Some("other"), 4, names());
        assert_eq!(channels.mix([0.4, 0.0, 0.0, 0.0].into_iter()), 0.1);
        channels.opened(Some("card"), 4, names());
        assert_eq!(channels.mix([0.4, 0.2, 0.9, 0.0].into_iter()), 0.5);
        // Больше чем вдвое громче канал не станет, что бы ни лежало в настройках.
        assert_eq!(channels.mix([0.0, 0.0, 0.0, 0.1].into_iter()), 0.2);
        let view = channels.view().unwrap();
        assert_eq!((view.device.as_str(), view.peaks), ("card", vec![0.4, 0.2, 0.9, 0.1]));
        assert_eq!(channels.view().unwrap().peaks, [0.0; 4]);
        channels.configure(&BTreeMap::new());
        assert_eq!(channels.mix([0.4, 0.0, 0.0, 0.0].into_iter()), 0.1);
        channels.closed();
        assert!(channels.view().is_none());
    }

    #[test]
    fn neighbours_wait_until_they_are_chosen() {
        let channels = Channels::new(BTreeMap::new());
        channels.opened(Some("one"), 1, vec!["Input 1".into(), "Input 2".into()]);
        assert_eq!(channels.mix([0.4, 0.8].into_iter()), 0.4);
        channels.configure(&BTreeMap::from([("one".to_owned(), vec![1.0, 0.5])]));
        assert!((channels.mix([0.4, 0.8].into_iter()) - 0.8).abs() < 1e-6);
    }

    #[test]
    fn huge_card_does_not_break_the_mix() {
        let channels = Channels::new(BTreeMap::new());
        channels.opened(None, 64, vec![String::new(); 64]);
        assert!((channels.mix([0.5; 64].into_iter()) - 0.5).abs() < 1e-6);
        assert_eq!(channels.view().unwrap().peaks.len(), MAX_CHANNELS);
    }
}
