//! Вход и вызов функций базы.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use parking_lot::RwLock;
use reqwest::{RequestBuilder, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::{Closed, Connection, TLS};

/// Писем туда не бывает: зона .invalid зарезервирована стандартом.
const DOMAIN: &str = "p2call.invalid";
/// За сколько до конца обновлять пропуск.
const MARGIN: u64 = 90;

/// Вход, сохранённый между запусками.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    access_token: String,
    refresh_token: String,
    /// Секунды с 1970 года по часам этого устройства.
    expires_at: u64,
    pub user: String,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Session(скрыто)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub status: u16,
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {} {}", self.status, self.code, self.message)
    }
}

impl std::error::Error for ApiError {}

impl ApiError {
    /// Вход больше не действует: сменили пароль, удалили аккаунт или отозвали пропуск.
    fn ends_session(&self) -> bool {
        matches!(
            self.code.as_str(),
            "refresh_token_not_found"
                | "refresh_token_already_used"
                | "session_not_found"
                | "session_expired"
                | "user_not_found"
                | "user_banned"
                | "invalid_grant"
        )
    }
}

/// Небольшая открытая страница. Ни ключей, ни имён с просьбой не уходит.
pub async fn read_page(url: &str) -> Result<String> {
    const MOST: usize = 1 << 20;
    let http = reqwest::Client::builder()
        .tls_backend_preconfigured((**TLS).clone())
        .https_only(true)
        .timeout(Duration::from_secs(20))
        .user_agent("P2Call")
        .build()?;
    let mut page = http.get(url).send().await?.error_for_status()?;
    let mut text = Vec::new();
    while let Some(part) = page.chunk().await? {
        anyhow::ensure!(text.len() + part.len() <= MOST, "страница слишком большая");
        text.extend_from_slice(&part);
    }
    Ok(String::from_utf8(text)?)
}

type OnSession = Box<dyn Fn(Option<&Session>) + Send + Sync>;

pub struct Client {
    http: reqwest::Client,
    server: Connection,
    session: RwLock<Option<Session>>,
    /// Обновляет пропуск кто-то один: второй раз тот же ключ обновления не примут.
    refreshing: Mutex<()>,
    on_session: OnSession,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

impl Client {
    /// `on_session` зовётся при каждой перемене входа: его надо сохранить.
    pub fn new(
        server: Connection,
        session: Option<Session>,
        on_session: OnSession,
    ) -> Result<Arc<Self>> {
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured((**TLS).clone())
            .https_only(server.url.starts_with("https://"))
            // Ключ и пропуск уходят только на указанный сервер.
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(10))
            .pool_idle_timeout(Duration::from_secs(60))
            // Адрес мог смениться: по старому соединению ответа не будет никогда.
            .http2_keep_alive_interval(Duration::from_secs(3))
            .http2_keep_alive_timeout(Duration::from_secs(3))
            .user_agent("P2Call")
            .build()?;
        Ok(Arc::new(Self {
            http,
            server,
            session: RwLock::new(session),
            refreshing: Mutex::default(),
            on_session,
        }))
    }

    pub fn server(&self) -> &Connection {
        &self.server
    }

    pub fn user(&self) -> Option<String> {
        self.session.read().as_ref().map(|session| session.user.clone())
    }

    fn store(&self, session: Option<Session>) {
        *self.session.write() = session;
        (self.on_session)(self.session.read().as_ref());
    }

    fn post(&self, path: &str) -> RequestBuilder {
        self.http.post(format!("{}{path}", self.server.url)).header("apikey", &self.server.key)
    }

    // ---------------------------------------------------------------- вход

    /// Тот ли это сервер и готов ли он. Вход не нужен.
    pub async fn version(&self) -> Result<u32> {
        answer(self.post("/rest/v1/rpc/p2call_version").json(&json!({}))).await
    }

    pub async fn sign_up(&self, login: &str, password: &str) -> Result<()> {
        self.enter("/auth/v1/signup", login, password).await
    }

