//! Маленькая версия стрима: для зрителей медиасервера, которым большая не проходит.
//!
//! Без неё каждый такой зритель уходил бы на прямое соединение, и стример отправлял бы ему всё
//! отдельно, а то и сжимал бы заново. Так хватает одного небольшого сжатия и одной копии на всех.
//! Сжимается она, только пока её кто-то смотрит. Сервер о версиях не знает: для него это просто
//! вторая раздача со своим ключом.

use p2c_calls::{SMALL, Tracks, Video};

use super::hosting::Hosting;
use super::room::{Link, Room};
use super::share::{Sharing, Step};
use super::*;

#[derive(Default)]
pub(super) struct Small {
    host: Option<(u64, Arc<Host>)>,
    /// Соединяемся с сервером; число — которая это попытка.
    opening: Option<u64>,
    sharing: Sharing,
}

impl Small {
    pub(super) fn host(&self) -> Option<&Arc<Host>> {
        self.host.as_ref().map(|(_, host)| host)
    }

    pub(super) fn is(&self, attempt: u64) -> bool {
        self.host.as_ref().is_some_and(|(known, _)| *known == attempt)
    }

    /// Сжимается ли она сейчас.
    pub(super) fn shared(&self) -> bool {
        matches!(self.sharing, Sharing::On(_))
    }
}

impl Room {
    pub(super) fn small_guests(&self) -> usize {
        self.links.values().filter(|link| link.is_small()).count()
    }

    /// `None` — стрим и сам не больше.
    fn small_video(&self) -> Option<Video> {
        Some(match self.own_video()? {
            Video::Frames(size) => Video::Frames(size.small()?),
            Video::Screen(input) => {
                Video::Screen(VideoInput { size: input.size.small()?, ..input })
            }
            Video::Shared => return None,
        })
    }

    /// Готовит вторую раздачу. Пока у неё нет зрителей, она ничего не весит.
    pub(super) fn open_small(&mut self) {
        if self.small_video().is_none() {
            return;
        }
        let Some((core, home)) = self.core().ok().zip(self.home().ok()) else { return };
        let Some(server) = self.cast_server(&home) else { return };
        let reach = core.reach_server(&home, &server);
        let attempt = self.raise(SMALL, server, reach, Order::HostedSmall);
        self.small.opening = Some(attempt);
    }

    pub(super) fn hosted_small(&mut self, attempt: u64, host: Result<Host>) {
        if self.small.opening != Some(attempt) || !matches!(self.hosting, Hosting::On(..)) {
            return;
        }
        self.small.opening = None;
        match host {
            Ok(host) => {
                let host = Arc::new(host);
                self.small.host = Some((attempt, host.clone()));
                self.plug(SMALL, host);
            }
            // Не беда: кому большая не пройдёт, тот посмотрит напрямую.
            Err(error) => tracing::info!("маленькая версия стрима: {error:#}"),
        }
    }

    /// Начинает или прекращает её сжимать.
    pub(super) async fn match_small(&mut self) {
        if self.small.host.is_none() {
            return;
        }
        match self.small.sharing.look(Instant::now(), 0, self.small_guests()) {
            Some(Step::Start) => {
                let Some(video) = self.small_video() else { return };
                self.attempts += 1;
                let attempt = self.attempts;
                self.small.sharing = Sharing::Starting(attempt);
                let (voice, calls) = (self.voice.clone(), self.calls.clone());
                tokio::spawn(async move {
                    let started = calls.share(SMALL, video).await;
                    if let Some(voice) = voice.upgrade() {
                        voice.tell(Order::SharedSmall(attempt, started));
                    }
                });
            }
            Some(Step::Stop) => self.stop_small().await,
            None => {}
        }
    }

    pub(super) async fn started_small(&mut self, attempt: u64, result: Result<()>) {
        if self.small.sharing != Sharing::Starting(attempt) {
            // Стрим закончился, пока запускалось.
            if matches!(self.small.sharing, Sharing::Off) {
                self.calls.stop_sharing(SMALL).await;
            }
            return;
        }
        match result {
            Ok(()) => {
                tracing::info!("стрим: есть и маленькая версия");
                self.small.sharing = Sharing::On(None);
            }
            Err(error) => {
                tracing::warn!("маленькая версия стрима: {error:#}");
                self.end_small().await;
            }
        }
    }

    async fn stop_small(&mut self) {
        self.small.sharing = Sharing::Off;
        self.calls.stop_sharing(SMALL).await;
    }

    /// Сменилось то, чем сжимаем.
    pub(super) async fn update_small(&self) {
        let Some(video) = self.small_video().filter(|_| self.small.shared()) else { return };
        let tracks = Tracks { stereo: true, video: Some(video) };
        if let Err(error) = self.calls.set_tracks(SMALL, tracks).await {
            tracing::warn!("маленькая версия стрима: {error:#}");
        }
    }

    /// До конца раздачи обходимся без неё.
    pub(super) async fn end_small(&mut self) {
        self.small.opening = None;
        if self.small.host.take().is_none() {
            return;
        }
        self.unplug(SMALL);
        self.stop_small().await;
        self.send_back(Link::is_small).await;
    }

    /// Нужна ли нам маленькая версия стрима этого человека.
    pub(super) fn wants_small(&self, device: &str) -> bool {
        let peer = self.talk.as_ref().and_then(|talk| talk.peers.get(device));
        peer.is_some_and(|peer| peer.small)
    }
}
