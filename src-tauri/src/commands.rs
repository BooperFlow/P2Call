//! Всё, о чём интерфейс может попросить приложение.
//!
//! Команда одна, а просьбы перечислены здесь: чего нет в списке, того страница сделать не может.

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use p2c_core::shared::{NoiseSuppression, Preset, StreamQuality};
use p2c_core::{ChannelKind, Cue, Design, MediaServer, Nav, Settings, StreamRequest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri_plugin_opener::OpenerExt;
use uuid::Uuid;

use crate::app::App;
use crate::overlay;
use crate::share;
use crate::update;
use crate::words::say;

#[derive(Deserialize)]
#[serde(tag = "name", content = "args", rename_all = "snake_case", deny_unknown_fields)]
pub enum Ask {
    Start,
    State,
    Unlock,
    /// Пароль, который человек поставил на запуск приложения.
    UnlockWith {
        password: String,
    },
    /// Пустой `new` снимает пароль.
    LockWith {
        old: String,
        new: String,
    },
    // Базы: их имена возвращают первые две просьбы, а остальные принимают в `base`.
    AddBase {
        code: String,
    },
    /// То же самое, но адрес и публичный ключ введены по отдельности.
    AddProject {
        url: String,
        key: String,
    },
    BaseCode {
        base: String,
    },
    RenameBase {
        base: String,
        title: String,
    },
    ForgetBase {
        base: String,
    },
    /// Адрес — ссылка `turn:логин:пароль@адрес:порт` или просто адрес, а остальное рядом.
    SetMedia {
        base: String,
        address: String,
        user: String,
        password: String,
        always: bool,
    },
    AlwaysMedia {
        base: String,
        always: bool,
    },
    DropMedia {
        base: String,
    },
    // Без аккаунта: среди баз эта жизнь зовётся `p2c_core::OPEN`.
    StartOpen {
        name: String,
    },
    ForgetOpen,
    /// Снова работать здесь, а не на другом устройстве с тем же ключом.
    TakeKey,
    SetNodes {
        nodes: Vec<String>,
    },
    MakeLink,
    DropLink,
    /// Ссылка, которой открыли приложение.
    TakeInvite,
    UseLink {
        link: String,
    },
    /// Ищет QR-код в чёрно-белом кадре; яркость точек — в base64.
    Scan {
        width: usize,
        light: String,
    },
    /// Экран «Рядом»: пока он открыт, просьбу надо повторять.
    LookNear {
        on: bool,
    },
    MeetNear {
        id: String,
    },
    AnswerMeet {
        id: String,
        yes: bool,
    },
    /// Сохраняет копию в файл; `day` попадёт в его имя.
    MakeBackup {
        password: String,
        day: String,
        /// Вместе с перепиской из всех баз.
        whole: bool,
    },
    /// Просит переписку у остальных своих устройств.
    TakeHistory {
        base: String,
    },
    StopHistory {
        base: String,
    },
    /// Ответ своему устройству, которое просит переписку.
    GiveHistory {
        base: String,
        device: String,
        yes: bool,
    },
    /// Файл копии в base64.
    RestoreBackup {
        file: String,
        password: String,
    },
    /// `secret` — это код, а не слова из переписки. Ответ `false` — пусть копирует сама страница.
    Copy {
        text: String,
        secret: bool,
    },
    // Вход
    SignIn {
        base: String,
        login: String,
        password: String,
        /// Отправить пароль как есть: так входили до 0.11.0.
        #[serde(default)]
        plain: bool,
    },
    SignUp {
        base: String,
        login: String,
        password: String,
    },
    ChangePassword {
        base: String,
        old: String,
        new: String,
    },
    SignOut {
        base: String,
    },
    SetName {
        base: String,
        name: String,
    },
    /// Аватарка в base64; пусто — убрать.
    SetFace {
        base: String,
        data: Option<String>,
    },
    SetLook {
        base: String,
        tint: Option<u8>,
        about: String,
    },
    DeleteAccount {
        base: String,
    },
    OwnDevices {
        base: String,
    },
    RemoveDevice {
        base: String,
        device: String,
    },
    // Переписка
    AddContact {
        base: String,
        login: String,
    },
    OpenChat {
        base: String,
        user: String,
    },
    RemoveContact {
        base: String,
        user: String,
    },
    SetBlocked {
        base: String,
        user: String,
        blocked: bool,
    },
    /// Видят ли участники сервера наш сетевой адрес.
    ShowAddress {
        base: String,
        server: String,
        on: bool,
    },
    LetStrangers {
        on: bool,
    },
    HideAddress {
        base: String,
        user: String,
        hidden: bool,
    },
    Safety {
        base: String,
        user: String,
    },
    Trust {
        base: String,
        user: String,
        verified: bool,
        code: Option<String>,
    },
    History {
        base: String,
        chat: String,
        before: Option<usize>,
    },
    Send {
        base: String,
        chat: String,
        text: String,
    },
    /// Новый текст своего сообщения.
    EditMessage {
        base: String,
        chat: String,
        id: Uuid,
        text: String,
    },
    /// Удалить у всех.
    EraseMessage {
        base: String,
        chat: String,
        id: Uuid,
    },
    /// Удалить только на этом устройстве.
    HideMessage {
        base: String,
        chat: String,
        id: Uuid,
    },
    ForgetHistory {
        base: String,
        chat: String,
    },
    /// Через сколько секунд удалять новые сообщения; ноль — никогда.
    SetTimer {
        base: String,
        chat: String,
        seconds: u32,
    },
    // Фото и файлы: по имени их просить нельзя, выбирает всегда человек.
    /// Открывает системное окно выбора и отправляет выбранное.
    SendFiles {
        base: String,
        chat: String,
    },
    /// Отправляет то, что бросили на окно.
    SendDropped {
        base: String,
        chat: String,
    },
    DropDropped,
    /// Файлы, из которых не вышло убрать скрытые данные: отправить как есть или забыть.
    SendRaw {
        base: String,
        chat: String,
        yes: bool,
    },
    /// Картинка из буфера обмена, в base64.
    SendPicture {
        base: String,
        chat: String,
        name: String,
        data: String,
    },
    SaveFile {
        base: String,
        id: Uuid,
        title: String,
    },
    ResumeFile {
        base: String,
        id: Uuid,
        title: String,
    },
    PauseFile {
        base: String,
        id: Uuid,
    },
    ShowFile {
        base: String,
        id: Uuid,
    },
    /// Какой разговор перед глазами: `chat` пуст, если никакого.
    View {
        base: String,
        chat: Option<String>,
    },
    // Серверы
    CreateServer {
        base: String,
        title: String,
    },
    JoinServer {
        base: String,
        invite: String,
    },
    LeaveServer {
        base: String,
        server: String,
    },
    DeleteServer {
        base: String,
        server: String,
    },
    /// Картинка сервера в base64; пусто — убрать.
    SetCrest {
        base: String,
        server: String,
        data: Option<String>,
    },
    RenameServer {
        base: String,
        server: String,
        title: String,
    },
    /// Медиасервер для группы без базы: пустая ссылка — прежний сервер, без ссылки — забрать.
    LendMedia {
        server: String,
        link: Option<String>,
        hide: bool,
    },
    /// Видят ли новички группы без базы то, что написали до них.
    SharePast {
        server: String,
        on: bool,
    },
    RenewInvite {
        base: String,
        server: String,
    },
    RekeyServer {
        base: String,
        server: String,
    },
    Kick {
        base: String,
        server: String,
        user: String,
    },
    CreateChannel {
        base: String,
        server: String,
        title: String,
        kind: ChannelKind,
    },
    RenameChannel {
        base: String,
        channel: String,
        title: String,
    },
    DeleteChannel {
        base: String,
        channel: String,
    },
    // Разговор
    Call {
        base: String,
        user: String,
    },
    Accept,
    Decline,
    /// Продолжить здесь разговор с другого своего устройства.
    Resume {
        base: String,
    },
    Join {
        base: String,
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
    /// Android: куда можно отправить разговор.
    Routes,
    Route {
        id: String,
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
    /// Умеет ли страница сама распаковывать стримы и на сколько миллисекунд при этом отстаёт.
    Light {
        on: bool,
        delay: u32,
        #[serde(default)]
        h265: bool,
    },
    /// Компьютер не успел показать кадр стрима.
    Slow {
        key: String,
        late: u32,
    },
    /// Что можно показать и отдаст ли система свой звук.
    Screens,
    /// Чей звук можно отдать в стрим.
    Sounds,
    VideoSources,
    VideoCards,
    // Настройки
    /// Громкость голоса человека или его стрима.
    Volume {
        user: String,
        stream: bool,
        value: f32,
    },
    // Окно, из которого просят
    Window,
    #[cfg_attr(target_os = "ios", allow(dead_code))]
    Full {
        on: bool,
        /// Телефон: повернуть экран набок.
        #[cfg_attr(not(target_os = "android"), allow(dead_code))]
        wide: bool,
    },
    #[cfg_attr(mobile, allow(dead_code))]
    Pin {
        on: bool,
    },
    /// Стрим этого устройства — в отдельном окне.
    PopOut {
        device: String,
        pinned: bool,
    },
    PopIn {
        device: String,
    },
    CloseWindow,
    Settings,
    SetSettings {
        settings: Box<Settings>,
    },
    SetNav {
        nav: Nav,
    },
    SetDesign {
        design: Design,
    },
    /// Картинка для фона в base64; ответ — её номер.
    AddWall {
        data: String,
    },
    /// Дать послушать, как звучат действия.
    TryCue,
    /// Из чего выбирают в настройках звука. Отвечает сразу, а устройства — отдельно.
    Sound,
    Devices,
    MicTest {
        on: bool,
    },
    MicChannels,
    /// Человек что-то делает: закрываться паролем рано.
    Awake,
    /// Закрыть окно паролем сейчас.
    Cover,
    /// Android: какого цвета приложение у верхнего и нижнего края экрана.
    /// Цвета темы для оверлея.
    Paint {
        paint: overlay::Paint,
    },
    /// Что показать на странице оверлея.
    Overlay,
    /// Можно ли показывать оверлей; на Android с `ask` — открыть страницу, где это разрешают.
    OverlayAllowed {
        ask: bool,
    },
    /// Android: стрим таких размеров останется в окошке, если приложение свернуть; нули — никакой.
    KeepFilm {
        width: u16,
        height: u16,
    },
    Bars {
        top: String,
        bottom: String,
    },
    Autostart {
        on: Option<bool>,
    },
    Background {
        ask: bool,
    },
    /// Android: разрешён ли вызов на весь экран.
    RingScreen {
        ask: bool,
    },
    /// Записи о вылетах, если они были.
    Crashes,
    ForgetCrashes,
    CheckUpdate,
    InstallUpdate,
    OpenLink {
        url: String,
    },
    /// Выбранный язык; пусто — его ещё не выбирали.
    Language,
    /// `quiet` — страница только что открылась и уже на этом языке.
    SetLanguage {
        language: String,
        quiet: bool,
    },
}

#[derive(Serialize)]
struct Choice<T> {
    value: T,
    label: String,
    description: String,
}

impl Ask {
    /// Можно ли ответить, пока окно закрыто паролем: личного в этих ответах нет.
    fn is_harmless(&self) -> bool {
        matches!(
            self,
            Self::Start
                | Self::State
                | Self::Settings
                | Self::Language
                | Self::SetLanguage { .. }
                | Self::UnlockWith { .. }
                | Self::Bars { .. }
                | Self::KeepFilm { .. }
                | Self::Paint { .. }
                | Self::Light { .. }
        )
    }
}

/// Пока окно закрыто паролем, картинок и кадров страница не получает.
fn uncovered() -> Result<Arc<App>> {
    let app = App::get().context("приложение ещё запускается")?;
    anyhow::ensure!(!app.core.is_covered(), "приложение закрыто паролем");
    Ok(app.clone())
}

#[tauri::command]
pub async fn ask(window: tauri::WebviewWindow, ask: Ask) -> Result<Value, String> {
    let app = App::get().ok_or("приложение ещё запускается")?;
    mark(&ask);
    answer(app, &window, ask).await.map_err(|error| say(&p2c_core::explain(&error)))
}

/// Кадр видео, которого у зрителя ещё не было; пустой ответ — нового так и не дождались. Большой кадр приходит
/// отдельно под номером `letter`, если страница его назвала.
#[tauri::command]
pub async fn frame(
    window: tauri::WebviewWindow,
    key: String,
    viewer: String,
    width: u32,
    letter: u32,
) -> tauri::ipc::Response {
    let frame = match uncovered().ok() {
        Some(app) => app.core.voice().frame(&key, &viewer, width).await,
        None => Vec::new(),
    };
    // Один байт в ответ: кадр придёт или уже пришёл отдельно.
    let apart = crate::carry::carry(&window, letter, &frame).await;
    tauri::ipc::Response::new(if apart { vec![1] } else { frame })
}

/// Сжатые кадры стрима. Они малы и доходят обычным путём.
#[tauri::command]
pub async fn packets(key: String, viewer: String) -> tauri::ipc::Response {
    tauri::ipc::Response::new(match uncovered().ok() {
        Some(app) => app.core.voice().packets(&key, &viewer).await,
        None => Vec::new(),
    })
}

/// Аватарка человека; пустой ответ — её нет.
#[tauri::command]
pub async fn face(base: String, user: String) -> tauri::ipc::Response {
    let read = tokio::task::spawn_blocking(move || uncovered()?.core.face(&base, &user));
    let data = read.await.map_err(anyhow::Error::from).and_then(|data| data);
    tauri::ipc::Response::new(data.unwrap_or_default())
}

/// Картинка сервера; пустой ответ — её нет.
#[tauri::command]
pub async fn crest(base: String, server: String) -> tauri::ipc::Response {
    let read = tokio::task::spawn_blocking(move || uncovered()?.core.crest(&base, &server));
    let data = read.await.map_err(anyhow::Error::from).and_then(|data| data);
    tauri::ipc::Response::new(data.unwrap_or_default())
}

/// Картинка фона; пустой ответ — её нет.
#[tauri::command]
pub async fn wall(id: Uuid) -> tauri::ipc::Response {
    let read = tokio::task::spawn_blocking(move || uncovered()?.core.wall(id));
    let data = read.await.map_err(anyhow::Error::from).and_then(|data| data);
    tauri::ipc::Response::new(data.unwrap_or_default())
}

/// Фото из переписки, байт в байт; пустой ответ — его здесь нет.
#[tauri::command]
pub async fn photo(base: String, id: Uuid) -> tauri::ipc::Response {
    let read = tokio::task::spawn_blocking(move || uncovered()?.core.photo(&base, id));
    let data = read.await.map_err(anyhow::Error::from).and_then(|data| data);
    tauri::ipc::Response::new(data.unwrap_or_else(|error| {
        tracing::info!("фото: {error:#}");
        Vec::new()
    }))
}

/// Кусок файла, который человек выбрал на самой странице. Так бывает только на iPhone.
#[tauri::command]
pub async fn upload(request: tauri::ipc::Request<'_>) -> std::result::Result<(), String> {
    #[cfg(target_os = "ios")]
    return uncovered()
        .and_then(|app| share::take(&app, &request))
        .map_err(|error| say(&format!("{error:#}")));
    #[cfg(not(target_os = "ios"))]
    Err(format!("{} байт не нужны", request.headers().len()))
}

/// Начинает сохранять файл; `false` — человек не выбрал место.
async fn save_file(app: &App, base: &str, id: Uuid, title: &str) -> Result<Value> {
    let Some(place) = share::place_for(app, title).await? else { return Ok(json!(false)) };
    app.core.save_file(base, id, place).await?;
    Ok(json!(true))
}

async fn answer(app: &App, window: &tauri::WebviewWindow, ask: Ask) -> Result<Value> {
    let core = &app.core;
    let voice = core.voice();
    let done = Value::Null;
    if core.is_covered() && !ask.is_harmless() {
        anyhow::bail!("Приложение закрыто паролем");
    }
    Ok(match ask {
        Ask::Awake => json!(core.awake()),
        Ask::Cover => json!(core.cover().await?),
        Ask::Start => json!({
            "state": crate::app::told(core.state()),
            "platform": std::env::consts::OS,
            "version": env!("CARGO_PKG_VERSION"),
            "visible": app.is_visible(),
            "chat": if core.is_covered() { None } else { app.take_requested() },
            "update": update::state(app),
            "popped": popped(app),
            "can_pin": can_pin(),
        }),
        Ask::State => json!(crate::app::told(core.state())),
        Ask::Language => json!(crate::words::language()),
        Ask::SetLanguage { language, quiet } => {
            crate::words::choose(&language)?;
            app.new_language(quiet);
            done
        }
        Ask::Unlock => {
            core.unlock();
            done
        }
        Ask::UnlockWith { password } => json!(core.unlock_with(&password).await?),
        Ask::LockWith { old, new } => json!(core.lock_with(&old, &new).await?),

        Ask::AddBase { code } => json!(core.add_base(&code).await?),
        Ask::AddProject { url, key } => {
            json!(core.add_base(&p2c_core::connection_code(&url, &key)?).await?)
        }
        Ask::BaseCode { base } => json!(core.base_code(&base)?),
        Ask::RenameBase { base, title } => json!(core.rename_base(&base, &title)?),
        Ask::ForgetBase { base } => json!(core.forget_base(&base).await?),
        Ask::SetMedia { base, address, user, password, always } => {
            let server = MediaServer::parse(&address, &user, &password, always)?;
            json!(core.set_media(&base, Some(server)).await?)
        }
        Ask::AlwaysMedia { base, always } => json!(core.always_media(&base, always).await?),
        Ask::DropMedia { base } => json!(core.set_media(&base, None).await?),
        Ask::StartOpen { name } => json!(core.start_open(&name)?),
        Ask::ForgetOpen => json!(core.forget_open().await?),
        Ask::TakeKey => json!(core.take_key()?),
        Ask::SetNodes { nodes } => json!(core.set_nodes(&nodes)?),
        Ask::MakeLink => json!(core.make_link()?),
        Ask::Copy { text, secret } => json!(crate::clip::copy(text, secret).await?),
        Ask::DropLink => json!(core.drop_link()?),
        Ask::TakeInvite => json!(app.take_invite()),
        Ask::UseLink { link } => json!(core.use_link(&link)?),
        Ask::Scan { width, light } => {
            let light = crate::backup::read(&light)?;
            json!(
                tokio::task::spawn_blocking(move || crate::backup::find_code(width, &light))
                    .await?
            )
        }
        Ask::LookNear { on } => json!(core.look_near(on && app.is_shown())?),
        Ask::MeetNear { id } => json!(core.meet_near(&id)?),
        Ask::AnswerMeet { id, yes } => json!(core.answer_meet(&id, yes)?),
        Ask::MakeBackup { password, day, whole } => {
            let file = core.make_backup(&password, whole).await?;
            let place = crate::backup::save(app, &day, whole, file).await?;
            if place.is_some() {
                core.backup_saved()?;
            }
            json!(place)
        }
        Ask::TakeHistory { base } => json!(core.take_history(&base)?),
        Ask::StopHistory { base } => json!(core.stop_history(&base)?),
        Ask::GiveHistory { base, device, yes } => json!(core.give_history(&base, &device, yes)?),
        Ask::RestoreBackup { file, password } => {
            json!(core.restore_backup(crate::backup::read(&file)?, &password).await?)
        }

        Ask::SignIn { base, login, password, plain } => {
            json!(core.sign_in(&base, &login, &password, plain).await?)
        }
        Ask::ChangePassword { base, old, new } => {
            json!(core.change_password(&base, &old, &new).await?)
        }
        Ask::SignUp { base, login, password } => {
            json!(core.sign_up(&base, &login, &password).await?)
        }
        Ask::SignOut { base } => json!(core.sign_out(&base).await?),
        Ask::SetName { base, name } => json!(core.set_name(&base, &name).await?),
        Ask::SetFace { base, data } => {
            let data = data.map(|data| share::read_paste(&data)).transpose()?;
            json!(core.set_face(&base, data)?)
        }
        Ask::SetLook { base, tint, about } => json!(core.set_look(&base, tint, about)?),
        Ask::DeleteAccount { base } => json!(core.delete_account(&base).await?),
        Ask::OwnDevices { base } => json!(core.own_devices(&base).await?),
        Ask::RemoveDevice { base, device } => json!(core.remove_device(&base, &device).await?),

        Ask::AddContact { base, login } => json!(core.add_contact(&base, &login).await?),
        Ask::OpenChat { base, user } => json!(core.open_chat(&base, &user).await?),
        Ask::RemoveContact { base, user } => json!(core.remove_contact(&base, &user)?),
        Ask::SetBlocked { base, user, blocked } => {
            json!(core.set_blocked(&base, &user, blocked).await?)
        }
        Ask::ShowAddress { base, server, on } => json!(core.show_address(&base, &server, on)?),
        Ask::LetStrangers { on } => json!(core.let_strangers(on)?),
        Ask::HideAddress { base, user, hidden } => {
            json!(core.hide_address(&base, &user, hidden)?)
        }
        Ask::Safety { base, user } => json!(core.safety(&base, &user).await?),
        Ask::Trust { base, user, verified, code } => {
            json!(core.trust(&base, &user, verified, code.as_deref())?)
        }
        Ask::History { base, chat, before } => json!(core.history(&base, &chat, before)?),
        Ask::Send { base, chat, text } => json!(core.send(&base, &chat, &text).await?),
        Ask::EditMessage { base, chat, id, text } => {
            json!(core.edit(&base, &chat, id, &text).await?)
        }
        Ask::EraseMessage { base, chat, id } => json!(core.erase(&base, &chat, id).await?),
        Ask::HideMessage { base, chat, id } => json!(core.hide(&base, &chat, id)?),
        Ask::ForgetHistory { base, chat } => json!(core.forget_history(&base, &chat)?),
        Ask::SetTimer { base, chat, seconds } => {
            json!(core.set_timer(&base, &chat, seconds).await?)
        }
        Ask::SendFiles { base, chat } => {
            json!(core.send_files(&base, &chat, share::pick(app).await?).await?)
        }
        Ask::SendDropped { base, chat } => {
            json!(core.send_files(&base, &chat, app.take_dropped()).await?)
        }
        Ask::SendRaw { base, chat, yes } => json!(core.send_raw(&base, &chat, yes).await?),
        Ask::DropDropped => json!(app.take_dropped().is_empty()),
        Ask::SendPicture { base, chat, name, data } => {
            json!(core.send_picture(&base, &chat, &name, share::read_paste(&data)?).await?)
        }
        Ask::SaveFile { base, id, title } => save_file(app, &base, id, &title).await?,
        Ask::ResumeFile { base, id, title } => match core.resume_file(&base, id)? {
            true => json!(true),
            false => save_file(app, &base, id, &title).await?,
        },
        Ask::PauseFile { base, id } => json!(core.pause_file(&base, id)?),
        Ask::ShowFile { base, id } => {
            json!(share::show(app, &core.file_place(&base, id)?).await?)
        }
        // Пока окно спрятано, ничего не прочитано, что бы ни было на нём открыто.
        Ask::View { base, chat } => {
            let place = chat.filter(|_| app.is_visible()).map(|chat| (base, chat));
            json!(core.view(place)?)
        }

        Ask::CreateServer { base, title } => json!(core.create_server(&base, &title).await?),
        Ask::JoinServer { base, invite } => json!(core.join_server(&base, &invite).await?),
        Ask::LeaveServer { base, server } => json!(core.leave_server(&base, &server).await?),
        Ask::DeleteServer { base, server } => json!(core.delete_server(&base, &server).await?),
        Ask::SetCrest { base, server, data } => {
            let data = data.map(|data| share::read_paste(&data)).transpose()?;
            json!(core.set_crest(&base, &server, data).await?)
        }
        Ask::RenameServer { base, server, title } => {
            json!(core.rename_server(&base, &server, &title).await?)
        }
        Ask::LendMedia { server, link, hide } => {
            json!(core.lend_media(&server, link.as_deref(), hide).await?)
        }
        Ask::SharePast { server, on } => json!(core.share_past(&server, on)?),
        Ask::RekeyServer { base, server } => json!(core.rekey_server(&base, &server).await?),
        Ask::RenewInvite { base, server } => json!(core.renew_invite(&base, &server).await?),
        Ask::Kick { base, server, user } => json!(core.kick(&base, &server, &user).await?),
        Ask::CreateChannel { base, server, title, kind } => {
            json!(core.create_channel(&base, &server, &title, kind).await?)
        }
        Ask::RenameChannel { base, channel, title } => {
            json!(core.rename_channel(&base, &channel, &title).await?)
        }
        Ask::DeleteChannel { base, channel } => json!(core.delete_channel(&base, &channel).await?),

        Ask::Call { base, user } => json!(voice.call(&base, &user).await?),
        Ask::Accept => json!(voice.accept().await?),
        Ask::Decline => json!(voice.decline().await?),
        Ask::Resume { base } => json!(voice.resume(&base).await?),
        Ask::Join { base, server, channel } => json!(voice.join(&base, &server, &channel).await?),
        Ask::Leave => json!(voice.hang_up().await),
        Ask::Mute { on } => json!(voice.mute(on).await?),
        Ask::Deafen { on } => json!(voice.deafen(on).await?),
        #[cfg(target_os = "android")]
        Ask::Routes => {
            serde_json::from_str(&tokio::task::spawn_blocking(p2c_core::routes).await??)?
        }
        #[cfg(not(target_os = "android"))]
        Ask::Routes => json!([]),
        Ask::Route { id } => {
            voice.route(id);
            done
        }
        Ask::Camera { device } => json!(voice.camera(device).await?),
        Ask::Stream { request } => json!(voice.stream(request).await?),
        Ask::Watch { device, on } => json!(voice.watch(&device, on).await?),
        Ask::Light { on, delay, h265 } => {
            voice.light(on, delay, h265);
            done
        }
        Ask::Slow { key, late } => {
            voice.slow(&key, late);
            done
        }
        Ask::Screens => {
            let sounds = tokio::task::spawn_blocking(p2c_core::sounds);
            json!({
                "screens": named(json!(voice.screens().await?)),
                "sounds": named(json!(sounds.await?)),
            })
        }
        Ask::Sounds => named(json!(tokio::task::spawn_blocking(p2c_core::sounds).await?)),
        Ask::VideoSources => named(json!(voice.video_sources().await?)),
        Ask::VideoCards => json!(voice.video_cards().await?),

        Ask::Volume { user, stream, value } => json!(core.set_volume(&user, stream, value)?),
        Ask::Window | Ask::Full { .. } | Ask::Pin { .. } | Ask::CloseWindow => {
            steer(window, ask).await?
        }
        Ask::PopOut { device, pinned } => pop_out(app, &device, pinned)?,
        Ask::PopIn { device } => pop_in(app, &device)?,
        // Что закреплено и кому какая громкость, на закрытом экране знать незачем.
        Ask::Settings if core.is_covered() => json!(Settings {
            nav: Default::default(),
            volumes: Default::default(),
            stream_volumes: Default::default(),
            ..core.settings()
        }),
        Ask::Settings => json!(core.settings()),
        Ask::SetSettings { settings } => {
            core.set_settings(*settings)?;
            app.guard_screen();
            overlay::refresh(app);
            done
        }
        Ask::SetNav { nav } => json!(core.set_nav(nav)?),
        Ask::SetDesign { design } => json!(core.set_design(design)?),
        Ask::AddWall { data } => json!(core.add_wall(&share::read_paste(&data)?)?),
        Ask::TryCue => json!(voice.audio.play(Cue::Message, core.settings().cues.volume)),
        Ask::Sound => sound(),
        Ask::Devices => json!(tokio::task::spawn_blocking(p2c_core::list_devices).await?),
        Ask::MicTest { on } => json!(voice.audio.set_mic_test(on)),
        Ask::Paint { paint } => {
            anyhow::ensure!(paint.is_sound(), "это не цвета");
            overlay::paint(app, paint);
            done
        }
        Ask::Overlay => json!(overlay::shown()),
        Ask::OverlayAllowed { ask } => json!(overlay::allowed(ask).await?),
        Ask::KeepFilm { width: _width, height: _height } => {
            #[cfg(target_os = "android")]
            crate::notify::keep_film(_width.into(), _height.into()).await?;
            done
        }
        Ask::Bars { top, bottom } => {
            let (_top, _bottom) = (paint(&top)?, paint(&bottom)?);
            #[cfg(target_os = "android")]
            crate::notify::bars_on(_top, _bottom).await?;
            #[cfg(target_os = "ios")]
            crate::ios::bars_on(app, _top, _bottom)?;
            done
        }
        Ask::MicChannels => {
            // Закрытый микрофон спрашивает звуковой сервер, а он может и помолчать.
            let voice = voice.clone();
            json!(tokio::task::spawn_blocking(move || voice.audio.microphone_channels()).await?)
        }
        Ask::Autostart { on } => autostart(app, on)?,
        Ask::Background { ask } => background(ask).await?,
        Ask::RingScreen { ask } => ring_screen(ask).await?,
        Ask::Crashes => crashes(),
        Ask::ForgetCrashes => {
            #[cfg(desktop)]
            crate::crash::forget()?;
            done
        }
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

/// Переводит названия источников, которые придумало само приложение: «Экран 1», «Звук компьютера».
fn named(mut value: Value) -> Value {
    match &mut value {
        Value::Array(list) => list.iter_mut().for_each(|one| *one = named(one.take())),
        Value::Object(fields) => {
            for (key, one) in fields.iter_mut() {
                *one = match one {
                    Value::String(text) if ["name", "problem"].contains(&key.as_str()) => {
                        json!(say(text))
                    }
                    _ => named(one.take()),
                };
            }
        }
        _ => {}
    }
    value
}

/// Устройства, пресеты и виды шумоподавления для настроек.
fn sound() -> Value {
    let presets = Preset::ALL.map(|preset| Choice {
        value: preset.processing(),
        label: say(preset.label()),
        description: say(preset.description()),
    });
    let noise = NoiseSuppression::ALL.map(|noise| Choice {
        value: noise,
        label: say(noise.label()),
        description: say(noise.description()),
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
        json!({ "value": quality, "label": say(&format!("{height}p, {fps} к/с")) })
    });
    json!({ "presets": presets, "noise": noise, "qualities": qualities })
}

#[cfg(desktop)]
fn crashes() -> Value {
    json!(crate::crash::report())
}

/// О вылетах на телефоне Android рассказывает сам.
#[cfg(mobile)]
fn crashes() -> Value {
    json!("")
}

/// Отмечает то, на чём бывают вылеты.
#[cfg(desktop)]
fn mark(ask: &Ask) {
    let step = match ask {
        Ask::Screens => "список экранов",
        Ask::Stream { request: Some(_) } => "начало стрима",
        Ask::Stream { request: None } => "конец стрима",
        Ask::Watch { on: true, .. } => "просмотр стрима",
        Ask::Watch { on: false, .. } => "конец просмотра",
        Ask::PopOut { .. } => "окно стрима",
        Ask::PopIn { .. } | Ask::CloseWindow => "закрытие окна стрима",
        Ask::Camera { .. } => "камера",
        Ask::VideoSources => "список камер",
        Ask::VideoCards => "видеокарты",
        Ask::Devices => "звуковые устройства",
        Ask::Call { .. } | Ask::Join { .. } | Ask::Accept | Ask::Resume { .. } => {
            "начало разговора"
        }
        Ask::Leave => "конец разговора",
        _ => return,
    };
    crate::crash::step(step);
}

#[cfg(mobile)]
fn mark(_: &Ask) {}

/// Цвет страницы `#rrggbb` для Android.
fn paint(color: &str) -> Result<i32> {
    let digits = color.strip_prefix('#').filter(|digits| digits.len() == 6);
    let color = digits.and_then(|digits| u32::from_str_radix(digits, 16).ok());
    Ok((color.context("это не цвет")? | 0xff00_0000) as i32)
}

#[cfg(desktop)]
fn autostart(app: &App, on: Option<bool>) -> Result<Value> {
    let handle = app.handle()?;
    if let Some(on) = on {
        crate::tray::set_autostart(&handle, on)?;
    }
    use tauri_plugin_autostart::ManagerExt;
    Ok(json!(handle.autolaunch().is_enabled().unwrap_or(false)))
}

/// Android сам поднимает приложение после перезагрузки.
#[cfg(mobile)]
fn autostart(_: &App, _: Option<bool>) -> Result<Value> {
    Ok(json!(true))
}

#[cfg(desktop)]
fn popped(app: &App) -> Vec<String> {
    app.handle().map(|handle| crate::windows::popped(&handle)).unwrap_or_default()
}

#[cfg(desktop)]
use crate::windows::can_pin;

#[cfg(mobile)]
fn can_pin() -> bool {
    false
}

#[cfg(desktop)]
fn pop_in(app: &App, device: &str) -> Result<Value> {
    Ok(json!(crate::windows::pop_in(app, device)?))
}

#[cfg(mobile)]
fn pop_in(_: &App, _: &str) -> Result<Value> {
    Ok(Value::Null)
}

/// На телефоне окно одно.
#[cfg(mobile)]
fn popped(_: &App) -> Vec<String> {
    Vec::new()
}

#[cfg(desktop)]
fn pop_out(app: &App, device: &str, pinned: bool) -> Result<Value> {
    Ok(json!(crate::windows::pop_out(app, device, pinned)?))
}

#[cfg(mobile)]
fn pop_out(_: &App, _: &str, _: bool) -> Result<Value> {
    bail!("На телефоне окно одно")
}

#[cfg(desktop)]
async fn steer(window: &tauri::WebviewWindow, ask: Ask) -> Result<Value> {
    match ask {
        Ask::Full { on, .. } => window.set_fullscreen(on)?,
        Ask::Pin { on } => window.set_always_on_top(on)?,
        Ask::CloseWindow => window.close()?,
        _ => return crate::windows::look(window),
    }
    Ok(Value::Null)
}

#[cfg(target_os = "ios")]
async fn steer(_: &tauri::WebviewWindow, _: Ask) -> Result<Value> {
    Ok(Value::Null)
}

#[cfg(target_os = "android")]
async fn steer(_: &tauri::WebviewWindow, ask: Ask) -> Result<Value> {
    if let Ask::Full { on, wide } = ask {
        crate::notify::full_screen(on, wide).await?;
    }
    Ok(Value::Null)
}

/// Пускает ли система вызов на весь экран; `ask` — попросить об этом человека.
async fn ring_screen(_ask: bool) -> Result<Value> {
    #[cfg(target_os = "android")]
    return Ok(json!(crate::notify::ring_screen(_ask).await?));
    #[cfg(not(target_os = "android"))]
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
        let page = [
            include_str!("../../ui/app.js"),
            include_str!("../../ui/dialogs.js"),
            include_str!("../../ui/open.js"),
            include_str!("../../ui/tiles.js"),
            include_str!("../../ui/stream.js"),
            include_str!("../../ui/video.js"),
        ];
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
