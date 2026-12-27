//! Код подключения: адрес сервера и его публичный ключ одной строкой.
//!
//! В репозиторий и релизы он не попадает: его один раз вводит каждый пользователь.

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use url::{Host, Url};

const PREFIX: &str = "p2call1.";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    #[serde(rename = "u")]
    pub url: String,
    #[serde(rename = "k")]
    pub key: String,
    /// Отпечаток сертификата. Есть только у баз из P2Call Media.
    #[serde(rename = "c", default, skip_serializing_if = "Option::is_none")]
    pub print: Option<String>,
    /// Как её назвал владелец.
    #[serde(rename = "n", default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Как добраться до базы, которая живёт в P2Call Media: по той же ссылке, что и до медиасервера.
#[derive(Clone, PartialEq, Eq)]
pub struct Home {
    pub user: String,
    pub password: String,
    pub host: String,
    pub print: [u8; 32],
}

const HOME: &str = "p2call://";

/// Ключ не должен попасть в журнал даже случайно.
impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Connection(скрыто)")
    }
}

impl Connection {
    pub fn new(url: &str, key: &str) -> Result<Self> {
        let address = parse_address(url.trim())?;
        // Без шифрования — только в своей сети: в интернете пароль прочитал бы любой по дороге.
        match address.scheme() {
            "https" => {}
            "http" if is_near(&address) => {}
            _ => bail!(
                "Адрес сервера должен начинаться с https://. По http:// можно подключиться только \
                 к серверу в своей сети"
            ),
        }
        if !address.username().is_empty() || address.password().is_some() {
            bail!("В адресе сервера не должно быть имени и пароля");
        }
        let key = key.trim();
        if key.is_empty() || !key.is_ascii() || key.contains(char::is_whitespace) {
            bail!("Ключ сервера записан с ошибкой");
        }
        if is_secret(key) {
            bail!(
                "Это секретный ключ: с ним доступна вся база. Никому его не отправляйте и \
                 перевыпустите в Supabase, а сюда вставьте публичный (publishable)"
            );
        }
        let url = address.origin().ascii_serialization();
        Ok(Self { url, key: key.to_owned(), print: None, title: None })
    }

    pub fn parse(code: &str) -> Result<Self> {
        let code: String = code.split_whitespace().collect();
        let body = code.strip_prefix(PREFIX).context("Код подключения начинается с «p2call1.»")?;
        let broken = "Код подключения скопирован не полностью";
        let json = URL_SAFE_NO_PAD.decode(body).context(broken)?;
        let parts: Self = serde_json::from_slice(&json).context(broken)?;
        if parts.url.starts_with(HOME) {
            parts.home().context(broken)?;
            let title = parts.title.as_deref().map(str::trim).filter(|title| {
                !title.is_empty()
                    && title.chars().count() <= 40
                    && !title.contains(char::is_control)
            });
            return Ok(Self { title: title.map(str::to_owned), ..parts });
        }
        Self::new(&parts.url, &parts.key)
    }

    /// Пусто, если база живёт не в P2Call Media.
    pub fn home(&self) -> Option<Home> {
        let (login, host) = self.url.strip_prefix(HOME)?.split_once('@')?;
        let (user, password) = login.split_once(':')?;
        let plain = |text: &str, signs: &str| {
            (1..=255).contains(&text.len())
                && text.chars().all(|one| one.is_ascii_alphanumeric() || signs.contains(one))
        };
        if !plain(user, "_-") || !plain(password, "_-") || !plain(host, ".-:[]") {
            return None;
        }
        if !plain(&self.key, "_-") {
            return None;
        }
        let print = URL_SAFE_NO_PAD.decode(self.print.as_ref()?).ok()?.try_into().ok()?;
        let [user, password, host] = [user, password, host].map(str::to_owned);
        Some(Home { user, password, host, print })
    }

    /// Под этим именем база известна приложению, и оно же подмешано в пароли. От адреса домашней базы
    /// оно не зависит: адрес у неё меняется.
    pub fn id(&self) -> String {
        match &self.print {
            Some(print) if self.home().is_some() => format!("p2call-{}", &print[..16]),
            _ => self.host().to_owned(),
        }
    }

    pub fn code(&self) -> String {
        let json = serde_json::to_vec(self).expect("две строки всегда записываются");
        format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(json))
    }

    pub fn host(&self) -> &str {
        self.url.split("://").last().unwrap_or(&self.url)
    }
}

/// Протокол можно не писать: в своей сети это обычно http, в интернете — всегда https.
fn parse_address(text: &str) -> Result<Url> {
    let broken = "Адрес сервера записан с ошибкой";
    if text.contains("://") {
        return Url::parse(text).context(broken);
    }
    let address = Url::parse(&format!("http://{text}")).context(broken)?;
    if is_near(&address) {
        return Ok(address);
    }
    if !address.host_str().is_some_and(|host| host.contains('.')) {
        bail!(broken);
    }
    Url::parse(&format!("https://{text}")).context(broken)
}

