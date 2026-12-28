use std::borrow::Cow;
use std::collections::VecDeque;
use std::ffi::{CStr, c_char, c_void};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use ntgcalls::{
    AudioDescription, Codec, Format, FrameData, MediaDescription, MediaSource, NTgCalls, RTCServer,
    StreamDevice, StreamMode, StreamStatus, VideoDescription, VideoRotation,
};
use ntgcalls_sys as sys;
use p2c_shared::{VideoCard, VideoSource, VideoSources};
use tokio::sync::{Mutex, mpsc};
use tokio::time::timeout;

#[cfg(windows)]
use crate::windows_screen::ScreenCapture;
use crate::*;

#[path = "press.rs"]
mod press;
use press::Press;

pub struct CallEngine {
    calls: NTgCalls,
    /// Чем сжимать видео: номер видеокарты, [`PROCESSOR`] или ничего — тогда решает библиотека.
    encoder: parking_lot::RwLock<Option<String>>,
    /// Сжатия [`SHARED`] и [`SMALL`].
    presses: [Press; 2],
    /// Время последнего кадра, отданного [`SMALL`].
    small: AtomicI64,
    /// Когда приложение отдавало кадры своего экрана: последнее время кадра и моменты за [`PACE`].
    pace: parking_lot::Mutex<(i64, VecDeque<Instant>)>,
    /// Что происходит с захватом, пока он запускается. Запускается он по одному.
    capture: Mutex<mpsc::UnboundedReceiver<CaptureStep>>,
    #[cfg(windows)]
    screen: Mutex<Option<ScreenCapture>>,
    #[cfg(windows)]
    events: Arc<EventHandler>,
}

/// Камеру снимает отдельный «звонок»: так она включается один раз, сколько бы человек её ни
/// смотрело. С экраном в Linux так не выйдет: его кадры библиотека приложению не отдаёт, и снимает он
/// себя сам в каждом соединении. Отдельный «звонок» тут нужен, чтобы разрешение спросили сразу
/// и чтобы заметить, когда показ прервут.
///
/// Источник библиотека включает, только когда звонок соединился, поэтому захват соединяется
/// с напарником внутри этой же программы. Камере он нужен на мгновение: дальше источник работает
/// сам, а сжимать видео впустую незачем. С экраном напарник остаётся: он принимает маленькую
/// картинку, и по ней человек видит, что показывает.
///
/// Номера этих звонков не пересекаются с [`LinkId`].
const CAPTURE: i64 = 1 << 40;
const PARTNER: i64 = 2;
/// Свой экран для предпросмотра: мелко и редко, чтобы не отбирать силы у самого стрима.
const PREVIEW: VideoSize = VideoSize { width: 640, height: 360, fps: 15 };
const CAPTURE_START: Duration = Duration::from_secs(10);

enum CaptureStep {
    Signal(i64, Vec<u8>),
    Connected(i64),
}

fn capture_id(capture: Capture) -> i64 {
    CAPTURE + matches!(capture, Capture::Screen) as i64
}

/// Кому принадлежит событие библиотеки.
enum Owner {
    Link(LinkId),
    /// Общее сжатие: сторона, что сжимает, и её напарник, что забирает готовое.
    Press(LinkId),
    Tray(usize),
    Own(Capture),
    Partner(Capture),
}

fn owner(chat: i64) -> Owner {
    if let Some(index) = press::TRAYS.iter().position(|tray| *tray == chat) {
        return Owner::Tray(index);
    }
    match chat - CAPTURE {
        0 => Owner::Own(Capture::Camera),
        1 => Owner::Own(Capture::Screen),
        2 => Owner::Partner(Capture::Camera),
        3 => Owner::Partner(Capture::Screen),
        _ => match chat as LinkId {
            link if press::number(link).is_some() => Owner::Press(link),
            link => Owner::Link(link),
        },
    }
}

