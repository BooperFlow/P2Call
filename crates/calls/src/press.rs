//! Одно сжатие на всех зрителей, как у больших сервисов стримов.
//!
//! У каждого зрителя своё соединение, и библиотека сжимала бы видео для каждого заново. Поэтому
//! стрим сжимается один раз, в соединении внутри программы, а зрителям уходят готовые кадры.
//! Экран при этом тоже снимается один раз.
//!
//! Чей канал уже, чем нужно стриму, тому библиотека сама пережимает картинку, пока канал не
//! расширится. Так же она выручает того, кто потерял кадр: до ближайшего полного. Полные кадры мы
//! просим раз в [`REGULAR`] и сразу, как они кому-то понадобились, но не чаще [`RARELY`]: иначе один
//! зритель с плохой связью испортил бы картинку всем.

use std::collections::HashMap;
use std::sync::Weak;
use std::sync::atomic::AtomicBool;

use ntgcalls::Frame;
use tokio::task::JoinHandle;
use tokio::time::{MissedTickBehavior, interval};

use super::*;

pub(super) const TRAY_OFFSET: i64 = 5;
const TRAY: i64 = CAPTURE + TRAY_OFFSET;
const REGULAR: Duration = Duration::from_secs(8);
const RARELY: Duration = Duration::from_secs(2);
const GATHERING: Duration = Duration::from_millis(150);
/// Столько кадров может ждать отправки; дальше начинаем с полного.
const WAITING: usize = 120;

/// Кому-то нужен полный кадр. Библиотека говорит об этом только в записях, без номера соединения,
/// но сжатие в программе и так одно.
static WANTED: AtomicBool = AtomicBool::new(false);

pub(super) fn hear(words: &str) {
    if words.starts_with("Encoding the video until") || words.starts_with("Bandwidth recovered") {
        WANTED.store(true, Ordering::Relaxed);
    }
}

#[derive(Default, Clone)]
pub(super) struct Press(Arc<parking_lot::Mutex<State>>);

#[derive(Default)]
struct State {
    /// Зрители и то, начали ли они уже с полного кадра.
    viewers: HashMap<LinkId, bool>,
    out: Option<mpsc::Sender<Frame>>,
    renewal: Option<JoinHandle<()>>,
    /// Кадр потерялся до отправки: дальше только с полного.
    torn: bool,
    /// Куда ещё отдавать готовые кадры, кроме зрителей с прямым соединением.
    outlet: Option<Arc<Outlet>>,
    /// Канал узок: сжимаем сильнее.
    lean: bool,
}

impl Press {
    /// Кадры приходят из потока библиотеки, и держать его нельзя.
    pub(super) fn collect(&self, frames: Vec<Frame>) {
        let mut state = self.0.lock();
        let Some(out) = state.out.clone() else { return };
        for frame in frames {
            if frame.frame_data.codec != Codec::H264 || state.torn && !frame.frame_data.keyframe {
                continue;
            }
            state.torn = out.try_send(frame).is_err();
            if state.torn {
                WANTED.store(true, Ordering::Relaxed);
            }
        }
    }

