//! Значок у часов и всё, что касается окна на компьютере: показать, спрятать, счётчик.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::time::Duration;

use anyhow::{Context, Result};
use tauri::image::Image;
use tauri::menu::{Menu, MenuBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, UserAttentionType};
use tauri_plugin_autostart::ManagerExt;

use crate::app::App;
use crate::windows::MAIN;
use crate::words::say;

/// С этим ключом программу запускает система, а не человек.
pub const AUTOSTART: &str = "--autostart";
const ID: &str = "main";

/// Есть ли кому показывать значок. В Windows и macOS есть всегда.
static HOST: AtomicBool = AtomicBool::new(cfg!(any(windows, target_os = "macos")));
static UNREAD: AtomicU32 = AtomicU32::new(0);
/// Номер вызова, о котором сейчас мигаем; ноль — не мигаем.
static FLASH: AtomicU32 = AtomicU32::new(0);

fn menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    MenuBuilder::new(app)
        .text("open", say("Открыть P2Call"))
        .text("mute", say("Включить или выключить микрофон"))
        .separator()
        .text("quit", say("Выйти"))
        .build()
}

/// Меню на новом языке.
pub fn rename(app: &AppHandle) -> Result<()> {
    let tray = app.tray_by_id(ID).context("значка нет")?;
    Ok(tray.set_menu(Some(menu(app)?))?)
}

pub fn start(app: &AppHandle, app_state: &Arc<App>) -> Result<()> {
    let menu = menu(app)?;
    let core = app_state.core.clone();
    TrayIconBuilder::with_id(ID)
        .icon(app.default_window_icon().context("нет значка программы")?.clone())
        .tooltip("P2Call")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| match event.id().as_ref() {
            "open" => reveal(app),
            "mute" => {
                let core = core.clone();
                tauri::async_runtime::spawn(async move {
                    let call = core.state().call;
                    if let Some(call) = call
                        && let Err(error) = core.voice().mute(!call.muted).await
                    {
                        tracing::warn!("микрофон: {error:#}");
                    }
                });
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                reveal(tray.app_handle());
            }
        })
        .build(app)?;
    // Рабочий стол может включить показ значков и позже: например, расширением.
    tauri::async_runtime::spawn(async {
        for pause in [2, 10, 30].into_iter().chain(std::iter::repeat(300)) {
            look_for_host().await;
            tokio::time::sleep(Duration::from_secs(pause)).await;
        }
    });
    Ok(())
}

pub fn has_host() -> bool {
    HOST.load(Relaxed)
}

/// В Linux значок показывает рабочий стол, и умеет это не каждый.
#[cfg(target_os = "linux")]
pub async fn look_for_host() -> bool {
    const WATCHER: &str = "org.kde.StatusNotifierWatcher";
    let ask = async {
        let bus = zbus::Connection::session().await?;
        let answer = bus
            .call_method(
                Some(WATCHER),
                "/StatusNotifierWatcher",
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(WATCHER, "IsStatusNotifierHostRegistered"),
            )
            .await?;
        let value: zbus::zvariant::OwnedValue = answer.body().deserialize()?;
        anyhow::Ok(bool::try_from(value)?)
    };
    let found = tokio::time::timeout(Duration::from_secs(2), ask).await;
    let found = matches!(found, Ok(Ok(true)));
    HOST.store(found, Relaxed);
    found
}

#[cfg(any(windows, target_os = "macos"))]
pub async fn look_for_host() -> bool {
    true
}

/// Показывает окно, где бы оно ни было: свёрнуто, спрятано или под другими.
pub fn reveal(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN) {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Прячет окно при запуске вместе с системой. Если значка у часов так и не появилось,
/// возвращает окно: иначе программу было бы не найти.
pub fn start_hidden(app: &AppHandle) {
    let Some(window) = app.get_webview_window(MAIN) else { return };
    let _ = window.hide();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        for _ in 0..6 {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if look_for_host().await {
                return;
            }
        }
        let shown = app.clone();
        let _ = app.run_on_main_thread(move || reveal(&shown));
    });
}

/// Включает или выключает запуск вместе с системой.
pub fn set_autostart(app: &AppHandle, on: bool) -> Result<()> {
    let launcher = app.autolaunch();
    if launcher.is_enabled().unwrap_or(false) == on {
        return Ok(());
    }
    if on { launcher.enable() } else { launcher.disable() }
        .context("Не получилось изменить автозапуск")
}