/// Записи библиотеки уходят в `log`: по ним видно, почему не устанавливается связь.
unsafe extern "C" fn log_line(message: sys::ntg_log_message, _: *mut c_void) {
    let text = |text: *const c_char| match text.is_null() {
        true => Cow::Borrowed(""),
        // SAFETY: библиотека передаёт строки C, которые живут до конца вызова.
        false => unsafe { CStr::from_ptr(text) }.to_string_lossy(),
    };
    let level = match message.level {
        sys::NTG_LOG_ERROR => log::Level::Error,
        sys::NTG_LOG_WARNING => log::Level::Warn,
        sys::NTG_LOG_INFO => log::Level::Info,
        _ => log::Level::Debug,
    };
    let (file, words) = (text(message.file), text(message.message));
    if file.starts_with("video_report")
        && let Some(report) = parse_report(&words)
    {
        let mut reports = REPORTS.lock();
        reports.retain(|(at, _)| at.elapsed() < REPORT_LIFE);
        reports.push((Instant::now(), report));
    }
    if file.starts_with("passthrough_video_encoder") {
        press::hear(&words);
    }
    log::log!(target: "ntgcalls", level, "{file}:{} {words}", message.line);
}

/// Как сжимается видео, библиотека рассказывает только в записях, раз в пять секунд.
static REPORTS: parking_lot::Mutex<Vec<(Instant, Sending)>> = parking_lot::Mutex::new(Vec::new());
const REPORT_LIFE: Duration = Duration::from_secs(6);
/// За сколько времени считаем скорость своего экрана.
const PACE: Duration = Duration::from_secs(5);

/// «Sending H264 1920x1080 at 58.2 fps, 6.10 Mbps of 10.00 Mbps allowed, encoder OpenH264»
fn parse_report(line: &str) -> Option<Sending> {
    let mut words = line.strip_prefix("Sending ")?.split(' ').skip(1);
    let (width, height) = words.next()?.split_once('x')?;
    let fps = words.nth(1)?.parse().ok()?;
    let encoder = line.split_once("encoder ")?.1;
    // Готовые кадры зрителю просто пересылают, а сжимали их не для него.
    if encoder.starts_with("passthrough") {
        return None;
    }
    Some(Sending {
        width: width.parse().ok()?,
        height: height.parse().ok()?,
        fps,
        // Кодировщики видеокарт библиотека берёт только из FFmpeg.
        hardware: encoder.starts_with("FFmpeg"),
    })
}

// SAFETY: каждый метод `NTgCalls` принимает `&self`, копирует указатель на экземпляр и
// выполняет вызов C в `spawn_blocking`; сам экземпляр защищён мьютексами библиотеки.
// Обработчики, единственное изменяемое поле, задаются в `new` до передачи между потоками.
unsafe impl Sync for CallEngine {}

/// Будущее метода `NTgCalls`: держит `&NTgCalls`, и потому без обёртки не `Send`.
struct Portable<F>(F);

// SAFETY: по той же причине, что и `Sync` для `CallEngine`.
unsafe impl<F> Send for Portable<F> {}

impl<F: Future> Future for Portable<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        // SAFETY: структурное закрепление единственного поля, из-под которого ничего не двигают.
        unsafe { self.map_unchecked_mut(|s| &mut s.0) }.poll(cx)
    }
}

