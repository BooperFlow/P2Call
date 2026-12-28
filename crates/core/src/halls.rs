//! Ключи серверов: их знают участники и не знает база.
//!
//! Без ключа база видит только, кто и на каком сервере состоит. Названия закрыты, а вписать
//! подставного участника она не может: у каждого устройства должен быть пропуск, который без
//! ключа не выписать. Ключ приходит в приглашении, а новый — запечатанным для каждого устройства.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use p2c_crypto::{Binding, Hall, PublicKey, is_sealed_name};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::core::{Core, Online};
use crate::model::*;
use crate::store::Account;

/// Столько ключей ждут своего сервера: их принесли в приглашении или только что придумали.
const BROUGHT: usize = 20;

/// Ключ сервера, каким его знает это устройство.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Keyring {
    key: String,
    epoch: u32,
    /// Ключи устройств, которые показали верный пропуск. После смены ключа им верим и дальше,
    /// пока они остаются участниками: новый пропуск они покажут, когда вернутся в сеть.
    admitted: BTreeMap<String, BTreeSet<String>>,
    /// Кого-то исключили, а ключ ещё не сменили.
    stale: bool,
}

/// Ключ, который ждёт это устройство.
#[derive(Deserialize)]
struct Grant {
    server: String,
    epoch: u32,
    #[serde(rename = "box")]
    sealed: String,
    device: String,
    user: String,
}

/// Что внутри: сам ключ или он же, закрытый прежним. Прежний знают только участники.
#[derive(Serialize, Deserialize)]
struct Gift {
    epoch: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next: Option<String>,
}

fn server_place(server: &str) -> String {
    format!("server/{server}")
}

fn channel_place(channel: &str, kind: ChannelKind) -> String {
    let kind = match kind {
        ChannelKind::Text => "text",
        ChannelKind::Voice => "voice",
    };
    format!("channel/{kind}/{channel}")
}

fn grant_binding<'a>(server: &'a str, from: &'a str, to: &'a str) -> Binding<'a> {
    Binding { id: server, place: "hall", from_device: from, to_device: to }
}

/// Приглашение: код для базы и ключ, которого она не увидит.
fn split_invite(text: &str) -> Result<(String, Option<Hall>)> {
    let text = text.trim();
    let Some((code, key)) = text.split_once('.') else { return Ok((text.to_owned(), None)) };
    let key = URL_SAFE_NO_PAD.decode(key).ok().and_then(|key| Hall::from_bytes(&key).ok());
    let key = key.context("Приглашение повреждено: скопируйте его целиком")?;
    Ok((code.to_owned(), Some(key)))
}

impl Account {
    /// Нынешний ключ сервера.
    fn hall(&self, server: &Server) -> Option<Hall> {
        let ring = self.halls.get(&server.id).filter(|ring| ring.epoch == server.epoch)?;
        Hall::parse(&ring.key).ok()
    }

    fn bring(&mut self, hall: &Hall) {
        self.brought.push(hall.to_text());
        let extra = self.brought.len().saturating_sub(BROUGHT);
        self.brought.drain(..extra);
    }

    pub(crate) fn keep_key(&mut self, server: &str, hall: &Hall, epoch: u32) {
        let ring = self.halls.entry(server.to_owned()).or_default();
        (ring.key, ring.epoch, ring.stale) = (hall.to_text(), epoch, false);
        self.legacy.remove(server);
        self.brought.retain(|known| *known != hall.to_text());
    }

    /// Открывает названия и отбрасывает то, что база не могла узнать от участников.
    pub(crate) fn open_server(&mut self, mut server: Server) -> Server {
        let before = self.servers.iter().find(|known| known.id == server.id).cloned();
        let place = server_place(&server.id);
        if server.epoch > 0 && self.hall(&server).is_none() {
            let brought = self.brought.iter().filter_map(|key| Hall::parse(key).ok());
            let fits = |hall: &Hall| hall.open_name(&place, &server.name).is_ok();
            if let Some(hall) = brought.into_iter().find(fits) {
                self.keep_key(&server.id, &hall, server.epoch);
            }
        }
        if server.epoch == 0 && !self.halls.contains_key(&server.id) {
            self.legacy.insert(server.id.clone());
            return server;
        }
        let hall = self.hall(&server);
        let before = before.filter(|before| !is_sealed_name(&before.name));
        let open = |place: &str, name: &str| hall.as_ref()?.open_name(place, name).ok();
        server.name = open(&place, &server.name)
            .or_else(|| before.as_ref().map(|before| before.name.clone()))
            .unwrap_or_default();
        server.channels.retain_mut(|channel| {
            let known = || {
                let mut channels = before.as_ref()?.channels.iter();
                let same = channels.find(|c| c.id == channel.id && c.kind == channel.kind)?;
                Some(same.name.clone())
            };
            let name =
                open(&channel_place(&channel.id, channel.kind), &channel.name).or_else(known);
            channel.name = name.unwrap_or_default();
            !channel.name.is_empty()
        });
        // Владелец у сервера один навсегда, а сменить его могла бы только база.
        if let Some(before) = before.filter(|_| self.halls.contains_key(&server.id)) {
            server.owner = before.owner;
        }
        server
    }

