//! Потоки устройств и их горячая замена.
//!
//! Устройствами владеет один управляющий поток: он открывает их, переоткрывает при сбое,
//! следит за сменой устройства по умолчанию. Звонок при этом ничего не замечает.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use p2c_shared::{
    AudioDevice, AudioDevices, AudioSettings, BANDS, MicChannels, MicLevel, VoiceProcessing,
};
use parking_lot::Mutex;

#[cfg(not(target_os = "android"))]
use crate::channels::Channels;
use crate::cues::Cues;
#[cfg(not(target_os = "android"))]
use crate::devices::look;
use crate::dsp::{Equalizer, Limiter};
#[cfg(target_os = "android")]
use crate::list_devices as look;
use crate::{Cue, FRAME, Mixer, VoiceChain, to_i16};

#[cfg(target_os = "android")]
#[path = "engine_android.rs"]
mod platform;
#[cfg(not(target_os = "android"))]
#[path = "engine_cpal.rs"]
mod platform;

use platform::Capture;

type OnSamples = Box<dyn Fn(&[i16]) + Send + Sync>;

/// Куда движок отдаёт звук и новости. Вызывается из рабочих потоков.
pub struct AudioCallbacks {
    /// Обработанный микрофон: моно, 48 кГц, 10 мс.
    pub voice: OnSamples,
    /// Системный звук для стрима: стерео, 48 кГц, 10 мс.
    pub system: OnSamples,
    pub level: Box<dyn Fn(MicLevel) + Send + Sync>,
    pub devices_changed: Box<dyn Fn() + Send + Sync>,
    pub error: Box<dyn Fn(String) + Send + Sync>,
}

enum Command {
    Refresh,
    Failed(Role),
    /// Карту с драйвером ASIO надо открыть заново, а вход и выход у неё общие.
    #[cfg(windows)]
    Card,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Input,
    Output,
    System,
}

#[derive(Default, Clone)]
struct Wanted {
    in_call: bool,
    mic_test: bool,
    input: Option<String>,
    output: Option<String>,
    /// Куда отправили звук прямо в разговоре. Действует до его конца и важнее настроек.
    route: Option<String>,
    system: Option<String>,
    /// До какого времени вывод нужен ради звука действия.
    cue: Option<Instant>,
}

struct Shared {
    callbacks: AudioCallbacks,
    mixer: Mutex<Mixer>,
    cues: Mutex<Cues>,
    /// Недавно сыгранный звук — опора для эхоподавителя.
    playback: Mutex<VecDeque<[f32; FRAME]>>,
    processing: Mutex<VoiceProcessing>,
    processing_version: AtomicU64,
    #[cfg(not(target_os = "android"))]
    channels: Channels,
    /// Эквалайзер наушников: левый, правый и защита от перегрузки.
    tone: Mutex<([Equalizer; 2], Limiter)>,
    wanted: Mutex<Wanted>,
    master: AtomicU32,
    in_call: AtomicBool,
    mic_test: AtomicBool,
    muted: AtomicBool,
    deafened: AtomicBool,
    push_to_talk: AtomicBool,
    talking: AtomicBool,
}

impl Shared {
    fn set_tone(&self, gains: &[f32; BANDS.len()]) {
        self.tone.lock().0.iter_mut().for_each(|side| side.configure(gains));
    }

    fn shape(&self, stereo: &mut [f32; FRAME * 2]) {
        let (sides, limiter) = &mut *self.tone.lock();
        if sides[0].is_flat() {
            return;
        }
        for (side, equalizer) in sides.iter_mut().enumerate() {
            let mut one: [f32; FRAME] = std::array::from_fn(|i| stereo[i * 2 + side]);
            equalizer.process(&mut one);
            one.iter().enumerate().for_each(|(i, sample)| stereo[i * 2 + side] = *sample);
        }
        limiter.process(stereo);
    }

