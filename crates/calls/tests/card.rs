//! Стрим сжимает то, что выбрала бы программа сама: видеокарта, если она здесь есть. Что бы это ни
//! было, общему потоку нужен H264.
#![cfg(not(target_os = "android"))]

mod side;

use std::time::Duration;

use p2c_calls::*;
use tokio::sync::mpsc;
use tokio::time::timeout;

use side::*;

const SEQUENCE: u8 = 7;

#[tokio::test(flavor = "multi_thread")]
async fn any_card_gives_the_shared_stream_in_h264() {
    println!("видеокарты: {:?}", CallEngine::video_cards().await);
    let ([a, _b], _) = sides(Duration::from_millis(5));
    let (sender, mut frames) = mpsc::unbounded_channel::<VideoPacket>();
    a.engine.set_outlet(Some(Box::new(move |packet| drop(sender.send(packet)))));
    a.engine.share(Video::Frames(LARGE)).await.unwrap();
    let film = film(a.engine.clone(), SHARED, true);
    for number in 0..60 {
        let next = timeout(Duration::from_secs(10), frames.recv()).await;
        let packet = next.unwrap_or_else(|_| panic!("пришло кадров: {number}")).unwrap();
        if number == 0 {
            let start = packet.data.iter().position(|byte| *byte == 1).unwrap() + 1;
            assert!(packet.key && packet.data[start] & 31 == SEQUENCE, "{:?}", &packet.data[..8]);
        }
    }
    println!("сжимал: {:?}", a.engine.sending());
    film.abort();
    a.engine.stop_sharing().await;
}
