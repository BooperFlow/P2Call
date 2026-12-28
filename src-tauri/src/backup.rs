//! Файл с резервной копией и QR-код со ссылкой: то, что приходит извне и уходит наружу.

use anyhow::{Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use crate::app::App;

/// Копия с перепиской и фото бывает большой, но целиком проходит через страницу.
const MAX_FILE: usize = 128 << 20;
const MAX_FRAME: usize = 2048 * 2048;

pub fn read(file: &str) -> Result<Vec<u8>> {
    if file.len() > MAX_FILE {
        bail!("Это не резервная копия P2Call");
    }
    Ok(STANDARD.decode(file)?)
}

fn file_name(day: &str, whole: bool) -> Result<String> {
    let good = day.len() == 10 && day.bytes().all(|b| b.is_ascii_digit() || b == b'-');
    if !good {
        bail!("непонятная дата");
    }
    let name = if whole { "P2Call-переписка" } else { "P2Call-друзья" };
    Ok(format!("{}-{day}", crate::words::say(name)))
}

/// Кладёт файл в «Загрузки», на iPhone — в папку P2Call, и говорит, куда именно. Прежние копии не затирает.
#[cfg(not(target_os = "android"))]
pub async fn save(app: &App, day: &str, whole: bool, data: Vec<u8>) -> Result<Option<String>> {
    use anyhow::Context;
    use std::io::Write;
    #[cfg(not(target_os = "ios"))]
    use tauri::Manager;

    let name = file_name(day, whole)?;
    #[cfg(not(target_os = "ios"))]
    let paths = app.handle()?;
    #[cfg(target_os = "ios")]
    let folder = crate::share::folder(app)?;
    #[cfg(not(target_os = "ios"))]
    let folder = paths.path().download_dir().or_else(|_| paths.path().home_dir())?;
    let saved = tokio::task::spawn_blocking(move || -> Result<_> {
        std::fs::create_dir_all(&folder)?;
        for number in 1..100 {
            let mark = if number == 1 { String::new() } else { format!(" ({number})") };
            let path = folder.join(format!("{name}{mark}.p2call"));
            match std::fs::File::create_new(&path) {
                Ok(mut file) => {
                    file.write_all(&data).and_then(|()| file.sync_all())?;
                    return Ok(path);
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error).context("Файл не сохранился"),
            }
        }
        bail!("В «Загрузках» слишком много копий за этот день")
    });
    Ok(Some(saved.await??.display().to_string()))
}

/// Спрашивает, куда сохранить. `None` — человек передумал.
#[cfg(target_os = "android")]
pub async fn save(_: &App, day: &str, whole: bool, data: Vec<u8>) -> Result<Option<String>> {
    let name = format!("{}.p2call", file_name(day, whole)?);
    Ok(crate::notify::save_file(&name, data).await?.then_some(name))
}

/// Текст QR-кода на кадре камеры.
pub fn find_code(width: usize, light: &[u8]) -> Option<String> {
    if width == 0 || light.len() > MAX_FRAME || !light.len().is_multiple_of(width) {
        return None;
    }
    let height = light.len() / width;
    let mut image =
        rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y| light[y * width + x]);
    image.detect_grids().into_iter().find_map(|grid| Some(grid.decode().ok()?.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_reads_the_code_that_the_app_draws() {
        let text = format!("p2call:{}", "aB3_-xYz".repeat(9));
        let rows = p2c_core::qr_code(&text).unwrap();
        let (cell, edge) = (5, 24);
        let width = rows.len() * cell + edge * 2;
        // Кадр камеры не бывает чисто чёрным и белым.
        let mut light = vec![210u8; width * (width + 40)];
        for (y, row) in rows.iter().enumerate() {
            for (x, _) in row.bytes().enumerate().filter(|(_, mark)| *mark == b'1') {
                for at in 0..cell * cell {
                    let (dx, dy) = (at % cell, at / cell);
                    light[(edge + y * cell + dy) * width + edge + x * cell + dx] = 45;
                }
            }
        }
        light.iter_mut().enumerate().for_each(|(at, point)| *point += (at % 7) as u8 * 3);
        assert_eq!(find_code(width, &light), Some(text));
        assert_eq!(find_code(0, &light), None);
        assert_eq!(find_code(100, &[1; 250]), None);
        assert_eq!(find_code(64, &[9; 64 * 64]), None);
    }

    #[test]
    fn file_name_takes_only_a_date() {
        assert_eq!(file_name("2026-12-25", false).unwrap(), "P2Call-друзья-2026-12-25");
        assert_eq!(file_name("2026-12-25", true).unwrap(), "P2Call-переписка-2026-12-25");
        for bad in ["", "../../etc/x", "2026/12/25", "2026-12-255"] {
            assert!(file_name(bad, false).is_err(), "{bad}");
        }
    }
}
