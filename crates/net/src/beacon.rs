//! Где сейчас свой медиасервер, у которого нет постоянного адреса.
//!
//! [Он сам](https://github.com/BooperFlow/P2Call-Media/blob/main/PROTOCOL.md) оставляет на публичных
//! узлах записку с нынешним адресом, а через них же его можно попросить пойти навстречу. И записку,
//! и просьбу закрывают ключи, выведенные из ссылки на сервер: узлы видят только шифротекст.

use std::net::{SocketAddrV4, SocketAddrV6};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use futures_util::future::join_all;
use futures_util::{SinkExt, StreamExt};
use hkdf::Hkdf;
use k256::schnorr::SigningKey;
use p2c_crypto::Sealer;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{Connector, connect_async_tls_with_config};

use crate::TLS;
use crate::node::{hex, now_seconds, sign};
use crate::realtime::kind;

const SALT: &[u8] = b"p2call media address v1";
/// Записка, которую узел хранит и заменяет новой.
const NOTE: u64 = 30078;
const PATIENCE: Duration = Duration::from_secs(6);
/// Первый узел ответил — остальных ждём недолго.
const OTHERS: Duration = Duration::from_millis(900);

/// Как найти сервер по логину и паролю из ссылки.
pub struct Beacon {
    author: String,
    seal: Sealer,
    name: String,
    knock: String,
}

/// Записка сервера.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Whereabouts {
    pub external: Option<SocketAddrV4>,
    #[serde(default)]
    pub local: Option<SocketAddrV4>,
    #[serde(default)]
    pub six: Option<SocketAddrV6>,
    /// Его сеть каждому собеседнику показывает другой порт.
    #[serde(default)]
    pub hard: bool,
    /// Умеет ли он прокладывать дороги: старые версии не умеют.
    #[serde(default)]
    pub road: u32,
    at: i64,
}

/// Просьба к серверу пойти навстречу.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Knock {
    /// Под какими адресами нас видно.
    pub from: Vec<SocketAddrV4>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub six: Option<SocketAddrV6>,
    /// Наша сеть каждому собеседнику показывает другой порт.
    pub hard: bool,
    /// Прокладываем дорогу, а не ищем раздачу стрима.
    pub road: bool,
}

#[derive(Serialize)]
struct Dated<'a> {
    #[serde(flatten)]
    knock: &'a Knock,
    at: i64,
}

/// Выводит из ссылки отдельный ключ для каждого дела.
pub(crate) fn derive(user: &str, password: &str, what: &str) -> Result<[u8; 32]> {
    let keys = Hkdf::<Sha256>::new(Some(SALT), format!("{user}:{password}").as_bytes());
    let mut key = [0; 32];
    keys.expand(what.as_bytes(), &mut key).map(|()| key).map_err(|_| anyhow!("нет ключа"))
}

impl Beacon {
    pub fn new(user: &str, password: &str) -> Result<Self> {
        let derive = |what: &str| derive(user, password, what);
        let sign = SigningKey::from_slice(&derive("sign")?).map_err(|_| anyhow!("нет ключа"))?;
        Ok(Self {
            author: hex(&sign.verifying_key().to_bytes()),
            seal: Sealer::new(&derive("seal")?),
            name: hex(&derive("name")?[..16]),
            knock: hex(&derive("knock")?[..16]),
        })
    }

    /// Самая свежая записка со всех узлов.
    pub async fn look(&self, nodes: &[&str]) -> Option<Whereabouts> {
        let filter = json!({
            "kinds": [NOTE], "authors": [self.author], "#d": [self.name], "limit": 1,
        });
        let asking = nodes.iter().map(|node| {
            let request = json!(["REQ", "a", filter]).to_string();
            async move { timeout(PATIENCE, talk(node, request)).await.ok()?.ok() }
        });
        let mut asking: futures_util::stream::FuturesUnordered<_> = asking.collect();
        let mut best: Option<Whereabouts> = None;
        loop {
            // Узел мог отстать, поэтому слушаем не одного.
            let wait = if best.is_some() { OTHERS } else { PATIENCE };
            let Ok(Some(answer)) = timeout(wait, asking.next()).await else { return best };
            let found = answer.flatten().and_then(|content| self.read(&content));
            if let Some(found) = found
                && best.as_ref().is_none_or(|best| found.at > best.at)
            {
                best = Some(found);
            }
        }
    }

    /// Для проверок: такую записку оставил бы сервер.
    #[doc(hidden)]
    pub fn note(&self, external: SocketAddrV4, local: SocketAddrV4) -> Result<String> {
        let plain = json!({ "external": external, "local": local, "at": now_seconds() });
        Ok(p2c_crypto::encode(&self.seal.seal(&self.name, plain.to_string().as_bytes())?))
    }

    fn read(&self, content: &str) -> Option<Whereabouts> {
        // Подпись узла проверять незачем: печать мог поставить только тот, у кого есть ссылка.
        let sealed = p2c_crypto::decode(content).ok()?;
        serde_json::from_slice(&self.seal.open(&self.name, &sealed).ok()?).ok()
    }

    /// Просит сервер написать на эти адреса: роутер пропустит к нему только ответ.
    pub async fn knock(&self, nodes: &[&str], knock: &Knock) -> Result<()> {
        let at = now_seconds();
        let plain = serde_json::to_vec(&Dated { knock, at })?;
        let content = p2c_crypto::encode(&self.seal.seal(&self.knock, &plain)?);
        let (_, event) = sign(&self.knock, &content, at)?;
        let sending = nodes.iter().map(|node| timeout(PATIENCE, talk(node, event.clone())));
        let sent = join_all(sending).await;
        if !sent.iter().any(|one| matches!(one, Ok(Ok(_)))) {
            bail!("Публичные узлы недоступны");
        }
        Ok(())
    }
}

