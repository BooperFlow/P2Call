//! Звук Android. Устройства, маршрут и потоки держит `app.p2call.AudioBridge` (Kotlin):
//! только через Java видны Bluetooth-гарнитуры и режим разговора. Сюда приходят и отсюда
//! уходят кадры 48 кГц, 16 бит.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

use anyhow::{Context, Result, anyhow};
use jni::objects::{GlobalRef, JByteBuffer, JClass, JObject, JString, JValue};
use jni::sys::{jint, jlong};
use jni::{JNIEnv, JavaVM};
use p2c_shared::{AudioDevice, AudioDevices};
use parking_lot::Mutex;

struct Java {
    vm: JavaVM,
    bridge: GlobalRef,
}

type Notify = Box<dyn Fn() + Send + Sync>;

/// Обрабатывает очередные 10 мс звука на месте.
type Process = Box<dyn FnMut(&mut [i16]) + Send>;

/// Что делать с буфером открытого потока.
struct Endpoint {
    run: Mutex<Process>,
    failed: Notify,
}

static JAVA: OnceLock<Java> = OnceLock::new();
static ENDPOINTS: Mutex<Option<HashMap<i64, Arc<Endpoint>>>> = Mutex::new(None);
static DEVICES_CHANGED: Mutex<Option<Notify>> = Mutex::new(None);

fn call<T>(action: impl FnOnce(&mut JNIEnv, &JClass) -> jni::errors::Result<T>) -> Result<T> {
    let java = JAVA.get().context("звук Android ещё не готов")?;
    let mut env = java.vm.attach_current_thread_permanently()?;
    env.with_local_frame(16, |env| -> Result<T> {
        // SAFETY: в `bridge` лежит глобальная ссылка именно на класс.
        let class = unsafe { JClass::from_raw(java.bridge.as_obj().as_raw()) };
        action(env, &class).map_err(|error| describe(env, error))
    })
}

fn describe(env: &mut JNIEnv, error: jni::errors::Error) -> anyhow::Error {
    if !env.exception_check().unwrap_or(false) {
        return error.into();
    }
    let thrown = env.exception_occurred();
    let _ = env.exception_clear();
    let text = thrown.and_then(|thrown| {
        let text = env.call_method(&thrown, "getMessage", "()Ljava/lang/String;", &[])?.l()?;
        string(env, text)
    });
    anyhow!(text.unwrap_or_else(|_| error.to_string()))
}

fn string(env: &mut JNIEnv, value: JObject) -> jni::errors::Result<String> {
    Ok(env.get_string(&JString::from(value))?.into())
}

pub fn list_devices() -> AudioDevices {
    let read = || -> Result<AudioDevices> {
        let json = call(|env, bridge| {
            let value =
                env.call_static_method(bridge, "devices", "()Ljava/lang/String;", &[])?.l()?;
            string(env, value)
        })?;
        Ok(serde_json::from_str(&json)?)
    };
    read().unwrap_or_else(|error| {
        tracing::warn!("список устройств: {error:#}");
        AudioDevices::default()
    })
}

/// Куда можно отправить разговор: список JSON с `id`, `name`, `kind` и `active`.
pub fn routes() -> Result<String> {
    call(|env, bridge| {
        let value = env.call_static_method(bridge, "routes", "()Ljava/lang/String;", &[])?.l()?;
        string(env, value)
    })
}

/// Весь звук телефона и отдельно каждое приложение.
pub fn sounds() -> Vec<AudioDevice> {
    let read = || -> Result<Vec<AudioDevice>> {
        let json = call(|env, bridge| {
            let value =
                env.call_static_method(bridge, "sounds", "()Ljava/lang/String;", &[])?.l()?;
            string(env, value)
        })?;
        Ok(serde_json::from_str(&json)?)
    };
    read().unwrap_or_else(|error| {
        tracing::warn!("список приложений: {error:#}");
        Vec::new()
    })
}

/// Вызывается, когда гарнитуру подключили или отключили.
pub(crate) fn on_devices_changed(notify: impl Fn() + Send + Sync + 'static) {
    *DEVICES_CHANGED.lock() = Some(Box::new(notify));
}

/// Открытый поток Android; закрывается вместе со значением.
pub(crate) struct Stream(i64);

impl Stream {
    fn new(
        run: impl FnMut(&mut [i16]) + Send + 'static,
        failed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        static NEXT: AtomicI64 = AtomicI64::new(1);
        let handle = NEXT.fetch_add(1, Relaxed);
        let endpoint = Endpoint { run: Mutex::new(Box::new(run)), failed: Box::new(failed) };
        ENDPOINTS.lock().get_or_insert_default().insert(handle, Arc::new(endpoint));
        Self(handle)
    }

