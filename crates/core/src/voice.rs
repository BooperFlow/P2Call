//! Разговоры: личные звонки, голосовые каналы и стримы.
//!
//! Каждый с каждым соединён напрямую. Голос с камерой и стрим идут отдельными соединениями:
//! так стрим получают только те, кто его смотрит. Всем управляет одна задача, поэтому события
//! сервера, движка и человека не перемешиваются.

mod format;
mod gear;
mod hosting;
mod room;
mod share;
mod small;
mod view;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, SocketAddr, SocketAddrV4};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures_util::future::join_all;
use p2c_audio::{AudioCallbacks, AudioEngine};
use p2c_calls::{
    CallControl, CallEngine, Capture, EngineEvent, FrameSource, IceServer, LinkId, SCREEN_FRAMES,
    VideoFrame, VideoInput, VideoSize,
};
use p2c_cast::{Host, HostEvent};
use p2c_crypto::{Offer, PublicKey, Received};
use p2c_shared::{AudioSettings, MicLevel, StreamQuality, VideoCard, VideoSource, VideoSources};
use parking_lot::{Mutex, RwLock};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::{OnceCell, mpsc, oneshot, watch};
use tokio::time::Instant;

use crate::core::{Core, Online};
use crate::model::*;
use crate::packets::{self, PacketHub};
use crate::post::flush;
use crate::video::VideoHub;

/// Камера в разговоре: каждому собеседнику она уходит отдельно, поэтому без излишеств.
const CAMERA: VideoSize = VideoSize { width: 640, height: 360, fps: 30 };
/// Серверы, через которые устройство узнаёт свой внешний адрес, если владелец не задал свои.
const STUN: [&str; 2] = ["stun.l.google.com:19302", "stun.cloudflare.com:3478"];
/// Больше стримить с одного компьютера тяжело: каждому зрителю видео уходит отдельно.
const MAX_VIEWERS: usize = 10;

pub struct Voice {
    core: Weak<Core>,
    calls: OnceLock<Arc<CallEngine>>,
    pub audio: AudioEngine,
    pub video: VideoHub,
    packets: PacketHub,
    /// Умеет ли страница распаковывать стримы сама.
    light: Mutex<Light>,
    orders: mpsc::UnboundedSender<Order>,
    inbox: Mutex<Option<Inbox>>,
    /// Последнее, что известно о разговоре: для интерфейса.
    shown: Mutex<Shown>,
    targets: RwLock<Targets>,
    /// Раздача своего стрима: ей нужен его звук.
    hosts: Mutex<Vec<(LinkId, Arc<Host>)>>,
    level: Mutex<MicLevel>,
    /// Общедоступные STUN-серверы: для баз, владелец которых не задал своих.
    servers: RwLock<Vec<IceServer>>,
}

/// Что страница рассказала о своём плеере.
#[derive(Debug, Clone, Copy, Default)]
struct Light {
    on: bool,
    /// На сколько миллисекунд плеер отстаёт от звука.
    delay: u32,
    /// Раскрывает ли видеокарта H265.
    h265: bool,
    /// Пришло видео, которое ему не показать: до конца работы раскрываем сами.
    unfit: bool,
}

struct Inbox {
    orders: mpsc::UnboundedReceiver<Order>,
    sound: mpsc::Receiver<(Track, Vec<i16>)>,
}

#[derive(Default)]
struct Shown {
    call: Option<CallView>,
    incoming: Option<Caller>,
    /// База, сервер и канал.
    place: Option<(String, String, String)>,
    live: bool,
    elsewhere: Option<Elsewhere>,
}

/// Куда сейчас уходит своё и чьё приходит.
#[derive(Default)]
struct Targets {
    voice: Vec<LinkId>,
    stream: Vec<LinkId>,
    /// Куда идут кадры экрана: зрителям или на общее сжатие.
    screen: Vec<LinkId>,
    /// Соединения, где слышен голос человека.
    speakers: HashMap<LinkId, String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Track {
    Voice,
    System,
}

/// Что показать на стриме. Можно и одну картинку, и один звук.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct StreamRequest {
    /// Экран или окно; пусто — стрим без картинки.
    pub device: Option<String>,
    pub quality: StreamQuality,
    /// Чей звук отдавать: всего компьютера или одной программы.
    pub sound: Option<String>,
}

