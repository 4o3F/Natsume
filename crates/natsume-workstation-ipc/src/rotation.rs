//! Absolute presentation time. A delayed frame never shifts the next cycle.
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};
use zbus::Type;

const CYCLE: i64 = 30_000;
const HALF: i64 = CYCLE / 2;
const FADE: i64 = 600;
const PAGE: i64 = 9_000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct WaitingRotation {
    pub enabled: bool,
    pub photo_path: Option<String>,
    pub clock_offset_ms: i64,
    pub announcement_epoch_ms: i64,
}

impl WaitingRotation {
    #[must_use]
    pub fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
            .unwrap_or_default()
            .saturating_add(self.clock_offset_ms)
    }

    #[must_use]
    pub fn photo_opacity(&self, now_ms: i64) -> f32 {
        if !self.enabled {
            return 0.0;
        }
        let phase = now_ms.rem_euclid(CYCLE);
        let elapsed = (phase % HALF - (HALF - FADE)).max(0);
        let fraction = f32::from(u16::try_from(elapsed).unwrap_or_default()) / 600.0;
        let weight = fraction * fraction * (3.0 - 2.0 * fraction);
        if phase < HALF { weight } else { 1.0 - weight }
    }

    #[must_use]
    pub fn next_transition_ms(&self, now_ms: i64) -> u64 {
        u64::try_from(HALF - FADE - now_ms.rem_euclid(HALF)).unwrap_or_default()
    }

    fn announcement_elapsed(&self, now_ms: i64) -> i64 {
        now_ms.saturating_sub(self.announcement_epoch_ms).max(0)
    }

    #[must_use]
    pub fn announcement_page(&self, now_ms: i64, pages: usize) -> usize {
        let page = self.announcement_elapsed(now_ms) / PAGE;
        usize::try_from(page).unwrap_or_default() % pages.max(1)
    }

    #[must_use]
    pub fn next_page_ms(&self, now_ms: i64) -> u64 {
        (PAGE - self.announcement_elapsed(now_ms) % PAGE).unsigned_abs()
    }
}

#[cfg(test)]
mod tests {
    use super::WaitingRotation;

    #[test]
    fn independent_starts_follow_the_same_absolute_cycle() {
        let rotation = WaitingRotation {
            enabled: true,
            ..Default::default()
        };
        for (time, weight, delay) in [
            (0, 0., 14400),
            (14400, 0., 0),
            (14700, 0.5, 0),
            (15000, 1., 14400),
            (29400, 1., 0),
            (29700, 0.5, 0),
            (30000, 0., 14400),
        ] {
            for base in [-30000, 0, 1_800_000_000_000] {
                assert!((rotation.photo_opacity(base + time) - weight).abs() < f32::EPSILON);
                assert_eq!(rotation.next_transition_ms(base + time), delay);
            }
        }
        assert!(WaitingRotation::default().photo_opacity(20000).abs() < f32::EPSILON);
    }

    #[test]
    fn pages_follow_publication_even_with_rotation_disabled() {
        let rotation = WaitingRotation {
            announcement_epoch_ms: 1234,
            ..Default::default()
        };
        assert_eq!(rotation.announcement_page(1233, 3), 0);
        assert_eq!(rotation.next_page_ms(10233), 1);
        assert_eq!(rotation.announcement_page(10234, 3), 1);
        assert_eq!(rotation.announcement_page(28234, 3), 0);
        assert_eq!(rotation.announcement_page(10234, 0), 0);
    }
}
