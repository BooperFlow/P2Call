//! Шумодав DeepFilterNet3: нейросеть отделяет голос от любого другого звука, в том числе от
//! клавиатуры и посуды, которые спектральные подавители принимают за речь.
//!
//! Обработка вокруг сети повторяет `libDF` из проекта DeepFilterNet (см. `model/README.md`).
//! Кадр — 10 мс, задержка — 30 мс.

use std::collections::VecDeque;
use std::f32::consts::FRAC_PI_2;
use std::io::Cursor;
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use tract_onnx::prelude::*;
use tract_pulse::internal::ToDim;
use tract_pulse::model::{PulsedModel, PulsedModelExt};

use crate::{FRAME, SAMPLE_RATE};

const WINDOW: usize = FRAME * 2;
const BINS: usize = WINDOW / 2 + 1;
/// Полосы слуховой шкалы, для которых сеть даёт общую громкость.
const BANDS: usize = 32;
const MIN_BAND: usize = 2;
/// Нижние частоты (до 4,8 кГц), которые сеть восстанавливает точнее, по пяти соседним кадрам.
const FINE: usize = 96;
const ORDER: usize = 5;
const LOOKAHEAD: usize = 2;
/// Ширина слоёв сети.
const CHANNELS: usize = 64;
const HIDDEN: usize = CHANNELS * BANDS / 4;
/// Скользящее среднее за секунду: exp(−10 мс / 1 с), округлённое, как при обучении.
const ALPHA: f32 = 0.99;

/// Работа над кадром в 10 мс, которую можно себе позволить: дальше страдают игра и батарея.
/// Ноутбуку хватает 1,3 мс, большому ядру телефона — 0,8, маленькому — 2,7. Замер часто попадает
/// как раз на маленькое, поэтому порог с запасом. В проверках соседние тесты занимают весь
/// процессор.
const ECONOMY: Duration = Duration::from_millis(if cfg!(test) { 1000 } else { 5 });

type Plan = Arc<TypedSimplePlan<TypedModel>>;
type State = TypedSimpleState<TypedModel, Plan>;

/// Подготовленная сеть; одна на программу.
struct Model {
    encoder: Plan,
    gains: Plan,
    filter: Plan,
}

static MODEL: OnceLock<Option<Model>> = OnceLock::new();

/// Сеть, если уже готова. Первая просьба начинает подготовку в отдельном потоке: она занимает
/// до секунды, и микрофон не должен её ждать.
fn model() -> Option<&'static Model> {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let load = || {
            MODEL.get_or_init(prepare);
        };
        if let Err(error) = thread::Builder::new().name("denoiser-load".into()).spawn(load) {
            tracing::warn!("шумодав не готовится: {error}");
        }
    });
    MODEL.get()?.as_ref()
}

fn prepare() -> Option<Model> {
    let started = Instant::now();
    match Model::load().and_then(|model| Ok((model.speed()?, model))) {
        Ok((speed, _)) if speed > ECONOMY => {
            tracing::warn!("шумодаву нужно {speed:?} на кадр, это много: работает лёгкий");
            None
        }
        Ok((speed, model)) => {
            tracing::debug!("шумодав готов за {:?}, кадр за {speed:?}", started.elapsed());
            Some(model)
        }
        Err(error) => {
            tracing::warn!("шумодав не запустился: {error:#}");
            None
        }
    }
}

impl Model {
    fn load() -> Result<Self> {
        let encoder = plan(
            include_bytes!("../model/enc.onnx"),
            &[("feat_erb", &[1, 0, BANDS]), ("feat_spec", &[2, 0, FINE])],
            &["e0", "e1", "e2", "e3", "emb", "c0", "lsnr"],
        )
        .context("первая часть сети")?;
        let gains = plan(
            include_bytes!("../model/erb_dec.onnx"),
            &[
                ("emb", &[0, HIDDEN]),
                ("e3", &[CHANNELS, 0, BANDS / 4]),
                ("e2", &[CHANNELS, 0, BANDS / 4]),
                ("e1", &[CHANNELS, 0, BANDS / 2]),
                ("e0", &[CHANNELS, 0, BANDS]),
            ],
            &["m"],
        )
        .context("вторая часть сети")?;
        let filter = plan(
            include_bytes!("../model/df_dec.onnx"),
            &[("emb", &[0, HIDDEN]), ("c0", &[CHANNELS, 0, FINE])],
            &["coefs"],
        )
        .context("третья часть сети")?;
        Ok(Self { encoder, gains, filter })
    }