    /// Сверяет пропуска устройств этого человека.
    pub(crate) fn check_passes(&mut self, user: &str, devices: &BTreeMap<String, String>) {
        for server in &self.servers {
            let Some(ring) = self.halls.get_mut(&server.id) else { continue };
            if ring.epoch != server.epoch || !server.members.iter().any(|m| m.id == user) {
                continue;
            }
            let Ok(hall) = Hall::parse(&ring.key) else { continue };
            for (device, text) in devices {
                let known = ring.admitted.get(user).is_some_and(|known| known.contains(text));
                if let Some(pass) = server.passes.get(device).filter(|_| !known)
                    && let Ok(key) = PublicKey::parse(text)
                    && hall.admits(&server.id, user, &key, pass)
                {
                    ring.admitted.entry(user.to_owned()).or_default().insert(text.clone());
                }
            }
        }
    }

    /// Список серверов сменился: забывает ушедших и сверяет пропуска остальных.
    pub(crate) fn settle_halls(&mut self) {
        let servers = &self.servers;
        let find = |id: &String| servers.iter().find(|server| server.id == *id);
        self.legacy.retain(|id| find(id).is_some());
        self.halls.retain(|id, _| find(id).is_some());
        for (id, ring) in &mut self.halls {
            let members = find(id).into_iter().flat_map(|server| &server.members);
            let members: BTreeSet<&String> = members.map(|member| &member.id).collect();
            ring.admitted.retain(|user, _| members.contains(user));
        }
        let users: BTreeSet<String> =
            servers.iter().flat_map(|s| &s.members).map(|member| member.id.clone()).collect();
        for user in users {
            let Some(person) = self.people.get(&user) else { continue };
            let all = person.devices.iter().chain(&person.strangers);
            let devices = all.map(|(device, key)| (device.clone(), key.clone())).collect();
            self.check_passes(&user, &devices);
        }
    }

    /// Доказало ли устройство, что оно участник. На сервере без ключа верить приходится базе.
    pub(crate) fn admits(&self, server: &Server, user: &str, key: &str) -> bool {
        match self.halls.get(&server.id) {
            Some(ring) => ring.admitted.get(user).is_some_and(|known| known.contains(key)),
            None => server.epoch == 0,
        }
    }

    /// Оставляет из устройств соседа по серверу те, что доказали своё участие. О знакомых решают
    /// их собственные устройства и сам человек, поэтому их это не касается.
    pub(crate) fn proven(
        &self,
        user: &str,
        mut devices: BTreeMap<String, String>,
    ) -> BTreeMap<String, String> {
        if self.people.get(user).is_some_and(|person| person.contact) {
            return devices;
        }
        let shared = self.servers.iter().filter(|s| s.members.iter().any(|m| m.id == user));
        let shared: Vec<&Server> = shared.collect();
        if !shared.is_empty() {
            devices.retain(|_, key| shared.iter().any(|server| self.admits(server, user, key)));
        }
        devices
    }

    /// Чем пригласить на сервер; пусто — ключа здесь нет, и приглашать нечем.
    pub(crate) fn invite(&self, server: &Server) -> String {
        if self.circles.contains_key(&server.id) {
            return server.invite.clone();
        }
        match self.hall(server) {
            Some(hall) => {
                format!("{}.{}", server.invite, URL_SAFE_NO_PAD.encode(hall.as_bytes()))
            }
            None if server.epoch == 0 && !self.halls.contains_key(&server.id) => {
                server.invite.clone()
            }
            None => String::new(),
        }
    }