    pub(super) fn join(&self, link: LinkId) {
        if link != SHARED && self.0.lock().viewers.insert(link, false).is_none() {
            WANTED.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn leave(&self, link: LinkId) {
        self.0.lock().viewers.remove(&link);
    }

    pub(super) fn is_lean(&self) -> bool {
        self.0.lock().lean
    }

    pub(super) fn fail(&self) {
        self.0.lock().out = None;
    }

    pub(super) fn works(&self) -> bool {
        self.0.lock().out.is_some()
    }

    /// Кому уходит этот кадр.
    fn receivers(&self, key: bool) -> Vec<LinkId> {
        let mut state = self.0.lock();
        let ready = state.viewers.iter_mut().filter_map(|(link, started)| {
            *started |= key;
            started.then_some(*link)
        });
        ready.collect()
    }
}

/// Дорожка с готовыми кадрами. Размер и предел скорости у неё такие же, как у сжатия, а частоту не
/// называем: с ней библиотека сочла бы часть кадров лишними и стала сжимать всё заново.
pub(super) fn shared_video() -> VideoDescription {
    let size = VideoSize { width: 1920, height: 1088, fps: 0 };
    VideoDescription { format: None, ..external_video(size) }
}

impl CallEngine {
    /// Начинает сжимать `video` один раз на всех. После этого зрителям дают [`Video::Shared`].
    pub async fn share(self: &Arc<Self>, video: Video) -> Result<()> {
        let mut steps = self.capture.lock().await;
        self.close_press().await;
        while steps.try_recv().is_ok() {}
        let (out, packets) = mpsc::channel(WAITING);
        {
            let mut state = self.press.0.lock();
            state.out = Some(out);
            state.torn = true;
        }
        let video = self.describe_video(&video, self.press.is_lean());
        let started =
            self.connect_inside(&mut steps, SHARED.into(), TRAY, video, Some(whole(true))).await;
        if started.is_err() {
            self.close_press().await;
            return started;
        }
        tokio::spawn(hand_out(Arc::downgrade(self), self.press.clone(), packets));
        let renewal = tokio::spawn(renew(Arc::downgrade(self)));
        self.press.0.lock().renewal = Some(renewal);
        Ok(())
    }

    /// Отдаёт готовые кадры общего сжатия ещё и сюда. Звать `outlet` будут по порядку, и держать его
    /// нельзя.
    pub fn set_outlet(&self, outlet: Option<Box<Outlet>>) {
        let mut state = self.press.0.lock();
        (state.outlet, state.lean) = (outlet.map(Arc::from), false);
    }

    /// Сжимать ли сильнее обычного. Действует с ближайшей смены дорожек у [`SHARED`].
    pub fn set_lean(&self, lean: bool) {
        self.press.0.lock().lean = lean;
    }

    /// Просит у общего сжатия полный кадр.
    pub fn want_key(&self) {
        WANTED.store(true, Ordering::Relaxed);
    }

    pub async fn stop_sharing(&self) {
        self.close_press().await;
    }

    async fn close_press(&self) {
        {
            let mut state = self.press.0.lock();
            state.out = None;
            if let Some(renewal) = state.renewal.take() {
                renewal.abort();
            }
        }
        for chat in [SHARED.into(), TRAY] {
            let _ = Portable(self.calls.stop(chat)).await;
        }
    }
}

async fn hand_out(engine: Weak<CallEngine>, press: Press, mut packets: mpsc::Receiver<Frame>) {
    while let Some(packet) = packets.recv().await {
        let Some(engine) = engine.upgrade() else { return };
        let outlet = press.0.lock().outlet.clone();
        if let Some(outlet) = outlet {
            outlet(ready(&packet));
        }
        let links = press.receivers(packet.frame_data.keyframe);
        let send = |link: LinkId| {
            let send = engine.calls.send_external_frame(
                link.into(),
                StreamDevice::Camera,
                &packet.data,
                &packet.frame_data,
            );
            Portable(send)
        };
        // Порядок кадров важен, поэтому следующий ждёт, пока этот не примут все.
        futures_util::future::join_all(links.into_iter().map(send)).await;
    }
}

fn ready(packet: &Frame) -> VideoPacket {
    let info = &packet.frame_data;
    VideoPacket {
        link: SHARED,
        width: info.width.into(),
        height: info.height.into(),
        key: info.keyframe,
        time: info.absolute_capture_timestamp_ms,
        plain: true,
        due: None,
        data: packet.data.clone(),
    }
}

async fn renew(engine: Weak<CallEngine>) {
    let mut tick = interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let (mut last, mut asked) = (Instant::now(), None::<Instant>);
    let mut first = true;
    loop {
        tick.tick().await;
        let Some(engine) = engine.upgrade() else { return };
        if WANTED.swap(false, Ordering::Relaxed) {
            asked.get_or_insert_with(Instant::now);
        }
        // Зрителей переводят на общее сжатие по одному, а полный кадр нужен один на всех.
        let gathered = asked.is_some_and(|at| at.elapsed() >= GATHERING);
        let wanted = gathered && (first || last.elapsed() >= RARELY);
        if !wanted && last.elapsed() < REGULAR {
            continue;
        }
        (asked, first) = (None, false);
        last = Instant::now();
        if let Err(error) = engine.resubscribe(TRAY, picture(whole(true))).await {
            tracing::debug!("полный кадр: {error:#}");
        }
    }
}
