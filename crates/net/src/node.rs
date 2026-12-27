//! Публичные узлы: ретрансляторы [Nostr](https://github.com/nostr-protocol/nips/blob/master/01.md).
//!
//! Узел нужен, только чтобы передать другому устройству запечатанный сигнал. Используются
//! «мимолётные» события: по стандарту узлы их не хранят, а сразу раздают тем, кто слушает.
//! Каждое событие подписано новым случайным ключом, поэтому связать их между собой по подписи
//! нельзя. Подлинность содержимого проверяет не узел, а рукопожатие в `p2c-crypto`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use k256::schnorr::SigningKey;
use parking_lot::Mutex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep_until, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{Connector, connect_async_tls_with_config};

use crate::TLS;
use crate::realtime::kind;

/// Узлы на первое время; человек может заменить их своими. Владельцы у них разные.
pub const NODES: [&str; 5] = [
    "wss://nos.lol",
    "wss://relay.primal.net",
    "wss://relay.snort.social",
    "wss://nostr.mom",
    "wss://offchain.pub",
];

/// Вид события: 20000–29999 узлы не хранят.
const KIND: u64 = 25519;
/// Метка события: узлы умеют искать по однобуквенным.
const TAG: &str = "x";
const CONNECT: Duration = Duration::from_secs(12);
/// Роутеры забывают молчащие соединения примерно через минуту.
const BEAT: u64 = 45;
const SILENCE: Duration = Duration::from_secs(15);
/// То же, если есть повод думать, что связи уже нет.
const DOUBT: Duration = Duration::from_secs(4);
const FIRST_PAUSE: Duration = Duration::from_secs(1);
const LAST_PAUSE: Duration = Duration::from_secs(120);
/// Сколько ждать, пока хоть один узел примет сигнал.
const ACCEPT: Duration = Duration::from_secs(6);
/// Столько живёт соединение с узлом друга, если через него ничего не отправляют.
const GUEST: Duration = Duration::from_secs(180);
const MAX_CONTENT: usize = 96 * 1024;
/// Меток в одном условии подписки: длинные узлы отвергают.
const TAGS: usize = 100;
/// Столько событий подряд и столько в секунду принимаем от одного узла.
const BURST: f64 = 300.0;
const RATE: f64 = 50.0;

