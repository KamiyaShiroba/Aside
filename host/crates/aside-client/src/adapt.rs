//! Bitrate adaptation (design §7.4, M4.3). The tablet sees what arrives, so it decides; the
//! PC's running encoder takes the new bitrate (`stream` with only `bitrateKbps`).
//!
//! Signals, once a second:
//! - loss: shards FEC had to rebuild, and frames lost outright;
//! - delay: round trip of pings answered through the video socket, above the lowest seen in the
//!   last 30 s. A link that can't keep up queues before it drops (USB 2.0 at 150 Mbps queued
//!   300 ms with no loss), so this catches it first.
//!
//! Two bad seconds out of three lower the bitrate to 70 % (or below what actually arrived).
//! It goes back up 25 % at a time after `up_wait` without trouble; a step up that brings
//! trouble back doubles `up_wait` (up to 2 min), so the bitrate doesn't saw up and down.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Never lower than this (kbps), unless the user's own setting is lower.
const MIN_KBPS: u32 = 8_000;
/// Fraction of the bitrate kept when stepping down.
const DOWN: f32 = 0.7;
/// Factor when stepping back up.
const UP: f32 = 1.25;
/// Queueing above the baseline round trip that counts as a bad second (ms).
const QUEUE_BAD_MS: f32 = 30.0;
/// Rebuilt shards per received datagram that count as a bad second.
const LOSS_BAD: f32 = 0.03;
const UP_WAIT_MIN: Duration = Duration::from_secs(10);
const UP_WAIT_MAX: Duration = Duration::from_secs(120);
/// Round-trip baseline window.
const BASE_WINDOW: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Loss,
    Delay,
}

impl Reason {
    pub fn code(self) -> &'static str {
        match self {
            Reason::Loss => "loss",
            Reason::Delay => "delay",
        }
    }
}

/// Connection quality for the indicator (design §9.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Good,
    /// Running below the user's bitrate (lowered, not yet back up).
    Reduced,
    /// Loss or queueing in the last few seconds.
    Poor,
}

impl Quality {
    pub fn code(self) -> &'static str {
        match self {
            Quality::Good => "good",
            Quality::Reduced => "reduced",
            Quality::Poor => "poor",
        }
    }
}

/// What a tick decided.
pub struct Tick {
    /// New bitrate to ask for, and why (None = going back up).
    pub change: Option<(u32, Option<Reason>)>,
    pub quality: Quality,
    pub rtt_ms: f32,
    pub queue_ms: f32,
}

pub struct Adapt {
    /// Adaptation on (off = "lock parameters").
    pub enabled: bool,
    /// The user's bitrate: the ceiling.
    pub target: u32,
    /// What the PC encodes at now.
    pub current: u32,
    rtt_min: f32,
    rtt_sum: f32,
    rtt_n: u32,
    base: VecDeque<(Instant, f32)>,
    last: Option<(u64, u64, u64)>,
    bad: VecDeque<Option<Reason>>,
    last_change: Instant,
    last_up: Option<Instant>,
    up_wait: Duration,
    good_since: Instant,
    poor_until: Option<Instant>,
}

impl Adapt {
    pub fn new(target: u32) -> Self {
        let now = Instant::now();
        Self {
            enabled: true,
            target,
            current: target,
            rtt_min: f32::MAX,
            rtt_sum: 0.0,
            rtt_n: 0,
            base: VecDeque::new(),
            last: None,
            bad: VecDeque::new(),
            last_change: now,
            last_up: None,
            up_wait: UP_WAIT_MIN,
            good_since: now,
            poor_until: None,
        }
    }

    /// A pong came back after `rtt_ms`.
    pub fn rtt(&mut self, rtt_ms: f32) {
        self.rtt_min = self.rtt_min.min(rtt_ms);
        self.rtt_sum += rtt_ms;
        self.rtt_n += 1;
    }

    /// The user picked a bitrate: it becomes the ceiling and the current value.
    pub fn set_target(&mut self, kbps: u32) {
        self.target = kbps;
        self.current = kbps;
        self.up_wait = UP_WAIT_MIN;
        self.last_change = Instant::now();
        self.bad.clear();
    }

    /// The PC's bitrate as reported (started / resumed / streamChanged).
    pub fn reported(&mut self, kbps: u32) {
        self.current = kbps;
    }

