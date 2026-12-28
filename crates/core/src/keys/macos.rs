//! Связка ключей macOS и iOS: запись отдают только этой же программе этого же человека.
//!
//! Mac узнаёт программу без платного сертификата Apple по точной сборке, и после обновления
//! спрашивал бы пароль. Поэтому старая сборка сама передаёт ключ новой, а та заводит свою запись. Если
//! передать не вышло, остаётся первая запись: система один раз спросит о ней человека.

use anyhow::{Context, Result};
use p2c_crypto::random;
use security_framework::item::{ItemClass, ItemSearchOptions, Limit};
use security_framework::passwords::{
    delete_generic_password, get_generic_password, set_generic_password,
};

use super::{Key, key};

/// Под этим именем запись видна в «Связке ключей».
const SERVICE: &str = "P2Call";

pub fn protect(key: &Key) -> Result<String> {
    // У каждой установки свой номер: старая запись не должна пропасть.
    let id = random::<8>()?.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    let id = format!("{id}{}", mark());
    set_generic_password(SERVICE, &id, key.as_slice())?;
    Ok(id)
}

pub fn restore(id: &str) -> Result<Key> {
    #[cfg(target_os = "macos")]
    if let Some(secret) = update::own(id) {
        return key(secret);
    }
    let secret = get_generic_password(SERVICE, id).context("в связке ключей нет записи P2Call")?;
    let secret = key(secret)?;
    #[cfg(target_os = "macos")]
    update::remember(id, &secret);
    Ok(secret)
}

/// Убирает и первую запись, и те, что завели себе обновления.
pub fn forget(id: &str) -> Result<()> {
    let copies = format!("{}/", id.split('/').next().unwrap_or(id));
    let all = ItemSearchOptions::new()
        .class(ItemClass::generic_password())
        .service(SERVICE)
        .load_attributes(true)
        .limit(Limit::All)
        .search()?;
    let names = all.iter().filter_map(|item| item.simplify_dict()?.remove("acct"));
    for name in names.filter(|name| name == id || name.starts_with(&copies)) {
        delete_generic_password(SERVICE, &name)?;
    }
    Ok(())
}

/// Какая версия завела запись.
fn mark() -> &'static str {
    concat!("/", env!("CARGO_PKG_VERSION"))
}

#[cfg(target_os = "macos")]
pub mod update {
    use std::io::{Read, Write};
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use parking_lot::Mutex;
    use security_framework::os::macos::keychain::SecKeychain;

    use super::*;

    /// С этим словом программа не запускается, а только берёт ключ у прежней сборки.
    pub const TAKE: &str = "--take-key";
    const PATIENCE: Duration = Duration::from_secs(10);

    /// Запись, которой открыто хранилище.
    static OPENED: Mutex<Option<String>> = Mutex::new(None);

    fn own_name(id: &str) -> Option<String> {
        (!id.ends_with(mark())).then(|| format!("{}{}", id.split('/').next().unwrap(), mark()))
    }

    pub(super) fn own(id: &str) -> Option<Vec<u8>> {
        *OPENED.lock() = Some(id.to_owned());
        get_generic_password(SERVICE, &own_name(id)?).ok()
    }

    /// Человек разрешил прочесть чужую запись: второй раз его спрашивать незачем.
    pub(super) fn remember(id: &str, key: &Key) {
        if let Some(name) = own_name(id)
            && let Err(error) = set_generic_password(SERVICE, &name, key.as_slice())
        {
            tracing::warn!("своя запись в связке ключей: {error}");
        }
    }

    /// Ключ для следующей сборки. Брать его нужно до обновления: потом файл программы уже другой, и
    /// связка ключей может её не узнать.
    pub struct Parcel {
        id: String,
        key: Key,
    }

    pub fn pack() -> Option<Parcel> {
        let id = OPENED.lock().clone()?;
        let key = restore(&id).inspect_err(|error| tracing::warn!("ключ: {error:#}")).ok()?;
        Some(Parcel { id, key })
    }

    impl Parcel {
        /// Отдаёт ключ программе `program` через канал, который видят только она и мы.
        pub fn hand_over(&self, program: &Path) -> Result<()> {
            let mut child = Command::new(program)
                .args([TAKE, &self.id])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            let sent = child.stdin.take().context("нет канала")?.write_all(self.key.as_slice());
            let start = Instant::now();
            loop {
                if let Some(status) = child.try_wait()? {
                    sent?;
                    anyhow::ensure!(status.success(), "новая сборка не взяла ключ: {status}");
                    return Ok(());
                }
                if start.elapsed() > PATIENCE {
                    child.kill()?;
                    child.wait()?;
                    anyhow::bail!("новая сборка не ответила");
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    /// Новая сборка берёт ключ у прежней. Окон тут ещё нет, и спрашивать человека не о чем.
    pub fn take(id: &str) -> Result<()> {
        let _quiet = SecKeychain::disable_user_interaction()?;
        let mut secret = zeroize::Zeroizing::new(Vec::new());
        std::io::stdin().take(64).read_to_end(&mut secret)?;
        let secret = key(secret.to_vec())?;
        let Some(name) = own_name(id) else { return Ok(()) };
        // Запись могла остаться от прошлой попытки.
        let _ = delete_generic_password(SERVICE, &name);
        set_generic_password(SERVICE, &name, secret.as_slice())?;
        anyhow::ensure!(get_generic_password(SERVICE, &name)? == *secret, "записался другой ключ");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keychain_returns_what_was_stored() {
        let secret = Key::new([7; 32]);
        let id = protect(&secret).unwrap();
        assert_eq!(*restore(&id).unwrap(), *secret);
        assert!(restore("missing").is_err());

        forget(&id).unwrap();
        assert!(restore(&id).is_err());
    }

    /// Запись прежней версии: своя копия появляется сама, а исчезают они вместе.
    #[cfg(target_os = "macos")]
    #[test]
    fn next_version_keeps_its_own_copy() {
        let secret = Key::new([9; 32]);
        let old = format!("{:x}/0.0.1", std::process::id());
        set_generic_password(SERVICE, &old, secret.as_slice()).unwrap();
        assert!(update::own(&old).is_none());
        assert_eq!(*restore(&old).unwrap(), *secret);
        assert_eq!(update::own(&old).unwrap(), *secret);
        forget(&old).unwrap();
        assert!(update::own(&old).is_none() && restore(&old).is_err());
    }
}
