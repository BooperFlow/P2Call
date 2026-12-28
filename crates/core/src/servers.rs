//! Серверы: каналы, участники и кто где сидит.

use std::collections::BTreeSet;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::chat::FRESH;
use crate::core::{Core, Online, Way, channel};
use crate::model::*;
use crate::open::{Circle, CircleInvite, OPEN};
use crate::store::Account;

fn check_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 60 {
        bail!("Название — от 1 до 60 символов");
    }
    Ok(name)
}

/// Канал присутствия сервера: тот же, что в базе считает `p2call.topic`.
fn topic(server: &Server) -> String {
    match &server.room {
        Some(room) => format!("server:{}:{room}", server.id),
        None => format!("server:{}", server.id),
    }
}

/// Кто сидит в канале. Человек показан один раз, даже если его устройств там несколько.
fn speakers(here: &[(&String, String, &Whereabouts)], channel: &str) -> Vec<Speaker> {
    let mut people: Vec<Speaker> = Vec::new();
    for (device, user, place) in here {
        if place.channel.as_deref() != Some(channel) {
            continue;
        }
        match people.iter_mut().find(|known| known.user == *user) {
            Some(known) => known.live |= place.live,
            None => people.push(Speaker {
                device: (*device).clone(),
                user: user.clone(),
                live: place.live,
            }),
        }
    }
    people
}

impl Core {
    pub(crate) async fn refresh_servers(self: &Arc<Self>, online: &Arc<Online>) {
        let _turn = online.refreshing.lock().await;
        let Way::Base { client, realtime } = &online.way else {
            return self.show_circles(online);
        };
        let servers: Vec<Server> = match client.call("my_servers", json!({})).await {
            Ok(servers) => servers,
            Err(error) => {
                tracing::info!("серверы: {}", p2c_net::explain(&error));
                return;
            }
        };
        if let Err(error) = self.fetch_grants(online, &servers).await {
            tracing::info!("ключи серверов: {}", p2c_net::explain(&error));
        }
        let old: BTreeSet<String> = {
            let here = online.here.lock();
            here.keys().cloned().collect()
        };
        let new: BTreeSet<String> = servers.iter().map(|server| server.id.clone()).collect();
        // После исключения участника канал другой. Кто был на связи, помним: на новый все перейдут
        // не разом, а разговор от этого прерываться не должен.
        let moved: Vec<String> = {
            let mut topics = online.topics.lock();
            for gone in old.difference(&new) {
                topics.remove(gone).into_iter().for_each(|topic| realtime.leave(topic));
                online.here.lock().remove(gone);
            }
            let moved =
                servers.iter().filter(|server| topics.get(&server.id) != Some(&topic(server)));
            moved.map(|server| server.id.clone()).collect()
        };
        let topics: Vec<(String, String)> =
            servers.iter().map(|server| (server.id.clone(), topic(server))).collect();
        let saved = self.change_account(online, |account| {
            for member in servers.iter().flat_map(|server| &server.members) {
                if let Some(person) = account.people.get_mut(&member.id) {
                    person.name.clone_from(&member.name);
                }
            }
            account.servers =
                servers.into_iter().map(|server| account.open_server(server)).collect();
            account.settle_halls();
            // У кого появилось новое устройство с пропуском, о тех пора спросить заново.
            let people = account.people.values();
            let devices: BTreeSet<&String> = people
                .flat_map(|person| person.devices.keys().chain(person.strangers.keys()))
                .collect();
            let news = |server: &&Server| server.passes.keys().any(|id| !devices.contains(id));
            let mut met = online.met.lock();
            for member in account.servers.iter().filter(news).flat_map(|server| &server.members) {
                met.remove(&member.id);
            }
            drop(met);
            let known: BTreeSet<&String> =
                account.servers.iter().map(|server| &server.id).collect();
            account.shown_to.retain(|id, _| known.contains(id));
        });
        if let Err(error) = saved {
            tracing::warn!("серверы: {error:#}");
        }
        if let Some(device) = online.device() {
            for (id, topic) in topics.into_iter().filter(|(id, _)| moved.contains(id)) {
                online.here.lock().entry(id.clone()).or_default();
                realtime.join(topic.clone(), Some(device.clone()));
                let before = online.topics.lock().insert(id.clone(), topic);
                before.into_iter().for_each(|topic| realtime.leave(topic));
                self.tell_place(online, &id);
            }
        }
        // Новый участник мог появиться на канале раньше, чем в списке: узнаём его ключи теперь.
        let places: Vec<(String, Here)> = {
            let here = online.here.lock();
            here.iter().map(|(server, here)| (server.clone(), here.clone())).collect()
        };
        for (server, here) in places {
            self.get_acquainted(online, &server, &here).await;
        }
        if let Err(error) = self.show_passes(online).await {
            tracing::info!("пропуска: {}", p2c_net::explain(&error));
        }
        self.sweep_crests(online);
        self.seek_crests(online);
        // Кто показал пропуск только что, тому, возможно, есть что отдать.
        online.mailbox.notify_one();
        self.voice.places_changed();
        self.touch();
    }

