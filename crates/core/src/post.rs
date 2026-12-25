//! Сигналы звонка: очередь к каждому устройству своя, чтобы они доходили по порядку.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use p2c_crypto::encode;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::core::Online;

/// Адреса и описания соединений идут пачками: одним запросом быстрее и дешевле.
const GATHER: Duration = Duration::from_millis(60);
const BATCH: usize = 40;
/// Сколько ждать, пока уйдёт прощание. Без связи ждать дольше незачем.
const PARTING: Duration = Duration::from_secs(3);

pub(crate) enum Post {
    /// Данные WebRTC-движка для одного соединения.
    Signal {
        link: String,
        data: Vec<u8>,
    },
    Other(Value),
    /// Метка в очереди: всё, что было до неё, уже отправлено.
    Mark(oneshot::Sender<()>),
}

/// Ставит сигнал в очередь к устройству.
pub(crate) fn post(online: &Arc<Online>, device: &str, post: Post) {
    let mut posts = online.posts.lock();
    let queue = posts.entry(device.to_owned()).or_insert_with(|| {
        let (queue, waiting) = mpsc::unbounded_channel();
        tokio::spawn(deliver(Arc::downgrade(online), device.to_owned(), waiting));
        queue
    });
    let _ = queue.send(post);
}

/// Ждёт, пока уйдёт всё, что уже в очередях: после выхода отправлять будет не от кого.
pub(crate) async fn flush(online: &Arc<Online>) {
    let marks: Vec<_> = {
        let posts = online.posts.lock();
        let marks = posts.values().filter_map(|queue| {
            let (done, wait) = oneshot::channel();
            queue.send(Post::Mark(done)).ok().map(|()| wait)
        });
        marks.collect()
    };
    let _ = tokio::time::timeout(PARTING, join_all(marks)).await;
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
            Post::Mark(done) => {
                let _ = done.send(());
                next = waiting.recv().await;
                continue;
            }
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
