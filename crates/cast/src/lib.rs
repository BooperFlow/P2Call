//! Стримы через свой медиасервер [P2Call Media](https://github.com/BooperFlow/P2Call-Media).
//!
//! Стример отправляет серверу одну копию, а тот раздаёт её всем, кого стример пустил. Поэтому число
//! зрителей не влияет ни на его процессор, ни на его канал. Протокол описан в `PROTOCOL.md` сервера.
//!
//! Кадры запечатаны ключом, который знают только зрители: сервер видит номера пакетов и их размер.
//! Потерянные пакеты зритель просит у сервера, а сервер — у стримера.

mod host;
mod join;
mod line;
mod opus;
mod reserve;
mod road;
mod viewer;
mod wire;

#[cfg(test)]
mod tests;

pub use host::{Guest, Host, HostEvent};
pub use join::{Found, Place, Reach, Refused, answers, ask};
pub use road::{Call, Crossing, Far, Road};
pub use viewer::{NARROW, Viewer, ViewerEvent};
pub use wire::guest_login;

use anyhow::Result;
use p2c_crypto::Sealer;
use serde::{Deserialize, Serialize};

/// Кадр стрима в том виде, в каком его отдал кодировщик.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Раскрывается сам, без предыдущих.
    pub key: bool,
    /// Когда кадр сняли, в миллисекундах.
    pub time: i64,
    pub data: Vec<u8>,
}

/// Билет зрителя: где стрим и чем его открыть. Стример запечатывает его для одного человека.
#[derive(Clone, Serialize, Deserialize)]
pub struct Ticket {
    /// Адреса сервера: снаружи и в домашней сети.
    at: Vec<std::net::SocketAddrV4>,
    group: [u8; 16],
    /// Ключ зрителя: его проверяет сервер. Пароля от сервера в билете нет.
    pass: [u8; 32],
    /// Ключ кадров и его номер.
    key: [u8; 32],
    epoch: u32,
}

impl Ticket {
    /// Оставляет в билете только эти адреса. `false` — не осталось ни одного.
    pub fn only(&mut self, known: &[std::net::SocketAddrV4]) -> bool {
        self.at.retain(|at| known.contains(at));
        !self.at.is_empty()
    }

    /// К этому серверу у нас уже есть дорога: сначала идём по ней.
    pub fn through(&mut self, door: std::net::SocketAddrV4, known: &[std::net::SocketAddrV4]) {
        if self.at.iter().any(|at| known.contains(at)) {
            self.at.insert(0, door);
        }
    }
}

/// Общий ключ стримера и одного зрителя. `call` — ключ разговора, о котором они договорились.
#[derive(Clone)]
pub struct Pair(Sealer);

impl Pair {
    pub fn new(call: &[u8]) -> Self {
        Self(Sealer::new(&wire::mac(call, &[b"p2call/cast/1"])))
    }

    /// `about` — к чему это относится: билет от одного соединения к другому не подойдёт.
    pub fn seal<T: Serialize>(&self, about: &str, what: &T) -> Result<String> {
        Ok(p2c_crypto::encode(&self.0.seal(about, &serde_json::to_vec(what)?)?))
    }

    pub fn open<T: serde::de::DeserializeOwned>(&self, about: &str, sealed: &str) -> Result<T> {
        Ok(serde_json::from_slice(&self.0.open(about, &p2c_crypto::decode(sealed)?)?)?)
    }
}

/// Замок на кадрах: номер ключа виден, остальное — нет.
struct Lock {
    epoch: u32,
    seal: Sealer,
}

impl Lock {
    fn new(epoch: u32, key: &[u8; 32]) -> Self {
        Self { epoch, seal: Sealer::new(key) }
    }

    fn label(kind: u8, frame: u32) -> String {
        format!("{kind}/{frame}")
    }

    fn close(&self, kind: u8, frame: u32, data: &[u8]) -> Result<Vec<u8>> {
        let sealed = self.seal.seal(&Self::label(kind, frame), data)?;
        Ok([&self.epoch.to_be_bytes()[..], &sealed].concat())
    }

    /// `None` — закрыто не этим ключом или подделано.
    fn open(&self, kind: u8, frame: u32, data: &[u8]) -> Option<Vec<u8>> {
        let sealed = data.strip_prefix(&self.epoch.to_be_bytes())?;
        self.seal.open(&Self::label(kind, frame), sealed).ok()
    }
}
