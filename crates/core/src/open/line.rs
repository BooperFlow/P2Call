//! Порядок и повторы сигналов одного друга.
//!
//! Сигнал идёт сразу через несколько узлов и локальную сеть, поэтому приходит не раз и не всегда
//! по очереди. А узел может и нарочно повторить старое.

use std::collections::BTreeMap;
use std::net::SocketAddr;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::time::Instant;

/// Сигнал старше этого — повтор чужой записи.
pub(super) const STALE: i64 = 15 * 60 * 1000;
const MAX_HELD: usize = 64;
/// Столько сигналов подряд и столько в секунду принимаем от одного друга.
const BURST: f64 = 150.0;
const RATE: f64 = 20.0;

/// Что запечатано в сигнале.
#[derive(Serialize, Deserialize)]
pub(super) struct Note {
    /// Запуск приложения, от которого идёт счёт.
    pub run: String,
    pub n: u64,
    pub at: i64,
    pub body: Value,
}

struct Theirs {
    run: String,
    /// Самое позднее время, которое мы видели.
    newest: i64,
    next: u64,
    held: BTreeMap<u64, Value>,
}

pub(super) struct Line {
    sent: u64,
    theirs: Option<Theirs>,
    /// Где друг в локальной сети.
    pub address: Option<(SocketAddr, Instant)>,
    credit: f64,
    counted: Instant,
}

impl Default for Line {
    fn default() -> Self {
        Self { sent: 0, theirs: None, address: None, credit: BURST, counted: Instant::now() }
    }
}

impl Line {
    pub fn number(&mut self) -> u64 {
        self.sent += 1;
        self.sent
    }

    /// Принимает сигнал и отдаёт те, чей черёд настал.
    pub fn accept(&mut self, note: Note, now: i64) -> Vec<Value> {
        if (now - note.at).abs() > STALE {
            return Vec::new();
        }
        let theirs = match &mut self.theirs {
            Some(theirs) if theirs.run == note.run => theirs,
            // Прошлые запуски кончились: всё, что было до нынешнего, — повтор.
            Some(theirs) if note.at <= theirs.newest => return Vec::new(),
            other => other.insert(Theirs {
                run: note.run,
                newest: note.at,
                next: note.n,
                held: BTreeMap::new(),
            }),
        };
        if note.n < theirs.next || theirs.held.contains_key(&note.n) {
            return Vec::new();
        }
        self.credit = (self.credit + self.counted.elapsed().as_secs_f64() * RATE).min(BURST);
        self.counted = Instant::now();
        if self.credit < 1.0 || theirs.held.len() >= MAX_HELD {
            return Vec::new();
        }
        self.credit -= 1.0;
        theirs.newest = theirs.newest.max(note.at);
        theirs.held.insert(note.n, note.body);
        let mut ready = Vec::new();
        while let Some(body) = theirs.held.remove(&theirs.next) {
            ready.push(body);
            theirs.next += 1;
        }
        ready
    }

    /// Ждут ли сигналы тех, что должны были прийти раньше.
    pub fn is_waiting(&self) -> bool {
        self.theirs.as_ref().is_some_and(|theirs| !theirs.held.is_empty())
    }

    /// Пропавшее уже не придёт: отдаёт остальное как есть.
    pub fn flush(&mut self) -> Vec<Value> {
        let Some(theirs) = &mut self.theirs else { return Vec::new() };
        if let Some(last) = theirs.held.keys().next_back() {
            theirs.next = last + 1;
        }
        std::mem::take(&mut theirs.held).into_values().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(run: &str, n: u64, at: i64) -> Note {
        Note { run: run.into(), n, at, body: n.into() }
    }

    #[test]
    fn signals_come_in_order_and_once() {
        let mut line = Line::default();
        let at = 100 * STALE;
        assert_eq!(line.accept(note("a", 3, at), at), [3]);
        assert!(line.accept(note("a", 5, at + 2), at).is_empty() && line.is_waiting());
        assert!(line.accept(note("a", 3, at), at).is_empty(), "повтор");
        assert_eq!(line.accept(note("a", 4, at + 1), at), [4, 5]);
        assert!(!line.is_waiting());
        // Шестой потерялся.
        assert!(line.accept(note("a", 7, at + 3), at).is_empty());
        assert_eq!(line.flush(), [7]);
        assert!(line.accept(note("a", 6, at + 3), at).is_empty(), "опоздал");
        assert_eq!(line.accept(note("a", 8, at + 4), at), [8]);
    }

    #[test]
    fn old_records_are_not_accepted() {
        let mut line = Line::default();
        let at = 100 * STALE;
        assert!(line.accept(note("a", 1, at - STALE - 1), at).is_empty(), "просрочен");
        assert!(line.accept(note("a", 1, at + STALE + 1), at).is_empty(), "из будущего");
        assert_eq!(line.accept(note("a", 1, at), at), [1]);
        // Друг перезапустил приложение, а узел повторил сигналы прошлого запуска.
        assert_eq!(line.accept(note("b", 1, at + 5), at), [1]);
        assert!(line.accept(note("a", 2, at + 1), at).is_empty());
        assert_eq!(line.accept(note("b", 2, at + 6), at), [2]);
    }

    #[test]
    fn a_flood_is_cut_off() {
        let mut line = Line::default();
        let at = 100 * STALE;
        let got: usize = (0..10_000).map(|n| line.accept(note("a", n, at), at).len()).sum();
        assert!((100..300).contains(&got), "{got}");
    }
}
