//! Короткие звуки действий. Они рассчитываются на месте, поэтому файлов со звуками нет.

use std::f32::consts::TAU;

use crate::{FRAME, SAMPLE_RATE};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    /// Мы вошли в разговор и вышли из него.
    Join,
    Leave,
    /// То же о собеседнике.
    Come,
    Go,
    Mute,
    Unmute,
    Deafen,
    Undeafen,
    StreamOn,
    StreamOff,
    Message,
}

impl Cue {
    /// Ноты: частота, начало и громкость. Вход и включение звучат вверх, выход — вниз.
    fn notes(self) -> &'static [(f32, f32, f32)] {
        match self {
            Self::Join => &[(392.0, 0.0, 0.8), (587.3, 0.09, 1.0)],
            Self::Leave => &[(587.3, 0.0, 0.8), (392.0, 0.09, 1.0)],
            Self::Come => &[(523.3, 0.0, 0.6), (784.0, 0.07, 0.7)],
            Self::Go => &[(784.0, 0.0, 0.6), (523.3, 0.07, 0.7)],
            Self::Mute => &[(440.0, 0.0, 0.6), (349.2, 0.06, 0.6)],
            Self::Unmute => &[(349.2, 0.0, 0.6), (440.0, 0.06, 0.6)],
            Self::Deafen => &[(440.0, 0.0, 0.6), (349.2, 0.06, 0.6), (261.6, 0.12, 0.7)],
            Self::Undeafen => &[(261.6, 0.0, 0.6), (349.2, 0.06, 0.6), (440.0, 0.12, 0.7)],
            Self::StreamOn => &[(523.3, 0.0, 0.6), (659.3, 0.08, 0.6), (987.8, 0.16, 0.7)],
            Self::StreamOff => &[(987.8, 0.0, 0.6), (659.3, 0.08, 0.6), (523.3, 0.16, 0.7)],
            Self::Message => &[(880.0, 0.0, 0.7), (1174.7, 0.08, 0.9)],
        }
    }

    /// Моно, 48 кГц, целое число кадров.
    fn draw(self, volume: f32) -> Vec<f32> {
        const TAIL: f32 = 0.32;
        const LOUDEST: f32 = 0.22;
        let rate = SAMPLE_RATE as f32;
        let notes = self.notes();
        let last = notes.last().map_or(0.0, |(_, from, _)| *from);
        let length = (((last + TAIL) * rate) as usize).next_multiple_of(FRAME);
        let mut wave = vec![0.0; length];
        for (frequency, from, gain) in notes {
            let start = (from * rate) as usize;
            for (index, sample) in wave[start..].iter_mut().enumerate() {
                let time = index as f32 / rate;
                if time >= TAIL {
                    break;
                }
                // Мягкое начало и плавное затухание до нуля: резкий край щёлкает.
                let edge = (time / 0.006).min(1.0) * (-time * 13.0).exp() * (1.0 - time / TAIL);
                let turn = TAU * frequency * time;
                *sample += (turn.sin() + 0.25 * (turn * 2.0).sin()) * edge * gain;
            }
        }
        wave.iter_mut().for_each(|sample| *sample *= LOUDEST * volume);
        wave
    }
}

/// Звуки, которые сейчас играют.
#[derive(Default)]
pub(crate) struct Cues {
    playing: Vec<(Cue, Vec<f32>, usize)>,
}

impl Cues {
    /// Начинает звук и говорит, сколько секунд он длится.
    pub fn play(&mut self, cue: Cue, volume: f32) -> f32 {
        let wave = cue.draw(volume.clamp(0.0, 1.0));
        let seconds = wave.len() as f32 / SAMPLE_RATE as f32;
        // Десять сообщений разом — это один звук, а не хор.
        if self.playing.iter().all(|(known, ..)| *known != cue) {
            self.playing.push((cue, wave, 0));
        }
        seconds
    }

    pub fn clear(&mut self) {
        self.playing.clear();
    }

    /// Подмешивает следующие 10 мс к стерео.
    pub fn render(&mut self, stereo: &mut [f32; FRAME * 2]) {
        for (_, wave, at) in &mut self.playing {
            for (pair, sample) in stereo.as_chunks_mut::<2>().0.iter_mut().zip(&wave[*at..]) {
                pair.iter_mut().for_each(|side| *side = (*side + sample).clamp(-1.0, 1.0));
            }
            *at += FRAME;
        }
        self.playing.retain(|(_, wave, at)| *at < wave.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peak;

    const ALL: [Cue; 11] = [
        Cue::Join,
        Cue::Leave,
        Cue::Come,
        Cue::Go,
        Cue::Mute,
        Cue::Unmute,
        Cue::Deafen,
        Cue::Undeafen,
        Cue::StreamOn,
        Cue::StreamOff,
        Cue::Message,
    ];

    #[test]
    fn sounds_are_short_quiet_and_do_not_click() {
        for cue in ALL {
            let wave = cue.draw(1.0);
            assert!(wave.len() < SAMPLE_RATE as usize * 6 / 10, "{cue:?} слишком долгий");
            let loudest = peak(&wave);
            assert!((0.08..0.35).contains(&loudest), "{cue:?}: {loudest}");
            // Самый крутой перепад — у верхней ноты с обертоном; щелчок был бы круче.
            let jump = wave.windows(2).map(|two| (two[1] - two[0]).abs()).fold(0.0, f32::max);
            assert!(jump < 0.08, "{cue:?} щёлкает: {jump}");
            assert!(wave[0] == 0.0 && wave[wave.len() - 1].abs() < 1e-3, "{cue:?}: края");
            assert_eq!(peak(&cue.draw(0.0)), 0.0);
        }
    }

    #[test]
    fn sound_is_mixed_in_and_ends() {
        let mut cues = Cues::default();
        let frames = (cues.play(Cue::Message, 1.0) * 100.0).round() as usize;
        cues.play(Cue::Message, 1.0);
        assert_eq!(cues.playing.len(), 1, "повтор не звучит поверх");
        let mut loud = 0;
        for _ in 0..frames {
            let mut stereo = [0.9; FRAME * 2];
            cues.render(&mut stereo);
            assert!(peak(&stereo) <= 1.0);
            loud += usize::from(stereo.iter().any(|sample| (sample - 0.9).abs() > 0.01));
        }
        assert!(loud > frames / 3);
        assert!(cues.playing.is_empty());
        let mut stereo = [0.0; FRAME * 2];
        cues.render(&mut stereo);
        assert_eq!(peak(&stereo), 0.0);
    }
}
