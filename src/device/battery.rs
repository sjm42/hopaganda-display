// SPDX-License-Identifier: MIT
//! Battery voltage, as Seeed documents it for the reTerminal E10xx: GPIO21 high switches a ½ divider onto GPIO1
//! (ADC1 channel 0), read at 12 dB attenuation with ESP-IDF's curve calibration.
use super::*;
use esp_idf_svc::hal::{
    adc::{
        ADC1,
        attenuation::DB_12,
        oneshot::{
            AdcChannelDriver, AdcDriver,
            config::{AdcChannelConfig, Calibration},
        },
    },
    gpio::{Gpio1, Gpio21, PinDriver},
};

/// Samples averaged per reading.
const SAMPLES: u32 = 8;
/// Readings outside this span mean no battery or a fault, not a charge level.
const PLAUSIBLE_MV: std::ops::RangeInclusive<u32> = 2500..=4500;

/// The battery voltage in millivolts, or `None` when it cannot be read or is implausible. Call before the radio or
/// the panel draw current, which would pull the reading down.
pub(super) fn read(adc: ADC1<'static>, pin: Gpio1<'static>, enable: Gpio21<'static>) -> Option<u16> {
    let result = (|| -> anyhow::Result<u32> {
        let mut enable = PinDriver::output(enable)?;
        enable.set_high()?;
        // The divider settles within a few milliseconds.
        wait(10);
        let driver = AdcDriver::new(adc)?;
        let config = AdcChannelConfig {
            attenuation: DB_12,
            calibration: Calibration::Curve,
            ..Default::default()
        };
        let mut channel = AdcChannelDriver::new(&driver, pin, &config)?;
        let mut sum = 0;
        for _ in 0..SAMPLES {
            sum += u32::from(channel.read()?);
        }
        enable.set_low()?;
        // Twice the divided voltage.
        Ok(sum * 2 / SAMPLES)
    })();
    match result {
        Ok(mv) if PLAUSIBLE_MV.contains(&mv) => u16::try_from(mv).ok(),
        Ok(mv) => {
            println!("Battery: {mv} mV is implausible; not reported");
            None
        }
        Err(e) => {
            eprintln!("Battery: unreadable ({e})");
            None
        }
    }
}
