//! Подключение к серверу, вход и свой профиль.

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use p2c_net::{Client, Connection, Session};
use serde_json::json;

use crate::core::Core;
use crate::model::{OwnDevice, Profile};
use crate::store::{Base, Saved};

const MIN_PASSWORD: usize = 8;
/// Версия функций в базе, с которой умеет работать это приложение.
const SCHEMA: u32 = 1;
const GONE: &str = "Эта база больше не подключена";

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

fn check_title(title: &str) -> Result<Option<String>> {
    let title = title.trim();
    if title.chars().count() > 40 {
        bail!("Название — до 40 символов");
    }
    Ok((!title.is_empty()).then(|| title.to_owned()))
}

impl Core {
    fn client(self: &Arc<Self>, base: &str, session: Option<Session>) -> Result<Arc<Client>> {
        let vault = self.vault()?;
        let code = vault.store.read(|saved| Some(saved.base(base)?.code.clone()));
        let (core, store) = (Arc::downgrade(self), vault.store.clone());
        let base = base.to_owned();
        Client::new(
            Connection::parse(&code.context(GONE)?)?,
            session,
            Box::new(move |session| {
                let lost = store.change(|saved| {
                    let Some(base) = saved.base_mut(&base) else { return false };
                    let had = base.session.is_some();
                    base.session = session.cloned();
                    had && session.is_none()
                });
                if lost && let Some(core) = core.upgrade() {
                    // Сеанс закрывают здесь же, но из задачи самого сеанса, поэтому не сразу.
                    let base = base.clone();
                    tokio::spawn(async move {
                        if let Ok(online) = core.online(&base) {
                            core.go_offline(&online);
                        }
                        core.notice(false, format!("{base}: сеанс завершён. Войдите снова"));
                    });
                }
            }),
        )
    }

    /// Продолжает прошлый сеанс, если он был.
    pub(crate) fn resume(self: &Arc<Self>, base: &str) -> Result<()> {
        let session = self.vault()?.store.read(|saved| saved.base(base)?.session.clone());
        let Some(session) = session else { return Ok(()) };
        let user = session.user.clone();
        let client = self.client(base, Some(session))?;
        self.go_online(base, client, user)
    }

    /// Добавляет базу, если она отвечает и настроена. Возвращает её имя для остальных просьб.
    pub async fn add_base(self: &Arc<Self>, code: &str) -> Result<String> {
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
        let (id, code) = (connection.host().to_owned(), connection.code());
        let replaced = self.vault()?.store.change(|saved| match saved.base_mut(&id) {
            // Та же база: у неё мог смениться публичный ключ.
            Some(base) => std::mem::replace(&mut base.code, code.clone()) != code,
            None => {
                saved.bases.push(Base { id: id.clone(), title: None, code, session: None });
                false
            }
        });
        if replaced && let Ok(online) = self.online(&id) {
            self.go_offline(&online);
            self.resume(&id)?;
        }
        self.touch();
        Ok(id)
    }

    /// Код подключения, чтобы передать его друзьям.
    pub fn base_code(&self, base: &str) -> Result<String> {
        self.vault()?.store.read(|saved| Some(saved.base(base)?.code.clone())).context(GONE)
    }

    /// Своё название базы; пустое возвращает адрес.
    pub fn rename_base(&self, base: &str, title: &str) -> Result<()> {
        let title = check_title(title)?;
        let known = |saved: &mut Saved| saved.base_mut(base).map(|base| base.title = title);
        self.vault()?.store.change(known).context(GONE)?;
        self.touch();
        Ok(())
    }

    /// Выходит и забывает базу. Переписка и ключи остаются на случай возвращения.
    pub async fn forget_base(&self, base: &str) -> Result<()> {
        if self.online(base).is_ok() {
            self.sign_out(base).await?;
        }
        self.vault()?.store.change(|saved| saved.bases.retain(|known| known.id != base));
        self.touch();
        Ok(())
    }

