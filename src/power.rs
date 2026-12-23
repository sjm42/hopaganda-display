// SPDX-License-Identifier: MIT
//! When the power last changed: since when the display runs on battery and when the battery was last full.
use hopaganda_proto::link::{Power, PowerTimes};

/// Kept in system NVS and written only when something in it changes, which is a few times per charge.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PowerLog {
    /// Whether the last reading was on external power. `None` before the first.
    external: Option<bool>,
    /// The battery was full since external power came. Later top-ups do not move the time.
    filled: bool,
    times: PowerTimes,
}

impl PowerLog {
    /// Take a charger reading at `now`, in UTC seconds when the clock is set. Returns whether anything changed.
    pub fn note(&mut self, power: Power, now: Option<u64>) -> bool {
        let before = *self;
        let external = power.external();
        if self.external != Some(external) {
            // The first reading of all says nothing about when the state began. Nor does a change found while the clock
            // is not set, as after a power loss.
            let seen = self.external.is_some();
            self.external = Some(external);
            self.filled = false;
            self.times.battery_since = now.filter(|_| seen && !external);
        }
        if power == Power::Charged && !self.filled && now.is_some() {
            self.filled = true;
            self.times.full = now;
        }
        *self != before
    }

    pub fn times(&self) -> PowerTimes {
        self.times
    }

    /// The record for storage: external and filled as 0 or 1, then both times in UTC seconds, 0 when unknown.
    pub fn text(&self) -> String {
        format!(
            "{} {} {} {}",
            u8::from(self.external == Some(true)),
            u8::from(self.filled),
            self.times.battery_since.unwrap_or(0),
            self.times.full.unwrap_or(0)
        )
    }

    /// A stored record. One that does not read counts as none.
    pub fn parse(text: &str) -> Self {
        let fields: Option<Vec<u64>> = text.split(' ').map(|field| field.parse().ok()).collect();
        let Some(&[external, filled, battery_since, full]) = fields.as_deref() else {
            return Self::default();
        };
        Self {
            external: Some(external == 1),
            filled: filled == 1,
            times: PowerTimes {
                battery_since: Some(battery_since).filter(|&at| at != 0),
                full: Some(full).filter(|&at| at != 0),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn times(battery_since: Option<u64>, full: Option<u64>) -> PowerTimes {
        PowerTimes { battery_since, full }
    }

    #[test]
    fn a_charge_and_a_discharge() {
        let mut log = PowerLog::default();
        // The first reading does not tell since when.
        assert!(log.note(Power::Battery, Some(100)));
        assert_eq!(log.times(), times(None, None));
        assert!(!log.note(Power::Battery, Some(200)));
        assert!(log.note(Power::Charging, Some(300)));
        assert!(log.note(Power::Charged, Some(400)));
        assert_eq!(log.times(), times(None, Some(400)));
        // Topping up changes nothing.
        assert!(!log.note(Power::Charging, Some(500)));
        assert!(!log.note(Power::Charged, Some(600)));
        assert!(log.note(Power::Battery, Some(700)));
        assert_eq!(log.times(), times(Some(700), Some(400)));
        assert!(!log.note(Power::Battery, Some(9_000_000)));
        // Plugged in again: the last full time stays until the battery is full once more.
        assert!(log.note(Power::Charging, Some(9_000_100)));
        assert_eq!(log.times(), times(None, Some(400)));
        assert!(log.note(Power::Charged, Some(9_000_200)));
        assert_eq!(log.times(), times(None, Some(9_000_200)));
    }

    #[test]
    fn without_a_clock() {
        let mut log = PowerLog::default();
        log.note(Power::Charging, None);
        assert!(!log.note(Power::Charged, None));
        // Full is noted once the clock is set.
        assert!(log.note(Power::Charged, Some(50)));
        assert_eq!(log.times(), times(None, Some(50)));
        // A start on battery with the clock lost: the time stays unknown, even when the clock is set later.
        assert!(log.note(Power::Battery, None));
        assert!(!log.note(Power::Battery, Some(90)));
        assert_eq!(log.times(), times(None, Some(50)));
    }

    #[test]
    fn storage() {
        let mut log = PowerLog::default();
        for (power, now) in [
            (Power::Charged, None),
            (Power::Charged, Some(7)),
            (Power::Battery, Some(8)),
        ] {
            log.note(power, now);
            assert_eq!(PowerLog::parse(&log.text()), log);
        }
        for bad in ["", "1 1 5", "1 1 5 x", "1 1 5 6 7"] {
            assert_eq!(PowerLog::parse(bad), PowerLog::default());
        }
    }
}
