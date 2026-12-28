//! Устройства Windows и Linux через cpal.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use p2c_shared::{MicChannels, VoiceProcessing};

use super::{Command, MicrophoneState, Role, Shared};
#[cfg(target_os = "linux")]
use crate::pulse;
use crate::{FRAME, Resampler, SAMPLE_RATE, devices, to_i16};

pub(super) enum Capture {
    Stream {
        _streams: Vec<cpal::Stream>,
        _worker: Option<Worker>,
    },
    /// Микрофон, а с ним и остальные входы его карты.
    #[cfg(target_os = "linux")]
    Pulse {
        _streams: Vec<pulse::Stream>,
        _worker: Option<Worker>,
    },
    /// Вход или выход карты с драйвером ASIO.
    #[cfg(windows)]
    Asio {
        _attached: crate::asio::Attached,
        _worker: Option<Worker>,
    },
    #[cfg(windows)]
    ProcessLoopback {
        _handle: crate::process_loopback::ProcessLoopback,
    },
    #[cfg(target_os = "linux")]
    AppSound {
        _handle: crate::app_sound::AppSound,
    },
    #[cfg(target_os = "macos")]
    MacSound {
        _handle: crate::mac_sound::MacSound,
    },
}

/// Об изменениях узнаём только опросом: общего для всех систем уведомления в cpal нет.
pub(super) const IDLE_POLL: Duration = Duration::from_secs(2);

pub(super) fn watch_devices(_: &mpsc::Sender<Command>) {}

/// Режим «без обработки системы» есть только у Android.
pub(super) fn natural_microphone(_: &VoiceProcessing) -> bool {
    false
}

fn on_stream_error(
    commands: mpsc::Sender<Command>,
    role: Role,
) -> impl FnMut(cpal::Error) + Send + 'static {
    use cpal::ErrorKind::*;
    move |error| match error.kind() {
        // Поток жив, это лишь сведения о качестве.
        Xrun | RealtimeDenied | DeviceChanged => tracing::debug!("{role:?}: {error}"),
        _ => {
            tracing::warn!("{role:?}: {error}");
            let _ = commands.send(Command::Failed(role));
        }
    }
}

/// Что делать, если поток PipeWire или PulseAudio оборвался.
#[cfg(target_os = "linux")]
fn on_lost(
    commands: &mpsc::Sender<Command>,
    role: Role,
) -> impl FnOnce(String) + Send + 'static + use<> {
    let commands = commands.clone();
    move |error| {
        tracing::warn!("{role:?}: {error}");
        let _ = commands.send(Command::Failed(role));
    }
}

/// Каналы микрофона, который сейчас закрыт.
#[cfg(target_os = "linux")]
pub(super) fn unopened(shared: &Shared, id: Option<&str>) -> Option<MicChannels> {
    let inputs = pulse::Inputs::find(&pulse::client()?, id).ok()?;
    let device = pulse::id_of(&inputs.main.name);
    Some(shared.channels.unopened(device, inputs.own(), inputs.names()))
}

/// Без разговора WASAPI пришлось бы спрашивать об устройстве слишком долго.
#[cfg(not(target_os = "linux"))]
pub(super) fn unopened(_: &Shared, _: Option<&str>) -> Option<MicChannels> {
    None
}

/// ALSA без явного размера буфера копит звук; WASAPI сам выбирает короткий период.
fn low_latency(supported: cpal::SupportedStreamConfig) -> cpal::StreamConfig {
    let mut config: cpal::StreamConfig = supported.into();
    if cfg!(target_os = "linux") {
        config.buffer_size = cpal::BufferSize::Fixed(config.sample_rate / 100);
    }
    config
}

