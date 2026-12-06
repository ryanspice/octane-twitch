//! Filter Magic Remote motion before it can change focus or extend the playback controls.

#[derive(Default)]
pub struct PointerMotion {
    last: Option<(f32, f32)>,
}

impl PointerMotion {
    /// Positions are in the 1920x1080 UI coordinate system. Keep the last accepted position
    /// so slow, deliberate movement can cross the threshold over several events.
    pub fn accept(&mut self, x: f32, y: f32, click: bool) -> bool {
        const MIN_MOVE: f32 = 4.0;
        if !click && self.last.is_some_and(|(px, py)| (x - px).abs() < MIN_MOVE && (y - py).abs() < MIN_MOVE) {
            return false;
        }
        self.last = Some((x, y));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::PointerMotion;

    #[test]
    fn idle_or_jitter_does_not_reclaim_focus_after_navigation() {
        let mut motion = PointerMotion::default();
        assert!(motion.accept(600.0, 60.0, false));
        // D-pad or wheel moves the selection away while the pointer stays over the menu.
        for y in [60.0, 62.0, 59.0, 61.0, 60.0] {
            assert!(!motion.accept(600.0, y, false));
        }
        assert!(motion.accept(600.0, 60.0, true));
    }

    #[test]
    fn slow_motion_accumulates_from_the_last_accepted_position() {
        let mut motion = PointerMotion::default();
        assert!(motion.accept(10.0, 20.0, false));
        assert!(!motion.accept(12.0, 20.0, false));
        assert!(motion.accept(14.0, 20.0, false));
        assert!(motion.accept(14.0, 24.0, false));
        assert!(motion.accept(15.0, 25.0, true));
        assert!(!motion.accept(15.0, 25.0, false));
    }
}
