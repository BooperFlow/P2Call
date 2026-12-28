//! В чём сжимать стрим: в H264 или в H265.
//!
//! H265 при той же картинке занимает почти вдвое меньше канала, но быстро сжимает и раскрывает его
//! только видеокарта, и не каждая. Поэтому выбираем за людей: если наша карта это умеет, ещё до
//! начала стрима спрашиваем всех в канале. H265 годится, когда его умеют все и стрим раздаёт
//! медиасервер. Стоит прийти зрителю, который его не умеет, и стрим переходит на H264, а
//! возвращаться до конца уже не будет: каждый переход — это заминка у всех.

use p2c_calls::{PROCESSOR, SHARES};
use serde_json::{Value, json};

use super::gear::Gear;
use super::hosting::Hosting;
use super::room::{Kind, Room};
use super::share::Sharing;
use super::*;
use crate::post::Post;

/// Страница не справилась с H265: просим стрим заново.
pub(super) const UNABLE: &str = "плеер не показывает H265";

#[derive(Default)]
pub(super) struct Format {
    /// Умеет ли H265 наша видеокарта.
    card: bool,
    /// Идёт ли в нём стрим.
    on: bool,
    /// До конца стрима его больше не пробуем.
    refused: bool,
}

impl Room {
    /// Стрим вот-вот начнётся. Пока система включает захват, люди успевают ответить.
    pub(super) fn prepare_format(&mut self) {
        self.format = Format::default();
        let Some(voice) = self.voice.upgrade().filter(|_| SHARES) else { return };
        tokio::spawn(async move {
            let cards = voice.video_cards().await.unwrap_or_default();
            if cards.iter().any(|card| card.h265) {
                voice.tell(Order::CardKnowsH265);
            }
        });
    }

    pub(super) fn card_knows_h265(&mut self) {
        self.format.card = true;
        self.up(Kind::Voice).into_iter().for_each(|id| self.ask_format(id));
    }

    /// Спрашивает человека, покажет ли H265 его видеокарта.
    pub(super) fn ask_format(&self, id: LinkId) {
        if self.format.card {
            let link = &self.links[&id];
            let body = json!({ "t": "able", "link": link.name, "ask": true });
            self.post(&link.device, Post::Other(body));
        }
    }

    pub(super) fn on_able(&mut self, device: &str, link: &str, body: &Value) {
        if body["ask"] == true {
            let body = json!({ "t": "able", "link": link, "h265": self.shows_h265() });
            return self.post(device, Post::Other(body));
        }
        if let Some(peer) = self.talk.as_mut().and_then(|talk| talk.peers.get_mut(device)) {
            peer.h265 = body["h265"] == true;
        }
    }

    pub(super) fn shows_h265(&self) -> bool {
        self.voice.upgrade().is_some_and(|voice| voice.shows_h265())
    }

    /// Пойдёт ли он прямо сейчас: сжимает видеокарта, а каждый зритель это умеет.
    fn fits_h265(&self) -> bool {
        let mut viewers = self.links.values().filter(|link| link.kind == Kind::Show);
        self.format.card
            && self.encoder != PROCESSOR
            && self.gear.is_card()
            && matches!(self.hosting, Hosting::On(..))
            && viewers.all(|link| link.is_small() || link.is_guest() && link.h265)
    }

    /// Выбирает перед тем, как общее сжатие запустится.
    pub(super) fn pick_format(&mut self) {
        let peers = self.talk.as_ref().map(|talk| &talk.peers);
        let all = peers.is_some_and(|peers| peers.values().all(|peer| peer.h265));
        self.format.on = !self.format.refused && all && self.fits_h265();
        if self.format.on {
            tracing::info!("стрим: H265 умеют все");
        }
        self.calls.allow_h265(self.format.on);
    }

    /// Возвращается к H264. `false` — он и был.
    pub(super) fn refuse_h265(&mut self) -> bool {
        self.format.refused = true;
        self.calls.allow_h265(false);
        std::mem::take(&mut self.format.on)
    }

    /// Всё ли ещё годится выбранное.
    pub(super) async fn check_format(&mut self) {
        if !self.format.on {
            return;
        }
        if !self.fits_h265() {
            tracing::info!("стрим: H265 подходит уже не всем, дальше H264");
            self.refuse_h265();
            if !matches!(self.sharing, Sharing::Off | Sharing::Broken) {
                self.start_sharing();
            }
        } else if self.calls.in_h265() == Some(false) {
            // Карта обещала, но не смогла. Скорость для H264 нужна другая.
            self.refuse_h265();
            self.update_shared().await;
        }
    }

    /// Страница не справилась: этот стрим просим заново, уже в H264.
    pub(super) async fn retry_in_h264(&mut self) {
        let own = self.links.iter().filter(|(_, link)| link.is_own_seat());
        for id in own.map(|(id, _)| *id).collect::<Vec<_>>() {
            self.unseated(id, UNABLE).await;
        }
    }
}

impl Gear {
    pub(super) fn is_card(&self) -> bool {
        matches!(self, Self::Card | Self::Slow(_))
    }
}
