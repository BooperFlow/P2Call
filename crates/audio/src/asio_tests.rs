//! Поддельный драйвер ASIO: та же таблица методов и свой поток, как у настоящего.

use std::sync::atomic::AtomicUsize;

use super::*;

#[derive(Clone, Copy)]
struct Kind {
    inputs: i32,
    outputs: i32,
    /// Больше входов сразу не отдаёт.
    at_once: i32,
    frames: i32,
    rate: f64,
    input_format: i32,
    output_format: i32,
    /// На каком куске попросит открыть себя заново; 0 — никогда.
    reset_at: u32,
    broken: bool,
    mute: bool,
}

const USUAL: Kind = Kind {
    inputs: 6,
    outputs: 4,
    at_once: 64,
    frames: 256,
    rate: 96_000.0,
    input_format: 18,
    output_format: 17,
    reset_at: 0,
    broken: false,
    mute: false,
};

#[repr(C)]
struct Fake {
    methods: *const Methods,
    kind: Kind,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    lanes: Vec<(bool, i32, [Vec<u8>; 2])>,
    callbacks: Option<Callbacks>,
}

struct Shared(Vec<(bool, i32, [*mut u8; 2])>);
// SAFETY: буферы живут до `dispose`, а он ждёт поток.
unsafe impl Send for Shared {}

static ALIVE: AtomicUsize = AtomicUsize::new(0);
static READY: AtomicUsize = AtomicUsize::new(0);
/// Последнее, что сыграли в первые два выхода.
static PLAYED: Mutex<[f32; 2]> = Mutex::new([0.0; 2]);
/// Драйвер здесь один на всех, поэтому проверки идут по очереди.
static TURN: Mutex<()> = Mutex::new(());

fn read(kind: i32) -> Format {
    Format::read(kind).unwrap_or(Format::I32(32))
}

pub(super) fn fake(name: &str) -> Option<Raw> {
    let kind = match name {
        "Обычный" => USUAL,
        "Занятый" => Kind { broken: true, ..USUAL },
        "Скупой" => Kind { at_once: 2, input_format: 16, output_format: 19, ..USUAL },
        "Беспокойный" => Kind { reset_at: 5, ..USUAL },
        "Немой" => Kind { mute: true, ..USUAL },
        "Старый" => Kind { input_format: 2, ..USUAL },
        _ => return None,
    };
    ALIVE.fetch_add(1, SeqCst);
    let fake = Fake {
        methods: &METHODS,
        kind,
        stop: Arc::default(),
        thread: None,
        lanes: Vec::new(),
        callbacks: None,
    };
    Some(Raw(Box::into_raw(Box::new(fake)).cast()))
}

fn me<'a>(this: *mut Object) -> &'a mut Fake {
    // SAFETY: сюда приходит только то, что создано в `fake`.
    unsafe { &mut *this.cast::<Fake>() }
}

