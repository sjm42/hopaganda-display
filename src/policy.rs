// SPDX-License-Identifier: MIT
//! Wake decisions. Three questions per wake: is a check-in due, did the pixels change, is a refresh due anyway?

use crate::{
    settings::Settings,
    status::{self, Moment},
};

/// Why the firmware is running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// Genuine power-up.
    PowerOn,
    /// Software reset, OTA restart or an unknown cause.
    Reset,
    /// Panic, watchdog or brownout.
    Abnormal,
    /// Deep-sleep timer.
    Timer,
    /// Deep-sleep button wake.
    Button,
}

/// How long each button was held, in milliseconds. Zero means not pressed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub green: u32,
    pub middle: u32,
    pub left: u32,
    /// Time left and middle were down together.
    pub together: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gesture {
    None,
    /// Green short: immediate check-in, or enrollment on an unpaired display.
    CheckIn,
    /// Green long: full local redraw.
    Redraw,
    /// Middle: diagnostics screen.
    Diagnostics,
    /// Left: return to content.
    Content,
    /// Left and middle together for 3 s.
    Maintenance,
    /// Left and middle together for 10 s, then confirm with green.
    Reset,
}

pub const LONG_MS: u32 = 1500;
pub const MAINTENANCE_MS: u32 = 3000;
pub const RESET_MS: u32 = 10_000;

pub fn gesture(held: Held) -> Gesture {
    if held.together >= RESET_MS {
        Gesture::Reset
    } else if held.together >= MAINTENANCE_MS {
        Gesture::Maintenance
    } else if held.together > 0 {
        // A short combination is ambiguous; ignore it rather than guess.
        Gesture::None
    } else if held.green >= LONG_MS {
        Gesture::Redraw
    } else if held.green > 0 {
        Gesture::CheckIn
    } else if held.middle > 0 {
        Gesture::Diagnostics
    } else if held.left > 0 {
        Gesture::Content
    } else {
        Gesture::None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    /// The stored frame if valid, otherwise identification or the invalid-image notice.
    Best,
    Diagnostics,
    TestPattern,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    PowerUp,
    Recovery,
    Manual,
    /// The daily refresh at the configured local hour.
    Daily,
    Upload,
    Reset,
    /// A frame delivered by the relay.
    Delivery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    Show(Screen, Reason),
    /// Start maintenance Wi-Fi and HTTP, after one redraw of the best image when the restart calls for it.
    Maintenance(Option<Reason>),
    /// Wait for a green press to confirm the reset.
    ConfirmReset,
    /// Check in with the relay now and signal the result. Needs a binding.
    CheckIn,
    /// Show a pairing code and wait for an enrolling relay. Only for an unpaired display.
    Enroll,
    Sleep,
}

pub struct Context<'a> {
    pub start: Start,
    pub gesture: Gesture,
    /// Seconds since the last physical refresh, if known across sleep.
    pub since_refresh_s: Option<u64>,
    /// The calendar clock, once NTP or the relay has set it.
    pub clock: Option<Clock>,
    /// Consecutive panic, watchdog or brownout restarts including this one.
    pub abnormal_streak: u8,
    /// Running an OTA image that has not been confirmed yet.
    pub unverified_image: bool,
    /// That image came from the relay and confirms itself with a check-in at boot, not in maintenance.
    pub relay_trial: bool,
    /// The display has a relay.
    pub bound: bool,
    /// On battery below [`AWAKE_MIN_MV`].
    pub low_battery: bool,
    pub settings: &'a Settings,
}

/// Below this a display on battery no longer stays awake on its own: it sleeps until a button wakes it.
pub const AWAKE_MIN_MV: u16 = 3500;

/// On battery power below [`AWAKE_MIN_MV`]. An unknown voltage or power source is not low.
pub fn low_battery(battery_mv: Option<u16>, power: Option<hopaganda_proto::link::Power>) -> bool {
    !power.is_some_and(hopaganda_proto::link::Power::external) && battery_mv.is_some_and(|mv| mv < AWAKE_MIN_MV)
}

/// Whether the display stays in maintenance instead of sleeping: the stay-awake setting, or Wi-Fi without a relay. A
/// display with Wi-Fi but no relay is being deployed or was just removed, and someone is working on it; it stays
/// reachable until its battery runs low.
pub fn stays_awake(settings: &Settings, bound: bool, low_battery: bool) -> bool {
    settings.stay_awake || (!bound && !settings.profiles.is_empty() && !low_battery)
}