    pub async fn sign_in(&self, login: &str, password: &str) -> Result<()> {
        self.enter("/auth/v1/token?grant_type=password", login, password).await
    }

    /// Меняет пароль. Остальные устройства сервер после этого попросит войти заново.
    pub async fn set_password(&self, password: &str) -> Result<()> {
        let token = self.token().await?;
        let request = self.http.put(format!("{}/auth/v1/user", self.server.url));
        let request = request.header("apikey", &self.server.key).bearer_auth(token);
        answer::<Value>(request.json(&json!({ "password": password }))).await.map(drop)
    }

    async fn enter(&self, path: &str, login: &str, password: &str) -> Result<()> {
        let body = json!({ "email": format!("{login}@{DOMAIN}"), "password": password });
        let granted: Value = answer(self.post(path).json(&body)).await?;
        if granted["access_token"].is_null() {
            bail!(
                "Сервер просит подтвердить почту. Владельцу надо выключить «Confirm email» \
                 в настройках входа Supabase"
            );
        }
        self.store(Some(parse_session(granted)?));
        Ok(())
    }

    pub async fn sign_out(&self) {
        if let Ok(token) = self.token().await {
            let request = self.post("/auth/v1/logout?scope=local").bearer_auth(token);
            // Нет сети — не повод не выйти на этом устройстве.
            let _ = tokio::time::timeout(Duration::from_secs(5), request.send()).await;
        }
        self.store(None);
    }

    /// Действующий пропуск; если он на исходе, сначала обновляет.
    pub async fn token(&self) -> Result<String> {
        self.fresh_token(None).await
    }

    /// `rejected` — пропуск, который сервер только что не принял.
    async fn fresh_token(&self, rejected: Option<&str>) -> Result<String> {
        let current = |session: &RwLock<Option<Session>>| {
            let session = session.read();
            let session = session.as_ref()?;
            let good = session.expires_at > now() + MARGIN
                && Some(session.access_token.as_str()) != rejected;
            good.then(|| session.access_token.clone())
        };
        if let Some(token) = current(&self.session) {
            return Ok(token);
        }
        let _guard = self.refreshing.lock().await;
        if let Some(token) = current(&self.session) {
            return Ok(token);
        }
        let refresh = self.session.read().as_ref().map(|session| session.refresh_token.clone());
        let refresh = refresh.context("Вы не вошли в аккаунт")?;
        let request = self
            .post("/auth/v1/token?grant_type=refresh_token")
            .json(&json!({ "refresh_token": refresh }));
        match answer::<Value>(request).await {
            Ok(granted) => {
                let session = parse_session(granted)?;
                let token = session.access_token.clone();
                self.store(Some(session));
                Ok(token)
            }
            Err(error) => {
                if error.downcast_ref::<ApiError>().is_some_and(ApiError::ends_session) {
                    self.store(None);
                }
                Err(error)
            }
        }
    }

    // ---------------------------------------------------------------- функции базы

    pub async fn call<T: DeserializeOwned>(&self, function: &str, arguments: Value) -> Result<T> {
        let path = format!("/rest/v1/rpc/{function}");
        let token = self.token().await?;
        let request = |token: &str| self.post(&path).bearer_auth(token).json(&arguments);
        match answer(request(&token)).await {
            // Часы устройства могли врать, и пропуск кончился раньше, чем мы думали.
            Err(error)
                if error.downcast_ref::<ApiError>().is_some_and(|error| error.status == 401) =>
            {
                let token = self.fresh_token(Some(&token)).await?;
                answer(request(&token)).await
            }
            other => other,
        }
    }
}

fn parse_session(granted: Value) -> Result<Session> {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    Ok(Session {
        access_token: text(&granted["access_token"]).context("в ответе нет пропуска")?,
        refresh_token: text(&granted["refresh_token"]).context("в ответе нет ключа обновления")?,
        expires_at: now() + granted["expires_in"].as_u64().unwrap_or(3600),
        user: text(&granted["user"]["id"]).context("в ответе нет пользователя")?,
    })
}

