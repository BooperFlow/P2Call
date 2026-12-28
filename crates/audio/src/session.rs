//! Звуковой сеанс iPhone. Пока система не знает, что программа разговаривает, она не даёт ни
//! микрофона, ни звука при погасшем экране.

use anyhow::{Context, Result, anyhow};
use objc2_avf_audio::{
    AVAudioSession, AVAudioSessionCategoryAmbient, AVAudioSessionCategoryOptions,
    AVAudioSessionCategoryPlayAndRecord, AVAudioSessionModeDefault,
    AVAudioSessionSetActiveOptions,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Mood {
    Rest,
    /// Короткий звук действия: чужую музыку он не прерывает.
    Chime,
    /// Говорим и слушаем: громко или через наушники.
    Talk,
}

pub(crate) fn enter(mood: Mood) -> Result<()> {
    let error = |error| anyhow!("звуковой сеанс: {error}");
    // SAFETY: сеанс у программы один и живёт всё её время, а имена видов — постоянные строки.
    unsafe {
        let session = AVAudioSession::sharedInstance();
        let mode = AVAudioSessionModeDefault.context("звуковой сеанс")?;
        let (category, options) = match mood {
            Mood::Rest => {
                // Чужая музыка, которую прервал разговор, продолжится.
                let options = AVAudioSessionSetActiveOptions::NotifyOthersOnDeactivation;
                return session.setActive_withOptions_error(false, options).map_err(error);
            }
            Mood::Chime => {
                (AVAudioSessionCategoryAmbient, AVAudioSessionCategoryOptions::MixWithOthers)
            }
            Mood::Talk => (
                AVAudioSessionCategoryPlayAndRecord,
                AVAudioSessionCategoryOptions::DefaultToSpeaker
                    | AVAudioSessionCategoryOptions::AllowBluetoothHFP,
            ),
        };
        let category = category.context("звуковой сеанс")?;
        session.setCategory_mode_options_error(category, mode, options).map_err(error)?;
        session.setActive_error(true).map_err(error)
    }
}