    /// Сколько работы в одном кадре, где сеть считается целиком. Берётся самый быстрый из
    /// многих: телефон успевает поднять частоту, а соседние программы не искажают ответ.
    fn speed(&self) -> Result<Duration> {
        let (mut encoder, mut gains, mut filter) = (
            State::new(self.encoder.clone())?,
            State::new(self.gains.clone())?,
            State::new(self.filter.clone())?,
        );
        let mut best = Duration::MAX;
        for _ in 0..50 {
            let started = Instant::now();
            let seen = encoder.run(tvec![
                Tensor::zero::<f32>(&[1, 1, 1, BANDS])?.into(),
                Tensor::zero::<f32>(&[1, 2, 1, FINE])?.into(),
            ])?;
            let [e0, e1, e2, e3, summary, details, _] = seen.as_slice() else {
                bail!("сеть ответила не всё");
            };
            let (e0, e1, e2, e3) = (e0.clone(), e1.clone(), e2.clone(), e3.clone());
            gains.run(tvec![summary.clone(), e3, e2, e1, e0])?;
            filter.run(tvec![summary.clone(), details.clone()])?;
            best = best.min(started.elapsed());
        }
        Ok(best)
    }
}

/// Готовит часть сети к работе по одному кадру. Нуль в размерах входа — ось времени.
fn plan(onnx: &[u8], inputs: &[(&str, &[usize])], outputs: &[&str]) -> Result<Plan> {
    let mut model = tract_onnx::onnx()
        .with_ignore_output_shapes(true)
        .model_for_read(&mut Cursor::new(onnx))?;
    let time = model.symbols.sym("S");
    for (index, (_, shape)) in inputs.iter().enumerate() {
        let mut dims: Vec<TDim> = vec![1.to_dim()];
        dims.extend(shape.iter().map(|&d| if d == 0 { time.to_dim() } else { d.to_dim() }));
        model.set_input_fact(index, InferenceFact::dt_shape(f32::datum_type(), dims))?;
    }
    let names: Vec<&str> = inputs.iter().map(|(name, _)| *name).collect();
    let mut model = model.with_input_names(names)?.with_output_names(outputs)?;
    model.analyse(true)?;
    let mut model = model.into_typed()?;
    model.declutter()?;
    let model = PulsedModel::new(&model, time, &1.to_dim())?.into_typed()?.into_optimized()?;
    Ok(Arc::new(model.into_runnable()?))
}

/// Состояние шумодава для одного микрофона.
pub struct DeepFilter {
    encoder: State,
    gains: State,
    filter: State,
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    window: Vec<f32>,
    bands: [usize; BANDS],
    /// Хвосты прошлого кадра: входа и наложения на выходе.
    heard: [f32; FRAME],
    tail: [f32; FRAME],
    band_mean: [f32; BANDS],
    fine_mean: [f32; FINE],
    /// Последние спектры: нетронутые и с применённой громкостью полос.
    noisy: VecDeque<Vec<Complex32>>,
    masked: VecDeque<Vec<Complex32>>,
    /// Насколько речь громче шума в последнем кадре, дБ, по оценке самой сети.
    clarity: f32,
    rest: Rest,
}

// SAFETY: внутри состояний сети лежат `Rc` и операции без пометки `Send`. Все владельцы этих
// `Rc` находятся в самой структуре: входы и ответы сети наружу не отдаются, поэтому она
// переезжает в другой поток только целиком. Одновременно из двух потоков ею не пользуются,
// `process` требует `&mut self`.
unsafe impl Send for DeepFilter {}