async fn answer<T: DeserializeOwned>(request: RequestBuilder) -> Result<T> {
    // Адрес сервера в текст ошибки не попадает: её могут кому-нибудь показать.
    let response = request.send().await.map_err(reqwest::Error::without_url)?;
    let status = response.status();
    let body = response.bytes().await.map_err(reqwest::Error::without_url)?;
    if status.is_success() {
        // У функций без результата ответ пустой.
        let body =
            if status == StatusCode::NO_CONTENT || body.is_empty() { &b"null"[..] } else { &body };
        return serde_json::from_slice(body).context("непонятный ответ сервера");
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let first = |names: &[&str]| {
        names.iter().find_map(|name| body[*name].as_str()).unwrap_or_default().to_owned()
    };
    Err(ApiError {
        status: status.as_u16(),
        code: first(&["error_code", "code", "error"]),
        message: first(&["msg", "message", "error_description"]),
    }
    .into())
}

/// Понятное объяснение ошибки.
/// База старше приложения: такой функции в ней ещё нет.
pub fn is_missing(error: &anyhow::Error) -> bool {
    error.downcast_ref::<ApiError>().is_some_and(|error| error.code == "PGRST202")
}

pub fn explain(error: &anyhow::Error) -> String {
    if let Some(Closed(code)) = error.downcast_ref::<Closed>() {
        let (code, status) = ((*code).to_owned(), 503);
        return explain(&ApiError { status, message: code.clone(), code }.into());
    }
    if let Some(error) = error.downcast_ref::<ApiError>() {
        let known = |text: &str| error.code == text || error.message.contains(text);
        let text = match () {
            _ if known("invalid_credentials") => "Неверный логин или пароль",
            _ if known("user_already_exists") => "Этот логин уже занят",
            _ if known("weak_password") => "Сервер не принял такой пароль: выберите другой",
            _ if known("same_password") => "Новый пароль совпадает со старым",
            _ if known("reauthentication_needed") => {
                "Вы вошли слишком давно. Выйдите, войдите снова и смените пароль"
            }
            _ if known("home_refused") => {
                "Код подключения больше не действует: попросите у владельца базы новый"
            }
            _ if known("home_silent") => {
                "База не отвечает. Проверьте, включён ли компьютер или телефон, на котором она живёт"
            }
            _ if known("signup_disabled") => "Владелец сервера закрыл регистрацию",
            _ if known("over_request_rate_limit") || known("too_fast") || error.status == 429 => {
                "Слишком часто. Подождите минуту и попробуйте снова"
            }
            _ if known("bad_invite") => "Приглашение не действует: проверьте код",
            _ if known("server_full") => "На этом сервере больше нет мест",
            _ if known("not_member") => "Вас нет на этом сервере",
            _ if known("owner_only") => "Это может только владелец сервера",
            _ if known("owner_stays") => "Владелец не может выйти: сервер можно только удалить",
            _ if known("too_many") => "Достигнут предел: удалите что-нибудь лишнее",
            // База живёт у владельца сервера, и обновляет её только он.
            _ if known("PGRST202") && !known("p2call_version") && !known("register_device") => {
                "База этого сервера старее приложения. Её владельцу нужно один раз выполнить обновление из раздела «Настройка Supabase» на GitHub"
            }
            _ if known("PGRST202") => "Сервер не настроен: в базе нет функций P2Call",
            _ if known("Invalid API key") || known("no_authorization") => {
                "Ключ сервера не подходит: проверьте код подключения"
            }
            _ if error.status >= 500 => "Сервер сейчас недоступен",
            _ => return format!("Сервер отказал: {error}"),
        };
        return text.to_owned();
    }
    if let Some(error) = error.downcast_ref::<reqwest::Error>() {
        return match () {
            _ if error.is_timeout() => "Сервер не ответил вовремя",
            _ if error.is_connect() => "Нет связи с сервером: проверьте интернет",
            _ => "Связь с сервером прервалась",
        }
        .to_owned();
    }
    format!("{error:#}")
}
