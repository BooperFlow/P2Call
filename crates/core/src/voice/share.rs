//! Когда зрителей несколько, стрим сжимается один раз на всех, см. [`CallEngine::share`].
//!
//! Единственному зрителю сжимают отдельно: так задержка меньше, а скорость подстраивается точнее.

use std::time::Duration;

use p2c_calls::{SHARED, SHARES, Video};
use tokio::time::Instant;

use super::Order;
use super::hosting::Hosting;
use super::room::{Kind, Room};

/// Со скольких зрителей общее сжатие выгоднее отдельного.
const CROWD: usize = 2;
/// Сколько ждать, что зрители вернутся, прежде чем снова сжимать отдельно.
const ALONE: Duration = Duration::from_secs(20);

#[derive(Default, Debug, PartialEq)]
pub(super) enum Sharing {
    #[default]
    Off,
    /// Запускается; число — которая это попытка.
    Starting(u64),
    /// Работает; с какого времени зрителей меньше [`CROWD`].
    On(Option<Instant>),
    /// Не вышло: до конца стрима каждому сжимаем отдельно.
    Broken,
}

#[derive(Debug, PartialEq)]
pub(super) enum Step {
    Start,
    Stop,
}

impl Sharing {
    /// `guests` — сколько из них смотрит через медиасервер: ему нужна готовая копия и ради одного.
    pub(super) fn look(&mut self, now: Instant, viewers: usize, guests: usize) -> Option<Step> {
        let enough = viewers >= CROWD || guests > 0;
        match self {
            Self::Off if enough => Some(Step::Start),
            Self::On(alone) if enough => {
                *alone = None;
                None
            }
            Self::On(alone) => {
                let since = *alone.get_or_insert(now);
                (now - since >= ALONE).then_some(Step::Stop)
            }
            _ => None,
        }
    }
}

impl Room {
    pub(super) fn shared(&self) -> bool {
        matches!(self.sharing, Sharing::On(_))
    }

    /// Не пора ли сжимать стрим по-другому.
    pub(super) async fn match_viewers(&mut self) {
        if !SHARES || self.own_video().is_none() {
            return;
        }
        // Зрителям маленькой версии большая не нужна.
        let small = self.small_guests();
        let (viewers, guests) = (self.up(Kind::Show).len() - small, self.guests() - small);
        match self.sharing.look(Instant::now(), viewers, guests) {
            Some(Step::Start) => {
                self.pick_format();
                self.start_sharing();
            }
            Some(Step::Stop) => self.separate(Sharing::Off).await,
            None => {}
        }
    }

    /// Запускает общее сжатие — или перезапускает, если оно уже шло.
    pub(super) fn start_sharing(&mut self) {
        let Some(video) = self.own_video() else { return };
        self.attempts += 1;
        let attempt = self.attempts;
        self.sharing = Sharing::Starting(attempt);
        let (voice, calls) = (self.voice.clone(), self.calls.clone());
        tokio::spawn(async move {
            let started = calls.share(SHARED, video).await;
            if let Some(voice) = voice.upgrade() {
                voice.tell(Order::Shared(attempt, started));
            }
        });
    }

    pub(super) async fn started_sharing(&mut self, attempt: u64, result: anyhow::Result<()>) {
        if self.sharing != Sharing::Starting(attempt) {
            // Пока запускалось, стрим закончился. Если уже запускается следующее, оно
            // остановит это само.
            if matches!(self.sharing, Sharing::Off | Sharing::Broken) {
                self.calls.stop_sharing(SHARED).await;
            }
            return;
        }
        match result {
            Ok(()) => {
                tracing::info!("стрим: одно сжатие на всех");
                self.sharing = Sharing::On(None);
                self.update_tracks(Kind::Show).await;
            }
            Err(error) if self.refuse_h265() => {
                tracing::warn!("сжатие стрима в H265: {error:#}");
                self.start_sharing();
            }
            Err(error) => {
                tracing::warn!("общее сжатие стрима: {error:#}");
                self.sharing = Sharing::Broken;
                // Медиасерверу без него отдавать нечего.
                self.end_hosting(Hosting::Broken).await;
            }
        }
    }

    /// Возвращает каждому зрителю отдельное сжатие.
    pub(super) async fn separate(&mut self, next: Sharing) {
        let shared = self.shared();
        let broken = next == Sharing::Broken;
        self.sharing = next;
        if broken {
            self.end_hosting(Hosting::Broken).await;
        }
        if shared {
            self.update_tracks(Kind::Show).await;
            self.calls.stop_sharing(SHARED).await;
        }
    }

    pub(super) async fn update_shared(&self) {
        self.update_small().await;
        let Some(video) = self.own_video().filter(|_| self.shared()) else { return };
        let tracks = p2c_calls::Tracks { stereo: true, video: Some(video) };
        if let Err(error) = self.calls.set_tracks(SHARED, tracks).await {
            tracing::warn!("общее сжатие стрима: {error:#}");
        }
    }

    pub(super) fn show_video(&self) -> Option<Video> {
        if self.shared() { Some(Video::Shared) } else { self.own_video() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crowd_shares_and_the_last_viewer_does_not() {
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let mut sharing = Sharing::Off;
        assert_eq!(sharing.look(start, 0, 0), None);
        assert_eq!(sharing.look(start, 1, 0), None);
        assert_eq!(sharing.look(start, 2, 0), Some(Step::Start));
        sharing = Sharing::Starting(1);
        assert_eq!(sharing.look(start, 3, 0), None);
        sharing = Sharing::On(None);
        assert_eq!(sharing.look(start, 1, 0), None);
        // Зритель переподключился: отсчёт начинается заново.
        assert_eq!(sharing.look(after(15), 2, 0), None);
        assert_eq!(sharing.look(after(16), 1, 0), None);
        assert_eq!(sharing.look(after(35), 1, 0), None);
        assert_eq!(sharing.look(after(36), 1, 0), Some(Step::Stop));
        sharing = Sharing::Broken;
        assert_eq!(sharing.look(after(40), 5, 0), None);
        // Через медиасервер довольно и одного зрителя.
        sharing = Sharing::Off;
        assert_eq!(sharing.look(after(41), 1, 1), Some(Step::Start));
        sharing = Sharing::On(None);
        assert_eq!(sharing.look(after(99), 1, 1), None);
    }
}
