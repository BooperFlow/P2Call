//! Звук компьютера без самого P2Call (Linux): зрители стрима не услышат в нём самих себя.
//!
//! Монитор колонок отдаёт всё сразу, и голоса из звонка тоже. Поэтому записываем по отдельности
//! каждую программу, которая сейчас звучит, а себя пропускаем. PulseAudio и PipeWire понимают
//! это одинаково: такой записью пользуется обычный микшер громкости. Можно записать и одну из
//! программ.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::CString;
use std::io::{BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use parking_lot::Mutex;
use pulseaudio::protocol::{self as pulse, Command, Prop};

use crate::{FRAME, SAMPLE_RATE};

const TICK: Duration = Duration::from_millis(10);
/// Столько копим, прежде чем играть: программы присылают звук неровно.
const CUSHION: usize = FRAME * 2 * 3;
/// Больше этого не держим, иначе звук отстал бы от картинки.
const LIMIT: usize = FRAME * 2 * 12;
const PATIENCE: Duration = Duration::from_secs(5);

/// Записанное, но ещё не отданное: по очереди на каждую программу.
#[derive(Default)]
struct Queue {
    samples: VecDeque<f32>,
    playing: bool,
}

type Queues = Arc<Mutex<HashMap<u32, Queue>>>;

pub struct AppSound {
    stop: Arc<AtomicBool>,
    socket: UnixStream,
    threads: Vec<thread::JoinHandle<()>>,
}

impl AppSound {
    /// `only` — название единственной нужной программы из [`programs`]. `failed` зовут, если
    /// звуковой сервер пропал.
    pub fn start(
        only: Option<String>,
        deliver: impl FnMut(&[f32]) + Send + 'static,
        failed: impl FnOnce() + Send + 'static,
    ) -> Result<Self> {
        let socket = connect()?;
        let queues = Queues::default();
        let mut listener = Listener::greet(socket.try_clone()?, only, queues.clone())?;
        listener.watch()?;
        let stop = Arc::new(AtomicBool::new(false));

        let stopped = stop.clone();
        let listen = thread::Builder::new().name("audio-apps".into()).spawn(move || {
            let error = listener.run().err();
            if !stopped.load(Relaxed) {
                tracing::warn!("звук программ: {error:?}");
                failed();
            }
        })?;
        let mut threads = vec![listen];
        let stopped = stop.clone();
        let mix = thread::Builder::new().name("audio-mix".into());
        match mix.spawn(move || mix_apps(&stopped, &queues, deliver)) {
            Ok(thread) => threads.push(thread),
            Err(error) => {
                drop(Self { stop, socket, threads });
                return Err(error.into());
            }
        }
        Ok(Self { stop, socket, threads })
    }
}

impl Drop for AppSound {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        let _ = self.socket.shutdown(Shutdown::Both);
        for thread in self.threads.drain(..) {
            // Себя самого поток дождаться не может.
            if thread.thread().id() != thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

fn connect() -> Result<UnixStream> {
    let path = pulseaudio::socket_path_from_env().context("звуковой сервер не найден")?;
    crate::pulse::make_cookie();
    UnixStream::connect(path).context("звуковой сервер не отвечает")
}

/// Названия программ, которые сейчас звучат или стоят на паузе.
pub fn programs() -> Result<Vec<String>> {
    let mut listener = Listener::greet(connect()?, None, Queues::default())?;
    listener.programs()
}

/// Складывает программы вместе и отдаёт по 10 мс.
fn mix_apps(stop: &AtomicBool, queues: &Queues, mut deliver: impl FnMut(&[f32])) {
    let mut next = Instant::now() + TICK;
    let mut frame = [0.0f32; FRAME * 2];
    while !stop.load(Relaxed) {
        thread::sleep(next.saturating_duration_since(Instant::now()));
        next += TICK;
        // Компьютер спал: навёрстывать прошлое не нужно.
        if next + Duration::from_secs(1) < Instant::now() {
            next = Instant::now() + TICK;
        }
        frame.fill(0.0);
        let mut heard = false;
        for queue in queues.lock().values_mut() {
            heard |= queue.add_to(&mut frame);
        }
        if heard {
            frame.iter_mut().for_each(|sample| *sample = sample.clamp(-1.0, 1.0));
            deliver(&frame);
        }
    }
}

impl Queue {
    fn push(&mut self, bytes: &[u8]) {
        self.samples.extend(bytes.as_chunks().0.iter().map(|bytes| f32::from_le_bytes(*bytes)));
        if self.samples.len() > LIMIT {
            // Режем по паре каналов, чтобы левый не стал правым.
            let extra = (self.samples.len() - CUSHION) & !1;
            self.samples.drain(..extra);
        }
    }

    fn add_to(&mut self, frame: &mut [f32]) -> bool {
        if !self.playing && self.samples.len() < CUSHION {
            return false;
        }
        self.playing = self.samples.len() >= frame.len();
        let ready = self.samples.len().min(frame.len());
        for (sum, sample) in frame.iter_mut().zip(self.samples.drain(..ready)) {
            *sum += sample;
        }
        ready > 0
    }
}

/// Чего ждём от сервера.
enum Asked {
    Owners,
    Apps,
    Record(u32),
}

/// Что известно о хозяине звука.
#[derive(Default, Clone)]
struct Owner {
    processes: Vec<u32>,
    name: Option<String>,
}

impl Owner {
    fn of(about: &pulse::Props) -> Self {
        Self { processes: processes(about), name: name(about) }
    }
}

/// Следит, какие программы звучат, и записывает каждую.
struct Listener {
    reader: BufReader<UnixStream>,
    version: u16,
    own: u32,
    /// Записывать только эту программу.
    only: Option<String>,
    next: u32,
    asked: HashMap<u32, Asked>,
    /// Подключение к серверу → чьё оно: сам звук не всегда это говорит.
    owners: HashMap<u32, Owner>,
    /// Программа → её запись; пусто — запись ещё открывается.
    records: BTreeMap<u32, Option<u32>>,
    queues: Queues,
}

impl Listener {
    fn greet(socket: UnixStream, only: Option<String>, queues: Queues) -> Result<Self> {
        // Зависший сервер не должен повесить и нас.
        socket.set_read_timeout(Some(PATIENCE))?;
        socket.set_write_timeout(Some(PATIENCE))?;
        let mut this = Self {
            reader: BufReader::new(socket),
            version: pulse::MAX_VERSION,
            own: std::process::id(),
            only,
            next: 0,
            asked: HashMap::new(),
            owners: HashMap::new(),
            records: BTreeMap::new(),
            queues,
        };
        let cookie = pulseaudio::cookie_path_from_env().and_then(|path| std::fs::read(path).ok());
        this.send(&Command::Auth(pulse::AuthParams {
            version: pulse::MAX_VERSION,
            supports_shm: false,
            supports_memfd: false,
            cookie: cookie.unwrap_or_default(),
        }))?;
        let (_, reply) =
            pulse::read_reply_message::<pulse::AuthReply>(&mut this.reader, this.version)?;
        this.version = reply.version.min(pulse::MAX_VERSION);
        let mut about = pulse::Props::new();
        about.set(Prop::ApplicationName, c"P2Call");
        about.set(Prop::ApplicationProcessId, CString::new(std::process::id().to_string())?);
        this.send(&Command::SetClientName(about))?;
        pulse::read_reply_message::<pulse::SetClientNameReply>(&mut this.reader, this.version)?;
        Ok(this)
    }

    /// Дальше сервер сам говорит обо всех переменах.
    fn watch(&mut self) -> Result<()> {
        self.send(&Command::Subscribe(pulse::SubscriptionMask::SINK_INPUT))?;
        pulse::read_ack_message(&mut self.reader)?;
        self.reader.get_ref().set_read_timeout(None)?;
        self.ask_apps()
    }

    fn programs(&mut self) -> Result<Vec<String>> {
        self.send(&Command::GetClientInfoList)?;
        let (_, clients) = pulse::read_reply_message(&mut self.reader, self.version)?;
        self.know(clients);
        self.send(&Command::GetSinkInputInfoList)?;
        let (_, apps) =
            pulse::read_reply_message::<pulse::SinkInputInfoList>(&mut self.reader, self.version)?;
        let mut names: Vec<_> = apps.iter().filter_map(|app| self.foreign(app)?.name).collect();
        names.sort_by_key(|name| name.to_lowercase());
        names.dedup();
        Ok(names)
    }

    fn know(&mut self, clients: pulse::ClientInfoList) {
        let owner = |client: pulse::ClientInfo| (client.index, Owner::of(&client.props));
        self.owners = clients.into_iter().map(owner).collect();
    }

    fn send(&mut self, command: &Command) -> Result<u32> {
        let number = self.next;
        self.next += 1;
        let mut message = Vec::new();
        pulse::write_command_message(&mut message, number, command, self.version)?;
        self.reader.get_mut().write_all(&message)?;
        Ok(number)
    }

    fn ask_apps(&mut self) -> Result<()> {
        // Отвечает сервер по порядку, поэтому к списку программ их хозяева уже известны.
        let number = self.send(&Command::GetClientInfoList)?;
        self.asked.insert(number, Asked::Owners);
        let number = self.send(&Command::GetSinkInputInfoList)?;
        self.asked.insert(number, Asked::Apps);
        Ok(())
    }

    fn run(&mut self) -> Result<()> {
        loop {
            let mut frame = vec![0; pulse::DESCRIPTOR_SIZE];
            self.reader.read_exact(&mut frame)?;
            let about = pulse::read_descriptor(&mut frame.as_slice())?;
            if about.length as usize > pulse::MAX_MEMBLOCKQ_LENGTH {
                bail!("звуковой сервер прислал слишком много");
            }
            frame.resize(pulse::DESCRIPTOR_SIZE + about.length as usize, 0);
            self.reader.read_exact(&mut frame[pulse::DESCRIPTOR_SIZE..])?;
            if about.channel != u32::MAX {
                if let Some(queue) = self.queues.lock().get_mut(&about.channel) {
                    queue.push(&frame[pulse::DESCRIPTOR_SIZE..]);
                }
                continue;
            }
            let mut body = &frame[pulse::DESCRIPTOR_SIZE..];
            match Command::read_tag_prefixed(&mut body, self.version) {
                Ok((number, Command::Reply)) => self.on_reply(number, &frame)?,
                Ok((number, Command::Error(error))) => {
                    // Программа могла замолчать раньше, чем мы успели её записать.
                    if let Some(Asked::Record(app)) = self.asked.remove(&number) {
                        tracing::debug!("программа {app} не записывается: {error}");
                        self.records.remove(&app);
                    }
                }
                Ok((_, Command::SubscribeEvent(_))) => self.ask_apps()?,
                // Запись увели от её программы: дальше в ней мог бы оказаться и микрофон.
                Ok((_, Command::RecordStreamMoved(moved))) => {
                    self.forget(moved.stream_index, true)?
                }
                Ok((_, Command::RecordStreamKilled(channel))) => {
                    self.forget(channel, false)?;
                    self.ask_apps()?;
                }
                Ok(_) => {}
                Err(error) => tracing::debug!("звуковой сервер: {error}"),
            }
        }
    }

    fn on_reply(&mut self, number: u32, mut frame: &[u8]) -> Result<()> {
        match self.asked.remove(&number) {
            Some(Asked::Owners) => {
                let (_, clients) =
                    pulse::read_reply_message::<pulse::ClientInfoList>(&mut frame, self.version)?;
                self.know(clients);
                Ok(())
            }
            Some(Asked::Apps) => {
                let (_, apps) = pulse::read_reply_message::<pulse::SinkInputInfoList>(
                    &mut frame,
                    self.version,
                )?;
                self.follow(&apps)
            }
            Some(Asked::Record(app)) => {
                let (_, reply) = pulse::read_reply_message::<pulse::CreateRecordStreamReply>(
                    &mut frame,
                    self.version,
                )?;
                match self.records.get_mut(&app) {
                    Some(record) => {
                        *record = Some(reply.channel);
                        self.queues.lock().insert(reply.channel, Queue::default());
                    }
                    // Пока запись открывалась, программа закончила.
                    None => drop(self.send(&Command::DeleteRecordStream(reply.channel))?),
                }
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Начинает записывать новых и отпускает замолчавших.
    fn follow(&mut self, apps: &[pulse::SinkInputInfo]) -> Result<()> {
        let wanted: Vec<_> = apps.iter().filter(|app| self.wanted(app)).collect();
        let gone: Vec<u32> = self
            .records
            .keys()
            .copied()
            .filter(|known| wanted.iter().all(|app| app.index != *known))
            .collect();
        for app in gone {
            if let Some(Some(channel)) = self.records.remove(&app) {
                self.queues.lock().remove(&channel);
                self.send(&Command::DeleteRecordStream(channel))?;
            }
        }
        for app in wanted {
            if self.records.contains_key(&app.index) {
                continue;
            }
            let number = self.send(&Command::CreateRecordStream(record(app.index)))?;
            self.asked.insert(number, Asked::Record(app.index));
            self.records.insert(app.index, None);
        }
        Ok(())
    }

    fn wanted(&self, app: &pulse::SinkInputInfo) -> bool {
        let Some(owner) = self.foreign(app).filter(|_| !app.muted) else { return false };
        self.only.is_none() || self.only == owner.name
    }

    /// Чей это звук; `None` — наш собственный или ничей.
    fn foreign(&self, app: &pulse::SinkInputInfo) -> Option<Owner> {
        // Звук, который система сама перекладывает с места на место, уже есть у своей
        // программы. К тому же в нём могли бы оказаться и мы.
        let passed_on = app.props.get_bytes(c"node.link-group").is_some()
            || (app.client_index.is_none() && app.owner_module_index.is_some());
        let mut known = Owner::of(&app.props);
        if let Some(client) = app.client_index.and_then(|client| self.owners.get(&client)) {
            known.processes.extend(&client.processes);
            known.name = known.name.or_else(|| client.name.clone());
        }
        let ours = known.processes.iter().any(|process| descends(*process, self.own));
        (!passed_on && !ours).then_some(known)
    }

    /// Запись больше не нужна; `alive` — на сервере она ещё есть.
    fn forget(&mut self, channel: u32, alive: bool) -> Result<()> {
        self.queues.lock().remove(&channel);
        self.records.retain(|_, record| *record != Some(channel));
        if alive {
            self.send(&Command::DeleteRecordStream(channel))?;
        }
        Ok(())
    }
}

fn record(app: u32) -> pulse::RecordStreamParams {
    let mut props = pulse::Props::new();
    props.set(Prop::MediaName, c"Звук для стрима");
    // Без своей программы запись не нужна: система не должна подставлять вместо неё микрофон.
    props.set_bytes(c"node.dont-fallback", b"true\0");
    props.set_bytes(c"node.dont-reconnect", b"true\0");
    let samples = pulse::SampleSpec {
        format: pulse::SampleFormat::Float32Le,
        channels: 2,
        sample_rate: SAMPLE_RATE,
    };
    pulse::RecordStreamParams {
        sample_spec: samples,
        channel_map: pulse::ChannelMap::stereo(),
        direct_on_input_index: Some(app),
        buffer_attr: pulse::stream::BufferAttr {
            max_length: u32::MAX,
            fragment_size: (FRAME * 2 * size_of::<f32>()) as u32,
            ..Default::default()
        },
        flags: pulse::stream::StreamFlags {
            no_move: true,
            adjust_latency: true,
            ..Default::default()
        },
        cvolume: Some(pulse::ChannelVolume::norm(2)),
        props,
        ..Default::default()
    }
}

/// Чей это звук. Номер от самой системы бывает номером посредника, а программа может о себе и
/// промолчать, поэтому смотрим оба.
fn processes(about: &pulse::Props) -> Vec<u32> {
    let names = [about.get_bytes(c"pipewire.sec.pid"), about.get(Prop::ApplicationProcessId)];
    let number =
        |name: &[u8]| std::str::from_utf8(name).ok()?.trim_end_matches('\0').parse::<u32>().ok();
    names.into_iter().flatten().filter_map(number).collect()
}

/// Как назвать программу. Многие называются именем своего движка, и тогда понятнее имя файла.
fn name(about: &pulse::Props) -> Option<String> {
    let text = |prop: Prop| {
        let text = String::from_utf8_lossy(about.get(prop)?);
        let text = text.trim_end_matches('\0').trim().to_owned();
        (!text.is_empty()).then_some(text)
    };
    let (name, file) = (text(Prop::ApplicationName), text(Prop::ApplicationProcessBinary));
    let (Some(name), Some(file)) = (name.clone(), file.clone()) else { return name.or(file) };
    let (lower, short) = (name.to_lowercase(), file.to_lowercase());
    let start = short.split(['-', '.', '_']).next().unwrap_or(&short);
    // Программы Windows запускает Wine, и файл у них всех один.
    let clear = lower.contains(start) || short.starts_with("wine") || lower.ends_with(".exe");
    if clear {
        return Some(name);
    }
    let mut letters = file.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect())
}

/// Сам ли это процесс `own` или его потомок: окно рисует и озвучивает отдельный процесс.
fn descends(mut process: u32, own: u32) -> bool {
    for _ in 0..32 {
        if process == own {
            return true;
        }
        match parent(process) {
            Some(up) if up > 1 => process = up,
            _ => return false,
        }
    }
    false
}

fn parent(process: u32) -> Option<u32> {
    let about = std::fs::read_to_string(format!("/proc/{process}/stat")).ok()?;
    // Имя в скобках может содержать что угодно, поэтому считаем от последней скобки.
    about.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use std::process::{Command as Run, Stdio};

    use super::*;
    use crate::to_i16;

    #[test]
    fn children_are_ours_and_strangers_are_not() {
        let own = std::process::id();
        let mut child = Run::new("sleep").arg("5").spawn().unwrap();
        assert!(descends(own, own) && descends(child.id(), own));
        assert!(!descends(1, own) && !descends(own, child.id()));
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn programs_are_called_as_people_know_them() {
        let called = |name: &str, file: &str| {
            let mut about = pulse::Props::new();
            about.set(Prop::ApplicationName, CString::new(name).unwrap());
            about.set(Prop::ApplicationProcessBinary, CString::new(file).unwrap());
            super::name(&about).unwrap()
        };
        assert_eq!(called("Firefox", "firefox-bin"), "Firefox");
        assert_eq!(called("Google Chrome", "chrome"), "Google Chrome");
        assert_eq!(called("Chromium", "spotify"), "Spotify");
        assert_eq!(called("WEBRTC VoiceEngine", "Discord"), "Discord");
        assert_eq!(called("Game.exe", "wine64-preloader"), "Game.exe");
        assert_eq!(super::name(&pulse::Props::new()), None);
    }

    #[test]
    fn queue_waits_for_a_cushion_and_never_lags() {
        let mut queue = Queue::default();
        let mut frame = [0.0; FRAME * 2];
        let part: Vec<u8> =
            std::iter::repeat_n(0.5f32.to_le_bytes(), FRAME * 2).flatten().collect();
        queue.push(&part);
        assert!(!queue.add_to(&mut frame), "играет без запаса");
        (0..100).for_each(|_| queue.push(&part));
        assert!(queue.samples.len() <= LIMIT);
        assert!(queue.add_to(&mut frame) && frame[0] == 0.5);
        assert!(queue.add_to(&mut frame) && frame[0] == 1.0, "звуки складываются");
    }

    /// Доля тона `hz` в звуке: 1 — только он, 0 — его нет.
    fn purity(samples: &[f32], hz: f32) -> f32 {
        let (mut re, mut im, mut energy) = (0.0, 0.0, 0.0);
        for (i, sample) in samples.iter().enumerate() {
            let turn = (i as f32 * hz / SAMPLE_RATE as f32).fract() * std::f32::consts::TAU;
            re += sample * turn.cos();
            im += sample * turn.sin();
            energy += sample * sample;
        }
        2.0 * (re * re + im * im) / (samples.len() as f32 * energy.max(1e-9))
    }

    fn tone(hz: f32, i: u32) -> f32 {
        ((i as f32 * hz / SAMPLE_RATE as f32).fract() * std::f32::consts::TAU).sin() * 0.02
    }

    fn file(hz: f32) -> std::path::PathBuf {
        let name = format!("p2call-tone-{}-{hz}.wav", std::process::id());
        let samples = (0..SAMPLE_RATE * 6).flat_map(|i| to_i16(tone(hz, i)).to_le_bytes());
        let samples: Vec<u8> = samples.collect();
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + samples.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        wav.extend(SAMPLE_RATE.to_le_bytes());
        wav.extend((SAMPLE_RATE * 2).to_le_bytes());
        wav.extend(b"\x02\0\x10\0data");
        wav.extend((samples.len() as u32).to_le_bytes());
        wav.extend(samples);
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, wav).unwrap();
        path
    }

    /// Звук прямо из нашего процесса, как голоса в звонке.
    fn play_ourselves(hz: f32) -> crate::pulse::Stream {
        let client = crate::pulse::client().unwrap();
        let mut sink = crate::pulse::find_output(&client, None).unwrap();
        sink.sample_spec.sample_rate = SAMPLE_RATE;
        let channels = usize::from(sink.channel_map.num_channels());
        let mut i = 0;
        let fill = move |data: &mut [f32]| {
            for group in data.chunks_mut(channels) {
                group.fill(tone(hz, i));
                i = (i + 1) % SAMPLE_RATE;
            }
        };
        crate::pulse::play(&client, &sink, fill, |error| panic!("{error}")).unwrap()
    }

    /// Из двух чужих программ слышна только выбранная. Запускать через .github/sound-cards.sh.
    #[test]
    fn one_program_is_picked_out() {
        if std::env::var_os("P2CALL_CARDS").is_none() {
            return;
        }
        const WANTED: f32 = 440.0;
        const OTHER: f32 = 1000.0;
        let run =
            "pw-play -P \"{ application.name = \\\"$1\\\" }\" \"$0\" >/dev/null 2>&1 & echo $!";
        let programs = [(WANTED, "Плеер"), (OTHER, "Игра")].map(|(hz, name)| {
            let file = file(hz);
            let started = Run::new("sh").args(["-c", run]).arg(&file).arg(name).output().unwrap();
            (file, String::from_utf8(started.stdout).unwrap().trim().to_owned())
        });
        thread::sleep(Duration::from_millis(500));
        assert_eq!(super::programs().unwrap(), ["Игра", "Плеер"]);

        let heard = Arc::new(Mutex::new(Vec::new()));
        let sink = heard.clone();
        let deliver = move |frame: &[f32]| sink.lock().extend(frame.iter().step_by(2));
        let only = Some("Плеер".to_owned());
        let capture = AppSound::start(only, deliver, || panic!("звуковой сервер пропал")).unwrap();
        thread::sleep(Duration::from_secs(2));
        drop(capture);
        let sound = std::mem::take(&mut *heard.lock());
        assert!(sound.len() > SAMPLE_RATE as usize, "записано {}", sound.len());
        let end = &sound[sound.len() - SAMPLE_RATE as usize / 2..];
        let [wanted, other] = [WANTED, OTHER].map(|hz| purity(end, hz));
        assert!(wanted > 0.9 && other < 0.001, "нужное {wanted:.3}, лишнее {other:.5}");
        for (file, process) in programs {
            let _ = Run::new("kill").arg(process).status();
            std::fs::remove_file(file).unwrap();
        }
    }

    /// Нужны PipeWire и pw-play. Тоны тихие, но на несколько секунд звук слышен.
    #[test]
    #[ignore = "играет звук"]
    fn own_sound_is_left_out() {
        const STRANGER: f32 = 440.0;
        const CHILD: f32 = 1000.0;
        const SELF: f32 = 1500.0;
        let files = [file(STRANGER), file(CHILD)];
        // Оболочка сразу выходит, и программа перестаёт быть нашим потомком, как любая чужая.
        let run = "pw-play \"$0\" >/dev/null 2>&1 & echo $!";
        let stranger = Run::new("sh").args(["-c", run]).arg(&files[0]).output().unwrap();
        let stranger = String::from_utf8(stranger.stdout).unwrap().trim().to_owned();
        let mut child = Run::new("pw-play").arg(&files[1]).stderr(Stdio::null()).spawn().unwrap();
        let ourselves = play_ourselves(SELF);

        let heard = Arc::new(Mutex::new(Vec::new()));
        let sink = heard.clone();
        let deliver = move |frame: &[f32]| sink.lock().extend(frame.iter().step_by(2));
        let capture = AppSound::start(None, deliver, || panic!("звуковой сервер пропал")).unwrap();
        thread::sleep(Duration::from_secs(3));
        let sound = std::mem::take(&mut *heard.lock());
        assert!(sound.len() > SAMPLE_RATE as usize, "записано {}", sound.len());
        let end = &sound[sound.len() - SAMPLE_RATE as usize / 2..];
        let [theirs, childs, ours] = [STRANGER, CHILD, SELF].map(|hz| purity(end, hz));
        println!("чужой тон {theirs:.3}, дочерний {childs:.5}, свой {ours:.5}");
        assert!(theirs > 0.9 && childs < 0.001 && ours < 0.001);

        // Программа закончила — вместо неё не должно зазвучать ничего другого, даже микрофон.
        assert!(Run::new("kill").arg(&stranger).status().unwrap().success());
        thread::sleep(Duration::from_millis(700));
        heard.lock().clear();
        thread::sleep(Duration::from_millis(800));
        assert!(heard.lock().is_empty(), "после конца: {}", heard.lock().len());
        let started = Instant::now();
        drop(capture);
        assert!(started.elapsed() < Duration::from_secs(1));
        drop(ourselves);
        child.kill().unwrap();
        child.wait().unwrap();
        files.iter().for_each(|file| std::fs::remove_file(file).unwrap());
    }
}
