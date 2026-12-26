//! Резервная копия: ключ и друзья в файле под паролем. Переписки в ней нет.

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use p2c_crypto::{Identity, PublicKey, Secret, open_backup, seal_backup};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{OPEN, clean_name, friend_nodes, user_id};
use crate::core::{Core, dm, now};
use crate::model::Profile;
use crate::store::{Open, Trust};

const VERSION: u32 = 1;
const MIN_PASSWORD: usize = 8;

#[derive(Serialize, Deserialize)]
struct Copy {
    version: u32,
    name: String,
    private: String,
    public: String,
    own: String,
    since: i64,
    nodes: Option<Vec<String>>,
    friends: Vec<Friend>,
}

#[derive(Serialize, Deserialize)]
struct Friend {
    key: String,
    name: String,
    secret: String,
    nodes: Vec<String>,
    verified: bool,
    blocked: bool,
}

impl Core {
    /// Содержимое файла с копией.
    pub async fn make_backup(&self, password: &str) -> Result<Vec<u8>> {
        if password.chars().count() < MIN_PASSWORD {
            bail!("Пароль слишком короткий: нужно хотя бы {MIN_PASSWORD} символов");
        }
        let copy = self.vault()?.store.read(|saved| {
            let (open, account) = (saved.open.as_ref()?, saved.accounts.get(OPEN)?);
            let friends = account.people.iter().filter(|(_, person)| person.contact);
            let friends = friends.filter_map(|(id, person)| {
                Some(Friend {
                    key: person.devices.get(id)?.clone(),
                    name: person.name.clone(),
                    secret: person.secret.clone(),
                    nodes: person.nodes.clone(),
                    verified: person.trust == Trust::Verified,
                    blocked: person.blocked,
                })
            });
            Some(Copy {
                version: VERSION,
                name: account.me.as_ref()?.name.clone(),
                private: account.private_key.clone(),
                public: account.public_key.clone(),
                own: open.own.clone(),
                since: open.since,
                nodes: open.nodes.clone(),
                friends: friends.collect(),
            })
        });
        let data = Zeroizing::new(serde_json::to_vec(&copy.context("Копировать пока нечего")?)?);
        let password = Zeroizing::new(password.to_owned());
        // Пароль нарочно обрабатывается долго: остальное приложение ждать не должно.
        tokio::task::spawn_blocking(move || seal_backup(&password, &data)).await?
    }

    /// Файл сохранён: напоминать о копии больше не нужно.
    pub fn backup_saved(&self) -> Result<()> {
        self.vault()?.store.change(|saved| {
            if let Some(open) = &mut saved.open {
                (open.backup, open.unsaved) = (Some(now()), false);
            }
        });
        self.touch();
        Ok(())
    }

    /// Возвращает ключ и друзей из копии. Возвращает, сколько в ней друзей.
    pub async fn restore_backup(self: &Arc<Self>, file: Vec<u8>, password: &str) -> Result<usize> {
        let password = Zeroizing::new(password.to_owned());
        let data = tokio::task::spawn_blocking(move || open_backup(&password, &file)).await??;
        let copy: Copy = serde_json::from_slice(&data).context("Копия повреждена")?;
        if copy.version != VERSION {
            bail!("Копия создана в более новой версии: обновите приложение");
        }
        let identity = Identity::restore(&copy.private, &copy.public)?;
        Secret::parse(&copy.own)?;
        let id = user_id(&identity.public);
        let fresh = Open::new()?;
        let count = copy.friends.len();
        self.vault()?.store.change(|saved| {
            let known = saved.accounts.get(OPEN).filter(|_| saved.open.is_some());
            if known.is_some_and(|known| known.public_key != copy.public) {
                bail!("Здесь уже есть другой ключ. Сначала удалите его в настройках раздела «Без аккаунта»");
            }
            let before = saved.open.take();
            let same = before.is_some();
            let account = saved.accounts.entry(OPEN.to_owned()).or_default();
            (account.private_key, account.public_key) = (copy.private, copy.public);
            account.device = Some(id.clone());
            if !same {
                let name = clean_name(&copy.name);
                account.me = Some(Profile { id, username: String::new(), name, ..Profile::default() });
            }
            for friend in copy.friends {
                let Ok(key) = PublicKey::parse(&friend.key) else { continue };
                let id = user_id(&key);
                // Здесь о друге могут знать и больше, чем в старой копии.
                if account.people.get(&id).is_some_and(|person| person.contact) {
                    continue;
                }
                let person = account.people.entry(id.clone()).or_default();
                person.name = clean_name(&friend.name);
                (person.secret, person.nodes) = (friend.secret, friend_nodes(friend.nodes));
                (person.contact, person.blocked) = (true, friend.blocked);
                person.trust = if friend.verified { Trust::Verified } else { Trust::Unchecked };
                person.devices = [(id.clone(), friend.key)].into();
                let chat = account.chats.entry(dm(&id)).or_default();
                chat.last = chat.last.max(now());
            }
            // Ключ теперь работает здесь: прежнее устройство, если оно живо, остановится.
            saved.open = Some(Open {
                own: copy.own,
                since: now().max(copy.since + 1),
                nodes: copy.nodes,
                backup: Some(now()),
                unsaved: same,
                ..fresh
            });
            Ok(())
        })?;
        if let Ok(online) = self.online(OPEN) {
            self.go_offline(&online);
        }
        self.resume_open()?;
        Ok(count)
    }
}