impl DeepFilter {
    /// `None`, пока сеть готовится или если она не запустилась.
    pub fn new() -> Option<Self> {
        let model = model()?;
        let start = |plan: &Plan| {
            State::new(plan.clone()).inspect_err(|error| tracing::warn!("шумодав: {error:#}")).ok()
        };
        let mut fft = RealFftPlanner::new();
        let ramp = |i: usize, count: usize, from: f32, to: f32| {
            from + (to - from) * i as f32 / (count - 1) as f32
        };
        let window = (0..WINDOW)
            .map(|i| {
                let sin = (FRAC_PI_2 * (i as f32 + 0.5) / FRAME as f32).sin();
                (FRAC_PI_2 * sin * sin).sin()
            })
            .collect();
        let empty = |count| VecDeque::from(vec![vec![Complex32::ZERO; BINS]; count]);
        Some(Self {
            encoder: start(&model.encoder)?,
            gains: start(&model.gains)?,
            filter: start(&model.filter)?,
            forward: fft.plan_fft_forward(WINDOW),
            inverse: fft.plan_fft_inverse(WINDOW),
            window,
            bands: bands(),
            heard: [0.0; FRAME],
            tail: [0.0; FRAME],
            band_mean: std::array::from_fn(|i| ramp(i, BANDS, -60.0, -90.0)),
            fine_mean: std::array::from_fn(|i| ramp(i, FINE, 0.001, 0.0001)),
            noisy: empty(ORDER),
            masked: empty(LOOKAHEAD + 1),
            clarity: 0.0,
            rest: Rest::default(),
        })
    }

    /// Забывает недавний звук, который ещё не вышел из-за задержки. То, что сеть узнала о шуме
    /// вокруг, остаётся: после паузы она сразу работает в полную силу.
    pub fn forget(&mut self) {
        self.heard.fill(0.0);
        self.tail.fill(0.0);
        for spectrum in self.noisy.iter_mut().chain(&mut self.masked) {
            spectrum.fill(Complex32::ZERO);
        }
        self.rest.recent.clear();
    }

    pub fn process(&mut self, frame: &mut [f32; FRAME]) -> Result<()> {
        match self.rest.watch(frame) {
            Next::Rest => frame.fill(0.0),
            Next::Work => self.clean(frame)?,
            Next::Wake => {
                // Сеть дослушивает то, что пропустила, иначе начало слова вышло бы смазанным.
                let missed = std::mem::take(&mut self.rest.recent);
                self.forget();
                for mut earlier in missed {
                    self.clean(&mut earlier)?;
                }
                self.clean(frame)?;
            }
        }
        self.rest.learn(self.clarity);
        Ok(())
    }

    fn clean(&mut self, frame: &mut [f32; FRAME]) -> Result<()> {
        let spectrum = self.analyse(frame)?;
        let mut oldest = self.noisy.pop_front().unwrap_or_default();
        oldest.clone_from(&spectrum);
        self.noisy.push_back(oldest);
        self.masked.pop_front();
        self.masked.push_back(spectrum);

        let answer = self.think()?;
        let delayed = &mut self.masked[0];
        if let Some(gains) = answer.gains {
            let mut rest = delayed.as_mut_slice();
            for (gain, width) in gains.iter().zip(self.bands) {
                let (band, next) = rest.split_at_mut(width);
                band.iter_mut().for_each(|bin| *bin *= *gain);
                rest = next;
            }
        }
        let mut clean = delayed.clone();
        if let Some(filter) = answer.filter {
            clean[..FINE].fill(Complex32::ZERO);
            for (step, spectrum) in self.noisy.iter().enumerate() {
                for (bin, out) in clean[..FINE].iter_mut().enumerate() {
                    let at = (bin * ORDER + step) * 2;
                    let weight = Complex32::new(filter[at], filter[at + 1]);
                    *out += spectrum[bin] * weight;
                }
            }
        }
        self.synthesise(&mut clean, frame)
    }

    fn analyse(&mut self, frame: &[f32; FRAME]) -> Result<Vec<Complex32>> {
        let mut buffer: Vec<f32> = self
            .heard
            .iter()
            .chain(frame)
            .zip(&self.window)
            .map(|(sample, weight)| sample * weight)
            .collect();
        self.heard = *frame;
        let mut spectrum = vec![Complex32::ZERO; BINS];
        self.forward.process(&mut buffer, &mut spectrum)?;
        let norm = 1.0 / WINDOW as f32;
        spectrum.iter_mut().for_each(|bin| *bin *= norm);
        Ok(spectrum)
    }

    fn synthesise(&mut self, spectrum: &mut [Complex32], frame: &mut [f32; FRAME]) -> Result<()> {
        // У крайних частот не бывает мнимой части; обратное преобразование это проверяет.
        spectrum[0].im = 0.0;
        spectrum[BINS - 1].im = 0.0;
        let mut buffer = vec![0.0; WINDOW];
        self.inverse.process(spectrum, &mut buffer)?;
        buffer.iter_mut().zip(&self.window).for_each(|(sample, weight)| *sample *= weight);
        for (i, out) in frame.iter_mut().enumerate() {
            *out = buffer[i] + self.tail[i];
        }
        self.tail.copy_from_slice(&buffer[FRAME..]);
        Ok(())
    }