/// Одна просьба и ответ на неё. Содержимое события, если узел его прислал.
async fn talk(node: &str, request: String) -> Result<Option<String>> {
    let connector = match node.starts_with("wss://") {
        true => Connector::Rustls(TLS.clone()),
        false => Connector::Plain,
    };
    let limits = WebSocketConfig::default()
        .max_message_size(Some(64 * 1024))
        .max_frame_size(Some(64 * 1024));
    let (mut socket, _) = connect_async_tls_with_config(node, Some(limits), true, Some(connector))
        .await
        .map_err(|error| anyhow!("узел: {}", kind(&error)))?;
    socket.send(Message::text(request)).await.map_err(|error| anyhow!("{}", kind(&error)))?;
    let mut found = None;
    loop {
        let message = socket.next().await.context("узел замолчал")?;
        let message = message.map_err(|error| anyhow!("{}", kind(&error)))?;
        let Message::Text(text) = message else { continue };
        let Ok(said) = serde_json::from_str::<Value>(&text) else { continue };
        match said[0].as_str() {
            Some("EVENT") => found = said[2]["content"].as_str().map(str::to_owned),
            Some("EOSE" | "CLOSED") => break,
            Some("OK") if said[2] == true => break,
            Some("OK") => bail!("узел не принял просьбу"),
            _ => {}
        }
    }
    let _ = socket.close(None).await;
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Числа получены от самого сервера: стороны обязаны понимать друг друга.
    #[test]
    fn keys_match_the_server() {
        let beacon = Beacon::new("p2call", "test-password").unwrap();
        assert_eq!(
            beacon.author,
            "2e0f7ba4bdd9da19355b36a36d60efedf98d60e4a81c23fcd898e739a7170b70"
        );
        assert_eq!(beacon.name, "15543111df890a766bffdb626af72c56");
        assert_eq!(beacon.knock, "e75a520228746f91a98821bd5e336e8d");
        let note = beacon.read("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXi4bNmYvLLGid7NGGZrZa3pIGEzoUQg0iM7u08bVBtcSBvY8NTzu8g9jWzmSAls6ro4Jzlhsc+Z6W19CEAJU8fgwUojh6P7ELxYUT5LZEkgYyauDW9IJwc4rbjAM=").unwrap();
        assert_eq!(note.external, Some("93.184.216.34:3478".parse().unwrap()));
        assert_eq!(note.local, Some("192.168.1.5:3478".parse().unwrap()));
        let other = Beacon::new("p2call", "other").unwrap();
        assert!(other.read("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXi4bNmYvLLGid7NGGZrZa3pIGEzoUQg0iM7u08bVBtcSBvY8NTzu8g9jWzmSAls6ro4Jzlhsc+Z6W19CEAJU8fgwUojh6P7ELxYUT5LZEkgYyauDW9IJwc4rbjAM=").is_none(), "чужая записка открылась");
    }

    /// Узел из одного ответа. Всё, что ему прислали, возвращает.
    async fn node(answer: Vec<String>) -> (String, tokio::task::JoinHandle<Value>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let work = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let asked = socket.next().await.unwrap().unwrap().into_text().unwrap();
            for line in answer {
                socket.send(Message::text(line)).await.unwrap();
            }
            while let Some(Ok(_)) = socket.next().await {}
            serde_json::from_str(&asked).unwrap()
        });
        (url, work)
    }

    #[tokio::test]
    async fn the_newest_note_wins_and_a_knock_reaches_only_the_server() {
        let beacon = Beacon::new("p2call", "test-password").unwrap();
        let note = |port: u16, at: i64| {
            let plain = json!({ "external": format!("93.184.216.34:{port}"), "at": at });
            let sealed = beacon.seal.seal(&beacon.name, plain.to_string().as_bytes()).unwrap();
            let event = json!(["EVENT", "a", { "content": p2c_crypto::encode(&sealed) }]);
            vec![event.to_string(), json!(["EOSE", "a"]).to_string()]
        };
        let forged = json!(["EVENT", "a", { "content": "QUJD" }]).to_string();
        let (old, asked) = node(note(1, 10)).await;
        let (new, _) = node(note(2, 20)).await;
        let (liar, _) = node(vec![forged, json!(["EOSE", "a"]).to_string()]).await;
        let found = beacon.look(&[&old, &new, &liar, "ws://127.0.0.1:9"]).await.unwrap();
        assert_eq!(found.external.unwrap().port(), 2);
        assert_eq!(asked.await.unwrap()[2]["authors"][0], beacon.author.as_str());

        let (node, got) = node(vec![json!(["OK", "", true, ""]).to_string()]).await;
        let own: SocketAddrV4 = "203.0.113.7:5000".parse().unwrap();
        let knock = Knock { from: vec![own], ..Knock::default() };
        beacon.knock(&[&node], &knock).await.unwrap();
        let event = got.await.unwrap()[1].clone();
        assert_eq!(event["tags"][0][1], beacon.knock.as_str());
        let content = event["content"].as_str().unwrap();
        assert!(!event.to_string().contains("203.0.113.7"));
        let sealed = p2c_crypto::decode(content).unwrap();
        let plain: Value =
            serde_json::from_slice(&beacon.seal.open(&beacon.knock, &sealed).unwrap()).unwrap();
        assert_eq!(plain["from"][0], "203.0.113.7:5000");
        assert!(beacon.knock(&["ws://127.0.0.1:9"], &knock).await.is_err());
    }
}