pub(super) fn open_microphone(
    shared: &Arc<Shared>,
    commands: &mpsc::Sender<Command>,
    id: Option<&str>,
) -> Result<(Option<String>, Capture)> {
    #[cfg(windows)]
    let id = match through_asio(shared, id, |name| open_asio_microphone(shared, commands, name)) {
        Ok(opened) => return Ok(opened),
        Err(other) => other,
    };
    let mut state = MicrophoneState::new(shared.clone());
    let deliver = move |frame: &[f32]| {
        if let Ok(frame) = frame.try_into() {
            state.process(frame);
        }
    };
    #[cfg(target_os = "linux")]
    if let Some(client) = pulse::client() {
        return open_card(&client, shared, commands, id, deliver);
    }
    let device = devices::find(id, true).context("микрофон не найден")?;
    let actual = devices::id_of(&device);
    let channels = Some((shared.clone(), actual.clone()));
    let capture = open_capture(&device, 1, commands, Role::Input, channels, deliver)?;
    Ok((actual, capture))
}

/// Открывает устройство через ASIO, если выбрали его. Не вышло — говорит почему и отвечает, что
/// открыть вместо него: разговор важнее, а снова и снова будить драйвер нельзя, иные каждый раз
/// показывают своё окно.
#[cfg(windows)]
fn through_asio<'a>(
    shared: &Shared,
    id: Option<&'a str>,
    open: impl FnOnce(&str) -> Result<(Option<String>, Capture)>,
) -> std::result::Result<(Option<String>, Capture), Option<&'a str>> {
    let Some(name) = id.and_then(|id| id.strip_prefix(crate::asio::PREFIX)) else { return Err(id) };
    open(name).map_err(|error| {
        tracing::warn!("ASIO, {name}: {error:#}");
        (shared.callbacks.error)(format!(
            "Драйвер ASIO не открылся, звук идёт через обычное устройство: {error:#}"
        ));
        None
    })
}

#[cfg(windows)]
fn open_card_driver(
    commands: &mpsc::Sender<Command>,
    name: &str,
) -> Result<Arc<crate::asio::Driver>> {
    let commands = commands.clone();
    crate::asio::Driver::open(name, move || drop(commands.send(Command::Card)))
}

/// Все входы карты сразу. Пока своей смеси нет, слышны первые два: дальше у многих карт идёт звук
/// самого компьютера, и собеседник услышал бы себя.
#[cfg(windows)]
fn open_asio_microphone(
    shared: &Arc<Shared>,
    commands: &mpsc::Sender<Command>,
    name: &str,
) -> Result<(Option<String>, Capture)> {
    let driver = open_card_driver(commands, name)?;
    let channels = driver.inputs();
    if channels == 0 {
        bail!("у карты нет входов");
    }
    let id = format!("{}{name}", crate::asio::PREFIX);
    let mut state = MicrophoneState::new(shared.clone());
    let deliver = move |frame: &[f32]| {
        if let Ok(frame) = frame.try_into() {
            state.process(frame);
        }
    };
    shared.channels.opened(Some(&id), channels.min(2), driver.names().to_vec());
    let mix = Some(shared.clone());
    let (mut sink, worker) =
        pipe(driver.rate(), channels, 1, Role::Input, mix, Vec::new(), deliver)?;
    let attached = driver.listen(move |block| sink.accept(block));
    Ok((Some(id), Capture::Asio { _attached: attached, _worker: Some(worker) }))
}

#[cfg(windows)]
fn open_asio_output(
    shared: &Arc<Shared>,
    commands: &mpsc::Sender<Command>,
    name: &str,
) -> Result<(Option<String>, Capture)> {
    let driver = open_card_driver(commands, name)?;
    let channels = driver.outputs();
    if channels == 0 {
        bail!("у карты нет выходов");
    }
    let mut source = PlaybackSource::new(shared, driver.rate(), channels);
    let attached = driver.play(move |block| source.fill(block));
    let id = format!("{}{name}", crate::asio::PREFIX);
    Ok((Some(id), Capture::Asio { _attached: attached, _worker: None }))
}

