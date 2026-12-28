//! Оверлей в Windows: прозрачное окно поверх всех, сквозь которое проходят нажатия.
//!
//! Игра в исключительном полноэкранном режиме рисует мимо системы, и поверх неё не видно ничьих
//! окон. Встраиваться в чужую игру мы не станем: на это ругается защита от читеров.

use std::sync::OnceLock;

use anyhow::Result;
use p2c_core::Corner;
use tauri::utils::config::BackgroundThrottlingPolicy;
use tauri::window::Color;
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};
use tokio::sync::watch;

use super::Scene;
use crate::app::App;

const LABEL: &str = "overlay";
/// Размеры строки и окна — те же, что в `.over-row` на странице.
const WIDTH: f64 = 280.0;
const ROW: f64 = 42.0;
const EDGE: f64 = 16.0;

pub async fn allowed(_: bool) -> Result<bool> {
    Ok(true)
}

/// Окно создают и двигают по очереди и не в главном потоке: из него Windows этого не даёт.
pub fn show(_: &App, scene: Option<Scene>) {
    static WISH: OnceLock<watch::Sender<Option<Scene>>> = OnceLock::new();
    let wish = WISH.get_or_init(|| {
        let (sender, mut wish) = watch::channel(None);
        tauri::async_runtime::spawn(async move {
            while wish.changed().await.is_ok() {
                let scene = wish.borrow_and_update().clone();
                let Some(handle) = App::get().and_then(|app| app.handle().ok()) else { continue };
                if let Err(error) = settle(&handle, scene) {
                    tracing::warn!("оверлей: {error:#}");
                }
            }
        });
        sender
    });
    wish.send_replace(scene);
}

fn settle(handle: &AppHandle, scene: Option<Scene>) -> Result<()> {
    let old = handle.get_webview_window(LABEL);
    let Some(scene) = scene else {
        // Вместе с окном уходит и его память.
        return Ok(old.map_or(Ok(()), |window| window.destroy())?);
    };
    let window = match old {
        Some(window) => window,
        None => open(handle)?,
    };
    place(&window, &scene)?;
    handle.emit_to(LABEL, "overlay", &scene)?;
    Ok(())
}

fn open(handle: &AppHandle) -> Result<WebviewWindow> {
    let hidden = App::get().is_some_and(|app| app.is_screen_hidden());
    let window = WebviewWindowBuilder::new(handle, LABEL, WebviewUrl::App("overlay.html".into()))
        .title("P2Call")
        .transparent(true)
        .background_color(Color(0, 0, 0, 0))
        .decorations(false)
        .shadow(false)
        .resizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .focusable(false)
        .focused(false)
        .content_protected(hidden)
        .background_throttling(BackgroundThrottlingPolicy::Disabled)
        .inner_size(WIDTH, ROW)
        .build()?;
    window.set_ignore_cursor_events(true)?;
    Ok(window)
}

fn place(window: &WebviewWindow, scene: &Scene) -> Result<()> {
    let Some(screen) = window.primary_monitor()? else { return Ok(()) };
    let lines = scene.rows.len() + usize::from(scene.more > 0);
    let size = LogicalSize::new(WIDTH, ROW * lines as f64);
    window.set_size(size)?;
    let size = size.to_physical::<i32>(screen.scale_factor());
    let edge = (EDGE * screen.scale_factor()) as i32;
    let (start, full) = (screen.position(), screen.size());
    let right = matches!(scene.corner, Corner::TopRight | Corner::BottomRight);
    let below = matches!(scene.corner, Corner::BottomLeft | Corner::BottomRight);
    let x = if right { full.width as i32 - size.width - edge } else { edge };
    let y = if below { full.height as i32 - size.height - edge } else { edge };
    window.set_position(PhysicalPosition::new(start.x + x, start.y + y))?;
    Ok(())
}
