//! Разговор глазами интерфейса.

use super::room::{Kind, Place, Room, Stage, Talk};
use super::*;
use p2c_audio::Cue;

/// После стольких неудач пора честно сказать, что напрямую не выходит.
const HOPELESS: u32 = 2;

impl Room {
    /// Пересчитывает, кому что слать, и обновляет картинку.
    pub(super) fn publish(&mut self) {
        let Some(voice) = self.voice.upgrade() else { return };
        let Some(core) = voice.core.upgrade() else { return };
        let up = |kind: Kind| {
            let links = self.links.iter().filter(move |(_, link)| link.kind == kind && link.up());
            links.map(|(id, link)| (*id, link.device.clone())).collect::<Vec<_>>()
        };
        {
            let voices = up(Kind::Voice);
            let mut targets = voice.targets.write();
            targets.voice = voices.iter().map(|(id, _)| *id).collect();
            targets.stream = self.directly(Kind::Show);
            targets.screen = self.screens();
            targets.speakers = voices.into_iter().collect();
        }

        let call = self.describe(&core);
        // Отзвеневший вызов ждёт молча, строкой над чатом.
        let loud = self.incoming.as_ref().filter(|incoming| !incoming.quiet());
        let incoming = loud.map(|incoming| Caller {
            base: incoming.online.base.clone(),
            person: core.profile(&incoming.online, &incoming.user),
        });
        self.remind_own();
        let elsewhere = self.away(&core);
        let place = match &self.talk {
            Some(Talk { online, place: Place::Channel { server, channel }, .. }) => {
                Some((online.base.clone(), server.clone(), channel.clone()))
            }
            _ => None,
        };
        let live = self.stream.is_some();
        let (changed, moved, ring) = {
            let mut shown = voice.shown.lock();
            let changed =
                shown.call != call || shown.incoming != incoming || shown.elsewhere != elsewhere;
            let moved = shown.place != place || shown.live != live;
            let ring = shown.incoming != incoming;
            *shown = Shown { call, incoming: incoming.clone(), place, live, elsewhere };
            (changed, moved, ring)
        };
        if ring {
            core.emit(Event::Ringing(incoming));
        }
        if moved {
            core.tell_places();
        }
        if changed {
            let call = voice.shown.lock().call.clone();
            for cue in self.heard.follow(call.as_ref(), Instant::now()) {
                core.play(cue);
            }
            core.touch();
            #[cfg(target_os = "android")]
            self.tell_phone();
        }
    }

    fn describe(&self, core: &Core) -> Option<CallView> {
        let talk = self.talk.as_ref()?;
        let online = &talk.online;
        let (user, server, channel, title) = match &talk.place {
            Place::Dm { user, .. } => {
                let profile = core.profile(online, user);
                let title = profile.name.clone();
                (Some(profile), None, None, title)
            }
            Place::Channel { server, channel } => {
                let title = core.channel_name(online, channel);
                (None, Some(server.clone()), Some(channel.clone()), title.unwrap_or_default())
            }
        };
        let frames = |id: &LinkId| format!("v{id}");
        let people = talk.peers.iter().filter(|_| !talk.gone).map(|(device, peer)| {
            let find = |kind: Kind| {
                self.links.iter().find(|(_, link)| link.kind == kind && link.device == *device)
            };
            let line = find(Kind::Voice).filter(|(_, link)| link.up());
            CallPerson {
                device: device.clone(),
                person: core.profile(online, &peer.user),
                linked: line.is_some(),
                failed: line.is_none() && peer.fails >= HOPELESS,
                muted: line.is_some_and(|(_, link)| link.muted),
                camera: line.filter(|(_, link)| link.video).map(|(id, _)| frames(id)),
                live: peer.live,
                only_sound: peer.live && peer.only_sound,
                stream: find(Kind::Watch)
                    .filter(|(_, link)| link.up())
                    .map(|(id, link)| if link.packed { format!("p{id}") } else { frames(id) }),
                watching: peer.watch,
            }
        });
        let people: Vec<_> = people.collect();
        Some(CallView {
            base: online.base.clone(),
            user,
            server,
            channel,
            title,
            phase: match &talk.place {
                Place::Dm { answered: false, .. } if !talk.rings() => Phase::Waiting,
                Place::Dm { answered: false, .. } => Phase::Calling,
                Place::Dm { .. } if talk.gone => Phase::Waiting,
                Place::Dm { .. } if !people.iter().any(|person| person.linked) => Phase::Connecting,
                _ => Phase::Connected,
            },
            since: talk.since,
            muted: self.muted,
            deafened: self.deafened,
            camera: self.camera.clone(),
            stream: self.stream.is_some(),
            only_sound: self.only_sound(),
            viewers: self
                .links
                .values()
                .filter(|link| link.kind == Kind::Show && link.up())
                .count(),
            sending: self.sending(),
            people,
        })
    }

