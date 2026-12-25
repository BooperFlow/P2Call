//! Код подключения: адрес сервера и его публичный ключ одной строкой.
//!
//! В репозиторий и релизы он не попадает: его один раз вводит каждый пользователь.

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use url::Url;

const PREFIX: &str = "p2call1.";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    #[serde(rename = "u")]
    pub url: String,
    #[serde(rename = "k")]
    pub key: String,
}

/// Ключ не должен попасть в журнал даже случайно.
impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Connection(скрыто)")
    }
}

impl Connection {
    pub fn new(url: &str, key: &str) -> Result<Self> {
        let address = Url::parse(url.trim()).context("Адрес сервера записан с ошибкой")?;
        let host = address.host_str().context("В адресе нет имени сервера")?;
        // Без шифрования — только сервер на этом же компьютере и только в сборке разработчика.
        let local = cfg!(debug_assertions) && matches!(host, "127.0.0.1" | "localhost");
        if address.scheme() != "https" && !local {
            bail!("Адрес сервера должен начинаться с https://");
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
        Ok(Self { url: address.origin().ascii_serialization(), key: key.to_owned() })
    }

    pub fn parse(code: &str) -> Result<Self> {
        let code: String = code.split_whitespace().collect();
        let body = code.strip_prefix(PREFIX).context("Код подключения начинается с «p2call1.»")?;
        let broken = "Код подключения скопирован не полностью";
        let json = URL_SAFE_NO_PAD.decode(body).context(broken)?;
        let parts: Self = serde_json::from_slice(&json).context(broken)?;
        Self::new(&parts.url, &parts.key)
    }

    pub fn code(&self) -> String {
        let json = serde_json::to_vec(self).expect("две строки всегда записываются");
        format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(json))
    }

    pub fn host(&self) -> &str {
        self.url.split("://").last().unwrap_or(&self.url)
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
    }

    #[test]
    fn insecure_addresses_and_secret_keys_are_refused() {
        let key = "sb_publishable_1";
        for url in ["http://abc.supabase.co", "https://user:pass@abc.co", "ftp://abc.co", "abc"] {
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
    fn key_is_not_printed() {
        let made = Connection::new("https://abc.supabase.co", "sb_publishable_1").unwrap();
        assert!(!format!("{made:?}").contains("publishable"));
    }
}
