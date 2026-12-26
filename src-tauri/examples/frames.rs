//! Окна со стримом открываются и закрываются по кругу, а кадры Full HD идут в них без остановки:
//! так проверяется передача кадров странице. Запускают это проверки на GitHub.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::Duration;

use tauri::{Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

#[path = "../src/carry.rs"]
mod carry;

const ROUNDS: u32 = 15;
const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;

static GIVEN: AtomicU32 = AtomicU32::new(0);
static APART: AtomicU32 = AtomicU32::new(0);

#[tauri::command]
async fn ask() -> Result<(), String> {
    Err("это проверка кадров".into())
}

#[tauri::command]
async fn frame(window: WebviewWindow, letter: u32) -> tauri::ipc::Response {
    tokio::time::sleep(Duration::from_millis(8)).await;
    let number = GIVEN.fetch_add(1, Relaxed) + 1;
    let mut frame = Vec::with_capacity((WIDTH * HEIGHT * 3 / 2 + 16) as usize);
    for value in [number, WIDTH, HEIGHT, 0] {
        frame.extend_from_slice(&value.to_le_bytes());
    }
    frame.resize(frame.capacity(), number as u8);
    let apart = carry::carry(&window, letter, &frame).await;
    APART.fetch_add(u32::from(apart), Relaxed);
    tauri::ipc::Response::new(if apart { vec![1] } else { frame })
}

const PLAY: &str = "import('/video.js').then(({ playVideo }) => { const canvas = document.createElement('canvas'); canvas.style.cssText = 'position:fixed;inset:0;width:100%;height:100%'; document.body.append(canvas); playVideo(canvas, 'v1'); })";

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![ask, frame])
        .setup(|app| {
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let main = handle.get_webview_window("main").expect("главное окно");
                tokio::time::sleep(Duration::from_secs(3)).await;
                main.eval(PLAY).expect("страница отвечает");
                for round in 0..ROUNDS {
                    let page = WebviewUrl::App("stream.html".into());
                    let window =
                        WebviewWindowBuilder::new(&handle, format!("stream-{round}"), page)
                            .inner_size(800.0, 450.0)
                            .content_protected(round % 2 == 0)
                            .build()
                            .expect("окно стрима");
                    // Иногда окно закрывают раньше, чем страница успела загрузиться.
                    let wait = if round % 3 == 0 { 50 } else { 900 };
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    let _ = window.eval(PLAY);
                    tokio::time::sleep(Duration::from_millis(wait * 2)).await;
                    let _ = window.close();
                    println!("окно {round}: кадров {GIVEN:?}, одним куском {APART:?}");
                }
                let fine = APART.load(Relaxed) > 200;
                handle.exit(if fine { 0 } else { 3 });
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("окно не открылось");
}