    /// Прогоняет последний спектр через сеть.
    fn think(&mut self) -> Result<Answer> {
        let spectrum = &self.noisy[ORDER - 1];
        let mut levels = [0.0; BANDS];
        let mut rest = spectrum.as_slice();
        for ((level, mean), width) in levels.iter_mut().zip(&mut self.band_mean).zip(self.bands) {
            let (band, next) = rest.split_at(width);
            rest = next;
            let power = band.iter().map(Complex32::norm_sqr).sum::<f32>() / width as f32;
            let db = 10.0 * (power + 1e-10).log10();
            *mean = db * (1.0 - ALPHA) + *mean * ALPHA;
            *level = (db - *mean) / 40.0;
        }
        // Сначала вещественные части всех частот, потом мнимые.
        let mut fine = [0.0; FINE * 2];
        for (i, (bin, mean)) in spectrum.iter().zip(&mut self.fine_mean).enumerate() {
            *mean = bin.norm() * (1.0 - ALPHA) + *mean * ALPHA;
            let scaled = *bin / mean.sqrt();
            fine[i] = scaled.re;
            fine[FINE + i] = scaled.im;
        }

        let mut seen = self.encoder.run(tvec![
            Tensor::from_shape(&[1, 1, 1, BANDS], &levels)?.into(),
            Tensor::from_shape(&[1, 2, 1, FINE], &fine)?.into(),
        ])?;
        let mut next = || seen.pop().context("сеть ответила не всё");
        let (clarity, details, summary) = (next()?, next()?, next()?);
        let (e3, e2, e1, e0) = (next()?, next()?, next()?, next()?);

        // Ниже −10 речи нет вовсе, выше 30 чистить уже нечего.
        let clarity = *clarity.to_scalar::<f32>()?;
        self.clarity = clarity;
        if clarity < -10.0 {
            return Ok(Answer { gains: Some(vec![0.0; BANDS]), filter: None });
        }
        if clarity > 30.0 {
            return Ok(Answer { gains: None, filter: None });
        }
        let values = |mut answer: TVec<TValue>| -> Result<Vec<f32>> {
            let tensor = answer.pop().context("сеть промолчала")?;
            Ok(tensor.as_slice::<f32>()?.to_vec())
        };
        let gains = values(self.gains.run(tvec![summary.clone(), e3, e2, e1, e0])?)?;
        if clarity > 20.0 {
            return Ok(Answer { gains: Some(gains), filter: None });
        }
        let filter = values(self.filter.run(tvec![summary, details])?)?;
        Ok(Answer { gains: Some(gains), filter: Some(filter) })
    }
}

/// Что сеть велела сделать с кадром. Части нет, если кадр обойдётся без этой обработки.
struct Answer {
    /// Громкость полос.
    gains: Option<Vec<f32>>,
    /// Коэффициенты точного фильтра нижних частот, пары вещественных чисел.
    filter: Option<Vec<f32>>,
}

/// Решает, когда сеть может отдохнуть: в разговоре человек большую часть времени молчит.
///
/// Отдых начинается после секунды ровного фона без речи и кончается с первым же кадром громче
/// фона. Отдельно следим за высокими частотами: «с» и «ш» тихие и тонут в гуле.
#[derive(Default)]
struct Rest {
    /// Привычная громкость фона, дБ: весь звук и его верх.
    usual: [f32; 2],
    level: [f32; 2],
    /// Сколько кадров подряд нет речи.
    calm: u32,
    resting: bool,
    /// Недавний звук, который сеть ещё не слышала.
    recent: VecDeque<[f32; FRAME]>,
}

enum Next {
    Work,
    Rest,
    Wake,
}

impl Rest {
    const CALM: u32 = 100;
    /// Настолько громче фона должен стать звук, чтобы разбудить сеть.
    const BURST_DB: f32 = 5.0;
    const KEPT: usize = 8;