    pub async fn sign_in(self: &Arc<Self>, base: &str, login: &str, password: &str) -> Result<()> {
        let login = check_login(login)?;
        let client = self.client(base, None)?;
        client.sign_in(&login, password).await?;
        self.enter(base, client).await
    }

    pub async fn sign_up(self: &Arc<Self>, base: &str, login: &str, password: &str) -> Result<()> {
        let login = check_login(login)?;
        if password.chars().count() < MIN_PASSWORD {
            bail!("Пароль слишком короткий: нужно хотя бы {MIN_PASSWORD} символов");
        }
        if password.to_lowercase().contains(&login) {
            bail!("Пароль не должен содержать логин");
        }
        let client = self.client(base, None)?;
        client.sign_up(&login, password).await?;
        self.enter(base, client).await
    }

    async fn enter(self: &Arc<Self>, base: &str, client: Arc<Client>) -> Result<()> {
        let user = client.user().context("сервер не назвал пользователя")?;
        let me: Profile = client.call("me", json!({})).await?;
        self.go_online(base, client, user)?;
        let online = self.online(base)?;
        self.change_account(&online, |account| account.me = Some(me))
    }

    pub async fn sign_out(&self, base: &str) -> Result<()> {
        let online = self.online(base)?;
        let client = online.client()?;
        // Сперва кладём трубку: собеседники не должны ждать.
        self.voice.quit(&online).await;
        self.drop_session(base)?;
        self.go_offline(&online);
        client.sign_out().await;
        Ok(())
    }

    fn drop_session(&self, base: &str) -> Result<()> {
        self.vault()?.store.change(|saved| {
            if let Some(base) = saved.base_mut(base) {
                base.session = None;
            }
        });
        Ok(())
    }

    pub async fn set_name(self: &Arc<Self>, base: &str, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 40 {
            bail!("Имя — от 1 до 40 символов");
        }
        let online = self.online(base)?;
        if let Ok(client) = online.client() {
            client.call::<()>("set_name", json!({ "p_name": name })).await?;
        }
        self.change_account(&online, |account| {
            if let Some(me) = &mut account.me {
                me.name = name.to_owned();
            }
        })?;
        if online.open().is_some() {
            // Друзьям о новом имени говорим сами: сервера, который бы это сделал, нет.
            self.greet(&online, None);
        }
        Ok(())
    }

    /// Удаляет аккаунт на сервере и всё о нём на этом устройстве.
    pub async fn delete_account(&self, base: &str) -> Result<()> {
        let online = self.online(base)?;
        self.voice.quit(&online).await;
        online.client()?.call::<()>("delete_account", json!({})).await?;
        let vault = self.vault()?;
        self.drop_session(base)?;
        let account = vault.store.change(|saved| saved.accounts.remove(&online.account));
        for chat in account.iter().flat_map(|account| account.chats.values()) {
            vault.history.lock().forget(&chat.file)?;
        }
        for (id, held) in account.iter().flat_map(|account| &account.files) {
            self.erase_file(*id, held);
        }
        account.iter().for_each(|account| self.erase_faces(account));
        self.go_offline(&online);
        Ok(())
    }

    pub async fn own_devices(&self, base: &str) -> Result<Vec<OwnDevice>> {
        let online = self.online(base)?;
        let mut devices: Vec<OwnDevice> = online.client()?.call("my_devices", json!({})).await?;
        let own = online.device();
        for device in &mut devices {
            device.current = Some(&device.id) == own.as_ref();
        }
        Ok(devices)
    }

    /// Отвязывает потерянное устройство: писать и звонить ему больше не будут.
    pub async fn remove_device(&self, base: &str, device: &str) -> Result<()> {
        let online = self.online(base)?;
        if Some(device) == online.device().as_deref() {
            bail!("Это устройство отвязывается выходом из аккаунта");
        }
        online.client()?.call("remove_device", json!({ "p_device": device })).await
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
