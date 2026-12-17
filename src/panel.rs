// SPDX-License-Identifier: MIT
//! E1002 panel facts that do not need hardware: controller commands and colour translation.
//!
//! The ED2208-GCA command sequence follows Zephyr's `drivers/display/display_ed2208_gca.c` and the
//! `reterminal_e1002` board devicetree (Apache-2.0, Copyright (c) 2025–2026 The Zephyr Project Contributors and
//! Benjamin Lemouzy). These values are hardware register settings, not verified on our boards yet.

use hopaganda_render::Format;

pub const WIDTH: u16 = 800;
pub const HEIGHT: u16 = 480;
pub const FORMAT: Format = Format::Color6;
/// Packed bytes per frame in both the canonical and the controller layout.
pub const FRAME_BYTES: usize = WIDTH as usize * HEIGHT as usize / 2;

/// Controller 4-bit codes for canonical indices 0 white, 1 black, 2 red, 3 yellow, 4 blue, 5 green.
/// The controller uses 0 black, 1 white, 2 yellow, 3 red, 5 blue and 6 green. Code 4 is reserved.
pub const CONTROLLER_CODE: [u8; 6] = [0x1, 0x0, 0x3, 0x2, 0x5, 0x6];

pub mod command {
    pub const PANEL_SETTING: u8 = 0x00;
    pub const POWER_OFF: u8 = 0x02;
    pub const POWER_ON: u8 = 0x04;
    pub const DEEP_SLEEP: u8 = 0x07;
    pub const DATA_START: u8 = 0x10;
    pub const DISPLAY_REFRESH: u8 = 0x12;
}

/// Initialization after reset, before power-on. Each entry is a command and its data bytes.
pub const INIT: &[(u8, &[u8])] = &[
    (0xaa, &[0x49, 0x55, 0x20, 0x08, 0x09, 0x18]), // CMDH
    (0x01, &[0x3f, 0x00, 0x32, 0x2a, 0x0e, 0x2a]), // power setting
    (command::PANEL_SETTING, &[0x5f, 0x69]),
    (0x03, &[0x00, 0x54, 0x00, 0x44]), // power-off sequence
    (0x05, &[0x40, 0x1f, 0x1f, 0x2c]), // booster soft start 1
    (0x06, &[0x6f, 0x1f, 0x16, 0x25]), // booster soft start 2
    (0x08, &[0x6f, 0x1f, 0x1f, 0x22]), // booster soft start 3
    (0x13, &[0x00, 0x04]),             // IPC
    (0x30, &[0x02]),                   // PLL
    (0x41, &[0x00]),                   // temperature sensor
    (0x50, &[0x3f]),                   // VCOM and data interval
    (0x60, &[0x02, 0x00]),             // TCON
    (0x61, &[0x03, 0x20, 0x01, 0xe0]), // resolution 800 × 480
    (0x82, &[0x1e]),                   // VCOM DC
    (0x84, &[0x01]),
    (0x86, &[0x00]),
    (0xe3, &[0x2f]), // power saving
    (0xe0, &[0x00]),
    (0xe6, &[0x00]),
];

/// Translate canonical six-colour bytes into controller bytes. Both pack the left pixel in the high nibble.
/// Indices were validated when the frame was built, so anything else maps to white.
pub fn translate(canonical: &[u8], out: &mut [u8]) {
    let code = |index: u8| {
        CONTROLLER_CODE
            .get(usize::from(index))
            .copied()
            .unwrap_or(CONTROLLER_CODE[0])
    };
    for (byte, target) in canonical.iter().zip(out.iter_mut()) {
        *target = (code(byte >> 4) << 4) | code(byte & 0x0f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_palette_and_nibbles() {
        // Canonical black then red is 0x12; controller black then red is 0x03.
        let mut out = [0; 3];
        translate(&[0x12, 0x01, 0x45], &mut out);
        assert_eq!(out, [0x03, 0x10, 0x56]);
        translate(&[0x23, 0x00, 0x00], &mut out);
        assert_eq!(out[0], 0x32);
        assert_eq!(out[1], 0x11, "white");
    }

    #[test]
    fn sizes() {
        assert_eq!(FRAME_BYTES, 192_000);
        assert_eq!(
            hopaganda_render::Frame::byte_len(FORMAT, WIDTH, HEIGHT),
            Ok(FRAME_BYTES)
        );
        let tres = INIT.iter().find(|(c, _)| *c == 0x61).map(|(_, d)| *d);
        assert_eq!(tres, Some(&[0x03, 0x20, 0x01, 0xe0][..]));
    }
}