    /// Сводит очередные 10 мс: стерео, 48 кГц.
    fn render(&self) -> [f32; FRAME * 2] {
        let mut stereo = [0.0; FRAME * 2];
        let master = f32::from_bits(self.master.load(Relaxed));
        // При заглушении сведение всё равно идёт: очереди не должны копиться.
        self.mixer.lock().render(&mut stereo, master);
        if self.deafened.load(Relaxed) && !self.mic_test.load(Relaxed) {
            stereo.fill(0.0);
        }
        self.shape(&mut stereo);
        // Звуки действий слышны и при выключенном звуке: иначе его выключение было бы немым.
        self.cues.lock().render(&mut stereo);
        let mono = std::array::from_fn(|i| (stereo[i * 2] + stereo[i * 2 + 1]) / 2.0);
        let mut playback = self.playback.lock();
        // Микрофон мог не открыться — не копим вечно.
        if playback.len() >= 50 {
            playback.pop_front();
        }
        playback.push_back(mono);
        stereo
    }
}

/// Источник в микшере, через который пользователь слышит себя в проверке микрофона.
const SELF_SOURCE: u32 = 0;

pub struct AudioEngine {
    shared: Arc<Shared>,
    commands: mpsc::Sender<Command>,
}

impl AudioEngine {
    pub fn new(settings: &AudioSettings, callbacks: AudioCallbacks) -> Self {
        let shared = Arc::new(Shared {
            callbacks,
            mixer: Mutex::default(),
            cues: Mutex::default(),
            playback: Mutex::default(),
            processing: Mutex::new(settings.processing.clone()),
            processing_version: AtomicU64::new(0),
            #[cfg(not(target_os = "android"))]
            channels: Channels::new(settings.channels.clone()),
            tone: Mutex::default(),
            wanted: Mutex::new(Wanted {
                input: settings.input.clone(),
                output: settings.output.clone(),
                ..Default::default()
            }),
            master: AtomicU32::new(settings.output_volume.to_bits()),
            in_call: AtomicBool::new(false),
            mic_test: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            deafened: AtomicBool::new(false),
            push_to_talk: AtomicBool::new(settings.push_to_talk),
            talking: AtomicBool::new(false),
        });
        shared.set_tone(&settings.output_equalizer);
        let (commands, inbox) = mpsc::channel();
        platform::watch_devices(&commands);
        let (worker_shared, worker_commands) = (shared.clone(), commands.clone());
        thread::Builder::new()
            .name("audio-control".into())
            .spawn(move || control_loop(worker_shared, worker_commands, inbox))
            .expect("не удалось создать поток аудио");
        Self { shared, commands }
    }

    /// Применяет настройки на лету; звонок не прерывается.
    pub fn apply(&self, settings: &AudioSettings) {
        *self.shared.processing.lock() = settings.processing.clone();
        self.shared.processing_version.fetch_add(1, Relaxed);
        self.shared.master.store(settings.output_volume.to_bits(), Relaxed);
        self.shared.push_to_talk.store(settings.push_to_talk, Relaxed);
        self.shared.set_tone(&settings.output_equalizer);
        #[cfg(not(target_os = "android"))]
        self.shared.channels.configure(&settings.channels);
        self.update(|w| {
            w.input = settings.input.clone();
            w.output = settings.output.clone();
        });
    }

    pub fn set_in_call(&self, active: bool) {
        self.shared.in_call.store(active, Relaxed);
        if !active {
            self.shared.mixer.lock().clear();
        }
        self.update(|w| {
            w.in_call = active;
            if !active {
                (w.system, w.route) = (None, None);
            }
        });
    }

    /// Отправляет разговор в другие наушники или динамик, пока он не кончится или пока не
    /// подключат новое устройство.
    pub fn set_route(&self, output: String) {
        self.update(|w| w.route = w.in_call.then_some(output));
    }

    /// Проверка микрофона: пользователь слышит себя уже после обработки.
    pub fn set_mic_test(&self, active: bool) {
        self.shared.mic_test.store(active, Relaxed);
        if !active {
            self.shared.mixer.lock().remove(SELF_SOURCE);
        }
        self.update(|w| w.mic_test = active);
    }

    /// Каналы микрофона; `None` — их не различить. О закрытом микрофоне приходится спрашивать
    /// систему, поэтому звать из потока, которому можно подождать.
    pub fn microphone_channels(&self) -> Option<MicChannels> {
        #[cfg(target_os = "android")]
        return None;
        #[cfg(not(target_os = "android"))]
        self.shared.channels.view().or_else(|| {
            let chosen = self.shared.wanted.lock().input.clone();
            platform::unopened(&self.shared, chosen.as_deref())
        })
    }

