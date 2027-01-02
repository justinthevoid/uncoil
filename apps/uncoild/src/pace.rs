//! When the daemon does its repeated work, so it does none that cannot matter: listing the HID devices
//! ([`Rescan`]), sending a frame the device already shows ([`Shown`]), and watching wireless receivers for
//! idle sleep and wake ([`WirelessWatch`]).

use std::time::{Duration, Instant};
use uncoil_core::proto::Status;
use uncoil_hid::display::DisplayState;

/// Debounces brief `DisplayState::Off` glitches (e.g. external monitor HPD flickers) while reporting wakes
/// immediately and honouring confirmed OS sleep/wake cycles even when shorter than the debounce window.
pub struct DisplayFilter {
    effective: DisplayState,
    off_since: Option<Instant>,
    debounce: Duration,
    last_system_wakes: u32,
}

impl DisplayFilter {
    pub fn new(initial: DisplayState, debounce: Duration, system_wakes: u32) -> Self {
        Self { effective: initial, off_since: None, debounce, last_system_wakes: system_wakes }
    }

    /// Returns `(effective_state, logged_transition, should_bump_wake)`.
    pub fn update(
        &mut self,
        raw: DisplayState,
        system_wakes: u32,
        now: Instant,
    ) -> (DisplayState, Option<DisplayState>, bool) {
        let sys_woke = system_wakes != self.last_system_wakes;
        self.last_system_wakes = system_wakes;
        if raw == DisplayState::Off {
            if self.effective != DisplayState::Off {
                let since = *self.off_since.get_or_insert(now);
                if now.duration_since(since) >= self.debounce {
                    self.effective = DisplayState::Off;
                    self.off_since = None;
                    return (self.effective, Some(DisplayState::Off), sys_woke);
                }
            }
            return (self.effective, None, sys_woke);
        }
        self.off_since = None;
        if raw != self.effective {
            let was_off = self.effective == DisplayState::Off;
            self.effective = raw;
            return (self.effective, Some(raw), was_off || sys_woke);
        }
        (self.effective, None, sys_woke)
    }
}

#[derive(Debug, Clone)]
pub struct Backoff {
    initial: Duration,
    max: Duration,
    next_delay: Duration,
    next_at: Option<Instant>,
}

impl Backoff {
    pub fn new(initial: Duration, max: Duration) -> Self {
        Self { initial, max, next_delay: initial, next_at: None }
    }

    pub fn due(&self, now: Instant) -> bool {
        self.next_at.is_none_or(|t| now >= t)
    }

    pub fn first_attempt(&self) -> bool {
        self.next_at.is_none()
    }

    pub fn fail(&mut self, now: Instant) {
        self.next_at = Some(now + self.next_delay);
        self.next_delay = self.next_delay.saturating_mul(2).min(self.max);
    }

    pub fn reset(&mut self) {
        self.next_delay = self.initial;
        self.next_at = None;
    }
}

/// How often a known device that is not open yet is tried again (a receiver whose mouse was on its cable, a
/// device another program held), and how often the bus is listed when Windows sends no device notices.
const RETRY: Duration = Duration::from_secs(5);
/// Devices are listed this often even without a notice, in case one was missed.
const FALLBACK: Duration = Duration::from_secs(60);
/// One device arrives as a burst of notices, one per HID collection: wait for the rest before listing.
const SETTLE: Duration = Duration::from_millis(500);
/// An unchanged frame is sent again this often: the device may have been reset meanwhile, and sending is
/// also how the daemon notices that it is gone.
const REFRESH: Duration = Duration::from_secs(1);
/// Stay silent while user/mouse input is active; only check an awake wireless receiver after this much idle time.
const WIRELESS_IDLE_BEFORE_CHECK: Duration = Duration::from_secs(30);
/// How often an awake wireless receiver is checked once idle (or when idle time is unavailable).
const WIRELESS_CHECK: Duration = Duration::from_secs(15);
/// Slow fallback check while a wireless receiver is asleep (activity edges wake immediately, avoiding lock stalls).
const WIRELESS_ASLEEP_FALLBACK: Duration = Duration::from_secs(60);
/// Idle-time boundary whose falling edge counts as resumed activity while asleep.
const WIRELESS_ACTIVITY_THRESHOLD: Duration = Duration::from_secs(2);
/// Minimum gap before an activity-triggered wake probe fires after the previous probe.
const WIRELESS_WAKE_MIN_GAP: Duration = Duration::from_millis(500);
/// Bounded retries when a wake-edge probe is deferred or answers busy/new; timeout clears retries immediately.
const WIRELESS_WAKE_RETRIES: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// List the HID devices again, then open what is new.
    List,
    /// Try the devices already listed that are not open.
    Retry,
}

