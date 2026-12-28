//! Уведомления macOS и iOS.

use std::ptr::NonNull;

use anyhow::{Result, bail};
use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, define_class, msg_send};
use objc2_foundation::{NSArray, NSBundle, NSError, NSSet, NSString};
use objc2_user_notifications::*;
use tokio::sync::oneshot;

use super::Note;
use crate::app::{App, Choice};
use crate::words::say;

const RING: &str = "ring";
const ACCEPT: &str = "accept";
const DECLINE: &str = "decline";

/// Запущенной без своей папки `.app` программе система уведомлений не даёт, а попытка их попросить
/// её бы закрыла.
fn center() -> Option<Retained<UNUserNotificationCenter>> {
    NSBundle::mainBundle().bundleIdentifier()?;
    Some(UNUserNotificationCenter::currentNotificationCenter())
}

define_class!(
    // SAFETY: у NSObject нет требований к наследникам, а своих данных и `Drop` у нас нет.
    #[unsafe(super(NSObject))]
    #[name = "P2CallNotes"]
    struct Listener;

    unsafe impl NSObjectProtocol for Listener {}

    unsafe impl UNUserNotificationCenterDelegate for Listener {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _: &UNUserNotificationCenter,
            _: &UNNotification,
            answer: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            // Показывать ли, уже решило ядро: оно знает, открыт ли этот разговор.
            let banner = UNNotificationPresentationOptions::Banner;
            answer.call((banner | UNNotificationPresentationOptions::List,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn chosen(
            &self,
            _: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            done: &DynBlock<dyn Fn()>,
        ) {
            let choice = match response.actionIdentifier().to_string().as_str() {
                ACCEPT => Choice::Accept,
                DECLINE => Choice::Decline,
                _ => Choice::Open,
            };
            let key = response.notification().request().identifier().to_string();
            if let Some(app) = App::get() {
                #[cfg(desktop)]
                if choice != Choice::Decline
                    && let Ok(handle) = app.handle()
                {
                    crate::tray::reveal(&handle);
                }
                app.chosen(key, choice);
            }
            done.call(());
        }
    }
);

/// Кнопки звонка на нынешнем языке.
fn buttons(center: &UNUserNotificationCenter) {
    let action = |id: &str, title: &str, options| {
        let (id, title) = (NSString::from_str(id), NSString::from_str(&say(title)));
        UNNotificationAction::actionWithIdentifier_title_options(&id, &title, options)
    };
    let accept = action(ACCEPT, "Ответить", UNNotificationActionOptions::Foreground);
    let decline = action(DECLINE, "Отклонить", UNNotificationActionOptions::Destructive);
    let ring = UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
        &NSString::from_str(RING),
        &NSArray::from_retained_slice(&[accept, decline]),
        &NSArray::new(),
        UNNotificationCategoryOptions::empty(),
    );
    center.setNotificationCategories(&NSSet::from_retained_slice(&[ring]));
}

pub fn start() {
    let Some(center) = center() else { return };
    // SAFETY: обычное создание объекта без своих данных.
    let listener: Retained<Listener> = unsafe { msg_send![Listener::alloc(), init] };
    center.setDelegate(Some(ProtocolObject::from_ref(&*listener)));
    // Система держит слушателя слабо, а нужен он до конца программы.
    std::mem::forget(listener);
    let answer = RcBlock::new(|agreed: Bool, _: *mut NSError| {
        tracing::info!("уведомления разрешены: {}", agreed.as_bool());
    });
    let wanted = UNAuthorizationOptions::Alert | UNAuthorizationOptions::Badge;
    center.requestAuthorizationWithOptions_completionHandler(wanted, &answer);
}

/// Просьба показать; объекты системы живут только здесь и между потоками не ходят.
fn ask(note: &Note) -> Result<oneshot::Receiver<Option<String>>> {
    let Some(center) = center() else {
        bail!("уведомления есть только у установленной программы")
    };
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(&note.title));
    content.setBody(&NSString::from_str(&note.text));
    // Звучит само приложение: здесь звука нет.
    if note.ring {
        buttons(&center);
        content.setCategoryIdentifier(&NSString::from_str(RING));
    }
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(&note.key),
        &content,
        None,
    );
    let (sender, answer) = oneshot::channel();
    let sender = std::cell::Cell::new(Some(sender));
    let done = RcBlock::new(move |error: *mut NSError| {
        // SAFETY: система передаёт либо пустоту, либо ошибку, живую до конца вызова.
        let error = NonNull::new(error).map(|error| unsafe { error.as_ref() }.to_string());
        if let Some(sender) = sender.take() {
            let _ = sender.send(error);
        }
    });
    center.addNotificationRequest_withCompletionHandler(&request, Some(&done));
    Ok(answer)
}

pub async fn show(note: &Note) -> Result<()> {
    let answer = ask(note)?;
    match answer.await {
        Ok(Some(error)) => bail!("{error}"),
        _ => Ok(()),
    }
}

pub async fn hide(key: &str) -> Result<()> {
    if let Some(center) = center() {
        let list = NSArray::from_retained_slice(&[NSString::from_str(key)]);
        center.removeDeliveredNotificationsWithIdentifiers(&list);
        center.removePendingNotificationRequestsWithIdentifiers(&list);
    }
    Ok(())
}
