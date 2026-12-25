//! Две стороны прямого разговора. Сервер не нужен, а кодеки, шифрование и сеть настоящие.
#![cfg(not(target_os = "android"))]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use p2c_calls::*;
use p2c_crypto::CallKey;
use p2c_direct::{Bridge, Doors, Event as LinkEvent, Link, Plan, Tunnel};
use tokio::sync::mpsc;
use tokio::time::{Instant, interval, timeout};

const VOICE: LinkId = 1;
const STREAM: LinkId = 2;
const TONE: f32 = 440.0;
const GREY: u8 = 180;
const SIZE: VideoSize = VideoSize { width: 320, height: 180, fps: 30 };

type Events = mpsc::UnboundedReceiver<EngineEvent>;

struct Side {
    engine: Arc<CallEngine>,
    events: Events,
}

/// Два движка, чьи сигналы доходят друг до друга с задержкой, как через настоящий сервер.
fn sides(delay: Duration) -> ([Side; 2], Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let make = || {
        let (events, received) = mpsc::unbounded_channel();
        let (signal, signals) = mpsc::unbounded_channel();
        let engine = CallEngine::new(Box::new(move |event| match event {
            EngineEvent::Signal { link, data } => drop(signal.send((link, data))),
            other => drop(events.send(other)),
        }));
        (Side { engine: Arc::new(engine.unwrap()), events: received }, signals)
    };
    let ((a, from_a), (b, from_b)) = (make(), make());
    for (target, mut signals) in [(b.engine.clone(), from_a), (a.engine.clone(), from_b)] {
        let count = count.clone();
        tokio::spawn(async move {
            while let Some((link, data)) = signals.recv().await {
                count.fetch_add(1, Relaxed);
                tokio::time::sleep(delay).await;
                let _ = target.signal(link, &data).await;
            }
        });
    }
    ([a, b], count)
}

async fn wait<T>(side: &mut Side, mut check: impl FnMut(EngineEvent) -> Option<T>) -> T {
    let search = async {
        loop {
            if let Some(found) = check(side.events.recv().await.expect("движок остановлен"))
            {
                return found;
            }
        }
    };
    timeout(Duration::from_secs(20), search).await.expect("не дождались")
}

async fn connect(a: &mut Side, b: &mut Side, link: LinkId, keys: [u8; 2], tracks: [Tracks; 2]) {
    let [ours, theirs] = tracks;
    b.engine.open(link, &[keys[1]; 256], false, Paths::default(), theirs).await.unwrap();
    a.engine.open(link, &[keys[0]; 256], true, Paths::default(), ours).await.unwrap();
}

async fn connected(side: &mut Side, wanted: LinkId) {
    wait(side, |event| {
        let EngineEvent::Connection { link, state } = event else { return None };
        (link == wanted && state == ConnectionState::Connected).then_some(())
    })
    .await;
}

fn hum(engine: Arc<CallEngine>, link: LinkId, channels: usize) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = interval(Duration::from_millis(10));
        for start in (0..).step_by(480) {
            tick.tick().await;
            let sound = (start..start + 480).flat_map(|i| {
                let phase = i as f32 * TONE / 48_000.0;
                let sample = ((phase.fract() * std::f32::consts::TAU).sin() * 12_000.0) as i16;
                std::iter::repeat_n(sample, channels)
            });
            let _ = engine.send_audio(link, &sound.collect::<Vec<_>>()).await;
        }
    })
}

/// Доля энергии звука, которая приходится на частоту тона: 1 — чистый тон, 0 — его нет.
fn purity(samples: &[f32]) -> f32 {
    let (mut re, mut im, mut energy) = (0.0, 0.0, 0.0);
    for (i, sample) in samples.iter().enumerate() {
        let (sin, cos) = ((i as f32 * TONE / 48_000.0).fract() * std::f32::consts::TAU).sin_cos();
        re += sample * cos;
        im += sample * sin;
        energy += sample * sample;
    }
    2.0 * (re * re + im * im) / (samples.len() as f32 * energy.max(1.0))
}

