//! Automatik: Zeigt ein Monitor nicht den PC-Eingang, wird er in Windows
//! abgeschaltet, sonst aktiviert.
//!
//! Hier steht nur die Entscheidung, wann die Regel greift. Lesen und Schalten
//! übernimmt `app_core`.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// Abstand zwischen zwei Abfragen.
pub const POLL_INTERVAL: Duration = Duration::from_secs(2);
/// So viele gleiche Messungen nacheinander braucht ein Wechsel.
const CONFIRMATIONS: u32 = 2;
/// Eine längere Lücke zwischen zwei Abfragen heißt, dass der PC geschlafen hat.
const WAKE_GAP: Duration = Duration::from_secs(15);
/// So oft wird eine fehlgeschlagene Änderung insgesamt versucht.
const MAX_ATTEMPTS: u32 = 3;
/// So viele Abfragen fallen nach dem Einschalten der Bildschirme aus, damit die
/// Monitore erst wieder richtig antworten.
const SETTLE_POLLS: u32 = 3;
/// So oft darf die Automatik einen Monitor nach einem Ereignis höchstens über
/// DDC/CI fragen. Jede Abfrage kann sein Menü schließen, deshalb nie dauerhaft.
const DDC_READS: u32 = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// EDID-Kennung des Monitors.
    pub monitor: String,
    pub pc_input: u8,
}

#[derive(Debug)]
struct Track {
    /// Eingang, für den die Regel zuletzt angewendet wurde.
    handled: Option<u8>,
    candidate: Option<u8>,
    seen: u32,
    attempts: u32,
    /// Noch erlaubte Abfragen über DDC/CI.
    ddc_reads: u32,
}

impl Default for Track {
    fn default() -> Self {
        Self {
            handled: None,
            candidate: None,
            seen: 0,
            attempts: 0,
            ddc_reads: DDC_READS,
        }
    }
}

pub struct Automation {
    entries: Mutex<Vec<(Rule, Track)>>,
    last_poll: Mutex<Option<SystemTime>>,
    paused: AtomicBool,
    stopped: AtomicBool,
    /// Windows hat die Bildschirme ausgeschaltet.
    displays_off: AtomicBool,
    settle_polls: AtomicU32,
}

impl Automation {
    pub fn new(rules: Vec<Rule>) -> Self {
        let entries = rules.into_iter().map(|r| (r, Track::default())).collect();
        Self {
            entries: Mutex::new(entries),
            last_poll: Mutex::new(None),
            paused: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            displays_off: AtomicBool::new(false),
            settle_polls: AtomicU32::new(0),
        }
    }

    pub fn rules(&self) -> Vec<Rule> {
        self.lock().iter().map(|(rule, _)| rule.clone()).collect()
    }

    pub fn rule_for(&self, monitor: &str) -> Option<Rule> {
        self.rules().into_iter().find(|r| r.monitor == monitor)
    }