    /// Захват системного звука для стрима; `None` — остановить.
    pub fn set_system_capture(&self, device: Option<String>) {
        self.update(|w| w.system = device);
    }

    pub fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Relaxed);
    }

    pub fn set_deafened(&self, deafened: bool) {
        self.shared.deafened.store(deafened, Relaxed);
    }

    /// Нажата ли сейчас кнопка рации.
    pub fn set_talking(&self, talking: bool) {
        self.shared.talking.store(talking, Relaxed);
    }

    /// Играет звук действия туда же, куда и разговор. Вне разговора ради него ненадолго
    /// открывается вывод; на телефоне в это время звучат сами уведомления.
    pub fn play(&self, cue: Cue, volume: f32) {
        /// Столько открываются самые медленные наушники.
        const OPENING: Duration = Duration::from_millis(1500);
        let busy = {
            let wanted = self.shared.wanted.lock();
            wanted.in_call || wanted.mic_test
        };
        if volume <= 0.0 || (cfg!(target_os = "android") && !busy) {
            return;
        }
        let seconds = self.shared.cues.lock().play(cue, volume);
        self.update(|w| {
            w.cue = Some(Instant::now() + OPENING + Duration::from_secs_f32(seconds));
        });
    }

    pub fn mixer(&self) -> parking_lot::MutexGuard<'_, Mixer> {
        self.shared.mixer.lock()
    }

    fn update(&self, change: impl FnOnce(&mut Wanted)) {
        change(&mut self.shared.wanted.lock());
        let _ = self.commands.send(Command::Refresh);
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Quit);
    }
}

/// Открытое устройство вместе с тем, что его открыло.
struct Active {
    /// Что просил пользователь.
    requested: Option<String>,
    /// Что открыли на деле.
    actual: Option<String>,
    _capture: Capture,
}