    /// Участники, ни одно устройство которых ещё не показало пропуска.
    pub(crate) fn outside(&self, server: &Server, own: &str) -> Vec<String> {
        let Some(ring) = self.halls.get(&server.id) else { return Vec::new() };
        let members = server.members.iter().map(|member| &member.id);
        let outside = members.filter(|id| *id != own && !ring.admitted.contains_key(*id));
        outside.cloned().collect()
    }

    pub(crate) fn guard_of(&self, server: &Server) -> HallView {
        match self.hall(server) {
            Some(_) => HallView::Sealed,
            None if server.epoch == 0 && !self.halls.contains_key(&server.id) => HallView::Open,
            None => HallView::Lost,
        }
    }
}

impl Core {
    /// Забирает ключи, которые ждут это устройство. Зовут, только если какого-то не хватает.
    pub(crate) async fn fetch_grants(&self, online: &Online, servers: &[Server]) -> Result<()> {
        let lacking = self.account(online, |account| {
            servers.iter().any(|server| {
                server.epoch > 0
                    && account.halls.get(&server.id).is_none_or(|ring| ring.epoch < server.epoch)
            })
        });
        let Some(own) = online.device().filter(|_| lacking) else { return Ok(()) };
        let grants: Vec<Grant> =
            online.client()?.call("my_grants", json!({ "p_device": own })).await?;
        for grant in grants {
            let Some(server) = servers.iter().find(|known| known.id == grant.server) else {
                continue;
            };
            if let Err(error) = self.take_grant(online, &own, server, grant).await {
                tracing::info!("ключ сервера: {error:#}");
            }
        }
        Ok(())
    }

    async fn take_grant(
        &self,
        online: &Online,
        own: &str,
        server: &Server,
        grant: Grant,
    ) -> Result<()> {
        let mine = grant.user == online.user;
        let (ring, legacy, owner) = self.account(online, |account| {
            let known = account.servers.iter().find(|known| known.id == server.id);
            let owner = known.map_or(&server.owner, |known| &known.owner).clone();
            (account.halls.get(&server.id).cloned(), account.legacy.contains(&server.id), owner)
        });
        if ring.as_ref().is_some_and(|ring| ring.epoch >= grant.epoch) {
            return Ok(());
        }
        if !mine && grant.user != owner {
            bail!("ключ прислал не владелец сервера");
        }
        let key = self.key(online, &grant.user, &grant.device).await;
        let key = key.context("отправитель ключа неизвестен")?;
        let binding = grant_binding(&server.id, &grant.device, own);
        let gift: Gift =
            serde_json::from_slice(&online.identity.open(&key, binding, &grant.sealed)?)?;
        if gift.epoch != grant.epoch {
            bail!("номер ключа подменили");
        }
        let hall = match (gift.next, gift.key, ring) {
            (Some(next), _, Some(ring)) => Hall::parse(&ring.key)?.open_next(&server.id, &next)?,
            // Готовый ключ годится от своего устройства. От владельца — только самый первый: потом
            // базе хватило бы подставить устройство ему, чтобы подменить ключ всем.
            (_, Some(key), ring) if mine || ring.is_none() && legacy => Hall::parse(&key)?,
            _ => bail!("новый ключ не закрыт прежним"),
        };
        self.change_account(online, |account| account.keep_key(&server.id, &hall, gift.epoch))
    }

    /// Показывает участникам свой пропуск и делится ключами с другими своими устройствами.
    pub(crate) async fn show_passes(&self, online: &Online) -> Result<()> {
        let Some(own) = online.device() else { return Ok(()) };
        let others = self.own_others(online);
        let (mut passes, mut gifts) = (Vec::new(), Vec::new());
        self.account(online, |account| {
            for server in &account.servers {
                let Some(hall) = account.hall(server) else { continue };
                let place = (server.id.clone(), server.epoch);
                let shown = |device: &String, key: &PublicKey| {
                    let pass = server.passes.get(device);
                    pass.is_some_and(|pass| hall.admits(&server.id, &online.user, key, pass))
                };
                if !shown(&own, &online.identity.public) {
                    let pass = hall.pass(&server.id, &online.user, &online.identity.public);
                    passes.push((place.clone(), pass));
                }
                for (device, key) in others.iter().filter(|(device, key)| !shown(device, key)) {
                    gifts.push((place.clone(), hall.to_text(), device.clone(), key.clone()));
                }
            }
        });
        let client = online.client()?;
        // Сервер мог и не принять пропуск, а новость о переменах позовёт сюда снова: второй раз за
        // один сеанс то же самое не посылаем.
        let first = |place: &(String, u32), device: &str| {
            online.passes.lock().insert((place.0.clone(), place.1, device.to_owned()))
        };
        for (place, pass) in passes.into_iter().filter(|(place, _)| first(place, &own)) {
            let (server, epoch) = place;
            let arguments =
                json!({ "p_server": server, "p_device": own, "p_epoch": epoch, "p_pass": pass });
            client.call::<()>("show_pass", arguments).await?;
        }
        for ((server, epoch), hall, device, key) in gifts {
            if !first(&(server.clone(), epoch), &device) {
                continue;
            }
            let gift = Gift { epoch, key: Some(hall), next: None };
            let binding = grant_binding(&server, &own, &device);
            let sealed = online.identity.seal(&key, binding, &serde_json::to_vec(&gift)?)?;
            let arguments = json!({
                "p_server": server, "p_from": own, "p_to": device, "p_epoch": epoch, "p_box": sealed,
            });
            client.call::<()>("grant_server", arguments).await?;
        }
        Ok(())
    }

