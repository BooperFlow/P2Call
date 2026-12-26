//! Связка ключей GNOME или KDE по протоколу Secret Service.

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use p2c_crypto::random;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use super::{Key, key};

const SERVICE: &str = "org.freedesktop.secrets";
const ROOT: &str = "/org/freedesktop/secrets";
/// Где искать запись: у каждой установки свой номер.
type Attributes<'a> = HashMap<&'a str, &'a str>;
/// Сессия, параметры шифра, секрет и его тип.
type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

struct Safe {
    bus: Connection,
    session: OwnedObjectPath,
}

/// D-Bus отвечает не сразу, а блокирующий zbus нельзя звать из асинхронного потока.
fn apart<T: Send>(action: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    std::thread::scope(|scope| scope.spawn(action).join())
        .unwrap_or_else(|_| bail!("связка ключей не ответила"))
}

impl Safe {
    fn open() -> Result<Self> {
        let bus = Connection::session()?;
        // Ключ идёт по шине открытым: её и так читает только этот же пользователь.
        let (_, session): (OwnedValue, OwnedObjectPath) =
            proxy(&bus, ROOT, "Service")?.call("OpenSession", &("plain", Value::from("")))?;
        Ok(Self { bus, session })
    }

    fn service(&self) -> Result<Proxy<'_>> {
        proxy(&self.bus, ROOT, "Service")
    }

    /// Система может спросить пароль связки; ждём, пока человек ответит.
    fn answer(&self, prompt: &ObjectPath) -> Result<()> {
        if prompt.as_str() == "/" {
            return Ok(());
        }
        let prompt = proxy(&self.bus, prompt.as_str(), "Prompt")?;
        let mut done = prompt.receive_signal("Completed")?;
        prompt.call::<_, _, ()>("Prompt", &(""))?;
        let answer = done.next().context("связка ключей не ответила")?;
        let (dismissed, _): (bool, OwnedValue) = answer.body().deserialize()?;
        if dismissed {
            bail!("Связка ключей осталась закрытой: приложение не может прочитать свои данные");
        }
        Ok(())
    }

    fn unlock(&self, item: &ObjectPath) -> Result<()> {
        let (_, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) =
            self.service()?.call("Unlock", &(vec![item]))?;
        self.answer(&prompt)
    }
}

fn proxy<'a>(bus: &Connection, path: &'a str, interface: &str) -> Result<Proxy<'a>> {
    let interface = format!("org.freedesktop.Secret.{interface}");
    Ok(Proxy::new(bus, SERVICE, path, interface)?)
}

pub fn protect(key: &Key) -> Result<String> {
    apart(|| {
        let id = random::<8>()?.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        let safe = Safe::open()?;
        let collection = "/org/freedesktop/secrets/aliases/default";
        safe.unlock(&ObjectPath::try_from(collection)?)?;
        let attributes: Attributes = [("application", "app.p2call"), ("vault", id.as_str())].into();
        let properties: HashMap<&str, Value> = [
            ("org.freedesktop.Secret.Item.Label", Value::from("P2Call: ключ хранилища")),
            ("org.freedesktop.Secret.Item.Attributes", Value::from(attributes)),
        ]
        .into();
        let secret: Secret =
            (safe.session.clone(), Vec::new(), key.to_vec(), "application/octet-stream".into());
        let (_, prompt): (OwnedObjectPath, OwnedObjectPath) =
            proxy(&safe.bus, collection, "Collection")?
                .call("CreateItem", &(properties, secret, true))?;
        safe.answer(&prompt)?;
        Ok(id)
    })
}

pub fn restore(id: &str) -> Result<Key> {
    apart(|| {
        let attributes: Attributes = [("application", "app.p2call"), ("vault", id)].into();
        // Сразу после входа в систему связка может ещё запускаться.
        let mut attempt = 0;
        let safe = loop {
            match Safe::open() {
                Ok(safe) => break safe,
                Err(_) if attempt < 10 => std::thread::sleep(Duration::from_millis(500)),
                Err(error) => return Err(error),
            }
            attempt += 1;
        };
        let (open, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) =
            safe.service()?.call("SearchItems", &(attributes))?;
        let item = open.first().or(locked.first()).context("в связке ключей нет записи P2Call")?;
        if open.is_empty() {
            safe.unlock(item)?;
        }
        let secret: Secret =
            proxy(&safe.bus, item.as_str(), "Item")?.call("GetSecret", &(&safe.session))?;
        key(secret.2)
    })
}

pub fn forget(id: &str) -> Result<()> {
    apart(|| {
        let safe = Safe::open()?;
        let attributes: Attributes = [("application", "app.p2call"), ("vault", id)].into();
        let (items, _): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) =
            safe.service()?.call("SearchItems", &(attributes))?;
        for item in items {
            let prompt: OwnedObjectPath =
                proxy(&safe.bus, item.as_str(), "Item")?.call("Delete", &())?;
            safe.answer(&prompt)?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Запускается вручную: на сервере проверок связки ключей нет.
    #[test]
    #[ignore = "нужен рабочий стол со связкой ключей"]
    fn keyring_returns_what_was_stored() {
        let secret = Key::new([7; 32]);
        let id = protect(&secret).unwrap();
        assert_eq!(*restore(&id).unwrap(), *secret);
        assert!(restore("missing").is_err());

        forget(&id).unwrap();
        assert!(restore(&id).is_err());
    }
}
