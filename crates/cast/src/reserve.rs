//! Запас стрима, как на сайтах с видео. Пока сеть и компьютер справляются, его нет, и картинка идёт
//! без задержки. Начались рывки — показ немного отстаёт и рывки прячутся в этом отставании, а когда
//! всё успокоилось, отставание понемногу тает: чуть быстрее обычного, без прыжка.

use std::time::Duration;

use tokio::time::Instant;

/// Меньшего опоздания глаз не заметит.
const JERK: Duration = Duration::from_millis(150);
/// Одного такого рывка хватает; мелких нужно два за [`LATELY`].
const LONG: Duration = Duration::from_millis(700);
const LATELY: Duration = Duration::from_secs(15);
/// Всё, что опоздало почти вместе, — один рывок.
const TOGETHER: Duration = Duration::from_millis(500);
const LEAST: Duration = Duration::from_millis(500);
/// Больше ждать незачем: столько лежит на сервере, и дальше потерянное уже не попросить.
pub const MOST: Duration = Duration::from_secs(4);
/// Столько без рывков, и запас начинает таять.
const CALM: Duration = Duration::from_secs(20);
/// На сколько быстрее обычного идёт стрим, пока запас тает.
const FASTER: f64 = 0.05;
/// Самый быстрый путь помним столько: дороги меняются, и часы у людей идут по-разному.
const FLOOR: Duration = Duration::from_secs(30);

/// Наибольшее или наименьшее за последнее время: две половины, старая забывается целиком.
#[derive(Clone, Copy)]
struct Recent {
    since: Option<Instant>,
    now: Option<f64>,
    old: Option<f64>,
    choose: fn(f64, f64) -> f64,
}

impl Recent {
    fn new(choose: fn(f64, f64) -> f64) -> Self {
        Self { since: None, now: None, old: None, choose }
    }

    fn add(&mut self, value: f64, now: Instant, keep: Duration) -> f64 {
        if self.since.is_none_or(|since| now - since > keep / 2) {
            (self.old, self.now, self.since) = (self.now, None, Some(now));
        }
        let best = self.now.map_or(value, |best| (self.choose)(best, value));
        self.now = Some(best);
        self.old.map_or(best, |old| (self.choose)(old, best))
    }

    fn best(&self) -> Option<f64> {
        match (self.old, self.now) {
            (Some(old), Some(now)) => Some((self.choose)(old, now)),
            (old, now) => old.or(now),
        }
    }
}

/// Когда что показывать: у картинки и звука свои часы, а запас общий.
pub struct Reserve {
    start: Instant,
    hold: Duration,
    /// Опоздание самого быстрого пакета, в секундах.
    pictures: Recent,
    sounds: Recent,
    /// Самое большое опоздание за последнее время.
    worst: Recent,
    /// Прошлый кадр: когда пришёл и когда снят.
    last: Option<(Instant, f64)>,
    jerks: Vec<(Instant, Duration)>,
    shrunk: Instant,
}

impl Reserve {
    pub fn new(now: Instant) -> Self {
        Self {
            start: now,
            hold: Duration::ZERO,
            pictures: Recent::new(f64::min),
            sounds: Recent::new(f64::min),
            worst: Recent::new(f64::max),
            last: None,
            jerks: Vec::new(),
            shrunk: now,
        }
    }

    /// Счёт у стримера мог начаться заново; запас при этом остаётся.
    pub fn restart(&mut self) {
        (self.pictures, self.sounds) = (Recent::new(f64::min), Recent::new(f64::min));
        self.last = None;
    }

    pub fn hold(&self) -> Duration {
        self.hold
    }

    /// Кадр собран; `stamp` — когда его сняли, в миллисекундах по часам стримера. Отвечает, когда
    /// его показать.
    pub fn picture(&mut self, stamp: i64, now: Instant) -> Instant {
        let (at, stamp) = ((now - self.start).as_secs_f64(), stamp as f64 / 1000.0);
        // Часы стримера перевели, или он начал заново.
        if self.last.is_some_and(|(_, last)| !(-1.0..30.0).contains(&(stamp - last))) {
            (self.pictures, self.last) = (Recent::new(f64::min), None);
        }
        let floor = self.pictures.add(at - stamp, now, FLOOR);
        let late = seconds(at - stamp - floor);
        self.worst.add(late.as_secs_f64(), now, CALM);
        // Рывок — это когда кадр задержался против прошлого, а не когда разошлись часы.
        let sudden = self.last.replace((now, stamp)).is_some_and(|(before, last)| {
            (now - before).as_secs_f64() - (stamp - last) > JERK.as_secs_f64() / 2.0
        });
        if sudden && late > self.hold + JERK {
            self.jerk(late, now);
        }
        now + (self.hold.saturating_sub(late))
    }

    /// Когда играть звук с этим временем; `came` — когда он пришёл.
    pub fn sound(&mut self, stamp: f64, came: Instant) -> Instant {
        let at = (came - self.start).as_secs_f64();
        let floor = self.sounds.add(at - stamp, came, FLOOR);
        // Стример молчал или часы разошлись: отсчёт заново, иначе ждали бы не того.
        if at - stamp - floor > MOST.as_secs_f64() {
            self.sounds = Recent::new(f64::min);
            return came + self.hold;
        }
        came + self.hold.saturating_sub(seconds(at - stamp - floor))
    }

    /// То же для звука, который ещё не пришёл.
    pub fn sound_due(&self, stamp: f64) -> Option<Instant> {
        let floor = self.sounds.best()?;
        Some(self.start + seconds(stamp + floor) + self.hold)
    }