    fn known_server(&self, online: &Online, server: &str) -> Result<Server> {
        let known = |account: &Account| account.servers.iter().find(|s| s.id == server).cloned();
        self.account(online, known).context("Этого сервера больше нет")
    }

    /// Закрывает название ключом сервера, если он есть.
    pub(crate) fn closed_name(
        &self,
        online: &Online,
        server: &str,
        channel: Option<(&str, ChannelKind)>,
        name: &str,
    ) -> Result<String> {
        let known = self.known_server(online, server)?;
        let (hall, guard) =
            self.account(online, |account| (account.hall(&known), account.guard_of(&known)));
        let place =
            channel.map_or_else(|| server_place(server), |(id, kind)| channel_place(id, kind));
        match (hall, guard) {
            (Some(hall), _) => hall.seal_name(&place, name),
            (None, HallView::Open) => Ok(name.to_owned()),
            _ => bail!("На этом устройстве нет ключа сервера"),
        }
    }

    /// Новый сервер закрыт с самого начала.
    pub(crate) async fn found_server(
        self: &Arc<Self>,
        base: &str,
        name: &str,
        channels: [(&str, ChannelKind); 2],
    ) -> Result<String> {
        let online = self.online(base)?;
        let hall = Hall::generate()?;
        let server = Uuid::new_v4().to_string();
        let channels = channels.map(|(name, kind)| {
            let id = Uuid::new_v4().to_string();
            let name = hall.seal_name(&channel_place(&id, kind), name)?;
            anyhow::Ok(json!({ "id": id, "name": name, "kind": kind }))
        });
        let channels = channels.into_iter().collect::<Result<Vec<_>>>()?;
        let name = hall.seal_name(&server_place(&server), name)?;
        // Ключ запоминаем раньше, чем закроем им что-нибудь.
        self.change_account(&online, |account| account.bring(&hall))?;
        let arguments = json!({ "p_name": name, "p_server": server, "p_channels": channels });
        self.act(base, "create_server", arguments).await
    }

    pub(crate) async fn enter_server(self: &Arc<Self>, base: &str, invite: &str) -> Result<String> {
        let online = self.online(base)?;
        let (code, hall) = split_invite(invite)?;
        if let Some(hall) = &hall {
            self.change_account(&online, |account| account.bring(hall))?;
        }
        let server: String = self.act(base, "join_server", json!({ "p_invite": code })).await?;
        let guard = self.known_server(&online, &server);
        let guard = guard.map(|known| self.account(&online, |account| account.guard_of(&known)));
        match guard {
            Ok(HallView::Sealed) => Ok(server),
            Ok(HallView::Open) if hall.is_none() => Ok(server),
            // Связь моргнула: список придёт позже, и ключ его дождётся.
            Err(_) => Ok(server),
            _ if hall.is_none() => {
                bail!(
                    "В этом приглашении нет ключа сервера. Попросите новое, скопированное целиком"
                )
            }
            _ => bail!("Ключ из приглашения не подходит к серверу: базе здесь верить нельзя"),
        }
    }

