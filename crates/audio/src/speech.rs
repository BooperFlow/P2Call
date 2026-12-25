//! Пропускает только речь: пока человек молчит, в эфире полная тишина.
//!
//! Шумодав чистит звук, но сам не знает, речь это или стук, и от резких звуков остаются обрывки.
//! Маленькая сеть Silero VAD различает их уверенно и почти ничего не стоит.

use std::collections::VecDeque;
use std::io::Cursor;
use std::sync::{Arc, OnceLock};
use std::thread;

use anyhow::{Context, Result};
use tract_onnx::prelude::*;

use crate::{FRAME, Resampler, SAMPLE_RATE};

type Plan = Arc<TypedSimplePlan<TypedModel>>;

/// Сеть слушает на 16 кГц блоками по 32 мс и помнит конец прошлого блока.
const RATE: u32 = 16_000;
const BLOCK: usize = 512;
const OVERLAP: usize = 64;
/// Память сети между блоками.
const MEMORY: [usize; 3] = [2, 1, 128];

/// Громкость, к которой подтягивается тихий микрофон: иначе сеть не замечает тихую речь.
const TARGET: f32 = 0.06;
const MAX_GAIN: f32 = 16.0;
/// Насколько за блок забывается прошлая громкость, около 6 дБ в секунду.
const FADE: f32 = 0.978;

/// Подготовленная сеть; одна на программу.
struct Model {
    plan: Plan,
    /// Память после недолгой тишины. С пустой памятью первый же стук похож на голос.
    settled: Tensor,
}

static MODEL: OnceLock<Option<Model>> = OnceLock::new();

/// Сеть, если уже готова. Первая просьба готовит её в стороне: микрофон не должен ждать.
fn model() -> Option<&'static Model> {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let load = || {
            MODEL.get_or_init(|| {
                prepare().inspect_err(|error| tracing::warn!("распознаватель речи: {error:#}")).ok()
            });
        };
        if let Err(error) = thread::Builder::new().name("speech-load".into()).spawn(load) {
            tracing::warn!("распознаватель речи не готовится: {error}");
        }
    });
    MODEL.get()?.as_ref()
}

fn prepare() -> Result<Model> {
    let mut model = tract_onnx::onnx()
        .model_for_read(&mut Cursor::new(include_bytes!("../model/speech.onnx")))?;
    model.set_input_fact(0, f32::fact([1, OVERLAP + BLOCK]).into())?;
    model.set_input_fact(1, f32::fact(MEMORY).into())?;
    // Частота известна заранее, поэтому ветки для других частот исчезают при подготовке.
    model.set_input_fact(2, TypedFact::from(tensor0(i64::from(RATE))).into())?;
    let plan = Arc::new(model.into_optimized()?.into_runnable()?);
    let mut settled = Tensor::zero::<f32>(&MEMORY)?;
    for _ in 0..30 {
        judge(&plan, &mut settled, &[0.0; OVERLAP + BLOCK])?;
    }
    Ok(Model { plan, settled })
}

/// Вероятность речи в блоке; память сети обновляется.
fn judge(plan: &Plan, memory: &mut Tensor, block: &[f32]) -> Result<f32> {
    let mut answer = plan.run(tvec![
        Tensor::from_shape(&[1, OVERLAP + BLOCK], block)?.into(),
        std::mem::take(memory).into(),
        tensor0(i64::from(RATE)).into(),
    ])?;
    *memory = answer.pop().context("сеть ответила не всё")?.into_tensor();
    let chance = answer.pop().context("сеть промолчала")?;
    chance.as_slice::<f32>()?.first().copied().context("пустой ответ сети")
}

pub struct SpeechGate {
    detector: Option<Detector>,
    broken: bool,
    /// Прошлый ответ был похож на речь, но не уверенно.
    maybe: bool,
    /// Сколько кадров ещё держать микрофон открытым.
    hold: u32,
    gain: f32,
    /// Звук идёт с задержкой, чтобы микрофон открылся раньше первого слога.
    waiting: VecDeque<[f32; FRAME]>,
}

impl SpeechGate {
    /// Сразу открывает уверенный ответ; просто похожий должен повториться.
    const SURE: f32 = 0.8;
    const LIKELY: f32 = 0.5;
    /// Открытый микрофон закрывается, когда сеть сомневается дольше, чем длится пауза в слове.
    const KEEP: f32 = 0.35;
    const HOLD: u32 = 28;
    const DELAY: usize = 2;