    /// Уведомление о разговоре и служба, которая не даёт Android его прервать.
    #[cfg(target_os = "android")]
    fn tell_phone(&self) {
        let Some(voice) = self.voice.upgrade() else { return };
        let state = voice.shown.lock().call.as_ref().map(|call| {
            serde_json::json!({
                "title": call.title, "muted": call.muted, "since": call.since,
                "screen": call.stream, "camera": call.camera.is_some(),
                "waiting": call.unanswered(),
            })
            .to_string()
        });
        let _ = self.phone.send(state);
    }
}

/// Что изменилось в разговоре на слух.
#[derive(Default)]
pub(super) struct Heard {
    call: Option<CallView>,
    /// Когда вошли в канал. Тех, кто сидел в нём раньше, узнаём не сразу, и это не гости.
    entered: Option<Instant>,
}

impl Heard {
    const LOOKING_ROUND: Duration = Duration::from_secs(3);

    fn follow(&mut self, now: Option<&CallView>, time: Instant) -> Vec<Cue> {
        let before = std::mem::replace(&mut self.call, now.cloned());
        let place = |call: &CallView| {
            let user = call.user.as_ref().map(|user| user.id.clone());
            (call.base.clone(), user, call.channel.clone())
        };
        let waiting = CallView::unanswered;
        let (before, now) = match (before, now) {
            (None, None) => return Vec::new(),
            (Some(_), None) => return vec![Cue::Leave],
            (Some(before), Some(now)) if place(&before) == place(now) => (before, now),
            (_, Some(now)) => {
                self.entered = Some(time);
                // Пока идут гудки, входить ещё некуда.
                return if waiting(now) { Vec::new() } else { vec![Cue::Join] };
            }
        };
        let mut cues = Vec::new();
        if waiting(&before) && !waiting(now) {
            cues.push(Cue::Join);
        }
        // Собеседник вышел из личного разговора или вернулся в него.
        let left = |call: &CallView| call.phase == Phase::Waiting && !waiting(call);
        match (left(&before), left(now)) {
            (false, true) => cues.push(Cue::Go),
            (true, false) => cues.push(Cue::Come),
            _ => {}
        }
        // Выключенный звук выключает и микрофон, но это одно действие.
        if before.deafened != now.deafened {
            cues.push(if now.deafened { Cue::Deafen } else { Cue::Undeafen });
        } else if before.muted != now.muted {
            cues.push(if now.muted { Cue::Mute } else { Cue::Unmute });
        }
        let find = |call: &CallView, device: &str| {
            call.people.iter().find(|one| one.device == device).map(|one| one.live)
        };
        let settled = self.entered.is_none_or(|entered| time - entered > Self::LOOKING_ROUND);
        // Собеседник в личном разговоре один, и о нём уже всё сказано.
        if now.user.is_none() {
            if before.people.iter().any(|one| find(now, &one.device).is_none()) {
                cues.push(Cue::Go);
            }
            if settled && now.people.iter().any(|one| find(&before, &one.device).is_none()) {
                cues.push(Cue::Come);
            }
        }
        let mut lives = vec![(Some(before.stream), now.stream)];
        lives.extend(now.people.iter().map(|one| (find(&before, &one.device), one.live)));
        if settled && lives.contains(&(Some(false), true)) {
            cues.push(Cue::StreamOn);
        }
        if lives.contains(&(Some(true), false)) {
            cues.push(Cue::StreamOff);
        }
        cues
    }
}

impl super::room::Link {
    pub(super) fn up(&self) -> bool {
        matches!(self.stage, Stage::Up | Stage::Lost(_))
    }
}