/// Микрофон и соседние входы той же карты: их каналы можно свести вместе.
#[cfg(target_os = "linux")]
fn open_card(
    client: &pulseaudio::Client,
    shared: &Arc<Shared>,
    commands: &mpsc::Sender<Command>,
    id: Option<&str>,
    deliver: impl FnMut(&[f32]) + Send + 'static,
) -> Result<(Option<String>, Capture)> {
    let inputs = pulse::Inputs::find(client, id)?;
    let actual = pulse::id_of(&inputs.main.name);
    let rate = inputs.main.sample_spec.sample_rate;
    let own = inputs.own();
    if own == 0 || rate == 0 {
        bail!("устройство не сообщило число каналов");
    }
    let mut streams = Vec::new();
    let mut others = Vec::new();
    for source in &inputs.others {
        let count = usize::from(source.channel_map.num_channels());
        let (mut feed, neighbour) = neighbour(rate as usize, count);
        let accept = move |samples: &[f32]| feed.accept(samples);
        // Сосед необязателен: без него микрофон всё равно работает.
        let lost = |error: String| tracing::debug!("соседний вход: {error}");
        match pulse::record(client, source, rate, accept, lost) {
            Ok(stream) => streams.push(stream),
            Err(error) => tracing::debug!("соседний вход: {error:#}"),
        }
        others.push(neighbour);
    }
    shared.channels.opened(Some(&actual), own, inputs.names());
    let mix = Some(shared.clone());
    let (mut sink, worker) = pipe(rate, own, 1, Role::Input, mix, others, deliver)?;
    let accept = move |samples: &[f32]| sink.accept(samples);
    streams.push(pulse::record(
        client,
        &inputs.main,
        rate,
        accept,
        on_lost(commands, Role::Input),
    )?);
    Ok((Some(actual), Capture::Pulse { _streams: streams, _worker: Some(worker) }))
}

/// Соседний вход карты: звук с него приходит отдельным потоком и ждёт здесь своей очереди.
struct Neighbour {
    samples: rtrb::Consumer<f32>,
    channels: usize,
    /// Столько ждём, прежде чем начать: потоки приходят не в один миг.
    cushion: usize,
    ready: bool,
}

/// Сторона драйвера у соседнего входа.
#[cfg(any(target_os = "linux", windows))]
struct Feed {
    producer: rtrb::Producer<f32>,
    channels: usize,
}