type Done = oneshot::Sender<Result<()>>;

enum Order {
    Call {
        online: Arc<Online>,
        user: String,
    },
    Accept,
    Decline,
    Join {
        online: Arc<Online>,
        server: String,
        channel: String,
    },
    /// Продолжить здесь разговор, который идёт на другом своём устройстве.
    Resume(Arc<Online>),
    /// Спросить свои устройства, нет ли там разговора.
    LookElsewhere(Arc<Online>),
    Leave,
    Mute(bool),
    Deafen(bool),
    Camera(Option<String>),
    Stream(Option<StreamRequest>),
    Watch {
        device: String,
        on: bool,
    },
    /// Человек ответил на просьбу системы: захват начался или нет.
    /// Захват запустился или нет; число — которая это была попытка.
    Captured(Capture, u64, Result<()>),
    /// Наша видеокарта сжимает и в H265.
    CardKnowsH265,
    /// Страница больше не показывает H265.
    NoH265,
    /// То же про общее сжатие стрима.
    Shared(u64, Result<()>),
    /// То же про раздачу через медиасервер.
    Hosted(u64, Result<Host>),
    /// И то и другое — про маленькую версию.
    SharedSmall(u64, Result<()>),
    HostedSmall(u64, Result<Host>),
    HostTrouble(u64, HostEvent),
    /// Стрим через медиасервер до нас не доходит, и почему.
    Unseated(LinkId, &'static str),
    /// Наш адрес: сервер стримера за роутером и должен написать нам первым.
    Reach(LinkId, SocketAddrV4),
    Signal {
        online: Arc<Online>,
        user: String,
        device: String,
        key: PublicKey,
        body: Value,
    },
    Engine(EngineEvent),
    /// Кто-то вошёл, вышел или исчез с сервера.
    Places,
    /// Наш адрес, возможно, сменился.
    Moved,
    Volumes,
    Tick,
    /// Странице не хватает кадров этого стрима: нужен полный.
    Renew(LinkId),
    /// Компьютер не успел показать кадр этого стрима на столько.
    Slow(LinkId, Duration),
    /// Сменили, чем сжимать видео.
    Encoder,
    /// Из этой базы вышли: всё, что с ней связано, окончено.
    Reset(Arc<Online>),
    /// Просьба человека, который ждёт результата.
    Asked(Box<Order>, Done),
}

impl Voice {
    pub fn new(core: Weak<Core>) -> Arc<Self> {
        let (orders, inbox) = mpsc::unbounded_channel();
        let (to_send, sound) = mpsc::channel(64);
        Arc::new_cyclic(|weak: &Weak<Self>| {
            let microphone = to_send.clone();
            let (level, notices, devices) = (weak.clone(), core.clone(), core.clone());
            let audio = AudioEngine::new(
                &AudioSettings::default(),
                AudioCallbacks {
                    voice: Box::new(move |samples| {
                        let _ = microphone.try_send((Track::Voice, samples.to_vec()));
                    }),
                    system: Box::new(move |samples| {
                        let _ = to_send.try_send((Track::System, samples.to_vec()));
                    }),
                    level: Box::new(move |now| {
                        if let Some(voice) = level.upgrade() {
                            *voice.level.lock() = now;
                        }
                    }),
                    devices_changed: Box::new(move || {
                        if let Some(core) = devices.upgrade() {
                            core.emit(Event::DevicesChanged);
                        }
                    }),
                    error: Box::new(move |text| {
                        if let Some(core) = notices.upgrade() {
                            core.notice(true, text);
                        }
                    }),
                },
            );
            Self {
                core,
                calls: OnceLock::new(),
                audio,
                video: VideoHub::default(),
                packets: PacketHub::default(),
                light: Mutex::default(),
                orders,
                inbox: Mutex::new(Some(Inbox { orders: inbox, sound })),
                shown: Mutex::default(),
                targets: RwLock::default(),
                hosts: Mutex::default(),
                level: Mutex::default(),
                servers: RwLock::default(),
            }
        })
    }