/// When to look for devices.
pub struct Rescan {
    /// Windows tells us when a device arrives or leaves.
    notices: bool,
    seen: u32,
    listed: Option<Instant>,
    looked: Option<Instant>,
    settled_at: Option<Instant>,
}

impl Rescan {
    pub fn new(notices: bool) -> Rescan {
        Rescan { notices, seen: 0, listed: None, looked: None, settled_at: None }
    }

    /// What to do now, given how often the devices changed so far. `woke`: the PC's display just came back,
    /// when devices may have changed while nobody was told.
    pub fn due(&mut self, now: Instant, changes: u32, woke: bool) -> Option<Look> {
        if changes != self.seen || woke {
            self.seen = changes;
            // counted from the first notice of a burst, so a device that keeps coming and going cannot put it off
            self.settled_at.get_or_insert(now + SETTLE);
        }
        let since = |t: Option<Instant>| t.map_or(Duration::MAX, |t| now.saturating_duration_since(t));
        let every = if self.notices { FALLBACK } else { RETRY };
        let look = match self.settled_at {
            Some(t) if now >= t => Look::List,
            _ if since(self.listed) >= every => Look::List,
            None if since(self.looked) >= RETRY => Look::Retry,
            _ => return None,
        };
        if look == Look::List {
            self.listed = Some(now);
            self.settled_at = None;
        }
        self.looked = Some(now);
        Some(look)
    }
}

/// How long a device thread waits between looks while its lighting is [settled](Shown::settled), and the main
/// loop while the display fade is at rest. A config change shows, and a fade starts, at most this much later.
pub const REST: Duration = Duration::from_millis(100);

/// What the frame of an effect that does not move depends on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scene {
    /// The config's generation.
    pub config: u32,
    /// The generation of the look a program switched on.
    pub look: u32,
    /// The desk's generation.
    pub desk: u32,
    /// The display fade's brightness.
    pub level: f32,
}

/// The last frame a device took in full.
#[derive(Default)]
pub struct Shown {
    colors: Vec<[u8; 3]>,
    at: Option<Instant>,
    /// The scene it was drawn from; `None` when the effect moves.
    scene: Option<Scene>,
}

impl Shown {
    /// Does the device need this frame? Not when it already shows it and was told so recently.
    pub fn needs(&self, colors: &[[u8; 3]], now: Instant) -> bool {
        self.at.is_none_or(|t| now.saturating_duration_since(t) >= REFRESH) || self.colors != colors
    }

    /// The next frame would be the one the device already shows, so there is no need to work it out: the
    /// effect does not move, nothing it depends on changed, and it is not time to repeat the frame.
    pub fn settled(&self, scene: Option<Scene>, now: Instant) -> bool {
        scene.is_some() && scene == self.scene && self.at.is_some_and(|t| now.saturating_duration_since(t) < REFRESH)
    }

    /// `scene`: what the frame was drawn from, or `None` when the effect moves.
    pub fn sent(&mut self, colors: Vec<[u8; 3]>, scene: Option<Scene>, now: Instant) {
        self.colors = colors;
        self.scene = scene;
        self.at = Some(now);
    }

    /// The device may show something else now (part of a frame, a firmware effect, its own lighting).
    pub fn forget(&mut self) {
        self.at = None;
    }
}

/// Transition reported when checking a wireless receiver (`connection = "dongle"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WirelessEvent {
    None,
    Slept,
    Woke,
}

/// Tracks whether a wireless device behind a dongle has gone to sleep or woken up while the display is on.
pub struct WirelessWatch {
    asleep: bool,
    wake_retries: u32,
    prev_idle: Option<Duration>,
    checked_at: Option<Instant>,
}

impl WirelessWatch {
    /// Start awake after a successful prepare on open.
    pub fn new(now: Instant) -> Self {
        Self { asleep: false, wake_retries: 0, prev_idle: None, checked_at: Some(now) }
    }

    pub fn is_asleep(&self) -> bool {
        self.asleep
    }

