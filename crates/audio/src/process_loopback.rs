//! Захват звука Windows без самого P2Call: зрители стрима не услышат в нём свои же голоса.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc;
use std::thread;

use anyhow::{Result, anyhow};
use wasapi::{AudioClient, Direction, SampleType, StreamMode, WaveFormat, initialize_mta};

use crate::{FRAME, SAMPLE_RATE};

pub struct ProcessLoopback {
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl ProcessLoopback {
    pub fn start(deliver: impl FnMut(&[f32]) + Send + 'static) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (ready, started) = mpsc::channel();
        let thread = thread::Builder::new().name("audio-loopback".into()).spawn(move || {
            if let Err(error) = capture(&stopped, &ready, deliver) {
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

fn capture(
    stop: &AtomicBool,
    ready: &mpsc::Sender<Result<()>>,
    mut deliver: impl FnMut(&[f32]),
) -> Result<()> {
    initialize_mta().ok()?;
    let format = WaveFormat::new(32, 32, SampleType::Float, SAMPLE_RATE as usize, 2, None);
    // `false` — «всё, кроме этого процесса и его потомков».
    let mut client = AudioClient::new_application_loopback_client(std::process::id(), false)?;
    let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 };
    client.initialize_client(&format, Direction::Capture, mode, None)?;
    let event = client.set_get_eventhandle()?;
    let source = client.get_audiocaptureclient()?;
    client.start_stream()?;
    let _ = ready.send(Ok(()));

    let mut bytes = VecDeque::new();
    let frame_bytes = FRAME * 2 * size_of::<f32>();
    while !stop.load(Relaxed) {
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
