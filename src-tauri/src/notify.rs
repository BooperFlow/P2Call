//! Уведомления: одно на разговор и отдельное, с кнопками, о звонке.

use std::collections::HashSet;

use anyhow::Result;
use parking_lot::Mutex;

#[cfg_attr(target_os = "linux", path = "notify/linux.rs")]
#[cfg_attr(any(target_os = "macos", target_os = "ios"), path = "notify/apple.rs")]
#[cfg_attr(windows, path = "notify/windows.rs")]
#[cfg_attr(target_os = "android", path = "notify/android.rs")]
mod platform;

#[cfg(target_os = "android")]
pub use platform::{
    allow_background, background_allowed, bars_on, full_screen, hide_screen, keep_film, overlay,
    overlay_allowed, overlay_face, rename, ring_screen, save_file, stay_connected,
};

pub struct Note {
    /// Разговор, о котором уведомление; новое о нём же заменяет прежнее.
    pub key: String,
    pub title: String,
    pub text: String,
    /// Звонок: с кнопками «Ответить» и «Отклонить».
    pub ring: bool,
}

static SHOWN: Mutex<Option<HashSet<String>>> = Mutex::new(None);

pub fn start() {
    platform::start();
}

pub async fn show(note: Note) -> Result<()> {
    SHOWN.lock().get_or_insert_default().insert(note.key.clone());
    platform::show(&note).await
}

pub async fn hide(key: String) -> Result<()> {
    let known = SHOWN.lock().as_mut().is_some_and(|shown| shown.remove(&key));
    if known { platform::hide(&key).await } else { Ok(()) }
}

/// Убирает уведомления о том, что уже прочитано.
pub async fn keep(read: Vec<String>) -> Result<()> {
    for key in read {
        hide(key).await?;
    }
    Ok(())
}
