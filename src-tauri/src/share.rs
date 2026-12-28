//! Выбор файлов и места для них. Что с ними делать дальше, знает `p2c-core`.
//!
//! Страница не видит путей и не может попросить файл, который человек не выбрал сам.

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
#[cfg(desktop)]
use serde::Serialize;

use crate::app::App;

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
pub use android::{Places, copy, pick, place_for, show};
#[cfg(desktop)]
mod desktop;
#[cfg(desktop)]
pub use desktop::{drop_in, pick, place_for, show};
#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "ios")]
pub use ios::{folder, pick, place_for, show, take, tidy};

/// Место файла и его имя.
pub type Picked = (String, String);

/// Картинка из буфера обмена в base64: столько же, сколько вмещает фото.
const MAX_PASTE: usize = 70 << 20;

/// Файл, который бросили на окно: страница покажет его и спросит, отправлять ли.
#[cfg(desktop)]
#[derive(Clone, Serialize)]
pub struct Dropped {
    name: String,
    size: u64,
}

pub fn read_paste(data: &str) -> Result<Vec<u8>> {
    if data.len() > MAX_PASTE {
        bail!("Картинка слишком большая: отправьте её файлом");
    }
    STANDARD.decode(data).context("Картинка не прочиталась")
}

impl App {
    /// Файлы, которые бросили на окно; забрать их можно один раз.
    pub fn take_dropped(&self) -> Vec<Picked> {
        std::mem::take(&mut *self.dropped.lock())
    }
}