    /// Übernimmt geänderte Regeln. Neue und geänderte greifen nach den nächsten
    /// Abfragen, unveränderte behalten ihren Stand.
    pub fn set_rules(&self, rules: Vec<Rule>) {
        let mut entries = self.lock();
        let mut old = std::mem::take(&mut *entries);
        *entries = rules
            .into_iter()
            .map(|rule| match old.iter().position(|(r, _)| *r == rule) {
                Some(index) => old.swap_remove(index),
                None => (rule, Track::default()),
            })
            .collect();
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    /// Wirkt sofort. Beim Fortsetzen wird die Regel neu angewendet.
    pub fn set_paused(&self, paused: bool) {
        if !paused {
            self.forget();
        }
        self.paused.store(paused, Ordering::SeqCst);
    }

    /// Beim Beenden, damit nichts mehr abgeschaltet wird.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    /// Nach einem abgebrochenen Beenden, z. B. wenn ein Update fehlschlägt.
    pub fn resume(&self) {
        self.forget();
        self.stopped.store(false, Ordering::SeqCst);
    }

    pub fn is_running(&self) -> bool {
        !self.is_paused() && !self.stopped.load(Ordering::SeqCst)
    }

    /// Solange die Bildschirme aus sind, wird kein Monitor gefragt: Das könnte
    /// ihn wecken, und im Standby gemeldete Eingänge sind nicht verlässlich.
    pub fn set_displays_off(&self, off: bool) {
        if off {
            self.check_now();
            self.settle_polls.store(SETTLE_POLLS, Ordering::SeqCst);
        }
        self.displays_off.store(off, Ordering::SeqCst);
    }

    pub fn displays_off(&self) -> bool {
        self.displays_off.load(Ordering::SeqCst)
    }

    /// Vor jeder Abfrage. Liefert `false`, wenn sie wegen des Standbys der
    /// Monitore ausfällt. Was die Regel schon erledigt hat, bleibt dabei gemerkt.
    pub fn displays_ready(&self) -> bool {
        let settled = !self.displays_off()
            && self
                .settle_polls
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_err();
        if !settled {
            // Messungen von vor dem Standby zählen nicht mehr mit.
            for (_, track) in self.lock().iter_mut() {
                track.candidate = None;
            }
        }
        settled
    }

    /// Liest den Eingang auch bei Monitoren ohne USB wieder, bis er feststeht.
    /// Was die Regel schon erledigt hat, bleibt dabei gemerkt.
    pub fn check_now(&self) {
        for (_, track) in self.lock().iter_mut() {
            track.candidate = None;
            track.ddc_reads = DDC_READS;
        }
    }

    /// Verbraucht eine Abfrage über DDC/CI. `false`, wenn keine mehr erlaubt ist.
    pub fn take_ddc_read(&self, monitor: &str) -> bool {
        let mut entries = self.lock();
        let Some((_, track)) = entries.iter_mut().find(|(r, _)| r.monitor == monitor) else {
            return false;
        };
        let allowed = track.ddc_reads > 0;
        track.ddc_reads = track.ddc_reads.saturating_sub(1);
        allowed
    }

    /// Vor jeder Abfrage. Nach dem Aufwachen gilt der alte Stand nicht mehr.
    pub fn begin_poll(&self, now: SystemTime) {
        let mut last = self.last_poll.lock().unwrap_or_else(|p| p.into_inner());
        let woke = last.is_some_and(|l| now.duration_since(l).is_ok_and(|gap| gap > WAKE_GAP));
        *last = Some(now);
        if woke {
            self.forget();
        }
    }

    /// Nimmt eine Messung auf. Liefert `Some(aktiv)`, wenn die Regel jetzt greift.
    pub fn measured(&self, monitor: &str, input: u8) -> Option<bool> {
        let mut entries = self.lock();
        let (rule, track) = entries.iter_mut().find(|(r, _)| r.monitor == monitor)?;
        if track.candidate == Some(input) {
            track.seen += 1;
        } else {
            track.candidate = Some(input);
            track.seen = 1;
            track.attempts = 0;
        }
        if track.seen < CONFIRMATIONS {
            return None;
        }
        if track.handled == Some(input) {
            track.ddc_reads = 0;
            return None;
        }
        Some(input == rule.pc_input)
    }

    /// Meldet, ob die Änderung geklappt hat. Fehler werden begrenzt wiederholt.
    pub fn applied(&self, monitor: &str, input: u8, success: bool) {
        let mut entries = self.lock();
        let Some((_, track)) = entries.iter_mut().find(|(r, _)| r.monitor == monitor) else {
            return;
        };
        track.candidate = Some(input);
        track.seen = track.seen.max(CONFIRMATIONS);
        track.attempts += 1;
        if success || track.attempts >= MAX_ATTEMPTS {
            track.handled = Some(input);
            track.attempts = 0;
            track.ddc_reads = 0;
        } else {
            track.ddc_reads = DDC_READS;
        }
    }

    fn forget(&self) {
        for (_, track) in self.lock().iter_mut() {
            *track = Track::default();
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<(Rule, Track)>> {
        self.entries.lock().unwrap_or_else(|p| p.into_inner())
    }
}
