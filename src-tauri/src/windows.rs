//! Окна на компьютере: главное и отдельные окна со стримами.

use anyhow::{Context, Result};
use serde_json::{Value, json};
use tauri::utils::config::BackgroundThrottlingPolicy;
use tauri::window::Color;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::app::App;

pub const MAIN: &str = "main";
/// Имя окна со стримом: дальше идёт устройство того, кто его показывает.
const STREAM: &str = "stream-";

/// Умеет ли система держать окно поверх других по просьбе программы. Wayland не умеет.
pub fn can_pin() -> bool {
    cfg!(windows) || std::env::var_os("WAYLAND_DISPLAY").is_none()
}

/// Чьи стримы сейчас в отдельных окнах.
pub fn popped(app: &AppHandle) -> Vec<String> {
    let windows = app.webview_windows();
    windows.keys().filter_map(|label| label.strip_prefix(STREAM)).map(str::to_owned).collect()
}

/// Открывает стрим в своём окне, а если оно уже есть — показывает его.
pub fn pop_out(app: &App, device: &str, pinned: bool) -> Result<()> {
    let handle = app.handle()?;
    let label = format!("{STREAM}{device}");
    if let Some(window) = handle.get_webview_window(&label) {
        window.set_always_on_top(pinned)?;
        window.unminimize()?;
        return Ok(window.set_focus()?);
    }
    let call = app.core.state().call.context("Разговор уже закончился")?;
    let person = call.people.iter().find(|one| one.device == device && one.stream.is_some());
    let name = &person.context("Этот стрим сейчас не идёт")?.person.name;
    let window = WebviewWindowBuilder::new(&handle, &label, WebviewUrl::App("stream.html".into()))
        .title(format!("{name}: {}", crate::words::say("стрим")))
        .inner_size(800.0, 450.0)
        .min_inner_size(240.0, 135.0)
        .background_color(Color(0, 0, 0, 255))
        .background_throttling(BackgroundThrottlingPolicy::Disabled)
        .content_protected(app.is_screen_hidden())
        .always_on_top(pinned)
        .build()?;
    let _ = window.set_focus();
    app.tell_popped();
    Ok(())
}

/// Возвращает стрим в главное окно.
pub fn pop_in(app: &App, device: &str) -> Result<()> {
    if let Some(window) = app.handle()?.get_webview_window(&format!("{STREAM}{device}")) {
        window.close()?;
    }
    Ok(())
}

/// Закрывает окна стримов, которые кончились.
pub fn close_ended(app: &AppHandle, live: &[&str]) {
    for (label, window) in app.webview_windows() {
        if label.strip_prefix(STREAM).is_some_and(|device| !live.contains(&device)) {
            let _ = window.close();
        }
    }
}

/// Что умеет и как сейчас стоит окно, из которого спросили.
pub fn look(window: &WebviewWindow) -> Result<Value> {
    Ok(json!({
        "device": window.label().strip_prefix(STREAM),
        "full": window.is_fullscreen()?,
        "pinned": window.is_always_on_top()?,
        "can_pin": can_pin(),
    }))
}