/// Число непрочитанных: в заголовке окна, подсказке и точкой на значке.
pub fn set_unread(app: &AppHandle, count: u32) {
    if UNREAD.swap(count, Relaxed) == count {
        return;
    }
    let title = match count {
        0 => "P2Call".to_owned(),
        count => format!("({count}) P2Call"),
    };
    let icon = app.default_window_icon().map(|icon| draw(icon, count > 0));
    if let Some(tray) = app.tray_by_id(ID) {
        let _ = tray.set_icon(icon.clone());
        let _ = tray.set_tooltip(Some(&title));
    }
    if let Some(window) = app.get_webview_window(MAIN) {
        let _ = window.set_title(&title);
        #[cfg(windows)]
        let _ = window.set_overlay_icon((count > 0).then(dot));
    }
}

/// Подсвечивает приложение, пока идёт входящий вызов: кнопка в панели задач и значок у часов.
pub fn flash(on: bool) {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let turn = if on { NEXT.fetch_add(1, Relaxed).max(1) } else { 0 };
    FLASH.store(turn, Relaxed);
    let Some(app) = App::get().and_then(|app| app.handle().ok()) else { return };
    if let Some(window) = app.get_webview_window(MAIN) {
        let _ = window.request_user_attention(on.then_some(UserAttentionType::Critical));
    }
    if !on {
        return;
    }
    // Спрятанного окна в панели задач нет, а значок у часов виден всегда.
    tauri::async_runtime::spawn(async move {
        let mut lit = false;
        loop {
            lit = FLASH.load(Relaxed) == turn && !lit;
            let marked = lit || UNREAD.load(Relaxed) > 0;
            if let Some(tray) = app.tray_by_id(ID) {
                let _ = tray.set_icon(app.default_window_icon().map(|icon| draw(icon, marked)));
            }
            if FLASH.load(Relaxed) != turn {
                return;
            }
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
    });
}

fn draw(icon: &Image, marked: bool) -> Image<'static> {
    if marked { with_dot(icon) } else { icon.clone().to_owned() }
}

/// Красный кружок с мягким краем; `cover` — насколько он закрывает точку.
fn cover(x: f32, y: f32, centre: (f32, f32), radius: f32) -> f32 {
    let distance = ((x - centre.0).powi(2) + (y - centre.1).powi(2)).sqrt();
    (radius - distance + 0.5).clamp(0.0, 1.0)
}

const RED: [f32; 3] = [240.0, 80.0, 74.0];

fn with_dot(icon: &Image) -> Image<'static> {
    let (width, height) = (icon.width(), icon.height());
    let mut pixels = icon.rgba().to_vec();
    let radius = width as f32 * 0.27;
    let centre = (width as f32 - radius, height as f32 - radius);
    for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (index as u32 % width, index as u32 / width);
        let cover = cover(x as f32 + 0.5, y as f32 + 0.5, centre, radius);
        for (channel, red) in pixel.iter_mut().zip(RED) {
            *channel = (f32::from(*channel) * (1.0 - cover) + red * cover) as u8;
        }
        pixel[3] = pixel[3].max((cover * 255.0) as u8);
    }
    Image::new_owned(pixels, width, height)
}

/// Кружок на кнопке в панели задач Windows.
#[cfg(any(windows, test))]
fn dot() -> Image<'static> {
    const SIDE: u32 = 32;
    with_dot_only(SIDE)
}

#[cfg(any(windows, test))]
fn with_dot_only(side: u32) -> Image<'static> {
    let half = side as f32 / 2.0;
    let pixels = (0..side * side)
        .flat_map(|index| {
            let (x, y) = ((index % side) as f32 + 0.5, (index / side) as f32 + 0.5);
            let alpha = cover(x, y, (half, half), half - 1.0) * 255.0;
            [RED[0] as u8, RED[1] as u8, RED[2] as u8, alpha as u8]
        })
        .collect();
    Image::new_owned(pixels, side, side)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unread_dot_sits_in_the_corner() {
        let icon = Image::new_owned(vec![0; 32 * 32 * 4], 32, 32);
        let marked = with_dot(&icon);
        let pixel = |x: usize, y: usize| &marked.rgba()[(y * 32 + x) * 4..][..4];
        assert_eq!(pixel(23, 23), [240, 80, 74, 255]);
        assert_eq!(pixel(3, 3), [0, 0, 0, 0], "остальной значок не тронут");
        assert_eq!(dot().rgba()[(16 * 32 + 16) * 4 + 3], 255);
        assert_eq!(dot().rgba()[3], 0, "угол прозрачный");
    }
}