    fn watch(&mut self, frame: &[f32; FRAME]) -> Next {
        let db = |sum: f32| 10.0 * (sum / FRAME as f32 + 1e-10).log10();
        let whole = frame.iter().map(|s| s * s).sum();
        let top = frame.windows(2).map(|pair| (pair[1] - pair[0]).powi(2)).sum();
        self.level = [db(whole), db(top)];
        let burst =
            self.level.iter().zip(self.usual).any(|(now, usual)| *now > usual + Self::BURST_DB);
        if burst {
            self.calm = 0;
            return if std::mem::take(&mut self.resting) { Next::Wake } else { Next::Work };
        }
        if self.calm < Self::CALM {
            return Next::Work;
        }
        self.resting = true;
        self.follow();
        if self.recent.len() == Self::KEPT {
            self.recent.pop_front();
        }
        self.recent.push_back(*frame);
        Next::Rest
    }

    /// Запоминает оценку сети. Фон изучаем, только пока нет речи.
    fn learn(&mut self, clarity: f32) {
        if self.resting {
            return;
        }
        if clarity < 0.0 {
            self.calm += 1;
            self.follow();
        } else {
            self.calm = 0;
        }
    }

    fn follow(&mut self) {
        for (usual, now) in self.usual.iter_mut().zip(self.level) {
            *usual += (now - *usual) * 0.05;
        }
    }
}

/// Ширина полос слуховой шкалы в частотах спектра.
fn bands() -> [usize; BANDS] {
    const Q: f32 = 9.265;
    const WIDTH: f32 = 24.7;
    let top = Q * (SAMPLE_RATE as f32 / 2.0 / (WIDTH * Q)).ln_1p();
    let bin = SAMPLE_RATE as f32 / WINDOW as f32;
    let (mut previous, mut borrowed) = (0i32, 0i32);
    let mut widths = std::array::from_fn(|i| {
        let erb = top * (i + 1) as f32 / BANDS as f32;
        let edge = (WIDTH * Q * (erb / Q).exp_m1() / bin).round() as i32;
        let width = edge - previous - borrowed;
        previous = edge;
        // Узким полосам внизу добавляем частоты за счёт следующих.
        borrowed = (MIN_BAND as i32 - width).max(0);
        width.max(MIN_BAND as i32) as usize
    });
    // Последняя полоса забирает остаток.
    let others: usize = widths[..BANDS - 1].iter().sum();
    widths[BANDS - 1] = BINS - others;
    widths
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(amplitude: f32, hz: f32) -> [f32; FRAME] {
        let step = std::f32::consts::TAU * hz / SAMPLE_RATE as f32;
        std::array::from_fn(|i| (i as f32 * step).sin() * amplitude)
    }

    /// Полторы секунды ровного гула, в котором сеть не слышит речи.
    fn rested() -> Rest {
        let mut rest = Rest::default();
        for _ in 0..150 {
            rest.watch(&tone(0.02, 100.0));
            rest.learn(-12.0);
        }
        assert!(rest.resting);
        rest
    }

    #[test]
    fn network_rests_in_steady_noise_and_wakes_at_the_first_sound() {
        let mut rest = rested();
        assert!(matches!(rest.watch(&tone(0.02, 100.0)), Next::Rest));
        assert_eq!(rest.recent.len(), Rest::KEPT);
        assert!(matches!(rest.watch(&tone(0.06, 300.0)), Next::Wake));
        rest.learn(10.0);
        assert!(matches!(rest.watch(&tone(0.02, 100.0)), Next::Work), "речь только началась");
    }

    #[test]
    fn quiet_hiss_under_a_loud_hum_is_noticed() {
        let mut frame = tone(0.02, 100.0);
        // Вдвадцатеро тише гула: общая громкость от такого «с» почти не меняется.
        frame.iter_mut().zip(tone(0.001, 7_000.0)).for_each(|(s, hiss)| *s += hiss);
        assert!(matches!(rested().watch(&frame), Next::Wake));
    }

    #[test]
    fn network_never_rests_while_someone_speaks() {
        let mut rest = Rest::default();
        for _ in 0..500 {
            assert!(matches!(rest.watch(&tone(0.02, 100.0)), Next::Work));
            rest.learn(5.0);
        }
    }

    #[test]
    fn bands_cover_the_whole_spectrum() {
        let bands = bands();
        assert_eq!(bands.iter().sum::<usize>(), BINS);
        assert!(bands.iter().all(|width| *width >= MIN_BAND));
    }
}
