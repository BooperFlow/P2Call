//! Захват звука Windows без самого P2Call: зрители стрима не услышат в нём свои же голоса. Можно
//! захватить и одну программу.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use wasapi::{
    AudioClient, DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat, initialize_mta,
};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

use crate::{FRAME, SAMPLE_RATE};

/// Как часто проверять, не перезапустили ли программу.
const LOOK: Duration = Duration::from_secs(2);

pub struct ProcessLoopback {
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl ProcessLoopback {
    /// `only` — название единственной нужной программы из [`programs`].
    pub fn start(
        only: Option<String>,
        deliver: impl FnMut(&[f32]) + Send + 'static,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (ready, started) = mpsc::channel();
        let thread = thread::Builder::new().name("audio-loopback".into()).spawn(move || {
            if let Err(error) = capture(&stopped, &ready, only.as_deref(), deliver) {
                let _ = ready.send(Err(error));
            }
        })?;
        started.recv().map_err(|_| anyhow!("поток захвата завершился"))??;
        Ok(Self { stop, thread: Some(thread) })
    }
}

impl Drop for ProcessLoopback {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Кто запущен: процесс → его родитель и название программы.
struct Processes(HashMap<u32, (u32, String)>);

impl Processes {
    fn now() -> Result<Self> {
        let mut all = HashMap::new();
        // SAFETY: снимок закрываем сами, а запись нужного размера живёт дольше вызовов.
        unsafe {
            let list = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
            let mut one = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut more = Process32FirstW(list, &mut one);
            while more.is_ok() {
                let end = one.szExeFile.iter().position(|letter| *letter == 0);
                let file = String::from_utf16_lossy(&one.szExeFile[..end.unwrap_or(0)]);
                all.insert(one.th32ProcessID, (one.th32ParentProcessID, called(&file)));
                more = Process32NextW(list, &mut one);
            }
            let _ = CloseHandle(list);
        }
        Ok(Self(all))
    }

    /// Процесс и все, кто его запустил.
    fn line(&self, process: u32) -> impl Iterator<Item = u32> {
        let up = |known: &u32| self.0.get(known).map(|(parent, _)| *parent).filter(|up| *up != 0);
        std::iter::successors(Some(process), up).take(32)
    }