    /// Выпускает новый ключ сервера: первый, взамен потерянного или после исключения участника.
    pub async fn rekey_server(self: &Arc<Self>, base: &str, server: &str) -> Result<()> {
        let online = self.online(base)?;
        let known = self.known_server(&online, server)?;
        if known.owner != online.user {
            bail!("Это может только владелец сервера");
        }
        let own = online.device().context("Нет связи с сервером")?;
        let members: Vec<String> = known.members.iter().map(|member| member.id.clone()).collect();
        self.learn(&online, &members, true).await?;
        let old = self.account(&online, |account| account.hall(&known));
        let (hall, epoch) = (Hall::generate()?, known.epoch + 1);
        let next = old.as_ref().map(|old| old.seal_next(server, &hall)).transpose()?;
        let heirs: Vec<(String, String, String)> = self.account(&online, |account| {
            let people = members.iter().filter_map(|id| Some((id, account.people.get(id)?)));
            let devices = people.flat_map(|(user, person)| {
                person.devices.iter().map(move |(device, key)| (user, device, key))
            });
            // Кто пропуска не показал, того могла вписать и база.
            let proven = devices.filter(|(user, device, key)| {
                **device != own
                    && (**user == online.user || old.is_none() || account.admits(&known, user, key))
            });
            proven.map(|(u, d, k)| (u.clone(), d.clone(), k.clone())).collect()
        });
        let mut grants = Vec::new();
        for (user, device, key) in heirs {
            let whole = user == online.user || next.is_none();
            let key_text = whole.then(|| hall.to_text());
            let gift = Gift { epoch, key: key_text, next: next.clone().filter(|_| !whole) };
            let binding = grant_binding(server, &own, &device);
            let key = PublicKey::parse(&key)?;
            let sealed = online.identity.seal(&key, binding, &serde_json::to_vec(&gift)?)?;
            grants.push(json!({ "device": device, "box": sealed }));
        }
        let title = Some(known.name.as_str()).filter(|name| !name.is_empty());
        let title = hall.seal_name(&server_place(server), title.unwrap_or("Сервер"))?;
        let mut channels = BTreeMap::new();
        for Channel { id, name, kind } in &known.channels {
            channels.insert(id.clone(), hall.seal_name(&channel_place(id, *kind), name)?);
        }
        self.change_account(&online, |account| account.bring(&hall))?;
        let arguments = json!({
            "p_server": server, "p_device": own, "p_epoch": epoch, "p_name": title,
            "p_channels": channels, "p_grants": grants,
        });
        self.act(base, "rekey_server", arguments).await
    }

    /// Прежний ключ знает тот, кому больше нельзя: его пора сменить.
    pub(crate) fn mark_stale(&self, online: &Online, server: &str, stale: bool) -> Result<()> {
        self.change_account(online, |account| {
            if let Some(ring) = account.halls.get_mut(server) {
                ring.stale = stale;
            }
        })
    }