/// Сервер на этом же компьютере, в домашней сети или в личной (Tailscale и похожие).
fn is_near(address: &Url) -> bool {
    match address.host() {
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            name == "localhost" || name.ends_with(".local")
        }
        Some(Host::Ipv4(ip)) => {
            let [first, second, ..] = ip.octets();
            let shared = first == 100 && (64..128).contains(&second);
            ip.is_loopback() || ip.is_private() || ip.is_link_local() || shared
        }
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()
        }
        None => false,
    }
}

/// Ключи с полным доступом: новые `sb_secret_…` и старые JWT с ролью `service_role`.
fn is_secret(key: &str) -> bool {
    if key.starts_with("sb_secret_") {
        return true;
    }
    let role = || -> Option<String> {
        let claims = URL_SAFE_NO_PAD.decode(key.split('.').nth(1)?).ok()?;
        let claims: serde_json::Value = serde_json::from_slice(&claims).ok()?;
        Some(claims["role"].as_str()?.to_owned())
    };
    role().is_some_and(|role| role != "anon")
}

#[cfg(test)]
#[path = "../../spoil.rs"]
mod spoil;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_round_trips_even_with_line_breaks() {
        let made = Connection::new("https://abc.supabase.co/", "sb_publishable_1").unwrap();
        let mut code = made.code();
        code.insert_str(20, "\n  ");
        assert_eq!(Connection::parse(&code).unwrap(), made);
        assert_eq!(made.host(), "abc.supabase.co");
        assert!(Connection::parse("p2call1.abc").is_err());
        assert!(Connection::parse("hello").is_err());
        spoil::spoil(made.code().as_bytes(), 5000, |bad| {
            // Испорченный код либо не подходит, либо ведёт по безопасному адресу.
            if let Ok(read) = Connection::parse(&String::from_utf8_lossy(bad)) {
                assert!(read.url.starts_with("https://"), "{}", read.url);
            }
        });
    }

    #[test]
    fn insecure_addresses_and_secret_keys_are_refused() {
        let key = "sb_publishable_1";
        for url in [
            "http://abc.supabase.co",
            "https://user:pass@abc.co",
            "ftp://abc.co",
            "abc",
            "",
            "http://8.8.8.8:8000",
            "http://100.128.0.1",
            "http://192.168.1.5.example.com",
            "http://localhost.example.com",
            "ftp://192.168.1.5",
        ] {
            assert!(Connection::new(url, key).is_err(), "{url}");
        }
        let jwt = |role: &str| {
            let claims = URL_SAFE_NO_PAD.encode(format!(r#"{{"role":"{role}"}}"#));
            format!("e30.{claims}.x")
        };
        let new = |key: &str| Connection::new("https://abc.supabase.co", key);
        assert!(new(&jwt("anon")).is_ok());
        for key in ["sb_secret_1", &jwt("service_role"), "", "with space"] {
            assert!(new(key).is_err(), "{key}");
        }
    }

    #[test]
    fn own_server_may_stand_at_home() {
        let url = |text: &str| Connection::new(text, "sb_publishable_1").unwrap().url;
        for near in [
            "http://192.168.1.5:8000",
            "http://10.0.0.2:8000",
            "http://100.64.0.9:8000",
            "http://localhost:8000",
            "http://nas.local:8000",
            "http://[fd00::5]:8000",
        ] {
            assert_eq!(url(near), near);
            assert_eq!(url(near.strip_prefix("http://").unwrap()), near);
        }
        assert_eq!(url("https://192.168.1.5"), "https://192.168.1.5");
        assert_eq!(url(" chat.example.com/ "), "https://chat.example.com");
        let made = Connection::new("192.168.1.5:8000", "sb_publishable_1").unwrap();
        assert_eq!(Connection::parse(&made.code()).unwrap(), made);
        assert_eq!(made.host(), "192.168.1.5:8000");
    }

    #[test]
    fn a_base_at_home_is_known_by_its_certificate() {
        let code = |url: &str, print: &str, title: &str| {
            let parts = serde_json::json!({ "u": url, "k": "key", "c": print, "n": title });
            format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(parts.to_string()))
        };
        let print = URL_SAFE_NO_PAD.encode([7; 32]);
        let made = Connection::parse(&code("p2call://u:p@1.2.3.4:3478", &print, " Дом ")).unwrap();
        let home = made.home().unwrap();
        assert_eq!((home.user.as_str(), home.host.as_str()), ("u", "1.2.3.4:3478"));
        assert_eq!((home.print, made.title.as_deref()), ([7; 32], Some("Дом")));
        assert_eq!(Connection::parse(&made.code()).unwrap(), made);
        let moved = Connection::parse(&code("p2call://x:y@5.6.7.8:3478", &print, "")).unwrap();
        assert_eq!((moved.id(), moved.title.as_deref()), (made.id(), None));
        for url in ["p2call://", "p2call://u@1.2.3.4", "p2call://u:p@", "p2call://u:p@a/b"] {
            assert!(Connection::parse(&code(url, &print, "")).is_err(), "{url}");
        }
        assert!(Connection::parse(&code("p2call://u:p@1.2.3.4:3478", "short", "")).is_err());
    }

    #[test]
    fn key_is_not_printed() {
        let made = Connection::new("https://abc.supabase.co", "sb_publishable_1").unwrap();
        assert!(!format!("{made:?}").contains("publishable"));
    }
}