fn control_loop(
    shared: Arc<Shared>,
    commands: mpsc::Sender<Command>,
    inbox: mpsc::Receiver<Command>,
) {
    let mut input: Option<Active> = None;
    let mut output: Option<Active> = None;
    let mut system: Option<Active> = None;
    let mut known: Option<AudioDevices> = None;
    let mut last_error: Option<(String, Instant)> = None;
    let mut natural = false;
    let mut idle = false;
    let mut cue: Option<Instant> = None;
    #[cfg(target_os = "ios")]
    let mut mood = crate::session::Mood::Rest;

    loop {
        let pause = match cue {
            Some(end) => end.saturating_duration_since(Instant::now()),
            None if idle => platform::IDLE_POLL,
            None => Duration::from_secs(2),
        };
        match inbox.recv_timeout(pause) {
            Ok(Command::Quit) | Err(RecvTimeoutError::Disconnected) => return,
            Ok(Command::Failed(Role::Input)) => input = None,
            Ok(Command::Failed(Role::Output)) => output = None,
            Ok(Command::Failed(Role::System)) => system = None,
            #[cfg(windows)]
            Ok(Command::Card) => (input, output) = (None, None),
            Ok(Command::Refresh) | Err(RecvTimeoutError::Timeout) => {}
        }

        let devices = look();
        if known.as_ref().is_some_and(|k| *k != devices) {
            (shared.callbacks.devices_changed)();
        }

        if known.as_ref().is_some_and(|known| plugged(&known.outputs, &devices.outputs)) {
            shared.wanted.lock().route = None;
        }
        let mut wanted = shared.wanted.lock().clone();
        if let Some(route) = wanted.route.take() {
            wanted.input = microphone_beside(&route, wanted.input, &devices.inputs);
            wanted.output = Some(route);
        }
        let playing = wanted.in_call || wanted.mic_test;
        idle = !playing && wanted.system.is_none();
        cue = wanted.cue.filter(|end| *end > Instant::now());
        if cue.is_none() && !playing {
            // Вывод так и не открылся — опоздавший звук ни к чему.
            shared.cues.lock().clear();
        }
        let now_natural = platform::natural_microphone(&shared.processing.lock());
        if now_natural != natural {
            natural = now_natural;
            input = None;
        }
        #[cfg(target_os = "ios")]
        {
            use crate::session::{Mood, enter};
            let next = match (playing, cue.is_some()) {
                (true, _) => Mood::Talk,
                (false, true) => Mood::Chime,
                (false, false) => Mood::Rest,
            };
            if next != mood {
                // Вид сеанса меняют, пока ничего не играет, иначе потоки остались бы без звука.
                (input, output) = (None, None);
                match enter(next) {
                    Ok(()) => mood = next,
                    Err(error) => tracing::warn!("{error:#}"),
                }
            }
        }
        let mut errors = Vec::new();
        let sounding = playing || cue.is_some();
        let before = output.as_ref().map(|output| output.actual.clone());
        refresh(&mut output, sounding, &wanted.output, default_of(&devices.outputs), || {
            platform::open_output(&shared, &commands, wanted.output.as_deref())
        })
        .unwrap_or_else(|e| {
            // Из-за одного звука действия человека не беспокоим.
            match playing {
                true => errors.push(format!("Не открыть вывод звука: {e:#}")),
                false => tracing::debug!("звук действия: {e:#}"),
            }
        });
        // На телефоне кнопка в разговоре показывает, куда звук идёт на самом деле.
        if cfg!(target_os = "android") && before != output.as_ref().map(|o| o.actual.clone()) {
            (shared.callbacks.devices_changed)();
        }
        refresh(&mut input, playing, &wanted.input, default_of(&devices.inputs), || {
            platform::open_microphone(&shared, &commands, wanted.input.as_deref())
        })
        .unwrap_or_else(|e| errors.push(format!("Не открыть микрофон: {e:#}")));
        #[cfg(not(target_os = "android"))]
        if input.is_none() {
            shared.channels.closed();
        }
        refresh(
            &mut system,
            wanted.system.is_some(),
            &wanted.system,
            wanted.system.clone(),
            || {
                let id = wanted.system.as_deref().unwrap_or_default();
                platform::open_system(&shared, &commands, id)
            },
        )
        .unwrap_or_else(|e| errors.push(format!("Не захватить звук для стрима: {e:#}")));
        known = Some(devices);

        // Попытки повторяются каждые две секунды, но одну и ту же беду показываем редко.
        if let Some(text) = errors.into_iter().next() {
            let repeated = last_error
                .as_ref()
                .is_some_and(|(t, at)| *t == text && at.elapsed() < Duration::from_secs(30));
            if !repeated {
                tracing::warn!("{text}");
                (shared.callbacks.error)(text.clone());
                last_error = Some((text, Instant::now()));
            }
        }
    }
}

/// Виды устройств Android — число в начале их имени: разговорный динамик и громкий.
const PHONE_SPEAKERS: [&str; 2] = ["1", "2"];
/// Микрофон самого телефона.
const PHONE_MICROPHONE: &str = "15";
/// Bluetooth: обычная гарнитура, слуховой аппарат и BLE.
const WIRELESS: [&str; 3] = ["7", "23", "26"];

fn default_of(list: &[AudioDevice]) -> Option<String> {
    list.iter().find(|device| device.is_default).map(|device| device.id.clone())
}

fn kind(id: &str) -> &str {
    id.split(':').next().unwrap_or_default()
}

/// Микрофон Bluetooth-гарнитуры уводит в неё и звук. Кто выбрал динамик телефона, говорит и в
/// микрофон телефона.
fn microphone_beside(route: &str, input: Option<String>, inputs: &[AudioDevice]) -> Option<String> {
    let used = input.clone().or_else(|| default_of(inputs));
    if !PHONE_SPEAKERS.contains(&kind(route))
        || !used.is_some_and(|id| WIRELESS.contains(&kind(&id)))
    {
        return input;
    }
    let own = inputs.iter().find(|device| kind(&device.id) == PHONE_MICROPHONE);
    own.map(|device| device.id.clone()).or(input)
}

/// Появились ли новые наушники. Одни и те же бывают в списке дважды, для разговора и для музыки, и
/// вторая запись то пропадает, то возвращается, поэтому сравниваем названия после `тип:`.
fn plugged(before: &[AudioDevice], now: &[AudioDevice]) -> bool {
    fn name(device: &AudioDevice) -> &str {
        device.id.split_once(':').map_or(&*device.id, |(_, name)| name)
    }
    now.iter()
        .filter(|device| !PHONE_SPEAKERS.contains(&kind(&device.id)))
        .any(|device| before.iter().all(|known| name(known) != name(device)))
}