    /// Меняет ключи, которые не успели сменить раньше.
    pub(crate) async fn renew_stale(self: &Arc<Self>, online: &Online) {
        let stale: Vec<String> = self.account(online, |account| {
            let mine = account.servers.iter().filter(|server| server.owner == online.user);
            let stale = mine.filter(|s| account.halls.get(&s.id).is_some_and(|ring| ring.stale));
            stale.map(|server| server.id.clone()).collect()
        });
        for server in stale {
            if let Err(error) = self.rekey_server(&online.base, &server).await {
                tracing::info!("ключ сервера: {}", p2c_net::explain(&error));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use p2c_crypto::Identity;

    use super::*;
    use crate::store::Person;

    fn server(epoch: u32, name: String, channels: Vec<Channel>) -> Server {
        let people = ["owner", "anna", "eve"].map(|id| Profile { id: id.into(), ..<_>::default() });
        Server {
            id: "s".into(),
            name,
            owner: "owner".into(),
            invite: "abc".into(),
            face: None,
            room: None,
            epoch,
            passes: BTreeMap::new(),
            channels,
            members: people.to_vec(),
        }
    }

    fn sealed(hall: &Hall, epoch: u32) -> Server {
        let id = "c".to_owned();
        let name = hall.seal_name(&channel_place(&id, ChannelKind::Text), "общий").unwrap();
        let channels = vec![Channel { id, name, kind: ChannelKind::Text }];
        server(epoch, hall.seal_name(&server_place("s"), "Дом").unwrap(), channels)
    }

    #[test]
    fn the_base_cannot_rename_a_sealed_server_or_add_people_to_it() {
        let hall = Hall::generate().unwrap();
        let mut account = Account::default();
        account.bring(&hall);
        let mut home = account.open_server(sealed(&hall, 1));
        assert_eq!((home.name.as_str(), home.channels[0].name.as_str()), ("Дом", "общий"));

        let [anna, eve] = [(); 2].map(|()| Identity::generate().unwrap().public);
        home.passes.insert("a1".into(), hall.pass("s", "anna", &anna));
        home.passes.insert("e1".into(), hall.pass("s", "anna", &anna));
        account.servers = vec![home];
        let device = |id: &str, key: &PublicKey| BTreeMap::from([(id.to_owned(), key.to_text())]);
        account.check_passes("anna", &device("a1", &anna));
        account.check_passes("eve", &device("e1", &eve));
        assert_eq!(account.proven("anna", device("a1", &anna)).len(), 1);
        assert!(account.proven("eve", device("e1", &eve)).is_empty());
        // Знакомого проверяют иначе.
        let friend = Person { contact: true, ..Person::default() };
        account.people.insert("eve".into(), friend);
        assert_eq!(account.proven("eve", device("e1", &eve)).len(), 1);

        // Имена, владельца, каналы и сам ключ база подменить не может.
        let fake =
            Channel { id: "x".into(), name: "ловушка".into(), kind: ChannelKind::Text };
        let mut forged = server(0, "Чужой".into(), vec![fake]);
        forged.owner = "eve".into();
        let kept = account.open_server(forged);
        assert_eq!((kept.name.as_str(), kept.owner.as_str()), ("Дом", "owner"));
        assert!(kept.channels.is_empty());
        assert_eq!(account.guard_of(&kept), HallView::Lost);
        assert!(account.invite(&kept).is_empty());
    }

    #[test]
    fn a_server_without_a_key_works_as_before() {
        let mut account = Account::default();
        let channel =
            Channel { id: "c".into(), name: "общий".into(), kind: ChannelKind::Text };
        let home = account.open_server(server(0, "Дом".into(), vec![channel]));
        account.servers = vec![home.clone()];
        assert_eq!((home.name.as_str(), home.channels.len()), ("Дом", 1));
        assert!(account.admits(&home, "anna", "любой"));
        assert_eq!(
            (account.guard_of(&home), account.invite(&home)),
            (HallView::Open, "abc".into())
        );
        // Ключ появился, а сюда ещё не дошёл: названия остаются прежними, а верить уже некому.
        let hall = Hall::generate().unwrap();
        let later = account.open_server(sealed(&hall, 1));
        assert_eq!((later.name.as_str(), later.channels.len()), ("Дом", 1));
        assert!(!account.admits(&later, "anna", "любой"));
    }

    #[test]
    fn leaving_takes_the_trust_away() {
        let hall = Hall::generate().unwrap();
        let mut account = Account::default();
        account.bring(&hall);
        let mut home = account.open_server(sealed(&hall, 1));
        let anna = Identity::generate().unwrap().public;
        home.passes.insert("a1".into(), hall.pass("s", "anna", &anna));
        let devices = BTreeMap::from([("a1".to_owned(), anna.to_text())]);
        account.people.insert("anna".into(), Person { devices, ..Person::default() });
        account.servers = vec![home.clone()];
        account.settle_halls();
        assert!(account.admits(&home, "anna", &anna.to_text()));
        // Ключ сменили: пока она не вернулась в сеть, ей всё ещё верят.
        let next = Hall::generate().unwrap();
        account.bring(&next);
        account.servers = vec![account.open_server(sealed(&next, 2))];
        account.settle_halls();
        assert!(account.admits(&home, "anna", &anna.to_text()));
        // Исключили, а база вписала её обратно с прежним пропуском.
        let mut without = account.servers[0].clone();
        without.members.retain(|member| member.id != "anna");
        account.servers = vec![without];
        account.settle_halls();
        account.servers = vec![Server { passes: home.passes.clone(), ..sealed(&next, 2) }];
        account.settle_halls();
        assert!(!account.admits(&home, "anna", &anna.to_text()));
    }

    #[test]
    fn invites_carry_the_key() {
        let hall = Hall::generate().unwrap();
        let mut account = Account::default();
        account.bring(&hall);
        let home = account.open_server(sealed(&hall, 1));
        let (code, key) = split_invite(&format!(" {}\n", account.invite(&home))).unwrap();
        assert_eq!((code.as_str(), key.unwrap().to_text()), ("abc", hall.to_text()));
        assert!(split_invite("abc").unwrap().1.is_none());
        assert!(split_invite("abc.обрывок").is_err());
    }
}
