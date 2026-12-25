//! Свой узел для проверок: раздаёт события тем, кто слушает, и ничего не хранит.
#![allow(dead_code)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

#[derive(Default)]
pub struct Seen {
    /// Всё, что узел видел: просьбы и события как есть.
    pub text: Vec<String>,
    pub events: Vec<Value>,
}

pub struct Relay {
    address: SocketAddr,
    events: broadcast::Sender<Value>,
    pub seen: Arc<Mutex<Seen>>,
    /// Повторять каждое событие: так вёл бы себя нечестный узел.
    pub repeats: Arc<AtomicBool>,
    work: Option<JoinHandle<()>>,
}

impl Relay {
    pub async fn start() -> Self {
        let mut relay = Self {
            address: "127.0.0.1:0".parse().unwrap(),
            events: broadcast::channel(4096).0,
            seen: Arc::default(),
            repeats: Arc::default(),
            work: None,
        };
        relay.wake().await;
        relay
    }

    pub fn url(&self) -> String {
        format!("ws://{}", self.address)
    }

    /// Узел пропал: соединения рвутся, порт закрыт.
    pub async fn stop(&mut self) {
        if let Some(work) = self.work.take() {
            work.abort();
            let _ = work.await;
        }
    }

    pub async fn wake(&mut self) {
        let listener = TcpListener::bind(self.address).await.unwrap();
        self.address = listener.local_addr().unwrap();
        let (events, seen, repeats) =
            (self.events.clone(), self.seen.clone(), self.repeats.clone());
        self.work = Some(tokio::spawn(async move {
            // Соединения закончатся вместе с этой задачей.
            let mut clients = tokio::task::JoinSet::new();
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                clients.spawn(client(stream, events.clone(), seen.clone(), repeats.clone()));
            }
        }));
    }

    /// Рассылает событие ещё раз.
    pub fn replay(&self, event: &Value) {
        let _ = self.events.send(event.clone());
    }
}

fn matches(filter: &Value, event: &Value) -> bool {
    let has = |list: &Value, value: &Value| list.as_array().is_some_and(|l| l.contains(value));
    let tags = event["tags"].as_array().unwrap();
    has(&filter["kinds"], &event["kind"])
        && tags.iter().any(|tag| tag[0] == "x" && has(&filter["#x"], &tag[1]))
}

async fn client(
    stream: tokio::net::TcpStream,
    events: broadcast::Sender<Value>,
    seen: Arc<Mutex<Seen>>,
    repeats: Arc<AtomicBool>,
) {
    let Ok(socket) = tokio_tungstenite::accept_async(stream).await else { return };
    let (mut out, mut incoming) = socket.split();
    let mut heard = events.subscribe();
    let mut asked: HashMap<String, Vec<Value>> = HashMap::new();
    loop {
        let mut say = Vec::new();
        tokio::select! {
            event = heard.recv() => {
                let Ok(event) = event else { continue };
                for (name, filters) in &asked {
                    if filters.iter().any(|filter| matches(filter, &event)) {
                        say.push(json!(["EVENT", name, event]));
                    }
                }
            }
            message = incoming.next() => {
                let Some(Ok(message)) = message else { return };
                let Message::Text(text) = message else { continue };
                seen.lock().text.push(text.to_string());
                let message: Value = serde_json::from_str(&text).unwrap();
                match message[0].as_str().unwrap() {
                    "REQ" => {
                        let name = message[1].as_str().unwrap().to_owned();
                        asked.insert(name.clone(), message.as_array().unwrap()[2..].to_vec());
                        say.push(json!(["EOSE", name]));
                    }
                    "CLOSE" => drop(asked.remove(message[1].as_str().unwrap())),
                    "EVENT" => {
                        let event = message[1].clone();
                        say.push(json!(["OK", event["id"], true, ""]));
                        seen.lock().events.push(event.clone());
                        for _ in 0..if repeats.load(Ordering::Relaxed) { 3 } else { 1 } {
                            let _ = events.send(event.clone());
                        }
                    }
                    other => panic!("узел не знает такой просьбы: {other}"),
                }
            }
        }
        for message in say {
            if out.send(Message::text(message.to_string())).await.is_err() {
                return;
            }
        }
    }
}
