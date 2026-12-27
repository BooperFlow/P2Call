//! Звуковой сервер Linux: PipeWire или PulseAudio, без посредников.
//!
//! cpal всегда просит у сервера обычную раскладку колонок («левый, правый, тыл»), а у звуковых
//! карт каналы часто без имён, и всё после второго сервер молча выбрасывал. Поэтому потоки
//! открываем сами и ровно с той раскладкой, которая у карты.

use std::ffi::{CStr, CString};
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use futures::FutureExt;
use futures::executor::block_on;
use p2c_shared::{AudioDevice, AudioDevices};
use parking_lot::Mutex;
use pulseaudio::protocol::{
    ChannelMap, ChannelPosition, PlaybackStreamParams, Prop, Props, RecordStreamParams,
    SampleFormat, SampleSpec, SinkInfo, SourceInfo, stream,
};
use pulseaudio::{AsPlaybackSource, Client, PlaybackStream, RecordStream};

/// Так начинаются имена устройств в настройках.
const HOST: &str = "pulseaudio:";
const PATIENCE: Duration = Duration::from_secs(2);

/// Одно подключение на всё время работы: сервер принимает их 64 на всю систему.
static CLIENT: Mutex<Option<Client>> = Mutex::new(None);

/// Без файла-ключа PipeWire никого не пускает, хотя что в нём, не смотрит. Создаёт его первая же
/// программа со звуком, а в свежей системе ею можем оказаться мы.
pub(crate) fn make_cookie() {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    if pulseaudio::cookie_path_from_env().is_some() {
        return;
    }
    let make = || -> Result<()> {
        #[allow(deprecated)]
        let home = std::env::home_dir().context("нет домашней папки")?;
        let folder = home.join(".config/pulse");
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
        let mut key = [0; 256];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut key)?;
        let mut file = std::fs::OpenOptions::new();
        // Успели раньше нас — и хорошо.
        file.write(true)
            .create_new(true)
            .mode(0o600)
            .open(folder.join("cookie"))?
            .write_all(&key)?;
        Ok(())
    };
    if let Err(error) = make() {
        tracing::info!("ключ звукового сервера: {error:#}");
    }
}

/// `None` — такого сервера в системе нет.
pub(crate) fn client() -> Option<Client> {
    let mut kept = CLIENT.lock();
    if let Some(client) = &*kept {
        return Some(client.clone());
    }
    pulseaudio::socket_path_from_env()?;
    make_cookie();
    let (sender, answer) = mpsc::channel();
    // Зависший сервер не должен повесить и нас. По имени система помнит громкость программы.
    thread::spawn(move || drop(sender.send(Client::from_env(c"P2Call"))));
    let client = answer.recv_timeout(PATIENCE).ok()?.ok()?;
    Some(kept.insert(client).clone())
}

/// Сервер перезапустили: в следующий раз подключаемся заново.
pub(crate) fn forget() {
    CLIENT.lock().take();
}

pub(crate) fn id_of(name: &CStr) -> String {
    format!("{HOST}{}", name.to_string_lossy())
}

fn words(text: Option<&CStr>, name: &CStr) -> String {
    text.unwrap_or(name).to_string_lossy().into_owned()
}

fn sources(client: &Client) -> Result<Vec<SourceInfo>> {
    let mut sources = block_on(client.list_sources())?;
    // Монитор колонок — это не микрофон. И для стрима он не годится: в нём слышны голоса из
    // звонка.
    sources.retain(|one| {
        one.monitor_of_sink_index.is_none() && !one.name.to_bytes().ends_with(b".monitor")
    });
    Ok(sources)
}

pub(crate) fn list(client: &Client) -> Result<AudioDevices> {
    let usual = block_on(client.server_info())?;
    let entry = |name: &CStr, about: Option<&CStr>, usual: &Option<CString>| AudioDevice {
        id: id_of(name),
        name: words(about, name),
        is_default: usual.as_deref() == Some(name),
    };
    let inputs = sources(client)?;
    let outputs = block_on(client.list_sinks())?;
    let input =
        |one: &SourceInfo| entry(&one.name, one.description.as_deref(), &usual.default_source_name);
    let output =
        |one: &SinkInfo| entry(&one.name, one.description.as_deref(), &usual.default_sink_name);
    Ok(AudioDevices {
        inputs: inputs.iter().map(input).collect(),
        outputs: outputs.iter().map(output).collect(),
    })
}