    /// Отмечается на сервере: на связи и в каком голосовом канале.
    pub(crate) fn tell_place(&self, online: &Online, server: &str) {
        if let Some(open) = online.open() {
            return open.moved(server);
        }
        let place = self.voice.whereabouts(&online.base, server);
        let urgent = place.channel.is_some();
        let state = serde_json::to_value(place).unwrap_or_default();
        let topic = online.topics.lock().get(server).cloned();
        if let (Way::Base { realtime, .. }, Some(topic)) = (&online.way, topic) {
            realtime.track(topic, state, urgent);
        }
    }

    /// Чей это канал присутствия. Прежний канал, с которого уже ушли, ничей.
    pub(crate) fn server_of(&self, online: &Online, topic: &str) -> Option<String> {
        let topics = online.topics.lock();
        topics.iter().find(|(_, known)| *known == topic).map(|(server, _)| server.clone())
    }

    pub(crate) fn tell_places(&self) {
        for online in self.everywhere() {
            let servers: Vec<String> = online.here.lock().keys().cloned().collect();
            servers.iter().for_each(|server| self.tell_place(&online, server));
        }
    }

    /// Узнаёт ключи тех, кто сидит в голосовых каналах: с ними, возможно, предстоит говорить.
    pub(crate) async fn get_acquainted(&self, online: &Online, server: &str, here: &Here) {
        let strangers = || {
            self.account(online, |account| {
                let known = |device: &String| {
                    account.people.values().any(|person| {
                        person.devices.contains_key(device) || person.strangers.contains_key(device)
                    })
                };
                // Без пропуска ключ ничего не изменит, и спрашивать о нём незачем.
                let place = account.servers.iter().find(|known| known.id == server);
                let sealed = place.is_some_and(|known| known.epoch > 0);
                let shown = |device: &String| {
                    !sealed || place.is_some_and(|known| known.passes.contains_key(device))
                };
                here.keys().any(|device| shown(device) && !known(device))
            })
        };
        if !strangers() {
            return;
        }
        let members: Vec<String> = self.account(online, |account| {
            let server = account.servers.iter().find(|known| known.id == server);
            let members = server.into_iter().flat_map(|server| &server.members);
            members.map(|member| member.id.clone()).collect()
        });
        let asked_before = members.iter().any(|user| self.is_fresh(online, user));
        if let Err(error) = self.learn(online, &members, false).await {
            tracing::info!("ключи участников: {}", p2c_net::explain(&error));
            return;
        }
        if asked_before && strangers() {
            // Кого-то спрашивали только что, и второй раз сервер не беспокоим: вернёмся позже.
            let bell = online.servers.clone();
            tokio::spawn(async move {
                tokio::time::sleep(FRESH).await;
                bell.notify_one();
            });
        }
    }

    pub(crate) fn channel_name(&self, online: &Online, id: &str) -> Option<String> {
        self.account(online, |account| {
            let mut channels = account.servers.iter().flat_map(|server| &server.channels);
            channels.find(|known| known.id == id).map(|known| known.name.clone())
        })
    }

