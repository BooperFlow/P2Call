//! Картинки серверов.
//!
//! Базе известен только отпечаток, а сама картинка ходит между участниками напрямую. Взять её
//! можно у любого: с отпечатком сойдётся только та, которую поставил владелец.

use std::sync::Arc;

use anyhow::{Context, Result};
use p2c_crypto::{PublicKey, decode, digest, encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::core::{Core, Online};
use crate::face::check;

/// Столько соседей зовём ради картинки одновременно.
pub(crate) const GIVERS: usize = 3;

/// Картинка, которая у нас уже есть.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Crest {
    pub mark: String,
    pub place: Uuid,
}

/// Что говорят о картинке внутри соединения. Лишнее поле всегда одно.
#[derive(Serialize, Deserialize)]
struct Word {
    t: String,
    server: String,
    /// Просьба прислать картинку с этим отпечатком.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    want: Option<String>,
    /// Она появилась у говорящего.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    have: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data: Option<String>,
}

impl Word {
    fn about(server: &str) -> Self {
        Self { t: "crest".into(), server: server.into(), want: None, have: None, data: None }
    }
}

fn mark(data: &[u8]) -> String {
    digest(data).iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Core {
    /// Картинка сервера; ошибка — её нет или она ещё не дошла.
    pub fn crest(&self, base: &str, server: &str) -> Result<Vec<u8>> {
        self.read_crest(&*self.online(base)?, server)
    }

    fn read_crest(&self, online: &Online, server: &str) -> Result<Vec<u8>> {
        let place = self.account(online, |account| account.crests.get(server).map(|one| one.place));
        self.open_face(place.context("картинки нет")?)
    }

    /// Меняет картинку своего сервера; `None` убирает её.
    pub async fn set_crest(
        self: &Arc<Self>,
        base: &str,
        server: &str,
        data: Option<Vec<u8>>,
    ) -> Result<()> {
        let online = self.online(base)?;
        data.as_deref().map(check).transpose()?;
        let face = data.as_deref().map(mark);
        if online.open().is_some() {
            self.amend_circle(&online, server, |charter| charter.face = face)?;
        } else {
            let change = json!({ "p_server": server, "p_face": face });
            online.client()?.call::<Value>("set_server_face", change).await?;
        }
        if let Some(data) = data {
            self.keep_crest(&online, server, &data)?;
        }
        self.refresh_servers(&online).await;
        self.tell_crest(&online, server);
        Ok(())
    }

    fn keep_crest(&self, online: &Online, server: &str, data: &[u8]) -> Result<()> {
        let fresh = Crest { mark: mark(data), place: self.keep_face(data)? };
        let before =
            self.change_account(online, |account| account.crests.insert(server.to_owned(), fresh))?;
        self.erase_face(before.map(|one| one.place));
        Ok(())
    }

    /// Убирает картинки, которых больше нет на серверах.
    pub(crate) fn sweep_crests(&self, online: &Online) {
        let stale: Vec<(String, Uuid)> = self.account(online, |account| {
            let stale = account.crests.iter().filter(|(id, _)| {
                !account.servers.iter().any(|server| server.id == **id && server.face.is_some())
            });
            stale.map(|(id, one)| (id.clone(), one.place)).collect()
        });
        if stale.is_empty() {
            return;
        }
        let gone = self.change_account(online, |account| {
            stale.iter().for_each(|(id, _)| drop(account.crests.remove(id)));
        });
        if gone.is_ok() {
            stale.into_iter().for_each(|(_, place)| self.erase_face(Some(place)));
            online.mail.lock().forget_crests();
        }
    }

    /// Каких картинок не хватает: сервер, отпечаток, владелец и участники.
    fn lacking(&self, online: &Online) -> Vec<(String, String, String, Vec<String>)> {
        self.account(online, |account| {
            let lacking = account.servers.iter().filter_map(|server| {
                let face = server.face.clone()?;
                let known = account.crests.get(&server.id).is_some_and(|one| one.mark == face);
                let members = server.members.iter().map(|member| member.id.clone());
                (!known).then(|| (server.id.clone(), face, server.owner.clone(), members.collect()))
            });
            lacking.collect()
        })
    }

    /// Участник ли это сервера, доказавший это пропуском.
    fn is_ours(&self, online: &Online, server: &str, user: &str, device: &str) -> bool {
        self.account(online, |account| {
            let server = account.servers.iter().find(|known| known.id == server);
            let key = account.people.get(user).and_then(|person| person.devices.get(device));
            server.zip(key).is_some_and(|(server, key)| {
                server.members.iter().any(|member| member.id == user)
                    && (user == online.user || account.admits(server, user, key))
            })
        })
    }

    /// Просит недостающее у собеседника, с которым есть соединение.
    pub(crate) fn ask_crests(&self, online: &Online, user: &str, device: &str) {
        for (server, face, ..) in self.lacking(online) {
            if self.is_ours(online, &server, user, device) {
                self.say(online, device, &Word { want: Some(face), ..Word::about(&server) });
            }
        }
    }

    /// Просит недостающее у всех, кто рядом, а остальных позовёт почта.
    pub(crate) fn seek_crests(&self, online: &Online) {
        if self.lacking(online).is_empty() {
            return;
        }
        let near = online.mail.lock().near();
        for (user, device) in near {
            self.ask_crests(online, &user, &device);
        }
        online.mailbox.notify_one();
    }

    /// Говорит участникам рядом, что картинку теперь можно взять здесь.
    fn tell_crest(&self, online: &Online, server: &str) {
        let known = self.account(online, |account| {
            let members = &account.servers.iter().find(|known| known.id == server)?.members;
            let members: Vec<String> = members.iter().map(|member| member.id.clone()).collect();
            Some((account.crests.get(server)?.mark.clone(), members))
        });
        let Some((mark, members)) = known else { return };
        let near = online.mail.lock().near();
        let ours = near.iter().filter(|(user, device)| {
            members.contains(user) && self.is_ours(online, server, user, device)
        });
        for (_, device) in ours {
            self.say(online, device, &Word { have: Some(mark.clone()), ..Word::about(server) });
        }
    }

    /// Устройства участников на связи, у которых стоит спросить картинку: сначала владельца.
    pub(crate) fn crest_givers(&self, online: &Online) -> Vec<(String, String, PublicKey)> {
        let own = online.device();
        let here = online.here.lock().clone();
        let mut found: Vec<(String, String, PublicKey)> = Vec::new();
        for (server, _, owner, mut members) in self.lacking(online) {
            let Some(here) = here.get(&server) else { continue };
            members.sort_by_key(|member| *member != owner);
            self.account(online, |account| {
                for user in members {
                    let Some(person) = account.people.get(&user) else { continue };
                    let place = account.servers.iter().find(|known| known.id == server);
                    let ours = |key: &str| {
                        user == online.user || place.is_some_and(|s| account.admits(s, &user, key))
                    };
                    let devices = person.devices.iter().filter(|(device, key)| {
                        !person.blocked
                            && ours(key)
                            && here.contains_key(*device)
                            && Some(*device) != own.as_ref()
                    });
                    for (device, key) in devices {
                        let new = !found.iter().any(|(_, known, _)| known == device);
                        if let Some(key) = PublicKey::parse(key).ok().filter(|_| new) {
                            found.push((user.clone(), device.clone(), key));
                        }
                    }
                }
            });
        }
        found
    }

    /// Сосед просит картинку, хвалится ею или отдаёт. Кто он, подтвердило само соединение.
    pub(crate) fn on_crest(
        &self,
        online: &Online,
        (user, device): (&str, &str),
        body: Value,
    ) -> Result<()> {
        let word: Word = serde_json::from_value(body)?;
        let known = self.account(online, |account| {
            let server = account.servers.iter().find(|server| server.id == word.server)?;
            let key = account.people.get(user).and_then(|person| person.devices.get(device));
            let member = server.members.iter().any(|member| member.id == user)
                && (user == online.user
                    || key.is_some_and(|key| account.admits(server, user, key)));
            let blocked = account.people.get(user).is_none_or(|person| person.blocked);
            let held = account.crests.get(&word.server).map(|one| one.mark.clone());
            (member && !blocked).then(|| (server.face.clone(), held))
        });
        // Чужому не скажем даже того, что знаем такой сервер.
        let Some((Some(face), held)) = known else { return Ok(()) };
        let lacking = held.as_ref() != Some(&face);
        if word.want.is_some() && word.want == held {
            // Одну и ту же картинку по одному соединению дважды не отдаём.
            if online.mail.lock().fitting(device).crests.insert(face) {
                let data = Some(encode(&self.read_crest(online, &word.server)?));
                self.say(online, device, &Word { data, ..Word::about(&word.server) });
            }
        } else if word.have.as_ref() == Some(&face) && lacking {
            self.say(online, device, &Word { want: Some(face), ..Word::about(&word.server) });
        } else if let Some(data) = word.data.filter(|_| lacking) {
            let data = decode(&data)?;
            check(&data)?;
            anyhow::ensure!(mark(&data) == face, "картинка сервера не та");
            self.keep_crest(online, &word.server, &data)?;
            self.touch();
            self.tell_crest(online, &word.server);
        }
        Ok(())
    }
}