unsafe extern "system" fn query(_: *mut Object, _: *const u8, _: *mut *mut c_void) -> i32 {
    -1
}
unsafe extern "system" fn one(_: *mut Object) -> u32 {
    1
}
unsafe extern "system" fn release(this: *mut Object) -> u32 {
    assert!(me(this).thread.is_none(), "отпустили, не остановив");
    // SAFETY: создано через `Box::into_raw`, и больше этим никто не пользуется.
    drop(unsafe { Box::from_raw(this.cast::<Fake>()) });
    ALIVE.fetch_sub(1, SeqCst);
    0
}
unsafe extern "system" fn init(this: *mut Object, _: *mut c_void) -> i32 {
    i32::from(!me(this).kind.broken)
}
unsafe extern "system" fn driver_name(_: *mut Object, _: *mut u8) {}
unsafe extern "system" fn driver_version(_: *mut Object) -> i32 {
    1
}
unsafe extern "system" fn error_message(_: *mut Object, text: *mut u8) {
    let said = "Unit is not connected\0";
    // SAFETY: буфер у нас больше этой строки.
    unsafe { std::ptr::copy_nonoverlapping(said.as_ptr(), text, said.len()) };
}
unsafe extern "system" fn start(this: *mut Object) -> i32 {
    let me = me(this);
    let (kind, callbacks) = (me.kind, me.callbacks.unwrap());
    if kind.mute {
        return 0;
    }
    let lanes = me.lanes.iter_mut().map(|(input, number, halves)| {
        (*input, *number, [halves[0].as_mut_ptr(), halves[1].as_mut_ptr()])
    });
    let (lanes, stop) = (Shared(lanes.collect()), me.stop.clone());
    stop.store(false, SeqCst);
    me.thread = Some(thread::spawn(move || {
        let lanes = lanes;
        let Shared(lanes) = &lanes;
        for beat in 1u32.. {
            if stop.load(SeqCst) {
                return;
            }
            let half = beat as usize % 2;
            let raw = |halves: &[*mut u8; 2], format: Format| {
                let size = kind.frames as usize * format.size();
                // SAFETY: столько и выделено в `create`.
                unsafe { std::slice::from_raw_parts_mut(halves[half], size) }
            };
            for (_, number, halves) in lanes.iter().filter(|(input, ..)| *input) {
                let format = read(kind.input_format);
                let sample = (*number + 1) as f32 * 0.1;
                raw(halves, format)
                    .chunks_exact_mut(format.size())
                    .for_each(|one| format.put(sample, one));
            }
            (callbacks.switch)(half as i32, 1);
            let format = read(kind.output_format);
            for (_, number, halves) in lanes.iter().filter(|(input, ..)| !*input) {
                let last = raw(halves, format).chunks_exact(format.size()).last().unwrap();
                PLAYED.lock()[*number as usize] = format.get(last);
            }
            if beat == kind.reset_at {
                assert_eq!(
                    (callbacks.message)(1, 3, std::ptr::null_mut(), std::ptr::null_mut()),
                    1
                );
                (callbacks.message)(3, 0, std::ptr::null_mut(), std::ptr::null_mut());
            }
            (callbacks.rate_changed)(kind.rate);
            thread::sleep(Duration::from_millis(3));
        }
    }));
    0
}
unsafe extern "system" fn stop(this: *mut Object) -> i32 {
    me(this).stop.store(true, SeqCst);
    if let Some(thread) = me(this).thread.take() {
        thread.join().unwrap();
    }
    0
}
unsafe extern "system" fn channels(this: *mut Object, ins: *mut i32, outs: *mut i32) -> i32 {
    // SAFETY: указатели на переменные вызывающего.
    unsafe { (*ins, *outs) = (me(this).kind.inputs, me(this).kind.outputs) };
    0
}
unsafe extern "system" fn latencies(_: *mut Object, _: *mut i32, _: *mut i32) -> i32 {
    0
}
unsafe extern "system" fn buffer_size(
    this: *mut Object,
    least: *mut i32,
    most: *mut i32,
    best: *mut i32,
    step: *mut i32,
) -> i32 {
    // SAFETY: то же, что выше.
    unsafe { (*least, *most, *best, *step) = (64, 2048, me(this).kind.frames, -1) };
    0
}
unsafe extern "system" fn can_rate(_: *mut Object, _: f64) -> i32 {
    0
}
unsafe extern "system" fn rate(this: *mut Object, rate: *mut f64) -> i32 {
    // SAFETY: то же, что выше.
    unsafe { *rate = me(this).kind.rate };
    0
}
unsafe extern "system" fn set_rate(_: *mut Object, _: f64) -> i32 {
    panic!("частоту менять нельзя")
}
unsafe extern "system" fn clocks(_: *mut Object, _: *mut c_void, _: *mut i32) -> i32 {
    -1000
}
unsafe extern "system" fn set_clock(_: *mut Object, _: i32) -> i32 {
    -1000
}
unsafe extern "system" fn position(_: *mut Object, _: *mut c_void, _: *mut c_void) -> i32 {
    -1000
}
unsafe extern "system" fn channel(this: *mut Object, about: *mut Channel) -> i32 {
    // SAFETY: то же, что выше.
    let about = unsafe { &mut *about };
    let kind = me(this).kind;
    about.kind = if about.input != 0 { kind.input_format } else { kind.output_format };
    let name = format!("Analogue {}", about.number + 1);
    about.name[..name.len()].copy_from_slice(name.as_bytes());
    0
}
unsafe extern "system" fn create(
    this: *mut Object,
    all: *mut Buffers,
    count: i32,
    frames: i32,
    callbacks: *mut Callbacks,
) -> i32 {
    let me = me(this);
    // SAFETY: то же, что выше.
    let all = unsafe { std::slice::from_raw_parts_mut(all, count as usize) };
    if all.iter().filter(|one| one.input != 0).count() as i32 > me.kind.at_once {
        return -997;
    }
    // SAFETY: то же, что выше.
    me.callbacks = Some(unsafe { *callbacks });
    for one in all {
        let format =
            read(if one.input != 0 { me.kind.input_format } else { me.kind.output_format });
        // Мусор в буфере никто услышать не должен.
        let mut halves =
            [const { Vec::new() }; 2].map(|_: Vec<u8>| vec![77u8; frames as usize * format.size()]);
        one.halves = [halves[0].as_mut_ptr(), halves[1].as_mut_ptr()];
        me.lanes.push((one.input != 0, one.number, halves));
    }
    0
}
unsafe extern "system" fn dispose(this: *mut Object) -> i32 {
    me(this).lanes.clear();
    0
}
unsafe extern "system" fn panel(_: *mut Object) -> i32 {
    0
}
unsafe extern "system" fn future(_: *mut Object, _: i32, _: *mut c_void) -> i32 {
    -1000
}
unsafe extern "system" fn output_ready(_: *mut Object) -> i32 {
    READY.fetch_add(1, SeqCst);
    0
}