    pub fn due(&mut self, now: Instant, idle: Option<Duration>) -> bool {
        let resumed = matches!(
            (self.prev_idle, idle),
            (Some(prev), Some(cur)) if prev >= WIRELESS_ACTIVITY_THRESHOLD && cur < WIRELESS_ACTIVITY_THRESHOLD
        );
        self.prev_idle = idle;
        if !self.asleep {
            if idle.is_some_and(|d| d < WIRELESS_IDLE_BEFORE_CHECK) {
                return false;
            }
            return self.checked_at.is_none_or(|t| now.saturating_duration_since(t) >= WIRELESS_CHECK);
        }
        if resumed {
            self.wake_retries = WIRELESS_WAKE_RETRIES;
        }
        let since = self.checked_at.map_or(Duration::MAX, |t| now.saturating_duration_since(t));
        if self.wake_retries > 0 && since >= WIRELESS_WAKE_MIN_GAP {
            self.wake_retries -= 1;
            return true;
        }
        since >= WIRELESS_ASLEEP_FALLBACK
    }

    /// Push the next check back after a busy lock or inconclusive attempt.
    pub fn defer(&mut self, now: Instant) {
        self.checked_at = Some(now);
    }

    /// Record the reply status from a `00/84` probe.
    pub fn note(&mut self, status: Status, now: Instant) -> WirelessEvent {
        self.checked_at = Some(now);
        match status {
            Status::Timeout if !self.asleep => {
                self.asleep = true;
                self.wake_retries = 0;
                WirelessEvent::Slept
            }
            Status::Timeout => {
                self.wake_retries = 0;
                WirelessEvent::None
            }
            Status::Ok if self.asleep => {
                self.asleep = false;
                self.wake_retries = 0;
                WirelessEvent::Woke
            }
            _ => WirelessEvent::None,
        }
    }

