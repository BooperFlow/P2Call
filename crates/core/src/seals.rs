//! Сменные печати: общий секрет двух устройств поверх их долгих ключей.
//!
//! В приглашениях к соединению лежат сетевые адреса, а идут приглашения через сервер. Долгий ключ
//! их закрывает, но тот, кто записал их и позже украл ключ, узнал бы старые адреса. Поэтому
//! устройства при встрече, внутри туннеля с одноразовыми ключами, договариваются о новом секрете,
//! а прежний стирают: открыть старое становится нечем.
//!
//! Пока общего секрета нет, адресов не отправляем вовсе. Сначала идёт приглашение без них, и секрет
//! приходит в ответе: он закрыт одноразовыми ключами обеих сторон.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use p2c_crypto::{Binding, Offer, PublicKey, Received, Secret};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::core::{Core, Online, now};
use crate::store::Account;

/// Как часто менять печать. Хранилище переписывается целиком, поэтому не при каждой встрече.
const AGE: i64 = 60 * 60 * 1000;
/// Старше этого приглашение или просьба забыть печать — повтор чужой записи.
const STALE: i64 = 15 * 60 * 1000;
/// Сколько ещё помнить прежнюю печать. Дольше, чем годится приглашение под ней: иначе повтор
/// старого выглядел бы как потерянная печать, и сервер смог бы снимать их сам.
const GRACE: Duration = Duration::from_secs(16 * 60);
/// Печатей одного устройства: нынешняя, прежняя и те, о которых ещё договариваемся. На каждое
/// приглашение без адресов приходится своя, и под любой из них может уже идти следующее.
const KEPT: usize = 8;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Seal {
    id: String,
    key: String,
    at: i64,
    /// Собеседник её точно получил: до этого под ней ничего не отправляем.
    sure: bool,
    /// Собеседник знает, что она есть и у нас: до этого он может запечатывать прежней.
    #[serde(default = "yes")]
    both: bool,
}

fn yes() -> bool {
    true
}

/// Приглашение и запечатанный номер печати, под которой оно ушло.
pub(crate) struct Sealed {
    pub offer: Offer,
    pub text: String,
    pub seal: Option<String>,
}

/// Номер печати подтверждает ключ отправителя, поэтому подставить другой сервер не может.
#[derive(Serialize, Deserialize)]
struct Label {
    id: String,
    at: i64,
}

fn label<'a>(binding: &Binding<'a>) -> Binding<'a> {
    Binding { place: "seal", ..*binding }
}

impl Seal {
    pub(crate) fn secret(&self) -> Option<Secret> {
        Secret::parse(&self.key).ok()
    }
}

impl Account {
    fn seals_of(&mut self, device: &str) -> &mut Vec<Seal> {
        self.seals.entry(device.to_owned()).or_default()
    }

    fn add_seal(&mut self, device: &str, seal: Seal) {
        // Отвязанные устройства и бывшие знакомые сюда уже не вернутся.
        let people = &self.people;
        self.seals.retain(|known, _| {
            known == device || people.values().any(|person| person.devices.contains_key(known))
        });
        let seals = self.seals_of(device);
        seals.retain(|known| known.id != seal.id);
        seals.push(seal);
        while seals.len() > KEPT {
            // Нынешняя печать остаётся, сколько бы новых ни предлагали.
            let last = seals.iter().rposition(|seal| seal.sure);
            seals.remove(usize::from(last == Some(0)));
        }
    }

    /// У собеседника нет этой печати, а если она не названа — нет никаких.
    fn forget_seal(&mut self, device: &str, id: Option<&str>) {
        let seals = self.seals_of(device);
        seals.retain(|seal| id.is_some_and(|id| seal.id != id));
        if seals.is_empty() {
            self.seals.remove(device);
        }
    }

    /// Обе стороны знают новую печать: прежние больше не нужны.
    fn drop_old_seals(&mut self, device: &str, id: &str) {
        let seals = self.seals_of(device);
        if let Some(index) = seals.iter().position(|seal| seal.id == id && seal.sure) {
            seals.drain(..index);
        }
    }

    /// Прежние печати, которые не успели стереть до выхода.
    pub(crate) fn drop_stale_seals(&mut self) {
        for seals in self.seals.values_mut() {
            let last = seals.iter().rposition(|seal| seal.sure && seal.both).unwrap_or_default();
            seals.drain(..last);
        }
    }
}