    /// Поднимает движок соединений и задачи, которые им управляют.
    pub fn start(self: &Arc<Self>) -> Result<()> {
        let inbox = self.inbox.lock().take().context("голосовой контроллер уже запущен")?;
        let (camera, camera_frames) = watch::channel(None);
        let (screen, screen_frames) = watch::channel(None);
        let voice = Arc::downgrade(self);
        let calls = CallEngine::new(Box::new(move |event| {
            let Some(voice) = voice.upgrade() else { return };
            match event {
                // Звук и видео идут напрямую: очередь добавила бы задержку.
                EngineEvent::Audio(frames) => {
                    let mut mixer = voice.audio.mixer();
                    frames.iter().for_each(|(link, samples)| mixer.push(*link, samples));
                }
                EngineEvent::Video(frame) => {
                    let frame = Arc::new(frame);
                    match frame.source {
                        FrameSource::Own(Capture::Camera) => {
                            camera.send_replace(Some(frame.clone()));
                        }
                        // В Linux это лишь уменьшенный предпросмотр: экран каждому зрителю
                        // библиотека снимает сама.
                        FrameSource::Own(Capture::Screen) if SCREEN_FRAMES => {
                            screen.send_replace(Some(frame.clone()));
                        }
                        _ => {}
                    }
                    voice.video.store(frame);
                }
                EngineEvent::Packet(packet) if packet.plain => voice.packets.store(packet),
                EngineEvent::Packet(_) => voice.light.lock().unfit = true,
                other => drop(voice.orders.send(Order::Engine(other))),
            }
        }))?;
        let calls = Arc::new(calls);
        self.calls.set(calls.clone()).ok().context("движок уже создан")?;

        tokio::spawn(send_sound(Arc::downgrade(self), calls.clone(), inbox.sound));
        tokio::spawn(send_frames(
            Arc::downgrade(self),
            calls.clone(),
            camera_frames,
            Capture::Camera,
        ));
        tokio::spawn(send_frames(
            Arc::downgrade(self),
            calls.clone(),
            screen_frames,
            Capture::Screen,
        ));
        tokio::spawn(room::run(Arc::downgrade(self), calls, inbox.orders));
        tokio::spawn(view::watch_levels(Arc::downgrade(self)));

        let (orders, alive) = (self.orders.clone(), Arc::downgrade(self));
        tokio::spawn(async move {
            while alive.strong_count() > 0 {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let _ = orders.send(Order::Tick);
            }
        });
        let voice = Arc::downgrade(self);
        tokio::spawn(async move {
            // Приложение могло запуститься раньше, чем появилась сеть.
            let mut pause = 5;
            while voice.strong_count() > 0 {
                let servers = resolve(STUN.iter().map(|host| (*host).to_owned()).collect()).await;
                if !servers.is_empty() {
                    if let Some(voice) = voice.upgrade() {
                        *voice.servers.write() = servers;
                    }
                    return;
                }
                tokio::time::sleep(Duration::from_secs(pause)).await;
                pause = (pause * 2).min(60);
            }
        });
        Ok(())
    }

    /// То же, пока ни в одну базу не вошли.
    pub(crate) fn mirrors(&self) -> Vec<SocketAddr> {
        let known = self.servers.read();
        let ips = known.iter().filter(|server| server.login.is_none());
        let ips = ips.flat_map(|one| [(&one.ipv4, one.port), (&one.ipv6, one.port)]);
        ips.filter_map(|(ip, port)| Some(SocketAddr::new(ip.parse().ok()?, port))).collect()
    }

    /// Серверы, которые подскажут наш внешний адрес.
    pub(crate) fn stun(&self, online: &Online) -> Vec<SocketAddr> {
        let own = online.ice.read();
        let general = self.servers.read();
        // У TURN свой пропуск, и без него он не ответит.
        let open = |list: &[IceServer]| -> Vec<SocketAddr> {
            let list = list.iter().filter(|server| server.login.is_none());
            let ips = list.flat_map(|s| [(&s.ipv4, s.port), (&s.ipv6, s.port)]);
            ips.filter_map(|(ip, port)| Some(SocketAddr::new(ip.parse().ok()?, port))).collect()
        };
        Some(open(&own)).filter(|found| !found.is_empty()).unwrap_or_else(|| open(&general))
    }