    pub fn new() -> Self {
        Self {
            detector: None,
            broken: false,
            maybe: false,
            hold: 0,
            gain: 0.0,
            waiting: VecDeque::from([[0.0; FRAME]; Self::DELAY]),
        }
    }

    /// Слушает нетронутый звук: после шумодава речь узнаётся хуже.
    pub fn listen(&mut self, frame: &[f32; FRAME]) {
        self.hold = self.hold.saturating_sub(1);
        if self.detector.is_none() && !self.broken {
            self.detector = Detector::new();
        }
        // Пока сеть готовится или если она сломалась, слышно всё: молчащий микрофон хуже шума.
        let Some(detector) = &mut self.detector else {
            self.hold = Self::HOLD;
            return;
        };
        match detector.hear(frame) {
            Ok(None) => {}
            Ok(Some(chance)) => {
                let likely = chance > Self::LIKELY;
                let speech = chance > Self::SURE
                    || likely && self.maybe
                    || self.hold > 0 && chance > Self::KEEP;
                self.maybe = likely;
                if speech {
                    self.hold = Self::HOLD;
                }
            }
            Err(error) => {
                tracing::warn!("распознаватель речи остановлен: {error:#}");
                self.detector = None;
                self.broken = true;
            }
        }
    }

    /// Глушит всё, что не речь. Возвращает, открыт ли микрофон.
    pub fn process(&mut self, frame: &mut [f32; FRAME]) -> bool {
        self.waiting.push_back(*frame);
        if let Some(earlier) = self.waiting.pop_front() {
            *frame = earlier;
        }
        let open = self.hold > 0;
        // Открытие ~3 мс, закрытие ~40 мс.
        let (target, step) = if open { (1.0, 0.007) } else { (0.0, 0.0005) };
        for sample in frame {
            self.gain += (target - self.gain) * step;
            *sample *= self.gain;
        }
        if !open && self.gain < 0.001 {
            self.gain = 0.0;
        }
        open
    }

    /// Забывает недавний звук: после паузы собеседники не должны его услышать.
    pub fn pause(&mut self) {
        self.waiting.iter_mut().for_each(|frame| frame.fill(0.0));
        self.hold = 0;
        self.gain = 0.0;
        self.maybe = false;
        if let Some(detector) = &mut self.detector {
            detector.forget();
        }
    }
}

struct Detector {
    model: &'static Model,
    memory: Tensor,
    resampler: Resampler,
    /// Конец прошлого блока и то, что накопилось после него.
    heard: Vec<f32>,
    loudness: f32,
}

impl Detector {
    /// `None`, пока сеть готовится или если она не запустилась.
    fn new() -> Option<Self> {
        let model = model()?;
        Some(Self {
            model,
            memory: model.settled.clone(),
            resampler: Resampler::new(SAMPLE_RATE, RATE),
            heard: vec![0.0; OVERLAP],
            loudness: 0.0,
        })
    }

    fn forget(&mut self) {
        self.heard.clear();
        self.heard.resize(OVERLAP, 0.0);
        self.memory = self.model.settled.clone();
    }

    /// Вероятность речи от 0 до 1, когда набрался очередной блок.
    fn hear(&mut self, frame: &[f32; FRAME]) -> Result<Option<f32>> {
        self.resampler.process(frame, &mut self.heard);
        if self.heard.len() < OVERLAP + BLOCK {
            return Ok(None);
        }
        let chance = self.weigh()?;
        self.heard.drain(..BLOCK);
        Ok(Some(chance))
    }