impl Core {
    /// Есть ли печать, под которой можно отправить адреса.
    pub(crate) fn has_seal(&self, online: &Online, device: &str) -> bool {
        self.account(online, |account| {
            account.seals.get(device).is_some_and(|seals| seals.iter().any(|seal| seal.sure))
        })
    }

    /// Нынешний общий секрет с устройством и его номер, а если номер назван — секрет под ним.
    pub(crate) fn common_secret(
        &self,
        online: &Online,
        device: &str,
        id: Option<&str>,
    ) -> Option<(String, Secret)> {
        let seal = self.account(online, |account| {
            let mut seals = account.seals.get(device)?.iter();
            match id {
                Some(id) => seals.find(|seal| seal.id == id).cloned(),
                None => seals.rfind(|seal| seal.sure).cloned(),
            }
        })?;
        Some((seal.id, Secret::parse(&seal.key).ok()?))
    }

    /// Придумывает печать в ответ на приглашение без адресов. Дошла ли она, покажет приглашение,
    /// которое придёт уже под ней.
    pub(crate) fn first_seal(&self, online: &Online, device: &str, id: &str) -> Result<String> {
        let key = Secret::generate()?.to_text();
        let seal =
            Seal { id: id.to_owned(), key: key.clone(), at: now(), sure: false, both: false };
        self.change_account(online, |account| account.add_seal(device, seal))?;
        Ok(key)
    }

    /// Печать из ответа на наше приглашение без адресов.
    pub(crate) fn take_seal(
        &self,
        online: &Online,
        device: &str,
        id: &str,
        key: &str,
    ) -> Result<()> {
        let key = Secret::parse(key)?.to_text();
        let seal = Seal { id: id.to_owned(), key, at: now(), sure: true, both: false };
        self.change_account(online, |account| account.add_seal(device, seal))
    }

    /// Запечатывает приглашение самым свежим, что есть у обоих.
    pub(crate) fn seal_offer(
        &self,
        online: &Online,
        device: &str,
        key: &PublicKey,
        binding: Binding,
        note: &[u8],
    ) -> Result<Sealed> {
        let seal = self.account(online, |account| {
            account.seals.get(device)?.iter().rfind(|seal| seal.sure).cloned()
        });
        let Some(Seal { id, key: secret, .. }) = seal else {
            let (offer, text) = online.identity.offer(key, binding, note, None)?;
            return Ok(Sealed { offer, text, seal: None });
        };
        let name = serde_json::to_vec(&Label { id, at: now() })?;
        let seal = Some(online.identity.seal(key, label(&binding), &name)?);
        let secret = Secret::parse(&secret)?;
        let (offer, text) = online.identity.offer(key, binding, note, Some(&secret))?;
        Ok(Sealed { offer, text, seal })
    }

    /// Открывает приглашение. `None` — оно под печатью, которой здесь нет, и собеседника об этом
    /// попросили узнать: он позовёт снова.
    pub(crate) fn open_offer(
        self: &Arc<Self>,
        online: &Arc<Online>,
        device: &str,
        key: &PublicKey,
        binding: Binding,
        sealed: &str,
        seal: &Value,
    ) -> Result<Option<(Received, Vec<u8>)>> {
        let Some(seal) = seal.as_str() else {
            return online.identity.receive(key, binding, sealed, None).map(Some);
        };
        let name = online.identity.open(key, label(&binding), seal)?;
        let Label { id, at } = serde_json::from_slice(&name)?;
        if (now() - at).abs() > STALE {
            bail!("приглашение просрочено или часы сбиты");
        }
        let known = self.account(online, |account| {
            account.seals.get(device)?.iter().find(|seal| seal.id == id).cloned()
        });
        let Some(known) = known else {
            self.ask_reseal(online, device, key, &id)?;
            return Ok(None);
        };
        let secret = Secret::parse(&known.key)?;
        let opened = online.identity.receive(key, binding, sealed, Some(&secret))?;
        if !(known.sure && known.both) {
            self.settle_seal(online, device, &id)?;
        }
        Ok(Some(opened))
    }

