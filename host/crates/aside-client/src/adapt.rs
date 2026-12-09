//! Adaptation (design §7.4, M4.3). The tablet sees what arrives, so it decides; the PC applies
//! it: bitrate on the running encoder (`stream` with only `bitrateKbps`), frame rate and
//! resolution with a new session process (~0.5 s).
//!
//! Signals, once a second:
//! - loss: shards FEC had to rebuild, and frames lost outright;
//! - delay: round trip of pings answered through the video socket, above the lowest seen in the
//!   last 30 s. A link that can't keep up queues before it drops (USB 2.0 at 150 Mbps queued
//!   300 ms with no loss), so this catches it first.
//!
//! Two bad seconds out of three take one step down the ladder:
//! - default: bitrate (to 70 %, down to a floor) -> frame rate (60, 30) -> resolution (75 %, 50 %);
//!   each frame-rate or resolution step lowers the bitrate floor, so the bitrate can follow;
//! - design mode (§8.1): frame rate first, with the bitrate cut in proportion so every frame
//!   keeps its bits -> bitrate -> resolution.
//!
//! Going down, a congested link (queue over 100 ms) is taken to carry what arrived, so the
//! bitrate drops there in one step (never below a quarter of what it was).
//!
//! Going back up is measured, not guessed: after 5 s without trouble the tablet asks the PC for
//! a probe burst alongside the video, sized for the missing headroom. If it all gets through,
//! everything goes back to the user's settings in one step; if part of it does, the bitrate
//! goes up to what the path carries. A failed probe waits longer before the next one (5, 10,
//! 20, 30 s), and trouble within 20 s of going back up does the same, so the stream doesn't
//! saw up and down. A still picture can't fool it: the probe tests the path, not the video.
//!
//! Loss the link has anyway (Wi-Fi interference, not load) doesn't go away with a lower bitrate,
//! so stepping down for it would walk the whole ladder: at 10 % random loss the stream fell
//! from 150 Mbps @144 to 3 Mbps @30 at 75 % size (2026-12-09). After a step down for loss, if the
//! loss stays (at least 70 % of what it was) with no queueing, that level becomes the path's own
//! loss: only loss well above it counts, and probes may carry it. It's forgotten after 10 s
//! without loss.
//!
//! Startup probe: before the first frame the PC sends a short burst at a known rate; if less
//! gets through, the stream starts at 70 % of what arrived instead of the user's bitrate.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Bitrate floor (kbps) at full frame rate and resolution; each lower rung takes 60 % of it.
const MIN_KBPS: u32 = 8_000;
const MIN_KBPS_ABS: u32 = 2_000;
/// Fraction of the bitrate kept when stepping down.
const DOWN: f32 = 0.7;

/// Queueing above the baseline round trip that counts as a bad second (ms).
const QUEUE_BAD_MS: f32 = 30.0;
/// Rebuilt shards per received datagram that count as a bad second.
const LOSS_BAD: f32 = 0.03;
/// Clean time before probing for room to go back up, and the wait between probes (doubling
/// after each one that found no room).
const PROBE_WAIT_MIN: Duration = Duration::from_secs(5);
const PROBE_WAIT_MAX: Duration = Duration::from_secs(30);
/// Queueing that means the link is saturated: what arrives is what it carries (ms).
const SATURATED_MS: f32 = 100.0;
/// Round-trip baseline window.
const BASE_WINDOW: Duration = Duration::from_secs(30);
/// Resolution rungs (% of the user's choice); a rung is skipped below this width.
const RES_STEPS: [u32; 3] = [100, 75, 50];
const MIN_WIDTH: u32 = 960;
/// Share of a measured link the stream may fill. All rates here are wire rates, FEC included:
/// the PC's encoder gets the set bitrate minus FEC (protocol §5.5), so at full motion the
/// stream arrives at about the set bitrate.
const HEADROOM: f32 = 0.9;
/// Recovery probe length: the burst may add about this much queueing if there is no room.
const PROBE_QUEUE: Duration = Duration::from_millis(300);
const PROBE_MS_MIN: u32 = 20;
const PROBE_MS_MAX: u32 = 400;
/// Loss that stays at this share of what it was after a step down didn't come from load.
const LOSS_KEPT: f32 = 0.7;
/// Margin over the path's own loss before loss counts again (relative, absolute).
const LOSS_MARGIN: (f32, f32) = (1.5, 0.03);
/// Highest loss taken as the path's own.
const LOSS_FLOOR_MAX: f32 = 0.3;
/// Clean time after which the path's own loss is forgotten.
const LOSS_FORGET: Duration = Duration::from_secs(10);

