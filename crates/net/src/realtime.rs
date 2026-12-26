//! Постоянная связь с сервером: письма, сигналы и присутствие.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{Connector, connect_async_tls_with_config};

use crate::{Client, TLS};

const HEARTBEAT: Duration = Duration::from_secs(20);
/// Сколько ждать ответа, если есть повод думать, что связи уже нет.
const DOUBT: Duration = Duration::from_secs(4);
/// Как часто отдавать серверу свежий пропуск.
const TOKEN_CHECK: Duration = Duration::from_secs(60);
const REJOIN: Duration = Duration::from_secs(5);
const LAST_REJOIN: Duration = Duration::from_secs(60);
/// Если за это время нас самих не видно среди присутствующих, отметка пропала.
const UNSEEN: Duration = Duration::from_secs(30);
/// Дольше этого возвращение на людный канал не растягиваем.
const LONGEST_HOLD: Duration = Duration::from_secs(30);
/// Сервер принимает пять отметок о присутствии за 30 секунд. Одну держим про запас.
const TRACKS: usize = 4;
const TRACK_WINDOW: Duration = Duration::from_secs(31);

/// Кто сейчас на канале: ключ и то, что он о себе сообщил.
pub type Presence = BTreeMap<String, Value>;

#[derive(Debug)]
pub enum News {
    /// Связь установлена, и канал готов: то, что пришло без нас, пора забрать.
    Ready {
        topic: String,
    },
    Lost,
    Event {
        topic: String,
        event: String,
        payload: Value,
    },
    Presence {
        topic: String,
        people: Presence,
    },
}

enum Order {
    Join { topic: String, key: Option<String> },
    Leave(String),
    Track { topic: String, state: Value, urgent: bool },
    Reconnect,
    Check,
}

/// Связь живёт, пока жив этот объект, и сама восстанавливается после обрывов.
pub struct Realtime(mpsc::UnboundedSender<Order>);

impl Realtime {
    pub fn start(client: Arc<Client>, news: mpsc::UnboundedSender<News>) -> Self {
        let (orders, inbox) = mpsc::unbounded_channel();
        tokio::spawn(Worker { client, news, inbox, topics: HashMap::new(), next: 0 }.run());
        Self(orders)
    }

    /// `key` — под каким именем отмечаться в списке присутствующих.
    pub fn join(&self, topic: String, key: Option<String>) {
        let _ = self.0.send(Order::Join { topic, key });
    }

    pub fn leave(&self, topic: String) {
        let _ = self.0.send(Order::Leave(topic));
    }

    /// Что сообщить о себе на канале. Частые перемены сливаются в последнюю.
    /// `urgent` — сказать сразу, даже если на канале сейчас толпа.
    pub fn track(&self, topic: String, state: Value, urgent: bool) {
        let _ = self.0.send(Order::Track { topic, state, urgent });
    }

    /// Жива ли связь: спрашивает сервер и, если он молчит, соединяется заново.
    pub fn check(&self) {
        let _ = self.0.send(Order::Check);
    }

    /// Сменилась сеть: не ждать, пока обрыв заметят по молчанию.
    pub fn reconnect(&self) {
        let _ = self.0.send(Order::Reconnect);
    }
}

/// Кто пришёл и кто ушёл.
type Change = (Map<String, Value>, Map<String, Value>);

#[derive(Default)]
struct Topic {
    key: Option<String>,
    /// Номер входа; пусто — на канале нас нет.
    joined: Option<String>,
    ready: bool,
    retry: Option<Instant>,
    state: Option<Value>,
    /// Состояние изменилось, а сервер о нём ещё не знает.
    untold: bool,
    urgent: bool,
    /// Раньше этого не отмечаемся: после общего обрыва все возвращаются разом, а каждую отметку
    /// сервер рассылает каждому.
    hold: Option<Instant>,
    /// Сколько раз подряд сервер закрывал канал и когда он открылся.
    refused: u32,
    opened: Option<Instant>,
    told: VecDeque<Instant>,
    /// Люди и их отметки: ключ → номер отметки → содержание.
    people: BTreeMap<String, BTreeMap<String, Value>>,
    /// Перемены, которые обогнали полный список: их черёд после него. Пусто — список уже был.
    early: Option<Vec<Change>>,
}

impl Topic {
    fn lost(&mut self) {
        // Второй обрыв подряд может застать список пустым: помним, сколько людей было.
        if !self.people.is_empty() {
            self.hold = Some(Instant::now() + spread(crowd(self.people.len())));
        }
        self.joined = None;
        self.ready = false;
        self.retry = None;
        self.untold = self.state.is_some();
        self.told.clear();
        self.people.clear();
        self.early = Some(Vec::new());
    }