    /// Моно. Возвращает и id устройства, которое открылось на деле.
    pub fn microphone(
        id: Option<&str>,
        natural: bool,
        run: impl FnMut(&mut [i16]) + Send + 'static,
        failed: impl Fn() + Send + Sync + 'static,
    ) -> Result<(String, Self)> {
        let stream = Self::new(run, failed);
        let actual = call(|env, bridge| {
            let id = nullable(env, id)?;
            let actual = env
                .call_static_method(
                    bridge,
                    "openMicrophone",
                    "(JLjava/lang/String;Z)Ljava/lang/String;",
                    &[stream.0.into(), (&id).into(), natural.into()],
                )?
                .l()?;
            string(env, actual)
        })?;
        Ok((actual, stream))
    }

    /// Звук других приложений, стерео; `id` — из [`sounds`].
    pub fn app_audio(
        id: &str,
        run: impl FnMut(&mut [i16]) + Send + 'static,
        failed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let stream = Self::new(run, failed);
        call(|env, bridge| {
            let id = env.new_string(id)?;
            let args = [JValue::Long(stream.0), (&id).into()];
            env.call_static_method(bridge, "openAppAudio", "(JLjava/lang/String;)V", &args)?.v()
        })?;
        Ok(stream)
    }

    /// Стерео; `run` заполняет буфер.
    pub fn output(
        id: Option<&str>,
        run: impl FnMut(&mut [i16]) + Send + 'static,
        failed: impl Fn() + Send + Sync + 'static,
    ) -> Result<(String, Self)> {
        let stream = Self::new(run, failed);
        let actual = call(|env, bridge| {
            let id = nullable(env, id)?;
            let actual = env
                .call_static_method(
                    bridge,
                    "openOutput",
                    "(JLjava/lang/String;)Ljava/lang/String;",
                    &[stream.0.into(), (&id).into()],
                )?
                .l()?;
            string(env, actual)
        })?;
        Ok((actual, stream))
    }
}

fn nullable<'a>(env: &mut JNIEnv<'a>, text: Option<&str>) -> jni::errors::Result<JObject<'a>> {
    Ok(match text {
        Some(text) => env.new_string(text)?.into(),
        None => JObject::null(),
    })
}

impl Drop for Stream {
    fn drop(&mut self) {
        // Kotlin вернётся, только когда поток остановлен и буферов больше не будет.
        let closed = call(|env, bridge| {
            env.call_static_method(bridge, "close", "(J)V", &[JValue::Long(self.0)])?.v()
        });
        if let Err(error) = closed {
            tracing::warn!("закрытие звука: {error:#}");
        }
        if let Some(endpoints) = &mut *ENDPOINTS.lock() {
            endpoints.remove(&self.0);
        }
    }
}

fn endpoint(handle: i64) -> Option<Arc<Endpoint>> {
    ENDPOINTS.lock().as_ref()?.get(&handle).cloned()
}

fn run(env: &JNIEnv, handle: jlong, buffer: &JByteBuffer, samples: jint) {
    let Some(endpoint) = endpoint(handle) else { return };
    let (Ok(address), Ok(capacity)) =
        (env.get_direct_buffer_address(buffer), env.get_direct_buffer_capacity(buffer))
    else {
        return;
    };
    let samples = (samples.max(0) as usize).min(capacity / 2);
    if !address.cast::<i16>().is_aligned() {
        return;
    }
    // SAFETY: прямой буфер жив на время вызова, выровнен (проверено выше), длина ограничена
    // его ёмкостью, а Kotlin не трогает его, пока вызов не вернётся.
    let data = unsafe { std::slice::from_raw_parts_mut(address.cast::<i16>(), samples) };
    (endpoint.run.lock())(data);
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_AudioBridge_nativeInit(env: JNIEnv, bridge: JClass) {
    let java =
        env.get_java_vm().and_then(|vm| Ok(Java { vm, bridge: env.new_global_ref(bridge)? }));
    match java {
        Ok(java) => drop(JAVA.set(java)),
        Err(error) => tracing::error!("звук Android: {error}"),
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_AudioBridge_nativeDevicesChanged(_: JNIEnv, _: JClass) {
    if let Some(notify) = &*DEVICES_CHANGED.lock() {
        notify();
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_AudioBridge_nativeCaptured(
    env: JNIEnv,
    _: JClass,
    handle: jlong,
    buffer: JByteBuffer,
    samples: jint,
) {
    run(&env, handle, &buffer, samples);
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_AudioBridge_nativeRender(
    env: JNIEnv,
    _: JClass,
    handle: jlong,
    buffer: JByteBuffer,
    samples: jint,
) {
    run(&env, handle, &buffer, samples);
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_AudioBridge_nativeFailed(_: JNIEnv, _: JClass, handle: jlong) {
    if let Some(endpoint) = endpoint(handle) {
        (endpoint.failed)();
    }
}
