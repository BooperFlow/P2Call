//! То, что нужно только iPhone: пришло ли приложение на экран, страница во весь экран, цвет часов
//! вверху и сон экрана.

use std::ptr::NonNull;

use anyhow::{Context, Result};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, msg_send};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSNotificationName};
use objc2_ui_kit::{
    UIApplication, UIApplicationDidBecomeActiveNotification,
    UIApplicationDidEnterBackgroundNotification, UIColor, UIScrollView,
    UIScrollViewContentInsetAdjustmentBehavior, UIStatusBarStyle,
};
use tauri::Manager;

use crate::app::App;

pub fn start(app: &App) {
    // SAFETY: имена событий — постоянные строки системы.
    let (shown, hidden) = unsafe {
        (UIApplicationDidBecomeActiveNotification, UIApplicationDidEnterBackgroundNotification)
    };
    listen(shown, |app| {
        app.seen(true);
        // Пока приложение спало, все соединения умерли, а то и сеть сменилась.
        app.core.network_changed();
    });
    listen(hidden, |app| app.seen(false));
    if let Err(error) = fill_screen(app) {
        tracing::warn!("страница во весь экран: {error:#}");
    }
    if let Err(error) = crate::share::tidy(app) {
        tracing::debug!("копии отправленного: {error:#}");
    }
}

fn listen(name: &NSNotificationName, work: fn(&App)) {
    let block = RcBlock::new(move |_: NonNull<NSNotification>| {
        // Система о среде tokio ничего не знает.
        let _runtime = tauri::async_runtime::handle().inner().enter();
        if let Some(app) = App::get() {
            work(app);
        }
    });
    // SAFETY: без очереди блок зовут там же, где случилось событие, то есть в главном потоке.
    let listener = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(name),
            None,
            None,
            &block,
        )
    };
    // Слушаем до конца программы.
    std::mem::forget(listener);
}

fn on_screen(app: &App, work: impl FnOnce(&UIApplication) + Send + 'static) -> Result<()> {
    app.handle()?.run_on_main_thread(move || {
        if let Some(main) = MainThreadMarker::new() {
            work(&UIApplication::sharedApplication(main));
        }
    })?;
    Ok(())
}

fn on_page(app: &App, work: impl FnOnce(&AnyObject) + Send + 'static) -> Result<()> {
    let window = app.handle()?.get_webview_window("main").context("окна ещё нет")?;
    window.with_webview(move |view| {
        // SAFETY: замыкание выполняется в главном потоке, а страница живёт дольше него. Самого
        // WKWebView для iPhone в objc2-web-kit нет.
        work(unsafe { &*view.inner().cast::<AnyObject>() });
    })?;
    Ok(())
}

/// Места под часами и под чертой внизу страница обходит сама. Если их вычтет ещё и система, внизу
/// останется пустая полоса.
fn fill_screen(app: &App) -> Result<()> {
    on_page(app, |page| {
        // SAFETY: у WKWebView для iPhone это свойство есть всегда.
        let scroll: Retained<UIScrollView> = unsafe { msg_send![page, scrollView] };
        scroll.setContentInsetAdjustmentBehavior(UIScrollViewContentInsetAdjustmentBehavior::Never);
    })
}

/// Под часами и зарядом видна страница: на светлой они тёмные, на тёмной светлые. А если страницу
/// оттянуть, из-под неё выглянет `under`.
pub fn bars_on(app: &App, color: i32, under: i32) -> Result<()> {
    let under = under.to_be_bytes().map(|part| f64::from(part) / 255.0);
    on_page(app, move |page| {
        let [_, red, green, blue] = under;
        let color = UIColor::colorWithRed_green_blue_alpha(red, green, blue, 1.0);
        // SAFETY: свойство есть с iOS 15, а наше приложение просит 16.4.
        let _: () = unsafe { msg_send![page, setUnderPageBackgroundColor: &*color] };
    })?;
    let [_, red, green, blue] = color.to_be_bytes().map(u32::from);
    let light = red * 299 + green * 587 + blue * 114 > 140_000;
    let style = if light { UIStatusBarStyle::DarkContent } else { UIStatusBarStyle::LightContent };
    #[expect(deprecated, reason = "замена ей нужна у каждого окна своя, а окно тут одно")]
    on_screen(app, move |system| system.setStatusBarStyle(style))
}

/// Во время разговора экран сам не гаснет: на нём смотрят стримы.
pub fn stay_awake(app: &App, on: bool) -> Result<()> {
    on_screen(app, move |system| system.setIdleTimerDisabled(on))
}
