//! Чем сжимать стрим, когда человек оставил выбор приложению: видеокартой или процессором.
//!
//! Начинаем с видеокарты. Слабая не успевает за несколькими зрителями: ей видео сжимают для
//! каждого заново, а процессор делает это один на всех. Если кадры отстают, пробуем процессор и
//! возвращаемся, если вышло хуже. За стрим пробуем один раз, чтобы не дёргать картинку.

use std::time::{Duration, Instant};

use p2c_calls::Sending;

/// Сколько видеокарта должна не успевать: первые секунды после старта не в счёт.
const SLOW: Duration = Duration::from_secs(12);
/// Когда судить о процессоре: старые отчёты уже забыты, а скорость сети подобрана заново.
const TRIAL: Duration = Duration::from_secs(18);
/// Доля нужных кадров, ниже которой стрим отстаёт.
const ENOUGH: f32 = 0.8;
/// Если экран почти не меняется, о скорости судить не по чему.
const FEW: f32 = 15.0;

#[derive(Default)]
pub(super) enum Gear {
    #[default]
    Card,
    Slow(Instant),
    Trial {
        since: Instant,
        card: f32,
    },
    Settled,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Turn {
    Processor,
    Card,
}

impl Gear {
    /// `wanted` — сколько кадров в секунду отдаёт сам экран.
    pub(super) fn look(
        &mut self,
        now: Instant,
        sending: Option<&Sending>,
        wanted: f32,
    ) -> Option<Turn> {
        let sending = sending.filter(|_| wanted >= FEW)?;
        match *self {
            Self::Card | Self::Slow(_) if !sending.hardware || sending.fps >= wanted * ENOUGH => {
                *self = Self::Card;
                None
            }
            Self::Card => {
                *self = Self::Slow(now);
                None
            }
            Self::Slow(since) if now - since >= SLOW => {
                *self = Self::Trial { since: now, card: sending.fps };
                Some(Turn::Processor)
            }
            Self::Trial { since, card } if now - since >= TRIAL => {
                *self = Self::Settled;
                (sending.fps < card).then_some(Turn::Card)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(card: f32, processor: f32) -> Vec<Turn> {
        let (start, mut gear, mut hardware) = (Instant::now(), Gear::default(), true);
        let mut turns = Vec::new();
        for second in 0..120 {
            let fps = if hardware { card } else { processor };
            let report = Sending { width: 1920, height: 1080, fps, hardware };
            let now = start + Duration::from_secs(second);
            if let Some(turn) = gear.look(now, Some(&report), 60.0) {
                hardware = turn == Turn::Card;
                turns.push(turn);
            }
        }
        turns
    }

    #[test]
    fn processor_gets_one_chance_when_the_card_is_slow() {
        assert_eq!(run(58.0, 30.0), []);
        assert_eq!(run(25.0, 59.0), [Turn::Processor]);
        assert_eq!(run(25.0, 12.0), [Turn::Processor, Turn::Card]);
    }

    #[test]
    fn still_screen_says_nothing_about_speed() {
        let (mut gear, start) = (Gear::default(), Instant::now());
        let report = Sending { width: 1920, height: 1080, fps: 4.0, hardware: true };
        for second in 0..60 {
            let now = start + Duration::from_secs(second);
            assert_eq!(gear.look(now, Some(&report), 4.0), None);
            assert_eq!(gear.look(now, None, 60.0), None);
        }
    }
}