async fn hears(side: &mut Side, wanted: LinkId) {
    let mut heard = Vec::new();
    wait(side, |event| {
        let EngineEvent::Audio(people) = event else { return None };
        for (_, stereo) in people.iter().filter(|(link, _)| *link == wanted) {
            assert_eq!(stereo.len(), 960, "ждём 10 мс стерео");
            heard.extend(stereo.chunks(2).map(|pair| f32::from(pair[0])));
        }
        // Начало искажено подстройкой буферов, поэтому слушаем последние 200 мс.
        let last = &heard[heard.len().saturating_sub(9_600)..];
        let loud = last.iter().fold(0.0f32, |m, s| m.max(s.abs())) > 6_000.0;
        (last.len() == 9_600 && loud && purity(last) > 0.95).then_some(())
    })
    .await;
}

fn show(engine: Arc<CallEngine>, link: LinkId) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let (width, height) = (SIZE.width as u32, SIZE.height as u32);
        let mut data = vec![GREY; (width * height) as usize];
        data.resize(data.len() * 3 / 2, 128);
        let source = FrameSource::Own(Capture::Screen);
        let frame = VideoFrame { source, width, height, rotation: 0, data };
        let start = Instant::now();
        let mut tick = interval(Duration::from_millis(33));
        loop {
            tick.tick().await;
            let _ = engine.send_video(link, &frame, start.elapsed().as_millis() as i64).await;
        }
    })
}

async fn sees(side: &mut Side, wanted: LinkId) {
    let frame = wait(side, |event| match event {
        EngineEvent::Video(frame) if frame.source == FrameSource::Remote(wanted) => Some(frame),
        _ => None,
    })
    .await;
    let (width, height) = (frame.width as usize, frame.height as usize);
    assert_eq!(frame.data.len(), width * height * 3 / 2, "{width}×{height}");
    let middle = frame.data[width * height / 2 + width / 2];
    assert!(middle.abs_diff(GREY) < 12, "яркость {middle} вместо {GREY}");
}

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