/// Приводит одно устройство к желаемому состоянию.
fn refresh(
    slot: &mut Option<Active>,
    running: bool,
    requested: &Option<String>,
    default: Option<String>,
    open: impl FnOnce() -> Result<(Option<String>, Capture)>,
) -> Result<()> {
    if !running {
        *slot = None;
        return Ok(());
    }
    if let Some(active) = slot {
        let same_request = active.requested == *requested;
        // «По умолчанию» следует за системой, а явный выбор возвращается, когда
        // выдернутое устройство подключили обратно.
        let up_to_date = match requested {
            None => active.actual == default,
            Some(id) => active.actual.as_ref() == Some(id) || active.actual == default,
        };
        if same_request && up_to_date {
            return Ok(());
        }
    }
    // Сначала закрываем старое: некоторые драйверы не дают открыть два потока сразу.
    *slot = None;
    let (actual, capture) = open()?;
    *slot = Some(Active { requested: requested.clone(), actual, _capture: capture });
    Ok(())
}

struct MicrophoneState {
    shared: Arc<Shared>,
    chain: VoiceChain,
    version: u64,
    released_at: Option<Instant>,
}

impl MicrophoneState {
    fn new(shared: Arc<Shared>) -> Self {
        let version = shared.processing_version.load(Relaxed);
        let chain = VoiceChain::new(shared.processing.lock().clone());
        shared.playback.lock().clear();
        Self { shared, chain, version, released_at: None }
    }

    fn process(&mut self, frame: &[f32; FRAME]) {
        let shared = self.shared.clone();
        let version = shared.processing_version.load(Relaxed);
        if version != self.version {
            self.version = version;
            self.chain.configure(shared.processing.lock().clone());
        }
        let mic_test = shared.mic_test.load(Relaxed);
        let played = std::mem::take(&mut *shared.playback.lock());
        if !mic_test {
            // В проверке микрофона в колонках звучит сам пользователь — его глушить нельзя.
            played.iter().for_each(|f| self.chain.feed_playback(f));
        }

        let transmit = !shared.muted.load(Relaxed) && self.push_to_talk_open();
        let in_call = shared.in_call.load(Relaxed);
        let heard = mic_test || (transmit && in_call);
        let mut frame = *frame;
        let mut level =
            if heard { self.chain.process(&mut frame) } else { self.chain.idle(&mut frame) };
        level.open &= transmit;
        (shared.callbacks.level)(level);

        if mic_test {
            let stereo: Vec<i16> = frame.iter().flat_map(|s| [to_i16(*s); 2]).collect();
            shared.mixer.lock().push(SELF_SOURCE, &stereo);
        }
        if transmit && in_call {
            (shared.callbacks.voice)(&frame.map(to_i16));
        }
    }

