//! Стрим сжимает то, что выбрала бы программа сама: видеокарта, если она здесь есть.
#![cfg(not(target_os = "android"))]

mod side;

use std::time::Duration;

use p2c_calls::*;
use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::time::timeout;

use side::*;

/// Первые байты полного кадра: параметры картинки H264 или H265.
const H264: u8 = 0x67;
const H265: u8 = 0x40;

/// Дожидается, что поток пошёл, и отвечает, в чём он сжат.
async fn format(frames: &mut UnboundedReceiver<VideoPacket>) -> u8 {
    let mut format = 0;
    for number in 0..60 {
        let next = timeout(Duration::from_secs(10), frames.recv()).await;
        let packet = next.unwrap_or_else(|_| panic!("пришло кадров: {number}")).unwrap();
        let start = packet.data.iter().position(|byte| *byte == 1).unwrap() + 1;
        if number == 0 {
            assert!(packet.key, "поток начался не с полного кадра");
            // Видеокарта может поставить впереди разделитель кадров.
            let known = [H264, 0x27, H265];
            let units = packet.data.windows(4).filter(|part| part.starts_with(&[0, 0, 1]));
            format =
                units.map(|part| part[3]).find(|kind| known.contains(kind)).unwrap_or_else(|| {
                    panic!("непонятный кадр: {:?}", &packet.data[start - 4..start + 8])
                });
        }
    }
    if format == H265 { H265 } else { H264 }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_card_compresses_in_what_we_ask() {
    let cards = CallEngine::video_cards().await.unwrap();
    println!("видеокарты: {cards:?}");
    let ([a, _b], _) = sides(Duration::from_millis(5));
    let (sender, mut frames) = mpsc::unbounded_channel::<VideoPacket>();
    a.engine.set_outlet(SHARED, Some(Box::new(move |packet| drop(sender.send(packet)))));
    let film = film(a.engine.clone(), SHARED, true);
    // Без спроса — всегда H264, его понимают все.
    a.engine.share(SHARED, Video::Frames(LARGE)).await.unwrap();
    assert_eq!(format(&mut frames).await, H264);
    assert_eq!(a.engine.in_h265(), Some(false));

    // Зрители умеют и H265. Если карта его не потянет, останется H264.
    a.engine.allow_h265(true);
    a.engine.stop_sharing(SHARED).await;
    while frames.try_recv().is_ok() {}
    a.engine.share(SHARED, Video::Frames(LARGE)).await.unwrap();
    let wanted = if cards.iter().any(|card| card.h265) { H265 } else { H264 };
    assert_eq!(format(&mut frames).await, wanted);
    assert_eq!(a.engine.in_h265(), Some(wanted == H265));

    // Пришёл тот, кто H265 не умеет.
    a.engine.allow_h265(false);
    a.engine.stop_sharing(SHARED).await;
    while frames.try_recv().is_ok() {}
    a.engine.share(SHARED, Video::Frames(LARGE)).await.unwrap();
    assert_eq!(format(&mut frames).await, H264);
    film.abort();
    a.engine.stop_sharing(SHARED).await;
}