/// Напрямую нельзя: звонок идёт по дороге, которую нашло соединение для писем.
#[tokio::test(flavor = "multi_thread")]
async fn call_crosses_the_bridge() {
    let (one, two) = (Bridge::open(true).unwrap(), Bridge::open(false).unwrap());
    let server = |bridge: &Bridge| {
        let (ip, port) = (bridge.address.ip().to_string(), bridge.address.port());
        let login = Some((bridge.user.clone(), bridge.password.clone()));
        let (ipv4, ipv6) = if bridge.address.is_ipv4() { (ip, "") } else { ("".into(), &*ip) };
        [IceServer { ipv4: ipv4.to_string(), ipv6: ipv6.to_owned(), port, login, tcp: false }]
    };
    let servers = [server(&one), server(&two)];
    let plan = Plan::default();
    let (doors_one, doors_two) =
        (Doors::open(&plan).await.unwrap(), Doors::open(&plan).await.unwrap());
    let (to_one, to_two) = (doors_one.way(), doors_two.way());
    let (one, two) = (Arc::new(one), Arc::new(two));
    let link = |bridge: &Arc<Bridge>, doors, first, way| {
        let (frames, count) = (bridge.clone(), Arc::new(AtomicUsize::new(0)));
        let carried = count.clone();
        let tunnel = Tunnel::new(&CallKey::new(vec![6; 256]), first);
        let link = Link::start(doors, tunnel, way, move |event| {
            if let LinkEvent::Frame(frame) = event {
                carried.fetch_add(1, Relaxed);
                frames.deliver(&frame);
            }
        });
        bridge.attach(link.carrier());
        (link, count)
    };
    let (_link_one, count_one) = link(&one, doors_one, true, to_two);
    let (_link_two, count_two) = link(&two, doors_two, false, to_one);

    let ([a, mut b], _) = sides(Duration::from_millis(40));
    let only = |servers| Paths { servers, direct: false };
    let stream = Tracks { stereo: true, video: Some(Video::Frames(SIZE)) };
    let started = Instant::now();
    b.engine.open(STREAM, &[5; 256], false, only(&servers[1]), Tracks::default()).await.unwrap();
    a.engine.open(STREAM, &[5; 256], true, only(&servers[0]), stream).await.unwrap();
    connected(&mut b, STREAM).await;
    println!("через мост соединились за {:?}", started.elapsed());
    let play = [hum(a.engine.clone(), STREAM, 2), show(a.engine.clone(), STREAM)];
    sees(&mut b, STREAM).await;
    hears(&mut b, STREAM).await;
    play.iter().for_each(|task| task.abort());
    assert!(count_one.load(Relaxed) > 5 && count_two.load(Relaxed) > 100, "шло не по мосту");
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

/// Троим зрителям экрана видео сжимают один раз, а рядом идёт другая картинка того же размера.
/// Перепутать их нельзя ни в одном кадре.
#[tokio::test(flavor = "multi_thread")]
async fn viewers_share_one_compression_but_never_a_foreign_picture() {
    const SCREEN: [LinkId; 3] = [11, 12, 13];
    const CAMERA: [LinkId; 2] = [21, 22];
    const LARGE: VideoSize = VideoSize { width: 1280, height: 720, fps: 15 };
    let ([a, mut b], _) = sides(Duration::from_millis(5));
    a.engine.set_encoder(Some(PROCESSOR.to_owned()));
    let video = Tracks { stereo: true, video: Some(Video::Frames(LARGE)) };
    for link in SCREEN.into_iter().chain(CAMERA) {
        b.engine.open(link, &[3; 256], false, Paths::default(), Tracks::default()).await.unwrap();
        a.engine.open(link, &[3; 256], true, Paths::default(), video.clone()).await.unwrap();
    }
    let feeds = [(Capture::Screen, SCREEN.to_vec(), 200u8), (Capture::Camera, CAMERA.to_vec(), 60)];
    let feeds = feeds.map(|(capture, links, light)| {
        let engine = a.engine.clone();
        tokio::spawn(async move {
            let (width, height) = (LARGE.width as u32, LARGE.height as u32);
            let mut tick = interval(Duration::from_millis(66));
            let start = Instant::now();
            for number in 0..u32::MAX {
                tick.tick().await;
                // Полоса внизу движется, чтобы кадры отличались, а середина остаётся ровной.
                let mut data = vec![light; (width * height) as usize];
                let bar = (number * 16 % (width - 64)) as usize;
                for row in 600..700 {
                    data[row * width as usize + bar..][..64].fill(120);
                }
                data.resize(data.len() * 3 / 2, 128);
                let source = FrameSource::Own(capture);
                let frame = VideoFrame { source, width, height, rotation: 0, data };
                let time = start.elapsed().as_millis() as i64;
                for link in &links {
                    let _ = engine.send_video(*link, &frame, time).await;
                }
            }
        })
    });
    let mut seen = std::collections::HashMap::<LinkId, usize>::new();
    let mut before = None;
    let watch = async {
        while seen.len() < 5 || seen.values().any(|count| *count < 90) {
            // Первые секунды соединения только нащупывают свою скорость.
            if before.is_none() && seen.len() == 5 && seen.values().all(|count| *count > 40) {
                before = Some(CallEngine::compressed());
            }
            let Some(EngineEvent::Video(frame)) = b.events.recv().await else { continue };
            let FrameSource::Remote(link) = frame.source else { continue };
            let (width, height) = (frame.width as usize, frame.height as usize);
            let middle = frame.data[width * height / 2 + width / 2];
            let light = if SCREEN.contains(&link) { 200u8 } else { 60 };
            assert!(middle.abs_diff(light) < 12, "зритель {link} увидел чужое: {middle}");
            *seen.entry(link).or_default() += 1;
        }
    };
    let finished = timeout(Duration::from_secs(40), watch).await;
    feeds.iter().for_each(|feed| feed.abort());
    assert!(finished.is_ok(), "кадров дошло мало: {seen:?}");
    let (now, before) = (CallEngine::compressed(), before.unwrap());
    let (compressed, reused) = (now.0 - before.0, now.1 - before.1);
    println!("сжато {compressed}, отдано готовыми {reused}");
    // Поровну сжатых и готовых — уже наполовину меньше работы, а в идеале готовых в полтора
    // раза больше. Рядом свои мелкие кадры сжимают соседние проверки.
    assert!(reused * 10 > compressed * 6, "сжато {compressed}, готовыми {reused}");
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
