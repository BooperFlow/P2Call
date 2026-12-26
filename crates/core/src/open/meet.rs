//! Знакомство двоих: рукопожатие, показ имён и согласие обеих сторон.
//!
//! Здесь только порядок действий, без сети. Всё, что отправлено, повторяется, пока другая сторона
//! не ответит: узлы и локальная сеть доставку не обещают.

use std::time::Duration;

use anyhow::{Result, bail};
use p2c_crypto::{Channel, Identity, Meeting, PublicKey, Secret};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use super::{clean_name, friend_nodes};

/// Сколько действует ссылка и сколько ждать решения.
pub(super) const LIVES: Duration = Duration::from_secs(600);
/// Соседи рядом, и ждать друг друга долго им незачем.
pub(super) const NEAR_LIVES: Duration = Duration::from_secs(120);
const FIRST_PAUSE: Duration = Duration::from_secs(2);
const LAST_PAUSE: Duration = Duration::from_secs(10);

/// Как человек представляется.
#[derive(Clone, Serialize, Deserialize)]
struct Card {
    name: String,
    nodes: Vec<String>,
    /// Общий секрет двоих придумывает тот, к кому пришли.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pair: Option<String>,
}

pub(super) struct Newcomer {
    pub key: PublicKey,
    pub name: String,
    pub nodes: Vec<String>,
}

enum Stage {
    Shaking(Box<Meeting>),
    Talking(Channel),
}

/// Чем закончилась очередная весть.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Turn {
    Nothing,
    /// Познакомились: пора спросить человека или показать, кто это.
    Met,
    /// Согласны обе стороны.
    Friends,
    Refused,
}

pub(super) struct Meet {
    /// Секрет из ссылки; пусто — «Рядом».
    link: Option<Secret>,
    first: bool,
    own: (String, Vec<String>),
    stage: Option<Stage>,
    /// Первая весть, на которую мы ответили: на другую ту же ссылку уже не потратить.
    answered: Option<Vec<u8>>,
    /// Что повторять, пока не ответят.
    out: Vec<Vec<u8>>,
    again: Instant,
    pause: Duration,
    pub expires: Instant,
    pub peer: Option<Newcomer>,
    pub pair: Option<Secret>,
    pub mine: Option<bool>,
    theirs: Option<bool>,
}

mod kind {
    pub const FIRST: u8 = 1;
    pub const SECOND: u8 = 2;
    pub const THIRD: u8 = 3;
    pub const VERDICT: u8 = 4;
}

fn pack(kind: u8, data: &[u8]) -> Vec<u8> {
    [&[kind], data].concat()
}

impl Meet {
    pub fn new(
        identity: &Identity,
        link: Option<Secret>,
        first: bool,
        own: (String, Vec<String>),
    ) -> Result<Self> {
        let mut meeting = identity.meet(link.as_ref(), first)?;
        let now = Instant::now();
        let out = if first { vec![pack(kind::FIRST, &meeting.write(b"")?)] } else { Vec::new() };
        Ok(Self {
            expires: now + if link.is_some() { LIVES } else { NEAR_LIVES },
            link,
            first,
            own,
            stage: Some(Stage::Shaking(Box::new(meeting))),
            answered: None,
            out,
            again: now,
            pause: FIRST_PAUSE,
            peer: None,
            pair: None,
            mine: None,
            theirs: None,
        })
    }

    /// По ссылке ещё никто не пришёл.
    pub fn is_unused(&self) -> bool {
        !self.first && self.answered.is_none()
    }

    /// Мы пришли к другому, а не он к нам.
    pub fn is_first(&self) -> bool {
        self.first
    }

    pub fn is_near(&self) -> bool {
        self.link.is_none()
    }

    fn say(&mut self, out: Vec<Vec<u8>>) {
        self.out = out;
        self.again = Instant::now();
        self.pause = FIRST_PAUSE;
    }

    /// Что пора отправить и когда зайти снова.
    pub fn due(&mut self) -> (Vec<Vec<u8>>, Instant) {
        if self.out.is_empty() {
            return (Vec::new(), self.expires);
        }
        let now = Instant::now();
        if self.again > now {
            return (Vec::new(), self.again);
        }
        self.again = now + self.pause;
        self.pause = (self.pause * 3 / 2).min(LAST_PAUSE);
        (self.out.clone(), self.again)
    }

