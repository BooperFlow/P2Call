//! Сигналы звонка: очередь к каждому устройству своя, чтобы они доходили по порядку.

use std::sync::Arc;
use std::time::Duration;

use p2c_crypto::encode;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::core::{Core, Online};

/// Адреса и описания соединений идут пачками: одним запросом быстрее и дешевле.
const GATHER: Duration = Duration::from_millis(60);
const BATCH: usize = 40;

pub(crate) enum Post {
    /// Данные WebRTC-движка для одного соединения.
    Signal {
        link: String,
        data: Vec<u8>,
    },
    Other(Value),
}

impl Core {
    pub(crate) fn post(&self, device: &str, post: Post) {
        let Ok(online) = self.online() else { return };
        let mut posts = online.posts.lock();
        let queue = posts.entry(device.to_owned()).or_insert_with(|| {
            let (queue, waiting) = mpsc::unbounded_channel();
            tokio::spawn(deliver(Arc::downgrade(&online), device.to_owned(), waiting));
            queue
        });
        let _ = queue.send(post);
    }
}

async fn deliver(
    online: std::sync::Weak<Online>,
    device: String,
    mut waiting: mpsc::UnboundedReceiver<Post>,
) {
    let mut next = waiting.recv().await;
    while let Some(post) = next.take() {
        let body = match post {
            Post::Other(body) => body,
            Post::Signal { link, data } => {
                tokio::time::sleep(GATHER).await;
                let mut batch = vec![encode(&data)];
                while batch.len() < BATCH {
                    match waiting.try_recv() {
                        Ok(Post::Signal { link: same, data }) if same == link => {
                            batch.push(encode(&data));
                        }
                        Ok(other) => {
                            next = Some(other);
                            break;
                        }
                        Err(_) => break,
                    }
                }
                json!({ "t": "sig", "link": link, "d": batch })
            }
        };
        let Some(online) = online.upgrade() else { return };
        let Some(from) = online.device() else { return };
        let arguments = json!({ "p_from": from, "p_to": device, "p_body": body });
        for attempt in 0..3 {
            match online.client.call::<bool>("signal", arguments.clone()).await {
                Ok(_) => break,
                Err(error) => tracing::info!("сигнал: {}", p2c_net::explain(&error)),
            }
            tokio::time::sleep(Duration::from_millis(300 << attempt)).await;
        }
        drop(online);
        if next.is_none() {
            next = waiting.recv().await;
        }
    }
}