    /// Соединение открылось: пора ли сменить печать. Предлагает устройство с меньшим номером.
    pub(crate) fn renew_seal(&self, online: &Online, device: &str) -> Result<()> {
        if online.device().is_none_or(|own| own.as_str() >= device) {
            return Ok(());
        }
        let last = self.account(online, |account| account.seals.get(device)?.last().cloned());
        let seal = match last {
            Some(seal) if seal.sure && now() - seal.at < AGE => return Ok(()),
            // Прошлое предложение могло не дойти: повторяем его же.
            Some(seal) if !seal.sure => seal,
            _ => {
                let key = Secret::generate()?.to_text();
                let id = Uuid::new_v4().simple().to_string();
                let seal = Seal { id, key, at: now(), sure: false, both: false };
                self.change_account(online, |account| account.add_seal(device, seal.clone()))?;
                seal
            }
        };
        let word = json!({ "t": "seal", "id": seal.id, "key": seal.key });
        online.mail.lock().whisper(device, &word);
        Ok(())
    }

    /// Слово о печати. Годится только изнутри соединения: такому же с сервера верить нельзя.
    pub(crate) fn on_seal(
        self: &Arc<Self>,
        online: &Arc<Online>,
        device: &str,
        body: &Value,
    ) -> Result<()> {
        let id = body["id"].as_str().context("печать без номера")?;
        Uuid::parse_str(id).context("непонятный номер печати")?;
        let Some(key) = body["key"].as_str() else {
            return self.settle_seal(online, device, id);
        };
        if online.device().is_none_or(|own| own.as_str() <= device) {
            bail!("печать предлагает не та сторона");
        }
        let key = Secret::parse(key)?.to_text();
        let seal = Seal { id: id.to_owned(), key, at: now(), sure: true, both: false };
        self.change_account(online, |account| account.add_seal(device, seal))?;
        let told = online.mail.lock().tell(device, &json!({ "t": "seal", "id": id }));
        let (core, session) = (self.clone(), online.clone());
        let (device, id) = (device.to_owned(), id.to_owned());
        tokio::spawn(async move {
            // Не дошло — собеседник ещё пользуется прежней, и при новой встрече повторит.
            if let Some(told) = told
                && told.await.is_ok()
            {
                let _ = core.settle_seal(&session, &device, &id);
            }
        });
        Ok(())
    }

    /// Стирает прежние печати, когда приглашений под ними уже не примут.
    fn forget_later(self: &Arc<Self>, online: &Arc<Online>, device: &str, id: &str) {
        let (core, session) = (Arc::downgrade(self), Arc::downgrade(online));
        let (device, id) = (device.to_owned(), id.to_owned());
        tokio::spawn(async move {
            tokio::time::sleep(GRACE).await;
            if let (Some(core), Some(online)) = (core.upgrade(), session.upgrade()) {
                let _ = core.change_account(&online, |a| a.drop_old_seals(&device, &id));
            }
        });
    }

    /// Печать есть у обоих.
    fn settle_seal(self: &Arc<Self>, online: &Arc<Online>, device: &str, id: &str) -> Result<()> {
        let news = self.account(online, |account| {
            let mut seals = account.seals.get(device).into_iter().flatten();
            seals.any(|seal| seal.id == id && !(seal.sure && seal.both))
        });
        if !news {
            return Ok(());
        }
        self.change_account(online, |account| {
            let seals = account.seals_of(device).iter_mut();
            seals.filter(|seal| seal.id == id).for_each(|seal| {
                (seal.sure, seal.both) = (true, true);
            });
        })?;
        self.forget_later(online, device, id);
        Ok(())
    }

    /// Просит забыть печать, которой здесь нет: например, хранилище вернули из копии. Просьба
    /// запечатана ключом устройства, иначе сервер мог бы снимать печати сам.
    fn ask_reseal(
        &self,
        online: &Arc<Online>,
        device: &str,
        key: &PublicKey,
        missing: &str,
    ) -> Result<()> {
        let own = online.device().context("нет устройства")?;
        // Остальные печати целы: стереть и их — значило бы потерять то, о чём только что договорились.
        tracing::debug!("такой печати нет, просим её забыть");
        let id = Uuid::new_v4().to_string();
        let binding = Binding { id: &id, place: "reseal", from_device: &own, to_device: device };
        let sealed = online.identity.seal(key, binding, now().to_string().as_bytes())?;
        // До 0.12.0 этого не читают и забывают все.
        let which = Binding { place: "reseal-which", ..binding };
        let which = online.identity.seal(key, which, missing.as_bytes())?;
        let (online, device) = (online.clone(), device.to_owned());
        tokio::spawn(async move {
            let word = json!({ "t": "reseal", "id": id, "box": sealed, "which": which });
            if let Err(error) = online.signal(&own, &device, &word).await {
                tracing::info!("печать: {}", p2c_net::explain(&error));
            }
        });
        Ok(())
    }