impl CallEngine {
    pub fn new(handler: EventHandler) -> Result<Self> {
        // У библиотеки своя glib (vendor/ntgcalls-sys), и кроме неё самой этот цикл крутить некому:
        // без него система не смогла бы ответить на просьбу показать экран.
        #[cfg(target_os = "linux")]
        NTgCalls::enable_glib_loop(true)?;

        // SAFETY: функция живёт всё время программы и не ждёт данных.
        unsafe { sys::ntg_set_log_callback(Some(log_line), std::ptr::null_mut()) };
        #[cfg(not(target_os = "ios"))]
        crate::encoder::improve();
        let handler = Arc::new(handler);
        let (steps, capture) = mpsc::unbounded_channel();
        let presses = <[Press; 2]>::default();
        let mut calls = NTgCalls::new();

        let (events, step, broken) = (handler.clone(), steps.clone(), presses.clone());
        calls.on_connection_change(move |chat, info| {
            use ntgcalls::ConnectionState::*;
            let owner = owner(chat);
            let Owner::Link(link) = owner else {
                if info.state == Connected {
                    let _ = step.send(CaptureStep::Connected(chat));
                } else if let Owner::Press(which) = owner
                    && matches!(info.state, Failed | Timeout)
                {
                    broken[usize::from(which == SMALL)].fail();
                    events(EngineEvent::SharingFailed(which));
                }
                return;
            };
            let state = match info.state {
                Connecting => ConnectionState::Connecting,
                Connected => ConnectionState::Connected,
                Failed | Timeout => ConnectionState::Failed,
                Closed => ConnectionState::Closed,
            };
            events(EngineEvent::Connection { link, state });
        });

        let events = handler.clone();
        calls.on_signaling_data(move |chat, data| {
            if let Owner::Link(link) = owner(chat) {
                events(EngineEvent::Signal { link, data });
            } else {
                let _ = steps.send(CaptureStep::Signal(chat, data));
            }
        });

        let events = handler.clone();
        calls.on_remote_source_change(move |chat, source| {
            let Owner::Link(link) = owner(chat) else { return };
            let active = source.state == StreamStatus::Active;
            events(match source.device {
                StreamDevice::Microphone => EngineEvent::RemoteMuted { link, muted: !active },
                StreamDevice::Camera | StreamDevice::Screen => {
                    EngineEvent::RemoteVideo { link, active }
                }
                StreamDevice::Speaker => return,
            });
        });

        let (events, trays) = (handler.clone(), presses.clone());
        calls.on_frames(move |chat, mode, device, frames| {
            let owner = owner(chat);
            if let Owner::Tray(index) = owner {
                if mode == StreamMode::Playback && device == StreamDevice::Camera {
                    trays[index].collect(frames);
                }
                return;
            }
            match (owner, device) {
                (Owner::Link(link), StreamDevice::Microphone | StreamDevice::Speaker) => {
                    if mode == StreamMode::Playback {
                        let sound = frames
                            .into_iter()
                            .filter(|f| f.frame_data.codec == Codec::Pcm)
                            .map(|f| (link, bytes_to_pcm(&f.data)))
                            .collect();
                        events(EngineEvent::Audio(sound));
                    }
                }
                (_, StreamDevice::Microphone | StreamDevice::Speaker) => {}
                (owner, StreamDevice::Camera | StreamDevice::Screen) => {
                    let source = match owner {
                        Owner::Link(link) if mode == StreamMode::Playback => {
                            FrameSource::Remote(link)
                        }
                        Owner::Own(capture) if mode == StreamMode::Capture => {
                            FrameSource::Own(capture)
                        }
                        Owner::Partner(Capture::Screen) if mode == StreamMode::Playback => {
                            FrameSource::Own(Capture::Screen)
                        }
                        _ => return,
                    };
                    for frame in frames {
                        let info = &frame.frame_data;
                        if info.codec != Codec::I420 {
                            if let FrameSource::Remote(link) = source {
                                events(EngineEvent::Packet(VideoPacket {
                                    link,
                                    width: info.width.into(),
                                    height: info.height.into(),
                                    key: info.keyframe,
                                    time: info.absolute_capture_timestamp_ms,
                                    plain: info.codec == Codec::H264 && degrees(info.rotation) == 0,
                                    due: None,
                                    data: frame.data,
                                }));
                            }
                            continue;
                        }
                        events(EngineEvent::Video(VideoFrame {
                            source,
                            width: frame.frame_data.width.into(),
                            height: frame.frame_data.height.into(),
                            rotation: degrees(frame.frame_data.rotation),
                            data: frame.data,
                        }));
                    }
                }
            }
        });

        let events = handler.clone();
        calls.on_stream_end(move |chat, _, _| {
            if let Owner::Own(capture) = owner(chat) {
                events(EngineEvent::CaptureEnded(capture));
            }
        });

        Ok(Self {
            calls,
            encoder: Default::default(),
            presses,
            small: AtomicI64::new(i64::MIN / 2),
            pace: Default::default(),
            capture: Mutex::new(capture),
            #[cfg(windows)]
            screen: Mutex::new(None),
            #[cfg(windows)]
            events: handler,
        })
    }

    /// Готовит соединение: дальше стороны обмениваются сигналами, пока не найдут друг друга.
    /// С `packed` чужое видео придёт сжатым, и сменить это потом нельзя.
    pub async fn open(
        &self,
        link: LinkId,
        key: &[u8],
        outgoing: bool,
        paths: Paths<'_>,
        tracks: Tracks,
        packed: bool,
    ) -> Result<()> {
        let chat = i64::from(link);
        let servers: Vec<_> =
            (1..).zip(paths.servers).map(|(id, server)| rtc_server(id, server)).collect();
        Portable(self.calls.create_p2p_call(chat)).await?;
        let opened = async {
            Portable(self.calls.skip_exchange(chat, key, outgoing)).await?;
            self.set_tracks(link, tracks).await?;
            let media = everything(packed);
            Portable(self.calls.set_stream_sources(chat, StreamMode::Playback, &media)).await?;
            let versions = [PROTOCOL.to_owned()];
            Portable(self.calls.connect_p2p(chat, &servers, &versions, paths.direct, None)).await?;
            anyhow::Ok(())
        }
        .await;
        if opened.is_err() {
            self.close(link).await;
        }
        opened
    }

