//! Разговор глазами интерфейса.

use super::room::{Kind, Place, Room, Stage, Talk};
use super::*;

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
            targets.stream = up(Kind::Show).into_iter().map(|(id, _)| id).collect();
            targets.speakers = voices.into_iter().collect();
        }

        let call = self.describe(&core);
        let incoming = self.incoming.as_ref().map(|incoming| Caller {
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
        let people = talk.peers.iter().map(|(device, peer)| {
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
                stream: find(Kind::Watch).filter(|(_, link)| link.up()).map(|(id, _)| frames(id)),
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
                Place::Dm { answered: false, .. } => Phase::Calling,
                Place::Dm { .. } if !people.iter().any(|person| person.linked) => Phase::Connecting,
                _ => Phase::Connected,
            },
            since: talk.since,
            muted: self.muted,
            deafened: self.deafened,
            camera: self.camera.clone(),
            stream: self.stream.is_some(),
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
                "waiting": call.phase == Phase::Calling,
            })
            .to_string()
        });
        let _ = self.phone.send(state);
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