    pub(crate) fn server_view(
        &self,
        online: &Online,
        account: &Account,
        server: &Server,
        here: Option<&Here>,
    ) -> ServerView {
        let own = online.device();
        // Устройство говорит о себе само, а чьё оно, решают известные ключи.
        let owner = |device: &str| {
            let known = server.members.iter().find(|member| {
                let key = account.people.get(&member.id).and_then(|p| p.devices.get(device));
                key.is_some_and(|key| account.admits(server, &member.id, key))
            });
            let me = Some(device) == own.as_deref();
            if me { Some(online.user.clone()) } else { known.map(|member| member.id.clone()) }
        };
        let here: Vec<_> = here
            .into_iter()
            .flatten()
            .filter_map(|(device, place)| Some((device, owner(device)?, place)))
            .collect();
        let mut present: Vec<String> = here.iter().map(|(_, user, _)| user.clone()).collect();
        present.sort();
        present.dedup();
        let channels = server.channels.iter().map(|known| ChannelView {
            channel: known.clone(),
            unread: account.chats.get(&channel(&known.id)).map_or(0, |chat| chat.unread),
            timer: account.chats.get(&channel(&known.id)).map_or(0, |chat| chat.timer),
            people: speakers(&here, &known.id),
        });
        let look = |id: &String| match *id == online.user {
            true => account.worn.look.clone(),
            false => account.people.get(id).map(|p| p.worn.look.clone()).unwrap_or_default(),
        };
        let members = server.members.iter();
        let members = members.map(|one| Profile { look: look(&one.id), ..one.clone() });
        ServerView {
            id: server.id.clone(),
            name: server.name.clone(),
            mine: server.owner == online.user,
            owner: server.owner.clone(),
            invite: account.invite(server),
            face: account.crests.get(&server.id).map(|one| one.mark.clone()),
            channels: channels.collect(),
            members: members.collect(),
            here: present,
            shown: account.shown_to.get(&server.id).copied(),
            guard: account.guard_of(server),
            outside: account.outside(server, &online.user),
            lent: online.lent_view(&server.id),
            past: account.circles.get(&server.id).is_some_and(Circle::tells_past),
        }
    }

    // ---------------------------------------------------------------- действия

    /// Зовёт функцию базы и сразу показывает, что изменилось.
    pub(crate) async fn act<T: serde::de::DeserializeOwned>(
        self: &Arc<Self>,
        base: &str,
        function: &str,
        arguments: Value,
    ) -> Result<T> {
        let online = self.online(base)?;
        let answer = online.client()?.call(function, arguments).await?;
        self.refresh_servers(&online).await;
        Ok(answer)
    }

    pub async fn create_server(self: &Arc<Self>, base: &str, name: &str) -> Result<String> {
        if base == OPEN {
            return self.found_circle(check_name(name)?);
        }
        let channels = [("общий", ChannelKind::Text), ("Голосовой", ChannelKind::Voice)];
        self.found_server(base, check_name(name)?, channels).await
    }

    pub async fn join_server(self: &Arc<Self>, base: &str, invite: &str) -> Result<String> {
        if CircleInvite::is_one(invite) {
            return self.enter_circle(invite);
        }
        if base == OPEN {
            bail!("Это не ссылка в группу P2Call");
        }
        self.enter_server(base, invite).await
    }

    pub async fn leave_server(self: &Arc<Self>, base: &str, server: &str) -> Result<()> {
        if base == OPEN {
            return self.leave_circle(server);
        }
        self.act(base, "leave_server", json!({ "p_server": server })).await
    }

    pub async fn delete_server(self: &Arc<Self>, base: &str, server: &str) -> Result<()> {
        if base == OPEN {
            return self.close_circle(server).await;
        }
        self.act(base, "delete_server", json!({ "p_server": server })).await
    }

    pub async fn rename_server(
        self: &Arc<Self>,
        base: &str,
        server: &str,
        name: &str,
    ) -> Result<()> {
        if base == OPEN {
            let (online, _) = self.rendezvous()?;
            let name = check_name(name)?.to_owned();
            return self.amend_circle(&online, server, |charter| charter.name = name);
        }
        let name = self.closed_name(&*self.online(base)?, server, None, check_name(name)?)?;
        self.act(base, "rename_server", json!({ "p_server": server, "p_name": name })).await
    }