    /// Просит у собеседника полный кадр видео: сторона отписывается и подписывается снова, а новому
    /// подписчику видео всегда начинают с полного. Соединение и звук при этом не прерываются.
    pub async fn refresh(&self, link: LinkId, packed: bool) -> Result<()> {
        self.resubscribe(link.into(), everything(packed)).await
    }

    async fn resubscribe(&self, chat: i64, media: MediaDescription) -> Result<()> {
        let deaf = MediaDescription { camera: None, screen: None, ..media.clone() };
        for media in [deaf, media] {
            Portable(self.calls.set_stream_sources(chat, StreamMode::Playback, &media)).await?;
        }
        Ok(())
    }

    pub async fn signal(&self, link: LinkId, data: &[u8]) -> Result<()> {
        Ok(Portable(self.calls.send_signaling_data(link.into(), data)).await?)
    }

    pub async fn close(&self, link: LinkId) {
        self.presses[0].leave(link);
        // Соединения могло уже и не быть.
        let _ = Portable(self.calls.stop(link.into())).await;
    }

    pub async fn set_tracks(&self, link: LinkId, tracks: Tracks) -> Result<()> {
        let inside = press::number(link);
        let lean = inside.is_some_and(|index| self.presses[index].is_lean());
        let media = MediaDescription {
            // Звук зрители получают прямо от приложения.
            microphone: inside.is_none().then(|| external_audio(tracks.stereo)),
            speaker: None,
            camera: tracks.video.as_ref().map(|video| self.describe_video(video, lean)),
            screen: None,
        };
        let shared = tracks.video == Some(Video::Shared);
        if !shared {
            self.presses[0].leave(link);
        }
        let _codec = inside.map(|index| self.presses[index].choose_codec());
        Portable(self.calls.set_stream_sources(link.into(), StreamMode::Capture, &media)).await?;
        if shared {
            self.presses[0].join(link);
        }
        Ok(())
    }

    fn describe_video(&self, video: &Video, lean: bool) -> VideoDescription {
        let room = |size, fitted| if lean { size } else { with_room(size, fitted) };
        let video = match video {
            Video::Frames(size) => external_video(room(*size, false)),
            Video::Shared => press::shared_video(),
            Video::Screen(input) => captured_video(
                Capture::Screen,
                &VideoInput { size: room(input.size, true), ..input.clone() },
            ),
        };
        VideoDescription { encoder: self.encoder.read().clone(), ..video }
    }

    /// Чем сжимать видео. Действует на соединения, которым после этого зададут дорожки.
    pub fn set_encoder(&self, encoder: Option<String>) {
        *self.encoder.write() = encoder;
    }

    pub async fn set_muted(&self, link: LinkId, muted: bool) -> Result<()> {
        if muted {
            Portable(self.calls.mute(link.into())).await?;
        } else {
            Portable(self.calls.unmute(link.into())).await?;
        }
        Ok(())
    }

    /// Отправляет 10 мс звука. Вызовы должны идти строго один за другим.
    pub async fn send_audio(&self, link: LinkId, samples: &[i16]) -> Result<()> {
        let info = FrameData {
            absolute_capture_timestamp_ms: 0,
            rotation: VideoRotation::VideoRotation0,
            width: 0,
            height: 0,
            codec: Codec::Pcm,
            keyframe: false,
        };
        let data = pcm_to_bytes(samples);
        let send =
            self.calls.send_external_frame(link.into(), StreamDevice::Microphone, &data, &info);
        Ok(Portable(send).await?)
    }