    /// Звук браузера играет один из его процессов, а нужны все: берём самый старший с тем же
    /// названием.
    fn eldest(&self, process: u32) -> Option<(u32, &str)> {
        let (_, name) = self.0.get(&process)?;
        let same = |one: &u32| self.0.get(one).is_some_and(|(_, other)| other == name);
        Some((self.line(process).take_while(same).last()?, name))
    }
}

/// Название программы по её файлу: `chrome.exe` — это Chrome.
fn called(file: &str) -> String {
    let cut = file.len().saturating_sub(4);
    let name = match file.get(cut..) {
        Some(end) if end.eq_ignore_ascii_case(".exe") => &file[..cut],
        _ => file,
    };
    let mut letters = name.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// Программы, у которых есть звук: старший процесс и название.
fn sounding() -> Result<Vec<(u32, String)>> {
    let processes = Processes::now()?;
    let own = std::process::id();
    let mut found = Vec::new();
    for device in &DeviceEnumerator::new()?.get_device_collection(Direction::Render)? {
        // Одно неисправное устройство не должно прятать остальные.
        let sessions = device
            .and_then(|device| device.get_iaudiosessionmanager()?.get_audiosessionenumerator());
        let Ok(sessions) = sessions else { continue };
        for session in &sessions {
            let Ok(process) = session.and_then(|session| session.get_process_id()) else {
                continue;
            };
            // Ноль — это звуки самой системы.
            if process == 0 || processes.line(process).any(|one| one == own) {
                continue;
            }
            if let Some((eldest, name)) = processes.eldest(process) {
                found.push((eldest, name.to_owned()));
            }
        }
    }
    Ok(found)
}

pub fn programs() -> Result<Vec<String>> {
    // Поток мог быть занят под другой вид COM: списку подойдёт любой.
    let _ = initialize_mta().ok();
    let mut names: Vec<_> = sounding()?.into_iter().map(|(_, name)| name).collect();
    names.sort_by_key(|name| name.to_lowercase());
    names.dedup();
    Ok(names)
}

fn capture(
    stop: &AtomicBool,
    ready: &mpsc::Sender<Result<()>>,
    only: Option<&str>,
    mut deliver: impl FnMut(&[f32]),
) -> Result<()> {
    initialize_mta().ok()?;
    let Some(only) = only else {
        // `false` — «всё, кроме этого процесса и его потомков».
        return listen(std::process::id(), false, ready, deliver, || !stop.load(Relaxed));
    };
    let _ = ready.send(Ok(()));
    let find = || Some(sounding().ok()?.into_iter().find(|(_, name)| name == only)?.0);
    while !stop.load(Relaxed) {
        // Программу могли закрыть и открыть снова, тогда у неё другой номер.
        let Some(process) = find() else {
            thread::sleep(Duration::from_millis(200));
            continue;
        };
        let mut looked = Instant::now();
        let same = || {
            if looked.elapsed() >= LOOK {
                looked = Instant::now();
                if find().is_some_and(|found| found != process) {
                    return false;
                }
            }
            !stop.load(Relaxed)
        };
        listen(process, true, ready, &mut deliver, same)?;
    }
    Ok(())
}

/// Отдаёт звук процесса и его потомков (`tree`) или, наоборот, всех остальных.
fn listen(
    process: u32,
    tree: bool,
    ready: &mpsc::Sender<Result<()>>,
    mut deliver: impl FnMut(&[f32]),
    mut wanted: impl FnMut() -> bool,
) -> Result<()> {
    let format = WaveFormat::new(32, 32, SampleType::Float, SAMPLE_RATE as usize, 2, None);
    let mut client = AudioClient::new_application_loopback_client(process, tree)?;
    let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 };
    client.initialize_client(&format, Direction::Capture, mode, None)?;
    let event = client.set_get_eventhandle()?;
    let source = client.get_audiocaptureclient()?;
    client.start_stream()?;
    let _ = ready.send(Ok(()));

    let mut bytes = VecDeque::new();
    let frame_bytes = FRAME * 2 * size_of::<f32>();
    while wanted() {
        while source.get_next_packet_size()?.unwrap_or(0) > 0 {
            source.read_from_device_to_deque(&mut bytes)?;
        }
        while bytes.len() >= frame_bytes {
            let frame: Vec<u8> = bytes.drain(..frame_bytes).collect();
            let samples: Vec<f32> =
                frame.as_chunks().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
            deliver(&samples);
        }
        // В тишине событий может не быть — это не ошибка.
        let _ = event.wait_for_event(100);
    }
    let _ = client.stop_stream();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_called_by_their_files() {
        assert_eq!(called("chrome.exe"), "Chrome");
        assert_eq!(called("Игра.EXE"), "Игра");
        assert_eq!(called("vlc"), "Vlc");
    }

    #[test]
    fn eldest_of_the_same_program_is_found() {
        let one = |id, parent, name: &str| (id, (parent, name.to_owned()));
        let all = Processes(HashMap::from([
            one(1, 0, "Explorer"),
            one(5, 1, "Chrome"),
            one(7, 5, "Chrome"),
            one(9, 7, "Helper"),
        ]));
        assert_eq!(all.eldest(7), Some((5, "Chrome")));
        assert_eq!(all.eldest(9), Some((9, "Helper")));
        assert_eq!(all.eldest(4), None);
        assert!(all.line(9).any(|one| one == 1));
    }

    #[test]
    fn processes_are_listed() {
        let all = Processes::now().unwrap();
        assert!(all.line(std::process::id()).count() > 1);
    }
}