    pub async fn renew_invite(self: &Arc<Self>, base: &str, server: &str) -> Result<String> {
        let online = self.online(base)?;
        // Прежний код мог попасть не в те руки, а в нём был и ключ.
        if online.open().is_some() {
            self.rekey_circle(&online, server, None)?;
        } else {
            self.mark_stale(&online, server, true)?;
            let () = self.act(base, "renew_invite", json!({ "p_server": server })).await?;
            self.renew_stale(&online).await;
        }
        let view = |a: &Account| Some(a.invite(a.servers.iter().find(|one| one.id == server)?));
        self.account(&online, view).context("Этого сервера больше нет")
    }

    pub async fn kick(self: &Arc<Self>, base: &str, server: &str, user: &str) -> Result<()> {
        let online = self.online(base)?;
        if online.open().is_some() {
            return self.rekey_circle(&online, server, Some(user));
        }
        self.mark_stale(&online, server, true)?;
        let () =
            self.act(base, "kick_member", json!({ "p_server": server, "p_user": user })).await?;
        self.renew_stale(&online).await;
        Ok(())
    }

    pub async fn create_channel(
        self: &Arc<Self>,
        base: &str,
        server: &str,
        name: &str,
        kind: ChannelKind,
    ) -> Result<String> {
        let channel = uuid::Uuid::new_v4().to_string();
        let online = self.online(base)?;
        if online.open().is_some() {
            let fresh = Channel { id: channel.clone(), name: check_name(name)?.to_owned(), kind };
            self.amend_circle(&online, server, |charter| charter.channels.push(fresh))?;
            return Ok(channel);
        }
        let name = self.closed_name(&online, server, Some((&channel, kind)), check_name(name)?)?;
        let arguments =
            json!({ "p_server": server, "p_name": name, "p_kind": kind, "p_channel": channel });
        self.act(base, "create_channel", arguments).await
    }

    pub async fn rename_channel(
        self: &Arc<Self>,
        base: &str,
        channel: &str,
        name: &str,
    ) -> Result<()> {
        let online = self.online(base)?;
        let place = self.account(&online, |account| {
            let mut channels = account
                .servers
                .iter()
                .flat_map(|server| server.channels.iter().map(move |one| (server, one)));
            let (server, one) = channels.find(|(_, one)| one.id == channel)?;
            Some((server.id.clone(), one.kind))
        });
        let (server, kind) = place.context("Этого канала больше нет")?;
        if online.open().is_some() {
            let name = check_name(name)?.to_owned();
            return self.amend_circle(&online, &server, |charter| {
                if let Some(one) = charter.channels.iter_mut().find(|one| one.id == channel) {
                    one.name = name;
                }
            });
        }
        let name = self.closed_name(&online, &server, Some((channel, kind)), check_name(name)?)?;
        self.act(base, "rename_channel", json!({ "p_channel": channel, "p_name": name })).await
    }

    pub async fn delete_channel(self: &Arc<Self>, base: &str, channel: &str) -> Result<()> {
        if base == OPEN {
            let (online, _) = self.rendezvous()?;
            let server = self.account(&online, |account| {
                let mut servers = account.servers.iter();
                let home = servers.find(|s| s.channels.iter().any(|one| one.id == channel))?;
                Some(home.id.clone())
            });
            let server = server.context("Этого канала больше нет")?;
            return self.amend_circle(&online, &server, |charter| {
                charter.channels.retain(|one| one.id != channel);
            });
        }
        self.act(base, "delete_channel", json!({ "p_channel": channel })).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_sits_in_a_channel_once() {
        let place = |channel: &str, live| Whereabouts { channel: Some(channel.into()), live };
        let devices = ["d1", "d2", "d3", "d4"].map(String::from);
        let places = [place("a", false), place("a", true), place("a", false), place("b", true)];
        let users = ["anna", "anna", "boris", "vera"].map(String::from);
        let here: Vec<_> =
            devices.iter().zip(users).zip(&places).map(|((d, user), p)| (d, user, p)).collect();
        let people = speakers(&here, "a");
        let shown: Vec<_> = people.iter().map(|one| (one.user.as_str(), one.live)).collect();
        assert_eq!(shown, [("anna", true), ("boris", false)]);
    }
}
