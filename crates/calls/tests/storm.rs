//! Стрим на Windows открывают и закрывают много раз подряд, пока рядом опрашивают устройства:
//! так находятся вылеты, которые бывают «иногда».
#![cfg(windows)]

mod side;

use std::time::Duration;

use p2c_audio::{AudioCallbacks, AudioEngine, list_devices, sounds};
use p2c_calls::*;
use p2c_shared::AudioSettings;
use tokio::time::{Instant, sleep, timeout};

use side::*;

const ROUNDS: u32 = 12;
const FULL: VideoSize = VideoSize { width: 1920, height: 1080, fps: 60 };

#[tokio::test(flavor = "multi_thread")]
async fn streams_come_and_go() {
    let ([mut a, mut b], _) = sides(Duration::from_millis(5));
    let callbacks = AudioCallbacks {
        voice: Box::new(|_| {}),
        system: Box::new(|_| {}),
        level: Box::new(|_| {}),
        devices_changed: Box::new(|| {}),
        error: Box::new(|error| println!("звук: {error}")),
    };
    let audio = AudioEngine::new(&AudioSettings::default(), callbacks);
    audio.set_in_call(true);
    let mut seen = 0;
    for round in 0..ROUNDS {
        // Человек открывает окно стрима и настройки, а потом сразу начинает показ.
        let looking = [
            tokio::spawn(async { drop(CallEngine::video_cards().await) }),
            tokio::spawn(async { drop(CallEngine::video_sources().await) }),
            tokio::spawn(async { drop(tokio::task::spawn_blocking(list_devices).await) }),
        ];
        let screen = CallEngine::screens().await.unwrap().remove(0);
        let input = VideoInput { device: screen.id, size: FULL };
        a.engine.start_capture(Capture::Screen, &input).await.unwrap();
        audio.set_system_capture(sounds().into_iter().next().map(|sound| sound.id));
        let links = [10 + round * 2, 11 + round * 2];
        for link in links {
            let stream = Tracks { stereo: true, video: Some(Video::Frames(FULL)) };
            connect(&mut a, &mut b, link, [5, 5], [stream, Tracks::default()]).await;
        }
        let started = Instant::now();
        // Иногда зритель уходит, не дождавшись картинки.
        let length = Duration::from_millis(if round % 3 == 0 { 300 } else { 3500 });
        let play = async {
            while let Some(event) = a.events.recv().await {
                let EngineEvent::Video(frame) = event else { continue };
                let time = started.elapsed().as_millis() as i64;
                for link in links {
                    let _ = a.engine.send_video(link, &frame, time).await;
                }
            }
        };
        let _ = timeout(length, play).await;
        match round % 2 {
            0 => a.engine.stop_capture(Capture::Screen).await,
            _ => a.engine.close(links[0]).await,
        }
        audio.set_system_capture(None);
        for link in links {
            b.engine.close(link).await;
            a.engine.close(link).await;
        }
        a.engine.stop_capture(Capture::Screen).await;
        while let Ok(event) = b.events.try_recv() {
            seen += usize::from(matches!(event, EngineEvent::Video(_)));
        }
        while a.events.try_recv().is_ok() {}
        for one in looking {
            let _ = timeout(Duration::from_secs(20), one).await;
        }
        println!("круг {round}: кадров у зрителей всего {seen}");
    }
    sleep(Duration::from_millis(500)).await;
    assert!(seen > 20, "кадров дошло мало: {seen}");
}
