//! Android: файлы выбирает и открывает система, а вместо путей у нас ссылки, которые она выдала.

use std::fs::File;
use std::os::fd::FromRawFd;

use anyhow::{Context, Result, bail};
use jni::JNIEnv;
use jni::objects::{JClass, JObjectArray, JString};
use p2c_core::{Disk, file_name};

use super::Picked;
use crate::app::App;
use crate::java::Bridge;

static JAVA: Bridge = Bridge::new("файлы Android");

pub async fn pick(_: &App) -> Result<Vec<Picked>> {
    let all: Vec<String> = JAVA
        .call(|env, class| {
            let list = env.call_static_method(class, "pick", "()[Ljava/lang/String;", &[])?.l()?;
            let list = JObjectArray::from(list);
            let mut all = Vec::new();
            for at in 0..env.get_array_length(&list)? {
                let text = JString::from(env.get_object_array_element(&list, at)?);
                all.push(env.get_string(&text)?.into());
                env.delete_local_ref(text)?;
            }
            Ok(all)
        })
        .await?;
    Ok(all.chunks_exact(2).map(|pair| (pair[0].clone(), pair[1].clone())).collect())
}

/// Спрашивает, куда сохранить. `None` — человек передумал.
pub async fn place_for(_: &App, name: &str) -> Result<Option<String>> {
    let name = file_name(name);
    let place = JAVA.call(move |env, class| {
        let name = env.new_string(name)?;
        let signature = "(Ljava/lang/String;)Ljava/lang/String;";
        let place = env.call_static_method(class, "create", signature, &[(&name).into()])?.l()?;
        Ok(String::from(env.get_string(&place.into())?))
    });
    Ok(Some(place.await?).filter(|place| !place.is_empty()))
}

/// Открывает файл в программе, которую выберет человек.
pub async fn show(_: &App, place: &str) -> Result<()> {
    let place = place.to_owned();
    let shown = JAVA.call(move |env, class| {
        let place = env.new_string(place)?;
        env.call_static_method(class, "show", "(Ljava/lang/String;)Z", &[(&place).into()])?.z()
    });
    if !shown.await? {
        bail!("На телефоне нет программы для такого файла");
    }
    Ok(())
}

pub struct Places;

impl Places {
    fn open(place: &str, write: bool) -> Result<(File, Option<i64>)> {
        let answer = JAVA.call_now(|env, class| {
            let place = env.new_string(place)?;
            let args = [(&place).into(), write.into()];
            let number = env.call_static_method(class, "open", "(Ljava/lang/String;Z)I", &args)?;
            let signature = "(Ljava/lang/String;)J";
            let changed = env.call_static_method(class, "changed", signature, &args[..1])?;
            Ok((number.i()?, changed.j()?))
        });
        let (number, changed) = answer?;
        if number < 0 {
            bail!("Файла больше нет, или доступ к нему закрыли");
        }
        // SAFETY: `detachFd` на той стороне отдал этот номер нам насовсем.
        let file = unsafe { File::from_raw_fd(number) };
        Ok((file, Some(changed).filter(|changed| *changed > 0)))
    }
}

impl Disk for Places {
    fn read(&self, place: &str) -> Result<(File, Option<i64>)> {
        Self::open(place, false)
    }

    fn write(&self, place: &str) -> Result<File> {
        Ok(Self::open(place, true).context("Место для файла больше недоступно")?.0)
    }

    fn finish(&self, place: &str) -> Result<String> {
        Ok(place.to_owned())
    }

    fn discard(&self, place: &str) {
        let removed = JAVA.call_now(|env, class| {
            let place = env.new_string(place)?;
            env.call_static_method(class, "remove", "(Ljava/lang/String;)V", &[(&place).into()])?
                .v()
        });
        if let Err(error) = removed {
            tracing::info!("недокачанный файл не удалён: {error:#}");
        }
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_p2call_Files_nativeInit(env: JNIEnv, class: JClass) {
    JAVA.init(&env, class);
}

pub async fn copy(text: String, secret: bool) -> Result<()> {
    JAVA.call(move |env, class| {
        let text = env.new_string(text)?;
        let args = [(&text).into(), secret.into()];
        env.call_static_method(class, "copy", "(Ljava/lang/String;Z)V", &args)?.v()
    })
    .await
}
