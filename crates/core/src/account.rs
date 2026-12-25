//! Подключение к серверу, вход и свой профиль.

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use p2c_net::{Client, Connection, Session};
use serde_json::json;

use crate::core::Core;
use crate::model::{OwnDevice, Profile};

const MIN_PASSWORD: usize = 8;
/// Версия функций в базе, с которой умеет работать это приложение.
const SCHEMA: u32 = 1;

fn check_login(login: &str) -> Result<String> {
    let login = login.trim().to_lowercase();
    let good = (3..=24).contains(&login.len())
        && login
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.".contains(&b));
    if !good {
        bail!("Логин — от 3 до 24 знаков: латинские буквы, цифры, точка и подчёркивание");
    }
    Ok(login)
}

impl Core {
    fn client(self: &Arc<Self>, session: Option<Session>) -> Result<Arc<Client>> {
        let vault = self.vault()?;
        let code = vault.store.read(|saved| saved.server.clone()).context("Сервер не выбран")?;
        let (core, store) = (Arc::downgrade(self), vault.store.clone());
        Client::new(
            Connection::parse(&code)?,
            session,
            Box::new(move |session| {
                let lost = store.change(|saved| {
                    let had = saved.session.is_some();
                    saved.session = session.cloned();
                    had && session.is_none()
                });
                if lost && let Some(core) = core.upgrade() {
                    // Сеанс закрывают здесь же, но из задачи самого сеанса, поэтому не сразу.
                    tokio::spawn(async move {
                        core.go_offline();
                        core.notice(false, "Сеанс завершён. Войдите снова");
                    });
                }
            }),
        )
    }

    /// Продолжает прошлый сеанс, если он был.
    pub(crate) fn resume(self: &Arc<Self>) -> Result<()> {
        let session = self.vault()?.store.read(|saved| saved.session.clone());
        let Some(session) = session else { return Ok(()) };
        let user = session.user.clone();
        let client = self.client(Some(session))?;
        self.go_online(client, user)
    }

    /// Запоминает сервер, если он отвечает и настроен.
    pub async fn set_server(self: &Arc<Self>, code: &str) -> Result<()> {
        let connection = Connection::parse(code)?;
        let probe = Client::new(connection.clone(), None, Box::new(|_| {}))?;
        let version = probe.version().await?;
        if version != SCHEMA {
            let newer = if version > SCHEMA {
                "приложение"
            } else {
                "базу на сервере"
            };
            bail!("Версии не совпадают: обновите {newer}");
        }
        self.vault()?.store.change(|saved| {
            saved.server = Some(connection.code());
            saved.session = None;
        });
        self.touch();
        Ok(())
    }

    /// Код подключения, чтобы передать его друзьям.
    pub fn server_code(&self) -> Result<String> {
        self.vault()?.store.read(|saved| saved.server.clone()).context("Сервер не выбран")
    }

    /// Выходит и забывает сервер. Переписка и ключи остаются на случай возвращения.
    pub async fn forget_server(&self) -> Result<()> {
        if self.online().is_ok() {
            self.sign_out().await?;
        }
        self.vault()?.store.change(|saved| saved.server = None);
        self.touch();
        Ok(())
    }

    pub async fn sign_in(self: &Arc<Self>, login: &str, password: &str) -> Result<()> {
        let login = check_login(login)?;
        let client = self.client(None)?;
        client.sign_in(&login, password).await?;
        self.enter(client).await
    }

    pub async fn sign_up(self: &Arc<Self>, login: &str, password: &str) -> Result<()> {
        let login = check_login(login)?;
        if password.chars().count() < MIN_PASSWORD {
            bail!("Пароль слишком короткий: нужно хотя бы {MIN_PASSWORD} символов");
        }
        if password.to_lowercase().contains(&login) {
            bail!("Пароль не должен содержать логин");
        }
        let client = self.client(None)?;
        client.sign_up(&login, password).await?;
        self.enter(client).await
    }

    async fn enter(self: &Arc<Self>, client: Arc<Client>) -> Result<()> {
        let user = client.user().context("сервер не назвал пользователя")?;
        let me: Profile = client.call("me", json!({})).await?;
        self.go_online(client, user)?;
        let online = self.online()?;
        self.change_account(&online, |account| account.me = Some(me))
    }

    pub async fn sign_out(&self) -> Result<()> {
        let online = self.online()?;
        // Сперва кладём трубку: собеседники не должны ждать.
        self.voice.hang_up().await;
        self.vault()?.store.change(|saved| saved.session = None);
        self.go_offline();
        online.client.sign_out().await;
        Ok(())
    }

    pub async fn set_name(&self, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 40 {
            bail!("Имя — от 1 до 40 символов");
        }
        let online = self.online()?;
        online.client.call::<()>("set_name", json!({ "p_name": name })).await?;
        self.change_account(&online, |account| {
            if let Some(me) = &mut account.me {
                me.name = name.to_owned();
            }
        })
    }

    /// Удаляет аккаунт на сервере и всё о нём на этом устройстве.
    pub async fn delete_account(&self) -> Result<()> {
        let online = self.online()?;
        self.voice.hang_up().await;
        online.client.call::<()>("delete_account", json!({})).await?;
        let vault = self.vault()?;
        let account = vault.store.change(|saved| {
            saved.session = None;
            saved.accounts.remove(&online.account)
        });
        for chat in account.iter().flat_map(|account| account.chats.values()) {
            vault.history.lock().forget(&chat.file)?;
        }
        self.go_offline();
        Ok(())
    }

    pub async fn own_devices(&self) -> Result<Vec<OwnDevice>> {
        let online = self.online()?;
        let mut devices: Vec<OwnDevice> = online.client.call("my_devices", json!({})).await?;
        let own = online.device();
        for device in &mut devices {
            device.current = Some(&device.id) == own.as_ref();
        }
        Ok(devices)
    }

    /// Отвязывает потерянное устройство: писать и звонить ему больше не будут.
    pub async fn remove_device(&self, device: &str) -> Result<()> {
        let online = self.online()?;
        if Some(device) == online.device().as_deref() {
            bail!("Это устройство отвязывается выходом из аккаунта");
        }
        online.client.call("remove_device", json!({ "p_device": device })).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_is_normalized_and_checked() {
        assert_eq!(check_login("  Vasya_1. ").unwrap(), "vasya_1.");
        for bad in ["ab", "вася", "a b c", "x@y.zz", &"a".repeat(25)] {
            assert!(check_login(bad).is_err(), "{bad}");
        }
    }
}
