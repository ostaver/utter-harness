use crate::models::MotionMode;
use crate::ui::animations::MotionCue;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub(super) struct ToastClock {
    opened_at: Option<Instant>,
    deadline: Instant,
    hovered_at: Option<Instant>,
}

impl ToastClock {
    pub fn new(now: Instant, duration: Duration) -> Self {
        Self {
            opened_at: Some(now),
            deadline: now + duration,
            hovered_at: None,
        }
    }

    pub fn entrance_age(&self, now: Instant) -> Option<f32> {
        self.opened_at
            .map(|opened_at| now.saturating_duration_since(opened_at).as_secs_f32())
    }

    /// Finish the visual entrance without changing the action's deadline.
    pub fn settle_entrance(&mut self) {
        self.opened_at = None;
    }

    pub fn remaining(&self, now: Instant) -> Duration {
        self.deadline
            .saturating_duration_since(self.hovered_at.unwrap_or(now))
    }

    pub fn paused(&self) -> bool {
        self.hovered_at.is_some()
    }

    pub fn set_hovered(&mut self, hovered: bool, now: Instant) -> bool {
        match (hovered, self.hovered_at) {
            (true, None) if now < self.deadline => self.hovered_at = Some(now),
            (false, Some(start)) => {
                self.deadline += now.saturating_duration_since(start);
                self.hovered_at = None;
            }
            _ => return false,
        }
        true
    }

    pub fn animating(&self, now: Instant, motion: MotionMode) -> bool {
        if !motion.animated() {
            return false;
        }
        let remaining = self.remaining(now).as_secs_f32();
        remaining > 0.0
            && (self
                .entrance_age(now)
                .is_some_and(|age| age < motion.duration(MotionCue::ToastIn))
                || (!self.paused() && remaining <= motion.duration(MotionCue::ToastOut)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_clock_pauses_without_frames_and_resumes_repeatedly() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut clock = ToastClock::new(start, Duration::from_secs(6));
        clock.set_hovered(true, at(2));
        assert!(!clock.set_hovered(true, at(3)));
        assert_eq!(clock.remaining(at(32)), Duration::from_secs(4));
        assert!(!clock.animating(at(32), MotionMode::Full));
        clock.set_hovered(false, at(32));
        assert_eq!(clock.remaining(at(32)), Duration::from_secs(4));
        clock.set_hovered(true, at(33));
        clock.set_hovered(false, at(35));
        assert_eq!(clock.remaining(at(35)), Duration::from_secs(3));
        assert!(clock.remaining(at(38)).is_zero());
        assert!(!clock.set_hovered(true, at(39)));
    }

    #[test]
    fn toast_clock_entrance_finishes_but_exit_freezes_under_pointer() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut clock = ToastClock::new(start, Duration::from_millis(4200));
        clock.set_hovered(true, start);
        assert!(clock.animating(start, MotionMode::Full));
        assert!(!clock.animating(at(500), MotionMode::Full));
        clock.set_hovered(false, at(500));
        let exit = at(4500);
        assert!(clock.animating(exit, MotionMode::Full));
        clock.set_hovered(true, exit);
        assert!(!clock.animating(at(5000), MotionMode::Full));
        assert_eq!(clock.remaining(at(5000)), Duration::from_millis(200));
        clock.set_hovered(false, at(5000));
        assert!(clock.animating(at(5100), MotionMode::Full));
        assert!(clock.remaining(at(5200)).is_zero());
    }

    #[test]
    fn toast_clock_motion_modes_use_different_windows_without_changing_expiry() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let clock = ToastClock::new(start, Duration::from_secs(2));
        assert!(clock.animating(start, MotionMode::Balanced));
        assert!(!clock.animating(start, MotionMode::None));
        assert!(clock.animating(at(200), MotionMode::Full));
        assert!(!clock.animating(at(200), MotionMode::Balanced));

        assert!(!clock.animating(at(1749), MotionMode::Full));
        assert!(clock.animating(at(1750), MotionMode::Full));
        assert!(!clock.animating(at(1879), MotionMode::Balanced));
        assert!(clock.animating(at(1880), MotionMode::Balanced));
        assert!(!clock.animating(at(1900), MotionMode::None));
        assert!(!clock.animating(at(2000), MotionMode::Full));
        assert!(clock.remaining(at(2000)).is_zero());
    }

    #[test]
    fn toast_clock_settled_entrance_does_not_replay_or_end_hover_pause() {
        let start = Instant::now();
        let mut clock = ToastClock::new(start, Duration::from_secs(2));
        let hover_at = start + Duration::from_millis(100);
        clock.set_hovered(true, hover_at);
        clock.settle_entrance();

        assert!(!clock.animating(hover_at, MotionMode::Full));
        let resumed_at = start + Duration::from_secs(5);
        assert_eq!(clock.remaining(resumed_at), Duration::from_millis(1900));
        clock.set_hovered(false, resumed_at);
        assert!(clock.animating(
            resumed_at + Duration::from_millis(1800),
            MotionMode::Balanced,
        ));
    }
}
