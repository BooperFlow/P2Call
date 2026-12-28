//! Почта групп в P2Call Media: сюда кладут запечатанные письма тем, кого сейчас нет в сети.
//!
//! Идёт она по той же дороге, что и звонки, внутри QUIC. Чужой сервер вместо неё не подставить: ключ
//! сервера выводится из самой ссылки, и подпись проверяют им, а не сертификатом.

use std::net::SocketAddrV4;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::io::Join;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::tunnel::{Lane, Trust, connect};

/// Так на дороге отмечены пакеты почты.
const LANE: Lane = Lane { mark: 0xC7, protocol: b"p2call-post/1" };
const ADDRESS: &str = "ws://p2call.invalid/post/v1";
const PATIENCE: Duration = Duration::from_secs(10);
const SLOW: Duration = Duration::from_secs(30);

pub struct Post {
    socket: WebSocketStream<Join<quinn::RecvStream, quinn::SendStream>>,
    /// Держит соединение, внутри которого всё это идёт.
    _link: quinn::Connection,
}

impl Post {
    /// `door` — вход в дорогу до сервера.
    pub async fn open(door: SocketAddrV4, user: &str, password: &str) -> Result<Self> {
        let seed = crate::beacon::derive(user, password, "post")?;
        let link = connect(door, LANE, Trust::Key(p2c_crypto::sign_key(seed)?)).await?;
        let greet = async {
            let (out, back) = link.open_bi().await?;
            // Слово сервера — не больше пары сотен килобайт и одного письма.
            let config = WebSocketConfig::default()
                .max_message_size(Some(1 << 20))
                .max_frame_size(Some(1 << 20));
            let stream = tokio::io::join(back, out);
            let (socket, _) =
                tokio_tungstenite::client_async_with_config(ADDRESS, stream, Some(config)).await?;
            anyhow::Ok(socket)
        };
        let socket = tokio::time::timeout(PATIENCE, greet).await.context("почта молчит")??;
        Ok(Self { socket, _link: link })
    }

    pub async fn say(&mut self, word: &Value) -> Result<()> {
        let sent = self.socket.send(Message::text(word.to_string()));
        Ok(tokio::time::timeout(SLOW, sent).await.context("почта не принимает")??)
    }

    /// Ждёт слова. Прервать ожидание можно в любой миг: ничего не потеряется.
    pub async fn hear(&mut self) -> Result<Value> {
        loop {
            match self.socket.next().await.context("почта закрылась")?? {
                Message::Text(text) => return Ok(serde_json::from_str(&text)?),
                Message::Close(_) => bail!("почта закрылась"),
                _ => {}
            }
        }
    }
}
