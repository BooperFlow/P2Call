//! Копирование. Windows хранит всё скопированное в журнале и умеет отсылать его в облако, а в наших
//! кодах лежат ключи серверов. Поэтому такое копирование помечаем: в облако не отправлять, а коды
//! не класть и в журнал. Те же пометки ставят менеджеры паролей. Android прячет скопированное с
//! экрана.
//!
//! macOS о журнале не знает, но его ведут другие программы, и пометка у них общая.
//!
//! iPhone делится скопированным с другими устройствами человека, если не попросить обратного.
//!
//! Возвращают `false`, если пометить нечем: тогда копирует сама страница.

use anyhow::Result;

#[cfg(windows)]
pub async fn copy(text: String, secret: bool) -> Result<bool> {
    tokio::task::spawn_blocking(move || native::copy(&text, secret)).await??;
    Ok(true)
}

#[cfg(target_os = "android")]
pub async fn copy(text: String, secret: bool) -> Result<bool> {
    crate::share::copy(text, secret).await?;
    Ok(true)
}

/// Программы, которые помнят скопированное, пропускают то, что помечено как пароль.
#[cfg(target_os = "macos")]
pub async fn copy(text: String, secret: bool) -> Result<bool> {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
    use objc2_foundation::NSString;

    let board = NSPasteboard::generalPasteboard();
    board.clearContents();
    let text = NSString::from_str(&text);
    // SAFETY: имя вида — постоянная строка системы.
    let done = board.setString_forType(&text, unsafe { NSPasteboardTypeString });
    if secret {
        let mark = NSString::from_str("org.nspasteboard.ConcealedType");
        board.setString_forType(&NSString::new(), &mark);
    }
    Ok(done)
}

/// Другим устройствам человека скопированное не отсылаем, а код из памяти сам исчезает.
#[cfg(target_os = "ios")]
pub async fn copy(text: String, secret: bool) -> Result<bool> {
    use objc2::runtime::AnyObject;
    use objc2_foundation::{NSArray, NSDate, NSDictionary, NSNumber, NSString};
    use objc2_ui_kit::{
        UIPasteboard, UIPasteboardOptionExpirationDate, UIPasteboardOptionLocalOnly,
    };

    const KEEP: f64 = 180.0;
    let kind = NSString::from_str("public.utf8-plain-text");
    let text = NSString::from_str(&text);
    let item = NSDictionary::<NSString, AnyObject>::from_slices(&[&*kind], &[&*text]);
    let (here, end) = (NSNumber::new_bool(true), NSDate::dateWithTimeIntervalSinceNow(KEEP));
    // SAFETY: имена настроек — постоянные строки системы, а виды значений те, что она ждёт.
    unsafe {
        let mut names = vec![UIPasteboardOptionLocalOnly];
        let mut values: Vec<&AnyObject> = vec![&here];
        if secret {
            names.push(UIPasteboardOptionExpirationDate);
            values.push(&end);
        }
        let options = NSDictionary::from_slices(&names, &values);
        let items = NSArray::from_retained_slice(&[item]);
        UIPasteboard::generalPasteboard().setItems_options(&items, &options);
    }
    Ok(true)
}

#[cfg(target_os = "linux")]
pub async fn copy(_: String, _: bool) -> Result<bool> {
    Ok(false)
}

#[cfg(windows)]
mod native {
    use std::time::Duration;

    use anyhow::{Context, Result};
    use windows::Win32::Foundation::{GlobalFree, HANDLE};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::core::{PCWSTR, w};

    const UNICODE_TEXT: u32 = 13;

    struct Opened;

    impl Drop for Opened {
        fn drop(&mut self) {
            // SAFETY: буфер открыли мы.
            let _ = unsafe { CloseClipboard() };
        }
    }

    pub(super) fn copy(text: &str, secret: bool) -> Result<()> {
        let _opened = open()?;
        // SAFETY: буфер открыт этим потоком.
        unsafe { EmptyClipboard() }?;
        let wide: Vec<u8> =
            text.encode_utf16().chain([0]).flat_map(|letter| letter.to_le_bytes()).collect();
        // Пометки кладём раньше текста: журнал может проснуться сразу, как только он появится.
        let no = 0u32.to_le_bytes();
        put(named(w!("CanUploadToCloudClipboard")), &no)?;
        if secret {
            put(named(w!("CanIncludeInClipboardHistory")), &no)?;
            put(named(w!("ExcludeClipboardContentFromMonitorProcessing")), &no)?;
        }
        put(UNICODE_TEXT, &wide)
    }

    /// Буфер один на всю систему, и его мог на мгновение занять другой.
    fn open() -> Result<Opened> {
        for _ in 0..20 {
            // SAFETY: окно не нужно, буфер закроет `Opened`.
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(Opened);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        // SAFETY: то же самое.
        unsafe { OpenClipboard(None) }.context("Буфер обмена занят другой программой")?;
        Ok(Opened)
    }

    fn named(name: PCWSTR) -> u32 {
        // SAFETY: имя — постоянная строка.
        unsafe { RegisterClipboardFormatW(name) }
    }

    fn put(format: u32, data: &[u8]) -> Result<()> {
        // SAFETY: память выделена под эти данные, а после удачи её хозяин — система.
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, data.len())?;
            let place = GlobalLock(memory);
            if !place.is_null() {
                std::ptr::copy_nonoverlapping(data.as_ptr(), place.cast(), data.len());
                let _ = GlobalUnlock(memory);
            }
            if let Err(error) = SetClipboardData(format, Some(HANDLE(memory.0))) {
                let _ = GlobalFree(Some(memory));
                return Err(error.into());
            }
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use windows::Win32::Foundation::HGLOBAL;
        use windows::Win32::System::DataExchange::{GetClipboardData, IsClipboardFormatAvailable};

        use super::*;

        #[test]
        fn codes_stay_out_of_the_journal_and_the_cloud() {
            let marks = [
                w!("CanUploadToCloudClipboard"),
                w!("CanIncludeInClipboardHistory"),
                w!("ExcludeClipboardContentFromMonitorProcessing"),
            ];
            let marked = || {
                // SAFETY: только проверяет, что лежит в буфере.
                marks.map(|name| unsafe { IsClipboardFormatAvailable(named(name)) }.is_ok())
            };
            copy("просто слова", false).unwrap();
            assert_eq!(marked(), [true, false, false]);
            copy("код 🔑", true).unwrap();
            assert_eq!(marked(), [true, true, true]);
            let _opened = open().unwrap();
            // SAFETY: буфер открыт, и текст в нём кончается нулём.
            let text = unsafe {
                let memory = HGLOBAL(GetClipboardData(UNICODE_TEXT).unwrap().0);
                let text = PCWSTR(GlobalLock(memory).cast()).to_string().unwrap();
                let _ = GlobalUnlock(memory);
                text
            };
            assert_eq!(text, "код 🔑");
        }
    }
}