/// Highest bitrate a link that carried `wire_kbps` sustains at full motion.
fn fits(wire_kbps: u32) -> u32 {
    round(wire_kbps as f32 * HEADROOM)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Loss,
    Delay,
    /// The startup probe found less bandwidth than the bitrate needs.
    Probe,
}

impl Reason {
    pub fn code(self) -> &'static str {
        match self {
            Reason::Loss => "loss",
            Reason::Delay => "delay",
            Reason::Probe => "probe",
        }
    }
}

/// Connection quality for the indicator (design §9.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Good,
    /// Running below the user's settings (lowered, not yet back up).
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Knob {
    Bitrate,
    Fps,
    Res,
}

/// What changed in one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bitrate,
    Fps,
    Resolution,
}

impl Kind {
    pub fn code(self) -> &'static str {
        match self {
            Kind::Bitrate => "bitrate",
            Kind::Fps => "fps",
            Kind::Resolution => "resolution",
        }
    }
}

/// A step to send to the PC. `None` fields stay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub kbps: Option<u32>,
    pub fps: Option<u32>,
    pub size: Option<(u32, u32)>,
    /// Why it went down; None when going back up.
    pub reason: Option<Reason>,
    pub kind: Kind,
    /// For the notices: new Mbps, fps, or resolution %.
    pub value: u32,
}

/// What a tick decided.
pub struct Tick {
    pub change: Option<Change>,
    /// Ask the PC for a probe burst at this rate (kbps).
    pub probe_kbps: Option<u32>,
    /// How long the burst lasts (ms).
    pub probe_ms: u32,
    pub quality: Quality,
    pub rtt_ms: f32,
    pub queue_ms: f32,
}

pub struct Adapt {
    /// Adaptation on (off = "lock parameters").
    pub enabled: bool,
    /// Design mode: give up frame rate before bitrate.
    pub design: bool,
    /// The user's bitrate: the ceiling.
    pub target: u32,
    /// What the PC encodes at now.
    pub current: u32,
    /// The user's frame rate and resolution cap.
    base_fps: u32,
    base_w: u32,
    base_h: u32,
    fps_step: usize,
    res_step: usize,
    rtt_min: f32,
    rtt_sum: f32,
    rtt_n: u32,
    base: VecDeque<(Instant, f32)>,
    last: Option<(u64, u64, u64)>,
    bad: VecDeque<Option<Reason>>,
    last_change: Instant,
    /// The last change started a new session process (wait longer before judging).
    last_structural: bool,
    last_up: Option<Instant>,
    probe_wait: Duration,
    next_probe: Instant,
    /// A recovery probe was asked for at this time; its result is due.
    awaiting: Option<Instant>,
    /// The next probe result is the startup probe's.
    startup_probe: bool,
    good_since: Instant,
    poor_until: Option<Instant>,
    /// Decided outside the tick (probe result); sent with the next tick.
    pending: Option<Change>,
    /// What arrived over the last second (wire kbps): the video the probe goes on top of.
    last_recv: u32,
    /// Loss rate of the last few seconds.
    loss_hist: VecDeque<f32>,
    /// Loss rate when the last step down for loss was taken.
    loss_at_step: Option<f32>,
    /// The path's own loss (see the module notes); 0 when none.
    loss_floor: f32,
    loss_clean_since: Instant,
}