/// Микрофон и остальные входы той же карты.
///
/// Карту с несколькими входами система часто показывает как несколько отдельных микрофонов. Чтобы
/// свести их вместе, нужны все.
pub(crate) struct Inputs {
    pub main: SourceInfo,
    pub others: Vec<SourceInfo>,
}

impl Inputs {
    /// Пропавший микрофон подменяет тот, что в системе по умолчанию.
    pub fn find(client: &Client, id: Option<&str>) -> Result<Self> {
        let mut all = sources(client)?;
        let chosen = all.iter().position(|one| Some(id_of(&one.name).as_str()) == id);
        let place = match chosen {
            Some(place) => place,
            None => {
                let usual = block_on(client.server_info())?.default_source_name;
                let usual = usual.context("микрофона по умолчанию нет")?;
                all.iter().position(|one| one.name == usual).context("микрофон не найден")?
            }
        };
        let main = all.swap_remove(place);
        let card = card_of(&main.props);
        all.retain(|one| card.is_some() && card_of(&one.props) == card);
        all.sort_by(|one, two| one.name.cmp(&two.name));
        Ok(Self { main, others: all })
    }

    pub fn own(&self) -> usize {
        usize::from(self.main.channel_map.num_channels())
    }

    /// Подписи каналов: сначала свои, потом соседей. Пусто — хватит и номера.
    pub fn names(&self) -> Vec<String> {
        let all = std::iter::once(&self.main).chain(&self.others);
        let named = |one| (short(one), usize::from(one.channel_map.num_channels()));
        crate::channels::labels(&all.map(named).collect::<Vec<_>>())
    }
}

fn card_of(props: &Props) -> Option<Vec<u8>> {
    props.get_bytes(c"alsa.card").map(<[u8]>::to_vec)
}

/// Название входа без названия карты: оно у всех одно.
fn short(source: &SourceInfo) -> String {
    let full = words(source.description.as_deref(), &source.name);
    let card = [c"alsa.card_name", c"device.product.name"]
        .into_iter()
        .filter_map(|name| source.props.get_bytes(name))
        .map(|name| String::from_utf8_lossy(name).trim_end_matches('\0').to_owned());
    for card in card {
        if let Some(rest) = full.strip_prefix(&card).map(str::trim)
            && !card.is_empty()
            && !rest.is_empty()
        {
            return rest.to_owned();
        }
    }
    full
}

/// Колонки или наушники; пропавшие подменяются теми, что в системе по умолчанию.
pub(crate) fn find_output(client: &Client, id: Option<&str>) -> Result<SinkInfo> {
    let mut all = block_on(client.list_sinks())?;
    let chosen = all.iter().position(|one| Some(id_of(&one.name).as_str()) == id);
    let place = match chosen {
        Some(place) => place,
        None => {
            let usual = block_on(client.server_info())?.default_sink_name;
            let usual = usual.context("колонок по умолчанию нет")?;
            all.iter().position(|one| one.name == usual).context("динамики не найдены")?
        }
    };
    Ok(all.swap_remove(place))
}

/// Какие каналы колонок — левый и правый. У карты без имён это первые два.
pub(crate) fn sides(map: &ChannelMap) -> (usize, usize) {
    let place = |side| map.into_iter().position(|one| one == side);
    match (place(ChannelPosition::FrontLeft), place(ChannelPosition::FrontRight)) {
        (Some(left), Some(right)) => (left, right),
        _ => (0, 1),
    }
}

fn floats(map: &ChannelMap, sample_rate: u32) -> SampleSpec {
    SampleSpec { format: SampleFormat::Float32Le, channels: map.num_channels(), sample_rate }
}

fn props() -> Props {
    let mut props = Props::new();
    props.set(Prop::MediaName, c"P2Call");
    props
}

/// Кусок на 10 мс. Без явного размера сервер копит звук секундами.
fn part(spec: &SampleSpec) -> u32 {
    spec.sample_rate / 100 * u32::from(spec.channels) * size_of::<f32>() as u32
}

