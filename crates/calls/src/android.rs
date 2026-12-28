//! Мост к `app.p2call.CallBridge` (Kotlin), который держит Java-обёртку NTgCalls.

use std::sync::OnceLock;

use anyhow::{Context, Result, anyhow, bail};
use jni::objects::{GlobalRef, JByteArray, JClass, JObject, JString};
use jni::sys::{jboolean, jint, jlong};
use jni::{JNIEnv, JavaVM};
use p2c_shared::{VideoCard, VideoSource, VideoSources};
use serde_json::json;

use crate::*;

struct Java {
    vm: JavaVM,
    /// Класс сохранён из потока Java: загрузчик классов нативного потока его не нашёл бы.
    bridge: GlobalRef,
}

static JAVA: OnceLock<Java> = OnceLock::new();
static HANDLER: OnceLock<EventHandler> = OnceLock::new();

pub struct CallEngine(());

/// Вызывает статический метод моста; исключение Java превращается в ошибку Rust.
fn call<T>(action: impl FnOnce(&mut JNIEnv, &JClass) -> jni::errors::Result<T>) -> Result<T> {
    let java = JAVA.get().context("мост Android ещё не готов")?;
    // Звук идёт сто раз в секунду, поэтому поток не отсоединяется после каждого вызова.
    let mut env = java.vm.attach_current_thread_permanently()?;
    env.with_local_frame(32, |env| -> Result<T> {
        // SAFETY: в `bridge` лежит глобальная ссылка именно на класс.
        let class = unsafe { JClass::from_raw(java.bridge.as_obj().as_raw()) };
        action(env, &class).map_err(|error| describe_error(env, error))
    })
}

/// Текст исключения Java вместо «исключение было».
fn describe_error(env: &mut JNIEnv, error: jni::errors::Error) -> anyhow::Error {
    if !env.exception_check().unwrap_or(false) {
        return error.into();
    }
    let thrown = env.exception_occurred();
    let _ = env.exception_clear();
    let text = thrown.and_then(|thrown| {
        let text = env.call_method(&thrown, "getMessage", "()Ljava/lang/String;", &[])?.l()?;
        let text = match text.is_null() {
            true => env.call_method(&thrown, "toString", "()Ljava/lang/String;", &[])?.l()?,
            false => text,
        };
        Ok(String::from(env.get_string(&JString::from(text))?))
    });
    anyhow!(text.unwrap_or_else(|_| error.to_string()))
}

async fn blocking<T: Send + 'static>(
    action: impl FnOnce(&mut JNIEnv, &JClass) -> jni::errors::Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(move || call(action)).await?
}

fn string(env: &mut JNIEnv, value: JObject) -> jni::errors::Result<String> {
    Ok(env.get_string(&JString::from(value))?.into())
}

fn describe_tracks(tracks: &Tracks) -> String {
    let size = tracks.video.as_ref().map(|video| match video {
        Video::Frames(size) => *size,
        Video::Screen(input) => input.size,
        // Общего сжатия на телефоне нет.
        Video::Shared => VideoSize { width: 1280, height: 720, fps: 30 },
    });
    json!({
        "channels": if tracks.stereo { 2 } else { 1 },
        "bitrate": if tracks.stereo { STREAM_BITRATE } else { VOICE_BITRATE },
        "video": size.map(|s| json!({ "width": s.width, "height": s.height, "fps": s.fps })),
    })
    .to_string()
}

impl CallEngine {
    pub fn new(handler: EventHandler) -> Result<Self> {
        HANDLER.set(handler).map_err(|_| anyhow!("движок звонков уже создан"))?;
        Ok(Self(()))
    }