#[cfg(any(target_os = "linux", windows))]
impl Feed {
    fn accept<T: SizedSample>(&mut self, data: &[T])
    where
        f32: FromSample<T>,
    {
        for group in data.chunks_exact(self.channels) {
            if self.producer.slots() < self.channels {
                break;
            }
            for sample in group {
                let _ = self.producer.push(f32::from_sample_(*sample));
            }
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
fn neighbour(rate: usize, channels: usize) -> (Feed, Neighbour) {
    let (producer, samples) = rtrb::RingBuffer::new((rate / 5 * channels).max(1));
    let waiting = Neighbour { samples, channels, cushion: rate / 100 * channels, ready: false };
    (Feed { producer, channels }, waiting)
}

impl Neighbour {
    /// Перед каждым куском: не отстал ли он от микрофона.
    fn settle(&mut self) {
        let waiting = self.samples.slots();
        if waiting > self.cushion * 6 {
            let extra = (waiting - self.cushion * 2) / self.channels * self.channels;
            if let Ok(chunk) = self.samples.read_chunk(extra) {
                chunk.commit_all();
            }
        }
        self.ready |= waiting >= self.cushion * 2;
    }

    fn next(&mut self) -> f32 {
        if !self.ready {
            return 0.0;
        }
        self.samples.pop().unwrap_or(0.0)
    }

    /// Хватит ли ещё на один отсчёт всех его каналов.
    fn check(&mut self) {
        self.ready &= self.samples.slots() >= self.channels;
    }
}

pub(super) fn open_system(
    shared: &Arc<Shared>,
    commands: &mpsc::Sender<Command>,
    id: &str,
) -> Result<(Option<String>, Capture)> {
    let owner = shared.clone();
    let deliver = move |frame: &[f32]| {
        let samples: Vec<i16> = frame.iter().map(|s| to_i16(*s)).collect();
        (owner.callbacks.system)(&samples);
    };
    #[cfg(windows)]
    if let Some(only) = devices::sound_of(id) {
        let handle = crate::process_loopback::ProcessLoopback::start(only, deliver)?;
        return Ok((Some(id.into()), Capture::ProcessLoopback { _handle: handle }));
    }
    #[cfg(target_os = "linux")]
    if let Some(only) = devices::sound_of(id) {
        let commands = commands.clone();
        let failed = move || drop(commands.send(Command::Failed(Role::System)));
        let handle = crate::app_sound::AppSound::start(only, deliver, failed)?;
        return Ok((Some(id.into()), Capture::AppSound { _handle: handle }));
    }
    #[cfg(target_os = "macos")]
    if let Some(only) = devices::sound_of(id) {
        let handle = crate::mac_sound::MacSound::start(only, deliver)?;
        return Ok((Some(id.into()), Capture::MacSound { _handle: handle }));
    }
    let device = devices::find(Some(id), true)
        .filter(|d| devices::id_of(d).as_deref() == Some(id))
        .context("источник пропал")?;
    let capture = open_capture(&device, 2, commands, Role::System, None, deliver)?;
    Ok((Some(id.into()), capture))
}

/// Поток обработки, который останавливается вместе с устройством.
pub(super) struct Worker {
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

/// Открывает вход в том виде, в каком его отдаёт драйвер, и сразу запускает.
macro_rules! listen {
    ($device:expr, $config:expr, $format:expr, $sink:ident, $error:expr) => {
        listen!($device, $config, $format, $sink, $error;
            F32 => f32, F64 => f64, I16 => i16, I32 => i32, U8 => u8, U16 => u16, I24 => cpal::I24)
    };
    ($device:expr, $config:expr, $format:expr, $sink:ident, $error:expr;
        $($name:ident => $type:ty),*) => {
        match $format {
            $(SampleFormat::$name => $device.build_input_stream(
                $config,
                move |data: &[$type], _: &_| $sink.accept(data),
                $error,
                None,
            ).map_err(anyhow::Error::from),)*
            other => Err(anyhow!("формат {other} не поддерживается")),
        }
        .and_then(|stream| {
            stream.play()?;
            Ok(stream)
        })
    };
}

type Card = (Vec<cpal::Stream>, Vec<Neighbour>, Vec<(String, usize)>);

/// Открывает остальные входы карты; какой не открылся, без того и обойдёмся.
#[cfg(windows)]
fn open_neighbours(device: &cpal::Device, rate: u32, own: usize) -> Card {
    let (mut streams, mut others) = (Vec::new(), Vec::new());
    let mut names = vec![(devices::short(device), own)];
    for one in devices::neighbours(device) {
        let Ok(supported) = one.default_input_config() else { continue };
        let format = supported.sample_format();
        let config = low_latency(supported);
        let count = usize::from(config.channels);
        // Часы у карты одни, другой бывает только настройка этого входа в Windows.
        if count == 0 || config.sample_rate != rate {
            tracing::info!("соседний вход работает на другой частоте");
            continue;
        }
        let (mut feed, neighbour) = neighbour(rate as usize, count);
        let error = |error: cpal::Error| tracing::debug!("соседний вход: {error}");
        match listen!(one, config, format, feed, error) {
            Ok(stream) => {
                streams.push(stream);
                others.push(neighbour);
                names.push((devices::short(&one), count));
            }
            Err(error) => tracing::debug!("соседний вход: {error:#}"),
        }
    }
    (streams, others, names)
}

/// Без звукового сервера ALSA отдаёт карту целиком.
#[cfg(not(windows))]
fn open_neighbours(_: &cpal::Device, _: u32, own: usize) -> Card {
    (Vec::new(), Vec::new(), vec![(String::new(), own)])
}

/// Открывает захват и отдаёт кадры по 10 мс с `out_channels` каналами, 48 кГц.
fn open_capture(
    device: &cpal::Device,
    out_channels: usize,
    commands: &mpsc::Sender<Command>,
    role: Role,
    microphone: Option<(Arc<Shared>, Option<String>)>,
    deliver: impl FnMut(&[f32]) + Send + 'static,
) -> Result<Capture> {
    let supported = device.default_input_config()?;
    let format = supported.sample_format();
    let config = low_latency(supported);
    let (channels, rate) = (config.channels as usize, config.sample_rate);
    if channels == 0 {
        bail!("устройство не сообщило число каналов");
    }

    let (mut streams, others) = match &microphone {
        Some((shared, id)) => {
            let (streams, others, names) = open_neighbours(device, rate, channels);
            shared.channels.opened(id.as_deref(), channels, crate::channels::labels(&names));
            (streams, others)
        }
        None => Default::default(),
    };
    let mix = microphone.map(|(shared, _)| shared);
    let (mut sink, worker) = pipe(rate, channels, out_channels, role, mix, others, deliver)?;
    let error = on_stream_error(commands.clone(), role);
    streams.push(listen!(device, config, format, sink, error)?);
    Ok(Capture::Stream { _streams: streams, _worker: Some(worker) })
}

/// Путь от драйвера к обработке: одна сторона складывает звук в кольцо, другая режет на кадры.
fn pipe(
    rate: u32,
    channels: usize,
    out_channels: usize,
    role: Role,
    mix: Option<Arc<Shared>>,
    others: Vec<Neighbour>,
    mut deliver: impl FnMut(&[f32]) + Send + 'static,
) -> Result<(CaptureSink, Worker)> {
    // Полсекунды запаса: обработка не должна тормозить поток драйвера.
    let (producer, mut consumer) = rtrb::RingBuffer::new(rate as usize / 2 * out_channels);
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let thread = thread::Builder::new().name(format!("audio-{role:?}")).spawn(move || {
        let mut resamplers: Vec<_> =
            (0..out_channels).map(|_| Resampler::new(rate, SAMPLE_RATE)).collect();
        let mut raw = vec![Vec::new(); out_channels];
        let mut ready = vec![Vec::new(); out_channels];
        let mut frame = vec![0.0; FRAME * out_channels];
        while !stopped.load(Relaxed) {
            while consumer.slots() >= out_channels {
                for channel in &mut raw {
                    channel.push(consumer.pop().unwrap_or(0.0));
                }
            }
            for ((raw, ready), resampler) in raw.iter_mut().zip(&mut ready).zip(&mut resamplers) {
                resampler.process(raw, ready);
                raw.clear();
            }
            while ready[0].len() >= FRAME {
                for (c, ready) in ready.iter_mut().enumerate() {
                    for (i, sample) in ready.drain(..FRAME).enumerate() {
                        frame[i * out_channels + c] = sample;
                    }
                }
                deliver(&frame);
            }
            thread::park_timeout(Duration::from_millis(20));
        }
    })?;

    let wake = thread.thread().clone();
    let sink = CaptureSink { producer, wake, channels, out_channels, mix, others };
    Ok((sink, Worker { stop, thread: Some(thread) }))
}

/// Сторона драйвера: сводит каналы и складывает в кольцо, ничего не выделяя.
struct CaptureSink {
    producer: rtrb::Producer<f32>,
    wake: thread::Thread,
    channels: usize,
    out_channels: usize,
    /// Как свести каналы микрофона.
    mix: Option<Arc<Shared>>,
    others: Vec<Neighbour>,
}

impl CaptureSink {
    fn accept<T: SizedSample>(&mut self, data: &[T])
    where
        f32: FromSample<T>,
    {
        self.others.iter_mut().for_each(Neighbour::settle);
        for group in data.chunks_exact(self.channels) {
            if self.producer.slots() < self.out_channels {
                break;
            }
            let sample = |i: usize| f32::from_sample_(group[i.min(self.channels - 1)]);
            if let Some(shared) = &self.mix {
                self.others.iter_mut().for_each(Neighbour::check);
                let own = group.iter().map(|one| f32::from_sample_(*one));
                let others = self
                    .others
                    .iter_mut()
                    .flat_map(|one| (0..one.channels).map(move |_| one.next()));
                let _ = self.producer.push(shared.channels.mix(own.chain(others)));
            } else {
                for channel in 0..self.out_channels {
                    let _ = self.producer.push(sample(channel));
                }
            }
        }
        self.wake.unpark();
    }
}

pub(super) fn open_output(
    shared: &Arc<Shared>,
    commands: &mpsc::Sender<Command>,
    id: Option<&str>,
) -> Result<(Option<String>, Capture)> {
    #[cfg(target_os = "linux")]
    if let Some(client) = pulse::client() {
        let sink = pulse::find_output(&client, id)?;
        let channels = usize::from(sink.channel_map.num_channels());
        if channels == 0 || sink.sample_spec.sample_rate == 0 {
            return Err(anyhow!("устройство не сообщило число каналов"));
        }
        let mut source = PlaybackSource::new(shared, sink.sample_spec.sample_rate, channels);
        source.sides = pulse::sides(&sink.channel_map);
        let fill = move |data: &mut [f32]| source.fill(data);
        let stream = pulse::play(&client, &sink, fill, on_lost(commands, Role::Output))?;
        let actual = Some(pulse::id_of(&sink.name));
        return Ok((actual, Capture::Pulse { _streams: vec![stream], _worker: None }));
    }
    #[cfg(windows)]
    let id = match through_asio(shared, id, |name| open_asio_output(shared, commands, name)) {
        Ok(opened) => return Ok(opened),
        Err(other) => other,
    };
    let device = devices::find(id, false).context("динамики не найдены")?;
    let actual = devices::id_of(&device);
    let supported = device.default_output_config()?;
    let format = supported.sample_format();
    let config = low_latency(supported);
    let channels = config.channels as usize;
    if channels == 0 {
        return Err(anyhow!("устройство не сообщило число каналов"));
    }

    let mut source = PlaybackSource::new(shared, config.sample_rate, channels);
    let error = on_stream_error(commands.clone(), Role::Output);
    macro_rules! build {
        ($($format:ident => $type:ty),*) => {
            match format {
                $(SampleFormat::$format => device.build_output_stream(
                    config,
                    move |data: &mut [$type], _: &_| source.fill(data),
                    error,
                    None,
                )?,)*
                other => bail!("формат {other} не поддерживается"),
            }
        };
    }
    let stream = build!(F32 => f32, F64 => f64, I16 => i16, I32 => i32, U8 => u8, U16 => u16,
        I24 => cpal::I24);
    stream.play()?;
    Ok((actual, Capture::Stream { _streams: vec![stream], _worker: None }))
}

struct PlaybackSource {
    shared: Arc<Shared>,
    resamplers: [Resampler; 2],
    ready: [Vec<f32>; 2],
    read: usize,
    channels: usize,
    /// Какой канал левый, а какой правый.
    sides: (usize, usize),
}

impl PlaybackSource {
    fn new(shared: &Arc<Shared>, rate: u32, channels: usize) -> Self {
        Self {
            shared: shared.clone(),
            resamplers: std::array::from_fn(|_| Resampler::new(SAMPLE_RATE, rate)),
            ready: Default::default(),
            read: 0,
            channels,
            sides: (0, 1),
        }
    }

    fn fill<T: SizedSample + FromSample<f32>>(&mut self, data: &mut [T]) {
        for group in data.chunks_exact_mut(self.channels) {
            while self.read >= self.ready[0].len() {
                self.ready.iter_mut().for_each(Vec::clear);
                self.read = 0;
                self.render();
            }
            let (left, right) = (self.ready[0][self.read], self.ready[1][self.read]);
            self.read += 1;
            for (i, out) in group.iter_mut().enumerate() {
                let sample = match (self.channels, i) {
                    (1, _) => (left + right) / 2.0,
                    (_, i) if i == self.sides.0 => left,
                    (_, i) if i == self.sides.1 => right,
                    // В центр и тылы многоканальных систем голос не дублируем.
                    _ => 0.0,
                };
                *out = T::from_sample_(sample);
            }
        }
    }

    fn render(&mut self) {
        let stereo = self.shared.render();
        for (channel, (resampler, ready)) in
            self.resamplers.iter_mut().zip(&mut self.ready).enumerate()
        {
            let samples: [f32; FRAME] = std::array::from_fn(|i| stereo[i * 2 + channel]);
            resampler.process(&samples, ready);
        }
    }
}