    fn calls(&self) -> Result<&Arc<CallEngine>> {
        self.calls.get().context("Звонки ещё не готовы")
    }

    fn tell(&self, order: Order) {
        let _ = self.orders.send(order);
    }

    async fn ask(&self, order: Order) -> Result<()> {
        let (done, wait) = oneshot::channel();
        self.tell(Order::Asked(Box::new(order), done));
        wait.await.context("приложение закрывается")?
    }

    // ---------------------------------------------------------------- просьбы человека

    fn online(&self, base: &str) -> Result<Arc<Online>> {
        self.core.upgrade().context("приложение закрывается")?.online(base)
    }

    pub async fn call(&self, base: &str, user: &str) -> Result<()> {
        request_permission("microphone", "Без доступа к микрофону не позвонить").await?;
        // Свежие ключи: у собеседника могло появиться новое устройство.
        let core = self.core.upgrade().context("приложение закрывается")?;
        let online = core.online(base)?;
        core.learn(&online, &[user.to_owned()], true).await?;
        self.ask(Order::Call { online, user: user.to_owned() }).await
    }

    pub async fn accept(&self) -> Result<()> {
        request_permission("microphone", "Без доступа к микрофону не ответить").await?;
        self.ask(Order::Accept).await
    }

    pub async fn decline(&self) -> Result<()> {
        self.ask(Order::Decline).await
    }

    pub async fn join(&self, base: &str, server: &str, channel: &str) -> Result<()> {
        request_permission("microphone", "Без доступа к микрофону в канал не войти").await?;
        let (server, channel) = (server.to_owned(), channel.to_owned());
        self.ask(Order::Join { online: self.online(base)?, server, channel }).await
    }

    /// Переносит сюда разговор с другого своего устройства.
    pub async fn resume(&self, base: &str) -> Result<()> {
        request_permission("microphone", "Без доступа к микрофону не поговорить").await?;
        self.ask(Order::Resume(self.online(base)?)).await
    }

    pub async fn hang_up(&self) {
        let _ = self.ask(Order::Leave).await;
        // Собеседники должны услышать прощание, даже если приложение сейчас закроется.
        if let Some(core) = self.core.upgrade() {
            join_all(core.everywhere().iter().map(flush)).await;
        }
    }

    /// Заканчивает разговор, только если он идёт в этой базе.
    pub(crate) async fn quit(&self, online: &Arc<Online>) {
        let _ = self.ask(Order::Reset(online.clone())).await;
        flush(online).await;
    }

    pub async fn mute(&self, muted: bool) -> Result<()> {
        self.ask(Order::Mute(muted)).await
    }

    pub async fn deafen(&self, deafened: bool) -> Result<()> {
        self.ask(Order::Deafen(deafened)).await
    }

    /// Отправляет звук этого разговора в другое устройство.
    pub fn route(&self, output: String) {
        self.audio.set_route(output);
    }

    pub async fn camera(&self, device: Option<String>) -> Result<()> {
        if device.is_some() {
            request_permission("camera", "Нет доступа к камере").await?;
        }
        self.ask(Order::Camera(device)).await
    }

    pub async fn stream(&self, request: Option<StreamRequest>) -> Result<()> {
        if request.is_some() {
            request_permission("screen", "Без разрешения стрим не начать").await?;
        }
        self.ask(Order::Stream(request)).await
    }

    pub async fn watch(&self, device: &str, on: bool) -> Result<()> {
        self.ask(Order::Watch { device: device.to_owned(), on }).await
    }

    pub async fn video_sources(&self) -> Result<VideoSources> {
        self.calls()?;
        CallEngine::video_sources().await
    }

    pub async fn screens(&self) -> Result<Vec<VideoSource>> {
        self.calls()?;
        CallEngine::screens().await
    }

    /// Видеокарты опрашиваются долго и на ходу не меняются, поэтому спрашиваем один раз.
    pub async fn video_cards(&self) -> Result<Vec<VideoCard>> {
        static CARDS: OnceCell<Vec<VideoCard>> = OnceCell::const_new();
        self.calls()?;
        CARDS.get_or_try_init(CallEngine::video_cards).await.cloned()
    }

