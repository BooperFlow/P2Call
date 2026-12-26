//! Устройства Windows и Linux через cpal.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use p2c_shared::VoiceProcessing;

use super::{Command, MicrophoneState, Role, Shared};
use crate::{FRAME, Resampler, SAMPLE_RATE, devices, to_i16};

pub(super) enum Capture {
    Stream {
        _stream: cpal::Stream,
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

/// PulseAudio без явного размера буфера копит звук секундами; WASAPI сам выбирает короткий
/// период.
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
    let device = devices::find(id, true).context("микрофон не найден")?;
    let actual = devices::id_of(&device);
    let mut state = MicrophoneState::new(shared.clone());
    let channels = Some((shared.clone(), actual.clone()));
    let capture = open_capture(&device, 1, commands, Role::Input, channels, move |frame| {
        if let Ok(frame) = frame.try_into() {
            state.process(frame);
        }
    })?;
    Ok((actual, capture))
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
    if id == devices::SYSTEM_EXCEPT_SELF {
        let handle = crate::process_loopback::ProcessLoopback::start(deliver)?;
        return Ok((Some(id.into()), Capture::ProcessLoopback { _handle: handle }));
    }
    #[cfg(target_os = "linux")]
    if id == devices::SYSTEM_EXCEPT_SELF {
        let commands = commands.clone();
        let failed = move || drop(commands.send(Command::Failed(Role::System)));
        let handle = crate::app_sound::AppSound::start(deliver, failed)?;
        return Ok((Some(id.into()), Capture::AppSound { _handle: handle }));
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

/// Открывает захват и отдаёт кадры по 10 мс с `out_channels` каналами, 48 кГц.
fn open_capture(
    device: &cpal::Device,
    out_channels: usize,
    commands: &mpsc::Sender<Command>,
    role: Role,
    microphone: Option<(Arc<Shared>, Option<String>)>,
    mut deliver: impl FnMut(&[f32]) + Send + 'static,
) -> Result<Capture> {
    let supported = device.default_input_config()?;
    let format = supported.sample_format();
    let config = low_latency(supported);
    let (channels, rate) = (config.channels as usize, config.sample_rate);
    if channels == 0 {
        bail!("устройство не сообщило число каналов");
    }

    if let Some((shared, id)) = &microphone {
        shared.channels.opened(id.as_deref(), channels);
    }
    let mix = microphone.map(|(shared, _)| shared);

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

    let mut sink =
        CaptureSink { producer, wake: thread.thread().clone(), channels, out_channels, mix };
    let worker = Worker { stop, thread: Some(thread) };
    let error = on_stream_error(commands.clone(), role);
    macro_rules! build {
        ($($format:ident => $type:ty),*) => {
            match format {
                $(SampleFormat::$format => device.build_input_stream(
                    config,
                    move |data: &[$type], _: &_| sink.accept(data),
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
    Ok(Capture::Stream { _stream: stream, _worker: Some(worker) })
}

/// Сторона драйвера: сводит каналы и складывает в кольцо, ничего не выделяя.
struct CaptureSink {
    producer: rtrb::Producer<f32>,
    wake: thread::Thread,
    channels: usize,
    out_channels: usize,
    /// Как свести каналы микрофона.
    mix: Option<Arc<Shared>>,
}

impl CaptureSink {
    fn accept<T: SizedSample>(&mut self, data: &[T])
    where
        f32: FromSample<T>,
    {
        for group in data.chunks_exact(self.channels) {
            if self.producer.slots() < self.out_channels {
                break;
            }
            let sample = |i: usize| f32::from_sample_(group[i.min(self.channels - 1)]);
            if let Some(shared) = &self.mix {
                let all = group.iter().map(|one| f32::from_sample_(*one));
                let _ = self.producer.push(shared.channels.mix(all));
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
    let device = devices::find(id, false).context("динамики не найдены")?;
    let actual = devices::id_of(&device);
    let supported = device.default_output_config()?;
    let format = supported.sample_format();
    let config = low_latency(supported);
    let channels = config.channels as usize;
    if channels == 0 {
        return Err(anyhow!("устройство не сообщило число каналов"));
    }

    let mut source = PlaybackSource {
        shared: shared.clone(),
        resamplers: std::array::from_fn(|_| Resampler::new(SAMPLE_RATE, config.sample_rate)),
        ready: Default::default(),
        read: 0,
        channels,
    };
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
    Ok((actual, Capture::Stream { _stream: stream, _worker: None }))
}

struct PlaybackSource {
    shared: Arc<Shared>,
    resamplers: [Resampler; 2],
    ready: [Vec<f32>; 2],
    read: usize,
    channels: usize,
}

impl PlaybackSource {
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
                    (_, 0) => left,
                    (_, 1) => right,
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
