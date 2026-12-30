//! Уведомления Android. Рисует их `Notifier.kt`, а связь в фоне держит `LinkService.kt`.

use anyhow::Result;
use jni::JNIEnv;
use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jint};

use super::Note;
use crate::app::{App, Choice};
use crate::java::{Bridge, enter};

static JAVA: Bridge = Bridge::new("уведомления Android");

pub fn start() {}

pub async fn show(note: &Note) -> Result<()> {
    let (key, title, text, ring) =
        (note.key.clone(), note.title.clone(), note.text.clone(), note.ring);
    JAVA.call(move |env, class| {
        let (key, title, text) =
            (env.new_string(key)?, env.new_string(title)?, env.new_string(text)?);
        let args = [(&key).into(), (&title).into(), (&text).into(), ring.into()];
        let signature = "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Z)V";
        env.call_static_method(class, "show", signature, &args)?.v()
    })
    .await
}

pub async fn hide(key: &str) -> Result<()> {
    let key = key.to_owned();
    JAVA.call(move |env, class| {
        let key = env.new_string(key)?;
        env.call_static_method(class, "hide", "(Ljava/lang/String;)V", &[(&key).into()])?.v()
    })
    .await
}

pub async fn rename() -> Result<()> {
    JAVA.call(|env, class| env.call_static_method(class, "rename", "()V", &[])?.v()).await
}

pub async fn stay_connected(stay: bool) -> Result<()> {
    JAVA.call(move |env, class| {
        env.call_static_method(class, "stayConnected", "(Z)V", &[stay.into()])?.v()
    })
    .await
}

pub async fn background_allowed() -> Result<bool> {
    JAVA.call(|env, class| env.call_static_method(class, "backgroundAllowed", "()Z", &[])?.z())
        .await
}

/// Открывает системный вопрос и ждёт ответа.
pub async fn allow_background() -> Result<bool> {
    JAVA.call(|env, class| env.call_static_method(class, "allowBackground", "()Z", &[])?.z()).await
}

/// Можно ли показать вызов на весь экран; `ask` — открыть страницу настроек, где это разрешают.
pub async fn ring_screen(ask: bool) -> Result<bool> {
    JAVA.call(move |env, class| {
        env.call_static_method(class, "ringScreen", "(Z)Z", &[ask.into()])?.z()
    })
    .await
}

/// Красит полосы системы под цвет приложения у верхнего и нижнего края.
pub async fn bars_on(top: i32, bottom: i32) -> Result<()> {
    JAVA.call(move |env, class| {
        env.call_static_method(class, "barsOn", "(II)V", &[top.into(), bottom.into()])?.v()
    })
    .await
}

/// Стрим таких размеров останется в окошке, если приложение свернуть; нули — никакой.
pub async fn keep_film(width: i32, height: i32) -> Result<()> {
    JAVA.call(move |env, class| {
        env.call_static_method(class, "keepFilm", "(II)V", &[width.into(), height.into()])?.v()
    })
    .await
}

/// Запрещает снимать экран приложения и показывать его в списке недавних.
pub async fn hide_screen(on: bool) -> Result<()> {
    JAVA.call(move |env, class| {
        env.call_static_method(class, "hideScreen", "(Z)V", &[on.into()])?.v()
    })
    .await
}

/// Рисует оверлей; пусто — убирает.
pub async fn overlay(scene: Option<String>) -> Result<()> {
    JAVA.call(move |env, class| {
        let scene = match scene {
            Some(scene) => env.new_string(scene)?,
            None => JString::default(),
        };
        let signature = "(Ljava/lang/String;)V";
        env.call_static_method(class, "overlay", signature, &[(&scene).into()])?.v()
    })
    .await
}

pub async fn overlay_face(key: String, data: Vec<u8>) -> Result<()> {
    JAVA.call(move |env, class| {
        let (key, data) = (env.new_string(key)?, env.byte_array_from_slice(&data)?);
        let args = [(&key).into(), (&data).into()];
        env.call_static_method(class, "overlayFace", "(Ljava/lang/String;[B)V", &args)?.v()
    })
    .await
}

pub async fn overlay_allowed(ask: bool) -> Result<bool> {
    JAVA.call(move |env, class| {
        env.call_static_method(class, "overlayAllowed", "(Z)Z", &[ask.into()])?.z()
    })
    .await
}

/// Прячет системные полосы; `wide` — ещё и поворачивает экран набок.
pub async fn full_screen(on: bool, wide: bool) -> Result<()> {
    JAVA.call(move |env, class| {
        env.call_static_method(class, "fullScreen", "(ZZ)V", &[on.into(), wide.into()])?.v()
    })
    .await
}

/// Спрашивает, куда сохранить файл, и сохраняет. `false` — человек передумал.
pub async fn save_file(name: &str, data: Vec<u8>) -> Result<bool> {
    let name = name.to_owned();
    JAVA.call(move |env, class| {
        let (name, data) = (env.new_string(name)?, env.byte_array_from_slice(&data)?);
        let args = [(&name).into(), (&data).into()];
        env.call_static_method(class, "saveFile", "(Ljava/lang/String;[B)Z", &args)?.z()
    })
    .await
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_Notifier_nativeInvite(
    mut env: JNIEnv,
    _class: JClass,
    link: JString,
) {
    if let (Some(app), Ok(link)) = (App::get(), env.get_string(&link)) {
        enter("приглашение", || app.invited(link.into()));
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_Notifier_nativeInit(env: JNIEnv, class: JClass) {
    JAVA.init(&env, class);
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_Notifier_nativeBoot(
    mut env: JNIEnv,
    _class: JClass,
    data: JString,
) {
    let booted = env
        .get_string(&data)
        .map_err(Into::into)
        .and_then(|data| App::boot(String::from(data).into()));
    if let Err(error) = booted {
        tracing::error!("запуск без окна: {error:#}");
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_Notifier_nativeVisible(
    _env: JNIEnv,
    _class: JClass,
    visible: jboolean,
) {
    if let Some(app) = App::get() {
        enter("окно", || app.seen(visible != 0));
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_Notifier_nativeNetwork(_env: JNIEnv, _class: JClass) {
    if let Some(app) = App::get() {
        enter("смена сети", || app.core.network_changed());
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_Notifier_nativeChosen(
    mut env: JNIEnv,
    _class: JClass,
    key: JString,
    choice: jint,
) {
    let Some(app) = App::get() else { return };
    let Ok(key) = env.get_string(&key).map(String::from) else { return };
    let choice = match choice {
        1 => Choice::Accept,
        2 => Choice::Decline,
        _ => Choice::Open,
    };
    enter("выбор в уведомлении", || app.chosen(key, choice));
}
