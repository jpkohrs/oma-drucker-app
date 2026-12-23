//! She double-clicks out of habit, as in Explorer. Every control here works with
//! one click, so the second half of a double-click has to be ignored: otherwise
//! it takes a photo out again, or hits whatever appeared under the mouse.

use std::time::{Duration, Instant};

/// Windows' default double-click time is 500 ms.
const DOUBLE_CLICK: Duration = Duration::from_millis(550);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Mode,
    LeaveMode,
    /// Position in the gallery.
    Tile(usize),
    Back,
    PerSheet(i32),
    Repeat,
    EqualSize,
    Landscape(bool),
    Clear,
    Undo,
    PickFolder,
    /// × on a photo on the sheet.
    TakeOut(i32),
    Print,
    // On the check screen.
    LeaveCheck,
    PrinterName(usize),
    Color(bool),
    Copies(bool),
    PaperSettings,
    PrintNow,
}

#[derive(Default)]
pub struct ClickGuard {
    last: Option<(Target, Instant)>,
    screen_changed: Option<Instant>,
}

impl ClickGuard {
    /// Other things are under the mouse now: ignore every click for a moment.
    pub fn new_screen(&mut self, now: Instant) {
        self.screen_changed = Some(now);
    }

    pub fn allow(&mut self, target: Target, now: Instant) -> bool {
        let recent = |t: Instant| now.saturating_duration_since(t) < DOUBLE_CLICK;
        if self.screen_changed.is_some_and(recent) || self.last.is_some_and(|(l, t)| l == target && recent(t)) {
            return false;
        }
        self.last = Some((target, now));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_double_click_counts_once() {
        let (mut g, t) = (ClickGuard::default(), Instant::now());
        assert!(g.allow(Target::Tile(3), t));
        assert!(!g.allow(Target::Tile(3), t + ms(200)));
        // A deliberate second click later takes the photo out again.
        assert!(g.allow(Target::Tile(3), t + ms(900)));
    }

    #[test]
    fn two_different_photos_can_be_clicked_quickly() {
        let (mut g, t) = (ClickGuard::default(), Instant::now());
        assert!(g.allow(Target::Tile(0), t));
        assert!(g.allow(Target::Tile(1), t + ms(200)));
    }

    #[test]
    fn nothing_is_hit_by_accident_right_after_the_screen_changed() {
        let (mut g, t) = (ClickGuard::default(), Instant::now());
        assert!(g.allow(Target::Tile(0), t));
        g.new_screen(t + ms(10));
        assert!(!g.allow(Target::Tile(5), t + ms(200)));
        assert!(!g.allow(Target::Back, t + ms(300)));
        assert!(g.allow(Target::Tile(5), t + ms(700)));
    }
}
