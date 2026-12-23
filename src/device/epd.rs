// SPDX-License-Identifier: MIT
//! ED2208-GCA panel driver for the E1002: reset, initialization, frame transfer and a full refresh.
//!
//! BUSY is active low: the controller pulls it low while working. This matches the binding's BUSY_N and Seeed's driver
//! and was confirmed on the first E1002 unit. A refresh only counts as complete when BUSY was seen asserted and then released.
use super::*;
use crate::panel::{self, INIT, command};
use esp_idf_svc::hal::{
    gpio::{AnyIOPin, Input, Output},
    spi::{
        Dma, SpiDeviceDriver, SpiDriver, SpiDriverConfig,
        config::{Config as SpiConfig, Duplex},
    },
};
use hopaganda_render::Frame;

const BUSY_WHEN_LOW: bool = true;
const CHUNK: usize = 4000;
const REFRESH_TIMEOUT_MS: u64 = 60_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PanelError {
    Bus,
    /// BUSY never asserted after the refresh command: wrong polarity, wiring or a dead controller.
    NoBusy,
    /// An E1001's panel, which this firmware cannot draw on yet.
    OtherPanel,
    /// The controller's answer fits no panel this firmware knows.
    UnknownPanel,
    /// BUSY stayed asserted past the timeout. Never treated as completion.
    Timeout,
}

pub(super) struct Epd {
    spi: SpiDeviceDriver<'static, SpiDriver<'static>>,
    dc: PinDriver<'static, Output>,
    reset: PinDriver<'static, Output>,
    busy: PinDriver<'static, Input>,
    // The SD card shares the bus. Keep its chip select released.
    _sd_cs: PinDriver<'static, Output>,
    /// The panel is an E1002's. Until then the controller is asked before drawing.
    pub known: bool,
}

pub(super) struct Pins {
    pub spi: esp_idf_svc::hal::spi::SPI2<'static>,
    pub sclk: esp_idf_svc::hal::gpio::Gpio7<'static>,
    pub mosi: esp_idf_svc::hal::gpio::Gpio9<'static>,
    pub cs: esp_idf_svc::hal::gpio::Gpio10<'static>,
    pub dc: esp_idf_svc::hal::gpio::Gpio11<'static>,
    pub reset: esp_idf_svc::hal::gpio::Gpio12<'static>,
    pub busy: esp_idf_svc::hal::gpio::Gpio13<'static>,
    pub sd_cs: esp_idf_svc::hal::gpio::Gpio14<'static>,
}

impl Epd {
    pub fn new(p: Pins) -> anyhow::Result<Self> {
        let mut sd_cs = PinDriver::output(p.sd_cs)?;
        sd_cs.set_high()?;
        let driver = SpiDriver::new(
            p.spi,
            p.sclk,
            p.mosi,
            None::<AnyIOPin>,
            &SpiDriverConfig::new().dma(Dma::Auto(CHUNK)),
        )?;
        // The controller answers on the line it is written to.
        let config = SpiConfig::new().baudrate(4.MHz().into()).duplex(Duplex::Half3Wire);
        let spi = SpiDeviceDriver::new(driver, Some(p.cs), &config)?;
        let mut reset = PinDriver::output(p.reset)?;
        reset.set_high()?;
        Ok(Self {
            spi,
            dc: PinDriver::output(p.dc)?,
            reset,
            busy: PinDriver::input(p.busy, Pull::Up)?,
            _sd_cs: sd_cs,
            known: false,
        })
    }

    fn is_busy(&self) -> bool {
        self.busy.is_low() == BUSY_WHEN_LOW
    }

    fn command(&mut self, cmd: u8, data: &[u8]) -> std::result::Result<(), PanelError> {
        self.dc.set_low().map_err(|_| PanelError::Bus)?;
        self.spi.write(&[cmd]).map_err(|_| PanelError::Bus)?;
        if !data.is_empty() {
            self.dc.set_high().map_err(|_| PanelError::Bus)?;
            for chunk in data.chunks(CHUNK) {
                self.spi.write(chunk).map_err(|_| PanelError::Bus)?;
            }
        }
        Ok(())
    }

    /// The controller's revision bytes.
    fn revision(&mut self) -> std::result::Result<[u8; panel::REVISION_BYTES], PanelError> {
        self.command(command::REVISION, &[])?;
        self.dc.set_high().map_err(|_| PanelError::Bus)?;
        let mut answer = [0; panel::REVISION_BYTES];
        self.spi.read(&mut answer).map_err(|_| PanelError::Bus)?;
        Ok(answer)
    }

    /// Wait for BUSY to release. Returns the elapsed milliseconds.
    fn wait_idle(&self, timeout_ms: u64) -> std::result::Result<u64, PanelError> {
        let start = millis();
        while self.is_busy() {
            if millis() - start > timeout_ms {
                return Err(PanelError::Timeout);
            }
            feed_watchdog();
            wait(10);
        }
        Ok(millis() - start)
    }

    /// Full refresh with one frame, then power down and deep-sleep the controller. Returns BUSY time in ms.
    pub fn show(&mut self, frame: &Frame) -> std::result::Result<u64, PanelError> {
        if frame.format() != panel::FORMAT || frame.width() != panel::WIDTH || frame.height() != panel::HEIGHT {
            return Err(PanelError::Bus);
        }
        self.reset.set_low().map_err(|_| PanelError::Bus)?;
        wait(20);
        self.reset.set_high().map_err(|_| PanelError::Bus)?;
        wait(10);
        self.wait_idle(2000)?;
        if !self.known {
            // The settings below are for the E1002's panel and could damage another.
            let revision = self.revision()?;
            println!("Panel: controller revision {revision:02x?}");
            let other = match panel::identify(&revision) {
                Some(panel::Kind::E1002) => None,
                Some(panel::Kind::E1001) => Some(PanelError::OtherPanel),
                None => Some(PanelError::UnknownPanel),
            };
            if let Some(error) = other {
                let _ = self.command(command::DEEP_SLEEP, &[0xa5]);
                return Err(error);
            }
            self.known = true;
        }
        for (cmd, data) in INIT {
            self.command(*cmd, data)?;
        }
        self.command(command::POWER_ON, &[])?;
        self.wait_idle(5000)?;

        self.command(command::DATA_START, &[])?;
        self.dc.set_high().map_err(|_| PanelError::Bus)?;
        let mut buffer = vec![0u8; CHUNK];
        for chunk in frame.as_bytes().chunks(CHUNK) {
            panel::translate(chunk, &mut buffer);
            self.spi.write(&buffer[..chunk.len()]).map_err(|_| PanelError::Bus)?;
        }

        self.command(command::DISPLAY_REFRESH, &[0x00])?;
        // The controller must assert BUSY promptly; otherwise nothing proves a refresh happened.
        let start = millis();
        while !self.is_busy() {
            if millis() - start > 500 {
                self.power_down();
                return Err(PanelError::NoBusy);
            }
            wait(1);
        }
        let result = self
            .wait_idle(REFRESH_TIMEOUT_MS)
            .map(|ms| ms + (millis() - start).min(500));
        self.power_down();
        result
    }

    fn power_down(&mut self) {
        let _ = self.command(command::POWER_OFF, &[0x00]);
        let _ = self.wait_idle(5000);
        let _ = self.command(command::DEEP_SLEEP, &[0xa5]);
    }
}
