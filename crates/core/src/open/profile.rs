//! Начало и конец жизни без аккаунта, свои узлы.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, bail};
use p2c_crypto::Secret;
use p2c_direct::Near;
use p2c_net::{Nodes, node_address};
use parking_lot::Mutex;
use tokio::sync::{Notify, mpsc};
use uuid::Uuid;

use super::{Inside, MAX_NODES, OPEN, Rendezvous, user_id};
use crate::core::{Core, Online, Way, now};
use crate::model::Profile;
use crate::store::Open;

impl Open {
    pub(super) fn new() -> Result<Self> {
        Ok(Self {
            own: Secret::generate()?.to_text(),
            install: Uuid::new_v4().to_string(),
            since: now(),
            ..Self::default()
        })
    }
}

impl Core {
    /// Начинает жизнь без аккаунта: нужно только имя, ключ придумывается сам.
    pub fn start_open(self: &Arc<Self>, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 40 {
            bail!("Имя — от 1 до 40 символов");
        }
        let fresh = Open::new()?;
        self.vault()?.store.change(|saved| {
            if saved.open.is_some() {
                bail!("Вы уже выбрали имя");
            }
            let account = saved.accounts.entry(OPEN.to_owned()).or_default();
            let id = user_id(&account.identity()?.public);
            account.device = Some(id.clone());
            let name = name.to_owned();
            account.me = Some(Profile { id, name, ..Profile::default() });
            saved.open = Some(fresh);
            Ok(())
        })?;
        self.resume_open()
    }

    /// Продолжает жизнь без аккаунта, если она начата.
    pub(crate) fn resume_open(self: &Arc<Self>) -> Result<()> {
        let store = self.vault()?.store.clone();
        let Some(profile) = store.read(|saved| saved.open.clone()) else { return Ok(()) };
        let identity =
            store.change(|saved| saved.accounts.entry(OPEN.to_owned()).or_default().identity())?;
        let user = user_id(&identity.public);
        let usual = self.options.nodes.clone();
        let (to_news, news) = mpsc::unbounded_channel();
        let (near, heard) = Near::start(self.options.near);
        let open = Arc::new(Rendezvous {
            nodes: Nodes::start(profile.nodes.as_ref().unwrap_or(&usual), to_news),
            near,
            store,
            usual,
            own: Secret::parse(&profile.own)?,
            run: Uuid::new_v4().to_string(),
            paused: AtomicBool::new(profile.paused),
            inside: Mutex::new(Inside::default()),
            bell: Notify::new(),
            flashes: self.flashes.clone(),
        });
        let device = Some(user.clone());
        let online = Online::new(OPEN, Way::Open(open), user, OPEN.to_owned(), identity, device);
        online.mail.lock().patient = true;
        let online = self.begin(online);
        online.work([
            self.keep_open(&online, news, heard),
            self.keep_mail(&online),
            self.keep_files(&online),
            self.keep_roads(&online),
            self.keep_helpers(&online),
        ]);
        self.show_circles(&online);
        // Если интернета нет, друзья могут быть в этой же сети.
        self.greet(&online, None);
        self.touch();
        Ok(())
    }

    /// Стирает ключ, друзей и переписку с ними. Вернуть их можно только из копии.
    pub async fn forget_open(&self) -> Result<()> {
        let (online, _) = self.rendezvous()?;
        self.voice.quit(&online).await;
        let vault = self.vault()?;
        let account = vault.store.change(|saved| {
            saved.open = None;
            saved.accounts.remove(OPEN)
        });
        self.go_offline(&online);
        for (id, held) in account.iter().flat_map(|account| &account.files) {
            self.erase_file(*id, held);
        }
        account.iter().for_each(|account| self.erase_faces(account));
        self.erase_carry(account.as_ref().and_then(|account| account.carry));
        self.forget_sent(OPEN);
        for chat in account.iter().flat_map(|account| account.chats.values()) {
            vault.history.lock().forget(&chat.file)?;
        }
        Ok(())
    }

    /// Меняет список узлов; пустой возвращает обычный.
    pub fn set_nodes(self: &Arc<Self>, nodes: &[String]) -> Result<()> {
        let (online, open) = self.rendezvous()?;
        let mut list = Vec::new();
        for node in nodes.iter().filter(|node| !node.trim().is_empty()) {
            let node = node_address(node)?;
            if !list.contains(&node) {
                list.push(node);
            }
        }
        if list.len() > MAX_NODES {
            bail!("Узлов может быть не больше {MAX_NODES}: каждый — это ещё одно соединение");
        }
        // Старые узлы друзья ещё слушают: через них и скажем о новых.
        let special = (!list.is_empty() && list != open.usual).then_some(list);
        self.vault()?.store.change(|saved| {
            saved.open.as_mut().map(|open| open.nodes = special).context("режим выключен")
        })?;
        open.nodes.set(&open.own_nodes());
        self.greet(&online, None);
        self.touch();
        Ok(())
    }
}