static METHODS: Methods = Methods {
    query,
    add_ref: one,
    release,
    init,
    driver_name,
    driver_version,
    error_message,
    start,
    stop,
    channels,
    latencies,
    buffer_size,
    can_rate,
    rate,
    set_rate,
    clocks,
    set_clock,
    position,
    channel,
    create,
    dispose,
    panel,
    future,
    output_ready,
};

fn wait(what: &str, check: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !check() {
        assert!(Instant::now() < end, "не дождались: {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

fn near(one: f32, two: f32) -> bool {
    (one - two).abs() < 0.001
}

#[test]
fn samples_survive_every_format() {
    for kind in [16, 17, 18, 19, 20, 24, 25, 26, 27] {
        let format = read(kind);
        let mut raw = vec![0; format.size()];
        for sample in [0.0, 0.5, -0.5, 1.0, -1.0, 0.123] {
            format.put(sample, &mut raw);
            assert!(near(format.get(&raw), sample), "{format:?}: {sample} и {}", format.get(&raw));
        }
        format.put(f32::NAN, &mut raw);
        assert_eq!(format.get(&raw), 0.0);
        format.put(7.0, &mut raw);
        assert!(near(format.get(&raw), 1.0));
    }
    assert_eq!(Format::read(2), None);
    assert_eq!(Format::read(33), None);
}

#[test]
fn inputs_with_one_name_get_numbers() {
    let names = ["Mic", "Line", "Line", ""].map(str::to_owned).to_vec();
    assert_eq!(apart(names), ["Mic", "Line 2", "Line 3", ""]);
}

#[test]
fn layout_is_the_same_as_in_the_sdk() {
    assert_eq!((size_of::<Buffers>(), align_of::<Buffers>()), (8 + 2 * size_of::<usize>(), 4));
    assert_eq!(size_of::<Channel>(), 52);
    assert_eq!(size_of::<Methods>(), 24 * size_of::<usize>());
    assert_eq!(std::mem::offset_of!(Methods, create), 19 * size_of::<usize>());
}

#[test]
fn microphone_and_headphones_share_one_driver() {
    let _turn = TURN.lock();
    let driver = Driver::open("Обычный", || panic!("пропала")).unwrap();
    assert_eq!((driver.rate(), driver.inputs(), driver.outputs()), (96_000, 6, 2));
    assert_eq!(driver.names()[5], "Analogue 6");
    let heard = Arc::new(Mutex::new(Vec::new()));
    let ears = heard.clone();
    let input = driver.clone().listen(move |block| *ears.lock() = block.to_vec());
    let again = Driver::open("Обычный", || {}).unwrap();
    assert!(Arc::ptr_eq(&driver, &again), "второй раз драйвер не открывают");
    assert_eq!(ALIVE.load(SeqCst), 1);
    drop(driver);
    wait("звук с карты", || !heard.lock().is_empty());
    let block = heard.lock().clone();
    assert_eq!(block.len(), 256 * 6);
    for (index, sample) in block.iter().enumerate() {
        assert!(near(*sample, (index % 6 + 1) as f32 * 0.1), "{index}: {sample}");
    }
    assert_eq!(*PLAYED.lock(), [0.0; 2], "пока никто не играет, в карте тишина");
    let output = again.play(|block| {
        block.as_chunks_mut().0.fill([0.25, -0.75]);
    });
    wait("звук в наушниках", || {
        PLAYED.lock().iter().zip([0.25, -0.75]).all(|(a, b)| near(*a, b))
    });
    assert!(READY.load(SeqCst) > 0);
    // Микрофон закрыли, а наушники играют дальше.
    drop(input);
    heard.lock().clear();
    thread::sleep(Duration::from_millis(50));
    assert!(heard.lock().is_empty() && ALIVE.load(SeqCst) == 1);
    drop(output);
    assert_eq!(ALIVE.load(SeqCst), 0, "карта осталась занятой");
    assert!(SLOTS.iter().all(|slot| !slot.taken.load(SeqCst)));
}

#[test]
fn stingy_driver_gives_two_inputs() {
    let _turn = TURN.lock();
    let driver = Driver::open("Скупой", || {}).unwrap();
    assert_eq!((driver.inputs(), driver.outputs()), (2, 2));
    drop(driver);
    assert_eq!(ALIVE.load(SeqCst), 0);
}

#[test]
fn restless_driver_is_opened_again() {
    let _turn = TURN.lock();
    let (tell, told) = mpsc::channel();
    let driver = Driver::open("Беспокойный", move || tell.send(()).unwrap()).unwrap();
    told.recv_timeout(Duration::from_secs(3)).expect("о сбросе не сказали");
    drop(driver);
    assert_eq!(ALIVE.load(SeqCst), 0);
    drop(Driver::open("Беспокойный", || {}).unwrap());
}

#[test]
fn driver_that_does_not_work_says_why() {
    let _turn = TURN.lock();
    let why = |name: &str| format!("{:#}", Driver::open(name, || {}).err().unwrap());
    assert_eq!(why("Занятый"), "Unit is not connected");
    assert_eq!(why("Немой"), "карта не отдаёт звук");
    assert_eq!(why("Старый"), "формат 2 не поддерживается");
    assert_eq!(why("Удалённый"), "драйвер удалён");
    assert_eq!(ALIVE.load(SeqCst), 0);
    assert!(SLOTS.iter().all(|slot| !slot.taken.load(SeqCst)));
}

/// Учебный драйвер из ASIO SDK, который собрали и записали в реестр на GitHub.
#[cfg(windows)]
#[test]
#[ignore = "нужен установленный драйвер ASIO"]
fn real_driver_plays_and_listens() {
    let _turn = TURN.lock();
    let found = system::drivers();
    println!("драйверы: {found:?}");
    for name in &found {
        for _ in 0..2 {
            let driver = Driver::open(name, || {}).unwrap();
            println!(
                "{name}: {} Гц, входы {:?}, выходов {}",
                driver.rate(),
                driver.names(),
                driver.outputs()
            );
            let (heard, asked) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
            let loud = Arc::new(AtomicBool::new(false));
            let (one, two, three) = (heard.clone(), asked.clone(), loud.clone());
            let input = driver.clone().listen(move |block| {
                one.fetch_add(block.len(), SeqCst);
                three.fetch_or(block.iter().any(|sample| sample.abs() > 0.01), SeqCst);
            });
            let output = driver.play(move |block| {
                two.fetch_add(block.len(), SeqCst);
            });
            wait("звук", || heard.load(SeqCst) > 20_000 && asked.load(SeqCst) > 20_000);
            assert!(loud.load(SeqCst), "учебный драйвер отдаёт тон, а пришла тишина");
            drop((input, output));
        }
    }
    assert!(!found.is_empty(), "драйвер не нашёлся в реестре");
}
