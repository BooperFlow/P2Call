//! Разрешения iPhone. Спрашиваем их сами и заранее: иначе первый разговор начался бы с тишины.

use std::cell::Cell;

use anyhow::{Result, bail};
use block2::RcBlock;
use objc2::runtime::Bool;
use objc2::{class, msg_send};
use objc2_foundation::NSString;
use tokio::sync::oneshot;

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {}

/// `microphone` или `camera`. Второй раз система человека не спрашивает, а отвечает сама.
pub async fn request_permission(kind: &'static str) -> Result<bool> {
    let answer = ask(kind)?;
    Ok(answer.await.unwrap_or(false))
}

/// Объекты системы между потоками не ходят, поэтому живут только здесь.
fn ask(kind: &str) -> Result<oneshot::Receiver<bool>> {
    // Так AVFoundation зовёт звук и картинку.
    let media = NSString::from_str(match kind {
        "microphone" => "soun",
        "camera" => "vide",
        _ => bail!("неизвестное разрешение {kind}"),
    });
    let (sender, answer) = oneshot::channel();
    let sender = Cell::new(Some(sender));
    let done = RcBlock::new(move |agreed: Bool| {
        if let Some(sender) = sender.take() {
            let _ = sender.send(agreed.as_bool());
        }
    });
    // SAFETY: метод есть у класса с iOS 7, а блок система копирует сама.
    unsafe {
        let _: () = msg_send![
            class!(AVCaptureDevice),
            requestAccessForMediaType: &*media,
            completionHandler: &*done
        ];
    }
    Ok(answer)
}