impl Adapt {
    pub fn new(target: u32, fps: u32, width: u32, height: u32) -> Self {
        let now = Instant::now();
        Self {
            enabled: true,
            design: false,
            target,
            current: target,
            base_fps: fps,
            base_w: width,
            base_h: height,
            fps_step: 0,
            res_step: 0,
            rtt_min: f32::MAX,
            rtt_sum: 0.0,
            rtt_n: 0,
            base: VecDeque::new(),
            last: None,
            bad: VecDeque::new(),
            last_change: now,
            last_structural: false,
            last_up: None,
            probe_wait: PROBE_WAIT_MIN,
            next_probe: now,
            awaiting: None,
            startup_probe: true,
            good_since: now,
            poor_until: None,
            pending: None,
            last_recv: 0,
            loss_hist: VecDeque::new(),
            loss_at_step: None,
            loss_floor: 0.0,
            loss_clean_since: now,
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
        self.reset_steps();
    }

    /// The user picked a frame rate / resolution: the new top rung, steps start over.
    pub fn set_base(&mut self, fps: Option<u32>, width: Option<u32>, height: Option<u32>) {
        if let Some(f) = fps { self.base_fps = f; }
        if let Some(w) = width { self.base_w = w; }
        if let Some(h) = height { self.base_h = h; }
        self.fps_step = 0;
        self.res_step = 0;
        self.reset_steps();
    }

    fn reset_steps(&mut self) {
        self.probe_wait = PROBE_WAIT_MIN;
        self.awaiting = None;
        self.last_change = Instant::now();
        self.bad.clear();
        self.pending = None;
    }

    /// The PC's bitrate as reported (started / resumed / streamChanged).
    pub fn reported(&mut self, kbps: u32) {
        self.current = kbps;
    }

    /// Adaptation switched off: back to the user's settings (the change to send, if any).
    pub fn restore(&mut self) -> Option<StreamParams> {
        let changed = self.current != self.target || self.fps_step > 0 || self.res_step > 0;
        self.current = self.target;
        let structural = self.fps_step > 0 || self.res_step > 0;
        self.fps_step = 0;
        self.res_step = 0;
        self.pending = None;
        changed.then(|| StreamParams {
            kbps: self.target,
            fps: structural.then_some(self.base_fps),
            size: structural.then_some((self.base_w, self.base_h)),
        })
    }

    /// A new session will start with a probe burst.
    pub fn expect_startup_probe(&mut self) {
        self.startup_probe = true;
        self.awaiting = None;
    }

    /// A probe burst ended: `sent_kbps` went out, `recv_kbps` arrived with `loss` (0..1).
    pub fn probe(&mut self, sent_kbps: u32, recv_kbps: u32, loss: f32) {
        log::info!("probe: sent {sent_kbps} kbps, received {recv_kbps} kbps, loss {:.1} %", loss * 100.0);
        if self.awaiting.take().is_some() {
            self.recovery_probe(sent_kbps, recv_kbps, loss);
            return;
        }
        if !std::mem::take(&mut self.startup_probe) {
            return;
        }
        // The path carries the bitrate (FEC included): start as set.
        if !self.enabled || (loss <= self.probe_loss_ok() && recv_kbps >= self.target) {
            return;
        }
        // Less got through than went out: about what the path carries, minus FEC and headroom.
        let new = fits(recv_kbps).max(self.floor()).min(self.target);
        if new < self.current {
            log::info!("probe: starting at {new} kbps instead of {}", self.current);
            self.current = new;
            self.last_change = Instant::now();
            self.pending = Some(Change { kbps: Some(new), fps: None, size: None, reason: Some(Reason::Probe), kind: Kind::Bitrate, value: new / 1000 });
        }
    }

    /// Recovery probe result: the burst went out on top of the video.
    fn recovery_probe(&mut self, sent_kbps: u32, recv_kbps: u32, loss: f32) {
        let now = Instant::now();
        if !self.enabled || !self.reduced() {
            return;
        }
        // On a path with its own loss, part of anything sent never arrives, however much room
        // there is: count what was sent, not what survived (10 % loss failed every probe).
        let keep = 1.0 - self.loss_floor.min(0.5);
        let recv_kbps = (recv_kbps as f32 / keep) as u32;
        let last_recv = (self.last_recv as f32 / keep) as u32;
        if loss <= self.probe_loss_ok() && (recv_kbps + last_recv) as f32 >= self.target as f32 * 0.95 {
            // The video plus the burst reached the set bitrate: room for all of it: back to the user's settings in one step.
            let structural = self.fps_step > 0 || self.res_step > 0;
            let kind = if self.res_step > 0 { Kind::Resolution } else if self.fps_step > 0 { Kind::Fps } else { Kind::Bitrate };
            let c = Change {
                kbps: Some(self.target),
                fps: (self.fps_step > 0).then_some(self.base_fps),
                size: (self.res_step > 0).then_some((self.base_w, self.base_h)),
                reason: None,
                kind,
                value: match kind { Kind::Bitrate => self.target / 1000, Kind::Fps => self.base_fps, Kind::Resolution => 100 },
            };
            log::info!("adapt: probe found room, back to {} kbps{}", self.target, if structural { " and full frame rate / resolution" } else { "" });
            self.current = self.target;
            self.fps_step = 0;
            self.res_step = 0;
            self.probe_wait = PROBE_WAIT_MIN;
            self.last_up = Some(now);
            self.pending = Some(c);
        } else {
            // Part of it got through: the path carries the video plus that.
            // When all of the burst arrived, the link carried it on top of the video. When only
            // part did, the burst and the video shared a full link and the video got less than
            // the second before: the link carries about the larger of the two. (Adding them
            // went up to 58 Mbps under a 40 Mbps limit, 2026-12-06.)
            let all = loss <= self.probe_loss_ok() && recv_kbps as f32 >= sent_kbps as f32 * 0.95;
            let carried = if all { recv_kbps + last_recv } else { recv_kbps.max(last_recv) };
            let room = fits(carried).min(self.ceiling());
            if room as f32 > self.current as f32 * 1.1 {
                log::info!("adapt: probe found some room, {} -> {room} kbps", self.current);
                self.current = room;
                self.last_up = Some(now);
                self.pending = Some(Change { kbps: Some(room), fps: None, size: None, reason: None, kind: Kind::Bitrate, value: room / 1000 });
            }
            self.probe_wait = (self.probe_wait * 2).min(PROBE_WAIT_MAX);
        }
        self.next_probe = now + self.probe_wait;
    }

    /// Below the user's settings.
    fn reduced(&self) -> bool {
        (self.current as f32) < self.target as f32 * 0.95 || self.fps_step > 0 || self.res_step > 0
    }

    /// A change decided outside the tick (probe), at most once.
    pub fn take_pending(&mut self) -> Option<Change> {
        self.pending.take()
    }

    fn fps_levels(&self) -> Vec<u32> {
        let mut v = vec![self.base_fps];
        for f in [60, 30] {
            if f < *v.last().unwrap() {
                v.push(f);
            }
        }
        v
    }

    fn res_levels(&self) -> Vec<u32> {
        let mut v = vec![100];
        for p in &RES_STEPS[1..] {
            if self.base_w * p / 100 >= MIN_WIDTH {
                v.push(*p);
            }
        }
        v
    }

    /// Loss rate (rebuilt shards per datagram) above which a second counts as bad.
    fn loss_limit(&self) -> f32 {
        if self.loss_floor > 0.0 {
            (self.loss_floor * LOSS_MARGIN.0).max(self.loss_floor + LOSS_MARGIN.1)
        } else {
            LOSS_BAD
        }
    }

    /// Loss a probe may see and still count as getting through.
    fn probe_loss_ok(&self) -> f32 {
        0.02 + self.loss_floor * LOSS_MARGIN.0
    }

    fn floor(&self) -> u32 {
        let f = MIN_KBPS as f32 * 0.6f32.powi((self.fps_step + self.res_step) as i32);
        (f as u32).max(MIN_KBPS_ABS).min(self.target)
    }

    /// Highest bitrate at the current frame rate: in design mode the bitrate follows the frame
    /// rate (bits per frame stay), so the ceiling does too.
    fn ceiling(&self) -> u32 {
        if !self.design || self.fps_step == 0 {
            return self.target;
        }
        let l = self.fps_levels();
        round(self.target as f32 * l[self.fps_step] as f32 / l[0] as f32).min(self.target)
    }

    fn order(&self) -> [Knob; 3] {
        if self.design { [Knob::Fps, Knob::Bitrate, Knob::Res] } else { [Knob::Bitrate, Knob::Fps, Knob::Res] }
    }

    fn size_at(&self, step: usize) -> (u32, u32) {
        let p = self.res_levels()[step];
        ((self.base_w * p / 100) & !1, (self.base_h * p / 100) & !1)
    }

    /// One step down, if there is one left.
    fn down(&mut self, why: Reason, recv_kbps: u32, queue_ms: f32) -> Option<Change> {
        for knob in self.order() {
            match knob {
                Knob::Bitrate if self.current > self.floor() => {
                    let by_link = fits(recv_kbps) as f32;
                    let cur = self.current as f32;
                    // Queueing while the video runs at full rate: the link is full and carries
                    // what arrived. Go straight to what fits instead of a blind 30 % cut.
                    let full = why == Reason::Delay && recv_kbps as f32 >= cur * 0.9;
                    let mut new = if full { by_link.min(cur * 0.9) } else { cur * DOWN };
                    // Sending a lot and it still struggles: the link carries about what arrived.
                    if !full && (recv_kbps > self.current / 2 || (queue_ms > SATURATED_MS && recv_kbps > 1_000)) {
                        new = new.min(by_link);
                    }
                    let new = round(new.max(self.current as f32 * 0.25)).max(self.floor());
                    self.current = new;
                    return Some(Change { kbps: Some(new), fps: None, size: None, reason: Some(why), kind: Kind::Bitrate, value: new / 1000 });
                }
                Knob::Fps if self.fps_step + 1 < self.fps_levels().len() => {
                    let levels = self.fps_levels();
                    let (old, new) = (levels[self.fps_step], levels[self.fps_step + 1]);
                    self.fps_step += 1;
                    // Design mode: every frame keeps its bits.
                    let kbps = self.design.then(|| {
                        self.current = round(self.current as f32 * new as f32 / old as f32).max(self.floor());
                        self.current
                    });
                    return Some(Change { kbps, fps: Some(new), size: None, reason: Some(why), kind: Kind::Fps, value: new });
                }
                Knob::Res if self.res_step + 1 < self.res_levels().len() => {
                    self.res_step += 1;
                    let size = self.size_at(self.res_step);
                    let value = self.res_levels()[self.res_step];
                    return Some(Change { kbps: None, fps: None, size: Some(size), reason: Some(why), kind: Kind::Resolution, value });
                }
                _ => {}
            }
        }
        None
    }

    /// Once a second. Counters are totals since the stream started; `recv_kbps` is what
    /// arrived over the last second.
    pub fn tick(&mut self, lost: u64, repaired: u64, datagrams: u64, recv_kbps: u32) -> Tick {
        let now = Instant::now();
        self.last_recv = recv_kbps;
        let (dl, dr, dd) = match self.last {
            Some((l, r, d)) => (lost.saturating_sub(l), repaired.saturating_sub(r), datagrams.saturating_sub(d)),
            None => (0, 0, 0),
        };
        self.last = Some((lost, repaired, datagrams));
        let loss = if dd >= 50 { dr as f32 / dd as f32 } else { 0.0 };
        self.loss_hist.push_back(loss);
        while self.loss_hist.len() > 3 {
            self.loss_hist.pop_front();
        }
        if loss > LOSS_BAD || dl > 0 {
            self.loss_clean_since = now;
        } else if now.duration_since(self.loss_clean_since) >= LOSS_FORGET && (self.loss_floor > 0.0 || self.loss_at_step.is_some()) {
            if self.loss_floor > 0.0 {
                log::info!("adapt: no loss for {} s, forgetting the path's own loss", LOSS_FORGET.as_secs());
            }
            self.loss_floor = 0.0;
            self.loss_at_step = None;
        }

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

        // Right after a new session process the picture restarts: don't judge it yet.
        let settling = self.last_structural && now.duration_since(self.last_change) < Duration::from_secs(2);
        let reason = if settling {
            None
        } else if self.loss_floor == 0.0 && (dl >= 2 || loss > LOSS_BAD) {
            Some(Reason::Loss)
        } else if self.loss_floor > 0.0 && self.loss_hist.iter().sum::<f32>() / self.loss_hist.len() as f32 > self.loss_limit() {
            // Random loss swings a lot from second to second (6-35 % at 10 %): judge the
            // average, not one second.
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

        let mut change = self.pending.take();
        let mut probe_kbps = None;
        let mut probe_ms = PROBE_MS_MAX;
        // A recovery probe whose result never came: count it as no room.
        if self.awaiting.is_some_and(|t| now.duration_since(t) > Duration::from_secs(3)) {
            self.awaiting = None;
            self.probe_wait = (self.probe_wait * 2).min(PROBE_WAIT_MAX);
            self.next_probe = now + self.probe_wait;
        }
        let nbad = self.bad.iter().filter(|b| b.is_some()).count();
        let gap = if self.last_structural { Duration::from_secs(4) } else { Duration::from_secs(2) };
        if change.is_some() || !self.enabled {
        } else if nbad >= 2 && now.duration_since(self.last_change) >= gap {
            let why = self.bad.iter().rev().flatten().next().copied().unwrap_or(Reason::Loss);
            let before = (self.current, self.fps_step, self.res_step);
            let recent = self.loss_hist.iter().sum::<f32>() / self.loss_hist.len().max(1) as f32;
            let reference = self.loss_at_step.unwrap_or(0.0).max(self.loss_floor);
            let kept = why == Reason::Loss && queue <= QUEUE_BAD_MS && reference > 0.0 && recent >= reference * LOSS_KEPT
                // Twice the path's own loss is new trouble: try a step first.
                && (self.loss_at_step.is_some() || recent <= self.loss_floor * 2.0);
            if kept {
                // Stepping down didn't help (or the path's own loss is known and nothing queues):
                // the path loses this much anyway.
                self.loss_floor = recent.max(reference).min(LOSS_FLOOR_MAX);
                self.loss_at_step = None;
                self.bad.clear();
                log::info!(
                    "adapt: loss stayed at {:.1} % after stepping down, with no queueing: taking it as the path's own loss, holding",
                    recent * 100.0
                );
            } else if let Some(c) = self.down(why, recv_kbps, queue) {
                self.loss_at_step = (why == Reason::Loss).then_some(recent);
                // Trouble right after going back up: probe less eagerly.
                if self.last_up.is_some_and(|t| now.duration_since(t) < Duration::from_secs(20)) {
                    self.probe_wait = (self.probe_wait * 2).min(PROBE_WAIT_MAX);
                }
                self.next_probe = now + self.probe_wait;
                self.awaiting = None;
                log::info!(
                    "adapt: down {:?} {before:?} -> {c:?} ({why:?}: loss {:.1} %, {dl} frames lost, queue {queue:.0} ms, receiving {recv_kbps} kbps)",
                    c.kind, loss * 100.0
                );
                self.bad.clear();
                change = Some(c);
            }
        } else if self.reduced()
            && self.awaiting.is_none()
            && now >= self.next_probe
            && now.duration_since(self.good_since) >= PROBE_WAIT_MIN
            && now.duration_since(self.last_change) >= PROBE_WAIT_MIN
        {
            // Room to go back up? The probe tops the video up to the set bitrate, whatever the
            // video sends now. A static picture sends little, so sizing it by the bitrate gap
            // alone passed on links that then filled up as soon as a window was dragged.
            let p = self.target.saturating_sub(recv_kbps).clamp(20_000, 400_000);
            log::info!("adapt: clean for {} s, probing at {p} kbps", now.duration_since(self.good_since).as_secs());
            self.awaiting = Some(now);
            probe_kbps = Some(p);
            // Short enough that on a link that only carries the current bitrate, the burst
            // queues for at most PROBE_QUEUE: a 0.4 s burst at 146 Mbps into a 4 Mbps limit
            // queued for 40 s and froze the picture (2026-12-06).
            probe_ms = ((self.current as u64 * PROBE_QUEUE.as_millis() as u64 / p as u64) as u32).clamp(PROBE_MS_MIN, PROBE_MS_MAX);
        }
        if let Some(c) = &change {
            self.last_change = now;
            self.last_structural = c.kind != Kind::Bitrate;
        }

        let quality = if self.poor_until.is_some_and(|t| now < t) {
            Quality::Poor
        } else if self.reduced() {
            Quality::Reduced
        } else {
            Quality::Good
        };
        Tick { change, probe_kbps, probe_ms, quality, rtt_ms: rtt.unwrap_or(0.0), queue_ms: queue }
    }
}

/// Parameters to go back to (adaptation switched off).
pub struct StreamParams {
    pub kbps: u32,
    pub fps: Option<u32>,
    pub size: Option<(u32, u32)>,
}

/// To whole Mbps.
fn round(kbps: f32) -> u32 {
    ((kbps / 1000.0).round() as u32).max(1) * 1000
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bad_seconds(a: &mut Adapt, n: usize, d: &mut u64, r: &mut u64) -> Option<Change> {
        let mut got = None;
        for _ in 0..n {
            *d += 1000;
            *r += 100;
            if let Some(c) = a.tick(0, *r, *d, 0).change {
                got = Some(c);
            }
        }
        got
    }

    fn aged(mut a: Adapt) -> Adapt {
        a.last_change = Instant::now() - Duration::from_secs(10);
        a
    }

    #[test]
    fn steps_down_on_two_bad_seconds() {
        let mut a = aged(Adapt::new(100_000, 144, 3200, 2136));
        let (mut d, mut r) = (0, 0);
        a.tick(0, 0, 0, 0);
        let c = bad_seconds(&mut a, 2, &mut d, &mut r).unwrap();
        assert_eq!((c.kind, c.kbps, c.reason), (Kind::Bitrate, Some(70_000), Some(Reason::Loss)));
    }

    #[test]
    fn loss_that_stays_after_a_step_is_held_not_chased() {
        // 10 % loss whatever the bitrate, no queueing: one step, then hold.
        let mut a = aged(Adapt::new(150_000, 144, 3200, 2136));
        let (mut d, mut r) = (0, 0);
        a.tick(0, 0, 0, 0);
        assert!(bad_seconds(&mut a, 2, &mut d, &mut r).is_some());
        a.last_change = Instant::now() - Duration::from_secs(10);
        assert_eq!(bad_seconds(&mut a, 10, &mut d, &mut r), None, "no second step for loss that didn't follow the bitrate");
        assert!(a.loss_floor >= 0.09);
        // A probe that loses the path's 10 % still finds the room.
        let mut b = Adapt::new(150_000, 144, 3200, 2136);
        b.current = 105_000;
        b.loss_floor = 0.1;
        b.last_recv = 40_000;
        b.awaiting = Some(Instant::now());
        b.probe(110_000, 99_000, 0.1);
        assert_eq!(b.pending.map(|c| c.kbps), Some(Some(150_000)));
        // Much more loss than the path's own still counts.
        a.last_change = Instant::now() - Duration::from_secs(10);
        let mut got = None;
        for _ in 0..3 {
            d += 1000;
            r += 300;
            got = got.or(a.tick(0, r, d, 0).change);
        }
        assert!(got.is_some(), "30 % loss is well above the path's 10 %");
    }

    #[test]
    fn queueing_counts_as_bad() {
        let mut a = aged(Adapt::new(150_000, 60, 1920, 1080));
        a.rtt(2.0);
        a.rtt(2.0);
        a.tick(0, 0, 0, 0);
        for _ in 0..2 {
            a.rtt(300.0);
            a.rtt(320.0);
            if let Some(c) = a.tick(0, 0, 0, 120_000).change {
                assert_eq!(c.reason, Some(Reason::Delay));
                // 70 % of 150 = 105; 120 arrived, 90 % of that is more.
                assert_eq!(c.kbps, Some(105_000));
                return;
            }
        }
        panic!("no step down");
    }

    #[test]
    fn saturated_link_drops_to_what_arrives_in_one_step() {
        let mut a = Adapt::new(150_000, 60, 1920, 1080);
        let c = a.down(Reason::Delay, 60_000, 2000.0).unwrap();
        assert_eq!(c.kbps, Some(54_000));
    }

    #[test]
    fn full_motion_on_a_full_link_goes_to_what_fits() {
        // USB 2.0 carries ~169 Mbps; 180 is set and a window is dragged.
        let mut a = Adapt::new(180_000, 144, 3200, 2136);
        let c = a.down(Reason::Delay, 169_000, 160.0).unwrap();
        assert_eq!(c.kbps, Some(152_000));
    }

    #[test]
    fn recovery_probe_covers_full_motion_on_top_of_the_video() {
        let mut a = Adapt::new(180_000, 144, 3200, 2136);
        a.current = 152_000;
        a.last_change = Instant::now() - Duration::from_secs(10);
        a.good_since = Instant::now() - Duration::from_secs(10);
        // Static picture: 10 Mbps of video, so the probe fills the rest of the 180.
        let t = a.tick(0, 0, 0, 10_000);
        assert_eq!(t.probe_kbps, Some(170_000));
        // 300 ms of 152 Mbps, sent at 170: 268 ms.
        assert_eq!(t.probe_ms, 268);
        // USB 2.0 carries 158 of it: stay where it fits instead of going back to 180.
        a.probe(170_000, 158_000, 0.0);
        assert!(a.take_pending().is_none());
        // On a link that carries it all, back to 180.
        a.awaiting = Some(Instant::now());
        a.probe(170_000, 170_000, 0.0);
        assert_eq!(a.take_pending().unwrap().kbps, Some(180_000));
    }

    #[test]
    fn recovery_probe_restores_everything_when_it_all_gets_through() {
        let mut a = Adapt::new(150_000, 144, 3200, 2136);
        a.startup_probe = false;
        a.current = 8_000;
        a.fps_step = 1;
        a.awaiting = Some(Instant::now());
        a.probe(184_000, 183_000, 0.0);
        let c = a.take_pending().unwrap();
        assert_eq!((c.kbps, c.fps, c.kind), (Some(150_000), Some(144), Kind::Fps));
        assert!(!a.reduced());
    }

    #[test]
    fn recovery_probe_goes_partway_when_part_gets_through() {
        let mut a = Adapt::new(150_000, 60, 1920, 1080);
        a.startup_probe = false;
        a.current = 8_000;
        a.awaiting = Some(Instant::now());
        a.probe(184_000, 32_000, 0.4);
        let c = a.take_pending().unwrap();
        assert_eq!(c.kbps, Some(29_000));
        assert_eq!(a.probe_wait, PROBE_WAIT_MIN * 2);
    }

    #[test]
    fn one_drop_keeps_a_quarter() {
        let mut a = Adapt::new(150_000, 60, 1920, 1080);
        let c = a.down(Reason::Loss, 2_000, 500.0).unwrap();
        assert_eq!(c.kbps, Some(38_000));
    }

    #[test]
    fn default_ladder_bitrate_then_fps_then_resolution() {
        let mut a = Adapt::new(10_000, 144, 3200, 2136);
        a.current = 8_000; // at the floor
        a.last_change = Instant::now() - Duration::from_secs(10);
        let c = a.down(Reason::Loss, 0, 0.0).unwrap();
        assert_eq!((c.kind, c.fps, c.kbps), (Kind::Fps, Some(60), None));
        // The floor dropped with the frame rate: the bitrate can follow.
        let c = a.down(Reason::Loss, 0, 0.0).unwrap();
        assert_eq!(c.kind, Kind::Bitrate);
        a.current = a.floor();
        let c = a.down(Reason::Loss, 0, 0.0).unwrap();
        assert_eq!((c.kind, c.fps), (Kind::Fps, Some(30)));
        a.current = a.floor();
        let c = a.down(Reason::Loss, 0, 0.0).unwrap();
        assert_eq!((c.kind, c.size, c.value), (Kind::Resolution, Some((2400, 1602)), 75));

    }

    #[test]
    fn design_mode_gives_up_frame_rate_first_and_keeps_bits_per_frame() {
        let mut a = Adapt::new(120_000, 120, 3200, 2136);
        a.design = true;
        let c = a.down(Reason::Delay, 0, 0.0).unwrap();
        assert_eq!((c.kind, c.fps, c.kbps), (Kind::Fps, Some(60), Some(60_000)));
    }

    #[test]
    fn probe_starts_lower_when_less_gets_through() {
        let mut a = Adapt::new(150_000, 60, 1920, 1080);
        a.probe(195_000, 196_000, 0.0);
        assert!(a.take_pending().is_none());
        // USB 2.0: 162 of 195 Mbps arrived, more than the 150 Mbps set (FEC included).
        a.expect_startup_probe();
        a.probe(195_000, 162_000, 0.0);
        assert!(a.take_pending().is_none());
        // Only the first result counts as the startup probe.
        a.probe(195_000, 80_000, 0.3);
        assert!(a.take_pending().is_none());
        a.expect_startup_probe();
        a.probe(195_000, 80_000, 0.3);
        let c = a.take_pending().unwrap();
        assert_eq!((c.kbps, c.reason), (Some(72_000), Some(Reason::Probe)));
    }
}