    /// Reset to awake after a display wake, successful prepare, or direct control-pipe lighting command.
    pub fn mark_awake(&mut self, now: Instant) {
        self.asleep = false;
        self.wake_retries = 0;
        self.prev_idle = None;
        self.checked_at = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn display_filter_debounces_glitches_and_reports_system_wakes() {
        let t0 = Instant::now();
        let mut f = DisplayFilter::new(DisplayState::On, Duration::from_secs(3), 0);
        // 2 s blip to Off does not transition or trigger a wake.
        assert_eq!(f.update(DisplayState::Off, 0, t0), (DisplayState::On, None, false));
        assert_eq!(f.update(DisplayState::Off, 0, t0 + Duration::from_secs(2)), (DisplayState::On, None, false));
        assert_eq!(f.update(DisplayState::On, 0, t0 + Duration::from_millis(2100)), (DisplayState::On, None, false));
        // Sustained Off transitions once debounce elapses, and waking triggers immediately.
        let t1 = t0 + Duration::from_secs(10);
        assert_eq!(f.update(DisplayState::Off, 0, t1), (DisplayState::On, None, false));
        assert_eq!(
            f.update(DisplayState::Off, 0, t1 + Duration::from_secs(3)),
            (DisplayState::Off, Some(DisplayState::Off), false)
        );
        assert_eq!(
            f.update(DisplayState::On, 0, t1 + Duration::from_secs(4)),
            (DisplayState::On, Some(DisplayState::On), true)
        );
        // Confirmed OS sleep/wake still wakes even if raw stayed On across polls.
        assert_eq!(f.update(DisplayState::On, 1, t1 + Duration::from_secs(5)), (DisplayState::On, None, true));
    }

    #[test]
    fn backoff_doubles_caps_and_resets() {
        let t0 = Instant::now();
        let mut b = Backoff::new(Duration::from_secs(1), Duration::from_secs(3));
        assert!(b.due(t0));
        b.fail(t0);
        assert!(!b.due(t0 + Duration::from_millis(999)));
        assert!(b.due(t0 + Duration::from_secs(1)));
        b.fail(t0 + Duration::from_secs(1));
        assert!(!b.due(t0 + Duration::from_millis(2999)));
        assert!(b.due(t0 + Duration::from_secs(3)));
        b.fail(t0 + Duration::from_secs(3));
        assert!(!b.due(t0 + Duration::from_millis(5999)));
        assert!(b.due(t0 + Duration::from_secs(6)));
        b.reset();
        assert!(b.due(t0));
    }

    #[test]
    fn wake_preparation_stays_at_the_initial_retry_interval() {
        let mut now = Instant::now();
        let interval = crate::PREPARE_RETRY;
        let mut retry = Backoff::new(interval, interval);
        for _ in 0..20 {
            assert!(retry.due(now));
            retry.fail(now);
            assert!(!retry.due(now + interval - MS));
            now += interval;
        }
    }

    #[test]
    fn with_notices_the_bus_is_listed_once_a_minute_and_after_a_change() {
        let t0 = Instant::now();
        let mut r = Rescan::new(true);
        assert_eq!(r.due(t0, 0, false), Some(Look::List), "right away at start");
        assert_eq!(r.due(t0 + 4999 * MS, 0, false), None);
        assert_eq!(r.due(t0 + 5000 * MS, 0, false), Some(Look::Retry));
        // a device arrives in a burst: listed once, half a second after its first notice
        assert_eq!(r.due(t0 + 6000 * MS, 1, false), None);
        assert_eq!(r.due(t0 + 6400 * MS, 5, false), None);
        assert_eq!(r.due(t0 + 6500 * MS, 5, false), Some(Look::List));
        assert_eq!(r.due(t0 + 6600 * MS, 5, false), None);
        assert_eq!(r.due(t0 + 66_500 * MS, 5, false), Some(Look::List), "a minute after the last listing");
    }

    #[test]
    fn a_change_waits_for_the_listing_instead_of_retrying_old_paths() {
        let t0 = Instant::now();
        let mut r = Rescan::new(true);
        r.due(t0, 0, false);
        assert_eq!(r.due(t0 + 4900 * MS, 1, false), None);
        assert_eq!(r.due(t0 + 5100 * MS, 1, false), None, "the retry is due, but the list is about to change");
        assert_eq!(r.due(t0 + 5400 * MS, 1, false), Some(Look::List));
    }

    #[test]
    fn waking_lists_the_devices_and_no_notices_means_every_five_seconds() {
        let t0 = Instant::now();
        let mut r = Rescan::new(true);
        r.due(t0, 0, false);
        assert_eq!(r.due(t0 + 1000 * MS, 0, true), None);
        assert_eq!(r.due(t0 + 1500 * MS, 0, false), Some(Look::List));
        let mut r = Rescan::new(false);
        assert_eq!(r.due(t0, 0, false), Some(Look::List));
        assert_eq!(r.due(t0 + 5000 * MS, 0, false), Some(Look::List));
    }

    #[test]
    fn an_unchanged_frame_is_sent_once_a_second() {
        let t0 = Instant::now();
        let (red, blue) = ([[255, 0, 0]; 4], [[0, 0, 255]; 4]);
        let mut s = Shown::default();
        assert!(s.needs(&red, t0), "nothing sent yet");
        s.sent(red.to_vec(), None, t0);
        assert!(!s.needs(&red, t0 + 33 * MS));
        assert!(s.needs(&blue, t0 + 33 * MS));
        assert!(s.needs(&red, t0 + 1000 * MS));
        s.forget();
        assert!(s.needs(&red, t0 + 33 * MS), "the device may show something else");
    }

    #[test]
    fn a_still_effect_is_only_worked_out_again_when_something_changes() {
        let t0 = Instant::now();
        let scene = Scene { config: 1, look: 1, desk: 1, level: 1.0 };
        let mut s = Shown::default();
        assert!(!s.settled(Some(scene), t0), "nothing sent yet");
        s.sent(vec![[255, 0, 0]; 4], Some(scene), t0);
        assert!(s.settled(Some(scene), t0 + 100 * MS));
        assert!(!s.settled(Some(scene), t0 + 1000 * MS), "time to repeat the frame");
        assert!(!s.settled(Some(Scene { config: 2, ..scene }), t0 + 100 * MS));
        assert!(!s.settled(Some(Scene { look: 2, ..scene }), t0 + 100 * MS));
        assert!(!s.settled(Some(Scene { desk: 2, ..scene }), t0 + 100 * MS));
        assert!(!s.settled(Some(Scene { level: 0.9, ..scene }), t0 + 100 * MS));
        s.forget();
        assert!(!s.settled(Some(scene), t0 + 100 * MS), "the device may show something else");
    }

    #[test]
    fn a_moving_effect_never_settles() {
        let t0 = Instant::now();
        let mut s = Shown::default();
        s.sent(vec![[255, 0, 0]; 4], None, t0);
        assert!(!s.settled(None, t0 + 33 * MS));
        assert!(!s.settled(Some(Scene { config: 1, look: 1, desk: 1, level: 1.0 }), t0 + 33 * MS));
    }

    #[test]
    fn wireless_watch_tracks_sleep_and_wake_cadence() {
        let t0 = Instant::now();
        let active = Some(100 * MS);
        let idle = Some(30_000 * MS);
        let mut w = WirelessWatch::new(t0);
        assert!(!w.is_asleep());

        // active user: never polls even well past the idle interval
        assert!(!w.due(t0 + 15_000 * MS, active));
        assert!(!w.due(t0 + 120_000 * MS, Some(29_999 * MS)));

        // idle user: polls every 15 s; transient statuses do not mark asleep
        assert!(!w.due(t0 + 14_999 * MS, idle));
        assert!(w.due(t0 + 15_000 * MS, idle));
        assert_eq!(w.note(Status::Busy, t0 + 15_000 * MS), WirelessEvent::None);
        assert!(!w.is_asleep());
        assert!(!w.due(t0 + 29_999 * MS, idle));
        assert!(w.due(t0 + 30_000 * MS, idle));
        assert_eq!(w.note(Status::New, t0 + 30_000 * MS), WirelessEvent::None);
        assert!(!w.is_asleep());
        assert_eq!(w.note(Status::Ok, t0 + 45_000 * MS), WirelessEvent::None);
        w.defer(t0 + 45_500 * MS);
        assert!(!w.due(t0 + 60_499 * MS, idle));
        assert!(w.due(t0 + 60_500 * MS, idle));

        // timeout transitions to asleep once and pauses polling with a 60 s slow fallback
        assert_eq!(w.note(Status::Timeout, t0 + 60_500 * MS), WirelessEvent::Slept);
        assert!(w.is_asleep());
        let mut t = t0 + 60_500 * MS;
        assert!(!w.due(t + 2_000 * MS, idle));
        assert!(!w.due(t + 5_000 * MS, idle));
        assert!(!w.due(t + 59_999 * MS, idle));
        assert!(w.due(t + 60_000 * MS, idle));
        assert_eq!(w.note(Status::Timeout, t + 60_000 * MS), WirelessEvent::None);
        t += 60_000 * MS;

        // falling edge while asleep arms bounded retries and respects the 500 ms minimum gap
        assert!(!w.due(t + 200 * MS, active));
        assert!(!w.due(t + 499 * MS, active));
        assert!(w.due(t + 500 * MS, active));
        // busy / new / defer consume up to WIRELESS_WAKE_RETRIES attempts at 500 ms, then fall back to 60 s
        assert_eq!(w.note(Status::Busy, t + 500 * MS), WirelessEvent::None);
        t += 500 * MS;
        assert!(!w.due(t + 499 * MS, active));
        assert!(w.due(t + 500 * MS, active));
        assert_eq!(w.note(Status::New, t + 500 * MS), WirelessEvent::None);
        t += 500 * MS;
        assert!(!w.due(t + 499 * MS, active));
        assert!(w.due(t + 500 * MS, active));
        w.defer(t + 500 * MS);
        t += 500 * MS;
        assert!(!w.due(t + 5_000 * MS, active));
        assert!(!w.due(t + 59_999 * MS, active));
        assert!(w.due(t + 60_000 * MS, active));
        assert_eq!(w.note(Status::Timeout, t + 60_000 * MS), WirelessEvent::None);
        t += 60_000 * MS;

        // timeout after a wake edge clears retries immediately and returns straight to the 60 s fallback
        assert!(!w.due(t + 1000 * MS, idle));
        assert!(w.due(t + 1100 * MS, active));
        assert_eq!(w.note(Status::Timeout, t + 1100 * MS), WirelessEvent::None);
        t += 1100 * MS;
        assert!(!w.due(t + 600 * MS, active));
        assert!(!w.due(t + 5_000 * MS, active));
        assert!(!w.due(t + 59_999 * MS, active));
        assert!(w.due(t + 60_000 * MS, active));

        // falling edge when >= 500 ms elapsed fires immediately (before the 60 s fallback), and Ok wakes back to idle-gated state
        assert!(!w.due(t + 59_000 * MS, idle));
        assert!(w.due(t + 59_100 * MS, active));
        assert_eq!(w.note(Status::Ok, t + 59_100 * MS), WirelessEvent::Woke);
        assert!(!w.is_asleep());
        assert!(!w.due(t + 119_100 * MS, active));
        assert!(w.due(t + 119_100 * MS, idle));

        // mark_awake clears asleep, wake_retries, and prev_idle state
        assert_eq!(w.note(Status::Timeout, t + 119_100 * MS), WirelessEvent::Slept);
        w.mark_awake(t + 120_100 * MS);
        assert!(!w.is_asleep());
        assert!(!w.due(t + 135_099 * MS, idle));
        assert!(w.due(t + 135_100 * MS, idle));
        assert!(!w.due(t + 149_100 * MS, active));

        // idle = None falls back to 15 s awake / 60 s asleep
        assert!(w.due(t + 135_100 * MS, None));
        assert_eq!(w.note(Status::Timeout, t + 135_100 * MS), WirelessEvent::Slept);
        assert!(!w.due(t + 195_099 * MS, None));
        assert!(w.due(t + 195_100 * MS, None));
    }
}