    pub(crate) fn on_reseal(
        &self,
        online: &Online,
        device: &str,
        key: &PublicKey,
        body: &Value,
    ) -> Result<()> {
        let text = |name: &str| body[name].as_str().context("неполная просьба");
        let (id, own) = (text("id")?, online.device().context("нет устройства")?);
        let binding = Binding { id, place: "reseal", from_device: device, to_device: &own };
        let at = online.identity.open(key, binding, text("box")?)?;
        let at: i64 = std::str::from_utf8(&at)?.parse()?;
        if (now() - at).abs() > STALE || !online.mail.lock().is_news(id) {
            bail!("просьба о печати просрочена или уже была");
        }
        tracing::debug!("собеседник потерял печать");
        let which = match body["which"].as_str() {
            Some(sealed) => {
                let binding = Binding { place: "reseal-which", ..binding };
                Some(String::from_utf8(online.identity.open(key, binding, sealed)?)?)
            }
            None => None,
        };
        self.change_account(online, |account| account.forget_seal(device, which.as_deref()))?;
        // Соединение уже открыто — новую печать обсудим прямо в нём.
        if !self.has_seal(online, device)
            && online.mail.lock().near().iter().any(|(_, known)| known == device)
        {
            self.renew_seal(online, device)?;
        }
        online.mail.lock().wake(&[device.to_owned()].into());
        online.mailbox.notify_one();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Person;

    fn seal(id: &str, sure: bool) -> Seal {
        Seal { id: id.to_owned(), key: String::new(), at: 0, sure, both: sure }
    }

    #[test]
    fn old_seals_leave_only_when_both_sides_have_the_new_one() {
        let mut account = Account::default();
        let ids = |account: &Account| -> Vec<String> {
            account.seals["d"].iter().map(|seal| seal.id.clone()).collect()
        };
        account.add_seal("d", seal("1", true));
        account.add_seal("d", seal("2", false));
        account.drop_old_seals("d", "2");
        assert_eq!(ids(&account), ["1", "2"]);
        account.seals_of("d")[1].sure = true;
        account.drop_old_seals("d", "2");
        assert_eq!(ids(&account), ["2"]);
        account.add_seal("d", seal("6", false));
        account.drop_stale_seals();
        assert_eq!(ids(&account), ["2", "6"]);
        for id in 10..30 {
            account.add_seal("d", seal(&id.to_string(), false));
        }
        let left = ids(&account);
        assert_eq!((left.len(), left[0].as_str()), (KEPT, "2"), "нынешнюю печать не вытеснить");
    }

    #[test]
    fn one_lost_seal_does_not_take_the_others_along() {
        let mut account = Account::default();
        account.add_seal("d", seal("1", true));
        account.add_seal("d", seal("2", true));
        account.forget_seal("d", Some("1"));
        account.forget_seal("d", Some("чужая"));
        assert_eq!(account.seals["d"].len(), 1);
        account.forget_seal("d", Some("2"));
        assert!(!account.seals.contains_key("d"));
        // Просьба прежней версии.
        account.add_seal("d", seal("3", true));
        account.forget_seal("d", None);
        assert!(account.seals.is_empty());
    }

    #[test]
    fn a_seal_the_peer_may_still_use_survives_a_restart() {
        let mut account = Account::default();
        account.add_seal("d", seal("1", true));
        account.add_seal("d", Seal { both: false, ..seal("2", true) });
        account.drop_stale_seals();
        assert_eq!(account.seals["d"].len(), 2, "собеседник мог не узнать, что новая дошла");
        account.seals_of("d")[1].both = true;
        account.drop_stale_seals();
        assert_eq!(account.seals["d"].len(), 1);
        // Хранилища прежних версий.
        let old: Seal = serde_json::from_str(r#"{"id":"1","key":"","at":0,"sure":true}"#).unwrap();
        assert!(old.both);
    }

    #[test]
    fn seals_of_forgotten_devices_are_erased() {
        let mut account = Account::default();
        let friend = Person { devices: [("a".into(), "k".into())].into(), ..Person::default() };
        account.people.insert("anna".into(), friend);
        account.add_seal("a", seal("1", true));
        account.add_seal("b", seal("2", true));
        account.add_seal("a", seal("3", true));
        assert_eq!(account.seals.keys().collect::<Vec<_>>(), ["a"]);
    }
}
