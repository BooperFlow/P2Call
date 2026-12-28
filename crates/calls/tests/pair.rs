//! Две стороны прямого разговора. Сервер не нужен, а кодеки, шифрование и сеть настоящие.
#![cfg(not(target_os = "android"))]

mod side;

use std::time::Duration;

use p2c_calls::*;
use tokio::time::{Instant, timeout};

use side::*;

#[tokio::test(flavor = "multi_thread")]
async fn voice_and_stream_run_side_by_side() {
    let ([mut a, mut b], signals) = sides(Duration::from_millis(80));
    let voice = Tracks::default();
    connect(&mut a, &mut b, VOICE, [7, 7], [voice.clone(), voice.clone()]).await;
    let started = Instant::now();
    connected(&mut a, VOICE).await;
    connected(&mut b, VOICE).await;
    println!("голос соединился за {:?}, сигналов: {signals:?}", started.elapsed());
    let talk = [hum(a.engine.clone(), VOICE, 1), hum(b.engine.clone(), VOICE, 1)];
    hears(&mut a, VOICE).await;
    hears(&mut b, VOICE).await;

    // Стрим идёт рядом отдельным соединением: картинка и стереозвук только в одну сторону.
    let stream = Tracks { stereo: true, video: Some(Video::Frames(SIZE)) };
    connect(&mut a, &mut b, STREAM, [9, 9], [stream, Tracks::default()]).await;
    connected(&mut b, STREAM).await;
    let play = [hum(a.engine.clone(), STREAM, 2), show(a.engine.clone(), STREAM)];
    sees(&mut b, STREAM).await;
    hears(&mut b, STREAM).await;

    // Стрим закрыли — разговор продолжается.
    play.iter().for_each(|task| task.abort());
    a.engine.close(STREAM).await;
    b.engine.close(STREAM).await;
    while b.events.try_recv().is_ok() {}
    hears(&mut b, VOICE).await;

    // Камера включается посреди разговора и выключается обратно.
    b.engine
        .set_tracks(VOICE, Tracks { stereo: false, video: Some(Video::Frames(SIZE)) })
        .await
        .unwrap();
    let camera = show(b.engine.clone(), VOICE);
    sees(&mut a, VOICE).await;
    camera.abort();
    b.engine.set_tracks(VOICE, voice).await.unwrap();
    wait(&mut a, |event| {
        matches!(event, EngineEvent::RemoteVideo { link: VOICE, active: false }).then_some(())
    })
    .await;

    // Выключенный микрофон виден собеседнику без помощи сервера.
    b.engine.set_muted(VOICE, true).await.unwrap();
    wait(&mut a, |event| {
        matches!(event, EngineEvent::RemoteMuted { link: VOICE, muted: true }).then_some(())
    })
    .await;
    b.engine.set_muted(VOICE, false).await.unwrap();
    wait(&mut a, |event| {
        matches!(event, EngineEvent::RemoteMuted { link: VOICE, muted: false }).then_some(())
    })
    .await;
    talk.iter().for_each(|task| task.abort());
}