/// Открытый поток. Пока он жив, отдельная нитка следит, не пропал ли сервер или устройство.
pub(crate) struct Stream {
    stop: Arc<AtomicBool>,
    playing: Option<PlaybackStream>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(playing) = self.playing.take() {
            let _ = playing.delete().now_or_never();
        }
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            // Себя самого поток дождаться не может.
            if thread.thread().id() != thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

/// Записывает все каналы источника; `accept` зовут из потока звукового сервера.
pub(crate) fn record(
    client: &Client,
    source: &SourceInfo,
    rate: u32,
    mut accept: impl FnMut(&[f32]) + Send + 'static,
    failed: impl FnOnce(String) + Send + 'static,
) -> Result<Stream> {
    let spec = floats(&source.channel_map, rate);
    let params = RecordStreamParams {
        sample_spec: spec,
        channel_map: source.channel_map,
        source_index: Some(source.index),
        buffer_attr: stream::BufferAttr {
            max_length: u32::MAX,
            fragment_size: part(&spec),
            ..Default::default()
        },
        flags: stream::StreamFlags { adjust_latency: true, ..Default::default() },
        props: props(),
        ..Default::default()
    };
    let mut samples = Vec::new();
    let take = move |bytes: &[u8]| {
        samples.clear();
        samples.extend(bytes.as_chunks().0.iter().map(|one| f32::from_le_bytes(*one)));
        accept(&samples);
    };
    let stream: RecordStream = block_on(client.create_record_stream(params, take))?;
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let thread = thread::Builder::new().name("audio-watch".into()).spawn(move || {
        while !stopped.load(Relaxed) {
            if let Err(error) = block_on(stream.timing_info()) {
                if !stopped.load(Relaxed) {
                    failed(error.to_string());
                }
                return;
            }
            thread::park_timeout(Duration::from_secs(1));
        }
    })?;
    Ok(Stream { stop, playing: None, thread: Some(thread) })
}

/// Столько кусков сервер держит наготове: в одном потоке с выводом приходит и микрофон, и меньший
/// запас временами кончался.
const READY: u32 = 3;

/// Играет в колонки; `fill` заполняет все их каналы вперемежку.
pub(crate) fn play(
    client: &Client,
    sink: &SinkInfo,
    mut fill: impl FnMut(&mut [f32]) + Send + 'static,
    failed: impl FnOnce(String) + Send + 'static,
) -> Result<Stream> {
    let spec = floats(&sink.channel_map, sink.sample_spec.sample_rate);
    let part = part(&spec);
    let params = PlaybackStreamParams {
        sample_spec: spec,
        channel_map: sink.channel_map,
        sink_index: Some(sink.index),
        buffer_attr: stream::BufferAttr {
            max_length: part * READY,
            target_length: part * READY,
            minimum_request_length: part,
            ..Default::default()
        },
        flags: stream::StreamFlags { adjust_latency: true, ..Default::default() },
        props: props(),
        ..Default::default()
    };
    let frame = usize::from(spec.channels) * size_of::<f32>();
    let mut samples = Vec::new();
    let give = move |bytes: &mut [u8]| {
        // Только целые отсчёты: иначе каналы поменялись бы местами.
        let length = bytes.len() / frame * frame;
        samples.clear();
        samples.resize(length / size_of::<f32>(), 0.0);
        fill(&mut samples);
        for (to, sample) in bytes.as_chunks_mut().0.iter_mut().zip(&samples) {
            *to = sample.to_le_bytes();
        }
        length
    };
    let stream = block_on(client.create_playback_stream(params, give.as_playback_source()))?;
    let stop = Arc::new(AtomicBool::new(false));
    let (stopped, driven) = (stop.clone(), stream.clone());
    let thread = thread::Builder::new().name("audio-play".into()).spawn(move || {
        let ended = block_on(driven.play_all());
        if !stopped.load(Relaxed) {
            failed(ended.err().map_or_else(|| "вывод закрыт".into(), |error| error.to_string()));
        }
    })?;
    Ok(Stream { stop, playing: Some(stream), thread: Some(thread) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_are_listed_through_one_connection() {
        let Some(client) = client() else { return };
        list(&client).unwrap();
        assert!(CLIENT.lock().is_some());
    }

    #[test]
    fn left_and_right_are_found_by_name() {
        use ChannelPosition::*;
        assert_eq!(sides(&ChannelMap::new([RearLeft, FrontLeft, FrontRight])), (1, 2));
        assert_eq!(sides(&ChannelMap::new([Aux0, Aux1, Aux2])), (0, 1));
    }

    #[test]
    fn input_is_named_without_its_card() {
        let mut source = SourceInfo {
            description: Some(c"Scarlett 2i2 USB Input 1 Mic".into()),
            ..Default::default()
        };
        assert_eq!(short(&source), "Scarlett 2i2 USB Input 1 Mic");
        source.props.set_bytes(c"alsa.card_name", b"Scarlett 2i2 USB\0");
        assert_eq!(short(&source), "Input 1 Mic");
    }
}
