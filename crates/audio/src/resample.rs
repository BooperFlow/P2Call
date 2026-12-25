//! Потоковый ресемплер на оконном sinc: произвольное отношение частот, один канал.

const HALF_TAPS: usize = 16;
const PHASES: usize = 256;

pub struct Resampler {
    /// Шаг по входу на один выходной сэмпл; `None` — частоты совпадают.
    step: Option<f64>,
    /// `PHASES + 1` наборов коэффициентов по `2 * HALF_TAPS`.
    table: Vec<f32>,
    history: Vec<f32>,
    position: f64,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        assert!(from > 0 && to > 0, "частота дискретизации не может быть нулевой");
        if from == to {
            return Self { step: None, table: Vec::new(), history: Vec::new(), position: 0.0 };
        }
        // При понижении частоты срез опускается вместе с ней, иначе появится алиасинг.
        let cutoff = (to as f64 / from as f64).min(1.0) * 0.94;
        let taps = 2 * HALF_TAPS;
        let mut table = Vec::with_capacity((PHASES + 1) * taps);
        for phase in 0..=PHASES {
            let frac = phase as f64 / PHASES as f64;
            let row: Vec<f64> = (0..taps)
                .map(|i| {
                    let x = i as f64 - (HALF_TAPS as f64 - 1.0) - frac;
                    sinc(x * cutoff) * cutoff * blackman(x / HALF_TAPS as f64)
                })
                .collect();
            // Нормировка: постоянный уровень проходит без изменения громкости.
            let sum: f64 = row.iter().sum();
            table.extend(row.iter().map(|c| (c / sum) as f32));
        }
        Self { step: Some(from as f64 / to as f64), table, history: vec![0.0; taps], position: 0.0 }
    }

    /// Добавляет `input` и дописывает готовые сэмплы в `output`.
    pub fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        let Some(step) = self.step else {
            output.extend_from_slice(input);
            return;
        };
        self.history.extend_from_slice(input);
        let taps = 2 * HALF_TAPS;
        loop {
            let index = self.position as usize;
            if index + taps > self.history.len() {
                break;
            }
            let phase = (self.position - index as f64) * PHASES as f64;
            let row = phase as usize;
            let blend = (phase - row as f64) as f32;
            let low = &self.table[row * taps..(row + 1) * taps];
            let high = &self.table[(row + 1) * taps..(row + 2) * taps];
            let window = &self.history[index..index + taps];
            let sample: f32 = window
                .iter()
                .zip(low.iter().zip(high))
                .map(|(s, (a, b))| s * (a + (b - a) * blend))
                .sum();
            output.push(sample);
            self.position += step;
        }
        let consumed = (self.position as usize).min(self.history.len());
        self.history.drain(..consumed);
        self.position -= consumed as f64;
    }
}

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-9 {
        1.0
    } else {
        let px = std::f64::consts::PI * x;
        px.sin() / px
    }
}

fn blackman(x: f64) -> f64 {
    if x.abs() >= 1.0 {
        return 0.0;
    }
    let t = std::f64::consts::PI * x;
    0.42 + 0.5 * t.cos() + 0.08 * (2.0 * t).cos()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, hz: f32, seconds: f32) -> Vec<f32> {
        (0..(rate as f32 * seconds) as usize)
            .map(|i| (i as f32 * hz * std::f32::consts::TAU / rate as f32).sin())
            .collect()
    }

    fn rms(s: &[f32]) -> f32 {
        (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt()
    }

    #[test]
    fn keeps_duration_and_level_across_chunk_sizes() {
        for (from, to) in [(44_100, 48_000), (48_000, 44_100), (16_000, 48_000), (96_000, 48_000)] {
            let mut resampler = Resampler::new(from, to);
            let mut out = Vec::new();
            // Неровные куски, как их отдают реальные драйверы.
            for chunk in tone(from, 1_000.0, 1.0).chunks(317) {
                resampler.process(chunk, &mut out);
            }
            assert!((out.len() as i64 - to as i64).abs() < 100, "{from}->{to}: {}", out.len());
            let level = rms(&out[1000..out.len() - 1000]);
            assert!(
                (level - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01,
                "{from}->{to}: {level}"
            );
        }
    }

    #[test]
    fn downsampling_removes_frequencies_above_nyquist() {
        let mut resampler = Resampler::new(48_000, 16_000);
        let mut out = Vec::new();
        resampler.process(&tone(48_000, 12_000.0, 0.5), &mut out);
        assert!(rms(&out[200..]) < 0.01);
    }

    #[test]
    fn same_rate_is_passthrough() {
        let mut out = Vec::new();
        Resampler::new(48_000, 48_000).process(&[0.1, -0.2], &mut out);
        assert_eq!(out, [0.1, -0.2]);
    }
}
