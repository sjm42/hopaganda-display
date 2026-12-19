// SPDX-License-Identifier: MIT
//! The status line drawn over content, `42% 0a1b2c3d4e5f #65 2026-12-19 14:05`, and the daily refresh time: battery
//! charge and power, local times and their placeholders.
use hopaganda_proto::link::Power;

/// The power state from the charger's system status (REG08) and input status (REG0A) registers, BQ25601 layout:
/// VBUS_STAT in bits 7–5 (7 is boost mode), CHRG_STAT in bits 4–3 (pre-charge, fast charge, done), PG_STAT in bit 2
/// and VBUS_GD in bit 7 of REG0A.
pub fn power(status: u8, input: u8) -> Power {
    let vbus = status >> 5;
    let charge = (status >> 3) & 3;
    let good = status & 4 != 0 || input & 0x80 != 0;
    match (vbus != 7 && good, charge) {
        (false, _) => Power::Battery,
        (true, 1 | 2) => Power::Charging,
        (true, 3) => Power::Charged,
        (true, _) => Power::External,
    }
}

/// The status line's mark after the charge: `+` charging, `=` on external power and not charging, none on battery.
fn power_mark(power: Option<Power>) -> &'static str {
    match power {
        Some(Power::Charging) => "+",
        Some(Power::Charged | Power::External) => "=",
        Some(Power::Battery) | None => "",
    }
}

/// The lower-case name for JSON.
pub fn power_name(power: Power) -> &'static str {
    match power {
        Power::Battery => "battery",
        Power::Charging => "charging",
        Power::Charged => "charged",
        Power::External => "external",
    }
}

/// Firmware updates need this much battery voltage at rest, about 45 % on Seeed's curve, unless external power is
/// present. A transfer takes minutes with the radio busy; a weak cell sags under that load.
pub const FIRMWARE_MIN_MV: u16 = 3700;

/// Whether the battery allows a firmware update: always on external power or without a reading, which says nothing,
/// otherwise from [`FIRMWARE_MIN_MV`] up.
pub fn firmware_power_ok(battery_mv: Option<u16>, power: Option<Power>) -> bool {
    power.is_some_and(Power::external) || battery_mv.is_none_or(|mv| mv >= FIRMWARE_MIN_MV)
}

/// Words for consoles and screens.
pub fn power_text(power: Option<Power>) -> &'static str {
    match power {
        Some(Power::Battery) => "on battery",
        Some(Power::Charging) => "charging",
        Some(Power::Charged) => "charged",
        Some(Power::External) => "external power, not charging",
        None => "power source unknown",
    }
}

/// Charge in percent for a battery voltage in millivolts, by straight lines between the points of Seeed's discharge
/// curve for the E10xx battery, clamped to 0–100.
pub fn battery_percent(mv: u16) -> u8 {
    // From Seeed's reTerminal E10xx ESPHome guide.
    const CURVE: [(u16, u8); 12] = [
        (3270, 0),
        (3300, 5),
        (3410, 10),
        (3490, 20),
        (3580, 30),
        (3680, 40),
        (3750, 50),
        (3800, 60),
        (3850, 70),
        (3910, 80),
        (3960, 90),
        (4150, 100),
    ];
    let Some(upper) = CURVE.iter().position(|&(point, _)| mv < point) else {
        return 100;
    };
    if upper == 0 {
        return 0;
    }
    let ((v0, p0), (v1, p1)) = (CURVE[upper - 1], CURVE[upper]);
    let span = u32::from(v1 - v0);
    let rise = u32::from(p1 - p0) * u32::from(mv - v0);
    // Rounded to the nearest percent.
    p0 + ((rise + span / 2) / span) as u8
}

/// A moment as UTC seconds and the UTC offset in force then, in minutes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Moment {
    pub utc: u64,
    pub offset_min: i16,
}

impl Moment {
    fn local(self) -> i64 {
        i64::try_from(self.utc).unwrap_or(i64::MAX) + i64::from(self.offset_min) * 60
    }

    /// `YYYY-MM-DD hh:mm` in local time.
    pub fn text(self) -> String {
        let local = self.local();
        let (year, month, day) = civil(local.div_euclid(86_400));
        let minutes = local.rem_euclid(86_400) / 60;
        format!("{year:04}-{month:02}-{day:02} {:02}:{:02}", minutes / 60, minutes % 60)
    }
}

/// The status line. Unknown values show as `--%`, `#--` and `????-??-?? ??:??`.
pub fn line(
    battery_mv: Option<u16>,
    power: Option<Power>,
    id: &str,
    revision: Option<u64>,
    updated: Option<Moment>,
) -> String {
    let battery = battery_mv.map_or_else(|| "--%".to_string(), |mv| format!("{}%", battery_percent(mv)));
    let battery = format!("{battery}{}", power_mark(power));
    let revision = revision.map_or_else(|| "#--".to_string(), |r| format!("#{r}"));
    let updated = updated.map_or_else(|| "????-??-?? ??:??".to_string(), Moment::text);
    format!("{battery} {id} {revision} {updated}")
}