    pub async fn open(
        &self,
        link: LinkId,
        key: &[u8],
        outgoing: bool,
        paths: Paths<'_>,
        tracks: Tracks,
        packed: bool,
    ) -> Result<()> {
        let (key, direct) = (key.to_vec(), paths.direct);
        let servers = serde_json::Value::from_iter(paths.servers.iter().map(|server| {
            let (username, password) = server.login.clone().unzip();
            json!({
                "ipv4": server.ipv4, "ipv6": server.ipv6, "port": server.port,
                "username": username, "password": password, "tcp": server.tcp,
            })
        }))
        .to_string();
        let tracks = describe_tracks(&tracks);
        blocking(move |env, bridge| {
            let key = env.byte_array_from_slice(&key)?;
            let servers = env.new_string(servers)?;
            let tracks = env.new_string(tracks)?;
            let protocol = env.new_string(PROTOCOL)?;
            env.call_static_method(
                bridge,
                "open",
                "(J[BZZLjava/lang/String;Ljava/lang/String;Ljava/lang/String;Z)V",
                &[
                    jlong::from(link).into(),
                    (&key).into(),
                    outgoing.into(),
                    direct.into(),
                    (&servers).into(),
                    (&tracks).into(),
                    (&protocol).into(),
                    packed.into(),
                ],
            )?
            .v()
        })
        .await
    }

    pub async fn signal(&self, link: LinkId, data: &[u8]) -> Result<()> {
        self.bytes("signal", link, data.to_vec()).await
    }

    async fn bytes(&self, method: &'static str, link: LinkId, data: Vec<u8>) -> Result<()> {
        blocking(move |env, bridge| {
            let data = env.byte_array_from_slice(&data)?;
            let args = [jlong::from(link).into(), (&data).into()];
            env.call_static_method(bridge, method, "(J[B)V", &args)?.v()
        })
        .await
    }

    pub async fn close(&self, link: LinkId) {
        let closed = blocking(move |env, bridge| {
            env.call_static_method(bridge, "close", "(J)V", &[jlong::from(link).into()])?.v()
        });
        if let Err(error) = closed.await {
            tracing::warn!("закрытие соединения: {error:#}");
        }
    }

    pub async fn set_tracks(&self, link: LinkId, tracks: Tracks) -> Result<()> {
        let tracks = describe_tracks(&tracks);
        blocking(move |env, bridge| {
            let tracks = env.new_string(tracks)?;
            let args = [jlong::from(link).into(), (&tracks).into()];
            env.call_static_method(bridge, "setTracks", "(JLjava/lang/String;)V", &args)?.v()
        })
        .await
    }

    pub async fn set_muted(&self, link: LinkId, muted: bool) -> Result<()> {
        blocking(move |env, bridge| {
            let args = [jlong::from(link).into(), muted.into()];
            env.call_static_method(bridge, "setMuted", "(JZ)V", &args)?.v()
        })
        .await
    }

    /// Отправляет 10 мс звука. Вызовы должны идти строго один за другим.
    pub async fn send_audio(&self, link: LinkId, samples: &[i16]) -> Result<()> {
        self.bytes("sendAudio", link, pcm_to_bytes(samples)).await
    }

    /// На телефоне за полным кадром соединяются заново.
    pub async fn refresh(&self, _link: LinkId, _packed: bool) -> Result<()> {
        bail!("нужно новое соединение")
    }

    /// Общее сжатие есть только на компьютере, см. [`SHARES`].
    pub async fn share(self: &std::sync::Arc<Self>, _which: LinkId, _video: Video) -> Result<()> {
        bail!("на телефоне каждому зрителю сжимают отдельно")
    }

    pub async fn stop_sharing(&self, _which: LinkId) {}

    pub fn set_outlet(&self, _which: LinkId, _outlet: Option<Box<Outlet>>) {}

    pub fn set_lean(&self, _lean: bool) {}

    pub fn allow_h265(&self, _on: bool) {}

    pub fn in_h265(&self) -> Option<bool> {
        None
    }

    pub fn want_key(&self, _which: LinkId) {}

    pub async fn send_video(&self, link: LinkId, frame: &VideoFrame, time_ms: i64) -> Result<()> {
        let VideoFrame { width, height, rotation, .. } = *frame;
        let data = frame.data.clone();
        blocking(move |env, bridge| {
            let data = env.byte_array_from_slice(&data)?;
            env.call_static_method(
                bridge,
                "sendVideo",
                "(JIIIJ[B)V",
                &[
                    jlong::from(link).into(),
                    (width as jint).into(),
                    (height as jint).into(),
                    (rotation as jint).into(),
                    time_ms.max(1).into(),
                    (&data).into(),
                ],
            )?
            .v()
        })
        .await
    }

