//! Большие кадры попадают на страницу одним куском. Обычный ответ на просьбу WebView получает
//! мелкими порциями, и целый кадр 1080p едет дольше, чем живёт на экране.

use tauri::WebviewWindow;
use tokio::sync::oneshot;

/// Маленькое и обычным путём доходит быстро.
const LARGE: usize = 200_000;

/// Отдаёт кадр странице под номером `letter`; `false` — нужно ответить обычным путём.
pub async fn carry(window: &WebviewWindow, letter: u32, frame: &[u8]) -> bool {
    if letter == 0 || frame.len() < LARGE {
        return false;
    }
    let (done, sent) = oneshot::channel();
    let handed = hand_over(window, letter, frame, move |result: Result<(), String>| {
        if let Err(error) = &result {
            tracing::debug!("кадр одним куском не передать: {error}");
        }
        let _ = done.send(result.is_ok());
    });
    handed.is_ok() && sent.await.unwrap_or(false)
}

/// Общей памяти со страницей у WebKit нет, но строку он передаёт целиком.
#[cfg(target_os = "linux")]
fn hand_over(
    window: &WebviewWindow,
    letter: u32,
    frame: &[u8],
    done: impl FnOnce(Result<(), String>) + Send + 'static,
) -> tauri::Result<()> {
    use base64::Engine;
    use base64::prelude::BASE64_STANDARD;
    use webkit2gtk::WebViewExt;
    use webkit2gtk::gio::Cancellable;
    use webkit2gtk::glib::VariantDict;

    let arguments = {
        let all = VariantDict::new(None);
        all.insert("letter", letter);
        all.insert("frame", BASE64_STANDARD.encode(frame));
        all.end()
    };
    window.with_webview(move |view| {
        view.inner().call_async_javascript_function(
            "window.takeFrame(letter, Uint8Array.fromBase64(frame).buffer)",
            Some(&arguments),
            None,
            None,
            None::<&Cancellable>,
            move |result| done(result.map(drop).map_err(|error| error.to_string())),
        );
    })
}

/// Страница читает кадр прямо из общей памяти.
#[cfg(windows)]
fn hand_over(
    window: &WebviewWindow,
    letter: u32,
    frame: &[u8],
    done: impl FnOnce(Result<(), String>) + Send + 'static,
) -> tauri::Result<()> {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_ONLY, ICoreWebView2_17, ICoreWebView2Environment12,
    };
    use windows::core::{HSTRING, Interface, Result};

    let frame = frame.to_vec();
    window.with_webview(move |view| {
        let post = || -> Result<()> {
            // SAFETY: замыкание выполняется в потоке окна, а в память пишем ровно столько,
            // сколько попросили.
            unsafe {
                let memory = view.environment().cast::<ICoreWebView2Environment12>()?;
                let page = view.controller().CoreWebView2()?.cast::<ICoreWebView2_17>()?;
                let buffer = memory.CreateSharedBuffer(frame.len() as u64)?;
                let mut place = std::ptr::null_mut();
                buffer.Buffer(&mut place)?;
                std::ptr::copy_nonoverlapping(frame.as_ptr(), place, frame.len());
                page.PostSharedBufferToScript(
                    &buffer,
                    COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_ONLY,
                    &HSTRING::from(letter.to_string()),
                )?;
                // Страница держит память сама, пока не отпустит.
                buffer.Close()
            }
        };
        done(post().map_err(|error| error.to_string()));
    })
}

/// Как и в Linux, строка едет целиком.
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn hand_over(
    window: &WebviewWindow,
    letter: u32,
    frame: &[u8],
    done: impl FnOnce(Result<(), String>) + Send + 'static,
) -> tauri::Result<()> {
    use base64::Engine;
    use base64::prelude::BASE64_STANDARD;
    use objc2::runtime::AnyObject;
    use objc2::{MainThreadMarker, msg_send};
    use objc2_foundation::{NSDictionary, NSError, NSNumber, NSString};
    use objc2_web_kit::WKContentWorld;

    let frame = BASE64_STANDARD.encode(frame);
    window.with_webview(move |view| {
        let Some(main) = MainThreadMarker::new() else { return };
        let (number, frame) = (NSNumber::new_u32(letter), NSString::from_str(&frame));
        let values: [&AnyObject; 2] = [&number, &frame];
        let names = [&*NSString::from_str("letter"), &*NSString::from_str("frame")];
        let arguments = NSDictionary::from_slices(&names, &values);
        let done = std::cell::Cell::new(Some(done));
        let answer = block2::RcBlock::new(move |_: *mut AnyObject, error: *mut NSError| {
            // SAFETY: система передаёт либо пустоту, либо ошибку, живую до конца вызова.
            let error = unsafe { error.as_ref() }.map(|error| error.to_string());
            if let Some(done) = done.take() {
                done(error.map_or(Ok(()), Err));
            }
        });
        // SAFETY: замыкание выполняется в главном потоке, а окно живёт дольше него.
        unsafe {
            // Для iPhone самого WKWebView в objc2-web-kit нет.
            let page = &*view.inner().cast::<AnyObject>();
            let script =
                NSString::from_str("window.takeFrame(letter, Uint8Array.fromBase64(frame).buffer)");
            let _: () = msg_send![
                page,
                callAsyncJavaScript: &*script,
                arguments: &*arguments,
                inFrame: None::<&AnyObject>,
                inContentWorld: &*WKContentWorld::pageWorld(main),
                completionHandler: &*answer,
            ];
        }
    })
}

#[cfg(target_os = "android")]
fn hand_over(
    _: &WebviewWindow,
    _: u32,
    _: &[u8],
    done: impl FnOnce(Result<(), String>) + Send + 'static,
) -> tauri::Result<()> {
    done(Err("здесь такого способа нет".into()));
    Ok(())
}
