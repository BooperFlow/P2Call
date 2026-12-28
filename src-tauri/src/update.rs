//! Автообновление: проверка релизов на GitHub, загрузка в фоне, установка по кнопке.
//!
//! Подлинность проверяет не этот код: на компьютере — подпись Tauri (открытый ключ лежит в
//! `tauri.conf.json`), на Android — сама система, которая ставит поверх только APK с тем же
//! сертификатом.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use p2c_core::Event;
use p2c_core::shared::UpdateState;
use parking_lot::Mutex;
use tokio::sync::Mutex as AsyncMutex;

use crate::app::App;

const FIRST_CHECK: Duration = Duration::from_secs(15);
const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Default)]
pub struct Updates {
    state: Mutex<UpdateState>,
    /// Найденная версия; замок держится на время загрузки, чтобы не качать дважды.
    found: AsyncMutex<Option<platform::Found>>,
}

/// Проверяет релизы раз в несколько часов, пока это не выключено в настройках.
pub fn watch() {
    // Сборка разработчика не должна подменять себя релизом.
    if cfg!(debug_assertions) {
        return;
    }
    tauri::async_runtime::spawn(async {
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            if let Some(app) = App::get()
                && app.core.settings().auto_update
                && let Err(error) = check(app).await
            {
                // Нет сети — не повод беспокоить: следующая проверка всё равно будет.
                tracing::info!("проверка обновлений: {error:#}");
            }
            tokio::time::sleep(INTERVAL).await;
        }
    });
}

pub fn state(app: &App) -> UpdateState {
    app.updates.state.lock().clone()
}

fn set_state(app: &App, state: UpdateState) {
    *app.updates.state.lock() = state.clone();
    app.emit(&Event::Update(state));
}

/// Ищет новую версию и, если автообновление включено, сразу её скачивает.
pub async fn check(app: &App) -> Result<UpdateState> {
    let mut slot = app.updates.found.lock().await;
    let Some(found) = platform::find(app).await? else {
        if slot.is_none() {
            set_state(app, UpdateState::None);
        }
        return Ok(state(app));
    };
    // Эта версия уже скачана и ждёт перезапуска.
    if slot.as_ref().is_some_and(|known| known.version() == found.version() && known.downloaded()) {
        return Ok(state(app));
    }
    set_state(app, UpdateState::Available { version: found.version().to_owned() });
    let found = slot.insert(found);
    if app.core.settings().auto_update && platform::may_download().await {
        download(app, found).await?;
    }
    Ok(state(app))
}

async fn download(app: &App, found: &mut platform::Found) -> Result<()> {
    let version = found.version().to_owned();
    set_state(app, UpdateState::Downloading { version: version.clone() });
    let result = found.download().await;
    set_state(
        app,
        match result {
            Ok(()) => UpdateState::Ready { version },
            Err(_) => UpdateState::Available { version },
        },
    );
    result
}

/// Ставит найденную версию и перезапускает приложение. Из звонка выходим сами.
pub async fn install(app: &App) -> Result<()> {
    let mut slot = app.updates.found.lock().await;
    let found = slot.as_mut().context("Обновлений нет")?;
    if !found.downloaded() {
        download(app, found).await?;
    }
    let version = found.version().to_owned();
    set_state(app, UpdateState::Installing { version: version.clone() });
    #[cfg(not(target_os = "ios"))]
    app.core.voice().hang_up().await;
    let result = found.install(app).await;
    #[cfg(target_os = "ios")]
    set_state(app, UpdateState::Available { version });
    #[cfg(not(target_os = "ios"))]
    // Сюда доходим при отказе, а на Android — ещё и пока система спрашивает согласие.
    set_state(app, UpdateState::Ready { version });
    result
}

#[cfg(desktop)]
mod platform {
    use tauri_plugin_updater::{Update, UpdaterExt};

    use super::*;

    pub struct Found {
        update: Update,
        data: Option<Vec<u8>>,
    }

    pub async fn may_download() -> bool {
        true
    }

    pub async fn find(app: &App) -> Result<Option<Found>> {
        let check = app.handle()?.updater()?.check().await;
        let update = check.context("Не удалось проверить обновления")?;
        Ok(update.map(|update| Found { update, data: None }))
    }

    impl Found {
        pub fn version(&self) -> &str {
            &self.update.version
        }

        pub fn downloaded(&self) -> bool {
            self.data.is_some()
        }