/// Плееру страницы нужно видео как есть: сначала полный кадр с параметрами, а дальше все подряд.
#[tokio::test(flavor = "multi_thread")]
async fn stream_arrives_compressed_when_asked() {
    let ([mut a, mut b], _) = sides(Duration::from_millis(30));
    let stream = Tracks { stereo: true, video: Some(Video::Frames(SIZE)) };
    connect_as(&mut a, &mut b, STREAM, [9, 9], [stream, Tracks::default()], true).await;
    connected(&mut b, STREAM).await;
    let play = [hum(a.engine.clone(), STREAM, 2), show(a.engine.clone(), STREAM)];
    let mut last = None;
    let mut seen = 0;
    wait(&mut b, |event| {
        let packet = match event {
            EngineEvent::Packet(packet) => packet,
            EngineEvent::Video(_) => panic!("кадр уже распакован"),
            _ => return None,
        };
        // Сжатие в macOS округляет стороны до шестнадцати.
        let height = if cfg!(target_os = "macos") { 176 } else { 180 };
        assert_eq!((packet.link, packet.width), (STREAM, 320));
        assert!([180, height].contains(&packet.height), "высота {}", packet.height);
        assert!(packet.plain);
        if last.is_none() {
            assert!(packet.key && packet.data.starts_with(&[0, 0, 0, 1, 0x67]), "нет параметров");
        }
        // Чужие часы движок узнаёт не сразу, и время первых кадров ещё гуляет.
        assert!(seen < 10 || last < Some(packet.time), "кадры идут не по порядку");
        last = Some(packet.time);
        seen += 1;
        (seen == 60).then_some(())
    })
    .await;
    // Просят полный кадр — он приходит сразу, хотя своего пришлось бы ждать больше минуты, и
    // соединение не рвётся.
    while b.events.try_recv().is_ok() {}
    let asked = Instant::now();
    b.engine.refresh(STREAM, true).await.unwrap();
    wait(&mut b, |event| match event {
        EngineEvent::Packet(packet) => packet.key.then_some(()),
        EngineEvent::RemoteVideo { .. } | EngineEvent::Connection { .. } => panic!("{event:?}"),
        _ => None,
    })
    .await;
    println!("полный кадр через {:?}", asked.elapsed());
    // Звук стрима при этом приходит как обычно.
    hears(&mut b, STREAM).await;
    play.iter().for_each(|task| task.abort());
}

#[tokio::test(flavor = "multi_thread")]
async fn sides_with_different_keys_never_connect() {
    let ([mut a, mut b], _) = sides(Duration::from_millis(10));
    let voice = Tracks::default();
    connect(&mut a, &mut b, VOICE, [1, 2], [voice.clone(), voice.clone()]).await;
    let met = timeout(Duration::from_secs(8), async {
        tokio::select! { () = connected(&mut a, VOICE) => {}, () = connected(&mut b, VOICE) => {} }
    });
    assert!(met.await.is_err(), "соединились с разными ключами");
}

/// Захват живёт сам по себе, а зритель видит картинку прямо с источника.
#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
async fn screen_is_captured_by_the_link_itself() {
    let file = std::env::temp_dir().join(format!("p2call-frames-{}.yuv", std::process::id()));
    let picture = |size: VideoSize, seconds: usize| {
        let mut picture = vec![GREY; size.width as usize * size.height as usize];
        picture.resize(picture.len() * 3 / 2, 128);
        picture.repeat(size.fps as usize * seconds)
    };
    // Предпросмотр читает мелкие кадры, пятнадцать в секунду, и файла ему хватит на десять секунд.
    let preview = VideoSize { width: 640, height: 360, fps: 15 };
    std::fs::write(&file, picture(preview, 10)).unwrap();
    let input = VideoInput { device: format!("file:{}", file.display()), size: SIZE };

    let ([mut a, mut b], _) = sides(Duration::from_millis(30));
    let started = Instant::now();
    a.engine.start_capture(Capture::Screen, &input).await.unwrap();
    let launched = started.elapsed();
    assert!(launched < Duration::from_secs(3), "{launched:?}");

    let stream = Tracks { stereo: true, video: Some(Video::Screen(input)) };
    connect(&mut a, &mut b, STREAM, [5, 5], [stream, Tracks::default()]).await;
    sees(&mut b, STREAM).await;
    // Свой стрим видно и самому, пусть и мельче.
    let own = wait(&mut a, |event| match event {
        EngineEvent::Video(frame) if frame.source == FrameSource::Own(Capture::Screen) => {
            Some(frame)
        }
        _ => None,
    })
    .await;
    assert_eq!((own.width, own.height), (640, 360));
    assert!(own.data[640 * 180 + 320].abs_diff(GREY) < 12);
    // Захват длится столько, сколько источник, а не до первого зрителя.
    wait(&mut a, |event| matches!(event, EngineEvent::CaptureEnded(Capture::Screen)).then_some(()))
        .await;
    let lasted = started.elapsed().as_secs_f32();
    assert!((9.0..13.0).contains(&lasted), "захват длился {lasted} с");
    a.engine.stop_capture(Capture::Screen).await;
    std::fs::remove_file(file).unwrap();
}

