//! When the daemon does its repeated work, so it does none that cannot matter: listing the HID devices
//! ([`Rescan`]) and sending a frame the device already shows ([`Shown`]).

use std::time::{Duration, Instant};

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

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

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
}
