// SPDX-License-Identifier: MIT
//! The SY6974B battery charger, as the FrameOS project found it on the reTerminal E1002 (V1.2 schematic): I2C address
//! 0x6b on SDA GPIO39 and SCL GPIO40, with the BQ25601 register map. Read-only: no register is written, so the
//! charger keeps its own defaults and its I2C watchdog never matters.
use super::*;
use esp_idf_svc::hal::{
    gpio::{Gpio39, Gpio40},
    i2c::{I2C0, I2cConfig, I2cDriver},
    units::FromValueType,
};

const ADDRESS: u8 = 0x6b;
/// System status: VBUS_STAT, CHRG_STAT and PG_STAT.
const STATUS: u8 = 0x08;
/// VBUS_GD in bit 7.
const INPUT: u8 = 0x0a;
/// Ticks to wait for the bus, 100 ms at the default tick rate.
const TIMEOUT: u32 = 10;

/// The charger's bus, kept open for the whole wake so the state can be read again: USB may come or go while the
/// display stays awake in maintenance.
pub(super) struct Charger {
    bus: Option<I2cDriver<'static>>,
}

impl Charger {
    pub(super) fn new(i2c: I2C0<'static>, sda: Gpio39<'static>, scl: Gpio40<'static>) -> Self {
        let config = I2cConfig::new()
            .baudrate(100.kHz().into())
            .sda_enable_pullup(true)
            .scl_enable_pullup(true);
        let bus = I2cDriver::new(i2c, sda, scl, &config)
            .map_err(|e| eprintln!("Charger: no I2C bus: {e}"))
            .ok();
        Self { bus }
    }

    /// The power source and charging state, or `None` when the charger does not answer.
    pub(super) fn read(&mut self) -> Option<Power> {
        let bus = self.bus.as_mut()?;
        let (mut status, mut input) = ([0u8], [0u8]);
        let result = bus
            .write_read(ADDRESS, &[STATUS], &mut status, TIMEOUT)
            .and_then(|()| bus.write_read(ADDRESS, &[INPUT], &mut input, TIMEOUT));
        result
            .map(|()| crate::status::power(status[0], input[0]))
            .map_err(|e| eprintln!("Charger: not read: {e}"))
            .ok()
    }
}