/// Адрес узла из того, что ввёл человек или прислал друг.
pub fn node_address(text: &str) -> Result<String> {
    let text = text.trim();
    let full = if text.contains("://") { text.to_owned() } else { format!("wss://{text}") };
    let url = url::Url::parse(&full).map_err(|_| anyhow!("Адрес узла не разобрать: {text}"))?;
    let host = url.host_str().unwrap_or_default();
    let own = matches!(host, "127.0.0.1" | "localhost" | "[::1]");
    match url.scheme() {
        "wss" => {}
        // Без шифрования — только узел на этом же компьютере.
        "ws" if own => {}
        _ => bail!("Адрес узла должен начинаться с wss://"),
    }
    let plain = url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none();
    if host.is_empty() || !plain || full.len() > 200 {
        bail!("Адрес узла не подходит: {text}");
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

#[derive(Debug)]
pub enum NodeNews {
    /// Узел готов: подписка на нём действует.
    Ready,
    Lost,
    Event {
        tag: String,
        content: String,
    },
}

#[derive(Default)]
struct Node {
    ready: bool,
    /// Насколько часы узла впереди наших, в миллисекундах.
    ahead: Option<i64>,
}

enum Order {
    Publish(Arc<String>),
    Reconnect,
    Check,
}

struct Shared {
    news: mpsc::UnboundedSender<NodeNews>,
    nodes: Mutex<BTreeMap<String, Node>>,
    /// Одно и то же приносят все узлы, хватит и одного раза. Номеру события верить нельзя:
    /// узел мог бы занять чужой, поэтому сравнивается само содержимое.
    seen: Mutex<(HashSet<u64>, VecDeque<u64>)>,
    hasher: RandomState,
    /// Кто ждёт, что событие примут.
    waiting: Mutex<HashMap<String, mpsc::UnboundedSender<()>>>,
}

struct Handle {
    orders: mpsc::UnboundedSender<Order>,
    work: tokio::task::JoinHandle<()>,
}

/// Соединения со всеми узлами сразу. Живут, пока жив этот объект.
pub struct Nodes {
    shared: Arc<Shared>,
    listen: watch::Sender<Arc<Vec<String>>>,
    own: Mutex<BTreeMap<String, Handle>>,
    /// Узлы друзей, которых нет в нашем списке: соединяемся, только когда надо написать.
    guests: Mutex<BTreeMap<String, Handle>>,
}

impl Drop for Nodes {
    fn drop(&mut self) {
        let all = self.own.get_mut().values().chain(self.guests.get_mut().values());
        all.for_each(|handle| handle.work.abort());
    }
}

impl Nodes {
    /// Звать из рантайма tokio.
    pub fn start(list: &[String], news: mpsc::UnboundedSender<NodeNews>) -> Self {
        let nodes = Self {
            shared: Arc::new(Shared {
                news,
                nodes: Mutex::default(),
                seen: Mutex::default(),
                hasher: RandomState::new(),
                waiting: Mutex::default(),
            }),
            listen: watch::Sender::new(Arc::default()),
            own: Mutex::default(),
            guests: Mutex::default(),
        };
        nodes.set(list);
        nodes
    }

    /// Меняет список узлов; соединения с оставшимися не рвутся.
    pub fn set(&self, list: &[String]) {
        let mut own = self.own.lock();
        own.retain(|address, handle| {
            let keep = list.contains(address);
            if !keep {
                handle.work.abort();
                self.shared.nodes.lock().remove(address);
            }
            keep
        });
        for address in list {
            own.entry(address.clone()).or_insert_with(|| {
                self.shared.nodes.lock().insert(address.clone(), Node::default());
                self.connect(address, true)
            });
        }
    }

    fn connect(&self, address: &str, own: bool) -> Handle {
        let (orders, inbox) = mpsc::unbounded_channel();
        let worker = Worker {
            address: address.to_owned(),
            own,
            shared: self.shared.clone(),
            listen: self.listen.subscribe(),
            inbox,
            backlog: Vec::new(),
        };
        Handle { orders, work: tokio::spawn(worker.run()) }
    }

    /// Метки, события с которыми нам нужны.
    pub fn listen(&self, tags: Vec<String>) {
        self.listen.send_if_modified(|known| {
            let fresh = **known != tags;
            if fresh {
                *known = Arc::new(tags);
            }
            fresh
        });
    }

    /// Свои узлы и есть ли с ними связь.
    pub fn status(&self) -> Vec<(String, bool)> {
        let nodes = self.shared.nodes.lock();
        nodes.iter().map(|(address, node)| (address.clone(), node.ready)).collect()
    }

    pub fn is_ready(&self) -> bool {
        self.shared.nodes.lock().values().any(|node| node.ready)
    }

    /// Время в миллисекундах по часам большинства узлов: свои часы могут и врать, а узлы не
    /// принимают события из прошлого.
    pub fn now(&self) -> i64 {
        let mut ahead: Vec<i64> =
            self.shared.nodes.lock().values().filter_map(|node| node.ahead).collect();
        ahead.sort_unstable();
        let own = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        own.as_millis() as i64 + ahead.get(ahead.len() / 2).copied().unwrap_or(0)
    }

    pub fn reconnect(&self) {
        for handle in self.own.lock().values() {
            let _ = handle.orders.send(Order::Reconnect);
        }
    }

    /// Живы ли соединения: спрашивает узлы и с теми, кто молчит, соединяется заново.
    pub fn check(&self) {
        for handle in self.own.lock().values() {
            let _ = handle.orders.send(Order::Check);
        }
    }

    /// Отправляет на все свои узлы и на узлы `also`, которые слушает адресат. Успех — когда
    /// событие принял хотя бы один.
    pub async fn publish(&self, tag: &str, content: &str, also: &[String]) -> Result<()> {
        let (id, event) = sign(tag, content, self.now() / 1000)?;
        let event = Arc::new(event);
        let (accepted, mut answers) = mpsc::unbounded_channel();
        self.shared.waiting.lock().insert(id.clone(), accepted);
        {
            let order = || Order::Publish(event.clone());
            let own = self.own.lock();
            own.values().for_each(|handle| drop(handle.orders.send(order())));
            let mut guests = self.guests.lock();
            guests.retain(|_, handle| !handle.orders.is_closed());
            for address in also.iter().filter(|address| !own.contains_key(*address)).take(8) {
                let handle =
                    guests.entry(address.clone()).or_insert_with(|| self.connect(address, false));
                let _ = handle.orders.send(order());
            }
        }
        let got = timeout(ACCEPT, answers.recv()).await;
        self.shared.waiting.lock().remove(&id);
        got.ok().flatten().context("Публичные узлы недоступны")
    }
}

pub(crate) fn now_seconds() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    now.as_secs() as i64
}

/// Событие, подписанное ключом, который тут же забывается.
pub(crate) fn sign(tag: &str, content: &str, at: i64) -> Result<(String, String)> {
    let key = loop {
        // Негодное число выпадает реже, чем раз в 2^127.
        if let Ok(key) = SigningKey::from_slice(&p2c_crypto::random::<32>()?) {
            break key;
        }
    };
    let author = hex(&key.verifying_key().to_bytes());
    let tags = json!([[TAG, tag]]);
    let digest = Sha256::digest(json!([0, author, at, KIND, tags, content]).to_string());
    let signature = key
        .sign_raw(&digest, &p2c_crypto::random()?)
        .map_err(|_| anyhow!("не удалось подписать событие"))?;
    let id = hex(&digest);
    let event = json!({
        "id": id, "pubkey": author, "created_at": at, "kind": KIND, "tags": tags,
        "content": content, "sig": hex(&signature.to_bytes()),
    });
    Ok((id, json!(["EVENT", event]).to_string()))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Shared {
    fn is_fresh(&self, content: &str) -> bool {
        let mark = self.hasher.hash_one(content);
        let (known, order) = &mut *self.seen.lock();
        if !known.insert(mark) {
            return false;
        }
        order.push_back(mark);
        if order.len() > 4000
            && let Some(old) = order.pop_front()
        {
            known.remove(&old);
        }
        true
    }

    /// `true` — готовность изменилась.
    fn mark(&self, address: &str, ready: bool) -> bool {
        let mut nodes = self.nodes.lock();
        nodes
            .get_mut(address)
            .is_some_and(|node| std::mem::replace(&mut node.ready, ready) != ready)
    }
}

struct Worker {
    address: String,
    /// Узел из нашего списка: слушаем его и держим соединение.
    own: bool,
    shared: Arc<Shared>,
    listen: watch::Receiver<Arc<Vec<String>>>,
    inbox: mpsc::UnboundedReceiver<Order>,
    /// Что просили отправить, пока связи не было.
    backlog: Vec<(Instant, Arc<String>)>,
}

impl Worker {
    async fn run(mut self) {
        let mut pause = FIRST_PAUSE;
        loop {
            let started = Instant::now();
            match self.session().await {
                Ok(()) => return,
                Err(error) => tracing::info!("узел: {error:#}"),
            }
            if self.shared.mark(&self.address, false) {
                let _ = self.shared.news.send(NodeNews::Lost);
            }
            if started.elapsed() > Duration::from_secs(60) {
                pause = FIRST_PAUSE;
            }
            let resume = Instant::now() + pause;
            pause = (pause * 2).min(LAST_PAUSE);
            loop {
                tokio::select! {
                    () = sleep_until(resume) => break,
                    order = self.inbox.recv() => match order {
                        None => return,
                        Some(Order::Reconnect) => {
                            pause = FIRST_PAUSE;
                            break;
                        }
                        Some(Order::Check) => {}
                        Some(Order::Publish(event)) => self.keep(event),
                    },
                }
            }
            if !self.own && self.backlog.is_empty() {
                return;
            }
        }
    }

    fn keep(&mut self, event: Arc<String>) {
        self.backlog.retain(|(at, _)| at.elapsed() < ACCEPT);
        if self.backlog.len() < 64 {
            self.backlog.push((Instant::now(), event));
        }
    }

    /// Одно соединение. `Ok` — оно больше не нужно.
    async fn session(&mut self) -> Result<()> {
        let connector = match self.address.starts_with("wss://") {
            true => Connector::Rustls(TLS.clone()),
            false => Connector::Plain,
        };
        let limits = WebSocketConfig::default()
            .max_message_size(Some(2 * MAX_CONTENT))
            .max_frame_size(Some(2 * MAX_CONTENT));
        let connecting =
            connect_async_tls_with_config(&self.address, Some(limits), true, Some(connector));
        let (socket, answer) = timeout(CONNECT, connecting)
            .await
            .context("не ответил")?
            .map_err(|error| anyhow!("не соединиться: {}", kind(&error)))?;
        let date = answer.headers().get("date").and_then(|date| date.to_str().ok());
        if let Some(date) = date.and_then(|date| httpdate::parse_http_date(date).ok()) {
            let ahead = match date.duration_since(SystemTime::now()) {
                Ok(ahead) => ahead.as_millis() as i64,
                Err(behind) => -(behind.duration().as_millis() as i64),
            };
            if let Some(node) = self.shared.nodes.lock().get_mut(&self.address) {
                node.ahead = Some(ahead);
            }
        }
        let (mut out, mut incoming) = socket.split();
        let broken = |error| anyhow!("связь оборвалась: {}", kind(&error));

        // Номер подписки случайный: по нему узел не должен узнавать нас при следующей связи.
        let subscription = hex(&p2c_crypto::random::<8>()?);
        let mut wanted = Arc::new(Vec::new());
        if self.own {
            wanted = self.listen.borrow_and_update().clone();
            if let Some(request) = request(&subscription, &wanted) {
                out.send(Message::text(request)).await.map_err(broken)?;
            }
            // Узел, которому нечего слушать, готов сразу; остальные — когда ответят на подписку.
            if wanted.is_empty() {
                self.ready();
            }
        }
        for (at, event) in std::mem::take(&mut self.backlog) {
            if at.elapsed() < ACCEPT {
                out.send(Message::text(event.as_str())).await.map_err(broken)?;
            }
        }

        let mut beat = next_beat();
        let mut asked: Option<Instant> = None;
        let mut patience = SILENCE;
        let mut used = Instant::now();
        let (mut credit, mut counted) = (BURST, Instant::now());
        loop {
            let deadline = asked.map_or(beat, |asked| (asked + patience).min(beat));
            tokio::select! {
                () = sleep_until(deadline) => {
                    if asked.is_some_and(|asked| asked.elapsed() >= patience) {
                        bail!("замолчал");
                    }
                    if !self.own && used.elapsed() > GUEST {
                        let _ = out.send(Message::Close(None)).await;
                        return Ok(());
                    }
                    if Instant::now() >= beat {
                        beat = next_beat();
                        asked.get_or_insert_with(Instant::now);
                        out.send(Message::Ping(Vec::new().into())).await.map_err(broken)?;
                    }
                }
                order = self.inbox.recv() => match order {
                    None => return Ok(()),
                    Some(Order::Reconnect) => bail!("сменилась сеть"),
                    Some(Order::Check) => {
                        patience = DOUBT;
                        asked = Some(Instant::now());
                        out.send(Message::Ping(Vec::new().into())).await.map_err(broken)?;
                    }
                    Some(Order::Publish(event)) => {
                        used = Instant::now();
                        out.send(Message::text(event.as_str())).await.map_err(broken)?;
                    }
                },
                changed = self.listen.changed(), if self.own => {
                    if changed.is_err() {
                        return Ok(());
                    }
                    wanted = self.listen.borrow_and_update().clone();
                    let request = request(&subscription, &wanted)
                        .unwrap_or_else(|| json!(["CLOSE", subscription]).to_string());
                    out.send(Message::text(request)).await.map_err(broken)?;
                }
                message = incoming.next() => {
                    let message = message.context("закрыл связь")?.map_err(broken)?;
                    (asked, patience) = (None, SILENCE);
                    let text = match message {
                        Message::Text(text) => text,
                        Message::Close(_) => bail!("закрыл связь"),
                        _ => continue,
                    };
                    credit = (credit + counted.elapsed().as_secs_f64() * RATE).min(BURST) - 1.0;
                    counted = Instant::now();
                    if credit < 0.0 {
                        bail!("заваливает нас событиями");
                    }
                    let Ok(message) = serde_json::from_str::<Value>(&text) else { continue };
                    self.receive(&message, &subscription, &wanted)?;
                }
            }
        }
    }

    fn ready(&self) {
        if self.shared.mark(&self.address, true) {
            let _ = self.shared.news.send(NodeNews::Ready);
        }
    }

    fn receive(&self, message: &Value, subscription: &str, wanted: &[String]) -> Result<()> {
        let ours = message[1] == subscription;
        match message[0].as_str().unwrap_or_default() {
            "EVENT" if ours => {
                let event = &message[2];
                let content = event["content"].as_str().unwrap_or_default();
                let tags = event["tags"].as_array().into_iter().flatten();
                let mut tags = tags.filter(|tag| tag[0] == TAG).filter_map(|tag| tag[1].as_str());
                // Узел мог прислать и то, чего мы не просили.
                let tag = tags.find(|tag| wanted.iter().any(|known| known == tag));
                if let Some(tag) = tag.filter(|_| content.len() <= MAX_CONTENT)
                    && self.shared.is_fresh(content)
                {
                    let (tag, content) = (tag.to_owned(), content.to_owned());
                    self.shared
                        .news
                        .send(NodeNews::Event { tag, content })
                        .context("приложение закрывается")?;
                }
            }
            "EOSE" if ours => self.ready(),
            "CLOSED" if ours => bail!("отказал в подписке: {}", reason(&message[2])),
            "OK" => {
                if message[2] != true {
                    tracing::info!("узел отказал: {}", reason(&message[3]));
                } else if let Some(id) = message[1].as_str()
                    && let Some(waiting) = self.shared.waiting.lock().get(id)
                {
                    let _ = waiting.send(());
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Чужой текст для журнала: коротко и без управляющих знаков.
fn reason(text: &Value) -> String {
    let text = text.as_str().unwrap_or_default();
    text.chars().filter(|letter| !letter.is_control()).take(80).collect()
}

fn request(subscription: &str, tags: &[String]) -> Option<String> {
    let filters = tags
        .chunks(TAGS)
        .map(|tags| json!({ "kinds": [KIND], format!("#{TAG}"): tags, "limit": 0 }));
    let filters: Vec<Value> = filters.collect();
    let request = [vec![json!("REQ"), json!(subscription)], filters].concat();
    (!tags.is_empty()).then(|| Value::from(request).to_string())
}

/// Все узлы проверяются в одно и то же время: телефону незачем просыпаться ради каждого.
fn next_beat() -> Instant {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    Instant::now() + Duration::from_secs(BEAT - now % BEAT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_checked() {
        assert_eq!(node_address(" Relay.Example.org/ ").unwrap(), "wss://relay.example.org");
        assert_eq!(node_address("ws://127.0.0.1:7000").unwrap(), "ws://127.0.0.1:7000");
        let bad = ["", "ws://example.org", "https://example.org", "wss://a:b@example.org", "a b"];
        for bad in bad {
            assert!(node_address(bad).is_err(), "{bad}");
        }
        assert!(NODES.iter().all(|node| node_address(node).unwrap() == *node));
    }

    #[test]
    fn event_is_signed_as_the_standard_says() {
        let (id, text) = sign("cafe", "Zm9v", 1_700_000_000).unwrap();
        let message: Value = serde_json::from_str(&text).unwrap();
        let event = &message[1];
        let raw = format!("[0,{},1700000000,{KIND},[[\"x\",\"cafe\"]],\"Zm9v\"]", event["pubkey"]);
        assert_eq!(hex(&Sha256::digest(raw)), id);
        let bytes = |name: &str| -> Vec<u8> {
            let text = event[name].as_str().unwrap();
            (0..text.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
                .collect()
        };
        let key = k256::schnorr::VerifyingKey::from_slice(&bytes("pubkey")).unwrap();
        let signature = k256::schnorr::Signature::try_from(bytes("sig").as_slice()).unwrap();
        key.verify_raw(&bytes("id"), &signature).unwrap();
        // Ключ каждый раз новый.
        assert!(
            !sign("cafe", "Zm9v", 1_700_000_000)
                .unwrap()
                .1
                .contains(event["pubkey"].as_str().unwrap())
        );
    }

    /// Только вручную, перед тем как менять [`NODES`]: `cargo test -p p2c-net -- --ignored --nocapture`.
    /// Одно случайное событие на узел.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "обращается к чужим узлам"]
    async fn usual_nodes_really_pass_signals() {
        let checks = NODES.map(|node| async move {
            let list = [node.to_owned()];
            let (news, mut ours) = mpsc::unbounded_channel();
            let (one, two) = (Nodes::start(&list, news.clone()), Nodes::start(&list, news));
            let tag = hex(&p2c_crypto::random::<32>().unwrap());
            one.listen(vec![tag.clone()]);
            two.listen(vec![hex(&p2c_crypto::random::<32>().unwrap())]);
            let until = Instant::now() + Duration::from_secs(12);
            while !(one.is_ready() && two.is_ready()) && Instant::now() < until {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let content = p2c_crypto::encode(&p2c_crypto::random::<256>().unwrap());
            let (ready, sent) = (one.is_ready() && two.is_ready(), Instant::now());
            let accepted = two.publish(&tag, &content, &[]).await.is_ok();
            let got = timeout(Duration::from_secs(5), async {
                while let Some(news) = ours.recv().await {
                    if matches!(news, NodeNews::Event { .. }) {
                        return true;
                    }
                }
                false
            });
            let got = got.await.unwrap_or(false);
            println!(
                "{node}: готов {ready}, принял {accepted}, передал {got} за {:?}",
                sent.elapsed()
            );
            got
        });
        let passed = futures_util::future::join_all(checks).await;
        assert!(passed.iter().filter(|passed| **passed).count() >= 4, "{passed:?}");
    }
}
