//! Окно, трей, уведомления и обновления. Вся логика — в `p2c-core`.

mod app;
mod backup;
mod carry;
mod clip;
mod commands;
#[cfg(desktop)]
mod crash;
#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "android")]
mod java;
#[cfg(target_os = "android")]
mod logcat;
mod notify;
mod overlay;
#[cfg(desktop)]
mod reserve;
mod share;
#[cfg(desktop)]
mod tray;
mod update;
#[cfg(desktop)]
mod windows;
mod words;

use std::sync::Once;

use tauri::Manager;

use crate::app::App;

fn start_logging() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let filter = tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| "warn,p2call_lib=info,p2c_core=info,p2c_audio=info".into())
            // Движок звонков в подробных записях называет пароли посредников и чужие адреса.
            .add_directive("ntgcalls=warn".parse().expect("правило записано верно"));
        let log = tracing_subscriber::fmt().with_env_filter(filter);
        #[cfg(not(target_os = "android"))]
        log.with_writer(std::io::stderr).init();
        // Время и цвет logcat добавит сам.
        #[cfg(target_os = "android")]
        log.with_writer(|| logcat::Line).without_time().with_ansi(false).init();
    });
}

/// Без этого система выгружала бы свои библиотеки — звук, камеры, съёмку — вместе с последним
/// потоком, который ими пользовался, а ссылки на них остались бы и уронили приложение.
#[cfg(windows)]
fn keep_com_alive() {
    // SAFETY: вызов без условий; отпускать до конца программы не будем намеренно.
    if let Err(error) = unsafe { ::windows::Win32::System::Com::CoIncrementMTAUsage() } {
        tracing::warn!("библиотеки Windows: {error}");
    }
}

#[cfg(desktop)]
fn desktop_plugins(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    builder
        // Второй экземпляр испортил бы хранилище, поэтому просто показываем первый.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| tray::reveal(app)))
        .plugin(tauri_plugin_autostart::Builder::new().args([tray::AUTOSTART]).build())
        .plugin(tauri_plugin_updater::Builder::new().build())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "macos")]
    if let [_, word, id] = &std::env::args().collect::<Vec<_>>()[..]
        && word == p2c_core::key_update::TAKE
    {
        std::process::exit(p2c_core::key_update::take(id).is_err().into());
    }
    #[cfg(all(unix, desktop))]
    crash::keep_memory();
    start_logging();
    #[cfg(windows)]
    keep_com_alive();
    let builder = tauri::Builder::default();
    #[cfg(desktop)]
    let builder = desktop_plugins(builder);

    let running = builder
        .plugin(tauri_plugin_opener::init())
        .setup(|handle| {
            #[cfg(desktop)]
            crash::watch(&handle.path().app_data_dir()?);
            let app = App::boot(handle.path().app_data_dir()?)?;
            app.attach(handle.handle().clone());
            // Для проверки обновлений: у выпусков этого пути нет, иначе ключ выпросил бы кто угодно.
            #[cfg(all(target_os = "macos", debug_assertions))]
            if let Some(program) = std::env::var_os("P2CALL_NEXT") {
                let parcel = p2c_core::key_update::pack().expect("ключ не в связке");
                parcel.hand_over(program.as_ref())?;
            }
            #[cfg(target_os = "ios")]
            ios::start(&app);
            #[cfg(desktop)]
            {
                let window = handle.handle();
                if let Err(error) = tray::start(window, &app) {
                    tracing::warn!("значок у часов: {error:#}");
                }
                let by_system = std::env::args().any(|arg| arg == tray::AUTOSTART);
                let settings = app.core.settings();
                // Закрытому паролем приложению нужен человек, а из трея он об этом не узнает.
                let state = app.core.state();
                let waits = state.stage == p2c_core::Stage::Locked && state.locked;
                if by_system && settings.start_hidden && settings.tray && !waits {
                    tray::start_hidden(window);
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // На Android окно приходит и уходит, а приложение остаётся на связи.
            #[cfg(desktop)]
            match event {
                _ if window.label() != windows::MAIN => {
                    if let (tauri::WindowEvent::Destroyed, Some(app)) = (event, App::get()) {
                        app.tell_popped();
                    }
                }
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    let Some(app) = App::get() else { return };
                    if app.core.settings().tray && tray::has_host() {
                        api.prevent_close();
                        let _ = window.hide();
                        app.seen(false);
                    }
                }
                // Окно стрима не должно удерживать программу, которую закрыли.
                tauri::WindowEvent::Destroyed => window.app_handle().exit(0),
                tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) => {
                    if let Some(app) = App::get() {
                        share::drop_in(app, paths);
                    }
                }
                tauri::WindowEvent::Focused(focused) => {
                    if let Some(app) = App::get() {
                        app.seen(*focused);
                    }
                }
                _ => {}
            }
            #[cfg(mobile)]
            let _ = (window, event);
        })
        .invoke_handler(tauri::generate_handler![
            commands::ask,
            commands::frame,
            commands::packets,
            commands::photo,
            commands::face,
            commands::crest,
            commands::wall,
            commands::upload
        ])
        .build(tauri::generate_context!())
        .expect("не удалось запустить P2Call");
    #[cfg(target_os = "android")]
    let mut reopened = 0;
    running.run(move |_handle, event| match event {
        // Окно закрыли, а связь и уведомления остаются; окно появится, когда его откроют.
        #[cfg(target_os = "android")]
        tauri::RunEvent::ExitRequested { api, code: None, .. } => {
            api.prevent_exit();
        }
        #[cfg(target_os = "android")]
        tauri::RunEvent::ActivityRequested { activity_id, .. } => {
            reopened += 1;
            reopen(_handle, activity_id, reopened);
        }
        // Нажали на значок в Dock, а окно спрятано.
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen { .. } => tray::reveal(_handle),
        tauri::RunEvent::Exit => {
            // Кладём трубку сами, иначе собеседники ещё долго ждали бы нас.
            let Some(app) = App::get() else { return };
            tauri::async_runtime::block_on(async {
                let bye = app.core.voice().hang_up();
                let _ = tokio::time::timeout(std::time::Duration::from_secs(4), bye).await;
                app.core.say_bye().await;
            });
        }
        _ => {}
    });
}

/// Показывает интерфейс в новом окне Android: прошлое закрыли, а программа продолжала работать.
///
/// Имя у каждого окна своё. Система бывает открывает новое раньше, чем закроет прошлое, а wry
/// при закрытии снимает обработчики по имени: у тёзки пропала бы и сама страница.
#[cfg(target_os = "android")]
fn reopen(app: &tauri::AppHandle, activity: i32, number: u32) {
    let mut window = app.config().app.windows[0].clone();
    window.label = format!("{}-{number}", window.label);
    let built = tauri::WebviewWindowBuilder::from_config(app, &window)
        .and_then(|window| window.activity_id(activity).build());
    if let Err(error) = built {
        tracing::error!("новое окно: {error}");
    }
}
