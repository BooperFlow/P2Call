//! Вся логика P2Call без окна: вход, ключи, переписка, серверы и разговоры.
//!
//! Окно, трей и уведомления живут в `src-tauri` и общаются с этим крейтом через [`Core`] и
//! события [`Event`].

mod account;
mod carry;
mod chat;
mod clean;
mod core;
mod crest;
mod face;
mod files;
mod film;
mod halls;
mod helper;
mod history;
mod home;
mod keys;
mod lent;
mod lock;
mod mail;
mod mesh;
mod model;
mod notebook;
mod open;
mod packets;
mod past;
mod post;
mod road;
mod seals;
mod servers;
mod shelf;
#[cfg(test)]
#[path = "../../spoil.rs"]
mod spoil;
mod store;
mod video;
mod voice;
mod wall;

pub use crate::core::{Core, Options};
pub use history::{Body, Message, Page};
pub use keys::Guard;
#[cfg(target_os = "macos")]
pub use keys::update as key_update;
pub use lent::LentView;
pub use model::*;
pub use open::{OPEN, picture as qr_code};
pub use p2c_audio::Cue;
#[cfg(target_os = "android")]
pub use p2c_audio::routes;
pub use p2c_audio::{list_devices, sounds};
pub use p2c_calls as calls;
pub use p2c_direct::Scope;
pub use p2c_net::{explain, read_page};
pub use p2c_shared as shared;
pub use road::{MediaServer, MediaView};
pub use shelf::{Disk, FileCard, Folders, file_name, free_place};
pub use store::{Corner, Cues, Design, Nav, Overlay, Palette, Paper, Settings, Trust};
pub use voice::StreamRequest;

/// Код подключения из адреса проекта Supabase и его публичного ключа.
pub fn connection_code(url: &str, key: &str) -> anyhow::Result<String> {
    Ok(p2c_net::Connection::new(url, key)?.code())
}
