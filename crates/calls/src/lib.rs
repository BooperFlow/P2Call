//! Прямые соединения между устройствами: звук и видео идут от человека к человеку, без сервера.
//!
//! На компьютере NTgCalls (обёртка над libwebrtc) подключается напрямую, на Android — через его
//! Java-слой: C-интерфейс из мобильной сборки не экспортируется. Наружу обе дороги одинаковы.

#[cfg(not(target_os = "android"))]
#[path = "desktop.rs"]
mod backend;
#[cfg(target_os = "android")]
#[path = "android.rs"]
mod backend;
/// На телефонах сжимает сама система.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod encoder;
#[cfg(target_os = "ios")]
mod ios;
#[cfg(not(target_os = "android"))]
mod shrink;
#[cfg(windows)]
mod windows_screen;

pub use backend::CallEngine;
#[cfg(target_os = "android")]
pub use backend::platform;
#[cfg(target_os = "ios")]
pub mod platform {
    pub use crate::ios::request_permission;
}

/// Обработчик событий; вызывается из потоков WebRTC и не должен надолго блокироваться.
pub type EventHandler = Box<dyn Fn(EngineEvent) + Send + Sync>;

/// Куда ещё отдавать готовые кадры стрима, кроме прямых соединений.
pub type Outlet = dyn Fn(VideoPacket) + Send + Sync;

/// Одно прямое соединение. Номера выбирает приложение; ноль не используется.
pub type LinkId = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    Connected,
    Failed,
    Closed,
}

#[derive(Debug)]
pub enum EngineEvent {
    Connection {
        link: LinkId,
        state: ConnectionState,
    },
    /// Данные, которые надо передать другой стороне; уже зашифрованы ключом разговора.
    Signal {
        link: LinkId,
        data: Vec<u8>,
    },
    /// Звук собеседников: 10 мс стерео 48 кГц.
    Audio(Vec<(LinkId, Vec<i16>)>),
    Video(VideoFrame),
    /// Сжатый кадр чужого стрима: приходит вместо [`Self::Video`], если соединение открыли с `packed`.
    Packet(VideoPacket),
    /// Собеседник включил или выключил микрофон.
    RemoteMuted {
        link: LinkId,
        muted: bool,
    },
    /// Собеседник начал или перестал передавать видео.
    RemoteVideo {
        link: LinkId,
        active: bool,
    },
    /// Общее сжатие больше не работает: зрителям снова нужны свои дорожки.
    SharingFailed(LinkId),
    /// Захват прервался сам: закрыли окно, отменили выбор экрана, выдернули камеру.
    CaptureEnded(Capture),
    /// Нажали кнопку в уведомлении о разговоре (Android).
    Control(CallControl),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallControl {
    ToggleMute,
    Leave,
}

/// Что снимает это устройство.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Capture {
    Camera,
    Screen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameSource {
    Remote(LinkId),
    Own(Capture),
}

/// Кадр I420 без выравнивания строк.
#[derive(Debug, Clone)]
pub struct VideoFrame {
    pub source: FrameSource,
    pub width: u32,
    pub height: u32,
    /// Градусы по часовой стрелке.
    pub rotation: u32,
    pub data: Vec<u8>,
}

/// Кадр в том виде, в каком он пришёл из сети.
#[derive(Debug, Clone)]
pub struct VideoPacket {
    pub link: LinkId,
    pub width: u32,
    pub height: u32,
    /// Раскрывается сам, без предыдущих.
    pub key: bool,
    /// Когда кадр сняли, в миллисекундах; важна только разница между кадрами.
    pub time: i64,
    /// H.264, и поворачивать картинку не надо: только такое умеет показать страница.
    pub plain: bool,
    /// Когда показать; пусто — сразу. Время есть только у стримов через медиасервер.
    pub due: Option<std::time::Instant>,
    pub data: Vec<u8>,
}

/// Что передаётся по соединению. Видео в одном соединении бывает одно, поэтому стрим идёт
/// отдельным, и смотреть его можно независимо от разговора.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tracks {
    /// Голос — моно; звук стрима — стерео и чище.
    pub stereo: bool,
    pub video: Option<Video>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Video {
    /// Кадры присылаем мы сами через [`CallEngine::send_video`].
    Frames(VideoSize),
    /// Экран снимает само соединение: так кадры не копируются через приложение.
    /// Только там, где [`SCREEN_FRAMES`] — `false`.
    Screen(VideoInput),
    /// То, что уже сжали для всех, см. [`CallEngine::share`].
    Shared,
}

/// Соединение, которое сжимает стрим сразу для всех зрителей. Кадры и дорожки ему дают так же,
/// как обычному.
pub const SHARED: LinkId = u32::MAX;
/// Второе такое же, поменьше: для зрителей медиасервера, которым мал канал.
pub const SMALL: LinkId = u32::MAX - 1;
/// Высота картинки у [`SMALL`].
pub const SMALL_HEIGHT: u32 = 480;
/// Умеет ли устройство сжимать стрим один раз на всех. На телефоне зрителей мало, и там каждому
/// сжимают отдельно.
pub const SHARES: bool = cfg!(not(target_os = "android"));

/// Приходят ли кадры своего экрана событиями. На Android и Windows экран снимаем мы, и
/// приходят; в Linux их отдаёт сразу в соединение библиотека.
pub const SCREEN_FRAMES: bool = cfg!(any(target_os = "android", windows));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoSize {
    pub width: i16,
    pub height: i16,
    pub fps: u8,
}

impl VideoSize {
    /// Размер для [`SMALL`]. `None` — стрим и сам не больше.
    pub fn small(self) -> Option<Self> {
        let small = Self { width: 848, height: SMALL_HEIGHT as i16, fps: self.fps.min(30) };
        (self.height > small.height).then_some(small)
    }
}

/// Выбор кодировщика: сжимать процессором.
pub const PROCESSOR: &str = "software";

/// Как идёт отправка видео по словам того, кто его сжимает.
#[derive(Debug, Clone, PartialEq)]
pub struct Sending {
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    /// Сжимает видеокарта, а не процессор.
    pub hardware: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VideoInput {
    /// Идентификатор из [`CallEngine::video_sources`].
    pub device: String,
    pub size: VideoSize,
}

/// STUN- или TURN-сервер, через который стороны узнают свои внешние адреса.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IceServer {
    pub ipv4: String,
    pub ipv6: String,
    pub port: u16,
    /// Логин и пароль есть только у TURN.
    pub login: Option<(String, String)>,
    pub tcp: bool,
}

/// Какими дорогами движку можно искать собеседника.
#[derive(Debug, Clone, Copy)]
pub struct Paths<'a> {
    pub servers: &'a [IceServer],
    /// Можно ли напрямую, а не только через посредников из списка.
    pub direct: bool,
}

impl Default for Paths<'_> {
    fn default() -> Self {
        Self { servers: &[], direct: true }
    }
}

#[cfg(not(target_os = "android"))]
pub(crate) const SAMPLE_RATE: u32 = 48_000;
pub(crate) const VOICE_BITRATE: u32 = 64_000;
pub(crate) const STREAM_BITRATE: u32 = 128_000;
/// Протокол обмена адресами, который понимают обе стороны.
pub(crate) const PROTOCOL: &str = "13.0.0";

pub(crate) fn pcm_to_bytes(samples: &[i16]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_le_bytes()).collect()
}

pub(crate) fn bytes_to_pcm(bytes: &[u8]) -> Vec<i16> {
    bytes.as_chunks().0.iter().map(|b| i16::from_le_bytes(*b)).collect()
}
