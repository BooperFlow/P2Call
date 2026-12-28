//! Небольшой клиент Supabase и публичных узлов: ровно то, что нужно P2Call, и ничего больше.

mod beacon;
mod client;
mod code;
mod node;
mod post;
mod realtime;
mod tunnel;

use std::sync::{Arc, LazyLock};

pub use beacon::{Beacon, Knock, Whereabouts};
pub use client::{ApiError, Client, Session, explain, is_missing, read_page};
pub use code::{Connection, Home};
pub use node::{NODES, NodeNews, Nodes, node_address};
pub use post::Post;
pub use realtime::{News, Presence, Realtime};
pub use tunnel::{Closed, Door, Tunnel};

/// Доверяем только публичным удостоверяющим центрам, а не всему, что установлено в системе:
/// подменить сервер через добавленный в неё сертификат не выйдет.
static TLS: LazyLock<Arc<rustls::ClientConfig>> = LazyLock::new(|| {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    // Содержимое и так зашифровано от устройства к устройству, а aws-lc заметно тяжелее.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("набор шифров задан здесь же")
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(config)
});