/// Sleep with no timer wake, only a button: a display without a relay whose battery ran low. It has nothing to check
/// in for, and each wake would cost charge.
pub fn button_wake_only(bound: bool, low_battery: bool) -> bool {
    !bound && low_battery
}

/// Panic, watchdog and brownout restarts allowed to redraw before the panel is left alone.
pub const MAX_ABNORMAL_REDRAWS: u8 = 2;

pub fn plan(ctx: &Context<'_>) -> Plan {
    // A real restart owes one redraw of the best image, even when the firmware then stays in maintenance.
    let startup = match ctx.start {
        Start::PowerOn | Start::Reset => Some(Reason::PowerUp),
        Start::Abnormal if ctx.abnormal_streak <= MAX_ABNORMAL_REDRAWS => Some(Reason::Recovery),
        _ => None,
    };
    if ctx.relay_trial {
        // The restart into a relay-delivered image is no reason to redraw: the panel still shows the right image.
        return if ctx.settings.stay_awake {
            Plan::Maintenance(None)
        } else {
            Plan::Sleep
        };
    }
    if ctx.unverified_image {
        return Plan::Maintenance(startup);
    }
    // A display that stays awake can still be reset.
    if ctx.gesture == Gesture::Reset {
        return Plan::ConfirmReset;
    }
    if stays_awake(ctx.settings, ctx.bound, ctx.low_battery) {
        return Plan::Maintenance(startup);
    }
    match ctx.gesture {
        Gesture::Reset => return Plan::ConfirmReset,
        // The access screen replaces the panel at once; the best image returns when maintenance ends.
        Gesture::Maintenance => return Plan::Maintenance(None),
        Gesture::Redraw | Gesture::Content => return Plan::Show(Screen::Best, Reason::Manual),
        Gesture::Diagnostics => return Plan::Show(Screen::Diagnostics, Reason::Manual),
        Gesture::CheckIn if ctx.bound => return Plan::CheckIn,
        Gesture::CheckIn => return Plan::Enroll,
        Gesture::None => {}
    }
    match ctx.start {
        // Only a genuine power-up offers enrollment unprompted. Resets and timer wakes never do.
        Start::PowerOn if !ctx.bound => Plan::Enroll,
        // One full redraw of the best available image after a real restart.
        Start::PowerOn | Start::Reset => Plan::Show(Screen::Best, Reason::PowerUp),
        Start::Abnormal if ctx.abnormal_streak <= MAX_ABNORMAL_REDRAWS => Plan::Show(Screen::Best, Reason::Recovery),
        Start::Abnormal => Plan::Sleep,
        Start::Timer | Start::Button if refresh_due(ctx) => Plan::Show(Screen::Best, Reason::Daily),
        Start::Timer | Start::Button => Plan::Sleep,
    }
}

/// Whether to wait for the next check-in awake instead of in deep sleep: on external power, which cannot wake the display
/// when it goes. `power` is a fresh reading. A crash loop sleeps, as its long pause must not depend on running code.
pub fn waits_awake(power: Option<hopaganda_proto::link::Power>, abnormal_streak: u8) -> bool {
    power.is_some_and(hopaganda_proto::link::Power::external) && abnormal_streak <= MAX_ABNORMAL_REDRAWS
}

/// Whether this wake also checks in with the relay, before any panel refresh in the plan. Explicit plans that own the
/// radio or the panel for long, and crash loops, skip it.
pub fn checks_in(ctx: &Context<'_>, plan: Plan) -> bool {
    ctx.bound
        && ctx.abnormal_streak <= MAX_ABNORMAL_REDRAWS
        && matches!(plan, Plan::Show(Screen::Best, _) | Plan::Sleep)
}

/// The calendar time at a wake, and the last physical refresh in UTC seconds when known across sleep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    pub now: Moment,
    pub last_refresh: Option<u64>,
}

/// Without a calendar clock the daily refresh falls back to this long after the last one.
pub const DAY_S: u64 = 86_400;

/// Whether the daily refresh is due: its local hour passed since the last refresh, or without a calendar clock a day
/// went by. An unknown last refresh counts as due.
fn refresh_due(ctx: &Context<'_>) -> bool {
    match (ctx.clock, ctx.since_refresh_s) {
        (
            Some(Clock {
                now,
                last_refresh: Some(last),
            }),
            _,
        ) => status::refresh_due(now, last, ctx.settings.refresh_hour),
        (_, Some(elapsed)) => elapsed >= DAY_S,
        (_, None) => true,
    }
}