    pub fn hear(&mut self, identity: &Identity, message: &[u8]) -> Result<Turn> {
        let Some((&kind, data)) = message.split_first() else { return Ok(Turn::Nothing) };
        match (kind, self.first) {
            (kind::FIRST, false) => self.first_word(identity, data),
            (kind::SECOND, true) => self.second_word(data),
            (kind::THIRD, false) => self.third_word(data),
            (kind::VERDICT, _) => self.verdict(data),
            _ => Ok(Turn::Nothing),
        }
    }

    fn first_word(&mut self, identity: &Identity, data: &[u8]) -> Result<Turn> {
        if let Some(answered) = &self.answered {
            // Наш ответ потерялся — повторим; а на чужую весть ссылка уже не сработает.
            if answered == data {
                self.again = Instant::now();
            }
            return Ok(Turn::Nothing);
        }
        let Some(Stage::Shaking(meeting)) = &mut self.stage else { return Ok(Turn::Nothing) };
        if let Err(error) = meeting.read(data) {
            self.stage = Some(Stage::Shaking(Box::new(identity.meet(self.link.as_ref(), false)?)));
            return Err(error);
        }
        let pair = Secret::generate()?;
        let card = Card {
            name: self.own.0.clone(),
            nodes: self.own.1.clone(),
            pair: Some(pair.to_text()),
        };
        let answer = meeting.write(&serde_json::to_vec(&card)?)?;
        self.pair = Some(pair);
        self.answered = Some(data.to_vec());
        self.say(vec![pack(kind::SECOND, &answer)]);
        Ok(Turn::Nothing)
    }

    fn second_word(&mut self, data: &[u8]) -> Result<Turn> {
        let Some(Stage::Shaking(meeting)) = &mut self.stage else { return Ok(Turn::Nothing) };
        let mut card: Card = serde_json::from_slice(&meeting.read(data)?)?;
        let Some(pair) = card.pair.take() else {
            bail!("знакомство без общего секрета")
        };
        let pair = Secret::parse(&pair)?;
        let own = Card { name: self.own.0.clone(), nodes: self.own.1.clone(), pair: None };
        let third = pack(kind::THIRD, &meeting.write(&serde_json::to_vec(&own)?)?);
        self.pair = Some(pair);
        self.meet(card)?;
        self.say(vec![third]);
        // Спрашивают и того, кто пришёл по ссылке: перехватив её, чужой мог ответить вместо друга.
        Ok(Turn::Met)
    }

    fn third_word(&mut self, data: &[u8]) -> Result<Turn> {
        let Some(Stage::Shaking(meeting)) = &mut self.stage else { return Ok(Turn::Nothing) };
        if self.answered.is_none() {
            return Ok(Turn::Nothing);
        }
        let card = serde_json::from_slice(&meeting.read(data)?)?;
        self.meet(card)?;
        self.say(Vec::new());
        Ok(Turn::Met)
    }

    /// Рукопожатие окончено: ключ собеседника теперь известен и подтверждён.
    fn meet(&mut self, card: Card) -> Result<()> {
        let Some(Stage::Shaking(meeting)) = self.stage.take() else { bail!("не вовремя") };
        let (key, channel) = meeting.finish()?;
        self.stage = Some(Stage::Talking(channel));
        let (name, nodes) = (clean_name(&card.name), friend_nodes(card.nodes));
        self.peer = Some(Newcomer { key, name, nodes });
        // Решать человек может не сразу.
        self.expires = Instant::now() + if self.is_near() { NEAR_LIVES } else { LIVES };
        Ok(())
    }

    fn verdict(&mut self, data: &[u8]) -> Result<Turn> {
        if self.theirs.is_some() {
            return Ok(Turn::Nothing);
        }
        let Some(Stage::Talking(channel)) = &mut self.stage else { return Ok(Turn::Nothing) };
        let yes = channel.open(data)? == b"yes";
        self.theirs = Some(yes);
        Ok(match (self.mine, yes) {
            (_, false) => Turn::Refused,
            (Some(true), true) => Turn::Friends,
            _ => Turn::Nothing,
        })
    }

