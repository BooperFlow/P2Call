//! Вызов классов Kotlin, у которых методы статические, а имена известны заранее.

use std::sync::OnceLock;

use anyhow::{Context, Result};
use jni::objects::{GlobalRef, JClass};
use jni::{JNIEnv, JavaVM};

/// Вход для вызовов из Java. Их потоки ничего не знают о среде tokio, а ошибка, которая вышла бы
/// обратно в Java, закрыла бы приложение целиком.
pub fn enter(what: &str, work: impl FnOnce()) {
    let _runtime = tauri::async_runtime::handle().inner().enter();
    if let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
        let text = panic.downcast_ref::<&str>().map(|text| (*text).to_owned());
        let text = text.or_else(|| panic.downcast_ref::<String>().cloned());
        tracing::error!("{what}: {}", text.unwrap_or_default());
    }
}

pub struct Bridge {
    name: &'static str,
    java: OnceLock<(JavaVM, GlobalRef)>,
}

impl Bridge {
    pub const fn new(name: &'static str) -> Self {
        Self { name, java: OnceLock::new() }
    }

    /// Зовётся из `nativeInit` класса: только там его видно загрузчику приложения.
    pub fn init(&self, env: &JNIEnv, class: JClass) {
        match env.get_java_vm().and_then(|vm| Ok((vm, env.new_global_ref(class)?))) {
            Ok(java) => drop(self.java.set(java)),
            Err(error) => tracing::error!("{}: {error}", self.name),
        }
    }

    pub async fn call<T: Send + 'static>(
        &'static self,
        action: impl FnOnce(&mut JNIEnv, &JClass) -> jni::errors::Result<T> + Send + 'static,
    ) -> Result<T> {
        tokio::task::spawn_blocking(move || self.call_now(action)).await?
    }

    /// То же, но не отпуская поток: для тех, кто и так работает в отдельном.
    pub fn call_now<T>(
        &self,
        action: impl FnOnce(&mut JNIEnv, &JClass) -> jni::errors::Result<T>,
    ) -> Result<T> {
        let (vm, class) =
            self.java.get().with_context(|| format!("{}: ещё не готово", self.name))?;
        let mut env = vm.attach_current_thread()?;
        env.with_local_frame(16, |env| -> Result<T> {
            // SAFETY: в `java` лежит глобальная ссылка именно на класс.
            let class = unsafe { JClass::from_raw(class.as_obj().as_raw()) };
            action(env, &class).map_err(|error| p2c_core::calls::platform::describe(env, error))
        })
    }
}