/// The first early check-in after pairing without content, in seconds.
pub const FIRST_FOLLOW_UP_S: u32 = 30;

/// The next early check-in while a newly paired display waits for its first frame: 30 s, then doubling up to the
/// regular interval. A relay serves nothing until the display is approved, which pairing from Politburo does within
/// seconds and a despot approving by hand may do much later. `None` once the regular interval is reached.
pub fn next_follow_up(previous_s: u32, checkin_s: u32) -> Option<u32> {
    let next = if previous_s == 0 {
        FIRST_FOLLOW_UP_S
    } else {
        previous_s.saturating_mul(2)
    };
    (next < checkin_s).then_some(next)
}

/// Seconds to sleep: the next check-in with jitter, or earlier if the daily refresh falls due first. After repeated
/// abnormal restarts back off to an hour.
pub fn sleep_seconds(
    settings: &Settings,
    external: bool,
    now: Option<Moment>,
    since_refresh_s: Option<u64>,
    abnormal_streak: u8,
    random: u32,
) -> u64 {
    if abnormal_streak > MAX_ABNORMAL_REDRAWS {
        return 3600;
    }
    let jitter = if settings.checkin_jitter_s == 0 {
        0
    } else {
        u64::from(random % (settings.checkin_jitter_s + 1))
    };
    let checkin = u64::from(settings.checkin_s(external)) + jitter;
    let refresh = match now {
        Some(now) => status::next_refresh(now, settings.refresh_hour).saturating_sub(now.utc),
        None => DAY_S.saturating_sub(since_refresh_s.unwrap_or(0)),
    };
    checkin.min(refresh.max(10))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(start: Start, gesture: Gesture, since: Option<u64>, settings: &Settings) -> Context<'_> {
        Context {
            start,
            gesture,
            since_refresh_s: since,
            clock: None,
            abnormal_streak: 0,
            unverified_image: false,
            relay_trial: false,
            bound: true,
            low_battery: false,
            settings,
        }
    }

    #[test]
    fn external_power_keeps_the_display_awake() {
        use hopaganda_proto::link::Power;
        for power in [Power::Charging, Power::Charged, Power::External] {
            assert!(waits_awake(Some(power), 0) && waits_awake(Some(power), MAX_ABNORMAL_REDRAWS));
            // A crash loop pauses in deep sleep.
            assert!(!waits_awake(Some(power), MAX_ABNORMAL_REDRAWS + 1));
        }
        assert!(!waits_awake(Some(Power::Battery), 0));
        // The charger does not answer.
        assert!(!waits_awake(None, 0));
    }

    #[test]
    fn gestures() {
        let held = |green, middle, left, together| Held {
            green,
            middle,
            left,
            together,
        };
        assert_eq!(gesture(held(0, 0, 0, 0)), Gesture::None);
        assert_eq!(gesture(held(200, 0, 0, 0)), Gesture::CheckIn);
        assert_eq!(gesture(held(2000, 0, 0, 0)), Gesture::Redraw);
        assert_eq!(gesture(held(0, 100, 0, 0)), Gesture::Diagnostics);
        assert_eq!(gesture(held(0, 0, 100, 0)), Gesture::Content);
        assert_eq!(gesture(held(0, 3500, 3500, 3200)), Gesture::Maintenance);
        assert_eq!(gesture(held(0, 11000, 11000, 10500)), Gesture::Reset);
        assert_eq!(gesture(held(0, 500, 500, 400)), Gesture::None);
    }

    #[test]
    fn power_on_redraws_once_and_timer_waits() {
        let s = Settings::default();
        assert_eq!(
            plan(&ctx(Start::PowerOn, Gesture::None, None, &s)),
            Plan::Show(Screen::Best, Reason::PowerUp)
        );
        assert_eq!(plan(&ctx(Start::Timer, Gesture::None, Some(60), &s)), Plan::Sleep);
        // Without a calendar clock: a day after the last refresh, or at once when that is unknown.
        assert_eq!(
            plan(&ctx(Start::Timer, Gesture::None, Some(86400), &s)),
            Plan::Show(Screen::Best, Reason::Daily)
        );
        assert_eq!(
            plan(&ctx(Start::Timer, Gesture::None, None, &s)),
            Plan::Show(Screen::Best, Reason::Daily)
        );
        assert_eq!(plan(&ctx(Start::Button, Gesture::CheckIn, Some(1), &s)), Plan::CheckIn);
    }

    #[test]
    fn a_display_with_wifi_but_no_relay_stays_awake_until_its_battery_runs_low() {
        let s = Settings {
            profiles: vec![hopaganda_proto::settings::Profile {
                ssid: "Site".into(),
                password: "password1".into(),
            }],
            ..Settings::default()
        };
        let mut c = ctx(Start::Timer, Gesture::None, Some(60), &s);
        c.bound = false;
        assert_eq!(plan(&c), Plan::Maintenance(None));
        c.start = Start::PowerOn;
        assert_eq!(plan(&c), Plan::Maintenance(Some(Reason::PowerUp)));
        // It can still be reset.
        c.gesture = Gesture::Reset;
        assert_eq!(plan(&c), Plan::ConfirmReset);
        c.gesture = Gesture::None;
        // A low battery ends it: the display sleeps and wakes only on a button.
        c.low_battery = true;
        assert_eq!(plan(&c), Plan::Enroll);
        assert!(button_wake_only(false, true));
        assert!(!button_wake_only(true, true));
        // A display with a relay keeps its ordinary cycle.
        c.low_battery = false;
        c.bound = true;
        assert_eq!(plan(&c), Plan::Show(Screen::Best, Reason::PowerUp));
        // The threshold, and external power, which is never low.
        use hopaganda_proto::link::Power;
        assert!(low_battery(Some(3499), Some(Power::Battery)));
        assert!(!low_battery(Some(3500), Some(Power::Battery)));
        assert!(!low_battery(Some(3300), Some(Power::Charging)));
        assert!(low_battery(Some(3300), None));
        assert!(!low_battery(None, Some(Power::Battery)));
    }

    #[test]
    fn only_an_unpaired_display_enrolls_and_only_when_asked_or_powered_up() {
        let s = Settings::default();
        let mut c = ctx(Start::PowerOn, Gesture::None, None, &s);
        c.bound = false;
        assert_eq!(plan(&c), Plan::Enroll);
        c.start = Start::Button;
        c.gesture = Gesture::CheckIn;
        assert_eq!(plan(&c), Plan::Enroll);
        // Resets and timers never start enrollment on their own.
        c.gesture = Gesture::None;
        for start in [Start::Reset, Start::Timer] {
            c.start = start;
            assert_ne!(plan(&c), Plan::Enroll);
        }
        // An unpaired display never checks in.
        assert!(!checks_in(&c, Plan::Sleep));
        // A paired display checks in on ordinary wakes, before a refresh, but not around explicit local work.
        let mut c = ctx(Start::Timer, Gesture::None, Some(60), &s);
        assert!(checks_in(&c, plan(&c)));
        c.start = Start::PowerOn;
        assert_eq!(plan(&c), Plan::Show(Screen::Best, Reason::PowerUp));
        assert!(checks_in(&c, plan(&c)));
        assert!(!checks_in(&c, Plan::Show(Screen::Diagnostics, Reason::Manual)));
        assert!(!checks_in(&c, Plan::Maintenance(None)));
        assert!(!checks_in(&c, Plan::CheckIn));
        c.abnormal_streak = 3;
        assert!(!checks_in(&c, Plan::Sleep));
    }

    #[test]
    fn abnormal_restarts_stop_redrawing() {
        let s = Settings::default();
        let mut c = ctx(Start::Abnormal, Gesture::None, None, &s);
        c.abnormal_streak = 1;
        assert_eq!(plan(&c), Plan::Show(Screen::Best, Reason::Recovery));
        c.abnormal_streak = 3;
        assert_eq!(plan(&c), Plan::Sleep);
        assert_eq!(sleep_seconds(&s, false, None, None, 3, 0), 3600);
        // A display awaiting its first frame checks in early, doubling up to the regular interval.
        let follow_ups: Vec<u32> =
            std::iter::successors(next_follow_up(0, 1800), |&s| next_follow_up(s, 1800)).collect();
        assert_eq!(follow_ups, [30, 60, 120, 240, 480, 960]);
        assert_eq!(next_follow_up(0, 30), None);
        assert_eq!(next_follow_up(u32::MAX, u32::MAX), None);
    }

    #[test]
    fn unverified_image_and_development_stay_awake() {
        let mut s = Settings::default();
        let mut c = ctx(Start::Reset, Gesture::None, None, &s);
        c.unverified_image = true;
        assert_eq!(plan(&c), Plan::Maintenance(Some(Reason::PowerUp)));
        // An image from the relay confirms itself by checking in, without a redraw or maintenance.
        c.relay_trial = true;
        assert_eq!(plan(&c), Plan::Sleep);
        assert!(checks_in(&c, Plan::Sleep));
        assert_eq!(
            plan(&ctx(Start::PowerOn, Gesture::Maintenance, None, &s)),
            Plan::Maintenance(None)
        );
        s.stay_awake = true;
        assert_eq!(
            plan(&ctx(Start::Timer, Gesture::None, Some(1), &s)),
            Plan::Maintenance(None)
        );
        assert_eq!(
            plan(&ctx(Start::PowerOn, Gesture::None, None, &s)),
            Plan::Maintenance(Some(Reason::PowerUp))
        );
    }

    /// 2026-12-19 12:05:00 UTC, 14:05 in Helsinki.
    const NOON: u64 = 1_797_681_900;

    #[test]
    fn the_daily_refresh_follows_the_local_hour() {
        let s = Settings::default();
        let at = |utc, last| {
            let mut c = ctx(Start::Timer, Gesture::None, Some(utc - last), &s);
            c.clock = Some(Clock {
                now: Moment { utc, offset_min: 120 },
                last_refresh: Some(last),
            });
            plan(&c)
        };
        // Refreshed at 14:05 yesterday: due after 03:00 today, whatever the 24-hour count says.
        assert_eq!(at(NOON, NOON - 86_400), Plan::Show(Screen::Best, Reason::Daily));
        // Refreshed at 04:00 today: not due until 03:00 tomorrow.
        assert_eq!(at(NOON, NOON - 10 * 3600 - 5 * 60), Plan::Sleep);
        // At 02:59 tomorrow still not due, at 03:00 due.
        let three = NOON + 12 * 3600 + 55 * 60;
        assert_eq!(at(three - 60, NOON - 10 * 3600), Plan::Sleep);
        assert_eq!(at(three, NOON - 10 * 3600), Plan::Show(Screen::Best, Reason::Daily));
    }

    #[test]
    fn sleep_is_bounded_by_checkin_and_refresh() {
        let s = Settings::default();
        assert_eq!(sleep_seconds(&s, false, None, Some(0), 0, 0), 1800);
        assert_eq!(sleep_seconds(&s, false, None, Some(0), 0, 121), 1800);
        assert_eq!(sleep_seconds(&s, false, None, Some(0), 0, 120), 1920);
        assert_eq!(sleep_seconds(&s, false, None, Some(86000), 0, 0), 400);
        assert_eq!(sleep_seconds(&s, false, None, Some(90000), 0, 0), 10);
        // With a clock: until 03:00 local when that comes before the check-in. 02:50 local is 00:50 UTC.
        let ten_to_three = Moment {
            utc: NOON + 12 * 3600 + 45 * 60,
            offset_min: 120,
        };
        assert_eq!(sleep_seconds(&s, false, Some(ten_to_three), Some(0), 0, 0), 600);
        let noon = Moment {
            utc: NOON,
            offset_min: 120,
        };
        assert_eq!(sleep_seconds(&s, false, Some(noon), Some(0), 0, 0), 1800);
    }

    #[test]
    fn auto_power_mode_follows_external_power() {
        let mut s = Settings {
            checkin_battery_s: 1800,
            checkin_usb_s: 300,
            checkin_jitter_s: 0,
            ..Settings::default()
        };
        assert_eq!(sleep_seconds(&s, false, None, Some(0), 0, 0), 1800);
        assert_eq!(sleep_seconds(&s, true, None, Some(0), 0, 0), 300);
        // An explicit mode ignores the charger.
        s.power_mode = crate::PowerMode::Battery;
        assert_eq!(sleep_seconds(&s, true, None, Some(0), 0, 0), 1800);
        s.power_mode = crate::PowerMode::Usb;
        assert_eq!(sleep_seconds(&s, false, None, Some(0), 0, 0), 300);
    }
}