        /// Плагин сам сверяет подпись и чужой файл не вернёт.
        pub async fn download(&mut self) -> Result<()> {
            self.data = Some(self.update.download(|_, _| {}, || {}).await?);
            Ok(())
        }

        pub async fn install(&self, app: &App) -> Result<()> {
            let (update, data) = (self.update.clone(), self.data.clone());
            let Some(data) = data else { bail!("обновление не скачано") };
            // В Windows процесс завершается внутри `install`, а перезапускает его установщик.
            tokio::task::spawn_blocking(move || {
                #[cfg(target_os = "macos")]
                let parcel = p2c_core::key_update::pack();
                update.install(data)?;
                #[cfg(target_os = "macos")]
                if let Some(parcel) = parcel
                    && let Err(error) = parcel.hand_over(&std::env::current_exe()?)
                {
                    // Не страшно: связка ключей сама спросит человека.
                    tracing::warn!("ключ для новой версии: {error:#}");
                }
                anyhow::Ok(())
            })
            .await??;
            app.handle()?.restart();
        }
    }
}

#[cfg(target_os = "android")]
mod platform {
    use p2c_core::calls::platform as phone;

    use super::*;

    const MANIFEST: &str =
        "https://github.com/BooperFlow/P2Call/releases/latest/download/latest.json";
    const RELEASES: &str = "https://github.com/BooperFlow/P2Call/releases/download/";

    pub struct Found {
        version: String,
        url: String,
        file: Option<String>,
    }

    /// Полсотни мегабайт на мобильном интернете — только по просьбе.
    pub async fn may_download() -> bool {
        !phone::is_metered().await.unwrap_or(true)
    }

    pub async fn find(_: &App) -> Result<Option<Found>> {
        let manifest =
            phone::fetch_text(MANIFEST.into()).await.context("Не удалось проверить обновления")?;
        let manifest: serde_json::Value = serde_json::from_str(&manifest)?;
        let version = manifest["version"].as_str().context("в описании релиза нет версии")?;
        if !p2c_core::shared::is_newer(version, env!("CARGO_PKG_VERSION")) {
            return Ok(None);
        }
        let platform = format!("android-{}", std::env::consts::ARCH);
        let url = manifest["platforms"][&platform]["url"]
            .as_str()
            .with_context(|| format!("в релизе нет сборки {platform}"))?;
        if !url.starts_with(RELEASES) {
            bail!("обновление ведёт на чужой адрес");
        }
        Ok(Some(Found { version: version.into(), url: url.into(), file: None }))
    }

    impl Found {
        pub fn version(&self) -> &str {
            &self.version
        }

        pub fn downloaded(&self) -> bool {
            self.file.is_some()
        }

        pub async fn download(&mut self) -> Result<()> {
            self.file = Some(phone::download_update(self.url.clone()).await?);
            Ok(())
        }

        pub async fn install(&self, _: &App) -> Result<()> {
            let file = self.file.clone().context("обновление не скачано")?;
            phone::install_update(file).await
        }
    }
}

/// iPhone сам приложения со стороны не обновляет: показываем, где взять новую версию.
#[cfg(target_os = "ios")]
mod platform {
    use tauri_plugin_opener::OpenerExt;

    use super::*;

    const MANIFEST: &str =
        "https://github.com/BooperFlow/P2Call/releases/latest/download/latest.json";
    const PAGE: &str = "https://github.com/BooperFlow/P2Call/releases/latest";

    pub struct Found {
        version: String,
    }

    pub async fn may_download() -> bool {
        false
    }

    pub async fn find(_: &App) -> Result<Option<Found>> {
        let manifest =
            p2c_core::read_page(MANIFEST).await.context("Не удалось проверить обновления")?;
        let manifest: serde_json::Value = serde_json::from_str(&manifest)?;
        let version = manifest["version"].as_str().context("в описании релиза нет версии")?;
        let newer = p2c_core::shared::is_newer(version, env!("CARGO_PKG_VERSION"));
        Ok(newer.then(|| Found { version: version.into() }))
    }

    impl Found {
        pub fn version(&self) -> &str {
            &self.version
        }

        pub fn downloaded(&self) -> bool {
            true
        }

        pub async fn download(&mut self) -> Result<()> {
            bail!("обновление ставит сам человек")
        }

        pub async fn install(&self, app: &App) -> Result<()> {
            app.handle()?.opener().open_url(PAGE, None::<&str>).context("Ссылка не открылась")
        }
    }
}
