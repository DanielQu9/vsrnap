use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Suspend,
    Restore,
}

pub struct Hysteresis {
    high: f64,
    low: f64,
    high_hold: Duration,
    low_hold: Duration,
    max_gap: Duration,
    streak: Option<(Action, Instant, Instant)>,
}

impl Hysteresis {
    pub fn new(high: f64, low: f64, high_hold: Duration, low_hold: Duration, interval: Duration) -> Self {
        Self {
            high,
            low,
            high_hold,
            low_hold,
            max_gap: interval * 3,
            streak: None,
        }
    }

    pub fn reset(&mut self) {
        self.streak = None;
    }

    pub fn sample(&mut self, now: Instant, load: f64, suspended: bool) -> Option<Action> {
        let (action, hold) = if !suspended && load >= self.high {
            (Action::Suspend, self.high_hold)
        } else if suspended && load <= self.low {
            (Action::Restore, self.low_hold)
        } else {
            self.reset();
            return None;
        };

        let since = match self.streak {
            Some((previous, since, last)) if previous == action && now - last <= self.max_gap => {
                since
            }
            _ => now,
        };
        if now - since >= hold {
            self.reset();
            Some(action)
        } else {
            self.streak = Some((action, since, now));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_thresholds_require_continuous_load() {
        let second = Duration::from_secs(1);
        let start = Instant::now();
        let mut policy = Hysteresis::new(80.0, 50.0, second, second * 2, second);
        let mut sample =
            |at, load, suspended| policy.sample(start + second * at, load, suspended);
        assert_eq!(sample(0, 80.0, false), None);
        assert_eq!(sample(1, 79.0, false), None);
        assert_eq!(sample(2, 90.0, false), None);
        assert_eq!(sample(3, 80.0, false), Some(Action::Suspend));
        assert_eq!(sample(4, 50.0, true), None);
        assert_eq!(sample(5, 51.0, true), None);
        assert_eq!(sample(6, 50.0, true), None);
        assert_eq!(sample(7, 45.0, true), None);
        assert_eq!(sample(8, 50.0, true), Some(Action::Restore));
    }

    #[test]
    fn missing_samples_and_long_gaps_break_a_streak() {
        let second = Duration::from_secs(1);
        let start = Instant::now();
        let mut policy = Hysteresis::new(80.0, 50.0, second, second * 2, second);
        assert_eq!(policy.sample(start, 90.0, false), None);
        policy.reset();
        assert_eq!(policy.sample(start + second, 90.0, false), None);
        assert_eq!(policy.sample(start + second * 10, 90.0, false), None);
        assert_eq!(policy.sample(start + second * 11, 90.0, false), Some(Action::Suspend));
    }
}