    /// Кадр для интерфейса: `camera` и `screen` — свои, `v<номер>` — чужой.
    /// Если зритель уже всё видел, ждёт недолго: иначе страница спрашивала бы впустую
    /// и опаздывала к каждому кадру.
    pub async fn frame(&self, key: &str, viewer: &str, max_width: u32) -> Vec<u8> {
        let source = match key {
            "camera" => FrameSource::Own(Capture::Camera),
            "screen" => FrameSource::Own(Capture::Screen),
            _ => match key.strip_prefix('v').and_then(|link| link.parse().ok()) {
                Some(link) => FrameSource::Remote(link),
                None => return Vec::new(),
            },
        };
        self.video.wait(source, viewer, max_width).await
    }

    /// Сжатые кадры стрима `p<номер>`, которых у страницы ещё не было.
    pub async fn packets(&self, key: &str, viewer: &str) -> Vec<u8> {
        let Some(link) = key.strip_prefix('p').and_then(|link| link.parse().ok()) else {
            return Vec::new();
        };
        let packed = self.packets.wait(link, viewer).await;
        if packed.is_none() {
            let _ = self.orders.send(Order::Renew(link));
        }
        packets::reply(packed)
    }

    /// Странице не хватило скорости: кадр стрима `p<номер>` опоздал на `late` миллисекунд.
    pub fn slow(&self, key: &str, late: u32) {
        if let Some(link) = key.strip_prefix('p').and_then(|link| link.parse().ok()) {
            self.tell(Order::Slow(link, Duration::from_millis(late.into())));
        }
    }

    /// Для проверок: будто стрим `p<номер>` не помещается в канал.
    #[cfg(debug_assertions)]
    pub fn pretend_narrow(&self, key: &str) {
        let link = key.strip_prefix('p').and_then(|link| link.parse().ok());
        self.tell(Order::Unseated(link.unwrap(), p2c_cast::NARROW));
    }

    /// Страница сообщает, умеет ли она распаковывать стримы и на сколько при этом отстаёт.
    pub fn light(&self, on: bool, delay: u32, h265: bool) {
        let mut light = self.light.lock();
        let lost = light.h265 && !h265 && on;
        (light.on, light.delay, light.h265) = (on, delay, h265);
        drop(light);
        if lost {
            self.tell(Order::NoH265);
        }
    }

    fn shows_h265(&self) -> bool {
        self.wants_packed().is_some() && self.light.lock().h265
    }

    /// Просить ли стримы сжатыми, и если да, на сколько придержать их звук.
    fn wants_packed(&self) -> Option<u32> {
        let Light { on, delay, unfit, .. } = *self.light.lock();
        let allowed = self.core.upgrade().is_some_and(|core| core.settings().light_streams);
        (on && !unfit && allowed).then_some(delay)
    }

    // ---------------------------------------------------------------- новости от приложения

    pub(crate) fn signal(
        &self,
        online: Arc<Online>,
        user: String,
        device: String,
        key: PublicKey,
        body: Value,
    ) {
        self.tell(Order::Signal { online, user, device, key, body });
    }

    pub(crate) fn places_changed(&self) {
        self.tell(Order::Places);
    }

    pub(crate) fn address_changed(&self) {
        self.tell(Order::Moved);
    }

    pub(crate) fn look_elsewhere(&self, online: Arc<Online>) {
        self.tell(Order::LookElsewhere(online));
    }

    pub(crate) fn settings_changed(&self) {
        self.tell(Order::Volumes);
        self.tell(Order::Encoder);
    }

    pub(crate) fn volumes_changed(&self) {
        self.tell(Order::Volumes);
    }

    /// Вышли из аккаунта: разговор окончен.
    pub(crate) fn reset(&self, online: Arc<Online>) {
        self.tell(Order::Reset(online));
    }

    pub(crate) fn view(&self) -> (Option<CallView>, Option<Caller>, Option<Elsewhere>) {
        let shown = self.shown.lock();
        (shown.call.clone(), shown.incoming.clone(), shown.elsewhere.clone())
    }