/// Снимает настоящий экран и настоящее окно, а кадры доходят до зрителя.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn windows_screen_and_window_reach_the_viewer() {
    let mut notepad = std::process::Command::new("notepad.exe").spawn().unwrap();
    let mut window = None;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let found = CallEngine::video_sources().await.unwrap().screens;
        window = found.into_iter().find(|one| one.name.contains("Notepad"));
        if window.is_some() {
            break;
        }
    }
    let window = window.expect("окна Блокнота нет в списке");
    let screens = CallEngine::video_sources().await.unwrap().screens;
    println!("источники: {screens:?}");
    assert!(screens[0].id.starts_with("monitor:"), "первым должен быть экран");

    let ([mut a, mut b], _) = sides(Duration::from_millis(30));
    let size = VideoSize { width: 640, height: 360, fps: 30 };
    let own = |event| match event {
        EngineEvent::Video(frame) if frame.source == FrameSource::Own(Capture::Screen) => {
            Some(frame)
        }
        _ => None,
    };
    let input = VideoInput { device: screens[0].id.clone(), size };
    a.engine.start_capture(Capture::Screen, &input).await.unwrap();
    let stream = Tracks { stereo: true, video: Some(Video::Frames(size)) };
    connect(&mut a, &mut b, STREAM, [5, 5], [stream, Tracks::default()]).await;
    connected(&mut b, STREAM).await;
    let started = Instant::now();
    // Экран почти неподвижен, поэтому заодно видно, что последний кадр повторяется.
    let shown = loop {
        let frame = wait(&mut a, own).await;
        let time = started.elapsed().as_millis() as i64;
        a.engine.send_video(STREAM, &frame, time).await.unwrap();
        let seen = std::iter::from_fn(|| b.events.try_recv().ok()).find_map(|event| match event {
            EngineEvent::Video(frame) if frame.source == FrameSource::Remote(STREAM) => Some(frame),
            _ => None,
        });
        if let Some(seen) = seen {
            break (frame, seen);
        }
        assert!(started.elapsed() < Duration::from_secs(20), "зритель ничего не увидел");
    };
    let (sent, seen) = shown;
    println!("экран: {}×{} → {}×{}", sent.width, sent.height, seen.width, seen.height);
    assert!(sent.width <= 640 && sent.height <= 360 && sent.width.max(sent.height) >= 360);
    let luma = &sent.data[..(sent.width * sent.height) as usize];
    let (darkest, lightest) = (luma.iter().min().unwrap(), luma.iter().max().unwrap());
    assert!(lightest - darkest > 20, "картинка одноцветная: {darkest}–{lightest}");

    // Второй показ подряд работает так же, как первый.
    a.engine.start_capture(Capture::Screen, &input).await.unwrap();
    wait(&mut a, own).await;
    a.engine.stop_capture(Capture::Screen).await;
    tokio::time::sleep(Duration::from_secs(1)).await;

    // Пока показывают окно, его закрыли: стрим должен закончиться сам.
    let input = VideoInput { device: window.id, size };
    a.engine.start_capture(Capture::Screen, &input).await.unwrap();
    let frame = wait(&mut a, own).await;
    println!("окно: {}×{}", frame.width, frame.height);
    notepad.kill().unwrap();
    notepad.wait().unwrap();
    wait(&mut a, |event| matches!(event, EngineEvent::CaptureEnded(Capture::Screen)).then_some(()))
        .await;
    a.engine.stop_capture(Capture::Screen).await;
    let gone = a.engine.start_capture(Capture::Screen, &input).await;
    println!("закрытое окно: {:#}", gone.unwrap_err());
}