    pub async fn send_video(&self, link: LinkId, frame: &VideoFrame, time_ms: i64) -> Result<()> {
        let small;
        let mut frame = frame;
        if link == SMALL {
            // Больше тридцати кадров в секунду маленькой версии не нужно.
            let last = self.small.swap(time_ms, Ordering::Relaxed);
            if (0..25).contains(&(time_ms - last)) {
                self.small.store(last, Ordering::Relaxed);
                return Ok(());
            }
            small = crate::shrink::shrink(frame);
            frame = small.as_ref().unwrap_or(frame);
        }
        let info = FrameData {
            // Ноль для библиотеки значит «времени нет»: она взяла бы свои часы, и все следующие кадры
            // показались бы ей старыми.
            absolute_capture_timestamp_ms: time_ms.max(1),
            rotation: match frame.rotation {
                90 => VideoRotation::VideoRotation90,
                180 => VideoRotation::VideoRotation180,
                270 => VideoRotation::VideoRotation270,
                _ => VideoRotation::VideoRotation0,
            },
            width: frame.width as u16,
            height: frame.height as u16,
            codec: Codec::I420,
            keyframe: false,
        };
        if frame.source == FrameSource::Own(Capture::Screen) {
            self.count_frame(time_ms);
        }
        let send =
            self.calls.send_external_frame(link.into(), StreamDevice::Camera, &frame.data, &info);
        Ok(Portable(send).await?)
    }

    /// Начинает снимать. Кадры камеры приходят событиями [`FrameSource::Own`], а экран после этого
    /// можно показывать через [`Video::Screen`] с тем же `device`.
    pub async fn start_capture(&self, capture: Capture, input: &VideoInput) -> Result<()> {
        let mut steps = self.capture.lock().await;
        self.stop_capture(capture).await;
        #[cfg(windows)]
        if capture == Capture::Screen {
            return self.film_screen(input).await;
        }
        while steps.try_recv().is_ok() {}
        let started = self.launch_capture(&mut steps, capture, input).await;
        if capture == Capture::Camera {
            let _ = Portable(self.calls.stop(capture_id(capture) + PARTNER)).await;
        }
        if started.is_err() {
            self.stop_capture(capture).await;
        }
        started
    }

    async fn launch_capture(
        &self,
        steps: &mut mpsc::UnboundedReceiver<CaptureStep>,
        capture: Capture,
        input: &VideoInput,
    ) -> Result<()> {
        let chat = capture_id(capture);
        let partner = chat + PARTNER;
        let video = match capture {
            Capture::Camera => captured_video(capture, input),
            Capture::Screen => {
                captured_video(capture, &VideoInput { size: PREVIEW, ..input.clone() })
            }
        };
        let preview = external_video(VideoSize { width: 0, height: 0, ..PREVIEW });
        let preview = (capture == Capture::Screen).then_some(preview);
        self.connect_inside(steps, chat, partner, video, preview).await
    }

    /// Соединяет две стороны внутри этой же программы: одна берёт `video`, другая его принимает.
    async fn connect_inside(
        &self,
        steps: &mut mpsc::UnboundedReceiver<CaptureStep>,
        chat: i64,
        partner: i64,
        video: VideoDescription,
        received: Option<VideoDescription>,
    ) -> Result<()> {
        // Ключ нужен только протоколу: наружу этот разговор не выходит и секретов в нём нет.
        for (chat, outgoing) in [(partner, false), (chat, true)] {
            Portable(self.calls.create_p2p_call(chat)).await?;
            Portable(self.calls.skip_exchange(chat, &[1; 256], outgoing)).await?;
        }
        Portable(self.calls.set_stream_sources(chat, StreamMode::Capture, &picture(video))).await?;
        if let Some(received) = received {
            let received = picture(received);
            Portable(self.calls.set_stream_sources(partner, StreamMode::Playback, &received))
                .await?;
        }
        for chat in [partner, chat] {
            let versions = [PROTOCOL.to_owned()];
            Portable(self.calls.connect_p2p(chat, &[], &versions, true, None)).await?;
        }
        let connecting = async {
            loop {
                match steps.recv().await.context("движок остановлен")? {
                    CaptureStep::Connected(who) if who == chat => return anyhow::Ok(()),
                    CaptureStep::Signal(from, data) if from == chat || from == partner => {
                        let to = if from == chat { partner } else { chat };
                        // Последние сигналы могут опоздать, и это не беда.
                        let _ = Portable(self.calls.send_signaling_data(to, &data)).await;
                    }
                    _ => {}
                }
            }
        };
        timeout(CAPTURE_START, connecting).await.context("Захват не запустился вовремя")?
    }

