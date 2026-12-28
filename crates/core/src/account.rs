//! Подключение к серверу, вход и свой профиль.

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use p2c_crypto::{PasswordKeys, password_keys};
use p2c_net::{Client, Connection, Session};
use serde_json::json;
use zeroize::Zeroizing;

use crate::core::{Core, account_name};
use crate::model::{OwnDevice, Profile};
use crate::notebook::Book;
use crate::store::{Base, Saved};

const MIN_PASSWORD: usize = 10;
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

/// Сервер стойкость пароля не проверит: самого пароля он не видит.
fn check_password(login: &str, password: &str) -> Result<()> {
    if password.chars().count() < MIN_PASSWORD {
        bail!("Пароль слишком короткий: нужно хотя бы {MIN_PASSWORD} символов");
    }
    if password.to_lowercase().contains(login) {
        bail!("Пароль не должен содержать логин");
    }
    let mut signs: Vec<char> = password.chars().collect();
    signs.sort_unstable();
    signs.dedup();
    if signs.len() < 5 {
        bail!("Пароль слишком простой: в нём повторяются одни и те же знаки");
    }
    if is_guessable(password) {
        bail!("Такой пароль подберут первым. Возьмите несколько случайных слов");
    }
    Ok(())
}

/// Пароли, с которых начинают перебор: одни цифры, ряды клавиш и самые частые слова. Знаки вокруг
/// них почти ничего не меняют.
fn is_guessable(password: &str) -> bool {
    const ROWS: [&str; 8] = [
        "01234567890",
        "abcdefghijklmnopqrstuvwxyz",
        "qwertyuiopasdfghjklzxcvbnm",
        "1q2w3e4r5t6y7u8i9o0p",
        "1qaz2wsx3edc4rfv5tgb6yhn7ujm",
        "абвгдеёжзийклмнопрстуфхцчшщъыьэюя",
        "йцукенгшщзхъфывапролджэячсмитьбю",
        "zaqwsxcderfvbgtyhnmjuik",
    ];
    const WORDS: [&str; 16] = [
        "password",
        "passw0rd",
        "p@ssword",
        "iloveyou",
        "welcome",
        "football",
        "princess",
        "dragon",
        "letmein",
        "p2call",
        "admin",
        "пароль",
        "привет",
        "любовь",
        "gfhjkm",
        "ghbdtn",
    ];
    let text = password.to_lowercase();
    if text.chars().all(|sign| sign.is_ascii_digit()) && text.len() < 16 {
        return true;
    }
    // Что останется, если убрать всё предсказуемое.
    let mut rest = WORDS.iter().fold(text, |text, word| text.replace(word, " "));
    for row in ROWS {
        let back: String = row.chars().rev().collect();
        for line in [row.to_owned(), back] {
            let line: Vec<char> = line.chars().collect();
            for long in (4..=line.len()).rev() {
                for part in line.windows(long) {
                    let part: String = part.iter().collect();
                    if rest.contains(&part) {
                        rest = rest.replace(&part, " ");
                    }
                }
            }
        }
    }
    let left = rest.chars().filter(|sign| !sign.is_whitespace()).count();
    rest != password.to_lowercase() && left < 6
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
            self.reach(&Connection::parse(&code.context(GONE)?)?)?,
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
        let probe = Client::new(self.reach(&connection)?, None, Box::new(|_| {}))?;
        let known = self.vault()?.store.read(|saved| saved.base(&connection.id()).is_some());
        let version = match self.approach(&connection).await {
            Ok(()) => probe.version().await,
            Err(error) => Err(error),
        };
        if version.is_err() && !known {
            self.leave_home(&connection.id());
        }
        let version = version?;
        if version != SCHEMA {
            bail!(if version > SCHEMA {
                "Версии не совпадают: обновите приложение"
            } else {
                "Версии не совпадают: обновите базу на сервере"
            });
        }
        let (id, code, title) = (connection.id(), connection.code(), connection.title.clone());
        let replaced = self.vault()?.store.change(|saved| match saved.base_mut(&id) {
            // Та же база: у неё мог смениться публичный ключ.
            Some(base) => std::mem::replace(&mut base.code, code.clone()) != code,
            None => {
                saved.bases.push(Base { id: id.clone(), title, code, session: None });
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
        self.leave_home(base);
        self.touch();
        Ok(())
    }

    /// То, что вместо пароля узнаёт сервер. Считается долго нарочно: чтобы перебирать было дорого.
    async fn keys(base: &str, login: &str, password: &str) -> Result<PasswordKeys> {
        let (base, login) = (base.to_owned(), login.to_owned());
        let password = Zeroizing::new(password.to_owned());
        tokio::task::spawn_blocking(move || password_keys(&password, &base, &login)).await?
    }

    /// `plain` — отправить пароль как есть: так входили до 0.11.0, и старый аккаунт иначе не
    /// откроется. Решает это только человек: сервер мог бы и соврать, что пароль не подошёл.
    pub async fn sign_in(
        self: &Arc<Self>,
        base: &str,
        login: &str,
        password: &str,
        plain: bool,
    ) -> Result<()> {
        let login = check_login(login)?;
        let hidden = self.vault()?.store.read(|saved| {
            let accounts = saved.accounts.iter().filter(|(_, account)| account.hidden_password);
            let mut accounts = accounts
                .filter(|(id, _)| id.rsplit_once('/').is_some_and(|(host, _)| host == base));
            accounts.any(|(_, account)| account.me.as_ref().is_some_and(|me| me.username == login))
        });
        if plain && hidden {
            bail!("Пароль этого аккаунта сервер уже не видит, и отправлять его незачем");
        }
        let client = self.client(base, None)?;
        if plain {
            client.sign_in(&login, password).await?;
            return self.enter(base, client, None).await;
        }
        let keys = Self::keys(base, &login, password).await?;
        client.sign_in(&login, &keys.login).await?;
        self.enter(base, client, Some(keys)).await
    }

    pub async fn sign_up(self: &Arc<Self>, base: &str, login: &str, password: &str) -> Result<()> {
        let login = check_login(login)?;
        check_password(&login, password)?;
        let client = self.client(base, None)?;
        let keys = Self::keys(base, &login, password).await?;
        client.sign_up(&login, &keys.login).await?;
        self.enter(base, client, Some(keys)).await
    }

    /// `keys` — чем вошли; пусто, если сервер видел сам пароль.
    async fn enter(
        self: &Arc<Self>,
        base: &str,
        client: Arc<Client>,
        keys: Option<PasswordKeys>,
    ) -> Result<()> {
        let user = client.user().context("сервер не назвал пользователя")?;
        let me: Profile = client.call("me", json!({})).await?;
        // До соединения: список знакомых сверится сразу после него, и нужен уже с ключом.
        self.vault()?.store.change(|saved| {
            let account = saved.accounts.entry(account_name(base, &user)).or_default();
            account.me = Some(me);
            account.hidden_password = keys.is_some();
            account.book = keys.map(|keys| Book::with_key(account.book.take(), &keys.book));
        });
        self.go_online(base, client, user)?;
        self.touch();
        Ok(())
    }

    /// Меняет пароль; новый сервер уже не увидит. Прежний нужен, если его можно проверить, не
    /// отправляя: у старых аккаунтов сервер попросил бы его как есть.
    pub async fn change_password(&self, base: &str, old: &str, new: &str) -> Result<()> {
        let online = self.online(base)?;
        let client = online.client()?;
        let (login, hidden) = self.account(&online, |account| {
            (account.me.as_ref().map(|me| me.username.clone()), account.hidden_password)
        });
        let login = login.context("Вы не вошли в аккаунт")?;
        check_password(&login, new)?;
        if hidden {
            client.sign_in(&login, &Self::keys(base, &login, old).await?.login).await?;
        }
        let keys = Self::keys(base, &login, new).await?;
        client.set_password(&keys.login).await?;
        self.change_account(&online, |account| {
            account.hidden_password = true;
            account.book = Some(Book::with_key(account.book.take(), &keys.book));
        })?;
        online.contacts.notify_one();
        Ok(())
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
            self.show_circles(&online);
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
        self.erase_carry(account.as_ref().and_then(|account| account.carry));
        self.forget_sent(&online.account);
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
        online.client()?.call::<()>("remove_device", json!({ "p_device": device })).await?;
        // Если с него войдут снова, спросим заново: устройство могло попасть в чужие руки.
        self.change_account(&online, |account| {
            if let Some(me) = account.people.get_mut(&online.user) {
                let key = me.devices.remove(device).or_else(|| me.strangers.remove(device));
                me.sure.retain(|sure| Some(sure) != key.as_ref());
            }
        })?;
        online.mail.lock().hang_up_device(device);
        Ok(())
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

    #[test]
    fn weak_passwords_are_refused_here_because_the_server_cannot_see_them() {
        assert!(check_password("anna", "верный пароль").is_ok());
        for good in
            ["конь батарея скрепка", "Tr7#kQ9v!mLx", "зимой 2026 холодно", "password-жираф-лампа"]
        {
            assert!(check_password("anna", good).is_ok(), "{good}");
        }
        for weak in [
            "короткий",
            "моя Anna 2026",
            "аааааааааааааа",
            "1212121212",
            "1234567890",
            "8901234567",
            "Password123!",
            "qwerty123456",
            "йцукен2026",
            "0987654321qwe",
            "Пароль12345",
            "1q2w3e4r5t",
        ] {
            assert!(check_password("anna", weak).is_err(), "{weak}");
        }
    }
}