    /// Начинает снимать. Кадры приходят событиями [`FrameSource::Own`].
    pub async fn start_capture(&self, capture: Capture, input: &VideoInput) -> Result<()> {
        let VideoInput { device, size } = input.clone();
        blocking(move |env, bridge| {
            let device = env.new_string(device)?;
            env.call_static_method(
                bridge,
                "startCapture",
                "(ZLjava/lang/String;III)V",
                &[
                    (capture == Capture::Screen).into(),
                    (&device).into(),
                    jint::from(size.width).into(),
                    jint::from(size.height).into(),
                    jint::from(size.fps).into(),
                ],
            )?
            .v()
        })
        .await
    }

    /// Кодировщик в телефоне один, выбирать не из чего.
    pub fn set_encoder(&self, _encoder: Option<String>) {}

    pub async fn video_cards() -> Result<Vec<VideoCard>> {
        Ok(Vec::new())
    }

    pub fn screen_fps(&self) -> Option<f32> {
        None
    }

    /// Телефон сжимает видео своим кодировщиком и о скорости не рассказывает.
    pub fn sending(&self) -> Option<Sending> {
        None
    }

    pub async fn stop_capture(&self, capture: Capture) {
        let stopped = blocking(move |env, bridge| {
            let args = [(capture == Capture::Screen).into()];
            env.call_static_method(bridge, "stopCapture", "(Z)V", &args)?.v()
        });
        if let Err(error) = stopped.await {
            tracing::warn!("остановка захвата: {error:#}");
        }
    }

    pub async fn screens() -> Result<Vec<VideoSource>> {
        Ok(Self::video_sources().await?.screens)
    }

    pub async fn video_sources() -> Result<VideoSources> {
        let json = blocking(|env, bridge| {
            let value =
                env.call_static_method(bridge, "videoSources", "()Ljava/lang/String;", &[])?.l()?;
            string(env, value)
        })
        .await?;
        Ok(serde_json::from_str(&json)?)
    }
}

/// Действия, которые есть только у Android: служба звонка, разрешения, защищённая память.
pub mod platform {
    use super::*;

    pub fn describe(env: &mut JNIEnv, error: jni::errors::Error) -> anyhow::Error {
        describe_error(env, error)
    }

    /// Разговор для службы и уведомления (JSON); `None` — разговор окончен.
    pub async fn set_call_state(state: Option<String>) -> Result<()> {
        nullable("setCallState", state).await
    }

    async fn nullable(method: &'static str, text: Option<String>) -> Result<()> {
        blocking(move |env, bridge| {
            let text = match text {
                Some(text) => JObject::from(env.new_string(text)?),
                None => JObject::null(),
            };
            env.call_static_method(bridge, method, "(Ljava/lang/String;)V", &[(&text).into()])?.v()
        })
        .await
    }

    /// Запрашивает разрешение и ждёт ответа. `kind`: `microphone`, `camera` или `screen`.
    pub async fn request_permission(kind: &'static str) -> Result<bool> {
        blocking(move |env, bridge| {
            let kind = env.new_string(kind)?;
            let args = [(&kind).into()];
            env.call_static_method(bridge, "requestPermission", "(Ljava/lang/String;)Z", &args)?.z()
        })
        .await
    }

    /// Запечатывает строку ключом, который не покидает защищённую память телефона.
    pub fn seal(text: String) -> Result<String> {
        call(|env, bridge| convert(env, bridge, "seal", text))
    }

    pub fn unseal(token: String) -> Result<String> {
        call(|env, bridge| convert(env, bridge, "unseal", token))
    }

    fn convert(
        env: &mut JNIEnv,
        bridge: &JClass,
        method: &str,
        text: String,
    ) -> jni::errors::Result<String> {
        let text = env.new_string(text)?;
        let signature = "(Ljava/lang/String;)Ljava/lang/String;";
        let answer = env.call_static_method(bridge, method, signature, &[(&text).into()])?.l()?;
        string(env, answer)
    }

    /// Платный ли сейчас интернет.
    pub async fn is_metered() -> Result<bool> {
        blocking(|env, bridge| env.call_static_method(bridge, "isMetered", "()Z", &[])?.z()).await
    }

    /// Небольшой текст по HTTPS.
    pub async fn fetch_text(url: String) -> Result<String> {
        blocking(move |env, bridge| convert(env, bridge, "fetchText", url)).await
    }