    /// Показ сорвался на `late`: кадры не дошли или не успел сам компьютер.
    pub fn jerk(&mut self, late: Duration, now: Instant) {
        self.worst.add(late.as_secs_f64(), now, CALM);
        match self.jerks.last_mut() {
            Some((at, worst)) if now - *at < TOGETHER => *worst = late.max(*worst),
            _ => self.jerks.push((now, late)),
        }
        self.jerks.retain(|(at, _)| now - *at < LATELY);
        let worst = self.jerks.iter().map(|(_, late)| *late).max().unwrap_or_default();
        if worst < LONG && self.jerks.len() < 2 {
            return;
        }
        let want = enough(worst);
        if want > self.hold {
            tracing::info!("стрим: рывки по {worst:?}, запас теперь {want:?}");
            self.hold = want;
        }
        self.shrunk = now;
    }

    /// Рывков давно нет — запас понемногу тает.
    pub fn calm(&mut self, now: Instant) {
        let quiet = self.jerks.last().is_none_or(|(at, _)| now - *at > CALM);
        let step = (now - self.shrunk).mul_f64(FASTER);
        self.shrunk = now;
        if self.hold.is_zero() || !quiet {
            return;
        }
        let worst = seconds(self.worst.best().unwrap_or_default());
        let need = if worst < JERK { Duration::ZERO } else { enough(worst) };
        if need < self.hold {
            self.hold = self.hold.saturating_sub(step).max(need);
        }
    }
}

fn enough(worst: Duration) -> Duration {
    (worst.mul_f64(1.3) + Duration::from_millis(200)).clamp(LEAST, MOST)
}

fn seconds(value: f64) -> Duration {
    Duration::try_from_secs_f64(value).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Кадры каждые 20 мс; отвечает, насколько позже прихода показать каждый.
    struct Stream {
        reserve: Reserve,
        start: Instant,
        number: u32,
    }

    impl Stream {
        fn new() -> Self {
            let start = Instant::now();
            Self { reserve: Reserve::new(start), start, number: 0 }
        }

        fn go(&mut self, seconds: u32, late: impl Fn(u32) -> u64) -> Vec<Duration> {
            let mut waits = Vec::new();
            for _ in 0..seconds * 50 {
                let stamp = u64::from(self.number) * 20;
                let came = self.start + Duration::from_millis(stamp + 30 + late(self.number));
                self.reserve.calm(came);
                // Часы у стримера свои.
                waits.push(self.reserve.picture(stamp as i64 + 1_700_000_000_000, came) - came);
                self.number += 1;
            }
            waits
        }
    }

    #[test]
    fn good_network_has_no_delay() {
        let mut stream = Stream::new();
        let waits = stream.go(60, |number| u64::from(number % 7) * 10);
        assert!(waits.iter().all(Duration::is_zero));
        // Один мелкий рывок ничего не меняет.
        let waits = stream.go(30, |number| if number == 3100 { 300 } else { 0 });
        assert!(waits.iter().all(Duration::is_zero));
    }

    #[test]
    fn jerks_grow_the_reserve_and_calm_melts_it() {
        let mut stream = Stream::new();
        stream.go(10, |_| 0);
        // Каждые две секунды всё встаёт на 400 мс, а потом приходит разом.
        let jerky = |number: u32| 400u64.saturating_sub(u64::from(number % 100) * 20);
        stream.go(6, jerky);
        let hold = stream.reserve.hold();
        assert!(hold > Duration::from_millis(600) && hold < Duration::from_millis(900), "{hold:?}");
        // Теперь ни один кадр не опаздывает.
        let waits = stream.go(20, jerky);
        assert!(waits.iter().all(|wait| *wait > Duration::from_millis(200)));
        // Пока сеть дёргается, запас нужен; успокоилась — его не остаётся.
        stream.go(15, |_| 0);
        assert!(stream.reserve.hold() > Duration::from_millis(400));
        stream.go(45, |_| 0);
        assert_eq!(stream.reserve.hold(), Duration::ZERO);
    }

    #[test]
    fn long_silence_is_enough_and_the_reserve_has_a_limit() {
        let mut stream = Stream::new();
        stream.go(5, |_| 0);
        stream.go(2, |number| if number < 260 { u64::from(260 - number) * 100 } else { 0 });
        let hold = stream.reserve.hold();
        assert!(hold > Duration::from_secs(1) && hold <= MOST, "{hold:?}");
        stream.reserve.jerk(Duration::from_secs(30), stream.start + Duration::from_secs(9));
        assert_eq!(stream.reserve.hold(), MOST);
    }

    #[test]
    fn clocks_that_drift_apart_are_not_jerks() {
        let mut stream = Stream::new();
        // Часы стримера спешат на десятую долю: опоздание растёт, но плавно.
        let waits = stream.go(60, |number| u64::from(number) * 2);
        assert!(waits.iter().all(Duration::is_zero) && stream.reserve.hold().is_zero());
    }

    #[test]
    fn sound_keeps_up_with_the_picture() {
        let mut stream = Stream::new();
        stream.go(5, |_| 0);
        stream.reserve.jerk(Duration::from_secs(1), stream.start + Duration::from_secs(5));
        let hold = stream.reserve.hold();
        let came = stream.start + Duration::from_secs(5);
        for number in 0..100u32 {
            let stamp = f64::from(number) * 0.02;
            let came = came + Duration::from_secs_f64(stamp);
            assert_eq!(
                stream.reserve.sound(stamp, came).duration_since(came).as_millis(),
                hold.as_millis()
            );
        }
        // Стример помолчал: звук не должен ни ждать, ни торопиться.
        let later = came + Duration::from_secs(20);
        assert_eq!(stream.reserve.sound(2.0, later), later + hold);
        assert_eq!(
            stream.reserve.sound(2.02, later + Duration::from_millis(20)),
            later + hold + Duration::from_millis(20)
        );
    }
}