    /// Сервер закрыл канал: возможно, перегружен, и каждый раз возвращаемся всё позже и вразнобой.
    fn refused(&mut self, now: Instant) {
        if self.opened.take().is_some_and(|at| now.duration_since(at) > LAST_REJOIN) {
            self.refused = 0;
        }
        let pause = (REJOIN * 2_u32.pow(self.refused.min(6))).min(LAST_REJOIN);
        self.refused += 1;
        self.lost();
        self.retry = Some(now + pause + spread(pause));
    }

    /// Полный список: он приходит после входа на канал.
    fn listed(&mut self, all: &Map<String, Value>) {
        self.people.clear();
        self.merge(all, &Map::new());
        for (joins, leaves) in self.early.take().unwrap_or_default() {
            self.merge(&joins, &leaves);
        }
    }

    fn changed(&mut self, joins: Map<String, Value>, leaves: Map<String, Value>) {
        self.merge(&joins, &leaves);
        if let Some(early) = &mut self.early {
            early.push((joins, leaves));
        }
    }

    /// Когда можно отметиться снова.
    fn next_track(&mut self, now: Instant) -> Option<Instant> {
        if !self.ready {
            return None;
        }
        let due = if self.untold {
            self.hold.filter(|_| !self.urgent).map_or(now, |hold| hold.max(now))
        } else {
            let listed = self.early.is_none();
            let key = self.key.as_ref().filter(|_| listed && self.state.is_some())?;
            if self.people.contains_key(key) {
                return None;
            }
            (*self.told.back()? + UNSEEN).max(now)
        };
        while self.told.front().is_some_and(|at| now.duration_since(*at) >= TRACK_WINDOW) {
            self.told.pop_front();
        }
        let free = if self.told.len() < TRACKS { now } else { self.told[0] + TRACK_WINDOW };
        Some(due.max(free))
    }

    fn merge(&mut self, joins: &Map<String, Value>, leaves: &Map<String, Value>) {
        for (key, group) in joins {
            for meta in group["metas"].as_array().into_iter().flatten() {
                let known = self.people.entry(key.clone()).or_default();
                if let Some(previous) = meta["phx_ref_prev"].as_str() {
                    known.remove(previous);
                }
                known.insert(meta["phx_ref"].as_str().unwrap_or_default().into(), meta.clone());
            }
        }
        for (key, group) in leaves {
            let Some(known) = self.people.get_mut(key) else { continue };
            for meta in group["metas"].as_array().into_iter().flatten() {
                known.remove(meta["phx_ref"].as_str().unwrap_or_default());
            }
            if known.is_empty() {
                self.people.remove(key);
            }
        }
    }

    fn presence(&self) -> Presence {
        let last = |metas: &BTreeMap<String, Value>| metas.values().next_back().cloned();
        self.people.iter().filter_map(|(key, metas)| Some((key.clone(), last(metas)?))).collect()
    }
}

/// За сколько вернуться всем, кто был на канале. Отметка каждого уходит каждому, а бесплатный
/// сервер передаёт сто сообщений в секунду.
fn crowd(people: usize) -> Duration {
    Duration::from_millis((people * people * 10) as u64).min(LONGEST_HOLD)
}

/// Случайная доля срока, чтобы устройства не делали одно и то же в один миг.
fn spread(limit: Duration) -> Duration {
    let roll = RandomState::new().build_hasher().finish() % 1000;
    limit.mul_f64(roll as f64 / 1000.0)
}

fn heartbeat(number: &str) -> Message {
    let beat = json!({ "topic": "phoenix", "event": "heartbeat", "ref": number, "payload": {} });
    Message::text(beat.to_string())
}

struct Worker {
    client: Arc<Client>,
    news: mpsc::UnboundedSender<News>,
    inbox: mpsc::UnboundedReceiver<Order>,
    topics: HashMap<String, Topic>,
    next: u64,
}

impl Worker {
    async fn run(mut self) {
        let mut pause = Duration::from_secs(1);
        loop {
            let started = Instant::now();
            match self.session().await {
                Ok(()) => return,
                Err(error) => tracing::info!("связь с сервером: {}", crate::explain(&error)),
            }
            self.topics.values_mut().for_each(Topic::lost);
            if self.news.send(News::Lost).is_err() {
                return;
            }
            // Держалась долго — значит, это разовый обрыв, а не беда с сервером.
            if started.elapsed() > Duration::from_secs(60) {
                pause = Duration::from_secs(1);
            }
            let resume = Instant::now() + pause + spread(pause);
            pause = (pause * 2).min(Duration::from_secs(30));
            loop {
                tokio::select! {
                    () = sleep_until(resume) => break,
                    order = self.inbox.recv() => match order {
                        None => return,
                        Some(Order::Reconnect) => break,
                        Some(order) => drop(self.remember(order)),
                    },
                }
            }
        }
    }

