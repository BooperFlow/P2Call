//! Каналы звуковой карты: сколько громкости взять у каждого, чтобы вместе они стали микрофоном.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};

use p2c_shared::{MAX_CHANNELS, MicChannels};
use parking_lot::Mutex;

/// Читает его поток драйвера, которому нельзя ни ждать, ни выделять память.
pub(crate) struct Channels {
    count: AtomicUsize,
    chosen: AtomicBool,
    gains: [AtomicU32; MAX_CHANNELS],
    peaks: [AtomicU32; MAX_CHANNELS],
    /// Какой микрофон открыт и смеси всех, что настраивали.
    known: Mutex<(String, BTreeMap<String, Vec<f32>>)>,
}

impl Channels {
    pub fn new(mixes: BTreeMap<String, Vec<f32>>) -> Self {
        Self {
            count: AtomicUsize::new(0),
            chosen: AtomicBool::new(false),
            gains: [const { AtomicU32::new(0) }; MAX_CHANNELS],
            peaks: [const { AtomicU32::new(0) }; MAX_CHANNELS],
            known: Mutex::new((String::new(), mixes)),
        }
    }

    pub fn opened(&self, device: Option<&str>, count: usize) {
        self.known.lock().0 = device.unwrap_or_default().to_owned();
        self.count.store(count.min(MAX_CHANNELS), Relaxed);
        self.peaks.iter().for_each(|peak| peak.store(0, Relaxed));
        self.choose();
    }

    pub fn configure(&self, mixes: &BTreeMap<String, Vec<f32>>) {
        self.known.lock().1.clone_from(mixes);
        self.choose();
    }

    fn choose(&self) {
        let known = self.known.lock();
        let mix = known.1.get(&known.0);
        for (index, gain) in self.gains.iter().enumerate() {
            let wanted = mix.and_then(|mix| mix.get(index)).copied().unwrap_or(0.0);
            let wanted = if wanted.is_finite() { wanted.clamp(0.0, 2.0) } else { 0.0 };
            gain.store(wanted.to_bits(), Relaxed);
        }
        self.chosen.store(mix.is_some_and(|mix| !mix.is_empty()), Relaxed);
    }

    pub fn view(&self) -> Option<MicChannels> {
        let count = self.count.load(Relaxed);
        let known = self.known.lock();
        (count > 0).then(|| MicChannels {
            device: known.0.clone(),
            mix: known.1.get(&known.0).cloned().unwrap_or_default(),
            peaks: self.peaks[..count]
                .iter()
                .map(|peak| f32::from_bits(peak.swap(0, Relaxed)).min(1.0))
                .collect(),
        })
    }

    /// Сводит один отсчёт всех каналов в один.
    pub fn mix(&self, samples: impl ExactSizeIterator<Item = f32>) -> f32 {
        let (count, chosen) = (samples.len(), self.chosen.load(Relaxed));
        let mut sum = 0.0;
        for (index, sample) in samples.enumerate() {
            let Some(peak) = self.peaks.get(index) else {
                sum += if chosen { 0.0 } else { sample };
                continue;
            };
            // Положительные дробные числа сравниваются так же, как их биты.
            peak.fetch_max(sample.abs().to_bits(), Relaxed);
            sum += match chosen {
                true => sample * f32::from_bits(self.gains[index].load(Relaxed)),
                false => sample,
            };
        }
        if chosen { sum } else { sum / count.max(1) as f32 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chosen_channels_become_one_microphone() {
        let mixes = BTreeMap::from([("card".to_owned(), vec![1.0, 0.5, 0.0, 9.0])]);
        let channels = Channels::new(mixes);
        channels.opened(Some("other"), 4);
        assert_eq!(channels.mix([0.4, 0.0, 0.0, 0.0].into_iter()), 0.1);
        channels.opened(Some("card"), 4);
        assert_eq!(channels.mix([0.4, 0.2, 0.9, 0.0].into_iter()), 0.5);
        // Больше чем вдвое громче канал не станет, что бы ни лежало в настройках.
        assert_eq!(channels.mix([0.0, 0.0, 0.0, 0.1].into_iter()), 0.2);
        let view = channels.view().unwrap();
        assert_eq!((view.device.as_str(), view.peaks), ("card", vec![0.4, 0.2, 0.9, 0.1]));
        assert_eq!(channels.view().unwrap().peaks, [0.0; 4]);
        channels.configure(&BTreeMap::new());
        assert_eq!(channels.mix([0.4, 0.0, 0.0, 0.0].into_iter()), 0.1);
    }

    #[test]
    fn huge_card_does_not_break_the_mix() {
        let channels = Channels::new(BTreeMap::new());
        channels.opened(None, 64);
        assert!((channels.mix([0.5; 64].into_iter()) - 0.5).abs() < 1e-6);
        assert_eq!(channels.view().unwrap().peaks.len(), MAX_CHANNELS);
    }
}
