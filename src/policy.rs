// SPDX-License-Identifier: MIT
//! Wake decisions. Three questions per wake: is a check-in due, did the pixels change, is a refresh due anyway?

use crate::settings::Settings;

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
    Maintenance,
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
    /// Consecutive panic, watchdog or brownout restarts including this one.
    pub abnormal_streak: u8,
    /// Running an OTA image that has not been confirmed yet.
    pub unverified_image: bool,
    /// That image came from the relay and confirms itself with a check-in at boot, not in maintenance.
    pub relay_trial: bool,
    /// The display has a relay.
    pub bound: bool,
    pub settings: &'a Settings,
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
    if ctx.unverified_image || ctx.settings.stay_awake {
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
        Start::Timer | Start::Button => match ctx.since_refresh_s {
            Some(elapsed) if elapsed < u64::from(ctx.settings.maintenance_refresh_s) => Plan::Sleep,
            _ => Plan::Show(Screen::Best, Reason::Maintenance),
        },
    }
}

/// Whether this wake also checks in with the relay, before any panel refresh in the plan. Explicit plans that own the
/// radio or the panel for long, and crash loops, skip it.
pub fn checks_in(ctx: &Context<'_>, plan: Plan) -> bool {
    ctx.bound
        && ctx.abnormal_streak <= MAX_ABNORMAL_REDRAWS
        && matches!(plan, Plan::Show(Screen::Best, _) | Plan::Sleep)
}

/// Seconds to sleep: the next check-in with jitter, or earlier if the maintenance refresh falls due first.
/// After repeated abnormal restarts back off to an hour.
pub fn sleep_seconds(settings: &Settings, since_refresh_s: Option<u64>, abnormal_streak: u8, random: u32) -> u64 {
    if abnormal_streak > MAX_ABNORMAL_REDRAWS {
        return 3600;
    }
    let jitter = if settings.checkin_jitter_s == 0 {
        0
    } else {
        u64::from(random % (settings.checkin_jitter_s + 1))
    };
    let checkin = u64::from(settings.checkin_s()) + jitter;
    let refresh = u64::from(settings.maintenance_refresh_s).saturating_sub(since_refresh_s.unwrap_or(0));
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
            abnormal_streak: 0,
            unverified_image: false,
            relay_trial: false,
            bound: true,
            settings,
        }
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
        assert_eq!(
            plan(&ctx(Start::Timer, Gesture::None, Some(86400), &s)),
            Plan::Show(Screen::Best, Reason::Maintenance)
        );
        // Unknown elapsed time after sleep is treated as due.
        assert_eq!(
            plan(&ctx(Start::Timer, Gesture::None, None, &s)),
            Plan::Show(Screen::Best, Reason::Maintenance)
        );
        assert_eq!(plan(&ctx(Start::Button, Gesture::CheckIn, Some(1), &s)), Plan::CheckIn);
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
        assert_eq!(sleep_seconds(&s, None, 3, 0), 3600);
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

    #[test]
    fn sleep_is_bounded_by_checkin_and_refresh() {
        let s = Settings::default();
        assert_eq!(sleep_seconds(&s, Some(0), 0, 0), 1800);
        assert_eq!(sleep_seconds(&s, Some(0), 0, 121), 1800);
        assert_eq!(sleep_seconds(&s, Some(0), 0, 120), 1920);
        assert_eq!(sleep_seconds(&s, Some(86000), 0, 0), 400);
        assert_eq!(sleep_seconds(&s, Some(90000), 0, 0), 10);
    }
}