    /// Once a second. Counters are totals since the stream started; `recv_kbps` is what
    /// arrived over the last second.
    pub fn tick(&mut self, lost: u64, repaired: u64, datagrams: u64, recv_kbps: u32) -> Tick {
        let now = Instant::now();
        let (dl, dr, dd) = match self.last {
            Some((l, r, d)) => (lost.saturating_sub(l), repaired.saturating_sub(r), datagrams.saturating_sub(d)),
            None => (0, 0, 0),
        };
        self.last = Some((lost, repaired, datagrams));
        let loss = if dd >= 50 { dr as f32 / dd as f32 } else { 0.0 };

        let rtt = (self.rtt_n > 0).then(|| self.rtt_sum / self.rtt_n as f32);
        if self.rtt_n > 0 {
            self.base.push_back((now, self.rtt_min));
        }
        while self.base.front().is_some_and(|(t, _)| now.duration_since(*t) > BASE_WINDOW) {
            self.base.pop_front();
        }
        let base = self.base.iter().map(|(_, r)| *r).fold(f32::MAX, f32::min);
        let queue = match rtt {
            Some(r) if self.rtt_n >= 2 && base < f32::MAX => (r - base).max(0.0),
            _ => 0.0,
        };
        (self.rtt_min, self.rtt_sum, self.rtt_n) = (f32::MAX, 0.0, 0);

        let reason = if dl >= 2 || loss > LOSS_BAD {
            Some(Reason::Loss)
        } else if queue > QUEUE_BAD_MS {
            Some(Reason::Delay)
        } else {
            None
        };
        self.bad.push_back(reason);
        while self.bad.len() > 3 {
            self.bad.pop_front();
        }
        if reason.is_some() {
            self.poor_until = Some(now + Duration::from_secs(3));
            self.good_since = now;
        }

        let mut change = None;
        let floor = MIN_KBPS.min(self.target);
        let nbad = self.bad.iter().filter(|b| b.is_some()).count();
        if !self.enabled {
            if self.current != self.target {
                self.current = self.target;
                change = Some((self.target, None));
            }
        } else if nbad >= 2 && now.duration_since(self.last_change) >= Duration::from_secs(2) && self.current > floor {
            let mut new = self.current as f32 * DOWN;
            // Sending a lot and it still queues: the link carries about what arrived. Leave
            // room for FEC (~25 %) and some headroom.
            if recv_kbps > self.current / 2 {
                new = new.min(recv_kbps as f32 * 0.75);
            }
            let new = round(new).max(floor);
            if self.last_up.is_some_and(|t| now.duration_since(t) < Duration::from_secs(20)) {
                self.up_wait = (self.up_wait * 2).min(UP_WAIT_MAX);
            }
            let why = self.bad.iter().rev().flatten().next().copied();
            log::info!(
                "adapt: {} -> {new} kbps ({:?}: loss {:.1} %, {dl} frames lost, queue {queue:.0} ms, receiving {recv_kbps} kbps); next step up after {} s",
                self.current, why, loss * 100.0, self.up_wait.as_secs()
            );
            self.current = new;
            self.last_change = now;
            self.bad.clear();
            change = Some((new, why));
        } else if self.current < self.target
            && now.duration_since(self.good_since) >= self.up_wait
            && now.duration_since(self.last_change) >= self.up_wait
        {
            let new = round(self.current as f32 * UP).min(self.target);
            log::info!("adapt: stable for {} s, {} -> {new} kbps", self.up_wait.as_secs(), self.current);
            self.current = new;
            self.last_change = now;
            self.last_up = Some(now);
            change = Some((new, None));
        }
        if now.duration_since(self.good_since) >= Duration::from_secs(60) {
            self.up_wait = UP_WAIT_MIN;
        }

        let quality = if self.poor_until.is_some_and(|t| now < t) {
            Quality::Poor
        } else if (self.current as f32) < self.target as f32 * 0.95 {
            Quality::Reduced
        } else {
            Quality::Good
        };
        Tick { change, quality, rtt_ms: rtt.unwrap_or(0.0), queue_ms: queue }
    }
}

/// To whole Mbps.
fn round(kbps: f32) -> u32 {
    ((kbps / 1000.0).round() as u32).max(1) * 1000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_down_on_two_bad_seconds_and_respects_floor() {
        let mut a = Adapt::new(100_000);
        a.last_change = Instant::now() - Duration::from_secs(10);
        let mut d = 0;
        let mut tick = |a: &mut Adapt, repaired: u64| {
            d += 1000;
            a.tick(0, repaired, d, 0)
        };
        assert!(tick(&mut a, 0).change.is_none());
        assert!(tick(&mut a, 100).change.is_none()); // one bad second
        let t = tick(&mut a, 200); // two
        assert_eq!(t.change, Some((70_000, Some(Reason::Loss))));
        assert_eq!(t.quality, Quality::Poor);
    }

    #[test]
    fn queueing_counts_as_bad() {
        let mut a = Adapt::new(150_000);
        a.last_change = Instant::now() - Duration::from_secs(10);
        a.rtt(2.0);
        a.rtt(2.0);
        a.tick(0, 0, 0, 0);
        for _ in 0..2 {
            a.rtt(300.0);
            a.rtt(320.0);
            let t = a.tick(0, 0, 0, 120_000);
            if let Some((kbps, why)) = t.change {
                assert_eq!(why, Some(Reason::Delay));
                // 70 % of 150 = 105, but only 120 arrived: 75 % of that.
                assert_eq!(kbps, 90_000);
                return;
            }
        }
        panic!("no step down");
    }
}