/// UTC seconds of the first daily refresh at `hour` local time strictly after `now`, the UTC offset assumed
/// unchanged until then. Across a daylight saving change the refresh falls an hour early or late that one night.
pub fn next_refresh(now: Moment, hour: u8) -> u64 {
    let local = now.local();
    let today = local.div_euclid(86_400) * 86_400 + i64::from(hour) * 3600;
    let next = if today > local { today } else { today + 86_400 };
    u64::try_from(next - i64::from(now.offset_min) * 60).unwrap_or(0)
}

/// Whether a daily refresh at `hour` fell due after the last refresh at UTC second `last`: the latest refresh
/// time at or before `now` is later than `last`.
pub fn refresh_due(now: Moment, last: u64, hour: u8) -> bool {
    let latest = next_refresh(now, hour).saturating_sub(86_400);
    latest > last
}

/// Year, month and day of a day count since 1970-01-01 (Howard Hinnant's algorithm).
fn civil(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-19 12:05:00 UTC, from `date -u -d '2026-12-19 12:05' +%s`.
    const NOON: u64 = 1_797_681_900;

    #[test]
    fn battery_follows_the_curve() {
        assert_eq!(battery_percent(4200), 100);
        assert_eq!(battery_percent(4150), 100);
        assert_eq!(battery_percent(3750), 50);
        assert_eq!(battery_percent(3715), 45);
        assert_eq!(battery_percent(3270), 0);
        assert_eq!(battery_percent(3000), 0);
        assert_eq!(battery_percent(0), 0);
    }

    #[test]
    fn local_times_and_placeholders() {
        let helsinki = Moment {
            utc: NOON,
            offset_min: 120,
        };
        assert_eq!(helsinki.text(), "2026-12-19 14:05");
        let new_york = Moment {
            utc: NOON,
            offset_min: -300,
        };
        assert_eq!(new_york.text(), "2026-12-19 07:05");
        assert_eq!(
            line(Some(3700), None, "0a1b2c3d4e5f", Some(65), Some(helsinki)),
            "43% 0a1b2c3d4e5f #65 2026-12-19 14:05"
        );
        assert_eq!(
            line(None, None, "0a1b2c3d4e5f", None, None),
            "--% 0a1b2c3d4e5f #-- ????-??-?? ??:??"
        );
        let marked = |power| line(Some(3700), Some(power), "0a1b2c3d4e5f", None, None);
        assert!(marked(Power::Battery).starts_with("43% "));
        assert!(marked(Power::Charging).starts_with("43%+ "));
        assert!(marked(Power::Charged).starts_with("43%= "));
        assert!(marked(Power::External).starts_with("43%= "));
    }

    #[test]
    fn firmware_waits_for_a_charged_battery_or_external_power() {
        assert!(firmware_power_ok(Some(3700), Some(Power::Battery)));
        assert!(!firmware_power_ok(Some(3699), Some(Power::Battery)));
        assert!(!firmware_power_ok(Some(3500), None));
        assert!(firmware_power_ok(Some(3500), Some(Power::Charging)));
        assert!(firmware_power_ok(Some(3500), Some(Power::External)));
        assert!(firmware_power_ok(None, Some(Power::Battery)));
        assert!(firmware_power_ok(None, None));
    }

    #[test]
    fn charger_registers_give_the_power_state() {
        // REG08 = VBUS_STAT << 5 | CHRG_STAT << 3 | PG_STAT << 2; REG0A bit 7 is VBUS_GD.
        assert_eq!(power(0x00, 0x00), Power::Battery);
        // USB host, fast charging, power good.
        assert_eq!(power((0b001 << 5) | (0b10 << 3) | 0b100, 0x00), Power::Charging);
        // Adapter, charge done.
        assert_eq!(power((0b011 << 5) | (0b11 << 3) | 0b100, 0x00), Power::Charged);
        // Adapter, not charging: no battery, a fault or a temperature limit.
        assert_eq!(power((0b010 << 5) | 0b100, 0x00), Power::External);
        // Boost mode feeds VBUS from the battery: no external power.
        assert_eq!(power((0b111 << 5) | 0b100, 0x80), Power::Battery);
        // Power good not yet set, but VBUS good: pre-charge counts as charging.
        assert_eq!(power((0b001 << 5) | (0b01 << 3), 0x80), Power::Charging);
    }

    #[test]
    fn the_daily_refresh_is_at_the_local_hour() {
        let helsinki = |utc| Moment { utc, offset_min: 120 };
        // At 14:05 local, 03:00 tomorrow local is 01:00 UTC on 2026-12-20: noon + 12 h 55 min.
        assert_eq!(next_refresh(helsinki(NOON), 3), NOON + 12 * 3600 + 55 * 60);
        // At exactly 03:00 the next one is a day later.
        let three = NOON + 12 * 3600 + 55 * 60;
        assert_eq!(next_refresh(helsinki(three), 3), three + 86_400);
        // A refresh yesterday evening is due again after 03:00, one after 03:00 today is not.
        assert!(refresh_due(helsinki(NOON), NOON - 18 * 3600, 3));
        assert!(!refresh_due(helsinki(NOON), NOON - 9 * 3600, 3));
        // Hour 0 at UTC: midnight.
        let utc = Moment {
            utc: NOON,
            offset_min: 0,
        };
        assert_eq!(next_refresh(utc, 0), NOON + 11 * 3600 + 55 * 60);
    }
}