    fn weigh(&mut self) -> Result<f32> {
        let block = &self.heard[..OVERLAP + BLOCK];
        let level = (block.iter().map(|s| s * s).sum::<f32>() / block.len() as f32).sqrt();
        self.loudness = level.max(self.loudness * FADE);
        let gain = (TARGET / self.loudness.max(1e-6)).clamp(1.0, MAX_GAIN);
        let block: Vec<f32> = block.iter().map(|s| (s * gain).clamp(-1.0, 1.0)).collect();
        judge(&self.model.plan, &mut self.memory, &block)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn ready() -> SpeechGate {
        let started = Instant::now();
        while model().is_none() {
            assert!(started.elapsed().as_secs() < 60, "сеть не запустилась");
            thread::sleep(Duration::from_millis(20));
        }
        SpeechGate::new()
    }

    /// Прогоняет звук и возвращает долю открытых кадров и громкость самого громкого отсчёта.
    fn run(gate: &mut SpeechGate, seconds: f32, mut next: impl FnMut(f32) -> f32) -> (f32, f32) {
        let frames = (seconds * 100.0) as usize;
        let (mut open, mut loudest) = (0, 0.0f32);
        for f in 0..frames {
            let mut frame =
                std::array::from_fn(|i| next((f * FRAME + i) as f32 / SAMPLE_RATE as f32));
            gate.listen(&frame);
            open += usize::from(gate.process(&mut frame));
            loudest = frame.iter().fold(loudest, |m, s| m.max(s.abs()));
        }
        (open as f32 / frames as f32, loudest)
    }

    /// Гласная с живой интонацией: импульсы связок через три резонанса, слоги по четверти секунды.
    fn voice() -> impl FnMut(f32) -> f32 {
        let mut phase = 0.0f32;
        let mut mouth = [[0.0f32; 2]; 3];
        move |t| {
            let pitch = 130.0 + 25.0 * (t * 5.0).sin() + 15.0 * (t * 1.7).sin();
            phase = (phase + pitch / SAMPLE_RATE as f32).fract();
            let source = if phase < 0.1 { 1.0 - phase * 10.0 } else { 0.0 } - 0.05;
            let open = (t * 4.0 * std::f32::consts::PI).sin().max(0.0).sqrt();
            let shift = 1.0 + 0.25 * (t * 9.0).sin();
            let resonances = [(600.0 * shift, 80.0), (1_300.0 / shift, 110.0), (2_600.0, 160.0)];
            let mut out = 0.0;
            for (state, (hz, width)) in mouth.iter_mut().zip(resonances) {
                let r = (-std::f32::consts::PI * width / SAMPLE_RATE as f32).exp();
                let turn = (std::f32::consts::TAU * hz / SAMPLE_RATE as f32).cos();
                let y = source * (1.0 - r) + 2.0 * r * turn * state[0] - r * r * state[1];
                *state = [y, state[0]];
                out += y;
            }
            out * open * 0.8
        }
    }

    fn noise(seed: &mut u64) -> f32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 40) as f32 / (1 << 23) as f32 - 1.0
    }

    #[test]
    fn knocks_and_clicks_do_not_open_the_microphone() {
        let mut gate = ready();
        let mut seed = 11u64;
        // Удары по столу и щелчки вперемешку, четыре раза в секунду.
        let (open, _) = run(&mut gate, 6.0, |t| {
            let (hit, since) = ((t * 4.0) as u32, (t * 4.0).fract() / 4.0);
            if hit.is_multiple_of(2) {
                (180.0 * since * std::f32::consts::TAU).sin() * (-since * 40.0).exp() * 0.7
            } else {
                noise(&mut seed) * (-since * 300.0).exp() * 0.5
            }
        });
        assert!(open < 0.02, "открыт {:.0} % времени", open * 100.0);
        // Затухающий хвост закрытого микрофона обязан дойти до полной тишины.
        let (open, loudest) = run(&mut gate, 1.0, |_| noise(&mut seed) * 0.3);
        assert!(open == 0.0 && loudest < 0.001, "{open} {loudest}");
    }

    #[test]
    fn voice_opens_the_microphone_even_when_quiet() {
        for volume in [1.0, 0.05] {
            let mut gate = ready();
            let mut voice = voice();
            let (open, loudest) = run(&mut gate, 2.0, |t| voice(t) * volume);
            assert!(open > 0.8, "громкость {volume}: открыт {:.0} % времени", open * 100.0);
            assert!(loudest > 0.0);
        }
    }

    #[test]
    fn nothing_waits_in_the_gate_after_a_pause() {
        let mut gate = ready();
        let mut voice = voice();
        run(&mut gate, 2.0, &mut voice);
        gate.pause();
        let (open, loudest) = run(&mut gate, 0.2, |_| 0.0);
        assert!(open == 0.0 && loudest == 0.0, "{open} {loudest}");
    }
}
