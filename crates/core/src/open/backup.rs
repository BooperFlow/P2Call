//! Резервная копия: ключ и друзья в файле под паролем. По просьбе человека — и вся переписка: так её
//! переносят на другое устройство, когда оба сразу не включить.

use std::collections::BTreeMap;
use std::io::Read;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use p2c_crypto::{Identity, PublicKey, Secret, open_backup, seal_backup};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{Circle, OPEN, clean_name, friend_nodes, user_id};
use crate::core::{Core, dm, now};
use crate::model::{Profile, Restored};
use crate::past::Book;
use crate::store::{Open, Trust};

const VERSION: u32 = 1;
/// Копия вместе с перепиской.
const WHOLE: u32 = 2;
/// Сколько в копии места под фото: файл целиком проходит через память.
const PHOTOS: usize = 32 << 20;
/// Больше переписка не бывает, а испорченный файл мог бы распаковаться и в терабайт.
const MAX_WHOLE: u64 = 1 << 30;
const MIN_PASSWORD: usize = 8;

#[derive(Deserialize)]
struct Kind {
    version: u32,
}

#[derive(Serialize, Deserialize)]
struct Whole {
    version: u32,
    open: Option<Copy>,
    books: Vec<Book>,
}

fn squeeze(whole: &Whole) -> Result<Vec<u8>> {
    let mut pack = GzEncoder::new(Vec::new(), Compression::default());
    serde_json::to_writer(&mut pack, whole)?;
    Ok(pack.finish()?)
}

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
    /// Группы без базы вместе с ключами. Прежние версии их не заметят.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    circles: BTreeMap<String, Circle>,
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
    /// Содержимое файла с копией; `whole` — вместе с перепиской из всех баз.
    pub async fn make_backup(self: &Arc<Self>, password: &str, whole: bool) -> Result<Vec<u8>> {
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
                circles: account.circles.clone(),
            })
        });
        let (core, password) = (self.clone(), Zeroizing::new(password.to_owned()));
        // Пароль нарочно обрабатывается долго: остальное приложение ждать не должно.
        let made = tokio::task::spawn_blocking(move || {
            let data = if whole {
                let books = core.books(PHOTOS)?;
                if copy.is_none() && books.is_empty() {
                    bail!("Копировать пока нечего");
                }
                squeeze(&Whole { version: WHOLE, open: copy, books })?
            } else {
                serde_json::to_vec(&copy.context("Копировать пока нечего")?)?
            };
            seal_backup(&password, &Zeroizing::new(data))
        });
        made.await?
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

    /// Возвращает всё, что есть в копии: ключ с друзьями и переписку.
    pub async fn restore_backup(
        self: &Arc<Self>,
        file: Vec<u8>,
        password: &str,
    ) -> Result<Restored> {
        let password = Zeroizing::new(password.to_owned());
        let data = tokio::task::spawn_blocking(move || open_backup(&password, &file)).await??;
        // Копия без переписки не сжата, и прежние версии её тоже поймут.
        if data.first() == Some(&b'{') {
            let friends = self.restore_open(serde_json::from_slice(&data)?)?;
            return Ok(Restored { friends, ..Restored::default() });
        }
        let core = self.clone();
        let work = tokio::task::spawn_blocking(move || -> Result<Restored> {
            let mut text = Zeroizing::new(Vec::new());
            GzDecoder::new(&data[..])
                .take(MAX_WHOLE)
                .read_to_end(&mut text)
                .context("Копия повреждена")?;
            let kind: Kind = serde_json::from_slice(&text).context("Копия повреждена")?;
            if kind.version != WHOLE {
                bail!("Копия создана в более новой версии: обновите приложение");
            }
            let whole: Whole = serde_json::from_slice(&text).context("Копия повреждена")?;
            let mut restored = Restored::default();
            if let Some(open) = whole.open {
                restored.friends = core.restore_open(open)?;
            }
            for book in whole.books {
                let title = book.title.clone();
                match core.adopt_book(book)? {
                    Some(count) => restored.messages += count,
                    None => restored.missed.push(title),
                }
            }
            Ok(restored)
        });
        work.await?
    }

    /// Возвращает, сколько в копии друзей.
    fn restore_open(self: &Arc<Self>, copy: Copy) -> Result<usize> {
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
            for (id, circle) in copy.circles {
                account.shown_to.entry(id.clone()).or_insert(true);
                account.circles.entry(id).or_insert(circle);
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