    /// Как в последние секунды сжимался стрим; если зрителей несколько — у кого хуже всех.
    pub fn sending(&self) -> Option<Sending> {
        let reports = REPORTS.lock();
        let fresh = reports.iter().filter(|(at, _)| at.elapsed() < REPORT_LIFE);
        // Мелкое видео — это камера.
        let stream = fresh.map(|(_, one)| one).filter(|one| one.width.max(one.height) > 640);
        let slower = |a: &&Sending, b: &&Sending| a.fps.total_cmp(&b.fps);
        if !self.presses[0].works() {
            return stream.min_by(slower).cloned();
        }
        // Общее сжатие идёт быстрее всех, а отдельно сжимают только тем, у кого узкий канал. Маленькую
        // версию узнаём по размеру: о большой она ничего не говорит.
        let mut stream: Vec<_> = stream.collect();
        let tall = stream.iter().map(|one| one.height).max()?;
        stream.retain(|one| one.height > SMALL_HEIGHT || tall <= SMALL_HEIGHT);
        stream.into_iter().max_by(slower).cloned()
    }

    /// Один кадр уходит нескольким зрителям, а считать его надо один раз.
    fn count_frame(&self, time_ms: i64) {
        let mut pace = self.pace.lock();
        let (last, times) = &mut *pace;
        if *last != time_ms {
            *last = time_ms;
            times.push_back(Instant::now());
            while times.front().is_some_and(|at| at.elapsed() > PACE) {
                times.pop_front();
            }
        }
    }

    /// Сколько кадров в секунду отдаёт экран. `None` — его снимает библиотека, с постоянной
    /// скоростью.
    pub fn screen_fps(&self) -> Option<f32> {
        let pace = self.pace.lock();
        let recent = pace.1.iter().filter(|at| at.elapsed() < PACE).count();
        SCREEN_FRAMES.then_some(recent as f32 / PACE.as_secs_f32())
    }

    /// Видеокарты компьютера. Одну и ту же Windows показывает под несколькими именами драйверов:
    /// берём то, через которое она сжимает видео.
    pub async fn video_cards() -> Result<Vec<VideoCard>> {
        let mut cards: Vec<VideoCard> = Vec::new();
        for found in NTgCalls::get_gpus().await? {
            let can = |name: &str| found.encoders.iter().any(|codec| codec == name);
            let (h265, compresses) = (can("H265"), can("H264") || can("H265"));
            let card = VideoCard { id: found.id, name: found.name, compresses, h265 };
            match cards.iter_mut().find(|known| known.name == card.name) {
                _ if found.is_software => {}
                Some(known) if known.compresses || !card.compresses => {}
                Some(known) => *known = card,
                None => cards.push(card),
            }
        }
        Ok(cards)
    }

    /// Для проверок: сколько кадров сжал процессор.
    pub fn compressed() -> u64 {
        #[cfg(target_os = "ios")]
        return 0;
        #[cfg(not(target_os = "ios"))]
        crate::encoder::COMPRESSED.load(Ordering::Relaxed)
    }

    #[cfg(windows)]
    async fn film_screen(&self, input: &VideoInput) -> Result<()> {
        let (input, frames, ended) = (input.clone(), self.events.clone(), self.events.clone());
        let start = move || {
            ScreenCapture::start(
                input,
                move |frame| frames(EngineEvent::Video(frame)),
                move || ended(EngineEvent::CaptureEnded(Capture::Screen)),
            )
        };
        *self.screen.lock().await = Some(tokio::task::spawn_blocking(start).await??);
        Ok(())
    }

    pub async fn stop_capture(&self, capture: Capture) {
        #[cfg(windows)]
        if capture == Capture::Screen {
            let screen = self.screen.lock().await.take();
            let _ = tokio::task::spawn_blocking(move || drop(screen)).await;
            return;
        }
        for chat in [capture_id(capture), capture_id(capture) + PARTNER] {
            let _ = Portable(self.calls.stop(chat)).await;
        }
    }