    /// Решение этой стороны; второй раз его не меняют.
    pub fn decide(&mut self, yes: bool) -> Result<Turn> {
        let Some(Stage::Talking(channel)) = &mut self.stage else {
            bail!("Ещё не познакомились")
        };
        if self.mine.is_some() {
            return Ok(Turn::Nothing);
        }
        let word: &[u8] = if yes { b"yes" } else { b"no" };
        let sealed = pack(kind::VERDICT, &channel.seal(word)?);
        self.mine = Some(yes);
        // Третью весть повторяем вместе с решением: могла потеряться и она.
        let mut out = if self.first { std::mem::take(&mut self.out) } else { Vec::new() };
        out.push(sealed);
        self.say(out);
        Ok(match (yes, self.theirs) {
            (false, _) => Turn::Refused,
            (true, Some(true)) => Turn::Friends,
            _ => Turn::Nothing,
        })
    }

    /// Обе стороны согласны.
    pub fn is_done(&self) -> bool {
        self.mine == Some(true) && self.theirs == Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Side {
        identity: Identity,
        meet: Meet,
    }

    impl Side {
        fn new(link: Option<&Secret>, first: bool, name: &str) -> Self {
            let identity = Identity::generate().unwrap();
            let own = (name.to_owned(), vec!["wss://relay.example".to_owned()]);
            let meet = Meet::new(&identity, link.cloned(), first, own).unwrap();
            Self { identity, meet }
        }

        fn out(&mut self) -> Vec<Vec<u8>> {
            self.meet.out.clone()
        }

        fn hear(&mut self, words: Vec<Vec<u8>>) -> Vec<Turn> {
            words
                .iter()
                .map(|word| self.meet.hear(&self.identity, word).unwrap_or(Turn::Nothing))
                .collect()
        }
    }

    #[test]
    fn link_works_once_and_only_with_consent() {
        let link = Secret::generate().unwrap();
        let mut host = Side::new(Some(&link), false, "Анна");
        let mut guest = Side::new(Some(&link), true, "Борис");
        let mut late = Side::new(Some(&link), true, "Вор");
        let mut stranger = Side::new(Some(&Secret::generate().unwrap()), true, "Чужой");

        host.hear(stranger.out());
        assert!(host.meet.is_unused(), "без ссылки её не потратить");
        host.hear(guest.out());
        assert!(!host.meet.is_unused());
        let answer = host.out();
        // Вторым по той же ссылке не войти.
        host.hear(late.out());
        assert_eq!(late.hear(host.out()), [Turn::Nothing]);
        assert_eq!(host.out(), answer);

        assert_eq!(guest.hear(host.out()), [Turn::Met]);
        assert_eq!(guest.meet.peer.as_ref().unwrap().name, "Анна");
        // Весть дошла дважды.
        let words = guest.out();
        assert_eq!(host.hear(words.clone()), [Turn::Met]);
        assert_eq!(host.hear(words), [Turn::Nothing]);
        assert_eq!(host.meet.peer.as_ref().unwrap().name, "Борис");
        assert!(host.meet.peer.as_ref().unwrap().key == guest.identity.public);
        assert!(!host.meet.is_done(), "без согласия хозяина не добавляют");
        assert_eq!(host.meet.decide(true).unwrap(), Turn::Nothing);
        assert_eq!(guest.hear(host.out()), [Turn::Nothing]);
        assert!(!guest.meet.is_done(), "и без согласия гостя тоже");
        assert_eq!(guest.meet.decide(true).unwrap(), Turn::Friends);
        assert!(host.hear(guest.out()).contains(&Turn::Friends));
        assert!(host.meet.pair == guest.meet.pair && host.meet.pair.is_some());
    }

    #[test]
    fn neighbours_both_have_to_agree() {
        for (one, two) in [(true, true), (true, false), (false, true)] {
            let mut guest = Side::new(None, true, "Анна");
            let mut host = Side::new(None, false, "Борис");
            host.hear(guest.out());
            guest.hear(host.out());
            assert!(guest.meet.mine.is_none(), "рядом спрашивают обоих");
            // Первый решил раньше, чем второй узнал, кто это.
            guest.meet.decide(one).unwrap();
            host.hear(guest.out());
            if one {
                host.meet.decide(two).unwrap();
                guest.hear(host.out());
            }
            let friends = one && two;
            assert_eq!((guest.meet.is_done(), host.meet.is_done()), (friends, friends));
        }
    }
}
