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

/// Напарники, которые забирают готовое у [`SHARED`] и [`SMALL`].
pub(super) const TRAYS: [i64; 2] = [CAPTURE + 5, CAPTURE + 6];
const REGULAR: Duration = Duration::from_secs(8);
const RARELY: Duration = Duration::from_secs(2);
const GATHERING: Duration = Duration::from_millis(150);
/// Столько кадров может ждать отправки; дальше начинаем с полного.
const WAITING: usize = 120;

/// Зрителю с прямым соединением нужен полный кадр. Библиотека говорит об этом только в записях, без
/// номера соединения, но таким зрителям отдаёт кадры одно [`SHARED`].
static WANTED: AtomicBool = AtomicBool::new(false);

pub(super) fn hear(words: &str) {
    if words.starts_with("Encoding the video until") || words.starts_with("Bandwidth recovered") {
        WANTED.store(true, Ordering::Relaxed);
    }
}

/// Какое из двух сжатий; `None` — это обычное соединение.
pub(super) fn number(link: LinkId) -> Option<usize> {
    [SHARED, SMALL].iter().position(|one| *one == link)
}

fn prefer_h265(_on: bool) {
    #[cfg(not(target_os = "ios"))]
    ntgcalls_sys::prefer_h265(_on);
}

pub(super) struct CodecChoice;

impl Drop for CodecChoice {
    fn drop(&mut self) {
        // Остальные соединения сжимают в H264: его понимают все.
        prefer_h265(false);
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
    /// Можно сжимать в H265 — и сжимает ли в нём видеокарта на деле.
    h265: bool,
    in_h265: Option<bool>,
    /// Нужен полный кадр.
    wanted: bool,
}

impl Press {
    /// Кадры приходят из потока библиотеки, и держать его нельзя.
    pub(super) fn collect(&self, frames: Vec<Frame>) {
        let mut state = self.0.lock();
        let Some(out) = state.out.clone() else { return };
        for frame in frames {
            let known = match frame.frame_data.codec {
                Codec::H264 => true,
                Codec::H265 => state.h265,
                _ => false,
            };
            if !known || state.torn && !frame.frame_data.keyframe {
                continue;
            }
            state.in_h265 = Some(frame.frame_data.codec == Codec::H265);
            state.torn = out.try_send(frame).is_err();
            state.wanted |= state.torn;
        }
    }

    pub(super) fn join(&self, link: LinkId) {
        let mut state = self.0.lock();
        state.wanted |= state.viewers.insert(link, false).is_none();
    }

    pub(super) fn leave(&self, link: LinkId) {
        self.0.lock().viewers.remove(&link);
    }

    pub(super) fn is_lean(&self) -> bool {
        self.0.lock().lean
    }

    /// Библиотека выбирает, чем сжимать, когда ей задают дорожку: до конца этого дела.
    pub(super) fn choose_codec(&self) -> CodecChoice {
        prefer_h265(self.0.lock().h265);
        CodecChoice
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
    /// Начинает сжимать `video` один раз на всех. После этого зрителям дают [`Video::Shared`], а
    /// готовое от [`SMALL`] уходит только в [`CallEngine::set_outlet`].
    pub async fn share(self: &Arc<Self>, which: LinkId, video: Video) -> Result<()> {
        let index = press::number(which).context("это обычное соединение")?;
        let press = &self.presses[index];
        let mut steps = self.capture.lock().await;
        self.close_press(index).await;
        while steps.try_recv().is_ok() {}
        let (out, packets) = mpsc::channel(WAITING);
        {
            let mut state = press.0.lock();
            state.out = Some(out);
            state.torn = true;
            state.in_h265 = None;
        }
        let video = self.describe_video(&video, press.is_lean());
        let (chat, tray) = (which.into(), TRAYS[index]);
        let _codec = press.choose_codec();
        let started = self.connect_inside(&mut steps, chat, tray, video, Some(whole(true))).await;
        if started.is_err() {
            self.close_press(index).await;
            return started;
        }
        tokio::spawn(hand_out(Arc::downgrade(self), which, press.clone(), packets));
        let renewal = tokio::spawn(renew(Arc::downgrade(self), index));
        press.0.lock().renewal = Some(renewal);
        Ok(())
    }

    /// Отдаёт готовые кадры общего сжатия ещё и сюда. Звать `outlet` будут по порядку, и держать его
    /// нельзя.
    pub fn set_outlet(&self, which: LinkId, outlet: Option<Box<Outlet>>) {
        let Some(index) = press::number(which) else { return };
        let mut state = self.presses[index].0.lock();
        (state.outlet, state.lean) = (outlet.map(Arc::from), false);
    }

    /// Сжимать ли сильнее обычного. Действует с ближайшей смены дорожек у [`SHARED`].
    pub fn set_lean(&self, lean: bool) {
        self.presses[0].0.lock().lean = lean;
    }

    /// Можно ли общему сжатию выбрать H265, если его умеет видеокарта. Действует с ближайшего
    /// [`CallEngine::share`]. Зрителям с прямым соединением такие кадры отдавать нельзя.
    pub fn allow_h265(&self, on: bool) {
        self.presses[0].0.lock().h265 = on;
    }

    /// В H265 ли идёт общее сжатие; `None` — кадров ещё не было.
    pub fn in_h265(&self) -> Option<bool> {
        self.presses[0].0.lock().in_h265
    }

    /// Просит у общего сжатия полный кадр.
    pub fn want_key(&self, which: LinkId) {
        if let Some(index) = press::number(which) {
            self.presses[index].0.lock().wanted = true;
        }
    }

    pub async fn stop_sharing(&self, which: LinkId) {
        if let Some(index) = press::number(which) {
            self.close_press(index).await;
        }
    }

    async fn close_press(&self, index: usize) {
        {
            let mut state = self.presses[index].0.lock();
            state.out = None;
            if let Some(renewal) = state.renewal.take() {
                renewal.abort();
            }
        }
        for chat in [[SHARED, SMALL][index].into(), TRAYS[index]] {
            let _ = Portable(self.calls.stop(chat)).await;
        }
    }
}

async fn hand_out(
    engine: Weak<CallEngine>,
    which: LinkId,
    press: Press,
    mut packets: mpsc::Receiver<Frame>,
) {
    while let Some(packet) = packets.recv().await {
        let Some(engine) = engine.upgrade() else { return };
        let outlet = press.0.lock().outlet.clone();
        if let Some(outlet) = outlet {
            outlet(ready(which, &packet));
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

fn ready(link: LinkId, packet: &Frame) -> VideoPacket {
    let info = &packet.frame_data;
    VideoPacket {
        link,
        width: info.width.into(),
        height: info.height.into(),
        key: info.keyframe,
        time: info.absolute_capture_timestamp_ms,
        plain: true,
        due: None,
        data: packet.data.clone(),
    }
}

async fn renew(engine: Weak<CallEngine>, index: usize) {
    let mut tick = interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let (mut last, mut asked) = (Instant::now(), None::<Instant>);
    let mut first = true;
    loop {
        tick.tick().await;
        let Some(engine) = engine.upgrade() else { return };
        let called = index == 0 && WANTED.swap(false, Ordering::Relaxed);
        if std::mem::take(&mut engine.presses[index].0.lock().wanted) || called {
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
        if let Err(error) = engine.resubscribe(TRAYS[index], picture(whole(true))).await {
            tracing::debug!("полный кадр: {error:#}");
        }
    }
}