    /// Запоминает желаемое; возвращает канал, с которого надо выйти.
    fn remember(&mut self, order: Order) -> Option<(String, String)> {
        match order {
            Order::Join { topic, key } => {
                let fresh = || Topic { early: Some(Vec::new()), ..Topic::default() };
                self.topics.entry(topic).or_insert_with(fresh).key = key;
            }
            Order::Track { topic, state, urgent } => {
                if let Some(topic) = self.topics.get_mut(&topic) {
                    topic.urgent = urgent;
                    if topic.state.as_ref() != Some(&state) {
                        topic.state = Some(state);
                        topic.untold = true;
                    }
                }
            }
            Order::Leave(topic) => {
                let joined = self.topics.remove(&topic).and_then(|known| known.joined);
                return joined.map(|joined| (topic, joined));
            }
            Order::Reconnect | Order::Check => {}
        }
        None
    }

    fn number(&mut self) -> String {
        self.next += 1;
        self.next.to_string()
    }

    /// Одно соединение от начала до обрыва. `Ok` — приложению связь больше не нужна.
    async fn session(&mut self) -> Result<()> {
        let mut token = self.client.token().await?;
        let server = self.client.server();
        let address = format!(
            "{}/realtime/v1/websocket?apikey={}&vsn=1.0.0",
            server.url.replacen("http", "ws", 1),
            server.key,
        );
        let connector = match server.url.starts_with("https://") {
            true => Connector::Rustls(TLS.clone()),
            false => Connector::Plain,
        };
        let connecting = connect_async_tls_with_config(address, None, true, Some(connector));
        let connected = tokio::time::timeout(Duration::from_secs(15), connecting).await;
        // Текст ошибки библиотеки может содержать адрес с ключом.
        let (socket, _) = connected
            .context("сервер не ответил")?
            .map_err(|error| anyhow::anyhow!("не соединиться: {}", kind(&error)))?;
        let (mut out, mut incoming) = socket.split();

        let mut beat = tokio::time::interval(HEARTBEAT);
        beat.tick().await;
        let mut check = tokio::time::interval(TOKEN_CHECK);
        check.tick().await;
        let mut unanswered: Option<String> = None;
        // Когда терпение кончится, если сомневаемся, что связь жива.
        let mut doubt: Option<Instant> = None;

        loop {
            let now = Instant::now();
            // Сначала сообщаем всё, что накопилось.
            let mut say = Vec::new();
            let names: Vec<String> = self.topics.keys().cloned().collect();
            let mut wake = now + Duration::from_secs(3600);
            for name in names {
                let number = self.number();
                let Some(topic) = self.topics.get_mut(&name) else { continue };
                if topic.joined.is_none() {
                    match topic.retry {
                        Some(at) if at > now => {
                            wake = wake.min(at);
                            continue;
                        }
                        _ => {}
                    }
                    topic.joined = Some(number.clone());
                    let presence = json!({
                        "enabled": topic.key.is_some(), "key": topic.key.clone().unwrap_or_default(),
                    });
                    let config = json!({
                        "private": true, "presence": presence, "postgres_changes": [],
                        "broadcast": { "ack": false, "self": false },
                    });
                    say.push(json!({
                        "topic": format!("realtime:{name}"), "event": "phx_join", "ref": number,
                        "join_ref": number, "payload": { "config": config, "access_token": token },
                    }));
                }
                match topic.next_track(now) {
                    Some(at) if at <= now => {
                        (topic.untold, topic.hold) = (false, None);
                        topic.told.push_back(now);
                        say.push(json!({
                            "topic": format!("realtime:{name}"), "event": "presence",
                            "ref": number, "join_ref": topic.joined,
                            "payload": { "type": "presence", "event": "track", "payload": topic.state },
                        }));
                    }
                    Some(at) => wake = wake.min(at),
                    None => {}
                }
            }
            for message in say {
                out.send(Message::text(message.to_string())).await.map_err(hidden)?;
            }

            let limit = doubt.unwrap_or(now + Duration::from_secs(3600));
            tokio::select! {
                () = sleep_until(wake) => {}
                () = sleep_until(limit) => bail!("сервер не отозвался"),
                order = self.inbox.recv() => {
                    let Some(order) = order else {
                        let _ = out.send(Message::Close(None)).await;
                        return Ok(());
                    };
                    if matches!(order, Order::Reconnect) {
                        bail!("сменилась сеть");
                    }
                    if matches!(order, Order::Check) {
                        if doubt.is_none() {
                            doubt = Some(Instant::now() + DOUBT);
                            let number = self.number();
                            out.send(heartbeat(&number)).await.map_err(hidden)?;
                            unanswered = Some(number);
                        }
                        continue;
                    }
                    if let Some((topic, joined)) = self.remember(order) {
                        let leave = json!({
                            "topic": format!("realtime:{topic}"), "event": "phx_leave",
                            "ref": self.number(), "join_ref": joined, "payload": {},
                        });
                        out.send(Message::text(leave.to_string())).await.map_err(hidden)?;
                    }
                }
                _ = beat.tick() => {
                    if unanswered.is_some() {
                        bail!("сервер замолчал");
                    }
                    let number = self.number();
                    out.send(heartbeat(&number)).await.map_err(hidden)?;
                    unanswered = Some(number);
                }
                _ = check.tick() => {
                    let fresh = self.client.token().await?;
                    if fresh != token {
                        token = fresh;
                        for (name, topic) in &self.topics {
                            let message = json!({
                                "topic": format!("realtime:{name}"), "event": "access_token",
                                "ref": null, "join_ref": topic.joined,
                                "payload": { "access_token": token },
                            });
                            out.send(Message::text(message.to_string())).await.map_err(hidden)?;
                        }
                    }
                }
                message = incoming.next() => match message.context("сервер закрыл связь")?.map_err(hidden)? {
                    Message::Text(text) => {
                        let Ok(message) = serde_json::from_str::<Value>(&text) else { continue };
                        if message["topic"] == "phoenix" {
                            if message["ref"].as_str() == unanswered.as_deref() {
                                (unanswered, doubt) = (None, None);
                            }
                            continue;
                        }
                        self.receive(message)?;
                    }
                    Message::Close(_) => bail!("сервер закрыл связь"),
                    _ => {}
                },
            }
        }
    }

