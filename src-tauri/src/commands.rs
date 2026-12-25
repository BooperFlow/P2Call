//! Всё, о чём интерфейс может попросить приложение.
//!
//! Команда одна, а просьбы перечислены здесь: чего нет в списке, того страница сделать не может.

use anyhow::{Context, Result, bail};
use p2c_core::shared::{NoiseSuppression, Preset, StreamQuality};
use p2c_core::{ChannelKind, Settings, StreamRequest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri_plugin_opener::OpenerExt;

use crate::app::App;
use crate::update;

#[derive(Deserialize)]
#[serde(tag = "name", content = "args", rename_all = "snake_case", deny_unknown_fields)]
pub enum Ask {
    Start,
    State,
    Unlock,
    // Вход
    SetServer {
        code: String,
    },
    /// То же самое, но адрес и публичный ключ введены по отдельности.
    SetProject {
        url: String,
        key: String,
    },
    ServerCode,
    ForgetServer,
    SignIn {
        login: String,
        password: String,
    },
    SignUp {
        login: String,
        password: String,
    },
    SignOut,
    SetName {
        name: String,
    },
    DeleteAccount,
    OwnDevices,
    RemoveDevice {
        device: String,
    },
    // Переписка
    AddContact {
        login: String,
    },
    OpenChat {
        user: String,
    },
    RemoveContact {
        user: String,
    },
    SetBlocked {
        user: String,
        blocked: bool,
    },
    Safety {
        user: String,
    },
    Trust {
        user: String,
        verified: bool,
    },
    History {
        chat: String,
        before: Option<usize>,
    },
    Send {
        chat: String,
        text: String,
    },
    ForgetHistory {
        chat: String,
    },
    View {
        chat: Option<String>,
    },
    // Серверы
    CreateServer {
        title: String,
    },
    JoinServer {
        invite: String,
    },
    LeaveServer {
        server: String,
    },
    DeleteServer {
        server: String,
    },
    RenameServer {
        server: String,
        title: String,
    },
    RenewInvite {
        server: String,
    },
    Kick {
        server: String,
        user: String,
    },
    CreateChannel {
        server: String,
        title: String,
        kind: ChannelKind,
    },
    DeleteChannel {
        channel: String,
    },
    // Разговор
    Call {
        user: String,
    },
    Accept,
    Decline,
    /// Продолжить здесь разговор с другого своего устройства.
    Resume,
    Join {
        server: String,
        channel: String,
    },
    Leave,
    Mute {
        on: bool,
    },
    Deafen {
        on: bool,
    },
    Camera {
        device: Option<String>,
    },
    Stream {
        request: Option<StreamRequest>,
    },
    Watch {
        device: String,
        on: bool,
    },
    VideoSources,
    // Настройки
    Settings,
    SetSettings {
        settings: Box<Settings>,
    },
    Sound,
    MicTest {
        on: bool,
    },
    Autostart {
        on: Option<bool>,
    },
    Background {
        ask: bool,
    },
    CheckUpdate,
    InstallUpdate,
    OpenLink {
        url: String,
    },
}

#[derive(Serialize)]
struct Choice<T> {
    value: T,
    label: &'static str,
    description: &'static str,
}

#[tauri::command]
pub async fn ask(ask: Ask) -> Result<Value, String> {
    let app = App::get().ok_or("приложение ещё запускается")?;
    answer(app, ask).await.map_err(|error| p2c_core::explain(&error))
}

/// Кадр видео новее `after`; пустой ответ — нового нет.
#[tauri::command]
pub async fn frame(key: String, after: u32, width: u32) -> tauri::ipc::Response {
    let frame = App::get().map(|app| app.core.voice().frame(&key, after, width));
    tauri::ipc::Response::new(frame.unwrap_or_default())
}

async fn answer(app: &App, ask: Ask) -> Result<Value> {
    let core = &app.core;
    let voice = core.voice();
    let done = Value::Null;
    Ok(match ask {
        Ask::Start => json!({
            "state": core.state(),
            "platform": std::env::consts::OS,
            "version": env!("CARGO_PKG_VERSION"),
            "visible": app.is_visible(),
            "chat": app.take_requested(),
            "update": update::state(app),
        }),
        Ask::State => json!(core.state()),
        Ask::Unlock => {
            core.unlock();
            done
        }

        Ask::SetServer { code } => json!(core.set_server(&code).await?),
        Ask::SetProject { url, key } => {
            json!(core.set_server(&p2c_core::connection_code(&url, &key)?).await?)
        }
        Ask::ServerCode => json!(core.server_code()?),
        Ask::ForgetServer => json!(core.forget_server().await?),
        Ask::SignIn { login, password } => json!(core.sign_in(&login, &password).await?),
        Ask::SignUp { login, password } => json!(core.sign_up(&login, &password).await?),
        Ask::SignOut => json!(core.sign_out().await?),
        Ask::SetName { name } => json!(core.set_name(&name).await?),
        Ask::DeleteAccount => json!(core.delete_account().await?),
        Ask::OwnDevices => json!(core.own_devices().await?),
        Ask::RemoveDevice { device } => json!(core.remove_device(&device).await?),

        Ask::AddContact { login } => json!(core.add_contact(&login).await?),
        Ask::OpenChat { user } => json!(core.open_chat(&user).await?),
        Ask::RemoveContact { user } => json!(core.remove_contact(&user)?),
        Ask::SetBlocked { user, blocked } => json!(core.set_blocked(&user, blocked).await?),
        Ask::Safety { user } => json!(core.safety(&user).await?),
        Ask::Trust { user, verified } => json!(core.trust(&user, verified)?),
        Ask::History { chat, before } => json!(core.history(&chat, before)?),
        Ask::Send { chat, text } => json!(core.send(&chat, &text).await?),
        Ask::ForgetHistory { chat } => json!(core.forget_history(&chat)?),
        // Пока окно спрятано, ничего не прочитано, что бы ни было на нём открыто.
        Ask::View { chat } => json!(core.view(chat.filter(|_| app.is_visible()))?),

        Ask::CreateServer { title } => json!(core.create_server(&title).await?),
        Ask::JoinServer { invite } => json!(core.join_server(&invite).await?),
        Ask::LeaveServer { server } => json!(core.leave_server(&server).await?),
        Ask::DeleteServer { server } => json!(core.delete_server(&server).await?),
        Ask::RenameServer { server, title } => json!(core.rename_server(&server, &title).await?),
        Ask::RenewInvite { server } => json!(core.renew_invite(&server).await?),
        Ask::Kick { server, user } => json!(core.kick(&server, &user).await?),
        Ask::CreateChannel { server, title, kind } => {
            json!(core.create_channel(&server, &title, kind).await?)
        }
        Ask::DeleteChannel { channel } => json!(core.delete_channel(&channel).await?),

        Ask::Call { user } => json!(voice.call(&user).await?),
        Ask::Accept => json!(voice.accept().await?),
        Ask::Decline => json!(voice.decline().await?),
        Ask::Resume => json!(voice.resume().await?),
        Ask::Join { server, channel } => json!(voice.join(&server, &channel).await?),
        Ask::Leave => json!(voice.hang_up().await),
        Ask::Mute { on } => json!(voice.mute(on).await?),
        Ask::Deafen { on } => json!(voice.deafen(on).await?),
        Ask::Camera { device } => json!(voice.camera(device).await?),
        Ask::Stream { request } => json!(voice.stream(request).await?),
        Ask::Watch { device, on } => json!(voice.watch(&device, on).await?),
        Ask::VideoSources => json!(voice.video_sources().await?),

        Ask::Settings => json!(core.settings()),
        Ask::SetSettings { settings } => json!(core.set_settings(*settings)?),
        Ask::Sound => sound().await?,
        Ask::MicTest { on } => json!(voice.audio.set_mic_test(on)),
        Ask::Autostart { on } => autostart(app, on)?,
        Ask::Background { ask } => background(ask).await?,
        Ask::CheckUpdate => json!(update::check(app).await?),
        Ask::InstallUpdate => json!(update::install(app).await?),
        Ask::OpenLink { url } => {
            // Ссылку прислал собеседник: открываем только обычные адреса сайтов.
            if !url.starts_with("https://") && !url.starts_with("http://") {
                bail!("Такие ссылки не открываются");
            }
            app.handle()?.opener().open_url(url, None::<&str>).context("Ссылка не открылась")?;
            done
        }
    })
}

/// Устройства, пресеты и виды шумоподавления для настроек.
async fn sound() -> Result<Value> {
    let devices = tokio::task::spawn_blocking(p2c_core::list_devices).await?;
    let presets = Preset::ALL.map(|preset| Choice {
        value: preset.processing(),
        label: preset.label(),
        description: preset.description(),
    });
    let noise = NoiseSuppression::ALL.map(|noise| Choice {
        value: noise,
        label: noise.label(),
        description: noise.description(),
    });
    let qualities = [
        StreamQuality::P480F30,
        StreamQuality::P720F30,
        StreamQuality::P720F60,
        StreamQuality::P1080F30,
        StreamQuality::P1080F60,
    ]
    .map(|quality| {
        let (_, height, fps) = quality.dimensions();
        json!({ "value": quality, "label": format!("{height}p, {fps} к/с") })
    });
    Ok(json!({ "devices": devices, "presets": presets, "noise": noise, "qualities": qualities }))
}

#[cfg(not(target_os = "android"))]
fn autostart(app: &App, on: Option<bool>) -> Result<Value> {
    let handle = app.handle()?;
    if let Some(on) = on {
        crate::tray::set_autostart(&handle, on)?;
    }
    use tauri_plugin_autostart::ManagerExt;
    Ok(json!(handle.autolaunch().is_enabled().unwrap_or(false)))
}

/// Android сам поднимает приложение после перезагрузки.
#[cfg(target_os = "android")]
fn autostart(_: &App, _: Option<bool>) -> Result<Value> {
    Ok(json!(true))
}

/// Разрешает ли система держать связь в фоне; `ask` — попросить об этом человека.
async fn background(_ask: bool) -> Result<Value> {
    #[cfg(target_os = "android")]
    {
        use crate::notify;
        let allowed = notify::background_allowed().await?;
        return Ok(json!(if allowed || !_ask {
            allowed
        } else {
            notify::allow_background().await?
        }));
    }
    #[cfg(not(target_os = "android"))]
    Ok(json!(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Просьбы в том виде, в каком их пишет страница: `please("mute", { on: !call.muted })`.
    fn asked(source: &str) -> Vec<(String, Vec<String>)> {
        let mut found = Vec::new();
        for start in ["please(\"", "ask(\""] {
            for rest in source.split(start).skip(1) {
                let (name, rest) = rest.split_once('"').unwrap();
                let fields = rest.strip_prefix(", { ").map(|rest| {
                    // Поля верхнего уровня: вложенные объекты и вызовы пропускаем.
                    let (mut depth, mut fields, mut field) = (0, Vec::new(), String::new());
                    for letter in rest.chars() {
                        match letter {
                            '{' | '(' | '[' => depth += 1,
                            '}' | ')' | ']' if depth == 0 => break,
                            '}' | ')' | ']' => depth -= 1,
                            ',' if depth == 0 => fields.push(std::mem::take(&mut field)),
                            _ if depth == 0 => field.push(letter),
                            _ => {}
                        }
                    }
                    fields.push(field);
                    let names = fields.iter().map(|field| field.split(':').next().unwrap());
                    names.map(|name| name.trim().to_owned()).collect()
                });
                found.push((name.to_owned(), fields.unwrap_or_default()));
            }
        }
        found
    }

    #[test]
    fn the_page_asks_only_for_what_exists() {
        let page = [include_str!("../../ui/app.js"), include_str!("../../ui/dialogs.js")];
        let asked: Vec<_> = page.iter().flat_map(|source| asked(source)).collect();
        assert!(asked.len() > 50, "нашлось просьб: {}", asked.len());
        for (name, fields) in asked {
            let complaint = |args: Value| {
                let ask = match args.as_object().is_some_and(|args| args.is_empty()) {
                    true if fields.is_empty() => json!({ "name": name }),
                    _ => json!({ "name": name, "args": args }),
                };
                serde_json::from_value::<Ask>(ask).err().map(|e| e.to_string()).unwrap_or_default()
            };
            for field in &fields {
                let args = serde_json::Map::from_iter([(field.clone(), json!(null))]);
                let text = complaint(args.into());
                assert!(!text.contains("unknown"), "{name}, поле {field}: {text}");
            }
            let text = complaint(json!({}));
            assert!(!text.contains("unknown"), "{name}: {text}");
            if let Some(field) = text.strip_prefix("missing field `") {
                let field = field.split('`').next().unwrap();
                assert!(fields.iter().any(|known| known == field), "{name}: забыто поле {field}");
            } else {
                assert!(text.is_empty() || !fields.is_empty(), "{name}: {text}");
            }
        }
    }
}
