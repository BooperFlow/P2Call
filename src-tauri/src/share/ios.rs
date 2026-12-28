//! iPhone. Снимки и файлы выбирают в самой странице: система открывает для этого своё окно и отдаёт
//! ей только выбранное. Полученное лежит в папке P2Call приложения «Файлы».

use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use p2c_core::{file_name, free_place};
use parking_lot::Mutex;
use tauri::Manager;
use tauri::ipc::{InvokeBody, Request};
use tauri_plugin_opener::OpenerExt;

use super::Picked;
use crate::app::App;

/// Сколько хранить копии отправленного: собеседник мог их ещё не забрать.
const KEEP: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Файл, который страница передаёт по кускам, и сколько его уже есть.
static COMING: Mutex<Option<(PathBuf, u64)>> = Mutex::new(None);

pub async fn pick(_: &App) -> Result<Vec<Picked>> {
    bail!("файлы выбирает сама страница")
}

/// Папка, которую человек видит в «Файлах».
pub fn folder(app: &App) -> Result<PathBuf> {
    Ok(app.handle()?.path().document_dir()?)
}

pub async fn place_for(app: &App, name: &str) -> Result<Option<String>> {
    let folder = folder(app)?;
    std::fs::create_dir_all(&folder)?;
    let place = free_place(&folder.join(file_name(name)));
    Ok(Some(place.to_str().context("Имя папки не прочитать")?.to_owned()))
}

pub async fn show(app: &App, place: &str) -> Result<()> {
    if !Path::new(place).exists() {
        bail!("Файл удалили или перенесли");
    }
    let mut address = tauri::Url::from_file_path(place)
        .map_err(|()| anyhow::anyhow!("непонятное место файла"))?
        .to_string();
    // Под этим именем адрес понимает приложение «Файлы».
    address.replace_range(.."file".len(), "shareddocuments");
    app.handle()?.opener().open_url(address, None::<&str>).context("Папка не открылась")
}

fn sent(app: &App) -> Result<PathBuf> {
    Ok(app.handle()?.path().app_cache_dir()?.join("sent"))
}

/// Убирает старые копии отправленного.
pub fn tidy(app: &App) -> Result<()> {
    for one in std::fs::read_dir(sent(app)?)? {
        let one = one?;
        if one.metadata()?.modified()?.elapsed().is_ok_and(|age| age > KEEP) {
            std::fs::remove_dir_all(one.path())?;
        }
    }
    Ok(())
}

/// Кусок файла, который человек выбрал на странице.
pub fn take(app: &App, request: &Request<'_>) -> Result<()> {
    let InvokeBody::Raw(data) = request.body() else { bail!("это не файл") };
    let header = |name: &str| {
        let value = request.headers().get(name).context("неполная просьба")?;
        anyhow::Ok(value.to_str()?.to_owned())
    };
    let (at, last) = (header("at")?.parse::<u64>()?, header("last")? == "1");
    let mut coming = COMING.lock();
    if at == 0 {
        // Имя приходит закодированным: в заголовках бывают только латинские буквы.
        let name = tauri::Url::parse(&format!("p2call:///?{}", header("name")?))?;
        let name = name.query_pairs().next().context("нет имени")?.0.into_owned();
        let folder = sent(app)?.join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&folder)?;
        let place = folder.join(file_name(&name));
        std::fs::File::create_new(&place)?;
        *coming = Some((place, 0));
    }
    let (place, size) = coming.as_mut().context("файл ещё не начат")?;
    ensure!(at == *size, "куски пришли не по порядку");
    let mut file = std::fs::OpenOptions::new().write(true).open(&*place)?;
    file.seek(SeekFrom::Start(at))?;
    file.write_all(data)?;
    *size += data.len() as u64;
    if last {
        let place = std::mem::take(place);
        *coming = None;
        let name = place.file_name().context("нет имени")?.to_string_lossy().into_owned();
        app.dropped.lock().push((place.to_str().context("нет места")?.to_owned(), name));
    }
    Ok(())
}