/// Несколько раз в секунду сообщает, кто говорит и громко ли слышно нас самих.
pub(super) async fn watch_levels(voice: Weak<Voice>) {
    let mut said = Vec::new();
    let mut sent = MicLevel::default();
    loop {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let Some(voice) = voice.upgrade() else { return };
        let Some(core) = voice.core.upgrade() else { continue };
        let level = *voice.level.lock();
        let heard = voice.audio.mixer().speaking();
        let mut now: Vec<String> = {
            let targets = voice.targets.read();
            heard.iter().filter_map(|link| targets.speakers.get(link).cloned()).collect()
        };
        let talking = voice.shown.lock().call.as_ref().is_some_and(|call| !call.muted);
        if talking && level.open && level.output > 0.02 {
            now.push("me".to_owned());
        }
        now.sort();
        if now != said {
            core.emit(Event::Speaking(now.clone()));
            said = now;
        }
        if level != sent {
            core.emit(Event::Level(level));
            sent = level;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(device: &str, live: bool) -> CallPerson {
        CallPerson {
            device: device.to_owned(),
            person: Profile::default(),
            linked: true,
            failed: false,
            muted: false,
            camera: None,
            live,
            only_sound: false,
            stream: None,
            watching: false,
        }
    }

    fn channel(people: &[(&str, bool)]) -> CallView {
        CallView {
            base: "база".to_owned(),
            user: None,
            server: Some("сервер".to_owned()),
            channel: Some("канал".to_owned()),
            title: String::new(),
            phase: Phase::Connected,
            since: None,
            muted: false,
            deafened: false,
            camera: None,
            stream: false,
            only_sound: false,
            viewers: 0,
            sending: None,
            people: people.iter().map(|(device, live)| person(device, *live)).collect(),
        }
    }

    #[test]
    fn every_change_has_its_sound() {
        let (mut heard, start) = (Heard::default(), Instant::now());
        let later = start + Duration::from_secs(10);
        assert_eq!(heard.follow(Some(&channel(&[])), start), [Cue::Join]);
        // Кто уже сидел в канале, о том молчим.
        let early = start + Duration::from_secs(1);
        assert_eq!(heard.follow(Some(&channel(&[("а", true)])), early), []);
        assert_eq!(heard.follow(Some(&channel(&[("а", true), ("б", false)])), later), [Cue::Come]);
        assert_eq!(
            heard.follow(Some(&channel(&[("а", false), ("б", false)])), later),
            [Cue::StreamOff]
        );
        assert_eq!(heard.follow(Some(&channel(&[("б", true)])), later), [Cue::Go, Cue::StreamOn]);
        let muted = CallView { muted: true, ..channel(&[("б", true)]) };
        assert_eq!(heard.follow(Some(&muted), later), [Cue::Mute]);
        let deaf = CallView { deafened: true, ..channel(&[("б", true)]) };
        assert_eq!(heard.follow(Some(&deaf), later), [Cue::Deafen]);
        let own = CallView { stream: true, ..channel(&[("б", true)]) };
        assert_eq!(heard.follow(Some(&own), later), [Cue::Undeafen, Cue::StreamOn]);
        // Картинка обновляется часто, а повода для звука нет.
        let busy = CallView { viewers: 3, ..own };
        assert_eq!(heard.follow(Some(&busy), later), []);
        assert_eq!(heard.follow(None, later), [Cue::Leave]);
        assert_eq!(heard.follow(None, later), []);
    }

    #[test]
    fn private_call_sounds_when_it_is_answered() {
        let (mut heard, now) = (Heard::default(), Instant::now());
        let friend = Some(Profile::default());
        let ringing = CallView { user: friend.clone(), phase: Phase::Calling, ..channel(&[]) };
        assert_eq!(heard.follow(Some(&ringing), now), []);
        let quiet = CallView { phase: Phase::Waiting, ..ringing };
        assert_eq!(heard.follow(Some(&quiet), now), []);
        let talking = CallView { user: friend, since: Some(1), ..channel(&[("а", false)]) };
        assert_eq!(heard.follow(Some(&talking), now), [Cue::Join]);
        let left = CallView { phase: Phase::Waiting, people: Vec::new(), ..talking.clone() };
        assert_eq!(heard.follow(Some(&left), now), [Cue::Go]);
        assert_eq!(heard.follow(Some(&talking), now), [Cue::Come]);
        assert_eq!(heard.follow(None, now), [Cue::Leave]);
    }
}