    fn receive(&mut self, mut message: Value) -> Result<()> {
        let Some(name) =
            message["topic"].as_str().and_then(|topic| topic.strip_prefix("realtime:"))
        else {
            return Ok(());
        };
        let name = name.to_owned();
        let Some(topic) = self.topics.get_mut(&name) else { return Ok(()) };
        let event = message["event"].as_str().unwrap_or_default().to_owned();
        let mut payload = message["payload"].take();
        let news = match event.as_str() {
            "phx_reply" => {
                if message["ref"].as_str() != topic.joined.as_deref() || topic.ready {
                    return Ok(());
                }
                if payload["status"] == "ok" {
                    (topic.ready, topic.opened) = (true, Some(Instant::now()));
                    News::Ready { topic: name }
                } else {
                    // Причина бывает и временной: например, перегрузка.
                    tracing::warn!("канал не открылся: {}", payload["response"]["reason"]);
                    topic.refused(Instant::now());
                    return Ok(());
                }
            }
            "phx_error" | "phx_close" => {
                topic.refused(Instant::now());
                News::Presence { topic: name, people: Presence::new() }
            }
            "broadcast" => News::Event {
                event: payload["event"].as_str().unwrap_or_default().to_owned(),
                payload: payload["payload"].take(),
                topic: name,
            },
            "presence_state" => {
                topic.listed(payload.as_object().unwrap_or(&Map::new()));
                News::Presence { topic: name, people: topic.presence() }
            }
            "presence_diff" => {
                let empty = Map::new();
                let part = |name: &str| payload[name].as_object().unwrap_or(&empty).clone();
                topic.changed(part("joins"), part("leaves"));
                News::Presence { topic: name, people: topic.presence() }
            }
            _ => return Ok(()),
        };
        self.news.send(news).context("приложение закрывается")
    }
}

/// Ошибка без подробностей: в них бывает адрес, а в адресе — ключ сервера.
fn hidden(error: tokio_tungstenite::tungstenite::Error) -> anyhow::Error {
    anyhow::anyhow!("связь оборвалась: {}", kind(&error))
}

