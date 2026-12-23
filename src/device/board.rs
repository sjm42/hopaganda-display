// SPDX-License-Identifier: MIT
//! Buttons (active low), the inverted LED and the buzzer.
use super::*;
use crate::policy::Held;
use esp_idf_svc::hal::{
    gpio::{Input, Output},
    ledc::{LedcDriver, LedcTimerDriver, config::TimerConfig},
};

pub(super) const GREEN: u8 = 3;
pub(super) const MIDDLE: u8 = 4;
pub(super) const LEFT: u8 = 5;

pub(super) struct Board {
    green: PinDriver<'static, Input>,
    middle: PinDriver<'static, Input>,
    left: PinDriver<'static, Input>,
    led: PinDriver<'static, Output>,
    buzzer: Option<LedcDriver<'static>>,
    pub sounds: bool,
}

pub(super) struct Pins {
    pub green: esp_idf_svc::hal::gpio::Gpio3<'static>,
    pub middle: esp_idf_svc::hal::gpio::Gpio4<'static>,
    pub left: esp_idf_svc::hal::gpio::Gpio5<'static>,
    pub led: esp_idf_svc::hal::gpio::Gpio6<'static>,
    pub buzzer: esp_idf_svc::hal::gpio::Gpio45<'static>,
    pub timer: esp_idf_svc::hal::ledc::TIMER0<'static>,
    pub channel: esp_idf_svc::hal::ledc::CHANNEL0<'static>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Buttons {
    pub green: bool,
    pub middle: bool,
    pub left: bool,
}

impl Buttons {
    pub fn any(self) -> bool {
        self.green || self.middle || self.left
    }
}

impl Board {
    pub fn new(p: Pins) -> anyhow::Result<Self> {
        let mut led = PinDriver::output(p.led)?;
        led.set_high()?;
        // A missing buzzer is not fatal.
        let buzzer = LedcTimerDriver::new(p.timer, &TimerConfig::new().frequency(2700.Hz()))
            .and_then(|timer| LedcDriver::new(p.channel, timer, p.buzzer))
            .and_then(|mut driver| driver.set_duty(0).map(|_| driver))
            .ok();
        Ok(Self {
            green: PinDriver::input(p.green, Pull::Up)?,
            middle: PinDriver::input(p.middle, Pull::Up)?,
            left: PinDriver::input(p.left, Pull::Up)?,
            led,
            buzzer,
            sounds: true,
        })
    }

    pub fn buttons(&self) -> Buttons {
        Buttons {
            green: self.green.is_low(),
            middle: self.middle.is_low(),
            left: self.left.is_low(),
        }
    }

    pub fn led(&mut self, on: bool) {
        let _ = if on { self.led.set_low() } else { self.led.set_high() };
    }

    pub fn beep(&mut self, ms: u64) {
        if !self.sounds {
            wait(ms);
            return;
        }
        if let Some(buzzer) = &mut self.buzzer {
            let half = buzzer.get_max_duty() / 2;
            let _ = buzzer.set_duty(half);
            wait(ms);
            let _ = buzzer.set_duty(0);
        }
    }

    /// Short confirmation pattern: `count` beeps with LED flashes.
    pub fn signal(&mut self, count: u32) {
        for _ in 0..count {
            self.led(true);
            self.beep(70);
            self.led(false);
            wait(90);
        }
    }

    /// Measure a gesture that is already in progress. `woke` marks buttons that triggered the wake even if they were
    /// released before the firmware could sample them, `boot_ms` after the press. Gives up after the reset threshold.
    pub fn measure(&mut self, woke: Buttons, boot_ms: u32) -> Held {
        let mut held = Held::default();
        let start = millis();
        let mut seen = woke;
        let mut last = start;
        let mut first = true;
        loop {
            let now = millis();
            let b = self.buttons();
            let step = (now - last) as u32;
            last = now;
            // A button that woke the chip and is still down at the first sample has been held since before the
            // application started. Credit that boot time, so a long press does not need the boot added on top.
            let boot = |woken: bool| if first && woken { boot_ms } else { 0 };
            seen.green |= b.green;
            seen.middle |= b.middle;
            seen.left |= b.left;
            if b.green {
                held.green += step + boot(woke.green);
            }
            if b.middle {
                held.middle += step + boot(woke.middle);
            }
            if b.left {
                held.left += step + boot(woke.left);
            }
            if b.middle && b.left {
                let step = step + boot(woke.middle || woke.left);
                held.together += step;
                // Feedback at the maintenance and reset thresholds.
                let before = held.together - step;
                if before < crate::policy::MAINTENANCE_MS && held.together >= crate::policy::MAINTENANCE_MS {
                    self.signal(1);
                }
                if before < crate::policy::RESET_MS && held.together >= crate::policy::RESET_MS {
                    self.signal(3);
                }
            }
            if !b.any() || held.together > crate::policy::RESET_MS + 500 || now - start > 15_000 {
                break;
            }
            first = false;
            feed_watchdog();
            wait(20);
        }
        // A button that woke the device but was already released counts as a short press.
        for (pressed, time) in [
            (seen.green, &mut held.green),
            (seen.middle, &mut held.middle),
            (seen.left, &mut held.left),
        ] {
            if pressed && *time == 0 {
                *time = 1;
            }
        }
        held
    }

    /// Wait up to `ms` for a fresh green press.
    pub fn wait_green(&mut self, ms: u64) -> bool {
        let start = millis();
        let mut released = !self.buttons().green;
        while millis() - start < ms {
            let green = self.buttons().green;
            if released && green {
                return true;
            }
            released |= !green;
            self.led((millis() / 200).is_multiple_of(2));
            feed_watchdog();
            wait(20);
        }
        self.led(false);
        false
    }
}