    /// Только экраны и окна. Камеры и звук не трогаем: их драйверы на Windows отвечают долго, а
    /// показу экрана они ни к чему.
    pub async fn screens() -> Result<Vec<VideoSource>> {
        #[cfg(windows)]
        return Ok(tokio::task::spawn_blocking(crate::windows_screen::sources).await?);
        #[cfg(target_os = "macos")]
        allow_screen()?;
        #[cfg(not(windows))]
        if under_wayland() {
            Ok(vec![portal_choice()])
        } else {
            Ok(Self::video_sources().await?.screens)
        }
    }

    /// Экраны, окна и камеры. Опрос устройств медленный, поэтому уходит из рабочих потоков.
    pub async fn video_sources() -> Result<VideoSources> {
        let listed = tokio::task::spawn_blocking(NTgCalls::get_media_devices).await?;
        let convert = |list: Vec<ntgcalls::DeviceInfo>| {
            list.into_iter().map(|d| VideoSource { id: d.metadata, name: d.name }).collect()
        };
        // Библиотека опрашивает звук, экраны и камеры разом: не ответил звуковой сервер —
        // не отдаёт ничего. Показу экрана звук не нужен, поэтому его источник знаем сами.
        let mut sources = match listed {
            Ok(devices) => VideoSources {
                screens: convert(devices.screen),
                cameras: convert(devices.camera),
                problem: None,
            },
            Err(error) => {
                tracing::warn!("список экранов и камер: {error}");
                VideoSources {
                    screens: Vec::new(),
                    cameras: Vec::new(),
                    problem: Some(format!("Система не отдала список камер: {error}")),
                }
            }
        };
        // Экраны библиотека умеет снимать только через портал Wayland.
        if under_wayland() {
            sources.screens = vec![portal_choice()];
        }
        #[cfg(windows)]
        {
            sources.screens = tokio::task::spawn_blocking(crate::windows_screen::sources).await?;
        }
        Ok(sources)
    }
}

/// В Wayland программа не видит ни экранов, ни окон: выбор показывает сама система.
///
/// Номер каждый раз новый, потому что по нему WebRTC помнит прошлый выбор: со старым номером
/// система молча показала бы то же окно, что и раньше.
fn portal_choice() -> VideoSource {
    static NEXT: AtomicU32 = AtomicU32::new(1_000_000);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    VideoSource {
        id: format!(r#"{{"id":{id},"display_id":0}}"#),
        name: "Экран или окно — система спросит, что показать".into(),
    }
}

/// Без разрешения macOS показала бы зрителям пустой рабочий стол. Спрашивает она один раз, а дальше
/// отправляет в настройки.
#[cfg(target_os = "macos")]
fn allow_screen() -> Result<()> {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
    }
    // SAFETY: обе функции без условий, звать их можно из любого потока.
    if unsafe { CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess() } {
        return Ok(());
    }
    anyhow::bail!(
        "Разрешите P2Call запись экрана: Системные настройки → Конфиденциальность и безопасность. Потом откройте P2Call заново"
    )
}

/// Тот же признак, по которому WebRTC выбирает способ захвата.
fn under_wayland() -> bool {
    let set = |name| std::env::var(name).unwrap_or_default();
    cfg!(target_os = "linux")
        && set("XDG_SESSION_TYPE").starts_with("wayland")
        && !set("WAYLAND_DISPLAY").is_empty()
}

fn rtc_server(id: u64, server: &IceServer) -> RTCServer {
    let turn = server.login.is_some();
    let (username, password) = server.login.clone().unzip();
    RTCServer {
        id,
        ipv4: server.ipv4.clone(),
        ipv6: server.ipv6.clone(),
        port: server.port,
        username,
        password,
        turn,
        stun: !turn,
        tcp: server.tcp,
        peer_tag: None,
    }
}

/// Чужое видео в исходном размере. Сжатым библиотека отдаёт его, если не назвать формат.
fn whole(packed: bool) -> VideoDescription {
    let native = external_video(VideoSize { width: 0, height: 0, fps: 60 });
    VideoDescription { format: native.format.filter(|_| !packed), ..native }
}

/// Всё, что присылает собеседник.
fn everything(packed: bool) -> MediaDescription {
    MediaDescription {
        microphone: Some(external_audio(true)),
        speaker: None,
        camera: Some(whole(packed)),
        screen: Some(whole(packed)),
    }
}

/// Кадры отдельной дорожки для экрана библиотека не показала бы, поэтому дорожка всегда одна.
fn picture(camera: VideoDescription) -> MediaDescription {
    MediaDescription { microphone: None, speaker: None, camera: Some(camera), screen: None }
}

