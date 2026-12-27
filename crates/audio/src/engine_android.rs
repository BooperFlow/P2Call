//! Устройства Android: потоки открывает Kotlin, здесь — что в них течёт.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use anyhow::Result;
use p2c_shared::VoiceProcessing;

use super::{Command, MicrophoneState, Role, Shared};
use crate::android::{Stream, on_devices_changed};
use crate::{FRAME, to_i16};

/// Телефон сам сообщает о гарнитурах, поэтому вне разговора его незачем будить.
pub(super) const IDLE_POLL: Duration = Duration::from_secs(60 * 60);

pub(super) struct Capture {
    _stream: Stream,
}

pub(super) fn watch_devices(commands: &mpsc::Sender<Command>) {
    let commands = commands.clone();
    on_devices_changed(move || drop(commands.send(Command::Refresh)));
}

/// Телефон подавляет эхо и шум ещё до нас. Кто выключил эхоподавитель, хочет чистый звук.
pub(super) fn natural_microphone(processing: &VoiceProcessing) -> bool {
    !processing.echo_cancellation
}

fn failure(commands: &mpsc::Sender<Command>, role: Role) -> impl Fn() + Send + Sync + 'static {
    let commands = commands.clone();
    move || drop(commands.send(Command::Failed(role)))
}

/// Собирает из прочитанного ровные кадры: устройство вправе отдать и неполный.
fn framed<const N: usize>(mut deliver: impl FnMut(&[i16; N])) -> impl FnMut(&mut [i16]) {
    let mut frame = [0; N];
    let mut filled = 0;
    move |mut data| {
        while !data.is_empty() {
            let count = data.len().min(N - filled);
            let (now, later) = data.split_at_mut(count);
            frame[filled..filled + count].copy_from_slice(now);
            filled += count;
            data = later;
            if filled == N {
                filled = 0;
                deliver(&frame);
            }
        }
    }
}

pub(super) fn open_microphone(
    shared: &Arc<Shared>,
    commands: &mpsc::Sender<Command>,
    id: Option<&str>,
) -> Result<(Option<String>, Capture)> {
    let mut state = MicrophoneState::new(shared.clone());
    let natural = natural_microphone(&shared.processing.lock());
    let run = framed::<FRAME>(move |frame| {
        state.process(&frame.map(|sample| f32::from(sample) / 32768.0));
    });
    let (actual, stream) = Stream::microphone(id, natural, run, failure(commands, Role::Input))?;
    Ok((Some(actual), Capture { _stream: stream }))
}

pub(super) fn open_system(
    shared: &Arc<Shared>,
    commands: &mpsc::Sender<Command>,
    id: &str,
) -> Result<(Option<String>, Capture)> {
    let owner = shared.clone();
    let run = framed::<{ FRAME * 2 }>(move |frame| (owner.callbacks.system)(frame));
    let stream = Stream::app_audio(id, run, failure(commands, Role::System))?;
    Ok((Some(id.into()), Capture { _stream: stream }))
}

pub(super) fn open_output(
    shared: &Arc<Shared>,
    commands: &mpsc::Sender<Command>,
    id: Option<&str>,
) -> Result<(Option<String>, Capture)> {
    let owner = shared.clone();
    let run = move |data: &mut [i16]| {
        for chunk in data.chunks_mut(FRAME * 2) {
            let stereo = owner.render();
            for (out, sample) in chunk.iter_mut().zip(stereo) {
                *out = to_i16(sample);
            }
        }
    };
    let (actual, stream) = Stream::output(id, run, failure(commands, Role::Output))?;
    Ok((Some(actual), Capture { _stream: stream }))
}