pub(crate) fn kind(error: &tokio_tungstenite::tungstenite::Error) -> String {
    use tokio_tungstenite::tungstenite::Error;
    match error {
        Error::Io(error) => format!("сеть, {:?}", error.kind()),
        Error::Tls(_) => "TLS".into(),
        Error::Http(answer) => format!("ответ {}", answer.status()),
        Error::ConnectionClosed | Error::AlreadyClosed => "закрыта".into(),
        _ => "ошибка протокола".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metas(list: &[(&str, &str, Option<&str>)]) -> Map<String, Value> {
        let mut map = Map::new();
        for (key, number, previous) in list {
            let meta = json!({ "phx_ref": number, "phx_ref_prev": previous, "n": number });
            map.insert((*key).into(), json!({ "metas": [meta] }));
        }
        map
    }

    #[test]
    fn presence_follows_joins_updates_and_leaves() {
        let mut topic = Topic::default();
        topic.merge(&metas(&[("a", "1", None), ("b", "2", None)]), &Map::new());
        assert_eq!(topic.presence().len(), 2);
        // Перемена приходит сразу как вход с новой отметкой и выход со старой.
        topic.merge(&metas(&[("a", "3", Some("1"))]), &metas(&[("a", "1", None)]));
        assert_eq!(topic.presence()["a"]["n"], "3");
        topic.merge(&Map::new(), &metas(&[("a", "3", None)]));
        assert_eq!(topic.presence().keys().collect::<Vec<_>>(), ["b"]);
    }

    #[test]
    fn a_change_that_overtook_the_list_is_not_lost() {
        let mut topic = Topic { early: Some(Vec::new()), ..Topic::default() };
        topic.changed(metas(&[("late", "3", None)]), Map::new());
        topic.changed(Map::new(), metas(&[("gone", "2", None)]));
        assert_eq!(topic.presence().len(), 1);
        topic.listed(&metas(&[("a", "1", None), ("gone", "2", None)]));
        assert_eq!(topic.presence().keys().collect::<Vec<_>>(), ["a", "late"]);
        // Следующий полный список уже окончательный.
        topic.changed(Map::new(), metas(&[("late", "3", None)]));
        topic.listed(&metas(&[("a", "1", None)]));
        assert_eq!(topic.presence().keys().collect::<Vec<_>>(), ["a"]);
    }

    #[test]
    fn marks_do_not_exceed_the_server_limit() {
        let mut topic = Topic { ready: true, untold: true, ..Topic::default() };
        let start = Instant::now();
        for step in 0..TRACKS {
            let now = start + Duration::from_secs(step as u64);
            assert_eq!(topic.next_track(now), Some(now));
            topic.told.push_back(now);
        }
        let now = start + Duration::from_secs(10);
        assert_eq!(topic.next_track(now), Some(start + TRACK_WINDOW));
        let later = start + TRACK_WINDOW;
        assert_eq!(topic.next_track(later), Some(later));
    }

    #[test]
    fn a_lost_mark_is_repeated_until_we_see_ourselves() {
        let start = Instant::now();
        let mut topic = Topic {
            key: Some("me".into()),
            state: Some(json!({})),
            ready: true,
            told: VecDeque::from([start]),
            ..Topic::default()
        };
        assert_eq!(topic.next_track(start), Some(start + UNSEEN));
        let late = start + TRACK_WINDOW * 3;
        assert_eq!(topic.next_track(late), Some(late));
        topic.told.push_back(late);
        topic.merge(&metas(&[("me", "1", None)]), &Map::new());
        assert_eq!(topic.next_track(late), None);
    }

    #[test]
    fn a_crowd_does_not_return_in_one_moment() {
        assert!(crowd(5) < Duration::from_millis(300), "маленький сервер ждать не должен");
        assert_eq!(crowd(100), LONGEST_HOLD);
        let now = Instant::now();
        let hold = now + Duration::from_secs(20);
        let back = || Topic { ready: true, untold: true, hold: Some(hold), ..Topic::default() };
        assert_eq!(back().next_track(now), Some(hold));
        // Из разговора пропадать нельзя.
        assert_eq!(Topic { urgent: true, ..back() }.next_track(now), Some(now));
        let rolls: std::collections::BTreeSet<_> = (0..50).map(|_| spread(LAST_REJOIN)).collect();
        assert!(rolls.len() > 25 && rolls.iter().all(|roll| *roll < LAST_REJOIN));
    }

    #[test]
    fn a_closed_channel_is_reopened_less_and_less_often() {
        let (now, mut topic) = (Instant::now(), Topic::default());
        for pause in [5, 10, 20, 40, 60, 60] {
            topic.refused(now);
            let (pause, retry) = (Duration::from_secs(pause), topic.retry.unwrap() - now);
            assert!(retry >= pause && retry < pause * 2, "{retry:?}");
        }
        topic.opened = Some(now);
        topic.refused(now + LAST_REJOIN * 2);
        assert_eq!(topic.refused, 1);
    }
}
