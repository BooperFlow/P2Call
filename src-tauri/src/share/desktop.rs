//! Компьютер: системное окно выбора, папка «Загрузки» и файлы, брошенные на окно.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use p2c_core::{file_name, free_place};
use tauri::{Emitter, Manager};
use tauri_plugin_opener::OpenerExt;

use super::{Dropped, Picked};
use crate::app::App;
use crate::words::say;

const MAX_DROPPED: usize = 50;

fn picked(path: PathBuf) -> Option<Picked> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    Some((path.to_str()?.to_owned(), name))
}

/// Спрашивает, какие файлы отправить. Пусто — человек передумал.
pub async fn pick(app: &App) -> Result<Vec<Picked>> {
    let handle = app.handle()?;
    let (sender, answer) = tokio::sync::oneshot::channel();
    let window = handle.get_webview_window(crate::windows::MAIN);
    #[cfg(target_os = "linux")]
    handle.run_on_main_thread(move || {
        use gtk::prelude::{FileChooserExt, NativeDialogExt};
        let parent = window.and_then(|window| window.gtk_window().ok());
        // Обычное окно выбора той среды, в которой работает человек.
        let dialog = gtk::FileChooserNative::new(
            Some(&say("Отправить файлы")),
            parent.as_ref(),
            gtk::FileChooserAction::Open,
            Some(&say("Отправить")),
            Some(&say("Отмена")),
        );
        dialog.set_select_multiple(true);
        let sender = std::cell::Cell::new(Some(sender));
        // Окно живёт, пока его кто-нибудь держит: до ответа это делает оно само.
        let holder = std::cell::RefCell::new(Some(dialog.clone()));
        dialog.connect_response(move |dialog, answer| {
            let accepted = answer == gtk::ResponseType::Accept;
            let files = if accepted { dialog.filenames() } else { Vec::new() };
            if let Some(sender) = sender.take() {
                let _ = sender.send(files);
            }
            holder.borrow_mut().take();
        });
        dialog.show();
    })?;
    #[cfg(any(windows, target_os = "macos"))]
    {
        let mut dialog = rfd::AsyncFileDialog::new().set_title(say("Отправить файлы"));
        if let Some(window) = &window {
            dialog = dialog.set_parent(window);
        }
        tokio::spawn(async move {
            let files = dialog.pick_files().await.unwrap_or_default();
            let _ = sender.send(files.iter().map(|file| file.path().to_owned()).collect());
        });
    }
    let files: Vec<PathBuf> = answer.await.context("окно выбора закрылось")?;
    Ok(files.into_iter().filter_map(picked).collect())
}

/// Свободное имя в «Загрузках».
pub async fn place_for(app: &App, name: &str) -> Result<Option<String>> {
    let paths = app.handle()?;
    let folder = paths.path().download_dir().or_else(|_| paths.path().home_dir())?;
    std::fs::create_dir_all(&folder)?;
    let place = free_place(&folder.join(file_name(name)));
    Ok(Some(place.to_str().context("Имя папки не прочитать")?.to_owned()))
}

/// Показывает файл в его папке. Сам он не открывается: прислать могли и программу.
pub async fn show(app: &App, place: &str) -> Result<()> {
    if !Path::new(place).exists() {
        anyhow::bail!("Файл удалили или перенесли");
    }
    app.handle()?.opener().reveal_item_in_dir(place).context("Папка не открылась")
}

pub fn drop_in(app: &App, paths: &[PathBuf]) {
    let files = paths.iter().filter_map(|path| {
        let size = path.metadata().ok().filter(std::fs::Metadata::is_file)?.len();
        let picked = picked(path.clone())?;
        Some((Dropped { name: picked.1.clone(), size }, picked))
    });
    let (shown, files): (Vec<_>, Vec<_>) = files.take(MAX_DROPPED).unzip();
    if files.is_empty() {
        return;
    }
    *app.dropped.lock() = files;
    if let Ok(handle) = app.handle() {
        let _ = handle.emit("dropped", shown);
    }
}
