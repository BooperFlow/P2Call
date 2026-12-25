//! Много сокетов сразу: так находят дорогу из сети, которая меняет порт для каждого адреса.
//!
//! Наш порт снаружи тогда не знаем ни мы, ни собеседник. Но если открыть две сотни сокетов, а он
//! переберёт пару тысяч портов нашего адреса, кто-нибудь из них встретится почти наверняка.

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Result;
use tokio::sync::{Semaphore, SemaphorePermit, mpsc};
use tokio::task::JoinSet;

use crate::wire::Wire;

const MANY: usize = 192;
/// Сколько из них стучатся за один раз.
const AT_ONCE: usize = 16;
/// Рой нужен на секунды, а открытых файлов у программы не бесконечно.
static TURN: Semaphore = Semaphore::const_new(1);

type Heard = (usize, Vec<u8>, SocketAddr);

pub struct Swarm {
    wires: Vec<Option<Arc<Wire>>>,
    heard: mpsc::Receiver<Heard>,
    listening: Vec<tokio::task::AbortHandle>,
    _tasks: JoinSet<()>,
    turn: Option<SemaphorePermit<'static>>,
    next: usize,
}

impl Swarm {
    /// `None` — сейчас роем пользуется другое соединение.
    pub fn open(like: &Wire) -> Option<Self> {
        let turn = TURN.try_acquire().ok()?;
        let (sender, heard) = mpsc::channel(256);
        let (mut wires, mut listening, mut tasks) = (Vec::new(), Vec::new(), JoinSet::new());
        for index in 0..MANY {
            // Система дала меньше, чем просили, — пробуем с тем, что есть.
            let Ok(wire) = like.another() else { break };
            let wire = Arc::new(wire);
            wires.push(Some(wire.clone()));
            let sender = sender.clone();
            listening.push(tasks.spawn(async move {
                let mut buffer = [0; 2048];
                loop {
                    if let Ok((length, from)) = wire.recv_from(&mut buffer).await
                        && sender.send((index, buffer[..length].to_vec(), from)).await.is_err()
                    {
                        return;
                    }
                }
            }));
        }
        Some(Self { wires, heard, listening, _tasks: tasks, turn: Some(turn), next: 0 })
    }

    /// Чья очередь стучаться.
    pub fn some(&mut self) -> Vec<usize> {
        if self.turn.is_none() {
            return Vec::new();
        }
        let count = self.wires.len();
        let first = self.next;
        self.next = (first + AT_ONCE) % count.max(1);
        (first..(first + AT_ONCE).min(count)).collect()
    }

    pub async fn send(&self, index: usize, data: &[u8], to: SocketAddr) -> Result<()> {
        if let Some(Some(wire)) = self.wires.get(index) {
            let _ = wire.send_to(data, to).await;
        }
        Ok(())
    }

    pub async fn recv(&mut self) -> Heard {
        match self.heard.recv().await {
            Some(heard) => heard,
            None => std::future::pending().await,
        }
    }

    /// Дорога найдена: остаётся один сокет, а если она мимо роя — ни одного.
    pub fn keep(&mut self, index: Option<usize>) {
        for (other, listening) in self.listening.iter().enumerate() {
            if Some(other) != index {
                listening.abort();
                self.wires[other] = None;
            }
        }
        self.turn = None;
    }
}