    /// Рация держится открытой ещё 200 мс, чтобы не обрезать последнее слово.
    fn push_to_talk_open(&mut self) -> bool {
        if !self.shared.push_to_talk.load(Relaxed) {
            return true;
        }
        if self.shared.talking.load(Relaxed) {
            self.released_at = Some(Instant::now());
            return true;
        }
        self.released_at.is_some_and(|t| t.elapsed() < Duration::from_millis(200))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Первое — по умолчанию.
    fn list(ids: &[&str]) -> Vec<AudioDevice> {
        let device = |(place, id): (usize, &&str)| AudioDevice {
            id: (*id).into(),
            name: String::new(),
            is_default: place == 0,
        };
        ids.iter().enumerate().map(device).collect()
    }

    #[test]
    fn phone_speaker_brings_its_microphone() {
        let some = |id: &str| Some(id.to_owned());
        let inputs = list(&["7:Buds", "3:Phone", "15:Phone"]);
        assert_eq!(microphone_beside("2:Phone", None, &inputs), some("15:Phone"));
        assert_eq!(microphone_beside("1:Phone", some("7:Buds"), &inputs), some("15:Phone"));
        // Проводной микрофон звук за собой не уводит, а гарнитуре нужен её собственный.
        assert_eq!(microphone_beside("2:Phone", some("3:Phone"), &inputs), some("3:Phone"));
        assert_eq!(microphone_beside("7:Buds", None, &inputs), None);
    }

    #[test]
    fn only_new_headphones_take_the_sound() {
        let phone = list(&["7:Buds", "8:Buds", "2:Phone"]);
        assert!(plugged(&phone, &list(&["3:Phone jack", "7:Buds", "2:Phone"])));
        assert!(!plugged(&phone, &list(&["7:Buds", "2:Phone"])), "отключили");
        // Музыкальная запись тех же наушников пропала и вернулась.
        assert!(!plugged(&list(&["7:Buds", "2:Phone"]), &phone));
    }

    /// Разговор через карту ASIO целиком: и микрофон, и наушники.
    #[cfg(windows)]
    #[test]
    #[ignore = "нужен установленный драйвер ASIO"]
    fn asio_card_talks() {
        let id = crate::asio::devices().first().expect("драйверов нет").id.clone();
        let voices = Arc::new(AtomicU32::new(0));
        let loud = Arc::new(AtomicU32::new(0));
        let (count, peak) = (voices.clone(), loud.clone());
        let callbacks = AudioCallbacks {
            voice: Box::new(move |frame| {
                count.fetch_add(1, Relaxed);
                peak.fetch_max(
                    frame.iter().map(|s| s.unsigned_abs().into()).max().unwrap(),
                    Relaxed,
                );
            }),
            system: Box::new(|_| {}),
            level: Box::new(|_| {}),
            devices_changed: Box::new(|| {}),
            error: Box::new(|error| panic!("{error}")),
        };
        let mut settings = AudioSettings {
            input: Some(id.clone()),
            output: Some(id.clone()),
            ..Default::default()
        };
        settings.processing = p2c_shared::Preset::Music.processing();
        let engine = AudioEngine::new(&settings, callbacks);
        engine.set_in_call(true);
        thread::sleep(Duration::from_secs(3));
        let view = engine.microphone_channels().expect("каналов не видно");
        println!(
            "{} каналов, {:?}, пики {:?}",
            view.names.len(),
            &view.names[..2],
            &view.peaks[..2]
        );
        assert_eq!((view.device.as_str(), view.own), (id.as_str(), 2));
        assert!(view.names.len() > 2 && view.peaks[0] > 0.01);
        let spoken = voices.load(Relaxed);
        println!("{spoken} кадров голоса, громкость {}", loud.load(Relaxed));
        // Учебный драйвер отмеряет время через `Sleep` и идёт втрое медленнее настоящей карты.
        assert!((60..400).contains(&spoken), "{spoken} кадров за три секунды");
        assert!(loud.load(Relaxed) > 3000, "голос не слышен");
        assert!(engine.shared.playback.lock().len() < 50, "в наушники ничего не шло");
        engine.set_in_call(false);
        thread::sleep(Duration::from_millis(700));
        let stopped = voices.load(Relaxed);
        thread::sleep(Duration::from_millis(300));
        assert_eq!(voices.load(Relaxed), stopped, "карта осталась открытой");
    }

    /// Почти беззвучно: важно лишь, что вывод открылся сам и сам закрылся.
    #[test]
    #[ignore = "нужны наушники или колонки"]
    fn cue_opens_the_output_for_a_moment() {
        let callbacks = AudioCallbacks {
            voice: Box::new(|_| {}),
            system: Box::new(|_| {}),
            level: Box::new(|_| {}),
            devices_changed: Box::new(|| {}),
            error: Box::new(|error| panic!("{error}")),
        };
        let engine = AudioEngine::new(&AudioSettings::default(), callbacks);
        let played = || engine.shared.playback.lock().len();
        thread::sleep(Duration::from_millis(500));
        assert_eq!(played(), 0);
        let started = Instant::now();
        engine.play(Cue::Message, 0.0005);
        while played() == 0 {
            assert!(started.elapsed() < Duration::from_millis(1500), "вывод не открылся");
            thread::sleep(Duration::from_millis(5));
        }
        println!("звук пошёл через {:?}", started.elapsed());
        thread::sleep(Duration::from_millis(2500));
        engine.shared.playback.lock().clear();
        thread::sleep(Duration::from_millis(200));
        assert_eq!(played(), 0, "вывод так и остался открытым");
    }
}