    /// Скачивает APK и возвращает путь к нему.
    pub async fn download_update(url: String) -> Result<String> {
        blocking(move |env, bridge| convert(env, bridge, "downloadUpdate", url)).await
    }

    /// Передаёт APK системе; дальше решает пользователь.
    pub async fn install_update(path: String) -> Result<()> {
        nullable("installUpdate", Some(path)).await
    }
}

fn emit(event: EngineEvent) {
    if let Some(handler) = HANDLER.get() {
        handler(event);
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_CallBridge_nativeInit(env: JNIEnv, bridge: JClass) {
    let java =
        env.get_java_vm().and_then(|vm| Ok(Java { vm, bridge: env.new_global_ref(bridge)? }));
    match java {
        Ok(java) => drop(JAVA.set(java)),
        Err(error) => tracing::error!("мост Android: {error}"),
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_CallBridge_nativeConnection(
    _env: JNIEnv,
    _bridge: JClass,
    link: jlong,
    state: jint,
) {
    let state = match state {
        0 => ConnectionState::Connecting,
        1 => ConnectionState::Connected,
        2 => ConnectionState::Failed,
        _ => ConnectionState::Closed,
    };
    emit(EngineEvent::Connection { link: link as LinkId, state });
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_CallBridge_nativeSignal(
    env: JNIEnv,
    _bridge: JClass,
    link: jlong,
    data: JByteArray,
) {
    match env.convert_byte_array(&data) {
        Ok(data) => emit(EngineEvent::Signal { link: link as LinkId, data }),
        Err(error) => tracing::warn!("сигнал из Java: {error}"),
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_CallBridge_nativeRemoteMuted(
    _env: JNIEnv,
    _bridge: JClass,
    link: jlong,
    muted: jboolean,
) {
    emit(EngineEvent::RemoteMuted { link: link as LinkId, muted: muted != 0 });
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_CallBridge_nativeRemoteVideo(
    _env: JNIEnv,
    _bridge: JClass,
    link: jlong,
    active: jboolean,
) {
    emit(EngineEvent::RemoteVideo { link: link as LinkId, active: active != 0 });
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_CallBridge_nativeAudio(
    env: JNIEnv,
    _bridge: JClass,
    link: jlong,
    data: JByteArray,
) {
    match env.convert_byte_array(&data) {
        Ok(data) => emit(EngineEvent::Audio(vec![(link as LinkId, bytes_to_pcm(&data))])),
        Err(error) => tracing::warn!("звук из Java: {error}"),
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_CallBridge_nativeVideo(
    env: JNIEnv,
    _bridge: JClass,
    source: jint,
    link: jlong,
    width: jint,
    height: jint,
    rotation: jint,
    data: JByteArray,
) {
    let source = match source {
        0 => FrameSource::Remote(link as LinkId),
        1 => FrameSource::Own(Capture::Camera),
        _ => FrameSource::Own(Capture::Screen),
    };
    match env.convert_byte_array(&data) {
        Ok(data) => emit(EngineEvent::Video(VideoFrame {
            source,
            width: width as u32,
            height: height as u32,
            rotation: rotation as u32,
            data,
        })),
        Err(error) => tracing::warn!("видео из Java: {error}"),
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_CallBridge_nativePacket(
    env: JNIEnv,
    _bridge: JClass,
    link: jlong,
    width: jint,
    height: jint,
    key: jboolean,
    plain: jboolean,
    time: jlong,
    data: JByteArray,
) {
    match env.convert_byte_array(&data) {
        Ok(data) => emit(EngineEvent::Packet(VideoPacket {
            link: link as LinkId,
            width: width as u32,
            height: height as u32,
            key: key != 0,
            time,
            plain: plain != 0,
            due: None,
            data,
        })),
        Err(error) => tracing::warn!("сжатое видео из Java: {error}"),
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_CallBridge_nativeCaptureEnded(
    _env: JNIEnv,
    _bridge: JClass,
    screen: jboolean,
) {
    let capture = if screen != 0 { Capture::Screen } else { Capture::Camera };
    emit(EngineEvent::CaptureEnded(capture));
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_CallBridge_nativeControl(
    _env: JNIEnv,
    _bridge: JClass,
    action: jint,
) {
    emit(EngineEvent::Control(match action {
        0 => CallControl::ToggleMute,
        _ => CallControl::Leave,
    }));
}