    /// Что сообщить о себе на этом сервере.
    pub(crate) fn whereabouts(&self, base: &str, server: &str) -> Whereabouts {
        let shown = self.shown.lock();
        match &shown.place {
            Some((home, known, channel)) if home == base && known == server => {
                Whereabouts { channel: Some(channel.clone()), live: shown.live }
            }
            _ => Whereabouts::default(),
        }
    }
}

/// Свои STUN- и TURN-серверы владельца базы. Пропуск к ним годится только для её разговоров.
pub(crate) fn set_servers(core: &Arc<Core>, online: &Arc<Online>, list: Vec<Value>) {
    let (core, online) = (Arc::downgrade(core), Arc::downgrade(online));
    tokio::spawn(async move {
        let mut servers = Vec::new();
        for entry in list {
            let text = |name: &str| entry[name].as_str().map(str::to_owned);
            let Some(host) = text("host") else { continue };
            let login = text("username").zip(text("password"));
            let tcp = entry["tcp"].as_bool().unwrap_or(false);
            let found = resolve(vec![host]).await.into_iter();
            servers.extend(found.map(|server| IceServer { login: login.clone(), tcp, ..server }));
        }
        let (Some(core), Some(online)) = (core.upgrade(), online.upgrade()) else { return };
        if !servers.is_empty() {
            *online.ice.write() = servers;
        }
        if !online.ice_known.swap(true, Ordering::Relaxed) {
            // С медиасервером помощников можно искать и не спрашивая.
            online.relays.notify_one();
            online.roads.notify_one();
            core.touch();
        }
    });
}

/// Библиотеке нужны адреса, а не имена.
async fn resolve(hosts: Vec<String>) -> Vec<IceServer> {
    let find = hosts.into_iter().map(|host| async move {
        let found = tokio::time::timeout(Duration::from_secs(10), tokio::net::lookup_host(&host));
        let found: Vec<_> = match found.await {
            Ok(Ok(found)) => found.collect(),
            _ => {
                tracing::info!("STUN-сервер не найден");
                return None;
            }
        };
        let address = |v4: bool| {
            let mut fitting =
                found.iter().map(|address| address.ip()).filter(|ip| ip.is_ipv4() == v4);
            fitting.next().map(|ip: IpAddr| ip.to_string()).unwrap_or_default()
        };
        Some(IceServer {
            ipv4: address(true),
            ipv6: address(false),
            port: found.first()?.port(),
            login: None,
            tcp: false,
        })
    });
    join_all(find).await.into_iter().flatten().collect()
}

/// Кадры звука идут строго по порядку, поэтому отправляет их одна задача.
async fn send_sound(
    voice: Weak<Voice>,
    calls: Arc<CallEngine>,
    mut sound: mpsc::Receiver<(Track, Vec<i16>)>,
) {
    while let Some((track, samples)) = sound.recv().await {
        let Some(voice) = voice.upgrade() else { return };
        if track == Track::System {
            voice.hosts.lock().iter().for_each(|(_, host)| host.sound(&samples));
        }
        let links = {
            let targets = voice.targets.read();
            if track == Track::Voice { targets.voice.clone() } else { targets.stream.clone() }
        };
        drop(voice);
        // Соединение могло закрыться прямо сейчас — его кадр просто теряется.
        join_all(links.iter().map(|link| calls.send_audio(*link, &samples))).await;
    }
}

/// Раздаёт свои кадры всем, кому они нужны. Не успевает — пропускает, а не копит.
async fn send_frames(
    voice: Weak<Voice>,
    calls: Arc<CallEngine>,
    mut frames: watch::Receiver<Option<Arc<VideoFrame>>>,
    capture: Capture,
) {
    let start = Instant::now();
    while frames.changed().await.is_ok() {
        let Some(frame) = frames.borrow_and_update().clone() else { continue };
        let Some(voice) = voice.upgrade() else { return };
        let links = {
            let targets = voice.targets.read();
            if capture == Capture::Camera { targets.voice.clone() } else { targets.screen.clone() }
        };
        drop(voice);
        let time = start.elapsed().as_millis() as i64;
        join_all(links.iter().map(|link| calls.send_video(*link, &frame, time))).await;
    }
}

pub(crate) async fn request_permission(_kind: &'static str, _refusal: &str) -> Result<()> {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    if !p2c_calls::platform::request_permission(_kind).await? {
        bail!("{_refusal}");
    }
    Ok(())
}
