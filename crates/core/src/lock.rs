//! Пароль на приложение: смена ключа хранилища и блокировка, пока человека нет рядом.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use anyhow::{Result, bail};
use parking_lot::Mutex;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::core::Core;
use crate::{files, keys};

/// Пароль на запуск перебирают на своём компьютере, и ограничить попытки там некому.
const MIN_LOCK: usize = 8;
const LOOK: Duration = Duration::from_secs(5);

/// Следит, есть ли человек за приложением.
pub(crate) struct Watch {
    /// Окно закрыто паролем, а связь работает.
    covered: AtomicBool,
    /// Когда человек последний раз что-то делал. Часы настоящие: сон компьютера тоже считается.
    active: Mutex<SystemTime>,
    /// Перепечатывает файлы кто-то один.
    resealing: Mutex<()>,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            covered: AtomicBool::default(),
            active: Mutex::new(SystemTime::now()),
            resealing: Mutex::default(),
        }
    }
}

impl Watch {
    pub fn awake(&self) {
        *self.active.lock() = SystemTime::now();
    }

    fn idle(&self) -> Duration {
        self.active.lock().elapsed().unwrap_or_default()
    }
}

impl Core {
    /// Открывает хранилище или снимает блокировку паролем, который выбрал человек.
    pub async fn unlock_with(self: &Arc<Self>, password: &str) -> Result<()> {
        let (core, password) = (self.clone(), Zeroizing::new(password.to_owned()));
        let covered = self.is_covered();
        // Пароль проверяется долго нарочно.
        tokio::task::spawn_blocking(move || match covered {
            true => keys::check(&core.options.dir, &password),
            false => core.open_vault(Some(&password)),
        })
        .await??;
        self.guard.awake();
        self.guard.covered.store(false, Ordering::Relaxed);
        if covered {
            self.touch();
        } else {
            self.go_on();
        }
        Ok(())
    }

    /// Ставит, меняет или снимает пароль на приложение. С новым паролем меняется и ключ: прежний
    /// уже лежал без пароля и мог утечь.
    pub async fn lock_with(self: &Arc<Self>, old: &str, new: &str) -> Result<()> {
        let store = self.vault()?.store.clone();
        if !new.is_empty() && new.chars().count() < MIN_LOCK {
            bail!("Пароль слишком короткий: нужно хотя бы {MIN_LOCK} символов");
        }
        let dir = self.options.dir.clone();
        let (old, new) = (Zeroizing::new(old.to_owned()), Zeroizing::new(new.to_owned()));
        tokio::task::spawn_blocking(move || {
            if new.is_empty() {
                keys::bare(&dir, &old)?;
            } else {
                store.rekey(&dir, &keys::change(&dir, Some(&old), &new)?)?;
            }
            store.locked.store(!new.is_empty(), Ordering::Relaxed);
            anyhow::Ok(())
        })
        .await??;
        self.finish_reseal();
        self.touch();
        Ok(())
    }

    /// Перепечатывает всё, что запечатано прежним ключом, и забывает его. Прерванное продолжится
    /// при следующем запуске.
    pub(crate) fn finish_reseal(self: &Arc<Self>) {
        let old = |core: &Self| {
            core.vault().map_or(0, |vault| vault.store.read(|saved| saved.old_keys.len()))
        };
        if old(self) == 0 {
            return;
        }
        let core = self.clone();
        tokio::task::spawn_blocking(move || {
            let _turn = core.guard.resealing.lock();
            let count = old(&core);
            match core.reseal() {
                Ok(()) if count > 0 => {
                    if let Ok(vault) = core.vault() {
                        vault.store.drop_old_keys(count);
                    }
                }
                Ok(()) => {}
                Err(error) => tracing::warn!("новый ключ хранилища: {error:#}"),
            }
        });
    }

    fn reseal(&self) -> Result<()> {
        let vault = self.vault()?;
        for (file, _) in files::list(&self.options.dir.join("history"), "log")? {
            vault.history.lock().reseal(&file)?;
        }
        let sealer = vault.store.sealer();
        for (folder, kind) in [
            ("photos", "photo"),
            ("faces", "face"),
            ("walls", "wall"),
            ("carry", "carry"),
            ("mesh", "mesh"),
        ] {
            for (name, path) in files::list(&self.options.dir.join(folder), "bin")? {
                let Ok(id) = Uuid::parse_str(&name) else { continue };
                let label = format!("{kind}/{id}");
                let Some(sealed) = files::read(&path)? else { continue };
                if sealer.is_fresh(&label, &sealed) {
                    continue;
                }
                // Испорченный файл таким и останется: прежний ключ ему уже не поможет.
                let Ok(data) = sealer.open(&label, &sealed) else { continue };
                let sealed = sealer.seal(&label, &Zeroizing::new(data))?;
                // Пока читали, его могли удалить: возвращать удалённое нельзя.
                if path.exists() {
                    files::write(&path, &sealed)?;
                }
            }
        }
        Ok(())
    }

    // ---------------------------------------------------------------- блокировка

    /// Закрыто ли окно паролем при открытом хранилище.
    pub fn is_covered(&self) -> bool {
        self.guard.covered.load(Ordering::Relaxed)
    }

    /// Человек что-то делает.
    pub fn awake(&self) {
        self.guard.awake();
    }

    /// Закрывает окно паролем. Звонки и сообщения продолжают приходить.
    pub async fn cover(&self) -> Result<()> {
        let vault = self.vault()?;
        if !vault.store.locked.load(Ordering::Relaxed) {
            bail!("Сначала поставьте пароль на запуск");
        }
        if self.voice.view().0.is_some() {
            bail!("Сначала закончите разговор");
        }
        self.guard.covered.store(true, Ordering::Relaxed);
        // На закрытом экране никто ничего не читает и не слушает себя.
        self.view(None)?;
        self.voice.audio.set_mic_test(false);
        self.touch();
        Ok(())
    }

    pub(crate) fn watch_idle(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(LOOK).await;
                let Some(core) = weak.upgrade() else { return };
                let after = Duration::from_secs(u64::from(core.settings().lock_after) * 60);
                let locked =
                    core.vault().is_ok_and(|vault| vault.store.locked.load(Ordering::Relaxed));
                if core.voice.view().0.is_some() {
                    // Разговор — тоже дело, даже если руки не на клавиатуре.
                    core.awake();
                } else if locked
                    && !after.is_zero()
                    && !core.is_covered()
                    && core.guard.idle() >= after
                    && let Err(error) = core.cover().await
                {
                    tracing::warn!("блокировка: {error:#}");
                }
            }
        });
    }
}