fn external_audio(stereo: bool) -> AudioDescription {
    AudioDescription {
        media_source: MediaSource::External,
        sample_rate: SAMPLE_RATE,
        channel_count: if stereo { 2 } else { 1 },
        input: String::new(),
        keep_open: true,
        bitrate: Some(if stereo { STREAM_BITRATE } else { VOICE_BITRATE }),
        // Без явного формата библиотека считает внешний звук уже сжатым в Opus.
        format: Some(Format::Pcm),
        max_delay_ms: None,
    }
}

/// Просит для подвижной картинки больше места в канале.
///
/// До Full HD включительно библиотека оставляет предел WebRTC в 2,5 Мбит/с. Для 60 кадров в
/// секунду этого мало, а размер картинки она бережёт, поэтому выбрасывает кадры: из шестидесяти
/// доходит около двадцати. Стоит назвать размер чуть больше, и предел становится 10 Мбит/с.
/// Сколько из них занять на деле, по-прежнему решает скорость сети. Наши кадры несут свой размер
/// сами, а экрану, который снимает библиотека, лишние строки не добавят высоты: она вписывает его.
fn with_room(size: VideoSize, fitted: bool) -> VideoSize {
    let points = i64::from(size.width) * i64::from(size.height) * i64::from(size.fps);
    let lively = points > 1280 * 720 * 30;
    if lively && (!fitted || size.height == 1080) {
        VideoSize { width: 1920, height: 1088, ..size }
    } else {
        size
    }
}

/// Видео прямо с устройства.
fn captured_video(capture: Capture, input: &VideoInput) -> VideoDescription {
    let source = match capture {
        Capture::Camera => MediaSource::Device,
        Capture::Screen => MediaSource::Desktop,
    };
    let video = VideoDescription {
        media_source: source,
        input: input.device.clone(),
        format: None,
        ..external_video(input.size)
    };
    // Для проверок: кадры из файла вместо настоящего экрана.
    match input.device.strip_prefix("file:") {
        Some(file) if cfg!(debug_assertions) => VideoDescription {
            media_source: MediaSource::File,
            input: file.to_owned(),
            format: Some(Format::I420),
            ..video
        },
        _ => video,
    }
}

fn external_video(size: VideoSize) -> VideoDescription {
    VideoDescription {
        media_source: MediaSource::External,
        width: size.width,
        height: size.height,
        fps: size.fps,
        input: String::new(),
        keep_open: true,
        // Без явного формата библиотека считала бы кадры уже сжатыми.
        format: Some(Format::I420),
        decoder: None,
        encoder: None,
        hdr: None,
        adaptive_fps: Some(true),
    }
}

fn degrees(rotation: VideoRotation) -> u32 {
    match rotation {
        VideoRotation::VideoRotation0 => 0,
        VideoRotation::VideoRotation90 => 90,
        VideoRotation::VideoRotation180 => 180,
        VideoRotation::VideoRotation270 => 270,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_of_the_library_are_understood() {
        let line = "Sending H264 1920x1080 at 58.2 fps, 6.10 Mbps of 10.00 Mbps allowed, encoder ";
        let report = parse_report(&format!("{line}FFmpeg h264_nvenc")).unwrap();
        assert_eq!(report, Sending { width: 1920, height: 1080, fps: 58.2, hardware: true });
        assert!(!parse_report(&format!("{line}OpenH264")).unwrap().hardware);
        assert_eq!(
            parse_report("Receiving H264 1920x1080 at 58.2 fps, 6.10 Mbps, decoder X"),
            None
        );
        assert_eq!(parse_report("Sending"), None);
    }

    #[test]
    fn only_lively_video_asks_for_more_room() {
        let size = |width, height, fps| VideoSize { width, height, fps };
        assert_eq!(with_room(size(640, 360, 30), false), size(640, 360, 30));
        assert_eq!(with_room(size(1280, 720, 30), false), size(1280, 720, 30));
        assert_eq!(with_room(size(1280, 720, 60), false), size(1920, 1088, 60));
        assert_eq!(with_room(size(1280, 720, 60), true), size(1280, 720, 60));
        assert_eq!(with_room(size(1920, 1080, 60), true), size(1920, 1088, 60));
    }
}
